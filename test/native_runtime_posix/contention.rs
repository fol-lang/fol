//! Work of several threads and children on the same handles.

use crate::{header, ints, noise, on, raw_bytes, strs, Api, Case, Text};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::sync::Barrier;
use std::time::{Duration, Instant};

scenarios! { "posix_contention":
    child_races denied_children long_pipelines ended_pipelines failed_starts signalled_groups
    resized_terminals joined_events shared_keys closed_lock_waits shared_mappings retired_sockets
    unread_peers
}

fn shell(c: &Case, script: &str, streams: &[i64]) -> i64 {
    c.spawn_io("sh", &[b"-c", script.as_bytes()], streams)
}

fn wait(a: &Api, child: i64) -> i64 {
    (a.fol_rt_child_wait)(child)
}

fn try_wait(a: &Api, child: i64) -> i64 {
    (a.fol_rt_child_try_wait)(child)
}

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").map_or(0, |tasks| tasks.count())
}

/// Writes everything in pieces, or returns the error that ended the writing.
fn write_all(a: &Api, handle: i64, bytes: &[u8]) -> Result<(), i64> {
    let mut rest = bytes;
    while !rest.is_empty() {
        let piece = &rest[..rest.len().min(32_768)];
        let count = (a.fol_rt_file_write)(handle, &header(piece));
        if count < 0 {
            return Err((a.fol_rt_os_error_kind)());
        }
        rest = &rest[count as usize..];
    }
    Ok(())
}

/// Everything up to the end of a pipe, which is closed then.
fn read_all(a: &Api, handle: i64) -> Vec<u8> {
    let mut all = Vec::new();
    loop {
        let part = raw_bytes(|out| (a.fol_rt_file_read)(handle, 65_536, out)).0;
        assert_eq!((a.fol_rt_os_error_kind)(), 0);
        if part.is_empty() {
            assert_eq!((a.fol_rt_file_close)(handle), 0);
            return all;
        }
        all.extend(part);
    }
}

/// Polls, waits and kills meet at one child, and never touch another one.
fn child_races(c: &Case) {
    let a = &c.api;
    let witness = c.spawn("sleep", &[b"30"]);
    let (descriptors, tasks) = (crate::open_descriptors(), threads());
    for _ in 0..128 {
        let child = shell(c, "exit 7", &[-1, -1, -1]);
        let code = (0..5000).find_map(|_| {
            std::thread::sleep(Duration::from_millis(1));
            Some(try_wait(a, child)).filter(|code| *code != -2)
        });
        assert_eq!(code, Some(7));
        assert_eq!(try_wait(a, child), 7);
        assert_eq!((a.fol_rt_child_pid)(child), -1);
        assert_eq!((a.fol_rt_child_kill)(child, 0), -1);
        assert_eq!((wait(a, child), wait(a, child)), (7, -1));

        let child = shell(c, "exit 7", &[-1, -1, -1]);
        let start = Barrier::new(3);
        let (waited, killed) = std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                start.wait();
                wait(a, child)
            });
            let killer = scope.spawn(|| {
                start.wait();
                (a.fol_rt_child_kill)(child, 9)
            });
            start.wait();
            assert!(matches!(try_wait(a, child), -2 | -1 | 7));
            (
                waiter.join().expect("waiter"),
                killer.join().expect("killer"),
            )
        });
        assert!(matches!(waited, -1 | 7), "waited {waited}");
        assert!(matches!(killed, -1 | 0), "killed {killed}");
        assert_eq!(try_wait(a, child), -1);
        assert_eq!(try_wait(a, witness), -2);
    }
    let settled = (0..2000).any(|_| {
        std::thread::sleep(Duration::from_millis(1));
        threads() == tasks
    });
    c.note("threads settle", settled);
    c.note("descriptors", crate::open_descriptors() == descriptors);
    let ended = std::thread::scope(|scope| {
        let waiter = scope.spawn(|| wait(a, witness));
        std::thread::sleep(Duration::from_millis(80));
        // One blocked wait holds up neither other children nor the signal.
        let start = Instant::now();
        let quick = wait(a, shell(c, "exit 6", &[-1, -1, -1]));
        c.note("quick", (quick, start.elapsed() < Duration::from_secs(10)));
        for signal in [-1, (1 << 32) + 9, i64::MAX] {
            c.seen("kill", (a.fol_rt_child_kill)(witness, signal));
            c.note("still runs", try_wait(a, witness));
        }
        c.seen("kill", (a.fol_rt_child_kill)(witness, 0));
        waiter.join().expect("waiter")
    });
    c.note("witness", ended);
}

