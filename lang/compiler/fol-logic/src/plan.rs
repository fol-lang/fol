//! Clause plans: the relational-algebra pipeline one clause evaluates as, and
//! what the backend emits typed Rust for.
//!
//! A plan is a sequence of operations over a binding of the clause variables.
//! Joins extend the binding from a relation; filters, assignments, and
//! antijoins test or extend it; reaching the end emits the head tuple.

use crate::check::{assignable, Side};
use crate::ir::{Literal, Program, RelId, Term, VarId};

/// Bound columns of a goal, bit `c` for column `c`.
pub type Mask = u64;

/// The widest relation a [`Mask`] can describe.
pub const MAX_ARITY: usize = 64;

pub fn bit(column: usize) -> Mask {
    1 << column
}

pub fn full_mask(arity: usize) -> Mask {
    if arity >= MAX_ARITY {
        Mask::MAX
    } else {
        (1 << arity) - 1
    }
}

/// Which tuples of a relation a join reads during semi-naive iteration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Version {
    /// Every tuple known so far (a finished relation, or old plus delta).
    Full,
    /// Tuples known before the last round.
    Old,
    /// Tuples first derived in the last round.
    Delta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Join with a positive goal: probe the `bound` columns (an index lookup,
    /// a scan when empty), bind the rest, and check repeated variables.
    Join {
        literal: usize,
        version: Version,
        bound: Mask,
    },
    /// Keep the binding when a comparison over bound variables holds.
    Filter { literal: usize },
    /// Bind `var` from the other side of an equality; drop the binding when
    /// that side is undefined.
    Assign {
        literal: usize,
        var: VarId,
        side: Side,
    },
    /// Drop the binding when some tuple of a negated goal's (finished)
    /// relation matches the `bound` columns.
    Anti { literal: usize, bound: Mask },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClausePlan {
    pub relation: RelId,
    pub clause: usize,
    pub delta: Option<usize>,
    pub ops: Vec<Op>,
}

/// Plans clause `clause` of `relation`. `recursive` lists the body indices
/// of goals on relations computed in the same fixpoint; with `delta` set,
/// that goal reads [`Version::Delta`], recursive goals before it
/// [`Version::Old`], and recursive goals after it [`Version::Full`]. The
/// delta goal comes first; afterwards the goal with the most bound columns
/// joins next, and every filter, assignment, and antijoin runs as soon as its
/// variables are bound.
///
/// # Panics
/// When `relation` is not a rule set of a checked program.
pub fn plan_clause(
    program: &Program,
    relation: RelId,
    clause: usize,
    recursive: &[usize],
    delta: Option<usize>,
) -> ClausePlan {
    let rules = program
        .relation(relation)
        .rules()
        .expect("plans are for rule sets");
    let body = &rules.clauses[clause].body;
    let vars = rules.clauses[clause].vars.len();
    let mut bound = vec![false; vars];
    let mut placed = vec![false; body.len()];
    let mut ops = Vec::new();

    let version_of = |literal: usize| -> Version {
        match delta {
            Some(delta) if literal == delta => Version::Delta,
            Some(delta) if recursive.contains(&literal) && literal < delta => Version::Old,
            _ => Version::Full,
        }
    };
    let join = |literal: usize, bound: &mut Vec<bool>, ops: &mut Vec<Op>| {
        let Literal::Goal(goal) = &body[literal] else {
            return;
        };
        let mut mask = 0;
        for (column, arg) in goal.args.iter().enumerate() {
            let fixed = match arg {
                Term::Const(_) => true,
                Term::Var(var) => bound[var.index()],
                Term::Wildcard => false,
            };
            if fixed {
                mask |= bit(column);
            }
        }
        for arg in &goal.args {
            if let Term::Var(var) = arg {
                bound[var.index()] = true;
            }
        }
        ops.push(Op::Join {
            literal,
            version: version_of(literal),
            bound: mask,
        });
    };

    if let Some(delta) = delta {
        join(delta, &mut bound, &mut ops);
        placed[delta] = true;
    }
    loop {
        loop {
            let mut progress = false;
            for (index, literal) in body.iter().enumerate() {
                if placed[index] {
                    continue;
                }
                match literal {
                    Literal::Goal(_) => continue,
                    Literal::Compare(compare) => {
                        if compare
                            .lhs
                            .vars()
                            .iter()
                            .chain(&compare.rhs.vars())
                            .all(|v| bound[v.index()])
                        {
                            ops.push(Op::Filter { literal: index });
                        } else if let Some((var, side)) = assignable(compare, &bound) {
                            bound[var.index()] = true;
                            ops.push(Op::Assign {
                                literal: index,
                                var,
                                side,
                            });
                        } else {
                            continue;
                        }
                    }
                    Literal::Not(goal) => {
                        let mut mask = 0;
                        let mut ready = true;
                        for (column, arg) in goal.args.iter().enumerate() {
                            match arg {
                                Term::Const(_) => mask |= bit(column),
                                Term::Var(var) if bound[var.index()] => mask |= bit(column),
                                Term::Var(_) => ready = false,
                                Term::Wildcard => {}
                            }
                        }
                        if !ready {
                            continue;
                        }
                        ops.push(Op::Anti {
                            literal: index,
                            bound: mask,
                        });
                    }
                }
                placed[index] = true;
                progress = true;
            }
            if !progress {
                break;
            }
        }
        let next = body
            .iter()
            .enumerate()
            .filter(|(index, literal)| !placed[*index] && matches!(literal, Literal::Goal(_)))
            .max_by_key(|(index, literal)| {
                let fixed = literal.goal().map_or(0, |goal| {
                    goal.args
                        .iter()
                        .filter(|arg| match arg {
                            Term::Const(_) => true,
                            Term::Var(var) => bound[var.index()],
                            Term::Wildcard => false,
                        })
                        .count()
                });
                (fixed, std::cmp::Reverse(*index))
            })
            .map(|(index, _)| index);
        let Some(next) = next else {
            break;
        };
        join(next, &mut bound, &mut ops);
        placed[next] = true;
    }
    ClausePlan {
        relation,
        clause,
        delta,
        ops,
    }
}
