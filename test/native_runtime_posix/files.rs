//! Paths, directories, file handles and mappings.

use crate::{
    cstring, header, ints, noise, odd_names, on, on2, raw_bytes, take_str, texts, Case, Text,
};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

scenarios! { "posix_files":
    path_modes path_times links listings removal places file_handles any_handles watched_changes
    mapped_bytes shared_memory
}

fn with(
    call: extern "C" fn(*const u8, u64, i64) -> i64,
    path: impl AsRef<[u8]>,
    value: i64,
) -> i64 {
    let path = path.as_ref();
    call(path.as_ptr(), path.len() as u64, value)
}

fn path_modes(c: &Case) {
    let a = &c.api;
    for name in odd_names() {
        let path = c.path(&name);
        c.note("path", Text(name));
        c.seen("permissions", on(a.fol_rt_permissions, &path));
        for mode in [0o640, 0o7777, -1, 1 << 32, 0o200_600, 0o600] {
            c.seen("chmod", with(a.fol_rt_file_chmod, &path, mode));
            c.seen("permissions", on(a.fol_rt_permissions, &path));
            c.seen("set", with(a.fol_rt_set_permissions, &path, mode ^ 0o11));
            c.seen("permissions", on(a.fol_rt_permissions, &path));
        }
        for size in [5, 0, 70_000, -1, i64::MIN] {
            c.seen("truncate", with(a.fol_rt_file_truncate, &path, size));
            c.size(&path);
        }
        if let Ok(raw) = std::ffi::CString::new(&path[..]) {
            // The largest size a file may have belongs to its file system.
            let known = unsafe { crate::truncate(raw.as_ptr(), i64::MAX) };
            let error = std::io::Error::last_os_error();
            let result = with(a.fol_rt_file_truncate, &path, i64::MAX);
            let agrees = known == 0 || c.failed_like(&error);
            c.note("huge", (result == i64::from(known), agrees));
            unsafe { crate::truncate(raw.as_ptr(), 3) };
            // A raw name stands for another file.
            with(a.fol_rt_file_truncate, &path, 3);
        }
        for mode in [0o600, 0o7777, -1, 1 << 32] {
            c.seen("mkfifo", with(a.fol_rt_file_mkfifo, &path, mode));
        }
        c.seen("create", on2(a.fol_rt_create_file_new, &path, "text"));
        let path = Path::new(OsStr::from_bytes(&path));
        if path.is_dir() {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("mode");
        }
    }
    c.seen("device", on(a.fol_rt_permissions, "/dev/null"));
    for old in [0o22, 0o77, -1, 0o1000, 0o27, 0o22] {
        c.seen("umask", (a.fol_rt_fs_umask)(old));
        let name = c.path(format!("masked {old}"));
        c.seen("create", on2(a.fol_rt_create_file_new, &name, b"a\xff"));
        let name = c.path(format!("fifo {old}"));
        c.seen("mkfifo", with(a.fol_rt_file_mkfifo, &name, 0o666));
    }
    let large = "large ".repeat(700_000);
    c.seen(
        "create",
        on2(a.fol_rt_create_file_new, c.path("new"), &large),
    );
    c.seen(
        "create",
        on2(a.fol_rt_create_file_new, c.path("new"), &large),
    );
    c.seen("create", on2(a.fol_rt_create_file_new, c.path("none"), ""));
    c.tree("end");
}

fn path_times(c: &Case) {
    let a = &c.api;
    let seen = |label: &str, name: &[u8]| {
        let path = c.path(name);
        let status = std::fs::metadata(OsStr::from_bytes(&path)).ok();
        c.note(
            label,
            status
                // Raw names stand for other files, whose access time still moves.
                .filter(|_| std::str::from_utf8(name).is_ok())
                .map(|s| (s.atime(), s.atime_nsec(), s.mtime(), s.mtime_nsec())),
        );
    };
    for name in odd_names() {
        let path = c.path(&name);
        for (atime, mtime) in [
            (1_500_000_000_123_456_789, 1),
            (-1, 999_999_999),
            (1_000_000_000, -1),
            (-1, -1),
            (-3, -1_000_000_000),
            (-1_000_000_001, 0),
            (4_000_000_000_000_000_007, 5),
        ] {
            let result = (a.fol_rt_file_utimens)(path.as_ptr(), path.len() as u64, atime, mtime);
            c.seen("times", (atime, mtime, result));
            seen("status", &name);
        }
    }
    let path = c.path("plain");
    let result = (a.fol_rt_file_utimens)(path.as_ptr(), path.len() as u64, -2, -2);
    c.seen("now", result);
    let age = std::fs::metadata(OsStr::from_bytes(&path))
        .and_then(|status| status.modified())
        .map(|time| time.elapsed().unwrap_or_default() < Duration::from_secs(5));
    c.note("recent", age.expect("status"));
}

