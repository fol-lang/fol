//! Sessions: a prelude-loaded engine that checks modules and answers queries.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use fol_kernel::hash::{FxMap, FxSet};
use fol_kernel::{ConstantInfo, ConstantKind, Declaration, ExprId, ExprKind, NameId};

use crate::cache::{fingerprint_decl, fingerprint_surface, VerdictCache};
use crate::decl::count_tactics;
use crate::engine::{kernel_limits, with_big_stack, Engine, GlobalKind, DEFAULT_FUEL};
use crate::error::{ProofError, ProofErrorKind};
use crate::pre::*;
use crate::tactic::{GoalView, TraceEntry};

/// Outcome of proving one independent theorem in an isolated cloned `Session`.
pub(crate) struct ParallelThmResult {
    pub name: String,
    pub fingerprint: u64,
    pub accepted: bool,
    pub export_bytes: Option<Vec<u8>>,
    pub trace: Vec<TraceEntry>,
    pub tactic_count: usize,
    pub errors: Vec<ProofError>,
}

/// What the session remembers about one checked declaration.
#[derive(Clone, Debug)]
pub struct DeclRecord {
    pub fol_name: String,
    pub kernel: NameId,
    pub file: String,
    pub span: Span,
    pub trace: Vec<TraceEntry>,
    pub tactic_count: usize,
    pub fingerprint: u64,
    pub accepted: bool,
    pub cached: bool,
}

impl DeclRecord {
    /// Whether running the declaration again could tell more about its goals.
    pub fn lacks_trace(&self) -> bool {
        self.cached && self.trace.is_empty()
    }

    /// The entry of the trace for the tactic at byte `offset`, or the next one
    /// when none stands there.
    pub fn step_at(&self, offset: u32) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (idx, e) in self.trace.iter().enumerate() {
            if e.span.contains(offset) {
                match best {
                    Some(b) if self.trace[b].span.len() <= e.span.len() => {}
                    _ => best = Some(idx),
                }
            }
        }
        best.or_else(|| self.trace.iter().position(|e| e.span.start >= offset))
            .or_else(|| self.trace.len().checked_sub(1))
    }

    /// The record of the same text, standing `shift` bytes further on.
    pub fn moved(mut self, shift: i64) -> DeclRecord {
        let by = |at: u32| (i64::from(at) + shift) as u32;
        self.span = Span::new(by(self.span.start), by(self.span.end));
        for entry in &mut self.trace {
            entry.span = Span::new(by(entry.span.start), by(entry.span.end));
        }
        self
    }
}

/// The outcome of checking one module.
#[derive(Clone, Debug, Default)]
pub struct ModuleReport {
    /// FOL names of the declarations the kernel accepted, in order.
    pub accepted: Vec<String>,
    pub errors: Vec<ProofError>,
    /// Tactic count per theorem (nested arms included).
    pub tactic_counts: BTreeMap<String, usize>,
    /// Theorems whose verdict came from the cache.
    pub cached: Vec<String>,
}

impl ModuleReport {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// What an argument is: always the same, a parameter of the caller, or neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArgKind {
    Constant,
    Param(usize),
    Other,
}

/// A contract that a proof applies to arguments.
pub(crate) struct Applied {
    pub contract: NameId,
    pub args: Vec<ArgKind>,
}

#[derive(Clone)]
pub struct Session {
    pub engine: Engine,
    pub records: BTreeMap<String, DeclRecord>,
    /// Declarations of the prelude, before any module.
    pub prelude_len: usize,
}

static PRELUDE_64: OnceLock<Result<Session, String>> = OnceLock::new();
static PRELUDE_32: OnceLock<Result<Session, String>> = OnceLock::new();

impl Session {
    /// A session with the prelude loaded for the default 64-bit pointer width.
    pub fn new() -> Result<Session, String> {
        Self::new_for(fol_types::IntWidth::DEFAULT_POINTER_WIDTH)
    }

