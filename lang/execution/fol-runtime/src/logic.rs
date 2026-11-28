//! Typed relations and the semi-naive building blocks emitted `log` code runs
//! on. Heap-backed: available to `memo` and `std` artifacts.
//!
//! A clause plan from `fol-logic` lowers to straight-line Rust over these
//! types. With `T` the column tuple (the element type for one column):
//!
//! - scan: `for t in rel.iter()`, or `rec.recent().iter()` for the delta goal
//! - indexed join: `for t in index.get(&key)` on a finished relation, or
//!   `rec_index.old(&key)` / `rec_index.full(&key)` inside a recursive
//!   component
//! - filter: an `if` over bound values
//! - antijoin: `if !rel.has(&t)` (every column bound) or
//!   `if !index.contains_key(&key)`
//! - head: `out.add(tuple)` for a non-recursive relation, `rec.insert(tuple)`
//!   inside a recursive component
//!
//! A recursive component keeps one [`Recursive`] per member and one
//! [`RecursiveIndex`] per probed mask, and loops
//! `while a.advance() | b.advance() { a_index.track(&a); ...; clauses }`
//! (`|`, not `||`, so every member advances). [`Recursive::complete`] then
//! yields the finished [`Relation`].

use std::cell::RefCell;
use std::collections::{btree_set, BTreeMap, BTreeSet};

use crate::builtins::FolLength;
use crate::error::{RuntimeError, RuntimeErrorKind};
use crate::memo::FolSet;
use crate::value::FolInt;

/// A `rel[...]` value: a finite set of tuples, iterated in order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Relation<T: Ord + Clone> {
    tuples: BTreeSet<T>,
}

impl<T: Ord + Clone> Default for Relation<T> {
    fn default() -> Self {
        Self {
            tuples: BTreeSet::new(),
        }
    }
}

impl<T: Ord + Clone> Relation<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a tuple; `false` when it was already present.
    pub fn add(&mut self, tuple: T) -> bool {
        self.tuples.insert(tuple)
    }

    /// Removes a tuple; `false` when it was absent.
    pub fn remove(&mut self, tuple: &T) -> bool {
        self.tuples.remove(tuple)
    }

    pub fn has(&self, tuple: &T) -> bool {
        self.tuples.contains(tuple)
    }

    /// The number of distinct tuples.
    pub fn len(&self) -> usize {
        self.tuples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tuples.is_empty()
    }

    pub fn iter(&self) -> btree_set::Iter<'_, T> {
        self.tuples.iter()
    }

    /// Moves every tuple of `other` into this relation.
    pub fn merge(&mut self, mut other: Relation<T>) {
        if self.tuples.len() < other.tuples.len() {
            std::mem::swap(&mut self.tuples, &mut other.tuples);
        }
        self.tuples.append(&mut other.tuples);
    }

    /// The answers of a query: every `Some` the projection returns. A query
    /// with one free column collects the column; with several, a tuple of them.
    pub fn select<U: Ord + Clone>(&self, mut project: impl FnMut(&T) -> Option<U>) -> Relation<U> {
        Relation {
            tuples: self.tuples.iter().filter_map(&mut project).collect(),
        }
    }

    /// Whether any tuple satisfies `test`: a query with bound columns that
    /// are not a full tuple.
    pub fn any(&self, test: impl FnMut(&T) -> bool) -> bool {
        self.tuples.iter().any(test)
    }

    pub fn as_set(&self) -> &BTreeSet<T> {
        &self.tuples
    }

    /// The tuples as a `set[T]`, the result of a one-free-column query.
    pub fn into_set(self) -> FolSet<T> {
        FolSet::new(self.tuples)
    }

    /// The tuple at position `index` in iteration order, for `each` loops.
    pub fn at(&self, index: FolInt) -> Result<&T, RuntimeError> {
        usize::try_from(index)
            .ok()
            .and_then(|position| self.tuples.iter().nth(position))
            .ok_or_else(|| {
                RuntimeError::new(
                    RuntimeErrorKind::InvalidInput,
                    format!(
                        "index out of bounds: the relation holds {} tuples but the index is {index}",
                        self.tuples.len()
                    ),
                )
            })
    }
}

/// Checked integer arithmetic for clause expressions. Each operation runs in
/// `i128` and fits the result back into the column type, so an overflow, a
/// division by zero, or a result outside the type is `None`: the comparison
/// holding it does not hold, exactly as in `fol_logic`'s evaluators.
pub mod arith {
    fn fit<T: TryFrom<i128>>(value: Option<i128>) -> Option<T> {
        value.and_then(|value| T::try_from(value).ok())
    }

