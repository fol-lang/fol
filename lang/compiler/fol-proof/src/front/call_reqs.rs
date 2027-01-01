//! Proves at every call that the `req` of the callee holds, and collects the
//! calls that a release build may send to a copy without checks.

use std::collections::{BTreeMap, BTreeSet};

use fol_kernel::{BinderInfo, ExprId, ExprKind, NameId};
use fol_logic::{Expr, Literal};
use fol_lower::{
    LoweredBinaryOp, LoweredBlockId, LoweredBuiltinType, LoweredInstr, LoweredInstrId,
    LoweredInstrKind, LoweredLocalId, LoweredLogic, LoweredOperand, LoweredRoutine,
    LoweredRoutineId, LoweredTerminator, LoweredType, LoweredUnaryOp, LoweredWorkspace,
};

use super::collect::{FunContract, ProofInput};
use super::contracts::auto_prove_spec;
use super::run::{locate, ProofOutcome};
use crate::engine::{kernel_limits, Engine, DEFAULT_FUEL};
use crate::error::{LawFault, LawUnproven, ProofError, ProofErrorKind};
use crate::pre::{BinOp, Path, Span, Term, TermKind, UnOp};
use crate::reflect::cfg::{dominators, reachable, successors, uses_defs};
use crate::reflect::{ReflectedFn, Reflector};
use crate::scope::{LocalKind, Scope};
use crate::session::Session;

struct CalleeReqInfo {
    path: String,
    spec_kname: NameId,
    is_verified_guarded: bool,
    file: String,
    span: Span,
}

/// A call whose contract is to be proved.
struct CallSite {
    block: LoweredBlockId,
    instr: LoweredInstrId,
    callee: LoweredRoutineId,
    args: Vec<LoweredLocalId>,
    /// The caller waits for the result, so the call may run without checks.
    is_direct: bool,
}

impl CallSite {
    fn place(&self) -> Place {
        Place::new(self.block, self.instr)
    }
}

/// Checks the calls of routines with a `req`, which has to hold under the
/// conditions on the way to the call and the `req` of the caller. Calls where
/// that is not proved are a `V1008`.
pub(super) fn verify_call_site_reqs(
    session: &mut Session,
    reflector: Option<&mut Reflector<'_>>,
    ws: Option<&LoweredWorkspace>,
    input: &ProofInput,
    out: &mut ProofOutcome,
) {
    let (Some(reflector), Some(ws)) = (reflector, ws) else {
        return;
    };
    let with_req = input.contracts.iter().filter(|c| !c.requires.is_empty());
    let contracts: BTreeMap<&str, &FunContract> =
        with_req.map(|c| (c.routine.as_str(), c)).collect();
    if out.verified_guarded_routines.is_empty() && contracts.is_empty() {
        return;
    }
    let specs = specs_of(session, ws);
    let callees = callees_with_req(ws, &specs, &contracts, out);
    if callees.is_empty() {
        return;
    }

    let proved = proved_specs(session, out);
    let has_assumed = specs.values().any(|spec| !proved.contains(spec));
    let entry_pkg = ws.entry_package();
    for (routine, rule) in entry_pkg.logic.iter().flat_map(rules_that_call) {
        if let Some(callee) = callees.get(&routine) {
            let error = unchecked_use(rule, callee, format!("called by the rules of `{rule}`"));
            report(out, input, "", callee, error);
        }
    }
    for caller in entry_pkg.routine_decls.values() {
        let sites = call_sites(caller, &callees);
        let mut values = values_in(caller);
        values.retain(|routine| callees.contains_key(routine));
        if caller.asm_spec.is_some() || (sites.is_empty() && values.is_empty()) {
            continue;
        }
        let Some(caller_path) = ws.routine_fol_path(entry_pkg, caller) else {
            continue;
        };
        let unit = caller.source_unit_id.and_then(|sid| {
            let mut units = entry_pkg.source_units.iter();
            units.find(|unit| unit.source_unit_id == sid)
        });
        let caller_file = unit.map(|unit| unit.path.clone()).unwrap_or_default();
        for callee in values.iter().map(|routine| &callees[routine]) {
            let error = unchecked_use(&caller_path, callee, "taken as a value".to_string());
            report(out, input, &caller_file, callee, error);
        }
        let premise = spec_of(session, &caller_path);
        // Without a proof of its own contract, a caller has no copy whose calls
        // may rest on the `req` of it.
        let has_contract = contracts.contains_key(caller_path.as_str());
        let is_kept = !has_contract || out.verified_guarded_routines.contains_key(&caller_path);
        let caller = Caller {
            ws,
            cfg: CallerCfgInfo::build(caller),
            premise,
            specs: &specs,
            proved: &proved,
        };
        let mut open = Vec::new();
        for site in sites {
            let callee = &callees[&site.callee];
            let mut prove =
                |wanted| prove_call(&mut session.engine, &site, callee, &caller, wanted);
            match prove(Wanted::Proved) {
                Ok(()) => keep_call(out, &caller_path, callee, &site, is_kept),
                Err(_) if has_assumed && prove(Wanted::Kept).is_ok() => {}
                Err(goal) => open.push((site, goal)),
            }
        }
        if open.is_empty() {
            continue;
        }
        let proof = proof_of_caller(session, reflector, &caller_path, has_contract, out);
        let proof = proof.unwrap_or_default();
        for (site, goal) in open {
            let callee = &callees[&site.callee];
            // A proof that applies the contract of the callee shows its `req`.
            let engine = &mut session.engine;
            if proof.is_about(&site, callee, &caller.cfg)
                && prove_call(engine, &site, callee, &caller, Wanted::Broken).is_err()
            {
                let is_kept = is_kept && !proof.is_assumed;
                keep_call(out, &caller_path, callee, &site, is_kept);
                continue;
            }
            let error = unproved_call(&caller_path, callee, &goal);
            report(out, input, &caller_file, callee, error);
        }
    }
}

