//! Kernel models of column types, values, tuples, and clause literals.

use fol_kernel::{BinderInfo, ExprId, ExprKind, Nat};
use fol_logic::{
    ArithOp, Clause, CmpOp, ColumnType, Compare, Expr, Goal, IntType, Literal, RelId, RelationKind,
    Rules, Term, Value,
};

use super::{FinList, MountData};
use crate::engine::{Engine, Fail, FR};

/// The clause being modelled and the predicates its relation parameters
/// stand for.
pub(crate) struct Ctx<'a> {
    pub data: &'a MountData,
    /// The rule set the clause belongs to.
    pub owner: RelId,
    pub rules: &'a Rules,
    pub params: &'a [ExprId],
    pub clause: &'a Clause,
}

impl Engine {
    pub(crate) fn rconst(&mut self, name: &str) -> ExprId {
        let n = self.k.store.name(name);
        self.k.store.mk_const(n, &[])
    }

    /// `name.{0}`: a universe-polymorphic prelude constant at `Type`.
    pub(crate) fn rconst0(&mut self, name: &str) -> ExprId {
        let n = self.k.store.name(name);
        let z = self.k.store.level_zero();
        self.k.store.mk_const(n, &[z])
    }

    pub(crate) fn rconst1(&mut self, name: &str) -> ExprId {
        let n = self.k.store.name(name);
        let one = self.k.store.wk.one;
        self.k.store.mk_const(n, &[one])
    }

    pub(crate) fn col_model(&mut self, ty: ColumnType) -> ExprId {
        match ty {
            ColumnType::Int(_) => self.int_ty(),
            ColumnType::Bol => self.bool_ty(),
            ColumnType::Chr => self.rconst("Char"),
            ColumnType::Str => self.rconst("String"),
        }
    }

    pub(crate) fn tuple_model(&mut self, cols: &[ColumnType]) -> ExprId {
        match cols {
            [] => self.rconst("rel.Unit"),
            [one] => self.col_model(*one),
            [first, rest @ ..] => {
                let a = self.col_model(*first);
                let b = self.tuple_model(rest);
                let prod = self.prod();
                self.app(prod, &[a, b])
            }
        }
    }

    fn prod(&mut self) -> ExprId {
        let n = self.k.store.name("Prod");
        let z = self.k.store.level_zero();
        self.k.store.mk_const(n, &[z, z])
    }

    pub(crate) fn tuple_value(&mut self, cols: &[ColumnType], vals: &[ExprId]) -> ExprId {
        match (cols, vals) {
            ([], _) => self.rconst("rel.Unit.unit"),
            ([_], [v]) => *v,
            ([first, rest @ ..], [v, vs @ ..]) => {
                let a = self.col_model(*first);
                let b = self.tuple_model(rest);
                let tail = self.tuple_value(rest, vs);
                let n = self.k.store.name("Prod.mk");
                let z = self.k.store.level_zero();
                let mk = self.k.store.mk_const(n, &[z, z]);
                self.app(mk, &[a, b, *v, tail])
            }
            _ => self.rconst("rel.Unit.unit"),
        }
    }

    /// Column `j` of the tuple `t`.
    pub(crate) fn tuple_proj(&mut self, arity: usize, t: ExprId, j: usize) -> ExprId {
        let prod = self.k.store.name("Prod");
        if arity <= 1 {
            return t;
        }
        if j == 0 {
            return self.k.store.mk_proj(prod, 0, t);
        }
        let rest = self.k.store.mk_proj(prod, 1, t);
        self.tuple_proj(arity - 1, rest, j - 1)
    }

    /// `C1 -> .. -> Cn -> prp`.
    pub(crate) fn pred_model(&mut self, cols: &[ColumnType]) -> ExprId {
        let mut t = self.prop();
        for c in cols.iter().rev() {
            let d = self.col_model(*c);
            t = self.k.store.mk_arrow(d, t);
        }
        t
    }

