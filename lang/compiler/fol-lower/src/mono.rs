//! FOL-side monomorphization of generic receiver routines.
//!
//! Generic receiver routines such as `fun (Box[T])unwrap(T)(fallback: T): T`
//! cannot ride the Rust-generics emission path: their receiver names a generic
//! record template that never lowers to a backend type declaration. Instead,
//! after routine bodies are lowered, this pass rewrites every call to such a
//! template into a call to a synthesized concrete clone. The clone's types are
//! produced by substituting the generic parameters with the concrete types
//! observed at the call site, so the backend only ever sees ordinary concrete
//! routines. The templates themselves are removed once every call is rewritten.

use crate::{
    control::{FinalizeEachForm, LoweredInstr, LoweredInstrKind, LoweredLocal, LoweredRoutine},
    ids::{LoweredInstrId, LoweredLocalId, LoweredRoutineId, LoweredTypeId},
    types::{LoweredRoutineType, LoweredType, LoweredTypeTable},
    LoweredFieldLayout, LoweredPackage, LoweredTypeDecl, LoweredTypeDeclKind, LoweredVariantLayout,
    LoweringError, LoweringErrorKind, LoweringResult,
};
use fol_parser::ast::SyntaxOrigin;
use fol_resolver::{PackageIdentity, SourceUnitId, SymbolId};
use std::collections::{BTreeMap, BTreeSet};

type GenericBindings = BTreeMap<String, LoweredTypeId>;
type InstantiationKey = (LoweredRoutineId, Vec<(String, LoweredTypeId)>);

const MAX_MONO_DEPTH: usize = 64;
const MAX_INSTANTIATIONS_PER_TEMPLATE: usize = 256;
const MAX_TYPE_NESTING: usize = 16;

fn endless_instances_error(template: &Template) -> LoweringError {
    LoweringError::with_kind(
        LoweringErrorKind::Unsupported,
        format!(
            "the generic routine '{}' needs itself for ever more types; a generic routine that calls itself has to pass on its own type parameters",
            template.routine.name
        ),
    )
}

fn is_too_nested(type_table: &LoweredTypeTable, bindings: &GenericBindings) -> bool {
    bindings
        .values()
        .any(|type_id| type_nesting(type_table, *type_id, 0) > MAX_TYPE_NESTING)
}

/// How many type arguments and containers are nested in a type, counted up to
/// just above the limit.
fn type_nesting(type_table: &LoweredTypeTable, type_id: LoweredTypeId, depth: usize) -> usize {
    if depth > MAX_TYPE_NESTING {
        return depth;
    }
    let inner = |type_id: &LoweredTypeId| type_nesting(type_table, *type_id, depth + 1);
    match type_table.get(type_id) {
        Some(
            LoweredType::Array { element_type, .. }
            | LoweredType::Vector { element_type }
            | LoweredType::Sequence { element_type }
            | LoweredType::Channel { element_type }
            | LoweredType::ChannelSender { element_type }
            | LoweredType::ChannelReceiver { element_type },
        ) => inner(element_type),
        Some(
            LoweredType::Owned { inner: target }
            | LoweredType::Optional { inner: target }
            | LoweredType::Error {
                inner: Some(target),
            }
            | LoweredType::Pointer { target, .. },
        ) => inner(target),
        Some(LoweredType::Set { member_types }) => {
            member_types.iter().map(inner).max().unwrap_or(depth)
        }
        Some(LoweredType::Map {
            key_type,
            value_type,
        }) => inner(key_type).max(inner(value_type)),
        Some(LoweredType::Record { .. } | LoweredType::Entry { .. }) => type_table
            .record_instance_args(type_id)
            .into_iter()
            .flatten()
            .map(inner)
            .max()
            .unwrap_or(depth),
        _ => depth,
    }
}

fn reconcile_concrete_packages(packages: &mut BTreeMap<PackageIdentity, LoweredPackage>) {
    for package in packages.values_mut() {
        for routine in package.routine_decls.values_mut() {
            routine.generic_bounds.clear();
        }
        package
            .routines
            .retain(|id| package.routine_decls.contains_key(id));
        let existing: BTreeSet<LoweredRoutineId> = package.routines.iter().copied().collect();
        for &id in package.routine_decls.keys() {
            if !existing.contains(&id) {
                package.routines.push(id);
            }
        }
    }
}

