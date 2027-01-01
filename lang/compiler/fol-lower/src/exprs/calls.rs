use super::body::{lower_panic_terminator, lower_report_terminator, routine_error_type};
use super::cursor::{canonical_symbol_key, LoweredValue, RoutineCursor, WorkspaceDeclIndex};
use super::expressions::{
    direct_local_identifier_value, lower_expression, lower_expression_expected,
    lower_expression_observed,
};
use crate::{control::LoweredInstrKind, ids::LoweredTypeId, LoweringError, LoweringErrorKind};
use fol_intrinsics::{select_intrinsic, IntrinsicEntry, IntrinsicSurface};
use fol_parser::ast::{AstNode, ContainerType};
use fol_resolver::{PackageIdentity, ReferenceKind, ScopeId, SourceUnitId, SymbolId, SymbolKind};
use std::borrow::Cow;
use std::collections::BTreeMap;

pub(crate) enum BoundLoweredCallArg<'a> {
    Explicit(&'a AstNode),
    Default(usize),
    VariadicPack(Vec<&'a AstNode>),
    VariadicUnpack(&'a AstNode),
}

struct DirectProcessorCall<'a> {
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    kind: ReferenceKind,
    display_name: Cow<'a, str>,
    args: &'a [AstNode],
}

fn direct_processor_call<'a>(
    task: &'a AstNode,
    surface: &str,
) -> Result<DirectProcessorCall<'a>, LoweringError> {
    match task {
        AstNode::FunctionCall {
            syntax_id,
            name,
            args,
            ..
        } => Ok(DirectProcessorCall {
            syntax_id: *syntax_id,
            kind: ReferenceKind::FunctionCall,
            display_name: Cow::Borrowed(name),
            args,
        }),
        AstNode::QualifiedFunctionCall { path, args, .. } => Ok(DirectProcessorCall {
            syntax_id: path.syntax_id(),
            kind: ReferenceKind::QualifiedFunctionCall,
            display_name: Cow::Owned(path.joined()),
            args,
        }),
        _ => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            format!("{surface} requires a direct named routine call"),
        )),
    }
}

/// The variadic pack is built at the call site from the concrete argument
/// expressions. When the callee is generic its declared variadic parameter
/// type still mentions the routine's generic parameter (e.g. `seq[T]`). Using
/// that as the pack's expected type would leak `T` into the caller's scope
/// (`FolSeq<t>` with `t` unbound), which the backend cannot emit. When there
/// are concrete elements to infer from, drop the generic expected type so the
/// pack is typed from its actual elements instead.
fn variadic_pack_expected(
    type_table: &crate::LoweredTypeTable,
    expected: Option<LoweredTypeId>,
    has_elements: bool,
) -> Option<LoweredTypeId> {
    match expected {
        Some(type_id) if has_elements && type_table.contains_generic_parameter(type_id) => None,
        other => other,
    }
}

/// The type a call argument is lowered at. A parameter that mentions a type
/// parameter of the callee takes the type that this call chose for it.
pub(crate) fn call_parameter_type(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    index: usize,
    declared: Option<LoweredTypeId>,
) -> Option<LoweredTypeId> {
    declared.map(|declared| {
        if !type_table.contains_generic_parameter(declared) {
            return declared;
        }
        syntax_id
            .and_then(|syntax_id| typed_package.program.call_signature(syntax_id))
            .and_then(|signature| signature.params.get(index))
            .and_then(|param| checked_type_map.get(param).copied())
            .unwrap_or(declared)
    })
}

pub(crate) fn bind_lowered_call_arguments<'a>(
    args: &'a [AstNode],
    param_names: &[String],
    param_defaults: &[Option<AstNode>],
    variadic_index: Option<usize>,
    display_name: &str,
) -> Result<Vec<BoundLoweredCallArg<'a>>, LoweringError> {
    let mut ordered_args = vec![None; param_names.len()];
    let mut variadic_trailing = Vec::new();
    let mut next_positional = 0usize;
    let mut seen_named = false;

    for arg in args {
        match arg {
            AstNode::NamedArgument { name, value } => {
                seen_named = true;
                let Some(index) = param_names.iter().position(|param| param == name) else {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "call to '{display_name}' does not have a parameter named '{name}'"
                        ),
                    ));
                };
                if ordered_args[index].is_some() {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "call to '{display_name}' supplies parameter '{name}' more than once"
                        ),
                    ));
                }
                ordered_args[index] = Some(value.as_ref());
            }
            AstNode::Unpack { .. } => {
                let Some(index) = variadic_index else {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "call-site unpack is only supported for variadic calls",
                    ));
                };
                if index + 1 != param_names.len()
                    || ordered_args[index].is_some()
                    || !variadic_trailing.is_empty()
                {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "call-site unpack cannot be combined with other variadic arguments",
                    ));
                }
                ordered_args[index] = Some(arg);
            }
            _ => {
                if seen_named {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("call to '{display_name}' cannot place positional arguments after named arguments"),
                    ));
                }
                if variadic_index.is_some_and(|index| next_positional >= index) {
                    variadic_trailing.push(arg);
                    continue;
                }
                if next_positional >= ordered_args.len() {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "call to '{display_name}' expects {} args but got {}",
                            param_names.len(),
                            args.len()
                        ),
                    ));
                }
                ordered_args[next_positional] = Some(arg);
                next_positional += 1;
            }
        }
    }

    if let Some(index) = variadic_index {
        if ordered_args[index].is_none() && !variadic_trailing.is_empty() {
            ordered_args[index] = Some(variadic_trailing[0]);
        }
    }

    let mut bound_args = Vec::with_capacity(ordered_args.len());
    for (index, arg) in ordered_args.into_iter().enumerate() {
        match arg {
            Some(AstNode::Unpack { value }) if variadic_index == Some(index) => {
                bound_args.push(BoundLoweredCallArg::VariadicUnpack(value.as_ref()));
            }
            Some(arg) if variadic_index == Some(index) && !variadic_trailing.is_empty() => {
                let mut packed = vec![arg];
                packed.extend(variadic_trailing.iter().skip(1).copied());
                bound_args.push(BoundLoweredCallArg::VariadicPack(packed));
            }
            Some(arg) => bound_args.push(BoundLoweredCallArg::Explicit(arg)),
            None if variadic_index == Some(index) => {
                bound_args.push(BoundLoweredCallArg::VariadicPack(Vec::new()));
            }
            None if matches!(param_defaults.get(index), Some(Some(_))) => {
                bound_args.push(BoundLoweredCallArg::Default(index));
            }
            None => {
                let missing_name = param_names
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| format!("#{index}"));
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "call to '{display_name}' is missing required argument '{missing_name}'"
                    ),
                ));
            }
        }
    }

    Ok(bound_args)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_default_call_argument(
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    callee_identity: &PackageIdentity,
    callee: crate::LoweredRoutineId,
    param_index: usize,
    expected: Option<LoweredTypeId>,
) -> Result<LoweredValue, LoweringError> {
    let default_info = decl_index
        .routine_param_defaults(callee_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "call target {}:{} does not retain lowered default arguments",
                    callee_identity.display_name, callee.0
                ),
            )
        })?;
    let default_expr = default_info
        .defaults
        .get(param_index)
        .and_then(Option::as_ref)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "call target {}:{} does not retain a default for parameter {}",
                    callee_identity.display_name, callee.0, param_index
                ),
            )
        })?;
    let typed_package = decl_index
        .typed_package(&default_info.package_identity)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "default argument lowering lost typed package '{}'",
                    default_info.package_identity.canonical_root
                ),
            )
        })?;
    lower_expression_expected(
        typed_package,
        type_table,
        checked_type_map,
        &default_info.package_identity,
        decl_index,
        cursor,
        default_info.source_unit_id,
        default_info.scope_id,
        expected,
        default_expr,
    )
}

