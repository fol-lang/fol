//! Where the values that a routine's locals own begin and end.

use super::instr::type_needs_drop;
use super::ModuleContext;
use crate::direct::layout::RoutineAbi;
use crate::direct::opt::{collect_instr_reads, collect_term_reads, CfgInfo};
use crate::BackendResult;
use fol_lower::{
    LoweredBlockId, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocalId,
    LoweredPlaceProj, LoweredRoutine, LoweredSwitchCase, LoweredTerminator, LoweredType,
    LoweredTypeId,
};
use fol_types::tables::{HashMap, HashSet};

/// A set of small numbers.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Bits(Vec<u64>);

impl Bits {
    fn new(len: usize) -> Self {
        Self(vec![0; len.div_ceil(64)])
    }

    pub fn has(&self, at: usize) -> bool {
        self.0[at / 64] >> (at % 64) & 1 != 0
    }

    pub fn put(&mut self, at: usize) {
        self.0[at / 64] |= 1 << (at % 64);
    }

    pub fn cut(&mut self, at: usize) {
        self.0[at / 64] &= !(1 << (at % 64));
    }

    fn join(&mut self, other: &Self) {
        for (word, more) in self.0.iter_mut().zip(&other.0) {
            *word |= more;
        }
    }

    fn meet(&mut self, other: &Self) {
        for (word, more) in self.0.iter_mut().zip(&other.0) {
            *word &= more;
        }
    }

    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(at, &word)| {
            let mut rest = word;
            std::iter::from_fn(move || {
                let bit = (rest != 0).then(|| rest.trailing_zeros() as usize)?;
                rest &= rest - 1;
                Some(at * 64 + bit)
            })
        })
    }
}

/// The locals whose slots own memory, and the places that release it.
#[derive(Default)]
pub(super) struct OwnedPlan {
    index: HashMap<LoweredLocalId, usize>,
    /// The locals that may hold a value when a block starts.
    full_in: Vec<Bits>,
    /// The locals that an instruction uses last.
    pub ends_after: HashMap<LoweredInstrId, Vec<LoweredLocalId>>,
    /// The locals that a block receives and does not need.
    pub ends_at: HashMap<LoweredBlockId, Vec<LoweredLocalId>>,
    /// The locals whose value a return hands over.
    ends_in_return: HashMap<LoweredBlockId, LoweredLocalId>,
    /// The entries that a switch is the last to look at.
    ends_in_switch: HashMap<LoweredBlockId, LoweredLocalId>,
    /// The locals whose slots must be empty until they get a value.
    pub zeroed: HashSet<LoweredLocalId>,
    /// The reads of a field that nothing reads again before it is replaced.
    last_field_reads: HashSet<LoweredInstrId>,
    /// The reads that take the value behind a pointer nothing uses again.
    pub emptied_pointers: HashSet<LoweredInstrId>,
}

/// The local that a block gets from the one switch case that leads to it.
pub(super) fn bound_locals(
    routine: &LoweredRoutine,
    cfg: &CfgInfo,
) -> HashMap<LoweredBlockId, LoweredLocalId> {
    let mut bound = HashMap::default();
    for block in routine.blocks.iter() {
        let Some(LoweredTerminator::Switch { cases, .. }) = &block.terminator else {
            continue;
        };
        for (case, target) in cases {
            if let LoweredSwitchCase::EntryVariant {
                payload_binding: Some(local),
                ..
            } = case
            {
                if cfg.preds[target.0].len() == 1 && *target != routine.entry_block {
                    bound.insert(*target, *local);
                }
            }
        }
    }
    bound
}

/// The facts about a routine that the emitter has found.
pub(super) struct Facts<'a> {
    pub params: HashSet<LoweredLocalId>,
    /// Locals whose slots something outside the plan fills or releases.
    pub apart: &'a HashSet<LoweredLocalId>,
    /// Whether the slots are released in the middle of the routine.
    pub interrupted: bool,
}

impl OwnedPlan {
    pub fn index_of(&self, local: LoweredLocalId) -> Option<usize> {
        self.index.get(&local).copied()
    }

    pub fn full_at(&self, block: LoweredBlockId) -> Bits {
        self.full_in.get(block.0).cloned().unwrap_or_default()
    }

