use crate::{
    CheckedType, CheckedTypeId, DeclaredTypeKind, RecoverableCallEffect, RoutineType,
    TypecheckError, TypecheckErrorKind, TypedProgram,
};
use fol_intrinsics::{
    boolean_operand_contract, comparison_operand_contract, query_operand_contract,
    select_intrinsic, wrong_arity_message, wrong_type_family_message, BooleanOperandContract,
    ComparisonOperandContract, IntrinsicSelectionErrorKind, IntrinsicSurface, QueryOperandContract,
};
use fol_parser::ast::{AstNode, QualifiedPath, SyntaxNodeId, SyntaxOrigin};
use fol_resolver::{ReferenceId, ReferenceKind, ResolvedProgram, SymbolId, SymbolKind};
use std::collections::{BTreeMap, BTreeSet};

use super::helpers::{
    apparent_type_id, describe_type, ensure_assignable, internal_error, is_error_shell_type,
    merge_recoverable_effects, node_origin, nominal_aggregate, observe_context, origin_for,
    plain_value_expr, reject_recoverable_error_shell_conversion, strip_comments,
    unsupported_node_surface, with_node_origin,
};
use super::type_node;
use super::type_node_with_expectation;
use super::{TypeContext, TypedExpr};

pub(crate) fn type_function_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    name: &str,
    type_args: &[fol_parser::ast::FolType],
    args: &[AstNode],
    syntax_id: Option<SyntaxNodeId>,
) -> Result<TypedExpr, TypecheckError> {
    let syntax_id = syntax_id.ok_or_else(|| {
        TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!("function call '{name}' does not retain a syntax id"),
        )
    })?;
    let reference_id =
        find_reference_by_syntax(resolved, syntax_id, ReferenceKind::FunctionCall, name)?;
    let signature = routine_signature_for_reference(
        typed,
        resolved,
        reference_id,
        origin_for(resolved, syntax_id),
    )?;
    let signature = if type_args.is_empty() {
        signature
    } else {
        instantiate_signature_with_explicit_type_args(
            typed,
            resolved,
            context,
            &signature,
            name,
            type_args,
            origin_for(resolved, syntax_id),
        )?
    };
    let (signature, arg_effect) = check_call_arguments(
        typed,
        resolved,
        context,
        &signature,
        args,
        name,
        origin_for(resolved, syntax_id),
        true,
        true,
        context.processor_task_call == Some(syntax_id),
    )?;
    let call_effect = merge_recoverable_effects(
        typed,
        origin_for(resolved, syntax_id),
        "function call",
        [
            arg_effect,
            signature
                .error_type
                .map(|error_type| RecoverableCallEffect { error_type }),
        ],
    )?;
    // Keep the post-inference signature at the call site. Processor-boundary
    // validation runs after ordinary call typing and must inspect the concrete
    // parameter types, including parameters supplied by omitted defaults.
    typed.record_call_signature(syntax_id, signature.clone());
    let return_type = signature.return_type;
    if let Some(return_type) = return_type {
        let typed_reference = typed
            .typed_reference_mut(reference_id)
            .ok_or_else(|| internal_error("typed call reference disappeared", None))?;
        typed_reference.resolved_type = Some(return_type);
        typed_reference.recoverable_effect = call_effect;
        typed.record_node_type(syntax_id, context.source_unit_id, return_type)?;
        if let Some(effect) = call_effect {
            typed.record_node_recoverable_effect(syntax_id, context.source_unit_id, effect)?;
            typed.record_reference_recoverable_effect(reference_id, effect)?;
        }
    } else if let Some(effect) = call_effect {
        typed.record_node_recoverable_effect(syntax_id, context.source_unit_id, effect)?;
        typed.record_reference_recoverable_effect(reference_id, effect)?;
    }
    Ok(TypedExpr::maybe_value(return_type).with_optional_effect(call_effect))
}

pub(crate) fn type_dot_intrinsic_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    name: &str,
    args: &[AstNode],
    syntax_id: Option<SyntaxNodeId>,
    expected_type: Option<crate::CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    let Some(syntax_id) = syntax_id else {
        return Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!("dot intrinsic '.{name}(...)' does not retain a syntax id"),
        ));
    };
    let origin = origin_for(resolved, syntax_id);
    let entry = select_intrinsic(IntrinsicSurface::DotRootCall, name).map_err(|error| {
        let message = match error.kind {
            IntrinsicSelectionErrorKind::UnknownName => {
                let known = fol_intrinsics::intrinsic_registry()
                    .iter()
                    .filter(|entry| entry.surface == error.surface)
                    .map(|entry| entry.name.to_string());
                let near = fol_resolver::closest_name(name, known)
                    .map(|near| format!("; did you mean '.{near}(...)'?"))
                    .unwrap_or_default();
                fol_intrinsics::unknown_intrinsic_message(error.surface, name) + &near
            }
            IntrinsicSelectionErrorKind::WrongSurface => {
                format!("'.{name}(...)' is reserved for a different intrinsic surface")
            }
        };
        match origin.clone() {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
        }
    })?;

    let typed_expr = match comparison_operand_contract(entry) {
        Some(ComparisonOperandContract::EqualityScalar) => {
            type_comparison_intrinsic(typed, resolved, context, entry, args, syntax_id)?
        }
        Some(ComparisonOperandContract::OrderedScalar) => {
            type_comparison_intrinsic(typed, resolved, context, entry, args, syntax_id)?
        }
        None => match boolean_operand_contract(entry) {
            Some(BooleanOperandContract::BoolScalar) => {
                type_boolean_intrinsic(typed, resolved, context, entry, args, syntax_id)?
            }
            None => match query_operand_contract(entry) {
                Some(QueryOperandContract::LengthQueryable) => {
                    type_query_intrinsic(typed, resolved, context, entry, args, syntax_id)?
                }
                Some(QueryOperandContract::AnyValue) => {
                    type_introspection_intrinsic(typed, resolved, context, entry, args, syntax_id)?
                }
                None if entry.name == "echo" => type_echo_intrinsic(
                    typed,
                    resolved,
                    context,
                    entry,
                    args,
                    syntax_id,
                    expected_type,
                )?,
                None if terminal_intrinsic_signature(typed, entry.name).is_some()
                    || CONTAINER_TYPED_INTRINSICS.contains(&entry.name)
                    || WIDTH_CONVERSION_INTRINSICS.contains(&entry.name) =>
                {
                    type_terminal_intrinsic(
                        typed,
                        resolved,
                        context,
                        entry,
                        args,
                        syntax_id,
                        expected_type,
                    )?
                }
                None => {
                    let message = fol_intrinsics::unsupported_intrinsic_message(entry);
                    return Err(match origin {
                        Some(origin) => TypecheckError::with_origin(
                            TypecheckErrorKind::Unsupported,
                            message,
                            origin,
                        ),
                        None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
                    });
                }
            },
        },
    };

    typed.record_node_intrinsic(syntax_id, context.source_unit_id, entry.id)?;
    Ok(typed_expr)
}

fn type_comparison_intrinsic(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    entry: &fol_intrinsics::IntrinsicEntry,
    args: &[AstNode],
    syntax_id: SyntaxNodeId,
) -> Result<TypedExpr, TypecheckError> {
    let origin = origin_for(resolved, syntax_id);
    if args.len() != 2 {
        return Err(match origin {
            Some(origin) => TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
                origin,
            ),
            None => TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
            ),
        });
    }

    let left_raw = type_node(typed, resolved, context, &args[0])?;
    let left_expr = plain_value_expr(
        typed,
        context,
        left_raw,
        node_origin(resolved, &args[0]),
        "plain use of an errorful expression",
    )?;
    let right_raw = type_node(typed, resolved, context, &args[1])?;
    let right_expr = plain_value_expr(
        typed,
        context,
        right_raw,
        node_origin(resolved, &args[1]),
        "plain use of an errorful expression",
    )?;

    let left_type = left_expr.required_value("left intrinsic operand does not have a type")?;
    let right_type = right_expr.required_value("right intrinsic operand does not have a type")?;
    let left_apparent = apparent_type_id(typed, left_type)?;
    let right_apparent = apparent_type_id(typed, right_type)?;
    let merged_effect = merge_recoverable_effects(
        typed,
        node_origin(resolved, &args[0]).or_else(|| node_origin(resolved, &args[1])),
        "intrinsic comparison",
        [left_expr.recoverable_effect, right_expr.recoverable_effect],
    )?;

    // `.eq(x, Side.A)` must narrow an entry-variant read to the value it carries
    // exactly as `x == Side.A` does — the intrinsic and the operator are the
    // same comparison, and only the operator was taught this.
    let (left_apparent, right_apparent) = super::operators::narrow_entry_variant_reads(
        typed,
        &args[0],
        &args[1],
        left_apparent,
        right_apparent,
    );
    let valid = super::helpers::same_operand_type(
        typed,
        (left_type, left_apparent),
        (right_type, right_apparent),
    )? && match comparison_operand_contract(entry) {
        Some(ComparisonOperandContract::EqualityScalar) => {
            super::helpers::is_equality_type(typed, left_apparent)
        }
        Some(ComparisonOperandContract::OrderedScalar) => {
            super::helpers::is_ordered_type(typed, left_apparent)
        }
        None => false,
    };
    if !valid {
        let actual = format!(
            "'{}' and '{}'",
            describe_type(typed, left_type),
            describe_type(typed, right_type)
        );
        let message = wrong_type_family_message(
            entry,
            comparison_operand_contract(entry)
                .expect("comparison intrinsics should retain an operand contract")
                .expected_operands(),
            &actual,
        );
        return Err(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
        });
    }

    typed.record_node_type(
        syntax_id,
        context.source_unit_id,
        typed.builtin_types().bool_,
    )?;
    Ok(TypedExpr::value(typed.builtin_types().bool_).with_optional_effect(merged_effect))
}

fn type_boolean_intrinsic(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    entry: &fol_intrinsics::IntrinsicEntry,
    args: &[AstNode],
    syntax_id: SyntaxNodeId,
) -> Result<TypedExpr, TypecheckError> {
    use crate::CheckedType;
    let origin = origin_for(resolved, syntax_id);
    if args.len() != 1 {
        return Err(match origin {
            Some(origin) => TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
                origin,
            ),
            None => TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
            ),
        });
    }

    let operand_raw = type_node(typed, resolved, context, &args[0])?;
    let operand_expr = plain_value_expr(
        typed,
        context,
        operand_raw,
        node_origin(resolved, &args[0]),
        "plain use of an errorful intrinsic operand",
    )?;
    let operand_type = operand_expr.required_value("intrinsic operand does not have a type")?;
    let operand_apparent = apparent_type_id(typed, operand_type)?;

    if !matches!(
        typed.type_table().get(operand_apparent),
        Some(CheckedType::Builtin(crate::BuiltinType::Bool))
    ) {
        let actual = format!("'{}'", describe_type(typed, operand_type));
        let message = wrong_type_family_message(
            entry,
            BooleanOperandContract::BoolScalar.expected_operands(),
            &actual,
        );
        return Err(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
        });
    }

    typed.record_node_type(
        syntax_id,
        context.source_unit_id,
        typed.builtin_types().bool_,
    )?;
    Ok(TypedExpr::value(typed.builtin_types().bool_)
        .with_optional_effect(operand_expr.recoverable_effect))
}

/// `.type_name(x)` and `.size_of(x)`. Both read a fact about the operand's
/// type and never read the value, so no type is rejected — a generic parameter
/// least of all, since generic code is the reason these exist.
///
/// The operand is typed for its side effects (recoverable-effect merging, and
/// so the node carries a type for lowering) but its type is deliberately not
/// constrained.
fn type_introspection_intrinsic(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    entry: &fol_intrinsics::IntrinsicEntry,
    args: &[AstNode],
    syntax_id: SyntaxNodeId,
) -> Result<TypedExpr, TypecheckError> {
    let origin = origin_for(resolved, syntax_id);
    if args.len() != 1 {
        return Err(match origin {
            Some(origin) => TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
                origin,
            ),
            None => TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
            ),
        });
    }
    let operand_raw = type_node(typed, resolved, context, &args[0])?;
    let operand_expr = plain_value_expr(
        typed,
        context,
        operand_raw,
        node_origin(resolved, &args[0]),
        "plain use of an errorful intrinsic operand",
    )?;
    let _ = operand_expr.required_value("intrinsic operand does not have a type")?;
    let result = match entry.name {
        "type_name" => typed.builtin_types().str_,
        _ => typed.builtin_types().int,
    };
    typed.record_node_type(syntax_id, context.source_unit_id, result)?;
    Ok(TypedExpr::value(result).with_optional_effect(operand_expr.recoverable_effect))
}

fn type_query_intrinsic(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    entry: &fol_intrinsics::IntrinsicEntry,
    args: &[AstNode],
    syntax_id: SyntaxNodeId,
) -> Result<TypedExpr, TypecheckError> {
    use crate::CheckedType;
    let origin = origin_for(resolved, syntax_id);
    if args.len() != 1 {
        return Err(match origin {
            Some(origin) => TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
                origin,
            ),
            None => TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
            ),
        });
    }

    // Only text has a length, so a literal of one letter is a `str` here.
    let shape = matches!(strip_comments(&args[0]), AstNode::Literal(_))
        .then_some(typed.builtin_types().str_);
    let operand_raw = type_node_with_expectation(typed, resolved, context, &args[0], shape)?;
    let operand_expr = plain_value_expr(
        typed,
        context,
        operand_raw,
        node_origin(resolved, &args[0]),
        "plain use of an errorful intrinsic operand",
    )?;
    let operand_type = operand_expr.required_value("intrinsic operand does not have a type")?;
    let operand_apparent = apparent_type_id(typed, operand_type)?;

    let valid = matches!(
        typed.type_table().get(operand_apparent),
        Some(CheckedType::Builtin(crate::BuiltinType::Str))
            | Some(CheckedType::Array { .. })
            | Some(CheckedType::Vector { .. })
            | Some(CheckedType::Sequence { .. })
            | Some(CheckedType::Set { .. })
            | Some(CheckedType::Relation { .. })
            | Some(CheckedType::Map { .. })
    );
    if !valid {
        let actual = format!("'{}'", describe_type(typed, operand_type));
        let message = wrong_type_family_message(
            entry,
            QueryOperandContract::LengthQueryable.expected_operands(),
            &actual,
        );
        return Err(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
        });
    }

    if super::bindings::ownership_moves_on_transfer(typed, operand_type)
        && matches!(strip_comments(&args[0]), AstNode::FieldAccess { .. })
    {
        return Err(node_origin(resolved, &args[0]).map_or_else(
            || {
                TypecheckError::new(
                    TypecheckErrorKind::Ownership,
                    "'.len(...)' through a move-only field projection is not supported; length observation must not partially move its receiver",
                )
            },
            |origin| {
                TypecheckError::with_origin(
                    TypecheckErrorKind::Ownership,
                    "'.len(...)' through a move-only field projection is not supported; length observation must not partially move its receiver",
                    origin,
                )
            },
        ));
    }

    let core_dynamic_length_query = typed.capability_model()
        == crate::TypecheckCapabilityModel::Core
        && matches!(
            typed.type_table().get(operand_apparent),
            Some(CheckedType::Builtin(crate::BuiltinType::Str))
                | Some(CheckedType::Vector { .. })
                | Some(CheckedType::Sequence { .. })
                | Some(CheckedType::Set { .. })
                | Some(CheckedType::Relation { .. })
                | Some(CheckedType::Map { .. })
        );
    if core_dynamic_length_query {
        let message = format!(
            "'.len(...)' over heap-backed strings and containers requires 'fol_model = memo'; current artifact model is '{}'",
            typed.capability_model().as_str()
        );
        return Err(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
        });
    }

    typed.record_node_type(syntax_id, context.source_unit_id, typed.builtin_types().int)?;
    Ok(TypedExpr::value(typed.builtin_types().int)
        .with_optional_effect(operand_expr.recoverable_effect))
}

/// What a build file lacks when hosted std support is missing.
pub(crate) const DECLARE_DEP: &str =
    "declare build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" })";

/// The hosted-std tier is `fol_model = memo` *plus* the bundled std dependency, so
/// the advice depends on which half is missing. On memo the model is already right
/// and naming it as the fix sends the reader to change something correct — there is
/// no `fol_model = "std"` to change it to.
fn hosted_std_requirement(display: &str, model: crate::TypecheckCapabilityModel) -> String {
    match model {
        crate::TypecheckCapabilityModel::Memo => format!(
            "'{display}' requires hosted std support; {DECLARE_DEP} (current artifact model is 'memo', which is already the right one)"
        ),
        other => format!(
            "'{display}' requires hosted std support; set 'fol_model = memo' and {DECLARE_DEP} (current artifact model is '{}')",
            other.as_str()
        ),
    }
}

fn type_echo_intrinsic(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    entry: &fol_intrinsics::IntrinsicEntry,
    args: &[AstNode],
    syntax_id: SyntaxNodeId,
    _expected_type: Option<crate::CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    let origin = origin_for(resolved, syntax_id);
    if typed.capability_model() != crate::TypecheckCapabilityModel::Std {
        let message = hosted_std_requirement(".echo(...)", typed.capability_model());
        return Err(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
        });
    }
    if args.len() != 1 {
        return Err(match origin {
            Some(origin) => TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
                origin,
            ),
            None => TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
            ),
        });
    }

    let operand_raw = type_node(typed, resolved, context, &args[0])?;
    let operand_expr = plain_value_expr(
        typed,
        context,
        operand_raw,
        node_origin(resolved, &args[0]),
        "plain use of an errorful intrinsic operand",
    )?;
    let operand_type = operand_expr.required_value("intrinsic operand does not have a type")?;

    super::bindings::track_value_transfer(typed, resolved, context, Some(&args[0]), operand_type)?;
    typed.record_node_type(syntax_id, context.source_unit_id, operand_type)?;
    Ok(TypedExpr::value(operand_type).with_optional_effect(operand_expr.recoverable_effect))
}

/// Intrinsics whose signature mentions a container type. They are dispatched
/// and typed in `type_terminal_intrinsic`, which has the mutable borrow that
/// interning a `vec[T]` requires. Keeping the list in one place stops the guard
/// and the signature match from drifting apart.
/// The conversions whose result width comes from the context rather than from a
/// fixed signature, so the dispatch guard cannot find them in the table.
const WIDTH_CONVERSION_INTRINSICS: &[&str] = &["widen", "narrow"];

