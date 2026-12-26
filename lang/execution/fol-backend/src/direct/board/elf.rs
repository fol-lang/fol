//! Static executable ELF images and their link maps for board targets.

/// One named part of a segment. Parts after the last one with bytes are zeroed
/// by the loader or the start code and take no space in the file.
pub(in crate::direct) struct Part {
    pub name: &'static str,
    pub address: u64,
    pub contents: Contents,
}

pub(in crate::direct) enum Contents {
    Bytes(Vec<u8>),
    Zero(u64),
}

impl Part {
    pub fn size(&self) -> u64 {
        match &self.contents {
            Contents::Bytes(bytes) => bytes.len() as u64,
            Contents::Zero(size) => *size,
        }
    }

    pub fn end(&self) -> u64 {
        self.address + self.size()
    }
}

pub(in crate::direct) const EXECUTE: u32 = 1;
pub(in crate::direct) const WRITE: u32 = 2;
pub(in crate::direct) const READ: u32 = 4;

/// Consecutive parts with the same permissions. `load_address` is where the
/// bytes are stored in the image's memory before the start code runs.
pub(in crate::direct) struct Segment {
    pub flags: u32,
    pub load_address: u64,
    pub parts: Vec<Part>,
}

impl Segment {
    fn address(&self) -> u64 {
        self.parts.first().map_or(0, |part| part.address)
    }

    fn end(&self) -> u64 {
        self.parts.last().map_or(0, Part::end)
    }

    /// The bytes stored in the file, with the gaps between parts filled.
    fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        let start = self.address();
        for part in &self.parts {
            if let Contents::Bytes(contents) = &part.contents {
                bytes.resize((part.address - start) as usize, 0);
                bytes.extend_from_slice(contents);
            }
        }
        bytes
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::direct) struct Symbol {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub is_function: bool,
}

pub(in crate::direct) struct Executable {
    pub wide: bool,
    pub machine: u16,
    pub flags: u32,
    pub entry: u64,
    pub page: u64,
    pub segments: Vec<Segment>,
    pub symbols: Vec<Symbol>,
}

/// Appends little-endian fields whose address-sized values follow the class.
struct Writer {
    wide: bool,
    bytes: Vec<u8>,
}

