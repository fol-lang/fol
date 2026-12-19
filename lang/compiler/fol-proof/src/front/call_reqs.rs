//! Call-site precondition verification (`--check-reqs`) and verified-fast-path
//! collection for precondition-backed `--proof-opt`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use fol_kernel::{BinderInfo, ExprId, ExprKind, NameId};
use fol_lower::{
    LoweredBinaryOp, LoweredBlockId, LoweredBuiltinType, LoweredInstrId, LoweredInstrKind,
    LoweredLocalId, LoweredOperand, LoweredRoutine, LoweredRoutineId, LoweredTerminator,
    LoweredType, LoweredUnaryOp, LoweredWorkspace,
};

use super::collect::ProofInput;
use super::contracts::{auto_prove_spec, kernel_return_ty};
use super::run::{locate, ProofOptions, ProofOutcome};
use crate::engine::{kernel_limits, Engine, DEFAULT_FUEL};
use crate::error::{LawFault, LawUnproven, ProofError, ProofErrorKind};
use crate::pre::{BinOp, Path, Span, Term, TermKind, UnOp};
use crate::reflect::Reflector;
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

/// Checks call sites to `req`-preconditioned routines.
///
/// Always collects kernel-verified call sites into `out.verified_call_sites` so
/// `--proof-opt` can dispatch guarded routines to unchecked `__fol_verified`
/// clones without UB. When `opts.check_call_reqs` is set, any unverified call
/// site to a `req`-bearing routine also emits a `V1008` diagnostic.
pub(super) fn verify_call_site_reqs(
    session: &mut Session,
    reflector: Option<&mut Reflector<'_>>,
    ws: Option<&LoweredWorkspace>,
    input: &ProofInput,
    opts: &ProofOptions,
    out: &mut ProofOutcome,
) {
    let (Some(r), Some(ws)) = (reflector, ws) else {
        return;
    };
    let has_any_req_contract = input.contracts.iter().any(|c| !c.requires.is_empty());
    if out.verified_guarded_routines.is_empty() && !(opts.check_call_reqs && has_any_req_contract) {
        return;
    }

    let mut contract_by_path: BTreeMap<&str, &super::collect::FunContract> = BTreeMap::new();
    for c in &input.contracts {
        if !c.requires.is_empty() {
            contract_by_path.insert(c.routine.as_str(), c);
        }
    }

    let mut req_callees: BTreeMap<LoweredRoutineId, CalleeReqInfo> = BTreeMap::new();
    for pkg in ws.packages() {
        for (&rid, routine) in &pkg.routine_decls {
            if routine.asm_spec.is_some() {
                continue;
            }
            let Some(path) = ws.routine_fol_path(pkg, routine) else {
                continue;
            };
            let is_verified_guarded = out.verified_guarded_routines.contains(&path);
            let contract = contract_by_path.get(path.as_str()).copied();
            if !(is_verified_guarded || opts.check_call_reqs && contract.is_some()) {
                continue;
            }
            let segs: Vec<String> = path.split("::").map(str::to_string).collect();
            let fn_kname = session
                .engine
                .k
                .store
                .name(&crate::names::kernel_path(&segs));
            let Some(&spec_kname) = session.engine.globals.specs.get(&fn_kname) else {
                continue;
            };
            let (namespace, file, span) = match contract {
                Some(c) => (c.namespace.clone(), c.file.clone(), c.span),
                None => (Vec::new(), String::new(), Span::default()),
            };
            req_callees.insert(
                rid,
                CalleeReqInfo {
                    path,
                    spec_kname,
                    is_verified_guarded,
                    namespace,
                    file,
                    span,
                },
            );
        }
    }
    if req_callees.is_empty() {
        return;
    }

    let entry_pkg = ws.entry_package();
    let caller_ids: Vec<LoweredRoutineId> = entry_pkg.routine_decls.keys().copied().collect();
    for caller_id in caller_ids {
        let Some(caller) = entry_pkg.routine_decls.get(&caller_id) else {
            continue;
        };
        if caller.asm_spec.is_some() {
            continue;
        }
        let Some(caller_path) = ws.routine_fol_path(entry_pkg, caller) else {
            continue;
        };

        let mut call_sites: Vec<(
            LoweredBlockId,
            LoweredInstrId,
            LoweredRoutineId,
            Vec<LoweredLocalId>,
        )> = Vec::new();
        for block in caller.blocks.iter() {
            for &instr_id in &block.instructions {
                let Some(instr) = caller.instructions.get(instr_id) else {
                    continue;
                };
                if let LoweredInstrKind::Call { callee, args, .. } = &instr.kind {
                    if req_callees.contains_key(callee) {
                        call_sites.push((block.id, instr_id, *callee, args.clone()));
                    }
                }
            }
        }
        if call_sites.is_empty() {
            continue;
        }

        // Fast Path A: caller is already proved total or guarded (axiom-free).
        if out.verified_total_routines.contains(&caller_path)
            || out.verified_guarded_routines.contains(&caller_path)
        {
            for &(_, instr_id, callee_id, _) in &call_sites {
                if req_callees[&callee_id].is_verified_guarded {
                    out.verified_call_sites
                        .entry(caller_path.clone())
                        .or_default()
                        .insert(instr_id);
                }
            }
            continue;
        }

        // Path B (fast per-call-site dominating-guard verification on the lowered CFG).
        // Runs before whole-routine reflection so callers with many calls or `.echo`
        // discharge constant/guarded `req`s in < 1ms each; any remaining unproved
        // call sites fall back to whole-routine reflection below.
        let cfg = CallerCfgInfo::build(caller);
        let caller_file = caller
            .source_unit_id
            .and_then(|sid| {
                entry_pkg
                    .source_units
                    .iter()
                    .find(|u| u.source_unit_id == sid)
            })
            .map(|u| u.path.clone())
            .unwrap_or_default();

        let mut remaining_unproved: Vec<(LoweredInstrId, LoweredRoutineId, String)> = Vec::new();
        for (block_id, instr_id, callee_id, args) in call_sites {
            let callee_info = &req_callees[&callee_id];
            match prove_call_site_with_guards(
                &mut session.engine,
                ws,
                caller,
                block_id,
                instr_id,
                &args,
                callee_info,
                &cfg,
            ) {
                Ok(()) => {
                    if callee_info.is_verified_guarded {
                        out.verified_call_sites
                            .entry(caller_path.clone())
                            .or_default()
                            .insert(instr_id);
                    }
                }
                Err(unproved_goal) => {
                    remaining_unproved.push((instr_id, callee_id, unproved_goal));
                }
            }
        }
        if remaining_unproved.is_empty() {
            continue;
        }

        // Fallback: try proving the whole caller unconditionally total via callee specs.
        let caller_ns: Vec<String> = caller_path
            .rsplit_once("::")
            .map(|(head, _)| head.split("::").map(str::to_string).collect())
            .unwrap_or_default();
        if !contract_by_path.contains_key(caller_path.as_str())
            && r.reflect(session, &caller_path).is_ok()
        {
            if let Some(rfn) = r.reflected(&caller_path).cloned() {
                if prove_caller_unconditionally_total(session, &rfn, &caller_ns) {
                    for &(instr_id, callee_id, _) in &remaining_unproved {
                        if req_callees[&callee_id].is_verified_guarded {
                            out.verified_call_sites
                                .entry(caller_path.clone())
                                .or_default()
                                .insert(instr_id);
                        }
                    }
                    continue;
                }
            }
        }

        if opts.check_call_reqs {
            for (_, callee_id, unproved_goal) in remaining_unproved {
                let callee_info = &req_callees[&callee_id];
                let diag_file =
                    if !caller_file.is_empty() && input.sources.contains_key(&caller_file) {
                        caller_file.clone()
                    } else {
                        callee_info.file.clone()
                    };
                let span = if diag_file == callee_info.file {
                    callee_info.span
                } else {
                    Span::default()
                };
                out.diagnostics.push(locate(
                    input,
                    &diag_file,
                    ProofError {
                        decl: format!("{caller_path} -> {}", callee_info.path),
                        span,
                        kind: ProofErrorKind::LawUnproven(Box::new(LawUnproven {
                            standard: "contract".to_string(),
                            law: "req".to_string(),
                            ty: callee_info.path.clone(),
                            generics: Vec::new(),
                            fault: LawFault::Missing {
                                law_text: format!(
                                    "call to `{}` from `{caller_path}` does not prove precondition:\n{unproved_goal}",
                                    callee_info.path
                                ),
                                generics: Vec::new(),
                                tried: vec!["call-site guard + lia".to_string()],
                            },
                        })),
                    },
                ));
            }
        }
    }
}

