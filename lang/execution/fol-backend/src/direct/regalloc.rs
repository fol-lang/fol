//! Graph-coloring x86_64 GPR and XMM register allocator for hot locals and hoisted loop pointers.

use super::layout::{FrameLayout, ParamLoc, ReturnLoc, ValueClass};
use super::opt::{collect_instr_reads, collect_term_reads, CfgInfo, RoutineOptHints};
use super::x86_64::emit::{R12, R13, R14, R15, RBX};
use super::x86_64::instr::{type_needs_clone, type_needs_drop};
use super::x86_64::ModuleContext;
use crate::BackendResult;
use fol_intrinsics::intrinsic_by_id;
use fol_lower::{
    LoweredBinaryOp, LoweredBlockId, LoweredBuiltinType, LoweredInstr, LoweredInstrId,
    LoweredInstrKind, LoweredLocalId, LoweredOperand, LoweredRoutine, LoweredSwitchCase,
    LoweredTerminator, LoweredType, LoweredUnaryOp,
};
use fol_types::tables::{HashMap, HashSet};
use std::collections::{BinaryHeap, VecDeque};

pub const ALLOCATABLE_REGS_SRET: [u8; 3] = [R13, R14, R15];
pub const ALLOCATABLE_REGS_NO_SRET: [u8; 4] = [R13, R14, R15, R12];
pub const ALLOCATABLE_REGS_SRET_RBX: [u8; 4] = [R13, R14, R15, RBX];
pub const ALLOCATABLE_REGS_NO_SRET_RBX: [u8; 5] = [R13, R14, R15, R12, RBX];
pub const ALLOCATABLE_XMM_REGS: [u8; 10] = [8, 9, 10, 11, 12, 13, 14, 15, 6, 7];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegBinding {
    pub reg: u8,
    pub is_borrow: bool,
}

#[derive(Debug, Clone, Default)]
pub struct RoutineRegAlloc {
    pub bindings: HashMap<LoweredLocalId, RegBinding>,
    pub xmm_bindings: HashMap<LoweredLocalId, (u8, u16)>,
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

    pub fn xmm_of(&self, id: LoweredLocalId) -> Option<(u8, u16)> {
        self.xmm_bindings.get(&id).copied()
    }

    pub fn is_promoted(&self, id: LoweredLocalId) -> bool {
        self.bindings.contains_key(&id) || self.xmm_bindings.contains_key(&id)
    }

    pub fn hoisted_ptr_of_instr(&self, id: LoweredInstrId) -> Option<u8> {
        self.hoisted_instr_ptr.get(&id).copied()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    pub(super) fn new(n_bits: usize) -> Self {
        Self {
            words: vec![0; n_bits.div_ceil(64)],
        }
    }

    pub(super) fn contains(&self, idx: usize) -> bool {
        let word = self.words.get(idx >> 6);
        word.is_some_and(|word| word >> (idx & 63) & 1 == 1)
    }

    #[inline]
    pub(super) fn insert(&mut self, idx: usize) {
        self.words[idx >> 6] |= 1u64 << (idx & 63);
    }

    #[inline]
    fn remove(&mut self, idx: usize) {
        self.words[idx >> 6] &= !(1u64 << (idx & 63));
    }

    pub(super) fn intersect_with(&mut self, other: &Self) {
        for (dst, &src) in self.words.iter_mut().zip(&other.words) {
            *dst &= src;
        }
    }

    pub(super) fn union_from(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for (dst, &src) in self.words.iter_mut().zip(other.words.iter()) {
            let next = *dst | src;
            if next != *dst {
                *dst = next;
                changed = true;
            }
        }
        changed
    }

    fn copy_from(&mut self, other: &Self) {
        self.words.copy_from_slice(&other.words);
    }

    fn clear(&mut self) {
        self.words.fill(0);
    }

    fn for_each_set(&self, mut f: impl FnMut(usize)) {
        for (w_idx, &word) in self.words.iter().enumerate() {
            let mut rem = word;
            let base = w_idx << 6;
            while rem != 0 {
                let tz = rem.trailing_zeros() as usize;
                f(base + tz);
                rem &= rem - 1;
            }
        }
    }
}

pub fn allocate_routine_registers(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    frame: &FrameLayout,
    has_sret: bool,
    excluded_const_locals: &HashSet<LoweredLocalId>,
    opt_hints: Option<&RoutineOptHints>,
) -> BackendResult<RoutineRegAlloc> {
    allocate_routine_registers_with_drops(
        ctx,
        routine,
        frame,
        has_sret,
        excluded_const_locals,
        opt_hints,
        None,
    )
}

pub type SenderDropMaps<'a> = (
    &'a HashMap<LoweredInstrId, Vec<LoweredLocalId>>,
    &'a HashMap<LoweredBlockId, Vec<LoweredLocalId>>,
);