fn links(c: &Case) {
    let a = &c.api;
    let target =
        |path: &[u8]| take_str(|out| (a.fol_rt_read_link)(path.as_ptr(), path.len() as u64, out)).1;
    let real =
        |path: &[u8]| take_str(|out| (a.fol_rt_realpath)(path.as_ptr(), path.len() as u64, out)).1;
    std::env::set_current_dir(&c.root).expect("enter root");
    symlink("t".repeat(700), c.root.join("long")).expect("link");
    symlink(OsStr::from_bytes(b"raw\xff"), c.root.join("rawlink")).expect("link");
    for name in odd_names().iter().map(|name| &name[..]).chain([
        &b"long"[..],
        b"rawlink",
        b"fifo",
        b"dirlink/../plain",
    ]) {
        c.note("path", Text(name.to_vec()));
        let path = c.path(name);
        c.seen("target", target(&path));
        c.seen("real", real(&path));
        c.seen("relative", (target(name), real(name)));
        c.seen("symlink", on2(a.fol_rt_make_symlink, name, c.path("made")));
        c.seen("symlink", on2(a.fol_rt_make_symlink, "to", &path));
        c.seen("hard link", on2(a.fol_rt_file_hard_link, &path, "hard"));
        c.seen("hard link", on2(a.fol_rt_file_hard_link, "plain", &path));
        c.tree("tree");
        for made in ["made", "hard"] {
            let _ = std::fs::remove_file(c.root.join(made));
        }
    }
    let long = [
        "./".repeat(3000) + "plain",
        "dir/..///".repeat(900) + "dir",
        "dir/../".repeat(900) + "missing/x",
        "dir/../".repeat(900) + "plain/x",
        "/".repeat(9000),
        "d".repeat(5000),
    ];
    for path in long.iter().map(|path| &path[..]).chain([
        "",
        ".",
        "..",
        "/",
        "//",
        "/proc/self/exe/",
        "/dev/stdin/x",
        "plain/",
        "dir/",
    ]) {
        c.seen("target", target(path.as_bytes()));
        c.seen("real", real(path.as_bytes()));
    }
    std::env::set_current_dir(c.root.join("gone")).expect("enter");
    std::fs::remove_dir(c.root.join("gone")).expect("remove");
    c.seen("gone", (real(b"."), real(b".."), real(b"x")));
}

fn listings(c: &Case) {
    let a = &c.api;
    let list = |path: &[u8]| {
        let names = texts(|out| (a.fol_rt_dir_entries)(path.as_ptr(), path.len() as u64, out));
        c.seen("entries", names);
        let lines = take_str(|out| (a.fol_rt_dir_list)(path.as_ptr(), path.len() as u64, out)).1;
        c.seen("lines", lines);
    };
    let many = c.root.join("many");
    std::fs::create_dir(&many).expect("directory");
    for index in 0..2500 {
        let name = many.join(format!("{}{index}", "n".repeat(index % 200)));
        if index % 7 == 0 {
            std::fs::create_dir(name).expect("directory");
        } else {
            std::fs::write(name, "").expect("file");
        }
    }
    for name in odd_names().iter().map(|name| &name[..]).chain([
        &b""[..],
        b"many",
        b"dir\xff",
        b"closed",
        b"fifo",
    ]) {
        c.note("path", Text(name.to_vec()));
        list(&c.path(name));
    }
    std::env::set_current_dir(c.root.join("dir")).expect("enter");
    for path in [".", "..", "", "sub", "/dev/null"] {
        c.note("path", path);
        list(path.as_bytes());
    }
    let spaces = "/proc/self/ns";
    let known = std::fs::read_dir(spaces).expect("name spaces").flatten();
    let mut known: Vec<_> = known.map(|entry| entry.file_name()).collect();
    known.sort();
    c.same(
        "name spaces",
        texts(|out| (a.fol_rt_dir_entries)(spaces.as_ptr(), spaces.len() as u64, out)),
        known
            .iter()
            .map(|name| Some(Text(name.as_bytes().to_vec())))
            .collect(),
    );
}

