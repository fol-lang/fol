//! Differential tests of the pure-FOL runtime's channels, mutexes, tasks,
//! eventuals and thread identities against the Rust runtime.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_runtime::c_abi;
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CString};
use std::fmt::Debug;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Barrier, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

type Visit = extern "C" fn(*mut u8);
type Produce = extern "C" fn(*mut u8, *mut u8);

extern "C" {
    fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(lib: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn pthread_self() -> usize;
    fn pthread_getattr_np(thread: usize, attr: *mut u64) -> i32;
    fn pthread_attr_getstacksize(attr: *const u64, size: *mut usize) -> i32;
    fn pthread_attr_destroy(attr: *mut u64) -> i32;
    fn setrlimit(resource: i32, limit: *const [u64; 2]) -> i32;
    fn getrlimit(resource: i32, limit: *mut [u64; 2]) -> i32;
    fn malloc(size: usize) -> *mut u8;
    fn free(block: *mut u8);
    fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
    fn siginterrupt(number: i32, state: i32) -> i32;
    fn pthread_kill(thread: usize, number: i32) -> i32;
    fn strtol(text: *const c_char, end: *mut *mut c_char, base: i32) -> i64;
}

macro_rules! api {
    ($($field:ident = $symbol:ident($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Api { $($field: extern "C" fn($($arg),*) $(-> $ret)?),* }

        impl Api {
            const SYMBOLS: &'static [&'static str] = &[$(stringify!($symbol)),*];

            fn rust() -> Self {
                Self { $($field: c_abi::$symbol),* }
            }

            fn pure(lib: *mut c_void) -> Self {
                Self { $($field: unsafe {
                    std::mem::transmute::<*mut c_void, extern "C" fn($($arg),*) $(-> $ret)?>(
                        symbol(lib, stringify!($symbol)),
                    )
                }),* }
            }
        }
    };
}

api! {
    chan_acquire_receiver = fol_rt_chan_acquire_receiver(*mut u8) -> *mut u8;
    chan_acquire_sender = fol_rt_chan_acquire_sender(*mut u8) -> *mut u8;
    chan_drop = fol_rt_chan_drop(*mut u8);
    chan_is_closed = fol_rt_chan_is_closed(*mut u8) -> u8;
    chan_new = fol_rt_chan_new(u64, u64, Option<Visit>) -> *mut u8;
    chan_recv = fol_rt_chan_recv(*mut u8, *mut u8, u64) -> u8;
    chan_send = fol_rt_chan_send(*mut u8, *const u8, u64) -> u8;
    chan_try_recv = fol_rt_chan_try_recv(*mut u8, *mut u8, u64) -> u8;
    eventual_await = fol_rt_eventual_await(*mut u8, *mut u8, u64);
    eventual_drop = fol_rt_eventual_drop(*mut u8);
    eventual_spawn = fol_rt_eventual_spawn(Produce, *mut u8, u64, u64, Option<Visit>) -> *mut u8;
    join_all_tasks = fol_rt_join_all_tasks();
    logic_attempt = fol_rt_logic_attempt(Visit, *mut u8) -> u8;
    mutex_clone = fol_rt_mutex_clone(*mut u8) -> *mut u8;
    mutex_drop = fol_rt_mutex_drop(*mut u8);
    mutex_lock = fol_rt_mutex_lock(*mut u8) -> *mut u8;
    mutex_new = fol_rt_mutex_new(u64, u64, *const u8, Option<Visit>) -> *mut u8;
    mutex_replace = fol_rt_mutex_replace(*mut u8, *const u8, u64);
    mutex_unlock = fol_rt_mutex_unlock(*mut u8);
    panic_bounds = fol_rt_panic_bounds(i64, i64) -> !;
    panic_msg = fol_rt_panic_msg(*const u8, u64) -> !;
    receiver_drop = fol_rt_receiver_drop(*mut u8);
    receiver_is_closed = fol_rt_receiver_is_closed(*mut u8) -> u8;
    receiver_recv = fol_rt_receiver_recv(*mut u8, *mut u8, u64) -> u8;
    receiver_try_recv = fol_rt_receiver_try_recv(*mut u8, *mut u8, u64) -> u8;
    sender_clone = fol_rt_sender_clone(*mut u8) -> *mut u8;
    sender_drop = fol_rt_sender_drop(*mut u8);
    sender_send = fol_rt_sender_send(*mut u8, *const u8, u64) -> u8;
    spawn_task = fol_rt_spawn_task(Visit, *mut u8, u8);
    thread_id = fol_rt_thread_id() -> i64;
    thread_yield = fol_rt_thread_yield() -> i64;
    yield_now = fol_rt_yield();
}

#[path = "native_runtime_common/imports.rs"]
mod imports;
use imports::IMPORTS;

/// Counts the heap blocks the concurrency routines hold, overwrites freed ones
/// and can refuse new ones on the calling thread. A lingering thread pauses after
/// creating another and before it sleeps.
const HEAP_PROBE: &str = "
extern void *__real___fol_rt_heap_alloc(unsigned long, unsigned long, unsigned long);
extern void __real___fol_rt_heap_free(void *);
static long live;
static __thread int refused;
void *__wrap___fol_rt_heap_alloc(unsigned long size, unsigned long align, unsigned long zero) {
    if (refused) return 0;
    __atomic_fetch_add(&live, 1, __ATOMIC_SEQ_CST);
    return __real___fol_rt_heap_alloc(size, align, zero);
}
void __wrap___fol_rt_heap_free(void *block) {
    unsigned long *header = (unsigned long *)block - 2;
    unsigned long size = (header[0] << 16 >> 16) - header[1];
    for (unsigned long at = 0; at < size / 8 && at < 64; at++) header[at + 2] = 0xdddddddddddddddd;
    __atomic_fetch_sub(&live, 1, __ATOMIC_SEQ_CST);
    __real___fol_rt_heap_free(block);
}
extern int __real_pthread_create(void *, void *, void *(*)(void *), void *);
extern int usleep(unsigned);
static __thread int lingers;
int __wrap_pthread_create(void *thread, void *attr, void *(*body)(void *), void *argument) {
    int error = __real_pthread_create(thread, attr, body, argument);
    if (lingers) usleep(2000);
    return error;
}
extern void __real___fol_rt_futex_wait(void *, unsigned);
static long pauses;
void __wrap___fol_rt_futex_wait(void *word, unsigned expected) {
    if (lingers) {
        __atomic_fetch_add(&pauses, 1, __ATOMIC_SEQ_CST);
        usleep(20000);
    }
    __real___fol_rt_futex_wait(word, expected);
}
long probe_pauses(void) { return __atomic_load_n(&pauses, __ATOMIC_SEQ_CST); }
void probe_linger(int state) { lingers = state; }
long probe_live(void) { return __atomic_load_n(&live, __ATOMIC_SEQ_CST); }
void probe_refuse(int state) { refused = state; }
";

fn exported(lib: *mut c_void, name: &str) -> *mut c_void {
    let name_c = CString::new(name).unwrap();
    let found = unsafe { dlsym(lib, name_c.as_ptr()) };
    assert!(!found.is_null(), "{name} is missing from the shared object");
    found
}

/// The address of a runtime routine, read through its shim getter.
fn symbol(lib: *mut c_void, name: &str) -> *mut c_void {
    let getter = exported(lib, &format!("get_{name}"));
    let getter =
        unsafe { std::mem::transmute::<*mut c_void, extern "C" fn() -> *mut c_void>(getter) };
    getter()
}

fn run(command: &mut Command) -> Output {
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("{command:?}: {error}"));
    assert!(
        output.status.success(),
        "{command:?} failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// Builds the archive with folc and links it into a shared object.
fn library() -> &'static Path {
    static BUILT: OnceLock<(fol_testkit::TempFixture, PathBuf)> = OnceLock::new();
    let (_, path) = BUILT.get_or_init(|| {
        let fixture = fol_testkit::TempFixture::new("fol_native_sync");
        let package = fixture.path().join("rt");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/execution/fol-runtime-fol");
        fol_testkit::copy_tree(&source, &package);
        run(Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build"])
            .current_dir(&package)
            .env("NO_COLOR", "1")
            .env("FOL_BACKEND", "direct")
            .env("FOL_CACHE_DIR", fixture.path().join("cache")));
        let archive = package.join(".fol/install/lib/libfol_runtime_fol.a");
        let undefined = run(Command::new("nm").arg("-u").arg(&archive));
        for line in String::from_utf8_lossy(&undefined.stdout).lines() {
            if let Some(name) = line.trim().strip_prefix("U ") {
                assert!(
                    name.contains("fol_") || IMPORTS.contains(&name),
                    "the archive depends on the foreign symbol {name}"
                );
            }
        }
        let shim = fixture.path().join("shim.c");
        let mut code = String::from(HEAP_PROBE);
        for name in Api::SYMBOLS {
            code.push_str(&format!(
                "extern void {name}(void); void *get_{name}(void) {{ return {name}; }}\n"
            ));
        }
        std::fs::write(&shim, code).unwrap();
        let shared = fixture.path().join("libpure.so");
        run(Command::new("cc")
            .args(["-shared", "-fPIC", "-O1", "-o"])
            .arg(&shared)
            .arg(&shim)
            .arg("-Wl,--wrap=__fol_rt_heap_alloc,--wrap=__fol_rt_heap_free")
            .arg("-Wl,--wrap=pthread_create,--wrap=__fol_rt_futex_wait")
            .arg("-Wl,--whole-archive")
            .arg(&archive)
            .args(["-Wl,--no-whole-archive", "-Wl,-Bsymbolic", "-Wl,-z,defs"])
            .arg("-lpthread"));
        (fixture, shared)
    });
    path
}

fn open(path: &Path) -> *mut c_void {
    let path_c = CString::new(path.as_os_str().as_bytes()).unwrap();
    let lib = unsafe { dlopen(path_c.as_ptr(), 2) };
    if lib.is_null() {
        let error = unsafe { std::ffi::CStr::from_ptr(dlerror()) };
        panic!("dlopen: {}", error.to_string_lossy());
    }
    lib
}

/// The pure shared object, prebuilt by the parent in a child process.
fn pure_library() -> *mut c_void {
    static LIB: OnceLock<usize> = OnceLock::new();
    *LIB.get_or_init(|| match std::env::var_os("FOL_SYNC_LIB") {
        Some(path) => open(Path::new(&path)) as usize,
        None => open(library()) as usize,
    }) as *mut c_void
}

/// The Rust runtime at index 0 and the pure one at index 1.
fn sides() -> &'static [Api; 2] {
    static SIDES: OnceLock<[Api; 2]> = OnceLock::new();
    SIDES.get_or_init(|| [Api::rust(), Api::pure(pure_library())])
}

/// Runs an operation on both runtimes, requires equal results and returns them.
fn both<T: PartialEq + Debug>(mut operation: impl FnMut(&'static Api, usize) -> T) -> T {
    let [rust, pure] = sides();
    let expected = operation(rust, 0);
    let actual = operation(pure, 1);
    assert_eq!(expected, actual, "left is Rust, right is pure FOL");
    actual
}

fn read_probe(name: &str) -> i64 {
    let probe = exported(pure_library(), name);
    let probe = unsafe { std::mem::transmute::<*mut c_void, extern "C" fn() -> i64>(probe) };
    probe()
}

fn live_blocks() -> i64 {
    read_probe("probe_live")
}

/// Switches a probe of the shared object for the calling thread.
fn set_probe(name: &str, state: bool) {
    let probe = exported(pure_library(), name);
    let probe = unsafe { std::mem::transmute::<*mut c_void, extern "C" fn(i32)>(probe) };
    probe(i32::from(state));
}

const LIMIT: Duration = Duration::from_secs(120);

/// How long threads keep running in lockstep on a busy machine.
const LOCKSTEP: Duration = Duration::from_secs(5);

/// Runs work on its own thread and fails once it exceeds the time limit.
fn watched<T: Send + 'static>(label: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, wait) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _ = done.send(work());
    });
    match wait.recv_timeout(LIMIT) {
        Ok(value) => {
            worker.join().unwrap();
            value
        }
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("{label} is stuck"),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(worker.join().unwrap_err())
        }
    }
}

