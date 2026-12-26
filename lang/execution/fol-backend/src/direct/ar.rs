//! Reads and writes static libraries of ELF32 objects.

const MAGIC: &[u8] = b"!<arch>\n";
const HEADER_BYTES: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Member {
    pub name: String,
    pub bytes: Vec<u8>,
}

fn header(name: &str, size: usize) -> Vec<u8> {
    format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{size:<10}`\n", 0, 0, 0, 644).into_bytes()
}

fn put(archive: &mut Vec<u8>, name: &str, bytes: &[u8]) {
    archive.extend_from_slice(&header(name, bytes.len()));
    archive.extend_from_slice(bytes);
    if bytes.len() % 2 == 1 {
        archive.push(b'\n');
    }
}

/// Writes the members in order behind an index of the symbols they define.
pub(crate) fn write(members: &[Member]) -> Result<Vec<u8>, String> {
    let mut long_names = Vec::new();
    let mut names = Vec::new();
    for member in members {
        if member.name.len() < 16 {
            names.push(format!("{}/", member.name));
        } else {
            names.push(format!("/{}", long_names.len()));
            long_names.extend_from_slice(member.name.as_bytes());
            long_names.extend_from_slice(b"/\n");
        }
    }
    let defined = members
        .iter()
        .map(|member| defined_symbols(&member.bytes).map_err(|e| format!("'{}' {e}", member.name)))
        .collect::<Result<Vec<_>, _>>()?;

    let padded = |size: usize| HEADER_BYTES + size.next_multiple_of(2);
    let count: usize = defined.iter().map(Vec::len).sum();
    let text: usize = defined.iter().flatten().map(|name| name.len() + 1).sum();
    let mut next = MAGIC.len() + padded(4 + 4 * count + text);
    if !long_names.is_empty() {
        next += padded(long_names.len());
    }
    let mut index = (count as u32).to_be_bytes().to_vec();
    for (member, symbols) in members.iter().zip(&defined) {
        for _ in symbols {
            index.extend_from_slice(&(next as u32).to_be_bytes());
        }
        next += padded(member.bytes.len());
    }
    for symbol in defined.iter().flatten() {
        index.extend_from_slice(symbol);
        index.push(0);
    }

    let mut archive = MAGIC.to_vec();
    put(&mut archive, "/", &index);
    if !long_names.is_empty() {
        put(&mut archive, "//", &long_names);
    }
    for (member, name) in members.iter().zip(&names) {
        put(&mut archive, name, &member.bytes);
    }
    Ok(archive)
}

/// Gives the objects of an archive, without its index.
pub(crate) fn read(archive: &[u8]) -> Result<Vec<Member>, String> {
    let damaged = || "is not a usable static library".to_string();
    let mut rest = archive.strip_prefix(MAGIC).ok_or_else(damaged)?;
    let mut long_names: &[u8] = &[];
    let mut members = Vec::new();
    while !rest.is_empty() {
        let (head, tail) = rest.split_at_checked(HEADER_BYTES).ok_or_else(damaged)?;
        let field = |from: usize, to: usize| {
            std::str::from_utf8(&head[from..to])
                .map(str::trim_end)
                .map_err(|_| damaged())
        };
        let mut size: usize = field(48, 58)?.parse().map_err(|_| damaged())?;
        if &head[58..] != b"`\n" || size > tail.len() {
            return Err(damaged());
        }
        let mut bytes = &tail[..size];
        let mut name = field(0, 16)?.to_string();
        if let Some(length) = name.strip_prefix("#1/") {
            let length: usize = length.parse().map_err(|_| damaged())?;
            let (text, contents) = bytes.split_at_checked(length).ok_or_else(damaged)?;
            name = String::from_utf8_lossy(text)
                .trim_end_matches('\0')
                .to_string();
            bytes = contents;
        } else if let Some(at) = name
            .strip_prefix('/')
            .and_then(|at| at.parse::<usize>().ok())
        {
            let text = long_names.get(at..).ok_or_else(damaged)?;
            let end = text
                .iter()
                .position(|&byte| byte == b'\n')
                .unwrap_or(text.len());
            name = String::from_utf8_lossy(&text[..end])
                .trim_end_matches('/')
                .to_string();
        } else if name == "//" {
            long_names = bytes;
        }
        let is_index =
            matches!(name.as_str(), "/" | "//" | "/SYM64/") || name.starts_with("__.SYMDEF");
        if !is_index {
            members.push(Member {
                name: name.trim_end_matches('/').to_string(),
                bytes: bytes.to_vec(),
            });
        }
        size = size.next_multiple_of(2).min(tail.len());
        rest = &tail[size..];
    }
    Ok(members)
}

