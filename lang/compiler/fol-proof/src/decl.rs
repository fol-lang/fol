//! Elaboration of ghost declarations into kernel declarations.

use fol_kernel::{
    BinderInfo, Declaration, ExprId, ExprKind, Hints, InductiveDecl, InductiveType, KernelError,
    LevelId, NameId,
};

use crate::engine::{kernel_limits, Engine, Fail, GlobalKind, DEFAULT_FUEL};
use crate::error::{ProofError, ProofErrorKind};
use crate::matching::Clause;
use crate::names::kernel_path;
use crate::pre::*;
use crate::scope::{fail_at, Alias, At, LocalKind, Located, RecCtx, Scope, ER};
use crate::tactic::{TacError, TacState, TraceEntry};

/// A declaration's binders: generics, instance bounds, and value parameters.
pub struct Header {
    pub scope: Scope,
    pub binders: Vec<ExprId>,
    pub generics: Vec<ExprId>,
    pub values: Vec<ExprId>,
    pub level_params: Vec<NameId>,
}

/// What elaborating one theorem produced, for the session's records.
#[derive(Clone, Debug, Default)]
pub struct ThmOutcome {
    pub trace: Vec<TraceEntry>,
    pub tactic_count: usize,
}

pub(crate) struct ThmStatement {
    pub header: Header,
    pub prop: ExprId,
    pub level_params: Vec<NameId>,
    pub ty: ExprId,
}

fn level_param_name(i: usize) -> String {
    match i {
        0 => "u".to_string(),
        1 => "v".to_string(),
        2 => "w".to_string(),
        _ => format!("u_{i}"),
    }
}

pub fn count_tactics(ts: &[Tactic]) -> usize {
    ts.iter()
        .map(|t| {
            1 + t.arms.iter().map(|a| count_tactics(&a.body)).sum::<usize>()
                + t.args
                    .iter()
                    .map(|a| match &a.kind {
                        TacArgKind::Step { proof, .. } => count_tactics(proof),
                        _ => 0,
                    })
                    .sum::<usize>()
        })
        .sum()
}

impl Engine {
    pub fn decl_name(&mut self, ns: &[String], name: &str) -> NameId {
        let mut segs = ns.to_vec();
        segs.push(name.to_string());
        let k = kernel_path(&segs);
        self.k.store.name(&k)
    }

    pub fn elab_header(
        &mut self,
        ns: &[String],
        generics: &[Generic],
        params: &[Param],
    ) -> ER<Header> {
        self.elab_header_for(ns, generics, params, None)
    }

    pub fn elab_header_for(
        &mut self,
        ns: &[String],
        generics: &[Generic],
        params: &[Param],
        body: Option<&Term>,
    ) -> ER<Header> {
        let mut scope = Scope::new(ns);
        let mut binders = Vec::new();
        let mut gens = Vec::new();
        let mut values = Vec::new();
        let mut level_params = Vec::new();
        let mono = self.monomorphic_generics(&scope, generics, params, body);
        for (i, g) in generics.iter().enumerate() {
            let mut bounds = Vec::new();
            for b in &g.bounds {
                let (path, args): (&Path, &[Term]) = match &b.kind {
                    TermKind::Name(p) => (p, &[]),
                    TermKind::Inst { func, args } => match &func.kind {
                        TermKind::Name(p) => (p, args),
                        _ => return fail_at(b.span, "a bound names a standard"),
                    },
                    _ => return fail_at(b.span, "a bound names a standard"),
                };
                let std = if path.is_single() && path.last() == "eq" {
                    Some(self.k.store.name("eqs"))
                } else {
                    self.resolve_global(&scope, path)
                };
                let levels = std.and_then(|n| {
                    let c = self.find(n)?;
                    c.as_inductive()?;
                    Some(c.level_params.len())
                });
                match (std, levels) {
                    (Some(n), Some(k)) => bounds.push((n, k, args, path.span)),
                    _ => {
                        return fail_at(path.span, format!("unknown standard `{}`", path.joined()))
                    }
                }
            }
            let sort = if bounds.iter().any(|b| b.1 == 0) || mono.contains(&g.name.text) {
                let one = self.k.store.wk.one;
                self.k.store.mk_sort(one)
            } else {
                let lp = self.k.store.name(&level_param_name(i));
                level_params.push(lp);
                let l = self.k.store.level_param(lp);
                let sl = self.k.store.level_succ(l);
                self.k.store.mk_sort(sl)
            };
            let x = self.mk_local(&g.name.text, sort, BinderInfo::Implicit);
            scope.push(x, &g.name.text, sort, LocalKind::Generic);
            binders.push(x);
            gens.push(x);
            for (std, nlevels, args, span) in bounds {
                let level = self.type_level(x).at(span)?;
                let levels = vec![level; nlevels];
                let c = self.cnst(std, &levels);
                let class = self.globals.classes.get(&std).cloned();
                let self_typed = class.as_ref().is_some_and(|k| k.self_typed);
                let mut targs = vec![x];
                for a in args {
                    let t = self.elab_type(&mut scope, a)?;
                    if !self_typed {
                        targs.push(t);
                    } else if !self.unify(t, x).at(a.span)? {
                        let shown = self.show(t);
                        return fail_at(
                            a.span,
                            format!("the standard's parameter is the bounded type, not `{shown}`"),
                        );
                    }
                }
                let ity = self.app(c, &targs);
                let name = format!("inst_{}", g.name.text);
                let ix = self.mk_local(&name, ity, BinderInfo::InstImplicit);
                scope.push(ix, &name, ity, LocalKind::Inst);
                binders.push(ix);
                let routines = class.map(|k| k.routines).unwrap_or_default();
                for m in routines {
                    let proj = self.k.store.name_append(std, &m);
                    let f = self.cnst(proj, &[]);
                    let mut fargs = targs.clone();
                    fargs.push(ix);
                    let func = self.app(f, &fargs);
                    scope.methods.push(crate::scope::Method {
                        ty: x,
                        name: m,
                        func,
                    });
                }
            }
        }
        for p in params {
            let ty = self.elab_type(&mut scope, &p.ty)?;
            let ty = self.instantiate(ty);
            let x = self.mk_local(&p.name.text, ty, BinderInfo::Default);
            scope.push(x, &p.name.text, ty, LocalKind::Param);
            binders.push(x);
            values.push(x);
        }
        Ok(Header {
            scope,
            binders,
            generics: gens,
            values,
            level_params,
        })
    }