/// Runs a watched test body against each runtime.
fn on_each(label: &str, body: fn(&'static Api, usize)) {
    for (side, name) in ["Rust", "pure FOL"].into_iter().enumerate() {
        watched(&format!("{label} on {name}"), move || {
            body(&sides()[side], side)
        });
    }
}

/// An opaque runtime handle shared between threads.
#[derive(Clone, Copy)]
struct Handle(*mut u8);

unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    fn get(self) -> *mut u8 {
        self.0
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

/// Spins a short random time to vary which side of a race comes first.
fn jitter(rng: &mut Rng) {
    for _ in 0..rng.below(400) {
        std::hint::spin_loop();
    }
}

/// Polls until a condition holds, giving the processor away when that is slow.
fn until(mut holds: impl FnMut() -> bool) {
    let mut polls = 0_u32;
    while !holds() {
        polls += 1;
        if polls < 2000 {
            std::hint::spin_loop();
        } else {
            std::thread::yield_now();
        }
    }
}

const CELL: usize = 6000;

#[repr(C, align(256))]
struct Slot([u8; CELL]);

impl Slot {
    fn new() -> Box<Self> {
        Box::new(Self([0xa5; CELL]))
    }

    /// A value whose first bytes encode number little-endian.
    fn of(number: u64, size: usize) -> Box<Self> {
        let mut slot = Self::new();
        for (index, byte) in slot.0[..size].iter_mut().enumerate() {
            *byte = match number.to_le_bytes().get(index) {
                Some(byte) => *byte,
                None => (number as usize + index) as u8,
            };
        }
        slot
    }

    fn ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    fn mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    fn head(&self, size: u64) -> Vec<u8> {
        self.0[..size as usize + 8].to_vec()
    }
}

/// Element layouts; the drop callback sees the normalized alignment.
const SHAPES: [(u64, u64); 13] = [
    (8, 8),
    (1, 1),
    (3, 1),
    (16, 8),
    (24, 8),
    (40, 3),
    (64, 64),
    (129, 1),
    (200, 16),
    (300, 256),
    (5000, 8),
    (0, 1),
    (0, 64),
];

thread_local! {
    static SHAPE: Cell<(usize, usize)> = const { Cell::new((0, 1)) };
    static DROPPED: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}

/// Records the bytes of a dropped element on the calling thread.
extern "C" fn record_drop(value: *mut u8) {
    let (size, align) = SHAPE.get();
    assert_eq!(value as usize % align, 0, "misaligned element");
    let bytes = unsafe { std::slice::from_raw_parts(value, size) }.to_vec();
    DROPPED.with_borrow_mut(|dropped| dropped.push(bytes));
}

fn drops() -> Vec<Vec<u8>> {
    DROPPED.take()
}

/// Calls a routine that may fault, returning None when it did.
fn contained<T>(api: &Api, mut call: impl FnMut() -> T) -> Option<T> {
    struct Context<'a, T>(&'a mut dyn FnMut() -> T, Option<T>);
    extern "C" fn enter<T>(context: *mut u8) {
        let context = unsafe { &mut *context.cast::<Context<T>>() };
        context.1 = Some((context.0)());
    }
    let mut context = Context(&mut call, None);
    let pointer: *mut Context<T> = &mut context;
    let finished = (api.logic_attempt)(enter::<T>, pointer.cast());
    assert_eq!(finished == 1, context.1.is_some());
    context.1
}

fn send_number(api: &Api, tx: Handle, number: u64) -> u8 {
    let source: *const u64 = &number;
    (api.sender_send)(tx.get(), source.cast(), 8)
}

fn chan_number(api: &Api, ch: Handle, number: u64) -> u8 {
    let source: *const u64 = &number;
    (api.chan_send)(ch.get(), source.cast(), 8)
}

/// Receives a number through one of the four receiving routines.
fn recv_number(receive: extern "C" fn(*mut u8, *mut u8, u64) -> u8, from: Handle) -> Option<u64> {
    let mut number = 0_u64;
    let out: *mut u64 = &mut number;
    (receive(from.get(), out.cast(), 8) == 1).then_some(number)
}

/// The handles of one channel in one runtime.
#[derive(Default)]
struct Ends {
    channel: Option<Handle>,
    senders: Vec<Handle>,
    receiver: Option<Handle>,
}

#[test]
fn channels_match_on_random_operations() {
    watched("comparing channels", compare_channels);
}

fn compare_channels() {
    for (shape, (size, align)) in SHAPES.into_iter().enumerate() {
        SHAPE.set((size as usize, align.next_power_of_two() as usize));
        for round in 0..60 {
            let mut rng = Rng(shape as u64 * 1000 + round);
            let drop_fn = (round % 4 != 0).then_some(record_drop as Visit);
            let mut ends = [Ends::default(), Ends::default()];
            both(|api, side| {
                ends[side].channel = Some(Handle((api.chan_new)(size, align, drop_fn)));
            });
            // Whether the channel still holds its sender and receiver.
            let (mut own_sender, mut own_receiver) = (true, true);
            let mut queued = 0_u64;
            for step in 0..400 {
                let number = rng.next();
                let value = Slot::of(number, size as usize);
                let pick = rng.next() as usize;
                let discard = rng.below(8) == 0;
                let sending = step % 200 < 100;
                let action = rng.below(if sending { 24 } else { 40 });
                let others = ends[0].senders.len();
                let open = ends[0].channel.is_some();
                let moved = ends[0].receiver.is_some();
                let drained = queued == 0;
                let outcome = both(|api, side| {
                    let ends = &mut ends[side];
                    let mut out = Slot::new();
                    let target = if discard { null_mut() } else { out.mut_ptr() };
                    let channel = ends.channel.map_or(null_mut(), Handle::get);
                    let receiver = ends.receiver.map_or(null_mut(), Handle::get);
                    let mut result = 99;
                    match action {
                        0..=9 => result = (api.chan_send)(channel, value.ptr(), size),
                        10..=17 if others > 0 => {
                            let sender = ends.senders[pick % others];
                            result = (api.sender_send)(sender.get(), value.ptr(), size);
                        }
                        18 if others < 5 && open => {
                            let sender = contained(api, || (api.chan_acquire_sender)(channel));
                            result = u8::from(sender.is_some());
                            ends.senders.extend(sender.map(Handle));
                        }
                        19 if others > 0 && others < 5 => {
                            let sender = ends.senders[pick % others];
                            ends.senders.push(Handle((api.sender_clone)(sender.get())));
                        }
                        20 if others > 0 => {
                            let sender = ends.senders.swap_remove(pick % others);
                            (api.sender_drop)(sender.get());
                        }
                        21 => result = (api.chan_is_closed)(channel),
                        22 => result = (api.receiver_is_closed)(receiver),
                        23 | 24 if round % 3 == 0 && open => {
                            let taken = contained(api, || (api.chan_acquire_receiver)(channel));
                            result = u8::from(taken.is_some());
                            if let Some(taken) = taken {
                                ends.receiver = Some(Handle(taken));
                            }
                        }
                        25..=28 if round % 3 != 1 => {
                            result = (api.chan_try_recv)(channel, target, size);
                        }
                        29..=32 if !drained || others == 0 || !own_receiver => {
                            result = (api.chan_recv)(channel, target, size);
                        }
                        33..=35 => result = (api.receiver_try_recv)(receiver, target, size),
                        36..=38 if !drained || (others == 0 && !own_sender) => {
                            result = (api.receiver_recv)(receiver, target, size);
                        }
                        39 if step > 300 && pick % 8 == 0 => {
                            (api.receiver_drop)(receiver);
                            ends.receiver = None;
                        }
                        _ => {}
                    }
                    (result, out.head(size), drops())
                });
                // Follow the outcome to know which receives cannot block.
                let result = outcome.0;
                match action {
                    0..=17 if result == 0 => queued += 1,
                    23 | 24 if result == 1 => own_receiver = false,
                    25..=38 if result == 1 => queued -= 1,
                    39 if moved && ends[0].receiver.is_none() => queued = 0,
                    _ => {}
                }
                if matches!(action, 25..=32) && result != 99 && open {
                    own_sender = false;
                }
                if step == 350 && round % 5 == 0 {
                    both(|api, side| {
                        let channel = ends[side].channel.take();
                        (api.chan_drop)(channel.map_or(null_mut(), Handle::get));
                        drops()
                    });
                    own_sender = false;
                    if own_receiver {
                        queued = 0;
                    }
                }
            }
            both(|api, side| {
                let ends = &mut ends[side];
                if let Some(channel) = ends.channel {
                    (api.chan_drop)(channel.get());
                }
                let first = drops();
                if round % 2 == 0 && round % 5 != 0 {
                    if let Some(receiver) = ends.receiver.take() {
                        (api.receiver_drop)(receiver.get());
                    }
                }
                // A moved receiver sees the end only after the last sender.
                let mut states = Vec::new();
                let receiver = ends.receiver.map_or(null_mut(), Handle::get);
                loop {
                    let received = (api.receiver_try_recv)(receiver, null_mut(), size);
                    states.push((received, (api.receiver_is_closed)(receiver)));
                    if received == 0 {
                        match ends.senders.pop() {
                            Some(sender) => (api.sender_drop)(sender.get()),
                            None => break,
                        }
                    }
                }
                (api.receiver_drop)(receiver);
                (first, states, drops())
            });
        }
    }
}

#[test]
fn null_handles_match() {
    both(|api, _| {
        let none = null_mut::<u8>();
        let mut out = Slot::new();
        let target = out.mut_ptr();
        (api.chan_drop)(none);
        (api.sender_drop)(none);
        (api.receiver_drop)(none);
        (api.mutex_drop)(none);
        (api.mutex_unlock)(none);
        (api.eventual_drop)(none);
        let states = [
            (api.chan_send)(none, target, 8),
            (api.sender_send)(none, target, 8),
            (api.chan_recv)(none, target, 8),
            (api.chan_try_recv)(none, target, 8),
            (api.receiver_recv)(none, target, 8),
            (api.receiver_try_recv)(none, target, 8),
            (api.chan_is_closed)(none),
            (api.receiver_is_closed)(none),
        ];
        (
            states,
            (api.sender_clone)(none).is_null(),
            (api.mutex_clone)(none).is_null(),
            out.head(64),
        )
    });
}

/// Runs work on another thread and requires it to stay blocked until released.
fn stays_blocked(work: impl FnOnce() + Send + 'static, release: impl FnOnce()) {
    let returned = Arc::new(AtomicBool::new(false));
    let flag = returned.clone();
    let worker = std::thread::spawn(move || {
        work();
        flag.store(true, SeqCst);
    });
    std::thread::sleep(Duration::from_millis(60));
    assert!(!returned.load(SeqCst), "the call did not block");
    release();
    worker.join().unwrap();
}

#[test]
fn receivers_sleep_until_a_value_or_the_end() {
    on_each("a sleeping receiver", |api, _| {
        // A value wakes the channel's own receiver.
        let channel = Handle((api.chan_new)(8, 8, None));
        let sender = Handle((api.chan_acquire_sender)(channel.get()));
        stays_blocked(
            move || assert_eq!(recv_number(api.chan_recv, channel), Some(7)),
            || assert_eq!(send_number(api, sender, 7), 0),
        );
        assert_eq!((api.chan_is_closed)(channel.get()), 0);
        // The last sender leaving wakes it too.
        stays_blocked(
            move || assert_eq!(recv_number(api.chan_recv, channel), None),
            || (api.sender_drop)(sender.get()),
        );
        assert_eq!((api.chan_is_closed)(channel.get()), 1);
        (api.chan_drop)(channel.get());

        // The channel's own sender keeps a moved receiver waiting until the
        // channel receives or is dropped.
        for drop_channel in [false, true] {
            let channel = Handle((api.chan_new)(8, 8, None));
            let receiver = Handle((api.chan_acquire_receiver)(channel.get()));
            stays_blocked(
                move || assert_eq!(recv_number(api.receiver_recv, receiver), None),
                || {
                    if !drop_channel {
                        assert_eq!(recv_number(api.chan_try_recv, channel), None);
                        assert_eq!((api.chan_is_closed)(channel.get()), 1);
                    }
                    if drop_channel {
                        (api.chan_drop)(channel.get());
                    }
                },
            );
            assert_eq!((api.receiver_is_closed)(receiver.get()), 1);
            if !drop_channel {
                (api.chan_drop)(channel.get());
            }
            (api.receiver_drop)(receiver.get());
        }
    });
}

#[test]
fn a_receiving_channel_keeps_its_receiver_locked() {
    on_each("a second receive", |api, _| {
        let receives: [fn(&'static Api, Handle); 2] = [
            |api, channel| assert_eq!(recv_number(api.chan_try_recv, channel), None),
            |api, channel| {
                let receiver = Handle((api.chan_acquire_receiver)(channel.get()));
                assert_eq!(recv_number(api.receiver_recv, receiver), Some(2));
                (api.receiver_drop)(receiver.get());
            },
        ];
        for (second, values) in receives.into_iter().zip([1, 2]) {
            let channel = Handle((api.chan_new)(8, 8, None));
            let sender = Handle((api.chan_acquire_sender)(channel.get()));
            let first = std::thread::spawn(move || {
                assert_eq!(recv_number(api.chan_recv, channel), Some(1))
            });
            std::thread::sleep(Duration::from_millis(300));
            stays_blocked(
                move || second(api, channel),
                || {
                    for number in 1..=values {
                        assert_eq!(send_number(api, sender, number), 0);
                    }
                },
            );
            first.join().unwrap();
            (api.sender_drop)(sender.get());
            (api.chan_drop)(channel.get());
        }
    });
}

#[test]
fn values_bounce_between_two_threads() {
    on_each("ping-pong", |api, _| {
        let [ping, pong] = [(); 2].map(|()| Handle((api.chan_new)(8, 8, None)));
        let [to_echo, to_main] =
            [ping, pong].map(|channel| Handle((api.chan_acquire_sender)(channel.get())));
        let echo = std::thread::spawn(move || {
            while let Some(number) = recv_number(api.chan_recv, ping) {
                assert_eq!(send_number(api, to_main, number + 1), 0);
            }
            (api.sender_drop)(to_main.get());
        });
        for number in 0..20_000 {
            assert_eq!(send_number(api, to_echo, number), 0);
            assert_eq!(recv_number(api.chan_recv, pong), Some(number + 1));
        }
        (api.sender_drop)(to_echo.get());
        assert_eq!(recv_number(api.chan_recv, pong), None);
        echo.join().unwrap();
        (api.chan_drop)(ping.get());
        (api.chan_drop)(pong.get());
    });
}

#[test]
fn a_wake_up_reaches_a_thread_about_to_sleep() {
    let _turn = task_turn();
    watched("falling asleep", || {
        let api = &sides()[1];
        let meet = |wait: Box<dyn FnOnce() + Send>, wake: &dyn Fn()| {
            let before = read_probe("probe_pauses");
            let sleeper = std::thread::spawn(move || {
                set_probe("probe_linger", true);
                wait();
            });
            until(|| read_probe("probe_pauses") > before);
            wake();
            sleeper.join().unwrap();
        };
        for _ in 0..10 {
            let channel = Handle((api.chan_new)(8, 8, None));
            let sender = Handle((api.chan_acquire_sender)(channel.get()));
            meet(
                Box::new(move || assert_eq!(recv_number(api.chan_recv, channel), Some(4))),
                &|| assert_eq!(send_number(api, sender, 4), 0),
            );
            meet(
                Box::new(move || assert_eq!(recv_number(api.chan_recv, channel), None)),
                &|| (api.sender_drop)(sender.get()),
            );
            (api.chan_drop)(channel.get());

            let go = Arc::new(AtomicBool::new(false));
            let gate = go.clone();
            let made = eventual(api, (8, 8), None, move |_| wait_for(&gate));
            meet(
                Box::new(move || (api.eventual_await)(made.get(), null_mut(), 8)),
                &|| {
                    go.store(true, SeqCst);
                    (api.join_all_tasks)();
                },
            );
        }
    });
}

#[test]
fn every_single_value_wakes_the_receiver() {
    on_each("a lone value", |api, _| {
        let channel = Handle((api.chan_new)(8, 8, None));
        let sender = Handle((api.chan_acquire_sender)(channel.get()));
        let received = Arc::new(AtomicU64::new(0));
        let count = received.clone();
        let consumer = std::thread::spawn(move || {
            while recv_number(api.chan_recv, channel).is_some() {
                count.fetch_add(1, SeqCst);
            }
        });
        // Each value follows the previous receipt closely, so it often meets
        // the receiver on its way to sleep, and no later value rescues it.
        let mut rng = Rng(8);
        let start = Instant::now();
        for number in 0..150_000 {
            until(|| received.load(SeqCst) == number);
            if start.elapsed() > LOCKSTEP {
                break;
            }
            for _ in 0..rng.below(60) {
                std::hint::spin_loop();
            }
            assert_eq!(send_number(api, sender, number), 0);
        }
        (api.sender_drop)(sender.get());
        consumer.join().unwrap();
        (api.chan_drop)(channel.get());
    });
}

#[test]
fn the_last_sender_always_wakes_the_receiver() {
    on_each("closing", |api, side| {
        let mut rng = Rng(side as u64);
        for round in 0..3000 {
            let channel = Handle((api.chan_new)(8, 8, None));
            let senders = 1 + round % 3;
            let mut threads = Vec::new();
            for index in 0..senders {
                let sender = Handle((api.chan_acquire_sender)(channel.get()));
                let mut rng = Rng(round * 7 + index);
                threads.push(std::thread::spawn(move || {
                    jitter(&mut rng);
                    if index == 1 {
                        assert_eq!(send_number(api, sender, 5), 0);
                    }
                    jitter(&mut rng);
                    (api.sender_drop)(sender.get());
                }));
            }
            jitter(&mut rng);
            if round % 2 == 0 {
                let receiver = Handle((api.chan_acquire_receiver)(channel.get()));
                (api.chan_drop)(channel.get());
                if senders > 1 {
                    assert_eq!(recv_number(api.receiver_recv, receiver), Some(5));
                }
                assert_eq!(recv_number(api.receiver_recv, receiver), None);
                (api.receiver_drop)(receiver.get());
            } else {
                if senders > 1 {
                    assert_eq!(recv_number(api.chan_recv, channel), Some(5));
                }
                assert_eq!(recv_number(api.chan_recv, channel), None);
                (api.chan_drop)(channel.get());
            }
            for thread in threads {
                thread.join().unwrap();
            }
        }
    });
}

#[test]
fn many_producers_and_consumers_lose_nothing() {
    const PRODUCERS: u64 = 8;
    const EACH: u64 = 6000;
    on_each("many producers and consumers", |api, _| {
        for round in 0..12 {
            let channel = Handle((api.chan_new)(8, 8, None));
            // Consumers wait on the channel itself or directly on the receiver.
            let moved =
                (round % 2 == 0).then(|| Handle((api.chan_acquire_receiver)(channel.get())));
            let threads: Vec<_> = (0..PRODUCERS)
                .map(|producer| {
                    let sender = Handle((api.chan_acquire_sender)(channel.get()));
                    std::thread::spawn(move || {
                        let mut rng = Rng(producer);
                        let extra = Handle((api.sender_clone)(sender.get()));
                        for index in 0..EACH {
                            let through = [sender, extra][index as usize % 2];
                            let number = producer << 32 | index;
                            assert_eq!(send_number(api, through, number), 0);
                            if rng.below(64) == 0 {
                                jitter(&mut rng);
                            }
                        }
                        (api.sender_drop)(extra.get());
                        (api.sender_drop)(sender.get());
                    })
                })
                .collect();
            let consumers = if moved.is_some() { 1 } else { 5 };
            if moved.is_some() {
                assert_eq!(recv_number(api.chan_try_recv, channel), None);
            }
            let consumers: Vec<_> = (0..consumers)
                .map(|_| {
                    std::thread::spawn(move || {
                        let mut seen: [Vec<u64>; PRODUCERS as usize] = Default::default();
                        let next = || match moved {
                            Some(receiver) => recv_number(api.receiver_recv, receiver),
                            None => recv_number(api.chan_recv, channel),
                        };
                        while let Some(number) = next() {
                            seen[(number >> 32) as usize].push(number & 0xffff_ffff);
                        }
                        seen
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap();
            }
            let mut all: [Vec<u64>; PRODUCERS as usize] = Default::default();
            for consumer in consumers {
                for (producer, numbers) in consumer.join().unwrap().into_iter().enumerate() {
                    assert!(numbers.is_sorted(), "producer {producer} was reordered");
                    all[producer].extend(numbers);
                }
            }
            for mut numbers in all {
                numbers.sort_unstable();
                assert!(numbers.into_iter().eq(0..EACH));
            }
            if let Some(receiver) = moved {
                (api.receiver_drop)(receiver.get());
            }
            (api.chan_drop)(channel.get());
        }
    });
}

#[test]
fn concurrent_clones_keep_the_sender_count() {
    on_each("cloning senders", |api, _| {
        for _ in 0..20 {
            let channel = Handle((api.chan_new)(8, 8, None));
            let last = Handle((api.chan_acquire_sender)(channel.get()));
            let threads: Vec<_> = (0..6)
                .map(|_| {
                    let own = Handle((api.sender_clone)(last.get()));
                    std::thread::spawn(move || {
                        for _ in 0..4000 {
                            // Every clone starts from the one shared sender.
                            (api.sender_drop)((api.sender_clone)(last.get()));
                        }
                        (api.sender_drop)(own.get());
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap();
            }
            assert_eq!(recv_number(api.chan_try_recv, channel), None);
            assert_eq!((api.chan_is_closed)(channel.get()), 0);
            (api.sender_drop)(last.get());
            assert_eq!(recv_number(api.chan_try_recv, channel), None);
            assert_eq!((api.chan_is_closed)(channel.get()), 1);
            (api.chan_drop)(channel.get());
        }
    });
}

#[test]
fn closing_races_drop_every_element_once() {
    static COUNT: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    static SUM: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    extern "C" fn tally<const SIDE: usize>(value: *mut u8) {
        COUNT[SIDE].fetch_add(1, SeqCst);
        SUM[SIDE].fetch_add(unsafe { value.cast::<u64>().read() }, SeqCst);
    }
    on_each("a closing race", |api, side| {
        let tally: Visit = [tally::<0>, tally::<1>][side];
        let mut rng = Rng(5);
        for round in 0..1500 {
            let (count, sum) = (COUNT[side].load(SeqCst), SUM[side].load(SeqCst));
            let channel = Handle((api.chan_new)(8, 8, Some(tally)));
            let start = Arc::new(Barrier::new(4));
            let producers: Vec<_> = (0..3)
                .map(|producer: u64| {
                    let sender = Handle((api.chan_acquire_sender)(channel.get()));
                    let start = start.clone();
                    std::thread::spawn(move || {
                        start.wait();
                        let (mut accepted, mut total) = (0, 0);
                        for index in 0..200 {
                            let number = producer * 1000 + index;
                            if send_number(api, sender, number) != 0 {
                                break;
                            }
                            accepted += 1;
                            total += number;
                        }
                        (api.sender_drop)(sender.get());
                        (accepted, total)
                    })
                })
                .collect();
            let receiver =
                (round % 2 == 0).then(|| Handle((api.chan_acquire_receiver)(channel.get())));
            start.wait();
            let (mut taken, mut total) = (0, 0);
            for _ in 0..rng.below(150) {
                let number = match receiver {
                    Some(receiver) => recv_number(api.receiver_try_recv, receiver),
                    None => recv_number(api.chan_try_recv, channel),
                };
                if let Some(number) = number {
                    taken += 1;
                    total += number;
                }
            }
            if let Some(receiver) = receiver {
                (api.receiver_drop)(receiver.get());
            }
            (api.chan_drop)(channel.get());
            let (mut accepted, mut sent) = (0, 0);
            for producer in producers {
                let (count, total) = producer.join().unwrap();
                accepted += count;
                sent += total;
            }
            assert_eq!(accepted, taken + COUNT[side].load(SeqCst) - count);
            assert_eq!(sent, total + SUM[side].load(SeqCst) - sum);
        }
    });
}

#[test]
fn mutexes_match_on_random_operations() {
    watched("comparing mutexes", compare_mutexes);
}

fn compare_mutexes() {
    for (shape, (size, align)) in SHAPES.into_iter().enumerate() {
        SHAPE.set((size as usize, align.next_power_of_two() as usize));
        for round in 0..20 {
            let mut rng = Rng(shape as u64 * 100 + round);
            let initial = Slot::of(rng.next(), size as usize);
            let initial = if round % 3 == 0 {
                null()
            } else {
                initial.ptr()
            };
            let drop_fn = (round % 4 != 0).then_some(record_drop as Visit);
            let mut handles = [Vec::new(), Vec::new()];
            both(|api, side| {
                handles[side].push(Handle((api.mutex_new)(size, align, initial, drop_fn)));
            });
            let mut locked = false;
            while !handles[0].is_empty() {
                let value = Slot::of(rng.next(), size as usize);
                let pick = rng.next() as usize % handles[0].len();
                let action = rng.below(12);
                both(|api, side| {
                    let handles = &mut handles[side];
                    let handle = handles[pick].get();
                    let mut content = Vec::new();
                    match action {
                        0..=2 if !locked => {
                            let place = (api.mutex_lock)(handle);
                            assert_eq!(place as usize % align.next_power_of_two() as usize, 0);
                            let bytes =
                                unsafe { std::slice::from_raw_parts_mut(place, size as usize) };
                            content = bytes.to_vec();
                            bytes.copy_from_slice(&value.0[..size as usize]);
                        }
                        3..=5 => (api.mutex_unlock)(handle),
                        6..=8 if !locked => (api.mutex_replace)(handle, value.ptr(), size),
                        9 if handles.len() < 6 => {
                            let clone = (api.mutex_clone)(handle);
                            assert_eq!(clone, handle);
                            handles.push(Handle(clone));
                        }
                        10 => (api.mutex_drop)(handles.swap_remove(pick).get()),
                        _ => {}
                    }
                    (content, drops())
                });
                locked = match action {
                    0..=2 => true,
                    3..=5 => false,
                    _ => locked,
                };
            }
        }
    }
}

#[test]
fn a_held_mutex_blocks_every_other_lock() {
    on_each("a held mutex", |api, _| {
        let mutex = Handle((api.mutex_new)(8, 8, null(), None));
        // Any thread may unlock, and locking twice waits for that.
        let relock = move || {
            (api.mutex_lock)(mutex.get());
            (api.mutex_lock)(mutex.get());
            (api.mutex_unlock)(mutex.get());
        };
        stays_blocked(relock, || (api.mutex_unlock)(mutex.get()));
        (api.mutex_lock)(mutex.get());
        let replace = move || {
            let number = 9_u64;
            let source: *const u64 = &number;
            (api.mutex_replace)(mutex.get(), source.cast(), 8);
        };
        stays_blocked(replace, || (api.mutex_unlock)(mutex.get()));
        let place = (api.mutex_lock)(mutex.get());
        assert_eq!(unsafe { place.cast::<u64>().read() }, 9);
        // Extra unlocks do not let two threads in at once later.
        for _ in 0..3 {
            (api.mutex_unlock)(mutex.get());
        }
        (api.mutex_lock)(mutex.get());
        let lock = move || {
            (api.mutex_lock)(mutex.get());
            (api.mutex_unlock)(mutex.get());
        };
        stays_blocked(lock, || (api.mutex_unlock)(mutex.get()));
        (api.mutex_drop)(mutex.get());
    });
}

#[test]
fn mutexes_exclude_under_contention() {
    static DROPS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    extern "C" fn count<const SIDE: usize>(_: *mut u8) {
        DROPS[SIDE].fetch_add(1, SeqCst);
    }
    on_each("a contended mutex", |api, side| {
        let count: Visit = [count::<0>, count::<1>][side];
        for _ in 0..40 {
            let zero = [0_u64; 2];
            let before = DROPS[side].load(SeqCst);
            let mutex = Handle((api.mutex_new)(16, 8, zero.as_ptr().cast(), Some(count)));
            let threads: Vec<_> = (0..8)
                .map(|thread| {
                    let own = Handle((api.mutex_clone)(mutex.get()));
                    std::thread::spawn(move || {
                        let mut rng = Rng(thread);
                        for step in 0..1500 {
                            let place = (api.mutex_lock)(own.get()).cast::<[u64; 2]>();
                            let pair = unsafe { place.read_volatile() };
                            assert_eq!(pair[0], pair[1], "a torn pair");
                            unsafe { place.write_volatile([pair[0] + 1, pair[1]]) };
                            if step % 256 == 0 {
                                std::thread::yield_now();
                            }
                            unsafe { place.write_volatile([pair[0] + 1, pair[1] + 1]) };
                            (api.mutex_unlock)(own.get());
                            if rng.below(32) == 0 {
                                jitter(&mut rng);
                            }
                        }
                        (api.mutex_drop)(own.get());
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap();
            }
            assert_eq!(DROPS[side].load(SeqCst), before);
            let place = (api.mutex_lock)(mutex.get()).cast::<[u64; 2]>();
            assert_eq!(unsafe { place.read() }, [12_000; 2]);
            (api.mutex_unlock)(mutex.get());
            // Every handle is dropped by a different thread at once.
            let start = Arc::new(Barrier::new(6));
            let threads: Vec<_> = (0..6)
                .map(|_| {
                    let own = Handle((api.mutex_clone)(mutex.get()));
                    let start = start.clone();
                    std::thread::spawn(move || {
                        start.wait();
                        (api.mutex_drop)(own.get());
                    })
                })
                .collect();
            (api.mutex_drop)(mutex.get());
            for thread in threads {
                thread.join().unwrap();
            }
            assert_eq!(DROPS[side].load(SeqCst), before + 1);
        }
    });
}

/// Serializes the tests that spawn tasks: a join takes the tasks of the whole
/// process.
fn task_turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|error| error.into_inner())
}

type Work = Box<dyn FnOnce() + Send>;
type Making = Box<dyn FnOnce(*mut u8) + Send>;

fn spawn(api: &Api, detached: bool, work: impl FnOnce() + Send + 'static) {
    extern "C" fn enter(work: *mut u8) {
        let work = unsafe { Box::from_raw(work.cast::<Work>()) };
        work();
    }
    let work: Work = Box::new(work);
    (api.spawn_task)(
        enter,
        Box::into_raw(Box::new(work)).cast(),
        u8::from(detached),
    );
}

fn eventual(
    api: &Api,
    layout: (u64, u64),
    drop_fn: Option<Visit>,
    work: impl FnOnce(*mut u8) + Send + 'static,
) -> Handle {
    extern "C" fn enter(work: *mut u8, out: *mut u8) {
        let work = unsafe { Box::from_raw(work.cast::<Making>()) };
        work(out);
    }
    let work: Making = Box::new(work);
    let work = Box::into_raw(Box::new(work)).cast();
    Handle((api.eventual_spawn)(
        enter, work, layout.0, layout.1, drop_fn,
    ))
}

fn wait_for(flag: &AtomicBool) {
    while !flag.load(SeqCst) {
        std::thread::sleep(Duration::from_micros(200));
    }
}

#[test]
fn joining_waits_for_nested_tasks() {
    let _turn = task_turn();
    on_each("joining tasks", |api, _| {
        for round in 0..15 {
            let finished = Arc::new(AtomicU64::new(0));
            for index in 0..100_u64 {
                let finished = finished.clone();
                spawn(api, false, move || {
                    jitter(&mut Rng(index));
                    let inner = finished.clone();
                    spawn(api, false, move || {
                        if index % 25 == round {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        inner.fetch_add(1, SeqCst);
                    });
                    finished.fetch_add(1, SeqCst);
                });
            }
            (api.join_all_tasks)();
            assert_eq!(finished.load(SeqCst), 200);
        }
        (api.join_all_tasks)();
    });
}

#[test]
fn a_task_is_listed_before_its_effects_can_show() {
    let _turn = task_turn();
    watched("listing tasks", || {
        let api = &sides()[1];
        // Tasks that end before their spawner looks are all reaped at once.
        set_probe("probe_linger", true);
        for _ in 0..70 {
            spawn(api, false, || {});
        }
        set_probe("probe_linger", false);
        let slow = move |tell: Option<mpsc::Sender<()>>| {
            let done = Arc::new(AtomicBool::new(false));
            let flag = done.clone();
            spawn(api, false, move || {
                tell.map(|tell| tell.send(()));
                std::thread::sleep(Duration::from_millis(30));
                flag.store(true, SeqCst);
            });
            done
        };
        let done = slow(None);
        (api.join_all_tasks)();
        assert!(done.load(SeqCst), "a task after a full reap was lost");
        // A task heard from is joined even when its spawner is still busy.
        let (tell, told) = mpsc::channel();
        let spawner = std::thread::spawn(move || {
            set_probe("probe_linger", true);
            slow(Some(tell))
        });
        told.recv().unwrap();
        (api.join_all_tasks)();
        assert!(spawner.join().unwrap().load(SeqCst), "a task was missed");
    });
}

#[test]
fn signals_do_not_end_a_wait() {
    extern "C" fn ignore(_: i32) {}
    unsafe {
        signal(10, ignore);
        siginterrupt(10, 1);
    }
    let _turn = task_turn();
    on_each("a signalled wait", |api, _| {
        let interrupted = |work: Box<dyn FnOnce() + Send>, release: &dyn Fn()| {
            let (tell, told) = mpsc::channel();
            let waiter = move || {
                tell.send(unsafe { pthread_self() }).unwrap();
                work();
            };
            let returned = Arc::new(AtomicBool::new(false));
            let flag = returned.clone();
            let worker = std::thread::spawn(move || {
                waiter();
                flag.store(true, SeqCst);
            });
            let thread = told.recv().unwrap();
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(1));
                assert!(!returned.load(SeqCst), "a signal ended the wait");
                unsafe { pthread_kill(thread, 10) };
            }
            release();
            worker.join().unwrap();
        };
        let channel = Handle((api.chan_new)(8, 8, None));
        let sender = Handle((api.chan_acquire_sender)(channel.get()));
        interrupted(
            Box::new(move || assert_eq!(recv_number(api.chan_recv, channel), Some(1))),
            &|| assert_eq!(send_number(api, sender, 1), 0),
        );
        (api.sender_drop)(sender.get());
        (api.chan_drop)(channel.get());

        let mutex = Handle((api.mutex_new)(8, 8, null(), None));
        (api.mutex_lock)(mutex.get());
        interrupted(
            Box::new(move || {
                (api.mutex_drop)({
                    (api.mutex_lock)(mutex.get());
                    mutex.get()
                })
            }),
            &|| (api.mutex_unlock)(mutex.get()),
        );

        let go = Arc::new(AtomicBool::new(false));
        let gate = go.clone();
        let made = eventual(api, (8, 8), None, move |out| {
            wait_for(&gate);
            unsafe { out.cast::<u64>().write(6) };
        });
        interrupted(
            Box::new(move || {
                let mut out = 0_u64;
                let target: *mut u64 = &mut out;
                (api.eventual_await)(made.get(), target.cast(), 8);
                assert_eq!(out, 6);
            }),
            &|| go.store(true, SeqCst),
        );
        (api.join_all_tasks)();
    });
}

#[test]
fn detached_tasks_are_not_joined() {
    let _turn = task_turn();
    on_each("a detached task", |api, _| {
        let (go, done) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let (gate, end) = (go.clone(), done.clone());
        spawn(api, true, move || {
            wait_for(&gate);
            end.store(true, SeqCst);
        });
        (api.join_all_tasks)();
        assert!(!done.load(SeqCst));
        go.store(true, SeqCst);
        wait_for(&done);
    });
}

#[test]
fn a_second_joiner_does_not_wait_for_the_first() {
    let _turn = task_turn();
    on_each("two joiners", |api, _| {
        let go = Arc::new(AtomicBool::new(false));
        let gate = go.clone();
        spawn(api, false, move || wait_for(&gate));
        let first = move || (api.join_all_tasks)();
        stays_blocked(first, || {
            std::thread::sleep(Duration::from_millis(300));
            (api.join_all_tasks)();
            go.store(true, SeqCst);
        });
    });
}

#[test]
fn joiners_race_with_reaping_spawners() {
    let _turn = task_turn();
    on_each("joining while spawning", |api, _| {
        for _ in 0..3 {
            let finished = Arc::new(AtomicU64::new(0));
            let spawning = Arc::new(AtomicU64::new(3));
            let spawners: Vec<_> = (0..3)
                .map(|_| {
                    let (finished, spawning) = (finished.clone(), spawning.clone());
                    std::thread::spawn(move || {
                        for _ in 0..1000 {
                            let finished = finished.clone();
                            spawn(api, false, move || {
                                finished.fetch_add(1, SeqCst);
                            });
                        }
                        spawning.fetch_sub(1, SeqCst);
                    })
                })
                .collect();
            while spawning.load(SeqCst) > 0 {
                (api.join_all_tasks)();
            }
            for spawner in spawners {
                spawner.join().unwrap();
            }
            (api.join_all_tasks)();
            assert_eq!(finished.load(SeqCst), 3000);
        }
    });
}

fn address_space() -> u64 {
    let pages = std::fs::read_to_string("/proc/self/statm").unwrap();
    pages.split(' ').next().unwrap().parse::<u64>().unwrap() * 4096
}

/// Counts the mapped regions that have the size of a thread's stack.
fn mapped_stacks() -> usize {
    let near = (2 << 20) - (64 << 10)..(2 << 20) + (64 << 10);
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    maps.lines()
        .filter(|line| line.contains(" rw-p "))
        .filter(|line| {
            let (start, rest) = line.split_once('-').unwrap();
            let end = rest.split(' ').next().unwrap();
            let address = |text| u64::from_str_radix(text, 16).unwrap();
            near.contains(&(address(end) - address(start)))
        })
        .count()
}

#[test]
fn finished_tasks_are_reaped_without_a_join() {
    let _turn = task_turn();
    on_each("reaping", |api, _| {
        for index in 0..3000 {
            let done = Arc::new(AtomicBool::new(false));
            let flag = done.clone();
            spawn(api, index % 2 == 0, move || flag.store(true, SeqCst));
            until(|| done.load(SeqCst));
        }
        // Half of the threads are neither joined nor detached here.
        let kept = mapped_stacks();
        assert!(kept < 500, "{kept} stacks were kept");
        (api.join_all_tasks)();
    });
}

fn stack_size() -> usize {
    let (mut attr, mut size) = ([0_u64; 8], 0);
    unsafe {
        assert_eq!(pthread_getattr_np(pthread_self(), attr.as_mut_ptr()), 0);
        assert_eq!(pthread_attr_getstacksize(attr.as_ptr(), &mut size), 0);
        pthread_attr_destroy(attr.as_mut_ptr());
    }
    size
}

#[test]
fn eventuals_deliver_or_drop_their_value() {
    let _turn = task_turn();
    watched("comparing eventuals", compare_eventuals);
}

fn compare_eventuals() {
    for (size, align) in SHAPES {
        let layout = (size, align);
        let aligned = align.next_power_of_two();
        SHAPE.set((size as usize, aligned as usize));
        for early in [false, true] {
            for discard in [false, true] {
                both(|api, _| {
                    let go = Arc::new(AtomicBool::new(early));
                    let gate = go.clone();
                    let made = eventual(api, layout, Some(record_drop), move |out| {
                        wait_for(&gate);
                        assert_eq!(out as u64 % aligned, 0);
                        let place = unsafe { std::slice::from_raw_parts_mut(out, size as usize) };
                        assert!(place.iter().all(|&byte| byte == 0));
                        place
                            .copy_from_slice(&Slot::of(size + 3, size as usize).0[..size as usize]);
                    });
                    if early {
                        (api.join_all_tasks)();
                    } else {
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(3));
                            go.store(true, SeqCst);
                        });
                    }
                    let mut out = Slot::new();
                    let target = if discard { null_mut() } else { out.mut_ptr() };
                    (api.eventual_await)(made.get(), target, size);
                    (api.join_all_tasks)();
                    (out.head(size), drops())
                });
            }
        }
        // Dropping the handle of a finished eventual drops the value here.
        both(|api, _| {
            let made = eventual(api, layout, Some(record_drop), move |out| {
                let value = Slot::of(size, size as usize);
                unsafe { out.copy_from_nonoverlapping(value.ptr(), size as usize) };
            });
            (api.join_all_tasks)();
            (api.eventual_drop)(made.get());
            drops()
        });
    }
}

#[test]
fn eventual_races_drop_each_value_once() {
    static DROPS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    extern "C" fn count<const SIDE: usize>(value: *mut u8) {
        DROPS[SIDE].fetch_add(unsafe { value.cast::<u64>().read() }, SeqCst);
    }
    let _turn = task_turn();
    on_each("eventual races", |api, side| {
        let count: Visit = [count::<0>, count::<1>][side];
        let mut rng = Rng(3);
        let mut expected = 0;
        for index in 1..2000_u64 {
            let delay = rng.next();
            let made = eventual(api, (8, 8), Some(count), move |out| {
                jitter(&mut Rng(delay));
                unsafe { out.cast::<u64>().write(index) };
            });
            // Thread start-up is slow, so wait about as long half of the time.
            if rng.below(2) == 0 {
                std::thread::sleep(Duration::from_micros(rng.below(60)));
            }
            if rng.below(2) == 0 {
                let mut out = 0_u64;
                let target: *mut u64 = &mut out;
                (api.eventual_await)(made.get(), target.cast(), 8);
                assert_eq!(out, index);
            } else {
                (api.eventual_drop)(made.get());
                expected += index;
            }
        }
        (api.join_all_tasks)();
        assert_eq!(DROPS[side].load(SeqCst), expected);
    });
}

#[test]
fn thread_identities_match() {
    let identities = both(|api, _| {
        let mut identities = Vec::new();
        for _ in 0..6 {
            let thread = std::thread::spawn(move || [(); 3].map(|()| (api.thread_id)()));
            identities.push(thread.join().unwrap());
        }
        assert_eq!((api.thread_yield)(), 0);
        (api.yield_now)();
        identities
    });
    assert_eq!(identities, [1, 2, 3, 4, 5, 6].map(|id| [id; 3]));
}

#[test]
fn contained_faults_leave_the_state_usable() {
    let _turn = task_turn();
    on_each("contained faults", |api, side| {
        let channel = Handle((api.chan_new)(8, 8, None));
        assert!(contained(api, || (api.chan_send)(channel.get(), null(), 8)).is_none());
        assert!(contained(api, || (api.chan_send)(channel.get(), null(), 4)).is_none());
        assert_eq!(chan_number(api, channel, 1), 0);
        assert_eq!(chan_number(api, channel, 2), 0);
        // A mistyped try-receive loses the element it took.
        let mut out = 7_u32;
        let target: *mut u32 = &mut out;
        let short = || (api.chan_try_recv)(channel.get(), target.cast(), 4);
        assert!(contained(api, short).is_none());
        assert_eq!(out, 7);
        assert_eq!(recv_number(api.chan_recv, channel), Some(2));
        assert_eq!(chan_number(api, channel, 3), 1);
        (api.chan_drop)(channel.get());

        let mutex = Handle((api.mutex_new)(8, 8, null(), None));
        assert!(contained(api, || (api.mutex_replace)(mutex.get(), null(), 8)).is_none());
        (api.mutex_lock)(mutex.get());
        (api.mutex_unlock)(mutex.get());

        if side == 1 {
            // Exhausted memory faults with every lock released.
            let channel = Handle((api.chan_new)(8, 8, None));
            let exhausted = |call: &mut dyn FnMut()| {
                set_probe("probe_refuse", true);
                let outcome = contained(api, call);
                set_probe("probe_refuse", false);
                assert!(outcome.is_none());
            };
            exhausted(&mut || _ = chan_number(api, channel, 1));
            exhausted(&mut || _ = (api.chan_new)(8, 8, None));
            exhausted(&mut || _ = (api.mutex_new)(8, 8, null(), None));
            exhausted(&mut || (api.spawn_task)(noop, null_mut(), 0));
            assert_eq!(chan_number(api, channel, 4), 0);
            assert_eq!(recv_number(api.chan_recv, channel), Some(4));
            (api.chan_drop)(channel.get());
            (api.join_all_tasks)();
        }
        (api.mutex_drop)(mutex.get());
    });
}

extern "C" fn noop(_: *mut u8) {}

/// Leaves no room in the address space for another thread stack.
fn forbid_stacks() -> [u64; 2] {
    let mut old = [0; 2];
    unsafe { getrlimit(9, &mut old) };
    let limit = [address_space() + (1 << 20), old[1]];
    assert_eq!(unsafe { setrlimit(9, &limit) }, 0);
    old
}

fn sized(api: &Api) -> Handle {
    Handle((api.chan_new)(8, 8, None))
}

fn say(api: &Api, text: &str) -> ! {
    (api.panic_msg)(text.as_ptr(), text.len() as u64)
}

type Case = (&'static str, fn(&'static Api));

/// Calls that end the process, each run in a child on both runtimes.
const FAULTS: &[Case] = &[
    ("chan_new_size", |api| {
        (api.chan_new)(u64::MAX, 8, None);
    }),
    ("chan_new_align", |api| {
        (api.chan_new)(8, u64::MAX, None);
    }),
    ("chan_new_layout", |api| {
        (api.chan_new)(u64::MAX / 2, 4096, None);
    }),
    ("chan_send_null", |api| {
        (api.chan_send)(sized(api).get(), null(), 8);
    }),
    ("chan_send_size", |api| {
        (api.chan_send)(sized(api).get(), null(), 4);
    }),
    ("chan_send_wide", |api| {
        (api.chan_send)((api.chan_new)(1 << 32, 8, None), null(), 1 << 32);
    }),
    ("chan_send_aligned", |api| {
        (api.chan_send)((api.chan_new)(0, 1 << 32, None), null(), 0);
    }),
    ("sender_send_null", |api| {
        (api.sender_send)((api.chan_acquire_sender)(sized(api).get()), null(), 8);
    }),
    ("sender_send_size", |api| {
        (api.sender_send)((api.chan_acquire_sender)(sized(api).get()), null(), 9);
    }),
    ("chan_recv_size", |api| {
        (api.chan_recv)(sized(api).get(), null_mut(), 0);
    }),
    ("chan_try_recv_size", |api| {
        (api.chan_try_recv)(sized(api).get(), null_mut(), 0);
    }),
    ("receiver_recv_size", |api| {
        (api.receiver_recv)((api.chan_acquire_receiver)(sized(api).get()), null_mut(), 1);
    }),
    ("receiver_try_recv_size", |api| {
        (api.receiver_try_recv)((api.chan_acquire_receiver)(sized(api).get()), null_mut(), 1);
    }),
    ("acquire_sender_null", |api| {
        (api.chan_acquire_sender)(null_mut());
    }),
    ("acquire_sender_late", |api| {
        let channel = sized(api);
        assert_eq!(recv_number(api.chan_try_recv, channel), None);
        (api.chan_acquire_sender)(channel.get());
    }),
    ("acquire_receiver_null", |api| {
        (api.chan_acquire_receiver)(null_mut());
    }),
    ("acquire_receiver_twice", |api| {
        let channel = sized(api);
        (api.chan_acquire_receiver)(channel.get());
        (api.chan_acquire_receiver)(channel.get());
    }),
    ("mutex_new_size", |api| {
        (api.mutex_new)(u64::MAX, 8, null(), None);
    }),
    ("mutex_new_wide", |api| {
        (api.mutex_new)(1 << 32, 8, null(), None);
    }),
    ("mutex_new_aligned", |api| {
        (api.mutex_new)(8, 1 << 33, null(), None);
    }),
    ("mutex_lock_null", |api| {
        (api.mutex_lock)(null_mut());
    }),
    ("mutex_replace_no_mutex", |api| {
        (api.mutex_replace)(null_mut(), null(), 8)
    }),
    ("mutex_replace_size", |api| {
        (api.mutex_replace)((api.mutex_new)(8, 8, null(), None), null(), 7)
    }),
    ("mutex_replace_null", |api| {
        (api.mutex_replace)((api.mutex_new)(8, 8, null(), None), null(), 8)
    }),
    ("eventual_layout", |api| {
        eventual(api, (u64::MAX, 8), None, |_| {});
    }),
    ("eventual_wide", |api| {
        let made = eventual(api, (1 << 32, 8), None, |_| {});
        (api.eventual_await)(made.get(), null_mut(), 1 << 32);
    }),
    ("eventual_await_null", |api| {
        (api.eventual_await)(null_mut(), null_mut(), 8)
    }),
    ("eventual_await_size", |api| {
        let made = eventual(api, (8, 8), None, |_| {});
        (api.eventual_await)(made.get(), null_mut(), 4)
    }),
    ("task_fault_in_join", |api| {
        spawn(api, false, || say(api, "a task gave up"));
        (api.join_all_tasks)();
    }),
    ("task_fault_in_nested_task", |api| {
        spawn(api, false, || {
            spawn(api, false, || (api.panic_bounds)(3, 9));
            (api.join_all_tasks)();
        });
        (api.join_all_tasks)();
    }),
    ("task_fault_while_receiving", |api| {
        let channel = sized(api);
        let sender = Handle((api.chan_acquire_sender)(channel.get()));
        spawn(api, true, move || {
            send_number(api, sender, 1);
            say(api, "the sender gave up")
        });
        while recv_number(api.chan_recv, channel).is_some() {}
    }),
    ("task_fault_under_a_lock", |api| {
        let mutex = Handle((api.mutex_new)(8, 8, null(), None));
        let (tell, told) = mpsc::channel();
        spawn(api, false, move || {
            (api.mutex_lock)(mutex.get());
            tell.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            say(api, "the owner gave up")
        });
        told.recv().unwrap();
        (api.mutex_lock)(mutex.get());
    }),
    ("eventual_fault_in_await", |api| {
        let made = eventual(api, (8, 8), None, |_| say(api, "no value today"));
        (api.eventual_await)(made.get(), null_mut(), 8);
    }),
    ("eventual_fault_past_an_attempt", |api| {
        // An attempt of the waiting thread does not contain the task's fault.
        contained(api, || {
            let made = eventual(api, (8, 8), None, |_| say(api, "beyond the attempt"));
            (api.eventual_await)(made.get(), null_mut(), 8);
        });
    }),
    ("drop_fault", |api| {
        extern "C" fn refuse(_: *mut u8) {
            let side = usize::from(std::env::var_os("FOL_SYNC_PURE").is_some());
            say(&sides()[side], "the element resists")
        }
        let channel = Handle((api.chan_new)(8, 8, Some(refuse)));
        chan_number(api, channel, 1);
        (api.chan_drop)(channel.get());
    }),
    ("join_itself", |api| {
        let (tell, told) = mpsc::channel::<()>();
        spawn(api, false, move || {
            (api.join_all_tasks)();
            tell.send(()).unwrap();
        });
        let _ = told.recv();
    }),
    ("spawn_refused", |api| {
        forbid_stacks();
        spawn(api, false, || {});
    }),
    ("spawn_detached_refused", |api| {
        forbid_stacks();
        spawn(api, true, || {});
    }),
    ("eventual_refused", |api| {
        forbid_stacks();
        eventual(api, (8, 8), None, |_| {});
    }),
];

fn touch(api: &'static Api, element: (u64, u64), turn: u64) {
    let (size, align) = element;
    let value = Slot::of(turn, size as usize);
    let channel = Handle((api.chan_new)(size, align, Some(noop)));
    let sender = Handle((api.chan_acquire_sender)(channel.get()));
    let clone = Handle((api.sender_clone)(sender.get()));
    for _ in 0..turn % 80 {
        (api.sender_send)(clone.get(), value.ptr(), size);
        (api.chan_send)(channel.get(), value.ptr(), size);
    }
    for _ in 0..turn % 50 {
        (api.chan_try_recv)(channel.get(), null_mut(), size);
    }
    if turn.is_multiple_of(2) {
        let receiver = (api.chan_acquire_receiver)(channel.get());
        (api.receiver_try_recv)(receiver, null_mut(), size);
        (api.receiver_drop)(receiver);
        assert_eq!((api.sender_send)(clone.get(), value.ptr(), size), 1);
    }
    (api.chan_drop)(channel.get());
    (api.sender_drop)(sender.get());
    (api.sender_drop)(clone.get());

    let mutex = (api.mutex_new)(size, align, value.ptr(), Some(noop));
    (api.mutex_drop)((api.mutex_clone)(mutex));
    (api.mutex_replace)(mutex, value.ptr(), size);
    (api.mutex_drop)(mutex);

    let made = eventual(api, element, Some(noop), |_| {});
    if turn.is_multiple_of(3) {
        (api.eventual_drop)(made.get());
    } else {
        (api.eventual_await)(made.get(), null_mut(), size);
    }
    spawn(api, turn.is_multiple_of(5), || {});
}

/// Whole-process checks, each run in a child on both runtimes.
const SCENARIOS: &[Case] = &[
    ("nothing_leaks", |api| {
        let before = live_blocks();
        for turn in 0..2000 {
            touch(api, SHAPES[turn as usize % SHAPES.len()], turn);
        }
        (api.join_all_tasks)();
        let start = Instant::now();
        while live_blocks() != before {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{} blocks leaked",
                live_blocks() - before
            );
            std::thread::yield_now();
        }
    }),
    ("handles_drop_together", |api| {
        let before = live_blocks();
        let handles: [AtomicU64; 4] = Default::default();
        std::thread::scope(|scope| {
            for (index, slot) in handles.iter().enumerate() {
                scope.spawn(move || {
                    let release = [
                        api.sender_drop,
                        api.sender_drop,
                        api.receiver_drop,
                        api.chan_drop,
                    ][index];
                    loop {
                        let mut handle = 0;
                        until(|| {
                            handle = slot.load(SeqCst);
                            handle != 0
                        });
                        if handle == u64::MAX {
                            break;
                        }
                        release(handle as *mut u8);
                        slot.store(0, SeqCst);
                    }
                });
            }
            let start = Instant::now();
            for _ in 0..60_000 {
                if start.elapsed() > LOCKSTEP {
                    break;
                }
                let channel = (api.chan_new)(8, 8, None);
                let sender = (api.chan_acquire_sender)(channel);
                let ends = [
                    sender,
                    (api.sender_clone)(sender),
                    (api.chan_acquire_receiver)(channel),
                    channel,
                ];
                for (slot, end) in handles.iter().zip(ends) {
                    slot.store(end as u64, SeqCst);
                }
                until(|| handles.iter().all(|slot| slot.load(SeqCst) == 0));
            }
            for slot in &handles {
                slot.store(u64::MAX, SeqCst);
            }
        });
        assert_eq!(live_blocks(), before);
    }),
    ("tasks_are_libc_threads", |api| {
        for detached in [false, true] {
            let (tell, told) = mpsc::channel();
            spawn(api, detached, move || {
                // The task has its own errno and can use the libc heap.
                let block = unsafe { malloc(1 << 20) };
                unsafe { block.write_bytes(1, 1 << 20) };
                unsafe { free(block) };
                let huge = c"99999999999999999999";
                unsafe { strtol(huge.as_ptr(), null_mut(), 10) };
                let errno = std::io::Error::last_os_error().raw_os_error();
                tell.send((stack_size(), errno)).unwrap();
            });
            let told = told.recv_timeout(LIMIT).unwrap();
            (api.join_all_tasks)();
            assert_eq!(told, (2 << 20, Some(34)));
        }
    }),
    ("identities_race", |api| {
        let waiting = AtomicU64::new(16);
        let mut identities: Vec<i64> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..16)
                .map(|_| {
                    scope.spawn(|| {
                        waiting.fetch_sub(1, SeqCst);
                        until(|| waiting.load(SeqCst) == 0);
                        let first = (api.thread_id)();
                        assert_eq!((api.thread_id)(), first);
                        first
                    })
                })
                .collect();
            threads.into_iter().map(|it| it.join().unwrap()).collect()
        });
        identities.sort_unstable();
        assert!(identities.into_iter().eq(1..=16));
    }),
    ("faults_together", |api| {
        let start = Arc::new(Barrier::new(8));
        for _ in 0..8 {
            let start = start.clone();
            spawn(api, false, move || {
                start.wait();
                say(api, "all gave up")
            });
        }
        (api.join_all_tasks)();
    }),
    ("spawning_recovers", |api| {
        let old = forbid_stacks();
        for detached in [false, true] {
            assert!(contained(api, || spawn(api, detached, || {})).is_none());
        }
        assert_eq!(unsafe { setrlimit(9, &old) }, 0);
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        spawn(api, false, move || flag.store(true, SeqCst));
        (api.join_all_tasks)();
        assert!(done.load(SeqCst));
    }),
];

