use crate::{
    LoweredBlock, LoweredLocal, LoweredPackage, LoweredRoutine, LoweringError, LoweringErrorKind,
    LoweringResult,
};
use fol_parser::ast::{AstNode, ParsedSourceUnitKind};
use fol_resolver::{SourceUnitId, SymbolId, SymbolKind};
use fol_typecheck::CheckedType;
use std::collections::BTreeSet;

use super::symbol_lookup::{find_routine_symbol_for_item, find_symbol_in_scope_or_descendants};
use super::type_decls::lower_symbol_signature;

pub fn lower_routine_signatures(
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
            if let AstNode::StdDecl { body, .. } = &item.node {
                // Lower default-body routines inside standards so they are
                // visible to method resolution as regular routine decls.
                for member in body {
                    let Some(name) = routine_name(member) else {
                        continue;
                    };
                    let has_default_body = match member {
                        AstNode::FunDecl { body, .. } | AstNode::ProDecl { body, .. } => {
                            !body.is_empty()
                        }
                        _ => false,
                    };
                    if !has_default_body {
                        continue;
                    }
                    let Some(symbol_id) = find_routine_symbol_for_item(
                        &typed_package.program,
                        source_unit_id,
                        name,
                        member.syntax_id(),
                    ) else {
                        continue;
                    };
                    match lower_symbol_signature(typed_package, lowered_package, symbol_id) {
                        Ok(signature_type) => {
                            lowered_package
                                .routine_signatures
                                .insert(symbol_id, signature_type);
                        }
                        Err(error) => errors.push(error),
                    }
                }
                continue;
            }
            // A `log` lowers through the package's relation table instead.
            if matches!(item.node, AstNode::LogDecl { .. }) {
                continue;
            }
            let Some(name) = routine_name(&item.node) else {
                continue;
            };

            match find_routine_symbol_for_item(
                &typed_package.program,
                source_unit_id,
                name,
                item.node.syntax_id(),
            ) {
                Some(symbol_id) => {
                    match lower_symbol_signature(typed_package, lowered_package, symbol_id) {
                        Ok(signature_type) => {
                            lowered_package
                                .routine_signatures
                                .insert(symbol_id, signature_type);
                        }
                        Err(error) => errors.push(error),
                    }
                }
                None => errors.push(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("top-level routine '{name}' does not retain a resolved symbol"),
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

pub fn lower_routine_declarations(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &mut LoweredPackage,
    next_routine_index: &mut usize,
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
            let (name, syntax_id, params, asm_info) = match &item.node {
                AstNode::FunDecl {
                    name,
                    syntax_id,
                    params,
                    ..
                }
                | AstNode::ProDecl {
                    name,
                    syntax_id,
                    params,
                    ..
                } => (name.as_str(), *syntax_id, params.as_slice(), None),
                AstNode::AsmDecl {
                    options,
                    name,
                    syntax_id,
                    params,
                    arms,
                    fallback,
                    external_file,
                    external_symbol,
                    ..
                } => (
                    name.as_str(),
                    *syntax_id,
                    params.as_slice(),
                    Some((
                        options.as_slice(),
                        arms.as_slice(),
                        fallback.is_some(),
                        external_file.as_deref(),
                        external_symbol.as_deref(),
                    )),
                ),
                AstNode::LogDecl { .. } => continue,
                AstNode::StdDecl { body, .. } => {
                    // Standard default bodies: walk the inner routines and
                    // lower them as regular routines so method resolution
                    // can dispatch calls to their default implementations.
                    for member in body {
                        let (name, syntax_id, params, member_body) = match member {
                            AstNode::FunDecl {
                                name,
                                syntax_id,
                                params,
                                body,
                                ..
                            }
                            | AstNode::ProDecl {
                                name,
                                syntax_id,
                                params,
                                body,
                                ..
                            } => (
                                name.as_str(),
                                *syntax_id,
                                params.as_slice(),
                                body.as_slice(),
                            ),
                            _ => continue,
                        };
                        if member_body.is_empty() {
                            // Signature-only requirement — no default body
                            // to lower.
                            continue;
                        }
                        let Some(symbol_id) = find_routine_symbol_for_item(
                            &typed_package.program,
                            source_unit_id,
                            name,
                            syntax_id,
                        ) else {
                            continue;
                        };
                        match lower_routine_decl(
                            typed_package,
                            lowered_package,
                            symbol_id,
                            source_unit_id,
                            name,
                            syntax_id,
                            params,
                            next_routine_index,
                        ) {
                            Ok(mut routine) => {
                                routine.promises = member.promises();
                                lowered_package.routines.push(routine.id);
                                lowered_package.routine_decls.insert(routine.id, routine);
                            }
                            Err(error) => errors.push(error),
                        }
                    }
                    continue;
                }
                _ => continue,
            };

            match find_routine_symbol_for_item(
                &typed_package.program,
                source_unit_id,
                name,
                syntax_id,
            ) {
                Some(symbol_id) => match lower_routine_decl(
                    typed_package,
                    lowered_package,
                    symbol_id,
                    source_unit_id,
                    name,
                    syntax_id,
                    params,
                    next_routine_index,
                ) {
                    Ok(mut routine) => {
                        routine.promises = item.node.promises();
                        let index = typed_package.program.resolved().syntax_index();
                        routine.body_left_out = index.left_out(item.node_id).is_some();
                        if let Some((options, arms, has_fallback, external_file, external_symbol)) =
                            asm_info
                        {
                            let pkg_sanitized: String = lowered_package
                                .identity
                                .display_name
                                .chars()
                                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                                .collect();
                            let link_symbol =
                                external_symbol.map(str::to_string).unwrap_or_else(|| {
                                    format!(
                                        "__fol_asm_{}_{}_{}",
                                        pkg_sanitized, routine.name, routine.id.0
                                    )
                                });
                            let resolved = typed_package.program.resolved();
                            let routine_scope = syntax_id
                                .and_then(|id| resolved.scope_for_syntax(id))
                                .or_else(|| resolved.symbol(symbol_id).map(|sym| sym.scope));
                            let layout_consts =
                                fol_typecheck::asm_check::collect_layout_constants_in_scope(
                                    &typed_package.program,
                                    resolved,
                                    routine_scope,
                                );
                            routine.asm_spec = Some(crate::LoweredAsmSpec {
                                link_symbol,
                                abi: fol_parser::ast::asm_options_abi(options).map(str::to_string),
                                allow_unsaved: fol_parser::ast::asm_options_allow_unsaved(options),
                                inline_hint: fol_parser::ast::asm_options_inline(options),
                                param_names: params.iter().map(|p| p.name.clone()).collect(),
                                arms: arms
                                    .iter()
                                    .map(|a| crate::LoweredAsmArm {
                                        arch: a.arch.clone(),
                                        features: a.features.clone(),
                                        body: a.body.clone(),
                                        body_line: a.body_line,
                                        body_col: a.body_col,
                                    })
                                    .collect(),
                                layout_consts,
                                has_fallback,
                                external_file: external_file.map(str::to_string),
                            });
                        }
                        lowered_package.routines.push(routine.id);
                        lowered_package.routine_decls.insert(routine.id, routine);
                    }
                    Err(error) => errors.push(error),
                },
                None => errors.push(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("top-level routine '{name}' does not retain a resolved symbol"),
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

// Routine lowering receives the routine declaration fields plus shared IR
// state; grouping them would duplicate the typed routine representation.
/// The fields of a record that hold linear values.
fn linear_fields(
    program: &fol_typecheck::TypedProgram,
    record: fol_typecheck::CheckedTypeId,
) -> BTreeSet<String> {
    let declared = match program.type_table().get(record) {
        Some(fol_typecheck::CheckedType::Declared { symbol, .. }) => program
            .typed_symbol(*symbol)
            .and_then(|symbol| symbol.declared_type),
        _ => None,
    };
    match program.type_table().get(declared.unwrap_or(record)) {
        Some(fol_typecheck::CheckedType::Record { fields }) => fields
            .iter()
            .filter(|(_, field)| program.type_resolves_to_lin(**field))
            .map(|(name, _)| name.clone())
            .collect(),
        _ => BTreeSet::new(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn lower_routine_decl(
    typed_package: &fol_typecheck::TypedPackage,
    lowered_package: &LoweredPackage,
    symbol_id: SymbolId,
    source_unit_id: SourceUnitId,
    name: &str,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    params: &[fol_parser::ast::Parameter],
    next_routine_index: &mut usize,
) -> Result<LoweredRoutine, LoweringError> {
    let signature = lowered_package
        .routine_signatures
        .get(&symbol_id)
        .copied()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "routine symbol {} does not retain a lowered signature",
                    symbol_id.0
                ),
            )
        })?;
    let typed_symbol = typed_package
        .program
        .typed_symbol(symbol_id)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "routine symbol {} disappeared from typed facts",
                    symbol_id.0
                ),
            )
        })?;

    let mut routine = LoweredRoutine::new(
        crate::LoweredRoutineId(*next_routine_index),
        name,
        crate::LoweredBlockId(0),
    );
    *next_routine_index += 1;
    routine.key = Some(crate::RoutineKey::Declared(routine.id));
    routine.symbol_id = Some(symbol_id);
    routine.source_unit_id = Some(source_unit_id);
    routine.signature = Some(signature);
    if let Some(symbol) = typed_package.program.resolved().symbol(symbol_id) {
        routine.exported =
            symbol.visibility == Some(fol_parser::ast::ParsedDeclVisibility::Exported);
        routine.declared_at = symbol.origin.clone();
    }
    routine.receiver_type = typed_symbol.receiver_type.and_then(|receiver_type| {
        lowered_package
            .checked_type_map
            .get(&receiver_type)
            .copied()
    });
    routine.linear_receiver = typed_symbol
        .receiver_type
        .filter(|receiver| typed_package.program.type_resolves_to_lin(*receiver))
        .map(|receiver| linear_fields(&typed_package.program, receiver));
    routine.generic_bounds = collect_generic_bounds(typed_package, typed_symbol.declared_type);
    let entry_block = routine.blocks.push(LoweredBlock {
        id: crate::LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: None,
    });
    routine.entry_block = entry_block;

    let mut next_local_index = 0;
    if let Some(receiver_type) = routine.receiver_type {
        let local_id = routine.locals.push(LoweredLocal {
            id: crate::LoweredLocalId(next_local_index),
            type_id: Some(receiver_type),
            name: Some("self".to_string()),
        });
        routine.params.push(local_id);
        next_local_index += 1;
    }

    let routine_scope_id = syntax_id
        .and_then(|syntax_id| typed_package.program.resolved().scope_for_syntax(syntax_id))
        .unwrap_or(typed_symbol.scope_id);
    if routine.receiver_type.is_some() {
        if let Some(self_symbol_id) = find_symbol_in_scope_or_descendants(
            &typed_package.program,
            source_unit_id,
            routine_scope_id,
            SymbolKind::Parameter,
            "self",
        ) {
            routine
                .local_symbols
                .insert(self_symbol_id, routine.params[0]);
        }
    }
    let checked_signature = typed_symbol.declared_type.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "routine symbol {} does not retain a checked signature",
                symbol_id.0
            ),
        )
    })?;
    let checked_param_types = match typed_package
        .program
        .type_table()
        .get(checked_signature)
        .cloned()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "routine symbol {} lost its checked signature shape",
                    symbol_id.0
                ),
            )
        })? {
        CheckedType::Routine(signature) => signature.params,
        _ => {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "routine symbol {} no longer lowers to a routine shape",
                    symbol_id.0
                ),
            ))
        }
    };

    for (param, checked_param_type) in params.iter().zip(checked_param_types.into_iter()) {
        let param_type = lowered_package
            .checked_type_map
            .get(&checked_param_type)
            .copied()
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "routine parameter '{}' on symbol {} does not map to a lowered type",
                        param.name, symbol_id.0
                    ),
                )
            })?;
        let local_id = routine.locals.push(LoweredLocal {
            id: crate::LoweredLocalId(next_local_index),
            type_id: Some(param_type),
            name: Some(param.name.clone()),
        });
        let Some(param_symbol_id) = find_symbol_in_scope_or_descendants(
            &typed_package.program,
            source_unit_id,
            routine_scope_id,
            SymbolKind::Parameter,
            &param.name,
        ) else {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "routine parameter '{}' does not map to a resolved symbol in its lowered scope",
                    param.name
                ),
            ));
        };
        routine.local_symbols.insert(param_symbol_id, local_id);
        routine.params.push(local_id);
        if param.is_mutex {
            routine.mutex_params.insert(local_id);
        }
        next_local_index += 1;
    }

    Ok(routine)
}