pub(crate) fn monomorphize_generic_receiver_routines(
    packages: &mut BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &mut LoweredTypeTable,
    next_routine_index: &mut usize,
    origin_of: &dyn Fn(&PackageIdentity, SymbolId) -> Option<SyntaxOrigin>,
) -> LoweringResult<()> {
    let templates = collect_templates(packages, type_table);
    if templates.is_empty() {
        return Ok(());
    }

    let mut worklist: Vec<(PackageIdentity, LoweredRoutineId, usize)> = packages
        .iter()
        .flat_map(|(identity, package)| {
            package
                .routine_decls
                .keys()
                .filter(|routine_id| !templates.contains_key(routine_id))
                .map(|routine_id| (identity.clone(), *routine_id, 0))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut instantiations: BTreeMap<InstantiationKey, LoweredRoutineId> = BTreeMap::new();
    let mut per_template_counts: BTreeMap<LoweredRoutineId, usize> = BTreeMap::new();
    let mut errors = Vec::new();

    while let Some((identity, routine_id, depth)) = worklist.pop().or_else(|| {
        let missing = missing_finalizer(packages, type_table, &templates)?;
        let (template, bindings) = missing;
        if is_too_nested(type_table, &bindings) {
            errors.push(endless_instances_error(template));
            return None;
        }
        match instantiate_template(
            packages,
            type_table,
            next_routine_index,
            template,
            &bindings,
            false,
        ) {
            Ok(concrete_id) => Some((template.owner.clone(), concrete_id, 0)),
            Err(error) => {
                errors.push(error);
                None
            }
        }
    }) {
        let call_sites = match collect_template_call_sites(
            packages, type_table, &identity, routine_id, &templates, false,
        ) {
            Ok(call_sites) => call_sites,
            Err(error) => {
                errors.push(error);
                continue;
            }
        };

        for site in call_sites {
            let template = &templates[&site.template_id];
            let bindings = match derive_use_bindings(type_table, template, &site.kind) {
                Ok(bindings) => bindings,
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            };
            let key = (
                site.template_id,
                bindings
                    .iter()
                    .map(|(name, type_id)| (name.clone(), *type_id))
                    .collect(),
            );
            let concrete_id = match instantiations.get(&key) {
                Some(existing) => *existing,
                None => {
                    let count = per_template_counts.entry(site.template_id).or_insert(0);
                    if depth >= MAX_MONO_DEPTH
                        || *count >= MAX_INSTANTIATIONS_PER_TEMPLATE
                        || is_too_nested(type_table, &bindings)
                    {
                        let origin = template
                            .routine
                            .symbol_id
                            .and_then(|symbol| origin_of(&template.owner, symbol));
                        errors.push(endless_instances_error(template).with_fallback_origin(origin));
                        continue;
                    }
                    match instantiate_template(
                        packages,
                        type_table,
                        next_routine_index,
                        template,
                        &bindings,
                        false,
                    ) {
                        Ok(concrete_id) => {
                            *count += 1;
                            instantiations.insert(key, concrete_id);
                            worklist.push((template.owner.clone(), concrete_id, depth + 1));
                            concrete_id
                        }
                        Err(error) => {
                            errors.push(error);
                            continue;
                        }
                    }
                }
            };
            patch_use_target(
                packages,
                &identity,
                routine_id,
                site.instr_id,
                &site.kind,
                concrete_id,
            );
        }
    }

    for template in templates.values() {
        if let Some(package) = packages.get_mut(&template.owner) {
            if let Some(routine) = package.routine_decls.remove(&template.routine.id) {
                package.generic_routines.insert(routine.id, routine);
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// The template and bindings of a finalizer that an instance of a generic
/// `fin` type still lacks.
fn missing_finalizer<'a>(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
    templates: &'a BTreeMap<LoweredRoutineId, Template>,
) -> Option<(&'a Template, GenericBindings)> {
    let nominal_of = |type_id: LoweredTypeId| match type_table.get(type_id) {
        Some(
            LoweredType::Record {
                nominal: Some(nominal),
                finalized: true,
                ..
            }
            | LoweredType::Entry {
                nominal: Some(nominal),
                finalized: true,
                ..
            },
        ) => Some(nominal.as_str()),
        _ => None,
    };
    let finalizers: BTreeMap<&str, (&Template, LoweredTypeId)> = templates
        .values()
        .filter(|template| template.routine.name == "finalize")
        .filter_map(|template| {
            let receiver = template.routine.receiver_type?;
            Some((nominal_of(receiver)?, (template, receiver)))
        })
        .collect();
    if finalizers.is_empty() {
        return None;
    }
    let done: BTreeSet<LoweredTypeId> = packages
        .values()
        .flat_map(|package| package.routine_decls.values())
        .filter(|routine| routine.name == "finalize")
        .filter_map(|routine| routine.receiver_type)
        .collect();
    (0..type_table.len())
        .map(LoweredTypeId)
        .find_map(|type_id| {
            let (template, receiver) = *finalizers.get(nominal_of(type_id)?)?;
            if done.contains(&type_id) || type_contains_generic_parameter(type_table, type_id) {
                return None;
            }
            let mut bindings = GenericBindings::new();
            unify_template_type(type_table, receiver, type_id, &mut bindings).ok()?;
            Some((template, bindings))
        })
}

pub(crate) fn monomorphize_all_generic_routines(
    packages: &mut BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &mut LoweredTypeTable,
) -> LoweringResult<()> {
    let templates = collect_all_generic_templates(packages, type_table);
    if templates.is_empty() {
        reconcile_concrete_packages(packages);
        return Ok(());
    }

    let mut next_routine_index = packages
        .values()
        .flat_map(|package| {
            package
                .routine_decls
                .keys()
                .chain(package.generic_routines.keys())
        })
        .map(|id| id.0 + 1)
        .max()
        .unwrap_or(0);

    let mut worklist: Vec<(PackageIdentity, LoweredRoutineId, usize)> = packages
        .iter()
        .flat_map(|(identity, package)| {
            package
                .routine_decls
                .keys()
                .filter(|routine_id| !templates.contains_key(routine_id))
                .map(|routine_id| (identity.clone(), *routine_id, 0))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut instantiations: BTreeMap<InstantiationKey, LoweredRoutineId> = BTreeMap::new();
    let mut per_template_counts: BTreeMap<LoweredRoutineId, usize> = BTreeMap::new();
    let mut errors = Vec::new();

    while let Some((identity, routine_id, depth)) = worklist.pop() {
        let use_sites = match collect_template_call_sites(
            packages, type_table, &identity, routine_id, &templates, true,
        ) {
            Ok(use_sites) => use_sites,
            Err(error) => {
                errors.push(error);
                continue;
            }
        };

        for site in use_sites {
            let template = &templates[&site.template_id];
            let bindings = match derive_use_bindings(type_table, template, &site.kind) {
                Ok(bindings) => bindings,
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            };
            let key = (
                site.template_id,
                bindings
                    .iter()
                    .map(|(name, type_id)| (name.clone(), *type_id))
                    .collect(),
            );
            let concrete_id = match instantiations.get(&key) {
                Some(existing) => *existing,
                None => {
                    let count = per_template_counts.entry(site.template_id).or_insert(0);
                    if depth >= MAX_MONO_DEPTH
                        || *count >= MAX_INSTANTIATIONS_PER_TEMPLATE
                        || is_too_nested(type_table, &bindings)
                    {
                        errors.push(endless_instances_error(template));
                        continue;
                    }
                    match instantiate_template(
                        packages,
                        type_table,
                        &mut next_routine_index,
                        template,
                        &bindings,
                        true,
                    ) {
                        Ok(concrete_id) => {
                            *count += 1;
                            instantiations.insert(key, concrete_id);
                            worklist.push((template.owner.clone(), concrete_id, depth + 1));
                            concrete_id
                        }
                        Err(error) => {
                            errors.push(error);
                            continue;
                        }
                    }
                }
            };
            patch_use_target(
                packages,
                &identity,
                routine_id,
                site.instr_id,
                &site.kind,
                concrete_id,
            );
        }
    }

    for template in templates.values() {
        if let Some(package) = packages.get_mut(&template.owner) {
            if let Some(routine) = package.routine_decls.remove(&template.routine.id) {
                package.generic_routines.insert(routine.id, routine);
            }
        }
    }
    reconcile_concrete_packages(packages);

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

struct Template {
    owner: PackageIdentity,
    routine: LoweredRoutine,
}

fn collect_templates(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
) -> BTreeMap<LoweredRoutineId, Template> {
    let mut templates = BTreeMap::new();
    for (identity, package) in packages {
        for routine in package.routine_decls.values() {
            let generic_receiver = routine.receiver_type.is_some_and(|receiver_type| {
                type_contains_generic_parameter(type_table, receiver_type)
            });
            // Routines that call required constraint routines on their
            // generic parameters cannot ride Rust-generics emission either:
            // the callee only exists after substitution.
            let has_constraint_calls = routine
                .instructions
                .iter()
                .any(|instr| matches!(instr.kind, LoweredInstrKind::ConstraintCall { .. }));
            // A free generic routine that builds or returns a generic-parameterized
            // record/entry (e.g. `Box[T]`) cannot ride the Rust-generics path: the
            // structural type would need a generic Rust struct declaration, which the
            // monomorphization model forbids. Template it so the structural type is
            // concrete before backend emission.
            let uses_generic_structural = routine
                .locals
                .iter()
                .filter_map(|local| local.type_id)
                .any(|type_id| type_table.contains_generic_structural_type(type_id))
                || routine.signature.is_some_and(|signature| {
                    type_table.contains_generic_structural_type(signature)
                });
            // Reading an element out of a generic container cannot ride the
            // Rust-generics path either: the backend classifies a still-generic
            // element type as move-only and refuses the index. Template it so
            // the element type is concrete before emission, the same reason
            // `uses_generic_structural` templates structural types.
            let indexes_generic_element = routine.instructions.iter().any(|instr| {
                matches!(instr.kind, LoweredInstrKind::IndexAccess { .. })
                    && instr
                        .result
                        .and_then(|result| routine.locals.get(result))
                        .and_then(|local| local.type_id)
                        .is_some_and(|type_id| type_contains_generic_parameter(type_table, type_id))
            });
            // Same reason for container mutation: the runtime helper behind
            // `.sort()` needs `PartialOrd` on the element, and the Rust-generics
            // path emits no such bound. Templating makes the element concrete.
            let mutates_generic_container = routine.instructions.iter().any(|instr| {
                let LoweredInstrKind::ContainerMutate { base, .. } = instr.kind else {
                    return false;
                };
                routine
                    .locals
                    .get(base)
                    .and_then(|local| local.type_id)
                    .is_some_and(|type_id| type_contains_generic_parameter(type_table, type_id))
            });
            // `.type_name(x)` is resolved at emission from the operand's type,
            // so on the Rust-generics path it would answer "T" for every
            // caller — the one question nobody asked. Templating makes the
            // answer the caller's own type.
            //
            // `.size_of(x)` deliberately does NOT force templating: it emits
            // `size_of_val`, a real call that Rust resolves per instantiation,
            // so it is already correct on the generics path. Templating for it
            // would only duplicate code. Verified by removing this condition:
            // the names collapsed to "T" while every size stayed right.
            let names_generic_operand = routine.instructions.iter().any(|instr| {
                let LoweredInstrKind::TypeNameOf { operand } = instr.kind else {
                    return false;
                };
                routine
                    .locals
                    .get(operand)
                    .and_then(|local| local.type_id)
                    .is_some_and(|type_id| type_contains_generic_parameter(type_table, type_id))
            });
            // Writing an element of a generic container has the same problem as
            // reading one: the backend classifies a still-generic element type
            // as move-only and refuses the store. `std::grid::put` is the case
            // that found this.
            let writes_generic_element = routine.instructions.iter().any(|instr| {
                let LoweredInstrKind::StoreIndex { base, .. } = instr.kind else {
                    return false;
                };
                routine
                    .locals
                    .get(base)
                    .and_then(|local| local.type_id)
                    .is_some_and(|type_id| type_contains_generic_parameter(type_table, type_id))
            });
            if generic_receiver
                || has_constraint_calls
                || uses_generic_structural
                || indexes_generic_element
                || writes_generic_element
                || mutates_generic_container
                || names_generic_operand
            {
                templates.insert(
                    routine.id,
                    Template {
                        owner: identity.clone(),
                        routine: routine.clone(),
                    },
                );
            }
        }
    }

    // Propagate templating across generic -> template call chains. A generic
    // routine that calls a template routine cannot ride Rust-generics emission:
    // the callee only exists as monomorphized copies once its own generic
    // parameters are concrete, so the caller must itself be instantiated first
    // to substitute those parameters before the nested template call is
    // resolved. This fixpoint handles arbitrarily deep two-level (and beyond)
    // constraint propagation.
    loop {
        let mut added = false;
        for (identity, package) in packages {
            for routine in package.routine_decls.values() {
                if templates.contains_key(&routine.id) {
                    continue;
                }
                if !routine_is_generic(type_table, routine) {
                    continue;
                }
                let calls_template = routine.instructions.iter().any(|instr| {
                    matches!(
                        &instr.kind,
                        LoweredInstrKind::Call { callee, .. }
                            | LoweredInstrKind::SpawnCall { callee, .. }
                            | LoweredInstrKind::AsyncCall { callee, .. }
                            if templates.contains_key(callee)
                    )
                });
                if calls_template {
                    templates.insert(
                        routine.id,
                        Template {
                            owner: identity.clone(),
                            routine: routine.clone(),
                        },
                    );
                    added = true;
                }
            }
        }
        if !added {
            break;
        }
    }

    templates
}

fn collect_all_generic_templates(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
) -> BTreeMap<LoweredRoutineId, Template> {
    let mut templates = BTreeMap::new();
    for (identity, package) in packages {
        for routine in package.routine_decls.values() {
            if routine_is_generic(type_table, routine) {
                templates.insert(
                    routine.id,
                    Template {
                        owner: identity.clone(),
                        routine: routine.clone(),
                    },
                );
            }
        }
    }
    templates
}

/// A routine is generic when any of its parameter/local types, its signature,
/// its receiver, or an embedded instruction type mentions a generic parameter.
pub(crate) fn routine_is_generic(type_table: &LoweredTypeTable, routine: &LoweredRoutine) -> bool {
    routine
        .locals
        .iter()
        .filter_map(|local| local.type_id)
        .any(|type_id| type_contains_generic_parameter(type_table, type_id))
        || routine
            .signature
            .is_some_and(|signature| type_contains_generic_parameter(type_table, signature))
        || routine
            .receiver_type
            .is_some_and(|receiver_type| type_contains_generic_parameter(type_table, receiver_type))
        || routine.instructions.iter().any(|instr| {
            instruction_type_ids(&instr.kind)
                .into_iter()
                .any(|type_id| type_contains_generic_parameter(type_table, type_id))
        })
}

fn instruction_type_ids(kind: &LoweredInstrKind) -> Vec<LoweredTypeId> {
    let mut ids = Vec::new();
    match kind {
        LoweredInstrKind::Call { error_type, .. }
        | LoweredInstrKind::AsyncCall { error_type, .. }
        | LoweredInstrKind::AwaitEventual { error_type, .. }
        | LoweredInstrKind::RuntimeHook { error_type, .. }
        | LoweredInstrKind::CallIndirect { error_type, .. }
        | LoweredInstrKind::ConstraintCall { error_type, .. } => {
            if let Some(error_type) = *error_type {
                ids.push(error_type);
            }
        }
        LoweredInstrKind::ForeignCall(fc) => {
            if let Some(error_type) = fc.error_type {
                ids.push(error_type);
            }
        }
        LoweredInstrKind::ConstructRecord { type_id, .. }
        | LoweredInstrKind::ConstructEntry { type_id, .. }
        | LoweredInstrKind::ConstructLinear { type_id, .. }
        | LoweredInstrKind::ConstructSet { type_id, .. }
        | LoweredInstrKind::ConstructRelation { type_id, .. }
        | LoweredInstrKind::ConstructMap { type_id, .. }
        | LoweredInstrKind::ConstructOptional { type_id, .. }
        | LoweredInstrKind::ConstructOwned { type_id, .. }
        | LoweredInstrKind::ConstructBorrow { type_id, .. }
        | LoweredInstrKind::ConstructPointer { type_id, .. }
        | LoweredInstrKind::WeakDowngrade { type_id, .. }
        | LoweredInstrKind::WeakUpgrade { type_id, .. }
        | LoweredInstrKind::ConstructError { type_id, .. }
        | LoweredInstrKind::Cast {
            target_type: type_id,
            ..
        } => ids.push(*type_id),
        _ => {}
    }
    ids
}

enum TemplateUseKind {
    Call {
        arg_types: Vec<LoweredTypeId>,
        result_type: Option<LoweredTypeId>,
        error_type: Option<LoweredTypeId>,
    },
    AsyncCall {
        arg_types: Vec<LoweredTypeId>,
        eventual_type: Option<LoweredTypeId>,
        error_type: Option<LoweredTypeId>,
    },
    SpawnCall {
        arg_types: Vec<LoweredTypeId>,
    },
    RoutineRef {
        result_type: LoweredTypeId,
    },
    ClosureRef {
        env_types: Vec<LoweredTypeId>,
        result_type: LoweredTypeId,
    },
    FinalizeEach {
        elem_type: LoweredTypeId,
        secondary: bool,
    },
}

struct TemplateUseSite {
    instr_id: LoweredInstrId,
    template_id: LoweredRoutineId,
    kind: TemplateUseKind,
}

fn finalize_each_element_types(
    type_table: &LoweredTypeTable,
    container_type: LoweredTypeId,
    form: FinalizeEachForm,
) -> Option<(LoweredTypeId, Option<LoweredTypeId>)> {
    let mut ty_id = container_type;
    while let LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. } =
        type_table.get(ty_id)?
    {
        ty_id = *inner;
    }
    match (form, type_table.get(ty_id)?) {
        (
            FinalizeEachForm::Linear,
            LoweredType::Vector { element_type } | LoweredType::Sequence { element_type },
        )
        | (FinalizeEachForm::Array, LoweredType::Array { element_type, .. }) => {
            Some((*element_type, None))
        }
        (FinalizeEachForm::Set, LoweredType::Set { member_types }) => {
            member_types.first().copied().map(|ty| (ty, None))
        }
        (FinalizeEachForm::MapKey, LoweredType::Map { key_type, .. }) => Some((*key_type, None)),
        (FinalizeEachForm::MapValue, LoweredType::Map { value_type, .. }) => {
            Some((*value_type, None))
        }
        (
            FinalizeEachForm::MapKeyValue,
            LoweredType::Map {
                key_type,
                value_type,
            },
        ) => Some((*key_type, Some(*value_type))),
        (FinalizeEachForm::OptionalPayload, LoweredType::Optional { inner }) => {
            Some((*inner, None))
        }
        (FinalizeEachForm::ErrorPayload, LoweredType::Error { inner: Some(inner) }) => {
            Some((*inner, None))
        }
        _ => None,
    }
}

fn collect_template_call_sites(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
    identity: &PackageIdentity,
    routine_id: LoweredRoutineId,
    templates: &BTreeMap<LoweredRoutineId, Template>,
    allow_indirect_and_finalize: bool,
) -> Result<Vec<TemplateUseSite>, LoweringError> {
    let Some(routine) = packages
        .get(identity)
        .and_then(|package| package.routine_decls.get(&routine_id))
    else {
        return Ok(Vec::new());
    };

    let local_type_of = |local_id: crate::ids::LoweredLocalId,
                         context: &str|
     -> Result<LoweredTypeId, LoweringError> {
        routine
            .locals
            .get(local_id)
            .and_then(|local| local.type_id)
            .ok_or_else(|| {
                LoweringError::with_kind(LoweringErrorKind::InvalidInput, context.to_string())
            })
    };

    let mut call_sites = Vec::new();
    for (instr_id, instr) in routine.instructions.iter_with_ids() {
        let result_type = instr
            .result
            .and_then(|res| routine.locals.get(res))
            .and_then(|local| local.type_id);
        match &instr.kind {
            LoweredInstrKind::Call {
                callee,
                args,
                error_type,
            } if templates.contains_key(callee) => {
                let arg_types = args
                    .iter()
                    .map(|arg| {
                        local_type_of(
                            *arg,
                            &format!(
                                "call to generic receiver routine '{}' passes an untyped argument",
                                templates[callee].routine.name
                            ),
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                call_sites.push(TemplateUseSite {
                    instr_id,
                    template_id: *callee,
                    kind: TemplateUseKind::Call {
                        arg_types,
                        result_type,
                        error_type: *error_type,
                    },
                });
            }
            LoweredInstrKind::AsyncCall {
                callee,
                args,
                error_type,
            } if templates.contains_key(callee) => {
                let arg_types = args
                    .iter()
                    .map(|arg| {
                        local_type_of(
                            *arg,
                            &format!(
                                "call to generic receiver routine '{}' passes an untyped argument",
                                templates[callee].routine.name
                            ),
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                call_sites.push(TemplateUseSite {
                    instr_id,
                    template_id: *callee,
                    kind: TemplateUseKind::AsyncCall {
                        arg_types,
                        eventual_type: result_type,
                        error_type: *error_type,
                    },
                });
            }
            LoweredInstrKind::SpawnCall { callee, args, .. } if templates.contains_key(callee) => {
                let arg_types = args
                    .iter()
                    .map(|arg| {
                        local_type_of(
                            *arg,
                            &format!(
                                "call to generic receiver routine '{}' passes an untyped argument",
                                templates[callee].routine.name
                            ),
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                call_sites.push(TemplateUseSite {
                    instr_id,
                    template_id: *callee,
                    kind: TemplateUseKind::SpawnCall { arg_types },
                });
            }
            LoweredInstrKind::RoutineRef { routine: target } if templates.contains_key(target) => {
                if !allow_indirect_and_finalize {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::Unsupported,
                        format!(
                            "generic receiver routine '{}' cannot be referenced as a value",
                            templates[target].routine.name
                        ),
                    ));
                }
                let result_type = result_type.ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "routine reference to generic routine '{}' lacks a concrete routine type",
                            templates[target].routine.name
                        ),
                    )
                })?;
                call_sites.push(TemplateUseSite {
                    instr_id,
                    template_id: *target,
                    kind: TemplateUseKind::RoutineRef { result_type },
                });
            }
            LoweredInstrKind::ClosureRef {
                routine: target,
                env,
            } if allow_indirect_and_finalize && templates.contains_key(target) => {
                let env_types = env
                    .iter()
                    .map(|cap| {
                        local_type_of(
                            *cap,
                            &format!(
                                "closure reference to generic routine '{}' captures an untyped local",
                                templates[target].routine.name
                            ),
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let result_type = result_type.ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "closure reference to generic routine '{}' lacks a concrete routine type",
                            templates[target].routine.name
                        ),
                    )
                })?;
                call_sites.push(TemplateUseSite {
                    instr_id,
                    template_id: *target,
                    kind: TemplateUseKind::ClosureRef {
                        env_types,
                        result_type,
                    },
                });
            }
            LoweredInstrKind::FinalizeEach {
                container,
                callee,
                secondary_callee,
                form,
            } if allow_indirect_and_finalize
                && (templates.contains_key(callee)
                    || secondary_callee.is_some_and(|sec| templates.contains_key(&sec))) =>
            {
                let container_type = local_type_of(
                    *container,
                    "finalize-each instruction references an untyped container",
                )?;
                let (primary_elem, secondary_elem) =
                    finalize_each_element_types(type_table, container_type, *form).ok_or_else(
                        || {
                            LoweringError::with_kind(
                                LoweringErrorKind::InvalidInput,
                                "finalize-each container type does not match its finalization form",
                            )
                        },
                    )?;
                if templates.contains_key(callee) {
                    call_sites.push(TemplateUseSite {
                        instr_id,
                        template_id: *callee,
                        kind: TemplateUseKind::FinalizeEach {
                            elem_type: primary_elem,
                            secondary: false,
                        },
                    });
                }
                if let Some(sec) = secondary_callee {
                    if templates.contains_key(sec) {
                        let sec_elem = secondary_elem.ok_or_else(|| {
                            LoweringError::with_kind(
                                LoweringErrorKind::InvalidInput,
                                "secondary finalize-each callee has no matching container element type",
                            )
                        })?;
                        call_sites.push(TemplateUseSite {
                            instr_id,
                            template_id: *sec,
                            kind: TemplateUseKind::FinalizeEach {
                                elem_type: sec_elem,
                                secondary: true,
                            },
                        });
                    }
                }
            }
            _ => {}
        }
    }
    Ok(call_sites)
}

fn template_param_types(template: &Template) -> Result<Vec<LoweredTypeId>, LoweringError> {
    template
        .routine
        .params
        .iter()
        .map(|param| {
            template
                .routine
                .locals
                .get(*param)
                .and_then(|local| local.type_id)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "generic receiver routine '{}' has an untyped parameter",
                            template.routine.name
                        ),
                    )
                })
        })
        .collect()
}

fn template_routine_signature<'a>(
    type_table: &'a LoweredTypeTable,
    template: &Template,
) -> Option<&'a LoweredRoutineType> {
    let sig_id = template.routine.signature?;
    match type_table.get(sig_id) {
        Some(LoweredType::Routine(sig)) => Some(sig),
        _ => None,
    }
}

fn derive_call_bindings(
    type_table: &LoweredTypeTable,
    template: &Template,
    arg_types: &[LoweredTypeId],
    result_type: Option<LoweredTypeId>,
    error_type: Option<LoweredTypeId>,
) -> Result<GenericBindings, LoweringError> {
    let param_types = template_param_types(template)?;
    if param_types.len() != arg_types.len() {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "call to generic receiver routine '{}' passes {} argument(s) but the routine declares {} parameter(s)",
                template.routine.name,
                arg_types.len(),
                param_types.len()
            ),
        ));
    }

    let mut bindings = GenericBindings::new();
    let map_unify_err = |detail: String| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "call to generic receiver routine '{}' does not determine its generic parameters: {detail}",
                template.routine.name
            ),
        )
    };

    for (param_type, arg_type) in param_types.iter().zip(arg_types.iter()) {
        unify_template_type(type_table, *param_type, *arg_type, &mut bindings)
            .map_err(map_unify_err)?;
    }

    if let Some(template_sig) = template_routine_signature(type_table, template) {
        if let (Some(tpl_ret), Some(concrete_ret)) = (template_sig.return_type, result_type) {
            unify_template_type(type_table, tpl_ret, concrete_ret, &mut bindings)
                .map_err(map_unify_err)?;
        }
        if let (Some(tpl_err), Some(concrete_err)) = (template_sig.error_type, error_type) {
            unify_template_type(type_table, tpl_err, concrete_err, &mut bindings)
                .map_err(map_unify_err)?;
        }
    }

    validate_concrete_bindings(type_table, template, &bindings)?;
    Ok(bindings)
}