fn removal(c: &Case) {
    let a = &c.api;
    let deep = c.root.join("deep");
    std::fs::create_dir_all(deep.join("a/b/c/d/e")).expect("directory");
    std::fs::create_dir_all(deep.join("empty")).expect("directory");
    for index in 0..1500 {
        let name = format!("a/b/{}{index}", "f".repeat(index % 180));
        std::fs::write(deep.join(name), "x").expect("file");
    }
    std::fs::write(deep.join(OsStr::from_bytes(b"a/raw\xff")), "x").expect("file");
    symlink(c.root.join("dir"), deep.join("a/b/c/outside")).expect("link");
    symlink("nowhere", deep.join("a/broken")).expect("link");
    let fifo = cstring(deep.join("a/fifo").as_os_str().as_bytes());
    assert_eq!(unsafe { crate::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    symlink("deep", c.root.join("deeplink")).expect("link");
    for name in ["deeplink", "deep", "deep"] {
        c.seen("remove", on(a.fol_rt_remove_dir_all, c.path(name)));
        c.tree("tree");
    }
    // A directory that cannot be read stops the removal.
    let guarded = c.root.join("guarded");
    std::fs::create_dir_all(guarded.join("inner")).expect("directory");
    std::fs::write(guarded.join("inner/file"), "x").expect("file");
    for mode in [0o000, 0o500] {
        let inner = guarded.join("inner");
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(mode)).expect("mode");
        c.seen("guarded", on(a.fol_rt_remove_dir_all, c.path("guarded")));
        c.tree("tree");
        if inner.exists() {
            std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o700)).expect("mode");
        }
    }
    let mut long = c.root.join("long");
    std::fs::create_dir(&long).expect("directory");
    for _ in 0..12 {
        long.push("l".repeat(200));
        std::fs::create_dir(&long).expect("directory");
    }
    c.seen("long", on(a.fol_rt_remove_dir_all, c.path("long")));
    std::env::set_current_dir(&c.root).expect("enter root");
    for name in odd_names() {
        c.note("path", Text(name.clone()));
        c.seen("relative", on(a.fol_rt_remove_dir_all, &name));
        c.seen("absolute", on(a.fol_rt_remove_dir_all, c.path(&name)));
    }
    c.seen("nothing", on(a.fol_rt_remove_dir_all, ""));
    c.tree("end");
}

fn places(c: &Case) {
    let a = &c.api;
    let current = || std::env::current_dir().map(|path| Text(path.as_os_str().as_bytes().to_vec()));
    std::env::set_current_dir(&c.root).expect("enter root");
    for name in odd_names() {
        c.note("path", Text(name.clone()));
        c.seen("enter", on(a.fol_rt_set_current_dir, c.path(&name)));
        c.note("current", current().ok());
        c.seen("enter", on(a.fol_rt_set_current_dir, &name));
        c.note("current", current().ok());
        std::env::set_current_dir(&c.root).expect("enter root");
    }
    c.seen("enter", on(a.fol_rt_set_current_dir, ""));
    crate::put_env("TMPDIR", Some(&c.path("dir")));
    for prefix in [
        &b"pre-"[..],
        b"",
        b"sub/x",
        b"no/x",
        b"n\0l",
        "\u{e9}".as_bytes(),
    ] {
        let name =
            take_str(|out| (a.fol_rt_temp_file)(prefix.as_ptr(), prefix.len() as u64, out)).1;
        let name = name.expect("temporary name").0;
        let end = name.len() - name.iter().rev().take_while(|b| b.is_ascii_digit()).count();
        let process = std::process::id().to_string();
        let start = name[..end].strip_prefix(&c.path("")[..]);
        let start = start.map(|start| String::from_utf8_lossy(start).into_owned());
        c.seen(
            "temp file",
            start.map(|start| start.replace(&process, "<process>")),
        );
    }
}

