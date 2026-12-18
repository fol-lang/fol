//! Effective hosted runtime tier selected when a public `memo` artifact
//! declares the bundled internal `standard` dependency. This is not a third
//! public `fol_model`.

use crate::core::RuntimeTier;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;

pub use crate::abi::{
    callback_alloc_context, callback_bind_alias, callback_context_invalid,
    callback_invoked_out_of_scope, callback_keep_at, callback_keep_table, callback_kept_at,
    callback_noop_drop, callback_panicked, callback_release_kept, callback_text,
    callback_text_list, check_recoverable, foreign_string_has_interior_nul, handle_produced_null,
    recoverable_succeeded, require_buffer_length, FolHandle, FolRecover,
};
pub use crate::aggregate::{
    render_echo, render_entry, render_entry_debug, render_record, render_record_debug,
    FolEchoDisplay, FolEchoFormat, FolEntry, FolNamedValue, FolRecord,
};
pub use crate::builtins::{
    abs, acos, asin, atan, atan2, bit_and, bit_not, bit_or, bit_xor, checked_add, checked_div,
    checked_mul, checked_sub, chr_to_int, chr_to_str, clz, cos, ctz, div_int, div_int_unchecked,
    exp, flt_abs, flt_bits, flt_ceil, flt_ceil_f, flt_copysign, flt_floor, flt_floor_f,
    flt_from_bits, flt_is_finite, flt_mul_add, flt_next_after, flt_rem, flt_round, flt_to_int,
    flt_trunc_f, hypot, int_to_chr, int_to_flt, is_inf, is_nan, len, ln, log10, log2, max, min,
    mod_int, mod_int_unchecked, parse_flt, parse_flt_strict, pop_count, pow, pow_float, rotl, rotr,
    saturating_add, saturating_mul, saturating_sub, shl, shr, sin, sqrt, tan, ult, ushr,
    wrapping_add, wrapping_mul, wrapping_sub, FolLength,
};
pub use crate::containers::{
    arr_get_mut, arr_get_mut_unchecked, arr_get_ref, arr_get_ref_unchecked, arr_set,
    arr_set_unchecked, clear_map, clear_vec, contains_map, get_map, index_array, index_array_mut,
    index_array_ref, index_seq, index_set, index_vec, index_vec_mut, index_vec_ref, insert_map,
    insert_vec, keys_map, lookup_map, pop_vec, push_vec, remove_map, remove_vec, render_array,
    render_map, render_seq, render_set, render_vec, reserve_vec, seq_get_ref,
    seq_get_ref_unchecked, slice_get_mut, slice_get_mut_unchecked, slice_get_ref,
    slice_get_ref_unchecked, slice_seq, slice_set, slice_set_unchecked, slice_vec, sort_vec,
    store_array, store_vec, swap_vec, truncate_vec, values_map, vec_get_mut, vec_get_mut_unchecked,
    vec_get_ref, vec_get_ref_unchecked, vec_set, vec_set_unchecked, FolArray, FolSetWalk,
};
pub use crate::error::{assert_message, assert_that, require};
pub use crate::memo::{FolMap, FolSeq, FolSet, FolStr, FolVec};
pub use crate::shell::{
    unwrap_error_shell, unwrap_error_shell_ref, unwrap_option, unwrap_optional_shell,
    unwrap_optional_shell_ref, FolError, FolOption,
};
pub use crate::unix::*;
pub use crate::value::{impossible, FolBool, FolChar, FolFloat, FolInt, FolNever};
pub use crate::{crate_name, CRATE_NAME};

pub const HAS_HEAP: bool = true;
pub const HAS_OS: bool = true;
pub const TIER: RuntimeTier = RuntimeTier::new("std", HAS_HEAP, HAS_OS);

type TaskPanic = (u64, Box<dyn std::any::Any + Send>);

#[derive(Default)]
struct TaskRegistry {
    pending: Vec<(u64, JoinHandle<()>)>,
    reaped_panics: Vec<TaskPanic>,
    next_id: u64,
    since_reap: usize,
    reaping: bool,
}

fn note_task_panic(first: &mut Option<TaskPanic>, panic: TaskPanic) {
    if first
        .as_ref()
        .is_none_or(|(earliest, _)| panic.0 < *earliest)
    {
        *first = Some(panic);
    }
}

impl TaskRegistry {
    fn finished_batch(&mut self) -> Vec<(u64, JoinHandle<()>)> {
        if self.reaping || self.since_reap < 32 {
            return Vec::new();
        }
        let current = std::thread::current().id();
        let finished: Vec<_> = self
            .pending
            .extract_if(.., |(_, handle)| {
                handle.thread().id() != current && handle.is_finished()
            })
            .collect();
        self.since_reap = 0;
        self.reaping = !finished.is_empty();
        finished
    }

    fn register(&mut self, task: impl FnOnce() + Send + 'static) {
        let id = self.next_id;
        self.next_id = id.checked_add(1).expect("task identity exhausted");
        self.pending.push((id, std::thread::spawn(task)));
        self.since_reap += 1;
    }
}

fn task_registry() -> &'static (Mutex<TaskRegistry>, Condvar) {
    static TASKS: OnceLock<(Mutex<TaskRegistry>, Condvar)> = OnceLock::new();
    TASKS.get_or_init(|| (Mutex::new(TaskRegistry::default()), Condvar::new()))
}

pub fn spawn_task<F>(task: F)
where
    F: FnOnce() + Send + 'static,
{
    let (registry, joined) = task_registry();
    let finished = {
        let mut tasks = registry.lock().unwrap_or_else(|error| error.into_inner());
        tasks.register(task);
        tasks.finished_batch()
    };
    if !finished.is_empty() {
        let panics: Vec<_> = finished
            .into_iter()
            .filter_map(|(id, handle)| handle.join().err().map(|payload| (id, payload)))
            .collect();
        let mut tasks = registry.lock().unwrap_or_else(|error| error.into_inner());
        tasks.reaped_panics.extend(panics);
        tasks.reaping = false;
        joined.notify_all();
    }
}

/// Spawn a detached task (`[spn, det]`): the join handle is dropped, so the task
/// is never registered for join and is not awaited at scope or process exit.
pub fn spawn_detached<F>(task: F)
where
    F: FnOnce() + Send + 'static,
{
    drop(std::thread::spawn(task));
}

pub fn join_all_tasks() {
    let mut first_panic: Option<TaskPanic> = None;
    let (registry, joined) = task_registry();
    loop {
        let (handles, reaped_panics) = {
            let tasks = registry.lock().unwrap_or_else(|error| error.into_inner());
            let mut tasks = joined
                .wait_while(tasks, |tasks| tasks.pending.is_empty() && tasks.reaping)
                .unwrap_or_else(|error| error.into_inner());
            (
                std::mem::take(&mut tasks.pending),
                std::mem::take(&mut tasks.reaped_panics),
            )
        };
        for panic in reaped_panics {
            note_task_panic(&mut first_panic, panic);
        }
        if handles.is_empty() {
            break;
        }
        for (id, handle) in handles {
            if let Err(payload) = handle.join() {
                note_task_panic(&mut first_panic, (id, payload));
            }
        }
    }
    if let Some((_, payload)) = first_panic {
        std::panic::resume_unwind(payload);
    }
}

#[derive(Debug, Default)]
pub struct FolTaskJoinGuard;

pub fn task_join_guard() -> FolTaskJoinGuard {
    FolTaskJoinGuard
}

impl Drop for FolTaskJoinGuard {
    fn drop(&mut self) {
        let already_panicking = std::thread::panicking();
        let joined = std::panic::catch_unwind(std::panic::AssertUnwindSafe(join_all_tasks));
        if !already_panicking {
            if let Err(payload) = joined {
                std::panic::resume_unwind(payload);
            }
        }
    }
}

#[derive(Debug)]
pub struct FolEventual<T> {
    receiver: Mutex<Option<mpsc::Receiver<T>>>,
}

impl<T> Default for FolEventual<T> {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        drop(sender);
        Self {
            receiver: Mutex::new(Some(receiver)),
        }
    }
}

impl<T> FolEventual<T> {
    pub fn await_value(self) -> T {
        self.receiver
            .into_inner()
            .unwrap_or_else(|error| error.into_inner())
            .expect("eventual can only be awaited once")
            .recv()
            .expect("eventual producer ended without a value")
    }
}

pub fn spawn_eventual<T, F>(task: F) -> FolEventual<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (sender, receiver) = mpsc::channel();
    spawn_task(move || {
        let value = task();
        let _ = sender.send(value);
    });
    FolEventual {
        receiver: Mutex::new(Some(receiver)),
    }
}

#[derive(Debug)]
pub struct FolChannel<T> {
    sender: Mutex<Option<mpsc::Sender<T>>>,
    receiver: Mutex<Option<mpsc::Receiver<T>>>,
    receiver_closed: AtomicBool,
}

impl<T> Default for FolChannel<T> {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            sender: Mutex::new(Some(sender)),
            receiver: Mutex::new(Some(receiver)),
            receiver_closed: AtomicBool::new(false),
        }
    }
}

impl<T> FolChannel<T> {
    pub fn acquire_sender(&self) -> Option<FolSender<T>> {
        self.sender
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .cloned()
            .map(FolSender)
    }

    /// Transfer the channel's unique receiver as a first-class `chn[rx, T]`
    /// value (V3_MEM §8.2). Receivers are unique, so this takes the receiver
    /// out: the owning channel binding can no longer receive afterward.
    pub fn acquire_receiver(&self) -> Option<FolReceiver<T>> {
        self.receiver
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
            .map(FolReceiver::new)
    }

    pub fn send(&self, value: T) -> Result<(), T> {
        let Some(sender) = self.acquire_sender() else {
            return Err(value);
        };
        sender.send(value)
    }

    fn close_local_sender(&self) {
        self.sender
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    pub fn receive_optional(&self) -> FolOption<T> {
        self.close_local_sender();
        let guard = self
            .receiver
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // A receiver moved out as a `chn[rx, T]` value leaves the owning
        // binding unable to receive: report closure rather than blocking.
        let Some(receiver) = guard.as_ref() else {
            self.receiver_closed.store(true, Ordering::Release);
            return None.into();
        };
        match receiver.recv() {
            Ok(value) => Some(value).into(),
            Err(_) => {
                self.receiver_closed.store(true, Ordering::Release);
                None.into()
            }
        }
    }

    pub fn try_receive(&self) -> FolOption<T> {
        self.close_local_sender();
        let guard = self
            .receiver
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(receiver) = guard.as_ref() else {
            self.receiver_closed.store(true, Ordering::Release);
            return None.into();
        };
        match receiver.try_recv() {
            Ok(value) => Some(value).into(),
            Err(mpsc::TryRecvError::Empty) => None.into(),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.receiver_closed.store(true, Ordering::Release);
                None.into()
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.receiver_closed.load(Ordering::Acquire)
    }
}

pub fn yield_processor() {
    std::thread::yield_now();
}

#[derive(Debug)]
pub struct FolSender<T>(mpsc::Sender<T>);

impl<T> FolEchoFormat for FolSender<T> {
    fn fol_echo_format(&self) -> String {
        "<channel sender>".to_string()
    }
}

impl<T> Clone for FolSender<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Default for FolSender<T> {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        drop(receiver);
        Self(sender)
    }
}

impl<T> FolSender<T> {
    pub fn send(&self, value: T) -> Result<(), T> {
        self.0.send(value).map_err(|error| error.0)
    }
}

/// A first-class `chn[rx, T]` receiver endpoint value (V3_MEM §8.2). Receivers
/// are unique: unlike `FolSender`, this handle is move-only and never `Clone`.
#[derive(Debug)]
pub struct FolReceiver<T> {
    receiver: mpsc::Receiver<T>,
    /// Latched once every sender is gone, mirroring `FolChannel`, so a `select`
    /// without a default arm can tell that a receiver will never yield again.
    closed: AtomicBool,
}

impl<T> Default for FolReceiver<T> {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        drop(sender);
        Self {
            receiver,
            closed: AtomicBool::new(true),
        }
    }
}

impl<T> FolReceiver<T> {
    fn new(receiver: mpsc::Receiver<T>) -> Self {
        Self {
            receiver,
            closed: AtomicBool::new(false),
        }
    }

    pub fn receive_optional(&self) -> FolOption<T> {
        match self.receiver.recv() {
            Ok(value) => Some(value).into(),
            Err(_) => {
                self.closed.store(true, Ordering::Release);
                None.into()
            }
        }
    }

    pub fn try_receive(&self) -> FolOption<T> {
        match self.receiver.try_recv() {
            Ok(value) => Some(value).into(),
            Err(mpsc::TryRecvError::Empty) => None.into(),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.closed.store(true, Ordering::Release);
                None.into()
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
pub struct FolMutex<T> {
    value: Arc<Mutex<T>>,
}

impl<T: Default> Default for FolMutex<T> {
    fn default() -> Self {
        Self {
            value: Arc::new(Mutex::new(T::default())),
        }
    }
}

impl<T> Clone for FolMutex<T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
        }
    }
}

impl<T> FolMutex<T> {
    pub fn from_value(value: T) -> Self {
        Self {
            value: Arc::new(Mutex::new(value)),
        }
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, T> {
        self.value.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Put `value` under the existing lock rather than swapping the handle.
    /// A guard borrows the place its handle lives in, so assigning that place
    /// is what a routine holding a guard elsewhere in its block graph cannot
    /// do; replacing the guarded value leaves the place alone.
    pub fn replace_value(&self, value: T) {
        *self.lock() = value;
    }

    pub fn with<R>(&self, read: impl FnOnce(&T) -> R) -> R {
        let value = self.lock();
        read(&value)
    }

    pub fn with_mut<R>(&self, write: impl FnOnce(&mut T) -> R) -> R {
        let mut value = self.lock();
        write(&mut value)
    }
}

/// Write a line to stdout, treating a closed pipe as a normal end.
///
/// `println!` PANICS when the reader is gone, so `prog | head -2` used to end
/// with a Rust panic and exit 101 — a stack trace naming a std source file, for
/// something every Unix tool does silently. A broken pipe means the consumer
/// stopped listening, which is not this program's failure.
pub fn echo<T: FolEchoFormat>(value: T) -> T {
    echo_ref(&value);
    value
}

fn handle_stdout_error(error: std::io::Error) {
    if error.kind() == std::io::ErrorKind::BrokenPipe {
        std::process::exit(0);
    }
    note_os_error(&error);
}

pub fn echo_ref<T: FolEchoFormat>(value: &T) {
    use std::io::Write as _;
    let rendered = value.fol_echo_format();
    let mut out = std::io::stdout().lock();
    if let Err(error) = writeln!(out, "{rendered}") {
        handle_stdout_error(error);
    }
}

/// Write a string to stdout without a trailing newline and flush it — the
/// frame-rendering primitive for terminal programs.
pub fn write(value: FolStr) -> FolStr {
    write_ref(&value);
    value
}

pub fn write_ref(value: &FolStr) {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    if let Err(error) = write!(out, "{}", value.as_str()).and_then(|()| out.flush()) {
        handle_stdout_error(error);
    }
}

struct KeyFeedState {
    buffered: std::collections::VecDeque<crate::value::FolInt>,
    closed: bool,
    waiting_readers: usize,
    in_flight: usize,
}

struct KeyFeed {
    requests: std::sync::mpsc::Sender<()>,
    shared: Arc<(Mutex<KeyFeedState>, std::sync::Condvar)>,
}

impl KeyFeed {
    fn spawn_with<F>(mut read_one: F) -> Self
    where
        F: FnMut() -> crate::value::FolInt + Send + 'static,
    {
        let (request_sender, request_receiver) = std::sync::mpsc::channel::<()>();
        let shared = Arc::new((
            Mutex::new(KeyFeedState {
                buffered: std::collections::VecDeque::new(),
                closed: false,
                waiting_readers: 0,
                in_flight: 0,
            }),
            std::sync::Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        std::thread::spawn(move || {
            let (lock, ready) = &*worker_shared;
            while request_receiver.recv().is_ok() {
                let value = read_one();
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                state.in_flight = state.in_flight.saturating_sub(1);
                if value == -1 {
                    state.closed = true;
                    ready.notify_all();
                    break;
                }
                state.buffered.push_back(value);
                ready.notify_one();
            }
        });
        KeyFeed {
            requests: request_sender,
            shared,
        }
    }

    fn request_if_needed(&self, state: &mut KeyFeedState, ready: &std::sync::Condvar) {
        if !state.closed && state.buffered.is_empty() && state.in_flight == 0 {
            if self.requests.send(()).is_ok() {
                state.in_flight += 1;
            } else {
                state.closed = true;
                ready.notify_all();
            }
        }
    }

    fn wake_next_if_waiting(&self, state: &mut KeyFeedState, ready: &std::sync::Condvar) {
        if state.waiting_readers == 0 {
            return;
        }
        if !state.buffered.is_empty() || state.closed {
            ready.notify_one();
        } else {
            self.request_if_needed(state, ready);
        }
    }

    fn idle(&self) -> bool {
        let (lock, _) = &*self.shared;
        lock.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .in_flight
            == 0
    }

    fn read_blocking(&self) -> crate::value::FolInt {
        let (lock, ready) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(byte) = state.buffered.pop_front() {
                self.wake_next_if_waiting(&mut state, ready);
                return byte;
            }
            if state.closed {
                return -1;
            }
            self.request_if_needed(&mut state, ready);
            if state.closed {
                return -1;
            }
            state.waiting_readers += 1;
            state = ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.waiting_readers -= 1;
        }
    }

    fn read_timeout(&self, timeout_ms: crate::value::FolInt) -> crate::value::FolInt {
        let (lock, ready) = &*self.shared;
        let timeout = std::time::Duration::from_millis(timeout_ms.max(0) as u64);
        let deadline = std::time::Instant::now().checked_add(timeout);
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(byte) = state.buffered.pop_front() {
                self.wake_next_if_waiting(&mut state, ready);
                return byte;
            }
            if state.closed {
                return -1;
            }
            self.request_if_needed(&mut state, ready);
            if state.closed {
                return -1;
            }
            let Some(end) = deadline else {
                state.waiting_readers += 1;
                state = ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.waiting_readers -= 1;
                continue;
            };
            let remaining = end.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return -2;
            }
            state.waiting_readers += 1;
            let (next, wait_result) = ready
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
            state.waiting_readers -= 1;
            if wait_result.timed_out() && state.buffered.is_empty() && !state.closed {
                return -2;
            }
        }
    }
}

fn key_feed() -> &'static KeyFeed {
    static FEED: std::sync::OnceLock<KeyFeed> = std::sync::OnceLock::new();
    FEED.get_or_init(|| {
        KeyFeed::spawn_with(|| {
            use std::io::Read as _;
            let mut stdin = std::io::stdin();
            let mut buffer = [0u8; 1];
            match stdin.read(&mut buffer) {
                Ok(1) => crate::value::FolInt::from(buffer[0]),
                _ => -1,
            }
        })
    })
}

/// Block for one byte of standard input. Yields -1 at end of input so callers
/// can end their read loop without a recoverable shell.
pub fn read_key() -> crate::value::FolInt {
    key_feed().read_blocking()
}

/// One byte of standard input within a timeout: the byte value, -2 when the
/// timeout elapses first, or -1 at end of input.
pub fn read_key_ms(timeout_ms: crate::value::FolInt) -> crate::value::FolInt {
    key_feed().read_timeout(timeout_ms)
}

