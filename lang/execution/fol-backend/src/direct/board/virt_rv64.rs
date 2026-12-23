//! Links a program with the support code of QEMU's RISC-V "virt" machine.

use super::elf::{Contents, Executable, Part, Segment, Symbol, EXECUTE, READ, WRITE};
use super::reject;
use crate::BackendResult;
use asma::ir::{Module, RelocKind, Relocation, Section, SectionKind};
use std::collections::HashMap;

const SUPPORT: &str = include_str!("../../../../fol-runtime-fol/boards/qemu_virt_rv64.asm");
const IMAGE_START: u64 = 0x8020_0000;
const IMAGE_END: u64 = 0x8040_0000;
const PAGE: u64 = 4096;
const STACK_GUARD_BYTES: u64 = 64 * 1024;
const STACK_BYTES: u64 = 128 * 1024;
const TRAP_STACK_BYTES: u64 = 16 * 1024;
const EM_RISCV: u16 = 243;
const EF_RISCV_FLOAT_ABI_DOUBLE: u32 = 4;

pub(super) fn link(program: Module) -> BackendResult<Executable> {
    let mut module = asma::syntax::parse_module(SUPPORT)
        .map_err(|error| reject(format!("cannot read its support code: {error}")))?;
    merge(&mut module, program);
    for function in module
        .sections
        .iter_mut()
        .flat_map(|part| &mut part.functions)
    {
        let name = function.name.clone();
        super::riscv::lower(function)
            .map_err(|error| reject(format!("cannot assemble '{name}': {error}")))?;
    }
    let assembled = asma::assemble_module(&module)
        .map_err(|error| reject(format!("cannot be assembled: {error}")))?;

    let bytes_of = |kind| {
        assembled
            .sections
            .iter()
            .find(|section| section.kind == kind)
            .map(|section| section.bytes.clone())
            .unwrap_or_default()
    };
    let mut text = bytes_of(SectionKind::Text);
    let rodata = bytes_of(SectionKind::Rodata);
    let data = bytes_of(SectionKind::Data);
    let bss_size = bytes_of(SectionKind::Bss).len() as u64;
    let page_up = |address: u64| address.next_multiple_of(PAGE);

    let text_end = IMAGE_START + text.len() as u64;
    let rodata_start = page_up(text_end);
    let rodata_end = rodata_start + rodata.len() as u64;
    let data_start = page_up(rodata_end);
    let bss_start = page_up(data_start + data.len() as u64);
    let bss_end = (bss_start + bss_size).next_multiple_of(8);
    let stack_guard = page_up(bss_end);
    let stack_bottom = stack_guard + STACK_GUARD_BYTES;
    let stack_top = stack_bottom + STACK_BYTES;
    let trap_bottom = stack_top + PAGE;
    let trap_top = trap_bottom + TRAP_STACK_BYTES;
    if trap_top > IMAGE_END {
        return Err(reject(format!(
            "needs {} bytes and has 2 MiB",
            trap_top - IMAGE_START
        )));
    }

    let mut symbols: Vec<Symbol> = [
        ("__fol_text_start", IMAGE_START),
        ("__fol_text_end", text_end),
        ("__fol_ro_start", rodata_start),
        ("__fol_ro_end", rodata_end),
        ("__fol_rw_start", data_start),
        ("__fol_bss_start", bss_start),
        ("__fol_bss_end", bss_end),
        ("__fol_stack_guard", stack_guard),
        ("__fol_stack_bottom", stack_bottom),
        ("__fol_boot_stack", stack_top),
        ("__fol_trap_stack_bottom", trap_bottom),
        ("__fol_trap_stack", trap_top),
    ]
    .into_iter()
    .map(|(name, address)| Symbol {
        name: name.to_string(),
        address,
        size: 0,
        is_function: false,
    })
    .collect();
    for section in &assembled.sections {
        let start = match section.kind {
            SectionKind::Text => IMAGE_START,
            SectionKind::Rodata => rodata_start,
            SectionKind::Data => data_start,
            SectionKind::Bss => bss_start,
        };
        symbols.extend(section.symbols.iter().map(|symbol| Symbol {
            name: symbol.name.clone(),
            address: start + symbol.offset,
            size: symbol.size,
            is_function: symbol.is_function,
        }));
    }
    let mut addresses = HashMap::new();
    for symbol in &symbols {
        if addresses
            .insert(symbol.name.as_str(), symbol.address)
            .is_some()
        {
            return Err(reject(format!("defines '{}' twice", symbol.name)));
        }
    }
    for section in &assembled.sections {
        if section.kind == SectionKind::Text {
            relocate(&mut text, &section.relocations, &addresses)?;
        } else if !section.relocations.is_empty() {
            return Err(reject("has an address in its data"));
        }
    }

    let part = |name, address, contents| Part {
        name,
        address,
        contents,
    };
    let segment = |flags, parts: Vec<Part>| Segment {
        flags,
        load_address: parts[0].address,
        parts,
    };
    let mut writable = Vec::new();
    if !data.is_empty() {
        writable.push(part(".data", data_start, Contents::Bytes(data)));
    }
    writable.push(part(".bss", bss_start, Contents::Zero(bss_end - bss_start)));
    writable.push(part(
        ".stack",
        stack_guard,
        Contents::Zero(stack_top - stack_guard),
    ));
    writable.push(part(
        ".trapstack",
        stack_top,
        Contents::Zero(trap_top - stack_top),
    ));
    Ok(Executable {
        wide: true,
        machine: EM_RISCV,
        flags: EF_RISCV_FLOAT_ABI_DOUBLE,
        entry: IMAGE_START,
        page: PAGE,
        segments: vec![
            segment(
                READ | EXECUTE,
                vec![part(".text", IMAGE_START, Contents::Bytes(text))],
            ),
            segment(
                READ,
                vec![part(".rodata", rodata_start, Contents::Bytes(rodata))],
            ),
            segment(READ | WRITE, writable),
        ],
        symbols,
    })
}

