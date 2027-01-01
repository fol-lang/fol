//! Deterministic contract and theorem falsifier over the kernel evaluator.
//!
//! Generates boundary and pseudo-random concrete valuations for `fun[req, ens]`
//! contracts and universally quantified `thm` statements, checking whether any
//! valid input breaks or violates the postcondition.

use fol_kernel::{BinderInfo, ExprId, ExprKind};
use fol_lower::LoweredWorkspace;

use crate::engine::{with_big_stack, Engine, Fuel};
use crate::error::{ProofError, ProofErrorKind};
use crate::front::collect::{FunContract, ProofDecl, ProofInput};
use crate::front::contracts::{
    build_contract_statement, declare_type_invariants, kernel_return_ty,
};
use crate::front::run::{locate, measures, reflect_mentions, ProofDiagnostic};
use crate::pre::{DeclKind, Span};
use crate::reflect::eval::{Outcome, Value};
use crate::reflect::Reflector;
use crate::session::Session;

/// Default sample count per target when `--fuzz` is given without a number.
pub const DEFAULT_FUZZ_SAMPLES: usize = 64;

/// Bounded sample count used for automatic counterexample search on proof failure.
pub const DEFAULT_AUTO_COUNTEREXAMPLE_SAMPLES: usize = 32;

/// The steps that one automatic search may take. A count, so that the same
/// program gets the same answer on any machine.
const AUTO_COUNTEREXAMPLE_FUEL: u64 = 20_000;

/// The steps of a search that only its sample count ends.
const UNBOUNDED_FUEL: u64 = u64::MAX / 64;

/// A concrete counterexample witnessing a violated contract or theorem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzFailure {
    pub decl: String,
    pub file: String,
    pub span: Span,
    pub inputs: Vec<(String, Value)>,
    pub outcome: Option<Outcome>,
    pub reason: String,
}

impl FuzzFailure {
    pub fn render_witness(&self) -> String {
        let args = self
            .inputs
            .iter()
            .map(|(k, v)| format!("{k} = {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        match &self.outcome {
            Some(out) => format!("counterexample ({args}): {out}; {}", self.reason),
            None => format!("counterexample ({args}): {}", self.reason),
        }
    }

    pub fn to_diagnostic(&self, input: &ProofInput) -> ProofDiagnostic {
        locate(
            input,
            &self.file,
            ProofError {
                decl: self.decl.clone(),
                span: self.span,
                kind: ProofErrorKind::TacticFailed {
                    tactic: "fuzz".to_string(),
                    message: self.render_witness(),
                    goals: Vec::new(),
                },
            },
        )
    }
}

/// Summary of a fuzzing pass over a workspace's contracts and theorems.
#[derive(Clone, Debug, Default)]
pub struct FuzzReport {
    pub targets_checked: usize,
    pub samples_tested: usize,
    pub failures: Vec<FuzzFailure>,
}

impl FuzzReport {
    pub fn is_ok(&self) -> bool {
        self.failures.is_empty()
    }
}

/// Deterministic Xorshift64 generator (zero external dependencies).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range_usize(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }
}

/// Fuzzes every monomorphic `fun[req, ens]` contract and executable universally
/// quantified `thm` in `input` against the reflected evaluator.
pub fn fuzz_workspace(
    input: &ProofInput,
    lowered: &LoweredWorkspace,
    samples: usize,
) -> FuzzReport {
    with_big_stack(|| fuzz_workspace_inner(input, lowered, samples))
}

fn fuzz_workspace_inner(
    input: &ProofInput,
    lowered: &LoweredWorkspace,
    samples: usize,
) -> FuzzReport {
    let mut report = FuzzReport::default();
    if samples == 0 || (input.contracts.is_empty() && input.decls.is_empty()) {
        return report;
    }
    let Ok(mut session) = Session::new_for(lowered.pointer_width()) else {
        return report;
    };
    let ropts = measures(input, lowered);
    let mut reflector = Reflector::new(lowered, ropts);
    let mut dummy_out = crate::front::run::ProofOutcome {
        session: None,
        verdicts: Vec::new(),
        diagnostics: Vec::new(),
        reflected: Vec::new(),
        verified_total_routines: Default::default(),
        verified_guarded_routines: Default::default(),
        verified_call_sites: Default::default(),
        call_sites_with_sums: Default::default(),
        trusted_asm_contracts: Vec::new(),
    };
    declare_type_invariants(&mut session, Some(&mut reflector), input, &mut dummy_out);

    let mut rng = Rng::new(0xF01_F022_C0DE_1234);
    for c in &input.contracts {
        fuzz_contract(
            &mut session,
            &mut reflector,
            c,
            samples,
            &mut Fuel::new(UNBOUNDED_FUEL),
            &mut rng,
            &mut report,
        );
    }
    for decl in &input.decls {
        fuzz_theorem(
            &mut session,
            Some(&mut reflector),
            decl,
            samples,
            &mut Fuel::new(UNBOUNDED_FUEL),
            &mut rng,
            &mut report,
        );
    }
    report
}

