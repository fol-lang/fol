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
use crate::{location_to_range, EditorCompletionItem, LspLocation};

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

    /// Resolves a foreign routine, record, handle, or enum constant to its C header declaration.
    pub(super) fn foreign_definition(
        &self,
        program: &ResolvedProgram,
        symbol_id: SymbolId,
    ) -> Option<LspLocation> {
        if let Some(binding) = program.foreign_routine(symbol_id) {
            let interface = self.c_import(&binding.alias)?;
            let routine = interface.routine(&binding.fol_name)?;
            if !routine.origin.file.is_empty() {
                if let Some(canonical) = self.resolve_foreign_header_path(&routine.origin.file) {
                    let file = canonical.to_string_lossy().to_string();
                    let uri = crate::EditorDocumentUri::from_file_path(canonical)
                        .map(|u| u.as_str().to_string())
                        .unwrap_or_else(|_| format!("file://{file}"));
                    return Some(LspLocation {
                        uri,
                        range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                            file: Some(file),
                            line: routine.origin.line.max(1) as usize,
                            column: routine.origin.column.max(1) as usize,
                            length: Some(routine.symbol.len().max(1)),
                        }),
                    });
                }
            }
        }
        let (alias, needle, is_handle) = if let Some(binding) = program.foreign_record(symbol_id) {
            (binding.alias.as_str(), binding.name.as_str(), false)
        } else if let Some(binding) = program.foreign_handle(symbol_id) {
            (binding.alias.as_str(), binding.domain.as_str(), true)
        } else if let Some(binding) = program.foreign_constant(symbol_id) {
            (binding.alias.as_str(), binding.name.as_str(), false)
        } else {
            return None;
        };
        let interface = self.c_import(alias)?;
        let mut header_candidates: Vec<String> = Vec::new();
        let mut seen_headers = std::collections::BTreeSet::new();
        for routine in &interface.routines {
            if !routine.origin.file.is_empty() && seen_headers.insert(routine.origin.file.clone()) {
                header_candidates.push(routine.origin.file.clone());
            }
        }
        if let Some(pkg_root) = self.source_package_root.as_deref() {
            let manifest_path = fol_abi::import_manifest_path(pkg_root, alias);
            if let Ok(text) = std::fs::read_to_string(&manifest_path) {
                if let Ok(manifest) = fol_abi::ImportManifest::parse(&text) {
                    if !manifest.provenance.header.is_empty()
                        && seen_headers.insert(manifest.provenance.header.clone())
                    {
                        header_candidates.push(manifest.provenance.header);
                    }
                }
            }
        }
        for header in header_candidates {
            let Some(canonical) = self.resolve_foreign_header_path(&header) else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(&canonical) else {
                continue;
            };
            let masked = crate::source_scan::mask_non_code(&text);
            for (idx, (raw_line, code_line)) in text.lines().zip(masked.lines()).enumerate() {
                if let Some((byte_col, match_len)) =
                    find_c_ident_in_line(code_line, needle, is_handle)
                {
                    let col = raw_line[..byte_col.min(raw_line.len())].chars().count() + 1;
                    let file = canonical.to_string_lossy().to_string();
                    let uri = crate::EditorDocumentUri::from_file_path(canonical)
                        .map(|u| u.as_str().to_string())
                        .unwrap_or_else(|_| format!("file://{file}"));
                    return Some(LspLocation {
                        uri,
                        range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                            file: Some(file),
                            line: idx + 1,
                            column: col,
                            length: Some(match_len.max(1)),
                        }),
                    });
                }
            }
        }
        None
    }

    fn resolve_foreign_header_path(&self, raw: &str) -> Option<std::path::PathBuf> {
        let stripped = raw.strip_prefix("package/").unwrap_or(raw);
        let raw_path = Path::new(stripped);
        let mut candidates = Vec::new();
        if raw_path.is_absolute() {
            candidates.push(raw_path.to_path_buf());
        } else if let Some(root) = self.source_package_root.as_ref() {
            candidates.push(root.join(raw_path));
            if stripped != raw {
                candidates.push(root.join(raw));
            }
        }
        for resolved_path in candidates {
            let canonical = resolved_path.canonicalize().unwrap_or(resolved_path);
            if canonical.is_file() {
                return Some(canonical);
            }
        }
        None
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
        if let Some(binding) = program.foreign_constant(symbol_id) {
            let interface = self.c_import(&binding.alias)?;
            let constant = interface.constants.get(&binding.name)?;
            let ty = render_abi_type(&interface.types, constant.type_id);
            return Some(format!(
                " (C enum constant {}::{} = {} [{ty}] from import '{}')",
                binding.alias, binding.name, constant.value, binding.alias
            ));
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

    /// Completion items for a checked C import namespace (`alias::` or `local_alias::`).
    pub(super) fn c_import_completion_items(
        &self,
        qualifier: &str,
        document: Option<&crate::EditorDocument>,
    ) -> Vec<EditorCompletionItem> {
        let interface = self.c_import(qualifier).or_else(|| {
            if let Some(program) = self.current_program() {
                for imp in program.imports.iter() {
                    if imp.alias_name == qualifier {
                        let target = imp.import_target.trim().trim_matches('"');
                        if let Some(found) = self.c_import(target) {
                            return Some(found);
                        }
                    }
                }
            }
            if let Some(doc) = document {
                for line in doc.text.lines() {
                    let trimmed = line.trim();
                    let Some(rest) = trimmed.strip_prefix("use ") else {
                        continue;
                    };
                    let Some((alias_part, rhs)) = rest.split_once(':') else {
                        continue;
                    };
                    if alias_part.trim() != qualifier {
                        continue;
                    }
                    if let Some(open) = rhs.find('"') {
                        if let Some(close) = rhs[open + 1..].find('"') {
                            let target = &rhs[open + 1..open + 1 + close];
                            if let Some(found) = self.c_import(target) {
                                return Some(found);
                            }
                        }
                    }
                }
            }
            None
        });
        let Some(interface) = interface else {
            return Vec::new();
        };
        let mut items = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut push = |label: String, kind: u8, detail: String| {
            if seen.insert(label.clone()) {
                items.push(EditorCompletionItem {
                    label,
                    kind,
                    detail: Some(detail),
                    insert_text: None,
                });
            }
        };

        for routine in &interface.routines {
            let params = routine
                .parameters
                .iter()
                .map(|param| {
                    format!(
                        "{}: {}",
                        param.name,
                        render_abi_type(&interface.types, param.type_id)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let ret = render_abi_type(&interface.types, routine.result);
            let detail = if ret == "non" {
                format!("C fn({params})")
            } else {
                format!("C fn({params}): {ret}")
            };
            push(routine.fol_name.clone(), 3, detail);
        }

        for domain in interface.handle_domains() {
            let kind_note = if destroy_of(interface, domain).is_some() {
                "linear"
            } else {
                "borrow-only"
            };
            push(domain.to_string(), 22, format!("C handle ({kind_note})"));
        }

        for (_, ty) in interface.types.iter() {
            if let AbiType::Record { name, .. } = ty {
                push(
                    name.clone(),
                    22,
                    format!("C record {}::{name}", interface.alias),
                );
            }
        }

        for (alias_name, target_id) in &interface.type_aliases {
            let target = render_abi_type(&interface.types, *target_id);
            push(alias_name.clone(), 22, format!("C typedef -> {target}"));
        }

        for (const_name, constant) in &interface.constants {
            let ty = render_abi_type(&interface.types, constant.type_id);
            push(
                const_name.clone(),
                21,
                format!("C enum {ty} = {}", constant.value),
            );
        }

        items
    }
}

fn render_abi_type(table: &fol_abi::AbiTypeTable, id: fol_abi::AbiTypeId) -> String {
    match table.get(id) {
        Some(AbiType::Void) => "non".to_string(),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Bool)) => "bol".to_string(),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Char)) => "chr".to_string(),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(w))) => w.fol_spelling().to_string(),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Float(w))) => w.fol_spelling().to_string(),
        Some(AbiType::Record { name, .. }) => name.clone(),
        Some(AbiType::Entry { name, .. }) => name.clone(),
        Some(AbiType::OpaqueHandle { name }) => name.clone(),
        Some(AbiType::BorrowedString)
        | Some(AbiType::CString { .. })
        | Some(AbiType::CopiedString) => "str".to_string(),
        Some(AbiType::CStringList { .. }) | Some(AbiType::CopiedStringList) => {
            "vec[str]".to_string()
        }
        Some(AbiType::Pointer { target, .. }) => {
            format!("ptr[raw, {}]", render_abi_type(table, *target))
        }
        Some(AbiType::RawBytes { .. }) | Some(AbiType::OffsetPointer) => "ptr[raw, u8]".to_string(),
        Some(AbiType::RawSlice { element, .. }) | Some(AbiType::CopiedSlice { element }) => {
            format!("vec[{}]", render_abi_type(table, *element))
        }
        _ => "abi".to_string(),
    }
}

fn find_c_ident_in_line(
    line: &str,
    needle: &str,
    allow_case_insensitive: bool,
) -> Option<(usize, usize)> {
    let trimmed = line.trim_start();
    if trimmed.is_empty()
        || trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
    {
        return None;
    }
    for (idx, _) in line.match_indices(needle) {
        let before_ok = idx == 0
            || !line[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let after_ok = !line[idx + needle.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if before_ok && after_ok {
            return Some((idx, needle.chars().count()));
        }
    }
    if allow_case_insensitive {
        let lower_line = line.to_ascii_lowercase();
        let lower_needle = needle.to_ascii_lowercase();
        for (idx, _) in lower_line.match_indices(&lower_needle) {
            let before_ok = idx == 0
                || !lower_line[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
            let after_ok = !lower_line[idx + lower_needle.len()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            if before_ok && after_ok {
                return Some((idx, lower_needle.chars().count()));
            }
        }
    }
    None
}
