//! Proves at every call that the `req` of the callee holds, and collects the
//! calls that a release build may send to a copy without checks.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use fol_kernel::{BinderInfo, ExprId, ExprKind, NameId};
use fol_logic::{Expr, Literal};
use fol_lower::{
    LoweredBinaryOp, LoweredBlockId, LoweredBuiltinType, LoweredGlobalId, LoweredGlobalInit,
    LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocalId, LoweredLogic, LoweredOperand,
    LoweredRoutine, LoweredRoutineId, LoweredTerminator, LoweredType, LoweredTypeId,
    LoweredUnaryOp, LoweredWorkspace,
};
use fol_types::IntWidth;

use super::collect::{FunContract, ProofInput};
use super::contracts::auto_prove_spec;
use super::run::{locate, ProofOutcome};
use crate::engine::{kernel_limits, Engine, GlobalKind, DEFAULT_FUEL};
use crate::error::{LawFault, LawUnproven, ProofError, ProofErrorKind};
use crate::pre::{BinOp, Path, Span, Term, TermKind, UnOp};
use crate::reflect::cfg::{dominators, reachable, successors, uses_defs};
use crate::reflect::{ReflectedFn, Reflector};
use crate::scope::{LocalKind, Scope};
use crate::session::{Applied, ArgKind, Session};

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
    let is_any_taken = input.contracts.iter().any(|c| c.is_taken);
    if out.verified_guarded_routines.is_empty() && contracts.is_empty() && !is_any_taken {
        return;
    }
    let mut specs = specs_of(session, ws);
    specs.extend(taken_specs(session, ws, input));
    let taken = input.contracts.iter().filter(|c| c.is_taken);
    let with_premise = taken.filter(|c| is_asking(session, c));
    let mut contracts_of_callees = contracts.clone();
    contracts_of_callees.extend(with_premise.map(|c| (c.routine.as_str(), c)));
    let callees = callees_with_req(ws, &specs, &contracts_of_callees, out);
    if callees.is_empty() {
        return;
    }

    let proved = proved_specs(session, out);
    let entry_pkg = ws.entry_package();
    for (routine, rule) in entry_pkg.logic.iter().flat_map(rules_that_call) {
        if let Some(callee) = callees.get(&routine) {
            let error = unchecked_use(rule, callee, format!("called by the rules of `{rule}`"));
            report(out, input, "", callee, error);
        }
    }
    let mut paths: BTreeMap<String, usize> = BTreeMap::new();
    for routine in entry_pkg.routine_decls.values() {
        let path = path_of_caller(ws, routine);
        *paths.entry(path).or_default() += 1;
    }
    for caller in entry_pkg.routine_decls.values() {
        let sites = call_sites(caller, &callees);
        let mut unchecked = unchecked_uses(caller);
        unchecked.retain(|(routine, _)| callees.contains_key(routine));
        if caller.asm_spec.is_some() || (sites.is_empty() && unchecked.is_empty()) {
            continue;
        }
        let caller_path = path_of_caller(ws, caller);
        let unit = caller.source_unit_id.and_then(|sid| {
            let mut units = entry_pkg.source_units.iter();
            units.find(|unit| unit.source_unit_id == sid)
        });
        let caller_file = unit.map(|unit| unit.path.clone()).unwrap_or_default();
        for (routine, place) in unchecked {
            let callee = &callees[&routine];
            let error = unchecked_use(&caller_path, callee, place.to_string());
            report(out, input, &caller_file, callee, error);
        }
        let premise = spec_of(session, &caller_path);
        // Without a proof of its own contract, a caller has no copy whose calls
        // may rest on the `req` of it. Nor do calls count that a routine of the
        // same name could be taken for.
        let has_contract = contracts.contains_key(caller_path.as_str());
        let is_proved = !has_contract || out.verified_guarded_routines.contains_key(&caller_path);
        let is_kept = is_proved && paths[&caller_path] == 1;
        let mut caller = Caller {
            ws,
            cfg: CallerCfgInfo::build(caller),
            premise,
            specs: &specs,
            proved: &proved,
            records: records_of(&mut session.engine, ws, caller),
            shown: BTreeMap::new(),
            has_left_out: Cell::new(false),
        };
        let mut open = Vec::new();
        for site in caller.cfg.in_order(sites) {
            let callee = &callees[&site.callee];
            let shown = show_call(&mut session.engine, &site, callee, &caller);
            let wanted = shown.as_ref().map_or(Wanted::Kept, |wanted| *wanted);
            caller.shown.insert(site.instr, wanted);
            match shown {
                Ok(Wanted::Kept) => {}
                Ok(wanted) => keep_call(out, &caller_path, callee, &site, is_kept, wanted),
                Err(goal) => open.push((site, goal)),
            }
        }
        if open.is_empty() {
            continue;
        }
        let params = caller.cfg.routine.params.len();
        let proof = proof_of_caller(
            session,
            reflector,
            (&caller_path, params),
            has_contract,
            out,
        );
        let proof = proof.unwrap_or_default();
        for (site, goal) in open {
            let callee = &callees[&site.callee];
            // A proof that applies the contract of the callee shows its `req`.
            let engine = &mut session.engine;
            if proof.is_about(&site, callee, &caller.cfg)
                && prove_call(engine, &site, callee, &caller, Wanted::Broken).is_err()
            {
                let is_kept = is_kept && !proof.is_assumed;
                keep_call(out, &caller_path, callee, &site, is_kept, Wanted::Proved);
                continue;
            }
            let error = unproved_call(&caller_path, callee, &goal);
            report(out, input, &caller_file, callee, error);
        }
    }
}