/// Runs one named case when a parent test spawned this binary for it.
#[test]
fn child() {
    let Some(case) = std::env::var_os("FOL_SYNC_CASE") else {
        return;
    };
    let case = case.to_str().unwrap();
    let side = usize::from(std::env::var_os("FOL_SYNC_PURE").is_some());
    let (_, body) = FAULTS
        .iter()
        .chain(SCENARIOS)
        .find(|(name, _)| *name == case)
        .expect("known case");
    body(&sides()[side]);
    eprintln!("case {case} returned");
}

/// The exit status and stderr of a case, with Rust panic reports removed.
fn outcome(case: &str, pure: bool) -> (Option<i32>, String) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["child", "--exact", "--nocapture"])
        .env("FOL_SYNC_CASE", case)
        .env("FOL_SYNC_LIB", library())
        .env_remove("RUST_BACKTRACE")
        .env_remove("FOL_SYNC_PURE")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if pure {
        command.env("FOL_SYNC_PURE", "1");
    }
    let mut child = command.spawn().unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > LIMIT {
            child.kill().unwrap();
            panic!("case {case} is stuck (pure: {pure})");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let output = child.wait_with_output().unwrap();
    let mut text = String::new();
    let mut report = false;
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        report |= line.starts_with("thread '");
        if !report && !line.is_empty() {
            text.push_str(line);
            text.push('\n');
        }
        report &= !line.starts_with("note: run with");
    }
    (output.status.code(), text)
}

