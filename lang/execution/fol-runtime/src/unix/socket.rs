use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

use crate::memo::{FolStr, FolVec};
use crate::std::{clear_os_error, note_os_error};
use crate::unix::fd::{fd_table, FdResource};
use crate::unix::{byte_slice, eintr_retry, report_i64};
use crate::value::FolInt;

const AF_UNIX: i32 = 1;
const SOCK_STREAM: i32 = 1;
const SOCK_DGRAM: i32 = 2;
const SOCK_SEQPACKET: i32 = 5;
const SOCK_CLOEXEC: i32 = 0o2000000;

const SOL_SOCKET: i32 = 1;
const IPPROTO_IPV6: i32 = 41;
const SO_REUSEADDR: i32 = 2;
const SO_ERROR: i32 = 4;
const SO_SNDBUF: i32 = 7;
const SO_RCVBUF: i32 = 8;
const SO_KEEPALIVE: i32 = 9;
const SO_REUSEPORT: i32 = 15;
const SO_PEERCRED: i32 = 17;
const IPV6_V6ONLY: i32 = 26;

const SCM_RIGHTS: i32 = 1;
const MSG_NOSIGNAL: i32 = 0x4000;
const MSG_CMSG_CLOEXEC: i32 = 0x4000_0000;

#[repr(C)]
struct SockaddrUn {
    sun_family: u16,
    sun_path: [u8; 108],
}

#[repr(C)]
struct IoVec {
    iov_base: *mut u8,
    iov_len: usize,
}

#[cfg(target_env = "musl")]
#[repr(C)]
struct Msghdr {
    msg_name: *mut u8,
    msg_namelen: u32,
    msg_iov: *mut IoVec,
    msg_iovlen: i32,
    _pad1: i32,
    msg_control: *mut u8,
    msg_controllen: u32,
    _pad2: i32,
    msg_flags: i32,
}

#[cfg(not(target_env = "musl"))]
#[repr(C)]
struct Msghdr {
    msg_name: *mut u8,
    msg_namelen: u32,
    msg_iov: *mut IoVec,
    msg_iovlen: usize,
    msg_control: *mut u8,
    msg_controllen: usize,
    msg_flags: i32,
}

#[cfg(target_env = "musl")]
#[repr(C)]
struct Cmsghdr {
    cmsg_len: u32,
    _pad: u32,
    cmsg_level: i32,
    cmsg_type: i32,
}

#[cfg(not(target_env = "musl"))]
#[repr(C)]
struct Cmsghdr {
    cmsg_len: usize,
    cmsg_level: i32,
    cmsg_type: i32,
}

#[repr(C)]
struct UCred {
    pid: i32,
    uid: u32,
    gid: u32,
}

extern "C" {
    fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
    fn connect(fd: i32, addr: *const SockaddrUn, len: u32) -> i32;
    fn bind(fd: i32, addr: *const SockaddrUn, len: u32) -> i32;
    fn listen(fd: i32, backlog: i32) -> i32;
    fn accept4(fd: i32, addr: *mut SockaddrUn, len: *mut u32, flags: i32) -> i32;
    fn socketpair(domain: i32, ty: i32, protocol: i32, sv: *mut [i32; 2]) -> i32;
    fn sendmsg(fd: i32, msg: *const Msghdr, flags: i32) -> isize;
    fn recvmsg(fd: i32, msg: *mut Msghdr, flags: i32) -> isize;
    fn getsockopt(fd: i32, level: i32, optname: i32, optval: *mut u8, optlen: *mut u32) -> i32;
    fn setsockopt(fd: i32, level: i32, optname: i32, optval: *const u8, optlen: u32) -> i32;
}

fn cmsg_align(len: usize) -> usize {
    let align = size_of::<usize>();
    (len + align - 1) & !(align - 1)
}

fn cmsg_space(data_len: usize) -> usize {
    cmsg_align(size_of::<Cmsghdr>()) + cmsg_align(data_len)
}

fn cmsg_len(data_len: usize) -> usize {
    cmsg_align(size_of::<Cmsghdr>()) + data_len
}

fn parse_unix_kind(kind: FolInt) -> io::Result<i32> {
    match kind {
        1 => Ok(SOCK_STREAM),
        2 => Ok(SOCK_DGRAM),
        5 => Ok(SOCK_SEQPACKET),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid unix socket kind",
        )),
    }
}

fn unix_resource(kind: i32, fd: OwnedFd, listener: bool) -> FdResource {
    if listener {
        FdResource::UnixListener(fd)
    } else if kind == SOCK_DGRAM {
        FdResource::UnixDgram(fd)
    } else {
        FdResource::UnixStream(fd)
    }
}