const CONTAINER_TYPED_INTRINSICS: &[&str] = &[
    "str_chars",
    "str_from_chars",
    "random_bytes",
    "time_parts",
    "time_from_parts",
    "read_bytes",
    "write_bytes",
    "dir_entries",
    "env_vars",
    "run_capture",
    "run_status",
    "udp_recv_from",
    "dns_resolve",
    "str_from_bytes",
    "str_bytes",
    "bytes_valid_utf8",
    "utf8_prefix_len",
    "file_read",
    "file_write",
    "run_input",
    "child_spawn",
    "pipe_open",
    "child_spawn_io",
    "poll_read",
    "file_poll_read",
    "tcp_read_bytes",
    "tcp_try_read_bytes",
    "tcp_write_bytes",
    "tcp_try_write_bytes",
    "udp_recv_bytes",
    "udp_send_bytes",
    "fd_poll",
    "fd_read",
    "fd_write",
    "fd_ioctl",
    "epoll_wait",
    "signalfd_open",
    "signalfd_read",
    "unix_socketpair",
    "unix_send_fds",
    "unix_recv_fds",
    "unix_peer_cred",
    "mmap_read_bytes",
    "mmap_write_bytes",
    "mmap_blit_alpha",
    "pty_open",
    "pty_spawn",
    "tty_size",
    "tty_getattr",
    "tty_setattr",
    "file_stat",
    "fd_stat",
    "fs_statvfs",
    "file_pread",
    "file_pwrite",
    "inotify_read",
    "process_ids",
    "child_spawn_ex",
    "child_wait_info",
    "sys_uname",
    "sys_getrlimit",
    "sys_getrusage",
    "hash_bytes",
    "bytes_zero",
    "process_execve",
    "udp_try_recv_from",
    "udp_try_send_to",
    "net_interfaces",
    "next_line",
    "iobuf_read",
    "iobuf_write",
    "uring_wait",
];

/// Fixed (params, result) signature for a terminal/OS runtime hook, or None
/// when the name is not one. These are the primitive layer for interactive
/// terminal programs and are hosted-std-only like `echo`.
fn terminal_intrinsic_signature(
    typed: &TypedProgram,
    name: &str,
) -> Option<(Vec<crate::CheckedTypeId>, crate::CheckedTypeId)> {
    let builtins = typed.builtin_types();
    match name {
        "board_uart_try_read" => Some((vec![], builtins.int)),
        "board_uart_try_write" => Some((vec![builtins.int], builtins.bool_)),
        "board_stack_ok" => Some((vec![], builtins.bool_)),
        "board_user_create" | "board_user_reply" => Some((vec![builtins.int; 3], builtins.bool_)),
        "board_user_push" => Some((vec![builtins.int; 2], builtins.bool_)),
        "board_user_run" | "board_user_event" => Some((vec![builtins.int; 2], builtins.int)),
        "board_user_seal" | "board_user_remove" => Some((vec![builtins.int], builtins.bool_)),
        "board_ticks" | "board_idle" => {
            let ty = CheckedType::Builtin(crate::BuiltinType::Int(fol_types::IntWidth::U32));
            typed.type_table().find(&ty).map(|id| (vec![], id))
        }
        "write" => Some((vec![builtins.str_], builtins.str_)),
        "read_key" => Some((Vec::new(), builtins.int)),
        "raw_mode" | "raw_mode_hold" => Some((vec![builtins.bool_], builtins.bool_)),
        "sleep_ms" => Some((vec![builtins.int], builtins.int)),
        "now_ms" => Some((Vec::new(), builtins.int)),
        "term_cols" | "term_rows" => Some((Vec::new(), builtins.int)),
        "int_to_str" => Some((vec![builtins.int], builtins.str_)),
        "int_to_flt" => Some((vec![builtins.int], builtins.float)),
        "flt_to_int" | "flt_floor" | "flt_ceil" | "flt_round" => {
            Some((vec![builtins.float], builtins.int))
        }
        "chr_to_int" => Some((vec![builtins.char_], builtins.int)),
        "int_to_chr" => Some((vec![builtins.int], builtins.char_)),
        "chr_to_str" => Some((vec![builtins.char_], builtins.str_)),
        "parse_flt" => Some((vec![builtins.str_, builtins.float], builtins.float)),
        "parse_flt_strict" => Some((vec![builtins.str_], builtins.float)),
        "clock_monotonic_ns" => {
            let ty = CheckedType::Builtin(crate::BuiltinType::Int(fol_types::IntWidth::U64));
            typed.type_table().find(&ty).map(|id| (vec![], id))
        }
        "sqrt" | "flt_abs" | "flt_floor_f" | "flt_ceil_f" | "flt_trunc_f" | "sin" | "cos"
        | "tan" | "ln" | "log10" | "exp" => Some((vec![builtins.float], builtins.float)),
        "atan2" | "hypot" => Some((vec![builtins.float, builtins.float], builtins.float)),
        "is_nan" | "is_inf" => Some((vec![builtins.float], builtins.bool_)),
        "bit_and" | "bit_or" | "bit_xor" | "shl" | "shr" | "ushr" | "rotl" | "rotr" => {
            Some((vec![builtins.int, builtins.int], builtins.int))
        }
        "ult" => Some((vec![builtins.int, builtins.int], builtins.bool_)),
        "pop_count" | "clz" | "ctz" | "bit_not" => Some((vec![builtins.int], builtins.int)),
        "abs" => Some((vec![builtins.int], builtins.int)),
        "min" | "max" | "checked_add" | "checked_sub" | "wrapping_add" | "wrapping_sub"
        | "saturating_add" | "saturating_sub" => {
            Some((vec![builtins.int, builtins.int], builtins.int))
        }
        "asin" | "acos" | "atan" | "log2" => Some((vec![builtins.float], builtins.float)),
        "read_line" | "read_all" | "current_dir" => Some((Vec::new(), builtins.str_)),
        "file_exists" | "is_file" | "is_dir" => Some((vec![builtins.str_], builtins.bool_)),
        "file_mtime" | "file_size" | "make_dir" | "remove_file" => {
            Some((vec![builtins.str_], builtins.int))
        }
        "rename_file" | "copy_file" | "append_file" => {
            Some((vec![builtins.str_, builtins.str_], builtins.int))
        }
        "exit_process" => Some((vec![builtins.int], builtins.never)),
        "shell_out" => Some((vec![builtins.str_], builtins.str_)),
        "tcp_listen" | "tcp_connect" => Some((vec![builtins.str_], builtins.int)),
        "tcp_connect_timeout" => Some((vec![builtins.str_, builtins.int], builtins.int)),
        "tcp_accept" | "tcp_close" => Some((vec![builtins.int], builtins.int)),
        "tcp_read" | "tcp_local_addr" => Some((vec![builtins.int], builtins.str_)),
        "tcp_write" => Some((vec![builtins.int, builtins.str_], builtins.int)),
        "str_char_len" | "str_byte_len" => Some((vec![builtins.str_], builtins.int)),
        "str_char" => Some((vec![builtins.str_, builtins.int], builtins.char_)),
        "str_char_index" => Some((vec![builtins.str_, builtins.int], builtins.int)),
        "str_valid_utf8" => Some((vec![builtins.str_], builtins.bool_)),
        "chr_upper" | "chr_lower" => Some((vec![builtins.char_], builtins.char_)),
        "str_upper" | "str_lower" | "str_trim" => Some((vec![builtins.str_], builtins.str_)),
        "chr_is_alpha" | "chr_is_digit" | "chr_is_space" => {
            Some((vec![builtins.char_], builtins.bool_))
        }
        "random_int" => Some((vec![builtins.int, builtins.int], builtins.int)),
        "random_flt" => Some((Vec::new(), builtins.float)),
        "now_ns" | "mono_ns" => Some((Vec::new(), builtins.int)),
        "sleep_ns" => Some((vec![builtins.int], builtins.int)),
        "remove_dir_all" | "set_current_dir" => Some((vec![builtins.str_], builtins.int)),
        "file_is_link" => Some((vec![builtins.str_], builtins.bool_)),
        "read_link" => Some((vec![builtins.str_], builtins.str_)),
        "permissions" => Some((vec![builtins.str_], builtins.int)),
        "set_permissions" => Some((vec![builtins.str_, builtins.int], builtins.int)),
        "temp_dir" | "home_dir" => Some((Vec::new(), builtins.str_)),
        "set_env_var" => Some((vec![builtins.str_, builtins.str_], builtins.int)),
        "process_id" => Some((Vec::new(), builtins.int)),
        "flt_bits" => Some((vec![builtins.float], builtins.int)),
        "flt_from_bits" => Some((vec![builtins.int], builtins.float)),
        "flt_is_finite" => Some((vec![builtins.float], builtins.bool_)),
        "flt_copysign" | "flt_rem" | "flt_next_after" => {
            Some((vec![builtins.float, builtins.float], builtins.float))
        }
        "flt_mul_add" => Some((
            vec![builtins.float, builtins.float, builtins.float],
            builtins.float,
        )),
        "checked_mul" | "wrapping_mul" | "saturating_mul" | "checked_div" => {
            Some((vec![builtins.int, builtins.int], builtins.int))
        }
        "tcp_set_timeout" | "tcp_shutdown" => {
            Some((vec![builtins.int, builtins.int], builtins.int))
        }
        "tcp_set_nodelay" => Some((vec![builtins.int, builtins.bool_], builtins.int)),
        "tcp_try_read" | "tcp_peer_addr" => Some((vec![builtins.int], builtins.str_)),
        "udp_bind" => Some((vec![builtins.str_], builtins.int)),
        "udp_send_to" => Some((
            vec![builtins.int, builtins.str_, builtins.str_],
            builtins.int,
        )),
        "cpu_count" | "thread_yield" | "thread_id" => Some((Vec::new(), builtins.int)),
        "str_width" => Some((vec![builtins.str_], builtins.int)),
        "os_error" | "arg_program" => Some((Vec::new(), builtins.str_)),
        "os_error_kind" => Some((Vec::new(), builtins.int)),
        "tz_offset_sec" | "file_unlock" | "child_pid" | "child_try_wait" | "child_wait" => {
            Some((vec![builtins.int], builtins.int))
        }
        "realpath" | "temp_file" => Some((vec![builtins.str_], builtins.str_)),
        "unset_env_var" => Some((vec![builtins.str_], builtins.int)),
        "make_symlink" => Some((vec![builtins.str_, builtins.str_], builtins.int)),
        "child_kill" => Some((vec![builtins.int, builtins.int], builtins.int)),
        "file_lock" => Some((
            vec![builtins.int, builtins.bool_, builtins.bool_],
            builtins.int,
        )),
        "str_normalize" => Some((vec![builtins.str_, builtins.int], builtins.str_)),
        "str_is_normalized" => Some((vec![builtins.str_, builtins.int], builtins.bool_)),
        "chr_width" => Some((vec![builtins.char_], builtins.int)),
        "file_open" => Some((vec![builtins.str_, builtins.int], builtins.int)),
        "file_seek" => Some((vec![builtins.int, builtins.int, builtins.int], builtins.int)),
        "file_flush" | "file_sync" | "file_close" | "signal_trap" => {
            Some((vec![builtins.int], builtins.int))
        }
        "signal_pending" => Some((Vec::new(), builtins.int)),
        "flt_to_str_exact" => Some((vec![builtins.float], builtins.str_)),
        "bytes_equal_ct" => Some((vec![builtins.str_, builtins.str_], builtins.bool_)),
        "backtrace" => Some((Vec::new(), builtins.str_)),
        "atomic_new" | "atomic_load" => Some((vec![builtins.int], builtins.int)),
        "atomic_store" | "atomic_add" | "atomic_wait" | "atomic_wake" => {
            Some((vec![builtins.int, builtins.int], builtins.int))
        }
        "atomic_cas" => Some((vec![builtins.int, builtins.int, builtins.int], builtins.int)),
        "str_sub" => Some((
            vec![builtins.str_, builtins.int, builtins.int],
            builtins.str_,
        )),
        "str_byte" => Some((vec![builtins.str_, builtins.int], builtins.int)),
        "byte_to_str" => Some((vec![builtins.int], builtins.str_)),
        "read_key_ms" => Some((vec![builtins.int], builtins.int)),
        "env_var" => Some((vec![builtins.str_], builtins.str_)),
        "shell" => Some((vec![builtins.str_], builtins.int)),
        "dir_list" => Some((vec![builtins.str_], builtins.str_)),
        "read_file" => Some((vec![builtins.str_], builtins.str_)),
        "arg_count" => Some((Vec::new(), builtins.int)),
        "arg_at" => Some((vec![builtins.int], builtins.str_)),
        "write_err" => Some((vec![builtins.str_], builtins.str_)),
        "write_file" | "create_file_new" => {
            Some((vec![builtins.str_, builtins.str_], builtins.int))
        }
        "str_find" => Some((vec![builtins.str_, builtins.str_], builtins.int)),
        "str_find_from" => Some((
            vec![builtins.str_, builtins.str_, builtins.int],
            builtins.int,
        )),
        "str_replace" => Some((
            vec![builtins.str_, builtins.str_, builtins.str_],
            builtins.str_,
        )),
        "parse_int" => Some((vec![builtins.str_, builtins.int], builtins.int)),
        "float_to_str" => Some((vec![builtins.float, builtins.int], builtins.str_)),
        "temp_file_in" | "file_hard_link" => {
            let ret = if name == "temp_file_in" {
                builtins.str_
            } else {
                builtins.int
            };
            Some((vec![builtins.str_, builtins.str_], ret))
        }
        "fd_set_nonblock" => Some((vec![builtins.int, builtins.bool_], builtins.int)),
        "fd_close"
        | "fd_dup"
        | "fd_adopt"
        | "fd_raw"
        | "timerfd_read"
        | "eventfd_open"
        | "eventfd_read"
        | "unix_accept"
        | "mmap_close"
        | "mmap_len"
        | "mmap_sync"
        | "fs_umask"
        | "process_getpgid"
        | "tty_getpgrp"
        | "sys_conf"
        | "process_set_pdeathsig" => Some((vec![builtins.int], builtins.int)),
        "fd_dup2" | "eventfd_signal" | "mmap_read_u32" | "fd_chmod" | "fd_truncate"
        | "inotify_unwatch" | "process_setpgid" | "kill_pid" | "tty_setpgrp" | "sock_get_opt" => {
            Some((vec![builtins.int, builtins.int], builtins.int))
        }
        "epoll_open" | "inotify_open" | "process_ppid" | "process_setsid" | "fd_ioctl_rc" => {
            Some((Vec::new(), builtins.int))
        }
        "epoll_ctl" | "mmap_fill_u32" => Some((vec![builtins.int; 4], builtins.int)),
        "timerfd_open" => Some((vec![builtins.bool_], builtins.int)),
        "timerfd_arm" | "mmap_write_u32" | "fd_chown" | "sock_set_opt" | "sys_setrlimit"
        | "fd_ioctl_int" => Some((vec![builtins.int; 3], builtins.int)),
        "unix_connect" | "memfd_create" | "file_chmod" | "file_truncate" | "file_mkfifo" => {
            Some((vec![builtins.str_, builtins.int], builtins.int))
        }
        "unix_listen" | "shm_open" | "file_utimens" => Some((
            vec![builtins.str_, builtins.int, builtins.int],
            builtins.int,
        )),
        "shm_unlink" | "process_set_name" => Some((vec![builtins.str_], builtins.int)),
        "mmap_open" => Some((
            vec![
                builtins.int,
                builtins.int,
                builtins.int,
                builtins.int,
                builtins.bool_,
            ],
            builtins.int,
        )),
        "mmap_fill_rect_u32" => Some((vec![builtins.int; 7], builtins.int)),
        "pty_resize" => Some((vec![builtins.int; 5], builtins.int)),
        "tty_isatty" => Some((vec![builtins.int], builtins.bool_)),
        "tty_name" => Some((vec![builtins.int], builtins.str_)),
        "file_chown" => Some((
            vec![builtins.str_, builtins.int, builtins.int, builtins.bool_],
            builtins.int,
        )),
        "inotify_watch" => Some((
            vec![builtins.int, builtins.str_, builtins.int],
            builtins.int,
        )),
        "sys_hostname" => Some((Vec::new(), builtins.str_)),
        "udp_last_peer" => Some((Vec::new(), builtins.str_)),
        "atomic_free" | "child_release" | "once_begin" | "once_end" | "file_datasync"
        | "unix_accept_nb" | "netlink_open" | "tcp_accept_nb" | "iobuf_alloc" | "iobuf_free"
        | "iobuf_len" | "uring_open" | "uring_close" | "uring_submit" => {
            Some((vec![builtins.int], builtins.int))
        }
        "tcp_connect_start" => Some((vec![builtins.str_], builtins.int)),
        "create_dir_exclusive" | "unix_connect_start" => {
            Some((vec![builtins.str_, builtins.int], builtins.int))
        }
        "file_open_flags" => Some((
            vec![builtins.str_, builtins.int, builtins.int],
            builtins.int,
        )),
        "pidfd_open" => Some((vec![builtins.int, builtins.bool_], builtins.int)),
        "sock_open" => Some((
            vec![builtins.int, builtins.int, builtins.bool_],
            builtins.int,
        )),
        "sock_bind" => Some((vec![builtins.int, builtins.str_], builtins.int)),
        "sock_listen" | "uring_prep_nop" => Some((vec![builtins.int, builtins.int], builtins.int)),
        "timerfd_arm_ns" | "uring_prep_timeout" | "uring_prep_cancel" | "uring_prep_close" => {
            Some((vec![builtins.int; 3], builtins.int))
        }
        "udp_join_multicast" | "udp_leave_multicast" => Some((
            vec![builtins.int, builtins.str_, builtins.str_],
            builtins.int,
        )),
        "fd_read_buf" | "fd_write_buf" | "uring_prep_poll" => {
            Some((vec![builtins.int; 4], builtins.int))
        }
        "file_pread_buf" | "file_pwrite_buf" => Some((vec![builtins.int; 5], builtins.int)),
        "uring_prep_read" | "uring_prep_write" => Some((vec![builtins.int; 7], builtins.int)),
        "uring_prep_accept" | "uring_prep_fsync" => Some((
            vec![builtins.int, builtins.int, builtins.bool_, builtins.int],
            builtins.int,
        )),
        "uring_prep_connect" => Some((
            vec![builtins.int, builtins.int, builtins.str_, builtins.int],
            builtins.int,
        )),
        _ => None,
    }
}

