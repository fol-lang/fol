//! Recoverable ABI and entrypoint-facing runtime contracts.

include!("portable_recover.rs");

/// A foreign resource FOL owns but cannot look inside.
///
/// The address comes from a provider and goes back to that provider's destroy;
/// nothing between those two points may read it. The type carries no `Clone`,
/// no `Copy`, and no `Drop`:
///
/// - duplicating it would create a second release obligation nothing tracks,
///   which is why the FOL type that wraps it claims `lin`;
/// - dropping it silently is exactly what the linear capability exists to
///   prevent, so there is no destructor to run at the wrong moment. A handle
///   that is never consumed is a compile error, not a leak at run time.
///
/// It is deliberately neither `Send` nor `Sync`. Whether a particular C
/// resource may cross a thread is a fact about that provider, and the raw
/// pointer inside makes the auto-traits opt out for us.
#[derive(Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct FolHandle(*mut core::ffi::c_void);

/// A null handle, and only as the residue a move leaves behind.
///
/// Moving a value out of a place is emitted as `std::mem::take`, which needs
/// something to put back. Null is the one value that cannot be mistaken for a
/// live resource. Nothing in FOL can construct a handle this way: there is no
/// syntax for one, and the linear analysis has already proven the moved-from
/// binding is never read again -- so if this value is ever observed, the bug is
/// upstream and null is what makes it visible rather than silent.
impl Default for FolHandle {
    fn default() -> Self {
        Self(core::ptr::null_mut())
    }
}

impl FolHandle {
    /// Adopt an address a provider just returned.
    pub fn from_raw(address: *mut core::ffi::c_void) -> Self {
        Self(address)
    }

    /// Hand the address back, consuming the handle.
    ///
    /// By value on purpose: the caller must give up the handle to get the
    /// address, so there is no way to keep one and release the other.
    pub fn into_raw(self) -> *mut core::ffi::c_void {
        self.0
    }