/// The lowered type typecheck gave this expression, if it kept one.
fn checked_operand_lowered_type(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    node: &AstNode,
) -> Option<LoweredTypeId> {
    node.syntax_id()
        .and_then(|syntax_id| typed_package.program.typed_node(syntax_id))
        .and_then(|node| node.inferred_type)
        .and_then(|checked| checked_type_map.get(&checked).copied())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_dot_intrinsic_call(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    name: &str,
    args: &[AstNode],
) -> Result<LoweredValue, LoweringError> {
    let syntax_id = syntax_id.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("dot intrinsic '.{name}(...)' does not retain a syntax id"),
        )
    })?;
    let typed_node = typed_package.program.typed_node(syntax_id).ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("dot intrinsic '.{name}(...)' does not retain typed node facts"),
        )
    })?;
    let intrinsic_id = typed_node.intrinsic_id.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("dot intrinsic '.{name}(...)' does not retain a selected intrinsic id"),
        )
    })?;
    let checked_result = typed_node.inferred_type.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("dot intrinsic '.{name}(...)' does not retain a checked result type"),
        )
    })?;
    let result_type = checked_type_map
        .get(&checked_result)
        .copied()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("dot intrinsic '.{name}(...)' does not retain a lowered result type"),
            )
        })?;
    let lowering_mode = fol_intrinsics::lowering_mode_for_intrinsic(intrinsic_id);
    // Dispatch on the registry's canonical spelling so aliases (`.print` for
    // `.echo`) take the same lowering path as the name they alias.
    let canonical_name = fol_intrinsics::intrinsic_by_id(intrinsic_id)
        .map(|entry| entry.name)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("dot intrinsic '.{name}(...)' selected unregistered intrinsic id {intrinsic_id:?}"),
            )
        })?;
    let hook_error_type = if canonical_name == "narrow" {
        typed_node
            .intrinsic_param_types
            .first()
            .and_then(|checked| checked_type_map.get(checked).copied())
            .or_else(|| {
                checked_type_map
                    .get(&typed_package.program.builtin_types().int)
                    .copied()
            })
    } else {
        None
    };
    if matches!(
        lowering_mode,
        Some(fol_intrinsics::IntrinsicLoweringMode::DedicatedIr)
    ) && canonical_name == "len"
    {
        let [operand] = args else {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("dot intrinsic '.{name}(...)' expected exactly 1 operand"),
            ));
        };
        // Length is an observation. Reuse a direct local or non-cloning place path.
        if let Some(direct) = direct_local_identifier_value(typed_package, cursor, operand) {
            let result_local = cursor.allocate_local(result_type, None);
            cursor.push_instr(
                Some(result_local),
                LoweredInstrKind::LengthOf {
                    operand: direct.local_id,
                },
            )?;
            return Ok(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: None,
            });
        }
        if let Some((base, path, _)) = super::expressions::lower_lent_place_path(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            operand,
        )? {
            if !path.is_empty() {
                let result_local = cursor.allocate_local(result_type, None);
                cursor.push_instr(
                    Some(result_local),
                    LoweredInstrKind::LengthOfPlace { base, path },
                )?;
                return Ok(LoweredValue {
                    local_id: result_local,
                    type_id: result_type,
                    recoverable_error_type: None,
                });
            }
        }
        let text_type = matches!(operand, AstNode::Literal(_))
            .then(|| typed_package.program.builtin_types().str_)
            .and_then(|text| checked_type_map.get(&text).copied());
        let operand = lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            text_type,
            operand,
        )?;
        let result_local = cursor.allocate_local(result_type, None);
        cursor.push_instr(
            Some(result_local),
            LoweredInstrKind::LengthOf {
                operand: operand.local_id,
            },
        )?;
        return Ok(LoweredValue {
            local_id: result_local,
            type_id: result_type,
            recoverable_error_type: None,
        });
    }
    if matches!(
        lowering_mode,
        Some(fol_intrinsics::IntrinsicLoweringMode::DedicatedIr)
    ) && matches!(canonical_name, "type_name" | "size_of")
    {
        let [operand] = args else {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("dot intrinsic '.{name}(...)' expected exactly 1 operand"),
            ));
        };
        // Introspection observes the operand's type, never its value, so it
        // must not route through LoadLocal and move a move-only operand out.
        let operand = direct_local_identifier_value(typed_package, cursor, operand).map_or_else(
            || {
                lower_expression(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    operand,
                )
            },
            Ok,
        )?;
        let result_local = cursor.allocate_local(result_type, None);
        let kind = if canonical_name == "type_name" {
            LoweredInstrKind::TypeNameOf {
                operand: operand.local_id,
            }
        } else {
            LoweredInstrKind::SizeOfValue {
                operand: operand.local_id,
            }
        };
        cursor.push_instr(Some(result_local), kind)?;
        return Ok(LoweredValue {
            local_id: result_local,
            type_id: result_type,
            recoverable_error_type: None,
        });
    }
    // A two-operand comparison narrows an entry-variant read to the value it
    // carries, exactly as the `==` operator does. Typecheck already agreed to
    // the call; without the same narrowing here the operand would lower as the
    // entry.
    let comparison_expectations: [Option<LoweredTypeId>; 2] = match args {
        [left, right] if canonical_name != "len" => {
            let left_variant = super::expressions::is_entry_variant_access(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                left,
            );
            let right_variant = super::expressions::is_entry_variant_access(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                right,
            );
            match (left_variant, right_variant) {
                (true, false) => [
                    checked_operand_lowered_type(typed_package, checked_type_map, right),
                    None,
                ],
                (false, true) => [
                    None,
                    checked_operand_lowered_type(typed_package, checked_type_map, left),
                ],
                _ => [None, None],
            }
        }
        _ => [None, None],
    };
    let param_type = |index: usize| {
        typed_node
            .intrinsic_param_types
            .get(index)
            .and_then(|checked| checked_type_map.get(checked).copied())
    };
    let hooked = matches!(
        lowering_mode,
        Some(fol_intrinsics::IntrinsicLoweringMode::RuntimeHook)
    );
    let strings_observed = match canonical_name {
        "str_byte" | "str_sub" | "len" => 1,
        "str_find_from" => 2,
        "echo" | "write" | "write_err" if hooked => 1,
        _ => 0,
    };
    let lowered_args = args
        .iter()
        .enumerate()
        .map(|(index, arg)| {
            if hooked && args[index + 1..].iter().all(is_side_effect_free_index_expr) {
                if let Some(value) = lower_lent_vector_argument(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    param_type(index),
                    arg,
                )? {
                    return Ok(value);
                }
            }
            if index < strings_observed
                && args[index + 1..].iter().all(is_side_effect_free_index_expr)
            {
                if let Some(value) = direct_local_identifier_value(typed_package, cursor, arg)
                    .filter(|value| !cursor.routine.mutex_params.contains(&value.local_id))
                {
                    return Ok(value);
                }
            }
            lower_expression_expected(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                // The parameter type typecheck recorded on this call node. A
                // literal argument was shaped by it during checking, so lowering
                // emits it in that shape too. The comparison narrowing still
                // wins where it applies.
                comparison_expectations
                    .get(index)
                    .copied()
                    .flatten()
                    .or_else(|| param_type(index)),
                arg,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;

    let kind = match lowering_mode {
        // `echo`, `write`, and `write_err` forward their operand unchanged;
        // the hook runs for its side effect only.
        Some(fol_intrinsics::IntrinsicLoweringMode::RuntimeHook)
            if matches!(canonical_name, "echo" | "write" | "write_err") =>
        {
            let [operand] = lowered_args.as_slice() else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("dot intrinsic '.{name}(...)' expected exactly 1 lowered operand"),
                ));
            };
            cursor.push_instr(
                None,
                LoweredInstrKind::RuntimeHook {
                    intrinsic: intrinsic_id,
                    args: vec![operand.local_id],
                    error_type: None,
                },
            )?;
            return Ok(*operand);
        }
        // The remaining terminal/OS hooks produce a fresh value.
        Some(fol_intrinsics::IntrinsicLoweringMode::RuntimeHook) => LoweredInstrKind::RuntimeHook {
            intrinsic: intrinsic_id,
            args: lowered_args.iter().map(|value| value.local_id).collect(),
            error_type: hook_error_type,
        },
        _ => LoweredInstrKind::IntrinsicCall {
            intrinsic: intrinsic_id,
            args: lowered_args.iter().map(|value| value.local_id).collect(),
        },
    };
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(Some(result_local), kind)?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: hook_error_type,
    })
}

