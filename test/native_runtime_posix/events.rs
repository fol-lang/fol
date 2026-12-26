//! Event queues, counters, timers, signals and waiting for input.

use crate::{header, ints, on, Case};
use std::os::fd::{AsRawFd, IntoRawFd};
use std::time::{Duration, Instant};

scenarios! { "posix_events": event_queues counters blocked_signals file_waits socket_waits interrupted_waits }

extern "C" {
    fn getpid() -> i32;
    fn pthread_sigmask(how: i32, set: *const [u64; 16], old: *mut [u64; 16]) -> i32;
}

/// Blocks SIGCHLD in the calling thread and those it starts.
pub fn hold_child_signal() -> std::io::Result<()> {
    let mut set = [0u64; 16];
    set[0] = 1 << 16;
    unsafe { pthread_sigmask(0, &set, std::ptr::null_mut()) };
    Ok(())
}

fn event_queues(c: &Case) {
    let a = &c.api;
    let queue = (a.fol_rt_epoll_open)();
    c.seen("open", queue);
    c.note("close on exec", unsafe { crate::fcntl(c.raw(queue), 1) });
    let wait = |queue, most, timeout| {
        let start = Instant::now();
        let ready = ints(|out| (a.fol_rt_epoll_wait)(queue, most, timeout, out));
        c.seen("wait", (most, timeout, ready));
        start.elapsed()
    };
    let [reader, writer] = c.pipe();
    let pipes: Vec<_> = (0..40).map(|_| c.pipe()).collect();
    wait(queue, 10, 0);
    let control = |queue, op, handle, events| {
        c.seen(
            "control",
            (op, (a.fol_rt_epoll_ctl)(queue, op, handle, events)),
        );
    };
    control(queue, 1, reader, 1);
    control(queue, 1, reader, 1);
    control(queue, 3, writer, 4);
    control(queue, 1, writer, 4);
    wait(queue, 10, 1000);
    crate::send_all(c.raw(writer), b"x");
    wait(queue, 10, -1);
    wait(queue, 1, 1000);
    control(queue, 2, writer, 0);
    control(queue, 2, writer, 0);
    wait(queue, 10, 0);
    control(queue, 3, reader, 1 << 31 | 5);
    wait(queue, 10, 0);
    wait(queue, 10, 0);
    control(queue, 3, reader, 1 << 40 | 1);
    wait(queue, 10, 0);
    let file = c.open("plain", 0);
    for (queue, op, handle) in [
        (queue, 0, reader),
        (queue, 4, reader),
        (queue, 1 << 32 | 1, reader),
        (queue, -1, reader),
        (queue, 1, 999),
        (999, 1, reader),
        (reader, 1, writer),
        (queue, 1, queue),
        (queue, 1, file),
    ] {
        control(queue, op, handle, 1);
    }
    for most in [0, -1, 4097, 4096, i64::MIN, i64::MAX] {
        wait(queue, most, 0);
        wait(999, most, 0);
    }
    wait(reader, 1, 0);
    for [reader, writer] in &pipes {
        control(queue, 1, *reader, 1);
        crate::send_all(c.raw(*writer), b"y");
    }
    let ready = ints(|out| (a.fol_rt_epoll_wait)(queue, 100, 1000, out));
    let mut events: Vec<_> = ready.chunks(2).map(|pair| (pair[0], pair[1])).collect();
    events.sort_unstable();
    c.seen("many", events);
    for end in pipes.into_iter().flatten().chain([reader, writer, file]) {
        (a.fol_rt_file_close)(end);
    }
    c.note("waited", wait(queue, 5, 120) >= Duration::from_millis(119));
    c.seen("close", (a.fol_rt_fd_close)(queue));
    wait(queue, 1, 0);
}

