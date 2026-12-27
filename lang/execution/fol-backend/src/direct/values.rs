//! Computes each value once: an operation on the same operands as one before it
//! takes that result, and operations on values that a loop does not change move
//! in front of it. For the processors that no machine optimizer works for.

use super::opt::{
    collect_all_read_sites, collect_instr_reads, compute_recoverable_locals, count_defs_and_reads,
    rewrite_instr_reads, rewrite_term_reads, CfgInfo, TypeInfo,
};
use fol_lower::{
    LoweredBinaryOp, LoweredBlockId, LoweredInstrId, LoweredInstrKind, LoweredLocalId,
    LoweredRoutine, LoweredTerminator, LoweredTypeId, LoweredUnaryOp,
};
use std::collections::{BTreeSet, HashMap, HashSet};

/// An operation on operands that stand for all equal ones.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Value {
    Constant(String),
    Unary(u8, LoweredLocalId),
    Binary(u8, LoweredLocalId, LoweredLocalId),
}

/// The locals of a routine that hold one number from their only store on.
struct Fixed<'a> {
    routine: &'a LoweredRoutine,
    types: &'a TypeInfo,
    is_fixed: Vec<bool>,
}

impl<'a> Fixed<'a> {
    fn of(routine: &'a LoweredRoutine, types: &'a TypeInfo) -> Self {
        const PARAMETER: u32 = 2;
        let (defs, _) = count_defs_and_reads(routine);
        let params: HashSet<LoweredLocalId> = routine.params.iter().copied().collect();
        let mut is_fixed: Vec<bool> = (0..routine.locals.len())
            .map(|at| {
                let expected = match params.contains(&LoweredLocalId(at)) {
                    true => PARAMETER,
                    false => 1,
                };
                defs[at] == expected
            })
            .collect();
        for local in compute_recoverable_locals(routine) {
            is_fixed[local.0] = false;
        }
        for local in &routine.mutex_params {
            is_fixed[local.0] = false;
        }
        for instr in routine.instructions.iter() {
            if let LoweredInstrKind::ConstructBorrow { owner, .. } = &instr.kind {
                is_fixed[owner.0] = false;
            }
        }
        Self {
            routine,
            types,
            is_fixed,
        }
    }

    fn type_of(&self, local: LoweredLocalId) -> Option<LoweredTypeId> {
        self.types.resolve(self.routine.locals.get(local)?.type_id?)
    }

    fn has(&self, local: LoweredLocalId) -> bool {
        let ty = self.type_of(local);
        self.is_fixed[local.0] && ty.is_some_and(|ty| self.types.is_number(ty))
    }
}

fn is_commutative(op: LoweredBinaryOp) -> bool {
    use LoweredBinaryOp::{Add, And, Eq, Mul, Ne, Or, Xor};
    matches!(op, Add | Mul | Eq | Ne | And | Or | Xor)
}

/// Shares results and moves work out of loops. Returns whether it did.
pub fn compute_once(routine: &mut LoweredRoutine, types: &TypeInfo) -> bool {
    let shared = share(routine, types);
    leave_loops(routine, types) | shared
}