    /// The local whose value the instruction may take without leaving a trace.
    pub fn takeable(&self, instr: &LoweredInstr) -> Vec<LoweredLocalId> {
        if let LoweredInstrKind::FieldAccess { base, .. } = instr.kind {
            if self.last_field_reads.contains(&instr.id) {
                return vec![base];
            }
        }
        let Some(ends) = self.ends_after.get(&instr.id) else {
            return Vec::new();
        };
        let written = match instr.kind {
            LoweredInstrKind::StoreLocal { local, .. } => Some(local),
            _ => instr.result,
        };
        let takes = matches!(
            instr.kind,
            LoweredInstrKind::Const(_)
                | LoweredInstrKind::BinaryOp { .. }
                | LoweredInstrKind::LoadLocal { .. }
                | LoweredInstrKind::StoreLocal { .. }
                | LoweredInstrKind::StoreGlobal { .. }
                | LoweredInstrKind::StoreField { .. }
                | LoweredInstrKind::StoreIndex { .. }
                | LoweredInstrKind::ContainerMutate { .. }
                | LoweredInstrKind::Call { .. }
                | LoweredInstrKind::CallIndirect { .. }
                | LoweredInstrKind::ConstructRecord { .. }
                | LoweredInstrKind::ConstructEntry { .. }
                | LoweredInstrKind::ConstructOptional { .. }
                | LoweredInstrKind::ConstructError { .. }
                | LoweredInstrKind::ConstructLinear { .. }
                | LoweredInstrKind::ConstructMap { .. }
                | LoweredInstrKind::ConstructOwned { .. }
                | LoweredInstrKind::ConstructPointer { .. }
                | LoweredInstrKind::ConsumeOwned { .. }
                | LoweredInstrKind::FieldAccess { .. }
                | LoweredInstrKind::UnwrapRecoverable { .. }
                | LoweredInstrKind::ExtractRecoverableError { .. }
                | LoweredInstrKind::UnwrapShell { .. }
        );
        // A set leaves out a member that it already has.
        let lone_member = matches!(&instr.kind, LoweredInstrKind::ConstructSet { members, .. } if members.len() == 1);
        if !takes && !lone_member {
            return Vec::new();
        }
        let mut reads = Vec::new();
        collect_instr_reads(&instr.kind, &mut reads);
        ends.iter()
            .copied()
            .filter(|local| {
                written != Some(*local) && reads.iter().filter(|read| *read == local).count() == 1
            })
            .collect()
    }

    /// The local whose value the end of the block may take.
    pub fn takeable_at_end(&self, block: LoweredBlockId) -> Vec<LoweredLocalId> {
        let taken = [&self.ends_in_return, &self.ends_in_switch];
        taken
            .iter()
            .filter_map(|ends| ends.get(&block).copied())
            .collect()
    }

    /// Follows an instruction up to the release of what it used last.
    pub fn follow(&self, instr: &LoweredInstr, full: &mut Bits) {
        let mut touched = Vec::new();
        collect_instr_reads(&instr.kind, &mut touched);
        if let LoweredInstrKind::StoreLocal { local, .. } = instr.kind {
            touched.push(local);
        }
        touched.extend(instr.result);
        let drops = matches!(instr.kind, LoweredInstrKind::DropLocal { .. });
        for at in touched.iter().filter_map(|local| self.index_of(*local)) {
            if drops {
                full.cut(at);
            } else {
                full.put(at);
            }
        }
    }