    /// A session with the prelude loaded for `pointer_width` bits.
    pub fn new_for(pointer_width: u16) -> Result<Session, String> {
        match pointer_width {
            64 => PRELUDE_64
                .get_or_init(|| with_big_stack(|| crate::prelude::build_for(64)))
                .clone(),
            32 => PRELUDE_32
                .get_or_init(|| with_big_stack(|| crate::prelude::build_for(32)))
                .clone(),
            other => with_big_stack(|| crate::prelude::build_for(other)),
        }
    }

    pub fn empty() -> Session {
        Self::empty_for(fol_types::IntWidth::DEFAULT_POINTER_WIDTH)
    }

    pub fn empty_for(pointer_width: u16) -> Session {
        Session {
            engine: Engine::new_for(pointer_width),
            records: BTreeMap::new(),
            prelude_len: 0,
        }
    }

    pub fn pointer_width(&self) -> u16 {
        self.engine.pointer_width
    }

    /// Elaborates and kernel-checks every declaration of `m`, in order.
    pub fn check_module(&mut self, m: &Module) -> ModuleReport {
        self.check_module_cached(m, None)
    }

    pub fn check_module_cached(
        &mut self,
        m: &Module,
        cache: Option<&mut VerdictCache>,
    ) -> ModuleReport {
        with_big_stack(|| self.check_inner(m, cache))
    }

    /// Probes `cache` for a single-theorem module without running tactics.
    pub(crate) fn try_replay_module_cached(
        &mut self,
        m: &Module,
        cache: &VerdictCache,
    ) -> Option<ModuleReport> {
        let [d] = m.decls.as_slice() else {
            return None;
        };
        let DeclKind::Thm(t) = &d.kind else {
            return None;
        };
        let name = qualified(&m.namespace, &d.name().text);
        let fp = fingerprint_decl(&self.engine, &m.namespace, d);
        let text = cache.lookup(&name, fp)?;
        with_big_stack(|| self.replay_cached(&m.namespace, t, &text)).ok()?;
        let tactic_count = t
            .proof
            .as_ref()
            .map(|p| count_tactics(&p.tactics))
            .unwrap_or(0);
        let record = DeclRecord {
            fol_name: name.clone(),
            kernel: self.engine.decl_name(&m.namespace, &d.name().text),
            file: m.file.clone(),
            span: d.span,
            trace: Vec::new(),
            tactic_count,
            fingerprint: fp,
            accepted: true,
            cached: true,
        };
        self.note_fingerprints(&name, &record, d);
        self.records.insert(name.clone(), record);
        let mut report = ModuleReport::default();
        report.cached.push(name.clone());
        report.accepted.push(name.clone());
        report.tactic_counts.insert(name, tactic_count);
        Some(report)
    }

    /// Clones `self` for a parallel wave worker without prelude `emitted` or `records`.
    pub(crate) fn clone_for_worker(&self) -> Session {
        Session {
            engine: self.engine.clone_for_worker(),
            records: BTreeMap::new(),
            prelude_len: 0,
        }
    }

    /// Elaborates one theorem on a reusable worker session (for parallel waves).
    pub(crate) fn check_thm_on_worker(&mut self, m: &Module) -> ParallelThmResult {
        let d = &m.decls[0];
        let name = qualified(&m.namespace, &d.name().text);
        let fp = fingerprint_decl(&self.engine, &m.namespace, d);
        let mut record = DeclRecord {
            fol_name: name.clone(),
            kernel: self.engine.decl_name(&m.namespace, &d.name().text),
            file: m.file.clone(),
            span: d.span,
            trace: Vec::new(),
            tactic_count: 0,
            fingerprint: fp,
            accepted: false,
            cached: false,
        };
        let snapshot = self.engine.emitted.len();
        let res = match self.check_decl(&m.namespace, d, &mut record) {
            Ok(()) => {
                let emitted = &self.engine.emitted[snapshot..];
                let export_bytes = if emitted.len() == 1 {
                    Some(fol_kernel::write_binary_export(
                        &self.engine.k.store,
                        emitted,
                    ))
                } else {
                    None
                };
                ParallelThmResult {
                    name,
                    fingerprint: fp,
                    accepted: true,
                    export_bytes,
                    trace: record.trace,
                    tactic_count: record.tactic_count,
                    errors: Vec::new(),
                }
            }
            Err(e) => ParallelThmResult {
                name,
                fingerprint: fp,
                accepted: false,
                export_bytes: None,
                trace: record.trace,
                tactic_count: record.tactic_count,
                errors: vec![e],
            },
        };
        self.engine.emitted.truncate(snapshot);
        res
    }

