//! Encodes a function as the assembler does, but each instruction only once.

use asma::arch::x86_64::encode::{encode_inst, EncodedInst};
use asma::diag::AsmaError;
use asma::ir::{DataItem, Function, FunctionItem, Relocation};

use std::collections::HashMap;

const NOP: u8 = 0x90;

/// The code of a function.
pub struct Code {
    pub bytes: Vec<u8>,
    pub relocations: Vec<Relocation>,
    /// Where each item starts.
    pub starts: Vec<usize>,
}

/// The code of a function, or none when it jumps to a label that it lacks.
pub fn encode(function: &Function) -> Result<Option<Code>, AsmaError> {
    let items = &function.items;
    let labels: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .filter_map(|(at, item)| match item {
            FunctionItem::Label { name, .. } => Some((name.clone(), at)),
            _ => None,
        })
        .collect();
    let mut encoded = Vec::with_capacity(items.len());
    let mut short_jumps = Vec::new();
    for (at, item) in items.iter().enumerate() {
        let FunctionItem::Inst(inst) = item else {
            encoded.push(None);
            continue;
        };
        let code = encode_inst(inst, false, &labels)?;
        if let Some(jump) = &code.branch_fixup {
            let Some(&target) = labels.get(&jump.target) else {
                return Ok(None);
            };
            if jump.is_short {
                short_jumps.push((at, target));
            }
        }
        encoded.push(Some(code));
    }

    let mut starts = places(items, &encoded);
    loop {
        let (short, long): (Vec<_>, Vec<_>) = short_jumps
            .iter()
            .partition(|(at, target)| i8::try_from(distance(&starts, *at, *target)).is_ok());
        if long.is_empty() {
            break;
        }
        for (at, _) in long {
            if let FunctionItem::Inst(inst) = &items[at] {
                encoded[at] = Some(encode_inst(inst, true, &labels)?);
            }
        }
        short_jumps = short;
        starts = places(items, &encoded);
    }

    let mut bytes = Vec::with_capacity(starts[items.len()]);
    let mut relocations = Vec::new();
    for (at, (item, code)) in items.iter().zip(encoded).enumerate() {
        match (item, code) {
            (FunctionItem::Align { .. }, _) => bytes.resize(starts[at + 1], NOP),
            (FunctionItem::Data(data), _) => append(data, starts[at + 1], &mut bytes),
            (_, Some(mut code)) => {
                if let Some(jump) = &code.branch_fixup {
                    let by = distance(&starts, at, labels[&jump.target]);
                    let field = &mut code.bytes[jump.offset_in_inst..];
                    if jump.is_short {
                        field[0] = by as u8;
                    } else {
                        field[..4].copy_from_slice(&(by as i32).to_le_bytes());
                    }
                }
                if let Some(mut found) = code.reloc {
                    found.offset += starts[at] as u64;
                    relocations.push(found);
                }
                bytes.extend_from_slice(&code.bytes);
            }
            (_, None) => {}
        }
    }
    Ok(Some(Code {
        bytes,
        relocations,
        starts,
    }))
}

/// Bytes from the end of the item `at` to the start of another.
fn distance(starts: &[usize], at: usize, target: usize) -> i64 {
    starts[target] as i64 - starts[at + 1] as i64
}

/// Where each item starts, and where the last one ends.
fn places(items: &[FunctionItem], encoded: &[Option<EncodedInst>]) -> Vec<usize> {
    let mut starts = Vec::with_capacity(items.len() + 1);
    let mut at = 0;
    for (item, code) in items.iter().zip(encoded) {
        starts.push(at);
        at = match (item, code) {
            (FunctionItem::Align { bytes, .. }, _) => next_multiple(at, *bytes),
            (FunctionItem::Data(data), _) => end_of(data, at),
            (_, code) => at + code.as_ref().map_or(0, |code| code.bytes.len()),
        };
    }
    starts.push(at);
    starts
}

fn next_multiple(at: usize, align: u64) -> usize {
    at.next_multiple_of(align.max(1) as usize)
}

fn end_of(data: &DataItem, at: usize) -> usize {
    match data {
        DataItem::Label { .. } => at,
        DataItem::Align(align) => next_multiple(at, *align),
        DataItem::Bytes(bytes) => at + bytes.len(),
        DataItem::U8(_) => at + 1,
        DataItem::U16(_) => at + 2,
        DataItem::U32(_) => at + 4,
        DataItem::U64(_) => at + 8,
        DataItem::Zero(count) => at + count,
        DataItem::Ascii(text) => at + text.len(),
    }
}

fn append(data: &DataItem, end: usize, out: &mut Vec<u8>) {
    match data {
        DataItem::Bytes(bytes) => out.extend_from_slice(bytes),
        DataItem::U8(value) => out.push(*value),
        DataItem::U16(value) => out.extend_from_slice(&value.to_le_bytes()),
        DataItem::U32(value) => out.extend_from_slice(&value.to_le_bytes()),
        DataItem::U64(value) => out.extend_from_slice(&value.to_le_bytes()),
        DataItem::Ascii(text) => out.extend_from_slice(text.as_bytes()),
        DataItem::Label { .. } | DataItem::Align(_) | DataItem::Zero(_) => out.resize(end, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::encode;
    use crate::direct::runtime_archive::runtime_sources;

    fn compare(source: &str) -> usize {
        let module = asma::syntax::parse_module(source).expect("the module is valid");
        let functions = module.sections.iter().flat_map(|one| &one.functions);
        let compared = functions.map(|function| {
            let expected = asma::arch::assemble_function(function).expect("it assembles");
            let found = encode(function).expect("it encodes").expect("it is whole");
            assert!(found.bytes == expected.bytes, "{}", function.name);
            assert_eq!(found.relocations, expected.relocations, "{}", function.name);
            assert_eq!(found.starts.len(), function.items.len() + 1);
        });
        compared.count()
    }

    #[test]
    fn code_is_that_of_the_assembler() {
        let sources = runtime_sources().iter();
        let compared: usize = sources.map(|(_, source)| compare(source)).sum();
        assert!(compared > 1_000, "{compared} functions");
    }

    /// Each jump is just short enough until the one inside it grows.
    #[test]
    fn jumps_grow_as_the_assembler_lets_them() {
        for filler in 90..135 {
            let mut source = String::from(
                ".arch x86_64\n.abi sysv64\n.section .text, align=16\n.export fn nested() {\n",
            );
            for depth in 0..12 {
                source.push_str(&format!(
                    "    jne .end{depth}\n    jmp .top{depth}\n.top{depth}:\n"
                ));
            }
            source.push_str(&"    nop\n".repeat(filler));
            for depth in (0..12).rev() {
                source.push_str(&format!("    je .top{depth}\n.end{depth}:\n"));
            }
            source.push_str("    ret\n}\n");
            assert_eq!(compare(&source), 1);
        }
    }
}
