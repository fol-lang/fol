//! Tests of the runtime's operating-system routines.
//!
//! Every scenario runs in a child process, which works in its own copy of a
//! fixture and logs each result with the error it recorded. The log, printed
//! output and exit status must equal the recorded ones. A scenario compares
//! facts of the machine with those that the C or standard library report and
//! logs only whether they agree.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[path = "native_runtime_common/expected.rs"]
mod expected;
#[path = "native_runtime_common/layout.rs"]
mod layout;

use fol_testkit::TempFixture;
use layout::{FolCStr, FolCVec};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_long, c_void, CStr, CString, OsStr};
use std::fmt::Debug;
use std::io::{Read, Write as _};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dup(fd: c_int) -> c_int;
    fn dup2(from: c_int, to: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn read(fd: c_int, data: *mut c_void, len: usize) -> isize;
    fn write(fd: c_int, data: *const c_void, len: usize) -> isize;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    fn getenv(name: *const c_char) -> *const c_char;
    fn setenv(name: *const c_char, value: *const c_char, replace: c_int) -> c_int;
    fn unsetenv(name: *const c_char) -> c_int;
    fn atexit(run: extern "C" fn()) -> c_int;
    fn mkfifo(path: *const c_char, mode: u32) -> c_int;
    fn signal(number: c_int, action: usize) -> usize;
    fn siginterrupt(number: c_int, on: c_int) -> c_int;
    fn raise(number: c_int) -> c_int;
    fn pthread_self() -> usize;
    fn pthread_kill(thread: usize, number: c_int) -> c_int;
    fn setrlimit(resource: c_int, limit: *const [u64; 2]) -> c_int;
    fn getrlimit(resource: c_int, limit: *mut [u64; 2]) -> c_int;
    fn tcgetattr(fd: c_int, attributes: *mut c_void) -> c_int;
    fn tcsetattr(fd: c_int, action: c_int, attributes: *const c_void) -> c_int;
    fn openpty(
        master: *mut c_int,
        slave: *mut c_int,
        name: *mut c_char,
        attributes: *const c_void,
        size: *const [u16; 4],
    ) -> c_int;
    fn statvfs(path: *const c_char, facts: *mut [u64; 16]) -> c_int;
    fn truncate(path: *const c_char, size: i64) -> c_int;
    fn getrusage(who: c_int, usage: *mut [i64; 18]) -> c_int;
    fn recvmsg(fd: c_int, message: *mut Message, flags: c_int) -> isize;
    fn geteuid() -> u32;
    fn umask(mask: u32) -> u32;
    fn inotify_init1(flags: c_int) -> c_int;
    fn timerfd_settime(fd: c_int, flags: c_int, new: *const [c_long; 4], old: *mut c_void)
        -> c_int;
}

/// Names the scenarios of a module and tests each of them against a file of
/// recorded results.
macro_rules! scenarios {
    ($file:literal: $($name:ident)*) => {
        pub const SCENARIOS: &[(&str, crate::Scenario)] = &[$((stringify!($name), $name)),*];

        mod results_are_as_recorded {
            $(#[test]
            fn $name() {
                crate::compare($file, stringify!($name), 6);
            })*
        }
    };
}
#[path = "native_runtime_posix/console.rs"]
mod console;
#[path = "native_runtime_posix/contention.rs"]
mod contention;
#[path = "native_runtime_posix/events.rs"]
mod events;
#[path = "native_runtime_posix/files.rs"]
mod files;
#[path = "native_runtime_posix/sockets.rs"]
mod sockets;
#[path = "native_runtime_posix/system.rs"]
mod system;

const RTLD_NOW: c_int = 2;
const CASE_ENV: &str = "FOL_RT_POSIX_CASE";
const LIB_ENV: &str = "FOL_RT_POSIX_LIB";
const ROOT_ENV: &str = "FOL_RT_POSIX_ROOT";
const SHARED_ENV: &str = "FOL_RT_POSIX_SHARED";

macro_rules! runtime_api {
    ($($name:ident($($arg:ty),*) -> $ret:ty;)*) => {
        #[derive(Clone, Copy)]
        struct Api {
            $($name: extern "C" fn($($arg),*) -> $ret,)*
        }

        const NAMES: &[&str] = &[$(stringify!($name),)*];

        impl Api {
            fn loaded(handle: *mut c_void) -> Self {
                Self {
                    $($name: unsafe {
                        std::mem::transmute::<*mut c_void, extern "C" fn($($arg),*) -> $ret>(
                            symbol(handle, stringify!($name)),
                        )
                    },)*
                }
            }
        }
    };
}

type Bytes = *const u8;
type OutStr = *mut FolCStr;
type OutVec = *mut FolCVec;
type InVec = *const FolCVec;

