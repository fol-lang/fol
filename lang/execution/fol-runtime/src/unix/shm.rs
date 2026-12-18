use std::collections::HashMap;
use std::ffi::c_long;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use crate::memo::{FolStr, FolVec};
use crate::std::{clear_os_error, note_os_error};
use crate::unix::fd::{fd_table, FdResource};
use crate::unix::{alloc_io_buffer, cstring, report_i64};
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
    use std::ffi::{c_char, c_long};

    extern "C" {
        pub(super) fn memfd_create(name: *const c_char, flags: u32) -> i32;
        pub(super) fn open(path: *const c_char, oflag: i32, ...) -> i32;
        pub(super) fn unlink(path: *const c_char) -> i32;
        pub(super) fn ftruncate(fd: i32, length: c_long) -> i32;
        pub(super) fn mmap(
            addr: *mut u8,
            length: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: c_long,
        ) -> *mut u8;
        pub(super) fn munmap(addr: *mut u8, length: usize) -> i32;
        pub(super) fn msync(addr: *mut u8, length: usize, flags: i32) -> i32;
    }
}

struct MmapEntry {
    ptr: *mut u8,
    len: usize,
    prot: i32,
    lock: RwLock<()>,
}

unsafe impl Send for MmapEntry {}
unsafe impl Sync for MmapEntry {}

