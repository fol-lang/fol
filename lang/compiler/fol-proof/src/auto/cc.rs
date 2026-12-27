//! Congruence closure: what follows from the equations of a goal because equal
//! arguments give equal results. Every equation comes with a proof from
//! `Eq.trans`, `congrArg` and `congrFun` that the kernel checks.

use fol_kernel::hash::FxMap;
use fol_kernel::{BinderInfo, ExprId, ExprKind};

use crate::engine::{Engine, FR};
use crate::scope::LocalKind;
use crate::tactic::Goal;

/// The most terms that take part. Larger goals are left to other tactics.
const MOST_TERMS: usize = 600;

/// The equations added to a goal: a local that stands for each, and its proof.
pub type Equations = Vec<(ExprId, ExprId)>;

/// Why two terms were joined.
#[derive(Clone, Copy)]
enum Why {
    /// A proof that the first equals the second.
    Given(ExprId),
    /// Both apply equal functions to equal arguments.
    Congruent,
}

/// Terms in classes of equal ones.
#[derive(Default)]
pub struct Closure {
    terms: Vec<ExprId>,
    numbers: FxMap<ExprId, usize>,
    /// The class of each term, and the members of each class.
    class: Vec<usize>,
    members: Vec<Vec<usize>>,
    /// The step of each term towards the root of its tree of proofs. The flag
    /// tells that the reason states the equation the other way round.
    step: Vec<Option<(usize, Why, bool)>>,
    /// The parts of the terms that apply a function.
    parts: Vec<Option<(usize, usize)>>,
}

impl Closure {
    /// Closes the equations among the hypotheses of a goal, over its terms.
    pub fn of(e: &mut Engine, goal: &Goal) -> FR<Self> {
        let mut closure = Self::default();
        let mut given = Vec::new();
        for local in &goal.scope.locals {
            let ty = e.instantiate(local.ty);
            if local.kind == LocalKind::Generic || !e.is_prop(ty).unwrap_or(false) {
                continue;
            }
            closure.add(e, ty);
            if let Some((_, left, right)) = e.match_eq(ty) {
                given.push((left, right, local.fvar));
            }
        }
        let target = e.instantiate(goal.target);
        closure.add(e, target);
        for (left, right, proof) in given {
            let ends = (closure.numbers.get(&left), closure.numbers.get(&right));
            if let (Some(&left), Some(&right)) = ends {
                closure.join(left, right, Why::Given(proof));
            }
        }
        closure.close(e)?;
        Ok(closure)
    }

    fn add(&mut self, e: &Engine, term: ExprId) -> Option<usize> {
        if let Some(&known) = self.numbers.get(&term) {
            return Some(known);
        }
        if self.terms.len() >= MOST_TERMS || e.k.store.has_loose_bvars(term) {
            return None;
        }
        let parts = match e.k.store.kind(term) {
            ExprKind::App(function, argument) => {
                let function = self.add(e, function);
                let argument = self.add(e, argument);
                function.zip(argument)
            }
            _ => None,
        };
        let number = self.terms.len();
        self.terms.push(term);
        self.numbers.insert(term, number);
        self.class.push(number);
        self.members.push(vec![number]);
        self.step.push(None);
        self.parts.push(parts);
        Some(number)
    }

    fn join(&mut self, a: usize, b: usize, why: Why) {
        let (from, to) = (self.class[a], self.class[b]);
        if from == to {
            return;
        }
        // The tree of `a` is turned so that `a` is its root, then hung below `b`.
        let mut at = a;
        let mut above = self.step[a].take();
        while let Some((next, reason, flipped)) = above {
            above = self.step[next].replace((at, reason, !flipped));
            at = next;
        }
        self.step[a] = Some((b, why, false));
        for member in std::mem::take(&mut self.members[from]) {
            self.class[member] = to;
            self.members[to].push(member);
        }
    }

    /// Joins applications of equal parts until nothing changes.
    fn close(&mut self, e: &mut Engine) -> FR<()> {
        loop {
            e.tick()?;
            let mut known: FxMap<(usize, usize), Vec<usize>> = FxMap::default();
            let mut joined = false;
            for number in 0..self.terms.len() {
                let Some((function, argument)) = self.parts[number] else {
                    continue;
                };
                let key = (self.class[function], self.class[argument]);
                for &other in known.get(&key).into_iter().flatten() {
                    if self.class[other] != self.class[number] && self.fits(e, number, other)? {
                        self.join(number, other, Why::Congruent);
                        joined = true;
                        break;
                    }
                }
                known.entry(key).or_default().push(number);
            }
            if !joined {
                return Ok(());
            }
        }
    }

