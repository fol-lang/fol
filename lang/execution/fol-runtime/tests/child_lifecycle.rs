use fol_runtime::std::{
    child_kill, child_pid, child_spawn, child_try_wait, child_wait, FolStr, FolVec,
};
use std::{
    sync::{mpsc, Arc, Barrier},
    time::{Duration, Instant},
};

mod support;

fn bounded(name: &str, exercise: fn()) {
    support::bounded(name, 15, exercise);
}

fn shell(script: &str) -> i64 {
    let handle = child_spawn(
        FolStr::new("sh"),
        FolVec::from_items(vec![FolStr::new("-c"), FolStr::new(script)]),
    );
    assert!(handle > 0);
    handle
}

#[test]
fn waiting_child_remains_pollable_and_cancellable() {
    bounded("waiting_child_remains_pollable_and_cancellable", || {
        let handle = shell("exec sleep 30");
        let pid = child_pid(handle);
        assert!(pid > 0);
        let (tx, rx) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            tx.send(()).unwrap();
            child_wait(handle)
        });
        rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!waiter.is_finished());
        assert_eq!(child_pid(handle), pid, "blocking wait hid the live child");
        assert_eq!(child_try_wait(handle), -2);
        assert_eq!(
            child_wait(handle),
            -1,
            "only one waiter may consume a handle"
        );
        let before = Instant::now();
        let other = shell("exit 7");
        assert_eq!(child_wait(other), 7);
        assert!(before.elapsed() < Duration::from_secs(1));
        assert_eq!(child_kill(handle, 0), 0);
        assert_eq!(waiter.join().unwrap(), -1);
        assert_eq!(child_pid(handle), -1);
        assert_eq!(child_try_wait(handle), -1);
        assert_eq!(child_kill(handle, 0), -1);
        assert_eq!(child_wait(handle), -1);
    });
}

#[test]
fn signals_never_truncate_to_a_different_signal() {
    bounded("signals_never_truncate_to_a_different_signal", || {
        let handle = shell("exec sleep 30");
        for signal in [-1, (1_i64 << 32) + 9, i64::MAX] {
            assert_eq!(child_kill(handle, signal), -1, "accepted signal {signal}");
            assert_eq!(child_try_wait(handle), -2);
        }
        assert_eq!(child_kill(handle, 15), 0);
        assert_eq!(child_wait(handle), -1);
    });
}

#[cfg(target_os = "linux")]
fn resources() -> (usize, std::collections::BTreeSet<String>) {
    (
        std::fs::read_dir("/proc/self/fd").unwrap().count(),
        std::fs::read_dir("/proc/self/task")
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect(),
    )
}

fn task_identity() -> String {
    std::fs::read_link("/proc/thread-self")
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

#[test]
fn repeated_poll_wait_signal_races_leave_the_witness_running() {
    bounded(
        "repeated_poll_wait_signal_races_leave_the_witness_running",
        || {
            let witness = shell("exec sleep 30");
            #[cfg(target_os = "linux")]
            let baseline = resources();
            #[cfg(target_os = "linux")]
            let mut owned_threads = std::collections::BTreeSet::new();
            for _ in 0..128 {
                let finished = shell("exit 7");
                let deadline = Instant::now() + Duration::from_secs(1);
                loop {
                    let code = child_try_wait(finished);
                    if code == 7 {
                        break;
                    }
                    assert_eq!(code, -2);
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(child_try_wait(finished), 7);
                assert_eq!(child_pid(finished), -1);
                assert_eq!(child_kill(finished, 0), -1);
                assert_eq!(child_wait(finished), 7);
                assert_eq!(child_wait(finished), -1);

                let handle = shell("exit 7");
                let barrier = Arc::new(Barrier::new(3));
                let b = barrier.clone();
                let waiter = std::thread::spawn(move || {
                    let tid = task_identity();
                    b.wait();
                    (child_wait(handle), tid)
                });
                let b = barrier.clone();
                let killer = std::thread::spawn(move || {
                    let tid = task_identity();
                    b.wait();
                    (child_kill(handle, 9), tid)
                });
                barrier.wait();
                assert!(matches!(child_try_wait(handle), -2 | -1 | 7));
                let (wait_status, _wait_tid) = waiter.join().unwrap();
                let (kill_status, _kill_tid) = killer.join().unwrap();
                assert!(matches!(wait_status, -1 | 7));
                assert!(matches!(kill_status, -1 | 0));
                #[cfg(target_os = "linux")]
                {
                    assert!(!_wait_tid.is_empty() && !_kill_tid.is_empty());
                    owned_threads.extend([_wait_tid, _kill_tid]);
                }
                assert_eq!(child_try_wait(handle), -1);
                assert_eq!(child_try_wait(witness), -2);
            }
            #[cfg(target_os = "linux")]
            {
                let begin = Instant::now();
                let mut observed_transient = false;
                loop {
                    let current = resources();
                    assert_eq!(current.0, baseline.0, "FD growth");
                    assert!(
                        current.1.is_superset(&baseline.1),
                        "baseline thread disappeared"
                    );
                    let extra: Vec<_> = current.1.difference(&baseline.1).collect();
                    assert!(
                        extra.iter().all(|tid| owned_threads.contains(*tid)),
                        "unowned worker growth: {extra:?}"
                    );
                    if extra.is_empty() {
                        break;
                    }
                    if !observed_transient {
                        eprintln!("LIFECYCLE_JOINED_TIDS_STILL_VISIBLE={extra:?}");
                    }
                    observed_transient = true;
                    assert!(
                        begin.elapsed() < Duration::from_secs(1),
                        "owned workers did not settle: {extra:?}"
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
                if observed_transient {
                    eprintln!(
                        "LIFECYCLE_QUIESCENT_AFTER_US={}",
                        begin.elapsed().as_micros()
                    );
                }
            }
            assert_eq!(child_kill(witness, 0), 0);
            assert_eq!(child_wait(witness), -1);
        },
    );
}
