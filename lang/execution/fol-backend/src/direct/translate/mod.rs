//! Translation of assembled x86-64 modules for other processors.

mod aarch64;
pub mod boundary;
mod depth;
pub mod flags;

#[cfg(test)]
mod tests;

use asma::ir::{Function, Module, SectionKind};
use asma::target::{Arch, CallingConv};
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

/// Whether a function of a module can be rewritten for AArch64.
pub fn fits_aarch64(function: &Function, boundary: &CBoundary) -> bool {
    let options = aarch64::Options {
        ordering: Ordering::Symbols,
        translated: &|_| true,
        boundary,
    };
    let mut translator = aarch64::Translator::new(&options);
    translator.function(function).is_ok()
}

/// Rewrites a module for AArch64.
pub fn translate_to_aarch64(
    module: &Module,
    ordering: Ordering,
    boundary: &CBoundary,
) -> Result<Module, String> {
    let defined: BTreeSet<&str> = module
        .functions()
        .map(|function| function.name.as_str())
        .collect();
    if let Some(name) = boundary
        .entries()
        .keys()
        .find(|name| !defined.contains(name.as_str()))
    {
        return Err(format!("C entry '{name}' has no code"));
    }
    let options = aarch64::Options {
        ordering,
        translated: &|name| defined.contains(name) || is_runtime_symbol(name),
        boundary,
    };
    let mut translator = aarch64::Translator::new(&options);
    for function in module.functions() {
        translator.function(function)?;
    }
    let text =
        asma::syntax::parse_module(&translator.finish()).map_err(|error| error.to_string())?;

    let mut translated = Module::new(Arch::Aarch64, CallingConv::Aapcs64);
    translated.sections = text.sections;
    for section in &module.sections {
        let mut section = section.clone();
        section.functions.clear();
        if section.kind != SectionKind::Text || !section.data.is_empty() {
            translated.sections.push(section);
        }
    }
    Ok(translated)
}