/// Lends a vector that is in a local or a field to a hook, which only reads it.
/// `None` when the parameter takes no vector or the argument is no such place.
#[allow(clippy::too_many_arguments)]
fn lower_lent_vector_argument(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    param_type: Option<LoweredTypeId>,
    arg: &AstNode,
) -> Result<Option<LoweredValue>, LoweringError> {
    let Some(vector) = param_type.filter(|param| {
        matches!(
            type_table.get(*param),
            Some(crate::LoweredType::Vector { .. })
        )
    }) else {
        return Ok(None);
    };
    let place = super::expressions::borrow_operand(arg);
    if let Some(value) = direct_local_identifier_value(typed_package, cursor, place) {
        return Ok(
            Some(value).filter(|value| !cursor.routine.mutex_params.contains(&value.local_id))
        );
    }
    if !is_side_effect_free_index_expr(place) {
        return Ok(None);
    }
    let lent = type_table.find(&crate::LoweredType::Borrowed {
        inner: vector,
        mutable: false,
    });
    super::expressions::lower_direct_borrow_reference(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        lent,
        place,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_pipe_or_expression(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    left: &AstNode,
    right: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    let observed_left = lower_expression_observed(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        None,
        left,
    )?;
    if observed_left.recoverable_error_type.is_none() {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "'||' lowering requires a recoverable expression on the left",
        ));
    }
    let bool_type = checked_type_map
        .get(&typed_package.program.builtin_types().bool_)
        .copied()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "lowered workspace lost builtin bool while lowering '||'",
            )
        })?;
    let condition_local = cursor.allocate_local(bool_type, None);
    cursor.push_instr(
        Some(condition_local),
        LoweredInstrKind::CheckRecoverable {
            operand: observed_left.local_id,
        },
    )?;

    let error_block = cursor.create_block();
    let success_block = cursor.create_block();
    let join_block = cursor.create_block();

    cursor.terminate_current_block(crate::LoweredTerminator::Branch {
        condition: condition_local,
        then_block: error_block,
        else_block: success_block,
    })?;

    // Lower the fallback arm first: a recoverable arm (chained `a || b || c`)
    // re-wraps the whole expression as recoverable, which changes the join
    // carrier from the plain value to the still-wrapped recoverable.
    cursor.switch_block(error_block)?;
    let fallback_value = lower_pipe_or_fallback(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        &observed_left,
        right,
    )?;

    let arm_recover = fallback_value
        .as_ref()
        .and_then(|value| value.recoverable_error_type);
    let keeps_value = arm_recover.is_some() || !gives_nothing(type_table, observed_left.type_id);
    let result_local = if arm_recover.is_some() {
        let carrier = fallback_value
            .as_ref()
            .and_then(|value| cursor.routine.locals.get(value.local_id))
            .and_then(|local| local.type_id)
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::Internal,
                    "recoverable fallback arm lost its lowered carrier type",
                )
            })?;
        cursor.allocate_local(carrier, None)
    } else {
        cursor.allocate_local(observed_left.type_id, None)
    };

    if let Some(fallback_value) = fallback_value.as_ref().filter(|_| keeps_value) {
        cursor.push_instr(
            None,
            LoweredInstrKind::StoreLocal {
                local: result_local,
                value: fallback_value.local_id,
            },
        )?;
    }
    if !cursor.current_block_terminated()? {
        cursor.terminate_current_block(crate::LoweredTerminator::Jump { target: join_block })?;
    }

    cursor.switch_block(success_block)?;
    if arm_recover.is_some() {
        // Keep the left side still wrapped; the outer handler unwraps it.
        cursor.push_instr(
            None,
            LoweredInstrKind::StoreLocal {
                local: result_local,
                value: observed_left.local_id,
            },
        )?;
    } else if keeps_value {
        let success_value = cursor.allocate_local(observed_left.type_id, None);
        cursor.push_instr(
            Some(success_value),
            LoweredInstrKind::UnwrapRecoverable {
                operand: observed_left.local_id,
            },
        )?;
        cursor.push_instr(
            None,
            LoweredInstrKind::StoreLocal {
                local: result_local,
                value: success_value,
            },
        )?;
    }
    cursor.terminate_current_block(crate::LoweredTerminator::Jump { target: join_block })?;

    cursor.switch_block(join_block)?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: observed_left.type_id,
        recoverable_error_type: arm_recover,
    })
}

/// Whether a type is the empty one of a call that gives nothing.
fn gives_nothing(type_table: &crate::LoweredTypeTable, type_id: LoweredTypeId) -> bool {
    matches!(
        type_table.get(type_id),
        Some(crate::LoweredType::Builtin(
            crate::LoweredBuiltinType::Never
        ))
    )
}

#[allow(clippy::too_many_arguments)]
fn lower_pipe_or_fallback(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    observed_left: &LoweredValue,
    right: &AstNode,
) -> Result<Option<LoweredValue>, LoweringError> {
    let expected_type = observed_left.type_id;
    let nothing = gives_nothing(type_table, expected_type);
    match right {
        AstNode::FunctionCall { name, args, .. } if name == "report" => {
            let lowered = match args.as_slice() {
                [value] => Some(
                    lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        routine_error_type(cursor, type_table),
                        value,
                    )?
                    .local_id,
                ),
                [] => {
                    let error_type = observed_left.recoverable_error_type.ok_or_else(|| {
                        LoweringError::with_kind(
                            LoweringErrorKind::InvalidInput,
                            "'|| report' requires a recoverable error type on the left",
                        )
                    })?;
                    let extracted = cursor.allocate_local(error_type, None);
                    cursor.push_instr(
                        Some(extracted),
                        LoweredInstrKind::ExtractRecoverableError {
                            operand: observed_left.local_id,
                        },
                    )?;
                    Some(extracted)
                }
                _ => {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("report expects exactly 1 value, got {}", args.len()),
                    ))
                }
            };
            lower_report_terminator(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                lowered,
            )?;
            Ok(None)
        }
        AstNode::PipeOrHandler {
            syntax_id,
            binding,
            body,
            ..
        } => {
            let error_type = observed_left.recoverable_error_type.ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "'|| on(...)' requires a recoverable error type on the left",
                )
            })?;
            let resolved = typed_package.program.resolved();
            let handler_scope = syntax_id
                .and_then(|id| resolved.scope_for_syntax(id))
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::Internal,
                        "'|| on(...)' handler lost its resolver scope",
                    )
                })?;
            let binding_symbol = resolved
                .symbols_in_scope(handler_scope)
                .into_iter()
                .find(|sym| {
                    sym.source_unit == source_unit_id
                        && sym.kind == fol_resolver::SymbolKind::ValueBinding
                        && sym.name == *binding
                })
                .map(|sym| sym.id)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::Internal,
                        format!("'|| on({binding})' lost its error binding symbol"),
                    )
                })?;
            let err_local = cursor.allocate_local(error_type, Some(binding.clone()));
            cursor.push_instr(
                Some(err_local),
                LoweredInstrKind::ExtractRecoverableError {
                    operand: observed_left.local_id,
                },
            )?;
            cursor
                .routine
                .local_symbols
                .insert(binding_symbol, err_local);
            cursor.register_next_scope_cleanup(type_table, decl_index, err_local, error_type);
            if nothing {
                super::body::lower_body_sequence(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    handler_scope,
                    body,
                    super::cursor::DeferScopeKind::Ordinary,
                )?;
                return Ok(None);
            }
            cursor.taken_value = Some(Some(expected_type));
            let value = super::body::lower_value_sequence(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                handler_scope,
                body,
            )?;
            match value {
                Some(val) => {
                    let coerced = super::containers::apply_expected_shell_wrap(
                        type_table,
                        decl_index,
                        cursor,
                        Some(expected_type),
                        val,
                    )?;
                    Ok(Some(coerced))
                }
                None => Ok(None),
            }
        }
        // `{}` after a call that gives a value is the empty one of its type.
        block if !nothing && block.is_empty_block() => lower_expression_observed(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            Some(expected_type),
            &AstNode::empty_literal(),
        )
        .map(Some),
        AstNode::Block { statements, .. } => {
            let block_scope = super::flow::inline_body_scope(typed_package, scope_id, statements)
                .unwrap_or(scope_id);
            if nothing {
                super::body::lower_body_sequence(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    block_scope,
                    statements,
                    super::cursor::DeferScopeKind::Ordinary,
                )?;
                return Ok(None);
            }
            cursor.taken_value = Some(Some(expected_type));
            super::body::lower_value_sequence(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                block_scope,
                statements,
            )
        }
        AstNode::FunctionCall { name, args, .. } if name == "panic" => {
            let entry = select_intrinsic(IntrinsicSurface::KeywordCall, "panic").map_err(|_| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "panic should remain a keyword intrinsic",
                )
            })?;
            lower_keyword_intrinsic_statement(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                entry,
                None,
                args,
            )
        }
        AstNode::Return { .. } | AstNode::Break => {
            use super::body::lower_body_node;
            let _ = lower_body_node(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                right,
            )?;
            Ok(None)
        }
        _ if nothing => super::body::lower_body_node(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            right,
        ),
        // A fallback arm may itself be recoverable (chained `a || b || c`);
        // the caller decides how to join it, so lower it observed.
        _ => lower_expression_observed(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            Some(expected_type),
            right,
        )
        .map(Some),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_check_call(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    _syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    args: &[AstNode],
) -> Result<LoweredValue, LoweringError> {
    let [operand] = args else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("check expects exactly 1 value, got {}", args.len()),
        ));
    };
    let observed = lower_expression_observed(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        None,
        operand,
    )?;
    if observed.recoverable_error_type.is_none() {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "check lowering requires a recoverable routine result operand",
        ));
    }
    let bool_type = checked_type_map
        .get(&typed_package.program.builtin_types().bool_)
        .copied()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "lowered workspace lost builtin bool while lowering check(...)",
            )
        })?;
    let result_local = cursor.allocate_local(bool_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::CheckRecoverable {
            operand: observed.local_id,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: bool_type,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_keyword_intrinsic_expression(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    entry: &IntrinsicEntry,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    args: &[AstNode],
) -> Result<LoweredValue, LoweringError> {
    match entry.name {
        "check" => lower_check_call(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            syntax_id,
            args,
        ),
        "panic" => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "panic lowering requires a statement or control-flow context",
        )),
        other => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("unsupported keyword intrinsic expression '{other}(...)'"),
        )),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_keyword_intrinsic_statement(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    entry: &IntrinsicEntry,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    args: &[AstNode],
) -> Result<Option<LoweredValue>, LoweringError> {
    match entry.name {
        "panic" => {
            lower_keyword_panic_terminator(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                args,
            )?;
            Ok(None)
        }
        // Not a terminator: the hook returns when the condition holds, so the
        // instruction is pushed for its effect and no value is produced.
        "assert" => {
            let mut lowered = Vec::with_capacity(args.len());
            for arg in args {
                lowered.push(
                    lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        None,
                        arg,
                    )?
                    .local_id,
                );
            }
            cursor.push_instr(
                None,
                LoweredInstrKind::RuntimeHook {
                    intrinsic: entry.id,
                    args: lowered,
                    error_type: None,
                },
            )?;
            Ok(None)
        }
        "check" => lower_keyword_intrinsic_expression(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            entry,
            syntax_id,
            args,
        )
        .map(Some),
        other => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("unsupported keyword intrinsic statement '{other}(...)'"),
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_keyword_panic_terminator(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    args: &[AstNode],
) -> Result<(), LoweringError> {
    let lowered = match args {
        [value] => Some(
            lower_expression_expected(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                None,
                value,
            )?
            .local_id,
        ),
        [] => None,
        _ => {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("panic expects at most 1 value, got {}", args.len()),
            ))
        }
    };
    lower_panic_terminator(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        lowered,
    )?;
    Ok(())
}

