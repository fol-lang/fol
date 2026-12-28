//! The parts of a contract that were not proved, by names that tell their role
//! and what they are about: `overflow-total`, `in_bounds-i`, `returns`.

use fol_kernel::{BinderInfo, ExprId, ExprKind};

use crate::engine::{Engine, Fuel, DEFAULT_FUEL};
use crate::error::{LawFault, Obligation};
use crate::pre::Span;
use crate::scope::{LocalKind, Scope};
use crate::tactic::Goal;

/// The names of what a proof over a loop assumes, which its parts do not show.
pub const INDUCTION: &str = "ih";
pub const MEASURED: &str = "dec";

/// A contract that was not proved, as one goal and in parts.
pub struct Unproved {
    pub goal: String,
    pub parts: Vec<Obligation>,
}

impl Unproved {
    pub fn fault(self, tried: &[&str]) -> LawFault {
        if self.parts.is_empty() {
            return LawFault::Missing {
                law_text: self.goal,
                generics: Vec::new(),
                tried: tried.iter().map(ToString::to_string).collect(),
            };
        }
        LawFault::Obligations(self.parts)
    }
}

/// Finds the parts of `goal`, that an outcome holds, which are not proved alone.
pub fn explain(e: &mut Engine, goal: &Goal, span: Span) -> Unproved {
    let mut walk = Walk {
        span,
        steps: 0,
        failed: Vec::new(),
        after: Vec::new(),
    };
    let target = e.instantiate(goal.target);
    if let Some(claim) = Claim::read(e, target) {
        walk.outcome(e, &goal.scope, claim);
    }
    Unproved {
        goal: e.view_goal(goal).render(),
        parts: walk.failed,
    }
}

/// `out.holds R E outcome post`.
#[derive(Clone, Copy)]
struct Claim {
    result: ExprId,
    error: ExprId,
    outcome: ExprId,
    post: ExprId,
}

impl Claim {
    fn read(e: &Engine, target: ExprId) -> Option<Self> {
        match head(e, target) {
            (Some(name), args) if name == "out.holds" => match args[..] {
                [result, error, outcome, post] => Some(Self {
                    result,
                    error,
                    outcome,
                    post,
                }),
                _ => None,
            },
            _ => None,
        }
    }

    fn of(self, outcome: ExprId) -> Self {
        Self { outcome, ..self }
    }

    fn statement(self, e: &mut Engine) -> ExprId {
        let name = e.k.store.name("out.holds");
        let holds = e.k.store.mk_const(name, &[]);
        e.app(holds, &[self.result, self.error, self.outcome, self.post])
    }
}

struct Walk {
    span: Span,
    steps: usize,
    failed: Vec<Obligation>,
    /// What the outcome is passed on to, the next one last.
    after: Vec<ExprId>,
}

/// The name of the constant that a term applies, and its arguments.
fn head(e: &Engine, x: ExprId) -> (Option<String>, Vec<ExprId>) {
    let (function, args) = e.k.store.app_args(x);
    let name = e.k.store.const_name(function);
    (name.map(|name| e.k.store.render_name(name)), args)
}

/// The variable or field that a printed term is about: the first name that is
/// neither a function nor the start of a path.
fn subject(text: &str) -> String {
    let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_alphabetic() || c == '_') {
        let from = &rest[start..];
        let end = from.find(|c| !is_part(c)).unwrap_or(from.len());
        let (name, after) = from.split_at(end);
        if !after.starts_with('(') && !after.starts_with("::") {
            let last = name.trim_end_matches('.').rsplit('.').next();
            return last.unwrap_or(name).to_string();
        }
        rest = after;
    }
    String::new()
}

fn labelled(role: &str, text: &str) -> String {
    match subject(text) {
        subject if subject.is_empty() => role.to_string(),
        subject => format!("{role}-{subject}"),
    }
}

impl Walk {
    fn prove(&mut self, e: &mut Engine, scope: &Scope, role: &str, target: ExprId) -> bool {
        const MOST_FAILED: usize = 4;
        e.fuel = Fuel::new(DEFAULT_FUEL);
        let goal = e.new_goal(scope.clone(), target);
        let before = e.meta.snapshot();
        let is_proved = e.close_code_goal(&goal, self.span, |_| Some(())).is_some();
        e.meta.rollback(before);
        if !is_proved && self.failed.len() < MOST_FAILED {
            let mut view = e.view_goal(&goal);
            view.hyps
                .retain(|(name, _)| name != INDUCTION && name != MEASURED);
            let name = labelled(role, &view.target);
            if self.failed.iter().all(|known| known.name != name) {
                self.failed.push(Obligation {
                    name,
                    goal: view.render(),
                });
            }
        }
        is_proved
    }

