use fol_runtime::std::{
    file_close, file_open, file_read, file_write, os_error_kind, read_file, FolStr, FolVec,
};

fn missing() -> FolStr {
    FolStr::new(format!(
        "/definitely-absent-fol-stream-{}/input",
        std::process::id()
    ))
}

#[test]
fn file_open_failure_reports_an_os_error() {
    assert_eq!(file_open(missing(), 0), -1);
    assert_ne!(os_error_kind(), 0);
}

#[test]
fn successful_stream_read_and_eof_clear_previous_errors() {
    let handle = file_open(FolStr::new("/dev/null"), 0);
    assert!(handle > 0);
    read_file(missing());
    assert_ne!(os_error_kind(), 0);
    assert!(file_read(handle, 16).as_slice().is_empty());
    assert_eq!(os_error_kind(), 0, "EOF retained a stale read error");
    assert_eq!(file_close(handle), 0);
    assert!(file_read(handle, 16).as_slice().is_empty());
    assert_ne!(os_error_kind(), 0, "closed handle appeared to reach EOF");
}

#[test]
fn successful_stream_write_and_close_clear_previous_errors() {
    let handle = file_open(FolStr::new("/dev/null"), 1);
    assert!(handle > 0);
    read_file(missing());
    assert_eq!(file_write(handle, FolVec::from_items(vec![0u8, 255])), 2);
    assert_eq!(
        os_error_kind(),
        0,
        "successful write retained a stale error"
    );
    assert_eq!(file_close(handle), 0);
    assert_eq!(os_error_kind(), 0);
    assert_eq!(file_close(handle), -1);
    assert_ne!(os_error_kind(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn file_poll_separates_ready_pipes_and_reports_eof() {
    use fol_runtime::std::{file_poll_read, pipe_open};
    let first = pipe_open();
    let second = pipe_open();
    let &[a, w_a] = first.as_slice() else {
        panic!("first pipe")
    };
    let &[b, w_b] = second.as_slice() else {
        panic!("second pipe")
    };
    assert!(a > 0 && b > 0);
    let both = || FolVec::from_items(vec![a, b]);
    assert!(file_poll_read(both(), 1).as_slice().is_empty());
    assert_eq!(os_error_kind(), 0);
    assert_eq!(file_write(w_b, FolVec::from_items(vec![0, 255])), 2);
    assert_eq!(file_poll_read(both(), 0).as_slice(), &[b]);
    assert_eq!(file_read(b, 1).as_slice(), &[0]);
    assert_eq!(file_close(w_a), 0);
    assert_eq!(file_poll_read(both(), 1).as_slice(), &[a, b]);
    assert!(file_read(a, 1).as_slice().is_empty());
    assert_eq!(os_error_kind(), 0);
    assert_eq!(file_read(b, 1).as_slice(), &[255]);
    assert_eq!(file_close(a), 0);
    assert!(file_poll_read(both(), 0).as_slice().is_empty());
    assert_ne!(os_error_kind(), 0);
    assert!(file_poll_read(FolVec::from_items(vec![b]), -1)
        .as_slice()
        .is_empty());
    assert_ne!(os_error_kind(), 0);
    assert!(file_poll_read(FolVec::from_items(vec![b]), 0)
        .as_slice()
        .is_empty());
    assert_eq!(os_error_kind(), 0);
    assert_eq!(file_close(w_b), 0);
    assert_eq!(file_close(b), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn file_sync_reports_errors_and_synchronizes_files_and_directories() {
    use fol_runtime::std::file_sync;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos();
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "fol-file-sync-{}-{stamp}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir(&path).unwrap();
    let _guard = TempDirGuard(path.clone());
    let child = path.join("data");
    let file = file_open(FolStr::from(child.to_str().unwrap()), 1);
    let directory = file_open(FolStr::from(path.to_str().unwrap()), 0);
    assert!(file > 0 && directory > 0);
    assert_eq!(file_write(file, FolVec::from_items(vec![0, 100, 255])), 3);
    assert_eq!(file_sync(-1), -1);
    assert_ne!(os_error_kind(), 0);
    assert_eq!(file_sync(file), 0);
    assert_eq!(os_error_kind(), 0);
    assert_eq!(file_close(file), 0);
    assert_eq!(file_sync(directory), 0);
    assert_eq!(file_close(directory), 0);
    assert_eq!(std::fs::read(child).unwrap(), [0, 100, 255]);
}
