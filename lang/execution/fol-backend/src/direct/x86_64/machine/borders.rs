//! Checks where the parts of assembly files start and what fills the room
//! before them.

use super::super::emit::{inst0, inst1, label_item};
use super::place::{fill_borders, offsets};
use asma::ir::{FunctionItem, Operand};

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
