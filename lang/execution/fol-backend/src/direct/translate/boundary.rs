//! Calls between translated code and C.
//!
//! Translated code follows the x86-64 System V convention on the homes of its
//! registers. The adapters here move arguments and results between that and the
//! AArch64 procedure call standard, by way of a copy of every value in memory.

use crate::direct::layout::align_up;
use std::collections::BTreeMap;
use std::fmt::Write as _;

macro_rules! put {
    ($out:expr, $($arg:tt)*) => {{
        $out.push_str("    ");
        let _ = writeln!($out, $($arg)*);
    }};
}

#[cfg(test)]
mod tests;

/// A scalar inside a C value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CPart {
    pub offset: u64,
    pub bytes: u64,
    pub float: bool,
}

/// A C argument or result by its layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CValue {
    pub size: u64,
    pub align: u64,
    /// The alignment of its most aligned member.
    pub member_align: u64,
    pub aggregate: bool,
    /// Whether it is an address, which some processors keep in fewer bytes.
    pub address: bool,
    pub parts: Vec<CPart>,
}

impl CValue {
    pub fn int() -> Self {
        Self::scalar(8, false)
    }

    pub fn scalar(bytes: u64, float: bool) -> Self {
        let parts = vec![CPart {
            offset: 0,
            bytes,
            float,
        }];
        Self {
            size: bytes,
            align: bytes,
            member_align: bytes,
            aggregate: false,
            address: false,
            parts,
        }
    }

    pub fn aggregate(size: u64, align: u64, parts: Vec<CPart>) -> Self {
        Self {
            size,
            align,
            member_align: align,
            aggregate: true,
            address: false,
            parts,
        }
    }

    pub fn address() -> Self {
        Self {
            address: true,
            ..Self::int()
        }
    }

    /// The same value with members aligned less than the whole.
    pub fn with_member_align(mut self, align: u64) -> Self {
        self.member_align = align;
        self
    }

    pub(super) fn words(&self) -> u64 {
        self.size.div_ceil(8)
    }

    /// The element size of up to four floats of one kind and nothing else.
    fn float_group(&self) -> Option<u64> {
        let first = self.parts.first()?;
        let mut offsets: Vec<u64> = self.parts.iter().map(|part| part.offset).collect();
        offsets.sort_unstable();
        offsets.dedup();
        let alike = self
            .parts
            .iter()
            .all(|part| part.float && part.bytes == first.bytes);
        let packed = self.size == offsets.len() as u64 * first.bytes;
        (alike && packed && offsets.len() <= 4).then_some(first.bytes)
    }
}

/// The parameters and the result of a C function.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CShape {
    pub params: Vec<CValue>,
    pub result: Option<CValue>,
}

/// A translated function that C calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CEntry {
    pub shape: CShape,
    /// Whether C knows it by name rather than by address.
    pub export: bool,
}

/// Every place where a module and C meet.
#[derive(Debug, Clone, Default)]
pub struct CBoundary {
    /// The part of the module that new calls belong to.
    part: usize,
    /// The shapes of the calls of each part.
    calls: BTreeMap<usize, Vec<CShape>>,
    entries: BTreeMap<String, CEntry>,
    /// The shapes of C functions that are called by name, for processors whose code
    /// comes from graphs.
    imports: BTreeMap<String, CShape>,
}

/// The start of the label before a call to a C function.
const CALL_MARK: &str = ".c_call";

impl CBoundary {
    /// The boundary of a numbered part. The rest of the module is part zero.
    pub fn of_part(part: usize) -> Self {
        Self {
            part,
            ..Self::default()
        }
    }

    /// Adds the calls and entries of another part.
    pub fn join(&mut self, part: Self) {
        self.calls.extend(part.calls);
        self.entries.extend(part.entries);
        self.imports.extend(part.imports);
    }