/// Calls the routine that a local or parameter holds. The outer result is
/// `None` for a name that holds no routine, the inner one for a call that
/// returns nothing.
#[allow(clippy::too_many_arguments)]
fn lower_local_routine_call(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    symbol_id: SymbolId,
    display_name: &str,
    args: &[AstNode],
) -> Result<Option<Option<LoweredValue>>, LoweringError> {
    let Some(local_id) = cursor.routine.local_symbols.get(&symbol_id).copied() else {
        return Ok(None);
    };
    let invalid = |problem: &str| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("call target '{display_name}' {problem}"),
        )
    };
    let local = cursor
        .routine
        .locals
        .get(local_id)
        .ok_or_else(|| invalid("maps to missing local"))?;
    let local_type_id = local
        .type_id
        .ok_or_else(|| invalid("local does not have a type"))?;
    let local_type = type_table
        .get(local_type_id)
        .ok_or_else(|| invalid("local type not found in type table"))?;
    let crate::LoweredType::Routine(signature) = local_type else {
        return Ok(None);
    };
    let signature = signature.clone();
    let callee_local = cursor.allocate_local(local_type_id, None);
    cursor.push_instr(
        Some(callee_local),
        LoweredInstrKind::LoadLocal { local: local_id },
    )?;
    let mut lowered_args = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        let lowered = lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            signature.params.get(index).copied(),
            arg,
        )?;
        lowered_args.push(lowered.local_id);
    }
    let result_type = super::helpers::call_result_type(
        typed_package,
        checked_type_map,
        signature.return_type,
        signature.error_type,
    );
    let result_local = result_type.map(|type_id| cursor.allocate_local(type_id, None));
    cursor.push_instr(
        result_local,
        LoweredInstrKind::CallIndirect {
            callee: callee_local,
            args: lowered_args,
            error_type: signature.error_type,
        },
    )?;
    Ok(Some(result_local.zip(result_type).map(
        |(local_id, type_id)| LoweredValue {
            local_id,
            type_id,
            recoverable_error_type: signature.error_type,
        },
    )))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_function_call(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    kind: ReferenceKind,
    display_name: &str,
    args: &[AstNode],
) -> Result<LoweredValue, LoweringError> {
    let resolved_symbol = resolve_reference_symbol(typed_package, syntax_id, kind, display_name)?;
    if let Some(query) = syntax_id.and_then(|id| typed_package.program.logic_query(id)) {
        return lower_query(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            resolved_symbol,
            query,
            args,
        );
    }
    let (owning_identity, owning_symbol_id) = canonical_symbol_key(
        current_identity,
        resolved_symbol.mounted_from.as_ref(),
        resolved_symbol.id,
    );
    let callee_opt = decl_index.routine_id_for_symbol(&owning_identity, owning_symbol_id);

    // If the symbol is not a top-level routine, check if it's a function-typed local/parameter
    if callee_opt.is_none() {
        if let Some(called) = lower_local_routine_call(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            resolved_symbol.id,
            display_name,
            args,
        )? {
            return called.ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::Unsupported,
                    format!("call to function-typed '{display_name}' with no return type cannot be used as a value"),
                )
            });
        }
        // An imported C routine has no lowered definition by construction:
        // the body is in the provider, not in this workspace.
        if let Some(binding) = typed_package
            .program
            .resolved()
            .foreign_routine(resolved_symbol.id)
            .cloned()
        {
            return lower_foreign_call(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                syntax_id,
                kind,
                display_name,
                args,
                &binding,
            )?
            // Expression position needs a value. A `void` provider reaching
            // here was used where its result is read, which typecheck already
            // refuses; the message names the routine rather than the shape.
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::Unsupported,
                    format!("imported routine '{display_name}' returns no value"),
                )
            });
        }
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("call target '{display_name}' does not map to a lowered routine definition"),
        ));
    }
    let callee = callee_opt.unwrap();
    // Prefer the call-site's recorded recoverable effect — this is the
    // monomorphized error type, which matters when the routine has a
    // generic error (e.g., `fun echo(T)(...): T / T`). Fall back to the
    // declared error type when no effect is recorded.
    let call_error_type = syntax_id
        .and_then(|syntax_id| typed_package.program.typed_node(syntax_id))
        .and_then(|node| node.recoverable_effect)
        .and_then(|effect| checked_type_map.get(&effect.error_type).copied())
        .or_else(|| lowered_symbol_error_type(typed_package, checked_type_map, resolved_symbol.id));
    let Some(result_type) = super::helpers::call_result_type(
        typed_package,
        checked_type_map,
        resolve_reference_type_id(typed_package, checked_type_map, syntax_id, kind),
        call_error_type,
    ) else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            format!(
                "procedure-style calls without a value result are not lowered in this slice yet: '{display_name}'"
            ),
        ));
    };
    let param_types = decl_index
        .routine_param_types(&owning_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("call target '{display_name}' does not retain lowered parameter types"),
            )
        })?
        .to_vec();
    let param_names = decl_index
        .routine_param_names(&owning_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("call target '{display_name}' does not retain lowered parameter names"),
            )
        })?;
    let param_defaults = decl_index
        .routine_param_defaults(&owning_identity, callee)
        .cloned()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("call target '{display_name}' does not retain lowered default arguments"),
            )
        })?;
    let ordered_args = bind_lowered_call_arguments(
        args,
        param_names,
        param_defaults.defaults.as_slice(),
        param_defaults.variadic_index,
        display_name,
    )?;
    let lowered_args = ordered_args
        .iter()
        .enumerate()
        .map(|(index, arg)| {
            let expected = call_parameter_type(
                typed_package,
                type_table,
                checked_type_map,
                syntax_id,
                index,
                param_types.get(index).copied(),
            );
            match arg {
                BoundLoweredCallArg::Explicit(arg) => lower_expression_expected(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    expected,
                    arg,
                ),
                BoundLoweredCallArg::Default(param_index) => lower_default_call_argument(
                    type_table,
                    checked_type_map,
                    decl_index,
                    cursor,
                    &owning_identity,
                    callee,
                    *param_index,
                    expected,
                ),
                BoundLoweredCallArg::VariadicUnpack(arg) => lower_expression_expected(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    expected,
                    arg,
                ),
                BoundLoweredCallArg::VariadicPack(args) => {
                    let packed = AstNode::ContainerLiteral {
                        container_type: ContainerType::Sequence,
                        elements: args.iter().map(|arg| (*arg).clone()).collect(),
                    };
                    let pack_expected =
                        variadic_pack_expected(type_table, expected, !args.is_empty());
                    lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        pack_expected,
                        &packed,
                    )
                }
            }
            .map(|value| value.local_id)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::Call {
            callee,
            args: lowered_args,
            error_type: call_error_type,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: call_error_type,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_spawn_call(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    task: &AstNode,
    detached: bool,
) -> Result<(), LoweringError> {
    if let AstNode::AnonymousFun {
        syntax_id,
        captures,
        params,
        return_type,
        error_type,
        body,
        ..
    }
    | AstNode::AnonymousPro {
        syntax_id,
        captures,
        params,
        return_type,
        error_type,
        body,
        ..
    } = task
    {
        if !params.is_empty() {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::Unsupported,
                "a directly spawned anonymous routine cannot declare call parameters",
            ));
        }
        let routine_ref = super::expressions::lower_anonymous_routine(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            *syntax_id,
            task.promises(),
            captures,
            params,
            return_type.as_ref(),
            error_type.as_ref(),
            body,
            true,
        )?;
        let anonymous_routine = cursor
            .routine
            .instructions
            .iter()
            .find_map(|instruction| {
                (instruction.result == Some(routine_ref.local_id))
                    .then_some(match instruction.kind {
                        LoweredInstrKind::RoutineRef { routine } => Some(routine),
                        _ => None,
                    })
                    .flatten()
            })
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "spawned anonymous routine did not retain its lowered routine reference",
                )
            })?;
        let mut capture_args = Vec::with_capacity(captures.len());
        for (capture_index, capture) in captures.iter().enumerate() {
            let outer_local = resolve_capture_outer_local(typed_package, cursor, scope_id, capture)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "spawn capture '{}' does not retain an outer local",
                            capture.name
                        ),
                    )
                })?;
            let taken = super::payloads::taken_payload(
                typed_package,
                cursor,
                capture.syntax_id,
                outer_local,
            )?;
            let outer_local = taken.map_or(outer_local, |taken| taken.local_id);
            let capture_type = cursor
                .anonymous_routines
                .iter()
                .find(|routine| routine.id == anonymous_routine)
                .and_then(|routine| {
                    routine
                        .params
                        .get(capture_index)
                        .copied()
                        .map(|param| (routine, param))
                })
                .and_then(|(routine, param)| {
                    routine.locals.get(param).and_then(|local| local.type_id)
                })
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "spawn capture '{}' does not retain its anonymous parameter type",
                            capture.name
                        ),
                    )
                })?;
            let capture_local = cursor.allocate_local(capture_type, None);
            let outer_type = cursor
                .routine
                .locals
                .get(outer_local)
                .and_then(|local| local.type_id)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "spawn capture '{}' does not retain an outer lowered type",
                            capture.name
                        ),
                    )
                })?;
            let capture_kind = match (type_table.get(outer_type), type_table.get(capture_type)) {
                (
                    Some(crate::LoweredType::Channel {
                        element_type: outer,
                    }),
                    Some(crate::LoweredType::ChannelSender {
                        element_type: captured,
                    }),
                ) if outer == captured => LoweredInstrKind::ChannelSender {
                    channel: outer_local,
                },
                (
                    Some(crate::LoweredType::ChannelSender {
                        element_type: outer,
                    }),
                    Some(crate::LoweredType::ChannelSender {
                        element_type: captured,
                    }),
                ) if outer == captured => LoweredInstrKind::LoadLocal { local: outer_local },
                // A value capture (`data[mov]`) moves the whole outer local into
                // the task as its captured parameter; the anon param type
                // matches the outer local type exactly.
                _ if outer_type == capture_type => {
                    LoweredInstrKind::LoadLocal { local: outer_local }
                }
                _ => {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "spawn capture '{}' did not lower to a sender endpoint or a moved value",
                            capture.name
                        ),
                    ));
                }
            };
            cursor.push_instr(Some(capture_local), capture_kind)?;
            capture_args.push(capture_local);
        }
        cursor.push_instr(
            None,
            LoweredInstrKind::SpawnCall {
                callee: anonymous_routine,
                args: capture_args,
                detached,
            },
        )?;
        return Ok(());
    }

    let direct = direct_processor_call(task, "spawn")?;
    let resolved_symbol = resolve_reference_symbol(
        typed_package,
        direct.syntax_id,
        direct.kind,
        direct.display_name.as_ref(),
    )?;
    let (owning_identity, owning_symbol_id) = canonical_symbol_key(
        current_identity,
        resolved_symbol.mounted_from.as_ref(),
        resolved_symbol.id,
    );
    let callee = decl_index
        .routine_id_for_symbol(&owning_identity, owning_symbol_id)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "spawn target '{}' does not map to a lowered routine",
                    direct.display_name
                ),
            )
        })?;
    let param_types = decl_index
        .routine_param_types(&owning_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "spawn target '{}' does not retain parameter types",
                    direct.display_name
                ),
            )
        })?
        .to_vec();
    let param_names = decl_index
        .routine_param_names(&owning_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "spawn target '{}' does not retain parameter names",
                    direct.display_name
                ),
            )
        })?;
    let param_defaults = decl_index
        .routine_param_defaults(&owning_identity, callee)
        .cloned()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "spawn target '{}' does not retain default arguments",
                    direct.display_name
                ),
            )
        })?;
    let ordered_args = bind_lowered_call_arguments(
        direct.args,
        param_names,
        &param_defaults.defaults,
        param_defaults.variadic_index,
        direct.display_name.as_ref(),
    )?;
    let lowered_args = ordered_args
        .iter()
        .enumerate()
        .map(|(index, arg)| {
            let expected = call_parameter_type(
                typed_package,
                type_table,
                checked_type_map,
                direct.syntax_id,
                index,
                param_types.get(index).copied(),
            );
            match arg {
                BoundLoweredCallArg::Explicit(arg) | BoundLoweredCallArg::VariadicUnpack(arg) => {
                    lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        expected,
                        arg,
                    )
                }
                BoundLoweredCallArg::Default(param_index) => lower_default_call_argument(
                    type_table,
                    checked_type_map,
                    decl_index,
                    cursor,
                    &owning_identity,
                    callee,
                    *param_index,
                    expected,
                ),
                BoundLoweredCallArg::VariadicPack(args) => {
                    let packed = AstNode::ContainerLiteral {
                        container_type: ContainerType::Sequence,
                        elements: args.iter().map(|arg| (*arg).clone()).collect(),
                    };
                    lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        variadic_pack_expected(type_table, expected, !args.is_empty()),
                        &packed,
                    )
                }
            }
            .map(|value| value.local_id)
        })
        .collect::<Result<Vec<_>, _>>()?;
    cursor.push_instr(
        None,
        LoweredInstrKind::SpawnCall {
            callee,
            args: lowered_args,
            detached,
        },
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_async_call(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    task: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    let direct = direct_processor_call(task, "| async")?;
    let resolved_symbol = resolve_reference_symbol(
        typed_package,
        direct.syntax_id,
        direct.kind,
        direct.display_name.as_ref(),
    )?;
    let (owning_identity, owning_symbol_id) = canonical_symbol_key(
        current_identity,
        resolved_symbol.mounted_from.as_ref(),
        resolved_symbol.id,
    );
    let callee = decl_index
        .routine_id_for_symbol(&owning_identity, owning_symbol_id)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "async target '{}' does not map to a lowered routine",
                    direct.display_name
                ),
            )
        })?;
    let param_types = decl_index
        .routine_param_types(&owning_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "async target '{}' does not retain parameter types",
                    direct.display_name
                ),
            )
        })?
        .to_vec();
    let param_names = decl_index
        .routine_param_names(&owning_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "async target '{}' does not retain parameter names",
                    direct.display_name
                ),
            )
        })?;
    let param_defaults = decl_index
        .routine_param_defaults(&owning_identity, callee)
        .cloned()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "async target '{}' does not retain default arguments",
                    direct.display_name
                ),
            )
        })?;
    let ordered_args = bind_lowered_call_arguments(
        direct.args,
        param_names,
        &param_defaults.defaults,
        param_defaults.variadic_index,
        direct.display_name.as_ref(),
    )?;
    let lowered_args = ordered_args
        .iter()
        .enumerate()
        .map(|(index, arg)| {
            let expected = call_parameter_type(
                typed_package,
                type_table,
                checked_type_map,
                direct.syntax_id,
                index,
                param_types.get(index).copied(),
            );
            match arg {
                BoundLoweredCallArg::Explicit(arg) | BoundLoweredCallArg::VariadicUnpack(arg) => {
                    lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        expected,
                        arg,
                    )
                }
                BoundLoweredCallArg::Default(param_index) => lower_default_call_argument(
                    type_table,
                    checked_type_map,
                    decl_index,
                    cursor,
                    &owning_identity,
                    callee,
                    *param_index,
                    expected,
                ),
                BoundLoweredCallArg::VariadicPack(args) => {
                    let packed = AstNode::ContainerLiteral {
                        container_type: ContainerType::Sequence,
                        elements: args.iter().map(|arg| (*arg).clone()).collect(),
                    };
                    lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        variadic_pack_expected(type_table, expected, !args.is_empty()),
                        &packed,
                    )
                }
            }
            .map(|value| value.local_id)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let typed_node = direct
        .syntax_id
        .and_then(|syntax_id| typed_package.program.typed_node(syntax_id));
    let value_type = typed_node
        .and_then(|node| node.inferred_type)
        .unwrap_or(typed_package.program.builtin_types().nothing);
    let value_type = checked_type_map.get(&value_type).copied().ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "async target '{}' does not retain a result type",
                direct.display_name
            ),
        )
    })?;
    let error_type = typed_node
        .and_then(|node| node.recoverable_effect)
        .and_then(|effect| checked_type_map.get(&effect.error_type).copied());
    let eventual_type = type_table
        .find(&crate::LoweredType::Eventual {
            value_type,
            error_type,
        })
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "async eventual type was not translated into lowered IR",
            )
        })?;
    let eventual_local = cursor.allocate_local(eventual_type, None);
    cursor.push_instr(
        Some(eventual_local),
        LoweredInstrKind::AsyncCall {
            callee,
            args: lowered_args,
            error_type,
        },
    )?;
    Ok(LoweredValue {
        local_id: eventual_local,
        type_id: eventual_type,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_statement_free_call(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    kind: ReferenceKind,
    display_name: &str,
    args: &[AstNode],
) -> Result<Option<LoweredValue>, LoweringError> {
    let resolved_symbol = resolve_reference_symbol(typed_package, syntax_id, kind, display_name)?;
    let (owning_identity, owning_symbol_id) = canonical_symbol_key(
        current_identity,
        resolved_symbol.mounted_from.as_ref(),
        resolved_symbol.id,
    );
    let Some(callee) = decl_index.routine_id_for_symbol(&owning_identity, owning_symbol_id) else {
        if let Some(called) = lower_local_routine_call(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            resolved_symbol.id,
            display_name,
            args,
        )? {
            return Ok(called);
        }
        // A foreign routine has no FOL declaration to find. Statement position
        // reaches here for the calls whose result is nothing -- a destroy, for
        // instance -- which is exactly the shape a handle domain needs.
        if let Some(binding) = typed_package
            .program
            .resolved()
            .foreign_routine(resolved_symbol.id)
            .cloned()
        {
            return lower_foreign_call(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                syntax_id,
                kind,
                display_name,
                args,
                &binding,
            )
            .map(|_| None);
        }
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("call target '{display_name}' does not map to a lowered routine definition"),
        ));
    };
    let result_type = resolve_reference_type_id(typed_package, checked_type_map, syntax_id, kind);
    let param_types = decl_index
        .routine_param_types(&owning_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("call target '{display_name}' does not retain lowered parameter types"),
            )
        })?
        .to_vec();
    let param_names = decl_index
        .routine_param_names(&owning_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("call target '{display_name}' does not retain lowered parameter names"),
            )
        })?;
    let param_defaults = decl_index
        .routine_param_defaults(&owning_identity, callee)
        .cloned()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("call target '{display_name}' does not retain lowered default arguments"),
            )
        })?;
    let ordered_args = bind_lowered_call_arguments(
        args,
        param_names,
        param_defaults.defaults.as_slice(),
        param_defaults.variadic_index,
        display_name,
    )?;
    let lowered_args = ordered_args
        .iter()
        .enumerate()
        .map(|(index, arg)| {
            let expected = call_parameter_type(
                typed_package,
                type_table,
                checked_type_map,
                syntax_id,
                index,
                param_types.get(index).copied(),
            );
            match arg {
                BoundLoweredCallArg::Explicit(arg) => lower_expression_expected(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    expected,
                    arg,
                ),
                BoundLoweredCallArg::Default(param_index) => lower_default_call_argument(
                    type_table,
                    checked_type_map,
                    decl_index,
                    cursor,
                    &owning_identity,
                    callee,
                    *param_index,
                    expected,
                ),
                BoundLoweredCallArg::VariadicUnpack(arg) => lower_expression_expected(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    expected,
                    arg,
                ),
                BoundLoweredCallArg::VariadicPack(args) => {
                    let packed = AstNode::ContainerLiteral {
                        container_type: ContainerType::Sequence,
                        elements: args.iter().map(|arg| (*arg).clone()).collect(),
                    };
                    let pack_expected =
                        variadic_pack_expected(type_table, expected, !args.is_empty());
                    lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        pack_expected,
                        &packed,
                    )
                }
            }
            .map(|value| value.local_id)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let call_error_type =
        lowered_symbol_error_type(typed_package, checked_type_map, resolved_symbol.id);
    let result_type = super::helpers::call_result_type(
        typed_package,
        checked_type_map,
        result_type,
        call_error_type,
    );
    match result_type {
        Some(result_type) => {
            let result_local = cursor.allocate_local(result_type, None);
            cursor.push_instr(
                Some(result_local),
                LoweredInstrKind::Call {
                    callee,
                    args: lowered_args,
                    error_type: call_error_type,
                },
            )?;
            Ok(Some(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: call_error_type,
            }))
        }
        None => {
            cursor.push_instr(
                None,
                LoweredInstrKind::Call {
                    callee,
                    args: lowered_args,
                    error_type: call_error_type,
                },
            )?;
            Ok(None)
        }
    }
}

