use std::collections::HashMap;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::memo::{FolStr, FolVec};
use crate::std::{clear_os_error, note_os_error};
use crate::unix::fd::{fd_table, FdResource};
use crate::unix::{byte_slice, cstring, report_i64};
use crate::value::{FolBool, FolInt};

const MFD_CLOEXEC: u32 = 0x0001;
const O_RDWR: i32 = 2;
const O_CREAT: i32 = 0o100;
const O_EXCL: i32 = 0o200;
const O_CLOEXEC: i32 = 0o2000000;

const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_SHARED: i32 = 0x01;
const MAP_PRIVATE: i32 = 0x02;
const MS_SYNC: i32 = 4;

mod raw_shm {
    use std::ffi::c_char;

    extern "C" {
        pub(super) fn memfd_create(name: *const c_char, flags: u32) -> i32;
        pub(super) fn open(path: *const c_char, oflag: i32, ...) -> i32;
        pub(super) fn unlink(path: *const c_char) -> i32;
        pub(super) fn ftruncate(fd: i32, length: i64) -> i32;
        pub(super) fn mmap(
            addr: *mut u8,
            length: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut u8;
        pub(super) fn munmap(addr: *mut u8, length: usize) -> i32;
        pub(super) fn msync(addr: *mut u8, length: usize, flags: i32) -> i32;
    }
}

struct MmapEntry {
    ptr: *mut u8,
    len: usize,
    prot: i32,
}

unsafe impl Send for MmapEntry {}
unsafe impl Sync for MmapEntry {}

impl Drop for MmapEntry {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe {
                raw_shm::munmap(self.ptr, self.len);
            }
        }
    }
}

struct MmapTable {
    entries: Mutex<HashMap<FolInt, Arc<MmapEntry>>>,
    next: AtomicI64,
}

impl MmapTable {
    fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            next: AtomicI64::new(1),
        }
    }

    fn insert(&self, entry: MmapEntry) -> FolInt {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::new(entry));
        id
    }

    fn get(&self, id: FolInt) -> io::Result<Arc<MmapEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown mmap handle"))
    }

    fn remove(&self, id: FolInt) -> Option<Arc<MmapEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
    }
}

fn mmap_table() -> &'static MmapTable {
    static TABLE: OnceLock<MmapTable> = OnceLock::new();
    TABLE.get_or_init(MmapTable::new)
}

fn shm_dev_path(name: &str) -> io::Result<String> {
    let trimmed = name.strip_prefix('/').unwrap_or(name);
    if trimmed.is_empty() || trimmed.contains('/') || trimmed == "." || trimmed == ".." {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid shm name",
        ));
    }
    Ok(format!("/dev/shm/{trimmed}"))
}

pub fn memfd_create(name: FolStr, size: FolInt) -> FolInt {
    report_i64((|| {
        if size < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative memfd size",
            ));
        }
        let cname = cstring(name.as_str())?;
        let raw = unsafe { raw_shm::memfd_create(cname.as_ptr(), MFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        if size > 0 && unsafe { raw_shm::ftruncate(raw, size) } < 0 {
            return Err(io::Error::last_os_error());
        }
        fd_table().insert(FdResource::Memfd(owned))
    })())
}

pub fn shm_open(name: FolStr, mode: FolInt, size: FolInt) -> FolInt {
    report_i64((|| {
        if size < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative shm size",
            ));
        }
        let path = shm_dev_path(name.as_str())?;
        let cpath = cstring(&path)?;
        let flags = match mode {
            0 => O_RDWR | O_CLOEXEC,
            1 => O_RDWR | O_CREAT | O_CLOEXEC,
            2 => O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid shm_open mode",
                ))
            }
        };
        let raw = unsafe { raw_shm::open(cpath.as_ptr(), flags, 0o600u32) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        if size > 0 && unsafe { raw_shm::ftruncate(raw, size) } < 0 {
            return Err(io::Error::last_os_error());
        }
        fd_table().insert(FdResource::Memfd(owned))
    })())
}

