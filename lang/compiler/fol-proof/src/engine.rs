//! The elaboration engine: the kernel, metavariables, global tables, and fuel.

use std::collections::BTreeMap;

use fol_kernel::hash::{FxMap, FxSet};
use fol_kernel::store::StoreCheckpoint;
use fol_kernel::{
    BinderInfo, ConstantInfo, ConstantKind, Declaration, ExprId, ExprKind, Hints, Kernel,
    KernelError, LevelId, Limits, NameId, Store, TypeChecker, TypeCheckerCache,
};

use crate::meta::{head_beta, AllocationSnapshot, MVarKind, MetaCtx};
use crate::names::Names;

/// Why an engine operation could not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    /// An ordinary failure with a message (type mismatch, unknown name, ...).
    Msg(String),
    /// The fuel of the named kind ran out.
    Fuel(&'static str),
    /// The kernel refused a term during inference or reduction.
    Kernel(KernelError),
}

impl Fail {
    pub fn msg(s: impl Into<String>) -> Fail {
        Fail::Msg(s.into())
    }

    pub fn text(&self) -> String {
        match self {
            Fail::Msg(m) => m.clone(),
            Fail::Fuel(what) => format!("{what} fuel exhausted"),
            Fail::Kernel(e) => format!("the kernel rejected a term: {e}"),
        }
    }
}

pub type FR<T> = Result<T, Fail>;

/// An inductive type at the head of a type: its name, levels, and arguments.
pub type IndHead = (NameId, Vec<LevelId>, Vec<ExprId>);

/// How far the unifier may unfold definitions.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Transparency {
    /// Only `Abbrev` definitions (keyed matching in `rew` and `smp`).
    Reducible,
    /// Every definition.
    Default,
}

/// What a global name is, beyond its kernel constant.
#[derive(Clone, Debug)]
pub enum GlobalKind {
    Type {
        ctors: Vec<NameId>,
        /// Field names per constructor.
        fields: Vec<Vec<String>>,
        structure: bool,
    },
    Fun {
        /// Equation lemmas, one per top-level `when` arm, or the unfolding lemma.
        eqns: Vec<NameId>,
        recursive: bool,
    },
    Log {
        ctors: Vec<NameId>,
    },
    Thm {
        axm: bool,
    },
}

/// A lawful user standard's structure.
#[derive(Clone, Debug)]
pub struct ClassInfo {
    /// The required routines' names, in field order.
    pub routines: Vec<String>,
    /// The standard's generic parameters stand for the conforming type
    /// itself, so the structure is over that type alone.
    pub self_typed: bool,
}

#[derive(Clone, Default)]
pub struct Globals {
    pub info: FxMap<NameId, GlobalKind>,
    /// Lemmas tagged `[smp]`, in declaration order.
    pub smp: Vec<NameId>,
    /// Standard instances (`ord` for `nat`, ...), in declaration order.
    pub instances: Vec<NameId>,
    pub(crate) instances_by_class: FxMap<NameId, Vec<NameId>>,
    pub(crate) instances_wildcard: Vec<NameId>,
    pub(crate) instances_indexed: usize,
    /// The structure of each lawful user standard.
    pub classes: FxMap<NameId, ClassInfo>,
    /// `Decidable` instances by the head constant of the proposition they decide.
    pub decidable: Vec<(NameId, NameId)>,
    /// Theorems declared with `[axm]`.
    pub user_axioms: FxSet<NameId>,
    /// Proved contract specs: routine kernel name -> `f::spec` theorem name.
    pub specs: FxMap<NameId, NameId>,
    /// Type invariant predicates: type kernel name -> `T::inv` definition name.
    pub type_invariants: FxMap<NameId, NameId>,
    /// Declarations in the order they were emitted to the kernel.
    pub order: Vec<NameId>,
    /// Fingerprints of declared names.
    pub fingerprints: BTreeMap<String, u64>,
    /// Fingerprints of what functions and theorems state, without the body or
    /// the proof. A proof depends on these unless it unfolds the name.
    pub surfaces: BTreeMap<String, u64>,
    /// Body-independent contract fingerprints (`routine` and `routine::spec`)
    /// derived strictly from routine signature + `req`/`ens` propositions.
    pub spec_fingerprints: BTreeMap<String, u64>,
}