/// The names that an ELF32 object defines for other objects.
fn defined_symbols(object: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let damaged = || "is not a little-endian ELF32 object".to_string();
    if object.get(..6) != Some(b"\x7fELF\x01\x01") {
        return Err(damaged());
    }
    let word = |at: usize| -> Result<usize, String> {
        let bytes = object.get(at..at.saturating_add(4)).ok_or_else(damaged)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
    };
    let table = word(32)?;
    let count = word(48)? & 0xffff;
    let section = |index: usize, field: usize| word(table + index * 40 + field);
    let mut found = Vec::new();
    for index in 0..count {
        if section(index, 4)? != 2 {
            continue;
        }
        let (start, size) = (section(index, 16)?, section(index, 20)?);
        let names = section(section(index, 24)?, 16)?;
        for at in (start..start.saturating_add(size)).step_by(16) {
            let kind = word(at + 12)?;
            let binding = kind >> 4 & 15;
            if matches!(binding, 1 | 2) && kind >> 16 != 0 {
                let text = object.get(names + word(at)?..).ok_or_else(damaged)?;
                let end = text
                    .iter()
                    .position(|&byte| byte == 0)
                    .ok_or_else(damaged)?;
                found.push(text[..end].to_vec());
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{read, write, Member, HEADER_BYTES, MAGIC};
    use crate::direct::thumb::{write_object, Assembled, Program};

    fn member(name: &str, function: &str, size: usize) -> Member {
        let code = |name: &str, bytes| Assembled {
            name: name.to_string(),
            bytes,
            relocations: Vec::new(),
        };
        let mut bytes = write_object(Program {
            functions: vec![code(function, vec![0; 4])],
            routines: code(".fol.routines", Vec::new()),
            static_bytes: 0,
            constants: Vec::new(),
            roots: vec![function.to_string()],
        })
        .unwrap();
        bytes.resize(bytes.len() + size, 0);
        Member {
            name: name.to_string(),
            bytes,
        }
    }

    #[test]
    fn the_index_leads_to_the_member_that_defines_a_symbol() {
        let members = [
            member("a.o", "first", 1),
            member("a_long_member_name.o", "second", 2),
            member("another_long_member_name.o", "third", 3),
        ];
        let archive = write(&members).unwrap();
        assert_eq!(read(&archive).unwrap(), members);

        let index = &archive[MAGIC.len() + HEADER_BYTES..];
        let word = |at: usize| u32::from_be_bytes(index[at..at + 4].try_into().unwrap());
        assert_eq!(word(0), 3);
        assert_eq!(&index[16..35], b"first\0second\0third\0");
        for (position, expected) in members.iter().enumerate() {
            let at = word(4 + 4 * position) as usize + HEADER_BYTES;
            assert_eq!(archive[at..at + expected.bytes.len()], expected.bytes);
        }
    }

    #[test]
    fn bsd_names_are_read_from_the_member() {
        let object = member("b.o", "only", 0).bytes;
        let mut archive = MAGIC.to_vec();
        super::put(
            &mut archive,
            "#1/8",
            &[b"b.o\0\0\0\0\0", object.as_slice()].concat(),
        );
        let members = read(&archive).unwrap();
        assert_eq!(
            (members[0].name.as_str(), &members[0].bytes),
            ("b.o", &object)
        );
    }

    #[test]
    fn damaged_libraries_are_refused() {
        let archive = write(&[member("a.o", "first", 0)]).unwrap();
        for length in [0, 7, 40, 90, archive.len() - 1] {
            assert!(read(&archive[..length]).is_err(), "{length}");
        }
        let thin = [b"!<thin>\n", &archive[8..]].concat();
        assert!(read(&thin).is_err());
        let text = Member {
            name: "notes.txt".to_string(),
            bytes: b"not an object".to_vec(),
        };
        assert!(write(&[text]).unwrap_err().contains("ELF32"));
    }
}