fn prove_caller_unconditionally_total(
    session: &mut Session,
    rfn: &crate::reflect::ReflectedFn,
    namespace: &[String],
) -> bool {
    let e = &mut session.engine;
    let mark = e.statement_checkpoint();
    e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let Some(mut fty) = e.find(rfn.kernel).map(|i| i.ty) else {
        e.discard_statement(mark);
        return false;
    };
    let mut param_fvars = Vec::new();
    let mut p_idx = 0;
    while let ExprKind::Pi(n, bi, d, b) = e.k.store.kind(fty) {
        let name = if bi == BinderInfo::Default {
            let nm = rfn
                .params
                .get(p_idx)
                .map(|(s, _)| s.clone())
                .unwrap_or_else(|| e.k.store.render_name(n));
            p_idx += 1;
            nm
        } else {
            e.k.store.render_name(n)
        };
        let x = e.mk_local(&name, d, bi);
        param_fvars.push(x);
        fty = e.k.store.instantiate1(b, x);
    }
    let Some((r_ty, e_ty)) = e.peel_out(fty) else {
        e.discard_statement(mark);
        return false;
    };
    let res_var = e.mk_local("_res", r_ty, BinderInfo::Default);
    let true_c = e.cnst(e.n.true_, &[]);
    let post_lam = e.k.store.mk_lambda_fvars(&[res_var], true_c);
    let f_const = e.k.store.mk_const(rfn.kernel, &[]);
    let f_call = e.app(f_const, &param_fvars);
    let holds_n = e.k.store.name("out.holds");
    let holds_c = e.k.store.mk_const(holds_n, &[]);
    let holds_expr = e.app(holds_c, &[r_ty, e_ty, f_call, post_lam]);
    let expected_ty = e.k.store.mk_pi_fvars(&param_fvars, holds_expr);
    let ok = match auto_prove_spec(
        e,
        rfn.kernel,
        &param_fvars,
        &[],
        holds_expr,
        &[],
        namespace,
        Span::default(),
    ) {
        Ok(proof) => {
            let limits = kernel_limits(DEFAULT_FUEL);
            let mut tc = fol_kernel::TypeChecker::new(&mut e.k.store, &e.k.env, limits);
            tc.check(proof)
                .and_then(|ty| tc.is_def_eq(ty, expected_ty))
                .unwrap_or(false)
        }
        Err(_) => false,
    };
    e.discard_statement(mark);
    let _ = kernel_return_ty;
    ok
}