#[derive(Copy, Clone, Debug)]
pub struct Fuel {
    pub left: u64,
    pub limit: u64,
}

impl Fuel {
    pub fn new(limit: u64) -> Fuel {
        Fuel { left: limit, limit }
    }
}

/// Default elaboration fuel per declaration (unifier, tactic, and reduction steps).
pub const DEFAULT_FUEL: u64 = 4_000_000;

#[derive(Clone)]
pub struct Engine {
    pub k: Kernel,
    pub meta: MetaCtx,
    pub globals: Globals,
    pub heights: FxMap<NameId, u32>,
    pub fuel: Fuel,
    pub klimits: Limits,
    pub emitted: Vec<Declaration>,
    pub n: Names,
    pub pointer_width: u16,
    fresh_counter: u64,
    /// Checked rule programs mounted for theorems and `evl`.
    pub logic: crate::logic::Bridge,
    /// Exec calls met inside the atomic proposition being elaborated: `(call, v)`
    /// where `v` stands for the returned value.
    pub pending_calls: Vec<(ExprId, ExprId)>,
    /// Decrease obligations of the `[dec = m]` definition being elaborated.
    pub wf_obligations: Vec<crate::tactic::Goal>,
    /// Counterexample witness captured when `lia` fails on a feasible negation.
    pub last_lia_cex: Option<String>,
    /// The goals that `lia` is proving the premises of a hypothesis for, each
    /// with the hypotheses that it has there.
    pub(crate) open_chains: Vec<(ExprId, std::collections::BTreeSet<ExprId>)>,
    pub record_trace: bool,
    tc_cache: TypeCheckerCache,
}

pub(crate) struct StatementCheckpoint {
    store: StoreCheckpoint,
    meta: AllocationSnapshot,
    fuel: Fuel,
    fresh_counter: u64,
    pending_calls: usize,
    wf_obligations: usize,
}

impl Engine {
    pub fn new() -> Engine {
        Self::new_for(fol_types::IntWidth::DEFAULT_POINTER_WIDTH)
    }

    pub fn new_for(pointer_width: u16) -> Engine {
        let mut k = Kernel::with_limits(kernel_limits(DEFAULT_FUEL));
        let n = Names::new_for(&mut k.store, pointer_width);
        Engine {
            k,
            meta: MetaCtx::new(),
            globals: Globals::default(),
            heights: FxMap::default(),
            fuel: Fuel::new(DEFAULT_FUEL),
            klimits: tc_limits(),
            emitted: Vec::new(),
            n,
            pointer_width,
            fresh_counter: 0,
            logic: crate::logic::Bridge::default(),
            pending_calls: Vec::new(),
            wf_obligations: Vec::new(),
            last_lia_cex: None,
            open_chains: Vec::new(),
            record_trace: true,
            tc_cache: TypeCheckerCache::default(),
        }
    }

    pub(crate) fn clone_for_worker(&self) -> Engine {
        Engine {
            k: self.k.clone(),
            meta: self.meta.clone(),
            globals: self.globals.clone(),
            heights: self.heights.clone(),
            fuel: self.fuel,
            klimits: self.klimits,
            emitted: Vec::new(),
            n: self.n.clone(),
            pointer_width: self.pointer_width,
            fresh_counter: self.fresh_counter,
            logic: self.logic.clone(),
            pending_calls: Vec::new(),
            wf_obligations: Vec::new(),
            last_lia_cex: None,
            open_chains: Vec::new(),
            record_trace: self.record_trace,
            tc_cache: TypeCheckerCache::default(),
        }
    }

    pub fn store(&mut self) -> &mut Store {
        &mut self.k.store
    }

    pub(crate) fn statement_checkpoint(&self) -> StatementCheckpoint {
        StatementCheckpoint {
            store: self.k.store.checkpoint(),
            meta: self.meta.allocation_snapshot(),
            fuel: self.fuel,
            fresh_counter: self.fresh_counter,
            pending_calls: self.pending_calls.len(),
            wf_obligations: self.wf_obligations.len(),
        }
    }