/// Attempts bounded counterexample search for a single failing theorem declaration.
pub fn falsify_theorem(
    session: &mut Session,
    r: Option<&mut Reflector<'_>>,
    decl: &ProofDecl,
    samples: usize,
) -> Option<FuzzFailure> {
    if samples == 0 {
        return None;
    }
    let mut fuel = Fuel::new(AUTO_COUNTEREXAMPLE_FUEL);
    let mut rng = Rng::new(0xF01_F022_C0DE_1234);
    let mut report = FuzzReport::default();
    fuzz_theorem(session, r, decl, samples, &mut fuel, &mut rng, &mut report);
    report.failures.into_iter().next()
}

/// Attempts bounded counterexample search for a single failing `fun[req, ens]` contract.
pub fn falsify_contract(
    session: &mut Session,
    r: &mut Reflector<'_>,
    c: &FunContract,
    samples: usize,
) -> Option<FuzzFailure> {
    if samples == 0 {
        return None;
    }
    let mut fuel = Fuel::new(AUTO_COUNTEREXAMPLE_FUEL);
    let mut rng = Rng::new(0xF01_F022_C0DE_1234);
    let mut report = FuzzReport::default();
    fuzz_contract(session, r, c, samples, &mut fuel, &mut rng, &mut report);
    report.failures.into_iter().next()
}

fn fuzz_contract(
    session: &mut Session,
    r: &mut Reflector<'_>,
    c: &FunContract,
    samples: usize,
    fuel: &mut Fuel,
    rng: &mut Rng,
    report: &mut FuzzReport,
) {
    if r.reflect(session, &c.routine).is_err() {
        return;
    }
    let Some(rfn) = r.reflected(&c.routine).cloned() else {
        return;
    };
    let Ok((param_fvars, req_exprs, post_lam, _, _)) =
        build_contract_statement(&mut session.engine, &rfn, c)
    else {
        return;
    };
    if param_fvars.is_empty() {
        return;
    }
    let mut param_info = Vec::with_capacity(param_fvars.len());
    for (idx, &fv) in param_fvars.iter().enumerate() {
        let Some(ty) = session.engine.local_type(fv) else {
            return;
        };
        if idx >= rfn.params.len() {
            return;
        }
        let name = rfn.params[idx].0.clone();
        if !is_fuzzable_type(&mut session.engine, ty, 0) {
            return;
        }
        param_info.push((name, ty));
    }
    report.targets_checked += 1;
    let r_ty = kernel_return_ty(&mut session.engine, &rfn);
    let max_attempts = samples.saturating_mul(16).max(64);
    let mut valid_tested = 0usize;

    for attempt in 0..max_attempts {
        if valid_tested >= samples || fuel.left == 0 {
            break;
        }
        let Some((values, terms)) = sample_tuple(&mut session.engine, &param_info, attempt, rng)
        else {
            continue;
        };
        let mut req_ok = true;
        for &req in &req_exprs {
            let inst = subst_fvars(&mut session.engine, req, &param_fvars, &terms);
            if eval_prop(&mut session.engine, inst, fuel) != Some(true) {
                req_ok = false;
                break;
            }
        }
        if !req_ok {
            continue;
        }
        valid_tested += 1;
        report.samples_tested += 1;

        let Ok(outcome) = session.engine.eval_reflected_with(&rfn, &values, fuel) else {
            continue;
        };
        let inputs: Vec<(String, Value)> = param_info
            .iter()
            .map(|(n, _)| n.clone())
            .zip(values.into_iter())
            .collect();
        match &outcome {
            Outcome::Brk => {
                report.failures.push(FuzzFailure {
                    decl: format!("{}::spec", c.routine),
                    file: c.file.clone(),
                    span: c.span,
                    inputs,
                    outcome: Some(outcome),
                    reason: "routine broke on input satisfying `req`".to_string(),
                });
                return;
            }
            Outcome::Rpt(_) => {
                report.failures.push(FuzzFailure {
                    decl: format!("{}::spec", c.routine),
                    file: c.file.clone(),
                    span: c.span,
                    inputs,
                    outcome: Some(outcome),
                    reason: "routine reported an error on input satisfying `req`".to_string(),
                });
                return;
            }
            Outcome::Ret(res_val) => {
                let Ok(res_term) = session.engine.value_term_at(res_val, r_ty) else {
                    continue;
                };
                let post_inst = subst_fvars(&mut session.engine, post_lam, &param_fvars, &terms);
                let goal = session.engine.app(post_inst, &[res_term]);
                if eval_prop(&mut session.engine, goal, fuel) == Some(false) {
                    report.failures.push(FuzzFailure {
                        decl: format!("{}::spec", c.routine),
                        file: c.file.clone(),
                        span: c.span,
                        inputs,
                        outcome: Some(outcome),
                        reason: "postcondition `ens` evaluated to false".to_string(),
                    });
                    return;
                }
            }
        }
    }
}