    /// The generics the parameter types pass to a type constructor without
    /// universe parameters (`T` in `Box[T]`), or any generic in a theorem whose
    /// statement references a reflected exec routine (all exec types live in `Type`).
    fn monomorphic_generics(
        &mut self,
        sc: &Scope,
        generics: &[Generic],
        params: &[Param],
        body: Option<&Term>,
    ) -> std::collections::BTreeSet<String> {
        let names: std::collections::BTreeSet<String> =
            generics.iter().map(|g| g.name.text.clone()).collect();
        let mut out = std::collections::BTreeSet::new();
        if let Some(term) = body {
            if !names.is_empty() && self.mentions_exec_routine(sc, term) {
                return names;
            }
        }
        let mut stack: Vec<&Term> = params.iter().map(|p| &p.ty).collect();
        while let Some(t) = stack.pop() {
            let TermKind::Inst { func, args } = &t.kind else {
                continue;
            };
            stack.extend(args.iter());
            let TermKind::Name(p) = &func.kind else {
                continue;
            };
            let monomorphic = self
                .resolve_global(sc, p)
                .and_then(|n| self.find(n))
                .is_some_and(|c| c.level_params.is_empty());
            if !monomorphic {
                continue;
            }
            let mut sub: Vec<&Term> = args.iter().collect();
            while let Some(a) = sub.pop() {
                match &a.kind {
                    TermKind::Name(q) if q.is_single() && names.contains(q.last()) => {
                        out.insert(q.last().to_string());
                    }
                    TermKind::Inst { args: iargs, .. } => sub.extend(iargs.iter()),
                    _ => {}
                }
            }
        }
        out
    }

    /// True when `term` mentions a reflected exec routine (a monomorphic global
    /// whose return type is `out _ _`).
    fn mentions_exec_routine(&mut self, sc: &Scope, term: &Term) -> bool {
        let mut paths = Vec::new();
        crate::cache::collect_paths(term, &mut paths);
        let out_name = self.k.store.name("out");
        let one = self.k.store.wk.one;
        let sort1 = self.k.store.mk_sort(one);
        for raw in paths {
            let segs: Vec<String> = raw.split("::").map(str::to_string).collect();
            let path = Path {
                segments: segs,
                span: Span::default(),
            };
            let Some(n) = self.resolve_global(sc, &path) else {
                continue;
            };
            let Some(c) = self.find(n) else {
                continue;
            };
            if !c.level_params.is_empty() {
                continue;
            }
            if matches!(
                self.k.store.kind(c.ty),
                ExprKind::Pi(_, BinderInfo::Implicit, dom, _) if dom == sort1
            ) {
                return true;
            }
            let mut ty = c.ty;
            while let ExprKind::Pi(_, _, _, body) = self.k.store.kind(ty) {
                ty = body;
            }
            let (hd, _) = self.k.store.app_args(ty);
            if self.k.store.const_name(hd) == Some(out_name) {
                return true;
            }
        }
        false
    }

    pub(crate) fn kernel_err(&self, decl: &str, span: Span, e: KernelError) -> ProofError {
        let positivity = matches!(
            e,
            KernelError::NonPositive { .. }
                | KernelError::CtorUniverseTooBig { .. }
                | KernelError::InvalidOccurrence { .. }
                | KernelError::MutualUniverseMismatch { .. }
        );
        let kind = if positivity {
            ProofErrorKind::Positivity {
                message: e.to_string(),
            }
        } else {
            ProofErrorKind::KernelRejected {
                message: e.to_string(),
            }
        };
        ProofError {
            decl: decl.to_string(),
            span,
            kind,
        }
    }

    pub(crate) fn elab_err(&mut self, decl: &str, l: Located) -> ProofError {
        let kind = match l.fail {
            Fail::Fuel(what) => ProofErrorKind::FuelExhausted {
                what: what.to_string(),
                goals: Vec::new(),
            },
            Fail::Msg(m) => ProofErrorKind::Elaboration { message: m },
            Fail::Kernel(e) => ProofErrorKind::Elaboration {
                message: format!("ill-typed term: {e}"),
            },
        };
        ProofError {
            decl: decl.to_string(),
            span: l.span,
            kind,
        }
    }

    /// Instantiates and checks that no metavariable is left in `e`.
    pub(crate) fn finish_term(&mut self, e: ExprId, what: &str, span: Span) -> ER<ExprId> {
        let e = self.instantiate(e);
        if !self.meta.unassigned_mvars(&self.k.store, e).is_empty() {
            return fail_at(span, format!("could not infer every part of the {what}"));
        }
        Ok(e)
    }

    /// Replaces unassigned level metavariables: in a type they become new
    /// level parameters, elsewhere `0`.
    pub(crate) fn generalize_levels(
        &mut self,
        e: ExprId,
        lps: &mut Vec<NameId>,
        as_params: bool,
    ) -> ExprId {
        let ms = self.meta.unassigned_levels(&self.k.store, e);
        if ms.is_empty() {
            return e;
        }
        let mut vals: Vec<LevelId> = Vec::new();
        for _ in &ms {
            if as_params {
                let n = self.k.store.name(&level_param_name(lps.len()));
                lps.push(n);
                vals.push(self.k.store.level_param(n));
            } else {
                vals.push(self.k.store.level_zero());
            }
        }
        self.k.store.instantiate_level_params(e, &ms, &vals)
    }

    // ------------------------------------------------------------------ typ