impl Drop for MmapEntry {
    fn drop(&mut self) {
        let _guard = self.lock.write().unwrap_or_else(|e| e.into_inner());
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
        let trunc_len = c_long::try_from(size)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "memfd size overflow"))?;
        let cname = cstring(name.as_str())?;
        let raw = unsafe { raw_shm::memfd_create(cname.as_ptr(), MFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        if size > 0 && unsafe { raw_shm::ftruncate(raw, trunc_len) } < 0 {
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
        let trunc_len = c_long::try_from(size)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "shm size overflow"))?;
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
        if size > 0 && unsafe { raw_shm::ftruncate(raw, trunc_len) } < 0 {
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
        let map_off = c_long::try_from(offset)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "mmap offset overflow"))?;
        let entry = fd_table().resolve(handle)?;
        let flags = if shared { MAP_SHARED } else { MAP_PRIVATE };
        let ptr = unsafe {
            raw_shm::mmap(
                std::ptr::null_mut(),
                len,
                prot_i32,
                flags,
                entry.raw_fd(),
                map_off,
            )
        };
        if ptr as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(mmap_table().insert(MmapEntry {
            ptr,
            len,
            prot: prot_i32,
            lock: RwLock::new(()),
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
        let _guard = entry.lock.read().unwrap_or_else(|e| e.into_inner());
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

pub fn mmap_read_bytes(map: FolInt, offset: FolInt, count: FolInt) -> FolVec<u8> {
    let result = (|| -> io::Result<Vec<u8>> {
        let n = usize::try_from(count)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "negative count"))?;
        let entry = mmap_table().get(map)?;
        let off = check_bounds(&entry, offset, n, false)?;
        let mut out = alloc_io_buffer(n)?;
        let _guard = entry.lock.read().unwrap_or_else(|e| e.into_inner());
        if n > 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(entry.ptr.add(off), out.as_mut_ptr(), n);
            }
        }
        Ok(out)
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

pub fn mmap_write_bytes(map: FolInt, offset: FolInt, bytes: FolVec<u8>) -> FolInt {
    report_i64((|| {
        let payload = bytes.as_slice();
        let entry = mmap_table().get(map)?;
        let off = check_bounds(&entry, offset, payload.len(), true)?;
        let _guard = entry.lock.write().unwrap_or_else(|e| e.into_inner());
        if !payload.is_empty() {
            unsafe {
                std::ptr::copy_nonoverlapping(payload.as_ptr(), entry.ptr.add(off), payload.len());
            }
        }
        Ok(payload.len() as FolInt)
    })())
}

pub fn mmap_read_u32(map: FolInt, byte_offset: FolInt) -> FolInt {
    report_i64((|| {
        let entry = mmap_table().get(map)?;
        let off = check_bounds(&entry, byte_offset, 4, false)?;
        let _guard = entry.lock.read().unwrap_or_else(|e| e.into_inner());
        let raw = unsafe { std::ptr::read_unaligned(entry.ptr.add(off) as *const u32) };
        Ok(u32::from_le(raw) as FolInt)
    })())
}

pub fn mmap_write_u32(map: FolInt, byte_offset: FolInt, value: FolInt) -> FolInt {
    report_i64((|| {
        let entry = mmap_table().get(map)?;
        let off = check_bounds(&entry, byte_offset, 4, true)?;
        let le = (value as u32).to_le();
        let _guard = entry.lock.write().unwrap_or_else(|e| e.into_inner());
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
        let _guard = entry.lock.write().unwrap_or_else(|e| e.into_inner());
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
        let stride = usize::try_from(stride_px)
            .ok()
            .filter(|&s| s > 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid stride_px"))?;
        let stride_bytes = stride
            .checked_mul(4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "stride_px overflow"))?;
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
        let max_rows = entry.len / stride_bytes;
        let x0 = usize::try_from(x.max(0)).unwrap_or(usize::MAX);
        let y0 = usize::try_from(y.max(0)).unwrap_or(usize::MAX);
        let x1_i64 = x.saturating_add(w);
        let x1 = if x1_i64 <= 0 {
            0
        } else {
            usize::try_from(x1_i64).unwrap_or(usize::MAX).min(stride)
        };
        let y1_i64 = y.saturating_add(h);
        let y1 = if y1_i64 <= 0 {
            0
        } else {
            usize::try_from(y1_i64).unwrap_or(usize::MAX).min(max_rows)
        };
        if x0 >= x1 || y0 >= y1 {
            return Ok(0);
        }
        if y1
            .checked_mul(stride_bytes)
            .is_none_or(|end| end > entry.len)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "mmap fill rect out of bounds",
            ));
        }
        let pixel = (value as u32).to_le();
        let _guard = entry.lock.write().unwrap_or_else(|e| e.into_inner());
        let mut written = 0usize;
        for row in y0..y1 {
            let row_off = row * stride_bytes + x0 * 4;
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
    alpha: FolVec<u8>,
    fg_rgb: FolInt,
    bg_rgb: FolInt,
) -> FolInt {
    report_i64((|| {
        let stride = usize::try_from(stride_px)
            .ok()
            .filter(|&s| s > 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid stride_px"))?;
        let stride_bytes = stride
            .checked_mul(4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "stride_px overflow"))?;
        if w <= 0 || h <= 0 {
            return Ok(0);
        }
        let gw = usize::try_from(w)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid glyph width"))?;
        let gh = usize::try_from(h)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid glyph height"))?;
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
        let max_rows = entry.len / stride_bytes;
        let fr = ((fg_rgb >> 16) & 0xff) as u32;
        let fg = ((fg_rgb >> 8) & 0xff) as u32;
        let fb = (fg_rgb & 0xff) as u32;
        let br = ((bg_rgb >> 16) & 0xff) as u32;
        let bg = ((bg_rgb >> 8) & 0xff) as u32;
        let bb = (bg_rgb & 0xff) as u32;
        let _guard = entry.lock.write().unwrap_or_else(|e| e.into_inner());
        let mut written = 0usize;
        for gy in 0..gh {
            let dy = y.saturating_add(gy as i64);
            if dy < 0 {
                continue;
            }
            let Ok(dy_u) = usize::try_from(dy) else {
                continue;
            };
            if dy_u >= max_rows {
                continue;
            }
            let row_off = dy_u * stride_bytes;
            for gx in 0..gw {
                let dx = x.saturating_add(gx as i64);
                if dx < 0 {
                    continue;
                }
                let Ok(dx_u) = usize::try_from(dx) else {
                    continue;
                };
                if dx_u >= stride {
                    continue;
                }
                let a = alphas[gy * gw + gx] as u32;
                let inv = 255 - a;
                let r = (fr * a + br * inv + 127) / 255;
                let g = (fg * a + bg * inv + 127) / 255;
                let b = (fb * a + bb * inv + 127) / 255;
                let pixel = (0xff00_0000u32 | (r << 16) | (g << 8) | b).to_le();
                let off = row_off + dx_u * 4;
                unsafe {
                    std::ptr::write_unaligned(entry.ptr.add(off) as *mut u32, pixel);
                }
                written += 1;
            }
        }
        Ok(written as FolInt)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::std::os_error_kind;
    use crate::unix::fd_close;

    #[test]
    fn mmap_fill_rect_and_blit_reject_stride_overflow() {
        let mem = memfd_create(FolStr::new("stride-test"), 64);
        assert!(mem >= 100);
        let map = mmap_open(mem, 0, 64, 3, true);
        assert!(map > 0);

        for bad_stride in [1i64 << 62, (1i64 << 62) + 1, i64::MAX, 0, -4] {
            assert_eq!(mmap_fill_rect_u32(map, bad_stride, 0, 0, 1, 1, 0xff), -1);
            assert_eq!(os_error_kind(), 13);
            assert_eq!(
                mmap_blit_alpha(
                    map,
                    bad_stride,
                    0,
                    0,
                    1,
                    1,
                    FolVec::from_items(vec![255]),
                    0xff0000,
                    0x000000
                ),
                -1
            );
            assert_eq!(os_error_kind(), 13);
        }

        assert_eq!(mmap_close(map), 0);
        assert_eq!(fd_close(mem), 0);
    }

    #[test]
    fn mmap_open_accepts_read_write_and_rejects_none_or_exec() {
        let mem = memfd_create(FolStr::new("prot-test"), 64);
        assert!(mem >= 100);
        assert_eq!(mmap_open(mem, 0, 64, 0, true), -1);
        assert_eq!(os_error_kind(), 13);
        assert_eq!(mmap_open(mem, 0, 64, 4, true), -1);
        assert_eq!(os_error_kind(), 13);
        let ro = mmap_open(mem, 0, 64, 1, true);
        assert!(ro > 0);
        assert_eq!(mmap_close(ro), 0);
        let rw = mmap_open(mem, 0, 64, 3, true);
        assert!(rw > 0);
        assert_eq!(mmap_close(rw), 0);
        assert_eq!(fd_close(mem), 0);
    }

    #[test]
    fn mmap_concurrent_reads_and_writes_are_synchronized() {
        let mem = memfd_create(FolStr::new("sync-test"), 4096);
        assert!(mem >= 100);
        let map = mmap_open(mem, 0, 4096, 3, true);
        assert!(map > 0);

        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for i in 0..200i64 {
                    assert_eq!(
                        mmap_write_bytes(map, 0, FolVec::from_items(vec![(i & 0xff) as u8; 64])),
                        64
                    );
                    assert!(mmap_fill_rect_u32(map, 16, 0, 0, 4, 4, 0xff00_0000 | i) >= 0);
                }
            });
            let reader = scope.spawn(|| {
                for _ in 0..200 {
                    let bytes = mmap_read_bytes(map, 0, 64);
                    assert_eq!(bytes.as_slice().len(), 64);
                    let _ = mmap_read_u32(map, 0);
                }
            });
            writer.join().unwrap();
            reader.join().unwrap();
        });

        assert_eq!(mmap_close(map), 0);
        assert_eq!(fd_close(mem), 0);
    }
}
