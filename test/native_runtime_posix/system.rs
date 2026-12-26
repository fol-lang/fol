//! Children, the process, limits, terminals, input lines, time and retained
//! output.

use crate::{header, ints, noise, on, put_env, take_str, texts, Api, Case, Rng, Text};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;

scenarios! { "posix_system":
    child_states process_groups process_names limits system_facts terminal_facts input_lines
    keys_and_lines calendar zones shared_cells variables active_functions retained_output
}

pub const ENDINGS: &[(&str, crate::Scenario)] = &[
    ("retained_exit", |c| {
        lose(c, b"kept until the exit");
        (c.api.fol_rt_exit_process)(3)
    }),
    ("retained_fault", |c| {
        lose(c, b"kept until the fault");
        (c.api.fol_rt_panic_msg)(b"stop".as_ptr(), 4)
    }),
    ("variable_value", |c| {
        malformed(
            c,
            b"FOL_V=a \"q\" 'x' \\ \t\n\r\x01\x7f\0b\xff\xfe\xe2\x82 end",
        );
    }),
    ("variable_name", |c| malformed(c, b"FOL_\xc3(=x")),
    ("variable_text", |c| {
        malformed(
            c,
            "FOL_\u{e9}=caf\u{e9} \u{65e5}\u{0}\u{0}\n\u{e9}".as_bytes(),
        )
    }),
];

fn malformed(c: &Case, pair: &[u8]) {
    let split = pair.iter().position(|byte| *byte == b'=').expect("pair");
    let mut name = pair[..split].to_vec();
    let mut value = pair[split + 1..].to_vec();
    // The last case is malformed only through this byte.
    value.retain(|byte| *byte != 0);
    if name.is_ascii() || !pair.ends_with(b"(=x") {
        value.push(0xf0);
    }
    name.retain(|byte| *byte != 0);
    let (name, value) = (crate::cstring(name), crate::cstring(value));
    unsafe { crate::setenv(name.as_ptr(), value.as_ptr(), 1) };
    crate::take_vec::<u8, _>(|out| (c.api.fol_rt_env_vars)(out));
}

/// Prints while standard output is full.
pub fn lose(c: &Case, text: &[u8]) {
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .expect("full device");
    let old = unsafe { crate::dup(1) };
    unsafe { crate::dup2(full.as_raw_fd(), 1) };
    (c.api.fol_rt_write_str)(text.as_ptr(), text.len() as u64);
    unsafe { crate::dup2(old, 1) };
}

fn child_states(c: &Case) {
    let a = &c.api;
    let all = |label: &str, child| {
        c.note("at", label);
        c.seen("try", (a.fol_rt_child_try_wait)(child));
        let pid = (a.fol_rt_child_pid)(child);
        c.seen("pid", pid.min(1));
        pid
    };
    c.seen("fault first", on(a.fol_rt_remove_file, c.path("missing")));
    for child in [0, -1, 1, 999, i64::MIN] {
        all("unknown", child);
        c.seen("wait", (a.fol_rt_child_wait)(child));
        for signal in [0, 15, -1, 1 << 31, 1 << 32] {
            c.seen("kill", (a.fol_rt_child_kill)(child, signal));
        }
    }
    let child = c.spawn("sh", &[b"-c", b"exit 7"]);
    c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
    c.seen("wait", (a.fol_rt_child_wait)(child));
    c.seen("wait again", (a.fol_rt_child_wait)(child));
    all("consumed", child);

    let child = c.spawn("sleep", &[b"30"]);
    let pid = all("running", child);
    c.note("alive", Path::new(&format!("/proc/{pid}")).exists());
    for signal in [-1, 1 << 31, 65, 19, 18] {
        c.seen("kill", (a.fol_rt_child_kill)(child, signal));
    }
    c.seen("kill", (a.fol_rt_child_kill)(child, 15));
    c.seen("wait", (a.fol_rt_child_wait)(child));

    for (signal, code) in [(0, 0), (9, 0), (0, 3)] {
        let child = if code == 0 {
            c.spawn("sleep", &[b"30"])
        } else {
            c.spawn("sh", &[b"-c", b"exit 3"])
        };
        if code == 0 {
            c.seen("kill", (a.fol_rt_child_kill)(child, signal));
        }
        let ended = (0..2000).any(|_| {
            std::thread::sleep(Duration::from_millis(2));
            (a.fol_rt_child_try_wait)(child) != -2
        });
        c.note("ended", ended);
        all("ended", child);
        c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
        c.seen("kill", (a.fol_rt_child_kill)(child, 9));
        c.seen(
            "info",
            ints(|out| (a.fol_rt_child_wait_info)(child, 0, out)),
        );
        c.seen("wait", (a.fol_rt_child_wait)(child));
        all("consumed", child);
    }
    // One thread waits while others look on.
    let child = c.spawn("sleep", &[b"30"]);
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| (a.fol_rt_child_wait)(child));
        std::thread::sleep(Duration::from_millis(80));
        all("waited for", child);
        c.seen("second wait", (a.fol_rt_child_wait)(child));
        c.seen("kill", (a.fol_rt_child_kill)(child, 0));
        c.note("waiter", waiter.join().expect("waiter"));
    });
    all("consumed", child);
}

