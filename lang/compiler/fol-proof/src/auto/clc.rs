//! `clc`: a calculation chain `a == b, b <= c, c < d`, composed by
//! transitivity into the goal.
//!
//! Each step is a relation (`==`, `<=`, or `<` over `nat`, `big`, or `int`).
//! A step is justified by the arm `is k -> ...` naming its number (from 1),
//! or, without one, by the first of `rfl`, `asm`, `lia`, and `smp` that
//! closes it. `nat` steps compose through the order lemmas, integer steps
//! through `lia` over the two links, and a chain that proves a weaker goal
//! than its own relation is closed by `lia` too.

use fol_kernel::{BinderInfo, ExprId};

use crate::engine::{Engine, Fail, FR};
use crate::pre::*;
use crate::scope::{LocalKind, Located, Scope};
use crate::tactic::{tfail, AtT, Goal, TacError, TacFlow, TacState, TraceEntry, TF};

/// The tactics tried, in order, on a step without an arm.
const AUTO: [&str; 4] = ["rfl", "asm", "lia", "smp"];

#[derive(Copy, Clone, PartialEq, Eq)]
enum Order {
    Nat,
    Int,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Rel {
    Eq(ExprId),
    Le(Order),
    Lt(Order),
}

impl Rel {
    fn order(self) -> Option<Order> {
        match self {
            Rel::Eq(_) => None,
            Rel::Le(o) | Rel::Lt(o) => Some(o),
        }
    }
}

struct Link {
    rel: Rel,
    lhs: ExprId,
    rhs: ExprId,
    proof: ExprId,
}

/// One step: its relation, the tactics an arm gives it, and its span.
type Step<'t> = (&'t Term, Option<&'t [Tactic]>, Span);

fn steps(t: &Tactic) -> TF<Vec<Step<'_>>> {
    let mut out: Vec<Step<'_>> = Vec::new();
    for a in &t.args {
        match &a.kind {
            TacArgKind::Step { rel, proof } => {
                out.push((rel, (!proof.is_empty()).then_some(proof.as_slice()), a.span))
            }
            TacArgKind::Term(rel) => out.push((rel, None, a.span)),
            TacArgKind::Decl { .. } => {
                return tfail(a.span, "a `clc` step is a relation such as `a <= b`")
            }
        }
    }
    for arm in &t.arms {
        let k = match &arm.pat.kind {
            PatternKind::Num(n) => n.parse::<usize>().ok(),
            _ => None,
        };
        match k {
            Some(k) if (1..=out.len()).contains(&k) => {
                if out[k - 1].1.is_some() {
                    return tfail(arm.pat.span, format!("step {k} is justified twice"));
                }
                out[k - 1].1 = Some(arm.body.as_slice());
            }
            _ => {
                return tfail(
                    arm.pat.span,
                    format!(
                        "a `clc` arm is `is k -> ...` with a step number k from 1 to {}",
                        out.len()
                    ),
                )
            }
        }
    }
    Ok(out)
}

impl Engine {
    fn rel_of(&mut self, p: ExprId) -> Option<(Rel, ExprId, ExprId)> {
        if let Some((ty, a, b)) = self.match_eq(p) {
            return Some((Rel::Eq(ty), a, b));
        }
        let table = [
            (self.n.nat_le, Rel::Le(Order::Nat)),
            (self.n.nat_lt, Rel::Lt(Order::Nat)),
            (self.n.int_le, Rel::Le(Order::Int)),
            (self.n.int_lt, Rel::Lt(Order::Int)),
        ];
        for (name, rel) in table {
            if let Some(a) = self.match_app(p, name, 2) {
                return Some((rel, a[0], a[1]));
            }
        }
        None
    }

    fn named(&mut self, name: &str, args: &[ExprId]) -> ExprId {
        let n = self.k.store.name(name);
        let c = self.cnst(n, &[]);
        self.app(c, args)
    }