struct ShortCircuitDef {
    is_and: bool,
    left: LoweredLocalId,
    right: LoweredLocalId,
    left_block: LoweredBlockId,
    right_block: LoweredBlockId,
}

struct CallerCfgInfo {
    preds: BTreeMap<LoweredBlockId, Vec<LoweredBlockId>>,
    idom: BTreeMap<LoweredBlockId, LoweredBlockId>,
    defining_instr: BTreeMap<LoweredLocalId, (LoweredBlockId, LoweredInstrId)>,
    stores_by_local:
        BTreeMap<LoweredLocalId, Vec<(LoweredBlockId, LoweredInstrId, LoweredLocalId)>>,
    short_circuits: BTreeMap<LoweredLocalId, ShortCircuitDef>,
    block_writes: BTreeMap<LoweredBlockId, BTreeSet<LoweredLocalId>>,
}

impl CallerCfgInfo {
    fn build(routine: &LoweredRoutine) -> Self {
        let mut preds: BTreeMap<LoweredBlockId, Vec<LoweredBlockId>> = BTreeMap::new();
        let mut succs: BTreeMap<LoweredBlockId, Vec<LoweredBlockId>> = BTreeMap::new();
        let mut defining_instr: BTreeMap<LoweredLocalId, (LoweredBlockId, LoweredInstrId)> =
            BTreeMap::new();
        let mut stores_by_local: BTreeMap<
            LoweredLocalId,
            Vec<(LoweredBlockId, LoweredInstrId, LoweredLocalId)>,
        > = BTreeMap::new();
        let mut block_writes: BTreeMap<LoweredBlockId, BTreeSet<LoweredLocalId>> = BTreeMap::new();

        for block in routine.blocks.iter() {
            preds.entry(block.id).or_default();
            let mut b_succs = Vec::new();
            if let Some(term) = &block.terminator {
                match *term {
                    LoweredTerminator::Jump { target } => b_succs.push(target),
                    LoweredTerminator::Branch {
                        then_block,
                        else_block,
                        ..
                    } => {
                        b_succs.push(then_block);
                        if else_block != then_block {
                            b_succs.push(else_block);
                        }
                    }
                    _ => {}
                }
            }
            for &s in &b_succs {
                preds.entry(s).or_default().push(block.id);
            }
            succs.insert(block.id, b_succs);

            for &iid in &block.instructions {
                let Some(instr) = routine.instructions.get(iid) else {
                    continue;
                };
                if let Some(res) = instr.result {
                    defining_instr.insert(res, (block.id, iid));
                }
                match &instr.kind {
                    LoweredInstrKind::StoreLocal { local, value } => {
                        stores_by_local
                            .entry(*local)
                            .or_default()
                            .push((block.id, iid, *value));
                        block_writes.entry(block.id).or_default().insert(*local);
                    }
                    LoweredInstrKind::StoreIndex { base, .. } => {
                        block_writes.entry(block.id).or_default().insert(*base);
                    }
                    LoweredInstrKind::StoreField { base, .. } => {
                        block_writes.entry(block.id).or_default().insert(*base);
                    }
                    _ => {}
                }
            }
        }

        // Compute strict dominator sets via standard iterative dataflow.
        let mut reachable: BTreeSet<LoweredBlockId> = BTreeSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(routine.entry_block);
        reachable.insert(routine.entry_block);
        while let Some(b) = queue.pop_front() {
            if let Some(bs) = succs.get(&b) {
                for &s in bs {
                    if reachable.insert(s) {
                        queue.push_back(s);
                    }
                }
            }
        }
        let mut doms: BTreeMap<LoweredBlockId, BTreeSet<LoweredBlockId>> = BTreeMap::new();
        for &b in &reachable {
            if b == routine.entry_block {
                let mut s = BTreeSet::new();
                s.insert(b);
                doms.insert(b, s);
            } else {
                doms.insert(b, reachable.clone());
            }
        }
        let mut changed = true;
        while changed {
            changed = false;
            for &b in &reachable {
                if b == routine.entry_block {
                    continue;
                }
                let rpreds: Vec<LoweredBlockId> = preds
                    .get(&b)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|p| reachable.contains(p))
                    .collect();
                if rpreds.is_empty() {
                    continue;
                }
                let mut inter = doms[&rpreds[0]].clone();
                for &p in &rpreds[1..] {
                    inter.retain(|x| doms[&p].contains(x));
                }
                inter.insert(b);
                if inter != doms[&b] {
                    doms.insert(b, inter);
                    changed = true;
                }
            }
        }
        let mut idom: BTreeMap<LoweredBlockId, LoweredBlockId> = BTreeMap::new();
        for (&b, dset) in &doms {
            if b == routine.entry_block {
                continue;
            }
            if let Some(&immediate) = dset
                .iter()
                .filter(|&&d| d != b)
                .max_by_key(|d| doms[d].len())
            {
                idom.insert(b, immediate);
            }
        }