fn process_groups(c: &Case) {
    let a = &c.api;
    c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
    let ids = ints(|out| (a.fol_rt_process_ids)(out));
    let known = unsafe { [getuid(), crate::geteuid(), getgid(), getegid()] };
    c.same("ids", ids, known.map(i64::from).to_vec());
    let parent = i64::from(std::os::unix::process::parent_id());
    c.seen("parent", (a.fol_rt_process_ppid)() == parent);
    let me = i64::from(std::process::id());
    let group = |pid| {
        let group = (a.fol_rt_process_getpgid)(pid);
        c.seen("group", (group == me, group < 0));
    };
    group(0);
    c.seen("session", (a.fol_rt_process_setsid)() == me);
    c.seen("session", (a.fol_rt_process_setsid)());
    for pid in [0, me, 1 << 31, -1, i64::MIN, 0x7fff_ffff] {
        group(pid);
    }
    let child = c.spawn("sleep", &[b"30"]);
    let pid = (a.fol_rt_child_pid)(child);
    group(pid);
    for (pid, group) in [
        (0x7fff_ffff, 0),
        (-1, 0),
        (0, -1),
        (1 << 31, 1 << 31),
        (0, 1 << 31),
        (0, 0x7fff_ffff),
        (me, me),
    ] {
        c.seen("set group", (a.fol_rt_process_setpgid)(pid, group));
    }
    for (pid, signal) in [
        (pid, -1),
        (pid, 1 << 31),
        (pid, 65),
        (1 << 31, 0),
        (-(1 << 31) - 1, 0),
        (0x7fff_ffff, 0),
        (me, 0),
        (pid, 0),
        (pid, 15),
    ] {
        c.seen("signal", (signal, (a.fol_rt_kill_pid)(pid, signal)));
    }
    c.seen(
        "wait",
        ints(|out| (a.fol_rt_child_wait_info)(child, 1, out)),
    );
    for signal in [0, 15, -1, 65, 1 << 40, 0] {
        c.seen("parent ends", (a.fol_rt_process_set_pdeathsig)(signal));
        let mut now = 0i32;
        unsafe { prctl(2, &mut now) };
        c.note("set", now);
    }
}

extern "C" {
    fn prctl(option: i32, ...) -> i32;
    fn getuid() -> u32;
    fn getgid() -> u32;
    fn getegid() -> u32;
    fn sysconf(name: i32) -> i64;
    fn tzset();
    fn localtime_r(time: *const i64, parts: *mut [i64; 8]) -> *mut [i64; 8];
}

fn process_names(c: &Case) {
    let a = &c.api;
    for name in [
        &b"short"[..],
        b"",
        b"exactly fifteen",
        b"this one is too long",
        "caf\u{e9} caf\u{e9} \u{e9}\u{e9}".as_bytes(),
        "12345678901234\u{e9}".as_bytes(),
        "1234567890123\u{1f600}".as_bytes(),
        b"a\0b",
        b"fifteen letters\0",
        b"fourteen lett\0ers",
        b"raw\xff\xfe",
        b"0123456789abcd\xff",
    ] {
        c.seen(
            "name",
            (Text(name.to_vec()), on(a.fol_rt_process_set_name, name)),
        );
        let shown = std::fs::read("/proc/thread-self/comm").expect("thread name");
        c.note("shown", Text(shown));
    }
}