fn file_handles(c: &Case) {
    let a = &c.api;
    let read = |handle, count| raw_bytes(|out| (a.fol_rt_file_read)(handle, count, out));
    let pread =
        |handle, offset, count| raw_bytes(|out| (a.fol_rt_file_pread)(handle, offset, count, out));
    let (file, input, output) = (c.open("big", 3), c.open("exact", 0), c.open("made", 1));
    let [reader, writer] = c.pipe();
    (a.fol_rt_fd_set_nonblock)(reader, 1);
    let clock = (a.fol_rt_timerfd_open)(1);
    let handles = [file, input, output, reader, writer, clock, 0, 1, -1, 999];
    for handle in handles {
        for count in [0, 1, 100, 70_000, -1, i64::MIN, i64::MAX] {
            c.seen("read", (handle, count, read(handle, count)));
        }
        for (offset, count) in [
            (0, 10),
            (65_530, 10),
            (3_000_000, 10),
            (3_000_001, 10),
            (-1, 1),
            (1, -1),
            (i64::MAX, 1),
            (5, 0),
            (0, i64::MAX),
        ] {
            c.seen(
                "pread",
                (handle, offset, count, pread(handle, offset, count)),
            );
        }
        for (offset, whence) in [
            (0, 1),
            (10, 0),
            (-5, 1),
            (-7, 2),
            (5, 2),
            (-1, 0),
            (-100_000_000, 1),
            (0, 3),
            (0, -1),
            (i64::MAX, 1),
            (0, 0),
        ] {
            c.seen(
                "seek",
                (
                    handle,
                    offset,
                    whence,
                    (a.fol_rt_file_seek)(handle, offset, whence),
                ),
            );
        }
        let bytes = noise(1234);
        c.seen("write", (a.fol_rt_file_write)(handle, &header(&bytes)));
        c.seen(
            "write nothing",
            (a.fol_rt_file_write)(handle, &header::<u8>(&[])),
        );
        for offset in [0, 5000, -1, i64::MAX] {
            let count = (a.fol_rt_file_pwrite)(handle, offset, &header(&bytes));
            c.seen("pwrite", (handle, offset, count));
        }
        c.seen("flush", (a.fol_rt_file_flush)(handle));
        c.seen("sync", (a.fol_rt_file_sync)(handle));
        c.seen("unlock", (a.fol_rt_file_unlock)(handle));
    }
    let large = noise(2_000_003);
    c.seen("write", (a.fol_rt_file_write)(output, &header(&large)));
    let (first, second) = (c.open("plain", 0), c.open("plain", 0));
    c.seen("lock", (a.fol_rt_file_lock)(first, 1, 0));
    c.seen("conflict", (a.fol_rt_file_lock)(second, 1, 0));
    c.seen("unlock", (a.fol_rt_file_unlock)(first));
    c.seen("lock", (a.fol_rt_file_lock)(second, 1, 0));
    for handle in [file, input, output, reader, writer, first, second] {
        c.seen("close", (a.fol_rt_file_close)(handle));
    }
    c.seen("closed", read(file, 1));
    (a.fol_rt_fd_close)(clock);
    let full = c.adopt(open("/dev/full"));
    c.seen("full", (a.fol_rt_fd_write)(full, &header(b"x")));
    c.seen("full", (a.fol_rt_file_write)(full, &header(b"x")));
    (a.fol_rt_fd_close)(full);
    c.tree("end");
}

fn open(path: &str) -> i32 {
    use std::os::fd::IntoRawFd;
    let file = std::fs::File::options().read(true).write(true).open(path);
    file.expect("open").into_raw_fd()
}

extern "C" {
    fn ftruncate(fd: i32, size: i64) -> i32;
}

