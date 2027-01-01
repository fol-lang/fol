//! The table of the source lines that the calls of a program come from. The
//! runtime module `place` reads it.

use asma::diag::Span;
use asma::ir::{
    AssembledModule, AssembledSection, DefinedSymbol, FunctionItem, Instruction, Operand,
    RelocKind, SectionKind,
};
use fol_lower::{LoweredWorkspace, SourcePlace};
use fol_types::tables::HashMap;
use std::sync::Arc;

/// The table and the start of the code that its offsets count from.
pub const TABLE: &str = "__fol_places";
pub const CODE: &str = "__fol_code";
/// The first header of the program, which the linker names.
pub const IMAGE: &str = "__ehdr_start";
/// Starts the label that puts a place before a translated call.
const MARK: &str = ".Lplace_";
/// Marks an entry that stands for its own call alone.
const ALONE: u32 = 1 << 31;
const LINE_BITS: u32 = 20;
const FILE_BITS: u32 = 11;

/// A source file, and its name in messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub path: Arc<str>,
    pub shown: String,
}

/// Adds the files of `more`, and returns the number of each.
pub fn join(files: &mut Vec<SourceFile>, more: &[SourceFile]) -> Vec<usize> {
    let numbers = more.iter().map(|one| {
        let known = files.iter().position(|file| file.path == one.path);
        known.unwrap_or_else(|| {
            files.push(one.clone());
            files.len() - 1
        })
    });
    numbers.collect()
}

/// The files that calls come from, numbered as they are met.
#[derive(Clone, Default)]
pub struct Files {
    names: Vec<Arc<str>>,
    numbers: HashMap<Arc<str>, usize>,
}

impl Files {
    /// The place as an instruction carries it.
    pub fn span(&mut self, place: &SourcePlace) -> Span {
        Span::new(place.line, 0, self.number(&place.file), 0)
    }

    fn number(&mut self, name: &Arc<str>) -> usize {
        match self.numbers.get(name) {
            Some(&file) => file,
            None => {
                let file = self.names.len();
                self.names.push(name.clone());
                self.numbers.insert(name.clone(), file);
                file
            }
        }
    }

    /// Adds the files of a part, and returns the new number of each.
    pub fn join(&mut self, part: Self) -> Vec<usize> {
        part.names.iter().map(|name| self.number(name)).collect()
    }

    /// The files with the names that messages show.
    pub fn sources(&self, workspace: &LoweredWorkspace) -> Vec<SourceFile> {
        let names = self.names.iter().map(|path| SourceFile {
            path: path.clone(),
            shown: workspace.shown_file(path),
        });
        names.collect()
    }
}

/// The place that a call carries. The column of one that the assembler read is
/// never zero.
pub fn place_of(call: &Instruction) -> Option<Span> {
    call.span.filter(|span| span.column == 0)
}

/// Gives the place of an instruction the new number of its file.
pub fn renumber(inst: &mut Instruction, files: &[usize]) {
    if place_of(inst).is_some() {
        let span = inst.span.as_mut().expect("the instruction has a place");
        span.offset = files[span.offset];
    }
}

/// The label for a translated call, the `number`th in its function.
pub fn mark(number: usize, place: Span) -> String {
    format!("{MARK}{number}_{}_{}", place.line, place.offset)
}

fn marked(label: &str) -> Option<u32> {
    let mut parts = label.strip_prefix(MARK)?.split('_').skip(1);
    let line = parts.next()?.parse().ok()?;
    Some(packed(line, parts.next()?.parse().ok()?))
}

/// A place in one word, zero if it does not fit.
pub fn packed(line: u32, file: usize) -> u32 {
    match u32::try_from(file) {
        Ok(file) if file < 1 << FILE_BITS && line < 1 << LINE_BITS => file << LINE_BITS | line,
        _ => 0,
    }
}

/// A call to a symbol, or to an address, with its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Call {
    pub(super) direct: bool,
    pub(super) place: u32,
}

impl Call {
    /// The call with its place where `find` has the file and the line now.
    pub fn moved(self, find: impl FnOnce(usize, u32) -> Option<(usize, u32)>) -> Option<Self> {
        if self.place == 0 {
            return Some(self);
        }
        let (file, line) = (self.place >> LINE_BITS, self.place & ((1 << LINE_BITS) - 1));
        let (file, line) = find(file as usize, line)?;
        let place = packed(line, file);
        Some(Self { place, ..self })
    }
}

pub fn calls(items: &[FunctionItem]) -> Vec<Call> {
    let mut found = Vec::new();
    let mut before = 0;
    for item in items {
        let inst = match item {
            FunctionItem::Label { name, .. } => {
                before = marked(name).unwrap_or(before);
                continue;
            }
            FunctionItem::Inst(inst) => inst,
            _ => continue,
        };
        let is_named = matches!(
            inst.operands.first(),
            Some(Operand::Symbol(_) | Operand::Label(_))
        );
        match inst.mnemonic.as_str() {
            "call" => found.push(Call {
                direct: is_named,
                place: place_of(inst).map_or_else(
                    || std::mem::take(&mut before),
                    |span| packed(span.line, span.offset),
                ),
            }),
            name @ ("bl" | "blr" | "jalr") => found.push(Call {
                direct: name == "bl",
                place: std::mem::take(&mut before),
            }),
            _ => {}
        }
    }
    found
}