fn share(routine: &mut LoweredRoutine, types: &TypeInfo) -> bool {
    let cfg = CfgInfo::build(routine);
    let fixed = Fixed::of(routine, types);
    let reads = collect_all_read_sites(routine);
    let mut stands_for: HashMap<LoweredLocalId, LoweredLocalId> = HashMap::new();
    let mut known: HashMap<(Value, LoweredTypeId), Vec<(LoweredBlockId, LoweredLocalId)>> =
        HashMap::new();
    let mut replaced: HashMap<LoweredLocalId, LoweredLocalId> = HashMap::new();
    for &at in &cfg.order {
        let block = LoweredBlockId(at);
        let Some(instructions) = routine.blocks.get(block).map(|one| &one.instructions) else {
            continue;
        };
        for (position, &id) in instructions.iter().enumerate() {
            let Some(instr) = routine.instructions.get(id) else {
                continue;
            };
            let same = |local: &LoweredLocalId| {
                let same = stands_for.get(local).copied().unwrap_or(*local);
                fixed.has(*local).then_some(same)
            };
            if let LoweredInstrKind::StoreLocal { local, value } = &instr.kind {
                if fixed.has(*local) && fixed.type_of(*local) == fixed.type_of(*value) {
                    if let Some(source) = same(value) {
                        stands_for.insert(*local, source);
                    }
                }
                continue;
            }
            let Some(result) = instr.result.filter(|&result| fixed.has(result)) else {
                continue;
            };
            let value = match &instr.kind {
                LoweredInstrKind::LoadLocal { local }
                    if fixed.type_of(*local) == fixed.type_of(result) =>
                {
                    if let Some(source) = same(local) {
                        stands_for.insert(result, source);
                    }
                    continue;
                }
                LoweredInstrKind::Const(constant) => Some(Value::Constant(format!("{constant:?}"))),
                LoweredInstrKind::UnaryOp { op, operand } => {
                    same(operand).map(|operand| Value::Unary(*op as u8, operand))
                }
                LoweredInstrKind::BinaryOp { op, left, right } => {
                    same(left).zip(same(right)).map(|(left, right)| {
                        let swap = is_commutative(*op) && right < left;
                        let (left, right) = if swap { (right, left) } else { (left, right) };
                        Value::Binary(*op as u8, left, right)
                    })
                }
                _ => None,
            };
            let Some(value) = value else { continue };
            let is_constant = matches!(value, Value::Constant(_));
            let ty = fixed.type_of(result).expect("a fixed local has a type");
            let places = known.entry((value, ty)).or_default();
            let mut before = places.iter();
            let earlier = before.find(|(place, _)| *place == block || cfg.dominates(*place, block));
            match earlier {
                Some(&(_, earlier)) => {
                    stands_for.insert(result, earlier);
                    // A number is as cheap as a register.
                    let sites = &reads[result.0];
                    if !is_constant && cfg.def_strictly_dominates_all(block, position, sites) {
                        replaced.insert(result, earlier);
                    }
                }
                None => places.push((block, result)),
            }
        }
    }
    if replaced.is_empty() {
        return false;
    }
    for instr in routine.instructions.iter_mut() {
        rewrite_instr_reads(&mut instr.kind, &replaced);
    }
    for block in routine.blocks.iter_mut() {
        if let Some(terminator) = &mut block.terminator {
            rewrite_term_reads(terminator, &replaced);
        }
    }
    true
}

/// A loop with the block that alone leads to it.
struct Loop {
    before: LoweredBlockId,
    header: LoweredBlockId,
    blocks: BTreeSet<LoweredBlockId>,
}

fn loops(routine: &LoweredRoutine, cfg: &CfgInfo) -> Vec<Loop> {
    let mut bodies: HashMap<LoweredBlockId, BTreeSet<LoweredBlockId>> = HashMap::new();
    for &at in &cfg.order {
        for &header in &cfg.succs[at] {
            if !cfg.dominates(header, LoweredBlockId(at)) {
                continue;
            }
            let body = bodies.entry(header).or_default();
            body.insert(header);
            let mut open = vec![LoweredBlockId(at)];
            while let Some(block) = open.pop() {
                if body.insert(block) {
                    open.extend(cfg.preds[block.0].iter().copied());
                }
            }
        }
    }
    let mut found: Vec<Loop> = bodies
        .into_iter()
        .filter_map(|(header, blocks)| {
            let outside = cfg.preds[header.0]
                .iter()
                .filter(|one| !blocks.contains(one));
            let mut outside = outside.copied();
            let (before, None) = (outside.next()?, outside.next()) else {
                return None;
            };
            let end = &routine.blocks.get(before)?.terminator;
            matches!(end, Some(LoweredTerminator::Jump { .. })).then_some(Loop {
                before,
                header,
                blocks,
            })
        })
        .collect();
    // Inner loops first, so that work can leave several.
    found.sort_by_key(|one| (one.blocks.len(), one.header));
    found
}

