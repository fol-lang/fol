//! Reads the objects that a program is linked from, alone or in archives, and
//! what shared libraries offer.

use super::machine::{Form, Machine};
use fol_types::tables::HashMap;

/// Why a file cannot be linked here.
pub type Refusal = String;

const HEADER: usize = 64;
const SECTION_HEADER: usize = 64;
const SYMBOL: usize = 24;
const RELOCATION: usize = 24;

const PROGBITS: u32 = 1;
const SYMTAB: u32 = 2;
const RELA: u32 = 4;
const NOBITS: u32 = 8;
const DYNSYM: u32 = 11;
const X86_64_UNWIND: u32 = 0x7000_0001;
const VERSIONS: u32 = 0x6fff_fffd;
const SYMBOL_VERSIONS: u32 = 0x6fff_ffff;

const WRITABLE: u64 = 1;
const LOADED: u64 = 2;
const EXECUTABLE: u64 = 4;
const THREAD_LOCAL: u64 = 0x400;

/// Little-endian fields of a file, zero beyond its end.
#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn field<const N: usize>(self, at: usize) -> [u8; N] {
        let found = at.checked_add(N).and_then(|end| self.0.get(at..end));
        found.map_or([0; N], |bytes| bytes.try_into().expect("the length fits"))
    }

    fn half(self, at: usize) -> u16 {
        u16::from_le_bytes(self.field(at))
    }

    fn word(self, at: usize) -> u32 {
        u32::from_le_bytes(self.field(at))
    }

    fn wide(self, at: usize) -> u64 {
        u64::from_le_bytes(self.field(at))
    }

    fn part(self, at: usize, size: usize) -> Option<&'a [u8]> {
        self.0.get(at..at.checked_add(size)?)
    }

    /// The text that a zero byte ends.
    fn text(self, at: usize) -> Option<&'a str> {
        let rest = self.0.get(at..)?;
        let end = rest.iter().position(|&byte| byte == 0)?;
        std::str::from_utf8(&rest[..end]).ok()
    }
}

#[derive(Clone, Copy)]
struct Header<'a> {
    name: &'a str,
    kind: u32,
    flags: u64,
    bytes: &'a [u8],
    size: u64,
    link: usize,
    info: usize,
    align: u64,
}

fn headers(file: &[u8], kind: u16, machine: u16) -> Result<Vec<Header<'_>>, Refusal> {
    let bytes = Bytes(file);
    let is_ours = file.starts_with(b"\x7fELF\x02\x01")
        && file.len() >= HEADER
        && bytes.half(16) == kind
        && bytes.half(18) == machine;
    if !is_ours {
        return Err("a file is not an ELF file of the expected kind and processor".to_string());
    }
    let broken = || "a file has broken section headers".to_string();
    let table = bytes.wide(40) as usize;
    let at = |index: usize| table + index * SECTION_HEADER;
    let contents = |at: usize| match bytes.word(at + 4) {
        NOBITS => Some(&[][..]),
        _ => bytes.part(bytes.wide(at + 24) as usize, bytes.wide(at + 32) as usize),
    };
    let names = Bytes(contents(at(bytes.half(62).into())).ok_or_else(broken)?);
    (0..bytes.half(60).into())
        .map(|index| {
            let at = at(index);
            Some(Header {
                name: names.text(bytes.word(at) as usize)?,
                kind: bytes.word(at + 4),
                flags: bytes.wide(at + 8),
                bytes: contents(at)?,
                size: bytes.wide(at + 32),
                link: bytes.word(at + 40) as usize,
                info: bytes.word(at + 44) as usize,
                align: bytes.wide(at + 48).max(1),
            })
        })
        .collect::<Option<_>>()
        .ok_or_else(broken)
}

/// Where the bytes of a section go in a program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Frames,
    Constants,
    Code,
    Data,
    Zeroed,
}

pub struct Section<'a> {
    pub place: Place,
    pub bytes: &'a [u8],
    pub size: u64,
    pub align: u64,
    pub fixes: Vec<Fix>,
}

/// A place that depends on a symbol, by the number of that in its object.
pub struct Fix {
    pub offset: u64,
    pub symbol: usize,
    pub addend: i64,
    pub form: Form,
}

