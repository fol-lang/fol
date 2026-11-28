//! Hierarchical names: `anonymous`, `parent.str`, `parent.num`.

use std::cmp::Ordering;

use crate::store::{NameId, Store, StrId};

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum NameKind {
    Anonymous,
    Str(NameId, StrId),
    Num(NameId, u64),
}

impl Store {
    pub(crate) fn intern_name(&mut self, kind: NameKind) -> NameId {
        if let Some(&id) = self.name_map.get(&kind) {
            return id;
        }
        let id = NameId(self.names.len() as u32);
        self.names.push(kind);
        self.name_map.insert(kind, id);
        id
    }

    pub fn anonymous(&self) -> NameId {
        NameId(0)
    }

    pub fn name_kind(&self, name: NameId) -> NameKind {
        self.names[name.index()]
    }

    pub fn name_str(&mut self, parent: NameId, component: &str) -> NameId {
        let s = self.intern_str(component);
        self.intern_name(NameKind::Str(parent, s))
    }

    pub fn name_num(&mut self, parent: NameId, component: u64) -> NameId {
        self.intern_name(NameKind::Num(parent, component))
    }

    /// Builds a name from dot-separated string components (`Nat.add`).
    pub fn name(&mut self, dotted: &str) -> NameId {
        let mut n = self.anonymous();
        if dotted.is_empty() {
            return n;
        }
        for part in dotted.split('.') {
            n = self.name_str(n, part);
        }
        n
    }

    /// Appends a string component, e.g. `Nat` to `Nat.rec`.
    pub fn name_append(&mut self, name: NameId, component: &str) -> NameId {
        self.name_str(name, component)
    }

    /// The last string component, or `None` for numeric or anonymous names.
    pub fn name_last_str(&self, name: NameId) -> Option<&str> {
        match self.name_kind(name) {
            NameKind::Str(_, s) => Some(self.str(s)),
            _ => None,
        }
    }

    pub fn name_prefix(&self, name: NameId) -> NameId {
        match self.name_kind(name) {
            NameKind::Anonymous => name,
            NameKind::Str(p, _) | NameKind::Num(p, _) => p,
        }
    }

    /// Replaces the prefix `old` of `name` with `new`; other names are returned unchanged.
    pub fn name_replace_prefix(&mut self, name: NameId, old: NameId, new: NameId) -> NameId {
        if name == old {
            return new;
        }
        match self.name_kind(name) {
            NameKind::Anonymous => name,
            NameKind::Str(p, s) => {
                let p2 = self.name_replace_prefix(p, old, new);
                self.intern_name(NameKind::Str(p2, s))
            }
            NameKind::Num(p, k) => {
                let p2 = self.name_replace_prefix(p, old, new);
                self.intern_name(NameKind::Num(p2, k))
            }
        }
    }

    fn name_components(&self, name: NameId) -> Vec<NameKind> {
        let mut out = Vec::new();
        let mut cur = name;
        loop {
            let kind = self.name_kind(cur);
            match kind {
                NameKind::Anonymous => break,
                NameKind::Str(p, _) | NameKind::Num(p, _) => {
                    out.push(kind);
                    cur = p;
                }
            }
        }
        out.reverse();
        out
    }

    /// Total order on names: component-wise, numbers before strings.
    pub fn name_cmp(&self, a: NameId, b: NameId) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let ca = self.name_components(a);
        let cb = self.name_components(b);
        for (x, y) in ca.iter().zip(cb.iter()) {
            let ord = match (x, y) {
                (NameKind::Num(_, i), NameKind::Num(_, j)) => i.cmp(j),
                (NameKind::Num(..), NameKind::Str(..)) => Ordering::Less,
                (NameKind::Str(..), NameKind::Num(..)) => Ordering::Greater,
                (NameKind::Str(_, s), NameKind::Str(_, t)) => self.str(*s).cmp(self.str(*t)),
                _ => Ordering::Equal,
            };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        ca.len().cmp(&cb.len())
    }

    pub fn render_name(&self, name: NameId) -> String {
        let parts: Vec<String> = self
            .name_components(name)
            .into_iter()
            .map(|c| match c {
                NameKind::Str(_, s) => self.str(s).to_string(),
                NameKind::Num(_, k) => k.to_string(),
                NameKind::Anonymous => String::new(),
            })
            .collect();
        if parts.is_empty() {
            "[anonymous]".to_string()
        } else {
            parts.join(".")
        }
    }
}
