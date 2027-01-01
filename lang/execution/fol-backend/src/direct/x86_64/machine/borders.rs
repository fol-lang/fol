//! Checks where the parts of assembly files start and what fills the room
//! before them, and that jumps into tables stay whole.

use super::super::emit::{inst0, inst1, inst2, label_item, reg64, RAX, RCX};
use super::place::{fill_borders, offsets, spread_jumps};
use asma::ir::{FunctionItem, MemAddr, Operand};

const WAY: i64 = 32;

/// Code with jumps over parts of the given lengths, each of which starts at a
/// border.
fn parts(lengths: &[usize]) -> Vec<FunctionItem> {
    let mut items = Vec::new();
    for at in 0..lengths.len() {
        let end = Operand::Label("end".to_string());
        items.extend([inst1("jmp", end), inst0("nop")]);
        items.extend((0..at % 5).map(|_| inst0("ret")));
    }
    for (at, &length) in lengths.iter().enumerate() {
        items.push(FunctionItem::Align {
            bytes: WAY as u64,
            span: None,
        });
        items.push(label_item(format!("part_{at}")));
        items.extend((0..length).map(|_| inst0("ret")));
    }
    items.push(label_item("end".to_string()));
    items
}

#[test]
fn parts_start_at_borders_behind_few_instructions() {
    for lengths in [&[1, 2, 3][..], &[31, 32, 33], &[90, 1, 60, 5, 120, 7]] {
        let mut items = parts(lengths);
        fill_borders(&mut items);
        let labels: Vec<String> = (0..lengths.len()).map(|at| format!("part_{at}")).collect();
        let (items, places) = offsets(items, labels.iter()).expect("places");
        assert!(places.iter().all(|place| place % WAY == 0), "{places:?}");
        let function = super::super::make_asma_function("parts".to_string(), false, items);
        let bytes = asma::arch::assemble_function(&function)
            .expect("code")
            .bytes;
        assert!(!bytes.windows(2).any(|pair| pair == [0x90, 0x90]));
    }
}

/// A jump into the table behind it, which is found by its distance.
fn table_jump() -> Vec<FunctionItem> {
    let reg = |reg| Operand::Reg(reg64(reg));
    let near = MemAddr {
        disp: 9,
        rip_relative: true,
        ..MemAddr::default()
    };
    let place = MemAddr {
        size_hint: Some(32),
        base: Some(reg64(RAX)),
        index: Some(reg64(RCX)),
        scale: 4,
        ..MemAddr::default()
    };
    vec![
        inst2("lea", reg(RAX), Operand::Mem(near)),
        inst2("movsxd", reg(RCX), Operand::Mem(place)),
        inst2("add", reg(RAX), reg(RCX)),
        inst1("jmp", reg(RAX)),
    ]
}

#[test]
fn nothing_comes_between_a_jump_and_its_table() {
    let function = |items| {
        let function = super::super::make_asma_function("jump".to_string(), false, items);
        asma::arch::assemble_function(&function)
            .expect("code")
            .bytes
    };
    let whole = function(table_jump());
    for before in 0..2 * WAY as usize {
        let mut items: Vec<FunctionItem> = (0..before).map(|_| inst0("ret")).collect();
        items.extend(table_jump());
        let part = before..items.len();
        let (items, _) = spread_jumps(items, &[part]).expect("code");
        let bytes = function(items);
        assert!(bytes.ends_with(&whole), "{before}: {bytes:02x?}");
        let start = bytes.len() - 2;
        assert_eq!(start / WAY as usize, bytes.len() / WAY as usize, "{before}");
    }
}
