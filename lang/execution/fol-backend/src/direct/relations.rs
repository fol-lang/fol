//! Lookups in the relation tables of a workspace.

use fol_logic::RelId;
use fol_lower::{
    LoweredGlobal, LoweredGlobalInit, LoweredLogic, LoweredLogicStratum, LoweredWorkspace,
};
use fol_resolver::PackageIdentity;

/// The `con` global a fact base is declared as: the immutable relation global
/// with the fact base's name, in its namespace.
pub(crate) fn facts_global<'w>(
    workspace: &'w LoweredWorkspace,
    package: &PackageIdentity,
    logic: &LoweredLogic,
    relation: RelId,
) -> Option<&'w LoweredGlobal> {
    let lowered = workspace.package(package)?;
    let name = &logic.program.program().relation(relation).name;
    let namespace = logic.namespaces.get(relation.index())?;
    lowered.global_decls.values().find(|global| {
        !global.mutable
            && global.name == *name
            && matches!(global.initializer, Some(LoweredGlobalInit::Relation { .. }))
            && lowered.source_units.iter().any(|unit| {
                unit.source_unit_id == global.source_unit_id && unit.namespace == *namespace
            })
    })
}

/// The stratum computing `relation`.
pub(crate) fn stratum_of(logic: &LoweredLogic, relation: RelId) -> Option<&LoweredLogicStratum> {
    logic
        .strata
        .iter()
        .find(|stratum| stratum.relations.contains(&relation))
}
