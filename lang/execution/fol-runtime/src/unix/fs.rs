use std::ffi::{c_char, c_long, c_ulong, CStr};
use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::memo::{FolStr, FolVec};
use crate::std::{clear_os_error, mono_ns, note_os_error};
use crate::unix::fd::{fd_table, FdResource, ResolvedFd};
use crate::unix::{alloc_io_buffer, cstring, eintr_retry, report_i64, MAX_IO_CHUNK};
use crate::value::{FolBool, FolInt};

const AT_FDCWD: i32 = -100;
const UTIME_NOW: c_long = 1_073_741_823;
const UTIME_OMIT: c_long = 1_073_741_822;
const IN_NONBLOCK: i32 = 0o4000;
const IN_CLOEXEC: i32 = 0o2000000;

#[repr(C)]
struct Timespec {
    tv_sec: c_long,
    tv_nsec: c_long,
}

#[repr(C)]
struct StatVfs {
    f_bsize: c_ulong,
    f_frsize: c_ulong,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_favail: u64,
    f_fsid: c_ulong,
    f_flag: c_ulong,
    f_namemax: c_ulong,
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
    fn truncate(path: *const c_char, length: c_long) -> i32;
    fn ftruncate(fd: i32, length: c_long) -> i32;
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
    fn pread(fd: i32, buf: *mut u8, count: usize, offset: c_long) -> isize;
    fn pwrite(fd: i32, buf: *const u8, count: usize, offset: c_long) -> isize;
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
        let len = c_long::try_from(size)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "truncate size overflow"))?;
        let cpath = cstring(path.as_str())?;
        if unsafe { truncate(cpath.as_ptr(), len) } < 0 {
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
        let len = c_long::try_from(size)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "truncate size overflow"))?;
        let entry = fd_table().resolve(handle)?;
        if unsafe { ftruncate(entry.raw_fd(), len) } < 0 {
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

fn ns_to_utimespec(ns: FolInt) -> io::Result<Timespec> {
    if ns == -1 {
        Ok(Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_OMIT,
        })
    } else if ns == -2 {
        Ok(Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_NOW,
        })
    } else {
        let sec = c_long::try_from(ns.div_euclid(1_000_000_000))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "timestamp overflow"))?;
        let nsec = c_long::try_from(ns.rem_euclid(1_000_000_000))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "timestamp overflow"))?;
        Ok(Timespec {
            tv_sec: sec,
            tv_nsec: nsec,
        })
    }
}

pub fn file_utimens(path: FolStr, atime_ns: FolInt, mtime_ns: FolInt) -> FolInt {
    report_i64((|| {
        let cpath = cstring(path.as_str())?;
        let times = [ns_to_utimespec(atime_ns)?, ns_to_utimespec(mtime_ns)?];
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

pub fn file_pread(handle: FolInt, offset: FolInt, count: FolInt) -> FolVec<u8> {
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
    let off = match c_long::try_from(offset) {
        Ok(off) => off,
        Err(_) => {
            note_os_error(&io::Error::new(
                io::ErrorKind::InvalidInput,
                "pread offset overflow",
            ));
            return FolVec::from_items(Vec::new());
        }
    };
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
    match eintr_retry(|| unsafe { pread(raw, buf.as_mut_ptr(), buf.len(), off) }) {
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

pub fn file_pwrite(handle: FolInt, offset: FolInt, bytes: FolVec<u8>) -> FolInt {
    report_i64((|| {
        if offset < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative pwrite offset",
            ));
        }
        let off = c_long::try_from(offset)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "pwrite offset overflow"))?;
        let payload = bytes.as_slice();
        let entry = fd_table().resolve(handle)?;
        if payload.is_empty() {
            return Ok(0);
        }
        let raw = entry.raw_fd();
        let n = eintr_retry(|| unsafe { pwrite(raw, payload.as_ptr(), payload.len(), off) })?;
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
    let rc = match eintr_retry(|| unsafe { read(entry.raw_fd(), buf.as_mut_ptr(), buf.len()) }) {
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
    use super::*;
    use crate::std::{file_close, file_open, os_error_kind};
    use crate::unix::fd_close;
    use std::mem::size_of;

    #[test]
    fn fs_abi_struct_sizes_match_linux_abi() {
        assert_eq!(size_of::<StatVfs>(), 112);
        assert_eq!(size_of::<InotifyEvent>(), 16);
    }

    #[test]
    fn fs_pread_pwrite_caps_huge_count_and_inotify_reports_events() {
        let dir = std::env::temp_dir().join(format!("fol_fs_unit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = temp_file_in(
            FolStr::new(dir.to_string_lossy().into_owned()),
            FolStr::new("p-"),
        );
        assert!(!file.as_str().is_empty());

        let h = file_open(file.clone(), 3);
        assert!(h >= 100);
        assert_eq!(file_pwrite(h, 2, FolVec::from_items(b"xyz".to_vec())), 3);
        assert_eq!(file_pread(h, 2, i64::MAX).as_slice(), b"xyz");
        assert_eq!(os_error_kind(), 0);
        assert_eq!(file_pread(h, -1, 4).as_slice().len(), 0);
        assert_eq!(os_error_kind(), 13);
        assert_eq!(fd_truncate(h, 5), 0);
        assert_eq!(fd_stat(h).as_slice()[7], 5);
        assert_eq!(file_close(h), 0);

        let vfs = fs_statvfs(FolStr::new(dir.to_string_lossy().into_owned()));
        assert_eq!(vfs.as_slice().len(), 8);
        assert!(vfs.as_slice()[0] > 0);

        let ino = inotify_open();
        assert!(ino >= 100);
        let wd = inotify_watch(ino, FolStr::new(dir.to_string_lossy().into_owned()), 0x100);
        assert!(wd >= 0);
        assert!(inotify_read(ino).as_slice().is_empty());
        assert_eq!(os_error_kind(), 0);
        std::fs::write(dir.join("hit.txt"), b"1").unwrap();
        let evs = inotify_read(ino);
        assert!(evs.as_slice().iter().any(|s| s.as_str() == "hit.txt"));
        assert_eq!(inotify_unwatch(ino, wd), 0);
        assert_eq!(fd_close(ino), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
