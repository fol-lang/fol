use crate::{
    LoweredFieldLayout, LoweredGlobal, LoweredPackage, LoweredTypeDecl, LoweredTypeDeclKind,
    LoweredVariantLayout, LoweringError, LoweringErrorKind, LoweringResult,
};
use fol_parser::ast::{AstNode, ParsedSourceUnitKind, TypeDefinition};
use fol_resolver::{SourceUnitId, SymbolId, SymbolKind};
use fol_typecheck::CheckedType;
use std::collections::BTreeSet;

use super::symbol_lookup::find_local_symbol_id;

pub fn lower_alias_declarations(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &mut LoweredPackage,
) -> LoweringResult<()> {
    let mut errors = Vec::new();

    for (source_unit_index, source_unit) in typed_package
        .program
        .resolved()
        .syntax()
        .source_units
        .iter()
        .enumerate()
    {
        if source_unit.kind == ParsedSourceUnitKind::Build {
            continue;
        }
        let source_unit_id = SourceUnitId(source_unit_index);
        for item in source_unit
            .items
            .iter()
            .filter(|item| !item.node.is_erased_declaration())
        {
            let AstNode::AliasDecl { name, .. } = &item.node else {
                continue;
            };

            match find_local_symbol_id(
                &typed_package.program,
                source_unit_id,
                SymbolKind::Alias,
                name,
            ) {
                Some(symbol_id) => {
                    if symbol_has_generic_params(&typed_package.program, symbol_id) {
                        continue;
                    }
                    match lower_symbol_signature(typed_package, lowered_package, symbol_id) {
                        Ok(target_type) => {
                            lowered_package.type_decls.insert(
                                symbol_id,
                                LoweredTypeDecl {
                                    symbol_id,
                                    source_unit_id,
                                    name: name.clone(),
                                    runtime_type: target_type,
                                    kind: LoweredTypeDeclKind::Alias { target_type },
                                },
                            );
                        }
                        Err(error) => errors.push(error),
                    }
                }
                None => errors.push(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("alias '{name}' does not retain a resolved symbol"),
                )),
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Give every mounted C record a FOL declaration to be emitted from.
///
/// An imported record has no AST to walk, so the loop below never sees it, and
/// without a declaration the backend has no struct to render for a type it is
/// asked to name.
///
/// The fields are put back into C's declaration order here, and that order is
/// load-bearing: the backend emits this struct `repr(C)`, so the offsets it
/// gets are the ones C gave the record. The checked type cannot supply the
/// order -- it keys its fields by name -- which is why the resolver carries it
/// down from the header.
fn lower_foreign_record_declarations(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &mut LoweredPackage,
) {
    let bindings: Vec<(SymbolId, String, Vec<String>)> = typed_package
        .program
        .resolved()
        .foreign_records()
        .map(|(symbol_id, binding)| (symbol_id, binding.name.clone(), binding.field_order.clone()))
        .collect();
    for (symbol_id, name, field_order) in bindings {
        let Some(runtime_type) =
            declared_node_runtime_type(typed_package, lowered_package, symbol_id, &name)
        else {
            continue;
        };
        let Some(CheckedType::Record { fields }) = typed_package
            .program
            .typed_symbol(symbol_id)
            .and_then(|typed_symbol| typed_symbol.declared_type)
            .and_then(|checked| typed_package.program.type_table().get(checked))
            .cloned()
        else {
            continue;
        };
        // In C's declaration order, which is what decides the offsets. The
        // checked type keys its fields by name, so the order is restored from
        // the binding rather than read off the map; a field the order does not
        // mention keeps its map position at the end, so a mismatch degrades to
        // the old behaviour instead of dropping a field.
        let mut ordered: Vec<(String, fol_typecheck::CheckedTypeId)> = fields.into_iter().collect();
        ordered.sort_by_key(|(name, _)| {
            field_order
                .iter()
                .position(|declared| declared == name)
                .unwrap_or(usize::MAX)
        });
        let mut lowered_fields = Vec::new();
        let mut complete = true;
        for (field_name, field_type) in ordered {
            match lowered_package.checked_type_map.get(&field_type).copied() {
                Some(type_id) => lowered_fields.push(LoweredFieldLayout {
                    name: field_name,
                    type_id,
                }),
                None => {
                    complete = false;
                    break;
                }
            }
        }
        if !complete {
            continue;
        }
        let source_unit_id = typed_package
            .program
            .resolved()
            .symbol(symbol_id)
            .map(|symbol| SourceUnitId(symbol.source_unit.0))
            .unwrap_or(SourceUnitId(0));
        lowered_package.type_decls.insert(
            symbol_id,
            LoweredTypeDecl {
                symbol_id,
                source_unit_id,
                name,
                runtime_type,
                kind: LoweredTypeDeclKind::Record {
                    fields: lowered_fields,
                },
            },
        );
    }
}

pub fn lower_record_declarations(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &mut LoweredPackage,
) -> LoweringResult<()> {
    let mut errors = Vec::new();
    lower_foreign_record_declarations(typed_package, lowered_package);

    for (source_unit_index, source_unit) in typed_package
        .program
        .resolved()
        .syntax()
        .source_units
        .iter()
        .enumerate()
    {
        if source_unit.kind == ParsedSourceUnitKind::Build {
            continue;
        }
        let source_unit_id = SourceUnitId(source_unit_index);
        for item in source_unit
            .items
            .iter()
            .filter(|item| !item.node.is_erased_declaration())
        {
            let AstNode::TypeDecl {
                name,
                type_def: TypeDefinition::Record { .. },
                ..
            } = &item.node
            else {
                continue;
            };

            match find_local_symbol_id(
                &typed_package.program,
                source_unit_id,
                SymbolKind::Type,
                name,
            ) {
                Some(symbol_id) => {
                    if symbol_has_generic_params(&typed_package.program, symbol_id) {
                        lower_generic_record_decl(
                            typed_package,
                            lowered_package,
                            symbol_id,
                            source_unit_id,
                            name,
                        );
                        continue;
                    }
                    match lower_record_decl(
                        typed_package,
                        lowered_package,
                        symbol_id,
                        source_unit_id,
                        name,
                    ) {
                        Ok(type_decl) => {
                            lowered_package.type_decls.insert(symbol_id, type_decl);
                        }
                        Err(error) => errors.push(error),
                    }
                }
                None => errors.push(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("record type '{name}' does not retain a resolved symbol"),
                )),
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub fn lower_entry_declarations(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &mut LoweredPackage,
) -> LoweringResult<()> {
    let mut errors = Vec::new();

    for (source_unit_index, source_unit) in typed_package
        .program
        .resolved()
        .syntax()
        .source_units
        .iter()
        .enumerate()
    {
        if source_unit.kind == ParsedSourceUnitKind::Build {
            continue;
        }
        let source_unit_id = SourceUnitId(source_unit_index);
        for item in source_unit
            .items
            .iter()
            .filter(|item| !item.node.is_erased_declaration())
        {
            let AstNode::TypeDecl {
                name,
                type_def: TypeDefinition::Entry { .. },
                ..
            } = &item.node
            else {
                continue;
            };

            match find_local_symbol_id(
                &typed_package.program,
                source_unit_id,
                SymbolKind::Type,
                name,
            ) {
                Some(symbol_id) => {
                    if symbol_has_generic_params(&typed_package.program, symbol_id) {
                        continue;
                    }
                    match lower_entry_decl(
                        typed_package,
                        lowered_package,
                        symbol_id,
                        source_unit_id,
                        name,
                    ) {
                        Ok(type_decl) => {
                            lowered_package.type_decls.insert(symbol_id, type_decl);
                        }
                        Err(error) => errors.push(error),
                    }
                }
                None => errors.push(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("entry type '{name}' does not retain a resolved symbol"),
                )),
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub fn synthesize_structural_runtime_type_declarations(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &mut LoweredPackage,
) -> LoweringResult<()> {
    let Some(source_unit_id) = typed_package
        .program
        .ordinary_source_units()
        .next()
        .map(|unit| unit.source_unit_id)
    else {
        return Ok(());
    };

    let mut existing_runtime_types = lowered_package
        .type_decls
        .values()
        .map(|type_decl| type_decl.runtime_type)
        .collect::<BTreeSet<_>>();
    let mut errors = Vec::new();
    let mut without_parameters = BTreeSet::new();

    for (checked_type_id, runtime_type) in lowered_package.checked_type_map.clone() {
        if existing_runtime_types.contains(&runtime_type) {
            continue;
        }

        let Some(mut checked_type) = typed_package
            .program
            .type_table()
            .get(checked_type_id)
            .cloned()
        else {
            errors.push(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "checked type {} disappeared while synthesizing structural runtime declarations",
                    checked_type_id.0
                ),
            ));
            continue;
        };
        // A generic instantiation (`Box[int]`) is a nominal `Declared` node;
        // its runtime struct is its substituted structural record, reached via
        // the apparent override. Synthesize the decl from that shape.
        let instance_name = match &checked_type {
            CheckedType::Declared { name, args, .. } if !args.is_empty() => Some(name.clone()),
            _ => None,
        };
        if instance_name.is_some() {
            if let Some(apparent_id) = typed_package
                .program
                .apparent_type_override(checked_type_id)
            {
                if let Some(apparent) = typed_package.program.type_table().get(apparent_id).cloned()
                {
                    checked_type = apparent;
                }
            }
        }
        if checked_type_contains_generic_parameter(
            &checked_type,
            &typed_package.program,
            &mut without_parameters,
        ) {
            continue;
        }

        let Some(type_decl) = synthesize_structural_type_decl(
            lowered_package,
            checked_type,
            runtime_type,
            source_unit_id,
            instance_name,
            |name| member_position(&typed_package.program, checked_type_id, name),
        ) else {
            continue;
        };
        existing_runtime_types.insert(runtime_type);
        lowered_package
            .type_decls
            .insert(type_decl.symbol_id, type_decl);
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub fn lower_global_declarations(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &mut LoweredPackage,
    next_global_index: &mut usize,
) -> LoweringResult<()> {
    let mut errors = fol_typecheck::check_global_initializers(&typed_package.program)
        .into_iter()
        .map(|error| {
            LoweringError::with_kind(LoweringErrorKind::Unsupported, error.message())
                .with_fallback_origin(error.origin().cloned())
        })
        .collect::<Vec<_>>();
    if !errors.is_empty() {
        return Err(errors);
    }

    for (source_unit_index, source_unit) in typed_package
        .program
        .resolved()
        .syntax()
        .source_units
        .iter()
        .enumerate()
    {
        if source_unit.kind == ParsedSourceUnitKind::Build {
            continue;
        }
        let source_unit_id = SourceUnitId(source_unit_index);
        for item in source_unit
            .items
            .iter()
            .filter(|item| !item.node.is_erased_declaration())
        {
            let (name, kind, mutable, value) = match &item.node {
                // `con` parses to a VarDecl carrying the Immutable option; a
                // constant global must not classify (and render) as mutable.
                AstNode::VarDecl {
                    name,
                    options,
                    value,
                    ..
                } => (
                    name.as_str(),
                    SymbolKind::ValueBinding,
                    !options.contains(&fol_parser::ast::VarOption::Immutable),
                    value.as_deref(),
                ),
                AstNode::LabDecl { name, value, .. } => (
                    name.as_str(),
                    SymbolKind::LabelBinding,
                    false,
                    value.as_deref(),
                ),
                _ => continue,
            };

            match find_local_symbol_id(&typed_package.program, source_unit_id, kind, name) {
                Some(symbol_id) => match lower_global_decl(
                    typed_package,
                    lowered_package,
                    symbol_id,
                    source_unit_id,
                    name,
                    mutable,
                    value,
                    next_global_index,
                ) {
                    Ok(global) => {
                        lowered_package.globals.push(global.id);
                        lowered_package.global_decls.insert(global.id, global);
                    }
                    Err(error) => {
                        let resolved = typed_package.program.resolved();
                        let origin = resolved.syntax_index().origin(item.node_id).cloned();
                        errors.push(error.with_fallback_origin(origin));
                    }
                },
                None => errors.push(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("top-level binding '{name}' does not retain a resolved symbol"),
                )),
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub(super) fn lower_symbol_signature(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &LoweredPackage,
    symbol_id: SymbolId,
) -> Result<crate::LoweredTypeId, LoweringError> {
    let checked_signature = typed_package
        .program
        .typed_symbol(symbol_id)
        .and_then(|typed_symbol| typed_symbol.declared_type)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "routine symbol {} does not retain a typed signature",
                    symbol_id.0
                ),
            )
        })?;

    lowered_package
        .checked_type_map
        .get(&checked_signature)
        .copied()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "routine symbol {} does not map to a lowering-owned signature type",
                    symbol_id.0
                ),
            )
        })
}

/// The lowered id of a type symbol's own `Declared` node, when the program
/// interned one.
///
/// A generic declaration has several (`Box[int]`, `Box[str]`); those belong to
/// their instantiations, so only an argument-free node identifies the
/// declaration itself.
fn declared_node_runtime_type(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &LoweredPackage,
    symbol_id: SymbolId,
    expected_name: &str,
) -> Option<crate::LoweredTypeId> {
    let table = typed_package.program.type_table();
    (0..table.len()).find_map(|raw| {
        let checked_id = fol_typecheck::CheckedTypeId(raw);
        match table.get(checked_id) {
            Some(CheckedType::Declared {
                symbol,
                name,
                kind,
                args,
            }) if *symbol == symbol_id
                && *kind == fol_typecheck::DeclaredTypeKind::Type
                && name == expected_name
                && args.is_empty() =>
            {
                lowered_package.checked_type_map.get(&checked_id).copied()
            }
            _ => None,
        }
    })
}

fn lower_record_decl(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &LoweredPackage,
    symbol_id: SymbolId,
    source_unit_id: SourceUnitId,
    name: &str,
) -> Result<LoweredTypeDecl, LoweringError> {
    let checked_type = typed_package
        .program
        .typed_symbol(symbol_id)
        .and_then(|typed_symbol| typed_symbol.declared_type)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "record symbol {} does not retain a typed runtime shape",
                    symbol_id.0
                ),
            )
        })?;
    // Look the runtime type up through this symbol's own `Declared` node rather
    // than through the bare record it resolves to. Records intern structurally,
    // so two declarations with the same field list share one record id; only
    // the `Declared` node carries which declaration this is, and lowering
    // stamps that name onto the interned type. Resolving the decl from the bare
    // record would give it the structural id while every *use* resolves to the
    // nominal one, and the backend would then find no declaration for the type
    // it was asked to render.
    let runtime_type = declared_node_runtime_type(typed_package, lowered_package, symbol_id, name)
        .or_else(|| lowered_package.checked_type_map.get(&checked_type).copied())
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "record symbol {} does not map to a lowered runtime type",
                    symbol_id.0
                ),
            )
        })?;
    let CheckedType::Record { fields } = typed_package
        .program
        .type_table()
        .get(checked_type)
        .cloned()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "record symbol {} lost its typed runtime definition",
                    symbol_id.0
                ),
            )
        })?
    else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "record symbol {} no longer lowers to a record shape",
                symbol_id.0
            ),
        ));
    };
    // Source declaration order decides every C struct offset, so the ordered
    // layout wins over the checked map. `CheckedType::Record` stores a
    // `BTreeMap`, and iterating it emitted fields alphabetically -- a record
    // declared `{zulu, alpha, mike}` lowered as `{alpha, mike, zulu}`.
    let declared_order: Vec<(String, fol_typecheck::CheckedTypeId)> = typed_package
        .program
        .declared_record_layout(symbol_id)
        .map(|layout| {
            layout
                .into_iter()
                .map(|field| (field.name, field.type_id))
                .collect()
        })
        .unwrap_or_else(|| fields.clone().into_iter().collect());

    let mut lowered_fields = Vec::new();
    for (field_name, field_type) in declared_order {
        let lowered_field_type = lowered_package
            .checked_type_map
            .get(&field_type)
            .copied()
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "record field '{field_name}' on symbol {} does not map to a lowered type",
                        symbol_id.0
                    ),
                )
            })?;
        lowered_fields.push(LoweredFieldLayout {
            name: field_name,
            type_id: lowered_field_type,
        });
    }

    Ok(LoweredTypeDecl {
        symbol_id,
        source_unit_id,
        name: name.to_string(),
        runtime_type,
        kind: LoweredTypeDeclKind::Record {
            fields: lowered_fields,
        },
    })
}