fn any_handles(c: &Case) {
    let a = &c.api;
    let me = std::fs::metadata(c.root.join("plain")).expect("metadata");
    let (uid, gid) = (i64::from(me.uid()), i64::from(me.gid()));
    let [reader, writer] = c.pipe();
    let (file, directory) = (c.open("big", 3), c.open("dir", 0));
    let shared = c.shared.join("plain");
    let shared = std::fs::File::open(shared).expect("shared file");
    let shared = c.adopt(std::os::fd::IntoRawFd::into_raw_fd(shared));
    for handle in [
        shared,
        file,
        directory,
        reader,
        writer,
        999,
        -1,
        i64::MIN,
        101,
    ] {
        let known = std::fs::metadata(format!("/proc/self/fd/{}", c.raw(handle)));
        let stat = ints(|out| (a.fol_rt_fd_stat)(handle, out));
        c.note("facts", stat.len());
        let known = known.map_or(Vec::new(), |meta| crate::facts(&meta));
        c.same("stat", stat, known);
        if handle == shared {
            continue;
        }
        for on in [1, 1, 0, 7, 0] {
            c.seen("nonblock", (a.fol_rt_fd_set_nonblock)(handle, on));
            let fd = c.raw(handle);
            c.note("flags", (fd > 0).then(|| unsafe { crate::fcntl(fd, 3) }));
        }
        for (owner, group) in [(-1, -1), (uid, gid), (0, 0), (-2, 0), (1 << 32, 0)] {
            c.seen("chown", (a.fol_rt_fd_chown)(handle, owner, group));
        }
        for mode in [0o600, 0o751, -1, 1 << 32] {
            c.seen("chmod", (a.fol_rt_fd_chmod)(handle, mode));
        }
        for size in [100, 9000, 0, -1] {
            c.seen("truncate", (a.fol_rt_fd_truncate)(handle, size));
        }
        if handle == file {
            let known = unsafe { ftruncate(c.raw(file), i64::MAX) };
            let error = std::io::Error::last_os_error();
            let result = (a.fol_rt_fd_truncate)(file, i64::MAX);
            let agrees = known == 0 || c.failed_like(&error);
            c.note("huge", (result == i64::from(known), agrees));
        }
        let twin = (a.fol_rt_fd_dup)(handle);
        c.seen("dup", twin);
        c.seen("write", (a.fol_rt_fd_write)(twin, &header(b"bytes")));
        c.note("close on exec", unsafe { crate::fcntl(c.raw(twin), 1) });
        c.seen("close", (a.fol_rt_fd_close)(twin));
    }
    for count in [0, 3, 100, -1, i64::MAX] {
        (a.fol_rt_fd_write)(writer, &header(b"piped"));
        (a.fol_rt_fd_set_nonblock)(reader, 1);
        c.seen(
            "read",
            raw_bytes(|out| (a.fol_rt_fd_read)(reader, count, out)),
        );
    }
    c.seen(
        "drained",
        raw_bytes(|out| (a.fol_rt_fd_read)(reader, 1000, out)),
    );
    c.seen(
        "empty",
        raw_bytes(|out| (a.fol_rt_fd_read)(reader, 1000, out)),
    );
    c.seen(
        "unread",
        raw_bytes(|out| (a.fol_rt_fd_read)(writer, 10, out)),
    );
    c.seen("bad", raw_bytes(|out| (a.fol_rt_fd_read)(999, 10, out)));
    c.seen("read only", (a.fol_rt_fd_write)(reader, &header(b"x")));
    for (handle, request, value) in [
        (reader, 0x5421, 0),
        (reader, 0x5421, 1),
        (reader, 0x5421, 1 << 31),
        (reader, 0x5421, -(1 << 31) - 1),
        (reader, 0x5401, 0),
        (reader, -1, 0),
        (reader, 1 << 33, 0),
        (file, 0x5421, 0),
        (999, 0x5421, 1),
        (reader, 0x5450, 0),
        (reader, 0x5451, 0),
        (reader, 0x541b, 0),
    ] {
        c.seen(
            "ioctl",
            (
                request,
                value,
                (a.fol_rt_fd_ioctl_int)(handle, request, value),
            ),
        );
        c.note("result", (a.fol_rt_fd_ioctl_rc)());
    }
    // Standard streams take the place of a descriptor, and nothing else does.
    let old = unsafe { crate::dup(2) };
    for (handle, target) in [
        (file, 2),
        (file, i64::from(c.raw(reader))),
        (file, 3),
        (file, -1),
        (file, 1 << 32),
        (file, 900),
        (999, 2),
        (writer, 2),
        (2, 2),
        (1, 2),
    ] {
        c.seen("dup2", (target.min(3), (a.fol_rt_fd_dup2)(handle, target)));
        let place = std::fs::read_link("/proc/self/fd/2").expect("stderr");
        c.note("place", place.starts_with(&c.root));
        c.note("close on exec", unsafe { crate::fcntl(2, 1) });
    }
    unsafe { crate::dup2(old, 2) };
    unsafe { crate::close(old) };
    for handle in [reader, writer, file, directory, shared] {
        c.seen("close", (a.fol_rt_fd_close)(handle));
    }
}

