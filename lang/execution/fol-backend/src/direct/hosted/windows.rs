//! Lays out a program for Windows and writes its file.

use super::image::{frames, section, Fields};
use super::object::{Object, Place, Refusal, Symbol};
use super::{Program, HEADER};
use std::collections::BTreeMap;

const PAGE: u64 = 4096;
const FILE_BLOCK: u64 = 512;
const PROGRAM_BASE: u64 = 0x1_4000_0000;
const LIBRARY_BASE: u64 = 0x1_8000_0000;
const HEADERS: u64 = 1024;
/// What the name of a function starts with where a program reads its address.
const IMPORTED: &str = "__imp_";

/// Functions by their library, for all that KERNEL32 does not hold.
const LIBRARIES: [(&str, &[&str]); 3] = [
    ("ADVAPI32.dll", &["SystemFunction036"]),
    (
        "WS2_32.dll",
        &[
            "WSADuplicateSocketW",
            "WSAPoll",
            "WSASocketW",
            "WSAStartup",
            "accept",
            "bind",
            "closesocket",
            "connect",
            "freeaddrinfo",
            "getaddrinfo",
            "getpeername",
            "getsockname",
            "getsockopt",
            "ioctlsocket",
            "listen",
            "recvfrom",
            "sendto",
            "setsockopt",
            "shutdown",
        ],
    ),
    (
        "api-ms-win-core-synch-l1-2-0.dll",
        &["WaitOnAddress", "WakeByAddressSingle", "WakeByAddressAll"],
    ),
];
const USUAL_LIBRARY: &str = "KERNEL32.dll";
/// Where Windows starts a library.
pub const LIBRARY_START: &str = "__fol_win_attach";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Code,
    Constants,
    Frames,
    Data,
    Zeroed,
    Moves,
}

const PARTS: [(Part, &str, u32); 6] = [
    (Part::Code, ".text", 0x6000_0020),
    (Part::Constants, ".rdata", 0x4000_0040),
    (Part::Frames, ".frames", 0x4000_0040),
    (Part::Data, ".data", 0xc000_0040),
    (Part::Zeroed, ".bss", 0xc000_0080),
    (Part::Moves, ".reloc", 0x4200_0040),
];

/// The part that holds a section.
fn part_of(place: Place) -> Part {
    match place {
        Place::Frames => Part::Frames,
        Place::Constants => Part::Constants,
        Place::Code => Part::Code,
        Place::Data => Part::Data,
        Place::Zeroed => Part::Zeroed,
    }
}

/// The names of the sections in the headers before the frames.
const FRAME_NAMES: &[u8] = b"\0.eh_frame\0.shstrtab\0";
/// The size of these headers: that of a file, one of a segment, three of
/// sections, and the names.
const FRAME_HEADERS: u64 = (64 + 56 + 3 * 64 + FRAME_NAMES.len() as u64).next_multiple_of(8);

/// Where a part lies, in memory from the start of the program and in the file.
#[derive(Clone, Copy, Default)]
struct Span {
    address: u64,
    offset: u64,
    size: u64,
}

/// The tables of the imported functions, which follow the constants.
#[derive(Default)]
struct Imports<'a> {
    bytes: Vec<u8>,
    /// The offset in the tables of the address of each function.
    addresses: BTreeMap<&'a str, u64>,
    directory: u64,
    table: (u64, u64),
}

fn library_of(function: &str) -> &'static str {
    let mut others = LIBRARIES.iter();
    let other = others.find(|(_, functions)| functions.contains(&function));
    other.map_or(USUAL_LIBRARY, |(library, _)| library)
}

impl<'a> Imports<'a> {
    /// Writes the tables for a place in memory: the directory of the libraries,
    /// their functions twice, of which Windows turns the second into addresses,
    /// and the names.
    fn new(functions: &[&'a str], place: u64) -> Self {
        const ENTRY: usize = 20;
        let mut libraries: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for function in functions {
            let library = library_of(function);
            libraries.entry(library).or_default().push(function);
        }
        let directory = (ENTRY * (libraries.len() + 1)).next_multiple_of(8);
        let slots = 8 * (functions.len() + libraries.len());
        let mut imports = Self {
            bytes: vec![0; directory + 2 * slots],
            directory: directory as u64,
            table: ((directory + slots) as u64, slots as u64),
            ..Self::default()
        };
        let mut slot = directory;
        for (number, (library, functions)) in libraries.into_iter().enumerate() {
            let first = slot as u64 + place;
            for function in functions {
                let name = place + imports.bytes.len() as u64;
                imports.bytes.extend([0, 0]);
                imports.text(function);
                imports.put(slot, &name.to_le_bytes());
                imports.put(slot + slots, &name.to_le_bytes());
                imports.addresses.insert(function, (slot + slots) as u64);
                slot += 8;
            }
            slot += 8;
            let name = place + imports.bytes.len() as u64;
            imports.text(library);
            let fields = [first, 0, 0, name, first + slots as u64];
            for (at, field) in fields.into_iter().enumerate() {
                imports.put(ENTRY * number + 4 * at, &(field as u32).to_le_bytes());
            }
        }
        imports
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Appends a text, at an even place.
    fn text(&mut self, text: &str) {
        self.bytes.extend_from_slice(text.as_bytes());
        let end = (self.bytes.len() + 1).next_multiple_of(2);
        self.bytes.resize(end, 0);
    }
}

/// A shared library: its file name, and the functions it offers by the names of
/// the symbols that define them.
pub struct Library<'a> {
    pub name: &'a str,
    pub functions: BTreeMap<&'a str, &'a str>,
}

impl Library<'_> {
    /// The directory, then an address, a name and a number for each function.
    const DIRECTORY: usize = 40;

