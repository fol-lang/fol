use std::ffi::{c_char, CStr};
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use crate::memo::{FolStr, FolVec};
use crate::std::{clear_os_error, note_os_error, spawn_registered_child};
use crate::unix::fd::{dup_cloexec, fd_table, FdResource};
use crate::unix::{ioctl_int, ioctl_ptr, report_i64};
use crate::value::{FolBool, FolInt};

const O_RDWR: i32 = 2;
const O_NOCTTY: i32 = 0o400;
const O_CLOEXEC: i32 = 0o2000000;

const TIOCSCTTY: u32 = 0x540E;
const TIOCGWINSZ: u32 = 0x5413;
const TIOCSWINSZ: u32 = 0x5414;

const VTIME_IDX: usize = 5;
const VMIN_IDX: usize = 6;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Winsize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Termios {
    c_iflag: u32,
    c_oflag: u32,
    c_cflag: u32,
    c_lflag: u32,
    c_line: u8,
    c_cc: [u8; 32],
    c_ispeed: u32,
    c_ospeed: u32,
}

extern "C" {
    fn posix_openpt(flags: i32) -> i32;
    fn grantpt(fd: i32) -> i32;
    fn unlockpt(fd: i32) -> i32;
    fn ptsname_r(fd: i32, buf: *mut c_char, buflen: usize) -> i32;
    fn open(path: *const c_char, oflag: i32, ...) -> i32;
    fn isatty(fd: i32) -> i32;
    fn ttyname_r(fd: i32, buf: *mut c_char, buflen: usize) -> i32;
    fn tcgetattr(fd: i32, termios: *mut Termios) -> i32;
    fn tcsetattr(fd: i32, optional_actions: i32, termios: *const Termios) -> i32;
    fn tcgetpgrp(fd: i32) -> i32;
    fn tcsetpgrp(fd: i32, pgrp: i32) -> i32;
    fn setsid() -> i32;
}

fn to_u16_dim(val: FolInt, name: &str) -> io::Result<u16> {
    u16::try_from(val)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("invalid {name}")))
}