    /// Lend the address for the duration of a call.
    pub fn as_raw(&self) -> *mut core::ffi::c_void {
        self.0
    }

    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

impl crate::aggregate::FolEchoFormat for FolHandle {
    /// Prints the domain, never the address.
    ///
    /// An address is not a program's output: it varies between runs, so
    /// echoing one would make any test that touched a handle unstable.
    fn fol_echo_format(&self) -> String {
        "<foreign handle>".to_string()
    }
}

/// End the process because a FOL callback panicked inside a C call.
///
/// Unwinding out of an `extern "C"` function is undefined behaviour, so the
/// panic has to stop here. A callback has no status channel -- the provider is
/// mid-call and takes only a return value -- so the alternative would be
/// returning a made-up value and letting the provider continue on it. That is
/// the silent wrong answer this boundary exists to prevent, so the process ends
/// instead, loudly and with the symbol named.
pub fn callback_panicked(symbol: &str) -> ! {
    eprintln!(
        "fol runtime fault: a FOL callback passed to '{symbol}' panicked. A callback has no \
         channel to report a failure through, and unwinding into C is undefined, so the process \
         is ending here rather than returning a value nobody computed."
    );
    std::process::abort()
}

/// Refuse a callback invocation that is not inside the call that passed it.
///
/// FOL hands a provider a callback for the duration of one call. A provider
/// that stashes it and invokes it later, or invokes it from another thread, is
/// reaching for a closure whose frame is gone -- the context pointer it kept
/// points at a stack slot that has since been reused.
///
/// There is nothing to return that would be true, and no channel to report a
/// failure through, so this ends here with the symbol named. A provider that
/// needs a callback to outlive the call needs an ownership contract FOL does
/// not yet have a way to state.
pub fn callback_invoked_out_of_scope(symbol: &str) -> ! {
    eprintln!(
        "fol runtime fault: a FOL callback passed to '{symbol}' was invoked outside the call \
         that passed it -- either after that call returned, or from another thread. A callback \
         is valid for the duration of one call and nothing else."
    );
    std::process::abort()
}

/// Refuse a null handle from a routine declared to produce one.
///
/// A producer that returns `NULL` is reporting a failure through the one
/// channel C has for it. Adopting it would make a FOL value that owes a release
/// on nothing, and the release would be called on `NULL` later -- at which
/// point the provider is entitled to do anything at all. There is no value to
/// return that would be true, so this ends here with the symbol named.
///
/// A provider whose `NULL` is *meaningful* declares a status convention
/// instead; then the failure travels on FOL's recoverable channel and the
/// handle is only adopted on success.
pub fn handle_produced_null(symbol: &str) -> ! {
    eprintln!(
        "fol runtime fault: '{symbol}' is declared to produce an opaque handle but returned \
         NULL. Adopting it would owe a release on nothing. If NULL is how this routine reports \
         failure, declare a status convention for it in the annotation overlay."
    );
    std::process::abort()
}

/// Narrow a FOL container's length to the width the provider declared.
///
/// C spells a buffer length either way -- `size_t` in zlib, `int` in expat --
/// and the pairing accepts both, so the conversion is the place where a length
/// that does not fit has to be caught. A bare cast would wrap: a `vec` past
/// `INT_MAX` handed to an `int` parameter arrives as a *negative* count, and a
/// provider reading that walks off the front of memory FOL owns.
///
/// The generic target is what makes one helper serve every width; the caller
/// is the adapter's own signature, so the type is the provider's.
pub fn require_buffer_length<T>(length: usize, symbol: &str) -> T
where
    T: TryFrom<usize>,
{
    match T::try_from(length) {
        Ok(value) => value,
        Err(_) => {
            eprintln!(
                "fol runtime fault: a buffer of {length} element(s) does not fit the length type \
                 '{symbol}' declares. Passing it would hand C a count it cannot represent."
            );
            std::process::abort()
        }
    }
}

/// Refuse a callback invocation whose context pointer is not the one FOL gave.
///
/// Same reasoning as the panic path: there is nothing to return that would be
/// true. A null context means the provider called back after FOL's frame was
/// gone, or called with a context it invented.
pub fn callback_context_invalid(symbol: &str) -> ! {
    eprintln!(
        "fol runtime fault: '{symbol}' invoked a FOL callback with a null context. The context is \
         the closure FOL lent for the duration of the call; a null one means the callback was \
         invoked outside that call."
    );
    std::process::abort()
}

/// Text that cannot become a C string.
///
/// A C string ends at its first NUL, so text containing one would reach the
/// provider truncated -- a shorter string than FOL holds, silently. There is
/// no correct value to pass, so the call does not happen.
pub fn foreign_string_has_interior_nul(symbol: &str) -> ! {
    eprintln!(
        "fol runtime fault: text passed to '{symbol}' contains a NUL byte, and a C string ends \
         at its first NUL. The provider would read a shorter string than FOL holds."
    );
    std::process::abort()
}

pub fn module_name() -> &'static str {
    "abi"
}

#[cfg(test)]
mod tests {
    use super::FolRecover;
    use crate::{
        memo::FolStr,
        shell::{FolError, FolOption},
    };

    #[test]
    fn fol_recover_freezes_ok_err_mapping_and_helpers() {
        let success = FolRecover::<i64, &str>::ok(7);
        let failure = FolRecover::<i64, &str>::err("bad-input");

        assert!(success.is_ok());
        assert!(!success.is_err());
        assert_eq!(success.value_ref(), Some(&7));
        assert_eq!(success.error_ref(), None);

        assert!(failure.is_err());
        assert!(!failure.is_ok());
        assert_eq!(failure.value_ref(), None);
        assert_eq!(failure.error_ref(), Some(&"bad-input"));
    }

    #[test]
    fn fol_recover_converts_to_and_from_rust_result() {
        let success = FolRecover::<i64, &str>::from(Ok(7));
        let failure = FolRecover::<i64, &str>::from(Err("bad-input"));

        assert_eq!(success.as_ref(), FolRecover::Ok(&7));
        assert_eq!(failure.as_ref(), FolRecover::Err(&"bad-input"));
        assert_eq!(Result::<i64, &str>::from(success), Ok(7));
        assert_eq!(Result::<i64, &str>::from(failure), Err("bad-input"));
    }