pub fn shm_unlink(name: FolStr) -> FolInt {
    report_i64((|| {
        let path = shm_dev_path(name.as_str())?;
        let cpath = cstring(&path)?;
        if unsafe { raw_shm::unlink(cpath.as_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn mmap_open(
    handle: FolInt,
    offset: FolInt,
    length: FolInt,
    prot: FolInt,
    shared: FolBool,
) -> FolInt {
    report_i64((|| {
        if offset < 0 || length <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid mmap offset or length",
            ));
        }
        let len = usize::try_from(length)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "mmap length overflow"))?;
        let prot_i32 = (prot & (PROT_READ | PROT_WRITE) as FolInt) as i32;
        if prot_i32 == 0 || (prot & !((PROT_READ | PROT_WRITE) as FolInt)) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid mmap prot flags",
            ));
        }
        let entry = fd_table().resolve(handle)?;
        let flags = if shared { MAP_SHARED } else { MAP_PRIVATE };
        let ptr = unsafe {
            raw_shm::mmap(
                std::ptr::null_mut(),
                len,
                prot_i32,
                flags,
                entry.raw_fd(),
                offset,
            )
        };
        if ptr as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(mmap_table().insert(MmapEntry {
            ptr,
            len,
            prot: prot_i32,
        }))
    })())
}

pub fn mmap_close(map: FolInt) -> FolInt {
    match mmap_table().remove(map) {
        Some(_) => {
            clear_os_error();
            0
        }
        None => {
            note_os_error(&io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown mmap handle",
            ));
            -1
        }
    }
}

pub fn mmap_len(map: FolInt) -> FolInt {
    report_i64((|| {
        let entry = mmap_table().get(map)?;
        Ok(entry.len as FolInt)
    })())
}

pub fn mmap_sync(map: FolInt) -> FolInt {
    report_i64((|| {
        let entry = mmap_table().get(map)?;
        if unsafe { raw_shm::msync(entry.ptr, entry.len, MS_SYNC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

fn check_bounds(entry: &MmapEntry, offset: FolInt, len: usize, write: bool) -> io::Result<usize> {
    if write && (entry.prot & PROT_WRITE) == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "mmap is not writable",
        ));
    }
    if !write && (entry.prot & PROT_READ) == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "mmap is not readable",
        ));
    }
    let off = usize::try_from(offset)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "negative mmap offset"))?;
    let end = off
        .checked_add(len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "mmap range overflow"))?;
    if end > entry.len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mmap access out of bounds",
        ));
    }
    Ok(off)
}

pub fn mmap_read_bytes(map: FolInt, offset: FolInt, count: FolInt) -> FolVec<FolInt> {
    let result = (|| -> io::Result<Vec<FolInt>> {
        let n = usize::try_from(count)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "negative count"))?;
        let entry = mmap_table().get(map)?;
        let off = check_bounds(&entry, offset, n, false)?;
        let slice = unsafe { std::slice::from_raw_parts(entry.ptr.add(off), n) };
        Ok(slice.iter().map(|&b| b as FolInt).collect())
    })();
    match result {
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

pub fn mmap_write_bytes(map: FolInt, offset: FolInt, bytes: FolVec<FolInt>) -> FolInt {
    report_i64((|| {
        let payload = byte_slice(&bytes)?;
        let entry = mmap_table().get(map)?;
        let off = check_bounds(&entry, offset, payload.len(), true)?;
        unsafe {
            std::ptr::copy_nonoverlapping(payload.as_ptr(), entry.ptr.add(off), payload.len());
        }
        Ok(payload.len() as FolInt)
    })())
}

pub fn mmap_read_u32(map: FolInt, byte_offset: FolInt) -> FolInt {
    report_i64((|| {
        let entry = mmap_table().get(map)?;
        let off = check_bounds(&entry, byte_offset, 4, false)?;
        let raw = unsafe { std::ptr::read_unaligned(entry.ptr.add(off) as *const u32) };
        Ok(u32::from_le(raw) as FolInt)
    })())
}

pub fn mmap_write_u32(map: FolInt, byte_offset: FolInt, value: FolInt) -> FolInt {
    report_i64((|| {
        let entry = mmap_table().get(map)?;
        let off = check_bounds(&entry, byte_offset, 4, true)?;
        let le = (value as u32).to_le();
        unsafe {
            std::ptr::write_unaligned(entry.ptr.add(off) as *mut u32, le);
        }
        Ok(0)
    })())
}

pub fn mmap_fill_u32(map: FolInt, byte_offset: FolInt, count: FolInt, value: FolInt) -> FolInt {
    report_i64((|| {
        let n = usize::try_from(count)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "negative count"))?;
        let byte_len = n
            .checked_mul(4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "fill size overflow"))?;
        let entry = mmap_table().get(map)?;
        let off = check_bounds(&entry, byte_offset, byte_len, true)?;
        let pixel = (value as u32).to_le();
        unsafe {
            let base = entry.ptr.add(off);
            for i in 0..n {
                std::ptr::write_unaligned(base.add(i * 4) as *mut u32, pixel);
            }
        }
        Ok(n as FolInt)
    })())
}