/// `.widen(x)` and `.narrow(x)` take their result width from the context, so
/// they are typed here rather than through the fixed signature table: the table
/// maps a name to one signature, and these have one per target width.
///
/// The direction is checked rather than assumed. Widening is refused when it
/// would not actually widen, so the two names always mean what they say, and
/// narrowing is refused when nothing could be lost — there is no reason to pay
/// for a failure that cannot happen.
fn type_width_conversion(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    entry: &fol_intrinsics::IntrinsicEntry,
    args: &[AstNode],
    syntax_id: SyntaxNodeId,
    expected_type: Option<CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    let origin = origin_for(resolved, syntax_id);
    let fail = |message: String| match origin.clone() {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::IncompatibleType, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::IncompatibleType, message),
    };

    let [arg] = args else {
        return Err(fail(format!(
            "'.{}(...)' takes exactly one integer",
            entry.name
        )));
    };

    let apparent_expected = expected_type
        .and_then(|expected| apparent_type_id(typed, expected).ok())
        .map(|apparent| match typed.type_table().get(apparent) {
            Some(CheckedType::Optional { inner }) => {
                apparent_type_id(typed, *inner).unwrap_or(apparent)
            }
            _ => apparent,
        });
    let Some(target) =
        apparent_expected.and_then(|apparent| match typed.type_table().get(apparent) {
            Some(CheckedType::Builtin(crate::BuiltinType::Int(width))) => Some(*width),
            _ => None,
        })
    else {
        return Err(fail(format!(
            "'.{}(...)' takes its result width from the context; \
             give the binding or parameter an integer type",
            entry.name
        )));
    };

    let raw = type_node_with_expectation(typed, resolved, context, arg, None)?;
    let expr = plain_value_expr(
        typed,
        context,
        raw,
        node_origin(resolved, arg),
        "plain use of an errorful intrinsic operand",
    )?;
    let actual = expr.required_value("intrinsic operand does not have a type")?;
    let apparent = apparent_type_id(typed, actual)?;
    let Some(CheckedType::Builtin(crate::BuiltinType::Int(source))) =
        typed.type_table().get(apparent)
    else {
        return Err(fail(format!(
            "'.{}(...)' converts between integer widths, but got '{}'",
            entry.name,
            typed.type_table().render_type(apparent)
        )));
    };
    let source = *source;

    if source == target {
        return Err(fail(format!(
            "the value is already '{}', so it needs no conversion",
            target.fol_spelling()
        )));
    }

    let widens = target.contains_range_of_for(source, typed.pointer_width);
    if entry.name == "widen" && !widens {
        return Err(fail(format!(
            "'{}' does not hold every '{}', so this is not a widening; use '.narrow(...)', \
             which reports the values that do not fit",
            target.fol_spelling(),
            source.fol_spelling()
        )));
    }
    if entry.name == "narrow" && widens {
        return Err(fail(format!(
            "'{}' holds every '{}', so nothing can be lost; use '.widen(...)'",
            target.fol_spelling(),
            source.fol_spelling()
        )));
    }

    let result = typed
        .type_table_mut()
        .intern_builtin(crate::BuiltinType::Int(target));
    typed.record_node_intrinsic_params(syntax_id, context.source_unit_id, vec![apparent]);
    typed.record_node_type(syntax_id, context.source_unit_id, result)?;

    let conversion_effect = (entry.name == "narrow").then_some(RecoverableCallEffect {
        error_type: apparent,
    });
    let effect = super::helpers::merge_recoverable_effects(
        typed,
        origin,
        entry.name,
        [expr.recoverable_effect, conversion_effect],
    )?;
    Ok(TypedExpr::value(result).with_optional_effect(effect))
}

fn type_terminal_intrinsic(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    entry: &fol_intrinsics::IntrinsicEntry,
    args: &[AstNode],
    syntax_id: SyntaxNodeId,
    expected_type: Option<CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    // The width conversions take their result type from the context, which no
    // fixed signature can express.
    if matches!(entry.name, "widen" | "narrow") {
        return type_width_conversion(
            typed,
            resolved,
            context,
            entry,
            args,
            syntax_id,
            expected_type,
        );
    }
    let origin = origin_for(resolved, syntax_id);
    // `vec[chr]` has to be interned, which the shared signature table cannot do
    // from a shared borrow, so the two container-typed char intrinsics are
    // resolved here instead.
    // Container-typed intrinsics are resolved here rather than in the shared
    // signature table: interning `vec[T]` needs a mutable borrow the table does
    // not have. `CONTAINER_TYPED_INTRINSICS` keeps the dispatch guard in step.
    let (params, result) = if CONTAINER_TYPED_INTRINSICS.contains(&entry.name) {
        let int_ = typed.builtin_types().int;
        let u8_ = typed
            .type_table_mut()
            .intern_builtin(crate::BuiltinType::Int(fol_types::IntWidth::U8));
        let str_ = typed.builtin_types().str_;
        let char_ = typed.builtin_types().char_;
        let ints = typed
            .type_table_mut()
            .intern(crate::CheckedType::Vector { element_type: int_ });
        let bytes = typed
            .type_table_mut()
            .intern(crate::CheckedType::Vector { element_type: u8_ });
        let strs = typed
            .type_table_mut()
            .intern(crate::CheckedType::Vector { element_type: str_ });
        let chars = typed.type_table_mut().intern(crate::CheckedType::Vector {
            element_type: char_,
        });
        match entry.name {
            "str_chars" => (vec![str_], chars),
            "str_from_chars" => (vec![chars], str_),
            "random_bytes" => (vec![int_], bytes),
            "time_parts" => (vec![int_], ints),
            "time_from_parts" => (vec![ints], int_),
            "read_bytes" => (vec![str_], bytes),
            "write_bytes" => (vec![str_, bytes], int_),
            "dir_entries" => (vec![str_], strs),
            "env_vars" => (Vec::new(), strs),
            "run_capture" => (vec![str_, strs], strs),
            "run_status" => (vec![str_, strs], int_),
            "udp_recv_from" => (vec![int_], strs),
            "dns_resolve" => (vec![str_], strs),
            "str_from_bytes" => (vec![bytes], str_),
            "str_bytes" => (vec![str_], bytes),
            "bytes_valid_utf8" => (vec![bytes], typed.builtin_types().bool_),
            "utf8_prefix_len" => (vec![bytes], int_),
            "file_read" => (vec![int_, int_], bytes),
            "file_write" => (vec![int_, bytes], int_),
            "run_input" => (vec![str_, strs, str_], strs),
            "child_spawn" => (vec![str_, strs], int_),
            "pipe_open" => (vec![], ints),
            "child_spawn_io" => (vec![str_, strs, ints], int_),
            "poll_read" | "file_poll_read" => (vec![ints, int_], ints),
            "tcp_read_bytes" | "tcp_try_read_bytes" | "udp_recv_bytes" => (vec![int_, int_], bytes),
            "tcp_write_bytes" => (vec![int_, bytes], int_),
            "tcp_try_write_bytes" => (vec![int_, bytes, int_], int_),
            "udp_send_bytes" => (vec![int_, str_, bytes], int_),
            "fd_poll" => (vec![ints, ints, int_], ints),
            "fd_read" => (vec![int_, int_], bytes),
            "fd_write" => (vec![int_, bytes], int_),
            "fd_ioctl" => (vec![int_, int_, bytes], bytes),
            "epoll_wait" => (vec![int_, int_, int_], ints),
            "signalfd_open" => (vec![ints], int_),
            "signalfd_read" | "unix_socketpair" | "unix_peer_cred" | "tty_size" | "tty_getattr"
            | "fd_stat" | "sys_getrlimit" => (vec![int_], ints),
            "sys_getrusage" => (vec![typed.builtin_types().bool_], ints),
            "unix_send_fds" => (vec![int_, bytes, ints], int_),
            "unix_recv_fds" => (vec![int_, int_, int_], ints),
            "mmap_read_bytes" | "file_pread" => (vec![int_, int_, int_], bytes),
            "mmap_write_bytes" | "file_pwrite" => (vec![int_, int_, bytes], int_),
            "mmap_blit_alpha" => (
                vec![int_, int_, int_, int_, int_, int_, bytes, int_, int_],
                int_,
            ),
            "pty_open" => (vec![int_, int_, int_, int_], ints),
            "pty_spawn" => (vec![int_, str_, strs, str_, strs], int_),
            "tty_setattr" => (vec![int_, int_, ints], int_),
            "file_stat" => (vec![str_, typed.builtin_types().bool_], ints),
            "fs_statvfs" => (vec![str_], ints),
            "inotify_read" => (vec![int_], strs),
            "process_ids" => (Vec::new(), ints),
            "child_spawn_ex" => (vec![str_, strs, str_, strs, ints, int_], int_),
            "child_wait_info" => (vec![int_, typed.builtin_types().bool_], ints),
            "sys_uname" => (Vec::new(), strs),
            "hash_bytes" => (vec![bytes], int_),
            "bytes_zero" => {
                let mut_bor_bytes = typed.type_table_mut().intern(CheckedType::Borrowed {
                    inner: bytes,
                    lifetime: None,
                    mutable: true,
                });
                (vec![mut_bor_bytes], int_)
            }
            "process_execve" => (vec![str_, strs, strs], int_),
            "udp_try_recv_from" => (vec![int_, int_], bytes),
            "udp_try_send_to" => (vec![int_, str_, bytes], int_),
            "net_interfaces" | "next_line" => (Vec::new(), strs),
            "iobuf_read" => (vec![int_, int_, int_], bytes),
            "iobuf_write" => (vec![int_, int_, bytes], int_),
            "uring_wait" => (vec![int_, int_, int_], ints),
            other => unreachable!("container-typed intrinsic '{other}' has no signature"),
        }
    } else {
        terminal_intrinsic_signature(typed, entry.name)
            .expect("terminal intrinsic dispatch already matched the name")
    };
    use fol_intrinsics::IntrinsicCategory::{Bitwise, Device};
    let message = match entry.category {
        Device
            if fol_intrinsics::is_rv64_user_device(entry)
                && typed.target_board != Some(fol_types::TargetBoard::QemuVirtRv64) =>
        {
            Some(format!(
                ".{}(...) requires board = \"qemu-virt-rv64\"",
                entry.name
            ))
        }
        Device if typed.target_board.is_none() => Some(format!(
            ".{}(...) requires board = \"mps2-an386\" or board = \"qemu-virt-rv64\"",
            entry.name
        )),
        Device | Bitwise => None,
        _ if typed.capability_model() != crate::TypecheckCapabilityModel::Std => Some(
            hosted_std_requirement(&format!(".{}(...)", entry.name), typed.capability_model()),
        ),
        _ => None,
    };
    if let Some(message) = message {
        return Err(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
        });
    }
    if args.len() != params.len() {
        return Err(match origin {
            Some(origin) => TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
                origin,
            ),
            None => TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                wrong_arity_message(entry, args.len()),
            ),
        });
    }
    // The signature travels to lowering on the call node. A literal argument is
    // shaped by the parameter it fills, and lowering cannot look a literal's
    // type up for itself: `AstNode::Literal` carries no syntax id, so it has no
    // typed-node entry of its own.
    typed.record_node_intrinsic_params(syntax_id, context.source_unit_id, params.clone());
    let mut effect = None;
    for (arg, expected) in args.iter().zip(params.iter()) {
        // The parameter type reaches the argument, exactly as it does for an
        // ordinary call. Without it a literal is typed in isolation and then
        // rejected against the very type that would have shaped it: `"a"` came
        // out `chr` for a `str` parameter while `takes_str("a")` worked.
        let raw = type_node_with_expectation(typed, resolved, context, arg, Some(*expected))?;
        let expr = plain_value_expr(
            typed,
            context,
            raw,
            node_origin(resolved, arg),
            "plain use of an errorful intrinsic operand",
        )?;
        let actual = expr.required_value("intrinsic operand does not have a type")?;
        ensure_assignable(
            typed,
            *expected,
            apparent_type_id(typed, actual)?,
            format!("'.{}(...)'", entry.name),
            origin.clone().or_else(|| node_origin(resolved, arg)),
        )?;
        effect = super::helpers::merge_recoverable_effects(
            typed,
            origin.clone(),
            entry.name,
            [effect, expr.recoverable_effect],
        )?;
    }
    typed.record_node_type(syntax_id, context.source_unit_id, result)?;
    Ok(TypedExpr::value(result).with_optional_effect(effect))
}

pub(crate) fn type_report_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    args: &[AstNode],
    syntax_id: Option<SyntaxNodeId>,
) -> Result<TypedExpr, TypecheckError> {
    let origin = syntax_id.and_then(|syntax_id| origin_for(resolved, syntax_id));
    let Some(expected) = context.routine_error_type else {
        return Err(TypecheckError::with_origin(
            TypecheckErrorKind::InvalidInput,
            "report requires a declared routine error type",
            origin.unwrap_or(SyntaxOrigin {
                file: None,
                line: 1,
                column: 1,
                length: "report".len(),
            }),
        ));
    };

    if args.len() != 1 {
        return Err(TypecheckError::with_origin(
            TypecheckErrorKind::InvalidInput,
            format!("report expects exactly 1 value but got {}", args.len()),
            origin.unwrap_or(SyntaxOrigin {
                file: None,
                line: 1,
                column: 1,
                length: "report".len(),
            }),
        ));
    }

    let report_context = TypeContext {
        repeating_loop_scope: None,
        ..context
    };
    let report_raw =
        type_node_with_expectation(typed, resolved, report_context, &args[0], Some(expected))?;
    let actual = plain_value_expr(
        typed,
        report_context,
        report_raw,
        node_origin(resolved, &args[0]),
        "report expression",
    )?
    .required_value("report expression does not have a type")
    .map_err(|_| {
        TypecheckError::with_origin(
            TypecheckErrorKind::InvalidInput,
            "report expression does not have a type",
            origin.clone().unwrap_or(SyntaxOrigin {
                file: None,
                line: 1,
                column: 1,
                length: "report".len(),
            }),
        )
    })?;
    ensure_assignable(
        typed,
        expected,
        actual,
        "report".to_string(),
        origin.clone(),
    )?;
    // Reporting exits the routine through its error path, transferring the
    // reported value just like a return transfers its result.
    super::bindings::track_value_transfer(typed, resolved, report_context, Some(&args[0]), actual)?;
    super::helpers::reject_all_recoverable_eventuals(
        typed,
        resolved,
        context.scope_id,
        origin,
        "reporting from the routine",
    )?;
    Ok(TypedExpr::value(typed.builtin_types().never))
}

fn type_panic_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    args: &[AstNode],
) -> Result<TypedExpr, TypecheckError> {
    let mut arg_effects = Vec::new();
    for arg in args {
        let arg_raw = type_node(typed, resolved, context, arg)?;
        let expr = plain_value_expr(
            typed,
            context,
            arg_raw,
            node_origin(resolved, arg),
            "panic argument",
        )?;
        let _ = expr.value_type;
        arg_effects.push(expr.recoverable_effect);
    }
    let merged = merge_recoverable_effects(typed, None, "panic call", arg_effects)?;
    Ok(TypedExpr::value(typed.builtin_types().never).with_optional_effect(merged))
}

/// An assertion checks its arguments and produces no value.
fn type_assert_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    args: &[AstNode],
    syntax_id: Option<SyntaxNodeId>,
) -> Result<TypedExpr, TypecheckError> {
    let origin = syntax_id.and_then(|syntax_id| origin_for(resolved, syntax_id));
    if args.is_empty() || args.len() > 2 {
        let message = format!(
            "assert expects a condition and an optional message, got {} arguments",
            args.len()
        );
        return Err(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
        });
    }
    let expected = [typed.builtin_types().bool_, typed.builtin_types().str_];
    let mut effects = Vec::new();
    for (index, arg) in args.iter().enumerate() {
        let raw = type_node(typed, resolved, context, arg)?;
        let expr = plain_value_expr(
            typed,
            context,
            raw,
            node_origin(resolved, arg),
            "assert argument",
        )?;
        let actual = expr.required_value("assert argument does not have a type")?;
        ensure_assignable(
            typed,
            expected[index],
            apparent_type_id(typed, actual)?,
            "assert(...)".to_string(),
            origin.clone().or_else(|| node_origin(resolved, arg)),
        )?;
        effects.push(expr.recoverable_effect);
    }
    let merged = merge_recoverable_effects(typed, origin, "assert call", effects)?;
    Ok(TypedExpr::none().with_optional_effect(merged))
}

pub(crate) fn type_keyword_intrinsic_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    entry: &fol_intrinsics::IntrinsicEntry,
    args: &[AstNode],
    syntax_id: Option<SyntaxNodeId>,
) -> Result<TypedExpr, TypecheckError> {
    if let Some(syntax_id) = syntax_id {
        typed.record_node_intrinsic(syntax_id, context.source_unit_id, entry.id)?;
    }

    match entry.name {
        "panic" => type_panic_call(typed, resolved, context, args),
        "assert" => type_assert_call(typed, resolved, context, args, syntax_id),
        "check" => type_check_call(typed, resolved, context, entry, args, syntax_id),
        other => Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!("unsupported keyword intrinsic dispatch '{other}(...)'"),
        )),
    }
}

fn type_check_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    entry: &fol_intrinsics::IntrinsicEntry,
    args: &[AstNode],
    syntax_id: Option<SyntaxNodeId>,
) -> Result<TypedExpr, TypecheckError> {
    let origin = syntax_id.and_then(|id| origin_for(resolved, id));
    if args.len() != 1 {
        return Err(origin.clone().map_or_else(
            || {
                TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    wrong_arity_message(entry, args.len()),
                )
            },
            |origin| {
                TypecheckError::with_origin(
                    TypecheckErrorKind::InvalidInput,
                    wrong_arity_message(entry, args.len()),
                    origin,
                )
            },
        ));
    }

    let observed = type_node(typed, resolved, observe_context(context), &args[0])?;
    if observed.recoverable_effect.is_none() {
        let message = if observed
            .value_type
            .map(|type_id| is_error_shell_type(typed, type_id))
            .transpose()?
            .unwrap_or(false)
        {
            "check(...) inspects recoverable '/ ErrorType' expressions (direct calls or awaited recoverable eventuals), not err[...] shell values"
        } else {
            "check(...) requires a recoverable expression with '/ ErrorType' (a direct call or awaited recoverable eventual)"
        };
        return Err(node_origin(resolved, &args[0]).map_or_else(
            || TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
            |origin| TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin),
        ));
    }
    if observed
        .value_type
        .is_some_and(|type_id| typed.type_resolves_to_lin(type_id))
    {
        let message = "check(...) keeps only whether the call failed, so the linear resource that it gives on success would be lost; take the value, as in 'var value = call() || return ...', and release it";
        return Err(node_origin(resolved, &args[0]).map_or_else(
            || TypecheckError::new(TypecheckErrorKind::Ownership, message),
            |origin| TypecheckError::with_origin(TypecheckErrorKind::Ownership, message, origin),
        ));
    }

    if let Some(syntax_id) = syntax_id {
        typed.record_node_type(
            syntax_id,
            context.source_unit_id,
            typed.builtin_types().bool_,
        )?;
    }
    Ok(TypedExpr::value(typed.builtin_types().bool_))
}

