//! Builds the runtime once per test binary and compares its routines with models
//! written on the standard library, and its faults with recorded ones.
#![allow(dead_code)]

use std::cell::Cell;
use std::collections::BTreeSet;
use std::ffi::{c_char, c_void, CStr, CString};
use std::fmt::Debug;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

extern "C" {
    fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(lib: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn prctl(option: i32, argument: u64) -> i32;
}

const PR_SET_DUMPABLE: i32 = 4;

#[path = "imports.rs"]
mod imports;
use imports::IMPORTS;

#[path = "expected.rs"]
pub mod expected;

#[path = "layout.rs"]
pub mod layout;

/// Routines outside the tables that tests call by name.
const HELPERS: [&str; 6] = [
    "__fol_rt_thread_end",
    "fol_rt_arc_inc",
    "fol_rt_arc_new",
    "fol_rt_closure_drop",
    "fol_rt_closure_retain",
    "fol_rt_str_release",
];

/// Declares the table of routines and its two instances. Those listed under
/// `unmodelled` have no counterpart in the test's `model` module.
macro_rules! api {
    (
        $($modelled:ident = $known:ident($($known_arg:ty),*) $(-> $known_ret:ty)?;)*
        [unmodelled]
        $($plain:ident = $symbol:ident($($arg:ty),*) $(-> $ret:ty)?;)*
    ) => {
        pub struct Api {
            $(pub $modelled: extern "C" fn($($known_arg),*) $(-> $known_ret)?,)*
            $(pub $plain: extern "C" fn($($arg),*) $(-> $ret)?),*
        }

        impl $crate::common::Table for Api {
            const SYMBOLS: &'static [&'static str] =
                &[$(stringify!($known),)* $(stringify!($symbol)),*];

            fn model() -> Self {
                $(extern "C" fn $plain($(_: $arg),*) $(-> $ret)? {
                    panic!(concat!(stringify!($symbol), " has no model"));
                })*
                Self { $($modelled: model::$known,)* $($plain),* }
            }

            fn runtime(lib: *mut std::ffi::c_void) -> Self {
                Self {
                    $($modelled: unsafe {
                        std::mem::transmute::<
                            *mut std::ffi::c_void,
                            extern "C" fn($($known_arg),*) $(-> $known_ret)?,
                        >($crate::common::symbol(lib, stringify!($known)))
                    },)*
                    $($plain: unsafe {
                        std::mem::transmute::<
                            *mut std::ffi::c_void,
                            extern "C" fn($($arg),*) $(-> $ret)?,
                        >($crate::common::symbol(lib, stringify!($symbol)))
                    }),*
                }
            }
        }

        /// The model at index 0 and the runtime at index 1.
        fn sides() -> &'static [Api; 2] {
            static SIDES: std::sync::OnceLock<[Api; 2]> = std::sync::OnceLock::new();
            SIDES.get_or_init($crate::common::load)
        }

        /// Runs an operation on the model and the runtime, requires equal
        /// results and returns them.
        #[allow(dead_code)]
        fn both<T: PartialEq + std::fmt::Debug>(operation: impl FnMut(&Api, usize) -> T) -> T {
            $crate::common::compare(sides(), operation)
        }
    };
}

pub trait Table: Sized {
    const SYMBOLS: &'static [&'static str];
    fn model() -> Self;
    fn runtime(lib: *mut c_void) -> Self;
}

pub fn load<T: Table>() -> [T; 2] {
    [T::model(), T::runtime(open(library::<T>()))]
}

pub fn compare<A, T: PartialEq + Debug>(
    [model, runtime]: &[A; 2],
    mut operation: impl FnMut(&A, usize) -> T,
) -> T {
    let expected = operation(model, 0);
    let actual = operation(runtime, 1);
    assert_eq!(expected, actual, "left is the model, right is the runtime");
    actual
}

/// The address of a runtime routine, read through its shim getter.
pub fn symbol(lib: *mut c_void, name: &str) -> *mut c_void {
    let getter = CString::new(format!("get_{name}")).unwrap();
    let getter = unsafe { dlsym(lib, getter.as_ptr()) };
    assert!(
        !getter.is_null(),
        "{name} is missing from the shared object"
    );
    let getter =
        unsafe { std::mem::transmute::<*mut c_void, extern "C" fn() -> *mut c_void>(getter) };
    getter()
}

pub fn run(command: &mut Command) -> Output {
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

/// A directory that lives as long as the test binary.
pub fn scratch() -> &'static Path {
    static SCRATCH: OnceLock<fol_testkit::TempFixture> = OnceLock::new();
    SCRATCH
        .get_or_init(|| {
            let fixture = fol_testkit::TempFixture::new("fol_native_runtime");
            std::fs::create_dir_all(fixture.path()).unwrap();
            fixture
        })
        .path()
}