pub(crate) fn resolve_reference_type_id(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    kind: ReferenceKind,
) -> Option<LoweredTypeId> {
    let syntax_id = syntax_id?;
    let reference = typed_package
        .program
        .resolved()
        .reference_at(syntax_id, kind)?;
    let checked_type = reference_type_id(typed_package, reference.id)?;
    checked_type_map.get(&checked_type).copied()
}

pub(crate) fn reference_type_id(
    typed_package: &fol_typecheck::TypedPackage,
    reference_id: fol_resolver::ReferenceId,
) -> Option<fol_typecheck::CheckedTypeId> {
    typed_package
        .program
        .typed_reference(reference_id)?
        .resolved_type
}

/// Lower a call into an imported C provider.
///
/// Separate from `lower_function_call`'s main path because a foreign routine
/// has no `LoweredRoutineId` and none of the FOL call machinery it would need
/// one for: no defaults, no generics, no variadic pack, no receiver. What it
/// does have is exact parameter types, taken from the checked manifest, which
/// is what shapes a literal argument correctly.
#[allow(clippy::too_many_arguments)]
fn lower_foreign_call(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    kind: ReferenceKind,
    display_name: &str,
    args: &[AstNode],
    binding: &fol_resolver::ForeignRoutineBinding,
) -> Result<Option<LoweredValue>, LoweringError> {
    let signature = foreign_signature(typed_package, binding).ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("imported routine '{display_name}' has no checked signature"),
        )
    })?;
    if args.len() != signature.params.len() {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "imported routine '{display_name}' takes {} argument(s), got {}",
                signature.params.len(),
                args.len()
            ),
        ));
    }

    let mut lowered_args = Vec::with_capacity(args.len());
    for (arg, param) in args.iter().zip(signature.params.iter()) {
        let expected = checked_type_map.get(param).copied();
        let value = lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expected,
            arg,
        )?;
        lowered_args.push(value.local_id);
    }

    // Which argument the provider will call back into. Read off the checked
    // signature rather than the manifest, because that is the same source the
    // arguments were checked against, so the two cannot point at different
    // positions.
    let callback_args: Vec<usize> = signature
        .params
        .iter()
        .enumerate()
        .filter(|(_, param)| {
            matches!(
                typed_package.program.type_table().get(**param),
                Some(fol_typecheck::CheckedType::Routine(_))
            )
        })
        .map(|(position, _)| position)
        .collect();

    // Which arguments carry a paired buffer, read off the same signature for
    // the same reason. A borrowed vector reaches an imported signature only
    // through `AbiType::BorrowedSlice`, so the shape is the pairing.
    let buffer_args: Vec<usize> = signature
        .params
        .iter()
        .enumerate()
        .filter(|(position, param)| {
            if binding.raw_bytes_args.contains(position)
                || binding
                    .string_list_args
                    .iter()
                    .any(|(pos, _)| pos == position)
            {
                return false;
            }
            let Some(fol_typecheck::CheckedType::Borrowed { inner, .. }) =
                typed_package.program.type_table().get(**param)
            else {
                return false;
            };
            matches!(
                typed_package.program.type_table().get(*inner),
                Some(fol_typecheck::CheckedType::Vector { .. })
            )
        })
        .map(|(position, _)| position)
        .collect();

    // Which arguments are borrowed text. Read off the checked signature, like
    // the callback and buffer positions, so the three cannot disagree about
    // which parameter is which.
    let string_args: Vec<usize> = signature
        .params
        .iter()
        .enumerate()
        .filter(|(_, param)| {
            let Some(fol_typecheck::CheckedType::Borrowed { inner, .. }) =
                typed_package.program.type_table().get(**param)
            else {
                return false;
            };
            matches!(
                typed_package.program.type_table().get(*inner),
                Some(fol_typecheck::CheckedType::Builtin(
                    fol_typecheck::BuiltinType::Str
                ))
            )
        })
        .map(|(index, _)| index)
        .collect();

    let error_type = signature
        .error_type
        .and_then(|error_type| checked_type_map.get(&error_type).copied());
    let callbacks = Box::new(crate::ForeignCallbacks {
        callback_args,
        callback_context: binding.callback_has_context,
        callback_context_last: binding.callback_context_last,
        callback_keeper_record: binding.callback_keeper_record.clone(),
        callback_kept_by: binding.callback_kept_by,
        callback_kept_by_return: binding.callback_kept_by_return,
        callback_table_kept: binding.callback_table_kept,
        releases_kept: binding.releases_kept,
        written_arg: binding.written_arg,
        callback_keeper_context: binding.callback_keeper_context,
        callback_context_setter: binding.callback_context_setter.clone(),
        raw_bytes_args: binding.raw_bytes_args.clone(),
        string_list_args: binding.string_list_args.clone(),
    });
    // A `void` provider -- a destroy, most importantly -- produces no value.
    // The call still has to be emitted; only the result local is absent.
    if signature.return_type.is_none() {
        cursor.push_instr(
            None,
            LoweredInstrKind::ForeignCall(Box::new(crate::LoweredForeignCall {
                alias: binding.alias.clone(),
                adapter: binding.fol_name.clone(),
                symbol: binding.symbol.clone(),
                args: lowered_args,
                error_type,
                callbacks,
                buffer_args: buffer_args.clone(),
                string_args: string_args.clone(),
            })),
        )?;
        return Ok(None);
    }

    let Some(result_type) =
        resolve_reference_type_id(typed_package, checked_type_map, syntax_id, kind)
    else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            format!("imported routine '{display_name}' call has no lowered result type"),
        ));
    };
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::ForeignCall(Box::new(crate::LoweredForeignCall {
            alias: binding.alias.clone(),
            adapter: binding.fol_name.clone(),
            symbol: binding.symbol.clone(),
            args: lowered_args,
            error_type,
            callbacks,
            buffer_args,
            string_args,
        })),
    )?;
    Ok(Some(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: error_type,
    }))
}

