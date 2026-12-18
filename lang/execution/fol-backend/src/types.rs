use crate::{
    mangle_package_module_name, mangle_type_name, sanitize_backend_ident, BackendError,
    BackendErrorKind, BackendResult,
};
use fol_lower::{
    LoweredBuiltinType, LoweredType, LoweredTypeDecl, LoweredTypeDeclKind, LoweredTypeId,
    LoweredTypeTable, LoweredVariantLayout, LoweredWorkspace,
};
use fol_resolver::PackageIdentity;
use fol_types::{FloatWidth, IntWidth};

pub fn render_rust_type(
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
) -> BackendResult<String> {
    render_rust_type_in_workspace(None, type_table, type_id)
}

pub fn render_rust_type_in_workspace(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
) -> BackendResult<String> {
    let Some(ty) = type_table.get(type_id) else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("lowered type {:?} is missing from the type table", type_id),
        ));
    };

    match ty {
        LoweredType::Builtin(LoweredBuiltinType::Str) => Ok("rt_model::FolStr".to_string()),
        LoweredType::Builtin(builtin) => Ok(render_builtin_type(*builtin)?.to_string()),
        // Every domain renders as the same runtime handle. The domains are
        // kept apart by FOL's own type checking, which has already run; giving
        // each one a distinct Rust newtype would add generated code that proves
        // nothing the frontend has not already proved.
        LoweredType::ForeignHandle { .. } => Ok("rt::FolHandle".to_string()),
        // FOL's own struct for an imported record, emitted from the
        // declaration lowering synthesized for it. Found by runtime type
        // rather than by symbol, because the mounted symbol belongs to the
        // synthetic import namespace rather than to any package here.
        LoweredType::ForeignRecord { name, .. } => {
            let workspace = workspace.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "imported records require workspace context",
                )
            })?;
            let (package, declaration) = workspace
                .packages()
                .find_map(|package| {
                    package
                        .type_decls
                        .values()
                        .find(|decl| decl.runtime_type == type_id)
                        .map(|decl| (&package.identity, decl))
                })
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("imported record '{name}' has no emitted declaration"),
                    )
                })?;
            Ok(format!(
                "{}::{}",
                render_namespace_module_path(workspace, package, declaration.source_unit_id)?,
                mangle_type_name(package, declaration.runtime_type, &declaration.name)
            ))
        }
        LoweredType::GenericParameter { name } => {
            Ok(crate::mangle::sanitize_generic_param_name(name))
        }
        LoweredType::Named {
            package, symbol, ..
        } => {
            let workspace = workspace.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "named lowered types require workspace context",
                )
            })?;
            let declaration = workspace
                .package(package)
                .and_then(|package| package.type_decls.get(symbol))
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "named lowered type lost its declaration",
                    )
                })?;
            Ok(format!(
                "{}::{}",
                render_namespace_module_path(workspace, package, declaration.source_unit_id)?,
                mangle_type_name(package, declaration.runtime_type, &declaration.name)
            ))
        }
        LoweredType::Owned { inner } => Ok(format!(
            "Box<{}>",
            render_rust_type_in_workspace(workspace, type_table, *inner)?
        )),
        LoweredType::Borrowed { inner, mutable } => Ok(format!(
            "&{}{}",
            if *mutable { "mut " } else { "" },
            render_rust_type_in_workspace(workspace, type_table, *inner)?
        )),
        // A raw pointer is a foreign address token: the address itself, with
        // no ownership. Nothing in FOL dereferences one -- an imported record
        // carries it at its offset, and a provider hands one back to be handed
        // on -- so its Rust representation is the bare address.
        LoweredType::Pointer { raw: true, .. } => Ok("*mut core::ffi::c_void".to_string()),
        LoweredType::Pointer {
            target,
            shared,
            weak,
            sync,
            ..
        } => Ok(format!(
            "{}<{}>",
            if *weak && *sync {
                "std::sync::Weak"
            } else if *weak {
                "std::rc::Weak"
            } else if *shared && *sync {
                "std::sync::Arc"
            } else if *shared {
                "std::rc::Rc"
            } else {
                "Box"
            },
            render_rust_type_in_workspace(workspace, type_table, *target)?
        )),
        LoweredType::Array {
            element_type,
            size: Some(size),
        } => Ok(format!(
            "rt::FolArray<{}, {size}>",
            render_rust_type_in_workspace(workspace, type_table, *element_type)?
        )),
        LoweredType::Array { size: None, .. } => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "unsized arrays are not supported; use vec[] for dynamic collections",
        )),
        LoweredType::Vector { element_type } => Ok(format!(
            "rt_model::FolVec<{}>",
            render_rust_type_in_workspace(workspace, type_table, *element_type)?
        )),
        LoweredType::Sequence { element_type } => Ok(format!(
            "rt_model::FolSeq<{}>",
            render_rust_type_in_workspace(workspace, type_table, *element_type)?
        )),
        LoweredType::Channel { element_type } => Ok(format!(
            "rt::FolChannel<{}>",
            render_rust_type_in_workspace(workspace, type_table, *element_type)?
        )),
        LoweredType::ChannelSender { element_type } => Ok(format!(
            "rt::FolSender<{}>",
            render_rust_type_in_workspace(workspace, type_table, *element_type)?
        )),
        LoweredType::ChannelReceiver { element_type } => Ok(format!(
            "rt::FolReceiver<{}>",
            render_rust_type_in_workspace(workspace, type_table, *element_type)?
        )),
        LoweredType::Eventual {
            value_type,
            error_type,
        } => {
            let value_type = render_rust_type_in_workspace(workspace, type_table, *value_type)?;
            let payload = match error_type {
                Some(error_type) => format!(
                    "rt::FolRecover<{value_type}, {}>",
                    render_recover_error_type(
                        workspace,
                        type_table,
                        *error_type,
                        fol_types::TargetExecution::Hosted,
                    )?
                ),
                None => value_type,
            };
            Ok(format!("rt::FolEventual<{payload}>"))
        }
        LoweredType::Set { member_types } => match member_types.as_slice() {
            [member_type] => Ok(format!(
                "rt_model::FolSet<{}>",
                render_rust_type_in_workspace(workspace, type_table, *member_type)?
            )),
            _ => Err(BackendError::new(
                BackendErrorKind::Unsupported,
                "heterogeneous sets are not supported; sets must have a single member type",
            )),
        },
        LoweredType::Map {
            key_type,
            value_type,
        } => Ok(format!(
            "rt_model::FolMap<{}, {}>",
            render_rust_type_in_workspace(workspace, type_table, *key_type)?,
            render_rust_type_in_workspace(workspace, type_table, *value_type)?
        )),
        LoweredType::Relation { columns } => Ok(format!(
            "fol_runtime::logic::Relation<{}>",
            render_relation_tuple_type(workspace, type_table, columns)?
        )),
        LoweredType::Optional { inner } => Ok(format!(
            "rt::FolOption<{}>",
            render_rust_type_in_workspace(workspace, type_table, *inner)?
        )),
        LoweredType::Error { inner } => Ok(match inner {
            Some(inner) => format!(
                "rt::FolError<{}>",
                render_rust_type_in_workspace(workspace, type_table, *inner)?
            ),
            None => "rt::FolError<()>".to_string(),
        }),
        LoweredType::Record { .. } | LoweredType::Entry { .. } => {
            render_named_runtime_type(workspace, type_id)
        }
        LoweredType::Routine(routine_type) => {
            let rendered_params = routine_type
                .params
                .iter()
                .map(|param| render_rust_type_in_workspace(workspace, type_table, *param))
                .collect::<BackendResult<Vec<_>>>()?
                .join(", ");
            let return_section = match (routine_type.return_type, routine_type.error_type) {
                (Some(ret), Some(err)) => format!(
                    " -> rt::FolRecover<{}, {}>",
                    render_rust_type_in_workspace(workspace, type_table, ret)?,
                    render_recover_error_type(
                        workspace,
                        type_table,
                        err,
                        fol_types::TargetExecution::Hosted,
                    )?
                ),
                (Some(ret), None) => format!(
                    " -> {}",
                    render_rust_type_in_workspace(workspace, type_table, ret)?
                ),
                (None, _) => String::new(),
            };
            // Routine values are environment-capable closures: a shared handle
            // to a callable. A plain named-routine reference wraps its fn item;
            // an anonymous routine with captures wraps a real closure.
            Ok(format!(
                "std::rc::Rc<dyn Fn({rendered_params}){return_section}>"
            ))
        }
    }
}

/// The Rust tuple a relation stores: `()` without columns, the column type for
/// one, a tuple for several.
pub fn render_relation_tuple_type(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    columns: &[LoweredTypeId],
) -> BackendResult<String> {
    let rendered = columns
        .iter()
        .map(|column| render_rust_type_in_workspace(workspace, type_table, *column))
        .collect::<BackendResult<Vec<_>>>()?;
    Ok(match rendered.as_slice() {
        [single] => single.clone(),
        _ => format!("({})", rendered.join(", ")),
    })
}

