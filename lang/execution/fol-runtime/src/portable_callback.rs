use core::{
    cell::{Cell, UnsafeCell},
    ffi::c_void,
    num::NonZeroUsize,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

pub const CAPTURE_WORDS: usize = 4;

pub struct InlineRoutine<A, R> {
    invoke: Option<fn(&[u64; CAPTURE_WORDS], A) -> R>,
    capture: [u64; CAPTURE_WORDS],
}

impl<A, R> InlineRoutine<A, R> {
    pub const fn new(
        invoke: fn(&[u64; CAPTURE_WORDS], A) -> R,
        capture: [u64; CAPTURE_WORDS],
    ) -> Self {
        Self {
            invoke: Some(invoke),
            capture,
        }
    }

    pub fn call(&self, args: A) -> R {
        (self.invoke.expect("uninitialized routine value"))(&self.capture, args)
    }
}

impl<A, R> Clone for InlineRoutine<A, R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, R> Copy for InlineRoutine<A, R> {}

impl<A, R> Default for InlineRoutine<A, R> {
    fn default() -> Self {
        Self {
            invoke: None,
            capture: [0; CAPTURE_WORDS],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackError {
    Busy,
    Draining,
    Full,
    TokenExhausted,
    WrongContext,
}

static NEXT: AtomicUsize = AtomicUsize::new(1);

#[inline(always)]
fn next_token() -> Result<NonZeroUsize, CallbackError> {
    let mut token = NEXT.load(Ordering::Relaxed);
    loop {
        if token == usize::MAX {
            return Err(CallbackError::TokenExhausted);
        }
        match NEXT.compare_exchange_weak(
            token,
            token.wrapping_add(1),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return NonZeroUsize::new(token).ok_or(CallbackError::TokenExhausted),
            Err(observed) => token = observed,
        }
    }
}

pub struct CallbackRegistry<T: Copy + Send + Sync, const N: usize> {
    lock: AtomicBool,
    entries: [UnsafeCell<Option<(NonZeroUsize, T)>>; N],
    closing: [UnsafeCell<bool>; N],
    active: [AtomicUsize; N],
}

// The lock protects publication and removal. A live lease pins each shared payload.
unsafe impl<T: Copy + Send + Sync, const N: usize> Sync for CallbackRegistry<T, N> {}

impl<T: Copy + Send + Sync, const N: usize> CallbackRegistry<T, N> {
    pub const fn new() -> Self {
        Self {
            lock: AtomicBool::new(false),
            entries: [const { UnsafeCell::new(None) }; N],
            closing: [const { UnsafeCell::new(false) }; N],
            active: [const { AtomicUsize::new(0) }; N],
        }
    }

    fn try_lock(&self) -> Result<Unlock<'_>, CallbackError> {
        self.lock
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map_err(|_| CallbackError::Busy)?;
        Ok(Unlock(&self.lock))
    }

    fn lock_spin(&self) -> Unlock<'_> {
        while self
            .lock
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        Unlock(&self.lock)
    }

    pub fn try_register(&self, value: T) -> Result<Registration<'_, T, N>, CallbackError> {
        let _guard = self.try_lock()?;
        let mut index = 0;
        while index < N && unsafe { (&*self.entries[index].get()).is_some() } {
            index += 1;
        }
        if index == N {
            return Err(CallbackError::Full);
        }
        let token = next_token()?;
        unsafe {
            self.closing[index].get().write(false);
            self.entries[index].get().write(Some((token, value)));
        };
        Ok(Registration {
            registry: self,
            index,
            token: Some(token),
        })
    }

    pub fn try_dispatch<R>(
        &self,
        context: *mut c_void,
        call: impl FnOnce(&T) -> R,
    ) -> Result<R, CallbackError> {
        let token = context.addr();
        if token == 0 {
            return Err(CallbackError::WrongContext);
        }
        let guard = self.try_lock()?;
        let mut index = 0;
        while index < N {
            let entry = unsafe { &*self.entries[index].get() };
            if let Some((registered, value)) = entry {
                if registered.get() == token {
                    if unsafe { *self.closing[index].get() } {
                        return Err(CallbackError::Draining);
                    }
                    let active = &self.active[index];
                    if active.load(Ordering::Relaxed) == usize::MAX {
                        return Err(CallbackError::Busy);
                    }
                    active.fetch_add(1, Ordering::Relaxed);
                    let flight = InFlight(active);
                    drop(guard);
                    let result = call(value);
                    drop(flight);
                    return Ok(result);
                }
            }
            index += 1;
        }
        Err(CallbackError::WrongContext)
    }

    fn revoke(&self, index: usize, token: NonZeroUsize) -> Result<(), CallbackError> {
        let _guard = self.lock_spin();
        let entry = self.entries.get(index).ok_or(CallbackError::WrongContext)?;
        if unsafe { (&*entry.get()).as_ref().map(|(id, _)| *id) } != Some(token) {
            return Err(CallbackError::WrongContext);
        }
        unsafe { self.closing[index].get().write(true) };
        if self.active[index].load(Ordering::Acquire) != 0 {
            return Err(CallbackError::Draining);
        }
        unsafe { entry.get().write(None) };
        Ok(())
    }
}

impl<T: Copy + Send + Sync, const N: usize> Default for CallbackRegistry<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

struct Unlock<'a>(&'a AtomicBool);

