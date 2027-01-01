//! First-class proof contracts (`fun[req = P, ens = Q]`, `loop[dec = m, inv = P]`,
//! and `typ[inv = P]`): every contract synthesizes a kernel-checked theorem
//! (`f::spec`, `f::loop_<variable>::inv`, `T::inv`) and registers proved routine specs
//! in `Globals::specs` for modular call-site verification without unfolding.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use fol_kernel::{BinderInfo, Declaration, ExprId, ExprKind, Hints, NameId};
use fol_lower::LoweredWorkspace;

use super::collect::{FunContract, ProofInput, TypeInvariant};
use super::obligations::{explain, Unproved, INDUCTION, MEASURED};
use super::run::{locate, ProofOutcome, Verdict};
use super::states::{name_states, new_name, old_name, Clause};
use crate::cache::VerdictCache;
use crate::engine::{kernel_limits, Engine, GlobalKind, DEFAULT_FUEL};
use crate::error::{LawFault, LawUnproven, ProofError, ProofErrorKind};
use crate::names::is_loop_segment;
use crate::pre::{Span, Term};
use crate::reflect::{ReflectedFn, Reflector};
use crate::scope::{LocalKind, Scope};
use crate::session::{DeclRecord, Session};
use crate::tactic::Goal;

/// How contracts and invariants are proved.
const TRIED: [&str; 1] = ["unf + aut"];

/// Declares `T::inv(self: T): prp` for every `typ[inv = P]`.
pub(crate) fn declare_type_invariants(
    session: &mut Session,
    reflector: Option<&mut Reflector<'_>>,
    input: &ProofInput,
    out: &mut ProofOutcome,
) {
    let Some(r) = reflector else {
        return;
    };
    for ti in &input.type_invariants {
        if let Err(e) = r.reflect_type(session, &ti.ty) {
            let mut err = e.to_proof_error();
            err.decl = ti.ty.clone();
            err.span = ti.span;
            out.diagnostics.push(locate(input, &ti.file, err));
            continue;
        }
        if let Err(msg) = declare_one_type_inv(session, ti) {
            out.diagnostics.push(locate(
                input,
                &ti.file,
                ProofError {
                    decl: format!("{}::inv", ti.ty),
                    span: ti.span,
                    kind: ProofErrorKind::Elaboration { message: msg },
                },
            ));
        }
    }
}

fn declare_one_type_inv(session: &mut Session, ti: &TypeInvariant) -> Result<(), String> {
    let e = &mut session.engine;
    let ty_segs: Vec<String> = ti.ty.split("::").map(str::to_string).collect();
    let ty_name = e.k.store.name(&crate::names::kernel_path(&ty_segs));
    let inv_name = e.k.store.name_append(ty_name, "inv");
    if e.k.env.contains(inv_name) {
        return Ok(());
    }
    let ty_expr = e.k.store.mk_const(ty_name, &[]);
    let self_var = e.mk_local("self", ty_expr, BinderInfo::Default);
    let mut sc = Scope::new(&ti.namespace);
    sc.push(self_var, "self", ty_expr, LocalKind::Param);
    let prop = e.prop();
    let body = elab_conjunction(e, &mut sc, &ti.invariants, prop)?;
    let def_ty = e.k.store.mk_pi_fvars(&[self_var], prop);
    let def_val = e.k.store.mk_lambda_fvars(&[self_var], body);
    let height = crate::raw::definition_height(&e.k.store, def_val, &|n| {
        e.heights.get(&n).copied().unwrap_or(0)
    });
    let decl = Declaration::Definition {
        name: inv_name,
        level_params: Vec::new(),
        ty: def_ty,
        value: def_val,
        hints: Hints::Regular(height),
    };
    e.add_decl(decl, kernel_limits(DEFAULT_FUEL))
        .map_err(|k| format!("type invariant rejected by kernel: {k}"))?;
    e.globals.type_invariants.insert(ty_name, inv_name);
    Ok(())
}

struct MappedLoopInv {
    package: String,
    file: String,
    namespace: Vec<String>,
    span: Span,
    terms: Vec<Term>,
}

/// Contracts and standalone loop invariants waiting for user-written
/// `thm (f)spec` or `thm (f::loop_<variable>)inv` declarations to be checked first.
#[derive(Default)]
pub(super) struct PendingContracts {
    loop_invs: BTreeMap<String, BTreeMap<usize, MappedLoopInv>>,
    contracts: Vec<(usize, Vec<String>)>,
    standalone_loops: Vec<(String, usize, Vec<String>)>,
}

fn user_proof_paths(input: &ProofInput) -> BTreeSet<String> {
    input
        .decls
        .iter()
        .filter(|d| {
            matches!(
                d.module.decls.first().map(|x| &x.kind),
                Some(crate::pre::DeclKind::Thm(_))
            )
        })
        .map(|d| d.path.clone())
        .collect()
}

/// The invariants of a routine's loops that the source proves itself.
fn user_loop_proofs(routine: &str, user_thms: &BTreeSet<String>) -> Vec<String> {
    let is_wanted = |path: &&String| {
        let stem = path.strip_suffix("::inv");
        let parts = stem.and_then(|stem| stem.rsplit_once("::"));
        parts.is_some_and(|(owner, name)| owner == routine && is_loop_segment(name))
    };
    user_thms.iter().filter(is_wanted).cloned().collect()
}

fn awaited_proofs_for_contract(
    routine: &str,
    loop_invs: &BTreeMap<String, BTreeMap<usize, MappedLoopInv>>,
    user_thms: &BTreeSet<String>,
) -> Vec<String> {
    let mut awaited = Vec::new();
    let spec_path = format!("{routine}::spec");
    if user_thms.contains(&spec_path) {
        awaited.push(spec_path);
    }
    if loop_invs.contains_key(routine) {
        awaited.extend(user_loop_proofs(routine, user_thms));
    }
    awaited
}

fn kernel_name_of_fol_path(e: &mut Engine, path: &str) -> NameId {
    let segs: Vec<String> = path.split("::").map(str::to_string).collect();
    e.k.store.name(&crate::names::kernel_path(&segs))
}

fn all_present(session: &mut Session, paths: &[String]) -> bool {
    paths.iter().all(|p| {
        let kn = kernel_name_of_fol_path(&mut session.engine, p);
        session.engine.find(kn).is_some()
    })
}

