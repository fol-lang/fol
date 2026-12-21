//! Callee-saved x86_64 GPR allocator for hot scalar and borrowed-pointer locals.

use super::layout::{FrameLayout, ParamLoc, ReturnLoc, ValueClass};
use super::opt::{collect_instr_reads, collect_term_reads, CfgInfo, RoutineOptHints};
use super::x86_64::emit::{R12, R13, R14, R15};
use super::x86_64::instr::{type_needs_clone, type_needs_drop};
use super::x86_64::ModuleContext;
use crate::BackendResult;
use fol_intrinsics::intrinsic_by_id;
use fol_lower::{
    LoweredBlockId, LoweredBuiltinType, LoweredInstrId, LoweredInstrKind, LoweredLocalId,
    LoweredOperand, LoweredRoutine, LoweredSwitchCase, LoweredTerminator, LoweredType,
};
use std::collections::{HashMap, HashSet, VecDeque};

pub const ALLOCATABLE_REGS_SRET: [u8; 3] = [R13, R14, R15];
pub const ALLOCATABLE_REGS_NO_SRET: [u8; 4] = [R13, R14, R15, R12];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegBinding {
    pub reg: u8,
    pub is_borrow: bool,
}

#[derive(Debug, Clone, Default)]
pub struct RoutineRegAlloc {
    pub bindings: HashMap<LoweredLocalId, RegBinding>,
    pub hoisted_ptr_regs: HashMap<usize, u8>,
    pub hoisted_instr_ptr: HashMap<LoweredInstrId, u8>,
    pub preheader_hoists: HashMap<LoweredBlockId, Vec<(usize, u8)>>,
    pub used_callee_regs: Vec<u8>,
}

impl RoutineRegAlloc {
    pub fn reg_of(&self, id: LoweredLocalId) -> Option<u8> {
        self.bindings.get(&id).map(|b| b.reg)
    }

    pub fn value_reg_of(&self, id: LoweredLocalId) -> Option<u8> {
        self.bindings
            .get(&id)
            .and_then(|b| (!b.is_borrow).then_some(b.reg))
    }

    pub fn borrow_reg_of(&self, id: LoweredLocalId) -> Option<u8> {
        self.bindings
            .get(&id)
            .and_then(|b| b.is_borrow.then_some(b.reg))
    }

    pub fn hoisted_ptr_of_instr(&self, id: LoweredInstrId) -> Option<u8> {
        self.hoisted_instr_ptr.get(&id).copied()
    }
}