pub(crate) fn type_qualified_function_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    path: &QualifiedPath,
    type_args: &[fol_parser::ast::FolType],
    args: &[AstNode],
    expected_type: Option<CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    let syntax_id = path.syntax_id().ok_or_else(|| {
        TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!(
                "qualified function call '{}' does not retain a syntax id",
                path.joined()
            ),
        )
    })?;
    let reference_id = find_reference_by_syntax(
        resolved,
        syntax_id,
        ReferenceKind::QualifiedFunctionCall,
        &path.joined(),
    )?;
    if let Some(symbol_id) = resolved
        .reference(reference_id)
        .and_then(|reference| reference.resolved)
    {
        if resolved
            .symbol(symbol_id)
            .is_some_and(|symbol| matches!(symbol.kind, SymbolKind::Type | SymbolKind::Alias))
        {
            let origin = origin_for(resolved, syntax_id);
            let has_generic_params = typed
                .typed_symbol(symbol_id)
                .is_some_and(|symbol| !symbol.generic_params.is_empty());
            let entry_type = if !type_args.is_empty() {
                if !has_generic_params {
                    let message = format!(
                        "explicit generic type arguments supplied to '{}', which is not a generic entry type",
                        path.joined()
                    );
                    return Err(match origin {
                        Some(origin) => TypecheckError::with_origin(
                            TypecheckErrorKind::InvalidInput,
                            message,
                            origin,
                        ),
                        None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
                    });
                }
                let lowered_args = type_args
                    .iter()
                    .map(|arg| crate::decls::lower_type(typed, resolved, context.scope_id, arg))
                    .collect::<Result<Vec<_>, _>>()?;
                crate::decls::instantiate_declared_generic_type(
                    typed,
                    resolved,
                    symbol_id,
                    &lowered_args,
                    origin.clone(),
                )?
            } else if let Some(instance) =
                super::helpers::expected_instance(typed, symbol_id, expected_type)
            {
                instance
            } else if has_generic_params {
                let owner = path.segments[..path.segments.len() - 1].join("::");
                let error = TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    format!(
                        "the type arguments of '{owner}' are not known here; name them as in '{}::[int](...)'",
                        path.joined()
                    ),
                );
                return Err(match origin {
                    Some(origin) => error.with_fallback_origin(origin),
                    None => error,
                });
            } else if let Some(named) = super::helpers::declared_type_of_name(typed, symbol_id) {
                named
            } else {
                typed
                    .typed_symbol(symbol_id)
                    .and_then(|symbol| symbol.declared_type)
                    .ok_or_else(|| {
                        TypecheckError::new(
                            TypecheckErrorKind::Internal,
                            format!(
                                "entry constructor '{}' does not retain a checked type",
                                path.joined()
                            ),
                        )
                    })?
            };
            let apparent = apparent_type_id(typed, entry_type)?;
            let variant_name = path.segments.last().map(String::as_str).unwrap_or("");
            let Some(CheckedType::Entry { variants }) = typed.type_table().get(apparent).cloned()
            else {
                let message = format!(
                    "'{}' does not refer to an entry type constructor",
                    path.joined()
                );
                return Err(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
                });
            };
            let Some(payload_opt) = variants.get(variant_name).copied() else {
                let message = super::helpers::unknown_variant_message(
                    typed,
                    entry_type,
                    variant_name,
                    &variants,
                );
                return Err(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
                });
            };
            let Some(payload_type) = payload_opt else {
                let message = format!(
                    "unit entry variant '{variant_name}' of type '{}' does not accept a payload; write '{}'",
                    describe_type(typed, entry_type),
                    path.joined()
                );
                return Err(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
                });
            };
            if args.len() != 1 {
                let message = format!(
                    "entry constructor '{}' expects 1 payload argument, got {}",
                    path.joined(),
                    args.len()
                );
                return Err(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
                });
            }
            let arg_raw =
                type_node_with_expectation(typed, resolved, context, &args[0], Some(payload_type))?;
            let arg_expr = plain_value_expr(
                typed,
                context,
                arg_raw,
                node_origin(resolved, &args[0]),
                format!("payload for entry constructor '{}'", path.joined()),
            )?;
            let arg_type = arg_expr.required_value(format!(
                "payload for entry constructor '{}' does not have a type",
                path.joined()
            ))?;
            ensure_assignable(
                typed,
                payload_type,
                arg_type,
                format!("entry constructor '{}'", path.joined()),
                node_origin(resolved, &args[0]).or(origin.clone()),
            )?;
            super::bindings::track_value_transfer(
                typed,
                resolved,
                context,
                Some(&args[0]),
                arg_type,
            )?;
            if let Some(typed_reference) = typed.typed_reference_mut(reference_id) {
                typed_reference.resolved_type = Some(entry_type);
                typed_reference.recoverable_effect = arg_expr.recoverable_effect;
            }
            typed.record_node_type(syntax_id, context.source_unit_id, entry_type)?;
            if let Some(effect) = arg_expr.recoverable_effect {
                typed.record_node_recoverable_effect(syntax_id, context.source_unit_id, effect)?;
                typed.record_reference_recoverable_effect(reference_id, effect)?;
            }
            return Ok(
                TypedExpr::value(entry_type).with_optional_effect(arg_expr.recoverable_effect)
            );
        }
    }
    let signature = routine_signature_for_reference(
        typed,
        resolved,
        reference_id,
        origin_for(resolved, syntax_id),
    )?;
    let signature = if type_args.is_empty() {
        signature
    } else {
        instantiate_signature_with_explicit_type_args(
            typed,
            resolved,
            context,
            &signature,
            &path.joined(),
            type_args,
            origin_for(resolved, syntax_id),
        )?
    };
    let (signature, arg_effect) = check_call_arguments(
        typed,
        resolved,
        context,
        &signature,
        args,
        &path.joined(),
        origin_for(resolved, syntax_id),
        true,
        true,
        context.processor_task_call == Some(syntax_id),
    )?;
    let call_effect = merge_recoverable_effects(
        typed,
        origin_for(resolved, syntax_id),
        "qualified function call",
        [
            arg_effect,
            signature
                .error_type
                .map(|error_type| RecoverableCallEffect { error_type }),
        ],
    )?;
    // Keep qualified calls on the same processor-boundary path as plain
    // calls. In particular, omitted defaults must be validated against the
    // concrete post-inference parameter types before spawn/async lowering.
    typed.record_call_signature(syntax_id, signature.clone());
    if let Some(return_type) = signature.return_type {
        let typed_reference = typed
            .typed_reference_mut(reference_id)
            .ok_or_else(|| internal_error("typed qualified call reference disappeared", None))?;
        typed_reference.resolved_type = Some(return_type);
        typed_reference.recoverable_effect = call_effect;
        typed.record_node_type(syntax_id, context.source_unit_id, return_type)?;
        if let Some(effect) = call_effect {
            typed.record_node_recoverable_effect(syntax_id, context.source_unit_id, effect)?;
            typed.record_reference_recoverable_effect(reference_id, effect)?;
        }
    }
    Ok(TypedExpr::maybe_value(signature.return_type).with_optional_effect(call_effect))
}

pub(crate) fn type_method_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    object: &AstNode,
    method: &str,
    args: &[AstNode],
) -> Result<TypedExpr, TypecheckError> {
    // `Type.Variant(..)` where the payload form `Type::Variant(..)` is meant.
    if let AstNode::Identifier { name, syntax_id } = strip_comments(object) {
        if super::references::reject_name_of_a_type(resolved, name, *syntax_id).is_err()
            && super::access::shadowed_entry_type(typed, resolved, context, object, method)
                .is_some()
        {
            return Err(with_node_origin(
                resolved,
                object,
                TypecheckErrorKind::InvalidInput,
                format!(
                    "a variant with a payload is written with '::', as in '{name}::{method}(...)'"
                ),
            ));
        }
    }
    let mutex_receiver = (method == "lock" || method == "unlock")
        .then(|| {
            // The lock receiver may be a bare mutex identifier (`state.lock()`,
            // the historical handle-lock) or the canonical borrowed form
            // (`([bor]state).lock()`, V3_MEM §8.3 guard-VALUE surface); unwrap a
            // single `[bor]` operation to reach the mutex identifier and record
            // which surface was used.
            let (identifier, borrowed) = match strip_comments(object) {
                bare @ AstNode::Identifier { .. } => (bare, false),
                AstNode::OwnershipOp {
                    options, operand, ..
                } if matches!(
                    options.as_slice(),
                    [fol_parser::ast::options::OwnershipOption::Borrow]
                ) =>
                {
                    (strip_comments(operand), true)
                }
                _ => return None,
            };
            let AstNode::Identifier {
                name,
                syntax_id: Some(syntax_id),
            } = identifier
            else {
                return None;
            };
            let mutex_symbol = resolved
                .reference_at(*syntax_id, ReferenceKind::Identifier)
                .and_then(|reference| reference.resolved)?;
            typed
                .typed_symbol(mutex_symbol)
                .is_some_and(|symbol| symbol.is_mutex)
                .then_some((name.as_str(), mutex_symbol, borrowed))
        })
        .flatten();
    if let Some((name, mutex_symbol, borrowed)) = mutex_receiver {
        if context.inside_deferred_block {
            return Err(unsupported_node_surface(
                resolved,
                node,
                format!(
                    "mutex .{method}() is not allowed inside dfr/edf; delayed mutex guard effects are not modeled"
                ),
            ));
        }
        if !typed.capability_model().supports_processor() {
            return Err(unsupported_node_surface(
                resolved,
                node,
                "mutex operations require hosted std support; declare the bundled internal standard dependency",
            ));
        }
        if !args.is_empty() {
            return Err(TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                format!("mutex .{method}() does not accept arguments"),
            ));
        }
        let _ = type_node(
            typed,
            resolved,
            TypeContext {
                allow_mutex_handle: true,
                ..context
            },
            object,
        )?;
        let origin = node_origin(resolved, node)
            .or_else(|| node_origin(resolved, object))
            .ok_or_else(|| internal_error("mutex operation lost its syntax origin", None))?;
        if method == "lock" {
            let guard = crate::ActiveMutexGuard {
                scope: context.scope_id,
                origin: origin.clone(),
                // Handle-lock by default; promoted to a bound guard value when
                // the `.lock()` result is captured by a `var[mut, bor]` binding.
                bound: false,
            };
            if let Some(active) = typed.register_mutex_guard(mutex_symbol, guard) {
                return Err(TypecheckError::with_origin(
                    TypecheckErrorKind::InvalidInput,
                    format!("mutex '{name}' is already locked"),
                    origin,
                )
                .with_related_origin(active.origin, "mutex lock acquired here"));
            }
        } else if typed
            .release_mutex_guard(mutex_symbol, context.scope_id)
            .is_none()
        {
            let message = if typed.active_mutex_guard(mutex_symbol).is_some() {
                format!("mutex '{name}' must be unlocked in the lexical scope that acquired it")
            } else {
                format!("mutex '{name}' is not locked")
            };
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                message,
                origin,
            ));
        }
        // Guard-VALUE surface (V3_MEM §8.3): `([bor]state).lock()` yields a
        // lifetime-bound mutable guard over the mutex's inner `T`, bindable as
        // `var[mut, bor] guard: T = ...`. Returning it as a mutable borrow (not
        // by value) keeps the guarded value inside the mutex. The historical
        // handle-lock `state.lock()` stays a scope-marker statement (no value).
        if method == "lock" && borrowed {
            if let Some(inner) = typed
                .typed_symbol(mutex_symbol)
                .and_then(|symbol| symbol.declared_type)
            {
                let guard = typed.type_table_mut().intern(CheckedType::Borrowed {
                    inner,
                    mutable: true,
                    lifetime: None,
                });
                return Ok(TypedExpr::value(guard));
            }
        }
        return Ok(TypedExpr::none());
    }
    // Growable-container methods (`values.push(x)`). Checked before user-defined
    // method resolution so a user routine cannot shadow the container surface,
    // and before the receiver is typed as a value -- the receiver is a mutable
    // place here, not a transferred value.
    if let Some(result) = crate::exprs::containers::type_container_method_call(
        typed, resolved, context, node, object, method, args,
    )? {
        return Ok(result);
    }
    let receiver_context = TypeContext {
        lends_place: true,
        ..context
    };
    let receiver_raw = type_node(typed, resolved, receiver_context, object)?;
    let receiver_expr = plain_value_expr(
        typed,
        context,
        receiver_raw,
        node_origin(resolved, object),
        format!("method receiver for '{method}'"),
    )?;
    let object_type = receiver_expr.required_value(format!(
        "method receiver for '{method}' does not have a type"
    ))?;
    let object_type =
        super::payloads::viewed_payload_type(typed, resolved, object).unwrap_or(object_type);
    let origin = node_origin(resolved, node).or_else(|| node_origin(resolved, object));
    let signature =
        routine_signature_for_method(typed, method, object_type, origin.clone(), node.syntax_id())?;
    let receiver_borrow = node
        .syntax_id()
        .and_then(|id| typed.method_call_target(id))
        .and_then(|target| typed.typed_symbol(target))
        .and_then(|target| target.receiver_type)
        .and_then(|receiver| match typed.type_table().get(receiver) {
            Some(CheckedType::Borrowed { mutable, .. }) => Some(*mutable),
            _ => None,
        });
    if let (Some(mutable), Some(owner)) = (
        receiver_borrow,
        super::bindings::borrow_source_symbol(resolved, object),
    ) {
        if mutable && !super::helpers::symbol_allows_mutable_borrow(typed, owner) {
            return Err(with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::BorrowMutability,
                format!(
                    "mutable receiver for '{method}' requires an owner declared with 'var[mut]'"
                ),
            ));
        }
        if mutable {
            super::places::reject_change_through(typed, resolved, object, origin.clone())?;
        }
        if let Some(conflict) = typed
            .active_borrow_of_field(owner, super::bindings::borrow_source_field(object))
            .filter(|conflict| mutable || conflict.mutable)
        {
            return Err(with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::BorrowConflict,
                format!("receiver for '{method}' conflicts with an active borrow"),
            )
            .with_related_origin(conflict.origin.clone(), "active borrow created here"));
        }
    }
    // Method syntax is value-receiver sugar: the receiver is the first value
    // passed to the routine. Record that transfer before checking the explicit
    // arguments so the same move-only binding cannot be used twice in one call.
    // The routine that a standard requires names no receiver. Its default body
    // has none, and what a conformer takes is checked for each type.
    let leaves_receiver = receiver_borrow.is_some()
        || node
            .syntax_id()
            .and_then(|syntax_id| typed.method_call_target(syntax_id))
            .is_some_and(|target| typed.is_standard_requirement(target));
    if !leaves_receiver {
        super::places::reject_taken_part(typed, resolved, object)?;
        super::bindings::track_value_transfer(typed, resolved, context, Some(object), object_type)?;
    }
    let (signature, arg_effect) = check_call_arguments(
        typed,
        resolved,
        context,
        &signature,
        args,
        method,
        origin.clone(),
        true,
        true,
        false,
    )?;
    if leaves_receiver && !args.is_empty() {
        super::access::reject_moved_place(typed, resolved, object)?;
    }
    let merged = merge_recoverable_effects(
        typed,
        origin,
        "method call",
        [
            receiver_expr.recoverable_effect,
            arg_effect,
            signature
                .error_type
                .map(|error_type| RecoverableCallEffect { error_type }),
        ],
    )?;
    if let Some(syntax_id) = node.syntax_id() {
        typed.record_call_signature(syntax_id, signature.clone());
        if let Some(return_type) = signature.return_type {
            typed.record_node_type(syntax_id, context.source_unit_id, return_type)?;
        }
        if let Some(effect) = merged {
            typed.record_node_recoverable_effect(syntax_id, context.source_unit_id, effect)?;
        }
    }
    Ok(TypedExpr::maybe_value(signature.return_type).with_optional_effect(merged))
}

pub(crate) fn find_reference_by_syntax(
    resolved: &ResolvedProgram,
    syntax_id: SyntaxNodeId,
    kind: ReferenceKind,
    display_name: &str,
) -> Result<ReferenceId, TypecheckError> {
    resolved
        .reference_at(syntax_id, kind)
        .map(|reference| reference.id)
        .ok_or_else(|| {
            TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                format!("reference '{display_name}' is missing from resolver output"),
                origin_for(resolved, syntax_id).unwrap_or(SyntaxOrigin {
                    file: None,
                    line: 1,
                    column: 1,
                    length: display_name.len(),
                }),
            )
        })
}

pub(crate) fn routine_signature_for_reference(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    reference_id: ReferenceId,
    origin: Option<SyntaxOrigin>,
) -> Result<RoutineType, TypecheckError> {
    let symbol_id = resolved
        .reference(reference_id)
        .and_then(|reference| reference.resolved)
        .ok_or_else(|| {
            TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                "call reference lost its resolved routine symbol",
                origin.clone().unwrap_or(SyntaxOrigin {
                    file: None,
                    line: 1,
                    column: 1,
                    length: 1,
                }),
            )
        })?;
    routine_signature_for_symbol(typed, resolved, symbol_id, origin)
}

fn routine_signature_for_symbol(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    symbol_id: SymbolId,
    origin: Option<SyntaxOrigin>,
) -> Result<RoutineType, TypecheckError> {
    use crate::CheckedType;
    let type_id = symbol_type(typed, resolved, symbol_id, origin.clone())?;
    // Peel alias/apparent wrappers so a routine value declared through a type
    // alias (`ali Cb: {fun (n: int): int}`) stays callable.
    let type_id = super::helpers::apparent_type_id(typed, type_id)?;
    match typed.type_table().get(type_id) {
        Some(CheckedType::Routine(signature)) => {
            // An imported generic routine is instantiable when its parameter
            // list survived the import. When it did not, the call would type as
            // a bare 'T' and the caller would get a baffling mismatch, so that
            // case still reports the boundary.
            if resolved
                .symbol(symbol_id)
                .is_some_and(|symbol| symbol.mounted_from.is_some())
                && signature.generic_params.is_empty()
                && signature_mentions_generic_param(typed, signature)
            {
                let name = resolved
                    .symbol(symbol_id)
                    .map(|symbol| symbol.name.clone())
                    .unwrap_or_else(|| format!("symbol {}", symbol_id.0));
                return Err(TypecheckError::with_origin(
                    TypecheckErrorKind::Unsupported,
                    format!(
                        "imported routine '{name}' is generic; cross-package generic instantiation is not supported yet — export a non-generic wrapper and call that instead"
                    ),
                    origin.unwrap_or(SyntaxOrigin {
                        file: None,
                        line: 1,
                        column: 1,
                        length: 1,
                    }),
                ));
            }
            let mut signature = signature.clone();
            signature.param_defaults = typed
                .typed_symbol(symbol_id)
                .map(|symbol| symbol.param_defaults.clone())
                .ok_or_else(|| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::SymbolTableCorrupted,
                        format!(
                            "routine symbol {} lost its declaration-owned defaults",
                            symbol_id.0
                        ),
                        origin.clone().unwrap_or(SyntaxOrigin {
                            file: None,
                            line: 1,
                            column: 1,
                            length: 1,
                        }),
                    )
                })?;
            Ok(signature)
        }
        _ => {
            let kind = describe_type(typed, type_id);
            Err(not_callable_error(resolved, symbol_id, &kind, origin))
        }
    }
}

/// The message for a method that the type of a receiver does not have.
fn unknown_method_message(
    typed: &TypedProgram,
    method: &str,
    object_type: crate::CheckedTypeId,
) -> Result<String, TypecheckError> {
    let receiver = super::bindings::owned_or_borrowed_inner(typed, object_type);
    let mut message = format!(
        "method '{method}' is not available for the receiver type '{}'",
        describe_type(typed, receiver)
    );
    let apparent = apparent_type_id(typed, receiver)?;
    if let Some(crate::CheckedType::Record { fields }) = typed.type_table().get(apparent) {
        if let Some(field_type) = fields.get(method) {
            let routine_field = matches!(
                typed
                    .type_table()
                    .get(apparent_type_id(typed, *field_type)?),
                Some(crate::CheckedType::Routine(_))
            );
            message.push_str(&if routine_field {
                format!("; '{method}' is a field that holds a routine: bind it to a name and call that name")
            } else {
                format!("; '{method}' is a field, so read it without '(...)'")
            });
            return Ok(message);
        }
    }
    let methods = typed.all_typed_symbols().filter_map(|symbol| {
        let owner = super::bindings::owned_or_borrowed_inner(typed, symbol.receiver_type?);
        (owner == receiver)
            .then(|| typed.resolved().symbol(symbol.symbol_id))
            .flatten()
            .map(|symbol| symbol.name.clone())
    });
    if let Some(closest) = fol_resolver::closest_name(method, methods) {
        message.push_str(&format!("; did you mean '{closest}'?"));
    }
    Ok(message)
}