/// Notes that a call may run without checks.
fn keep_call(
    out: &mut ProofOutcome,
    caller: &str,
    callee: &CalleeReqInfo,
    site: &CallSite,
    is_kept: bool,
) {
    if callee.is_verified_guarded && is_kept && site.is_direct {
        let calls = out.verified_call_sites.entry(caller.to_string());
        calls.or_default().insert(site.instr);
    }
}

fn spec_of(session: &mut Session, path: &str) -> Option<NameId> {
    let segments: Vec<String> = path.split("::").map(str::to_string).collect();
    let name = crate::names::kernel_path(&segments);
    let name = session.engine.k.store.name(&name);
    session.engine.globals.specs.get(&name).copied()
}

/// The theorems with the contracts of routines.
type Specs = BTreeMap<LoweredRoutineId, NameId>;

fn specs_of(session: &mut Session, ws: &LoweredWorkspace) -> Specs {
    let mut specs = Specs::new();
    for pkg in ws.packages() {
        for (&id, routine) in &pkg.routine_decls {
            let path = ws.routine_fol_path(pkg, routine);
            let spec = path.and_then(|path| spec_of(session, &path));
            specs.extend(spec.map(|spec| (id, spec)));
        }
    }
    specs
}

/// The contracts that the kernel accepted without an axiom.
fn proved_specs(session: &mut Session, out: &ProofOutcome) -> BTreeSet<NameId> {
    let proved = out.verdicts.iter();
    let proved = proved.filter(|v| v.accepted && !v.assumed && v.axioms.is_empty());
    let routines = proved.filter_map(|v| v.path.strip_suffix("::spec"));
    routines
        .filter_map(|routine| spec_of(session, routine))
        .collect()
}

/// A caller with what is known from its contract and those of what it calls.
struct Caller<'a> {
    ws: &'a LoweredWorkspace,
    cfg: CallerCfgInfo<'a>,
    premise: Option<NameId>,
    specs: &'a Specs,
    proved: &'a BTreeSet<NameId>,
}

fn callees_with_req(
    ws: &LoweredWorkspace,
    specs: &Specs,
    contracts: &BTreeMap<&str, &FunContract>,
    out: &ProofOutcome,
) -> BTreeMap<LoweredRoutineId, CalleeReqInfo> {
    let mut callees = BTreeMap::new();
    for pkg in ws.packages() {
        for (&id, routine) in &pkg.routine_decls {
            if routine.asm_spec.is_some() {
                continue;
            }
            let Some(path) = ws.routine_fol_path(pkg, routine) else {
                continue;
            };
            let is_verified_guarded = out.verified_guarded_routines.contains_key(&path);
            let contract = contracts.get(path.as_str());
            if !is_verified_guarded && contract.is_none() {
                continue;
            }
            let Some(&spec_kname) = specs.get(&id) else {
                continue;
            };
            let (file, span) = match contract {
                Some(c) => (c.file.clone(), c.span),
                None => (String::new(), Span::default()),
            };
            let info = CalleeReqInfo {
                path,
                spec_kname,
                is_verified_guarded,
                file,
                span,
            };
            callees.insert(id, info);
        }
    }
    callees
}

/// The calls of these routines, now or in a task.
fn call_sites(
    caller: &LoweredRoutine,
    callees: &BTreeMap<LoweredRoutineId, CalleeReqInfo>,
) -> Vec<CallSite> {
    let mut sites = Vec::new();
    for block in caller.blocks.iter() {
        for &id in &block.instructions {
            let kind = caller.instructions.get(id).map(|instr| &instr.kind);
            let Some(
                LoweredInstrKind::Call { callee, args, .. }
                | LoweredInstrKind::AsyncCall { callee, args, .. }
                | LoweredInstrKind::SpawnCall { callee, args, .. },
            ) = kind
            else {
                continue;
            };
            if callees.contains_key(callee) {
                sites.push(CallSite {
                    block: block.id,
                    instr: id,
                    callee: *callee,
                    args: args.clone(),
                    is_direct: matches!(kind, Some(LoweredInstrKind::Call { .. })),
                });
            }
        }
    }
    sites
}

/// The routines that a caller takes as values.
fn values_in(caller: &LoweredRoutine) -> BTreeSet<LoweredRoutineId> {
    let kinds = caller.instructions.iter().map(|instr| &instr.kind);
    let values = kinds.filter_map(|kind| match kind {
        LoweredInstrKind::RoutineRef { routine } | LoweredInstrKind::ClosureRef { routine, .. } => {
            Some(*routine)
        }
        _ => None,
    });
    values.collect()
}

/// The names of the rules that call each routine.
fn rules_that_call(logic: &LoweredLogic) -> BTreeMap<LoweredRoutineId, &str> {
    let mut callers = BTreeMap::new();
    for relation in &logic.program.program().relations {
        let clauses = relation
            .rules()
            .into_iter()
            .flat_map(|rules| &rules.clauses);
        for literal in clauses.flat_map(|clause| &clause.body) {
            let Literal::Compare(compare) = literal else {
                continue;
            };
            let mut open = vec![&compare.lhs, &compare.rhs];
            while let Some(expr) = open.pop() {
                match expr {
                    Expr::Neg { operand, .. } => open.push(operand),
                    Expr::Arith { lhs, rhs, .. } => open.extend([&**lhs, &**rhs]),
                    Expr::Call { function, args } => {
                        open.extend(args);
                        let routine = logic.functions.get(function.index());
                        callers.extend(routine.map(|&routine| (routine, relation.name.as_str())));
                    }
                    Expr::Var(_) | Expr::Const(_) => {}
                }
            }
        }
    }
    callers
}