    pub(crate) fn big_lit(&mut self, v: i128) -> ExprId {
        let (ctor, n) = if v >= 0 {
            (self.n.int_of_nat, v.unsigned_abs())
        } else {
            (self.n.int_neg_succ, v.unsigned_abs() - 1)
        };
        let lit = self
            .k
            .store
            .mk_nat_lit(Nat::parse_decimal(&n.to_string()).unwrap_or_else(Nat::zero));
        let c = self.cnst(ctor, &[]);
        self.app(c, &[lit])
    }

    pub(crate) fn value_model(&mut self, v: &Value) -> ExprId {
        match v {
            Value::Int(i) => self.big_lit(*i),
            Value::Bol(b) => {
                let n = if *b {
                    self.n.bool_true
                } else {
                    self.n.bool_false
                };
                self.cnst(n, &[])
            }
            Value::Chr(c) => {
                let lit = self.nat_lit(*c as u64);
                let f = self.rconst("Char.ofNat");
                self.app(f, &[lit])
            }
            Value::Str(s) => self.k.store.mk_str_lit(s),
        }
    }

    fn nat_value(&mut self, e: ExprId) -> FR<Option<u128>> {
        let e = self.whnf(e)?;
        match self.k.store.kind(e) {
            ExprKind::NatLit(n) => Ok(self.k.store.nat(n).to_string().parse().ok()),
            _ if self.k.store.is_const_named(e, self.n.nat_zero) => Ok(Some(0)),
            _ => {
                let (f, args) = self.k.store.app_args(e);
                if self.k.store.is_const_named(f, self.n.nat_succ) && args.len() == 1 {
                    return Ok(self.nat_value(args[0])?.and_then(|n| n.checked_add(1)));
                }
                Ok(None)
            }
        }
    }

    /// The column value a closed term evaluates to, if it is one.
    pub(crate) fn value_of_model(&mut self, e: ExprId, ty: ColumnType) -> FR<Option<Value>> {
        let w = self.whnf(e)?;
        let (f, args) = self.k.store.app_args(w);
        Ok(match ty {
            ColumnType::Int(_) => {
                let pos = self.k.store.is_const_named(f, self.n.int_of_nat);
                let neg = self.k.store.is_const_named(f, self.n.int_neg_succ);
                if (!pos && !neg) || args.len() != 1 {
                    return Ok(None);
                }
                match self
                    .nat_value(args[0])?
                    .and_then(|n| i128::try_from(n).ok())
                {
                    Some(n) if pos => Some(Value::Int(n)),
                    Some(n) => Some(Value::Int(-n - 1)),
                    None => None,
                }
            }
            ColumnType::Bol => {
                if self.k.store.is_const_named(w, self.n.bool_true) {
                    Some(Value::Bol(true))
                } else if self.k.store.is_const_named(w, self.n.bool_false) {
                    Some(Value::Bol(false))
                } else {
                    None
                }
            }
            ColumnType::Chr => {
                let mk = self.k.store.name("Char.mk");
                if !self.k.store.is_const_named(f, mk) || args.len() != 1 {
                    return Ok(None);
                }
                self.nat_value(args[0])?
                    .and_then(|n| u32::try_from(n).ok())
                    .and_then(char::from_u32)
                    .map(Value::Chr)
            }
            ColumnType::Str => match self.k.store.kind(w) {
                ExprKind::StrLit(s) => Some(Value::str(self.k.store.str(s))),
                _ => {
                    let mk = self.k.store.name("String.mk");
                    if !self.k.store.is_const_named(f, mk) || args.len() != 1 {
                        return Ok(None);
                    }
                    let mut out = String::new();
                    let mut cur = self.whnf(args[0])?;
                    loop {
                        let (h, xs) = self.k.store.app_args(cur);
                        if self.k.store.is_const_named(h, self.n.list_nil) {
                            break;
                        }
                        if !self.k.store.is_const_named(h, self.n.list_cons) || xs.len() != 3 {
                            return Ok(None);
                        }
                        match self.value_of_model(xs[1], ColumnType::Chr)? {
                            Some(Value::Chr(c)) => out.push(c),
                            _ => return Ok(None),
                        }
                        cur = self.whnf(xs[2])?;
                    }
                    Some(Value::str(&out))
                }
            },
        })
    }

