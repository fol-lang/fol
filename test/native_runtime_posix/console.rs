//! Output from several threads and the ways a process ends.

use crate::{Api, Case};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::sync::{Barrier, OnceLock};
use std::time::Duration;

scenarios! { "posix_console": crowded_output caught_faults }

extern "C" {
    fn atexit(handler: extern "C" fn()) -> c_int;
    fn fdopen(fd: c_int, mode: *const c_char) -> *mut c_void;
    fn fputs(text: *const c_char, stream: *mut c_void) -> c_int;
}

/// The runtime under test, for handlers that take no arguments.
static API: OnceLock<Api> = OnceLock::new();

pub const ENDINGS: &[(&str, crate::Scenario)] = &[
    ("handlers_message", |c| {
        prepare(c);
        (c.api.fol_rt_panic_msg)(b"stop".as_ptr(), 4)
    }),
    ("handlers_unwrap", |c| {
        prepare(c);
        (c.api.fol_rt_panic_unwrap)()
    }),
    ("handlers_exit", |c| {
        prepare(c);
        (c.api.fol_rt_exit_process)(4)
    }),
    ("handlers_missing", |c| {
        prepare(c);
        (c.api.fol_rt_entry_arg_bool)(u64::MAX);
    }),
    ("handlers_invalid", |c| {
        prepare(c);
        name_program(c);
        (c.api.fol_rt_entry_arg_bool)(0);
    }),
    ("handlers_closed_pipe", |c| {
        prepare(c);
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        unsafe { crate::dup2(writer.as_raw_fd(), 1) };
        echo(&c.api, b"nobody reads this");
    }),
    ("handlers_retained", |c| {
        prepare(c);
        crate::system::lose(c, b"kept for the end\n");
        crate::system::lose(c, b"<and this>");
        (c.api.fol_rt_panic_msg)(b"stop".as_ptr(), 4)
    }),
    ("handlers_unbuffered", |c| {
        let _ = API.set(c.api);
        unsafe { atexit(lose_and_print) };
        (c.api.fol_rt_exit_process)(5)
    }),
    ("handlers_blocked_writer", |c| {
        prepare(c);
        let (reader, writer) = std::io::pipe().expect("pipe");
        unsafe { crate::dup2(writer.as_raw_fd(), 1) };
        let api = c.api;
        std::thread::spawn(move || echo(&api, &vec![b'b'; 200_000]));
        std::thread::sleep(Duration::from_millis(100));
        std::mem::forget(reader);
        (c.api.fol_rt_exit_process)(6)
    }),
    ("crowd_messages", |c| {
        crowd(c, |a, index| {
            let text = vec![b'a' + index; 3000];
            (a.fol_rt_panic_msg)(text.as_ptr(), 3000)
        })
    }),
    ("crowd_unwraps", |c| {
        crowd(c, |a, _| (a.fol_rt_panic_unwrap)())
    }),
    ("crowd_usage_missing", |c| {
        crowd(c, |a, _| {
            (a.fol_rt_entry_arg_bool)(77);
        })
    }),
    ("crowd_usage_invalid", |c| {
        name_program(c);
        crowd(c, |a, _| {
            (a.fol_rt_entry_arg_bool)(0);
        })
    }),
    ("crowd_exits", |c| {
        crowd(c, |a, _| (a.fol_rt_exit_process)(9))
    }),
];

fn echo(a: &Api, text: &[u8]) {
    (a.fol_rt_echo_str)(text.as_ptr(), text.len() as u64);
}

fn warn(a: &Api, text: &[u8]) {
    (a.fol_rt_eprintln_str)(text.as_ptr(), text.len() as u64);
}

/// Gives the runtime a command line whose argument is no boolean.
fn name_program(c: &Case) {
    static WORDS: [&CStr; 2] = [c"program", c"maybe"];
    let words = Box::leak(Box::new(WORDS.map(CStr::as_ptr)));
    (c.api.fol_rt_init_args)(2, words.as_ptr());
}

/// Installs exit handlers and leaves text in a buffer of the C library.
fn prepare(c: &Case) {
    let _ = API.set(c.api);
    unsafe {
        assert_eq!(atexit(print_last), 0);
        assert_eq!(atexit(print_first), 0);
        let stream = fdopen(crate::dup(2), c"w".as_ptr());
        fputs(c"text the C library buffered\n".as_ptr(), stream);
    }
}

extern "C" fn print_first() {
    let a = API.get().expect("runtime");
    warn(a, b"the first handler ran");
}