/// Choices relative to a bounded hard limit, so every machine answers alike.
fn limits(c: &Case) {
    let a = &c.api;
    let get = |resource| ints(|out| (a.fol_rt_sys_getrlimit)(resource, out));
    let set = |resource, soft, hard| (a.fol_rt_sys_setrlimit)(resource, soft, hard);
    let known = |number| {
        let mut limit = [0u64; 2];
        unsafe { crate::getrlimit(number, &mut limit) };
        limit.map(|bound| bound as i64).to_vec()
    };
    for (resource, number, most) in [
        (1, 7, 400),
        (2, 9, 1 << 40),
        (3, 4, 1 << 34),
        (4, 3, 1 << 34),
        (5, 6, 4000),
    ] {
        let before = known(number);
        c.note("resource", resource);
        c.same("limit", get(resource), before.clone());
        let hard = (before[1] as u64).min(most) as i64;
        let half = hard / 2;
        unsafe { crate::setrlimit(number, &[half as u64, hard as u64]) };
        for (label, soft, bound) in [
            ("half", half, hard),
            ("negative", -2, hard),
            ("negative bound", half, -2),
            ("above the bound", hard + 1, hard),
            ("far apart", i64::MIN, i64::MAX),
            ("equal", half, half),
            ("no bound", half, -1),
        ] {
            c.seen(label, set(resource, soft, bound));
            c.note("kept", known(number) == [soft, bound]);
            c.same("limit", get(resource), known(number));
        }
    }
    for resource in [0, 6, -1, i64::MIN, 1 << 32 | 1] {
        c.seen("unknown", (resource, get(resource)));
        c.seen("unknown", (resource, set(resource, 5, 6)));
        c.seen("unknown", (resource, set(resource, -2, 6)));
    }
}

fn system_facts(c: &Case) {
    let a = &c.api;
    c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
    let kernel = |fact: &str| {
        let text = std::fs::read(format!("/proc/sys/kernel/{fact}")).expect("kernel fact");
        Some(Text(text.trim_ascii_end().to_vec()))
    };
    let mut known = ["ostype", "hostname", "osrelease", "version"]
        .map(kernel)
        .to_vec();
    known.push(Some(Text(std::env::consts::ARCH.into())));
    c.same("uname", texts(|out| (a.fol_rt_sys_uname)(out)), known);
    c.same(
        "host",
        take_str(|out| (a.fol_rt_sys_hostname)(out)).1,
        kernel("hostname"),
    );
    // The page size, open files, clock ticks and processors
    for (name, key) in [(1, 30), (2, 4), (3, 2), (4, 84)] {
        c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
        c.same("fact", (a.fol_rt_sys_conf)(name), unsafe { sysconf(key) });
    }
    for name in [0, 5, -1, i64::MIN, 1 << 32 | 1] {
        c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
        c.seen("fact", (name, (a.fol_rt_sys_conf)(name)));
    }
    unsafe { crate::setrlimit(7, &[123, 456]) };
    c.seen("fact", (a.fol_rt_sys_conf)(2));
}

fn terminal_facts(c: &Case) {
    let a = &c.api;
    c.seen("session", (a.fol_rt_process_setsid)() > 0);
    let ends = ints(|out| (a.fol_rt_pty_open)(77, 33, 700, 400, out));
    let [master, slave] = ends[..] else {
        panic!("no terminal")
    };
    let file = c.open("plain", 0);
    let null = c.adopt(std::os::fd::IntoRawFd::into_raw_fd(
        std::fs::File::open("/dev/null").expect("null device"),
    ));
    let facts = |handle| {
        c.seen("size", ints(|out| (a.fol_rt_tty_size)(handle, out)));
        c.seen("settings", ints(|out| (a.fol_rt_tty_getattr)(handle, out)));
        c.seen("group", (a.fol_rt_tty_getpgrp)(handle));
        let name = take_str(|out| (a.fol_rt_tty_name)(handle, out))
            .1
            .expect("name");
        let name = String::from_utf8(name.0).expect("name");
        let real = std::fs::read_link(format!("/proc/self/fd/{}", c.raw(handle).max(0)));
        c.seen(
            "name",
            (
                name.is_empty(),
                real.is_ok_and(|real| real == Path::new(&name)),
            ),
        );
    };
    for handle in [master, slave, file, null, 0, 999, -1] {
        facts(handle);
    }
    // Make the terminal the controlling one.
    let taken = (a.fol_rt_fd_ioctl_int)(slave, 0x540e, 0);
    c.seen("take", taken);
    let me = i64::from(std::process::id());
    c.seen("group", (a.fol_rt_tty_getpgrp)(slave) == me);
    for (handle, group) in [
        (slave, me),
        (slave, 0),
        (slave, -1),
        (slave, 1 << 31),
        (slave, 0x7fff_ffff),
        (file, me),
        (999, me),
        (999, 0),
    ] {
        c.seen("set group", (a.fol_rt_tty_setpgrp)(handle, group));
    }
    (a.fol_rt_pty_resize)(master, 10, 20, 30, 65_535);
    c.seen("size", ints(|out| (a.fol_rt_tty_size)(slave, out)));
    (a.fol_rt_tty_setattr)(slave, 0, &header(&[1i64, 2, 0xbf, 8, 200, 100]));
    c.seen("settings", ints(|out| (a.fol_rt_tty_getattr)(slave, out)));
    unsafe { crate::signal(1, 1) };
    for handle in [slave, file, null, master] {
        c.seen("close", (a.fol_rt_fd_close)(handle));
    }
}

