//! Writes a compiled library as an ELF32 file for a linker.

use super::encode::{far_bits, half_move, put_word, Assembled, RelocationKind};
use super::{Program, CONSTANTS, GLOBALS};
use fol_types::tables::HashMap;
use std::collections::{BTreeMap, BTreeSet};

const PROGBITS: u32 = 1;
const SYMTAB: u32 = 2;
const STRTAB: u32 = 3;
const NOBITS: u32 = 8;
const REL: u32 = 9;
const ATTRIBUTES: u32 = 0x7000_0003;

const WRITE: u32 = 1;
const ALLOC: u32 = 2;
const EXECUTE: u32 = 4;
const INFO_LINK: u32 = 0x40;

/// The largest distance from a symbol that a `movw` can hold is 32 KiB, so
/// static data has a symbol at each multiple of this.
const DATA_STEP: i32 = 0x4000;

const HEADER_BYTES: u32 = 52;
const SECTION_BYTES: u32 = 40;

#[derive(Default)]
struct Section {
    name: String,
    kind: u32,
    flags: u32,
    bytes: Vec<u8>,
    /// The size of a section that takes no space in the file.
    zeroes: u32,
    link: u32,
    info: u32,
    align: u32,
    entry: u32,
}

struct Symbol {
    name: String,
    value: u32,
    size: u32,
    info: u8,
    section: u16,
}

const LOCAL_LABEL: u8 = 0;
const LOCAL_OBJECT: u8 = 1;
const LOCAL_FUNCTION: u8 = 2;
const GLOBAL_LABEL: u8 = 0x10;
const GLOBAL_FUNCTION: u8 = 0x12;

struct Strings(Vec<u8>);

impl Strings {
    fn add(&mut self, text: &str) -> u32 {
        if text.is_empty() {
            return 0;
        }
        let at = self.0.len() as u32;
        self.0.extend_from_slice(text.as_bytes());
        self.0.push(0);
        at
    }
}

/// Splits a symbol with a distance into the name and the distance.
fn split(symbol: &str) -> Result<(&str, u32), String> {
    match symbol.split_once('+') {
        Some((name, distance)) => distance
            .parse()
            .map(|distance| (name, distance))
            .map_err(|_| format!("'{symbol}' has no usable distance")),
        None => Ok((symbol, 0)),
    }
}

/// Build attributes: ARMv7E-M, Thumb-2, eight byte stack alignment.
fn attributes() -> Vec<u8> {
    let tags = [6, 13, 7, b'M', 9, 2, 24, 1, 25, 1, 34, 1];
    let file = 1 + 4 + tags.len() as u32;
    let mut bytes = vec![b'A'];
    bytes.extend_from_slice(&(4 + 6 + file).to_le_bytes());
    bytes.extend_from_slice(b"aeabi\0\x01");
    bytes.extend_from_slice(&file.to_le_bytes());
    bytes.extend_from_slice(&tags);
    bytes
}

/// Puts the distance from its symbol into a relocated field.
fn set_addend(bytes: &mut [u8], kind: RelocationKind, addend: u32) {
    if kind == RelocationKind::Word {
        bytes.copy_from_slice(&addend.to_le_bytes());
        return;
    }
    let register = bytes[3] & 15;
    let word = match kind {
        RelocationKind::Call => 0xf000_d000 | far_bits(-4),
        kind => half_move(register, addend & 0xffff, kind == RelocationKind::MoveHigh),
    };
    let mut filled = Vec::new();
    put_word(&mut filled, word);
    bytes.copy_from_slice(&filled);
}

