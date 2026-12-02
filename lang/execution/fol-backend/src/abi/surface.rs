//! Resolving a build artifact's export allowlist into a `ResolvedAbiSurface`.
//!
//! The allowlist names FOL routines by path; this finds each one in the lowered
//! workspace, projects its signature, and produces the surface the header, the
//! manifest, and the wrappers are all generated from. Generating any of the
//! three from a different source is how a header and a library come to disagree.

use crate::model::EmittedRustFile;
use crate::session::BackendSession;
use crate::{BackendError, BackendErrorKind, BackendResult};
use fol_abi::ResolvedAbiSurface;
use fol_lower::abi::AbiExportRequest;

/// A routine's parameters, result, and error type, as lowering knows them.
type LoweredSignature = (
    Vec<(String, fol_lower::LoweredTypeId)>,
    Option<fol_lower::LoweredTypeId>,
    Option<fol_lower::LoweredTypeId>,
);

/// Find a routine by its FOL path and describe its signature.
///
/// A path is matched on its last segment, because the lowered routine carries
/// its declared name rather than a fully qualified path. An ambiguous match is
/// refused rather than resolved by order.
fn resolve_signature(session: &BackendSession, path: &str) -> Option<LoweredSignature> {
    let wanted = path.rsplit("::").next().unwrap_or(path);
    let workspace = session.workspace();
    let table = workspace.type_table();

    let mut found = None;
    for package in workspace.packages() {
        for routine in package.routine_decls.values() {
            if routine.name != wanted {
                continue;
            }
            if found.is_some() {
                // Two routines share the name; the allowlist cannot say which.
                return None;
            }
            let signature = routine.signature?;
            let Some(fol_lower::types::LoweredType::Routine(signature)) = table.get(signature)
            else {
                return None;
            };
            let params = routine
                .receiver_type
                .into_iter()
                .chain(signature.params.iter().copied())
                .enumerate()
                .map(|(index, id)| (format!("arg{index}"), id))
                .collect();
            found = Some((params, signature.return_type, signature.error_type));
        }
    }
    found
}

/// The private Rust path a wrapper calls.
///
/// Routines live at `packages::<package module>::<namespace module>`, so the
/// namespace layout is consulted rather than the path being guessed. The
/// mangled leaf keeps its internal ID; only the wrapper carries a public name.
fn internal_path(session: &BackendSession, path: &str) -> Option<String> {
    let wanted = path.rsplit("::").next().unwrap_or(path);
    let namespaces = crate::layout::plan_namespace_layouts(session);
    for package in session.workspace().packages() {
        for routine in package.routine_decls.values() {
            if routine.name != wanted {
                continue;
            }
            let source_unit_id = routine.source_unit_id?;
            let namespace = namespaces.iter().find(|plan| {
                plan.package_identity == package.identity
                    && plan.source_unit_ids.contains(&source_unit_id)
            })?;
            return Some(format!(
                "crate::packages::{}::{}::{}",
                crate::mangle_package_module_name(&package.identity),
                namespace.module_name,
                crate::mangle_routine_name(&package.identity, routine.id, &routine.name)
            ));
        }
    }
    None
}

/// Every named record declaration in the workspace, in source field order.
///
/// Collected from the type *declarations* rather than the interned types,
/// because a record's interned form holds its fields in a `BTreeMap` and a C
/// struct's field order decides every offset. Two records whose fields differ
/// only in order are one interned type and two different structs.
fn record_declarations(session: &BackendSession) -> fol_lower::abi::AbiRecordMap {
    let mut records = fol_lower::abi::AbiRecordMap::new();
    for package in session.workspace().packages() {
        for declaration in package.type_decls.values() {
            let projected = match &declaration.kind {
                fol_lower::LoweredTypeDeclKind::Record { fields } => {
                    fol_lower::abi::AbiAggregateDecl::Record {
                        name: declaration.name.clone(),
                        fields: fields
                            .iter()
                            .map(|field| (field.name.clone(), field.type_id))
                            .collect(),
                    }
                }
                fol_lower::LoweredTypeDeclKind::Entry { variants } => {
                    // Ordered by tag rather than by declaration, so moving a
                    // variant in the source is a no-op on the manifest. A
                    // record cannot do this -- field order decides offsets --
                    // but a tagged variant's position means nothing once the
                    // tag is written down. An untagged entry sorts by the
                    // position it was already numbered from, so this is
                    // identity there.
                    let mut ordered: Vec<_> = variants
                        .iter()
                        .enumerate()
                        .map(|(index, variant)| {
                            (
                                variant.explicit.then_some(variant.discriminant),
                                index,
                                variant,
                            )
                        })
                        .collect();
                    ordered.sort_by_key(|(tag, index, _)| tag.unwrap_or(*index as i64));
                    fol_lower::abi::AbiAggregateDecl::Entry {
                        name: declaration.name.clone(),
                        variants: ordered
                            .into_iter()
                            .map(|(tag, _, variant)| {
                                (variant.name.clone(), tag, variant.payload_type)
                            })
                            .collect(),
                    }
                }
                fol_lower::LoweredTypeDeclKind::Alias { .. } => continue,
            };
            records.insert(declaration.runtime_type, projected);
        }
    }
    records
}