/// Puts a file with the contents on standard input.
fn feed(c: &Case, contents: &[u8]) {
    let path = c.root.join("input");
    std::fs::write(&path, contents).expect("input");
    let file = std::fs::File::open(path).expect("input");
    assert_eq!(unsafe { crate::dup2(file.as_raw_fd(), 0) }, 0);
}

fn line(a: &Api) -> Option<Text> {
    take_str(|out| (a.fol_rt_read_line)(out)).1
}

fn rest(a: &Api) -> Option<Text> {
    take_str(|out| (a.fol_rt_read_all)(out)).1
}

fn input_lines(c: &Case) {
    let a = &c.api;
    let long = "long line \u{e9} ".repeat(9000);
    let edge = |length| [vec![b'e'; length], b"\r\nnext\n".to_vec()].concat();
    let noisy: Vec<u8> = noise(40_000).iter().map(|byte| byte & 0x7f).collect();
    for contents in [
        b"one\ntwo\r\n\r\r\n\nlast".to_vec(),
        b"\n".to_vec(),
        b"".to_vec(),
        b"\r\r\r".to_vec(),
        b"a\rb\r\n \t \n\0\n".to_vec(),
        b"good\nbad \xff\ngood\ncut \xe2\x82".to_vec(),
        "caf\u{e9}\n\u{65e5}\u{672c}\n".into(),
        format!("{long}\n{long}").into_bytes(),
        edge(8191),
        edge(8192),
        edge(8190),
        edge(16_384),
        noisy,
    ] {
        c.note("input", contents.len());
        feed(c, &contents);
        for _ in 0..7 {
            c.seen("line", line(a));
        }
        c.seen("rest", rest(a));
        feed(c, &contents);
        c.seen("line", line(a));
        c.seen("rest", rest(a));
        c.seen("rest", rest(a));
        c.seen("line", line(a));
        feed(c, &contents);
        c.seen("all", rest(a));
    }
    let large = "large input\n".repeat(200_000);
    feed(c, large.as_bytes());
    c.seen("all", rest(a));
    let directory = std::fs::File::open(&c.root).expect("directory");
    unsafe { crate::dup2(directory.as_raw_fd(), 0) };
    c.seen("directory", (line(a), rest(a)));
    c.seen("directory", rest(a));
    unsafe { crate::close(0) };
    c.seen("closed", line(a));
    c.seen("closed", rest(a));
    let null = std::fs::File::open("/dev/null").expect("null device");
    unsafe { crate::dup2(null.as_raw_fd(), 0) };
}

fn keys_and_lines(c: &Case) {
    let a = &c.api;
    feed(c, b"abc\nsecond\nthird\nfourth");
    c.seen("key", (a.fol_rt_read_key)());
    c.seen("line", line(a));
    c.seen("key", (a.fol_rt_read_key_ms)(1000));
    c.seen("line", line(a));
    c.seen("key", (a.fol_rt_read_key)());
    c.seen("rest", rest(a));
    // A key request that ran out of time still gets the next byte.
    let (reader, mut writer) = std::io::pipe().expect("pipe");
    unsafe { crate::dup2(reader.as_raw_fd(), 0) };
    c.seen("no key", (a.fol_rt_read_key_ms)(30));
    std::thread::sleep(Duration::from_millis(50));
    writer.write_all(b"xline\nmore\n").expect("write");
    std::thread::sleep(Duration::from_millis(50));
    c.seen("line", line(a));
    c.seen("key", (a.fol_rt_read_key)());
    c.seen("line", line(a));
    drop(writer);
    c.seen("line", line(a));
    c.seen("key", (a.fol_rt_read_key)());
    feed(c, b"after the end\nof keys");
    c.seen("key", (a.fol_rt_read_key)());
    c.seen("line", line(a));
    c.seen("rest", rest(a));
    c.seen("key", (a.fol_rt_read_key_ms)(10));
}

