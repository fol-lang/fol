use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

use fol_runtime::memo::{FolStr, FolVec};
use fol_runtime::std::{
    child_pid, child_spawn_ex, child_wait, child_wait_info, epoll_ctl, epoll_open, epoll_wait,
    eventfd_open, eventfd_read, eventfd_signal, fd_adopt, fd_chmod, fd_close, fd_dup, fd_ioctl,
    fd_ioctl_int, fd_ioctl_rc, fd_poll, fd_raw, fd_read, fd_set_nonblock, fd_stat, fd_truncate,
    fd_write, file_chmod, file_close, file_hard_link, file_mkfifo, file_open, file_pread,
    file_pwrite, file_seek, file_stat, file_truncate, file_utimens, fs_statvfs, fs_umask,
    inotify_open, inotify_read, inotify_unwatch, inotify_watch, kill_pid, memfd_create,
    mmap_blit_alpha, mmap_close, mmap_fill_rect_u32, mmap_fill_u32, mmap_len, mmap_open,
    mmap_read_bytes, mmap_read_u32, mmap_sync, mmap_write_bytes, mmap_write_u32, os_error_kind,
    pipe_open, process_getpgid, process_id, process_ids, process_ppid, process_set_name, pty_open,
    pty_resize, pty_spawn, shm_open, shm_unlink, signal_pending, signal_trap, signalfd_open,
    signalfd_read, sock_get_opt, sock_set_opt, sys_conf, sys_getrlimit, sys_getrusage,
    sys_hostname, sys_setrlimit, sys_uname, tcp_close, tcp_listen, temp_file_in, timerfd_arm,
    timerfd_open, timerfd_read, tty_getattr, tty_isatty, tty_name, tty_setattr, tty_size,
    unix_accept, unix_connect, unix_listen, unix_peer_cred, unix_recv_fds, unix_send_fds,
    unix_socketpair,
};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fol_unix_test_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_fd_count() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}