/// Checks every `fun[req = ..., ens = ...]` contract and standalone `loop[inv = ...]`.
/// Contracts with an explicit user `thm (f)spec` or `thm (f::loop_<variable>)inv` are deferred
/// until those theorems are checked, then finalized by [`flush_contracts`].
pub(super) fn check_contracts(
    session: &mut Session,
    reflector: Option<&mut Reflector<'_>>,
    ws: Option<&LoweredWorkspace>,
    input: &ProofInput,
    cache: Option<&mut VerdictCache>,
    out: &mut ProofOutcome,
) -> PendingContracts {
    let mut pending = PendingContracts::default();
    let (Some(r), Some(ws)) = (reflector, ws) else {
        return pending;
    };
    let loop_invs_by_routine = map_loop_invariants(input, ws);
    let user_thms = user_proof_paths(input);
    let mut contracted_routines = BTreeSet::new();
    let mut immediate: Vec<usize> = Vec::new();
    for (idx, c) in input.contracts.iter().enumerate() {
        contracted_routines.insert(c.routine.clone());
        if c.is_taken {
            if let Err(error) = take_contract(session, r, c) {
                out.diagnostics.push(locate(input, &c.file, error));
            }
            continue;
        }
        let awaited = awaited_proofs_for_contract(&c.routine, &loop_invs_by_routine, &user_thms);
        if !awaited.is_empty() && !all_present(session, &awaited) {
            pending.contracts.push((idx, awaited));
            continue;
        }
        // If any earlier contract is deferred (waiting for a user `thm (f)spec`),
        // defer later contracts too so callers see `f::spec` in `globals.specs`.
        if !pending.contracts.is_empty() {
            pending.contracts.push((idx, Vec::new()));
            continue;
        }
        immediate.push(idx);
    }
    check_contract_batch(
        session,
        r,
        input,
        &immediate,
        &loop_invs_by_routine,
        cache,
        out,
    );
    for (routine, by_ord) in &loop_invs_by_routine {
        if contracted_routines.contains(routine) {
            continue;
        }
        let awaited = user_loop_proofs(routine, &user_thms);
        for &ord in by_ord.keys() {
            if !all_present(session, &awaited) {
                pending
                    .standalone_loops
                    .push((routine.clone(), ord, awaited.clone()));
                continue;
            }
            check_standalone_loop_inv(session, r, input, routine, ord, &by_ord[&ord], out);
        }
    }
    pending.loop_invs = loop_invs_by_routine;
    pending
}

/// Finalizes deferred contracts whose user-written `thm (f)spec` / `thm (f::loop_<variable>)inv`
/// proofs are now in the kernel environment (or all remaining ones when `force` is true).
pub(super) fn flush_contracts(
    pending: &mut PendingContracts,
    session: &mut Session,
    reflector: Option<&mut Reflector<'_>>,
    input: &ProofInput,
    mut cache: Option<&mut VerdictCache>,
    out: &mut ProofOutcome,
    force: bool,
) {
    let Some(r) = reflector else {
        return;
    };
    let mut remaining_contracts = Vec::new();
    let mut blocked = false;
    for (idx, awaited) in std::mem::take(&mut pending.contracts) {
        if !force && (blocked || !all_present(session, &awaited)) {
            if !awaited.is_empty() {
                blocked = true;
            }
            remaining_contracts.push((idx, awaited));
            continue;
        }
        let c = &input.contracts[idx];
        check_one_contract(
            session,
            r,
            input,
            c,
            &pending.loop_invs,
            cache.as_deref_mut(),
            out,
        );
    }
    pending.contracts = remaining_contracts;

    let mut remaining_loops = Vec::new();
    for (routine, ord, awaited) in std::mem::take(&mut pending.standalone_loops) {
        if !force && !all_present(session, &awaited) {
            remaining_loops.push((routine, ord, awaited));
            continue;
        }
        if let Some(inv_terms) = pending.loop_invs.get(&routine).and_then(|m| m.get(&ord)) {
            check_standalone_loop_inv(session, r, input, &routine, ord, inv_terms, out);
        }
    }
    pending.standalone_loops = remaining_loops;
}

fn check_standalone_loop_inv(
    session: &mut Session,
    r: &mut Reflector<'_>,
    input: &ProofInput,
    routine: &str,
    ord: usize,
    mapped: &MappedLoopInv,
    out: &mut ProofOutcome,
) {
    if let Err(e) = r.reflect(session, routine) {
        let mut err = e.to_proof_error();
        err.decl = routine.to_string();
        err.span = mapped.span;
        out.diagnostics.push(locate(input, &mapped.file, err));
        return;
    }
    let Some(rfn) = r.reflected(routine).cloned() else {
        return;
    };
    let true_post = {
        let e = &mut session.engine;
        let r_ty = kernel_return_ty(e, &rfn);
        let x = e.mk_local("_", r_ty, BinderInfo::Default);
        let t = e.cnst(e.n.true_, &[]);
        e.k.store.mk_lambda_fvars(&[x], t)
    };
    let Some(measure) = r
        .opts
        .measures
        .get(routine)
        .and_then(|m| m.get(&ord))
        .cloned()
    else {
        out.diagnostics.push(locate(
            input,
            &mapped.file,
            ProofError {
                decl: format!("{routine}::loop::inv"),
                span: mapped.span,
                kind: ProofErrorKind::NotReflectable {
                    construct: "loop".to_string(),
                    message: "a `loop[inv = ...]` requires a `[dec = m]` termination measure"
                        .to_string(),
                },
            },
        ));
        return;
    };
    let Some(lp) = rfn.loops.iter().find(|l| l.ordinal == ord).cloned() else {
        return;
    };
    let inv_path = format!("{}::inv", lp.fol_name);
    match prove_loop_invariant(
        session,
        &rfn,
        &lp,
        &measure,
        &mapped.terms,
        &[],
        true_post,
        &mapped.namespace,
        mapped.span,
    ) {
        Ok(_) => {
            if !out.verdicts.iter().any(|v| v.path == inv_path) {
                out.verdicts.push(Verdict {
                    path: inv_path,
                    package: mapped.package.clone(),
                    theorem: true,
                    accepted: true,
                    cached: false,
                    assumed: false,
                    axioms: Vec::new(),
                });
            }
        }
        Err(err) => {
            out.diagnostics.push(locate(input, &mapped.file, err));
        }
    }
}

fn map_loop_invariants(
    input: &ProofInput,
    ws: &LoweredWorkspace,
) -> BTreeMap<String, BTreeMap<usize, MappedLoopInv>> {
    let r = Reflector::new(ws, crate::reflect::ReflectOptions::default());
    let mut out: BTreeMap<String, BTreeMap<usize, MappedLoopInv>> = BTreeMap::new();
    for li in &input.loop_invariants {
        let Some((_, routine)) = r.find(&li.routine) else {
            continue;
        };
        let Some(&(_, header)) = routine
            .loop_headers
            .iter()
            .find(|(id, _)| *id == li.loop_syntax)
        else {
            continue;
        };
        let cfg = crate::reflect::cfg::analyse(routine);
        if let Some(lp) = cfg.loop_at(header) {
            out.entry(li.routine.clone())
                .or_default()
                .entry(lp.ordinal)
                .or_insert_with(|| MappedLoopInv {
                    package: li.package.clone(),
                    file: li.file.clone(),
                    namespace: li.namespace.clone(),
                    span: li.span,
                    terms: Vec::new(),
                })
                .terms
                .push(li.term.clone());
        }
    }
    out
}

pub(crate) fn kernel_return_ty(e: &mut Engine, rfn: &ReflectedFn) -> ExprId {
    let unt = e.k.store.name("unt");
    let Some(mut ty) = e.find(rfn.kernel).map(|i| i.ty) else {
        return e.cnst(unt, &[]);
    };
    while let ExprKind::Pi(_, _, _, b) = e.k.store.kind(ty) {
        ty = b;
    }
    if let Some((r, _)) = e.peel_out(ty) {
        return r;
    }
    e.cnst(unt, &[])
}

/// States the contract of a routine without a proof, for its calls alone.
fn take_contract(
    session: &mut Session,
    r: &mut Reflector<'_>,
    c: &FunContract,
) -> Result<(), ProofError> {
    let refused = |kind| ProofError {
        decl: format!("{}::spec", c.routine),
        span: c.span,
        kind,
    };
    if let Err(error) = r.reflect(session, &c.routine) {
        return Err(refused(error.to_proof_error().kind));
    }
    let Some(rfn) = r.reflected(&c.routine).cloned() else {
        return Ok(());
    };
    let e = &mut session.engine;
    let (_, _, _, _, ty) = build_contract_statement(e, &rfn, c)
        .map_err(|message| refused(ProofErrorKind::Elaboration { message }))?;
    let axiom = Declaration::Axiom {
        name: e.k.store.name_append(rfn.kernel, "spec"),
        level_params: Vec::new(),
        ty,
    };
    let added = e.add_decl(axiom, kernel_limits(DEFAULT_FUEL));
    debug_assert!(added.is_ok(), "{}", c.routine);
    Ok(())
}