    /// Returns the label that goes right before a call of this shape.
    pub fn mark_call(&mut self, shape: CShape) -> String {
        let calls = self.calls.entry(self.part).or_default();
        calls.push(shape);
        let (part, call) = (self.part, calls.len() - 1);
        format!("{CALL_MARK}_{part}_{call}")
    }

    pub fn add_entry(&mut self, name: impl Into<String>, shape: CShape, export: bool) {
        self.entries.insert(name.into(), CEntry { shape, export });
    }

    pub fn add_import(&mut self, name: impl Into<String>, shape: CShape) {
        self.imports.insert(name.into(), shape);
    }

    pub fn imports(&self) -> &BTreeMap<String, CShape> {
        &self.imports
    }

    pub fn entries(&self) -> &BTreeMap<String, CEntry> {
        &self.entries
    }

    /// The shape of the call after a label: one with registers alone for a label
    /// without a number, and `None` when no C call follows.
    pub fn marked(&self, label: &str) -> Option<CShape> {
        let number = label.strip_prefix(CALL_MARK)?;
        let numbers = number.strip_prefix('_').and_then(|text| {
            let (part, call) = text.split_once('_')?;
            Some((part.parse().ok()?, call.parse().ok()?))
        });
        Some(match numbers {
            Some::<(usize, usize)>((part, call)) => self.calls.get(&part)?.get(call)?.clone(),
            None => CShape::registers(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    General(u8),
    Vector(u8),
    Stack(u64),
}

/// Where the bytes of a value from an offset on are passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    pub place: Place,
    pub offset: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Passing {
    Pieces(Vec<Piece>),
    /// The address of the value.
    Pointer(Place),
}

pub struct Convention {
    pub params: Vec<Passing>,
    /// The result's registers; `None` when it goes to memory the caller names.
    pub result: Option<Vec<Piece>>,
    pub stack: u64,
}

pub struct Allocator {
    pub(super) general: u8,
    pub(super) general_limit: u8,
    pub(super) vector: u8,
    pub(super) stack: u64,
}

impl Allocator {
    /// All registers free, with this many for integers.
    pub(super) fn new(general_limit: u8) -> Self {
        Self {
            general: 0,
            general_limit,
            vector: 0,
            stack: 0,
        }
    }

    pub(super) fn on_stack(&mut self, value: &CValue, align: u64) -> Vec<Piece> {
        self.stack = align_up(self.stack, align.max(8));
        let start = self.stack;
        self.stack += value.words() * 8;
        (0..value.words())
            .map(|word| Piece {
                place: Place::Stack(start + word * 8),
                offset: word * 8,
                bytes: 8,
            })
            .collect()
    }

    pub(super) fn next_general(&mut self) -> Place {
        self.general += 1;
        Place::General(self.general - 1)
    }

    pub(super) fn next_vector(&mut self) -> Place {
        self.vector += 1;
        Place::Vector(self.vector - 1)
    }
}

/// Whether each eight bytes of a value hold floats alone; `None` for padding.
fn sysv_classes(value: &CValue) -> Vec<Option<bool>> {
    let mut classes = vec![None; value.words() as usize];
    for part in &value.parts {
        let class: &mut Option<bool> = &mut classes[(part.offset / 8) as usize];
        *class = Some(class.unwrap_or(true) && part.float);
    }
    classes
}

pub fn sysv(shape: &CShape) -> Convention {
    let result = match &shape.result {
        Some(value) if value.size > 16 => None,
        Some(value) => {
            let (mut general, mut vector) = (0, 0);
            let mut pieces = Vec::new();
            for (word, float) in sysv_classes(value).into_iter().enumerate() {
                let place = match float {
                    Some(true) => {
                        vector += 1;
                        Place::Vector(vector - 1)
                    }
                    Some(false) => {
                        general += 1;
                        Place::General(general - 1)
                    }
                    None => continue,
                };
                pieces.push(Piece {
                    place,
                    offset: word as u64 * 8,
                    bytes: 8,
                });
            }
            Some(pieces)
        }
        None => Some(Vec::new()),
    };
    let mut free = Allocator {
        general: u8::from(result.is_none()),
        general_limit: 6,
        vector: 0,
        stack: 0,
    };
    let params = shape
        .params
        .iter()
        .map(|value| {
            let classes = sysv_classes(value);
            let general = classes
                .iter()
                .filter(|class| **class == Some(false))
                .count() as u8;
            let vector = classes.iter().filter(|class| **class == Some(true)).count() as u8;
            let fits = value.size <= 16
                && free.general + general <= free.general_limit
                && free.vector + vector <= 8;
            if !fits {
                return Passing::Pieces(free.on_stack(value, value.align));
            }
            let mut pieces = Vec::new();
            for (word, float) in classes.into_iter().enumerate() {
                let place = match float {
                    Some(true) => free.next_vector(),
                    Some(false) => free.next_general(),
                    None => continue,
                };
                pieces.push(Piece {
                    place,
                    offset: word as u64 * 8,
                    bytes: 8,
                });
            }
            Passing::Pieces(pieces)
        })
        .collect();
    Convention {
        params,
        result,
        stack: align_up(free.stack, 16),
    }
}

fn float_pieces(value: &CValue, bytes: u64, mut place: impl FnMut() -> Place) -> Vec<Piece> {
    (0..value.size / bytes)
        .map(|index| Piece {
            place: place(),
            offset: index * bytes,
            bytes,
        })
        .collect()
}

fn aapcs(shape: &CShape) -> Convention {
    let result = match &shape.result {
        Some(value) => {
            let mut next = 0;
            let mut vector = || {
                next += 1;
                Place::Vector(next - 1)
            };
            match value.float_group() {
                Some(bytes) => Some(float_pieces(value, bytes, &mut vector)),
                None if value.size > 16 => None,
                None => Some(
                    (0..value.words())
                        .map(|word| Piece {
                            place: Place::General(word as u8),
                            offset: word * 8,
                            bytes: 8,
                        })
                        .collect(),
                ),
            }
        }
        None => Some(Vec::new()),
    };
    let mut free = Allocator {
        general: 0,
        general_limit: 8,
        vector: 0,
        stack: 0,
    };
    let params = shape
        .params
        .iter()
        .map(|value| {
            if let Some(bytes) = value.float_group() {
                let count = (value.size / bytes) as u8;
                if free.vector + count <= 8 {
                    return Passing::Pieces(float_pieces(value, bytes, || free.next_vector()));
                }
                free.vector = 8;
                return Passing::Pieces(free.on_stack(value, value.member_align.min(16)));
            }
            if value.size > 16 {
                let place = if free.general < free.general_limit {
                    free.next_general()
                } else {
                    free.on_stack(&CValue::int(), 8)[0].place
                };
                return Passing::Pointer(place);
            }
            if value.member_align >= 16 {
                free.general = free.general.next_multiple_of(2);
            }
            if free.general + value.words() as u8 > free.general_limit {
                free.general = free.general_limit;
                return Passing::Pieces(free.on_stack(value, value.member_align.min(16)));
            }
            let pieces = (0..value.words())
                .map(|word| Piece {
                    place: free.next_general(),
                    offset: word * 8,
                    bytes: 8,
                })
                .collect();
            Passing::Pieces(pieces)
        })
        .collect();
    Convention {
        params,
        result,
        stack: align_up(free.stack, 16),
    }
}

impl CShape {
    /// A function of `count` integers or addresses.
    pub fn with_integers(count: usize) -> Self {
        Self {
            params: vec![CValue::int(); count],
            result: Some(CValue::int()),
        }
    }

    /// A function that keeps to integer registers.
    pub fn registers() -> Self {
        Self {
            params: Vec::new(),
            result: Some(CValue::int()),
        }
    }

    /// Whether both conventions agree on all but the names of the registers.
    pub fn is_plain(&self) -> bool {
        let scalar = |value: &CValue| !value.aggregate;
        let convention = sysv(self);
        self.params.iter().all(scalar)
            && self.result.iter().all(scalar)
            && convention.stack == 0
            && convention.params == aapcs(self).params
    }
}

/// The memory of an adapter: outgoing arguments, then a copy of each value.
pub(super) struct Images {
    pub(super) params: Vec<u64>,
    pub(super) result: u64,
    pub(super) end: u64,
}

pub(super) fn images(shape: &CShape, outgoing: u64) -> Images {
    let mut end = outgoing;
    let mut take = |size: u64| {
        let start = end;
        end += align_up(size, 16);
        start
    };
    let params = shape.params.iter().map(|value| take(value.size)).collect();
    let result = take(shape.result.as_ref().map_or(0, |value| value.size));
    Images {
        params,
        result,
        end,
    }
}

fn vector_name(bytes: u64, id: u8) -> String {
    format!("{}{id}", if bytes == 4 { 's' } else { 'd' })
}

/// The place [base, #at] of an access of `bytes`, by way of x12 when the offset
/// does not fit the instruction.
fn place(out: &mut String, base: &str, at: u64, bytes: u64) -> String {
    if at.is_multiple_of(bytes) && at / bytes < 4096 {
        return format!("[{base}, #{at}]");
    }
    add(out, "x12", base, at);
    "[x12]".to_string()
}

/// Sets `to` to base + value.
fn add(out: &mut String, to: &str, base: &str, value: u64) {
    put!(out, "add {to}, {base}, #{}", value & 0xfff);
    if value > 0xfff {
        put!(out, "add {to}, {to}, #{}, lsl #12", value >> 12);
    }
}

/// Loads or stores a general or double register at sp + at.
fn access(out: &mut String, action: &str, register: &str, at: u64) {
    let place = place(out, "sp", at, 8);
    put!(out, "{action} {register}, {place}");
}

/// Moves sp down by a frame.
fn enter(out: &mut String, frame: u64) {
    if frame > 0xfff {
        put!(out, "sub sp, sp, #{}, lsl #12", frame >> 12);
    }
    put!(out, "sub sp, sp, #{}", frame & 0xfff);
}

/// Stores a piece into the copy of its value at sp + image. Stacked pieces are
/// read above `stack`.
fn keep(out: &mut String, piece: Piece, image: u64, stack: (&str, u64)) {
    let at = image + piece.offset;
    match piece.place {
        Place::General(id) => {
            let to = place(out, "sp", at, 8);
            put!(out, "str x{id}, {to}");
        }
        Place::Vector(id) => {
            let to = place(out, "sp", at, piece.bytes);
            put!(out, "str {}, {to}", vector_name(piece.bytes, id));
        }
        Place::Stack(from) => {
            let from = place(out, stack.0, stack.1 + from, 8);
            put!(out, "ldr x9, {from}");
            let to = place(out, "sp", at, 8);
            put!(out, "str x9, {to}");
        }
    }
}

/// Loads a piece from the copy of its value; stacked pieces go above sp.
fn pass(out: &mut String, piece: Piece, image: u64) {
    let at = image + piece.offset;
    match piece.place {
        Place::General(id) => {
            let from = place(out, "sp", at, 8);
            put!(out, "ldr x{id}, {from}");
        }
        Place::Vector(id) => {
            let from = place(out, "sp", at, piece.bytes);
            put!(out, "ldr {}, {from}", vector_name(piece.bytes, id));
        }
        Place::Stack(to) => {
            let from = place(out, "sp", at, 8);
            put!(out, "ldr x9, {from}");
            let to = place(out, "sp", to, 8);
            put!(out, "str x9, {to}");
        }
    }
}

/// Copies `size` bytes from [from] to [to, #at].
fn copy(out: &mut String, from: &str, to: &str, at: u64, size: u64) {
    let mut done = 0;
    while done < size {
        let (bytes, load, store, register) = match size - done {
            8.. => (8, "ldr", "str", "x9"),
            4.. => (4, "ldr", "str", "w9"),
            2.. => (2, "ldrh", "strh", "w9"),
            _ => (1, "ldrb", "strb", "w9"),
        };
        let source = place(out, from, done, bytes);
        put!(out, "{load} {register}, {source}");
        let target = place(out, to, at + done, bytes);
        put!(out, "{store} {register}, {target}");
        done += bytes;
    }
}

/// Stacked pieces first, since moving them uses a register.
pub(super) fn stacked_first(passings: &[Passing], images: &[u64]) -> Vec<(Piece, u64)> {
    let mut pieces: Vec<(Piece, u64)> = passings
        .iter()
        .zip(images)
        .filter_map(|(passing, image)| match passing {
            Passing::Pieces(pieces) => Some(pieces.iter().map(move |piece| (*piece, *image))),
            Passing::Pointer(_) => None,
        })
        .flatten()
        .collect();
    pieces.sort_by_key(|(piece, _)| !matches!(piece.place, Place::Stack(_)));
    pieces
}

/// The home of rax or rdx on RISC-V, for the first or the second of a result.
pub(super) fn sysv_result_register(id: u8) -> u8 {
    [16, 12][usize::from(id)]
}

/// The registers of a System V result: rax and rdx, then vectors.
fn sysv_result(piece: Piece) -> Piece {
    match piece.place {
        Place::General(id) => Piece {
            place: Place::General(if id == 0 { 8 } else { 2 }),
            ..piece
        },
        _ => piece,
    }
}

/// A function that translated code calls to reach `target`, a C function, or
/// the one whose address is in x16.
pub fn call_adapter(name: &str, shape: &CShape, target: Option<&str>) -> String {
    let (from, to) = (sysv(shape), aapcs(shape));
    let images = images(shape, to.stack);
    // The return address, then the address of a result in memory.
    let saved = images.end;
    let frame = align_up(saved + 16, 16);
    let mut out = format!("fn {name}() {{\n");
    enter(&mut out, frame);
    access(&mut out, "str", "x30", saved);
    if from.result.is_none() {
        access(&mut out, "str", "x0", saved + 8);
    }
    // Registers are kept before a stacked piece could use one.
    let mut incoming = stacked_first(&from.params, &images.params);
    incoming.reverse();
    for (piece, image) in incoming {
        keep(&mut out, piece, image, ("x28", 0));
    }
    let mut pointers = Vec::new();
    for (passing, image) in to.params.iter().zip(&images.params) {
        if let Passing::Pointer(place) = passing {
            pointers.push((*place, *image));
        }
    }
    for (place, image) in &pointers {
        if let Place::Stack(at) = place {
            add(&mut out, "x9", "sp", *image);
            access(&mut out, "str", "x9", *at);
        }
    }
    for (piece, image) in stacked_first(&to.params, &images.params) {
        pass(&mut out, piece, image);
    }
    for (place, image) in &pointers {
        if let Place::General(id) = place {
            add(&mut out, &format!("x{id}"), "sp", *image);
        }
    }
    if to.result.is_none() {
        access(&mut out, "ldr", "x8", saved + 8);
    }
    match target {
        Some(target) => put!(out, "bl @{target}"),
        None => put!(out, "blr x16"),
    }
    for piece in to.result.iter().flatten() {
        keep(&mut out, *piece, images.result, ("sp", 0));
    }
    match (&from.result, &shape.result) {
        (Some(pieces), _) => {
            for piece in pieces {
                pass(&mut out, sysv_result(*piece), images.result);
            }
        }
        (None, Some(value)) => {
            access(&mut out, "ldr", "x8", saved + 8);
            if to.result.is_some() {
                add(&mut out, "x10", "sp", images.result);
                copy(&mut out, "x10", "x8", 0, value.size);
            }
        }
        (None, None) => {}
    }
    access(&mut out, "ldr", "x30", saved);
    add(&mut out, "sp", "sp", frame);
    put!(out, "ret");
    out.push_str("}\n");
    out
}

/// An instruction without effect that tells the unwinder, at the address a call
/// returns to, how many words lie between x28 and the next return address.
pub fn depth_mark(words: u16) -> u32 {
    // movz xzr, #words
    0xd280_001f | u32::from(words) << 5
}

/// Registers that C functions keep, beyond the ones translated code saves.
const KEPT_PAIRS: [(&str, &str); 5] = [
    ("x24", "x25"),
    ("x26", "x27"),
    ("d8", "d9"),
    ("d10", "d11"),
    ("d12", "d13"),
];

/// A C function that calls translated code.
pub fn entry_adapter(name: &str, shape: &CShape, target: &str, export: bool) -> String {
    let (from, to) = (aapcs(shape), sysv(shape));
    let images = images(shape, to.stack);
    let saved = images.end;
    // Eight general registers, the address of a result and the kept pairs.
    let kept = saved + 80;
    let frame = align_up(kept + 96, 16);
    let export = if export { ".export " } else { "" };
    let mut out = format!("{export}fn {name}() {{\n");
    enter(&mut out, frame);
    let homes = ["x19", "x20", "x21", "x22", "x23", "x28", "x29", "x30", "x8"];
    for (slot, register) in homes.iter().enumerate() {
        access(&mut out, "str", register, saved + slot as u64 * 8);
    }
    for (slot, register) in kept_registers().enumerate() {
        access(&mut out, "str", register, kept + slot as u64 * 8);
    }
    let mut incoming = stacked_first(&from.params, &images.params);
    incoming.reverse();
    for (piece, image) in incoming {
        keep(&mut out, piece, image, ("sp", frame));
    }
    // Values passed by address; general registers other than x9 are intact.
    for ((passing, image), value) in from.params.iter().zip(&images.params).zip(&shape.params) {
        match passing {
            Passing::Pointer(Place::General(id)) => {
                copy(&mut out, &format!("x{id}"), "sp", *image, value.size);
            }
            Passing::Pointer(Place::Stack(at)) => {
                access(&mut out, "ldr", "x10", frame + at);
                copy(&mut out, "x10", "sp", *image, value.size);
            }
            _ => {}
        }
    }
    for (piece, image) in stacked_first(&to.params, &images.params) {
        pass(&mut out, piece, image);
    }
    if to.result.is_none() {
        if from.result.is_none() {
            access(&mut out, "ldr", "x0", saved + 64);
        } else {
            add(&mut out, "x0", "sp", images.result);
        }
    }
    put!(out, "mov x28, sp");
    put!(out, "bl @{target}");
    if let Ok(words) = u16::try_from((saved + 56) / 8) {
        put!(out, ".u32 {}", depth_mark(words));
    }
    put!(out, "mov sp, x28");
    for piece in to.result.iter().flatten() {
        keep(&mut out, sysv_result(*piece), images.result, ("sp", 0));
    }
    for piece in from.result.iter().flatten() {
        pass(&mut out, *piece, images.result);
    }
    for (slot, register) in homes[..8].iter().enumerate() {
        access(&mut out, "ldr", register, saved + slot as u64 * 8);
    }
    for (slot, register) in kept_registers().enumerate() {
        access(&mut out, "ldr", register, kept + slot as u64 * 8);
    }
    add(&mut out, "sp", "sp", frame);
    put!(out, "ret");
    out.push_str("}\n");
    out
}

fn kept_registers() -> impl Iterator<Item = &'static str> {
    KEPT_PAIRS
        .iter()
        .flat_map(|(first, second)| [*first, *second])
        .chain(["d14", "d15"])
}
