//! Network and local sockets, their options, and host names.

use crate::{header, ints, noise, on, raw_bytes, take_str, texts, Api, Case, Text};
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, IntoRawFd};
use std::time::{Duration, Instant};

scenarios! { "posix_sockets":
    stream_transfers stream_settings connection_limits datagram_reads local_sockets
    received_descriptors socket_options host_names
}

extern "C" {
    fn listen(fd: i32, backlog: i32) -> i32;
    fn getsockopt(fd: i32, level: i32, name: i32, value: *mut [i64; 2], len: *mut u32) -> i32;
}

/// The kernel's value of a buffer size or a timeout in milliseconds, which it
/// rounds in its own way.
fn known_option(fd: i32, option: i64) -> i64 {
    let mut value = [0i64; 2];
    let (name, mut len) = [(8, 4), (7, 4), (20, 16), (21, 16)][option as usize - 5];
    if unsafe { getsockopt(fd, 1, name, &mut value, &mut len) } < 0 {
        return -1;
    }
    if len == 4 {
        value[0]
    } else {
        value[0] * 1000 + value[1] / 1000
    }
}

/// The own and the peer's address of a socket as the runtime shows them.
fn addresses(a: &Api, handle: i64) -> [String; 2] {
    [a.fol_rt_tcp_local_addr, a.fol_rt_tcp_peer_addr].map(|call| {
        let text = take_str(|out| call(handle, out)).1.expect("address");
        String::from_utf8(text.0).expect("utf-8 address")
    })
}

fn stream_transfers(c: &Case) {
    let a = &c.api;
    unsafe { crate::signal(13, 0) };
    let reads = |handle| {
        c.seen("read", take_str(|out| (a.fol_rt_tcp_read)(handle, out)).1);
    };
    let tries = |handle| {
        c.seen(
            "try",
            take_str(|out| (a.fol_rt_tcp_try_read)(handle, out)).1,
        );
    };
    let server = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = server.local_addr().expect("address").to_string();
    let stream = on(a.fol_rt_tcp_connect, &address);
    let (mut peer, from) = server.accept().expect("peer");
    let shown = addresses(a, stream);
    c.note("addresses", shown == [from.to_string(), address]);
    tries(stream);
    let bytes = |count| {
        c.seen(
            "bytes",
            raw_bytes(|out| (a.fol_rt_tcp_read_bytes)(stream, count, out)),
        )
    };
    let try_bytes = |count| {
        let got = raw_bytes(|out| (a.fol_rt_tcp_try_read_bytes)(stream, count, out));
        c.seen("try bytes", got);
    };
    try_bytes(5);
    for text in [&b"text"[..], b"bro\xffken\xe2\x82", "caf\u{e9}".as_bytes()] {
        for read in [&reads as &dyn Fn(i64), &tries] {
            peer.write_all(text).expect("send");
            c.poll(&[stream], &[1], 5000);
            read(stream);
        }
    }
    peer.write_all(&noise(100)).expect("send");
    c.poll(&[stream], &[1], 5000);
    for count in [0, -1, 65_537, i64::MIN, i64::MAX, 10, 20] {
        bytes(count);
        try_bytes(count);
    }
    bytes(65_536);
    for length in [0, 1, 1000, 65_536, 65_537] {
        let sent = (a.fol_rt_tcp_write_bytes)(stream, &header(&noise(length)));
        c.seen("write", (length, sent));
        let mut got = vec![0; sent.max(0) as usize];
        peer.read_exact(&mut got).expect("receive");
        c.note("received", Text(got));
    }
    peer.shutdown(std::net::Shutdown::Write).expect("shutdown");
    std::thread::sleep(Duration::from_millis(30));
    reads(stream);
    tries(stream);
    bytes(5);
    try_bytes(5);
    let file = c.open("plain", 0);
    let datagrams = on(a.fol_rt_udp_bind, "127.0.0.1:0");
    for handle in [file, datagrams, 0, -1, 999] {
        reads(handle);
        tries(handle);
        c.seen(
            "bytes",
            raw_bytes(|out| (a.fol_rt_tcp_read_bytes)(handle, 5, out)),
        );
        c.seen("write", (a.fol_rt_tcp_write_bytes)(handle, &header(b"x")));
    }
    (a.fol_rt_tcp_shutdown)(stream, 1);
    c.seen("write", (a.fol_rt_tcp_write_bytes)(stream, &header(b"x")));
    c.seen(
        "write",
        (a.fol_rt_tcp_write_bytes)(stream, &header::<u8>(&[])),
    );
    drop(peer);
    for handle in [stream, file, datagrams] {
        c.seen("close", (a.fol_rt_fd_close)(handle));
    }
}