impl Fix {
    /// Writes a target into the bytes of a section that lies at an address.
    pub fn write(&self, bytes: &mut [u8], address: u64, target: u64) -> Result<(), Refusal> {
        let place = address + self.offset;
        let target = target.wrapping_add_signed(self.addend);
        self.form.write(bytes, self.offset as usize, place, target)
    }
}

#[derive(Clone, Copy)]
pub struct Symbol<'a> {
    pub name: &'a str,
    /// The section by its number among those of the object, unless the symbol is
    /// defined elsewhere.
    pub section: Option<usize>,
    pub offset: u64,
    pub size: u64,
    pub is_function: bool,
    pub is_global: bool,
}

pub struct Object<'a> {
    pub sections: Vec<Section<'a>>,
    pub symbols: Vec<Symbol<'a>>,
}

impl<'a> Object<'a> {
    pub fn read(file: &'a [u8], machine: &Machine) -> Result<Self, Refusal> {
        const RELOCATABLE: u16 = 1;
        let headers = headers(file, RELOCATABLE, machine.number)?;
        let mut sections: Vec<Section<'a>> = Vec::new();
        let mut numbers = vec![None; headers.len()];
        for (number, header) in numbers.iter_mut().zip(&headers) {
            if header.flags & LOADED == 0 || header.size == 0 {
                continue;
            }
            *number = Some(sections.len());
            sections.push(Section {
                place: place(header)?,
                bytes: header.bytes,
                size: header.size,
                align: header.align,
                fixes: Vec::new(),
            });
        }
        for header in headers.iter().filter(|header| header.kind == RELA) {
            if let Some(&Some(section)) = numbers.get(header.info) {
                sections[section].fixes = fixes(header, machine)?;
            }
        }
        let mut symbols = Vec::new();
        if let Some(table) = headers.iter().find(|header| header.kind == SYMTAB) {
            let names = headers.get(table.link).map_or(&[][..], |names| names.bytes);
            for entry in table.bytes.chunks_exact(SYMBOL) {
                symbols.push(symbol(Bytes(entry), Bytes(names), &numbers, &headers)?);
            }
        }
        for section in &mut sections {
            join_pairs(section, &symbols)?;
        }
        Ok(Self { sections, symbols })
    }

    /// Where the symbol of a fix lies, by a function that finds symbols.
    pub fn target_of(
        &self,
        fix: &Fix,
        find: impl Fn(&Symbol<'a>) -> Option<u64>,
    ) -> Result<u64, Refusal> {
        let symbol = self.symbols.get(fix.symbol);
        let symbol = symbol.ok_or("a relocation names no symbol")?;
        find(symbol).ok_or_else(|| format!("nothing defines '{}'", symbol.name))
    }
}

fn place(header: &Header<'_>) -> Result<Place, Refusal> {
    let is_known = matches!(header.kind, PROGBITS | NOBITS | X86_64_UNWIND);
    if !is_known || header.flags & THREAD_LOCAL != 0 {
        return Err(format!("section '{}' needs a full linker", header.name));
    }
    Ok(match header.name {
        ".eh_frame" => Place::Frames,
        _ if header.flags & EXECUTABLE != 0 => Place::Code,
        _ if header.kind == NOBITS => Place::Zeroed,
        _ if header.flags & WRITABLE != 0 => Place::Data,
        _ => Place::Constants,
    })
}

fn fixes(header: &Header<'_>, machine: &Machine) -> Result<Vec<Fix>, Refusal> {
    let entries = header.bytes.chunks_exact(RELOCATION).map(Bytes);
    let fixes = entries.map(|entry| {
        let kind = entry.word(8);
        let form = machine.form(kind);
        Ok(Fix {
            offset: entry.wide(0),
            symbol: entry.word(12) as usize,
            addend: entry.wide(16) as i64,
            form: form.ok_or_else(|| format!("relocation {kind} needs a full linker"))?,
        })
    });
    fixes.collect()
}

/// Gives the second instruction of each pair the target of the first, which its
/// own symbol names.
fn join_pairs(section: &mut Section<'_>, symbols: &[Symbol<'_>]) -> Result<(), Refusal> {
    let firsts = section.fixes.iter().filter(|fix| fix.form == Form::High);
    let firsts: HashMap<u64, (usize, i64)> = firsts
        .map(|fix| (fix.offset, (fix.symbol, fix.addend)))
        .collect();
    for fix in &mut section.fixes {
        if let Form::Low(_) = fix.form {
            let first = symbols.get(fix.symbol).map(|symbol| symbol.offset);
            let first = first.and_then(|at| Some((at, firsts.get(&at)?)));
            let (at, (symbol, addend)) = first.ok_or("half of an address stands alone")?;
            (fix.symbol, fix.addend) = (*symbol, *addend);
            fix.form = Form::Low(fix.offset - at);
        }
    }
    Ok(())
}

