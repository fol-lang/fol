//! Bidirectional elaboration of pre-terms into kernel terms.

use fol_kernel::{BinderInfo, ExprId, ExprKind, LevelId, NameId, Nat};

use crate::engine::{Engine, Fail, Transparency, FR};
use crate::meta::MVarKind;
use crate::names::kernel_path;
use crate::pre::*;
use crate::scope::{fail_at, At, LocalKind, Lookup, Scope, ER};

/// The numeric tower of propositions: `nat` is below `big`, and every integer
/// width (`int`, `i8`, `u64`, ...), named by its kernel type, promotes to `big`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NumClass {
    Nat,
    Int,
    Width(NameId),
    Other,
}

/// The common type of a group of operands, its class, and the coerced operands.
type Leaves = (ExprId, NumClass, Vec<(ExprId, ExprId)>);

enum ATree<'t> {
    Leaf(&'t Term),
    Num(&'t Term, &'t str),
    Bin(BinOp, Box<ATree<'t>>, Box<ATree<'t>>),
    Neg(Box<ATree<'t>>),
}

fn atree(t: &Term) -> ATree<'_> {
    match &t.kind {
        TermKind::Binary { op, lhs, rhs }
            if matches!(
                op,
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
            ) =>
        {
            ATree::Bin(*op, Box::new(atree(lhs)), Box::new(atree(rhs)))
        }
        TermKind::Unary {
            op: UnOp::Neg,
            operand,
        } => ATree::Neg(Box::new(atree(operand))),
        TermKind::Num(s) => ATree::Num(t, s),
        _ => ATree::Leaf(t),
    }
}

fn leaves<'t>(a: &ATree<'t>, out: &mut Vec<&'t Term>) {
    match a {
        ATree::Leaf(t) => out.push(t),
        ATree::Num(..) => {}
        ATree::Bin(_, l, r) => {
            leaves(l, out);
            leaves(r, out);
        }
        ATree::Neg(x) => leaves(x, out),
    }
}

impl Engine {
    /// Elaborates `t`, checking it against `expected` when given; returns `(term, type)`.
    pub fn elab(
        &mut self,
        sc: &mut Scope,
        t: &Term,
        expected: Option<ExprId>,
    ) -> ER<(ExprId, ExprId)> {
        self.tick().at(t.span)?;
        let (e, ty) = self.elab_core(sc, t, expected)?;
        match expected {
            Some(exp) => {
                let e2 = self.ensure_has_type(e, ty, exp, t.span)?;
                Ok((e2, exp))
            }
            None => Ok((e, ty)),
        }
    }

    pub fn elab_against(&mut self, sc: &mut Scope, t: &Term, expected: ExprId) -> ER<ExprId> {
        Ok(self.elab(sc, t, Some(expected))?.0)
    }

    pub fn elab_type(&mut self, sc: &mut Scope, t: &Term) -> ER<ExprId> {
        let (e, ty) = self.elab(sc, t, None)?;
        let tyw = self.whnf(ty).at(t.span)?;
        if !matches!(self.k.store.kind(tyw), ExprKind::Sort(_)) {
            let shown = self.show(e);
            return fail_at(t.span, format!("`{shown}` is not a type"));
        }
        Ok(e)
    }

    pub fn elab_prop(&mut self, sc: &mut Scope, t: &Term) -> ER<ExprId> {
        let p = self.prop();
        let mark = self.pending_calls.len();
        let r = self.elab_against(sc, t, p)?;
        self.wrap_pending(mark, r).at(t.span)
    }

    /// Unifies `ty` with `expected`, or inserts a coercion.
    pub fn ensure_has_type(
        &mut self,
        e: ExprId,
        ty: ExprId,
        expected: ExprId,
        span: Span,
    ) -> ER<ExprId> {
        if self.unify(ty, expected).at(span)? {
            return Ok(e);
        }
        if let Some(c) = self.coerce(e, ty, expected).at(span)? {
            return Ok(c);
        }
        if let Some((t, _)) = self.peel_out(ty) {
            if self.peel_out(expected).is_none() {
                let v = self.pend_call(e, t);
                return self.ensure_has_type(v, t, expected, span);
            }
        }
        let (se, st, sx) = (self.show(e), self.show(ty), self.show(expected));
        fail_at(
            span,
            format!("type mismatch: `{se}` has type `{st}` but is expected to have type `{sx}`"),
        )
    }

    pub fn num_class(&mut self, ty: ExprId) -> NumClass {
        let ty = self.instantiate(ty);
        let t = match self.whnf(ty) {
            Ok(t) => t,
            Err(_) => return NumClass::Other,
        };
        match self.k.store.const_name(t) {
            Some(n) if n == self.n.nat => NumClass::Nat,
            Some(n) if n == self.n.int => NumClass::Int,
            Some(n) if self.n.width(n).is_some() => NumClass::Width(n),
            _ => NumClass::Other,
        }
    }

    /// `bol` to `prp` as `b == true`, `nat` to `big`, every width to `big`.
    pub fn coerce(&mut self, e: ExprId, from: ExprId, to: ExprId) -> FR<Option<ExprId>> {
        let to_w = self.whnf(to)?;
        let from_w = self.whnf(from)?;
        if to_w == self.prop() && self.k.store.is_const_named(from_w, self.n.bool_) {
            return Ok(Some(self.bool_to_prop(e)?));
        }
        match (self.num_class(from_w), self.num_class(to_w)) {
            (NumClass::Nat, NumClass::Int) => Ok(Some(self.nat_to_int(e))),
            (NumClass::Width(k), NumClass::Int) => Ok(Some(self.k.store.mk_proj(k, 0, e))),
            _ => Ok(None),
        }
    }

