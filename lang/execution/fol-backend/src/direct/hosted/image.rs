//! Lays out a position-independent program and writes its file.

use super::library::Import;
use super::object::{Fix, Object, Place, Refusal, Symbol};
use super::{Program, HEADER};
use std::collections::HashMap;

const PAGE: u64 = 4096;
const FILE_HEADER: u64 = 64;
const PROGRAM_HEADER: u64 = 56;
const PROGRAM_HEADERS: u64 = 10;
const SYMBOL: u64 = 24;
const RELOCATION: u64 = 24;
/// A jump to an imported function, through its address in the table.
const JUMP: u64 = 8;

const ALLOCATED: u64 = 2;
const WRITABLE: u64 = 1;
const EXECUTABLE: u64 = 4;

const PROGBITS: u32 = 1;
const SYMTAB: u32 = 2;
const STRTAB: u32 = 3;
const RELA: u32 = 4;
const HASH: u32 = 5;
const DYNAMIC: u32 = 6;
const NOBITS: u32 = 8;
const DYNSYM: u32 = 11;
const NEEDED_VERSIONS: u32 = 0x6fff_fffe;
const SYMBOL_VERSIONS: u32 = 0x6fff_ffff;

/// The parts of the file, in its order.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Loader,
    Hash,
    Symbols,
    Names,
    Versions,
    Needed,
    Bindings,
    FrameIndex,
    Frames,
    Constants,
    Jumps,
    Code,
    Dynamic,
    Table,
    Data,
    Zeroed,
}