fn fuzz_theorem(
    session: &mut Session,
    r: Option<&mut Reflector<'_>>,
    decl: &ProofDecl,
    samples: usize,
    fuel: &mut Fuel,
    rng: &mut Rng,
    report: &mut FuzzReport,
) {
    let Some(first) = decl.module.decls.first() else {
        return;
    };
    let DeclKind::Thm(thm) = &first.kind else {
        return;
    };
    if thm.opts.axm || !thm.generics.is_empty() {
        return;
    }
    let mut reflected = Vec::new();
    if reflect_mentions(session, r, decl, &mut reflected).is_some() {
        return;
    }
    let Ok(stmt) = session
        .engine
        .elab_thm_statement(&decl.module.namespace, thm)
    else {
        return;
    };
    let mut ty = stmt.ty;
    let mut param_fvars = Vec::new();
    let mut param_info = Vec::new();
    let mut hyps = Vec::new();
    while let ExprKind::Pi(n, bi, d, b) = session.engine.k.store.kind(ty) {
        if session.engine.is_prop(d).unwrap_or(false) {
            if session.engine.k.store.loose_bvar_range(b) > 0 {
                return;
            }
            hyps.push(d);
            ty = b;
            continue;
        }
        if bi != BinderInfo::Default || !is_fuzzable_type(&mut session.engine, d, 0) {
            return;
        }
        let name = session.engine.k.store.render_name(n);
        let fv = session.engine.mk_local(&name, d, bi);
        param_fvars.push(fv);
        param_info.push((name, d));
        ty = session.engine.k.store.instantiate1(b, fv);
    }
    if param_info.is_empty() {
        return;
    }
    report.targets_checked += 1;
    let max_attempts = samples.saturating_mul(16).max(64);
    let mut valid_tested = 0usize;

    for attempt in 0..max_attempts {
        if valid_tested >= samples || fuel.left == 0 {
            break;
        }
        let Some((values, terms)) = sample_tuple(&mut session.engine, &param_info, attempt, rng)
        else {
            continue;
        };
        let mut hyps_ok = true;
        for &h in &hyps {
            let inst = subst_fvars(&mut session.engine, h, &param_fvars, &terms);
            if eval_prop(&mut session.engine, inst, fuel) != Some(true) {
                hyps_ok = false;
                break;
            }
        }
        if !hyps_ok {
            continue;
        }
        valid_tested += 1;
        report.samples_tested += 1;
        let goal = subst_fvars(&mut session.engine, ty, &param_fvars, &terms);
        if eval_prop(&mut session.engine, goal, fuel) == Some(false) {
            let inputs: Vec<(String, Value)> = param_info
                .iter()
                .map(|(n, _)| n.clone())
                .zip(values.into_iter())
                .collect();
            report.failures.push(FuzzFailure {
                decl: decl.path.clone(),
                file: decl.module.file.clone(),
                span: first.span,
                inputs,
                outcome: None,
                reason: "theorem statement evaluated to false".to_string(),
            });
            return;
        }
    }
}

