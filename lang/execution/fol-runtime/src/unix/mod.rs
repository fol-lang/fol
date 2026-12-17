pub(crate) mod fd;
pub(crate) mod fs;
pub(crate) mod poll;
pub(crate) mod proc;
pub(crate) mod pty;
pub(crate) mod shm;
pub(crate) mod socket;
pub(crate) mod sys;

use std::ffi::{c_ulong, CString};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::std::{clear_os_error, note_os_error};
use crate::value::FolInt;

pub(crate) const MAX_IO_CHUNK: usize = 16 * 1024 * 1024;

pub(crate) fn alloc_io_buffer(len: usize) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len)
        .map_err(|_| io::Error::new(io::ErrorKind::OutOfMemory, "unable to allocate I/O buffer"))?;
    buf.resize(len, 0);
    Ok(buf)
}

#[cfg(target_env = "musl")]
extern "C" {
    fn ioctl(fd: i32, request: i32, ...) -> i32;
}

#[cfg(not(target_env = "musl"))]
extern "C" {
    fn ioctl(fd: i32, request: c_ulong, ...) -> i32;
}

#[cfg(target_env = "musl")]
pub(crate) unsafe fn ioctl_ptr<T>(fd: i32, req: u32, ptr: *mut T) -> i32 {
    ioctl(fd, req as i32, ptr)
}

#[cfg(not(target_env = "musl"))]
pub(crate) unsafe fn ioctl_ptr<T>(fd: i32, req: u32, ptr: *mut T) -> i32 {
    ioctl(fd, req as c_ulong, ptr)
}

#[cfg(target_env = "musl")]
pub(crate) unsafe fn ioctl_int(fd: i32, req: u32, val: i32) -> i32 {
    ioctl(fd, req as i32, val)
}

#[cfg(not(target_env = "musl"))]
pub(crate) unsafe fn ioctl_int(fd: i32, req: u32, val: i32) -> i32 {
    ioctl(fd, req as c_ulong, val)
}

pub(crate) fn cstring(text: &str) -> io::Result<CString> {
    CString::new(text)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "string contains interior NUL"))
}

pub(crate) fn eintr_retry<F>(mut op: F) -> io::Result<isize>
where
    F: FnMut() -> isize,
{
    loop {
        let rc = op();
        if rc >= 0 {
            return Ok(rc);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

pub(crate) fn ok_int(value: FolInt) -> FolInt {
    clear_os_error();
    value
}

pub(crate) fn err_int(error: &io::Error) -> FolInt {
    note_os_error(error);
    -1
}

pub(crate) fn report_i64(result: io::Result<FolInt>) -> FolInt {
    match result {
        Ok(value) => ok_int(value),
        Err(error) => err_int(&error),
    }
}

// ------------------------------------------------------------------ signals

const MAX_SIGNAL: usize = 64;
const SA_RESTART: usize = 0x1000_0000;
const SIGSET_WORDS: usize = 128 / std::mem::size_of::<c_ulong>();

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SigSet {
    pub(crate) val: [c_ulong; SIGSET_WORDS],
}

impl SigSet {
    pub(crate) fn empty() -> Self {
        Self {
            val: [0; SIGSET_WORDS],
        }
    }

    pub(crate) fn add(&mut self, signum: i32) -> io::Result<()> {
        if signum <= 0 || signum > 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid signal number",
            ));
        }
        let word_bits = std::mem::size_of::<c_ulong>() * 8;
        let idx = (signum as usize - 1) / word_bits;
        let bit = (signum as usize - 1) % word_bits;
        self.val[idx] |= (1 as c_ulong) << bit;
        Ok(())
    }
}

#[repr(C)]
struct SigAction {
    sa_handler: usize,
    sa_mask: SigSet,
    sa_flags: i32,
    sa_restorer: usize,
}

fn make_sigaction(handler: usize, flags: i32) -> SigAction {
    SigAction {
        sa_handler: handler,
        sa_mask: SigSet::empty(),
        sa_flags: flags,
        sa_restorer: 0,
    }
}

extern "C" {
    fn sigaction(signum: i32, act: *const SigAction, oldact: *mut SigAction) -> i32;
}

fn signal_flags() -> &'static [AtomicBool; MAX_SIGNAL] {
    static FLAGS: OnceLock<[AtomicBool; MAX_SIGNAL]> = OnceLock::new();
    FLAGS.get_or_init(|| std::array::from_fn(|_| AtomicBool::new(false)))
}

pub(crate) fn any_signal_pending() -> bool {
    signal_flags()
        .iter()
        .skip(1)
        .any(|flag| flag.load(Ordering::Relaxed))
}

extern "C" fn record_signal(signum: i32) {
    if signum > 0 && (signum as usize) < MAX_SIGNAL {
        signal_flags()[signum as usize].store(true, Ordering::SeqCst);
    }
}

pub fn signal_trap(signum: FolInt) -> FolInt {
    if signum <= 0 || signum as usize >= MAX_SIGNAL {
        note_os_error(&io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid signal number",
        ));
        return -1;
    }
    let _ = signal_flags();
    let action = make_sigaction(record_signal as usize, SA_RESTART as i32);
    if unsafe { sigaction(signum as i32, &action, std::ptr::null_mut()) } == 0 {
        clear_os_error();
        0
    } else {
        note_os_error(&io::Error::last_os_error());
        -1
    }
}

pub fn signal_pending() -> FolInt {
    let flags = signal_flags();
    for (signum, flag) in flags.iter().enumerate().skip(1) {
        if flag.swap(false, Ordering::SeqCst) {
            return signum as FolInt;
        }
    }
    0
}

pub use fs::*;
pub use poll::*;
pub use proc::*;
pub use pty::*;
pub use shm::*;
pub use socket::*;
pub use sys::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::std::os_error_kind;

    #[test]
    fn cstring_rejects_interior_nul_and_accepts_plain_text() {
        assert!(cstring("hello").is_ok());
        assert!(cstring("bad\0text").is_err());
    }

    #[test]
    fn sigset_add_validates_bounds_and_sets_expected_bit() {
        let mut set = SigSet::empty();
        assert!(set.add(0).is_err());
        assert!(set.add(-1).is_err());
        assert!(set.add(1025).is_err());
        assert!(set.add(10).is_ok());
        assert_eq!(set.val[0] & (1 << 9), 1 << 9);
        assert_eq!(std::mem::size_of::<SigSet>(), 128);
    }

    #[test]
    fn signal_trap_rejects_out_of_range_signals() {
        assert_eq!(signal_trap(0), -1);
        assert_eq!(os_error_kind(), 13);
        assert_eq!(signal_trap(999), -1);
        assert_eq!(os_error_kind(), 13);
    }

    #[test]
    fn eintr_retry_returns_success_after_interrupts() {
        let mut attempts = 0;
        let res = eintr_retry(|| {
            attempts += 1;
            if attempts < 3 {
                #[cfg(target_os = "linux")]
                unsafe {
                    extern "C" {
                        fn __errno_location() -> *mut i32;
                    }
                    *__errno_location() = 4; // EINTR
                }
                -1
            } else {
                42
            }
        });
        assert_eq!(res.unwrap(), 42);
        assert_eq!(attempts, 3);
    }
}