pub fn allocate_routine_registers(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    frame: &FrameLayout,
    has_sret: bool,
    single_def_consts: &HashSet<LoweredLocalId>,
    opt_hints: Option<&RoutineOptHints>,
) -> BackendResult<RoutineRegAlloc> {
    let n_locals = routine.locals.len();
    if n_locals == 0 || routine.blocks.is_empty() {
        return Ok(RoutineRegAlloc::default());
    }

    let has_hoists = opt_hints.is_some_and(|h| !h.hoisted_ptrs.is_empty());

    // 1. Identify structurally eligible locals (scalar GPR or Borrowed ptr, no drop/clone/mutex/recover).
    let mut candidate_is_borrow: HashMap<LoweredLocalId, bool> = HashMap::new();
    for local in routine.locals.iter() {
        let id = local.id;
        if single_def_consts.contains(&id)
            || routine.mutex_params.contains(&id)
            || routine.recoverable_error_type(id).is_some()
        {
            continue;
        }
        let Some(ty_id) = local.type_id else {
            continue;
        };
        let Some(&layout) = frame.local_layouts.get(&id) else {
            continue;
        };
        if type_needs_drop(ctx, ty_id)? || type_needs_clone(ctx, ty_id)? {
            continue;
        }
        match layout.class {
            ValueClass::Int { bits, .. } if bits <= 64 => {
                candidate_is_borrow.insert(id, false);
            }
            ValueClass::Bool | ValueClass::Char => {
                candidate_is_borrow.insert(id, false);
            }
            ValueClass::Ptr if ctx.is_borrowed_type(ty_id)? => {
                candidate_is_borrow.insert(id, true);
            }
            _ => {}
        }
    }

    if candidate_is_borrow.is_empty() && !has_hoists {
        return Ok(RoutineRegAlloc::default());
    }

    // 2. Disqualify any local referenced in a stack-only or address-taken position.
    let mut disqualified: HashSet<LoweredLocalId> = HashSet::new();

    for (&param_id, param_abi) in routine.params.iter().zip(frame.abi.params.iter()) {
        if param_abi.by_ptr || param_abi.is_mutex || matches!(param_abi.loc, ParamLoc::RegXmm(_)) {
            disqualified.insert(param_id);
        }
    }

    let mut reads_buf = Vec::new();
    for blk in routine.blocks.iter() {
        for &iid in &blk.instructions {
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            disqualify_for_instr(
                ctx,
                routine,
                instr,
                &candidate_is_borrow,
                &mut disqualified,
                &mut reads_buf,
            )?;
        }
        if let Some(term) = &blk.terminator {
            disqualify_for_term(
                ctx,
                routine,
                frame,
                term,
                &candidate_is_borrow,
                &mut disqualified,
            )?;
        }
    }

    candidate_is_borrow.retain(|id, _| !disqualified.contains(id));
    if candidate_is_borrow.is_empty() && !has_hoists {
        return Ok(RoutineRegAlloc::default());
    }

    // 3. Compute per-block loop nesting depth via dominators and back-edges.
    let loop_depth = compute_block_loop_depths(routine);

    // 4. Score eligible locals by weighted read/write frequency (1 outside loops, 16^depth inside).
    let mut scores: HashMap<LoweredLocalId, u64> = HashMap::new();
    let mut instr_block: HashMap<LoweredInstrId, LoweredBlockId> = HashMap::new();
    for blk in routine.blocks.iter() {
        let depth = loop_depth.get(blk.id.0).copied().unwrap_or(0).min(3);
        let weight: u64 = 1u64 << (depth * 4);
        for &iid in &blk.instructions {
            instr_block.insert(iid, blk.id);
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            if let Some(res) = instr.result {
                if candidate_is_borrow.contains_key(&res) {
                    *scores.entry(res).or_insert(0) += weight;
                }
            }
            if let LoweredInstrKind::StoreLocal { local, .. } = &instr.kind {
                if candidate_is_borrow.contains_key(local) {
                    *scores.entry(*local).or_insert(0) += weight;
                }
            }
            reads_buf.clear();
            collect_instr_reads(&instr.kind, &mut reads_buf);
            for &r in &reads_buf {
                if candidate_is_borrow.contains_key(&r) {
                    *scores.entry(r).or_insert(0) += weight;
                }
            }
        }
        if let Some(term) = &blk.terminator {
            reads_buf.clear();
            collect_term_reads(term, &mut reads_buf);
            for &r in &reads_buf {
                if candidate_is_borrow.contains_key(&r) {
                    *scores.entry(r).or_insert(0) += weight;
                }
            }
        }
    }

    // 5. Score loop-invariant hoisted container data pointers.
    let mut hoist_candidates: Vec<(usize, u64, LoweredLocalId, u64)> = Vec::new();
    if let Some(hints) = opt_hints {
        for (idx, hint) in hints.hoisted_ptrs.iter().enumerate() {
            let mut in_loop_weight = 0u64;
            for &iid in &hint.proven_instrs {
                if let Some(&bid) = instr_block.get(&iid) {
                    let depth = loop_depth.get(bid.0).copied().unwrap_or(0).min(3);
                    in_loop_weight = in_loop_weight.saturating_add(1u64 << (depth * 4));
                }
            }
            if in_loop_weight > 0 {
                let score = in_loop_weight.saturating_mul(2).saturating_add(1);
                hoist_candidates.push((idx, score, hint.container, in_loop_weight));
            }
        }
    }

    let pool: &[u8] = if has_sret {
        &ALLOCATABLE_REGS_SRET
    } else {
        &ALLOCATABLE_REGS_NO_SRET
    };

    let mut bindings = HashMap::new();
    let mut hoisted_ptr_regs = HashMap::new();
    let mut hoisted_instr_ptr = HashMap::new();
    let mut preheader_hoists: HashMap<LoweredBlockId, Vec<(usize, u8)>> = HashMap::new();
    let mut used_callee_regs = Vec::new();
    let mut used_hoists = vec![false; hoist_candidates.len()];

    for &reg in pool {
        let best_local = scores
            .iter()
            .filter(|&(_, &sc)| sc >= 2)
            .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0 .0.cmp(&a.0 .0)))
            .map(|(&lid, &sc)| (lid, sc));
        let best_hoist = hoist_candidates
            .iter()
            .enumerate()
            .filter(|&(pos, &(_, sc, _, _))| !used_hoists[pos] && sc >= 2)
            .max_by(|a, b| a.1 .1.cmp(&b.1 .1).then_with(|| b.0.cmp(&a.0)))
            .map(|(pos, &(h_idx, sc, cont, red))| (pos, h_idx, sc, cont, red));

        let pick_hoist = match (best_hoist, best_local) {
            (Some((_, _, h_sc, _, _)), Some((_, l_sc))) => h_sc >= l_sc,
            (Some(_), None) => true,
            _ => false,
        };

        if pick_hoist {
            let (pos, h_idx, _, container, reduction) = best_hoist.unwrap();
            used_hoists[pos] = true;
            if let Some(hint) = opt_hints.and_then(|h| h.hoisted_ptrs.get(h_idx)) {
                hoisted_ptr_regs.insert(hint.id, reg);
                for &iid in &hint.proven_instrs {
                    hoisted_instr_ptr.insert(iid, reg);
                }
                preheader_hoists
                    .entry(hint.preheader)
                    .or_default()
                    .push((hint.id, reg));
                used_callee_regs.push(reg);
                if let Some(sc) = scores.get_mut(&container) {
                    *sc = sc.saturating_sub(reduction);
                }
            }
        } else if let Some((local_id, _)) = best_local {
            scores.remove(&local_id);
            let is_borrow = candidate_is_borrow[&local_id];
            bindings.insert(local_id, RegBinding { reg, is_borrow });
            used_callee_regs.push(reg);
        } else {
            break;
        }
    }

    Ok(RoutineRegAlloc {
        bindings,
        hoisted_ptr_regs,
        hoisted_instr_ptr,
        preheader_hoists,
        used_callee_regs,
    })
}