/// Whether the shared reader is parked, i.e. nothing is competing for stdin.
pub fn stdin_is_idle() -> bool {
    key_feed().idle()
}

/// The substring at a byte offset and length, clamped to the string and snapped
/// to UTF-8 boundaries.
///
/// Both ends move *forward* to a boundary: a start inside a character skips the
/// partial character rather than emitting half of it, and a length that stops
/// inside one takes the whole character. Moving them in opposite directions is
/// what used to let the start overtake the end and panic the program on a slice
/// like `sub("héllo", 2, 0)`, so the end is pinned to the start before it snaps.
pub fn str_sub(
    text: impl AsRef<str>,
    start: crate::value::FolInt,
    len: crate::value::FolInt,
) -> FolStr {
    let source = text.as_ref();
    let total = source.len();

    let mut from = start.clamp(0, total as i64) as usize;
    while from < total && !source.is_char_boundary(from) {
        from += 1;
    }

    let mut until = (start.max(0) as usize)
        .saturating_add(len.max(0) as usize)
        .min(total)
        .max(from);
    while until < total && !source.is_char_boundary(until) {
        until += 1;
    }

    FolStr::new(&source[from..until])
}

/// Char-indexed access. `.len`, `str_sub`, `str_find` and `str_byte` are the
/// BYTE world; these are the char world. `str_char_index` is the only sanctioned
/// bridge between them. Mixing the two silently mangles multi-byte text — the
/// bug that made `to_upper("héllo")` return `"HLLO"`.
pub fn str_char_len(text: FolStr) -> crate::value::FolInt {
    text.as_str().chars().count() as crate::value::FolInt
}

pub fn str_byte_len(text: FolStr) -> crate::value::FolInt {
    text.as_str().len() as crate::value::FolInt
}

/// The character at a char index. Out of range faults, matching an indexed read
/// rather than `str_byte`'s -1: there is no `chr` sentinel to return.
pub fn str_char(text: FolStr, index: crate::value::FolInt) -> crate::value::FolChar {
    let source = text.as_str();
    usize::try_from(index)
        .ok()
        .and_then(|index| source.chars().nth(index))
        .unwrap_or_else(|| {
            panic!(
                "fol runtime fault: char index out of bounds: the char len is {} but the index is {index}",
                source.chars().count()
            );
        })
}

/// The BYTE offset where char `index` begins, so a char position can be handed
/// to `str_sub`. `index == char_len` yields the byte length, which makes it
/// usable as an exclusive end bound.
pub fn str_char_index(text: FolStr, index: crate::value::FolInt) -> crate::value::FolInt {
    let source = text.as_str();
    let Ok(index) = usize::try_from(index) else {
        return -1;
    };
    source
        .char_indices()
        .map(|(offset, _)| offset)
        .chain(std::iter::once(source.len()))
        .nth(index)
        .map_or(-1, |offset| offset as crate::value::FolInt)
}

pub fn str_chars(text: FolStr) -> FolVec<crate::value::FolChar> {
    FolVec::from_items(text.as_str().chars().collect())
}

pub fn str_from_chars(chars: FolVec<crate::value::FolChar>) -> FolStr {
    FolStr::new(chars.as_slice().iter().collect::<String>())
}

/// Whether the bytes are well-formed UTF-8. A `FolStr` built inside FOL always
/// is; one read from a socket or a file may not be.
pub fn str_valid_utf8(text: FolStr) -> crate::value::FolBool {
    std::str::from_utf8(text.as_str().as_bytes()).is_ok()
}

/// How many threads can actually run at once. Spawning more workers than this
/// adds scheduling cost without adding throughput, so it is what a worker pool
/// should size itself from. Falls back to 1 when the OS will not say.
pub fn cpu_count() -> crate::value::FolInt {
    std::thread::available_parallelism().map_or(1, |count| count.get() as crate::value::FolInt)
}

/// Hand the rest of this time slice back. A spin loop without it starves the
/// thread it is waiting on, which on a single core means it never finishes.
pub fn thread_yield() -> crate::value::FolInt {
    std::thread::yield_now();
    0
}

/// A small dense integer per thread. Rust's `ThreadId` is opaque and not an
/// integer, so ids are handed out in first-call order — stable within a run,
/// meaningless across runs, which is all a log line needs.
pub fn thread_id() -> crate::value::FolInt {
    static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
    thread_local! {
        static ID: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }
    ID.with(|slot| {
        if slot.get() == 0 {
            slot.set(NEXT.fetch_add(1, Ordering::Relaxed));
        }
        slot.get()
    })
}

/// Shared counters as integer handles, the same shape as sockets. A `mux[T]`
/// would also work and is the right tool for compound state, but a lock per
/// counter is heavy when the only operation is an increment — that is exactly
/// what atomics are for.
///
/// The `Arc` is cloned OUT of the registry before the operation, so the map lock
/// is never held across one. Consistent with the socket rule, and it keeps
/// contention on the counter rather than on the registry.
const ATOMIC_CHUNK_SHIFT: usize = 10;
const ATOMIC_CHUNK_SIZE: usize = 1 << ATOMIC_CHUNK_SHIFT;
const ATOMIC_MAX_CHUNKS: usize = 1024;
const ATOMIC_SLAB_CAPACITY: usize = ATOMIC_CHUNK_SIZE * ATOMIC_MAX_CHUNKS;

struct AtomicSlabEntry {
    value: std::sync::atomic::AtomicI64,
    ready: std::sync::atomic::AtomicBool,
}

type AtomicSlabChunk = Box<[AtomicSlabEntry]>;

struct AtomicSlab {
    chunks: Box<[OnceLock<AtomicSlabChunk>]>,
    overflow:
        Mutex<std::collections::HashMap<crate::value::FolInt, Arc<std::sync::atomic::AtomicI64>>>,
}

fn atomic_slab() -> &'static AtomicSlab {
    static SLAB: OnceLock<AtomicSlab> = OnceLock::new();
    SLAB.get_or_init(|| {
        let mut chunks = Vec::with_capacity(ATOMIC_MAX_CHUNKS);
        for _ in 0..ATOMIC_MAX_CHUNKS {
            chunks.push(OnceLock::new());
        }
        AtomicSlab {
            chunks: chunks.into_boxed_slice(),
            overflow: Mutex::new(std::collections::HashMap::new()),
        }
    })
}

#[inline]
fn atomic_slab_slot(handle: crate::value::FolInt) -> Option<&'static std::sync::atomic::AtomicI64> {
    if handle <= 0 {
        return None;
    }
    let idx = (handle - 1) as usize;
    if idx >= ATOMIC_SLAB_CAPACITY {
        return None;
    }
    let chunk = atomic_slab().chunks[idx >> ATOMIC_CHUNK_SHIFT].get()?;
    let entry = &chunk[idx & (ATOMIC_CHUNK_SIZE - 1)];
    if entry.ready.load(Ordering::Acquire) {
        Some(&entry.value)
    } else {
        None
    }
}

fn atomic_overflow_slot(handle: crate::value::FolInt) -> Option<Arc<std::sync::atomic::AtomicI64>> {
    if handle <= 0 || ((handle - 1) as usize) < ATOMIC_SLAB_CAPACITY {
        return None;
    }
    atomic_slab()
        .overflow
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&handle)
        .cloned()
}

pub fn atomic_new(initial: crate::value::FolInt) -> crate::value::FolInt {
    static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    let idx = (handle - 1) as usize;
    let slab = atomic_slab();
    if idx < ATOMIC_SLAB_CAPACITY {
        let chunk = slab.chunks[idx >> ATOMIC_CHUNK_SHIFT].get_or_init(|| {
            let mut entries = Vec::with_capacity(ATOMIC_CHUNK_SIZE);
            for _ in 0..ATOMIC_CHUNK_SIZE {
                entries.push(AtomicSlabEntry {
                    value: std::sync::atomic::AtomicI64::new(0),
                    ready: std::sync::atomic::AtomicBool::new(false),
                });
            }
            entries.into_boxed_slice()
        });
        let entry = &chunk[idx & (ATOMIC_CHUNK_SIZE - 1)];
        entry.value.store(initial, Ordering::Relaxed);
        entry.ready.store(true, Ordering::Release);
    } else {
        slab.overflow
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(handle, Arc::new(std::sync::atomic::AtomicI64::new(initial)));
    }
    handle
}

#[inline]
pub fn atomic_load(handle: crate::value::FolInt) -> crate::value::FolInt {
    if let Some(slot) = atomic_slab_slot(handle) {
        return slot.load(Ordering::SeqCst);
    }
    atomic_overflow_slot(handle).map_or(0, |slot| slot.load(Ordering::SeqCst))
}

#[inline]
pub fn atomic_store(
    handle: crate::value::FolInt,
    value: crate::value::FolInt,
) -> crate::value::FolInt {
    if let Some(slot) = atomic_slab_slot(handle) {
        slot.store(value, Ordering::SeqCst);
        return 0;
    }
    match atomic_overflow_slot(handle) {
        Some(slot) => {
            slot.store(value, Ordering::SeqCst);
            0
        }
        None => -1,
    }
}

/// Adds and returns the value BEFORE the addition, so concurrent callers each
/// get a distinct number — that is what makes it usable as a ticket dispenser.
#[inline]
pub fn atomic_add(
    handle: crate::value::FolInt,
    delta: crate::value::FolInt,
) -> crate::value::FolInt {
    if let Some(slot) = atomic_slab_slot(handle) {
        return slot.fetch_add(delta, Ordering::SeqCst);
    }
    atomic_overflow_slot(handle).map_or(0, |slot| slot.fetch_add(delta, Ordering::SeqCst))
}

/// Compare-and-swap. Returns the value that was actually there: equal to
/// `expected` means the swap happened, anything else means it did not and tells
/// the caller what to retry against.
#[inline]
pub fn atomic_cas(
    handle: crate::value::FolInt,
    expected: crate::value::FolInt,
    desired: crate::value::FolInt,
) -> crate::value::FolInt {
    if let Some(slot) = atomic_slab_slot(handle) {
        return match slot.compare_exchange(expected, desired, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(previous) => previous,
            Err(actual) => actual,
        };
    }
    let Some(slot) = atomic_overflow_slot(handle) else {
        return -1;
    };
    match slot.compare_exchange(expected, desired, Ordering::SeqCst, Ordering::SeqCst) {
        Ok(previous) => previous,
        Err(actual) => actual,
    }
}

/// Compares two byte strings in time that depends only on their length, never
/// on where they first differ. The ordinary `==` returns as soon as it finds a
/// mismatching byte, so an attacker who can time the comparison learns how many
/// leading bytes they guessed right and can recover a secret byte by byte. No
/// amount of care in FOL fixes that — a FOL loop compiles to the same early
/// exit — which is why this has to be an intrinsic.
///
/// Length is treated as public, as it is in every constant-time comparison:
/// unequal lengths return immediately. Use this for tokens, MACs, and password
/// hashes; use `==` for everything else, since this is slower by design.
pub fn bytes_equal_ct(left: FolStr, right: FolStr) -> crate::value::FolBool {
    let left = left.as_str().as_bytes();
    let right = right.as_str().as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (l, r) in left.iter().zip(right.iter()) {
        difference |= l ^ r;
    }
    // Keeps the optimizer from proving the accumulator can be tested early and
    // reintroducing the branch this whole routine exists to avoid.
    std::hint::black_box(difference) == 0
}

const SIPHASH_KEY_LOW: u64 = 0;
const SIPHASH_KEY_HIGH: u64 = 0;

fn siphash_round(v: &mut [u64; 4]) {
    v[0] = v[0].wrapping_add(v[1]);
    v[1] = v[1].rotate_left(13);
    v[1] ^= v[0];
    v[0] = v[0].rotate_left(32);
    v[2] = v[2].wrapping_add(v[3]);
    v[3] = v[3].rotate_left(16);
    v[3] ^= v[2];
    v[0] = v[0].wrapping_add(v[3]);
    v[3] = v[3].rotate_left(21);
    v[3] ^= v[0];
    v[2] = v[2].wrapping_add(v[1]);
    v[1] = v[1].rotate_left(17);
    v[1] ^= v[2];
    v[2] = v[2].rotate_left(32);
}

/// SipHash-2-4, written out rather than delegated to Rust's `DefaultHasher`,
/// which is explicitly documented as unstable across Rust releases. A hash a
/// program can persist or shard on must not change when the compiler is
/// upgraded, so the algorithm is pinned here.
fn siphash24(key_low: u64, key_high: u64, data: &[u8]) -> u64 {
    let mut v: [u64; 4] = [
        key_low ^ 0x736f_6d65_7073_6575,
        key_high ^ 0x646f_7261_6e64_6f6d,
        key_low ^ 0x6c79_6765_6e65_7261,
        key_high ^ 0x7465_6462_7974_6573,
    ];
    let mut chunks = data.chunks_exact(8);
    for chunk in chunks.by_ref() {
        let word = u64::from_le_bytes(chunk.try_into().expect("chunks_exact(8) yields 8 bytes"));
        v[3] ^= word;
        siphash_round(&mut v);
        siphash_round(&mut v);
        v[0] ^= word;
    }
    // The final word packs the tail below the length's low byte, which is what
    // makes "ab" and "ab\0" hash differently.
    let tail = chunks.remainder();
    let mut last = (data.len() as u64 & 0xff) << 56;
    for (index, byte) in tail.iter().enumerate() {
        last |= u64::from(*byte) << (8 * index);
    }
    v[3] ^= last;
    siphash_round(&mut v);
    siphash_round(&mut v);
    v[0] ^= last;
    v[2] ^= 0xff;
    for _ in 0..4 {
        siphash_round(&mut v);
    }
    v[0] ^ v[1] ^ v[2] ^ v[3]
}

/// Stable 64-bit SipHash-2-4 over raw bytes.
pub fn hash_bytes(bytes: FolVec<u8>) -> crate::value::FolInt {
    siphash24(SIPHASH_KEY_LOW, SIPHASH_KEY_HIGH, bytes.as_slice()) as crate::value::FolInt
}

/// The call stack at this point, captured regardless of `RUST_BACKTRACE`.
///
/// Frames carry the emitted Rust symbol names, so FOL routines appear under
/// their generated spelling rather than their source spelling, and inlining may
/// drop frames entirely in an optimized build. It is a debugging aid, not
/// something to parse.
pub fn backtrace() -> FolStr {
    FolStr::new(std::backtrace::Backtrace::force_capture().to_string())
}

// The reason the last hosted call failed.
//
// Every fallible intrinsic here reports failure as a sentinel — `-1`, or an
// empty string — which says that something went wrong and nothing about what.
// A program could not tell a missing file from an unreadable one, so it could
// not print the message a user needs. This is errno's shape: the call reports
// success or failure, and the reason is fetched afterwards.
//
// Thread-local, because two threads failing at once must not overwrite each
// other's reason. Cleared on success, so a stale reason is never read as a
// fresh one.
thread_local! {
    static LAST_OS_ERROR: std::cell::RefCell<Option<(crate::value::FolInt, String)>> =
        const { std::cell::RefCell::new(None) };
}

/// Stable codes, so a program can branch on the reason instead of matching the
/// message text. The numbers are part of the surface and must not be renumbered;
/// `std::os` exports them by name.
fn os_error_code(kind: std::io::ErrorKind) -> crate::value::FolInt {
    use std::io::ErrorKind;
    match kind {
        ErrorKind::NotFound => 1,
        ErrorKind::PermissionDenied => 2,
        ErrorKind::AlreadyExists => 3,
        ErrorKind::ConnectionRefused => 4,
        ErrorKind::ConnectionReset => 5,
        ErrorKind::ConnectionAborted => 6,
        ErrorKind::NotConnected => 7,
        ErrorKind::AddrInUse => 8,
        ErrorKind::AddrNotAvailable => 9,
        ErrorKind::BrokenPipe => 10,
        ErrorKind::WouldBlock => 11,
        ErrorKind::TimedOut => 12,
        ErrorKind::InvalidInput => 13,
        ErrorKind::InvalidData => 14,
        ErrorKind::UnexpectedEof => 15,
        ErrorKind::Interrupted => 16,
        ErrorKind::WriteZero => 17,
        // Everything else, including the kinds still unstable in Rust, so that
        // a toolchain upgrade cannot silently change an existing code.
        _ => 99,
    }
}

pub(crate) fn note_os_error(error: &std::io::Error) {
    let recorded = (os_error_code(error.kind()), error.to_string());
    LAST_OS_ERROR.with(|slot| *slot.borrow_mut() = Some(recorded));
}

pub(crate) fn clear_os_error() {
    LAST_OS_ERROR.with(|slot| *slot.borrow_mut() = None);
}