pub fn allocate_routine_registers_with_drops(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    frame: &FrameLayout,
    has_sret: bool,
    excluded_const_locals: &HashSet<LoweredLocalId>,
    opt_hints: Option<&RoutineOptHints>,
    sender_drops: Option<SenderDropMaps<'_>>,
) -> BackendResult<RoutineRegAlloc> {
    let n_locals = routine.locals.len();
    if n_locals == 0 || routine.blocks.is_empty() {
        return Ok(RoutineRegAlloc::default());
    }

    let has_hoists = opt_hints.is_some_and(|h| !h.hoisted_ptrs.is_empty());

    // 1. Identify structurally eligible GPR and XMM candidate locals.
    let mut gpr_candidates: HashMap<LoweredLocalId, bool> = HashMap::default();
    let mut xmm_candidates: HashMap<LoweredLocalId, u16> = HashMap::default();
    let mut routine_has_sender_local = false;

    for local in routine.locals.iter() {
        let id = local.id;
        if let Some(ty_id) = local.type_id {
            if sender_drops.is_none() && type_contains_channel_sender(ctx, ty_id) {
                routine_has_sender_local = true;
            }
        }
        if excluded_const_locals.contains(&id)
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
                gpr_candidates.insert(id, false);
            }
            ValueClass::Bool | ValueClass::Char => {
                gpr_candidates.insert(id, false);
            }
            ValueClass::Ptr if ctx.is_borrowed_type(ty_id)? => {
                gpr_candidates.insert(id, true);
            }
            ValueClass::Float { bits: 32 | 64 }
                if !ctx.is_owned_type(ty_id)? && !ctx.is_borrowed_type(ty_id)? =>
            {
                let bits = match layout.class {
                    ValueClass::Float { bits } => bits,
                    _ => unreachable!(),
                };
                xmm_candidates.insert(id, bits);
            }
            _ => {}
        }
    }

    if gpr_candidates.is_empty() && xmm_candidates.is_empty() && !has_hoists {
        return Ok(RoutineRegAlloc::default());
    }

    // 2. Disqualify locals used in stack-only or address-taken positions.
    let mut gpr_disqualified: HashSet<LoweredLocalId> = HashSet::default();
    let mut xmm_disqualified: HashSet<LoweredLocalId> = HashSet::default();

    for (&param_id, param_abi) in routine.params.iter().zip(frame.abi.params.iter()) {
        if param_abi.by_ptr || param_abi.is_mutex || matches!(param_abi.loc, ParamLoc::RegXmm(_)) {
            gpr_disqualified.insert(param_id);
        }
        if param_abi.by_ptr
            || param_abi.is_mutex
            || !matches!(param_abi.loc, ParamLoc::RegXmm(_) | ParamLoc::StackArg(_))
        {
            xmm_disqualified.insert(param_id);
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
                &gpr_candidates,
                &xmm_candidates,
                &mut gpr_disqualified,
                &mut xmm_disqualified,
                &mut reads_buf,
            )?;
        }
        if let Some(term) = &blk.terminator {
            disqualify_for_term(
                ctx,
                routine,
                frame,
                term,
                &gpr_candidates,
                &mut gpr_disqualified,
                &mut xmm_disqualified,
            )?;
        }
    }

    gpr_candidates.retain(|id, _| !gpr_disqualified.contains(id));
    xmm_candidates.retain(|id, _| !xmm_disqualified.contains(id));
    if gpr_candidates.is_empty() && xmm_candidates.is_empty() && !has_hoists {
        return Ok(RoutineRegAlloc::default());
    }

    // 3. Compute per-block loop nesting depth via dominators and back-edges.
    let cfg = CfgInfo::build(routine);
    let loop_depth = compute_block_loop_depths(routine, &cfg);

    // 4. Assign compact node indices for GPR locals, hoisted loop pointers, and XMM locals.
    let mut gpr_nodes: Vec<LoweredLocalId> = gpr_candidates.keys().copied().collect();
    gpr_nodes.sort_unstable_by_key(|l| l.0);
    let n_gpr = gpr_nodes.len();

    let mut instr_block: HashMap<LoweredInstrId, LoweredBlockId> = HashMap::default();
    for blk in routine.blocks.iter() {
        for &iid in &blk.instructions {
            instr_block.insert(iid, blk.id);
        }
    }

    let mut hoist_meta: Vec<(usize, u64, LoweredLocalId, u64)> = Vec::new();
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
                hoist_meta.push((idx, score, hint.container, in_loop_weight));
            }
        }
    }
    let n_hoist = hoist_meta.len();

    let mut xmm_nodes: Vec<LoweredLocalId> = xmm_candidates.keys().copied().collect();
    xmm_nodes.sort_unstable_by_key(|l| l.0);
    let n_xmm = xmm_nodes.len();

    let n_gpr_total = n_gpr + n_hoist;
    let n_total = n_gpr_total + n_xmm;

    let mut local_to_node: HashMap<LoweredLocalId, usize> =
        HashMap::with_capacity_and_hasher(n_gpr + n_xmm, Default::default());
    for (idx, &lid) in gpr_nodes.iter().enumerate() {
        local_to_node.insert(lid, idx);
    }
    for (idx, &lid) in xmm_nodes.iter().enumerate() {
        local_to_node.insert(lid, n_gpr_total + idx);
    }

    let mut preheader_hoist_nodes: HashMap<LoweredBlockId, Vec<(usize, LoweredLocalId)>> =
        HashMap::default();
    let mut instr_hoist_reads: HashMap<LoweredInstrId, Vec<usize>> = HashMap::default();
    if let Some(hints) = opt_hints {
        for (h_pos, &(hint_idx, _, container, _)) in hoist_meta.iter().enumerate() {
            let node = n_gpr + h_pos;
            let hint = &hints.hoisted_ptrs[hint_idx];
            preheader_hoist_nodes
                .entry(hint.preheader)
                .or_default()
                .push((node, container));
            for &iid in &hint.proven_instrs {
                instr_hoist_reads.entry(iid).or_default().push(node);
            }
        }
    }

    // 5. Precompute per-instruction full-store flags, XMM clobber flags, scores, and affinity.
    let mut node_scores = vec![0u64; n_total];
    for (h_pos, &(_, sc, _, _)) in hoist_meta.iter().enumerate() {
        node_scores[n_gpr + h_pos] = sc;
    }

    let mut affinity: Vec<HashMap<usize, u64>> = vec![HashMap::default(); n_total];
    let mut instr_is_full_store: HashMap<LoweredInstrId, bool> = HashMap::default();
    let mut instr_clobbers_xmm_map: HashMap<LoweredInstrId, bool> = HashMap::default();
    let mut block_term_clobbers_xmm = vec![false; routine.blocks.len()];

    for blk in routine.blocks.iter() {
        let depth = loop_depth.get(blk.id.0).copied().unwrap_or(0).min(3);
        let weight: u64 = 1u64 << (depth * 4);
        if n_xmm > 0 {
            if let Some(term) = &blk.terminator {
                block_term_clobbers_xmm[blk.id.0] =
                    routine_has_sender_local || term_clobbers_xmm(ctx, routine, term)?;
            }
        }
        for &iid in &blk.instructions {
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            let full_store = match &instr.kind {
                LoweredInstrKind::StoreLocal { local, value } => {
                    let f = is_full_store_local(ctx, routine, *local, *value)?;
                    instr_is_full_store.insert(iid, f);
                    f
                }
                _ => false,
            };
            if n_xmm > 0 {
                let clobbers = routine_has_sender_local || instr_clobbers_xmm(ctx, routine, instr)?;
                instr_clobbers_xmm_map.insert(iid, clobbers);
            }
            if let Some(res) = instr.result {
                if let Some(&u) = local_to_node.get(&res) {
                    node_scores[u] = node_scores[u].saturating_add(weight);
                }
            }
            if let LoweredInstrKind::StoreLocal { local, .. } = &instr.kind {
                if let Some(&u) = local_to_node.get(local) {
                    node_scores[u] = node_scores[u].saturating_add(weight);
                }
            }
            reads_buf.clear();
            collect_instr_reads(&instr.kind, &mut reads_buf);
            for &r in &reads_buf {
                if let Some(&u) = local_to_node.get(&r) {
                    node_scores[u] = node_scores[u].saturating_add(weight);
                }
            }
            record_affinity(
                instr,
                full_store,
                weight,
                &local_to_node,
                n_gpr_total,
                &mut affinity,
            );
        }
        if let Some(term) = &blk.terminator {
            reads_buf.clear();
            collect_term_reads(term, &mut reads_buf);
            for &r in &reads_buf {
                if let Some(&u) = local_to_node.get(&r) {
                    node_scores[u] = node_scores[u].saturating_add(weight);
                }
            }
        }
    }

    // 6. Exact backward dataflow liveness over all candidate nodes.
    let n_blocks = routine.blocks.len();
    let mut live_in: Vec<BitSet> = (0..n_blocks).map(|_| BitSet::new(n_total)).collect();
    let mut live_out: Vec<BitSet> = (0..n_blocks).map(|_| BitSet::new(n_total)).collect();
    let mut scratch_live = BitSet::new(n_total);

    let mut changed = true;
    while changed {
        changed = false;
        for b_idx in (0..n_blocks).rev() {
            scratch_live.clear();
            for &succ in &cfg.succs[b_idx] {
                scratch_live.union_from(&live_in[succ.0]);
            }
            live_out[b_idx].copy_from(&scratch_live);

            let Some(blk) = routine.blocks.get(LoweredBlockId(b_idx)) else {
                continue;
            };
            walk_block_backward(
                routine,
                blk,
                &local_to_node,
                &preheader_hoist_nodes,
                &instr_hoist_reads,
                &instr_is_full_store,
                &instr_clobbers_xmm_map,
                false,
                sender_drops,
                n_gpr_total,
                &mut scratch_live,
                &mut reads_buf,
                None,
                None,
            );
            if scratch_live != live_in[b_idx] {
                live_in[b_idx].copy_from(&scratch_live);
                changed = true;
            }
        }
    }

    // 7. Build pairwise interference bitsets and call-crossing flags for XMM locals.
    let mut interferes: Vec<BitSet> = (0..n_total).map(|_| BitSet::new(n_total)).collect();
    let mut xmm_crosses_call = vec![false; n_xmm];

    for (b_idx, block_live_out) in live_out.iter().enumerate() {
        let Some(blk) = routine.blocks.get(LoweredBlockId(b_idx)) else {
            continue;
        };
        scratch_live.copy_from(block_live_out);
        walk_block_backward(
            routine,
            blk,
            &local_to_node,
            &preheader_hoist_nodes,
            &instr_hoist_reads,
            &instr_is_full_store,
            &instr_clobbers_xmm_map,
            block_term_clobbers_xmm[b_idx],
            sender_drops,
            n_gpr_total,
            &mut scratch_live,
            &mut reads_buf,
            Some(&mut interferes),
            Some(&mut xmm_crosses_call),
        );
    }

    // All params and all locals live at function entry interfere pairwise.
    let mut entry_nodes = Vec::new();
    if routine.entry_block.0 < n_blocks {
        live_in[routine.entry_block.0].for_each_set(|u| entry_nodes.push(u));
    }
    for &p in &routine.params {
        if let Some(&u) = local_to_node.get(&p) {
            if !entry_nodes.contains(&u) {
                entry_nodes.push(u);
            }
        }
    }
    for (i, &u) in entry_nodes.iter().enumerate() {
        for &v in &entry_nodes[i + 1..] {
            interferes[u].insert(v);
            interferes[v].insert(u);
        }
    }

    // 8. Select callee-saved GPR pool (including RBX when body does not clobber RBX).
    let uses_rbx_scratch = routine_uses_rbx_scratch(ctx, routine)?;
    let gpr_pool: &[u8] = match (has_sret, uses_rbx_scratch) {
        (true, true) => &ALLOCATABLE_REGS_SRET,
        (false, true) => &ALLOCATABLE_REGS_NO_SRET,
        (true, false) => &ALLOCATABLE_REGS_SRET_RBX,
        (false, false) => &ALLOCATABLE_REGS_NO_SRET_RBX,
    };

    // 9. Color GPR locals and hoisted loop pointers with reuse and copy affinity.
    let mut bindings = HashMap::default();
    let mut hoisted_ptr_regs = HashMap::default();
    let mut hoisted_instr_ptr = HashMap::default();
    let mut preheader_hoists: HashMap<LoweredBlockId, Vec<(usize, u8)>> = HashMap::default();
    let mut used_callee_regs: Vec<u8> = Vec::new();

    let mut gpr_assigned: Vec<Option<u8>> = vec![None; n_gpr_total];
    // The best score first, then hoisted pointers, then the lowest number.
    let turn = |score: u64, u: usize| (score, u >= n_gpr, std::cmp::Reverse(u));
    let mut turns: BinaryHeap<_> = (0..n_gpr_total).map(|u| turn(node_scores[u], u)).collect();
    while let Some((score, _, std::cmp::Reverse(u))) = turns.pop() {
        if score != node_scores[u] {
            turns.push(turn(node_scores[u], u));
            continue;
        }
        if score < 2 {
            break;
        }
        let mut forbidden = 0u32;
        interferes[u].for_each_set(|v| {
            if v < n_gpr_total {
                if let Some(reg) = gpr_assigned[v] {
                    forbidden |= 1u32 << reg;
                }
            }
        });

        let chosen = pick_best_reg(
            gpr_pool,
            forbidden,
            &affinity[u],
            &gpr_assigned,
            0,
            Some(&used_callee_regs),
        );
        let Some(reg) = chosen else {
            continue;
        };

        gpr_assigned[u] = Some(reg);
        if !used_callee_regs.contains(&reg) {
            used_callee_regs.push(reg);
        }

        if u < n_gpr {
            let lid = gpr_nodes[u];
            let is_borrow = gpr_candidates[&lid];
            bindings.insert(lid, RegBinding { reg, is_borrow });
        } else {
            let h_pos = u - n_gpr;
            let (hint_idx, _, container, reduction) = hoist_meta[h_pos];
            if let Some(hint) = opt_hints.and_then(|h| h.hoisted_ptrs.get(hint_idx)) {
                hoisted_ptr_regs.insert(hint.id, reg);
                for &iid in &hint.proven_instrs {
                    hoisted_instr_ptr.insert(iid, reg);
                }
                preheader_hoists
                    .entry(hint.preheader)
                    .or_default()
                    .push((hint.id, reg));
                if let Some(&c_node) = local_to_node.get(&container) {
                    node_scores[c_node] = node_scores[c_node].saturating_sub(reduction);
                }
            }
        }
    }

    for hoists in preheader_hoists.values_mut() {
        hoists.sort_unstable_by_key(|&(hint_id, _)| hint_id);
    }

    // 10. Color non-call-crossing XMM locals from XMM6..=XMM15 with reuse and copy affinity.
    let mut xmm_bindings = HashMap::default();
    let mut xmm_assigned: Vec<Option<u8>> = vec![None; n_xmm];
    let mut xmm_order: Vec<usize> = (0..n_xmm)
        .filter(|&i| !xmm_crosses_call[i] && node_scores[n_gpr_total + i] >= 2)
        .collect();
    xmm_order.sort_by(|&a, &b| {
        node_scores[n_gpr_total + b]
            .cmp(&node_scores[n_gpr_total + a])
            .then_with(|| a.cmp(&b))
    });

    for x_idx in xmm_order {
        let u = n_gpr_total + x_idx;
        let mut forbidden = 0u32;
        interferes[u].for_each_set(|v| {
            if v >= n_gpr_total {
                if let Some(reg) = xmm_assigned[v - n_gpr_total] {
                    forbidden |= 1u32 << reg;
                }
            }
        });

        let chosen = pick_best_reg(
            &ALLOCATABLE_XMM_REGS,
            forbidden,
            &affinity[u],
            &xmm_assigned,
            n_gpr_total,
            None,
        );
        if let Some(reg) = chosen {
            xmm_assigned[x_idx] = Some(reg);
            let lid = xmm_nodes[x_idx];
            let bits = xmm_candidates[&lid];
            xmm_bindings.insert(lid, (reg, bits));
        }
    }

    Ok(RoutineRegAlloc {
        bindings,
        xmm_bindings,
        hoisted_ptr_regs,
        hoisted_instr_ptr,
        preheader_hoists,
        used_callee_regs,
    })
}