/// The place of a field or variant in the declaration of `type_id`, and the tag
/// of the variant.
fn member_position(
    program: &fol_typecheck::TypedProgram,
    type_id: fol_typecheck::CheckedTypeId,
    name: &str,
) -> Option<(usize, i64, bool)> {
    if let Some(fields) = program.record_layout(type_id) {
        let at = fields.iter().position(|field| field.name == name)?;
        return Some((at, 0, false));
    }
    let variants = program.entry_layout(type_id)?;
    let at = variants.iter().position(|variant| variant.name == name)?;
    Some((at, variants[at].discriminant, variants[at].explicit))
}

fn synthesize_structural_type_decl(
    lowered_package: &LoweredPackage,
    checked_type: CheckedType,
    runtime_type: crate::LoweredTypeId,
    source_unit_id: SourceUnitId,
    declared_name: Option<String>,
    position: impl Fn(&str) -> Option<(usize, i64, bool)>,
) -> Option<LoweredTypeDecl> {
    let symbol_id = synthetic_type_decl_symbol_id(runtime_type);
    match checked_type {
        CheckedType::Record { fields } => {
            let mut lowered_fields = Vec::new();
            for (field_name, field_type) in fields {
                let lowered_field_type =
                    lowered_package.checked_type_map.get(&field_type).copied()?;
                lowered_fields.push(LoweredFieldLayout {
                    name: field_name,
                    type_id: lowered_field_type,
                });
            }
            lowered_fields.sort_by_key(|field| position(&field.name).map(|(at, ..)| at));
            Some(LoweredTypeDecl {
                symbol_id,
                source_unit_id,
                name: declared_name.unwrap_or_else(|| format!("record_t{}", runtime_type.0)),
                runtime_type,
                kind: LoweredTypeDeclKind::Record {
                    fields: lowered_fields,
                },
            })
        }
        CheckedType::Entry { variants } => {
            let mut lowered_variants = Vec::new();
            for (index, (variant_name, variant_type)) in variants.into_iter().enumerate() {
                let lowered_variant_type = match variant_type {
                    Some(variant_type) => Some(
                        lowered_package
                            .checked_type_map
                            .get(&variant_type)
                            .copied()?,
                    ),
                    None => None,
                };
                let (_, discriminant, explicit) =
                    position(&variant_name).unwrap_or((index, index as i64, false));
                lowered_variants.push(LoweredVariantLayout {
                    name: variant_name,
                    payload_type: lowered_variant_type,
                    discriminant,
                    explicit,
                });
            }
            lowered_variants.sort_by_key(|variant| position(&variant.name).map(|(at, ..)| at));
            Some(LoweredTypeDecl {
                symbol_id,
                source_unit_id,
                name: declared_name.unwrap_or_else(|| format!("entry_t{}", runtime_type.0)),
                runtime_type,
                kind: LoweredTypeDeclKind::Entry {
                    variants: lowered_variants,
                },
            })
        }
        _ => None,
    }
}

