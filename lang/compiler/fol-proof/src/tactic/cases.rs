//! `cas`, `ind`, `abs`, `spl`: case analysis through recursors, with index
//! equations solved by substitution, injection, and `noConfusion`. On a
//! member of a mutual block the recursor takes one motive per member: the
//! goal for the major's own type, a motive `ind` is given by member name, or
//! `True` for a member no case needs.

use fol_kernel::{BinderInfo, ConstantKind, ExprId, ExprKind, LevelId, NameId};

use super::core::name_of;
use super::{tfail, AtT, Goal, TacFlow, TacState, TraceEntry, TF};
use crate::engine::{Engine, Fail};
use crate::pre::*;
use crate::scope::{LocalKind, Scope};

/// How an arm names one constructor of the block being taken apart.
#[derive(Clone, Debug)]
pub struct CtorKey {
    pub ctor: NameId,
    /// The constructor's FOL path, by segment.
    pub path: Vec<String>,
    /// Whether its bare name names it: it builds the major's own type, or no
    /// other constructor of the block shares the name.
    pub plain: bool,
    /// Whether its block has one type.
    pub single: bool,
}

impl CtorKey {
    fn last(&self) -> &str {
        self.path.last().map(String::as_str).unwrap_or("")
    }

    /// `ctor`, or `type::ctor` where the bare name does not name it.
    pub fn shown(&self) -> String {
        if self.plain || self.path.len() < 2 {
            return self.last().to_string();
        }
        self.path[self.path.len() - 2..].join("::")
    }
}

/// What a member of the block is eliminated into.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Motive {
    /// The goal: the member is the major premise's type.
    Own,
    /// A motive the tactic was given by member name.
    Given,
    /// `True`: no case of the major reaches the member.
    Trivial,
}

/// The major premise's indices, the major, and the goal its motive states,
/// when the indices are variables.
type OwnGoal<'a> = Option<(&'a [ExprId], ExprId, ExprId)>;

/// Whether an arm's pattern names the constructor `key`.
fn arm_names_ctor(a: &TacArm, key: &CtorKey) -> bool {
    match &a.pat.kind {
        PatternKind::Name(id) => key.plain && id.text == key.last(),
        PatternKind::Ctor { path, .. } if path.is_single() => {
            key.plain && path.last() == key.last()
        }
        PatternKind::Ctor { path, .. } => {
            path.last() == key.last() && (key.single || key.path.ends_with(&path.segments))
        }
        _ => false,
    }
}

/// Names an arm gives a constructor's fields and hypotheses.
fn arm_names(arms: &[TacArm], key: &CtorKey) -> Option<Vec<String>> {
    let a = arms.iter().find(|a| arm_names_ctor(a, key))?;
    Some(match &a.pat.kind {
        PatternKind::Ctor { args, .. } => args
            .iter()
            .map(|p| match &p.kind {
                PatternKind::Name(id) => id.text.clone(),
                _ => "_".to_string(),
            })
            .collect(),
        _ => Vec::new(),
    })
}

fn arm_ctor(a: &TacArm) -> Option<String> {
    match &a.pat.kind {
        PatternKind::Name(id) => Some(id.text.clone()),
        PatternKind::Ctor { path, .. } => Some(path.joined()),
        _ => None,
    }
}

/// The major premise of `cas`/`ind`, and the motives `ind` is given by
/// member name.
fn cases_args(t: &Tactic, is_ind: bool) -> TF<(&Term, Vec<(&Ident, &Term)>)> {
    let usage = if is_ind {
        "`ind` takes one term, then a motive `member = fun(..): prp => ..` per other member of a mutual block"
    } else {
        "`cas` takes one term"
    };
    let mut major = None;
    let mut given = Vec::new();
    for a in &t.args {
        match &a.kind {
            TacArgKind::Term(x) if major.is_none() => major = Some(x),
            TacArgKind::Decl {
                name,
                ty: None,
                value: Some(v),
            } if is_ind && major.is_some() => given.push((name, v)),
            _ => return tfail(a.span, usage),
        }
    }
    match major {
        Some(m) => Ok((m, given)),
        None => tfail(t.span, usage),
    }
}

impl Engine {
    fn local_fvar(&self, g: &Goal, e: ExprId) -> bool {
        matches!(self.k.store.kind(e), ExprKind::FVar(_))
            && self.meta.head_mvar(&self.k.store, e).is_none()
            && g.scope.locals.iter().any(|l| l.fvar == e)
    }

