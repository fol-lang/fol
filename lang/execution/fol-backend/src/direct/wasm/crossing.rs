//! Functions between C on a processor with addresses of 32 bits and the graphs of
//! optimised code, which keep to the convention of x86-64.
//!
//! C passes every value in words: numbers of up to 32 bits and addresses in one,
//! others in two, and records as the words that they consist of.

use super::emit::{convert, zero};
use super::encode::{Access, Body, Code, Signature, Type};
use super::graph::{Need, Space, Var, ALL, LOW, RAX, RCX, RDI, RDX, RSI, RSP, VECTORS};
use super::needs::Surface;
use crate::direct::translate::boundary::{sysv, CShape, CValue, Convention, Passing, Piece, Place};

/// The registers of whole numbers, in order.
const GENERAL: [Var; 6] = [RDI, RSI, RDX, RCX, 8, 9];

/// A translated function that C calls.
#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub shape: CShape,
}

/// The words of a value.
fn words(value: &CValue) -> Vec<Type> {
    let word = if value.align >= 8 && !value.address {
        Type::I64
    } else {
        Type::I32
    };
    let bytes = if word == Type::I64 { 8 } else { 4 };
    let count = if value.address {
        1
    } else {
        value.size.div_ceil(bytes)
    };
    vec![word; count as usize]
}

/// What C sees of a function.
pub fn signature(shape: &CShape) -> Signature {
    Signature {
        params: shape.params.iter().flat_map(words).collect(),
        results: shape.result.iter().flat_map(words).collect(),
    }
}

fn register(place: Place) -> Option<Var> {
    match place {
        Place::General(at) => Some(GENERAL[usize::from(at)]),
        Place::Vector(at) => Some(VECTORS + Var::from(at)),
        Place::Stack(_) => None,
    }
}

fn pieces(passing: &Passing) -> &[Piece] {
    match passing {
        Passing::Pieces(pieces) => pieces,
        Passing::Pointer(_) => &[],
    }
}

/// The need for a value of up to 64 bits in a register.
fn need(var: Var) -> Need {
    if var >= VECTORS {
        3
    } else {
        ALL
    }
}

/// The register of a result.
fn result_register(convention: &Convention) -> Option<Var> {
    let first = convention.result.as_ref()?.first()?;
    Some(match first.place {
        Place::Vector(_) => VECTORS,
        _ => RAX,
    })
}

/// What a C function takes and gives, by registers.
pub fn surface(shape: &CShape) -> Surface {
    let convention = sysv(shape);
    let mut surface = Surface::default();
    for piece in convention.params.iter().flat_map(pieces) {
        match register(piece.place) {
            Some(var) => surface.takes[usize::from(var)] = need(var),
            None => surface.takes[usize::from(RSP)] = LOW,
        }
    }
    if let Some(var) = result_register(&convention) {
        surface.gives[usize::from(var)] = need(var);
    }
    surface
}

/// The needs of whoever called a function from C.
pub fn asked(shape: &CShape) -> Surface {
    Surface {
        takes: Default::default(),
        gives: surface(shape).gives,
    }
}

fn store_words(code: &mut Code, first: u32, words: &[Type], at: i64) {
    let mut offset = 0;
    for (word, local) in words.iter().zip(first..) {
        code.address_of(Space::Frame, at + offset);
        code.get(local);
        let bytes = if *word == Type::I64 { 8 } else { 4 };
        code.store(Access::Int(bytes), *word, 0);
        offset += i64::from(bytes);
    }
}

/// Where an argument comes from.
enum Source {
    Local(u32, Type),
    /// Eight bytes at a place of the frame.
    Frame(i64),
}

impl Source {
    fn push(&self, code: &mut Code, to: Type) {
        match *self {
            Self::Local(local, from) => {
                code.get(local);
                convert(code, from, to);
            }
            Self::Frame(at) => {
                code.address_of(Space::Frame, at);
                code.load(Access::Int(8), Type::I64, 0);
                convert(code, Type::I64, to);
            }
        }
    }
}