pub fn pty_open(cols: FolInt, rows: FolInt, xpix: FolInt, ypix: FolInt) -> FolVec<FolInt> {
    let result = (|| -> io::Result<(FolInt, FolInt)> {
        let mut ws = Winsize {
            ws_row: to_u16_dim(rows, "rows")?,
            ws_col: to_u16_dim(cols, "cols")?,
            ws_xpixel: to_u16_dim(xpix, "xpix")?,
            ws_ypixel: to_u16_dim(ypix, "ypix")?,
        };
        let first = fd_table().reserve(2)?;
        let master_raw = unsafe { posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC) };
        if master_raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let master = unsafe { OwnedFd::from_raw_fd(master_raw) };
        if unsafe { grantpt(master_raw) } < 0 || unsafe { unlockpt(master_raw) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut name_buf = [0 as c_char; 256];
        let rc = unsafe { ptsname_r(master_raw, name_buf.as_mut_ptr(), name_buf.len()) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        let slave_raw = unsafe { open(name_buf.as_ptr(), O_RDWR | O_NOCTTY | O_CLOEXEC) };
        if slave_raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let slave = unsafe { OwnedFd::from_raw_fd(slave_raw) };
        if (ws.ws_col > 0 || ws.ws_row > 0 || ws.ws_xpixel > 0 || ws.ws_ypixel > 0)
            && unsafe { ioctl_ptr(master_raw, TIOCSWINSZ, &mut ws) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        fd_table().insert_at(first, FdResource::PtyMaster(master));
        fd_table().insert_at(first + 1, FdResource::PtySlave(slave));
        Ok((first, first + 1))
    })();
    match result {
        Ok((master, slave)) => {
            clear_os_error();
            FolVec::from_items(vec![master, slave])
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(vec![-1, -1])
        }
    }
}

pub fn pty_spawn(
    slave: FolInt,
    program: FolStr,
    args: FolVec<FolStr>,
    cwd: FolStr,
    env_overrides: FolVec<FolStr>,
) -> FolInt {
    let prepare = || -> io::Result<Command> {
        let entry = fd_table().resolve(slave)?;
        let raw = entry.raw_fd();
        let stdin_fd = dup_cloexec(raw)?;
        let stdout_fd = dup_cloexec(raw)?;
        let stderr_fd = dup_cloexec(raw)?;
        let mut cmd = Command::new(program.as_str());
        cmd.args(args.as_slice().iter().map(|a| a.as_str()));
        if !cwd.as_str().is_empty() {
            cmd.current_dir(cwd.as_str());
        }
        for spec in env_overrides.as_slice() {
            let s = spec.as_str();
            if let Some((k, v)) = s.split_once('=') {
                cmd.env(k, v);
            } else if !s.is_empty() {
                cmd.env_remove(s);
            }
        }
        cmd.stdin(Stdio::from(std::fs::File::from(stdin_fd)))
            .stdout(Stdio::from(std::fs::File::from(stdout_fd)))
            .stderr(Stdio::from(std::fs::File::from(stderr_fd)));
        unsafe {
            cmd.pre_exec(|| {
                if setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                if ioctl_int(0, TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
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

pub fn pty_resize(
    master: FolInt,
    cols: FolInt,
    rows: FolInt,
    xpix: FolInt,
    ypix: FolInt,
) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(master)?;
        let mut ws = Winsize {
            ws_row: to_u16_dim(rows, "rows")?,
            ws_col: to_u16_dim(cols, "cols")?,
            ws_xpixel: to_u16_dim(xpix, "xpix")?,
            ws_ypixel: to_u16_dim(ypix, "ypix")?,
        };
        if unsafe { ioctl_ptr(entry.raw_fd(), TIOCSWINSZ, &mut ws) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn tty_isatty(handle: FolInt) -> FolBool {
    match fd_table().resolve(handle) {
        Ok(entry) => {
            clear_os_error();
            unsafe { isatty(entry.raw_fd()) == 1 }
        }
        Err(error) => {
            note_os_error(&error);
            false
        }
    }
}

pub fn tty_name(handle: FolInt) -> FolStr {
    let result = (|| -> io::Result<String> {
        let entry = fd_table().resolve(handle)?;
        let mut buf = [0 as c_char; 256];
        let rc = unsafe { ttyname_r(entry.raw_fd(), buf.as_mut_ptr(), buf.len()) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        let s = unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        Ok(s)
    })();
    match result {
        Ok(name) => {
            clear_os_error();
            FolStr::new(name)
        }
        Err(error) => {
            note_os_error(&error);
            FolStr::new("")
        }
    }
}

pub fn tty_size(handle: FolInt) -> FolVec<FolInt> {
    let result = (|| -> io::Result<Vec<FolInt>> {
        let entry = fd_table().resolve(handle)?;
        let mut ws = Winsize::default();
        if unsafe { ioctl_ptr(entry.raw_fd(), TIOCGWINSZ, &mut ws) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(vec![
            ws.ws_col as FolInt,
            ws.ws_row as FolInt,
            ws.ws_xpixel as FolInt,
            ws.ws_ypixel as FolInt,
        ])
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

pub fn tty_getattr(handle: FolInt) -> FolVec<FolInt> {
    let result = (|| -> io::Result<Vec<FolInt>> {
        let entry = fd_table().resolve(handle)?;
        let mut t = std::mem::MaybeUninit::<Termios>::zeroed();
        if unsafe { tcgetattr(entry.raw_fd(), t.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let t = unsafe { t.assume_init() };
        Ok(vec![
            t.c_iflag as FolInt,
            t.c_oflag as FolInt,
            t.c_cflag as FolInt,
            t.c_lflag as FolInt,
            t.c_cc[VMIN_IDX] as FolInt,
            t.c_cc[VTIME_IDX] as FolInt,
        ])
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

pub fn tty_setattr(handle: FolInt, action: FolInt, attrs: FolVec<FolInt>) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        if !matches!(action, 0..=2) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid tcsetattr action",
            ));
        }
        let [iflag, oflag, cflag, lflag, vmin, vtime] = *attrs.as_slice() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected 6 termios attributes",
            ));
        };
        let mut t = std::mem::MaybeUninit::<Termios>::zeroed();
        if unsafe { tcgetattr(entry.raw_fd(), t.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut t = unsafe { t.assume_init() };
        t.c_iflag = iflag as u32;
        t.c_oflag = oflag as u32;
        t.c_cflag = cflag as u32;
        t.c_lflag = lflag as u32;
        t.c_cc[VMIN_IDX] = vmin.clamp(0, 255) as u8;
        t.c_cc[VTIME_IDX] = vtime.clamp(0, 255) as u8;
        if unsafe { tcsetattr(entry.raw_fd(), action as i32, &t) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn tty_getpgrp(handle: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let pgid = unsafe { tcgetpgrp(entry.raw_fd()) };
        if pgid < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(pgid as FolInt)
    })())
}

pub fn tty_setpgrp(handle: FolInt, pgid: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(handle)?;
        let pgrp = i32::try_from(pgid)
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid pgid"))?;
        if unsafe { tcsetpgrp(entry.raw_fd(), pgrp) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::std::os_error_kind;
    use crate::unix::fd_close;
    use std::mem::size_of;

    #[test]
    fn pty_and_termios_struct_sizes_match_linux_abi() {
        assert_eq!(size_of::<Winsize>(), 8);
        assert_eq!(size_of::<Termios>(), 60);
    }

    #[test]
    fn pty_open_resize_and_termios_round_trip() {
        let pair = pty_open(80, 24, 0, 0);
        let (master, slave) = (pair.as_slice()[0], pair.as_slice()[1]);
        assert!(master >= 100 && slave >= 100);
        assert!(tty_isatty(master));
        assert!(tty_name(slave).as_str().starts_with("/dev/pts/"));
        assert_eq!(tty_size(master).as_slice(), &[80, 24, 0, 0]);
        assert_eq!(pty_resize(master, 100, 30, 0, 0), 0);
        assert_eq!(tty_size(master).as_slice(), &[100, 30, 0, 0]);

        let attrs = tty_getattr(slave);
        assert_eq!(attrs.as_slice().len(), 6);
        assert_eq!(tty_setattr(slave, 0, attrs), 0);
        assert_eq!(pty_resize(master, -1, 24, 0, 0), -1);
        assert_eq!(os_error_kind(), 13);

        assert_eq!(fd_close(slave), 0);
        assert_eq!(fd_close(master), 0);
    }
}