    pub fn nat_to_int(&mut self, e: ExprId) -> ExprId {
        let c = self.cnst(self.n.int_of_nat, &[]);
        self.app(c, &[e])
    }

    fn elab_core(
        &mut self,
        sc: &mut Scope,
        t: &Term,
        expected: Option<ExprId>,
    ) -> ER<(ExprId, ExprId)> {
        let span = t.span;
        let numeral = matches!(&t.kind, TermKind::Num(_))
            || matches!(&t.kind, TermKind::Unary { op: UnOp::Neg, operand } if matches!(operand.kind, TermKind::Num(_)));
        if let (true, Some(exp)) = (numeral, expected) {
            if let NumClass::Width(k) = self.num_class(exp) {
                if let Some(x) = self.width_numeral(k, t)? {
                    let ty = self.cnst(k, &[]);
                    return Ok((x, ty));
                }
            }
        }
        match &t.kind {
            TermKind::Name(path) => {
                let (f, fty) = self.resolve_name(sc, path, expected)?;
                self.apply_args(sc, f, fty, &[], expected, span, true)
            }
            TermKind::Num(s) => self.elab_num(s, expected, span),
            TermKind::Bool(b) => {
                let want_prop = match expected {
                    Some(x) => {
                        let x = self.instantiate(x);
                        x == self.prop()
                    }
                    None => false,
                };
                if want_prop {
                    let c = if *b {
                        self.true_prop()
                    } else {
                        self.false_prop()
                    };
                    Ok((c, self.prop()))
                } else {
                    let n = if *b {
                        self.n.bool_true
                    } else {
                        self.n.bool_false
                    };
                    let c = self.cnst(n, &[]);
                    Ok((c, self.bool_ty()))
                }
            }
            TermKind::Str(s) => self.elab_str_lit(s, span, expected),
            TermKind::Prp => {
                let one = self.k.store.wk.one;
                let ty = self.k.store.mk_sort(one);
                Ok((self.prop(), ty))
            }
            TermKind::Hole => {
                let ty = match expected {
                    Some(x) => x,
                    None => {
                        let l = self.fresh_level();
                        let s = self.k.store.mk_sort(l);
                        let ctx = sc.fvars();
                        self.fresh_mvar(&ctx, s, MVarKind::Natural).0
                    }
                };
                let ctx = sc.fvars();
                let (m, _) = self.fresh_mvar(&ctx, ty, MVarKind::Natural);
                Ok((m, ty))
            }
            TermKind::App { func, args } => {
                if let Some(r) = self.try_rel_type(sc, func, args)? {
                    return Ok(r);
                }
                if let TermKind::Name(p) = &func.kind {
                    if p.is_single() && p.last().starts_with('.') {
                        if let Some(r) = self.elab_outcome(sc, p.last(), args, span)? {
                            return Ok(r);
                        }
                    }
                }
                if let Some(r) = self.try_rec_call(sc, func, args, span)? {
                    return Ok(r);
                }
                let (f, fty) = match &func.kind {
                    TermKind::Name(path) => self.resolve_name(sc, path, expected)?,
                    _ => self.elab_head(sc, func)?,
                };
                self.apply_args(sc, f, fty, args, expected, span, true)
            }
            TermKind::Inst { func, args } => {
                if let Some(r) = self.try_rel_type(sc, func, args)? {
                    return Ok(r);
                }
                let (f, fty) = self.elab_head(sc, t)?;
                self.apply_args(sc, f, fty, &[], expected, span, true)
            }
            TermKind::Binary { op, lhs, rhs } => self.elab_binary(sc, *op, lhs, rhs, t, expected),
            TermKind::Unary { op, operand } => match op {
                UnOp::Not => {
                    let (a, aty) = self.elab(sc, operand, None)?;
                    let is_bool = {
                        let w = self.whnf(aty).at(span)?;
                        self.k.store.is_const_named(w, self.n.bool_)
                    };
                    let want_prop = expected.is_some_and(|x| {
                        let x = self.instantiate(x);
                        x == self.prop()
                    });
                    if is_bool && !want_prop {
                        let c = self.cnst(self.n.bool_not, &[]);
                        Ok((self.app(c, &[a]), self.bool_ty()))
                    } else {
                        let p = self.prop();
                        let mark = self.pending_calls.len();
                        let a = self.ensure_has_type(a, aty, p, operand.span)?;
                        let a = self.wrap_pending(mark, a).at(operand.span)?;
                        Ok((self.mk_not(a), self.prop()))
                    }
                }
                UnOp::Neg => self.elab_arith(sc, t, expected),
            },
            TermKind::Quant {
                quant,
                binders,
                body,
            } => self.elab_quant(sc, *quant, binders, body, span),
            TermKind::When { scrutinee, arms } => {
                self.elab_when(sc, scrutinee, arms, expected, span)
            }
            TermKind::If { cond, then_, else_ } => {
                self.elab_if(sc, cond, then_, else_, expected, span)
            }
            TermKind::Seq(items) => self.elab_seq(sc, items, expected, span),
            TermKind::Field { base, field } => self.elab_field(sc, base, field, span),
            TermKind::Lambda { binders, body } => {
                let marks = sc.marks();
                let mut xs = Vec::new();
                for b in binders {
                    let ty = self.elab_type(sc, &b.ty)?;
                    let x = self.mk_local(&b.name.text, ty, BinderInfo::Default);
                    sc.push(x, &b.name.text, ty, LocalKind::Param);
                    xs.push(x);
                }
                let r = self.elab(sc, body, None);
                sc.truncate(marks.0, marks.1);
                let (b, bty) = r?;
                let lam = self.k.store.mk_lambda_fvars(&xs, b);
                let pi = self.k.store.mk_pi_fvars(&xs, bty);
                Ok((lam, pi))
            }
            TermKind::Ascribe { term, ty } => {
                let ty = self.elab_type(sc, ty)?;
                let e = self.elab_against(sc, term, ty)?;
                Ok((e, ty))
            }
        }
    }

