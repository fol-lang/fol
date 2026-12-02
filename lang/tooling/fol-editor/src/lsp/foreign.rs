//! Hover facts for symbols a C import mounts: handle domains, records, and
//! the routines that produce, borrow, and destroy handles.
//!
//! The resolver's foreign bindings say which symbol is which; the checked
//! manifest the snapshot was analyzed with supplies the destroy pairing and
//! the C layout.

use fol_abi::{AbiType, HandleRole, ImportedInterface};
use fol_resolver::{ResolvedProgram, SymbolId};
use fol_typecheck::{CheckedType, CheckedTypeId, TypedProgram};

use super::completion_helpers::render_checked_type;
use super::semantic::SemanticSnapshot;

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
            .map(|layout| format!("repr(C), size {}, align {}", layout.size, layout.align))
            .unwrap_or_else(|| "repr(C)".to_string());
        Some(format!(
            " (C record {alias}::{} from import '{alias}', {shape}: {fields})",
            binding.name
        ))
    }
}