    pub fn tac_cases(
        &mut self,
        st: &mut TacState,
        t: &Tactic,
        is_ind: bool,
        trace: &mut Vec<TraceEntry>,
    ) -> TF<()> {
        let (arg, given) = cases_args(t, is_ind)?;
        let g = st.goals.remove(0);
        let mut sc = g.scope.clone();
        let (major, _) = match name_of(arg) {
            Some(n) if sc.lookup(n).is_some() => self.elab(&mut sc, arg, None).at_t(arg.span)?,
            _ => self.elab(&mut sc, arg, None).at_t(arg.span)?,
        };
        let major = self.instantiate(major);
        let (g, major) = if self.local_fvar(&g, major) {
            (g, major)
        } else {
            if is_ind {
                return tfail(arg.span, "`ind` needs a variable; use `gen` first");
            }
            self.generalize_eq(g, major, t.span)?
        };
        let arms = t.arms.clone();
        let names = |k: &CtorKey| arm_names(&arms, k).unwrap_or_default();
        let branches = self.cases_core(g, major, is_ind, &names, &given, t.span)?;
        if arms.is_empty() {
            let open: Vec<Goal> = branches.into_iter().filter_map(|(_, g)| g).collect();
            st.goals.splice(0..0, open);
            return Ok(());
        }
        let mut used = vec![false; arms.len()];
        for (key, bg) in branches {
            let idx = arms
                .iter()
                .position(|a| arm_names_ctor(a, &key))
                .or_else(|| {
                    arms.iter().position(|a| {
                        matches!(a.pat.kind, PatternKind::Default | PatternKind::Wild)
                    })
                });
            let bg = match bg {
                Some(g) => g,
                None => {
                    if let Some(i) = idx {
                        used[i] = true;
                    }
                    continue;
                }
            };
            match idx {
                Some(i) => {
                    used[i] = true;
                    self.run_block(bg, &arms[i].body, arms[i].span, trace)
                        .map_err(TacFlow::Error)?;
                }
                None => return tfail(t.span, format!("missing arm `is {}`", key.shown())),
            }
        }
        for (i, a) in arms.iter().enumerate() {
            if !used[i] {
                let c = arm_ctor(a).unwrap_or_else(|| "*".to_string());
                return tfail(
                    a.span,
                    format!("`{c}` is not a case of this {}", t.name.text),
                );
            }
        }
        Ok(())
    }

    /// Replaces the term `e` in the goal by a new local `x` with `h: e == x`.
    pub fn generalize_eq(&mut self, g: Goal, e: ExprId, span: Span) -> TF<(Goal, ExprId)> {
        let ety = self.infer(e).at_t(span)?;
        let body = self.abstract_term(g.target, e);
        if self.is_prop(ety).at_t(span)? {
            let x = self.mk_local("x", ety, BinderInfo::Default);
            let target = self.k.store.instantiate1(body, x);
            let mut sc = g.scope.clone();
            sc.push(x, "x", ety, LocalKind::Hidden);
            let g2 = self.new_goal(sc, target);
            let lam = self.k.store.mk_lambda_fvars(&[x], g2.term);
            let proof = self.app(lam, &[e]);
            self.close(&g, proof).at_t(span)?;
            return Ok((g2, x));
        }
        let x = self.mk_local("x", ety, BinderInfo::Default);
        let eq = self.mk_eq(ety, e, x).at_t(span)?;
        let h = self.mk_local("h_eq", eq, BinderInfo::Default);
        let target = self.k.store.instantiate1(body, x);
        let mut sc = g.scope.clone();
        sc.push(x, "x", ety, LocalKind::Hyp);
        sc.push(h, "h_eq", eq, LocalKind::Hyp);
        let g2 = self.new_goal(sc, target);
        let lam = self.k.store.mk_lambda_fvars(&[x, h], g2.term);
        let refl = self.mk_refl(ety, e).at_t(span)?;
        let proof = self.app(lam, &[e, refl]);
        self.close(&g, proof).at_t(span)?;
        Ok((g2, x))
    }