    /// The proposition `lhs rel rhs`.
    fn rel_prop(&mut self, rel: Rel, lhs: ExprId, rhs: ExprId) -> FR<ExprId> {
        let head = match rel {
            Rel::Eq(ty) => return self.mk_eq(ty, lhs, rhs),
            Rel::Le(Order::Nat) => self.n.nat_le,
            Rel::Lt(Order::Nat) => self.n.nat_lt,
            Rel::Le(Order::Int) => self.n.int_le,
            Rel::Lt(Order::Int) => self.n.int_lt,
        };
        let c = self.cnst(head, &[]);
        Ok(self.app(c, &[lhs, rhs]))
    }

    /// A proof of `target` by `lia` from `facts` (proposition, proof) in `scope`.
    fn by_lia(
        &mut self,
        scope: &Scope,
        facts: &[(ExprId, ExprId)],
        target: ExprId,
        span: Span,
    ) -> TF<Option<ExprId>> {
        let snap = self.meta.snapshot();
        let mut sc = scope.clone();
        let mut hs = Vec::new();
        for (i, (p, _)) in facts.iter().enumerate() {
            let name = format!("step{}", i + 1);
            let h = self.mk_local(&name, *p, BinderInfo::Default);
            sc.push(h, &name, *p, LocalKind::Hyp);
            hs.push(h);
        }
        let lg = self.new_goal(sc, target);
        match self.tac_lia(&lg, span) {
            Ok(()) => {}
            Err(TacFlow::Fail(Located {
                fail: Fail::Fuel(what),
                span,
            })) => {
                return Err(TacFlow::Fail(Located {
                    fail: Fail::Fuel(what),
                    span,
                }))
            }
            Err(_) => {
                self.meta.rollback(snap);
                return Ok(None);
            }
        }
        let body = self.instantiate(lg.term);
        let f = self.k.store.mk_lambda_fvars(&hs, body);
        let args: Vec<ExprId> = facts.iter().map(|f| f.1).collect();
        Ok(Some(self.app(f, &args)))
    }

    /// `x <= y` from a `nat` link.
    fn as_le(&mut self, l: &Link) -> ExprId {
        match l.rel {
            Rel::Lt(_) => self.named("Nat.le_of_lt", &[l.lhs, l.rhs, l.proof]),
            Rel::Eq(_) => self.named("Nat.le_of_eq", &[l.lhs, l.rhs, l.proof]),
            Rel::Le(_) => l.proof,
        }
    }

    fn compose(&mut self, scope: &Scope, a: Link, b: Link, span: Span) -> TF<Link> {
        let (x, y, z) = (a.lhs, a.rhs, b.rhs);
        if let (Rel::Eq(ty), Rel::Eq(_)) = (a.rel, b.rel) {
            let l = self.sort_level(ty).at_t(span)?;
            let t = self.cnst(self.n.eq_trans, &[l]);
            let proof = self.app(t, &[ty, x, y, z, a.proof, b.proof]);
            return Ok(Link {
                rel: Rel::Eq(ty),
                lhs: x,
                rhs: z,
                proof,
            });
        }
        let strict = matches!(a.rel, Rel::Lt(_)) || matches!(b.rel, Rel::Lt(_));
        let order = a.rel.order().or(b.rel.order()).unwrap_or(Order::Nat);
        let rel = if strict {
            Rel::Lt(order)
        } else {
            Rel::Le(order)
        };
        if order == Order::Int {
            let pa = self.rel_prop(a.rel, x, y).at_t(span)?;
            let pb = self.rel_prop(b.rel, y, z).at_t(span)?;
            let target = self.rel_prop(rel, x, z).at_t(span)?;
            let facts = [(pa, a.proof), (pb, b.proof)];
            let Some(proof) = self.by_lia(scope, &facts, target, span)? else {
                let shown = self.show(target);
                return tfail(span, format!("the steps do not compose into `{shown}`"));
            };
            return Ok(Link {
                rel,
                lhs: x,
                rhs: z,
                proof,
            });
        }
        let proof = if strict {
            let s = self.cnst(self.n.nat_succ, &[]);
            let sx = self.app(s, &[x]);
            let sy = self.app(s, &[y]);
            if matches!(a.rel, Rel::Lt(_)) {
                let q = self.as_le(&b);
                self.named("Nat.le_trans", &[sx, y, z, a.proof, q])
            } else {
                let q = self.as_le(&a);
                let sq = self.named("Nat.succ_le_succ", &[x, y, q]);
                self.named("Nat.le_trans", &[sx, sy, z, sq, b.proof])
            }
        } else {
            let p = self.as_le(&a);
            let q = self.as_le(&b);
            self.named("Nat.le_trans", &[x, y, z, p, q])
        };
        Ok(Link {
            rel,
            lhs: x,
            rhs: z,
            proof,
        })
    }

