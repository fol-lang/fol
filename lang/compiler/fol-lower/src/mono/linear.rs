//! Linear values in the instances of generic routines.
//!
//! An instance owes for the values of its type parameters what a routine that
//! names the type owes: each value of a type with `lin` is given away or
//! released on every way through the body.

use super::{GenericBindings, Template};
use crate::{
    control::LoweredRoutine,
    finalize::{linear_losses, named_types, Loss, LossKind, Owners},
    types::LoweredTypeTable,
    LoweredPackage, LoweringError, LoweringErrorKind,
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
    let owners = Owners::linear(type_table, &named);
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
            let with = format!("with '{concrete}' for '{parameter}'");
            return Err(lost(&with, &routine, &loss));
        }
    }
    Ok(())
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
                    "{with}, the scope ends while still holding the linear resource '{place}'; release it with a consuming call or pass it on"
                ),
                LossKind::MayEnd => format!(
                    "{with}, the scope may end while still holding the linear resource '{place}'; every path must release it or pass it on"
                ),
                LossKind::Replaced => format!(
                    "{with}, assigning over '{place}' would drop a linear resource without releasing it"
                ),
                LossKind::Captured => format!(
                    "{with}, '{place}' is a linear resource and cannot be captured: the release obligation would leave the scope that owes it"
                ),
            }
        }
        None => format!(
            "{with}, '{}' discards a linear resource; bind it so it can be released",
            routine.name
        ),
    };
    let declared = routine.origins.locals.get(&loss.local);
    LoweringError::with_kind(LoweringErrorKind::Ownership, message)
        .with_fallback_origin(declared.or(routine.origins.routine.as_ref()).cloned())
}