fn stream_settings(c: &Case) {
    let a = &c.api;
    let server = on(a.fol_rt_tcp_listen, "127.0.0.1:0");
    let [address, _] = addresses(a, server);
    let stream = on(a.fol_rt_tcp_connect, &address);
    let host = (a.fol_rt_tcp_accept)(server);
    let datagrams = on(a.fol_rt_udp_bind, "[::1]:0");
    let file = c.open("plain", 0);
    c.note("shown", addresses(a, host)[0] == address);
    for (handle, option) in [(server, 1), (stream, 1), (datagrams, 1)] {
        c.seen("reuse", (a.fol_rt_sock_get_opt)(handle, option));
    }
    for handle in [stream, server, datagrams, file, 0, 999] {
        for call in [a.fol_rt_tcp_local_addr, a.fol_rt_tcp_peer_addr] {
            let text = take_str(|out| call(handle, out)).1.expect("address");
            let text = String::from_utf8(text.0).expect("address");
            let host = text.rsplit_once(':').map(|(host, _)| host.to_string());
            c.seen("address", host);
        }
        for on in [1, 0, 9] {
            c.seen("no delay", (a.fol_rt_tcp_set_nodelay)(handle, on));
            c.seen("option", (a.fol_rt_sock_get_opt)(handle, 4));
        }
        for ms in [1500, 1, 0, -5, i64::MIN, 86_400_000, i64::MAX] {
            c.seen("timeout", (a.fol_rt_tcp_set_timeout)(handle, ms));
            c.seen("option", (a.fol_rt_sock_get_opt)(handle, 7));
            c.seen("option", (a.fol_rt_sock_get_opt)(handle, 8));
        }
    }
    (a.fol_rt_tcp_set_timeout)(stream, 60);
    let start = Instant::now();
    c.seen("late", take_str(|out| (a.fol_rt_tcp_read)(stream, out)).1);
    c.note("waited", start.elapsed() >= Duration::from_millis(50));
    for how in [0, 1, 2, -1, 9] {
        for handle in [stream, server, 999] {
            c.seen("shutdown", (a.fol_rt_tcp_shutdown)(handle, how));
        }
    }
    c.seen("ended", take_str(|out| (a.fol_rt_tcp_read)(host, out)).1);
    (a.fol_rt_tcp_close)(host);
    c.seen("shutdown", (a.fol_rt_tcp_shutdown)(stream, 2));
    for handle in [stream, server, datagrams, file] {
        c.seen("close", (a.fol_rt_fd_close)(handle));
    }
}

fn connection_limits(c: &Case) {
    let a = &c.api;
    let connect = |address: &str, ms| {
        (a.fol_rt_tcp_connect_timeout)(address.as_ptr(), address.len() as u64, ms)
    };
    let server = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = server.local_addr().expect("address").to_string();
    for ms in [5000, i64::MAX, 1 << 40] {
        let stream = connect(&address, ms);
        c.seen("connect", stream);
        let (mut peer, _) = server.accept().expect("peer");
        let flags = unsafe {
            (
                crate::fcntl(c.raw(stream), 1),
                crate::fcntl(c.raw(stream), 3),
            )
        };
        c.note("flags", flags);
        peer.write_all(b"hello").expect("send");
        c.seen("read", take_str(|out| (a.fol_rt_tcp_read)(stream, out)).1);
        c.seen("close", (a.fol_rt_tcp_close)(stream));
    }
    for (address, ms) in [
        (&address[..], 0),
        (&address, -1),
        ("127.0.0.1:1", 5000),
        ("[::1]:1", 5000),
        ("localhost:1", 5000),
        ("127.0.0.1", 5000),
        ("", 5000),
        ("127.0.0.1:1 ", 5000),
        ("127.0.0.1:+1", 5000),
        ("a\0:1", 5000),
        ("255.255.255.255:1", 5000),
    ] {
        c.seen("refused", connect(address, ms));
    }
    // A full queue of waiting peers leaves the next attempt unanswered.
    let full = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let place = full.local_addr().expect("address").to_string();
    let fd = full.into_raw_fd();
    assert_eq!(unsafe { listen(fd, 0) }, 0);
    let first = std::net::TcpStream::connect(&place).expect("first peer");
    let start = Instant::now();
    let late: Vec<i64> = (0..3).map(|_| connect(&place, 120)).collect();
    c.seen(
        "timed out",
        (late.last(), start.elapsed() >= Duration::from_millis(120)),
    );
    for handle in late {
        (a.fol_rt_tcp_close)(handle);
    }
    drop(first);
    drop(unsafe { std::net::TcpListener::from_raw_fd(fd) });
}