/// A use of a routine where its `req` cannot be checked.
fn unchecked_use(user: &str, callee: &CalleeReqInfo, place: String) -> ProofError {
    broken_req(user, callee, LawFault::Unchecked { place })
}

fn unproved_call(caller: &str, callee: &CalleeReqInfo, goal: &str) -> ProofError {
    let path = &callee.path;
    let fault = LawFault::Missing {
        law_text: format!("call to `{path}` from `{caller}` does not prove precondition:\n{goal}"),
        generics: Vec::new(),
        tried: vec!["call-site guard + lia".to_string()],
    };
    broken_req(caller, callee, fault)
}

fn broken_req(caller: &str, callee: &CalleeReqInfo, fault: LawFault) -> ProofError {
    let path = &callee.path;
    ProofError {
        decl: format!("{caller} -> {path}"),
        span: Span::default(),
        kind: ProofErrorKind::LawUnproven(Box::new(LawUnproven {
            standard: "contract".to_string(),
            law: "req".to_string(),
            ty: path.clone(),
            generics: Vec::new(),
            fault,
        })),
    }
}

/// Adds an error at the caller, or at the callee if the file of the caller is
/// not known.
fn report(
    out: &mut ProofOutcome,
    input: &ProofInput,
    file: &str,
    callee: &CalleeReqInfo,
    error: ProofError,
) {
    let is_known = !file.is_empty() && input.sources.contains_key(file);
    let file = if is_known { file } else { &callee.file };
    let span = match file == callee.file {
        true => callee.span,
        false => Span::default(),
    };
    let error = ProofError { span, ..error };
    out.diagnostics.push(locate(input, file, error));
}

/// What the proof that a caller never fails rests on.
#[derive(Default)]
struct CallerProof {
    /// The contracts it applies, with how many constants their arguments start
    /// with.
    applied: Vec<(NameId, usize)>,
    is_assumed: bool,
}

impl CallerProof {
    /// Whether it may have applied the contract of the callee to this call.
    fn is_about(&self, site: &CallSite, callee: &CalleeReqInfo, cfg: &CallerCfgInfo) -> bool {
        let mut builder = TermBuilder::new(cfg, site, true);
        for &arg in &site.args {
            builder.term_for_local(arg, site.place(), 0);
        }
        let is_constant = builder.free_locals.is_empty();
        self.applied.iter().any(|&(spec, constants)| {
            spec == callee.spec_kname && (is_constant || constants < site.args.len())
        })
    }
}

/// Proves that a caller never fails, whatever its parameters are.
fn total_proof(
    session: &mut Session,
    rfn: &ReflectedFn,
    namespace: &[String],
) -> Option<CallerProof> {
    let mark = session.engine.statement_checkpoint();
    session.engine.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let proof = prove_total(&mut session.engine, rfn, namespace);
    let proof = proof.map(|proof| CallerProof {
        applied: session.applied_contracts(proof),
        is_assumed: session.rests_on_axiom(proof),
    });
    session.engine.discard_statement(mark);
    proof
}

fn prove_total(e: &mut Engine, rfn: &ReflectedFn, namespace: &[String]) -> Option<ExprId> {
    let mut ty = e.find(rfn.kernel)?.ty;
    let mut params = Vec::new();
    let mut names = rfn.params.iter().map(|(name, _)| name.clone());
    while let ExprKind::Pi(n, bi, d, b) = e.k.store.kind(ty) {
        let own = (bi == BinderInfo::Default).then(|| names.next()).flatten();
        let name = own.unwrap_or_else(|| e.k.store.render_name(n));
        let param = e.mk_local(&name, d, bi);
        params.push(param);
        ty = e.k.store.instantiate1(b, param);
    }
    let (returned, error) = e.peel_out(ty)?;
    let result = e.mk_local("_res", returned, BinderInfo::Default);
    let any = e.cnst(e.n.true_, &[]);
    let any = e.k.store.mk_lambda_fvars(&[result], any);
    let routine = e.k.store.mk_const(rfn.kernel, &[]);
    let call = e.app(routine, &params);
    let holds = e.k.store.name("out.holds");
    let holds = e.k.store.mk_const(holds, &[]);
    let holds = e.app(holds, &[returned, error, call, any]);
    let (span, kernel) = (Span::default(), rfn.kernel);
    let proof = auto_prove_spec(e, kernel, &params, &[], holds, &[], namespace, span).ok()?;
    let expected = e.k.store.mk_pi_fvars(&params, holds);
    let limits = kernel_limits(DEFAULT_FUEL);
    let mut checker = fol_kernel::TypeChecker::new(&mut e.k.store, &e.k.env, limits);
    let found = checker.check(proof).ok()?;
    checker.is_def_eq(found, expected).ok()?.then_some(proof)
}

/// The proof that a caller never fails, if there is one.
fn proof_of_caller(
    session: &mut Session,
    reflector: &mut Reflector<'_>,
    caller: &str,
    has_contract: bool,
    out: &ProofOutcome,
) -> Option<CallerProof> {
    let theorem = out.verified_total_routines.get(caller);
    let theorem = theorem.or_else(|| out.verified_guarded_routines.get(caller));
    if let Some(theorem) = theorem {
        let theorem = session.record(theorem)?.kernel;
        let proof = session.engine.k.env.find(theorem)?.value()?;
        return Some(CallerProof {
            applied: session.applied_contracts(proof),
            is_assumed: false,
        });
    }
    if has_contract {
        return None;
    }
    reflector.reflect(session, caller).ok()?;
    let reflected = reflector.reflected(caller)?.clone();
    let namespace = caller.rsplit_once("::").map(|(head, _)| head);
    let namespace = namespace.into_iter().flat_map(|head| head.split("::"));
    let namespace: Vec<String> = namespace.map(str::to_string).collect();
    total_proof(session, &reflected, &namespace)
}