    pub fn build(
        ctx: &ModuleContext<'_>,
        routine: &LoweredRoutine,
        facts: Facts<'_>,
    ) -> BackendResult<Self> {
        let mut plan = Self::default();
        let mut types = TypeFacts::default();
        let mut locals = Vec::new();
        for local in routine.locals.iter() {
            if !facts.apart.contains(&local.id) && local_owns(ctx, routine, local.id)? {
                plan.index.insert(local.id, locals.len());
                locals.push(local.id);
            }
        }
        if locals.is_empty() {
            return Ok(plan);
        }
        let count = locals.len();
        let blocks = routine.blocks.len();
        let cfg = CfgInfo::build(routine);
        let holders = Holders::build(ctx, &mut types, routine, &plan.index)?;
        let mut ends = Bits::new(count);
        for (at, &local) in locals.iter().enumerate() {
            let mut plain = !holders.lost.has(at);
            for ty in local_types(routine, local) {
                plain &= types.of(ctx, ty)?.plain;
            }
            if plain {
                ends.put(at);
            }
        }

        let mut bound: Vec<Option<usize>> = vec![None; blocks];
        for (block, local) in bound_locals(routine, &cfg) {
            bound[block.0] = plan.index_of(local);
        }
        let live_in = plan.live_in(routine, &holders, &cfg, &bound, count);
        let live_out = |block: usize| {
            let mut live = Bits::new(count);
            for next in &cfg.succs[block] {
                let mut wanted = live_in[next.0].clone();
                if let Some(at) = bound[next.0] {
                    wanted.cut(at);
                }
                live.join(&wanted);
            }
            live
        };

        plan.last_field_reads = plan.find_last_field_reads(ctx, routine, &holders, &cfg, &ends)?;

        // Marks what each instruction uses last, whether or not it holds a value.
        let mut last: HashMap<LoweredInstrId, Vec<usize>> = HashMap::default();
        for block in routine.blocks.iter() {
            let mut live = live_out(block.id.0);
            if let Some(LoweredTerminator::Switch { scrutinee, .. }) = &block.terminator {
                if let Some(at) = plan.index_of(*scrutinee) {
                    if !live.has(at) && !holders.lost.has(at) {
                        plan.ends_in_switch.insert(block.id, *scrutinee);
                    }
                }
            }
            if let Some(terminator) = &block.terminator {
                for at in holders.terminator_uses(terminator) {
                    live.put(at);
                }
            }
            for &id in block.instructions.iter().rev() {
                let Some(instr) = routine.instructions.get(id) else {
                    continue;
                };
                let uses = holders.instr_uses(&instr.kind);
                let set = plan.set_by(instr);
                let mut done: Vec<usize> = uses
                    .iter()
                    .chain(&set)
                    .copied()
                    .filter(|&at| ends.has(at) && !live.has(at))
                    .collect();
                let moved = holders.moved.get(&id).into_iter().flatten();
                done.extend(moved.copied().filter(|&at| !live.has(at)));
                if let LoweredInstrKind::DerefPointer {
                    pointer,
                    consuming: true,
                } = instr.kind
                {
                    if plan.index_of(pointer).is_some_and(|at| !live.has(at)) {
                        plan.emptied_pointers.insert(id);
                    }
                }
                done.sort_unstable();
                done.dedup();
                if !done.is_empty() {
                    last.insert(id, done);
                }
                if let Some(at) = set {
                    live.cut(at);
                }
                for at in uses {
                    live.put(at);
                }
            }
        }

        // Follows which locals may hold a value and which slots are filled on
        // every path.
        let mut full_out: Vec<Option<(Bits, Bits)>> = vec![None; blocks];
        plan.full_in = vec![Bits::new(count); blocks];
        let mut entry = Bits::new(count);
        for (at, local) in locals.iter().enumerate() {
            if facts.params.contains(local) {
                entry.put(at);
            }
        }
        let mut needs = Bits::new(count);
        let mut changed = true;
        while changed {
            changed = false;
            for block in routine.blocks.iter() {
                let b = block.id.0;
                let mut state =
                    (b == routine.entry_block.0).then(|| (entry.clone(), entry.clone()));
                for pred in &cfg.preds[b] {
                    if let Some((full, valid)) = &full_out[pred.0] {
                        match &mut state {
                            Some((all_full, all_valid)) => {
                                all_full.join(full);
                                all_valid.meet(valid);
                            }
                            None => state = Some((full.clone(), valid.clone())),
                        }
                    }
                }
                let Some((mut full, mut valid)) = state else {
                    continue;
                };
                if let Some(at) = bound[b] {
                    full.put(at);
                    valid.put(at);
                }
                plan.full_in[b] = full.clone();
                let unused: Vec<usize> = full
                    .iter()
                    .filter(|&at| ends.has(at) && !live_in[b].has(at))
                    .collect();
                for &at in &unused {
                    if !valid.has(at) {
                        needs.put(at);
                    }
                    full.cut(at);
                    valid.cut(at);
                }
                plan.ends_at
                    .insert(block.id, unused.into_iter().map(|at| locals[at]).collect());
                for &id in &block.instructions {
                    let Some(instr) = routine.instructions.get(id) else {
                        continue;
                    };
                    let released = match instr.kind {
                        LoweredInstrKind::DropLocal { local } => plan.index_of(local),
                        _ => None,
                    };
                    let set = plan.set_by(instr);
                    for at in set.into_iter().chain(released) {
                        if full.has(at) && !valid.has(at) {
                            needs.put(at);
                        }
                    }
                    plan.follow(instr, &mut full);
                    if let Some(at) = set {
                        valid.put(at);
                    }
                    let mut done = Vec::new();
                    for &at in last.get(&id).into_iter().flatten() {
                        if full.has(at) {
                            if !valid.has(at) {
                                needs.put(at);
                            }
                            done.push(locals[at]);
                        }
                        full.cut(at);
                        valid.cut(at);
                    }
                    plan.ends_after.insert(id, done);
                }
                if let Some(
                    LoweredTerminator::Return { value } | LoweredTerminator::Report { value },
                ) = &block.terminator
                {
                    for at in full.iter().filter(|&at| !valid.has(at)) {
                        needs.put(at);
                    }
                    if let Some(at) = value.and_then(|local| plan.index_of(local)) {
                        if ends.has(at) && full.has(at) {
                            plan.ends_in_return.insert(block.id, locals[at]);
                        }
                    }
                }
                for at in cfg.succs[b].iter().filter_map(|next| bound[next.0]) {
                    if full.has(at) && !valid.has(at) {
                        needs.put(at);
                    }
                }
                let out = Some((full, valid));
                if full_out[b] != out {
                    full_out[b] = out;
                    changed = true;
                }
            }
        }
        plan.ends_after.retain(|_, done| !done.is_empty());
        plan.ends_at.retain(|_, done| !done.is_empty());
        plan.zeroed = locals
            .iter()
            .enumerate()
            .filter(|&(at, _)| facts.interrupted || needs.has(at))
            .map(|(_, &local)| local)
            .collect();
        Ok(plan)
    }