/// The error for a call whose name belongs to a value. Shows the value and the
/// routines that it hides.
fn not_callable_error(
    resolved: &ResolvedProgram,
    symbol_id: SymbolId,
    kind: &str,
    origin: Option<SyntaxOrigin>,
) -> TypecheckError {
    let Some(symbol) = resolved.symbol(symbol_id) else {
        return internal_error("a call lost its resolved symbol", origin);
    };
    let message = format!(
        "'{}' has the type '{kind}' and cannot be called",
        symbol.name
    );
    let mut error = match origin.or_else(|| symbol.origin.clone()) {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
    };
    if let Some(declared) = symbol.origin.clone() {
        error = error.with_related_origin(declared, format!("'{}' is declared here", symbol.name));
    }
    let mut scope = resolved.scope(symbol.scope).and_then(|scope| scope.parent);
    while let Some(current) = scope {
        let hidden = resolved
            .symbols_named_in_scope(current, &symbol.canonical_name)
            .into_iter()
            .filter(|other| other.kind == SymbolKind::Routine);
        for routine in hidden {
            if let Some(declared) = routine.origin.clone() {
                let label = format!(
                    "it hides the routine '{}': names that differ only in case or '_' are equal",
                    routine.name
                );
                error = error.with_related_origin(declared, label);
            }
        }
        scope = resolved.scope(current).and_then(|scope| scope.parent);
    }
    error
}

/// The types of a receiver and of the object it is called on, without the loan
/// when the receiver is lent. `None` when the object cannot be lent that way: a
/// mutable loan reborrows as a shared one, but not the other way round.
fn lent_receiver_types(
    typed: &TypedProgram,
    receiver_type: crate::CheckedTypeId,
    object_type: crate::CheckedTypeId,
) -> Option<(crate::CheckedTypeId, crate::CheckedTypeId)> {
    let Some(CheckedType::Borrowed {
        inner,
        mutable: receiver_mutable,
        ..
    }) = typed.type_table().get(receiver_type)
    else {
        return Some((receiver_type, object_type));
    };
    let (object_inner, object_mutable) = match typed.type_table().get(object_type) {
        Some(CheckedType::Borrowed { inner, mutable, .. }) => (*inner, *mutable),
        _ => (object_type, true),
    };
    (!receiver_mutable || object_mutable).then_some((*inner, object_inner))
}

fn routine_signature_for_method(
    typed: &mut TypedProgram,
    method: &str,
    object_type: crate::CheckedTypeId,
    origin: Option<SyntaxOrigin>,
    call_syntax_id: Option<SyntaxNodeId>,
) -> Result<RoutineType, TypecheckError> {
    let mut matches: Vec<(SymbolId, RoutineType)> = Vec::new();
    // Candidates matched by unifying a *generic* receiver template against the
    // concrete object. Two distinct generic types with the same structure
    // (`Box(T){value:T}` and `Cup(T){value:T}`) instantiate to the identical
    // structural record, so a value of that shape genuinely cannot say which
    // base it came from — nominal identity of generic instantiations is not yet
    // tracked. We detect that case below and gate it with an honest diagnostic
    // rather than silently choosing one conformer.
    let mut generic_receiver_matches = 0usize;

    let candidate_ids = typed.routine_symbols_named(method).to_vec();

    for symbol_id in candidate_ids {
        let receiver_type = typed
            .typed_symbol(symbol_id)
            .and_then(|symbol| symbol.receiver_type);
        let Some(receiver_type) = receiver_type else {
            continue;
        };
        if receiver_type == object_type {
            matches.push((
                symbol_id,
                routine_signature_for_symbol(typed, typed.resolved(), symbol_id, origin.clone())?,
            ));
            continue;
        }
        // An ownership-annotated receiver (`fun (Type[bor])m()` /
        // `pro (Type[mut, bor])m()`) auto-borrows the object: a call `obj.m()`
        // on an owned `obj: Type` matches when the receiver's borrowed inner
        // type equals the object type (V3_MEM §4.2/§8.3).
        let Some((template, object)) = lent_receiver_types(typed, receiver_type, object_type)
        else {
            continue;
        };
        if template == object {
            matches.push((
                symbol_id,
                routine_signature_for_symbol(typed, typed.resolved(), symbol_id, origin.clone())?,
            ));
            continue;
        }
        // Try to unify the routine's generic receiver template against the
        // concrete object type. If it unifies, bind the routine generics and
        // monomorphize the signature here so downstream argument checking
        // sees a fully-concrete signature.
        let signature =
            routine_signature_for_symbol(typed, typed.resolved(), symbol_id, origin.clone())?;
        if signature.generic_params.is_empty() {
            continue;
        }
        let Some(bindings) = crate::decls::unify_receiver_with_object(
            typed,
            template,
            object,
            &signature.generic_params,
        ) else {
            continue;
        };
        let instantiated =
            instantiate_generic_signature(typed, &signature, &bindings, method, origin.clone())?;
        if let Some(CheckedType::Borrowed { mutable, .. }) = typed.type_table().get(receiver_type) {
            let lent = CheckedType::Borrowed {
                inner: object,
                mutable: *mutable,
                lifetime: None,
            };
            typed.type_table_mut().intern(lent);
        }
        matches.push((symbol_id, instantiated));
        generic_receiver_matches += 1;
    }

    // Constrained generic receivers: `fun measure(T: sized)(thing: T)` may
    // call any routine the constraint standard requires. The concrete callee
    // is only known after monomorphization, so record the call site as a
    // deferred constraint call and type it from the requirement signature.
    if matches.is_empty() {
        // A borrow parameter (`item[bor]: T`) still dispatches through T's
        // constraints; the loan wrapper is transparent for method lookup.
        let constraint_subject = match typed.type_table().get(object_type) {
            Some(CheckedType::Borrowed { inner, .. }) => *inner,
            _ => object_type,
        };
        if let Some(CheckedType::Declared {
            kind: crate::DeclaredTypeKind::GenericParameter,
            symbol: param_symbol,
            ..
        }) = typed.type_table().get(constraint_subject).cloned()
        {
            // A generic parameter's bound can be recorded on more than one
            // typed symbol (the declaring routine/type and the parameter's own
            // self-entry), so dedupe before turning each constraint into a
            // constraint-call candidate; otherwise the same requirement would
            // register twice and read as ambiguous. Each constraint carries the
            // standard's type arguments so a generic standard's own parameters
            // (`fun fetch(): Item` on `Holder[int]`) are substituted to the
            // instantiation type before the call site is typed.
            let constraints = typed
                .all_typed_symbols()
                .flat_map(|typed_symbol| typed_symbol.generic_constraints.get(&param_symbol))
                .flatten()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>();
            for constraint in constraints {
                let Some(standard) = typed.typed_standard(constraint.standard).cloned() else {
                    continue;
                };
                // Bind the standard's own generic parameters to the constraint
                // arguments; empty for a non-generic standard.
                let bindings: BTreeMap<SymbolId, CheckedTypeId> =
                    if standard.generic_params.len() == constraint.args.len() {
                        standard
                            .generic_params
                            .iter()
                            .copied()
                            .zip(constraint.args.iter().copied())
                            .collect()
                    } else {
                        BTreeMap::new()
                    };
                for requirement in &standard.required_routines {
                    if requirement.name != method {
                        continue;
                    }
                    let params = requirement
                        .params
                        .iter()
                        .map(|type_id| {
                            crate::decls::substitute_generic_checked_type(
                                typed, *type_id, &bindings, None,
                            )
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let return_type = requirement
                        .return_type
                        .map(|type_id| {
                            crate::decls::substitute_generic_checked_type(
                                typed, type_id, &bindings, None,
                            )
                        })
                        .transpose()?;
                    let error_type = requirement
                        .error_type
                        .map(|type_id| {
                            crate::decls::substitute_generic_checked_type(
                                typed, type_id, &bindings, None,
                            )
                        })
                        .transpose()?;
                    let param_names = (0..params.len())
                        .map(|index| format!("arg{index}"))
                        .collect::<Vec<_>>();
                    let param_defaults = vec![None; params.len()];
                    let signature = RoutineType {
                        generic_params: Vec::new(),
                        generic_constraints: BTreeMap::new(),
                        param_names,
                        param_defaults,
                        variadic_index: None,
                        mutex_params: BTreeSet::new(),
                        params,
                        return_type,
                        error_type,
                        env_lifetime: false,
                        procedure: requirement.procedure,
                    };
                    if let Some(syntax_id) = call_syntax_id {
                        typed.record_constraint_call_site(syntax_id);
                    }
                    matches.push((requirement.symbol_id, signature));
                }
            }
        }
    }

    // Fallback: the conformer may inherit this method from a standard
    // default body. We only look for defaults when no direct receiver
    // routine was found, so explicit conformer overrides always win.
    if matches.is_empty() {
        if let Some(type_symbol_id) = crate::decls::conformance_subject_symbol(typed, object_type) {
            if let Some(conformance) = typed.typed_conformance(type_symbol_id).cloned() {
                for standard_symbol_id in conformance.standard_symbol_ids {
                    let Some(standard) = typed.typed_standard(standard_symbol_id).cloned() else {
                        continue;
                    };
                    for requirement in &standard.required_routines {
                        if !requirement.has_default_body || requirement.name != method {
                            continue;
                        }
                        // Surface the default body as a method signature.
                        // FOL receiver routines keep the receiver separate
                        // from the explicit `params` list, so we mirror
                        // that shape: `params` stays exactly as declared
                        // in the standard and the call-site receiver is
                        // implicit.
                        let param_names = (0..requirement.params.len())
                            .map(|index| format!("arg{index}"))
                            .collect::<Vec<_>>();
                        let param_defaults = vec![None; requirement.params.len()];
                        let signature = RoutineType {
                            generic_params: Vec::new(),
                            generic_constraints: BTreeMap::new(),
                            param_names,
                            param_defaults,
                            variadic_index: None,
                            mutex_params: BTreeSet::new(),
                            params: requirement.params.clone(),
                            return_type: requirement.return_type,
                            error_type: requirement.error_type,
                            env_lifetime: false,
                            procedure: requirement.procedure,
                        };
                        matches.push((requirement.symbol_id, signature));
                    }
                }
            }
        }
    }

    match matches.len() {
        1 => {
            let (chosen_symbol, signature) = matches.remove(0);
            if let Some(syntax_id) = call_syntax_id {
                typed.record_method_call_target(syntax_id, chosen_symbol);
            }
            Ok(signature)
        }
        0 => {
            let message = unknown_method_message(typed, method, object_type)?;
            Err(match origin {
                Some(origin) => {
                    TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
                }
                None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
            })
        }
        _ => {
            let _ = generic_receiver_matches;
            let message = format!("method '{method}' is ambiguous for the receiver type");
            Err(match origin {
                Some(origin) => {
                    TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
                }
                None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
            })
        }
    }
}

/// The type parameter that `type_id` is, if it is one.
fn generic_symbol(typed: &TypedProgram, type_id: CheckedTypeId) -> Option<SymbolId> {
    match typed.type_table().get(type_id)? {
        CheckedType::Declared {
            symbol,
            kind: crate::DeclaredTypeKind::GenericParameter,
            ..
        } => Some(*symbol),
        _ => None,
    }
}

/// The value that an argument is, or lends to its call.
fn lent_value(arg: &AstNode) -> &AstNode {
    match strip_comments(arg) {
        AstNode::OwnershipOp {
            options, operand, ..
        } if options.contains(&fol_parser::ast::OwnershipOption::Borrow) => strip_comments(operand),
        arg => arg,
    }
}

/// How freely the type of an argument follows the others: not at all for
/// anything but a literal, and most of all for a single letter.
fn literal_openness(arg: &AstNode) -> u8 {
    match lent_value(arg) {
        AstNode::Literal(fol_parser::ast::Literal::Character(_)) => 3,
        arg if is_shapeless_literal(arg) => 2,
        arg if super::helpers::is_constant_operand(arg) => 1,
        _ => 0,
    }
}

/// Whether a literal has no type before something expects one.
fn is_shapeless_literal(arg: &AstNode) -> bool {
    matches!(
        lent_value(arg),
        AstNode::ContainerLiteral { .. }
            | AstNode::RecordInit { .. }
            | AstNode::Literal(fol_parser::ast::Literal::Nil)
    )
}

/// Whether a literal takes its type from a parameter that mentions type
/// parameters. An array literal has a type of its own.
fn literal_follows_parameter(typed: &TypedProgram, expected: CheckedTypeId, arg: &AstNode) -> bool {
    let expected = match typed.type_table().get(expected) {
        Some(CheckedType::Borrowed { inner, .. }) => *inner,
        _ => expected,
    };
    literal_openness(arg) > 0 && generic_symbol(typed, expected).is_some()
        || is_shapeless_literal(arg)
            && !matches!(
                typed.type_table().get(expected),
                Some(CheckedType::Array { .. })
            )
            && crate::decls::checked_type_contains_generic_param(typed, expected)
}

/// The type that `arg` gives to a parameter: a name of a `when` arm gives the
/// payload that it looks at, except to a parameter that borrows.
fn given_type(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    expected: CheckedTypeId,
    arg: &AstNode,
    actual: CheckedTypeId,
) -> CheckedTypeId {
    let lends = matches!(
        typed.type_table().get(expected),
        Some(CheckedType::Borrowed { .. })
    );
    super::payloads::viewed_payload_type(typed, resolved, arg)
        .filter(|_| !lends)
        .unwrap_or(actual)
}

// Call checking combines a routine signature with surface-specific binding
// policy; a second request type would only mirror these local inputs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_call_arguments(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    signature: &RoutineType,
    args: &[AstNode],
    callee: &str,
    origin: Option<SyntaxOrigin>,
    allow_named: bool,
    allow_defaults: bool,
    processor_task_target: bool,
) -> Result<(RoutineType, Option<RecoverableCallEffect>), TypecheckError> {
    let ordered_args = bind_call_arguments(
        signature,
        args,
        callee,
        origin.clone(),
        allow_named,
        allow_defaults,
    )?;
    validate_deferred_mutex_argument_forwarding(
        typed,
        resolved,
        context,
        signature,
        &ordered_args,
        callee,
    )?;
    validate_mutex_argument_forwarding(
        typed,
        resolved,
        signature,
        &ordered_args,
        callee,
        origin.clone(),
        processor_task_target,
    )?;
    validate_call_site_borrows(
        typed,
        resolved,
        signature,
        &ordered_args,
        callee,
        origin.clone(),
    )?;

    let mut generic_bindings = BTreeMap::new();
    let mut arg_effects = Vec::new();
    let mut deferred_generic_checks: Vec<(usize, bool, CheckedTypeId, Option<SyntaxOrigin>)> =
        Vec::new();
    let mut slots: Vec<_> = signature
        .params
        .iter()
        .zip(ordered_args.iter())
        .enumerate()
        .collect();
    // Literals take the type that the other arguments give a type parameter.
    slots.sort_by_key(|(_, (expected, arg))| match arg {
        BoundCallArg::Explicit(arg) if literal_follows_parameter(typed, **expected, arg) => {
            literal_openness(arg)
        }
        _ => 0,
    });
    for (param_index, (expected, arg)) in slots {
        match arg {
            BoundCallArg::Explicit(arg) | BoundCallArg::VariadicUnpack(arg) => {
                let contains_generics =
                    crate::decls::checked_type_contains_generic_param(typed, *expected);
                let forwards_mutex_handle = signature.mutex_params.contains(&param_index)
                    && argument_is_direct_mutex_handle(typed, resolved, arg);
                if signature.mutex_params.contains(&param_index) && !forwards_mutex_handle {
                    validate_mutex_owner_wrap_argument(resolved, arg, callee, origin.clone())?;
                }
                let argument_context = TypeContext {
                    allow_mutex_handle: forwards_mutex_handle,
                    ..context
                };
                let actual_expr = if contains_generics {
                    let shape = if literal_follows_parameter(typed, *expected, arg) {
                        substitute_generic_type(typed, *expected, &generic_bindings, callee, None)
                            .ok()
                    } else {
                        None
                    };
                    type_node_with_expectation(typed, resolved, argument_context, arg, shape)
                } else {
                    type_node_with_expectation(
                        typed,
                        resolved,
                        argument_context,
                        arg,
                        Some(*expected),
                    )
                }
                .map_err(|error| {
                    origin
                        .clone()
                        .or_else(|| node_origin(resolved, arg))
                        .map_or(error.clone(), |origin| error.with_fallback_origin(origin))
                })?;
                if !contains_generics {
                    reject_recoverable_error_shell_conversion(
                        typed,
                        *expected,
                        &actual_expr,
                        origin.clone().or_else(|| node_origin(resolved, arg)),
                        format!("call to '{callee}'"),
                    )?;
                }
                let actual_expr = plain_value_expr(
                    typed,
                    context,
                    actual_expr,
                    origin.clone().or_else(|| node_origin(resolved, arg)),
                    format!("call to '{callee}'"),
                )?;
                let actual = actual_expr
                    .required_value(format!("argument for '{callee}' does not have a type"))?;
                let actual = given_type(typed, resolved, *expected, arg, actual);
                arg_effects.push(actual_expr.recoverable_effect);
                validate_eventual_call_argument(
                    typed,
                    resolved,
                    arg,
                    actual,
                    contains_generics,
                    callee,
                    origin.clone(),
                )?;
                if contains_generics {
                    let arg_origin = origin.clone().or_else(|| node_origin(resolved, arg));
                    infer_generic_bindings_from_argument(
                        typed,
                        *expected,
                        actual,
                        &mut generic_bindings,
                        format!("call to '{callee}'"),
                        arg_origin.clone(),
                    )
                    .map_err(|error| match lent_value(arg) {
                        AstNode::ContainerLiteral { .. } => {
                            let element = match typed.type_table().get(actual) {
                                Some(CheckedType::Array { element_type, .. }) => {
                                    describe_type(typed, *element_type)
                                }
                                _ => "int".to_string(),
                            };
                            error.with_ending(&format!(
                                "; name the element type as in '{callee}::[{element}](...)', or bind the literal to a typed name first"
                            ))
                        }
                        _ => error,
                    })?;
                    deferred_generic_checks.push((param_index, false, actual, arg_origin));
                } else {
                    ensure_assignable(
                        typed,
                        *expected,
                        actual,
                        format!("call to '{callee}'"),
                        node_origin(resolved, arg).or_else(|| origin.clone()),
                    )
                    .map_err(|error| {
                        match signature.param_names.get(param_index) {
                            Some(name) if !name.is_empty() => {
                                error.with_ending(&format!(" (parameter '{name}')"))
                            }
                            _ => error,
                        }
                    })?;
                }
                let extracts_sender = matches!(
                    (
                        typed.type_table().get(*expected),
                        typed.type_table().get(actual),
                    ),
                    (
                        Some(CheckedType::ChannelSender {
                            element_type: expected,
                        }),
                        Some(CheckedType::Channel {
                            element_type: actual,
                        }),
                    ) if expected == actual
                );
                let preserves_borrow = matches!(
                    (
                        typed.type_table().get(*expected),
                        typed.type_table().get(actual),
                    ),
                    (
                        Some(CheckedType::Borrowed { .. }),
                        Some(CheckedType::Borrowed { .. }),
                    )
                );
                // §5.3: a formal parameter carrying a `[bor=L]` environment
                // lifetime may receive a borrowed-environment closure; the
                // callee-side nonescaping rules take over from there.
                let env_lifetime_param = matches!(
                    typed.type_table().get(*expected),
                    Some(CheckedType::Routine(signature)) if signature.env_lifetime
                );
                if !extracts_sender
                    && !forwards_mutex_handle
                    && !preserves_borrow
                    && !env_lifetime_param
                {
                    // §2.2: passing an existing owned value as an argument is a
                    // transfer boundary and must state its operation explicitly.
                    super::bindings::reject_untagged_owned_transfer(
                        typed,
                        resolved,
                        arg,
                        actual,
                        &format!("passed to '{callee}'"),
                    )?;
                    super::bindings::track_value_transfer(
                        typed,
                        resolved,
                        context,
                        Some(arg),
                        actual,
                    )?;
                }
            }
            BoundCallArg::VariadicPack(args) => {
                let element_type = match typed.type_table().get(*expected) {
                    Some(crate::CheckedType::Sequence { element_type }) => *element_type,
                    _ => {
                        return Err(TypecheckError::new(
                            TypecheckErrorKind::Internal,
                            format!("variadic call to '{callee}' lost its sequence parameter type"),
                        ))
                    }
                };
                for arg in args {
                    let contains_generics =
                        crate::decls::checked_type_contains_generic_param(typed, element_type);
                    let actual_expr = if contains_generics {
                        type_node(typed, resolved, context, arg)
                    } else {
                        type_node_with_expectation(
                            typed,
                            resolved,
                            context,
                            arg,
                            Some(element_type),
                        )
                    }
                    .map_err(|error| {
                        origin
                            .clone()
                            .or_else(|| node_origin(resolved, arg))
                            .map_or(error.clone(), |origin| error.with_fallback_origin(origin))
                    })?;
                    if !contains_generics {
                        reject_recoverable_error_shell_conversion(
                            typed,
                            element_type,
                            &actual_expr,
                            origin.clone().or_else(|| node_origin(resolved, arg)),
                            format!("call to '{callee}'"),
                        )?;
                    }
                    let actual_expr = plain_value_expr(
                        typed,
                        context,
                        actual_expr,
                        origin.clone().or_else(|| node_origin(resolved, arg)),
                        format!("call to '{callee}'"),
                    )?;
                    let actual = actual_expr.required_value(format!(
                        "variadic argument for '{callee}' does not have a type"
                    ))?;
                    let actual = given_type(typed, resolved, element_type, arg, actual);
                    arg_effects.push(actual_expr.recoverable_effect);
                    validate_eventual_call_argument(
                        typed,
                        resolved,
                        arg,
                        actual,
                        contains_generics,
                        callee,
                        origin.clone(),
                    )?;
                    if contains_generics {
                        let arg_origin = origin.clone().or_else(|| node_origin(resolved, arg));
                        infer_generic_bindings_from_argument(
                            typed,
                            element_type,
                            actual,
                            &mut generic_bindings,
                            format!("call to '{callee}'"),
                            arg_origin.clone(),
                        )?;
                        deferred_generic_checks.push((param_index, true, actual, arg_origin));
                    } else {
                        ensure_assignable(
                            typed,
                            element_type,
                            actual,
                            format!("call to '{callee}'"),
                            origin.clone(),
                        )?;
                    }
                    let extracts_sender = matches!(
                        (
                            typed.type_table().get(element_type),
                            typed.type_table().get(actual),
                        ),
                        (
                            Some(CheckedType::ChannelSender {
                                element_type: expected,
                            }),
                            Some(CheckedType::Channel {
                                element_type: actual,
                            }),
                        ) if expected == actual
                    );
                    let preserves_borrow = matches!(
                        (
                            typed.type_table().get(element_type),
                            typed.type_table().get(actual),
                        ),
                        (
                            Some(CheckedType::Borrowed { .. }),
                            Some(CheckedType::Borrowed { .. }),
                        )
                    );
                    let env_lifetime_param = matches!(
                        typed.type_table().get(element_type),
                        Some(CheckedType::Routine(signature)) if signature.env_lifetime
                    );
                    if !extracts_sender && !preserves_borrow && !env_lifetime_param {
                        super::bindings::reject_untagged_owned_transfer(
                            typed,
                            resolved,
                            arg,
                            actual,
                            &format!("passed to '{callee}'"),
                        )?;
                        super::bindings::track_value_transfer(
                            typed,
                            resolved,
                            context,
                            Some(arg),
                            actual,
                        )?;
                    }
                }
            }
            BoundCallArg::Default => {}
        }
    }

    let instantiated =
        instantiate_generic_signature(typed, signature, &generic_bindings, callee, origin.clone())?;
    for (param_index, is_variadic_element, actual, arg_origin) in deferred_generic_checks {
        if let Some(&instantiated_param) = instantiated.params.get(param_index) {
            let expected = if is_variadic_element {
                match typed.type_table().get(instantiated_param) {
                    Some(CheckedType::Sequence { element_type }) => *element_type,
                    _ => instantiated_param,
                }
            } else {
                instantiated_param
            };
            ensure_assignable(
                typed,
                expected,
                actual,
                format!("call to '{callee}'"),
                arg_origin,
            )?;
        }
    }
    Ok((
        instantiated,
        merge_recoverable_effects(typed, origin, "call arguments", arg_effects)?,
    ))
}

fn validate_eventual_call_argument(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    arg: &AstNode,
    actual: CheckedTypeId,
    generic_parameter: bool,
    callee: &str,
    call_origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let origin = node_origin(resolved, arg).or(call_origin);
    super::bindings::reject_nested_eventual_value(
        typed,
        actual,
        origin.clone(),
        format!("argument to '{callee}'"),
    )?;
    if generic_parameter
        && matches!(
            typed.type_table().get(actual),
            Some(CheckedType::Eventual { .. })
        )
    {
        let message = format!(
            "call to '{callee}' cannot pass an internal eventual through a generic parameter; await it before the call"
        );
        return Err(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::Ownership, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::Ownership, message),
        });
    }
    Ok(())
}