    pub(crate) fn discard_statement(&mut self, mark: StatementCheckpoint) {
        self.meta.discard_since(mark.meta);
        self.pending_calls.truncate(mark.pending_calls);
        self.wf_obligations.truncate(mark.wf_obligations);
        self.k.store.discard_since(mark.store);
        self.tc_cache.clear();
        self.fuel = mark.fuel;
        self.fresh_counter = mark.fresh_counter;
    }

    pub fn tick(&mut self) -> FR<()> {
        if self.fuel.left == 0 {
            return Err(Fail::Fuel("elaboration"));
        }
        self.fuel.left -= 1;
        Ok(())
    }

    fn charge(&mut self, kernel_steps: u64) -> FR<()> {
        let cost = kernel_steps / 16;
        if cost > self.fuel.left {
            self.fuel.left = 0;
            return Err(Fail::Fuel("reduction"));
        }
        self.fuel.left -= cost;
        Ok(())
    }

    /// Runs `f` with a kernel type checker over the current environment.
    pub fn with_tc<T>(
        &mut self,
        f: impl FnOnce(&mut TypeChecker) -> Result<T, KernelError>,
    ) -> FR<T> {
        let mut limits = self.klimits;
        limits.fuel = limits.fuel.min(self.fuel.left.saturating_mul(16).max(1));
        let cache = std::mem::take(&mut self.tc_cache);
        let (r, used, cache) = {
            let mut tc = TypeChecker::with_cache(&mut self.k.store, &self.k.env, limits, cache);
            let r = f(&mut tc);
            let used = tc.fuel_used();
            (r, used, tc.into_cache())
        };
        if r.is_ok() {
            self.tc_cache = cache;
        }
        self.charge(used)?;
        r.map_err(|e| match e {
            KernelError::FuelExhausted => Fail::Fuel("reduction"),
            e => Fail::Kernel(e),
        })
    }

    pub fn instantiate(&mut self, e: ExprId) -> ExprId {
        self.meta.instantiate(&mut self.k.store, e)
    }

    pub fn instantiate_level(&mut self, l: LevelId) -> LevelId {
        self.meta.instantiate_level(&mut self.k.store, l)
    }

    pub fn has_mvar(&self, e: ExprId) -> bool {
        self.meta.has_mvar(&self.k.store, e)
    }

    pub fn has_unassigned(&self, e: ExprId) -> bool {
        self.meta.has_unassigned(&self.k.store, e)
    }

    /// The type of `e` (instantiated).
    pub fn infer(&mut self, e: ExprId) -> FR<ExprId> {
        let e = self.instantiate(e);
        let t = self.with_tc(|tc| tc.infer(e))?;
        Ok(self.instantiate(t))
    }

    /// Checks `e` fully and returns its type.
    pub fn check(&mut self, e: ExprId) -> FR<ExprId> {
        let e = self.instantiate(e);
        self.with_tc(|tc| tc.check(e))
    }

    pub fn whnf(&mut self, e: ExprId) -> FR<ExprId> {
        let e = self.instantiate(e);
        self.with_tc(|tc| tc.whnf(e))
    }

    /// Returns candidate global instances for `target_ty` in declaration order.
    pub(crate) fn instance_candidates(&mut self, target_ty: ExprId) -> Vec<NameId> {
        if self.globals.instances_indexed > self.globals.instances.len() {
            self.globals.instances_by_class.clear();
            self.globals.instances_wildcard.clear();
            self.globals.instances_indexed = 0;
        }
        while self.globals.instances_indexed < self.globals.instances.len() {
            let inst = self.globals.instances[self.globals.instances_indexed];
            self.globals.instances_indexed += 1;
            let head_class = self.k.env.find(inst).and_then(|info| {
                let mut t = info.ty;
                while let ExprKind::Pi(_, _, _, body) = self.k.store.kind(t) {
                    t = body;
                }
                match self.k.store.kind(self.k.store.app_fn(t)) {
                    ExprKind::Const(c, _)
                        if self.k.env.find(c).is_some_and(|ci| ci.value().is_none()) =>
                    {
                        Some(c)
                    }
                    _ => None,
                }
            });
            match head_class {
                Some(cls) => self
                    .globals
                    .instances_by_class
                    .entry(cls)
                    .or_default()
                    .push(inst),
                None => self.globals.instances_wildcard.push(inst),
            }
        }
        if let ExprKind::Const(cls, _) = self.k.store.kind(self.k.store.app_fn(target_ty)) {
            if self.k.env.find(cls).is_some_and(|ci| ci.value().is_none()) {
                let mut out = self
                    .globals
                    .instances_by_class
                    .get(&cls)
                    .cloned()
                    .unwrap_or_default();
                out.extend_from_slice(&self.globals.instances_wildcard);
                return out;
            }
        }
        self.globals.instances.clone()
    }

