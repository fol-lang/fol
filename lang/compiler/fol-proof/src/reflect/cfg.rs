//! Control-flow facts the translator needs: successors, dominators, natural
//! loops, and the locals live at each loop header.

use std::collections::{BTreeMap, BTreeSet};

use fol_lower::{
    LoweredBlockId, LoweredInstrKind, LoweredLocalId, LoweredRoutine, LoweredTerminator,
};

/// One natural loop: its header, its blocks, and the locals its iterations carry.
#[derive(Clone, Debug)]
pub struct Loop {
    /// Position among the routine's loops, by header block order.
    pub ordinal: usize,
    pub header: LoweredBlockId,
    pub blocks: BTreeSet<LoweredBlockId>,
    /// Locals live at the header and assigned inside the loop, in id order.
    pub state: Vec<LoweredLocalId>,
}

/// A block entered from several edges outside every loop, with a branch at
/// or after it: it is translated once and bound at its nearest dominator.
#[derive(Clone, Debug)]
pub struct Join {
    pub block: LoweredBlockId,
    /// The nearest block that strictly dominates `block`.
    pub idom: LoweredBlockId,
    /// Locals live at `block` and assigned between `idom` and it, in id order.
    pub params: Vec<LoweredLocalId>,
}

#[derive(Clone, Debug, Default)]
pub struct Cfg {
    pub succs: BTreeMap<LoweredBlockId, Vec<LoweredBlockId>>,
    pub loops: Vec<Loop>,
    /// Every join, each after the joins it can reach.
    pub joins: Vec<Join>,
}

impl Cfg {
    pub fn loop_at(&self, header: LoweredBlockId) -> Option<&Loop> {
        self.loops.iter().find(|l| l.header == header)
    }

    /// The joins bound at `idom`, each after the joins it can reach.
    pub fn joins_at(&self, idom: LoweredBlockId) -> Vec<Join> {
        self.joins
            .iter()
            .filter(|j| j.idom == idom)
            .cloned()
            .collect()
    }
}

pub fn successors(t: &LoweredTerminator) -> Vec<LoweredBlockId> {
    match t {
        LoweredTerminator::Jump { target } => vec![*target],
        LoweredTerminator::Branch {
            then_block,
            else_block,
            ..
        } => vec![*then_block, *else_block],
        LoweredTerminator::Switch { cases, default, .. } => {
            let mut out: Vec<_> = cases.iter().map(|(_, target)| *target).collect();
            if let Some(default) = default {
                out.push(*default);
            }
            out
        }
        _ => Vec::new(),
    }
}

/// The locals an instruction reads and the ones it writes.
pub fn uses_defs(
    kind: &LoweredInstrKind,
    result: Option<LoweredLocalId>,
) -> (Vec<LoweredLocalId>, Vec<LoweredLocalId>) {
    use LoweredInstrKind as K;
    let push_path = |locals: &mut Vec<LoweredLocalId>, path: &[fol_lower::LoweredPlaceProj]| {
        locals.extend(
            path.iter()
                .filter_map(fol_lower::LoweredPlaceProj::selector),
        );
    };
    let mut defs: Vec<LoweredLocalId> = result.into_iter().collect();
    let uses: Vec<LoweredLocalId> = match kind {
        K::LoadLocal { local } | K::CloneLocal { local } => vec![*local],
        K::StoreLocal { local, value } => return (vec![*value], vec![*local]),
        K::BinaryOp { left, right, .. } => vec![*left, *right],
        K::UnaryOp { operand, .. }
        | K::CheckRecoverable { operand }
        | K::UnwrapRecoverable { operand }
        | K::ExtractRecoverableError { operand }
        | K::OptionalHasValue { operand }
        | K::UnwrapShell { operand }
        | K::LengthOf { operand }
        | K::Cast { operand, .. } => vec![*operand],
        K::IntrinsicCall { args, .. } | K::RuntimeHook { args, .. } | K::Call { args, .. } => {
            args.clone()
        }
        K::ClosureRef { env, .. } => env.clone(),
        K::CallIndirect { callee, args, .. } => {
            let mut v = Vec::with_capacity(args.len() + 1);
            v.push(*callee);
            v.extend(args.iter().copied());
            v
        }
        K::ConstructRecord { fields, .. } => fields.iter().map(|f| f.1).collect(),
        K::ConstructEntry { payload, .. } => payload.iter().copied().collect(),
        K::ConstructLinear { elements, .. } => elements.clone(),
        K::ConstructOptional { value, .. } | K::ConstructError { value, .. } => {
            value.iter().copied().collect()
        }
        K::ConstructOwned { value, .. }
        | K::ConsumeOwned { value }
        | K::ReadBorrow { borrow: value } => vec![*value],
        K::ConstructBorrow {
            owner,
            path,
            mutable,
            ..
        } => {
            let mut locals = vec![*owner];
            push_path(&mut locals, path);
            if *mutable && !defs.contains(owner) {
                defs.push(*owner);
            }
            locals
        }
        K::GiveBackBorrow { borrow } => vec![*borrow],
        K::FieldAccess { base, .. } => vec![*base],
        K::IndexAccess { container, index } => vec![*container, *index],
        K::ReadPlace { base, path } | K::LengthOfPlace { base, path } => {
            let mut locals = vec![*base];
            push_path(&mut locals, path);
            locals
        }
        K::StoreField {
            base, path, value, ..
        } => {
            let mut locals = vec![*base, *value];
            push_path(&mut locals, path);
            if !defs.contains(base) {
                defs.push(*base);
            }
            locals
        }
        K::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            let mut locals = vec![*base, *index, *value];
            push_path(&mut locals, path);
            if !defs.contains(base) {
                defs.push(*base);
            }
            locals
        }
        K::ContainerMutate {
            base, path, args, ..
        } => {
            let mut locals = vec![*base];
            push_path(&mut locals, path);
            locals.extend(args.iter().copied());
            if !defs.contains(base) {
                defs.push(*base);
            }
            locals
        }
        K::DropLocal { .. } => Vec::new(),
        _ => Vec::new(),
    };
    (uses, defs)
}