    /// Follows each field that some instruction reads back from the exits, to
    /// find the reads after which its old value is not wanted.
    fn find_last_field_reads(
        &self,
        ctx: &ModuleContext<'_>,
        routine: &LoweredRoutine,
        holders: &Holders,
        cfg: &CfgInfo,
        ends: &Bits,
    ) -> BackendResult<HashSet<LoweredInstrId>> {
        let mut fields: Vec<(LoweredLocalId, usize, &str)> = Vec::new();
        let mut reads: HashMap<LoweredInstrId, usize> = HashMap::default();
        for instr in routine.instructions.iter() {
            let LoweredInstrKind::FieldAccess { base, field } = &instr.kind else {
                continue;
            };
            let (Some(at), Some(result)) = (self.index_of(*base), instr.result) else {
                continue;
            };
            let gives = ends.has(at) || holders.parted.contains(&instr.id);
            if !gives || !local_owns(ctx, routine, result)? {
                continue;
            }
            let known = fields
                .iter()
                .position(|(local, _, name)| local == base && *name == field.as_str());
            reads.insert(
                instr.id,
                known.unwrap_or_else(|| {
                    fields.push((*base, at, field.as_str()));
                    fields.len() - 1
                }),
            );
        }
        if fields.is_empty() {
            return Ok(HashSet::default());
        }

        // What each instruction replaces and what it reads.
        let mut effects: HashMap<LoweredInstrId, (Vec<usize>, Vec<usize>)> = HashMap::default();
        for instr in routine.instructions.iter() {
            let mut effect = (Vec::new(), Vec::new());
            let uses = holders.instr_uses(&instr.kind);
            let set = self.set_by(instr);
            for (field, (local, at, name)) in fields.iter().enumerate() {
                let dropped = matches!(instr.kind, LoweredInstrKind::DropLocal { local: gone } if gone == *local);
                let place = field_touched(&instr.kind, *local);
                if set == Some(*at) || dropped || place == Some((*name, true)) {
                    effect.0.push(field);
                }
                let apart = place.is_some_and(|(touched, whole)| touched != *name || whole);
                let used = if apart {
                    holders.uses_beside(&instr.kind, *local).contains(at)
                } else {
                    uses.contains(at)
                };
                if used {
                    effect.1.push(field);
                }
            }
            if !effect.0.is_empty() || !effect.1.is_empty() {
                effects.insert(instr.id, effect);
            }
        }

        let blocks = routine.blocks.len();
        let mut live_in = vec![Bits::new(fields.len()); blocks];
        let mut last = HashSet::default();
        let mut changed = true;
        while changed {
            changed = false;
            last.clear();
            for b in (0..blocks).rev() {
                let Some(block) = routine.blocks.get(LoweredBlockId(b)) else {
                    continue;
                };
                let mut live = Bits::new(fields.len());
                for next in &cfg.succs[b] {
                    live.join(&live_in[next.0]);
                }
                if let Some(terminator) = &block.terminator {
                    let uses = holders.terminator_uses(terminator);
                    for (field, (_, at, _)) in fields.iter().enumerate() {
                        if uses.contains(at) {
                            live.put(field);
                        }
                    }
                }
                for id in block.instructions.iter().rev() {
                    if reads.get(id).is_some_and(|&field| !live.has(field)) {
                        last.insert(*id);
                    }
                    let Some((replaced, read)) = effects.get(id) else {
                        continue;
                    };
                    replaced.iter().for_each(|&field| live.cut(field));
                    read.iter().for_each(|&field| live.put(field));
                }
                if live != live_in[b] {
                    live_in[b] = live;
                    changed = true;
                }
            }
        }
        Ok(last)
    }

