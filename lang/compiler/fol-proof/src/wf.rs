//! `fun[gho] f(xs) [dec = m] = body`: well-founded recursion on a `nat`
//! measure. The value is `acc_fix F (xs) (wf::measure_wf m (xs))`; every
//! recursive call `f(ys)` becomes `rec (ys) h` with `h : m(ys) < m(xs)` proved
//! by `lia` in the call's context (the conditions of the enclosing `if`s are
//! hypotheses). `f.eq_unfold` states the unfolding with plain recursive calls.

use fol_kernel::{BinderInfo, Declaration, ExprId, Hints, LevelId};

use crate::engine::{kernel_limits, Engine, GlobalKind, DEFAULT_FUEL};
use crate::error::{ProofError, ProofErrorKind};
use crate::pre::*;
use crate::scope::{fail_at, Alias, At, LocalKind, Located, Lookup, Scope, ER};

/// The recursion being elaborated: the function's name, its `rec` local, its
/// value parameters, and the measure as written.
#[derive(Clone, Debug)]
pub struct WfCtx {
    pub fname: String,
    pub rec: ExprId,
    pub params: Vec<ExprId>,
    pub names: Vec<String>,
    pub measure: Term,
}

impl Engine {
    fn wc(&mut self, name: &str, levels: &[LevelId]) -> ExprId {
        let n = self.k.store.name(name);
        self.k.store.mk_const(n, levels)
    }

    /// The nested pair of `vals` and its type.
    fn wf_tuple(&mut self, vals: &[ExprId], tys: &[ExprId]) -> FRx<(ExprId, ExprId)> {
        if vals.len() == 1 {
            return Ok((vals[0], tys[0]));
        }
        let (rest, rty) = self.wf_tuple(&vals[1..], &tys[1..])?;
        let u = self.type_level(tys[0])?;
        let v = self.type_level(rty)?;
        let mk = self.wc("Prod.mk", &[u, v]);
        let p = self.wc("Prod", &[u, v]);
        let t = self.app(mk, &[tys[0], rty, vals[0], rest]);
        let ty = self.app(p, &[tys[0], rty]);
        Ok((t, ty))
    }

    fn wf_component(&mut self, s: ExprId, k: usize, n: usize) -> ExprId {
        if n == 1 {
            return s;
        }
        let prod = self.k.store.name("Prod");
        let mut cur = s;
        for _ in 0..k {
            cur = self.k.store.mk_proj(prod, 1, cur);
        }
        if k + 1 == n {
            cur
        } else {
            self.k.store.mk_proj(prod, 0, cur)
        }
    }

    fn wf_subst(&mut self, e: ExprId, from: &[ExprId], to: &[ExprId]) -> ExprId {
        let mut r = e;
        for (&f, &t) in from.iter().zip(to.iter()) {
            r = self.replace_local_with(r, f, t);
        }
        r
    }

    /// The measure at the values `vals` of the parameters.
    fn wf_measure_at(&mut self, sc: &Scope, ctx: &WfCtx, vals: Option<&[ExprId]>) -> ER<ExprId> {
        let mut sc2 = sc.clone();
        sc2.wf = None;
        if let Some(vals) = vals {
            for (n, &v) in ctx.names.iter().zip(vals.iter()) {
                sc2.aliases.push(Alias {
                    name: n.clone(),
                    value: v,
                });
            }
        }
        let nat = self.nat_ty();
        let m = self.elab_against(&mut sc2, &ctx.measure, nat)?;
        Ok(self.instantiate(m))
    }

