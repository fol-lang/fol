//! Calls between FOL code and C on Windows.
//!
//! FOL code follows the System V convention everywhere. The adapters here move
//! arguments and results between that and the convention of 64-bit Windows, by
//! way of a copy of every value in memory.

use crate::direct::layout::align_up;
use crate::direct::translate::boundary::{
    images, stacked_first, sysv, CShape, CValue, Convention, Passing, Piece, Place,
};
use asma::ir::Function;
use std::fmt::Write as _;

/// What the name of a function starts with that C reaches by the rest of it.
pub const ENTRY: &str = "__fol_win_entry_";

const SYSV: [&str; 6] = ["rdi", "rsi", "rdx", "rcx", "r8", "r9"];
const SYSV_RESULT: [&str; 2] = ["rax", "rdx"];
const WIN64: [&str; 4] = ["rcx", "rdx", "r8", "r9"];
const WIN64_RESULT: [&str; 1] = ["rax"];
/// The vectors that functions of Windows keep, from this one to the last.
const FIRST_KEPT: u8 = 6;
const KEPT_BYTES: u64 = 16 + 10 * 16;

macro_rules! put {
    ($out:expr, $($arg:tt)*) => {{
        $out.push_str("    ");
        let _ = writeln!($out, $($arg)*);
    }};
}

/// Every argument takes one place by its position: a register among the first
/// four, or eight bytes of the stack, which has room for those four too.
fn win64(shape: &CShape) -> Convention {
    const REGISTERS: usize = 4;
    let fits = |value: &CValue| matches!(value.size, 0 | 1 | 2 | 4 | 8);
    let is_float = |value: &CValue| !value.aggregate && value.parts.iter().all(|part| part.float);
    let whole = |place| Piece {
        place,
        offset: 0,
        bytes: 8,
    };
    let result = match &shape.result {
        Some(value) if !fits(value) => None,
        Some(value) if is_float(value) => Some(vec![whole(Place::Vector(0))]),
        Some(_) => Some(vec![whole(Place::General(0))]),
        None => Some(Vec::new()),
    };
    let first = usize::from(result.is_none());
    let params = shape.params.iter().zip(first..).map(|(value, position)| {
        let place = match position {
            0..REGISTERS if is_float(value) => Place::Vector(position as u8),
            0..REGISTERS => Place::General(position as u8),
            _ => Place::Stack(position as u64 * 8),
        };
        match fits(value) {
            true => Passing::Pieces(vec![whole(place)]),
            false => Passing::Pointer(place),
        }
    });
    let places = (first + shape.params.len()).max(REGISTERS);
    Convention {
        params: params.collect(),
        result,
        stack: align_up(places as u64 * 8, 16),
    }
}

/// Stores a piece into the copy of its value. Stacked pieces lie above `rbp`,
/// the kept one, and the return address.
fn keep(out: &mut String, piece: Piece, image: u64, registers: &[&str]) {
    let at = image + piece.offset;
    match piece.place {
        Place::General(id) => put!(out, "mov [rsp + {at}], {}", registers[usize::from(id)]),
        Place::Vector(id) => put!(out, "movsd [rsp + {at}], xmm{id}"),
        Place::Stack(from) => {
            put!(out, "mov rax, [rbp + {}]", from + 16);
            put!(out, "mov [rsp + {at}], rax");
        }
    }
}

/// Loads a piece from the copy of its value.
fn pass(out: &mut String, piece: Piece, image: u64, registers: &[&str]) {
    let at = image + piece.offset;
    match piece.place {
        Place::General(id) => put!(out, "mov {}, [rsp + {at}]", registers[usize::from(id)]),
        Place::Vector(id) => put!(out, "movsd xmm{id}, [rsp + {at}]"),
        Place::Stack(to) => {
            put!(out, "mov rax, [rsp + {at}]");
            put!(out, "mov [rsp + {to}], rax");
        }
    }
}

/// Copies `size` bytes by way of rax.
fn copy(out: &mut String, (from, from_at): (&str, u64), (to, to_at): (&str, u64), size: u64) {
    let mut done = 0;
    while done < size {
        let (source, target) = (from_at + done, to_at + done);
        done += match size - done {
            8.. => {
                put!(out, "mov rax, [{from} + {source}]");
                put!(out, "mov [{to} + {target}], rax");
                8
            }
            _ => {
                put!(out, "movzx eax, byte ptr [{from} + {source}]");
                put!(out, "mov [{to} + {target}], al");
                1
            }
        };
    }
}

fn enter(out: &mut String, head: &str, frame: u64, prepare: &str) {
    let _ = writeln!(out, "{head}() -> void {{");
    put!(out, "push rbp");
    put!(out, "mov rbp, rsp");
    out.push_str(prepare);
    put!(out, "sub rsp, {frame}");
}

fn leave(out: &mut String) {
    put!(out, "mov rsp, rbp");
    put!(out, "pop rbp");
    put!(out, "ret");
    out.push_str("}\n");
}