fn routine_name(node: &AstNode) -> Option<&str> {
    match node {
        AstNode::FunDecl { name, .. }
        | AstNode::ProDecl { name, .. }
        | AstNode::AsmDecl { name, .. } => Some(name.as_str()),
        _ => None,
    }
}

/// Pair each of a routine's generic parameters with the capability bounds it
/// declares. The parameter's rendered name lives on its checked type, and its
/// bounds are keyed by symbol, so the two are joined here rather than in the
/// backend, which sees names only.
fn collect_generic_bounds(
    typed_package: &fol_typecheck::TypedPackage,
    declared_type: Option<fol_typecheck::CheckedTypeId>,
) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    let mut bounds: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    let Some(CheckedType::Routine(signature)) =
        declared_type.and_then(|id| typed_package.program.type_table().get(id))
    else {
        return bounds;
    };
    let generic_params = signature.generic_params.clone();
    if generic_params.is_empty() {
        return bounds;
    }

    let table = typed_package.program.type_table();
    for index in 0..table.len() {
        let Some(CheckedType::Declared {
            symbol, name, kind, ..
        }) = table.get(fol_typecheck::CheckedTypeId(index))
        else {
            continue;
        };
        if *kind != fol_typecheck::DeclaredTypeKind::GenericParameter
            || !generic_params.contains(symbol)
        {
            continue;
        }
        let Some(capabilities) = typed_package
            .program
            .generic_capability_constraints(*symbol)
        else {
            continue;
        };
        bounds
            .entry(name.clone())
            .or_default()
            .extend(capabilities.iter().cloned());
    }
    bounds
}