    /// A recursive call: `rec (args) ?h`, with `?h` a decrease obligation.
    pub fn wf_call(
        &mut self,
        sc: &mut Scope,
        func: &Term,
        args: &[Term],
        span: Span,
    ) -> ER<Option<(ExprId, ExprId)>> {
        let ctx = match (&sc.wf, &func.kind) {
            (Some(w), TermKind::Name(p)) if p.is_single() && p.last() == w.fname => w.clone(),
            _ => return Ok(None),
        };
        if args.len() != ctx.params.len() {
            return fail_at(
                span,
                format!("`{}` expects {} arguments", ctx.fname, ctx.params.len()),
            );
        }
        for (n, &x) in ctx.names.iter().zip(ctx.params.iter()) {
            match sc.lookup(n) {
                Some(Lookup::Local(y)) if y == x => {}
                _ => {
                    return fail_at(
                        span,
                        format!("a `[dec]` recursive call must not be under a `when` that rebinds `{n}`; use `if`"),
                    )
                }
            }
        }
        let mut vals = Vec::new();
        let mut tys = Vec::new();
        for (a, &x) in args.iter().zip(ctx.params.iter()) {
            let ty = self.local_type(x).unwrap_or(x);
            vals.push(self.elab_against(sc, a, ty)?);
            tys.push(ty);
        }
        let (st, _) = self.wf_tuple(&vals, &tys).at(span)?;
        let next = self.wf_measure_at(sc, &ctx, Some(&vals))?;
        let cur = self.wf_measure_at(sc, &ctx, None)?;
        let lt = self.cnst(self.n.nat_lt, &[]);
        let goal_ty = self.app(lt, &[next, cur]);
        let g = self.new_goal(sc.clone(), goal_ty);
        self.wf_obligations.push(g.clone());
        let call = self.app(ctx.rec, &[st, g.term]);
        let ty = self.infer(call).at(span)?;
        Ok(Some((call, ty)))
    }

    /// `if (c) a else b` with `c` (or its negation) as a hypothesis in each branch.
    pub fn wf_if(
        &mut self,
        sc: &mut Scope,
        cond: &Term,
        then_: &Term,
        else_: &Term,
        expected: Option<ExprId>,
        span: Span,
    ) -> ER<(ExprId, ExprId)> {
        let (c, cty) = self.elab(sc, cond, None)?;
        let p = self.prop();
        let c = self.ensure_has_type(c, cty, p, cond.span)?;
        let dec = self.cnst(self.n.decidable, &[]);
        let dty = self.app(dec, &[c]);
        let inst = match self.synth_decidable(dty).at(span)? {
            Some(i) => i,
            None => return fail_at(cond.span, "the condition is not decidable"),
        };
        let ht = self.mk_local("h", c, BinderInfo::Default);
        sc.push(ht, "h", c, LocalKind::Hyp);
        let r = self.elab(sc, then_, expected);
        sc.locals.pop();
        let (a, aty) = r?;
        let nc = self.mk_not(c);
        let hf = self.mk_local("h", nc, BinderInfo::Default);
        sc.push(hf, "h", nc, LocalKind::Hyp);
        let r = self.elab_against(sc, else_, aty);
        sc.locals.pop();
        let b = r?;
        let l = self.sort_level(aty).at(span)?;
        let w = self.mk_local("_", dty, BinderInfo::Default);
        let motive = self.k.store.mk_lambda_fvars(&[w], aty);
        let on_false = self.k.store.mk_lambda_fvars(&[hf], b);
        let on_true = self.k.store.mk_lambda_fvars(&[ht], a);
        let rec = self.wc("Decidable.rec", &[l]);
        Ok((self.app(rec, &[c, motive, on_false, on_true, inst]), aty))
    }