    /// Case analysis (or induction) on the local `major`; one goal per
    /// constructor, `None` where index unification closed it. On a member of
    /// a mutual block, `ind` also has one goal per constructor of each member
    /// it is `given` a motive for.
    pub fn cases_core(
        &mut self,
        g: Goal,
        major: ExprId,
        is_ind: bool,
        names: &dyn Fn(&CtorKey) -> Vec<String>,
        given: &[(&Ident, &Term)],
        span: Span,
    ) -> TF<Vec<(CtorKey, Option<Goal>)>> {
        let mty = self.infer(major).at_t(span)?;
        let (ind, ilevels, iargs) = match self.inductive_head(mty).at_t(span)? {
            Some(h) => h,
            None => {
                let shown = self.show(mty);
                return tfail(span, format!("cannot case on a value of type `{shown}`"));
            }
        };
        let info = match self.find(ind).and_then(|c| c.as_inductive()) {
            Some(i) => i.clone(),
            None => return tfail(span, "not an inductive type"),
        };
        let np = info.num_params as usize;
        let params = iargs[..np].to_vec();
        let indices = iargs[np..].to_vec();
        let mut distinct = true;
        for (i, &x) in indices.iter().enumerate() {
            if !self.local_fvar(&g, x)
                || indices[..i].contains(&x)
                || params.iter().any(|&p| self.mentions(p, x))
            {
                distinct = false;
            }
        }
        let gen = !distinct;
        if gen && is_ind {
            return tfail(
                span,
                "`ind` needs the indices of the major premise to be variables",
            );
        }
        let mut removed = vec![major];
        if !gen {
            removed.extend(indices.iter().copied());
        }
        let mut deps: Vec<ExprId> = Vec::new();
        let mut dep_names: Vec<String> = Vec::new();
        for l in g.scope.locals.clone() {
            if removed.contains(&l.fvar) {
                continue;
            }
            let hit = removed
                .iter()
                .chain(deps.iter())
                .any(|&r| self.mentions(l.ty, r));
            if hit {
                if self.mentions(mty, l.fvar) {
                    return tfail(
                        span,
                        "the major premise depends on a hypothesis that depends on it",
                    );
                }
                deps.push(l.fvar);
                dep_names.push(l.name.clone());
            }
        }
        let target1 = self.k.store.mk_pi_fvars(&deps, g.target);
        let mut refls = Vec::new();
        let motive = if !gen {
            let mut bs = indices.clone();
            bs.push(major);
            self.k.store.mk_lambda_fvars(&bs, target1)
        } else {
            if deps.iter().any(|&d| {
                let ty = self.local_type(d).unwrap_or(d);
                self.mentions(ty, major)
            }) || self.mentions(g.target, major) && !self.is_proof(major).at_t(span)?
            {
                return tfail(
                    span,
                    "`cas` on an indexed value the goal depends on is not supported",
                );
            }
            let (ity_lps, ity) = match self.find(ind) {
                Some(c) => (c.level_params.clone(), c.ty),
                None => return tfail(span, "missing inductive"),
            };
            let mut ty = self
                .k
                .store
                .instantiate_level_params(ity, &ity_lps, &ilevels);
            for &p in &params {
                ty = self.pi_body(ty, p).at_t(span)?;
            }
            let (js, _) = self
                .open_pis(ty, indices.len(), &vec!["j".to_string(); indices.len()])
                .at_t(span)?;
            let ihead = self.cnst(ind, &ilevels);
            let xty = {
                let a = self.app(ihead, &params);
                self.app(a, &js)
            };
            let x2 = self.mk_local("x", xty, BinderInfo::Default);
            let mut eqs = Vec::new();
            for (j, &e) in js.iter().zip(indices.iter()) {
                let jty = self.local_type(*j).unwrap_or(*j);
                let eq = self.mk_eq(jty, *j, e).at_t(span)?;
                eqs.push(self.mk_local("h_eq", eq, BinderInfo::Default));
                let ety = self.infer(e).at_t(span)?;
                refls.push(self.mk_refl(ety, e).at_t(span)?);
            }
            let target2 = self.k.store.mk_pi_fvars(&eqs, target1);
            let target2 = {
                let abs = self.k.store.abstract_fvars(target2, &[major]);
                self.k.store.instantiate1(abs, x2)
            };
            let mut bs = js.clone();
            bs.push(x2);
            self.k.store.mk_lambda_fvars(&bs, target2)
        };
        let level = self.sort_level(target1).at_t(span)?;
        let mut base = g.scope.clone();
        base.locals
            .retain(|l| !removed.contains(&l.fvar) && !deps.contains(&l.fvar));
        let all = self.block_of(ind);
        let own = (!gen).then_some((indices.as_slice(), major, target1));
        let (motives, kinds) = self.block_motives(
            &base,
            (ind, &all, &ilevels, &params),
            (motive, own),
            level,
            is_ind,
            given,
            span,
        )?;
        let shape = self
            .rec_shape_block(ind, &ilevels, &params, &motives, level)
            .at_t(span)?;
        let keys = self.ctor_keys(ind, &all);
        let mut minors = Vec::new();
        let mut branch_goals = Vec::new();
        for ((ctor, nf, minor_ty), key) in shape.minors.clone().into_iter().zip(keys) {
            let member = self
                .find(ctor)
                .and_then(|c| c.as_constructor())
                .and_then(|c| all.iter().position(|t| *t == c.induct))
                .unwrap_or(0);
            let kind = kinds.get(member).copied().unwrap_or(Motive::Own);
            let recs = self.ctor_rec_fields(ctor);
            let nrec = recs.iter().filter(|r| **r).count();
            if kind == Motive::Trivial {
                let (locals, _) = self.open_pis(minor_ty, nf + nrec, &[]).at_t(span)?;
                let triv = self.cnst(self.n.true_intro, &[]);
                minors.push(self.k.store.mk_lambda_fvars(&locals, triv));
                continue;
            }
            let user = names(&key);
            let mut nm: Vec<String> = Vec::new();
            for i in 0..nf {
                nm.push(user.get(i).cloned().unwrap_or_else(|| "_".to_string()));
            }
            for i in 0..nrec {
                let default = if is_ind {
                    "ih".to_string()
                } else {
                    "_ih".to_string()
                };
                nm.push(user.get(nf + i).cloned().unwrap_or(default));
            }
            let (locals, bty) = self.open_pis(minor_ty, nf + nrec, &nm).at_t(span)?;
            let mut scb = base.clone();
            for (i, &x) in locals.iter().enumerate() {
                let ty = self.local_type(x).unwrap_or(x);
                let name = self.local_name(x);
                let kind = if i >= nf && !is_ind {
                    LocalKind::Hidden
                } else {
                    LocalKind::Hyp
                };
                scb.push(x, &name, ty, kind);
            }
            let bty = self.zero_to_lit(bty);
            let gb = self.new_goal(scb, bty);
            minors.push(self.k.store.mk_lambda_fvars(&locals, gb.term));
            branch_goals.push((key, gb, kind == Motive::Own));
        }
        let mut proof = self.app(shape.head, &minors);
        proof = self.app(proof, &indices);
        proof = self.app(proof, &[major]);
        proof = self.app(proof, &refls);
        proof = self.app(proof, &deps);
        self.close(&g, proof).at_t(span)?;
        let mut out = Vec::new();
        for (key, gb, own) in branch_goals {
            let mut cur = Some(gb);
            if !own {
                out.push((key, cur));
                continue;
            }
            if gen {
                for _ in 0..indices.len() {
                    let c = match cur.take() {
                        Some(c) => c,
                        None => break,
                    };
                    let c = self.intro1(c, Some("h_eq"), span)?;
                    let h = c.scope.locals.last().map(|l| l.fvar).unwrap_or(c.term);
                    cur = self.solve_eq(c, h, span)?;
                }
            }
            if let Some(mut c) = cur {
                for n in &dep_names {
                    c = self.intro1(c, Some(n), span)?;
                }
                cur = Some(c);
            }
            out.push((key, cur));
        }
        Ok(out)
    }

