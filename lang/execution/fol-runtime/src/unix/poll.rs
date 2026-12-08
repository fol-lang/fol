use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use crate::memo::FolVec;
use crate::std::{clear_os_error, note_os_error};
use crate::unix::fd::{
    dup_cloexec, fd_table, FdResource, STDERR_HANDLE, STDIN_HANDLE, STDOUT_HANDLE,
};
use crate::unix::{any_signal_pending, eintr_retry, report_i64, SigSet};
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
const CLOCK_REALTIME: i32 = 0;
const CLOCK_MONOTONIC: i32 = 1;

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
    tv_sec: i64,
    tv_nsec: i64,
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

    let deadline =
        (timeout_ms >= 0).then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));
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
    let mut buf = vec![0u8; count as usize];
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
        let rc = if dst <= 2 {
            unsafe { raw_poll::dup2(src, dst) }
        } else {
            unsafe { raw_poll::dup3(src, dst, O_CLOEXEC) }
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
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
    let deadline =
        (timeout_ms >= 0).then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));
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

pub fn signalfd_open(signals: FolVec<FolInt>) -> FolInt {
    report_i64((|| {
        let mut mask = SigSet::empty();
        for &sig in signals.as_slice() {
            let s = i32::try_from(sig)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid signal"))?;
            mask.add(s)?;
        }
        if unsafe { raw_poll::sigprocmask(SIG_BLOCK, &mask, std::ptr::null_mut()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let raw = unsafe { raw_poll::signalfd(-1, &mask, SFD_NONBLOCK | SFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        fd_table().insert(FdResource::SignalFd(owned))
    })())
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
    let rc = unsafe { raw_poll::read(entry.raw_fd(), info.as_mut_ptr() as *mut u8, size) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::WouldBlock {
            clear_os_error();
        } else {
            note_os_error(&err);
        }
        return FolVec::from_items(Vec::new());
    }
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
    Ok(Timespec {
        tv_sec: ms / 1000,
        tv_nsec: (ms % 1000) * 1_000_000,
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
    let rc = unsafe { raw_poll::read(entry.raw_fd(), &mut expirations as *mut u64 as *mut u8, 8) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::WouldBlock {
            clear_os_error();
            return 0;
        }
        note_os_error(&err);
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
    let rc = unsafe { raw_poll::read(entry.raw_fd(), &mut val as *mut u64 as *mut u8, 8) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::WouldBlock {
            clear_os_error();
            return 0;
        }
        note_os_error(&err);
        return -1;
    }
    clear_os_error();
    val.min(i64::MAX as u64) as FolInt
}

#[cfg(target_env = "musl")]
extern "C" {
    fn ioctl(fd: i32, request: i32, ...) -> i32;
}

#[cfg(not(target_env = "musl"))]
extern "C" {
    fn ioctl(fd: i32, request: usize, ...) -> i32;
}

std::thread_local! {
    static LAST_IOCTL_RC: std::cell::Cell<FolInt> = const { std::cell::Cell::new(0) };
}

pub fn fd_ioctl_rc() -> FolInt {
    LAST_IOCTL_RC.with(|cell| cell.get())
}

pub fn fd_ioctl(handle: FolInt, request: FolInt, bytes: FolVec<u8>) -> FolVec<u8> {
    let mut buf = bytes.as_slice().to_vec();
    let entry = match fd_table().resolve(handle) {
        Ok(e) => e,
        Err(error) => {
            note_os_error(&error);
            LAST_IOCTL_RC.with(|cell| cell.set(-1));
            return FolVec::from_items(buf);
        }
    };
    let raw = entry.raw_fd();
    let ptr = if buf.is_empty() {
        std::ptr::null_mut()
    } else {
        buf.as_mut_ptr()
    };
    let result = eintr_retry(|| {
        #[cfg(target_env = "musl")]
        let rc = unsafe { ioctl(raw, request as i32, ptr) };
        #[cfg(not(target_env = "musl"))]
        let rc = unsafe { ioctl(raw, request as usize, ptr) };
        rc as isize
    });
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
        let entry = fd_table().resolve(handle)?;
        let raw = entry.raw_fd();
        let rc = eintr_retry(|| {
            #[cfg(target_env = "musl")]
            let rc = unsafe { ioctl(raw, request as i32, value as usize) };
            #[cfg(not(target_env = "musl"))]
            let rc = unsafe { ioctl(raw, request as usize, value as usize) };
            rc as isize
        })?;
        Ok(rc as FolInt)
    })())
}

#[cfg(test)]
mod tests {
    use super::{EpollEvent, SignalfdSiginfo};

    #[test]
    fn poll_and_event_struct_sizes_match_linux_abi() {
        let expected_epoll = if cfg!(target_arch = "x86_64") { 12 } else { 16 };
        assert_eq!(std::mem::size_of::<EpollEvent>(), expected_epoll);
        assert_eq!(std::mem::size_of::<SignalfdSiginfo>(), 128);
    }
}