runtime_api! {
    fol_rt_append_file(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_copy_file(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_current_dir(OutStr) -> ();
    fol_rt_file_chown(Bytes, u64, i64, i64, u8) -> i64;
    fol_rt_file_exists(Bytes, u64) -> u8;
    fol_rt_file_is_link(Bytes, u64) -> u8;
    fol_rt_file_lock(i64, u8, u8) -> i64;
    fol_rt_file_mtime(Bytes, u64) -> i64;
    fol_rt_file_size(Bytes, u64) -> i64;
    fol_rt_file_stat(Bytes, u64, u8, OutVec) -> ();
    fol_rt_fs_statvfs(Bytes, u64, OutVec) -> ();
    fol_rt_home_dir(OutStr) -> ();
    fol_rt_is_dir(Bytes, u64) -> u8;
    fol_rt_is_file(Bytes, u64) -> u8;
    fol_rt_make_dir(Bytes, u64) -> i64;
    fol_rt_read_bytes(Bytes, u64, OutVec) -> u8;
    fol_rt_read_file(Bytes, u64, OutStr) -> u8;
    fol_rt_remove_file(Bytes, u64) -> i64;
    fol_rt_rename_file(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_temp_dir(OutStr) -> ();
    fol_rt_temp_file_in(Bytes, u64, Bytes, u64, OutStr) -> ();
    fol_rt_inotify_watch(i64, Bytes, u64, i64) -> i64;
    fol_rt_mmap_open(i64, i64, i64, i64, u8) -> i64;
    fol_rt_mmap_blit_alpha(i64, i64, i64, i64, i64, i64, InVec, i64, i64) -> i64;
    fol_rt_mmap_fill_rect_u32(i64, i64, i64, i64, i64, i64, i64) -> i64;
    fol_rt_arg_at(i64, OutStr) -> u8;
    fol_rt_arg_count() -> i64;
    fol_rt_arg_program(OutStr) -> ();
    fol_rt_child_spawn(Bytes, u64, InVec) -> i64;
    fol_rt_child_spawn_ex(Bytes, u64, InVec, Bytes, u64, InVec, InVec, i64) -> i64;
    fol_rt_child_spawn_io(Bytes, u64, InVec, InVec) -> i64;
    fol_rt_child_wait_info(i64, u8, OutVec) -> ();
    fol_rt_env_var(Bytes, u64, OutStr) -> u8;
    fol_rt_set_env_var(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_unset_env_var(Bytes, u64) -> i64;
    fol_rt_exit_process(i64) -> !;
    fol_rt_process_id() -> i64;
    fol_rt_run_capture(Bytes, u64, InVec, OutVec) -> ();
    fol_rt_run_input(Bytes, u64, InVec, Bytes, u64, OutVec) -> ();
    fol_rt_run_status(Bytes, u64, InVec) -> i64;
    fol_rt_shell(Bytes, u64) -> i64;
    fol_rt_shell_out(Bytes, u64, OutStr) -> ();
    fol_rt_cpu_count() -> i64;
    fol_rt_sys_getrusage(u8, OutVec) -> ();
    fol_rt_fd_ioctl(i64, i64, InVec, OutVec) -> ();
    fol_rt_fd_poll(InVec, InVec, i64, OutVec) -> ();
    fol_rt_pty_open(i64, i64, i64, i64, OutVec) -> ();
    fol_rt_pty_resize(i64, i64, i64, i64, i64) -> i64;
    fol_rt_pty_spawn(i64, Bytes, u64, InVec, Bytes, u64, InVec) -> i64;
    fol_rt_raw_mode(u8) -> u8;
    fol_rt_read_key() -> i64;
    fol_rt_read_key_ms(i64) -> i64;
    fol_rt_term_cols() -> i64;
    fol_rt_term_rows() -> i64;
    fol_rt_tty_isatty(i64) -> u8;
    fol_rt_tty_setattr(i64, i64, InVec) -> i64;
    fol_rt_timerfd_open(u8) -> i64;
    fol_rt_tcp_write(i64, Bytes, u64) -> i64;
    fol_rt_tcp_try_write_bytes(i64, InVec, i64) -> i64;
    fol_rt_udp_send_bytes(i64, Bytes, u64, InVec) -> i64;
    fol_rt_udp_send_to(i64, Bytes, u64, Bytes, u64) -> i64;
    fol_rt_unix_send_fds(i64, InVec, InVec) -> i64;
    fol_rt_clock_monotonic_ns() -> u64;
    fol_rt_mono_ns() -> i64;
    fol_rt_now_ms() -> i64;
    fol_rt_now_ns() -> i64;
    fol_rt_sleep_ms(i64) -> i64;
    fol_rt_sleep_ns(i64) -> i64;
    fol_rt_random_bytes(i64, OutVec) -> ();
    fol_rt_random_flt() -> f64;
    fol_rt_random_int(i64, i64) -> i64;
    fol_rt_fd_adopt(i64) -> i64;
    fol_rt_fd_close(i64) -> i64;
    fol_rt_fd_ioctl_rc() -> i64;
    fol_rt_fd_raw(i64) -> i64;
    fol_rt_file_close(i64) -> i64;
    fol_rt_file_open(Bytes, u64, i64) -> i64;
    fol_rt_mmap_close(i64) -> i64;
    fol_rt_os_error(OutStr) -> ();
    fol_rt_os_error_kind() -> i64;
    fol_rt_pipe_open(OutVec) -> ();
    fol_rt_signal_pending() -> i64;
    fol_rt_signal_trap(i64) -> i64;
    fol_rt_tcp_accept(i64) -> i64;
    fol_rt_tcp_close(i64) -> i64;
    fol_rt_tcp_connect(Bytes, u64) -> i64;
    fol_rt_tcp_listen(Bytes, u64) -> i64;
    fol_rt_udp_bind(Bytes, u64) -> i64;
    fol_rt_write_file(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_write_bytes(Bytes, u64, InVec) -> i64;
    fol_rt_write_str(Bytes, u64) -> ();
    fol_rt_echo_str(Bytes, u64) -> ();
    fol_rt_panic_msg(Bytes, u64) -> !;
    fol_rt_panic_unwrap() -> !;
    fol_rt_eprintln_str(Bytes, u64) -> ();
    fol_rt_write_err_str(Bytes, u64) -> ();
    fol_rt_init_args(c_int, *const *const c_char) -> ();
    fol_rt_entry_arg_bool(u64) -> u8;
    fol_rt_logic_attempt(extern "C" fn(*mut u8), *mut u8) -> u8;
    fol_rt_inotify_open() -> i64;
    fol_rt_epoll_open() -> i64;
    fol_rt_process_ppid() -> i64;
    fol_rt_process_setsid() -> i64;
    fol_rt_read_line(OutStr) -> ();
    fol_rt_read_all(OutStr) -> ();
    fol_rt_backtrace(OutStr) -> ();
    fol_rt_sys_hostname(OutStr) -> ();
    fol_rt_process_ids(OutVec) -> ();
    fol_rt_env_vars(OutVec) -> ();
    fol_rt_sys_uname(OutVec) -> ();
    fol_rt_tz_offset_sec(i64) -> i64;
    fol_rt_atomic_new(i64) -> i64;
    fol_rt_atomic_load(i64) -> i64;
    fol_rt_file_flush(i64) -> i64;
    fol_rt_file_sync(i64) -> i64;
    fol_rt_file_unlock(i64) -> i64;
    fol_rt_child_pid(i64) -> i64;
    fol_rt_child_try_wait(i64) -> i64;
    fol_rt_child_wait(i64) -> i64;
    fol_rt_fs_umask(i64) -> i64;
    fol_rt_fd_dup(i64) -> i64;
    fol_rt_timerfd_read(i64) -> i64;
    fol_rt_eventfd_open(i64) -> i64;
    fol_rt_eventfd_read(i64) -> i64;
    fol_rt_unix_accept(i64) -> i64;
    fol_rt_mmap_len(i64) -> i64;
    fol_rt_mmap_sync(i64) -> i64;
    fol_rt_tty_getpgrp(i64) -> i64;
    fol_rt_process_getpgid(i64) -> i64;
    fol_rt_process_set_pdeathsig(i64) -> i64;
    fol_rt_sys_conf(i64) -> i64;
    fol_rt_tcp_read(i64, OutStr) -> ();
    fol_rt_tcp_local_addr(i64, OutStr) -> ();
    fol_rt_tcp_try_read(i64, OutStr) -> ();
    fol_rt_tcp_peer_addr(i64, OutStr) -> ();
    fol_rt_tty_name(i64, OutStr) -> ();
    fol_rt_time_parts(i64, OutVec) -> ();
    fol_rt_fd_stat(i64, OutVec) -> ();
    fol_rt_signalfd_read(i64, OutVec) -> ();
    fol_rt_unix_socketpair(i64, OutVec) -> ();
    fol_rt_unix_peer_cred(i64, OutVec) -> ();
    fol_rt_tty_size(i64, OutVec) -> ();
    fol_rt_tty_getattr(i64, OutVec) -> ();
    fol_rt_sys_getrlimit(i64, OutVec) -> ();
    fol_rt_udp_recv_from(i64, OutVec) -> ();
    fol_rt_inotify_read(i64, OutVec) -> ();
    fol_rt_atomic_store(i64, i64) -> i64;
    fol_rt_atomic_add(i64, i64) -> i64;
    fol_rt_child_kill(i64, i64) -> i64;
    fol_rt_tcp_set_timeout(i64, i64) -> i64;
    fol_rt_tcp_shutdown(i64, i64) -> i64;
    fol_rt_fd_chmod(i64, i64) -> i64;
    fol_rt_fd_truncate(i64, i64) -> i64;
    fol_rt_inotify_unwatch(i64, i64) -> i64;
    fol_rt_fd_dup2(i64, i64) -> i64;
    fol_rt_eventfd_signal(i64, i64) -> i64;
    fol_rt_sock_get_opt(i64, i64) -> i64;
    fol_rt_mmap_read_u32(i64, i64) -> i64;
    fol_rt_tty_setpgrp(i64, i64) -> i64;
    fol_rt_process_setpgid(i64, i64) -> i64;
    fol_rt_kill_pid(i64, i64) -> i64;
    fol_rt_tcp_set_nodelay(i64, u8) -> i64;
    fol_rt_fd_set_nonblock(i64, u8) -> i64;
    fol_rt_file_read(i64, i64, OutVec) -> ();
    fol_rt_tcp_read_bytes(i64, i64, OutVec) -> ();
    fol_rt_tcp_try_read_bytes(i64, i64, OutVec) -> ();
    fol_rt_udp_recv_bytes(i64, i64, OutVec) -> ();
    fol_rt_fd_read(i64, i64, OutVec) -> ();
    fol_rt_atomic_cas(i64, i64, i64) -> i64;
    fol_rt_file_seek(i64, i64, i64) -> i64;
    fol_rt_fd_chown(i64, i64, i64) -> i64;
    fol_rt_timerfd_arm(i64, i64, i64) -> i64;
    fol_rt_fd_ioctl_int(i64, i64, i64) -> i64;
    fol_rt_sock_set_opt(i64, i64, i64) -> i64;
    fol_rt_mmap_write_u32(i64, i64, i64) -> i64;
    fol_rt_sys_setrlimit(i64, i64, i64) -> i64;
    fol_rt_epoll_wait(i64, i64, i64, OutVec) -> ();
    fol_rt_unix_recv_fds(i64, i64, i64, OutVec) -> ();
    fol_rt_file_pread(i64, i64, i64, OutVec) -> ();
    fol_rt_mmap_read_bytes(i64, i64, i64, OutVec) -> ();
    fol_rt_epoll_ctl(i64, i64, i64, i64) -> i64;
    fol_rt_mmap_fill_u32(i64, i64, i64, i64) -> i64;
    fol_rt_remove_dir_all(Bytes, u64) -> i64;
    fol_rt_permissions(Bytes, u64) -> i64;
    fol_rt_set_current_dir(Bytes, u64) -> i64;
    fol_rt_shm_unlink(Bytes, u64) -> i64;
    fol_rt_process_set_name(Bytes, u64) -> i64;
    fol_rt_dir_list(Bytes, u64, OutStr) -> ();
    fol_rt_read_link(Bytes, u64, OutStr) -> ();
    fol_rt_realpath(Bytes, u64, OutStr) -> ();
    fol_rt_temp_file(Bytes, u64, OutStr) -> ();
    fol_rt_dir_entries(Bytes, u64, OutVec) -> ();
    fol_rt_dns_resolve(Bytes, u64, OutVec) -> ();
    fol_rt_set_permissions(Bytes, u64, i64) -> i64;
    fol_rt_tcp_connect_timeout(Bytes, u64, i64) -> i64;
    fol_rt_file_chmod(Bytes, u64, i64) -> i64;
    fol_rt_file_truncate(Bytes, u64, i64) -> i64;
    fol_rt_file_mkfifo(Bytes, u64, i64) -> i64;
    fol_rt_unix_connect(Bytes, u64, i64) -> i64;
    fol_rt_memfd_create(Bytes, u64, i64) -> i64;
    fol_rt_file_utimens(Bytes, u64, i64, i64) -> i64;
    fol_rt_unix_listen(Bytes, u64, i64, i64) -> i64;
    fol_rt_shm_open(Bytes, u64, i64, i64) -> i64;
    fol_rt_make_symlink(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_create_file_new(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_file_hard_link(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_time_from_parts(InVec) -> i64;
    fol_rt_signalfd_open(InVec) -> i64;
    fol_rt_file_poll_read(InVec, i64, OutVec) -> ();
    fol_rt_poll_read(InVec, i64, OutVec) -> ();
    fol_rt_file_write(i64, InVec) -> i64;
    fol_rt_tcp_write_bytes(i64, InVec) -> i64;
    fol_rt_fd_write(i64, InVec) -> i64;
    fol_rt_file_pwrite(i64, i64, InVec) -> i64;
    fol_rt_mmap_write_bytes(i64, i64, InVec) -> i64;
}

fn symbol(handle: *mut c_void, name: &str) -> *mut c_void {
    let name = CString::new(format!("test_{name}")).expect("symbol name");
    let slot = unsafe { dlsym(handle, name.as_ptr()) } as *const *mut c_void;
    assert!(!slot.is_null(), "missing symbol {name:?}");
    unsafe { *slot }
}

/// C source publishing the address of each archive routine under a `test_`
/// name, since the archive keeps its own symbols hidden.
fn address_table() -> String {
    NAMES
        .iter()
        .map(|name| format!("extern void {name}(void);\nvoid (*test_{name})(void) = {name};\n"))
        .collect()
}

fn open_library(path: &Path) -> *mut c_void {
    let raw = CString::new(path.to_str().expect("utf-8 path")).expect("library path");
    let handle = unsafe { dlopen(raw.as_ptr(), RTLD_NOW) };
    assert!(!handle.is_null(), "dlopen {}", path.display());
    handle
}

/// The archive as a shared object, in a directory that lasts for this run.
fn build_library() -> Option<PathBuf> {
    let compiler = fol_testkit::c_compiler()?;
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("native_runtime_posix");
    let _ = std::fs::remove_dir_all(&root);
    let package = root.join("fol_runtime");
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lang/execution/fol-runtime");
    fol_testkit::copy_tree(&source, &package);
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .current_dir(&package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", root.join("cache"))
        .output()
        .expect("run folc");
    assert!(
        build.status.success(),
        "{}{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let library = root.join("libfol_runtime.so");
    let table = root.join("addresses.c");
    std::fs::write(&table, address_table()).expect("address table");
    let link = Command::new(compiler)
        .args(["-shared", "-fPIC", "-Wl,-z,defs", "-o"])
        .arg(&library)
        .arg(&table)
        .arg(package.join(".fol/install/lib/libfol_runtime.a"))
        .output()
        .expect("link shared object");
    assert!(
        link.status.success(),
        "{}",
        String::from_utf8_lossy(&link.stderr)
    );
    Some(library)
}

fn library() -> Option<&'static PathBuf> {
    static LIBRARY: OnceLock<Option<PathBuf>> = OnceLock::new();
    let library = LIBRARY.get_or_init(build_library).as_ref();
    if library.is_none() {
        fol_testkit::skip("no C compiler on PATH");
    }
    library
}

/// A deterministic byte stream.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: i64) -> i64 {
        (self.next() % bound as u64) as i64
    }
}

fn noise(len: usize) -> Vec<u8> {
    let mut rng = Rng(len as u64);
    let mut bytes: Vec<u8> = (0..len.div_ceil(8))
        .flat_map(|_| rng.next().to_le_bytes())
        .collect();
    bytes.truncate(len);
    bytes
}

fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}

/// Bytes shown as escaped text, or as length and digest when long.
#[derive(Clone, PartialEq)]
struct Text(Vec<u8>);

impl Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.len() > 2000 {
            write!(f, "<{} bytes {:x}>", self.0.len(), digest(&self.0))
        } else {
            write!(f, "'{}'", self.0.escape_ascii())
        }
    }
}

fn take_str<R>(call: impl FnOnce(OutStr) -> R) -> (R, Option<Text>) {
    let mut slot = FolCStr {
        ptr: std::ptr::null(),
        len: 0,
    };
    let result = call(&mut slot);
    (result, text_at(&slot))
}

/// Copies a returned text and overwrites it. The text belongs to the caller, so
/// nothing the runtime keeps may change with it.
fn text_at(slot: &FolCStr) -> Option<Text> {
    (!slot.ptr.is_null()).then(|| {
        let payload =
            unsafe { std::slice::from_raw_parts_mut(slot.ptr.cast_mut(), slot.len as usize) };
        let text = Text(payload.to_vec());
        payload.fill(b'!');
        text
    })
}

fn take_vec<T: Clone, R>(call: impl FnOnce(OutVec) -> R) -> (R, Vec<T>) {
    let mut slot = FolCVec {
        ptr: std::ptr::null_mut(),
        len: u64::MAX,
        cap: u64::MAX,
    };
    let result = call(&mut slot);
    assert_ne!(slot.len, u64::MAX, "the result vector was not stored");
    if slot.len == 0 {
        return (result, Vec::new());
    }
    let items = unsafe { std::slice::from_raw_parts(slot.ptr as *const T, slot.len as usize) };
    (result, items.to_vec())
}

fn ints(call: impl FnOnce(OutVec)) -> Vec<i64> {
    take_vec(call).1
}

fn raw_bytes(call: impl FnOnce(OutVec)) -> Text {
    Text(take_vec(call).1)
}

fn texts(call: impl FnOnce(OutVec)) -> Vec<Option<Text>> {
    let slots: Vec<FolCStr> = {
        let mut slot = header::<FolCStr>(&[]);
        call(&mut slot);
        (0..slot.len as usize)
            .map(|index| unsafe { std::ptr::read((slot.ptr as *const FolCStr).add(index)) })
            .collect()
    };
    slots.iter().map(text_at).collect()
}

fn header<T>(items: &[T]) -> FolCVec {
    FolCVec {
        ptr: items.as_ptr() as *mut u8,
        len: items.len() as u64,
        cap: items.len() as u64,
    }
}

fn strs<T: AsRef<[u8]>>(items: &[T]) -> Vec<FolCStr> {
    items
        .iter()
        .map(|item| FolCStr {
            ptr: item.as_ref().as_ptr(),
            len: item.as_ref().len() as u64,
        })
        .collect()
}

fn on<R>(call: extern "C" fn(Bytes, u64) -> R, text: impl AsRef<[u8]>) -> R {
    let text = text.as_ref();
    call(text.as_ptr(), text.len() as u64)
}

fn on2<R>(
    call: extern "C" fn(Bytes, u64, Bytes, u64) -> R,
    first: impl AsRef<[u8]>,
    second: impl AsRef<[u8]>,
) -> R {
    let (first, second) = (first.as_ref(), second.as_ref());
    call(
        first.as_ptr(),
        first.len() as u64,
        second.as_ptr(),
        second.len() as u64,
    )
}

fn cstring(text: impl AsRef<[u8]>) -> CString {
    CString::new(text.as_ref()).expect("C string")
}

fn put_env(name: &str, value: Option<&[u8]>) {
    let name = cstring(name);
    match value {
        Some(value) => unsafe { setenv(name.as_ptr(), cstring(value).as_ptr(), 1) },
        None => unsafe { unsetenv(name.as_ptr()) },
    };
}

/// Everything readable from a descriptor until its end or an error.
fn drain(fd: c_int) -> Text {
    let mut all = Vec::new();
    let mut chunk = [0u8; 65536];
    loop {
        let count = unsafe { read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if count < 0 && std::io::Error::last_os_error().raw_os_error() == Some(4) {
            continue;
        }
        if count <= 0 {
            return Text(all);
        }
        all.extend_from_slice(&chunk[..count as usize]);
    }
}

/// What one read takes from a descriptor.
fn drain_ready(fd: c_int) -> Text {
    let mut chunk = vec![0u8; 65536];
    let count = unsafe { read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
    chunk.truncate(count.max(0) as usize);
    Text(chunk)
}

fn send_all(fd: c_int, bytes: &[u8]) {
    let count = unsafe { write(fd, bytes.as_ptr().cast(), bytes.len()) };
    assert_eq!(count, bytes.len() as isize, "short write");
}

fn attributes(fd: c_int) -> ([u32; 4], [u8; 2]) {
    let mut state = [0u32; 32];
    if unsafe { tcgetattr(fd, state.as_mut_ptr().cast()) } != 0 {
        return ([0; 4], [0; 2]);
    }
    let bytes: Vec<u8> = state.iter().flat_map(|word| word.to_ne_bytes()).collect();
    (
        [state[0], state[1], state[2], state[3]],
        [bytes[17 + 6], bytes[17 + 5]],
    )
}

struct Case {
    api: Api,
    root: PathBuf,
    shared: PathBuf,
    log: RefCell<String>,
}

impl Case {
    fn note(&self, label: &str, value: impl Debug) {
        let line = format!("{label}: {value:?}\n");
        let root = self.root.to_str().expect("utf-8 root");
        let above = root.trim_end_matches("/root");
        self.log
            .borrow_mut()
            .push_str(&line.replace(root, "<root>").replace(above, "<above>"));
    }

    /// Logs a result together with the error recorded for this thread.
    fn seen(&self, label: &str, value: impl Debug) {
        let kind = (self.api.fol_rt_os_error_kind)();
        let text = take_str(|out| (self.api.fol_rt_os_error)(out)).1;
        self.note(label, (value, kind, text));
    }

    /// Logs whether a fact of the machine is the expected one, with the error
    /// recorded for this thread.
    fn same<T: PartialEq + Debug>(&self, label: &str, actual: T, expected: T) {
        if actual == expected {
            self.seen(label, "as expected");
        } else {
            self.seen(label, (actual, expected));
        }
    }

    /// Logs the size of a file. That of a directory belongs to its file system.
    fn size(&self, path: &[u8]) {
        let size = on(self.api.fol_rt_file_size, path);
        match std::fs::metadata(OsStr::from_bytes(path)) {
            Ok(meta) if meta.is_dir() => self.same("size", size, meta.size() as i64),
            _ => self.seen("size", size),
        }
    }

    /// Whether the last call failed as the C library's own call did.
    fn failed_like(&self, error: &std::io::Error) -> bool {
        let text = take_str(|out| (self.api.fol_rt_os_error)(out)).1;
        text == Some(Text(error.to_string().into_bytes()))
    }

    fn path(&self, name: impl AsRef<[u8]>) -> Vec<u8> {
        let mut path = self.root.as_os_str().as_bytes().to_vec();
        path.push(b'/');
        path.extend_from_slice(name.as_ref());
        path
    }

    fn raw(&self, handle: i64) -> c_int {
        (self.api.fol_rt_fd_raw)(handle) as c_int
    }

    fn open(&self, name: &str, mode: i64) -> i64 {
        let path = self.path(name);
        (self.api.fol_rt_file_open)(path.as_ptr(), path.len() as u64, mode)
    }

    fn pipe(&self) -> [i64; 2] {
        let ends = ints(|out| (self.api.fol_rt_pipe_open)(out));
        [ends[0], ends[1]]
    }

    fn adopt(&self, fd: c_int) -> i64 {
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        let handle = (self.api.fol_rt_fd_adopt)(i64::from(fd));
        unsafe { close(fd) };
        handle
    }

    fn capture(&self, program: impl AsRef<[u8]>, args: &[&[u8]]) -> Vec<Option<Text>> {
        let (program, args) = (program.as_ref(), strs(args));
        texts(|out| {
            (self.api.fol_rt_run_capture)(
                program.as_ptr(),
                program.len() as u64,
                &header(&args),
                out,
            )
        })
    }

    fn status(&self, program: impl AsRef<[u8]>, args: &[&[u8]]) -> i64 {
        let (program, args) = (program.as_ref(), strs(args));
        (self.api.fol_rt_run_status)(program.as_ptr(), program.len() as u64, &header(&args))
    }

    fn input(&self, program: &str, args: &[&[u8]], input: &[u8]) -> Vec<Option<Text>> {
        let args = strs(args);
        texts(|out| {
            (self.api.fol_rt_run_input)(
                program.as_ptr(),
                program.len() as u64,
                &header(&args),
                input.as_ptr(),
                input.len() as u64,
                out,
            )
        })
    }

    fn spawn(&self, program: impl AsRef<[u8]>, args: &[&[u8]]) -> i64 {
        let (program, args) = (program.as_ref(), strs(args));
        (self.api.fol_rt_child_spawn)(program.as_ptr(), program.len() as u64, &header(&args))
    }

    fn spawn_io(&self, program: &str, args: &[&[u8]], streams: &[i64]) -> i64 {
        let args = strs(args);
        (self.api.fol_rt_child_spawn_io)(
            program.as_ptr(),
            program.len() as u64,
            &header(&args),
            &header(streams),
        )
    }

    fn wait(&self, handle: i64) -> Vec<i64> {
        ints(|out| (self.api.fol_rt_child_wait_info)(handle, 1, out))
    }

    fn poll(&self, handles: &[i64], events: &[i64], timeout: i64) -> Vec<i64> {
        ints(|out| (self.api.fol_rt_fd_poll)(&header(handles), &header(events), timeout, out))
    }

    fn ioctl(&self, handle: i64, request: i64, bytes: &[u8]) -> (Text, i64) {
        let result =
            raw_bytes(|out| (self.api.fol_rt_fd_ioctl)(handle, request, &header(bytes), out));
        (result, (self.api.fol_rt_fd_ioctl_rc)())
    }

    /// Every entry below the root with its type, mode, size and contents. A
    /// link counts by the text it holds.
    fn tree(&self, label: &str) {
        let mut lines = Vec::new();
        list_tree(&self.root, &self.root, &mut lines);
        lines.sort();
        for line in lines {
            self.note(label, line);
        }
    }
}

fn list_tree(root: &Path, directory: &Path, lines: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).expect("entry metadata");
        let name = path.strip_prefix(root).expect("entry below root");
        let contents = if meta.is_file() {
            std::fs::read(&path).map_or(1, |bytes| digest(&bytes))
        } else if meta.is_symlink() {
            let target = std::fs::read_link(&path).expect("link target");
            digest(
                target
                    .strip_prefix(root)
                    .unwrap_or(&target)
                    .as_os_str()
                    .as_bytes(),
            )
        } else {
            0
        };
        let size = if meta.is_file() { meta.len() } else { 0 };
        lines.push(format!(
            "{} {:o} {size} {contents:x}",
            name.as_os_str().as_bytes().escape_ascii(),
            meta.mode()
        ));
        if meta.is_dir() {
            list_tree(root, &path, lines);
        }
    }
}

/// Fills a directory with the entries the file scenarios work on.
fn populate(root: &Path) {
    use std::os::unix::fs::symlink;

    let file = |name: &[u8], contents: &[u8], mode: u32| {
        let path = root.join(OsStr::from_bytes(name));
        std::fs::write(&path, contents).expect("fixture file");
        let file = std::fs::File::options()
            .write(true)
            .open(&path)
            .expect("fixture file");
        let time = SystemTime::UNIX_EPOCH + Duration::new(1_234_567_890, 987_654_321);
        file.set_modified(time).expect("fixture time");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("mode");
    };
    for directory in ["dir", "dir/sub", "gone", "bin", "closed"] {
        std::fs::create_dir_all(root.join(directory)).expect("fixture directory");
    }
    std::fs::create_dir(root.join(OsStr::from_bytes(b"dir\xff"))).expect("fixture directory");
    for directory in [&b"dir"[..], b"dir/sub", b"gone", b"bin", b"dir\xff"] {
        let path = root.join(OsStr::from_bytes(directory));
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }
    file(b"plain", "plain text é\n".as_bytes(), 0o640);
    file(b"empty", b"", 0o644);
    file(
        b"broken",
        b"ab\xff\xc3(\xf0\x9f\x98\xe2\x82\xacend\xe2",
        0o600,
    );
    file(b"big", &noise(3_000_001), 0o644);
    file(b"exact", &noise(65536), 0o444);
    file(b"dir/inner", b"inner", 0o644);
    file(b"bad\xffname", b"raw name", 0o644);
    file("bad\u{fffd}name".as_bytes(), b"replaced name", 0o644);
    file("n\u{e4}me \u{65e5}".as_bytes(), b"unicode name", 0o644);
    file(b"locked", b"secret", 0o000);
    file(b"bin/tool", b"#!/bin/sh\necho tool $#; exit 5\n", 0o755);
    file(b"bin/denied", b"#!/bin/sh\necho denied\n", 0o644);
    file(b"script", b"echo script \"$1\"; exit 4\n", 0o755);
    file(b"bad_interpreter", b"#!/no/such/interpreter\n", 0o755);
    symlink("plain", root.join("link")).expect("link");
    symlink("dir", root.join("dirlink")).expect("link");
    symlink("nowhere", root.join("dangling")).expect("link");
    symlink("loop", root.join("loop")).expect("link");
    let fifo = cstring(root.join("fifo").as_os_str().as_bytes());
    assert_eq!(unsafe { mkfifo(fifo.as_ptr(), 0o600) }, 0);
    std::fs::set_permissions(root.join("closed"), std::fs::Permissions::from_mode(0o000))
        .expect("mode");
}

/// Names covering ordinary, missing, special and unrepresentable paths.
fn odd_names() -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = [
        &b"plain"[..],
        b"empty",
        b"broken",
        b"big",
        b"exact",
        b"dir",
        b"dir/",
        b"dir/inner",
        b"dir/../plain",
        b"gone",
        b"link",
        b"dirlink",
        b"dangling",
        b"loop",
        b"locked",
        b"closed/x",
        b"missing",
        b"missing/deep",
        b"plain/under",
        b"bad\xffname",
        b"nul\0name",
    ]
    .iter()
    .map(|name| name.to_vec())
    .collect();
    names.push("n\u{e4}me \u{65e5}".into());
    names.push(vec![b'n'; 255]);
    names.push(vec![b'n'; 256]);
    names.push(b"d/".repeat(2100));
    names
}

fn file_queries(c: &Case) {
    let a = &c.api;
    let mut paths: Vec<Vec<u8>> = odd_names().iter().map(|name| c.path(name)).collect();
    paths.extend([
        b"".to_vec(),
        b"/".to_vec(),
        b"/dev/null".to_vec(),
        c.path("fifo"),
    ]);
    for path in &paths {
        let name = path.strip_prefix(c.root.as_os_str().as_bytes());
        let name = name.unwrap_or(path);
        c.note("path", (name.len(), Text(name.to_vec())));
        c.seen("exists", on(a.fol_rt_file_exists, path));
        c.seen("is_dir", on(a.fol_rt_is_dir, path));
        c.seen("is_file", on(a.fol_rt_is_file, path));
        c.seen("is_link", on(a.fol_rt_file_is_link, path));
        if path == b"/" {
            let meta = std::fs::metadata("/").expect("root directory");
            let time = meta.mtime() * 1000 + meta.mtime_nsec() / 1_000_000;
            c.size(path);
            c.same("mtime", on(a.fol_rt_file_mtime, path), time);
        } else if !path.ends_with(b"dir") && !path.ends_with(b"dir/") {
            c.size(path);
            c.seen(
                "mtime",
                on(a.fol_rt_file_mtime, path).min(1_300_000_000_000),
            );
        }
        if path.ends_with(b"fifo") {
            continue;
        }
        let (ok, text) =
            take_str(|out| (a.fol_rt_read_file)(path.as_ptr(), path.len() as u64, out));
        c.seen("read_file", (ok, text));
        let (ok, bytes) =
            take_vec::<u8, _>(|out| (a.fol_rt_read_bytes)(path.as_ptr(), path.len() as u64, out));
        c.seen("read_bytes", (ok, Text(bytes)));
    }
    let version = std::fs::read("/proc/version").expect("kernel version");
    c.same(
        "proc",
        take_str(|out| (a.fol_rt_read_file)(b"/proc/version".as_ptr(), 13, out)),
        (1, Some(Text(version))),
    );
    c.seen("null", (a.fol_rt_file_exists)(std::ptr::null(), 0));
    c.seen("null", (a.fol_rt_file_size)(std::ptr::null(), 9));
}

fn file_changes(c: &Case) {
    let a = &c.api;
    for name in odd_names() {
        let path = c.path(&name);
        c.note("path", Text(name.clone()));
        c.seen("append", on2(a.fol_rt_append_file, &path, "tail"));
        c.seen("append", on2(a.fol_rt_append_file, &path, b"\xff\0"));
        c.seen("write", on2(a.fol_rt_write_file, &path, "written"));
        let bytes = noise(1000);
        c.seen(
            "write_bytes",
            (a.fol_rt_write_bytes)(path.as_ptr(), path.len() as u64, &header(&bytes)),
        );
        c.seen("copy to", on2(a.fol_rt_copy_file, c.path("exact"), &path));
        c.seen(
            "copy from",
            on2(a.fol_rt_copy_file, &path, c.path("copied")),
        );
        c.seen("rename", on2(a.fol_rt_rename_file, &path, c.path("moved")));
        c.seen(
            "rename back",
            on2(a.fol_rt_rename_file, c.path("moved"), &path),
        );
        c.seen("make_dir", on(a.fol_rt_make_dir, &path));
        c.seen(
            "make_dir deep",
            on(a.fol_rt_make_dir, [&path[..], b"/one/two"].concat()),
        );
        c.seen("write", on2(a.fol_rt_write_file, &path, "written"));
        let bytes = noise(1000);
        c.seen(
            "write_bytes",
            (a.fol_rt_write_bytes)(path.as_ptr(), path.len() as u64, &header(&bytes)),
        );
        c.tree("tree");
        c.seen("remove", on(a.fol_rt_remove_file, &path));
        c.seen("remove again", on(a.fol_rt_remove_file, &path));
    }
    let big = noise(5_000_003);
    let path = c.path("large");
    c.seen(
        "append",
        on2(a.fol_rt_append_file, &path, "x".repeat(4_000_001)),
    );
    c.seen(
        "write_bytes",
        (a.fol_rt_write_bytes)(path.as_ptr(), path.len() as u64, &header(&big)),
    );
    c.seen("copy", on2(a.fol_rt_copy_file, &path, c.path("twin")));
    c.seen("copy to itself", on2(a.fol_rt_copy_file, &path, &path));
    c.seen(
        "copy dir",
        on2(a.fol_rt_copy_file, c.path("dir"), c.path("x")),
    );
    c.seen(
        "copy device",
        on2(a.fol_rt_copy_file, "/dev/null", c.path("x")),
    );
    c.seen(
        "copy proc",
        on2(a.fol_rt_copy_file, "/proc/version", c.path("version")),
    );
    let copied = std::fs::read(c.root.join("version")).expect("copied version");
    let version = std::fs::read("/proc/version").expect("kernel version");
    c.note("copied", copied == version);
    std::fs::remove_file(c.root.join("version")).expect("remove copy");
    c.seen("full device", on2(a.fol_rt_append_file, "/dev/full", "x"));
    c.seen("full device", on2(a.fol_rt_write_file, "/dev/full", "x"));
    c.seen(
        "copy to full",
        on2(a.fol_rt_copy_file, c.path("exact"), "/dev/full"),
    );
    c.seen("make_dir", on(a.fol_rt_make_dir, ""));
    c.seen("remove dir", on(a.fol_rt_remove_file, c.path("dir")));
    c.tree("end");
}

/// What the standard library knows of a file, in the runtime's order.
fn facts(meta: &std::fs::Metadata) -> Vec<i64> {
    let nanoseconds = |seconds: i64, rest: i64| seconds * 1_000_000_000 + rest;
    vec![
        meta.dev() as i64,
        meta.ino() as i64,
        meta.mode().into(),
        meta.nlink() as i64,
        meta.uid().into(),
        meta.gid().into(),
        meta.rdev() as i64,
        meta.size() as i64,
        meta.blksize() as i64,
        meta.blocks() as i64,
        nanoseconds(meta.atime(), meta.atime_nsec()),
        nanoseconds(meta.mtime(), meta.mtime_nsec()),
        nanoseconds(meta.ctime(), meta.ctime_nsec()),
    ]
}

/// The C library's facts of the file system that holds a path.
fn volume(path: &[u8]) -> Vec<i64> {
    let mut facts = [0u64; 16];
    let path = CString::new(path).ok();
    let found = path.is_some_and(|path| unsafe { statvfs(path.as_ptr(), &mut facts) } == 0);
    facts[..if found { 8 } else { 0 }]
        .iter()
        .map(|fact| *fact as i64)
        .collect()
}

fn file_metadata(c: &Case) {
    let a = &c.api;
    for name in odd_names() {
        let path = c.shared.join(OsStr::from_bytes(&name));
        let path = path.as_os_str().as_bytes();
        let real = String::from_utf8_lossy(path);
        let real = real.as_ref();
        for follow in [0, 1, 2] {
            let stat =
                ints(|out| (a.fol_rt_file_stat)(path.as_ptr(), path.len() as u64, follow, out));
            let meta = if follow == 0 {
                std::fs::symlink_metadata(real)
            } else {
                std::fs::metadata(real)
            };
            c.same("stat", stat, meta.map_or(Vec::new(), |meta| facts(&meta)));
        }
        let meta = std::fs::metadata(real).ok();
        let size = meta.as_ref().map_or(-1, |meta| meta.size() as i64);
        c.same("size", on(a.fol_rt_file_size, path), size);
        let time = meta.map_or(-1, |meta| {
            meta.mtime() * 1000 + meta.mtime_nsec() / 1_000_000
        });
        c.same("mtime", on(a.fol_rt_file_mtime, path), time);
        // Free space moves, unlike the first facts.
        let found = ints(|out| (a.fol_rt_fs_statvfs)(path.as_ptr(), path.len() as u64, out));
        let (mut found, mut known) = (found, volume(real.as_bytes()));
        c.note("statvfs", (found.len(), known.len()));
        found.truncate(3);
        known.truncate(3);
        c.same("statvfs", found, known);
    }
    // Free space moves, so it only has to agree in one of many attempts.
    let agrees = (0..500)
        .any(|_| ints(|out| (a.fol_rt_fs_statvfs)(b"/tmp".as_ptr(), 4, out)) == volume(b"/tmp"));
    c.note("free space agrees", agrees);
    let me = std::fs::metadata(c.root.join("plain")).expect("metadata");
    for (owner, uid, gid) in [
        ("none", -1, -1),
        ("own", i64::from(me.uid()), i64::from(me.gid())),
        ("root", 0, 0),
        ("negative", -2, 0),
        ("large group", 0, 1 << 32),
        ("largest", i64::from(u32::MAX), -1),
    ] {
        for name in ["plain", "link", "dangling", "missing"] {
            for follow in [0, 1] {
                let path = c.path(name);
                let result =
                    (a.fol_rt_file_chown)(path.as_ptr(), path.len() as u64, uid, gid, follow);
                c.seen("chown", (owner, name, follow, result));
            }
        }
    }
}

fn directories(c: &Case) {
    let a = &c.api;
    let current = || take_str(|out| (a.fol_rt_current_dir)(out)).1;
    std::env::set_current_dir(&c.root).expect("enter root");
    c.seen("current", current());
    c.seen("relative", on2(a.fol_rt_append_file, "plain", "more"));
    c.seen("relative dir", on(a.fol_rt_make_dir, "new/one/two"));
    c.seen(
        "relative dir",
        on(a.fol_rt_make_dir, "./new//one/../three/"),
    );
    std::env::set_current_dir(c.root.join(OsStr::from_bytes(b"dir\xff"))).expect("enter");
    c.seen("current raw", current());
    std::env::set_current_dir(c.root.join("gone")).expect("enter");
    std::fs::remove_dir(c.root.join("gone")).expect("remove");
    c.seen("current gone", current());
    std::env::set_current_dir(&c.root).expect("enter root");
    for _ in 0..25 {
        std::fs::create_dir("d".repeat(200)).expect("deep directory");
        std::env::set_current_dir("d".repeat(200)).expect("enter");
    }
    let below = current().and_then(|text| {
        let rest = text.0.strip_prefix(c.root.as_os_str().as_bytes())?;
        Some(Text(rest.to_vec()))
    });
    c.seen("current deep", below);
    std::env::set_current_dir(&c.root).expect("enter root");
    for value in [
        Some(&b"/some/where"[..]),
        Some(b""),
        Some(b"bad\xff"),
        Some(b"rel/"),
        None,
    ] {
        for name in ["HOME", "TMPDIR"] {
            put_env(name, value);
        }
        c.seen("home", take_str(|out| (a.fol_rt_home_dir)(out)).1);
        c.seen("temp", take_str(|out| (a.fol_rt_temp_dir)(out)).1);
    }
    put_env("TMPDIR", Some(&c.path("dir")));
    let inside = c.path("dir");
    for (dir, prefix) in [
        (&inside[..], &b"pre-"[..]),
        (b"", b"env"),
        (&inside, b""),
        (&inside, b"sub/x"),
        (&inside, b"no/x"),
        (b"/no/such/place", b"x"),
        (&inside, b"n\0l"),
        (b"new", "\u{e9}".as_bytes()),
        (b"new/", b"slash"),
        (&inside, &c.path("absolute")),
        (&inside, &[b'p'; 300]),
    ] {
        let (_, name) = take_str(|out| {
            (a.fol_rt_temp_file_in)(
                dir.as_ptr(),
                dir.len() as u64,
                prefix.as_ptr(),
                prefix.len() as u64,
                out,
            )
        });
        let name = name.expect("temporary name").0;
        // The name ends in the process, the attempt and the time.
        let mut parts = name.rsplitn(3, |byte| *byte == b'-');
        let clock = parts
            .next()
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit));
        let attempt = parts.next().map(|part| Text(part.to_vec()));
        let process = std::process::id().to_string();
        let start = parts.next().map(|part| {
            let own = part.ends_with(process.as_bytes());
            (
                own,
                Text(part[..part.len() - process.len() * usize::from(own)].to_vec()),
            )
        });
        let mode = std::fs::metadata(OsStr::from_bytes(&name)).map_or(0, |meta| meta.mode());
        c.seen("temp file", (clock, attempt, start, mode));
    }
}

fn locks(c: &Case) {
    let a = &c.api;
    let lock = |handle, exclusive, wait| (a.fol_rt_file_lock)(handle, exclusive, wait);
    let (first, second) = (c.open("plain", 0), c.open("plain", 0));
    c.seen("exclusive", lock(first, 1, 0));
    c.seen("conflict", lock(second, 1, 0));
    c.seen("conflict", lock(second, 0, 0));
    c.seen("shared", lock(first, 0, 1));
    c.seen("shared", lock(second, 0, 0));
    c.seen("upgrade", lock(second, 1, 0));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(80));
            (a.fol_rt_file_close)(first)
        });
        let start = Instant::now();
        c.seen("waited", lock(second, 1, 1));
        c.note("time passed", start.elapsed() >= Duration::from_millis(60));
    });
    let [reader, writer] = c.pipe();
    let clock = (a.fol_rt_timerfd_open)(1);
    for handle in [reader, first, clock, 0, 1, -1, 999, i64::MIN, i64::MAX] {
        c.seen("handle", lock(handle, 1, 0));
    }
    for handle in [second, writer, reader, reader] {
        c.seen("close", (a.fol_rt_file_close)(handle));
    }
    c.seen("close", (a.fol_rt_fd_close)(clock));
    for (name, mode) in [
        ("plain", 4),
        ("plain", -1),
        ("missing", 0),
        ("dir", 1),
        ("locked", 0),
    ] {
        c.seen("open", c.open(name, mode));
    }
}

