//! Code for 64-bit RISC-V that runs without a system.
//!
//! A routine is translated like one for Linux. What it calls of the runtime comes
//! along: work on bits and arithmetic, which need no system.

use super::runtime_archive::runtime_sources;
use super::translate::{self, boundary::CBoundary, translate, Ordering};
use super::x86_64::{emission_failure, emit_board_module, BOARD_FAULT};
use super::DirectEligibilityPlan;
use crate::{BackendConfig, BackendResult, BackendSession};
use asma::ir::{FunctionItem, Module, Operand, Section};
use asma::target::{Arch, TargetSpec};
use fol_types::tables::HashSet;

/// Work on bits that translated code calls.
const BITS: &str = include_str!("../../../fol-runtime/src/riscv64/bits.asm");
/// Stops at a fault, in an object that no board supports.
const FAULT: &str = "
.arch riscv64
.abi naked
.section .text, align=16
.export fn __fol_board_fault() {
    ebreak
}
";
/// The modules of the runtime that work without a system, for arithmetic.
const PLAIN_MODULES: [&str; 3] = ["int", "math", "mem"];
/// What these call to tell of a fault, which here ends the program.
const FAULTS: [&str; 5] = [
    "__fol_rt_fault",
    "__fol_rt_fault_i128",
    "__fol_rt_fmt_str",
    "fol_rt_float_to_str",
    "__fol_rt_die",
];

/// Emits an object that is complete in itself.
pub fn emit_riscv64_object(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<Vec<u8>> {
    let mut module = emit_board_module(session, config, plan)?;
    let fault = asma::syntax::parse_module(FAULT);
    merge(
        &mut module,
        fault.map_err(|error| emission_failure("assembly", &error))?,
    );
    complete(&mut module).map_err(|error| emission_failure("translation", &error))?;
    translate::prepare(&mut module);
    let mut assembled =
        asma::assemble_module(&module).map_err(|error| emission_failure("assembly", &error))?;
    translate::emit(&mut assembled, TargetSpec::RISCV64_ELF)
        .map_err(|error| emission_failure("ELF emission", &error))
}

/// Adds the modules of the runtime that define what a program misses.
pub fn complete(module: &mut Module) -> Result<(), String> {
    let bits = asma::syntax::parse_module(BITS).map_err(|error| error.to_string())?;
    merge(module, bits);
    let mut left = PLAIN_MODULES.to_vec();
    loop {
        let known: HashSet<&str> = module.functions().map(|one| one.name.as_str()).collect();
        let used = module.functions().flat_map(|one| &one.items);
        let used = used.filter_map(|item| match item {
            FunctionItem::Inst(inst) => inst.operands.iter().find_map(|operand| match operand {
                Operand::Symbol(symbol) => Some(symbol.name.as_str()),
                _ => None,
            }),
            _ => None,
        });
        let missing: HashSet<&str> = used.filter(|name| !known.contains(name)).collect();
        let sources = runtime_sources().iter();
        let mut sources = sources.filter(|(name, _)| left.contains(name));
        let found = sources.find_map(|(name, source)| {
            let one = asma::syntax::parse_module(source).ok()?;
            let is_needed = one
                .functions()
                .any(|one| missing.contains(one.name.as_str()));
            is_needed.then_some((*name, one))
        });
        let Some((name, one)) = found else {
            return Ok(());
        };
        left.retain(|other| *other != name);

        let translated = translate(
            &one,
            Arch::Riscv64,
            Ordering::Symbols,
            &CBoundary::default(),
        );
        let mut translated = translated?;
        end_at_faults(&mut translated);
        merge(module, translated);
    }
}

/// Appends the sections of `program` to the sections of the same kind.
pub fn merge(module: &mut Module, program: Module) {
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

/// Sends the calls that tell of a fault to what ends the program.
fn end_at_faults(module: &mut Module) {
    let functions = module
        .sections
        .iter_mut()
        .flat_map(|part| &mut part.functions);
    for item in functions.flat_map(|function| &mut function.items) {
        let FunctionItem::Inst(inst) = item else {
            continue;
        };
        for operand in &mut inst.operands {
            if let Operand::Symbol(symbol) = operand {
                if FAULTS.contains(&symbol.name.as_str()) {
                    symbol.name = BOARD_FAULT.to_string();
                }
            }
        }
    }
}