/// Appends the sections of `program` to the sections of the same kind.
fn merge(module: &mut Module, program: Module) {
    for section in program.sections {
        match module
            .sections
            .iter_mut()
            .find(|existing| existing.kind == section.kind)
        {
            Some(existing) => {
                let Section {
                    align,
                    data,
                    functions,
                    ..
                } = section;
                existing.align = existing.align.max(align);
                existing.data.push(asma::ir::DataItem::Align(align));
                existing.data.extend(data);
                existing.functions.extend(functions);
            }
            None => module.sections.push(section),
        }
    }
}

/// Fills in the addresses of calls and of `auipc` and `addi` pairs.
fn relocate(
    text: &mut [u8],
    relocations: &[Relocation],
    addresses: &HashMap<&str, u64>,
) -> BackendResult<()> {
    let distance = |relocation: &Relocation| -> BackendResult<i64> {
        let target = addresses
            .get(relocation.symbol.as_str())
            .ok_or_else(|| reject(format!("does not define '{}'", relocation.symbol)))?;
        Ok(target.wrapping_add_signed(relocation.addend) as i64
            - (IMAGE_START + relocation.offset) as i64)
    };
    let mut patch = |offset: u64, bits: u32| {
        let at = offset as usize;
        let mut word = [0; 4];
        word.copy_from_slice(&text[at..at + 4]);
        text[at..at + 4].copy_from_slice(&(u32::from_le_bytes(word) | bits).to_le_bytes());
    };
    let high = |distance: i64| ((distance + 0x800) as u32) & 0xffff_f000;
    let low = |distance: i64| (distance as u32) << 20;

    let mut pairs = HashMap::new();
    for relocation in relocations {
        match relocation.kind {
            RelocKind::RiscvCallPlt => {
                let distance = distance(relocation)?;
                patch(relocation.offset, high(distance));
                patch(relocation.offset + 4, low(distance));
            }
            RelocKind::RiscvPcrelHi20 => {
                let distance = distance(relocation)?;
                patch(relocation.offset, high(distance));
                pairs.insert(relocation.offset + 4, distance);
            }
            RelocKind::RiscvPcrelLo12I => {
                let distance = pairs
                    .get(&relocation.offset)
                    .ok_or_else(|| reject("has half of an address pair"))?;
                patch(relocation.offset, low(*distance));
            }
            other => return Err(reject(format!("has an unknown relocation {other:?}"))),
        }
    }
    Ok(())
}
