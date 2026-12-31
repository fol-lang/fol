//! Writes a program so that it can be started at once.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// Writes a program and returns when no process has it open for writing.
///
/// A process that another thread starts at this moment holds a copy of every
/// open file until it runs its own program, and Linux refuses to start a file
/// that somebody may write.
pub fn write_program(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o777);
    options.open(path)?.write_all(bytes)?;
    wait_for_writers(&File::open(path)?);
    Ok(())
}

/// Waits until no process has the file open for writing, or for two seconds.
/// Returns whether none has.
fn wait_for_writers(file: &File) -> bool {
    const LONGEST_WAIT: Duration = Duration::from_secs(2);
    const PAUSE: Duration = Duration::from_micros(100);
    let start = Instant::now();
    while is_written(file) && start.elapsed() < LONGEST_WAIT {
        std::thread::sleep(PAUSE);
    }
    !is_written(file)
}

/// Whether some process has the file open for writing. The kernel grants a read
/// lease on a file only if none has.
#[cfg(target_os = "linux")]
fn is_written(file: &File) -> bool {
    use std::ffi::c_int;
    use std::os::fd::AsRawFd;
    const SET_LEASE: c_int = 1024;
    const READ: c_int = 0;
    const NONE: c_int = 2;
    extern "C" {
        fn fcntl(file: c_int, command: c_int, ...) -> c_int;
    }
    let lease = |kind: c_int| {
        // SAFETY: the descriptor is open, and the command takes a number.
        unsafe { fcntl(file.as_raw_fd(), SET_LEASE, kind) }
    };
    if lease(READ) == 0 {
        lease(NONE);
        return false;
    }
    io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock
}

#[cfg(not(target_os = "linux"))]
fn is_written(_: &File) -> bool {
    false
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{is_written, wait_for_writers, write_program};
    use std::fs::{File, OpenOptions};
    use std::process::Command;

    #[test]
    fn an_open_writer_is_seen() {
        let fixture = fol_testkit::TempFixture::new("publish_writer");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let path = fixture.path().join("file");
        let writer = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        assert!(is_written(&File::open(&path).unwrap()));
        drop(writer);
        assert!(wait_for_writers(&File::open(&path).unwrap()));
    }

    #[test]
    fn programs_start_while_other_threads_start_processes() {
        let fixture = fol_testkit::TempFixture::new("publish_many");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let shell = std::fs::read("/bin/sh").unwrap();
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let (shell, path) = (&shell, fixture.path().join(thread.to_string()));
                scope.spawn(move || {
                    for _ in 0..40 {
                        write_program(&path, shell).unwrap();
                        let run = Command::new(&path).args(["-c", "exit 7"]).status();
                        assert_eq!(run.unwrap().code(), Some(7));
                    }
                });
            }
        });
    }
}