    /// Whether a proof can replace the argument: its value may not be part of
    /// the type of the result.
    fn fits(&self, e: &mut Engine, a: usize, b: usize) -> FR<bool> {
        let (Some((f, x)), Some((g, y))) = (self.parts[a], self.parts[b]) else {
            return Ok(false);
        };
        if x == y {
            return Ok(true);
        }
        for function in [f, g] {
            let ty = e.infer(self.terms[function])?;
            let ty = e.whnf_pi(ty)?;
            let ExprKind::Pi(_, _, _, result) = e.k.store.kind(ty) else {
                return Ok(false);
            };
            if e.k.store.has_loose_bvars(result) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The classes with more than one term.
    pub fn classes(&self) -> impl Iterator<Item = Vec<ExprId>> + '_ {
        let classes = self.members.iter().filter(|members| members.len() > 1);
        classes.map(|members| members.iter().map(|&at| self.terms[at]).collect())
    }

    /// A proof that two terms are equal, if they are.
    pub fn equal(&self, e: &mut Engine, a: ExprId, b: ExprId) -> FR<Option<ExprId>> {
        let ends = (self.numbers.get(&a), self.numbers.get(&b));
        let (Some(&a), Some(&b)) = ends else {
            return Ok(None);
        };
        if self.class[a] != self.class[b] {
            return Ok(None);
        }
        self.explain(e, a, b).map(Some)
    }

    fn explain(&self, e: &mut Engine, a: usize, b: usize) -> FR<ExprId> {
        e.tick()?;
        let ty = e.infer(self.terms[a])?;
        let mut above_a = vec![a];
        while let Some((next, _, _)) = self.step[*above_a.last().expect("a start")] {
            above_a.push(next);
        }
        let mut meeting = b;
        let mut proof_b = e.mk_refl(ty, self.terms[b])?;
        while !above_a.contains(&meeting) {
            let (next, why, flipped) = self.step[meeting].expect("both lie in one tree");
            // The proof so far leads from the meeting point to `b`.
            let back = self.reason(e, next, meeting, why, !flipped)?;
            let terms = [next, meeting, b].map(|at| self.terms[at]);
            proof_b = chain(e, ty, terms, back, proof_b)?;
            meeting = next;
        }
        let mut proof = e.mk_refl(ty, self.terms[a])?;
        let mut at = a;
        while at != meeting {
            let (next, why, flipped) = self.step[at].expect("both lie in one tree");
            let on = self.reason(e, at, next, why, flipped)?;
            let terms = [a, at, next].map(|at| self.terms[at]);
            proof = chain(e, ty, terms, proof, on)?;
            at = next;
        }
        let terms = [a, meeting, b].map(|at| self.terms[at]);
        chain(e, ty, terms, proof, proof_b)
    }

    /// The proof of one step from `a` to `b`.
    fn reason(&self, e: &mut Engine, a: usize, b: usize, why: Why, flipped: bool) -> FR<ExprId> {
        match why {
            Why::Given(proof) if !flipped => Ok(proof),
            Why::Given(proof) => {
                let ty = e.infer(self.terms[a])?;
                let level = e.sort_level(ty)?;
                let symm = e.cnst(e.n.eq_symm, &[level]);
                Ok(e.app(symm, &[ty, self.terms[b], self.terms[a], proof]))
            }
            Why::Congruent => self.congruence(e, a, b),
        }
    }

    fn congruence(&self, e: &mut Engine, a: usize, b: usize) -> FR<ExprId> {
        let (f, x) = self.parts[a].expect("a congruent term applies a function");
        let (g, y) = self.parts[b].expect("a congruent term applies a function");
        let [ft, xt, gt, yt] = [f, x, g, y].map(|at| self.terms[at]);
        let function_ty = e.infer(ft)?;
        let function_ty = e.whnf_pi(function_ty)?;
        let ExprKind::Pi(name, info, from, result) = e.k.store.kind(function_ty) else {
            return Err(crate::engine::Fail::msg("a function has no function type"));
        };
        let (from_level, middle) = (e.sort_level(from)?, e.app(ft, &[yt]));
        let result_ty = e.k.store.instantiate1(result, xt);
        let result_level = e.sort_level(result_ty)?;
        let on_argument = if x == y {
            e.mk_refl(result_ty, self.terms[a])?
        } else {
            let equal = self.explain(e, x, y)?;
            let congr = e.cnst(e.n.congr_arg, &[from_level, result_level]);
            e.app(congr, &[from, result_ty, xt, yt, ft, equal])
        };
        if f == g {
            return Ok(on_argument);
        }
        let equal = self.explain(e, f, g)?;
        let family = e.k.store.mk_lambda(name, info, from, result);
        let congr = e.cnst(e.n.congr_fun, &[from_level, result_level]);
        let on_function = e.app(congr, &[from, family, ft, gt, equal, yt]);
        let ends = [self.terms[a], middle, self.terms[b]];
        chain(e, result_ty, ends, on_argument, on_function)
    }
}

/// `Eq.trans` over the three terms.
fn chain(e: &mut Engine, ty: ExprId, terms: [ExprId; 3], p: ExprId, q: ExprId) -> FR<ExprId> {
    let [a, b, c] = terms;
    let is_refl = |e: &Engine, proof| {
        let head = e.k.store.app_fn(proof);
        e.k.store.is_const_named(head, e.n.eq_refl)
    };
    if a == b && is_refl(e, p) {
        return Ok(q);
    }
    if b == c && is_refl(e, q) {
        return Ok(p);
    }
    let level = e.sort_level(ty)?;
    let trans = e.cnst(e.n.eq_trans, &[level]);
    Ok(e.app(trans, &[ty, a, b, c, p, q]))
}

impl Engine {
    /// Closes a goal by its equations alone: an equation, a hypothesis about
    /// equal terms, or two unequal terms that turn out to be equal.
    pub fn close_by_congruence(&mut self, goal: &Goal) -> FR<bool> {
        let closure = Closure::of(self, goal)?;
        let target = self.instantiate(goal.target);
        if let Some((_, left, right)) = self.match_eq(target) {
            if let Some(proof) = closure.equal(self, left, right)? {
                self.close(goal, proof)?;
                return Ok(true);
            }
        }
        for local in &goal.scope.locals {
            let ty = self.instantiate(local.ty);
            if local.kind == LocalKind::Generic || !self.is_prop(ty).unwrap_or(false) {
                continue;
            }
            if let Some(same) = closure.equal(self, ty, target)? {
                let cast = self.cnst(self.n.eq_mp, &[self.k.store.level_zero()]);
                let proof = self.app(cast, &[ty, target, same, local.fvar]);
                self.close(goal, proof)?;
                return Ok(true);
            }
            let Some(denied) = self.match_not(ty) else {
                continue;
            };
            let Some((_, left, right)) = self.match_eq(denied) else {
                continue;
            };
            if let Some(proof) = closure.equal(self, left, right)? {
                let contradiction = self.app(local.fvar, &[proof]);
                let proof = self.mk_false_elim(target, contradiction)?;
                self.close(goal, proof)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The goal with an equation for each term that congruence makes equal to
    /// another, and the proofs of these equations by their locals.
    pub fn with_congruences(&mut self, goal: &Goal) -> FR<Option<(Goal, Equations)>> {
        const MOST_EQUATIONS: usize = 24;
        let closure = Closure::of(self, goal)?;
        let known: Vec<ExprId> = goal.scope.locals.iter().map(|local| local.ty).collect();
        let mut scope = goal.scope.clone();
        let mut proofs = Vec::new();
        let classes: Vec<Vec<ExprId>> = closure.classes().collect();
        for class in classes {
            let ty = self.infer(class[0])?;
            if self.sort_level(ty)? == self.k.store.level_zero() || self.is_function(ty)? {
                continue;
            }
            for &term in &class[1..] {
                let statement = self.mk_eq(ty, class[0], term)?;
                if known.contains(&statement) || proofs.len() >= MOST_EQUATIONS {
                    continue;
                }
                let Some(proof) = closure.equal(self, class[0], term)? else {
                    continue;
                };
                let local = self.mk_local("same", statement, BinderInfo::Default);
                scope.push(local, "same", statement, LocalKind::Hyp);
                proofs.push((local, proof));
            }
        }
        if proofs.is_empty() {
            return Ok(None);
        }
        Ok(Some((self.new_goal(scope, goal.target), proofs)))
    }

    fn is_function(&mut self, ty: ExprId) -> FR<bool> {
        let ty = self.whnf(ty)?;
        let kind = self.k.store.kind(ty);
        Ok(matches!(kind, ExprKind::Pi(..) | ExprKind::Sort(_)))
    }
}