fn derive_use_bindings(
    type_table: &LoweredTypeTable,
    template: &Template,
    kind: &TemplateUseKind,
) -> Result<GenericBindings, LoweringError> {
    match kind {
        TemplateUseKind::Call {
            arg_types,
            result_type,
            error_type,
        } => derive_call_bindings(type_table, template, arg_types, *result_type, *error_type),
        TemplateUseKind::AsyncCall {
            arg_types,
            eventual_type,
            error_type,
        } => {
            let (ret_type, ev_err_type) = match eventual_type.and_then(|ty| type_table.get(ty)) {
                Some(LoweredType::Eventual {
                    value_type,
                    error_type: ev_err,
                }) => (Some(*value_type), *ev_err),
                _ => (None, None),
            };
            let effective_err = error_type.or(ev_err_type);
            derive_call_bindings(type_table, template, arg_types, ret_type, effective_err)
        }
        TemplateUseKind::SpawnCall { arg_types } => {
            derive_call_bindings(type_table, template, arg_types, None, None)
        }
        TemplateUseKind::RoutineRef { result_type } => {
            let template_sig = template.routine.signature.ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "generic routine '{}' lacks a signature for routine reference binding",
                        template.routine.name
                    ),
                )
            })?;
            let mut bindings = GenericBindings::new();
            unify_template_type(type_table, template_sig, *result_type, &mut bindings).map_err(
                |detail| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "routine reference to '{}' does not determine its generic parameters: {detail}",
                            template.routine.name
                        ),
                    )
                },
            )?;
            validate_concrete_bindings(type_table, template, &bindings)?;
            Ok(bindings)
        }
        TemplateUseKind::ClosureRef {
            env_types,
            result_type,
        } => {
            let param_types = template_param_types(template)?;
            let Some(LoweredType::Routine(concrete_sig)) = type_table.get(*result_type) else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "closure reference to '{}' does not produce a routine type",
                        template.routine.name
                    ),
                ));
            };
            if param_types.len() != env_types.len() + concrete_sig.params.len() {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "closure reference to '{}' arity mismatch during monomorphization",
                        template.routine.name
                    ),
                ));
            }
            let mut bindings = GenericBindings::new();
            let map_err = |detail: String| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "closure reference to '{}' does not determine its generic parameters: {detail}",
                        template.routine.name
                    ),
                )
            };
            for (param_ty, concrete_ty) in param_types
                .iter()
                .zip(env_types.iter().chain(concrete_sig.params.iter()))
            {
                unify_template_type(type_table, *param_ty, *concrete_ty, &mut bindings)
                    .map_err(map_err)?;
            }
            if let Some(tpl_sig) = template_routine_signature(type_table, template) {
                if let (Some(tpl_ret), Some(concrete_ret)) =
                    (tpl_sig.return_type, concrete_sig.return_type)
                {
                    unify_template_type(type_table, tpl_ret, concrete_ret, &mut bindings)
                        .map_err(map_err)?;
                }
                if let (Some(tpl_err), Some(concrete_err)) =
                    (tpl_sig.error_type, concrete_sig.error_type)
                {
                    unify_template_type(type_table, tpl_err, concrete_err, &mut bindings)
                        .map_err(map_err)?;
                }
            }
            validate_concrete_bindings(type_table, template, &bindings)?;
            Ok(bindings)
        }
        TemplateUseKind::FinalizeEach { elem_type, .. } => {
            let param_types = template_param_types(template)?;
            let [param_ty] = param_types.as_slice() else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "finalizer routine '{}' must declare exactly 1 parameter",
                        template.routine.name
                    ),
                ));
            };
            let target_param = match (type_table.get(*param_ty), type_table.get(*elem_type)) {
                (Some(LoweredType::Borrowed { inner, .. }), Some(other))
                    if !matches!(other, LoweredType::Borrowed { .. }) =>
                {
                    *inner
                }
                _ => *param_ty,
            };
            let mut bindings = GenericBindings::new();
            unify_template_type(type_table, target_param, *elem_type, &mut bindings).map_err(
                |detail| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "finalizer routine '{}' does not determine its generic parameters: {detail}",
                            template.routine.name
                        ),
                    )
                },
            )?;
            validate_concrete_bindings(type_table, template, &bindings)?;
            Ok(bindings)
        }
    }
}

