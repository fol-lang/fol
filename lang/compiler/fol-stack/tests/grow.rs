#![cfg(all(
    not(miri),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]

use std::cell::Cell;
use std::hint::black_box;
use std::panic;
use std::thread;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

#[derive(Debug, PartialEq)]
struct Payload(u32);

fn deep(depth: usize) -> usize {
    fol_stack::maybe_grow(32 * KIB, 256 * KIB, || {
        let frame = black_box([0u8; 512]);
        let below = if depth == 0 { 0 } else { deep(depth - 1) + 1 };
        below + usize::from(black_box(frame)[0])
    })
}

#[test]
fn recursion_runs_far_deeper_than_a_256_kib_thread_stack() {
    let depth = 20_000;
    let result = thread::Builder::new()
        .stack_size(256 * KIB)
        .spawn(move || deep(depth))
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(result, depth);
}

#[test]
fn nested_grows_measure_their_own_stack_and_restore_the_outer_one() {
    let before = fol_stack::remaining_stack().expect("the thread's stack limit is known");
    let (outer, inner, outer_again) = fol_stack::grow(MIB, || {
        let outer = fol_stack::remaining_stack().unwrap();
        let inner = fol_stack::grow(256 * KIB, || fol_stack::remaining_stack().unwrap());
        (outer, inner, fol_stack::remaining_stack().unwrap())
    });
    let after = fol_stack::remaining_stack().unwrap();
    assert!(
        outer <= MIB && outer > MIB - 64 * KIB,
        "outer stack: {outer}"
    );
    assert!(
        inner <= 256 * KIB && inner > 192 * KIB,
        "inner stack: {inner}"
    );
    assert!(
        outer_again.abs_diff(outer) < 16 * KIB,
        "{outer} then {outer_again}"
    );
    assert!(after.abs_diff(before) < 16 * KIB, "{before} then {after}");
}

#[test]
fn panics_resume_in_the_caller_with_their_payload() {
    let before = fol_stack::remaining_stack().unwrap();
    let typed = panic::catch_unwind(|| {
        fol_stack::grow(64 * KIB, || -> u32 { panic::panic_any(Payload(41)) })
    })
    .unwrap_err();
    assert_eq!(typed.downcast_ref::<Payload>(), Some(&Payload(41)));
    let formatted = panic::catch_unwind(|| {
        fol_stack::grow(64 * KIB, || -> u32 { panic!("deep {}", black_box(7)) })
    })
    .unwrap_err();
    assert_eq!(
        formatted.downcast_ref::<String>().map(String::as_str),
        Some("deep 7")
    );
    let after = fol_stack::remaining_stack().unwrap();
    assert!(after.abs_diff(before) < 16 * KIB, "{before} then {after}");
}

fn fall(depth: usize) -> usize {
    fol_stack::maybe_grow(32 * KIB, 128 * KIB, || {
        let _frame = black_box([0u8; 512]);
        if depth == 0 {
            panic::panic_any(Payload(7))
        } else {
            fall(depth - 1) + 1
        }
    })
}

#[test]
fn a_panic_unwinds_through_every_nested_stack() {
    let caught = thread::Builder::new()
        .stack_size(128 * KIB)
        .spawn(|| panic::catch_unwind(|| fall(5_000)))
        .unwrap()
        .join()
        .unwrap()
        .unwrap_err();
    assert_eq!(caught.downcast_ref::<Payload>(), Some(&Payload(7)));
}

#[test]
fn values_move_in_and_out_of_a_grown_stack() {
    let words = [String::from("alpha"), String::from("beta")];
    assert_eq!(
        fol_stack::grow(64 * KIB, move || words.join("+")),
        "alpha+beta"
    );
    let large = fol_stack::grow(64 * KIB, || [7u64; 512]);
    assert!(large.iter().all(|&value| value == 7));
    let mut counter = 0;
    fol_stack::grow(64 * KIB, || counter += 5);
    assert_eq!(counter, 5);
    let in_place = fol_stack::maybe_grow(0, 64 * KIB, || vec![1, 2, 3]);
    let switched = fol_stack::maybe_grow(usize::MAX, 64 * KIB, || vec![1, 2, 3]);
    assert_eq!(in_place, switched);
}

#[test]
fn threads_grow_their_own_stacks_in_parallel() {
    let workers = (0..16)
        .map(|index| {
            thread::Builder::new()
                .stack_size(128 * KIB)
                .spawn(move || {
                    let limited = fol_stack::remaining_stack().is_some_and(|left| left < MIB);
                    (limited, deep(4_000 + index))
                })
                .unwrap()
        })
        .collect::<Vec<_>>();
    for (index, worker) in workers.into_iter().enumerate() {
        let (limited, result) = worker.join().unwrap();
        assert!(limited, "worker {index} measured its own small stack");
        assert_eq!(result, 4_000 + index);
    }
}