fn datagram_reads(c: &Case) {
    let a = &c.api;
    for local in ["127.0.0.1:0", "[::1]:0", "[::]:0"] {
        let socket = on(a.fol_rt_udp_bind, local);
        let port = addresses(a, socket)[0]
            .rsplit(':')
            .next()
            .expect("port")
            .to_string();
        let target = if local.starts_with('1') {
            "127.0.0.1"
        } else {
            "[::1]"
        };
        for source in ["127.0.0.1:0", "[::1]:0"] {
            let sender = std::net::UdpSocket::bind(source).expect("sender");
            let own = sender.local_addr().expect("address").port().to_string();
            let target = match (local, source) {
                ("[::]:0", "127.0.0.1:0") => "127.0.0.1",
                _ => target,
            };
            if sender.send_to(b"ping", format!("{target}:{port}")).is_err() {
                continue;
            }
            let got = texts(|out| (a.fol_rt_udp_recv_from)(socket, out));
            let shown = String::from_utf8_lossy(&got[1].as_ref().expect("sender").0)
                .replace(&format!(":{own}"), ":PORT");
            c.seen("from", (got[0].clone(), shown));
            let send = |bytes: &[u8]| sender.send_to(bytes, format!("{target}:{port}")).is_ok();
            for (length, limit) in [(0, 5), (5, 5), (6, 5), (60_000, 65_536), (1000, 1)] {
                c.note("sent", send(&noise(length)));
                let got = raw_bytes(|out| (a.fol_rt_udp_recv_bytes)(socket, limit, out));
                c.seen("bytes", got);
            }
            for text in [&b""[..], b"bro\xffken", &noise(65_000)] {
                c.note("sent", send(text));
                let got = texts(|out| (a.fol_rt_udp_recv_from)(socket, out));
                c.seen("text", got[0].clone());
            }
        }
        for limit in [0, -1, 65_537, i64::MAX] {
            let got = raw_bytes(|out| (a.fol_rt_udp_recv_bytes)(socket, limit, out));
            c.seen("limit", got);
        }
        (a.fol_rt_sock_set_opt)(socket, 7, 30);
        c.seen("late", texts(|out| (a.fol_rt_udp_recv_from)(socket, out)));
        c.seen(
            "late",
            raw_bytes(|out| (a.fol_rt_udp_recv_bytes)(socket, 9, out)),
        );
        c.seen("close", (a.fol_rt_tcp_close)(socket));
    }
    let file = c.open("plain", 0);
    for handle in [file, 0, 999] {
        c.seen("bad", texts(|out| (a.fol_rt_udp_recv_from)(handle, out)));
        c.seen(
            "bad",
            raw_bytes(|out| (a.fol_rt_udp_recv_bytes)(handle, 9, out)),
        );
    }
    (a.fol_rt_file_close)(file);
}

