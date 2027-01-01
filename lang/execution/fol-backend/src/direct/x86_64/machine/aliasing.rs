//! Checks that an address is followed in either register of a place.

use super::code::{Aim, Arg, Base, Block, Class, Code, Fixed, Ins, Mem, Object, Op, Term, Val};
use super::code::{Cond, FIRST_VALUE, NO_VAL};
use super::passes::{hoist, may_alias, reuse, Places};
use fol_types::tables::HashMap;

const DISTANCE: Val = FIRST_VALUE;
const FIRST: Val = FIRST_VALUE + 1;
const SECOND: Val = FIRST_VALUE + 2;
const PIECE: Val = FIRST_VALUE + 3;
const LOADED: Val = FIRST_VALUE + 4;
const VALUES: usize = 8;

fn place(base: Base, index: Val, disp: i64) -> Mem {
    Mem {
        base,
        index,
        scale: 1,
        disp,
    }
}

/// The place at a distance from an address in the second register.
fn after(address: Val) -> Mem {
    place(Base::Val(DISTANCE), address, 0)
}

fn load(def: Val, mem: Mem) -> Ins {
    Ins::new(Op::Mov, 64, def, [Arg::Mem(mem), Arg::None, Arg::None])
}

fn store(mem: Mem, value: Arg) -> Ins {
    Ins::new(Op::Store, 64, NO_VAL, [Arg::Mem(mem), value, Arg::None])
}

fn lead_to(object: u32) -> Ins {
    let mem = place(Base::Object(object), NO_VAL, 0);
    Ins::new(Op::Lea, 64, PIECE, [Arg::Mem(mem), Arg::None, Arg::None])
}

/// A routine that gets a distance and two addresses, of which `lent` are lent.
fn routine(lent: u32, body: Vec<Ins>) -> Code {
    let mut entry = Ins::new(Op::Entry, 64, NO_VAL, [Arg::None; 3]);
    entry.fixed = Some(Box::new(Fixed {
        defs: vec![(0, DISTANCE), (1, FIRST), (2, SECOND)],
        ..Fixed::default()
    }));
    let object = || Object {
        size: 16,
        pinned: None,
        incoming: false,
    };
    Code {
        blocks: vec![Block {
            ins: [vec![entry], body].concat(),
            term: Term::Return,
            preds: Vec::new(),
            depth: 0,
        }],
        lent,
        records: 0,
        reaches: Vec::new(),
        returns_into: false,
        objects: vec![object(), object()],
        symbols: Vec::new(),
        inlines: HashMap::default(),
        classes: vec![Class::Gpr; VALUES],
        aim: Aim::Machine,
    }
}

fn meet(code: &Code, one: Mem, two: Mem) -> bool {
    let places = Places::new(code);
    let both = may_alias(&places, (&one, 64), (&two, 64));
    assert_eq!(both, may_alias(&places, (&two, 64), (&one, 64)));
    both
}

#[test]
fn an_address_in_the_index_reaches_its_piece() {
    let code = routine(0, vec![lead_to(0)]);
    let piece = |object| place(Base::Object(object), NO_VAL, 0);
    assert!(meet(&code, after(PIECE), piece(0)));
    assert!(meet(&code, place(Base::None, PIECE, 0), piece(0)));
    assert!(!meet(&code, after(PIECE), piece(1)));
}

#[test]
fn an_address_plus_a_loaded_number_reaches_its_piece() {
    let number = Arg::Mem(place(Base::Val(FIRST), NO_VAL, 0));
    let args = [Arg::Val(PIECE), number, Arg::None];
    let sum = Ins::new(Op::Alu(super::code::Alu::Add), 64, LOADED, args);
    let code = routine(0, vec![lead_to(0), sum]);
    let piece = place(Base::Object(0), NO_VAL, 0);
    assert!(meet(&code, place(Base::Val(LOADED), NO_VAL, 0), piece));
}

#[test]
fn an_address_in_the_index_comes_from_its_parameter() {
    let code = routine(0b110, Vec::new());
    let at = |val| place(Base::Val(val), NO_VAL, 0);
    assert!(meet(&code, after(FIRST), at(FIRST)));
    assert!(!meet(&code, after(FIRST), at(SECOND)));
}

#[test]
fn a_store_through_the_index_changes_what_a_piece_holds() {
    let piece = place(Base::Object(0), NO_VAL, 0);
    let body = vec![
        store(piece, Arg::Val(FIRST)),
        lead_to(0),
        store(after(PIECE), Arg::Val(SECOND)),
        load(LOADED, piece),
    ];
    let mut code = routine(0b010, body);
    let at = |val| place(Base::Val(val), NO_VAL, 0);
    assert!(meet(&code, at(LOADED), at(SECOND)));
    reuse(&mut code);
    let kept = code.blocks[0]
        .ins
        .iter()
        .any(|ins| *ins.args.first().unwrap() == Arg::Mem(piece) && ins.def == LOADED);
    assert!(kept, "an older value was read");
}

#[test]
fn a_load_stays_in_a_loop_that_stores_through_the_index() {
    let piece = place(Base::Object(0), NO_VAL, 0);
    let mut code = routine(0, vec![lead_to(0)]);
    code.blocks[0].term = Term::Jump(1);
    let test = [Arg::Val(LOADED), Arg::Val(FIRST), Arg::None];
    code.blocks.push(Block {
        ins: vec![
            load(LOADED, piece),
            store(after(PIECE), Arg::Val(SECOND)),
            Ins::new(Op::Cmp, 64, NO_VAL, test),
        ],
        term: Term::Branch(Cond(4), 1, 2),
        preds: vec![0, 1],
        depth: 0,
    });
    code.blocks.push(Block {
        ins: Vec::new(),
        term: Term::Return,
        preds: vec![1],
        depth: 0,
    });
    hoist(&mut code);
    assert!(code.blocks[1].ins.iter().any(|ins| ins.def == LOADED));
}