#[test]
fn faults_match_in_subprocesses() {
    for (case, _) in FAULTS {
        let [rust, pure] = [false, true].map(|pure| outcome(case, pure));
        assert_eq!(rust, pure, "case {case}: left is Rust, right is pure FOL");
        assert_eq!(rust.0, Some(101), "case {case} did not fault: {rust:?}");
        assert_eq!(rust.1.lines().count(), 1, "case {case}: {rust:?}");
    }
}

#[test]
fn whole_process_scenarios_pass() {
    // The first call can only race once in a process.
    let first_calls = ["identities_race"; 40];
    for case in SCENARIOS.iter().map(|(case, _)| *case).chain(first_calls) {
        for pure in [false, true] {
            let (status, text) = outcome(case, pure);
            let expected = if case == "faults_together" { 101 } else { 0 };
            assert_eq!(status, Some(expected), "case {case} (pure: {pure}): {text}");
        }
    }
}

#[test]
fn simultaneous_faults_report_whole_lines() {
    const WHOLE: &str = "fol runtime fault: all gave up\n";
    for pure in [false, true].repeat(20) {
        let (status, text) = outcome("faults_together", pure);
        assert_eq!(status, Some(101));
        assert!(!text.is_empty(), "a fault must be reported (pure: {pure})");
        assert_eq!(text.replace(WHOLE, ""), "", "(pure: {pure})");
    }
}