    pub fn elab_type_decl(
        &mut self,
        ns: &[String],
        d: &TypeDecl,
        span: Span,
    ) -> Result<(), ProofError> {
        let dname = d.name.text.clone();
        let iname = self.decl_name(ns, &dname);
        let header = self
            .elab_header(ns, &d.generics, &[])
            .map_err(|l| self.elab_err(&dname, l))?;
        let mut sc = header.scope;
        let lps = header.level_params.clone();
        let levels: Vec<LevelId> = lps.iter().map(|&p| self.k.store.level_param(p)).collect();
        let r = self.fresh_level();
        let rsort = self.k.store.mk_sort(r);
        let tmp_ty = self.k.store.mk_pi_fvars(&header.generics, rsort);
        let tmp_ty = self.explicit_pis(tmp_ty);
        let tmp = self.mk_local(&dname, tmp_ty, BinderInfo::Default);
        sc.push(tmp, &dname, tmp_ty, LocalKind::Param);
        let ctor_specs: Vec<(String, Vec<Param>)> = match &d.body {
            TypeBody::Ent(cs) => cs
                .iter()
                .map(|c| (c.name.text.clone(), c.fields.clone()))
                .collect(),
            TypeBody::Rec(fs) => vec![("mk".to_string(), fs.clone())],
        };
        let self_app = self.app(tmp, &header.generics);
        let mut ctor_tys = Vec::new();
        let mut field_names = Vec::new();
        let mut field_levels: Vec<LevelId> = Vec::new();
        for (cname, fields) in &ctor_specs {
            let marks = sc.marks();
            let mut fvs = Vec::new();
            let mut names = Vec::new();
            for f in fields {
                let ty = self
                    .elab_type(&mut sc, &f.ty)
                    .map_err(|l| self.elab_err(&dname, l))?;
                let ty = self.instantiate(ty);
                if !self.mentions(ty, tmp) {
                    let l = self.sort_level(ty).map_err(|e| {
                        self.elab_err(
                            &dname,
                            Located {
                                span: f.ty.span,
                                fail: e,
                            },
                        )
                    })?;
                    field_levels.push(l);
                }
                let x = self.mk_local(&f.name.text, ty, BinderInfo::Default);
                sc.push(x, &f.name.text, ty, LocalKind::Param);
                fvs.push(x);
                names.push(f.name.text.clone());
            }
            sc.truncate(marks.0, marks.1);
            let body = self.k.store.mk_pi_fvars(&fvs, self_app);
            let full = self.k.store.mk_pi_fvars(&header.generics, body);
            ctor_tys.push((cname.clone(), full));
            field_names.push(names);
        }
        let mut rl = self.k.store.wk.one;
        for l in field_levels {
            let l = self.instantiate_level(l);
            rl = self.k.store.level_max(rl, l);
        }
        let rl = self.k.store.level_normalize(rl);
        let rsort2 = self.k.store.mk_sort(rl);
        let ity = {
            let t = self.k.store.mk_pi_fvars(&header.generics, rsort2);
            self.explicit_pis(t)
        };
        let ic = self.cnst(iname, &levels);
        let mut ctors = Vec::new();
        let mut ctor_names = Vec::new();
        for (cname, ty) in ctor_tys {
            let ty = self.instantiate(ty);
            let ty = self.replace_local_with(ty, tmp, ic);
            let ty = self.instantiate_level_mvar_with(ty, r, rl);
            let cn = self.k.store.name_append(iname, &cname);
            ctors.push((cn, ty));
            ctor_names.push(cn);
        }
        let decl = Declaration::Inductive(InductiveDecl {
            level_params: lps,
            num_params: header.generics.len() as u32,
            types: vec![InductiveType {
                name: iname,
                ty: ity,
                ctors,
            }],
        });
        self.add_decl(decl, kernel_limits(DEFAULT_FUEL))
            .map_err(|e| self.kernel_err(&dname, span, e))?;
        let structure = matches!(d.body, TypeBody::Rec(_));
        self.globals.info.insert(
            iname,
            GlobalKind::Type {
                ctors: ctor_names,
                fields: field_names,
                structure,
            },
        );
        self.add_no_confusion(iname)
            .map_err(|e| self.kernel_err(&dname, span, e))?;
        Ok(())
    }

    /// Makes every Pi binder of `e` explicit.
    fn explicit_pis(&mut self, e: ExprId) -> ExprId {
        match self.k.store.kind(e) {
            ExprKind::Pi(n, _, d, b) => {
                let b2 = self.explicit_pis(b);
                self.k.store.mk_pi(n, BinderInfo::Default, d, b2)
            }
            _ => e,
        }
    }

    pub fn replace_local_with(&mut self, e: ExprId, local: ExprId, with: ExprId) -> ExprId {
        self.k
            .store
            .replace(e, &mut |_, x, _| (x == local).then_some(with))
    }

    fn apply_subst(&mut self, subst: &[(ExprId, ExprId)], e: ExprId) -> ExprId {
        let mut r = e;
        for &(x, v) in subst {
            r = self.replace_local_with(r, x, v);
        }
        r
    }

    fn instantiate_level_mvar_with(&mut self, e: ExprId, mvar: LevelId, value: LevelId) -> ExprId {
        let n = match self.k.store.level_kind(mvar) {
            fol_kernel::LevelKind::Param(n) => n,
            _ => return e,
        };
        if let Some(i) = self.meta.level_mvar(n) {
            if self.meta.level_value(i).is_none() {
                self.meta.assign_level(i, value);
            }
        }
        self.instantiate(e)
    }

    // ------------------------------------------------------------------ log