fn calendar(c: &Case) {
    let a = &c.api;
    let mut rng = Rng(3);
    c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
    let mut times = vec![
        0,
        -1,
        1,
        86_399_999,
        86_400_000,
        -86_400_000,
        i64::MIN,
        i64::MAX,
    ];
    times.extend([
        951_782_400_000,
        951_868_799_999,
        4_107_542_400_000,
        -62_135_596_800_000,
    ]);
    for shift in 0..63 {
        times.extend([1 << shift, -(1 << shift)]);
        times.extend((0..6).map(|_| (rng.next() as i64) >> shift));
    }
    for day in -1500..1500 {
        times.push(day * 86_400_000 * 31 + rng.below(86_400_000));
    }
    for time in times {
        let parts = ints(|out| (a.fol_rt_time_parts)(time, out));
        c.note("parts", (time, &parts));
        c.note("time", (a.fol_rt_time_from_parts)(&header(&parts[..7])));
    }
    c.seen("no error", ());
    let extremes = [
        0,
        1,
        -1,
        12,
        13,
        60,
        i64::MIN,
        i64::MAX,
        i64::MIN + 1,
        1 << 40,
    ];
    let mut parts = Vec::new();
    for round in 0..4000 {
        parts.clear();
        for _ in 0..rng.below(10) {
            parts.push(match rng.below(4) {
                0 => extremes[rng.below(10) as usize],
                1 => rng.next() as i64 >> rng.below(63),
                _ => rng.below(120) - 40,
            });
        }
        if round % 3 == 0 && !parts.is_empty() {
            parts[0] = 1500 + rng.below(1000);
        }
        c.note(
            "time",
            (&parts, (a.fol_rt_time_from_parts)(&header(&parts))),
        );
    }
}

fn zone_files(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            zone_files(&path, found);
        } else {
            found.push(path);
        }
    }
}

/// The machine's zones without `posixrules`, whose rules the C library gives to
/// zones that name none.
fn zone_directory(c: &Case) -> PathBuf {
    let machine = std::env::var("TZDIR").unwrap_or("/usr/share/zoneinfo".into());
    let directory = c.root.join("zoneinfo");
    std::fs::create_dir(&directory).expect("zone directory");
    for entry in std::fs::read_dir(machine).into_iter().flatten().flatten() {
        if entry.file_name() != "posixrules" {
            symlink(entry.path(), directory.join(entry.file_name())).expect("zone link");
        }
    }
    directory
}

/// The C library's offset from universal time in the current zone.
fn known_offset(time: i64) -> i64 {
    let mut parts = [0i64; 8];
    unsafe { tzset() };
    let filled = unsafe { localtime_r(&time, &mut parts) };
    if filled.is_null() {
        0
    } else {
        parts[5]
    }
}