fn leave_loops(routine: &mut LoweredRoutine, types: &TypeInfo) -> bool {
    let cfg = CfgInfo::build(routine);
    let loops = loops(routine, &cfg);
    let mut moved = false;
    for one in &loops {
        let found = invariant(routine, types, &cfg, one);
        if found.is_empty() {
            continue;
        }
        moved = true;
        let leaves: HashSet<LoweredInstrId> = found.iter().copied().collect();
        for &block in &one.blocks {
            if let Some(block) = routine.blocks.get_mut(block) {
                block.instructions.retain(|id| !leaves.contains(id));
            }
        }
        if let Some(before) = routine.blocks.get_mut(one.before) {
            before.instructions.extend(found);
        }
    }
    moved
}

/// The operations of a loop on values from outside it, in their order.
fn invariant(
    routine: &LoweredRoutine,
    types: &TypeInfo,
    cfg: &CfgInfo,
    one: &Loop,
) -> Vec<LoweredInstrId> {
    let fixed = Fixed::of(routine, types);
    let mut inside: HashSet<LoweredLocalId> = HashSet::new();
    for &block in &one.blocks {
        for id in routine
            .blocks
            .get(block)
            .into_iter()
            .flat_map(|one| &one.instructions)
        {
            let instr = routine.instructions.get(*id).expect("a placed instruction");
            inside.extend(instr.result);
            if let LoweredInstrKind::StoreLocal { local, .. } = instr.kind {
                inside.insert(local);
            }
        }
    }
    let mut copies = HashSet::new();
    let mut found = Vec::new();
    for &at in cfg
        .order
        .iter()
        .filter(|&&at| one.blocks.contains(&LoweredBlockId(at)))
    {
        let block = LoweredBlockId(at);
        // The start of the header runs whenever the loop is reached.
        let mut always_runs = block == one.header;
        let instructions = routine
            .blocks
            .get(block)
            .map(|one| one.instructions.as_slice());
        for &id in instructions.unwrap_or_default() {
            let instr = routine.instructions.get(id).expect("a placed instruction");
            let is_pure = is_work(&fixed, id) == Some(false);
            let is_work = is_work(&fixed, id).is_some();
            let mut operands = Vec::new();
            collect_instr_reads(&instr.kind, &mut operands);
            let mut needed = Vec::new();
            let comes_from_outside = operands.iter().all(|operand| {
                needed.extend(copies.get(operand).copied());
                fixed.has(*operand) && (!inside.contains(operand) || copies.contains(operand))
            });
            let result = instr.result.filter(|&result| fixed.has(result));
            // Numbers and copies move only with the work that needs them.
            let is_copy = match &instr.kind {
                LoweredInstrKind::Const(_) => true,
                LoweredInstrKind::LoadLocal { local } => {
                    fixed.has(*local) && !inside.contains(local)
                }
                _ => false,
            };
            if let Some(result) = result.filter(|_| is_copy) {
                copies.insert(result);
                continue;
            }
            if let Some(result) = result {
                if is_work && comes_from_outside && (is_pure || always_runs) {
                    for copy in needed {
                        found.extend(defining(routine, &one.blocks, copy));
                        copies.remove(&copy);
                        inside.remove(&copy);
                    }
                    found.push(id);
                    inside.remove(&result);
                    continue;
                }
            }
            always_runs &= is_pure || matches!(instr.kind, LoweredInstrKind::LoadLocal { .. });
        }
    }
    found
}

fn defining(
    routine: &LoweredRoutine,
    blocks: &BTreeSet<LoweredBlockId>,
    local: LoweredLocalId,
) -> Option<LoweredInstrId> {
    let placed = blocks.iter().filter_map(|&block| routine.blocks.get(block));
    let mut placed = placed.flat_map(|block| &block.instructions);
    placed
        .find(|&&id| routine.instructions.get(id).and_then(|one| one.result) == Some(local))
        .copied()
}