/// Whether a value of `type_id` transitively matches `matches`, resolving
/// nominal `Named` fields through the workspace's type declarations (with cycle
/// detection). Unlike `type_contains`, this crosses `Named` boundaries: a derive
/// bound on an aggregate propagates through shared/box pointers and named
/// fields to the concrete types they reference, so equality/`Eq`-blocking
/// members (weak pointers, floats, routines) must be seen transitively.
fn type_transitively_contains(
    workspace: &LoweredWorkspace,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
    matches: &dyn Fn(&LoweredType) -> bool,
    visited: &mut std::collections::BTreeSet<fol_resolver::SymbolId>,
) -> bool {
    let Some(ty) = type_table.get(type_id) else {
        return false;
    };
    if matches(ty) {
        return true;
    }
    match ty {
        // A C record's fields are C types, so no FOL shape is reachable inside.
        LoweredType::ForeignRecord { .. } => false,
        LoweredType::Pointer { target: inner, .. }
        | LoweredType::Owned { inner }
        | LoweredType::Borrowed { inner, .. }
        | LoweredType::Optional { inner }
        | LoweredType::Array {
            element_type: inner,
            ..
        }
        | LoweredType::Vector {
            element_type: inner,
        }
        | LoweredType::Sequence {
            element_type: inner,
        }
        | LoweredType::Channel {
            element_type: inner,
        }
        | LoweredType::ChannelSender {
            element_type: inner,
        }
        | LoweredType::ChannelReceiver {
            element_type: inner,
        } => type_transitively_contains(workspace, type_table, *inner, matches, visited),
        LoweredType::Set { member_types }
        | LoweredType::Relation {
            columns: member_types,
        } => member_types.iter().any(|member| {
            type_transitively_contains(workspace, type_table, *member, matches, visited)
        }),
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            type_transitively_contains(workspace, type_table, *key_type, matches, visited)
                || type_transitively_contains(workspace, type_table, *value_type, matches, visited)
        }
        LoweredType::Error { inner } => inner.is_some_and(|inner| {
            type_transitively_contains(workspace, type_table, inner, matches, visited)
        }),
        LoweredType::Eventual {
            value_type,
            error_type,
        } => {
            type_transitively_contains(workspace, type_table, *value_type, matches, visited)
                || error_type.is_some_and(|error_type| {
                    type_transitively_contains(workspace, type_table, error_type, matches, visited)
                })
        }
        LoweredType::Record { fields, .. } => fields.values().any(|field| {
            type_transitively_contains(workspace, type_table, *field, matches, visited)
        }),
        LoweredType::Entry { variants } => variants.values().flatten().any(|payload| {
            type_transitively_contains(workspace, type_table, *payload, matches, visited)
        }),
        LoweredType::Named {
            package, symbol, ..
        } => {
            // Break cycles: a nominal type reached twice adds nothing new.
            if !visited.insert(*symbol) {
                return false;
            }
            let Some(type_decl) = workspace
                .package(package)
                .and_then(|pkg| pkg.type_decls.get(symbol))
            else {
                return false;
            };
            match &type_decl.kind {
                LoweredTypeDeclKind::Alias { target_type } => type_transitively_contains(
                    workspace,
                    type_table,
                    *target_type,
                    matches,
                    visited,
                ),
                LoweredTypeDeclKind::Record { fields } => fields.iter().any(|field| {
                    type_transitively_contains(
                        workspace,
                        type_table,
                        field.type_id,
                        matches,
                        visited,
                    )
                }),
                LoweredTypeDeclKind::Entry { variants } => variants
                    .iter()
                    .filter_map(|variant| variant.payload_type)
                    .any(|payload| {
                        type_transitively_contains(workspace, type_table, payload, matches, visited)
                    }),
            }
        }
        // An opaque handle has no inner type to recurse into.
        LoweredType::ForeignHandle { .. }
        | LoweredType::Builtin(_)
        | LoweredType::GenericParameter { .. }
        | LoweredType::Routine(_) => false,
    }
}

/// How a routine-valued field or variant payload prints: a closure handle has
/// no printable contents.
const ROUTINE_ECHO_PLACEHOLDER: &str = "<routine>";

/// Whether a value of `type_id` reaches a routine value (`Rc<dyn Fn>`), which
/// implements neither `Default`, `Debug`, `PartialEq` nor `FolEchoFormat`.
pub fn type_transitively_contains_routine(
    workspace: &LoweredWorkspace,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
) -> bool {
    type_transitively_contains(
        workspace,
        type_table,
        type_id,
        &|ty| matches!(ty, LoweredType::Routine(_)),
        &mut std::collections::BTreeSet::new(),
    )
}

/// Whether the type reaches a fixed array Rust cannot derive `Default` for.
///
/// `impl Default` on `[T; N]` stops at N = 32 in std, so `arr[int, 40]` — an
/// emulator's RAM, a token table, a board — compiles until codegen and then
/// fails with an unsatisfied trait bound. Every site that would rely on the
/// derive has to build the value explicitly instead.
pub fn type_transitively_contains_underivable_array(
    workspace: &LoweredWorkspace,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
) -> bool {
    const RUST_ARRAY_DEFAULT_LIMIT: usize = 32;
    type_transitively_contains(
        workspace,
        type_table,
        type_id,
        &|ty| {
            matches!(
                ty,
                LoweredType::Array { size: Some(size), .. } if *size > RUST_ARRAY_DEFAULT_LIMIT
            )
        },
        &mut std::collections::BTreeSet::new(),
    )
}

pub fn should_box_recover_error(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    error_type: LoweredTypeId,
    execution: fol_types::TargetExecution,
) -> bool {
    if execution != fol_types::TargetExecution::Hosted {
        return false;
    }
    let Some(ws) = workspace else {
        return false;
    };
    let is_aggregate = resolve_is_record_or_entry(ws, type_table, error_type);
    if !is_aggregate || type_is_copy(workspace, type_table, error_type) {
        return false;
    }
    type_transitively_contains(
        ws,
        type_table,
        error_type,
        &|ty| {
            matches!(
                ty,
                LoweredType::Builtin(LoweredBuiltinType::Str)
                    | LoweredType::Vector { .. }
                    | LoweredType::Sequence { .. }
                    | LoweredType::Set { .. }
                    | LoweredType::Map { .. }
                    | LoweredType::Owned { .. }
                    | LoweredType::Pointer { raw: false, .. }
            )
        },
        &mut std::collections::BTreeSet::new(),
    )
}

fn resolve_is_record_or_entry(
    workspace: &LoweredWorkspace,
    type_table: &LoweredTypeTable,
    mut type_id: LoweredTypeId,
) -> bool {
    for _ in 0..8 {
        match type_table.get(type_id) {
            Some(LoweredType::Record { .. } | LoweredType::Entry { .. }) => return true,
            Some(LoweredType::Named {
                package, symbol, ..
            }) => {
                let Some(decl) = workspace
                    .package(package)
                    .and_then(|pkg| pkg.type_decls.get(symbol))
                else {
                    return false;
                };
                match &decl.kind {
                    LoweredTypeDeclKind::Record { .. } | LoweredTypeDeclKind::Entry { .. } => {
                        return true;
                    }
                    LoweredTypeDeclKind::Alias { target_type } => {
                        type_id = *target_type;
                    }
                }
            }
            _ => return false,
        }
    }
    false
}

pub fn render_recover_error_type(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    error_type: LoweredTypeId,
    execution: fol_types::TargetExecution,
) -> BackendResult<String> {
    let rendered = render_rust_type_in_workspace(workspace, type_table, error_type)?;
    if should_box_recover_error(workspace, type_table, error_type, execution) {
        Ok(format!("Box<{rendered}>"))
    } else {
        Ok(rendered)
    }
}

pub fn type_is_copy(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
) -> bool {
    if let Some(ws) = workspace {
        if let Some(cached) = ws.cached_type_is_copy(type_id) {
            return cached;
        }
    }
    let mut visited = std::collections::HashSet::new();
    let mut memo = std::collections::HashMap::new();
    let result = type_is_copy_inner(workspace, type_table, type_id, &mut visited, &mut memo);
    if let Some(ws) = workspace {
        ws.cache_type_is_copy(type_id, result);
    }
    result
}

