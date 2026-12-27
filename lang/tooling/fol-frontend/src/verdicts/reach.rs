//! What each node of a graph leads to.

/// A set of small numbers.
#[derive(Clone)]
pub(super) struct Set(Vec<u64>);

impl Set {
    pub(super) fn new(len: usize) -> Self {
        Self(vec![0; len.div_ceil(64)])
    }

    /// Adds `at` and tells whether it is new.
    pub(super) fn insert(&mut self, at: usize) -> bool {
        let word = &mut self.0[at / 64];
        let before = *word;
        *word |= 1 << (at % 64);
        before != *word
    }

    pub(super) fn contains(&self, at: usize) -> bool {
        self.0[at / 64] >> (at % 64) & 1 == 1
    }

    pub(super) fn extend(&mut self, other: &Self) {
        for (word, other) in self.0.iter_mut().zip(&other.0) {
            *word |= other;
        }
    }

    pub(super) fn clear(&mut self) {
        self.0.fill(0);
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(at, &word)| {
            let rest = |word: &u64| Some(word & (word - 1)).filter(|&rest| rest != 0);
            let bits = std::iter::successors(Some(word).filter(|&word| word != 0), rest);
            bits.map(move |word| at * 64 + word.trailing_zeros() as usize)
        })
    }
}

/// The nodes that each node leads to, itself included. Nodes that lead to each
/// other share a set.
pub(super) struct Reach {
    group: Vec<usize>,
    sets: Vec<Set>,
}

impl Reach {
    /// Follows `edges`, which hold the targets of every node.
    pub(super) fn new(edges: &[Vec<usize>]) -> Self {
        const OPEN: usize = usize::MAX;
        let mut reach = Self {
            group: vec![OPEN; edges.len()],
            sets: Vec::new(),
        };
        // Tarjan's search finds each group after all groups that it leads to.
        let mut order = vec![OPEN; edges.len()];
        let mut low = vec![0; edges.len()];
        let mut waiting = Vec::new();
        let mut path: Vec<(usize, usize)> = Vec::new();
        let mut count = 0;
        for start in 0..edges.len() {
            if order[start] != OPEN {
                continue;
            }
            path.push((start, 0));
            while let Some(&mut (node, ref mut next)) = path.last_mut() {
                if *next == 0 {
                    order[node] = count;
                    low[node] = count;
                    count += 1;
                    waiting.push(node);
                }
                if let Some(&target) = edges[node].get(*next) {
                    *next += 1;
                    if order[target] == OPEN {
                        path.push((target, 0));
                    } else if reach.group[target] == OPEN {
                        low[node] = low[node].min(order[target]);
                    }
                    continue;
                }
                path.pop();
                if let Some(&(before, _)) = path.last() {
                    low[before] = low[before].min(low[node]);
                }
                if low[node] == order[node] {
                    let first = waiting.iter().rposition(|&other| other == node);
                    let members = waiting.split_off(first.expect("the node is waiting"));
                    reach.close(members, edges);
                }
            }
        }
        reach
    }

    fn close(&mut self, members: Vec<usize>, edges: &[Vec<usize>]) {
        let group = self.sets.len();
        members.iter().for_each(|&node| self.group[node] = group);
        let mut set = Set::new(edges.len());
        let mut joined = std::collections::HashSet::from([group]);
        for node in members {
            set.insert(node);
            for &target in &edges[node] {
                let other = self.group[target];
                if joined.insert(other) {
                    set.extend(&self.sets[other]);
                }
            }
        }
        self.sets.push(set);
    }

    pub(super) fn from(&self, node: usize) -> &Set {
        &self.sets[self.group[node]]
    }
}

#[cfg(test)]
mod tests {
    use super::{Reach, Set};

    #[test]
    fn sets_list_what_they_hold() {
        let mut set = Set::new(200);
        for at in [0, 63, 64, 199] {
            assert!(set.insert(at) && !set.insert(at));
        }
        assert_eq!(set.iter().collect::<Vec<_>>(), [0, 63, 64, 199]);
        assert!(set.contains(63) && !set.contains(65));
        set.clear();
        assert_eq!(set.iter().count(), 0);
    }

    #[test]
    fn reach_agrees_with_a_plain_search() {
        let mut state = 7u32;
        let mut random = |below: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize % below
        };
        for round in 0..200 {
            let nodes = 1 + round % 40;
            let mut edges = vec![Vec::new(); nodes];
            for _ in 0..random(3 * nodes) {
                edges[random(nodes)].push(random(nodes));
            }
            let reach = Reach::new(&edges);
            for start in 0..nodes {
                let mut found = Set::new(nodes);
                let mut open = vec![start];
                while let Some(node) = open.pop() {
                    if found.insert(node) {
                        open.extend(&edges[node]);
                    }
                }
                let reached: Vec<_> = reach.from(start).iter().collect();
                assert_eq!(reached, found.iter().collect::<Vec<_>>(), "{edges:?}");
            }
        }
    }
}