fn symbol<'a>(
    entry: Bytes<'_>,
    names: Bytes<'a>,
    numbers: &[Option<usize>],
    headers: &[Header<'_>],
) -> Result<Symbol<'a>, Refusal> {
    const LOCAL: u8 = 0;
    const GLOBAL: u8 = 1;
    const FUNCTION: u8 = 2;
    const FILE: u8 = 4;
    const UNDEFINED: usize = 0;
    let name = names.text(entry.word(0) as usize).unwrap_or_default();
    let ([info], section) = (entry.field(4), usize::from(entry.half(6)));
    let is_known = matches!(info >> 4, LOCAL | GLOBAL) && info & 15 <= FILE;
    let is_placed = section < headers.len() || info & 15 == FILE;
    if !is_known || !is_placed {
        return Err(format!("symbol '{name}' needs a full linker"));
    }
    // The start of an empty section stands for nothing.
    let number = numbers.get(section).copied().flatten();
    if number.is_none() && section != UNDEFINED && info >> 4 == GLOBAL {
        return Err(format!("symbol '{name}' lies in no loaded section"));
    }
    Ok(Symbol {
        name,
        section: number,
        offset: entry.wide(8),
        size: entry.wide(16),
        is_function: info & 15 == FUNCTION,
        is_global: info >> 4 == GLOBAL,
    })
}

/// The functions that a shared library offers, each with its version if it has
/// one.
pub fn offers(file: &[u8]) -> Result<HashMap<&str, Option<&str>>, Refusal> {
    const SHARED: u16 = 3;
    const HIDDEN: u16 = 0x8000;
    const FUNCTIONS: [u8; 2] = [2, 10];
    let headers = headers(file, SHARED, super::machine::X86_64.number)?;
    let find = |kind: u32| headers.iter().find(|header| header.kind == kind);
    let names = |header: &Header<'_>| {
        let names = headers.get(header.link);
        Bytes(names.map_or(&[][..], |names| names.bytes))
    };
    let mut versions: HashMap<u16, &str> = HashMap::default();
    if let Some(table) = find(VERSIONS) {
        let (bytes, names) = (Bytes(table.bytes), names(table));
        let mut at = 0;
        loop {
            let name = bytes.word(at + bytes.word(at + 12) as usize);
            if let Some(name) = names.text(name as usize) {
                versions.insert(bytes.half(at + 4), name);
            }
            match bytes.word(at + 16) {
                0 => break,
                next => at += next as usize,
            }
        }
    }
    let Some(table) = find(DYNSYM) else {
        return Err("a shared library has no symbols".to_string());
    };
    let numbers = find(SYMBOL_VERSIONS).map(|header| Bytes(header.bytes));
    let names = names(table);
    let mut found = HashMap::default();
    for (index, entry) in table.bytes.chunks_exact(SYMBOL).map(Bytes).enumerate() {
        let version = numbers.map_or(1, |numbers| numbers.half(2 * index));
        let ([info], is_defined) = (entry.field(4), entry.half(6) != 0);
        if !is_defined || version & HIDDEN != 0 || !FUNCTIONS.contains(&(info & 15)) {
            continue;
        }
        if let Some(name) = names.text(entry.word(0) as usize) {
            // The first version stands for the library itself.
            let version = versions.get(&version).filter(|_| version > 1);
            found.insert(name, version.copied());
        }
    }
    Ok(found)
}

/// The loader that a dynamic program names.
pub fn loader_of(file: &[u8]) -> Option<String> {
    const INTERPRETER: u32 = 3;
    const ENTRY: usize = 56;
    let bytes = Bytes(file);
    if !file.starts_with(b"\x7fELF\x02\x01") {
        return None;
    }
    let table = bytes.wide(32) as usize;
    let mut entries = (0..usize::from(bytes.half(56))).map(|index| table + index * ENTRY);
    let entry = entries.find(|&at| bytes.word(at) == INTERPRETER)?;
    bytes
        .text(bytes.wide(entry + 8) as usize)
        .map(str::to_string)
}
