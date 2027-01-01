//! Checks what may happen ahead of a test and be kept in registers.

use super::arms::choose;
use super::code::{Aim, Alu, Arg, Base, Block, Class, Code, Cond, Fixed, Ins, Mem, Object, Op};
use super::code::{Reach, Term, Val, FIRST_VALUE, NO_VAL};
use super::keep::keep;
use super::passes::{join_sums, may_alias, Places};
use fol_types::tables::HashMap;

const NUMBER: Val = FIRST_VALUE;
const LENT: Val = FIRST_VALUE + 1;
const OTHER: Val = FIRST_VALUE + 2;
const MADE: Val = FIRST_VALUE + 3;
const CHOSEN: Val = FIRST_VALUE + 4;
const VALUES: usize = 5;
const IS_EQUAL: Cond = Cond(4);

fn at(base: Base, disp: i64) -> Mem {
    Mem {
        base,
        index: NO_VAL,
        scale: 1,
        disp,
    }
}

fn ins(op: Op, def: Val, one: Arg, two: Arg) -> Ins {
    Ins::new(op, 64, def, [one, two, Arg::None])
}

fn load(def: Val, mem: Mem) -> Ins {
    ins(Op::Mov, def, Arg::Mem(mem), Arg::None)
}

fn test() -> Ins {
    ins(Op::Cmp, NO_VAL, Arg::Val(NUMBER), Arg::Imm(7))
}

fn block(ins: Vec<Ins>, term: Term, preds: &[u32]) -> Block {
    Block {
        ins,
        term,
        preds: preds.to_vec(),
        depth: 0,
    }
}

/// A routine that gets a number and two addresses, the first of which leads to
/// 16 bytes.
fn routine(steady: bool, mut blocks: Vec<Block>) -> Code {
    let mut entry = Ins::new(Op::Entry, 64, NO_VAL, [Arg::None; 3]);
    entry.fixed = Some(Box::new(Fixed {
        defs: vec![(0, NUMBER), (1, LENT), (2, OTHER)],
        ..Fixed::default()
    }));
    blocks[0].ins.insert(0, entry);
    Code {
        blocks,
        lent: 0,
        records: 0,
        reaches: vec![Reach {
            reg: 1,
            size: 16,
            steady,
        }],
        returns_into: false,
        objects: vec![Object {
            size: 8,
            pinned: None,
            incoming: false,
        }],
        symbols: Vec::new(),
        inlines: HashMap::default(),
        classes: vec![Class::Gpr; VALUES],
        aim: Aim::Machine,
    }
}

/// Whether the ways become a choice where one of them runs these instructions
/// and others run before the branch.
fn chooses(before: Vec<Ins>, arm: Vec<Ins>) -> bool {
    let mut phi = Ins::new(Op::Phi, 64, CHOSEN, [Arg::None; 3]);
    phi.fixed = Some(Box::new(Fixed {
        uses: vec![(0, NUMBER), (0, MADE)],
        ..Fixed::default()
    }));
    let mut code = routine(
        false,
        vec![
            block(before, Term::Branch(IS_EQUAL, 1, 2), &[]),
            block(arm, Term::Jump(2), &[0]),
            block(vec![phi], Term::Return, &[0, 1]),
        ],
    );
    let changed = choose(&mut code);
    let moved = |ins: &Ins| matches!(ins.op, Op::Cmov(_));
    assert_eq!(changed, code.blocks[0].ins.iter().any(moved));
    changed
}

#[test]
fn steady_memory_is_met_by_no_store_within_its_size() {
    let meets = |steady, disp| {
        let code = routine(steady, vec![block(Vec::new(), Term::Return, &[])]);
        let (one, two) = (at(Base::Val(LENT), disp), at(Base::Val(OTHER), 0));
        may_alias(&Places::new(&code), (&one, 64), (&two, 64))
    };
    assert!(!meets(true, 0));
    assert!(!meets(true, 8));
    assert!(meets(true, 16));
    assert!(meets(true, -8));
    assert!(meets(false, 0));
}

#[test]
fn only_loads_that_cannot_fault_happen_before_a_test() {
    let arm = |mem| vec![load(MADE, mem)];
    assert!(chooses(vec![test()], arm(at(Base::Val(LENT), 8))));
    assert!(chooses(vec![test()], arm(at(Base::Object(0), 0))));
    assert!(!chooses(vec![test()], arm(at(Base::Val(LENT), 16))));
    assert!(!chooses(vec![test()], arm(at(Base::Val(OTHER), 0))));
}