fn local_sockets(c: &Case) {
    let a = &c.api;
    unsafe { crate::signal(13, 0) };
    std::env::set_current_dir(&c.root).expect("enter root");
    let bind = |path: &[u8], kind, backlog| {
        (a.fol_rt_unix_listen)(path.as_ptr(), path.len() as u64, kind, backlog)
    };
    let connect =
        |path: &[u8], kind| (a.fol_rt_unix_connect)(path.as_ptr(), path.len() as u64, kind);
    let process = std::process::id();
    let mut names: Vec<Vec<u8>> = [
        format!("sock{process}"),
        format!("@fol-test-{process}"),
        format!("\0fol-test-raw-{process}"),
    ]
    .map(String::into_bytes)
    .into();
    for (start, lengths) in [("@", [107, 108]), ("\0", [107, 108]), ("", [107, 108])] {
        for length in lengths {
            let mut name = format!("{start}{process}-").into_bytes();
            name.resize(length + usize::from(start == "@"), b'n');
            names.push(name);
        }
    }
    for (index, name) in names.iter().enumerate() {
        for kind in [1, 5, 2] {
            let _ = std::fs::remove_file(c.root.join(format!("sock{process}")));
            let _ = std::fs::remove_file(crate::Path::new(std::ffi::OsStr::new(
                &*String::from_utf8_lossy(name).replace('\0', "_"),
            )));
            let server = bind(name, kind, 4);
            c.seen("listen", (index, kind, server));
            if server < 0 {
                continue;
            }
            c.note("close on exec", unsafe { crate::fcntl(c.raw(server), 1) });
            c.seen("taken", bind(name, kind, 4));
            let client = connect(name, kind);
            c.seen("connect", client);
            c.seen("other kind", connect(name, if kind == 1 { 2 } else { 1 }));
            c.seen("send", (a.fol_rt_fd_write)(client, &header(b"hello")));
            let host = if kind == 2 {
                server
            } else {
                let host = (a.fol_rt_unix_accept)(server);
                c.seen("accept", host);
                host
            };
            c.seen(
                "receive",
                raw_bytes(|out| (a.fol_rt_fd_read)(host, 100, out)),
            );
            let shown = ints(|out| (a.fol_rt_unix_peer_cred)(host, out));
            let me = ints(|out| (a.fol_rt_process_ids)(out));
            let own = [i64::from(process), me[1], me[3]];
            c.seen("peer", if shown == own { vec![1] } else { shown });
            for handle in [client, host, server] {
                c.seen("close", (a.fol_rt_fd_close)(handle));
            }
        }
    }
    for name in [
        &b""[..],
        b"@",
        b"a\0b",
        b"@a\0b",
        b"plain",
        b"missing/x",
        b"missing",
        b"bad\xff",
    ] {
        c.seen("bad connect", connect(name, 1));
        let server = bind(name, 1, 4);
        c.seen("bad listen", server);
        (a.fol_rt_fd_close)(server);
    }
    for kind in [0, 3, 4, 6, -1, 1 << 32 | 1] {
        c.seen("kind", (connect(b"", kind), bind(b"", kind, 1)));
        c.seen("kind", ints(|out| (a.fol_rt_unix_socketpair)(kind, out)));
    }
    for (index, backlog) in [0, -1, i64::MIN, i64::MAX, 1].into_iter().enumerate() {
        let name = format!("backlog{index}");
        let server = bind(name.as_bytes(), 1, backlog);
        c.seen("backlog", server);
        let waiting: Vec<i64> = (0..2).map(|_| connect(name.as_bytes(), 1)).collect();
        c.seen("waiting", &waiting);
        for handle in waiting.into_iter().chain([server]) {
            (a.fol_rt_fd_close)(handle);
        }
    }
    for kind in [1, 2, 5] {
        let pair = ints(|out| (a.fol_rt_unix_socketpair)(kind, out));
        c.seen("pair", &pair);
        c.note("close on exec", unsafe { crate::fcntl(c.raw(pair[0]), 1) });
        c.seen("send", (a.fol_rt_fd_write)(pair[0], &header(b"across")));
        c.seen(
            "receive",
            raw_bytes(|out| (a.fol_rt_fd_read)(pair[1], 3, out)),
        );
        (a.fol_rt_fd_set_nonblock)(pair[1], 1);
        c.seen(
            "receive",
            raw_bytes(|out| (a.fol_rt_fd_read)(pair[1], 9, out)),
        );
        c.seen("accept", (a.fol_rt_unix_accept)(pair[0]));
        for handle in pair {
            c.seen("close", (a.fol_rt_fd_close)(handle));
        }
    }
    let file = c.open("plain", 0);
    for handle in [file, 999] {
        c.seen("peer", ints(|out| (a.fol_rt_unix_peer_cred)(handle, out)));
        c.seen("accept", (a.fol_rt_unix_accept)(handle));
    }
    (a.fol_rt_file_close)(file);
}