/// Every offset must be the C library's; the log names the zones that differ.
fn zones(c: &Case) {
    let a = &c.api;
    c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
    let mut times = vec![0, -1, 1 << 31, (1 << 31) - 1, -(1 << 31), -(1 << 31) - 1];
    times.extend([
        i64::MIN,
        i64::MAX,
        67_768_036_191_676_799,
        67_768_036_191_676_800,
    ]);
    times.extend([
        -67_768_040_609_740_800,
        -67_768_040_609_740_801,
        1 << 40,
        -(1 << 40),
    ]);
    times.extend((-60..200).map(|step| step * 40 * 86_400 * 9 + step * 4321));
    // Hours around the changes of three years
    times.extend((0..1100).map(|step| 2_050_000_000 + step * 86_400 + (step % 24) * 3600));
    let directory = zone_directory(c);
    put_env("TZDIR", Some(directory.as_os_str().as_bytes()));
    let offsets = |label: &str, times: &[i64]| {
        for time in times {
            let (offset, known) = ((a.fol_rt_tz_offset_sec)(*time), known_offset(*time));
            if offset != known {
                return c.note("differs", (label, time, offset, known));
            }
        }
    };
    let plain = |zone: &str, time| {
        put_env("TZ", Some(zone.as_bytes()));
        c.note(zone, (time, (a.fol_rt_tz_offset_sec)(time)));
    };
    for time in [0, 1_700_000_000, 1_720_000_000] {
        plain("UTC0", time);
        plain("CET-1CEST,M3.5.0,M10.5.0/3", time);
        plain("EST+5EDT+4:30:15,M3.2.0/2:30:10,M11.1.0", time);
    }
    let mut files = Vec::new();
    zone_files(&directory, &mut files);
    files.sort();
    for file in files.iter() {
        let name = file
            .strip_prefix(&directory)
            .expect("zone")
            .to_str()
            .expect("zone");
        put_env("TZ", Some(name.as_bytes()));
        offsets(name, &times);
    }
    for text in [
        "UTC0",
        "CET-1CEST",
        "CET-1CEST,M3.5.0,M10.5.0/3",
        "EST5EDT",
        "EST5EDT4",
        "EST+5EDT+4:30:15,M3.2.0/2:30:10,M11.1.0",
        "AEST-10AEDT,M10.1.0,M4.1.0/3",
        "<+0330>-3:30<+0430>,J79/24,J263/24",
        "<-03>3<-02>,M3.5.0/-2,M10.5.0/-1",
        "IST-1GMT0,M10.5.0,M3.5.0/1",
        "XXX4YYY,0/0,364/25",
        "XXX4YYY,J1/0,J365/25",
        "XXX4YYY,59,60",
        "XXX4YYY,J59,J60",
        "XXX-14",
        "XXX+25",
        "XXX-24:59:59",
        "XXX-1:99:99",
        "XX4",
        "XXX",
        "<XXX",
        "<XX>4",
        "<X-1>4",
        "XXX4Y",
        "XXX4YYY,",
        "XXX4YYY,M3.2.0",
        "XXX4YYY,M13.1.0,M4.1.0",
        "XXX4YYY,M3.6.0,M4.1.0",
        "XXX4YYY,M3.1.7,M4.1.0",
        "XXX4YYY,J0,J5",
        "XXX4YYY,J366,J5",
        "XXX4YYY,3x,5",
        "XXX4YYY,3/,5",
        "XXX4YYY,3/x,5",
        "XXX4YYY3,3/1:2:3,300/-1:2:3",
        "XXX4YYY,M3.2.0/2,M11.1.0/2junk",
        "XXX4:",
        "XXX4:30:",
        "XXX4YYY;M3.2.0,M11.1.0",
        "XXX4YYY,M2.5.4,M9.5.6",
        "no/such/zone",
        "/no/such/zone",
        "",
        ":",
        ":UTC0",
        ":Europe/Paris",
        "::UTC",
        "/dev/null",
        ".",
        "..",
        "Europe",
        "+5",
        "-5",
        "5",
        "XXX 4",
        "XXX4 ",
        "XXX--4",
        "xxx4yyy",
        "XXX04YYY03,M03.02.00,M11.01.00",
    ] {
        put_env("TZ", Some(text.as_bytes()));
        offsets(text, &times);
    }
    broken_zones(c, &files, &|label| offsets(label, &times[..200]));
    put_env("TZ", None);
    offsets("host", &times);
    put_env("TZ", Some(b"Europe/Paris"));
    put_env("TZDIR", Some(&c.path("dir")));
    offsets("elsewhere", &times);
    c.seen("no error", ());
}

/// Damaged and shortened copies of a zone file.
fn broken_zones(c: &Case, files: &[PathBuf], offsets: &dyn Fn(&str)) {
    let Some(file) = files.iter().find(|file| file.ends_with("America/New_York")) else {
        return;
    };
    let whole = std::fs::read(file).expect("zone file");
    let mut rng = Rng(11);
    let mut variants = vec![whole.clone(), b"TZif".to_vec(), noise(500)];
    let first = [vec![b'T', b'Z', b'i', b'f', 0], whole[5..].to_vec()].concat();
    variants.push(first);
    for _ in 0..60 {
        variants.push(whole[..rng.below(whole.len() as i64) as usize].to_vec());
    }
    variants.push(whole[..whole.len() - 1].to_vec());
    variants.push([&whole[..], b"junk"].concat());
    let text = whole[..whole.len() - 1]
        .iter()
        .rposition(|byte| *byte == b'\n');
    let text = text.expect("rules") + 1;
    for rules in ["", "XXX3", "junk", "XXX3YYY,M1.1.1,M6.1.1"] {
        variants.push([&whole[..text], rules.as_bytes(), b"\n"].concat());
    }
    variants.push(whole[..text].to_vec());
    variants.push(whole[..text - 1].to_vec());
    for (index, contents) in variants.iter().enumerate() {
        // Every copy has its own name, as the C library remembers the last one.
        let name = c.path(format!("zone{index}"));
        std::fs::write(c.root.join(format!("zone{index}")), contents).expect("zone file");
        put_env("TZ", Some(&name));
        offsets(&format!("copy {index}"));
    }
}