/// The private Rust path of FOL's own type for each exported record.
///
/// The wrapper converts between this and the generated `repr(C)` twin, so it
/// needs the real path rather than a guess: FOL's record types are namespaced
/// and ID-mangled exactly like its routines.
fn internal_record_paths(
    session: &BackendSession,
    surface: &ResolvedAbiSurface,
) -> std::collections::BTreeMap<String, String> {
    let mut wanted = std::collections::BTreeSet::new();
    for (_, ty) in surface.interface.types.iter() {
        match ty {
            fol_abi::AbiType::Record { name, .. }
            | fol_abi::AbiType::Entry { name, .. }
            // A handle domain names the FOL type it stands for, so the wrapper
            // needs that type's Rust path to box and unbox through it.
            | fol_abi::AbiType::OpaqueHandle { name } => {
                wanted.insert(name.clone());
            }
            _ => {}
        }
    }

    let mut paths = std::collections::BTreeMap::new();
    let namespaces = crate::layout::plan_namespace_layouts(session);
    for package in session.workspace().packages() {
        for declaration in package.type_decls.values() {
            if !wanted.contains(&declaration.name) {
                continue;
            }
            let Some(namespace) = namespaces.iter().find(|plan| {
                plan.package_identity == package.identity
                    && plan.source_unit_ids.contains(&declaration.source_unit_id)
            }) else {
                continue;
            };
            paths.insert(
                declaration.name.clone(),
                format!(
                    "crate::packages::{}::{}::{}",
                    crate::mangle_package_module_name(&package.identity),
                    namespace.module_name,
                    crate::mangle_type_name(
                        &package.identity,
                        declaration.runtime_type,
                        &declaration.name
                    )
                ),
            );
        }
    }
    paths
}

/// Build the surface for one artifact's allowlist.
pub fn resolve_surface(
    session: &BackendSession,
    artifact: &str,
    major: u32,
    minor: u32,
    exports: &[AbiExportRequest],
    target: fol_types::ResolvedTarget,
) -> BackendResult<ResolvedAbiSurface> {
    let records = record_declarations(session);
    let projection = fol_lower::abi::project_exports(
        session.workspace().type_table(),
        &records,
        exports,
        |path| resolve_signature(session, path),
    );

    if !projection.is_clean() {
        // Every rejection, not just the first: one build round should show a
        // caller everything that has to change.
        let detail = projection
            .rejections
            .iter()
            .map(|classification| format!("  {classification}"))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("the ABI export surface is not projectable:\n{detail}"),
        ));
    }

    let surface = ResolvedAbiSurface {
        artifact: artifact.to_string(),
        major,
        minor,
        interface: projection.template.resolve(target),
    };
    if surface.interface.target.supports_freestanding_c_archive() {
        validate_freestanding_surface(&surface)?;
    }
    Ok(surface)
}

fn validate_freestanding_surface(surface: &ResolvedAbiSurface) -> BackendResult<()> {
    use fol_abi::AbiType;
    for (_, ty) in surface.interface.types.iter() {
        let portable = match ty {
            AbiType::Scalar(_) | AbiType::Void => true,
            AbiType::Record {
                align: None,
                fields,
                ..
            } => !fields.is_empty(),
            _ => false,
        };
        if !portable {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!(
                    "freestanding C export does not support ABI type '{}'",
                    ty.kind_name()
                ),
            ));
        }
    }
    Ok(())
}

/// The generated Rust module holding every exported wrapper.
///
/// Emitted as its own file so the wrappers are visibly separate from the FOL
/// code they call, and so a reader can see the whole C surface in one place.
pub fn emit_wrapper_module(
    session: &BackendSession,
    surface: &ResolvedAbiSurface,
) -> BackendResult<EmittedRustFile> {
    let freestanding = surface.interface.target.supports_freestanding_c_archive();
    let mut contents = String::new();
    contents.push_str(
        "// Generated C ABI wrappers. Do not edit.\n\
         //\n\
         // Each wrapper owns the uniform status return, inbound scalar validation,\n\
         // panic containment, and the out-parameter rules. The FOL routines they call\n\
         // stay private and ID-mangled: a public symbol carries no internal ID.\n\n",
    );
    if !freestanding {
        contents.push_str("use fol_runtime as rt;\n");
        contents.push_str("use fol_runtime::memo as rt_model;\n\n");
    }
    // The `repr(C)` twins come first: every wrapper below converts through
    // them, and a reader sees the whole struct surface in one place.
    contents.push_str(&super::wrapper::render_record_structs(
        &surface.interface.types,
    ));

    let record_paths = internal_record_paths(session, surface);
    contents.push_str(&super::wrapper::render_handle_registries(
        &surface.interface.types,
        &record_paths,
    ));

    for routine in surface.interface.facing(fol_abi::AbiFacing::Export) {
        let path = internal_path(session, &routine.fol_path).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "export '{}' names no routine in this artifact",
                    routine.fol_path
                ),
            )
        })?;
        contents.push_str(&super::wrapper::render_wrapper_with_policy(
            &surface.interface.types,
            routine,
            &path,
            &record_paths,
            freestanding,
        ));
        contents.push('\n');
    }

    Ok(EmittedRustFile {
        path: "src/abi_exports.rs".to_string(),
        module_name: "abi_exports".to_string(),
        contents,
    })
}