    pub fn add<T: Into<i128> + TryFrom<i128>>(lhs: T, rhs: T) -> Option<T> {
        fit(lhs.into().checked_add(rhs.into()))
    }

    pub fn sub<T: Into<i128> + TryFrom<i128>>(lhs: T, rhs: T) -> Option<T> {
        fit(lhs.into().checked_sub(rhs.into()))
    }

    pub fn mul<T: Into<i128> + TryFrom<i128>>(lhs: T, rhs: T) -> Option<T> {
        fit(lhs.into().checked_mul(rhs.into()))
    }

    /// Truncating division.
    pub fn div<T: Into<i128> + TryFrom<i128>>(lhs: T, rhs: T) -> Option<T> {
        fit(lhs.into().checked_div(rhs.into()))
    }

    /// Remainder with the sign of the dividend.
    pub fn rem<T: Into<i128> + TryFrom<i128>>(lhs: T, rhs: T) -> Option<T> {
        fit(lhs.into().checked_rem(rhs.into()))
    }

    pub fn neg<T: Into<i128> + TryFrom<i128>>(operand: T) -> Option<T> {
        fit(operand.into().checked_neg())
    }
}

impl<T: Ord + Clone> FromIterator<T> for Relation<T> {
    fn from_iter<I: IntoIterator<Item = T>>(tuples: I) -> Self {
        Self {
            tuples: tuples.into_iter().collect(),
        }
    }
}

impl<T: Ord + Clone> Extend<T> for Relation<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, tuples: I) {
        self.tuples.extend(tuples);
    }
}

impl<T: Ord + Clone> IntoIterator for Relation<T> {
    type Item = T;
    type IntoIter = btree_set::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.tuples.into_iter()
    }
}

impl<'a, T: Ord + Clone> IntoIterator for &'a Relation<T> {
    type Item = &'a T;
    type IntoIter = btree_set::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.tuples.iter()
    }
}

impl<T: Ord + Clone> FolLength for Relation<T> {
    fn fol_length(&self) -> FolInt {
        self.len() as FolInt
    }
}

fn group<K: Ord, T: Clone>(groups: &mut BTreeMap<K, Vec<T>>, key: fn(&T) -> K, tuple: &T) {
    groups.entry(key(tuple)).or_default().push(tuple.clone());
}

/// Tuples grouped by the projection of their bound columns, for indexed
/// joins and antijoins against a finished relation.
#[derive(Debug, Clone)]
pub struct Index<K: Ord, T: Clone> {
    key: fn(&T) -> K,
    groups: BTreeMap<K, Vec<T>>,
}

impl<K: Ord, T: Ord + Clone> Index<K, T> {
    pub fn new(key: fn(&T) -> K) -> Self {
        Self {
            key,
            groups: BTreeMap::new(),
        }
    }

    /// Indexes every tuple of `relation`.
    pub fn of(relation: &Relation<T>, key: fn(&T) -> K) -> Self {
        let mut index = Self::new(key);
        for tuple in relation {
            index.insert(tuple.clone());
        }
        index
    }

    pub fn insert(&mut self, tuple: T) {
        group(&mut self.groups, self.key, &tuple);
    }

    /// The tuples whose bound columns equal `key`.
    pub fn get(&self, key: &K) -> &[T] {
        self.groups.get(key).map_or(&[], Vec::as_slice)
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.groups.contains_key(key)
    }