/// No process can be started while the user may own none.
fn denied_children(c: &Case) {
    let mut old = [0u64; 2];
    unsafe { crate::getrlimit(6, &mut old) };
    unsafe { crate::setrlimit(6, &[0, old[1]]) };
    let print = &[&b"-c"[..], b"printf printed"];
    c.seen("input", c.input("sh", print, b""));
    c.seen("capture", c.capture("sh", print));
    c.seen("status", c.status("sh", print));
    c.seen("spawn", c.spawn("sh", print));
    unsafe { crate::setrlimit(6, &old) };
    c.seen("input", c.input("sh", print, b""));
}

fn long_pipelines(c: &Case) {
    let a = &c.api;
    const SIZE: usize = 16 << 20;
    let [input, link, output, errors] = [(); 4].map(|()| c.pipe());
    let zeros = format!("head -c {SIZE} /dev/zero | tr '\\000'");
    let script = format!("{zeros} A; {zeros} E >&2; cat");
    let first = shell(c, &script, &[input[0], link[1], errors[1]]);
    let second = shell(c, "exec cat", &[link[0], output[1], -1]);
    for handle in [input[0], link[0], link[1], output[1], errors[1]] {
        assert_eq!((a.fol_rt_file_close)(handle), 0);
    }
    let sent: Vec<u8> = (0..SIZE).map(|index| index as u8).collect();
    let (passed, failed) = std::thread::scope(|scope| {
        scope.spawn(|| {
            write_all(a, input[1], &sent).expect("a reader");
            (a.fol_rt_file_close)(input[1])
        });
        let errors = scope.spawn(|| read_all(a, errors[0]));
        (read_all(a, output[0]), errors.join().expect("errors"))
    });
    c.note("ended", (wait(a, first), wait(a, second)));
    c.note("sizes", (passed.len(), failed.len()));
    c.note(
        "own output",
        passed[..SIZE].iter().all(|byte| *byte == b'A'),
    );
    c.note("passed on", passed[SIZE..] == sent);
    c.note("errors", failed.iter().all(|byte| *byte == b'E'));
    // The same three streams through one call
    let text = vec![b'i'; SIZE / 2];
    let shown = c.input("sh", &[b"-c", script.as_bytes()], &text);
    let shown: Vec<Vec<u8>> = shown
        .into_iter()
        .map(|part| part.expect("text").0)
        .collect();
    c.note("status", Text(shown[0].clone()));
    c.note("sizes", (shown[1].len(), shown[2].len()));
    c.note("texts", shown[1][SIZE..] == text);
    c.note("errors", shown[2].iter().all(|byte| *byte == b'E'));
}