fn inotify(c: &Case) {
    let a = &c.api;
    let watcher = c.adopt(unsafe { inotify_init1(0o2004000) });
    let watch = |handle, name: &[u8], mask| {
        let path = c.path(name);
        (a.fol_rt_inotify_watch)(handle, path.as_ptr(), path.len() as u64, mask)
    };
    c.seen("watch", watch(watcher, b"dir", 0x100));
    c.seen("watch again", watch(watcher, b"dir", 0x300));
    c.seen("watch file", watch(watcher, b"plain", 2));
    std::fs::write(c.root.join("dir/created"), b"").expect("create");
    std::fs::write(c.root.join("plain"), b"changed").expect("change");
    c.seen("ready", c.poll(&[watcher], &[1], 1000));
    c.note("events", drain(c.raw(watcher)));
    for (handle, name, mask) in [
        (watcher, &b"missing"[..], 2),
        (watcher, b"n\0l", 2),
        (watcher, b"dir", -1),
        (watcher, b"dir", 0),
        (watcher, b"dir", 1 << 32),
        (watcher, b"closed/x", 2),
        (0, b"dir", 2),
        (999, b"dir", 2),
    ] {
        c.seen("refused", watch(handle, name, mask));
    }
    let plain = c.open("plain", 0);
    c.seen("not a watcher", watch(plain, b"dir", 2));
    c.seen("close", (a.fol_rt_fd_close)(watcher));
    c.seen("closed", watch(watcher, b"dir", 2));
    (a.fol_rt_fd_close)(plain);
}

