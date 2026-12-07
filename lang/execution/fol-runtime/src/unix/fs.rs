use std::ffi::{c_char, CStr};
use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::memo::{FolStr, FolVec};
use crate::std::{clear_os_error, mono_ns, note_os_error};
use crate::unix::fd::{fd_table, FdResource, ResolvedFd};
use crate::unix::{byte_slice, cstring, eintr_retry, report_i64};
use crate::value::{FolBool, FolInt};

const AT_FDCWD: i32 = -100;
const UTIME_NOW: i64 = 1_073_741_823;
const UTIME_OMIT: i64 = 1_073_741_822;
const IN_NONBLOCK: i32 = 0o4000;
const IN_CLOEXEC: i32 = 0o2000000;

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[repr(C)]
struct StatVfs {
    f_bsize: u64,
    f_frsize: u64,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_favail: u64,
    f_fsid: u64,
    f_flag: u64,
    f_namemax: u64,
    _spare: [i32; 6],
}

#[repr(C)]
struct InotifyEvent {
    wd: i32,
    mask: u32,
    cookie: u32,
    len: u32,
}

extern "C" {
    fn chmod(path: *const c_char, mode: u32) -> i32;
    fn fchmod(fd: i32, mode: u32) -> i32;
    fn chown(path: *const c_char, owner: u32, group: u32) -> i32;
    fn lchown(path: *const c_char, owner: u32, group: u32) -> i32;
    fn fchown(fd: i32, owner: u32, group: u32) -> i32;
    fn truncate(path: *const c_char, length: i64) -> i32;
    fn ftruncate(fd: i32, length: i64) -> i32;
    fn link(oldpath: *const c_char, newpath: *const c_char) -> i32;
    fn mkfifo(path: *const c_char, mode: u32) -> i32;
    fn utimensat(
        dirfd: i32,
        pathname: *const c_char,
        times: *const [Timespec; 2],
        flags: i32,
    ) -> i32;
    fn umask(mask: u32) -> u32;
    fn statvfs(path: *const c_char, buf: *mut StatVfs) -> i32;
    fn pread(fd: i32, buf: *mut u8, count: usize, offset: i64) -> isize;
    fn pwrite(fd: i32, buf: *const u8, count: usize, offset: i64) -> isize;
    fn inotify_init1(flags: i32) -> i32;
    fn inotify_add_watch(fd: i32, pathname: *const c_char, mask: u32) -> i32;
    fn inotify_rm_watch(fd: i32, wd: i32) -> i32;
    fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
}

fn pack_metadata(meta: &std::fs::Metadata) -> Vec<FolInt> {
    let to_ns =
        |sec: i64, nsec: i64| -> FolInt { sec.saturating_mul(1_000_000_000).saturating_add(nsec) };
    vec![
        meta.dev() as FolInt,
        meta.ino() as FolInt,
        meta.mode() as FolInt,
        meta.nlink() as FolInt,
        meta.uid() as FolInt,
        meta.gid() as FolInt,
        meta.rdev() as FolInt,
        meta.size() as FolInt,
        meta.blksize() as FolInt,
        meta.blocks() as FolInt,
        to_ns(meta.atime(), meta.atime_nsec()),
        to_ns(meta.mtime(), meta.mtime_nsec()),
        to_ns(meta.ctime(), meta.ctime_nsec()),
    ]
}