    #[test]
    fn recoverable_inspection_helpers_freeze_check_polarity() {
        let success = FolRecover::<i64, &str>::ok(7);
        let failure = FolRecover::<i64, &str>::err("bad-input");

        assert!(!super::check_recoverable(&success));
        assert!(super::recoverable_succeeded(&success));
        assert!(super::check_recoverable(&failure));
        assert!(!super::recoverable_succeeded(&failure));
    }

    #[test]
    fn recoverable_shell_interactions_keep_boundaries_explicit() {
        let success_nil = FolRecover::<FolOption<i64>, FolError<FolStr>>::ok(FolOption::nil());
        let success_some = FolRecover::<FolOption<i64>, FolError<FolStr>>::ok(FolOption::some(7));
        let failure =
            FolRecover::<FolOption<i64>, FolError<FolStr>>::err(FolError::new(FolStr::from("bad")));

        assert!(!super::check_recoverable(&success_nil));
        assert!(!super::check_recoverable(&success_some));
        assert!(super::check_recoverable(&failure));

        assert_eq!(success_nil.value_ref(), Some(&FolOption::nil()));
        assert_eq!(success_some.value_ref(), Some(&FolOption::some(7)));
        assert_eq!(
            failure.error_ref().map(|error| error.as_ref().as_str()),
            Some("bad")
        );
    }
}

/// Split a recoverable result for a generated C wrapper.
///
/// The stable substrate a wrapper is allowed to call. `FolRecover` itself stays
/// internal -- section 4.7 says the internal tagged result never crosses the
/// boundary -- so a wrapper gets a plain `Result` and writes exactly one out
/// parameter from it.
pub fn split_recoverable<T, E>(value: FolRecover<T, E>) -> Result<T, E> {
    match value {
        FolRecover::Ok(value) => Ok(value),
        FolRecover::Err(error) => Err(error),
    }
}

#[cfg(test)]
mod abi_split_tests {
    use super::{split_recoverable, FolRecover};

    #[test]
    fn a_recoverable_result_splits_into_one_side_only() {
        let ok: FolRecover<i64, i64> = FolRecover::Ok(7);
        assert_eq!(split_recoverable(ok), Ok(7));

        let err: FolRecover<i64, i64> = FolRecover::Err(9);
        assert_eq!(split_recoverable(err), Err(9));
    }
}

/// The next token an exported handle registry issues. Zero is never issued.
static NEXT_EXPORTED_HANDLE: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(1);

/// The live values of one exported handle domain, keyed by the token C holds.
///
/// Tokens are issued once per library and never reused: a released, forged, or
/// other-domain token finds nothing. Addresses are stored complemented: a leak
/// checker scanning this table finds no pointer to an unreleased value.
pub struct ExportedHandles<T> {
    live: std::sync::Mutex<std::collections::BTreeMap<usize, ExportedSlot>>,
    domain: core::marker::PhantomData<fn() -> T>,
}

struct ExportedSlot {
    hidden_address: usize,
    loans: usize,
    writes: bool,
    poisoned: bool,
}

impl<T> Default for ExportedHandles<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ExportedHandles<T> {
    pub const fn new() -> Self {
        Self {
            live: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            domain: core::marker::PhantomData,
        }
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, std::collections::BTreeMap<usize, ExportedSlot>> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Box `value` and return its new token, or `None` once tokens run out.
    pub fn adopt(&self, value: T) -> Option<*mut core::ffi::c_void> {
        let token = NEXT_EXPORTED_HANDLE
            .fetch_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |next| next.checked_add(1),
            )
            .ok()?;
        let address = Box::into_raw(Box::new(value)).expose_provenance();
        self.slots().insert(
            token,
            ExportedSlot {
                hidden_address: !address,
                loans: 0,
                writes: false,
                poisoned: false,
            },
        );
        Some(core::ptr::without_provenance_mut(token))
    }