        // Recognize lowered short-circuit `and`/`or` result locals (exactly 2 stores).
        let mut short_circuits: BTreeMap<LoweredLocalId, ShortCircuitDef> = BTreeMap::new();
        for (&local, stores) in &stores_by_local {
            if stores.len() != 2 {
                continue;
            }
            for (i_l, i_r) in [(0, 1), (1, 0)] {
                let (lb, _, lval) = stores[i_l];
                let (rb, _, rval) = stores[i_r];
                let Some(lblock) = routine.blocks.get(lb) else {
                    continue;
                };
                let Some(rblock) = routine.blocks.get(rb) else {
                    continue;
                };
                let Some(LoweredTerminator::Branch {
                    condition,
                    then_block,
                    else_block,
                }) = lblock.terminator
                else {
                    continue;
                };
                let Some(LoweredTerminator::Jump { target: join }) = rblock.terminator else {
                    continue;
                };
                if condition != lval {
                    continue;
                }
                if then_block == rb && else_block == join {
                    short_circuits.insert(
                        local,
                        ShortCircuitDef {
                            is_and: true,
                            left: lval,
                            right: rval,
                            left_block: lb,
                            right_block: rb,
                        },
                    );
                    break;
                } else if else_block == rb && then_block == join {
                    short_circuits.insert(
                        local,
                        ShortCircuitDef {
                            is_and: false,
                            left: lval,
                            right: rval,
                            left_block: lb,
                            right_block: rb,
                        },
                    );
                    break;
                }
            }
        }

