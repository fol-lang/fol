use std::ffi::c_long;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use crate::memo::FolVec;
use crate::std::{clear_os_error, note_os_error};
use crate::unix::fd::{
    dup_cloexec, fd_table, FdResource, STDERR_HANDLE, STDIN_HANDLE, STDOUT_HANDLE,
};
use crate::unix::{
    alloc_io_buffer, any_signal_pending, eintr_retry, ioctl_int, ioctl_ptr, report_i64, SigSet,
    MAX_IO_CHUNK,
};
use crate::value::{FolBool, FolInt};

const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const O_NONBLOCK: i32 = 0o4000;
const O_CLOEXEC: i32 = 0o2000000;

const EPOLL_CLOEXEC: i32 = 0o2000000;
const SFD_NONBLOCK: i32 = 0o4000;
const SFD_CLOEXEC: i32 = 0o2000000;
const TFD_NONBLOCK: i32 = 0o4000;
const TFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;
const EFD_CLOEXEC: i32 = 0o2000000;
const SIG_BLOCK: i32 = 0;
const SIG_SETMASK: i32 = 2;
const CLOCK_REALTIME: i32 = 0;
const CLOCK_MONOTONIC: i32 = 1;

const TCSBRK: u32 = 0x5409;
const TCXONC: u32 = 0x540A;
const TCFLSH: u32 = 0x540B;
const TIOCEXCL: u32 = 0x540C;
const TIOCNXCL: u32 = 0x540D;
const TIOCSCTTY: u32 = 0x540E;
const TIOCGPGRP: u32 = 0x540F;
const TIOCSPGRP: u32 = 0x5410;
const TIOCOUTQ: u32 = 0x5411;
const TIOCGWINSZ: u32 = 0x5413;
const TIOCSWINSZ: u32 = 0x5414;
const TIOCMGET: u32 = 0x5415;
const TIOCMBIS: u32 = 0x5416;
const TIOCMBIC: u32 = 0x5417;
const TIOCMSET: u32 = 0x5418;
const FIONREAD: u32 = 0x541B;
const FIONBIO: u32 = 0x5421;
const TIOCNOTTY: u32 = 0x5422;
const TCSBRKP: u32 = 0x5425;
const FIONCLEX: u32 = 0x5450;
const FIOCLEX: u32 = 0x5451;

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg_attr(target_arch = "x86_64", repr(C, packed))]
#[cfg_attr(not(target_arch = "x86_64"), repr(C))]
#[derive(Clone, Copy)]
struct EpollEvent {
    events: u32,
    data: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timespec {
    tv_sec: c_long,
    tv_nsec: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ITimerSpec {
    it_interval: Timespec,
    it_value: Timespec,
}

#[repr(C)]
struct SignalfdSiginfo {
    ssi_signo: u32,
    ssi_errno: i32,
    ssi_code: i32,
    ssi_pid: u32,
    ssi_uid: u32,
    ssi_fd: i32,
    ssi_tid: u32,
    ssi_band: u32,
    ssi_overrun: u32,
    ssi_trapno: u32,
    ssi_status: i32,
    _rest: [u8; 84],
}

mod raw_poll {
    use super::{EpollEvent, ITimerSpec, PollFd};
    use crate::unix::SigSet;

    extern "C" {
        pub(super) fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
        pub(super) fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        pub(super) fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
        pub(super) fn write(fd: i32, buf: *const u8, count: usize) -> isize;
        pub(super) fn dup2(oldfd: i32, newfd: i32) -> i32;
        pub(super) fn dup3(oldfd: i32, newfd: i32, flags: i32) -> i32;
        pub(super) fn epoll_create1(flags: i32) -> i32;
        pub(super) fn epoll_ctl(epfd: i32, op: i32, fd: i32, event: *mut EpollEvent) -> i32;
        pub(super) fn epoll_wait(
            epfd: i32,
            events: *mut EpollEvent,
            maxevents: i32,
            timeout: i32,
        ) -> i32;
        pub(super) fn sigprocmask(how: i32, set: *const SigSet, oldset: *mut SigSet) -> i32;
        pub(super) fn signalfd(fd: i32, mask: *const SigSet, flags: i32) -> i32;
        pub(super) fn timerfd_create(clockid: i32, flags: i32) -> i32;
        pub(super) fn timerfd_settime(
            fd: i32,
            flags: i32,
            new_value: *const ITimerSpec,
            old_value: *mut ITimerSpec,
        ) -> i32;
        pub(super) fn eventfd(initval: u32, flags: i32) -> i32;
    }
}

pub fn fd_poll(
    handles: FolVec<FolInt>,
    events: FolVec<FolInt>,
    timeout_ms: FolInt,
) -> FolVec<FolInt> {
    let hs = handles.as_slice();
    let evs = events.as_slice();
    if hs.len() != evs.len() {
        note_os_error(&io::Error::new(
            io::ErrorKind::InvalidInput,
            "fd_poll handles and events lengths differ",
        ));
        return FolVec::from_items(Vec::new());
    }
    if hs.is_empty() {
        if timeout_ms > 0 {
            let ms = timeout_ms.min(i32::MAX as i64) as u64;
            std::thread::sleep(Duration::from_millis(ms));
        }
        clear_os_error();
        return FolVec::from_items(Vec::new());
    }
    let table = fd_table();
    let mut resolved = Vec::with_capacity(hs.len());
    let mut pfds = Vec::with_capacity(hs.len());
    for (&h, &ev) in hs.iter().zip(evs.iter()) {
        match table.resolve(h) {
            Ok(entry) => {
                pfds.push(PollFd {
                    fd: entry.raw_fd(),
                    events: (ev & 0xffff) as i16,
                    revents: 0,
                });
                resolved.push((h, entry));
            }
            Err(error) => {
                note_os_error(&error);
                return FolVec::from_items(Vec::new());
            }
        }
    }

    let deadline = if timeout_ms >= 0 {
        Instant::now().checked_add(Duration::from_millis(timeout_ms as u64))
    } else {
        None
    };
    loop {
        let slice_ms = match deadline {
            None => -1,
            Some(end) => {
                let rem = end.saturating_duration_since(Instant::now());
                rem.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
            }
        };
        let rc = unsafe { raw_poll::poll(pfds.as_mut_ptr(), pfds.len(), slice_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                if any_signal_pending() {
                    note_os_error(&err);
                    return FolVec::from_items(Vec::new());
                }
                if deadline.is_some_and(|end| Instant::now() >= end) {
                    clear_os_error();
                    return FolVec::from_items(Vec::new());
                }
                continue;
            }
            note_os_error(&err);
            return FolVec::from_items(Vec::new());
        }
        let mut out = Vec::with_capacity((rc as usize) * 2);
        for (pfd, (h, _)) in pfds.iter().zip(resolved.iter()) {
            if pfd.revents != 0 {
                out.push(*h);
                out.push((pfd.revents as u16) as FolInt);
            }
        }
        clear_os_error();
        return FolVec::from_items(out);
    }
}

pub fn fd_set_nonblock(handle: FolInt, enable: FolBool) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let raw = entry.raw_fd();
        let flags = unsafe { raw_poll::fcntl(raw, F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        let next = if enable {
            flags | O_NONBLOCK
        } else {
            flags & !O_NONBLOCK
        };
        if unsafe { raw_poll::fcntl(raw, F_SETFL, next) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn fd_read(handle: FolInt, count: FolInt) -> FolVec<u8> {
    if count < 0 {
        note_os_error(&io::Error::new(
            io::ErrorKind::InvalidInput,
            "negative read count",
        ));
        return FolVec::from_items(Vec::new());
    }
    let entry = match fd_table().resolve(handle) {
        Ok(entry) => entry,
        Err(error) => {
            note_os_error(&error);
            return FolVec::from_items(Vec::new());
        }
    };
    if count == 0 {
        clear_os_error();
        return FolVec::from_items(Vec::new());
    }
    let read_len = usize::try_from(count)
        .unwrap_or(MAX_IO_CHUNK)
        .min(MAX_IO_CHUNK);
    let mut buf = match alloc_io_buffer(read_len) {
        Ok(buf) => buf,
        Err(error) => {
            note_os_error(&error);
            return FolVec::from_items(Vec::new());
        }
    };
    let raw = entry.raw_fd();
    match eintr_retry(|| unsafe { raw_poll::read(raw, buf.as_mut_ptr(), buf.len()) }) {
        Ok(n) => {
            clear_os_error();
            buf.truncate(n as usize);
            FolVec::from_items(buf)
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

pub fn fd_write(handle: FolInt, bytes: FolVec<u8>) -> FolInt {
    report_i64((|| {
        let payload = bytes.as_slice();
        let entry = fd_table().resolve(handle)?;
        if payload.is_empty() {
            return Ok(0);
        }
        let raw = entry.raw_fd();
        let n = eintr_retry(|| unsafe { raw_poll::write(raw, payload.as_ptr(), payload.len()) })?;
        Ok(n as FolInt)
    })())
}

pub fn fd_close(handle: FolInt) -> FolInt {
    if matches!(handle, STDIN_HANDLE | STDOUT_HANDLE | STDERR_HANDLE) {
        note_os_error(&io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot close reserved stdio handle",
        ));
        return -1;
    }
    match fd_table().remove(handle) {
        Some(_) => {
            clear_os_error();
            0
        }
        None => {
            note_os_error(&io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown file descriptor handle",
            ));
            -1
        }
    }
}

pub fn fd_dup(handle: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let owned = dup_cloexec(entry.raw_fd())?;
        fd_table().insert(FdResource::Raw(owned))
    })())
}

pub fn fd_adopt(raw: FolInt) -> FolInt {
    report_i64((|| {
        let raw_fd = i32::try_from(raw)
            .ok()
            .filter(|&fd| fd >= 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid raw fd"))?;
        let owned = dup_cloexec(raw_fd)?;
        fd_table().insert(FdResource::Raw(owned))
    })())
}

pub fn fd_raw(handle: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        Ok(entry.raw_fd() as FolInt)
    })())
}

pub fn fd_dup2(from: FolInt, to_fd: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(from)?;
        let dst = i32::try_from(to_fd)
            .ok()
            .filter(|&d| d >= 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid target fd"))?;
        let src = entry.raw_fd();
        if src == dst {
            return Ok(dst as FolInt);
        }
        let rc = fd_table().dup2_checked(dst, || {
            let rc = eintr_retry(|| {
                if dst <= 2 {
                    unsafe { raw_poll::dup2(src, dst) as isize }
                } else {
                    unsafe { raw_poll::dup3(src, dst, O_CLOEXEC) as isize }
                }
            })?;
            Ok(rc as i32)
        })?;
        Ok(rc as FolInt)
    })())
}