    /// Lend the value behind `token` until the loan drops, or `None` if not live.
    ///
    /// # Safety
    ///
    /// No other thread uses a value of this domain while the loan is held,
    /// unless `T` may be shared between threads.
    pub unsafe fn lend(&self, token: *mut core::ffi::c_void) -> Option<ExportedHandleLoan<'_, T>> {
        let mut slots = self.slots();
        let slot = slots.get_mut(&token.addr())?;
        if slot.writes || slot.poisoned {
            return None;
        }
        slot.loans = slot.loans.checked_add(1)?;
        Some(ExportedHandleLoan {
            handles: self,
            token: token.addr(),
            value: core::ptr::with_exposed_provenance::<T>(!slot.hidden_address),
        })
    }

    /// Lend an exclusive mutable value until the loan drops.
    ///
    /// # Safety
    /// The value stays on its owning thread unless T may be sent.
    pub unsafe fn lend_mut(
        &self,
        token: *mut core::ffi::c_void,
    ) -> Option<ExportedHandleWrite<'_, T>> {
        let mut slots = self.slots();
        let slot = slots.get_mut(&token.addr())?;
        if slot.loans != 0 || slot.writes || slot.poisoned {
            return None;
        }
        slot.writes = true;
        Some(ExportedHandleWrite {
            handles: self,
            token: token.addr(),
            value: core::ptr::with_exposed_provenance_mut(!slot.hidden_address),
        })
    }

    /// Take the value behind `token` back, or `None` if not live or still lent.
    ///
    /// # Safety
    ///
    /// The value is not moved to another thread unless `T` may be sent.
    pub unsafe fn take(&self, token: *mut core::ffi::c_void) -> Option<T> {
        unsafe { self.take_with_health(token) }.map(|(value, _)| value)
    }

    /// Reclaim a value and report whether an earlier mutable call poisoned it.
    ///
    /// # Safety
    /// The value is not moved to another thread unless it may be sent.
    pub unsafe fn take_with_health(&self, token: *mut core::ffi::c_void) -> Option<(T, bool)> {
        let mut slots = self.slots();
        let slot = slots.get(&token.addr())?;
        if slot.loans != 0 || slot.writes {
            return None;
        }
        let slot = slots.remove(&token.addr())?;
        drop(slots);
        // SAFETY: the slot held the only record of a `Box<T>` that `adopt`
        // leaked, and removing it under the lock makes this the only take.
        let value = unsafe {
            Box::from_raw(core::ptr::with_exposed_provenance_mut::<T>(
                !slot.hidden_address,
            ))
        };
        Some((*value, slot.poisoned))
    }
}

/// A shared borrow of one live exported handle; releasing it is refused meanwhile.
pub struct ExportedHandleLoan<'a, T> {
    handles: &'a ExportedHandles<T>,
    token: usize,
    value: *const T,
}

impl<T> ExportedHandleLoan<'_, T> {
    pub fn value(&self) -> &T {
        // SAFETY: the slot counts this loan, so `take` refuses to free the
        // value until the loan drops.
        unsafe { &*self.value }
    }
}

impl<T> Drop for ExportedHandleLoan<'_, T> {
    fn drop(&mut self) {
        if let Some(slot) = self.handles.slots().get_mut(&self.token) {
            slot.loans -= 1;
        }
    }
}

pub struct ExportedHandleWrite<'a, T> {
    handles: &'a ExportedHandles<T>,
    token: usize,
    value: *mut T,
}

impl<T> ExportedHandleWrite<'_, T> {
    pub fn value_mut(&mut self) -> &mut T {
        // SAFETY: the slot has an exclusive loan, returned only by this guard.
        unsafe { &mut *self.value }
    }

    pub fn poison(&mut self) {
        if let Some(slot) = self.handles.slots().get_mut(&self.token) {
            slot.poisoned = true;
        }
    }
}

impl<T> Drop for ExportedHandleWrite<'_, T> {
    fn drop(&mut self) {
        if let Some(slot) = self.handles.slots().get_mut(&self.token) {
            slot.writes = false;
            slot.poisoned |= std::thread::panicking();
        }
    }
}

#[cfg(test)]
mod exported_handle_tests {
    use super::ExportedHandles;