fn build_sockaddr_un(path: &str) -> io::Result<(SockaddrUn, u32)> {
    let bytes = path.as_bytes();
    if bytes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unix socket path is empty",
        ));
    }
    let mut addr = SockaddrUn {
        sun_family: AF_UNIX as u16,
        sun_path: [0u8; 108],
    };
    if let Some(abstract_name) = bytes.strip_prefix(b"@") {
        if abstract_name.is_empty() || abstract_name.len() + 1 > addr.sun_path.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid abstract unix socket name",
            ));
        }
        addr.sun_path[0] = 0;
        addr.sun_path[1..1 + abstract_name.len()].copy_from_slice(abstract_name);
        let len = (2 + 1 + abstract_name.len()) as u32;
        Ok((addr, len))
    } else if bytes[0] == 0 {
        if bytes.len() > addr.sun_path.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "abstract unix socket name too long",
            ));
        }
        addr.sun_path[..bytes.len()].copy_from_slice(bytes);
        Ok((addr, (2 + bytes.len()) as u32))
    } else {
        if bytes.len() >= addr.sun_path.len() || bytes.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid filesystem unix socket path",
            ));
        }
        addr.sun_path[..bytes.len()].copy_from_slice(bytes);
        addr.sun_path[bytes.len()] = 0;
        Ok((addr, (2 + bytes.len() + 1) as u32))
    }
}