fn mappings(c: &Case) {
    let a = &c.api;
    let file = c.open("big", 3);
    let readable = c.open("big", 0);
    for (handle, offset, length, prot, shared) in [
        (file, -1, 1, 3, 1),
        (file, 0, 0, 3, 1),
        (file, 0, -5, 3, 1),
        (file, 0, 10, 0, 1),
        (file, 0, 10, 4, 1),
        (file, 0, 10, -1, 1),
        (file, 7, 10, 3, 1),
        (file, 0, i64::MAX, 3, 1),
        (999, 0, 10, 3, 1),
        (readable, 0, 10, 3, 1),
    ] {
        let map = (a.fol_rt_mmap_open)(handle, offset, length, prot, shared);
        c.seen("refused", (offset, length, prot, map));
    }
    const LEN: i64 = 40_002;
    let shared = (a.fol_rt_mmap_open)(file, 4096, LEN, 3, 1);
    c.seen("shared", shared);
    let private = (a.fol_rt_mmap_open)(readable, 0, LEN, 3, 0);
    c.seen("private", private);
    let fixed = (a.fol_rt_mmap_open)(readable, 0, LEN, 1, 1);
    c.seen("read only", fixed);
    let mut rng = Rng(7);
    let contents = || {
        let bytes = std::fs::read(c.root.join("big")).expect("mapped file");
        digest(&bytes[4000..4096 + LEN as usize + 100])
    };
    let extremes = [1 - i64::MAX, -1, 0, 1, i64::MAX, 1 << 62, 1 << 32, 1 << 61];
    for round in 0..1500 {
        let mut place = [
            1 + rng.below(110),
            rng.below(130) - 20,
            rng.below(130) - 20,
            rng.below(60) - 4,
            rng.below(60) - 4,
        ];
        if round % 5 == 0 {
            place[rng.below(5) as usize] = extremes[rng.below(8) as usize];
        }
        let [stride, x, y, w, h] = place;
        let map = if round % 50 == 0 {
            [fixed, 999, 0, private][round / 50 % 4]
        } else {
            shared
        };
        let value = rng.next() as i64;
        c.seen(
            "fill",
            (
                place,
                (a.fol_rt_mmap_fill_rect_u32)(map, stride, x, y, w, h, value),
            ),
        );
        c.note("filled", contents());
        // Coverage with fully clear and fully set runs, and at times too short.
        let area = w.clamp(0, 100) * h.clamp(0, 100);
        let short = i64::from(round % 9 == 0);
        let alpha: Vec<u8> = (0..(area - short).max(0))
            .map(|index| match (index / 7) % 4 {
                0 => 0,
                1 => 255,
                _ => rng.next() as u8,
            })
            .collect();
        let (fg, bg) = (rng.next() as i64, rng.next() as i64);
        let result = (a.fol_rt_mmap_blit_alpha)(map, stride, x, y, w, h, &header(&alpha), fg, bg);
        c.seen("blit", (place, result));
        c.note("blitted", contents());
    }
    for map in [shared, private, fixed, shared, 0, -1] {
        c.seen("close", (a.fol_rt_mmap_close)(map));
    }
    c.seen(
        "closed",
        (a.fol_rt_mmap_fill_rect_u32)(shared, 1, 0, 0, 1, 1, 1),
    );
    (a.fol_rt_file_close)(file);
    (a.fol_rt_file_close)(readable);
}

fn environment(c: &Case) {
    let a = &c.api;
    let from_c = |name: &str| {
        let value = unsafe { getenv(cstring(name).as_ptr()) };
        (!value.is_null()).then(|| Text(unsafe { CStr::from_ptr(value) }.to_bytes().to_vec()))
    };
    let lookup =
        |name: &[u8]| take_str(|out| (a.fol_rt_env_var)(name.as_ptr(), name.len() as u64, out));
    let long = "v".repeat(300_000);
    for name in [
        &b"FOL_T"[..],
        b"",
        b"A=B",
        b"=A",
        b"A\0B",
        "FOL_\u{e9}".as_bytes(),
        b"FOL_\xff",
    ] {
        c.note("name", Text(name.to_vec()));
        c.seen("absent", lookup(name));
        for value in [
            &b"value"[..],
            b"",
            b"a\0b",
            b"bad\xff",
            b"x=y",
            long.as_bytes(),
        ] {
            c.seen("set", on2(a.fol_rt_set_env_var, name, value));
            c.seen("get", lookup(name));
            c.note("C view", from_c("FOL_T"));
            c.note(
                "std view",
                std::env::var_os("FOL_T").map(|v| Text(v.as_bytes().to_vec())),
            );
        }
        c.seen("unset", on(a.fol_rt_unset_env_var, name));
        c.seen("unset again", on(a.fol_rt_unset_env_var, name));
        c.seen("gone", lookup(name));
        c.note("C view", from_c("FOL_T"));
    }
    put_env("FOL_C", Some(b"from C \xff\xfe"));
    c.seen("set by C", lookup(b"FOL_C"));
    c.note("child", c.capture("sh", &[b"-c", b"echo \"$FOL_C\""]));
    put_env("FOL_C", None);
    c.seen("removed by C", lookup(b"FOL_C"));
    std::thread::scope(|scope| {
        let agree: Vec<_> = (0..8)
            .map(|index| {
                scope.spawn(move || {
                    let name = format!("FOL_THREAD_{index}");
                    (0..500).all(|round| {
                        let value = format!("{index}:{round}:{}", "p".repeat(round % 90));
                        on2(a.fol_rt_set_env_var, &name, &value);
                        let read = take_str(|out| {
                            (a.fol_rt_env_var)(name.as_ptr(), name.len() as u64, out)
                        });
                        read == (1, Some(Text(value.into_bytes())))
                    })
                })
            })
            .collect();
        for thread in agree {
            c.note("threads agree", thread.join().expect("thread"));
        }
    });
}

fn arguments(c: &Case) {
    let a = &c.api;
    c.seen("count", (a.fol_rt_arg_count)());
    let program = std::env::args_os().next().expect("program");
    c.same(
        "program",
        take_str(|out| (a.fol_rt_arg_program)(out)).1,
        Some(Text(program.as_bytes().to_vec())),
    );
    for index in [0, 1, 2, 3, 4, 5, 99, -1, i64::MIN, i64::MAX] {
        c.seen("argument", take_str(|out| (a.fol_rt_arg_at)(index, out)));
    }
    c.note(
        "process",
        (a.fol_rt_process_id)() == i64::from(std::process::id()),
    );
    let processors = std::thread::available_parallelism().expect("processors");
    c.same(
        "processors",
        (a.fol_rt_cpu_count)(),
        processors.get() as i64,
    );
    for children in [0, 1, 2] {
        c.status("true", &[]);
        let ours = ints(|out| (a.fol_rt_sys_getrusage)(children, out));
        let mut usage = [0i64; 18];
        unsafe { getrusage(-c_int::from(children != 0), &mut usage) };
        let theirs = [
            usage[0] * 1_000_000 + usage[1],
            usage[2] * 1_000_000 + usage[3],
            usage[4],
            usage[8],
            usage[9],
        ];
        let close: Vec<bool> = ours
            .iter()
            .zip(&theirs)
            .map(|(left, right)| (left - right).abs() <= 200_000)
            .collect();
        c.seen("usage", (close, ours[2] == theirs[2] || children == 0));
    }
}

fn exits(c: &Case, code: i64) -> ! {
    extern "C" fn farewell() {
        send_all(1, b"atexit ran\n");
    }
    unsafe { atexit(farewell) };
    (c.api.fol_rt_write_str)(b"before".as_ptr(), 6);
    (c.api.fol_rt_exit_process)(code)
}

/// Program names covering every way a program can fail to start.
fn programs(c: &Case) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = [
        "script",
        "bin/tool",
        "bin/denied",
        "bad_interpreter",
        "dir",
        "missing",
        "plain/x",
        "plain",
    ]
    .iter()
    .map(|name| c.path(name))
    .collect();
    names.extend(
        [
            &b"tool"[..],
            b"denied",
            b"true",
            b"false",
            b"",
            b"n\0l",
            b"fol-no-such-program",
            b"./script",
        ]
        .iter()
        .map(|name| name.to_vec()),
    );
    names.push(vec![b'p'; 300]);
    names
}