#[inline(never)]
fn runs_in_place(margin: isize) -> bool {
    let remaining = fol_stack::remaining_stack().unwrap();
    let red_zone = remaining.checked_add_signed(margin).unwrap();
    let inside = fol_stack::maybe_grow(red_zone, 4 * MIB, || fol_stack::remaining_stack().unwrap());
    inside <= remaining
}

#[test]
fn the_red_zone_boundary_decides_whether_to_switch() {
    thread::Builder::new()
        .stack_size(512 * KIB)
        .spawn(|| {
            assert!(runs_in_place(-(64 * KIB as isize)));
            assert!(
                runs_in_place(0),
                "exactly the remaining stack runs in place"
            );
            assert!(!runs_in_place(1), "one byte more switches");
            assert!(!runs_in_place(64 * KIB as isize));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn the_callback_runs_on_the_calling_thread() {
    thread_local!(static MARK: Cell<u32> = const { Cell::new(0) });
    MARK.with(|mark| mark.set(42));
    let caller = thread::current().id();
    let (callee, mark) =
        fol_stack::grow(64 * KIB, || (thread::current().id(), MARK.with(Cell::get)));
    assert_eq!(callee, caller);
    assert_eq!(mark, 42);
}

#[repr(align(16))]
struct Aligned([u8; 16]);

#[inline(never)]
fn aligned_local_address() -> usize {
    let value = black_box(Aligned([1; 16]));
    assert_eq!(black_box(&value).0, [1; 16]);
    std::ptr::addr_of!(value) as usize
}

#[test]
fn frames_on_a_grown_stack_keep_16_byte_alignment() {
    let addresses = fol_stack::grow(64 * KIB, || {
        [
            aligned_local_address(),
            fol_stack::grow(64 * KIB, aligned_local_address),
        ]
    });
    for address in addresses {
        assert_eq!(address % 16, 0, "{address:#x}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_grown_stack_sits_directly_above_an_inaccessible_guard_page() {
    let (local, maps) = fol_stack::grow(256 * KIB, || {
        let local = black_box(0u8);
        (
            std::ptr::addr_of!(local) as usize,
            std::fs::read_to_string("/proc/self/maps").unwrap(),
        )
    });
    let regions = maps
        .lines()
        .map(|line| {
            let mut fields = line.split_whitespace();
            let (start, end) = fields.next().unwrap().split_once('-').unwrap();
            (
                usize::from_str_radix(start, 16).unwrap(),
                usize::from_str_radix(end, 16).unwrap(),
                fields.next().unwrap().to_string(),
            )
        })
        .collect::<Vec<_>>();
    let index = regions
        .iter()
        .position(|(start, end, _)| (*start..*end).contains(&local))
        .expect("the grown stack is mapped");
    let (start, _, permissions) = &regions[index];
    assert!(
        permissions.starts_with("rw"),
        "stack mapping: {permissions}"
    );
    let (guard_start, guard_end, guard_permissions) = &regions[index - 1];
    assert_eq!(
        guard_end, start,
        "the guard page is directly below the stack"
    );
    assert!(
        guard_permissions.starts_with("---"),
        "guard: {guard_permissions}"
    );
    assert!(guard_end - guard_start >= 4 * KIB);
}

#[inline(never)]
fn overflow(depth: usize) -> usize {
    let frame = black_box([depth as u8; 1024]);
    if depth == usize::MAX {
        return 0;
    }
    overflow(depth + 1) + usize::from(black_box(frame)[0])
}

#[test]
fn overflowing_a_grown_stack_faults_on_its_guard_page() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};

    const SIGSEGV: i32 = 11;
    #[cfg(target_os = "linux")]
    const SIGBUS: i32 = 7;
    #[cfg(target_os = "macos")]
    const SIGBUS: i32 = 10;

    if std::env::var_os("FOL_STACK_OVERFLOW_CHILD").is_some() {
        fol_stack::grow(64 * KIB, || overflow(0));
        return;
    }
    let status = Command::new("sh")
        .args(["-c", "ulimit -c 0; exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "overflowing_a_grown_stack_faults_on_its_guard_page",
            "--test-threads=1",
        ])
        .env("FOL_STACK_OVERFLOW_CHILD", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(
        matches!(status.signal(), Some(SIGSEGV | SIGBUS)),
        "the overflow should fault on the guard page: {status:?}"
    );
}