/// Lets other proofs use the proved contract of a routine.
fn accept_contract(
    session: &mut Session,
    r: &mut Reflector<'_>,
    c: &FunContract,
    rfn: &ReflectedFn,
    spec_kname: NameId,
    spec_path: &str,
) {
    session.engine.globals.specs.insert(rfn.kernel, spec_kname);
    let spec_fp = crate::cache::fingerprint_contract_spec(
        &mut session.engine,
        &c.routine,
        rfn.kernel,
        &c.requires,
        &c.ensures,
    );
    session
        .engine
        .globals
        .spec_fingerprints
        .insert(c.routine.clone(), spec_fp);
    session
        .engine
        .globals
        .spec_fingerprints
        .insert(spec_path.to_string(), spec_fp);
    session
        .engine
        .globals
        .fingerprints
        .insert(spec_path.to_string(), spec_fp);
    r.clear_fingerprint_cache();
    let record = DeclRecord {
        fol_name: spec_path.to_string(),
        kernel: spec_kname,
        file: c.file.clone(),
        span: c.span,
        trace: Vec::new(),
        tactic_count: 0,
        fingerprint: spec_fp,
        accepted: true,
        cached: false,
    };
    let records = &mut session.records;
    records.entry(spec_path.to_string()).or_insert(record);
}

fn replay_cached_contract(
    session: &mut Session,
    spec_kname: NameId,
    spec_ty: ExprId,
    text: &str,
) -> Result<(), String> {
    replay_cached_contract_with(session, spec_kname, spec_ty, |store| {
        let mut reader = fol_kernel::ExportReader::new(text);
        let mut decls = Vec::new();
        while let Some(item) = reader.next_declaration(store) {
            let (_, decl) = item.map_err(|e| e.to_string())?;
            decls.push(decl);
        }
        Ok(decls)
    })
}

fn replay_cached_contract_binary(
    session: &mut Session,
    spec_kname: NameId,
    spec_ty: ExprId,
    bytes: &[u8],
) -> Result<(), String> {
    replay_cached_contract_with(session, spec_kname, spec_ty, |store| {
        fol_kernel::read_binary_export(store, bytes)
            .ok_or_else(|| "invalid binary contract export".to_string())
    })
}

fn replay_cached_contract_with(
    session: &mut Session,
    spec_kname: NameId,
    spec_ty: ExprId,
    decode: impl FnOnce(&mut fol_kernel::Store) -> Result<Vec<Declaration>, String>,
) -> Result<(), String> {
    let mark = session.engine.statement_checkpoint();
    let limits = kernel_limits(DEFAULT_FUEL);
    let decls = match decode(&mut session.engine.k.store) {
        Ok(d) => d,
        Err(e) => {
            session.engine.discard_statement(mark);
            return Err(e);
        }
    };
    let [decl] = decls.as_slice() else {
        session.engine.discard_statement(mark);
        return Err("cached contract export is not a single theorem".to_string());
    };
    let Declaration::Theorem { name, ty, .. } = decl else {
        session.engine.discard_statement(mark);
        return Err("cached contract export is not a theorem".to_string());
    };
    let same = *name == spec_kname
        && (*ty == spec_ty
            || session
                .engine
                .with_tc(|tc| tc.is_def_eq(*ty, spec_ty))
                .unwrap_or(false));
    if !same {
        session.engine.discard_statement(mark);
        return Err("cached contract type mismatch".to_string());
    }
    if let Err(err) = session.engine.add_decl(decl.clone(), limits) {
        session.engine.discard_statement(mark);
        return Err(err.to_string());
    }
    Ok(())
}