    /// Commits a worker-proved single-declaration theorem into `self` via kernel replay.
    pub(crate) fn commit_parallel_thm(
        &mut self,
        m: &Module,
        res: ParallelThmResult,
        cache: Option<&mut VerdictCache>,
    ) -> Result<ModuleReport, ()> {
        let d = &m.decls[0];
        let DeclKind::Thm(t) = &d.kind else {
            return Err(());
        };
        let mut report = ModuleReport::default();
        if !res.accepted {
            let record = DeclRecord {
                fol_name: res.name.clone(),
                kernel: self.engine.decl_name(&m.namespace, &d.name().text),
                file: m.file.clone(),
                span: d.span,
                trace: res.trace,
                tactic_count: res.tactic_count,
                fingerprint: res.fingerprint,
                accepted: false,
                cached: false,
            };
            self.records.insert(res.name, record);
            report.errors = res.errors;
            return Ok(report);
        }
        let bytes = res.export_bytes.ok_or(())?;
        let decl = with_big_stack(|| self.replay_cached_binary(&m.namespace, t, &bytes))
            .map_err(|_| ())?;
        if let Some(c) = cache {
            let text = fol_kernel::write_export(&self.engine.k.store, &[decl]);
            c.store(&res.name, res.fingerprint, text);
        }
        let record = DeclRecord {
            fol_name: res.name.clone(),
            kernel: self.engine.decl_name(&m.namespace, &d.name().text),
            file: m.file.clone(),
            span: d.span,
            trace: res.trace,
            tactic_count: res.tactic_count,
            fingerprint: res.fingerprint,
            accepted: true,
            cached: false,
        };
        self.note_fingerprints(&res.name, &record, d);
        self.records.insert(res.name.clone(), record);
        report.accepted.push(res.name.clone());
        report.tactic_counts.insert(res.name, res.tactic_count);
        Ok(report)
    }

    /// [`Session::check_module`] on the current thread (already on a big stack).
    pub(crate) fn check_module_inner(&mut self, m: &Module) -> ModuleReport {
        self.check_inner(m, None)
    }

    fn check_inner(&mut self, m: &Module, mut cache: Option<&mut VerdictCache>) -> ModuleReport {
        let mut report = ModuleReport::default();
        for d in &m.decls {
            let name = qualified(&m.namespace, &d.name().text);
            let fp = fingerprint_decl(&self.engine, &m.namespace, d);
            let mut record = DeclRecord {
                fol_name: name.clone(),
                kernel: self.engine.decl_name(&m.namespace, &d.name().text),
                file: m.file.clone(),
                span: d.span,
                trace: Vec::new(),
                tactic_count: 0,
                fingerprint: fp,
                accepted: false,
                cached: false,
            };
            if let (DeclKind::Thm(t), Some(c)) = (&d.kind, cache.as_deref_mut()) {
                if let Some(text) = c.lookup(&name, fp) {
                    if self.replay_cached(&m.namespace, t, &text).is_ok() {
                        record.accepted = true;
                        record.cached = true;
                        record.tactic_count = t
                            .proof
                            .as_ref()
                            .map(|p| count_tactics(&p.tactics))
                            .unwrap_or(0);
                        report.cached.push(name.clone());
                        report.accepted.push(name.clone());
                        report
                            .tactic_counts
                            .insert(name.clone(), record.tactic_count);
                        self.note_fingerprints(&name, &record, d);
                        self.records.insert(name, record);
                        continue;
                    }
                }
            }
            let snapshot = self.engine.emitted.len();
            let result = self.check_decl(&m.namespace, d, &mut record);
            match result {
                Ok(()) => {
                    record.accepted = true;
                    if let DeclKind::Thm(_) = &d.kind {
                        report
                            .tactic_counts
                            .insert(name.clone(), record.tactic_count);
                        if let Some(c) = cache.as_deref_mut() {
                            let decls = self.engine.emitted[snapshot..].to_vec();
                            let text = fol_kernel::write_export(&self.engine.k.store, &decls);
                            c.store(&name, fp, text);
                        }
                    }
                    self.note_fingerprints(&name, &record, d);
                    report.accepted.push(name.clone());
                }
                Err(e) => report.errors.push(e),
            }
            self.records.insert(name, record);
        }
        report
    }