fn terminator_uses(t: &LoweredTerminator) -> Vec<LoweredLocalId> {
    match t {
        LoweredTerminator::Branch { condition, .. } => vec![*condition],
        LoweredTerminator::Switch { scrutinee, .. } => vec![*scrutinee],
        LoweredTerminator::Return { value }
        | LoweredTerminator::Report { value }
        | LoweredTerminator::Panic { value, .. } => value.iter().copied().collect(),
        _ => Vec::new(),
    }
}

/// Analyses `r`'s control flow.
pub fn analyse(r: &LoweredRoutine) -> Cfg {
    let mut succs = BTreeMap::new();
    let mut ids = Vec::new();
    for (id, b) in r.blocks.iter_with_ids() {
        ids.push(id);
        succs.insert(
            id,
            b.terminator.as_ref().map(successors).unwrap_or_default(),
        );
    }
    let reachable = reachable(&succs, r.entry_block);
    let doms = dominators(&succs, &ids, r.entry_block, &reachable);
    let mut preds: BTreeMap<LoweredBlockId, Vec<LoweredBlockId>> = BTreeMap::new();
    for (&b, ss) in &succs {
        if !reachable.contains(&b) {
            continue;
        }
        for &s in ss {
            preds.entry(s).or_default().push(b);
        }
    }
    let mut bodies: BTreeMap<LoweredBlockId, BTreeSet<LoweredBlockId>> = BTreeMap::new();
    for (&b, ss) in &succs {
        if !reachable.contains(&b) {
            continue;
        }
        for &h in ss {
            if doms.get(&b).is_some_and(|d| d.contains(&h)) {
                let body = bodies.entry(h).or_default();
                body.insert(h);
                let mut stack = vec![b];
                while let Some(x) = stack.pop() {
                    if body.insert(x) {
                        stack.extend(preds.get(&x).cloned().unwrap_or_default());
                    }
                }
            }
        }
    }
    let (live_in, assigned) = liveness(r, &succs);
    let loops: Vec<Loop> = bodies
        .into_iter()
        .enumerate()
        .map(|(ordinal, (header, blocks))| {
            let mut written = BTreeSet::new();
            for b in &blocks {
                written.extend(assigned.get(b).cloned().unwrap_or_default());
            }
            let state = live_in
                .get(&header)
                .map(|l| l.iter().copied().filter(|x| written.contains(x)).collect())
                .unwrap_or_default();
            Loop {
                ordinal,
                header,
                blocks,
                state,
            }
        })
        .collect();
    let in_loops: BTreeSet<LoweredBlockId> = loops
        .iter()
        .flat_map(|l| l.blocks.iter().copied())
        .collect();
    let facts = Facts {
        r,
        succs: &succs,
        preds: &preds,
        doms: &doms,
        in_loops: &in_loops,
        live_in: &live_in,
        assigned: &assigned,
    };
    let joins = joins(&facts);
    Cfg {
        succs,
        loops,
        joins,
    }
}

struct Facts<'a> {
    r: &'a LoweredRoutine,
    succs: &'a BTreeMap<LoweredBlockId, Vec<LoweredBlockId>>,
    preds: &'a BTreeMap<LoweredBlockId, Vec<LoweredBlockId>>,
    doms: &'a BTreeMap<LoweredBlockId, BTreeSet<LoweredBlockId>>,
    in_loops: &'a BTreeSet<LoweredBlockId>,
    live_in: &'a LocalSets,
    assigned: &'a LocalSets,
}