fn shared_cells(c: &Case) {
    let a = &c.api;
    c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
    let unknown = [0, -1, i64::MIN, i64::MAX, 6001];
    let made: Vec<i64> = (0..6000)
        .map(|value| (a.fol_rt_atomic_new)(value * 3))
        .collect();
    let numbered = made
        .iter()
        .zip(1..)
        .all(|(handle, number)| *handle == number);
    c.note("numbered", numbered);
    let total: i64 = made
        .iter()
        .map(|handle| (a.fol_rt_atomic_load)(*handle))
        .sum();
    c.note("total", total);
    for handle in unknown.into_iter().chain([1, 1024, 1025, 3072, 3073, 6000]) {
        c.seen("load", (a.fol_rt_atomic_load)(handle));
        c.seen("add", (a.fol_rt_atomic_add)(handle, i64::MAX));
        c.seen("add", (a.fol_rt_atomic_add)(handle, i64::MAX));
        c.seen("load", (a.fol_rt_atomic_load)(handle));
        c.seen("store", (a.fol_rt_atomic_store)(handle, -77));
        for (expected, desired) in [(5, 6), (-77, -1), (-1, 8), (-77, 9)] {
            c.seen("exchange", (a.fol_rt_atomic_cas)(handle, expected, desired));
        }
        c.seen("load", (a.fol_rt_atomic_load)(handle));
    }
    let shared = (a.fol_rt_atomic_new)(0);
    let handles: Vec<i64> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let own: Vec<i64> = (0..2000).map(|_| (a.fol_rt_atomic_new)(5)).collect();
                    for _ in 0..5000 {
                        (a.fol_rt_atomic_add)(shared, 1);
                        loop {
                            let seen = (a.fol_rt_atomic_load)(shared);
                            if (a.fol_rt_atomic_cas)(shared, seen, seen + 1) == seen {
                                break;
                            }
                        }
                    }
                    own
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| thread.join().expect("thread"))
            .collect()
    });
    c.note("counted", (a.fol_rt_atomic_load)(shared));
    let mut sorted = handles.clone();
    sorted.sort_unstable();
    sorted.dedup();
    c.note(
        "distinct",
        (
            sorted.len(),
            sorted.first().copied(),
            sorted.last().copied(),
        ),
    );
    let values = handles
        .iter()
        .all(|handle| (a.fol_rt_atomic_load)(*handle) == 5);
    c.note("kept", values);
}

fn variables(c: &Case) {
    let a = &c.api;
    c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
    let shown = || {
        let all = texts(|out| (a.fol_rt_env_vars)(out));
        let all: Vec<String> = all
            .into_iter()
            .map(|pair| String::from_utf8(pair.expect("pair").0).expect("utf-8"))
            .collect();
        let mut known: Vec<String> = std::env::vars()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        known.sort();
        c.note("complete", (all == known, all.len() == known.len()));
        let own: Vec<_> = all
            .into_iter()
            .filter(|pair| pair.starts_with("FOL_V"))
            .collect();
        c.seen("variables", own);
    };
    shown();
    for (name, value) in [
        ("FOL_V", "plain"),
        ("FOL_V_2", ""),
        ("FOL_VA", "a=b=c"),
        ("FOL_V\u{e9}", "caf\u{e9} \u{65e5}"),
        ("FOL_V-", "after"),
        ("FOL_V", "changed"),
    ] {
        put_env(name, Some(value.as_bytes()));
        shown();
    }
    put_env("FOL_V_LONG", Some("v".repeat(100_000).as_bytes()));
    shown();
    unsafe { clearenv() };
    c.seen("nothing", texts(|out| (a.fol_rt_env_vars)(out)));
}

extern "C" {
    fn clearenv() -> i32;
}

#[no_mangle]
#[inline(never)]
extern "C" fn fol_trace_inner(api: &Api, depth: i64) -> *mut Text {
    if depth > 0 {
        return fol_trace_outer(api, depth - 1);
    }
    let text = take_str(|out| (api.fol_rt_backtrace)(out))
        .1
        .expect("trace");
    Box::into_raw(Box::new(text))
}

#[no_mangle]
#[inline(never)]
extern "C" fn fol_trace_outer(api: &Api, depth: i64) -> *mut Text {
    let text = fol_trace_inner(api, depth);
    std::hint::black_box(text)
}