pub fn epoll_open() -> FolInt {
    report_i64((|| {
        let raw = unsafe { raw_poll::epoll_create1(EPOLL_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        fd_table().insert(FdResource::Epoll(owned))
    })())
}

pub fn epoll_ctl(ep: FolInt, op: FolInt, target: FolInt, events: FolInt) -> FolInt {
    report_i64((|| {
        let ep_entry = fd_table().resolve(ep)?;
        let target_entry = fd_table().resolve(target)?;
        let op_i32 = i32::try_from(op)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid epoll op"))?;
        let mut ev = EpollEvent {
            events: events as u32,
            data: target as u64,
        };
        let ev_ptr = if op_i32 == 2 {
            std::ptr::null_mut()
        } else {
            &mut ev as *mut EpollEvent
        };
        if unsafe { raw_poll::epoll_ctl(ep_entry.raw_fd(), op_i32, target_entry.raw_fd(), ev_ptr) }
            < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn epoll_wait(ep: FolInt, max_events: FolInt, timeout_ms: FolInt) -> FolVec<FolInt> {
    let cap = match usize::try_from(max_events) {
        Ok(n) if n > 0 && n <= 4096 => n,
        _ => {
            note_os_error(&io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid epoll max_events",
            ));
            return FolVec::from_items(Vec::new());
        }
    };
    let ep_entry = match fd_table().resolve(ep) {
        Ok(e) => e,
        Err(error) => {
            note_os_error(&error);
            return FolVec::from_items(Vec::new());
        }
    };
    let mut events = vec![EpollEvent { events: 0, data: 0 }; cap];
    let deadline = if timeout_ms >= 0 {
        Instant::now().checked_add(Duration::from_millis(timeout_ms as u64))
    } else {
        None
    };
    loop {
        let slice_ms = match deadline {
            None => -1,
            Some(end) => {
                let rem = end.saturating_duration_since(Instant::now());
                rem.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
            }
        };
        let rc = unsafe {
            raw_poll::epoll_wait(ep_entry.raw_fd(), events.as_mut_ptr(), cap as i32, slice_ms)
        };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                if any_signal_pending() {
                    note_os_error(&err);
                    return FolVec::from_items(Vec::new());
                }
                if deadline.is_some_and(|end| Instant::now() >= end) {
                    clear_os_error();
                    return FolVec::from_items(Vec::new());
                }
                continue;
            }
            note_os_error(&err);
            return FolVec::from_items(Vec::new());
        }
        let mut out = Vec::with_capacity((rc as usize) * 2);
        for ev in &events[..rc as usize] {
            let data = ev.data;
            let mask = ev.events;
            out.push(data as FolInt);
            out.push(mask as FolInt);
        }
        clear_os_error();
        return FolVec::from_items(out);
    }
}

fn signalfd_open_with<F>(signals: &[FolInt], open_fn: F) -> io::Result<FolInt>
where
    F: FnOnce(&SigSet) -> i32,
{
    let mut mask = SigSet::empty();
    for &sig in signals {
        let s = i32::try_from(sig)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid signal"))?;
        mask.add(s)?;
    }
    let mut oldset = SigSet::empty();
    if unsafe { raw_poll::sigprocmask(SIG_BLOCK, &mask, &mut oldset) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let raw = open_fn(&mask);
    if raw < 0 {
        let err = io::Error::last_os_error();
        let _ = unsafe { raw_poll::sigprocmask(SIG_SETMASK, &oldset, std::ptr::null_mut()) };
        return Err(err);
    }
    let owned = unsafe { OwnedFd::from_raw_fd(raw) };
    match fd_table().insert(FdResource::SignalFd(owned)) {
        Ok(handle) => Ok(handle),
        Err(err) => {
            let _ = unsafe { raw_poll::sigprocmask(SIG_SETMASK, &oldset, std::ptr::null_mut()) };
            Err(err)
        }
    }
}

pub fn signalfd_open(signals: FolVec<FolInt>) -> FolInt {
    report_i64(signalfd_open_with(signals.as_slice(), |mask| unsafe {
        raw_poll::signalfd(-1, mask, SFD_NONBLOCK | SFD_CLOEXEC)
    }))
}

pub fn signalfd_read(handle: FolInt) -> FolVec<FolInt> {
    let entry = match fd_table().resolve(handle) {
        Ok(e) => e,
        Err(error) => {
            note_os_error(&error);
            return FolVec::from_items(Vec::new());
        }
    };
    let mut info = std::mem::MaybeUninit::<SignalfdSiginfo>::zeroed();
    let size = std::mem::size_of::<SignalfdSiginfo>();
    let rc = match eintr_retry(|| unsafe {
        raw_poll::read(entry.raw_fd(), info.as_mut_ptr() as *mut u8, size)
    }) {
        Ok(n) => n,
        Err(err) => {
            if err.kind() == io::ErrorKind::WouldBlock {
                clear_os_error();
            } else {
                note_os_error(&err);
            }
            return FolVec::from_items(Vec::new());
        }
    };
    if (rc as usize) < size {
        note_os_error(&io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "short signalfd read",
        ));
        return FolVec::from_items(Vec::new());
    }
    let info = unsafe { info.assume_init() };
    clear_os_error();
    FolVec::from_items(vec![
        info.ssi_signo as FolInt,
        info.ssi_pid as FolInt,
        info.ssi_uid as FolInt,
        info.ssi_status as FolInt,
    ])
}

pub fn timerfd_open(monotonic: FolBool) -> FolInt {
    report_i64((|| {
        let clock = if monotonic {
            CLOCK_MONOTONIC
        } else {
            CLOCK_REALTIME
        };
        let raw = unsafe { raw_poll::timerfd_create(clock, TFD_NONBLOCK | TFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        fd_table().insert(FdResource::TimerFd(owned))
    })())
}

fn ms_to_timespec(ms: FolInt) -> io::Result<Timespec> {
    if ms < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "negative timer duration",
        ));
    }
    let sec = c_long::try_from(ms / 1000)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "timer duration overflow"))?;
    let nsec = c_long::try_from((ms % 1000) * 1_000_000)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "timer duration overflow"))?;
    Ok(Timespec {
        tv_sec: sec,
        tv_nsec: nsec,
    })
}

