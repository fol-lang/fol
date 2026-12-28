//! Translation of assembled x86-64 modules for other processors.

pub mod aarch64;
pub mod boundary;
pub mod depth;
pub mod flags;
mod lp64d;
pub mod riscv64;

#[cfg(test)]
pub mod tests;

use asma::diag::AsmaError;
use asma::ir::{AssembledModule, Function, Module, SectionKind};
use asma::target::{Arch, CallingConv, TargetSpec};
use boundary::CBoundary;
use std::collections::BTreeSet;

/// Whether a symbol names code that keeps the x86-64 register conventions.
fn is_runtime_symbol(name: &str) -> bool {
    (name.starts_with("fol_rt_") || name.starts_with("__fol_"))
        && !name.starts_with("__fol_native_")
}

/// The loads and stores that keep their x86-64 order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ordering {
    /// Those of named data.
    Symbols,
    /// All but those of the stack.
    Shared,
}

/// Whether a function of a module can be rewritten for another processor.
pub fn fits(arch: Arch, function: &Function, boundary: &CBoundary) -> bool {
    let (ordering, translated) = (Ordering::Symbols, &|_: &str| true);
    if arch == Arch::Riscv64 {
        let options = riscv64::Options {
            ordering,
            translated,
            boundary,
        };
        return riscv64::Translator::new(&options)
            .function(function)
            .is_ok();
    }
    let options = aarch64::Options {
        ordering,
        translated,
        boundary,
    };
    aarch64::Translator::new(&options)
        .function(function)
        .is_ok()
}

/// Rewrites a module for another processor.
pub fn translate(
    module: &Module,
    arch: Arch,
    ordering: Ordering,
    boundary: &CBoundary,
) -> Result<Module, String> {
    let defined: BTreeSet<&str> = module
        .functions()
        .map(|function| function.name.as_str())
        .collect();
    let mut entries = boundary.entries().keys();
    if let Some(name) = entries.find(|name| !defined.contains(name.as_str())) {
        return Err(format!("C entry '{name}' has no code"));
    }
    let translated = &|name: &str| defined.contains(name) || is_runtime_symbol(name);
    let (text, convention) = if arch == Arch::Riscv64 {
        let options = riscv64::Options {
            ordering,
            translated,
            boundary,
        };
        let mut translator = riscv64::Translator::new(&options);
        module
            .functions()
            .try_for_each(|one| translator.function(one))?;
        (translator.finish(), CallingConv::Lp64d)
    } else {
        let options = aarch64::Options {
            ordering,
            translated,
            boundary,
        };
        let mut translator = aarch64::Translator::new(&options);
        module
            .functions()
            .try_for_each(|one| translator.function(one))?;
        (translator.finish(), CallingConv::Aapcs64)
    };
    let text = asma::syntax::parse_module(&text).map_err(|error| error.to_string())?;

    let mut translated = Module::new(arch, convention);
    translated.sections = text.sections;
    for section in &module.sections {
        let mut section = section.clone();
        section.functions.clear();
        if section.kind != SectionKind::Text || !section.data.is_empty() {
            translated.sections.push(section);
        }
    }
    prepare(&mut translated);
    Ok(translated)
}

/// Readies a module in the code of its processor for the assembler.
pub fn prepare(module: &mut Module) {
    if module.arch == Arch::Riscv64 {
        for section in &mut module.sections {
            let functions = section.functions.iter_mut();
            functions.for_each(riscv64::expand_addresses);
        }
    }
}

/// Writes the object of an assembled module.
pub fn emit(module: &mut AssembledModule, target: TargetSpec) -> Result<Vec<u8>, AsmaError> {
    match target.arch {
        Arch::Riscv64 => riscv64::emit_object(module),
        _ => asma::object::emit_object(module, target),
    }
}