    #[test]
    fn mutable_loan_is_exclusive_persists_and_releases_after_unwind() {
        let handles = ExportedHandles::new();
        let token = handles.adopt(1_u32).unwrap();
        let reader = unsafe { handles.lend(token) }.unwrap();
        assert!(unsafe { handles.lend_mut(token) }.is_none());
        assert_eq!(*reader.value(), 1);
        drop(reader);
        let unwound = std::panic::catch_unwind(|| {
            let mut writer = unsafe { handles.lend_mut(token) }.unwrap();
            assert!(unsafe { handles.lend(token) }.is_none());
            assert!(unsafe { handles.lend_mut(token) }.is_none());
            assert!(unsafe { handles.take(token) }.is_none());
            *writer.value_mut() = 29;
            panic!("control");
        });
        assert!(unwound.is_err());
        assert!(unsafe { handles.lend(token) }.is_none());
        assert!(unsafe { handles.lend_mut(token) }.is_none());
        assert_eq!(unsafe { handles.take_with_health(token) }, Some((29, true)));
        assert!(unsafe { handles.lend_mut(token) }.is_none());
    }

    #[test]
    fn a_taken_handle_is_refused_on_every_later_use() {
        let handles = ExportedHandles::<String>::new();
        let token = handles.adopt("open".to_string()).expect("a token");
        assert!(!token.is_null());
        assert_eq!(
            unsafe { handles.lend(token) }.map(|loan| loan.value().clone()),
            Some("open".to_string())
        );
        assert_eq!(unsafe { handles.take(token) }, Some("open".to_string()));
        assert!(unsafe { handles.take(token) }.is_none());
        assert!(unsafe { handles.lend(token) }.is_none());
    }

    #[test]
    fn tokens_are_never_reissued_across_domains_or_releases() {
        let first = ExportedHandles::<u8>::new();
        let second = ExportedHandles::<u8>::new();
        let released = first.adopt(1).expect("a token");
        assert_eq!(unsafe { first.take(released) }, Some(1));
        let fresh = first.adopt(2).expect("a token");
        let other = second.adopt(3).expect("a token");
        assert_ne!(released, fresh);
        assert!(unsafe { first.take(released) }.is_none());
        assert!(unsafe { second.take(fresh) }.is_none());
        assert!(unsafe { first.take(other) }.is_none());
        assert!(unsafe { first.take(core::ptr::null_mut()) }.is_none());
        assert_eq!(unsafe { first.take(fresh) }, Some(2));
        assert_eq!(unsafe { second.take(other) }, Some(3));
    }

    #[test]
    fn a_lent_handle_cannot_be_taken_until_every_loan_ends() {
        let handles = ExportedHandles::<u32>::new();
        let token = handles.adopt(7).expect("a token");
        let outer = unsafe { handles.lend(token) }.expect("a loan");
        let inner = unsafe { handles.lend(token) }.expect("a nested loan");
        assert!(unsafe { handles.take(token) }.is_none());
        drop(inner);
        assert!(unsafe { handles.take(token) }.is_none());
        assert_eq!(*outer.value(), 7);
        drop(outer);
        assert_eq!(unsafe { handles.take(token) }, Some(7));
    }

    #[test]
    fn the_table_keeps_no_plain_address_of_a_live_value() {
        let handles = ExportedHandles::<u64>::new();
        let token = handles.adopt(11).expect("a token");
        let address = unsafe { handles.lend(token) }
            .map(|loan| loan.value() as *const u64 as usize)
            .expect("a loan");
        let stored: Vec<usize> = handles
            .slots()
            .values()
            .map(|slot| slot.hidden_address)
            .collect();
        assert!(!stored.contains(&address));
        assert_ne!(token.addr(), address);
        assert_eq!(unsafe { handles.take(token) }, Some(11));
    }
}