    pub fn elab_log_decl(
        &mut self,
        ns: &[String],
        d: &LogDecl,
        span: Span,
    ) -> Result<(), ProofError> {
        let dname = d.name.text.clone();
        let iname = self.decl_name(ns, &dname);
        let header = self
            .elab_header(ns, &d.generics, &d.params)
            .map_err(|l| self.elab_err(&dname, l))?;
        let mut sc = header.scope;
        let prop = self.prop();
        let tmp_ty = self.k.store.mk_pi_fvars(&header.values, prop);
        let tmp_ty = self.instantiate(tmp_ty);
        let tmp = self.mk_local(&dname, tmp_ty, BinderInfo::Default);
        sc.push(tmp, &dname, tmp_ty, LocalKind::Param);
        let nv = header.values.len();
        struct Shaped {
            label: String,
            exi: Vec<ExprId>,
            pinned: Vec<Option<ExprId>>,
            hyps: Vec<ExprId>,
        }
        let mut shaped = Vec::new();
        let mut index = vec![false; nv];
        for c in &d.clauses {
            let p = self
                .elab_prop(&mut sc, &c.prop)
                .map_err(|l| self.elab_err(&dname, l))?;
            let p = self.instantiate(p);
            let (exi, body) = self.strip_exists(p);
            let conj = self.split_and(body);
            let mut pinned: Vec<Option<ExprId>> = vec![None; nv];
            let mut hyps = Vec::new();
            for q in conj {
                let mut used = false;
                if let Some((_, a, b)) = self.match_eq(q) {
                    for (i, &v) in header.values.iter().enumerate() {
                        if pinned[i].is_some() {
                            continue;
                        }
                        if a == v && !self.mentions(b, v) && !self.mentions(b, tmp) {
                            pinned[i] = Some(b);
                            used = true;
                            break;
                        }
                        if b == v && !self.mentions(a, v) && !self.mentions(a, tmp) {
                            pinned[i] = Some(a);
                            used = true;
                            break;
                        }
                    }
                }
                if !used {
                    hyps.push(q);
                }
            }
            for (i, p) in pinned.iter().enumerate() {
                if p.is_some() {
                    index[i] = true;
                }
            }
            for &h in &hyps {
                self.recursive_args(h, tmp, &header.values, &mut index);
            }
            shaped.push(Shaped {
                label: c.label.text.clone(),
                exi,
                pinned,
                hyps,
            });
        }
        let first_index = index.iter().position(|&b| b).unwrap_or(nv);
        let indices = header.values[first_index..].to_vec();
        let lps = header.level_params.clone();
        let levels: Vec<LevelId> = lps.iter().map(|&p| self.k.store.level_param(p)).collect();
        let ic = self.cnst(iname, &levels);
        let fixed: Vec<ExprId> = header
            .binders
            .iter()
            .copied()
            .filter(|b| !indices.contains(b))
            .collect();
        let mut ctors = Vec::new();
        let mut ctor_names = Vec::new();
        for s in shaped {
            let mut subst: Vec<(ExprId, ExprId)> = Vec::new();
            for (i, p) in s.pinned.iter().enumerate() {
                if let Some(v) = p {
                    subst.push((header.values[i], *v));
                }
            }
            let mut fields: Vec<ExprId> = Vec::new();
            for (k, &ix) in indices.iter().enumerate() {
                if s.pinned[first_index + k].is_none() {
                    fields.push(ix);
                }
            }
            for &x in &s.exi {
                let ty = self.local_type(x).unwrap_or(x);
                let ty2 = self.apply_subst(&subst, ty);
                if ty2 != ty {
                    let n = self.local_name(x);
                    let x2 = self.mk_local(&n, ty2, BinderInfo::Default);
                    subst.push((x, x2));
                    fields.push(x2);
                } else {
                    fields.push(x);
                }
            }
            let mut hyp_locals = Vec::new();
            for (j, &h) in s.hyps.iter().enumerate() {
                let ty = self.apply_subst(&subst, h);
                let name = if j == 0 {
                    "h".to_string()
                } else {
                    format!("h_{j}")
                };
                hyp_locals.push(self.mk_local(&name, ty, BinderInfo::Default));
            }
            let result_args: Vec<ExprId> = header
                .values
                .iter()
                .enumerate()
                .map(|(i, &v)| match s.pinned[i] {
                    Some(p) => p,
                    None => v,
                })
                .collect();
            let result_args: Vec<ExprId> = result_args
                .into_iter()
                .map(|e| self.apply_subst(&subst, e))
                .collect();
            let result = {
                let a = self.app(ic, &header.generics);
                self.app(a, &result_args)
            };
            let mut all = fields.clone();
            all.extend(hyp_locals);
            let body = self.k.store.mk_pi_fvars(&all, result);
            let full = self.implicit_pis(&fixed, body);
            let full = self.instantiate(full);
            let tmp_c = {
                let a = self.app(ic, &header.generics);
                let body = self.app(a, &header.values);
                self.k.store.mk_lambda_fvars(&header.values, body)
            };
            let full = self.replace_tmp_app(full, tmp, tmp_c);
            let cn = self.k.store.name_append(iname, &s.label);
            ctors.push((cn, full));
            ctor_names.push(cn);
        }
        let ity = {
            let t = self.k.store.mk_pi_fvars(&indices, prop);
            let t = self.k.store.mk_pi_fvars(&fixed, t);
            self.explicit_pis(t)
        };
        let decl = Declaration::Inductive(InductiveDecl {
            level_params: lps,
            num_params: fixed.len() as u32,
            types: vec![InductiveType {
                name: iname,
                ty: ity,
                ctors,
            }],
        });
        self.add_decl(decl, kernel_limits(DEFAULT_FUEL))
            .map_err(|e| self.kernel_err(&dname, span, e))?;
        self.globals
            .info
            .insert(iname, GlobalKind::Log { ctors: ctor_names });
        Ok(())
    }

    /// Binds `fixed` as implicit binders around `body`.
    fn implicit_pis(&mut self, fixed: &[ExprId], body: ExprId) -> ExprId {
        let t = self.k.store.mk_pi_fvars(fixed, body);
        let mut n = fixed.len();
        self.implicit_prefix(t, &mut n)
    }

    fn implicit_prefix(&mut self, e: ExprId, n: &mut usize) -> ExprId {
        if *n == 0 {
            return e;
        }
        match self.k.store.kind(e) {
            ExprKind::Pi(nm, bi, d, b) => {
                *n -= 1;
                let b2 = self.implicit_prefix(b, n);
                let bi2 = if bi == BinderInfo::InstImplicit {
                    bi
                } else {
                    BinderInfo::Implicit
                };
                self.k.store.mk_pi(nm, bi2, d, b2)
            }
            _ => e,
        }
    }

    /// `tmp a1 .. an` becomes the inductive applied; β-reduced.
    fn replace_tmp_app(&mut self, e: ExprId, tmp: ExprId, with: ExprId) -> ExprId {
        let r = self.replace_local_with(e, tmp, with);
        self.head_beta_deep(r)
    }

    /// Marks value-parameter positions a recursive occurrence does not pass through unchanged.
    fn recursive_args(&mut self, e: ExprId, tmp: ExprId, values: &[ExprId], index: &mut [bool]) {
        let mut apps = Vec::new();
        self.k.store.find_expr(e, &mut |s, x| {
            if s.app_fn(x) == tmp {
                apps.push(x);
            }
            false
        });
        for a in apps {
            let (_, args) = self.k.store.app_args(a);
            for (i, &arg) in args.iter().enumerate() {
                if i < values.len() && arg != values[i] {
                    index[i] = true;
                }
            }
        }
    }