    /// Notes the fingerprints of the accepted declaration `d`.
    fn note_fingerprints(&mut self, name: &str, record: &DeclRecord, d: &Decl) {
        let globals = &mut self.engine.globals;
        globals
            .fingerprints
            .insert(name.to_string(), record.fingerprint);
        if matches!(d.kind, DeclKind::Fun(_) | DeclKind::Thm(_)) {
            let surface = fingerprint_surface(&mut self.engine, name, record.kernel);
            let surfaces = &mut self.engine.globals.surfaces;
            surfaces.insert(name.to_string(), surface);
        }
    }

    fn check_decl(
        &mut self,
        ns: &[String],
        d: &Decl,
        record: &mut DeclRecord,
    ) -> Result<(), ProofError> {
        let e = &mut self.engine;
        let dup = e.decl_name(ns, &d.name().text);
        if e.k.env.contains(dup) {
            return Err(ProofError {
                decl: d.name().text.clone(),
                span: d.name().span,
                kind: ProofErrorKind::Elaboration {
                    message: format!("`{}` is already declared", d.name().text),
                },
            });
        }
        e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
        match &d.kind {
            DeclKind::Type(t) => e.elab_type_decl(ns, t, d.span),
            DeclKind::Fun(f) => e.elab_fun_decl(ns, f, d.span),
            DeclKind::Log(l) => e.elab_log_decl(ns, l, d.span),
            DeclKind::Thm(t) => {
                let mut out = crate::decl::ThmOutcome::default();
                let r = e.elab_thm_decl(ns, t, d.span, &mut out);
                record.trace = out.trace;
                record.tactic_count = out.tactic_count;
                r
            }
        }
    }

    /// Binds a cached declaration to the source statement and kernel-checks its proof.
    fn replay_cached(&mut self, ns: &[String], t: &ThmDecl, text: &str) -> Result<(), String> {
        self.replay_cached_with(ns, t, |store| {
            let mut reader = fol_kernel::ExportReader::new(text);
            let mut decls = Vec::new();
            while let Some(item) = reader.next_declaration(store) {
                let (_, decl) = item.map_err(|e| e.to_string())?;
                decls.push(decl);
            }
            Ok(decls)
        })
        .map(|_| ())
    }

    fn replay_cached_binary(
        &mut self,
        ns: &[String],
        t: &ThmDecl,
        bytes: &[u8],
    ) -> Result<Declaration, String> {
        self.replay_cached_with(ns, t, |store| {
            fol_kernel::read_binary_export(store, bytes)
                .ok_or_else(|| "corrupt binary proof export".to_string())
        })
    }

    fn replay_cached_with(
        &mut self,
        ns: &[String],
        t: &ThmDecl,
        decode: impl FnOnce(&mut fol_kernel::Store) -> Result<Vec<Declaration>, String>,
    ) -> Result<Declaration, String> {
        let mark = self.engine.statement_checkpoint();
        let limits = kernel_limits(t.opts.lim.unwrap_or(DEFAULT_FUEL));
        let checked = self
            .prepare_cached_with(ns, t, decode, limits)
            .and_then(|(name, decl)| {
                self.engine
                    .add_decl(decl.clone(), limits)
                    .map_err(|e| e.to_string())?;
                Ok((name, decl))
            });
        let (expected, decl) = match checked {
            Ok(pair) => pair,
            Err(error) => {
                self.engine.discard_statement(mark);
                return Err(error);
            }
        };
        self.engine
            .globals
            .info
            .insert(expected, GlobalKind::Thm { axm: t.opts.axm });
        if t.opts.axm {
            self.engine.globals.user_axioms.insert(expected);
        }
        if t.opts.smp {
            self.engine.globals.smp.push(expected);
        }
        Ok(decl)
    }