fn ended_pipelines(c: &Case) {
    let a = &c.api;
    unsafe { crate::signal(13, 1) };
    for (label, script) in [
        ("closed early", "exec 0<&-; printf closed; exit 7"),
        ("killed", "exec sleep 30"),
    ] {
        let (input, output) = (c.pipe(), c.pipe());
        let child = shell(c, script, &[input[0], output[1], -1]);
        (a.fol_rt_file_close)(input[0]);
        (a.fol_rt_file_close)(output[1]);
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                let result = write_all(a, input[1], &vec![b'x'; 1 << 20]);
                (a.fol_rt_file_close)(input[1]);
                result
            });
            let reader = scope.spawn(|| Text(read_all(a, output[0])));
            std::thread::sleep(Duration::from_millis(50));
            if label == "killed" {
                c.seen("kill", (a.fol_rt_child_kill)(child, 0));
            }
            c.note(label, wait(a, child));
            c.note("written", writer.join().expect("writer"));
            c.note("read", reader.join().expect("reader"));
        });
    }
    // A child without the pipe does not keep its writing end open.
    let pair = c.pipe();
    let child = shell(c, "exec sleep 30", &[-1, -1, -1]);
    (a.fol_rt_file_close)(pair[1]);
    let start = Instant::now();
    c.note("read", Text(read_all(a, pair[0])));
    c.note("at once", start.elapsed() < Duration::from_secs(10));
    (a.fol_rt_child_kill)(child, 0);
    c.note("ended", wait(a, child));
}

/// A failed start leaves its pipes usable and no descriptor behind.
fn failed_starts(c: &Case) {
    let a = &c.api;
    let before = crate::open_descriptors();
    for _ in 0..128 {
        let pair = c.pipe();
        for streams in [
            &[][..],
            &[-1; 4],
            &[-2, -1, -1],
            &[pair[0], pair[1], i64::MAX],
        ] {
            assert_eq!(shell(c, "exit 0", streams), -1);
            assert_eq!((a.fol_rt_os_error_kind)(), 13);
        }
        assert_eq!(
            c.spawn_io("/no/such/child", &[], &[pair[0], pair[1], -1]),
            -1
        );
        assert_eq!((a.fol_rt_os_error_kind)(), 1);
        assert_eq!(write_all(a, pair[1], &[0, 128, 255]), Ok(()));
        (a.fol_rt_file_close)(pair[1]);
        assert_eq!(read_all(a, pair[0]), [0, 128, 255]);
    }
    c.note("descriptors", crate::open_descriptors() == before);
    let pair = c.pipe();
    let mut old = [0u64; 2];
    unsafe { crate::getrlimit(7, &mut old) };
    unsafe { crate::setrlimit(7, &[0, old[1]]) };
    c.seen("denied pipe", c.pipe());
    c.seen("denied child", shell(c, "exit 0", &[pair[0], pair[1], -1]));
    unsafe { crate::setrlimit(7, &old) };
    c.note("write", write_all(a, pair[1], b"kept"));
    (a.fol_rt_file_close)(pair[1]);
    c.note("read", Text(read_all(a, pair[0])));
    c.note("child", wait(a, shell(c, "exit 7", &[-1, -1, -1])));
}

/// A signal to a negative number reaches the whole group.
fn signalled_groups(c: &Case) {
    let a = &c.api;
    let args = strs(&["-c", "sleep 30 & echo ready; wait"]);
    let [reader, writer] = c.pipe();
    let none: *const u8 = std::ptr::null();
    let child = (a.fol_rt_child_spawn_ex)(
        b"sh".as_ptr(),
        2,
        &header(&args),
        none,
        0,
        none.cast(),
        &header(&[-1, writer, -1]),
        1,
    );
    c.seen("spawn", child);
    (a.fol_rt_file_close)(writer);
    let line = raw_bytes(|out| (a.fol_rt_file_read)(reader, 100, out));
    c.note("started", line);
    let group = -(a.fol_rt_child_pid)(child);
    c.seen("signal", (a.fol_rt_kill_pid)(group, 15));
    c.seen("wait", c.wait(child));
    // The pipe ends with the last member.
    c.note("rest", Text(read_all(a, reader)));
}