fn type_is_copy_inner(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
    visiting: &mut std::collections::HashSet<LoweredTypeId>,
    memo: &mut std::collections::HashMap<LoweredTypeId, bool>,
) -> bool {
    if let Some(&cached) = memo.get(&type_id) {
        return cached;
    }
    if let Some(ws) = workspace {
        if let Some(cached) = ws.cached_type_is_copy(type_id) {
            memo.insert(type_id, cached);
            return cached;
        }
    }
    if !visiting.insert(type_id) {
        return false;
    }
    let result = match type_table.get(type_id) {
        Some(LoweredType::Builtin(
            LoweredBuiltinType::Int(_)
            | LoweredBuiltinType::Float(_)
            | LoweredBuiltinType::Bool
            | LoweredBuiltinType::Char(_)
            | LoweredBuiltinType::Never,
        )) => true,
        Some(LoweredType::Pointer { raw: true, .. }) => true,
        Some(LoweredType::Borrowed { mutable: false, .. }) => true,
        Some(LoweredType::Optional { inner }) => {
            type_is_copy_inner(workspace, type_table, *inner, visiting, memo)
        }
        Some(LoweredType::Error { inner }) => inner
            .is_none_or(|inner| type_is_copy_inner(workspace, type_table, inner, visiting, memo)),
        Some(LoweredType::Array {
            element_type,
            size: Some(_),
        }) => type_is_copy_inner(workspace, type_table, *element_type, visiting, memo),
        Some(LoweredType::Record {
            fields, finalized, ..
        }) => {
            !*finalized
                && fields
                    .values()
                    .all(|field| type_is_copy_inner(workspace, type_table, *field, visiting, memo))
        }
        Some(LoweredType::Entry { variants }) => variants
            .values()
            .flatten()
            .all(|payload| type_is_copy_inner(workspace, type_table, *payload, visiting, memo)),
        Some(LoweredType::ForeignRecord { .. }) => workspace
            .and_then(|ws| ws.foreign_record_decl(type_id))
            .is_some_and(|decl| match &decl.kind {
                LoweredTypeDeclKind::Record { fields } => fields.iter().all(|field| {
                    type_is_copy_inner(workspace, type_table, field.type_id, visiting, memo)
                }),
                _ => false,
            }),
        Some(LoweredType::Named {
            package, symbol, ..
        }) => workspace
            .and_then(|ws| ws.package(package))
            .and_then(|pkg| pkg.type_decls.get(symbol))
            .is_some_and(|decl| {
                if type_table.moves_on_transfer(decl.runtime_type) {
                    return false;
                }
                match &decl.kind {
                    LoweredTypeDeclKind::Alias { target_type } => {
                        type_is_copy_inner(workspace, type_table, *target_type, visiting, memo)
                    }
                    LoweredTypeDeclKind::Record { fields } => fields.iter().all(|field| {
                        type_is_copy_inner(workspace, type_table, field.type_id, visiting, memo)
                    }),
                    LoweredTypeDeclKind::Entry { variants } => variants
                        .iter()
                        .filter_map(|variant| variant.payload_type)
                        .all(|payload| {
                            type_is_copy_inner(workspace, type_table, payload, visiting, memo)
                        }),
                }
            }),
        _ => false,
    };
    visiting.remove(&type_id);
    memo.insert(type_id, result);
    result
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TypeTraitFlags {
    pub has_float: bool,
    pub has_routine: bool,
    pub has_weak: bool,
    pub has_sender: bool,
    pub has_underivable_array: bool,
    pub has_foreign_handle: bool,
    pub has_non_clone_concurrency: bool,
    pub has_raw_pointer: bool,
    pub has_non_clone: bool,
}

impl TypeTraitFlags {
    fn merge(&mut self, other: Self) {
        self.has_float |= other.has_float;
        self.has_routine |= other.has_routine;
        self.has_weak |= other.has_weak;
        self.has_sender |= other.has_sender;
        self.has_underivable_array |= other.has_underivable_array;
        self.has_foreign_handle |= other.has_foreign_handle;
        self.has_non_clone_concurrency |= other.has_non_clone_concurrency;
        self.has_raw_pointer |= other.has_raw_pointer;
        self.has_non_clone |= other.has_non_clone;
    }
}

pub(crate) struct TypeRenderCache {
    asm_used_records: std::collections::BTreeSet<LoweredTypeId>,
    trait_flags: std::collections::HashMap<LoweredTypeId, TypeTraitFlags>,
}

impl TypeRenderCache {
    pub(crate) fn new(workspace: &LoweredWorkspace) -> Self {
        let asm_used_records = collect_asm_used_records(workspace);
        Self {
            asm_used_records,
            trait_flags: std::collections::HashMap::new(),
        }
    }

    pub(crate) fn for_trait_flags() -> Self {
        Self {
            asm_used_records: std::collections::BTreeSet::new(),
            trait_flags: std::collections::HashMap::new(),
        }
    }

    pub(crate) fn record_used_in_asm(&self, runtime_type: LoweredTypeId) -> bool {
        self.asm_used_records.contains(&runtime_type)
    }

    pub(crate) fn flags_for(
        &mut self,
        workspace: &LoweredWorkspace,
        type_table: &LoweredTypeTable,
        type_id: LoweredTypeId,
    ) -> TypeTraitFlags {
        if let Some(&cached) = self.trait_flags.get(&type_id) {
            return cached;
        }
        let mut visiting = std::collections::BTreeSet::new();
        let (flags, hit_cycle) = self.compute_flags(workspace, type_table, type_id, &mut visiting);
        if !hit_cycle {
            self.trait_flags.insert(type_id, flags);
        }
        flags
    }

    fn compute_flags(
        &mut self,
        workspace: &LoweredWorkspace,
        type_table: &LoweredTypeTable,
        type_id: LoweredTypeId,
        visiting: &mut std::collections::BTreeSet<LoweredTypeId>,
    ) -> (TypeTraitFlags, bool) {
        if let Some(&cached) = self.trait_flags.get(&type_id) {
            return (cached, false);
        }
        if !visiting.insert(type_id) {
            return (TypeTraitFlags::default(), true);
        }
        let Some(ty) = type_table.get(type_id) else {
            visiting.remove(&type_id);
            return (TypeTraitFlags::default(), false);
        };
        let mut flags = TypeTraitFlags::default();
        let mut hit_cycle = false;
        match ty {
            LoweredType::Builtin(LoweredBuiltinType::Float(_)) => flags.has_float = true,
            LoweredType::Routine(_) => flags.has_routine = true,
            LoweredType::ChannelSender { .. } => flags.has_sender = true,
            LoweredType::ForeignHandle { .. } => {
                flags.has_foreign_handle = true;
                flags.has_non_clone = true;
            }
            LoweredType::Channel { .. }
            | LoweredType::ChannelReceiver { .. }
            | LoweredType::Eventual { .. } => {
                flags.has_non_clone_concurrency = true;
                flags.has_non_clone = true;
            }
            LoweredType::Pointer { raw: true, .. } => {
                flags.has_raw_pointer = true;
            }
            LoweredType::Pointer {
                weak: true, target, ..
            } => {
                flags.has_weak = true;
                let (mut child, cyc) = self.compute_flags(workspace, type_table, *target, visiting);
                child.has_non_clone = false;
                flags.merge(child);
                hit_cycle |= cyc;
            }
            LoweredType::Pointer {
                shared: true,
                target,
                ..
            } => {
                let (mut child, cyc) = self.compute_flags(workspace, type_table, *target, visiting);
                child.has_non_clone = false;
                flags.merge(child);
                hit_cycle |= cyc;
            }
            LoweredType::Pointer { target, .. } => {
                let (child, cyc) = self.compute_flags(workspace, type_table, *target, visiting);
                flags.merge(child);
                hit_cycle |= cyc;
            }
            LoweredType::Array { element_type, size } => {
                if size.is_some_and(|n| n > 32) {
                    flags.has_underivable_array = true;
                }
                let (child, cyc) =
                    self.compute_flags(workspace, type_table, *element_type, visiting);
                flags.merge(child);
                hit_cycle |= cyc;
            }
            LoweredType::Vector { element_type } | LoweredType::Sequence { element_type } => {
                let (child, cyc) =
                    self.compute_flags(workspace, type_table, *element_type, visiting);
                flags.merge(child);
                hit_cycle |= cyc;
            }
            LoweredType::Optional { inner } | LoweredType::Owned { inner } => {
                let (child, cyc) = self.compute_flags(workspace, type_table, *inner, visiting);
                flags.merge(child);
                hit_cycle |= cyc;
            }
            LoweredType::Borrowed { inner, mutable } => {
                let (mut child, cyc) = self.compute_flags(workspace, type_table, *inner, visiting);
                child.has_non_clone = *mutable;
                flags.merge(child);
                hit_cycle |= cyc;
            }
            LoweredType::Error { inner: Some(inner) } => {
                let (child, cyc) = self.compute_flags(workspace, type_table, *inner, visiting);
                flags.merge(child);
                hit_cycle |= cyc;
            }
            LoweredType::Map {
                key_type,
                value_type,
            } => {
                let (k, ck) = self.compute_flags(workspace, type_table, *key_type, visiting);
                let (v, cv) = self.compute_flags(workspace, type_table, *value_type, visiting);
                flags.merge(k);
                flags.merge(v);
                hit_cycle |= ck | cv;
            }
            LoweredType::Set { member_types }
            | LoweredType::Relation {
                columns: member_types,
            } => {
                for &m in member_types {
                    let (child, cyc) = self.compute_flags(workspace, type_table, m, visiting);
                    flags.merge(child);
                    hit_cycle |= cyc;
                }
            }
            LoweredType::Record { fields, .. } => {
                for &fid in fields.values() {
                    let (child, cyc) = self.compute_flags(workspace, type_table, fid, visiting);
                    flags.merge(child);
                    hit_cycle |= cyc;
                }
            }
            LoweredType::Entry { variants } => {
                for payload in variants.values().flatten() {
                    let (child, cyc) =
                        self.compute_flags(workspace, type_table, *payload, visiting);
                    flags.merge(child);
                    hit_cycle |= cyc;
                }
            }
            LoweredType::ForeignRecord { .. } => {
                if let Some(decl) = workspace.foreign_record_decl(type_id) {
                    if let LoweredTypeDeclKind::Record { fields } = &decl.kind {
                        for field in fields {
                            let (child, cyc) =
                                self.compute_flags(workspace, type_table, field.type_id, visiting);
                            flags.merge(child);
                            hit_cycle |= cyc;
                        }
                    }
                }
            }
            LoweredType::Named {
                package, symbol, ..
            } => {
                if let Some(decl) = workspace
                    .package(package)
                    .and_then(|pkg| pkg.type_decls.get(symbol))
                {
                    match &decl.kind {
                        LoweredTypeDeclKind::Alias { target_type } => {
                            let (child, cyc) =
                                self.compute_flags(workspace, type_table, *target_type, visiting);
                            flags.merge(child);
                            hit_cycle |= cyc;
                        }
                        LoweredTypeDeclKind::Record { fields } => {
                            for field in fields {
                                let (child, cyc) = self.compute_flags(
                                    workspace,
                                    type_table,
                                    field.type_id,
                                    visiting,
                                );
                                flags.merge(child);
                                hit_cycle |= cyc;
                            }
                        }
                        LoweredTypeDeclKind::Entry { variants } => {
                            for variant in variants {
                                if let Some(payload) = variant.payload_type {
                                    let (child, cyc) = self
                                        .compute_flags(workspace, type_table, payload, visiting);
                                    flags.merge(child);
                                    hit_cycle |= cyc;
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        visiting.remove(&type_id);
        if !hit_cycle {
            self.trait_flags.insert(type_id, flags);
        }
        (flags, hit_cycle)
    }
}

fn collect_mentioned_types(
    type_table: &LoweredTypeTable,
    id: LoweredTypeId,
    out: &mut std::collections::BTreeSet<LoweredTypeId>,
) {
    if !out.insert(id) {
        return;
    }
    match type_table.get(id) {
        Some(LoweredType::Borrowed { inner, .. })
        | Some(LoweredType::Owned { inner })
        | Some(LoweredType::Vector {
            element_type: inner,
        })
        | Some(LoweredType::Array {
            element_type: inner,
            ..
        }) => collect_mentioned_types(type_table, *inner, out),
        Some(LoweredType::Record { fields, .. }) => {
            for &fid in fields.values() {
                collect_mentioned_types(type_table, fid, out);
            }
        }
        _ => {}
    }
}

fn collect_asm_used_records(
    workspace: &LoweredWorkspace,
) -> std::collections::BTreeSet<LoweredTypeId> {
    let type_table = workspace.type_table();
    let mut asm_routine_ids = std::collections::HashSet::new();
    let mut asm_bodies = Vec::new();
    let mut mentioned = std::collections::BTreeSet::new();
    for pkg in workspace.packages() {
        for routine in pkg.routine_decls.values() {
            let Some(spec) = &routine.asm_spec else {
                continue;
            };
            asm_routine_ids.insert(routine.id);
            for arm in &spec.arms {
                asm_bodies.push(arm.body.as_str());
            }
            if let Some(sig_id) = routine.signature {
                if let Some(LoweredType::Routine(sig)) = type_table.get(sig_id) {
                    for &pid in &sig.params {
                        collect_mentioned_types(type_table, pid, &mut mentioned);
                    }
                }
            }
        }
    }
    if asm_routine_ids.is_empty() {
        return mentioned;
    }
    for pkg in workspace.packages() {
        for routine in pkg.routine_decls.values() {
            for instr in routine.instructions.iter() {
                if let fol_lower::LoweredInstrKind::Call { callee, args, .. } = &instr.kind {
                    if asm_routine_ids.contains(callee) {
                        for &arg_local in args {
                            if let Some(lty) = routine
                                .locals
                                .get(arg_local)
                                .and_then(|local| local.type_id)
                            {
                                collect_mentioned_types(type_table, lty, &mut mentioned);
                            }
                        }
                    }
                }
            }
        }
    }
    if !asm_bodies.is_empty() {
        for pkg in workspace.packages() {
            for decl in pkg.type_decls.values() {
                if matches!(decl.kind, LoweredTypeDeclKind::Record { .. })
                    && !mentioned.contains(&decl.runtime_type)
                    && asm_bodies.iter().any(|body| body.contains(&decl.name))
                {
                    mentioned.insert(decl.runtime_type);
                }
            }
        }
    }
    mentioned
}

fn aggregate_derives(
    workspace: &LoweredWorkspace,
    type_table: &LoweredTypeTable,
    field_types: impl Iterator<Item = LoweredTypeId>,
    include_default: bool,
    is_copy: bool,
    portable: bool,
    cache: &mut TypeRenderCache,
) -> String {
    let mut flags = TypeTraitFlags::default();
    for type_id in field_types {
        flags.merge(cache.flags_for(workspace, type_table, type_id));
    }
    let blocks_clone = flags.has_non_clone;
    let blocks_debug = flags.has_routine || (portable && flags.has_foreign_handle);
    let mut derives = vec![];
    if !blocks_debug {
        derives.push("Debug");
    }
    if is_copy && !blocks_clone {
        derives.push("Copy");
    }
    if !blocks_clone {
        derives.push("Clone");
    }
    let blocks_eq = flags.has_weak
        || flags.has_routine
        || flags.has_sender
        || flags.has_non_clone_concurrency
        || (portable && flags.has_foreign_handle);
    if !blocks_eq {
        derives.push("PartialEq");
        if !flags.has_foreign_handle {
            derives.push("PartialOrd");
        }
        if !flags.has_float {
            derives.push("Eq");
            if !flags.has_foreign_handle {
                derives.push("Ord");
            }
        }
    }
    if include_default
        && !flags.has_routine
        && !flags.has_underivable_array
        && !flags.has_raw_pointer
    {
        derives.push("Default");
    }
    format!("#[derive({})]", derives.join(", "))
}

pub fn render_record_definition(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    type_decl: &LoweredTypeDecl,
    type_table: &LoweredTypeTable,
) -> BackendResult<String> {
    let mut cache = TypeRenderCache::new(workspace);
    render_record_definition_with_cache(
        workspace,
        package_identity,
        type_decl,
        type_table,
        false,
        &mut cache,
    )
}

pub(crate) fn render_record_definition_with_cache(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    type_decl: &LoweredTypeDecl,
    type_table: &LoweredTypeTable,
    portable: bool,
    cache: &mut TypeRenderCache,
) -> BackendResult<String> {
    let LoweredTypeDeclKind::Record { fields } = &type_decl.kind else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("type declaration '{}' is not a record", type_decl.name),
        ));
    };

    let rendered_fields = fields
        .iter()
        .map(|field| {
            let rendered_type =
                render_rust_type_in_workspace(Some(workspace), type_table, field.type_id)?;
            Ok(format!(
                "    pub {}: {},",
                crate::escape_rust_field_ident(&field.name),
                rendered_type
            ))
        })
        .collect::<BackendResult<Vec<_>>>()?
        .join("\n");

    let is_copy = type_is_copy(Some(workspace), type_table, type_decl.runtime_type);
    let derives = aggregate_derives(
        workspace,
        type_table,
        fields.iter().map(|field| field.type_id),
        true,
        is_copy,
        portable,
        cache,
    );
    let type_name = mangle_type_name(package_identity, type_decl.runtime_type, &type_decl.name);
    let needs_manual_default = fields.iter().any(|field| {
        let f = cache.flags_for(workspace, type_table, field.type_id);
        f.has_routine || f.has_underivable_array || f.has_raw_pointer
    });
    let default_impl = if needs_manual_default {
        let rendered_defaults = fields
            .iter()
            .map(|field| {
                Ok(format!(
                    "            {}: {},",
                    crate::escape_rust_field_ident(&field.name),
                    crate::instructions::render_type_default_expr_in_workspace(
                        Some(workspace),
                        type_table,
                        field.type_id
                    )?
                ))
            })
            .collect::<BackendResult<Vec<_>>>()?
            .join("\n");
        format!(
            "\nimpl Default for {type_name} {{\n    fn default() -> Self {{\n        Self {{\n{rendered_defaults}\n        }}\n    }}\n}}\n"
        )
    } else {
        String::new()
    };
    let (layout, layout_assertion) = match type_table.get(type_decl.runtime_type) {
        Some(fol_lower::LoweredType::ForeignRecord {
            alias, name, align, ..
        }) => {
            let provider = format!(
                "{}::{}::{}",
                crate::mangle::FOREIGN_ADAPTER_CRATE,
                crate::mangle::foreign_adapter_module_name(alias),
                fol_abi::record_layout_alias(name),
            );
            let offsets = fields
                .iter()
                .filter(|field| !field.name.starts_with(fol_abi::OPAQUE_FIELD_PREFIX))
                .map(|field| {
                    let field_name = crate::escape_rust_field_ident(&field.name);
                    format!(
                        "const _: () = assert!(\n    \
                         core::mem::offset_of!({type_name}, {field_name})\n        \
                         == core::mem::offset_of!({provider}, {field_name}),\n    \
                         \"imported record '{name}' puts field '{}' at a different offset than \
                         the C header measured\"\n);\n",
                        field.name
                    )
                })
                .collect::<String>();
            let assertion = format!(
                "const _: () = assert!(\n    \
                 core::mem::size_of::<{type_name}>() == core::mem::size_of::<{provider}>(),\n    \
                 \"imported record '{name}' does not have the size the C header measured\"\n);\n\
                 const _: () = assert!(\n    \
                 core::mem::align_of::<{type_name}>() == core::mem::align_of::<{provider}>(),\n    \
                 \"imported record '{name}' does not have the alignment the C header measured\"\n);\n\
                 {offsets}"
            );
            let repr = match align {
                Some(bytes) => format!("#[repr(C, align({bytes}))]\n"),
                None => "#[repr(C)]\n".to_string(),
            };
            (repr, assertion)
        }
        _ if cache.record_used_in_asm(type_decl.runtime_type) => {
            ("#[repr(C)]\n".to_string(), String::new())
        }
        _ => (String::new(), String::new()),
    };
    Ok(format!(
        "{derives}\n{layout}pub struct {type_name} {{\n{rendered_fields}\n}}\n{default_impl}{layout_assertion}"
    ))
}

pub fn render_record_trait_impl(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    type_decl: &LoweredTypeDecl,
    type_table: &LoweredTypeTable,
) -> BackendResult<String> {
    let LoweredTypeDeclKind::Record { fields } = &type_decl.kind else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("type declaration '{}' is not a record", type_decl.name),
        ));
    };

    let type_name = mangle_type_name(package_identity, type_decl.runtime_type, &type_decl.name);
    let rendered_fields = fields
        .iter()
        .map(|field| {
            if type_transitively_contains_routine(workspace, type_table, field.type_id) {
                return format!(
                    "            rt::FolNamedValue::new(\"{}\", \"{ROUTINE_ECHO_PLACEHOLDER}\"),",
                    field.name
                );
            }
            format!(
                "            rt::FolNamedValue::new(\"{}\", rt::FolEchoFormat::fol_echo_format(&self.{})),",
                field.name,
                crate::escape_rust_field_ident(&field.name)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut display_lines = vec![format!("        f.write_str(\"{} {{ \")?;", type_decl.name)];
    for (index, field) in fields.iter().enumerate() {
        let sep = if index > 0 { ", " } else { "" };
        if type_transitively_contains_routine(workspace, type_table, field.type_id) {
            display_lines.push(format!(
                "        f.write_str(\"{sep}{}: {ROUTINE_ECHO_PLACEHOLDER}\")?;",
                field.name
            ));
        } else {
            display_lines.push(format!(
                "        write!(f, \"{sep}{}: {{}}\", rt::FolEchoDisplay(&self.{}))?;",
                field.name,
                crate::escape_rust_field_ident(&field.name)
            ));
        }
    }
    display_lines.push("        f.write_str(\" }\")".to_string());
    let display_body = display_lines.join("\n");

    Ok(format!(
        "impl rt::FolRecord for {type_name} {{\n    fn fol_record_name(&self) -> &'static str {{\n        \"{}\"\n    }}\n\n    fn fol_record_fields(&self) -> Vec<rt::FolNamedValue> {{\n        vec![\n{}\n        ]\n    }}\n}}\n\nimpl rt::FolEchoFormat for {type_name} {{\n    fn fol_echo_format(&self) -> String {{\n        self.to_string()\n    }}\n\n    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{\n        std::fmt::Display::fmt(self, f)\n    }}\n}}\n\nimpl std::fmt::Display for {type_name} {{\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{\n{display_body}\n    }}\n}}\n",
        type_decl.name,
        rendered_fields
    ))
}

pub fn render_entry_definition(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    type_decl: &LoweredTypeDecl,
    type_table: &LoweredTypeTable,
) -> BackendResult<String> {
    let mut cache = TypeRenderCache::new(workspace);
    render_entry_definition_with_cache(
        workspace,
        package_identity,
        type_decl,
        type_table,
        false,
        &mut cache,
    )
}

pub(crate) fn render_entry_definition_with_cache(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    type_decl: &LoweredTypeDecl,
    type_table: &LoweredTypeTable,
    portable: bool,
    cache: &mut TypeRenderCache,
) -> BackendResult<String> {
    let LoweredTypeDeclKind::Entry { variants } = &type_decl.kind else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("type declaration '{}' is not an entry", type_decl.name),
        ));
    };

    let rendered_variants = variants
        .iter()
        .map(|variant| render_entry_variant(workspace, variant, type_table))
        .collect::<BackendResult<Vec<_>>>()?
        .join("\n");
    let type_name = mangle_type_name(package_identity, type_decl.runtime_type, &type_decl.name);
    let default_variant = render_entry_default_variant(
        workspace,
        type_decl.runtime_type,
        variants,
        type_table,
        cache,
    )?;
    let is_copy = type_is_copy(Some(workspace), type_table, type_decl.runtime_type);
    let derives = aggregate_derives(
        workspace,
        type_table,
        variants.iter().filter_map(|variant| variant.payload_type),
        false,
        is_copy,
        portable,
        cache,
    );

    Ok(format!(
        "{derives}\npub enum {type_name} {{\n{rendered_variants}\n}}\n\nimpl Default for {type_name} {{\n    fn default() -> Self {{\n        {default_variant}\n    }}\n}}\n",
    ))
}

pub fn render_entry_trait_impl(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    type_decl: &LoweredTypeDecl,
    type_table: &LoweredTypeTable,
) -> BackendResult<String> {
    let LoweredTypeDeclKind::Entry { variants } = &type_decl.kind else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("type declaration '{}' is not an entry", type_decl.name),
        ));
    };

    let type_name = mangle_type_name(package_identity, type_decl.runtime_type, &type_decl.name);
    let match_arms = variants
        .iter()
        .map(render_entry_trait_match_arm)
        .collect::<Vec<_>>()
        .join("\n");
    let display_arms = variants
        .iter()
        .map(|variant| {
            let ident = crate::escape_rust_field_ident(&variant.name);
            match variant.payload_type {
                Some(payload_type)
                    if type_transitively_contains_routine(workspace, type_table, payload_type) =>
                {
                    format!(
                        "            Self::{ident}(..) => f.write_str(\"{}.{} {{ payload: {ROUTINE_ECHO_PLACEHOLDER} }}\"),",
                        type_decl.name, variant.name
                    )
                }
                Some(_) => format!(
                    "            Self::{ident}(payload) => write!(f, \"{}.{} {{{{ payload: {{}} }}}}\", rt::FolEchoDisplay(payload)),",
                    type_decl.name, variant.name
                ),
                None => format!(
                    "            Self::{ident} => f.write_str(\"{}.{}\"),",
                    type_decl.name, variant.name
                ),
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    Ok(format!(
        "impl rt::FolEntry for {type_name} {{\n    fn fol_entry_name(&self) -> &'static str {{\n        \"{}\"\n    }}\n\n    fn fol_entry_variant_name(&self) -> &'static str {{\n        match self {{\n{}\n        }}\n    }}\n\n    fn fol_entry_fields(&self) -> Vec<rt::FolNamedValue> {{\n        match self {{\n{}\n        }}\n    }}\n}}\n\nimpl rt::FolEchoFormat for {type_name} {{\n    fn fol_echo_format(&self) -> String {{\n        self.to_string()\n    }}\n\n    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{\n        std::fmt::Display::fmt(self, f)\n    }}\n}}\n\nimpl std::fmt::Display for {type_name} {{\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{\n        match self {{\n{display_arms}\n        }}\n    }}\n}}\n",
        type_decl.name,
        match_arms,
        variants
            .iter()
            .map(|variant| render_entry_field_match_arm(workspace, type_table, variant))
            .collect::<Vec<_>>()
            .join("\n")
    ))
}

fn render_entry_variant(
    workspace: &LoweredWorkspace,
    variant: &LoweredVariantLayout,
    type_table: &LoweredTypeTable,
) -> BackendResult<String> {
    Ok(match variant.payload_type {
        Some(payload_type) => format!(
            "    {}({}),",
            crate::escape_rust_field_ident(&variant.name),
            render_rust_type_in_workspace(Some(workspace), type_table, payload_type)?
        ),
        None => format!("    {},", crate::escape_rust_field_ident(&variant.name)),
    })
}

fn type_default_recurses_to(
    workspace: &LoweredWorkspace,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
    target_runtime_type: LoweredTypeId,
    visited: &mut std::collections::BTreeSet<LoweredTypeId>,
) -> bool {
    if type_id == target_runtime_type {
        return true;
    }
    if !visited.insert(type_id) {
        return false;
    }
    let Some(ty) = type_table.get(type_id) else {
        return false;
    };
    match ty {
        LoweredType::Owned { inner } => {
            type_default_recurses_to(workspace, type_table, *inner, target_runtime_type, visited)
        }
        LoweredType::Array {
            element_type,
            size: Some(size),
        } if *size > 0 => type_default_recurses_to(
            workspace,
            type_table,
            *element_type,
            target_runtime_type,
            visited,
        ),
        LoweredType::Record { fields, .. } => fields.values().any(|field| {
            type_default_recurses_to(workspace, type_table, *field, target_runtime_type, visited)
        }),
        LoweredType::Entry { variants } => {
            !variants.is_empty()
                && variants.values().all(|payload| {
                    payload.is_some_and(|payload| {
                        type_default_recurses_to(
                            workspace,
                            type_table,
                            payload,
                            target_runtime_type,
                            visited,
                        )
                    })
                })
        }
        LoweredType::Named {
            package, symbol, ..
        } => {
            let Some(type_decl) = workspace
                .package(package)
                .and_then(|pkg| pkg.type_decls.get(symbol))
            else {
                return false;
            };
            if type_decl.runtime_type == target_runtime_type {
                return true;
            }
            match &type_decl.kind {
                LoweredTypeDeclKind::Alias { target_type } => type_default_recurses_to(
                    workspace,
                    type_table,
                    *target_type,
                    target_runtime_type,
                    visited,
                ),
                LoweredTypeDeclKind::Record { fields } => fields.iter().any(|field| {
                    type_default_recurses_to(
                        workspace,
                        type_table,
                        field.type_id,
                        target_runtime_type,
                        visited,
                    )
                }),
                LoweredTypeDeclKind::Entry { variants } => {
                    !variants.is_empty()
                        && variants.iter().all(|variant| {
                            variant.payload_type.is_some_and(|payload| {
                                type_default_recurses_to(
                                    workspace,
                                    type_table,
                                    payload,
                                    target_runtime_type,
                                    visited,
                                )
                            })
                        })
                }
            }
        }
        _ => false,
    }
}

fn render_entry_default_variant(
    workspace: &LoweredWorkspace,
    entry_runtime_type: LoweredTypeId,
    variants: &[LoweredVariantLayout],
    type_table: &LoweredTypeTable,
    cache: &mut TypeRenderCache,
) -> BackendResult<String> {
    if variants.is_empty() {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            "entry definitions must retain at least one variant for Rust emission",
        ));
    }
    let default_variant = variants
        .iter()
        .find(|variant| variant.payload_type.is_none())
        .or_else(|| {
            variants.iter().find(|variant| {
                let Some(payload_type) = variant.payload_type else {
                    return true;
                };
                let mut visited = std::collections::BTreeSet::new();
                !type_default_recurses_to(
                    workspace,
                    type_table,
                    payload_type,
                    entry_runtime_type,
                    &mut visited,
                )
            })
        })
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "entry definition has no non-recursive base variant for Default emission",
            )
        })?;
    Ok(match default_variant.payload_type {
        Some(payload_type)
            if {
                let f = cache.flags_for(workspace, type_table, payload_type);
                f.has_routine || f.has_underivable_array || f.has_raw_pointer
            } =>
        {
            format!(
                "Self::{}({})",
                crate::escape_rust_field_ident(&default_variant.name),
                crate::instructions::render_type_default_expr_in_workspace(
                    Some(workspace),
                    type_table,
                    payload_type
                )?
            )
        }
        Some(_payload_type) => format!(
            "Self::{}(Default::default())",
            crate::escape_rust_field_ident(&default_variant.name)
        ),
        None => format!(
            "Self::{}",
            crate::escape_rust_field_ident(&default_variant.name)
        ),
    })
}

