//! Goals and the tactic engine: one shape for every tactic, looked up by name.

pub mod cases;
pub mod core;
pub mod rewrite;

use fol_kernel::{ExprId, ExprKind, FVarId};

use crate::engine::{Engine, Fail};
use crate::meta::MVarKind;
use crate::pre::{Span, Tactic};
use crate::scope::{LocalKind, Located, Scope};

/// A proof obligation: a local context and a target, solved by assigning `mvar`.
#[derive(Clone, Debug)]
pub struct Goal {
    pub mvar: usize,
    /// `?g ctx`: the goal's proof in its own context.
    pub term: ExprId,
    pub scope: Scope,
    pub target: ExprId,
}

/// A goal rendered in FOL syntax.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalView {
    /// `(names, type)`; consecutive hypotheses of one type share a line.
    pub hyps: Vec<(String, String)>,
    pub target: String,
}

impl GoalView {
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (n, t) in &self.hyps {
            out.push_str(&format!("{n}: {t}\n"));
        }
        out.push_str(&format!("|- {}", self.target));
        out
    }
}

pub fn render_goals(goals: &[GoalView]) -> String {
    if goals.is_empty() {
        return "no goals".to_string();
    }
    goals
        .iter()
        .map(GoalView::render)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The goals before one tactic, for the goal-at-position query.
#[derive(Clone, Debug)]
pub struct TraceEntry {
    pub span: Span,
    pub tactic: String,
    pub goals: Vec<GoalView>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TacError {
    /// A tactic could not run (V1004).
    Failed {
        span: Span,
        tactic: String,
        message: String,
        goals: Vec<GoalView>,
    },
    /// Fuel ran out (V1005).
    Fuel {
        span: Span,
        tactic: String,
        goals: Vec<GoalView>,
    },
    /// A block ended with open goals (V1002).
    Unsolved { span: Span, goals: Vec<GoalView> },
}

pub type TR<T> = Result<T, Located>;

pub struct TacState {
    pub goals: Vec<Goal>,
}

impl Engine {
    pub fn new_goal(&mut self, scope: Scope, target: ExprId) -> Goal {
        let ctx = scope.fvars();
        let target = self.instantiate(target);
        let (term, mvar) = self.fresh_mvar(&ctx, target, MVarKind::Goal);
        Goal {
            mvar,
            term,
            scope,
            target,
        }
    }

    /// Turns an unassigned metavariable created in `scope` into a goal.
    pub fn goal_of_mvar(&mut self, m: usize, scope: &Scope) -> Result<Goal, Fail> {
        let ctx = scope.fvars();
        let fv = self.meta.decls[m].fvar;
        let term = self.app(fv, &ctx);
        let target = self.infer(term)?;
        Ok(Goal {
            mvar: m,
            term,
            scope: scope.clone(),
            target,
        })
    }

    /// Solves `g` with `proof`, a term in `g`'s context.
    pub fn close(&mut self, g: &Goal, proof: ExprId) -> Result<(), Fail> {
        let proof = self.instantiate(proof);
        let ctx = g.scope.fvars();
        let allowed: Vec<FVarId> = ctx
            .iter()
            .filter_map(|&x| match self.k.store.kind(x) {
                ExprKind::FVar(id) => Some(id),
                _ => None,
            })
            .collect();
        let meta = &self.meta;
        let mut escaped = None;
        self.k.store.find_expr(proof, &mut |s, x| {
            if let ExprKind::FVar(id) = s.kind(x) {
                if meta.mvar_of_fvar(id).is_none() && !allowed.contains(&id) {
                    escaped = Some(x);
                    return true;
                }
            }
            false
        });
        if let Some(x) = escaped {
            let name = self.local_name(x);
            return Err(Fail::msg(format!(
                "internal: the proof mentions `{name}`, which is not in the goal's context"
            )));
        }
        if self.meta.is_assigned(g.mvar) {
            return if self.unify(g.term, proof)? {
                Ok(())
            } else {
                Err(Fail::msg("internal: goal already solved differently"))
            };
        }
        let value = self.k.store.mk_lambda_fvars(&ctx, proof);
        self.meta.assign(g.mvar, value);
        Ok(())
    }

    pub fn view_goal(&mut self, g: &Goal) -> GoalView {
        let mut hyps: Vec<(String, String)> = Vec::new();
        for l in &g.scope.locals {
            if l.kind == LocalKind::Hidden || l.name.is_empty() {
                continue;
            }
            let t = self.show(l.ty);
            match hyps.last_mut() {
                Some((names, ty)) if *ty == t => {
                    names.push_str(", ");
                    names.push_str(&l.name);
                }
                _ => hyps.push((l.name.clone(), t)),
            }
        }
        let target = self.show(g.target);
        GoalView { hyps, target }
    }

    pub fn view_goals(&mut self, goals: &[Goal]) -> Vec<GoalView> {
        goals.iter().map(|g| self.view_goal(g)).collect()
    }

    /// Drops goals whose metavariable was solved as a side effect.
    pub fn prune_goals(&mut self, st: &mut TacState) {
        st.goals.retain(|g| !self.meta.is_assigned(g.mvar));
        for g in st.goals.iter_mut() {
            g.target = self.meta.instantiate(&mut self.k.store, g.target);
        }
    }

    /// Runs `tactics` on `st`, recording the goals before each one in `trace`.
    pub fn run_tactics(
        &mut self,
        st: &mut TacState,
        tactics: &[Tactic],
        trace: &mut Vec<TraceEntry>,
    ) -> Result<(), TacError> {
        for t in tactics {
            self.prune_goals(st);
            let before = if self.record_trace {
                let views = self.view_goals(&st.goals);
                trace.push(TraceEntry {
                    span: t.span,
                    tactic: t.name.text.clone(),
                    goals: views.clone(),
                });
                Some(views)
            } else {
                None
            };
            if st.goals.is_empty() {
                let goals = before.unwrap_or_else(|| self.view_goals(&st.goals));
                return Err(TacError::Failed {
                    span: t.span,
                    tactic: t.name.text.clone(),
                    message: "no goals left".to_string(),
                    goals,
                });
            }
            let saved_goals = before.is_none().then(|| st.goals.clone());
            match self.run_tactic(st, t, trace) {
                Ok(()) => {}
                Err(TacFlow::Error(e)) => return Err(e),
                Err(TacFlow::Fail(loc)) => {
                    let goals = before.unwrap_or_else(|| {
                        self.view_goals(saved_goals.as_deref().unwrap_or(&st.goals))
                    });
                    return Err(match loc.fail {
                        Fail::Fuel(_) => TacError::Fuel {
                            span: t.span,
                            tactic: t.name.text.clone(),
                            goals,
                        },
                        other => TacError::Failed {
                            span: if loc.span.is_empty() {
                                t.span
                            } else {
                                loc.span
                            },
                            tactic: t.name.text.clone(),
                            message: other.text(),
                            goals,
                        },
                    });
                }
            }
        }
        self.prune_goals(st);
        Ok(())
    }

    /// Runs a nested block on `goal` and requires it to close.
    pub fn run_block(
        &mut self,
        goal: Goal,
        tactics: &[Tactic],
        span: Span,
        trace: &mut Vec<TraceEntry>,
    ) -> Result<(), TacError> {
        let mut sub = TacState { goals: vec![goal] };
        self.run_tactics(&mut sub, tactics, trace)?;
        if !sub.goals.is_empty() {
            let goals = self.view_goals(&sub.goals);
            return Err(TacError::Unsolved { span, goals });
        }
        Ok(())
    }
}

/// A tactic either fails with a located message or propagates a nested error.
pub enum TacFlow {
    Fail(Located),
    Error(TacError),
}

impl From<Located> for TacFlow {
    fn from(l: Located) -> TacFlow {
        TacFlow::Fail(l)
    }
}

impl From<TacError> for TacFlow {
    fn from(e: TacError) -> TacFlow {
        TacFlow::Error(e)
    }
}

pub type TF<T> = Result<T, TacFlow>;

pub fn tfail<T>(span: Span, msg: impl Into<String>) -> TF<T> {
    Err(TacFlow::Fail(Located {
        span,
        fail: Fail::Msg(msg.into()),
    }))
}

pub trait AtT<T> {
    fn at_t(self, span: Span) -> TF<T>;
}

impl<T> AtT<T> for Result<T, Fail> {
    fn at_t(self, span: Span) -> TF<T> {
        self.map_err(|fail| TacFlow::Fail(Located { span, fail }))
    }
}

impl<T> AtT<T> for Result<T, Located> {
    fn at_t(self, _span: Span) -> TF<T> {
        self.map_err(TacFlow::Fail)
    }
}