/// Registry of thread-local closures and global guards retained under a keeper address.
mod kept_callbacks {
    use std::any::Any;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};

    pub(super) struct ContextToken(#[allow(dead_code)] pub(super) u8);

    pub(super) enum GlobalGuard {
        Token(*mut ContextToken),
        Table(*mut core::ffi::c_void, unsafe fn(*mut core::ffi::c_void)),
    }

    // SAFETY: `Token` uniquely owns a heap `u8`; `Table` requires `drop_fn(ptr)` to be safe from any thread.
    unsafe impl Send for GlobalGuard {}

    impl Drop for GlobalGuard {
        fn drop(&mut self) {
            match *self {
                GlobalGuard::Token(ptr) => unsafe {
                    drop(Box::from_raw(ptr));
                },
                GlobalGuard::Table(ptr, drop_fn) => unsafe {
                    drop_fn(ptr);
                },
            }
        }
    }

    struct LocalEntry {
        closure: Box<dyn Any>,
        live: Arc<AtomicBool>,
    }

    #[derive(Default)]
    struct GlobalRegistry {
        guards: BTreeMap<(usize, usize), GlobalGuard>,
        aliases: BTreeMap<usize, Vec<usize>>,
        live_keepers: BTreeMap<usize, Arc<AtomicBool>>,
    }

    thread_local! {
        static LOCAL_KEPT: RefCell<BTreeMap<(usize, usize), LocalEntry>> =
            const { RefCell::new(BTreeMap::new()) };
    }

    fn registry() -> &'static Mutex<GlobalRegistry> {
        static REGISTRY: OnceLock<Mutex<GlobalRegistry>> = OnceLock::new();
        REGISTRY.get_or_init(|| Mutex::new(GlobalRegistry::default()))
    }

    pub(super) fn keep_guard(keeper: usize, site: usize, guard: GlobalGuard) {
        let replaced = registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .guards
            .insert((keeper, site), guard);
        drop(replaced);
    }

    pub(super) fn keep_closure(keeper: usize, site: usize, closure: Box<dyn Any>) {
        let live = {
            let mut state = registry().lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(
                state
                    .live_keepers
                    .entry(keeper)
                    .or_insert_with(|| Arc::new(AtomicBool::new(true))),
            )
        };
        let replaced = LOCAL_KEPT.with(|kept| {
            kept.borrow_mut()
                .insert((keeper, site), LocalEntry { closure, live })
        });
        drop(replaced);
    }

    pub(super) fn bind_alias(keeper: usize, context_key: usize) {
        registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .aliases
            .entry(keeper)
            .or_default()
            .push(context_key);
    }

    pub(super) fn find<F: Clone + 'static>(keeper: usize, site: usize) -> Option<F> {
        enum Lookup<F> {
            Found(F),
            Stale,
            Missing,
        }
        let lookup = LOCAL_KEPT.with(|kept| {
            let map = kept.borrow();
            match map.get(&(keeper, site)) {
                None => Lookup::Missing,
                Some(entry) if !entry.live.load(Ordering::Acquire) => Lookup::Stale,
                Some(entry) => match entry.closure.downcast_ref::<F>() {
                    Some(value) => Lookup::Found(value.clone()),
                    None => Lookup::Missing,
                },
            }
        });
        match lookup {
            Lookup::Found(value) => Some(value),
            Lookup::Missing => None,
            Lookup::Stale => {
                let stale = LOCAL_KEPT.with(|kept| {
                    let mut map = kept.borrow_mut();
                    match map.get(&(keeper, site)) {
                        Some(entry) if !entry.live.load(Ordering::Acquire) => {
                            map.remove(&(keeper, site))
                        }
                        _ => None,
                    }
                });
                drop(stale);
                None
            }
        }
    }

    pub(super) fn release(keeper: usize) {
        let (keys, dropped_guards) = {
            let mut state = registry().lock().unwrap_or_else(|e| e.into_inner());
            let mut keys = vec![keeper];
            if let Some(extra) = state.aliases.remove(&keeper) {
                keys.extend(extra);
            }
            for &key in &keys {
                if let Some(flag) = state.live_keepers.remove(&key) {
                    flag.store(false, Ordering::Release);
                }
            }
            let guard_keys: Vec<_> = state
                .guards
                .keys()
                .filter(|(k, _)| keys.contains(k))
                .copied()
                .collect();
            let guards: Vec<GlobalGuard> = guard_keys
                .into_iter()
                .filter_map(|key| state.guards.remove(&key))
                .collect();
            (keys, guards)
        };
        let dropped_local: Vec<LocalEntry> = LOCAL_KEPT.with(|kept| {
            let mut map = kept.borrow_mut();
            let local_keys: Vec<_> = map
                .iter()
                .filter(|((k, _), entry)| keys.contains(k) || !entry.live.load(Ordering::Acquire))
                .map(|(&key, _)| key)
                .collect();
            local_keys
                .into_iter()
                .filter_map(|key| map.remove(&key))
                .collect()
        });
        drop(dropped_local);
        drop(dropped_guards);
    }
}