/// Name, kind, flags, alignment, and size of an entry of each part.
type Shape = (&'static str, u32, u64, u64, u64);

const PARTS: [(Part, Shape); 16] = [
    (Part::Loader, (".interp", PROGBITS, 0, 1, 0)),
    (Part::Hash, (".hash", HASH, 0, 8, 4)),
    (Part::Symbols, (".dynsym", DYNSYM, 0, 8, SYMBOL)),
    (Part::Names, (".dynstr", STRTAB, 0, 1, 0)),
    (Part::Versions, (".gnu.version", SYMBOL_VERSIONS, 0, 2, 2)),
    (Part::Needed, (".gnu.version_r", NEEDED_VERSIONS, 0, 8, 0)),
    (Part::Bindings, (".rela.dyn", RELA, 0, 8, RELOCATION)),
    (Part::FrameIndex, (".eh_frame_hdr", PROGBITS, 0, 4, 0)),
    (Part::Frames, (".eh_frame", PROGBITS, 0, 8, 0)),
    (Part::Constants, (".rodata", PROGBITS, 0, 1, 0)),
    (Part::Jumps, (".plt", PROGBITS, EXECUTABLE, 16, JUMP)),
    (Part::Code, (".text", PROGBITS, EXECUTABLE, 16, 0)),
    (Part::Dynamic, (".dynamic", DYNAMIC, WRITABLE, 8, 16)),
    (Part::Table, (".got", PROGBITS, WRITABLE, 8, 8)),
    (Part::Data, (".data", PROGBITS, WRITABLE, 1, 0)),
    (Part::Zeroed, (".bss", NOBITS, WRITABLE, 1, 0)),
];

/// The parts that start a segment, which lasts to the next of them.
const SEGMENTS: [Part; 4] = [Part::Loader, Part::Jumps, Part::Dynamic, Part::Data];

fn part_of(place: Place) -> Part {
    match place {
        Place::Frames => Part::Frames,
        Place::Constants => Part::Constants,
        Place::Code => Part::Code,
        Place::Data => Part::Data,
        Place::Zeroed => Part::Zeroed,
    }
}

/// Appends little-endian fields.
#[derive(Default)]
struct Fields(Vec<u8>);

impl Fields {
    fn half(&mut self, value: u16) -> &mut Self {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    fn word(&mut self, value: u32) -> &mut Self {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    fn wide(&mut self, value: u64) -> &mut Self {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    /// Appends a text with a zero byte behind it, and returns where it starts.
    fn text(&mut self, text: &str) -> u32 {
        let at = self.0.len() as u32;
        self.0.extend_from_slice(text.as_bytes());
        self.0.push(0);
        at
    }
}

/// Where a part lies, in memory and in the file.
#[derive(Clone, Copy, Default)]
struct Span {
    address: u64,
    offset: u64,
    size: u64,
    align: u64,
}

pub struct Image<'a> {
    program: &'a Program<'a>,
    imports: &'a [(&'a str, Import)],
    numbers: HashMap<&'a str, usize>,
    loader: &'a str,
    /// The offset of each section of each object in its part.
    offsets: Vec<Vec<u64>>,
    spans: [Span; PARTS.len()],
    names: Fields,
    libraries: Vec<u32>,
    versions: Fields,
    needed: Fields,
    symbols: Fields,
}

impl<'a> Image<'a> {
    pub fn new(
        program: &'a Program<'a>,
        loader: &'a str,
        imports: &'a [(&'a str, Import)],
    ) -> Self {
        let names = imports.iter().enumerate();
        let mut image = Self {
            program,
            imports,
            numbers: names.map(|(at, (name, _))| (*name, at)).collect(),
            loader,
            offsets: Vec::new(),
            spans: [Span::default(); PARTS.len()],
            names: Fields(vec![0]),
            libraries: Vec::new(),
            versions: Fields::default(),
            needed: Fields::default(),
            symbols: Fields(vec![0; SYMBOL as usize]),
        };
        image.describe_imports();
        image.lay_out();
        image
    }

    fn span(&self, part: Part) -> Span {
        self.spans[part as usize]
    }

    /// Writes the symbols that the program imports and the versions they need.
    fn describe_imports(&mut self) {
        const GLOBAL_FUNCTION: u8 = 0x12;
        const UNVERSIONED: u16 = 1;
        self.versions.half(0);
        let mut libraries: Vec<(&str, Vec<&str>)> = Vec::new();
        let mut number = UNVERSIONED;
        let mut numbers = HashMap::new();
        for (name, import) in self.imports {
            let name = self.names.text(name);
            self.symbols.word(name).0.extend([GLOBAL_FUNCTION, 0]);
            self.symbols.half(0).wide(0).wide(0);
            let known = libraries
                .iter()
                .position(|(name, _)| *name == import.library);
            let library = known.unwrap_or_else(|| {
                libraries.push((import.library, Vec::new()));
                libraries.len() - 1
            });
            let Some(version) = import.version.as_deref() else {
                self.versions.half(UNVERSIONED);
                continue;
            };
            let number = *numbers.entry((library, version)).or_insert_with(|| {
                libraries[library].1.push(version);
                number += 1;
                number
            });
            self.versions.half(number);
        }

        const ENTRY: u32 = 16;
        let count = libraries
            .iter()
            .filter(|(_, versions)| !versions.is_empty());
        let mut left = count.count();
        for (at, (library, versions)) in libraries.iter().enumerate() {
            let library = self.names.text(library);
            self.libraries.push(library);
            if versions.is_empty() {
                continue;
            }
            left -= 1;
            let size = ENTRY * (1 + versions.len() as u32);
            let next = if left == 0 { 0 } else { size };
            self.needed.half(1).half(versions.len() as u16);
            self.needed.word(library).word(ENTRY).word(next);
            for (index, version) in versions.iter().enumerate() {
                let is_last = index + 1 == versions.len();
                let name = self.names.text(version);
                self.needed.word(name_hash(version)).half(0);
                self.needed.half(numbers[&(at, *version)]).word(name);
                self.needed.word(if is_last { 0 } else { ENTRY });
            }
        }
    }

    /// Gives every section and every part its place.
    fn lay_out(&mut self) {
        let mut sizes = [0; PARTS.len()];
        let mut aligns = PARTS.map(|(_, (_, _, _, align, _))| align);
        for object in &self.program.objects {
            let place = |section: &super::object::Section<'_>| {
                let part = part_of(section.place) as usize;
                let start = u64::next_multiple_of(sizes[part], section.align);
                aligns[part] = aligns[part].max(section.align);
                sizes[part] = start
                    + match section.place {
                        Place::Frames => frames(section.bytes).0 as u64,
                        _ => section.size,
                    };
                start
            };
            self.offsets
                .push(object.sections.iter().map(place).collect());
        }
        let imports = self.imports.len() as u64;
        let mut set = |part: Part, size: u64| sizes[part as usize] = size;
        set(Part::Loader, self.loader.len() as u64 + 1);
        set(Part::Hash, 4 * (2 + 1 + 1 + imports));
        set(Part::Symbols, self.symbols.0.len() as u64);
        set(Part::Names, self.names.0.len() as u64);
        set(Part::Versions, self.versions.0.len() as u64);
        set(Part::Needed, self.needed.0.len() as u64);
        set(Part::Bindings, RELOCATION * imports);
        let entries = self.frame_count() as u64;
        set(Part::FrameIndex, 12 + 8 * entries);
        set(Part::Jumps, JUMP * imports);
        set(Part::Dynamic, self.dynamic().0.len() as u64);
        set(Part::Table, 8 * imports);
        // A zero length ends the frames.
        sizes[Part::Frames as usize] += 4;

        let mut offset = FILE_HEADER + PROGRAM_HEADER * PROGRAM_HEADERS;
        let mut address = offset;
        for (at, (part, (_, kind, ..))) in PARTS.iter().enumerate() {
            if at > 0 && SEGMENTS.contains(part) {
                address = address.next_multiple_of(PAGE) + offset % PAGE;
            }
            let start = address.next_multiple_of(aligns[at]);
            offset += start - address;
            address = start + sizes[at];
            self.spans[at] = Span {
                address: start,
                offset,
                size: sizes[at],
                align: aligns[at],
            };
            if *kind != NOBITS {
                offset += sizes[at];
            }
        }
    }

    fn frame_count(&self) -> usize {
        let sections = self.program.objects.iter().flat_map(|one| &one.sections);
        let sections = sections.filter(|section| section.place == Place::Frames);
        sections.map(|section| frames(section.bytes).1.len()).sum()
    }

    fn address_in(&self, object: usize, symbol: &Symbol<'_>) -> Option<u64> {
        let section = symbol.section?;
        let place = self.program.objects[object].sections[section].place;
        let part = self.span(part_of(place));
        Some(part.address + self.offsets[object][section] + symbol.offset)
    }

    /// Where a name leads: into the program or to the jump of an import.
    fn address_of(&self, name: &str) -> Option<u64> {
        if let Some(&(object, symbol)) = self.program.known.get(name) {
            return self.address_in(object, &self.program.objects[object].symbols[symbol]);
        }
        if name == HEADER {
            return Some(0);
        }
        let number = *self.numbers.get(name)? as u64;
        Some(self.span(Part::Jumps).address + JUMP * number)
    }

    fn dynamic(&self) -> Fields {
        const NEEDED: u64 = 1;
        const BIND_NOW: u64 = 8;
        const NOW_AND_MOVABLE: u64 = 0x0800_0001;
        let mut fields = Fields::default();
        let mut set = |tag: u64, value: u64| _ = fields.wide(tag).wide(value);
        for &library in &self.libraries {
            set(NEEDED, library.into());
        }
        set(4, self.span(Part::Hash).address);
        set(5, self.span(Part::Names).address);
        set(6, self.span(Part::Symbols).address);
        set(10, self.span(Part::Names).size);
        set(11, SYMBOL);
        set(7, self.span(Part::Bindings).address);
        set(8, self.span(Part::Bindings).size);
        set(9, RELOCATION);
        if !self.needed.0.is_empty() {
            let versions = self.needed.0.chunks_exact(16);
            // Each library starts with its count of versions behind a one.
            let mut left = 0;
            let mut count = 0;
            for entry in versions {
                if left == 0 {
                    count += 1;
                    left = u16::from_le_bytes([entry[2], entry[3]]);
                } else {
                    left -= 1;
                }
            }
            set(0x6fff_fff0, self.span(Part::Versions).address);
            set(0x6fff_fffe, self.span(Part::Needed).address);
            set(0x6fff_ffff, count);
        }
        set(30, BIND_NOW);
        set(0x6fff_fffb, NOW_AND_MOVABLE);
        set(21, 0);
        set(0, 0);
        fields
    }

    pub fn write(self) -> Result<Vec<u8>, Refusal> {
        let zeroed = self.span(Part::Zeroed);
        let mut file = vec![0; zeroed.offset as usize];
        self.write_sections(&mut file)?;
        self.write_tables(&mut file);
        self.write_frame_index(&mut file);
        let sections = self.write_symbols(&mut file);
        self.write_headers(&mut file, sections)?;
        Ok(file)
    }

    fn put(&self, file: &mut [u8], part: Part, bytes: &[u8]) {
        let start = self.span(part).offset as usize;
        file[start..start + bytes.len()].copy_from_slice(bytes);
    }

    fn write_sections(&self, file: &mut [u8]) -> Result<(), Refusal> {
        const NOP: u8 = 0x90;
        let code = self.span(Part::Code);
        file[code.offset as usize..][..code.size as usize].fill(NOP);
        for (number, object) in self.program.objects.iter().enumerate() {
            for (section, &within) in object.sections.iter().zip(&self.offsets[number]) {
                let part = self.span(part_of(section.place));
                let bytes = match section.place {
                    Place::Frames => &section.bytes[..frames(section.bytes).0],
                    Place::Zeroed => continue,
                    _ => section.bytes,
                };
                let start = (part.offset + within) as usize;
                let target = &mut file[start..start + bytes.len()];
                target.copy_from_slice(bytes);
                self.fix(
                    target,
                    part.address + within,
                    number,
                    object,
                    &section.fixes,
                )?;
            }
        }
        Ok(())
    }

    fn fix(
        &self,
        bytes: &mut [u8],
        address: u64,
        number: usize,
        object: &Object<'_>,
        fixes: &[Fix],
    ) -> Result<(), Refusal> {
        for fix in fixes {
            let symbol = object.symbols.get(fix.symbol);
            let symbol = symbol.ok_or("a relocation names no symbol")?;
            let target = match symbol.section {
                Some(_) => self.address_in(number, symbol),
                None => self.address_of(symbol.name),
            };
            let target = target.ok_or_else(|| format!("nothing defines '{}'", symbol.name))?;
            let distance = target as i64 + fix.addend - (address + fix.offset) as i64;
            let distance = i32::try_from(distance).map_err(|_| "the program is too large")?;
            let at = fix.offset as usize;
            let field = bytes.get_mut(at..at + 4);
            let field = field.ok_or("a relocation lies outside its section")?;
            field.copy_from_slice(&distance.to_le_bytes());
        }
        Ok(())
    }

    /// Writes what the loader reads, and the jumps to imported functions.
    fn write_tables(&self, file: &mut [u8]) {
        const BIND: u64 = 6;
        self.put(file, Part::Loader, self.loader.as_bytes());
        self.put(file, Part::Symbols, &self.symbols.0);
        self.put(file, Part::Names, &self.names.0);
        self.put(file, Part::Versions, &self.versions.0);
        self.put(file, Part::Needed, &self.needed.0);
        self.put(file, Part::Dynamic, &self.dynamic().0);

        // One bucket chains all symbols.
        let count = self.imports.len() as u32 + 1;
        let mut hash = Fields::default();
        hash.word(1).word(count).word(u32::from(count > 1)).word(0);
        (2..=count).for_each(|next| _ = hash.word(if next == count { 0 } else { next }));
        self.put(file, Part::Hash, &hash.0);

        let (jumps, table) = (self.span(Part::Jumps), self.span(Part::Table));
        let mut bindings = Fields::default();
        let mut code = Fields::default();
        for number in 0..self.imports.len() as u64 {
            let slot = table.address + 8 * number;
            bindings.wide(slot).wide((number + 1) << 32 | BIND).wide(0);
            // jmp [rip + slot]; int3; int3
            let next = jumps.address + JUMP * number + 6;
            code.half(0x25ff).word((slot - next) as u32).half(0xcccc);
        }
        self.put(file, Part::Bindings, &bindings.0);
        self.put(file, Part::Jumps, &code.0);
    }

    /// Writes the table that finds the frame of a function by its address.
    fn write_frame_index(&self, file: &mut [u8]) {
        let (index, part) = (self.span(Part::FrameIndex), self.span(Part::Frames));
        let mut entries: Vec<(i32, i32)> = Vec::new();
        for (object, offsets) in self.program.objects.iter().zip(&self.offsets) {
            for (section, &within) in object.sections.iter().zip(offsets) {
                if section.place != Place::Frames {
                    continue;
                }
                for start in frames(section.bytes).1 {
                    let at = within + start as u64;
                    let field = (part.offset + at + 8) as usize;
                    let distance = file[field..field + 4].try_into().expect("four bytes");
                    let distance = i64::from(i32::from_le_bytes(distance));
                    let frame = (part.address + at) as i64;
                    let from_index = |address: i64| (address - index.address as i64) as i32;
                    entries.push((from_index(frame + 8 + distance), from_index(frame)));
                }
            }
        }
        entries.sort_unstable();
        // Version one, a distance to the frames, a count of four bytes, and a
        // table of distances from its own start.
        let mut fields = Fields(vec![1, 0x1b, 0x03, 0x3b]);
        fields.word((part.address - index.address - 4) as u32);
        fields.word(entries.len() as u32);
        for (function, frame) in entries {
            fields.word(function as u32).word(frame as u32);
        }
        self.put(file, Part::FrameIndex, &fields.0);
    }

    /// Appends the symbols of the program, those of single objects first, and
    /// returns the headers of the sections that hold them.
    fn write_symbols(&self, file: &mut Vec<u8>) -> Vec<Fields> {
        file.resize(file.len().next_multiple_of(8), 0);
        let mut table = Fields(vec![0; SYMBOL as usize]);
        let mut names = Fields(vec![0]);
        let mut locals = 0;
        for wants_global in [false, true] {
            for (number, object) in self.program.objects.iter().enumerate() {
                for symbol in &object.symbols {
                    let is_internal = symbol.name.is_empty() || symbol.name.starts_with(".L");
                    let (Some(address), Some(section)) =
                        (self.address_in(number, symbol), symbol.section)
                    else {
                        continue;
                    };
                    if symbol.is_global != wants_global || is_internal {
                        continue;
                    }
                    let kind = if symbol.is_function { 2 } else { 0 };
                    let part = part_of(object.sections[section].place) as u16;
                    let name = names.text(symbol.name);
                    let info = u8::from(wants_global) << 4 | kind;
                    table.word(name).0.extend([info, 0]);
                    table.half(part + 1).wide(address).wide(symbol.size);
                }
            }
            if !wants_global {
                locals = table.0.len() as u64 / SYMBOL;
            }
        }
        let count = PARTS.len() as u32 + 1;
        let mut section_names = Fields(vec![0]);
        let mut headers = vec![Fields(vec![0; 64])];
        for (at, (part, (name, kind, flags, _, entry))) in PARTS.into_iter().enumerate() {
            let link = match part {
                Part::Hash | Part::Versions | Part::Bindings => Part::Symbols as u32 + 1,
                Part::Symbols | Part::Needed | Part::Dynamic => Part::Names as u32 + 1,
                _ => 0,
            };
            let info = match part {
                Part::Symbols => 1,
                Part::Needed => self.libraries.len() as u32,
                _ => 0,
            };
            let name = section_names.text(name);
            let span = self.spans[at];
            headers.push(section(
                [name, kind],
                [flags | ALLOCATED, span.address, span.offset, span.size],
                [link, info],
                [span.align, entry],
            ));
        }
        let mut append = |bytes: &[u8], kind: [u32; 2], links: [u32; 2], shape: [u64; 2]| {
            let place = [0, 0, file.len() as u64, bytes.len() as u64];
            headers.push(section(kind, place, links, shape));
            file.extend_from_slice(bytes);
        };
        let kinds = [
            [section_names.text(".symtab"), SYMTAB],
            [section_names.text(".strtab"), STRTAB],
            [section_names.text(".shstrtab"), STRTAB],
        ];
        append(&table.0, kinds[0], [count + 1, locals as u32], [8, SYMBOL]);
        append(&names.0, kinds[1], [0, 0], [1, 0]);
        append(&section_names.0, kinds[2], [0, 0], [1, 0]);
        headers
    }

    fn write_headers(&self, file: &mut Vec<u8>, sections: Vec<Fields>) -> Result<(), Refusal> {
        const SHARED: u16 = 3;
        const X86_64: u16 = 62;
        file.resize(file.len().next_multiple_of(8), 0);
        let table = file.len() as u64;
        let count = sections.len() as u16;
        file.extend(sections.into_iter().flat_map(|header| header.0));

        let entry = self
            .address_of("_start")
            .ok_or("the program has no start")?;
        let mut fields = Fields(b"\x7fELF\x02\x01\x01".to_vec());
        fields.0.resize(16, 0);
        fields.half(SHARED).half(X86_64).word(1);
        fields.wide(entry).wide(FILE_HEADER).wide(table).word(0);
        fields.half(FILE_HEADER as u16).half(PROGRAM_HEADER as u16);
        fields.half(PROGRAM_HEADERS as u16).half(64);
        fields.half(count).half(count - 1);

        const READ: u32 = 4;
        const WRITE: u32 = 2;
        const EXECUTE: u32 = 1;
        let mut segment = |kind: u32, flags: u32, span: Span, memory: u64| {
            fields.word(kind).word(flags).wide(span.offset);
            fields.wide(span.address).wide(span.address);
            fields.wide(span.size).wide(memory).wide(span.align);
        };
        let headers = Span {
            address: FILE_HEADER,
            offset: FILE_HEADER,
            size: PROGRAM_HEADER * PROGRAM_HEADERS,
            align: 8,
        };
        let whole = |part: Part| (self.span(part), self.span(part).size);
        segment(6, READ, headers, headers.size);
        let (loader, size) = whole(Part::Loader);
        segment(3, READ, loader, size);

        let table = self.span(Part::Table);
        // The loader protects whole pages of what it has bound.
        let bound = (table.address + table.size).next_multiple_of(PAGE);
        let starts = SEGMENTS.map(|part| part as usize);
        for (at, flags) in [READ, READ | EXECUTE, READ | WRITE, READ | WRITE]
            .into_iter()
            .enumerate()
        {
            let end = starts.get(at + 1).copied().unwrap_or(PARTS.len());
            let last = self.spans[end - 1];
            let mut span = self.spans[starts[at]];
            if at == 0 {
                span = Span::default();
            }
            let memory = match PARTS[starts[at]].0 {
                Part::Dynamic => bound,
                _ => last.address + last.size,
            } - span.address;
            span.size = match PARTS[end - 1].0 {
                Part::Zeroed => last.offset,
                _ => last.offset + last.size,
            } - span.offset;
            span.align = PAGE;
            segment(1, flags, span, memory);
        }
        let (dynamic, size) = whole(Part::Dynamic);
        segment(2, READ | WRITE, dynamic, size);
        let (index, size) = whole(Part::FrameIndex);
        segment(0x6474_e550, READ, index, size);
        segment(0x6474_e551, READ | WRITE, Span::default(), 0);
        let bound_part = Span {
            size: table.address + table.size - dynamic.address,
            align: 1,
            ..dynamic
        };
        segment(0x6474_e552, READ, bound_part, bound - dynamic.address);
        file[..fields.0.len()].copy_from_slice(&fields.0);
        Ok(())
    }
}