    /// The list `elems` as cons cells, named by `list`.
    pub(crate) fn fin_list(
        &mut self,
        cols: &[ColumnType],
        tuples: Vec<fol_logic::Tuple>,
        list: ExprId,
    ) -> FinList {
        let ty = self.tuple_model(cols);
        let elems: Vec<ExprId> = tuples
            .iter()
            .map(|t| {
                let vals: Vec<ExprId> = t.iter().map(|v| self.value_model(v)).collect();
                self.tuple_value(cols, &vals)
            })
            .collect();
        let nil = self.rconst0("List.nil");
        let cons = self.rconst0("List.cons");
        let mut suffixes = vec![self.app(nil, &[ty])];
        for e in elems.iter().rev() {
            let tail = *suffixes.last().unwrap_or(&nil);
            suffixes.push(self.app(cons, &[ty, *e, tail]));
        }
        suffixes.reverse();
        FinList {
            cols: cols.to_vec(),
            ty,
            list,
            elems,
            suffixes,
            tuples,
        }
    }

    /// A proof of `rel::Mem(elems[i], list)`.
    pub(crate) fn mem_at(&mut self, fin: &FinList, i: usize) -> ExprId {
        let head = self.rconst0("rel.Mem.head");
        let tail = self.rconst0("rel.Mem.tail");
        let a = fin.elems[i];
        let mut p = self.app(head, &[fin.ty, a, fin.suffixes[i + 1]]);
        for j in (0..i).rev() {
            p = self.app(tail, &[fin.ty, a, fin.elems[j], fin.suffixes[j + 1], p]);
        }
        p
    }

    /// `rel::Mem(t, list)`.
    pub(crate) fn mem_prop(&mut self, fin: &FinList, t: ExprId) -> ExprId {
        let mem = self.rconst0("rel.Mem");
        self.app(mem, &[fin.ty, t, fin.list])
    }

    /// The predicate a relation reference names inside `cx`'s rule set.
    pub(crate) fn rel_pred(&mut self, cx: &Ctx, rel: RelId) -> FR<ExprId> {
        let program = cx.data.checked.program();
        if let RelationKind::Param { .. } = program.relation(rel).kind {
            let slot = cx
                .rules
                .params
                .iter()
                .position(|p| *p == rel)
                .ok_or_else(|| Fail::msg("a relation parameter of another rule set"))?;
            return Ok(cx.params[slot]);
        }
        match cx.data.rels[rel.index()].pred() {
            Some(n) => Ok(self.cnst(n, &[])),
            None => Err(Fail::msg("an unnamed relation")),
        }
    }

    /// The predicates a goal passes to its relation's parameters. A rule
    /// set declared after the clause's own block can only reach a parameter
    /// its callee never reads; it is passed as the empty relation, which
    /// gives the callee the same extension.
    pub(crate) fn goal_rel_args(&mut self, cx: &Ctx, goal: &Goal) -> FR<Vec<ExprId>> {
        let program = cx.data.checked.program();
        let mut out = Vec::new();
        for a in &goal.rel_args {
            if cx.data.mentionable(cx.owner, *a) {
                out.push(self.rel_pred(cx, *a)?);
            } else {
                let cols = program.relation(*a).column_types();
                out.push(self.empty_pred(&cols));
            }
        }
        Ok(out)
    }

    /// `fun x.. = false`.
    fn empty_pred(&mut self, cols: &[ColumnType]) -> ExprId {
        let xs: Vec<ExprId> = cols
            .iter()
            .map(|c| {
                let ty = self.col_model(*c);
                self.mk_local("_", ty, BinderInfo::Default)
            })
            .collect();
        let f = self.false_prop();
        self.k.store.mk_lambda_fvars(&xs, f)
    }

    pub(crate) fn goal_prop(&mut self, cx: &Ctx, goal: &Goal, args: &[ExprId]) -> FR<ExprId> {
        let mut head = self.rel_pred(cx, goal.relation)?;
        let rel_args = self.goal_rel_args(cx, goal)?;
        head = self.app(head, &rel_args);
        Ok(self.app(head, args))
    }

    pub(crate) fn rel_term(&mut self, vars: &[ExprId], term: &Term) -> FR<ExprId> {
        match term {
            Term::Var(v) => Ok(vars[v.index()]),
            Term::Const(value) => Ok(self.value_model(value)),
            Term::Wildcard => Err(Fail::msg("`_` outside a negated goal")),
        }
    }