    pub fn elab_wf_fun_decl(
        &mut self,
        ns: &[String],
        d: &FunDecl,
        measure: &Term,
        span: Span,
    ) -> Result<(), ProofError> {
        let dname = d.name.text.clone();
        let err = |me: &mut Engine, l: Located| me.elab_err(&dname, l);
        let fname = self.decl_name(ns, &dname);
        let header = self
            .elab_header(ns, &d.generics, &d.params)
            .map_err(|l| err(self, l))?;
        let mut sc = header.scope.clone();
        let ret = self.elab_type(&mut sc, &d.ret).map_err(|l| err(self, l))?;
        let ret = self.instantiate(ret);
        let params = header.values.clone();
        if params.is_empty() {
            return Err(err(
                self,
                Located {
                    span,
                    fail: crate::engine::Fail::msg("`[dec]` needs a value parameter"),
                },
            ));
        }
        let tys: Vec<ExprId> = params
            .iter()
            .map(|&x| self.local_type(x).unwrap_or(x))
            .collect();
        let names: Vec<String> = d.params.iter().map(|p| p.name.text.clone()).collect();
        let n = params.len();
        let at = |r: crate::engine::FR<ExprId>, me: &mut Engine| {
            r.map_err(|f| err(me, Located { span, fail: f }))
        };
        let (st0, sty) = match self.wf_tuple(&params, &tys) {
            Ok(x) => x,
            Err(f) => return Err(err(self, Located { span, fail: f })),
        };
        let nat = self.nat_ty();
        let m_body = self
            .elab_against(&mut sc, measure, nat)
            .map_err(|l| err(self, l))?;
        let m_body = self.instantiate(m_body);
        let y = self.mk_local("y", sty, BinderInfo::Default);
        let ycomps: Vec<ExprId> = (0..n).map(|k| self.wf_component(y, k, n)).collect();
        let m_y = self.wf_subst(m_body, &params, &ycomps);
        let lt = self.cnst(self.n.nat_lt, &[]);
        let rel_y = self.app(lt, &[m_y, m_body]);
        let anon = self.k.store.anonymous();
        let arrow = self.k.store.mk_pi(anon, BinderInfo::Default, rel_y, ret);
        let rec_ty = self.k.store.mk_pi_fvars(&[y], arrow);
        let rec = self.mk_local("rec", rec_ty, BinderInfo::Default);
        sc.push(rec, "", rec_ty, LocalKind::Hidden);
        sc.wf = Some(WfCtx {
            fname: dname.clone(),
            rec,
            params: params.clone(),
            names,
            measure: measure.clone(),
        });
        let saved = std::mem::take(&mut self.wf_obligations);
        let body = self.elab_against(&mut sc, &d.body, ret);
        let obligations = std::mem::replace(&mut self.wf_obligations, saved);
        let body = body.map_err(|l| err(self, l))?;
        for g in obligations {
            if self.meta.is_assigned(g.mvar) {
                continue;
            }
            if self.tac_lia(&g, span).is_err() {
                let view = self.view_goal(&g);
                return Err(ProofError {
                    decl: dname,
                    span: measure.span,
                    kind: ProofErrorKind::Elaboration {
                        message: format!(
                            "`lia` could not prove the measure decreases at a recursive call:\n{}",
                            view.render()
                        ),
                    },
                });
            }
        }
        let body = self.instantiate(body);
        if self.has_unassigned(body) {
            return Err(err(
                self,
                Located {
                    span,
                    fail: crate::engine::Fail::msg("could not infer every part of the definition"),
                },
            ));
        }
        let s = self.mk_local("s", sty, BinderInfo::Default);
        let scomps: Vec<ExprId> = (0..n).map(|k| self.wf_component(s, k, n)).collect();
        let m_s = self.wf_subst(m_body, &params, &scomps);
        let m_y2 = self.wf_subst(m_y, &params, &scomps);
        let rel2 = self.app(lt, &[m_y2, m_s]);
        let arrow2 = self.k.store.mk_pi(anon, BinderInfo::Default, rel2, ret);
        let rec2_ty = self.k.store.mk_pi_fvars(&[y], arrow2);
        let rec2 = self.mk_local("rec", rec2_ty, BinderInfo::Default);
        let fbody = self.wf_subst(body, &params, &scomps);
        let fbody = self.replace_local_with(fbody, rec, rec2);
        let ff = self.k.store.mk_lambda_fvars(&[s, rec2], fbody);
        let x = self.mk_local("x", sty, BinderInfo::Default);
        let xcomps: Vec<ExprId> = (0..n).map(|k| self.wf_component(x, k, n)).collect();
        let m_x = self.wf_subst(m_body, &params, &xcomps);
        let m_fn = self.k.store.mk_lambda_fvars(&[x], m_x);
        let a = self.mk_local("a", sty, BinderInfo::Default);
        let b = self.mk_local("b", sty, BinderInfo::Default);
        let ma = self.app(m_fn, &[a]);
        let ma = self.head_beta(ma);
        let mb = self.app(m_fn, &[b]);
        let mb = self.head_beta(mb);
        let rel_body = self.app(lt, &[ma, mb]);
        let rel = self.k.store.mk_lambda_fvars(&[a, b], rel_body);
        let w = self.mk_local("_", sty, BinderInfo::Default);
        let motive = self.k.store.mk_lambda_fvars(&[w], ret);
        let us = match self.sort_level(sty) {
            Ok(l) => l,
            Err(f) => return Err(err(self, Located { span, fail: f })),
        };
        let ur = match self.sort_level(ret) {
            Ok(l) => l,
            Err(f) => return Err(err(self, Located { span, fail: f })),
        };
        let uw = match self.type_level(sty) {
            Ok(l) => l,
            Err(f) => return Err(err(self, Located { span, fail: f })),
        };
        let wfc = self.wc("wf.measure_wf", &[uw]);
        let wf = self.app(wfc, &[sty, m_fn, st0]);
        let fix = self.wc("acc_fix", &[us, ur]);
        let value_body = self.app(fix, &[sty, rel, motive, ff, st0, wf]);
        let ty = self.k.store.mk_pi_fvars(&header.binders, ret);
        let value = self.k.store.mk_lambda_fvars(&header.binders, value_body);
        let ty = self.instantiate(ty);
        let value = self.instantiate(value);
        let lps = header.level_params.clone();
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
        let levels: Vec<LevelId> = lps.iter().map(|&p| self.k.store.level_param(p)).collect();
        let fc = self.k.store.mk_const(fname, &levels);
        let generics = &header.binders[..header.binders.len() - n];
        let fg = self.app(fc, generics);
        let lhs = self.app(fg, &params);
        let yr = self.mk_local("y", sty, BinderInfo::Default);
        let yrc: Vec<ExprId> = (0..n).map(|k| self.wf_component(yr, k, n)).collect();
        let m_yr = self.wf_subst(m_body, &params, &yrc);
        let hr_ty = self.app(lt, &[m_yr, m_body]);
        let hr = self.mk_local("h", hr_ty, BinderInfo::Default);
        let rcall = self.app(fg, &yrc);
        let rlam = self.k.store.mk_lambda_fvars(&[yr, hr], rcall);
        let rhs = self.replace_local_with(body, rec, rlam);
        let rhs = self.head_beta_deep(rhs);
        let iy = self.mk_local("y", sty, BinderInfo::Default);
        let irel = self.app(rel, &[iy, st0]);
        let ih = self.mk_local("h", irel, BinderInfo::Default);
        let inv = {
            let c = self.wc("Acc.inv", &[us]);
            self.app(c, &[sty, rel, st0, iy, wf, ih])
        };
        let rinv = self.app(fix, &[sty, rel, motive, ff, iy, inv]);
        let rinv = self.k.store.mk_lambda_fvars(&[iy, ih], rinv);
        let mid = self.app(ff, &[st0, rinv]);
        let unfold = {
            let c = self.wc("acc_fix_eq", &[us, ur]);
            self.app(c, &[sty, rel, motive, ff, st0, wf])
        };
        let refl = {
            let c = self.cnst(self.n.eq_refl, &[ur]);
            self.app(c, &[ret, mid])
        };
        let proof = {
            let c = self.cnst(self.n.eq_trans, &[ur]);
            self.app(c, &[ret, lhs, mid, rhs, unfold, refl])
        };
        let stmt = at(self.mk_eq(ret, lhs, rhs), self)?;
        let eq_ty = self.k.store.mk_pi_fvars(&header.binders, stmt);
        let eq_val = self.k.store.mk_lambda_fvars(&header.binders, proof);
        let eq_ty = self.instantiate(eq_ty);
        let eq_val = self.instantiate(eq_val);
        let eqn = self.k.store.name_append(fname, "eq_unfold");
        let decl = Declaration::Theorem {
            name: eqn,
            level_params: lps,
            ty: eq_ty,
            value: eq_val,
        };
        self.add_decl(decl, kernel_limits(DEFAULT_FUEL))
            .map_err(|e| self.kernel_err(&dname, span, e))?;
        self.globals
            .info
            .insert(eqn, GlobalKind::Thm { axm: false });
        self.globals.info.insert(
            fname,
            GlobalKind::Fun {
                eqns: vec![eqn],
                recursive: true,
            },
        );
        Ok(())
    }
}

type FRx<T> = crate::engine::FR<T>;