impl Writer {
    fn half(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn word(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn native(&mut self, value: u64) {
        if self.wide {
            self.bytes.extend_from_slice(&value.to_le_bytes());
        } else {
            self.word(value as u32);
        }
    }

    fn align(&mut self, align: u64) {
        while self.bytes.len() as u64 % align != 0 {
            self.bytes.push(0);
        }
    }
}

#[derive(Default)]
struct SectionHeader {
    name: u32,
    kind: u32,
    flags: u64,
    address: u64,
    offset: u64,
    size: u64,
    link: u32,
    info: u32,
    align: u64,
    entry_size: u64,
}

/// A string table that starts with the empty string.
struct Strings(Vec<u8>);

impl Strings {
    fn add(&mut self, text: &str) -> u32 {
        let at = self.0.len() as u32;
        self.0.extend_from_slice(text.as_bytes());
        self.0.push(0);
        at
    }
}

impl Executable {
    pub fn write(&self) -> Vec<u8> {
        let (header_size, program_size, section_size) = if self.wide {
            (64u16, 56u16, 64u16)
        } else {
            (52, 32, 40)
        };
        let mut out = Writer {
            wide: self.wide,
            bytes: vec![0; usize::from(header_size)],
        };
        let mut names = Strings(vec![0]);
        let mut sections = vec![SectionHeader::default()];

        let table_at = out.bytes.len();
        out.bytes.resize(
            table_at + self.segments.len() * usize::from(program_size),
            0,
        );
        let mut programs = Writer {
            wide: self.wide,
            bytes: Vec::new(),
        };
        for segment in &self.segments {
            while out.bytes.len() as u64 % self.page != segment.address() % self.page {
                out.bytes.push(0);
            }
            let offset = out.bytes.len() as u64;
            let bytes = segment.bytes();
            for part in &segment.parts {
                let stored = matches!(part.contents, Contents::Bytes(_));
                let within = part.address - segment.address();
                sections.push(SectionHeader {
                    name: names.add(part.name),
                    kind: if stored { 1 } else { 8 },
                    flags: 2
                        | u64::from(segment.flags & WRITE != 0)
                        | (u64::from(segment.flags & EXECUTE != 0) << 2),
                    address: part.address,
                    offset: offset + within.min(bytes.len() as u64),
                    size: part.size(),
                    align: 1 << part.address.trailing_zeros().min(12),
                    ..SectionHeader::default()
                });
            }
            let memory = segment.end() - segment.address();
            programs.word(1);
            if self.wide {
                programs.word(segment.flags);
            }
            programs.native(offset);
            programs.native(segment.address());
            programs.native(segment.load_address);
            programs.native(bytes.len() as u64);
            programs.native(memory);
            if !self.wide {
                programs.word(segment.flags);
            }
            programs.native(self.page);
            out.bytes.extend_from_slice(&bytes);
        }
        out.bytes[table_at..table_at + programs.bytes.len()].copy_from_slice(&programs.bytes);

        out.align(8);
        let symbols_at = out.bytes.len() as u64;
        let entry_size: u64 = if self.wide { 24 } else { 16 };
        out.bytes.resize(out.bytes.len() + entry_size as usize, 0);
        let mut symbol_names = Strings(vec![0]);
        for symbol in &self.symbols {
            let section = sections
                .iter()
                .skip(1)
                .position(|section| {
                    (section.address..=section.address + section.size).contains(&symbol.address)
                })
                .map_or(0xfff1, |index| index as u16 + 1);
            let name = symbol_names.add(&symbol.name);
            let info = 0x10 | if symbol.is_function { 2 } else { 0 };
            out.word(name);
            if self.wide {
                out.bytes.extend_from_slice(&[info, 0]);
                out.half(section);
                out.native(symbol.address);
                out.native(symbol.size);
            } else {
                out.native(symbol.address);
                out.native(symbol.size);
                out.bytes.extend_from_slice(&[info, 0]);
                out.half(section);
            }
        }
        let symbols_size = out.bytes.len() as u64 - symbols_at;
        let strings_index = sections.len() as u32 + 1;
        sections.push(SectionHeader {
            name: names.add(".symtab"),
            kind: 2,
            offset: symbols_at,
            size: symbols_size,
            link: strings_index,
            info: 1,
            align: 8,
            entry_size,
            ..SectionHeader::default()
        });
        sections.push(SectionHeader {
            name: names.add(".strtab"),
            kind: 3,
            offset: out.bytes.len() as u64,
            size: symbol_names.0.len() as u64,
            align: 1,
            ..SectionHeader::default()
        });
        out.bytes.extend_from_slice(&symbol_names.0);
        let name = names.add(".shstrtab");
        sections.push(SectionHeader {
            name,
            kind: 3,
            offset: out.bytes.len() as u64,
            size: names.0.len() as u64,
            align: 1,
            ..SectionHeader::default()
        });
        out.bytes.extend_from_slice(&names.0);

        out.align(8);
        let sections_at = out.bytes.len() as u64;
        for section in &sections {
            out.word(section.name);
            out.word(section.kind);
            out.native(section.flags);
            out.native(section.address);
            out.native(section.offset);
            out.native(section.size);
            out.word(section.link);
            out.word(section.info);
            out.native(section.align);
            out.native(section.entry_size);
        }

        let mut header = Writer {
            wide: self.wide,
            bytes: b"\x7fELF".to_vec(),
        };
        header.bytes.push(if self.wide { 2 } else { 1 });
        header.bytes.extend_from_slice(&[1, 1]);
        header.bytes.resize(16, 0);
        header.half(2);
        header.half(self.machine);
        header.word(1);
        header.native(self.entry);
        header.native(u64::from(header_size));
        header.native(sections_at);
        header.word(self.flags);
        header.half(header_size);
        header.half(program_size);
        header.half(self.segments.len() as u16);
        header.half(section_size);
        header.half(sections.len() as u16);
        header.half(sections.len() as u16 - 1);
        out.bytes[..header.bytes.len()].copy_from_slice(&header.bytes);
        out.bytes
    }

    /// Lists every part and symbol with its address and size.
    pub fn map(&self) -> String {
        let mut map = String::from("Address            Size       Name\n");
        let mut symbols: Vec<&Symbol> = self.symbols.iter().collect();
        symbols
            .sort_by(|left, right| (left.address, &left.name).cmp(&(right.address, &right.name)));
        let mut remaining = symbols.into_iter().peekable();
        let mut list = |map: &mut String, limit: u64| {
            while let Some(symbol) = remaining.next_if(|symbol| symbol.address < limit) {
                map.push_str(&format!(
                    "{:#018x} {:#010x}   {}\n",
                    symbol.address, symbol.size, symbol.name
                ));
            }
        };
        for part in self.segments.iter().flat_map(|segment| &segment.parts) {
            list(&mut map, part.address);
            map.push_str(&format!(
                "{:#018x} {:#010x} {}\n",
                part.address,
                part.size(),
                part.name
            ));
        }
        list(&mut map, u64::MAX);
        map
    }
}
