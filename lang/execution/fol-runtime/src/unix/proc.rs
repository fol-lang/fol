use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use crate::memo::{FolStr, FolVec};
use crate::std::{
    child_wait_detail, clear_os_error, note_os_error, spawn_registered_child, ChildWaitDetail,
};
use crate::unix::fd::fd_table;
use crate::unix::{cstring, report_i64};
use crate::value::{FolBool, FolInt};

const SPAWN_NEW_PGROUP: FolInt = 1;
const SPAWN_NEW_SESSION: FolInt = 2;
const SPAWN_CLEAR_ENV: FolInt = 4;

const PR_SET_PDEATHSIG: i32 = 1;
const PR_SET_NAME: i32 = 15;

extern "C" {
    fn getppid() -> i32;
    fn getuid() -> u32;
    fn geteuid() -> u32;
    fn getgid() -> u32;
    fn getegid() -> u32;
    fn getpgid(pid: i32) -> i32;
    fn setpgid(pid: i32, pgid: i32) -> i32;
    fn setsid() -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn prctl(option: i32, arg2: usize, arg3: usize, arg4: usize, arg5: usize) -> i32;
}

pub fn process_ppid() -> FolInt {
    clear_os_error();
    unsafe { getppid() as FolInt }
}

pub fn process_ids() -> FolVec<FolInt> {
    clear_os_error();
    unsafe {
        FolVec::from_items(vec![
            getuid() as FolInt,
            geteuid() as FolInt,
            getgid() as FolInt,
            getegid() as FolInt,
        ])
    }
}