    /// The local that an instruction gives a new value.
    fn set_by(&self, instr: &LoweredInstr) -> Option<usize> {
        match instr.kind {
            LoweredInstrKind::StoreLocal { local, .. } => self.index_of(local),
            _ => instr.result.and_then(|local| self.index_of(local)),
        }
    }

    fn live_in(
        &self,
        routine: &LoweredRoutine,
        holders: &Holders,
        cfg: &CfgInfo,
        bound: &[Option<usize>],
        count: usize,
    ) -> Vec<Bits> {
        let blocks = routine.blocks.len();
        let mut used = vec![Bits::new(count); blocks];
        let mut set = vec![Bits::new(count); blocks];
        for block in routine.blocks.iter() {
            let b = block.id.0;
            for &id in &block.instructions {
                let Some(instr) = routine.instructions.get(id) else {
                    continue;
                };
                for at in holders.instr_uses(&instr.kind) {
                    if !set[b].has(at) {
                        used[b].put(at);
                    }
                }
                if let Some(at) = self.set_by(instr) {
                    set[b].put(at);
                }
            }
            if let Some(terminator) = &block.terminator {
                for at in holders.terminator_uses(terminator) {
                    if !set[b].has(at) {
                        used[b].put(at);
                    }
                }
            }
        }
        let mut live_in = used.clone();
        let mut work: Vec<usize> = (0..blocks).collect();
        let mut queued = vec![true; blocks];
        while let Some(b) = work.pop() {
            queued[b] = false;
            let mut live = Bits::new(count);
            for next in &cfg.succs[b] {
                let mut wanted = live_in[next.0].clone();
                if let Some(at) = bound[next.0] {
                    wanted.cut(at);
                }
                live.join(&wanted);
            }
            for (word, gone) in live.0.iter_mut().zip(&set[b].0) {
                *word &= !gone;
            }
            live.join(&used[b]);
            if live != live_in[b] {
                live_in[b] = live;
                for pred in &cfg.preds[b] {
                    if !std::mem::replace(&mut queued[pred.0], true) {
                        work.push(pred.0);
                    }
                }
            }
        }
        live_in
    }
}

/// The one field of `local` that an instruction reaches, and whether it only
/// replaces all of it.
fn field_touched(kind: &LoweredInstrKind, local: LoweredLocalId) -> Option<(&str, bool)> {
    fn first(path: &[LoweredPlaceProj]) -> Option<&str> {
        match path.first() {
            Some(LoweredPlaceProj::Field(name)) => Some(name),
            _ => None,
        }
    }
    match kind {
        LoweredInstrKind::FieldAccess { base, field } if *base == local => Some((field, false)),
        LoweredInstrKind::ReadPlace { base, path }
        | LoweredInstrKind::LengthOfPlace { base, path }
            if *base == local =>
        {
            first(path).map(|name| (name, false))
        }
        LoweredInstrKind::StoreField {
            base, path, field, ..
        } if *base == local => match path.is_empty() {
            true => Some((field, true)),
            false => first(path).map(|name| (name, false)),
        },
        _ => None,
    }
}

