//! Calls between translated code and C on 64-bit RISC-V.
//!
//! Translated code passes values as C does on x86-64, in registers that are the
//! same for the first six integers and for all numbers. An adapter moves the
//! others: it copies each value into its frame, and from there to where the
//! callee looks for it.

use super::boundary::{stacked_first, sysv, sysv_result_register};
use super::boundary::{Allocator, CShape, CValue, Convention, Images, Passing, Piece, Place};
use std::fmt::Write as _;

macro_rules! put {
    ($out:expr, $($arg:tt)*) => {{
        $out.push_str("    ");
        let _ = writeln!($out, $($arg)*);
    }};
}

/// The registers of the first integer and the first number.
const GENERAL: u8 = 10;
const VECTOR: u8 = 10;
/// The registers that C functions keep.
const KEPT: [&str; 12] = [
    "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11",
];

/// The parts of a value that go into registers of their own kind: one or two
/// numbers, or a number and an integer.
fn apart(value: &CValue) -> Option<Vec<Piece>> {
    let mut parts = value.parts.clone();
    parts.sort_by_key(|part| part.offset);
    parts.dedup_by_key(|part| part.offset);
    let floats = parts.iter().filter(|part| part.float).count();
    let is_apart = value.size <= 16 && matches!((parts.len(), floats), (1, 1) | (2, 1..=2));
    is_apart.then(|| {
        let piece = |part: &super::boundary::CPart| Piece {
            place: if part.float {
                Place::Vector(0)
            } else {
                Place::General(0)
            },
            offset: part.offset,
            bytes: part.bytes,
        };
        parts.iter().map(piece).collect()
    })
}

/// Gives the parts of a value the next registers of their kinds, if there are
/// enough.
fn in_registers(value: &CValue, free: &mut Allocator) -> Option<Vec<Piece>> {
    let mut pieces = apart(value)?;
    let is_vector = |piece: &&Piece| matches!(piece.place, Place::Vector(_));
    let vectors = pieces.iter().filter(is_vector).count() as u8;
    let general = pieces.len() as u8 - vectors;
    if free.vector + vectors > 8 || free.general + general > free.general_limit {
        return None;
    }
    for piece in &mut pieces {
        piece.place = match piece.place {
            Place::Vector(_) => free.next_vector(),
            _ => free.next_general(),
        };
    }
    Some(pieces)
}

/// How many bytes of a word of a value count. C wants a small integer with its
/// sign in the whole register, and it comes with that in the lower half.
fn word_bytes(value: &CValue) -> u64 {
    if value.aggregate || value.size > 4 {
        8
    } else {
        4
    }
}

fn lp64d(shape: &CShape) -> Convention {
    let mut free = Allocator::new(8);
    let result = match &shape.result {
        Some(value) if value.size > 16 => None,
        Some(value) => {
            let mut results = Allocator::new(2);
            let words = |free: &mut Allocator| {
                let word = |at: u64| Piece {
                    place: free.next_general(),
                    offset: at * 8,
                    bytes: word_bytes(value),
                };
                (0..value.words()).map(word).collect()
            };
            Some(in_registers(value, &mut results).unwrap_or_else(|| words(&mut results)))
        }
        None => Some(Vec::new()),
    };
    if result.is_none() {
        free.next_general();
    }
    let next = |free: &mut Allocator| match free.general < free.general_limit {
        true => free.next_general(),
        false => free.on_stack(&CValue::int(), 8)[0].place,
    };
    let params = shape.params.iter().map(|value| {
        if let Some(pieces) = in_registers(value, &mut free) {
            return Passing::Pieces(pieces);
        }
        if value.size > 16 {
            return Passing::Pointer(next(&mut free));
        }
        // An aligned value on the stack starts at an even word.
        if value.align >= 16 && free.general == free.general_limit {
            free.stack = free.stack.next_multiple_of(16);
        }
        let word = |at: u64| Piece {
            place: next(&mut free),
            offset: at * 8,
            bytes: word_bytes(value),
        };
        Passing::Pieces((0..value.words()).map(word).collect())
    });
    let params = params.collect();
    Convention {
        params,
        result,
        stack: free.stack.next_multiple_of(16),
    }
}

/// Whether a call of this shape needs no adapter. C wants integers of 32 bits with
/// their sign above.
pub fn is_plain(shape: &CShape) -> bool {
    let from = sysv(shape);
    let is_scalar = |value: &CValue| !value.aggregate;
    let is_whole = |value: &CValue| value.parts.iter().all(|part| part.float || part.bytes == 8);
    shape.params.iter().chain(&shape.result).all(is_scalar)
        && shape.params.iter().all(is_whole)
        && from.stack == 0
        && from.params == lp64d(shape).params
}