    fn table_size(&self) -> usize {
        let names = self.functions.keys().map(|name| name.len() + 1);
        Self::DIRECTORY + 10 * self.functions.len() + names.sum::<usize>() + self.name.len() + 1
    }

    /// Writes the table of the functions for a place in memory.
    fn table(&self, place: u64, address: impl Fn(&str) -> Option<u64>) -> Result<Vec<u8>, Refusal> {
        let (count, place) = (self.functions.len() as u32, place as u32);
        let addresses = place + Self::DIRECTORY as u32;
        let (names, numbers) = (addresses + 4 * count, addresses + 8 * count);
        let mut texts = Vec::new();
        let mut text = |text: &str| {
            let at = numbers + 2 * count + texts.len() as u32;
            texts.extend_from_slice(text.as_bytes());
            texts.push(0);
            at
        };
        let mut table = Fields(Vec::new());
        table.word(0).word(0).word(0).word(text(self.name)).word(1);
        table.word(count).word(count);
        table.word(addresses).word(names).word(numbers);
        for symbol in self.functions.values() {
            let address = address(symbol);
            table.word(address.ok_or_else(|| format!("nothing defines '{symbol}'"))? as u32);
        }
        for name in self.functions.keys() {
            table.word(text(name));
        }
        for number in 0..count {
            table.half(number as u16);
        }
        table.0.extend(texts);
        Ok(table.0)
    }
}

struct Image<'a> {
    program: &'a Program<'a>,
    library: Option<&'a Library<'a>>,
    /// The offset of each section of each object in its part.
    offsets: Vec<Vec<u64>>,
    spans: [Span; PARTS.len()],
    /// Where the tables of the imports start in memory.
    tables: u64,
    imports: Imports<'a>,
    /// Where the table of the offered functions starts in memory.
    exports: u64,
}

/// Writes the file of a program that starts at `_start`, or of a library.
pub fn write<'a>(
    program: &'a Program<'a>,
    library: Option<&'a Library<'a>>,
) -> Result<Vec<u8>, Refusal> {
    let missing = program.missing();
    let functions = missing.iter().map(|name| {
        let function = name.strip_prefix(IMPORTED);
        function.ok_or_else(|| format!("nothing defines '{name}' on Windows"))
    });
    let functions = functions.collect::<Result<Vec<_>, _>>()?;
    let image = Image::new(program, library, &functions);
    let mut file = vec![0; image.span(Part::Moves).offset as usize + FILE_BLOCK as usize];
    image.write_sections(&mut file)?;
    image.write_headers(&mut file)?;
    Ok(file)
}

impl<'a> Image<'a> {
    fn new(
        program: &'a Program<'a>,
        library: Option<&'a Library<'a>>,
        functions: &[&'a str],
    ) -> Self {
        let mut sizes = [0; PARTS.len()];
        sizes[Part::Frames as usize] = FRAME_HEADERS;
        let place = |section: &super::object::Section<'_>| {
            let part = part_of(section.place);
            let start = u64::next_multiple_of(sizes[part as usize], section.align);
            let size = match section.place {
                Place::Frames => frames(section.bytes).0 as u64,
                _ => section.size,
            };
            sizes[part as usize] = start + size;
            start
        };
        let mut place = place;
        let objects = program.objects.iter();
        let offsets = objects.map(|object| object.sections.iter().map(&mut place).collect());
        let offsets = offsets.collect();
        let mut image = Self {
            program,
            library,
            offsets,
            spans: Default::default(),
            tables: 0,
            imports: Imports::default(),
            exports: 0,
        };
        // A block that moves nothing lets Windows choose the address.
        const NO_MOVES: u64 = 12;
        sizes[Part::Moves as usize] = NO_MOVES;
        // A zero length ends the frames.
        sizes[Part::Frames as usize] += 4;
        let (mut address, mut offset) = (PAGE, HEADERS);
        for (at, (part, ..)) in PARTS.iter().enumerate() {
            if *part == Part::Constants {
                let within = u64::next_multiple_of(sizes[at], 8);
                image.tables = address + within;
                image.imports = Imports::new(functions, image.tables);
                let end = within + image.imports.bytes.len() as u64;
                let end = end.next_multiple_of(8);
                image.exports = address + end;
                sizes[at] = end + library.map_or(0, |library| library.table_size() as u64);
            }
            let size = sizes[at];
            image.spans[at] = Span {
                address,
                offset,
                size,
            };
            address = (address + size.max(1)).next_multiple_of(PAGE);
            if *part != Part::Zeroed {
                offset = (offset + size).next_multiple_of(FILE_BLOCK);
            }
        }
        image
    }

