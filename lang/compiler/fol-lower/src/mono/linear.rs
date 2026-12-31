//! Linear values that a routine loses.
//!
//! Each value of a type with `lin` is given away or released on every way
//! through a body, whatever holds it. An instance of a generic routine owes this
//! for the values of its type parameters too.

use super::{GenericBindings, Template};
use crate::{
    control::LoweredRoutine,
    finalize::{linear_losses, named_types, Loss, LossKind, Owners},
    ids::LoweredRoutineId,
    type_facts::TypeFacts,
    types::LoweredTypeTable,
    LoweredPackage, LoweringError, LoweringErrorKind, LoweringResult,
};
use fol_resolver::PackageIdentity;
use std::collections::{BTreeMap, BTreeSet};

/// Refuses an instance that loses a linear value of one of its parameters.
pub(super) fn refuse_lost_values(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
    template: &Template,
    bindings: &GenericBindings,
    routine: &LoweredRoutine,
) -> Result<(), LoweringError> {
    if !type_table.has_linear() {
        return Ok(());
    }
    let named = named_types(packages);
    let facts = TypeFacts::for_types(type_table.len());
    let owners = Owners::linear(type_table, &named, &facts);
    let linear: BTreeSet<&String> = bindings
        .iter()
        .filter(|(_, concrete)| owners.owns(**concrete))
        .map(|(parameter, _)| parameter)
        .collect();
    if linear.is_empty() {
        return Ok(());
    }

    let routine = routine.clone();
    for loss in linear_losses(&owners, &routine)? {
        let mut parameters = BTreeSet::new();
        if let Some(type_id) = template
            .routine
            .locals
            .get(loss.local)
            .and_then(|local| local.type_id)
        {
            type_table.collect_generic_parameter_names(type_id, &mut parameters);
        }
        let parameter = parameters.iter().find(|name| linear.contains(name));
        if let Some(parameter) = parameter {
            let concrete = type_table.render_type(bindings[parameter]);
            let with = format!("with '{concrete}' for '{parameter}', ");
            return Err(lost(&with, &routine, &loss));
        }
    }
    Ok(())
}

/// Refuses the concrete routines outside `done` that lose a linear value.
pub(crate) fn refuse_losing_routines(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
    done: &BTreeSet<LoweredRoutineId>,
) -> LoweringResult<()> {
    if !type_table.has_linear() {
        return Ok(());
    }
    let named = named_types(packages);
    let facts = TypeFacts::for_types(type_table.len());
    let owners = Owners::linear(type_table, &named, &facts);
    let losses = |owners: &Owners<'_>, routine: &LoweredRoutine| {
        linear_losses(owners, routine).map_err(|error| vec![error])
    };
    let mut errors = Vec::new();
    for routine in packages
        .values()
        .flat_map(|package| package.routine_decls.values())
        .filter(|routine| routine.asm_spec.is_none() && !done.contains(&routine.id))
        .filter(|routine| !super::routine_is_generic(type_table, routine))
    {
        if let Some(error) = queued_value(&owners, routine) {
            errors.push(error);
        } else if let Some(loss) = losses(&owners, routine)?.first() {
            errors.push(lost("", routine, loss));
        }
    }
    match errors.is_empty() {
        true => Ok(()),
        false => Err(errors),
    }
}

/// The error for a channel of `routine` whose messages hold linear values.
fn queued_value(owners: &Owners<'_>, routine: &LoweredRoutine) -> Option<LoweringError> {
    let (local, message) = routine
        .locals
        .iter()
        .find_map(|local| Some((local, owners.linear_message(local.type_id?)?)))?;
    let channel = match &local.name {
        Some(name) => format!("the channel '{name}'"),
        None => "a channel".to_string(),
    };
    let message = owners.render(message);
    let declared = routine.origins.locals.get(&local.id);
    Some(
        LoweringError::with_kind(
            LoweringErrorKind::Ownership,
            format!(
                "{channel} cannot carry '{message}', a linear resource: a message that nobody receives would be dropped without a release; pass it to the task as an argument, or return it from the task"
            ),
        )
        .with_fallback_origin(declared.or(routine.origins.routine.as_ref()).cloned()),
    )
}

fn lost(with: &str, routine: &LoweredRoutine, loss: &Loss) -> LoweringError {
    let binding = routine
        .locals
        .get(loss.local)
        .and_then(|local| local.name.as_ref());
    let message = match binding {
        Some(binding) => {
            let mut place = binding.clone();
            for field in &loss.path {
                place.push('.');
                place.push_str(field);
            }
            match loss.kind {
                LossKind::Ends => format!(
                    "{with}the scope ends while still holding the linear resource '{place}'; release it with a consuming call or pass it on"
                ),
                LossKind::MayEnd => format!(
                    "{with}the scope may end while still holding the linear resource '{place}'; every path must release it or pass it on"
                ),
                LossKind::Emptied => format!(
                    "{with}emptying '{place}' would drop a linear resource without releasing it"
                ),
                LossKind::Replaced => format!(
                    "{with}assigning over '{place}' would drop a linear resource without releasing it"
                ),
                LossKind::Captured => format!(
                    "{with}'{place}' is a linear resource and cannot be captured: the release obligation would leave the scope that owes it"
                ),
            }
        }
        None if loss.kind == LossKind::Captured => format!(
            "{with}a linear resource cannot be captured: the release obligation would leave the scope that owes it"
        ),
        None => format!(
            "{with}'{}' discards a linear resource; bind it so it can be released",
            routine.name
        ),
    };
    let declared = routine.origins.locals.get(&loss.local);
    LoweringError::with_kind(LoweringErrorKind::Ownership, message)
        .with_fallback_origin(declared.or(routine.origins.routine.as_ref()).cloned())
}