fn foreign_signature(
    typed_package: &fol_typecheck::TypedPackage,
    binding: &fol_resolver::ForeignRoutineBinding,
) -> Option<fol_typecheck::types::RoutineType> {
    let scope = typed_package
        .program
        .resolved()
        .c_import_scope(&binding.alias)?;
    let symbol = typed_package
        .program
        .resolved()
        .symbols_in_scope(scope)
        .into_iter()
        .find(|symbol| symbol.name == binding.fol_name)?;
    let declared = typed_package
        .program
        .typed_symbol(symbol.id)?
        .declared_type?;
    match typed_package.program.type_table().get(declared) {
        Some(fol_typecheck::CheckedType::Routine(signature)) => Some(signature.clone()),
        _ => None,
    }
}

fn lowered_symbol_error_type(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    symbol_id: SymbolId,
) -> Option<LoweredTypeId> {
    let declared_type = typed_package
        .program
        .typed_symbol(symbol_id)?
        .declared_type?;
    let fol_typecheck::CheckedType::Routine(signature) =
        typed_package.program.type_table().get(declared_type)?
    else {
        return None;
    };
    signature
        .error_type
        .and_then(|error_type| checked_type_map.get(&error_type).copied())
}

pub(crate) fn resolve_capture_outer_local(
    typed_package: &fol_typecheck::TypedPackage,
    cursor: &RoutineCursor<'_>,
    enclosing_scope: ScopeId,
    capture: &fol_parser::ast::RoutineCapture,
) -> Option<crate::LoweredLocalId> {
    let resolved = typed_package.program.resolved();
    if let Some(outer_symbol) = capture
        .syntax_id
        .and_then(|syntax_id| resolved.reference_at(syntax_id, ReferenceKind::Identifier))
        .and_then(|reference| reference.resolved)
    {
        if let Some(&local_id) = cursor.routine.local_symbols.get(&outer_symbol) {
            return Some(local_id);
        }
    }
    let canonical_name = fol_types::canonical_identifier_key(&capture.name);
    let mut current_scope = Some(enclosing_scope);
    while let Some(scope_id) = current_scope {
        for symbol in resolved.symbols_named_in_scope(scope_id, &canonical_name) {
            if matches!(
                symbol.kind,
                SymbolKind::ValueBinding
                    | SymbolKind::Parameter
                    | SymbolKind::Capture
                    | SymbolKind::DestructureBinding
                    | SymbolKind::LabelBinding
                    | SymbolKind::LoopBinder
            ) {
                if let Some(&local_id) = cursor.routine.local_symbols.get(&symbol.id) {
                    return Some(local_id);
                }
            }
        }
        current_scope = resolved.scope(scope_id).and_then(|scope| scope.parent);
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_constraint_default_callee(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &RoutineCursor<'_>,
    method: &str,
    receiver_type: LoweredTypeId,
    call_syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
) -> Option<crate::LoweredRoutineId> {
    let syntax_id = call_syntax_id?;
    let target_symbol_id = typed_package.program.method_call_target(syntax_id)?;
    let resolved = typed_package.program.resolved();

    let mut unwrapped = receiver_type;
    let param_name = loop {
        match type_table.get(unwrapped) {
            Some(crate::LoweredType::GenericParameter { name }) => break Some(name.as_str()),
            Some(crate::LoweredType::Borrowed { inner, .. })
            | Some(crate::LoweredType::Owned { inner })
            | Some(crate::LoweredType::Pointer { target: inner, .. }) => unwrapped = *inner,
            _ => break None,
        }
    };

    let mut standard_symbols = std::collections::BTreeSet::new();
    if let Some(routine_symbol) = cursor.routine.symbol_id {
        if let Some(typed_routine) = typed_package.program.typed_symbol(routine_symbol) {
            for (param_symbol, constraints) in &typed_routine.generic_constraints {
                if param_name.is_none()
                    || resolved
                        .symbol(*param_symbol)
                        .is_some_and(|symbol| Some(symbol.name.as_str()) == param_name)
                {
                    for constraint in constraints {
                        standard_symbols.insert(constraint.standard);
                    }
                }
            }
        }
    }
    if standard_symbols.is_empty() {
        for typed_symbol in typed_package.program.all_typed_symbols() {
            for (param_symbol, constraints) in &typed_symbol.generic_constraints {
                if param_name.is_none()
                    || resolved
                        .symbol(*param_symbol)
                        .is_some_and(|symbol| Some(symbol.name.as_str()) == param_name)
                {
                    for constraint in constraints {
                        standard_symbols.insert(constraint.standard);
                    }
                }
            }
        }
    }

    for standard_symbol_id in standard_symbols {
        let Some(standard) = typed_package.program.typed_standard(standard_symbol_id) else {
            continue;
        };
        let std_package = resolved
            .symbol(standard_symbol_id)
            .and_then(|symbol| symbol.mounted_from.as_ref().map(|m| &m.package_identity))
            .unwrap_or(current_identity);
        for requirement in &standard.required_routines {
            if requirement.has_default_body
                && requirement.symbol_id == target_symbol_id
                && requirement.name == method
            {
                if let Some(routine_id) =
                    decl_index.routine_id_for_symbol(std_package, requirement.symbol_id)
                {
                    return Some(routine_id);
                }
            }
        }
    }
    None
}

/// Lowers the arguments of a call that a constraint allows, for the parameters
/// that the standard declares.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_constraint_arguments(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    call_syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    method: &str,
    args: &[AstNode],
) -> Result<Vec<crate::LoweredLocalId>, LoweringError> {
    let signature = call_syntax_id
        .and_then(|syntax_id| typed_package.program.call_signature(syntax_id))
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("constraint call '{method}' does not retain its signature"),
            )
        })?;
    let bound = bind_lowered_call_arguments(args, &signature.param_names, &[], None, method)?;
    let mut lowered = Vec::with_capacity(bound.len());
    for (arg, param) in bound.iter().zip(&signature.params) {
        let BoundLoweredCallArg::Explicit(arg) = arg else {
            continue;
        };
        let value = lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            checked_type_map.get(param).copied(),
            arg,
        )?;
        lowered.push(value.local_id);
    }
    Ok(lowered)
}

