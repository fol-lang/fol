use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use crate::value::FolInt;

pub(crate) const STDIN_HANDLE: FolInt = 0;
pub(crate) const STDOUT_HANDLE: FolInt = 1;
pub(crate) const STDERR_HANDLE: FolInt = 2;

const F_DUPFD_CLOEXEC: i32 = 1030;
const F_GETFD: i32 = 1;
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;

extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FdKind {
    File,
    Pipe,
    TcpListener,
    TcpStream,
    UdpSocket,
    UnixListener,
    UnixStream,
    UnixDgram,
    PtyMaster,
    PtySlave,
    Memfd,
    SignalFd,
    TimerFd,
    EventFd,
    Inotify,
    Epoll,
    Raw,
}

pub(crate) enum FdResource {
    File(std::fs::File),
    Pipe(std::fs::File),
    TcpListener(std::net::TcpListener),
    TcpStream(std::net::TcpStream),
    UdpSocket(std::net::UdpSocket),
    UnixListener(OwnedFd),
    UnixStream(OwnedFd),
    UnixDgram(OwnedFd),
    PtyMaster(OwnedFd),
    PtySlave(OwnedFd),
    Memfd(OwnedFd),
    SignalFd(OwnedFd),
    TimerFd(OwnedFd),
    EventFd(OwnedFd),
    Inotify(OwnedFd),
    Epoll(OwnedFd),
    Raw(OwnedFd),
}

impl FdResource {
    pub(crate) fn kind(&self) -> FdKind {
        match self {
            Self::File(_) => FdKind::File,
            Self::Pipe(_) => FdKind::Pipe,
            Self::TcpListener(_) => FdKind::TcpListener,
            Self::TcpStream(_) => FdKind::TcpStream,
            Self::UdpSocket(_) => FdKind::UdpSocket,
            Self::UnixListener(_) => FdKind::UnixListener,
            Self::UnixStream(_) => FdKind::UnixStream,
            Self::UnixDgram(_) => FdKind::UnixDgram,
            Self::PtyMaster(_) => FdKind::PtyMaster,
            Self::PtySlave(_) => FdKind::PtySlave,
            Self::Memfd(_) => FdKind::Memfd,
            Self::SignalFd(_) => FdKind::SignalFd,
            Self::TimerFd(_) => FdKind::TimerFd,
            Self::EventFd(_) => FdKind::EventFd,
            Self::Inotify(_) => FdKind::Inotify,
            Self::Epoll(_) => FdKind::Epoll,
            Self::Raw(_) => FdKind::Raw,
        }
    }

    pub(crate) fn as_raw_fd(&self) -> RawFd {
        match self {
            Self::File(file) | Self::Pipe(file) => file.as_raw_fd(),
            Self::TcpListener(l) => l.as_raw_fd(),
            Self::TcpStream(s) => s.as_raw_fd(),
            Self::UdpSocket(u) => u.as_raw_fd(),
            Self::UnixListener(fd)
            | Self::UnixStream(fd)
            | Self::UnixDgram(fd)
            | Self::PtyMaster(fd)
            | Self::PtySlave(fd)
            | Self::Memfd(fd)
            | Self::SignalFd(fd)
            | Self::TimerFd(fd)
            | Self::EventFd(fd)
            | Self::Inotify(fd)
            | Self::Epoll(fd)
            | Self::Raw(fd) => fd.as_raw_fd(),
        }
    }

    pub(crate) fn try_clone_file(&self) -> io::Result<std::fs::File> {
        match self {
            Self::File(file) | Self::Pipe(file) => file.try_clone(),
            _ => {
                let dup = dup_cloexec(self.as_raw_fd())?;
                Ok(std::fs::File::from(dup))
            }
        }
    }
}

pub(crate) struct FdEntry {
    pub(crate) resource: FdResource,
}

impl FdEntry {
    pub(crate) fn kind(&self) -> FdKind {
        self.resource.kind()
    }

    pub(crate) fn raw_fd(&self) -> RawFd {
        self.resource.as_raw_fd()
    }
}

pub(crate) enum ResolvedFd {
    Stdio(RawFd),
    Owned(Arc<FdEntry>),
}

impl ResolvedFd {
    pub(crate) fn raw_fd(&self) -> RawFd {
        match self {
            Self::Stdio(fd) => *fd,
            Self::Owned(entry) => entry.raw_fd(),
        }
    }
}

const FD_HANDLE_BASE: FolInt = 100;

pub(crate) struct FdTable {
    entries: RwLock<Vec<Option<Arc<FdEntry>>>>,
    next: AtomicI64,
}

impl FdTable {
    fn new() -> Self {
        Self {
            entries: RwLock::new(Vec::with_capacity(64)),
            next: AtomicI64::new(FD_HANDLE_BASE),
        }
    }