    /// `exi x: T, P` peeled into fresh locals and the body.
    fn strip_exists(&mut self, p: ExprId) -> (Vec<ExprId>, ExprId) {
        let mut xs = Vec::new();
        let mut cur = p;
        loop {
            let exists = self.n.exists;
            match self.match_app(cur, exists, 2) {
                Some(a) => match self.k.store.kind(a[1]) {
                    ExprKind::Lam(n, _, d, b) => {
                        let nm = self.k.store.render_name(n);
                        let x = self.mk_local(&nm, d, BinderInfo::Default);
                        xs.push(x);
                        cur = self.k.store.instantiate1(b, x);
                    }
                    _ => break,
                },
                None => break,
            }
        }
        (xs, cur)
    }

    fn split_and(&mut self, p: ExprId) -> Vec<ExprId> {
        let and = self.n.and;
        match self.match_app(p, and, 2) {
            Some(a) => {
                let mut l = self.split_and(a[0]);
                l.extend(self.split_and(a[1]));
                l
            }
            None => vec![p],
        }
    }

    // ------------------------------------------------------------------ fun

    pub fn elab_fun_decl(
        &mut self,
        ns: &[String],
        d: &FunDecl,
        span: Span,
    ) -> Result<(), ProofError> {
        let dname = d.name.text.clone();
        let fname = self.decl_name(ns, &dname);
        if let Some(m) = &d.dec {
            let structural = matches!(&d.body.kind, TermKind::When { scrutinee, .. }
                if matches!(&scrutinee.kind, TermKind::Name(p) if p.is_single()
                    && d.params.iter().any(|q| q.name.text == p.last())));
            if structural {
                let saved = self.clone();
                let plain = FunDecl {
                    dec: None,
                    ..d.clone()
                };
                if self.elab_fun_decl(ns, &plain, span).is_ok() {
                    return Ok(());
                }
                *self = saved;
            }
            return self.elab_wf_fun_decl(ns, d, m, span);
        }
        let header = self
            .elab_header(ns, &d.generics, &d.params)
            .map_err(|l| self.elab_err(&dname, l))?;
        let mut sc = header.scope;
        let ret = self
            .elab_type(&mut sc, &d.ret)
            .map_err(|l| self.elab_err(&dname, l))?;
        let recursive = mentions_name(&d.body, &dname);
        let top_when = match &d.body.kind {
            TermKind::When { scrutinee, arms } => match &scrutinee.kind {
                TermKind::Name(p) if p.is_single() => d
                    .params
                    .iter()
                    .position(|q| q.name.text == p.last())
                    .map(|k| (k, arms.clone())),
                _ => None,
            },
            _ => None,
        };
        let body = if recursive {
            let (k, arms) = match &top_when {
                Some(x) => x.clone(),
                None => {
                    return Err(ProofError {
                        decl: dname,
                        span: d.body.span,
                        kind: ProofErrorKind::Elaboration {
                            message: "a recursive `fun[gho]` must start with `when` on a parameter (structural recursion)".to_string(),
                        },
                    })
                }
            };
            self.compile_structural(&mut sc, &header.values, &dname, k, &arms, ret, d.body.span)
                .map_err(|l| self.elab_err(&dname, l))?
        } else {
            self.elab_against(&mut sc, &d.body, ret)
                .map_err(|l| self.elab_err(&dname, l))?
        };
        let body = self
            .finish_term(body, "definition", d.body.span)
            .map_err(|l| self.elab_err(&dname, l))?;
        let ret = self.instantiate(ret);
        let mut lps = header.level_params.clone();
        let ty = self.k.store.mk_pi_fvars(&header.binders, ret);
        let ty = self.generalize_levels(ty, &mut lps, true);
        let value = self.k.store.mk_lambda_fvars(&header.binders, body);
        let value = self.generalize_levels(value, &mut lps, false);
        let h = self.height_of(value);
        let decl = Declaration::Definition {
            name: fname,
            level_params: lps.clone(),
            ty,
            value,
            hints: Hints::Regular(h),
        };
        self.add_decl(decl, kernel_limits(DEFAULT_FUEL))
            .map_err(|e| self.kernel_err(&dname, span, e))?;
        let eqns = self.equation_lemmas(ns, d, fname, top_when.as_ref().map(|x| x.0), span)?;
        self.globals
            .info
            .insert(fname, GlobalKind::Fun { eqns, recursive });
        Ok(())
    }