fn received_descriptors(c: &Case) {
    let a = &c.api;
    let pair = ints(|out| (a.fol_rt_unix_socketpair)(1, out));
    let packets = ints(|out| (a.fol_rt_unix_socketpair)(5, out));
    let files: Vec<i64> = (0..6).map(|_| c.open("plain", 0)).collect();
    let send = |handle, bytes: &[u8], fds: &[i64]| {
        c.seen(
            "send",
            (a.fol_rt_unix_send_fds)(handle, &header(bytes), &header(fds)),
        );
    };
    let receive = |handle, most, fds| {
        let got = ints(|out| (a.fol_rt_unix_recv_fds)(handle, most, fds, out));
        let count = got.first().map_or(0, |count| *count as usize);
        let handles = got.get(count + 2..).unwrap_or_default().to_vec();
        let shown: Vec<_> = handles
            .iter()
            .map(|handle| {
                let fd = c.raw(*handle);
                let text = raw_bytes(|out| (a.fol_rt_file_pread)(*handle, 0, 5, out));
                (text, unsafe { crate::fcntl(fd, 1) })
            })
            .collect();
        for handle in &handles {
            (a.fol_rt_fd_close)(*handle);
        }
        c.seen("received", (got, shown));
    };
    send(pair[0], b"plain bytes", &[]);
    receive(pair[1], 5, 0);
    receive(pair[1], 100, 4);
    send(pair[0], b"one", &files[..1]);
    receive(pair[1], 100, 4);
    send(pair[0], b"many", &files);
    receive(pair[1], 100, 6);
    send(pair[0], b"cut off", &files);
    receive(pair[1], 100, 3);
    send(pair[0], b"unwanted", &files[..2]);
    receive(pair[1], 100, 0);
    send(pair[0], &noise(100_000), &files[..3]);
    // The kernel divides a long message into parts of its own choice.
    let (mut bytes, mut handles) = (Vec::new(), 0);
    while bytes.len() < 100_000 {
        let got = ints(|out| (a.fol_rt_unix_recv_fds)(pair[1], 1 << 24, 253, out));
        let count = got.first().map_or(0, |count| *count as usize);
        if count == 0 {
            break;
        }
        bytes.extend(got[1..=count].iter().map(|byte| *byte as u8));
        handles += got[count + 1];
        for handle in &got[count + 2..] {
            (a.fol_rt_fd_close)(*handle);
        }
    }
    c.note("long message", (bytes == noise(100_000), handles));
    send(packets[0], b"\x00\xff packet", &files[..2]);
    receive(packets[1], 4, 253);
    c.seen("options", (a.fol_rt_sock_set_opt)(pair[1], 9, 1));
    send(pair[0], b"with sender", &files[..2]);
    receive(pair[1], 100, 253);
    for (most, fds) in [
        (-1, 0),
        ((1 << 24) + 1, 0),
        (i64::MIN, 0),
        (10, -1),
        (10, 254),
        (10, i64::MAX),
    ] {
        receive(pair[1], most, fds);
        receive(999, most, fds);
    }
    receive(files[0], 10, 1);
    (a.fol_rt_fd_close)(pair[0]);
    receive(pair[1], 10, 1);
    for handle in files.into_iter().chain([pair[1], packets[0], packets[1]]) {
        (a.fol_rt_fd_close)(handle);
    }
}

fn socket_options(c: &Case) {
    let a = &c.api;
    let pair = ints(|out| (a.fol_rt_unix_socketpair)(1, out));
    let four = on(a.fol_rt_tcp_listen, "127.0.0.1:0");
    let six = on(a.fol_rt_udp_bind, "[::1]:0");
    let file = c.open("plain", 0);
    for handle in [four, six, pair[0], file, 999, -1] {
        for option in [
            1,
            2,
            3,
            4,
            5,
            6,
            7,
            8,
            9,
            10,
            11,
            0,
            12,
            -1,
            i64::MIN,
            1 << 32 | 1,
        ] {
            let get = || {
                let value = (a.fol_rt_sock_get_opt)(handle, option);
                if (5..=8).contains(&option) {
                    c.same("get", value, known_option(c.raw(handle), option));
                } else {
                    c.seen("get", (option, value));
                }
            };
            get();
            for value in [
                1,
                0,
                5000,
                1234,
                2_147_483_647,
                1 << 31,
                -1,
                i64::MIN,
                i64::MAX,
            ] {
                let set = (a.fol_rt_sock_set_opt)(handle, option, value);
                c.seen("set", (option, value, set));
                get();
            }
        }
    }
    for handle in [four, six, pair[0], pair[1], file] {
        (a.fol_rt_fd_close)(handle);
    }
}