fn synthetic_type_decl_symbol_id(runtime_type: crate::LoweredTypeId) -> SymbolId {
    SymbolId(usize::MAX - runtime_type.0)
}

/// Records a generic record declaration over its generic parameters, for the
/// prover; a declaration whose layout does not lower is left out.
fn lower_generic_record_decl(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &mut LoweredPackage,
    symbol_id: SymbolId,
    source_unit_id: SourceUnitId,
    name: &str,
) {
    let Ok(decl) = lower_record_decl(
        typed_package,
        lowered_package,
        symbol_id,
        source_unit_id,
        name,
    ) else {
        return;
    };
    let program = &typed_package.program;
    let generics = program
        .typed_symbol(symbol_id)
        .map(|typed_symbol| typed_symbol.generic_params.clone())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|generic| program.resolved().symbol(generic).map(|s| s.name.clone()))
        .collect();
    lowered_package
        .generic_types
        .insert(symbol_id, crate::LoweredGenericType { decl, generics });
}

fn symbol_has_generic_params(program: &fol_typecheck::TypedProgram, symbol_id: SymbolId) -> bool {
    program
        .typed_symbol(symbol_id)
        .is_some_and(|typed_symbol| !typed_symbol.generic_params.is_empty())
}

/// Adds every type that has no parameter to `without`, which it also skips.
fn checked_type_contains_generic_parameter(
    checked_type: &CheckedType,
    program: &fol_typecheck::TypedProgram,
    without: &mut BTreeSet<fol_typecheck::CheckedTypeId>,
) -> bool {
    struct Visited<'a> {
        without: &'a BTreeSet<fol_typecheck::CheckedTypeId>,
        new: BTreeSet<fol_typecheck::CheckedTypeId>,
    }

    fn contains_type_id(
        type_id: fol_typecheck::CheckedTypeId,
        program: &fol_typecheck::TypedProgram,
        visiting: &mut Visited,
    ) -> bool {
        if visiting.without.contains(&type_id) || !visiting.new.insert(type_id) {
            return false;
        }
        program
            .type_table()
            .get(type_id)
            .is_some_and(|checked| contains(checked, program, visiting))
    }

    fn contains(
        checked_type: &CheckedType,
        program: &fol_typecheck::TypedProgram,
        visiting: &mut Visited,
    ) -> bool {
        match checked_type {
            CheckedType::Declared {
                kind: fol_typecheck::DeclaredTypeKind::GenericParameter,
                ..
            } => true,
            // An opaque handle has no generic parameter inside it.
            CheckedType::ForeignHandle { .. }
            | CheckedType::Relation { .. }
            | CheckedType::Builtin(_) => false,
            // A generic INSTANTIATION (`Box[int]`, args non-empty) is generic iff
            // one of its concrete type arguments is — checking the declaration's
            // template (which always mentions `T`) would wrongly skip every
            // concrete instance's runtime decl.
            CheckedType::Declared { args, .. } if !args.is_empty() => args
                .iter()
                .any(|arg| contains_type_id(*arg, program, visiting)),
            CheckedType::Declared { symbol, .. } => program
                .typed_symbol(*symbol)
                .and_then(|typed_symbol| typed_symbol.declared_type)
                .is_some_and(|type_id| contains_type_id(type_id, program, visiting)),
            CheckedType::Array { element_type, .. }
            | CheckedType::Vector { element_type }
            | CheckedType::Sequence { element_type }
            | CheckedType::Channel { element_type }
            | CheckedType::ChannelSender { element_type }
            | CheckedType::ChannelReceiver { element_type }
            | CheckedType::Optional {
                inner: element_type,
            }
            | CheckedType::Owned {
                inner: element_type,
            }
            | CheckedType::Borrowed {
                inner: element_type,
                ..
            }
            | CheckedType::Pointer {
                target: element_type,
                ..
            } => contains_type_id(*element_type, program, visiting),
            CheckedType::Eventual {
                value_type,
                error_type,
            } => {
                contains_type_id(*value_type, program, visiting)
                    || error_type
                        .is_some_and(|error_type| contains_type_id(error_type, program, visiting))
            }
            CheckedType::Set { member_types } => member_types
                .iter()
                .any(|member| contains_type_id(*member, program, visiting)),
            CheckedType::Map {
                key_type,
                value_type,
            } => [key_type, value_type]
                .iter()
                .any(|type_id| contains_type_id(**type_id, program, visiting)),
            CheckedType::Error { inner } => {
                inner.is_some_and(|inner| contains_type_id(inner, program, visiting))
            }
            CheckedType::Record { fields } => fields
                .values()
                .any(|field| contains_type_id(*field, program, visiting)),
            CheckedType::Entry { variants } => variants
                .values()
                .flatten()
                .any(|variant| contains_type_id(*variant, program, visiting)),
            CheckedType::Routine(signature) => {
                signature
                    .params
                    .iter()
                    .any(|param| contains_type_id(*param, program, visiting))
                    || signature
                        .return_type
                        .is_some_and(|return_type| contains_type_id(return_type, program, visiting))
                    || signature
                        .error_type
                        .is_some_and(|error_type| contains_type_id(error_type, program, visiting))
            }
        }
    }

    let mut visited = Visited {
        without,
        new: BTreeSet::new(),
    };
    let found = contains(checked_type, program, &mut visited);
    let new = visited.new;
    if !found {
        without.extend(new);
    }
    found
}