    /// Structural recursion on value parameter `k`, through `I.rec`.
    #[allow(clippy::too_many_arguments)]
    fn compile_structural(
        &mut self,
        sc: &mut Scope,
        values: &[ExprId],
        fname: &str,
        k: usize,
        arms: &[WhenArm],
        ret: ExprId,
        span: Span,
    ) -> ER<ExprId> {
        let x = values[k];
        let xty = self.infer(x).at(span)?;
        let (induct, ilevels, iargs) = match self.inductive_head(xty).at(span)? {
            Some(h) => h,
            None => return fail_at(span, "structural recursion needs an inductive parameter"),
        };
        let info = match self.find(induct).and_then(|c| c.as_inductive()) {
            Some(i) => i.clone(),
            None => return fail_at(span, "not an inductive type"),
        };
        if info.num_indices != 0 {
            return fail_at(
                span,
                "structural recursion over an indexed family is not supported",
            );
        }
        let params = iargs[..info.num_params as usize].to_vec();
        let others: Vec<ExprId> = values
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != k)
            .map(|(_, &v)| v)
            .collect();
        let other_names: Vec<String> = others.iter().map(|&o| self.local_name(o)).collect();
        let pi = self.k.store.mk_pi_fvars(&others, ret);
        let pi = self.instantiate(pi);
        let motive = self.k.store.mk_lambda_fvars(&[x], pi);
        let level = self.sort_level(pi).at(span)?;
        let shape = self
            .rec_shape(induct, &ilevels, &params, motive, level)
            .at(span)?;
        let xname = self.local_name(x);
        let mut minors = Vec::new();
        for (ctor, nf, minor_ty) in shape.minors.clone() {
            let recs = self.ctor_rec_fields(ctor);
            let nrec = recs.iter().filter(|r| **r).count();
            let short = self.k.store.name_last_str(ctor).unwrap_or("").to_string();
            let mut nm: Vec<String> = arm_field_names(arms, &short, nf);
            nm.extend((0..nrec).map(|_| "_ih".to_string()));
            let (locals, bty) = self.open_pis(minor_ty, nf + nrec, &nm).at(span)?;
            let (os, rty) = self.open_pis(bty, others.len(), &other_names).at(span)?;
            let fields = locals[..nf].to_vec();
            let ih_locals = locals[nf..].to_vec();
            let mut ihs = Vec::new();
            let mut j = 0;
            for (i, r) in recs.iter().enumerate() {
                if *r {
                    ihs.push((fields[i], ih_locals[j]));
                    j += 1;
                }
            }
            let marks = sc.marks();
            for &l in locals.iter().chain(os.iter()) {
                let ty = self.local_type(l).unwrap_or(l);
                sc.push(l, "", ty, LocalKind::Hidden);
            }
            for (&o, n) in os.iter().zip(other_names.iter()) {
                sc.aliases.push(Alias {
                    name: n.clone(),
                    value: o,
                });
            }
            let cc = self.cnst(ctor, &ilevels);
            let capp = {
                let a = self.app(cc, &params);
                self.app(a, &fields)
            };
            sc.aliases.push(Alias {
                name: xname.clone(),
                value: capp,
            });
            let saved = sc.rec.take();
            sc.rec = Some(RecCtx {
                fname: fname.to_string(),
                major: k,
                nparams: values.len(),
                ihs,
            });
            let short = self.k.store.name_last_str(ctor).unwrap_or("").to_string();
            let clauses = self.clauses_for_ctor(arms, &short, induct, nf, capp);
            let r = match clauses {
                Ok(cl) => self.compile_match(sc, &fields, cl, rty, span),
                Err(e) => Err(e),
            };
            sc.rec = saved;
            sc.truncate(marks.0, marks.1);
            let body = r?;
            let mut all = locals.clone();
            all.extend(os);
            minors.push(self.k.store.mk_lambda_fvars(&all, body));
        }
        let head = self.app(shape.head, &minors);
        let app = self.app(head, &[x]);
        Ok(self.app(app, &others))
    }

    /// The `when` arms that match constructor `ctor`, as clauses over its fields.
    fn clauses_for_ctor<'t>(
        &mut self,
        arms: &'t [WhenArm],
        ctor: &str,
        induct: NameId,
        nf: usize,
        capp: ExprId,
    ) -> ER<Vec<Clause<'t>>> {
        let mut out = Vec::new();
        for a in arms {
            match &a.pat.kind {
                PatternKind::Ctor { path, args } => {
                    if self.pattern_ctor(path, induct).is_none() {
                        let tn = self.render_name(induct);
                        return fail_at(
                            a.pat.span,
                            format!("`{}` is not a constructor of `{tn}`", path.joined()),
                        );
                    }
                    if path.last() == ctor {
                        if args.len() != nf {
                            return fail_at(a.pat.span, format!("`{ctor}` has {nf} field(s)"));
                        }
                        out.push(Clause {
                            pats: args.clone(),
                            body: &a.body,
                            binds: Vec::new(),
                        });
                    }
                }
                PatternKind::Name(id) => {
                    let c = self.k.store.name_append(induct, &id.text);
                    if self.find(c).and_then(|i| i.as_constructor()).is_some() {
                        if id.text == ctor {
                            out.push(Clause {
                                pats: vec![
                                    Pattern {
                                        kind: PatternKind::Wild,
                                        span: a.pat.span
                                    };
                                    nf
                                ],
                                body: &a.body,
                                binds: Vec::new(),
                            });
                        }
                    } else {
                        out.push(Clause {
                            pats: vec![
                                Pattern {
                                    kind: PatternKind::Wild,
                                    span: a.pat.span
                                };
                                nf
                            ],
                            body: &a.body,
                            binds: vec![(id.text.clone(), capp)],
                        });
                    }
                }
                PatternKind::Num(s) if induct == self.n.nat => {
                    let is_zero = s.trim_start_matches('0').is_empty();
                    if (is_zero && ctor == "zero") || (!is_zero && ctor == "succ") {
                        let pats = if is_zero {
                            Vec::new()
                        } else {
                            let v = fol_kernel::Nat::parse_decimal(s)
                                .unwrap_or_else(fol_kernel::Nat::zero);
                            vec![Pattern {
                                kind: PatternKind::Num(v.pred().to_string()),
                                span: a.pat.span,
                            }]
                        };
                        out.push(Clause {
                            pats,
                            body: &a.body,
                            binds: Vec::new(),
                        });
                    }
                }
                _ => out.push(Clause {
                    pats: vec![
                        Pattern {
                            kind: PatternKind::Wild,
                            span: a.pat.span
                        };
                        nf
                    ],
                    body: &a.body,
                    binds: Vec::new(),
                }),
            }
        }
        Ok(out)
    }

    /// `f.eq_<ctor>` per top-level arm, or `f.eq_def`; each proved by `rfl`.
    fn equation_lemmas(
        &mut self,
        ns: &[String],
        d: &FunDecl,
        fname: NameId,
        top: Option<usize>,
        span: Span,
    ) -> Result<Vec<NameId>, ProofError> {
        let dname = d.name.text.clone();
        let header = self
            .elab_header(ns, &d.generics, &d.params)
            .map_err(|l| self.elab_err(&dname, l))?;
        let mut sc = header.scope;
        let ret = self
            .elab_type(&mut sc, &d.ret)
            .map_err(|l| self.elab_err(&dname, l))?;
        let lps = header.level_params.clone();
        let levels: Vec<LevelId> = lps.iter().map(|&p| self.k.store.level_param(p)).collect();
        let fc = self.cnst(fname, &levels);
        let mut out = Vec::new();
        let arms = match (&d.body.kind, top) {
            (TermKind::When { arms, .. }, Some(k)) => Some((arms.clone(), k)),
            _ => None,
        };
        let mut lemma = |me: &mut Engine,
                         binders: Vec<ExprId>,
                         args: Vec<ExprId>,
                         rhs: ExprId,
                         suffix: &str|
         -> Result<(), ProofError> {
            let lhs = {
                let a = me.app(
                    fc,
                    &header.binders[..header.binders.len() - header.values.len()],
                );
                me.app(a, &args)
            };
            let rty = me.instantiate(ret);
            let stmt = me
                .mk_eq(rty, lhs, rhs)
                .map_err(|e| me.elab_err(&dname, Located { span, fail: e }))?;
            let proof = me
                .mk_refl(rty, lhs)
                .map_err(|e| me.elab_err(&dname, Located { span, fail: e }))?;
            let ty = me.k.store.mk_pi_fvars(&binders, stmt);
            let ty = me.instantiate(ty);
            let value = me.k.store.mk_lambda_fvars(&binders, proof);
            let value = me.instantiate(value);
            let name = me.k.store.name_append(fname, suffix);
            let decl = Declaration::Theorem {
                name,
                level_params: lps.clone(),
                ty,
                value,
            };
            me.add_decl(decl, kernel_limits(DEFAULT_FUEL))
                .map_err(|e| me.kernel_err(&dname, span, e))?;
            out.push(name);
            Ok(())
        };
        match arms {
            Some((arms, k)) => {
                let x = header.values[k];
                let xty = self
                    .infer(x)
                    .map_err(|e| self.elab_err(&dname, Located { span, fail: e }))?;
                let (induct, ilevels, iargs) = match self
                    .inductive_head(xty)
                    .map_err(|e| self.elab_err(&dname, Located { span, fail: e }))?
                {
                    Some(h) => h,
                    None => return Ok(out),
                };
                let np = self
                    .find(induct)
                    .and_then(|c| c.as_inductive())
                    .map(|i| i.num_params as usize)
                    .unwrap_or(0);
                let params = iargs[..np].to_vec();
                let ctors = self
                    .find(induct)
                    .and_then(|c| c.as_inductive())
                    .map(|i| i.ctors.clone())
                    .unwrap_or_default();
                let xname = self.local_name(x);
                for ctor in ctors {
                    let short = self.k.store.name_last_str(ctor).unwrap_or("").to_string();
                    let (cc, cty) = {
                        let c = self.cnst(ctor, &ilevels);
                        let t = self
                            .infer(c)
                            .map_err(|e| self.elab_err(&dname, Located { span, fail: e }))?;
                        (c, t)
                    };
                    let mut t = cty;
                    for &p in &params {
                        t = self
                            .pi_body(t, p)
                            .map_err(|e| self.elab_err(&dname, Located { span, fail: e }))?;
                    }
                    let nf = self
                        .find(ctor)
                        .and_then(|c| c.as_constructor())
                        .map(|c| c.num_fields as usize)
                        .unwrap_or(0);
                    let names = arm_field_names(&arms, &short, nf);
                    let (fields, _) = self
                        .open_pis(t, nf, &names)
                        .map_err(|e| self.elab_err(&dname, Located { span, fail: e }))?;
                    let capp = {
                        let a = self.app(cc, &params);
                        self.app(a, &fields)
                    };
                    let marks = sc.marks();
                    for &f in &fields {
                        let ty = self.local_type(f).unwrap_or(f);
                        sc.push(f, "", ty, LocalKind::Hidden);
                    }
                    sc.aliases.push(Alias {
                        name: xname.clone(),
                        value: capp,
                    });
                    let clauses = self
                        .clauses_for_ctor(&arms, &short, induct, nf, capp)
                        .map_err(|l| self.elab_err(&dname, l))?;
                    let rty = self.instantiate(ret);
                    let rty = self.replace_local_with(rty, x, capp);
                    let rhs = self.compile_match(&mut sc, &fields, clauses, rty, span);
                    sc.truncate(marks.0, marks.1);
                    let rhs = rhs.map_err(|l| self.elab_err(&dname, l))?;
                    let rhs = self.instantiate(rhs);
                    let mut binders: Vec<ExprId> =
                        header.binders[..header.binders.len() - header.values.len()].to_vec();
                    let mut args = Vec::new();
                    for (i, &v) in header.values.iter().enumerate() {
                        if i == k {
                            binders.extend(fields.iter().copied());
                            args.push(capp);
                        } else {
                            binders.push(v);
                            args.push(v);
                        }
                    }
                    lemma(self, binders, args, rhs, &format!("eq_{short}"))?;
                }
            }
            None => {
                let body = self
                    .elab_against(&mut sc, &d.body, ret)
                    .map_err(|l| self.elab_err(&dname, l))?;
                let body = self.instantiate(body);
                let binders = header.binders.clone();
                let args = header.values.clone();
                lemma(self, binders, args, body, "eq_def")?;
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------------ thm

    pub(crate) fn elab_thm_statement(
        &mut self,
        ns: &[String],
        d: &ThmDecl,
    ) -> Result<ThmStatement, ProofError> {
        let dname = d.name.text.clone();
        let fuel = d.opts.lim.unwrap_or(DEFAULT_FUEL);
        self.fuel = crate::engine::Fuel::new(fuel);
        let mut header = match self.elab_header_for(ns, &d.generics, &d.params, Some(&d.prop)) {
            Ok(h) => h,
            Err(l) => return Err(self.elab_err(&dname, l)),
        };
        let prop = match self.elab_prop(&mut header.scope, &d.prop) {
            Ok(p) => p,
            Err(l) => return Err(self.elab_err(&dname, l)),
        };
        let prop = match self.finish_term(prop, "statement", d.prop.span) {
            Ok(p) => p,
            Err(l) => return Err(self.elab_err(&dname, l)),
        };
        let mut lps = header.level_params.clone();
        let ty = self.k.store.mk_pi_fvars(&header.binders, prop);
        let ty = self.generalize_levels(ty, &mut lps, true);
        Ok(ThmStatement {
            header,
            prop,
            level_params: lps,
            ty,
        })
    }

    /// Elaborates and checks one theorem (or `[axm]`).
    pub fn elab_thm_decl(
        &mut self,
        ns: &[String],
        d: &ThmDecl,
        span: Span,
        outcome: &mut ThmOutcome,
    ) -> Result<(), ProofError> {
        let dname = d.name.text.clone();
        let tname = self.decl_name(ns, &dname);
        let ThmStatement {
            header,
            prop,
            level_params: mut lps,
            ty,
        } = self.elab_thm_statement(ns, d)?;
        let sc = header.scope;
        let fuel = d.opts.lim.unwrap_or(DEFAULT_FUEL);
        let limits = kernel_limits(fuel);
        let proof = match &d.proof {
            None => {
                if !d.opts.axm {
                    return Err(ProofError {
                        decl: dname,
                        span,
                        kind: ProofErrorKind::Elaboration {
                            message: "a theorem needs `= prf { ... }` or `[axm]`".to_string(),
                        },
                    });
                }
                let decl = Declaration::Axiom {
                    name: tname,
                    level_params: lps,
                    ty,
                };
                if let Err(e) = self.add_decl(decl, limits) {
                    return Err(self.kernel_err(&dname, span, e));
                }
                self.globals.user_axioms.insert(tname);
                self.globals
                    .info
                    .insert(tname, GlobalKind::Thm { axm: true });
                if d.opts.smp {
                    self.globals.smp.push(tname);
                }
                return Ok(());
            }
            Some(p) => p,
        };
        if d.opts.axm {
            return Err(ProofError {
                decl: dname,
                span,
                kind: ProofErrorKind::Elaboration {
                    message: "`[axm]` theorems take no proof".to_string(),
                },
            });
        }
        outcome.tactic_count = count_tactics(&proof.tactics);
        let root = self.new_goal(sc.clone(), prop);
        let root_term = root.term;
        let mut st = TacState { goals: vec![root] };
        let run = self.run_tactics(&mut st, &proof.tactics, &mut outcome.trace);
        if let Err(e) = run {
            return Err(self.tac_err(&dname, e));
        }
        if !st.goals.is_empty() {
            let goals = self.view_goals(&st.goals);
            if self.record_trace {
                outcome.trace.push(TraceEntry {
                    span: Span::new(proof.span.end.saturating_sub(1), proof.span.end),
                    tactic: String::new(),
                    goals: goals.clone(),
                });
            }
            return Err(ProofError {
                decl: dname,
                span: proof.span,
                kind: ProofErrorKind::UnsolvedGoals { goals },
            });
        }
        if self.record_trace {
            outcome.trace.push(TraceEntry {
                span: Span::new(proof.span.end.saturating_sub(1), proof.span.end),
                tactic: String::new(),
                goals: Vec::new(),
            });
        }
        let body = self.instantiate(root_term);
        if !self.meta.unassigned_mvars(&self.k.store, body).is_empty() {
            return Err(ProofError {
                decl: dname,
                span: proof.span,
                kind: ProofErrorKind::KernelRejected {
                    message: "internal: the proof term still has holes".to_string(),
                },
            });
        }
        let value = self.k.store.mk_lambda_fvars(&header.binders, body);
        let value = self.generalize_levels(value, &mut lps, false);
        let decl = Declaration::Theorem {
            name: tname,
            level_params: lps,
            ty,
            value,
        };
        if let Err(e) = self.add_decl(decl, limits) {
            let kind = match e {
                KernelError::FuelExhausted => ProofErrorKind::FuelExhausted {
                    what: "kernel".to_string(),
                    goals: Vec::new(),
                },
                e => ProofErrorKind::KernelRejected {
                    message: e.to_string(),
                },
            };
            return Err(ProofError {
                decl: dname,
                span: proof.span,
                kind,
            });
        }
        self.globals
            .info
            .insert(tname, GlobalKind::Thm { axm: false });
        if d.opts.smp {
            self.globals.smp.push(tname);
        }
        Ok(())
    }

    fn tac_err(&self, decl: &str, e: TacError) -> ProofError {
        let (span, kind) = match e {
            TacError::Failed {
                span,
                tactic,
                message,
                goals,
            } => (
                span,
                ProofErrorKind::TacticFailed {
                    tactic,
                    message,
                    goals,
                },
            ),
            TacError::Fuel {
                span,
                tactic,
                goals,
            } => (
                span,
                ProofErrorKind::FuelExhausted {
                    what: format!("tactic `{tactic}`"),
                    goals,
                },
            ),
            TacError::Unsolved { span, goals } => (span, ProofErrorKind::UnsolvedGoals { goals }),
        };
        ProofError {
            decl: decl.to_string(),
            span,
            kind,
        }
    }
}

fn arm_field_names(arms: &[WhenArm], ctor: &str, nf: usize) -> Vec<String> {
    for a in arms {
        if let PatternKind::Ctor { path, args } = &a.pat.kind {
            if path.last() == ctor {
                return args
                    .iter()
                    .map(|p| match &p.kind {
                        PatternKind::Name(id) => id.text.clone(),
                        _ => "_".to_string(),
                    })
                    .collect();
            }
        }
    }
    vec!["_".to_string(); nf]
}

/// True when the pre-term mentions the unqualified name `name`.
pub fn mentions_name(t: &Term, name: &str) -> bool {
    let rec = |x: &Term| mentions_name(x, name);
    match &t.kind {
        TermKind::Name(p) => p.is_single() && p.last() == name,
        TermKind::App { func, args } | TermKind::Inst { func, args } => {
            rec(func) || args.iter().any(rec)
        }
        TermKind::Binary { lhs, rhs, .. } => rec(lhs) || rec(rhs),
        TermKind::Unary { operand, .. } => rec(operand),
        TermKind::Quant { binders, body, .. } | TermKind::Lambda { binders, body } => {
            binders.iter().any(|b| rec(&b.ty)) || rec(body)
        }
        TermKind::When { scrutinee, arms } => rec(scrutinee) || arms.iter().any(|a| rec(&a.body)),
        TermKind::If { cond, then_, else_ } => rec(cond) || rec(then_) || rec(else_),
        TermKind::Seq(items) => items.iter().any(rec),
        TermKind::Field { base, .. } => rec(base),
        TermKind::Ascribe { term, ty } => rec(term) || rec(ty),
        _ => false,
    }
}