/// The addresses the standard library finds for a name, or its error.
fn known_addresses(name: &str) -> Result<Vec<Option<Text>>, String> {
    use std::net::{IpAddr, ToSocketAddrs};
    if let Ok(address) = name.parse::<IpAddr>() {
        return Ok(vec![Some(Text(address.to_string().into_bytes()))]);
    }
    let bracketed = name.starts_with('[') && name.ends_with(']');
    let query = if name.contains(':') && !bracketed {
        format!("[{name}]:0")
    } else {
        format!("{name}:0")
    };
    let found = query.to_socket_addrs().map_err(|error| error.to_string())?;
    Ok(found
        .map(|address| Some(Text(address.ip().to_string().into_bytes())))
        .collect())
}

fn host_names(c: &Case) {
    let a = &c.api;
    let resolve = |name: &str| {
        let found = texts(|out| (a.fol_rt_dns_resolve)(name.as_ptr(), name.len() as u64, out));
        let error = take_str(|out| (a.fol_rt_os_error)(out)).1;
        match known_addresses(name) {
            Ok(known) => found == known && error == Some(Text(Vec::new())),
            Err(known) => found.is_empty() && error == Some(Text(known.into_bytes())),
        }
    };
    for name in [
        "127.0.0.1",
        "127.1",
        "0x7f.1",
        "0177.0.0.1",
        "127.0.0.01",
        "2130706433",
        "::1",
        "[::1]",
        "::1%1",
        "[::1%1]",
        "::",
        "1::",
        "::ffff:1.2.3.4",
        "::ffff:0:0",
        "::1.2.3.4",
        "1:0:0:2:0:0:0:3",
        "1:0:0:0:2:0:0:3",
        "0:0:1:0:0:1:0:0",
        "1:0:2:3:4:5:6:7",
        "fe80::ABCD:0ef",
        "1:2:3:4:5:6:7:8",
        "0:2:3:4:5:6:7:0",
        "64:ff9b::1.2.3.4",
        "a\0b",
    ] {
        let found = texts(|out| (a.fol_rt_dns_resolve)(name.as_ptr(), name.len() as u64, out));
        c.seen("resolve", (name, found, resolve(name)));
    }
    let mut names: Vec<String> = [
        "localhost",
        "LOCALHOST",
        "[::1",
        "::1]",
        "",
        "[]",
        "a:b",
        "1.2.3.4.5",
        "256.1.1.1",
        "bad host name",
        "-",
        ".",
        "a..b",
    ]
    .map(String::from)
    .into();
    names.push("n".repeat(300));
    // Names this host knows without asking a server
    let hosts = std::fs::read_to_string("/etc/hosts").unwrap_or_default();
    for line in hosts.lines().filter(|line| !line.starts_with('#')) {
        names.extend(line.split_whitespace().skip(1).take(4).map(String::from));
    }
    names.retain(|name| !resolve(name));
    c.note("resolved otherwise", names);
    // The socket routines take the same names.
    let server = on(a.fol_rt_tcp_listen, "localhost:0");
    c.seen("listen", server);
    let [address, _] = addresses(a, server);
    let (host, port) = address.rsplit_once(':').expect("port");
    let known = std::net::TcpListener::bind("localhost:0").expect("listener");
    let known = known.local_addr().expect("address").to_string();
    c.note("host", known.starts_with(host));
    for name in [
        "localhost",
        "127.1",
        "127.0.0.1",
        "[::1]",
        "[::ffff:127.0.0.1]",
    ] {
        let known = std::net::TcpStream::connect(format!("{name}:{port}"));
        let stream = on(a.fol_rt_tcp_connect, format!("{name}:{port}"));
        let agrees = known.map_or_else(|error| c.failed_like(&error), |_| stream > 0);
        c.note("connect", (name, agrees));
        (a.fol_rt_tcp_close)(stream);
        let socket = on(a.fol_rt_udp_bind, format!("{name}:0"));
        c.note("bind", (name, socket > 0));
        (a.fol_rt_tcp_close)(socket);
    }
    c.seen("close", (a.fol_rt_tcp_close)(server));
}