/// A place in a routine: an instruction, or the end of a block.
#[derive(Clone, Copy)]
struct Place {
    block: LoweredBlockId,
    instr: Option<LoweredInstrId>,
}

impl Place {
    fn new(block: LoweredBlockId, instr: LoweredInstrId) -> Self {
        let instr = Some(instr);
        Self { block, instr }
    }
}

struct ShortCircuitDef {
    is_and: bool,
    /// The operands, with where each becomes the result.
    left: (LoweredLocalId, Place),
    right: (LoweredLocalId, Place),
}

/// Where the value of a local is read.
struct Read {
    at: Place,
    local: LoweredLocalId,
}

struct CallerCfgInfo<'a> {
    routine: &'a LoweredRoutine,
    preds: BTreeMap<LoweredBlockId, Vec<LoweredBlockId>>,
    idom: BTreeMap<LoweredBlockId, LoweredBlockId>,
    /// The instructions that change each local.
    changes: BTreeMap<LoweredLocalId, Vec<(LoweredBlockId, LoweredInstrId)>>,
    short_circuits: BTreeMap<LoweredLocalId, ShortCircuitDef>,
}

/// The locals that an instruction gives a value, changes in place or lends for
/// that.
fn changed_locals(instr: &LoweredInstr) -> Vec<LoweredLocalId> {
    let (_, mut changed) = uses_defs(&instr.kind, instr.result);
    if let LoweredInstrKind::RelationOp { base, .. }
    | LoweredInstrKind::StoreMutexValue { mutex: base, .. }
    | LoweredInstrKind::StoreDeref { pointer: base, .. } = &instr.kind
    {
        changed.push(*base);
    }
    changed
}

impl<'a> CallerCfgInfo<'a> {
    fn build(routine: &'a LoweredRoutine) -> Self {
        let mut succs = BTreeMap::new();
        let mut changes: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for block in routine.blocks.iter() {
            let next = block.terminator.as_ref().map(successors);
            succs.insert(block.id, next.unwrap_or_default());
            for &id in &block.instructions {
                let instr = routine.instructions.get(id);
                for local in instr.map(changed_locals).unwrap_or_default() {
                    changes.entry(local).or_default().push((block.id, id));
                }
            }
        }
        let ids: Vec<LoweredBlockId> = succs.keys().copied().collect();
        let live = reachable(&succs, routine.entry_block);
        let doms = dominators(&succs, &ids, routine.entry_block, &live);
        let mut preds: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (&block, next) in succs.iter().filter(|(block, _)| live.contains(block)) {
            for &to in next {
                preds.entry(to).or_default().push(block);
            }
        }
        let closest = |(&block, above): (&LoweredBlockId, &BTreeSet<LoweredBlockId>)| {
            let above = above.iter().copied().filter(|&one| one != block);
            Some((block, above.max_by_key(|one| doms[one].len())?))
        };
        let idom = doms.iter().filter_map(closest).collect();
        let mut info = Self {
            routine,
            preds,
            idom,
            changes,
            short_circuits: BTreeMap::new(),
        };
        let found = info.changes.keys();
        let found = found.filter_map(|&local| Some((local, info.short_circuit(local)?)));
        info.short_circuits = found.collect();
        info
    }