fn check_contract_batch(
    session: &mut Session,
    r: &mut Reflector<'_>,
    input: &ProofInput,
    indices: &[usize],
    loop_invs: &BTreeMap<String, BTreeMap<usize, MappedLoopInv>>,
    mut cache: Option<&mut VerdictCache>,
    out: &mut ProofOutcome,
) {
    let jobs = super::run::proof_jobs();
    if indices.len() <= 1 || jobs <= 1 {
        for &idx in indices {
            check_one_contract(
                session,
                r,
                input,
                &input.contracts[idx],
                loop_invs,
                cache.as_deref_mut(),
                out,
            );
        }
        return;
    }

    // Reflect routines up front so `r.callees` is populated before wave partitioning.
    for &idx in indices {
        let c = &input.contracts[idx];
        if r.reflect(session, &c.routine).is_ok() && !out.reflected.contains(&c.routine) {
            out.reflected.push(c.routine.clone());
        }
    }

    // Partition contracts into dependency-safe waves: any routine with loop
    // invariants or that transitively calls a routine in the current wave starts a new wave.
    let mut waves: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut wave_routines: BTreeSet<String> = BTreeSet::new();
    for &idx in indices {
        let c = &input.contracts[idx];
        if loop_invs.contains_key(&c.routine) {
            if !current.is_empty() {
                waves.push(std::mem::take(&mut current));
                wave_routines.clear();
            }
            waves.push(vec![idx]);
            continue;
        }
        let mut stack: Vec<String> = r.callees(&c.routine).to_vec();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut calls_wave = false;
        while let Some(cal) = stack.pop() {
            if !visited.insert(cal.clone()) {
                continue;
            }
            if wave_routines.contains(&cal) {
                calls_wave = true;
                break;
            }
            stack.extend(r.callees(&cal).iter().cloned());
        }
        if calls_wave && !current.is_empty() {
            waves.push(std::mem::take(&mut current));
            wave_routines.clear();
        }
        wave_routines.insert(c.routine.clone());
        current.push(idx);
    }
    if !current.is_empty() {
        waves.push(current);
    }

    for wave in waves {
        if wave.len() <= 1 {
            for idx in wave {
                check_one_contract(
                    session,
                    r,
                    input,
                    &input.contracts[idx],
                    loop_invs,
                    cache.as_deref_mut(),
                    out,
                );
            }
            continue;
        }

        // Preflight reflection + cache check sequentially; only uncached contracts
        // without existing specs enter the parallel prover pool.
        struct ContractJob {
            slot: usize,
            contract_idx: usize,
            rfn: ReflectedFn,
            spec_kname: NameId,
            spec_ty: ExprId,
            spec_path: String,
            contract_cache_fp: u64,
        }
        enum ContractSlot {
            Done,
            Pending,
        }
        let mut slots: Vec<ContractSlot> = Vec::with_capacity(wave.len());
        let mut pending_jobs: Vec<ContractJob> = Vec::new();

        for (slot, &idx) in wave.iter().enumerate() {
            let c = &input.contracts[idx];
            let spec_path = format!("{}::spec", c.routine);
            if r.reflect(session, &c.routine).is_err() {
                check_one_contract(session, r, input, c, loop_invs, cache.as_deref_mut(), out);
                slots.push(ContractSlot::Done);
                continue;
            }
            if !out.reflected.contains(&c.routine) {
                out.reflected.push(c.routine.clone());
            }
            let Some(rfn) = r.reflected(&c.routine).cloned() else {
                check_one_contract(session, r, input, c, loop_invs, cache.as_deref_mut(), out);
                slots.push(ContractSlot::Done);
                continue;
            };
            let spec_kname = session.engine.k.store.name_append(rfn.kernel, "spec");
            if session.engine.find(spec_kname).is_some() {
                check_one_contract(session, r, input, c, loop_invs, cache.as_deref_mut(), out);
                slots.push(ContractSlot::Done);
                continue;
            }
            let Ok((_, _, _, _, spec_ty)) = build_contract_statement(&mut session.engine, &rfn, c)
            else {
                check_one_contract(session, r, input, c, loop_invs, cache.as_deref_mut(), out);
                slots.push(ContractSlot::Done);
                continue;
            };
            let spec_fp = crate::cache::fingerprint_contract_spec(
                &mut session.engine,
                &c.routine,
                rfn.kernel,
                &c.requires,
                &c.ensures,
            );
            let body_fp = r.fingerprint(session, &c.routine).unwrap_or(0);
            let contract_cache_fp = crate::cache::fnv1a(&spec_fp.to_le_bytes(), body_fp);
            if let Some(text) = cache
                .as_deref()
                .and_then(|vc| vc.lookup(&spec_path, contract_cache_fp))
            {
                if replay_cached_contract(session, spec_kname, spec_ty, &text).is_ok() {
                    accept_contract(session, r, c, &rfn, spec_kname, &spec_path);
                    out.verdicts.push(Verdict {
                        path: spec_path,
                        package: c.package.clone(),
                        theorem: true,
                        accepted: true,
                        cached: true,
                        assumed: false,
                        axioms: Vec::new(),
                    });
                    slots.push(ContractSlot::Done);
                    continue;
                }
            }
            slots.push(ContractSlot::Pending);
            pending_jobs.push(ContractJob {
                slot,
                contract_idx: idx,
                rfn,
                spec_kname,
                spec_ty,
                spec_path,
                contract_cache_fp,
            });
        }

        if pending_jobs.len() <= 1 {
            for job in pending_jobs {
                check_one_contract(
                    session,
                    r,
                    input,
                    &input.contracts[job.contract_idx],
                    loop_invs,
                    cache.as_deref_mut(),
                    out,
                );
            }
            continue;
        }

        let mut worker_out: Vec<Option<Result<Vec<u8>, LawFault>>> =
            (0..wave.len()).map(|_| None).collect();
        let worker_count = super::run::wave_worker_count(jobs, pending_jobs.len());
        let next_job = AtomicUsize::new(0);
        let results_mutex = Mutex::new(&mut worker_out);
        let base_session = &*session;
        let jobs_ref = &pending_jobs;

        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(worker_count);
            for worker_id in 0..worker_count {
                let next_job = &next_job;
                let results_mutex = &results_mutex;
                let handle = std::thread::Builder::new()
                    .name(format!("fol-contract-wave-{worker_id}"))
                    .stack_size(crate::engine::STACK_SIZE)
                    .spawn_scoped(scope, move || {
                        crate::engine::mark_big_stack();
                        let mut local = base_session.clone_for_worker();
                        loop {
                            let j = next_job.fetch_add(1, Ordering::Relaxed);
                            if j >= jobs_ref.len() {
                                break;
                            }
                            let job = &jobs_ref[j];
                            let c = &input.contracts[job.contract_idx];
                            let mark = local.engine.statement_checkpoint();
                            let outcome =
                                match build_contract_statement(&mut local.engine, &job.rfn, c) {
                                    Ok((param_fvars, req_exprs, _, holds_expr, spec_ty)) => {
                                        let proof = auto_prove_spec(
                                            &mut local.engine,
                                            job.rfn.kernel,
                                            &param_fvars,
                                            &req_exprs,
                                            holds_expr,
                                            &[],
                                            &c.namespace,
                                            c.span,
                                        );
                                        Some(match proof {
                                            Ok(proof) => {
                                                let decl = Declaration::Theorem {
                                                    name: job.spec_kname,
                                                    level_params: Vec::new(),
                                                    ty: spec_ty,
                                                    value: proof,
                                                };
                                                let export = fol_kernel::write_binary_export(
                                                    &local.engine.k.store,
                                                    std::slice::from_ref(&decl),
                                                );
                                                Ok(export)
                                            }
                                            Err(goal) => {
                                                let found =
                                                    explain(&mut local.engine, &goal, c.span);
                                                Err(found.fault(&TRIED))
                                            }
                                        })
                                    }
                                    Err(_) => None,
                                };
                            local.engine.discard_statement(mark);
                            results_mutex.lock().unwrap()[job.slot] = outcome;
                        }
                    })
                    .expect("spawn parallel contract wave worker");
                handles.push(handle);
            }
            for h in handles {
                h.join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
            }
        });

        let mut job_by_slot: BTreeMap<usize, ContractJob> =
            pending_jobs.into_iter().map(|j| (j.slot, j)).collect();
        for (slot, state) in slots.into_iter().enumerate() {
            if !matches!(state, ContractSlot::Pending) {
                continue;
            }
            let Some(job) = job_by_slot.remove(&slot) else {
                continue;
            };
            let c = &input.contracts[job.contract_idx];
            match worker_out[slot].take() {
                Some(Ok(export_bytes))
                    if replay_cached_contract_binary(
                        session,
                        job.spec_kname,
                        job.spec_ty,
                        &export_bytes,
                    )
                    .is_ok() =>
                {
                    accept_contract(session, r, c, &job.rfn, job.spec_kname, &job.spec_path);
                    if let Some(vc) = cache.as_deref_mut() {
                        if let Some(last) = session.engine.emitted.last() {
                            let export_text = fol_kernel::write_export(
                                &session.engine.k.store,
                                std::slice::from_ref(last),
                            );
                            vc.store(&job.spec_path, job.contract_cache_fp, export_text);
                        }
                    }
                    out.verdicts.push(Verdict {
                        path: job.spec_path,
                        package: c.package.clone(),
                        theorem: true,
                        accepted: true,
                        cached: false,
                        assumed: false,
                        axioms: Vec::new(),
                    });
                }
                Some(Err(fault)) => {
                    out.diagnostics.push(locate(
                        input,
                        &c.file,
                        ProofError {
                            decl: job.spec_path.clone(),
                            span: c.span,
                            kind: ProofErrorKind::LawUnproven(Box::new(LawUnproven {
                                standard: "contract".to_string(),
                                law: "spec".to_string(),
                                ty: c.routine.clone(),
                                generics: Vec::new(),
                                fault,
                            })),
                        },
                    ));
                    out.verdicts.push(Verdict {
                        path: job.spec_path,
                        package: c.package.clone(),
                        theorem: true,
                        accepted: false,
                        cached: false,
                        assumed: false,
                        axioms: Vec::new(),
                    });
                }
                _ => {
                    check_one_contract(session, r, input, c, loop_invs, cache.as_deref_mut(), out);
                }
            }
        }
    }
}