fn watched_changes(c: &Case) {
    let a = &c.api;
    let watcher = (a.fol_rt_inotify_open)();
    c.seen("open", watcher);
    let fd = c.raw(watcher);
    c.note("flags", unsafe {
        (crate::fcntl(fd, 1), crate::fcntl(fd, 3))
    });
    let mut cookies = std::collections::BTreeMap::<Vec<u8>, Vec<u8>>::new();
    let mut read = |handle| {
        let mut shown = texts(|out| (a.fol_rt_inotify_read)(handle, out));
        shown.truncate(3000);
        for chunk in shown.chunks_exact_mut(4) {
            if let Some(Text(raw)) = &mut chunk[2] {
                if raw.as_slice() != b"0" {
                    let next = cookies.len() + 1;
                    let label = cookies
                        .entry(raw.clone())
                        .or_insert_with(|| format!("cookie#{next}").into_bytes())
                        .clone();
                    *raw = label;
                }
            }
        }
        c.seen("changes", shown);
    };
    let watch = |name: &str, mask| {
        let path = c.path(name);
        (a.fol_rt_inotify_watch)(watcher, path.as_ptr(), path.len() as u64, mask)
    };
    read(watcher);
    let (directory, file) = (watch("dir", 0x7c6), watch("plain", 0xc06));
    c.seen("watch", (directory, file));
    let inside = |name: &[u8]| c.root.join("dir").join(OsStr::from_bytes(name));
    std::fs::write(inside(b"made"), "x").expect("write");
    std::fs::rename(inside(b"made"), inside("\u{e9}t\u{e9}".as_bytes())).expect("rename");
    std::fs::write(inside(b"raw\xff"), "x").expect("write");
    std::fs::write(c.root.join("plain"), "changed").expect("write");
    std::fs::remove_file(c.root.join("plain")).expect("remove");
    read(watcher);
    read(watcher);
    for index in 0..300 {
        std::fs::write(
            inside(format!("{index}{}", "m".repeat(index % 90)).as_bytes()),
            "",
        )
        .expect("write");
    }
    for _ in 0..12 {
        read(watcher);
    }
    for (handle, watch) in [
        (watcher, directory),
        (watcher, directory),
        (watcher, file),
        (watcher, -1),
        (watcher, 1 << 32),
        (999, directory),
        (0, 1),
    ] {
        c.seen("unwatch", (a.fol_rt_inotify_unwatch)(handle, watch));
    }
    read(watcher);
    std::fs::write(inside(b"unseen"), "x").expect("write");
    read(watcher);
    read(999);
    let directory = c.open("dir", 0);
    read(directory);
    c.seen("close", (a.fol_rt_fd_close)(watcher));
    (a.fol_rt_fd_close)(directory);
    read(watcher);
}

/// Every access to a mapping, with offsets around its ends.
fn access(c: &Case, map: i64, length: i64) {
    let a = &c.api;
    c.seen("length", (a.fol_rt_mmap_len)(map));
    let places = [
        0,
        1,
        length - 5,
        length - 4,
        length - 3,
        length,
        length + 1,
        -1,
        i64::MIN,
        i64::MAX,
        i64::MAX - 2,
    ];
    let bytes = noise(300);
    for offset in places {
        for count in [0, 1, 4, 300, length, -1, i64::MAX] {
            let read = raw_bytes(|out| (a.fol_rt_mmap_read_bytes)(map, offset, count, out));
            c.seen("read", (offset, count, read));
        }
        for count in [0, 1, 5, 300] {
            let result = (a.fol_rt_mmap_write_bytes)(map, offset, &header(&bytes[..count]));
            c.seen("write", (offset, count, result));
        }
        for value in [0x1234_5678, -1, i64::MIN + 7] {
            c.seen("write u32", (a.fol_rt_mmap_write_u32)(map, offset, value));
            c.seen("read u32", (a.fol_rt_mmap_read_u32)(map, offset));
        }
        for count in [0, 1, 40, -1, 1 << 61, 1 << 62, i64::MAX] {
            let result = (a.fol_rt_mmap_fill_u32)(map, offset, count, count ^ 0x0102_0304);
            c.seen("fill", (offset, count, result));
        }
    }
    c.seen("sync", (a.fol_rt_mmap_sync)(map));
    let all = raw_bytes(|out| (a.fol_rt_mmap_read_bytes)(map, 0, length, out));
    c.seen("contents", all);
}