fn validate_call_site_borrows(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    signature: &RoutineType,
    args: &[BoundCallArg<'_>],
    callee: &str,
    call_origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let mut flat_args: Vec<(CheckedTypeId, &AstNode)> = Vec::new();
    for (expected, bound) in signature.params.iter().zip(args.iter()) {
        match bound {
            BoundCallArg::Explicit(arg) | BoundCallArg::VariadicUnpack(arg) => {
                flat_args.push((*expected, *arg));
            }
            BoundCallArg::VariadicPack(pack) => {
                let elem_ty = match typed.type_table().get(*expected) {
                    Some(CheckedType::Sequence { element_type }) => *element_type,
                    _ => *expected,
                };
                for arg in pack {
                    flat_args.push((elem_ty, *arg));
                }
            }
            BoundCallArg::Default => {}
        }
    }

    let mut transient_sources = vec![None; flat_args.len()];

    for (index, (expected, arg)) in flat_args.iter().enumerate() {
        let Some(CheckedType::Borrowed { mutable, .. }) = typed.type_table().get(*expected) else {
            continue;
        };
        let held = borrowed_place(typed, resolved, arg)
            .filter(|(_, held_mutable)| *held_mutable || !*mutable)
            .map(|(owner, _)| owner);
        if let Some(owner) = borrow_from_owner(resolved, arg).or(held) {
            let lent_field = super::bindings::borrow_source_field(arg);
            let borrow_origin = node_origin(resolved, arg)
                .or_else(|| call_origin.clone())
                .unwrap_or(SyntaxOrigin {
                    file: None,
                    line: 1,
                    column: 1,
                    length: 1,
                });
            if let Some(conflict) = typed.active_borrow_of_field(owner, lent_field) {
                if *mutable || conflict.mutable {
                    return Err(TypecheckError::with_origin(
                        TypecheckErrorKind::BorrowConflict,
                        format!(
                            "call to '{callee}' borrows '{}', which already has an incompatible active borrow",
                            super::bindings::owner_name(resolved, owner)
                        ),
                        borrow_origin,
                    )
                    .with_related_origin(conflict.origin.clone(), "conflicting borrow created here"));
                }
            }
            transient_sources[index] = Some((owner, borrow_origin, *mutable, lent_field));
            continue;
        }
        if let Some((binding_symbol, binding_is_mut)) = borrow_binding_symbol(typed, resolved, arg)
        {
            if *mutable || binding_is_mut {
                let borrow_origin = node_origin(resolved, arg)
                    .or_else(|| call_origin.clone())
                    .unwrap_or(SyntaxOrigin {
                        file: None,
                        line: 1,
                        column: 1,
                        length: 1,
                    });
                transient_sources[index] = Some((binding_symbol, borrow_origin, *mutable, None));
            }
            continue;
        }
        if is_borrow_of_temporary(arg) {
            continue;
        }
        let expected_syntax = if *mutable {
            "'[mut, bor]owner' or an existing mutable borrow binding to a [mut, bor] parameter"
        } else {
            "'[bor]owner' or an existing borrow binding to a [bor] parameter"
        };
        return Err(node_origin(resolved, arg)
            .or(call_origin.clone())
            .map_or_else(
                || {
                    TypecheckError::new(
                        TypecheckErrorKind::BorrowConflict,
                        format!("call to '{callee}' must pass {expected_syntax}"),
                    )
                },
                |origin| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::BorrowConflict,
                        format!("call to '{callee}' must pass {expected_syntax}"),
                        origin,
                    )
                },
            ));
    }

    for (borrow_index, source) in transient_sources.iter().enumerate() {
        let Some((owner, borrow_origin, mutable, field)) = source else {
            continue;
        };
        for (arg_index, (slot, arg)) in flat_args.iter().enumerate() {
            if arg_index == borrow_index {
                continue;
            }
            if let Some((other_owner, other_origin, other_mutable, other_field)) =
                &transient_sources[arg_index]
            {
                if other_owner == owner {
                    let disjoint = field.is_some() && other_field.is_some() && field != other_field;
                    if !disjoint && (*mutable || *other_mutable) {
                        return Err(TypecheckError::with_origin(
                            TypecheckErrorKind::BorrowConflict,
                            format!(
                                "call to '{callee}' aliases the same owner '{}' with a mutable borrow across arguments",
                                super::bindings::owner_name(resolved, *owner)
                            ),
                            other_origin.clone(),
                        )
                        .with_related_origin(
                            borrow_origin.clone(),
                            "conflicting call-site borrow created here",
                        ));
                    }
                    continue;
                }
            }
            let accessed = if super::helpers::is_plain_read(typed, *slot, arg) {
                false
            } else if *mutable {
                bound_arg_references_symbol(resolved, &BoundCallArg::Explicit(arg), *owner)
            } else {
                references_unlent_symbol(resolved, arg, *owner)
            };
            if accessed {
                return Err(TypecheckError::with_origin(
                    TypecheckErrorKind::BorrowConflict,
                    format!(
                        "call to '{callee}' accesses an owner in another argument while it is borrowed for a [bor] parameter"
                    ),
                    node_origin(resolved, arg)
                        .or_else(|| call_origin.clone())
                        .unwrap_or_else(|| borrow_origin.clone()),
                )
                .with_related_origin(borrow_origin.clone(), "call-site borrow created here"));
            }
        }
    }

    Ok(())
}

fn validate_deferred_mutex_argument_forwarding(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    signature: &RoutineType,
    args: &[BoundCallArg<'_>],
    callee: &str,
) -> Result<(), TypecheckError> {
    if !context.inside_deferred_block {
        return Ok(());
    }

    for param_index in &signature.mutex_params {
        let Some(arg) = args.get(*param_index).and_then(explicit_bound_arg) else {
            continue;
        };
        if argument_is_direct_mutex_handle(typed, resolved, arg) {
            return Err(unsupported_node_surface(
                resolved,
                arg,
                format!(
                    "mutex handles cannot be forwarded to mux[T] parameter {param_index} of '{callee}' inside dfr/edf; delayed mutex guard effects are not modeled"
                ),
            ));
        }
    }

    Ok(())
}

fn validate_mutex_argument_forwarding(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    signature: &RoutineType,
    args: &[BoundCallArg<'_>],
    callee: &str,
    call_origin: Option<SyntaxOrigin>,
    processor_task_target: bool,
) -> Result<(), TypecheckError> {
    let mut forwarded = BTreeMap::new();

    for param_index in &signature.mutex_params {
        let Some(arg) = args.get(*param_index).and_then(explicit_bound_arg) else {
            continue;
        };
        let Some(symbol) = direct_mutex_handle_symbol(typed, resolved, arg) else {
            continue;
        };
        let name = resolved
            .symbol(symbol)
            .map(|symbol| symbol.name.as_str())
            .unwrap_or("<unknown>");
        let argument_origin = node_origin(resolved, arg)
            .or_else(|| call_origin.clone())
            .unwrap_or(SyntaxOrigin {
                file: None,
                line: 1,
                column: 1,
                length: 1,
            });

        if let Some((first_param, first_origin)) =
            forwarded.insert(symbol, (*param_index, argument_origin.clone()))
        {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                format!(
                    "call to '{callee}' cannot forward mutex handle '{name}' to both mux[T] parameter {first_param} and mux[T] parameter {param_index}; aliased mutex parameters can self-deadlock"
                ),
                argument_origin,
            )
            .with_related_origin(first_origin, "same mutex handle first forwarded here"));
        }

        if !processor_task_target {
            if let Some(active) = typed.active_mutex_guard(symbol) {
                return Err(TypecheckError::with_origin(
                    TypecheckErrorKind::InvalidInput,
                    format!(
                        "call to '{callee}' cannot synchronously forward mutex handle '{name}' while its lock is active; unlock it before the call"
                    ),
                    argument_origin,
                )
                .with_related_origin(active.origin.clone(), "mutex lock acquired here"));
            }
        }
    }

    Ok(())
}

fn explicit_bound_arg<'a>(arg: &'a BoundCallArg<'a>) -> Option<&'a AstNode> {
    match arg {
        BoundCallArg::Explicit(arg) | BoundCallArg::VariadicUnpack(arg) => Some(arg),
        BoundCallArg::Default | BoundCallArg::VariadicPack(_) => None,
    }
}

/// Whether `arg` is an explicit borrow (`#x` / `[bor]x`) of a temporary value —
/// an operand that is not an addressable place (a call result, literal, etc.).
/// A temporary may be borrowed for the full enclosing expression (Slice C), so
/// passing it to a `[bor]` parameter is legal; it just cannot be stored in a
/// longer-lived borrow binding (rejected separately at the binding site).
pub(crate) fn is_borrow_of_temporary(arg: &AstNode) -> bool {
    let operand = match strip_comments(arg) {
        AstNode::OwnershipOp {
            options, operand, ..
        } if options.contains(&fol_parser::ast::OwnershipOption::Borrow) => operand.as_ref(),
        _ => return false,
    };
    match strip_comments(operand) {
        AstNode::Identifier { .. } | AstNode::FieldAccess { .. } | AstNode::IndexAccess { .. } => {
            false
        }
        AstNode::PatternAccess { .. } => {
            super::bindings::borrow_source_identifier(operand).is_none()
        }
        _ => true,
    }
}

fn borrow_from_owner(resolved: &ResolvedProgram, arg: &AstNode) -> Option<SymbolId> {
    let stripped = strip_comments(arg);
    let is_borrow = matches!(
        stripped,
        AstNode::OwnershipOp { options, .. }
            if options.contains(&fol_parser::ast::OwnershipOption::Borrow)
    );
    is_borrow.then(|| super::bindings::borrow_source_symbol(resolved, stripped))?
}

/// The root binding of an argument such as `view.item` that reads a borrow out
/// of the value holding it, and whether that borrow is mutable.
fn borrowed_place(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    arg: &AstNode,
) -> Option<(SymbolId, bool)> {
    let place = super::places::type_inside(typed, resolved, arg)?;
    let owner = super::bindings::borrow_source_symbol(resolved, strip_comments(arg))?;
    match typed.type_table().get(place) {
        Some(CheckedType::Borrowed { mutable, .. }) => Some((owner, *mutable)),
        _ => None,
    }
}

fn borrow_binding_symbol(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    arg: &AstNode,
) -> Option<(SymbolId, bool)> {
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = strip_comments(arg)
    else {
        return None;
    };
    let symbol_id = resolved
        .reference_at(*syntax_id, ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved)?;
    match typed
        .typed_symbol(symbol_id)
        .and_then(|symbol| symbol.declared_type)
        .and_then(|type_id| typed.type_table().get(type_id))
    {
        Some(CheckedType::Borrowed { mutable, .. }) => Some((symbol_id, *mutable)),
        _ => None,
    }
}

fn argument_is_direct_mutex_handle(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    arg: &AstNode,
) -> bool {
    direct_mutex_handle_symbol(typed, resolved, arg).is_some()
}

/// Wrapping an existing owner into a `mux[T]` parameter transfers it into the
/// mutex (V3_MEM §8.3): the mutex owns its state uniquely, so an implicit copy
/// at the boundary would silently fork the state between the caller's binding
/// and the guarded value. A place argument must therefore state `[mov]`; fresh
/// rvalues (literals, call results) have no surviving source to fork and pass
/// through unchanged.
fn validate_mutex_owner_wrap_argument(
    resolved: &ResolvedProgram,
    arg: &AstNode,
    callee: &str,
    call_origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let stripped = strip_comments(arg);
    if let AstNode::OwnershipOp { options, .. } = stripped {
        if options.contains(&fol_parser::ast::OwnershipOption::Move) {
            return Ok(());
        }
        let message = format!(
            "a mux[T] parameter of '{callee}' takes ownership of the wrapped state; use '[mov]' — a copied, cloned, or borrowed owner would fork the guarded value"
        );
        return Err(node_origin(resolved, arg).or(call_origin).map_or_else(
            || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
            |origin| {
                TypecheckError::with_origin(TypecheckErrorKind::Ownership, message.clone(), origin)
            },
        ));
    }
    if matches!(
        stripped,
        AstNode::Identifier { .. }
            | AstNode::QualifiedIdentifier { .. }
            | AstNode::FieldAccess { .. }
            | AstNode::IndexAccess { .. }
    ) {
        let message = format!(
            "wrapping an owner into the mux[T] parameter of '{callee}' transfers it into the mutex; state the transfer with '[mov]'"
        );
        return Err(node_origin(resolved, arg).or(call_origin).map_or_else(
            || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
            |origin| {
                TypecheckError::with_origin(TypecheckErrorKind::Ownership, message.clone(), origin)
            },
        ));
    }
    Ok(())
}