pub fn timerfd_arm(handle: FolInt, initial_ms: FolInt, interval_ms: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let spec = ITimerSpec {
            it_interval: ms_to_timespec(interval_ms)?,
            it_value: ms_to_timespec(initial_ms)?,
        };
        if unsafe { raw_poll::timerfd_settime(entry.raw_fd(), 0, &spec, std::ptr::null_mut()) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn timerfd_read(handle: FolInt) -> FolInt {
    let entry = match fd_table().resolve(handle) {
        Ok(e) => e,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    let mut expirations = 0u64;
    let rc = match eintr_retry(|| unsafe {
        raw_poll::read(entry.raw_fd(), &mut expirations as *mut u64 as *mut u8, 8)
    }) {
        Ok(n) => n,
        Err(err) => {
            if err.kind() == io::ErrorKind::WouldBlock {
                clear_os_error();
                return 0;
            }
            note_os_error(&err);
            return -1;
        }
    };
    if rc != 8 {
        note_os_error(&io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "short timerfd read",
        ));
        return -1;
    }
    clear_os_error();
    expirations.min(i64::MAX as u64) as FolInt
}

pub fn eventfd_open(initial: FolInt) -> FolInt {
    report_i64((|| {
        let initval = u32::try_from(initial)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid eventfd initial"))?;
        let raw = unsafe { raw_poll::eventfd(initval, EFD_NONBLOCK | EFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        fd_table().insert(FdResource::EventFd(owned))
    })())
}

pub fn eventfd_signal(handle: FolInt, delta: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let val = u64::try_from(delta)
            .ok()
            .filter(|&v| v > 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid eventfd delta"))?;
        let bytes = val.to_ne_bytes();
        let rc = eintr_retry(|| unsafe { raw_poll::write(entry.raw_fd(), bytes.as_ptr(), 8) })?;
        if rc != 8 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short eventfd write",
            ));
        }
        Ok(0)
    })())
}

