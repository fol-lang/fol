pub(crate) mod fd;
pub(crate) mod fs;
pub(crate) mod poll;
pub(crate) mod proc;
pub(crate) mod pty;
pub(crate) mod shm;
pub(crate) mod socket;
pub(crate) mod sys;

use std::ffi::CString;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::std::{clear_os_error, note_os_error};
use crate::value::FolInt;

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

pub(crate) fn byte_slice(bytes: &crate::memo::FolVec<FolInt>) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.as_slice().len());
    for &b in bytes.as_slice() {
        let byte = u8::try_from(b)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid byte value"))?;
        out.push(byte);
    }
    Ok(out)
}

// ------------------------------------------------------------------ signals

const MAX_SIGNAL: usize = 64;
const SA_RESTART: usize = 0x1000_0000;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SigSet {
    pub(crate) val: [u64; 16],
}

impl SigSet {
    pub(crate) fn empty() -> Self {
        Self { val: [0; 16] }
    }

    pub(crate) fn add(&mut self, signum: i32) -> io::Result<()> {
        if signum <= 0 || signum > 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid signal number",
            ));
        }
        let idx = (signum as usize - 1) / 64;
        let bit = (signum as usize - 1) % 64;
        self.val[idx] |= 1u64 << bit;
        Ok(())
    }
}

#[repr(C)]
struct SigAction {
    sa_handler: usize,
    sa_mask: SigSet,
    sa_flags: i32,
    _pad: i32,
    sa_restorer: usize,
}

fn make_sigaction(handler: usize, flags: i32) -> SigAction {
    SigAction {
        sa_handler: handler,
        sa_mask: SigSet::empty(),
        sa_flags: flags,
        _pad: 0,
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
