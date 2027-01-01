//! Checks which tests for zero become one, and what early loads tell.

use super::code::{Aim, Alu, Arg, Base, Block, Class, Code, Cond, Fixed, Ins, Mem, Object, Op};
use super::code::{Reach, Term, Val, FIRST_VALUE, NO_VAL};
use super::passes::reuse;
use super::region::Kind;
use super::unite::unite;
use fol_types::tables::HashMap;

const ONE: Val = FIRST_VALUE;
const LENT: Val = FIRST_VALUE + 1;
const TWO: Val = FIRST_VALUE + 2;
const FIRST: Val = FIRST_VALUE + 3;
const SECOND: Val = FIRST_VALUE + 4;
const FOUND: Val = FIRST_VALUE + 5;

/// Loads a byte that lies at a place.
fn byte(def: Val, base: Base, disp: i64, kind: Kind) -> Ins {
    let place = Mem {
        base,
        index: NO_VAL,
        scale: 1,
        disp,
    };
    let mut load = Ins::new(Op::Zext, 32, def, [Arg::Mem(place), Arg::None, Arg::None]);
    load.from = 8;
    load.kind = kind;
    load
}

fn test(val: Val, bits: u16) -> Ins {
    Ins::new(
        Op::Test,
        bits,
        NO_VAL,
        [Arg::Val(val), Arg::Val(val), Arg::None],
    )
}

/// A routine that gets two numbers and the address of 16 bytes. Its first two
/// blocks test for zero, the first way out of both leads to one block, and
/// that block reads one of the given values.
fn routine(tests: [Vec<Ins>; 2], cond: Cond, read: [Val; 2]) -> Code {
    let mut entry = Ins::new(Op::Entry, 64, NO_VAL, [Arg::None; 3]);
    entry.fixed = Some(Box::new(Fixed {
        defs: vec![(0, ONE), (1, LENT), (2, TWO)],
        ..Fixed::default()
    }));
    let mut phi = Ins::new(Op::Phi, 64, FOUND, [Arg::None; 3]);
    phi.fixed = Some(Box::new(Fixed {
        uses: read.map(|val| (0, val)).to_vec(),
        ..Fixed::default()
    }));
    let [mut first, second] = tests;
    first.insert(0, entry);
    let block = |ins, term, preds: &[u32]| Block {
        ins,
        term,
        preds: preds.to_vec(),
        depth: 0,
    };
    Code {
        blocks: vec![
            block(first, Term::Branch(cond, 2, 1), &[]),
            block(second, Term::Branch(cond, 2, 3), &[0]),
            block(vec![phi], Term::Return, &[0, 1]),
            block(Vec::new(), Term::Return, &[1]),
        ],
        lent: 0,
        records: 0,
        reaches: vec![Reach {
            reg: 1,
            size: 16,
            steady: false,
        }],
        returns_into: false,
        objects: vec![Object {
            size: 8,
            pinned: None,
            incoming: false,
        }],
        symbols: Vec::new(),
        inlines: HashMap::default(),
        classes: vec![Class::Gpr; 6],
        aim: Aim::Machine,
    }
}

/// How the tests of a routine are joined, if they are.
fn joined(mut code: Code) -> Option<Alu> {
    let changed = unite(&mut code);
    let last = code.blocks[0].ins.last().expect("a test").op;
    let Op::Alu(kind) = last else {
        assert!(!changed);
        return None;
    };
    assert!(changed);
    let Term::Branch(_, some, none) = code.blocks[0].term else {
        panic!("no branch behind the joined tests");
    };
    let holds = [some, none].map(|to| code.blocks[to as usize].ins.len());
    assert_eq!(holds, [1, 0]);
    Some(kind)
}

fn numbers(cond: Cond, read: [Val; 2]) -> Code {
    routine([vec![test(ONE, 64)], vec![test(TWO, 64)]], cond, read)
}

fn bytes(cond: Cond, kind: Kind, disp: i64) -> Code {
    let lent = Base::Val(LENT);
    let first = vec![byte(FIRST, lent, 0, kind), test(FIRST, 8)];
    let second = vec![byte(SECOND, lent, disp, kind), test(SECOND, 8)];
    routine([first, second], cond, [ONE, ONE])
}

#[test]
fn numbers_other_than_zero_are_found_at_once() {
    assert!(joined(numbers(Cond::NE, [ONE, ONE])) == Some(Alu::Or));
    assert!(joined(numbers(Cond::NE, [ONE, TWO])).is_none());
    assert!(joined(numbers(Cond::E, [ONE, ONE])).is_none());
}

#[test]
fn only_truths_are_both_set_at_once() {
    assert!(joined(bytes(Cond::E, Kind::Truth, 8)) == Some(Alu::And));
    assert!(joined(bytes(Cond::E, Kind::Unknown, 8)).is_none());
    assert!(joined(bytes(Cond::NE, Kind::Unknown, 8)) == Some(Alu::Or));
}

#[test]
fn a_load_that_may_fault_waits_for_the_first_test() {
    assert!(joined(bytes(Cond::NE, Kind::Truth, 15)) == Some(Alu::Or));
    assert!(joined(bytes(Cond::NE, Kind::Truth, 16)).is_none());
}

#[test]
fn an_early_load_that_others_share_tells_nothing() {
    let kind_after = |other| {
        let slot = Base::Object(0);
        let loads = vec![
            byte(FIRST, slot, 0, Kind::Truth.early()),
            byte(SECOND, slot, 0, other),
            test(SECOND, 8),
        ];
        let mut code = routine([loads, vec![test(FIRST, 8)]], Cond::NE, [ONE, ONE]);
        assert!(reuse(&mut code));
        let mut loads = code.blocks[0].ins.iter().filter(|ins| ins.def == FIRST);
        loads.next().expect("the first load").kind
    };
    assert!(kind_after(Kind::Truth).is_truth());
    assert!(kind_after(Kind::Unknown) == Kind::Unknown);
}