/// The least that shows the `req` of the callee at a call, or the goal that is left.
fn show_call(
    e: &mut Engine,
    site: &CallSite,
    callee: &CalleeReqInfo,
    caller: &Caller<'_>,
) -> Result<Wanted, String> {
    let mut left = String::new();
    for wanted in [Wanted::Proved, Wanted::WithSums, Wanted::Kept] {
        caller.has_left_out.set(false);
        match prove_call(e, site, callee, caller, wanted) {
            Ok(()) => return Ok(wanted),
            Err(goal) => left = goal,
        }
        if !caller.has_left_out.get() {
            break;
        }
    }
    Err(left)
}

/// Notes that a call may run without checks.
fn keep_call(
    out: &mut ProofOutcome,
    caller: &str,
    callee: &CalleeReqInfo,
    site: &CallSite,
    is_kept: bool,
    wanted: Wanted,
) {
    if callee.is_verified_guarded && is_kept && site.is_direct {
        let calls = out.verified_call_sites.entry(caller.to_string());
        calls.or_default().insert(site.instr);
        if wanted == Wanted::WithSums {
            let calls = out.call_sites_with_sums.entry(caller.to_string());
            calls.or_default().insert(site.instr);
        }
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

/// The contracts that are taken as they are stated.
fn taken_specs(session: &mut Session, ws: &LoweredWorkspace, input: &ProofInput) -> Specs {
    let taken = input.contracts.iter().filter(|one| one.is_taken);
    let taken: BTreeSet<&str> = taken.map(|one| one.routine.as_str()).collect();
    let mut specs = Specs::new();
    for pkg in ws.packages().filter(|_| !taken.is_empty()) {
        for (&id, routine) in &pkg.routine_decls {
            let path = ws.routine_fol_path(pkg, routine);
            let Some(path) = path.filter(|path| taken.contains(path.as_str())) else {
                continue;
            };
            let name = name_of_spec(session, &path);
            if session.engine.find(name).is_some() {
                specs.insert(id, name);
            }
        }
    }
    specs
}

/// Whether a contract that is taken as it is stated asks anything of a call.
fn is_asking(session: &mut Session, contract: &FunContract) -> bool {
    let name = name_of_spec(session, &contract.routine);
    let e = &mut session.engine;
    let Some(mut ty) = e.find(name).map(|spec| spec.ty) else {
        return false;
    };
    while let ExprKind::Pi(_, bi, d, b) = e.k.store.kind(ty) {
        if is_premise(e, d, b) {
            return true;
        }
        let param = e.mk_local("_p", d, bi);
        ty = e.k.store.instantiate1(b, param);
    }
    false
}

fn name_of_spec(session: &mut Session, routine: &str) -> NameId {
    let path: Vec<String> = routine.split("::").map(str::to_string).collect();
    let name = crate::names::kernel_path(&path);
    session.engine.k.store.name(&format!("{name}.spec"))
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
    /// How the calls before were shown.
    shown: BTreeMap<LoweredInstrId, Wanted>,
    /// Whether the last attempt went without something that may hold.
    has_left_out: Cell<bool>,
    /// Its locals that hold records.
    records: BTreeMap<LoweredLocalId, Record>,
}

/// How proofs write a record: its type, what makes one, and its fields in order.
#[derive(Clone)]
struct Record {
    ty: ExprId,
    maker: Vec<String>,
    fields: Vec<String>,
}

/// The locals of a routine that hold records.
fn records_of(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    caller: &LoweredRoutine,
) -> BTreeMap<LoweredLocalId, Record> {
    let mut known: BTreeMap<LoweredTypeId, Option<Record>> = BTreeMap::new();
    let mut records = BTreeMap::new();
    for (local, of_local) in caller.locals.iter_with_ids() {
        let Some(ty) = of_local.type_id else { continue };
        let record = known.entry(ty).or_insert_with(|| {
            let path = crate::reflect::type_path(ws, ty)?;
            let mut path: Vec<String> = path.split("::").map(str::to_string).collect();
            let name = e.k.store.name(&crate::names::kernel_path(&path));
            let Some(GlobalKind::Type {
                fields,
                structure: true,
                ..
            }) = e.globals.info.get(&name)
            else {
                return None;
            };
            let fields = fields.first()?.clone();
            let sort = e.find(name)?.ty;
            if !matches!(e.k.store.kind(sort), ExprKind::Sort(_)) {
                return None;
            }
            path.push("mk".to_string());
            let ty = e.k.store.mk_const(name, &[]);
            Some(Record {
                ty,
                maker: path,
                fields,
            })
        });
        records.extend(record.clone().map(|record| (local, record)));
    }
    records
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

/// The path of a caller, or what it is called where its receiver has no path.
fn path_of_caller(ws: &LoweredWorkspace, caller: &LoweredRoutine) -> String {
    let path = ws.routine_fol_path(ws.entry_package(), caller);
    path.unwrap_or_else(|| {
        let receiver = caller.receiver_type;
        let receiver = receiver.map(|ty| ws.type_table().render_type(ty));
        let receiver = receiver.unwrap_or_default();
        format!("({receiver}){}", caller.name)
    })
}

/// The routines that a caller uses where their `req` cannot be checked, and how.
fn unchecked_uses(caller: &LoweredRoutine) -> BTreeSet<(LoweredRoutineId, &'static str)> {
    let mut uses = BTreeSet::new();
    for instr in caller.instructions.iter() {
        match &instr.kind {
            LoweredInstrKind::RoutineRef { routine }
            | LoweredInstrKind::ClosureRef { routine, .. } => {
                uses.insert((*routine, "taken as a value"));
            }
            LoweredInstrKind::FinalizeEach {
                callee,
                secondary_callee,
                ..
            } => {
                let callees = [Some(*callee), *secondary_callee].into_iter().flatten();
                uses.extend(callees.map(|one| (one, "called for each value in a container")));
            }
            _ => {}
        }
    }
    uses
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
    applied: Vec<Applied>,
    is_assumed: bool,
}

impl CallerProof {
    /// Whether it may have applied the contract of the callee to this call.
    fn is_about(&self, site: &CallSite, callee: &CalleeReqInfo, cfg: &CallerCfgInfo) -> bool {
        let args = site.args.iter().map(|&arg| cfg.kind_of(arg, site));
        let args: Vec<ArgKind> = args.collect();
        let fits = |(call, proof): (&ArgKind, &ArgKind)| match (call, proof) {
            (ArgKind::Param(call), ArgKind::Param(proof)) => call == proof,
            (ArgKind::Constant, ArgKind::Param(_)) => false,
            (_, ArgKind::Constant) => *call == ArgKind::Constant,
            _ => true,
        };
        let mut applied = self.applied.iter();
        applied.any(|one| one.contract == callee.spec_kname && args.iter().zip(&one.args).all(fits))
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
    let params = rfn.params.len();
    let proof = proof.map(|proof| CallerProof {
        applied: session.applied_contracts(proof, params),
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
    (caller, params): (&str, usize),
    has_contract: bool,
    out: &ProofOutcome,
) -> Option<CallerProof> {
    let theorem = out.verified_total_routines.get(caller);
    let theorem = theorem.or_else(|| out.verified_guarded_routines.get(caller));
    if let Some(theorem) = theorem {
        let theorem = session.record(theorem)?.kernel;
        let proof = session.engine.k.env.find(theorem)?.value()?;
        return Some(CallerProof {
            applied: session.applied_contracts(proof, params),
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
    /// The block that both ways lead to.
    end: LoweredBlockId,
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
                let Some(LoweredTerminator::Jump { target: end }) =
                    self.routine.blocks.get(right_block)?.terminator
                else {
                    return None;
                };
                let is_right = |block| block != end && self.dominates(block, right_block);
                let is_and = else_block == end && is_right(then_block);
                let is_or = then_block == end && is_right(else_block);
                let ways: BTreeSet<_> = self.preds.get(&end)?.iter().copied().collect();
                let is_whole = ways == BTreeSet::from([left_block, right_block]);
                (condition == left && is_whole && (is_and || is_or)).then_some(ShortCircuitDef {
                    is_and,
                    left: (left, Place::new(left_block, left_id)),
                    right: (right, Place::new(right_block, right_id)),
                    end,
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
        self.dominates(both.end, at.block).then_some(both)
    }

    /// Where a local has its value from at a place, if it is a copy or a loan.
    fn source_of(&self, local: LoweredLocalId, at: Place) -> Option<(LoweredLocalId, Place)> {
        let change = self.only_change(local, at)?;
        let source = match self.instr_at(change)? {
            LoweredInstrKind::LoadLocal { local }
            | LoweredInstrKind::CloneLocal { local }
            | LoweredInstrKind::ReadBorrow { borrow: local } => local,
            LoweredInstrKind::ConstructBorrow { owner, path, .. } if path.is_empty() => owner,
            _ => return None,
        };
        Some((*source, change))
    }

    /// The local that a copy or a loan goes back to, and where it was read.
    fn origin_of(&self, mut local: LoweredLocalId, mut at: Place) -> (LoweredLocalId, Place) {
        while let Some(source) = self.source_of(local, at) {
            (local, at) = source;
        }
        (local, at)
    }

    /// What an argument of a call is.
    fn kind_of(&self, arg: LoweredLocalId, site: &CallSite) -> ArgKind {
        let (local, at) = self.origin_of(arg, site.place());
        if self.is_constant(local, at) {
            return ArgKind::Constant;
        }
        let param = self.routine.params.iter().position(|&param| param == local);
        let param = param.filter(|_| !self.changes.contains_key(&local));
        param.map_or(ArgKind::Other, ArgKind::Param)
    }

    fn is_literal(&self, local: LoweredLocalId, at: Place) -> bool {
        let value = self.only_change(local, at);
        let value = value.and_then(|change| self.instr_at(change));
        matches!(value, Some(LoweredInstrKind::Const(_)))
    }

    fn is_constant(&self, local: LoweredLocalId, at: Place) -> bool {
        let Some(change) = self.only_change(local, at) else {
            return false;
        };
        match self.instr_at(change) {
            Some(LoweredInstrKind::Const(_)) => true,
            Some(LoweredInstrKind::BinaryOp { left, right, .. }) => {
                self.is_constant(*left, change) && self.is_constant(*right, change)
            }
            Some(
                LoweredInstrKind::UnaryOp { operand: value, .. }
                | LoweredInstrKind::StoreLocal { value, .. },
            ) => self.is_constant(*value, change),
            _ => {
                (self.source_of(local, at)).is_some_and(|(source, at)| self.is_constant(source, at))
            }
        }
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

    /// Where a local gets the value of a field, if it gets no other. In a
    /// condition, not every way to a call has to pass that.
    fn field_read(&self, local: LoweredLocalId) -> Option<Place> {
        let &[(block, id)] = self.changes.get(&local)?.as_slice() else {
            return None;
        };
        let is_field = matches!(self.instr(id), Some(LoweredInstrKind::FieldAccess { .. }));
        is_field.then(|| Place::new(block, id))
    }

    /// The calls with each after those that are passed on every way to it.
    fn in_order(&self, mut sites: Vec<CallSite>) -> Vec<CallSite> {
        let depth = |mut block| {
            let mut depth = 0;
            while let Some(&above) = self.idom.get(&block) {
                (block, depth) = (above, depth + 1);
            }
            depth
        };
        sites.sort_by_key(|site| depth(site.block));
        sites
    }

    /// Whether nothing between a read and the call changes what was read. What
    /// the call itself borrows still has its value.
    fn is_unchanged(&self, local: LoweredLocalId, read: Place, site: &CallSite) -> bool {
        if self.only_change(local, read).is_some() {
            return true;
        }
        let Some(changes) = self.changes.get(&local) else {
            return true;
        };
        // A read that not every way to the call passes counts from above it.
        let (mut from, mut after) = (read.block, read.instr);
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
            if is_for_call && !between.contains(&site.block) {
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
    types: &'a LocalTypes<'a>,
    site: &'a CallSite,
    /// What the terms name.
    free_locals: Vec<LoweredLocalId>,
    is_guard: bool,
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
    fn new(types: &'a LocalTypes<'a>, site: &'a CallSite, is_guard: bool) -> Self {
        Self {
            types,
            site,
            free_locals: Vec::new(),
            is_guard,
        }
    }

    /// The value that a local has at a place, if that still holds at the call.
    fn term_for_local(&mut self, local: LoweredLocalId, at: Place, depth: usize) -> Option<Term> {
        const DEEPEST: usize = 32;
        let known = self.free_locals.len();
        let expanded = (depth < DEEPEST).then(|| self.expanded(local, at, depth + 1));
        expanded.flatten().or_else(|| {
            self.free_locals.truncate(known);
            self.sym_var(local, at)
        })
    }

    /// The value as what it is worked out from, unless that is unknown, has
    /// changed or has no type. A variable with a number keeps its name unless it
    /// always holds one constant.
    fn expanded(&mut self, local: LoweredLocalId, at: Place, depth: usize) -> Option<Term> {
        let cfg = &self.types.caller.cfg;
        if let Some(both) = cfg.operands_at(local, at) {
            let lhs = self.term_for_local(both.left.0, both.left.1, depth)?;
            let rhs = self.term_for_local(both.right.0, both.right.1, depth)?;
            let op = if both.is_and { BinOp::And } else { BinOp::Or };
            return Some(binary(op, lhs, rhs));
        }
        if let Some((source, at)) = cfg.source_of(local, at) {
            return self.term_for_local(source, at, depth);
        }
        let change = cfg.only_change(local, at)?;
        match cfg.instr_at(change)? {
            LoweredInstrKind::StoreLocal { value, .. } => {
                let source = cfg.only_change(*value, change);
                let is_constant = matches!(
                    source.and_then(|source| cfg.instr_at(source)),
                    Some(LoweredInstrKind::Const(LoweredOperand::Int(_)))
                );
                let is_bool = self.types.of(local) == Some(self.types.boolean);
                let is_record = self.record(local).is_some();
                let value = (is_constant || is_bool || is_record).then_some(*value)?;
                self.term_for_local(value, change, depth)
            }
            LoweredInstrKind::Const(LoweredOperand::Int(n)) => Some(number(*n)),
            LoweredInstrKind::LoadGlobal { global } => self.types.constant(*global).map(number),
            LoweredInstrKind::Const(LoweredOperand::Bool(b)) => Some(term(TermKind::Bool(*b))),
            LoweredInstrKind::BinaryOp { op, left, right } => {
                let op = map_bin_op(*op)
                    .filter(|_| !is_arith(*op) || self.is_guard && self.types.counts_sums())?;
                let left = self.term_for_local(*left, change, depth)?;
                let right = self.term_for_local(*right, change, depth)?;
                Some(binary(op, left, right))
            }
            LoweredInstrKind::UnaryOp { op, operand } => {
                let is_exact = *op == LoweredUnaryOp::Not
                    || cfg.is_literal(*operand, change)
                    || self.types.counts_sums();
                let operand = is_exact.then(|| self.term_for_local(*operand, change, depth))??;
                Some(unary(map_un_op(*op), operand))
            }
            LoweredInstrKind::ConstructRecord { fields, .. } => {
                let record = self.record(local)?;
                let values = record.fields.iter().map(|field| {
                    let (_, value) = fields.iter().find(|(name, _)| name == field)?;
                    self.term_for_local(*value, change, depth)
                });
                let args = values.collect::<Option<_>>()?;
                let maker: Vec<&str> = record.maker.iter().map(String::as_str).collect();
                let func = Box::new(name(&maker));
                Some(term(TermKind::App { func, args }))
            }
            LoweredInstrKind::LengthOf { operand } if self.types.is_list(*operand) => {
                let args = vec![self.term_for_local(*operand, change, depth)?];
                let func = Box::new(name(&["lst", "len"]));
                Some(term(TermKind::App { func, args }))
            }
            _ => None,
        }
    }

    /// The record that a local holds, where it is passed on.
    fn record(&self, local: LoweredLocalId) -> Option<&'a Record> {
        let records = &self.types.caller.records;
        records.get(&local).filter(|_| !self.is_guard)
    }

    fn sym_var(&mut self, local: LoweredLocalId, at: Place) -> Option<Term> {
        match self.is_guard {
            true => self.types.of(local)?,
            false => self.types.of_any(local)?,
        };
        let cfg = &self.types.caller.cfg;
        cfg.is_unchanged(local, at, self.site).then(|| {
            self.free_locals.push(local);
            name(&[&local_name(local)])
        })
    }
}

/// The proof types of the locals of a caller, where they have one.
struct LocalTypes<'a> {
    caller: &'a Caller<'a>,
    ints: Vec<(IntWidth, ExprId)>,
    wanted: Wanted,
    boolean: ExprId,
    /// Those that the callee gives to its arguments and what they are copies of.
    of_args: BTreeMap<LoweredLocalId, ExprId>,
}

impl<'a> LocalTypes<'a> {
    fn new(
        e: &mut Engine,
        caller: &'a Caller<'a>,
        site: &CallSite,
        params: &[ExprId],
        wanted: Wanted,
    ) -> Self {
        let ints = crate::widths::all().into_iter().map(|width| {
            let name = e.k.store.name(width.kernel);
            (width.int, e.k.store.mk_const(name, &[]))
        });
        let ints = ints.collect();
        let mut of_args = BTreeMap::new();
        for (&arg, &param) in site.args.iter().zip(params) {
            let mut copy = Some((arg, site.place()));
            while let Some((local, at)) = copy {
                of_args.entry(local).or_insert(param);
                copy = caller.cfg.source_of(local, at);
            }
        }
        Self {
            caller,
            ints,
            wanted,
            boolean: e.cnst(e.n.bool_, &[]),
            of_args,
        }
    }

    /// Whether a sum, a difference or a product counts as the exact number.
    fn counts_sums(&self) -> bool {
        let is_exact = self.wanted != Wanted::Proved;
        self.caller
            .has_left_out
            .set(self.caller.has_left_out.get() || !is_exact);
        is_exact
    }

    /// The number that a global constant is.
    fn constant(&self, global: LoweredGlobalId) -> Option<i128> {
        let mut packages = self.caller.ws.packages();
        let global = packages.find_map(|pkg| pkg.global_decls.get(&global))?;
        match global.initializer.as_ref().filter(|_| !global.mutable)? {
            LoweredGlobalInit::Operand(LoweredOperand::Int(n)) => Some(*n),
            _ => None,
        }
    }

    /// The type of a local, or of what it is a loan of.
    fn type_of(&self, local: LoweredLocalId) -> Option<&LoweredType> {
        let table = self.caller.ws.type_table();
        let local = self.caller.cfg.routine.locals.get(local)?;
        let mut ty = table.get(local.type_id?)?;
        while let LoweredType::Borrowed { inner, .. } = ty {
            ty = table.get(*inner)?;
        }
        Some(ty)
    }

    fn is_record(&self, local: LoweredLocalId) -> bool {
        matches!(self.type_of(local), Some(LoweredType::Record { .. }))
    }

    /// Whether a local holds a list, whose length proofs can speak of.
    fn is_list(&self, local: LoweredLocalId) -> bool {
        matches!(
            self.type_of(local),
            Some(
                LoweredType::Vector { .. }
                    | LoweredType::Sequence { .. }
                    | LoweredType::Array { .. }
            )
        )
    }

    /// The type of a local that is passed on, which can also be a record.
    fn of_any(&self, local: LoweredLocalId) -> Option<ExprId> {
        let record = self.caller.records.get(&local).map(|record| record.ty);
        self.of(local).or(record)
    }

    fn of(&self, local: LoweredLocalId) -> Option<ExprId> {
        if let Some(&ty) = self.of_args.get(&local) {
            return Some(ty);
        }
        let ty = self.caller.cfg.routine.locals.get(local)?.type_id?;
        match self.caller.ws.type_table().get(ty)? {
            LoweredType::Builtin(LoweredBuiltinType::Int(width)) => {
                let mut ints = self.ints.iter();
                ints.find(|(int, _)| int == width).map(|&(_, ty)| ty)
            }
            LoweredType::Builtin(LoweredBuiltinType::Bool) => Some(self.boolean),
            _ => None,
        }
    }
}

/// The arguments of a call as terms.
fn args_of(
    args: &[LoweredLocalId],
    at: Place,
    site: &CallSite,
    types: &LocalTypes,
) -> Option<(Vec<Term>, Vec<LoweredLocalId>)> {
    let mut builder = TermBuilder::new(types, site, false);
    let args = args.iter();
    let args = args.map(|&arg| builder.term_for_local(arg, at, 0));
    Some((args.collect::<Option<_>>()?, builder.free_locals))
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

fn is_arith(op: LoweredBinaryOp) -> bool {
    matches!(
        op,
        LoweredBinaryOp::Add | LoweredBinaryOp::Sub | LoweredBinaryOp::Mul
    )
}

fn map_un_op(op: LoweredUnaryOp) -> UnOp {
    match op {
        LoweredUnaryOp::Neg => UnOp::Neg,
        LoweredUnaryOp::Not => UnOp::Not,
    }
}

/// What is to be shown about the `req` of a callee at a call.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Wanted {
    /// It holds, without an axiom.
    Proved,
    /// It holds if no sum, difference or product before the call wraps.
    WithSums,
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
            let mut builder = TermBuilder::new(types, site, true);
            let end = Place {
                block: above,
                instr: None,
            };
            if let Some(term) = builder.term_for_local(*condition, end, 0) {
                free.extend(builder.free_locals);
                guards.push((term, *then_block == block));
            }
        }
        block = above;
    }
    guards
}

/// What is known of the free locals that hold a length or the result of a sum,
/// a difference or a product.
fn facts_of(
    site: &CallSite,
    types: &LocalTypes,
    free: &mut BTreeSet<LoweredLocalId>,
) -> Vec<(Term, bool)> {
    const MOST: usize = 16;
    let cfg = &types.caller.cfg;
    let mut facts = Vec::new();
    let mut fields = BTreeMap::new();
    let mut open: Vec<LoweredLocalId> = free.iter().copied().collect();
    while let Some(local) = open.pop().filter(|_| facts.len() < MOST) {
        let made = cfg.value_of(local, site.place());
        let Some(made) = made.or_else(|| cfg.field_read(local)) else {
            continue;
        };
        let mut builder = TermBuilder::new(types, site, true);
        let value = name(&[&local_name(local)]);
        let fact = match cfg.instr_at(made) {
            Some(LoweredInstrKind::LengthOf { .. }) => Some(binary(BinOp::Le, number(0), value)),
            Some(LoweredInstrKind::FieldAccess { base, field }) => {
                let base = cfg.origin_of(*base, made);
                let is_same = types.is_record(base.0) && cfg.is_unchanged(base.0, base.1, site);
                let seen = is_same.then(|| fields.insert((base.0, field), local));
                let seen = seen.flatten().map(|other| name(&[&local_name(other)]));
                seen.map(|other| binary(BinOp::Eq, value, other))
            }
            Some(LoweredInstrKind::BinaryOp { op, left, right }) => {
                let op = map_bin_op(*op).filter(|_| is_arith(*op) && types.counts_sums());
                let left = builder.term_for_local(*left, made, 0);
                let right = builder.term_for_local(*right, made, 0);
                let parts = op.zip(left.zip(right));
                parts.map(|(op, (left, right))| binary(BinOp::Eq, value, binary(op, left, right)))
            }
            _ => None,
        };
        let Some(fact) = fact.filter(|_| types.of(local).is_some()) else {
            continue;
        };
        let named = builder.free_locals.iter();
        open.extend(named.filter(|&local| !free.contains(local)));
        free.extend(builder.free_locals);
        facts.push((fact, true));
    }
    facts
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
    let types = LocalTypes::new(e, caller, site, &params, wanted);
    let (arg_terms, named) = args_of(&site.args, site.place(), site, &types)
        .ok_or_else(|| "an argument without a type".to_string())?;
    free.extend(named);
    let mut guards = guards_of(site, &types, &mut free);
    guards.extend(facts_of(site, &types, &mut free));
    let promises = promises_of(site, &types, &mut free);

    // The terms name only locals and what the prelude has.
    let mut sc = Scope::new(&[]);
    let mut binders: Vec<ExprId> = Vec::new();
    let mut known: BTreeMap<LoweredLocalId, (ExprId, ExprId)> = BTreeMap::new();
    for &local in &free {
        let Some(ty) = types.of_any(local) else {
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
        match promised(e, &mut sc, promise, &known) {
            Some(promise) => hyps.push(promise),
            None => caller.has_left_out.set(true),
        }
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
            Wanted::Proved | Wanted::WithSums | Wanted::Kept => req,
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
    /// Whether the call is known to have kept the `req`.
    is_kept: bool,
}

/// The calls that gave the free locals their values, and those before them.
fn promises_of(
    site: &CallSite,
    types: &LocalTypes,
    free: &mut BTreeSet<LoweredLocalId>,
) -> Vec<Promise> {
    const MOST: usize = 16;
    let Caller {
        cfg,
        specs,
        proved,
        shown,
        has_left_out,
        ..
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
        let Some(&spec) = spec else {
            continue;
        };
        if types.wanted < Wanted::Kept && !proved.contains(&spec) {
            has_left_out.set(true);
            continue;
        }
        let shown = call.instr.and_then(|instr| shown.get(&instr));
        let is_kept = types.wanted >= Wanted::Kept || shown.is_some_and(|by| *by <= types.wanted);
        if let Some((args, named)) = args_of(args, call, site, types) {
            open.extend(named.iter().filter(|&local| !free.contains(local)));
            free.extend(named);
            promises.push(Promise {
                spec,
                args,
                result,
                is_kept,
            });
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
            promise.is_kept.then_some(())?;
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
