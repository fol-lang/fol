//! Which clause variables are bound, and by what.

use crate::ir::{Clause, CmpOp, Compare, Expr, Goal, Literal, Term, VarId};

/// Which side of an equality the assigned variable stands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// `var == expr`: evaluate the right-hand side.
    Lhs,
    /// `expr == var`: evaluate the left-hand side.
    Rhs,
}

impl Side {
    /// The expression whose value the variable receives.
    pub fn source(self, compare: &Compare) -> &Expr {
        match self {
            Self::Lhs => &compare.rhs,
            Self::Rhs => &compare.lhs,
        }
    }
}

/// The variable an equality assigns: one side is a lone unbound variable and
/// every variable of the other side is bound.
pub fn assignable(compare: &Compare, bound: &[bool]) -> Option<(VarId, Side)> {
    if compare.op != CmpOp::Eq {
        return None;
    }
    let all_bound = |expr: &Expr| expr.vars().iter().all(|var| bound[var.index()]);
    if let Some(var) = compare.lhs.as_var() {
        if !bound[var.index()] && all_bound(&compare.rhs) {
            return Some((var, Side::Lhs));
        }
    }
    if let Some(var) = compare.rhs.as_var() {
        if !bound[var.index()] && all_bound(&compare.lhs) {
            return Some((var, Side::Rhs));
        }
    }
    None
}

pub(crate) struct Binding {
    pub bound: Vec<bool>,
    /// The body index of the equality that assigned each variable, for
    /// variables no binding goal binds.
    pub assigned_by: Vec<Option<(usize, Side)>>,
    /// Variables that only an operator or call over variables can bind,
    /// directly or through copies.
    pub computed: Vec<bool>,
}

/// Whether an expression builds a value from variables with an operator or
/// call. Constants and bare variables do not.
fn invents(expr: &Expr) -> bool {
    !matches!(expr, Expr::Var(_) | Expr::Const(_)) && !expr.vars().is_empty()
}

/// Assigns variables through the equalities whose source `admit` accepts,
/// to a fixpoint.
fn close(
    clause: &Clause,
    bound: &mut [bool],
    assigned_by: &mut [Option<(usize, Side)>],
    admit: impl Fn(&Expr) -> bool,
) {
    loop {
        let mut progress = false;
        for (index, literal) in clause.body.iter().enumerate() {
            if let Literal::Compare(compare) = literal {
                if let Some((var, side)) = assignable(compare, bound) {
                    if admit(side.source(compare)) {
                        bound[var.index()] = true;
                        assigned_by[var.index()] = Some((index, side));
                        progress = true;
                    }
                }
            }
        }
        if !progress {
            return;
        }
    }
}

/// Binds every variable of the goals `binds` accepts, then closes over the
/// equalities: first those copying a constant or a bound variable, then the
/// rest. Variables only the second closure reaches are computed. Neither
/// result depends on literal order.
pub(crate) fn analyze(clause: &Clause, binds: impl Fn(&Goal) -> bool) -> Binding {
    let mut bound = vec![false; clause.vars.len()];
    for literal in &clause.body {
        if let Literal::Goal(goal) = literal {
            if binds(goal) {
                for arg in &goal.args {
                    if let Term::Var(var) = arg {
                        bound[var.index()] = true;
                    }
                }
            }
        }
    }
    let mut assigned_by = vec![None; clause.vars.len()];
    close(clause, &mut bound, &mut assigned_by, |source| {
        !invents(source)
    });
    let plain = bound.clone();
    close(clause, &mut bound, &mut assigned_by, |_| true);
    let computed = bound
        .iter()
        .zip(&plain)
        .map(|(now, before)| *now && !*before)
        .collect();
    Binding {
        bound,
        assigned_by,
        computed,
    }
}