#[test]
fn a_load_stays_behind_a_store_that_follows_the_test() {
    let stored = [
        Arg::Mem(at(Base::Val(OTHER), 0)),
        Arg::Val(NUMBER),
        Arg::None,
    ];
    let store = Ins::new(Op::Store, 64, NO_VAL, stored);
    let arm = || vec![load(MADE, at(Base::Val(LENT), 0))];
    assert!(chooses(vec![store.clone(), test()], arm()));
    assert!(!chooses(vec![test(), store], arm()));
}

#[test]
fn only_little_work_happens_before_a_test() {
    let step = |def, from| {
        let args = (Arg::Val(from), Arg::Val(OTHER));
        ins(Op::Alu(Alu::Xor), def, args.0, args.1)
    };
    let divide = ins(Op::Mul, MADE, Arg::Val(NUMBER), Arg::Val(OTHER));
    assert!(chooses(vec![test()], vec![step(MADE, NUMBER)]));
    assert!(!chooses(vec![test()], vec![divide]));
    let long = vec![
        step(FIRST_VALUE + 5, NUMBER),
        step(FIRST_VALUE + 6, FIRST_VALUE + 5),
        step(MADE, FIRST_VALUE + 6),
    ];
    assert!(!chooses(vec![test()], long));
}

#[test]
fn sums_take_in_what_only_they_read() {
    let sum = |more: Vec<Ins>, term| {
        let mut body = vec![
            ins(Op::Shift("shl"), MADE, Arg::Val(NUMBER), Arg::Imm(3)),
            ins(Op::Alu(Alu::Add), CHOSEN, Arg::Val(MADE), Arg::Val(OTHER)),
        ];
        body.extend(more);
        let ends = block(Vec::new(), Term::Return, &[0]);
        let mut code = routine(false, vec![block(body, term, &[]), ends.clone(), ends]);
        join_sums(&mut code);
        code.blocks[0].ins[2].clone()
    };
    let joined = sum(Vec::new(), Term::Return);
    let whole = Mem {
        base: Base::Val(OTHER),
        index: NUMBER,
        scale: 8,
        disp: 0,
    };
    assert_eq!((joined.op, joined.args[0]), (Op::Lea, Arg::Mem(whole)));
    let store = [Arg::Mem(at(Base::Object(0), 0)), Arg::Val(MADE), Arg::None];
    let store = Ins::new(Op::Store, 64, NO_VAL, store);
    assert_eq!(sum(vec![store], Term::Return).op, Op::Alu(Alu::Add));
    let faults = Term::Branch(Cond(0), 1, 2);
    assert_eq!(sum(Vec::new(), faults).op, Op::Alu(Alu::Add));
}

/// Whether a loop with the given instructions gets its place in the frame in a
/// register, and which one.
fn kept(body: Vec<Ins>, taken: &[u8]) -> Option<u8> {
    let mut rounds = vec![load(MADE, at(Base::Object(0), 0))];
    rounds.extend(body);
    rounds.push(test());
    let mut code = routine(
        false,
        vec![
            block(Vec::new(), Term::Jump(1), &[]),
            block(rounds, Term::Branch(IS_EQUAL, 1, 2), &[0, 1]),
            block(Vec::new(), Term::Return, &[1]),
        ],
    );
    let mut homes: Vec<u8> = (0..FIRST_VALUE as u8).collect();
    homes.extend(taken);
    code.classes.resize(taken.len(), Class::Gpr);
    keep(&mut code, &mut homes, &[1.0, 9.0, 1.0], 0);
    let last = code.blocks[0].ins.last()?;
    let slot = Arg::Mem(at(Base::Object(0), 0));
    (last.args[0] == slot).then(|| homes[last.def as usize])
}

#[test]
fn loops_find_what_they_read_in_free_registers() {
    let found = kept(Vec::new(), &[0, 1, 2, 6, 7]).expect("a register");
    assert!(![0, 1, 2, 4, 6].contains(&found), "{found}");
    let args = [Arg::Mem(at(Base::Object(0), 0)), Arg::Val(MADE), Arg::None];
    let store = Ins::new(Op::Store, 64, NO_VAL, args);
    assert_eq!(kept(vec![store], &[0, 1, 2, 6, 7]), None);
    let mut call = Ins::new(Op::Call, 64, NO_VAL, [Arg::None; 3]);
    call.fixed = Some(Box::new(Fixed {
        clobbers: super::code::CALL_CLOBBERS,
        ..Fixed::default()
    }));
    assert_eq!(kept(vec![call], &[0, 1, 2, 6, 7]), None);
}