impl Drop for Unlock<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct InFlight<'a>(&'a AtomicUsize);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

pub struct Registration<'a, T: Copy + Send + Sync, const N: usize> {
    registry: &'a CallbackRegistry<T, N>,
    index: usize,
    token: Option<NonZeroUsize>,
}

impl<T: Copy + Send + Sync, const N: usize> Registration<'_, T, N> {
    pub fn context(&self) -> *mut c_void {
        core::ptr::without_provenance_mut(self.token.expect("callback already revoked").get())
    }

    pub fn try_revoke(&mut self) -> Result<(), CallbackError> {
        if let Some(token) = self.token {
            self.registry.revoke(self.index, token)?;
            self.token = None;
        }
        Ok(())
    }
}

trait Revoker {
    fn revoke(&self, index: usize, token: NonZeroUsize) -> Result<(), CallbackError>;
}

impl<T: Copy + Send + Sync, const N: usize> Revoker for CallbackRegistry<T, N> {
    fn revoke(&self, index: usize, token: NonZeroUsize) -> Result<(), CallbackError> {
        CallbackRegistry::revoke(self, index, token)
    }
}

#[derive(Clone, Copy)]
struct Retained {
    registry: &'static dyn Revoker,
    index: usize,
    token: NonZeroUsize,
}

pub struct FolHandle {
    address: *mut c_void,
    attached: Cell<Option<Retained>>,
}

impl FolHandle {
    pub fn from_raw(address: *mut c_void) -> Self {
        Self {
            address,
            attached: Cell::new(None),
        }
    }

    pub fn as_raw(&self) -> *mut c_void {
        self.address
    }

    pub fn is_null(&self) -> bool {
        self.address.is_null()
    }

    pub fn into_raw(mut self) -> *mut c_void {
        let address = core::mem::replace(&mut self.address, core::ptr::null_mut());
        self.try_release_callbacks()
            .expect("callback keeper has an active dispatch");
        address
    }

    pub fn assert_callback_slot(&self) {
        assert!(
            !self.is_null() && self.attached.get().is_none(),
            "callback keeper is empty or already registered"
        );
    }

    pub fn retain_callback<T: Copy + Send + Sync + 'static, const N: usize>(
        &self,
        mut registration: Registration<'static, T, N>,
    ) {
        self.assert_callback_slot();
        let token = registration
            .token
            .take()
            .expect("registration already revoked");
        self.attached.set(Some(Retained {
            registry: registration.registry,
            index: registration.index,
            token,
        }));
    }

    pub fn try_release_callbacks(&self) -> Result<(), CallbackError> {
        if let Some(attached) = self.attached.get() {
            attached.registry.revoke(attached.index, attached.token)?;
            self.attached.set(None);
        }
        Ok(())
    }
}