fn compute_block_loop_depths(routine: &LoweredRoutine) -> Vec<u32> {
    let n = routine.blocks.len();
    let mut depth = vec![0u32; n];
    if n < 2 {
        return depth;
    }
    let cfg = CfgInfo::build(routine);
    for h_idx in 0..n {
        let header = LoweredBlockId(h_idx);
        let back_edges: Vec<LoweredBlockId> = cfg.preds[h_idx]
            .iter()
            .copied()
            .filter(|&p| cfg.dominates(header, p))
            .collect();
        if back_edges.is_empty() {
            continue;
        }
        let mut loop_blocks = HashSet::new();
        loop_blocks.insert(header);
        let mut work = VecDeque::new();
        for latch in back_edges {
            if loop_blocks.insert(latch) {
                work.push_back(latch);
            }
        }
        while let Some(cur) = work.pop_front() {
            for &pred in &cfg.preds[cur.0] {
                if loop_blocks.insert(pred) {
                    work.push_back(pred);
                }
            }
        }
        for bid in loop_blocks {
            depth[bid.0] = depth[bid.0].saturating_add(1);
        }
    }
    depth
}

fn disqualify_non_borrow(
    id: LoweredLocalId,
    candidates: &HashMap<LoweredLocalId, bool>,
    disqualified: &mut HashSet<LoweredLocalId>,
) {
    if candidates.get(&id) != Some(&true) {
        disqualified.insert(id);
    }
}