    fn instr(&self, id: LoweredInstrId) -> Option<&'a LoweredInstrKind> {
        self.routine.instructions.get(id).map(|instr| &instr.kind)
    }

    /// The operands of an `and` or `or` whose result is this local, which both
    /// of them are stored to.
    fn short_circuit(&self, local: LoweredLocalId) -> Option<ShortCircuitDef> {
        let &[one, two] = self.changes.get(&local)?.as_slice() else {
            return None;
        };
        [(one, two), (two, one)].into_iter().find_map(
            |((left_block, left_id), (right_block, right_id))| {
                let value = |id| match self.instr(id) {
                    Some(LoweredInstrKind::StoreLocal { value, .. }) => Some(*value),
                    _ => None,
                };
                let (left, right) = (value(left_id)?, value(right_id)?);
                let Some(LoweredTerminator::Branch {
                    condition,
                    then_block,
                    else_block,
                }) = self.routine.blocks.get(left_block)?.terminator
                else {
                    return None;
                };
                let Some(LoweredTerminator::Jump { target }) =
                    self.routine.blocks.get(right_block)?.terminator
                else {
                    return None;
                };
                let is_and = (then_block, else_block) == (right_block, target);
                let is_or = (else_block, then_block) == (right_block, target);
                (condition == left && (is_and || is_or)).then_some(ShortCircuitDef {
                    is_and,
                    left: (left, Place::new(left_block, left_id)),
                    right: (right, Place::new(right_block, right_id)),
                })
            },
        )
    }

    fn dominates(&self, above: LoweredBlockId, mut block: LoweredBlockId) -> bool {
        while block != above {
            match self.idom.get(&block) {
                Some(&next) => block = next,
                None => return false,
            }
        }
        true
    }

    /// Whether one place is passed on every way to another.
    fn precedes(&self, one: Place, two: Place) -> bool {
        if one.block != two.block {
            return self.dominates(one.block, two.block);
        }
        let position = |place: Place| {
            let block = self.routine.blocks.get(place.block)?;
            let mut instructions = block.instructions.iter();
            instructions.position(|&one| Some(one) == place.instr)
        };
        match (position(one), position(two)) {
            (Some(one), Some(two)) => one < two,
            (one, _) => one.is_some(),
        }
    }

    /// The one instruction that gives a local the value that it has at a place.
    fn only_change(&self, local: LoweredLocalId, at: Place) -> Option<Place> {
        let is_param = self.routine.params.contains(&local);
        let &[change] = self.changes.get(&local)?.as_slice() else {
            return None;
        };
        let change = Place::new(change.0, change.1);
        (!is_param && self.precedes(change, at)).then_some(change)
    }

    fn instr_at(&self, place: Place) -> Option<&'a LoweredInstrKind> {
        self.instr(place.instr?)
    }

    /// The operands that a local is the `and` or `or` of at a place.
    fn operands_at(&self, local: LoweredLocalId, at: Place) -> Option<&ShortCircuitDef> {
        let both = self.short_circuits.get(&local)?;
        let (left, right) = (both.left.1.block, both.right.1.block);
        let is_after = at.block != left && at.block != right && self.dominates(left, at.block);
        is_after.then_some(both)
    }

    /// The instruction whose result a local is at a place, also by way of a
    /// variable that is stored to once.
    fn value_of(&self, local: LoweredLocalId, at: Place) -> Option<Place> {
        let change = self.only_change(local, at)?;
        match self.instr_at(change)? {
            LoweredInstrKind::StoreLocal { value, .. } => self.only_change(*value, change),
            _ => Some(change),
        }
    }

    /// Whether nothing between a read and the call changes what was read. What
    /// the call itself borrows still has its value.
    fn is_unchanged(&self, read: &Read, site: &CallSite) -> bool {
        if self.only_change(read.local, read.at).is_some() {
            return true;
        }
        let Some(changes) = self.changes.get(&read.local) else {
            return true;
        };
        // A read that not every way to the call passes counts from above it.
        let (mut from, mut after) = (read.at.block, read.at.instr);
        while !self.dominates(from, site.block) {
            let Some(&above) = self.idom.get(&from) else {
                return false;
            };
            (from, after) = (above, None);
        }
        let between = self.blocks_between(from, site.block);
        let place = |block: LoweredBlockId, id: LoweredInstrId| {
            let block = self.routine.blocks.get(block)?;
            block.instructions.iter().position(|&one| one == id)
        };
        let call = place(site.block, site.instr);
        changes.iter().all(|&(block, id)| {
            let borrowed = self.routine.instructions.get(id);
            let is_for_call = borrowed.is_some_and(|instr| {
                let is_borrow = matches!(instr.kind, LoweredInstrKind::ConstructBorrow { .. });
                is_borrow && instr.result.is_some_and(|made| site.args.contains(&made))
            });
            if is_for_call {
                return true;
            }
            let at = place(block, id);
            let is_late = block == site.block && at >= call;
            let is_early = block == from && after.is_none_or(|after| at <= place(from, after));
            let is_elsewhere = block != from && block != site.block;
            !between.contains(&block) && (is_late || is_early || is_elsewhere)
        })
    }

    /// The blocks that may run between the last run of one and the next of
    /// another that it dominates.
    fn blocks_between(&self, from: LoweredBlockId, to: LoweredBlockId) -> BTreeSet<LoweredBlockId> {
        let mut between = BTreeSet::new();
        if from == to {
            return between;
        }
        let mut open = vec![to];
        while let Some(block) = open.pop() {
            for &pred in self.preds.get(&block).into_iter().flatten() {
                if pred != from && between.insert(pred) {
                    open.push(pred);
                }
            }
        }
        between
    }
}

/// Turns the values that a caller works out into proof terms.
struct TermBuilder<'a> {
    cfg: &'a CallerCfgInfo<'a>,
    site: &'a CallSite,
    free_locals: BTreeSet<LoweredLocalId>,
    /// The reads that the term rests on.
    reads: Vec<Read>,
    expand_arith: bool,
}

fn term(kind: TermKind) -> Term {
    Term::new(kind, Span::default())
}

fn binary(op: BinOp, lhs: Term, rhs: Term) -> Term {
    let (lhs, rhs) = (Box::new(lhs), Box::new(rhs));
    term(TermKind::Binary { op, lhs, rhs })
}

fn unary(op: UnOp, operand: Term) -> Term {
    let operand = Box::new(operand);
    term(TermKind::Unary { op, operand })
}

fn name(segments: &[&str]) -> Term {
    let segments = segments.iter().map(|part| part.to_string()).collect();
    let span = Span::default();
    term(TermKind::Name(Path { segments, span }))
}

fn number(n: i128) -> Term {
    let digits = term(TermKind::Num(n.unsigned_abs().to_string()));
    match n < 0 {
        true => unary(UnOp::Neg, digits),
        false => digits,
    }
}

impl<'a> TermBuilder<'a> {
    fn new(cfg: &'a CallerCfgInfo<'a>, site: &'a CallSite, expand_arith: bool) -> Self {
        Self {
            cfg,
            site,
            free_locals: BTreeSet::new(),
            reads: Vec::new(),
            expand_arith,
        }
    }

    /// Whether what the term says still holds at the call, and the types of all
    /// that it names are known.
    fn is_settled(&self, types: &LocalTypes) -> bool {
        let mut reads = self.reads.iter();
        reads.all(|read| self.cfg.is_unchanged(read, self.site))
            && self.free_locals.iter().all(|&l| types.of(l).is_some())
    }