fn subst_fvars(e: &mut Engine, expr: ExprId, fvars: &[ExprId], terms: &[ExprId]) -> ExprId {
    let abs = e.k.store.abstract_fvars(expr, fvars);
    e.k.store.instantiate_rev(abs, terms)
}

fn is_fuzzable_type(e: &mut Engine, ty: ExprId, depth: usize) -> bool {
    if depth > 4 {
        return false;
    }
    let Ok(w) = e.whnf(ty) else {
        return false;
    };
    let (head, args) = e.k.store.app_args(w);
    let Some(c) = e.k.store.const_name(head) else {
        return false;
    };
    if e.n.width(c).is_some()
        || c == e.n.int
        || c == e.n.nat
        || c == e.n.bool_
        || e.k.store.render_name(c) == "Char"
        || e.k.store.render_name(c) == "String"
        || e.k.store.render_name(c) == "unt"
        || e.k.store.render_name(c) == "rel.Unit"
    {
        return true;
    }
    if (c == e.n.list || e.k.store.render_name(c) == "opt") && args.len() == 1 {
        return is_fuzzable_type(e, args[0], depth + 1);
    }
    if let Some(ind) = e.find(c).and_then(|i| i.as_inductive()).cloned() {
        if ind.ctors.len() == 1 && args.is_empty() {
            if let Some(cty) = e.find(ind.ctors[0]).map(|i| i.ty) {
                let mut cur = cty;
                while let ExprKind::Pi(_, _, d, b) = e.k.store.kind(cur) {
                    if !is_fuzzable_type(e, d, depth + 1) {
                        return false;
                    }
                    let fv = e.mk_local("_f", d, BinderInfo::Default);
                    cur = e.k.store.instantiate1(b, fv);
                }
                return true;
            }
        }
    }
    false
}

fn sample_tuple(
    e: &mut Engine,
    params: &[(String, ExprId)],
    attempt: usize,
    rng: &mut Rng,
) -> Option<(Vec<Value>, Vec<ExprId>)> {
    let mut values = Vec::with_capacity(params.len());
    let mut terms = Vec::with_capacity(params.len());
    for (idx, (_, ty)) in params.iter().enumerate() {
        let v = sample_value(e, *ty, attempt, idx, rng, 0)?;
        let t = e.value_term_at(&v, *ty).ok()?;
        values.push(v);
        terms.push(t);
    }
    Some((values, terms))
}