fn pick_best_reg(
    pool: &[u8],
    forbidden_mask: u32,
    node_affinity: &HashMap<usize, u64>,
    assigned: &[Option<u8>],
    node_offset: usize,
    prefer_used: Option<&[u8]>,
) -> Option<u8> {
    let mut best_aff_reg: Option<(u8, u64)> = None;
    for &reg in pool {
        if (forbidden_mask & (1u32 << reg)) != 0 {
            continue;
        }
        let mut aff_w = 0u64;
        for (&nbr, &w) in node_affinity {
            if nbr >= node_offset {
                let rel = nbr - node_offset;
                if rel < assigned.len() && assigned[rel] == Some(reg) {
                    aff_w = aff_w.saturating_add(w);
                }
            }
        }
        if aff_w > 0 && best_aff_reg.is_none_or(|(_, bw)| aff_w > bw) {
            best_aff_reg = Some((reg, aff_w));
        }
    }
    if let Some((reg, _)) = best_aff_reg {
        return Some(reg);
    }
    if let Some(used) = prefer_used {
        for &reg in used {
            if pool.contains(&reg) && (forbidden_mask & (1u32 << reg)) == 0 {
                return Some(reg);
            }
        }
    }
    pool.iter()
        .copied()
        .find(|&reg| (forbidden_mask & (1u32 << reg)) == 0)
}

#[allow(clippy::too_many_arguments)]
fn walk_block_backward(
    routine: &LoweredRoutine,
    blk: &fol_lower::LoweredBlock,
    local_to_node: &HashMap<LoweredLocalId, usize>,
    preheader_hoist_nodes: &HashMap<LoweredBlockId, Vec<(usize, LoweredLocalId)>>,
    instr_hoist_reads: &HashMap<LoweredInstrId, Vec<usize>>,
    instr_is_full_store: &HashMap<LoweredInstrId, bool>,
    instr_clobbers_xmm_map: &HashMap<LoweredInstrId, bool>,
    term_clobbers_xmm: bool,
    sender_drops: Option<SenderDropMaps<'_>>,
    n_gpr_total: usize,
    live: &mut BitSet,
    reads_buf: &mut Vec<LoweredLocalId>,
    mut interferes: Option<&mut [BitSet]>,
    mut xmm_crosses_call: Option<&mut [bool]>,
) {
    if term_clobbers_xmm {
        if let Some(ref mut crosses) = xmm_crosses_call {
            live.for_each_set(|v| {
                if v >= n_gpr_total {
                    crosses[v - n_gpr_total] = true;
                }
            });
        }
    }

    if let Some(term) = &blk.terminator {
        reads_buf.clear();
        collect_term_reads(term, reads_buf);
        for &r in reads_buf.iter() {
            if let Some(&u) = local_to_node.get(&r) {
                live.insert(u);
            }
        }
    }

    // Hoisted loop pointers are materialized at the end of their preheader block.
    if let Some(hoists) = preheader_hoist_nodes.get(&blk.id) {
        for &(h_node, container) in hoists.iter().rev() {
            if let Some(ref mut interf) = interferes {
                live.for_each_set(|v| {
                    if v != h_node {
                        interf[h_node].insert(v);
                        interf[v].insert(h_node);
                    }
                });
            }
            live.remove(h_node);
            if let Some(&c_node) = local_to_node.get(&container) {
                live.insert(c_node);
            }
        }
    }

    for &iid in blk.instructions.iter().rev() {
        let Some(instr) = routine.instructions.get(iid) else {
            continue;
        };

        if let Some((drops_after, _)) = sender_drops {
            if drops_after.contains_key(&iid) {
                if let Some(ref mut crosses) = xmm_crosses_call {
                    live.for_each_set(|v| {
                        if v >= n_gpr_total {
                            crosses[v - n_gpr_total] = true;
                        }
                    });
                }
            }
        }

        let mut def_node: Option<usize> = None;
        if let Some(res) = instr.result {
            if let Some(&u) = local_to_node.get(&res) {
                def_node = Some(u);
            }
        } else if let LoweredInstrKind::StoreLocal { local, .. } = &instr.kind {
            if instr_is_full_store.get(&iid).copied().unwrap_or(false) {
                if let Some(&u) = local_to_node.get(local) {
                    def_node = Some(u);
                }
            }
        }

        if let Some(d) = def_node {
            if let Some(ref mut interf) = interferes {
                live.for_each_set(|v| {
                    if v != d {
                        interf[d].insert(v);
                        interf[v].insert(d);
                    }
                });
            }
        }

        if let Some(ref mut crosses) = xmm_crosses_call {
            if instr_clobbers_xmm_map.get(&iid).copied().unwrap_or(true) {
                live.for_each_set(|v| {
                    if v >= n_gpr_total && Some(v) != def_node {
                        crosses[v - n_gpr_total] = true;
                    }
                });
            }
        }

        if let Some(d) = def_node {
            live.remove(d);
        }

        reads_buf.clear();
        collect_instr_reads(&instr.kind, reads_buf);
        if let LoweredInstrKind::StoreLocal { local, .. } = &instr.kind {
            if !instr_is_full_store.get(&iid).copied().unwrap_or(false) {
                reads_buf.push(*local);
            }
        }
        for &r in reads_buf.iter() {
            if let Some(&u) = local_to_node.get(&r) {
                live.insert(u);
            }
        }
        if let Some(h_reads) = instr_hoist_reads.get(&iid) {
            for &h_node in h_reads {
                live.insert(h_node);
            }
        }
    }

    if let Some((_, entry_drops)) = sender_drops {
        if entry_drops.contains_key(&blk.id) {
            if let Some(ref mut crosses) = xmm_crosses_call {
                live.for_each_set(|v| {
                    if v >= n_gpr_total {
                        crosses[v - n_gpr_total] = true;
                    }
                });
            }
        }
    }
}