/// The `()`-returning form: 0 on success, -1 on failure.
fn report_unit(result: std::io::Result<()>) -> crate::value::FolInt {
    match result {
        Ok(()) => {
            clear_os_error();
            0
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// The last failure's message, or `""` when the last hosted call succeeded.
pub fn os_error() -> FolStr {
    LAST_OS_ERROR.with(|slot| match slot.borrow().as_ref() {
        Some((_, message)) => FolStr::new(message.as_str()),
        None => FolStr::new(""),
    })
}

/// The last failure's stable code, or 0 when the last hosted call succeeded.
pub fn os_error_kind() -> crate::value::FolInt {
    LAST_OS_ERROR.with(|slot| slot.borrow().as_ref().map_or(0, |(code, _)| *code))
}

// Seconds to add to UTC to get local time, e.g. 7200 for CEST.
//
// `time_parts` works in UTC, so without this every timestamp a program prints
// is wrong for its reader. The offset is read by asking the C library rather
// than parsing TZif ourselves: `localtime_r` applies the whole zone database
// including the DST rule that applies at that instant, which is the part a
// hand-rolled reader gets wrong.
//
// Takes the instant because the offset is not a constant — the same zone is
// +3600 in January and +7200 in July.
extern "C" {
    fn localtime_r(time: *const core::ffi::c_long, result: *mut CTm) -> *mut CTm;
    fn tzset();
}

#[repr(C)]
#[derive(Default)]
struct CTm {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
    gmtoff: core::ffi::c_long,
    zone: *const std::ffi::c_char,
}

pub fn tz_offset_sec(epoch_secs: crate::value::FolInt) -> crate::value::FolInt {
    #[allow(irrefutable_let_patterns)]
    let Ok(when) = core::ffi::c_long::try_from(epoch_secs) else {
        return 0;
    };
    let _shared = ENV_LOCK
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    unsafe { tzset() };
    let mut parts = CTm {
        zone: std::ptr::null(),
        ..Default::default()
    };
    let filled = unsafe { localtime_r(&when as *const core::ffi::c_long, &mut parts as *mut CTm) };
    if filled.is_null() {
        return 0;
    }
    parts.gmtoff as crate::value::FolInt
}

/// The absolute path with symlinks and `..` resolved on disk.
///
/// `std::path::normalize` resolves `..` textually, which is a different answer
/// whenever a symlink is involved and therefore cannot decide whether a path
/// stays inside an allowed directory. This asks the filesystem, so the path
/// must exist. Empty string on failure, with the reason in `os_error`.
pub fn realpath(path: FolStr) -> FolStr {
    match std::fs::canonicalize(path.as_str()) {
        Ok(resolved) => {
            clear_os_error();
            FolStr::new(resolved.to_string_lossy().into_owned())
        }
        Err(error) => {
            note_os_error(&error);
            FolStr::new("")
        }
    }
}

/// Creates a new empty file with a unique name in the temp directory and
/// returns its path.
///
/// The point is the create: writing a config safely means writing a temp file
/// and renaming it over the target, and `rename_file` already exists. Choosing
/// a name in FOL and then opening it would race — another process could take
/// the name in between — so the create has to be exclusive, which is what this
/// does.
pub fn temp_file(prefix: FolStr) -> FolStr {
    let mut attempt = 0u32;
    loop {
        let candidate = std::env::temp_dir().join(format!(
            "{}{}-{}-{}",
            prefix.as_str(),
            std::process::id(),
            attempt,
            mono_ns()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            // The exclusive create is what makes the name ours: it fails rather
            // than opening a file somebody else just made.
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => {
                clear_os_error();
                return FolStr::new(candidate.to_string_lossy().into_owned());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempt < 64 => {
                attempt += 1;
            }
            Err(error) => {
                note_os_error(&error);
                return FolStr::new("");
            }
        }
    }
}

// Advisory whole-file lock on an open handle, via `flock`.
//
// This is how a program stays single-instance: take an exclusive lock on a
// known path and exit if another process already holds it. `exclusive` false
// takes a shared (read) lock. `wait` false returns -1 immediately rather than
// blocking, so a caller can report "already running" instead of hanging.
//
// Advisory means it only binds processes that also ask; it does not stop an
// unrelated writer.
extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

/// Look up the live `FdEntry` for an open file or pipe handle.
fn flock_entry(handle: crate::value::FolInt) -> Option<Arc<crate::unix::fd::FdEntry>> {
    crate::unix::fd::fd_table().get(handle).filter(|entry| {
        matches!(
            entry.kind(),
            crate::unix::fd::FdKind::File | crate::unix::fd::FdKind::Pipe
        )
    })
}

pub fn file_lock(
    handle: crate::value::FolInt,
    exclusive: crate::value::FolBool,
    wait: crate::value::FolBool,
) -> crate::value::FolInt {
    const LOCK_SH: i32 = 1;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    let Some(entry) = flock_entry(handle) else {
        note_os_error(&std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "unknown file handle",
        ));
        return -1;
    };
    let mut operation = if exclusive { LOCK_EX } else { LOCK_SH };
    if !wait {
        operation |= LOCK_NB;
    }
    // SAFETY: `entry` retains the descriptor open across the blocking call.
    match crate::unix::eintr_retry(|| unsafe { flock(entry.raw_fd(), operation) as isize }) {
        Ok(_) => {
            clear_os_error();
            0
        }
        Err(err) => {
            note_os_error(&err);
            -1
        }
    }
}

pub fn file_unlock(handle: crate::value::FolInt) -> crate::value::FolInt {
    const LOCK_UN: i32 = 8;
    let Some(entry) = flock_entry(handle) else {
        note_os_error(&std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "unknown file handle",
        ));
        return -1;
    };
    // SAFETY: `entry` retains the descriptor open across the call.
    match crate::unix::eintr_retry(|| unsafe { flock(entry.raw_fd(), LOCK_UN) as isize }) {
        Ok(_) => {
            clear_os_error();
            0
        }
        Err(err) => {
            note_os_error(&err);
            -1
        }
    }
}

/// Creates a symbolic link at `link` pointing to `target`.
///
/// `read_link` could already follow one; nothing could make one, which made the
/// surface asymmetric and left any program that manages a `current -> release`
/// symlink unwritable.
pub fn make_symlink(target: FolStr, link: FolStr) -> crate::value::FolInt {
    report_unit(std::os::unix::fs::symlink(target.as_str(), link.as_str()))
}

/// Removes an environment variable, which setting it to `""` does not do: an
/// empty value is still a present variable, and a child process can tell the
/// difference.
pub fn unset_env_var(name: FolStr) -> crate::value::FolInt {
    if let Some(error) = invalid_env_entry(name.as_str(), None) {
        note_os_error(&error);
        return -1;
    }
    let _exclusive = ENV_LOCK
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::env::remove_var(name.as_str());
    clear_os_error();
    0
}

#[derive(Clone, Copy)]
pub(crate) enum ChildWaitDetail {
    Running,
    Exited(crate::value::FolInt),
    Signaled(crate::value::FolInt),
}

enum ChildState {
    Live(std::process::Child),
    Done(ChildWaitDetail),
}

struct ChildSlot {
    state: ChildState,
    waiting: bool,
}

impl ChildSlot {
    fn status_detail(status: std::process::ExitStatus) -> ChildWaitDetail {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            if let Some(sig) = status.signal() {
                return ChildWaitDetail::Signaled(sig as crate::value::FolInt);
            }
        }
        ChildWaitDetail::Exited(status.code().unwrap_or(-1) as crate::value::FolInt)
    }

    fn poll_detail(&mut self) -> std::io::Result<ChildWaitDetail> {
        match &mut self.state {
            ChildState::Done(detail) => Ok(*detail),
            ChildState::Live(child) => match child.try_wait()? {
                None => Ok(ChildWaitDetail::Running),
                Some(status) => {
                    let detail = Self::status_detail(status);
                    self.state = ChildState::Done(detail);
                    Ok(detail)
                }
            },
        }
    }

    fn poll(&mut self) -> std::io::Result<Option<crate::value::FolInt>> {
        match self.poll_detail()? {
            ChildWaitDetail::Running => Ok(None),
            ChildWaitDetail::Exited(code) => Ok(Some(code)),
            ChildWaitDetail::Signaled(_) => Ok(Some(-1)),
        }
    }
}

pub(crate) fn child_wait_detail(
    handle: crate::value::FolInt,
    block: crate::value::FolBool,
) -> std::io::Result<ChildWaitDetail> {
    let Some(slot) = child_slot(handle) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "unknown child handle",
        ));
    };
    if !block {
        let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
        if guard.waiting {
            return Ok(ChildWaitDetail::Running);
        }
        return guard.poll_detail();
    }
    #[cfg(unix)]
    let pid = {
        let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
        if guard.waiting {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "child wait already in progress",
            ));
        }
        if let ChildState::Done(detail) = guard.state {
            children()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&handle);
            return Ok(detail);
        }
        guard.waiting = true;
        match &guard.state {
            ChildState::Live(child) => child.id() as i32,
            ChildState::Done(detail) => return Ok(*detail),
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        const P_PID: i32 = 1;
        const WNOHANG: i32 = 1;
        const WEXITED: i32 = 4;
        #[cfg(target_os = "linux")]
        const WNOWAIT: i32 = 0x0100_0000;
        #[cfg(not(target_os = "linux"))]
        const WNOWAIT: i32 = 0x0000_0020;

        #[repr(C)]
        struct SigInfoRaw {
            _words: [u64; 16],
        }

        extern "C" {
            fn waitid(idtype: i32, id: u32, infop: *mut SigInfoRaw, options: i32) -> i32;
            fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        }
        // Wait unlocked with WNOWAIT while keeping the child unreaped.
        let mut info = SigInfoRaw { _words: [0; 16] };
        loop {
            let rc = unsafe { waitid(P_PID, pid as u32, &mut info, WEXITED | WNOWAIT) };
            if rc == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
            guard.waiting = false;
            return Err(err);
        }
        // Reap the exited child while holding the slot lock.
        let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
        if let ChildState::Done(detail) = guard.state {
            children()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&handle);
            return Ok(detail);
        }
        let mut raw_status: i32 = 0;
        let reap_rc = loop {
            let rc = unsafe { waitpid(pid, &mut raw_status, WNOHANG) };
            if rc < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break rc;
        };
        let final_rc = if reap_rc == 0 {
            loop {
                let rc = unsafe { waitpid(pid, &mut raw_status, 0) };
                if rc < 0
                    && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                {
                    continue;
                }
                break rc;
            }
        } else {
            reap_rc
        };
        if final_rc == pid {
            let detail = ChildSlot::status_detail(std::process::ExitStatus::from_raw(raw_status));
            guard.state = ChildState::Done(detail);
            children()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&handle);
            return Ok(detail);
        }
        let err = std::io::Error::last_os_error();
        guard.waiting = false;
        Err(err)
    }
    #[cfg(not(unix))]
    {
        {
            let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
            if guard.waiting {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "child wait already in progress",
                ));
            }
            guard.waiting = true;
        }
        let mut delay_us: u64 = 50;
        loop {
            {
                let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
                match guard.poll_detail() {
                    Ok(ChildWaitDetail::Running) => {}
                    Ok(done) => {
                        children()
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .remove(&handle);
                        return Ok(done);
                    }
                    Err(error) => {
                        guard.waiting = false;
                        return Err(error);
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_micros(delay_us));
            delay_us = (delay_us * 2).min(1000);
        }
    }
}

type ChildRegistry = std::collections::HashMap<crate::value::FolInt, Arc<Mutex<ChildSlot>>>;

fn children() -> &'static Mutex<ChildRegistry> {
    static CHILDREN: OnceLock<Mutex<ChildRegistry>> = OnceLock::new();
    CHILDREN.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn child_slot(handle: crate::value::FolInt) -> Option<Arc<Mutex<ChildSlot>>> {
    children()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&handle)
        .cloned()
}

fn reserve_handles(next: &std::sync::atomic::AtomicI64, count: i64) -> std::io::Result<i64> {
    next.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
        value.checked_add(count).filter(|_| value > 0 && count > 0)
    })
    .map_err(|_| std::io::Error::other("runtime handle space exhausted"))
}

pub(crate) fn spawn_registered_child(mut command: std::process::Command) -> crate::value::FolInt {
    static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
    let handle = match reserve_handles(&NEXT, 1) {
        Ok(handle) => handle,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    match command.spawn() {
        Ok(child) => {
            clear_os_error();
            children()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(
                    handle,
                    Arc::new(Mutex::new(ChildSlot {
                        state: ChildState::Live(child),
                        waiting: false,
                    })),
                );
            handle
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// Starts an inherited-stream child and returns its handle, or -1 on failure.
pub fn child_spawn(program: FolStr, args: FolVec<FolStr>) -> crate::value::FolInt {
    let mut command = std::process::Command::new(program.as_str());
    command.args(args.as_slice().iter().map(|arg| arg.as_str()));
    spawn_registered_child(command)
}

/// Starts a child with [stdin, stdout, stderr] selectors: 0 inherits, -1 discards,
/// and a positive file handle is duplicated. Caller handles remain owned.
pub fn child_spawn_io(
    program: FolStr,
    args: FolVec<FolStr>,
    streams: FolVec<crate::value::FolInt>,
) -> crate::value::FolInt {
    let prepare = || -> std::io::Result<std::process::Command> {
        let [input, output, error] = streams.as_slice() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected three child streams",
            ));
        };
        let stream = |handle: i64| -> std::io::Result<std::process::Stdio> {
            match handle {
                -1 => Ok(std::process::Stdio::null()),
                0 => Ok(std::process::Stdio::inherit()),
                value if value > 0 => clone_open_file(value).map(std::process::Stdio::from),
                _ => Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "invalid child stream selector",
                )),
            }
        };
        let mut command = std::process::Command::new(program.as_str());
        command.args(args.as_slice().iter().map(|arg| arg.as_str()));
        command
            .stdin(stream(*input)?)
            .stdout(stream(*output)?)
            .stderr(stream(*error)?);
        Ok(command)
    };
    match prepare() {
        Ok(command) => spawn_registered_child(command),
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// Returns an unreaped child's PID for logging, not an ownership token.
pub fn child_pid(handle: crate::value::FolInt) -> crate::value::FolInt {
    let Some(slot) = child_slot(handle) else {
        return -1;
    };
    let guard = slot.lock().unwrap_or_else(|error| error.into_inner());
    match &guard.state {
        ChildState::Live(child) => child.id() as crate::value::FolInt,
        ChildState::Done(_) => -1,
    }
}

/// Retains the exit status; returns -2 while running or -1 for an unknown handle.
pub fn child_try_wait(handle: crate::value::FolInt) -> crate::value::FolInt {
    let Some(slot) = child_slot(handle) else {
        return -1;
    };
    let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
    if guard.waiting {
        clear_os_error();
        return -2;
    }
    match guard.poll() {
        Ok(Some(code)) => {
            clear_os_error();
            code
        }
        Ok(None) => {
            clear_os_error();
            -2
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// Waits and consumes the handle. Concurrent polling/signaling remains available;
/// a second waiter returns -1. A failed wait leaves the handle available to retry.
pub fn child_wait(handle: crate::value::FolInt) -> crate::value::FolInt {
    match child_wait_detail(handle, true) {
        Ok(ChildWaitDetail::Exited(code)) => {
            clear_os_error();
            code
        }
        Ok(ChildWaitDetail::Signaled(_)) => {
            clear_os_error();
            -1
        }
        Ok(ChildWaitDetail::Running) => -1,
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// Signals only an unreaped child under its reap lock. Zero selects SIGKILL;
/// negative or non-i32 signal numbers are rejected without a signal syscall.
pub fn child_kill(
    handle: crate::value::FolInt,
    signum: crate::value::FolInt,
) -> crate::value::FolInt {
    let sig = match i32::try_from(signum) {
        Ok(0) => 9,
        Ok(value) if value > 0 => value,
        _ => {
            note_os_error(&std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid child signal",
            ));
            return -1;
        }
    };
    let Some(slot) = child_slot(handle) else {
        return -1;
    };
    let guard = slot.lock().unwrap_or_else(|error| error.into_inner());
    let ChildState::Live(child) = &guard.state else {
        return -1;
    };
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // The locked slot retains the unreaped child throughout the syscall.
    if unsafe { kill(child.id() as i32, sig) } == 0 {
        clear_os_error();
        0
    } else {
        note_os_error(&std::io::Error::last_os_error());
        -1
    }
}

/// Which of the given socket handles have data ready, waiting up to
/// `timeout_ms`. An empty result means the deadline passed or none remain live.
///
/// Without this, serving several connections means a thread per connection —
/// which FOL can do, and which stops scaling once the connections outnumber
/// what the scheduler should carry. This is the other shape: one thread, many
/// sockets.
///
/// A negative timeout waits until readiness or retirement of the watched handles.
pub fn poll_read(
    handles: FolVec<crate::value::FolInt>,
    timeout_ms: crate::value::FolInt,
) -> FolVec<crate::value::FolInt> {
    use std::time::{Duration, Instant};
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    extern "C" {
        fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
    }
    const POLLIN: i16 = 0x001;
    const POLLERR: i16 = 0x008;
    const POLLHUP: i16 = 0x010;
    const RETIREMENT_CHECK_MS: i32 = 20;

    let requested = handles.as_slice();
    let mut owners: Vec<(FolInt, Arc<crate::unix::fd::FdEntry>)> = requested
        .iter()
        .filter_map(|handle| {
            crate::unix::fd::fd_table()
                .get(*handle)
                .filter(|entry| {
                    matches!(
                        entry.kind(),
                        crate::unix::fd::FdKind::TcpListener
                            | crate::unix::fd::FdKind::TcpStream
                            | crate::unix::fd::FdKind::UdpSocket
                    )
                })
                .map(|entry| (*handle, entry))
        })
        .collect();
    let mut slots = Vec::with_capacity(owners.len());
    let started = Instant::now();
    let budget = (timeout_ms >= 0)
        .then(|| Duration::from_millis(i32::try_from(timeout_ms).unwrap_or(i32::MAX) as u64));
    while !owners.is_empty() {
        let timeout = budget.map_or(RETIREMENT_CHECK_MS, |budget| {
            let left = budget.saturating_sub(started.elapsed()).as_nanos();
            left.div_ceil(1_000_000).min(RETIREMENT_CHECK_MS as u128) as i32
        });
        slots.clear();
        slots.extend(owners.iter().map(|(_, socket)| PollFd {
            fd: socket.raw_fd(),
            events: POLLIN,
            revents: 0,
        }));
        let ready = unsafe { poll(slots.as_mut_ptr(), slots.len(), timeout) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                if budget.is_some_and(|budget| started.elapsed() >= budget) {
                    break;
                }
                continue;
            }
            note_os_error(&err);
            return FolVec::from_items(Vec::new());
        }
        let live = |(handle, snapshot): &(FolInt, Arc<crate::unix::fd::FdEntry>)| {
            crate::unix::fd::fd_table()
                .get(*handle)
                .is_some_and(|entry| Arc::ptr_eq(&entry, snapshot))
        };
        if ready > 0 {
            let result: Vec<_> = slots
                .iter()
                .zip(owners.iter())
                .filter(|(slot, owner)| {
                    slot.revents & (POLLIN | POLLERR | POLLHUP) != 0 && live(owner)
                })
                .map(|(_, (handle, _))| *handle)
                .collect();
            if !result.is_empty() {
                clear_os_error();
                return FolVec::from_items(result);
            }
        }
        if budget.is_some_and(|budget| started.elapsed() >= budget) {
            break;
        }
        owners.retain(live);
    }
    clear_os_error();
    FolVec::from_items(Vec::new())
}

/// The path this program was invoked as — argv[0].
///
/// `arg_at(0)` is the FIRST argument, not the program, so a usage message could
/// not name the command and a program could not re-exec itself.
pub fn arg_program() -> FolStr {
    FolStr::new(
        std::env::args_os()
            .next()
            .map(|arg| arg.to_string_lossy().into_owned())
            .unwrap_or_default(),
    )
}

fn clone_open_file(handle: crate::value::FolInt) -> std::io::Result<std::fs::File> {
    let entry = crate::unix::fd::fd_table()
        .get(handle)
        .filter(|entry| {
            matches!(
                entry.kind(),
                crate::unix::fd::FdKind::File | crate::unix::fd::FdKind::Pipe
            )
        })
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "unknown file handle")
        })?;
    entry.resource.try_clone_file()
}

/// Duplicates the descriptor before blocking I/O; duplicates share file offsets.
fn open_file_slot(handle: crate::value::FolInt) -> Option<std::fs::File> {
    match clone_open_file(handle) {
        Ok(file) => {
            clear_os_error();
            Some(file)
        }
        Err(error) => {
            note_os_error(&error);
            None
        }
    }
}

/// Creates an anonymous byte pipe as [read_handle, write_handle], or [-1, -1].
/// Both handles are independently closed with file_close and are close-on-exec.
pub fn pipe_open() -> FolVec<crate::value::FolInt> {
    #[cfg(unix)]
    let result = (|| -> std::io::Result<(i64, std::fs::File, std::fs::File)> {
        let first = crate::unix::fd::fd_table().reserve(2)?;
        let (reader, writer) = std::io::pipe()?;
        let reader = std::os::fd::OwnedFd::from(reader);
        let writer = std::os::fd::OwnedFd::from(writer);
        Ok((first, reader.into(), writer.into()))
    })();
    #[cfg(not(unix))]
    let result: std::io::Result<(i64, std::fs::File, std::fs::File)> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "file-handle pipes require a Unix host",
    ));
    match result {
        Ok((first, reader, writer)) => {
            crate::unix::fd::fd_table().insert_at(first, crate::unix::fd::FdResource::Pipe(reader));
            crate::unix::fd::fd_table()
                .insert_at(first + 1, crate::unix::fd::FdResource::Pipe(writer));
            clear_os_error();
            FolVec::from_items(vec![first, first + 1])
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(vec![-1, -1])
        }
    }
}