    /// The value that a local has at a place.
    fn term_for_local(&mut self, local: LoweredLocalId, at: Place, depth: usize) -> Term {
        const DEEPEST: usize = 32;
        self.reads.push(Read { at, local });
        if depth > DEEPEST {
            return self.sym_var(local);
        }
        let cfg = self.cfg;
        if let Some(both) = cfg.operands_at(local, at) {
            let lhs = self.term_for_local(both.left.0, both.left.1, depth + 1);
            let rhs = self.term_for_local(both.right.0, both.right.1, depth + 1);
            let op = if both.is_and { BinOp::And } else { BinOp::Or };
            return binary(op, lhs, rhs);
        }
        let Some(change) = cfg.only_change(local, at) else {
            return self.sym_var(local);
        };
        let mut read = |local| self.term_for_local(local, change, depth + 1);
        match cfg.instr_at(change) {
            // A variable keeps its name unless it always holds one constant.
            Some(LoweredInstrKind::StoreLocal { value, .. }) => {
                let source = cfg.only_change(*value, change);
                let source = source.and_then(|source| cfg.instr_at(source));
                match source {
                    Some(LoweredInstrKind::Const(
                        LoweredOperand::Int(_) | LoweredOperand::Bool(_),
                    )) => read(*value),
                    _ => self.sym_var(local),
                }
            }
            Some(LoweredInstrKind::Const(LoweredOperand::Int(n))) => number(*n),
            Some(LoweredInstrKind::Const(LoweredOperand::Bool(b))) => term(TermKind::Bool(*b)),
            Some(
                LoweredInstrKind::LoadLocal { local: source }
                | LoweredInstrKind::CloneLocal { local: source }
                | LoweredInstrKind::ReadBorrow { borrow: source },
            ) => read(*source),
            Some(LoweredInstrKind::ConstructBorrow { owner, path, .. }) if path.is_empty() => {
                read(*owner)
            }
            Some(LoweredInstrKind::BinaryOp { op, left, right }) => {
                let is_arith = matches!(
                    op,
                    LoweredBinaryOp::Add | LoweredBinaryOp::Sub | LoweredBinaryOp::Mul
                );
                match map_bin_op(*op).filter(|_| !is_arith || self.expand_arith) {
                    Some(op) => {
                        let left = self.term_for_local(*left, change, depth + 1);
                        let right = self.term_for_local(*right, change, depth + 1);
                        binary(op, left, right)
                    }
                    None => self.sym_var(local),
                }
            }
            Some(LoweredInstrKind::UnaryOp { op, operand }) => {
                let operand = read(*operand);
                unary(map_un_op(*op), operand)
            }
            Some(LoweredInstrKind::LengthOf { operand }) => {
                let (func, args) = (Box::new(name(&["lst", "len"])), vec![read(*operand)]);
                term(TermKind::App { func, args })
            }
            _ => self.sym_var(local),
        }
    }

    fn sym_var(&mut self, local: LoweredLocalId) -> Term {
        self.free_locals.insert(local);
        name(&[&local_name(local)])
    }
}

/// The proof types of the locals of a caller, where they have one.
struct LocalTypes<'a> {
    caller: &'a Caller<'a>,
    int: ExprId,
    boolean: ExprId,
    /// Those that the callee gives to its arguments.
    of_args: BTreeMap<LoweredLocalId, ExprId>,
}

impl<'a> LocalTypes<'a> {
    fn new(e: &mut Engine, caller: &'a Caller<'a>) -> Self {
        Self {
            caller,
            int: e.cnst(e.n.int, &[]),
            boolean: e.cnst(e.n.bool_, &[]),
            of_args: BTreeMap::new(),
        }
    }

    fn of(&self, local: LoweredLocalId) -> Option<ExprId> {
        if let Some(&ty) = self.of_args.get(&local) {
            return Some(ty);
        }
        let ty = self.caller.cfg.routine.locals.get(local)?.type_id?;
        match self.caller.ws.type_table().get(ty)? {
            LoweredType::Builtin(LoweredBuiltinType::Int(_)) => Some(self.int),
            LoweredType::Builtin(LoweredBuiltinType::Bool) => Some(self.boolean),
            _ => None,
        }
    }
}

/// The arguments of a call as terms, whose types are those of the parameters.
fn args_of(
    site: &CallSite,
    params: &[ExprId],
    types: &mut LocalTypes,
    free: &mut BTreeSet<LoweredLocalId>,
) -> Vec<Term> {
    let cfg = &types.caller.cfg;
    let mut args = Vec::new();
    for (&arg, &param) in site.args.iter().zip(params) {
        let mut builder = TermBuilder::new(cfg, site, false);
        let term = builder.term_for_local(arg, site.place(), 0);
        types.of_args.entry(arg).or_insert(param);
        if let (TermKind::Name(_), Some(&source)) = (&term.kind, builder.free_locals.first()) {
            types.of_args.entry(source).or_insert(param);
        }
        args.push((arg, term, builder));
    }
    let args = args.into_iter().map(|(arg, mut term, mut builder)| {
        if !builder.is_settled(types) {
            builder = TermBuilder::new(cfg, site, false);
            term = builder.sym_var(arg);
        }
        free.extend(builder.free_locals);
        term
    });
    args.collect()
}

fn map_bin_op(op: LoweredBinaryOp) -> Option<BinOp> {
    Some(match op {
        LoweredBinaryOp::Add => BinOp::Add,
        LoweredBinaryOp::Sub => BinOp::Sub,
        LoweredBinaryOp::Mul => BinOp::Mul,
        LoweredBinaryOp::Eq => BinOp::Eq,
        LoweredBinaryOp::Ne => BinOp::Ne,
        LoweredBinaryOp::Lt => BinOp::Lt,
        LoweredBinaryOp::Le => BinOp::Le,
        LoweredBinaryOp::Gt => BinOp::Gt,
        LoweredBinaryOp::Ge => BinOp::Ge,
        LoweredBinaryOp::And => BinOp::And,
        LoweredBinaryOp::Or => BinOp::Or,
        _ => return None,
    })
}

fn map_un_op(op: LoweredUnaryOp) -> UnOp {
    match op {
        LoweredUnaryOp::Neg => UnOp::Neg,
        LoweredUnaryOp::Not => UnOp::Not,
    }
}