        Self {
            preds,
            idom,
            defining_instr,
            stores_by_local,
            short_circuits,
            block_writes,
        }
    }

    fn dominates(&self, a: LoweredBlockId, mut b: LoweredBlockId) -> bool {
        loop {
            if a == b {
                return true;
            }
            match self.idom.get(&b) {
                Some(&p) => b = p,
                None => return false,
            }
        }
    }

    /// Returns true if any block strictly between `from` and `to` (or `to` before
    /// `before_instr`) writes to any local in `watched`.
    fn has_intervening_write(
        &self,
        routine: &LoweredRoutine,
        from: LoweredBlockId,
        to: LoweredBlockId,
        before_instr: LoweredInstrId,
        watched: &BTreeSet<LoweredLocalId>,
    ) -> bool {
        if watched.is_empty() {
            return false;
        }
        // Check instructions inside `to` strictly before `before_instr`.
        if let Some(tb) = routine.blocks.get(to) {
            for &iid in &tb.instructions {
                if iid == before_instr {
                    break;
                }
                if let Some(instr) = routine.instructions.get(iid) {
                    if let Some(w) = written_local(&instr.kind) {
                        if watched.contains(&w) {
                            return true;
                        }
                    }
                }
            }
        }
        if from == to {
            return false;
        }
        // BFS backwards from `to` stopping at `from` to find all intermediate blocks.
        let mut visited: BTreeSet<LoweredBlockId> = BTreeSet::new();
        let mut q = VecDeque::new();
        for &p in self.preds.get(&to).into_iter().flatten() {
            if visited.insert(p) {
                q.push_back(p);
            }
        }
        while let Some(b) = q.pop_front() {
            if b == from {
                continue;
            }
            if let Some(writes) = self.block_writes.get(&b) {
                if writes.iter().any(|w| watched.contains(w)) {
                    return true;
                }
            }
            for &p in self.preds.get(&b).into_iter().flatten() {
                if visited.insert(p) {
                    q.push_back(p);
                }
            }
        }
        false
    }
}

