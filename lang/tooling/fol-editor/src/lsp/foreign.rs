//! Hover facts for symbols a C import mounts: handle domains, records, and
//! the routines that produce, borrow, and destroy handles.
//!
//! The resolver's foreign bindings say which symbol is which; the checked
//! manifest the snapshot was analyzed with supplies the destroy pairing and
//! the C layout.

use fol_abi::{AbiType, HandleRole, ImportErrorConvention, ImportedInterface};
use fol_resolver::{ResolvedProgram, SymbolId};
use fol_typecheck::{CheckedType, CheckedTypeId, TypedProgram};
use std::path::Path;

use super::completion_helpers::render_checked_type;
use super::semantic::SemanticSnapshot;
use crate::{location_to_range, LspLocation};

/// The routine that consumes a handle of `domain`, which is its destroy.
fn destroy_of<'a>(interface: &'a ImportedInterface, domain: &str) -> Option<&'a str> {
    interface.routines.iter().find_map(|routine| {
        let handle = routine.handle.as_ref()?;
        (handle.domain == domain && handle.role == HandleRole::Consumes)
            .then_some(routine.fol_name.as_str())
    })
}

/// Strip ownership and loan wrappers down to the value's own type.
fn value_type(typed: &TypedProgram, mut type_id: CheckedTypeId) -> CheckedTypeId {
    loop {
        match typed.type_table().get(type_id) {
            Some(CheckedType::Owned { inner }) | Some(CheckedType::Borrowed { inner, .. }) => {
                type_id = *inner
            }
            _ => return type_id,
        }
    }
}

impl SemanticSnapshot {
    fn c_import(&self, alias: &str) -> Option<&ImportedInterface> {
        self.c_imports
            .iter()
            .find(|interface| interface.alias == alias)
    }

    /// The name a foreign type symbol stands for, when it has no checked type
    /// of its own.
    pub(super) fn foreign_type_name(
        &self,
        program: &ResolvedProgram,
        symbol_id: SymbolId,
    ) -> Option<String> {
        let binding = program.foreign_handle(symbol_id)?;
        Some(format!("{}::{}", binding.alias, binding.domain))
    }

