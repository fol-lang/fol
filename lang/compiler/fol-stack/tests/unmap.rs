#![cfg(all(
    not(miri),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    target_os = "linux"
))]

use std::panic;

const MIB: usize = 1024 * 1024;

fn mapping_count() -> usize {
    std::fs::read_to_string("/proc/self/maps")
        .unwrap()
        .lines()
        .count()
}

fn round_trip(round: usize) {
    assert_eq!(fol_stack::grow(MIB, move || round), round);
    let caught =
        panic::catch_unwind(|| fol_stack::grow(MIB, || -> usize { panic::panic_any(round) }));
    assert_eq!(caught.unwrap_err().downcast_ref::<usize>(), Some(&round));
}

#[test]
fn stacks_are_unmapped_after_returning_and_after_panicking() {
    let hook = panic::take_hook();
    panic::set_hook(Box::new(|_| {}));
    round_trip(0);
    let before = mapping_count();
    for round in 1..=2_000 {
        round_trip(round);
    }
    let after = mapping_count();
    panic::set_hook(hook);
    assert!(after <= before + 8, "{before} mappings grew to {after}");
}