pub fn unix_connect(path: FolStr, kind: FolInt) -> FolInt {
    report_i64((|| {
        let sock_ty = parse_unix_kind(kind)?;
        let (addr, addr_len) = build_sockaddr_un(path.as_str())?;
        let raw = unsafe { socket(AF_UNIX, sock_ty | SOCK_CLOEXEC, 0) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        eintr_retry(|| unsafe { connect(raw, &addr, addr_len) as isize })?;
        fd_table().insert(unix_resource(sock_ty, owned, false))
    })())
}

pub fn unix_listen(path: FolStr, kind: FolInt, backlog: FolInt) -> FolInt {
    report_i64((|| {
        let sock_ty = parse_unix_kind(kind)?;
        let (addr, addr_len) = build_sockaddr_un(path.as_str())?;
        let raw = unsafe { socket(AF_UNIX, sock_ty | SOCK_CLOEXEC, 0) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        if unsafe { bind(raw, &addr, addr_len) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if sock_ty != SOCK_DGRAM {
            let bl = i32::try_from(backlog).unwrap_or(128).max(1);
            if unsafe { listen(raw, bl) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        fd_table().insert(unix_resource(sock_ty, owned, sock_ty != SOCK_DGRAM))
    })())
}

pub fn unix_accept(listener: FolInt) -> FolInt {
    report_i64((|| {
        let entry = fd_table().resolve(listener)?;
        let raw = eintr_retry(|| unsafe {
            accept4(
                entry.raw_fd(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                SOCK_CLOEXEC,
            ) as isize
        })? as RawFd;
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        fd_table().insert(FdResource::UnixStream(owned))
    })())
}

pub fn unix_socketpair(kind: FolInt) -> FolVec<FolInt> {
    let result = (|| -> io::Result<(FolInt, FolInt)> {
        let sock_ty = parse_unix_kind(kind)?;
        let first = fd_table().reserve(2)?;
        let mut sv = [-1i32; 2];
        if unsafe { socketpair(AF_UNIX, sock_ty | SOCK_CLOEXEC, 0, &mut sv) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let a = unsafe { OwnedFd::from_raw_fd(sv[0]) };
        let b = unsafe { OwnedFd::from_raw_fd(sv[1]) };
        fd_table().insert_at(first, unix_resource(sock_ty, a, false));
        fd_table().insert_at(first + 1, unix_resource(sock_ty, b, false));
        Ok((first, first + 1))
    })();
    match result {
        Ok((a, b)) => {
            clear_os_error();
            FolVec::from_items(vec![a, b])
        }
        Err(error) => {
            note_os_error(&error);
            FolVec::from_items(vec![-1, -1])
        }
    }
}

#[cfg(target_env = "musl")]
fn make_msghdr(iov: *mut IoVec, ctrl: *mut u8, ctrl_len: usize) -> Msghdr {
    Msghdr {
        msg_name: std::ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: iov,
        msg_iovlen: 1,
        _pad1: 0,
        msg_control: ctrl,
        msg_controllen: ctrl_len as u32,
        _pad2: 0,
        msg_flags: 0,
    }
}

#[cfg(not(target_env = "musl"))]
fn make_msghdr(iov: *mut IoVec, ctrl: *mut u8, ctrl_len: usize) -> Msghdr {
    Msghdr {
        msg_name: std::ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: iov,
        msg_iovlen: 1,
        msg_control: ctrl,
        msg_controllen: ctrl_len,
        msg_flags: 0,
    }
}

#[cfg(target_env = "musl")]
fn make_cmsghdr(len: usize, level: i32, ty: i32) -> Cmsghdr {
    Cmsghdr {
        cmsg_len: len as u32,
        _pad: 0,
        cmsg_level: level,
        cmsg_type: ty,
    }
}

#[cfg(not(target_env = "musl"))]
fn make_cmsghdr(len: usize, level: i32, ty: i32) -> Cmsghdr {
    Cmsghdr {
        cmsg_len: len,
        cmsg_level: level,
        cmsg_type: ty,
    }
}

pub fn unix_send_fds(handle: FolInt, bytes: FolVec<FolInt>, fds: FolVec<FolInt>) -> FolInt {
    report_i64((|| {
        let sock = fd_table().resolve(handle)?;
        let mut payload = byte_slice(&bytes)?;
        let fd_handles = fds.as_slice();
        if payload.is_empty() && fd_handles.is_empty() {
            return Ok(0);
        }
        let mut resolved_fds = Vec::with_capacity(fd_handles.len());
        let mut raw_fds = Vec::with_capacity(fd_handles.len());
        for &h in fd_handles {
            let entry = fd_table().resolve(h)?;
            raw_fds.push(entry.raw_fd());
            resolved_fds.push(entry);
        }
        let mut iov = IoVec {
            iov_base: payload.as_mut_ptr(),
            iov_len: payload.len(),
        };
        let mut ctrl_buf: Vec<u64>;
        let (ctrl_ptr, ctrl_len) = if raw_fds.is_empty() {
            ctrl_buf = Vec::new();
            (std::ptr::null_mut(), 0)
        } else {
            let data_bytes = raw_fds.len() * size_of::<RawFd>();
            let space = cmsg_space(data_bytes);
            ctrl_buf = vec![0u64; space.div_ceil(8)];
            let base = ctrl_buf.as_mut_ptr() as *mut u8;
            let hdr = make_cmsghdr(cmsg_len(data_bytes), SOL_SOCKET, SCM_RIGHTS);
            unsafe {
                std::ptr::write(base as *mut Cmsghdr, hdr);
                let data_ptr = base.add(cmsg_align(size_of::<Cmsghdr>()));
                std::ptr::copy_nonoverlapping(raw_fds.as_ptr() as *const u8, data_ptr, data_bytes);
            }
            (base, space)
        };
        let msg = make_msghdr(&mut iov, ctrl_ptr, ctrl_len);
        let sent = eintr_retry(|| unsafe { sendmsg(sock.raw_fd(), &msg, MSG_NOSIGNAL) })?;
        let _ = (&ctrl_buf, &resolved_fds);
        Ok(sent as FolInt)
    })())
}

pub fn unix_recv_fds(handle: FolInt, max_bytes: FolInt, max_fds: FolInt) -> FolVec<FolInt> {
    let result = (|| -> io::Result<Vec<FolInt>> {
        let sock = fd_table().resolve(handle)?;
        let byte_cap = usize::try_from(max_bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid max_bytes"))?;
        let fd_cap = usize::try_from(max_fds)
            .ok()
            .filter(|&n| n <= 253)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid max_fds"))?;
        let mut buf = vec![0u8; byte_cap];
        let mut iov = IoVec {
            iov_base: buf.as_mut_ptr(),
            iov_len: buf.len(),
        };
        let space = if fd_cap == 0 {
            0
        } else {
            cmsg_space(fd_cap * size_of::<RawFd>())
        };
        let mut ctrl_buf = vec![0u64; space.div_ceil(8)];
        let ctrl_ptr = if space == 0 {
            std::ptr::null_mut()
        } else {
            ctrl_buf.as_mut_ptr() as *mut u8
        };
        let mut msg = make_msghdr(&mut iov, ctrl_ptr, space);
        let received =
            eintr_retry(|| unsafe { recvmsg(sock.raw_fd(), &mut msg, MSG_CMSG_CLOEXEC) })?;

        let mut owned_fds: Vec<OwnedFd> = Vec::new();
        let actual_ctrl_len = msg.msg_controllen as usize;
        if !ctrl_ptr.is_null() && actual_ctrl_len >= size_of::<Cmsghdr>() {
            let mut offset = 0usize;
            while offset + size_of::<Cmsghdr>() <= actual_ctrl_len {
                let hdr = unsafe { std::ptr::read(ctrl_ptr.add(offset) as *const Cmsghdr) };
                let cmsg_total = hdr.cmsg_len as usize;
                let hdr_len = cmsg_align(size_of::<Cmsghdr>());
                if cmsg_total < hdr_len || offset + cmsg_total > actual_ctrl_len {
                    break;
                }
                if hdr.cmsg_level == SOL_SOCKET && hdr.cmsg_type == SCM_RIGHTS {
                    let payload_len = cmsg_total - hdr_len;
                    let fd_count = payload_len / size_of::<RawFd>();
                    let data_ptr = unsafe { ctrl_ptr.add(offset + hdr_len) };
                    for i in 0..fd_count {
                        let raw = unsafe {
                            std::ptr::read_unaligned(
                                data_ptr.add(i * size_of::<RawFd>()) as *const RawFd
                            )
                        };
                        if raw >= 0 {
                            owned_fds.push(unsafe { OwnedFd::from_raw_fd(raw) });
                        }
                    }
                }
                let step = cmsg_align(cmsg_total);
                if step == 0 {
                    break;
                }
                offset += step;
            }
        }

        let mut registered = Vec::with_capacity(owned_fds.len());
        if !owned_fds.is_empty() {
            let first = fd_table().reserve(owned_fds.len() as i64)?;
            for (idx, owned) in owned_fds.into_iter().enumerate() {
                let h = first + idx as FolInt;
                fd_table().insert_at(h, FdResource::Raw(owned));
                registered.push(h);
            }
        }

        let mut out = Vec::with_capacity(2 + received as usize + registered.len());
        out.push(received as FolInt);
        for &b in &buf[..received as usize] {
            out.push(b as FolInt);
        }
        out.push(registered.len() as FolInt);
        out.extend(registered);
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

pub fn unix_peer_cred(handle: FolInt) -> FolVec<FolInt> {
    let result = (|| -> io::Result<Vec<FolInt>> {
        let sock = fd_table().resolve(handle)?;
        let mut cred: UCred = unsafe { zeroed() };
        let mut len = size_of::<UCred>() as u32;
        if unsafe {
            getsockopt(
                sock.raw_fd(),
                SOL_SOCKET,
                SO_PEERCRED,
                &mut cred as *mut UCred as *mut u8,
                &mut len,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(vec![
            cred.pid as FolInt,
            cred.uid as FolInt,
            cred.gid as FolInt,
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

fn map_sock_opt(option: FolInt, allow_so_error: bool) -> io::Result<(i32, i32)> {
    match option {
        1 => Ok((SOL_SOCKET, SO_REUSEADDR)),
        2 => Ok((SOL_SOCKET, SO_REUSEPORT)),
        3 => Ok((SOL_SOCKET, SO_KEEPALIVE)),
        4 => Ok((SOL_SOCKET, SO_RCVBUF)),
        5 => Ok((SOL_SOCKET, SO_SNDBUF)),
        6 => Ok((IPPROTO_IPV6, IPV6_V6ONLY)),
        7 if allow_so_error => Ok((SOL_SOCKET, SO_ERROR)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unknown socket option",
        )),
    }
}

pub fn sock_set_opt(handle: FolInt, option: FolInt, value: FolInt) -> FolInt {
    report_i64((|| {
        let sock = fd_table().resolve(handle)?;
        let (level, name) = map_sock_opt(option, false)?;
        let val = i32::try_from(value)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "socket option overflow"))?;
        if unsafe {
            setsockopt(
                sock.raw_fd(),
                level,
                name,
                &val as *const i32 as *const u8,
                size_of::<i32>() as u32,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(0)
    })())
}

pub fn sock_get_opt(handle: FolInt, option: FolInt) -> FolInt {
    report_i64((|| {
        let sock = fd_table().resolve(handle)?;
        let (level, name) = map_sock_opt(option, true)?;
        let mut val: i32 = 0;
        let mut len = size_of::<i32>() as u32;
        if unsafe {
            getsockopt(
                sock.raw_fd(),
                level,
                name,
                &mut val as *mut i32 as *mut u8,
                &mut len,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(val as FolInt)
    })())
}

#[cfg(test)]
mod tests {
    use super::{cmsg_align, cmsg_len, cmsg_space, Cmsghdr, Msghdr, SockaddrUn, UCred};
    use std::mem::size_of;

    #[test]
    fn socket_abi_struct_sizes_and_cmsg_alignment() {
        assert_eq!(size_of::<Msghdr>(), 56);
        assert_eq!(size_of::<Cmsghdr>(), 16);
        assert_eq!(size_of::<SockaddrUn>(), 110);
        assert_eq!(size_of::<UCred>(), 12);
        assert_eq!(cmsg_align(16), 16);
        assert_eq!(cmsg_len(4), 20);
        assert_eq!(cmsg_space(4), 24);
        assert_eq!(cmsg_space(12), 32);
    }
}