fn resized_terminals(c: &Case) {
    let a = &c.api;
    let ends = ints(|out| (a.fol_rt_pty_open)(80, 24, 0, 0, out));
    let args = strs(&[
        "-c",
        "trap 'stty size; exit 0' WINCH; stty size; sleep 20 & wait $!",
    ]);
    let none: *const u8 = std::ptr::null();
    let child = (a.fol_rt_pty_spawn)(
        ends[1],
        b"sh".as_ptr(),
        2,
        &header(&args),
        none,
        0,
        none.cast(),
    );
    c.seen("spawn", child);
    (a.fol_rt_fd_close)(ends[1]);
    let until = |text: &str| {
        let mut shown = String::new();
        let readable = || {
            let ready = c.poll(&[ends[0]], &[1], 10_000);
            ready.get(1).is_some_and(|events| events & 1 == 1)
        };
        while !shown.contains(text) && readable() {
            let part = raw_bytes(|out| (a.fol_rt_fd_read)(ends[0], 256, out));
            shown.push_str(&String::from_utf8_lossy(&part.0));
        }
        shown
    };
    c.note("first", until("24 80\r\n"));
    c.seen("resize", (a.fol_rt_pty_resize)(ends[0], 120, 40, 0, 0));
    c.note("then", until("40 120\r\n"));
    c.seen("wait", wait(a, child));
    (a.fol_rt_fd_close)(ends[0]);
}

/// One queue waits for a pipe, a timer, a counter and a signal together.
fn joined_events(c: &Case) {
    let a = &c.api;
    let [reader, writer] = c.pipe();
    let timer = (a.fol_rt_timerfd_open)(1);
    let counter = (a.fol_rt_eventfd_open)(0);
    let signals = (a.fol_rt_signalfd_open)(&header(&[12i64]));
    let queue = (a.fol_rt_epoll_open)();
    let sources = [reader, timer, counter, signals];
    for handle in sources {
        c.seen("add", (a.fol_rt_epoll_ctl)(queue, 1, handle, 1));
    }
    (a.fol_rt_timerfd_arm)(timer, 15, 0);
    (a.fol_rt_fd_write)(writer, &header(b"AB"));
    (a.fol_rt_eventfd_signal)(counter, 3);
    unsafe { crate::raise(12) };
    let mut found = [None; 4];
    let start = Instant::now();
    while found.contains(&None) && start.elapsed() < Duration::from_secs(10) {
        let ready = ints(|out| (a.fol_rt_epoll_wait)(queue, 8, 100, out));
        for pair in ready.chunks_exact(2) {
            let place = sources.iter().position(|handle| *handle == pair[0]);
            let value = match place.expect("a known source") {
                0 => raw_bytes(|out| (a.fol_rt_fd_read)(reader, 16, out)).0[1].into(),
                1 => (a.fol_rt_timerfd_read)(timer),
                2 => (a.fol_rt_eventfd_read)(counter),
                _ => ints(|out| (a.fol_rt_signalfd_read)(signals, out))[0],
            };
            found[place.expect("a known source")] = Some((pair[1], value));
        }
    }
    c.note("found", found);
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| ints(|out| (a.fol_rt_epoll_wait)(queue, 4, 20_000, out)));
        std::thread::sleep(Duration::from_millis(40));
        c.seen("signal", (a.fol_rt_eventfd_signal)(counter, 5));
        c.note("woken", waiter.join().expect("waiter") == [counter, 1]);
    });
    c.seen("read", (a.fol_rt_eventfd_read)(counter));
    for handle in [queue, signals, counter, timer, reader, writer] {
        (a.fol_rt_fd_close)(handle);
    }
}