/// The function through which C calls `target`.
pub fn entry_adapter(target: &str, shape: &CShape) -> String {
    let (from, to) = (win64(shape), sysv(shape));
    let images = images(shape, to.stack);
    // The kept registers, then the address of a result in memory.
    let saved = images.end;
    let result_at = saved + KEPT_BYTES;
    let mut out = String::new();
    let head = format!(".export fn[naked] {ENTRY}{target}");
    let prepare = "    call @__fol_win_ready_stack\n";
    enter(&mut out, &head, align_up(result_at + 8, 16), prepare);
    put!(out, "mov [rsp + {saved}], rdi");
    put!(out, "mov [rsp + {}], rsi", saved + 8);
    let vector_at = |id: u8| saved + 16 + u64::from(id - FIRST_KEPT) * 16;
    for id in FIRST_KEPT..16 {
        put!(out, "movups [rsp + {}], xmm{id}", vector_at(id));
    }
    if from.result.is_none() {
        put!(out, "mov [rsp + {result_at}], rcx");
    }
    let mut incoming = stacked_first(&from.params, &images.params);
    incoming.reverse();
    for (piece, image) in incoming {
        keep(&mut out, piece, image, &WIN64);
    }
    for ((passing, image), value) in from.params.iter().zip(&images.params).zip(&shape.params) {
        let Passing::Pointer(place) = passing else {
            continue;
        };
        let register = match place {
            Place::Stack(at) => {
                put!(out, "mov r10, [rbp + {}]", at + 16);
                "r10"
            }
            Place::General(id) | Place::Vector(id) => WIN64[usize::from(*id)],
        };
        copy(&mut out, (register, 0), ("rsp", *image), value.size);
    }
    for (piece, image) in stacked_first(&to.params, &images.params) {
        pass(&mut out, piece, image, &SYSV);
    }
    if to.result.is_none() {
        put!(out, "mov rdi, [rsp + {result_at}]");
    }
    put!(out, "call @{target}");
    for piece in to.result.iter().flatten() {
        keep(&mut out, *piece, images.result, &SYSV_RESULT);
    }
    match (&from.result, &shape.result) {
        (Some(pieces), _) => {
            for piece in pieces {
                pass(&mut out, *piece, images.result, &WIN64_RESULT);
            }
        }
        (None, value) => {
            put!(out, "mov rcx, [rsp + {result_at}]");
            if let (Some(value), true) = (value, to.result.is_some()) {
                copy(&mut out, ("rsp", images.result), ("rcx", 0), value.size);
            }
            put!(out, "mov rax, rcx");
        }
    }
    put!(out, "mov rdi, [rsp + {saved}]");
    put!(out, "mov rsi, [rsp + {}]", saved + 8);
    for id in FIRST_KEPT..16 {
        put!(out, "movups xmm{id}, [rsp + {}]", vector_at(id));
    }
    leave(&mut out);
    out
}

/// The function through which FOL code calls the C function whose address is in
/// rax.
pub fn call_adapter(name: &str, shape: &CShape) -> String {
    let (from, to) = (sysv(shape), win64(shape));
    let images = images(shape, to.stack);
    // The function, then the address of a result in memory.
    let saved = images.end;
    let mut out = String::new();
    enter(
        &mut out,
        &format!("fn[naked] {name}"),
        align_up(saved + 16, 16),
        "",
    );
    put!(out, "mov [rsp + {saved}], rax");
    if from.result.is_none() {
        put!(out, "mov [rsp + {}], rdi", saved + 8);
    }
    let mut incoming = stacked_first(&from.params, &images.params);
    incoming.reverse();
    for (piece, image) in incoming {
        keep(&mut out, piece, image, &SYSV);
    }
    for (piece, image) in stacked_first(&to.params, &images.params) {
        pass(&mut out, piece, image, &WIN64);
    }
    for (passing, image) in to.params.iter().zip(&images.params) {
        match passing {
            Passing::Pointer(Place::Stack(at)) => {
                put!(out, "lea rax, [rsp + {image}]");
                put!(out, "mov [rsp + {at}], rax");
            }
            Passing::Pointer(Place::General(id) | Place::Vector(id)) => {
                put!(out, "lea {}, [rsp + {image}]", WIN64[usize::from(*id)]);
            }
            Passing::Pieces(_) => {}
        }
    }
    match (&to.result, &from.result) {
        (Some(_), _) => {}
        (None, Some(_)) => put!(out, "lea rcx, [rsp + {}]", images.result),
        (None, None) => put!(out, "mov rcx, [rsp + {}]", saved + 8),
    }
    put!(out, "mov rax, [rsp + {saved}]");
    put!(out, "call rax");
    for piece in to.result.iter().flatten() {
        keep(&mut out, *piece, images.result, &WIN64_RESULT);
    }
    for piece in from.result.iter().flatten() {
        pass(&mut out, *piece, images.result, &SYSV_RESULT);
    }
    leave(&mut out);
    out
}

/// The functions of the adapters.
pub fn functions(adapters: &str) -> Result<Vec<Function>, String> {
    let head = ".arch x86_64\n.abi sysv64\n.section .text, align=16\n";
    let module = asma::syntax::parse_module(&format!("{head}{adapters}"));
    let module = module.map_err(|error| error.to_string())?;
    let sections = module.sections.into_iter();
    Ok(sections.flat_map(|section| section.functions).collect())
}