fn is_pure_gpr_hook(name: &str) -> bool {
    matches!(
        name,
        "widen"
            | "min"
            | "max"
            | "abs"
            | "bit_and"
            | "bit_or"
            | "bit_xor"
            | "bit_not"
            | "shl"
            | "shr"
            | "ushr"
            | "ult"
            | "rotl"
            | "rotr"
            | "pop_count"
            | "clz"
            | "ctz"
            | "wrapping_add"
            | "wrapping_sub"
            | "wrapping_mul"
            | "saturating_add"
            | "saturating_sub"
            | "saturating_mul"
            | "chr_to_int"
    )
}

fn disqualify_for_instr(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    instr: &fol_lower::LoweredInstr,
    candidates: &HashMap<LoweredLocalId, bool>,
    disqualified: &mut HashSet<LoweredLocalId>,
    reads_buf: &mut Vec<LoweredLocalId>,
) -> BackendResult<()> {
    match &instr.kind {
        LoweredInstrKind::Const(op) => {
            if let Some(res) = instr.result {
                match op {
                    LoweredOperand::Int(_)
                    | LoweredOperand::UInt(_)
                    | LoweredOperand::Bool(_)
                    | LoweredOperand::Char(_) => {}
                    LoweredOperand::Local(src) => {
                        if !candidates.contains_key(&res) || !candidates.contains_key(src) {
                            disqualified.insert(res);
                            disqualified.insert(*src);
                        }
                    }
                    _ => {
                        disqualified.insert(res);
                    }
                }
            }
        }
        LoweredInstrKind::LoadLocal { local } => {
            if let Some(res) = instr.result {
                let src_is_bor = candidates.get(local) == Some(&true);
                let res_is_bor = candidates.get(&res) == Some(&true);
                let src_ok = candidates.contains_key(local);
                let res_ok = candidates.contains_key(&res);
                if !res_ok {
                    if !src_is_bor {
                        disqualified.insert(*local);
                    }
                } else if !src_ok {
                    if routine.mutex_params.contains(local)
                        || routine.recoverable_error_type(*local).is_some()
                    {
                        disqualified.insert(res);
                    } else if let Some(src_ty) = routine.locals.get(*local).and_then(|l| l.type_id)
                    {
                        if ctx.is_owned_type(src_ty)?
                            || type_needs_drop(ctx, src_ty)?
                            || type_needs_clone(ctx, src_ty)?
                        {
                            disqualified.insert(res);
                        }
                    } else {
                        disqualified.insert(res);
                    }
                } else if !src_is_bor && res_is_bor {
                    disqualified.insert(res);
                    disqualified.insert(*local);
                }
            }
        }
        LoweredInstrKind::StoreLocal { local, value } => {
            let dst_ty = routine.locals.get(*local).and_then(|l| l.type_id);
            let src_ty = routine.locals.get(*value).and_then(|l| l.type_id);
            let dst_is_mut_bor = match dst_ty {
                Some(t) => ctx.is_mut_borrowed_type(t)?,
                None => false,
            };
            let src_is_bor = match src_ty {
                Some(t) => ctx.is_borrowed_type(t)?,
                None => false,
            };
            if routine.mutex_params.contains(local)
                || routine.mutex_params.contains(value)
                || routine.recoverable_error_type(*local).is_some()
                || routine.recoverable_error_type(*value).is_some()
            {
                disqualified.insert(*local);
                disqualified.insert(*value);
            } else if dst_is_mut_bor && !src_is_bor {
                // Writing through a mutable borrow pointer: dst pointer can stay in reg,
                // and scalar non-borrowed value can stay in reg.
                if candidates.get(value) != Some(&false) {
                    disqualified.insert(*value);
                }
            } else if !candidates.contains_key(local) || !candidates.contains_key(value) {
                let can_scalar_pair = dst_ty
                    .zip(src_ty)
                    .map(|(dt, st)| -> BackendResult<bool> {
                        Ok(!type_needs_drop(ctx, dt)?
                            && !type_needs_clone(ctx, dt)?
                            && !type_needs_drop(ctx, st)?
                            && !type_needs_clone(ctx, st)?
                            && ctx.is_borrowed_type(dt)? == ctx.is_borrowed_type(st)?
                            && ctx.layout.layout_of(dt)?.size <= 8
                            && ctx.layout.layout_of(st)?.size <= 8
                            && !ctx.layout.layout_of(dt)?.is_float()
                            && !ctx.layout.layout_of(dt)?.is_aggregate()
                            && !ctx.layout.layout_of(st)?.is_float()
                            && !ctx.layout.layout_of(st)?.is_aggregate())
                    })
                    .transpose()?
                    .unwrap_or(false);
                if !can_scalar_pair {
                    disqualified.insert(*local);
                    disqualified.insert(*value);
                }
            }
        }
        LoweredInstrKind::BinaryOp { left, right, .. } => {
            let left_ty = routine.locals.get(*left).and_then(|l| l.type_id);
            let is_128 = match left_ty {
                Some(t) => ctx.int128_signedness(t)?.is_some(),
                None => true,
            };
            let is_str_or_float_or_agg = match left_ty {
                Some(t) => {
                    let peeled = ctx.peel_owned_and_borrowed(t)?;
                    let layout = ctx.layout.layout_of(peeled)?;
                    matches!(
                        ctx.workspace.type_table().get(peeled),
                        Some(LoweredType::Builtin(LoweredBuiltinType::Str))
                    ) || layout.is_float()
                        || layout.is_aggregate()
                }
                None => true,
            };
            if is_128 {
                disqualified.insert(*left);
                disqualified.insert(*right);
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
            } else if is_str_or_float_or_agg {
                disqualify_non_borrow(*left, candidates, disqualified);
                disqualify_non_borrow(*right, candidates, disqualified);
            }
        }
        LoweredInstrKind::UnaryOp { operand, .. } => {
            let op_ty = routine.locals.get(*operand).and_then(|l| l.type_id);
            let supported = match op_ty {
                Some(t) => {
                    let peeled = ctx.peel_owned_and_borrowed(t)?;
                    let layout = ctx.layout.layout_of(peeled)?;
                    ctx.int128_signedness(t)?.is_none()
                        && (matches!(layout.class, ValueClass::Int { bits, .. } if bits <= 64)
                            || matches!(layout.class, ValueClass::Bool))
                }
                None => false,
            };
            if !supported {
                disqualify_non_borrow(*operand, candidates, disqualified);
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
            }
        }
        LoweredInstrKind::Cast {
            operand,
            target_type,
        } => {
            let src_ok = match routine.locals.get(*operand).and_then(|l| l.type_id) {
                Some(t) => {
                    let peeled = ctx.peel_owned_and_borrowed(t)?;
                    let layout = ctx.layout.layout_of(peeled)?;
                    ctx.int128_signedness(t)?.is_none()
                        && !layout.is_float()
                        && !layout.is_aggregate()
                }
                None => false,
            };
            let dst_layout = ctx.layout.layout_of(*target_type)?;
            let dst_ok = ctx.int128_signedness(*target_type)?.is_none()
                && !dst_layout.is_float()
                && !dst_layout.is_aggregate();
            if !src_ok {
                disqualify_non_borrow(*operand, candidates, disqualified);
            }
            if !dst_ok || !src_ok {
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
            }
        }
        LoweredInstrKind::LengthOf { operand } => {
            disqualify_non_borrow(*operand, candidates, disqualified);
        }
        LoweredInstrKind::IndexAccess { container, index } => {
            let is_linear = match routine.locals.get(*container).and_then(|l| l.type_id) {
                Some(t) => {
                    let peeled = ctx.peel_owned_and_borrowed(t)?;
                    matches!(
                        ctx.workspace.type_table().get(peeled),
                        Some(
                            LoweredType::Array { .. }
                                | LoweredType::Vector { .. }
                                | LoweredType::Sequence { .. }
                        )
                    )
                }
                None => false,
            };
            if !is_linear {
                disqualified.insert(*container);
                disqualified.insert(*index);
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
            } else {
                disqualify_non_borrow(*container, candidates, disqualified);
            }
        }
        LoweredInstrKind::StoreIndex {
            base, path, value, ..
        } => {
            disqualify_non_borrow(*base, candidates, disqualified);
            if !path.is_empty() || candidates.get(value) != Some(&false) {
                disqualified.insert(*value);
            }
        }
        LoweredInstrKind::FieldAccess { base, .. } => {
            disqualify_non_borrow(*base, candidates, disqualified);
        }
        LoweredInstrKind::Call {
            callee,
            args,
            error_type,
        } => {
            if error_type.is_some() {
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
            }
            if let Ok(callee_routine) = ctx.routine(*callee) {
                if let Ok(callee_abi) = ctx.layout.routine_abi(callee_routine) {
                    for (&arg_id, param_abi) in args.iter().zip(callee_abi.params.iter()) {
                        if param_abi.by_ptr
                            || param_abi.is_mutex
                            || type_needs_drop(ctx, param_abi.type_id)?
                            || type_needs_clone(ctx, param_abi.type_id)?
                            || matches!(param_abi.loc, ParamLoc::RegXmm(_))
                        {
                            disqualified.insert(arg_id);
                        }
                    }
                    if callee_abi.return_loc != ReturnLoc::GprRax {
                        if let Some(res) = instr.result {
                            disqualified.insert(res);
                        }
                    }
                } else {
                    for &a in args {
                        disqualified.insert(a);
                    }
                    if let Some(res) = instr.result {
                        disqualified.insert(res);
                    }
                }
            }
        }
        LoweredInstrKind::CallIndirect {
            callee,
            args,
            error_type,
        } => {
            disqualify_non_borrow(*callee, candidates, disqualified);
            if error_type.is_some() {
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
            }
            let callee_ty = routine.locals.get(*callee).and_then(|l| l.type_id);
            let mut ok_abi = false;
            if let Some(cty) = callee_ty {
                let peeled = ctx.peel_owned_and_borrowed(cty)?;
                if let Some(LoweredType::Routine(sig)) =
                    ctx.workspace.type_table().get(peeled).cloned()
                {
                    if let Ok(thunk_abi) = ctx.thunk_abi_for_signature(&sig) {
                        ok_abi = true;
                        for (&arg_id, param_abi) in args.iter().zip(thunk_abi.params[1..].iter()) {
                            if param_abi.by_ptr
                                || param_abi.is_mutex
                                || type_needs_drop(ctx, param_abi.type_id)?
                                || type_needs_clone(ctx, param_abi.type_id)?
                                || matches!(param_abi.loc, ParamLoc::RegXmm(_))
                            {
                                disqualified.insert(arg_id);
                            }
                        }
                        if thunk_abi.return_loc != ReturnLoc::GprRax {
                            if let Some(res) = instr.result {
                                disqualified.insert(res);
                            }
                        }
                    }
                }
            }
            if !ok_abi {
                for &a in args {
                    disqualified.insert(a);
                }
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
            }
        }
        LoweredInstrKind::IntrinsicCall { intrinsic, args } => {
            let name = intrinsic_by_id(*intrinsic).map(|e| e.name).unwrap_or("");
            let arg0_ty = args
                .first()
                .and_then(|&a| routine.locals.get(a))
                .and_then(|l| l.type_id);
            let is_128 = match arg0_ty {
                Some(t) => ctx.int128_signedness(t)?.is_some(),
                None => true,
            };
            if is_128 || !matches!(name, "not" | "eq" | "nq" | "lt" | "le" | "gt" | "ge") {
                for &a in args {
                    disqualified.insert(a);
                }
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
            } else if name != "not" {
                let is_non_gpr_cmp = match arg0_ty {
                    Some(t) => {
                        let peeled = ctx.peel_owned_and_borrowed(t)?;
                        let layout = ctx.layout.layout_of(peeled)?;
                        layout.is_float() || layout.is_aggregate()
                    }
                    None => true,
                };
                if is_non_gpr_cmp {
                    for &a in args {
                        disqualify_non_borrow(a, candidates, disqualified);
                    }
                }
            }
        }
        LoweredInstrKind::RuntimeHook {
            intrinsic,
            args,
            error_type,
        } => {
            let name = intrinsic_by_id(*intrinsic).map(|e| e.name).unwrap_or("");
            let res_128 = instr
                .result
                .and_then(|r| routine.locals.get(r))
                .and_then(|l| l.type_id)
                .map(|t| ctx.int128_signedness(t))
                .transpose()?
                .flatten()
                .is_some();
            let mut arg_128 = false;
            for &a in args {
                if let Some(t) = routine.locals.get(a).and_then(|l| l.type_id) {
                    if ctx.int128_signedness(t)?.is_some() {
                        arg_128 = true;
                        break;
                    }
                }
            }
            if error_type.is_some() || !is_pure_gpr_hook(name) || res_128 || arg_128 {
                for &a in args {
                    disqualified.insert(a);
                }
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
            }
        }
        _ => {
            if let Some(res) = instr.result {
                disqualified.insert(res);
            }
            reads_buf.clear();
            collect_instr_reads(&instr.kind, reads_buf);
            for &r in reads_buf.iter() {
                disqualified.insert(r);
            }
        }
    }
    Ok(())
}