fn check_one_contract(
    session: &mut Session,
    r: &mut Reflector<'_>,
    input: &ProofInput,
    c: &FunContract,
    loop_invs: &BTreeMap<String, BTreeMap<usize, MappedLoopInv>>,
    cache: Option<&mut VerdictCache>,
    out: &mut ProofOutcome,
) {
    let spec_path = format!("{}::spec", c.routine);
    let mut verdict = Verdict {
        path: spec_path.clone(),
        package: c.package.clone(),
        theorem: true,
        accepted: false,
        cached: false,
        assumed: false,
        axioms: Vec::new(),
    };
    if let Err(e) = r.reflect(session, &c.routine) {
        let mut err = e.to_proof_error();
        err.decl = spec_path.clone();
        err.span = c.span;
        out.diagnostics.push(locate(input, &c.file, err));
        if !out.verdicts.iter().any(|v| v.path == spec_path) {
            out.verdicts.push(verdict);
        }
        return;
    }
    if !out.reflected.contains(&c.routine) {
        out.reflected.push(c.routine.clone());
    }
    let Some(rfn) = r.reflected(&c.routine).cloned() else {
        if !out.verdicts.iter().any(|v| v.path == spec_path) {
            out.verdicts.push(verdict);
        }
        return;
    };
    let (param_fvars, req_exprs, post_lam, holds_expr, spec_ty) =
        match build_contract_statement(&mut session.engine, &rfn, c) {
            Ok(x) => x,
            Err(msg) => {
                out.diagnostics.push(locate(
                    input,
                    &c.file,
                    ProofError {
                        decl: spec_path,
                        span: c.span,
                        kind: ProofErrorKind::Elaboration { message: msg },
                    },
                ));
                out.verdicts.push(verdict);
                return;
            }
        };
    let spec_kname = session.engine.k.store.name_append(rfn.kernel, "spec");

    // Prove any inline `loop[inv = ...]` lemmas inside `f` against `post_lam`.
    let mut loop_lemmas: Vec<NameId> = Vec::new();
    if let Some(by_ord) = loop_invs.get(&c.routine) {
        for (ord, mapped) in by_ord {
            let Some(measure) = r
                .opts
                .measures
                .get(&c.routine)
                .and_then(|m| m.get(ord))
                .cloned()
            else {
                out.diagnostics.push(locate(
                    input,
                    &mapped.file,
                    ProofError {
                        decl: format!("{}::loop::inv", c.routine),
                        span: mapped.span,
                        kind: ProofErrorKind::NotReflectable {
                            construct: "loop".to_string(),
                            message:
                                "a `loop[inv = ...]` requires a `[dec = m]` termination measure"
                                    .to_string(),
                        },
                    },
                ));
                if !out.verdicts.iter().any(|v| v.path == spec_path) {
                    out.verdicts.push(verdict);
                }
                return;
            };
            let Some(lp) = rfn.loops.iter().find(|l| l.ordinal == *ord).cloned() else {
                continue;
            };
            match prove_loop_invariant(
                session,
                &rfn,
                &lp,
                &measure,
                &mapped.terms,
                &param_fvars,
                post_lam,
                &c.namespace,
                mapped.span,
            ) {
                Ok(lemma_name) => loop_lemmas.push(lemma_name),
                Err(err) => {
                    out.diagnostics.push(locate(input, &mapped.file, err));
                    if !out.verdicts.iter().any(|v| v.path == spec_path) {
                        out.verdicts.push(verdict);
                    }
                    return;
                }
            }
        }
    }

    // If the user already proved an explicit `thm f::spec`, verify it agrees.
    if let Some(existing_ty) = session.engine.find(spec_kname).map(|i| i.ty) {
        let ok = session
            .engine
            .with_tc(|tc| tc.is_def_eq(existing_ty, spec_ty))
            .unwrap_or(false);
        if ok {
            accept_contract(session, r, c, &rfn, spec_kname, &spec_path);
            verdict.accepted = true;
        } else {
            let expected = session.engine.show(spec_ty);
            let actual = session.engine.show(existing_ty);
            out.diagnostics.push(locate(
                input,
                &c.file,
                ProofError {
                    decl: spec_path.clone(),
                    span: c.span,
                    kind: ProofErrorKind::LawUnproven(Box::new(LawUnproven {
                        standard: "contract".to_string(),
                        law: "spec".to_string(),
                        ty: c.routine.clone(),
                        generics: Vec::new(),
                        fault: LawFault::Mismatch {
                            written: format!("{}::spec", c.routine),
                            law_statement: expected,
                            proof_statement: actual,
                        },
                    })),
                },
            ));
        }
        if !out.verdicts.iter().any(|v| v.path == spec_path) {
            out.verdicts.push(verdict);
        }
        return;
    }

    let spec_fp = crate::cache::fingerprint_contract_spec(
        &mut session.engine,
        &c.routine,
        rfn.kernel,
        &c.requires,
        &c.ensures,
    );
    let body_fp = r.fingerprint(session, &c.routine).unwrap_or(0);
    let contract_cache_fp = crate::cache::fnv1a(&spec_fp.to_le_bytes(), body_fp);
    if loop_lemmas.is_empty() {
        if let Some(text) = cache
            .as_deref()
            .and_then(|vc| vc.lookup(&spec_path, contract_cache_fp))
        {
            if replay_cached_contract(session, spec_kname, spec_ty, &text).is_ok() {
                accept_contract(session, r, c, &rfn, spec_kname, &spec_path);
                verdict.accepted = true;
                verdict.cached = true;
                out.verdicts.push(verdict);
                return;
            }
        }
    }

    // Auto-prove `f::spec`.
    match auto_prove_spec(
        &mut session.engine,
        rfn.kernel,
        &param_fvars,
        &req_exprs,
        holds_expr,
        &loop_lemmas,
        &c.namespace,
        c.span,
    ) {
        Ok(proof) => {
            let decl = Declaration::Theorem {
                name: spec_kname,
                level_params: Vec::new(),
                ty: spec_ty,
                value: proof,
            };
            let export_decl = decl.clone();
            match session.engine.add_decl(decl, kernel_limits(DEFAULT_FUEL)) {
                Ok(()) => {
                    accept_contract(session, r, c, &rfn, spec_kname, &spec_path);
                    if loop_lemmas.is_empty() {
                        if let Some(vc) = cache {
                            let text = fol_kernel::write_export(
                                &session.engine.k.store,
                                std::slice::from_ref(&export_decl),
                            );
                            vc.store(&spec_path, contract_cache_fp, text);
                        }
                    }
                    verdict.accepted = true;
                }
                Err(k) => {
                    out.diagnostics.push(locate(
                        input,
                        &c.file,
                        ProofError {
                            decl: spec_path,
                            span: c.span,
                            kind: ProofErrorKind::KernelRejected {
                                message: format!("contract proof rejected by kernel: {k}"),
                            },
                        },
                    ));
                }
            }
        }
        Err(goal) => {
            let found = explain(&mut session.engine, &goal, c.span);
            out.diagnostics.push(locate(
                input,
                &c.file,
                ProofError {
                    decl: spec_path.clone(),
                    span: c.span,
                    kind: ProofErrorKind::LawUnproven(Box::new(LawUnproven {
                        standard: "contract".to_string(),
                        law: "spec".to_string(),
                        ty: c.routine.clone(),
                        generics: Vec::new(),
                        fault: found.fault(&TRIED),
                    })),
                },
            ));
        }
    }
    out.verdicts.push(verdict);
}