    /// The number of distinct keys.
    pub fn len(&self) -> usize {
        self.groups.len()
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

/// A relation computed by semi-naive iteration. Tuples known before the last
/// round are `stable` (old), tuples first derived in the last round are
/// `recent` (delta), and tuples derived during the current round wait in a
/// pending buffer until [`Recursive::advance`].
#[derive(Debug)]
pub struct Recursive<T: Ord + Clone> {
    stable: Relation<T>,
    recent: Relation<T>,
    pending: RefCell<Vec<T>>,
    generation: u64,
}

impl<T: Ord + Clone> Default for Recursive<T> {
    fn default() -> Self {
        Self {
            stable: Relation::new(),
            recent: Relation::new(),
            pending: RefCell::new(Vec::new()),
            generation: 0,
        }
    }
}

impl<T: Ord + Clone> Recursive<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Derives a tuple for the next round. Takes `&self`, so a clause can
    /// read this relation's versions while it inserts.
    pub fn insert(&self, tuple: T) {
        if !self.contains(&tuple) {
            self.pending.borrow_mut().push(tuple);
        }
    }

    /// The old version: tuples known before the last round.
    pub fn stable(&self) -> &Relation<T> {
        &self.stable
    }

    /// The delta version: tuples first derived in the last round.
    pub fn recent(&self) -> &Relation<T> {
        &self.recent
    }

    /// Membership in the full version (old plus delta).
    pub fn contains(&self, tuple: &T) -> bool {
        self.stable.has(tuple) || self.recent.has(tuple)
    }

    /// The full version: old tuples, then delta tuples.
    pub fn full(&self) -> impl Iterator<Item = &T> {
        self.stable.iter().chain(self.recent.iter())
    }

    /// Ends a round: the delta joins the old tuples, and the pending tuples
    /// not already known become the new delta. `false` once a round derived
    /// nothing new: the fixpoint.
    pub fn advance(&mut self) -> bool {
        let recent = std::mem::take(&mut self.recent);
        self.stable.merge(recent);
        let mut next = BTreeSet::new();
        for tuple in self.pending.get_mut().drain(..) {
            if !self.stable.has(&tuple) {
                next.insert(tuple);
            }
        }
        self.recent = Relation { tuples: next };
        self.generation += 1;
        !self.recent.is_empty()
    }

    /// How many times [`Recursive::advance`] has run.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The finished relation: every tuple derived so far.
    pub fn complete(mut self) -> Relation<T> {
        let recent = std::mem::take(&mut self.recent);
        self.stable.merge(recent);
        self.stable.extend(self.pending.into_inner());
        self.stable
    }
}

/// An index over a [`Recursive`] relation that probes its old, delta, or full
/// version. Call [`RecursiveIndex::track`] after every advance.
#[derive(Debug, Clone)]
pub struct RecursiveIndex<K: Ord, T: Clone> {
    key: fn(&T) -> K,
    stable: BTreeMap<K, Vec<T>>,
    recent: BTreeMap<K, Vec<T>>,
    generation: u64,
}

impl<K: Ord, T: Ord + Clone> RecursiveIndex<K, T> {
    pub fn new(key: fn(&T) -> K) -> Self {
        Self {
            key,
            stable: BTreeMap::new(),
            recent: BTreeMap::new(),
            generation: 0,
        }
    }

    /// Catches up with `relation`: folds the indexed delta into the old
    /// groups and indexes the new delta. Rebuilds when more than one advance
    /// was missed.
    pub fn track(&mut self, relation: &Recursive<T>) {
        if relation.generation == self.generation {
            return;
        }
        if relation.generation == self.generation + 1 {
            for (key, mut tuples) in std::mem::take(&mut self.recent) {
                self.stable.entry(key).or_default().append(&mut tuples);
            }
        } else {
            self.stable.clear();
            for tuple in relation.stable() {
                group(&mut self.stable, self.key, tuple);
            }
            self.recent.clear();
        }
        for tuple in relation.recent() {
            group(&mut self.recent, self.key, tuple);
        }
        self.generation = relation.generation;
    }

    /// Old tuples whose bound columns equal `key`.
    pub fn old(&self, key: &K) -> &[T] {
        self.stable.get(key).map_or(&[], Vec::as_slice)
    }

    /// Delta tuples whose bound columns equal `key`.
    pub fn delta(&self, key: &K) -> &[T] {
        self.recent.get(key).map_or(&[], Vec::as_slice)
    }

    /// Old then delta tuples whose bound columns equal `key`.
    pub fn full(&self, key: &K) -> impl Iterator<Item = &T> {
        self.old(key).iter().chain(self.delta(key))
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.stable.contains_key(key) || self.recent.contains_key(key)
    }
}

pub fn module_name() -> &'static str {
    "logic"
}

#[cfg(test)]
mod tests {
    use super::{Index, Recursive, RecursiveIndex, Relation};
    use crate::builtins::len;
    use crate::memo::{FolSet, FolStr};

