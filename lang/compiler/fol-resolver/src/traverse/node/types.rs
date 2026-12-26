use crate::{model::ResolvedProgram, ResolverError, ResolverSession, ScopeId, SourceUnitId};
use fol_parser::ast::{FolType, TypeDefinition};

use super::super::references::record_contract_reference;
use super::super::references::record_named_type_reference;

/// Built-in type names that exist only in ghost and proof declarations.
pub const GHOST_BUILTIN_TYPE_NAMES: &[&str] =
    &["nat", "big", "prp", "out", "nvr", "unt", "par", "lst"];
use super::super::references::record_qualified_type_reference;

pub fn resolve_type_reference(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    typ: &FolType,
) -> Result<(), ResolverError> {
    let found = resolve_type_parts(session, program, source_unit_id, scope_id, typ);
    super::note_failure(session, found)
}

fn resolve_type_parts(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    typ: &FolType,
) -> Result<(), ResolverError> {
    match typ {
        typ if typ.is_builtin_str() => {}
        FolType::Named { name, .. }
            if session.ghost_depth > 0
                && (GHOST_BUILTIN_TYPE_NAMES.contains(&name.as_str())
                    || name.starts_with("out[")
                    || name.starts_with("par[")
                    || name.starts_with("lst[")) => {}
        FolType::Named { name, .. } if name == "evt" || name.starts_with("evt[") => {
            // `evt[T]` is a deliberately non-nameable V3 internal type. Leave
            // the precise diagnostic to typecheck instead of reporting it as
            // an ordinary missing user declaration.
        }
        FolType::Named { name, syntax_id } => {
            record_named_type_reference(
                program,
                source_unit_id,
                scope_id,
                name,
                *syntax_id,
                syntax_id
                    .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                    .cloned(),
            )?;
        }
        FolType::Array { element_type, .. }
        | FolType::Vector { element_type }
        | FolType::Sequence { element_type }
        | FolType::Channel { element_type }
        | FolType::ChannelSender { element_type }
        | FolType::ChannelReceiver { element_type }
        | FolType::Mutex {
            inner: element_type,
        } => {
            resolve_type_reference(session, program, source_unit_id, scope_id, element_type)?;
        }
        FolType::Matrix { element_type, .. } => {
            resolve_type_reference(session, program, source_unit_id, scope_id, element_type)?;
        }
        FolType::Set { types }
        | FolType::Multiple { types }
        | FolType::Union { types }
        | FolType::Relation { columns: types } => {
            for part in types {
                resolve_type_reference(session, program, source_unit_id, scope_id, part)?;
            }
        }
        FolType::Map {
            key_type,
            value_type,
        } => {
            resolve_type_reference(session, program, source_unit_id, scope_id, key_type)?;
            resolve_type_reference(session, program, source_unit_id, scope_id, value_type)?;
        }
        FolType::Record { fields } => {
            for field_type in fields.values() {
                resolve_type_reference(session, program, source_unit_id, scope_id, field_type)?;
            }
        }
        FolType::Entry { variants } => {
            for variant in variants.values().flatten() {
                resolve_type_reference(session, program, source_unit_id, scope_id, variant)?;
            }
        }
        FolType::Optional { inner }
        | FolType::Owned { inner }
        | FolType::Borrowed { inner, .. }
        | FolType::Pointer { target: inner, .. } => {
            resolve_type_reference(session, program, source_unit_id, scope_id, inner)?;
        }
        FolType::Error { inner } => {
            if let Some(inner) = inner {
                resolve_type_reference(session, program, source_unit_id, scope_id, inner)?;
            }
        }
        FolType::Eventual {
            value_type,
            error_type,
            // The public lifetime `L` from `evt[L, T]` is preserved for
            // formatting but, like `[bor=L]`, not yet region-resolved.
            ..
        } => {
            resolve_type_reference(session, program, source_unit_id, scope_id, value_type)?;
            if let Some(error_type) = error_type {
                resolve_type_reference(session, program, source_unit_id, scope_id, error_type)?;
            }
        }
        FolType::Limited { base, limits } => {
            resolve_type_reference(session, program, source_unit_id, scope_id, base)?;
            for limit in limits {
                super::traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    limit,
                    false,
                    None,
                )?;
            }
        }
        FolType::Function {
            params,
            return_type,
            error_type,
            env_lifetime: _,
            procedure: _,
        } => {
            for param in params {
                resolve_type_reference(session, program, source_unit_id, scope_id, param)?;
            }
            resolve_type_reference(session, program, source_unit_id, scope_id, return_type)?;
            if let Some(error_type) = error_type {
                resolve_type_reference(session, program, source_unit_id, scope_id, error_type)?;
            }
        }
        FolType::Generic { constraints, .. } => {
            for constraint in constraints {
                if constraint_is_capability_standard(constraint) {
                    continue;
                }
                let constraint = fol_parser::ast::declared_standard_of_constraint(constraint)
                    .unwrap_or_else(|| constraint.clone());
                resolve_type_reference(session, program, source_unit_id, scope_id, &constraint)?;
            }
        }
        FolType::QualifiedNamed { path } => {
            record_qualified_type_reference(program, source_unit_id, scope_id, path)?;
        }
        FolType::Int { .. }
        | FolType::Float { .. }
        | FolType::Char { .. }
        | FolType::Bool
        | FolType::Never
        | FolType::Any
        | FolType::None
        | FolType::Package { .. }
        | FolType::Module { .. }
        | FolType::Block { .. }
        | FolType::Test { .. }
        | FolType::Location { .. } => {}
    }

    Ok(())
}

