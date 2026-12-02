use fol_runtime::std::{
    child_kill, child_spawn_io, child_wait, file_close, file_read, file_write, os_error_kind,
    pipe_open, FolStr, FolVec,
};
use std::{sync::mpsc, thread, time::Duration};

mod support;

#[cfg(target_os = "linux")]
#[test]
fn process_pipes_descriptor_denial_rolls_back_and_recovers() {
    support::bounded(
        "process_pipes_descriptor_denial_rolls_back_and_recovers",
        15,
        || {
            #[repr(C)]
            struct Limit {
                current: usize,
                maximum: usize,
            }
            extern "C" {
                fn getrlimit(resource: i32, limit: *mut Limit) -> i32;
                fn setrlimit(resource: i32, limit: *const Limit) -> i32;
            }
            let pair = pipe();
            let mut original = Limit {
                current: 0,
                maximum: 0,
            };
            assert_eq!(unsafe { getrlimit(7, &mut original) }, 0);
            let denied = Limit {
                current: 0,
                maximum: original.maximum,
            };
            assert_eq!(unsafe { setrlimit(7, &denied) }, 0);
            let result = pipe_open();
            let pipe_error = os_error_kind();
            let child = spawn("exit 0", &[pair[0], pair[1], -1]);
            let child_error = os_error_kind();
            assert_eq!(unsafe { setrlimit(7, &original) }, 0);
            assert_eq!(result.as_slice(), &[-1, -1]);
            assert_ne!(pipe_error, 0);
            assert_eq!(child, -1);
            assert_ne!(child_error, 0);
            write_all(pair[1], &[0, 255]).unwrap();
            file_close(pair[1]);
            assert_eq!(read_all(pair[0]), [0, 255]);
            let pair = pipe();
            file_close(pair[0]);
            file_close(pair[1]);
            let child = spawn("exit 7", &[-1, -1, -1]);
            assert!(child > 0);
            assert_eq!(child_wait(child), 7);
        },
    );
}

fn pipe() -> [i64; 2] {
    let pair: [i64; 2] = pipe_open().as_slice().try_into().unwrap();
    assert!(pair[0] > 0 && pair[1] > pair[0]);
    assert_eq!(os_error_kind(), 0);
    pair
}

fn spawn(script: &str, streams: &[i64]) -> i64 {
    child_spawn_io(
        FolStr::new("sh"),
        FolVec::from_items(vec![FolStr::new("-c"), FolStr::new(script)]),
        FolVec::from_items(streams.to_vec()),
    )
}

fn write_all(handle: i64, bytes: &[u8]) -> Result<(), i64> {
    let mut position = 0;
    while position < bytes.len() {
        let end = (position + 32768).min(bytes.len());
        let count = file_write(
            handle,
            FolVec::from_items(bytes[position..end].iter().map(|b| *b as i64).collect()),
        );
        if count < 0 {
            return Err(os_error_kind());
        }
        assert!(count > 0 && count as usize <= end - position);
        assert_eq!(os_error_kind(), 0);
        position += count as usize;
    }
    Ok(())
}

fn read_all(handle: i64) -> Vec<u8> {
    let mut result = Vec::new();
    loop {
        let part = file_read(handle, 65536);
        assert_eq!(os_error_kind(), 0);
        if part.as_slice().is_empty() {
            break;
        }
        result.extend(part.as_slice().iter().map(|b| u8::try_from(*b).unwrap()));
    }
    assert_eq!(file_close(handle), 0);
    result
}

#[test]
fn process_pipes_binary_pipeline_drains_all_three_streams() {
    support::bounded(
        "process_pipes_binary_pipeline_drains_all_three_streams",
        30,
        || {
            let input = pipe();
            let link = pipe();
            let output = pipe();
            let errors = pipe();
            let first = spawn("head -c 67108864 /dev/zero | tr '\\000' A; head -c 67108864 /dev/zero | tr '\\000' E >&2; cat", &[input[0], link[1], errors[1]]);
            let second = spawn("exec cat", &[link[0], output[1], -1]);
            assert!(first > 0 && second > 0 && first != second);
            for handle in [input[0], link[0], link[1], output[1], errors[1]] {
                assert_eq!(file_close(handle), 0);
            }
            let size = 64 * 1024 * 1024;
            let bytes: Vec<u8> = (0..size).map(|i| (i % 256) as u8).collect();
            let copy = bytes.clone();
            let writer = thread::spawn(move || {
                write_all(input[1], &copy).unwrap();
                assert_eq!(file_close(input[1]), 0);
            });
            let err_reader = thread::spawn(move || read_all(errors[0]));
            let actual = read_all(output[0]);
            writer.join().unwrap();
            let errors = err_reader.join().unwrap();
            assert_eq!(child_wait(first), 0);
            assert_eq!(child_wait(second), 0);
            assert_eq!(actual.len(), size + bytes.len());
            assert!(actual[..size].iter().all(|b| *b == b'A'));
            assert_eq!(&actual[size..], bytes);
            assert!(errors == vec![b'E'; size]);
        },
    );
}