fn written_local(kind: &LoweredInstrKind) -> Option<LoweredLocalId> {
    match kind {
        LoweredInstrKind::StoreLocal { local, .. } => Some(*local),
        LoweredInstrKind::StoreIndex { base, .. } => Some(*base),
        LoweredInstrKind::StoreField { base, .. } => Some(*base),
        _ => None,
    }
}

/// Symbolic translation of lowered local expressions into proof `Term`s.
struct TermBuilder<'a> {
    routine: &'a LoweredRoutine,
    cfg: &'a CallerCfgInfo,
    call_block: LoweredBlockId,
    free_locals: BTreeSet<LoweredLocalId>,
    expand_arith: bool,
}

impl<'a> TermBuilder<'a> {
    fn term_for_local(&mut self, local: LoweredLocalId, depth: usize) -> Term {
        if depth > 32 {
            return self.sym_var(local);
        }
        // Short-circuit `and` / `or` result local.
        if let Some(sc) = self.cfg.short_circuits.get(&local) {
            let (is_and, left, right, lb, rb) =
                (sc.is_and, sc.left, sc.right, sc.left_block, sc.right_block);
            if self.cfg.dominates(lb, self.call_block) {
                let _ = rb;
                let lt = self.term_for_local(left, depth + 1);
                let rt = self.term_for_local(right, depth + 1);
                return Term::new(
                    TermKind::Binary {
                        op: if is_and { BinOp::And } else { BinOp::Or },
                        lhs: Box::new(lt),
                        rhs: Box::new(rt),
                    },
                    Span::default(),
                );
            }
        }
        // Single-store immutable local whose store dominates the call site:
        // only inline constants / boolean short-circuits (or pure arithmetic when
        // expanding inside a guard) so `var x: int = expr` stays a typed `int` var
        // shared identically between `if (x > ...)` and `callee(x)`.
        if let Some(stores) = self.cfg.stores_by_local.get(&local) {
            if stores.len() == 1 {
                let (sb, _, val) = stores[0];
                if self.cfg.dominates(sb, self.call_block) {
                    if let Some(&(_, def_i)) = self.cfg.defining_instr.get(&val) {
                        if let Some(instr) = self.routine.instructions.get(def_i) {
                            if matches!(
                                instr.kind,
                                LoweredInstrKind::Const(
                                    LoweredOperand::Int(_) | LoweredOperand::Bool(_)
                                )
                            ) {
                                return self.term_for_local(val, depth + 1);
                            }
                        }
                    }
                }
            }
            return self.sym_var(local);
        }
        // Pure instruction result.
        let Some(&(def_b, def_i)) = self.cfg.defining_instr.get(&local) else {
            return self.sym_var(local);
        };
        let _ = def_b;
        let Some(instr) = self.routine.instructions.get(def_i) else {
            return self.sym_var(local);
        };
        match &instr.kind {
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
            | LoweredInstrKind::ReadBorrow { borrow: src } => self.term_for_local(*src, depth + 1),
            LoweredInstrKind::ConstructBorrow { owner, path, .. } if path.is_empty() => {
                self.term_for_local(*owner, depth + 1)
            }
            LoweredInstrKind::BinaryOp { op, left, right } => {
                let is_arith = matches!(
                    op,
                    LoweredBinaryOp::Add | LoweredBinaryOp::Sub | LoweredBinaryOp::Mul
                );
                if is_arith && !self.expand_arith {
                    return self.sym_var(local);
                }
                let Some(pop) = map_bin_op(*op) else {
                    return self.sym_var(local);
                };
                let lt = self.term_for_local(*left, depth + 1);
                let rt = self.term_for_local(*right, depth + 1);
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
                let ot = self.term_for_local(*operand, depth + 1);
                Term::new(
                    TermKind::Unary {
                        op: pop,
                        operand: Box::new(ot),
                    },
                    Span::default(),
                )
            }
            LoweredInstrKind::LengthOf { operand } => {
                let ot = self.term_for_local(*operand, depth + 1);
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
            TermKind::Name(Path::single(&format!("__l{}", local.0), Span::default())),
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

#[allow(clippy::too_many_arguments)]
fn prove_call_site_with_guards(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    caller: &LoweredRoutine,
    call_block: LoweredBlockId,
    call_instr_id: LoweredInstrId,
    args: &[LoweredLocalId],
    callee: &CalleeReqInfo,
    cfg: &CallerCfgInfo,
) -> Result<(), String> {
    let mark = e.statement_checkpoint();
    e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let result = prove_call_site_inner(e, ws, caller, call_block, call_instr_id, args, callee, cfg);
    e.discard_statement(mark);
    result
}

#[allow(clippy::too_many_arguments)]
fn prove_call_site_inner(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    caller: &LoweredRoutine,
    call_block: LoweredBlockId,
    call_instr_id: LoweredInstrId,
    args: &[LoweredLocalId],
    callee: &CalleeReqInfo,
    cfg: &CallerCfgInfo,
) -> Result<(), String> {
    let Some(mut spec_ty) = e.find(callee.spec_kname).map(|i| i.ty) else {
        return Err("missing callee spec".to_string());
    };

    // Collect non-Prop parameter types from `callee::spec`.
    let mut param_tys: Vec<ExprId> = Vec::new();
    let mut probe_ty = spec_ty;
    while let ExprKind::Pi(_, bi, d, b) = e.k.store.kind(probe_ty) {
        if !e.k.store.has_loose_bvars(b) && e.is_prop(d).unwrap_or(false) {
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

    // Build symbolic terms for call arguments and dominating branch guards.
    let mut tb = TermBuilder {
        routine: caller,
        cfg,
        call_block,
        free_locals: BTreeSet::new(),
        expand_arith: false,
    };
    let arg_terms: Vec<Term> = args.iter().map(|&a| tb.term_for_local(a, 0)).collect();

    let mut guard_terms: Vec<(Term, bool)> = Vec::new();
    let mut cur = call_block;
    while let Some(&pred) = cfg.idom.get(&cur) {
        if let Some(pblock) = caller.blocks.get(pred) {
            if let Some(LoweredTerminator::Branch {
                condition,
                then_block,
                else_block,
            }) = pblock.terminator
            {
                let cur_preds = cfg.preds.get(&cur).map(Vec::len).unwrap_or(0);
                if cur_preds == 1 && then_block != else_block {
                    let polarity = if then_block == cur {
                        Some(true)
                    } else if else_block == cur {
                        Some(false)
                    } else {
                        None
                    };
                    if let Some(is_true) = polarity {
                        let mut guard_tb = TermBuilder {
                            routine: caller,
                            cfg,
                            call_block,
                            free_locals: BTreeSet::new(),
                            expand_arith: true,
                        };
                        let gterm = guard_tb.term_for_local(condition, 0);
                        if !cfg.has_intervening_write(
                            caller,
                            pred,
                            call_block,
                            call_instr_id,
                            &guard_tb.free_locals,
                        ) {
                            tb.free_locals.extend(guard_tb.free_locals);
                            guard_terms.push((gterm, is_true));
                        }
                    }
                }
            }
        }
        cur = pred;
    }

    // Populate elaboration scope with free variables typed from lowered types / callee params.
    let mut sc = Scope::new(&callee.namespace);
    let mut fvar_binders: Vec<ExprId> = Vec::new();
    let mut local_type_hints: BTreeMap<LoweredLocalId, ExprId> = BTreeMap::new();
    for ((&arg_local, arg_term), &pty) in args.iter().zip(arg_terms.iter()).zip(param_tys.iter()) {
        local_type_hints.entry(arg_local).or_insert(pty);
        if let TermKind::Name(p) = &arg_term.kind {
            if p.segments.len() == 1 {
                if let Some(id) = p.segments[0]
                    .strip_prefix("__l")
                    .and_then(|s| s.parse::<usize>().ok())
                {
                    local_type_hints.entry(LoweredLocalId(id)).or_insert(pty);
                }
            }
        }
    }
    for &loc in &tb.free_locals {
        let kty = local_type_hints
            .get(&loc)
            .copied()
            .or_else(|| kernel_ty_for_lowered_local(e, ws, caller, loc))
            .unwrap_or_else(|| e.cnst(e.n.int, &[]));
        let name = format!("__l{}", loc.0);
        let fv = e.mk_local(&name, kty, BinderInfo::Default);
        sc.push(fv, &name, kty, LocalKind::Param);
        fvar_binders.push(fv);
    }

    // Elaborate arguments against `callee::spec`'s parameter types and extract `req` Props.
    let mut req_props: Vec<ExprId> = Vec::new();
    let mut arg_idx = 0;
    while let ExprKind::Pi(_, bi, d, b) = e.k.store.kind(spec_ty) {
        if !e.k.store.has_loose_bvars(b) && e.is_prop(d).unwrap_or(false) {
            req_props.push(d);
            spec_ty = b;
        } else if bi == BinderInfo::Default && arg_idx < arg_terms.len() {
            let arg_expr = e
                .elab_against(&mut sc, &arg_terms[arg_idx], d)
                .map_err(|l| l.fail.text())?;
            let arg_expr = e.instantiate(arg_expr);
            arg_idx += 1;
            spec_ty = e.k.store.instantiate1(b, arg_expr);
        } else {
            return Err("unsupported generic/implicit binder in callee spec".to_string());
        }
    }
    if req_props.is_empty() {
        return Ok(());
    }

    // Elaborate dominating guards as hypotheses in `sc`.
    let prop_ty = e.prop();
    let mut guard_hyps: Vec<ExprId> = Vec::new();
    for (idx, (gterm, is_true)) in guard_terms.into_iter().enumerate() {
        let final_term = if is_true {
            gterm
        } else {
            Term::new(
                TermKind::Unary {
                    op: UnOp::Not,
                    operand: Box::new(gterm),
                },
                Span::default(),
            )
        };
        if let Ok(g_expr) = e.elab_against(&mut sc, &final_term, prop_ty) {
            let g_expr = e.instantiate(g_expr);
            let hname = format!("__g{idx}");
            let hv = e.mk_local(&hname, g_expr, BinderInfo::Default);
            sc.push(hv, &hname, g_expr, LocalKind::Hyp);
            guard_hyps.push(hv);
        }
    }

    // Prove and kernel-check every `req` obligation.
    let mut all_binders = fvar_binders;
    all_binders.extend(guard_hyps);
    for req in req_props {
        let g = e.new_goal(sc.clone(), req);
        let snap = e.meta.snapshot();
        let proved = e.tac_lia(&g, Span::default()).is_ok()
            || e.tac_ring(&g, Span::default()).is_ok()
            || e.tac_rfl(&g, Span::default()).is_ok();
        if !proved {
            e.meta.rollback(snap);
            return Err(e.view_goal(&g).render());
        }
        let body = e.instantiate(g.term);
        if e.has_unassigned(body) {
            e.meta.rollback(snap);
            return Err(e.view_goal(&g).render());
        }
        let proof = e.k.store.mk_lambda_fvars(&all_binders, body);
        let expected_ty = e.k.store.mk_pi_fvars(&all_binders, req);
        let limits = kernel_limits(DEFAULT_FUEL);
        let checked = {
            let mut tc = fol_kernel::TypeChecker::new(&mut e.k.store, &e.k.env, limits);
            tc.check(proof)
                .and_then(|ty| tc.is_def_eq(ty, expected_ty))
                .unwrap_or(false)
        };
        if !checked {
            e.meta.rollback(snap);
            return Err(e.view_goal(&g).render());
        }
    }
    Ok(())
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
