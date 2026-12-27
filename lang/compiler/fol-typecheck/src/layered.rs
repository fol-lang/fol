//! A map whose copies share what they had in common.

use std::collections::BTreeMap;
use std::sync::Arc;

/// Copying costs nothing until one of the copies changes, and then only the
/// changed entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Layered<K, V> {
    below: Arc<BTreeMap<K, V>>,
    /// The entries that differ from those below.
    own: BTreeMap<K, V>,
}

impl<K: Ord + Copy, V: Clone> Layered<K, V> {
    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        let own = (!self.own.is_empty()).then(|| self.own.get(key));
        own.flatten().or_else(|| self.below.get(key))
    }

    pub(crate) fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        if self.is_whole() {
            return Arc::get_mut(&mut self.below)?.get_mut(key);
        }
        if !self.own.contains_key(key) {
            self.own.insert(*key, self.below.get(key)?.clone());
        }
        self.own.get_mut(key)
    }

    /// The entry of `key`, which `make` gives when there is none.
    pub(crate) fn get_or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> &mut V {
        if self.get(&key).is_none() {
            self.insert(key, make());
        }
        self.get_mut(&key).expect("the entry exists")
    }

    pub(crate) fn insert(&mut self, key: K, value: V) {
        if self.is_whole() {
            if let Some(below) = Arc::get_mut(&mut self.below) {
                below.insert(key, value);
                return;
            }
        }
        self.own.insert(key, value);
    }

    /// The entries that changed since the map was copied.
    pub(crate) fn into_own(self) -> BTreeMap<K, V> {
        self.own
    }

    /// Puts the changed entries among the others.
    pub(crate) fn settle(&mut self) {
        if !self.own.is_empty() {
            Arc::make_mut(&mut self.below).append(&mut self.own);
        }
    }

    /// The values in the order of their keys.
    pub(crate) fn values(&self) -> Box<dyn Iterator<Item = &V> + '_> {
        if self.own.is_empty() {
            return Box::new(self.below.values());
        }
        let mut all: BTreeMap<&K, &V> = self.below.iter().collect();
        all.extend(&self.own);
        Box::new(all.into_values())
    }

    /// Whether no other copy shares the entries and all of them are below.
    fn is_whole(&mut self) -> bool {
        self.own.is_empty() && Arc::get_mut(&mut self.below).is_some()
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for Layered<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Self {
        Self {
            below: Arc::new(entries.into_iter().collect()),
            own: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Layered;

    #[test]
    fn a_copy_keeps_its_changes_to_itself() {
        let mut map: Layered<u32, String> = (0..4).map(|at| (at, at.to_string())).collect();
        let mut copy = map.clone();
        copy.get_mut(&1).unwrap().push('!');
        copy.insert(9, "nine".to_string());
        assert_eq!(copy.get_or_insert_with(2, String::new), "2");
        assert_eq!(map.get(&1).unwrap(), "1");
        assert!(map.get(&9).is_none());
        let values: Vec<_> = copy.values().map(String::as_str).collect();
        assert_eq!(values, ["0", "1!", "2", "3", "nine"]);

        let own = copy.into_own();
        assert_eq!(own.keys().copied().collect::<Vec<_>>(), [1, 2, 9]);
        for (key, value) in own {
            map.insert(key, value);
        }
        map.settle();
        assert_eq!(map.get(&1).unwrap(), "1!");
        map.get_mut(&1).unwrap().push('?');
        assert_eq!(map.get(&1).unwrap(), "1!?");
    }
}