fn record_affinity(
    instr: &LoweredInstr,
    full_store: bool,
    weight: u64,
    local_to_node: &HashMap<LoweredLocalId, usize>,
    n_gpr_total: usize,
    affinity: &mut [HashMap<usize, u64>],
) {
    let mut add_edge = |a: LoweredLocalId, b: LoweredLocalId, w: u64| {
        if let (Some(&u), Some(&v)) = (local_to_node.get(&a), local_to_node.get(&b)) {
            if u != v && (u < n_gpr_total) == (v < n_gpr_total) {
                *affinity[u].entry(v).or_insert(0) += w;
                *affinity[v].entry(u).or_insert(0) += w;
            }
        }
    };

    match &instr.kind {
        LoweredInstrKind::LoadLocal { local } | LoweredInstrKind::CloneLocal { local } => {
            if let Some(res) = instr.result {
                add_edge(res, *local, weight.saturating_mul(2));
            }
        }
        LoweredInstrKind::StoreLocal { local, value } if full_store => {
            add_edge(*local, *value, weight.saturating_mul(2));
        }
        LoweredInstrKind::Const(LoweredOperand::Local(src)) => {
            if let Some(res) = instr.result {
                add_edge(res, *src, weight.saturating_mul(2));
            }
        }
        LoweredInstrKind::BinaryOp { op, left, right } => {
            if let Some(res) = instr.result {
                if matches!(
                    op,
                    LoweredBinaryOp::Add
                        | LoweredBinaryOp::Sub
                        | LoweredBinaryOp::Xor
                        | LoweredBinaryOp::Mul
                        | LoweredBinaryOp::Div
                ) {
                    add_edge(res, *left, weight);
                }
                if matches!(op, LoweredBinaryOp::Add | LoweredBinaryOp::Mul) {
                    add_edge(res, *right, (weight / 2).max(1));
                }
            }
        }
        _ => {}
    }
}

fn is_full_store_local(
    ctx: &ModuleContext<'_>,
    routine: &LoweredRoutine,
    local: LoweredLocalId,
    value: LoweredLocalId,
) -> BackendResult<bool> {
    let dst_is_mut_bor = routine
        .locals
        .get(local)
        .and_then(|l| l.type_id)
        .map(|t| ctx.is_mut_borrowed_type(t))
        .transpose()?
        .unwrap_or(false);
    if !dst_is_mut_bor {
        return Ok(true);
    }
    let src_is_bor = routine
        .locals
        .get(value)
        .and_then(|l| l.type_id)
        .map(|t| ctx.is_borrowed_type(t))
        .transpose()?
        .unwrap_or(false);
    Ok(src_is_bor)
}

fn type_contains_channel_sender(ctx: &ModuleContext<'_>, ty_id: fol_lower::LoweredTypeId) -> bool {
    let mut visited = HashSet::default();
    let mut work = vec![ty_id];
    while let Some(cur) = work.pop() {
        let Ok(resolved) = ctx.layout.resolve_type_id(cur) else {
            continue;
        };
        if !visited.insert(resolved) {
            continue;
        }
        match ctx.workspace.type_table().get(resolved) {
            Some(LoweredType::ChannelSender { .. }) => return true,
            Some(
                LoweredType::Owned { inner }
                | LoweredType::Borrowed { inner, .. }
                | LoweredType::Array {
                    element_type: inner,
                    ..
                }
                | LoweredType::Vector {
                    element_type: inner,
                }
                | LoweredType::Sequence {
                    element_type: inner,
                }
                | LoweredType::Optional { inner },
            ) => work.push(*inner),
            Some(LoweredType::Error { inner: Some(inner) }) => work.push(*inner),
            Some(LoweredType::Record { fields, .. }) => {
                for &f in fields.values() {
                    work.push(f);
                }
            }
            Some(LoweredType::Entry { variants, .. }) => {
                for v in variants.values().flatten() {
                    work.push(*v);
                }
            }
            _ => {}
        }
    }
    false
}