/// The joins of the routine, ordered so that a join comes after every join
/// it can reach.
fn joins(f: &Facts<'_>) -> Vec<Join> {
    let mut out = Vec::new();
    for (&j, ps) in f.preds {
        if ps.len() < 2 || f.in_loops.contains(&j) {
            continue;
        }
        let Some(dj) = f.doms.get(&j) else {
            continue;
        };
        let idom = dj
            .iter()
            .copied()
            .filter(|&d| d != j)
            .max_by_key(|d| f.doms.get(d).map_or(0, BTreeSet::len));
        let Some(idom) = idom.filter(|d| !f.in_loops.contains(d)) else {
            continue;
        };
        let mut region = BTreeSet::new();
        let mut stack = ps.clone();
        while let Some(x) = stack.pop() {
            if x != idom && region.insert(x) {
                stack.extend(f.preds.get(&x).cloned().unwrap_or_default());
            }
        }
        let after = reachable(f.succs, j);
        let branches = after.iter().any(|b| {
            matches!(
                f.r.blocks.get(*b).and_then(|x| x.terminator.as_ref()),
                Some(LoweredTerminator::Branch { .. } | LoweredTerminator::Switch { .. })
            )
        });
        if !branches || region.iter().any(|b| f.in_loops.contains(b)) {
            continue;
        }
        let mut written = BTreeSet::new();
        for b in &region {
            written.extend(f.assigned.get(b).cloned().unwrap_or_default());
        }
        let params = f
            .live_in
            .get(&j)
            .map(|l| l.iter().copied().filter(|x| written.contains(x)).collect())
            .unwrap_or_default();
        out.push((
            after.len(),
            Join {
                block: j,
                idom,
                params,
            },
        ));
    }
    out.sort_by_key(|(reach, j)| (*reach, j.block));
    out.into_iter().map(|(_, j)| j).collect()
}

pub(crate) fn reachable(
    succs: &BTreeMap<LoweredBlockId, Vec<LoweredBlockId>>,
    entry: LoweredBlockId,
) -> BTreeSet<LoweredBlockId> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![entry];
    while let Some(b) = stack.pop() {
        if seen.insert(b) {
            stack.extend(succs.get(&b).cloned().unwrap_or_default());
        }
    }
    seen
}

pub(crate) fn dominators(
    succs: &BTreeMap<LoweredBlockId, Vec<LoweredBlockId>>,
    ids: &[LoweredBlockId],
    entry: LoweredBlockId,
    reachable: &BTreeSet<LoweredBlockId>,
) -> BTreeMap<LoweredBlockId, BTreeSet<LoweredBlockId>> {
    let all: BTreeSet<LoweredBlockId> = ids
        .iter()
        .copied()
        .filter(|b| reachable.contains(b))
        .collect();
    let mut preds: BTreeMap<LoweredBlockId, Vec<LoweredBlockId>> = BTreeMap::new();
    for (&b, ss) in succs {
        if reachable.contains(&b) {
            for &s in ss {
                preds.entry(s).or_default().push(b);
            }
        }
    }
    let mut dom: BTreeMap<LoweredBlockId, BTreeSet<LoweredBlockId>> = all
        .iter()
        .map(|&b| {
            if b == entry {
                (b, BTreeSet::from([b]))
            } else {
                (b, all.clone())
            }
        })
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &all {
            if b == entry {
                continue;
            }
            let mut acc: Option<BTreeSet<LoweredBlockId>> = None;
            for p in preds.get(&b).cloned().unwrap_or_default() {
                let d = dom.get(&p).cloned().unwrap_or_default();
                acc = Some(match acc {
                    None => d,
                    Some(a) => a.intersection(&d).copied().collect(),
                });
            }
            let mut next = acc.unwrap_or_default();
            next.insert(b);
            if dom.get(&b) != Some(&next) {
                dom.insert(b, next);
                changed = true;
            }
        }
    }
    dom
}

type LocalSets = BTreeMap<LoweredBlockId, BTreeSet<LoweredLocalId>>;

/// Live-in locals per block, and the locals each block writes.
fn liveness(
    r: &LoweredRoutine,
    succs: &BTreeMap<LoweredBlockId, Vec<LoweredBlockId>>,
) -> (LocalSets, LocalSets) {
    let mut uses: LocalSets = BTreeMap::new();
    let mut defs: LocalSets = BTreeMap::new();
    for (id, b) in r.blocks.iter_with_ids() {
        let mut u = BTreeSet::new();
        let mut d = BTreeSet::new();
        for iid in &b.instructions {
            if let Some(ins) = r.instructions.get(*iid) {
                let (us, dfs) = uses_defs(&ins.kind, ins.result);
                for x in us {
                    if !d.contains(&x) {
                        u.insert(x);
                    }
                }
                for x in dfs {
                    d.insert(x);
                }
            }
        }
        if let Some(t) = &b.terminator {
            for x in terminator_uses(t) {
                if !d.contains(&x) {
                    u.insert(x);
                }
            }
        }
        uses.insert(id, u);
        defs.insert(id, d);
    }
    let mut live_in: LocalSets = uses.clone();
    let mut changed = true;
    while changed {
        changed = false;
        for (&b, ss) in succs.iter().rev() {
            let mut out = BTreeSet::new();
            for s in ss {
                out.extend(live_in.get(s).cloned().unwrap_or_default());
            }
            let d = defs.get(&b).cloned().unwrap_or_default();
            let mut inn = uses.get(&b).cloned().unwrap_or_default();
            inn.extend(out.difference(&d).copied());
            if live_in.get(&b) != Some(&inn) {
                live_in.insert(b, inn);
                changed = true;
            }
        }
    }
    (live_in, defs)
}