/// Allocate a unique opaque context token for a return-kept callback.
pub fn callback_alloc_context() -> *mut core::ffi::c_void {
    let ptr = Box::into_raw(Box::new(kept_callbacks::ContextToken(0)));
    kept_callbacks::keep_guard(
        ptr as usize,
        usize::MAX,
        kept_callbacks::GlobalGuard::Token(ptr),
    );
    ptr as *mut core::ffi::c_void
}

/// Bind a returned handle address to a pre-allocated callback context token so
/// releasing the handle also frees the closures and table kept under the token.
pub fn callback_bind_alias(keeper: *mut core::ffi::c_void, context_key: *mut core::ffi::c_void) {
    kept_callbacks::bind_alias(keeper as usize, context_key as usize);
}

/// No-op table drop placeholder before a kept callback table is populated.
///
/// # Safety
/// No-op for any pointer.
pub unsafe fn callback_noop_drop(_: *mut core::ffi::c_void) {}

/// Retain a heap-allocated callback table under `keeper` until `callback_release_kept`.
///
/// # Safety
/// `ptr` must be valid to pass once to `drop_fn` when `keeper` is released, and
/// `drop_fn(ptr)` must be safe to invoke from any thread.
pub unsafe fn callback_keep_table(
    keeper: *mut core::ffi::c_void,
    ptr: *mut core::ffi::c_void,
    drop_fn: unsafe fn(*mut core::ffi::c_void),
) {
    if ptr.is_null() {
        return;
    }
    kept_callbacks::keep_guard(
        keeper as usize,
        usize::MAX - 1,
        kept_callbacks::GlobalGuard::Table(ptr, drop_fn),
    );
}

/// Keep a closure for a provider that will invoke it after this call returns.
pub fn callback_keep_at<F: 'static>(keeper: *mut core::ffi::c_void, site: usize, closure: F) {
    kept_callbacks::keep_closure(keeper as usize, site, Box::new(closure));
}

/// The closure a keeper holds for a site, if it still does.
pub fn callback_kept_at<F: Clone + 'static>(
    keeper: *mut core::ffi::c_void,
    site: usize,
) -> Option<F> {
    kept_callbacks::find(keeper as usize, site)
}

/// Drop every closure a handle kept. Called after the handle's destroy, so a
/// destroy that invokes the handler one last time still finds it.
pub fn callback_release_kept(keeper: *mut core::ffi::c_void) {
    kept_callbacks::release(keeper as usize);
}

/// Text a provider hands a callback, copied for the invocation.
///
/// The provider's bytes are its own and may not outlive the call, so the
/// closure is handed a string FOL owns. Lossy for the same reason a returned
/// string is: C guarantees no encoding, and one bad byte in an element name is
/// not a reason to end the process. A null is: the overlay declared this
/// position text, and there is no text a null stands for.
///
/// # Safety
///
/// `text` must be null or point at a NUL-terminated string that stays valid
/// for the duration of this call, which is what the overlay declared of the
/// position and what a provider mid-callback guarantees.
pub unsafe fn callback_text(text: *const core::ffi::c_char, symbol: &str) -> String {
    if text.is_null() {
        eprintln!(
            "fol runtime fault: '{symbol}' invoked a FOL callback with a null where the overlay \
             declared text; a `callback_strings` position must never be NULL"
        );
        std::process::abort()
    }
    // SAFETY: non-null, and the caller upholds the NUL-terminated, live
    // string this function requires, so the terminator bounds the read.
    let bytes = unsafe { core::ffi::CStr::from_ptr(text) };
    bytes.to_string_lossy().into_owned()
}

