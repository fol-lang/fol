use std::{
    io::{BufRead, BufReader, Write},
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

struct OwnedGroup(Child);

impl Drop for OwnedGroup {
    fn drop(&mut self) {
        extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        // The unreaped leader reserves the owned process-group identifier.
        unsafe { kill(-(self.0.id() as i32), 9) };
        self.0.wait().unwrap();
    }
}

pub fn bounded(name: &str, seconds: u64, exercise: fn()) {
    if std::env::var("FOL_CHILD_LIFECYCLE").as_deref() == Ok(name) {
        let outcome = std::panic::catch_unwind(exercise);
        println!("LIFECYCLE_RESULT={}", outcome.is_ok());
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }
    let mut child = OwnedGroup(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("FOL_CHILD_LIFECYCLE", name)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    let stdout = child.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let line = line.unwrap();
            if let Some(result) = line.strip_prefix("LIFECYCLE_RESULT=") {
                tx.send(result == "true").unwrap();
                return;
            }
        }
    });
    let outcome = rx.recv_timeout(Duration::from_secs(seconds));
    drop(child);
    reader.join().unwrap();
    assert_eq!(outcome, Ok(true), "bounded child lifecycle failure");
}