fn validate_concrete_bindings(
    type_table: &LoweredTypeTable,
    template: &Template,
    bindings: &GenericBindings,
) -> Result<(), LoweringError> {
    for bound in bindings.values() {
        if type_contains_generic_parameter(type_table, *bound) {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::Unsupported,
                format!(
                    "calling generic receiver routine '{}' with a generic receiver is not supported; \
                     generic receiver routines must be called on concrete instantiations",
                    template.routine.name
                ),
            ));
        }
    }
    Ok(())
}

fn unify_template_type(
    type_table: &LoweredTypeTable,
    template_type: LoweredTypeId,
    concrete_type: LoweredTypeId,
    bindings: &mut GenericBindings,
) -> Result<(), String> {
    if template_type == concrete_type {
        return Ok(());
    }

    let Some(template) = type_table.get(template_type) else {
        return Err(format!("template type {} is missing", template_type.0));
    };
    let Some(concrete) = type_table.get(concrete_type) else {
        return Err(format!("concrete type {} is missing", concrete_type.0));
    };

    match (template, concrete) {
        (LoweredType::GenericParameter { name }, _) => {
            if let Some(existing) = bindings.get(name) {
                if *existing != concrete_type {
                    return Err(format!(
                        "generic parameter '{name}' binds to conflicting types"
                    ));
                }
                return Ok(());
            }
            bindings.insert(name.clone(), concrete_type);
            Ok(())
        }
        // Shells and handles carry one element each, like a vector. Without
        // these, `ptr[T]` against `ptr[int]` failed to unify and the template's
        // `T` reached the backend unsubstituted.
        (
            LoweredType::Owned {
                inner: template_inner,
            },
            LoweredType::Owned {
                inner: concrete_inner,
            },
        )
        | (
            LoweredType::Borrowed {
                inner: template_inner,
                ..
            },
            LoweredType::Borrowed {
                inner: concrete_inner,
                ..
            },
        )
        | (
            LoweredType::Pointer {
                target: template_inner,
                ..
            },
            LoweredType::Pointer {
                target: concrete_inner,
                ..
            },
        )
        | (
            LoweredType::Channel {
                element_type: template_inner,
            },
            LoweredType::Channel {
                element_type: concrete_inner,
            },
        )
        | (
            LoweredType::ChannelSender {
                element_type: template_inner,
            },
            LoweredType::ChannelSender {
                element_type: concrete_inner,
            },
        )
        | (
            LoweredType::ChannelReceiver {
                element_type: template_inner,
            },
            LoweredType::ChannelReceiver {
                element_type: concrete_inner,
            },
        ) => unify_template_type(type_table, *template_inner, *concrete_inner, bindings),
        (
            LoweredType::Eventual {
                value_type: template_value,
                error_type: template_error,
            },
            LoweredType::Eventual {
                value_type: concrete_value,
                error_type: concrete_error,
            },
        ) => {
            unify_template_type(type_table, *template_value, *concrete_value, bindings)?;
            match (template_error, concrete_error) {
                (Some(template_error), Some(concrete_error)) => {
                    unify_template_type(type_table, *template_error, *concrete_error, bindings)
                }
                (None, None) => Ok(()),
                _ => Err("eventuals disagree about their error type".to_string()),
            }
        }
        (
            LoweredType::Array {
                element_type: template_element,
                size: template_size,
            },
            LoweredType::Array {
                element_type: concrete_element,
                size: concrete_size,
            },
        ) if template_size == concrete_size => {
            unify_template_type(type_table, *template_element, *concrete_element, bindings)
        }
        (
            LoweredType::Vector {
                element_type: template_element,
            },
            LoweredType::Vector {
                element_type: concrete_element,
            },
        )
        | (
            LoweredType::Sequence {
                element_type: template_element,
            },
            LoweredType::Sequence {
                element_type: concrete_element,
            },
        )
        | (
            LoweredType::Optional {
                inner: template_element,
            },
            LoweredType::Optional {
                inner: concrete_element,
            },
        ) => unify_template_type(type_table, *template_element, *concrete_element, bindings),
        (
            LoweredType::Set {
                member_types: template_members,
            },
            LoweredType::Set {
                member_types: concrete_members,
            },
        )
        | (
            LoweredType::Relation {
                columns: template_members,
            },
            LoweredType::Relation {
                columns: concrete_members,
            },
        ) if template_members.len() == concrete_members.len() => {
            for (template_member, concrete_member) in
                template_members.iter().zip(concrete_members.iter())
            {
                unify_template_type(type_table, *template_member, *concrete_member, bindings)?;
            }
            Ok(())
        }
        (
            LoweredType::Map {
                key_type: template_key,
                value_type: template_value,
            },
            LoweredType::Map {
                key_type: concrete_key,
                value_type: concrete_value,
            },
        ) => {
            unify_template_type(type_table, *template_key, *concrete_key, bindings)?;
            unify_template_type(type_table, *template_value, *concrete_value, bindings)
        }
        (
            LoweredType::Error {
                inner: template_inner,
            },
            LoweredType::Error {
                inner: concrete_inner,
            },
        ) => match (template_inner, concrete_inner) {
            (Some(template_inner), Some(concrete_inner)) => {
                unify_template_type(type_table, *template_inner, *concrete_inner, bindings)
            }
            (None, None) => Ok(()),
            _ => Err("error shells disagree about their payload".to_string()),
        },
        (
            LoweredType::Record {
                fields: template_fields,
                ..
            },
            LoweredType::Record {
                fields: concrete_fields,
                ..
            },
        ) if template_fields.len() == concrete_fields.len() => {
            for ((template_name, template_field), (concrete_name, concrete_field)) in
                template_fields.iter().zip(concrete_fields.iter())
            {
                if template_name != concrete_name {
                    return Err(format!(
                        "record fields '{template_name}' and '{concrete_name}' do not match"
                    ));
                }
                unify_template_type(type_table, *template_field, *concrete_field, bindings)?;
            }
            unify_instance_args(type_table, template_type, concrete_type, bindings)
        }
        (
            LoweredType::Entry {
                variants: template_variants,
                ..
            },
            LoweredType::Entry {
                variants: concrete_variants,
                ..
            },
        ) if template_variants.len() == concrete_variants.len() => {
            for ((template_name, template_payload), (concrete_name, concrete_payload)) in
                template_variants.iter().zip(concrete_variants.iter())
            {
                if template_name != concrete_name {
                    return Err(format!(
                        "entry variants '{template_name}' and '{concrete_name}' do not match"
                    ));
                }
                match (template_payload, concrete_payload) {
                    (Some(template_payload), Some(concrete_payload)) => {
                        unify_template_type(
                            type_table,
                            *template_payload,
                            *concrete_payload,
                            bindings,
                        )?;
                    }
                    (None, None) => {}
                    _ => {
                        return Err(format!(
                            "entry variant '{template_name}' disagrees about its payload"
                        ))
                    }
                }
            }
            unify_instance_args(type_table, template_type, concrete_type, bindings)
        }
        (LoweredType::Routine(template_signature), LoweredType::Routine(concrete_signature))
            if template_signature.params.len() == concrete_signature.params.len() =>
        {
            for (template_param, concrete_param) in template_signature
                .params
                .iter()
                .zip(concrete_signature.params.iter())
            {
                unify_template_type(type_table, *template_param, *concrete_param, bindings)?;
            }
            match (
                template_signature.return_type,
                concrete_signature.return_type,
            ) {
                (Some(template_return), Some(concrete_return)) => {
                    unify_template_type(type_table, template_return, concrete_return, bindings)?;
                }
                (None, None) => {}
                _ => return Err("routine types disagree about their return type".to_string()),
            }
            match (template_signature.error_type, concrete_signature.error_type) {
                (Some(template_error), Some(concrete_error)) => {
                    unify_template_type(type_table, template_error, concrete_error, bindings)
                }
                (None, None) => Ok(()),
                _ => Err("routine types disagree about their error type".to_string()),
            }
        }
        _ => Err(format!(
            "template type {} does not match concrete type {}",
            template_type.0, concrete_type.0
        )),
    }
}