#[allow(clippy::type_complexity)]
pub(crate) fn build_contract_statement(
    e: &mut Engine,
    rfn: &ReflectedFn,
    c: &FunContract,
) -> Result<(Vec<ExprId>, Vec<ExprId>, ExprId, ExprId, ExprId), String> {
    e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let Some(mut fty) = e.find(rfn.kernel).map(|i| i.ty) else {
        return Err(format!("reflected routine `{}` is missing", c.routine));
    };
    let mut sc = Scope::new(&c.namespace);
    let mut param_fvars = Vec::new();
    let mut param_invs = Vec::new();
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
        let kind = if bi == BinderInfo::Default {
            LocalKind::Param
        } else {
            LocalKind::Generic
        };
        sc.push(x, &name, d, kind);
        param_fvars.push(x);
        if bi == BinderInfo::Default {
            if let Some(inv_fn) = type_inv_for(e, d) {
                let c_inv = e.k.store.mk_const(inv_fn, &[]);
                param_invs.push(e.app(c_inv, &[x]));
            }
        }
        fty = e.k.store.instantiate1(b, x);
    }
    let Some((r_ty, e_ty)) = e.peel_out(fty) else {
        return Err(format!("`{}` does not return an outcome type", c.routine));
    };
    let prop = e.prop();
    let loans = loan_names(rfn);
    let mut req_exprs = param_invs;
    for req in &name_states(&c.requires, &loans, Clause::Requires)? {
        let r_expr = e
            .elab_against(&mut sc, req, prop)
            .map_err(|l| l.fail.text())?;
        req_exprs.push(e.instantiate(r_expr));
    }
    // The outcome holds the result with the last value of each loan behind it.
    let outcome = e.mk_local("res", r_ty, BinderInfo::Default);
    let mut states = Vec::new();
    let (mut rest, mut rest_ty) = (outcome, r_ty);
    let prod = e.k.store.name("Prod");
    let first_param = param_fvars.len() - p_idx;
    for &at in rfn.mut_borrow_params.iter().rev() {
        let (_, parts) = e.k.store.app_args(rest_ty);
        let [before, last] = parts[..] else {
            return Err(format!("`{}` does not return its loans", c.routine));
        };
        let value = e.k.store.mk_proj(prod, 1, rest);
        states.push((new_name(&rfn.params[at].0), last, value));
        let entry = param_fvars[first_param + at];
        states.push((old_name(&rfn.params[at].0), last, entry));
        (rest, rest_ty) = (e.k.store.mk_proj(prod, 0, rest), before);
    }
    states.push(("res".to_string(), rest_ty, rest));
    let mut post_sc = sc.clone();
    let mut stand_ins = Vec::new();
    let mut ens_exprs = Vec::new();
    for (name, ty, value) in states.into_iter().rev() {
        let local = e.mk_local(&name, ty, BinderInfo::Default);
        post_sc.push(local, &name, ty, LocalKind::Param);
        stand_ins.push((local, value));
        if name.ends_with(".old") {
            continue;
        }
        if let Some(inv_fn) = type_inv_for(e, ty) {
            let c_inv = e.k.store.mk_const(inv_fn, &[]);
            ens_exprs.push(e.app(c_inv, &[local]));
        }
    }
    for ens in &name_states(&c.ensures, &loans, Clause::Ensures)? {
        let e_expr = e
            .elab_against(&mut post_sc, ens, prop)
            .map_err(|l| l.fail.text())?;
        ens_exprs.push(e.instantiate(e_expr));
    }
    let mut ens_body = conjoin_exprs(e, &ens_exprs);
    for (local, value) in stand_ins {
        ens_body = e.replace_local_with(ens_body, local, value);
    }
    let post_lam = e.k.store.mk_lambda_fvars(&[outcome], ens_body);
    let f_const = e.k.store.mk_const(rfn.kernel, &[]);
    let f_call = e.app(f_const, &param_fvars);
    let holds_const = {
        let n = e.k.store.name("out.holds");
        e.k.store.mk_const(n, &[])
    };
    let holds_expr = e.app(holds_const, &[r_ty, e_ty, f_call, post_lam]);
    let mut body_ty = holds_expr;
    for &rq in req_exprs.iter().rev() {
        let anon = e.k.store.anonymous();
        body_ty = e.k.store.mk_pi(anon, BinderInfo::Default, rq, body_ty);
    }
    let spec_ty = e.k.store.mk_pi_fvars(&param_fvars, body_ty);
    Ok((param_fvars, req_exprs, post_lam, holds_expr, spec_ty))
}

/// The parameters through which a routine changes a value of its caller.
fn loan_names(rfn: &ReflectedFn) -> BTreeSet<String> {
    let loans = rfn.mut_borrow_params.iter();
    loans.map(|&at| rfn.params[at].0.clone()).collect()
}

fn type_inv_for(e: &Engine, ty: ExprId) -> Option<NameId> {
    let head = e.k.store.app_fn(ty);
    let name = e.k.store.const_name(head)?;
    e.globals.type_invariants.get(&name).copied()
}

fn elab_conjunction(
    e: &mut Engine,
    sc: &mut Scope,
    terms: &[Term],
    prop: ExprId,
) -> Result<ExprId, String> {
    let mut exprs = Vec::with_capacity(terms.len());
    for t in terms {
        let x = e.elab_against(sc, t, prop).map_err(|l| l.fail.text())?;
        exprs.push(e.instantiate(x));
    }
    Ok(conjoin_exprs(e, &exprs))
}

fn conjoin_exprs(e: &mut Engine, exprs: &[ExprId]) -> ExprId {
    if exprs.is_empty() {
        return e.cnst(e.n.true_, &[]);
    }
    let mut acc = *exprs.last().unwrap();
    for &p in exprs[..exprs.len() - 1].iter().rev() {
        let and = e.cnst(e.n.and, &[]);
        acc = e.app(and, &[p, acc]);
    }
    acc
}