pub fn mmap_fill_rect_u32(
    map: FolInt,
    stride_px: FolInt,
    x: FolInt,
    y: FolInt,
    w: FolInt,
    h: FolInt,
    value: FolInt,
) -> FolInt {
    report_i64((|| {
        if stride_px <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid stride_px",
            ));
        }
        if w <= 0 || h <= 0 {
            return Ok(0);
        }
        let entry = mmap_table().get(map)?;
        if (entry.prot & PROT_WRITE) == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "mmap is not writable",
            ));
        }
        let stride = stride_px as usize;
        let max_rows = entry.len / (stride * 4);
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = x.saturating_add(w).max(0).min(stride as i64) as usize;
        let y1 = y.saturating_add(h).max(0).min(max_rows as i64) as usize;
        if x0 >= x1 || y0 >= y1 {
            return Ok(0);
        }
        let pixel = (value as u32).to_le();
        let mut written = 0usize;
        for row in y0..y1 {
            let row_off = (row * stride + x0) * 4;
            let cols = x1 - x0;
            unsafe {
                let base = entry.ptr.add(row_off);
                for c in 0..cols {
                    std::ptr::write_unaligned(base.add(c * 4) as *mut u32, pixel);
                }
            }
            written += cols;
        }
        Ok(written as FolInt)
    })())
}

#[allow(clippy::too_many_arguments)]
pub fn mmap_blit_alpha(
    map: FolInt,
    stride_px: FolInt,
    x: FolInt,
    y: FolInt,
    w: FolInt,
    h: FolInt,
    alpha: FolVec<FolInt>,
    fg_rgb: FolInt,
    bg_rgb: FolInt,
) -> FolInt {
    report_i64((|| {
        if stride_px <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid stride_px",
            ));
        }
        if w <= 0 || h <= 0 {
            return Ok(0);
        }
        let gw = w as usize;
        let gh = h as usize;
        let needed = gw
            .checked_mul(gh)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "glyph size overflow"))?;
        let alphas = alpha.as_slice();
        if alphas.len() < needed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "alpha buffer smaller than w * h",
            ));
        }
        let entry = mmap_table().get(map)?;
        if (entry.prot & PROT_WRITE) == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "mmap is not writable",
            ));
        }
        let stride = stride_px as usize;
        let max_rows = entry.len / (stride * 4);
        let fr = ((fg_rgb >> 16) & 0xff) as u32;
        let fg = ((fg_rgb >> 8) & 0xff) as u32;
        let fb = (fg_rgb & 0xff) as u32;
        let br = ((bg_rgb >> 16) & 0xff) as u32;
        let bg = ((bg_rgb >> 8) & 0xff) as u32;
        let bb = (bg_rgb & 0xff) as u32;
        let mut written = 0usize;
        for gy in 0..gh {
            let dy = y.saturating_add(gy as i64);
            if dy < 0 || (dy as usize) >= max_rows {
                continue;
            }
            for gx in 0..gw {
                let dx = x.saturating_add(gx as i64);
                if dx < 0 || (dx as usize) >= stride {
                    continue;
                }
                let a = alphas[gy * gw + gx].clamp(0, 255) as u32;
                let inv = 255 - a;
                let r = (fr * a + br * inv + 127) / 255;
                let g = (fg * a + bg * inv + 127) / 255;
                let b = (fb * a + bb * inv + 127) / 255;
                let pixel = (0xff00_0000u32 | (r << 16) | (g << 8) | b).to_le();
                let off = ((dy as usize) * stride + (dx as usize)) * 4;
                unsafe {
                    std::ptr::write_unaligned(entry.ptr.add(off) as *mut u32, pixel);
                }
                written += 1;
            }
        }
        Ok(written as FolInt)
    })())
}
