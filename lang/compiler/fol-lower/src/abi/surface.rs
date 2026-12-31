//! Finds exported routines in a lowered workspace and projects them to C.
//!
//! Header, manifest and wrappers are all generated from what comes out here.
//! Generating any of the three from a different source is how a header and a
//! library come to disagree.

use super::expand::{AbiProblem, ExportSet};
use super::{project_exports, AbiAggregateDecl, AbiRecordMap, LoweredSignature};
use crate::{LoweredPackage, LoweredRoutine, LoweredWorkspace};

/// The namespace of a source unit inside its package, as part of a C name.
fn namespace_name(package: &LoweredPackage, unit: fol_resolver::SourceUnitId) -> String {
    let namespace = package
        .source_units
        .iter()
        .find(|source| source.source_unit_id == unit)
        .map_or("", |source| source.namespace.as_str());
    let mut segments: Vec<&str> = namespace
        .split("::")
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.first() == Some(&package.identity.display_name.as_str()) {
        segments.remove(0);
    }
    if segments.is_empty() {
        "root".to_string()
    } else {
        c_name_part(&segments.join("_"))
    }
}

/// Replaces what a C identifier cannot contain.
pub(super) fn c_name_part(raw: &str) -> String {
    raw.replace(|ch: char| !ch.is_ascii_alphanumeric(), "_")
}

/// Finds a declaration by its name or path. One of the program's own package
/// comes before one of a package it uses, and a name that several share finds
/// none.
pub(super) fn find_by_path<'a, T>(
    workspace: &'a LoweredWorkspace,
    path: &str,
    declared: impl Fn(&'a LoweredPackage) -> Vec<(&'a str, Option<fol_resolver::SourceUnitId>, &'a T)>,
) -> Option<(&'a LoweredPackage, &'a T)> {
    let name = path.rsplit("::").next().unwrap_or(path);
    let named = |package: &'a LoweredPackage| {
        let mut found = declared(package);
        found.retain(|(own, ..)| *own == name);
        found
            .into_iter()
            .map(move |(_, unit, one)| (package, unit, one))
    };
    let has_path = |(package, unit, _): &(&LoweredPackage, Option<_>, &T)| {
        let mut units = package.source_units.iter();
        let unit = units.find(|source| Some(source.source_unit_id) == *unit);
        let namespace = unit.map_or("", |unit| unit.namespace.as_str());
        let full = format!("{namespace}::{name}");
        let own = full.strip_prefix(&format!("{}::", package.identity.display_name));
        path == full || own == Some(path)
    };
    let only = |found: Vec<_>| match found[..] {
        [(package, _, one)] => Some((package, one)),
        _ => None,
    };
    let own = || named(workspace.entry_package());
    let all = || workspace.packages().flat_map(named);
    only(own().filter(has_path).collect())
        .or_else(|| only(all().filter(has_path).collect()))
        .or_else(|| only(own().collect()))
        .or_else(|| only(all().collect()))
}

/// Finds a routine by its name or path.
pub fn find_exported_routine<'a>(
    workspace: &'a LoweredWorkspace,
    path: &str,
) -> Option<(&'a LoweredPackage, &'a LoweredRoutine)> {
    find_by_path(workspace, path, |package| {
        let routines = package.routine_decls.values();
        routines
            .map(|routine| (routine.name.as_str(), routine.source_unit_id, routine))
            .collect()
    })
}

/// The names that the header gives a routine's parameters: those of the source,
/// apart from the names of the out parameters.
fn parameter_names(routine: &LoweredRoutine) -> Vec<String> {
    let mut names: Vec<String> = Vec::with_capacity(routine.params.len());
    for (index, param) in routine.params.iter().enumerate() {
        let local = routine.locals.get(*param);
        let name = local.and_then(|local| local.name.as_deref());
        let name = name.map(c_name_part).unwrap_or_default();
        let is_free = !name.is_empty()
            && !name.starts_with(|first: char| first.is_ascii_digit() || first == '_')
            && !name.starts_with("out_")
            && !names.contains(&name);
        names.push(match is_free {
            true => name,
            false => format!("arg{index}"),
        });
    }
    names
}

fn resolve_signature(workspace: &LoweredWorkspace, path: &str) -> Option<LoweredSignature> {
    let (_, routine) = find_exported_routine(workspace, path)?;
    let table = workspace.type_table();
    let Some(crate::types::LoweredType::Routine(signature)) = table.get(routine.signature?) else {
        return None;
    };
    let types = routine
        .receiver_type
        .into_iter()
        .chain(signature.params.iter().copied());
    let mut names = parameter_names(routine).into_iter();
    let params = types
        .enumerate()
        .map(|(index, id)| (names.next().unwrap_or_else(|| format!("arg{index}")), id))
        .collect();
    Some((params, signature.return_type, signature.error_type))
}