fn runs(c: &Case) {
    let a = &c.api;
    std::env::set_current_dir(&c.root).expect("enter root");
    let old = std::env::var("PATH").expect("PATH");
    let root = c.root.to_str().expect("utf-8 root");
    for path in [
        old.clone(),
        format!("{root}/closed:{root}/bin::/no/such:{old}"),
        format!("{root}/plain:{old}:{root}/bin"),
        String::new(),
    ] {
        on2(a.fol_rt_set_env_var, "PATH", &path);
        for program in programs(c) {
            c.seen("status", c.status(&program, &[b"one", b"t w o"]));
            c.seen("capture", c.capture(&program, &[b"one", b"t w o"]));
            let child = c.spawn(&program, &[b"x"]);
            c.seen("spawn", child);
            c.seen("wait", c.wait(child));
        }
        c.seen("shell", on(a.fol_rt_shell, "exit 3"));
    }
    on2(a.fol_rt_set_env_var, "PATH", &old);
    let mut limit = [0u64; 2];
    unsafe { getrlimit(7, &mut limit) };
    put_env("FOL_LIMIT", Some(limit[0].to_string().as_bytes()));
    for script in [
        &b"exit 0"[..],
        b"exit 255",
        b"kill -KILL $$",
        b"kill -TERM $$",
        b"echo out; echo err >&2; exit 7",
        b"no-such-command-here 2>message; code=$?; test -s message && echo complaint >&2; exit $code",
        b"",
        b"sh -c 'syntax ( error' 2>message; code=$?; test -s message && echo complaint >&2; exit $code",
        b"printf 'a\\377b\\000c'",
        b"echo n\0l",
        b"printf '%s' '\xc3\xa9 \xff'",
        b"head -c 3000000 /dev/zero | tr '\\0' x",
        b"grep -E '^Sig(Blk|Ign|Cgt)' /proc/self/status; ls /proc/self/fd | wc -l; \
          test \"$(ulimit -n)\" = \"$FOL_LIMIT\" && echo same limit",
    ] {
        c.note("script", Text(script.to_vec()));
        c.seen("shell", on(a.fol_rt_shell, script));
        c.seen(
            "shell_out",
            take_str(|out| (a.fol_rt_shell_out)(script.as_ptr(), script.len() as u64, out)).1,
        );
        c.seen("capture", c.capture("sh", &[b"-c", script]));
        c.seen("input", c.input("sh", &[b"-c", script], b"unused"));
    }
    let args: Vec<Vec<u8>> = (0..3000)
        .map(|i| format!("{i:>100}").into_bytes())
        .collect();
    let args: Vec<&[u8]> = args.iter().map(|arg| &arg[..]).collect();
    c.seen("many arguments", c.capture("echo", &args));
    c.seen(
        "odd arguments",
        c.capture(
            "printf",
            &[
                b"[%s]",
                b"",
                b"a b",
                b"$HOME",
                b"'\"",
                b"\xff\xc3\xa9",
                b"\n",
            ],
        ),
    );
    c.seen("nul argument", c.capture("echo", &[b"a\0b"]));
    c.seen("nul argument", c.status("echo", &[b"a\0b"]));
    c.seen("nul argument", c.spawn("echo", &[b"a\0b"]));
    c.seen("huge argument", c.spawn("echo", &[&[b'x'; 200_000]]));
    c.seen("huge argument", c.capture("echo", &[&[b'x'; 200_000]]));
}

fn feeds(c: &Case) {
    let big = noise(3_000_000);
    let text = "text \u{e9} ".repeat(300_000);
    for (label, script, input) in [
        ("echo back", "cat", text.as_bytes()),
        ("binary", "cat", &big[..]),
        ("both ways", "tee /dev/stderr", text.as_bytes()),
        ("closed early", "head -c 10", text.as_bytes()),
        ("ignored", "exit 9", text.as_bytes()),
        (
            "ignored but alive",
            "exec <&-; sleep 0.1; echo late; exit 8",
            text.as_bytes(),
        ),
        ("empty", "cat; echo end", b""),
        (
            "errors first",
            "yes | head -c 500000 >&2; wc -c",
            text.as_bytes(),
        ),
        ("killed", "read x; kill -9 $$", b"line\n"),
        ("left open", "sleep 0.2 & cat", b"abc"),
    ] {
        c.seen(label, c.input("sh", &[b"-c", script.as_bytes()], input));
        c.seen(
            label,
            c.input(
                "sh",
                &[b"-c", script.as_bytes()],
                &input[..input.len().min(100)],
            ),
        );
    }
    c.seen("missing", c.input("fol-no-such-program", &[], b"x"));
    c.seen("denied", c.input("/", &[], b"x"));
}

fn children(c: &Case) {
    let a = &c.api;
    let info = |handle, block| ints(|out| (a.fol_rt_child_wait_info)(handle, block, out));
    let slow = c.spawn("sh", &[b"-c", b"sleep 0.2; exit 6"]);
    c.seen("running", info(slow, 0));
    c.seen("exited", info(slow, 1));
    c.seen("again", info(slow, 1));
    c.seen("again", info(slow, 0));
    let quick = c.spawn("sh", &[b"-c", b"kill -HUP $$"]);
    let ended = (0..2000).find_map(|_| {
        std::thread::sleep(Duration::from_millis(5));
        Some(info(quick, 0)).filter(|state| state[0] != 0)
    });
    c.seen("signalled", ended);
    for handle in [0, -1, 999, i64::MIN, i64::MAX] {
        c.seen("unknown", info(handle, 1));
    }
    let shared = c.spawn("sh", &[b"-c", b"sleep 0.3; exit 2"]);
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| ints(|out| (a.fol_rt_child_wait_info)(shared, 1, out)));
        std::thread::sleep(Duration::from_millis(100));
        c.seen("second waiter", info(shared, 1));
        c.seen("second waiter", info(shared, 0));
        c.note("first waiter", waiter.join().expect("waiter"));
    });
    c.seen("after both", info(shared, 0));

    let [reader, writer] = c.pipe();
    let source = c.open("plain", 0);
    let sink = c.open("sink", 1);
    let child = c.spawn_io(
        "sh",
        &[b"-c", b"cat; echo oops >&2"],
        &[source, writer, sink],
    );
    c.seen("spawn_io", child);
    c.seen("close", (a.fol_rt_file_close)(writer));
    c.note("piped", drain(c.raw(reader)));
    c.seen("exited", c.wait(child));
    c.note("sink", std::fs::read(c.root.join("sink")).map(Text).ok());
    let timer = (a.fol_rt_timerfd_open)(1);
    for streams in [
        &[-1, -1, -1][..],
        &[0, 0, 0],
        &[0, 0],
        &[],
        &[0, 0, 0, 0],
        &[-2, 0, 0],
        &[0, 999, 0],
        &[0, 0, timer],
        &[source, source, source],
    ] {
        let child = c.spawn_io(
            "sh",
            &[b"-c", b"cat; echo to stdout; echo to stderr >&2"],
            streams,
        );
        c.seen("streams", (streams, child));
        c.seen("exited", c.wait(child));
    }
    c.seen(
        "missing",
        c.spawn_io("fol-no-such-program", &[], &[-1, -1, -1]),
    );
    for handle in [reader, source, sink] {
        (a.fol_rt_file_close)(handle);
    }

    // Children started from many threads all report their own status.
    std::thread::scope(|scope| {
        let agree: Vec<_> = (0..8)
            .map(|thread| {
                scope.spawn(move || {
                    (0..15).all(|round| {
                        let code = thread * 16 + round;
                        let script = format!("exit {code}");
                        let args = strs(&["-c", &script]);
                        let child = (a.fol_rt_child_spawn)(b"sh".as_ptr(), 2, &header(&args));
                        ints(|out| (a.fol_rt_child_wait_info)(child, 1, out)) == [1, code]
                    })
                })
            })
            .collect();
        for thread in agree {
            c.note("threads agree", thread.join().expect("thread"));
        }
    });
    (a.fol_rt_fd_close)(timer);
}

struct Launch<'a> {
    program: &'a [u8],
    args: &'a [&'a [u8]],
    cwd: &'a [u8],
    env: &'a [&'a [u8]],
    flags: i64,
}

fn extended_children(c: &Case) {
    let a = &c.api;
    std::env::set_current_dir(&c.root).expect("enter root");
    put_env("FOL_KEEP", Some(b"kept"));
    put_env("FOL_DROP", Some(b"dropped"));
    let bin = [b"PATH=", &c.path("bin")[..]].concat();
    let path = std::env::var("PATH").expect("PATH");
    let both = [&bin[..], b":", path.as_bytes()].concat();
    let show: &[&[u8]] = &[b"-c", b"pwd; env | grep ^FOL_ | grep -v FOL_RT | sort"];
    // Session and group leadership from the shell's own status line.
    let ids: &[&[u8]] = &[
        b"-c",
        b"read -r stat < /proc/$$/stat; set -- $stat; [ $5 = $1 ] && echo group; [ $6 = $1 ] && echo session; echo end",
    ];
    let dir = c.path("dir");
    let base = Launch {
        program: b"sh",
        args: show,
        cwd: b"",
        env: &[],
        flags: 0,
    };
    let launches = [
        Launch { ..base },
        Launch { cwd: &dir, ..base },
        Launch {
            cwd: b"dir",
            ..base
        },
        Launch {
            cwd: b"missing",
            ..base
        },
        Launch {
            cwd: b"plain",
            ..base
        },
        Launch {
            cwd: b"closed",
            ..base
        },
        Launch {
            cwd: b"n\0l",
            ..base
        },
        Launch {
            env: &[b"FOL_NEW=1", b"FOL_DROP", b"FOL_KEEP=x=y", b"", b"FOL_NONE"],
            ..base
        },
        Launch {
            env: &[b"FOL_NEW=1", b"FOL_NEW", b"FOL_NEW=2"],
            ..base
        },
        Launch {
            env: &[b"FOL_NEW=1", b"FOL_NEW=2", b"FOL_NEW"],
            ..base
        },
        Launch {
            env: &[b"=x"],
            ..base
        },
        Launch {
            env: &[b"FOL_NEW=a\0b"],
            ..base
        },
        Launch {
            program: b"printenv",
            args: &["FOL_\u{e9}".as_bytes()],
            env: &["FOL_\u{e9}=\u{65e5}".as_bytes()],
            ..base
        },
        Launch {
            program: b"/bin/sh",
            args: &[b"-c", b"echo ${FOL_KEEP-none} ${HOME-none}"],
            flags: 4,
            ..base
        },
        Launch {
            program: b"/bin/sh",
            args: &[b"-c", b"echo $FOL_A"],
            env: &[b"FOL_A=b"],
            flags: 4,
            ..base
        },
        Launch {
            args: &[b"-c", b"pwd; echo ${FOL_KEEP-none}"],
            flags: 4,
            ..base
        },
        Launch {
            program: b"tool",
            env: &[&bin],
            ..base
        },
        Launch {
            program: b"tool",
            env: &[&both],
            ..base
        },
        Launch {
            program: b"denied",
            env: &[&bin],
            ..base
        },
        Launch {
            program: b"script",
            env: &[b"PATH=."],
            ..base
        },
        Launch {
            program: b"./script",
            env: &[b"PATH=."],
            ..base
        },
        Launch {
            program: b"script",
            env: &[b"PATH=:/no/such"],
            ..base
        },
        Launch {
            program: b"script",
            env: &[b"PATH="],
            ..base
        },
        Launch {
            program: b"./script",
            cwd: b"dir",
            ..base
        },
        Launch {
            program: b"./script",
            flags: 1,
            ..base
        },
        Launch {
            program: b"./script",
            ..base
        },
        Launch {
            program: b"script",
            env: &[b"PATH=."],
            flags: 2,
            ..base
        },
        Launch {
            program: b"tool",
            env: &[b"PATH"],
            ..base
        },
        Launch { args: ids, ..base },
        Launch {
            args: ids,
            flags: 1,
            ..base
        },
        Launch {
            args: ids,
            flags: 2,
            ..base
        },
        Launch {
            args: ids,
            flags: 3,
            ..base
        },
        Launch {
            args: ids,
            flags: 7,
            ..base
        },
        Launch {
            args: ids,
            flags: 16,
            ..base
        },
        Launch {
            args: ids,
            flags: -8,
            ..base
        },
        Launch {
            program: b"missing",
            flags: 1,
            ..base
        },
        Launch {
            program: b"n\0l",
            ..base
        },
    ];
    for launch in launches {
        let [reader, writer] = c.pipe();
        let (args, env) = (strs(launch.args), strs(launch.env));
        let child = (a.fol_rt_child_spawn_ex)(
            launch.program.as_ptr(),
            launch.program.len() as u64,
            &header(&args),
            launch.cwd.as_ptr(),
            launch.cwd.len() as u64,
            &header(&env),
            &header(&[-1, writer, writer]),
            launch.flags,
        );
        c.seen(
            "spawn",
            (Text(launch.program.to_vec()), launch.flags, child),
        );
        (a.fol_rt_file_close)(writer);
        c.note("printed", drain(c.raw(reader)));
        c.seen("wait", c.wait(child));
        (a.fol_rt_file_close)(reader);
    }
    for streams in [&[0i64, 0][..], &[0, -3, 0], &[999, 0, 0], &[0, 0, 0]] {
        let args = strs(&["-c", "echo inherited"]);
        let child = (a.fol_rt_child_spawn_ex)(
            b"sh".as_ptr(),
            2,
            &header(&args),
            std::ptr::null(),
            0,
            std::ptr::null(),
            &header(streams),
            0,
        );
        c.seen("streams", (streams, child));
        c.seen("wait", c.wait(child));
    }
}