extern "C" fn print_last() {
    let a = API.get().expect("runtime");
    warn(a, b"the last handler ran");
    if std::fs::read_link("/proc/self/fd/1").is_ok_and(|path| path.is_absolute()) {
        echo(a, b"printed by a handler");
        (a.fol_rt_write_str)(b"without an end".as_ptr(), 14);
    }
}

extern "C" fn lose_and_print() {
    let a = API.get().expect("runtime");
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .expect("full device");
    let old = unsafe { crate::dup(1) };
    unsafe { crate::dup2(full.as_raw_fd(), 1) };
    (a.fol_rt_write_str)(b"lost for good".as_ptr(), 13);
    unsafe { crate::dup2(old, 1) };
    echo(a, b"printed at once");
}

extern "C" fn linger() {
    std::thread::sleep(Duration::from_millis(300));
    warn(API.get().expect("runtime"), b"the handler ran");
}

/// Ends the process from eight threads at once, leaving time for each of them.
fn crowd(c: &Case, end: fn(&Api, u8)) {
    let _ = API.set(c.api);
    unsafe { atexit(linger) };
    let start = Barrier::new(8);
    std::thread::scope(|scope| {
        for index in 0..8 {
            let (api, start) = (c.api, &start);
            scope.spawn(move || {
                start.wait();
                end(&api, index);
            });
        }
    });
}

/// Four threads print long lines to a slowly read pipe on both streams.
fn crowded_output(c: &Case) {
    let a = &c.api;
    let echo_line: fn(&Api, &[u8]) = |a, line| echo(a, &line[..line.len() - 1]);
    let write_line: fn(&Api, &[u8]) =
        |a, line| (a.fol_rt_write_str)(line.as_ptr(), line.len() as u64);
    let warn_line: fn(&Api, &[u8]) = |a, line| warn(a, &line[..line.len() - 1]);
    let write_err: fn(&Api, &[u8]) =
        |a, line| (a.fol_rt_write_err_str)(line.as_ptr(), line.len() as u64);
    for (fd, first, second) in [(1, echo_line, write_line), (2, warn_line, write_err)] {
        let old = unsafe { crate::dup(fd) };
        let (mut reader, writer) = std::io::pipe().expect("pipe");
        unsafe { crate::dup2(writer.as_raw_fd(), fd) };
        drop(writer);
        let received = std::thread::scope(|scope| {
            let received = scope.spawn(move || {
                let mut all = Vec::new();
                let mut chunk = [0; 3000];
                loop {
                    let count = reader.read(&mut chunk).expect("read");
                    if count == 0 {
                        return all;
                    }
                    all.extend_from_slice(&chunk[..count]);
                    std::thread::sleep(Duration::from_micros(20));
                }
            });
            let writers: Vec<_> = (0..4)
                .map(|index| {
                    scope.spawn(move || {
                        for turn in 0..200 {
                            let length = 5000 + turn * 40;
                            let mut line = vec![b'a' + index; length];
                            line.push(b'\n');
                            [first, second][turn % 2](a, &line);
                        }
                    })
                })
                .collect();
            for writer in writers {
                writer.join().expect("writer");
            }
            unsafe { crate::dup2(old, fd) };
            unsafe { crate::close(old) };
            received.join().expect("reader")
        });
        let mut lines: Vec<(u8, usize)> = Vec::new();
        let mut damaged = 0;
        for line in received
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            if line.iter().any(|byte| *byte != line[0]) {
                damaged += 1;
            }
            lines.push((line[0], line.len()));
        }
        c.note("received", received.len());
        c.note("damaged", damaged);
        assert_eq!(damaged, 0, "lines of several threads are mixed");
        lines.sort_unstable();
        c.note("lines", lines);
    }
    for index in 0..4 {
        c.note("done", index);
    }
}

extern "C" fn fail(context: *mut u8) {
    let a = unsafe { &*context.cast::<Api>() };
    echo(a, b"before the fault");
    (a.fol_rt_panic_msg)(b"caught".as_ptr(), 6)
}

/// A caught fault leaves both streams usable, also for other threads.
fn caught_faults(c: &Case) {
    let a = &c.api;
    for turn in 0..3 {
        let context = std::ptr::from_ref(a).cast_mut().cast();
        c.note("completed", (a.fol_rt_logic_attempt)(fail, context));
        echo(a, b"after the fault");
        warn(a, b"after the fault");
        std::thread::scope(|scope| {
            scope.spawn(|| {
                echo(a, b"from a thread");
                warn(a, b"from a thread");
            });
        });
        c.note("turn", turn);
    }
}