/// Several threads wait for keys; each key reaches one of them.
fn shared_keys(c: &Case) {
    let a = &c.api;
    let (keys, mut typist) = std::io::pipe().expect("pipe");
    assert_eq!(unsafe { crate::dup2(keys.as_raw_fd(), 0) }, 0);
    std::thread::scope(|scope| {
        let blocked = scope.spawn(|| (a.fol_rt_read_key)());
        std::thread::sleep(Duration::from_millis(40));
        let start = Instant::now();
        c.note("no key", (a.fol_rt_read_key_ms)(20));
        c.note("at once", start.elapsed() < Duration::from_secs(10));
        typist.write_all(b"A").expect("type");
        c.note("blocked", blocked.join().expect("reader"));
    });
    for (label, typed) in [("two keys", Some(b"BC")), ("the end", None)] {
        std::thread::scope(|scope| {
            let readers = [
                scope.spawn(|| (a.fol_rt_read_key)()),
                scope.spawn(|| (a.fol_rt_read_key_ms)(20_000)),
            ];
            std::thread::sleep(Duration::from_millis(40));
            match typed {
                Some(typed) => typist.write_all(typed).expect("type"),
                None => typist = std::io::pipe().expect("pipe").1,
            }
            let mut found = readers.map(|reader| reader.join().expect("reader"));
            found.sort_unstable();
            c.note(label, found);
        });
    }
}

/// A lock request keeps its file open although the handle is closed meanwhile.
fn closed_lock_waits(c: &Case) {
    let a = &c.api;
    let (holder, other) = (c.open("plain", 0), c.open("plain", 0));
    c.seen("lock", (a.fol_rt_file_lock)(holder, 1, 0));
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| (a.fol_rt_file_lock)(other, 1, 1));
        std::thread::sleep(Duration::from_millis(60));
        c.seen("close", (a.fol_rt_file_close)(other));
        c.seen("unlock", (a.fol_rt_file_unlock)(holder));
        c.note("waiter", waiter.join().expect("waiter"));
    });
    c.seen("lock", (a.fol_rt_file_lock)(holder, 1, 0));
    c.seen("close", (a.fol_rt_file_close)(holder));
}

/// Threads write and read one mapping while others are opened and closed.
fn shared_mappings(c: &Case) {
    let a = &c.api;
    let memory = (a.fol_rt_memfd_create)(b"shared".as_ptr(), 6, 4096);
    let map = (a.fol_rt_mmap_open)(memory, 0, 4096, 3, 1);
    c.seen("map", map);
    let whole = std::thread::scope(|scope| {
        scope.spawn(|| {
            for round in 0..2000 {
                let bytes = [round as u8; 64];
                assert_eq!((a.fol_rt_mmap_write_bytes)(map, 0, &header(&bytes)), 64);
                let filled = (a.fol_rt_mmap_fill_rect_u32)(map, 16, 0, 8, 4, 4, round);
                assert_eq!(filled, 16);
            }
        });
        scope.spawn(|| {
            for _ in 0..500 {
                let other = (a.fol_rt_mmap_open)(memory, 0, 4096, 1, 1);
                assert!((a.fol_rt_mmap_read_u32)(other, 0) >= 0);
                assert_eq!((a.fol_rt_mmap_close)(other), 0);
            }
        });
        let reader = scope.spawn(|| {
            (0..2000).all(|_| {
                let bytes = raw_bytes(|out| (a.fol_rt_mmap_read_bytes)(map, 0, 64, out));
                bytes.0.len() == 64
            })
        });
        reader.join().expect("reader")
    });
    c.note("whole reads", whole);
    let last = raw_bytes(|out| (a.fol_rt_mmap_read_bytes)(map, 0, 64, out));
    c.note("last bytes", last.0 == [1999u32 as u8; 64]);
    c.seen("last word", (a.fol_rt_mmap_read_u32)(map, 512));
    c.seen("close", (a.fol_rt_mmap_close)(map));
    c.seen("close", (a.fol_rt_fd_close)(memory));
}

/// The kernel's number of the call a thread sleeps in.
fn current_call(thread: i32) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/self/task/{thread}/syscall")).ok()?;
    text.split_whitespace().next().map(String::from)
}

extern "C" {
    fn gettid() -> i32;
}