/// What is to be shown about the `req` of a callee at a call.
#[derive(Clone, Copy, PartialEq)]
enum Wanted {
    /// It holds, without an axiom.
    Proved,
    /// It holds if the axioms do.
    Kept,
    Broken,
}

/// Proves the `req` of the callee from the conditions on the way to the call
/// and the `req` of the caller, or returns the goal that is left.
fn prove_call(
    e: &mut Engine,
    site: &CallSite,
    callee: &CalleeReqInfo,
    caller: &Caller<'_>,
    wanted: Wanted,
) -> Result<(), String> {
    let mark = e.statement_checkpoint();
    e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let result = prove_call_inner(e, site, callee, caller, wanted);
    e.discard_statement(mark);
    result
}

fn is_premise(e: &mut Engine, domain: ExprId, rest: ExprId) -> bool {
    !e.k.store.has_loose_bvars(rest) && e.is_prop(domain).unwrap_or(false)
}

/// The conditions that hold at a call, with whether they are true or false.
fn guards_of(
    site: &CallSite,
    types: &LocalTypes,
    free: &mut BTreeSet<LoweredLocalId>,
) -> Vec<(Term, bool)> {
    let cfg = &types.caller.cfg;
    let mut guards = Vec::new();
    let mut block = site.block;
    while let Some(&above) = cfg.idom.get(&block) {
        let end = cfg.routine.blocks.get(above);
        let end = end.and_then(|end| end.terminator.as_ref());
        let only_way = cfg.preds.get(&block).is_some_and(|preds| preds.len() == 1);
        if let Some(LoweredTerminator::Branch {
            condition,
            then_block,
            ..
        }) = end.filter(|_| only_way)
        {
            let mut builder = TermBuilder::new(cfg, site, true);
            let end = Place {
                block: above,
                instr: None,
            };
            let term = builder.term_for_local(*condition, end, 0);
            if builder.is_settled(types) {
                free.extend(builder.free_locals);
                guards.push((term, *then_block == block));
            }
        }
        block = above;
    }
    guards
}

/// The types of the parameters that a contract is about.
fn params_of(e: &mut Engine, mut spec: ExprId) -> Vec<ExprId> {
    let mut params = Vec::new();
    while let ExprKind::Pi(_, bi, d, b) = e.k.store.kind(spec) {
        if is_premise(e, d, b) {
            break;
        }
        if bi == BinderInfo::Default {
            params.push(d);
        }
        let dummy = e.mk_local("_p", d, bi);
        spec = e.k.store.instantiate1(b, dummy);
    }
    params
}

fn prove_call_inner(
    e: &mut Engine,
    site: &CallSite,
    callee: &CalleeReqInfo,
    caller: &Caller<'_>,
    wanted: Wanted,
) -> Result<(), String> {
    let Some(mut spec_ty) = e.find(callee.spec_kname).map(|i| i.ty) else {
        return Err("missing callee spec".to_string());
    };
    let params = params_of(e, spec_ty);
    if params.len() != site.args.len() {
        return Err("call-site argument arity mismatch".to_string());
    }

    let mut free: BTreeSet<LoweredLocalId> = BTreeSet::new();
    let mut types = LocalTypes::new(e, caller);
    let arg_terms = args_of(site, &params, &mut types, &mut free);
    let guards = guards_of(site, &types, &mut free);
    let promises = promises_of(site, &types, wanted, &mut free);

    // The terms name only locals and what the prelude has.
    let mut sc = Scope::new(&[]);
    let mut binders: Vec<ExprId> = Vec::new();
    let mut known: BTreeMap<LoweredLocalId, (ExprId, ExprId)> = BTreeMap::new();
    for &local in &free {
        let Some(ty) = types.of(local) else {
            continue;
        };
        let name = local_name(local);
        let var = e.mk_local(&name, ty, BinderInfo::Default);
        sc.push(var, &name, ty, LocalKind::Param);
        binders.push(var);
        known.insert(local, (var, ty));
    }

    // The arguments as the callee takes them, and what it asks of them.
    let mut req_props: Vec<ExprId> = Vec::new();
    let mut next_arg = arg_terms.iter();
    while let ExprKind::Pi(_, bi, d, b) = e.k.store.kind(spec_ty) {
        if is_premise(e, d, b) {
            req_props.push(d);
            spec_ty = b;
            continue;
        }
        let arg = next_arg.next().filter(|_| bi == BinderInfo::Default);
        let Some(arg) = arg else {
            return Err("unsupported generic/implicit binder in callee spec".to_string());
        };
        let arg = e.elab_against(&mut sc, arg, d);
        let arg = arg.map_err(|error| error.fail.text())?;
        let arg = e.instantiate(arg);
        spec_ty = e.k.store.instantiate1(b, arg);
    }
    if req_props.is_empty() {
        return Ok(());
    }

    let prop_ty = e.prop();
    let mut hyps: Vec<ExprId> = Vec::new();
    for (guard, is_true) in guards {
        let guard = match is_true {
            true => guard,
            false => {
                let (op, operand) = (UnOp::Not, Box::new(guard));
                Term::new(TermKind::Unary { op, operand }, Span::default())
            }
        };
        if let Ok(guard) = e.elab_against(&mut sc, &guard, prop_ty) {
            hyps.push(e.instantiate(guard));
        }
    }
    for promise in &promises {
        hyps.extend(promised(e, &mut sc, promise, &known));
    }
    let premises = caller
        .premise
        .and_then(|spec| premises_of(e, spec, &caller.cfg, &known));
    if let Some((vars, premises)) = premises {
        binders.extend(vars);
        hyps.extend(premises);
    }
    for (at, prop) in hyps.into_iter().enumerate() {
        let name = format!("__g{at}");
        let hyp = e.mk_local(&name, prop, BinderInfo::Default);
        sc.push(hyp, &name, prop, LocalKind::Hyp);
        binders.push(hyp);
    }

    let mut left = Err(String::new());
    for req in req_props {
        let req = match wanted {
            Wanted::Proved | Wanted::Kept => req,
            Wanted::Broken => e.mk_not(req),
        };
        let goal = e.new_goal(sc.clone(), req);
        let snap = e.meta.snapshot();
        let is_proved = e.tac_lia(&goal, Span::default()).is_ok()
            || e.tac_ring(&goal, Span::default()).is_ok()
            || e.tac_rfl(&goal, Span::default()).is_ok();
        let body = e.instantiate(goal.term);
        if !is_proved || e.has_unassigned(body) || !is_checked(e, &binders, body, req) {
            e.meta.rollback(snap);
            left = Err(e.view_goal(&goal).render());
        } else {
            left = Ok(());
        }
        if left.is_ok() == (wanted == Wanted::Broken) {
            return left;
        }
    }
    left
}