fn direct_mutex_handle_symbol(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    arg: &AstNode,
) -> Option<SymbolId> {
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = strip_comments(arg)
    else {
        return None;
    };
    resolved
        .reference_at(*syntax_id, ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved)
        .filter(|symbol| {
            typed
                .typed_symbol(*symbol)
                .is_some_and(|symbol| symbol.is_mutex)
        })
}

fn bound_arg_references_symbol(
    resolved: &ResolvedProgram,
    arg: &BoundCallArg<'_>,
    symbol: SymbolId,
) -> bool {
    match arg {
        BoundCallArg::Explicit(arg) | BoundCallArg::VariadicUnpack(arg) => {
            node_references_symbol(resolved, arg, symbol)
        }
        BoundCallArg::VariadicPack(args) => args
            .iter()
            .any(|arg| node_references_symbol(resolved, arg, symbol)),
        BoundCallArg::Default => false,
    }
}

/// Whether `node` names `symbol` anywhere but in a place that it lends
/// read-only.
fn references_unlent_symbol(resolved: &ResolvedProgram, node: &AstNode, symbol: SymbolId) -> bool {
    use fol_parser::ast::OwnershipOption;
    let node = strip_comments(node);
    if let AstNode::OwnershipOp { options, .. } = node {
        if options.contains(&OwnershipOption::Borrow)
            && !options.contains(&OwnershipOption::Mutable)
            && super::bindings::borrow_source_symbol(resolved, node) == Some(symbol)
        {
            return false;
        }
    }
    let mut parts = false;
    let mut accessed = false;
    node.for_each_child(&mut |child| {
        parts = true;
        accessed = accessed || references_unlent_symbol(resolved, child, symbol);
    });
    accessed || !parts && node_references_symbol(resolved, node, symbol)
}

fn node_references_symbol(resolved: &ResolvedProgram, node: &AstNode, symbol: SymbolId) -> bool {
    let mut syntax_ids = BTreeSet::new();
    super::helpers::collect_syntax_ids(node, &mut syntax_ids);
    syntax_ids.iter().any(|syntax_id| {
        resolved
            .references_at(*syntax_id)
            .any(|reference| reference.resolved == Some(symbol))
    })
}

fn infer_generic_bindings_from_argument(
    typed: &TypedProgram,
    expected: CheckedTypeId,
    actual: CheckedTypeId,
    bindings: &mut BTreeMap<SymbolId, CheckedTypeId>,
    surface: String,
    origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    if let (Some((left, left_args)), Some((right, right_args))) = (
        nominal_aggregate(typed, expected),
        nominal_aggregate(typed, actual),
    ) {
        if left != right || left_args.len() != right_args.len() {
            return ensure_assignable(typed, expected, actual, surface, origin);
        }
        for (&formal, &given) in left_args.iter().zip(right_args) {
            infer_generic_bindings_from_argument(
                typed,
                formal,
                given,
                bindings,
                surface.clone(),
                origin.clone(),
            )?;
        }
        return Ok(());
    }
    // Nominal fast-path: if the parameter is a generic instantiation like
    // `Box[T]` and the argument is `Box[Rect]` (same base declaration), bind
    // the type parameters by unifying the arguments pairwise, BEFORE stripping
    // to the structural record (which would hide the nominal args).
    if let (
        Some(CheckedType::Declared {
            symbol: expected_symbol,
            args: expected_args,
            ..
        }),
        Some(CheckedType::Declared {
            symbol: actual_symbol,
            args: actual_args,
            ..
        }),
    ) = (
        typed.type_table().get(expected).cloned(),
        typed.type_table().get(actual).cloned(),
    ) {
        if !expected_args.is_empty()
            && expected_symbol == actual_symbol
            && expected_args.len() == actual_args.len()
        {
            for (expected_arg, actual_arg) in expected_args.iter().zip(actual_args.iter()) {
                infer_generic_bindings_from_argument(
                    typed,
                    *expected_arg,
                    *actual_arg,
                    bindings,
                    surface.clone(),
                    origin.clone(),
                )?;
            }
            return Ok(());
        }
    }

    // A borrow parameter (`item[bor]: T`) meets a borrowed argument
    // (`[bor]owner`): peel both wrappers together so the generic binds the
    // OWNER type, not the loan. Binding `bor[Boxy]` would demand conformance
    // from the loan and break constraint dispatch inside the body.
    if let (
        Some(CheckedType::Borrowed {
            inner: expected_inner,
            ..
        }),
        Some(CheckedType::Borrowed {
            inner: actual_inner,
            ..
        }),
    ) = (
        typed.type_table().get(expected).cloned(),
        typed.type_table().get(actual).cloned(),
    ) {
        return infer_generic_bindings_from_argument(
            typed,
            expected_inner,
            actual_inner,
            bindings,
            surface,
            origin,
        );
    }

    let formal_type = expected;
    let expected = apparent_type_id(typed, formal_type)?;
    let actual_apparent = apparent_type_id(typed, actual)?;

    match (
        typed.type_table().get(expected),
        typed.type_table().get(actual_apparent),
    ) {
        (
            Some(CheckedType::Declared {
                symbol,
                kind: DeclaredTypeKind::GenericParameter,
                ..
            }),
            _,
        ) => bind_generic_parameter(typed, *symbol, actual, bindings, surface, origin),
        (
            Some(CheckedType::Array {
                element_type: expected_element,
                size: expected_size,
            }),
            Some(CheckedType::Array {
                element_type: actual_element,
                size: actual_size,
            }),
        ) if expected_size == actual_size => infer_generic_bindings_from_argument(
            typed,
            *expected_element,
            *actual_element,
            bindings,
            surface,
            origin,
        ),
        (
            Some(CheckedType::Vector {
                element_type: expected_element,
            }),
            Some(CheckedType::Vector {
                element_type: actual_element,
            }),
        )
        | (
            Some(CheckedType::Sequence {
                element_type: expected_element,
            }),
            Some(CheckedType::Sequence {
                element_type: actual_element,
            }),
        )
        | (
            Some(CheckedType::Optional {
                inner: expected_element,
            }),
            Some(CheckedType::Optional {
                inner: actual_element,
            }),
        ) => infer_generic_bindings_from_argument(
            typed,
            *expected_element,
            *actual_element,
            bindings,
            surface,
            origin,
        ),
        (
            Some(CheckedType::Error {
                inner: expected_inner,
            }),
            Some(CheckedType::Error {
                inner: actual_inner,
            }),
        ) => match (expected_inner, actual_inner) {
            (Some(expected_inner), Some(actual_inner)) => infer_generic_bindings_from_argument(
                typed,
                *expected_inner,
                *actual_inner,
                bindings,
                surface,
                origin,
            ),
            (None, None) => Ok(()),
            _ => ensure_assignable(typed, formal_type, actual, surface, origin),
        },
        // An instantiated generic named type (`Box[T]`) is a structural
        // record/entry: recurse field-by-field so the concrete argument
        // (`Box[Rect]`) binds the routine's generic parameters. Without this the
        // parameter type keeps its raw `T` and the call fails to type-check.
        (
            Some(CheckedType::Record {
                fields: expected_fields,
            }),
            Some(CheckedType::Record {
                fields: actual_fields,
            }),
        ) if expected_fields.len() == actual_fields.len() => {
            let pairs = expected_fields
                .iter()
                .map(|(name, expected_field)| {
                    actual_fields
                        .get(name)
                        .map(|actual_field| (*expected_field, *actual_field))
                })
                .collect::<Option<Vec<_>>>();
            match pairs {
                Some(pairs) => {
                    for (expected_field, actual_field) in pairs {
                        infer_generic_bindings_from_argument(
                            typed,
                            expected_field,
                            actual_field,
                            bindings,
                            surface.clone(),
                            origin.clone(),
                        )?;
                    }
                    Ok(())
                }
                None => ensure_assignable(typed, formal_type, actual, surface, origin),
            }
        }
        (
            Some(CheckedType::Entry {
                variants: expected_variants,
            }),
            Some(CheckedType::Entry {
                variants: actual_variants,
            }),
        ) if expected_variants.len() == actual_variants.len() => {
            let pairs = expected_variants
                .iter()
                .map(|(name, expected_payload)| {
                    actual_variants
                        .get(name)
                        .map(|actual_payload| (*expected_payload, *actual_payload))
                })
                .collect::<Option<Vec<_>>>();
            match pairs {
                Some(pairs) => {
                    for (expected_payload, actual_payload) in pairs {
                        if let (Some(expected_payload), Some(actual_payload)) =
                            (expected_payload, actual_payload)
                        {
                            infer_generic_bindings_from_argument(
                                typed,
                                expected_payload,
                                actual_payload,
                                bindings,
                                surface.clone(),
                                origin.clone(),
                            )?;
                        }
                    }
                    Ok(())
                }
                None => ensure_assignable(typed, formal_type, actual, surface, origin),
            }
        }
        (
            Some(CheckedType::Map {
                key_type: expected_key,
                value_type: expected_value,
            }),
            Some(CheckedType::Map {
                key_type: actual_key,
                value_type: actual_value,
            }),
        ) => {
            let (expected_key, expected_value) = (*expected_key, *expected_value);
            let (actual_key, actual_value) = (*actual_key, *actual_value);
            infer_generic_bindings_from_argument(
                typed,
                expected_key,
                actual_key,
                bindings,
                surface.clone(),
                origin.clone(),
            )?;
            infer_generic_bindings_from_argument(
                typed,
                expected_value,
                actual_value,
                bindings,
                surface,
                origin,
            )
        }
        // Pointers, eventuals, owned shells, channels, and sets carry their
        // element the same way a vector does. Without these arms `ptr[T]`
        // against `ptr[int]` left T unbound and the call was refused for
        // expecting `ptr[T]`.
        (
            Some(CheckedType::Pointer {
                target: expected_target,
                shared: expected_shared,
                weak: expected_weak,
                sync: expected_sync,
                raw: expected_raw,
                mutable: expected_mutable,
            }),
            Some(CheckedType::Pointer {
                target: actual_target,
                shared,
                weak,
                sync,
                raw,
                mutable,
            }),
        ) if (
            expected_shared,
            expected_weak,
            expected_sync,
            expected_raw,
            expected_mutable,
        ) == (shared, weak, sync, raw, mutable) =>
        {
            let (expected_target, actual_target) = (*expected_target, *actual_target);
            infer_generic_bindings_from_argument(
                typed,
                expected_target,
                actual_target,
                bindings,
                surface,
                origin,
            )
        }
        (
            Some(CheckedType::Eventual {
                value_type: expected_value,
                error_type: expected_error,
            }),
            Some(CheckedType::Eventual {
                value_type: actual_value,
                error_type: actual_error,
            }),
        ) => {
            let (expected_value, actual_value) = (*expected_value, *actual_value);
            let errors = (*expected_error, *actual_error);
            infer_generic_bindings_from_argument(
                typed,
                expected_value,
                actual_value,
                bindings,
                surface.clone(),
                origin.clone(),
            )?;
            match errors {
                (Some(expected_error), Some(actual_error)) => infer_generic_bindings_from_argument(
                    typed,
                    expected_error,
                    actual_error,
                    bindings,
                    surface,
                    origin,
                ),
                (None, None) => Ok(()),
                _ => ensure_assignable(typed, formal_type, actual, surface, origin),
            }
        }
        (
            Some(CheckedType::Owned {
                inner: expected_inner,
            }),
            Some(CheckedType::Owned {
                inner: actual_inner,
            }),
        )
        | (
            Some(CheckedType::Channel {
                element_type: expected_inner,
            }),
            Some(CheckedType::Channel {
                element_type: actual_inner,
            }),
        )
        | (
            Some(CheckedType::ChannelSender {
                element_type: expected_inner,
            }),
            Some(CheckedType::ChannelSender {
                element_type: actual_inner,
            }),
        )
        | (
            Some(CheckedType::ChannelReceiver {
                element_type: expected_inner,
            }),
            Some(CheckedType::ChannelReceiver {
                element_type: actual_inner,
            }),
        ) => {
            let (expected_inner, actual_inner) = (*expected_inner, *actual_inner);
            infer_generic_bindings_from_argument(
                typed,
                expected_inner,
                actual_inner,
                bindings,
                surface,
                origin,
            )
        }
        (
            Some(CheckedType::Set {
                member_types: expected_members,
            }),
            Some(CheckedType::Set {
                member_types: actual_members,
            }),
        ) if expected_members.len() == actual_members.len() => {
            let pairs: Vec<_> = expected_members
                .iter()
                .copied()
                .zip(actual_members.iter().copied())
                .collect();
            for (expected_member, actual_member) in pairs {
                infer_generic_bindings_from_argument(
                    typed,
                    expected_member,
                    actual_member,
                    bindings,
                    surface.clone(),
                    origin.clone(),
                )?;
            }
            Ok(())
        }
        // Routine types are containers too: `fun(): T` against `fun(): int`
        // binds T. Falling through to a plain assignability check instead left
        // T unbound, and the call was then rejected for expecting `fun(): T`.
        (
            Some(CheckedType::Routine(expected_signature)),
            Some(CheckedType::Routine(actual_signature)),
        ) if expected_signature.params.len() == actual_signature.params.len()
            && (expected_signature.procedure || !actual_signature.procedure)
            && (expected_signature.env_lifetime || !actual_signature.env_lifetime)
            && expected_signature.return_type.is_some()
                == actual_signature.return_type.is_some()
            && expected_signature.error_type.is_some() == actual_signature.error_type.is_some() =>
        {
            let expected_signature = expected_signature.clone();
            let actual_signature = actual_signature.clone();
            for (expected_param, actual_param) in expected_signature
                .params
                .iter()
                .zip(actual_signature.params.iter())
            {
                infer_generic_bindings_from_argument(
                    typed,
                    *expected_param,
                    *actual_param,
                    bindings,
                    surface.clone(),
                    origin.clone(),
                )?;
            }
            if let (Some(expected_return), Some(actual_return)) =
                (expected_signature.return_type, actual_signature.return_type)
            {
                infer_generic_bindings_from_argument(
                    typed,
                    expected_return,
                    actual_return,
                    bindings,
                    surface.clone(),
                    origin.clone(),
                )?;
            }
            if let (Some(expected_error), Some(actual_error)) =
                (expected_signature.error_type, actual_signature.error_type)
            {
                infer_generic_bindings_from_argument(
                    typed,
                    expected_error,
                    actual_error,
                    bindings,
                    surface.clone(),
                    origin.clone(),
                )?;
            }
            Ok(())
        }
        _ => ensure_assignable(typed, formal_type, actual, surface, origin),
    }
}

fn bind_generic_parameter(
    typed: &TypedProgram,
    symbol: SymbolId,
    actual: CheckedTypeId,
    bindings: &mut BTreeMap<SymbolId, CheckedTypeId>,
    surface: String,
    origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    if let Some(bound) = bindings.get(&symbol).copied() {
        if ensure_assignable(typed, bound, actual, surface.clone(), origin.clone()).is_ok() {
            Ok(())
        } else if ensure_assignable(typed, actual, bound, surface.clone(), origin.clone()).is_ok() {
            bindings.insert(symbol, actual);
            Ok(())
        } else {
            ensure_assignable(typed, bound, actual, surface, origin)
        }
    } else {
        bindings.insert(symbol, actual);
        Ok(())
    }
}

/// Substitute a generic routine signature with the explicit type
/// arguments supplied at the call site via turbofish syntax
/// (`pick::[int](x)`). Runs constraint validation in the same way as
/// argument-driven inference.
fn instantiate_signature_with_explicit_type_args(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    signature: &RoutineType,
    callee: &str,
    type_args: &[fol_parser::ast::FolType],
    origin: Option<SyntaxOrigin>,
) -> Result<RoutineType, TypecheckError> {
    if signature.generic_params.is_empty() {
        return Err(match origin.clone() {
            Some(origin) => TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                format!(
                    "explicit generic type arguments supplied to '{callee}', which is not a generic routine"
                ),
                origin,
            ),
            None => TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                format!(
                    "explicit generic type arguments supplied to '{callee}', which is not a generic routine"
                ),
            ),
        });
    }
    if type_args.len() != signature.generic_params.len() {
        let message = format!(
            "explicit generic call to '{callee}' expects {} type argument(s) but got {}",
            signature.generic_params.len(),
            type_args.len()
        );
        return Err(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
        });
    }
    let mut bindings: BTreeMap<SymbolId, CheckedTypeId> = BTreeMap::new();
    for (symbol_id, type_arg) in signature.generic_params.iter().zip(type_args.iter()) {
        let lowered = crate::decls::lower_type(typed, resolved, context.scope_id, type_arg)?;
        bindings.insert(*symbol_id, lowered);
    }
    instantiate_generic_signature(typed, signature, &bindings, callee, origin)
}