fn counters(c: &Case) {
    let a = &c.api;
    for initial in [-1, 1 << 32, 0, 7, u32::MAX.into()] {
        let handle = (a.fol_rt_eventfd_open)(initial);
        c.seen("open", (initial, handle));
        let fd = c.raw(handle);
        if fd > 0 {
            c.note("flags", unsafe {
                (crate::fcntl(fd, 1), crate::fcntl(fd, 3))
            });
        }
        for _ in 0..2 {
            c.seen("read", (a.fol_rt_eventfd_read)(handle));
        }
        for delta in [3, 4, 0, -1, i64::MIN, i64::MAX, i64::MAX, 1, 1] {
            c.seen("signal", (delta, (a.fol_rt_eventfd_signal)(handle, delta)));
        }
        c.seen("read", (a.fol_rt_eventfd_read)(handle));
        c.seen("close", (a.fol_rt_fd_close)(handle));
    }
    let [reader, writer] = c.pipe();
    crate::send_all(c.raw(writer), b"four");
    c.seen("short", (a.fol_rt_eventfd_read)(reader));
    crate::send_all(c.raw(writer), b"four");
    c.seen("short", (a.fol_rt_timerfd_read)(reader));
    c.seen("piped", (a.fol_rt_eventfd_signal)(writer, 258));
    c.seen("piped", (a.fol_rt_eventfd_read)(reader));
    for handle in [999, writer] {
        c.seen("bad", (a.fol_rt_eventfd_read)(handle));
        c.seen("bad", (a.fol_rt_timerfd_read)(handle));
        c.seen("bad", (a.fol_rt_timerfd_arm)(handle, 1, 0));
    }
    c.seen("bad", (a.fol_rt_eventfd_signal)(999, 0));

    let timer = (a.fol_rt_timerfd_open)(1);
    c.seen("idle", (a.fol_rt_timerfd_read)(timer));
    for (initial, interval) in [(-1, 0), (0, -1), (i64::MIN, 5), (i64::MAX, i64::MAX)] {
        c.seen("arm", (a.fol_rt_timerfd_arm)(timer, initial, interval));
    }
    let start = Instant::now();
    c.seen("arm", (a.fol_rt_timerfd_arm)(timer, 60, 0));
    c.seen("early", (a.fol_rt_timerfd_read)(timer));
    c.seen("fires", c.poll(&[timer], &[1], 2000));
    c.note("waited", start.elapsed() >= Duration::from_millis(60));
    c.seen("once", (a.fol_rt_timerfd_read)(timer));
    c.seen("once", (a.fol_rt_timerfd_read)(timer));
    c.seen("arm", (a.fol_rt_timerfd_arm)(timer, 1, 1500));
    c.seen("fires", c.poll(&[timer], &[1], 2000));
    let mut state = [0i64; 4];
    unsafe { timerfd_gettime(c.raw(timer), &mut state) };
    c.note("interval", &state[..2]);
    c.seen("stop", (a.fol_rt_timerfd_arm)(timer, 0, 1));
    c.seen("stopped", c.poll(&[timer], &[1], 30));
    for handle in [timer, reader, writer] {
        (a.fol_rt_fd_close)(handle);
    }
}

extern "C" {
    fn timerfd_gettime(fd: i32, state: *mut [i64; 4]) -> i32;
}