fn descriptors(c: &Case) {
    let a = &c.api;
    let [reader, writer] = c.pipe();
    c.seen("pipe", (reader, writer));
    send_all(c.raw(writer), b"12345");
    const FIONREAD: i64 = 0x541b;
    let zero = [0u8; 4];
    c.seen("pending", c.ioctl(reader, FIONREAD, &zero));
    for (handle, request, len) in [
        (reader, FIONREAD, 3),
        (reader, FIONREAD, 0),
        (reader, 0x5413, 8),
        (reader, 0x5413, 4),
        (reader, 0x5451, 0),
        (reader, 0x5450, 0),
        (reader, 0x5421, 4),
        (reader, 0x5401, 60),
        (reader, -1, 4),
        (reader, 1 << 32 | FIONREAD, 4),
        (999, FIONREAD, 4),
        (999, 1, 4),
    ] {
        c.seen("ioctl", (request, c.ioctl(handle, request, &vec![0; len])));
    }
    c.note("close on exec", unsafe { fcntl(c.raw(reader), 1) });
    c.seen("poll", c.poll(&[reader, writer], &[1, 4], -1));
    c.seen("poll", c.poll(&[reader, reader, writer], &[5, 0, -1], 0));
    c.seen("poll", c.poll(&[writer], &[1], 0));
    let start = Instant::now();
    c.seen("poll timeout", c.poll(&[writer], &[1], 60));
    c.seen("poll nothing", c.poll(&[], &[], 60));
    c.note("time passed", start.elapsed() >= Duration::from_millis(120));
    c.seen("poll nothing", c.poll(&[], &[], -1));
    c.seen("poll lengths", c.poll(&[reader], &[], 0));
    c.seen("poll unknown", c.poll(&[reader, 999], &[1, 1], 0));
    c.seen("poll standard", c.poll(&[1], &[4], 0));
    c.seen("close", (a.fol_rt_file_close)(writer));
    c.seen("poll hangup", c.poll(&[reader], &[0], 100));
    c.note("rest", drain(c.raw(reader)));
    c.seen("poll end", c.poll(&[reader], &[1], 100));
    c.seen("close", (a.fol_rt_fd_close)(reader));

    for monotonic in [0, 1, 2] {
        let timer = (a.fol_rt_timerfd_open)(monotonic);
        c.seen("timer", timer);
        let fd = c.raw(timer);
        let flags = unsafe { (fcntl(fd, 1), fcntl(fd, 3)) };
        let soon = [0, 0, 0, 30_000_000];
        unsafe { timerfd_settime(fd, 0, &soon, std::ptr::null_mut()) };
        c.seen("armed", (flags, c.poll(&[timer], &[1], 2000)));
        let mut ticks = [0u8; 8];
        let count = unsafe { read(fd, ticks.as_mut_ptr().cast(), 8) };
        c.note("ticks", (count, ticks));
        c.seen("close", (a.fol_rt_fd_close)(timer));
    }
    for fd in [-1, 0, 1, 2, 99_999, i64::MAX] {
        c.seen("adopt", (a.fol_rt_fd_adopt)(fd));
        c.seen("raw", (a.fol_rt_fd_raw)(-1 - fd));
        c.seen("close", (a.fol_rt_fd_close)(-1 - fd));
    }
    let adopted = c.adopt(unsafe { dup(1) });
    c.seen("adopted", unsafe { fcntl(c.raw(adopted), 1) });
    c.seen("close", (a.fol_rt_fd_close)(adopted));
    for handle in [0, 1, 2] {
        c.seen("standard", (a.fol_rt_fd_raw)(handle));
        c.seen("standard", (a.fol_rt_fd_close)(handle));
        c.seen("terminal", (a.fol_rt_tty_isatty)(handle));
    }
    for number in [0, 10, 65, -1, 9] {
        c.seen("trap", (a.fol_rt_signal_trap)(number));
    }
    unsafe { raise(10) };
    c.seen("signal", (a.fol_rt_signal_pending)());
    c.seen("no signal", (a.fol_rt_signal_pending)());
}

fn terminals(c: &Case) {
    let a = &c.api;
    for size in [
        [80, 24, 0, 0],
        [0, 0, 0, 0],
        [65535, 1, 640, 480],
        [-1, 1, 0, 0],
        [1, 65536, 0, 0],
        [1, 1, -1, 0],
        [1, 1, 0, 1 << 40],
    ] {
        let ends = ints(|out| (a.fol_rt_pty_open)(size[0], size[1], size[2], size[3], out));
        c.seen("pty", (size, &ends));
        c.seen("size", c.ioctl(ends[1], 0x5413, &[0; 8]));
        for end in ends {
            c.seen("terminal", (a.fol_rt_tty_isatty)(end));
            c.seen("close", (a.fol_rt_fd_close)(end));
        }
    }
    let ends = ints(|out| (a.fol_rt_pty_open)(80, 24, 0, 0, out));
    let [master, slave] = ends[..] else {
        panic!("no terminal")
    };
    let flags = |handle| unsafe { fcntl(c.raw(handle), 1) };
    c.note("close on exec", (flags(master), flags(slave)));
    for size in [
        [100, 30, 5, 6],
        [0, 0, 0, 0],
        [-1, 0, 0, 0],
        [0, 70_000, 0, 0],
    ] {
        c.seen(
            "resize",
            (a.fol_rt_pty_resize)(master, size[0], size[1], size[2], size[3]),
        );
        c.seen("size", c.ioctl(slave, 0x5413, &[0; 8]));
    }
    c.seen("resize unknown", (a.fol_rt_pty_resize)(999, 1, 1, 1, 1));
    c.seen("resize slave", (a.fol_rt_pty_resize)(slave, 90, 40, 0, 0));
    c.seen(
        "set size",
        c.ioctl(slave, 0x5414, &[25, 0, 81, 0, 0, 0, 0, 0]),
    );

    let before = attributes(c.raw(slave));
    c.note("attributes", before);
    let [i, o, f, l] = before.0.map(i64::from);
    for (handle, action, values) in [
        (slave, 0, vec![i & !0x500, o & !1, f, l & !0xb, 1, 0]),
        (slave, 1, vec![i, o, f, l, 300, -7]),
        (slave, 2, vec![i, o, f, l & !8, 4, 5]),
        (slave, 3, vec![i, o, f, l, 1, 0]),
        (slave, -1, vec![i, o, f, l, 1, 0]),
        (slave, 0, vec![i, o, f, l, 1]),
        (slave, 0, vec![]),
        (999, 0, vec![i, o, f, l, 1, 0]),
        (slave, 0, vec![i | 1 << 40, o, f, l, 1, 0]),
    ] {
        c.seen(
            "setattr",
            (a.fol_rt_tty_setattr)(handle, action, &header(&values)),
        );
        c.note("attributes", attributes(c.raw(slave)));
    }
    let [reader, writer] = c.pipe();
    c.seen(
        "not a terminal",
        (a.fol_rt_tty_setattr)(reader, 0, &header(&[0i64; 6])),
    );
    c.seen("not a terminal", (a.fol_rt_tty_isatty)(reader));
    c.seen("not a terminal", (a.fol_rt_pty_resize)(reader, 1, 1, 1, 1));
    (a.fol_rt_file_close)(reader);
    (a.fol_rt_file_close)(writer);
    (a.fol_rt_fd_close)(slave);
    c.seen("hung up", c.poll(&[master], &[1], 0));
    (a.fol_rt_fd_close)(master);
}

fn terminal_children(c: &Case) {
    let a = &c.api;
    std::env::set_current_dir(&c.root).expect("enter root");
    let session: &[&[u8]] = &[
        b"-c",
        b"stty size; test -t 0 && test -t 1 && test -t 2 && echo terminal; echo direct >/dev/tty; pwd; \
          echo $FOL_P; read line; echo \"got $line\"; ls /proc/self/fd | wc -l; exit 3",
    ];
    for (program, cwd, env) in [
        (&b"sh"[..], &b""[..], &[&b"FOL_P=set"[..]][..]),
        (b"sh", b"dir", &[b"FOL_P"]),
        (b"script", b"", &[b"PATH=."]),
        (b"fol-no-such-program", b"", &[]),
        (b"sh", b"missing", &[]),
        (b"sh", b"", &[b"=bad"]),
    ] {
        let ends = ints(|out| (a.fol_rt_pty_open)(77, 22, 0, 0, out));
        send_all(c.raw(ends[0]), b"typed\n");
        // The terminal repeats the line before the child can print.
        let mut printed = Vec::new();
        while !printed.ends_with(b"\n") {
            printed.extend(drain_ready(c.raw(ends[0])).0);
        }
        let (args, env) = (strs(session), strs(env));
        let child = (a.fol_rt_pty_spawn)(
            ends[1],
            program.as_ptr(),
            program.len() as u64,
            &header(&args),
            cwd.as_ptr(),
            cwd.len() as u64,
            &header(&env),
        );
        c.seen("spawn", child);
        c.seen("close", (a.fol_rt_fd_close)(ends[1]));
        if child > 0 {
            printed.extend(drain(c.raw(ends[0])).0);
            c.note("printed", Text(printed));
        }
        c.seen("wait", c.wait(child));
        (a.fol_rt_fd_close)(ends[0]);
    }
    let [reader, writer] = c.pipe();
    for slave in [reader, 999, -1] {
        let none = std::ptr::null();
        let child = (a.fol_rt_pty_spawn)(slave, b"true".as_ptr(), 4, none, none.cast(), 0, none);
        c.seen("not a terminal", child);
    }
    (a.fol_rt_file_close)(reader);
    (a.fol_rt_file_close)(writer);
}

/// Puts a new terminal on standard input and returns its other end.
fn terminal_on_stdin(cols: u16, rows: u16) -> c_int {
    let (mut master, mut slave) = (0, 0);
    let size = [rows, cols, 0, 0];
    let (name, attributes) = (std::ptr::null_mut(), std::ptr::null());
    let made = unsafe { openpty(&mut master, &mut slave, name, attributes, &size) };
    assert_eq!(made, 0);
    assert_eq!(unsafe { dup2(slave, 0) }, 0);
    unsafe { close(slave) };
    master
}

/// Sets the flag words of a terminal, its least count and its time.
fn set_attributes(fd: c_int, flags: [u32; 4], [least, time]: [u8; 2]) {
    let mut state = [0u8; 128];
    assert_eq!(unsafe { tcgetattr(fd, state.as_mut_ptr().cast()) }, 0);
    for (word, flags) in state.chunks_exact_mut(4).zip(flags) {
        word.copy_from_slice(&flags.to_ne_bytes());
    }
    [state[17 + 6], state[17 + 5]] = [least, time];
    assert_eq!(unsafe { tcsetattr(fd, 0, state.as_ptr().cast()) }, 0);
}

fn keyboard(c: &Case) {
    let a = &c.api;
    c.seen(
        "no terminal",
        ((a.fol_rt_term_cols)(), (a.fol_rt_term_rows)()),
    );
    c.seen("raw without terminal", (a.fol_rt_raw_mode)(1));
    let output = unsafe { dup(1) };
    for (cols, rows) in [(91, 33), (0, 0), (65535, 1)] {
        let master = terminal_on_stdin(cols, rows);
        unsafe { dup2(0, 1) };
        c.seen("size", ((a.fol_rt_term_cols)(), (a.fol_rt_term_rows)()));
        unsafe { dup2(output, 1) };
        unsafe { close(master) };
    }
    let master = terminal_on_stdin(80, 24);
    // Every input flag and most local ones are on before raw mode.
    set_attributes(0, [0x7fff, 5, 0x1bf, 0x8a3b | 0x1c0], [7, 3]);
    let before = attributes(0);
    c.note("cooked", before);
    for enable in [0, 1, 1, 0, 0, 1] {
        c.seen("raw", (a.fol_rt_raw_mode)(enable));
        c.note("attributes", (attributes(0), attributes(0) == before));
    }
    let start = Instant::now();
    c.seen("no key", (a.fol_rt_read_key_ms)(80));
    c.note("time passed", start.elapsed() >= Duration::from_millis(80));
    c.seen("no key", (a.fol_rt_read_key_ms)(0));
    c.seen("no key", (a.fol_rt_read_key_ms)(-5));
    send_all(master, b"ab\x03\xff");
    for _ in 0..2 {
        c.seen("key", (a.fol_rt_read_key_ms)(1000));
        c.seen("key", (a.fol_rt_read_key)());
    }
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(60));
            send_all(master, b"z");
        });
        c.seen("late key", (a.fol_rt_read_key)());
    });
    c.seen("cooked again", (a.fol_rt_raw_mode)(0));
    c.note("attributes", attributes(0) == before);
}

fn piped_keys(c: &Case) {
    let a = &c.api;
    let (reader, mut writer) = std::io::pipe().expect("pipe");
    assert_eq!(unsafe { dup2(reader.as_raw_fd(), 0) }, 0);
    c.seen("no key", (a.fol_rt_read_key_ms)(20));
    let keys = noise(20_000);
    let copy = keys.clone();
    let feeder = std::thread::spawn(move || {
        writer.write_all(&copy).expect("feed");
        std::thread::sleep(Duration::from_millis(50));
    });
    let read: Vec<u8> = (0..keys.len())
        .map(|index| {
            let key = if index % 2 == 0 {
                (a.fol_rt_read_key)()
            } else {
                (a.fol_rt_read_key_ms)(5000)
            };
            u8::try_from(key).expect("a byte")
        })
        .collect();
    c.note("all keys", read == keys);
    c.seen("end", (a.fol_rt_read_key)());
    c.seen("end", (a.fol_rt_read_key_ms)(1000));
    c.seen("end", (a.fol_rt_read_key_ms)(0));
    feeder.join().expect("feeder");
}

fn streams(c: &Case) {
    let a = &c.api;
    unsafe { signal(13, 0) };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address").to_string();
    let stream = on(a.fol_rt_tcp_connect, &address);
    c.seen("connect", stream);
    let (mut peer, _) = listener.accept().expect("peer");
    c.note("close on exec", unsafe { fcntl(c.raw(stream), 1) });
    let text = "stream \u{e9}\n".repeat(500_000);
    let reader = {
        let mut peer = peer.try_clone().expect("peer");
        let len = text.len();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let mut all = vec![0; len];
            peer.read_exact(&mut all).expect("sent text");
            digest(&all)
        })
    };
    let write =
        |handle, text: &[u8]| (a.fol_rt_tcp_write)(handle, text.as_ptr(), text.len() as u64);
    c.seen("write", write(stream, text.as_bytes()));
    c.note(
        "received",
        reader.join().expect("reader") == digest(text.as_bytes()),
    );
    c.seen("write nothing", write(stream, b""));
    c.seen("write broken", write(stream, b"a\xffb"));
    let mut shown = [0u8; 5];
    peer.read_exact(&mut shown).expect("replaced text");
    c.note("received", Text(shown.to_vec()));

    let attempt = |handle, bytes: &[u8], offset| {
        (a.fol_rt_tcp_try_write_bytes)(handle, &header(bytes), offset)
    };
    let chunk = noise(65536);
    for (len, offset) in [
        (65537, 0),
        (10, 11),
        (10, -1),
        (10, 10),
        (0, 0),
        (10, 4),
        (10, i64::MAX),
    ] {
        c.seen("try", (len, offset, attempt(stream, &noise(len), offset)));
    }
    peer.read_exact(&mut [0; 6]).expect("partial chunk");
    let mut sent = Vec::new();
    let refused = loop {
        let count = attempt(stream, &chunk, 0);
        if count < 0 {
            break count;
        }
        sent.extend_from_slice(&chunk[..count as usize]);
    };
    c.seen("try full", refused);
    let mut all = vec![0; sent.len()];
    peer.read_exact(&mut all).expect("everything sent");
    c.note("received", all == sent && !sent.is_empty());
    drop(peer);
    std::thread::sleep(Duration::from_millis(50));
    let last = (0..50).find_map(|_| {
        std::thread::sleep(Duration::from_millis(5));
        (write(stream, b"x") < 0).then_some(())
    });
    c.seen("peer gone", last);
    c.seen("peer gone", attempt(stream, b"x", 0));
    let file = c.open("plain", 0);
    for handle in [file, 0, 1, -1, 999] {
        c.seen("not a stream", write(handle, b"x"));
        c.seen("not a stream", attempt(handle, b"x", 0));
    }
    (a.fol_rt_file_close)(file);
    c.seen("close", (a.fol_rt_tcp_close)(stream));
    c.seen("close", (a.fol_rt_tcp_close)(stream));
    c.seen("closed", write(stream, b"x"));

    let server = on(a.fol_rt_tcp_listen, "127.0.0.1:0");
    c.seen("listen", server);
    let guest = {
        let socket = unsafe { std::net::TcpListener::from_raw_fd(dup(c.raw(server))) };
        std::net::TcpStream::connect(socket.local_addr().expect("address")).expect("connect")
    };
    let host = (a.fol_rt_tcp_accept)(server);
    c.seen("accept", host);
    c.seen("accept nothing", (a.fol_rt_tcp_accept)(host));
    drop(guest);
    c.seen("connect refused", on(a.fol_rt_tcp_connect, "127.0.0.1:1"));
    c.seen("listen taken", on(a.fol_rt_tcp_listen, &address));
    c.seen("close", (a.fol_rt_tcp_close)(host));
    c.seen("close", (a.fol_rt_tcp_close)(server));
}