/// The active functions are named from the innermost outwards.
fn active_functions(c: &Case) {
    let a = &c.api;
    c.seen("fault", on(a.fol_rt_remove_file, c.path("missing")));
    let look = |label: &str, depth| {
        let text = fol_trace_outer(a, depth);
        let text = unsafe { Box::from_raw(text) };
        let text = String::from_utf8(text.0).expect("utf-8 trace");
        let frames: Vec<&str> = text
            .lines()
            .filter_map(|line| line.trim_start().split_once(": "))
            .filter(|(number, _)| number.bytes().all(|byte| byte.is_ascii_digit()))
            .map(|(_, name)| name)
            .collect();
        let own: Vec<&&str> = frames
            .iter()
            .filter(|name| name.starts_with("fol_trace_"))
            .collect();
        c.seen(label, own);
        let numbers = text.lines().filter_map(|line| {
            line.get(..6)?
                .trim_start()
                .strip_suffix(": ")?
                .parse::<usize>()
                .ok()
        });
        c.note("numbered", numbers.take(9).eq(0..9usize));
        let place = |part: &str| frames.iter().position(|name| name.contains(part));
        c.note(
            "inside",
            place("fol_rt_backtrace") < place("fol_trace_inner"),
        );
        frames
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    let frames = look("direct", 0);
    let last = frames.iter().rposition(|name| name.contains("fol_trace_"));
    let outer = &frames[last.expect("own frame") + 1..];
    let shown = |part: &str| outer.iter().any(|name| name.contains(part));
    c.note(
        "callers",
        (
            shown("child_case"),
            shown("start_thread") || outer.len() > 10,
        ),
    );
    look("deep", 30);
    let api = *a;
    let text = std::thread::spawn(move || {
        let text = unsafe { Box::from_raw(fol_trace_outer(&api, 3)) };
        String::from_utf8(text.0).expect("utf-8 trace")
    });
    let text = text.join().expect("thread");
    c.note("in a thread", text.matches("fol_trace_").count());
    c.seen("no error", ());
}

fn retained_output(c: &Case) {
    let a = &c.api;
    let write = |text: &[u8]| {
        (a.fol_rt_write_str)(text.as_ptr(), text.len() as u64);
        c.seen("write", text.len());
    };
    let echo = |text: &[u8]| {
        (a.fol_rt_echo_str)(text.as_ptr(), text.len() as u64);
        c.seen("echo", text.len());
    };
    let old = unsafe { crate::dup(1) };
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .expect("full device");
    let (x, y) = (vec![b'x'; 600], vec![b'y'; 1024]);
    let lines = b"first\nsecond\nthird".to_vec();
    let texts: Vec<Vec<u8>> = [
        &b"lost"[..],
        b"",
        b"line\n",
        b"\n",
        &lines,
        &x,
        &y,
        &y[..1023],
        &noise(3000),
    ]
    .iter()
    .map(|text| text.to_vec())
    .collect();
    for first in &texts {
        for second in &texts {
            for how in 0..4 {
                unsafe { crate::dup2(full.as_raw_fd(), 1) };
                let calls = [&write as &dyn Fn(&[u8]), &echo];
                calls[how & 1](first);
                calls[how >> 1](second);
                unsafe { crate::dup2(old, 1) };
                calls[how >> 1](b"<kept>");
                echo(b"<end>");
            }
        }
    }
    // A pipe without room takes part of the output.
    let (mut reader, writer) = std::io::pipe().expect("pipe");
    let fd = writer.as_raw_fd();
    unsafe { crate::fcntl(fd, 4, 0o4000) };
    for size in [65_000usize, 65_536, 64_000] {
        let mut taken = vec![0; 200_000];
        unsafe { crate::write(fd, taken.as_ptr().cast(), size) };
        unsafe { crate::dup2(fd, 1) };
        for text in [&b"small"[..], &x, &x, &y, b"tail\n", &noise(70_000)] {
            write(text);
        }
        let count = std::io::Read::read(&mut reader, &mut taken).expect("read");
        c.note("taken", Text(taken[..count].to_vec()));
        echo(b"after");
        write(b"more");
        let count = std::io::Read::read(&mut reader, &mut taken).expect("read");
        c.note("taken", Text(taken[..count].to_vec()));
        unsafe { crate::dup2(old, 1) };
        echo(b"<end>");
    }
    // Without a standard output everything counts as written.
    unsafe { crate::dup2(full.as_raw_fd(), 1) };
    write(b"dropped");
    unsafe { crate::close(1) };
    write(b"nowhere");
    echo(b"nowhere");
    unsafe { crate::dup2(old, 1) };
    unsafe { crate::close(old) };
    echo(b"<end>");
}