    /// The proposition of one body literal with clause variables `vars`.
    pub(crate) fn literal_prop(&mut self, cx: &Ctx, vars: &[ExprId], lit: &Literal) -> FR<ExprId> {
        match lit {
            Literal::Goal(goal) => {
                let mut args = Vec::new();
                for a in &goal.args {
                    args.push(self.rel_term(vars, a)?);
                }
                self.goal_prop(cx, goal, &args)
            }
            Literal::Not(goal) => {
                let program = cx.data.checked.program();
                let cols = program.relation(goal.relation).column_types();
                let mut wild = Vec::new();
                let mut args = Vec::new();
                for (a, c) in goal.args.iter().zip(&cols) {
                    if *a == Term::Wildcard {
                        let ty = self.col_model(*c);
                        let z = self.mk_local("z", ty, BinderInfo::Default);
                        wild.push((z, ty));
                        args.push(z);
                    } else {
                        args.push(self.rel_term(vars, a)?);
                    }
                }
                let mut p = self.goal_prop(cx, goal, &args)?;
                for (z, ty) in wild.into_iter().rev() {
                    let lam = self.k.store.mk_lambda_fvars(&[z], p);
                    p = self.mk_exists(ty, lam)?;
                }
                Ok(self.mk_not(p))
            }
            Literal::Compare(c) => self.compare_prop(cx, vars, c),
        }
    }

    /// `D and rel` where `D` says both sides are defined; just `rel` when
    /// nothing can be undefined.
    pub(crate) fn compare_prop(&mut self, cx: &Ctx, vars: &[ExprId], c: &Compare) -> FR<ExprId> {
        let (defs, rel) = self.compare_parts(cx, vars, c)?;
        match self.rel_conj(&defs) {
            Some(d) => Ok(self.mk_and(d, rel)),
            None => Ok(rel),
        }
    }

    /// The definedness conjuncts and the relation of a comparison.
    pub(crate) fn compare_parts(
        &mut self,
        cx: &Ctx,
        vars: &[ExprId],
        c: &Compare,
    ) -> FR<(Vec<ExprId>, ExprId)> {
        let mut defs = Vec::new();
        let l = self.expr_model(cx, vars, &c.lhs, &mut defs)?;
        let r = self.expr_model(cx, vars, &c.rhs, &mut defs)?;
        let ty = expr_type(cx, &c.lhs)
            .or_else(|| expr_type(cx, &c.rhs))
            .unwrap_or(ColumnType::INT);
        let rel = self.cmp_model(c.op, ty, l, r)?;
        Ok((defs, rel))
    }

    /// The right-nested conjunction of `ps`.
    pub(crate) fn rel_conj(&mut self, ps: &[ExprId]) -> Option<ExprId> {
        let (last, init) = ps.split_last()?;
        let mut acc = *last;
        for p in init.iter().rev() {
            acc = self.mk_and(*p, acc);
        }
        Some(acc)
    }

    fn cmp_model(&mut self, op: CmpOp, ty: ColumnType, a: ExprId, b: ExprId) -> FR<ExprId> {
        let kty = self.col_model(ty);
        let (lt, le) = match ty {
            ColumnType::Int(_) => (None, None),
            ColumnType::Str => (Some("rel.lt_str"), Some("rel.le_str")),
            ColumnType::Chr => (Some("rel.lt_chr"), Some("rel.le_chr")),
            ColumnType::Bol => (Some("rel.lt_bol"), Some("rel.le_bol")),
        };
        let order = |me: &mut Engine, strict: bool, x: ExprId, y: ExprId| -> ExprId {
            let f = match (strict, lt, le) {
                (true, Some(n), _) | (false, _, Some(n)) => me.rconst(n),
                (true, None, _) => me.cnst(me.n.int_lt, &[]),
                (false, _, None) => me.cnst(me.n.int_le, &[]),
            };
            me.app(f, &[x, y])
        };
        Ok(match op {
            CmpOp::Eq => self.mk_eq(kty, a, b)?,
            CmpOp::Ne => {
                let e = self.mk_eq(kty, a, b)?;
                self.mk_not(e)
            }
            CmpOp::Lt => order(self, true, a, b),
            CmpOp::Le => order(self, false, a, b),
            CmpOp::Gt => order(self, true, b, a),
            CmpOp::Ge => order(self, false, b, a),
        })
    }