fn blocked_signals(c: &Case) {
    let a = &c.api;
    let mask = || {
        let mut old = [0u64; 16];
        unsafe { pthread_sigmask(0, std::ptr::null(), &mut old) };
        old[0]
    };
    let read = |handle| ints(|out| (a.fol_rt_signalfd_read)(handle, out));
    c.note("mask", mask());
    for signals in [
        &[][..],
        &[0],
        &[-1],
        &[1i64 << 32 | 10],
        &[1025],
        &[10, 0],
        &[10, 1024, 65],
        &[32, 33, 34, 64],
        &[9, 19],
    ] {
        let handle = (a.fol_rt_signalfd_open)(&header::<i64>(signals));
        c.seen("open", (signals, handle));
        c.note("mask", mask());
        c.seen("none", read(handle));
        c.seen("close", (a.fol_rt_fd_close)(handle));
    }
    let handle = (a.fol_rt_signalfd_open)(&header(&[10i64, 12, 17]));
    let fd = c.raw(handle);
    c.note("flags", unsafe {
        (crate::fcntl(fd, 1), crate::fcntl(fd, 3))
    });
    for number in [12, 10, 10] {
        unsafe { crate::raise(number) };
    }
    let me = i64::from(unsafe { getpid() });
    for _ in 0..3 {
        let got = read(handle);
        c.seen(
            "signal",
            (
                got.first().copied(),
                got.get(1) == Some(&me),
                got.get(3).copied(),
            ),
        );
    }
    let child = c.spawn("sh", &[b"-c", b"exit 5"]);
    let number = (a.fol_rt_child_pid)(child);
    c.seen("child ended", c.poll(&[handle], &[1], 5000));
    let got = read(handle);
    c.seen(
        "child",
        (
            got.first().copied(),
            got.get(1) == Some(&number),
            got.get(3).copied(),
        ),
    );
    c.seen("wait", (a.fol_rt_child_wait)(child));
    let [reader, writer] = c.pipe();
    crate::send_all(c.raw(writer), b"short");
    c.seen("short", read(reader));
    c.seen("bad", read(writer));
    c.seen("bad", read(999));
    for handle in [handle, reader, writer] {
        (a.fol_rt_fd_close)(handle);
    }
}

fn file_waits(c: &Case) {
    let a = &c.api;
    let wait = |handles: &[i64], timeout| {
        let start = Instant::now();
        let ready = ints(|out| (a.fol_rt_file_poll_read)(&header(handles), timeout, out));
        c.seen("wait", (timeout, ready));
        start.elapsed()
    };
    let [reader, writer] = c.pipe();
    let [other, sender] = c.pipe();
    let file = c.open("plain", 0);
    c.note(
        "waited",
        wait(&[reader, other], 90) >= Duration::from_millis(90),
    );
    wait(&[reader], 0);
    wait(&[], 30);
    crate::send_all(c.raw(writer), b"x");
    wait(&[reader, other], 1000);
    wait(&[other, reader, reader, file], 1000);
    wait(&[writer], 0);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(70));
            crate::send_all(c_raw(a, sender), b"y");
        });
        wait(&[other], 5000);
    });
    (a.fol_rt_file_close)(writer);
    crate::drain(c.raw(reader));
    wait(&[reader], 0);
    let queue = (a.fol_rt_epoll_open)();
    for handles in [
        &[999][..],
        &[reader, 999],
        &[queue],
        &[0],
        &[reader, queue],
        &[-1],
    ] {
        wait(handles, 0);
    }
    for timeout in [-1, i64::MIN, 1 << 31, i64::MAX] {
        wait(&[reader], timeout);
        wait(&[999], timeout);
    }
    // A handle closed during the wait ends it.
    crate::drain_ready(c.raw(other));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(60));
            (a.fol_rt_file_close)(other)
        });
        c.note(
            "closed soon",
            wait(&[other], 20_000) < Duration::from_secs(10),
        );
    });
    for handle in [reader, sender, file, queue] {
        (a.fol_rt_fd_close)(handle);
    }
}

fn c_raw(api: &crate::Api, handle: i64) -> i32 {
    (api.fol_rt_fd_raw)(handle) as i32
}