fn lower_entry_decl(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &LoweredPackage,
    symbol_id: SymbolId,
    source_unit_id: SourceUnitId,
    name: &str,
) -> Result<LoweredTypeDecl, LoweringError> {
    let checked_type = typed_package
        .program
        .typed_symbol(symbol_id)
        .and_then(|typed_symbol| typed_symbol.declared_type)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "entry symbol {} does not retain a typed runtime shape",
                    symbol_id.0
                ),
            )
        })?;
    let runtime_type = declared_node_runtime_type(typed_package, lowered_package, symbol_id, name)
        .or_else(|| lowered_package.checked_type_map.get(&checked_type).copied())
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "entry symbol {} does not map to a lowered runtime type",
                    symbol_id.0
                ),
            )
        })?;
    let CheckedType::Entry { variants } = typed_package
        .program
        .type_table()
        .get(checked_type)
        .cloned()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "entry symbol {} lost its typed runtime definition",
                    symbol_id.0
                ),
            )
        })?
    else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "entry symbol {} no longer lowers to an entry shape",
                symbol_id.0
            ),
        ));
    };
    // Declaration order and explicit tags come from the typed side table;
    // `CheckedType::Entry` stores a `BTreeMap`, so iterating it would order
    // variants alphabetically and number them by that order.
    let declared: Vec<(String, Option<fol_typecheck::CheckedTypeId>, i64, bool)> = typed_package
        .program
        .declared_entry_layout(symbol_id)
        .map(|layout| {
            layout
                .into_iter()
                .map(|variant| {
                    (
                        variant.name,
                        variant.payload,
                        variant.discriminant,
                        variant.explicit,
                    )
                })
                .collect()
        })
        .unwrap_or_else(|| {
            variants
                .clone()
                .into_iter()
                .enumerate()
                .map(|(index, (name, payload))| (name, payload, index as i64, false))
                .collect()
        });

    let mut lowered_variants = Vec::new();
    for (variant_name, variant_type, discriminant, explicit) in declared {
        let lowered_variant_type = variant_type
            .map(|variant_type| {
                lowered_package
                    .checked_type_map
                    .get(&variant_type)
                    .copied()
                    .ok_or_else(|| {
                        LoweringError::with_kind(
                            LoweringErrorKind::InvalidInput,
                            format!(
                                "entry variant '{variant_name}' on symbol {} does not map to a lowered type",
                                symbol_id.0
                            ),
                        )
                    })
            })
            .transpose()?;
        lowered_variants.push(LoweredVariantLayout {
            name: variant_name,
            payload_type: lowered_variant_type,
            discriminant,
            explicit,
        });
    }

    Ok(LoweredTypeDecl {
        symbol_id,
        source_unit_id,
        name: name.to_string(),
        runtime_type,
        kind: LoweredTypeDeclKind::Entry {
            variants: lowered_variants,
        },
    })
}