fn section(kind: [u32; 2], place: [u64; 4], links: [u32; 2], shape: [u64; 2]) -> Fields {
    let mut fields = Fields::default();
    kind.into_iter().for_each(|field| _ = fields.word(field));
    place.into_iter().for_each(|field| _ = fields.wide(field));
    links.into_iter().for_each(|field| _ = fields.word(field));
    shape.into_iter().for_each(|field| _ = fields.wide(field));
    fields
}

/// The length of the frames of an object without the zero that ends them, and
/// where each description of a function starts.
fn frames(bytes: &[u8]) -> (usize, Vec<usize>) {
    let word = |at: usize| {
        let field = bytes.get(at..at + 4)?;
        Some(u32::from_le_bytes(field.try_into().ok()?) as usize)
    };
    let mut functions = Vec::new();
    let mut at = 0;
    while let (Some(length @ 1..), Some(common)) = (word(at), word(at + 4)) {
        if common != 0 {
            functions.push(at);
        }
        at += 4 + length;
    }
    (at.min(bytes.len()), functions)
}

/// The hash of a name that the loader compares versions by.
fn name_hash(name: &str) -> u32 {
    name.bytes().fold(0, |hash: u32, byte| {
        let hash = (hash << 4).wrapping_add(byte.into());
        let high = hash & 0xf000_0000;
        (hash ^ high >> 24) & !high
    })
}