    /// Closes a step goal with the first of [`AUTO`] that proves it.
    fn clc_auto(&mut self, sg: Goal, span: Span, trace: &mut Vec<TraceEntry>) -> TF<()> {
        for name in AUTO {
            let snap = self.meta.snapshot();
            let mark = trace.len();
            let t = Tactic {
                name: Ident::new(name, span),
                options: Vec::new(),
                args: Vec::new(),
                arms: Vec::new(),
                span,
            };
            match self.run_block(sg.clone(), std::slice::from_ref(&t), span, trace) {
                Ok(()) => return Ok(()),
                Err(e @ TacError::Fuel { .. }) => return Err(TacFlow::Error(e)),
                Err(_) => {
                    self.meta.rollback(snap);
                    trace.truncate(mark);
                }
            }
        }
        let target = self.instantiate(sg.target);
        let shown = self.show(target);
        let goals = self.view_goals(std::slice::from_ref(&sg));
        Err(TacFlow::Error(TacError::Failed {
            span,
            tactic: "clc".to_string(),
            message: format!(
                "no tactic among `rfl`, `asm`, `lia`, and `smp` proves the step `{shown}`; \
                 justify it with an arm `is <step> -> {{ ... }};`"
            ),
            goals,
        }))
    }

    pub fn tac_clc(
        &mut self,
        st: &mut TacState,
        t: &Tactic,
        trace: &mut Vec<TraceEntry>,
    ) -> TF<()> {
        let g = st.goals.remove(0);
        let mut chain: Option<Link> = None;
        for (rel, tactics, span) in steps(t)? {
            let mut sc = g.scope.clone();
            let p = self.elab_prop(&mut sc, rel).at_t(rel.span)?;
            let (r, lhs, rhs) = match self.rel_of(p) {
                Some(x) => x,
                None => return tfail(rel.span, "a `clc` step must be `==`, `<=`, or `<`"),
            };
            if let Some(prev) = &chain {
                let prev_rhs = prev.rhs;
                if !self.unify(lhs, prev_rhs).at_t(rel.span)? {
                    let (sl, sp) = (self.show(lhs), self.show(prev_rhs));
                    return tfail(
                        rel.span,
                        format!("step starts at `{sl}`, the chain is at `{sp}`"),
                    );
                }
            }
            let p = self.instantiate(p);
            let sg = self.new_goal(g.scope.clone(), p);
            let proof = sg.term;
            match tactics {
                Some(block) => self
                    .run_block(sg, block, span, trace)
                    .map_err(TacFlow::Error)?,
                None => self.clc_auto(sg, span, trace)?,
            }
            let link = Link {
                rel: r,
                lhs: self.instantiate(lhs),
                rhs: self.instantiate(rhs),
                proof,
            };
            chain = Some(match chain.take() {
                None => link,
                Some(prev) => self.compose(&g.scope, prev, link, span)?,
            });
        }
        let link = match chain {
            Some(l) => l,
            None => return tfail(t.span, "`clc` needs at least one step"),
        };
        let target = self.instantiate(g.target);
        let stmt = self.rel_prop(link.rel, link.lhs, link.rhs).at_t(t.span)?;
        if self.unify(stmt, target).at_t(t.span)? {
            return self.close(&g, link.proof).at_t(t.span);
        }
        if let Some(p) = self.by_lia(&g.scope, &[(stmt, link.proof)], target, t.span)? {
            return self.close(&g, p).at_t(t.span);
        }
        let shown = self.show(target);
        Err(TacFlow::Fail(Located {
            span: t.span,
            fail: Fail::Msg(format!("the chain does not prove the goal `{shown}`")),
        }))
    }
}