/// Gives the object file of a library that exports `program.roots`.
pub(crate) fn write_object(program: Program) -> Result<Vec<u8>, String> {
    if !program.initial.is_empty() {
        return Err("static data starts with a value".to_string());
    }
    let constants = program.constants;
    let zeroes = program.static_bytes;
    let mut pieces: Vec<(Assembled, bool)> = program
        .functions
        .into_iter()
        .map(|function| (function, true))
        .collect();
    if !program.routines.bytes.is_empty() {
        pieces.push((program.routines, false));
    }

    let mut sections = vec![Section::default()];
    let mut symbols = vec![Symbol {
        name: String::new(),
        value: 0,
        size: 0,
        info: 0,
        section: 0,
    }];
    let mut globals = Vec::new();
    let mut places = Vec::new();
    for (piece, is_code) in &pieces {
        let section = sections.len() as u16;
        places.push(section);
        let public = program.roots.contains(&piece.name);
        let plain = piece.name.trim_start_matches('.');
        sections.push(Section {
            name: if *is_code {
                format!(".text.{plain}")
            } else {
                format!(".rodata.{plain}")
            },
            kind: PROGBITS,
            flags: ALLOC | if *is_code { EXECUTE } else { 0 },
            bytes: piece.bytes.clone(),
            align: 4,
            ..Section::default()
        });
        let symbol = Symbol {
            name: piece.name.clone(),
            value: u32::from(*is_code),
            size: piece.bytes.len() as u32,
            info: match (public, is_code) {
                (true, _) => GLOBAL_FUNCTION,
                (_, true) => LOCAL_FUNCTION,
                _ => LOCAL_OBJECT,
            },
            section,
        };
        symbols.push(Symbol {
            name: if *is_code { "$t" } else { "$d" }.to_string(),
            value: 0,
            size: 0,
            info: LOCAL_LABEL,
            section,
        });
        if public {
            globals.push(symbol);
        } else {
            symbols.push(symbol);
        }
    }

    let constant_section = sections.len() as u16;
    sections.push(Section {
        name: ".rodata.fol.constants".to_string(),
        kind: PROGBITS,
        flags: ALLOC,
        bytes: constants.clone(),
        align: 8,
        ..Section::default()
    });
    let zero_section = sections.len() as u16;
    sections.push(Section {
        name: ".bss.fol".to_string(),
        kind: NOBITS,
        flags: ALLOC | WRITE,
        zeroes,
        align: 8,
        ..Section::default()
    });

    // Static data gets one symbol for each step that something refers to.
    let data_symbol = |name: &str, distance: u32| {
        let (section, kind) = if name == CONSTANTS {
            (constant_section, "constants")
        } else {
            (zero_section, "state")
        };
        // Addresses may start before the data that they lead to.
        let distance = distance as i32;
        let start = (distance.div_euclid(DATA_STEP) * DATA_STEP).max(0);
        (
            format!("fol.{kind}.{start}"),
            section,
            start as u32,
            (distance - start) as u32,
        )
    };
    let mut data = BTreeMap::new();
    let mut undefined = BTreeSet::new();
    let defined: HashMap<&str, ()> = pieces
        .iter()
        .map(|(piece, _)| (piece.name.as_str(), ()))
        .collect();
    if defined.len() != pieces.len() {
        return Err("two functions have the same name".to_string());
    }
    for (piece, _) in &pieces {
        for relocation in &piece.relocations {
            let (name, distance) = split(&relocation.symbol)?;
            if name == GLOBALS || name == CONSTANTS {
                let (name, section, start, _) = data_symbol(name, distance);
                data.insert(name, (section, start));
            } else if distance != 0 {
                return Err(format!("'{}' is not static data", relocation.symbol));
            } else if !defined.contains_key(name) {
                undefined.insert(name.to_string());
            }
        }
    }
    for (name, (section, start)) in data {
        symbols.push(Symbol {
            name,
            value: start,
            size: 0,
            info: LOCAL_OBJECT,
            section,
        });
    }
    let first_global = symbols.len() as u32;
    symbols.extend(globals);
    symbols.extend(undefined.into_iter().map(|name| Symbol {
        name,
        value: 0,
        size: 0,
        info: GLOBAL_LABEL,
        section: 0,
    }));
    let mut numbers = HashMap::default();
    for (number, symbol) in symbols.iter().enumerate() {
        if !matches!(symbol.name.as_str(), "" | "$t" | "$d")
            && numbers.insert(symbol.name.clone(), number as u32).is_some()
        {
            return Err(format!("'{}' is defined twice", symbol.name));
        }
    }

    sections.push(Section {
        name: ".ARM.attributes".to_string(),
        kind: ATTRIBUTES,
        bytes: attributes(),
        align: 1,
        ..Section::default()
    });
    sections.push(Section {
        name: ".note.GNU-stack".to_string(),
        kind: PROGBITS,
        align: 1,
        ..Section::default()
    });
    let symbol_section = sections.len() as u32
        + pieces
            .iter()
            .filter(|(piece, _)| !piece.relocations.is_empty())
            .count() as u32;
    for ((piece, _), &place) in pieces.iter().zip(&places) {
        if piece.relocations.is_empty() {
            continue;
        }
        let mut entries = Vec::new();
        for relocation in &piece.relocations {
            let (name, distance) = split(&relocation.symbol)?;
            let (name, addend) = if name == GLOBALS || name == CONSTANTS {
                let (name, _, _, addend) = data_symbol(name, distance);
                (name, addend)
            } else {
                (name.to_string(), 0)
            };
            let at = relocation.offset as usize;
            set_addend(
                &mut sections[place as usize].bytes[at..at + 4],
                relocation.kind,
                addend,
            );
            let kind = match relocation.kind {
                RelocationKind::Word => 2,
                RelocationKind::Call => 10,
                RelocationKind::MoveLow => 47,
                RelocationKind::MoveHigh => 48,
            };
            entries.extend_from_slice(&relocation.offset.to_le_bytes());
            entries.extend_from_slice(&(numbers[&name] << 8 | kind).to_le_bytes());
        }
        let name = format!(".rel{}", sections[place as usize].name);
        sections.push(Section {
            name,
            kind: REL,
            flags: INFO_LINK,
            bytes: entries,
            link: symbol_section,
            info: place.into(),
            align: 4,
            entry: 8,
            ..Section::default()
        });
    }

    let mut names = Strings(vec![0]);
    let mut table = Vec::new();
    for symbol in &symbols {
        table.extend_from_slice(&names.add(&symbol.name).to_le_bytes());
        table.extend_from_slice(&symbol.value.to_le_bytes());
        table.extend_from_slice(&symbol.size.to_le_bytes());
        table.extend_from_slice(&[symbol.info, 0]);
        table.extend_from_slice(&symbol.section.to_le_bytes());
    }
    sections.push(Section {
        name: ".symtab".to_string(),
        kind: SYMTAB,
        bytes: table,
        link: symbol_section + 1,
        info: first_global,
        align: 4,
        entry: 16,
        ..Section::default()
    });
    sections.push(Section {
        name: ".strtab".to_string(),
        kind: STRTAB,
        bytes: names.0,
        align: 1,
        ..Section::default()
    });
    write_sections(sections)
}