/// The operand of a literal or negated number stored in a slot of `type_id`.
/// One character is text where the slot holds a `str`.
fn scalar_initializer(
    program: &fol_typecheck::TypedProgram,
    type_id: fol_typecheck::CheckedTypeId,
    value: &AstNode,
) -> Option<crate::control::LoweredOperand> {
    use crate::control::LoweredOperand;
    use fol_parser::ast::Literal;
    let value = strip_comments(value);
    if let AstNode::UnaryOp {
        op: fol_parser::ast::UnaryOperator::Neg,
        operand,
    } = value
    {
        let operand = strip_comments(operand);
        return matches!(
            operand,
            AstNode::Literal(Literal::Integer(_) | Literal::Float(_))
        )
        .then(|| scalar_initializer(program, type_id, operand))
        .flatten()
        .map(LoweredOperand::negated);
    }
    let AstNode::Literal(literal) = value else {
        return None;
    };
    Some(match literal {
        Literal::Integer(value) => LoweredOperand::integer(*value),
        Literal::Float(value) => LoweredOperand::Float(value.to_bits()),
        Literal::String(value) => LoweredOperand::Str(value.clone()),
        Literal::Character(value) if stores_str(program, type_id) => {
            LoweredOperand::Str(value.to_string())
        }
        Literal::Character(value) => LoweredOperand::Char(*value),
        Literal::Boolean(value) => LoweredOperand::Bool(*value),
        Literal::Nil => LoweredOperand::Nil,
    })
}