/// The function that C calls in the place of a translated one: `takes` and `gives`
/// are the registers and types of that, and `number` is its own.
pub fn enter(entry: &Entry, takes: &[(Var, Type)], gives: &[(Var, Type)], number: u32) -> Body {
    let convention = sysv(&entry.shape);
    let mut code = Code::default();
    // The arguments on the stack start above the place of a return address.
    let mut end = 8 + convention.stack as i64;
    let mut sources: Vec<(Var, Source)> = Vec::new();
    let mut stacked: Vec<(i64, Source)> = Vec::new();
    let mut local = 0;
    for (value, passing) in entry.shape.params.iter().zip(&convention.params) {
        let own = words(value);
        let image = end;
        if value.aggregate {
            store_words(&mut code, local, &own, image);
            end += value.size.next_multiple_of(8) as i64;
        }
        for piece in pieces(passing) {
            let source = if value.aggregate {
                Source::Frame(image + piece.offset as i64)
            } else {
                Source::Local(local, own[0])
            };
            match (register(piece.place), piece.place) {
                (Some(var), _) => sources.push((var, source)),
                (None, Place::Stack(at)) => stacked.push((8 + at as i64, source)),
                _ => {}
            }
        }
        local += own.len() as u32;
    }
    for (at, source) in stacked {
        code.address_of(Space::Frame, at);
        source.push(&mut code, Type::I64);
        code.store(Access::Int(8), Type::I64, 0);
    }
    for &(var, ty) in takes {
        match sources.iter().find(|(one, _)| *one == var) {
            _ if var == RSP => {
                code.address_of(Space::Frame, 0);
                convert(&mut code, Type::I32, ty);
            }
            Some((_, source)) => source.push(&mut code, ty),
            None => zero(&mut code, ty),
        }
    }
    code.call(number);
    let results: Vec<Type> = signature(&entry.shape).results;
    let wanted = result_register(&convention);
    let mut locals = Vec::new();
    for &(var, ty) in gives.iter().rev() {
        if Some(var) == wanted && !results.is_empty() {
            code.set(local);
            locals.push(ty);
        } else {
            code.discard();
        }
    }
    if let Some(&to) = results.first() {
        match locals.first() {
            Some(&from) => {
                code.get(local);
                convert(&mut code, from, to);
            }
            None => zero(&mut code, to),
        }
    }
    code.return_();
    Body {
        locals,
        code,
        frame: 0..end,
    }
}

/// The function that translated code calls in the place of one of C, whose number is
/// given. Its parameters are the registers of `surface` in order, with their types.
pub fn leave(shape: &CShape, takes: &[(Var, Type)], gives: &[(Var, Type)], number: u32) -> Body {
    let convention = sysv(shape);
    let mut code = Code::default();
    let of = |var: Var| {
        let found = takes.iter().position(|(one, _)| *one == var);
        found.map_or((0, Type::I32), |at| (at as u32, takes[at].1))
    };
    let mut end = 0_i64;
    for (value, passing) in shape.params.iter().zip(&convention.params) {
        let push =
            |code: &mut Code, piece: &Piece, to: Type| match (register(piece.place), piece.place) {
                (Some(var), _) => {
                    let (local, from) = of(var);
                    code.get(local);
                    convert(code, from, to);
                }
                (None, Place::Stack(at)) => {
                    let (local, from) = of(RSP);
                    code.get(local);
                    convert(code, from, Type::I32);
                    code.load(Access::Int(8), Type::I64, 8 + at);
                    convert(code, Type::I64, to);
                }
                _ => zero(code, to),
            };
        let own = words(value);
        if !value.aggregate {
            if let Some(piece) = pieces(passing).first() {
                push(&mut code, piece, own[0]);
            }
            continue;
        }
        let image = end;
        end += value.size.next_multiple_of(8) as i64;
        for piece in pieces(passing) {
            code.address_of(Space::Frame, image + piece.offset as i64);
            push(&mut code, piece, Type::I64);
            code.store(Access::Int(8), Type::I64, 0);
        }
        let mut offset = 0;
        for word in own {
            let bytes = if word == Type::I64 { 8 } else { 4 };
            code.address_of(Space::Frame, image + offset);
            code.load(Access::Int(bytes), word, 0);
            offset += i64::from(bytes);
        }
    }
    code.call(number);
    let result = signature(shape).results;
    if let (Some(&from), Some(&(_, to))) = (result.first(), gives.first()) {
        convert(&mut code, from, to);
    }
    code.return_();
    Body {
        locals: Vec::new(),
        code,
        frame: 0..end,
    }
}

/// How far above the return address a C function finds arguments.
pub fn stacked(shape: &CShape) -> i64 {
    match sysv(shape).stack {
        0 => 0,
        bytes => 8 + bytes as i64,
    }
}