    fn in_range(&mut self, ty: IntType, v: ExprId, defs: &mut Vec<ExprId>) {
        let le = self.cnst(self.n.int_le, &[]);
        let lo = self.big_lit(ty.min());
        let hi = self.big_lit(ty.max());
        defs.push(self.app(le, &[lo, v]));
        defs.push(self.app(le, &[v, hi]));
    }

    /// The value of `e`, pushing what makes it defined onto `defs`.
    pub(crate) fn expr_model(
        &mut self,
        cx: &Ctx,
        vars: &[ExprId],
        e: &Expr,
        defs: &mut Vec<ExprId>,
    ) -> FR<ExprId> {
        Ok(match e {
            Expr::Var(v) => vars[v.index()],
            Expr::Const(value) => self.value_model(value),
            Expr::Neg { ty, operand } => {
                let a = self.expr_model(cx, vars, operand, defs)?;
                let neg = self.cnst(self.n.int_neg, &[]);
                let v = self.app(neg, &[a]);
                self.in_range(*ty, v, defs);
                v
            }
            Expr::Arith { op, ty, lhs, rhs } => {
                let a = self.expr_model(cx, vars, lhs, defs)?;
                let b = self.expr_model(cx, vars, rhs, defs)?;
                let f = match op {
                    ArithOp::Add => self.cnst(self.n.int_add, &[]),
                    ArithOp::Sub => self.cnst(self.n.int_sub, &[]),
                    ArithOp::Mul => self.cnst(self.n.int_mul, &[]),
                    ArithOp::Div => self.rconst("rel.tdiv"),
                    ArithOp::Rem => self.rconst("rel.tmod"),
                };
                if matches!(op, ArithOp::Div | ArithOp::Rem) {
                    let it = self.int_ty();
                    let zero = self.big_lit(0);
                    let e0 = self.mk_eq(it, b, zero)?;
                    defs.push(self.mk_not(e0));
                    if *op == ArithOp::Rem && *ty == IntType::I128 {
                        let min = self.big_lit(i128::MIN);
                        let m1 = self.big_lit(-1);
                        let ea = self.mk_eq(it, a, min)?;
                        let eb = self.mk_eq(it, b, m1)?;
                        let both = self.mk_and(ea, eb);
                        defs.push(self.mk_not(both));
                    }
                }
                let v = self.app(f, &[a, b]);
                self.in_range(*ty, v, defs);
                v
            }
            Expr::Call { function, args } => {
                let mut vals = Vec::new();
                for a in args {
                    vals.push(self.expr_model(cx, vars, a, defs)?);
                }
                let name = &cx.data.checked.program().function(*function).name;
                let (value, defined) = cx
                    .data
                    .funs
                    .get(function.index())
                    .copied()
                    .flatten()
                    .ok_or_else(|| {
                        Fail::msg(format!(
                            "function `{name}` has no kernel model (supply one in `LogicFunctions::models`)"
                        ))
                    })?;
                if let Some(d) = defined {
                    defs.push(self.app(d, &vals));
                }
                self.app(value, &vals)
            }
        })
    }
}

/// The column type of an expression; `None` for an integer literal.
pub(crate) fn expr_type(cx: &Ctx, e: &Expr) -> Option<ColumnType> {
    match e {
        Expr::Var(v) => Some(cx.clause.var(*v).ty),
        Expr::Const(Value::Int(_)) => None,
        Expr::Const(Value::Bol(_)) => Some(ColumnType::Bol),
        Expr::Const(Value::Chr(_)) => Some(ColumnType::Chr),
        Expr::Const(Value::Str(_)) => Some(ColumnType::Str),
        Expr::Neg { ty, .. } | Expr::Arith { ty, .. } => Some(ColumnType::Int(*ty)),
        Expr::Call { function, .. } => Some(cx.data.checked.program().function(*function).result),
    }
}