fn render_named_runtime_type(
    workspace: Option<&LoweredWorkspace>,
    type_id: LoweredTypeId,
) -> BackendResult<String> {
    let Some(workspace) = workspace else {
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!(
                "workspace-aware Rust type rendering is required for named runtime type {:?}",
                type_id
            ),
        ));
    };

    for package in workspace.packages() {
        for type_decl in package.type_decls.values() {
            if type_decl.runtime_type == type_id {
                return Ok(format!(
                    "{}::{}",
                    render_namespace_module_path(
                        workspace,
                        &package.identity,
                        type_decl.source_unit_id
                    )?,
                    mangle_type_name(&package.identity, type_decl.runtime_type, &type_decl.name)
                ));
            }
        }
    }

    Err(BackendError::new(
        BackendErrorKind::InvalidInput,
        format!(
            "named lowered runtime type {:?} does not map to any lowered type declaration",
            type_id
        ),
    ))
}

fn render_namespace_module_path(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    source_unit_id: fol_resolver::SourceUnitId,
) -> BackendResult<String> {
    let package = workspace.package(package_identity).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "package '{}' is missing from workspace",
                package_identity.display_name
            ),
        )
    })?;
    let source_unit = package
        .source_units
        .iter()
        .find(|source_unit| source_unit.source_unit_id == source_unit_id)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "source unit {:?} is missing from package '{}'",
                    source_unit_id, package_identity.display_name
                ),
            )
        })?;
    let mut segments = source_unit
        .namespace
        .split("::")
        .filter(|segment| !segment.is_empty())
        .map(sanitize_backend_ident)
        .collect::<Vec<_>>();
    if segments
        .first()
        .is_some_and(|segment| segment == &sanitize_backend_ident(&package_identity.display_name))
    {
        segments.remove(0);
    }
    let namespace_segment = match segments.as_slice() {
        [] => "root".to_string(),
        parts => parts.join("::"),
    };
    Ok(format!(
        "crate::packages::{}::{}",
        mangle_package_module_name(package_identity),
        namespace_segment
    ))
}