pub(crate) fn resolve_method_target(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    method: &str,
    receiver_type: LoweredTypeId,
    call_syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
) -> Result<(PackageIdentity, crate::LoweredRoutineId), LoweringError> {
    // Fast path: typecheck already resolved the method symbol for this call
    // site (including generic receiver unification). Prefer that when present.
    if let Some(syntax_id) = call_syntax_id {
        if let Some(symbol_id) = typed_package.program.method_call_target(syntax_id) {
            let symbol = typed_package
                .program
                .resolved()
                .symbol(symbol_id)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("method '{method}' resolved to an unknown symbol"),
                    )
                })?;
            let (owning_identity, owning_symbol_id) =
                canonical_symbol_key(current_identity, symbol.mounted_from.as_ref(), symbol_id);
            if let Some(routine_id) =
                decl_index.routine_id_for_symbol(&owning_identity, owning_symbol_id)
            {
                return Ok((owning_identity, routine_id));
            }
        }
    }

    let mut matches = Vec::new();

    for (symbol_id, symbol) in typed_package.program.resolved().symbols.iter_with_ids() {
        if symbol.kind != SymbolKind::Routine || symbol.name != method {
            continue;
        }
        let Some(typed_symbol) = typed_package.program.typed_symbol(symbol_id) else {
            continue;
        };
        let Some(receiver_checked_type) = typed_symbol.receiver_type else {
            continue;
        };
        let Some(lowered_receiver_type) = checked_type_map.get(&receiver_checked_type).copied()
        else {
            continue;
        };
        if lowered_receiver_type != receiver_type {
            continue;
        }

        let (owning_identity, owning_symbol_id) =
            canonical_symbol_key(current_identity, symbol.mounted_from.as_ref(), symbol_id);
        let Some(routine_id) = decl_index.routine_id_for_symbol(&owning_identity, owning_symbol_id)
        else {
            continue;
        };
        matches.push((owning_identity, routine_id));
    }

    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("method '{method}' is not available for the lowered receiver type"),
        )),
        _ => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("method '{method}' is ambiguous for the lowered receiver type"),
        )),
    }
}