pub fn eventfd_read(handle: FolInt) -> FolInt {
    let entry = match fd_table().resolve(handle) {
        Ok(e) => e,
        Err(error) => {
            note_os_error(&error);
            return -1;
        }
    };
    let mut val = 0u64;
    let rc = match eintr_retry(|| unsafe {
        raw_poll::read(entry.raw_fd(), &mut val as *mut u64 as *mut u8, 8)
    }) {
        Ok(n) => n,
        Err(err) => {
            if err.kind() == io::ErrorKind::WouldBlock {
                clear_os_error();
                return 0;
            }
            note_os_error(&err);
            return -1;
        }
    };
    if rc != 8 {
        note_os_error(&io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "short eventfd read",
        ));
        return -1;
    }
    clear_os_error();
    val.min(i64::MAX as u64) as FolInt
}

std::thread_local! {
    static LAST_IOCTL_RC: std::cell::Cell<FolInt> = const { std::cell::Cell::new(0) };
}

pub fn fd_ioctl_rc() -> FolInt {
    LAST_IOCTL_RC.with(|cell| cell.get())
}

enum AllowedPtrIoctl {
    None,
    I32,
    Winsize,
}

fn allowlist_ptr_ioctl(request: FolInt) -> io::Result<(u32, AllowedPtrIoctl)> {
    let req = u32::try_from(request)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "unsupported ioctl request"))?;
    let kind = match req {
        FIONREAD | TIOCOUTQ | TIOCGPGRP | TIOCSPGRP | TIOCMGET | TIOCMBIS | TIOCMBIC | TIOCMSET
        | FIONBIO => AllowedPtrIoctl::I32,
        TIOCGWINSZ | TIOCSWINSZ => AllowedPtrIoctl::Winsize,
        TIOCNOTTY | TIOCEXCL | TIOCNXCL | FIOCLEX | FIONCLEX => AllowedPtrIoctl::None,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported ioctl request",
            ))
        }
    };
    Ok((req, kind))
}

