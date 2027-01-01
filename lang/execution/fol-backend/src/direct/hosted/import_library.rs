//! The library that a linker for Windows reads to bind programs to a shared one.
//!
//! It holds a short entry for each function, and three objects that make up the
//! rest of the table of imports in the program.

use super::image::Fields;
use crate::direct::ar::{self, Member};

const X86_64: u16 = 0x8664;
const EXTERNAL: u8 = 2;
const STATIC: u8 = 3;
const SECTION: u8 = 104;

/// A section of an object: its name, alignment flag, bytes, and the places that
/// hold the address of a symbol.
struct Part<'a> {
    name: &'a str,
    align: u32,
    bytes: Vec<u8>,
    fixes: &'a [(u32, u32)],
}

const ALIGN_2: u32 = 0x20_0000;
const ALIGN_4: u32 = 0x30_0000;
const ALIGN_8: u32 = 0x40_0000;

/// A name of up to eight bytes, as it lies in a table.
fn short(name: &str) -> [u8; 8] {
    let mut bytes = [0; 8];
    bytes[..name.len()].copy_from_slice(name.as_bytes());
    bytes
}

/// An object with symbols by their name, section number and class.
fn object(parts: &[Part<'_>], symbols: &[(&str, u16, u8)]) -> Vec<u8> {
    const HEADER: usize = 20;
    const SECTION_HEADER: usize = 40;
    const FIX: usize = 10;
    // Readable and writable data.
    const DATA: u32 = 0xc000_0040;
    const ADDRESS_IN_IMAGE: u16 = 3;
    let mut at = HEADER + SECTION_HEADER * parts.len();
    let mut headers = Fields(Vec::new());
    let mut contents = Fields(Vec::new());
    for part in parts {
        let fixes = at + part.bytes.len();
        headers.0.extend(short(part.name));
        headers.word(0).word(0).word(part.bytes.len() as u32);
        headers.word(at as u32);
        headers.word(if part.fixes.is_empty() {
            0
        } else {
            fixes as u32
        });
        headers.word(0).half(part.fixes.len() as u16).half(0);
        headers.word(DATA | part.align);
        contents.0.extend_from_slice(&part.bytes);
        for (offset, symbol) in part.fixes {
            contents.word(*offset).word(*symbol).half(ADDRESS_IN_IMAGE);
        }
        at = fixes + FIX * part.fixes.len();
    }
    let mut file = Fields(Vec::new());
    file.half(X86_64).half(parts.len() as u16).word(0);
    file.word(at as u32).word(symbols.len() as u32);
    file.half(0).half(0);
    file.0.extend(headers.0);
    file.0.extend(contents.0);
    // Names of more than eight bytes lie behind the symbols.
    let mut names: Vec<u8> = Vec::new();
    for (name, section, class) in symbols {
        if name.len() <= 8 {
            file.0.extend(short(name));
        } else {
            file.word(0).word(4 + names.len() as u32);
            names.extend_from_slice(name.as_bytes());
            names.push(0);
        }
        file.word(0).half(*section).half(0);
        file.0.extend([*class, 0]);
    }
    file.word(4 + names.len() as u32);
    file.0.extend(names);
    file.0
}

/// The entry of a function that the library offers by its name.
fn entry(library: &str, function: &str) -> Vec<u8> {
    // A function, and the name as it is.
    const KIND: u16 = 1 << 2;
    let names = [function, "\0", library, "\0"].concat();
    let mut file = Fields(Vec::new());
    file.half(0).half(0xffff).half(0).half(X86_64).word(0);
    file.word(names.len() as u32).half(0).half(KIND);
    file.0.extend(names.into_bytes());
    file.0
}

/// Writes the import library of `library`, a file name, for its functions.
pub fn write(library: &str, functions: &[String]) -> Result<Vec<u8>, String> {
    let stem = library.rsplit_once('.').map_or(library, |(stem, _)| stem);
    let descriptor = format!("__IMPORT_DESCRIPTOR_{stem}");
    let last_descriptor = "__NULL_IMPORT_DESCRIPTOR";
    let last_entry = format!("\u{7f}{stem}_NULL_THUNK_DATA");

    let mut name = [library.as_bytes(), b"\0"].concat();
    name.resize(name.len().next_multiple_of(2), 0);
    let head = object(
        &[
            Part {
                name: ".idata$2",
                align: ALIGN_4,
                bytes: vec![0; 20],
                fixes: &[(12, 2), (0, 3), (16, 4)],
            },
            Part {
                name: ".idata$6",
                align: ALIGN_2,
                bytes: name,
                fixes: &[],
            },
        ],
        &[
            (&descriptor, 1, EXTERNAL),
            (".idata$2", 1, SECTION),
            (".idata$6", 2, STATIC),
            (".idata$4", 0, SECTION),
            (".idata$5", 0, SECTION),
            (last_descriptor, 0, EXTERNAL),
            (&last_entry, 0, EXTERNAL),
        ],
    );
    let zeroes = |name, align, size| Part {
        name,
        align,
        bytes: vec![0; size],
        fixes: &[],
    };
    let end = object(
        &[zeroes(".idata$3", ALIGN_4, 20)],
        &[(last_descriptor, 1, EXTERNAL)],
    );
    let end_of_entries = object(
        &[
            zeroes(".idata$5", ALIGN_8, 8),
            zeroes(".idata$4", ALIGN_8, 8),
        ],
        &[(&last_entry, 1, EXTERNAL)],
    );

    let mut members = vec![
        (head, vec![descriptor.clone()]),
        (end, vec![last_descriptor.to_string()]),
        (end_of_entries, vec![last_entry.clone()]),
    ];
    for function in functions {
        let names = vec![format!("__imp_{function}"), function.clone()];
        members.push((entry(library, function), names));
    }
    let (members, defined): (Vec<_>, Vec<_>) = members
        .into_iter()
        .map(|(bytes, names)| {
            let names = names.into_iter().map(String::into_bytes);
            let name = library.to_string();
            (Member { name, bytes }, names.collect())
        })
        .unzip();
    Ok(ar::write_indexed(&members, &defined))
}