    /// The function at the head of an application, without implicit arguments.
    pub fn elab_head(&mut self, sc: &mut Scope, func: &Term) -> ER<(ExprId, ExprId)> {
        match &func.kind {
            TermKind::Name(path) => self.resolve_name(sc, path, None),
            TermKind::Inst { func: f, args } => {
                let (mut h, mut hty) = self.elab_head(sc, f)?;
                for a in args {
                    let t = self.whnf_pi(hty).at(a.span)?;
                    let (d, b) = match self.k.store.kind(t) {
                        ExprKind::Pi(_, _, d, b) => (d, b),
                        _ => return fail_at(a.span, "too many explicit generic arguments"),
                    };
                    let v = self.elab_against(sc, a, d)?;
                    h = self.app(h, &[v]);
                    hty = self.k.store.instantiate1(b, v);
                }
                Ok((h, hty))
            }
            _ => self.elab(sc, func, None),
        }
    }

    /// Looks a path up: locals, then globals (with the scope's namespace), then
    /// constructors of the expected type.
    pub fn resolve_name(
        &mut self,
        sc: &mut Scope,
        path: &Path,
        expected: Option<ExprId>,
    ) -> ER<(ExprId, ExprId)> {
        if path.is_single() {
            match sc.lookup(path.last()) {
                Some(Lookup::Local(x)) | Some(Lookup::Alias(x)) => {
                    let ty = self.infer(x).at(path.span)?;
                    return Ok((x, ty));
                }
                None => {}
            }
        }
        if let Some(n) = self.resolve_global(sc, path) {
            return self.const_with_fresh_levels(n).at(path.span);
        }
        if let (Some(exp), true) = (expected, path.is_single()) {
            if let Some(n) = self.ctor_of_expected(exp, path.last()) {
                return self.const_with_fresh_levels(n).at(path.span);
            }
        }
        fail_at(path.span, format!("unknown name `{}`", path.joined()))
    }

    pub fn resolve_global(&mut self, sc: &Scope, path: &Path) -> Option<NameId> {
        for i in (0..=sc.namespace.len()).rev() {
            let mut segs: Vec<String> = sc.namespace[..i].to_vec();
            segs.extend(path.segments.iter().cloned());
            let k = kernel_path(&segs);
            let n = self.k.store.name(&k);
            if self.k.env.contains(n) {
                return Some(n);
            }
        }
        None
    }

    fn ctor_of_expected(&mut self, expected: ExprId, name: &str) -> Option<NameId> {
        let (ind, _, _) = self.inductive_head(expected).ok()??;
        let c = self.k.store.name_append(ind, name);
        self.k.env.find(c)?.as_constructor()?;
        Some(c)
    }