fn instantiate_template(
    packages: &mut BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &mut LoweredTypeTable,
    next_routine_index: &mut usize,
    template: &Template,
    bindings: &GenericBindings,
    register_in_package_routines: bool,
) -> Result<LoweredRoutineId, LoweringError> {
    let mut routine = template.routine.clone();
    routine.id = LoweredRoutineId(*next_routine_index);
    *next_routine_index += 1;

    let mut memo = BTreeMap::new();
    for local in routine.locals.iter_mut() {
        local.type_id = local
            .type_id
            .map(|type_id| substitute_type(type_table, bindings, &mut memo, type_id))
            .transpose()?;
    }
    routine.signature = routine
        .signature
        .map(|signature| substitute_type(type_table, bindings, &mut memo, signature))
        .transpose()?;
    routine.receiver_type = routine
        .receiver_type
        .map(|receiver_type| substitute_type(type_table, bindings, &mut memo, receiver_type))
        .transpose()?;
    for instr in routine.instructions.iter_mut() {
        match &mut instr.kind {
            LoweredInstrKind::Call { error_type, .. }
            | LoweredInstrKind::AsyncCall { error_type, .. }
            | LoweredInstrKind::AwaitEventual { error_type, .. }
            | LoweredInstrKind::RuntimeHook { error_type, .. }
            | LoweredInstrKind::CallIndirect { error_type, .. }
            | LoweredInstrKind::ConstraintCall { error_type, .. } => {
                *error_type = error_type
                    .map(|type_id| substitute_type(type_table, bindings, &mut memo, type_id))
                    .transpose()?;
            }
            LoweredInstrKind::ForeignCall(fc) => {
                fc.error_type = fc
                    .error_type
                    .map(|type_id| substitute_type(type_table, bindings, &mut memo, type_id))
                    .transpose()?;
            }
            LoweredInstrKind::ConstructRecord { type_id, .. }
            | LoweredInstrKind::ConstructEntry { type_id, .. }
            | LoweredInstrKind::ConstructLinear { type_id, .. }
            | LoweredInstrKind::ConstructSet { type_id, .. }
            | LoweredInstrKind::ConstructRelation { type_id, .. }
            | LoweredInstrKind::ConstructMap { type_id, .. }
            | LoweredInstrKind::ConstructOptional { type_id, .. }
            | LoweredInstrKind::ConstructOwned { type_id, .. }
            | LoweredInstrKind::ConstructBorrow { type_id, .. }
            | LoweredInstrKind::ConstructPointer { type_id, .. }
            | LoweredInstrKind::WeakDowngrade { type_id, .. }
            | LoweredInstrKind::WeakUpgrade { type_id, .. }
            | LoweredInstrKind::ConstructError { type_id, .. }
            | LoweredInstrKind::Cast {
                target_type: type_id,
                ..
            } => {
                *type_id = substitute_type(type_table, bindings, &mut memo, *type_id)?;
            }
            _ => {}
        }
    }
    if register_in_package_routines {
        routine.generic_bounds.clear();
    }

    resolve_constraint_calls(packages, type_table, template, &mut routine)?;
    synthesize_missing_structural_decls(packages, type_table, template, &routine)?;

    let routine_id = routine.id;
    let Some(package) = packages.get_mut(&template.owner) else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "generic receiver routine '{}' lost its owning package during monomorphization",
                template.routine.name
            ),
        ));
    };
    package.routine_decls.insert(routine_id, routine);
    if register_in_package_routines {
        package.routines.push(routine_id);
    }
    Ok(routine_id)
}