pub fn temp_file_in(dir: FolStr, prefix: FolStr) -> FolStr {
    let base = if dir.as_str().is_empty() {
        std::env::temp_dir()
    } else {
        Path::new(dir.as_str()).to_path_buf()
    };
    let mut attempt = 0u32;
    loop {
        let candidate = base.join(format!(
            "{}{}-{}-{}",
            prefix.as_str(),
            std::process::id(),
            attempt,
            mono_ns()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => {
                clear_os_error();
                return FolStr::new(candidate.to_string_lossy().into_owned());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 64 => {
                attempt += 1;
            }
            Err(error) => {
                note_os_error(&error);
                return FolStr::new("");
            }
        }
    }
}

pub fn file_stat(path: FolStr, follow_links: FolBool) -> FolVec<FolInt> {
    let res = if follow_links {
        std::fs::metadata(path.as_str())
    } else {
        std::fs::symlink_metadata(path.as_str())
    };
    match res {
        Ok(meta) => {
            clear_os_error();
            FolVec::from_items(pack_metadata(&meta))
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

pub fn fd_stat(handle: FolInt) -> FolVec<FolInt> {
    let res = (|| -> io::Result<std::fs::Metadata> {
        match fd_table().resolve(handle)? {
            ResolvedFd::Stdio(raw) => {
                let dup = crate::unix::fd::dup_cloexec(raw)?;
                std::fs::File::from(dup).metadata()
            }
            ResolvedFd::Owned(entry) => entry.resource.try_clone_file()?.metadata(),
        }
    })();
    match res {
        Ok(meta) => {
            clear_os_error();
            FolVec::from_items(pack_metadata(&meta))
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

pub fn file_chmod(path: FolStr, mode: FolInt) -> FolInt {
    report_i64((|| {
        let cpath = cstring(path.as_str())?;
        let m = u32::try_from(mode)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid mode"))?;
        if unsafe { chmod(cpath.as_ptr(), m) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn fd_chmod(handle: FolInt, mode: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let m = u32::try_from(mode)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid mode"))?;
        if unsafe { fchmod(entry.raw_fd(), m) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

fn id_or_unchanged(val: FolInt) -> io::Result<u32> {
    if val == -1 {
        Ok(u32::MAX)
    } else {
        u32::try_from(val)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid uid or gid"))
    }
}

pub fn file_chown(path: FolStr, uid: FolInt, gid: FolInt, follow: FolBool) -> FolInt {
    report_i64((|| {
        let cpath = cstring(path.as_str())?;
        let u = id_or_unchanged(uid)?;
        let g = id_or_unchanged(gid)?;
        let rc = if follow {
            unsafe { chown(cpath.as_ptr(), u, g) }
        } else {
            unsafe { lchown(cpath.as_ptr(), u, g) }
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn fd_chown(handle: FolInt, uid: FolInt, gid: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let u = id_or_unchanged(uid)?;
        let g = id_or_unchanged(gid)?;
        if unsafe { fchown(entry.raw_fd(), u, g) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn file_truncate(path: FolStr, size: FolInt) -> FolInt {
    report_i64((|| {
        if size < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative truncate size",
            ));
        }
        let cpath = cstring(path.as_str())?;
        if unsafe { truncate(cpath.as_ptr(), size) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn fd_truncate(handle: FolInt, size: FolInt) -> FolInt {
    report_i64((|| {
        if size < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative truncate size",
            ));
        }
        let entry = fd_table().resolve(handle)?;
        if unsafe { ftruncate(entry.raw_fd(), size) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn file_hard_link(target: FolStr, link_path: FolStr) -> FolInt {
    report_i64((|| {
        let old = cstring(target.as_str())?;
        let new = cstring(link_path.as_str())?;
        if unsafe { link(old.as_ptr(), new.as_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn file_mkfifo(path: FolStr, mode: FolInt) -> FolInt {
    report_i64((|| {
        let cpath = cstring(path.as_str())?;
        let m = u32::try_from(mode)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid mode"))?;
        if unsafe { mkfifo(cpath.as_ptr(), m) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

fn ns_to_utimespec(ns: FolInt) -> Timespec {
    if ns == -1 {
        Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_OMIT,
        }
    } else if ns == -2 {
        Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_NOW,
        }
    } else {
        Timespec {
            tv_sec: ns.div_euclid(1_000_000_000),
            tv_nsec: ns.rem_euclid(1_000_000_000),
        }
    }
}

pub fn file_utimens(path: FolStr, atime_ns: FolInt, mtime_ns: FolInt) -> FolInt {
    report_i64((|| {
        let cpath = cstring(path.as_str())?;
        let times = [ns_to_utimespec(atime_ns), ns_to_utimespec(mtime_ns)];
        if unsafe { utimensat(AT_FDCWD, cpath.as_ptr(), &times, 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn fs_umask(mask: FolInt) -> FolInt {
    let m = (mask & 0o777) as u32;
    let prev = unsafe { umask(m) };
    clear_os_error();
    prev as FolInt
}

pub fn fs_statvfs(path: FolStr) -> FolVec<FolInt> {
    let res = (|| -> io::Result<Vec<FolInt>> {
        let cpath = cstring(path.as_str())?;
        let mut buf: StatVfs = unsafe { zeroed() };
        if unsafe { statvfs(cpath.as_ptr(), &mut buf) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(vec![
            buf.f_bsize as FolInt,
            buf.f_frsize as FolInt,
            buf.f_blocks as FolInt,
            buf.f_bfree as FolInt,
            buf.f_bavail as FolInt,
            buf.f_files as FolInt,
            buf.f_ffree as FolInt,
            buf.f_favail as FolInt,
        ])
    })();
    match res {
        Ok(out) => {
            clear_os_error();
            FolVec::from_items(out)
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

pub fn file_pread(handle: FolInt, offset: FolInt, count: FolInt) -> FolVec<FolInt> {
    if offset < 0 || count < 0 {
        note_os_error(&io::Error::new(
            io::ErrorKind::InvalidInput,
            "negative pread offset or count",
        ));
        return FolVec::from_items(Vec::new());
    }
    let entry = match fd_table().resolve(handle) {
        Ok(e) => e,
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
    match eintr_retry(|| unsafe { pread(raw, buf.as_mut_ptr(), buf.len(), offset) }) {
        Ok(n) => {
            clear_os_error();
            FolVec::from_items(buf[..n as usize].iter().map(|&b| b as FolInt).collect())
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(Vec::new())
        }
    }
}

pub fn file_pwrite(handle: FolInt, offset: FolInt, bytes: FolVec<FolInt>) -> FolInt {
    report_i64((|| {
        if offset < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative pwrite offset",
            ));
        }
        let payload = byte_slice(&bytes)?;
        let entry = fd_table().resolve(handle)?;
        if payload.is_empty() {
            return Ok(0);
        }
        let raw = entry.raw_fd();
        let n = eintr_retry(|| unsafe { pwrite(raw, payload.as_ptr(), payload.len(), offset) })?;
        Ok(n as FolInt)
    })())
}

pub fn inotify_open() -> FolInt {
    report_i64((|| {
        let raw = unsafe { inotify_init1(IN_NONBLOCK | IN_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        fd_table().insert(FdResource::Inotify(owned))
    })())
}

pub fn inotify_watch(handle: FolInt, path: FolStr, mask: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let cpath = cstring(path.as_str())?;
        let m = u32::try_from(mask)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid inotify mask"))?;
        let wd = unsafe { inotify_add_watch(entry.raw_fd(), cpath.as_ptr(), m) };
        if wd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(wd as FolInt)
    })())
}

pub fn inotify_unwatch(handle: FolInt, wd: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let wd_i32 = i32::try_from(wd)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid watch descriptor"))?;
        if unsafe { inotify_rm_watch(entry.raw_fd(), wd_i32) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn inotify_read(handle: FolInt) -> FolVec<FolStr> {
    let entry = match fd_table().resolve(handle) {
        Ok(e) => e,
        Err(error) => {
            note_os_error(&error);
            return FolVec::from_items(Vec::new());
        }
    };
    let mut buf = [0u8; 8192];
    let rc = unsafe { read(entry.raw_fd(), buf.as_mut_ptr(), buf.len()) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::WouldBlock {
            clear_os_error();
        } else {
            note_os_error(&err);
        }
        return FolVec::from_items(Vec::new());
    }
    let total = rc as usize;
    let hdr_size = size_of::<InotifyEvent>();
    let mut offset = 0usize;
    let mut out = Vec::new();
    while offset + hdr_size <= total {
        let ev =
            unsafe { std::ptr::read_unaligned(buf.as_ptr().add(offset) as *const InotifyEvent) };
        let name_start = offset + hdr_size;
        let name_end = (name_start + ev.len as usize).min(total);
        let name = if ev.len > 0 && name_start < name_end {
            let slice = &buf[name_start..name_end];
            let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
            CStr::from_bytes_with_nul(&slice[..nul.min(slice.len())])
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_else(|_| String::from_utf8_lossy(&slice[..nul]).into_owned())
        } else {
            String::new()
        };
        out.push(FolStr::new(ev.wd.to_string()));
        out.push(FolStr::new(ev.mask.to_string()));
        out.push(FolStr::new(name));
        offset = name_end;
    }
    clear_os_error();
    FolVec::from_items(out)
}

#[cfg(test)]
mod tests {
    use super::{InotifyEvent, StatVfs};
    use std::mem::size_of;

    #[test]
    fn fs_abi_struct_sizes_match_linux_abi() {
        assert_eq!(size_of::<StatVfs>(), 112);
        assert_eq!(size_of::<InotifyEvent>(), 16);
    }
}
