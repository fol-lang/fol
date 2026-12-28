//! Emits the routines of a program in shares, many at the same time.
//!
//! A share has queues, texts and names of its own. The shares are joined in the
//! order of the routines, and how a program is split depends on its routines
//! alone, so its object is always the same.

use super::places::renumber;
use super::{emit_reachable, ModuleContext};
use crate::direct::translate::boundary::CBoundary;
use crate::BackendResult;
use asma::ir::FunctionItem;
use fol_lower::LoweredRoutineId;
use std::collections::BTreeSet;

/// How many shares a program is split into at most.
const SHARES: usize = 64;

/// The instructions that make a share worth a thread.
const LEAST_INSTRUCTIONS: usize = 2_000;

/// Emits routines, of which `exported` names the ones that other programs call.
pub fn emit_routines(
    ctx: &mut ModuleContext<'_>,
    routines: Vec<LoweredRoutineId>,
    exported: impl Fn(LoweredRoutineId) -> bool + Sync,
) -> BackendResult<()> {
    let weight = |id: &LoweredRoutineId| {
        let known = ctx.routines.get(id);
        1 + known.map_or(0, |routine| routine.instructions.len())
    };
    let mut shares = fol_stack::split_shares(routines, SHARES, LEAST_INSTRUCTIONS, weight);
    if shares.len() < 2 {
        let share = shares.pop().unwrap_or_default();
        return emit_share(ctx, share, &exported);
    }
    let base: &ModuleContext<'_> = ctx;
    let shares = (1..).zip(shares).collect();
    let parts = fol_stack::map_parallel(shares, |(number, share)| {
        let mut part = base.clone();
        part.share = number;
        part.c_boundary = CBoundary::of_part(number);
        emit_share(&mut part, share, &exported).map(|()| part)
    });
    for part in parts {
        ctx.join(part?);
    }
    Ok(())
}

fn emit_share(
    ctx: &mut ModuleContext<'_>,
    share: Vec<LoweredRoutineId>,
    exported: &impl Fn(LoweredRoutineId) -> bool,
) -> BackendResult<()> {
    share
        .into_iter()
        .try_for_each(|id| emit_reachable(ctx, id, exported(id)))
}

/// Appends the keys of `new` that were not queued before.
fn queue<T: Ord + Clone>(queued: &mut BTreeSet<T>, pending: &mut Vec<T>, new: Vec<T>) {
    for key in new {
        if queued.insert(key.clone()) {
            pending.push(key);
        }
    }
}

impl ModuleContext<'_> {
    /// Adds what a share emitted.
    fn join(&mut self, mut part: Self) {
        let files = self.files.join(part.files);
        let bodies = part.unfinished.iter_mut().map(|body| &mut body.items);
        let functions = part.text.functions.iter_mut().map(|one| &mut one.items);
        for item in bodies.chain(functions).flatten() {
            if let FunctionItem::Inst(inst) = item {
                renumber(inst, &files);
            }
        }
        // Two shares may both hold the function that finds a C symbol.
        let known = &self.import_resolvers;
        let functions = &mut part.text.functions;
        functions.retain(|one| !known.contains(&one.name));
        self.import_resolvers.append(&mut part.import_resolvers);
        self.text.functions.append(functions);
        self.native_text.append(&mut part.native_text);
        self.unfinished.append(&mut part.unfinished);
        self.c_boundary.join(part.c_boundary);
        self.constants.join(part.constants);

        self.routine_thunks.append(&mut part.routine_thunks);
        self.closure_thunks.append(&mut part.closure_thunks);
        self.spawn_thunks.append(&mut part.spawn_thunks);
        self.async_thunks.append(&mut part.async_thunks);
        self.env_drops.append(&mut part.env_drops);
        macro_rules! join_queues {
            ($($queued:ident $pending:ident;)*) => {
                $(queue(&mut self.$queued, &mut self.$pending, part.$pending);)*
            };
        }
        join_queues! {
            queued_drop_types pending_drop_types;
            queued_drop_recovers pending_drop_recovers;
            queued_inc_types pending_inc_types;
            queued_clone_types pending_clone_types;
            queued_cmp_types pending_cmp_types;
            queued_ord_types pending_ord_types;
            queued_fmt_types pending_fmt_types;
            queued_default_types pending_default_types;
            queued_logic_row_cmps pending_logic_row_cmps;
            queued_logic_call_thunks pending_logic_call_thunks;
        }
    }
}
