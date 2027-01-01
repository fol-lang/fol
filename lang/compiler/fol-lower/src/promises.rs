//! Checks what routines promise never to do: `no_panic`, `no_alloc`, `no_io`.
//!
//! A promise is followed through every call. An instruction breaks it unless it
//! is known to keep it.

mod demands;
mod flow;

use crate::{
    control::{LoweredInstrKind, LoweredRoutine, SourcePlace},
    ids::{LoweredInstrId, LoweredRoutineId, LoweredTypeId},
    LoweredPackage, LoweredWorkspace, LoweringError, LoweringErrorKind, LoweringResult,
};
use flow::Flow;
use fol_parser::ast::Promise;
use std::collections::{BTreeMap, BTreeSet};

/// What proofs have shown about routines, by their FOL paths.
#[derive(Debug, Clone, Default)]
pub struct ProvenRoutines {
    /// Those that end without a fault for all arguments.
    pub total: BTreeSet<String>,
    /// Those that end without a fault for arguments that meet their `req`.
    pub guarded: BTreeSet<String>,
    /// The calls of each caller whose arguments meet the `req` of the callee.
    pub calls: BTreeMap<String, BTreeSet<LoweredInstrId>>,
}

/// Checks every promise in `workspace`, generic routines by their instances.
pub fn check_promises(workspace: &LoweredWorkspace, proven: &ProvenRoutines) -> LoweringResult<()> {
    let promises = workspace.packages().any(|package| {
        let generic = package.generic_routines.values();
        let mut routines = package.routine_decls.values().chain(generic);
        routines.any(|routine| !routine.promises.is_empty())
    });
    if !promises {
        return Ok(());
    }
    let workspace = workspace.monomorphize_all_generics()?;
    let checker = Checker::new(&workspace, proven);
    let mut errors = Vec::new();
    for (&id, known) in &checker.routines {
        for &promise in &known.routine.promises {
            if let Some(error) = checker.breach(id, promise) {
                if !errors.contains(&error) {
                    errors.push(error);
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

struct Known<'a> {
    routine: &'a LoweredRoutine,
    path: Option<String>,
}

/// A routine on the way from one that promises something.
#[derive(Clone, Copy)]
struct Step {
    id: LoweredRoutineId,
    /// Whether a proof shows that this call of it ends without a fault.
    proved: bool,
    from: Option<usize>,
}

/// What breaks a promise, and where.
type Breach = (String, Option<SourcePlace>);

struct Checker<'a> {
    workspace: &'a LoweredWorkspace,
    proven: &'a ProvenRoutines,
    routines: BTreeMap<LoweredRoutineId, Known<'a>>,
    named: BTreeMap<LoweredTypeId, LoweredTypeId>,
}

impl<'a> Checker<'a> {
    fn new(workspace: &'a LoweredWorkspace, proven: &'a ProvenRoutines) -> Self {
        let known = |package: &'a LoweredPackage| {
            package.routine_decls.iter().map(move |(&id, routine)| {
                let path = workspace.routine_fol_path(package, routine);
                (id, Known { routine, path })
            })
        };
        let mut routines: BTreeMap<_, _> = workspace.packages().flat_map(known).collect();
        // A path that several declarations share says nothing of any of them.
        let mut places: BTreeMap<String, BTreeSet<_>> = BTreeMap::new();
        for Known { routine, path } in routines.values() {
            if let Some(path) = path {
                let at = routine.declared_at.as_ref();
                let at = at.map(|at| (at.file.clone(), at.line, at.column));
                places.entry(path.clone()).or_default().insert(at);
            }
        }
        for known in routines.values_mut() {
            known.path = known.path.take().filter(|path| places[path].len() == 1);
        }
        Self {
            workspace,
            proven,
            routines,
            named: workspace.named_targets(),
        }
    }

    /// The error of `root` for `promise`, unless it keeps it.
    fn breach(&self, root: LoweredRoutineId, promise: Promise) -> Option<LoweringError> {
        let proved = self.is_total(root) || self.is_guarded(root);
        let mut steps = vec![Step {
            id: root,
            proved,
            from: None,
        }];
        let mut seen = BTreeSet::from([(root, proved)]);
        let mut next = 0;
        while let Some(&step) = steps.get(next) {
            match self.look(step, promise) {
                Ok(callees) => {
                    for (id, proved) in callees {
                        if seen.insert((id, proved)) {
                            steps.push(Step {
                                id,
                                proved,
                                from: Some(next),
                            });
                        }
                    }
                }
                Err((what, place)) => {
                    return Some(self.error(&steps, next, promise, &what, place));
                }
            }
            next += 1;
        }
        None
    }

    /// The calls to follow from `step`, or what breaks `promise` in it.
    fn look(&self, step: Step, promise: Promise) -> Result<Vec<(LoweredRoutineId, bool)>, Breach> {
        let Some(known) = self.routines.get(&step.id) else {
            return Err(("is not known here".to_string(), None));
        };
        let routine = known.routine;
        if routine.body_left_out {
            return Err(("has a body that was not read".to_string(), None));
        }
        if let Some(asm) = &routine.asm_spec {
            let is_promised = routine.promises.contains(&promise);
            if !is_promised {
                let what = format!(
                    "is an `asm` routine that does not promise `{}`",
                    promise.word()
                );
                return Err((what, None));
            }
            if step.from.is_some() || !asm.has_fallback {
                return Ok(Vec::new());
            }
        }

        let flow = Flow::new(routine);
        let mut callees = Vec::new();
        for block in flow.blocks() {
            for &id in &block.instructions {
                let Some(instr) = routine.instructions.get(id) else {
                    continue;
                };
                let demands = self.instr_demands(routine, &flow, block.id, instr);
                let is_excused = promise == Promise::NoPanic
                    && step.proved
                    && demands::is_covered_by_proofs(&instr.kind);
                if let Some(what) = demands.of(promise).filter(|_| !is_excused) {
                    return Err((what, routine.place(id).cloned()));
                }
                let is_call = matches!(instr.kind, LoweredInstrKind::Call { .. });
                for callee in demands.calls {
                    let proved = self.is_total(callee)
                        || is_call && step.proved
                        || self.is_guarded(callee) && self.meets_req(known, id);
                    if !self.promises_itself(callee, promise, proved) {
                        callees.push((callee, proved));
                    }
                }
            }
            if let Some(terminator) = &block.terminator {
                let (demands, place) = self.terminator_demands(routine, terminator);
                let is_excused = promise == Promise::NoPanic && step.proved;
                if let Some(what) = demands.of(promise).filter(|_| !is_excused) {
                    return Err((what, place));
                }
            }
        }
        match self.release_demand(routine, promise) {
            Some(what) => Err((what, None)),
            None => Ok(callees),
        }
    }

    /// Whether `callee` makes the promise and is checked for it on its own.
    fn promises_itself(&self, callee: LoweredRoutineId, promise: Promise, proved: bool) -> bool {
        let known = self.routines.get(&callee);
        known.is_some_and(|known| known.routine.promises.contains(&promise))
            && (promise != Promise::NoPanic || proved || !self.is_guarded(callee))
    }

    fn is_listed(&self, id: LoweredRoutineId, list: &BTreeSet<String>) -> bool {
        let path = self.routines.get(&id).and_then(|known| known.path.as_ref());
        path.is_some_and(|path| list.contains(path))
    }

    fn is_total(&self, id: LoweredRoutineId) -> bool {
        self.is_listed(id, &self.proven.total)
    }

    fn is_guarded(&self, id: LoweredRoutineId) -> bool {
        self.is_listed(id, &self.proven.guarded)
    }

    fn meets_req(&self, caller: &Known<'_>, call: LoweredInstrId) -> bool {
        let path = caller.path.as_ref();
        let calls = path.and_then(|path| self.proven.calls.get(path));
        calls.is_some_and(|calls| calls.contains(&call))
    }

    fn error(
        &self,
        steps: &[Step],
        last: usize,
        promise: Promise,
        what: &str,
        place: Option<SourcePlace>,
    ) -> LoweringError {
        let mut way = Vec::new();
        let mut at = last;
        while let Some(from) = steps[at].from {
            way.push(self.called(steps[at].id));
            at = from;
        }
        let mut message = format!(
            "{} promises `{}`, but it ",
            self.called(steps[0].id),
            promise.word()
        );
        for name in way.iter().rev() {
            message.push_str(&format!("calls {name}, which "));
        }
        message.push_str(what);
        if let Some(place) = place {
            let file = self.workspace.shown_file(&place.file);
            message.push_str(&format!(" ({file}:{})", place.line));
        }
        let end = steps[last];
        if promise == Promise::NoPanic && !end.proved && self.is_guarded(end.id) {
            message.push_str("; no proof shows that this call keeps its `req`");
        }
        let root = self.routines.get(&steps[0].id);
        match root.and_then(|root| root.routine.declared_at.clone()) {
            Some(origin) => {
                LoweringError::with_origin(LoweringErrorKind::BrokenPromise, message, origin)
            }
            None => LoweringError::with_kind(LoweringErrorKind::BrokenPromise, message),
        }
    }

    /// What a message calls a routine.
    fn called(&self, id: LoweredRoutineId) -> String {
        let Some(known) = self.routines.get(&id) else {
            return "a routine".to_string();
        };
        let routine = known.routine;
        if routine.symbol_id.is_none() && routine.name.starts_with("__anon_") {
            return "an anonymous routine".to_string();
        }
        if routine.symbol_id.is_none() && routine.name.starts_with("__release_") {
            return "the release of a value".to_string();
        }
        match routine.receiver_type {
            Some(receiver) => {
                let receiver = self.peeled_id(receiver);
                let receiver = self.workspace.type_table().render_type(receiver);
                format!("`{receiver}.{}`", routine.name)
            }
            None => format!("`{}`", routine.name),
        }
    }
}