pub fn process_getpgid(pid: FolInt) -> FolInt {
    report_i64((|| {
        let p = i32::try_from(pid)
            .ok()
            .filter(|&v| v >= 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid pid"))?;
        let pgid = unsafe { getpgid(p) };
        if pgid < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(pgid as FolInt)
    })())
}

pub fn process_setpgid(pid: FolInt, pgid: FolInt) -> FolInt {
    report_i64((|| {
        let p = i32::try_from(pid)
            .ok()
            .filter(|&v| v >= 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid pid"))?;
        let g = i32::try_from(pgid)
            .ok()
            .filter(|&v| v >= 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid pgid"))?;
        if unsafe { setpgid(p, g) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn process_setsid() -> FolInt {
    report_i64((|| {
        let sid = unsafe { setsid() };
        if sid < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(sid as FolInt)
    })())
}

pub fn kill_pid(pid: FolInt, signum: FolInt) -> FolInt {
    report_i64((|| {
        let p = i32::try_from(pid)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid pid"))?;
        let sig = i32::try_from(signum)
            .ok()
            .filter(|&v| v >= 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid signal"))?;
        if unsafe { kill(p, sig) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn child_spawn_ex(
    program: FolStr,
    args: FolVec<FolStr>,
    cwd: FolStr,
    env: FolVec<FolStr>,
    streams: FolVec<FolInt>,
    flags: FolInt,
) -> FolInt {
    let prepare = || -> io::Result<Command> {
        let [input, output, error] = *streams.as_slice() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected three child streams",
            ));
        };
        let to_stdio = |sel: FolInt| -> io::Result<Stdio> {
            match sel {
                -1 => Ok(Stdio::null()),
                0 => Ok(Stdio::inherit()),
                h if h > 0 => {
                    let entry = fd_table().resolve(h)?;
                    let dup = crate::unix::fd::dup_cloexec(entry.raw_fd())?;
                    Ok(Stdio::from(std::fs::File::from(dup)))
                }
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid stream selector",
                )),
            }
        };
        let mut cmd = Command::new(program.as_str());
        cmd.args(args.as_slice().iter().map(|a| a.as_str()));
        if !cwd.as_str().is_empty() {
            cmd.current_dir(cwd.as_str());
        }
        if flags & SPAWN_CLEAR_ENV != 0 {
            cmd.env_clear();
        }
        for spec in env.as_slice() {
            let s = spec.as_str();
            if let Some((k, v)) = s.split_once('=') {
                cmd.env(k, v);
            } else if !s.is_empty() {
                cmd.env_remove(s);
            }
        }
        cmd.stdin(to_stdio(input)?)
            .stdout(to_stdio(output)?)
            .stderr(to_stdio(error)?);

        let new_session = (flags & SPAWN_NEW_SESSION) != 0;
        let new_pgroup = (flags & SPAWN_NEW_PGROUP) != 0;
        if new_session || new_pgroup {
            unsafe {
                cmd.pre_exec(move || {
                    if new_session {
                        if setsid() < 0 {
                            return Err(io::Error::last_os_error());
                        }
                    } else if new_pgroup && setpgid(0, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        Ok(cmd)
    };
    match prepare() {
        Ok(cmd) => spawn_registered_child(cmd),
        Err(error) => {
            note_os_error(&error);
            -1
        }
    }
}

pub fn child_wait_info(handle: FolInt, block: FolBool) -> FolVec<FolInt> {
    match child_wait_detail(handle, block) {
        Ok(ChildWaitDetail::Running) => {
            clear_os_error();
            FolVec::from_items(vec![0, 0])
        }
        Ok(ChildWaitDetail::Exited(code)) => {
            clear_os_error();
            FolVec::from_items(vec![1, code])
        }
        Ok(ChildWaitDetail::Signaled(sig)) => {
            clear_os_error();
            FolVec::from_items(vec![2, sig])
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(vec![-1, 0])
        }
    }
}

pub fn process_set_name(name: FolStr) -> FolInt {
    report_i64((|| {
        let text = name.as_str();
        let mut end = text.len().min(15);
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = &text[..end];
        if prefix.as_bytes().contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "process name contains NUL",
            ));
        }
        let cname = cstring(prefix)?;
        if unsafe { prctl(PR_SET_NAME, cname.as_ptr() as usize, 0, 0, 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn process_set_pdeathsig(signum: FolInt) -> FolInt {
    report_i64((|| {
        let sig = usize::try_from(signum)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid signal"))?;
        if unsafe { prctl(PR_SET_PDEATHSIG, sig, 0, 0, 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::std::{os_error_kind, pipe_open};
    use crate::unix::{fd_close, fd_read};

    #[test]
    fn process_set_name_preserves_utf8_prefix_at_15_byte_limit() {
        const PR_GET_NAME: i32 = 16;
        let mut prev_buf = [0u8; 16];
        assert_eq!(
            unsafe { prctl(PR_GET_NAME, prev_buf.as_mut_ptr() as usize, 0, 0, 0) },
            0
        );
        let prev_len = prev_buf.iter().position(|&b| b == 0).unwrap_or(16);
        let prev_name = String::from_utf8_lossy(&prev_buf[..prev_len]).into_owned();

        assert_eq!(process_set_name(FolStr::new("aaaaaaaaaaaaaaé")), 0);
        let mut cur_buf = [0u8; 16];
        assert_eq!(
            unsafe { prctl(PR_GET_NAME, cur_buf.as_mut_ptr() as usize, 0, 0, 0) },
            0
        );
        let cur_len = cur_buf.iter().position(|&b| b == 0).unwrap_or(16);
        assert_eq!(&cur_buf[..cur_len], b"aaaaaaaaaaaaaa");

        assert_eq!(process_set_name(FolStr::new(prev_name)), 0);
    }

    #[test]
    fn spawn_ex_clear_env_and_pgroup_match_std_os_flags() {
        let pipe = pipe_open();
        let (pr, pw) = (pipe.as_slice()[0], pipe.as_slice()[1]);
        let child = child_spawn_ex(
            FolStr::new("/bin/sh"),
            FolVec::from_items(vec![
                FolStr::new("-c"),
                FolStr::new("echo HOME=${HOME:-CLEARED}; echo ONLY=$ONLY_THIS"),
            ]),
            FolStr::new(""),
            FolVec::from_items(vec![FolStr::new("ONLY_THIS=yes")]),
            FolVec::from_items(vec![-1, pw, -1]),
            SPAWN_CLEAR_ENV,
        );
        assert!(child > 0);
        assert_eq!(fd_close(pw), 0);
        let info = child_wait_info(child, true);
        assert_eq!(info.as_slice(), &[1, 0]);
        let out = String::from_utf8_lossy(fd_read(pr, 256).as_slice()).into_owned();
        assert!(out.contains("HOME=CLEARED"), "output: {out:?}");
        assert!(out.contains("ONLY=yes"), "output: {out:?}");
        assert_eq!(fd_close(pr), 0);

        assert_eq!(process_getpgid(-1), -1);
        assert_eq!(os_error_kind(), 13);
    }
}