pub fn file_open(path: FolStr, mode: crate::value::FolInt) -> crate::value::FolInt {
    let mut options = std::fs::OpenOptions::new();
    match mode {
        0 => options.read(true),
        1 => options.write(true).create(true).truncate(true),
        2 => options.append(true).create(true),
        3 => options.read(true).write(true).create(true),
        _ => {
            note_os_error(&std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid file open mode",
            ));
            return -1;
        }
    };
    let opened = crate::unix::fd::fd_table()
        .reserve(1)
        .and_then(|handle| options.open(path.as_str()).map(|file| (handle, file)));
    let (handle, file) = match opened {
        Ok(pair) => pair,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    crate::unix::fd::fd_table().insert_at(handle, crate::unix::fd::FdResource::File(file));
    clear_os_error();
    handle
}

/// Reads up to count bytes. A short read is not EOF; a positive-sized empty
/// read is EOF only when os_error_kind is zero. Negative counts/unknown handles fail.
pub fn file_read(handle: crate::value::FolInt, count: crate::value::FolInt) -> FolVec<u8> {
    use std::io::Read;
    if count < 0 {
        note_os_error(&std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "negative read count",
        ));
        return FolVec::from_items(Vec::new());
    }
    let Some(mut file) = open_file_slot(handle) else {
        return FolVec::from_items(Vec::new());
    };
    if count == 0 {
        clear_os_error();
        return FolVec::from_items(Vec::new());
    }
    let read_len = usize::try_from(count)
        .unwrap_or(crate::unix::MAX_IO_CHUNK)
        .min(crate::unix::MAX_IO_CHUNK);
    let mut buffer = match crate::unix::alloc_io_buffer(read_len) {
        Ok(buf) => buf,
        Err(error) => {
            note_os_error(&error);
            return FolVec::from_items(Vec::new());
        }
    };
    let result = loop {
        match file.read(&mut buffer) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            other => break other,
        }
    };
    match result {
        Ok(read) => {
            clear_os_error();
            buffer.truncate(read);
            FolVec::from_items(buffer)
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

#[cfg(target_os = "linux")]
fn poll_file_handles(handles: &[FolInt], timeout_ms: i32) -> std::io::Result<Vec<FolInt>> {
    use std::{
        io,
        os::fd::AsRawFd,
        time::{Duration, Instant},
    };

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    extern "C" {
        fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
    }
    const READ: i16 = 0x001;
    const ERROR: i16 = 0x008;
    const HANGUP: i16 = 0x010;
    const INVALID: i16 = 0x020;
    let mut owners: Vec<_> = handles
        .iter()
        .map(|&id| clone_open_file(id).map(|file| (id, file)))
        .collect::<io::Result<_>>()?;
    let mut poll_fds = Vec::with_capacity(owners.len());
    let begin = Instant::now();
    let budget = Duration::from_millis(timeout_ms as u64);
    while !owners.is_empty() {
        poll_fds.clear();
        poll_fds.extend(owners.iter().map(|(_, file)| PollFd {
            fd: file.as_raw_fd(),
            events: READ,
            revents: 0,
        }));
        let remaining = budget.saturating_sub(begin.elapsed());
        let slice = remaining.as_nanos().div_ceil(1_000_000).min(20) as i32;
        // The owned duplicates keep the descriptors valid through this call.
        let count = unsafe { poll(poll_fds.as_mut_ptr(), poll_fds.len(), slice) };
        if count < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        } else if count > 0 {
            if poll_fds.iter().any(|slot| slot.revents & INVALID != 0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid poll descriptor",
                ));
            }
            let ready: Vec<_> = poll_fds
                .iter()
                .zip(&owners)
                .filter_map(|(slot, (id, _))| {
                    (slot.revents & (READ | ERROR | HANGUP) != 0
                        && crate::unix::fd::fd_table().contains(*id))
                    .then_some(*id)
                })
                .collect();
            if !ready.is_empty() {
                return Ok(ready);
            }
        }
        if begin.elapsed() >= budget {
            break;
        }
        owners.retain(|(id, _)| crate::unix::fd::fd_table().contains(*id));
    }
    Ok(Vec::new())
}