/// Whether a generic constraint names a compiler-owned constraint kind (a
/// capability standard, or `item`/`lif`). Such constraints are recognized
/// directly and are not resolved as type references.
pub fn constraint_is_capability_standard(constraint: &FolType) -> bool {
    if let FolType::Named { name, .. } = constraint {
        // Bounds arrive joined with `+`; the run is compiler-owned only when
        // every part is.
        return name.split('+').all(|part| {
            let base = part.split('[').next().unwrap_or(part);
            fol_parser::ast::is_compiler_owned_generic_constraint(base)
        });
    }
    false
}

/// Resolves the declared standards that bound the parameters in `generics`.
pub fn resolve_generic_bounds(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    generics: &[fol_parser::ast::Generic],
) -> Result<(), ResolverError> {
    for constraint in generics.iter().flat_map(|generic| &generic.constraints) {
        if constraint_is_capability_standard(constraint) {
            continue;
        }
        let constraint = fol_parser::ast::declared_standard_of_constraint(constraint)
            .unwrap_or_else(|| constraint.clone());
        resolve_type_reference(session, program, source_unit_id, scope_id, &constraint)?;
    }
    Ok(())
}

pub fn resolve_contract_reference(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    typ: &FolType,
) -> Result<(), ResolverError> {
    match typ {
        FolType::Named { name, syntax_id } => {
            // `Name[args]` generic-standard references land here as
            // `FolType::Named { name: "Name[args]" }`. Split off the
            // base name so the resolver can look it up against the
            // standard symbol; the type args are consumed later by the
            // typecheck pass when it substitutes them into the
            // standard's routine and field requirements.
            let base_name = match name.find('[') {
                Some(open) => &name[..open],
                None => name.as_str(),
            };
            // The compiler-owned capability standards (`copy`, `clone`, `fin`,
            // `send`, `share`) are recognized directly and do not resolve to a
            // user-declared `std` symbol, so they are not recorded as symbol
            // references here; typecheck interprets them as capability claims.
            if fol_parser::ast::is_capability_standard(base_name) {
                return Ok(());
            }
            record_contract_reference(
                program,
                source_unit_id,
                scope_id,
                base_name,
                *syntax_id,
                syntax_id
                    .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                    .cloned(),
            )?;
        }
        FolType::QualifiedNamed { path } => {
            record_qualified_type_reference(program, source_unit_id, scope_id, path)?;
        }
        _ => resolve_type_reference(session, program, source_unit_id, scope_id, typ)?,
    }

    Ok(())
}

pub fn resolve_type_definition(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    type_def: &TypeDefinition,
) -> Result<(), ResolverError> {
    match type_def {
        TypeDefinition::Record {
            fields,
            field_meta,
            field_order,
            members,
        } => {
            let ordered_names: Vec<&String> = if !field_order.is_empty() {
                field_order.iter().collect()
            } else {
                let mut keys: Vec<&String> = fields.keys().collect();
                keys.sort();
                keys
            };
            for name in ordered_names {
                if let Some(field_type) = fields.get(name) {
                    resolve_type_reference(session, program, source_unit_id, scope_id, field_type)?;
                }
                if let Some(default_expr) =
                    field_meta.get(name).and_then(|meta| meta.default.as_ref())
                {
                    super::traverse_node(
                        session,
                        program,
                        source_unit_id,
                        scope_id,
                        default_expr,
                        false,
                        None,
                    )?;
                }
            }
            for member in members {
                super::traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    member,
                    false,
                    None,
                )?;
            }
        }
        TypeDefinition::Entry {
            variants,
            variant_meta,
            variant_order,
            members,
        } => {
            let ordered_names: Vec<&String> = if !variant_order.is_empty() {
                variant_order.iter().collect()
            } else {
                let mut keys: Vec<&String> = variants.keys().collect();
                keys.sort();
                keys
            };
            for name in ordered_names {
                if let Some(Some(variant_type)) = variants.get(name) {
                    resolve_type_reference(
                        session,
                        program,
                        source_unit_id,
                        scope_id,
                        variant_type,
                    )?;
                }
                if let Some(meta) = variant_meta.get(name) {
                    for field in &meta.fields {
                        resolve_type_reference(
                            session,
                            program,
                            source_unit_id,
                            scope_id,
                            &field.param_type,
                        )?;
                    }
                    if let Some(default_expr) = &meta.default {
                        super::traverse_node(
                            session,
                            program,
                            source_unit_id,
                            scope_id,
                            default_expr,
                            false,
                            None,
                        )?;
                    }
                }
            }
            for member in members {
                super::traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    member,
                    false,
                    None,
                )?;
            }
        }
        TypeDefinition::Alias { target } => {
            resolve_type_reference(session, program, source_unit_id, scope_id, target)?;
        }
    }

    Ok(())
}