/// Builds the archive with folc and links it into a shared object.
pub fn library<T: Table>() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let package = scratch().join("rt");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/execution/fol-runtime-fol");
        fol_testkit::copy_tree(&source, &package);
        run(Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build"])
            .current_dir(&package)
            .env("NO_COLOR", "1")
            .env("FOL_BACKEND", "direct")
            .env("FOL_CACHE_DIR", scratch().join("cache")));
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
        let mut code = String::new();
        let names: BTreeSet<_> = T::SYMBOLS.iter().chain(&HELPERS).collect();
        for name in names {
            code.push_str(&format!(
                "extern void {name}(void); void *get_{name}(void) {{ return {name}; }}\n"
            ));
        }
        let shared = scratch().join("libpure.so");
        let shim = scratch().join("shim.c");
        std::fs::write(&shim, code).unwrap();
        run(Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(&shared)
            .arg(&shim)
            .arg("-Wl,--whole-archive")
            .arg(&archive)
            .args(["-Wl,--no-whole-archive", "-Wl,-Bsymbolic", "-Wl,-z,defs"]));
        shared
    })
}

/// Requires a step repeated many times to leave resident memory about level.
pub fn assert_no_leak(rounds: usize, mut step: impl FnMut(usize)) {
    let resident = || {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|line| line.starts_with("VmRSS:"));
        let kilobytes = line.unwrap().split_whitespace().nth(1);
        kilobytes.unwrap().parse::<i64>().unwrap()
    };
    let before = resident();
    (0..rounds).for_each(&mut step);
    let grown = resident() - before;
    assert!(grown < 300_000, "resident memory grew by {grown} kB");
}

pub fn open(path: &Path) -> *mut c_void {
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    let lib = unsafe { dlopen(path.as_ptr(), 2) };
    if lib.is_null() {
        let error = unsafe { CStr::from_ptr(dlerror()) };
        panic!("dlopen: {}", error.to_string_lossy());
    }
    lib
}

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

pub type Visit = extern "C" fn(*mut u8);

thread_local! {
    /// Set by a model's routine where the runtime's would fault.
    pub static MODEL_FAULT: Cell<bool> = const { Cell::new(false) };
}

/// Calls a routine that may fault inside an attempt, returning None when it did.
pub fn contained<T>(
    attempt: extern "C" fn(Visit, *mut u8) -> u8,
    mut call: impl FnMut() -> T,
) -> Option<T> {
    struct Context<'a, T>(&'a mut dyn FnMut() -> T, Option<T>);
    extern "C" fn enter<T>(context: *mut u8) {
        let context = unsafe { &mut *context.cast::<Context<T>>() };
        context.1 = Some((context.0)());
    }
    let mut context = Context(&mut call, None);
    let pointer: *mut Context<T> = &mut context;
    let finished = attempt(enter::<T>, pointer.cast());
    if MODEL_FAULT.take() {
        context.1 = None;
    }
    assert_eq!(finished == 1, context.1.is_some());
    context.1
}

/// A named case run in a child process.
pub type Case<T> = (&'static str, fn(&T));

const CASE: &str = "FOL_NATIVE_RUNTIME_CASE";
const LIBRARY: &str = "FOL_NATIVE_RUNTIME_LIBRARY";

/// Runs one named case when a parent test spawned this binary for it.
pub fn run_child_case<T: Table>(cases: &[Case<T>]) {
    let Some(wanted) = std::env::var_os(CASE) else {
        return;
    };
    let api = T::runtime(open(Path::new(&std::env::var_os(LIBRARY).unwrap())));
    // Expected aborts leave no core dumps.
    unsafe { prctl(PR_SET_DUMPABLE, 0) };
    let (_, case) = cases.iter().find(|(name, _)| *name == wanted).unwrap();
    case(&api);
    eprintln!("case returned");
}

/// How a child process ended.
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub stderr: String,
}

impl Outcome {
    /// Requires a fault with the recorded status, signal and stderr. Returns
    /// the last two.
    pub fn expect_fault(self, file: &str, case: &str) -> (Option<i32>, String) {
        assert!(
            self.code == Some(101) || self.signal == Some(6),
            "case {case} did not fault: {self:?}"
        );
        let end = match self.signal {
            Some(signal) => format!("signal {signal}"),
            None => format!("exit {}", self.code.unwrap()),
        };
        expected::expect(file, case, &format!("{end}\n{}", self.stderr));
        (self.signal, self.stderr)
    }
}

/// Runs a case of the test named child in its own process.
pub fn child_run<T: Table>(child: &str, case: &str) -> Outcome {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([child, "--exact", "--nocapture"])
        .env(CASE, case)
        .env(LIBRARY, library::<T>())
        .env_remove("RUST_BACKTRACE")
        .output()
        .unwrap();
    Outcome {
        code: output.status.code(),
        signal: output.status.signal(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Runs a case of the test named child in its own process and requires the
/// recorded exit status, signal and stderr. Returns the last two.
pub fn child_outcome<T: Table>(file: &str, child: &str, case: &str) -> (Option<i32>, String) {
    child_run::<T>(child, case).expect_fault(file, case)
}