/// Proves a loop invariant via strong induction on the loop's `nat` measure:
/// `all (n: Nat) (params..), m <= n -> inv -> out.holds (loop params..) post`,
/// then emits `loop::inv : all (params..), inv -> out.holds (loop params..) post`.
#[allow(clippy::too_many_arguments)]
fn prove_loop_invariant(
    session: &mut Session,
    rfn: &ReflectedFn,
    lp: &crate::reflect::ReflectedLoop,
    measure: &Term,
    inv_terms: &[Term],
    outer_params: &[ExprId],
    post_lam: ExprId,
    namespace: &[String],
    span: Span,
) -> Result<NameId, ProofError> {
    let e = &mut session.engine;
    e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let inv_kname = e.k.store.name_append(lp.kernel, "inv");
    let Some(mut lty) = e.find(lp.kernel).map(|i| i.ty) else {
        return Err(ProofError {
            decl: format!("{}::inv", lp.fol_name),
            span,
            kind: ProofErrorKind::Elaboration {
                message: "reflected loop is missing".to_string(),
            },
        });
    };
    let mut sc = Scope::new(namespace);
    let mut l_fvars = Vec::new();
    let mut l_names = Vec::new();
    let mut idx = 0;
    while let ExprKind::Pi(n, bi, d, b) = e.k.store.kind(lty) {
        let name = lp
            .params
            .get(idx)
            .cloned()
            .unwrap_or_else(|| e.k.store.render_name(n));
        idx += 1;
        let x = e.mk_local(&name, d, bi);
        let kind = if bi == BinderInfo::Default {
            LocalKind::Param
        } else {
            LocalKind::Generic
        };
        sc.push(x, &name, d, kind);
        l_fvars.push(x);
        l_names.push(name);
        lty = e.k.store.instantiate1(b, x);
    }
    // A loan may have changed before the loop, so its first value stays apart.
    let loans = loan_names(rfn);
    let mut post_lam = post_lam;
    let mut outer = outer_params.to_vec();
    for op in &mut outer {
        let entry = *op;
        let oname = e.local_name(entry);
        if loans.contains(&oname) {
            if let Some(ty) = e.local_type(entry) {
                *op = e.mk_local(&old_name(&oname), ty, BinderInfo::Default);
                sc.push(*op, &old_name(&oname), ty, LocalKind::Param);
                post_lam = e.replace_local_with(post_lam, entry, *op);
            }
            continue;
        }
        if let Some(pos) = l_names.iter().position(|n| n == &oname) {
            post_lam = e.replace_local_with(post_lam, entry, l_fvars[pos]);
        }
    }
    let inv_terms =
        &name_states(inv_terms, &loans, Clause::Invariant).map_err(|message| ProofError {
            decl: format!("{}::inv", lp.fol_name),
            span,
            kind: ProofErrorKind::Elaboration { message },
        })?;
    let Some((r_ty, e_ty)) = e.peel_out(lty) else {
        return Err(ProofError {
            decl: format!("{}::inv", lp.fol_name),
            span,
            kind: ProofErrorKind::Elaboration {
                message: "reflected loop does not return an outcome".to_string(),
            },
        });
    };
    let nat = e.nat_ty();
    let prop = e.prop();
    let m_expr = e
        .elab_against(&mut sc, measure, nat)
        .map_err(|l| ProofError {
            decl: format!("{}::inv", lp.fol_name),
            span,
            kind: ProofErrorKind::Elaboration {
                message: l.fail.text(),
            },
        })?;
    let m_expr = e.instantiate(m_expr);
    let inv_expr = elab_conjunction(e, &mut sc, inv_terms, prop).map_err(|message| ProofError {
        decl: format!("{}::inv", lp.fol_name),
        span,
        kind: ProofErrorKind::Elaboration { message },
    })?;

    let l_const = e.k.store.mk_const(lp.kernel, &[]);
    let l_call = e.app(l_const, &l_fvars);
    let holds_c = {
        let n = e.k.store.name("out.holds");
        e.k.store.mk_const(n, &[])
    };
    let holds = e.app(holds_c, &[r_ty, e_ty, l_call, post_lam]);
    // What the clauses say about the parameters of the routine holds for all.
    let is_used = |e: &mut Engine, local: ExprId| {
        let mut is_local = |_: &_, x: ExprId| x == local;
        e.k.store.find_expr(holds, &mut is_local) || e.k.store.find_expr(inv_expr, &mut is_local)
    };
    let mut fixed = outer;
    fixed.retain(|&param| is_used(e, param));
    let l_binders = [fixed.as_slice(), &l_fvars].concat();
    let anon = e.k.store.anonymous();

    // If the user already proved `thm (f::loop_<variable>)inv`, verify its statement matches.
    let expected_inv_ty = {
        let inv_holds = e.k.store.mk_pi(anon, BinderInfo::Default, inv_expr, holds);
        e.k.store.mk_pi_fvars(&l_binders, inv_holds)
    };
    if let Some(existing_ty) = e.find(inv_kname).map(|i| i.ty) {
        let ok = e
            .with_tc(|tc| tc.is_def_eq(existing_ty, expected_inv_ty))
            .unwrap_or(false);
        if ok {
            return Ok(inv_kname);
        }
        let expected = e.show(expected_inv_ty);
        let actual = e.show(existing_ty);
        return Err(ProofError {
            decl: format!("{}::inv", lp.fol_name),
            span,
            kind: ProofErrorKind::LawUnproven(Box::new(LawUnproven {
                standard: "loop".to_string(),
                law: "inv".to_string(),
                ty: lp.fol_name.clone(),
                generics: Vec::new(),
                fault: LawFault::Mismatch {
                    written: format!("{}::inv", lp.fol_name),
                    law_statement: expected,
                    proof_statement: actual,
                },
            })),
        });
    }

    // Inner inductive statement: `P(n) := all l_fvars, Nat.le m n -> inv -> holds`
    let n_var = e.mk_local("n", nat, BinderInfo::Default);
    let le_c = {
        let n = e.k.store.name("Nat.le");
        e.k.store.mk_const(n, &[])
    };
    let m_le_n = e.app(le_c, &[m_expr, n_var]);
    let inv_holds = e.k.store.mk_pi(anon, BinderInfo::Default, inv_expr, holds);
    let inner_body =
        e.k.store
            .mk_pi(anon, BinderInfo::Default, m_le_n, inv_holds);
    let p_of_n = e.k.store.mk_pi_fvars(&l_fvars, inner_body);
    let motive = e.k.store.mk_lambda_fvars(&[n_var], p_of_n);

    // Base case: `n = Nat.zero`
    let zero = e.cnst(e.n.nat_zero, &[]);
    let base_app = e.app(motive, &[zero]);
    let base_ty = e.head_beta(base_app);
    let base_proof = prove_loop_step(e, lp.kernel, base_ty, None, &fixed, namespace, span)
        .map_err(|found| ProofError {
            decl: format!("{}::inv", lp.fol_name),
            span,
            kind: ProofErrorKind::LawUnproven(Box::new(LawUnproven {
                standard: "loop".to_string(),
                law: "inv (base)".to_string(),
                ty: lp.fol_name.clone(),
                generics: Vec::new(),
                fault: found.fault(&TRIED),
            })),
        })?;

    // Step case: `n = Nat.succ k`, with `ih : motive k`
    let k_var = e.mk_local("k", nat, BinderInfo::Default);
    let ih_app = e.app(motive, &[k_var]);
    let ih_ty = e.head_beta(ih_app);
    let ih_var = e.mk_local(INDUCTION, ih_ty, BinderInfo::Default);
    let succ_c = e.cnst(e.n.nat_succ, &[]);
    let succ_k = e.app(succ_c, &[k_var]);
    let step_app = e.app(motive, &[succ_k]);
    let step_ty = e.head_beta(step_app);
    let step_body = prove_loop_step(
        e,
        lp.kernel,
        step_ty,
        Some((k_var, ih_var, ih_ty)),
        &fixed,
        namespace,
        span,
    )
    .map_err(|found| ProofError {
        decl: format!("{}::inv", lp.fol_name),
        span,
        kind: ProofErrorKind::LawUnproven(Box::new(LawUnproven {
            standard: "loop".to_string(),
            law: "inv (step)".to_string(),
            ty: lp.fol_name.clone(),
            generics: Vec::new(),
            fault: found.fault(&TRIED),
        })),
    })?;
    let step_proof = e.k.store.mk_lambda_fvars(&[k_var, ih_var], step_body);

    // Build `Nat.rec.{0} motive base_proof step_proof m_expr l_fvars.. (Nat.le.refl m_expr) h_inv`
    let nat_rec = {
        let n = e.k.store.name("Nat.rec");
        let z = e.k.store.level_zero();
        e.k.store.mk_const(n, &[z])
    };
    let le_refl = {
        let n = e.k.store.name("Nat.le.refl");
        e.k.store.mk_const(n, &[])
    };
    let h_inv = e.mk_local("h_inv", inv_expr, BinderInfo::Default);
    let rec_at_m = e.app(nat_rec, &[motive, base_proof, step_proof, m_expr]);
    let mut applied = e.app(rec_at_m, &l_fvars);
    let refl_m = e.app(le_refl, &[m_expr]);
    applied = e.app(applied, &[refl_m, h_inv]);

    let mut all_binders = l_binders;
    all_binders.push(h_inv);
    let lemma_ty = e.k.store.mk_pi_fvars(&all_binders, holds);
    let lemma_val = e.k.store.mk_lambda_fvars(&all_binders, applied);
    let decl = Declaration::Theorem {
        name: inv_kname,
        level_params: Vec::new(),
        ty: lemma_ty,
        value: lemma_val,
    };
    e.add_decl(decl, kernel_limits(DEFAULT_FUEL))
        .map_err(|k| ProofError {
            decl: format!("{}::inv", lp.fol_name),
            span,
            kind: ProofErrorKind::KernelRejected {
                message: format!("loop invariant proof rejected by kernel: {k}"),
            },
        })?;
    Ok(inv_kname)
}