    pub fn whnf_core(&mut self, e: ExprId) -> FR<ExprId> {
        let e = self.instantiate(e);
        self.with_tc(|tc| tc.whnf_core(e))
    }

    /// The level `l` with `e : Sort l`.
    pub fn sort_level(&mut self, ty: ExprId) -> FR<LevelId> {
        let s = self.infer(ty)?;
        let s = self.whnf(s)?;
        match self.k.store.kind(s) {
            ExprKind::Sort(l) => Ok(self.instantiate_level(l)),
            _ => Err(Fail::msg(format!(
                "expected a type, got {}",
                self.k.store.render(ty)
            ))),
        }
    }

    pub fn is_prop(&mut self, ty: ExprId) -> FR<bool> {
        let l = self.sort_level(ty)?;
        Ok(self.k.store.level_is_zero(l))
    }

    /// True when `e`'s type is a proposition (so `e` is a proof).
    pub fn is_proof(&mut self, e: ExprId) -> FR<bool> {
        let t = self.infer(e)?;
        self.is_prop(t)
    }

    pub fn head_beta(&mut self, e: ExprId) -> ExprId {
        head_beta(&mut self.k.store, e)
    }

    pub fn mk_local(&mut self, name: &str, ty: ExprId, info: BinderInfo) -> ExprId {
        let n = self.k.store.name(name);
        self.k.store.mk_local(n, ty, info)
    }

    pub fn fresh_mvar(&mut self, ctx: &[ExprId], ty: ExprId, kind: MVarKind) -> (ExprId, usize) {
        self.meta.fresh(&mut self.k.store, ctx, ty, kind)
    }

    pub fn fresh_level(&mut self) -> LevelId {
        self.meta.fresh_level(&mut self.k.store)
    }

    pub fn fresh_suffix(&mut self) -> u64 {
        self.fresh_counter += 1;
        self.fresh_counter
    }

    pub fn find(&self, n: NameId) -> Option<&ConstantInfo> {
        self.k.env.find(n)
    }

    /// A constant applied to fresh level metavariables, with its instantiated type.
    pub fn const_with_fresh_levels(&mut self, n: NameId) -> FR<(ExprId, ExprId)> {
        let (lps, ty) = match self.find(n) {
            Some(info) => (info.level_params.clone(), info.ty),
            None => {
                return Err(Fail::msg(format!(
                    "unknown constant `{}`",
                    self.k.store.render_name(n)
                )))
            }
        };
        let levels: Vec<LevelId> = lps.iter().map(|_| self.fresh_level()).collect();
        let c = self.k.store.mk_const(n, &levels);
        let t = self.k.store.instantiate_level_params(ty, &lps, &levels);
        Ok((c, t))
    }

    /// The definitional height a new definition with `value` gets.
    pub fn height_of(&self, value: ExprId) -> u32 {
        let heights = &self.heights;
        crate::raw::definition_height(&self.k.store, value, &|n| {
            heights.get(&n).copied().unwrap_or(0)
        })
    }

    /// Adds `decl` through the kernel; it is recorded only when accepted.
    pub fn add_decl(&mut self, decl: Declaration, limits: Limits) -> Result<(), KernelError> {
        self.k
            .add_with_limits_and_cache(&decl, limits, &mut self.tc_cache)?;
        if let Declaration::Definition {
            name,
            hints: Hints::Regular(h),
            ..
        } = &decl
        {
            self.heights.insert(*name, *h);
        }
        if let Some(n) = decl.name() {
            self.globals.order.push(n);
        }
        self.emitted.push(decl);
        Ok(())
    }