/// The locals that an instruction empties by moving their whole value.
fn moved_whole(
    ctx: &ModuleContext<'_>,
    types: &mut TypeFacts,
    routine: &LoweredRoutine,
    instr: &LoweredInstr,
) -> BackendResult<Vec<LoweredLocalId>> {
    let value_type = |local: LoweredLocalId| {
        let known = routine.locals.get(local).and_then(|local| local.type_id);
        known.filter(|_| routine.recoverable_error_type(local).is_none())
    };
    let (sources, target) = match &instr.kind {
        LoweredInstrKind::UnwrapRecoverable { operand }
        | LoweredInstrKind::ExtractRecoverableError { operand } => {
            let payload = match instr.kind {
                LoweredInstrKind::UnwrapRecoverable { .. } => {
                    routine.locals.get(*operand).and_then(|local| local.type_id)
                }
                _ => routine.recoverable_error_type(*operand),
            };
            return Ok(match payload {
                Some(ty) if types.of(ctx, ty)?.moves => vec![*operand],
                _ => Vec::new(),
            });
        }
        LoweredInstrKind::LoadLocal { local } => (vec![*local], instr.result),
        LoweredInstrKind::StoreLocal { local, value } => (vec![*value], Some(*local)),
        LoweredInstrKind::UnwrapShell { operand } => (vec![*operand], instr.result),
        LoweredInstrKind::ContainerMutate { args, .. } => (args.clone(), None),
        LoweredInstrKind::ConstructOptional { value, .. }
        | LoweredInstrKind::ConstructError { value, .. } => (value.iter().copied().collect(), None),
        LoweredInstrKind::ConstructRecord { fields, .. } => {
            (fields.iter().map(|(_, value)| *value).collect(), None)
        }
        _ => return Ok(Vec::new()),
    };
    let target = match target.map(value_type) {
        Some(Some(ty)) => Some(ctx.layout.resolve_type_id(ty)?),
        Some(None) => return Ok(Vec::new()),
        None => None,
    };
    let mut reads = Vec::new();
    collect_instr_reads(&instr.kind, &mut reads);
    let mut moved = Vec::new();
    for source in sources {
        let Some(ty) = value_type(source) else {
            continue;
        };
        let mut given = ctx.layout.resolve_type_id(ty)?;
        if matches!(instr.kind, LoweredInstrKind::UnwrapShell { .. }) {
            given = match ctx.workspace.type_table().get(given) {
                Some(
                    LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) },
                ) => ctx.layout.resolve_type_id(*inner)?,
                _ => continue,
            };
        }
        let once = reads.iter().filter(|read| **read == source).count() == 1;
        if once && target.is_none_or(|target| target == given) && types.of(ctx, ty)?.moves {
            moved.push(source);
        }
    }
    Ok(moved)
}

/// The local out of which an instruction moves a part.
fn moved_part(
    ctx: &ModuleContext<'_>,
    types: &mut TypeFacts,
    routine: &LoweredRoutine,
    instr: &LoweredInstr,
) -> BackendResult<Option<LoweredLocalId>> {
    let source = match instr.kind {
        LoweredInstrKind::FieldAccess { base, .. } => base,
        LoweredInstrKind::DerefPointer {
            pointer,
            consuming: true,
        } => pointer,
        _ => return Ok(None),
    };
    let result = instr.result.and_then(|local| routine.locals.get(local));
    Ok(match result.and_then(|local| local.type_id) {
        Some(ty) if types.of(ctx, ty)?.moves => Some(source),
        _ => None,
    })
}

/// The locals that may hold an address into the memory of others.
struct Holders {
    /// The owners behind each local, itself included.
    roots: HashMap<LoweredLocalId, Vec<usize>>,
    /// The owners that each instruction empties by moving their whole value.
    moved: HashMap<LoweredInstrId, Vec<usize>>,
    /// The instructions that move a part out of a local.
    parted: HashSet<LoweredInstrId>,
    tracked: HashSet<LoweredLocalId>,
    /// Owners whose addresses may outlast every local that holds one.
    lost: Bits,
}