/// The start value of a global from its constant.
fn lower_constant(
    program: &fol_typecheck::TypedProgram,
    value: fol_typecheck::ConstantValue,
) -> Option<crate::model::LoweredGlobalInit> {
    use crate::model::LoweredGlobalInit;
    use fol_typecheck::ConstantValue;
    Some(match value {
        ConstantValue::Scalar(type_id, value) => {
            LoweredGlobalInit::Operand(scalar_initializer(program, type_id, &value)?)
        }
        ConstantValue::Record(fields) => LoweredGlobalInit::Record {
            fields: fields
                .into_iter()
                .map(|(name, value)| Some((name, lower_constant(program, value)?)))
                .collect::<Option<_>>()?,
        },
        ConstantValue::Entry { variant, payload } => LoweredGlobalInit::Entry {
            variant,
            payload: match payload {
                Some(payload) => Some(Box::new(lower_constant(program, *payload)?)),
                None => None,
            },
        },
        ConstantValue::Shell(value) => {
            LoweredGlobalInit::Shell(Box::new(lower_constant(program, *value)?))
        }
        ConstantValue::Relation(tuples) => {
            let column = |value| match lower_constant(program, value)? {
                LoweredGlobalInit::Operand(operand) => Some(operand),
                _ => None,
            };
            LoweredGlobalInit::Relation {
                tuples: tuples
                    .into_iter()
                    .map(|tuple| tuple.into_iter().map(column).collect())
                    .collect::<Option<_>>()?,
            }
        }
    })
}