impl Default for FolHandle {
    fn default() -> Self {
        Self::from_raw(core::ptr::null_mut())
    }
}

impl Drop for FolHandle {
    fn drop(&mut self) {
        assert!(self.is_null(), "foreign handle was not released");
    }
}

pub fn handle_produced_null(_: &str) -> ! {
    panic!("foreign provider returned a null handle")
}

impl<T: Copy + Send + Sync, const N: usize> Drop for Registration<'_, T, N> {
    fn drop(&mut self) {
        self.try_revoke().expect("callback could not be revoked");
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use self::std::sync::Barrier;
    use super::*;

    #[test]
    fn concurrent_registries_never_issue_the_same_token() {
        const WORKERS: usize = 4;
        const CYCLES: usize = 512;
        let start = Barrier::new(WORKERS);
        let mut tokens = std::vec::Vec::with_capacity(WORKERS * CYCLES);
        std::thread::scope(|scope| {
            let workers = core::array::from_fn::<_, WORKERS, _>(|_| {
                scope.spawn(|| {
                    let registry = CallbackRegistry::<u32, 1>::new();
                    start.wait();
                    core::array::from_fn::<_, CYCLES, _>(|round| {
                        let registration = registry.try_register(round as u32).unwrap();
                        registration.context().addr()
                    })
                })
            });
            for worker in workers {
                tokens.extend(worker.join().unwrap());
            }
        });
        tokens.sort_unstable();
        assert_ne!(tokens[0], 0);
        assert!(tokens.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn scoped_callbacks_reject_wrong_null_and_late_tokens() {
        let registry = CallbackRegistry::<u32, 2>::new();
        let unrelated = CallbackRegistry::<u32, 1>::new();
        let first = registry.try_register(17).unwrap();
        let second = registry.try_register(41).unwrap();
        let other = unrelated.try_register(100).unwrap();
        assert!(matches!(
            registry.try_register(52),
            Err(CallbackError::Full)
        ));
        let stale = first.context();
        assert_eq!(
            registry.try_dispatch(other.context(), |v| *v),
            Err(CallbackError::WrongContext)
        );
        assert_eq!(
            registry.try_dispatch(core::ptr::null_mut(), |v| *v),
            Err(CallbackError::WrongContext)
        );
        assert_eq!(
            registry.try_dispatch(stale, |a| {
                registry.try_dispatch(second.context(), |b| a + b).unwrap()
            }),
            Ok(58)
        );
        drop(first);
        let replacement = registry.try_register(99).unwrap();
        assert_ne!(replacement.context(), stale);
        assert_eq!(
            registry.try_dispatch(stale, |v| *v),
            Err(CallbackError::WrongContext)
        );
    }

    #[test]
    fn revoke_is_nonblocking_and_refuses_an_in_flight_call() {
        let registry = CallbackRegistry::<u32, 1>::new();
        let mut registration = registry.try_register(10).unwrap();
        let token = registration.context().addr();
        let entered = Barrier::new(2);
        let exit = Barrier::new(2);
        let entered_second = Barrier::new(2);
        let exit_second = Barrier::new(2);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                assert_eq!(
                    registry.try_dispatch(core::ptr::without_provenance_mut(token), |n| {
                        entered.wait();
                        exit.wait();
                        n + 1
                    }),
                    Ok(11)
                );
            });
            entered.wait();
            let second = scope.spawn(|| {
                assert_eq!(
                    registry.try_dispatch(core::ptr::without_provenance_mut(token), |n| {
                        entered_second.wait();
                        exit_second.wait();
                        n + 2
                    }),
                    Ok(12)
                );
            });
            entered_second.wait();
            assert_eq!(registration.try_revoke(), Err(CallbackError::Draining));
            assert_eq!(
                registry.try_dispatch(core::ptr::without_provenance_mut(token), |v| *v),
                Err(CallbackError::Draining)
            );
            assert!(matches!(
                registry.try_register(42),
                Err(CallbackError::Full)
            ));
            exit.wait();
            first.join().unwrap();
            assert_eq!(registration.try_revoke(), Err(CallbackError::Draining));
            exit_second.wait();
            second.join().unwrap();
        });
        registration.try_revoke().unwrap();
        assert_eq!(
            registry.try_dispatch(core::ptr::without_provenance_mut(token), |v| *v),
            Err(CallbackError::WrongContext)
        );
    }

    #[test]
    fn callable_copies_capture_without_a_shared_reference() {
        let original = InlineRoutine::new(|words, (value,)| words[0] as u32 + value, [17, 0, 0, 0]);
        let copied = original;
        assert_eq!(original.call((3,)), 20);
        assert_eq!(copied.call((25,)), 42);
    }

    #[test]
    fn retained_callback_moves_with_owner_and_never_reuses_its_token() {
        static REGISTRY: CallbackRegistry<u32, 1> = CallbackRegistry::new();
        let address = core::ptr::without_provenance_mut(0x1020);
        let owner = FolHandle::from_raw(address);
        let lease = REGISTRY.try_register(17).unwrap();
        let stale = lease.context();
        owner.retain_callback(lease);
        let moved = owner;
        assert_eq!(REGISTRY.try_dispatch(stale, |v| *v), Ok(17));
        assert_eq!(moved.into_raw(), address);
        let replacement = FolHandle::from_raw(address);
        let lease = REGISTRY.try_register(19).unwrap();
        let live = lease.context();
        replacement.retain_callback(lease);
        assert_ne!(stale, live);
        assert_eq!(
            REGISTRY.try_dispatch(stale, |v| *v),
            Err(CallbackError::WrongContext)
        );
        assert_eq!(REGISTRY.try_dispatch(live, |v| *v), Ok(19));
        assert_eq!(replacement.into_raw(), address);
    }

    #[test]
    fn concurrent_dispatch_and_revoke_spin_instead_of_busy_panic() {
        let registry = CallbackRegistry::<u32, 4>::new();
        let keeper = registry.try_register(7).unwrap();
        let keeper_ctx = keeper.context().addr();
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let dispatcher = scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let _ = registry
                        .try_dispatch(core::ptr::without_provenance_mut(keeper_ctx), |v| *v);
                }
            });
            for round in 0..256u32 {
                let mut reg = loop {
                    match registry.try_register(round) {
                        Ok(r) => break r,
                        Err(CallbackError::Busy) => core::hint::spin_loop(),
                        Err(other) => panic!("unexpected register error: {other:?}"),
                    }
                };
                reg.try_revoke().unwrap();
            }
            done.store(true, Ordering::Relaxed);
            dispatcher.join().unwrap();
        });
        drop(keeper);
    }

    #[test]
    fn into_raw_panic_during_active_dispatch_does_not_double_panic() {
        static REGISTRY: CallbackRegistry<u32, 1> = CallbackRegistry::new();
        let address = core::ptr::without_provenance_mut(0x2040);
        let owner = FolHandle::from_raw(address);
        let lease = REGISTRY.try_register(5).unwrap();
        let token = lease.context().addr();
        owner.retain_callback(lease);
        let entered = Barrier::new(2);
        let exit = Barrier::new(2);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                assert_eq!(
                    REGISTRY.try_dispatch(core::ptr::without_provenance_mut(token), |v| {
                        entered.wait();
                        exit.wait();
                        *v
                    }),
                    Ok(5)
                );
            });
            entered.wait();
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _ = owner.into_raw();
            }));
            assert!(panicked.is_err());
            exit.wait();
            worker.join().unwrap();
        });
        assert!(REGISTRY
            .revoke(0, NonZeroUsize::new(token).unwrap())
            .is_ok());
    }
}
