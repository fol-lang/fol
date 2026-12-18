use fol_runtime::std::{run_input, FolStr, FolVec};
use std::{
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn capture(script: &str, input: String) -> Vec<String> {
    run_input(
        FolStr::new("sh"),
        FolVec::from_items(vec![FolStr::new("-c"), FolStr::new(script)]),
        FolStr::new(input),
    )
    .as_slice()
    .iter()
    .map(|s| s.as_str().to_owned())
    .collect()
}

#[cfg(target_os = "linux")]
mod linux_limits {
    #[repr(C)]
    pub struct Limit {
        pub current: usize,
        pub maximum: usize,
    }
    extern "C" {
        pub fn getuid() -> u32;
        pub fn setuid(uid: u32) -> i32;
        pub fn getrlimit(resource: i32, limit: *mut Limit) -> i32;
        pub fn setrlimit(resource: i32, limit: *const Limit) -> i32;
    }
    pub const NPROC: i32 = 6;
    pub const AS: i32 = 9;
}

#[cfg(target_os = "linux")]
fn thread_denial_is_recoverable() {
    use linux_limits::*;
    unsafe {
        if getuid() == 0 {
            assert_eq!(setuid(65534), 0, "owned fixture privilege drop failed");
        }
    }
    let mut original = Limit {
        current: 0,
        maximum: 0,
    };
    assert_eq!(unsafe { getrlimit(NPROC, &mut original) }, 0);
    let denied = Limit {
        current: 0,
        maximum: original.maximum,
    };
    assert_eq!(unsafe { setrlimit(NPROC, &denied) }, 0);
    let thread = std::thread::Builder::new().spawn(|| {});
    let was_denied = thread.is_err();
    if let Ok(thread) = thread {
        thread.join().unwrap();
    }
    if !was_denied {
        assert_eq!(unsafe { setrlimit(NPROC, &original) }, 0);
        fol_testkit::skip("RLIMIT_NPROC=0 did not prevent thread spawn in this environment");
        return;
    }
    let result = capture("printf must-not-run", String::new());
    assert_eq!(unsafe { setrlimit(NPROC, &original) }, 0);
    assert_eq!(result, ["-1", "", ""]);
    assert_eq!(
        capture("printf recovered", String::new()),
        ["0", "recovered", ""]
    );
}

#[test]
fn bidirectional_run_input_preserves_all_streams_and_early_closure() {
    const CHILD: &str = "FOL_RUNTIME_INPUT_CHILD";
    if std::env::var(CHILD).as_deref() == Ok("1") {
        let input = "input:λ\n".repeat(65536);
        let result = capture("head -c 131072 /dev/zero | tr '\\000' o; head -c 131072 /dev/zero | tr '\\000' e >&2; cat", input.clone());
        assert_eq!(result.len(), 3);
        assert_eq!(result[0], "0");
        assert!(
            result[1] == format!("{}{input}", "o".repeat(131072)),
            "stdout bytes differ"
        );
        assert!(result[2] == "e".repeat(131072), "stderr bytes differ");

        let early = capture("exec 0<&-; printf closed; printf error >&2; exit 7", input);
        assert_eq!(early, ["7", "closed", "error"]);
        assert_eq!(capture("cat; printf eof", String::new()), ["0", "eof", ""]);
        let missing = run_input(
            FolStr::new("/definitely-missing/fol-input-fixture"),
            FolVec::from_items(vec![]),
            FolStr::new("unused"),
        );
        assert_eq!(
            missing
                .as_slice()
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>(),
            ["-1", "", ""]
        );
        let size: usize = std::env::var("FOL_RUNTIME_LARGE_PIPE_BYTES")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|n: &usize| (256 * 1024..=64 * 1024 * 1024).contains(n))
            .unwrap_or(8 * 1024 * 1024);
        let script = format!(
            "head -c {size} /dev/zero | tr '\\000' o; head -c {size} /dev/zero | tr '\\000' e >&2; cat"
        );
        let large = capture(&script, "i".repeat(size));
        assert_eq!(large[0], "0");
        assert_eq!(large[1].len(), 2 * size);
        assert!(large[1].as_bytes()[..size].iter().all(|&b| b == b'o'));
        assert!(large[1].as_bytes()[size..].iter().all(|&b| b == b'i'));
        assert_eq!(large[2].len(), size);
        assert!(large[2].as_bytes().iter().all(|&b| b == b'e'));
        drop(large);
        #[cfg(target_os = "linux")]
        thread_denial_is_recoverable();
        return;
    }
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "bidirectional_run_input_preserves_all_streams_and_early_closure",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .process_group(0);
    #[cfg(target_os = "linux")]
    unsafe {
        command.pre_exec(|| {
            let limit = linux_limits::Limit {
                current: 2 * 1024 * 1024 * 1024,
                maximum: 2 * 1024 * 1024 * 1024,
            };
            if linux_limits::setrlimit(linux_limits::AS, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    let timeout_secs: u64 = std::env::var("FOL_RUNTIME_INPUT_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&s: &u64| s > 0)
        .unwrap_or(30);
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "I/O fixture failed: {status}");
            break;
        }
        if Instant::now() >= deadline {
            extern "C" {
                fn kill(pid: i32, signal: i32) -> i32;
            }
            // The unreaped owned leader reserves the process-group ID.
            unsafe {
                kill(-(child.id() as i32), 9);
            }
            child.wait().unwrap();
            panic!("run_input deadlocked before draining both output streams");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