    /// How arms name each constructor of `ind`'s block, in recursor order.
    fn ctor_keys(&self, ind: NameId, all: &[NameId]) -> Vec<CtorKey> {
        let ctors = self.block_ctors(all);
        let shorts: Vec<String> = ctors
            .iter()
            .map(|(c, _)| self.k.store.name_last_str(*c).unwrap_or("").to_string())
            .collect();
        ctors
            .iter()
            .enumerate()
            .map(|(i, (c, _))| {
                let own = self
                    .find(*c)
                    .and_then(|x| x.as_constructor())
                    .is_some_and(|x| x.induct == ind);
                let unique = shorts.iter().filter(|s| **s == shorts[i]).count() == 1;
                let path = crate::names::fol_path(&self.render_name(*c))
                    .split("::")
                    .map(str::to_string)
                    .collect();
                CtorKey {
                    ctor: *c,
                    path,
                    plain: own || unique,
                    single: all.len() == 1,
                }
            })
            .collect()
    }

    /// The members of a block that the constructors of `from` reach through
    /// recursive fields, transitively.
    fn block_reach(&self, all: &[NameId], from: NameId) -> Vec<bool> {
        let mut seen = vec![false; all.len()];
        let mut stack = vec![from];
        while let Some(t) = stack.pop() {
            let ctors = self
                .find(t)
                .and_then(|c| c.as_inductive())
                .map(|i| i.ctors.clone())
                .unwrap_or_default();
            for c in ctors {
                for r in self.ctor_rec_types(c).into_iter().flatten() {
                    if let Some(j) = all.iter().position(|a| *a == r) {
                        if !seen[j] {
                            seen[j] = true;
                            stack.push(r);
                        }
                    }
                }
            }
        }
        seen
    }

    fn short_name(&self, n: NameId) -> String {
        self.k.store.name_last_str(n).unwrap_or("").to_string()
    }