fn allowlist_int_ioctl(request: FolInt, value: FolInt) -> io::Result<(u32, i32)> {
    let req = u32::try_from(request)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "unsupported ioctl request"))?;
    let arg = i32::try_from(value)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid ioctl integer arg"))?;
    let valid = match req {
        TIOCSCTTY => matches!(arg, 0 | 1),
        TCFLSH => matches!(arg, 0..=2),
        TCXONC => matches!(arg, 0..=3),
        TCSBRK | TCSBRKP => arg >= 0,
        TIOCNOTTY | TIOCEXCL | TIOCNXCL | FIOCLEX | FIONCLEX => arg == 0,
        _ => false,
    };
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported ioctl request or argument",
        ));
    }
    Ok((req, arg))
}

pub fn fd_ioctl(handle: FolInt, request: FolInt, bytes: FolVec<u8>) -> FolVec<u8> {
    let mut buf = bytes.as_slice().to_vec();
    let (req, kind) = match allowlist_ptr_ioctl(request) {
        Ok(spec) => spec,
        Err(error) => {
            note_os_error(&error);
            LAST_IOCTL_RC.with(|cell| cell.set(-1));
            return FolVec::from_items(buf);
        }
    };
    let expected_len = match kind {
        AllowedPtrIoctl::None => 0,
        AllowedPtrIoctl::I32 => 4,
        AllowedPtrIoctl::Winsize => 8,
    };
    if buf.len() != expected_len {
        note_os_error(&io::Error::new(
            io::ErrorKind::InvalidInput,
            "ioctl buffer size mismatch",
        ));
        LAST_IOCTL_RC.with(|cell| cell.set(-1));
        return FolVec::from_items(buf);
    }
    let entry = match fd_table().resolve(handle) {
        Ok(e) => e,
        Err(error) => {
            note_os_error(&error);
            LAST_IOCTL_RC.with(|cell| cell.set(-1));
            return FolVec::from_items(buf);
        }
    };
    let raw = entry.raw_fd();
    let result = match kind {
        AllowedPtrIoctl::None => {
            eintr_retry(|| unsafe { ioctl_ptr::<u8>(raw, req, std::ptr::null_mut()) as isize })
        }
        AllowedPtrIoctl::I32 => {
            let mut arg = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
            let res = eintr_retry(|| unsafe { ioctl_ptr(raw, req, &mut arg) as isize });
            if res.is_ok() {
                buf.copy_from_slice(&arg.to_ne_bytes());
            }
            res
        }
        AllowedPtrIoctl::Winsize => {
            let mut arg = [
                u16::from_ne_bytes([buf[0], buf[1]]),
                u16::from_ne_bytes([buf[2], buf[3]]),
                u16::from_ne_bytes([buf[4], buf[5]]),
                u16::from_ne_bytes([buf[6], buf[7]]),
            ];
            let res = eintr_retry(|| unsafe { ioctl_ptr(raw, req, &mut arg) as isize });
            if res.is_ok() {
                for (i, word) in arg.iter().enumerate() {
                    buf[i * 2..i * 2 + 2].copy_from_slice(&word.to_ne_bytes());
                }
            }
            res
        }
    };
    match result {
        Ok(rc) => {
            clear_os_error();
            LAST_IOCTL_RC.with(|cell| cell.set(rc as FolInt));
            FolVec::from_items(buf)
        }
        Err(error) => {
            note_os_error(&error);
            LAST_IOCTL_RC.with(|cell| cell.set(-1));
            FolVec::from_items(buf)
        }
    }
}