/// The type arguments that the instance `type_id` has after substitution.
fn substitute_instance_args(
    type_table: &mut LoweredTypeTable,
    bindings: &GenericBindings,
    memo: &mut BTreeMap<LoweredTypeId, LoweredTypeId>,
    type_id: LoweredTypeId,
) -> Result<Option<Vec<LoweredTypeId>>, LoweringError> {
    let Some(args) = type_table
        .record_instance_args(type_id)
        .map(<[LoweredTypeId]>::to_vec)
    else {
        return Ok(None);
    };
    args.into_iter()
        .map(|arg| substitute_type(type_table, bindings, memo, arg))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// Binds the type arguments of a template instance to those of a concrete one.
fn unify_instance_args(
    type_table: &LoweredTypeTable,
    template_type: LoweredTypeId,
    concrete_type: LoweredTypeId,
    bindings: &mut GenericBindings,
) -> Result<(), String> {
    let (Some(template_args), Some(concrete_args)) = (
        type_table.record_instance_args(template_type),
        type_table.record_instance_args(concrete_type),
    ) else {
        return Ok(());
    };
    if template_args.len() == concrete_args.len() {
        for (template_arg, concrete_arg) in template_args.iter().zip(concrete_args) {
            unify_template_type(type_table, *template_arg, *concrete_arg, bindings)?;
        }
    }
    Ok(())
}

fn substitute_type(
    type_table: &mut LoweredTypeTable,
    bindings: &GenericBindings,
    memo: &mut BTreeMap<LoweredTypeId, LoweredTypeId>,
    type_id: LoweredTypeId,
) -> Result<LoweredTypeId, LoweringError> {
    if let Some(existing) = memo.get(&type_id) {
        return Ok(*existing);
    }

    let Some(lowered_type) = type_table.get(type_id).cloned() else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "lowered type {} disappeared during monomorphization",
                type_id.0
            ),
        ));
    };

    let substituted = match lowered_type {
        LoweredType::GenericParameter { name } => *bindings.get(&name).ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "generic parameter '{name}' could not be monomorphized: no concrete type \
                         was inferred for it. It must be fixed by the call arguments (directly or \
                         through a nested generic call whose arguments determine it)"
                ),
            )
        })?,
        // An opaque handle has nothing to substitute.
        LoweredType::ForeignRecord { .. }
        | LoweredType::ForeignHandle { .. }
        | LoweredType::Builtin(_)
        | LoweredType::Named { .. } => type_id,
        LoweredType::Owned { inner } => {
            let inner = substitute_type(type_table, bindings, memo, inner)?;
            type_table.intern(LoweredType::Owned { inner })
        }
        LoweredType::Borrowed { inner, mutable } => {
            let inner = substitute_type(type_table, bindings, memo, inner)?;
            type_table.intern(LoweredType::Borrowed { inner, mutable })
        }
        LoweredType::Pointer {
            target,
            shared,
            weak,
            sync,
            raw,
            mutable,
        } => {
            let target = substitute_type(type_table, bindings, memo, target)?;
            type_table.intern(LoweredType::Pointer {
                target,
                shared,
                weak,
                sync,
                raw,
                mutable,
            })
        }
        LoweredType::Array { element_type, size } => {
            let element_type = substitute_type(type_table, bindings, memo, element_type)?;
            type_table.intern(LoweredType::Array { element_type, size })
        }
        LoweredType::Vector { element_type } => {
            let element_type = substitute_type(type_table, bindings, memo, element_type)?;
            type_table.intern(LoweredType::Vector { element_type })
        }
        LoweredType::Sequence { element_type } => {
            let element_type = substitute_type(type_table, bindings, memo, element_type)?;
            type_table.intern(LoweredType::Sequence { element_type })
        }
        LoweredType::Channel { element_type } => {
            let element_type = substitute_type(type_table, bindings, memo, element_type)?;
            type_table.intern(LoweredType::Channel { element_type })
        }
        LoweredType::ChannelSender { element_type } => {
            let element_type = substitute_type(type_table, bindings, memo, element_type)?;
            type_table.intern(LoweredType::ChannelSender { element_type })
        }
        LoweredType::ChannelReceiver { element_type } => {
            let element_type = substitute_type(type_table, bindings, memo, element_type)?;
            type_table.intern(LoweredType::ChannelReceiver { element_type })
        }
        LoweredType::Eventual {
            value_type,
            error_type,
        } => {
            let value_type = substitute_type(type_table, bindings, memo, value_type)?;
            let error_type = error_type
                .map(|error_type| substitute_type(type_table, bindings, memo, error_type))
                .transpose()?;
            type_table.intern(LoweredType::Eventual {
                value_type,
                error_type,
            })
        }
        LoweredType::Set { member_types } => {
            let member_types = member_types
                .into_iter()
                .map(|member_type| substitute_type(type_table, bindings, memo, member_type))
                .collect::<Result<Vec<_>, _>>()?;
            type_table.intern(LoweredType::Set { member_types })
        }
        LoweredType::Relation { columns } => {
            let columns = columns
                .into_iter()
                .map(|column| substitute_type(type_table, bindings, memo, column))
                .collect::<Result<Vec<_>, _>>()?;
            type_table.intern(LoweredType::Relation { columns })
        }
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            let key_type = substitute_type(type_table, bindings, memo, key_type)?;
            let value_type = substitute_type(type_table, bindings, memo, value_type)?;
            type_table.intern(LoweredType::Map {
                key_type,
                value_type,
            })
        }
        LoweredType::Optional { inner } => {
            let inner = substitute_type(type_table, bindings, memo, inner)?;
            type_table.intern(LoweredType::Optional { inner })
        }
        LoweredType::Error { inner } => {
            let inner = inner
                .map(|inner| substitute_type(type_table, bindings, memo, inner))
                .transpose()?;
            type_table.intern(LoweredType::Error { inner })
        }
        LoweredType::Record {
            fields,
            finalized,
            nominal,
        } => {
            let fields = fields
                .into_iter()
                .map(|(field_name, field_type)| {
                    substitute_type(type_table, bindings, memo, field_type)
                        .map(|field_type| (field_name, field_type))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            let args = substitute_instance_args(type_table, bindings, memo, type_id)?;
            let instance = type_table.intern(LoweredType::Record {
                fields,
                finalized,
                nominal,
            });
            if let Some(args) = args {
                type_table.note_record_instance(instance, args);
            }
            instance
        }
        LoweredType::Entry {
            variants,
            finalized,
            nominal,
        } => {
            let variants = variants
                .into_iter()
                .map(|(variant_name, variant_type)| {
                    variant_type
                        .map(|variant_type| {
                            substitute_type(type_table, bindings, memo, variant_type)
                        })
                        .transpose()
                        .map(|variant_type| (variant_name, variant_type))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            let args = substitute_instance_args(type_table, bindings, memo, type_id)?;
            let instance = type_table.intern(LoweredType::Entry {
                variants,
                finalized,
                nominal,
            });
            if let Some(args) = args {
                type_table.note_record_instance(instance, args);
            }
            instance
        }
        LoweredType::Routine(signature) => {
            let params = signature
                .params
                .into_iter()
                .map(|param| substitute_type(type_table, bindings, memo, param))
                .collect::<Result<Vec<_>, _>>()?;
            let return_type = signature
                .return_type
                .map(|return_type| substitute_type(type_table, bindings, memo, return_type))
                .transpose()?;
            let error_type = signature
                .error_type
                .map(|error_type| substitute_type(type_table, bindings, memo, error_type))
                .transpose()?;
            type_table.intern(LoweredType::Routine(LoweredRoutineType {
                params,
                return_type,
                error_type,
            }))
        }
    };

    memo.insert(type_id, substituted);
    Ok(substituted)
}

/// Rewrite every deferred constraint call in a freshly instantiated clone
/// into an ordinary direct call: the receiver argument's substituted type is
/// now concrete, so the conformer's receiver routine (or the standard's
/// default body) can be looked up directly.
/// True when the generic receiver `template` (`Box[T]`) has `concrete`
/// (`Box[int]`) as an instance: the same declared record, with its generic
/// parameters bound to concrete types.
fn receiver_instantiates(
    type_table: &LoweredTypeTable,
    template: LoweredTypeId,
    concrete: LoweredTypeId,
) -> bool {
    if !type_contains_generic_parameter(type_table, template) {
        return false;
    }
    let nominal = |id: LoweredTypeId| {
        let id = match type_table.get(id) {
            Some(LoweredType::Borrowed { inner, .. }) => *inner,
            _ => id,
        };
        match type_table.get(id) {
            Some(LoweredType::Record { nominal, .. } | LoweredType::Entry { nominal, .. }) => {
                nominal.clone()
            }
            _ => None,
        }
    };
    if nominal(template) != nominal(concrete) {
        return false;
    }
    let mut bindings = GenericBindings::new();
    unify_template_type(type_table, template, concrete, &mut bindings).is_ok()
        && bindings
            .values()
            .all(|bound| !type_contains_generic_parameter(type_table, *bound))
}

/// The routine that a call through a constraint reaches.
struct ResolvedCall {
    instr: LoweredInstrId,
    callee: LoweredRoutineId,
    args: Vec<LoweredLocalId>,
    error_type: Option<LoweredTypeId>,
    /// Whether the callee borrows its receiver.
    is_lent: bool,
}

fn resolve_constraint_calls(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &mut LoweredTypeTable,
    template: &Template,
    routine: &mut LoweredRoutine,
) -> Result<(), LoweringError> {
    let mut rewrites: Vec<ResolvedCall> = Vec::new();
    for (index, instr) in routine.instructions.iter().enumerate() {
        let LoweredInstrKind::ConstraintCall {
            method,
            args,
            error_type,
            default_callee,
        } = &instr.kind
        else {
            continue;
        };
        let receiver_local = args.first().copied().ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "constraint call '{method}' in routine '{}' has no receiver argument",
                    template.routine.name
                ),
            )
        })?;
        let receiver_type = routine
            .locals
            .get(receiver_local)
            .and_then(|local| local.type_id)
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "constraint call '{method}' in routine '{}' has an untyped receiver",
                        template.routine.name
                    ),
                )
            })?;

        // Explicit receiver routines on the concrete conformer win; the
        // standard's resolved default body is the fallback.
        let mut explicit_target: Option<LoweredRoutineId> = None;
        let mut generic_target: Option<LoweredRoutineId> = None;
        let mut lent_target: Option<LoweredRoutineId> = None;
        let mut changes_receiver = false;
        for package in packages.values() {
            for candidate in package.routine_decls.values() {
                if candidate.name != *method {
                    continue;
                }
                let lent = candidate
                    .receiver_type
                    .and_then(|receiver| match type_table.get(receiver) {
                        Some(LoweredType::Borrowed { inner, mutable }) => Some((*inner, *mutable)),
                        _ => None,
                    })
                    .filter(|(inner, _)| {
                        *inner == receiver_type
                            || receiver_instantiates(type_table, *inner, receiver_type)
                    });
                match candidate.receiver_type {
                    _ if lent.is_some_and(|(_, mutable)| mutable) => changes_receiver = true,
                    _ if lent.is_some() => lent_target = Some(candidate.id),
                    Some(candidate_receiver) if candidate_receiver == receiver_type => {
                        explicit_target = Some(candidate.id);
                    }
                    Some(candidate_receiver)
                        if receiver_instantiates(type_table, candidate_receiver, receiver_type) =>
                    {
                        generic_target.get_or_insert(candidate.id);
                    }
                    _ => {}
                }
            }
        }
        let explicit_target = explicit_target.or(generic_target);
        let is_lent = explicit_target.is_none() && lent_target.is_some();
        let explicit_target = explicit_target.or(lent_target);
        if explicit_target.is_none() && changes_receiver {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::Unsupported,
                format!(
                    "'{}' calls '{method}' through a constraint, but the routine of this type takes a '[mut, bor]' receiver, which such a call cannot lend; give it a '[bor]' or owned receiver",
                    template.routine.name
                ),
            ));
        }
        let (callee, call_args) = match (explicit_target, *default_callee) {
            (Some(callee), _) => (callee, args.clone()),
            (None, Some(callee)) => (callee, args[1..].to_vec()),
            (None, None) => {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "constraint call '{method}' in routine '{}' does not resolve to a conformer routine or standard default body after monomorphization",
                        template.routine.name
                    ),
                ))
            }
        };
        rewrites.push(ResolvedCall {
            instr: LoweredInstrId(index),
            callee,
            args: call_args,
            error_type: *error_type,
            is_lent,
        });
    }

    for call in rewrites {
        let ResolvedCall {
            instr: instr_id,
            callee,
            mut args,
            error_type,
            is_lent,
        } = call;
        if is_lent {
            lend_receiver(type_table, routine, instr_id, &mut args[0]);
        }
        if let Some(instr) = routine.instructions.get_mut(instr_id) {
            instr.kind = LoweredInstrKind::Call {
                callee,
                args,
                error_type,
            };
        }
    }
    Ok(())
}