/// Proves one step of a loop's induction for parameters that stay fixed.
fn prove_loop_step(
    e: &mut Engine,
    loop_kname: NameId,
    step_ty: ExprId,
    ih: Option<(ExprId, ExprId, ExprId)>,
    fixed: &[ExprId],
    namespace: &[String],
    span: Span,
) -> Result<ExprId, Unproved> {
    e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let mut sc = Scope::new(namespace);
    for &param in fixed {
        let Some(ty) = e.local_type(param) else {
            continue;
        };
        let name = e.local_name(param);
        sc.push(param, &name, ty, LocalKind::Param);
    }
    if let Some((k_var, ih_var, ih_ty)) = ih {
        let nat = e.nat_ty();
        sc.push(k_var, "k", nat, LocalKind::Param);
        sc.push(ih_var, INDUCTION, ih_ty, LocalKind::Hyp);
    }
    let mut intro_vars = Vec::new();
    let mut cur = step_ty;
    // The measure and the invariant follow the parameters.
    let mut unnamed = [MEASURED, "inv"].into_iter();
    while let ExprKind::Pi(n, bi, d, b) = e.k.store.kind(cur) {
        let name = e.k.store.render_name(n);
        let name = match e.k.store.name_last_str(n) {
            Some(_) => name,
            None => unnamed.next().unwrap_or("h").to_string(),
        };
        let x = e.mk_local(&name, d, bi);
        let kind = if e.is_prop(d).unwrap_or(false) {
            LocalKind::Hyp
        } else {
            LocalKind::Param
        };
        sc.push(x, &name, d, kind);
        intro_vars.push(x);
        cur = e.k.store.instantiate1(b, x);
    }
    let g0 = e.new_goal(sc, cur);
    let g = match e.unfold_in_goal(g0.clone(), loop_kname, span) {
        Ok(g2) => g2,
        Err(_) => g0.clone(),
    };
    let proof = e.close_code_goal(&g, span, |e| {
        let body = e.instantiate(g0.term);
        (!e.has_unassigned(body)).then(|| e.k.store.mk_lambda_fvars(&intro_vars, body))
    });
    proof.ok_or_else(|| explain(e, &g, span))
}

/// Opens the routines that a goal passes on as values, and those they are passed
/// to unless these have a contract. What a small routine does is its contract.
fn open_routine_values(e: &mut Engine, mut goal: Goal, span: Span) -> Goal {
    const MOST_OPENED: usize = 8;
    let mut opened = BTreeSet::new();
    for _ in 0..MOST_OPENED {
        let target = e.instantiate(goal.target);
        let mut found: Vec<NameId> = Vec::new();
        let mut calls = Vec::new();
        e.k.store.find_expr(target, &mut |store, x| {
            if matches!(store.kind(x), ExprKind::App(..)) {
                calls.push(x);
            }
            false
        });
        for call in calls {
            let (function, args) = e.k.store.app_args(call);
            let Some(callee) = e.k.store.const_name(function) else {
                continue;
            };
            for arg in args {
                let head = e.k.store.app_fn(arg);
                let Some(value) = e.k.store.const_name(head).filter(|&n| is_open(e, n)) else {
                    continue;
                };
                if e.k.store.has_loose_bvars(arg) || !is_routine_value(e, arg) {
                    continue;
                }
                let is_known = e.globals.specs.contains_key(&callee);
                found.extend((is_open(e, callee) && !is_known).then_some(callee));
                found.push(value);
            }
        }
        found.extend(opened.iter().copied());
        let before = goal.target;
        for name in found {
            opened.insert(name);
            if let Ok(next) = e.unfold_in_goal(goal.clone(), name, span) {
                goal = next;
            }
        }
        if goal.target == before {
            break;
        }
    }
    goal
}

/// Whether a name is that of a reflected routine without recursion.
fn is_open(e: &Engine, name: NameId) -> bool {
    let info = e.globals.info.get(&name);
    matches!(info, Some(GlobalKind::Fun { recursive: false, eqns }) if !eqns.is_empty())
}

fn is_routine_value(e: &mut Engine, x: ExprId) -> bool {
    let ty = e.infer(x).and_then(|ty| e.whnf_pi(ty));
    ty.is_ok_and(|ty| matches!(e.k.store.kind(ty), ExprKind::Pi(..)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn auto_prove_spec(
    e: &mut Engine,
    fn_kname: NameId,
    param_fvars: &[ExprId],
    req_exprs: &[ExprId],
    holds_expr: ExprId,
    loop_lemmas: &[NameId],
    namespace: &[String],
    span: Span,
) -> Result<ExprId, Box<Goal>> {
    e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let mut sc = Scope::new(namespace);
    for &p in param_fvars {
        let Some(ty) = e.local_type(p) else {
            continue;
        };
        let name = e.local_name(p);
        sc.push(p, &name, ty, LocalKind::Param);
    }
    let mut req_vars = Vec::new();
    for (idx, &rq) in req_exprs.iter().enumerate() {
        let name = match req_exprs.len() {
            1 => "req".to_string(),
            _ => format!("req_{}", idx + 1),
        };
        let h = e.mk_local(&name, rq, BinderInfo::Default);
        sc.push(h, &name, rq, LocalKind::Hyp);
        req_vars.push(h);
    }
    // Mount any proved `loop::inv` lemmas into the local context via let-bound hyps
    // so `zl_chain` applies them automatically after unfolding `f`.
    let mut let_hyps = Vec::new();
    for (idx, &lname) in loop_lemmas.iter().enumerate() {
        if let Some(lty) = e.find(lname).map(|i| i.ty) {
            let h = e.mk_local(&format!("h_loop{idx}"), lty, BinderInfo::Default);
            sc.push(h, &format!("h_loop{idx}"), lty, LocalKind::Hyp);
            let_hyps.push((h, e.k.store.mk_const(lname, &[])));
        }
    }
    let g0 = e.new_goal(sc, holds_expr);
    let mut g = match e.unfold_in_goal(g0.clone(), fn_kname, span) {
        Ok(g2) => g2,
        Err(_) => g0.clone(),
    };
    g = open_routine_values(e, g, span);
    let mut inv_names = Vec::new();
    let gt = e.instantiate(g.target);
    e.k.store.find_expr(gt, &mut |s, x| {
        if let Some(n) = s.const_name(x) {
            if s.render_name(n).ends_with(".inv") && !inv_names.contains(&n) {
                inv_names.push(n);
            }
        }
        false
    });
    for inv_n in inv_names {
        if let Ok(g2) = e.unfold_in_goal(g.clone(), inv_n, span) {
            g = g2;
        }
    }

    let finish = |e: &mut Engine, g0: &Goal| -> Option<ExprId> {
        let mut body = e.instantiate(g0.term);
        if e.has_unassigned(body) {
            return None;
        }
        for &(h, c) in &let_hyps {
            body = e.replace_local_with(body, h, c);
        }
        let mut binders = param_fvars.to_vec();
        binders.extend(req_vars.iter().copied());
        Some(e.k.store.mk_lambda_fvars(&binders, body))
    };

    let proof = e.close_code_goal(&g, span, |e| finish(e, &g0));
    proof.ok_or_else(|| Box::new(g))
}