impl Holders {
    fn build(
        ctx: &ModuleContext<'_>,
        types: &mut TypeFacts,
        routine: &LoweredRoutine,
        index: &HashMap<LoweredLocalId, usize>,
    ) -> BackendResult<Self> {
        let mut holding = HashSet::default();
        let mut keeping = HashSet::default();
        for local in routine.locals.iter() {
            for ty in local_types(routine, local.id) {
                let facts = types.of(ctx, ty)?;
                if facts.holds_address {
                    holding.insert(local.id);
                }
                if facts.takes_address {
                    keeping.insert(local.id);
                }
            }
        }

        // Each flow leads from a local to one that gets what it holds, and its
        // address too unless the value moves.
        let mut flows: Vec<(LoweredLocalId, LoweredLocalId, bool)> = Vec::new();
        let mut moved: HashMap<LoweredInstrId, Vec<usize>> = HashMap::default();
        let mut parted = HashSet::default();
        let mut escaping: HashSet<LoweredLocalId> = HashSet::default();
        let mut reads = Vec::new();
        for instr in routine.instructions.iter() {
            reads.clear();
            collect_instr_reads(&instr.kind, &mut reads);
            let mut gone = moved_whole(ctx, types, routine, instr)?;
            let emptied: Vec<usize> = gone
                .iter()
                .filter_map(|local| index.get(local).copied())
                .collect();
            if !emptied.is_empty() {
                moved.insert(instr.id, emptied);
            }
            if let Some(source) = moved_part(ctx, types, routine, instr)? {
                parted.insert(instr.id);
                gone.push(source);
            }
            let target = match instr.kind {
                LoweredInstrKind::StoreLocal { local, .. } => Some(local),
                LoweredInstrKind::StoreField { base, .. }
                | LoweredInstrKind::StoreIndex { base, .. }
                | LoweredInstrKind::ContainerMutate { base, .. } => {
                    flows.extend(
                        reads
                            .iter()
                            .filter(|read| holding.contains(read))
                            .map(|&read| (read, base, !gone.contains(&read))),
                    );
                    instr.result
                }
                _ => instr.result,
            };
            if let Some(target) = target.filter(|target| holding.contains(target)) {
                flows.extend(
                    reads
                        .iter()
                        .map(|&read| (read, target, !gone.contains(&read))),
                );
            }
            let outlives = match &instr.kind {
                LoweredInstrKind::ForeignCall(_)
                | LoweredInstrKind::ConstructRelation { .. }
                | LoweredInstrKind::RelationOp { .. }
                | LoweredInstrKind::Query(_)
                | LoweredInstrKind::ConstraintCall { .. }
                | LoweredInstrKind::ClosureRef { .. } => true,
                LoweredInstrKind::SpawnCall { .. }
                | LoweredInstrKind::AsyncCall { .. }
                | LoweredInstrKind::StoreGlobal { .. }
                | LoweredInstrKind::StoreDeref { .. }
                | LoweredInstrKind::StoreMutexValue { .. }
                | LoweredInstrKind::ChannelSend { .. } => {
                    reads.iter().any(|read| holding.contains(read))
                }
                _ => reads.iter().any(|read| keeping.contains(read)),
            };
            if outlives {
                escaping.extend(&reads);
            }
        }

        for block in routine.blocks.iter() {
            let Some(LoweredTerminator::Switch {
                scrutinee, cases, ..
            }) = &block.terminator
            else {
                continue;
            };
            for (case, _) in cases {
                if let LoweredSwitchCase::EntryVariant {
                    payload_binding: Some(local),
                    ..
                } = case
                {
                    if holding.contains(local) {
                        let is_view =
                            match routine.locals.get(*local).and_then(|local| local.type_id) {
                                Some(id) => ctx.is_borrowed_type(id)?,
                                None => false,
                            };
                        flows.push((*scrutinee, *local, is_view));
                    }
                }
            }
        }

        let mut roots: HashMap<LoweredLocalId, HashSet<usize>> = index
            .iter()
            .map(|(&local, &at)| (local, HashSet::from_iter([at])))
            .collect();
        let mut changed = true;
        while changed {
            changed = false;
            for (from, to, lends) in &flows {
                if from == to {
                    continue;
                }
                let Some(mut more) = roots.get(from).cloned() else {
                    continue;
                };
                if let (false, Some(at)) = (lends, index.get(from)) {
                    more.remove(at);
                }
                let known = roots.entry(*to).or_default();
                let before = known.len();
                known.extend(more);
                changed |= known.len() != before;
            }
        }
        let mut lost = Bits::new(index.len());
        for local in &escaping {
            for &at in roots.get(local).into_iter().flatten() {
                lost.put(at);
            }
        }
        let roots = roots
            .into_iter()
            .map(|(local, owners)| {
                let mut owners: Vec<usize> = owners.into_iter().collect();
                owners.sort_unstable();
                (local, owners)
            })
            .collect();
        Ok(Self {
            roots,
            moved,
            parted,
            tracked: index.keys().copied().collect(),
            lost,
        })
    }

    fn owners(&self, reads: &[LoweredLocalId]) -> Vec<usize> {
        reads
            .iter()
            .filter_map(|read| self.roots.get(read))
            .flatten()
            .copied()
            .collect()
    }

    fn instr_uses(&self, kind: &LoweredInstrKind) -> Vec<usize> {
        if matches!(
            kind,
            LoweredInstrKind::DropLocal { .. } | LoweredInstrKind::GiveBackBorrow { .. }
        ) {
            return Vec::new();
        }
        let mut reads = Vec::new();
        collect_instr_reads(kind, &mut reads);
        match kind {
            LoweredInstrKind::StoreLocal { local, .. } if !self.tracked.contains(local) => {
                reads.push(*local);
            }
            _ => {}
        }
        self.owners(&reads)
    }

    /// The owners that an instruction uses other than through its place in `base`.
    fn uses_beside(&self, kind: &LoweredInstrKind, base: LoweredLocalId) -> Vec<usize> {
        let mut reads = Vec::new();
        collect_instr_reads(kind, &mut reads);
        if let Some(at) = reads.iter().position(|read| *read == base) {
            reads.swap_remove(at);
        }
        self.owners(&reads)
    }