/// Compiled FOL programs that use the concurrency routines.
#[test]
fn example_programs_run() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = fol_testkit::TempFixture::new("fol_native_sync_examples");
    for (example, status, stdout) in [
        ("proc_async_await_m4", 42, "42\n"),
        ("proc_channel_capture_m2", 42, "42\n"),
        ("proc_mutex_m3", 0, "1\n2\n"),
        ("proc_receiver_endpoint_m2", 37, "37\n"),
        ("proc_select_m3", 42, "42\n"),
        ("proc_spawn_m1", 0, "17\n"),
    ] {
        let package = fixture.path().join(example);
        fol_testkit::copy_tree(&root.join("examples").join(example), &package);
        run(Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build", "--release", "--package-store-root"])
            .arg(root.join("lang/library"))
            .current_dir(&package)
            .env("NO_COLOR", "1")
            .env("FOL_BACKEND", "direct")
            .env("FOL_CACHE_DIR", fixture.path().join("cache")));
        let mut programs = std::fs::read_dir(package.join(".fol/install/bin")).unwrap();
        let program = programs.next().expect("an installed program").unwrap();
        for _ in 0..20 {
            let output = Command::new(program.path()).output().unwrap();
            let seen = String::from_utf8_lossy(&output.stdout).into_owned();
            assert_eq!(
                (output.status.code(), seen.as_str()),
                (Some(status), stdout),
                "{example}"
            );
        }
    }
}