/// Whether the kernel accepts a proof.
fn is_checked(e: &mut Engine, binders: &[ExprId], body: ExprId, prop: ExprId) -> bool {
    let proof = e.k.store.mk_lambda_fvars(binders, body);
    let expected = e.k.store.mk_pi_fvars(binders, prop);
    let limits = kernel_limits(DEFAULT_FUEL);
    let mut checker = fol_kernel::TypeChecker::new(&mut e.k.store, &e.k.env, limits);
    let found = checker.check(proof);
    found
        .and_then(|ty| checker.is_def_eq(ty, expected))
        .unwrap_or(false)
}

/// A call before the one that is looked at, whose result matters there.
struct Promise {
    spec: NameId,
    args: Vec<Term>,
    result: LoweredLocalId,
}

/// The calls that gave the free locals their values, and those before them.
fn promises_of(
    site: &CallSite,
    types: &LocalTypes,
    wanted: Wanted,
    free: &mut BTreeSet<LoweredLocalId>,
) -> Vec<Promise> {
    const MOST: usize = 16;
    let Caller {
        cfg, specs, proved, ..
    } = types.caller;
    let mut promises = Vec::new();
    let mut open: Vec<LoweredLocalId> = free.iter().copied().collect();
    while let Some(result) = open.pop().filter(|_| promises.len() < MOST) {
        let Some(call) = cfg.value_of(result, site.place()) else {
            continue;
        };
        let Some(LoweredInstrKind::Call {
            callee,
            args,
            error_type: None,
        }) = cfg.instr_at(call)
        else {
            continue;
        };
        let spec = specs.get(callee);
        let Some(&spec) = spec.filter(|spec| wanted != Wanted::Proved || proved.contains(spec))
        else {
            continue;
        };
        let mut builder = TermBuilder::new(cfg, site, false);
        let args = args.iter();
        let args = args.map(|&arg| builder.term_for_local(arg, call, 0));
        let args = args.collect();
        if builder.is_settled(types) {
            let new = builder.free_locals.difference(free);
            open.extend(new.copied());
            free.extend(builder.free_locals);
            promises.push(Promise { spec, args, result });
        }
    }
    promises
}

/// What the `ens` of a routine says about the result of a call.
fn promised(
    e: &mut Engine,
    sc: &mut Scope,
    promise: &Promise,
    known: &BTreeMap<LoweredLocalId, (ExprId, ExprId)>,
) -> Option<ExprId> {
    let mut ty = e.find(promise.spec)?.ty;
    let mut args = promise.args.iter();
    while let ExprKind::Pi(_, bi, d, b) = e.k.store.kind(ty) {
        if is_premise(e, d, b) {
            ty = b;
            continue;
        }
        let arg = args.next().filter(|_| bi == BinderInfo::Default)?;
        let arg = e.elab_against(sc, arg, d).ok()?;
        let arg = e.instantiate(arg);
        ty = e.k.store.instantiate1(b, arg);
    }
    let holds = e.k.store.name("out.holds");
    let &[.., ens] = e.match_app(ty, holds, 4)?.as_slice() else {
        return None;
    };
    let (result, result_ty) = *known.get(&promise.result)?;
    match e.k.store.kind(ens) {
        ExprKind::Lam(_, _, d, body) if d == result_ty => {
            Some(e.k.store.instantiate1(body, result))
        }
        _ => None,
    }
}

/// What the `req` of the caller says about its parameters, with new variables
/// for those that are not known by name or that the caller changes.
fn premises_of(
    e: &mut Engine,
    spec: NameId,
    cfg: &CallerCfgInfo<'_>,
    known: &BTreeMap<LoweredLocalId, (ExprId, ExprId)>,
) -> Option<(Vec<ExprId>, Vec<ExprId>)> {
    let mut ty = e.find(spec)?.ty;
    let (mut vars, mut premises) = (Vec::new(), Vec::new());
    let mut params = cfg.routine.params.iter();
    while let ExprKind::Pi(_, bi, d, b) = e.k.store.kind(ty) {
        if is_premise(e, d, b) {
            premises.push(d);
            ty = b;
            continue;
        }
        let param = params.next().filter(|_| bi == BinderInfo::Default)?;
        let kept = known.get(param);
        let kept = kept.filter(|(_, ty)| *ty == d && !cfg.changes.contains_key(param));
        let var = kept.map(|(var, _)| *var).unwrap_or_else(|| {
            let var = e.mk_local("_p", d, bi);
            vars.push(var);
            var
        });
        ty = e.k.store.instantiate1(b, var);
    }
    Some((vars, premises))
}

fn local_name(local: LoweredLocalId) -> String {
    format!("__l{}", local.0)
}