    /// One motive per type of `ind`'s block: `motive` for `ind` itself, a
    /// motive the tactic was given by member name, or `True` for a member no
    /// case needs (every other member under `cas`).
    #[allow(clippy::too_many_arguments)]
    fn block_motives(
        &mut self,
        sc: &Scope,
        (ind, all, ilevels, params): (NameId, &[NameId], &[LevelId], &[ExprId]),
        (motive, own): (ExprId, OwnGoal<'_>),
        level: LevelId,
        is_ind: bool,
        given: &[(&Ident, &Term)],
        span: Span,
    ) -> TF<(Vec<ExprId>, Vec<Motive>)> {
        let members: Vec<String> = all.iter().map(|n| self.short_name(*n)).collect();
        let block = members
            .iter()
            .map(|m| format!("`{m}`"))
            .collect::<Vec<_>>()
            .join(", ");
        for (name, _) in given {
            if all.len() == 1 {
                return tfail(
                    name.span,
                    format!(
                        "`{}` is not in a mutual block, so `ind` takes no motive",
                        members[0]
                    ),
                );
            }
            if !members.contains(&name.text) {
                return tfail(
                    name.span,
                    format!(
                        "`{}` is not a member of the mutual block {block}",
                        name.text
                    ),
                );
            }
        }
        if all.len() == 1 {
            return Ok((vec![motive], vec![Motive::Own]));
        }
        let mtys = self
            .block_motive_types(ind, ilevels, params, level)
            .at_t(span)?;
        let reach = self.block_reach(all, ind);
        let mut motives = Vec::new();
        let mut kinds = Vec::new();
        for (j, member) in all.iter().enumerate() {
            let user = given
                .iter()
                .find(|(n, _)| n.text == members[j])
                .map(|(_, t)| *t);
            let nidx = self
                .find(*member)
                .and_then(|c| c.as_inductive())
                .map(|i| i.num_indices as usize)
                .unwrap_or(0);
            if *member == ind {
                if let (Some(t), Some((indices, major, target))) = (user, own) {
                    let m = self.given_motive(sc, mtys[j], nidx, t)?;
                    let mut args = indices.to_vec();
                    args.push(major);
                    let applied = self.app(m, &args);
                    let applied = self.head_beta(applied);
                    if !self.unify(applied, target).at_t(t.span)? {
                        let shown = self.show(target);
                        return tfail(
                            t.span,
                            format!(
                                "the motive given for `{}` does not state the goal `{shown}`",
                                members[j]
                            ),
                        );
                    }
                }
                motives.push(motive);
                kinds.push(Motive::Own);
                continue;
            }
            match user {
                Some(t) => {
                    motives.push(self.given_motive(sc, mtys[j], nidx, t)?);
                    kinds.push(Motive::Given);
                }
                None if is_ind && reach[j] => {
                    let (idx, _) = self.open_pis(mtys[j], nidx, &[]).at_t(span)?;
                    let binders = idx
                        .iter()
                        .map(|x| {
                            let ty = self.local_type(*x).unwrap_or(*x);
                            format!("{}: {}", self.local_name(*x), self.show(ty))
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    return tfail(
                        span,
                        format!(
                            "`ind` on `{}` needs a motive for `{}`, its partner in the mutual block {block}; pass `{} = fun({binders}): prp => ...`",
                            self.short_name(ind),
                            members[j],
                            members[j]
                        ),
                    );
                }
                None => {
                    if !self.k.store.level_is_zero(level) {
                        return tfail(
                            span,
                            format!("a case split on a member of the mutual block {block} proves only propositions"),
                        );
                    }
                    let (locals, _) = self.open_pis(mtys[j], nidx + 1, &[]).at_t(span)?;
                    let t = self.true_prop();
                    motives.push(self.k.store.mk_lambda_fvars(&locals, t));
                    kinds.push(Motive::Trivial);
                }
            }
        }
        Ok((motives, kinds))
    }

    /// `fun idx.. h => P(idx..)` from a motive `P` over a member's indices,
    /// elaborated in `sc` against the motive type `mty`.
    fn given_motive(&mut self, sc: &Scope, mty: ExprId, nidx: usize, t: &Term) -> TF<ExprId> {
        let (locals, sort) = self.open_pis(mty, nidx + 1, &[]).at_t(t.span)?;
        let idx = &locals[..nidx];
        let mut sc = sc.clone();
        let pred = match &t.kind {
            TermKind::Lambda { binders, body } if binders.len() == nidx => {
                let mut xs = Vec::new();
                for (b, x) in binders.iter().zip(idx) {
                    let ty = self.elab_type(&mut sc, &b.ty).at_t(b.ty.span)?;
                    let want = self.local_type(*x).unwrap_or(*x);
                    if !self.unify(ty, want).at_t(b.ty.span)? {
                        let (st, sw) = (self.show(ty), self.show(want));
                        return tfail(
                            b.ty.span,
                            format!(
                                "the motive binds `{}: {st}` where the index is `{sw}`",
                                b.name.text
                            ),
                        );
                    }
                    let v = self.mk_local(&b.name.text, want, BinderInfo::Default);
                    sc.push(v, &b.name.text, want, LocalKind::Param);
                    xs.push(v);
                }
                let is_prop = match self.k.store.kind(sort) {
                    ExprKind::Sort(l) => self.k.store.level_is_zero(l),
                    _ => false,
                };
                let body = if is_prop {
                    self.elab_prop(&mut sc, body).at_t(body.span)?
                } else {
                    self.elab_against(&mut sc, body, sort).at_t(body.span)?
                };
                self.k.store.mk_lambda_fvars(&xs, body)
            }
            _ => {
                let want = self.k.store.mk_pi_fvars(idx, sort);
                self.elab_against(&mut sc, t, want).at_t(t.span)?
            }
        };
        let pred = self.instantiate(pred);
        if self.has_unassigned(pred) {
            return tfail(t.span, "a motive cannot leave holes");
        }
        let body = self.app(pred, idx);
        let body = self.head_beta(body);
        Ok(self.k.store.mk_lambda_fvars(&locals, body))
    }

    /// `Nat.zero` becomes the literal `0` (definitionally equal, and readable).
    pub fn zero_to_lit(&mut self, e: ExprId) -> ExprId {
        let zero = self.n.nat_zero;
        let lit = self.nat_lit(0);
        self.k.store.replace(e, &mut |s, x, _| {
            (matches!(s.kind(x), ExprKind::Const(n, _) if n == zero)).then_some(lit)
        })
    }

    /// The constructor and arguments of a constructor application (literals included).
    fn ctor_view(&mut self, e: ExprId) -> Option<(NameId, Vec<ExprId>)> {
        if let ExprKind::NatLit(n) = self.k.store.kind(e) {
            let v = self.k.store.nat(n).clone();
            if v.is_zero() {
                return Some((self.n.nat_zero, Vec::new()));
            }
            let p = self.k.store.mk_nat_lit(v.pred());
            return Some((self.n.nat_succ, vec![p]));
        }
        let (f, args) = self.k.store.app_args(e);
        let n = self.k.store.const_name(f)?;
        self.find(n)?.as_constructor()?;
        Some((n, args))
    }

    fn clear_hyp(&mut self, g: Goal, h: ExprId, span: Span) -> TF<Goal> {
        let used = g
            .scope
            .locals
            .iter()
            .any(|l| l.fvar != h && self.mentions(l.ty, h))
            || self.mentions(g.target, h);
        if used {
            return Ok(g);
        }
        let mut sc = g.scope.clone();
        sc.locals.retain(|l| l.fvar != h);
        let g2 = self.new_goal(sc, g.target);
        self.close(&g, g2.term).at_t(span)?;
        Ok(g2)
    }

    /// Simplifies the hypothesis `h : a == b`; `None` when the goal closed.
    pub fn solve_eq(&mut self, g: Goal, h: ExprId, span: Span) -> TF<Option<Goal>> {
        self.tick().at_t(span)?;
        let hty = match self.local_type(h) {
            Some(t) => self.instantiate(t),
            None => return Ok(Some(g)),
        };
        let (ty, a, b) = match self.match_eq(hty) {
            Some(x) => x,
            None => return Ok(Some(g)),
        };
        if a == b
            || (!self.has_mvar(a)
                && !self.has_mvar(b)
                && self.unify(a, b).at_t(span)?
                && !self.local_fvar(&g, a)
                && !self.local_fvar(&g, b))
        {
            return Ok(Some(self.clear_hyp(g, h, span)?));
        }
        if self.local_fvar(&g, a) && !self.mentions(b, a) {
            if let Some(r) = self.subst(g.clone(), a, b, h, true, span)? {
                return Ok(Some(r));
            }
        }
        if self.local_fvar(&g, b) && !self.mentions(a, b) {
            if let Some(r) = self.subst(g.clone(), b, a, h, false, span)? {
                return Ok(Some(r));
            }
        }
        let aw = self.whnf(a).at_t(span)?;
        let bw = self.whnf(b).at_t(span)?;
        if (aw != a || bw != b) && aw != bw {
            if self.local_fvar(&g, aw) && !self.mentions(bw, aw) {
                if let Some(r) = self.subst(g.clone(), aw, bw, h, true, span)? {
                    return Ok(Some(r));
                }
            }
            if self.local_fvar(&g, bw) && !self.mentions(aw, bw) {
                if let Some(r) = self.subst(g.clone(), bw, aw, h, false, span)? {
                    return Ok(Some(r));
                }
            }
        }
        let (ca, cb) = match (self.ctor_view(aw), self.ctor_view(bw)) {
            (Some(x), Some(y)) => (x, y),
            _ => return Ok(Some(g)),
        };
        let induct = match self.find(ca.0).and_then(|c| c.as_constructor()) {
            Some(c) => c.induct,
            None => return Ok(Some(g)),
        };
        let nc_name = self.k.store.name_append(induct, "noConfusion");
        if self.find(nc_name).is_none() {
            return Ok(Some(g));
        }
        let np = self
            .find(ca.0)
            .and_then(|c| c.as_constructor())
            .map(|c| c.num_params as usize)
            .unwrap_or(0);
        let (_, ilevels, iargs) = match self.inductive_head(ty).at_t(span)? {
            Some(x) => x,
            None => return Ok(Some(g)),
        };
        let params = iargs[..np.min(iargs.len())].to_vec();
        let tl = self.sort_level(g.target).at_t(span)?;
        let mut levels = vec![tl];
        levels.extend(ilevels);
        let nc = self.cnst(nc_name, &levels);
        let base = {
            let x = self.app(nc, &params);
            self.app(x, &[g.target, aw, bw, h])
        };
        if ca.0 != cb.0 {
            self.close(&g, base).at_t(span)?;
            return Ok(None);
        }
        let fa = ca.1[np.min(ca.1.len())..].to_vec();
        let fb = cb.1[np.min(cb.1.len())..].to_vec();
        if fa.len() != fb.len() {
            return Ok(Some(g));
        }
        let mut eqs = Vec::new();
        for (x, y) in fa.iter().zip(fb.iter()) {
            let xty = self.infer(*x).at_t(span)?;
            let eq = self.mk_eq(xty, *x, *y).at_t(span)?;
            eqs.push(self.mk_local("h_eq", eq, BinderInfo::Default));
        }
        let target = self.k.store.mk_pi_fvars(&eqs, g.target);
        let mut sc = g.scope.clone();
        sc.locals.retain(|l| l.fvar != h);
        let g2 = self.new_goal(sc, target);
        let proof = self.app(base, &[g2.term]);
        self.close(&g, proof).at_t(span)?;
        let mut cur = g2;
        for _ in 0..eqs.len() {
            cur = self.intro1(cur, Some("h_eq"), span)?;
            let hh = cur.scope.locals.last().map(|l| l.fvar).unwrap_or(cur.term);
            match self.solve_eq(cur, hh, span)? {
                Some(c) => cur = c,
                None => return Ok(None),
            }
        }
        Ok(Some(cur))
    }

    /// Eliminates the local `a` using `h : a == b` (or `b == a` when not `a_left`).
    pub fn subst(
        &mut self,
        g: Goal,
        a: ExprId,
        b: ExprId,
        h: ExprId,
        a_left: bool,
        span: Span,
    ) -> TF<Option<Goal>> {
        let pos = match g.scope.locals.iter().position(|l| l.fvar == a) {
            Some(p) => p,
            None => return Ok(None),
        };
        let mut deps: Vec<ExprId> = Vec::new();
        let mut dep_names = Vec::new();
        for l in g.scope.locals[pos + 1..].iter().cloned() {
            if l.fvar == h {
                continue;
            }
            if self.mentions(l.ty, a)
                || deps.iter().any(|&d| self.mentions(l.ty, d))
                || self.mentions(l.ty, h)
            {
                deps.push(l.fvar);
                dep_names.push(l.name.clone());
            }
        }
        if deps.iter().any(|&d| self.mentions(b, d)) || self.mentions(b, h) {
            return Ok(None);
        }
        let aty = self.infer(a).at_t(span)?;
        let g1 = self.k.store.mk_pi_fvars(&deps, g.target);
        let x = self.mk_local("x", aty, BinderInfo::Default);
        let eq_bx = self.mk_eq(aty, b, x).at_t(span)?;
        let e = self.mk_local("e", eq_bx, BinderInfo::Default);
        let g1x = {
            let abs = self.k.store.abstract_fvars(g1, &[a]);
            self.k.store.instantiate1(abs, x)
        };
        let motive = self.k.store.mk_lambda_fvars(&[x, e], g1x);
        let minor_target = {
            let abs = self.k.store.abstract_fvars(g1, &[a]);
            self.k.store.instantiate1(abs, b)
        };
        let mut sc = g.scope.clone();
        sc.locals
            .retain(|l| l.fvar != a && l.fvar != h && !deps.contains(&l.fvar));
        let g2 = self.new_goal(sc, minor_target);
        let la = self.sort_level(aty).at_t(span)?;
        let p_ba = if a_left {
            let c = self.cnst(self.n.eq_symm, &[la]);
            self.app(c, &[aty, a, b, h])
        } else {
            h
        };
        let zero = self.k.store.level_zero();
        let rec = self.cnst(self.n.eq_rec, &[zero, la]);
        let mut proof = self.app(rec, &[aty, b, motive, g2.term, a, p_ba]);
        proof = self.app(proof, &deps);
        self.close(&g, proof).at_t(span)?;
        let mut cur = g2;
        for n in &dep_names {
            cur = self.intro1(cur, Some(n), span)?;
        }
        Ok(Some(cur))
    }

    pub fn tac_abs(&mut self, g: &Goal, span: Span) -> TF<()> {
        let target = g.target;
        let hyps = g.scope.locals.clone();
        for l in hyps.iter().rev() {
            if l.kind == LocalKind::Hidden {
                continue;
            }
            let ty = self.instantiate(l.ty);
            let tyw = self.whnf(ty).at_t(span)?;
            if let Some((ind, _, _)) = self.inductive_head(tyw).at_t(span)? {
                let empty = self
                    .find(ind)
                    .and_then(|c| c.as_inductive())
                    .is_some_and(|i| i.ctors.is_empty() && i.num_indices == 0);
                if empty {
                    if ind == self.n.false_ {
                        let p = self.mk_false_elim(target, l.fvar).at_t(span)?;
                        return self.close(g, p).at_t(span);
                    }
                    let tl = self.sort_level(target).at_t(span)?;
                    let shape = self.rec_shape_const(ind, tl, target, span)?;
                    let p = self.app(shape, &[l.fvar]);
                    return self.close(g, p).at_t(span);
                }
            }
            if let Some(p) = self.match_not(ty) {
                for l2 in hyps.iter().rev() {
                    let snap = self.meta.snapshot();
                    if l2.fvar != l.fvar && self.unify(l2.ty, p).at_t(span)? {
                        let f = self.app(l.fvar, &[l2.fvar]);
                        let pr = self.mk_false_elim(target, f).at_t(span)?;
                        return self.close(g, pr).at_t(span);
                    }
                    self.meta.rollback(snap);
                }
                if let Some((ety, a, b)) = self.match_eq(p) {
                    if self.unify(a, b).at_t(span)? {
                        let r = self.mk_refl(ety, a).at_t(span)?;
                        let f = self.app(l.fvar, &[r]);
                        let pr = self.mk_false_elim(target, f).at_t(span)?;
                        return self.close(g, pr).at_t(span);
                    }
                }
            }
            if self.match_eq(ty).is_some() {
                let snap = self.meta.snapshot();
                let r = self.solve_eq(g.clone(), l.fvar, span);
                match r {
                    Ok(None) => return Ok(()),
                    _ => self.meta.rollback(snap),
                }
            }
        }
        tfail(span, "no contradiction among the hypotheses")
    }

    /// `I.rec (fun _ => target)` for an index-free inductive with no constructors.
    fn rec_shape_const(
        &mut self,
        ind: NameId,
        level: fol_kernel::LevelId,
        target: ExprId,
        span: Span,
    ) -> TF<ExprId> {
        let ity = self.cnst(ind, &[]);
        let w = self.mk_local("_", ity, BinderInfo::Default);
        let motive = self.k.store.mk_lambda_fvars(&[w], target);
        let shape = self.rec_shape(ind, &[], &[], motive, level).at_t(span)?;
        Ok(shape.head)
    }

    pub fn tac_spl(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let g = st.goals.remove(0);
        let target = self.instantiate(g.target);
        let major = match self.find_split(target) {
            Some(m) => m,
            None => {
                return tfail(
                    t.span,
                    "nothing to split: no `when`, `if`, or recursor in the goal",
                )
            }
        };
        let (g, x) = if self.local_fvar(&g, major) {
            (g, major)
        } else {
            self.generalize_eq(g, major, t.span)?
        };
        let names = |_: &CtorKey| Vec::new();
        let branches = self.cases_core(g, x, false, &names, &[], t.span)?;
        let mut open = Vec::new();
        for (_, bg) in branches {
            if let Some(bg) = bg {
                let simp = self.iota_simp(bg.target).at_t(t.span)?;
                if simp != bg.target {
                    let g2 = self.new_goal(bg.scope.clone(), simp);
                    self.close(&bg, g2.term).at_t(t.span)?;
                    open.push(g2);
                } else {
                    open.push(bg);
                }
            }
        }
        st.goals.splice(0..0, open);
        Ok(())
    }

    /// The first recursor (or `ite`) application in `e` stuck on a non-constructor.
    fn find_split(&mut self, e: ExprId) -> Option<ExprId> {
        let mut found = None;
        let mut cands = Vec::new();
        self.k.store.find_expr(e, &mut |s, x| {
            if matches!(s.kind(x), ExprKind::App(..)) && !s.has_loose_bvars(x) {
                cands.push(x);
            }
            false
        });
        for x in cands {
            if let Some(m) = self.split_major(x) {
                let mw = match self.whnf(m) {
                    Ok(w) => w,
                    Err(_) => continue,
                };
                if self.ctor_view(mw).is_none() {
                    found = Some(m);
                    break;
                }
            }
        }
        found
    }

    fn split_major(&self, x: ExprId) -> Option<ExprId> {
        let (f, args) = self.k.store.app_args(x);
        let n = self.k.store.const_name(f)?;
        if n == self.n.ite && args.len() >= 5 {
            return Some(args[2]);
        }
        let info = self.find(n)?;
        if let ConstantKind::Recursor(r) = &info.kind {
            let i = r.major_idx();
            if i < args.len() {
                return Some(args[i]);
            }
        }
        None
    }

    /// Reduces recursor and `ite` applications whose major premise is a constructor.
    pub fn iota_simp(&mut self, e: ExprId) -> Result<ExprId, Fail> {
        let e = self.instantiate(e);
        let mut cands = Vec::new();
        self.k.store.find_expr(e, &mut |s, x| {
            if matches!(s.kind(x), ExprKind::App(..)) && !s.has_loose_bvars(x) {
                cands.push(x);
            }
            false
        });
        let mut map = Vec::new();
        for x in cands {
            if let Some(m) = self.split_major(x) {
                let mw = self.whnf(m)?;
                if self.ctor_view(mw).is_some() {
                    let unfolded = self
                        .unfold_head(x, crate::engine::Transparency::Default)
                        .filter(|_| {
                            self.k
                                .store
                                .is_const_named(self.k.store.app_fn(x), self.n.ite)
                        })
                        .unwrap_or(x);
                    let r = self.whnf_core(unfolded)?;
                    map.push((x, r));
                }
            }
        }
        if map.is_empty() {
            return Ok(e);
        }
        let r = self.k.store.replace(e, &mut |_, x, _| {
            map.iter().find(|(a, _)| *a == x).map(|p| p.1)
        });
        Ok(self.head_beta_deep(r))
    }
}