/// Lays the sections out after the header, followed by their table.
fn write_sections(mut sections: Vec<Section>) -> Result<Vec<u8>, String> {
    let mut names = Strings(vec![0]);
    sections.push(Section {
        name: ".shstrtab".to_string(),
        kind: STRTAB,
        align: 1,
        ..Section::default()
    });
    let starts: Vec<u32> = sections
        .iter()
        .map(|section| names.add(&section.name))
        .collect();
    let last = sections.len() - 1;
    if last >= 0xff00 {
        return Err("the library has too many functions for one object".to_string());
    }
    sections[last].bytes = names.0;

    let mut body = vec![0u8; HEADER_BYTES as usize];
    let mut table = Vec::new();
    for (section, name) in sections.iter().zip(starts) {
        body.resize(
            body.len().next_multiple_of(section.align.max(1) as usize),
            0,
        );
        let (offset, size) = match section.kind {
            0 => (0, 0),
            NOBITS => (body.len() as u32, section.zeroes),
            _ => (body.len() as u32, section.bytes.len() as u32),
        };
        body.extend_from_slice(&section.bytes);
        for word in [
            name,
            section.kind,
            section.flags,
            0,
            offset,
            size,
            section.link,
            section.info,
            section.align,
            section.entry,
        ] {
            table.extend_from_slice(&u32::to_le_bytes(word));
        }
    }
    body.resize(body.len().next_multiple_of(4), 0);
    let table_start = body.len() as u32;
    body.extend_from_slice(&table);

    let mut header = b"\x7fELF\x01\x01\x01".to_vec();
    header.resize(16, 0);
    for half in [1u16, 40] {
        header.extend_from_slice(&half.to_le_bytes());
    }
    for word in [1u32, 0, 0, table_start, 0x0500_0000] {
        header.extend_from_slice(&word.to_le_bytes());
    }
    for half in [
        HEADER_BYTES as u16,
        0,
        0,
        SECTION_BYTES as u16,
        sections.len() as u16,
        last as u16,
    ] {
        header.extend_from_slice(&half.to_le_bytes());
    }
    body[..HEADER_BYTES as usize].copy_from_slice(&header);
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::super::encode::{Assembled, Relocation, RelocationKind};
    use super::super::CONSTANTS;
    use super::super::{Program, GLOBALS};
    use super::write_object;

    fn function(name: &str, relocations: &[(RelocationKind, String)]) -> Assembled {
        Assembled {
            name: name.to_string(),
            bytes: [0x00, 0xf0, 0x00, 0x03].repeat(relocations.len().max(1)),
            relocations: relocations
                .iter()
                .enumerate()
                .map(|(index, (kind, symbol))| Relocation {
                    offset: index as u32 * 4,
                    kind: *kind,
                    symbol: symbol.clone(),
                })
                .collect(),
        }
    }

    fn program(relocations: &[(RelocationKind, String)]) -> Program {
        Program {
            functions: vec![
                function("fol_api", relocations),
                function("fol.1.helper", &[]),
            ],
            routines: function(".fol.routines", &[]),
            static_bytes: 0x1_2000,
            constants: vec![9; 0x5000],
            initial: Vec::new(),
            roots: vec!["fol_api".to_string()],
        }
    }

    fn word(object: &[u8], at: u32) -> u32 {
        let at = at as usize;
        u32::from_le_bytes(object[at..at + 4].try_into().unwrap())
    }

    fn text(object: &[u8], at: u32) -> String {
        let bytes = object[at as usize..].iter().take_while(|&&byte| byte != 0);
        bytes.map(|&byte| byte as char).collect()
    }

    /// The sections by name, each with its ten header fields.
    fn sections(object: &[u8]) -> Vec<(String, [u32; 10])> {
        let count = word(object, 48) & 0xffff;
        let names = word(object, 48) >> 16;
        let field =
            |section: u32, index: u32| word(object, word(object, 32) + section * 40 + index * 4);
        (0..count)
            .map(|section| {
                let name = text(object, field(names, 4) + field(section, 0));
                (
                    name,
                    std::array::from_fn(|index| field(section, index as u32)),
                )
            })
            .collect()
    }

    #[test]
    fn relocations_name_their_symbols_and_hold_the_distance() {
        let object = write_object(program(&[
            (RelocationKind::Call, "fol.1.helper".to_string()),
            (RelocationKind::Call, "device_open".to_string()),
            (RelocationKind::MoveLow, format!("{CONSTANTS}+{}", 0x4010)),
            (RelocationKind::MoveHigh, format!("{CONSTANTS}+{}", 0x4010)),
            (RelocationKind::Word, format!("{GLOBALS}+{}", 0x8008)),
        ]))
        .unwrap();
        let sections = sections(&object);
        let find = |name: &str| {
            let index = sections.iter().position(|(known, _)| known == name);
            (index.unwrap() as u32, sections[index.unwrap()].1)
        };
        let (symbols_index, symbols) = find(".symtab");
        let (code_index, code) = find(".text.fol_api");
        let (_, list) = find(".rel.text.fol_api");
        assert_eq!((list[6], list[7]), (symbols_index, code_index));
        assert_eq!(symbols[6], find(".strtab").0);
        assert_eq!(find(".bss.fol").1[5], 0x1_2000);
        find(".note.GNU-stack");

        let found: Vec<(String, u32, u32, u32, u32)> = (0..list[5] / 8)
            .map(|index| {
                let info = word(&object, list[4] + index * 8 + 4);
                let symbol = symbols[4] + (info >> 8) * 16;
                let name = text(&object, find(".strtab").1[4] + word(&object, symbol));
                let section = word(&object, symbol + 12) >> 16;
                let place = code[4] + word(&object, list[4] + index * 8);
                let value = word(&object, symbol + 4);
                (name, info & 255, section, value, word(&object, place))
            })
            .collect();
        let expect = |name: &str, kind, section: u32, value, stored| {
            (name.to_string(), kind, section, value, stored)
        };
        let constants = find(".rodata.fol.constants").0;
        let state = find(".bss.fol").0;
        let helper = find(".text.fol.1.helper").0;
        assert_eq!(
            found,
            [
                expect("fol.1.helper", 10, helper, 1, 0xfffe_f7ff),
                expect("device_open", 10, 0, 0, 0xfffe_f7ff),
                expect("fol.constants.16384", 47, constants, 0x4000, 0x0310_f240),
                expect("fol.constants.16384", 48, constants, 0x4000, 0x0310_f2c0),
                expect("fol.state.32768", 2, state, 0x8000, 8),
            ]
        );
    }

    #[test]
    fn one_name_cannot_have_two_functions() {
        let mut twice = program(&[]);
        twice.functions.push(function("fol_api", &[]));
        assert!(write_object(twice).unwrap_err().contains("same name"));
    }
}