/// A socket closed during a wait no longer counts, whatever its peer sends.
fn retired_sockets(c: &Case) {
    let a = &c.api;
    let server = on(a.fol_rt_tcp_listen, "127.0.0.1:0");
    let address = crate::take_str(|out| (a.fol_rt_tcp_local_addr)(server, out)).1;
    let address = String::from_utf8(address.expect("address").0).expect("address");
    let connect = || {
        let peer = std::net::TcpStream::connect(&address).expect("connect");
        (peer, (a.fol_rt_tcp_accept)(server))
    };
    for mixed in [false, true] {
        let (mut peer, retired) = connect();
        let live = mixed.then(connect);
        let watched: Vec<i64> = [retired]
            .into_iter()
            .chain(live.as_ref().map(|live| live.1))
            .collect();
        let (announce, thread) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                announce.send(unsafe { gettid() }).expect("listener");
                ints(|out| (a.fol_rt_poll_read)(&header(&watched), -1, out))
            });
            let thread = thread.recv().expect("thread");
            let asleep = (0..5000).any(|_| {
                std::thread::sleep(Duration::from_millis(1));
                matches!(current_call(thread).as_deref(), Some("7" | "271"))
            });
            c.note("asleep", asleep);
            c.seen("retire", (a.fol_rt_tcp_close)(retired));
            let _ = peer.write_all(b"unheard");
            if let Some((peer, handle)) = &live {
                std::thread::sleep(Duration::from_millis(100));
                c.note("still waits", !waiter.is_finished());
                (&mut &*peer).write_all(b"q").expect("send");
                c.note("woken", waiter.join().expect("waiter") == [*handle]);
                let got = raw_bytes(|out| (a.fol_rt_tcp_read_bytes)(*handle, 5, out));
                c.seen("received", got);
                (a.fol_rt_tcp_close)(*handle);
            } else {
                c.note("woken", waiter.join().expect("waiter"));
            }
        });
        // A later socket never takes the number of a closed one.
        let later = on(a.fol_rt_udp_bind, "127.0.0.1:0");
        c.note("new number", later > retired);
        let ready = ints(|out| (a.fol_rt_poll_read)(&header(&[retired]), 0, out));
        c.note("retired", ready);
        let got = raw_bytes(|out| (a.fol_rt_tcp_try_read_bytes)(retired, 4, out));
        c.seen("retired", got);
        (a.fol_rt_tcp_close)(later);
    }
    (a.fol_rt_tcp_close)(server);
}

/// A peer that reads nothing holds up neither the writer nor another peer.
fn unread_peers(c: &Case) {
    let a = &c.api;
    let server = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = server.local_addr().expect("address").to_string();
    let connect = || {
        let handle = on(a.fol_rt_tcp_connect, &address);
        (handle, server.accept().expect("peer").0)
    };
    let send = |handle, bytes: &[u8], offset| {
        (a.fol_rt_tcp_try_write_bytes)(handle, &header(bytes), offset)
    };
    let ((stalled, mut silent), (quick, mut other)) = (connect(), connect());
    c.seen("offset", send(stalled, &[17, 23, 0, 255], 2));
    let chunk = noise(65_536);
    let mut sent = vec![0, 255];
    let full = (0..4096).any(|_| {
        let count = send(stalled, &chunk, 0);
        sent.extend_from_slice(&chunk[..count.max(0) as usize]);
        count < 0
    });
    c.seen("full", full);
    c.seen("other peer", send(quick, b"quick", 0));
    let mut got = [0; 5];
    other.read_exact(&mut got).expect("receive");
    c.note("received", Text(got.to_vec()));
    c.seen("half closed", (a.fol_rt_tcp_shutdown)(stalled, 1));
    let mut all = Vec::new();
    silent.read_to_end(&mut all).expect("everything sent");
    c.note("everything", all == sent);
    silent.write_all(b"back").expect("answer");
    c.poll(&[stalled], &[1], 5000);
    let back = crate::take_str(|out| (a.fol_rt_tcp_read)(stalled, out)).1;
    c.seen("answer", back);
    for handle in [stalled, quick] {
        c.seen("close", (a.fol_rt_tcp_close)(handle));
    }
}