pub fn fd_ioctl_int(handle: FolInt, request: FolInt, value: FolInt) -> FolInt {
    report_i64((|| {
        let (req, arg) = allowlist_int_ioctl(request, value)?;
        let entry = fd_table().resolve(handle)?;
        let raw = entry.raw_fd();
        let rc = eintr_retry(|| unsafe { ioctl_int(raw, req, arg) as isize })?;
        Ok(rc as FolInt)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::std::{os_error_kind, pipe_open};

    #[test]
    fn poll_and_event_struct_sizes_match_linux_abi() {
        let expected_epoll = if cfg!(target_arch = "x86_64") { 12 } else { 16 };
        assert_eq!(std::mem::size_of::<EpollEvent>(), expected_epoll);
        assert_eq!(std::mem::size_of::<SignalfdSiginfo>(), 128);
    }

    #[test]
    fn fd_ioctl_rejects_unknown_requests_and_wrong_buffer_sizes() {
        let pipe = pipe_open();
        let (pr, pw) = (pipe.as_slice()[0], pipe.as_slice()[1]);

        let _ = fd_ioctl(pr, 0xDEAD_BEEF, FolVec::from_items(vec![0u8; 4]));
        assert_eq!(fd_ioctl_rc(), -1);
        assert_eq!(os_error_kind(), 13);

        // Undersized buffer for FIONREAD must be rejected without calling ioctl.
        let _ = fd_ioctl(pr, FIONREAD as FolInt, FolVec::from_items(vec![0u8; 1]));
        assert_eq!(fd_ioctl_rc(), -1);
        assert_eq!(os_error_kind(), 13);

        // Pointer-taking ioctl FIONREAD must be rejected by fd_ioctl_int.
        assert_eq!(fd_ioctl_int(pr, FIONREAD as FolInt, 0), -1);
        assert_eq!(os_error_kind(), 13);

        // Valid FIONREAD with exact 4-byte buffer succeeds.
        assert_eq!(fd_write(pw, FolVec::from_items(vec![1, 2, 3])), 3);
        let out = fd_ioctl(pr, FIONREAD as FolInt, FolVec::from_items(vec![0u8; 4]));
        assert_eq!(fd_ioctl_rc(), 0);
        assert_eq!(i32::from_ne_bytes(out.as_slice().try_into().unwrap()), 3);

        assert_eq!(fd_close(pr), 0);
        assert_eq!(fd_close(pw), 0);
    }

    #[test]
    fn fd_dup2_refuses_to_clobber_fd_owned_by_runtime() {
        let pipe = pipe_open();
        let (pr, pw) = (pipe.as_slice()[0], pipe.as_slice()[1]);
        let raw_w = fd_raw(pw);
        assert!(raw_w >= 3);
        assert_eq!(fd_dup2(pr, raw_w), -1);
        assert_eq!(os_error_kind(), 13);
        assert_eq!(fd_close(pr), 0);
        assert_eq!(fd_close(pw), 0);
    }

    #[test]
    fn fd_poll_and_epoll_wait_handle_i64_max_timeout_without_panic() {
        let ev = eventfd_open(1);
        assert!(ev >= 100);
        let polled = fd_poll(
            FolVec::from_items(vec![ev]),
            FolVec::from_items(vec![1]),
            i64::MAX,
        );
        assert_eq!(polled.as_slice(), &[ev, 1]);

        let ep = epoll_open();
        assert!(ep >= 100);
        assert_eq!(epoll_ctl(ep, 1, ev, 1), 0);
        let ready = epoll_wait(ep, 4, i64::MAX);
        assert_eq!(ready.as_slice(), &[ev, 1]);

        assert_eq!(fd_close(ep), 0);
        assert_eq!(fd_close(ev), 0);
    }

    #[test]
    fn timerfd_and_eventfd_read_reject_short_reads() {
        let pipe = pipe_open();
        let (pr, pw) = (pipe.as_slice()[0], pipe.as_slice()[1]);
        assert_eq!(fd_write(pw, FolVec::from_items(vec![7])), 1);
        assert_eq!(timerfd_read(pr), -1);
        assert_eq!(os_error_kind(), 15);

        assert_eq!(fd_write(pw, FolVec::from_items(vec![9])), 1);
        assert_eq!(eventfd_read(pr), -1);
        assert_eq!(os_error_kind(), 15);

        assert_eq!(fd_close(pr), 0);
        assert_eq!(fd_close(pw), 0);
    }

    #[test]
    fn signalfd_open_restores_signal_mask_on_failure() {
        const SIGUSR2: i32 = 12;
        let mut before = SigSet::empty();
        assert_eq!(
            unsafe { raw_poll::sigprocmask(SIG_SETMASK, std::ptr::null(), &mut before) },
            0
        );
        let res = signalfd_open_with(&[SIGUSR2 as FolInt], |_| -1);
        assert!(res.is_err());
        let mut after = SigSet::empty();
        assert_eq!(
            unsafe { raw_poll::sigprocmask(SIG_SETMASK, std::ptr::null(), &mut after) },
            0
        );
        assert_eq!(before.val, after.val);
    }

    #[test]
    fn fd_read_caps_extreme_counts_without_aborting() {
        let pipe = pipe_open();
        let (pr, pw) = (pipe.as_slice()[0], pipe.as_slice()[1]);
        assert_eq!(fd_write(pw, FolVec::from_items(b"hi".to_vec())), 2);
        let data = fd_read(pr, i64::MAX);
        assert_eq!(data.as_slice(), b"hi");
        assert_eq!(os_error_kind(), 0);
        assert_eq!(fd_close(pr), 0);
        assert_eq!(fd_close(pw), 0);
    }
}