    #[test]
    fn relations_have_set_semantics_and_ordered_iteration() {
        let mut edges: Relation<(i64, i64)> = Relation::new();
        assert!(edges.add((2, 3)));
        assert!(edges.add((1, 2)));
        assert!(!edges.add((1, 2)));
        assert_eq!(edges.len(), 2);
        assert_eq!(len(&edges), 2);
        assert!(edges.has(&(2, 3)));
        assert_eq!(edges.iter().copied().collect::<Vec<_>>(), [(1, 2), (2, 3)]);
        assert!(edges.remove(&(1, 2)));
        assert!(!edges.remove(&(1, 2)));
        assert!(!edges.has(&(1, 2)));

        let names: Relation<FolStr> = ["bob", "ann", "bob"]
            .into_iter()
            .map(FolStr::from)
            .collect();
        assert_eq!(names.len(), 2);
        let mut more = Relation::new();
        more.add(FolStr::from("cid"));
        let mut all = names.clone();
        all.merge(more);
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn positions_follow_iteration_order() {
        let edges: Relation<(i64, i64)> = [(2, 3), (1, 2)].into_iter().collect();
        assert_eq!(edges.at(0).ok(), Some(&(1, 2)));
        assert_eq!(edges.at(1).ok(), Some(&(2, 3)));
        assert!(edges.at(2).is_err());
        assert!(edges.at(-1).is_err());
    }

    #[test]
    fn clause_arithmetic_is_undefined_outside_the_column_type() {
        use super::arith;
        assert_eq!(arith::add(2i64, 3), Some(5));
        assert_eq!(arith::add(i64::MAX, 1), None);
        assert_eq!(arith::sub(0u8, 1), None);
        assert_eq!(arith::mul(16i8, 8), None);
        assert_eq!(arith::div(7i64, 0), None);
        assert_eq!(arith::div(i64::MIN, -1), None);
        assert_eq!(arith::rem(i64::MIN, -1), Some(0));
        assert_eq!(arith::rem(-7i64, 2), Some(-1));
        assert_eq!(arith::neg(i64::MIN), None);
        assert_eq!(arith::neg(5u32), None);
    }

    #[test]
    fn queries_select_free_columns() {
        let parent: Relation<(FolStr, FolStr)> =
            [("albert", "bob"), ("albert", "betty"), ("bob", "carl")]
                .into_iter()
                .map(|(p, c)| (FolStr::from(p), FolStr::from(c)))
                .collect();
        let albert = FolStr::from("albert");
        let kids: FolSet<FolStr> = parent
            .select(|(p, c)| (*p == albert).then(|| c.clone()))
            .into_set();
        assert_eq!(
            kids,
            FolSet::from_items(vec![FolStr::from("betty"), FolStr::from("bob")])
        );
        assert!(parent.has(&(FolStr::from("bob"), FolStr::from("carl"))));
        assert!(parent.any(|(p, _)| p.as_str() == "bob"));
    }

    #[test]
    fn indexes_group_by_bound_columns() {
        let edges: Relation<(i64, i64)> = [(1, 2), (1, 3), (2, 3)].into_iter().collect();
        let mut by_source = Index::of(&edges, |edge: &(i64, i64)| edge.0);
        assert_eq!(by_source.get(&1), [(1, 2), (1, 3)]);
        assert!(by_source.get(&9).is_empty());
        assert!(!by_source.contains_key(&3));
        by_source.insert((3, 1));
        assert!(by_source.contains_key(&3));
        assert_eq!(by_source.len(), 3);
    }

    #[test]
    fn recursive_relations_move_pending_to_delta_to_old() {
        let mut reach: Recursive<i64> = Recursive::new();
        let mut index = RecursiveIndex::new(|value: &i64| value % 2);
        reach.insert(1);
        reach.insert(1);
        assert!(reach.recent().is_empty());
        assert!(reach.advance());
        index.track(&reach);
        assert_eq!(reach.recent().iter().copied().collect::<Vec<_>>(), [1]);
        assert_eq!(index.delta(&1), [1]);

        for value in reach.recent().iter() {
            reach.insert(value + 2);
            reach.insert(*value);
        }
        assert!(reach.advance());
        index.track(&reach);
        assert_eq!(reach.stable().iter().copied().collect::<Vec<_>>(), [1]);
        assert_eq!(reach.recent().iter().copied().collect::<Vec<_>>(), [3]);
        assert_eq!(index.old(&1), [1]);
        assert_eq!(index.delta(&1), [3]);
        assert_eq!(index.full(&1).copied().collect::<Vec<_>>(), [1, 3]);
        assert!(reach.contains(&3) && !reach.contains(&5));

        assert!(!reach.advance());
        assert_eq!(reach.generation(), 3);
        let mut late = RecursiveIndex::new(|value: &i64| value % 2);
        late.track(&reach);
        assert_eq!(late.old(&1), [1, 3]);
        assert_eq!(reach.complete().iter().copied().collect::<Vec<_>>(), [1, 3]);
    }
}