/// The place of an access at base + at, by way of t6 when the offset is large.
fn place(out: &mut String, base: &str, at: u64) -> String {
    if at < 2048 {
        return format!("{at}({base})");
    }
    put!(out, "li t6, {at}");
    put!(out, "add t6, t6, {base}");
    "0(t6)".to_string()
}

fn access(out: &mut String, action: &str, register: &str, base: &str, at: u64) {
    let place = place(out, base, at);
    put!(out, "{action} {register}, {place}");
}

fn move_stack(out: &mut String, by: i64) {
    if (-2048..2048).contains(&by) {
        put!(out, "addi sp, sp, {by}");
    } else {
        put!(out, "li t6, {by}");
        put!(out, "add sp, sp, t6");
    }
}

/// Sets a register to sp + at.
fn point(out: &mut String, to: &str, at: u64) {
    put!(out, "li {to}, {at}");
    put!(out, "add {to}, {to}, sp");
}

/// Stores a piece into the copy of its value. Stacked pieces are read above
/// sp + stack.
fn keep(out: &mut String, piece: Piece, image: u64, stack: u64) {
    let at = image + piece.offset;
    match piece.place {
        Place::General(id) => access(out, "sd", &format!("x{}", GENERAL + id), "sp", at),
        Place::Vector(id) => {
            let word = if piece.bytes == 4 { "fsw" } else { "fsd" };
            access(out, word, &format!("f{}", VECTOR + id), "sp", at);
        }
        Place::Stack(from) => {
            access(out, "ld", "t0", "sp", stack + from);
            access(out, "sd", "t0", "sp", at);
        }
    }
}

/// Stores pieces into the copies of their values. The register of an integer is
/// stored whole, so a number beside it follows.
fn keep_all(out: &mut String, mut pieces: Vec<(Piece, u64)>, stack: u64) {
    pieces.sort_by_key(|(piece, _)| match piece.place {
        Place::General(_) => 0,
        Place::Vector(_) => 1,
        Place::Stack(_) => 2,
    });
    for (piece, image) in pieces {
        keep(out, piece, image, stack);
    }
}

/// Loads a piece from the copy of its value; stacked pieces go above sp.
fn pass(out: &mut String, piece: Piece, image: u64) {
    let at = image + piece.offset;
    match piece.place {
        Place::General(id) => {
            // Narrow integers come extended, but for those inside a value.
            let word = match (piece.bytes, piece.offset) {
                (4, _) => "lw",
                (2, 1..) => "lh",
                (1, 1..) => "lb",
                _ => "ld",
            };
            access(out, word, &format!("x{}", GENERAL + id), "sp", at);
        }
        Place::Vector(id) => {
            let word = if piece.bytes == 4 { "flw" } else { "fld" };
            access(out, word, &format!("f{}", VECTOR + id), "sp", at);
        }
        Place::Stack(to) => {
            let word = if piece.bytes == 4 { "lw" } else { "ld" };
            access(out, word, "t0", "sp", at);
            access(out, "sd", "t0", "sp", to);
        }
    }
}

/// Copies `size` bytes from one register's address to that of another.
fn copy(out: &mut String, from: &str, to: &str, size: u64) {
    let mut done = 0;
    while done < size {
        let (bytes, load, store) = match size - done {
            8.. => (8, "ld", "sd"),
            4.. => (4, "lw", "sw"),
            2.. => (2, "lh", "sh"),
            _ => (1, "lb", "sb"),
        };
        access(out, load, "t0", from, done);
        access(out, store, "t0", to, done);
        done += bytes;
    }
}

/// Room for a copy of each value, of whole words.
fn images(shape: &CShape, outgoing: u64) -> Images {
    super::boundary::images(shape, outgoing)
}