fn instantiate_generic_signature(
    typed: &mut TypedProgram,
    signature: &RoutineType,
    bindings: &BTreeMap<SymbolId, CheckedTypeId>,
    callee: &str,
    origin: Option<SyntaxOrigin>,
) -> Result<RoutineType, TypecheckError> {
    if signature.generic_params.is_empty() {
        return Ok(signature.clone());
    }

    let params = signature
        .params
        .iter()
        .map(|param| substitute_generic_type(typed, *param, bindings, callee, origin.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let return_type = signature
        .return_type
        .map(|ty| substitute_generic_type(typed, ty, bindings, callee, origin.clone()))
        .transpose()?;
    let error_type = signature
        .error_type
        .map(|ty| substitute_generic_type(typed, ty, bindings, callee, origin.clone()))
        .transpose()?;
    crate::decls::validate_generic_bindings_against_constraints(
        typed,
        bindings,
        &signature.generic_constraints,
        format!("call to '{callee}'"),
        origin.clone(),
    )?;

    Ok(RoutineType {
        generic_params: Vec::new(),
        generic_constraints: BTreeMap::new(),
        param_names: signature.param_names.clone(),
        param_defaults: signature.param_defaults.clone(),
        variadic_index: signature.variadic_index,
        mutex_params: signature.mutex_params.clone(),
        params,
        return_type,
        error_type,
        env_lifetime: signature.env_lifetime,
        procedure: signature.procedure,
    })
}

fn substitute_generic_type(
    typed: &mut TypedProgram,
    type_id: CheckedTypeId,
    bindings: &BTreeMap<SymbolId, CheckedTypeId>,
    callee: &str,
    origin: Option<SyntaxOrigin>,
) -> Result<CheckedTypeId, TypecheckError> {
    let Some(checked) = typed.type_table().get(type_id).cloned() else {
        return Err(internal_error(
            "generic substitution lost a checked type",
            origin,
        ));
    };

    match checked {
        CheckedType::Declared {
            symbol,
            kind: DeclaredTypeKind::GenericParameter,
            ..
        } => bindings.get(&symbol).copied().ok_or_else(|| {
            let generic_name = typed
                .resolved()
                .symbol(symbol)
                .map(|symbol| symbol.name.as_str())
                .unwrap_or("?");
            TypecheckError::with_origin(
                TypecheckErrorKind::Unsupported,
                format!(
                    "call to '{callee}' leaves generic parameter '{generic_name}' underconstrained; inference only uses call arguments, so name the type as in '{callee}::[int](...)' or add an argument whose type mentions '{generic_name}'"
                ),
                origin.unwrap_or(SyntaxOrigin {
                    file: None,
                    line: 1,
                    column: 1,
                    length: callee.len(),
                }),
            )
        }),
        CheckedType::Array { element_type, size } => {
            let element_type =
                substitute_generic_type(typed, element_type, bindings, callee, origin)?;
            Ok(typed
                .type_table_mut()
                .intern(CheckedType::Array { element_type, size }))
        }
        CheckedType::Vector { element_type } => {
            let element_type =
                substitute_generic_type(typed, element_type, bindings, callee, origin)?;
            Ok(typed
                .type_table_mut()
                .intern(CheckedType::Vector { element_type }))
        }
        CheckedType::Sequence { element_type } => {
            let element_type =
                substitute_generic_type(typed, element_type, bindings, callee, origin)?;
            Ok(typed
                .type_table_mut()
                .intern(CheckedType::Sequence { element_type }))
        }
        CheckedType::Optional { inner } => {
            let inner = substitute_generic_type(typed, inner, bindings, callee, origin)?;
            Ok(typed.type_table_mut().intern(CheckedType::Optional { inner }))
        }
        CheckedType::Error { inner } => {
            let inner = inner
                .map(|inner| substitute_generic_type(typed, inner, bindings, callee, origin))
                .transpose()?;
            Ok(typed.type_table_mut().intern(CheckedType::Error { inner }))
        }
        CheckedType::Set { member_types } => {
            let member_types = member_types
                .into_iter()
                .map(|member_type| {
                    substitute_generic_type(typed, member_type, bindings, callee, origin.clone())
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(typed.type_table_mut().intern(CheckedType::Set { member_types }))
        }
        CheckedType::Map {
            key_type,
            value_type,
        } => {
            let key_type =
                substitute_generic_type(typed, key_type, bindings, callee, origin.clone())?;
            let value_type =
                substitute_generic_type(typed, value_type, bindings, callee, origin)?;
            Ok(typed.type_table_mut().intern(CheckedType::Map {
                key_type,
                value_type,
            }))
        }
        // An instantiated generic named type (e.g. `Box[T]`) is a structural
        // record/entry whose fields still mention the routine's generic
        // parameters. Recurse so the concrete call binding replaces them; a
        // missed field is exactly the P3 leak where a call to `wrap` returned
        // `Box[T]` instead of `Box[int]`.
        CheckedType::Record { fields } => {
            let fields = fields
                .into_iter()
                .map(|(name, field_type)| {
                    substitute_generic_type(typed, field_type, bindings, callee, origin.clone())
                        .map(|field_type| (name, field_type))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            Ok(typed.type_table_mut().intern(CheckedType::Record { fields }))
        }
        CheckedType::Entry { variants } => {
            let variants = variants
                .into_iter()
                .map(|(name, variant_type)| {
                    variant_type
                        .map(|variant_type| {
                            substitute_generic_type(
                                typed,
                                variant_type,
                                bindings,
                                callee,
                                origin.clone(),
                            )
                        })
                        .transpose()
                        .map(|variant_type| (name, variant_type))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            Ok(typed.type_table_mut().intern(CheckedType::Entry { variants }))
        }
        // A generic instantiation carries its type args nominally
        // (`Box[T]` = Declared{Box, args:[T]}). Substitute the args and
        // re-instantiate so the node keeps nominal identity AND its apparent
        // structural shape is recomputed for the concrete args — otherwise a
        // call to `wrap` returns `Box[T]` instead of `Box[int]` (the P3 leak).
        CheckedType::Declared {
            symbol,
            name,
            kind,
            args,
        } if !args.is_empty() => {
            let substituted_args = args
                .iter()
                .map(|arg| substitute_generic_type(typed, *arg, bindings, callee, origin.clone()))
                .collect::<Result<Vec<_>, _>>()?;
            let (generic_params, template) = typed
                .generic_template(symbol)
                .map_or((Vec::new(), None), |(params, shape)| (params, Some(shape)));
            let instance = typed.type_table_mut().intern(CheckedType::Declared {
                symbol,
                name,
                kind,
                args: substituted_args.clone(),
            });
            if let Some(template) = template {
                if generic_params.len() == substituted_args.len() {
                    let inner_bindings: BTreeMap<SymbolId, CheckedTypeId> = generic_params
                        .into_iter()
                        .zip(substituted_args)
                        .collect();
                    let structural = crate::decls::substitute_generic_checked_type(
                        typed,
                        template,
                        &inner_bindings,
                        origin.clone(),
                    )?;
                    if instance != structural {
                        typed.record_apparent_type_override(instance, structural);
                    }
                }
            }
            Ok(instance)
        }
        // A routine type is a container of types like any other: without this
        // the parameter stayed spelled `T` while the argument was `fun(): int`,
        // so a higher-order generic routine could not be called at all -- not
        // even with an explicit turbofish.
        CheckedType::Routine(signature) => {
            let params = signature
                .params
                .iter()
                .map(|param| substitute_generic_type(typed, *param, bindings, callee, origin.clone()))
                .collect::<Result<Vec<_>, _>>()?;
            let return_type = signature
                .return_type
                .map(|return_type| {
                    substitute_generic_type(typed, return_type, bindings, callee, origin.clone())
                })
                .transpose()?;
            let error_type = signature
                .error_type
                .map(|error_type| {
                    substitute_generic_type(typed, error_type, bindings, callee, origin.clone())
                })
                .transpose()?;
            Ok(typed
                .type_table_mut()
                .intern(CheckedType::Routine(RoutineType {
                    generic_params: Vec::new(),
                    generic_constraints: BTreeMap::new(),
                    param_names: signature.param_names.clone(),
                    param_defaults: signature.param_defaults.clone(),
                    variadic_index: signature.variadic_index,
                    mutex_params: signature.mutex_params.clone(),
                    params,
                    return_type,
                    error_type,
                    env_lifetime: signature.env_lifetime,
                    procedure: signature.procedure,
                })))
        }
        // The same fallthrough also swallowed these wrappers, so a generic
        // inside any of them survived unsubstituted.
        CheckedType::Owned { inner } => {
            let inner = substitute_generic_type(typed, inner, bindings, callee, origin.clone())?;
            Ok(typed.type_table_mut().intern(CheckedType::Owned { inner }))
        }
        CheckedType::Borrowed {
            inner,
            mutable,
            lifetime,
        } => {
            let inner = substitute_generic_type(typed, inner, bindings, callee, origin.clone())?;
            Ok(typed.type_table_mut().intern(CheckedType::Borrowed {
                inner,
                mutable,
                lifetime,
            }))
        }
        CheckedType::Channel { element_type } => {
            let element_type =
                substitute_generic_type(typed, element_type, bindings, callee, origin.clone())?;
            Ok(typed
                .type_table_mut()
                .intern(CheckedType::Channel { element_type }))
        }
        CheckedType::ChannelSender { element_type } => {
            let element_type =
                substitute_generic_type(typed, element_type, bindings, callee, origin.clone())?;
            Ok(typed
                .type_table_mut()
                .intern(CheckedType::ChannelSender { element_type }))
        }
        CheckedType::ChannelReceiver { element_type } => {
            let element_type =
                substitute_generic_type(typed, element_type, bindings, callee, origin.clone())?;
            Ok(typed
                .type_table_mut()
                .intern(CheckedType::ChannelReceiver { element_type }))
        }
        CheckedType::Pointer {
            target,
            shared,
            weak,
            sync,
            raw,
            mutable,
        } => {
            let target = substitute_generic_type(typed, target, bindings, callee, origin.clone())?;
            Ok(typed.type_table_mut().intern(CheckedType::Pointer {
                target,
                shared,
                weak,
                sync,
                raw,
                mutable,
            }))
        }
        CheckedType::Eventual {
            value_type,
            error_type,
        } => {
            let value_type =
                substitute_generic_type(typed, value_type, bindings, callee, origin.clone())?;
            let error_type = error_type
                .map(|error_type| {
                    substitute_generic_type(typed, error_type, bindings, callee, origin.clone())
                })
                .transpose()?;
            Ok(typed.type_table_mut().intern(CheckedType::Eventual {
                value_type,
                error_type,
            }))
        }
        other => Ok(typed.type_table_mut().intern(other)),
    }
}

pub(super) enum BoundCallArg<'a> {
    Explicit(&'a AstNode),
    Default,
    VariadicPack(Vec<&'a AstNode>),
    VariadicUnpack(&'a AstNode),
}

pub(super) fn bind_call_arguments<'a>(
    signature: &RoutineType,
    args: &'a [AstNode],
    callee: &str,
    origin: Option<SyntaxOrigin>,
    allow_named: bool,
    allow_defaults: bool,
) -> Result<Vec<BoundCallArg<'a>>, TypecheckError> {
    let has_named_args = args
        .iter()
        .any(|arg| matches!(arg, AstNode::NamedArgument { .. }));
    if signature.params.len() != args.len() && !has_named_args && !allow_defaults {
        return Err(call_arity_error(
            signature,
            allow_defaults,
            args.len(),
            callee,
            origin,
        ));
    }
    if args.len() < signature.params.len()
        && !has_named_args
        && signature.variadic_index.is_none()
        && signature
            .param_defaults
            .iter()
            .skip(args.len())
            .any(Option::is_none)
    {
        return Err(call_arity_error(
            signature,
            allow_defaults,
            args.len(),
            callee,
            origin,
        ));
    }

    let mut ordered_args = vec![None; signature.params.len()];
    let mut variadic_trailing = Vec::new();
    let mut next_positional = 0usize;
    let mut seen_named = false;
    let variadic_index = signature.variadic_index;

    for arg in args {
        match arg {
            AstNode::NamedArgument { name, value } => {
                if !allow_named {
                    return Err(TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        format!("named arguments are not supported for call to '{callee}'"),
                        origin.clone().unwrap_or(SyntaxOrigin {
                            file: None,
                            line: 1,
                            column: 1,
                            length: name.len(),
                        }),
                    ));
                }
                seen_named = true;
                let Some(index) = signature.param_names.iter().position(|param| param == name)
                else {
                    return Err(TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        format!(
                            "call to '{callee}' does not have a parameter named '{name}'{}",
                            super::helpers::known_names_hint(
                                name,
                                "parameters",
                                signature.param_names.clone()
                            )
                        ),
                        origin.clone().unwrap_or(SyntaxOrigin {
                            file: None,
                            line: 1,
                            column: 1,
                            length: name.len(),
                        }),
                    ));
                };
                if ordered_args[index].is_some() {
                    return Err(TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        format!("call to '{callee}' supplies parameter '{name}' more than once"),
                        origin.clone().unwrap_or(SyntaxOrigin {
                            file: None,
                            line: 1,
                            column: 1,
                            length: name.len(),
                        }),
                    ));
                }
                ordered_args[index] = Some(value.as_ref());
            }
            AstNode::Unpack { .. } => {
                let Some(index) = variadic_index else {
                    return Err(TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        "call-site unpack is only supported for variadic calls",
                        origin.clone().unwrap_or(SyntaxOrigin {
                            file: None,
                            line: 1,
                            column: 1,
                            length: 3,
                        }),
                    ));
                };
                if index + 1 != signature.params.len()
                    || ordered_args[index].is_some()
                    || !variadic_trailing.is_empty()
                {
                    return Err(TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        "call-site unpack cannot be combined with other variadic arguments",
                        origin.clone().unwrap_or(SyntaxOrigin {
                            file: None,
                            line: 1,
                            column: 1,
                            length: 3,
                        }),
                    ));
                }
                ordered_args[index] = Some(arg);
            }
            _ => {
                if seen_named {
                    return Err(TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        format!("call to '{callee}' cannot place positional arguments after named arguments"),
                        origin.clone().unwrap_or(SyntaxOrigin {
                            file: None,
                            line: 1,
                            column: 1,
                            length: callee.len(),
                        }),
                    ));
                }
                if variadic_index.is_some_and(|index| next_positional >= index) {
                    variadic_trailing.push(arg);
                    continue;
                }
                if next_positional >= ordered_args.len() {
                    return Err(call_arity_error(
                        signature,
                        allow_defaults,
                        args.len(),
                        callee,
                        origin,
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
                bound_args.push(BoundCallArg::VariadicUnpack(value.as_ref()));
            }
            Some(arg) if variadic_index == Some(index) && !variadic_trailing.is_empty() => {
                let mut packed = vec![arg];
                packed.extend(variadic_trailing.iter().skip(1).copied());
                bound_args.push(BoundCallArg::VariadicPack(packed));
            }
            Some(arg) => bound_args.push(BoundCallArg::Explicit(arg)),
            None if variadic_index == Some(index) => {
                bound_args.push(BoundCallArg::VariadicPack(Vec::new()));
            }
            None if allow_defaults
                && matches!(signature.param_defaults.get(index), Some(Some(_))) =>
            {
                bound_args.push(BoundCallArg::Default);
            }
            None => {
                let missing_name = signature
                    .param_names
                    .get(index)
                    .filter(|name| !name.is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("#{index}"));
                return Err(TypecheckError::with_origin(
                    TypecheckErrorKind::InvalidInput,
                    format!("call to '{callee}' is missing required argument '{missing_name}'"),
                    origin.unwrap_or(SyntaxOrigin {
                        file: None,
                        line: 1,
                        column: 1,
                        length: callee.len(),
                    }),
                ));
            }
        }
    }

    Ok(bound_args)
}

fn call_arity_error(
    signature: &RoutineType,
    allow_defaults: bool,
    actual: usize,
    callee: &str,
    origin: Option<SyntaxOrigin>,
) -> TypecheckError {
    let expected = signature.params.len();
    let required = signature
        .param_defaults
        .iter()
        .take(expected)
        .rposition(Option::is_none)
        .map_or(0, |last| last + 1);
    let expected = if allow_defaults && !signature.param_defaults.is_empty() && required < expected
    {
        format!("{required} to {expected}")
    } else {
        expected.to_string()
    };
    TypecheckError::with_origin(
        TypecheckErrorKind::InvalidInput,
        format!("call to '{callee}' expects {expected} args but got {actual}"),
        origin.unwrap_or(SyntaxOrigin {
            file: None,
            line: 1,
            column: 1,
            length: callee.len(),
        }),
    )
}

pub(crate) fn type_for_reference(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    reference_id: ReferenceId,
    origin: Option<SyntaxOrigin>,
) -> Result<TypedExpr, TypecheckError> {
    let reference = resolved.reference(reference_id).ok_or_else(|| {
        TypecheckError::with_origin(
            TypecheckErrorKind::InvalidInput,
            "resolved reference disappeared before typechecking",
            origin.clone().unwrap_or(SyntaxOrigin {
                file: None,
                line: 1,
                column: 1,
                length: 1,
            }),
        )
    })?;
    let symbol_id = reference.resolved.ok_or_else(|| {
        TypecheckError::with_origin(
            TypecheckErrorKind::InvalidInput,
            "resolved reference lost its target symbol",
            origin.clone().unwrap_or(SyntaxOrigin {
                file: None,
                line: 1,
                column: 1,
                length: 1,
            }),
        )
    })?;
    let type_id = symbol_type(typed, resolved, symbol_id, origin.clone())?;
    if let Some(CheckedType::Routine(signature)) = typed.type_table().get(type_id) {
        let symbol_name = resolved
            .symbol(symbol_id)
            .map(|symbol| symbol.name.as_str())
            .unwrap_or("<routine>");
        if !signature.generic_params.is_empty() {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::Unsupported,
                format!(
                    "generic routine '{symbol_name}' cannot be used as a plain routine value; call it directly instead"
                ),
                origin.clone().unwrap_or(SyntaxOrigin {
                    file: None,
                    line: 1,
                    column: 1,
                    length: 1,
                }),
            ));
        }
        if !signature.mutex_params.is_empty() {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::Unsupported,
                format!(
                    "routine '{symbol_name}' with mux[T] parameters cannot be used as a plain routine value; call it directly instead"
                ),
                origin.clone().unwrap_or(SyntaxOrigin {
                    file: None,
                    line: 1,
                    column: 1,
                    length: 1,
                }),
            ));
        }
    }
    let typed_reference = typed.typed_reference_mut(reference_id).ok_or_else(|| {
        TypecheckError::with_origin(
            TypecheckErrorKind::Internal,
            "typed reference table lost a resolved reference",
            origin.unwrap_or(SyntaxOrigin {
                file: None,
                line: 1,
                column: 1,
                length: 1,
            }),
        )
    })?;
    typed_reference.resolved_type = Some(type_id);
    Ok(TypedExpr::value(type_id))
}

pub(crate) fn symbol_type(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    symbol_id: SymbolId,
    origin: Option<SyntaxOrigin>,
) -> Result<crate::CheckedTypeId, TypecheckError> {
    if let Some(type_id) = typed
        .typed_symbol(symbol_id)
        .and_then(|symbol| symbol.declared_type)
    {
        return Ok(type_id);
    }

    let fallback_origin = origin.unwrap_or(SyntaxOrigin {
        file: None,
        line: 1,
        column: 1,
        length: 1,
    });
    if let Some(symbol) = resolved.symbol(symbol_id) {
        if typed.is_erased_symbol(symbol_id) {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::GhostInExec,
                format!(
                    "exec code names '{}', a ghost or proof declaration that is erased before lowering",
                    symbol.name
                ),
                fallback_origin,
            ));
        }
        if symbol.mounted_from.is_some() {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::Unsupported,
                format!(
                    "imported symbol '{}' requires workspace-aware typechecking; a single package cannot see it",
                    symbol.name
                ),
                fallback_origin,
            ));
        }
        if matches!(
            symbol.kind,
            SymbolKind::ValueBinding | SymbolKind::LabelBinding | SymbolKind::DestructureBinding
        ) {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                format!(
                    "binding '{}' needs a declared type or an inferable initializer",
                    symbol.name
                ),
                symbol.origin.clone().unwrap_or(fallback_origin),
            ));
        }
    }

    if let Some(symbol) = resolved.symbol(symbol_id) {
        let described = match symbol.kind {
            SymbolKind::ImportAlias => Some("an imported package"),
            _ => None,
        };
        if let Some(described) = described {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::InvalidInput,
                format!("'{}' is {described}, not a value", symbol.name),
                fallback_origin,
            ));
        }
    }

    Err(TypecheckError::with_origin(
        TypecheckErrorKind::InvalidInput,
        format!(
            "resolved symbol {} does not have a lowered type yet",
            symbol_id.0
        ),
        fallback_origin,
    ))
}

/// Whether any part of a routine signature still names a generic parameter.
/// Used to fence off imported generic routines, whose translated signatures
/// carry the parameter types but not the generic parameter list needed to
/// instantiate them.
fn signature_mentions_generic_param(typed: &TypedProgram, signature: &RoutineType) -> bool {
    signature
        .params
        .iter()
        .copied()
        .chain(signature.return_type)
        .chain(signature.error_type)
        .any(|type_id| crate::decls::checked_type_contains_generic_param(typed, type_id))
}