fn datagrams(c: &Case) {
    let a = &c.api;
    let four = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let six = std::net::UdpSocket::bind("[::1]:0").ok();
    let port = four.local_addr().expect("address").port();
    let six_port = six
        .as_ref()
        .map_or(9, |s| s.local_addr().expect("address").port());
    for socket in [Some(&four), six.as_ref()].into_iter().flatten() {
        socket.set_nonblocking(true).expect("nonblocking");
    }
    let received = || {
        let mut buffer = vec![0u8; 70_000];
        [Some(&four), six.as_ref()].map(|socket| {
            let count = socket?.recv(&mut buffer).ok()?;
            Some(Text(buffer[..count].to_vec()))
        })
    };
    for local in ["127.0.0.1:0", "[::1]:0", "[::]:0"] {
        let socket = on(a.fol_rt_udp_bind, local);
        c.seen("bind", (local, socket));
        for shape in [
            "127.0.0.1:P",
            "[::1]:Q",
            "::1:Q",
            "127.1:P",
            "0x7f.1:P",
            "0177.0.0.1:P",
            "127.0.0.01:P",
            "2130706433:P",
            "[::ffff:127.0.0.1]:P",
            "[0:0:0:0:0:0:0:1]:Q",
            "[::1%1]:Q",
            "[0:0::0:1]:Q",
            "[::127.0.0.1]:P",
            "localhost:P",
            "LocalHost:P",
            "127.0.0.1:+P",
            "127.0.0.1:0",
            "127.0.0.1",
            "127.0.0.1:",
            "127.0.0.1:99999",
            "127.0.0.1:1x",
            "127.0.0.1:-1",
            "[::1]",
            "[::1]:x",
            "[::1",
            "",
            ":",
            ":P",
            "a\0b:1",
            " 127.0.0.1:",
        ] {
            let address = shape
                .replace('P', &port.to_string())
                .replace('Q', &six_port.to_string());
            let payload = format!("to {shape}");
            let count = (a.fol_rt_udp_send_to)(
                socket,
                address.as_ptr(),
                address.len() as u64,
                payload.as_ptr(),
                payload.len() as u64,
            );
            c.seen("send_to", (shape, count));
            c.note("received", received());
            let count = (a.fol_rt_udp_send_bytes)(
                socket,
                address.as_ptr(),
                address.len() as u64,
                &header(payload.as_bytes()),
            );
            c.seen("send_bytes", (shape, count));
            c.note("received", received());
        }
        c.seen("close", (a.fol_rt_tcp_close)(socket));
    }
    let socket = on(a.fol_rt_udp_bind, "127.0.0.1:0");
    let address = format!("127.0.0.1:{port}");
    for len in [0, 1, 65_507, 65_508, 65_536, 65_537, 200_000] {
        let bytes = noise(len);
        let count = (a.fol_rt_udp_send_bytes)(
            socket,
            address.as_ptr(),
            address.len() as u64,
            &header(&bytes),
        );
        c.seen("size", (len, count));
        c.note("received", received());
        let text = "t".repeat(len);
        let count = (a.fol_rt_udp_send_to)(
            socket,
            address.as_ptr(),
            address.len() as u64,
            text.as_ptr(),
            len as u64,
        );
        c.seen("size", (len, count));
        c.note("received", received());
    }
    for handle in [0, 1, -1, 999] {
        let empty = header::<u8>(&[]);
        let (p, l) = (address.as_ptr(), address.len() as u64);
        c.seen("unknown", (a.fol_rt_udp_send_bytes)(handle, p, l, &empty));
        c.seen("unknown", (a.fol_rt_udp_send_to)(handle, p, l, p, 1));
    }
    c.seen("close", (a.fol_rt_tcp_close)(socket));
}

/// The C library's description of a message with descriptors.
#[repr(C)]
struct Message {
    name: *mut c_void,
    name_len: u32,
    parts: *mut [usize; 2],
    part_count: usize,
    control: *mut c_void,
    control_len: usize,
    flags: c_int,
}

/// Receives a message; returns its length and its descriptors, if any came.
fn receive_message(fd: c_int) -> Option<(usize, Vec<c_int>)> {
    let mut bytes = vec![0u8; 65536];
    let mut control = [0usize; 200];
    let mut part = [bytes.as_mut_ptr() as usize, bytes.len()];
    let mut message = Message {
        name: std::ptr::null_mut(),
        name_len: 0,
        parts: &mut part,
        part_count: 1,
        control: control.as_mut_ptr().cast(),
        control_len: std::mem::size_of_val(&control),
        flags: 0,
    };
    let count = unsafe { recvmsg(fd, &mut message, 0) };
    // A header holds its own length, the level and the kind.
    let length = if message.control_len > 0 {
        control[0]
    } else {
        16
    };
    let first = unsafe { control.as_ptr().cast::<c_int>().add(4) };
    let fds = unsafe { std::slice::from_raw_parts(first, (length - 16) / 4) };
    Some((usize::try_from(count).ok()?, fds.to_vec()))
}

fn passed_descriptors(c: &Case) {
    let a = &c.api;
    unsafe { signal(13, 0) };
    let (near, far) = std::os::unix::net::UnixStream::pair().expect("socket pair");
    let near = c.adopt(near.into_raw_fd());
    let receive = || {
        let (count, fds) = receive_message(far.as_raw_fd()).expect("message");
        let targets: Vec<_> = fds
            .iter()
            .map(|fd| std::fs::read_link(format!("/proc/self/fd/{fd}")).ok())
            .collect();
        for fd in fds {
            unsafe { close(fd) };
        }
        (count, targets)
    };
    let send = |handle, bytes: &[u8], fds: &[i64]| {
        (a.fol_rt_unix_send_fds)(handle, &header(bytes), &header(fds))
    };
    let files: Vec<i64> = ["plain", "empty", "dir/inner"]
        .iter()
        .map(|name| c.open(name, 0))
        .collect();
    c.seen("nothing", send(near, b"", &[]));
    c.seen("bytes", send(near, b"hello", &[]));
    c.note("received", receive());
    c.seen("one", send(near, b"1", &files[..1]));
    c.note("received", receive());
    c.seen("three", send(near, &noise(1000), &files));
    c.note("received", receive());
    c.seen("standard", send(near, b"s", &[1]));
    c.note("received", receive().0);
    c.seen("no bytes", send(near, b"", &files));
    c.seen("unknown", send(near, b"x", &[files[0], 999]));
    c.seen("unknown", send(999, b"", &[]));
    c.seen("not a socket", send(files[0], b"x", &[]));
    c.seen("too many", send(near, b"x", &vec![files[0]; 254]));
    c.seen("many", send(near, b"x", &vec![files[0]; 253]));
    for file in files {
        (a.fol_rt_file_close)(file);
    }
    drop(far);
    c.seen("peer gone", send(near, b"x", &[]));
    c.seen("close", (a.fol_rt_fd_close)(near));
}

fn clocks(c: &Case) {
    let a = &c.api;
    let wall = || {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("clock")
    };
    let ordered = (0..1000).all(|_| {
        let before = wall();
        let (ns, ms) = ((a.fol_rt_now_ns)(), (a.fol_rt_now_ms)());
        let after = wall();
        let (low, high) = (before.as_nanos() as i64, after.as_nanos() as i64);
        (low..=high).contains(&ns) && (low / 1_000_000..=high / 1_000_000).contains(&ms)
    });
    c.note("wall clock", ordered);
    let first = (a.fol_rt_mono_ns)();
    let raw = (a.fol_rt_clock_monotonic_ns)();
    std::thread::sleep(Duration::from_millis(20));
    let passed = (a.fol_rt_mono_ns)() - first;
    let raw_passed = (a.fol_rt_clock_monotonic_ns)() - raw;
    c.note("starts near zero", first < 10_000_000_000);
    c.note(
        "steady clock",
        (
            passed >= 20_000_000,
            raw_passed >= 20_000_000,
            passed < 5_000_000_000,
        ),
    );
    for duration in [30, 0, -1, i64::MIN] {
        let start = Instant::now();
        c.seen("sleep_ms", (a.fol_rt_sleep_ms)(duration));
        c.note(
            "slept",
            start.elapsed() >= Duration::from_millis(duration.max(0) as u64),
        );
        let start = Instant::now();
        c.seen(
            "sleep_ns",
            (a.fol_rt_sleep_ns)(duration.saturating_mul(1_000_000)),
        );
        c.note(
            "slept",
            start.elapsed() >= Duration::from_millis(duration.max(0) as u64),
        );
        c.note("woke", start.elapsed() < Duration::from_secs(5));
    }
}

fn randomness(c: &Case) {
    let a = &c.api;
    let bytes = |count| take_vec::<u8, _>(|out| (a.fol_rt_random_bytes)(count, out)).1;
    for count in [-1, 0, i64::MIN, i64::MAX, 1 << 40] {
        c.seen("bytes", (count, bytes(count).len()));
    }
    for count in [1, 7, 1023, 1024, 1025, 100_000, 5_000_000] {
        let (first, second) = (bytes(count), bytes(count));
        let ones: u64 = first.iter().map(|byte| u64::from(byte.count_ones())).sum();
        let share = ones as f64 / (count * 8) as f64;
        let fair = count < 1000 || (0.45..0.55).contains(&share);
        c.seen(
            "bytes",
            (
                first.len(),
                second.len(),
                count < 7 || first != second,
                fair,
            ),
        );
    }
    for (low, high) in [
        (0, 0),
        (5, 1),
        (0, 1),
        (-3, 4),
        (i64::MIN, i64::MAX),
        (i64::MAX - 1, i64::MAX),
        (i64::MIN, i64::MIN + 2),
        (0, 1000),
    ] {
        let draws: Vec<i64> = (0..4000)
            .map(|_| (a.fol_rt_random_int)(low, high))
            .collect();
        let inside = draws
            .iter()
            .all(|draw| (low..high.max(low + 1)).contains(draw));
        let distinct: std::collections::BTreeSet<i64> = draws.iter().copied().collect();
        let small = high.wrapping_sub(low).unsigned_abs() < 10;
        c.seen(
            "int",
            (
                low,
                high,
                inside,
                if small {
                    distinct.len()
                } else {
                    usize::from(distinct.len() > 900)
                },
            ),
        );
    }
    let draws: Vec<f64> = (0..20_000).map(|_| (a.fol_rt_random_flt)()).collect();
    let mean = draws.iter().sum::<f64>() / draws.len() as f64;
    let inside = draws.iter().all(|draw| (0.0..1.0).contains(draw));
    let exact = draws
        .iter()
        .all(|draw| (draw * (1u64 << 53) as f64).fract() == 0.0);
    c.seen("float", (inside, exact, (0.48..0.52).contains(&mean)));
    std::thread::scope(|scope| {
        let all: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    (0..2000)
                        .map(|_| (a.fol_rt_random_int)(i64::MIN, i64::MAX))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut draws: Vec<i64> = all
            .into_iter()
            .flat_map(|t| t.join().expect("thread"))
            .collect();
        draws.sort_unstable();
        draws.dedup();
        c.note("threads draw apart", draws.len() == 16_000);
    });
}

/// Repeats blocking calls while another thread keeps interrupting this one.
fn interrupted(c: &Case) {
    extern "C" fn ignore(_: c_int) {}
    let a = &c.api;
    unsafe {
        signal(10, ignore as *const () as usize);
        siginterrupt(10, 1);
    }
    let me = unsafe { pthread_self() };
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                unsafe { pthread_kill(me, 10) };
                std::thread::sleep(Duration::from_micros(300));
            }
        });
        let start = Instant::now();
        c.seen("sleep", (a.fol_rt_sleep_ms)(100));
        c.seen("sleep", (a.fol_rt_sleep_ns)(100_000_000));
        c.note("slept", start.elapsed() >= Duration::from_millis(200));
        for _ in 0..10 {
            c.seen("status", c.status("sh", &[b"-c", b"sleep 0.02; exit 3"]));
        }
        let text = "interrupted ".repeat(200_000);
        c.seen(
            "capture",
            c.capture("sh", &[b"-c", b"sleep 0.05; yes | head -c 2000000"]),
        );
        c.seen(
            "input",
            c.input("sh", &[b"-c", b"sleep 0.05; cat"], text.as_bytes()),
        );
        let child = c.spawn("sleep", &[b"0.1"]);
        c.seen("wait", c.wait(child));
        let [reader, writer] = c.pipe();
        let start = Instant::now();
        c.seen("poll", c.poll(&[reader], &[1], 100));
        c.seen("poll", c.poll(&[], &[], 100));
        c.note("waited", start.elapsed() >= Duration::from_millis(200));
        (a.fol_rt_file_close)(reader);
        (a.fol_rt_file_close)(writer);

        let (first, second) = (c.open("plain", 0), c.open("plain", 0));
        (a.fol_rt_file_lock)(first, 1, 1);
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            (a.fol_rt_file_close)(first)
        });
        c.seen("lock", (a.fol_rt_file_lock)(second, 1, 1));
        (a.fol_rt_file_close)(second);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address").to_string();
        // More than the kernel buffers for a connection.
        let flood = "w".repeat(40_000_000);
        let len = flood.len();
        let peer = scope.spawn(move || {
            let (mut peer, _) = listener.accept().expect("peer");
            std::thread::sleep(Duration::from_millis(50));
            let mut all = vec![0; len];
            peer.read_exact(&mut all).expect("sent text");
            all.iter().all(|byte| *byte == b'w')
        });
        let stream = on(a.fol_rt_tcp_connect, &address);
        c.seen(
            "write",
            (a.fol_rt_tcp_write)(stream, flood.as_ptr(), len as u64),
        );
        c.note("received", peer.join().expect("peer"));
        (a.fol_rt_tcp_close)(stream);

        let (keys, mut typist) = std::io::pipe().expect("pipe");
        assert_eq!(unsafe { dup2(keys.as_raw_fd(), 0) }, 0);
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            typist.write_all(b"k").expect("type");
            std::thread::sleep(Duration::from_millis(150));
        });
        c.seen("key", (a.fol_rt_read_key)());
        c.seen("no key", (a.fol_rt_read_key_ms)(50));
        c.seen(
            "copy",
            on2(a.fol_rt_copy_file, c.path("big"), c.path("copy")),
        );
        stop.store(true, Ordering::Relaxed);
    });
}