/// Borrows the receiver of a call right before the call.
fn lend_receiver(
    type_table: &mut LoweredTypeTable,
    routine: &mut LoweredRoutine,
    call: LoweredInstrId,
    receiver: &mut LoweredLocalId,
) {
    let Some(inner) = routine.locals.get(*receiver).and_then(|it| it.type_id) else {
        return;
    };
    let type_id = type_table.intern(LoweredType::Borrowed {
        inner,
        mutable: false,
    });
    let borrow = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(routine.locals.len()),
        type_id: Some(type_id),
        name: None,
    });
    let instr = routine.instructions.push(LoweredInstr {
        id: LoweredInstrId(routine.instructions.len()),
        result: Some(borrow),
        kind: LoweredInstrKind::ConstructBorrow {
            type_id,
            owner: *receiver,
            path: Vec::new(),
            mutable: false,
        },
    });
    for block in routine.blocks.iter_mut() {
        if let Some(at) = block.instructions.iter().position(|&id| id == call) {
            block.instructions.insert(at, instr);
        }
    }
    *receiver = borrow;
}

/// Substitution can produce concrete record/entry shapes that no call site
/// mentioned directly (for example a record only constructed inside the
/// template body). The backend requires every named runtime type to map to a
/// lowered type declaration, so mint the missing structural declarations the
/// same way `synthesize_structural_runtime_type_declarations` does.
fn synthesize_missing_structural_decls(
    packages: &mut BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
    template: &Template,
    routine: &LoweredRoutine,
) -> Result<(), LoweringError> {
    let mut used_types = BTreeSet::new();
    for local in routine.locals.iter() {
        if let Some(type_id) = local.type_id {
            collect_named_structural_types(type_table, type_id, &mut used_types);
        }
    }
    if let Some(signature) = routine.signature {
        collect_named_structural_types(type_table, signature, &mut used_types);
    }
    if let Some(receiver_type) = routine.receiver_type {
        collect_named_structural_types(type_table, receiver_type, &mut used_types);
    }
    for instr in routine.instructions.iter() {
        for type_id in instruction_type_ids(&instr.kind) {
            collect_named_structural_types(type_table, type_id, &mut used_types);
        }
    }

    let known_runtime_types = packages
        .values()
        .flat_map(|package| {
            package
                .type_decls
                .values()
                .map(|type_decl| type_decl.runtime_type)
        })
        .collect::<BTreeSet<_>>();

    let source_unit_id = routine
        .source_unit_id
        .or(template.routine.source_unit_id)
        .unwrap_or(SourceUnitId(0));
    let Some(package) = packages.get_mut(&template.owner) else {
        return Ok(());
    };

    for type_id in used_types {
        if known_runtime_types.contains(&type_id) {
            continue;
        }
        let Some(lowered_type) = type_table.get(type_id) else {
            continue;
        };
        let (name, kind) = match lowered_type {
            LoweredType::Record { fields, .. } => (
                synthetic_type_name(type_table, "record", type_id),
                LoweredTypeDeclKind::Record {
                    fields: match type_table.declared_members(type_id) {
                        Some(members) => members
                            .iter()
                            .filter_map(|member| {
                                Some(LoweredFieldLayout {
                                    name: member.name.clone(),
                                    type_id: *fields.get(&member.name)?,
                                })
                            })
                            .collect(),
                        None => fields
                            .iter()
                            .map(|(field_name, field_type)| LoweredFieldLayout {
                                name: field_name.clone(),
                                type_id: *field_type,
                            })
                            .collect(),
                    },
                },
            ),
            LoweredType::Entry { variants, .. } => (
                synthetic_type_name(type_table, "entry", type_id),
                LoweredTypeDeclKind::Entry {
                    variants: match type_table.declared_members(type_id) {
                        Some(members) => members
                            .iter()
                            .filter_map(|member| {
                                Some(LoweredVariantLayout {
                                    name: member.name.clone(),
                                    payload_type: *variants.get(&member.name)?,
                                    discriminant: member.discriminant,
                                    explicit: member.explicit,
                                })
                            })
                            .collect(),
                        None => variants
                            .iter()
                            .enumerate()
                            .map(
                                |(index, (variant_name, variant_type))| LoweredVariantLayout {
                                    name: variant_name.clone(),
                                    payload_type: *variant_type,
                                    discriminant: index as i64,
                                    explicit: false,
                                },
                            )
                            .collect(),
                    },
                },
            ),
            _ => continue,
        };
        let symbol_id = SymbolId(usize::MAX - type_id.0);
        package.type_decls.insert(
            symbol_id,
            LoweredTypeDecl {
                symbol_id,
                source_unit_id,
                name,
                runtime_type: type_id,
                kind,
            },
        );
    }

    Ok(())
}

