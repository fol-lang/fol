//! Sessions: a prelude-loaded engine that checks modules and answers queries.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use fol_kernel::hash::FxSet;
use fol_kernel::{ConstantKind, Declaration, ExprKind, NameId};

use crate::cache::{fingerprint_decl, VerdictCache};
use crate::decl::count_tactics;
use crate::engine::{kernel_limits, with_big_stack, Engine, GlobalKind, DEFAULT_FUEL};
use crate::error::{ProofError, ProofErrorKind};
use crate::pre::*;
use crate::tactic::{GoalView, TraceEntry};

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

#[derive(Clone)]
pub struct Session {
    pub engine: Engine,
    pub records: BTreeMap<String, DeclRecord>,
    /// Declarations of the prelude, before any module.
    pub prelude_len: usize,
}

static PRELUDE: OnceLock<Result<Session, String>> = OnceLock::new();

impl Session {
    /// A session with the prelude loaded (built once per process, then cloned).
    pub fn new() -> Result<Session, String> {
        let p = PRELUDE.get_or_init(|| with_big_stack(crate::prelude::build));
        p.clone()
    }

    pub fn empty() -> Session {
        Session {
            engine: Engine::new(),
            records: BTreeMap::new(),
            prelude_len: 0,
        }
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
                    let saved = self.engine.clone();
                    let replayed = self.replay_cached(&m.namespace, t, &text).is_ok();
                    if !replayed {
                        self.engine = saved;
                    } else {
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
                        self.engine.globals.fingerprints.insert(name.clone(), fp);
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
                    self.engine.globals.fingerprints.insert(name.clone(), fp);
                    report.accepted.push(name.clone());
                }
                Err(e) => report.errors.push(e),
            }
            self.records.insert(name, record);
        }
        report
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

    /// Re-adds a cached theorem from its exported declaration; the kernel re-checks it.
    fn replay_cached(&mut self, ns: &[String], t: &ThmDecl, text: &str) -> Result<(), String> {
        let mut reader = fol_kernel::ExportReader::new(text);
        let mut decls = Vec::new();
        while let Some(item) = reader.next_declaration(&mut self.engine.k.store) {
            let (_, decl) = item.map_err(|e| e.to_string())?;
            decls.push(decl);
        }
        let expected = self.engine.decl_name(ns, &t.name.text);
        if decls
            .iter()
            .filter_map(Declaration::name)
            .all(|n| n != expected)
        {
            return Err("cache entry does not declare the theorem".to_string());
        }
        for decl in decls {
            self.engine
                .add_decl(decl, kernel_limits(t.opts.lim.unwrap_or(DEFAULT_FUEL)))
                .map_err(|e| e.to_string())?;
        }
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
        Ok(())
    }

    /// The goals before the tactic at byte `offset` inside `theorem`'s proof.
    pub fn goals_at(&self, theorem: &str, offset: u32) -> Option<Vec<GoalView>> {
        let r = self.records.get(theorem)?;
        let mut best: Option<&TraceEntry> = None;
        for e in &r.trace {
            if e.span.contains(offset) {
                match best {
                    Some(b) if b.span.len() <= e.span.len() => {}
                    _ => best = Some(e),
                }
            }
        }
        if best.is_none() {
            best = r.trace.iter().find(|e| e.span.start >= offset);
        }
        if best.is_none() {
            best = r.trace.last();
        }
        best.map(|e| e.goals.clone())
    }

    /// Every axiom `theorem` depends on, transitively, by kernel name.
    pub fn axioms_of(&self, theorem: &str) -> Option<Vec<String>> {
        let r = self.records.get(theorem)?;
        Some(self.axioms_of_kernel(r.kernel))
    }

    pub fn axioms_of_kernel(&self, root: NameId) -> Vec<String> {
        let k = &self.engine.k;
        let mut seen = FxSet::default();
        let mut stack = vec![root];
        let mut out = Vec::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            let info = match k.env.find(n) {
                Some(i) => i,
                None => continue,
            };
            if matches!(info.kind, ConstantKind::Axiom) {
                out.push(crate::names::fol_path(&k.store.render_name(n)));
            }
            let mut exprs = vec![info.ty];
            match &info.kind {
                ConstantKind::Definition { value, .. }
                | ConstantKind::Theorem { value }
                | ConstantKind::Opaque { value } => exprs.push(*value),
                ConstantKind::Constructor(c) => stack.push(c.induct),
                ConstantKind::Recursor(r) => {
                    stack.extend(r.all.iter().copied());
                    exprs.extend(r.rules.iter().map(|rule| rule.rhs));
                }
                ConstantKind::Inductive(i) => stack.extend(i.ctors.iter().copied()),
                _ => {}
            }
            for e in exprs {
                k.store.find_expr(e, &mut |s, x| {
                    if let ExprKind::Const(c, _) = s.kind(x) {
                        stack.push(c);
                    }
                    false
                });
            }
        }
        out.sort();
        out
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