/// Returns true if emitting `routine` on x86_64 may clobber `RBX` as a scratch register.
fn routine_uses_rbx_scratch(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
) -> BackendResult<bool> {
    for blk in routine.blocks.iter() {
        for &iid in &blk.instructions {
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            match &instr.kind {
                LoweredInstrKind::UnwrapShell { .. }
                | LoweredInstrKind::SliceAccess { .. }
                | LoweredInstrKind::ContainerMutate { .. }
                | LoweredInstrKind::FinalizeEach { .. }
                | LoweredInstrKind::SpawnCall { .. }
                | LoweredInstrKind::AsyncCall { .. }
                | LoweredInstrKind::AwaitEventual { .. }
                | LoweredInstrKind::RelationOp { .. }
                | LoweredInstrKind::Query(_) => return Ok(true),
                LoweredInstrKind::IndexAccess { container, .. } => {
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
                        return Ok(true);
                    }
                }
                LoweredInstrKind::RuntimeHook { intrinsic, .. } => {
                    let name = intrinsic_by_id(*intrinsic).map(|e| e.name).unwrap_or("");
                    if !is_pure_gpr_hook(name) {
                        return Ok(true);
                    }
                }
                _ => {}
            }
        }
        if let Some(LoweredTerminator::Switch { cases, .. }) = &blk.terminator {
            if cases
                .first()
                .is_some_and(|(c, _)| matches!(c, LoweredSwitchCase::EntryVariant { .. }))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Returns true unless `instr` is proven never to emit a returning `call` that clobbers XMM regs.
fn instr_clobbers_xmm(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    instr: &LoweredInstr,
) -> BackendResult<bool> {
    let local_is_plain = |ctx: &mut ModuleContext<'_>,
                          lid: LoweredLocalId|
     -> BackendResult<bool> {
        if routine.mutex_params.contains(&lid) || routine.recoverable_error_type(lid).is_some() {
            return Ok(false);
        }
        let Some(ty) = routine.locals.get(lid).and_then(|l| l.type_id) else {
            return Ok(false);
        };
        Ok(!type_needs_drop(ctx, ty)? && !type_needs_clone(ctx, ty)?)
    };

    match &instr.kind {
        LoweredInstrKind::Const(op) => {
            let Some(res) = instr.result else {
                return Ok(false);
            };
            if !local_is_plain(ctx, res)? {
                return Ok(true);
            }
            match op {
                LoweredOperand::Int(_)
                | LoweredOperand::UInt(_)
                | LoweredOperand::Float(_)
                | LoweredOperand::Bool(_)
                | LoweredOperand::Char(_)
                | LoweredOperand::Nil => Ok(false),
                LoweredOperand::Local(src) => Ok(!local_is_plain(ctx, *src)?),
                _ => Ok(true),
            }
        }
        LoweredInstrKind::LoadLocal { local } | LoweredInstrKind::CloneLocal { local } => {
            let Some(res) = instr.result else {
                return Ok(false);
            };
            Ok(!local_is_plain(ctx, res)? || !local_is_plain(ctx, *local)?)
        }
        LoweredInstrKind::StoreLocal { local, value } => {
            Ok(!local_is_plain(ctx, *local)? || !local_is_plain(ctx, *value)?)
        }
        LoweredInstrKind::BinaryOp { op, left, right } => {
            if let Some(res) = instr.result {
                if !local_is_plain(ctx, res)? {
                    return Ok(true);
                }
            }
            if !local_is_plain(ctx, *left)? || !local_is_plain(ctx, *right)? {
                return Ok(true);
            }
            let Some(lty) = routine.locals.get(*left).and_then(|l| l.type_id) else {
                return Ok(true);
            };
            let peeled = ctx.peel_owned_and_borrowed(lty)?;
            if ctx.int128_signedness(peeled)?.is_some() {
                return Ok(true);
            }
            let rhs_is_str = routine
                .locals
                .get(*right)
                .and_then(|l| l.type_id)
                .map(|t| ctx.peel_owned_and_borrowed(t))
                .transpose()?
                .is_some_and(|rt| {
                    matches!(
                        ctx.workspace.type_table().get(rt),
                        Some(LoweredType::Builtin(LoweredBuiltinType::Str))
                    )
                });
            if rhs_is_str
                || matches!(
                    ctx.workspace.type_table().get(peeled),
                    Some(LoweredType::Builtin(LoweredBuiltinType::Str))
                )
            {
                return Ok(true);
            }
            let layout = ctx.layout.layout_of(peeled)?;
            match layout.class {
                ValueClass::Int { bits, .. } if bits <= 64 => Ok(*op == LoweredBinaryOp::Pow),
                ValueClass::Float { bits: 32 | 64 } => {
                    Ok(matches!(op, LoweredBinaryOp::Mod | LoweredBinaryOp::Pow))
                }
                ValueClass::Bool | ValueClass::Char => Ok(false),
                ValueClass::Ptr => {
                    let is_raw_or_weak = matches!(
                        ctx.workspace.type_table().get(peeled),
                        Some(
                            LoweredType::Pointer { raw: true, .. }
                                | LoweredType::Pointer { weak: true, .. }
                        )
                    );
                    Ok(!is_raw_or_weak
                        || !matches!(
                            op,
                            LoweredBinaryOp::Eq
                                | LoweredBinaryOp::Ne
                                | LoweredBinaryOp::Lt
                                | LoweredBinaryOp::Le
                                | LoweredBinaryOp::Gt
                                | LoweredBinaryOp::Ge
                        ))
                }
                _ => Ok(true),
            }
        }
        LoweredInstrKind::UnaryOp { operand, .. } => {
            if let Some(res) = instr.result {
                if !local_is_plain(ctx, res)? {
                    return Ok(true);
                }
            }
            if !local_is_plain(ctx, *operand)? {
                return Ok(true);
            }
            let Some(ty) = routine.locals.get(*operand).and_then(|l| l.type_id) else {
                return Ok(true);
            };
            let peeled = ctx.peel_owned_and_borrowed(ty)?;
            if ctx.int128_signedness(peeled)?.is_some() {
                return Ok(true);
            }
            let layout = ctx.layout.layout_of(peeled)?;
            Ok(!matches!(
                layout.class,
                ValueClass::Int { bits, .. } if bits <= 64
            ) && !matches!(
                layout.class,
                ValueClass::Bool | ValueClass::Float { bits: 32 | 64 }
            ))
        }
        LoweredInstrKind::Cast {
            operand,
            target_type,
        } => {
            if let Some(res) = instr.result {
                if !local_is_plain(ctx, res)? {
                    return Ok(true);
                }
            }
            if !local_is_plain(ctx, *operand)? {
                return Ok(true);
            }
            let Some(ty) = routine.locals.get(*operand).and_then(|l| l.type_id) else {
                return Ok(true);
            };
            let peeled = ctx.peel_owned_and_borrowed(ty)?;
            if ctx.int128_signedness(peeled)?.is_some()
                || ctx.int128_signedness(*target_type)?.is_some()
            {
                return Ok(true);
            }
            let sl = ctx.layout.layout_of(peeled)?;
            let dl = ctx.layout.layout_of(*target_type)?;
            Ok(sl.is_aggregate() || dl.is_aggregate())
        }
        LoweredInstrKind::LengthOf { operand } => {
            if routine.mutex_params.contains(operand) {
                return Ok(true);
            }
            let Some(ty) = routine.locals.get(*operand).and_then(|l| l.type_id) else {
                return Ok(true);
            };
            let peeled = ctx.peel_owned_and_borrowed(ty)?;
            Ok(!matches!(
                ctx.workspace.type_table().get(peeled),
                Some(
                    LoweredType::Array { .. }
                        | LoweredType::Vector { .. }
                        | LoweredType::Sequence { .. }
                        | LoweredType::Builtin(LoweredBuiltinType::Str)
                )
            ))
        }
        LoweredInstrKind::IndexAccess { container, index } => {
            if routine.mutex_params.contains(container) || routine.mutex_params.contains(index) {
                return Ok(true);
            }
            if let Some(res) = instr.result {
                if !local_is_plain(ctx, res)? {
                    return Ok(true);
                }
            }
            let Some(ty) = routine.locals.get(*container).and_then(|l| l.type_id) else {
                return Ok(true);
            };
            let peeled = ctx.peel_owned_and_borrowed(ty)?;
            Ok(!matches!(
                ctx.workspace.type_table().get(peeled),
                Some(
                    LoweredType::Array { .. }
                        | LoweredType::Vector { .. }
                        | LoweredType::Sequence { .. }
                )
            ))
        }
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            if !path.is_empty()
                || routine.mutex_params.contains(base)
                || routine.mutex_params.contains(index)
                || !local_is_plain(ctx, *value)?
            {
                return Ok(true);
            }
            let Some(ty) = routine.locals.get(*base).and_then(|l| l.type_id) else {
                return Ok(true);
            };
            let peeled = ctx.peel_owned_and_borrowed(ty)?;
            match ctx.workspace.type_table().get(peeled) {
                Some(
                    LoweredType::Array { element_type, .. }
                    | LoweredType::Vector { element_type }
                    | LoweredType::Sequence { element_type },
                ) => {
                    Ok(type_needs_drop(ctx, *element_type)?
                        || type_needs_clone(ctx, *element_type)?)
                }
                _ => Ok(true),
            }
        }
        LoweredInstrKind::FieldAccess { base, .. } => {
            if routine.mutex_params.contains(base) {
                return Ok(true);
            }
            if let Some(res) = instr.result {
                if !local_is_plain(ctx, res)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        LoweredInstrKind::IntrinsicCall { intrinsic, args } => {
            let name = intrinsic_by_id(*intrinsic).map(|e| e.name).unwrap_or("");
            if !matches!(name, "not" | "eq" | "nq" | "lt" | "le" | "gt" | "ge") {
                return Ok(true);
            }
            let Some(&a0) = args.first() else {
                return Ok(true);
            };
            if args.iter().any(|a| routine.mutex_params.contains(a)) {
                return Ok(true);
            }
            let Some(ty) = routine.locals.get(a0).and_then(|l| l.type_id) else {
                return Ok(true);
            };
            let peeled = ctx.peel_owned_and_borrowed(ty)?;
            if ctx.int128_signedness(peeled)?.is_some()
                || matches!(
                    ctx.workspace.type_table().get(peeled),
                    Some(LoweredType::Builtin(LoweredBuiltinType::Str))
                )
            {
                return Ok(true);
            }
            let layout = ctx.layout.layout_of(peeled)?;
            match layout.class {
                ValueClass::Int { bits, .. } if bits <= 64 => Ok(false),
                ValueClass::Float { bits: 32 | 64 } | ValueClass::Bool | ValueClass::Char => {
                    Ok(false)
                }
                ValueClass::Ptr => Ok(!matches!(
                    ctx.workspace.type_table().get(peeled),
                    Some(
                        LoweredType::Pointer { raw: true, .. }
                            | LoweredType::Pointer { weak: true, .. }
                    )
                )),
                _ => Ok(true),
            }
        }
        LoweredInstrKind::RuntimeHook {
            intrinsic,
            args,
            error_type,
        } => {
            if error_type.is_some() {
                return Ok(true);
            }
            let name = intrinsic_by_id(*intrinsic).map(|e| e.name).unwrap_or("");
            if !is_pure_gpr_hook(name) {
                return Ok(true);
            }
            for &a in args {
                if !local_is_plain(ctx, a)? {
                    return Ok(true);
                }
                if let Some(ty) = routine.locals.get(a).and_then(|l| l.type_id) {
                    if ctx.int128_signedness(ty)?.is_some() {
                        return Ok(true);
                    }
                }
            }
            if let Some(res) = instr.result {
                if !local_is_plain(ctx, res)? {
                    return Ok(true);
                }
                if let Some(ty) = routine.locals.get(res).and_then(|l| l.type_id) {
                    if ctx.int128_signedness(ty)?.is_some() {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }
        _ => Ok(true),
    }
}

/// Returns true if emitting `term` can invoke a returning drop/clone helper that clobbers XMM.
fn term_clobbers_xmm(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    term: &LoweredTerminator,
) -> BackendResult<bool> {
    if let LoweredTerminator::Switch {
        scrutinee, cases, ..
    } = term
    {
        if routine.mutex_params.contains(scrutinee) {
            return Ok(true);
        }
        for (case, _) in cases {
            if let LoweredSwitchCase::EntryVariant {
                payload_binding: Some(b),
                ..
            } = case
            {
                if routine.mutex_params.contains(b) || routine.recoverable_error_type(*b).is_some()
                {
                    return Ok(true);
                }
                if let Some(ty) = routine.locals.get(*b).and_then(|l| l.type_id) {
                    if type_needs_drop(ctx, ty)? || type_needs_clone(ctx, ty)? {
                        return Ok(true);
                    }
                }
            }
        }
    }
    Ok(false)
}

/// Returns true if `emit_call_with_abi` may emit a returning drop/clone/rc-inc helper before reading XMM args.
fn call_has_pre_call_clobber(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    args: &[LoweredLocalId],
    param_slice: &[super::layout::ParamAbi],
    result: Option<LoweredLocalId>,
) -> BackendResult<bool> {
    for (&arg_id, param_abi) in args.iter().zip(param_slice.iter()) {
        if param_abi.is_mutex
            || routine.mutex_params.contains(&arg_id)
            || type_needs_clone(ctx, param_abi.type_id)?
            || type_needs_drop(ctx, param_abi.type_id)?
        {
            return Ok(true);
        }
    }
    if let Some(res_id) = result {
        if !args.contains(&res_id) {
            if routine.mutex_params.contains(&res_id) {
                return Ok(true);
            }
            if let Some(err_ty) = routine.recoverable_error_type(res_id) {
                let ok_rc = routine
                    .locals
                    .get(res_id)
                    .and_then(|l| l.type_id)
                    .map(|t| type_needs_drop(ctx, t))
                    .transpose()?
                    .unwrap_or(false);
                if ok_rc || type_needs_drop(ctx, err_ty)? {
                    return Ok(true);
                }
            } else if let Some(res_ty) = routine.locals.get(res_id).and_then(|l| l.type_id) {
                if type_needs_drop(ctx, res_ty)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn compute_block_loop_depths(routine: &LoweredRoutine, cfg: &CfgInfo) -> Vec<u32> {
    let n = routine.blocks.len();
    let mut depth = vec![0u32; n];
    if n < 2 {
        return depth;
    }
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
        let mut loop_blocks = HashSet::default();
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

#[allow(clippy::too_many_arguments)]
fn disqualify_for_instr(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    instr: &LoweredInstr,
    gpr_candidates: &HashMap<LoweredLocalId, bool>,
    xmm_candidates: &HashMap<LoweredLocalId, u16>,
    gpr_disq: &mut HashSet<LoweredLocalId>,
    xmm_disq: &mut HashSet<LoweredLocalId>,
    reads_buf: &mut Vec<LoweredLocalId>,
) -> BackendResult<()> {
    match &instr.kind {
        LoweredInstrKind::Const(op) => {
            if let Some(res) = instr.result {
                match op {
                    LoweredOperand::Int(_)
                    | LoweredOperand::UInt(_)
                    | LoweredOperand::Bool(_)
                    | LoweredOperand::Char(_) => {
                        xmm_disq.insert(res);
                    }
                    LoweredOperand::Float(_) => {
                        gpr_disq.insert(res);
                    }
                    LoweredOperand::Local(src) => {
                        let gpr_ok =
                            gpr_candidates.contains_key(&res) && gpr_candidates.contains_key(src);
                        if !gpr_ok {
                            gpr_disq.insert(res);
                            gpr_disq.insert(*src);
                        }
                        let xmm_ok = xmm_candidates.get(&res).is_some()
                            && xmm_candidates.get(&res) == xmm_candidates.get(src);
                        if !xmm_ok {
                            xmm_disq.insert(res);
                            xmm_disq.insert(*src);
                        }
                    }
                    _ => {
                        gpr_disq.insert(res);
                        xmm_disq.insert(res);
                    }
                }
            }
        }
        LoweredInstrKind::LoadLocal { local } | LoweredInstrKind::CloneLocal { local } => {
            if let Some(res) = instr.result {
                // GPR eligibility
                let src_is_bor = gpr_candidates.get(local) == Some(&true);
                let res_is_bor = gpr_candidates.get(&res) == Some(&true);
                let src_ok = gpr_candidates.contains_key(local);
                let res_ok = gpr_candidates.contains_key(&res);
                if !res_ok {
                    if !src_is_bor {
                        gpr_disq.insert(*local);
                    }
                } else if !src_ok {
                    if routine.mutex_params.contains(local)
                        || routine.recoverable_error_type(*local).is_some()
                    {
                        gpr_disq.insert(res);
                    } else if let Some(src_ty) = routine.locals.get(*local).and_then(|l| l.type_id)
                    {
                        if ctx.is_owned_type(src_ty)?
                            || type_needs_drop(ctx, src_ty)?
                            || type_needs_clone(ctx, src_ty)?
                        {
                            gpr_disq.insert(res);
                        }
                    } else {
                        gpr_disq.insert(res);
                    }
                } else if !src_is_bor && res_is_bor {
                    gpr_disq.insert(res);
                    gpr_disq.insert(*local);
                }

                // XMM eligibility
                let x_src = xmm_candidates.get(local).copied();
                let x_res = xmm_candidates.get(&res).copied();
                if x_src.is_some() || x_res.is_some() {
                    let both_plain_ok = !routine.mutex_params.contains(local)
                        && !routine.mutex_params.contains(&res)
                        && routine.recoverable_error_type(*local).is_none()
                        && routine.recoverable_error_type(res).is_none();
                    let ok = if !both_plain_ok {
                        false
                    } else if let (Some(sb), Some(rb)) = (x_src, x_res) {
                        sb == rb
                    } else if let Some(rb) = x_res {
                        match routine.locals.get(*local).and_then(|l| l.type_id) {
                            Some(src_ty) => {
                                let peeled = ctx.peel_owned_and_borrowed(src_ty)?;
                                !ctx.is_owned_type(src_ty)?
                                    && !type_needs_drop(ctx, src_ty)?
                                    && !type_needs_clone(ctx, src_ty)?
                                    && matches!(
                                        ctx.layout.layout_of(peeled)?.class,
                                        ValueClass::Float { bits } if bits == rb
                                    )
                            }
                            None => false,
                        }
                    } else if let Some(sb) = x_src {
                        match routine.locals.get(res).and_then(|l| l.type_id) {
                            Some(dst_ty) => {
                                !ctx.is_owned_type(dst_ty)?
                                    && !ctx.is_borrowed_type(dst_ty)?
                                    && !type_needs_drop(ctx, dst_ty)?
                                    && !type_needs_clone(ctx, dst_ty)?
                                    && matches!(
                                        ctx.layout.layout_of(dst_ty)?.class,
                                        ValueClass::Float { bits } if bits == sb
                                    )
                            }
                            None => false,
                        }
                    } else {
                        false
                    };
                    if !ok {
                        xmm_disq.insert(res);
                        xmm_disq.insert(*local);
                    }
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
            let has_special = routine.mutex_params.contains(local)
                || routine.mutex_params.contains(value)
                || routine.recoverable_error_type(*local).is_some()
                || routine.recoverable_error_type(*value).is_some();

            // GPR eligibility
            if has_special {
                gpr_disq.insert(*local);
                gpr_disq.insert(*value);
            } else if dst_is_mut_bor && !src_is_bor {
                if gpr_candidates.get(value) != Some(&false) {
                    gpr_disq.insert(*value);
                }
            } else if !gpr_candidates.contains_key(local) || !gpr_candidates.contains_key(value) {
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
                    gpr_disq.insert(*local);
                    gpr_disq.insert(*value);
                }
            }

            // XMM eligibility
            if xmm_candidates.contains_key(local) || xmm_candidates.contains_key(value) {
                if has_special {
                    xmm_disq.insert(*local);
                    xmm_disq.insert(*value);
                } else if dst_is_mut_bor && !src_is_bor {
                    if !xmm_candidates.contains_key(value) {
                        xmm_disq.insert(*value);
                    }
                    xmm_disq.insert(*local);
                } else {
                    let can_float_pair = dst_ty
                        .zip(src_ty)
                        .map(|(dt, st)| -> BackendResult<bool> {
                            let dl = ctx.layout.layout_of(dt)?;
                            let sl = ctx.layout.layout_of(st)?;
                            Ok(!type_needs_drop(ctx, dt)?
                                && !type_needs_clone(ctx, dt)?
                                && !type_needs_drop(ctx, st)?
                                && !type_needs_clone(ctx, st)?
                                && !ctx.is_owned_type(dt)?
                                && !ctx.is_borrowed_type(dt)?
                                && !ctx.is_owned_type(st)?
                                && !ctx.is_borrowed_type(st)?
                                && dl.class == sl.class
                                && matches!(dl.class, ValueClass::Float { bits: 32 | 64 }))
                        })
                        .transpose()?
                        .unwrap_or(false);
                    if !can_float_pair {
                        xmm_disq.insert(*local);
                        xmm_disq.insert(*value);
                    }
                }
            }
        }
        LoweredInstrKind::BinaryOp { op, left, right } => {
            let left_ty = routine.locals.get(*left).and_then(|l| l.type_id);
            let is_128 = match left_ty {
                Some(t) => ctx.int128_signedness(t)?.is_some(),
                None => true,
            };
            let right_is_str = routine
                .locals
                .get(*right)
                .and_then(|l| l.type_id)
                .map(|t| ctx.peel_owned_and_borrowed(t))
                .transpose()?
                .is_some_and(|rt| {
                    matches!(
                        ctx.workspace.type_table().get(rt),
                        Some(LoweredType::Builtin(LoweredBuiltinType::Str))
                    )
                });
            let (is_float, is_str_or_agg) = match left_ty {
                Some(t) => {
                    let peeled = ctx.peel_owned_and_borrowed(t)?;
                    let layout = ctx.layout.layout_of(peeled)?;
                    let is_str = right_is_str
                        || matches!(
                            ctx.workspace.type_table().get(peeled),
                            Some(LoweredType::Builtin(LoweredBuiltinType::Str))
                        );
                    (layout.is_float(), is_str || layout.is_aggregate())
                }
                None => (false, true),
            };
            if is_128 {
                gpr_disq.insert(*left);
                gpr_disq.insert(*right);
                xmm_disq.insert(*left);
                xmm_disq.insert(*right);
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                    xmm_disq.insert(res);
                }
            } else if is_float {
                disqualify_non_borrow(*left, gpr_candidates, gpr_disq);
                disqualify_non_borrow(*right, gpr_candidates, gpr_disq);
                if matches!(op, LoweredBinaryOp::Mod | LoweredBinaryOp::Pow) {
                    xmm_disq.insert(*left);
                    xmm_disq.insert(*right);
                    if let Some(res) = instr.result {
                        xmm_disq.insert(res);
                    }
                }
            } else if is_str_or_agg {
                disqualify_non_borrow(*left, gpr_candidates, gpr_disq);
                disqualify_non_borrow(*right, gpr_candidates, gpr_disq);
                xmm_disq.insert(*left);
                xmm_disq.insert(*right);
                if let Some(res) = instr.result {
                    xmm_disq.insert(res);
                }
            } else {
                xmm_disq.insert(*left);
                xmm_disq.insert(*right);
                if let Some(res) = instr.result {
                    xmm_disq.insert(res);
                }
            }
        }
        LoweredInstrKind::UnaryOp { op, operand } => {
            let op_ty = routine.locals.get(*operand).and_then(|l| l.type_id);
            let (gpr_ok, xmm_ok) = match op_ty {
                Some(t) => {
                    let peeled = ctx.peel_owned_and_borrowed(t)?;
                    let layout = ctx.layout.layout_of(peeled)?;
                    let no_128 = ctx.int128_signedness(t)?.is_none();
                    let g = no_128
                        && (matches!(layout.class, ValueClass::Int { bits, .. } if bits <= 64)
                            || matches!(layout.class, ValueClass::Bool));
                    let x = no_128
                        && *op == LoweredUnaryOp::Neg
                        && matches!(layout.class, ValueClass::Float { bits: 32 | 64 });
                    (g, x)
                }
                None => (false, false),
            };
            if !gpr_ok {
                disqualify_non_borrow(*operand, gpr_candidates, gpr_disq);
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                }
            }
            if !xmm_ok {
                xmm_disq.insert(*operand);
                if let Some(res) = instr.result {
                    xmm_disq.insert(res);
                }
            }
        }
        LoweredInstrKind::Cast {
            operand,
            target_type,
        } => {
            let src_info = match routine.locals.get(*operand).and_then(|l| l.type_id) {
                Some(t) => {
                    let peeled = ctx.peel_owned_and_borrowed(t)?;
                    let layout = ctx.layout.layout_of(peeled)?;
                    let no_128 = ctx.int128_signedness(t)?.is_none();
                    Some((no_128, layout))
                }
                None => None,
            };
            let dst_layout = ctx.layout.layout_of(*target_type)?;
            let dst_no_128 = ctx.int128_signedness(*target_type)?.is_none();

            let (src_scalar_ok, dst_scalar_ok) = match src_info {
                Some((true, sl)) if dst_no_128 => (!sl.is_aggregate(), !dst_layout.is_aggregate()),
                _ => (false, false),
            };
            if !src_scalar_ok || !dst_scalar_ok {
                disqualify_non_borrow(*operand, gpr_candidates, gpr_disq);
                xmm_disq.insert(*operand);
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                    xmm_disq.insert(res);
                }
            }
        }
        LoweredInstrKind::LengthOf { operand } => {
            disqualify_non_borrow(*operand, gpr_candidates, gpr_disq);
            xmm_disq.insert(*operand);
            if let Some(res) = instr.result {
                xmm_disq.insert(res);
            }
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
            xmm_disq.insert(*container);
            xmm_disq.insert(*index);
            if !is_linear {
                gpr_disq.insert(*container);
                gpr_disq.insert(*index);
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                    xmm_disq.insert(res);
                }
            } else {
                disqualify_non_borrow(*container, gpr_candidates, gpr_disq);
            }
        }
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            disqualify_non_borrow(*base, gpr_candidates, gpr_disq);
            xmm_disq.insert(*base);
            xmm_disq.insert(*index);
            if !path.is_empty() || gpr_candidates.get(value) != Some(&false) {
                gpr_disq.insert(*value);
            }
            let xmm_val_ok = if path.is_empty() {
                if let Some(&vbits) = xmm_candidates.get(value) {
                    match routine.locals.get(*base).and_then(|l| l.type_id) {
                        Some(t) => {
                            let peeled = ctx.peel_owned_and_borrowed(t)?;
                            match ctx.workspace.type_table().get(peeled) {
                                Some(
                                    LoweredType::Array { element_type, .. }
                                    | LoweredType::Vector { element_type }
                                    | LoweredType::Sequence { element_type },
                                ) => {
                                    let el = ctx.layout.layout_of(*element_type)?;
                                    !type_needs_drop(ctx, *element_type)?
                                        && !type_needs_clone(ctx, *element_type)?
                                        && matches!(el.class, ValueClass::Float { bits } if bits == vbits)
                                }
                                _ => false,
                            }
                        }
                        None => false,
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if !xmm_val_ok {
                xmm_disq.insert(*value);
            }
        }
        LoweredInstrKind::FieldAccess { base, .. } => {
            disqualify_non_borrow(*base, gpr_candidates, gpr_disq);
            xmm_disq.insert(*base);
            if let Some(res) = instr.result {
                xmm_disq.insert(res);
            }
        }
        LoweredInstrKind::Call {
            callee,
            args,
            error_type,
        } => {
            if error_type.is_some() {
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                    xmm_disq.insert(res);
                }
            }
            let mut ok_abi = false;
            if let Ok(callee_routine) = ctx.routine(*callee) {
                if let Ok(callee_abi) = ctx.layout.routine_abi(callee_routine) {
                    ok_abi = true;
                    let pre_clobber = call_has_pre_call_clobber(
                        ctx,
                        routine,
                        args,
                        &callee_abi.params,
                        instr.result,
                    )?;
                    for (&arg_id, param_abi) in args.iter().zip(callee_abi.params.iter()) {
                        let common_bad = param_abi.by_ptr
                            || param_abi.is_mutex
                            || type_needs_drop(ctx, param_abi.type_id)?
                            || type_needs_clone(ctx, param_abi.type_id)?;
                        if common_bad || matches!(param_abi.loc, ParamLoc::RegXmm(_)) {
                            gpr_disq.insert(arg_id);
                        }
                        if pre_clobber
                            || common_bad
                            || !matches!(param_abi.loc, ParamLoc::RegXmm(_) | ParamLoc::StackArg(_))
                        {
                            xmm_disq.insert(arg_id);
                        }
                    }
                    if callee_abi.return_loc != ReturnLoc::GprRax {
                        if let Some(res) = instr.result {
                            gpr_disq.insert(res);
                        }
                    }
                    if callee_abi.return_loc != ReturnLoc::Xmm0 {
                        if let Some(res) = instr.result {
                            xmm_disq.insert(res);
                        }
                    }
                }
            }
            if !ok_abi {
                for &a in args {
                    gpr_disq.insert(a);
                    xmm_disq.insert(a);
                }
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                    xmm_disq.insert(res);
                }
            }
        }
        LoweredInstrKind::CallIndirect {
            callee,
            args,
            error_type,
        } => {
            disqualify_non_borrow(*callee, gpr_candidates, gpr_disq);
            xmm_disq.insert(*callee);
            if error_type.is_some() {
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                    xmm_disq.insert(res);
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
                        let pre_clobber = call_has_pre_call_clobber(
                            ctx,
                            routine,
                            args,
                            &thunk_abi.params[1..],
                            instr.result,
                        )?;
                        for (&arg_id, param_abi) in args.iter().zip(thunk_abi.params[1..].iter()) {
                            let common_bad = param_abi.by_ptr
                                || param_abi.is_mutex
                                || type_needs_drop(ctx, param_abi.type_id)?
                                || type_needs_clone(ctx, param_abi.type_id)?;
                            if common_bad || matches!(param_abi.loc, ParamLoc::RegXmm(_)) {
                                gpr_disq.insert(arg_id);
                            }
                            if pre_clobber
                                || common_bad
                                || !matches!(
                                    param_abi.loc,
                                    ParamLoc::RegXmm(_) | ParamLoc::StackArg(_)
                                )
                            {
                                xmm_disq.insert(arg_id);
                            }
                        }
                        if thunk_abi.return_loc != ReturnLoc::GprRax {
                            if let Some(res) = instr.result {
                                gpr_disq.insert(res);
                            }
                        }
                        if thunk_abi.return_loc != ReturnLoc::Xmm0 {
                            if let Some(res) = instr.result {
                                xmm_disq.insert(res);
                            }
                        }
                    }
                }
            }
            if !ok_abi {
                for &a in args {
                    gpr_disq.insert(a);
                    xmm_disq.insert(a);
                }
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                    xmm_disq.insert(res);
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
                    gpr_disq.insert(a);
                    xmm_disq.insert(a);
                }
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                    xmm_disq.insert(res);
                }
            } else if name == "not" {
                for &a in args {
                    xmm_disq.insert(a);
                }
                if let Some(res) = instr.result {
                    xmm_disq.insert(res);
                }
            } else {
                let (is_float, is_agg) = match arg0_ty {
                    Some(t) => {
                        let peeled = ctx.peel_owned_and_borrowed(t)?;
                        let layout = ctx.layout.layout_of(peeled)?;
                        (layout.is_float(), layout.is_aggregate())
                    }
                    None => (false, true),
                };
                if is_float || is_agg {
                    for &a in args {
                        disqualify_non_borrow(a, gpr_candidates, gpr_disq);
                    }
                }
                if !is_float {
                    for &a in args {
                        xmm_disq.insert(a);
                    }
                }
                if let Some(res) = instr.result {
                    xmm_disq.insert(res);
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
                xmm_disq.insert(a);
                if let Some(t) = routine.locals.get(a).and_then(|l| l.type_id) {
                    if ctx.int128_signedness(t)?.is_some() {
                        arg_128 = true;
                    }
                }
            }
            if let Some(res) = instr.result {
                xmm_disq.insert(res);
            }
            if error_type.is_some() || !is_pure_gpr_hook(name) || res_128 || arg_128 {
                for &a in args {
                    gpr_disq.insert(a);
                }
                if let Some(res) = instr.result {
                    gpr_disq.insert(res);
                }
            }
        }
        _ => {
            if let Some(res) = instr.result {
                gpr_disq.insert(res);
                xmm_disq.insert(res);
            }
            reads_buf.clear();
            collect_instr_reads(&instr.kind, reads_buf);
            for &r in reads_buf.iter() {
                gpr_disq.insert(r);
                xmm_disq.insert(r);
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
    gpr_candidates: &HashMap<LoweredLocalId, bool>,
    gpr_disq: &mut HashSet<LoweredLocalId>,
    xmm_disq: &mut HashSet<LoweredLocalId>,
) -> BackendResult<()> {
    match term {
        LoweredTerminator::Jump { .. } | LoweredTerminator::Unreachable => {}
        LoweredTerminator::Branch { condition, .. } => {
            xmm_disq.insert(*condition);
        }
        LoweredTerminator::Switch {
            scrutinee, cases, ..
        } => {
            xmm_disq.insert(*scrutinee);
            let is_entry = cases
                .first()
                .is_some_and(|(c, _)| matches!(c, LoweredSwitchCase::EntryVariant { .. }));
            if is_entry {
                disqualify_non_borrow(*scrutinee, gpr_candidates, gpr_disq);
                for (case, _) in cases {
                    if let LoweredSwitchCase::EntryVariant {
                        payload_binding: Some(b),
                        ..
                    } = case
                    {
                        gpr_disq.insert(*b);
                        xmm_disq.insert(*b);
                    }
                }
            } else if let Some(ty) = routine.locals.get(*scrutinee).and_then(|l| l.type_id) {
                if ctx.int128_signedness(ty)?.is_some() {
                    gpr_disq.insert(*scrutinee);
                }
            }
        }
        LoweredTerminator::Return { value } => {
            if let Some(val_id) = value {
                if frame.abi.has_sret || frame.abi.return_loc != ReturnLoc::GprRax {
                    gpr_disq.insert(*val_id);
                }
                if frame.abi.has_sret || frame.abi.return_loc != ReturnLoc::Xmm0 {
                    xmm_disq.insert(*val_id);
                }
            }
        }
        LoweredTerminator::Report { value } | LoweredTerminator::Panic { value, .. } => {
            if let Some(val_id) = value {
                gpr_disq.insert(*val_id);
                xmm_disq.insert(*val_id);
            }
        }
    }
    Ok(())
}