fn mapped_bytes(c: &Case) {
    let a = &c.api;
    let (file, readable) = (c.open("big", 3), c.open("big", 0));
    let maps = [
        (a.fol_rt_mmap_open)(file, 4096, 10_001, 3, 1),
        (a.fol_rt_mmap_open)(readable, 0, 5000, 3, 0),
        (a.fol_rt_mmap_open)(readable, 0, 4096, 1, 1),
        (a.fol_rt_mmap_open)(file, 0, 4096, 2, 1),
    ];
    c.seen("maps", maps);
    for (map, length) in maps.into_iter().zip([10_001, 5000, 4096, 4096]) {
        access(c, map, length);
    }
    access(c, 999, 10);
    c.tree("tree");
    for map in maps {
        c.seen("close", (a.fol_rt_mmap_close)(map));
        c.seen("length", (a.fol_rt_mmap_len)(map));
        c.seen("sync", (a.fol_rt_mmap_sync)(map));
    }
    (a.fol_rt_file_close)(file);
    (a.fol_rt_file_close)(readable);
}

fn shared_memory(c: &Case) {
    let a = &c.api;
    let process = std::process::id();
    let named = |shape: &str| shape.replace('P', &format!("fol-test-{process}"));
    for (name, size) in [
        ("memory", 5000),
        ("", 0),
        ("n\0l", 10),
        ("x", -1),
        ("x", i64::MAX),
        (&"m".repeat(249), 1),
        (&"m".repeat(250), 1),
    ] {
        let handle = with(a.fol_rt_memfd_create, name, size);
        c.seen("memfd", (name.len(), size, handle));
        c.note("close on exec", unsafe { crate::fcntl(c.raw(handle), 1) });
        let stat = ints(|out| (a.fol_rt_fd_stat)(handle, out));
        c.note("size", stat.get(7).copied());
        c.seen("write", (a.fol_rt_fd_write)(handle, &header(b"in memory")));
        c.seen("close", (a.fol_rt_fd_close)(handle));
    }
    let open = |shape: &str, mode, size| {
        let name = named(shape);
        let handle = (a.fol_rt_shm_open)(name.as_ptr(), name.len() as u64, mode, size);
        c.seen("open", (shape, mode, size, handle));
        handle
    };
    let mut handles = vec![
        open("P", 0, 0),
        open("P", 1, 4096),
        open("/P", 1, 0),
        open("P", 2, 10),
        open("P", 0, 8192),
        open("P", 0, -1),
        open("P", 3, 10),
        open("P", -1, 10),
        open("/P-2", 2, 100),
    ];
    for bad in ["", "/", "//P", "P/x", ".", "..", "/..", "P\0x", "P/\0"] {
        handles.push(open(bad, 1, 10));
        c.seen("unlink", (bad, on(a.fol_rt_shm_unlink, named(bad))));
    }
    let long = "s".repeat(256);
    handles.push(open(&long, 1, 10));
    let map = (a.fol_rt_mmap_open)(handles[1], 0, 4096, 3, 1);
    c.seen("map", map);
    c.seen(
        "write",
        (a.fol_rt_mmap_write_bytes)(map, 7, &header(b"shared")),
    );
    let read = raw_bytes(|out| (a.fol_rt_file_pread)(handles[2], 0, 20, out));
    c.seen("file read", read);
    let twin = (a.fol_rt_mmap_open)(handles[2], 0, 4096, 1, 1);
    let read = raw_bytes(|out| (a.fol_rt_mmap_read_bytes)(twin, 5, 10, out));
    c.seen("shared", read);
    for map in [map, twin] {
        (a.fol_rt_mmap_close)(map);
    }
    for handle in handles {
        c.seen("close", (a.fol_rt_fd_close)(handle));
    }
    for shape in ["P", "P", "/P-2", "P-2"] {
        c.seen("unlink", on(a.fol_rt_shm_unlink, named(shape)));
    }
}