    fn terminator_uses(&self, terminator: &LoweredTerminator) -> Vec<usize> {
        let mut reads = Vec::new();
        collect_term_reads(terminator, &mut reads);
        self.owners(&reads)
    }
}

/// The types of the values that a local may hold.
fn local_types(
    routine: &LoweredRoutine,
    local: LoweredLocalId,
) -> impl Iterator<Item = LoweredTypeId> {
    let value = routine.locals.get(local).and_then(|local| local.type_id);
    let error = routine.recoverable_error_type(local);
    value.into_iter().chain(error)
}

/// Whether the slot of the local owns memory.
pub(super) fn local_owns(
    ctx: &ModuleContext<'_>,
    routine: &LoweredRoutine,
    local: LoweredLocalId,
) -> BackendResult<bool> {
    for ty in local_types(routine, local) {
        if type_needs_drop(ctx, ty)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a routine cannot leave a copy of an address that it is lent.
pub(super) fn forgets_addresses(
    ctx: &ModuleContext<'_>,
    abi: &RoutineAbi,
    results: [Option<LoweredTypeId>; 2],
) -> BackendResult<bool> {
    let mut types = TypeFacts::default();
    for ty in results.into_iter().flatten() {
        if types.of(ctx, ty)?.holds_address {
            return Ok(false);
        }
    }
    for param in &abi.params {
        let mut ty = ctx.layout.resolve_type_id(param.type_id)?;
        if let Some(LoweredType::Borrowed { inner, .. }) = ctx.workspace.type_table().get(ty) {
            ty = *inner;
        }
        if param.is_mutex || types.of(ctx, ty)?.holds_address {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Copy, Default)]
struct TypeFact {
    /// The value may be released after its last use.
    plain: bool,
    /// A value may hold the address of a local.
    holds_address: bool,
    /// The address of a local can be stored through a value.
    takes_address: bool,
    /// Giving the value away empties its source.
    moves: bool,
}

#[derive(Default)]
struct TypeFacts(HashMap<LoweredTypeId, TypeFact>);

impl TypeFacts {
    fn of(&mut self, ctx: &ModuleContext<'_>, ty: LoweredTypeId) -> BackendResult<TypeFact> {
        if let Some(&fact) = self.0.get(&ty) {
            return Ok(fact);
        }
        let mut fact = TypeFact {
            plain: true,
            moves: ctx.workspace.type_table().moves_on_transfer(ty),
            ..TypeFact::default()
        };
        let mut seen = HashSet::default();
        let mut open = vec![(ty, false)];
        while let Some((ty, written)) = open.pop() {
            let ty = ctx.layout.resolve_type_id(ty)?;
            if !seen.insert((ty, written)) {
                continue;
            }
            let mut part = |ty: LoweredTypeId| open.push((ty, written));
            let mut address = false;
            match ctx.workspace.type_table().get(ty) {
                Some(LoweredType::Builtin(_)) => {}
                Some(LoweredType::Borrowed { inner, mutable }) => {
                    address = true;
                    open.push((*inner, written || *mutable));
                }
                Some(LoweredType::Owned { inner }) => part(*inner),
                Some(LoweredType::Pointer {
                    target,
                    shared,
                    weak,
                    raw,
                    ..
                }) => {
                    fact.plain &= !shared && !weak;
                    address = *raw;
                    open.push((*target, written || *shared));
                }
                Some(
                    LoweredType::Array { element_type, .. }
                    | LoweredType::Vector { element_type }
                    | LoweredType::Sequence { element_type },
                ) => part(*element_type),
                Some(LoweredType::Set { member_types }) => {
                    member_types.iter().copied().for_each(part);
                }
                Some(LoweredType::Map {
                    key_type,
                    value_type,
                }) => {
                    part(*key_type);
                    part(*value_type);
                }
                Some(LoweredType::Optional { inner }) => part(*inner),
                Some(LoweredType::Error { inner }) => inner.iter().copied().for_each(part),
                Some(LoweredType::Record {
                    fields, finalized, ..
                }) => {
                    fact.plain &= !finalized;
                    fields.values().copied().for_each(part);
                }
                Some(LoweredType::Entry {
                    variants,
                    finalized,
                    ..
                }) => {
                    fact.plain &= !finalized;
                    variants.values().flatten().copied().for_each(part);
                }
                // A sender ends after its last use.
                Some(LoweredType::ChannelSender { element_type }) => {
                    open.push((*element_type, true));
                }
                _ => {
                    fact.plain = false;
                    address = true;
                }
            }
            fact.holds_address |= address;
            fact.takes_address |= address && written;
        }
        self.0.insert(ty, fact);
        Ok(fact)
    }
}