    fn prepare_cached_with(
        &mut self,
        ns: &[String],
        t: &ThmDecl,
        decode: impl FnOnce(&mut fol_kernel::Store) -> Result<Vec<Declaration>, String>,
        limits: fol_kernel::Limits,
    ) -> Result<(NameId, Declaration), String> {
        if t.opts.axm != t.proof.is_none() {
            return Err("cache entry has an invalid source proof/axiom contract".to_string());
        }
        let statement = self
            .engine
            .elab_thm_statement(ns, t)
            .map_err(|e| e.to_string())?;
        let decls = decode(&mut self.engine.k.store)?;
        let expected = self.engine.decl_name(ns, &t.name.text);
        let [decl] = decls.as_slice() else {
            return Err("cache entry contains auxiliary or missing declarations".to_string());
        };
        let (name, level_params, ty) = match decl {
            Declaration::Theorem {
                name,
                level_params,
                ty,
                ..
            } if !t.opts.axm => (name, level_params, ty),
            Declaration::Axiom {
                name,
                level_params,
                ty,
            } if t.opts.axm => (name, level_params, ty),
            _ => return Err("cached declaration kind differs from source".to_string()),
        };
        if *name != expected || *level_params != statement.level_params {
            return Err("cached name or universe parameters differ from source".to_string());
        }
        let same_type = statement.ty == *ty
            || fol_kernel::TypeChecker::new(&mut self.engine.k.store, &self.engine.k.env, limits)
                .is_def_eq(statement.ty, *ty)
                .map_err(|e| e.to_string())?;
        if !same_type {
            return Err("cached theorem type differs from source".to_string());
        }
        Ok((expected, decl.clone()))
    }

    /// The goals before the tactic at byte `offset` inside `theorem`'s proof.
    pub fn goals_at(&self, theorem: &str, offset: u32) -> Option<Vec<GoalView>> {
        let record = self.records.get(theorem)?;
        Some(record.trace[record.step_at(offset)?].goals.clone())
    }

    /// Every axiom `theorem` depends on, transitively, by kernel name.
    pub fn axioms_of(&self, theorem: &str) -> Option<Vec<String>> {
        let r = self.records.get(theorem)?;
        Some(self.axioms_of_kernel(r.kernel))
    }

    pub fn axioms_of_kernel(&self, root: NameId) -> Vec<String> {
        self.render_axioms(self.axiom_names(vec![root], &FxMap::default()))
    }

    pub(crate) fn axioms_of_memoized(
        &self,
        theorem: &str,
        memo: &mut FxMap<NameId, Vec<NameId>>,
    ) -> Option<Vec<String>> {
        let root = self.records.get(theorem)?.kernel;
        let names = self.axiom_names(vec![root], memo);
        let rendered = self.render_axioms(names.iter().copied());
        memo.insert(root, names);
        Some(rendered)
    }

    fn render_axioms(&self, names: impl IntoIterator<Item = NameId>) -> Vec<String> {
        let mut out: Vec<_> = names
            .into_iter()
            .map(|name| crate::names::fol_path(&self.engine.k.store.render_name(name)))
            .collect();
        out.sort();
        out
    }