fn abi_aggregate_names(
    workspace: &LoweredWorkspace,
) -> std::collections::BTreeMap<(fol_resolver::PackageIdentity, crate::LoweredTypeId), String> {
    let mut short_counts: std::collections::BTreeMap<&str, usize> =
        std::collections::BTreeMap::new();
    for package in workspace.packages() {
        for declaration in package.type_decls.values() {
            if matches!(
                declaration.kind,
                crate::LoweredTypeDeclKind::Record { .. }
                    | crate::LoweredTypeDeclKind::Entry { .. }
            ) {
                *short_counts.entry(declaration.name.as_str()).or_insert(0) += 1;
            }
        }
    }

    let mut names = std::collections::BTreeMap::new();
    let mut ns_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut preliminary = Vec::new();
    for package in workspace.packages() {
        for declaration in package.type_decls.values() {
            if !matches!(
                declaration.kind,
                crate::LoweredTypeDeclKind::Record { .. }
                    | crate::LoweredTypeDeclKind::Entry { .. }
            ) {
                continue;
            }
            let base_name = if short_counts
                .get(declaration.name.as_str())
                .copied()
                .unwrap_or(0)
                <= 1
            {
                declaration.name.clone()
            } else {
                let namespace = namespace_name(package, declaration.source_unit_id);
                format!("{namespace}_{}", declaration.name)
            };
            *ns_counts.entry(base_name.clone()).or_insert(0) += 1;
            preliminary.push((package, declaration, base_name));
        }
    }
    for (package, declaration, base_name) in preliminary {
        let final_name = if ns_counts.get(&base_name).copied().unwrap_or(0) <= 1 {
            base_name
        } else {
            format!(
                "{}_{base_name}",
                c_name_part(&package.identity.display_name)
            )
        };
        names.insert(
            (package.identity.clone(), declaration.runtime_type),
            final_name,
        );
    }
    names
}

fn record_declarations(workspace: &LoweredWorkspace) -> AbiRecordMap {
    let abi_names = abi_aggregate_names(workspace);
    let mut records = AbiRecordMap::new();
    for package in workspace.packages() {
        for declaration in package.type_decls.values() {
            let abi_name = abi_names
                .get(&(package.identity.clone(), declaration.runtime_type))
                .cloned()
                .unwrap_or_else(|| declaration.name.clone());
            let projected = match &declaration.kind {
                crate::LoweredTypeDeclKind::Record { fields } => AbiAggregateDecl::Record {
                    name: abi_name,
                    fields: fields
                        .iter()
                        .map(|field| (field.name.clone(), field.type_id))
                        .collect(),
                },
                crate::LoweredTypeDeclKind::Entry { variants } => {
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
                    AbiAggregateDecl::Entry {
                        name: abi_name,
                        variants: ordered
                            .into_iter()
                            .map(|(tag, _, variant)| {
                                (variant.name.clone(), tag, variant.payload_type)
                            })
                            .collect(),
                    }
                }
                crate::LoweredTypeDeclKind::Alias { .. } => continue,
            };
            records.insert(declaration.runtime_type, projected);
        }
    }
    records
}

/// Projects one artifact's exports, or says of each that cannot cross why not.
pub fn project_surface(
    workspace: &LoweredWorkspace,
    set: &ExportSet,
) -> Result<fol_abi::ForeignInterfaceTemplate, Vec<AbiProblem>> {
    let records = record_declarations(workspace);
    let mut projection = project_exports(
        workspace.type_table(),
        &records,
        &set.exports,
        &set.handles,
        &set.prefix,
        |path| resolve_signature(workspace, path),
    );
    if projection.is_clean() {
        let problems =
            super::constants::add_constants(workspace, &set.constants, &mut projection.template);
        return match problems.is_empty() {
            true => Ok(projection.template),
            false => Err(problems),
        };
    }
    let problem_of = |found: &fol_abi::AbiClassification| {
        // The path starts with the routine and goes on with the position in it.
        let place = found.path.first().map_or("", String::as_str);
        let name = place.split('.').next().unwrap_or(place);
        let routine = find_exported_routine(workspace, name);
        AbiProblem {
            code: found.rejection.diagnostic_code(),
            message: found.to_string(),
            origin: routine.and_then(|(_, routine)| routine.declared_at.clone()),
        }
    };
    Err(projection.rejections.iter().map(problem_of).collect())
}