    /// Opens the binders of a continuation and assumes those that are proofs.
    fn open(&self, e: &mut Engine, scope: &mut Scope, mut body: ExprId) -> (Vec<ExprId>, ExprId) {
        let mut assumed = Vec::new();
        while let ExprKind::Lam(name, info, ty, inner) = e.k.store.kind(body) {
            let text = e.k.store.render_name(name);
            let local = e.mk_local(&text, ty, info);
            let kind = match e.is_prop(ty).unwrap_or(false) {
                true => LocalKind::Hyp,
                false => LocalKind::Param,
            };
            if kind == LocalKind::Hyp {
                assumed.push(ty);
            }
            scope.push(local, &text, ty, kind);
            body = e.k.store.instantiate1(inner, local);
        }
        (assumed, body)
    }

    fn is_break(e: &Engine, x: ExprId) -> bool {
        matches!(head(e, x).0.as_deref(), Some("out.brk"))
    }

    /// Goes through the checks and branches of an outcome.
    fn outcome(&mut self, e: &mut Engine, scope: &Scope, claim: Claim) {
        const MOST_STEPS: usize = 200;
        self.steps += 1;
        if self.steps > MOST_STEPS {
            return;
        }
        let outcome = e.head_beta(claim.outcome);
        let (name, args) = head(e, outcome);
        let name = name.unwrap_or_default();
        let member = name.rsplit('.').next().unwrap_or_default();
        match (name.as_str(), member, &args[..]) {
            ("out.ret", _, &[_, _, value]) => {
                if let Some(then) = self.after.pop() {
                    let next = e.app(then, &[value]);
                    self.outcome(e, scope, claim.of(next));
                    self.after.push(then);
                    return;
                }
                let applied = e.app(claim.post, &[value]);
                let said = e.head_beta(applied);
                self.conjuncts(e, scope, said);
            }
            ("out.then", _, &[_, _, _, _, first, then]) => {
                self.after.push(then);
                self.outcome(e, scope, claim.of(first));
                self.after.pop();
            }
            ("out.rpt", ..) => {
                let target = claim.of(outcome).statement(e);
                self.prove(e, scope, "no_report", target);
            }
            ("out.brk", ..) => {
                let target = claim.of(outcome).statement(e);
                self.prove(e, scope, "no_fault", target);
            }
            ("Decidable.rec", _, &[_, _, no, yes, _]) => self.branches(e, scope, claim, [no, yes]),
            ("Bool.rec", _, &[_, no, yes, value]) => {
                for (body, constant) in [(no, "Bool.false"), (yes, "Bool.true")] {
                    let assumed = equals(e, value, constant);
                    let mut inner = scope.clone();
                    let local = e.mk_local("h", assumed, BinderInfo::Default);
                    inner.push(local, "h", assumed, LocalKind::Hyp);
                    self.outcome(e, &inner, claim.of(body));
                }
            }
            (_, "chk", &[_, _, _, then]) => self.checked(e, scope, claim, "overflow", then),
            (_, "nz", &[_, _, _, then]) => self.checked(e, scope, claim, "nonzero", then),
            ("opt.bind", _, &[_, _, _, found, then]) => {
                let (Some(name), args) = head(e, found) else {
                    return;
                };
                let ("List.get_opt", &[ty, list, at]) = (name.as_str(), &args[..]) else {
                    return;
                };
                let inside = is_inside(e, ty, list, at);
                self.prove(e, scope, "in_bounds", inside);
                self.checked(e, scope, claim, "in_bounds", then);
            }
            _ => {
                let role = match name.rsplit_once('.') {
                    Some((_, last))
                        if crate::names::is_loop_segment(last) && self.after.is_empty() =>
                    {
                        last.replacen('_', "-", 1)
                    }
                    _ => return,
                };
                let target = claim.of(outcome).statement(e);
                e.fuel = Fuel::new(DEFAULT_FUEL);
                let failed = self.failed.len();
                self.prove(e, scope, "", target);
                if let Some(added) = self.failed.get_mut(failed) {
                    added.name = role;
                }
            }
        }
    }