fn socket_waits(c: &Case) {
    let a = &c.api;
    let wait = |handles: &[i64], timeout| {
        let start = Instant::now();
        let ready = ints(|out| (a.fol_rt_poll_read)(&header(handles), timeout, out));
        c.seen("wait", (timeout, ready));
        start.elapsed()
    };
    let server = on(a.fol_rt_tcp_listen, "127.0.0.1:0");
    let datagrams = on(a.fol_rt_udp_bind, "127.0.0.1:0");
    let address = crate::take_str(|out| (a.fol_rt_tcp_local_addr)(server, out)).1;
    let address = String::from_utf8(address.expect("address").0).expect("address");
    let mut guest = std::net::TcpListener::bind("127.0.0.1:0").ok();
    let file = c.open("plain", 0);
    c.note(
        "waited",
        wait(&[server, datagrams], 90) >= Duration::from_millis(90),
    );
    wait(&[], -1);
    wait(&[file, 999, 0, -1], -1);
    let client = std::net::TcpStream::connect(&address).expect("connect");
    wait(&[datagrams, server], 5000);
    wait(&[server, file, server], -1);
    let host = (a.fol_rt_tcp_accept)(server);
    wait(&[host, server], 0);
    std::io::Write::write_all(&mut &client, b"hello").expect("write");
    wait(&[server, datagrams, host], 5000);
    crate::drain_ready(c.raw(host));
    drop(client);
    wait(&[host], 5000);
    guest.take();
    for timeout in [i64::MIN, i64::MAX, 1 << 40] {
        wait(&[host], timeout);
    }
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(60));
            (a.fol_rt_tcp_close)(datagrams)
        });
        c.note(
            "closed soon",
            wait(&[datagrams], -1) < Duration::from_secs(10),
        );
    });
    for handle in [server, host, file] {
        (a.fol_rt_fd_close)(handle);
    }
}

fn interrupted_waits(c: &Case) {
    extern "C" fn ignore(_: i32) {}
    let a = &c.api;
    unsafe {
        crate::signal(10, ignore as *const () as usize);
        crate::siginterrupt(10, 1);
    }
    let me = unsafe { crate::pthread_self() };
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                unsafe { crate::pthread_kill(me, 10) };
                std::thread::sleep(Duration::from_micros(400));
            }
        });
        let [reader, writer] = c.pipe();
        let start = Instant::now();
        let queue = (a.fol_rt_epoll_open)();
        (a.fol_rt_epoll_ctl)(queue, 1, reader, 1);
        c.seen(
            "queue",
            ints(|out| (a.fol_rt_epoll_wait)(queue, 4, 80, out)),
        );
        c.seen(
            "files",
            ints(|out| (a.fol_rt_file_poll_read)(&header(&[reader]), 80, out)),
        );
        let server = on(a.fol_rt_tcp_listen, "127.0.0.1:0");
        c.seen(
            "sockets",
            ints(|out| (a.fol_rt_poll_read)(&header(&[server]), 80, out)),
        );
        c.note("waited", start.elapsed() >= Duration::from_millis(240));
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            (a.fol_rt_sleep_ms)(1);
        });
        let child = c.spawn("sleep", &[b"0.1"]);
        c.seen("child", (a.fol_rt_child_wait)(child));
        let peer = {
            let (left, right) = std::os::unix::net::UnixStream::pair().expect("pair");
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                std::io::Write::write_all(&mut &left, b"late").expect("write");
            });
            c.adopt(right.into_raw_fd())
        };
        let got = ints(|out| (a.fol_rt_unix_recv_fds)(peer, 10, 1, out));
        c.seen("received", got);
        let (keys, mut typist) = std::io::pipe().expect("pipe");
        assert_eq!(unsafe { crate::dup2(keys.as_raw_fd(), 0) }, 0);
        scope.spawn(move || {
            for part in ["first ", "line\nsecond ", "line\nrest"] {
                std::thread::sleep(Duration::from_millis(30));
                std::io::Write::write_all(&mut typist, part.as_bytes()).expect("type");
            }
        });
        c.seen("line", crate::take_str(|out| (a.fol_rt_read_line)(out)).1);
        c.seen("line", crate::take_str(|out| (a.fol_rt_read_line)(out)).1);
        c.seen("rest", crate::take_str(|out| (a.fol_rt_read_all)(out)).1);
        for handle in [reader, writer, queue, server, peer] {
            (a.fol_rt_fd_close)(handle);
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}