/// The declared name of an instance, or a numbered name for a type without one.
fn synthetic_type_name(
    type_table: &LoweredTypeTable,
    kind: &str,
    type_id: LoweredTypeId,
) -> String {
    type_table
        .declared_name(type_id)
        .map_or_else(|| format!("{kind}_t{}", type_id.0), str::to_string)
}

fn collect_named_structural_types(
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
    out: &mut BTreeSet<LoweredTypeId>,
) {
    let Some(lowered_type) = type_table.get(type_id) else {
        return;
    };
    match lowered_type {
        LoweredType::Record { fields, .. } => {
            if out.insert(type_id) {
                for field_type in fields.values() {
                    collect_named_structural_types(type_table, *field_type, out);
                }
            }
        }
        LoweredType::Entry { variants, .. } => {
            if out.insert(type_id) {
                for variant_type in variants.values().flatten() {
                    collect_named_structural_types(type_table, *variant_type, out);
                }
            }
        }
        LoweredType::Array { element_type, .. }
        | LoweredType::Vector { element_type }
        | LoweredType::Sequence { element_type }
        | LoweredType::Channel { element_type }
        | LoweredType::ChannelSender { element_type }
        | LoweredType::ChannelReceiver { element_type }
        | LoweredType::Owned {
            inner: element_type,
        }
        | LoweredType::Borrowed {
            inner: element_type,
            ..
        }
        | LoweredType::Pointer {
            target: element_type,
            ..
        }
        | LoweredType::Optional {
            inner: element_type,
        } => collect_named_structural_types(type_table, *element_type, out),
        LoweredType::Error { inner } => {
            if let Some(inner) = inner {
                collect_named_structural_types(type_table, *inner, out);
            }
        }
        LoweredType::Eventual {
            value_type,
            error_type,
        } => {
            collect_named_structural_types(type_table, *value_type, out);
            if let Some(error_type) = error_type {
                collect_named_structural_types(type_table, *error_type, out);
            }
        }
        LoweredType::Set { member_types }
        | LoweredType::Relation {
            columns: member_types,
        } => {
            for member_type in member_types {
                collect_named_structural_types(type_table, *member_type, out);
            }
        }
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            collect_named_structural_types(type_table, *key_type, out);
            collect_named_structural_types(type_table, *value_type, out);
        }
        LoweredType::Routine(signature) => {
            for param in &signature.params {
                collect_named_structural_types(type_table, *param, out);
            }
            if let Some(return_type) = signature.return_type {
                collect_named_structural_types(type_table, return_type, out);
            }
            if let Some(error_type) = signature.error_type {
                collect_named_structural_types(type_table, error_type, out);
            }
        }
        LoweredType::ForeignRecord { .. }
        | LoweredType::ForeignHandle { .. }
        | LoweredType::Builtin(_)
        | LoweredType::Named { .. }
        | LoweredType::GenericParameter { .. } => {}
    }
}

fn patch_use_target(
    packages: &mut BTreeMap<PackageIdentity, LoweredPackage>,
    identity: &PackageIdentity,
    routine_id: LoweredRoutineId,
    instr_id: LoweredInstrId,
    kind: &TemplateUseKind,
    concrete_id: LoweredRoutineId,
) {
    let Some(instr) = packages
        .get_mut(identity)
        .and_then(|package| package.routine_decls.get_mut(&routine_id))
        .and_then(|routine| routine.instructions.get_mut(instr_id))
    else {
        return;
    };
    match (&mut instr.kind, kind) {
        (
            LoweredInstrKind::Call { callee, .. }
            | LoweredInstrKind::SpawnCall { callee, .. }
            | LoweredInstrKind::AsyncCall { callee, .. },
            _,
        ) => *callee = concrete_id,
        (
            LoweredInstrKind::RoutineRef { routine } | LoweredInstrKind::ClosureRef { routine, .. },
            _,
        ) => *routine = concrete_id,
        (
            LoweredInstrKind::FinalizeEach {
                callee,
                secondary_callee,
                ..
            },
            TemplateUseKind::FinalizeEach { secondary, .. },
        ) => {
            if *secondary {
                *secondary_callee = Some(concrete_id);
            } else {
                *callee = concrete_id;
            }
        }
        _ => {}
    }
}

fn type_contains_generic_parameter(type_table: &LoweredTypeTable, type_id: LoweredTypeId) -> bool {
    let Some(lowered_type) = type_table.get(type_id) else {
        return false;
    };
    match lowered_type {
        LoweredType::GenericParameter { .. } => true,
        LoweredType::ForeignRecord { .. }
        | LoweredType::ForeignHandle { .. }
        | LoweredType::Builtin(_)
        | LoweredType::Named { .. } => false,
        LoweredType::Array { element_type, .. }
        | LoweredType::Vector { element_type }
        | LoweredType::Sequence { element_type }
        | LoweredType::Channel { element_type }
        | LoweredType::ChannelSender { element_type }
        | LoweredType::ChannelReceiver { element_type }
        | LoweredType::Owned {
            inner: element_type,
        }
        | LoweredType::Borrowed {
            inner: element_type,
            ..
        }
        | LoweredType::Pointer {
            target: element_type,
            ..
        }
        | LoweredType::Optional {
            inner: element_type,
        } => type_contains_generic_parameter(type_table, *element_type),
        LoweredType::Error { inner } => {
            inner.is_some_and(|inner| type_contains_generic_parameter(type_table, inner))
        }
        LoweredType::Eventual {
            value_type,
            error_type,
        } => {
            type_contains_generic_parameter(type_table, *value_type)
                || error_type.is_some_and(|error_type| {
                    type_contains_generic_parameter(type_table, error_type)
                })
        }
        LoweredType::Set { member_types }
        | LoweredType::Relation {
            columns: member_types,
        } => member_types
            .iter()
            .any(|member_type| type_contains_generic_parameter(type_table, *member_type)),
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            type_contains_generic_parameter(type_table, *key_type)
                || type_contains_generic_parameter(type_table, *value_type)
        }
        LoweredType::Record { fields, .. } => {
            fields
                .values()
                .any(|field_type| type_contains_generic_parameter(type_table, *field_type))
                || type_table
                    .record_instance_args(type_id)
                    .into_iter()
                    .flatten()
                    .any(|arg| type_contains_generic_parameter(type_table, *arg))
        }
        LoweredType::Entry { variants, .. } => variants
            .values()
            .flatten()
            .chain(
                type_table
                    .record_instance_args(type_id)
                    .into_iter()
                    .flatten(),
            )
            .any(|variant_type| type_contains_generic_parameter(type_table, *variant_type)),
        LoweredType::Routine(signature) => {
            signature
                .params
                .iter()
                .any(|param| type_contains_generic_parameter(type_table, *param))
                || signature.return_type.is_some_and(|return_type| {
                    type_contains_generic_parameter(type_table, return_type)
                })
                || signature.error_type.is_some_and(|error_type| {
                    type_contains_generic_parameter(type_table, error_type)
                })
        }
    }
}