/// A NULL-terminated list of text a provider hands a callback, copied.
///
/// Each element is copied the way `callback_text` copies one, and a null list
/// is an empty one: expat hands a start handler an attribute list that is
/// merely empty when the element has none.
///
/// # Safety
///
/// `list` must be null or point at a NULL-terminated array of pointers, each
/// null-free and NUL-terminated, all live for the duration of this call.
pub unsafe fn callback_text_list(
    list: *const *const core::ffi::c_char,
    symbol: &str,
) -> Vec<String> {
    let mut items = Vec::new();
    if list.is_null() {
        return items;
    }
    let mut cursor = list;
    loop {
        // SAFETY: the caller upholds that the array is NULL-terminated, so
        // every read up to and including the terminator is in bounds.
        let element = unsafe { *cursor };
        if element.is_null() {
            return items;
        }
        // SAFETY: a non-null element the caller guarantees NUL-terminated.
        items.push(unsafe { callback_text(element, symbol) });
        // SAFETY: still within the array, since the terminator was not seen.
        cursor = unsafe { cursor.add(1) };
    }
}

#[cfg(test)]
mod kept_callback_tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[derive(Clone)]
    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn kept_callbacks_release_cleanly_from_another_thread() {
        let drops = Arc::new(AtomicUsize::new(0));
        let keeper_token = callback_alloc_context();
        let handle_addr = core::ptr::without_provenance_mut::<core::ffi::c_void>(0xABCD_1234);
        callback_bind_alias(handle_addr, keeper_token);
        callback_keep_at(keeper_token, 42, DropCounter(Arc::clone(&drops)));

        let table_drops = Box::into_raw(Box::new(Arc::clone(&drops))) as *mut core::ffi::c_void;
        unsafe fn drop_table(ptr: *mut core::ffi::c_void) {
            let counter = unsafe { Box::from_raw(ptr as *mut Arc<AtomicUsize>) };
            counter.fetch_add(10, Ordering::SeqCst);
        }
        unsafe {
            callback_keep_table(keeper_token, table_drops, drop_table);
        }

        assert!(callback_kept_at::<DropCounter>(keeper_token, 42).is_some());
        let addr_raw = handle_addr as usize;
        std::thread::spawn(move || {
            callback_release_kept(addr_raw as *mut core::ffi::c_void);
        })
        .join()
        .unwrap();

        assert!(callback_kept_at::<DropCounter>(keeper_token, 42).is_none());
        assert_eq!(drops.load(Ordering::SeqCst), 12);
    }

    #[test]
    fn non_send_kept_closure_stays_on_owning_thread() {
        use std::cell::Cell;
        use std::rc::Rc;

        #[derive(Clone)]
        struct LocalOnly {
            owner: std::thread::ThreadId,
            drops: Rc<Cell<usize>>,
        }

        impl Drop for LocalOnly {
            fn drop(&mut self) {
                assert_eq!(std::thread::current().id(), self.owner);
                self.drops.set(self.drops.get() + 1);
            }
        }

        let drops = Rc::new(Cell::new(0));
        let keeper_token = callback_alloc_context();
        let handle_addr = core::ptr::without_provenance_mut::<core::ffi::c_void>(0xBEEF_0001);
        callback_bind_alias(handle_addr, keeper_token);
        callback_keep_at(
            keeper_token,
            7,
            LocalOnly {
                owner: std::thread::current().id(),
                drops: Rc::clone(&drops),
            },
        );

        let token_raw = keeper_token as usize;
        let addr_raw = handle_addr as usize;
        std::thread::spawn(move || {
            assert!(
                callback_kept_at::<LocalOnly>(token_raw as *mut core::ffi::c_void, 7).is_none()
            );
            callback_release_kept(addr_raw as *mut core::ffi::c_void);
        })
        .join()
        .unwrap();

        assert_eq!(drops.get(), 0);
        assert!(callback_kept_at::<LocalOnly>(keeper_token, 7).is_none());
        assert_eq!(drops.get(), 1);
    }
}
