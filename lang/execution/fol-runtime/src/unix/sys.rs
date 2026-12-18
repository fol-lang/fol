use std::ffi::{c_char, c_long, c_ulong, CStr};
use std::io;
use std::mem::zeroed;

use crate::memo::{FolStr, FolVec};
use crate::std::{clear_os_error, note_os_error};
use crate::unix::report_i64;
use crate::value::{FolBool, FolInt};

const RLIMIT_STACK: i32 = 3;
const RLIMIT_CORE: i32 = 4;
const RLIMIT_NPROC: i32 = 6;
const RLIMIT_NOFILE: i32 = 7;
const RLIMIT_AS: i32 = 9;
const RLIM_INFINITY: c_ulong = c_ulong::MAX;

const RUSAGE_SELF: i32 = 0;
const RUSAGE_CHILDREN: i32 = -1;

const SC_CLK_TCK: i32 = 2;
const SC_OPEN_MAX: i32 = 4;
const SC_PAGESIZE: i32 = 30;
const SC_NPROCESSORS_ONLN: i32 = 84;

#[repr(C)]
struct UtsName {
    sysname: [c_char; 65],
    nodename: [c_char; 65],
    release: [c_char; 65],
    version: [c_char; 65],
    machine: [c_char; 65],
    domainname: [c_char; 65],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RLimit {
    rlim_cur: c_ulong,
    rlim_max: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timeval {
    tv_sec: c_long,
    tv_usec: c_long,
}

#[repr(C)]
struct RUsage {
    ru_utime: Timeval,
    ru_stime: Timeval,
    ru_maxrss: c_long,
    ru_ixrss: c_long,
    ru_idrss: c_long,
    ru_isrss: c_long,
    ru_minflt: c_long,
    ru_majflt: c_long,
    ru_nswap: c_long,
    ru_inblock: c_long,
    ru_oublock: c_long,
    ru_msgsnd: c_long,
    ru_msgrcv: c_long,
    ru_nsignals: c_long,
    ru_nvcsw: c_long,
    ru_nivcsw: c_long,
    _musl_reserved: [c_long; 16],
}

extern "C" {
    fn uname(buf: *mut UtsName) -> i32;
    fn gethostname(name: *mut c_char, len: usize) -> i32;
    fn getrlimit(resource: i32, rlim: *mut RLimit) -> i32;
    fn setrlimit(resource: i32, rlim: *const RLimit) -> i32;
    fn getrusage(who: i32, usage: *mut RUsage) -> i32;
    fn sysconf(name: i32) -> c_long;
    #[cfg(target_os = "linux")]
    fn __errno_location() -> *mut i32;
}

fn cbuf_to_string(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

pub fn sys_uname() -> FolVec<FolStr> {
    let mut info: UtsName = unsafe { zeroed() };
    if unsafe { uname(&mut info) } < 0 {
        note_os_error(&io::Error::last_os_error());
        return FolVec::from_items(Vec::new());
    }
    clear_os_error();
    FolVec::from_items(vec![
        FolStr::new(cbuf_to_string(&info.sysname)),
        FolStr::new(cbuf_to_string(&info.nodename)),
        FolStr::new(cbuf_to_string(&info.release)),
        FolStr::new(cbuf_to_string(&info.version)),
        FolStr::new(cbuf_to_string(&info.machine)),
    ])
}

pub fn sys_hostname() -> FolStr {
    let mut buf = [0 as c_char; 256];
    if unsafe { gethostname(buf.as_mut_ptr(), buf.len() - 1) } < 0 {
        note_os_error(&io::Error::last_os_error());
        return FolStr::new("");
    }
    buf[255] = 0;
    clear_os_error();
    FolStr::new(cbuf_to_string(&buf))
}

fn map_rlimit_resource(resource: FolInt) -> io::Result<i32> {
    match resource {
        1 => Ok(RLIMIT_NOFILE),
        2 => Ok(RLIMIT_AS),
        3 => Ok(RLIMIT_CORE),
        4 => Ok(RLIMIT_STACK),
        5 => Ok(RLIMIT_NPROC),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unknown rlimit resource",
        )),
    }
}

fn from_rlim(val: c_ulong) -> FolInt {
    if val == RLIM_INFINITY {
        -1
    } else {
        #[allow(clippy::unnecessary_cast)]
        let wide = val as u64;
        wide.min(i64::MAX as u64) as FolInt
    }
}

fn to_rlim(val: FolInt) -> io::Result<c_ulong> {
    if val == -1 {
        Ok(RLIM_INFINITY)
    } else {
        c_ulong::try_from(val)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid rlimit value"))
    }
}

pub fn sys_getrlimit(resource: FolInt) -> FolVec<FolInt> {
    let res = (|| -> io::Result<Vec<FolInt>> {
        let kind = map_rlimit_resource(resource)?;
        let mut lim = RLimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if unsafe { getrlimit(kind, &mut lim) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(vec![from_rlim(lim.rlim_cur), from_rlim(lim.rlim_max)])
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

pub fn sys_setrlimit(resource: FolInt, soft: FolInt, hard: FolInt) -> FolInt {
    report_i64((|| {
        let kind = map_rlimit_resource(resource)?;
        let lim = RLimit {
            rlim_cur: to_rlim(soft)?,
            rlim_max: to_rlim(hard)?,
        };
        if unsafe { setrlimit(kind, &lim) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn sys_getrusage(children: FolBool) -> FolVec<FolInt> {
    let who = if children {
        RUSAGE_CHILDREN
    } else {
        RUSAGE_SELF
    };
    let mut usage: RUsage = unsafe { zeroed() };
    if unsafe { getrusage(who, &mut usage) } < 0 {
        note_os_error(&io::Error::last_os_error());
        return FolVec::from_items(Vec::new());
    }
    clear_os_error();
    let user_us = (usage.ru_utime.tv_sec as i64)
        .saturating_mul(1_000_000)
        .saturating_add(usage.ru_utime.tv_usec as i64);
    let sys_us = (usage.ru_stime.tv_sec as i64)
        .saturating_mul(1_000_000)
        .saturating_add(usage.ru_stime.tv_usec as i64);
    FolVec::from_items(vec![
        user_us,
        sys_us,
        usage.ru_maxrss as FolInt,
        usage.ru_minflt as FolInt,
        usage.ru_majflt as FolInt,
    ])
}

pub fn sys_conf(name: FolInt) -> FolInt {
    report_i64((|| {
        let key = match name {
            1 => SC_PAGESIZE,
            2 => SC_OPEN_MAX,
            3 => SC_CLK_TCK,
            4 => SC_NPROCESSORS_ONLN,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unknown sysconf key",
                ))
            }
        };
        #[cfg(target_os = "linux")]
        unsafe {
            *__errno_location() = 0;
        }
        let val = unsafe { sysconf(key) };
        if val < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error().unwrap_or(0) != 0 {
                return Err(err);
            }
            return Ok(-1);
        }
        Ok(val as FolInt)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::std::os_error_kind;
    use std::mem::size_of;

    #[test]
    fn sys_abi_struct_sizes_match_linux_abi() {
        assert_eq!(size_of::<UtsName>(), 390);
        assert_eq!(size_of::<RUsage>(), 272);
    }

    #[test]
    fn sys_queries_and_sys_conf_clear_stale_errno() {
        let info = sys_uname();
        assert_eq!(info.as_slice().len(), 5);
        assert_eq!(info.as_slice()[0].as_str(), "Linux");
        assert!(!sys_hostname().as_str().is_empty());
        assert_eq!(sys_getrlimit(1).as_slice().len(), 2);
        assert_eq!(sys_getrusage(false).as_slice().len(), 5);

        // Seed thread-local errno with EINVAL before calling sys_conf.
        #[cfg(target_os = "linux")]
        unsafe {
            *__errno_location() = 22; // EINVAL
        }
        let pagesize = sys_conf(1);
        assert!(pagesize >= 4096);
        assert_eq!(os_error_kind(), 0);

        assert_eq!(sys_conf(99), -1);
        assert_eq!(os_error_kind(), 13);
    }
}