fn disqualify_for_term(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    frame: &FrameLayout,
    term: &LoweredTerminator,
    candidates: &HashMap<LoweredLocalId, bool>,
    disqualified: &mut HashSet<LoweredLocalId>,
) -> BackendResult<()> {
    match term {
        LoweredTerminator::Jump { .. } | LoweredTerminator::Unreachable => {}
        LoweredTerminator::Branch { .. } => {}
        LoweredTerminator::Switch {
            scrutinee, cases, ..
        } => {
            let is_entry = cases
                .first()
                .is_some_and(|(c, _)| matches!(c, LoweredSwitchCase::EntryVariant { .. }));
            if is_entry {
                disqualify_non_borrow(*scrutinee, candidates, disqualified);
                for (case, _) in cases {
                    if let LoweredSwitchCase::EntryVariant {
                        payload_binding: Some(b),
                        ..
                    } = case
                    {
                        disqualified.insert(*b);
                    }
                }
            } else if let Some(ty) = routine.locals.get(*scrutinee).and_then(|l| l.type_id) {
                if ctx.int128_signedness(ty)?.is_some() {
                    disqualified.insert(*scrutinee);
                }
            }
        }
        LoweredTerminator::Return { value } => {
            if let Some(val_id) = value {
                if frame.abi.has_sret || frame.abi.return_loc != ReturnLoc::GprRax {
                    disqualified.insert(*val_id);
                }
            }
        }
        LoweredTerminator::Report { value } | LoweredTerminator::Panic { value } => {
            if let Some(val_id) = value {
                disqualified.insert(*val_id);
            }
        }
    }
    Ok(())
}