/// Non-erroring lookup of a uniquely-resolved receiver method by name. Returns
/// `Some(target)` only when exactly one routine named `method` declares a
/// receiver whose lowered type matches `object_type` — either directly, or as a
/// `[bor]`/`[mut, bor]` loan of it (the receiver auto-borrows the object, as in
/// typecheck's method-candidate resolution). A missing or ambiguous match
/// yields `None`. Used to detect an optional user-defined override (e.g. a
/// custom `clone` for `[cln]`, V3_MEM §4.1) without hijacking the structural
/// path when no override exists.
pub(crate) fn try_resolve_receiver_method(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    type_table: &crate::LoweredTypeTable,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    method: &str,
    object_type: LoweredTypeId,
) -> Option<(PackageIdentity, crate::LoweredRoutineId)> {
    let mut matches = Vec::new();
    for (symbol_id, symbol) in typed_package.program.resolved().symbols.iter_with_ids() {
        if symbol.kind != SymbolKind::Routine || symbol.name != method {
            continue;
        }
        let Some(typed_symbol) = typed_package.program.typed_symbol(symbol_id) else {
            continue;
        };
        let Some(receiver_checked_type) = typed_symbol.receiver_type else {
            continue;
        };
        let Some(lowered_receiver_type) = checked_type_map.get(&receiver_checked_type).copied()
        else {
            continue;
        };
        let matches_object = lowered_receiver_type == object_type
            || matches!(
                type_table.get(lowered_receiver_type),
                Some(crate::LoweredType::Borrowed { inner, .. }) if *inner == object_type
            );
        if !matches_object {
            continue;
        }
        let (owning_identity, owning_symbol_id) =
            canonical_symbol_key(current_identity, symbol.mounted_from.as_ref(), symbol_id);
        let Some(routine_id) = decl_index.routine_id_for_symbol(&owning_identity, owning_symbol_id)
        else {
            continue;
        };
        matches.push((owning_identity, routine_id));
    }
    if matches.len() == 1 {
        Some(matches.remove(0))
    } else {
        None
    }
}

/// A relation query: the relation, its relation arguments, and its bound
/// column values, answered by the backend through the relation table.
#[allow(clippy::too_many_arguments)]
fn lower_query(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    resolved_symbol: &fol_resolver::ResolvedSymbol,
    query: &fol_typecheck::TypedLogicQuery,
    args: &[AstNode],
) -> Result<LoweredValue, LoweringError> {
    let lowered = |checked: fol_typecheck::CheckedTypeId| {
        checked_type_map.get(&checked).copied().ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("query '{}' lost a lowered type", resolved_symbol.name),
            )
        })
    };
    let program = &typed_package.program;
    let (relation, param_types) = match query.target {
        fol_typecheck::LogicTarget::Rules(symbol) => {
            let (package, relation) = match program.imported_relation(symbol) {
                Some(imported) => (imported.package.clone(), imported.relation),
                None => (
                    current_identity.clone(),
                    program
                        .logic()
                        .and_then(|logic| logic.relation_of(symbol))
                        .ok_or_else(|| {
                            LoweringError::with_kind(
                                LoweringErrorKind::InvalidInput,
                                format!("'{}' has no relation in the table", resolved_symbol.name),
                            )
                        })?,
                ),
            };
            let types = program
                .log_signature(symbol)
                .map(|signature| {
                    signature
                        .params
                        .iter()
                        .map(|param| param.type_id())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            (
                crate::LoweredQueryRelation::Rules { package, relation },
                types,
            )
        }
        fol_typecheck::LogicTarget::Value(symbol) => {
            let declared = program
                .typed_symbol(symbol)
                .and_then(|symbol| symbol.declared_type)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("relation '{}' lost its type", resolved_symbol.name),
                    )
                })?;
            let columns = match program.type_table().get(declared) {
                Some(fol_typecheck::CheckedType::Relation { columns }) => columns.clone(),
                _ => Vec::new(),
            };
            let value = cursor.lower_identifier_reference(
                current_identity,
                decl_index,
                type_table,
                resolved_symbol,
                lowered(declared)?,
            )?;
            (crate::LoweredQueryRelation::Value(value.local_id), columns)
        }
    };
    let mut rel_args = Vec::new();
    let mut bound = Vec::new();
    for ((role, arg), checked) in query.args.iter().zip(args).zip(param_types) {
        if matches!(role, fol_typecheck::QueryArg::Free) {
            continue;
        }
        let value = lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            Some(lowered(checked)?),
            arg,
        )?;
        match role {
            fol_typecheck::QueryArg::Relation => rel_args.push(value.local_id),
            _ => bound.push(value.local_id),
        }
    }
    let result_type = lowered(query.result_type)?;
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::Query(Box::new(crate::LoweredQuery {
            relation,
            rel_args,
            args: bound,
            free_mask: query.free_mask(),
        })),
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: None,
    })
}

pub(crate) fn resolve_reference_symbol<'a>(
    typed_package: &'a fol_typecheck::TypedPackage,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    kind: ReferenceKind,
    display_name: &str,
) -> Result<&'a fol_resolver::ResolvedSymbol, LoweringError> {
    let syntax_id = syntax_id.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("reference '{display_name}' does not retain a syntax id"),
        )
    })?;
    let Some(reference) = typed_package
        .program
        .resolved()
        .reference_at(syntax_id, kind)
    else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("reference '{display_name}' is missing from resolver output"),
        ));
    };
    let Some(symbol_id) = reference.resolved else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("reference '{display_name}' does not resolve to a lowered symbol"),
        ));
    };
    typed_package
        .program
        .resolved()
        .symbol(symbol_id)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("reference '{display_name}' lost its resolved symbol"),
            )
        })
}

fn is_side_effect_free_index_expr(node: &AstNode) -> bool {
    use fol_parser::ast::{BinaryOperator, UnaryOperator};
    match node {
        AstNode::Literal(_) | AstNode::Identifier { .. } => true,
        AstNode::Commented { node, .. } => is_side_effect_free_index_expr(node),
        AstNode::FieldAccess { object, .. } => is_side_effect_free_index_expr(object),
        AstNode::UnaryOp { op, operand } => {
            matches!(op, UnaryOperator::Neg | UnaryOperator::Not)
                && is_side_effect_free_index_expr(operand)
        }
        AstNode::BinaryOp { op, left, right } => {
            matches!(
                op,
                BinaryOperator::Add
                    | BinaryOperator::Sub
                    | BinaryOperator::Mul
                    | BinaryOperator::Div
                    | BinaryOperator::Mod
                    | BinaryOperator::Eq
                    | BinaryOperator::Ne
                    | BinaryOperator::Lt
                    | BinaryOperator::Le
                    | BinaryOperator::Gt
                    | BinaryOperator::Ge
                    | BinaryOperator::And
                    | BinaryOperator::Or
            ) && is_side_effect_free_index_expr(left)
                && is_side_effect_free_index_expr(right)
        }
        _ => false,
    }
}
