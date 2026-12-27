//! `aut`: tries the decision procedures one after the other, the cheap ones
//! first, and together with the equations that congruence adds.

use crate::engine::Engine;
use crate::pre::{Ident, Span, Tactic};
use crate::tactic::{tfail, AtT, Goal, TacState, TF};
use fol_kernel::ExprKind;

/// The ways to close a goal, in the order in which they are tried.
const WAYS: [Way; 8] = [
    Way::Trivial,
    Way::Congruence,
    Way::Linear,
    Way::LinearWithCongruence,
    Way::Absurd,
    Way::Polynomial,
    Way::Bits,
    Way::Rewriting,
];

/// The ways for goals about the outcome of code, most of which are linear.
const WAYS_FOR_CODE: [Way; 6] = [
    Way::Linear,
    Way::Polynomial,
    Way::Rewriting,
    Way::LinearWithCongruence,
    Way::Congruence,
    Way::Bits,
];

#[derive(Clone, Copy)]
enum Way {
    Trivial,
    Congruence,
    Linear,
    LinearWithCongruence,
    Absurd,
    Polynomial,
    Bits,
    Rewriting,
}

impl Engine {
    /// Closes a goal about code in the first way whose proof `accept` takes.
    pub fn close_code_goal<T>(
        &mut self,
        goal: &Goal,
        span: Span,
        mut accept: impl FnMut(&mut Self) -> Option<T>,
    ) -> Option<T> {
        for way in WAYS_FOR_CODE {
            let before = self.meta.snapshot();
            if self.closes(goal, way, span) {
                if let Some(taken) = accept(self) {
                    return Some(taken);
                }
            }
            self.meta.rollback(before);
        }
        None
    }

    /// Closes a goal without help, or says what is left.
    pub fn tac_aut(&mut self, goal: Goal, span: Span) -> TF<()> {
        let mut goal = goal;
        loop {
            let target = self.whnf_pi(goal.target).at_t(span)?;
            if !matches!(self.k.store.kind(target), ExprKind::Pi(..)) {
                break;
            }
            goal = self.intro1(goal, None, span)?;
        }
        let target = self.instantiate(goal.target);
        if let Some((left, right)) = self.match_and(target) {
            let sides = [left, right].map(|side| self.new_goal(goal.scope.clone(), side));
            let intro = self.k.store.name("And.intro");
            let intro = self.k.store.mk_const(intro, &[]);
            let proof = self.app(intro, &[left, right, sides[0].term, sides[1].term]);
            self.close(&goal, proof).at_t(span)?;
            return sides
                .into_iter()
                .try_for_each(|side| self.tac_aut(side, span));
        }
        for way in WAYS {
            let before = self.meta.snapshot();
            if self.closes(&goal, way, span) {
                return Ok(());
            }
            self.meta.rollback(before);
        }
        let shown = self.view_goal(&goal).render();
        tfail(span, format!("`aut` leaves this goal:\n{shown}"))
    }

    fn match_and(
        &mut self,
        target: fol_kernel::ExprId,
    ) -> Option<(fol_kernel::ExprId, fol_kernel::ExprId)> {
        let and = self.n.and;
        self.match_app(target, and, 2)
            .map(|args| (args[0], args[1]))
    }

    fn closes(&mut self, goal: &Goal, way: Way, span: Span) -> bool {
        const DEPTH: u32 = 3;
        match way {
            Way::Trivial => self.try_trivial(goal, DEPTH).unwrap_or(false),
            Way::Congruence => self.close_by_congruence(goal).unwrap_or(false),
            Way::Linear => self.tac_lia(goal, span).is_ok(),
            Way::LinearWithCongruence => {
                let Ok(Some((wider, proofs))) = self.with_congruences(goal) else {
                    return false;
                };
                let is_closed =
                    self.tac_lia(&wider, span).is_ok() || self.tac_abs(&wider, span).is_ok();
                if !is_closed {
                    return false;
                }
                let mut proof = self.instantiate(wider.term);
                for (local, equation) in proofs {
                    proof = self.replace_local_with(proof, local, equation);
                }
                self.close(goal, proof).is_ok()
            }
            Way::Absurd => self.tac_abs(goal, span).is_ok(),
            Way::Polynomial => self.tac_ring(goal, span).is_ok(),
            Way::Bits => self.tac_bv(goal, span).is_ok(),
            Way::Rewriting => {
                let mut state = TacState {
                    goals: vec![goal.clone()],
                };
                let rewrite = Tactic {
                    span,
                    name: Ident::new("smp", span),
                    options: Vec::new(),
                    args: Vec::new(),
                    arms: Vec::new(),
                };
                self.tac_smp(&mut state, &rewrite).is_ok()
                    && state.goals.iter().all(|left| {
                        self.tac_lia(left, span).is_ok() || self.tac_rfl(left, span).is_ok()
                    })
            }
        }
    }
}