fn width_boundaries(w: crate::widths::Width) -> Vec<i128> {
    let hi = if w.hi > i128::MAX as u128 {
        i128::MAX
    } else {
        w.hi as i128
    };
    let candidates = [
        0,
        1,
        -1,
        2,
        -2,
        3,
        4,
        5,
        7,
        8,
        9,
        15,
        16,
        17,
        31,
        32,
        64,
        100,
        -100,
        255,
        256,
        1000,
        w.lo,
        w.lo.saturating_add(1),
        hi,
        hi.saturating_sub(1),
    ];
    let mut out = Vec::new();
    for v in candidates {
        if w.contains(v) && !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

fn sample_value(
    e: &mut Engine,
    ty: ExprId,
    attempt: usize,
    slot: usize,
    rng: &mut Rng,
    depth: usize,
) -> Option<Value> {
    if depth > 4 {
        return None;
    }
    let w = e.whnf(ty).ok()?;
    let (head, args) = e.k.store.app_args(w);
    let c = e.k.store.const_name(head)?;

    if let Some(width) = e.n.width(c) {
        let bounds = width_boundaries(width);
        if attempt < bounds.len() {
            let pick = (attempt + slot * 3) % bounds.len();
            return Some(Value::Int(bounds[pick]));
        }
        let v = match rng.range_usize(4) {
            0 => bounds[rng.range_usize(bounds.len())],
            1 => {
                let raw = (rng.next_u64() % 65) as i128 - if width.signed() { 16 } else { 0 };
                raw.clamp(width.lo, width.hi.min(i128::MAX as u128) as i128)
            }
            2 => {
                let raw = (rng.next_u64() % 2048) as i128 - if width.signed() { 512 } else { 0 };
                raw.clamp(width.lo, width.hi.min(i128::MAX as u128) as i128)
            }
            _ => {
                let raw = (rng.next_u64() as i64) as i128;
                raw.clamp(width.lo, width.hi.min(i128::MAX as u128) as i128)
            }
        };
        return Some(Value::Int(v));
    }
    if c == e.n.int {
        let bounds = [0i128, 1, -1, 2, -2, 3, 4, 8, 16, 100, -100];
        if attempt < bounds.len() {
            return Some(Value::Int(bounds[(attempt + slot * 3) % bounds.len()]));
        }
        let raw = (rng.next_u64() % 201) as i128 - 100;
        return Some(Value::Int(raw));
    }
    if c == e.n.nat {
        let bounds = [0i128, 1, 2, 3, 4, 8, 16, 100];
        if attempt < bounds.len() {
            return Some(Value::Int(bounds[(attempt + slot * 3) % bounds.len()]));
        }
        return Some(Value::Int((rng.next_u64() % 128) as i128));
    }
    if c == e.n.bool_ {
        let b = if attempt < 2 {
            ((attempt + slot) & 1) == 1
        } else {
            (rng.next_u64() & 1) == 1
        };
        return Some(Value::Bool(b));
    }
    let name = e.k.store.render_name(c);
    if name == "Char" {
        let pool = ['a', '0', ' ', 'Z', '\n', 'é', '🦀'];
        let ch = if attempt < pool.len() {
            pool[(attempt + slot) % pool.len()]
        } else {
            (32u8 + (rng.next_u64() % 95) as u8) as char
        };
        return Some(Value::Chr(ch));
    }
    if name == "String" {
        let pool = [
            "",
            "a",
            "ab",
            "hello",
            "0",
            "café",
            "日本語",
            "🦀🚀",
            "/a/b",
        ];
        let s = if attempt < pool.len() {
            pool[(attempt + slot) % pool.len()].to_string()
        } else {
            let len = rng.range_usize(6);
            (0..len)
                .map(|_| (b'a' + (rng.next_u64() % 26) as u8) as char)
                .collect()
        };
        return Some(Value::Str(s));
    }
    if name == "unt" || name == "rel.Unit" {
        return Some(Value::Unit);
    }
    if c == e.n.list && args.len() == 1 {
        let len = if attempt == 0 {
            0
        } else if attempt == 1 {
            1
        } else {
            rng.range_usize(5)
        };
        let mut items = Vec::with_capacity(len);
        for i in 0..len {
            items.push(sample_value(
                e,
                args[0],
                attempt + i,
                slot + i,
                rng,
                depth + 1,
            )?);
        }
        return Some(Value::List(items));
    }
    if name == "opt" && args.len() == 1 {
        if attempt == 0 || rng.range_usize(3) == 0 {
            return Some(Value::Opt(None));
        }
        let inner = sample_value(e, args[0], attempt, slot, rng, depth + 1)?;
        return Some(Value::Opt(Some(Box::new(inner))));
    }
    if let Some(ind) = e.find(c).and_then(|i| i.as_inductive()).cloned() {
        if ind.ctors.len() == 1 && args.is_empty() {
            let cty = e.find(ind.ctors[0]).map(|i| i.ty)?;
            let mut cur = cty;
            let mut fields = Vec::new();
            let mut fidx = 0;
            while let ExprKind::Pi(_, _, d, b) = e.k.store.kind(cur) {
                let fv = sample_value(e, d, attempt, slot + fidx, rng, depth + 1)?;
                let ft = e.value_term_at(&fv, d).ok()?;
                fields.push(fv);
                cur = e.k.store.instantiate1(b, ft);
                fidx += 1;
            }
            return Some(Value::Record(fields));
        }
    }
    None
}

/// Evaluates a ground kernel `Prop` to a boolean when decidable by computation.
/// Evaluates a closed proposition and takes the steps from `fuel`.
fn eval_prop(e: &mut Engine, prop: ExprId, fuel: &mut Fuel) -> Option<bool> {
    std::mem::swap(&mut e.fuel, fuel);
    let res = eval_prop_step(e, prop, 0);
    std::mem::swap(&mut e.fuel, fuel);
    res
}

fn eval_prop_step(e: &mut Engine, prop: ExprId, depth: usize) -> Option<bool> {
    if let Some(b) = eval_prop_head(e, prop, depth) {
        return Some(b);
    }
    let w = e.whnf(prop).ok()?;
    if w == prop {
        return None;
    }
    eval_prop_head(e, w, depth + 1)
}

fn eval_prop_head(e: &mut Engine, p: ExprId, depth: usize) -> Option<bool> {
    if let ExprKind::Pi(_, _, d, b) = e.k.store.kind(p) {
        if e.k.store.loose_bvar_range(b) == 0 && e.is_prop(d).unwrap_or(false) {
            return match eval_prop_step(e, d, depth + 1)? {
                false => Some(true),
                true => eval_prop_step(e, b, depth + 1),
            };
        }
        return None;
    }
    let (head, args) = e.k.store.app_args(p);
    let c = e.k.store.const_name(head)?;
    if c == e.n.true_ {
        return Some(true);
    }
    if c == e.n.false_ {
        return Some(false);
    }
    if c == e.n.not && args.len() == 1 {
        return eval_prop_step(e, args[0], depth + 1).map(|b| !b);
    }
    if c == e.n.and && args.len() == 2 {
        return match eval_prop_step(e, args[0], depth + 1)? {
            false => Some(false),
            true => eval_prop_step(e, args[1], depth + 1),
        };
    }
    if c == e.n.or && args.len() == 2 {
        return match eval_prop_step(e, args[0], depth + 1)? {
            true => Some(true),
            false => eval_prop_step(e, args[1], depth + 1),
        };
    }
    if c == e.n.iff && args.len() == 2 {
        let a = eval_prop_step(e, args[0], depth + 1)?;
        let b = eval_prop_step(e, args[1], depth + 1)?;
        return Some(a == b);
    }
    if c == e.n.eq && args.len() == 3 {
        return eval_eq(e, args[0], args[1], args[2]);
    }
    let name = e.k.store.render_name(c);
    if name == "Int.NonNeg" && args.len() == 1 {
        let v = e.int_value(args[0]).ok()?;
        return Some(v >= 0);
    }
    if name == "Int.le" && args.len() == 2 {
        let a = e.int_value(args[0]).ok()?;
        let b = e.int_value(args[1]).ok()?;
        return Some(a <= b);
    }
    if name == "Int.lt" && args.len() == 2 {
        let a = e.int_value(args[0]).ok()?;
        let b = e.int_value(args[1]).ok()?;
        return Some(a < b);
    }
    if name == "Nat.le" && args.len() == 2 {
        let a = e.eval_nat_value(args[0]).ok()?;
        let b = e.eval_nat_value(args[1]).ok()?;
        return Some(a <= b);
    }
    if name == "Nat.lt" && args.len() == 2 {
        let a = e.eval_nat_value(args[0]).ok()?;
        let b = e.eval_nat_value(args[1]).ok()?;
        return Some(a < b);
    }
    if name == "out.holds" && args.len() == 4 {
        let out = e.read_outcome(args[2]).ok()?;
        return match out {
            Outcome::Ret(v) => {
                let vt = e.value_term_at(&v, args[0]).ok()?;
                let applied = e.app(args[3], &[vt]);
                eval_prop_step(e, applied, depth + 1)
            }
            Outcome::Rpt(_) | Outcome::Brk => Some(false),
        };
    }
    None
}

fn eval_eq(e: &mut Engine, ty: ExprId, a: ExprId, b: ExprId) -> Option<bool> {
    if let (Ok(va), Ok(vb)) = (e.read_value(a), e.read_value(b)) {
        return Some(va == vb);
    }
    if let (Ok(oa), Ok(ob)) = (e.read_outcome(a), e.read_outcome(b)) {
        return Some(oa == ob);
    }
    if let Ok(wty) = e.whnf(ty) {
        if e.k.store.is_const_named(wty, e.n.int) {
            if let (Ok(ia), Ok(ib)) = (e.int_value(a), e.int_value(b)) {
                return Some(ia == ib);
            }
        }
        if e.k.store.is_const_named(wty, e.n.nat) {
            if let (Ok(na), Ok(nb)) = (e.eval_nat_value(a), e.eval_nat_value(b)) {
                return Some(na == nb);
            }
        }
    }
    if e.with_tc(|tc| tc.is_def_eq(a, b)).unwrap_or(false) {
        return Some(true);
    }
    None
}