fn render_entry_trait_match_arm(variant: &LoweredVariantLayout) -> String {
    let ident = crate::escape_rust_field_ident(&variant.name);
    match variant.payload_type {
        Some(_) => format!("            Self::{}(..) => \"{}\",", ident, variant.name),
        None => format!("            Self::{} => \"{}\",", ident, variant.name),
    }
}

fn render_entry_field_match_arm(
    workspace: &LoweredWorkspace,
    type_table: &LoweredTypeTable,
    variant: &LoweredVariantLayout,
) -> String {
    let ident = crate::escape_rust_field_ident(&variant.name);
    match variant.payload_type {
        Some(payload_type)
            if type_transitively_contains_routine(workspace, type_table, payload_type) =>
        {
            format!(
                "            Self::{ident}(..) => vec![rt::FolNamedValue::new(\"payload\", \"{ROUTINE_ECHO_PLACEHOLDER}\")],"
            )
        }
        Some(_) => format!(
            "            Self::{}(payload) => vec![rt::FolNamedValue::new(\"payload\", rt::FolEchoFormat::fol_echo_format(payload))],",
            ident
        ),
        None => format!("            Self::{} => Vec::new(),", ident),
    }
}

fn render_builtin_type(builtin: LoweredBuiltinType) -> BackendResult<&'static str> {
    match builtin {
        // The default widths keep their runtime aliases so existing emitted
        // code is unchanged; every other width names the Rust primitive it is.
        LoweredBuiltinType::Int(IntWidth::DEFAULT) => Ok("rt::FolInt"),
        LoweredBuiltinType::Int(width) => Ok(width.rust_primitive()),
        LoweredBuiltinType::Float(FloatWidth::DEFAULT) => Ok("rt::FolFloat"),
        LoweredBuiltinType::Float(width) => Ok(width.rust_primitive()),
        LoweredBuiltinType::Bool => Ok("rt::FolBool"),
        LoweredBuiltinType::Char(_) => Ok("rt::FolChar"),
        LoweredBuiltinType::Never => Ok("rt::FolNever"),
        LoweredBuiltinType::Str => Err(BackendError::new(
            BackendErrorKind::Internal,
            "string builtin type reached render_builtin_type; should have been handled before dispatch",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        render_entry_definition, render_entry_trait_impl, render_record_definition,
        render_record_trait_impl, render_rust_type, render_rust_type_in_workspace,
    };
    use crate::testing::{package_identity, sample_lowered_workspace};
    use fol_lower::{
        LoweredBuiltinType, LoweredFieldLayout, LoweredRoutineType, LoweredType, LoweredTypeDecl,
        LoweredTypeDeclKind, LoweredTypeTable, LoweredVariantLayout,
    };
    use fol_resolver::{PackageSourceKind, SourceUnitId, SymbolId};

    #[test]
    fn builtin_scalar_type_rendering_uses_backend_owned_runtime_aliases() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let float_id =
            table.intern_builtin(LoweredBuiltinType::Float(fol_types::FloatWidth::DEFAULT));
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
        let char_id =
            table.intern_builtin(LoweredBuiltinType::Char(fol_types::CharEncoding::DEFAULT));
        let never_id = table.intern_builtin(LoweredBuiltinType::Never);

        assert_eq!(
            render_rust_type(&table, int_id),
            Ok("rt::FolInt".to_string())
        );
        assert_eq!(
            render_rust_type(&table, float_id),
            Ok("rt::FolFloat".to_string())
        );
        assert_eq!(
            render_rust_type(&table, bool_id),
            Ok("rt::FolBool".to_string())
        );
        assert_eq!(
            render_rust_type(&table, char_id),
            Ok("rt::FolChar".to_string())
        );
        assert_eq!(
            render_rust_type(&table, never_id),
            Ok("rt::FolNever".to_string())
        );
    }

    #[test]
    fn runtime_backed_type_rendering_covers_current_v1_families() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let array_id = table.intern(LoweredType::Array {
            element_type: int_id,
            size: Some(3),
        });
        let vec_id = table.intern(LoweredType::Vector {
            element_type: int_id,
        });
        let seq_id = table.intern(LoweredType::Sequence {
            element_type: str_id,
        });
        let set_id = table.intern(LoweredType::Set {
            member_types: vec![int_id],
        });
        let map_id = table.intern(LoweredType::Map {
            key_type: str_id,
            value_type: int_id,
        });
        let option_id = table.intern(LoweredType::Optional { inner: str_id });
        let error_id = table.intern(LoweredType::Error {
            inner: Some(str_id),
        });

        assert_eq!(
            render_rust_type(&table, str_id),
            Ok("rt_model::FolStr".to_string())
        );
        assert_eq!(
            render_rust_type(&table, array_id),
            Ok("rt::FolArray<rt::FolInt, 3>".to_string())
        );
        assert_eq!(
            render_rust_type(&table, vec_id),
            Ok("rt_model::FolVec<rt::FolInt>".to_string())
        );
        assert_eq!(
            render_rust_type(&table, seq_id),
            Ok("rt_model::FolSeq<rt_model::FolStr>".to_string())
        );
        assert_eq!(
            render_rust_type(&table, set_id),
            Ok("rt_model::FolSet<rt::FolInt>".to_string())
        );
        assert_eq!(
            render_rust_type(&table, map_id),
            Ok("rt_model::FolMap<rt_model::FolStr, rt::FolInt>".to_string())
        );
        assert_eq!(
            render_rust_type(&table, option_id),
            Ok("rt::FolOption<rt_model::FolStr>".to_string())
        );
        assert_eq!(
            render_rust_type(&table, error_id),
            Ok("rt::FolError<rt_model::FolStr>".to_string())
        );
    }

    #[test]
    fn record_definition_rendering_emits_backend_authored_struct_shapes() {
        let mut table = LoweredTypeTable::new();
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let record_id = table.intern(LoweredType::Record {
            fields: std::collections::BTreeMap::from([
                ("active".to_string(), bool_id),
                ("name".to_string(), str_id),
            ]),
            finalized: false,
            nominal: None,
        });
        let decl = LoweredTypeDecl {
            symbol_id: SymbolId(10),
            source_unit_id: SourceUnitId(0),
            name: "User".to_string(),
            runtime_type: record_id,
            kind: LoweredTypeDeclKind::Record {
                fields: vec![
                    LoweredFieldLayout {
                        name: "name".to_string(),
                        type_id: str_id,
                    },
                    LoweredFieldLayout {
                        name: "active".to_string(),
                        type_id: bool_id,
                    },
                ],
            },
        };
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();

        let rendered = render_record_definition(&workspace, &package_identity, &decl, &table)
            .expect("record definition should render");

        assert!(
            rendered.contains("#[derive(Debug, Clone, PartialEq, PartialOrd, Eq, Ord, Default)]")
        );
        assert!(rendered.contains("pub struct ty__pkg__entry__app__t"));
        assert!(rendered.contains("pub name: rt_model::FolStr,"));
        assert!(rendered.contains("pub active: rt::FolBool,"));
    }

    #[test]
    fn record_trait_impl_rendering_emits_runtime_fol_record_contract() {
        let mut table = LoweredTypeTable::new();
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let record_id = table.intern(LoweredType::Record {
            fields: std::collections::BTreeMap::from([
                ("active".to_string(), bool_id),
                ("name".to_string(), str_id),
            ]),
            finalized: false,
            nominal: None,
        });
        let decl = LoweredTypeDecl {
            symbol_id: SymbolId(10),
            source_unit_id: SourceUnitId(0),
            name: "User".to_string(),
            runtime_type: record_id,
            kind: LoweredTypeDeclKind::Record {
                fields: vec![
                    LoweredFieldLayout {
                        name: "name".to_string(),
                        type_id: str_id,
                    },
                    LoweredFieldLayout {
                        name: "active".to_string(),
                        type_id: bool_id,
                    },
                ],
            },
        };
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");

        let workspace = sample_lowered_workspace();

        let rendered = render_record_trait_impl(&workspace, &package_identity, &decl, &table)
            .expect("record trait impl should render");

        assert!(rendered.contains("impl rt::FolRecord for ty__pkg__entry__app__t"));
        assert!(rendered.contains("fn fol_record_name(&self) -> &'static str"));
        assert!(rendered.contains("\"User\""));
        assert!(rendered.contains(
            "rt::FolNamedValue::new(\"name\", rt::FolEchoFormat::fol_echo_format(&self.name))"
        ));
        assert!(rendered.contains("impl rt::FolEchoFormat for ty__pkg__entry__app__t"));
        assert!(rendered.contains("rt::FolEchoDisplay(&self.name)"));
        assert!(rendered.contains("impl std::fmt::Display for ty__pkg__entry__app__t"));
    }

    #[test]
    fn record_with_a_routine_field_hand_writes_default_and_skips_routine_echo() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let fn_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![int_id],
            return_type: Some(int_id),
            error_type: None,
        }));
        let record_id = table.intern(LoweredType::Record {
            fields: std::collections::BTreeMap::from([
                ("hook".to_string(), fn_id),
                ("tag".to_string(), str_id),
            ]),
            finalized: false,
            nominal: None,
        });
        let decl = LoweredTypeDecl {
            symbol_id: SymbolId(12),
            source_unit_id: SourceUnitId(0),
            name: "Boxx".to_string(),
            runtime_type: record_id,
            kind: LoweredTypeDeclKind::Record {
                fields: vec![
                    LoweredFieldLayout {
                        name: "tag".to_string(),
                        type_id: str_id,
                    },
                    LoweredFieldLayout {
                        name: "hook".to_string(),
                        type_id: fn_id,
                    },
                ],
            },
        };
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();

        let definition = render_record_definition(&workspace, &package_identity, &decl, &table)
            .expect("record definition should render");
        let trait_impl = render_record_trait_impl(&workspace, &package_identity, &decl, &table)
            .expect("record trait impl should render");

        // `Rc<dyn Fn>` implements none of these, so the record must not derive
        // them, and its `Default` is written out by hand instead.
        assert!(definition.contains("#[derive(Clone)]"));
        assert!(definition.contains("impl Default for ty__pkg__entry__app__t"));
        assert!(definition.contains("tag: rt_model::FolStr::from_static(\"\"),"));
        assert!(definition.contains("unreachable!(\"uninitialized routine value\")"));
        // A closure handle has no `FolEchoFormat`, so it prints as a marker.
        assert!(trait_impl.contains("rt::FolNamedValue::new(\"hook\", \"<routine>\")"));
        assert!(!trait_impl.contains("fol_echo_format(&self.hook)"));
        assert!(trait_impl.contains(
            "rt::FolNamedValue::new(\"tag\", rt::FolEchoFormat::fol_echo_format(&self.tag))"
        ));
    }

    #[test]
    fn entry_definition_rendering_emits_backend_authored_enum_shapes() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let entry_id = table.intern(LoweredType::Entry {
            variants: std::collections::BTreeMap::from([
                ("Empty".to_string(), None),
                ("Ok".to_string(), Some(int_id)),
                ("Err".to_string(), Some(str_id)),
            ]),
        });
        let decl = LoweredTypeDecl {
            symbol_id: SymbolId(11),
            source_unit_id: SourceUnitId(0),
            name: "Status".to_string(),
            runtime_type: entry_id,
            kind: LoweredTypeDeclKind::Entry {
                variants: vec![
                    LoweredVariantLayout {
                        name: "Ok".to_string(),
                        payload_type: Some(int_id),
                        discriminant: 0,
                        explicit: false,
                    },
                    LoweredVariantLayout {
                        name: "Err".to_string(),
                        payload_type: Some(str_id),
                        discriminant: 0,
                        explicit: false,
                    },
                    LoweredVariantLayout {
                        name: "Empty".to_string(),
                        payload_type: None,
                        discriminant: 0,
                        explicit: false,
                    },
                ],
            },
        };
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();

        let rendered = render_entry_definition(&workspace, &package_identity, &decl, &table)
            .expect("entry definition should render");

        assert!(rendered.contains("#[derive(Debug, Clone, PartialEq, PartialOrd, Eq, Ord)]"));
        assert!(rendered.contains("pub enum ty__pkg__entry__app__t"));
        assert!(rendered.contains("Ok(rt::FolInt),"));
        assert!(rendered.contains("Err(rt_model::FolStr),"));
        assert!(rendered.contains("Empty,"));
    }

    #[test]
    fn entry_trait_impl_rendering_emits_runtime_fol_entry_contract() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let entry_id = table.intern(LoweredType::Entry {
            variants: std::collections::BTreeMap::from([
                ("Empty".to_string(), None),
                ("Ok".to_string(), Some(int_id)),
                ("Err".to_string(), Some(str_id)),
            ]),
        });
        let decl = LoweredTypeDecl {
            symbol_id: SymbolId(11),
            source_unit_id: SourceUnitId(0),
            name: "Status".to_string(),
            runtime_type: entry_id,
            kind: LoweredTypeDeclKind::Entry {
                variants: vec![
                    LoweredVariantLayout {
                        name: "Ok".to_string(),
                        payload_type: Some(int_id),
                        discriminant: 0,
                        explicit: false,
                    },
                    LoweredVariantLayout {
                        name: "Err".to_string(),
                        payload_type: Some(str_id),
                        discriminant: 0,
                        explicit: false,
                    },
                    LoweredVariantLayout {
                        name: "Empty".to_string(),
                        payload_type: None,
                        discriminant: 0,
                        explicit: false,
                    },
                ],
            },
        };
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");

        let workspace = sample_lowered_workspace();

        let rendered = render_entry_trait_impl(&workspace, &package_identity, &decl, &table)
            .expect("entry trait impl should render");

        assert!(rendered.contains("impl rt::FolEntry for ty__pkg__entry__app__t"));
        assert!(rendered.contains("fn fol_entry_name(&self) -> &'static str"));
        assert!(rendered.contains("\"Status\""));
        assert!(rendered.contains("Self::Ok(..) => \"Ok\""));
        assert!(rendered.contains(
            "Self::Err(payload) => vec![rt::FolNamedValue::new(\"payload\", rt::FolEchoFormat::fol_echo_format(payload))]"
        ));
        assert!(rendered.contains("Self::Empty => Vec::new()"));
        assert!(rendered.contains("impl rt::FolEchoFormat for ty__pkg__entry__app__t"));
        assert!(rendered.contains("rt::FolEchoDisplay(payload)"));
        assert!(rendered.contains("impl std::fmt::Display for ty__pkg__entry__app__t"));
    }

    #[test]
    fn combined_type_emission_snapshot_stays_stable_for_current_v1_shapes() {
        let mut table = LoweredTypeTable::new();
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let record_id = table.intern(LoweredType::Record {
            fields: std::collections::BTreeMap::from([
                ("active".to_string(), bool_id),
                ("name".to_string(), str_id),
            ]),
            finalized: false,
            nominal: None,
        });
        let entry_id = table.intern(LoweredType::Entry {
            variants: std::collections::BTreeMap::from([
                ("Empty".to_string(), None),
                ("Ok".to_string(), Some(int_id)),
                ("Err".to_string(), Some(str_id)),
            ]),
        });
        let record_decl = LoweredTypeDecl {
            symbol_id: SymbolId(10),
            source_unit_id: SourceUnitId(0),
            name: "User".to_string(),
            runtime_type: record_id,
            kind: LoweredTypeDeclKind::Record {
                fields: vec![
                    LoweredFieldLayout {
                        name: "name".to_string(),
                        type_id: str_id,
                    },
                    LoweredFieldLayout {
                        name: "active".to_string(),
                        type_id: bool_id,
                    },
                ],
            },
        };
        let entry_decl = LoweredTypeDecl {
            symbol_id: SymbolId(11),
            source_unit_id: SourceUnitId(0),
            name: "Status".to_string(),
            runtime_type: entry_id,
            kind: LoweredTypeDeclKind::Entry {
                variants: vec![
                    LoweredVariantLayout {
                        name: "Ok".to_string(),
                        payload_type: Some(int_id),
                        discriminant: 0,
                        explicit: false,
                    },
                    LoweredVariantLayout {
                        name: "Err".to_string(),
                        payload_type: Some(str_id),
                        discriminant: 0,
                        explicit: false,
                    },
                    LoweredVariantLayout {
                        name: "Empty".to_string(),
                        payload_type: None,
                        discriminant: 0,
                        explicit: false,
                    },
                ],
            },
        };
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();

        let snapshot = [
            render_record_definition(&workspace, &package_identity, &record_decl, &table)
                .expect("record definition should render"),
            render_record_trait_impl(&workspace, &package_identity, &record_decl, &table)
                .expect("record trait impl should render"),
            render_entry_definition(&workspace, &package_identity, &entry_decl, &table)
                .expect("entry definition should render"),
            render_entry_trait_impl(&workspace, &package_identity, &entry_decl, &table)
                .expect("entry trait impl should render"),
        ]
        .join("\n");

        assert!(snapshot.contains("pub struct ty__pkg__entry__app__t"));
        assert!(snapshot.contains("pub enum ty__pkg__entry__app__t"));
        assert!(snapshot.contains("pub name: rt_model::FolStr,"));
        assert!(snapshot.contains("Ok(rt::FolInt),"));
        assert!(snapshot.contains("impl rt::FolRecord"));
        assert!(snapshot.contains("impl rt::FolEntry"));
        assert!(snapshot.contains("rt::FolEchoDisplay(&self.name)"));
        assert!(snapshot.contains("rt::FolEchoDisplay(payload)"));
    }

    #[test]
    fn named_runtime_types_render_through_workspace_paths() {
        let workspace = sample_lowered_workspace();
        let entry_package = workspace.entry_package();
        let user_decl = entry_package
            .type_decls
            .values()
            .find(|decl| decl.name == "User")
            .expect("sample workspace should include User record");

        let rendered = render_rust_type_in_workspace(
            Some(&workspace),
            workspace.type_table(),
            user_decl.runtime_type,
        )
        .expect("named runtime type should render through its module path");

        assert_eq!(
            rendered,
            "crate::packages::pkg__entry__app::root::ty__pkg__entry__app__t3__user"
        );
    }

    #[test]
    fn v1_boundary_types_produce_explicit_rejection_messages() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));

        let unsized_array_id = table.intern(LoweredType::Array {
            element_type: int_id,
            size: None,
        });
        let heterogeneous_set_id = table.intern(LoweredType::Set {
            member_types: vec![int_id, int_id],
        });
        let unsized_err = render_rust_type(&table, unsized_array_id)
            .expect_err("unsized arrays should be rejected");
        assert!(
            unsized_err.message().contains("unsized arrays"),
            "unsized array error should mention unsized arrays"
        );

        let het_set_err = render_rust_type(&table, heterogeneous_set_id)
            .expect_err("heterogeneous sets should be rejected");
        assert!(
            het_set_err.message().contains("heterogeneous sets"),
            "heterogeneous set error should mention heterogeneous sets"
        );
    }

    #[test]
    fn routine_type_rendering_emits_function_pointer_syntax() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);

        let plain_fn_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![int_id, str_id],
            return_type: Some(bool_id),
            error_type: None,
        }));
        let void_fn_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![int_id],
            return_type: None,
            error_type: None,
        }));
        let recoverable_fn_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![],
            return_type: Some(int_id),
            error_type: Some(str_id),
        }));

        assert_eq!(
            render_rust_type(&table, plain_fn_id),
            Ok("std::rc::Rc<dyn Fn(rt::FolInt, rt_model::FolStr) -> rt::FolBool>".to_string())
        );
        assert_eq!(
            render_rust_type(&table, void_fn_id),
            Ok("std::rc::Rc<dyn Fn(rt::FolInt)>".to_string())
        );
        assert_eq!(
            render_rust_type(&table, recoverable_fn_id),
            Ok("std::rc::Rc<dyn Fn() -> rt::FolRecover<rt::FolInt, rt_model::FolStr>>".to_string())
        );
    }

    #[test]
    fn concurrency_aggregates_only_derive_debug_and_default() {
        let workspace = sample_lowered_workspace();
        let package_identity = workspace.entry_package().identity.clone();
        let unit_id = workspace.entry_package().source_units[0].source_unit_id;
        let mut table = workspace.type_table().clone();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let ch_id = table.intern(LoweredType::Channel {
            element_type: int_id,
        });
        let rx_id = table.intern(LoweredType::ChannelReceiver {
            element_type: int_id,
        });
        let ev_id = table.intern(LoweredType::Eventual {
            value_type: int_id,
            error_type: None,
        });
        for (idx, field_ty) in [(50, ch_id), (51, rx_id), (52, ev_id)] {
            let decl = LoweredTypeDecl {
                symbol_id: fol_resolver::SymbolId(idx),
                source_unit_id: unit_id,
                name: format!("Holder{idx}"),
                runtime_type: fol_lower::LoweredTypeId(1000 + idx),
                kind: LoweredTypeDeclKind::Record {
                    fields: vec![fol_lower::LoweredFieldLayout {
                        name: "inner".to_string(),
                        type_id: field_ty,
                    }],
                },
            };
            let rendered =
                render_record_definition(&workspace, &package_identity, &decl, &table).unwrap();
            assert!(
                rendered.starts_with("#[derive(Debug, Default)]\n"),
                "expected Debug+Default only, got:\n{rendered}"
            );
        }
    }

    #[test]
    fn entry_default_variant_with_large_array_uses_from_fn() {
        let workspace = sample_lowered_workspace();
        let package_identity = workspace.entry_package().identity.clone();
        let unit_id = workspace.entry_package().source_units[0].source_unit_id;
        let mut table = workspace.type_table().clone();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let arr_id = table.intern(LoweredType::Array {
            element_type: int_id,
            size: Some(40),
        });
        let decl = LoweredTypeDecl {
            symbol_id: fol_resolver::SymbolId(60),
            source_unit_id: unit_id,
            name: "BigEntry".to_string(),
            runtime_type: fol_lower::LoweredTypeId(1060),
            kind: LoweredTypeDeclKind::Entry {
                variants: vec![LoweredVariantLayout {
                    name: "Buf".to_string(),
                    discriminant: 0,
                    explicit: false,
                    payload_type: Some(arr_id),
                }],
            },
        };
        let rendered =
            render_entry_definition(&workspace, &package_identity, &decl, &table).unwrap();
        assert!(
            rendered.contains("core::array::from_fn"),
            "expected core::array::from_fn in Entry Default impl:\n{rendered}"
        );
        assert!(!rendered.contains("Self::Buf(Default::default())"));
    }

    #[test]
    fn portable_foreign_handle_record_omits_debug_and_partial_eq() {
        let workspace = sample_lowered_workspace();
        let package_identity = workspace.entry_package().identity.clone();
        let unit_id = workspace.entry_package().source_units[0].source_unit_id;
        let mut table = workspace.type_table().clone();
        let handle_id = table.intern(LoweredType::ForeignHandle {
            alias: "c".to_string(),
            domain: "Ctx".to_string(),
        });
        let decl = LoweredTypeDecl {
            symbol_id: fol_resolver::SymbolId(61),
            source_unit_id: unit_id,
            name: "Wrap".to_string(),
            runtime_type: fol_lower::LoweredTypeId(1061),
            kind: LoweredTypeDeclKind::Record {
                fields: vec![fol_lower::LoweredFieldLayout {
                    name: "h".to_string(),
                    type_id: handle_id,
                }],
            },
        };
        let mut cache = super::TypeRenderCache::new(&workspace);
        let rendered = super::render_record_definition_with_cache(
            &workspace,
            &package_identity,
            &decl,
            &table,
            true,
            &mut cache,
        )
        .unwrap();
        assert!(
            rendered.starts_with("#[derive(Default)]\n"),
            "got:\n{rendered}"
        );
    }

    #[test]
    fn foreign_record_with_float_suppresses_eq_and_ord_on_outer_record() {
        let base = sample_lowered_workspace();
        let package_identity = base.entry_package().identity.clone();
        let mut package = base.entry_package().clone();
        let unit_id = package.source_units[0].source_unit_id;
        let mut table = base.type_table().clone();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let f64_id = table.intern_builtin(LoweredBuiltinType::Float(fol_types::FloatWidth::F64));
        let foreign_rec_id = table.intern(LoweredType::ForeignRecord {
            alias: "c".to_string(),
            name: "Vec2".to_string(),
            fields: vec![("x".to_string(), f64_id)],
            align: None,
        });
        let foreign_decl = LoweredTypeDecl {
            symbol_id: fol_resolver::SymbolId(70),
            source_unit_id: unit_id,
            name: "Vec2".to_string(),
            runtime_type: foreign_rec_id,
            kind: LoweredTypeDeclKind::Record {
                fields: vec![fol_lower::LoweredFieldLayout {
                    name: "x".to_string(),
                    type_id: f64_id,
                }],
            },
        };
        package
            .type_decls
            .insert(foreign_decl.symbol_id, foreign_decl);
        let workspace = fol_lower::LoweredWorkspace::new(
            package_identity.clone(),
            std::collections::BTreeMap::from([(package_identity.clone(), package)]),
            Vec::new(),
            table.clone(),
            fol_lower::LoweredSourceMap::new(),
            fol_lower::LoweredRecoverableAbi::v1(int_id),
        );

        let outer_decl = LoweredTypeDecl {
            symbol_id: fol_resolver::SymbolId(71),
            source_unit_id: unit_id,
            name: "Outer".to_string(),
            runtime_type: fol_lower::LoweredTypeId(1071),
            kind: LoweredTypeDeclKind::Record {
                fields: vec![fol_lower::LoweredFieldLayout {
                    name: "v".to_string(),
                    type_id: foreign_rec_id,
                }],
            },
        };
        let rendered =
            render_record_definition(&workspace, &package_identity, &outer_decl, &table).unwrap();
        let first_line = rendered.lines().next().unwrap_or("");
        assert!(
            first_line.contains("PartialEq") && first_line.contains("PartialOrd"),
            "expected PartialEq+PartialOrd, got:\n{rendered}"
        );
        assert!(
            !first_line.contains(", Eq") && !first_line.contains(", Ord"),
            "must omit Eq and Ord for float-bearing ForeignRecord, got:\n{rendered}"
        );
    }

    #[test]
    fn raw_pointer_record_and_entry_use_manual_null_default() {
        let workspace = sample_lowered_workspace();
        let package_identity = workspace.entry_package().identity.clone();
        let unit_id = workspace.entry_package().source_units[0].source_unit_id;
        let mut table = workspace.type_table().clone();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let raw_ptr_id = table.intern(LoweredType::Pointer {
            target: int_id,
            mutable: true,
            shared: false,
            weak: false,
            sync: false,
            raw: true,
        });
        let rec_decl = LoweredTypeDecl {
            symbol_id: fol_resolver::SymbolId(72),
            source_unit_id: unit_id,
            name: "RawHolder".to_string(),
            runtime_type: fol_lower::LoweredTypeId(1072),
            kind: LoweredTypeDeclKind::Record {
                fields: vec![fol_lower::LoweredFieldLayout {
                    name: "ptr".to_string(),
                    type_id: raw_ptr_id,
                }],
            },
        };
        let rec_rendered =
            render_record_definition(&workspace, &package_identity, &rec_decl, &table).unwrap();
        let derive_line = rec_rendered.lines().next().unwrap_or("");
        assert!(
            !derive_line.contains("Default"),
            "raw pointer record must not derive Default:\n{rec_rendered}"
        );
        assert!(
            rec_rendered.contains("impl Default for")
                && rec_rendered.contains("ptr: core::ptr::null_mut()"),
            "raw pointer record must emit manual Default with null_mut:\n{rec_rendered}"
        );

        let entry_decl = LoweredTypeDecl {
            symbol_id: fol_resolver::SymbolId(73),
            source_unit_id: unit_id,
            name: "RawEntry".to_string(),
            runtime_type: fol_lower::LoweredTypeId(1073),
            kind: LoweredTypeDeclKind::Entry {
                variants: vec![LoweredVariantLayout {
                    name: "Addr".to_string(),
                    discriminant: 0,
                    explicit: false,
                    payload_type: Some(raw_ptr_id),
                }],
            },
        };
        let entry_rendered =
            render_entry_definition(&workspace, &package_identity, &entry_decl, &table).unwrap();
        assert!(
            entry_rendered.contains("Self::Addr(core::ptr::null_mut())"),
            "raw pointer entry default must use core::ptr::null_mut():\n{entry_rendered}"
        );
    }

    #[test]
    fn shared_and_weak_pointers_keep_clone_derive_over_non_clone_targets() {
        let workspace = sample_lowered_workspace();
        let package_identity = workspace.entry_package().identity.clone();
        let unit_id = workspace.entry_package().source_units[0].source_unit_id;
        let mut table = workspace.type_table().clone();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let ch_id = table.intern(LoweredType::Channel {
            element_type: int_id,
        });
        let arc_ch = table.intern(LoweredType::Pointer {
            target: ch_id,
            mutable: false,
            shared: true,
            weak: false,
            sync: true,
            raw: false,
        });
        let weak_ch = table.intern(LoweredType::Pointer {
            target: ch_id,
            mutable: false,
            shared: false,
            weak: true,
            sync: false,
            raw: false,
        });
        let box_ch = table.intern(LoweredType::Pointer {
            target: ch_id,
            mutable: false,
            shared: false,
            weak: false,
            sync: false,
            raw: false,
        });

        for (idx, field_ty, expect_clone) in
            [(80, arc_ch, true), (81, weak_ch, true), (82, box_ch, false)]
        {
            let decl = LoweredTypeDecl {
                symbol_id: fol_resolver::SymbolId(idx),
                source_unit_id: unit_id,
                name: format!("PtrHolder{idx}"),
                runtime_type: fol_lower::LoweredTypeId(1000 + idx),
                kind: LoweredTypeDeclKind::Record {
                    fields: vec![fol_lower::LoweredFieldLayout {
                        name: "p".to_string(),
                        type_id: field_ty,
                    }],
                },
            };
            let rendered =
                render_record_definition(&workspace, &package_identity, &decl, &table).unwrap();
            let derive_line = rendered.lines().next().unwrap_or("");
            assert_eq!(
                derive_line.contains("Clone"),
                expect_clone,
                "unexpected Clone derive for idx={idx}:\n{rendered}"
            );
        }
    }
}