    /// The value δ may unfold at the head of `e`, β-reduced against its arguments.
    pub fn unfold_head(&mut self, e: ExprId, tr: Transparency) -> Option<ExprId> {
        let (f, args) = self.k.store.app_args(e);
        let (n, ls) = match self.k.store.kind(f) {
            ExprKind::Const(n, ls) => (n, ls),
            _ => return None,
        };
        let info = self.k.env.find(n)?;
        let (value, hints) = match info.kind {
            ConstantKind::Definition { value, hints } => (value, hints),
            _ => return None,
        };
        if tr == Transparency::Reducible && hints != Hints::Abbrev {
            return None;
        }
        let lps = info.level_params.clone();
        let levels = self.k.store.levels(ls).to_vec();
        if levels.len() != lps.len() {
            return None;
        }
        let v = self.k.store.instantiate_level_params(value, &lps, &levels);
        let r = self.k.store.mk_apps(v, &args);
        Some(head_beta(&mut self.k.store, r))
    }

    /// The definitional height of the constant at the head of `e`, if it unfolds.
    pub fn head_height(&self, e: ExprId) -> Option<u32> {
        let n = self.k.store.const_name(self.k.store.app_fn(e))?;
        let info = self.k.env.find(n)?;
        match info.kind {
            ConstantKind::Definition { hints, .. } => Some(match hints {
                Hints::Regular(h) => h,
                Hints::Abbrev => u32::MAX,
                Hints::Opaque => 0,
            }),
            _ => None,
        }
    }

    pub fn render_name(&self, n: NameId) -> String {
        self.k.store.render_name(n)
    }

    /// The inductive type at the head of `ty` (after whnf), with its arguments.
    pub fn inductive_head(&mut self, ty: ExprId) -> FR<Option<IndHead>> {
        let t = self.whnf(ty)?;
        let (h, args) = self.k.store.app_args(t);
        match self.k.store.kind(h) {
            ExprKind::Const(n, ls)
                if self.k.env.find(n).and_then(|c| c.as_inductive()).is_some() =>
            {
                let levels = self.k.store.levels(ls).to_vec();
                Ok(Some((n, levels, args)))
            }
            _ => Ok(None),
        }
    }
}

impl Default for Engine {
    fn default() -> Engine {
        Engine::new()
    }
}

/// Limits for type-checker calls made during elaboration.
pub fn tc_limits() -> Limits {
    Limits {
        fuel: 20_000_000,
        max_depth: 6_000,
        max_expr_depth: 60_000,
        max_nat_bits: 1 << 20,
    }
}

/// Limits for adding a declaration whose elaboration fuel is `fuel`.
pub fn kernel_limits(fuel: u64) -> Limits {
    Limits {
        fuel: fuel.saturating_mul(16).max(20_000_000),
        max_depth: 6_000,
        max_expr_depth: 60_000,
        max_nat_bits: 1 << 20,
    }
}

/// Stack size for the threads that run elaboration and the kernel.
pub const STACK_SIZE: usize = 128 << 20;

thread_local! {
    static ON_BIG_STACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marks the current thread as already running with a `STACK_SIZE` stack.
pub(crate) fn mark_big_stack() {
    ON_BIG_STACK.with(|flag| flag.set(true));
}

/// Runs `f` on a thread with a stack large enough for raised depth limits.
pub fn with_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    if ON_BIG_STACK.with(std::cell::Cell::get) {
        return f();
    }
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("fol-proof-worker".to_string())
            .stack_size(STACK_SIZE)
            .spawn_scoped(scope, || {
                ON_BIG_STACK.with(|flag| flag.set(true));
                f()
            })
            .expect("spawn elaboration worker thread")
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
    })
}

#[cfg(test)]
mod tests {
    use super::with_big_stack;

    #[test]
    fn with_big_stack_runs_nested_and_propagates_panics() {
        let mut captured = 41usize;
        let out = with_big_stack(|| {
            captured += 1;
            with_big_stack(|| captured)
        });
        assert_eq!(out, 42);
        assert_eq!(captured, 42);

        let panicked = std::panic::catch_unwind(|| {
            with_big_stack::<()>(|| panic!("expected panic"));
        });
        assert!(panicked.is_err());
    }
}