#[test]
fn m0_temp_file_in_and_signal_trap_sigaction() {
    let _guard = serial_guard();
    let dir = temp_dir("m0");
    let created = temp_file_in(
        FolStr::new(dir.to_string_lossy().into_owned()),
        FolStr::new("atomic-"),
    );
    assert!(!created.as_str().is_empty());
    let created_path = PathBuf::from(created.as_str());
    assert_eq!(created_path.parent(), Some(dir.as_path()));
    assert!(created_path.is_file());
    fs::remove_dir_all(&dir).ok();

    assert_eq!(signal_trap(10), 0);
    let me = process_id();
    for _ in 0..3 {
        assert_eq!(kill_pid(me, 10), 0);
        let mut saw = 0;
        for _ in 0..50 {
            saw = signal_pending();
            if saw != 0 {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(saw, 10);
    }
    assert_eq!(signal_pending(), 0);
}

#[test]
fn m1_unified_poll_epoll_timer_event_signal_fds() {
    let _guard = serial_guard();
    let before_fds = open_fd_count();

    let pipe = pipe_open();
    let (pr, pw) = (pipe.as_slice()[0], pipe.as_slice()[1]);
    assert!(pr >= 100 && pw >= 100);
    assert_eq!(fd_set_nonblock(pr, true), 0);

    let timer = timerfd_open(true);
    assert!(timer >= 100);
    assert_eq!(timerfd_arm(timer, 15, 0), 0);

    let ev = eventfd_open(0);
    assert!(ev >= 100);

    let sigfd = signalfd_open(FolVec::from_items(vec![12]));
    assert!(sigfd >= 100);

    let ep = epoll_open();
    assert!(ep >= 100);
    for h in [pr, timer, ev, sigfd] {
        assert_eq!(epoll_ctl(ep, 1, h, 1), 0);
    }

    extern "C" {
        fn raise(sig: i32) -> i32;
    }
    assert_eq!(fd_write(pw, FolVec::from_items(vec![65, 66])), 2);
    assert_eq!(eventfd_signal(ev, 3), 0);
    assert_eq!(unsafe { raise(12) }, 0);

    let mut seen_pipe = false;
    let mut seen_timer = false;
    let mut seen_ev = false;
    let mut seen_sig = false;
    let start = Instant::now();
    while !(seen_pipe && seen_timer && seen_ev && seen_sig)
        && start.elapsed() < Duration::from_secs(2)
    {
        let ready = epoll_wait(ep, 8, 100);
        for pair in ready.as_slice().chunks_exact(2) {
            let (h, mask) = (pair[0], pair[1]);
            assert!(mask & 1 != 0);
            if h == pr {
                let data = fd_read(pr, 16);
                assert_eq!(data.as_slice(), &[65, 66]);
                seen_pipe = true;
            } else if h == timer {
                assert!(timerfd_read(timer) >= 1);
                seen_timer = true;
            } else if h == ev {
                assert_eq!(eventfd_read(ev), 3);
                seen_ev = true;
            } else if h == sigfd {
                let info = signalfd_read(sigfd);
                assert_eq!(info.as_slice().len(), 4);
                assert_eq!(info.as_slice()[0], 12);
                seen_sig = true;
            }
        }
    }
    assert!(seen_pipe && seen_timer && seen_ev && seen_sig);

    assert_eq!(eventfd_signal(ev, 1), 0);
    let polled = fd_poll(
        FolVec::from_items(vec![pr, ev]),
        FolVec::from_items(vec![1, 1]),
        50,
    );
    assert_eq!(polled.as_slice(), &[ev, 1]);
    assert_eq!(eventfd_read(ev), 1);

    let dup_ev = fd_dup(ev);
    assert!(dup_ev >= 100 && dup_ev != ev);
    assert_eq!(fd_close(dup_ev), 0);

    // Cross-thread eventfd wakeup of a blocked epoll_wait.
    let ep_clone = ep;
    let ev_clone = ev;
    let waiter = thread::spawn(move || {
        let ready = epoll_wait(ep_clone, 4, 2000);
        ready.as_slice().to_vec()
    });
    thread::sleep(Duration::from_millis(20));
    assert_eq!(eventfd_signal(ev_clone, 5), 0);
    let woke = waiter.join().unwrap();
    assert_eq!(woke, vec![ev, 1]);
    assert_eq!(eventfd_read(ev), 5);

    for h in [ep, sigfd, ev, timer, pr, pw] {
        assert_eq!(fd_close(h), 0);
    }
    assert_eq!(open_fd_count(), before_fds);
}

#[test]
fn m2_m3_unix_sockets_scm_rights_memfd_and_mmap() {
    let _guard = serial_guard();
    let dir = temp_dir("m2m3");
    let sock_path = dir.join("srv.sock");
    let sock_str = sock_path.to_string_lossy().into_owned();

    // Filesystem AF_UNIX stream + peer cred.
    let listener = unix_listen(FolStr::new(sock_str.clone()), 1, 8);
    assert!(listener >= 100);
    let client = unix_connect(FolStr::new(sock_str), 1);
    assert!(client >= 100);
    let server = unix_accept(listener);
    assert!(server >= 100);

    let cred = unix_peer_cred(server);
    let ids = process_ids();
    assert_eq!(
        cred.as_slice(),
        &[process_id(), ids.as_slice()[0], ids.as_slice()[2]]
    );
    assert_eq!(fd_close(server), 0);
    assert_eq!(fd_close(client), 0);
    assert_eq!(fd_close(listener), 0);

    // Abstract namespace AF_UNIX stream.
    let abs = format!("@fol-unix-test-{}", std::process::id());
    let abs_l = unix_listen(FolStr::new(abs.clone()), 1, 4);
    assert!(abs_l >= 100);
    let abs_c = unix_connect(FolStr::new(abs), 1);
    assert!(abs_c >= 100);
    let abs_s = unix_accept(abs_l);
    assert!(abs_s >= 100);
    assert_eq!(fd_write(abs_c, FolVec::from_items(vec![104, 105])), 2);
    assert_eq!(fd_read(abs_s, 8).as_slice(), &[104, 105]);
    assert_eq!(fd_close(abs_s), 0);
    assert_eq!(fd_close(abs_c), 0);
    assert_eq!(fd_close(abs_l), 0);

    // memfd + mmap drawing + SCM_RIGHTS transfer over unix_socketpair.
    let pair = unix_socketpair(1);
    let (sa, sb) = (pair.as_slice()[0], pair.as_slice()[1]);
    let mem = memfd_create(FolStr::new("fb"), 16 * 16 * 4);
    assert!(mem >= 100);
    let map = mmap_open(mem, 0, 16 * 16 * 4, 3, true);
    assert!(map > 0);
    assert_eq!(mmap_len(map), 16 * 16 * 4);
    assert_eq!(mmap_fill_u32(map, 0, 16 * 16, 0xff112233), 256);
    assert_eq!(mmap_fill_rect_u32(map, 16, 2, 3, 4, 2, 0xffaabbcc), 8);
    assert_eq!(
        mmap_blit_alpha(
            map,
            16,
            0,
            0,
            2,
            1,
            FolVec::from_items(vec![0, 255]),
            0x00ff0000,
            0x000000ff
        ),
        2
    );
    assert_eq!(mmap_write_u32(map, 15 * 16 * 4, 0xdeadbeef), 0);
    assert_eq!(mmap_sync(map), 0);

    // Send memfd across SCM_RIGHTS.
    assert_eq!(
        unix_send_fds(
            sa,
            FolVec::from_items(vec![42]),
            FolVec::from_items(vec![mem])
        ),
        1
    );
    let recvd = unix_recv_fds(sb, 16, 4);
    let r = recvd.as_slice();
    assert_eq!(r[0], 1);
    assert_eq!(r[1], 42);
    assert_eq!(r[2], 1);
    let recv_mem = r[3];
    assert!(recv_mem >= 100 && recv_mem != mem);

    let ro_map = mmap_open(recv_mem, 0, 16 * 16 * 4, 1, true);
    assert!(ro_map > 0);
    assert_eq!(mmap_read_u32(ro_map, 0), 0xff0000ff);
    assert_eq!(mmap_read_u32(ro_map, 4), 0xffff0000);
    assert_eq!(mmap_read_u32(ro_map, (3 * 16 + 2) * 4), 0xffaabbcc);
    assert_eq!(mmap_read_u32(ro_map, 15 * 16 * 4), 0xdeadbeef);
    assert_eq!(
        mmap_read_bytes(ro_map, 0, 4).as_slice(),
        &[0xff, 0x00, 0x00, 0xff]
    );

    // Safety bounds & read-only enforcement.
    assert_eq!(mmap_write_u32(ro_map, 0, 1), -1);
    assert_eq!(os_error_kind(), 2);
    assert_eq!(mmap_write_bytes(map, -1, FolVec::from_items(vec![1])), -1);
    assert_eq!(os_error_kind(), 13);
    assert_eq!(mmap_read_u32(ro_map, 16 * 16 * 4), -1);
    assert_eq!(os_error_kind(), 13);

    assert_eq!(mmap_close(ro_map), 0);
    assert_eq!(mmap_close(map), 0);
    assert_eq!(fd_close(recv_mem), 0);
    assert_eq!(fd_close(mem), 0);
    assert_eq!(fd_close(sa), 0);
    assert_eq!(fd_close(sb), 0);

    // POSIX shm_open / shm_unlink.
    let shm_name = format!("/fol_shm_test_{}", std::process::id());
    let shm = shm_open(FolStr::new(shm_name.clone()), 2, 64);
    assert!(shm >= 100);
    assert_eq!(fd_close(shm), 0);
    assert_eq!(shm_unlink(FolStr::new(shm_name)), 0);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn m4_pty_spawn_resize_and_termios() {
    let _guard = serial_guard();
    let pair = pty_open(80, 24, 0, 0);
    let (master, slave) = (pair.as_slice()[0], pair.as_slice()[1]);
    assert!(master >= 100 && slave >= 100);
    assert!(tty_isatty(master));
    assert!(tty_isatty(slave));
    assert!(tty_name(slave).as_str().starts_with("/dev/pts/"));
    assert_eq!(tty_size(master).as_slice(), &[80, 24, 0, 0]);

    let attrs = tty_getattr(slave);
    assert_eq!(attrs.as_slice().len(), 6);
    assert_eq!(tty_setattr(slave, 0, attrs), 0);

    let pipe = pipe_open();
    assert!(!tty_isatty(pipe.as_slice()[0]));
    assert_eq!(fd_close(pipe.as_slice()[0]), 0);
    assert_eq!(fd_close(pipe.as_slice()[1]), 0);

    let child = pty_spawn(
        slave,
        FolStr::new("/bin/sh"),
        FolVec::from_items(vec![
            FolStr::new("-c"),
            FolStr::new("trap 'stty size; exit 0' WINCH; stty size; sleep 3 & wait $!"),
        ]),
        FolStr::new(""),
        FolVec::from_items(Vec::new()),
    );
    assert!(child > 0);
    assert_eq!(fd_close(slave), 0);
    assert_eq!(fd_set_nonblock(master, true), 0);

    let mut collected = String::new();
    let mut resized = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let ready = fd_poll(
            FolVec::from_items(vec![master]),
            FolVec::from_items(vec![1]),
            100,
        );
        if !ready.as_slice().is_empty() {
            let chunk = fd_read(master, 256);
            if !chunk.as_slice().is_empty() {
                collected.push_str(&String::from_utf8_lossy(chunk.as_slice()));
                if !resized && collected.contains("24 80") {
                    assert_eq!(pty_resize(master, 120, 40, 0, 0), 0);
                    resized = true;
                }
                if collected.contains("40 120") {
                    break;
                }
            } else if ready.as_slice()[1] & 16 != 0 {
                break;
            }
        }
    }
    assert!(collected.contains("24 80"), "output: {collected:?}");
    assert!(collected.contains("40 120"), "output: {collected:?}");
    assert_eq!(child_wait(child), 0);
    assert_eq!(fd_close(master), 0);
}

#[test]
fn m5_posix_fs_pread_pwrite_and_inotify() {
    let _guard = serial_guard();
    let dir = temp_dir("m5");
    let file_path = dir.join("data.bin");
    let fstr = file_path.to_string_lossy().into_owned();

    let h = file_open(FolStr::new(fstr.clone()), 3);
    assert!(h >= 100);
    assert_eq!(
        file_pwrite(h, 4, FolVec::from_items(vec![10, 20, 30, 40])),
        4
    );
    assert_eq!(file_seek(h, 0, 1), 0);
    assert_eq!(file_pread(h, 4, 4).as_slice(), &[10, 20, 30, 40]);
    assert_eq!(file_seek(h, 0, 1), 0);
    assert_eq!(fd_truncate(h, 6), 0);
    assert_eq!(fd_chmod(h, 0o640), 0);

    let st_fd = fd_stat(h);
    assert_eq!(st_fd.as_slice().len(), 13);
    assert_eq!(st_fd.as_slice()[7], 6);
    assert_eq!(st_fd.as_slice()[2] & 0o777, 0o640);
    assert_eq!(file_close(h), 0);

    assert_eq!(file_chmod(FolStr::new(fstr.clone()), 0o600), 0);
    assert_eq!(file_truncate(FolStr::new(fstr.clone()), 12), 0);
    let st = file_stat(FolStr::new(fstr.clone()), true);
    assert_eq!(st.as_slice()[7], 12);
    assert_eq!(st.as_slice()[2] & 0o170000, 0o100000);

    let link_path = dir.join("hard.bin");
    assert_eq!(
        file_hard_link(
            FolStr::new(fstr.clone()),
            FolStr::new(link_path.to_string_lossy().into_owned())
        ),
        0
    );
    let st_link = file_stat(FolStr::new(link_path.to_string_lossy().into_owned()), false);
    assert_eq!(st_link.as_slice()[1], st.as_slice()[1]);
    assert_eq!(st_link.as_slice()[3], 2);

    let fifo_path = dir.join("named.fifo");
    assert_eq!(
        file_mkfifo(FolStr::new(fifo_path.to_string_lossy().into_owned()), 0o600),
        0
    );
    let st_fifo = file_stat(FolStr::new(fifo_path.to_string_lossy().into_owned()), false);
    assert_eq!(st_fifo.as_slice()[2] & 0o170000, 0o010000);

    assert_eq!(
        file_utimens(FolStr::new(fstr.clone()), 1_700_000_000_000_000_000, -1),
        0
    );
    let st_time = file_stat(FolStr::new(fstr), true);
    assert_eq!(st_time.as_slice()[10], 1_700_000_000_000_000_000);

    let prev_mask = fs_umask(0o022);
    assert_eq!(fs_umask(prev_mask), 0o022);

    let vfs = fs_statvfs(FolStr::new(dir.to_string_lossy().into_owned()));
    assert_eq!(vfs.as_slice().len(), 8);
    assert!(vfs.as_slice()[0] > 0);

    // inotify watch create + delete.
    let ino = inotify_open();
    assert!(ino >= 100);
    let wd = inotify_watch(
        ino,
        FolStr::new(dir.to_string_lossy().into_owned()),
        0x100 | 0x200,
    );
    assert!(wd >= 0);
    let watched = dir.join("note.txt");
    fs::write(&watched, "hi").unwrap();
    fs::remove_file(&watched).unwrap();
    let polled = fd_poll(
        FolVec::from_items(vec![ino]),
        FolVec::from_items(vec![1]),
        500,
    );
    assert!(!polled.as_slice().is_empty());
    let evs = inotify_read(ino);
    assert!(evs.as_slice().len() >= 3);
    assert!(evs.as_slice().iter().any(|s| s.as_str() == "note.txt"));
    assert_eq!(inotify_unwatch(ino, wd), 0);
    assert_eq!(fd_close(ino), 0);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn m6_m7_process_job_control_sockopt_and_sysinfo() {
    let _guard = serial_guard();
    assert!(process_ppid() > 0);
    assert_eq!(process_ids().as_slice().len(), 4);
    assert!(process_getpgid(0) > 0);
    assert_eq!(kill_pid(process_id(), 0), 0);
    assert_eq!(process_set_name(FolStr::new("fol-rt-test")), 0);

    let dir = temp_dir("m6");
    let pipe = pipe_open();
    let (pr, pw) = (pipe.as_slice()[0], pipe.as_slice()[1]);
    let child = child_spawn_ex(
        FolStr::new("/bin/sh"),
        FolVec::from_items(vec![
            FolStr::new("-c"),
            FolStr::new("pwd; echo $CUSTOM_VAR; echo HOME=${HOME:-UNSET}"),
        ]),
        FolStr::new(dir.to_string_lossy().into_owned()),
        FolVec::from_items(vec![FolStr::new("CUSTOM_VAR=ok42")]),
        FolVec::from_items(vec![-1, pw, -1]),
        4,
    );
    assert!(child > 0);
    assert_eq!(fd_close(pw), 0);
    let info = child_wait_info(child, true);
    assert_eq!(info.as_slice(), &[1, 0]);
    let out_bytes = fd_read(pr, 4096);
    let out = String::from_utf8_lossy(out_bytes.as_slice()).into_owned();
    assert!(out.contains("ok42"));
    assert!(
        out.contains("HOME=UNSET"),
        "expected cleared env, got {out:?}"
    );
    assert_eq!(fd_close(pr), 0);

    // New process group killed by -pgid -> child_wait_info reports [2, 15].
    let sleeper = child_spawn_ex(
        FolStr::new("/bin/sh"),
        FolVec::from_items(vec![FolStr::new("-c"), FolStr::new("sleep 30")]),
        FolStr::new(""),
        FolVec::from_items(Vec::new()),
        FolVec::from_items(vec![-1, -1, -1]),
        1,
    );
    assert!(sleeper > 0);
    let pid = child_pid(sleeper);
    assert!(pid > 0);
    assert_eq!(child_wait_info(sleeper, false).as_slice(), &[0, 0]);
    thread::sleep(Duration::from_millis(20));
    assert_eq!(kill_pid(-pid, 15), 0);
    assert_eq!(child_wait_info(sleeper, true).as_slice(), &[2, 15]);

    // M7: sockopt + sysinfo.
    let listener = tcp_listen(FolStr::new("127.0.0.1:0"));
    assert!(listener >= 100);
    assert_eq!(sock_set_opt(listener, 1, 1), 0);
    assert!(sock_get_opt(listener, 1) != 0);
    assert_eq!(sock_set_opt(listener, 4, 1), 0);
    assert!(sock_get_opt(listener, 4) != 0);
    assert_eq!(sock_set_opt(listener, 5, 32768), 0);
    assert!(sock_get_opt(listener, 5) > 0);
    assert_eq!(sock_set_opt(listener, 6, 32768), 0);
    assert!(sock_get_opt(listener, 6) > 0);
    assert_eq!(sock_set_opt(listener, 7, 250), 0);
    assert!(sock_get_opt(listener, 7) >= 200);
    assert_eq!(sock_set_opt(listener, 8, 250), 0);
    assert!(sock_get_opt(listener, 8) >= 200);
    assert_eq!(sock_get_opt(listener, 11), 0);
    assert_eq!(tcp_close(listener), 0);

    let uname = sys_uname();
    assert_eq!(uname.as_slice().len(), 5);
    assert_eq!(uname.as_slice()[0].as_str(), "Linux");
    assert!(!sys_hostname().as_str().is_empty());

    let lim = sys_getrlimit(1);
    assert_eq!(lim.as_slice().len(), 2);
    assert!(lim.as_slice()[0] <= lim.as_slice()[1]);
    assert_eq!(sys_setrlimit(1, lim.as_slice()[0], lim.as_slice()[1]), 0);

    let usage = sys_getrusage(false);
    assert_eq!(usage.as_slice().len(), 5);
    assert!(usage.as_slice()[2] > 0);

    let ps = sys_conf(1);
    assert!(ps >= 4096 && (ps & (ps - 1)) == 0);
    assert!(sys_conf(4) >= 1);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn fd_ioctl_reads_fionread_and_reports_errors() {
    let _guard = serial_guard();
    let pipe = pipe_open();
    let (pr, pw) = (pipe.as_slice()[0], pipe.as_slice()[1]);
    assert_eq!(fd_write(pw, FolVec::from_items(vec![1, 2, 3, 4, 5])), 5);

    const FIONREAD: i64 = 0x541B;
    let out = fd_ioctl(pr, FIONREAD, FolVec::from_items(vec![0u8; 4]));
    assert_eq!(fd_ioctl_rc(), 0);
    let bytes: [u8; 4] = out.as_slice().try_into().expect("4-byte FIONREAD result");
    assert_eq!(i32::from_ne_bytes(bytes), 5);

    // Invalid handle sets error and returns -1.
    let _ = fd_ioctl(999_999, FIONREAD, FolVec::from_items(vec![0u8; 4]));
    assert_eq!(fd_ioctl_rc(), -1);
    assert_eq!(fd_ioctl_int(999_999, FIONREAD, 0), -1);

    assert_eq!(fd_close(pr), 0);
    assert_eq!(fd_close(pw), 0);
}

#[test]
fn fd_adopt_and_raw_fd_bridge_os_descriptors() {
    let _guard = serial_guard();
    let pipe = pipe_open();
    let (pr, pw) = (pipe.as_slice()[0], pipe.as_slice()[1]);

    let raw_w = fd_raw(pw);
    assert!(raw_w >= 3, "expected real raw fd >= 3, got {raw_w}");

    let adopted = fd_adopt(raw_w);
    assert!(
        adopted >= 100,
        "expected runtime handle >= 100, got {adopted}"
    );
    assert_ne!(adopted, pw);

    assert_eq!(fd_write(adopted, FolVec::from_items(vec![b'o', b'k'])), 2);
    let read_back = fd_read(pr, 8);
    assert_eq!(read_back.as_slice(), b"ok");

    assert_eq!(fd_close(adopted), 0);
    assert_eq!(fd_write(pw, FolVec::from_items(vec![b'!'])), 1);
    let more = fd_read(pr, 8);
    assert_eq!(more.as_slice(), b"!");

    assert_eq!(fd_adopt(-1), -1);
    assert_eq!(fd_raw(999_999), -1);

    assert_eq!(fd_close(pr), 0);
    assert_eq!(fd_close(pw), 0);
}