fn stores_str(
    program: &fol_typecheck::TypedProgram,
    type_id: fol_typecheck::CheckedTypeId,
) -> bool {
    use fol_typecheck::{BuiltinType, CheckedType};
    match program.type_table().get(type_id) {
        Some(CheckedType::Builtin(BuiltinType::Str)) => true,
        Some(CheckedType::Optional { inner } | CheckedType::Error { inner: Some(inner) }) => {
            stores_str(program, *inner)
        }
        Some(CheckedType::Declared { symbol, .. }) => program
            .typed_symbol(*symbol)
            .and_then(|symbol| symbol.declared_type)
            .is_some_and(|declared| declared != type_id && stores_str(program, declared)),
        _ => false,
    }
}

fn strip_comments(mut node: &AstNode) -> &AstNode {
    while let AstNode::Commented { node: inner, .. } = node {
        node = inner;
    }
    node
}

#[allow(clippy::too_many_arguments)]
pub(super) fn lower_global_decl(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &LoweredPackage,
    symbol_id: SymbolId,
    source_unit_id: SourceUnitId,
    name: &str,
    mutable: bool,
    value: Option<&AstNode>,
    next_global_index: &mut usize,
) -> Result<LoweredGlobal, LoweringError> {
    let checked_type = typed_package
        .program
        .typed_symbol(symbol_id)
        .and_then(|typed_symbol| typed_symbol.declared_type)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "global symbol {} does not retain a checked type",
                    symbol_id.0
                ),
            )
        })?;
    let type_id = lowered_package
        .checked_type_map
        .get(&checked_type)
        .copied()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "global symbol {} does not map to a lowered type",
                    symbol_id.0
                ),
            )
        })?;
    // Global reads materialize through the declared initializer; without it a
    // `con LIMIT: int = 9` silently read the type default. V3 restricts global
    // initializers to literal values.
    let mut stripped = value;
    while let Some(AstNode::Commented { node, .. }) = stripped {
        stripped = Some(node);
    }
    let program = &typed_package.program;
    let unsupported_initializer = || {
        LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            format!(
                "global binding '{name}' requires a literal initializer (a scalar, or a record or entry of literals); construct other values inside a routine"
            ),
        )
    };
    let constant = |value: fol_typecheck::ConstantValue| {
        lower_constant(program, value).ok_or_else(unsupported_initializer)
    };
    let known = match stripped {
        Some(value) => fol_typecheck::constant_value(program, checked_type, value),
        None => fol_typecheck::declared_defaults(program, checked_type),
    };
    let initializer = match stripped {
        _ if known.is_some() => known.map(constant).transpose()?,
        Some(reference @ (AstNode::Identifier { .. } | AstNode::QualifiedIdentifier { .. })) => {
            let syntax_id = match reference {
                AstNode::Identifier { syntax_id, .. } => *syntax_id,
                AstNode::QualifiedIdentifier { path } => path.syntax_id(),
                _ => None,
            };
            let referenced = syntax_id.and_then(|syntax_id| {
                typed_package
                    .program
                    .resolved()
                    .references_at(syntax_id)
                    .next()
                    .and_then(|candidate| candidate.resolved)
            });
            let Some(referenced) = referenced else {
                return Err(unsupported_initializer());
            };
            // A C enumerator initializes the global with its value.
            if let Some(constant) = typed_package
                .program
                .resolved()
                .foreign_constant(referenced)
            {
                Some(crate::model::LoweredGlobalInit::Operand(
                    crate::control::LoweredOperand::Int(constant.value),
                ))
            } else {
                let (identity, origin_symbol) = typed_package
                    .program
                    .resolved()
                    .symbol(referenced)
                    .and_then(|symbol| symbol.mounted_from.as_ref())
                    .map(|provenance| {
                        (
                            provenance.package_identity.clone(),
                            provenance.foreign_symbol,
                        )
                    })
                    .unwrap_or_else(|| (lowered_package.identity.clone(), referenced));
                Some(crate::model::LoweredGlobalInit::GlobalRef {
                    package: identity,
                    symbol: origin_symbol,
                })
            }
        }
        Some(_) => {
            return Err(unsupported_initializer());
        }
        None => None,
    };
    let global = LoweredGlobal {
        id: crate::LoweredGlobalId(*next_global_index),
        symbol_id,
        source_unit_id,
        name: name.to_string(),
        type_id,
        mutable,
        initializer,
    };
    *next_global_index += 1;
    Ok(global)
}