    fn span(&self, part: Part) -> Span {
        self.spans[part as usize]
    }

    fn address_in(&self, object: usize, symbol: &Symbol<'_>) -> Option<u64> {
        let section = symbol.section?;
        let place = self.program.objects[object].sections[section].place;
        let part = self.span(part_of(place));
        Some(part.address + self.offsets[object][section] + symbol.offset)
    }

    fn address_of(&self, name: &str) -> Option<u64> {
        if let Some(&(object, symbol)) = self.program.known.get(name) {
            return self.address_in(object, &self.program.objects[object].symbols[symbol]);
        }
        if name == HEADER {
            return Some(self.span(Part::Frames).address);
        }
        let function = name.strip_prefix(IMPORTED)?;
        Some(self.tables + self.imports.addresses.get(function)?)
    }

    fn write_sections(&self, file: &mut [u8]) -> Result<(), Refusal> {
        const BREAKPOINT: u8 = 0xcc;
        let code = self.span(Part::Code);
        file[code.offset as usize..][..code.size as usize].fill(BREAKPOINT);
        for (number, object) in self.program.objects.iter().enumerate() {
            for (section, within) in object.sections.iter().zip(&self.offsets[number]) {
                let bytes = match section.place {
                    Place::Frames => &section.bytes[..frames(section.bytes).0],
                    Place::Zeroed => continue,
                    _ => section.bytes,
                };
                let part = self.span(part_of(section.place));
                let start = (part.offset + within) as usize;
                let target = &mut file[start..start + bytes.len()];
                target.copy_from_slice(bytes);
                self.fix(target, part.address + within, (number, object), section)?;
            }
        }
        let headers = self.frame_headers();
        file[self.span(Part::Frames).offset as usize..][..headers.len()].copy_from_slice(&headers);
        let constants = self.span(Part::Constants);
        let tables = (constants.offset + self.tables - constants.address) as usize;
        file[tables..tables + self.imports.bytes.len()].copy_from_slice(&self.imports.bytes);
        if let Some(library) = self.library {
            let table = library.table(self.exports, |symbol| self.address_of(symbol))?;
            let start = (constants.offset + self.exports - constants.address) as usize;
            file[start..start + table.len()].copy_from_slice(&table);
        }
        let moves = self.span(Part::Moves);
        let at = moves.offset as usize;
        file[at..at + 4].copy_from_slice(&(PAGE as u32).to_le_bytes());
        file[at + 4..at + 8].copy_from_slice(&(moves.size as u32).to_le_bytes());
        Ok(())
    }

    /// What the runtime reads to find the frames: the headers of an ELF file that
    /// starts here in memory and holds nothing else.
    fn frame_headers(&self) -> Vec<u8> {
        const LOADED: u32 = 1;
        const READ: u32 = 4;
        const SHARED: u16 = 3;
        const X86_64: u16 = 62;
        const PROGBITS: u32 = 1;
        const STRTAB: u32 = 3;
        const SECTIONS: u64 = 64 + 56;
        const NAMES: u64 = SECTIONS + 3 * 64;
        let part = self.span(Part::Frames);
        let mut fields = Fields(b"\x7fELF\x02\x01\x01".to_vec());
        fields.0.resize(16, 0);
        fields.half(SHARED).half(X86_64).word(1);
        fields.wide(0).wide(64).wide(SECTIONS).word(0);
        fields.half(64).half(56).half(1).half(64).half(3).half(2);
        fields.word(LOADED).word(READ).wide(0);
        fields.wide(part.address).wide(part.address);
        fields.wide(part.size).wide(part.size).wide(PAGE);
        let frames = [
            0,
            part.address + FRAME_HEADERS,
            FRAME_HEADERS,
            part.size - FRAME_HEADERS,
        ];
        let names = [0, 0, NAMES, FRAME_NAMES.len() as u64];
        fields.0.resize(fields.0.len() + 64, 0);
        fields
            .0
            .extend(section([1, PROGBITS], frames, [0, 0], [8, 0]).0);
        let names = section([11, STRTAB], names, [0, 0], [1, 0]);
        fields.0.extend(names.0);
        fields.0.extend_from_slice(FRAME_NAMES);
        fields.0
    }