/// A function that translated code calls to reach `target`, a C function, or the
/// one whose address is in t0.
pub fn call_adapter(name: &str, shape: &CShape, target: Option<&str>) -> String {
    let (from, to) = (sysv(shape), lp64d(shape));
    let images = images(shape, to.stack);
    // The return address, the address of a result in memory, and the target.
    let saved = images.end;
    let frame = (saved + 24).next_multiple_of(16);
    let mut out = format!("fn {name}() {{\n");
    move_stack(&mut out, -(frame as i64));
    access(&mut out, "sd", "ra", "sp", saved);
    if from.result.is_none() {
        access(&mut out, "sd", "a0", "sp", saved + 8);
    }
    if target.is_none() {
        access(&mut out, "sd", "t0", "sp", saved + 16);
    }
    // Registers are kept before a stacked piece could use one.
    keep_all(&mut out, stacked_first(&from.params, &images.params), frame);
    let passings = || to.params.iter().zip(&images.params);
    for (passing, image) in passings() {
        if let Passing::Pointer(Place::Stack(at)) = passing {
            point(&mut out, "t0", *image);
            access(&mut out, "sd", "t0", "sp", *at);
        }
    }
    for (piece, image) in stacked_first(&to.params, &images.params) {
        pass(&mut out, piece, image);
    }
    for (passing, image) in passings() {
        if let Passing::Pointer(Place::General(id)) = passing {
            point(&mut out, &format!("x{}", GENERAL + id), *image);
        }
    }
    if to.result.is_none() {
        access(&mut out, "ld", "a0", "sp", saved + 8);
    }
    match target {
        Some(target) => put!(out, "call @{target}"),
        None => {
            access(&mut out, "ld", "t0", "sp", saved + 16);
            put!(out, "jalr ra, t0, 0");
        }
    }
    let results = to.result.iter().flatten();
    keep_all(
        &mut out,
        results.map(|piece| (*piece, images.result)).collect(),
        0,
    );
    match (&from.result, &shape.result) {
        (Some(pieces), _) => {
            for piece in pieces {
                match piece.place {
                    // rax and rdx have homes of their own.
                    Place::General(id) => {
                        let register = format!("x{}", sysv_result_register(id));
                        access(
                            &mut out,
                            "ld",
                            &register,
                            "sp",
                            images.result + piece.offset,
                        );
                    }
                    _ => pass(&mut out, *piece, images.result),
                }
            }
        }
        (None, Some(value)) => {
            access(&mut out, "ld", "a6", "sp", saved + 8);
            if to.result.is_some() {
                point(&mut out, "t1", images.result);
                copy(&mut out, "t1", "a6", value.size);
            }
        }
        (None, None) => {}
    }
    access(&mut out, "ld", "ra", "sp", saved);
    move_stack(&mut out, frame as i64);
    put!(out, "ret");
    out.push_str("}\n");
    out
}

/// A C function that calls translated code.
pub fn entry_adapter(name: &str, shape: &CShape, target: &str, export: bool) -> String {
    let (from, to) = (lp64d(shape), sysv(shape));
    let images = images(shape, to.stack);
    // The return address, the address of a result, and the registers to keep.
    let saved = images.end;
    let kept = saved + 16;
    let frame = (kept + 16 * KEPT.len() as u64).next_multiple_of(16);
    let export = if export { ".export " } else { "" };
    let mut out = format!("{export}fn {name}() {{\n");
    move_stack(&mut out, -(frame as i64));
    access(&mut out, "sd", "ra", "sp", saved);
    access(&mut out, "sd", "a0", "sp", saved + 8);
    let hold = |out: &mut String, general: &str, vector: &str| {
        for (slot, register) in KEPT.iter().enumerate() {
            let at = kept + 16 * slot as u64;
            access(out, general, register, "sp", at);
            access(out, vector, &format!("f{register}"), "sp", at + 8);
        }
    };
    hold(&mut out, "sd", "fsd");
    keep_all(&mut out, stacked_first(&from.params, &images.params), frame);
    // Values passed by address; the integer registers are intact.
    for ((passing, image), value) in from.params.iter().zip(&images.params).zip(&shape.params) {
        let address = match passing {
            Passing::Pointer(Place::General(id)) => format!("x{}", GENERAL + id),
            Passing::Pointer(Place::Stack(at)) => {
                access(&mut out, "ld", "t2", "sp", frame + at);
                "t2".to_string()
            }
            _ => continue,
        };
        point(&mut out, "t1", *image);
        copy(&mut out, &address, "t1", value.size);
    }
    for (piece, image) in stacked_first(&to.params, &images.params) {
        pass(&mut out, piece, image);
    }
    if to.result.is_none() {
        if from.result.is_none() {
            access(&mut out, "ld", "a0", "sp", saved + 8);
        } else {
            point(&mut out, "a0", images.result);
        }
    }
    put!(out, "call @{target}");
    if saved / 8 < 1 << 16 {
        put!(out, "lui zero, {}", saved / 8);
    }
    for piece in to.result.iter().flatten() {
        match piece.place {
            Place::General(id) => {
                let register = format!("x{}", sysv_result_register(id));
                access(
                    &mut out,
                    "sd",
                    &register,
                    "sp",
                    images.result + piece.offset,
                );
            }
            _ => keep(&mut out, *piece, images.result, 0),
        }
    }
    for piece in from.result.iter().flatten() {
        pass(&mut out, *piece, images.result);
    }
    if from.result.is_none() {
        access(&mut out, "ld", "a0", "sp", saved + 8);
    }
    hold(&mut out, "ld", "fld");
    access(&mut out, "ld", "ra", "sp", saved);
    move_stack(&mut out, frame as i64);
    put!(out, "ret");
    out.push_str("}\n");
    out
}