/// Polls file read handles for a finite nonnegative millisecond interval.
/// EOF is ready; another reader can consume readiness before a subsequent read.
pub fn file_poll_read(handles: FolVec<FolInt>, timeout_ms: FolInt) -> FolVec<FolInt> {
    let result = i32::try_from(timeout_ms)
        .ok()
        .filter(|ms| *ms >= 0)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid file poll timeout",
            )
        })
        .and_then(|ms| {
            #[cfg(target_os = "linux")]
            {
                poll_file_handles(handles.as_slice(), ms)
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (handles, ms);
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "file polling requires Linux",
                ))
            }
        });
    match result {
        Ok(ready) => {
            clear_os_error();
            FolVec::from_items(ready)
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

/// The bytes written, or -1.
pub fn file_write(handle: crate::value::FolInt, bytes: FolVec<u8>) -> crate::value::FolInt {
    use std::io::Write;
    let Some(mut file) = open_file_slot(handle) else {
        return -1;
    };
    let result = loop {
        match file.write(bytes.as_slice()) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            other => break other,
        }
    };
    match result {
        Ok(written) => {
            clear_os_error();
            written as crate::value::FolInt
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// `whence`: 0 from the start, 1 from the current position, 2 from the end.
/// Returns the new absolute position, or -1.
pub fn file_seek(
    handle: crate::value::FolInt,
    offset: crate::value::FolInt,
    whence: crate::value::FolInt,
) -> crate::value::FolInt {
    use std::io::Seek;
    let target = match whence {
        0 => {
            let Ok(pos) = u64::try_from(offset) else {
                note_os_error(&std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "negative seek offset",
                ));
                return -1;
            };
            std::io::SeekFrom::Start(pos)
        }
        1 => std::io::SeekFrom::Current(offset),
        2 => std::io::SeekFrom::End(offset),
        _ => {
            note_os_error(&std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid seek whence",
            ));
            return -1;
        }
    };
    let Some(mut file) = open_file_slot(handle) else {
        return -1;
    };
    match file.seek(target) {
        Ok(position) => {
            clear_os_error();
            position as crate::value::FolInt
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

pub fn file_flush(handle: crate::value::FolInt) -> crate::value::FolInt {
    use std::io::Write;
    let Some(mut file) = open_file_slot(handle) else {
        return -1;
    };
    match file.flush() {
        Ok(()) => {
            clear_os_error();
            0
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// Synchronizes data and metadata on an open file or directory.
pub fn file_sync(handle: FolInt) -> FolInt {
    let Some(file) = open_file_slot(handle) else {
        return -1;
    };
    match file.sync_all() {
        Ok(()) => {
            clear_os_error();
            0
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// Releases the registry handle. In-flight descriptor duplicates remain open;
/// closing is not a durable-storage synchronization operation.
pub fn file_close(handle: crate::value::FolInt) -> crate::value::FolInt {
    match crate::unix::fd::fd_table().remove_matching(handle, |kind| {
        matches!(
            kind,
            crate::unix::fd::FdKind::File | crate::unix::fd::FdKind::Pipe
        )
    }) {
        Some(_) => {
            clear_os_error();
            0
        }
        None => {
            note_os_error(&std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "unknown file handle",
            ));
            -1
        }
    }
}

/// A float as the shortest text that parses back to the identical value.
///
/// `float_to_str` takes a fixed number of decimals, which either loses
/// precision or pads noise, so neither setting round-trips reliably. This is
/// what a serializer wants: `0.1` renders as `0.1`, not `0.100000`, and
/// `parse_flt` returns the same bits. `flt_bits` remains the exact machine
/// form; this is the exact *human-readable* one.
pub fn flt_to_str_exact(value: crate::value::FolFloat) -> FolStr {
    if value.is_nan() {
        return FolStr::new("nan");
    }
    if value.is_infinite() {
        return FolStr::new(if value > 0.0 { "inf" } else { "-inf" });
    }
    FolStr::new(format!("{value}"))
}

/// Runs a program while feeding stdin and draining both output streams.
/// Returns `[status, stdout, stderr]`; early stdin closure preserves child status.
pub fn run_input(program: FolStr, args: FolVec<FolStr>, input: FolStr) -> FolVec<FolStr> {
    use std::io::Write;
    let mut command = std::process::Command::new(program.as_str());
    for arg in args.as_slice() {
        command.arg(arg.as_str());
    }
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let failed = || FolVec::from_items(vec![FolStr::new("-1"), FolStr::new(""), FolStr::new("")]);
    let bytes = input.as_str().as_bytes();
    std::thread::scope(|scope| {
        let (send, receive) = mpsc::sync_channel::<std::process::ChildStdin>(1);
        let writer = std::thread::Builder::new()
            .name("fol-stdin".into())
            .spawn_scoped(scope, move || {
                if let Ok(mut stdin) = receive.recv() {
                    let _ = stdin.write_all(bytes);
                }
            });
        let Ok(writer) = writer else {
            return failed();
        };
        let child = command.spawn();
        let output = match child {
            Ok(mut child) => {
                if let Some(stdin) = child.stdin.take() {
                    let _ = send.send(stdin);
                }
                drop(send);
                child.wait_with_output()
            }
            Err(_) => {
                drop(send);
                let _ = writer.join();
                return failed();
            }
        };
        let _ = writer.join();
        match output {
            Ok(output) => FolVec::from_items(vec![
                FolStr::new(output.status.code().unwrap_or(-1).to_string()),
                FolStr::new(String::from_utf8_lossy(&output.stdout).into_owned()),
                FolStr::new(String::from_utf8_lossy(&output.stderr).into_owned()),
            ]),
            Err(_) => failed(),
        }
    })
}

/// Terminal columns occupied by one character: 0, 1, or 2.
///
/// Padding with `.len` counts bytes and padding with `str_char_len` counts
/// codepoints; a terminal aligns by neither. `日本` is 6 bytes, 2 codepoints,
/// and 4 columns, so any table built on the other two measures misaligns.
///
/// This is a range table, which is how `wcwidth` is done everywhere. It is
/// exact for the wide and fullwidth blocks (CJK, Hangul, kana, the common
/// emoji planes) and for the combining ranges listed below, which together
/// cover what a terminal program actually meets. It does **not** consult the
/// full Unicode combining-class data, so a rare combining mark outside those
/// ranges is counted as one column instead of zero; the runtime carries no
/// Unicode tables beyond what Rust's `std` exposes, and `std` exposes no
/// general category.
fn char_columns(value: u32) -> crate::value::FolInt {
    // C0/C1 controls occupy no column and must not be counted as one.
    if value == 0 || (0x1..=0x1f).contains(&value) || (0x7f..=0x9f).contains(&value) {
        return 0;
    }
    const ZERO_WIDTH: &[(u32, u32)] = &[
        (0x0300, 0x036f), // combining diacritical marks
        (0x0483, 0x0489), // combining Cyrillic
        (0x0591, 0x05bd), // Hebrew points
        (0x0610, 0x061a), // Arabic marks
        (0x064b, 0x065f), // Arabic diacritics
        (0x0670, 0x0670),
        (0x06d6, 0x06dc),
        (0x0e31, 0x0e31), // Thai vowel marks
        (0x0e34, 0x0e3a),
        (0x0e47, 0x0e4e),
        (0x1ab0, 0x1aff), // combining diacriticals extended
        (0x1dc0, 0x1dff), // combining diacriticals supplement
        (0x20d0, 0x20f0), // combining marks for symbols
        (0xfe00, 0xfe0f), // variation selectors
        (0xfe20, 0xfe2f), // combining half marks
        (0x200b, 0x200f), // zero-width space and directional marks
    ];
    if ZERO_WIDTH
        .iter()
        .any(|(low, high)| value >= *low && value <= *high)
    {
        return 0;
    }
    const WIDE: &[(u32, u32)] = &[
        (0x1100, 0x115f),   // Hangul Jamo initial consonants
        (0x2e80, 0x303e),   // CJK radicals, Kangxi, CJK symbols
        (0x3041, 0x33ff),   // kana through CJK compatibility
        (0x3400, 0x4dbf),   // CJK extension A
        (0x4e00, 0x9fff),   // CJK unified ideographs
        (0xa000, 0xa4cf),   // Yi
        (0xac00, 0xd7a3),   // Hangul syllables
        (0xf900, 0xfaff),   // CJK compatibility ideographs
        (0xfe10, 0xfe19),   // vertical forms
        (0xfe30, 0xfe6f),   // CJK compatibility forms
        (0xff00, 0xff60),   // fullwidth forms
        (0xffe0, 0xffe6),   // fullwidth signs
        (0x1f300, 0x1f64f), // symbols, pictographs, emoticons
        (0x1f900, 0x1f9ff), // supplemental symbols and pictographs
        (0x20000, 0x2fffd), // CJK extension B and beyond
        (0x30000, 0x3fffd),
    ];
    if WIDE
        .iter()
        .any(|(low, high)| value >= *low && value <= *high)
    {
        return 2;
    }
    1
}

pub fn chr_width(value: crate::value::FolChar) -> crate::value::FolInt {
    char_columns(value as u32)
}

/// The columns a whole string occupies, which is what a padded column width
/// has to be computed from.
pub fn str_width(text: FolStr) -> crate::value::FolInt {
    text.as_str()
        .chars()
        .map(|character| char_columns(character as u32))
        .sum()
}

/// Whether a byte vector decodes as UTF-8. Worth asking before
/// `str_from_bytes`, which cannot distinguish "invalid" from "empty" in its
/// return value alone.
pub fn bytes_valid_utf8(bytes: FolVec<u8>) -> crate::value::FolBool {
    std::str::from_utf8(bytes.as_slice()).is_ok()
}

/// Unicode normalization forms, for `str_normalize`.
///
/// `é` typed as `e` plus a combining accent and `é` typed precomposed look
/// identical, compare unequal, and report different lengths. Normalizing both
/// sides before comparing is the only way user-entered text behaves the way a
/// reader expects.
///
/// - 0 **NFC** — compose. The web's default and the right choice for storing
///   and comparing text.
/// - 1 **NFD** — decompose. Useful when stripping accents, since it separates
///   the base letter from its marks.
/// - 2 **NFKC** — compose, and fold compatibility variants first: `ﬁ` becomes
///   `fi`, fullwidth `Ａ` becomes `A`. Lossy by design; good for search keys,
///   wrong for text you intend to give back to the user.
/// - 3 **NFKD** — decompose with the same compatibility folding.
///
/// An unknown form returns the input unchanged rather than faulting, matching
/// how the other selector arguments on this surface behave.
pub fn str_normalize(text: FolStr, form: crate::value::FolInt) -> FolStr {
    match crate::normalize::Form::from_selector(form) {
        Some(form) => FolStr::new(crate::normalize::normalize(text.as_str(), form)),
        None => text,
    }
}

/// Whether text is already in a normalization form. Cheaper than normalizing
/// and comparing when the answer is usually yes, which for stored text it is.
pub fn str_is_normalized(text: FolStr, form: crate::value::FolInt) -> crate::value::FolBool {
    if !(0..=3).contains(&form) {
        return false;
    }
    if text.as_str().is_ascii() {
        return true;
    }
    str_normalize(text.clone(), form).as_str() == text.as_str()
}

/// How many leading bytes form complete, valid UTF-8.
///
/// Required by any chunked reader. A fixed-size `file_read` splits multi-byte
/// characters across chunk boundaries, and feeding such a chunk to
/// `str_from_bytes` yields the empty string — so a naive loop silently drops
/// exactly the characters this group set out to preserve. Reading `héllo` two
/// bytes at a time produced `lo`.
///
/// The fix is to decode the valid prefix and carry the remainder into the next
/// chunk. Deciding where that prefix ends means knowing UTF-8 sequence
/// structure, which is the part FOL should not be re-deriving.
/// `std::strn::decoder` wraps the whole pattern.
///
/// Returns 0 when the vector starts with a byte that can never begin a valid
/// sequence, which is genuinely invalid rather than merely incomplete.
pub fn utf8_prefix_len(bytes: FolVec<u8>) -> crate::value::FolInt {
    match std::str::from_utf8(bytes.as_slice()) {
        Ok(_) => bytes.as_slice().len() as crate::value::FolInt,
        Err(error) => error.valid_up_to() as crate::value::FolInt,
    }
}

/// Bytes back into text.
///
/// This is the only way to reconstruct a string from `read_bytes`,
/// `random_bytes`, or any other byte source: `byte_to_str` handles one byte and
/// so cannot express a multi-byte sequence at all, and `int_to_chr` takes a
/// codepoint rather than a byte. Without this, reading `héllo` as bytes and
/// rebuilding it produced `hllo` — silent data loss.
///
/// Invalid UTF-8, or a value outside `0..=255`, yields the empty string rather
/// than substituting replacement characters, so a caller never acts on
/// half-decoded text by accident. Pair it with `bytes_valid_utf8` when empty
/// input and invalid input have to be told apart.
#[inline]
pub fn str_from_bytes(bytes: FolVec<u8>) -> FolStr {
    match String::from_utf8(bytes.into_vec()) {
        Ok(text) => FolStr::new(text),
        Err(_) => FolStr::from_static(""),
    }
}

/// Text as its UTF-8 bytes.
#[inline]
pub fn str_bytes(text: FolStr) -> FolVec<u8> {
    FolVec::from_items(text.as_str().as_bytes().to_vec())
}

pub fn read_bytes(path: FolStr) -> FolVec<u8> {
    match std::fs::read(path.as_str()) {
        Ok(bytes) => {
            clear_os_error();
            FolVec::from_items(bytes)
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

pub fn write_bytes(path: FolStr, bytes: FolVec<u8>) -> crate::value::FolInt {
    report_unit(std::fs::write(path.as_str(), bytes.as_slice()))
}

/// One entry name per element. This replaces `dir_list`, which packs everything
/// into a single delimited `str` — a workaround from before `vec[str]` existed.
pub fn dir_entries(path: FolStr) -> FolVec<FolStr> {
    let entries = match std::fs::read_dir(path.as_str()) {
        Ok(entries) => entries,
        Err(error) => {
            note_os_error(&error);
            return FolVec::from_items(Vec::new());
        }
    };
    let mut names: Vec<FolStr> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| FolStr::new(entry.file_name().to_string_lossy().into_owned()))
        .collect();
    names.sort();
    clear_os_error();
    FolVec::from_items(names)
}

pub fn remove_dir_all(path: FolStr) -> crate::value::FolInt {
    report_unit(std::fs::remove_dir_all(path.as_str()))
}

/// Uses `symlink_metadata`, which does NOT follow the link — `is_file`/`is_dir`
/// do follow, so a link to a file reports as a file there and as a link here.
pub fn file_is_link(path: FolStr) -> crate::value::FolBool {
    std::fs::symlink_metadata(path.as_str())
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

pub fn read_link(path: FolStr) -> FolStr {
    match std::fs::read_link(path.as_str()) {
        Ok(target) => {
            clear_os_error();
            FolStr::new(target.display().to_string())
        }
        Err(error) => {
            note_os_error(&error);
            FolStr::new(String::new())
        }
    }
}

/// Unix mode bits, or -1 when unreadable. FOL is Linux-only, so these are the
/// real permissions rather than a portable approximation.
pub fn permissions(path: FolStr) -> crate::value::FolInt {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path.as_str()) {
        Ok(meta) => {
            clear_os_error();
            meta.permissions().mode() as crate::value::FolInt
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

pub fn set_permissions(path: FolStr, mode: crate::value::FolInt) -> crate::value::FolInt {
    use std::os::unix::fs::PermissionsExt;
    let Ok(mode) = u32::try_from(mode) else {
        note_os_error(&std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid permissions mode",
        ));
        return -1;
    };
    report_unit(std::fs::set_permissions(
        path.as_str(),
        std::fs::Permissions::from_mode(mode),
    ))
}

pub fn temp_dir() -> FolStr {
    FolStr::new(std::env::temp_dir().display().to_string())
}

pub fn home_dir() -> FolStr {
    FolStr::new(std::env::var("HOME").unwrap_or_default())
}

pub fn set_current_dir(path: FolStr) -> crate::value::FolInt {
    report_unit(std::env::set_current_dir(path.as_str()))
}

/// Every variable as `"KEY=VALUE"`. Splitting on the first `=` is the caller's
/// job — a value may itself contain `=`, so only the first one separates.
pub fn env_vars() -> FolVec<FolStr> {
    let mut pairs: Vec<FolStr> = std::env::vars()
        .map(|(key, value)| FolStr::new(format!("{key}={value}")))
        .collect();
    pairs.sort();
    FolVec::from_items(pairs)
}

/// Serializes environment writes against the libc readers Rust's own lock
/// does not cover.
///
/// `std::env` guards its own reads and writes, but `tzset` and `localtime_r`
/// read `TZ` straight from `environ`. A `setenv` on one FOL thread while another
/// converts a time is a data race in libc, so writes take this lock exclusively
/// and the time conversion takes it shared.
static ENV_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// The refusal for a name or value `setenv` cannot represent.
///
/// `std::env::set_var` panics on these instead of failing, which would surface
/// as a raw Rust panic rather than the hosted sentinel every other call uses.
fn invalid_env_entry(name: &str, value: Option<&str>) -> Option<std::io::Error> {
    let bad_name = name.is_empty() || name.contains('=') || name.contains('\0');
    let bad_value = value.is_some_and(|value| value.contains('\0'));
    (bad_name || bad_value).then(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "an environment variable name must be non-empty without '=' or NUL, and a value may not contain NUL",
        )
    })
}

pub fn set_env_var(name: FolStr, value: FolStr) -> crate::value::FolInt {
    if let Some(error) = invalid_env_entry(name.as_str(), Some(value.as_str())) {
        note_os_error(&error);
        return -1;
    }
    let _exclusive = ENV_LOCK
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::env::set_var(name.as_str(), value.as_str());
    clear_os_error();
    0
}

pub fn process_id() -> crate::value::FolInt {
    std::process::id() as crate::value::FolInt
}

/// Run a command with an explicit argument vector and capture everything:
/// `[status, stdout, stderr]`, status rendered as decimal so one call answers
/// every question.
///
/// This does NOT go through a shell, which is the whole point: `shell`/
/// `shell_out` pass a string to `sh -c`, so any argument containing a space,
/// quote or `;` changes the meaning of the command. Prefer this whenever an
/// argument came from outside the program.
pub fn run_capture(program: FolStr, args: FolVec<FolStr>) -> FolVec<FolStr> {
    let mut command = std::process::Command::new(program.as_str());
    for arg in args.as_slice() {
        command.arg(arg.as_str());
    }
    match command.output() {
        Ok(output) => FolVec::from_items(vec![
            FolStr::new(output.status.code().unwrap_or(-1).to_string()),
            FolStr::new(String::from_utf8_lossy(&output.stdout).into_owned()),
            FolStr::new(String::from_utf8_lossy(&output.stderr).into_owned()),
        ]),
        Err(_) => FolVec::from_items(vec![
            FolStr::new("-1".to_string()),
            FolStr::new(String::new()),
            FolStr::new(String::new()),
        ]),
    }
}

/// Status only, with the child's streams inherited so it can talk to the
/// terminal. Also shell-free.
pub fn run_status(program: FolStr, args: FolVec<FolStr>) -> crate::value::FolInt {
    let mut command = std::process::Command::new(program.as_str());
    for arg in args.as_slice() {
        command.arg(arg.as_str());
    }
    command.status().map_or(-1, |status| {
        status.code().unwrap_or(-1) as crate::value::FolInt
    })
}

/// Wall-clock nanoseconds since the Unix epoch. `now_ms` is too coarse to
/// measure anything with; this is the same clock at full resolution.
pub fn now_ns() -> crate::value::FolInt {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as crate::value::FolInt)
}

/// A MONOTONIC reading, which is the one to subtract for durations: the wall
/// clock jumps when the system time is set or NTP steps it, and a negative
/// elapsed time is the classic result. The origin is arbitrary, so only
/// differences are meaningful.
pub fn mono_ns() -> crate::value::FolInt {
    static ORIGIN: OnceLock<std::time::Instant> = OnceLock::new();
    let origin = ORIGIN.get_or_init(std::time::Instant::now);
    origin.elapsed().as_nanos() as crate::value::FolInt
}

pub fn clock_monotonic_ns() -> u64 {
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    {
        #[repr(C)]
        struct Timespec {
            tv_sec: core::ffi::c_long,
            tv_nsec: core::ffi::c_long,
        }
        extern "C" {
            fn clock_gettime(clk_id: i32, tp: *mut Timespec) -> i32;
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const CLOCK_MONOTONIC: i32 = 1;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        const CLOCK_MONOTONIC: i32 = 6;
        #[cfg(target_os = "freebsd")]
        const CLOCK_MONOTONIC: i32 = 4;
        #[cfg(any(target_os = "openbsd", target_os = "netbsd"))]
        const CLOCK_MONOTONIC: i32 = 3;
        let mut ts = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        if unsafe { clock_gettime(CLOCK_MONOTONIC, &mut ts) } == 0
            && ts.tv_sec >= 0
            && ts.tv_nsec >= 0
        {
            return (ts.tv_sec as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add(ts.tv_nsec as u64);
        }
    }
    mono_ns().max(0) as u64
}

pub fn sleep_ns(nanos: crate::value::FolInt) -> crate::value::FolInt {
    if nanos > 0 {
        std::thread::sleep(std::time::Duration::from_nanos(nanos as u64));
    }
    0
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = i128::from(days) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = (y + i128::from(m <= 2)).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
    (year, m as i64, d as i64)
}

fn days_from_civil_i128(year: i64, month: i64, day: i64) -> i128 {
    let y = i128::from(year) - i128::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i128::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i128::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Split epoch milliseconds into civil parts, in UTC:
/// `[year, month, day, hour, minute, second, milli, weekday, yearday]`.
pub fn time_parts(millis: crate::value::FolInt) -> FolVec<crate::value::FolInt> {
    let days = millis.div_euclid(86_400_000);
    let rest = millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let weekday = (i128::from(days) + 4).rem_euclid(7) as i64;
    let yearday = (i128::from(days) - days_from_civil_i128(year, 1, 1) + 1)
        .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
    FolVec::from_items(vec![
        year,
        month,
        day,
        rest / 3_600_000,
        (rest / 60_000) % 60,
        (rest / 1_000) % 60,
        rest % 1_000,
        weekday,
        yearday,
    ])
}

/// The inverse. Reads `[year, month, day, hour, minute, second, milli]`.
pub fn time_from_parts(parts: FolVec<crate::value::FolInt>) -> crate::value::FolInt {
    let field = |index: usize, fallback: i64| -> i64 {
        parts.as_slice().get(index).copied().unwrap_or(fallback)
    };
    let days = days_from_civil_i128(field(0, 1970), field(1, 1), field(2, 1));
    let total = days
        .saturating_mul(86_400_000)
        .saturating_add(i128::from(field(3, 0)).saturating_mul(3_600_000))
        .saturating_add(i128::from(field(4, 0)).saturating_mul(60_000))
        .saturating_add(i128::from(field(5, 0)).saturating_mul(1_000))
        .saturating_add(i128::from(field(6, 0)));
    total.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// OS entropy, read from `/dev/urandom`.
fn entropy_source() -> &'static Mutex<Option<std::fs::File>> {
    static SOURCE: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();
    SOURCE.get_or_init(|| Mutex::new(std::fs::File::open("/dev/urandom").ok()))
}

fn fill_entropy(buffer: &mut [u8]) -> bool {
    use std::io::Read;
    let mut guard = entropy_source()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(file) = guard.as_mut() else {
        return false;
    };
    file.read_exact(buffer).is_ok()
}

/// Random bytes from OS entropy as `vec[u8]`.
pub fn random_bytes(count: crate::value::FolInt) -> FolVec<u8> {
    if count <= 0 {
        clear_os_error();
        return FolVec::from_items(Vec::new());
    }
    let Ok(len) = usize::try_from(count) else {
        note_os_error(&std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "random_bytes count overflow",
        ));
        return FolVec::from_items(Vec::new());
    };
    if len > crate::unix::MAX_IO_CHUNK {
        note_os_error(&std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "random_bytes count exceeds maximum chunk size",
        ));
        return FolVec::from_items(Vec::new());
    }
    let mut buffer = match crate::unix::alloc_io_buffer(len) {
        Ok(buf) => buf,
        Err(error) => {
            note_os_error(&error);
            return FolVec::from_items(Vec::new());
        }
    };
    if !fill_entropy(&mut buffer) {
        panic!("fol runtime fault: no entropy source available");
    }
    clear_os_error();
    FolVec::from_items(buffer)
}

/// Uniform in `[low, high)`. Rejection sampling, not modulo: `x % range` is
/// biased toward the low end whenever the range does not divide the word evenly,
/// and that bias is exactly what breaks shuffles and samplers.
pub fn random_int(low: crate::value::FolInt, high: crate::value::FolInt) -> crate::value::FolInt {
    if high <= low {
        return low;
    }
    let span = (high as i128 - low as i128) as u128;
    let limit = u128::MAX - (u128::MAX % span);
    let mut buffer = [0u8; 16];
    loop {
        if !fill_entropy(&mut buffer) {
            panic!("fol runtime fault: no entropy source available");
        }
        let draw = u128::from_le_bytes(buffer);
        if draw < limit {
            return (low as i128 + (draw % span) as i128) as crate::value::FolInt;
        }
    }
}

/// Uniform in `[0.0, 1.0)`, built from 53 random bits — the number a `f64`
/// mantissa can hold exactly, so every representable value in the range is
/// reachable and none is favoured.
pub fn random_flt() -> crate::value::FolFloat {
    let mut buffer = [0u8; 8];
    if !fill_entropy(&mut buffer) {
        panic!("fol runtime fault: no entropy source available");
    }
    let draw = u64::from_le_bytes(buffer) >> 11;
    draw as crate::value::FolFloat / ((1u64 << 53) as crate::value::FolFloat)
}

/// Unicode case mapping and categories. These are TABLES, not arithmetic: the
/// ASCII trick of adding 32 is wrong for every alphabet with more than 26
/// letters, and full case mapping is not even per-character (`ß` uppercases to
/// `SS`), which is why the string forms exist alongside the char ones.
pub fn chr_upper(value: crate::value::FolChar) -> crate::value::FolChar {
    let mut mapped = value.to_uppercase();
    match (mapped.next(), mapped.next()) {
        // A char-to-char API cannot represent a one-to-many mapping; leave those
        // unchanged rather than truncate, and let `str_upper` handle them.
        (Some(single), None) => single,
        _ => value,
    }
}

pub fn chr_lower(value: crate::value::FolChar) -> crate::value::FolChar {
    let mut mapped = value.to_lowercase();
    match (mapped.next(), mapped.next()) {
        (Some(single), None) => single,
        _ => value,
    }
}

pub fn str_upper(text: FolStr) -> FolStr {
    FolStr::new(text.as_str().to_uppercase())
}

pub fn str_lower(text: FolStr) -> FolStr {
    FolStr::new(text.as_str().to_lowercase())
}

pub fn chr_is_alpha(value: crate::value::FolChar) -> crate::value::FolBool {
    value.is_alphabetic()
}

pub fn chr_is_digit(value: crate::value::FolChar) -> crate::value::FolBool {
    value.is_numeric()
}

pub fn chr_is_space(value: crate::value::FolChar) -> crate::value::FolBool {
    value.is_whitespace()
}

/// Trims the Unicode whitespace set, not just ASCII 32/9/10/13.
pub fn str_trim(text: FolStr) -> FolStr {
    FolStr::new(text.as_str().trim())
}

/// The byte value at an index, or -1 outside the string.
#[inline]
pub fn str_byte(text: impl AsRef<str>, index: crate::value::FolInt) -> crate::value::FolInt {
    if index < 0 {
        return -1;
    }
    text.as_ref()
        .as_bytes()
        .get(index as usize)
        .map(|byte| *byte as crate::value::FolInt)
        .unwrap_or(-1)
}

/// A one-byte string from an ASCII byte value.
///
/// Empty for anything outside 0-127: a FOL `str` is UTF-8, so a lone byte in
/// 128-255 is not a valid one-byte string. Returning a replacement character
/// instead would hand back three bytes and quietly break `str_byte`
/// round-trips; callers reassembling multi-byte text must build the whole
/// sequence themselves.
pub fn byte_to_str(value: crate::value::FolInt) -> FolStr {
    if !(0..=127).contains(&value) {
        return FolStr::from_static("");
    }
    crate::builtins::ascii_byte_str(value as u8)
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxTermios {
    c_iflag: u32,
    c_oflag: u32,
    c_cflag: u32,
    c_lflag: u32,
    c_line: u8,
    c_cc: [u8; 32],
    c_ispeed: u32,
    c_ospeed: u32,
}

#[cfg(target_os = "linux")]
struct RawTerminal {
    endpoint: std::fs::File,
    saved: LinuxTermios,
}

#[cfg(target_os = "linux")]
impl RawTerminal {
    fn enter(endpoint: std::fs::File) -> Option<Self> {
        use std::io::IsTerminal;
        use std::os::fd::AsRawFd;

        if !endpoint.is_terminal() {
            return None;
        }
        extern "C" {
            fn tcgetattr(fd: i32, termios_p: *mut LinuxTermios) -> i32;
            fn tcsetattr(fd: i32, optional_actions: i32, termios_p: *const LinuxTermios) -> i32;
            fn cfmakeraw(termios_p: *mut LinuxTermios);
        }
        let mut saved = LinuxTermios {
            c_iflag: 0,
            c_oflag: 0,
            c_cflag: 0,
            c_lflag: 0,
            c_line: 0,
            c_cc: [0; 32],
            c_ispeed: 0,
            c_ospeed: 0,
        };
        let fd = endpoint.as_raw_fd();
        if unsafe { tcgetattr(fd, &mut saved) } != 0 {
            return None;
        }
        let mut raw = saved;
        unsafe { cfmakeraw(&mut raw) };
        const TCSANOW: i32 = 0;
        if unsafe { tcsetattr(fd, TCSANOW, &raw) } != 0 {
            return None;
        }
        Some(Self { endpoint, saved })
    }

    fn restore(&self) -> bool {
        use std::os::fd::AsRawFd;
        extern "C" {
            fn tcsetattr(fd: i32, optional_actions: i32, termios_p: *const LinuxTermios) -> i32;
        }
        const TCSANOW: i32 = 0;
        unsafe { tcsetattr(self.endpoint.as_raw_fd(), TCSANOW, &self.saved) == 0 }
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
struct RawTerminal {
    endpoint: std::fs::File,
    saved: String,
}

#[cfg(all(unix, not(target_os = "linux")))]
impl RawTerminal {
    fn command(endpoint: &std::fs::File) -> std::io::Result<std::process::Command> {
        let mut command = std::process::Command::new("stty");
        command
            .stdin(endpoint.try_clone()?)
            .stderr(std::process::Stdio::null());
        Ok(command)
    }

    fn set(endpoint: &std::fs::File, args: &[&str]) -> bool {
        Self::command(endpoint)
            .and_then(|mut command| {
                command
                    .args(args)
                    .stdout(std::process::Stdio::null())
                    .status()
            })
            .is_ok_and(|status| status.success())
    }

    fn enter(endpoint: std::fs::File) -> Option<Self> {
        use std::io::IsTerminal;

        if !endpoint.is_terminal() {
            return None;
        }
        let result = Self::command(&endpoint).ok()?.arg("-g").output().ok()?;
        if !result.status.success() {
            return None;
        }
        let saved = std::str::from_utf8(&result.stdout).ok()?.trim();
        if saved.is_empty() || saved.starts_with('-') || saved.chars().any(char::is_whitespace) {
            return None;
        }
        if !Self::set(&endpoint, &["raw", "-echo"]) {
            return None;
        }
        Some(Self {
            endpoint,
            saved: saved.to_owned(),
        })
    }

    fn restore(&self) -> bool {
        Self::set(&self.endpoint, &[&self.saved])
    }
}

#[cfg(all(test, unix))]
#[test]
fn terminal_raw_mode_refuses_a_nonterminal_endpoint() {
    let input = std::fs::File::open("/dev/null").unwrap();
    assert!(RawTerminal::enter(input).is_none());
}

/// Enter raw mode on stdin, or restore the terminal settings saved at entry.
/// Returns whether this process still holds the terminal in raw mode.
#[cfg(unix)]
pub fn raw_mode(enable: bool) -> bool {
    use std::os::fd::AsFd;

    static ACTIVE: Mutex<Option<RawTerminal>> = Mutex::new(None);
    let mut active = ACTIVE.lock().unwrap_or_else(|poison| poison.into_inner());
    match (enable, active.as_ref()) {
        (true, None) => {
            *active = std::io::stdin()
                .as_fd()
                .try_clone_to_owned()
                .ok()
                .and_then(|fd| RawTerminal::enter(fd.into()));
        }
        (false, Some(terminal)) => {
            if terminal.restore() {
                *active = None;
            }
        }
        _ => {}
    }
    active.is_some()
}

#[cfg(not(unix))]
pub fn raw_mode(_enable: bool) -> bool {
    false
}

/// Sleep the current thread for the given milliseconds; negative values are
/// treated as zero. Forwards the requested duration.
pub fn sleep_ms(ms: crate::value::FolInt) -> crate::value::FolInt {
    std::thread::sleep(std::time::Duration::from_millis(ms.max(0) as u64));
    ms
}

/// Milliseconds since the unix epoch.
pub fn now_ms() -> crate::value::FolInt {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as crate::value::FolInt)
        .unwrap_or(0)
}

/// How long a probed terminal size is reused. A redraw loop asks for the size
/// every frame; spawning `stty` that often is pure overhead. The window is
/// short enough that a resize is still picked up promptly.
const TERM_SIZE_TTL: std::time::Duration = std::time::Duration::from_millis(200);

fn term_size() -> (crate::value::FolInt, crate::value::FolInt) {
    static CACHE: Mutex<
        Option<(
            (crate::value::FolInt, crate::value::FolInt),
            std::time::Instant,
        )>,
    > = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((size, probed_at)) = *cache {
        if probed_at.elapsed() < TERM_SIZE_TTL {
            return size;
        }
    }
    let size = probe_term_size();
    *cache = Some((size, std::time::Instant::now()));
    size
}

fn probe_term_size() -> (crate::value::FolInt, crate::value::FolInt) {
    #[cfg(target_os = "linux")]
    {
        #[repr(C)]
        struct WinSize {
            ws_row: u16,
            ws_col: u16,
            ws_xpixel: u16,
            ws_ypixel: u16,
        }
        const TIOCGWINSZ: u32 = 0x5413;
        for fd in [0, 1, 2] {
            let mut ws = WinSize {
                ws_row: 0,
                ws_col: 0,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            if unsafe { crate::unix::ioctl_ptr(fd, TIOCGWINSZ, &mut ws) } == 0
                && ws.ws_row > 0
                && ws.ws_col > 0
            {
                return (
                    ws.ws_row as crate::value::FolInt,
                    ws.ws_col as crate::value::FolInt,
                );
            }
        }
        (24, 80)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let probed = std::process::Command::new("stty")
            .arg("size")
            .stdin(std::process::Stdio::inherit())
            .output()
            .ok()
            .and_then(|output| {
                let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let mut parts = text.split_whitespace();
                let rows = parts.next()?.parse::<i64>().ok()?;
                let cols = parts.next()?.parse::<i64>().ok()?;
                Some((rows, cols))
            });
        probed.unwrap_or((24, 80))
    }
}

/// The terminal width in columns (80 when it cannot be determined).
pub fn term_cols() -> crate::value::FolInt {
    term_size().1
}

/// The terminal height in rows (24 when it cannot be determined).
pub fn term_rows() -> crate::value::FolInt {
    term_size().0
}

/// Render an integer as its decimal string.
pub fn int_to_str(value: crate::value::FolInt) -> FolStr {
    FolStr::new(value.to_string())
}

pub fn module_name() -> &'static str {
    "std"
}

pub fn tier_name() -> &'static str {
    TIER.name
}

pub fn base_core_tier() -> RuntimeTier {
    crate::core::capabilities()
}

pub fn base_memo_tier() -> RuntimeTier {
    crate::memo::capabilities()
}

pub fn capabilities() -> RuntimeTier {
    TIER
}

/// The value of an environment variable, or the empty string when unset.
pub fn env_var(name: FolStr) -> FolStr {
    std::env::var(name.as_str())
        .map(FolStr::new)
        .unwrap_or_else(|_| FolStr::new(""))
}

/// Run a shell command attached to the terminal and yield its exit code
/// (-1 when it cannot start). The TUI suspend/exec primitive.
pub fn shell(command: FolStr) -> crate::value::FolInt {
    // The child inherits stdin. The shared key reader only touches stdin while
    // a read is outstanding, so after a completed `read_key` the child gets the
    // terminal to itself. A pending timed-out `read_key_ms` is the one case
    // where a single byte can still be taken by the reader first.
    debug_assert!(
        stdin_is_idle(),
        "shell() ran while a key read was still outstanding; the child may lose one byte of input"
    );
    match std::process::Command::new("sh")
        .arg("-c")
        .arg(command.as_str())
        .status()
    {
        // Shell conventions, so the three outcomes stay distinguishable instead
        // of all collapsing onto -1: the command's own status, 128+N when a
        // signal killed it, and 127 when the shell could not be launched.
        Ok(status) => match status.code() {
            Some(code) => code as crate::value::FolInt,
            None => {
                use std::os::unix::process::ExitStatusExt as _;
                status
                    .signal()
                    .map(|signal| 128 + signal as crate::value::FolInt)
                    .unwrap_or(-1)
            }
        },
        Err(_) => 127,
    }
}

/// Sorted directory entries joined by newlines, directories suffixed with a
/// slash; empty when the path cannot be read.
pub fn dir_list(path: FolStr) -> FolStr {
    let reader = match std::fs::read_dir(path.as_str()) {
        Ok(reader) => reader,
        Err(error) => {
            note_os_error(&error);
            return FolStr::new("");
        }
    };
    let mut entries: Vec<String> = reader
        .filter_map(|entry| entry.ok())
        .map(|entry| {
            let mut name = entry.file_name().to_string_lossy().to_string();
            if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                name.push('/');
            }
            name
        })
        .collect();
    entries.sort();
    clear_os_error();
    FolStr::new(entries.join("\n"))
}

/// The text contents of a file, or the empty string when unreadable.
pub fn read_file(path: FolStr) -> FolStr {
    match std::fs::read_to_string(path.as_str()) {
        Ok(text) => {
            clear_os_error();
            FolStr::new(text)
        }
        Err(error) => {
            note_os_error(&error);
            FolStr::new("")
        }
    }
}

/// Writes text to a path: 0 on success, -1 when the write fails.
pub fn write_file(path: FolStr, contents: FolStr) -> crate::value::FolInt {
    report_unit(std::fs::write(path.as_str(), contents.as_str()))
}

pub fn create_file_new(path: FolStr, contents: FolStr) -> crate::value::FolInt {
    use std::io::Write;
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path.as_str())
        .and_then(|mut file| file.write_all(contents.as_str().as_bytes()));
    match result {
        Ok(()) => {
            clear_os_error();
            0
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// How many command-line arguments the program received, excluding the name it
/// was invoked as.
pub fn arg_count() -> crate::value::FolInt {
    (std::env::args_os().count().saturating_sub(1)) as crate::value::FolInt
}

/// The command-line argument at an index, or the empty string when the index is
/// out of range. Index 0 is the first argument after the program name.
pub fn arg_at(index: crate::value::FolInt) -> FolStr {
    if index < 0 {
        return FolStr::new(String::new());
    }
    let argument = std::env::args_os()
        .nth(index as usize + 1)
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    FolStr::new(argument)
}

/// Text written to standard error without a trailing newline, forwarded
/// unchanged so it can be chained.
pub fn write_err(value: FolStr) -> FolStr {
    write_err_ref(&value);
    value
}

pub fn write_err_ref(value: &FolStr) {
    use std::io::Write as _;
    let mut stream = std::io::stderr().lock();
    let _ = stream.write_all(value.as_str().as_bytes());
    let _ = stream.flush();
}

/// The byte index where a needle first occurs, or -1 when it does not. An empty
/// needle matches at the start, which is what `find` means everywhere else.
pub fn str_find(haystack: FolStr, needle: FolStr) -> crate::value::FolInt {
    match haystack.as_str().find(needle.as_str()) {
        Some(index) => index as crate::value::FolInt,
        None => -1,
    }
}

/// Finds a needle at or after a byte boundary; invalid starts return -1.
pub fn str_find_from(haystack: impl AsRef<str>, needle: impl AsRef<str>, start: FolInt) -> FolInt {
    let Ok(start) = usize::try_from(start) else {
        return -1;
    };
    haystack
        .as_ref()
        .get(start..)
        .and_then(|tail| tail.find(needle.as_ref()))
        .map_or(-1, |hit| (start + hit) as FolInt)
}

/// Every occurrence of one substring replaced by another. An empty needle is
/// returned unchanged rather than splicing the replacement between every byte.
pub fn str_replace(text: FolStr, from: FolStr, to: FolStr) -> FolStr {
    if from.as_str().is_empty() {
        return text;
    }
    FolStr::new(text.as_str().replace(from.as_str(), to.as_str()))
}

/// A string parsed as an integer, or the caller's fallback.
///
/// The fallback is an argument rather than a fixed sentinel because every
/// sentinel is also a legitimate parse result: -1 cannot mean both "the text
/// said -1" and "the text was not a number".
/// TCP sockets are handed to FOL as integer handles rather than opaque values:
/// FOL has no foreign-handle type, and an `int` keyed into a runtime registry
/// needs no language surface at all. A handle is valid until `tcp_close`;
/// every routine returns -1 (or the empty string) rather than faulting, because
/// a peer disappearing is an ordinary event a server must handle, not a bug.
enum SocketSlot {
    Listener(std::net::TcpListener),
    Stream(std::net::TcpStream),
    Datagram(std::net::UdpSocket),
}

fn register_socket(slot: SocketSlot) -> crate::value::FolInt {
    let resource = match slot {
        SocketSlot::Listener(l) => crate::unix::fd::FdResource::TcpListener(l),
        SocketSlot::Stream(s) => crate::unix::fd::FdResource::TcpStream(s),
        SocketSlot::Datagram(u) => crate::unix::fd::FdResource::UdpSocket(u),
    };
    match crate::unix::fd::fd_table().insert(resource) {
        Ok(id) => {
            clear_os_error();
            id
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

pub fn tcp_listen(address: FolStr) -> crate::value::FolInt {
    match std::net::TcpListener::bind(address.as_str()) {
        Ok(listener) => register_socket(SocketSlot::Listener(listener)),
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

fn unknown_socket_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, "unknown socket handle")
}

fn clone_listener(handle: crate::value::FolInt) -> std::io::Result<std::net::TcpListener> {
    match crate::unix::fd::fd_table().get(handle) {
        Some(entry) => match &entry.resource {
            crate::unix::fd::FdResource::TcpListener(listener) => listener.try_clone(),
            _ => Err(unknown_socket_error()),
        },
        None => Err(unknown_socket_error()),
    }
}

fn clone_stream(handle: crate::value::FolInt) -> std::io::Result<std::net::TcpStream> {
    match crate::unix::fd::fd_table().get(handle) {
        Some(entry) => match &entry.resource {
            crate::unix::fd::FdResource::TcpStream(stream) => stream.try_clone(),
            _ => Err(unknown_socket_error()),
        },
        None => Err(unknown_socket_error()),
    }
}

/// Blocks until a peer connects. The accepted stream gets its own handle; the
/// listener stays open for the next call.
pub fn tcp_accept(handle: crate::value::FolInt) -> crate::value::FolInt {
    let listener = match clone_listener(handle) {
        Ok(listener) => listener,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    match listener.accept() {
        Ok((stream, _)) => register_socket(SocketSlot::Stream(stream)),
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

pub fn tcp_connect(address: FolStr) -> crate::value::FolInt {
    match std::net::TcpStream::connect(address.as_str()) {
        Ok(stream) => register_socket(SocketSlot::Stream(stream)),
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

pub fn tcp_connect_timeout(address: FolStr, millis: FolInt) -> FolInt {
    let result = (|| {
        let endpoint = address
            .as_str()
            .parse::<std::net::SocketAddr>()
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let millis = u64::try_from(millis)
            .ok()
            .filter(|&value| value != 0)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        std::net::TcpStream::connect_timeout(&endpoint, std::time::Duration::from_millis(millis))
    })();
    match result {
        Ok(stream) => register_socket(SocketSlot::Stream(stream)),
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

/// Up to 64 KiB of whatever has arrived. An empty string means the peer closed
/// or the handle is not a stream.
pub fn tcp_read(handle: crate::value::FolInt) -> FolStr {
    use std::io::Read;
    let mut stream = match clone_stream(handle) {
        Ok(stream) => stream,
        Err(error) => {
            note_os_error(&error);
            return FolStr::new(String::new());
        }
    };
    let mut buffer = vec![0u8; 65536];
    match stream.read(&mut buffer) {
        Ok(0) => {
            clear_os_error();
            FolStr::new(String::new())
        }
        Ok(read) => {
            clear_os_error();
            FolStr::new(String::from_utf8_lossy(&buffer[..read]).into_owned())
        }
        Err(error) => {
            note_os_error(&error);
            FolStr::new(String::new())
        }
    }
}

pub fn tcp_write(handle: crate::value::FolInt, payload: FolStr) -> crate::value::FolInt {
    use std::io::Write;
    let mut stream = match clone_stream(handle) {
        Ok(stream) => stream,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    report_unit(
        stream
            .write_all(payload.as_str().as_bytes())
            .and_then(|()| stream.flush()),
    )
}

pub fn tcp_close(handle: crate::value::FolInt) -> crate::value::FolInt {
    let removed = crate::unix::fd::fd_table().remove_matching(handle, |kind| {
        matches!(
            kind,
            crate::unix::fd::FdKind::TcpListener
                | crate::unix::fd::FdKind::TcpStream
                | crate::unix::fd::FdKind::UdpSocket
        )
    });
    if removed.is_some() {
        clear_os_error();
        0
    } else {
        note_os_error(&unknown_socket_error());
        -1
    }
}

fn clone_datagram(handle: crate::value::FolInt) -> std::io::Result<std::net::UdpSocket> {
    match crate::unix::fd::fd_table().get(handle) {
        Some(entry) => match &entry.resource {
            crate::unix::fd::FdResource::UdpSocket(socket) => socket.try_clone(),
            _ => Err(unknown_socket_error()),
        },
        None => Err(unknown_socket_error()),
    }
}

/// Read and write timeouts, in milliseconds. A value of 0 or less clears the timeout.
pub fn tcp_set_timeout(
    handle: crate::value::FolInt,
    millis: crate::value::FolInt,
) -> crate::value::FolInt {
    let timeout = if millis > 0 {
        Some(std::time::Duration::from_millis(millis as u64))
    } else {
        None
    };
    let stream = match clone_stream(handle) {
        Ok(stream) => stream,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    report_unit(
        stream
            .set_read_timeout(timeout)
            .and_then(|()| stream.set_write_timeout(timeout)),
    )
}

pub fn tcp_set_nodelay(
    handle: crate::value::FolInt,
    enabled: crate::value::FolBool,
) -> crate::value::FolInt {
    let stream = match clone_stream(handle) {
        Ok(stream) => stream,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    report_unit(stream.set_nodelay(enabled))
}

/// A non-blocking read: empty when nothing has arrived YET, which is not the
/// same as the peer closing. `tcp_read` cannot distinguish those either, so a
/// poll loop should pair this with a liveness check of its own.
pub fn tcp_try_read(handle: crate::value::FolInt) -> FolStr {
    let bytes = tcp_try_read_bytes(handle, MAX_SOCKET_CHUNK);
    FolStr::new(String::from_utf8_lossy(bytes.as_slice()).into_owned())
}

const MAX_SOCKET_CHUNK: FolInt = 65536;

fn bad_socket_transfer() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "invalid socket, byte count or octet",
    )
}

fn socket_receive_result(mut buffer: Vec<u8>, result: std::io::Result<usize>) -> FolVec<u8> {
    match result {
        Ok(count) => {
            clear_os_error();
            buffer.truncate(count);
            FolVec::from_items(buffer)
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

fn socket_send_result(result: std::io::Result<usize>) -> FolInt {
    match result {
        Ok(count) => {
            clear_os_error();
            count as FolInt
        }
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

fn read_socket_stream(handle: FolInt, count: FolInt, nonblocking: bool) -> FolVec<u8> {
    use std::io::Read;
    let owner = crate::unix::fd::fd_table().get(handle);
    let Some(crate::unix::fd::FdResource::TcpStream(stream)) = owner.as_ref().map(|e| &e.resource)
    else {
        return socket_receive_result(Vec::new(), Err(bad_socket_transfer()));
    };
    let mut stream = stream;
    if !(1..=MAX_SOCKET_CHUNK).contains(&count) {
        return socket_receive_result(Vec::new(), Err(bad_socket_transfer()));
    }
    let mut buffer = vec![0; count as usize];
    let result = if nonblocking {
        try_socket_read(stream, &mut buffer)
    } else {
        stream.read(&mut buffer)
    };
    socket_receive_result(buffer, result)
}

#[cfg(target_os = "linux")]
fn try_socket_read(stream: &std::net::TcpStream, buffer: &mut [u8]) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn recv(fd: i32, data: *mut u8, length: usize, flags: i32) -> isize;
    }
    const MSG_DONTWAIT: i32 = 0x40;
    // SAFETY: stream owns the live fd and buffer is writable for its entire length.
    let read = unsafe {
        recv(
            stream.as_raw_fd(),
            buffer.as_mut_ptr(),
            buffer.len(),
            MSG_DONTWAIT,
        )
    };
    if read < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(read as usize)
    }
}

#[cfg(not(target_os = "linux"))]
fn try_socket_read(_: &std::net::TcpStream, _: &mut [u8]) -> std::io::Result<usize> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

pub fn tcp_read_bytes(handle: FolInt, count: FolInt) -> FolVec<u8> {
    read_socket_stream(handle, count, false)
}

pub fn tcp_try_read_bytes(handle: FolInt, count: FolInt) -> FolVec<u8> {
    read_socket_stream(handle, count, true)
}

pub fn tcp_write_bytes(handle: FolInt, bytes: FolVec<u8>) -> FolInt {
    use std::io::Write;
    let owner = crate::unix::fd::fd_table().get(handle);
    let Some(crate::unix::fd::FdResource::TcpStream(stream)) = owner.as_ref().map(|e| &e.resource)
    else {
        return socket_send_result(Err(bad_socket_transfer()));
    };
    let mut stream = stream;
    if bytes.as_slice().len() > MAX_SOCKET_CHUNK as usize {
        return socket_send_result(Err(bad_socket_transfer()));
    }
    socket_send_result(stream.write(bytes.as_slice()))
}

#[cfg(target_os = "linux")]
fn try_socket_write(stream: &std::net::TcpStream, buffer: &[u8]) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn send(fd: i32, data: *const u8, length: usize, flags: i32) -> isize;
    }
    const MSG_DONTWAIT: i32 = 0x40;
    const MSG_NOSIGNAL: i32 = 0x4000;
    // SAFETY: stream owns the descriptor and buffer covers the full readable span.
    let wrote = unsafe {
        send(
            stream.as_raw_fd(),
            buffer.as_ptr(),
            buffer.len(),
            MSG_DONTWAIT | MSG_NOSIGNAL,
        )
    };
    if wrote < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(wrote as usize)
    }
}

#[cfg(not(target_os = "linux"))]
fn try_socket_write(_: &std::net::TcpStream, _: &[u8]) -> std::io::Result<usize> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

pub fn tcp_try_write_bytes(handle: FolInt, bytes: FolVec<u8>, offset: FolInt) -> FolInt {
    let owner = crate::unix::fd::fd_table().get(handle);
    let Some(crate::unix::fd::FdResource::TcpStream(stream)) = owner.as_ref().map(|e| &e.resource)
    else {
        return socket_send_result(Err(bad_socket_transfer()));
    };
    let Ok(offset) = usize::try_from(offset) else {
        return socket_send_result(Err(bad_socket_transfer()));
    };
    let slice = bytes.as_slice();
    if slice.len() > MAX_SOCKET_CHUNK as usize || offset > slice.len() {
        return socket_send_result(Err(bad_socket_transfer()));
    }
    socket_send_result(try_socket_write(stream, &slice[offset..]))
}

pub fn udp_recv_bytes(handle: FolInt, limit: FolInt) -> FolVec<u8> {
    let owner = crate::unix::fd::fd_table().get(handle);
    let Some(crate::unix::fd::FdResource::UdpSocket(socket)) = owner.as_ref().map(|e| &e.resource)
    else {
        return socket_receive_result(Vec::new(), Err(bad_socket_transfer()));
    };
    if !(1..=MAX_SOCKET_CHUNK).contains(&limit) {
        return socket_receive_result(Vec::new(), Err(bad_socket_transfer()));
    }
    let mut buffer = vec![0; limit as usize + 1];
    let result = socket.recv(&mut buffer).and_then(|count| {
        if count > limit as usize {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "datagram exceeds byte limit",
            ))
        } else {
            Ok(count)
        }
    });
    socket_receive_result(buffer, result)
}

pub fn udp_send_bytes(handle: FolInt, address: FolStr, bytes: FolVec<u8>) -> FolInt {
    let owner = crate::unix::fd::fd_table().get(handle);
    let Some(crate::unix::fd::FdResource::UdpSocket(socket)) = owner.as_ref().map(|e| &e.resource)
    else {
        return socket_send_result(Err(bad_socket_transfer()));
    };
    if bytes.as_slice().len() > MAX_SOCKET_CHUNK as usize {
        return socket_send_result(Err(bad_socket_transfer()));
    }
    socket_send_result(socket.send_to(bytes.as_slice(), address.as_str()))
}

pub fn tcp_peer_addr(handle: crate::value::FolInt) -> FolStr {
    match clone_stream(handle).and_then(|stream| stream.peer_addr()) {
        Ok(addr) => {
            clear_os_error();
            FolStr::new(addr.to_string())
        }
        Err(error) => {
            note_os_error(&error);
            FolStr::new(String::new())
        }
    }
}

/// Half-close: 0 stops reading, 1 stops writing, 2 both.
pub fn tcp_shutdown(
    handle: crate::value::FolInt,
    how: crate::value::FolInt,
) -> crate::value::FolInt {
    let direction = match how {
        0 => std::net::Shutdown::Read,
        1 => std::net::Shutdown::Write,
        _ => std::net::Shutdown::Both,
    };
    let stream = match clone_stream(handle) {
        Ok(stream) => stream,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    report_unit(stream.shutdown(direction))
}

pub fn udp_bind(address: FolStr) -> crate::value::FolInt {
    match std::net::UdpSocket::bind(address.as_str()) {
        Ok(socket) => register_socket(SocketSlot::Datagram(socket)),
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

pub fn udp_send_to(
    handle: crate::value::FolInt,
    address: FolStr,
    payload: FolStr,
) -> crate::value::FolInt {
    let socket = match clone_datagram(handle) {
        Ok(socket) => socket,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    socket_send_result(socket.send_to(payload.as_str().as_bytes(), address.as_str()))
}

/// Blocks for one datagram, returning `[payload, sender]`.
pub fn udp_recv_from(handle: crate::value::FolInt) -> FolVec<FolStr> {
    let empty = || FolVec::from_items(vec![FolStr::new(String::new()); 2]);
    let socket = match clone_datagram(handle) {
        Ok(socket) => socket,
        Err(error) => {
            note_os_error(&error);
            return empty();
        }
    };
    let mut buffer = vec![0u8; 65536];
    match socket.recv_from(&mut buffer) {
        Ok((count, from)) => {
            clear_os_error();
            FolVec::from_items(vec![
                FolStr::new(String::from_utf8_lossy(&buffer[..count]).into_owned()),
                FolStr::new(from.to_string()),
            ])
        }
        Err(error) => {
            note_os_error(&error);
            empty()
        }
    }
}

/// Every address a host name resolves to.
pub fn dns_resolve(host: FolStr) -> FolVec<FolStr> {
    use std::net::{IpAddr, ToSocketAddrs};
    let raw = host.as_str();
    if let Ok(ip) = raw.parse::<IpAddr>() {
        clear_os_error();
        return FolVec::from_items(vec![FolStr::new(ip.to_string())]);
    }
    let query = if raw.starts_with('[') && raw.ends_with(']') {
        format!("{raw}:0")
    } else if raw.contains(':') {
        format!("[{raw}]:0")
    } else {
        format!("{raw}:0")
    };
    match query.to_socket_addrs() {
        Ok(addresses) => {
            clear_os_error();
            FolVec::from_items(
                addresses
                    .map(|addr| FolStr::new(addr.ip().to_string()))
                    .collect(),
            )
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

/// The address a listener actually bound, which is how a caller learns the port
/// after binding to `:0`.
pub fn tcp_local_addr(handle: crate::value::FolInt) -> FolStr {
    let result = match crate::unix::fd::fd_table().get(handle) {
        Some(entry) => match &entry.resource {
            crate::unix::fd::FdResource::TcpListener(listener) => listener.local_addr(),
            crate::unix::fd::FdResource::TcpStream(stream) => stream.local_addr(),
            crate::unix::fd::FdResource::UdpSocket(socket) => socket.local_addr(),
            _ => Err(unknown_socket_error()),
        },
        None => Err(unknown_socket_error()),
    };
    match result {
        Ok(addr) => {
            clear_os_error();
            FolStr::new(addr.to_string())
        }
        Err(error) => {
            note_os_error(&error);
            FolStr::new(String::new())
        }
    }
}

/// One line of standard input, newline stripped.
pub fn read_line() -> FolStr {
    let mut line = String::new();
    match std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line) {
        Ok(0) => {
            clear_os_error();
            FolStr::new(String::new())
        }
        Ok(_) => {
            clear_os_error();
            while line.ends_with('\n') || line.ends_with('\r') {
                line.pop();
            }
            FolStr::new(line)
        }
        Err(error) => {
            note_os_error(&error);
            FolStr::new(String::new())
        }
    }
}

pub fn read_all() -> FolStr {
    let mut buffer = String::new();
    match std::io::Read::read_to_string(&mut std::io::stdin().lock(), &mut buffer) {
        Ok(_) => {
            clear_os_error();
            FolStr::new(buffer)
        }
        Err(error) => {
            note_os_error(&error);
            FolStr::new(String::new())
        }
    }
}

pub fn file_exists(path: FolStr) -> crate::value::FolBool {
    std::path::Path::new(path.as_str()).exists()
}

pub fn is_file(path: FolStr) -> crate::value::FolBool {
    std::path::Path::new(path.as_str()).is_file()
}

pub fn is_dir(path: FolStr) -> crate::value::FolBool {
    std::path::Path::new(path.as_str()).is_dir()
}

/// Milliseconds since the epoch, or -1 when the file or its metadata cannot be
/// read. A sentinel rather than a fault: staleness checks ask about files that
/// legitimately may not exist yet.
pub fn file_mtime(path: FolStr) -> crate::value::FolInt {
    std::fs::metadata(path.as_str())
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(-1, |elapsed| elapsed.as_millis() as crate::value::FolInt)
}

pub fn file_size(path: FolStr) -> crate::value::FolInt {
    std::fs::metadata(path.as_str()).map_or(-1, |meta| meta.len() as crate::value::FolInt)
}

/// The mutating filesystem hooks all report 0 for success and 1 for failure,
/// matching `write_file`, which already reports that way.
pub fn make_dir(path: FolStr) -> crate::value::FolInt {
    report_unit(std::fs::create_dir_all(path.as_str()))
}

pub fn remove_file(path: FolStr) -> crate::value::FolInt {
    report_unit(std::fs::remove_file(path.as_str()))
}

pub fn rename_file(from: FolStr, to: FolStr) -> crate::value::FolInt {
    report_unit(std::fs::rename(from.as_str(), to.as_str()))
}

pub fn copy_file(from: FolStr, to: FolStr) -> crate::value::FolInt {
    report_unit(std::fs::copy(from.as_str(), to.as_str()).map(|_| ()))
}

pub fn append_file(path: FolStr, contents: FolStr) -> crate::value::FolInt {
    use std::io::Write;
    report_unit(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path.as_str())
            .and_then(|mut file| file.write_all(contents.as_str().as_bytes())),
    )
}

pub fn current_dir() -> FolStr {
    std::env::current_dir().map_or_else(
        |_| FolStr::new(String::new()),
        |path| FolStr::new(path.display().to_string()),
    )
}

pub fn exit_process(status: crate::value::FolInt) -> crate::value::FolNever {
    std::process::exit(status as i32);
}

/// A command's standard output. `shell` reports only the exit status, which is
/// why capturing needed its own hook rather than a flag.
pub fn shell_out(command: FolStr) -> FolStr {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(command.as_str())
        .output()
        .map_or_else(
            |_| FolStr::new(String::new()),
            |output| FolStr::new(String::from_utf8_lossy(&output.stdout).into_owned()),
        )
}

pub fn parse_int(text: FolStr, fallback: crate::value::FolInt) -> crate::value::FolInt {
    text.as_str()
        .trim()
        .parse::<crate::value::FolInt>()
        .unwrap_or(fallback)
}

/// A float rendered with a fixed number of decimal places, clamped to what
/// f64 can actually distinguish.
pub fn float_to_str(value: crate::value::FolFloat, decimals: crate::value::FolInt) -> FolStr {
    let places = decimals.clamp(0, 17) as usize;
    FolStr::new(format!("{value:.places$}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn process_pipe_handle_reservations_never_wrap_or_partially_allocate() {
        use std::sync::atomic::{AtomicI64, Ordering};
        let next = AtomicI64::new(i64::MAX - 2);
        assert_eq!(super::reserve_handles(&next, 2).unwrap(), i64::MAX - 2);
        assert!(super::reserve_handles(&next, 1).is_err());
        assert_eq!(next.load(Ordering::Relaxed), i64::MAX);
        let next = AtomicI64::new(1);
        assert!(super::reserve_handles(&next, 0).is_err());
        assert!(super::reserve_handles(&next, -1).is_err());
        assert_eq!(next.load(Ordering::Relaxed), 1);
    }

    use super::*;

    #[test]
    fn substring_search_from_byte_boundaries() {
        let text = FolStr::new("xαxα");
        let alpha = FolStr::new("α");
        assert_eq!(str_find_from(text.clone(), alpha.clone(), 0), 1);
        assert_eq!(str_find_from(text.clone(), alpha.clone(), 3), 4);
        assert_eq!(str_find_from(text.clone(), alpha.clone(), 2), -1);
        assert_eq!(str_find_from(text.clone(), alpha.clone(), 6), -1);
        assert_eq!(str_find_from(text.clone(), alpha.clone(), -1), -1);
        assert_eq!(str_find_from(text.clone(), alpha, 7), -1);
        assert_eq!(str_find_from(text, FolStr::new(""), 6), 6);
    }

    #[test]
    fn an_environment_name_setenv_cannot_hold_fails_instead_of_panicking() {
        for name in ["", "A=B", "A\0B"] {
            assert_eq!(
                set_env_var(FolStr::new(name), FolStr::new("x")),
                -1,
                "{name:?}"
            );
            assert_eq!(os_error_kind(), 13, "{name:?} must report invalid input");
            assert_eq!(unset_env_var(FolStr::new(name)), -1, "{name:?}");
        }
        assert_eq!(
            set_env_var(FolStr::new("FOL_RUNTIME_ENV_PROBE"), FolStr::new("a\0b")),
            -1
        );
        assert_eq!(
            set_env_var(FolStr::new("FOL_RUNTIME_ENV_PROBE"), FolStr::new("ok")),
            0
        );
        assert_eq!(os_error_kind(), 0);
        assert_eq!(unset_env_var(FolStr::new("FOL_RUNTIME_ENV_PROBE")), 0);
    }

    #[test]
    fn str_sub_never_panics_on_a_start_inside_a_character() {
        // Every interior offset of a 2-byte and a 4-byte character, at the
        // lengths that used to invert the range.
        for text in ["héllo", "a😀b"] {
            for start in 0..=text.len() {
                for len in 0..3 {
                    let taken = str_sub(FolStr::new(text), start as i64, len as i64);
                    assert!(
                        text.contains(taken.as_str()),
                        "sub({text:?}, {start}, {len}) should be a slice of the input"
                    );
                }
            }
        }
    }

    #[test]
    fn str_sub_snaps_both_ends_forward_to_character_boundaries() {
        // A zero length stays empty instead of widening to a whole character.
        assert_eq!(str_sub(FolStr::new("héllo"), 2, 0).as_str(), "");
        // find() reports a byte index, so find-then-sub has to return the
        // character that find located.
        assert_eq!(str_sub(FolStr::new("unié"), 3, 1).as_str(), "é");
        assert_eq!(str_sub(FolStr::new("hello"), 1, 3).as_str(), "ell");
        // Out-of-range ends clamp rather than panicking.
        assert_eq!(str_sub(FolStr::new("hi"), 0, 99).as_str(), "hi");
        assert_eq!(str_sub(FolStr::new("hi"), 99, 1).as_str(), "");
        assert_eq!(str_sub(FolStr::new("hi"), -5, 1).as_str(), "h");
    }

    fn task_registry_test_guard() -> std::sync::MutexGuard<'static, ()> {
        static TEST_TASKS: std::sync::Mutex<()> = std::sync::Mutex::new(());
        TEST_TASKS.lock().unwrap_or_else(|error| error.into_inner())
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct DemoEcho(&'static str);

    impl FolEchoFormat for DemoEcho {
        fn fol_echo_format(&self) -> String {
            format!("demo({})", self.0)
        }
    }

    #[test]
    fn std_tier_marks_heap_and_os() {
        assert_eq!(module_name(), "std");
        assert_eq!(tier_name(), "std");
        assert_eq!(TIER, RuntimeTier::new("std", true, true));
        assert_eq!(capabilities(), TIER);
    }

    #[test]
    fn std_tier_builds_on_core_and_memo_tiers() {
        assert_eq!(base_core_tier(), crate::core::TIER);
        assert_eq!(base_memo_tier(), crate::memo::TIER);
        assert!(base_memo_tier().has_heap);
        assert!(capabilities().has_heap);
        assert!(capabilities().has_os);
    }

    #[test]
    fn spawned_tasks_and_nested_spawns_are_joined() {
        let _task_registry = task_registry_test_guard();
        let completed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let outer_completed = completed.clone();
        spawn_task(move || {
            outer_completed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let inner_completed = outer_completed.clone();
            spawn_task(move || {
                inner_completed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            });
        });

        join_all_tasks();

        assert_eq!(completed.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn cloned_senders_feed_one_uncloned_channel_receiver() {
        let _task_registry = task_registry_test_guard();
        let channel = FolChannel::default();
        let first = channel
            .acquire_sender()
            .expect("sender acquired before receiver use");
        let second = first.clone();
        spawn_task(move || first.send(19).expect("receiver remains open"));
        spawn_task(move || second.send(23).expect("receiver remains open"));

        let left = channel
            .receive_optional()
            .into_option()
            .expect("first payload present");
        let right = channel
            .receive_optional()
            .into_option()
            .expect("second payload present");
        join_all_tasks();

        assert_eq!(left + right, 42);
    }

    #[test]
    fn receiver_acquisition_relinquishes_only_the_local_transmitter() {
        let channel = FolChannel::default();
        let sender = channel
            .acquire_sender()
            .expect("sender acquired before receiver use");
        sender.send(19).expect("receiver remains open");

        assert_eq!(channel.receive_optional().into_option(), Some(19));
        assert!(channel.acquire_sender().is_none());

        sender.send(23).expect("pre-acquired sender remains valid");
        assert_eq!(channel.receive_optional().into_option(), Some(23));
    }

    #[test]
    fn awaiting_an_eventual_consumes_its_runtime_handle() {
        let _task_registry = task_registry_test_guard();
        let eventual = spawn_eventual(|| 42);
        assert_eq!(eventual.await_value(), 42);
        join_all_tasks();
    }

    #[test]
    fn task_join_guard_joins_during_unwind() {
        let _task_registry = task_registry_test_guard();
        let completed = Arc::new(AtomicBool::new(false));
        let task_completed = completed.clone();
        let outcome = std::panic::catch_unwind(move || {
            let _guard = task_join_guard();
            spawn_task(move || task_completed.store(true, Ordering::Release));
            panic!("exercise generated-entry unwind");
        });

        assert!(outcome.is_err());
        assert!(completed.load(Ordering::Acquire));
    }

    #[test]
    fn task_join_drains_remaining_handles_before_rethrowing_a_panic() {
        let _task_registry = task_registry_test_guard();
        let completed = Arc::new(AtomicBool::new(false));
        let task_completed = completed.clone();
        spawn_task(|| panic!("first task fails"));
        spawn_task(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            task_completed.store(true, Ordering::Release);
        });

        let outcome = std::panic::catch_unwind(join_all_tasks);

        assert!(outcome.is_err());
        assert!(completed.load(Ordering::Acquire));
    }

    #[test]
    fn task_registry_reaps_finished_tasks_and_preserves_panic_order() {
        let _task_registry = task_registry_test_guard();
        let (release, wait) = mpsc::channel();
        spawn_task(move || {
            wait.recv().unwrap();
            panic!("earliest spawned panic");
        });
        spawn_task(|| panic!("later completed panic"));
        let (registry, _) = task_registry();
        for i in 0..160 {
            let eventual = spawn_eventual(move || i);
            assert_eq!(eventual.await_value(), i);
        }
        {
            let tasks = registry.lock().unwrap();
            assert!(tasks.pending.len() < 128);
            assert_eq!(tasks.reaped_panics.len(), 1);
        }
        release.send(()).unwrap();
        let error = std::panic::catch_unwind(join_all_tasks).unwrap_err();
        assert_eq!(
            error.downcast_ref::<&str>(),
            Some(&"earliest spawned panic")
        );
        assert!(registry.lock().unwrap().pending.is_empty());
    }

    #[test]
    fn task_join_guard_does_not_double_panic_during_entry_unwind() {
        let _task_registry = task_registry_test_guard();
        let outcome = std::panic::catch_unwind(|| {
            let _guard = task_join_guard();
            spawn_task(|| panic!("task fails during entry unwind"));
            panic!("entry fails");
        });

        assert!(outcome.is_err());
    }

    #[test]
    fn explicit_mutex_lock_blocks_other_handles_until_unlock() {
        let owner = FolMutex::from_value(1i64);
        let contender = owner.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (entered_tx, entered_rx) = mpsc::channel();

        let mut guard = owner.lock();
        let handle = std::thread::spawn(move || {
            started_tx.send(()).expect("announce mutex access");
            contender.with_mut(|value| {
                *value += 1;
                entered_tx.send(()).expect("announce protected access");
            });
        });

        started_rx.recv().expect("contender started");
        assert!(entered_rx
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_err());
        *guard += 40;
        drop(guard);

        entered_rx.recv().expect("contender entered after unlock");
        handle.join().expect("contender finished");
        assert_eq!(owner.with(|value| *value), 42);
    }

    #[test]
    fn runtime_echo_trait_and_helpers_freeze_backend_hook_boundary() {
        let value = DemoEcho("trace");

        assert_eq!(render_echo(&value), "demo(trace)");
        assert_eq!(echo(value.clone()), value);
    }

    #[test]
    fn runtime_echo_formats_builtin_scalars_and_strings() {
        let text = FolStr::from("Ada");

        assert_eq!(render_echo(&7i64), "7");
        assert_eq!(render_echo(&3.5f64), "3.5");
        assert_eq!(render_echo(&true), "true");
        assert_eq!(render_echo(&'x'), "x");
        assert_eq!(render_echo(&text), "Ada");
        assert_eq!(echo(text.clone()), text);
    }

    #[test]
    fn runtime_echo_formats_current_v1_container_families() {
        let array: FolArray<i64, 3> = [1, 2, 3];
        let vector = FolVec::from_items(vec![1, 2, 3]);
        let sequence = FolSeq::from_items(vec![1, 2, 3]);
        let set = FolSet::from_items(vec![3, 1, 2]);
        let map = FolMap::from_pairs(vec![(FolStr::from("lin"), 2), (FolStr::from("ada"), 1)]);

        assert_eq!(render_echo(&array), "arr[1, 2, 3]");
        assert_eq!(render_echo(&vector), "vec[1, 2, 3]");
        assert_eq!(render_echo(&sequence), "seq[1, 2, 3]");
        assert_eq!(render_echo(&set), "set{1, 2, 3}");
        assert_eq!(render_echo(&map), "map{ada: 1, lin: 2}");
    }

    #[test]
    fn runtime_echo_formats_current_v1_shell_families() {
        let some = FolOption::some(FolStr::from("Ada"));
        let nil = FolOption::<FolStr>::nil();
        let error = FolError::new(FolStr::from("broken"));

        assert_eq!(render_echo(&some), "some(Ada)");
        assert_eq!(render_echo(&nil), "nil");
        assert_eq!(render_echo(&error), "err(broken)");
    }

    #[test]
    fn runtime_echo_formats_nested_v1_values_stably() {
        let nested_seq =
            FolSeq::from_items(vec![FolOption::some(FolStr::from("Ada")), FolOption::nil()]);
        let nested_map = FolMap::from_pairs(vec![
            (
                FolStr::from("left"),
                FolError::new(FolSeq::from_items(vec![1i64, 2, 3])),
            ),
            (
                FolStr::from("right"),
                FolError::new(FolSeq::from_items(vec![4i64, 5])),
            ),
        ]);

        assert_eq!(render_echo(&nested_seq), "seq[some(Ada), nil]");
        assert_eq!(
            render_echo(&nested_map),
            "map{left: err(seq[1, 2, 3]), right: err(seq[4, 5])}"
        );
    }

    #[test]
    fn runtime_echo_formats_nested_container_values_stably() {
        let nested_seq = FolSeq::from_items(vec![
            FolSeq::from_items(vec![1i64, 2]),
            FolSeq::from_items(vec![3i64]),
        ]);
        let nested_map = FolMap::from_pairs(vec![
            (FolStr::from("left"), FolSet::from_items(vec![3i64, 1, 2])),
            (FolStr::from("right"), FolSet::from_items(vec![5i64, 4])),
        ]);

        assert_eq!(render_echo(&nested_seq), "seq[seq[1, 2], seq[3]]");
        assert_eq!(
            render_echo(&nested_map),
            "map{left: set{1, 2, 3}, right: set{4, 5}}"
        );
    }
}

#[cfg(test)]
mod phase_i_tests {
    use super::*;

    // The published SipHash-2-4 vectors: key = bytes 00..0f, input = the first
    // N bytes of 00,01,02,... Matching these is what makes the implementation
    // SipHash rather than merely a deterministic mixing function.
    const REFERENCE_KEY_LOW: u64 = 0x0706_0504_0302_0100;
    const REFERENCE_KEY_HIGH: u64 = 0x0f0e_0d0c_0b0a_0908;
    const REFERENCE_VECTORS: [u64; 9] = [
        0x726f_db47_dd0e_0e31,
        0x74f8_39c5_93dc_67fd,
        0x0d6c_8009_d9a9_4f5a,
        0x8567_6696_d7fb_7e2d,
        0xcf27_94e0_2771_87b7,
        0x1876_5564_cd99_a68d,
        0xcbc9_466e_58fe_e3ce,
        0xab02_00f5_8b01_d137,
        0x93f5_f579_9a93_2462,
    ];

    #[test]
    fn siphash24_matches_the_published_reference_vectors() {
        for (length, expected) in REFERENCE_VECTORS.iter().enumerate() {
            let input: Vec<u8> = (0..length as u8).collect();
            assert_eq!(
                siphash24(REFERENCE_KEY_LOW, REFERENCE_KEY_HIGH, &input),
                *expected,
                "siphash-2-4 vector for input length {length}"
            );
        }
    }

    #[test]
    fn hash_bytes_is_stable_and_length_sensitive() {
        assert_eq!(
            hash_bytes(FolVec::from_items(b"fol".to_vec())),
            hash_bytes(FolVec::from_items(b"fol".to_vec()))
        );
        assert_ne!(
            hash_bytes(FolVec::from_items(b"ab".to_vec())),
            hash_bytes(FolVec::from_items(b"ab\0".to_vec()))
        );
        assert_ne!(
            hash_bytes(FolVec::from_items(Vec::new())),
            hash_bytes(FolVec::from_items(vec![0u8]))
        );
        assert_ne!(
            hash_bytes(FolVec::from_items(vec![0u8, 255, 128])),
            hash_bytes(FolVec::from_items(vec![0u8, 255, 129]))
        );
    }

    #[test]
    fn hash_bytes_avalanches_on_a_single_bit_flip() {
        let base = hash_bytes(FolVec::from_items(b"avalanche".to_vec())) as u64;
        let flipped = hash_bytes(FolVec::from_items(b"avalanchd".to_vec())) as u64;
        let moved = (base ^ flipped).count_ones();
        assert!(
            (16..=48).contains(&moved),
            "expected roughly half of 64 bits to move, got {moved}"
        );
    }

    #[test]
    fn bytes_equal_ct_agrees_with_ordinary_equality() {
        assert!(bytes_equal_ct(FolStr::new("secret"), FolStr::new("secret")));
        assert!(bytes_equal_ct(FolStr::new(""), FolStr::new("")));
        assert!(!bytes_equal_ct(
            FolStr::new("secret"),
            FolStr::new("secrxt")
        ));
        // Differs only in the last byte: the case an early-exit compare leaks.
        assert!(!bytes_equal_ct(
            FolStr::new("secret"),
            FolStr::new("secreT")
        ));
        assert!(!bytes_equal_ct(FolStr::new("secret"), FolStr::new("secre")));
        assert!(!bytes_equal_ct(
            FolStr::new("secret"),
            FolStr::new("secrets")
        ));
    }

    #[test]
    fn backtrace_names_the_capturing_frame() {
        let captured = backtrace();
        assert!(!captured.as_str().is_empty());
    }
}

#[cfg(test)]
mod stream_and_text_tests {
    use super::*;

    fn bytes(values: &[u8]) -> FolVec<u8> {
        FolVec::from_items(values.to_vec())
    }

    #[test]
    fn string_byte_observation_accepts_owned_and_borrowed_text() {
        let text = FolStr::new("aλ");
        for (index, byte) in [
            (-1, -1),
            (0, 97),
            (1, 206),
            (2, 187),
            (3, -1),
            (i64::MAX, -1),
        ] {
            assert_eq!(str_byte(&text, index), byte);
        }
        assert_eq!(str_byte(text, 0), 97);
        assert_eq!(str_byte("", 0), -1);
        let text = FolStr::new("x".repeat(1024 * 1024));
        assert_eq!(
            (0..text.len())
                .map(|i| str_byte(&text, i as i64))
                .sum::<i64>(),
            120 * 1024 * 1024
        );
    }

    #[test]
    fn str_from_bytes_round_trips_multibyte_text() {
        let text = "héllo wörld";
        let encoded = str_bytes(FolStr::new(text));
        assert_eq!(encoded.as_slice().len(), text.len());
        assert_eq!(str_from_bytes(encoded).as_str(), text);
    }

    #[test]
    fn str_from_bytes_refuses_invalid_rather_than_substituting() {
        assert_eq!(str_from_bytes(bytes(&[104, 233, 108])).as_str(), "");
        assert!(!bytes_valid_utf8(bytes(&[104, 233, 108])));
        assert!(bytes_valid_utf8(bytes(&[104, 105])));
    }

    #[test]
    fn utf8_prefix_len_makes_every_split_point_lossless() {
        let text = "héllo wörld ünïcode";
        let all = str_bytes(FolStr::new(text));
        let raw: Vec<u8> = all.as_slice().to_vec();
        for chunk in 1..=raw.len() {
            let mut carry: Vec<u8> = Vec::new();
            let mut rebuilt = String::new();
            for window in raw.chunks(chunk) {
                carry.extend_from_slice(window);
                let ready = utf8_prefix_len(bytes(&carry)) as usize;
                rebuilt.push_str(str_from_bytes(bytes(&carry[..ready])).as_str());
                carry = carry[ready..].to_vec();
            }
            assert_eq!(rebuilt, text, "chunk size {chunk} lost data");
            assert!(carry.is_empty(), "chunk size {chunk} left a partial tail");
        }
    }

    #[test]
    fn utf8_prefix_len_separates_incomplete_from_malformed() {
        // 0xC3 opens a two-byte sequence, so only "h" is complete.
        assert_eq!(utf8_prefix_len(bytes(&[104, 0xC3])), 1);
        // 0xFF can never begin a sequence.
        assert_eq!(utf8_prefix_len(bytes(&[0xFF, 104])), 0);
        assert_eq!(utf8_prefix_len(bytes(&[104, 105])), 2);
    }

    #[test]
    fn widths_follow_terminal_columns_not_bytes_or_codepoints() {
        assert_eq!(str_width(FolStr::new("hello")), 5);
        // 6 bytes, 2 codepoints, 4 columns.
        assert_eq!(str_width(FolStr::new("日本")), 4);
        assert_eq!(str_width(FolStr::new("👍")), 2);
        // A combining accent adds no column.
        assert_eq!(str_width(FolStr::new("e\u{0301}")), 1);
        assert_eq!(str_width(FolStr::new("héllo")), 5);
        assert_eq!(chr_width('日'), 2);
        assert_eq!(chr_width('a'), 1);
        assert_eq!(chr_width('\u{0301}'), 0);
        // Controls occupy nothing.
        assert_eq!(chr_width('\n'), 0);
    }

    #[test]
    fn flt_to_str_exact_round_trips_where_fixed_decimals_do_not() {
        for value in [0.1_f64, 1.0 / 3.0, 1e-7, 12345.6789, -0.0] {
            let rendered = flt_to_str_exact(value);
            let parsed: f64 = rendered.as_str().parse().expect("should reparse");
            assert_eq!(
                parsed.to_bits(),
                value.to_bits(),
                "{rendered} did not round-trip"
            );
        }
        assert_eq!(flt_to_str_exact(0.1).as_str(), "0.1");
        assert_eq!(flt_to_str_exact(f64::INFINITY).as_str(), "inf");
        assert!(flt_to_str_exact(f64::NAN).as_str() == "nan");
    }

    #[test]
    fn file_handles_stream_seek_and_close() {
        let mut path = std::env::temp_dir();
        path.push(format!("fol_stream_probe_{}.bin", std::process::id()));
        let path_str = FolStr::new(path.to_string_lossy().into_owned());

        let writer = file_open(path_str.clone(), 1);
        assert!(writer > 0);
        let payload = str_bytes(FolStr::new("héllo"));
        assert_eq!(
            file_write(writer, payload.clone()),
            payload.as_slice().len() as i64
        );
        assert_eq!(file_flush(writer), 0);
        assert_eq!(file_close(writer), 0);
        assert_eq!(file_close(writer), -1, "a handle closes once");

        let reader = file_open(path_str.clone(), 0);
        assert_eq!(file_read(reader, 1).as_slice(), &[104]);
        assert_eq!(file_seek(reader, 0, 0), 0);
        assert_eq!(file_seek(reader, -1, 2), 5);
        assert_eq!(file_seek(reader, 0, 9), -1, "unknown whence is refused");
        assert_eq!(file_close(reader), 0);

        assert_eq!(file_open(path_str, 9), -1, "unknown mode is refused");
        assert_eq!(file_read(999_999, 4).as_slice().len(), 0);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn fol_channel_receive_optional_sets_closed_on_disconnect() {
        let channel = FolChannel::<i64>::default();
        let sender = channel.acquire_sender().unwrap();
        assert!(sender.send(7).is_ok());
        drop(sender);
        assert_eq!(channel.receive_optional(), FolOption::Some(7));
        assert!(!channel.is_closed());
        assert_eq!(channel.receive_optional(), FolOption::Nil);
        assert!(channel.is_closed());
    }

    #[test]
    fn stdout_non_broken_pipe_error_does_not_exit() {
        clear_os_error();
        handle_stdout_error(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "simulated write failure",
        ));
        assert_eq!(os_error_kind(), 2);
        clear_os_error();
    }

    #[test]
    fn key_feed_blocking_read_releases_lock_for_timed_read() {
        let (tx, rx) = std::sync::mpsc::channel::<crate::value::FolInt>();
        let feed = std::sync::Arc::new(KeyFeed::spawn_with(move || rx.recv().unwrap_or(-1)));
        let blocker_feed = std::sync::Arc::clone(&feed);
        let blocker = std::thread::spawn(move || blocker_feed.read_blocking());
        std::thread::sleep(std::time::Duration::from_millis(10));
        let start = std::time::Instant::now();
        assert_eq!(feed.read_timeout(20), -2);
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
        assert!(tx.send(65).is_ok());
        assert_eq!(blocker.join().unwrap(), 65);
        assert!(feed.idle());
    }

    #[test]
    fn key_feed_concurrent_readers_drain_bytes_and_wake_all_on_eof() {
        let (tx, rx) = std::sync::mpsc::channel::<crate::value::FolInt>();
        let feed = std::sync::Arc::new(KeyFeed::spawn_with(move || rx.recv().unwrap_or(-1)));

        let f1 = std::sync::Arc::clone(&feed);
        let f2 = std::sync::Arc::clone(&feed);
        let t1 = std::thread::spawn(move || f1.read_blocking());
        let t2 = std::thread::spawn(move || f2.read_timeout(2_000));
        std::thread::sleep(std::time::Duration::from_millis(15));
        assert!(tx.send(65).is_ok());
        assert!(tx.send(66).is_ok());
        let mut results = [t1.join().unwrap(), t2.join().unwrap()];
        results.sort();
        assert_eq!(results, [65, 66]);
        assert!(feed.idle());

        let e1 = std::sync::Arc::clone(&feed);
        let e2 = std::sync::Arc::clone(&feed);
        let e3 = std::sync::Arc::clone(&feed);
        let w1 = std::thread::spawn(move || e1.read_blocking());
        let w2 = std::thread::spawn(move || e2.read_blocking());
        let w3 = std::thread::spawn(move || e3.read_timeout(2_000));
        std::thread::sleep(std::time::Duration::from_millis(15));
        drop(tx);
        assert_eq!(w1.join().unwrap(), -1);
        assert_eq!(w2.join().unwrap(), -1);
        assert_eq!(w3.join().unwrap(), -1);
        assert!(feed.idle());
    }

    #[test]
    fn file_lock_holds_fd_alive_across_concurrent_close() {
        let dir = fol_testkit::TempFixture::new("flock_race");
        std::fs::create_dir_all(dir.path()).unwrap();
        let file_path = dir.path().join("lock.bin");
        let path_str = FolStr::new(file_path.to_string_lossy().into_owned());

        let holder = file_open(path_str.clone(), 3);
        let waiter_handle = file_open(path_str, 3);
        assert!(holder > 0 && waiter_handle > 0);
        assert_eq!(file_lock(holder, true, false), 0);

        let waiter = std::thread::spawn(move || file_lock(waiter_handle, true, true));
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(file_close(waiter_handle), 0);
        assert_eq!(file_unlock(holder), 0);
        assert_eq!(waiter.join().unwrap(), 0);
        assert_eq!(file_close(holder), 0);
    }

    #[test]
    fn os_error_clears_across_file_dir_socket_and_seek_validates_inputs() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("fol_os_err_hygiene_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("sample.txt");
        let file_str = FolStr::new(file_path.to_string_lossy().into_owned());
        let dir_str = FolStr::new(dir.to_string_lossy().into_owned());

        let poison = || {
            let _ = read_file(FolStr::new("/nonexistent/fol/os_error_probe"));
            assert_eq!(os_error_kind(), 1);
        };

        poison();
        assert_eq!(write_file(file_str.clone(), FolStr::new("abc")), 0);
        assert_eq!(os_error_kind(), 0);

        poison();
        assert_eq!(read_bytes(file_str.clone()).as_slice(), b"abc");
        assert_eq!(os_error_kind(), 0);

        poison();
        assert!(!dir_entries(dir_str.clone()).as_slice().is_empty());
        assert_eq!(os_error_kind(), 0);

        poison();
        assert!(!dir_list(dir_str.clone()).as_str().is_empty());
        assert_eq!(os_error_kind(), 0);

        poison();
        assert!(permissions(file_str.clone()) >= 0);
        assert_eq!(os_error_kind(), 0);

        assert_eq!(set_permissions(file_str.clone(), -1), -1);
        assert_eq!(os_error_kind(), 13);

        let h = file_open(file_str.clone(), 3);
        assert!(h > 0);
        assert_eq!(file_seek(h, -1, 0), -1);
        assert_eq!(os_error_kind(), 13);
        assert_eq!(file_seek(h, 0, 99), -1);
        assert_eq!(os_error_kind(), 13);

        poison();
        assert_eq!(file_seek(h, 0, 0), 0);
        assert_eq!(os_error_kind(), 0);

        poison();
        assert_eq!(file_read(h, 3).as_slice(), b"abc");
        assert_eq!(os_error_kind(), 0);

        poison();
        assert_eq!(file_write(h, FolVec::from_items(vec![b'!'])), 1);
        assert_eq!(os_error_kind(), 0);

        poison();
        assert_eq!(file_flush(h), 0);
        assert_eq!(os_error_kind(), 0);

        // Large file_read count is capped safely without aborting.
        assert_eq!(file_seek(h, 0, 0), 0);
        assert_eq!(file_read(h, i64::MAX).as_slice(), b"abc!");
        assert_eq!(os_error_kind(), 0);
        assert_eq!(file_close(h), 0);

        poison();
        let listener = tcp_listen(FolStr::new("127.0.0.1:0"));
        assert!(listener > 0);
        assert_eq!(os_error_kind(), 0);
        poison();
        assert!(!tcp_local_addr(listener).as_str().is_empty());
        assert_eq!(os_error_kind(), 0);
        poison();
        assert_eq!(tcp_close(listener), 0);
        assert_eq!(os_error_kind(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn random_bytes_caps_extreme_counts_and_dns_resolve_handles_ipv6() {
        let huge = random_bytes(i64::MAX);
        assert!(huge.as_slice().is_empty());
        assert_eq!(os_error_kind(), 13);

        let resolved = dns_resolve(FolStr::new("::1"));
        assert_eq!(resolved.as_slice(), &[FolStr::new("::1")]);
        assert_eq!(os_error_kind(), 0);
    }

    #[test]
    fn child_wait_and_kill_race_without_pid_reuse_window() {
        for _ in 0..8 {
            let handle = child_spawn(
                FolStr::new("/bin/sh"),
                FolVec::from_items(vec![FolStr::new("-c"), FolStr::new("sleep 0.02")]),
            );
            assert!(handle > 0);
            let killer = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(5));
                let _ = child_kill(handle, 15);
            });
            let code = child_wait(handle);
            killer.join().unwrap();
            assert!(code == 0 || code == -1);
            assert_eq!(child_kill(handle, 15), -1);
        }
    }

    #[test]
    fn time_parts_and_from_parts_handle_extremes_without_overflow() {
        let max_parts = time_parts(i64::MAX);
        assert_eq!(max_parts.as_slice().len(), 9);
        let min_parts = time_parts(i64::MIN);
        assert_eq!(min_parts.as_slice().len(), 9);

        let sat_high = time_from_parts(FolVec::from_items(vec![1_000_000_000, 1, 1]));
        assert_eq!(sat_high, i64::MAX);
        let sat_low = time_from_parts(FolVec::from_items(vec![-1_000_000_000, 1, 1]));
        assert_eq!(sat_low, i64::MIN);
    }
}