    fn fix(
        &self,
        bytes: &mut [u8],
        address: u64,
        (number, object): (usize, &Object<'_>),
        section: &super::object::Section<'_>,
    ) -> Result<(), Refusal> {
        for fix in &section.fixes {
            let target = object.target_of(fix, |symbol| match symbol.section {
                Some(_) => self.address_in(number, symbol),
                None => self.address_of(symbol.name),
            })?;
            fix.write(bytes, address, target)?;
        }
        Ok(())
    }

    fn write_headers(&self, file: &mut [u8]) -> Result<(), Refusal> {
        const SIGNATURE_AT: usize = 64;
        const X86_64: u16 = 0x8664;
        const OPTIONAL_HEADER: u16 = 240;
        // Runnable, and with addresses beyond two gigabytes.
        const KIND: u16 = 0x22;
        const IS_LIBRARY: u16 = 0x2000;
        const DIRECTORIES: usize = 16;
        // Windows adds pages to a stack one by one, so all of it is there from
        // the start for frames that skip some.
        const STACK: u64 = 8 << 20;
        const HEAP: u64 = 1 << 20;
        // A random address of 64 bits, and no code in data.
        const FEATURES: u16 = 0x8160;
        const CONSOLE: u16 = 3;
        const NEEDED_VERSION: u16 = 10;

        let (start, base, kind) = match self.library {
            Some(_) => (LIBRARY_START, LIBRARY_BASE, KIND | IS_LIBRARY),
            None => ("_start", PROGRAM_BASE, KIND),
        };
        let entry = self.address_of(start);
        let entry = entry.ok_or_else(|| format!("nothing defines '{start}'"))?;
        let last = self.span(Part::Moves);
        let end = (last.address + last.size).next_multiple_of(PAGE);
        let mut header = Fields(b"MZ".to_vec());
        header.0.resize(SIGNATURE_AT - 4, 0);
        header.word(SIGNATURE_AT as u32);
        header.0.extend_from_slice(b"PE\0\0");
        header.half(X86_64).half(PARTS.len() as u16);
        header.word(0).word(0).word(0);
        header.half(OPTIONAL_HEADER).half(kind);

        let in_file = |part| self.span(part).size.next_multiple_of(FILE_BLOCK) as u32;
        let code = self.span(Part::Code);
        header.half(0x20b).half(0).word(in_file(Part::Code));
        header.word(in_file(Part::Constants) + in_file(Part::Data));
        header.word(self.span(Part::Zeroed).size as u32);
        header.word(entry as u32).word(code.address as u32);
        header.wide(base).word(PAGE as u32).word(FILE_BLOCK as u32);
        header.half(NEEDED_VERSION).half(0).half(0).half(0);
        header.half(NEEDED_VERSION).half(0).word(0);
        header.word(end as u32).word(HEADERS as u32).word(0);
        header.half(CONSOLE).half(FEATURES);
        header.wide(STACK).wide(STACK).wide(HEAP).wide(PAGE);
        header.word(0).word(DIRECTORIES as u32);
        let mut directories = [(0, 0); DIRECTORIES];
        if let Some(library) = self.library {
            directories[0] = (self.exports, library.table_size() as u64);
        }
        if !self.imports.addresses.is_empty() {
            directories[1] = (self.tables, self.imports.directory);
            let (table, size) = self.imports.table;
            directories[12] = (self.tables + table, size);
        }
        directories[5] = (last.address, last.size);
        for (address, size) in directories {
            header.word(address as u32).word(size as u32);
        }

        for ((part, name, flags), span) in PARTS.into_iter().zip(self.spans) {
            let start = header.0.len();
            header.0.extend_from_slice(name.as_bytes());
            header.0.resize(start + 8, 0);
            let is_stored = part != Part::Zeroed && span.size > 0;
            let (size, offset) = match is_stored {
                true => (in_file(part), span.offset as u32),
                false => (0, 0),
            };
            header
                .word(span.size.max(1) as u32)
                .word(span.address as u32);
            header.word(size).word(offset);
            header.word(0).word(0).word(0).word(flags);
        }
        file[..header.0.len()].copy_from_slice(&header.0);
        Ok(())
    }
}