    /// A check whose continuation takes the proofs that it passed.
    fn checked(&mut self, e: &mut Engine, scope: &Scope, claim: Claim, role: &str, then: ExprId) {
        let mut inner = scope.clone();
        let (assumed, body) = self.open(e, &mut inner, then);
        for proposition in assumed {
            self.prove(e, scope, role, proposition);
        }
        self.outcome(e, &inner, claim.of(body));
    }

    fn branches(&mut self, e: &mut Engine, scope: &Scope, claim: Claim, bodies: [ExprId; 2]) {
        let opened = bodies.map(|body| {
            let mut inner = scope.clone();
            let (assumed, body) = self.open(e, &mut inner, body);
            (inner, assumed, body)
        });
        let breaks = [0, 1].map(|at| Self::is_break(e, opened[at].2));
        for (at, (inner, assumed, body)) in opened.into_iter().enumerate() {
            if breaks[at] {
                continue;
            }
            if breaks[1 - at] {
                for proposition in assumed {
                    let is_index = inner.locals.iter().any(|local| {
                        local.ty == proposition && local.name.starts_with(INDEX_CHECK)
                    });
                    let role = if is_index { "in_bounds" } else { "check" };
                    self.prove(e, scope, role, proposition);
                }
            }
            self.outcome(e, &inner, claim.of(body));
        }
    }

    fn conjuncts(&mut self, e: &mut Engine, scope: &Scope, said: ExprId) {
        let said = plain(e, said);
        match head(e, said) {
            (Some(name), args) if name == "And" && args.len() == 2 => {
                args.into_iter()
                    .for_each(|part| self.conjuncts(e, scope, part));
            }
            _ => _ = self.prove(e, scope, "returns", said),
        }
    }
}

/// Replaces each part that is taken out of a value just made by the part.
fn plain(e: &mut Engine, mut x: ExprId) -> ExprId {
    const MOST_NESTED: usize = 8;
    for _ in 0..MOST_NESTED {
        let before = x;
        x = e.k.store.replace(x, &mut |store, part, _| {
            let ExprKind::Proj(_, index, value) = store.kind(part) else {
                return None;
            };
            let (maker, args) = store.app_args(value);
            let name = store.render_name(store.const_name(maker)?);
            let fields = if name == "Prod.mk" {
                &args[2..]
            } else {
                &args[..]
            };
            let is_plain =
                name == "Prod.mk" || crate::widths::by_kernel(name.strip_suffix(".mk")?).is_some();
            is_plain.then(|| fields.get(index as usize).copied())?
        });
        if x == before {
            break;
        }
    }
    x
}

/// How the reflected code names the proof that an index is not negative.
const INDEX_CHECK: &str = "h_ix";

/// That a list has an element at a place.
fn is_inside(e: &mut Engine, ty: ExprId, list: ExprId, at: ExprId) -> ExprId {
    let (less, length) = (e.k.store.name("Nat.lt"), e.k.store.name("List.len"));
    let zero = e.k.store.level_zero();
    let length = e.k.store.mk_const(length, &[zero]);
    let length = e.app(length, &[ty, list]);
    let less = e.k.store.mk_const(less, &[]);
    e.app(less, &[at, length])
}

fn equals(e: &mut Engine, value: ExprId, constant: &str) -> ExprId {
    let (eq, ty) = (e.k.store.name("Eq"), e.k.store.name("Bool"));
    let one = e.k.store.wk.one;
    let eq = e.k.store.mk_const(eq, &[one]);
    let ty = e.k.store.mk_const(ty, &[]);
    let name = e.k.store.name(constant);
    let constant = e.k.store.mk_const(name, &[]);
    e.app(eq, &[ty, value, constant])
}

#[cfg(test)]
mod tests {
    use super::{labelled, subject};

    #[test]
    fn labels_name_what_a_term_is_about() {
        for (text, expected) in [
            ("c.hits + 1 <= 9223372036854775807", "hits"),
            ("-9223372036854775808 <= total + 1", "total"),
            ("i < big::ofNat(lst::len(xs))", "i"),
            ("0 < lst::len(xs)", "xs"),
            ("1 == 2", ""),
        ] {
            assert_eq!(subject(text), expected, "{text}");
        }
        assert_eq!(labelled("returns", "1 == 2"), "returns");
        assert_eq!(labelled("overflow", "a + b <= 9"), "overflow-a");
    }
}