#[test]
fn process_pipes_short_reads_are_not_eof_and_errors_are_distinct() {
    support::bounded(
        "process_pipes_short_reads_are_not_eof_and_errors_are_distinct",
        15,
        || {
            let pair = pipe();
            write_all(pair[1], &[0, 255]).unwrap();
            assert_eq!(file_read(pair[0], 1024).as_slice(), &[0, 255]);
            assert_eq!(os_error_kind(), 0);
            write_all(pair[1], &[128, 13, 10]).unwrap();
            assert_eq!(file_close(pair[1]), 0);
            assert_eq!(read_all(pair[0]), [128, 13, 10]);
            assert!(file_read(pair[0], 1).as_slice().is_empty());
            assert_eq!(os_error_kind(), 13);
            let pair = pipe();
            assert!(file_read(pair[0], -1).as_slice().is_empty());
            assert_eq!(os_error_kind(), 13);
            assert_eq!(file_close(pair[0]), 0);
            assert_eq!(file_write(pair[1], FolVec::from_items(vec![1])), -1);
            assert_eq!(os_error_kind(), 10);
            assert_eq!(file_close(pair[1]), 0);
        },
    );
}

#[test]
fn process_pipes_early_close_preserves_exit_and_cancellation_unblocks_io() {
    support::bounded(
        "process_pipes_early_close_preserves_exit_and_cancellation_unblocks_io",
        15,
        || {
            let input = pipe();
            let output = pipe();
            let handle = spawn(
                "exec 0<&-; printf closed; exit 7",
                &[input[0], output[1], -1],
            );
            assert!(handle > 0);
            file_close(input[0]);
            file_close(output[1]);
            let writer = thread::spawn(move || {
                let result = write_all(input[1], &vec![b'x'; 1048576]);
                file_close(input[1]);
                result
            });
            assert_eq!(read_all(output[0]), b"closed");
            assert_eq!(child_wait(handle), 7);
            assert_eq!(writer.join().unwrap(), Err(10));

            let input = pipe();
            let output = pipe();
            let handle = spawn("exec sleep 30", &[input[0], output[1], -1]);
            assert!(handle > 0);
            file_close(input[0]);
            file_close(output[1]);
            let writer = thread::spawn(move || {
                let result = write_all(input[1], &vec![0; 1048576]);
                file_close(input[1]);
                result
            });
            let reader = thread::spawn(move || read_all(output[0]));
            thread::sleep(Duration::from_millis(50));
            assert_eq!(child_kill(handle, 0), 0);
            assert_eq!(child_wait(handle), -1);
            assert_eq!(writer.join().unwrap(), Err(10));
            assert_eq!(reader.join().unwrap(), b"");
        },
    );
}

#[test]
fn process_pipes_spawn_failures_preserve_handles_and_do_not_leak_fds() {
    support::bounded(
        "process_pipes_spawn_failures_preserve_handles_and_do_not_leak_fds",
        15,
        || {
            #[cfg(target_os = "linux")]
            let baseline = std::fs::read_dir("/proc/self/fd").unwrap().count();
            for _ in 0..128 {
                let pair = pipe();
                for streams in [
                    vec![],
                    vec![-1; 4],
                    vec![-2, -1, -1],
                    vec![pair[0], pair[1], i64::MAX],
                ] {
                    assert_eq!(spawn("exit 0", &streams), -1);
                    assert_eq!(os_error_kind(), 13);
                }
                assert_eq!(
                    child_spawn_io(
                        FolStr::new("/definitely-missing-fol-child"),
                        FolVec::from_items(vec![]),
                        FolVec::from_items(vec![pair[0], pair[1], -1])
                    ),
                    -1
                );
                assert_eq!(os_error_kind(), 1);
                write_all(pair[1], &[0, 128, 255]).unwrap();
                file_close(pair[1]);
                assert_eq!(read_all(pair[0]), [0, 128, 255]);
            }
            #[cfg(target_os = "linux")]
            assert_eq!(
                std::fs::read_dir("/proc/self/fd").unwrap().count(),
                baseline
            );
        },
    );
}

#[test]
fn process_pipes_unselected_descriptors_do_not_survive_exec() {
    support::bounded(
        "process_pipes_unselected_descriptors_do_not_survive_exec",
        15,
        || {
            let pair = pipe();
            let child = spawn("exec sleep 30", &[-1, -1, -1]);
            assert!(child > 0);
            file_close(pair[1]);
            let (tx, rx) = mpsc::channel();
            let reader = thread::spawn(move || tx.send(read_all(pair[0])).unwrap());
            let before_kill = rx.recv_timeout(Duration::from_secs(1));
            child_kill(child, 0);
            child_wait(child);
            reader.join().unwrap();
            assert_eq!(
                before_kill,
                Ok(Vec::new()),
                "unselected writer survived exec"
            );
            let merged = pipe();
            let child = spawn("printf out; printf err >&2", &[-1, merged[1], merged[1]]);
            assert!(child > 0);
            file_close(merged[1]);
            assert_eq!(read_all(merged[0]), b"outerr");
            assert_eq!(child_wait(child), 0);
        },
    );
}