    /// Resolves a foreign routine symbol to its C header declaration location.
    pub(super) fn foreign_definition(
        &self,
        program: &ResolvedProgram,
        symbol_id: SymbolId,
    ) -> Option<LspLocation> {
        let binding = program.foreign_routine(symbol_id)?;
        let interface = self.c_import(&binding.alias)?;
        let routine = interface.routine(&binding.fol_name)?;
        if routine.origin.file.is_empty() {
            return None;
        }
        let raw_path = Path::new(&routine.origin.file);
        let resolved_path = if raw_path.is_absolute() {
            raw_path.to_path_buf()
        } else {
            self.source_package_root.as_ref()?.join(raw_path)
        };
        let canonical = resolved_path.canonicalize().unwrap_or(resolved_path);
        if !canonical.is_file() {
            return None;
        }
        let file = canonical.to_string_lossy().to_string();
        Some(LspLocation {
            uri: format!("file://{file}"),
            range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                file: Some(file),
                line: routine.origin.line.max(1) as usize,
                column: routine.origin.column.max(1) as usize,
                length: Some(routine.symbol.len().max(1)),
            }),
        })
    }

    /// What a C import says about `symbol_id`, as a hover suffix.
    pub(super) fn foreign_hover_summary(
        &self,
        program: &ResolvedProgram,
        typed: Option<&TypedProgram>,
        symbol_id: SymbolId,
    ) -> Option<String> {
        if let Some(binding) = program.foreign_handle(symbol_id) {
            return Some(self.handle_summary(&binding.alias, &binding.domain));
        }
        if program.foreign_record(symbol_id).is_some() {
            return self.record_summary(program, typed?, symbol_id);
        }
        if let Some(binding) = program.foreign_routine(symbol_id) {
            return self.routine_summary(&binding.alias, &binding.fol_name);
        }
        let typed = typed?;
        let type_id = value_type(typed, typed.typed_symbol(symbol_id)?.declared_type?);
        match typed.type_table().get(type_id)? {
            CheckedType::ForeignHandle { alias, domain, .. } => {
                Some(self.handle_summary(alias, domain))
            }
            CheckedType::Declared { symbol, .. } if program.foreign_record(*symbol).is_some() => {
                self.record_summary(program, typed, *symbol)
            }
            _ => None,
        }
    }

    fn handle_summary(&self, alias: &str, domain: &str) -> String {
        let origin = format!("foreign handle {alias}::{domain} from C import '{alias}'");
        match self.c_import(alias) {
            Some(interface) => match destroy_of(interface, domain) {
                Some(destroy) => format!(" ({origin}; linear, released by {alias}::{destroy})"),
                None => format!(" ({origin}; borrow-only, nothing releases it)"),
            },
            None => format!(" ({origin})"),
        }
    }

    fn routine_summary(&self, alias: &str, fol_name: &str) -> Option<String> {
        let interface = self.c_import(alias)?;
        let routine = interface.routine(fol_name)?;
        let mut summary = format!(" (C routine {} from import '{alias}'", routine.symbol);
        if let Some(handle) = &routine.handle {
            let domain = format!("{alias}::{}", handle.domain);
            summary.push_str(&match handle.role {
                HandleRole::Consumes => {
                    format!("; destroy of {domain}: releases the handle it consumes")
                }
                HandleRole::Produces => match destroy_of(interface, &handle.domain) {
                    Some(destroy) => {
                        format!("; produces a {domain}, released by {alias}::{destroy}")
                    }
                    None => format!("; produces a borrow-only {domain}"),
                },
                HandleRole::Borrows => format!("; borrows a {domain} for the call"),
            });
        }
        if !matches!(routine.error, ImportErrorConvention::Infallible) {
            summary.push_str(&format!("; error: {:?}", routine.error));
        }
        if !routine.buffers.is_empty() {
            summary.push_str(&format!("; {} buffer pair(s)", routine.buffers.len()));
        }
        if !routine.strings.is_empty() {
            summary.push_str(&format!("; {} C string(s)", routine.strings.len()));
        }
        if routine.callback.is_some() || routine.callback_table.is_some() {
            summary.push_str("; takes callback");
        }
        if !routine.origin.file.is_empty() {
            let file_name = Path::new(&routine.origin.file)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&routine.origin.file);
            summary.push_str(&format!("; header {file_name}:{}", routine.origin.line));
        }
        summary.push(')');
        Some(summary)
    }

    fn record_summary(
        &self,
        program: &ResolvedProgram,
        typed: &TypedProgram,
        record: SymbolId,
    ) -> Option<String> {
        let binding = program.foreign_record(record)?;
        let alias = binding.alias.as_str();
        let layout = self.c_import(alias).and_then(|interface| {
            let (id, _) = interface.types.iter().find(
                |(_, ty)| matches!(ty, AbiType::Record { name, .. } if *name == binding.name),
            )?;
            fol_abi::record_layout(&interface.types, id).ok()
        });
        let field_types = typed
            .typed_symbol(record)
            .and_then(|symbol| symbol.declared_type)
            .and_then(|type_id| match typed.type_table().get(type_id) {
                Some(CheckedType::Record { fields }) => Some(fields.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let fields = binding
            .field_order
            .iter()
            .map(|field| {
                let rendered = field_types
                    .get(field)
                    .map(|type_id| render_checked_type(typed.type_table(), *type_id))
                    .unwrap_or_else(|| "unknown".to_string());
                let offset = layout
                    .as_ref()
                    .and_then(|layout| layout.fields.iter().find(|place| &place.name == field))
                    .map(|place| format!(" @{}", place.offset))
                    .unwrap_or_default();
                format!("{field}: {rendered}{offset}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        let shape = layout
            .map(|layout| {
                let payload_bytes: u64 = layout.fields.iter().map(|f| f.size).sum();
                let padding = layout.size.saturating_sub(payload_bytes);
                if padding > 0 {
                    format!(
                        "repr(C), size {}, align {}, padding {}B",
                        layout.size, layout.align, padding
                    )
                } else {
                    format!("repr(C), size {}, align {}", layout.size, layout.align)
                }
            })
            .unwrap_or_else(|| "repr(C)".to_string());
        Some(format!(
            " (C record {alias}::{} from import '{alias}', {shape}: {fields})",
            binding.name
        ))
    }
}