/// Each thread keeps its own last error.
fn thread_errors(c: &Case) {
    let a = &c.api;
    let kind = || (a.fol_rt_os_error_kind)();
    c.seen("clean", ());
    c.seen("missing", on(a.fol_rt_remove_file, c.path("missing")));
    let names = [c.path("plain"), c.path("empty/x")];
    let kinds: Vec<_> = (0..40)
        .map(|round| {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let fresh = kind();
                        on(a.fol_rt_remove_file, &names[round % 2]);
                        (fresh, kind())
                    })
                    .join()
                    .expect("thread")
            })
        })
        .collect();
    c.note("other threads", kinds);
    c.seen("kept", ());
    c.seen("reset", on2(a.fol_rt_append_file, c.path("empty"), "x"));
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .expect("full device");
    let old = unsafe { dup(1) };
    unsafe { dup2(full.as_raw_fd(), 1) };
    (a.fol_rt_write_str)(b"lost".as_ptr(), 4);
    unsafe { dup2(old, 1) };
    c.seen("full output", ());
    (a.fol_rt_write_str)(b"kept".as_ptr(), 4);
    let (gone, writer) = std::io::pipe().expect("pipe");
    drop(gone);
    unsafe { dup2(writer.as_raw_fd(), 1) };
    c.seen("reset", on2(a.fol_rt_append_file, c.path("empty"), "x"));
    c.finish();
    (a.fol_rt_write_str)(b"closed".as_ptr(), 6);
    unsafe { dup2(old, 1) };
    println!("not reached");
}

/// Everything that needs a descriptor while none can be opened.
fn no_descriptors(c: &Case) {
    let a = &c.api;
    let mut old = [0u64; 2];
    unsafe {
        close(0);
        getrlimit(7, &mut old);
        setrlimit(7, &[0, old[1]]);
    }
    let plain = c.path("plain");
    c.seen(
        "read",
        take_str(|out| (a.fol_rt_read_file)(plain.as_ptr(), plain.len() as u64, out)),
    );
    c.seen("append", on2(a.fol_rt_append_file, &plain, "x"));
    c.seen("copy", on2(a.fol_rt_copy_file, &plain, c.path("x")));
    c.seen("size", on(a.fol_rt_file_size, &plain));
    c.seen("pipe", c.pipe());
    c.seen("open", c.open("plain", 0));
    c.seen("pty", ints(|out| (a.fol_rt_pty_open)(1, 1, 0, 0, out)));
    c.seen("timer", (a.fol_rt_timerfd_open)(1));
    c.seen("adopt", (a.fol_rt_fd_adopt)(77));
    c.seen("capture", c.capture("true", &[]));
    c.seen("input", c.input("true", &[], b"x"));
    c.seen("status", c.status("true", &[]));
    let child = c.spawn("true", &[]);
    c.seen("spawn", (child, c.wait(child)));
    c.seen("discard", c.spawn_io("true", &[], &[-1, -1, -1]));
    c.seen("connect", on(a.fol_rt_tcp_connect, "127.0.0.1:1"));
    c.seen("raw", (a.fol_rt_raw_mode)(1));
    c.seen("key", (a.fol_rt_read_key_ms)(0));
    unsafe { setrlimit(7, &old) };
    c.seen("open", c.open("plain", 0));
}

fn no_entropy(c: &Case, draw: fn(&Api)) {
    let mut old = [0u64; 2];
    unsafe { getrlimit(7, &mut old) };
    unsafe { setrlimit(7, &[0, old[1]]) };
    draw(&c.api);
}

type Scenario = fn(&Case);

const SCENARIOS: &[(&str, Scenario)] = &[
    ("file_queries", file_queries),
    ("file_changes", file_changes),
    ("file_metadata", file_metadata),
    ("directories", directories),
    ("locks", locks),
    ("inotify", inotify),
    ("mappings", mappings),
    ("environment", environment),
    ("arguments", arguments),
    ("runs", runs),
    ("feeds", feeds),
    ("children", children),
    ("extended_children", extended_children),
    ("descriptors", descriptors),
    ("terminals", terminals),
    ("terminal_children", terminal_children),
    ("keyboard", keyboard),
    ("piped_keys", piped_keys),
    ("streams", streams),
    ("datagrams", datagrams),
    ("passed_descriptors", passed_descriptors),
    ("clocks", clocks),
    ("randomness", randomness),
    ("interrupted", interrupted),
    ("thread_errors", thread_errors),
    ("no_descriptors", no_descriptors),
];

const ENDINGS: &[(&str, Scenario)] = &[
    ("exit_0", |c| exits(c, 0)),
    ("exit_7", |c| exits(c, 7)),
    ("exit_-1", |c| exits(c, -1)),
    ("exit_256", |c| exits(c, 256)),
    ("exit_min", |c| exits(c, i64::MIN)),
    ("exit_big", |c| exits(c, (1 << 33) + 5)),
    ("entropy_int", |c| {
        no_entropy(c, |a| {
            (a.fol_rt_random_int)(0, 9);
        })
    }),
    ("entropy_flt", |c| {
        no_entropy(c, |a| {
            (a.fol_rt_random_flt)();
        })
    }),
    ("entropy_bytes", |c| {
        no_entropy(c, |a| {
            take_vec::<u8, _>(|out| (a.fol_rt_random_bytes)(9, out));
        })
    }),
];

/// Scenarios that meet files and calls which only the superuser may use.
const ORDINARY_USER: &[&str] = &[
    "any_handles",
    "denied_children",
    "extended_children",
    "file_changes",
    "file_handles",
    "file_metadata",
    "file_queries",
    "inotify",
    "limits",
    "links",
    "listings",
    "locks",
    "mapped_bytes",
    "path_modes",
    "path_times",
    "places",
    "removal",
    "runs",
];

/// Scenarios that use the IPv6 loopback address.
const IPV6: &[&str] = &[
    "connection_limits",
    "datagram_reads",
    "datagrams",
    "host_names",
    "socket_options",
    "stream_settings",
];

fn open_descriptors() -> usize {
    std::fs::read_dir("/proc/self/fd").map_or(0, |entries| entries.count())
}

fn child_processes() -> Vec<String> {
    let Ok(threads) = std::fs::read_dir("/proc/self/task") else {
        return Vec::new();
    };
    threads
        .flatten()
        .filter_map(|thread| std::fs::read_to_string(thread.path().join("children")).ok())
        .flat_map(|list| {
            list.split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .collect()
}

impl Case {
    fn finish(&self) {
        let path = self.root.with_extension("log");
        std::fs::write(path, self.log.borrow().as_bytes()).expect("write log");
    }
}

/// Runs one scenario in this process when the environment names one.
#[test]
fn child_case() {
    let Ok(name) = std::env::var(CASE_ENV) else {
        return;
    };
    let path = |key| PathBuf::from(std::env::var_os(key).expect("child path"));
    let case = Case {
        api: Api::loaded(open_library(&path(LIB_ENV))),
        root: path(ROOT_ENV),
        shared: path(SHARED_ENV),
        log: RefCell::default(),
    };
    for (suffix, fd) in [("out", 1), ("err", 2)] {
        let file = std::fs::File::create(case.root.with_extension(suffix)).expect("capture file");
        assert_eq!(unsafe { dup2(file.as_raw_fd(), fd) }, fd);
    }
    // Neither the caller's ignored signals nor its descriptors reach a program.
    for number in [1, 2, 3, 15, 17, 20, 21, 22] {
        unsafe { signal(number, 0) };
    }
    for fd in 3..1024 {
        unsafe { fcntl(fd, 2, 1) };
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(120));
        eprintln!("scenario took too long");
        std::process::abort();
    });
    let (_, scenario) = SCENARIOS
        .iter()
        .chain(ENDINGS)
        .chain(files::SCENARIOS)
        .chain(events::SCENARIOS)
        .chain(contention::SCENARIOS)
        .chain(sockets::SCENARIOS)
        .chain(system::SCENARIOS)
        .chain(system::ENDINGS)
        .chain(console::SCENARIOS)
        .chain(console::ENDINGS)
        .find(|(known, _)| *known == name)
        .expect("a known scenario");
    unsafe { umask(0o022) };
    let before = open_descriptors();
    scenario(&case);
    case.note(
        "descriptors kept",
        open_descriptors() as i64 - before as i64,
    );
    case.note("children kept", child_processes().len());
    case.finish();
    std::process::exit(0);
}

struct Outcome {
    status: Option<i32>,
    log: String,
    stdout: String,
    stderr: String,
}

fn run_child(library: &Path, name: &str, fixture: &Path, shared: &Path) -> Outcome {
    let root = fixture.join("root");
    std::fs::create_dir_all(&root).expect("fixture root");
    let root = root.canonicalize().expect("fixture root");
    populate(&root);
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    for (name, _) in std::env::vars_os() {
        if name.as_bytes().starts_with(b"FOL_") {
            command.env_remove(name);
        }
    }
    if name == "blocked_signals" {
        // Every thread of the child holds back SIGCHLD, so none discards it.
        unsafe { command.pre_exec(events::hold_child_signal) };
    }
    let status = command
        .args(["child_case", "--exact", "--nocapture", "--test-threads=1"])
        .env_remove("TZ")
        .env("LC_ALL", "C")
        .env(CASE_ENV, name)
        .env(LIB_ENV, library)
        .env(ROOT_ENV, &root)
        .env(SHARED_ENV, shared)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run child")
        .status;
    let text = |suffix| {
        let text = std::fs::read(root.with_extension(suffix)).unwrap_or_default();
        let mut shown = String::from_utf8_lossy(&text).into_owned();
        if name.starts_with("crowd_") {
            // Threads report in any order.
            let mut lines: Vec<&str> = shown.split_inclusive('\n').collect();
            lines.sort_unstable();
            shown = lines.concat();
        }
        shown.replace(root.to_str().expect("utf-8 root"), "<root>")
    };
    Outcome {
        status: status.code(),
        log: text("log"),
        stdout: text("out"),
        stderr: text("err"),
    }
}

/// Runs a scenario and compares its output and its log with the recorded ones.
fn compare(file: &str, name: &str, least: usize) {
    if ORDINARY_USER.contains(&name) && unsafe { geteuid() } == 0 {
        return fol_testkit::skip("the scenario is about an ordinary user's rights");
    }
    if IPV6.contains(&name) && std::net::UdpSocket::bind("[::1]:0").is_err() {
        return fol_testkit::skip("no IPv6 loopback address");
    }
    let Some(library) = library() else { return };
    let fixture = TempFixture::new(&format!("native_posix_{name}"));
    let shared = fixture.path().join("shared");
    std::fs::create_dir_all(&shared).expect("fixture");
    populate(&shared);
    let outcome = run_child(library, name, fixture.path(), &shared);
    let lines: Vec<String> = outcome.log.lines().map(String::from).collect();
    assert!(
        lines.len() >= least,
        "{name} logged only {} lines\n{}",
        lines.len(),
        outcome.stderr
    );
    let status = outcome
        .status
        .map_or("signal".to_string(), |code| code.to_string());
    let printed = [("out", &outcome.stdout), ("err", &outcome.stderr)];
    let printed = printed
        .into_iter()
        .flat_map(|(stream, text)| text.split_inclusive('\n').map(move |line| (stream, line)))
        .map(|(stream, line)| format!("{stream} {line:?}"));
    let printed: Vec<String> = [format!("exit {status}")]
        .into_iter()
        .chain(printed)
        .collect();
    expected::expect_lines(file, &format!("{name} output"), &printed);
    if !lines.is_empty() {
        expected::expect_lines(file, name, &lines);
    }
}

#[test]
fn endings_match() {
    for (name, _) in ENDINGS.iter().chain(system::ENDINGS) {
        compare("posix_endings", name, 0);
    }
}

#[test]
fn exit_handlers_match() {
    for (name, _) in console::ENDINGS {
        compare("posix_endings", name, 0);
    }
}

#[test]
fn file_queries_match() {
    compare("posix", "file_queries", 6);
}

#[test]
fn file_changes_match() {
    compare("posix", "file_changes", 6);
}

#[test]
fn file_metadata_match() {
    compare("posix", "file_metadata", 6);
}

#[test]
fn directories_match() {
    compare("posix", "directories", 6);
}

#[test]
fn locks_match() {
    compare("posix", "locks", 6);
}

#[test]
fn inotify_match() {
    compare("posix", "inotify", 6);
}

#[test]
fn mappings_match() {
    compare("posix", "mappings", 6);
}

#[test]
fn environment_match() {
    compare("posix", "environment", 6);
}

#[test]
fn arguments_match() {
    compare("posix", "arguments", 6);
}

#[test]
fn runs_match() {
    compare("posix", "runs", 6);
}

#[test]
fn feeds_match() {
    compare("posix", "feeds", 6);
}

#[test]
fn children_match() {
    compare("posix", "children", 6);
}

#[test]
fn extended_children_match() {
    compare("posix", "extended_children", 6);
}

#[test]
fn descriptors_match() {
    compare("posix", "descriptors", 6);
}

#[test]
fn terminals_match() {
    compare("posix", "terminals", 6);
}

#[test]
fn terminal_children_match() {
    compare("posix", "terminal_children", 6);
}

#[test]
fn keyboard_match() {
    compare("posix", "keyboard", 6);
}

#[test]
fn piped_keys_match() {
    compare("posix", "piped_keys", 6);
}

#[test]
fn streams_match() {
    compare("posix", "streams", 6);
}

#[test]
fn datagrams_match() {
    compare("posix", "datagrams", 6);
}

#[test]
fn passed_descriptors_match() {
    compare("posix", "passed_descriptors", 6);
}

#[test]
fn clocks_match() {
    compare("posix", "clocks", 6);
}

#[test]
fn randomness_match() {
    compare("posix", "randomness", 6);
}

#[test]
fn interrupted_match() {
    compare("posix", "interrupted", 6);
}

#[test]
fn thread_errors_match() {
    compare("posix", "thread_errors", 6);
}

#[test]
fn no_descriptors_match() {
    compare("posix", "no_descriptors", 6);
}
