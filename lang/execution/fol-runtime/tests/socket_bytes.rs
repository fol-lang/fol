use fol_runtime::std::{
    os_error_kind, poll_read, tcp_accept, tcp_close, tcp_connect, tcp_connect_timeout, tcp_listen,
    tcp_local_addr, tcp_read_bytes, tcp_set_timeout, tcp_shutdown, tcp_try_read_bytes,
    tcp_try_write_bytes, tcp_write_bytes, udp_bind, udp_recv_bytes, udp_send_bytes, FolStr, FolVec,
};

fn bytes(values: &[i64]) -> FolVec<i64> {
    FolVec::from_items(values.to_vec())
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn indefinite_poll_ignores_retired_fd_activity_and_wakes_when_empty() {
    use std::{
        fs,
        io::Write,
        net::TcpStream,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };
    unsafe extern "C" {
        fn gettid() -> i32;
    }
    for mixed in [false, true] {
        let listener = tcp_listen(FolStr::new("127.0.0.1:0"));
        let address = tcp_local_addr(listener);
        let mut retired_peer = TcpStream::connect(address.as_str()).unwrap();
        let retired = tcp_accept(listener);
        let live = if mixed {
            let peer = TcpStream::connect(address.as_str()).unwrap();
            let handle = tcp_accept(listener);
            assert!(handle > retired);
            let began = Instant::now();
            assert!(poll_read(bytes(&[handle]), 80).as_slice().is_empty());
            assert!((Duration::from_millis(70)..Duration::from_secs(2)).contains(&began.elapsed()));
            Some((peer, handle))
        } else {
            None
        };
        let watched = live
            .as_ref()
            .map_or_else(|| vec![retired], |(_, handle)| vec![retired, *handle]);
        let (ready_tx, ready_rx) = mpsc::sync_channel(0);
        let (result_tx, result_rx) = mpsc::sync_channel(0);
        let worker = thread::spawn(move || {
            ready_tx.send(unsafe { gettid() }).unwrap();
            result_tx
                .send(
                    poll_read(FolVec::from_items(watched), -1)
                        .as_slice()
                        .to_vec(),
                )
                .unwrap();
        });
        let tid = ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let syscall = format!("/proc/self/task/{tid}/syscall");
        let entered = Instant::now();
        let poll_syscalls: &[&str] = if cfg!(target_arch = "x86_64") {
            &["7", "271"]
        } else {
            &["73"]
        };
        loop {
            if fs::read_to_string(&syscall)
                .unwrap()
                .split_whitespace()
                .next()
                .is_some_and(|nr| poll_syscalls.contains(&nr))
            {
                break;
            }
            assert!(entered.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(tcp_close(retired), 0);
        let observation = if let Some((mut live_peer, handle)) = live {
            let _ = retired_peer.write_all(&[0x5a]);
            let early = result_rx.recv_timeout(Duration::from_millis(150));
            let correct = if early == Err(mpsc::RecvTimeoutError::Timeout) {
                live_peer.write_all(&[0x71]).unwrap();
                let ready = result_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let received = tcp_read_bytes(handle, 1);
                ready == [handle] && received.as_slice() == [0x71]
            } else {
                false
            };
            assert_eq!(tcp_close(handle), 0);
            correct
        } else {
            let ready = result_rx.recv_timeout(Duration::from_millis(150));
            if ready == Err(mpsc::RecvTimeoutError::Timeout) {
                retired_peer.write_all(&[0x5a]).unwrap();
                let _ = result_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            }
            ready == Ok(Vec::new())
        };
        worker.join().unwrap();
        assert_eq!(tcp_close(listener), 0);
        assert!(observation, "retired poll behavior differed; mixed={mixed}");
    }
}

#[test]
fn tcp_connect_timeout_validates_numeric_endpoint_and_positive_budget() {
    let listener = tcp_listen(FolStr::new("127.0.0.1:0"));
    let address = tcp_local_addr(listener);
    assert!(listener > 0);
    for (endpoint, millis) in [
        ("localhost:9", 100),
        (address.as_str(), 0),
        (address.as_str(), -1),
    ] {
        assert_eq!(tcp_connect_timeout(FolStr::new(endpoint), millis), -1);
        assert_eq!(os_error_kind(), 13);
    }
    let peer = tcp_connect_timeout(address, 1000);
    assert!(peer > 0);
    assert_eq!(os_error_kind(), 0);
    let accepted = tcp_accept(listener);
    assert!(accepted > 0);
    assert_eq!(tcp_close(accepted), 0);
    assert_eq!(tcp_close(peer), 0);
    assert_eq!(tcp_close(listener), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn tcp_connect_timeout_enforces_budget_on_a_full_local_queue() {
    use std::{
        net::{TcpListener, TcpStream},
        os::fd::AsRawFd,
        time::{Duration, Instant},
    };
    unsafe extern "C" {
        fn listen(fd: std::ffi::c_int, backlog: std::ffi::c_int) -> std::ffi::c_int;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    assert_eq!(unsafe { listen(listener.as_raw_fd(), 1) }, 0);
    let address = listener.local_addr().unwrap();
    let mut pending = Vec::new();
    let mut full = false;
    for _ in 0..8 {
        match TcpStream::connect_timeout(&address, Duration::from_millis(40)) {
            Ok(peer) => pending.push(peer),
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                full = true;
                break;
            }
            Err(error) => panic!("local queue precondition failed: {error}"),
        }
    }
    assert!(full && !pending.is_empty());
    let began = Instant::now();
    assert_eq!(
        tcp_connect_timeout(FolStr::new(address.to_string()), 80),
        -1
    );
    assert_eq!(os_error_kind(), 12);
    assert!((Duration::from_millis(65)..Duration::from_secs(2)).contains(&began.elapsed()));
    drop(pending);
}

#[test]
fn stream_octets_backpressure_half_close_and_retired_identity() {
    let listener = tcp_listen(FolStr::new("127.0.0.1:0"));
    assert!(listener > 0);
    let peer = tcp_connect(tcp_local_addr(listener));
    assert!(peer > 0);
    let accepted = tcp_accept(listener);
    assert!(accepted > 0);
    assert_eq!(tcp_set_timeout(peer, 1000), 0);
    assert_eq!(tcp_set_timeout(accepted, 1000), 0);
    assert_eq!(tcp_close(listener), 0);

    assert!(tcp_try_read_bytes(accepted, 4).as_slice().is_empty());
    assert_eq!(os_error_kind(), 11);
    assert_eq!(tcp_read_bytes(accepted, -1).as_slice(), &[]);
    assert_eq!(os_error_kind(), 13);
    assert_eq!(tcp_write_bytes(peer, bytes(&[256])), -1);
    assert_eq!(os_error_kind(), 13);
    assert_eq!(tcp_write_bytes(peer, bytes(&[0, 0xe2, 0x98, 0x83, 255])), 5);
    assert_eq!(os_error_kind(), 0);

    assert_eq!(poll_read(bytes(&[accepted]), 1000).as_slice(), &[accepted]);
    let mut received = Vec::new();
    while received.len() < 5 {
        let chunk = tcp_read_bytes(accepted, 2);
        assert_eq!(os_error_kind(), 0);
        assert!(!chunk.as_slice().is_empty() && chunk.as_slice().len() <= 2);
        received.extend_from_slice(chunk.as_slice());
    }
    assert_eq!(received, [0, 0xe2, 0x98, 0x83, 255]);
    assert_eq!(tcp_shutdown(peer, 1), 0);
    assert_eq!(poll_read(bytes(&[accepted]), 1000).as_slice(), &[accepted]);
    assert!(tcp_try_read_bytes(accepted, 4).as_slice().is_empty());
    assert_eq!(os_error_kind(), 0);
    assert_eq!(tcp_write_bytes(accepted, bytes(&[129])), 1);
    assert_eq!(tcp_read_bytes(peer, 4).as_slice(), &[129]);

    assert_eq!(tcp_close(accepted), 0);
    let further = udp_bind(FolStr::new("127.0.0.1:0"));
    assert!(further > accepted);
    assert!(poll_read(bytes(&[accepted]), 0).as_slice().is_empty());
    assert!(tcp_try_read_bytes(accepted, 4).as_slice().is_empty());
    assert_eq!(os_error_kind(), 13);
    assert_eq!(tcp_close(further), 0);
    assert_eq!(tcp_close(peer), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn nonblocking_write_keeps_the_offset_and_does_not_stall_another_peer() {
    use std::{io::Read, net::TcpStream, time::Duration};

    let listener = tcp_listen(FolStr::new("127.0.0.1:0"));
    assert!(listener > 0);
    let address = tcp_local_addr(listener);
    let mut stalled = TcpStream::connect(address.as_str()).unwrap();
    stalled
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let sender = tcp_accept(listener);
    assert!(sender > 0);
    assert_eq!(tcp_try_write_bytes(sender, bytes(&[17, 23, 0, 255]), 2), 2);
    assert_eq!(tcp_try_write_bytes(sender, bytes(&[9]), 1), 0);
    assert_eq!(os_error_kind(), 0);
    assert_eq!(tcp_try_write_bytes(sender, bytes(&[9]), -1), -1);
    assert_eq!(os_error_kind(), 13);
    assert_eq!(tcp_try_write_bytes(sender, bytes(&[9]), 2), -1);
    assert_eq!(os_error_kind(), 13);
    assert_eq!(tcp_try_write_bytes(sender, bytes(&[256]), 0), -1);
    assert_eq!(os_error_kind(), 13);

    let payload = bytes(&vec![42; 65_536]);
    let mut written = 0usize;
    let mut blocked = false;
    for _ in 0..256 {
        let result = tcp_try_write_bytes(sender, payload.clone(), 0);
        if result == -1 {
            assert_eq!(os_error_kind(), 11);
            blocked = true;
            break;
        }
        assert!(result > 0 && result <= 65_536);
        written += result as usize;
    }
    assert!(blocked && written > 0);

    let other = tcp_connect(address);
    let fast = tcp_accept(listener);
    assert_eq!(tcp_set_timeout(other, 1000), 0);
    assert_eq!(tcp_try_write_bytes(fast, bytes(&[165]), 0), 1);
    assert_eq!(tcp_read_bytes(other, 1).as_slice(), &[165]);
    assert_eq!(tcp_close(other), 0);
    assert_eq!(tcp_close(fast), 0);
    assert_eq!(tcp_shutdown(sender, 1), 0);
    let mut received = Vec::new();
    stalled.read_to_end(&mut received).unwrap();
    assert_eq!(&received[..2], &[0, 255]);
    assert_eq!(received.len(), written + 2);
    assert!(received[2..].iter().all(|byte| *byte == 42));
    assert_eq!(tcp_close(sender), 0);
    assert_eq!(tcp_try_write_bytes(sender, bytes(&[1]), 0), -1);
    assert_eq!(os_error_kind(), 13);
    assert_eq!(tcp_close(listener), 0);
}

#[test]
fn datagrams_keep_values_and_empty_packets() {
    let receive = udp_bind(FolStr::new("127.0.0.1:0"));
    let send = udp_bind(FolStr::new("127.0.0.1:0"));
    assert!(receive > 0 && send > 0);
    let address = tcp_local_addr(receive);
    assert_eq!(
        udp_send_bytes(send, address.clone(), bytes(&[0, 128, 255])),
        3
    );
    assert_eq!(poll_read(bytes(&[receive]), 1000).as_slice(), &[receive]);
    assert_eq!(udp_recv_bytes(receive, 16).as_slice(), &[0, 128, 255]);
    assert_eq!(os_error_kind(), 0);
    assert_eq!(
        udp_send_bytes(send, address.clone(), bytes(&[0, 128, 255])),
        3
    );
    assert_eq!(poll_read(bytes(&[receive]), 1000).as_slice(), &[receive]);
    assert!(udp_recv_bytes(receive, 2).as_slice().is_empty());
    assert_eq!(os_error_kind(), 14);
    assert_eq!(udp_send_bytes(send, address, bytes(&[])), 0);
    assert_eq!(poll_read(bytes(&[receive]), 1000).as_slice(), &[receive]);
    assert!(udp_recv_bytes(receive, 16).as_slice().is_empty());
    assert_eq!(os_error_kind(), 0);
    assert_eq!(tcp_close(receive), 0);
    assert_eq!(tcp_close(send), 0);
}
