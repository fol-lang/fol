//! Proves at every call that the `req` of the callee holds, and collects the
//! calls that a release build may send to a copy without checks.

use std::collections::{BTreeMap, BTreeSet};

use fol_kernel::{BinderInfo, ExprId, ExprKind, NameId};
use fol_lower::{
    LoweredBinaryOp, LoweredBlockId, LoweredBuiltinType, LoweredInstr, LoweredInstrId,
    LoweredInstrKind, LoweredLocalId, LoweredOperand, LoweredRoutine, LoweredRoutineId,
    LoweredTerminator, LoweredType, LoweredUnaryOp, LoweredWorkspace,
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
    namespace: Vec<String>,
    file: String,
    span: Span,
}

/// A call whose contract is to be proved.
struct CallSite {
    block: LoweredBlockId,
    instr: LoweredInstrId,
    callee: LoweredRoutineId,
    args: Vec<LoweredLocalId>,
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

    let entry_pkg = ws.entry_package();
    for caller in entry_pkg.routine_decls.values() {
        let sites = call_sites(caller, &callees);
        if caller.asm_spec.is_some() || sites.is_empty() {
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
        let premise = spec_of(session, &caller_path);
        let proved = Proved {
            premise,
            specs: &specs,
        };
        // Without a proof of its own contract, a caller has no copy whose calls
        // may rest on the `req` of it.
        let has_contract = contracts.contains_key(caller_path.as_str());
        let is_kept = !has_contract || out.verified_guarded_routines.contains_key(&caller_path);
        let cfg = CallerCfgInfo::build(caller);
        let mut open = Vec::new();
        for site in sites {
            let callee = &callees[&site.callee];
            let engine = &mut session.engine;
            match prove_call(engine, ws, &site, callee, &proved, &cfg, Wanted::Kept) {
                Ok(()) => keep_call(out, &caller_path, callee, &site, is_kept),
                Err(goal) => open.push((site, goal)),
            }
        }
        if open.is_empty() {
            continue;
        }
        let names = names_of_proof(session, reflector, &caller_path, has_contract, out);
        for (site, goal) in open {
            let callee = &callees[&site.callee];
            // A proof that uses the contract of the callee shows its `req`.
            let names = names.clone().unwrap_or_default();
            let is_used = session.uses_contract(names, callee.spec_kname);
            let engine = &mut session.engine;
            let wanted = Wanted::Broken;
            if is_used && prove_call(engine, ws, &site, callee, &proved, &cfg, wanted).is_err() {
                keep_call(out, &caller_path, callee, &site, is_kept);
                continue;
            }
            let error = unproved_call(&caller_path, callee, &goal);
            let is_known = !caller_file.is_empty() && input.sources.contains_key(&caller_file);
            let file = if is_known { &caller_file } else { &callee.file };
            let span = match file == &callee.file {
                true => callee.span,
                false => Span::default(),
            };
            let error = ProofError { span, ..error };
            out.diagnostics.push(locate(input, file, error));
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
    if callee.is_verified_guarded && is_kept {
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

/// The routines whose calls are checked.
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

/// What is known from the contracts of a caller and of what it calls.
struct Proved<'a> {
    premise: Option<NameId>,
    specs: &'a Specs,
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
            let (namespace, file, span) = match contract {
                Some(c) => (c.namespace.clone(), c.file.clone(), c.span),
                None => (Vec::new(), String::new(), Span::default()),
            };
            let info = CalleeReqInfo {
                path,
                spec_kname,
                is_verified_guarded,
                namespace,
                file,
                span,
            };
            callees.insert(id, info);
        }
    }
    callees
}

fn call_sites(
    caller: &LoweredRoutine,
    callees: &BTreeMap<LoweredRoutineId, CalleeReqInfo>,
) -> Vec<CallSite> {
    let mut sites = Vec::new();
    for block in caller.blocks.iter() {
        for &id in &block.instructions {
            let kind = caller.instructions.get(id).map(|instr| &instr.kind);
            let Some(LoweredInstrKind::Call { callee, args, .. }) = kind else {
                continue;
            };
            if callees.contains_key(callee) {
                sites.push(CallSite {
                    block: block.id,
                    instr: id,
                    callee: *callee,
                    args: args.clone(),
                });
            }
        }
    }
    sites
}

fn unproved_call(caller: &str, callee: &CalleeReqInfo, goal: &str) -> ProofError {
    let path = &callee.path;
    let fault = LawFault::Missing {
        law_text: format!("call to `{path}` from `{caller}` does not prove precondition:\n{goal}"),
        generics: Vec::new(),
        tried: vec!["call-site guard + lia".to_string()],
    };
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

/// What a proof names that the caller never fails, whatever its parameters are.
fn names_of_total_proof(
    session: &mut Session,
    rfn: &ReflectedFn,
    namespace: &[String],
) -> Option<Vec<NameId>> {
    let mark = session.engine.statement_checkpoint();
    session.engine.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let proof = prove_total(&mut session.engine, rfn, namespace);
    let names = proof.map(|proof| {
        let mut names = Vec::new();
        session.names_in(proof, &mut names);
        names
    });
    session.engine.discard_statement(mark);
    names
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

/// What the proof of a caller names that shows that it never fails.
fn names_of_proof(
    session: &mut Session,
    reflector: &mut Reflector<'_>,
    caller: &str,
    has_contract: bool,
    out: &ProofOutcome,
) -> Option<Vec<NameId>> {
    let theorem = out.verified_total_routines.get(caller);
    let theorem = theorem.or_else(|| out.verified_guarded_routines.get(caller));
    if let Some(theorem) = theorem {
        let theorem = session.record(theorem)?.kernel;
        return Some(session.names_of(theorem));
    }
    if has_contract {
        return None;
    }
    reflector.reflect(session, caller).ok()?;
    let reflected = reflector.reflected(caller)?.clone();
    let namespace = caller.rsplit_once("::").map(|(head, _)| head);
    let namespace = namespace.into_iter().flat_map(|head| head.split("::"));
    let namespace: Vec<String> = namespace.map(str::to_string).collect();
    names_of_total_proof(session, &reflected, &namespace)
}

struct ShortCircuitDef {
    is_and: bool,
    left: LoweredLocalId,
    right: LoweredLocalId,
    left_block: LoweredBlockId,
}

/// Where the value of a local is read.
struct Read {
    block: LoweredBlockId,
    instr: LoweredInstrId,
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
            |((left_block, left), (right_block, right))| {
                let value = |id| match self.instr(id) {
                    Some(LoweredInstrKind::StoreLocal { value, .. }) => Some(*value),
                    _ => None,
                };
                let (left, right) = (value(left)?, value(right)?);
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
                    left,
                    right,
                    left_block,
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

    /// The one instruction that gives a local its value.
    fn only_change(&self, local: LoweredLocalId) -> Option<(LoweredBlockId, LoweredInstrId)> {
        let is_param = self.routine.params.contains(&local);
        match self.changes.get(&local)?.as_slice() {
            &[one] if !is_param => Some(one),
            _ => None,
        }
    }

    /// The instruction whose result a local is, also by way of a variable that
    /// is stored to once.
    fn value_of(&self, local: LoweredLocalId) -> Option<(LoweredBlockId, LoweredInstrId)> {
        let (block, id) = self.only_change(local)?;
        match self.instr(id)? {
            LoweredInstrKind::StoreLocal { value, .. } => self.only_change(*value),
            _ => Some((block, id)),
        }
    }

    /// Whether nothing between a read and the call changes what was read. What
    /// the call itself borrows still has its value.
    fn is_unchanged(&self, read: &Read, site: &CallSite) -> bool {
        if self.only_change(read.local).is_some() {
            return true;
        }
        let Some(changes) = self.changes.get(&read.local) else {
            return true;
        };
        // A read that not every way to the call passes counts from above it.
        let (mut from, mut after) = (read.block, Some(read.instr));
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
    call_block: LoweredBlockId,
    free_locals: BTreeSet<LoweredLocalId>,
    /// The reads that the term rests on.
    reads: Vec<Read>,
    expand_arith: bool,
}

impl<'a> TermBuilder<'a> {
    fn new(cfg: &'a CallerCfgInfo<'a>, call_block: LoweredBlockId, expand_arith: bool) -> Self {
        Self {
            cfg,
            call_block,
            free_locals: BTreeSet::new(),
            reads: Vec::new(),
            expand_arith,
        }
    }

    fn is_settled(&self, site: &CallSite) -> bool {
        self.reads
            .iter()
            .all(|read| self.cfg.is_unchanged(read, site))
    }

    fn term_for_local(&mut self, local: LoweredLocalId, depth: usize) -> Term {
        const DEEPEST: usize = 32;
        if depth > DEEPEST {
            return self.sym_var(local);
        }
        if let Some(both) = self.cfg.short_circuits.get(&local) {
            if self.cfg.dominates(both.left_block, self.call_block) {
                let lhs = Box::new(self.term_for_local(both.left, depth + 1));
                let rhs = Box::new(self.term_for_local(both.right, depth + 1));
                let op = if both.is_and { BinOp::And } else { BinOp::Or };
                return Term::new(TermKind::Binary { op, lhs, rhs }, Span::default());
            }
        }
        let Some((block, id)) = self.cfg.only_change(local) else {
            return self.sym_var(local);
        };
        let Some(kind) = self.cfg.instr(id) else {
            return self.sym_var(local);
        };
        let expand_arith = self.expand_arith;
        let mut read = |local: LoweredLocalId| {
            let instr = id;
            self.reads.push(Read {
                block,
                instr,
                local,
            });
            self.term_for_local(local, depth + 1)
        };
        match kind {
            // A variable keeps its name unless it always holds one constant.
            LoweredInstrKind::StoreLocal { value, .. } => {
                let source = self.cfg.only_change(*value);
                let source = source.and_then(|(_, id)| self.cfg.instr(id));
                let is_constant = matches!(
                    source,
                    Some(LoweredInstrKind::Const(
                        LoweredOperand::Int(_) | LoweredOperand::Bool(_)
                    ))
                );
                if is_constant && self.cfg.dominates(block, self.call_block) {
                    self.term_for_local(*value, depth + 1)
                } else {
                    self.sym_var(local)
                }
            }
            LoweredInstrKind::Const(LoweredOperand::Int(n)) => {
                if *n >= 0 {
                    Term::new(TermKind::Num(n.to_string()), Span::default())
                } else {
                    Term::new(
                        TermKind::Unary {
                            op: UnOp::Neg,
                            operand: Box::new(Term::new(
                                TermKind::Num(n.unsigned_abs().to_string()),
                                Span::default(),
                            )),
                        },
                        Span::default(),
                    )
                }
            }
            LoweredInstrKind::Const(LoweredOperand::Bool(b)) => {
                Term::new(TermKind::Bool(*b), Span::default())
            }
            LoweredInstrKind::LoadLocal { local: src }
            | LoweredInstrKind::CloneLocal { local: src }
            | LoweredInstrKind::ReadBorrow { borrow: src } => read(*src),
            LoweredInstrKind::ConstructBorrow { owner, path, .. } if path.is_empty() => {
                read(*owner)
            }
            LoweredInstrKind::BinaryOp { op, left, right } => {
                let is_arith = matches!(
                    op,
                    LoweredBinaryOp::Add | LoweredBinaryOp::Sub | LoweredBinaryOp::Mul
                );
                if is_arith && !expand_arith {
                    return self.sym_var(local);
                }
                let Some(pop) = map_bin_op(*op) else {
                    return self.sym_var(local);
                };
                let lt = read(*left);
                let rt = read(*right);
                Term::new(
                    TermKind::Binary {
                        op: pop,
                        lhs: Box::new(lt),
                        rhs: Box::new(rt),
                    },
                    Span::default(),
                )
            }
            LoweredInstrKind::UnaryOp { op, operand } => {
                let Some(pop) = map_un_op(*op) else {
                    return self.sym_var(local);
                };
                let ot = read(*operand);
                Term::new(
                    TermKind::Unary {
                        op: pop,
                        operand: Box::new(ot),
                    },
                    Span::default(),
                )
            }
            LoweredInstrKind::LengthOf { operand } => {
                let ot = read(*operand);
                Term::new(
                    TermKind::App {
                        func: Box::new(Term::new(
                            TermKind::Name(Path {
                                segments: vec!["lst".to_string(), "len".to_string()],
                                span: Span::default(),
                            }),
                            Span::default(),
                        )),
                        args: vec![ot],
                    },
                    Span::default(),
                )
            }
            _ => self.sym_var(local),
        }
    }

    fn sym_var(&mut self, local: LoweredLocalId) -> Term {
        self.free_locals.insert(local);
        Term::new(
            TermKind::Name(Path::single(&local_name(local), Span::default())),
            Span::default(),
        )
    }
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

fn map_un_op(op: LoweredUnaryOp) -> Option<UnOp> {
    Some(match op {
        LoweredUnaryOp::Neg => UnOp::Neg,
        LoweredUnaryOp::Not => UnOp::Not,
    })
}

/// What is to be shown about the `req` of a callee at a call.
#[derive(Clone, Copy, PartialEq)]
enum Wanted {
    Kept,
    Broken,
}

/// Proves the `req` of the callee from the conditions on the way to the call
/// and the `req` of the caller, or returns the goal that is left.
fn prove_call(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    site: &CallSite,
    callee: &CalleeReqInfo,
    proved: &Proved,
    cfg: &CallerCfgInfo<'_>,
    wanted: Wanted,
) -> Result<(), String> {
    let mark = e.statement_checkpoint();
    e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let result = prove_call_inner(e, ws, site, callee, proved, cfg, wanted);
    e.discard_statement(mark);
    result
}

fn is_premise(e: &mut Engine, domain: ExprId, rest: ExprId) -> bool {
    !e.k.store.has_loose_bvars(rest) && e.is_prop(domain).unwrap_or(false)
}

/// The conditions that hold at a call, with whether they are true or false.
fn guards_of(
    site: &CallSite,
    cfg: &CallerCfgInfo<'_>,
    free: &mut BTreeSet<LoweredLocalId>,
) -> Vec<(Term, bool)> {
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
            let mut builder = TermBuilder::new(cfg, site.block, true);
            let term = builder.term_for_local(*condition, 0);
            if builder.is_settled(site) {
                free.extend(builder.free_locals);
                guards.push((term, *then_block == block));
            }
        }
        block = above;
    }
    guards
}

fn prove_call_inner(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    site: &CallSite,
    callee: &CalleeReqInfo,
    proved: &Proved,
    cfg: &CallerCfgInfo<'_>,
    wanted: Wanted,
) -> Result<(), String> {
    let Some(mut spec_ty) = e.find(callee.spec_kname).map(|i| i.ty) else {
        return Err("missing callee spec".to_string());
    };
    let args = &site.args;
    let mut param_tys: Vec<ExprId> = Vec::new();
    let mut probe_ty = spec_ty;
    while let ExprKind::Pi(_, bi, d, b) = e.k.store.kind(probe_ty) {
        if is_premise(e, d, b) {
            break;
        }
        if bi == BinderInfo::Default {
            param_tys.push(d);
        }
        let dummy = e.mk_local("_p", d, bi);
        probe_ty = e.k.store.instantiate1(b, dummy);
    }
    if param_tys.len() != args.len() {
        return Err("call-site argument arity mismatch".to_string());
    }

    let mut free: BTreeSet<LoweredLocalId> = BTreeSet::new();
    let mut arg_terms: Vec<Term> = Vec::new();
    for &arg in args {
        let mut builder = TermBuilder::new(cfg, site.block, false);
        let mut term = builder.term_for_local(arg, 0);
        if !builder.is_settled(site) {
            builder = TermBuilder::new(cfg, site.block, false);
            term = builder.sym_var(arg);
        }
        free.extend(builder.free_locals);
        arg_terms.push(term);
    }
    let guards = guards_of(site, cfg, &mut free);
    let promises = promises_of(site, cfg, proved.specs, &mut free);

    let mut sc = Scope::new(&callee.namespace);
    let mut binders: Vec<ExprId> = Vec::new();
    let mut hints: BTreeMap<String, ExprId> = BTreeMap::new();
    for ((arg, term), &ty) in args.iter().zip(&arg_terms).zip(&param_tys) {
        hints.entry(local_name(*arg)).or_insert(ty);
        if let TermKind::Name(path) = &term.kind {
            if let [name] = path.segments.as_slice() {
                hints.entry(name.clone()).or_insert(ty);
            }
        }
    }
    let mut known: BTreeMap<LoweredLocalId, (ExprId, ExprId)> = BTreeMap::new();
    for &local in &free {
        let name = local_name(local);
        let ty = hints.get(&name).copied();
        let ty = ty.or_else(|| kernel_ty_for_lowered_local(e, ws, cfg.routine, local));
        let ty = ty.unwrap_or_else(|| e.cnst(e.n.int, &[]));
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
    let premises = proved
        .premise
        .and_then(|spec| premises_of(e, spec, cfg, &known));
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
            Wanted::Kept => req,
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
    cfg: &CallerCfgInfo<'_>,
    specs: &Specs,
    free: &mut BTreeSet<LoweredLocalId>,
) -> Vec<Promise> {
    const MOST: usize = 16;
    let mut promises = Vec::new();
    let mut open: Vec<LoweredLocalId> = free.iter().copied().collect();
    while let Some(result) = open.pop().filter(|_| promises.len() < MOST) {
        let Some((block, instr)) = cfg.value_of(result) else {
            continue;
        };
        let Some(LoweredInstrKind::Call {
            callee,
            args,
            error_type: None,
        }) = cfg.instr(instr)
        else {
            continue;
        };
        let Some(&spec) = specs.get(callee) else {
            continue;
        };
        let mut builder = TermBuilder::new(cfg, site.block, false);
        let args = args.iter().map(|&local| {
            builder.reads.push(Read {
                block,
                instr,
                local,
            });
            builder.term_for_local(local, 0)
        });
        let args = args.collect();
        if builder.is_settled(site) {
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

fn kernel_ty_for_lowered_local(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    routine: &LoweredRoutine,
    local: LoweredLocalId,
) -> Option<ExprId> {
    let tid = routine.locals.get(local)?.type_id?;
    match ws.type_table().get(tid)? {
        LoweredType::Builtin(LoweredBuiltinType::Int(_)) => Some(e.cnst(e.n.int, &[])),
        LoweredType::Builtin(LoweredBuiltinType::Bool) => Some(e.cnst(e.n.bool_, &[])),
        _ => None,
    }
}