    fn axiom_names(&self, roots: Vec<NameId>, memo: &FxMap<NameId, Vec<NameId>>) -> Vec<NameId> {
        let k = &self.engine.k;
        let mut seen = FxSet::default();
        let mut stack = roots;
        let mut out = FxSet::default();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            if let Some(names) = memo.get(&n) {
                out.extend(names.iter().copied());
                continue;
            }
            let info = match k.env.find(n) {
                Some(i) => i,
                None => continue,
            };
            if matches!(info.kind, ConstantKind::Axiom) {
                out.insert(n);
            }
            self.mentioned_by(info, &mut stack);
        }
        out.into_iter().collect()
    }

    /// Adds what the type and the value of a declaration name.
    fn mentioned_by(&self, info: &ConstantInfo, names: &mut Vec<NameId>) {
        let mut exprs = vec![info.ty];
        match &info.kind {
            ConstantKind::Definition { value, .. }
            | ConstantKind::Theorem { value }
            | ConstantKind::Opaque { value } => exprs.push(*value),
            ConstantKind::Constructor(c) => names.push(c.induct),
            ConstantKind::Recursor(r) => {
                names.extend(r.all.iter().copied());
                exprs.extend(r.rules.iter().map(|rule| rule.rhs));
            }
            ConstantKind::Inductive(i) => names.extend(i.ctors.iter().copied()),
            _ => {}
        }
        for expr in exprs {
            self.names_in(expr, names);
        }
    }

    /// Whether an expression rests on an axiom.
    pub(crate) fn rests_on_axiom(&self, expr: ExprId) -> bool {
        let mut names = Vec::new();
        self.names_in(expr, &mut names);
        !self.axiom_names(names, &FxMap::default()).is_empty()
    }

    fn names_in(&self, expr: ExprId, names: &mut Vec<NameId>) {
        self.engine.k.store.find_expr(expr, &mut |store, part| {
            if let ExprKind::Const(name, _) = store.kind(part) {
                names.push(name);
            }
            false
        });
    }

    /// The contracts that a proof applies in full, outside of the proofs of
    /// other contracts, each with its arguments. The proof is about so many
    /// parameters.
    pub(crate) fn applied_contracts(&mut self, proof: ExprId, params: usize) -> Vec<Applied> {
        let mark = self.engine.statement_checkpoint();
        let (mut proof, mut locals) = (proof, Vec::new());
        while let ExprKind::Lam(_, bi, d, body) = self.engine.k.store.kind(proof) {
            if locals.len() == params {
                break;
            }
            let local = self.engine.mk_local("_p", d, bi);
            proof = self.engine.k.store.instantiate1(body, local);
            locals.push(local);
        }
        let applied = self.applied_in(proof, &locals);
        self.engine.discard_statement(mark);
        applied
    }

    fn applied_in(&self, proof: ExprId, params: &[ExprId]) -> Vec<Applied> {
        let k = &self.engine.k;
        let contracts: FxSet<NameId> = self.engine.globals.specs.values().copied().collect();
        let (mut applied, mut seen) = (Vec::new(), FxSet::default());
        let mut open = vec![proof];
        while let Some(expr) = open.pop() {
            k.store.find_expr(expr, &mut |store, part| {
                let (head, args) = store.app_args(part);
                let ExprKind::Const(name, _) = store.kind(head) else {
                    return false;
                };
                let info = k.env.find(name);
                if !contracts.contains(&name) {
                    let value = info.filter(|_| seen.insert(name));
                    open.extend(value.and_then(ConstantInfo::value));
                } else if info.is_some_and(|info| args.len() >= self.binders_of(info.ty)) {
                    let args = args.iter().map(|&arg| {
                        match params.iter().position(|&param| param == arg) {
                            Some(at) => ArgKind::Param(at),
                            None if store.has_loose_bvars(arg) || store.has_fvar(arg) => {
                                ArgKind::Other
                            }
                            None => ArgKind::Constant,
                        }
                    });
                    let args = args.collect();
                    applied.push(Applied {
                        contract: name,
                        args,
                    });
                }
                false
            });
        }
        applied
    }

    fn binders_of(&self, mut ty: ExprId) -> usize {
        let mut count = 0;
        while let ExprKind::Pi(_, _, _, rest) = self.engine.k.store.kind(ty) {
            (ty, count) = (rest, count + 1);
        }
        count
    }

    /// Every declaration this session sent to the kernel, as export text.
    pub fn export(&self) -> String {
        fol_kernel::write_export(&self.engine.k.store, &self.engine.emitted)
    }

    /// Re-checks every emitted declaration from scratch in a fresh kernel.
    pub fn recheck_fresh(&self) -> Result<usize, String> {
        let text = self.export();
        with_big_stack(move || {
            let (_, r) = fol_kernel::check_export(&text, kernel_limits(DEFAULT_FUEL));
            r.map(|rep| rep.declarations).map_err(|e| e.to_string())
        })
    }

    pub fn record(&self, name: &str) -> Option<&DeclRecord> {
        self.records.get(name)
    }
}

pub fn qualified(ns: &[String], name: &str) -> String {
    let mut s = ns.join("::");
    if !s.is_empty() {
        s.push_str("::");
    }
    s.push_str(name);
    s
}