    /// Applies `f : fty` to explicit `args`, inserting implicit and instance
    /// arguments; with `eager` the implicit binders before the next explicit one
    /// are filled as well.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_args(
        &mut self,
        sc: &mut Scope,
        f: ExprId,
        fty: ExprId,
        args: &[Term],
        expected: Option<ExprId>,
        span: Span,
        eager: bool,
    ) -> ER<(ExprId, ExprId)> {
        let ctx = sc.fvars();
        let mut f = f;
        let f_orig = f;
        let mut fty = fty;
        let mut slots: Vec<(ExprId, usize, BinderInfo)> = Vec::new();
        let mut slot_vals: Vec<ExprId> = Vec::new();
        let mut consumed = 0;
        loop {
            let t = if matches!(self.k.store.kind(fty), ExprKind::Pi(..)) {
                fty
            } else if consumed < args.len() || eager {
                self.whnf(fty).at(span)?
            } else {
                fty
            };
            let (bi, d, b) = match self.k.store.kind(t) {
                ExprKind::Pi(_, bi, d, b) => (bi, d, b),
                _ => {
                    if consumed < args.len() {
                        let shown = self.show(f);
                        return fail_at(
                            span,
                            format!("`{shown}` is applied to too many arguments"),
                        );
                    }
                    break;
                }
            };
            let explicit = bi == BinderInfo::Default;
            if consumed == args.len() && (explicit || !eager) {
                break;
            }
            let kind = if bi == BinderInfo::InstImplicit {
                MVarKind::Instance
            } else {
                MVarKind::Natural
            };
            let d = self.instantiate(d);
            let (m, mid) = self.fresh_mvar(&ctx, d, kind);
            f = self.app(f, &[m]);
            fty = self.k.store.instantiate1(b, m);
            slots.push((m, mid, bi));
            slot_vals.push(m);
            if explicit {
                consumed += 1;
            }
        }
        if let Some(exp) = expected {
            if !args.is_empty() {
                let _ = self.unify(fty, exp).at(span)?;
            }
        }
        let mut ai = 0;
        let mut replaced = false;
        for (si, &(m, _, bi)) in slots.iter().enumerate() {
            if bi != BinderInfo::Default {
                continue;
            }
            let mty = self.infer(m).at(span)?;
            let pending_before = self.pending_calls.len();
            let a = self.elab_against(sc, &args[ai], mty)?;
            if !self.unify(m, a).at(args[ai].span)? {
                let aty = self.infer(a).at(args[ai].span)?;
                if self.pending_calls.len() > pending_before
                    && self.unify(mty, aty).at(args[ai].span)?
                {
                    slot_vals[si] = a;
                    replaced = true;
                } else {
                    let shown = self.show(a);
                    return fail_at(args[ai].span, format!("argument `{shown}` does not fit"));
                }
            }
            ai += 1;
        }
        for &(m, mid, bi) in &slots {
            if bi == BinderInfo::InstImplicit && !self.meta.is_assigned(mid) {
                let ity = self.infer(m).at(span)?;
                match self.synth_instance(sc, ity).at(span)? {
                    Some(v) => {
                        if !self.unify(m, v).at(span)? {
                            return fail_at(span, "instance does not fit");
                        }
                    }
                    None => {
                        let shown = self.show(ity);
                        return fail_at(span, format!("no instance of `{shown}`"));
                    }
                }
            }
        }
        let f = if replaced {
            let vals: Vec<ExprId> = slot_vals.into_iter().map(|v| self.instantiate(v)).collect();
            let head = self.instantiate(f_orig);
            self.app(head, &vals)
        } else {
            self.instantiate(f)
        };
        let fty = self.instantiate(fty);
        Ok((f, fty))
    }

    /// Local instance hypotheses first, then the global instance table.
    pub fn synth_instance(&mut self, sc: &Scope, ty: ExprId) -> FR<Option<ExprId>> {
        let ty = self.instantiate(ty);
        for l in sc.locals.iter().rev() {
            if l.kind == LocalKind::Inst && self.unify(l.ty, ty)? {
                return Ok(Some(l.fvar));
            }
        }
        let insts = self.globals.instances.clone();
        let mut generic = Vec::new();
        for i in insts {
            let (c, cty) = self.const_with_fresh_levels(i)?;
            if matches!(
                self.k.store.kind(cty),
                ExprKind::Pi(_, BinderInfo::Implicit, ..)
            ) {
                generic.push((c, cty));
                continue;
            }
            if self.unify(cty, ty)? {
                return Ok(Some(c));
            }
        }
        let ctx = sc.fvars();
        for (c, cty) in generic {
            let snap = self.meta.snapshot();
            let (mut c, mut cty) = (c, cty);
            while let ExprKind::Pi(_, BinderInfo::Implicit, d, b) = self.k.store.kind(cty) {
                let (m, _) = self.fresh_mvar(&ctx, d, MVarKind::Natural);
                c = self.app(c, &[m]);
                cty = self.k.store.instantiate1(b, m);
            }
            if self.unify(cty, ty)? {
                return Ok(Some(self.instantiate(c)));
            }
            self.meta.rollback(snap);
        }
        Ok(None)
    }

    fn elab_num(&mut self, s: &str, expected: Option<ExprId>, span: Span) -> ER<(ExprId, ExprId)> {
        let v = match Nat::parse_decimal(s) {
            Some(v) => v,
            None => return fail_at(span, "bad numeral"),
        };
        let lit = self.k.store.mk_nat_lit(v);
        let class = match expected {
            Some(x) => {
                let x = self.instantiate(x);
                if self.meta.head_mvar(&self.k.store, x).is_some() {
                    NumClass::Nat
                } else {
                    self.num_class(x)
                }
            }
            None => NumClass::Nat,
        };
        match class {
            NumClass::Int | NumClass::Width(_) => Ok((self.nat_to_int(lit), self.int_ty())),
            _ => Ok((lit, self.nat_ty())),
        }
    }

    fn elab_binary(
        &mut self,
        sc: &mut Scope,
        op: BinOp,
        lhs: &Term,
        rhs: &Term,
        whole: &Term,
        expected: Option<ExprId>,
    ) -> ER<(ExprId, ExprId)> {
        let span = whole.span;
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                self.elab_arith(sc, whole, expected)
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                self.elab_rel(sc, op, lhs, rhs, span)
            }
            BinOp::And | BinOp::Or | BinOp::Xor => {
                let (a, aty) = self.elab(sc, lhs, None)?;
                let (b, bty) = self.elab(sc, rhs, None)?;
                let want_prop = expected.is_some_and(|x| {
                    let x = self.instantiate(x);
                    x == self.prop()
                });
                let a_bool = self.is_bool(aty).at(span)?;
                let b_bool = self.is_bool(bty).at(span)?;
                if a_bool && b_bool && !want_prop {
                    let n = match op {
                        BinOp::And => self.n.bool_and,
                        BinOp::Or => self.n.bool_or,
                        _ => self.n.bool_xor,
                    };
                    let c = self.cnst(n, &[]);
                    return Ok((self.app(c, &[a, b]), self.bool_ty()));
                }
                let p = self.prop();
                let mark = self.pending_calls.len();
                let a = self.ensure_has_type(a, aty, p, lhs.span)?;
                let a = self.wrap_pending(mark, a).at(lhs.span)?;
                let b = self.ensure_has_type(b, bty, p, rhs.span)?;
                let b = self.wrap_pending(mark, b).at(rhs.span)?;
                let r = match op {
                    BinOp::And => self.mk_and(a, b),
                    BinOp::Or => self.mk_or(a, b),
                    _ => {
                        let c = self.cnst(self.n.xor, &[]);
                        self.app(c, &[a, b])
                    }
                };
                Ok((r, self.prop()))
            }
            BinOp::Iff => {
                let a = self.elab_prop(sc, lhs)?;
                let b = self.elab_prop(sc, rhs)?;
                Ok((self.mk_iff(a, b), self.prop()))
            }
            BinOp::Imp => {
                let a = self.elab_type_or_prop(sc, lhs)?;
                let anon = self.k.store.name("_h");
                let x = self.k.store.mk_local(anon, a, BinderInfo::Default);
                sc.push(x, "", a, LocalKind::Hidden);
                let r = self.elab_type_or_prop(sc, rhs);
                sc.locals.pop();
                let b = r?;
                let pi = self.k.store.mk_pi_fvars(&[x], b);
                let ty = self.infer(pi).at(span)?;
                Ok((pi, ty))
            }
        }
    }

    fn is_bool(&mut self, ty: ExprId) -> FR<bool> {
        let w = self.whnf(ty)?;
        Ok(self.k.store.is_const_named(w, self.n.bool_))
    }

    /// A type or proposition, coercing a `bol` value to `b == true`.
    pub fn elab_type_or_prop(&mut self, sc: &mut Scope, t: &Term) -> ER<ExprId> {
        if let TermKind::Bool(_) = t.kind {
            return self.elab_prop(sc, t);
        }
        let mark = self.pending_calls.len();
        let (e, ty) = self.elab(sc, t, None)?;
        if self.is_bool(ty).at(t.span)? {
            let p = self.bool_to_prop(e).at(t.span)?;
            return self.wrap_pending(mark, p).at(t.span);
        }
        if self.peel_out(ty).is_some() {
            let p = self.prop();
            let r = self.ensure_has_type(e, ty, p, t.span)?;
            return self.wrap_pending(mark, r).at(t.span);
        }
        if self.pending_calls.len() > mark {
            return self.wrap_pending(mark, e).at(t.span);
        }
        let w = self.whnf(ty).at(t.span)?;
        if matches!(self.k.store.kind(w), ExprKind::Sort(_)) {
            return Ok(e);
        }
        let shown = self.show(e);
        fail_at(
            t.span,
            format!("`{shown}` is neither a type nor a proposition"),
        )
    }

    /// Elaborates arithmetic and relation operands: every leaf is coerced to the
    /// largest numeric type among them (so `int` and `nat` arithmetic is exact in `big`).
    fn elab_leaves(
        &mut self,
        sc: &mut Scope,
        trees: &[&ATree],
        expected: Option<ExprId>,
    ) -> ER<Leaves> {
        let mut ls = Vec::new();
        for t in trees {
            leaves(t, &mut ls);
        }
        let mut elab = Vec::new();
        for l in &ls {
            elab.push(self.elab(sc, l, None)?);
        }
        let mut target: Option<ExprId> = None;
        let mut class = NumClass::Nat;
        let mut any_int = false;
        for (_, ty) in &elab {
            let ty_i = self.instantiate(*ty);
            if self
                .meta
                .head_mvar(&self.k.store, ty_i)
                .is_some_and(|m| !self.meta.is_assigned(m))
            {
                continue;
            }
            let ty = &self.peel_out(ty_i).map(|x| x.0).unwrap_or(ty_i);
            match self.num_class(*ty) {
                NumClass::Int | NumClass::Width(_) => any_int = true,
                NumClass::Nat => {}
                NumClass::Other => {
                    if target.is_none() {
                        target = Some(*ty);
                    }
                }
            }
        }
        if let Some(exp) = expected {
            if self.num_class(exp) == NumClass::Int {
                any_int = true;
            }
        }
        let target_ty = match target {
            Some(t) => {
                class = self.num_class(t);
                if class == NumClass::Other || class == NumClass::Nat {
                    t
                } else {
                    class = NumClass::Int;
                    self.int_ty()
                }
            }
            None if any_int => {
                class = NumClass::Int;
                self.int_ty()
            }
            None => self.nat_ty(),
        };
        let mut out = Vec::new();
        for ((e, ty), l) in elab.into_iter().zip(ls.iter()) {
            let e2 = self.ensure_has_type(e, ty, target_ty, l.span)?;
            out.push((e2, target_ty));
        }
        Ok((target_ty, class, out))
    }

    fn build_tree(
        &mut self,
        t: &ATree,
        ty: ExprId,
        class: NumClass,
        leaves: &mut std::vec::IntoIter<(ExprId, ExprId)>,
        span: Span,
    ) -> ER<ExprId> {
        match t {
            ATree::Leaf(_) => Ok(leaves.next().map(|l| l.0).unwrap_or(ty)),
            ATree::Num(term, s) => Ok(self.elab_num(s, Some(ty), term.span)?.0),
            ATree::Neg(x) => {
                let a = self.build_tree(x, ty, class, leaves, span)?;
                if class != NumClass::Int {
                    return fail_at(span, "negation needs `big`");
                }
                let c = self.cnst(self.n.int_neg, &[]);
                Ok(self.app(c, &[a]))
            }
            ATree::Bin(op, l, r) => {
                let a = self.build_tree(l, ty, class, leaves, span)?;
                let b = self.build_tree(r, ty, class, leaves, span)?;
                let n = match (class, op) {
                    (NumClass::Nat, BinOp::Add) => self.n.nat_add,
                    (NumClass::Nat, BinOp::Sub) => self.n.nat_sub,
                    (NumClass::Nat, BinOp::Mul) => self.n.nat_mul,
                    (NumClass::Nat, BinOp::Div) => self.n.nat_div,
                    (NumClass::Nat, BinOp::Mod) => self.n.nat_mod,
                    (NumClass::Int, BinOp::Add) => self.n.int_add,
                    (NumClass::Int, BinOp::Sub) => self.n.int_sub,
                    (NumClass::Int, BinOp::Mul) => self.n.int_mul,
                    (NumClass::Int, BinOp::Div) => self.k.store.name("Int.tdiv"),
                    (NumClass::Int, BinOp::Mod) => self.k.store.name("Int.tmod"),
                    _ => {
                        let shown = self.show(ty);
                        return fail_at(
                            span,
                            format!("`{}` is not defined on `{shown}`", op.symbol()),
                        );
                    }
                };
                let c = self.cnst(n, &[]);
                Ok(self.app(c, &[a, b]))
            }
        }
    }

    fn elab_arith(
        &mut self,
        sc: &mut Scope,
        t: &Term,
        expected: Option<ExprId>,
    ) -> ER<(ExprId, ExprId)> {
        let tree = atree(t);
        let (ty, class, ls) = self.elab_leaves(sc, &[&tree], expected)?;
        let mut it = ls.into_iter();
        let e = self.build_tree(&tree, ty, class, &mut it, t.span)?;
        Ok((e, ty))
    }

    fn elab_rel(
        &mut self,
        sc: &mut Scope,
        op: BinOp,
        lhs: &Term,
        rhs: &Term,
        span: Span,
    ) -> ER<(ExprId, ExprId)> {
        let lt = atree(lhs);
        let rt = atree(rhs);
        let mark = self.pending_calls.len();
        let (r, p) = self.elab_rel_core(sc, op, lhs, rhs, &lt, &rt, span)?;
        let r = self.wrap_pending(mark, r).at(span)?;
        Ok((r, p))
    }

    #[allow(clippy::too_many_arguments)]
    fn elab_rel_core(
        &mut self,
        sc: &mut Scope,
        op: BinOp,
        lhs: &Term,
        rhs: &Term,
        lt: &ATree,
        rt: &ATree,
        span: Span,
    ) -> ER<(ExprId, ExprId)> {
        let (ty, class, ls) = self.elab_leaves(sc, &[lt, rt], None)?;
        let mut it = ls.into_iter();
        let a = self.build_tree(lt, ty, class, &mut it, lhs.span)?;
        let b = self.build_tree(rt, ty, class, &mut it, rhs.span)?;
        let p = self.prop();
        let r = match op {
            BinOp::Eq => self.mk_eq(ty, a, b).at(span)?,
            BinOp::Ne => {
                let e = self.mk_eq(ty, a, b).at(span)?;
                self.mk_not(e)
            }
            _ => {
                let (x, y) = match op {
                    BinOp::Gt | BinOp::Ge => (b, a),
                    _ => (a, b),
                };
                let strict = matches!(op, BinOp::Lt | BinOp::Gt);
                match class {
                    NumClass::Nat | NumClass::Int => {
                        let n = match (class, strict) {
                            (NumClass::Nat, false) => self.n.nat_le,
                            (NumClass::Nat, true) => self.n.nat_lt,
                            (_, false) => self.n.int_le,
                            (_, true) => self.n.int_lt,
                        };
                        let c = self.cnst(n, &[]);
                        self.app(c, &[x, y])
                    }
                    _ => self.ord_relation(sc, ty, strict, x, y, span)?,
                }
            }
        };
        Ok((r, p))
    }

    /// `ord.le T inst a b` for a generic `T` with an `ord` instance.
    fn ord_relation(
        &mut self,
        sc: &mut Scope,
        ty: ExprId,
        strict: bool,
        a: ExprId,
        b: ExprId,
        span: Span,
    ) -> ER<ExprId> {
        let l = self.sort_level(ty).at(span)?;
        let u = self.fresh_level();
        let su = self.k.store.level_succ(u);
        if !self.unify_level(su, l).at(span)? {
            return fail_at(span, "an ordered type must be a `Type`");
        }
        let ord = self.cnst(self.n.ord, &[u]);
        let cls = self.app(ord, &[ty]);
        let inst = match self.synth_instance(sc, cls).at(span)? {
            Some(i) => i,
            None => {
                let shown = self.show(ty);
                return fail_at(
                    span,
                    format!("`{shown}` has no `ord` instance (add the bound `T: ord`)"),
                );
            }
        };
        let n = if strict { self.n.ord_lt } else { self.n.ord_le };
        let c = self.cnst(n, &[u]);
        Ok(self.app(c, &[ty, inst, a, b]))
    }

    fn elab_quant(
        &mut self,
        sc: &mut Scope,
        quant: Quant,
        binders: &[Binder],
        body: &Term,
        span: Span,
    ) -> ER<(ExprId, ExprId)> {
        let marks = sc.marks();
        let mut xs = Vec::new();
        let mut tys = Vec::new();
        for b in binders {
            let ty = match self.elab_type(sc, &b.ty) {
                Ok(t) => t,
                Err(e) => {
                    sc.truncate(marks.0, marks.1);
                    return Err(e);
                }
            };
            let x = self.mk_local(&b.name.text, ty, BinderInfo::Default);
            sc.push(x, &b.name.text, ty, LocalKind::Param);
            xs.push(x);
            tys.push(ty);
        }
        let r = match quant {
            Quant::All => self.elab_type_or_prop(sc, body),
            Quant::Exi => self.elab_prop(sc, body),
        };
        sc.truncate(marks.0, marks.1);
        let b = r?;
        match quant {
            Quant::All => {
                let pi = self.k.store.mk_pi_fvars(&xs, b);
                let ty = self.infer(pi).at(span)?;
                Ok((pi, ty))
            }
            Quant::Exi => {
                let mut acc = b;
                for (x, ty) in xs.iter().zip(tys.iter()).rev() {
                    let lam = self.k.store.mk_lambda_fvars(&[*x], acc);
                    acc = self.mk_exists(*ty, lam).at(span)?;
                }
                Ok((acc, self.prop()))
            }
        }
    }

    fn elab_if(
        &mut self,
        sc: &mut Scope,
        cond: &Term,
        then_: &Term,
        else_: &Term,
        expected: Option<ExprId>,
        span: Span,
    ) -> ER<(ExprId, ExprId)> {
        if sc.wf.is_some() {
            return self.wf_if(sc, cond, then_, else_, expected, span);
        }
        let (c, cty) = self.elab(sc, cond, None)?;
        let (a, aty) = self.elab(sc, then_, expected)?;
        let b = self.elab_against(sc, else_, aty)?;
        let l = self.sort_level(aty).at(span)?;
        if self.is_bool(cty).at(span)? {
            let rec = self.k.store.name("Bool.rec");
            let r = self.cnst(rec, &[l]);
            let bt = self.bool_ty();
            let w = self.mk_local("_", bt, BinderInfo::Default);
            let motive = self.k.store.mk_lambda_fvars(&[w], aty);
            return Ok((self.app(r, &[motive, b, a, c]), aty));
        }
        let p = self.prop();
        let c = self.ensure_has_type(c, cty, p, cond.span)?;
        let dec = self.cnst(self.n.decidable, &[]);
        let dty = self.app(dec, &[c]);
        let inst = match self.synth_decidable(dty).at(span)? {
            Some(i) => i,
            None => return fail_at(cond.span, "the condition is not decidable"),
        };
        let ite = self.cnst(self.n.ite, &[l]);
        Ok((self.app(ite, &[aty, c, inst, a, b]), aty))
    }

    fn elab_seq(
        &mut self,
        sc: &mut Scope,
        items: &[Term],
        expected: Option<ExprId>,
        span: Span,
    ) -> ER<(ExprId, ExprId)> {
        if let Some(r) = self.try_fact_table(sc, items, expected, span)? {
            return Ok(r);
        }
        let elem = match expected {
            Some(x) => match self.inductive_head(x).at(span)? {
                Some((n, _, args)) if n == self.n.list && args.len() == 1 => Some(args[0]),
                _ => None,
            },
            None => None,
        };
        let mut elems = Vec::new();
        let mut elem_ty = elem;
        for it in items {
            let (e, ty) = self.elab(sc, it, elem_ty)?;
            if elem_ty.is_none() {
                elem_ty = Some(ty);
            }
            elems.push(e);
        }
        let ety = match elem_ty {
            Some(t) => t,
            None => {
                let l = self.fresh_level();
                let sl = self.k.store.level_succ(l);
                let s = self.k.store.mk_sort(sl);
                let ctx = sc.fvars();
                self.fresh_mvar(&ctx, s, MVarKind::Natural).0
            }
        };
        let l = self.sort_level(ety).at(span)?;
        let u = self.fresh_level();
        let su = self.k.store.level_succ(u);
        if !self.unify_level(su, l).at(span)? {
            return fail_at(span, "list elements must be values");
        }
        let nil = self.cnst(self.n.list_nil, &[u]);
        let cons = self.cnst(self.n.list_cons, &[u]);
        let mut acc = self.app(nil, &[ety]);
        for e in elems.into_iter().rev() {
            acc = self.app(cons, &[ety, e, acc]);
        }
        let lst = self.cnst(self.n.list, &[u]);
        Ok((acc, self.app(lst, &[ety])))
    }

    fn elab_field(
        &mut self,
        sc: &mut Scope,
        base: &Term,
        field: &Ident,
        span: Span,
    ) -> ER<(ExprId, ExprId)> {
        let (mut b, mut bty) = self.elab(sc, base, None)?;
        if let Some((t, _)) = self.peel_out(bty) {
            b = self.pend_call(b, t);
            bty = t;
        }
        for i in (0..sc.methods.len()).rev() {
            if sc.methods[i].name != field.text {
                continue;
            }
            let (mty, func) = (sc.methods[i].ty, sc.methods[i].func);
            if self.unify(mty, bty).at(span)? {
                let f = self.app(func, &[b]);
                let fty = self.infer(f).at(span)?;
                return Ok((f, fty));
            }
        }
        let (ind, _, _) = match self.inductive_head(bty).at(span)? {
            Some(h) => h,
            None => return fail_at(span, "field access on a value that is not a record"),
        };
        let idx = match self.globals.info.get(&ind) {
            Some(crate::engine::GlobalKind::Type {
                fields, structure, ..
            }) if *structure => fields
                .first()
                .and_then(|fs| fs.iter().position(|f| f == &field.text)),
            _ => None,
        };
        let idx = match idx {
            Some(i) => i as u32,
            None => match self.dot_call(sc, ind, b, bty, field)? {
                Some(r) => return Ok(r),
                None => return fail_at(field.span, format!("no field `{}`", field.text)),
            },
        };
        let p = self.k.store.mk_proj(ind, idx, b);
        let ty = self.infer(p).at(span)?;
        Ok((p, ty))
    }

    /// `x.m` with `x : T` and no field `m`: `T.m` applied to `x` as its first
    /// explicit argument, so a receiver routine or a law reads `x.m(args)`.
    fn dot_call(
        &mut self,
        sc: &Scope,
        ind: NameId,
        b: ExprId,
        bty: ExprId,
        field: &Ident,
    ) -> ER<Option<(ExprId, ExprId)>> {
        let n = self.k.store.name_append(ind, &field.text);
        if !self.k.env.contains(n) {
            return Ok(None);
        }
        let (mut f, mut fty) = self.const_with_fresh_levels(n).at(field.span)?;
        let ctx = sc.fvars();
        loop {
            let t = self.whnf_pi(fty).at(field.span)?;
            let (bi, d, body) = match self.k.store.kind(t) {
                ExprKind::Pi(_, bi, d, body) => (bi, d, body),
                _ => return fail_at(field.span, format!("`{}` takes no receiver", field.text)),
            };
            if bi == BinderInfo::Default {
                if !self.unify(d, bty).at(field.span)? {
                    let (sd, sb) = (self.show(d), self.show(bty));
                    return fail_at(
                        field.span,
                        format!("`{}` expects a `{sd}` receiver, not `{sb}`", field.text),
                    );
                }
                f = self.app(f, &[b]);
                fty = self.k.store.instantiate1(body, b);
                return Ok(Some((f, fty)));
            }
            let d = self.instantiate(d);
            let (m, _) = self.fresh_mvar(&ctx, d, MVarKind::Natural);
            f = self.app(f, &[m]);
            fty = self.k.store.instantiate1(body, m);
        }
    }

    /// A recursive call inside structural recursion becomes its IH application.
    fn try_rec_call(
        &mut self,
        sc: &mut Scope,
        func: &Term,
        args: &[Term],
        span: Span,
    ) -> ER<Option<(ExprId, ExprId)>> {
        if let Some(r) = self.wf_call(sc, func, args, span)? {
            return Ok(Some(r));
        }
        let rec = match (&sc.rec, &func.kind) {
            (Some(r), TermKind::Name(p)) if p.is_single() && p.last() == r.fname => r.clone(),
            _ => return Ok(None),
        };
        if sc.lookup(&rec.fname).is_some() {
            return Ok(None);
        }
        if args.len() != rec.nparams {
            return fail_at(
                span,
                format!("`{}` expects {} arguments", rec.fname, rec.nparams),
            );
        }
        let (major, _) = self.elab(sc, &args[rec.major], None)?;
        let major = self.instantiate(major);
        let ih = match rec.ihs.iter().find(|(f, _)| *f == major) {
            Some(&(_, ih)) => ih,
            None => {
                return fail_at(
                    args[rec.major].span,
                    format!(
                        "recursive call of `{}` is not structural: argument {} must be a field of the matched constructor",
                        rec.fname,
                        rec.major + 1
                    ),
                )
            }
        };
        let ihty = self.infer(ih).at(span)?;
        let others: Vec<Term> = args
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != rec.major)
            .map(|(_, a)| a.clone())
            .collect();
        let r = self.apply_args(sc, ih, ihty, &others, None, span, false)?;
        Ok(Some(r))
    }

    /// The level `u` with `ty : Sort (u + 1)`, for types used as values.
    pub fn type_level(&mut self, ty: ExprId) -> FR<LevelId> {
        let l = self.sort_level(ty)?;
        let u = self.fresh_level();
        let su = self.k.store.level_succ(u);
        if !self.unify_level(su, l)? {
            return Err(Fail::msg("expected a type of values"));
        }
        Ok(self.instantiate_level(u))
    }

    /// Unifies at reducible transparency.
    pub fn unify_reducible(&mut self, a: ExprId, b: ExprId) -> FR<bool> {
        self.unify_tr(a, b, Transparency::Reducible)
    }
}
