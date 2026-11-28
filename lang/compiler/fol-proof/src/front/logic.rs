//! Mounting the exec logicals of a lowered workspace (plan section 5.10):
//! each package's checked rule program, every relation under the namespace
//! it is declared in, and every clause-callable `fun` reflected and modelled.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use fol_logic::RelationKind;
use fol_lower::{LoweredLogic, LoweredPackage, LoweredWorkspace};

use crate::logic::{exec_engine, FunctionModel, LogicFunctions};
use crate::reflect::{routine_path, ReflectedFn, Reflector};
use crate::session::Session;

/// What mounting a workspace's logicals did, by relation path.
#[derive(Default)]
pub(crate) struct LogicMounts {
    pub mounted: BTreeSet<String>,
    /// Relations whose program the prover refused, with the reason.
    pub refused: BTreeMap<String, String>,
}

fn segments(ns: &str) -> Vec<String> {
    ns.split("::")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// The namespace of each relation and the full paths of the named ones. An
/// imported relation takes the namespace its dependency declares it in.
fn relation_paths(ws: &LoweredWorkspace, logic: &LoweredLogic) -> (Vec<Vec<String>>, Vec<String>) {
    let program = logic.program.program();
    let mut namespaces = Vec::new();
    let mut paths = Vec::new();
    for (i, rel) in program.relations.iter().enumerate() {
        let id = fol_logic::RelId(i as u32);
        let ns = match logic.imports.get(&id) {
            Some(import) => ws
                .package(&import.package)
                .and_then(|pkg| pkg.logic.as_ref())
                .and_then(|dep| dep.namespaces.get(import.relation.index()))
                .map_or_else(Vec::new, |ns| segments(ns)),
            None => segments(logic.namespaces.get(i).map_or("", String::as_str)),
        };
        if !matches!(rel.kind, RelationKind::Param { .. } | RelationKind::Import) {
            paths.push(crate::session::qualified(&ns, &rel.name));
        }
        namespaces.push(ns);
    }
    (namespaces, paths)
}

/// The packages of `ws` with a relation table, each after every package it
/// imports a relation from.
fn dependency_order(ws: &LoweredWorkspace) -> Vec<&LoweredPackage> {
    let mut pending: Vec<&LoweredPackage> =
        ws.packages().filter(|pkg| pkg.logic.is_some()).collect();
    let mut placed = BTreeSet::new();
    let mut order = Vec::new();
    while !pending.is_empty() {
        let ready = pending.iter().position(|pkg| {
            pkg.logic.as_ref().is_some_and(|logic| {
                logic
                    .imports
                    .values()
                    .all(|import| import.package == pkg.identity || placed.contains(&import.package))
            })
        });
        let next = pending.remove(ready.unwrap_or(0));
        placed.insert(&next.identity);
        order.push(next);
    }
    order
}

/// Reflects and models the clause-callable `fun`s of one package; `known`
/// holds the models already declared, by routine path.
fn model_functions(
    s: &mut Session,
    r: &mut Reflector<'_>,
    pkg: &LoweredPackage,
    logic: &LoweredLogic,
    known: &mut BTreeMap<String, FunctionModel>,
    reflected: &mut Vec<String>,
) -> Result<(Vec<FunctionModel>, Vec<ReflectedFn>), String> {
    let program = logic.program.program();
    let mut models = Vec::new();
    let mut funs = Vec::new();
    for (sig, id) in program.functions.iter().zip(&logic.functions) {
        let path = r
            .find_id(*id)
            .and_then(|(p, routine)| routine_path(p, routine))
            .ok_or_else(|| {
                format!(
                    "the clause function `{}` of `{}` has no routine",
                    sig.name, pkg.identity.display_name
                )
            })?;
        let f = super::run::reflect_routine(s, r, &path, reflected)
            .map_err(|e| e.to_proof_error().message())?;
        let model = match known.get(&path) {
            Some(m) => m.clone(),
            None => {
                let m = s.model_exec_function(&f, sig).map_err(|e| e.message())?;
                known.insert(path, m.clone());
                m
            }
        };
        models.push(model);
        funs.push(f);
    }
    Ok((models, funs))
}

/// Mounts the logic program of every package of `ws` into `s`.
pub(crate) fn mount_workspace(
    s: &mut Session,
    r: &mut Reflector<'_>,
    ws: &LoweredWorkspace,
    reflected: &mut Vec<String>,
) -> LogicMounts {
    let mut out = LogicMounts::default();
    let mut ready = Vec::new();
    let mut known = BTreeMap::new();
    for pkg in dependency_order(ws) {
        let Some(logic) = &pkg.logic else { continue };
        let (namespaces, paths) = relation_paths(ws, logic);
        match model_functions(s, r, pkg, logic, &mut known, reflected) {
            Ok((models, funs)) => ready.push((logic, namespaces, paths, models, funs)),
            Err(reason) => {
                for p in paths {
                    out.refused.insert(p, reason.clone());
                }
            }
        }
    }
    let snapshot = ready
        .iter()
        .any(|(.., funs)| !funs.is_empty())
        .then(|| Arc::new(Mutex::new(s.clone())));
    for (logic, namespaces, paths, models, funs) in ready {
        let functions = match &snapshot {
            Some(snap) if !funs.is_empty() => LogicFunctions {
                models,
                engine: exec_engine(snap.clone(), funs),
            },
            _ => LogicFunctions::default(),
        };
        match s.mount_logic_in(&namespaces, &logic.program, &functions) {
            Ok(_) => out.mounted.extend(paths),
            Err(e) => {
                let reason = e.message();
                for p in paths {
                    out.refused.insert(p, reason.clone());
                }
            }
        }
    }
    out
}