    #[inline]
    fn slot_index(handle: FolInt) -> Option<usize> {
        handle
            .checked_sub(FD_HANDLE_BASE)
            .and_then(|d| usize::try_from(d).ok())
    }

    pub(crate) fn reserve(&self, count: i64) -> io::Result<FolInt> {
        self.next
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(count).filter(|_| value > 0 && count > 0)
            })
            .map_err(|_| io::Error::other("runtime handle space exhausted"))
    }

    pub(crate) fn insert_at(&self, handle: FolInt, resource: FdResource) {
        let _ = set_cloexec(resource.as_raw_fd());
        let Some(idx) = Self::slot_index(handle) else {
            return;
        };
        let mut table = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if idx >= table.len() {
            table.resize_with(idx + 1, || None);
        }
        table[idx] = Some(Arc::new(FdEntry { resource }));
    }

    pub(crate) fn insert(&self, resource: FdResource) -> io::Result<FolInt> {
        let handle = self.reserve(1)?;
        self.insert_at(handle, resource);
        Ok(handle)
    }

    pub(crate) fn get(&self, handle: FolInt) -> Option<Arc<FdEntry>> {
        let idx = Self::slot_index(handle)?;
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(idx)
            .and_then(|slot| slot.as_ref())
            .cloned()
    }

    pub(crate) fn resolve(&self, handle: FolInt) -> io::Result<ResolvedFd> {
        if matches!(handle, STDIN_HANDLE | STDOUT_HANDLE | STDERR_HANDLE) {
            return Ok(ResolvedFd::Stdio(handle as RawFd));
        }
        self.get(handle).map(ResolvedFd::Owned).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown file descriptor handle",
            )
        })
    }

    pub(crate) fn contains(&self, handle: FolInt) -> bool {
        if matches!(handle, STDIN_HANDLE | STDOUT_HANDLE | STDERR_HANDLE) {
            return true;
        }
        let Some(idx) = Self::slot_index(handle) else {
            return false;
        };
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(idx)
            .is_some_and(Option::is_some)
    }

    pub(crate) fn remove(&self, handle: FolInt) -> Option<Arc<FdEntry>> {
        let idx = Self::slot_index(handle)?;
        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(idx)
            .and_then(Option::take)
    }

    pub(crate) fn remove_matching<F>(&self, handle: FolInt, predicate: F) -> Option<Arc<FdEntry>>
    where
        F: FnOnce(FdKind) -> bool,
    {
        let idx = Self::slot_index(handle)?;
        let mut table = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let matches = table
            .get(idx)
            .and_then(|slot| slot.as_ref())
            .is_some_and(|e| predicate(e.kind()));
        if matches {
            table.get_mut(idx).and_then(Option::take)
        } else {
            None
        }
    }

    pub(crate) fn dup2_checked<F>(&self, dst: RawFd, dup_op: F) -> io::Result<RawFd>
    where
        F: FnOnce() -> io::Result<RawFd>,
    {
        let table = self.entries.read().unwrap_or_else(|e| e.into_inner());
        if table.iter().flatten().any(|entry| entry.raw_fd() == dst) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target fd is owned by runtime",
            ));
        }
        dup_op()
    }
}

pub(crate) fn fd_table() -> &'static FdTable {
    static TABLE: OnceLock<FdTable> = OnceLock::new();
    TABLE.get_or_init(FdTable::new)
}

pub(crate) fn set_cloexec(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { fcntl(fd, F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & FD_CLOEXEC == 0 && unsafe { fcntl(fd, F_SETFD, flags | FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn dup_cloexec(fd: RawFd) -> io::Result<OwnedFd> {
    let new_fd = unsafe { fcntl(fd, F_DUPFD_CLOEXEC, 0) };
    if new_fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(new_fd) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fd_table_resolves_stdio_and_manages_owned_entries() {
        let table = FdTable::new();
        assert_eq!(table.resolve(STDIN_HANDLE).unwrap().raw_fd(), 0);
        assert_eq!(table.resolve(STDOUT_HANDLE).unwrap().raw_fd(), 1);
        assert_eq!(table.resolve(STDERR_HANDLE).unwrap().raw_fd(), 2);
        assert!(table.contains(STDIN_HANDLE));

        let dup = dup_cloexec(0).unwrap();
        let raw = dup.as_raw_fd();
        let handle = table.insert(FdResource::Raw(dup)).unwrap();
        assert!(handle >= 100);
        assert!(table.contains(handle));
        assert_eq!(table.resolve(handle).unwrap().raw_fd(), raw);
        assert!(table.dup2_checked(raw, || Ok(raw)).is_err());

        assert!(table
            .remove_matching(handle, |kind| kind == FdKind::File)
            .is_none());
        assert!(table
            .remove_matching(handle, |kind| kind == FdKind::Raw)
            .is_some());
        assert!(!table.contains(handle));
    }
}