/// The entries of a table, by ascending address.
#[derive(Default)]
struct Entries {
    list: Vec<(u32, u32)>,
    /// The places of the calls since the last entry whose addresses are unknown.
    skipped: Vec<u32>,
}

impl Entries {
    fn add(&mut self, address: u32, place: u32) {
        let alone = self.skipped.drain(..).any(|skipped| skipped != place);
        match self.list.last_mut() {
            Some(last) if last.1 == place && !alone => last.0 = address,
            _ => {
                let mark = if alone { ALONE } else { 0 };
                self.list.push((address, place | mark));
            }
        }
    }

    /// The entries as numbers that count from the entry before, padded to words.
    fn packed(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        let (mut address, mut line, mut file) = (0, 0, 0);
        for &(to, place) in &self.list {
            write_number(&mut bytes, to - address);
            address = to;
            let alone = u32::from(place & ALONE != 0);
            let place = place & !ALONE;
            if place == 0 {
                write_number(&mut bytes, alone);
                continue;
            }
            let (next_file, next_line) = (place >> LINE_BITS, place & ((1 << LINE_BITS) - 1));
            let by = next_line as i32 - line;
            let step = ((by << 1) ^ (by >> 31)) as u32 + 1;
            let moves = u32::from(next_file != file);
            write_number(&mut bytes, step << 2 | moves << 1 | alone);
            if next_file != file {
                write_number(&mut bytes, next_file);
            }
            (line, file) = (next_line as i32, next_file);
        }
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        bytes
    }
}

/// Appends a number in groups of seven bits, the lowest first.
fn write_number(bytes: &mut Vec<u8>, mut number: u32) {
    while number > 0x7f {
        bytes.push(number as u8 | 0x80);
        number >>= 7;
    }
    bytes.push(number as u8);
}

/// The offsets after the calls to symbols in the code.
fn returns(text: &AssembledSection) -> Vec<u64> {
    const CALL: u8 = 0xe8;
    // How far behind its relocation a call returns, if it is a call.
    let behind = |kind, offset: u64| {
        let at = offset as usize;
        match kind {
            RelocKind::X86Plt32 => (at > 0 && text.bytes[at - 1] == CALL).then_some(4),
            RelocKind::Aarch64Call26 => Some(4),
            // The second of its instructions links ra, as a jump does not.
            RelocKind::RiscvCallPlt => (text.bytes[at + 4] & 0x80 != 0).then_some(8),
            _ => None,
        }
    };
    let relocations = text.relocations.iter();
    relocations
        .filter_map(|found| Some(found.offset + behind(found.kind, found.offset)?))
        .collect()
}

/// Adds the table for the calls of each function of the module, with the names
/// of its files.
pub fn add_table(calls: Vec<Vec<Call>>, assembled: &mut AssembledModule, files: &[String]) {
    let Some(text) = assembled.sections.first_mut() else {
        return;
    };
    let returns = returns(text);
    let mut rest = returns.as_slice();
    let mut entries = Entries::default();
    let first = text.symbols.len() - calls.len();
    for (calls, symbol) in calls.into_iter().zip(&text.symbols[first..]) {
        let end = symbol.offset + symbol.size;
        let inside = rest.partition_point(|&address| address <= end);
        let (own, later) = rest.split_at(inside);
        rest = later;
        if calls.iter().filter(|call| call.direct).count() != own.len() {
            entries.skipped.push(ALONE);
            continue;
        }
        let mut own = own.iter();
        for call in calls {
            match if call.direct { own.next() } else { None } {
                Some(&address) => entries.add(address as u32, call.place),
                None => entries.skipped.push(call.place),
            }
        }
    }
    text.symbols.push(data_symbol(CODE, 0));

    let packed = entries.packed();
    let names_at = 8 + packed.len();
    let mut table = Vec::new();
    table.extend_from_slice(&(entries.list.len() as u32).to_le_bytes());
    table.extend_from_slice(&(names_at as u32).to_le_bytes());
    table.extend_from_slice(&packed);
    let mut word = |value: u32| table.extend_from_slice(&value.to_le_bytes());
    let mut name_at = names_at + 4 * files.len();
    for name in files {
        word(name_at as u32);
        name_at += name.len() + 1;
    }
    for name in files {
        table.extend_from_slice(name.as_bytes());
        table.push(0);
    }
    let sections = &mut assembled.sections;
    let known = sections
        .iter()
        .position(|section| section.kind == SectionKind::Rodata);
    let constants = match known {
        Some(at) => &mut sections[at],
        None => {
            sections.push(AssembledSection {
                name: ".rodata".to_string(),
                kind: SectionKind::Rodata,
                align: 8,
                bytes: Vec::new(),
                symbols: Vec::new(),
                relocations: Vec::new(),
                unwinds: Vec::new(),
            });
            let last = sections.len() - 1;
            &mut sections[last]
        }
    };
    let start = constants.bytes.len().next_multiple_of(4);
    constants.bytes.resize(start, 0);
    constants.bytes.append(&mut table);
    constants.symbols.push(data_symbol(TABLE, start as u64));
}

fn data_symbol(name: &str, offset: u64) -> DefinedSymbol {
    DefinedSymbol {
        name: name.to_string(),
        offset,
        size: 0,
        export: false,
        is_function: false,
    }
}
