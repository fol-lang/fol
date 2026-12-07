use std::ffi::{c_char, CStr};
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
const RLIM_INFINITY: u64 = u64::MAX;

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
    rlim_cur: u64,
    rlim_max: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
struct RUsage {
    ru_utime: Timeval,
    ru_stime: Timeval,
    ru_maxrss: i64,
    ru_ixrss: i64,
    ru_idrss: i64,
    ru_isrss: i64,
    ru_minflt: i64,
    ru_majflt: i64,
    ru_nswap: i64,
    ru_inblock: i64,
    ru_oublock: i64,
    ru_msgsnd: i64,
    ru_msgrcv: i64,
    ru_nsignals: i64,
    ru_nvcsw: i64,
    ru_nivcsw: i64,
    _musl_reserved: [i64; 16],
}

extern "C" {
    fn uname(buf: *mut UtsName) -> i32;
    fn gethostname(name: *mut c_char, len: usize) -> i32;
    fn getrlimit(resource: i32, rlim: *mut RLimit) -> i32;
    fn setrlimit(resource: i32, rlim: *const RLimit) -> i32;
    fn getrusage(who: i32, usage: *mut RUsage) -> i32;
    fn sysconf(name: i32) -> i64;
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

fn from_rlim(val: u64) -> FolInt {
    if val == RLIM_INFINITY {
        -1
    } else {
        val.min(i64::MAX as u64) as FolInt
    }
}

fn to_rlim(val: FolInt) -> io::Result<u64> {
    if val == -1 {
        Ok(RLIM_INFINITY)
    } else {
        u64::try_from(val)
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
    let user_us = usage
        .ru_utime
        .tv_sec
        .saturating_mul(1_000_000)
        .saturating_add(usage.ru_utime.tv_usec);
    let sys_us = usage
        .ru_stime
        .tv_sec
        .saturating_mul(1_000_000)
        .saturating_add(usage.ru_stime.tv_usec);
    FolVec::from_items(vec![
        user_us,
        sys_us,
        usage.ru_maxrss,
        usage.ru_minflt,
        usage.ru_majflt,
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
        let val = unsafe { sysconf(key) };
        if val < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(val as FolInt)
    })())
}

#[cfg(test)]
mod tests {
    use super::{RUsage, UtsName};
    use std::mem::size_of;

    #[test]
    fn sys_abi_struct_sizes_match_linux_abi() {
        assert_eq!(size_of::<UtsName>(), 390);
        assert_eq!(size_of::<RUsage>(), 272);
    }
}