/// Whether an operation is worth moving, and then whether it can fault.
/// Comparisons stay beside the branches that they are for.
fn is_work(fixed: &Fixed<'_>, id: LoweredInstrId) -> Option<bool> {
    let instr = fixed.routine.instructions.get(id)?;
    let is_safe = fixed.routine.proven_safe_instrs.contains_key(&id);
    match &instr.kind {
        LoweredInstrKind::UnaryOp {
            op: LoweredUnaryOp::Neg,
            operand,
        } => {
            let is_float = fixed.types.is_float(fixed.type_of(*operand)?);
            Some(!is_safe && !is_float)
        }
        LoweredInstrKind::BinaryOp { op, left, .. } => {
            use LoweredBinaryOp::{Add, And, Div, Mod, Mul, Or, Pow, Sub, Xor};
            let is_float = fixed.types.is_float(fixed.type_of(*left)?);
            match op {
                And | Or | Xor => Some(false),
                Add | Sub | Mul | Div | Mod => Some(!is_safe && !is_float),
                Pow => Some(true),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{compute_once, loops, CfgInfo, TypeInfo};
    use crate::testing::lowered_workspace_from_entry_path;
    use fol_lower::{LoweredBinaryOp, LoweredInstrKind, LoweredRoutine};

    /// The multiplications of a routine: those inside its loops and the others.
    fn products(routine: &LoweredRoutine) -> (usize, usize) {
        let loops = loops(routine, &CfgInfo::build(routine));
        let mut found = (0, 0);
        for block in routine.blocks.iter() {
            let is_inside = loops.iter().any(|one| one.blocks.contains(&block.id));
            for id in &block.instructions {
                let kind = routine.instructions.get(*id).map(|one| &one.kind);
                let op = LoweredBinaryOp::Mul;
                if matches!(kind, Some(LoweredInstrKind::BinaryOp { op: found, .. }) if *found == op)
                {
                    let count = if is_inside {
                        &mut found.0
                    } else {
                        &mut found.1
                    };
                    *count += 1;
                }
            }
        }
        found
    }

    fn changes(source: &str) -> [(usize, usize); 2] {
        let fixture = fol_testkit::TempFixture::new("values");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let entry = fixture.path().join("main.fol");
        std::fs::write(&entry, source).unwrap();
        let mut workspace = lowered_workspace_from_entry_path(&entry);
        let types = TypeInfo::from_workspace(&workspace);
        let mut packages = workspace.packages_mut();
        let routines = &mut packages.next().unwrap().routine_decls;
        let named = routines.values_mut().find(|one| one.name == "work");
        let routine = named.unwrap();
        let before = products(routine);
        while compute_once(routine, &types) {}
        [before, products(routine)]
    }

    #[test]
    fn work_that_a_loop_does_not_change_leaves_it() {
        let float = "
fun[] work(a, b: flt[64], n: int): flt[64] = {
    var[mut] sum: flt[64] = 0.0;
    var[mut] i: int = 0;
    loop (i < n) {
        sum = sum + a * b;
        i = i + 1;
    };
    return sum;
};
fun[] main(): int = { return 0; };
";
        assert_eq!(changes(float), [(1, 0), (0, 1)]);
        // A product that may fault stays, since the loop may not run at all.
        let faults = float.replace("flt[64]", "int").replace("0.0", "0");
        assert_eq!(changes(&faults), [(1, 0), (1, 0)]);
        // In the condition it runs in any case.
        let condition = "
fun[] work(a, b: int): int = {
    var[mut] i: int = 0;
    loop (i < a * b) { i = i + 1; };
    return i;
};
fun[] main(): int = { return 0; };
";
        assert_eq!(changes(condition), [(1, 0), (0, 1)]);
        let changed = condition.replace("a * b", "i * b");
        assert_eq!(changes(&changed), [(1, 0), (1, 0)]);
    }
}
