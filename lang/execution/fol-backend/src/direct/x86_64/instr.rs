//! MIR instruction and terminator codegen for the direct x86_64 backend.

use super::default::{emit_default_local_at, emit_default_type_fn, emit_default_value_at};
use super::emit::{
    mem_base, mem_base_index, mem_rbp, mem_rip_sym, mem_rsp, reg16, reg32, reg64, reg8,
    reg_of_bytes, reg_xmm, FnBuilder, R10, R11, R12, R13, R14, R15, R8, R9, RAX, RBP, RBX, RCX,
    RDI, RDX, RSI, RSP, SYSV_GPR_ARGS,
};
use super::finish::{add_helper, Unfinished};
use super::helpers;
use super::hooks::{self, CmpKind};
use super::logic;
use super::machine::{shape_of, CallNote, CallShape, Kind, Reach, Region, Shape};
use super::owned::{bound_locals, local_owns, Bits, Facts, OwnedPlan};
use super::{make_asma_function, ModuleContext};
use crate::direct::eligibility::{classify_hosted_std_fast_path, StdFastPathKind};
use crate::direct::layout::{
    align_up, column_row_layout, FrameLayout, ParamLoc, ReturnLoc, RoutineAbi, TypeLayout,
    ValueClass,
};
use crate::direct::opt::{collect_instr_reads, collect_term_reads, CfgInfo};
use crate::direct::regalloc::{allocate_routine_registers_with_drops, RoutineRegAlloc};
use crate::direct::unset;
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::{Function, FunctionItem, Operand, Reg, RegClass};
use fol_intrinsics::intrinsic_by_id;
use fol_lower::{
    ContainerMutateOp, FinalizeEachForm, LoweredBinaryOp, LoweredBlockId, LoweredBuiltinType,
    LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLinearKind, LoweredLocalId,
    LoweredOperand, LoweredPlaceProj, LoweredQuery, LoweredQueryRelation, LoweredRoutine,
    LoweredRoutineId, LoweredSwitchCase, LoweredTerminator, LoweredType, LoweredTypeId,
    LoweredUnaryOp, RelationOp,
};
use fol_types::tables::{HashMap, HashSet};
use std::collections::BTreeSet;
use std::rc::Rc;

pub struct RoutineEmitter<'a> {
    pub routine: &'a LoweredRoutine,
    pub frame: FrameLayout,
    pub regalloc: RoutineRegAlloc,
    pub known_int_consts: HashMap<LoweredLocalId, i64>,
    pub elided_const_locals: HashSet<LoweredLocalId>,
    pub read_counts: Vec<u32>,
    pub b: FnBuilder,
    pub mutex_panic_sym: Option<String>,
    /// Locals that are read before they are set and whose default owns memory.
    pub unset_owners: HashMap<LoweredLocalId, LoweredTypeId>,
    /// The locals of `unset_owners` that the current instruction moved out of.
    pub emptied: Vec<LoweredLocalId>,
    /// Frame offset of the record that lets an attempt clean this routine up.
    pub cleanup_off: Option<i64>,
    owned: OwnedPlan,
    /// The planned locals that may hold a value at this point.
    full: Bits,
    /// The locals whose value the current instruction may take.
    ending: Vec<LoweredLocalId>,
    /// The locals of `ending` whose value was taken.
    taken: Vec<LoweredLocalId>,
    /// The locals whose slots own memory, once they are known.
    owners: Option<Rc<[LoweredLocalId]>>,
}

/// Bytes of a cleanup record, laid out as in the runtime's `cleanup.asm`.
const CLEANUP_RECORD_BYTES: u64 = 48;
const CLEANUP_ROUTINE: i64 = 8;
const CLEANUP_ATTEMPT: i64 = 16;
const CLEANUP_PENDING: i64 = 24;
const CLEANUP_PENDING_DROP: i64 = 32;
/// Fields of an attempt frame.
const ATTEMPT_CLEANUPS: i64 = 40;
const ATTEMPT_EXHAUSTED: i64 = 48;

impl<'a> RoutineEmitter<'a> {
    pub fn reg_of(&self, id: LoweredLocalId) -> Option<u8> {
        self.regalloc.reg_of(id)
    }

    pub fn value_reg_of(&self, id: LoweredLocalId) -> Option<u8> {
        self.regalloc.value_reg_of(id)
    }

    pub fn borrow_reg_of(&self, id: LoweredLocalId) -> Option<u8> {
        self.regalloc.borrow_reg_of(id)
    }

    pub fn xmm_of(&self, id: LoweredLocalId) -> Option<(u8, u16)> {
        self.regalloc.xmm_of(id)
    }

    pub fn is_promoted(&self, id: LoweredLocalId) -> bool {
        self.regalloc.is_promoted(id)
    }

    pub fn hoisted_ptr_of_instr(&self, id: LoweredInstrId) -> Option<u8> {
        self.regalloc.hoisted_ptr_of_instr(id)
    }

    pub fn known_int_const(&self, id: LoweredLocalId) -> Option<i64> {
        self.known_int_consts.get(&id).copied()
    }

    fn note_emptied(&mut self, id: LoweredLocalId) {
        if self.unset_owners.contains_key(&id) {
            self.emptied.push(id);
        }
    }

    /// Whether the slot of the local has nothing to release here.
    pub(super) fn is_empty_slot(&self, id: LoweredLocalId) -> bool {
        self.taken.contains(&id) || self.owned.index_of(id).is_some_and(|at| !self.full.has(at))
    }

    pub fn is_mutex_local(&self, id: LoweredLocalId) -> bool {
        self.frame.mutex_guard_offsets.contains_key(&id)
    }

    pub fn mutex_guard_off(&self, id: LoweredLocalId) -> BackendResult<i64> {
        self.frame
            .mutex_guard_offsets
            .get(&id)
            .copied()
            .ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("mutex local {:?} missing guard slot", id),
                )
            })
    }

    pub fn local_off(&self, id: LoweredLocalId) -> BackendResult<i64> {
        debug_assert!(
            !self.regalloc.is_promoted(id),
            "took stack offset of register-promoted local {:?} in '{}'",
            id,
            self.routine.name
        );
        self.frame.local_offsets.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("local {:?} missing from frame layout", id),
            )
        })
    }

    pub fn local_layout(&self, id: LoweredLocalId) -> BackendResult<TypeLayout> {
        self.frame.local_layouts.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("local {:?} layout missing from frame layout", id),
            )
        })
    }

    pub fn local_type(&self, id: LoweredLocalId) -> BackendResult<LoweredTypeId> {
        self.routine
            .locals
            .get(id)
            .and_then(|l| l.type_id)
            .ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("local {:?} has no lowered type", id),
                )
            })
    }

    pub fn block_label(&self, block_id: fol_lower::LoweredBlockId) -> String {
        format!(".L{}_bb_{}", self.b.fn_name, block_id.0)
    }
}

pub fn emit_routine(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
) -> BackendResult<Function> {
    let fn_name = ctx.routine_symbol(routine_id)?;
    emit_routine_with_name(ctx, routine_id, fn_name)
}

pub fn fits_cmp_imm(val: i64) -> Option<i64> {
    (i32::MIN as i64..=i32::MAX as i64)
        .contains(&val)
        .then_some(val)
}

fn fits_alu_imm(val: i64, bits: u16) -> Option<i64> {
    let fits = match bits {
        8 => (i8::MIN as i64..=i8::MAX as i64).contains(&val),
        16 => (i16::MIN as i64..=i16::MAX as i64).contains(&val),
        32 | 64 => (i32::MIN as i64..=i32::MAX as i64).contains(&val),
        _ => false,
    };
    fits.then_some(val)
}

fn canonicalize_gpr_into(b: &mut FnBuilder, dst: u8, src: u8, layout: TypeLayout) {
    match layout.class {
        ValueClass::Int {
            bits: 8,
            signed: true,
        } => {
            b.emit2("movsx", Operand::Reg(reg64(dst)), Operand::Reg(reg8(src)));
        }
        ValueClass::Int {
            bits: 16,
            signed: true,
        } => {
            b.emit2("movsx", Operand::Reg(reg64(dst)), Operand::Reg(reg16(src)));
        }
        ValueClass::Int {
            bits: 32,
            signed: true,
        } => {
            b.emit2("movsxd", Operand::Reg(reg64(dst)), Operand::Reg(reg32(src)));
        }
        ValueClass::Int {
            bits: 8,
            signed: false,
        }
        | ValueClass::Bool => {
            b.emit2("movzx", Operand::Reg(reg32(dst)), Operand::Reg(reg8(src)));
        }
        ValueClass::Int {
            bits: 16,
            signed: false,
        } => {
            b.emit2("movzx", Operand::Reg(reg32(dst)), Operand::Reg(reg16(src)));
        }
        ValueClass::Int {
            bits: 32,
            signed: false,
        }
        | ValueClass::Char => {
            b.emit2("mov", Operand::Reg(reg32(dst)), Operand::Reg(reg32(src)));
        }
        _ => {
            b.mov_rr(dst, src);
        }
    }
}

fn canonical_const_i64(raw: i64, layout: TypeLayout) -> i64 {
    match layout.class {
        ValueClass::Int {
            bits: 8,
            signed: true,
        } => (raw as i8) as i64,
        ValueClass::Int {
            bits: 16,
            signed: true,
        } => (raw as i16) as i64,
        ValueClass::Int {
            bits: 32,
            signed: true,
        } => (raw as i32) as i64,
        ValueClass::Int {
            bits: 8,
            signed: false,
        }
        | ValueClass::Bool => (raw as u8) as i64,
        ValueClass::Int {
            bits: 16,
            signed: false,
        } => (raw as u16) as i64,
        ValueClass::Int {
            bits: 32,
            signed: false,
        }
        | ValueClass::Char => (raw as u32) as i64,
        _ => raw,
    }
}

pub fn emit_store_local_gpr(
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    src_reg: u8,
) -> BackendResult<()> {
    let layout = em.local_layout(local_id)?;
    if let Some(dst_reg) = em.reg_of(local_id) {
        canonicalize_gpr_into(&mut em.b, dst_reg, src_reg, layout);
    } else {
        let off = em.local_off(local_id)?;
        em.b.store_gpr_to_mem(RBP, off, src_reg, layout.size);
    }
    Ok(())
}

pub fn emit_load_xmm_peeled(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    dst_xmm: u8,
    bits: u16,
) -> BackendResult<()> {
    if let Some((src_xmm, _)) = em.xmm_of(local_id) {
        em.b.mov_xmm(dst_xmm, src_xmm, bits);
    } else {
        emit_load_value_addr(ctx, em, local_id, R10)?;
        em.b.load_xmm_from_mem(dst_xmm, R10, 0, bits);
    }
    Ok(())
}

pub fn emit_store_local_xmm(
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    src_xmm: u8,
    bits: u16,
) -> BackendResult<()> {
    if let Some((dst_xmm, _)) = em.xmm_of(local_id) {
        em.b.mov_xmm(dst_xmm, src_xmm, bits);
    } else {
        let off = em.local_off(local_id)?;
        em.b.store_xmm_to_mem(RBP, off, src_xmm, bits);
    }
    Ok(())
}

fn emit_const_float_into_xmm(b: &mut FnBuilder, dst_xmm: u8, raw_f64_bits: u64, bits: u16) {
    if bits == 32 {
        let f32_bits = (f64::from_bits(raw_f64_bits) as f32).to_bits();
        if f32_bits == 0 {
            b.emit2(
                "xorps",
                Operand::Reg(reg_xmm(dst_xmm)),
                Operand::Reg(reg_xmm(dst_xmm)),
            );
        } else {
            b.mov_ri(RAX, i64::from(f32_bits));
            b.emit2(
                "movq",
                Operand::Reg(reg_xmm(dst_xmm)),
                Operand::Reg(reg64(RAX)),
            );
        }
    } else if raw_f64_bits == 0 {
        b.emit2(
            "xorpd",
            Operand::Reg(reg_xmm(dst_xmm)),
            Operand::Reg(reg_xmm(dst_xmm)),
        );
    } else {
        b.mov_ri(RAX, raw_f64_bits as i64);
        b.emit2(
            "movq",
            Operand::Reg(reg_xmm(dst_xmm)),
            Operand::Reg(reg64(RAX)),
        );
    }
}

/// Emits parallel XMM-to-XMM moves where overlap is limited to `XMM6` and `XMM7`.
/// Uses `RAX` as scratch to break a `6 <-> 7` swap without touching any other XMM register.
fn emit_xmm_parallel_moves(b: &mut FnBuilder, moves: &[(u8, u8, u16)], non_overlap_high: bool) {
    let mut m6: Option<(u8, u16)> = None;
    let mut m7: Option<(u8, u16)> = None;
    for &(dst, src, bits) in moves {
        if dst == src {
            continue;
        }
        let non_overlap = if non_overlap_high { dst >= 8 } else { dst < 6 };
        if non_overlap {
            b.mov_xmm(dst, src, bits);
        } else if dst == 6 {
            m6 = Some((src, bits));
        } else if dst == 7 {
            m7 = Some((src, bits));
        }
    }
    match (m6, m7) {
        (Some((7, b6)), Some((6, _))) => {
            b.emit2("movq", Operand::Reg(reg64(RAX)), Operand::Reg(reg_xmm(6)));
            b.mov_xmm(6, 7, b6);
            b.emit2("movq", Operand::Reg(reg_xmm(7)), Operand::Reg(reg64(RAX)));
        }
        (Some((s6, b6)), Some((6, b7))) => {
            b.mov_xmm(7, 6, b7);
            b.mov_xmm(6, s6, b6);
        }
        (o6, o7) => {
            if let Some((s6, b6)) = o6 {
                b.mov_xmm(6, s6, b6);
            }
            if let Some((s7, b7)) = o7 {
                b.mov_xmm(7, s7, b7);
            }
        }
    }
}

fn analyze_routine_consts_and_reads(
    routine: &LoweredRoutine,
    frame: &FrameLayout,
) -> (
    HashMap<LoweredLocalId, i64>,
    HashSet<LoweredLocalId>,
    Vec<u32>,
) {
    let n = routine.locals.len();
    let mut defs = vec![0u32; n];
    let mut reads = vec![0u32; n];
    let mut read_sites: Vec<Vec<(LoweredBlockId, Option<usize>)>> = vec![Vec::new(); n];
    for &p in &routine.params {
        if p.0 < n {
            defs[p.0] = defs[p.0].saturating_add(2);
        }
    }
    let mut tmp = Vec::new();
    for blk in routine.blocks.iter() {
        for (pos, &iid) in blk.instructions.iter().enumerate() {
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            if let Some(res) = instr.result {
                if res.0 < n {
                    defs[res.0] = defs[res.0].saturating_add(1);
                }
            }
            match &instr.kind {
                LoweredInstrKind::StoreLocal { local, .. }
                | LoweredInstrKind::StoreField { base: local, .. }
                | LoweredInstrKind::StoreIndex { base: local, .. }
                | LoweredInstrKind::ContainerMutate { base: local, .. }
                | LoweredInstrKind::RelationOp { base: local, .. }
                | LoweredInstrKind::StoreMutexValue { mutex: local, .. }
                | LoweredInstrKind::ConstructBorrow { owner: local, .. } => {
                    if local.0 < n {
                        defs[local.0] = defs[local.0].saturating_add(2);
                    }
                }
                _ => {}
            }
            tmp.clear();
            collect_instr_reads(&instr.kind, &mut tmp);
            for &r in &tmp {
                if r.0 < n {
                    reads[r.0] = reads[r.0].saturating_add(1);
                    read_sites[r.0].push((blk.id, Some(pos)));
                }
            }
        }
        if let Some(term) = &blk.terminator {
            if let LoweredTerminator::Switch { cases, .. } = term {
                for (case, _) in cases {
                    if let LoweredSwitchCase::EntryVariant {
                        payload_binding: Some(b),
                        ..
                    } = case
                    {
                        if b.0 < n {
                            defs[b.0] = defs[b.0].saturating_add(2);
                        }
                    }
                }
            }
            tmp.clear();
            collect_term_reads(term, &mut tmp);
            for &r in &tmp {
                if r.0 < n {
                    reads[r.0] = reads[r.0].saturating_add(1);
                    read_sites[r.0].push((blk.id, None));
                }
            }
        }
    }

    let cfg = CfgInfo::build(routine);
    let mut known_int_consts = HashMap::default();
    let mut single_def_consts = HashSet::default();
    for blk in routine.blocks.iter() {
        for (pos, &iid) in blk.instructions.iter().enumerate() {
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            let (Some(res), LoweredInstrKind::Const(op)) = (instr.result, &instr.kind) else {
                continue;
            };
            if res.0 >= n
                || defs[res.0] != 1
                || routine.mutex_params.contains(&res)
                || routine.recoverable_error_type(res).is_some()
                || !cfg.def_strictly_dominates_all(blk.id, pos, &read_sites[res.0])
            {
                continue;
            }
            single_def_consts.insert(res);
            let Some(&layout) = frame.local_layouts.get(&res) else {
                continue;
            };
            if let ValueClass::Int { bits, .. } = layout.class {
                if bits <= 64 {
                    match op {
                        LoweredOperand::Int(v) => {
                            let val = canonical_const_i64(*v as i64, layout);
                            known_int_consts.insert(res, val);
                        }
                        LoweredOperand::UInt(v) => {
                            let val = canonical_const_i64(*v as u64 as i64, layout);
                            known_int_consts.insert(res, val);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    (known_int_consts, single_def_consts, reads)
}

fn compute_elided_const_locals(
    ctx: &ModuleContext<'_>,
    routine: &LoweredRoutine,
    frame: &FrameLayout,
    known_int_consts: &HashMap<LoweredLocalId, i64>,
) -> HashSet<LoweredLocalId> {
    let mut candidates: HashSet<LoweredLocalId> = known_int_consts
        .keys()
        .copied()
        .filter(|&id| {
            routine.body_result != Some(id)
                && routine.locals.get(id).is_some_and(|l| l.name.is_none())
        })
        .collect();
    if candidates.is_empty() {
        return candidates;
    }

    let mut tmp = Vec::new();
    for blk in routine.blocks.iter() {
        for &iid in &blk.instructions {
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            match &instr.kind {
                LoweredInstrKind::BinaryOp { op, left, right } => {
                    let int_info = frame.local_layouts.get(left).and_then(|l| match l.class {
                        ValueClass::Int { bits, signed } if bits <= 64 => Some((bits, signed)),
                        _ => None,
                    });
                    let Some((bits, signed)) = int_info else {
                        candidates.remove(left);
                        candidates.remove(right);
                        continue;
                    };
                    let skip_ov =
                        routine.proven_safe_instrs.contains_key(&iid) || !ctx.overflow_checks;
                    let rhs_ok = match op {
                        LoweredBinaryOp::Add | LoweredBinaryOp::Sub | LoweredBinaryOp::Xor => {
                            known_int_consts
                                .get(right)
                                .and_then(|&v| fits_alu_imm(v, bits))
                                .is_some()
                        }
                        LoweredBinaryOp::Eq
                        | LoweredBinaryOp::Ne
                        | LoweredBinaryOp::Lt
                        | LoweredBinaryOp::Le
                        | LoweredBinaryOp::Gt
                        | LoweredBinaryOp::Ge => known_int_consts
                            .get(right)
                            .and_then(|&v| fits_cmp_imm(v))
                            .is_some(),
                        LoweredBinaryOp::Mul if skip_ov => {
                            known_int_consts.get(right).is_some_and(|&v| {
                                v > 0
                                    && (v as u64).is_power_of_two()
                                    && v.trailing_zeros() >= 1
                                    && v.trailing_zeros() < u32::from(bits)
                            })
                        }
                        LoweredBinaryOp::Div | LoweredBinaryOp::Mod if bits == 64 => {
                            known_int_consts.get(right).is_some_and(|&v| {
                                if signed {
                                    v >= 1
                                } else {
                                    (v as u64) >= 1
                                }
                            })
                        }
                        _ => false,
                    };
                    candidates.remove(left);
                    if !rhs_ok {
                        candidates.remove(right);
                    }
                }
                _ => {
                    tmp.clear();
                    collect_instr_reads(&instr.kind, &mut tmp);
                    for r in &tmp {
                        candidates.remove(r);
                    }
                }
            }
        }
        if let Some(term) = &blk.terminator {
            tmp.clear();
            collect_term_reads(term, &mut tmp);
            for r in &tmp {
                candidates.remove(r);
            }
        }
    }
    candidates
}

#[derive(Default)]
struct BodyRegUsage {
    uses_rbp: bool,
    uses_rbx: bool,
    uses_r12: bool,
    uses_r13: bool,
    uses_r14: bool,
    uses_r15: bool,
    has_calls: bool,
}

fn mark_used_reg(reg: &Reg, usage: &mut BodyRegUsage) {
    if reg.class == RegClass::Gpr {
        match reg.id {
            RBP => usage.uses_rbp = true,
            RBX => usage.uses_rbx = true,
            R12 => usage.uses_r12 = true,
            R13 => usage.uses_r13 = true,
            R14 => usage.uses_r14 = true,
            R15 => usage.uses_r15 = true,
            _ => {}
        }
    }
}

fn scan_body_usage(items: &[FunctionItem]) -> BodyRegUsage {
    let mut usage = BodyRegUsage::default();
    for item in items {
        if let FunctionItem::Inst(inst) = item {
            if inst.mnemonic == "call" {
                usage.has_calls = true;
            }
            for op in &inst.operands {
                match op {
                    Operand::Reg(r) => mark_used_reg(r, &mut usage),
                    Operand::Mem(m) => {
                        if let Some(b) = &m.base {
                            mark_used_reg(b, &mut usage);
                        }
                        if let Some(i) = &m.index {
                            mark_used_reg(i, &mut usage);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    usage
}

struct ZeroInitNeeds {
    stack_slots: Vec<(i64, u64)>,
    promoted_regs: Vec<u8>,
    promoted_xmm_regs: Vec<(u8, u16)>,
    unset_owners: HashMap<LoweredLocalId, LoweredTypeId>,
}

/// The locals that some path reads before it sets them. Releasing a local does
/// not count as reading it.
pub(crate) fn locals_read_unset(
    routine: &LoweredRoutine,
    is_full_store_local: impl Fn(LoweredLocalId, LoweredLocalId) -> BackendResult<bool>,
) -> BackendResult<HashSet<LoweredLocalId>> {
    let cfg = CfgInfo::build(routine);
    let bound = bound_locals(routine, &cfg);
    unset::locals_read_unset(routine, &cfg, &bound, is_full_store_local)
}

/// Finds the locals that are read before they are set and plans the release of
/// what the others own.
fn plan_owned_locals(
    ctx: &ModuleContext<'_>,
    routine: &LoweredRoutine,
    frame: &FrameLayout,
) -> BackendResult<(HashSet<LoweredLocalId>, OwnedPlan)> {
    let is_full_store_local =
        |local: LoweredLocalId, value: LoweredLocalId| -> BackendResult<bool> {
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
        };
    let read_before_def = locals_read_unset(routine, is_full_store_local)?;
    let mut apart = read_before_def.clone();
    apart.extend(frame.mutex_guard_offsets.keys());
    for local in routine.locals.iter() {
        if holds_handle(ctx, routine, local.id)? {
            apart.insert(local.id);
        }
    }
    let bound = bound_locals(routine, &CfgInfo::build(routine));
    for block in routine.blocks.iter() {
        if let Some(LoweredTerminator::Switch { cases, .. }) = &block.terminator {
            apart.extend(cases.iter().filter_map(|(case, target)| match case {
                LoweredSwitchCase::EntryVariant {
                    payload_binding, ..
                } if !bound.contains_key(target) => *payload_binding,
                _ => None,
            }));
        }
    }
    let facts = Facts {
        params: routine.params.iter().copied().collect(),
        apart: &apart,
        interrupted: ctx.contained_cleanup,
    };
    let owned = OwnedPlan::build(ctx, routine, facts)?;
    Ok((read_before_def, owned))
}

fn compute_zero_init_needs(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
    frame: &FrameLayout,
    regalloc: &RoutineRegAlloc,
    elided_const_locals: &HashSet<LoweredLocalId>,
    read_before_def: &HashSet<LoweredLocalId>,
    owned: &OwnedPlan,
) -> BackendResult<ZeroInitNeeds> {
    let param_set: HashSet<LoweredLocalId> = routine.params.iter().copied().collect();
    let mut zero_stack_slots: Vec<(i64, u64)> = Vec::new();
    let mut zero_promoted_regs: Vec<u8> = Vec::new();
    let mut zero_promoted_xmm_regs: Vec<(u8, u16)> = Vec::new();
    let mut unset_owners = HashMap::default();

    for local in routine.locals.iter() {
        let id = local.id;
        if param_set.contains(&id) || elided_const_locals.contains(&id) {
            continue;
        }
        if let Some(reg) = regalloc.reg_of(id) {
            if read_before_def.contains(&id) && !zero_promoted_regs.contains(&reg) {
                zero_promoted_regs.push(reg);
            }
            continue;
        }
        if let Some((xreg, bits)) = regalloc.xmm_of(id) {
            if read_before_def.contains(&id)
                && !zero_promoted_xmm_regs.iter().any(|&(r, _)| r == xreg)
            {
                zero_promoted_xmm_regs.push((xreg, bits));
            }
            continue;
        }
        let Some(&layout) = frame.local_layouts.get(&id) else {
            continue;
        };
        if layout.size == 0 {
            continue;
        }
        let is_mutex = frame.mutex_guard_offsets.contains_key(&id);
        let is_rec = routine.recoverable_error_type(id).is_some();
        let released_unset = match owned.index_of(id) {
            Some(_) => owned.zeroed.contains(&id),
            None => local_owns(ctx, routine, id)?,
        };
        if is_mutex || released_unset || read_before_def.contains(&id) {
            if let Some(&off) = frame.local_offsets.get(&id) {
                zero_stack_slots.push((off, layout.size));
            }
        }
        if let (false, false, true, Some(ty)) = (
            is_mutex,
            is_rec,
            read_before_def.contains(&id),
            local.type_id,
        ) {
            if ctx.layout.default_allocates(ty)? {
                unset_owners.insert(id, ty);
            }
        }
    }

    for &guard_off in frame.mutex_guard_offsets.values() {
        zero_stack_slots.push((guard_off, 8));
    }

    zero_stack_slots.sort_by_key(|&(off, _)| off);
    Ok(ZeroInitNeeds {
        stack_slots: zero_stack_slots,
        promoted_regs: zero_promoted_regs,
        promoted_xmm_regs: zero_promoted_xmm_regs,
        unset_owners,
    })
}

/// Replaces a library routine by a call of its runtime counterpart. A text
/// parameter taken by value is released after the call.
fn emit_std_fast_path_routine(
    fn_name: String,
    fast_path: StdFastPathKind,
    owns_text: bool,
) -> Function {
    let mut b = FnBuilder::new(fn_name.clone());
    b.emit_sub_rsp(24);
    let text = match fast_path {
        StdFastPathKind::StrToInt(_) => RDI,
        StdFastPathKind::SliceToStr(_) => RSI,
    };
    if owns_text {
        b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_base(text, 0, Some(64))),
        );
        b.store_gpr_to_mem(RSP, 0, RAX, 8);
    }
    match fast_path {
        StdFastPathKind::StrToInt(sym) => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(RDI, 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.call_sym(sym);
        }
        StdFastPathKind::SliceToStr(sym) => {
            b.mov_rr(RDX, RDI);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RSI, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(RSI, 8, Some(64))),
            );
            b.call_sym(sym);
        }
    }
    if owns_text {
        b.store_gpr_to_mem(RSP, 8, RAX, 8);
        b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        b.call_sym("fol_rt_str_release");
        b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp(8, Some(64))),
        );
    }
    b.emit_add_rsp(24);
    b.emit0("ret");
    make_asma_function(fn_name, false, b.items)
}

pub fn emit_routine_with_name(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
    fn_name: String,
) -> BackendResult<Function> {
    let routine = ctx.routine(routine_id)?;
    if let Some(pkg_identity) = ctx.routine_package(routine_id) {
        if let Some(fast_path) =
            classify_hosted_std_fast_path(pkg_identity, routine, ctx.workspace.type_table())
        {
            let text = routine
                .params
                .first()
                .and_then(|&id| routine.locals.get(id));
            let owns_text = match text.and_then(|local| local.type_id) {
                Some(ty) => type_needs_drop(ctx, ty)?,
                None => false,
            };
            return Ok(emit_std_fast_path_routine(fn_name, fast_path, owns_text));
        }
    }
    let opt_hints = ctx.opt_hints.routines.get(&routine_id).cloned();
    let mut frame = ctx.layout.frame_layout(routine)?;
    let mutex_panic_sym = if !frame.mutex_guard_offsets.is_empty() {
        Some(ctx.intern_str(b"mutex access requires .lock()"))
    } else {
        None
    };
    let (sender_drops_after, sender_block_entry_drops) =
        compute_sender_last_use_drops(ctx, routine)?;
    let (read_unset, owned) = plan_owned_locals(ctx, routine, &frame)?;
    let mut drops_after = sender_drops_after;
    for (&id, locals) in &owned.ends_after {
        drops_after.entry(id).or_default().extend(locals);
    }
    let mut entry_drops = sender_block_entry_drops;
    for (&id, locals) in &owned.ends_at {
        entry_drops.entry(id).or_default().extend(locals);
    }
    let (known_int_consts, _single_def_consts, read_counts) =
        analyze_routine_consts_and_reads(routine, &frame);
    let elided_const_locals = compute_elided_const_locals(ctx, routine, &frame, &known_int_consts);
    let has_sret = frame.abi.has_sret;
    let regalloc = allocate_routine_registers_with_drops(
        ctx,
        routine,
        &frame,
        has_sret,
        &elided_const_locals,
        opt_hints.as_ref(),
        Some((&drops_after, &entry_drops)),
    )?;
    let mut excluded_from_frame: HashSet<LoweredLocalId> = elided_const_locals.clone();
    excluded_from_frame.extend(regalloc.bindings.keys().copied());
    excluded_from_frame.extend(regalloc.xmm_bindings.keys().copied());
    frame.compact_excluding(routine, &excluded_from_frame)?;

    let ZeroInitNeeds {
        stack_slots: zero_stack_slots,
        promoted_regs: zero_promoted_regs,
        promoted_xmm_regs: zero_promoted_xmm_regs,
        unset_owners,
    } = compute_zero_init_needs(
        ctx,
        routine,
        &frame,
        &regalloc,
        &elided_const_locals,
        &read_unset,
        &owned,
    )?;

    let mut em = RoutineEmitter {
        routine,
        frame,
        regalloc,
        known_int_consts,
        elided_const_locals,
        read_counts,
        b: FnBuilder::new(fn_name.clone()),
        mutex_panic_sym,
        unset_owners,
        emptied: Vec::new(),
        cleanup_off: None,
        owned,
        full: Bits::default(),
        ending: Vec::new(),
        taken: Vec::new(),
        owners: None,
    };
    em.b.straight = ctx.optimizes;

    // Zero only stack slots that may be read or dropped before initialization.
    if !zero_stack_slots.is_empty() && em.frame.frame_size > 0 {
        // Slots that lie close together are zeroed as one.
        let mut spans: Vec<(i64, i64)> = Vec::new();
        for (off, sz) in zero_stack_slots {
            let end = off + sz as i64;
            match spans.last_mut() {
                Some((_, last)) if off <= *last + 16 && !ctx.optimizes => *last = end.max(*last),
                _ => spans.push((off, end)),
            }
        }
        for (off, end) in spans {
            let sz = (end - off) as u64;
            if matches!(sz, 1 | 2 | 4 | 8) {
                em.b.mov_ri(RAX, 0);
                em.b.store_gpr_to_mem(RBP, off, RAX, sz);
            } else {
                em.b.lea_rbp(R10, off);
                em.b.emit_zero_bytes(R10, sz);
            }
        }
    }
    if em.frame.abi.has_sret {
        em.b.mov_rr(R12, RDI);
    }

    // Spill incoming arguments from registers/stack into their local slots or promoted regs.
    let param_pairs: Vec<(LoweredLocalId, _)> = routine
        .params
        .iter()
        .copied()
        .zip(em.frame.abi.params.iter().cloned())
        .collect();

    // 1. Save stack-allocated incoming XMM params before moving promoted XMM params.
    let mut xmm_param_moves: Vec<(u8, u8, u16)> = Vec::new();
    for &(local_id, ref param_abi) in &param_pairs {
        if let ParamLoc::RegXmm(idx) = param_abi.loc {
            let bits = match param_abi.layout.class {
                ValueClass::Float { bits } => bits,
                _ => 64,
            };
            if let Some((dst_xmm, _)) = em.xmm_of(local_id) {
                xmm_param_moves.push((dst_xmm, idx, bits));
            } else {
                let local_off = em.local_off(local_id)?;
                em.b.store_xmm_to_mem(RBP, local_off, idx, bits);
            }
        }
    }
    if !xmm_param_moves.is_empty() {
        emit_xmm_parallel_moves(&mut em.b, &xmm_param_moves, true);
    }

    // 2. Materialize GPR and stack-passed params.
    for (local_id, param_abi) in param_pairs {
        if matches!(param_abi.loc, ParamLoc::RegXmm(_)) {
            continue;
        }
        if em.reg_of(local_id).is_some() {
            match param_abi.loc {
                ParamLoc::None | ParamLoc::RegXmm(_) => {}
                ParamLoc::RegGpr(idx) => {
                    let reg = SYSV_GPR_ARGS[idx as usize];
                    emit_store_local_gpr(&mut em, local_id, reg)?;
                }
                ParamLoc::StackArg(stack_off) => {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rbp(stack_off, Some(64))),
                    );
                    emit_store_local_gpr(&mut em, local_id, RAX)?;
                }
            }
            continue;
        }
        if let Some((dst_xmm, bits)) = em.xmm_of(local_id) {
            if let ParamLoc::StackArg(stack_off) = param_abi.loc {
                em.b.load_xmm_from_mem(dst_xmm, RBP, stack_off, bits);
            }
            continue;
        }
        let local_off = em.local_off(local_id)?;
        match param_abi.loc {
            ParamLoc::None | ParamLoc::RegXmm(_) => {}
            ParamLoc::RegGpr(idx) => {
                let reg = SYSV_GPR_ARGS[idx as usize];
                if param_abi.by_ptr {
                    em.b.lea_rbp(R10, local_off);
                    em.b.emit_copy_bytes(R10, reg, param_abi.layout.size);
                } else {
                    em.b.store_gpr_to_mem(RBP, local_off, reg, param_abi.layout.size);
                }
            }
            ParamLoc::StackArg(stack_off) => {
                if param_abi.by_ptr {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(R11)),
                        Operand::Mem(mem_rbp(stack_off, Some(64))),
                    );
                    em.b.lea_rbp(R10, local_off);
                    em.b.emit_copy_bytes(R10, R11, param_abi.layout.size);
                } else if let ValueClass::Float { bits } = param_abi.layout.class {
                    em.b.load_xmm_from_mem(0, RBP, stack_off, bits);
                    em.b.store_xmm_to_mem(RBP, local_off, 0, bits);
                } else {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rbp(stack_off, Some(64))),
                    );
                    em.b.store_gpr_to_mem(RBP, local_off, RAX, param_abi.layout.size);
                }
            }
        }
    }

    // Initialize non-parameter promoted registers that may be read before definition.
    for reg in zero_promoted_regs {
        em.b.mov_ri(reg, 0);
    }
    for (xreg, bits) in zero_promoted_xmm_regs {
        let xor = if bits == 32 { "xorps" } else { "xorpd" };
        em.b.emit2(
            xor,
            Operand::Reg(reg_xmm(xreg)),
            Operand::Reg(reg_xmm(xreg)),
        );
    }
    if ctx.contained_cleanup && needs_cleanup_record(ctx, &em)? {
        emit_cleanup_enter(&mut em);
    }
    em.emptied = em.unset_owners.keys().copied().collect();
    em.emptied.sort_unstable();
    emit_default_emptied(ctx, &mut em)?;

    if routine.entry_block.0 != 0 {
        let entry_lbl = em.block_label(routine.entry_block);
        em.b.jmp_label(entry_lbl);
    }

    let n_blocks = routine.blocks.len();
    for (b_idx, block) in routine.blocks.iter().enumerate() {
        let next_block = (b_idx + 1 < n_blocks).then_some(LoweredBlockId(b_idx + 1));
        let lbl = em.block_label(block.id);
        em.b.label(lbl);
        em.full = em.owned.full_at(block.id);
        for &lid in entry_drops.get(&block.id).into_iter().flatten() {
            emit_end_local(ctx, &mut em, lid)?;
        }

        let fused_cmp = detect_fused_cmp_branch(ctx, &em, block, &drops_after)?;
        let emit_len = if fused_cmp.is_some() {
            block.instructions.len() - 1
        } else {
            block.instructions.len()
        };

        let mut i_idx = 0usize;
        while i_idx < emit_len {
            if let Some(fused_alu) =
                detect_fused_hoisted_index_alu(ctx, &em, block, i_idx, emit_len, &drops_after)?
            {
                let consumed = fused_alu.consumed;
                let alu_iid = fused_alu.alu_iid;
                em.b.place = ctx.place(routine.place(alu_iid));
                emit_fused_hoisted_index_alu(ctx, &mut em, fused_alu)?;
                for &lid in drops_after.get(&alu_iid).into_iter().flatten() {
                    emit_end_local(ctx, &mut em, lid)?;
                }
                i_idx += consumed;
                continue;
            }
            let instr_id = block.instructions[i_idx];
            let instr = routine.instructions.get(instr_id).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("missing instruction {:?} in '{}'", instr_id, routine.name),
                )
            })?;
            if let (Some(res_id), LoweredInstrKind::Const(_)) = (instr.result, &instr.kind) {
                if em.elided_const_locals.contains(&res_id) {
                    i_idx += 1;
                    continue;
                }
            }
            em.b.place = ctx.place(routine.place(instr_id));
            em.ending = em.owned.takeable(instr);
            emit_instruction(ctx, &mut em, instr)?;
            emit_default_emptied(ctx, &mut em)?;
            em.owned.follow(instr, &mut em.full);
            for &lid in drops_after.get(&instr_id).into_iter().flatten() {
                emit_end_local(ctx, &mut em, lid)?;
            }
            em.taken.clear();
            i_idx += 1;
        }

        // Materialize loop-invariant container data pointers at the end of preheader blocks.
        if let (Some(hoists), Some(hints)) = (
            em.regalloc.preheader_hoists.get(&block.id).cloned(),
            opt_hints.as_ref(),
        ) {
            for (hint_id, dst_reg) in hoists {
                if let Some(hint) = hints.hoisted_ptrs.get(hint_id) {
                    let _ = emit_load_place_base_addr(ctx, &mut em, hint.container, dst_reg)?;
                    if hint.is_heap_vec {
                        em.b.emit2(
                            "mov",
                            Operand::Reg(reg64(dst_reg)),
                            Operand::Mem(mem_base(dst_reg, 0, Some(64))),
                        );
                    }
                }
            }
        }

        if let Some(fused) = fused_cmp {
            emit_fused_cmp_branch(ctx, &mut em, fused, next_block)?;
        } else if let Some(term) = &block.terminator {
            em.ending = em.owned.takeable_at_end(block.id);
            emit_terminator(ctx, &mut em, term, next_block)?;
            em.taken.clear();
        }
    }

    if let Some(record_off) = em.cleanup_off {
        let cleanup = emit_routine_cleanup(ctx, &mut em, record_off)?;
        ctx.text.functions.push(cleanup);
    }

    if ctx.optimizes && em.cleanup_off.is_none() {
        let slots = &em.frame.local_layouts;
        let locals = em.frame.local_offsets.iter();
        let guards = em.frame.mutex_guard_offsets.values();
        let unfinished = Unfinished {
            name: fn_name.clone(),
            items: em.b.items,
            frame_size: em.frame.frame_size,
            locals: locals
                .map(|(id, &off)| (off, slots.get(id).map_or(8, |slot| slot.size)))
                .chain(guards.map(|&off| (off, 8)))
                .collect(),
            notes: em.b.call_notes,
            kinds: em.b.kinds,
            entry: shape_of(&em.frame.abi),
            lent: lent_registers(ctx, &em.frame.abi, |_| Ok(true))?,
            records: lent_registers(ctx, &em.frame.abi, |ty| leads_to_record(ctx, ty))?,
            reaches: lent_memory(ctx, &em.frame.abi)?,
            returns_into: em.frame.abi.has_sret,
            epilogue: em.b.epilogue_label,
        };
        ctx.unfinished.push(unfinished);
        return Ok(make_asma_function(fn_name, false, Vec::new()));
    }
    let is_small = ctx.plan.arch == fol_types::TargetArch::ThumbV7em;
    let items = wrap_body(&fn_name, em.b.items, em.frame.frame_size, is_small);
    Ok(make_asma_function(fn_name, false, items))
}

/// Puts a body into a frame, or into a lean one if it does not use RBP.
pub fn wrap_body(
    name: &str,
    mut items: Vec<FunctionItem>,
    frame_size: u64,
    is_small: bool,
) -> Vec<FunctionItem> {
    let usage = scan_body_usage(&items);
    let mut final_b = FnBuilder::new(name);
    final_b.is_small = is_small;
    if !usage.uses_rbp {
        let mut push_regs = Vec::with_capacity(5);
        for (reg, used) in [
            (RBX, usage.uses_rbx),
            (R12, usage.uses_r12),
            (R13, usage.uses_r13),
            (R14, usage.uses_r14),
            (R15, usage.uses_r15),
        ] {
            if used {
                push_regs.push(reg);
            }
        }
        let stack_pad = if usage.has_calls && push_regs.len() % 2 == 0 {
            8
        } else {
            0
        };
        final_b.emit_lean_prologue(&push_regs, stack_pad);
        final_b.items.append(&mut items);
        final_b.emit_lean_epilogue(&push_regs, stack_pad);
    } else {
        let mut extra_saved = Vec::with_capacity(3);
        for (reg, used) in [
            (R13, usage.uses_r13),
            (R14, usage.uses_r14),
            (R15, usage.uses_r15),
        ] {
            if used {
                extra_saved.push(reg);
            }
        }
        final_b.emit_prologue_with_saved(frame_size, &extra_saved);
        final_b.items.append(&mut items);
        final_b.emit_epilogue_with_saved(frame_size, &extra_saved);
    }
    final_b.items
}

/// Gives the locals that were emptied their default values.
fn emit_default_emptied(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
) -> BackendResult<()> {
    for local in std::mem::take(&mut em.emptied) {
        let off = em.local_off(local)?;
        emit_default_local_at(ctx, em, em.unset_owners[&local], RBP, off)?;
    }
    Ok(())
}

/// Releases what a local holds, if anything, for the last time.
fn emit_end_local(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local: LoweredLocalId,
) -> BackendResult<()> {
    emit_drop_local_slot(ctx, em, local)?;
    if let Some(at) = em.owned.index_of(local) {
        em.full.cut(at);
    }
    Ok(())
}

struct FusedHoistedIndexAlu {
    consumed: usize,
    mid_load: Option<LoweredInstrId>,
    alu_iid: LoweredInstrId,
    op: LoweredBinaryOp,
    signed: bool,
    base_reg: u8,
    index: LoweredLocalId,
    acc_id: LoweredLocalId,
    res_id: LoweredLocalId,
}

fn detect_fused_hoisted_index_alu(
    ctx: &mut ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    block: &fol_lower::LoweredBlock,
    i_idx: usize,
    emit_len: usize,
    sender_drops_after: &HashMap<LoweredInstrId, Vec<LoweredLocalId>>,
) -> BackendResult<Option<FusedHoistedIndexAlu>> {
    if i_idx + 1 >= emit_len {
        return Ok(None);
    }
    let idx_iid = block.instructions[i_idx];
    if sender_drops_after.contains_key(&idx_iid) {
        return Ok(None);
    }
    let Some(idx_instr) = em.routine.instructions.get(idx_iid) else {
        return Ok(None);
    };
    let (Some(elem_id), LoweredInstrKind::IndexAccess { container, index }) =
        (idx_instr.result, &idx_instr.kind)
    else {
        return Ok(None);
    };
    let Some(base_reg) = em.hoisted_ptr_of_instr(idx_iid) else {
        return Ok(None);
    };
    if em.routine.body_result == Some(elem_id)
        || em.read_counts.get(elem_id.0).copied().unwrap_or(0) != 1
        || em.is_mutex_local(elem_id)
        || em.routine.recoverable_error_type(elem_id).is_some()
    {
        return Ok(None);
    }
    let elem_layout = em.local_layout(elem_id)?;
    let ValueClass::Int { bits: 64, signed } = elem_layout.class else {
        return Ok(None);
    };
    let peeled_cont = ctx.peel_owned_and_borrowed(em.local_type(*container)?)?;
    let elem_ty = match ctx.workspace.type_table().get(peeled_cont) {
        Some(
            LoweredType::Array { element_type, .. }
            | LoweredType::Vector { element_type }
            | LoweredType::Sequence { element_type },
        ) => *element_type,
        _ => return Ok(None),
    };
    if ctx.layout.layout_of(elem_ty)?.stride() != 8
        || type_needs_drop(ctx, elem_ty)?
        || type_needs_clone(ctx, elem_ty)?
    {
        return Ok(None);
    }

    let try_match_alu = |alu_pos: usize,
                         mid_load: Option<LoweredInstrId>,
                         consumed: usize,
                         ctx: &mut ModuleContext<'_>|
     -> BackendResult<Option<FusedHoistedIndexAlu>> {
        let alu_iid = block.instructions[alu_pos];
        let Some(alu_instr) = em.routine.instructions.get(alu_iid) else {
            return Ok(None);
        };
        let (
            Some(res_id),
            LoweredInstrKind::BinaryOp {
                op: op @ (LoweredBinaryOp::Add | LoweredBinaryOp::Sub),
                left,
                right,
            },
        ) = (alu_instr.result, &alu_instr.kind)
        else {
            return Ok(None);
        };
        let acc_id = if *right == elem_id && *left != elem_id {
            *left
        } else if *op == LoweredBinaryOp::Add && *left == elem_id && *right != elem_id {
            *right
        } else {
            return Ok(None);
        };
        if em.is_mutex_local(acc_id)
            || em.is_mutex_local(res_id)
            || em.elided_const_locals.contains(&acc_id)
            || em.known_int_const(acc_id).is_some()
            || em.routine.recoverable_error_type(acc_id).is_some()
            || em.routine.recoverable_error_type(res_id).is_some()
        {
            return Ok(None);
        }
        let (_, acc_layout) = hooks::peeled_local_info(ctx, em, acc_id)?;
        if acc_layout.class != (ValueClass::Int { bits: 64, signed }) {
            return Ok(None);
        }
        Ok(Some(FusedHoistedIndexAlu {
            consumed,
            mid_load,
            alu_iid,
            op: *op,
            signed,
            base_reg,
            index: *index,
            acc_id,
            res_id,
        }))
    };

    if let Some(m) = try_match_alu(i_idx + 1, None, 2, ctx)? {
        return Ok(Some(m));
    }

    // Allow one pure scalar LoadLocal between IndexAccess and Add/Sub when it cannot clobber base/index.
    if i_idx + 2 < emit_len && !sender_drops_after.contains_key(&block.instructions[i_idx + 1]) {
        let mid_iid = block.instructions[i_idx + 1];
        if let Some(mid_instr) = em.routine.instructions.get(mid_iid) {
            if let (Some(dst), LoweredInstrKind::LoadLocal { local: src }) =
                (mid_instr.result, &mid_instr.kind)
            {
                let reg_clashes = em
                    .reg_of(dst)
                    .is_some_and(|dr| dr == base_reg || em.reg_of(*index) == Some(dr));
                if !reg_clashes
                    && *src != elem_id
                    && dst != elem_id
                    && dst != *index
                    && dst != *container
                    && !em.is_mutex_local(*src)
                    && !em.is_mutex_local(dst)
                    && em.routine.recoverable_error_type(*src).is_none()
                    && em.routine.recoverable_error_type(dst).is_none()
                {
                    let src_ty = em.local_type(*src)?;
                    let dst_ty = em.local_type(dst)?;
                    let pure_copy = !ctx.is_owned_type(src_ty)?
                        && !ctx.is_borrowed_type(src_ty)?
                        && !ctx.is_owned_type(dst_ty)?
                        && !ctx.is_borrowed_type(dst_ty)?
                        && !type_needs_drop(ctx, src_ty)?
                        && !type_needs_clone(ctx, src_ty)?
                        && !type_needs_drop(ctx, dst_ty)?
                        && !type_needs_clone(ctx, dst_ty)?;
                    if pure_copy {
                        return try_match_alu(i_idx + 2, Some(mid_iid), 3, ctx);
                    }
                }
            }
        }
    }

    Ok(None)
}

fn emit_fused_hoisted_index_alu(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    fused: FusedHoistedIndexAlu,
) -> BackendResult<()> {
    if let Some(mid_iid) = fused.mid_load {
        let mid_instr = em.routine.instructions.get(mid_iid).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "missing fused LoadLocal {:?} in '{}'",
                    mid_iid, em.routine.name
                ),
            )
        })?;
        emit_instruction(ctx, em, mid_instr)?;
    }

    let skip_overflow =
        em.routine.proven_safe_instrs.contains_key(&fused.alu_iid) || !ctx.overflow_checks;
    let mnem = if fused.op == LoweredBinaryOp::Add {
        "add"
    } else {
        "sub"
    };
    let idx_reg = if let Some(r) = em.value_reg_of(fused.index) {
        r
    } else {
        emit_load_scalar_peeled(ctx, em, fused.index, RCX)?;
        RCX
    };
    let mem_op = Operand::Mem(mem_base_index(fused.base_reg, idx_reg, 8, 0, Some(64)));

    if let (Some(dreg), Some(areg)) = (em.value_reg_of(fused.res_id), em.value_reg_of(fused.acc_id))
    {
        if dreg == areg || (dreg != fused.base_reg && dreg != idx_reg) {
            em.b.mov_rr(dreg, areg);
            em.b.emit2(mnem, Operand::Reg(reg64(dreg)), mem_op);
            if !skip_overflow {
                let ok_lbl = em.b.fresh_label("ov_ok");
                em.b.jcc_label(if fused.signed { "jno" } else { "jnc" }, ok_lbl.clone());
                em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                em.b.emit0("ud2");
                em.b.label(ok_lbl);
            }
            return Ok(());
        }
    }

    emit_load_scalar_peeled(ctx, em, fused.acc_id, RAX)?;
    em.b.emit2(mnem, Operand::Reg(reg64(RAX)), mem_op);
    if !skip_overflow {
        let ok_lbl = em.b.fresh_label("ov_ok");
        em.b.jcc_label(if fused.signed { "jno" } else { "jnc" }, ok_lbl.clone());
        em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
        em.b.emit0("ud2");
        em.b.label(ok_lbl);
    }
    emit_store_local_gpr(em, fused.res_id, RAX)
}

struct FusedCmpBranch {
    left: LoweredLocalId,
    right: LoweredLocalId,
    kind: CmpKind,
    signed: bool,
    then_block: LoweredBlockId,
    else_block: LoweredBlockId,
}

fn detect_fused_cmp_branch(
    ctx: &mut ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    block: &fol_lower::LoweredBlock,
    sender_drops_after: &HashMap<LoweredInstrId, Vec<LoweredLocalId>>,
) -> BackendResult<Option<FusedCmpBranch>> {
    let Some(LoweredTerminator::Branch {
        condition,
        then_block,
        else_block,
    }) = block.terminator
    else {
        return Ok(None);
    };
    let Some(&last_iid) = block.instructions.last() else {
        return Ok(None);
    };
    if sender_drops_after.contains_key(&last_iid) {
        return Ok(None);
    }
    let Some(last_instr) = em.routine.instructions.get(last_iid) else {
        return Ok(None);
    };
    if last_instr.result != Some(condition)
        || em.routine.body_result == Some(condition)
        || em.read_counts.get(condition.0).copied().unwrap_or(0) != 1
        || em
            .routine
            .locals
            .get(condition)
            .is_none_or(|l| l.name.is_some())
        || em.is_mutex_local(condition)
        || em.routine.recoverable_error_type(condition).is_some()
    {
        return Ok(None);
    }

    let cmp_parts = match &last_instr.kind {
        LoweredInstrKind::BinaryOp { op, left, right } => {
            let kind = match op {
                LoweredBinaryOp::Eq => Some(CmpKind::Eq),
                LoweredBinaryOp::Ne => Some(CmpKind::Ne),
                LoweredBinaryOp::Lt => Some(CmpKind::Lt),
                LoweredBinaryOp::Le => Some(CmpKind::Le),
                LoweredBinaryOp::Gt => Some(CmpKind::Gt),
                LoweredBinaryOp::Ge => Some(CmpKind::Ge),
                _ => None,
            };
            kind.map(|k| (*left, *right, k))
        }
        LoweredInstrKind::IntrinsicCall { intrinsic, args } if args.len() == 2 => {
            let kind = intrinsic_by_id(*intrinsic).and_then(|e| match e.name {
                "eq" => Some(CmpKind::Eq),
                "nq" => Some(CmpKind::Ne),
                "lt" => Some(CmpKind::Lt),
                "le" => Some(CmpKind::Le),
                "gt" => Some(CmpKind::Gt),
                "ge" => Some(CmpKind::Ge),
                _ => None,
            });
            kind.map(|k| (args[0], args[1], k))
        }
        _ => None,
    };

    let Some((left, right, kind)) = cmp_parts else {
        return Ok(None);
    };
    let (peeled_ty, val_layout) = hooks::peeled_local_info(ctx, em, left)?;
    if ctx.int128_signedness(peeled_ty)?.is_some() {
        return Ok(None);
    }
    let signed = match val_layout.class {
        ValueClass::Int { bits, signed } if bits <= 64 => signed,
        ValueClass::Bool | ValueClass::Char => false,
        _ => return Ok(None),
    };
    Ok(Some(FusedCmpBranch {
        left,
        right,
        kind,
        signed,
        then_block,
        else_block,
    }))
}

fn emit_fused_cmp_branch(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    fused: FusedCmpBranch,
    next_block: Option<LoweredBlockId>,
) -> BackendResult<()> {
    let lhs_reg = if let Some(r) = em.value_reg_of(fused.left) {
        r
    } else {
        emit_load_scalar_peeled(ctx, em, fused.left, RAX)?;
        RAX
    };
    if let Some(imm) = em.known_int_const(fused.right).and_then(fits_cmp_imm) {
        em.b.emit2("cmp", Operand::Reg(reg64(lhs_reg)), Operand::Imm(imm));
    } else if let Some(r) = em.value_reg_of(fused.right) {
        em.b.emit2("cmp", Operand::Reg(reg64(lhs_reg)), Operand::Reg(reg64(r)));
    } else {
        emit_load_scalar_peeled(ctx, em, fused.right, RCX)?;
        em.b.emit2(
            "cmp",
            Operand::Reg(reg64(lhs_reg)),
            Operand::Reg(reg64(RCX)),
        );
    }

    let (jcc_true, jcc_false) = match (fused.kind, fused.signed) {
        (CmpKind::Eq, _) => ("je", "jne"),
        (CmpKind::Ne, _) => ("jne", "je"),
        (CmpKind::Lt, true) => ("jl", "jge"),
        (CmpKind::Le, true) => ("jle", "jg"),
        (CmpKind::Gt, true) => ("jg", "jle"),
        (CmpKind::Ge, true) => ("jge", "jl"),
        (CmpKind::Lt, false) => ("jb", "jae"),
        (CmpKind::Le, false) => ("jbe", "ja"),
        (CmpKind::Gt, false) => ("ja", "jbe"),
        (CmpKind::Ge, false) => ("jae", "jb"),
    };
    let then_lbl = em.block_label(fused.then_block);
    let else_lbl = em.block_label(fused.else_block);
    if next_block == Some(fused.else_block) {
        em.b.jcc_label(jcc_true, then_lbl);
    } else if next_block == Some(fused.then_block) {
        em.b.jcc_label(jcc_false, else_lbl);
    } else {
        em.b.jcc_label(jcc_true, then_lbl);
        em.b.jmp_label(else_lbl);
    }
    Ok(())
}

/// Loads the locked payload pointer of a mutex local into `dst_reg`, trapping if unlocked.
/// Preserves all registers other than `dst_reg` on the non-panicking fast path.
fn emit_load_mutex_guard_ptr(
    em: &mut RoutineEmitter<'_>,
    mutex_id: LoweredLocalId,
    dst_reg: u8,
) -> BackendResult<()> {
    let guard_off = em.mutex_guard_off(mutex_id)?;
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(dst_reg)),
        Operand::Mem(mem_rbp(guard_off, Some(64))),
    );
    em.b.emit2(
        "test",
        Operand::Reg(reg64(dst_reg)),
        Operand::Reg(reg64(dst_reg)),
    );
    let ok_lbl = em.b.fresh_label("mux_g_ok");
    em.b.jcc_label("jnz", ok_lbl.clone());
    if let Some(sym) = em.mutex_panic_sym.clone() {
        em.b.lea_sym(RDI, sym);
        em.b.mov_ri(RSI, 29);
    } else {
        em.b.mov_ri(RDI, 0);
        em.b.mov_ri(RSI, 0);
    }
    em.b.call_sym("fol_rt_panic_msg");
    em.b.emit0("ud2");
    em.b.label(ok_lbl);
    Ok(())
}

/// Checks that a mutex result is locked before its tag is written, so that the
/// caller's slot never pairs a tag with another payload.
fn emit_check_guard_before_tag(
    em: &mut RoutineEmitter<'_>,
    value: Option<LoweredLocalId>,
) -> BackendResult<()> {
    match value {
        Some(id) if em.cleanup_off.is_some() && em.is_mutex_local(id) => {
            emit_load_mutex_guard_ptr(em, id, R11)
        }
        _ => Ok(()),
    }
}

fn emit_unlock_mutex_local(
    em: &mut RoutineEmitter<'_>,
    mutex_id: LoweredLocalId,
) -> BackendResult<()> {
    let handle_off = em.local_off(mutex_id)?;
    let guard_off = em.mutex_guard_off(mutex_id)?;
    let skip_lbl = em.b.fresh_label("mux_ul_sk");
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rbp(guard_off, Some(64))),
    );
    em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
    em.b.jcc_label("jz", skip_lbl.clone());
    em.b.mov_ri(RAX, 0);
    em.b.store_gpr_to_mem(RBP, guard_off, RAX, 8);
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_rbp(handle_off, Some(64))),
    );
    em.b.call_sym("fol_rt_mutex_unlock");
    em.b.label(skip_lbl);
    Ok(())
}

fn emit_load_drop_fn_ptr(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    dst_reg: u8,
) -> BackendResult<()> {
    if type_needs_drop(ctx, type_id)? {
        let drop_sym = ctx.queue_drop_type(type_id)?;
        b.lea_sym(dst_reg, drop_sym);
    } else {
        b.mov_ri(dst_reg, 0);
    }
    Ok(())
}

fn emit_ensure_mutex_handle_initialized(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    mutex_id: LoweredLocalId,
) -> BackendResult<()> {
    let handle_off = em.local_off(mutex_id)?;
    let ok_lbl = em.b.fresh_label("mux_init_ok");
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rbp(handle_off, Some(64))),
    );
    em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
    em.b.jcc_label("jnz", ok_lbl.clone());
    let val_ty = em.local_type(mutex_id)?;
    let val_layout = ctx.layout.layout_of(val_ty)?;
    let staged = if ctx.layout.default_allocates(val_ty)? {
        align_up(val_layout.size, 16)
    } else {
        0
    };
    if staged > 0 {
        em.b.emit_sub_rsp(staged);
        em.b.emit_zero_bytes(RSP, staged);
        emit_default_value_at(ctx, &mut em.b, val_ty, RSP, 0)?;
        em.b.mov_rr(RDX, RSP);
    } else {
        em.b.mov_ri(RDX, 0);
    }
    em.b.mov_ri(RDI, val_layout.size as i64);
    em.b.mov_ri(RSI, val_layout.align.max(1) as i64);
    emit_load_drop_fn_ptr(ctx, &mut em.b, val_ty, RCX)?;
    em.b.call_sym("fol_rt_mutex_new");
    em.b.emit_add_rsp(staged);
    em.b.store_gpr_to_mem(RBP, handle_off, RAX, 8);
    em.b.label(ok_lbl);
    Ok(())
}

fn emit_store_value_into_mutex_local(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    dst_mutex: LoweredLocalId,
    src_val: LoweredLocalId,
) -> BackendResult<()> {
    let dst_off = em.local_off(dst_mutex)?;
    let val_ty = em.local_type(dst_mutex)?;
    let val_layout = ctx.layout.layout_of(val_ty)?;
    let tmp_bytes = align_up(val_layout.size.max(1), 16);
    em.b.emit_sub_rsp(tmp_bytes);
    let _ = emit_load_arg_of_type_addr(ctx, em, src_val, val_ty, R11)?;
    em.b.mov_rr(R10, RSP);
    emit_transfer_local_at(ctx, em, src_val, val_ty, R10, R11)?;

    let replace_lbl = em.b.fresh_label("mux_rep");
    let done_lbl = em.b.fresh_label("mux_st_d");
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rbp(dst_off, Some(64))),
    );
    em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
    em.b.jcc_label("jnz", replace_lbl.clone());

    em.b.mov_ri(RDI, val_layout.size as i64);
    em.b.mov_ri(RSI, val_layout.align.max(1) as i64);
    em.b.mov_rr(RDX, RSP);
    emit_load_drop_fn_ptr(ctx, &mut em.b, val_ty, RCX)?;
    em.b.call_sym("fol_rt_mutex_new");
    em.b.store_gpr_to_mem(RBP, dst_off, RAX, 8);
    em.b.jmp_label(done_lbl.clone());

    em.b.label(replace_lbl);
    em.b.mov_rr(RDI, RAX);
    em.b.mov_rr(RSI, RSP);
    em.b.mov_ri(RDX, val_layout.size as i64);
    em.b.call_sym("fol_rt_mutex_replace");

    em.b.label(done_lbl);
    em.b.emit_add_rsp(tmp_bytes);
    Ok(())
}

fn emit_clone_mutex_local_into_slot(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    dst_mutex: LoweredLocalId,
    src_mutex: LoweredLocalId,
) -> BackendResult<()> {
    emit_ensure_mutex_handle_initialized(ctx, em, src_mutex)?;
    let dst_off = em.local_off(dst_mutex)?;
    let src_off = em.local_off(src_mutex)?;
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_rbp(src_off, Some(64))),
    );
    em.b.call_sym("fol_rt_mutex_clone");
    em.b.emit_sub_rsp(16);
    em.b.store_gpr_to_mem(RSP, 0, RAX, 8);

    emit_unlock_mutex_local(em, dst_mutex)?;
    let skip_drop = em.b.fresh_label("mux_cl_sk");
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_rbp(dst_off, Some(64))),
    );
    em.b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
    em.b.jcc_label("jz", skip_drop.clone());
    em.b.call_sym("fol_rt_mutex_drop");
    em.b.label(skip_drop);

    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(0, Some(64))),
    );
    em.b.store_gpr_to_mem(RBP, dst_off, RAX, 8);
    em.b.emit_add_rsp(16);
    Ok(())
}

/// Computes the address of the underlying value of `local_id`, following `Borrowed` and `Owned`
/// pointers while preserving `Named` record/entry declaration identities. Clobbers ONLY `dst_reg`.
pub fn emit_load_value_addr(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    dst_reg: u8,
) -> BackendResult<LoweredTypeId> {
    let mut ty = em.local_type(local_id)?;
    if em.is_mutex_local(local_id) {
        emit_load_mutex_guard_ptr(em, local_id, dst_reg)?;
    } else if let Some(reg) = em.borrow_reg_of(local_id) {
        em.b.mov_rr(dst_reg, reg);
        ty = ctx.layout.resolve_preserve_decl(ty)?;
        if let Some(LoweredType::Borrowed { inner, .. }) = ctx.workspace.type_table().get(ty) {
            ty = *inner;
        }
    } else {
        let off = em.local_off(local_id)?;
        em.b.lea_rbp(dst_reg, off);
    }
    loop {
        ty = ctx.layout.resolve_preserve_decl(ty)?;
        match ctx.workspace.type_table().get(ty) {
            Some(LoweredType::Borrowed { inner, .. } | LoweredType::Owned { inner }) => {
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(dst_reg)),
                    Operand::Mem(mem_base(dst_reg, 0, Some(64))),
                );
                ty = *inner;
            }
            _ => return Ok(ty),
        }
    }
}

/// Computes the address of `local_id` matching `expected_ty`: dereferences `Borrowed` down to the
/// depth a borrowed `expected_ty` has, or fully otherwise, and dereferences `Owned` only when `expected_ty` itself is not
/// `Owned`. Clobbers ONLY `dst_reg`.
pub(super) fn emit_load_arg_of_type_addr(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    expected_ty: LoweredTypeId,
    dst_reg: u8,
) -> BackendResult<LoweredTypeId> {
    let mut ty = em.local_type(local_id)?;
    let expected_is_owned = ctx.is_owned_type(expected_ty)?;
    let expected_loans = ctx.borrow_depth(expected_ty)?;
    if expected_loans > 0 && ctx.borrow_depth(ty)? == expected_loans {
        if em.is_mutex_local(local_id) {
            emit_load_mutex_guard_ptr(em, local_id, dst_reg)?;
        } else if em.is_promoted(local_id) {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("loan {local_id:?} is stored by value but has no stack slot"),
            ));
        } else {
            let off = em.local_off(local_id)?;
            em.b.lea_rbp(dst_reg, off);
        }
        return Ok(ty);
    }
    if em.is_mutex_local(local_id) {
        emit_load_mutex_guard_ptr(em, local_id, dst_reg)?;
    } else if let Some(reg) = em.borrow_reg_of(local_id) {
        em.b.mov_rr(dst_reg, reg);
        ty = ctx.layout.resolve_preserve_decl(ty)?;
        if let Some(LoweredType::Borrowed { inner, .. }) = ctx.workspace.type_table().get(ty) {
            ty = *inner;
        }
    } else {
        let off = em.local_off(local_id)?;
        em.b.lea_rbp(dst_reg, off);
    }
    loop {
        ty = ctx.layout.resolve_preserve_decl(ty)?;
        if expected_loans > 0 && ctx.borrow_depth(ty)? == expected_loans {
            return Ok(ty);
        }
        match ctx.workspace.type_table().get(ty) {
            Some(LoweredType::Borrowed { inner, .. }) => {
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(dst_reg)),
                    Operand::Mem(mem_base(dst_reg, 0, Some(64))),
                );
                ty = *inner;
            }
            Some(LoweredType::Owned { inner }) if !expected_is_owned => {
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(dst_reg)),
                    Operand::Mem(mem_base(dst_reg, 0, Some(64))),
                );
                ty = *inner;
            }
            _ => return Ok(ty),
        }
    }
}

/// Loads scalar value of `local_id` (peeling `Owned`/`Borrowed`) into `dst_reg`.
/// Clobbers ONLY `R10` and `dst_reg`.
pub fn emit_load_scalar_peeled(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    dst_reg: u8,
) -> BackendResult<TypeLayout> {
    if let Some(reg) = em.value_reg_of(local_id) {
        em.b.mov_rr(dst_reg, reg);
        return em.local_layout(local_id);
    }
    let peeled_ty = emit_load_value_addr(ctx, em, local_id, R10)?;
    let layout = ctx.layout.layout_of(peeled_ty)?;
    em.b.load_from_mem(dst_reg, R10, 0, layout);
    Ok(layout)
}

/// Loads `(ptr, len)` of a `str` (or `vec`/`seq`) local into `(ptr_reg, len_reg)`.
/// Clobbers ONLY `R10`, `ptr_reg`, and `len_reg`.
pub fn emit_load_str_parts(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    ptr_reg: u8,
    len_reg: u8,
) -> BackendResult<()> {
    let _ = emit_load_value_addr(ctx, em, local_id, R10)?;
    if ptr_reg == R10 {
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(len_reg)),
            Operand::Mem(mem_base(R10, 8, Some(64))),
        );
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(ptr_reg)),
            Operand::Mem(mem_base(R10, 0, Some(64))),
        );
    } else {
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(ptr_reg)),
            Operand::Mem(mem_base(R10, 0, Some(64))),
        );
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(len_reg)),
            Operand::Mem(mem_base(R10, 8, Some(64))),
        );
    }
    Ok(())
}

pub fn emit_drop_local_slot(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
) -> BackendResult<()> {
    if em.is_empty_slot(local_id) {
        return Ok(());
    }
    if em.is_mutex_local(local_id) {
        emit_unlock_mutex_local(em, local_id)?;
        let off = em.local_off(local_id)?;
        let skip_lbl = em.b.fresh_label("mux_drp_sk");
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rbp(off, Some(64))),
        );
        em.b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
        em.b.jcc_label("jz", skip_lbl.clone());
        em.b.mov_ri(RAX, 0);
        em.b.store_gpr_to_mem(RBP, off, RAX, 8);
        em.b.call_sym("fol_rt_mutex_drop");
        em.b.label(skip_lbl);
        return Ok(());
    }
    if let Some(err_ty) = em.routine.recoverable_error_type(local_id) {
        let ok_ty = em.routine.locals.get(local_id).and_then(|l| l.type_id);
        let ok_rc = match ok_ty {
            Some(t) => type_needs_drop(ctx, t)?,
            None => false,
        };
        let err_rc = type_needs_drop(ctx, err_ty)?;
        if !ok_rc && !err_rc {
            return Ok(());
        }
        let rec = ctx.layout.recover_layout(ok_ty, err_ty)?;
        let off = em.local_off(local_id)?;
        let err_lbl = em.b.fresh_label("drp_rec_err");
        let done_lbl = em.b.fresh_label("drp_rec_done");
        em.b.emit2("cmp", Operand::Mem(mem_rbp(off, Some(8))), Operand::Imm(0));
        em.b.jcc_label("jne", err_lbl.clone());
        if let Some(ot) = ok_ty {
            if ok_rc {
                em.b.lea_rbp(R10, off + rec.payload_offset as i64);
                emit_drop_value_at(ctx, &mut em.b, ot, R10)?;
            }
        }
        em.b.jmp_label(done_lbl.clone());
        em.b.label(err_lbl);
        if err_rc {
            em.b.lea_rbp(R10, off + rec.payload_offset as i64);
            emit_drop_value_at(ctx, &mut em.b, err_ty, R10)?;
        }
        em.b.label(done_lbl);
        return Ok(());
    }
    let Some(ty) = em.routine.locals.get(local_id).and_then(|l| l.type_id) else {
        return Ok(());
    };
    if type_needs_drop(ctx, ty)? {
        let off = em.local_off(local_id)?;
        em.b.lea_rbp(R10, off);
        emit_drop_value_at(ctx, &mut em.b, ty, R10)?;
    }
    Ok(())
}

fn emit_instruction(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
) -> BackendResult<()> {
    let proven_safe = em.routine.proven_safe_instrs.contains_key(&instr.id);

    match &instr.kind {
        LoweredInstrKind::Const(op) => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            if let LoweredOperand::Local(src_id) = op {
                if res_id == *src_id {
                    return Ok(());
                }
                if em.xmm_of(res_id).is_some() || em.xmm_of(*src_id).is_some() {
                    let bits = match em.local_layout(res_id)?.class {
                        ValueClass::Float { bits } => bits,
                        _ => 64,
                    };
                    if let Some((sxmm, _)) = em.xmm_of(*src_id) {
                        return emit_store_local_xmm(em, res_id, sxmm, bits);
                    }
                    let src_off = em.local_off(*src_id)?;
                    if let Some((dxmm, _)) = em.xmm_of(res_id) {
                        em.b.load_xmm_from_mem(dxmm, RBP, src_off, bits);
                        return Ok(());
                    }
                    em.b.load_xmm_from_mem(0, RBP, src_off, bits);
                    return emit_store_local_xmm(em, res_id, 0, bits);
                }
                if em.reg_of(res_id).is_some() || em.reg_of(*src_id).is_some() {
                    if let Some(sreg) = em.reg_of(*src_id) {
                        return emit_store_local_gpr(em, res_id, sreg);
                    }
                    let src_off = em.local_off(*src_id)?;
                    let src_layout = em.local_layout(*src_id)?;
                    em.b.load_from_mem(RAX, RBP, src_off, src_layout);
                    return emit_store_local_gpr(em, res_id, RAX);
                }
                let dst_is_mutex = em.is_mutex_local(res_id);
                let src_is_mutex = em.is_mutex_local(*src_id);
                if dst_is_mutex && src_is_mutex {
                    return emit_clone_mutex_local_into_slot(ctx, em, res_id, *src_id);
                }
                if dst_is_mutex {
                    return emit_store_value_into_mutex_local(ctx, em, res_id, *src_id);
                }
                let dst_off = em.local_off(res_id)?;
                if src_is_mutex {
                    let res_ty = em.local_type(res_id)?;
                    em.b.lea_rbp(R10, dst_off);
                    emit_load_mutex_guard_ptr(em, *src_id, R11)?;
                    emit_assign_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
                    return Ok(());
                }
                let src_off = em.local_off(*src_id)?;
                if let Some(err_ty) = em.routine.recoverable_error_type(res_id) {
                    let ok_ty = em.routine.locals.get(res_id).and_then(|l| l.type_id);
                    emit_assign_recoverable_local(
                        ctx, em, res_id, ok_ty, err_ty, dst_off, src_off,
                    )?;
                    return Ok(());
                }
                let res_ty = em.local_type(res_id)?;
                return emit_assign_slot(ctx, em, res_id, *src_id, res_ty);
            }
            if let Some((dst_xmm, bits)) = em.xmm_of(res_id) {
                if let LoweredOperand::Float(raw_bits) = op {
                    emit_const_float_into_xmm(&mut em.b, dst_xmm, *raw_bits, bits);
                    return Ok(());
                }
            }
            if let Some(dst_reg) = em.reg_of(res_id) {
                let res_layout = em.local_layout(res_id)?;
                let raw = match op {
                    LoweredOperand::Int(v) => *v as u64 as i64,
                    LoweredOperand::UInt(v) => *v as u64 as i64,
                    LoweredOperand::Bool(v) => i64::from(*v),
                    LoweredOperand::Char(c) => *c as u32 as i64,
                    _ => 0,
                };
                em.b.mov_ri(dst_reg, canonical_const_i64(raw, res_layout));
                return Ok(());
            }
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            if let LoweredOperand::Global(gid) = op {
                let res_ty = em.local_type(res_id)?;
                if type_needs_clone(ctx, res_ty)? {
                    let sym = ModuleContext::global_symbol(*gid);
                    em.b.lea_rbp(R10, res_off);
                    em.b.lea_sym(R11, sym);
                    return emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11);
                }
            }
            let res_layout = em.local_layout(res_id)?;
            emit_store_operand_to_mem(
                ctx,
                &mut em.b,
                op,
                RBP,
                res_off,
                res_layout,
                Some(&em.frame),
            )
        }
        LoweredInstrKind::CloneLocal { local }
            if ctx
                .workspace
                .type_table()
                .moves_on_transfer(em.local_type(*local)?) =>
        {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let type_id = em.local_type(*local)?;
            emit_drop_local_slot(ctx, em, res_id)?;
            em.b.lea_rbp(R10, em.local_off(res_id)?);
            em.b.lea_rbp(R11, em.local_off(*local)?);
            emit_deep_clone_value_at(ctx, &mut em.b, type_id, R10, R11)
        }
        LoweredInstrKind::LoadLocal { local } | LoweredInstrKind::CloneLocal { local } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            if res_id == *local {
                return Ok(());
            }
            let src_is_mutex = em.is_mutex_local(*local);
            let dst_is_mutex = em.is_mutex_local(res_id);
            if src_is_mutex && dst_is_mutex {
                return emit_clone_mutex_local_into_slot(ctx, em, res_id, *local);
            }
            if !src_is_mutex && dst_is_mutex {
                return emit_store_value_into_mutex_local(ctx, em, res_id, *local);
            }
            let dst_ty = em.local_type(res_id)?;
            let src_ty = em.local_type(*local)?;
            let src_is_borrow = ctx.is_borrowed_type(src_ty)?;
            let dst_is_borrow = ctx.is_borrowed_type(dst_ty)?;
            let src_is_owned = ctx.is_owned_type(src_ty)?;
            let dst_is_owned = ctx.is_owned_type(dst_ty)?;

            if !src_is_mutex && (em.xmm_of(res_id).is_some() || em.xmm_of(*local).is_some()) {
                let bits = match em.local_layout(res_id)?.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                if let Some((dxmm, _)) = em.xmm_of(res_id) {
                    emit_load_xmm_peeled(ctx, em, *local, dxmm, bits)?;
                    return Ok(());
                }
                if let Some((sxmm, _)) = em.xmm_of(*local) {
                    return emit_store_local_xmm(em, res_id, sxmm, bits);
                }
            }

            if !src_is_mutex && (em.reg_of(res_id).is_some() || em.reg_of(*local).is_some()) {
                if src_is_borrow && !dst_is_borrow {
                    if em.reg_of(res_id).is_some() {
                        emit_load_scalar_peeled(ctx, em, *local, RAX)?;
                        return emit_store_local_gpr(em, res_id, RAX);
                    }
                    emit_drop_local_slot(ctx, em, res_id)?;
                    let dst_off = em.local_off(res_id)?;
                    let _ = emit_load_arg_of_type_addr(ctx, em, *local, dst_ty, R11)?;
                    em.b.lea_rbp(R10, dst_off);
                    return emit_deep_clone_value_at(ctx, &mut em.b, dst_ty, R10, R11);
                }
                if let Some(sreg) = em.reg_of(*local) {
                    return emit_store_local_gpr(em, res_id, sreg);
                }
                let src_off = em.local_off(*local)?;
                let src_layout = em.local_layout(*local)?;
                em.b.load_from_mem(RAX, RBP, src_off, src_layout);
                return emit_store_local_gpr(em, res_id, RAX);
            }

            emit_drop_local_slot(ctx, em, res_id)?;
            let dst_off = em.local_off(res_id)?;
            if src_is_mutex {
                emit_load_mutex_guard_ptr(em, *local, R11)?;
                em.b.lea_rbp(R10, dst_off);
                emit_deep_clone_value_at(ctx, &mut em.b, dst_ty, R10, R11)?;
                return Ok(());
            }
            let src_off = em.local_off(*local)?;

            if (src_is_borrow && !dst_is_borrow) || (src_is_owned && !dst_is_owned) {
                let _ = emit_load_arg_of_type_addr(ctx, em, *local, dst_ty, R11)?;
                em.b.lea_rbp(R10, dst_off);
                emit_transfer_local_at(ctx, em, *local, dst_ty, R10, R11)?;
            } else {
                em.b.lea_rbp(R10, dst_off);
                em.b.lea_rbp(R11, src_off);
                emit_transfer_local_at(ctx, em, *local, dst_ty, R10, R11)?;
            }
            Ok(())
        }
        LoweredInstrKind::StoreLocal { local, value } => {
            if local == value {
                return Ok(());
            }
            let dst_is_mutex = em.is_mutex_local(*local);
            let src_is_mutex = em.is_mutex_local(*value);
            if dst_is_mutex && src_is_mutex {
                return emit_clone_mutex_local_into_slot(ctx, em, *local, *value);
            }
            if dst_is_mutex {
                return emit_store_value_into_mutex_local(ctx, em, *local, *value);
            }
            let dst_ty = em.routine.locals.get(*local).and_then(|l| l.type_id);
            let src_ty = em.routine.locals.get(*value).and_then(|l| l.type_id);

            let dst_is_mut_borrow = match dst_ty {
                Some(t) => ctx.is_mut_borrowed_type(t)?,
                None => false,
            };
            let src_is_borrow = match src_ty {
                Some(t) => ctx.is_borrowed_type(t)?,
                None => false,
            };

            if dst_is_mut_borrow && !src_is_borrow {
                let val_ty = src_ty.ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "StoreLocal through mutable borrow missing value type",
                    )
                })?;
                if let Some(ptr_reg) = em.borrow_reg_of(*local) {
                    em.b.mov_rr(R10, ptr_reg);
                } else {
                    let dst_off = em.local_off(*local)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(R10)),
                        Operand::Mem(mem_rbp(dst_off, Some(64))),
                    );
                }
                if let Some(val_reg) = em.value_reg_of(*value) {
                    let val_layout = em.local_layout(*value)?;
                    em.b.store_gpr_to_mem(R10, 0, val_reg, val_layout.size);
                    return Ok(());
                }
                if let Some((val_xmm, bits)) = em.xmm_of(*value) {
                    em.b.store_xmm_to_mem(R10, 0, val_xmm, bits);
                    return Ok(());
                }
                if src_is_mutex {
                    emit_load_mutex_guard_ptr(em, *value, R11)?;
                } else {
                    let src_off = em.local_off(*value)?;
                    em.b.lea_rbp(R11, src_off);
                }
                emit_assign_local_at(ctx, em, *value, val_ty, R10, R11)?;
                return Ok(());
            }

            if em.xmm_of(*local).is_some() || em.xmm_of(*value).is_some() {
                let bits = match em.local_layout(*local)?.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                if let Some((vxmm, _)) = em.xmm_of(*value) {
                    return emit_store_local_xmm(em, *local, vxmm, bits);
                }
                let src_off = em.local_off(*value)?;
                if let Some((dxmm, _)) = em.xmm_of(*local) {
                    em.b.load_xmm_from_mem(dxmm, RBP, src_off, bits);
                    return Ok(());
                }
                em.b.load_xmm_from_mem(0, RBP, src_off, bits);
                return emit_store_local_xmm(em, *local, 0, bits);
            }

            if em.reg_of(*local).is_some() || em.reg_of(*value).is_some() {
                if let Some(vreg) = em.reg_of(*value) {
                    return emit_store_local_gpr(em, *local, vreg);
                }
                let src_off = em.local_off(*value)?;
                let src_layout = em.local_layout(*value)?;
                em.b.load_from_mem(RAX, RBP, src_off, src_layout);
                return emit_store_local_gpr(em, *local, RAX);
            }

            let dst_off = em.local_off(*local)?;
            let src_off = em.local_off(*value)?;

            if let Some(err_ty) = em.routine.recoverable_error_type(*local) {
                emit_assign_recoverable_local(ctx, em, *local, dst_ty, err_ty, dst_off, src_off)?;
                return Ok(());
            }

            let val_ty = dst_ty.or(src_ty).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "StoreLocal missing lowered type",
                )
            })?;
            if src_is_mutex {
                em.b.lea_rbp(R10, dst_off);
                emit_load_mutex_guard_ptr(em, *value, R11)?;
                return emit_assign_local_at(ctx, em, *value, val_ty, R10, R11);
            }
            emit_assign_slot(ctx, em, *local, *value, val_ty)
        }
        LoweredInstrKind::DropLocal { local } => {
            emit_drop_local_slot(ctx, em, *local)?;
            if let Some(&type_id) = em.unset_owners.get(local) {
                let size = ctx.layout.layout_of(type_id)?.size;
                em.b.lea_rbp(R10, em.local_off(*local)?);
                em.b.emit_zero_bytes(R10, size);
                em.emptied.push(*local);
            }
            Ok(())
        }
        LoweredInstrKind::LoadGlobal { global } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            let sym = ModuleContext::global_symbol(*global);
            em.b.lea_sym(R11, sym);
            em.b.lea_rbp(R10, res_off);
            emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)
        }
        LoweredInstrKind::StoreGlobal { global, value } => {
            let val_ty = em.local_type(*value)?;
            let sym = ModuleContext::global_symbol(*global);
            em.b.lea_sym(R10, sym);
            let _ = emit_load_arg_of_type_addr(ctx, em, *value, val_ty, R11)?;
            emit_assign_local_at(ctx, em, *value, val_ty, R10, R11)
        }
        LoweredInstrKind::CheckRecoverable { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let op_off = em.local_off(*operand)?;
            let res_off = em.local_off(res_id)?;
            em.b.emit2(
                "cmp",
                Operand::Mem(mem_rbp(op_off, Some(8))),
                Operand::Imm(0),
            );
            em.b.emit1("setne", Operand::Reg(reg8(RAX)));
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 1);
            Ok(())
        }
        LoweredInstrKind::UnwrapRecoverable { operand } => {
            let op_off = em.local_off(*operand)?;
            let ok_ty = em.routine.locals.get(*operand).and_then(|l| l.type_id);
            let err_ty = em.routine.recoverable_error_type(*operand).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "UnwrapRecoverable operand is not a recoverable local",
                )
            })?;
            let rec = ctx.layout.recover_layout(ok_ty, err_ty)?;
            em.b.emit2(
                "cmp",
                Operand::Mem(mem_rbp(op_off, Some(8))),
                Operand::Imm(0),
            );
            let ok_lbl = em.b.fresh_label("unw_rec_ok");
            em.b.jcc_label("je", ok_lbl.clone());
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_unwrap"));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
            if let Some(res_id) = instr.result {
                emit_drop_local_slot(ctx, em, res_id)?;
                if let Some(ot) = ok_ty {
                    if rec.ok_layout.size > 0 {
                        let res_off = em.local_off(res_id)?;
                        em.b.lea_rbp(R10, res_off);
                        em.b.lea_rbp(R11, op_off + rec.payload_offset as i64);
                        emit_unwrap_payload(ctx, em, *operand, ot, rec.ok_layout.size)?;
                    }
                }
            }
            Ok(())
        }
        LoweredInstrKind::ExtractRecoverableError { operand } => {
            let op_off = em.local_off(*operand)?;
            let ok_ty = em.routine.locals.get(*operand).and_then(|l| l.type_id);
            let err_ty = em.routine.recoverable_error_type(*operand).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "ExtractRecoverableError operand is not a recoverable local",
                )
            })?;
            let rec = ctx.layout.recover_layout(ok_ty, err_ty)?;
            em.b.emit2(
                "cmp",
                Operand::Mem(mem_rbp(op_off, Some(8))),
                Operand::Imm(0),
            );
            let err_lbl = em.b.fresh_label("ext_rec_ok");
            em.b.jcc_label("jne", err_lbl.clone());
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_unwrap"));
            em.b.emit0("ud2");
            em.b.label(err_lbl);
            if let Some(res_id) = instr.result {
                emit_drop_local_slot(ctx, em, res_id)?;
                if rec.err_layout.size > 0 {
                    let res_off = em.local_off(res_id)?;
                    em.b.lea_rbp(R10, res_off);
                    em.b.lea_rbp(R11, op_off + rec.payload_offset as i64);
                    emit_unwrap_payload(ctx, em, *operand, err_ty, rec.err_layout.size)?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::OptionalHasValue { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let _ = emit_load_value_addr(ctx, em, *operand, R10)?;
            em.b.emit2(
                "cmp",
                Operand::Mem(mem_base(R10, 0, Some(8))),
                Operand::Imm(0),
            );
            em.b.emit1("setne", Operand::Reg(reg8(RAX)));
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 1);
            Ok(())
        }
        LoweredInstrKind::UnwrapShell { operand } => {
            let op_ty = em.local_type(*operand)?;
            let peeled_ty = emit_load_value_addr(ctx, em, *operand, RBX)?;
            let resolved_shell = ctx.layout.resolve_type_id(peeled_ty)?;
            let (is_error, shell_inner_ty) = match ctx.workspace.type_table().get(resolved_shell) {
                Some(LoweredType::Error { inner }) => (true, *inner),
                Some(LoweredType::Optional { inner }) => (false, Some(*inner)),
                _ => (false, None),
            };
            let shell = ctx.layout.shell_layout(resolved_shell)?;
            em.b.emit2(
                "cmp",
                Operand::Mem(mem_base(RBX, 0, Some(8))),
                Operand::Imm(0),
            );
            let ok_lbl = em.b.fresh_label("unw_sh_ok");
            em.b.jcc_label("jne", ok_lbl.clone());
            em.b.call_sym(ctx.trap_symbol(if is_error {
                "fol_rt_panic_unwrap_err"
            } else {
                "fol_rt_panic_unwrap_opt"
            }));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                let op_is_borrow = ctx.is_borrowed_type(op_ty)?;
                let res_is_borrow = ctx.is_borrowed_type(res_ty)?;
                let payload_is_owned = shell_inner_ty
                    .map(|t| ctx.is_owned_type(t))
                    .transpose()?
                    .unwrap_or(false);
                if op_is_borrow && res_is_borrow {
                    let res_inner_is_owned = match ctx
                        .workspace
                        .type_table()
                        .get(ctx.layout.resolve_type_id(res_ty)?)
                    {
                        Some(LoweredType::Borrowed { inner, .. }) => ctx.is_owned_type(*inner)?,
                        _ => false,
                    };
                    em.b.lea_base(RAX, RBX, shell.payload_offset as i64);
                    if payload_is_owned && !res_inner_is_owned {
                        em.b.emit2(
                            "mov",
                            Operand::Reg(reg64(RAX)),
                            Operand::Mem(mem_base(RAX, 0, Some(64))),
                        );
                    }
                    em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
                } else {
                    // Save shell ptr across potential drop of previous res_id.
                    em.b.emit_sub_rsp(16);
                    em.b.emit2(
                        "mov",
                        Operand::Mem(mem_rsp(0, Some(64))),
                        Operand::Reg(reg64(RBX)),
                    );
                    emit_drop_local_slot(ctx, em, res_id)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RBX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.emit_add_rsp(16);
                    if let Some(pl) = shell.payload_layout {
                        if pl.size > 0 {
                            let res_is_owned = ctx.is_owned_type(res_ty)?;
                            em.b.lea_base(R11, RBX, shell.payload_offset as i64);
                            if payload_is_owned && !res_is_owned {
                                em.b.emit2(
                                    "mov",
                                    Operand::Reg(reg64(R11)),
                                    Operand::Mem(mem_base(R11, 0, Some(64))),
                                );
                            }
                            em.b.lea_rbp(R10, res_off);
                            if resolved_shell == ctx.layout.resolve_type_id(op_ty)?
                                && payload_is_owned == res_is_owned
                            {
                                emit_unwrap_payload(ctx, em, *operand, res_ty, pl.size)?;
                            } else {
                                emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
                            }
                        }
                    }
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructOptional { type_id, value }
        | LoweredInstrKind::ConstructError { type_id, value } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let shell = ctx.layout.shell_layout(*type_id)?;
            em.b.lea_rbp(R10, res_off);
            em.b.emit_zero_bytes(R10, shell.size);
            if let Some(val_id) = value {
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rbp(res_off, Some(8))),
                    Operand::Imm(1),
                );
                if let Some(pl) = shell.payload_layout {
                    if pl.size > 0 {
                        let val_ty = em.local_type(*val_id)?;
                        em.b.lea_rbp(R10, res_off + shell.payload_offset as i64);
                        let _ = emit_load_arg_of_type_addr(ctx, em, *val_id, val_ty, R11)?;
                        emit_transfer_local_at(ctx, em, *val_id, val_ty, R10, R11)?;
                    }
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructOwned { type_id, value } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let resolved = ctx.layout.resolve_type_id(*type_id)?;
            let inner_ty = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Owned { inner }) => *inner,
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("ConstructOwned expected Owned type, got {other:?}"),
                    ));
                }
            };
            let inner_layout = ctx.layout.layout_of(inner_ty)?;
            em.b.mov_ri(RDI, inner_layout.size as i64);
            em.b.mov_ri(RSI, inner_layout.align.max(1) as i64);
            em.b.call_sym("fol_rt_alloc");
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            if inner_layout.size > 0 {
                em.b.mov_rr(R10, RAX);
                let _ = emit_load_arg_of_type_addr(ctx, em, *value, inner_ty, R11)?;
                emit_transfer_local_at(ctx, em, *value, inner_ty, R10, R11)?;
            }
            Ok(())
        }
        LoweredInstrKind::ConsumeOwned { value } => {
            let Some(res_id) = instr.result else {
                emit_drop_local_slot(ctx, em, *value)?;
                return Ok(());
            };
            if res_id == *value {
                return Ok(());
            }
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            let _ = emit_load_arg_of_type_addr(ctx, em, *value, res_ty, R11)?;
            em.b.lea_rbp(R10, res_off);
            emit_transfer_local_at(ctx, em, *value, res_ty, R10, R11)?;
            emit_drop_local_slot(ctx, em, *value)?;
            em.note_emptied(*value);
            Ok(())
        }
        LoweredInstrKind::ConstructRecord { type_id, fields } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let rec = ctx.layout.record_layout(*type_id)?;
            em.b.lea_rbp(R10, res_off);
            em.b.emit_zero_bytes(R10, rec.size);
            for (field_name, val_id) in fields {
                let f = rec.field(field_name).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("record missing field '{field_name}'"),
                    )
                })?;
                if f.layout.size > 0 {
                    em.b.lea_rbp(R10, res_off + f.offset as i64);
                    let _ = emit_load_arg_of_type_addr(ctx, em, *val_id, f.type_id, R11)?;
                    emit_transfer_local_at(ctx, em, *val_id, f.type_id, R10, R11)?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::FieldAccess { base, field } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let base_ty = emit_load_place_base_addr(ctx, em, *base, R11)?;
            let rec = ctx.layout.record_layout(base_ty)?;
            let f = rec.field(field).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("field '{field}' not found on record {:?}", base_ty),
                )
            })?;
            if em.reg_of(res_id).is_some() {
                if f.layout.size > 0 {
                    em.b.load_from_mem(RAX, R11, f.offset as i64, f.layout);
                    emit_store_local_gpr(em, res_id, RAX)?;
                }
                return Ok(());
            }
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            if f.layout.size > 0 {
                let _ = emit_load_place_base_addr(ctx, em, *base, R11)?;
                em.b.lea_base(R11, R11, f.offset as i64);
                em.b.lea_rbp(R10, res_off);
                let base_id = ctx.layout.resolve_type_id(em.local_type(*base)?)?;
                if em.ending.contains(base)
                    && base_id == ctx.layout.resolve_type_id(base_ty)?
                    && type_needs_drop(ctx, f.type_id)?
                {
                    emit_take_value_at(&mut em.b, R10, R11, f.layout.size);
                } else {
                    emit_deep_clone_value_at(ctx, &mut em.b, f.type_id, R10, R11)?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::StoreField {
            base,
            path,
            field,
            value,
        } => {
            let parent_ty =
                resolve_place_addr(ctx, em, *base, path, FinalDeref::All, proven_safe, R10)?;
            let rec = ctx.layout.record_layout(parent_ty)?;
            let f = rec.field(field).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("StoreField missing field '{field}' on {:?}", parent_ty),
                )
            })?;
            if f.layout.size > 0 {
                em.b.lea_base(R10, R10, f.offset as i64);
                let _ = emit_load_arg_of_type_addr(ctx, em, *value, f.type_id, R11)?;
                emit_assign_local_at(ctx, em, *value, f.type_id, R10, R11)?;
            }
            Ok(())
        }
        LoweredInstrKind::ReadPlace { base, path } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            let res_ty = em.local_type(res_id)?;
            let res_is_borrow = ctx.is_borrowed_type(res_ty)?;
            let res_is_owned = ctx.is_owned_type(res_ty)?;
            let final_deref = if res_is_borrow {
                FinalDeref::None
            } else if res_is_owned {
                FinalDeref::BorrowsOnly
            } else {
                FinalDeref::BorrowsAndOwned
            };
            let _ = resolve_place_addr(ctx, em, *base, path, final_deref, proven_safe, R11)?;
            if res_layout.size > 0 {
                em.b.lea_rbp(R10, res_off);
                emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
            }
            Ok(())
        }
        LoweredInstrKind::LengthOfPlace { base, path } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let leaf_ty =
                resolve_place_addr(ctx, em, *base, path, FinalDeref::All, proven_safe, R10)?;
            emit_length_from_addr(ctx, &mut em.b, leaf_ty, R10, RAX)?;
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            Ok(())
        }
        LoweredInstrKind::LengthOf { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let leaf_ty = emit_load_place_base_addr(ctx, em, *operand, R10)?;
            emit_length_from_addr(ctx, &mut em.b, leaf_ty, R10, RAX)?;
            emit_store_local_gpr(em, res_id, RAX)
        }
        LoweredInstrKind::ConstructEntry {
            type_id,
            variant,
            payload,
        } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let entry = ctx.layout.entry_layout(*type_id)?;
            let v = entry.variant(variant).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("entry {:?} missing variant '{variant}'", type_id),
                )
            })?;
            em.b.lea_rbp(R10, res_off);
            em.b.emit_zero_bytes(R10, entry.size);
            em.b.mov_ri(RAX, v.tag);
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            if let (Some(pay_id), Some(pay_ty), Some(pl)) =
                (payload, v.payload_type, v.payload_layout)
            {
                if pl.size > 0 {
                    em.b.lea_rbp(R10, res_off + v.payload_offset as i64);
                    let _ = emit_load_arg_of_type_addr(ctx, em, *pay_id, pay_ty, R11)?;
                    emit_transfer_local_at(ctx, em, *pay_id, pay_ty, R10, R11)?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructLinear {
            kind,
            type_id,
            elements,
        } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let resolved = ctx.layout.resolve_type_id(*type_id)?;
            let elem_ty = match ctx.workspace.type_table().get(resolved) {
                Some(
                    LoweredType::Array { element_type, .. }
                    | LoweredType::Vector { element_type }
                    | LoweredType::Sequence { element_type },
                ) => *element_type,
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("ConstructLinear expected linear type, got {other:?}"),
                    ));
                }
            };
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            let stride = elem_layout.stride();
            match kind {
                LoweredLinearKind::Array => {
                    let arr_layout = ctx.layout.layout_of(resolved)?;
                    em.b.lea_rbp(R10, res_off);
                    em.b.emit_zero_bytes(R10, arr_layout.size);
                    for (idx, &elem_id) in elements.iter().enumerate() {
                        if elem_layout.size > 0 {
                            em.b.lea_rbp(R10, res_off + (idx as u64 * stride) as i64);
                            let _ = emit_load_arg_of_type_addr(ctx, em, elem_id, elem_ty, R11)?;
                            emit_transfer_local_at(ctx, em, elem_id, elem_ty, R10, R11)?;
                        }
                    }
                }
                LoweredLinearKind::Vector | LoweredLinearKind::Sequence => {
                    let count = elements.len() as u64;
                    let align = elem_layout.align.max(1) as i64;
                    if count == 0 {
                        for (at, word) in [(0, align), (8, 0), (16, 0)] {
                            em.b.mov_ri(RAX, word);
                            em.b.store_gpr_to_mem(RBP, res_off + at, RAX, 8);
                        }
                    } else {
                        em.b.mov_ri(RDI, stride as i64);
                        em.b.mov_ri(RSI, align);
                        em.b.mov_ri(RDX, count as i64);
                        em.b.lea_rbp(RCX, res_off);
                        em.b.call_sym("fol_rt_vec_new");
                        em.b.mov_ri(RAX, count as i64);
                        em.b.store_gpr_to_mem(RBP, res_off + 8, RAX, 8);
                        if elem_layout.size > 0 {
                            for (idx, &elem_id) in elements.iter().enumerate() {
                                // Reload data pointer from [rbp + res_off] on each element so
                                // nested calls inside deep_clone cannot clobber RBX.
                                em.b.emit2(
                                    "mov",
                                    Operand::Reg(reg64(R10)),
                                    Operand::Mem(mem_rbp(res_off, Some(64))),
                                );
                                em.b.lea_base(R10, R10, (idx as u64 * stride) as i64);
                                let _ = emit_load_arg_of_type_addr(ctx, em, elem_id, elem_ty, R11)?;
                                emit_transfer_local_at(ctx, em, elem_id, elem_ty, R10, R11)?;
                            }
                        }
                    }
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructSet { type_id, members } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let resolved = ctx.layout.resolve_type_id(*type_id)?;
            let elem_ty = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Set { member_types }) if member_types.len() == 1 => {
                    member_types[0]
                }
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("ConstructSet expected single-member Set type, got {other:?}"),
                    ));
                }
            };
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            let stride = elem_layout.stride();
            let align = elem_layout.align.max(1);
            let ord_sym = ctx.queue_ord_type(elem_ty)?;
            em.b.mov_ri(RDI, stride as i64);
            em.b.mov_ri(RSI, align as i64);
            em.b.lea_sym(RDX, ord_sym);
            em.b.call_sym("fol_rt_set_new");
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);

            let elem_needs_clone = type_needs_clone(ctx, elem_ty)?;
            let elem_needs_drop = type_needs_drop(ctx, elem_ty)?;
            for &member_id in members {
                if elem_needs_drop || elem_needs_clone {
                    let skip_lbl = em.b.fresh_label("cset_dup");
                    if elem_needs_drop {
                        em.b.emit2(
                            "mov",
                            Operand::Reg(reg64(RDI)),
                            Operand::Mem(mem_rbp(res_off, Some(64))),
                        );
                        let _ = emit_load_arg_of_type_addr(ctx, em, member_id, elem_ty, RSI)?;
                        em.b.call_sym("fol_rt_set_contains");
                        em.b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
                        em.b.jcc_label("jnz", skip_lbl.clone());
                    }
                    let tmp_bytes = align_up(elem_layout.size.max(1), 16);
                    em.b.emit_sub_rsp(tmp_bytes);
                    let _ = emit_load_arg_of_type_addr(ctx, em, member_id, elem_ty, R11)?;
                    em.b.mov_rr(R10, RSP);
                    emit_transfer_local_at(ctx, em, member_id, elem_ty, R10, R11)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(res_off, Some(64))),
                    );
                    em.b.mov_rr(RSI, RSP);
                    em.b.call_sym("fol_rt_set_insert");
                    em.b.emit_add_rsp(tmp_bytes);
                    em.b.label(skip_lbl);
                } else {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(res_off, Some(64))),
                    );
                    let _ = emit_load_arg_of_type_addr(ctx, em, member_id, elem_ty, RSI)?;
                    em.b.call_sym("fol_rt_set_insert");
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructMap { type_id, entries } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let resolved = ctx.layout.resolve_type_id(*type_id)?;
            let (key_ty, val_ty) = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Map {
                    key_type,
                    value_type,
                }) => (*key_type, *value_type),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("ConstructMap expected Map type, got {other:?}"),
                    ));
                }
            };
            let key_layout = ctx.layout.layout_of(key_ty)?;
            let val_layout = ctx.layout.layout_of(val_ty)?;
            emit_map_new(ctx, &mut em.b, key_ty, key_layout, val_layout)?;
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);

            let key_drops = type_needs_drop(ctx, key_ty)?;
            let val_drops = type_needs_drop(ctx, val_ty)?;
            let key_needs = type_needs_clone(ctx, key_ty)? || key_drops;
            let val_needs = type_needs_clone(ctx, val_ty)? || val_drops;
            for &(key_id, val_id) in entries {
                if key_needs || val_needs {
                    let k_bytes = align_up(key_layout.size.max(1), 16);
                    let v_bytes = align_up(val_layout.size.max(1), 16);
                    let pay_off = align_up(1, val_layout.align.max(1));
                    let opt_bytes = if key_drops || val_drops {
                        align_up((pay_off + val_layout.size).max(1), 16)
                    } else {
                        0
                    };
                    let stack = k_bytes + v_bytes + opt_bytes;
                    em.b.emit_sub_rsp(stack);
                    let _ = emit_load_arg_of_type_addr(ctx, em, key_id, key_ty, R11)?;
                    em.b.mov_rr(R10, RSP);
                    emit_transfer_local_at(ctx, em, key_id, key_ty, R10, R11)?;
                    let _ = emit_load_arg_of_type_addr(ctx, em, val_id, val_ty, R11)?;
                    em.b.lea_base(R10, RSP, k_bytes as i64);
                    emit_transfer_local_at(ctx, em, val_id, val_ty, R10, R11)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(res_off, Some(64))),
                    );
                    em.b.mov_rr(RSI, RSP);
                    em.b.lea_base(RDX, RSP, k_bytes as i64);
                    if key_drops || val_drops {
                        let opt_off = (k_bytes + v_bytes) as i64;
                        em.b.lea_base(RCX, RSP, opt_off);
                        em.b.mov_ri(R8, pay_off as i64);
                        em.b.call_sym("fol_rt_map_insert_opt");
                        let no_old = em.b.fresh_label("cmap_noold");
                        em.b.emit2(
                            "cmp",
                            Operand::Mem(mem_rsp(opt_off, Some(8))),
                            Operand::Imm(0),
                        );
                        em.b.jcc_label("je", no_old.clone());
                        if key_drops {
                            em.b.mov_rr(R10, RSP);
                            emit_drop_value_at(ctx, &mut em.b, key_ty, R10)?;
                        }
                        if val_drops {
                            em.b.lea_base(R10, RSP, opt_off + pay_off as i64);
                            emit_drop_value_at(ctx, &mut em.b, val_ty, R10)?;
                        }
                        em.b.label(no_old);
                    } else {
                        em.b.call_sym("fol_rt_map_insert");
                    }
                    em.b.emit_add_rsp(stack);
                } else {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(res_off, Some(64))),
                    );
                    let _ = emit_load_arg_of_type_addr(ctx, em, key_id, key_ty, RSI)?;
                    let _ = emit_load_arg_of_type_addr(ctx, em, val_id, val_ty, RDX)?;
                    em.b.call_sym("fol_rt_map_insert");
                }
            }
            Ok(())
        }
        LoweredInstrKind::IndexAccess { container, index } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_layout = em.local_layout(res_id)?;
            let res_ty = em.local_type(res_id)?;
            if let Some(base_reg) = em.hoisted_ptr_of_instr(instr.id) {
                let peeled_cont = ctx.peel_owned_and_borrowed(em.local_type(*container)?)?;
                let elem_ty = match ctx.workspace.type_table().get(peeled_cont) {
                    Some(
                        LoweredType::Array { element_type, .. }
                        | LoweredType::Vector { element_type }
                        | LoweredType::Sequence { element_type },
                    ) => *element_type,
                    other => {
                        return Err(BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("hoisted IndexAccess on non-linear type {other:?}"),
                        ));
                    }
                };
                let stride = ctx.layout.layout_of(elem_ty)?.stride();
                if res_layout.size == 0 {
                    return Ok(());
                }
                let direct_scalar = matches!(stride, 1 | 2 | 4 | 8)
                    && res_layout.size <= 8
                    && !res_layout.is_float()
                    && !res_layout.is_aggregate()
                    && !type_needs_drop(ctx, res_ty)?
                    && !type_needs_clone(ctx, res_ty)?;
                if direct_scalar {
                    let idx_reg = if let Some(r) = em.value_reg_of(*index) {
                        r
                    } else {
                        emit_load_scalar_peeled(ctx, em, *index, RCX)?;
                        RCX
                    };
                    if let Some(dst_reg) = em.reg_of(res_id) {
                        em.b.load_from_mem_indexed(
                            dst_reg,
                            base_reg,
                            idx_reg,
                            stride as u8,
                            res_layout,
                        );
                    } else {
                        let res_off = em.local_off(res_id)?;
                        em.b.load_from_mem_indexed(
                            RAX,
                            base_reg,
                            idx_reg,
                            stride as u8,
                            res_layout,
                        );
                        em.b.store_gpr_to_mem(RBP, res_off, RAX, res_layout.size);
                    }
                    return Ok(());
                }
                if let Some((dst_xmm, bits)) = em.xmm_of(res_id) {
                    if stride == u64::from(bits / 8)
                        && !type_needs_drop(ctx, res_ty)?
                        && !type_needs_clone(ctx, res_ty)?
                    {
                        let idx_reg = if let Some(r) = em.value_reg_of(*index) {
                            r
                        } else {
                            emit_load_scalar_peeled(ctx, em, *index, RCX)?;
                            RCX
                        };
                        em.b.load_xmm_from_mem_indexed(
                            dst_xmm,
                            base_reg,
                            idx_reg,
                            stride as u8,
                            bits,
                        );
                        return Ok(());
                    }
                }
                if !em.is_promoted(res_id) {
                    emit_drop_local_slot(ctx, em, res_id)?;
                }
                emit_hoisted_elem_addr(ctx, em, base_reg, *index, stride, R11)?;
                if let Some((dst_xmm, bits)) = em.xmm_of(res_id) {
                    em.b.load_xmm_from_mem(dst_xmm, R11, 0, bits);
                } else if let Some(dst_reg) = em.reg_of(res_id) {
                    em.b.load_from_mem(dst_reg, R11, 0, res_layout);
                } else {
                    let res_off = em.local_off(res_id)?;
                    em.b.lea_rbp(R10, res_off);
                    emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
                }
                return Ok(());
            }
            if let Some((dst_xmm, bits)) = em.xmm_of(res_id) {
                let container_ty = emit_load_place_base_addr(ctx, em, *container, R10)?;
                let _ = emit_index_step(ctx, em, container_ty, *index, proven_safe, R10)?;
                em.b.load_xmm_from_mem(dst_xmm, R10, 0, bits);
                return Ok(());
            }
            if em.reg_of(res_id).is_some() {
                let container_ty = emit_load_place_base_addr(ctx, em, *container, R10)?;
                let _ = emit_index_step(ctx, em, container_ty, *index, proven_safe, R10)?;
                if res_layout.size > 0 {
                    em.b.load_from_mem(RAX, R10, 0, res_layout);
                    emit_store_local_gpr(em, res_id, RAX)?;
                }
                return Ok(());
            }
            let res_off = em.local_off(res_id)?;
            let peeled_cont = ctx.peel_owned_and_borrowed(em.local_type(*container)?)?;
            let resolved_cont = ctx.layout.resolve_type_id(peeled_cont)?;
            match ctx.workspace.type_table().get(resolved_cont).cloned() {
                Some(LoweredType::Set { member_types }) if member_types.len() == 1 => {
                    let _ = emit_load_place_base_addr(ctx, em, *container, RBX)?;
                    let element_type = member_types[0];
                    let elem_layout = ctx.layout.layout_of(element_type)?;
                    let tmp_bytes = align_up(elem_layout.size.max(1), 16);
                    em.b.emit_sub_rsp(tmp_bytes);
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_base(RBX, 0, Some(64))),
                    );
                    emit_load_scalar_peeled(ctx, em, *index, RSI)?;
                    em.b.mov_rr(RDX, RSP);
                    em.b.call_sym("fol_rt_set_get_at");
                    emit_drop_local_slot(ctx, em, res_id)?;
                    if res_layout.size > 0 {
                        em.b.mov_rr(R11, RSP);
                        em.b.lea_rbp(R10, res_off);
                        emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
                    }
                    em.b.emit_add_rsp(tmp_bytes);
                    return Ok(());
                }
                Some(LoweredType::Map {
                    key_type,
                    value_type,
                }) => {
                    let _ = emit_load_place_base_addr(ctx, em, *container, RBX)?;
                    let val_layout = ctx.layout.layout_of(value_type)?;
                    let tmp_bytes = align_up(val_layout.size.max(1), 16);
                    em.b.emit_sub_rsp(tmp_bytes);
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_base(RBX, 0, Some(64))),
                    );
                    let _ = emit_load_arg_of_type_addr(ctx, em, *index, key_type, RSI)?;
                    em.b.mov_rr(RDX, RSP);
                    em.b.call_sym("fol_rt_map_lookup");
                    emit_drop_local_slot(ctx, em, res_id)?;
                    if res_layout.size > 0 {
                        em.b.mov_rr(R11, RSP);
                        em.b.lea_rbp(R10, res_off);
                        emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
                    }
                    em.b.emit_add_rsp(tmp_bytes);
                    return Ok(());
                }
                Some(LoweredType::Relation { columns }) => {
                    let _ = emit_load_place_base_addr(ctx, em, *container, RBX)?;
                    let row_layout = ctx.layout.relation_row_layout(&columns)?;
                    let tmp_bytes = align_up(row_layout.size.max(1), 16);
                    em.b.emit_sub_rsp(tmp_bytes);
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_base(RBX, 0, Some(64))),
                    );
                    emit_load_scalar_peeled(ctx, em, *index, RSI)?;
                    em.b.mov_rr(RDX, RSP);
                    em.b.call_sym("fol_rt_rel_get_at");
                    emit_drop_local_slot(ctx, em, res_id)?;
                    if columns.is_empty() {
                    } else if columns.len() == 1 {
                        if res_layout.size > 0 {
                            em.b.mov_rr(R11, RSP);
                            em.b.lea_rbp(R10, res_off);
                            em.b.emit_copy_bytes(R10, R11, res_layout.size);
                        }
                    } else {
                        let rec_layout = ctx.layout.record_layout(res_ty)?;
                        if rec_layout.size > 0 {
                            em.b.lea_rbp(R10, res_off);
                            em.b.emit_zero_bytes(R10, rec_layout.size);
                        }
                        for (col_idx, &col_layout) in row_layout.col_layouts.iter().enumerate() {
                            let field_name = format!("c{col_idx}");
                            let field = rec_layout.field(&field_name).ok_or_else(|| {
                                BackendError::new(
                                    BackendErrorKind::InvalidInput,
                                    format!(
                                        "relation row record missing positional field '{field_name}'"
                                    ),
                                )
                            })?;
                            em.b.lea_base(R11, RSP, row_layout.offsets[col_idx] as i64);
                            em.b.lea_rbp(R10, res_off + field.offset as i64);
                            em.b.emit_copy_bytes(R10, R11, col_layout.size);
                        }
                    }
                    em.b.emit_add_rsp(tmp_bytes);
                    return Ok(());
                }
                _ => {}
            }
            emit_drop_local_slot(ctx, em, res_id)?;
            let container_ty = emit_load_place_base_addr(ctx, em, *container, R10)?;
            let _ = emit_index_step(ctx, em, container_ty, *index, proven_safe, R10)?;
            if res_layout.size > 0 {
                em.b.mov_rr(R11, R10);
                em.b.lea_rbp(R10, res_off);
                emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
            }
            Ok(())
        }
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            if path.is_empty() {
                if let Some(base_reg) = em.hoisted_ptr_of_instr(instr.id) {
                    let peeled_cont = ctx.peel_owned_and_borrowed(em.local_type(*base)?)?;
                    let elem_ty = match ctx.workspace.type_table().get(peeled_cont) {
                        Some(
                            LoweredType::Array { element_type, .. }
                            | LoweredType::Vector { element_type }
                            | LoweredType::Sequence { element_type },
                        ) => *element_type,
                        other => {
                            return Err(BackendError::new(
                                BackendErrorKind::InvalidInput,
                                format!("hoisted StoreIndex on non-linear type {other:?}"),
                            ));
                        }
                    };
                    let elem_layout = ctx.layout.layout_of(elem_ty)?;
                    let stride = elem_layout.stride();
                    if elem_layout.size == 0 {
                        return Ok(());
                    }
                    let direct_scalar = matches!(stride, 1 | 2 | 4 | 8)
                        && elem_layout.size <= 8
                        && !elem_layout.is_float()
                        && !elem_layout.is_aggregate()
                        && !type_needs_drop(ctx, elem_ty)?
                        && !type_needs_clone(ctx, elem_ty)?;
                    if direct_scalar {
                        let idx_reg = if let Some(r) = em.value_reg_of(*index) {
                            r
                        } else {
                            emit_load_scalar_peeled(ctx, em, *index, RCX)?;
                            RCX
                        };
                        let val_reg = if let Some(r) = em.value_reg_of(*value) {
                            r
                        } else {
                            emit_load_scalar_peeled(ctx, em, *value, RAX)?;
                            RAX
                        };
                        em.b.store_gpr_to_mem_indexed(
                            base_reg,
                            idx_reg,
                            stride as u8,
                            val_reg,
                            elem_layout.size,
                        );
                        return Ok(());
                    }
                    if let Some((val_xmm, bits)) = em.xmm_of(*value) {
                        if stride == u64::from(bits / 8)
                            && !type_needs_drop(ctx, elem_ty)?
                            && !type_needs_clone(ctx, elem_ty)?
                        {
                            let idx_reg = if let Some(r) = em.value_reg_of(*index) {
                                r
                            } else {
                                emit_load_scalar_peeled(ctx, em, *index, RCX)?;
                                RCX
                            };
                            em.b.store_xmm_to_mem_indexed(
                                base_reg,
                                idx_reg,
                                stride as u8,
                                val_xmm,
                                bits,
                            );
                            return Ok(());
                        }
                    }
                    emit_hoisted_elem_addr(ctx, em, base_reg, *index, stride, R10)?;
                    if let Some((val_xmm, bits)) = em.xmm_of(*value) {
                        em.b.store_xmm_to_mem(R10, 0, val_xmm, bits);
                        return Ok(());
                    }
                    let _ = emit_load_arg_of_type_addr(ctx, em, *value, elem_ty, R11)?;
                    emit_assign_local_at(ctx, em, *value, elem_ty, R10, R11)?;
                    return Ok(());
                }
            }
            let container_ty =
                resolve_place_addr(ctx, em, *base, path, FinalDeref::All, proven_safe, R10)?;
            let elem_ty = emit_index_step(ctx, em, container_ty, *index, proven_safe, R10)?;
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            if elem_layout.size > 0 {
                if let Some((val_xmm, bits)) = em.xmm_of(*value) {
                    em.b.store_xmm_to_mem(R10, 0, val_xmm, bits);
                } else if let Some(vreg) = em.value_reg_of(*value) {
                    em.b.store_gpr_to_mem(R10, 0, vreg, elem_layout.size);
                } else {
                    let _ = emit_load_arg_of_type_addr(ctx, em, *value, elem_ty, R11)?;
                    emit_assign_local_at(ctx, em, *value, elem_ty, R10, R11)?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::SliceAccess {
            container,
            start,
            end,
        } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            let container_ty = emit_load_place_base_addr(ctx, em, *container, RBX)?;
            let resolved_cont = ctx.layout.resolve_type_id(container_ty)?;
            let (elem_ty, array_len) = match ctx.workspace.type_table().get(resolved_cont) {
                Some(
                    LoweredType::Vector { element_type } | LoweredType::Sequence { element_type },
                ) => (*element_type, None),
                Some(LoweredType::Array {
                    element_type,
                    size: Some(n),
                }) => (*element_type, Some(*n as u64)),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("SliceAccess expected array/vector/sequence, got {other:?}"),
                    ));
                }
            };
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            // Stage the sliced FolCVec on the stack before dropping res_id so self-aliasing is safe.
            let (stack, out_off): (u64, i64) = if array_len.is_some() {
                (64, 32)
            } else {
                (32, 0)
            };
            em.b.emit_sub_rsp(stack);
            if let Some(n) = array_len {
                em.b.store_gpr_to_mem(RSP, 0, RBX, 8);
                em.b.mov_ri(RAX, n as i64);
                em.b.store_gpr_to_mem(RSP, 8, RAX, 8);
                em.b.store_gpr_to_mem(RSP, 16, RAX, 8);
                em.b.mov_rr(RDI, RSP);
            } else {
                em.b.mov_rr(RDI, RBX);
            }
            emit_load_scalar_peeled(ctx, em, *start, RSI)?;
            emit_load_scalar_peeled(ctx, em, *end, RDX)?;
            em.b.mov_ri(RCX, elem_layout.stride() as i64);
            em.b.mov_ri(R8, elem_layout.align.max(1) as i64);
            em.b.lea_base(R9, RSP, out_off);
            em.b.call_sym("fol_rt_vec_slice");

            if type_needs_clone(ctx, elem_ty)? {
                em.b.lea_base(R10, RSP, out_off);
                emit_deep_clone_vec_elements_in_place(ctx, &mut em.b, R10, elem_ty)?;
            } else if type_needs_drop(ctx, elem_ty)? {
                em.b.lea_base(R10, RSP, out_off);
                emit_rc_inc_value_at(ctx, &mut em.b, res_ty, R10)?;
            }

            emit_drop_local_slot(ctx, em, res_id)?;
            em.b.lea_rbp(R10, res_off);
            em.b.lea_base(R11, RSP, out_off);
            em.b.emit_copy_bytes(R10, R11, 24);
            em.b.emit_add_rsp(stack);
            Ok(())
        }
        LoweredInstrKind::ContainerMutate {
            base,
            path,
            op,
            args,
        } => emit_container_mutate(ctx, em, instr, *base, path, *op, args, proven_safe),
        LoweredInstrKind::ConstructBorrow { owner, path, .. } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            let (res_inner_is_borrow, res_inner_is_owned) = match ctx
                .workspace
                .type_table()
                .get(ctx.layout.resolve_type_id(res_ty)?)
            {
                Some(LoweredType::Borrowed { inner, .. }) => {
                    (ctx.is_borrowed_type(*inner)?, ctx.is_owned_type(*inner)?)
                }
                _ => (false, false),
            };
            let final_deref = if res_inner_is_borrow {
                FinalDeref::None
            } else if res_inner_is_owned {
                FinalDeref::BorrowsOnly
            } else {
                FinalDeref::BorrowsAndOwned
            };
            let _ = resolve_place_addr(ctx, em, *owner, path, final_deref, proven_safe, RAX)?;
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            Ok(())
        }
        LoweredInstrKind::ReadBorrow { borrow } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            let bor_off = em.local_off(*borrow)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rbp(bor_off, Some(64))),
            );
            em.b.lea_rbp(R10, res_off);
            emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)
        }
        LoweredInstrKind::GiveBackBorrow { .. } => Ok(()),
        LoweredInstrKind::ConstructPointer {
            value,
            shared,
            type_id,
        } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let resolved = ctx.layout.resolve_type_id(*type_id)?;
            let (target_ty, is_sync) = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Pointer { target, sync, .. }) => (*target, *sync),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("ConstructPointer expected Pointer type, got {other:?}"),
                    ));
                }
            };
            let target_layout = ctx.layout.layout_of(target_ty)?;
            em.b.mov_ri(RDI, target_layout.size as i64);
            em.b.mov_ri(RSI, target_layout.align.max(1) as i64);
            em.b.call_sym(if *shared && is_sync {
                "fol_rt_arc_new"
            } else if *shared {
                "fol_rt_rc_new"
            } else {
                "fol_rt_alloc"
            });
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            if target_layout.size > 0 {
                em.b.mov_rr(R10, RAX);
                let _ = emit_load_arg_of_type_addr(ctx, em, *value, target_ty, R11)?;
                emit_transfer_local_at(ctx, em, *value, target_ty, R10, R11)?;
            }
            Ok(())
        }
        LoweredInstrKind::WeakDowngrade { pointer, type_id } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let is_sync = matches!(
                ctx.workspace
                    .type_table()
                    .get(ctx.layout.resolve_type_id(*type_id)?),
                Some(LoweredType::Pointer { sync: true, .. })
            );
            emit_load_scalar_peeled(ctx, em, *pointer, RDI)?;
            em.b.call_sym(if is_sync {
                "fol_rt_arc_weak_downgrade"
            } else {
                "fol_rt_rc_weak_downgrade"
            });
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            Ok(())
        }
        LoweredInstrKind::WeakUpgrade { pointer, .. } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            let shell = ctx.layout.shell_layout(res_ty)?;
            let ptr_ty = ctx.peel_owned_and_borrowed(em.local_type(*pointer)?)?;
            let is_sync = matches!(
                ctx.workspace.type_table().get(ptr_ty),
                Some(LoweredType::Pointer { sync: true, .. })
            );
            emit_load_scalar_peeled(ctx, em, *pointer, RDI)?;
            em.b.call_sym(if is_sync {
                "fol_rt_arc_weak_upgrade"
            } else {
                "fol_rt_rc_weak_upgrade"
            });
            em.b.store_gpr_to_mem(RBP, res_off + shell.payload_offset as i64, RAX, 8);
            em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            em.b.emit1("setne", Operand::Reg(reg8(RCX)));
            em.b.store_gpr_to_mem(RBP, res_off, RCX, 1);
            Ok(())
        }
        LoweredInstrKind::DerefPointer { pointer, .. } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            emit_load_scalar_peeled(ctx, em, *pointer, R11)?;
            em.b.lea_rbp(R10, res_off);
            if em.owned.emptied_pointers.contains(&instr.id) && type_needs_drop(ctx, res_ty)? {
                let size = ctx.layout.layout_of(res_ty)?.size;
                emit_take_value_at(&mut em.b, R10, R11, size);
                return Ok(());
            }
            emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)
        }
        LoweredInstrKind::StoreDeref { pointer, value } => {
            let val_ty = em.local_type(*value)?;
            emit_load_scalar_peeled(ctx, em, *pointer, R10)?;
            let _ = emit_load_arg_of_type_addr(ctx, em, *value, val_ty, R11)?;
            emit_assign_local_at(ctx, em, *value, val_ty, R10, R11)
        }
        LoweredInstrKind::FinalizeEach {
            container,
            start,
            callee,
            secondary_callee,
            form,
        } => emit_finalize_each(
            ctx,
            em,
            *container,
            *start,
            *callee,
            *secondary_callee,
            *form,
        ),
        LoweredInstrKind::TypeNameOf { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let op_ty = em.local_type(*operand)?;
            // A type alias keeps its own name in .type_name.
            let peeled = ctx.peel_owned_and_borrowed_preserve_named(op_ty);
            let spelling = ctx.workspace.type_table().render_type(peeled);
            let sym = ctx.intern_str(spelling.as_bytes());
            em.b.lea_sym(RAX, sym);
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.mov_ri(RAX, spelling.len() as i64);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RAX, 8);
            Ok(())
        }
        LoweredInstrKind::SizeOfValue { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let op_ty = em.local_type(*operand)?;
            let peeled = ctx.peel_owned_and_borrowed(op_ty)?;
            let layout = ctx.layout.layout_of(peeled)?;
            em.b.mov_ri(RAX, layout.size as i64);
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            Ok(())
        }
        LoweredInstrKind::Cast {
            operand,
            target_type,
        } => emit_cast(ctx, em, instr.result, *operand, *target_type),
        LoweredInstrKind::BinaryOp { op, left, right } => {
            emit_binary_op(ctx, em, instr.result, *op, *left, *right, proven_safe)
        }
        LoweredInstrKind::UnaryOp { op, operand } => {
            emit_unary_op(ctx, em, instr.result, *op, *operand, proven_safe)
        }
        LoweredInstrKind::Call { callee, args, .. } => {
            emit_direct_call(ctx, em, instr.result, *callee, args)
        }
        LoweredInstrKind::RoutineRef { routine } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            ctx.routine_thunks.insert(*routine);
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let thunk_sym = ModuleContext::routine_thunk_symbol(*routine);
            em.b.lea_sym(RAX, thunk_sym);
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.mov_ri(RAX, 0);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RAX, 8);
            Ok(())
        }
        LoweredInstrKind::ClosureRef { routine, env } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            ctx.closure_thunks.insert((*routine, env.len()));
            let res_off = em.local_off(res_id)?;
            let target_routine = ctx.routine(*routine)?;
            let sig_id = target_routine.signature.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("closure target '{}' missing signature", target_routine.name),
                )
            })?;
            let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
            let env_types = match ctx.workspace.type_table().get(resolved_sig) {
                Some(LoweredType::Routine(sig)) => sig.params[..env.len()].to_vec(),
                _ => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "closure target signature is not a routine",
                    ));
                }
            };
            let (env_size, env_align, field_offsets) = ctx.env_struct_layout(&env_types)?;
            const MOST_CAPTURED: u64 = 40;
            if ctx.is_small() && env_size > MOST_CAPTURED {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    format!(
                        "a routine captures {} bytes and has room for 32",
                        env_size - 8
                    ),
                ));
            }
            emit_drop_local_slot(ctx, em, res_id)?;
            if env_types.is_empty() {
                em.b.mov_ri(RAX, 0);
            } else {
                em.b.mov_ri(RDI, env_size as i64);
                em.b.mov_ri(RSI, env_align.max(1) as i64);
                em.b.call_sym("fol_rt_arc_new");
                em.b.store_gpr_to_mem(RBP, res_off + 8, RAX, 8);
                let mut owns_captures = false;
                for &cap_ty in &env_types {
                    owns_captures |= type_needs_drop(ctx, cap_ty)?;
                }
                if owns_captures {
                    let drop_sym = ModuleContext::closure_drop_symbol(*routine, env.len());
                    em.b.lea_sym(RCX, drop_sym);
                } else {
                    em.b.mov_ri(RCX, 0);
                }
                em.b.store_gpr_to_mem(RAX, 0, RCX, 8);
                for ((&cap_local, &cap_ty), (off, layout)) in
                    env.iter().zip(env_types.iter()).zip(field_offsets.iter())
                {
                    if layout.size > 0 {
                        // Reload env ptr from [rbp + res_off + 8] so deep_clone never clobbers it.
                        em.b.emit2(
                            "mov",
                            Operand::Reg(reg64(R10)),
                            Operand::Mem(mem_rbp(res_off + 8, Some(64))),
                        );
                        em.b.lea_base(R10, R10, *off as i64);
                        let _ = emit_load_arg_of_type_addr(ctx, em, cap_local, cap_ty, R11)?;
                        emit_transfer_local_at(ctx, em, cap_local, cap_ty, R10, R11)?;
                    }
                }
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(res_off + 8, Some(64))),
                );
            }
            em.b.store_gpr_to_mem(RBP, res_off + 8, RAX, 8);
            let thunk_sym = ModuleContext::closure_thunk_symbol(*routine, env.len());
            em.b.lea_sym(RAX, thunk_sym);
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            Ok(())
        }
        LoweredInstrKind::CallIndirect { callee, args, .. } => {
            emit_indirect_call(ctx, em, instr.result, *callee, args)
        }
        LoweredInstrKind::SpawnCall {
            callee,
            args,
            detached,
        } => emit_spawn_call(ctx, em, *callee, args, *detached),
        LoweredInstrKind::AsyncCall { callee, args, .. } => {
            emit_async_call(ctx, em, instr.result, *callee, args)
        }
        LoweredInstrKind::AwaitEventual {
            eventual,
            error_type,
        } => emit_await_eventual(ctx, em, instr.result, *eventual, *error_type),
        LoweredInstrKind::InitChannel { channel } => emit_init_channel(ctx, em, *channel),
        LoweredInstrKind::ChannelSender { channel } => {
            emit_channel_sender(ctx, em, instr.result, *channel)
        }
        LoweredInstrKind::ChannelReceiver { channel } => {
            emit_channel_receiver(ctx, em, instr.result, *channel)
        }
        LoweredInstrKind::ChannelSend { channel, value } => {
            emit_channel_send(ctx, em, instr.result, *channel, *value)
        }
        LoweredInstrKind::ChannelReceiveOptional { channel } => {
            emit_channel_receive(ctx, em, instr.result, *channel, false)
        }
        LoweredInstrKind::ChannelTryReceive { channel } => {
            emit_channel_receive(ctx, em, instr.result, *channel, true)
        }
        LoweredInstrKind::ChannelIsClosed { channel } => {
            emit_channel_is_closed(ctx, em, instr.result, *channel)
        }
        LoweredInstrKind::ProcessorYield => {
            em.b.call_sym("fol_rt_yield");
            Ok(())
        }
        LoweredInstrKind::MutexLock { mutex } => {
            emit_ensure_mutex_handle_initialized(ctx, em, *mutex)?;
            let handle_off = em.local_off(*mutex)?;
            let guard_off = em.mutex_guard_off(*mutex)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(handle_off, Some(64))),
            );
            em.b.call_sym("fol_rt_mutex_lock");
            em.b.store_gpr_to_mem(RBP, guard_off, RAX, 8);
            Ok(())
        }
        LoweredInstrKind::MutexUnlock { mutex } => emit_unlock_mutex_local(em, *mutex),
        LoweredInstrKind::StoreMutexValue { mutex, value } => {
            let val_ty = em.local_type(*mutex)?;
            let val_off = em.local_off(*value)?;
            emit_load_mutex_guard_ptr(em, *mutex, R10)?;
            if em.is_mutex_local(*value) {
                emit_load_mutex_guard_ptr(em, *value, R11)?;
            } else {
                em.b.lea_rbp(R11, val_off);
            }
            emit_assign_local_at(ctx, em, *value, val_ty, R10, R11)
        }
        LoweredInstrKind::ConstructRelation { type_id, tuples } => {
            emit_construct_relation(ctx, em, instr, *type_id, tuples)
        }
        LoweredInstrKind::RelationOp {
            base,
            field,
            op,
            values,
        } => emit_relation_op(
            ctx,
            em,
            instr,
            *base,
            field.as_deref(),
            *op,
            values,
            proven_safe,
        ),
        LoweredInstrKind::Query(q) => emit_query(ctx, em, instr, q),
        LoweredInstrKind::ForeignCall(fc) => super::foreign::emit_foreign_call(ctx, em, instr, fc),
        LoweredInstrKind::IntrinsicCall { intrinsic, args } => {
            hooks::emit_intrinsic_call(ctx, em, instr, *intrinsic, args)
        }
        LoweredInstrKind::RuntimeHook {
            intrinsic, args, ..
        } => hooks::emit_runtime_hook(ctx, em, instr, *intrinsic, args),
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("instruction {:?} is unsupported", other),
        )),
    }
}

fn emit_terminator(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    terminator: &LoweredTerminator,
    next_block: Option<LoweredBlockId>,
) -> BackendResult<()> {
    match terminator {
        LoweredTerminator::Jump { target } => {
            if next_block != Some(*target) {
                let lbl = em.block_label(*target);
                em.b.jmp_label(lbl);
            }
            Ok(())
        }
        LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        } => {
            emit_load_scalar_peeled(ctx, em, *condition, RAX)?;
            em.b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
            let then_lbl = em.block_label(*then_block);
            let else_lbl = em.block_label(*else_block);
            if next_block == Some(*else_block) {
                em.b.jcc_label("jnz", then_lbl);
            } else if next_block == Some(*then_block) {
                em.b.jcc_label("jz", else_lbl);
            } else {
                em.b.jcc_label("jnz", then_lbl);
                em.b.jmp_label(else_lbl);
            }
            Ok(())
        }
        LoweredTerminator::Switch {
            scrutinee,
            cases,
            default,
        } => emit_switch_terminator(ctx, em, *scrutinee, cases, *default),
        LoweredTerminator::Return { value } => {
            if let Some(rec) = &em.frame.abi.recover_layout.clone() {
                emit_check_guard_before_tag(em, *value)?;
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_base(R12, 0, Some(8))),
                    Operand::Imm(0),
                );
                if let Some(val_id) = value {
                    if rec.ok_layout.size > 0 {
                        let val_ty = em.local_type(*val_id)?;
                        em.b.lea_base(R10, R12, rec.payload_offset as i64);
                        if em.is_mutex_local(*val_id) {
                            emit_load_mutex_guard_ptr(em, *val_id, R11)?;
                        } else {
                            let val_off = em.local_off(*val_id)?;
                            em.b.lea_rbp(R11, val_off);
                        }
                        emit_transfer_local_at(ctx, em, *val_id, val_ty, R10, R11)?;
                    }
                }
            } else if let Some(val_id) = value {
                let val_ty = em.local_type(*val_id)?;
                let val_is_mutex = em.is_mutex_local(*val_id);
                match em.frame.abi.return_loc {
                    ReturnLoc::Void => {}
                    ReturnLoc::GprRax => {
                        if let Some(reg) = em.reg_of(*val_id) {
                            em.b.mov_rr(RAX, reg);
                        } else if val_is_mutex {
                            emit_load_mutex_guard_ptr(em, *val_id, R11)?;
                            if type_needs_clone(ctx, val_ty)? {
                                em.b.emit_sub_rsp(16);
                                em.b.mov_rr(R10, RSP);
                                emit_deep_clone_value_at(ctx, &mut em.b, val_ty, R10, R11)?;
                                em.b.emit2(
                                    "mov",
                                    Operand::Reg(reg64(RAX)),
                                    Operand::Mem(mem_rsp(0, Some(64))),
                                );
                                em.b.emit_add_rsp(16);
                            } else {
                                if type_needs_drop(ctx, val_ty)? {
                                    em.b.emit_sub_rsp(16);
                                    em.b.store_gpr_to_mem(RSP, 0, R11, 8);
                                    em.b.mov_rr(R10, R11);
                                    emit_rc_inc_value_at(ctx, &mut em.b, val_ty, R10)?;
                                    em.b.emit2(
                                        "mov",
                                        Operand::Reg(reg64(R11)),
                                        Operand::Mem(mem_rsp(0, Some(64))),
                                    );
                                    em.b.emit_add_rsp(16);
                                }
                                em.b.load_from_mem(RAX, R11, 0, em.frame.abi.return_layout);
                            }
                        } else if type_needs_clone(ctx, val_ty)? {
                            let val_off = em.local_off(*val_id)?;
                            em.b.emit_sub_rsp(16);
                            em.b.mov_rr(R10, RSP);
                            em.b.lea_rbp(R11, val_off);
                            emit_transfer_local_at(ctx, em, *val_id, val_ty, R10, R11)?;
                            em.b.emit2(
                                "mov",
                                Operand::Reg(reg64(RAX)),
                                Operand::Mem(mem_rsp(0, Some(64))),
                            );
                            em.b.emit_add_rsp(16);
                        } else {
                            let val_off = em.local_off(*val_id)?;
                            if type_needs_drop(ctx, val_ty)? {
                                em.b.lea_rbp(R10, val_off);
                                emit_rc_inc_value_at(ctx, &mut em.b, val_ty, R10)?;
                            }
                            em.b.load_from_mem(RAX, RBP, val_off, em.frame.abi.return_layout);
                        }
                    }
                    ReturnLoc::Xmm0 => {
                        let bits = match em.frame.abi.return_layout.class {
                            ValueClass::Float { bits } => bits,
                            _ => 64,
                        };
                        if let Some((src_xmm, _)) = em.xmm_of(*val_id) {
                            em.b.mov_xmm(0, src_xmm, bits);
                        } else if val_is_mutex {
                            emit_load_mutex_guard_ptr(em, *val_id, R11)?;
                            em.b.load_xmm_from_mem(0, R11, 0, bits);
                        } else {
                            let val_off = em.local_off(*val_id)?;
                            em.b.load_xmm_from_mem(0, RBP, val_off, bits);
                        }
                    }
                    ReturnLoc::Sret => {
                        if em.frame.abi.return_layout.size > 0 {
                            if val_is_mutex {
                                emit_load_mutex_guard_ptr(em, *val_id, R11)?;
                            } else {
                                let val_off = em.local_off(*val_id)?;
                                em.b.lea_rbp(R11, val_off);
                            }
                            emit_transfer_local_at(ctx, em, *val_id, val_ty, R12, R11)?;
                        }
                    }
                }
            }
            emit_drop_all_rc_locals_on_exit(ctx, em)?;
            if next_block.is_some() {
                let epilogue = em.b.epilogue_label.clone();
                em.b.jmp_label(epilogue);
            }
            Ok(())
        }
        LoweredTerminator::Report { value } => {
            let rec = em.frame.abi.recover_layout.clone().ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "Report terminator in non-recoverable routine '{}'",
                        em.routine.name
                    ),
                )
            })?;
            emit_check_guard_before_tag(em, *value)?;
            em.b.emit2(
                "mov",
                Operand::Mem(mem_base(R12, 0, Some(8))),
                Operand::Imm(1),
            );
            if let Some(val_id) = value {
                if rec.err_layout.size > 0 {
                    let val_ty = em.local_type(*val_id)?;
                    em.b.lea_base(R10, R12, rec.payload_offset as i64);
                    if em.is_mutex_local(*val_id) {
                        emit_load_mutex_guard_ptr(em, *val_id, R11)?;
                    } else {
                        let val_off = em.local_off(*val_id)?;
                        em.b.lea_rbp(R11, val_off);
                    }
                    emit_transfer_local_at(ctx, em, *val_id, val_ty, R10, R11)?;
                }
            }
            emit_drop_all_rc_locals_on_exit(ctx, em)?;
            let epilogue = em.b.epilogue_label.clone();
            em.b.jmp_label(epilogue);
            Ok(())
        }
        LoweredTerminator::Panic { value, place } => {
            em.b.place = ctx.place(place.as_ref());
            emit_panic_terminator(ctx, em, *value)
        }
        LoweredTerminator::Unreachable => {
            em.b.emit0("ud2");
            Ok(())
        }
    }
}

fn emit_switch_terminator(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    scrutinee: LoweredLocalId,
    cases: &[(LoweredSwitchCase, fol_lower::LoweredBlockId)],
    default: Option<fol_lower::LoweredBlockId>,
) -> BackendResult<()> {
    if cases.is_empty() {
        match default {
            Some(target) => {
                let lbl = em.block_label(target);
                em.b.jmp_label(lbl);
            }
            None => em.b.emit0("ud2"),
        }
        return Ok(());
    }

    let is_entry = cases
        .first()
        .is_some_and(|(c, _)| matches!(c, LoweredSwitchCase::EntryVariant { .. }));

    if !is_entry {
        let scrut_ty = em.local_type(scrutinee)?;
        if let Some(signed) = ctx.int128_signedness(scrut_ty)? {
            helpers::emit_load_128(ctx, em, scrutinee, RAX, RDX)?;
            for (case, target) in cases {
                let LoweredSwitchCase::Int(val) = case else {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "mixed int and entry switch cases",
                    ));
                };
                let next_lbl = em.b.fresh_label("sw128_n");
                let hi_val = if signed && *val < 0 { -1i64 } else { 0i64 };
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(*val));
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.jcc_label("jne", next_lbl.clone());
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(hi_val));
                em.b.emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
                let target_lbl = em.block_label(*target);
                em.b.jcc_label("je", target_lbl);
                em.b.label(next_lbl);
            }
        } else {
            emit_load_scalar_peeled(ctx, em, scrutinee, RAX)?;
            for (case, target) in cases {
                let LoweredSwitchCase::Int(val) = case else {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "mixed int and entry switch cases",
                    ));
                };
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(*val));
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                let target_lbl = em.block_label(*target);
                em.b.jcc_label("je", target_lbl);
            }
        }
    } else {
        let scrut_ty = emit_load_value_addr(ctx, em, scrutinee, RBX)?;
        let entry = ctx.layout.entry_layout(scrut_ty)?;
        let takes = em.ending.contains(&scrutinee)
            && ctx.layout.resolve_type_id(scrut_ty)?
                == ctx.layout.resolve_type_id(em.local_type(scrutinee)?)?;
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_base(RBX, 0, Some(64))),
        );
        for (case, target) in cases {
            let LoweredSwitchCase::EntryVariant {
                variant,
                payload_binding,
            } = case
            else {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "mixed entry and int switch cases",
                ));
            };
            let v = entry.variant(variant).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("switch references unknown variant '{variant}'"),
                )
            })?;
            em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(v.tag));
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            let target_lbl = em.block_label(*target);
            if let (Some(bind_local), Some(pay_ty), Some(pl)) =
                (payload_binding, v.payload_type, v.payload_layout)
            {
                let next_lbl = em.b.fresh_label("sw_next");
                em.b.jcc_label("jne", next_lbl.clone());
                let is_view = ctx.is_borrowed_type(em.local_type(*bind_local)?)?
                    && !ctx.is_borrowed_type(pay_ty)?;
                if is_view {
                    let bind_off = em.local_off(*bind_local)?;
                    em.b.lea_base(R11, RBX, v.payload_offset as i64);
                    em.b.store_gpr_to_mem(RBP, bind_off, R11, 8);
                } else if pl.size > 0 {
                    // Save scrutinee address across potential drop of previous bind_local.
                    em.b.emit_sub_rsp(16);
                    em.b.emit2(
                        "mov",
                        Operand::Mem(mem_rsp(0, Some(64))),
                        Operand::Reg(reg64(RBX)),
                    );
                    emit_drop_local_slot(ctx, em, *bind_local)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RBX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.emit_add_rsp(16);
                    let bind_off = em.local_off(*bind_local)?;
                    em.b.lea_base(R11, RBX, v.payload_offset as i64);
                    em.b.lea_rbp(R10, bind_off);
                    if takes && type_needs_drop(ctx, pay_ty)? {
                        emit_take_value_at(&mut em.b, R10, R11, pl.size);
                    } else {
                        emit_deep_clone_value_at(ctx, &mut em.b, pay_ty, R10, R11)?;
                    }
                }
                em.b.jmp_label(target_lbl);
                em.b.label(next_lbl);
            } else {
                em.b.jcc_label("je", target_lbl);
            }
        }
    }

    match default {
        Some(target) => {
            let lbl = em.block_label(target);
            em.b.jmp_label(lbl);
        }
        None => {
            em.b.emit0("ud2");
        }
    }
    Ok(())
}

fn emit_panic_terminator(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    value: Option<LoweredLocalId>,
) -> BackendResult<()> {
    if ctx.abi_trap_containment || ctx.is_small() {
        em.b.call_sym(ctx.trap_symbol("abort"));
        em.b.emit0("ud2");
        return Ok(());
    }
    let Some(val_id) = value else {
        em.b.mov_ri(RDI, 0);
        em.b.mov_ri(RSI, 0);
        em.b.call_sym("fol_rt_panic_msg");
        em.b.emit0("ud2");
        return Ok(());
    };
    let (peeled_ty, val_layout) = hooks::peeled_local_info(ctx, em, val_id)?;
    if matches!(
        ctx.workspace.type_table().get(peeled_ty),
        Some(LoweredType::Builtin(LoweredBuiltinType::Str))
    ) {
        emit_load_str_parts(ctx, em, val_id, RDI, RSI)?;
        em.b.call_sym("fol_rt_panic_msg");
        em.b.emit0("ud2");
        return Ok(());
    }
    if let Some(signed_128) = ctx.int128_signedness(peeled_ty)? {
        helpers::emit_load_128(ctx, em, val_id, RDI, RSI)?;
        em.b.call_sym(if signed_128 {
            "fol_rt_panic_i128"
        } else {
            "fol_rt_panic_u128"
        });
        em.b.emit0("ud2");
        return Ok(());
    }
    let mut sub_rsp_16 = false;
    match val_layout.class {
        ValueClass::Int { signed: true, .. } => {
            em.b.emit_sub_rsp(16);
            sub_rsp_16 = true;
            emit_load_scalar_peeled(ctx, em, val_id, RDI)?;
            em.b.mov_rr(RSI, RSP);
            em.b.call_sym("fol_rt_int_to_str");
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            emit_cleanup_hold(em, RDI, "fol_rt_str_release".to_string());
            em.b.call_sym("fol_rt_panic_msg");
        }
        ValueClass::Int { signed: false, .. } => {
            emit_load_scalar_peeled(ctx, em, val_id, RDI)?;
            em.b.call_sym("fol_rt_panic_u64");
        }
        ValueClass::Float { bits: 64 } => {
            em.b.emit_sub_rsp(16);
            sub_rsp_16 = true;
            emit_load_value_addr(ctx, em, val_id, R10)?;
            em.b.load_xmm_from_mem(0, R10, 0, 64);
            em.b.mov_rr(RDI, RSP);
            em.b.call_sym("fol_rt_float_to_str");
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            emit_cleanup_hold(em, RDI, "fol_rt_str_release".to_string());
            em.b.call_sym("fol_rt_panic_msg");
        }
        ValueClass::Bool => {
            let t_sym = ctx.intern_str(b"true");
            let f_sym = ctx.intern_str(b"false");
            emit_load_scalar_peeled(ctx, em, val_id, RAX)?;
            em.b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
            let false_lbl = em.b.fresh_label("pan_f");
            let call_lbl = em.b.fresh_label("pan_call");
            em.b.jcc_label("jz", false_lbl.clone());
            em.b.lea_sym(RDI, t_sym);
            em.b.mov_ri(RSI, 4);
            em.b.jmp_label(call_lbl.clone());
            em.b.label(false_lbl);
            em.b.lea_sym(RDI, f_sym);
            em.b.mov_ri(RSI, 5);
            em.b.label(call_lbl);
            em.b.call_sym("fol_rt_panic_msg");
        }
        ValueClass::Char => {
            em.b.emit_sub_rsp(16);
            sub_rsp_16 = true;
            emit_load_scalar_peeled(ctx, em, val_id, RDI)?;
            em.b.mov_rr(RSI, RSP);
            em.b.call_sym("fol_rt_chr_to_str");
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            emit_cleanup_hold(em, RDI, "fol_rt_str_release".to_string());
            em.b.call_sym("fol_rt_panic_msg");
        }
        _ => {
            em.b.call_sym("fol_rt_panic_capture");
            let value_type = emit_load_value_addr(ctx, em, val_id, RDI)?;
            let format = ctx.queue_fmt_type(value_type)?;
            em.b.call_sym(format);
            em.b.call_sym("fol_rt_panic_captured");
        }
    }
    em.b.emit0("ud2");
    if sub_rsp_16 {
        em.b.emit_add_rsp(16);
    }
    Ok(())
}

/// Emits a `LoweredOperand` constant directly into `[base + disp]`.
pub fn emit_store_operand_to_mem(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    op: &LoweredOperand,
    base: u8,
    disp: i64,
    dst_layout: TypeLayout,
    frame_opt: Option<&FrameLayout>,
) -> BackendResult<()> {
    match op {
        LoweredOperand::Int(val) => {
            if dst_layout.size == 16 {
                let raw = *val as u128;
                let lo = raw as u64 as i64;
                let hi = (raw >> 64) as u64 as i64;
                b.mov_ri(RAX, lo);
                b.store_gpr_to_mem(base, disp, RAX, 8);
                b.mov_ri(RAX, hi);
                b.store_gpr_to_mem(base, disp + 8, RAX, 8);
            } else {
                let bits = *val as u64 as i64;
                b.mov_ri(RAX, bits);
                b.store_gpr_to_mem(base, disp, RAX, dst_layout.size);
            }
        }
        LoweredOperand::UInt(val) => {
            if dst_layout.size == 16 {
                let lo = *val as u64 as i64;
                let hi = (*val >> 64) as u64 as i64;
                b.mov_ri(RAX, lo);
                b.store_gpr_to_mem(base, disp, RAX, 8);
                b.mov_ri(RAX, hi);
                b.store_gpr_to_mem(base, disp + 8, RAX, 8);
            } else {
                let bits = *val as u64 as i64;
                b.mov_ri(RAX, bits);
                b.store_gpr_to_mem(base, disp, RAX, dst_layout.size);
            }
        }
        LoweredOperand::Float(bits) => {
            if matches!(dst_layout.class, ValueClass::Float { bits: 32 }) {
                let f32_bits = (f64::from_bits(*bits) as f32).to_bits() as i64;
                b.mov_ri(RAX, f32_bits);
                b.store_gpr_to_mem(base, disp, RAX, 4);
            } else {
                b.mov_ri(RAX, *bits as i64);
                b.store_gpr_to_mem(base, disp, RAX, 8);
            }
        }
        LoweredOperand::Bool(v) => {
            b.mov_ri(RAX, i64::from(*v));
            b.store_gpr_to_mem(base, disp, RAX, 1);
        }
        LoweredOperand::Char(c) => {
            b.mov_ri(RAX, *c as u32 as i64);
            b.store_gpr_to_mem(base, disp, RAX, 4);
        }
        LoweredOperand::Str(text) => {
            let sym = ctx.intern_str(text.as_bytes());
            b.lea_sym(RAX, sym);
            b.store_gpr_to_mem(base, disp, RAX, 8);
            b.mov_ri(RAX, text.len() as i64);
            b.store_gpr_to_mem(base, disp + 8, RAX, 8);
        }
        LoweredOperand::Nil => {
            b.lea_base(R10, base, disp);
            b.emit_zero_bytes(R10, dst_layout.size);
        }
        LoweredOperand::Global(gid) => {
            let sym = ModuleContext::global_symbol(*gid);
            b.lea_sym(R11, sym);
            b.lea_base(R10, base, disp);
            b.emit_copy_bytes(R10, R11, dst_layout.size);
        }
        LoweredOperand::Local(src_id) => {
            let frame = frame_opt.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "local operand cannot appear outside a routine",
                )
            })?;
            let src_off = frame.local_offsets.get(src_id).copied().ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("local {:?} missing from frame layout", src_id),
                )
            })?;
            b.lea_base(R10, base, disp);
            b.lea_rbp(R11, src_off);
            b.emit_copy_bytes(R10, R11, dst_layout.size);
        }
    }
    Ok(())
}

pub fn type_needs_drop(ctx: &ModuleContext<'_>, type_id: LoweredTypeId) -> BackendResult<bool> {
    ctx.needs_drop.get(type_id, || {
        type_needs_drop_inner(ctx, type_id, &mut HashSet::default())
    })
}

fn type_needs_drop_inner(
    ctx: &ModuleContext<'_>,
    type_id: LoweredTypeId,
    visited: &mut HashSet<LoweredTypeId>,
) -> BackendResult<bool> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    if !visited.insert(resolved) {
        return Ok(false);
    }
    let Some(ty) = ctx.workspace.type_table().get(resolved) else {
        return Ok(false);
    };
    match ty {
        LoweredType::Pointer { shared, weak, .. } if *shared || *weak => Ok(true),
        // Without the runtime no routine can allocate what these would free.
        LoweredType::Pointer { raw: false, .. }
        | LoweredType::Builtin(LoweredBuiltinType::Str)
        | LoweredType::Routine(_)
        | LoweredType::Vector { .. }
        | LoweredType::Sequence { .. } => Ok(ctx.plan.needs_runtime_archive),
        LoweredType::Owned { .. }
        | LoweredType::Set { .. }
        | LoweredType::Map { .. }
        | LoweredType::Relation { .. }
        | LoweredType::Channel { .. }
        | LoweredType::ChannelSender { .. }
        | LoweredType::ChannelReceiver { .. }
        | LoweredType::Eventual { .. } => Ok(true),
        LoweredType::Optional { inner } => type_needs_drop_inner(ctx, *inner, visited),
        LoweredType::Error { inner: Some(inner) } => type_needs_drop_inner(ctx, *inner, visited),
        LoweredType::Array { element_type, .. } => {
            type_needs_drop_inner(ctx, *element_type, visited)
        }
        LoweredType::Record { fields, .. } => {
            for &fty in fields.values() {
                if type_needs_drop_inner(ctx, fty, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        LoweredType::ForeignRecord { fields, .. } => {
            for (_, fty) in fields {
                if type_needs_drop_inner(ctx, *fty, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        LoweredType::Entry { variants, .. } => {
            for payload in variants.values().flatten() {
                if type_needs_drop_inner(ctx, *payload, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Ok(false),
    }
}

pub fn type_needs_clone(ctx: &ModuleContext<'_>, type_id: LoweredTypeId) -> BackendResult<bool> {
    ctx.needs_clone.get(type_id, || {
        type_needs_clone_inner(ctx, type_id, &mut HashSet::default())
    })
}

fn type_needs_clone_inner(
    ctx: &ModuleContext<'_>,
    type_id: LoweredTypeId,
    visited: &mut HashSet<LoweredTypeId>,
) -> BackendResult<bool> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    if !visited.insert(resolved) {
        return Ok(false);
    }
    let Some(ty) = ctx.workspace.type_table().get(resolved) else {
        return Ok(false);
    };
    match ty {
        LoweredType::Pointer {
            shared, weak, raw, ..
        } => Ok(!shared && !weak && !raw && ctx.plan.needs_runtime_archive),
        LoweredType::Vector { .. }
        | LoweredType::Sequence { .. }
        | LoweredType::Owned { .. }
        | LoweredType::Set { .. }
        | LoweredType::Map { .. }
        | LoweredType::Relation { .. }
        | LoweredType::Channel { .. }
        | LoweredType::ChannelSender { .. }
        | LoweredType::ChannelReceiver { .. }
        | LoweredType::Eventual { .. } => Ok(true),
        LoweredType::Optional { inner } => type_needs_clone_inner(ctx, *inner, visited),
        LoweredType::Error { inner: Some(inner) } => type_needs_clone_inner(ctx, *inner, visited),
        LoweredType::Array { element_type, .. } => {
            type_needs_clone_inner(ctx, *element_type, visited)
        }
        LoweredType::Record { fields, .. } => {
            for &fty in fields.values() {
                if type_needs_clone_inner(ctx, fty, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        LoweredType::ForeignRecord { fields, .. } => {
            for (_, fty) in fields {
                if type_needs_clone_inner(ctx, *fty, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        LoweredType::Entry { variants, .. } => {
            for payload in variants.values().flatten() {
                if type_needs_clone_inner(ctx, *payload, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Ok(false),
    }
}

/// The number of parts of a type from which it is copied and released by
/// routines that the program shares.
const SHARED_PARTS: usize = 4;

/// Roughly how many places of a value own memory.
fn owned_parts(ctx: &mut ModuleContext<'_>, type_id: LoweredTypeId) -> BackendResult<usize> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    if let Some(&known) = ctx.owned_parts.get(&resolved) {
        return Ok(known);
    }
    let mut parts = 0;
    let mut within: Vec<LoweredTypeId> = Vec::new();
    match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Builtin(LoweredBuiltinType::Str) | LoweredType::Routine(_)) => parts = 1,
        Some(LoweredType::Builtin(_) | LoweredType::Borrowed { .. }) | None => {}
        Some(LoweredType::Pointer { shared, weak, .. }) => {
            parts = if *shared || *weak { 1 } else { 3 };
        }
        Some(LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) }) => {
            within.push(*inner);
        }
        Some(LoweredType::Record { fields, .. }) => within.extend(fields.values()),
        Some(LoweredType::ForeignRecord { fields, .. }) => {
            within.extend(fields.iter().map(|(_, ty)| *ty));
        }
        Some(LoweredType::Entry { variants, .. }) => within.extend(variants.values().flatten()),
        Some(LoweredType::Array { element_type, .. }) => within.push(*element_type),
        Some(_) => parts = 3,
    }
    for ty in within {
        parts += owned_parts(ctx, ty)?;
    }
    ctx.owned_parts.insert(resolved, parts);
    Ok(parts)
}

/// The types that a value of a type may own values of.
fn owned_types(ctx: &ModuleContext<'_>, resolved: LoweredTypeId) -> Vec<LoweredTypeId> {
    match ctx.workspace.type_table().get(resolved) {
        Some(
            LoweredType::Optional { inner }
            | LoweredType::Error { inner: Some(inner) }
            | LoweredType::Owned { inner },
        ) => vec![*inner],
        Some(LoweredType::Pointer {
            target,
            weak: false,
            raw: false,
            ..
        }) => vec![*target],
        Some(
            LoweredType::Array { element_type, .. }
            | LoweredType::Vector { element_type }
            | LoweredType::Sequence { element_type },
        ) => vec![*element_type],
        Some(LoweredType::Set { member_types }) => member_types.clone(),
        Some(LoweredType::Map {
            key_type,
            value_type,
        }) => vec![*key_type, *value_type],
        Some(LoweredType::Record { fields, .. }) => fields.values().copied().collect(),
        Some(LoweredType::ForeignRecord { fields, .. }) => {
            fields.iter().map(|(_, ty)| *ty).collect()
        }
        Some(LoweredType::Entry { variants, .. }) => variants.values().flatten().copied().collect(),
        _ => Vec::new(),
    }
}

/// Whether a value of a type may hold more values of that type.
fn is_recursive(ctx: &mut ModuleContext<'_>, type_id: LoweredTypeId) -> BackendResult<bool> {
    let start = ctx.layout.resolve_type_id(type_id)?;
    if let Some(&known) = ctx.recursive_types.get(&start) {
        return Ok(known);
    }
    let mut seen = HashSet::default();
    let mut left = owned_types(ctx, start);
    let mut found = false;
    while let Some(ty) = left.pop() {
        let ty = ctx.layout.resolve_type_id(ty)?;
        if ty == start {
            found = true;
            break;
        }
        if seen.insert(ty) {
            left.extend(owned_types(ctx, ty));
        }
    }
    ctx.recursive_types.insert(start, found);
    Ok(found)
}

/// How many levels of a recursive type are copied or released by calls within each
/// other, before the rest is left to the outermost routine.
const MOST_LEVELS: i64 = 128;
/// The frame of the routines for the levels: the list itself in the outermost one,
/// the address of the list, and the level.
const LEVEL_FRAME: u64 = 32;
const LEVEL_LIST_OFF: i64 = -24;
const LEVEL_PLACE_OFF: i64 = -32;
const LEVEL_OFF: i64 = -40;

/// Passes on the list and the next level.
fn emit_next_level(b: &mut FnBuilder, list_reg: u8, level_reg: u8) {
    b.emit2(
        "mov",
        Operand::Reg(reg64(list_reg)),
        Operand::Mem(mem_rbp(LEVEL_PLACE_OFF, Some(64))),
    );
    b.emit2(
        "mov",
        Operand::Reg(reg64(level_reg)),
        Operand::Mem(mem_rbp(LEVEL_OFF, Some(64))),
    );
    b.emit2("add", Operand::Reg(reg64(level_reg)), Operand::Imm(1));
}

/// Calls the routine that releases the value at `RDI`.
fn emit_drop_call(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
) -> BackendResult<()> {
    let mut symbol = ctx.queue_drop_type(type_id)?;
    if ctx.counts_levels && is_recursive(ctx, type_id)? {
        symbol = ModuleContext::drop_level_symbol(ctx.layout.resolve_preserve_decl(type_id)?);
        emit_next_level(b, RSI, RDX);
    }
    b.call_sym(symbol);
    Ok(())
}

/// Calls the routine that copies the value at `RSI` to `RDI`.
fn emit_clone_call(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
) -> BackendResult<()> {
    let mut symbol = ctx.queue_clone_type(type_id)?;
    if ctx.counts_levels && is_recursive(ctx, type_id)? {
        symbol = ModuleContext::clone_level_symbol(ctx.layout.resolve_preserve_decl(type_id)?);
        emit_next_level(b, RDX, RCX);
    }
    b.call_sym(symbol);
    Ok(())
}

/// Whether a set or a map with these items is copied with its entries in place,
/// which a routine for one level does when they may hold more of its type.
fn clones_entries_in_place(
    ctx: &mut ModuleContext<'_>,
    items: &[LoweredTypeId],
) -> BackendResult<bool> {
    let mut found = false;
    for &item in items {
        found |= ctx.counts_levels && is_recursive(ctx, item)?;
    }
    Ok(found)
}

/// Copies the table at `RDI` with its keys and values, and leaves the copy in `RAX`.
fn emit_clone_table_in_place(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    items: &[LoweredTypeId],
) -> BackendResult<()> {
    b.mov_ri(RDX, 0);
    for (&item, reg) in items.iter().zip([RSI, RDX]) {
        if !type_needs_clone(ctx, item)? && !type_needs_drop(ctx, item)? {
            b.mov_ri(reg, 0);
            continue;
        }
        let mut symbol = ctx.queue_clone_type(item)?;
        if is_recursive(ctx, item)? {
            symbol = ModuleContext::clone_level_symbol(ctx.layout.resolve_preserve_decl(item)?);
        }
        b.lea_sym(reg, symbol);
    }
    emit_next_level(b, RCX, R8);
    b.call_sym("__fol_rt_deep_clone_table");
    Ok(())
}

/// Emits the routines that copy or release a recursive type: the outermost one,
/// which holds the list of what is left, and the one for each level below it.
fn emit_level_type_fns(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
    copies: bool,
) -> BackendResult<()> {
    let (outer, level) = if copies {
        (
            ModuleContext::clone_type_symbol(type_id),
            ModuleContext::clone_level_symbol(type_id),
        )
    } else {
        (
            ModuleContext::drop_type_symbol(type_id),
            ModuleContext::drop_level_symbol(type_id),
        )
    };
    let addresses = if copies { 2 } else { 1 };
    for is_outer in [true, false] {
        let name = if is_outer { &outer } else { &level };
        let mut b = FnBuilder::new(name.clone());
        b.straight = ctx.optimizes;
        b.emit_prologue(LEVEL_FRAME);
        if is_outer {
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(RBP, LEVEL_LIST_OFF, RAX, 8);
            b.store_gpr_to_mem(RBP, LEVEL_OFF, RAX, 8);
            b.lea_rbp(RAX, LEVEL_LIST_OFF);
            b.store_gpr_to_mem(RBP, LEVEL_PLACE_OFF, RAX, 8);
        } else {
            emit_level_entry(ctx, &mut b, type_id, &level, copies)?;
        }
        b.mov_rr(R10, RDI);
        ctx.counts_levels = true;
        if copies {
            b.mov_rr(R11, RSI);
            emit_clone_body(ctx, &mut b, type_id, R10, R11)?;
        } else {
            emit_drop_body(ctx, &mut b, type_id, R10)?;
        }
        ctx.counts_levels = false;
        if is_outer {
            b.emit2(
                "cmp",
                Operand::Mem(mem_rbp(LEVEL_LIST_OFF, Some(64))),
                Operand::Imm(0),
            );
            let done = b.epilogue_label.clone();
            b.jcc_label("je", done);
            b.lea_rbp(RDI, LEVEL_LIST_OFF);
            b.call_sym(if copies {
                "__fol_rt_deep_clone_rest"
            } else {
                "__fol_rt_deep_drop_rest"
            });
        }
        b.emit_epilogue(LEVEL_FRAME);
        let name = name.clone();
        let inputs = if is_outer { addresses } else { addresses + 2 };
        add_helper(
            ctx,
            make_asma_function(name, false, b.items),
            CallShape::of(inputs, false),
        );
    }
    Ok(())
}

/// Keeps the list and the level that a routine for one level gets. Too many levels
/// down, it leaves its value in the list and returns.
fn emit_level_entry(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    level: &str,
    copies: bool,
) -> BackendResult<()> {
    let (list_reg, level_reg) = if copies { (RDX, RCX) } else { (RSI, RDX) };
    b.store_gpr_to_mem(RBP, LEVEL_PLACE_OFF, list_reg, 8);
    b.store_gpr_to_mem(RBP, LEVEL_OFF, level_reg, 8);
    let within = b.fresh_label("level_in");
    b.emit2(
        "cmp",
        Operand::Reg(reg64(level_reg)),
        Operand::Imm(MOST_LEVELS),
    );
    b.jcc_label("jb", within.clone());
    b.mov_rr(RDX, RDI);
    if copies {
        b.mov_rr(RCX, RSI);
    } else {
        b.mov_ri(RCX, ctx.layout.layout_of(type_id)?.size as i64);
    }
    b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_rbp(LEVEL_PLACE_OFF, Some(64))),
    );
    b.lea_sym(RSI, level.to_string());
    b.call_sym(if copies {
        "__fol_rt_deep_clone_later"
    } else {
        "__fol_rt_deep_drop_later"
    });
    let done = b.epilogue_label.clone();
    b.jmp_label(done);
    b.label(within);
    Ok(())
}

/// Deep-clones a value from `[src_reg]` into `[dst_reg]`, duplicating any nested
/// `Vector`/`Sequence`/`Owned`/`Set`/`Map` buffers and incrementing all `Rc`/`Weak` refcounts.
pub fn emit_deep_clone_value_at(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    dst_reg: u8,
    src_reg: u8,
) -> BackendResult<()> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let is_vector = matches!(
        ctx.workspace.type_table().get(resolved),
        Some(LoweredType::Vector { .. } | LoweredType::Sequence { .. })
    );
    if !is_vector && owned_parts(ctx, type_id)? < SHARED_PARTS {
        return emit_clone_body(ctx, b, type_id, dst_reg, src_reg);
    }
    let spare = if dst_reg == RAX { RCX } else { RAX };
    b.mov_rr(spare, src_reg);
    b.mov_rr(RDI, dst_reg);
    b.mov_rr(RSI, spare);
    emit_clone_call(ctx, b, type_id)?;
    Ok(())
}

fn emit_clone_body(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    dst_reg: u8,
    src_reg: u8,
) -> BackendResult<()> {
    let layout = ctx.layout.layout_of(type_id)?;
    if layout.size == 0 {
        return Ok(());
    }
    let has_clone = type_needs_clone(ctx, type_id)?;
    let has_drop = type_needs_drop(ctx, type_id)?;
    if !has_clone {
        if has_drop {
            b.emit_sub_rsp(16);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(dst_reg)),
            );
            b.emit_copy_bytes(dst_reg, src_reg, layout.size);
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            emit_rc_inc_value_at(ctx, b, type_id, R10)?;
            b.emit_add_rsp(16);
        } else {
            b.emit_copy_bytes(dst_reg, src_reg, layout.size);
        }
        return Ok(());
    }

    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let Some(ty) = ctx.workspace.type_table().get(resolved).cloned() else {
        b.emit_copy_bytes(dst_reg, src_reg, layout.size);
        return Ok(());
    };

    // Save [rsp+0] = dst, [rsp+8] = src across recursive calls.
    b.emit_sub_rsp(16);
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(0, Some(64))),
        Operand::Reg(reg64(dst_reg)),
    );
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(8, Some(64))),
        Operand::Reg(reg64(src_reg)),
    );

    match ty {
        LoweredType::Channel { .. }
        | LoweredType::ChannelReceiver { .. }
        | LoweredType::Eventual { .. } => {
            // Move-only handle: transfer to dst and zero src so exit drop never double-frees.
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            b.mov_ri(RCX, 0);
            b.store_gpr_to_mem(R11, 0, RCX, 8);
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.store_gpr_to_mem(R10, 0, RAX, 8);
        }
        LoweredType::ChannelSender { .. } => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            b.call_sym("fol_rt_sender_clone");
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.store_gpr_to_mem(R10, 0, RAX, 8);
        }
        LoweredType::Owned { inner } | LoweredType::Pointer { target: inner, .. } => {
            let inner_layout = ctx.layout.layout_of(inner)?;
            let null_lbl = b.fresh_label("cln_own_z");
            let done_lbl = b.fresh_label("cln_own_d");
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            b.jcc_label("jz", null_lbl.clone());

            b.mov_ri(RDI, inner_layout.size as i64);
            b.mov_ri(RSI, inner_layout.align.max(1) as i64);
            b.call_sym("fol_rt_alloc");
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.store_gpr_to_mem(R10, 0, RAX, 8);
            if inner_layout.size > 0 {
                b.mov_rr(RDI, RAX);
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RSI)),
                    Operand::Mem(mem_rsp(8, Some(64))),
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RSI)),
                    Operand::Mem(mem_base(RSI, 0, Some(64))),
                );
                emit_clone_call(ctx, b, inner)?;
            }
            b.jmp_label(done_lbl.clone());

            b.label(null_lbl);
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(R10, 0, RAX, 8);
            b.label(done_lbl);
        }
        LoweredType::Set { member_types } => {
            let [element_type] = member_types.as_slice() else {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "heterogeneous sets are unsupported",
                ));
            };
            let element_type = *element_type;
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let elem_complex =
                type_needs_clone(ctx, element_type)? || type_needs_drop(ctx, element_type)?;
            let null_lbl = b.fresh_label("cln_set_z");
            let done_lbl = b.fresh_label("cln_set_d");
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
            b.jcc_label("jz", null_lbl.clone());

            if !elem_complex {
                b.call_sym("fol_rt_set_clone");
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R10)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.store_gpr_to_mem(R10, 0, RAX, 8);
            } else if clones_entries_in_place(ctx, &[element_type])? {
                emit_clone_table_in_place(ctx, b, &[element_type])?;
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R10)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.store_gpr_to_mem(R10, 0, RAX, 8);
            } else {
                let stride = elem_layout.stride();
                let align = elem_layout.align.max(1);
                let ord_sym = ctx.queue_ord_type(element_type)?;
                let clone_sym = ctx.queue_clone_type(element_type)?;
                let buf_bytes = align_up(elem_layout.size.max(1), 16);
                // [rsp+0]=idx, [rsp+8]=len, [rsp+16]=src_set, [rsp+24]=new_set,
                // [rsp+32..]=raw_buf, [rsp+32+buf_bytes..]=cloned_buf
                let stack = 32 + 2 * buf_bytes;
                b.emit_sub_rsp(stack);
                b.store_gpr_to_mem(RSP, 16, RDI, 8);
                b.mov_ri(RDI, stride as i64);
                b.mov_ri(RSI, align as i64);
                b.lea_sym(RDX, ord_sym);
                b.call_sym("fol_rt_set_new");
                b.store_gpr_to_mem(RSP, 24, RAX, 8);
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(16, Some(64))),
                );
                b.call_sym("fol_rt_set_len");
                b.store_gpr_to_mem(RSP, 8, RAX, 8);
                b.mov_ri(RAX, 0);
                b.store_gpr_to_mem(RSP, 0, RAX, 8);

                let loop_lbl = b.fresh_label("cln_set_lp");
                let loop_done = b.fresh_label("cln_set_ld");
                b.label(loop_lbl.clone());
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.emit2(
                    "cmp",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(8, Some(64))),
                );
                b.jcc_label("jae", loop_done.clone());
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(16, Some(64))),
                );
                b.mov_rr(RSI, RAX);
                b.lea_base(RDX, RSP, 32);
                b.call_sym("fol_rt_set_get_at");
                b.lea_base(RDI, RSP, (32 + buf_bytes) as i64);
                b.lea_base(RSI, RSP, 32);
                b.call_sym(clone_sym);
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(24, Some(64))),
                );
                b.lea_base(RSI, RSP, (32 + buf_bytes) as i64);
                b.call_sym("fol_rt_set_insert");
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                b.store_gpr_to_mem(RSP, 0, RAX, 8);
                b.jmp_label(loop_lbl);

                b.label(loop_done);
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(24, Some(64))),
                );
                b.emit_add_rsp(stack);
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R10)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.store_gpr_to_mem(R10, 0, RAX, 8);
            }
            b.jmp_label(done_lbl.clone());

            b.label(null_lbl);
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(R10, 0, RAX, 8);
            b.label(done_lbl);
        }
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            let key_layout = ctx.layout.layout_of(key_type)?;
            let val_layout = ctx.layout.layout_of(value_type)?;
            let complex = type_needs_clone(ctx, key_type)?
                || type_needs_drop(ctx, key_type)?
                || type_needs_clone(ctx, value_type)?
                || type_needs_drop(ctx, value_type)?;
            let null_lbl = b.fresh_label("cln_map_z");
            let done_lbl = b.fresh_label("cln_map_d");
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
            b.jcc_label("jz", null_lbl.clone());

            if !complex {
                b.call_sym("fol_rt_map_clone");
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R10)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.store_gpr_to_mem(R10, 0, RAX, 8);
            } else if clones_entries_in_place(ctx, &[key_type, value_type])? {
                emit_clone_table_in_place(ctx, b, &[key_type, value_type])?;
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R10)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.store_gpr_to_mem(R10, 0, RAX, 8);
            } else {
                let k_stride = key_layout.stride();
                let v_stride = val_layout.stride();
                let k_align = key_layout.align.max(1);
                let v_align = val_layout.align.max(1);
                let k_clone = ctx.queue_clone_type(key_type)?;
                let v_clone = ctx.queue_clone_type(value_type)?;
                let k_buf_bytes = align_up(key_layout.size.max(1), 16);
                let v_buf_bytes = align_up(val_layout.size.max(1), 16);
                // [rsp+0]=idx, [rsp+8]=src_map, [rsp+16]=new_map, [rsp+24..48]=kvec(24),
                // [rsp+48..72]=vvec(24), [rsp+80..]=kbuf, [rsp+80+k_buf_bytes..]=vbuf
                let stack = 80 + k_buf_bytes + v_buf_bytes;
                b.emit_sub_rsp(stack);
                b.store_gpr_to_mem(RSP, 8, RDI, 8);
                emit_map_new(ctx, b, key_type, key_layout, val_layout)?;
                b.store_gpr_to_mem(RSP, 16, RAX, 8);

                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(8, Some(64))),
                );
                b.lea_base(RSI, RSP, 24);
                b.call_sym("fol_rt_map_keys");
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(8, Some(64))),
                );
                b.lea_base(RSI, RSP, 48);
                b.call_sym("fol_rt_map_values");

                b.mov_ri(RAX, 0);
                b.store_gpr_to_mem(RSP, 0, RAX, 8);

                let loop_lbl = b.fresh_label("cln_map_lp");
                let loop_done = b.fresh_label("cln_map_ld");
                b.label(loop_lbl.clone());
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.emit2(
                    "cmp",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(24 + 8, Some(64))),
                );
                b.jcc_label("jae", loop_done.clone());

                b.mov_ri(RCX, k_stride as i64);
                b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RSI)),
                    Operand::Mem(mem_rsp(24, Some(64))),
                );
                b.emit2("add", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RAX)));
                b.lea_base(RDI, RSP, 80);
                b.call_sym(k_clone);

                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.mov_ri(RCX, v_stride as i64);
                b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RSI)),
                    Operand::Mem(mem_rsp(48, Some(64))),
                );
                b.emit2("add", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RAX)));
                b.lea_base(RDI, RSP, (80 + k_buf_bytes) as i64);
                b.call_sym(v_clone);

                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(16, Some(64))),
                );
                b.lea_base(RSI, RSP, 80);
                b.lea_base(RDX, RSP, (80 + k_buf_bytes) as i64);
                b.call_sym("fol_rt_map_insert");

                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                b.store_gpr_to_mem(RSP, 0, RAX, 8);
                b.jmp_label(loop_lbl);

                b.label(loop_done);
                emit_free_cvec_at_rsp(b, 24, k_stride, k_align);
                emit_free_cvec_at_rsp(b, 48, v_stride, v_align);
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(16, Some(64))),
                );
                b.emit_add_rsp(stack);
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R10)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.store_gpr_to_mem(R10, 0, RAX, 8);
            }
            b.jmp_label(done_lbl.clone());

            b.label(null_lbl);
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(R10, 0, RAX, 8);
            b.label(done_lbl);
        }
        LoweredType::Relation { .. } => {
            let null_lbl = b.fresh_label("cln_rel_z");
            let done_lbl = b.fresh_label("cln_rel_d");
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
            b.jcc_label("jz", null_lbl.clone());
            b.call_sym("fol_rt_rel_clone");
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.store_gpr_to_mem(R10, 0, RAX, 8);
            b.jmp_label(done_lbl.clone());

            b.label(null_lbl);
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(R10, 0, RAX, 8);
            b.label(done_lbl);
        }
        LoweredType::Vector { element_type } | LoweredType::Sequence { element_type } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.mov_ri(RDI, stride as i64);
            b.mov_ri(RSI, elem_layout.align.max(1) as i64);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDX)),
                Operand::Mem(mem_base(R11, 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.call_sym("fol_rt_vec_new");

            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(R11, 8, Some(64))),
            );
            b.store_gpr_to_mem(R10, 8, RAX, 8);

            if stride > 0 {
                if !type_needs_clone(ctx, element_type)? && !type_needs_drop(ctx, element_type)? {
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(RCX)),
                        Operand::Mem(mem_base(R11, 8, Some(64))),
                    );
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(R10)),
                        Operand::Mem(mem_base(R10, 0, Some(64))),
                    );
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(R11)),
                        Operand::Mem(mem_base(R11, 0, Some(64))),
                    );
                    b.mov_ri(RDX, stride as i64);
                    b.emit2("imul", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
                    b.mov_rr(RDI, R10);
                    b.mov_rr(RSI, R11);
                    b.call_sym("__fol_rt_move");
                } else {
                    // Loop cloning each element: [rsp+0]=idx, [rsp+8]=len, [rsp+16]=dst_buf, [rsp+24]=src_buf
                    b.emit_sub_rsp(32);
                    b.mov_ri(RAX, 0);
                    b.emit2(
                        "mov",
                        Operand::Mem(mem_rsp(0, Some(64))),
                        Operand::Reg(reg64(RAX)),
                    );
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_base(R11, 8, Some(64))),
                    );
                    b.emit2(
                        "mov",
                        Operand::Mem(mem_rsp(8, Some(64))),
                        Operand::Reg(reg64(RAX)),
                    );
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_base(R10, 0, Some(64))),
                    );
                    b.emit2(
                        "mov",
                        Operand::Mem(mem_rsp(16, Some(64))),
                        Operand::Reg(reg64(RAX)),
                    );
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_base(R11, 0, Some(64))),
                    );
                    b.emit2(
                        "mov",
                        Operand::Mem(mem_rsp(24, Some(64))),
                        Operand::Reg(reg64(RAX)),
                    );
                    let loop_lbl = b.fresh_label("cln_vec");
                    let done_lbl = b.fresh_label("cln_vec_d");
                    b.label(loop_lbl.clone());
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    b.emit2(
                        "cmp",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(8, Some(64))),
                    );
                    b.jcc_label("jae", done_lbl.clone());
                    b.mov_ri(RCX, stride as i64);
                    b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                    b.mov_rr(R10, RAX);
                    b.emit2(
                        "add",
                        Operand::Reg(reg64(R10)),
                        Operand::Mem(mem_rsp(16, Some(64))),
                    );
                    b.mov_rr(R11, RAX);
                    b.emit2(
                        "add",
                        Operand::Reg(reg64(R11)),
                        Operand::Mem(mem_rsp(24, Some(64))),
                    );
                    b.mov_rr(RDI, R10);
                    b.mov_rr(RSI, R11);
                    emit_clone_call(ctx, b, element_type)?;
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                    b.emit2(
                        "mov",
                        Operand::Mem(mem_rsp(0, Some(64))),
                        Operand::Reg(reg64(RAX)),
                    );
                    b.jmp_label(loop_lbl);
                    b.label(done_lbl);
                    b.emit_add_rsp(32);
                }
            }
        }
        LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) } => {
            let shell = ctx.layout.shell_layout(resolved)?;
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit_zero_bytes(R10, shell.size);
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            let nil_lbl = b.fresh_label("cln_sh_nil");
            b.emit2(
                "cmp",
                Operand::Mem(mem_base(R11, 0, Some(8))),
                Operand::Imm(0),
            );
            b.jcc_label("je", nil_lbl.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Mem(mem_base(R10, 0, Some(8))),
                Operand::Imm(1),
            );
            b.lea_base(R10, R10, shell.payload_offset as i64);
            b.lea_base(R11, R11, shell.payload_offset as i64);
            emit_deep_clone_value_at(ctx, b, inner, R10, R11)?;
            b.label(nil_lbl);
        }
        LoweredType::Record { .. } | LoweredType::ForeignRecord { .. } => {
            let rec = ctx.layout.record_layout(type_id)?;
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit_copy_bytes(R10, R11, rec.size);
            for field in &rec.fields {
                if field.layout.size == 0 {
                    continue;
                }
                let clones = type_needs_clone(ctx, field.type_id)?;
                if !clones && !type_needs_drop(ctx, field.type_id)? {
                    continue;
                }
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R10)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.lea_base(R10, R10, field.offset as i64);
                if clones {
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(R11)),
                        Operand::Mem(mem_rsp(8, Some(64))),
                    );
                    b.lea_base(R11, R11, field.offset as i64);
                    emit_deep_clone_value_at(ctx, b, field.type_id, R10, R11)?;
                } else {
                    emit_rc_inc_value_at(ctx, b, field.type_id, R10)?;
                }
            }
        }
        LoweredType::Entry { .. } => {
            let entry = ctx.layout.entry_layout(type_id)?;
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit_zero_bytes(R10, entry.size);
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            b.store_gpr_to_mem(R10, 0, RAX, 8);
            let done_lbl = b.fresh_label("cln_ent_d");
            for v in &entry.variants {
                if let (Some(pay_ty), Some(pl)) = (v.payload_type, v.payload_layout) {
                    if pl.size > 0 {
                        let next_lbl = b.fresh_label("cln_ent_n");
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(R11)),
                            Operand::Mem(mem_rsp(8, Some(64))),
                        );
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(RAX)),
                            Operand::Mem(mem_base(R11, 0, Some(64))),
                        );
                        b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(v.tag));
                        b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                        b.jcc_label("jne", next_lbl.clone());
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(R10)),
                            Operand::Mem(mem_rsp(0, Some(64))),
                        );
                        b.lea_base(R10, R10, v.payload_offset as i64);
                        b.lea_base(R11, R11, v.payload_offset as i64);
                        emit_deep_clone_value_at(ctx, b, pay_ty, R10, R11)?;
                        b.jmp_label(done_lbl.clone());
                        b.label(next_lbl);
                    }
                }
            }
            b.label(done_lbl);
        }
        LoweredType::Array {
            element_type,
            size: Some(n),
        } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            b.emit_sub_rsp(16);
            b.mov_ri(RAX, 0);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            let loop_lbl = b.fresh_label("cln_arr");
            let done_lbl = b.fresh_label("cln_arr_d");
            b.label(loop_lbl.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(n as i64));
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.jcc_label("jae", done_lbl.clone());
            b.mov_ri(RCX, stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.mov_rr(R10, RAX);
            b.emit2(
                "add",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(16, Some(64))),
            );
            b.mov_rr(R11, RAX);
            b.emit2(
                "add",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(24, Some(64))),
            );
            emit_deep_clone_value_at(ctx, b, element_type, R10, R11)?;
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            b.emit_add_rsp(16);
        }
        _ => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit_copy_bytes(R10, R11, layout.size);
        }
    }

    b.emit_add_rsp(16);
    Ok(())
}

fn emit_free_cvec_at_rsp(b: &mut FnBuilder, vec_off: i64, elem_stride: u64, elem_align: u64) {
    if elem_stride == 0 {
        return;
    }
    let skip_lbl = b.fresh_label("fvec_rs_sk");
    b.emit2(
        "mov",
        Operand::Reg(reg64(RSI)),
        Operand::Mem(mem_rsp(vec_off + 16, Some(64))),
    );
    b.emit2("test", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RSI)));
    b.jcc_label("jz", skip_lbl.clone());
    b.mov_ri(RCX, elem_stride as i64);
    b.emit2("imul", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RCX)));
    b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_rsp(vec_off, Some(64))),
    );
    b.mov_ri(RDX, elem_align as i64);
    b.call_sym("fol_rt_free");
    b.label(skip_lbl);
}

/// Whether moving `local` into storage of `type_id` hands over its value.
///
/// Move-only values leave the local empty. A borrow, a mutex guard or an owner
/// that is read through keeps its value and is copied instead.
fn local_transfers_ownership(
    ctx: &ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    local: LoweredLocalId,
    type_id: LoweredTypeId,
) -> BackendResult<bool> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    if em.is_mutex_local(local)
        || ctx.layout.resolve_type_id(em.local_type(local)?)? != resolved
        || !ctx.workspace.type_table().moves_on_transfer(resolved)
    {
        return Ok(false);
    }
    Ok(type_needs_drop(ctx, resolved)? || type_needs_clone(ctx, resolved)?)
}

/// Whether the current instruction is the last use of `local` and may take its
/// value into storage of `type_id`.
fn takes_last_use(
    ctx: &ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    local: LoweredLocalId,
    type_id: LoweredTypeId,
) -> BackendResult<bool> {
    Ok(em.ending.contains(&local)
        && !em.taken.contains(&local)
        && em.routine.recoverable_error_type(local).is_none()
        && ctx.layout.resolve_type_id(em.local_type(local)?)?
            == ctx.layout.resolve_type_id(type_id)?)
}

/// Moves the value of a local that ends here from `[src_reg]` to `[dst_reg]`.
fn emit_take_ending_at(
    em: &mut RoutineEmitter<'_>,
    local: LoweredLocalId,
    dst_reg: u8,
    src_reg: u8,
    size: u64,
) {
    if em.owned.zeroed.contains(&local) {
        emit_take_value_at(&mut em.b, dst_reg, src_reg, size);
    } else {
        em.b.emit_copy_bytes(dst_reg, src_reg, size);
    }
    em.taken.push(local);
}

/// Fills uninitialized storage at `[R10]` with the payload at `[R11]` of the
/// carrier `operand`, which is taken if the carrier ends here.
fn emit_unwrap_payload(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    operand: LoweredLocalId,
    type_id: LoweredTypeId,
    size: u64,
) -> BackendResult<()> {
    if em.ending.contains(&operand) {
        emit_take_ending_at(em, operand, R10, R11, size);
        return Ok(());
    }
    emit_deep_clone_value_at(ctx, &mut em.b, type_id, R10, R11)
}

/// Moves the bytes at `[src_reg]` to `[dst_reg]` and zeroes the source.
fn emit_take_value_at(b: &mut FnBuilder, dst_reg: u8, src_reg: u8, size: u64) {
    b.emit_sub_rsp(16);
    b.store_gpr_to_mem(RSP, 0, src_reg, 8);
    b.emit_copy_bytes(dst_reg, src_reg, size);
    b.emit2(
        "mov",
        Operand::Reg(reg64(R10)),
        Operand::Mem(mem_rsp(0, Some(64))),
    );
    b.emit_zero_bytes(R10, size);
    b.emit_add_rsp(16);
}

/// Fills uninitialized storage at `[dst_reg]` from `local`, whose value is at
/// `[src_reg]`: move-only values are taken, others deep-cloned.
fn emit_transfer_local_at(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local: LoweredLocalId,
    type_id: LoweredTypeId,
    dst_reg: u8,
    src_reg: u8,
) -> BackendResult<()> {
    let size = ctx.layout.layout_of(type_id)?.size;
    if takes_last_use(ctx, em, local, type_id)? {
        emit_take_ending_at(em, local, dst_reg, src_reg, size);
        return Ok(());
    }
    if local_transfers_ownership(ctx, em, local, type_id)? {
        em.note_emptied(local);
        emit_take_value_at(&mut em.b, dst_reg, src_reg, size);
        return Ok(());
    }
    emit_deep_clone_value_at(ctx, &mut em.b, type_id, dst_reg, src_reg)
}

/// Replaces the value in the slot of `dst` with the one in the slot of `src`.
fn emit_assign_slot(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    dst: LoweredLocalId,
    src: LoweredLocalId,
    type_id: LoweredTypeId,
) -> BackendResult<()> {
    let (dst_off, src_off) = (em.local_off(dst)?, em.local_off(src)?);
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let same = ctx.layout.resolve_type_id(em.local_type(dst)?)? == resolved
        && ctx.layout.resolve_type_id(em.local_type(src)?)? == resolved;
    if same {
        emit_drop_local_slot(ctx, em, dst)?;
    }
    em.b.lea_rbp(R10, dst_off);
    em.b.lea_rbp(R11, src_off);
    if same {
        emit_transfer_local_at(ctx, em, src, type_id, R10, R11)
    } else {
        emit_assign_local_at(ctx, em, src, type_id, R10, R11)
    }
}

/// Replaces the value at `[dst_reg]` with the one `local` holds at
/// `[src_reg]`, taking move-only values and deep-cloning others.
fn emit_assign_local_at(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local: LoweredLocalId,
    type_id: LoweredTypeId,
    dst_reg: u8,
    src_reg: u8,
) -> BackendResult<()> {
    if takes_last_use(ctx, em, local, type_id)? {
        let size = ctx.layout.layout_of(type_id)?.size;
        if type_needs_drop(ctx, type_id)? {
            em.b.emit_sub_rsp(16);
            em.b.store_gpr_to_mem(RSP, 0, dst_reg, 8);
            em.b.store_gpr_to_mem(RSP, 8, src_reg, 8);
            emit_drop_value_at(ctx, &mut em.b, type_id, dst_reg)?;
            for (reg, off) in [(R10, 0), (R11, 8)] {
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(reg)),
                    Operand::Mem(mem_rsp(off, Some(64))),
                );
            }
            em.b.emit_add_rsp(16);
            emit_take_ending_at(em, local, R10, R11, size);
        } else {
            emit_take_ending_at(em, local, dst_reg, src_reg, size);
        }
        return Ok(());
    }
    let takes = local_transfers_ownership(ctx, em, local, type_id)?;
    if takes {
        em.note_emptied(local);
    }
    emit_replace_value_at(ctx, &mut em.b, type_id, dst_reg, src_reg, takes)
}

/// Alias-safe assignment of `[src_reg]` into `[dst_reg]`: clones/inc-refs source into a
/// temporary buffer before dropping the old destination value, then copies into destination.
fn emit_assign_value_at(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    dst_reg: u8,
    src_reg: u8,
) -> BackendResult<()> {
    emit_replace_value_at(ctx, b, type_id, dst_reg, src_reg, false)
}

/// Stages the source value, drops the destination and stores the staged value.
/// `take` empties the source instead of cloning it.
fn emit_replace_value_at(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    dst_reg: u8,
    src_reg: u8,
    take: bool,
) -> BackendResult<()> {
    let layout = ctx.layout.layout_of(type_id)?;
    if layout.size == 0 {
        return Ok(());
    }
    let has_rc = type_needs_drop(ctx, type_id)?;
    let has_vec = type_needs_clone(ctx, type_id)?;
    if !has_rc && !has_vec {
        b.emit_copy_bytes(dst_reg, src_reg, layout.size);
        return Ok(());
    }
    let tmp_bytes = align_up(layout.size, 16);
    let total_stack = 16 + tmp_bytes;
    b.emit_sub_rsp(total_stack);
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(0, Some(64))),
        Operand::Reg(reg64(dst_reg)),
    );
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(8, Some(64))),
        Operand::Reg(reg64(src_reg)),
    );

    // 1. Take or deep-clone / rc_inc source into stack temp at [rsp + 16].
    b.lea_base(R10, RSP, 16);
    b.emit2(
        "mov",
        Operand::Reg(reg64(R11)),
        Operand::Mem(mem_rsp(8, Some(64))),
    );
    if take {
        emit_take_value_at(b, R10, R11, layout.size);
    } else {
        emit_deep_clone_value_at(ctx, b, type_id, R10, R11)?;
    }

    // 2. Drop old destination value.
    if has_rc {
        b.emit2(
            "mov",
            Operand::Reg(reg64(R10)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        emit_drop_value_at(ctx, b, type_id, R10)?;
    }

    // 3. Move staged temp bytes into destination.
    b.emit2(
        "mov",
        Operand::Reg(reg64(R10)),
        Operand::Mem(mem_rsp(0, Some(64))),
    );
    b.lea_base(R11, RSP, 16);
    b.emit_copy_bytes(R10, R11, layout.size);
    b.emit_add_rsp(total_stack);
    Ok(())
}

/// Replaces each element of a freshly sliced vector at `[vec_addr_reg]` with a deep clone.
fn emit_deep_clone_vec_elements_in_place(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    vec_addr_reg: u8,
    elem_ty: LoweredTypeId,
) -> BackendResult<()> {
    let elem_layout = ctx.layout.layout_of(elem_ty)?;
    let stride = elem_layout.stride();
    if stride == 0 {
        return Ok(());
    }
    let tmp_bytes = align_up(elem_layout.size, 16);
    let stack = 32 + tmp_bytes;
    b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_base(vec_addr_reg, 8, Some(64))),
    );
    b.emit2(
        "mov",
        Operand::Reg(reg64(RCX)),
        Operand::Mem(mem_base(vec_addr_reg, 0, Some(64))),
    );
    b.emit_sub_rsp(stack);
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(8, Some(64))),
        Operand::Reg(reg64(RAX)),
    );
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(16, Some(64))),
        Operand::Reg(reg64(RCX)),
    );
    b.mov_ri(RAX, 0);
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(0, Some(64))),
        Operand::Reg(reg64(RAX)),
    );

    let loop_lbl = b.fresh_label("slc_cln");
    let done_lbl = b.fresh_label("slc_cln_d");
    b.label(loop_lbl.clone());
    b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(0, Some(64))),
    );
    b.emit2(
        "cmp",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(8, Some(64))),
    );
    b.jcc_label("jae", done_lbl.clone());
    b.mov_ri(RCX, stride as i64);
    b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
    b.emit2(
        "add",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(16, Some(64))),
    );
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(24, Some(64))),
        Operand::Reg(reg64(RAX)),
    );

    let clone_sym = ctx.queue_clone_type(elem_ty)?;
    b.lea_base(RDI, RSP, 32);
    b.mov_rr(RSI, RAX);
    b.call_sym(clone_sym);
    b.emit2(
        "mov",
        Operand::Reg(reg64(R10)),
        Operand::Mem(mem_rsp(24, Some(64))),
    );
    b.lea_base(R11, RSP, 32);
    b.emit_copy_bytes(R10, R11, elem_layout.size);

    b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(0, Some(64))),
    );
    b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(0, Some(64))),
        Operand::Reg(reg64(RAX)),
    );
    b.jmp_label(loop_lbl);
    b.label(done_lbl);
    b.emit_add_rsp(stack);
    Ok(())
}

pub fn emit_rc_inc_value_at(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    addr_reg: u8,
) -> BackendResult<()> {
    if owned_parts(ctx, type_id)? < SHARED_PARTS || !type_needs_drop(ctx, type_id)? {
        return emit_rc_inc_body(ctx, b, type_id, addr_reg);
    }
    let symbol = ctx.queue_inc_type(type_id)?;
    b.mov_rr(RDI, addr_reg);
    b.call_sym(symbol);
    Ok(())
}

fn emit_rc_inc_body(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    addr_reg: u8,
) -> BackendResult<()> {
    if !type_needs_drop(ctx, type_id)? {
        return Ok(());
    }
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let Some(ty) = ctx.workspace.type_table().get(resolved).cloned() else {
        return Ok(());
    };
    match ty {
        LoweredType::Builtin(LoweredBuiltinType::Str) => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.call_sym("fol_rt_str_retain");
            Ok(())
        }
        LoweredType::Routine(_) => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 8, Some(64))),
            );
            b.call_sym("fol_rt_closure_retain");
            Ok(())
        }
        LoweredType::Pointer {
            shared: true,
            weak: false,
            sync,
            ..
        } => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.call_sym(if sync {
                "fol_rt_arc_inc"
            } else {
                "fol_rt_rc_inc"
            });
            Ok(())
        }
        LoweredType::Pointer {
            weak: true, sync, ..
        } => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.call_sym(if sync {
                "fol_rt_arc_weak_downgrade"
            } else {
                "fol_rt_rc_weak_downgrade"
            });
            Ok(())
        }
        LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) } => {
            let shell = ctx.layout.shell_layout(resolved)?;
            let skip_lbl = b.fresh_label("inc_sh_skip");
            b.emit2(
                "cmp",
                Operand::Mem(mem_base(addr_reg, 0, Some(8))),
                Operand::Imm(0),
            );
            b.jcc_label("je", skip_lbl.clone());
            b.lea_base(R10, addr_reg, shell.payload_offset as i64);
            emit_rc_inc_value_at(ctx, b, inner, R10)?;
            b.label(skip_lbl);
            Ok(())
        }
        LoweredType::Record { .. } | LoweredType::ForeignRecord { .. } => {
            let rec = ctx.layout.record_layout(type_id)?;
            b.emit_sub_rsp(16);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(addr_reg)),
            );
            for field in &rec.fields {
                if type_needs_drop(ctx, field.type_id)? {
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(R10)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    b.lea_base(R10, R10, field.offset as i64);
                    emit_rc_inc_value_at(ctx, b, field.type_id, R10)?;
                }
            }
            b.emit_add_rsp(16);
            Ok(())
        }
        LoweredType::Entry { .. } => {
            let entry = ctx.layout.entry_layout(type_id)?;
            b.emit_sub_rsp(16);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(addr_reg)),
            );
            let done_lbl = b.fresh_label("inc_ent_done");
            for v in &entry.variants {
                if let Some(pay_ty) = v.payload_type {
                    if type_needs_drop(ctx, pay_ty)? {
                        let next_lbl = b.fresh_label("inc_ent_next");
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(R10)),
                            Operand::Mem(mem_rsp(0, Some(64))),
                        );
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(RAX)),
                            Operand::Mem(mem_base(R10, 0, Some(64))),
                        );
                        b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(v.tag));
                        b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                        b.jcc_label("jne", next_lbl.clone());
                        b.lea_base(R10, R10, v.payload_offset as i64);
                        emit_rc_inc_value_at(ctx, b, pay_ty, R10)?;
                        b.jmp_label(done_lbl.clone());
                        b.label(next_lbl);
                    }
                }
            }
            b.label(done_lbl);
            b.emit_add_rsp(16);
            Ok(())
        }
        LoweredType::Array {
            element_type,
            size: Some(n),
        } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            b.emit_sub_rsp(32);
            b.mov_ri(RAX, 0);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.mov_ri(RAX, n as i64);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(8, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(16, Some(64))),
                Operand::Reg(reg64(addr_reg)),
            );
            let loop_lbl = b.fresh_label("inc_arr");
            let done_lbl = b.fresh_label("inc_arr_d");
            b.label(loop_lbl.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.jcc_label("jae", done_lbl.clone());
            b.mov_ri(RCX, stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2(
                "add",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(16, Some(64))),
            );
            let inc_sym = ctx.queue_inc_type(element_type)?;
            b.mov_rr(RDI, RAX);
            b.call_sym(inc_sym);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            b.emit_add_rsp(32);
            Ok(())
        }
        LoweredType::Vector { element_type } | LoweredType::Sequence { element_type } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            b.emit_sub_rsp(32);
            b.mov_ri(RAX, 0);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(addr_reg, 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(8, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(16, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            let loop_lbl = b.fresh_label("inc_vec");
            let done_lbl = b.fresh_label("inc_vec_d");
            b.label(loop_lbl.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.jcc_label("jae", done_lbl.clone());
            b.mov_ri(RCX, stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2(
                "add",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(16, Some(64))),
            );
            let inc_sym = ctx.queue_inc_type(element_type)?;
            b.mov_rr(RDI, RAX);
            b.call_sym(inc_sym);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            b.emit_add_rsp(32);
            Ok(())
        }
        _ => Ok(()),
    }
}

fn emit_rc_inc_recoverable_at(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    ok_ty: Option<LoweredTypeId>,
    err_ty: LoweredTypeId,
    slot_off: i64,
) -> BackendResult<()> {
    let ok_rc = match ok_ty {
        Some(t) => type_needs_drop(ctx, t)?,
        None => false,
    };
    let err_rc = type_needs_drop(ctx, err_ty)?;
    if !ok_rc && !err_rc {
        return Ok(());
    }
    let rec = ctx.layout.recover_layout(ok_ty, err_ty)?;
    let err_lbl = b.fresh_label("inc_rec_err");
    let done_lbl = b.fresh_label("inc_rec_done");
    b.emit2(
        "cmp",
        Operand::Mem(mem_rbp(slot_off, Some(8))),
        Operand::Imm(0),
    );
    b.jcc_label("jne", err_lbl.clone());
    if let Some(ot) = ok_ty {
        if ok_rc {
            b.lea_rbp(R10, slot_off + rec.payload_offset as i64);
            emit_rc_inc_value_at(ctx, b, ot, R10)?;
        }
    }
    b.jmp_label(done_lbl.clone());
    b.label(err_lbl);
    if err_rc {
        b.lea_rbp(R10, slot_off + rec.payload_offset as i64);
        emit_rc_inc_value_at(ctx, b, err_ty, R10)?;
    }
    b.label(done_lbl);
    Ok(())
}

pub fn emit_drop_value_at(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    addr_reg: u8,
) -> BackendResult<()> {
    if owned_parts(ctx, type_id)? < SHARED_PARTS || !type_needs_drop(ctx, type_id)? {
        return emit_drop_body(ctx, b, type_id, addr_reg);
    }
    b.mov_rr(RDI, addr_reg);
    emit_drop_call(ctx, b, type_id)?;
    Ok(())
}

fn emit_drop_body(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    addr_reg: u8,
) -> BackendResult<()> {
    if !type_needs_drop(ctx, type_id)? {
        return Ok(());
    }
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let Some(ty) = ctx.workspace.type_table().get(resolved).cloned() else {
        return Ok(());
    };
    match ty {
        LoweredType::Builtin(LoweredBuiltinType::Str) => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(addr_reg, 0, RAX, 8);
            b.store_gpr_to_mem(addr_reg, 8, RAX, 8);
            b.call_sym("fol_rt_str_release");
            Ok(())
        }
        LoweredType::Routine(_) => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 8, Some(64))),
            );
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(addr_reg, 8, RAX, 8);
            b.call_sym("fol_rt_closure_drop");
            Ok(())
        }
        LoweredType::Owned { inner }
        | LoweredType::Pointer {
            target: inner,
            shared: false,
            weak: false,
            raw: false,
            ..
        } => {
            let inner_layout = ctx.layout.layout_of(inner)?;
            let skip_lbl = b.fresh_label("ownd_skip");
            b.emit_sub_rsp(16);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            b.jcc_label("jz", skip_lbl.clone());
            b.store_gpr_to_mem(RSP, 0, RAX, 8);
            b.mov_ri(RCX, 0);
            b.store_gpr_to_mem(addr_reg, 0, RCX, 8);
            if type_needs_drop(ctx, inner)? {
                b.mov_rr(RDI, RAX);
                emit_drop_call(ctx, b, inner)?;
            }
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.mov_ri(RSI, inner_layout.size as i64);
            b.mov_ri(RDX, inner_layout.align.max(1) as i64);
            b.call_sym("fol_rt_free");
            b.label(skip_lbl);
            b.emit_add_rsp(16);
            Ok(())
        }
        LoweredType::Set { member_types } => {
            let [element_type] = member_types.as_slice() else {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "heterogeneous sets are unsupported",
                ));
            };
            let element_type = *element_type;
            let skip_lbl = b.fresh_label("setd_skip");
            b.emit_sub_rsp(16);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            b.jcc_label("jz", skip_lbl.clone());
            b.store_gpr_to_mem(RSP, 0, RAX, 8);
            b.mov_ri(RCX, 0);
            b.store_gpr_to_mem(addr_reg, 0, RCX, 8);
            if type_needs_drop(ctx, element_type)? {
                let elem_layout = ctx.layout.layout_of(element_type)?;
                let buf_bytes = align_up(elem_layout.size.max(1), 16);
                // [rsp+0]=idx, [rsp+8]=len, [rsp+16..]=elem_buf; saved set_ptr at [rsp+16+buf_bytes]
                let stack = 16 + buf_bytes;
                b.emit_sub_rsp(stack);
                b.mov_rr(RDI, RAX);
                b.call_sym("fol_rt_set_len");
                b.store_gpr_to_mem(RSP, 8, RAX, 8);
                b.mov_ri(RAX, 0);
                b.store_gpr_to_mem(RSP, 0, RAX, 8);
                let lp = b.fresh_label("setd_lp");
                let dn = b.fresh_label("setd_dn");
                b.label(lp.clone());
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.emit2(
                    "cmp",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(8, Some(64))),
                );
                b.jcc_label("jae", dn.clone());
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(stack as i64, Some(64))),
                );
                b.mov_rr(RSI, RAX);
                b.lea_base(RDX, RSP, 16);
                b.call_sym("fol_rt_set_get_at");
                b.lea_base(RDI, RSP, 16);
                emit_drop_call(ctx, b, element_type)?;
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                b.store_gpr_to_mem(RSP, 0, RAX, 8);
                b.jmp_label(lp);
                b.label(dn);
                b.emit_add_rsp(stack);
            }
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.call_sym("fol_rt_set_free");
            b.label(skip_lbl);
            b.emit_add_rsp(16);
            Ok(())
        }
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            let skip_lbl = b.fresh_label("mapd_skip");
            b.emit_sub_rsp(16);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            b.jcc_label("jz", skip_lbl.clone());
            b.store_gpr_to_mem(RSP, 0, RAX, 8);
            b.mov_ri(RCX, 0);
            b.store_gpr_to_mem(addr_reg, 0, RCX, 8);
            emit_drop_map_contents_from_rsp0(ctx, b, key_type, value_type)?;
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.call_sym("fol_rt_map_free");
            b.label(skip_lbl);
            b.emit_add_rsp(16);
            Ok(())
        }
        LoweredType::Relation { .. } => {
            let skip_lbl = b.fresh_label("reld_skip");
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
            b.jcc_label("jz", skip_lbl.clone());
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(addr_reg, 0, RAX, 8);
            b.call_sym("fol_rt_rel_drop");
            b.label(skip_lbl);
            Ok(())
        }
        LoweredType::Pointer {
            target,
            shared: true,
            weak: false,
            sync,
            ..
        } => {
            let skip_lbl = b.fresh_label("rcd_skip");
            b.emit_sub_rsp(16);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            b.jcc_label("jz", skip_lbl.clone());
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.mov_ri(RCX, 0);
            b.store_gpr_to_mem(addr_reg, 0, RCX, 8);
            b.mov_rr(RDI, RAX);
            b.call_sym(if sync {
                "fol_rt_arc_dec"
            } else {
                "fol_rt_rc_dec"
            });
            b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
            b.jcc_label("jz", skip_lbl.clone());
            // Strong count reached 0: drop inner pointee before releasing the strong-side weak ref.
            if type_needs_drop(ctx, target)? {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                emit_drop_call(ctx, b, target)?;
            }
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.call_sym(if sync {
                "fol_rt_arc_weak_dec"
            } else {
                "fol_rt_rc_weak_dec"
            });
            b.label(skip_lbl);
            b.emit_add_rsp(16);
            Ok(())
        }
        LoweredType::Pointer {
            weak: true, sync, ..
        } => {
            let skip_lbl = b.fresh_label("rcw_skip");
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
            b.jcc_label("jz", skip_lbl.clone());
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(addr_reg, 0, RAX, 8);
            b.call_sym(if sync {
                "fol_rt_arc_weak_dec"
            } else {
                "fol_rt_rc_weak_dec"
            });
            b.label(skip_lbl);
            Ok(())
        }
        LoweredType::Channel { .. }
        | LoweredType::ChannelSender { .. }
        | LoweredType::ChannelReceiver { .. }
        | LoweredType::Eventual { .. } => {
            let drop_sym = match ty {
                LoweredType::Channel { .. } => "fol_rt_chan_drop",
                LoweredType::ChannelSender { .. } => "fol_rt_sender_drop",
                LoweredType::ChannelReceiver { .. } => "fol_rt_receiver_drop",
                LoweredType::Eventual { .. } => "fol_rt_eventual_drop",
                _ => unreachable!(),
            };
            let skip_lbl = b.fresh_label("hnd_drp_sk");
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
            b.jcc_label("jz", skip_lbl.clone());
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(addr_reg, 0, RAX, 8);
            b.call_sym(drop_sym);
            b.label(skip_lbl);
            Ok(())
        }
        LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) } => {
            let shell = ctx.layout.shell_layout(resolved)?;
            let skip_lbl = b.fresh_label("drp_sh_skip");
            b.emit2(
                "cmp",
                Operand::Mem(mem_base(addr_reg, 0, Some(8))),
                Operand::Imm(0),
            );
            b.jcc_label("je", skip_lbl.clone());
            b.emit2(
                "mov",
                Operand::Mem(mem_base(addr_reg, 0, Some(8))),
                Operand::Imm(0),
            );
            b.lea_base(R10, addr_reg, shell.payload_offset as i64);
            emit_drop_value_at(ctx, b, inner, R10)?;
            b.label(skip_lbl);
            Ok(())
        }
        LoweredType::Record { .. } | LoweredType::ForeignRecord { .. } => {
            let rec = ctx.layout.record_layout(type_id)?;
            b.emit_sub_rsp(16);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(addr_reg)),
            );
            for field in &rec.fields {
                if type_needs_drop(ctx, field.type_id)? {
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(R10)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    b.lea_base(R10, R10, field.offset as i64);
                    emit_drop_value_at(ctx, b, field.type_id, R10)?;
                }
            }
            b.emit_add_rsp(16);
            Ok(())
        }
        LoweredType::Entry { .. } => {
            let entry = ctx.layout.entry_layout(type_id)?;
            b.emit_sub_rsp(16);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(addr_reg)),
            );
            let done_lbl = b.fresh_label("drp_ent_done");
            for v in &entry.variants {
                if let Some(pay_ty) = v.payload_type {
                    if type_needs_drop(ctx, pay_ty)? {
                        let next_lbl = b.fresh_label("drp_ent_next");
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(R10)),
                            Operand::Mem(mem_rsp(0, Some(64))),
                        );
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(RAX)),
                            Operand::Mem(mem_base(R10, 0, Some(64))),
                        );
                        b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(v.tag));
                        b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                        b.jcc_label("jne", next_lbl.clone());
                        b.lea_base(R10, R10, v.payload_offset as i64);
                        emit_drop_value_at(ctx, b, pay_ty, R10)?;
                        b.jmp_label(done_lbl.clone());
                        b.label(next_lbl);
                    }
                }
            }
            b.label(done_lbl);
            b.emit_add_rsp(16);
            Ok(())
        }
        LoweredType::Array {
            element_type,
            size: Some(n),
        } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            b.emit_sub_rsp(32);
            b.mov_ri(RAX, 0);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.mov_ri(RAX, n as i64);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(8, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(16, Some(64))),
                Operand::Reg(reg64(addr_reg)),
            );
            let loop_lbl = b.fresh_label("drp_arr");
            let done_lbl = b.fresh_label("drp_arr_done");
            b.label(loop_lbl.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.jcc_label("jae", done_lbl.clone());
            b.mov_ri(RCX, stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2(
                "add",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(16, Some(64))),
            );
            b.mov_rr(R10, RAX);
            emit_drop_value_at(ctx, b, element_type, R10)?;
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            b.emit_add_rsp(32);
            Ok(())
        }
        LoweredType::Vector { element_type } | LoweredType::Sequence { element_type } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            // [rsp+0]=index, [rsp+8]=len, [rsp+16]=buffer, [rsp+24]=capacity.
            b.emit_sub_rsp(32);
            b.mov_ri(RCX, 0);
            b.store_gpr_to_mem(RSP, 0, RCX, 8);
            for (header_off, stack_off) in [(8, 8), (0, 16), (16, 24)] {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(addr_reg, header_off, Some(64))),
                );
                b.store_gpr_to_mem(RSP, stack_off, RAX, 8);
            }
            // Empty the header so a second drop is a no-op.
            b.store_gpr_to_mem(addr_reg, 8, RCX, 8);
            b.store_gpr_to_mem(addr_reg, 16, RCX, 8);
            if type_needs_drop(ctx, element_type)? {
                let loop_lbl = b.fresh_label("drp_vec");
                let done_lbl = b.fresh_label("drp_vec_done");
                b.label(loop_lbl.clone());
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                b.emit2(
                    "cmp",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(8, Some(64))),
                );
                b.jcc_label("jae", done_lbl.clone());
                b.mov_ri(RCX, stride as i64);
                b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.emit2(
                    "add",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(16, Some(64))),
                );
                b.mov_rr(RDI, RAX);
                emit_drop_call(ctx, b, element_type)?;
                b.emit2("add", Operand::Mem(mem_rsp(0, Some(64))), Operand::Imm(1));
                b.jmp_label(loop_lbl);
                b.label(done_lbl);
            }
            if stride > 0 {
                let empty_lbl = b.fresh_label("drp_vec_empty");
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RSI)),
                    Operand::Mem(mem_rsp(24, Some(64))),
                );
                b.emit2("test", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RSI)));
                b.jcc_label("jz", empty_lbl.clone());
                b.mov_ri(RCX, stride as i64);
                b.emit2("imul", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RCX)));
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(16, Some(64))),
                );
                b.mov_ri(RDX, elem_layout.align.max(1) as i64);
                b.call_sym("fol_rt_free");
                b.label(empty_lbl);
            }
            b.emit_add_rsp(32);
            Ok(())
        }
        _ => Ok(()),
    }
}

fn emit_drop_map_contents_from_rsp0(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    key_type: LoweredTypeId,
    value_type: LoweredTypeId,
) -> BackendResult<()> {
    let drop_keys = type_needs_drop(ctx, key_type)?;
    let drop_vals = type_needs_drop(ctx, value_type)?;
    if !drop_keys && !drop_vals {
        return Ok(());
    }
    for (do_drop, item_ty, extract_sym) in [
        (drop_keys, key_type, "fol_rt_map_keys"),
        (drop_vals, value_type, "fol_rt_map_values"),
    ] {
        if !do_drop {
            continue;
        }
        let item_layout = ctx.layout.layout_of(item_ty)?;
        let stride = item_layout.stride();
        let align = item_layout.align.max(1);
        // [rsp+0]=idx, [rsp+8..32]=vec(24), caller's saved map_ptr is at [rsp+32]
        b.emit_sub_rsp(32);
        b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(32, Some(64))),
        );
        b.lea_base(RSI, RSP, 8);
        b.call_sym(extract_sym);
        b.mov_ri(RAX, 0);
        b.store_gpr_to_mem(RSP, 0, RAX, 8);

        let lp = b.fresh_label("mdrp_lp");
        let dn = b.fresh_label("mdrp_dn");
        b.label(lp.clone());
        b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        b.emit2(
            "cmp",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp(8 + 8, Some(64))),
        );
        b.jcc_label("jae", dn.clone());
        b.mov_ri(RCX, stride as i64);
        b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
        b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(8, Some(64))),
        );
        b.emit2("add", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RAX)));
        emit_drop_call(ctx, b, item_ty)?;
        b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
        b.store_gpr_to_mem(RSP, 0, RAX, 8);
        b.jmp_label(lp);
        b.label(dn);
        emit_free_cvec_at_rsp(b, 8, stride, align);
        b.emit_add_rsp(32);
    }
    Ok(())
}

pub fn emit_all_type_helpers(ctx: &mut ModuleContext<'_>) -> BackendResult<()> {
    while !ctx.pending_drop_types.is_empty()
        || !ctx.pending_drop_recovers.is_empty()
        || !ctx.pending_inc_types.is_empty()
        || !ctx.pending_clone_types.is_empty()
        || !ctx.pending_cmp_types.is_empty()
        || !ctx.pending_ord_types.is_empty()
        || !ctx.pending_fmt_types.is_empty()
        || !ctx.pending_default_types.is_empty()
    {
        while let Some(ty) = ctx.pending_drop_types.pop() {
            if is_recursive(ctx, ty)? {
                emit_level_type_fns(ctx, ty, false)?;
                continue;
            }
            let sym = ModuleContext::drop_type_symbol(ty);
            let mut b = FnBuilder::new(sym.clone());
            b.straight = ctx.optimizes;
            b.emit_prologue(0);
            b.mov_rr(R10, RDI);
            emit_drop_body(ctx, &mut b, ty, R10)?;
            b.emit_epilogue(0);
            add_helper(
                ctx,
                make_asma_function(sym, false, b.items),
                CallShape::of(1, false),
            );
        }
        while let Some((ok_ty, err_ty)) = ctx.pending_drop_recovers.pop() {
            let sym = ModuleContext::drop_recover_symbol(ok_ty, err_ty);
            let rec = ctx.layout.recover_layout(ok_ty, err_ty)?;
            let ok_rc = ok_ty
                .map(|t| type_needs_drop(ctx, t))
                .transpose()?
                .unwrap_or(false);
            let err_rc = type_needs_drop(ctx, err_ty)?;
            let mut b = FnBuilder::new(sym.clone());
            b.straight = ctx.optimizes;
            b.emit_prologue(0);
            let err_lbl = b.fresh_label("drec_err");
            let done_lbl = b.fresh_label("drec_done");
            b.emit2(
                "cmp",
                Operand::Mem(mem_base(RDI, 0, Some(8))),
                Operand::Imm(0),
            );
            b.jcc_label("jne", err_lbl.clone());
            if let Some(ot) = ok_ty {
                if ok_rc {
                    b.lea_base(R10, RDI, rec.payload_offset as i64);
                    emit_drop_value_at(ctx, &mut b, ot, R10)?;
                }
            }
            b.jmp_label(done_lbl.clone());
            b.label(err_lbl);
            if err_rc {
                b.lea_base(R10, RDI, rec.payload_offset as i64);
                emit_drop_value_at(ctx, &mut b, err_ty, R10)?;
            }
            b.label(done_lbl);
            b.emit_epilogue(0);
            add_helper(
                ctx,
                make_asma_function(sym, false, b.items),
                CallShape::of(1, false),
            );
        }
        while let Some(ty) = ctx.pending_inc_types.pop() {
            let sym = ModuleContext::inc_type_symbol(ty);
            let mut b = FnBuilder::new(sym.clone());
            b.straight = ctx.optimizes;
            b.emit_prologue(0);
            b.mov_rr(R10, RDI);
            emit_rc_inc_body(ctx, &mut b, ty, R10)?;
            b.emit_epilogue(0);
            add_helper(
                ctx,
                make_asma_function(sym, false, b.items),
                CallShape::of(1, false),
            );
        }
        while let Some(ty) = ctx.pending_clone_types.pop() {
            if is_recursive(ctx, ty)? {
                emit_level_type_fns(ctx, ty, true)?;
                continue;
            }
            let sym = ModuleContext::clone_type_symbol(ty);
            let mut b = FnBuilder::new(sym.clone());
            b.straight = ctx.optimizes;
            b.emit_prologue(0);
            b.mov_rr(R10, RDI);
            b.mov_rr(R11, RSI);
            emit_clone_body(ctx, &mut b, ty, R10, R11)?;
            b.emit_epilogue(0);
            add_helper(
                ctx,
                make_asma_function(sym, false, b.items),
                CallShape::of(2, false),
            );
        }
        while let Some(ty) = ctx.pending_cmp_types.pop() {
            let func = helpers::emit_cmp_type_fn(ctx, ty)?;
            add_helper(ctx, func, CallShape::of(2, true));
        }
        while let Some(ty) = ctx.pending_ord_types.pop() {
            let func = helpers::emit_ord_type_fn(ctx, ty)?;
            add_helper(ctx, func, CallShape::of(2, true));
        }
        while let Some(ty) = ctx.pending_fmt_types.pop() {
            let func = helpers::emit_fmt_type_fn(ctx, ty)?;
            ctx.text.functions.push(func);
        }
        while let Some(ty) = ctx.pending_default_types.pop() {
            let func = emit_default_type_fn(ctx, ty)?;
            add_helper(ctx, func, CallShape::of(1, false));
        }
    }
    Ok(())
}

fn emit_assign_recoverable_local(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    dst_local: LoweredLocalId,
    ok_ty: Option<LoweredTypeId>,
    err_ty: LoweredTypeId,
    dst_off: i64,
    src_off: i64,
) -> BackendResult<()> {
    emit_drop_local_slot(ctx, em, dst_local)?;
    let rec = ctx.layout.recover_layout(ok_ty, err_ty)?;
    let ok_has_vec = ok_ty
        .map(|t| type_needs_clone(ctx, t))
        .transpose()?
        .unwrap_or(false);
    let err_has_vec = type_needs_clone(ctx, err_ty)?;

    if ok_has_vec || err_has_vec {
        em.b.emit2(
            "mov",
            Operand::Reg(reg8(RAX)),
            Operand::Mem(mem_rbp(src_off, Some(8))),
        );
        em.b.store_gpr_to_mem(RBP, dst_off, RAX, 1);
        let err_lbl = em.b.fresh_label("rec_cp_err");
        let done_lbl = em.b.fresh_label("rec_cp_done");
        em.b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
        em.b.jcc_label("jnz", err_lbl.clone());
        if let Some(ot) = ok_ty {
            em.b.lea_rbp(R10, dst_off + rec.payload_offset as i64);
            em.b.lea_rbp(R11, src_off + rec.payload_offset as i64);
            emit_deep_clone_value_at(ctx, &mut em.b, ot, R10, R11)?;
        }
        em.b.jmp_label(done_lbl.clone());
        em.b.label(err_lbl);
        em.b.lea_rbp(R10, dst_off + rec.payload_offset as i64);
        em.b.lea_rbp(R11, src_off + rec.payload_offset as i64);
        emit_deep_clone_value_at(ctx, &mut em.b, err_ty, R10, R11)?;
        em.b.label(done_lbl);
    } else {
        em.b.lea_rbp(R10, dst_off);
        em.b.lea_rbp(R11, src_off);
        em.b.emit_copy_bytes(R10, R11, rec.size);
        emit_rc_inc_recoverable_at(ctx, &mut em.b, ok_ty, err_ty, dst_off)?;
    }
    Ok(())
}

/// Whether any local of the routine is dropped when it returns.
fn routine_owns_values(ctx: &ModuleContext<'_>, em: &RoutineEmitter<'_>) -> BackendResult<bool> {
    if !em.frame.mutex_guard_offsets.is_empty() {
        return Ok(true);
    }
    for local in em.routine.locals.iter() {
        let owns = match local.type_id {
            Some(ty) => type_needs_drop(ctx, ty)?,
            None => false,
        };
        let owns_error = match em.routine.recoverable_error_type(local.id) {
            Some(err_ty) => type_needs_drop(ctx, err_ty)?,
            None => false,
        };
        if owns || owns_error {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a fault in the routine, or in one it calls, can strand something.
fn needs_cleanup_record(ctx: &ModuleContext<'_>, em: &RoutineEmitter<'_>) -> BackendResult<bool> {
    let starts_task = em.routine.instructions.iter().any(|instr| {
        matches!(
            instr.kind,
            LoweredInstrKind::SpawnCall { .. } | LoweredInstrKind::AsyncCall { .. }
        )
    });
    let panics_with_value = em.routine.blocks.iter().any(|block| {
        matches!(
            block.terminator,
            Some(LoweredTerminator::Panic { value: Some(_), .. })
        )
    });
    Ok(starts_task || panics_with_value || routine_owns_values(ctx, em)?)
}

/// Extends the frame by a cleanup record and links it to the running attempt.
fn emit_cleanup_enter(em: &mut RoutineEmitter<'_>) {
    em.frame.frame_size += CLEANUP_RECORD_BYTES;
    let record_off = -(16 + em.frame.frame_size as i64);
    em.cleanup_off = Some(record_off);
    em.b.lea_rbp(RAX, record_off);
    em.b.lea_sym(R10, cleanup_symbol(em));
    em.b.store_gpr_to_mem(RAX, CLEANUP_ROUTINE, R10, 8);
    em.b.call_sym("__fol_rt_cleanup_enter");
}

fn cleanup_symbol(em: &RoutineEmitter<'_>) -> String {
    format!("{}__cleanup", em.b.fn_name)
}

/// Unlinks the routine's cleanup record, using only `R10` and `R11`.
fn emit_cleanup_leave(em: &mut RoutineEmitter<'_>) {
    let Some(record_off) = em.cleanup_off else {
        return;
    };
    let outside = em.b.fresh_label("cleanup_out");
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(R11)),
        Operand::Mem(mem_rbp(record_off + CLEANUP_ATTEMPT, Some(64))),
    );
    em.b.emit2("test", Operand::Reg(reg64(R11)), Operand::Reg(reg64(R11)));
    em.b.jcc_label("jz", outside.clone());
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(R10)),
        Operand::Mem(mem_rbp(record_off, Some(64))),
    );
    em.b.store_gpr_to_mem(R11, ATTEMPT_CLEANUPS, R10, 8);
    em.b.label(outside);
}

/// Leaves the value in `value_reg`, which no local owns, to `drop_sym` in case
/// of a fault. Uses `R10`.
fn emit_cleanup_hold(em: &mut RoutineEmitter<'_>, value_reg: u8, drop_sym: String) {
    if let Some(record_off) = em.cleanup_off {
        em.b.store_gpr_to_mem(RBP, record_off + CLEANUP_PENDING, value_reg, 8);
        em.b.lea_sym(R10, drop_sym);
        em.b.store_gpr_to_mem(RBP, record_off + CLEANUP_PENDING_DROP, R10, 8);
    }
}

/// Ends `emit_cleanup_hold`, once the value has an owner.
fn emit_cleanup_release(em: &mut RoutineEmitter<'_>) {
    if let Some(record_off) = em.cleanup_off {
        em.b.emit2(
            "mov",
            Operand::Mem(mem_rbp(record_off + CLEANUP_PENDING_DROP, Some(64))),
            Operand::Imm(0),
        );
    }
}

/// Whether the local is a lock or an end of a task or channel.
fn is_handle_local(
    ctx: &ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    local: LoweredLocalId,
) -> BackendResult<bool> {
    if em.is_mutex_local(local) {
        return Ok(true);
    }
    if em.routine.recoverable_error_type(local).is_some() {
        return Ok(false);
    }
    holds_handle(ctx, em.routine, local)
}

/// Whether the type of the local is an end of a task or channel.
fn holds_handle(
    ctx: &ModuleContext<'_>,
    routine: &LoweredRoutine,
    local: LoweredLocalId,
) -> BackendResult<bool> {
    let Some(ty) = routine.locals.get(local).and_then(|l| l.type_id) else {
        return Ok(false);
    };
    Ok(matches!(
        ctx.workspace
            .type_table()
            .get(ctx.layout.resolve_type_id(ty)?),
        Some(
            LoweredType::Channel { .. }
                | LoweredType::ChannelSender { .. }
                | LoweredType::ChannelReceiver { .. }
                | LoweredType::Eventual { .. }
        )
    ))
}

/// What the elements of a vector are.
fn shape_of_elements(ctx: &mut ModuleContext<'_>, elem_ty: LoweredTypeId) -> BackendResult<Shape> {
    let resolved = ctx.layout.resolve_type_id(elem_ty)?;
    let is_number = matches!(
        ctx.workspace.type_table().get(resolved),
        Some(LoweredType::Builtin(
            LoweredBuiltinType::Int(_)
                | LoweredBuiltinType::Float(_)
                | LoweredBuiltinType::Bool
                | LoweredBuiltinType::Char(_)
        ))
    );
    let region = if is_number {
        Region::Numbers
    } else if type_needs_clone(ctx, elem_ty)? || type_needs_drop(ctx, elem_ty)? {
        Region::Records
    } else {
        Region::Plain
    };
    Ok(Shape(region, ctx.layout.layout_of(elem_ty)?.stride()))
}

/// Whether a borrow is one of a record or container.
fn leads_to_record(ctx: &ModuleContext<'_>, ty: LoweredTypeId) -> BackendResult<bool> {
    let table = ctx.workspace.type_table();
    let Some(LoweredType::Borrowed { inner, .. }) = table.get(ctx.layout.resolve_type_id(ty)?)
    else {
        return Ok(false);
    };
    Ok(matches!(
        table.get(ctx.layout.resolve_type_id(*inner)?),
        Some(
            LoweredType::Record { .. }
                | LoweredType::Vector { .. }
                | LoweredType::Sequence { .. }
                | LoweredType::Builtin(LoweredBuiltinType::Str)
        )
    ))
}

const ARG_REGS: [u8; 6] = [RDI, RSI, RDX, RCX, R8, R9];

/// The registers that hold the addresses of lent parameters that fit.
fn lent_registers(
    ctx: &ModuleContext<'_>,
    abi: &RoutineAbi,
    fits: impl Fn(LoweredTypeId) -> BackendResult<bool>,
) -> BackendResult<u32> {
    let mut lent = 0;
    for param in &abi.params {
        if let ParamLoc::RegGpr(at) = param.loc {
            if !param.is_mutex && ctx.is_borrowed_type(param.type_id)? && fits(param.type_id)? {
                lent |= 1 << ARG_REGS[at as usize];
            }
        }
    }
    Ok(lent)
}

/// The memory that lent parameters lead to. The place for the result may lie in
/// it as well.
fn lent_memory(ctx: &mut ModuleContext<'_>, abi: &RoutineAbi) -> BackendResult<Vec<Reach>> {
    let mut reaches = Vec::new();
    let registers = lent_registers(ctx, abi, |ty| leads_to_record(ctx, ty))?;
    for param in &abi.params {
        let ParamLoc::RegGpr(at) = param.loc else {
            continue;
        };
        let reg = ARG_REGS[at as usize];
        let ty = ctx.layout.resolve_type_id(param.type_id)?;
        let (inner, mutable) = match ctx.workspace.type_table().get(ty) {
            Some(LoweredType::Borrowed { inner, mutable }) if registers >> reg & 1 != 0 => {
                (*inner, *mutable)
            }
            _ => continue,
        };
        reaches.push(Reach {
            reg,
            size: ctx.layout.layout_of(inner)?.size,
            steady: !mutable && !abi.has_sret,
        });
    }
    Ok(reaches)
}

/// Emits the function that drops what the routine owns when an attempt gives it
/// up. It gets the record and works in the routine's frame. Once memory was
/// exhausted it drops only handles, which are never half built.
fn emit_routine_cleanup(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    record_off: i64,
) -> BackendResult<Function> {
    let name = cleanup_symbol(em);
    let body = std::mem::replace(&mut em.b, FnBuilder::new(name.clone()));
    em.b.emit_prologue(0);
    em.b.lea_base(RBP, RDI, -record_off);
    em.owned = OwnedPlan::default();
    let mut handles = Vec::new();
    let mut values = Vec::new();
    for local in em.routine.locals.iter() {
        if is_handle_local(ctx, em, local.id)? {
            handles.push(local.id);
        } else {
            values.push(local.id);
        }
    }
    for local in handles {
        emit_drop_local_slot(ctx, em, local)?;
    }
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(R11)),
        Operand::Mem(mem_rbp(record_off + CLEANUP_ATTEMPT, Some(64))),
    );
    em.b.emit2(
        "cmp",
        Operand::Mem(mem_base(R11, ATTEMPT_EXHAUSTED, Some(64))),
        Operand::Imm(0),
    );
    let done = em.b.epilogue_label.clone();
    em.b.jcc_label("jne", done);
    for local in values {
        emit_drop_local_slot(ctx, em, local)?;
    }
    em.b.lea_rbp(RDI, record_off);
    em.b.call_sym("__fol_rt_cleanup_pending");
    em.b.emit_epilogue(0);
    let cleanup = std::mem::replace(&mut em.b, body);
    Ok(make_asma_function(name, false, cleanup.items))
}

/// The locals of a routine whose slots own memory.
fn slot_owners(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
) -> BackendResult<Rc<[LoweredLocalId]>> {
    if let Some(owners) = &em.owners {
        return Ok(Rc::clone(owners));
    }
    let mut owners = Vec::new();
    for local in em.routine.locals.iter() {
        if em.is_mutex_local(local.id) || local_owns(ctx, em.routine, local.id)? {
            owners.push(local.id);
        }
    }
    let owners = Rc::from(owners);
    em.owners = Some(Rc::clone(&owners));
    Ok(owners)
}

fn emit_drop_all_rc_locals_on_exit(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
) -> BackendResult<()> {
    let owners = slot_owners(ctx, em)?;
    let owners = owners.iter().copied();
    let local_ids: Vec<_> = owners.filter(|&id| !em.is_empty_slot(id)).collect();
    if em.cleanup_off.is_none() && local_ids.is_empty() {
        return Ok(());
    }
    let save_ret = matches!(em.frame.abi.return_loc, ReturnLoc::GprRax | ReturnLoc::Xmm0);
    if save_ret {
        em.b.emit_sub_rsp(16);
        match em.frame.abi.return_loc {
            ReturnLoc::GprRax => {
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(0, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
            }
            ReturnLoc::Xmm0 => {
                em.b.store_xmm_to_mem(RSP, 0, 0, 64);
            }
            _ => {}
        }
    }
    for lid in local_ids {
        emit_drop_local_slot(ctx, em, lid)?;
    }
    emit_cleanup_leave(em);
    if save_ret {
        match em.frame.abi.return_loc {
            ReturnLoc::GprRax => {
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
            }
            ReturnLoc::Xmm0 => {
                em.b.load_xmm_from_mem(0, RSP, 0, 64);
            }
            _ => {}
        }
        em.b.emit_add_rsp(16);
    }
    Ok(())
}

fn emit_load_place_base_addr(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    base: LoweredLocalId,
    dst_reg: u8,
) -> BackendResult<LoweredTypeId> {
    let mut ty = em.local_type(base)?;
    if em.is_mutex_local(base) {
        emit_load_mutex_guard_ptr(em, base, dst_reg)?;
    } else if let Some(reg) = em.borrow_reg_of(base) {
        em.b.mov_rr(dst_reg, reg);
        ty = ctx.layout.resolve_preserve_decl(ty)?;
        if let Some(LoweredType::Borrowed { inner, .. }) = ctx.workspace.type_table().get(ty) {
            ty = *inner;
        }
    } else {
        let off = em.local_off(base)?;
        em.b.lea_rbp(dst_reg, off);
    }
    loop {
        ty = ctx.layout.resolve_preserve_decl(ty)?;
        match ctx.workspace.type_table().get(ty) {
            Some(
                LoweredType::Borrowed { inner, .. }
                | LoweredType::Owned { inner }
                | LoweredType::Pointer { target: inner, .. },
            ) => {
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(dst_reg)),
                    Operand::Mem(mem_base(dst_reg, 0, Some(64))),
                );
                ty = *inner;
            }
            _ => return Ok(ty),
        }
    }
}

#[derive(Clone, Copy)]
enum FinalDeref {
    None,
    BorrowsOnly,
    BorrowsAndOwned,
    All,
}

fn resolve_place_addr(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    base: LoweredLocalId,
    path: &[LoweredPlaceProj],
    final_deref: FinalDeref,
    proven_safe: bool,
    dst_reg: u8,
) -> BackendResult<LoweredTypeId> {
    let mut cur_ty = em.local_type(base)?;
    if em.is_mutex_local(base) {
        emit_load_mutex_guard_ptr(em, base, dst_reg)?;
    } else if let Some(reg) = em.borrow_reg_of(base) {
        em.b.mov_rr(dst_reg, reg);
        cur_ty = ctx.layout.resolve_preserve_decl(cur_ty)?;
        if let Some(LoweredType::Borrowed { inner, .. }) = ctx.workspace.type_table().get(cur_ty) {
            cur_ty = *inner;
        }
    } else {
        let base_off = em.local_off(base)?;
        em.b.lea_rbp(dst_reg, base_off);
    }

    for step in path {
        let through_pointers = !matches!(step, LoweredPlaceProj::Payload);
        cur_ty = peel_place_derefs(ctx, &mut em.b, cur_ty, dst_reg, true, through_pointers)?;
        match step {
            LoweredPlaceProj::Field(field_name) => {
                let rec = ctx.layout.record_layout(cur_ty)?;
                let f = rec.field(field_name).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("place projection missing field '{field_name}'"),
                    )
                })?;
                if f.offset > 0 {
                    em.b.lea_base(dst_reg, dst_reg, f.offset as i64);
                }
                cur_ty = f.type_id;
            }
            LoweredPlaceProj::Index(index_local) => {
                cur_ty = emit_index_step(ctx, em, cur_ty, *index_local, proven_safe, dst_reg)?;
            }
            LoweredPlaceProj::Key(key) => {
                cur_ty = emit_key_step(ctx, em, cur_ty, *key, dst_reg)?;
            }
            LoweredPlaceProj::Payload => {
                cur_ty = emit_payload_step(ctx, em, cur_ty, dst_reg)?;
            }
        }
    }

    cur_ty = match final_deref {
        FinalDeref::None => ctx.layout.resolve_preserve_decl(cur_ty)?,
        FinalDeref::BorrowsOnly => {
            peel_place_derefs(ctx, &mut em.b, cur_ty, dst_reg, false, false)?
        }
        FinalDeref::BorrowsAndOwned => {
            peel_place_derefs(ctx, &mut em.b, cur_ty, dst_reg, true, false)?
        }
        FinalDeref::All => peel_place_derefs(ctx, &mut em.b, cur_ty, dst_reg, true, true)?,
    };
    Ok(cur_ty)
}

fn peel_place_derefs(
    ctx: &ModuleContext<'_>,
    b: &mut FnBuilder,
    mut ty: LoweredTypeId,
    addr_reg: u8,
    deref_owned: bool,
    deref_pointers: bool,
) -> BackendResult<LoweredTypeId> {
    loop {
        ty = ctx.layout.resolve_preserve_decl(ty)?;
        match ctx.workspace.type_table().get(ty) {
            Some(LoweredType::Borrowed { inner, .. }) => {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(addr_reg)),
                    Operand::Mem(mem_base(addr_reg, 0, Some(64))),
                );
                ty = *inner;
            }
            Some(LoweredType::Owned { inner }) if deref_owned => {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(addr_reg)),
                    Operand::Mem(mem_base(addr_reg, 0, Some(64))),
                );
                ty = *inner;
            }
            Some(LoweredType::Pointer { target: inner, .. }) if deref_pointers => {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(addr_reg)),
                    Operand::Mem(mem_base(addr_reg, 0, Some(64))),
                );
                ty = *inner;
            }
            _ => return Ok(ty),
        }
    }
}

/// Advances `addr_reg` from the address of a pointer or shell to the address of
/// what it leads to or holds, whose type it returns.
fn emit_payload_step(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    holder_ty: LoweredTypeId,
    addr_reg: u8,
) -> BackendResult<LoweredTypeId> {
    let resolved = ctx.layout.resolve_type_id(holder_ty)?;
    let (payload_ty, trap) = match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Pointer { target, .. }) => {
            let target = *target;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(addr_reg)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            return Ok(target);
        }
        Some(LoweredType::Optional { inner }) => (*inner, "fol_rt_panic_unwrap_opt"),
        Some(LoweredType::Error { inner: Some(inner) }) => (*inner, "fol_rt_panic_unwrap_err"),
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("payload projection on {other:?}"),
            ));
        }
    };
    let shell = ctx.layout.shell_layout(resolved)?;
    em.b.emit2(
        "cmp",
        Operand::Mem(mem_base(addr_reg, 0, Some(8))),
        Operand::Imm(0),
    );
    let ok_lbl = em.b.fresh_label("held_ok");
    em.b.jcc_label("jne", ok_lbl.clone());
    em.b.call_sym(ctx.trap_symbol(trap));
    em.b.emit0("ud2");
    em.b.label(ok_lbl);
    em.b.lea_base(addr_reg, addr_reg, shell.payload_offset as i64);
    Ok(payload_ty)
}

/// Advances `addr_reg` from the address of a map to the address of the value it
/// holds under a key, whose type it returns. Calls the runtime.
fn emit_key_step(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    map_ty: LoweredTypeId,
    key: LoweredLocalId,
    addr_reg: u8,
) -> BackendResult<LoweredTypeId> {
    let resolved = ctx.layout.resolve_type_id(map_ty)?;
    let Some(LoweredType::Map {
        key_type,
        value_type,
    }) = ctx.workspace.type_table().get(resolved)
    else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            "key projection on something other than a map",
        ));
    };
    let (key_type, value_type) = (*key_type, *value_type);
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_base(addr_reg, 0, Some(64))),
    );
    let _ = emit_load_arg_of_type_addr(ctx, em, key, key_type, RSI)?;
    em.b.call_sym("fol_rt_map_at");
    em.b.mov_rr(addr_reg, RAX);
    Ok(value_type)
}

/// Advances `addr_reg` from container address to element address; returns element type.
fn emit_index_step(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    container_ty: LoweredTypeId,
    index_local: LoweredLocalId,
    proven_safe: bool,
    addr_reg: u8,
) -> BackendResult<LoweredTypeId> {
    em.b.mov_rr(R11, addr_reg);
    emit_load_scalar_peeled(ctx, em, index_local, RCX)?;
    let resolved_cont = ctx.layout.resolve_type_id(container_ty)?;
    let (elem_ty, is_heap, static_len) = match ctx.workspace.type_table().get(resolved_cont) {
        Some(LoweredType::Array {
            element_type,
            size: Some(n),
        }) => (*element_type, false, Some(*n as u64)),
        Some(LoweredType::Vector { element_type } | LoweredType::Sequence { element_type }) => {
            (*element_type, true, None)
        }
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("index projection on non-linear type {other:?}"),
            ));
        }
    };
    let elem_layout = ctx.layout.layout_of(elem_ty)?;
    let stride = elem_layout.stride();

    if is_heap {
        if !proven_safe {
            em.b.note(Kind::Count(shape_of_elements(ctx, elem_ty)?));
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDX)),
                Operand::Mem(mem_base(R11, 8, Some(64))),
            );
            em.b.emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RDX)));
            let ok_lbl = em.b.fresh_label("idx_ok");
            em.b.jcc_label("jb", ok_lbl.clone());
            em.b.mov_rr(RDI, RCX);
            em.b.mov_rr(RSI, RDX);
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_bounds"));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
        }
        em.b.note(Kind::Leads(shape_of_elements(ctx, elem_ty)?));
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(addr_reg)),
            Operand::Mem(mem_base(R11, 0, Some(64))),
        );
    } else {
        let len = static_len.unwrap_or(0);
        if !proven_safe {
            em.b.mov_ri(RDX, len as i64);
            em.b.emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RDX)));
            let ok_lbl = em.b.fresh_label("idx_ok");
            em.b.jcc_label("jb", ok_lbl.clone());
            em.b.mov_rr(RDI, RCX);
            em.b.mov_rr(RSI, RDX);
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_bounds"));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
        }
        em.b.mov_rr(addr_reg, R11);
    }

    if matches!(stride, 1 | 2 | 4 | 8) {
        em.b.lea_base_index(addr_reg, addr_reg, RCX, stride as u8);
    } else if stride > 0 {
        if stride.is_power_of_two() {
            em.b.emit2(
                "shl",
                Operand::Reg(reg64(RCX)),
                Operand::Imm(stride.trailing_zeros() as i64),
            );
        } else {
            em.b.mov_ri(RDX, stride as i64);
            em.b.emit2("imul", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RDX)));
        }
        em.b.emit2(
            "add",
            Operand::Reg(reg64(addr_reg)),
            Operand::Reg(reg64(RCX)),
        );
    }
    Ok(elem_ty)
}

fn emit_hoisted_elem_addr(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    base_reg: u8,
    index_local: LoweredLocalId,
    stride: u64,
    dst_reg: u8,
) -> BackendResult<()> {
    if stride == 0 {
        em.b.mov_rr(dst_reg, base_reg);
        return Ok(());
    }
    if matches!(stride, 1 | 2 | 4 | 8) {
        let idx_reg = if let Some(r) = em.value_reg_of(index_local) {
            r
        } else {
            emit_load_scalar_peeled(ctx, em, index_local, RCX)?;
            RCX
        };
        em.b.lea_base_index(dst_reg, base_reg, idx_reg, stride as u8);
        return Ok(());
    }
    emit_load_scalar_peeled(ctx, em, index_local, RCX)?;
    if stride.is_power_of_two() {
        em.b.emit2(
            "shl",
            Operand::Reg(reg64(RCX)),
            Operand::Imm(stride.trailing_zeros() as i64),
        );
    } else {
        em.b.mov_ri(RDX, stride as i64);
        em.b.emit2("imul", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RDX)));
    }
    em.b.lea_base_index(dst_reg, base_reg, RCX, 1);
    Ok(())
}

fn emit_length_from_addr(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    leaf_ty: LoweredTypeId,
    addr_reg: u8,
    dst_reg: u8,
) -> BackendResult<()> {
    let resolved = ctx.layout.resolve_type_id(leaf_ty)?;
    let table = ctx.workspace.type_table();
    match table.get(resolved) {
        Some(LoweredType::Array { size: Some(n), .. }) => {
            b.mov_ri(dst_reg, *n as i64);
            Ok(())
        }
        Some(
            vector @ (LoweredType::Builtin(LoweredBuiltinType::Str)
            | LoweredType::Vector { .. }
            | LoweredType::Sequence { .. }),
        ) => {
            b.note(Kind::Count(match vector {
                LoweredType::Vector { element_type } | LoweredType::Sequence { element_type } => {
                    shape_of_elements(ctx, *element_type)?
                }
                _ => Shape(Region::Numbers, 1),
            }));
            b.emit2(
                "mov",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_base(addr_reg, 8, Some(64))),
            );
            Ok(())
        }
        Some(LoweredType::Set { .. }) => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.call_sym("fol_rt_set_len");
            b.mov_rr(dst_reg, RAX);
            Ok(())
        }
        Some(LoweredType::Map { .. }) => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.call_sym("fol_rt_map_len");
            b.mov_rr(dst_reg, RAX);
            Ok(())
        }
        Some(LoweredType::Relation { .. }) => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(addr_reg, 0, Some(64))),
            );
            b.call_sym("fol_rt_rel_len");
            b.mov_rr(dst_reg, RAX);
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("LengthOf unsupported type {other:?}"),
        )),
    }
}

/// Appends the bytes at RSI to the vector at RDI, whose elements have the `shape`.
fn emit_vec_push(ctx: &ModuleContext<'_>, b: &mut FnBuilder, align: u64, shape: Shape) {
    const MOST_INLINE: u64 = 256;
    let Shape(_, stride) = shape;
    if !ctx.optimizes || stride == 0 || stride > MOST_INLINE {
        b.mov_ri(RDX, stride as i64);
        b.mov_ri(RCX, align as i64);
        b.call_sym("fol_rt_vec_push");
        return;
    }
    let field = |off| Operand::Mem(mem_base(RDI, off, Some(64)));
    let kept = |off| Operand::Mem(mem_rsp(off, Some(64)));
    let reg = |reg| Operand::Reg(reg64(reg));
    let room = b.fresh_label("room");
    b.note(Kind::Count(shape));
    b.emit2("mov", reg(RAX), field(8));
    b.note(Kind::Head(shape));
    b.emit2("cmp", reg(RAX), field(16));
    b.jcc_label("jb", room.clone());
    b.emit_sub_rsp(16);
    b.emit2("mov", kept(0), reg(RDI));
    b.emit2("mov", kept(8), reg(RSI));
    b.mov_ri(RSI, 1);
    b.mov_ri(RDX, stride as i64);
    b.mov_ri(RCX, align as i64);
    b.note(Kind::Moves(shape));
    b.call_sym("__fol_rt_vec_grow");
    b.emit2("mov", reg(RDI), kept(0));
    b.emit2("mov", reg(RSI), kept(8));
    b.emit_add_rsp(16);
    b.label(room);
    b.note(Kind::Count(shape));
    b.emit2("mov", reg(R8), field(8));
    b.emit2("lea", reg(RAX), Operand::Mem(mem_base(R8, 1, Some(64))));
    b.note(Kind::Head(shape));
    b.emit2("mov", field(8), reg(RAX));
    b.mov_ri(RAX, stride as i64);
    b.emit2("imul", reg(R8), reg(RAX));
    b.note(Kind::Leads(shape));
    b.emit2("mov", reg(RAX), field(0));
    b.emit2("add", reg(R8), reg(RAX));
    b.emit_copy_bytes(R8, RSI, stride);
}

#[allow(clippy::too_many_arguments)]
fn emit_container_mutate(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    base: LoweredLocalId,
    path: &[LoweredPlaceProj],
    op: ContainerMutateOp,
    args: &[LoweredLocalId],
    proven_safe: bool,
) -> BackendResult<()> {
    let cont_ty = resolve_place_addr(ctx, em, base, path, FinalDeref::All, proven_safe, RBX)?;
    let resolved_cont = ctx.layout.resolve_type_id(cont_ty)?;
    if matches!(
        op,
        ContainerMutateOp::MapInsert
            | ContainerMutateOp::MapGet
            | ContainerMutateOp::MapRemove
            | ContainerMutateOp::MapContains
            | ContainerMutateOp::MapClear
            | ContainerMutateOp::MapKeys
            | ContainerMutateOp::MapValues
    ) {
        return emit_map_mutate(ctx, em, instr, resolved_cont, op, args);
    }
    let resolved_vec = resolved_cont;
    let elem_ty = match ctx.workspace.type_table().get(resolved_vec) {
        Some(LoweredType::Vector { element_type }) => *element_type,
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("ContainerMutate expected Vector, got {other:?}"),
            ));
        }
    };
    let elem_layout = ctx.layout.layout_of(elem_ty)?;
    let stride = elem_layout.stride();
    let align = elem_layout.align.max(1);
    let elem_needs_clone = type_needs_clone(ctx, elem_ty)? || type_needs_drop(ctx, elem_ty)?;
    let shape = shape_of_elements(ctx, elem_ty)?;

    match op {
        ContainerMutateOp::VecPush => {
            if elem_needs_clone {
                let tmp_bytes = align_up(elem_layout.size.max(1), 16);
                em.b.emit_sub_rsp(16 + tmp_bytes);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(0, Some(64))),
                    Operand::Reg(reg64(RBX)),
                );
                em.b.lea_base(R10, RSP, 16);
                let _ = emit_load_arg_of_type_addr(ctx, em, args[0], elem_ty, R11)?;
                emit_transfer_local_at(ctx, em, args[0], elem_ty, R10, R11)?;
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                em.b.lea_base(RSI, RSP, 16);
                emit_vec_push(ctx, &mut em.b, align, shape);
                em.b.emit_add_rsp(16 + tmp_bytes);
            } else {
                em.b.mov_rr(RDI, RBX);
                let _ = emit_load_arg_of_type_addr(ctx, em, args[0], elem_ty, RSI)?;
                emit_vec_push(ctx, &mut em.b, align, shape);
            }
        }
        ContainerMutateOp::VecPop => {
            if let Some(res_id) = instr.result {
                em.b.emit_sub_rsp(16);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(0, Some(64))),
                    Operand::Reg(reg64(RBX)),
                );
                emit_drop_local_slot(ctx, em, res_id)?;
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RBX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                em.b.emit_add_rsp(16);
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                let shell = ctx.layout.shell_layout(res_ty)?;
                em.b.mov_rr(RDI, RBX);
                em.b.lea_rbp(RSI, res_off + shell.payload_offset as i64);
                em.b.mov_ri(RDX, stride as i64);
                em.b.call_sym("fol_rt_vec_pop");
                em.b.store_gpr_to_mem(RBP, res_off, RAX, 1);
            } else if type_needs_drop(ctx, elem_ty)? {
                let tmp_bytes = align_up(elem_layout.size.max(1), 16);
                em.b.emit_sub_rsp(tmp_bytes);
                em.b.mov_rr(RDI, RBX);
                em.b.mov_rr(RSI, RSP);
                em.b.mov_ri(RDX, stride as i64);
                em.b.call_sym("fol_rt_vec_pop");
                let empty_lbl = em.b.fresh_label("pop_ign_empty");
                em.b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
                em.b.jcc_label("jz", empty_lbl.clone());
                em.b.mov_rr(R10, RSP);
                emit_drop_value_at(ctx, &mut em.b, elem_ty, R10)?;
                em.b.label(empty_lbl);
                em.b.emit_add_rsp(tmp_bytes);
            } else {
                em.b.mov_rr(RDI, RBX);
                em.b.mov_ri(RSI, 0);
                em.b.mov_ri(RDX, stride as i64);
                em.b.call_sym("fol_rt_vec_pop");
            }
        }
        ContainerMutateOp::VecInsertAt => {
            if elem_needs_clone {
                let tmp_bytes = align_up(elem_layout.size.max(1), 16);
                em.b.emit_sub_rsp(16 + tmp_bytes);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(0, Some(64))),
                    Operand::Reg(reg64(RBX)),
                );
                em.b.lea_base(R10, RSP, 16);
                let _ = emit_load_arg_of_type_addr(ctx, em, args[1], elem_ty, R11)?;
                emit_transfer_local_at(ctx, em, args[1], elem_ty, R10, R11)?;
                let holds = em.cleanup_off.is_some() && type_needs_drop(ctx, elem_ty)?;
                if holds {
                    let drop_sym = ctx.queue_drop_type(elem_ty)?;
                    em.b.lea_base(R11, RSP, 16);
                    emit_cleanup_hold(em, R11, drop_sym);
                }
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                emit_load_scalar_peeled(ctx, em, args[0], RSI)?;
                em.b.lea_base(RDX, RSP, 16);
                em.b.mov_ri(RCX, stride as i64);
                em.b.mov_ri(R8, align as i64);
                em.b.call_sym("fol_rt_vec_insert");
                if holds {
                    emit_cleanup_release(em);
                }
                em.b.emit_add_rsp(16 + tmp_bytes);
            } else {
                em.b.mov_rr(RDI, RBX);
                emit_load_scalar_peeled(ctx, em, args[0], RSI)?;
                let _ = emit_load_arg_of_type_addr(ctx, em, args[1], elem_ty, RDX)?;
                em.b.mov_ri(RCX, stride as i64);
                em.b.mov_ri(R8, align as i64);
                em.b.call_sym("fol_rt_vec_insert");
            }
        }
        ContainerMutateOp::VecRemoveAt => {
            if let Some(res_id) = instr.result {
                em.b.emit_sub_rsp(16);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(0, Some(64))),
                    Operand::Reg(reg64(RBX)),
                );
                emit_drop_local_slot(ctx, em, res_id)?;
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RBX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                em.b.emit_add_rsp(16);
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                let shell = ctx.layout.shell_layout(res_ty)?;
                em.b.mov_rr(RDI, RBX);
                emit_load_scalar_peeled(ctx, em, args[0], RSI)?;
                em.b.lea_rbp(RDX, res_off + shell.payload_offset as i64);
                em.b.mov_ri(RCX, stride as i64);
                em.b.call_sym("fol_rt_vec_remove");
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rbp(res_off, Some(8))),
                    Operand::Imm(1),
                );
            } else if type_needs_drop(ctx, elem_ty)? {
                let tmp_bytes = align_up(elem_layout.size.max(1), 16);
                em.b.emit_sub_rsp(tmp_bytes);
                em.b.mov_rr(RDI, RBX);
                emit_load_scalar_peeled(ctx, em, args[0], RSI)?;
                em.b.mov_rr(RDX, RSP);
                em.b.mov_ri(RCX, stride as i64);
                em.b.call_sym("fol_rt_vec_remove");
                em.b.mov_rr(R10, RSP);
                emit_drop_value_at(ctx, &mut em.b, elem_ty, R10)?;
                em.b.emit_add_rsp(tmp_bytes);
            } else {
                em.b.mov_rr(RDI, RBX);
                emit_load_scalar_peeled(ctx, em, args[0], RSI)?;
                em.b.mov_ri(RDX, 0);
                em.b.mov_ri(RCX, stride as i64);
                em.b.call_sym("fol_rt_vec_remove");
            }
        }
        ContainerMutateOp::VecClear => {
            if type_needs_drop(ctx, elem_ty)? {
                em.b.emit_sub_rsp(16);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(0, Some(64))),
                    Operand::Reg(reg64(RBX)),
                );
                emit_drop_value_at(ctx, &mut em.b, resolved_vec, RBX)?;
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                em.b.emit_add_rsp(16);
            } else {
                em.b.mov_rr(RDI, RBX);
            }
            em.b.call_sym("fol_rt_vec_clear");
        }
        ContainerMutateOp::VecTruncate => {
            if type_needs_drop(ctx, elem_ty)? {
                em.b.emit_sub_rsp(32);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(24, Some(64))),
                    Operand::Reg(reg64(RBX)),
                );
                emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
                em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
                let do_trunc_lbl = em.b.fresh_label("trnc_call");
                em.b.jcc_label("js", do_trunc_lbl.clone());
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(0, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(RBX, 8, Some(64))),
                );
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(8, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(RBX, 0, Some(64))),
                );
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(16, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
                let loop_lbl = em.b.fresh_label("trnc_drp");
                em.b.label(loop_lbl.clone());
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                em.b.emit2(
                    "cmp",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(8, Some(64))),
                );
                em.b.jcc_label("jae", do_trunc_lbl.clone());
                em.b.mov_ri(RCX, stride as i64);
                em.b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.emit2(
                    "add",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(16, Some(64))),
                );
                em.b.mov_rr(R10, RAX);
                emit_drop_value_at(ctx, &mut em.b, elem_ty, R10)?;
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(0, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
                em.b.jmp_label(loop_lbl);
                em.b.label(do_trunc_lbl);
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(24, Some(64))),
                );
                em.b.emit_add_rsp(32);
                emit_load_scalar_peeled(ctx, em, args[0], RSI)?;
                em.b.call_sym("fol_rt_vec_truncate");
            } else {
                em.b.mov_rr(RDI, RBX);
                emit_load_scalar_peeled(ctx, em, args[0], RSI)?;
                em.b.call_sym("fol_rt_vec_truncate");
            }
        }
        ContainerMutateOp::VecSwap => {
            em.b.mov_rr(RDI, RBX);
            emit_load_scalar_peeled(ctx, em, args[0], RSI)?;
            emit_load_scalar_peeled(ctx, em, args[1], RDX)?;
            em.b.mov_ri(RCX, stride as i64);
            em.b.call_sym("fol_rt_vec_swap");
        }
        ContainerMutateOp::VecReserve => {
            em.b.mov_rr(RDI, RBX);
            emit_load_scalar_peeled(ctx, em, args[0], RSI)?;
            em.b.mov_ri(RDX, stride as i64);
            em.b.mov_ri(RCX, align as i64);
            em.b.call_sym("fol_rt_vec_reserve");
        }
        ContainerMutateOp::VecSort => {
            em.b.mov_rr(RDI, RBX);
            let peeled_elem = ctx.peel_owned_and_borrowed(elem_ty)?;
            let sym = match ctx.workspace.type_table().get(peeled_elem) {
                Some(LoweredType::Builtin(LoweredBuiltinType::Int(
                    fol_types::IntWidth::I64 | fol_types::IntWidth::Arch,
                ))) => "fol_rt_vec_sort_i64",
                Some(LoweredType::Builtin(LoweredBuiltinType::Int(
                    fol_types::IntWidth::U64 | fol_types::IntWidth::UArch,
                ))) => "fol_rt_vec_sort_u64",
                Some(LoweredType::Builtin(LoweredBuiltinType::Float(
                    fol_types::FloatWidth::F64 | fol_types::FloatWidth::Arch,
                ))) => "fol_rt_vec_sort_f64",
                _ => {
                    let stride = ctx.layout.layout_of(elem_ty)?.stride();
                    let order = ctx.queue_ord_type(elem_ty)?;
                    em.b.mov_ri(RSI, stride as i64);
                    em.b.lea_sym(RDX, order);
                    "fol_rt_vec_sort_by"
                }
            };
            em.b.call_sym(sym);
        }
        other => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("container operation {:?} unsupported", other),
            ));
        }
    }
    Ok(())
}

/// Creates the map at `[RBX]` when that place was never given one.
fn emit_ensure_map(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    key_ty: LoweredTypeId,
    key_layout: TypeLayout,
    val_layout: TypeLayout,
) -> BackendResult<()> {
    let set = em.b.fresh_label("map_set");
    em.b.emit2(
        "cmp",
        Operand::Mem(mem_base(RBX, 0, Some(64))),
        Operand::Imm(0),
    );
    em.b.jcc_label("jne", set.clone());
    emit_map_new(ctx, &mut em.b, key_ty, key_layout, val_layout)?;
    em.b.store_gpr_to_mem(RBX, 0, RAX, 8);
    em.b.label(set);
    Ok(())
}

/// Leaves a new empty map in RAX.
fn emit_map_new(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    key_ty: LoweredTypeId,
    key_layout: TypeLayout,
    val_layout: TypeLayout,
) -> BackendResult<()> {
    let key_ord = ctx.queue_ord_type(key_ty)?;
    b.mov_ri(RDI, key_layout.stride() as i64);
    b.mov_ri(RSI, key_layout.align.max(1) as i64);
    b.mov_ri(RDX, val_layout.stride() as i64);
    b.mov_ri(RCX, val_layout.align.max(1) as i64);
    b.lea_sym(R8, key_ord);
    b.call_sym("fol_rt_map_new");
    Ok(())
}

fn emit_map_mutate(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    resolved_map: LoweredTypeId,
    op: ContainerMutateOp,
    args: &[LoweredLocalId],
) -> BackendResult<()> {
    let (key_ty, val_ty) = match ctx.workspace.type_table().get(resolved_map) {
        Some(LoweredType::Map {
            key_type,
            value_type,
        }) => (*key_type, *value_type),
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("Map ContainerMutate expected Map, got {other:?}"),
            ));
        }
    };
    let key_layout = ctx.layout.layout_of(key_ty)?;
    let val_layout = ctx.layout.layout_of(val_ty)?;

    if op == ContainerMutateOp::MapInsert {
        emit_ensure_map(ctx, em, key_ty, key_layout, val_layout)?;
    }

    // Load map handle (*mut u8) from [RBX] into RBX so it survives calls.
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RBX)),
        Operand::Mem(mem_base(RBX, 0, Some(64))),
    );

    match op {
        ContainerMutateOp::MapInsert => {
            let key_drops = type_needs_drop(ctx, key_ty)?;
            let val_drops = type_needs_drop(ctx, val_ty)?;
            let k_bytes = align_up(key_layout.size.max(1), 16);
            let v_bytes = align_up(val_layout.size.max(1), 16);
            let res_shell = if let Some(res_id) = instr.result {
                let res_ty = em.local_type(res_id)?;
                Some(ctx.layout.shell_layout(res_ty)?)
            } else {
                None
            };
            let (opt_bytes, pay_off) = if let Some(ref shell) = res_shell {
                (align_up(shell.size.max(1), 16), shell.payload_offset)
            } else if key_drops || val_drops {
                let p_off = align_up(1, val_layout.align.max(1));
                (align_up((p_off + val_layout.size).max(1), 16), p_off)
            } else {
                (0, 0)
            };
            let stack = k_bytes + v_bytes + opt_bytes;
            em.b.emit_sub_rsp(stack);
            let _ = emit_load_arg_of_type_addr(ctx, em, args[0], key_ty, R11)?;
            em.b.mov_rr(R10, RSP);
            emit_transfer_local_at(ctx, em, args[0], key_ty, R10, R11)?;
            let _ = emit_load_arg_of_type_addr(ctx, em, args[1], val_ty, R11)?;
            em.b.lea_base(R10, RSP, k_bytes as i64);
            emit_transfer_local_at(ctx, em, args[1], val_ty, R10, R11)?;

            em.b.mov_rr(RDI, RBX);
            em.b.mov_rr(RSI, RSP);
            em.b.lea_base(RDX, RSP, k_bytes as i64);
            if opt_bytes > 0 {
                let opt_off = (k_bytes + v_bytes) as i64;
                em.b.lea_base(RCX, RSP, opt_off);
                em.b.mov_ri(R8, pay_off as i64);
                em.b.call_sym("fol_rt_map_insert_opt");
                if key_drops || (instr.result.is_none() && val_drops) {
                    let no_old = em.b.fresh_label("min_noold");
                    em.b.emit2(
                        "cmp",
                        Operand::Mem(mem_rsp(opt_off, Some(8))),
                        Operand::Imm(0),
                    );
                    em.b.jcc_label("je", no_old.clone());
                    if key_drops {
                        em.b.mov_rr(R10, RSP);
                        emit_drop_value_at(ctx, &mut em.b, key_ty, R10)?;
                    }
                    if instr.result.is_none() && val_drops {
                        em.b.lea_base(R10, RSP, opt_off + pay_off as i64);
                        emit_drop_value_at(ctx, &mut em.b, val_ty, R10)?;
                    }
                    em.b.label(no_old);
                }
                if let (Some(res_id), Some(shell)) = (instr.result, res_shell) {
                    emit_drop_local_slot(ctx, em, res_id)?;
                    let res_off = em.local_off(res_id)?;
                    em.b.lea_rbp(R10, res_off);
                    em.b.lea_base(R11, RSP, opt_off);
                    em.b.emit_copy_bytes(R10, R11, shell.size);
                }
            } else {
                em.b.call_sym("fol_rt_map_insert");
            }
            em.b.emit_add_rsp(stack);
        }
        ContainerMutateOp::MapGet => {
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                let shell = ctx.layout.shell_layout(res_ty)?;
                let tmp_opt = align_up(shell.size.max(1), 16);
                em.b.emit_sub_rsp(tmp_opt);
                em.b.mov_rr(RDI, RBX);
                let _ = emit_load_arg_of_type_addr(ctx, em, args[0], key_ty, RSI)?;
                em.b.mov_rr(RDX, RSP);
                em.b.mov_ri(RCX, shell.payload_offset as i64);
                em.b.call_sym("fol_rt_map_get");

                emit_drop_local_slot(ctx, em, res_id)?;
                em.b.lea_rbp(R10, res_off);
                em.b.mov_rr(R11, RSP);
                emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
                em.b.emit_add_rsp(tmp_opt);
            }
        }
        ContainerMutateOp::MapRemove => {
            let key_drops = type_needs_drop(ctx, key_ty)?;
            let val_drops = type_needs_drop(ctx, val_ty)?;
            let k_bytes = if key_drops {
                align_up(key_layout.size.max(1), 16)
            } else {
                0
            };
            let res_shell = if let Some(res_id) = instr.result {
                let res_ty = em.local_type(res_id)?;
                Some(ctx.layout.shell_layout(res_ty)?)
            } else {
                None
            };
            let (opt_bytes, pay_off) = if let Some(ref shell) = res_shell {
                (align_up(shell.size.max(1), 16), shell.payload_offset)
            } else if val_drops {
                let p_off = align_up(1, val_layout.align.max(1));
                (align_up((p_off + val_layout.size).max(1), 16), p_off)
            } else {
                (0, 0)
            };
            let stack = k_bytes + opt_bytes;
            if stack > 0 {
                em.b.emit_sub_rsp(stack);
            }
            em.b.mov_rr(RDI, RBX);
            let _ = emit_load_arg_of_type_addr(ctx, em, args[0], key_ty, RSI)?;
            if key_drops {
                em.b.mov_rr(RDX, RSP);
            } else {
                em.b.mov_ri(RDX, 0);
            }
            if opt_bytes > 0 {
                em.b.lea_base(RCX, RSP, k_bytes as i64);
            } else {
                em.b.mov_ri(RCX, 0);
            }
            em.b.mov_ri(R8, pay_off as i64);
            em.b.call_sym("fol_rt_map_remove_entry");
            if key_drops || (instr.result.is_none() && val_drops) {
                let not_found = em.b.fresh_label("mrem_nf");
                em.b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
                em.b.jcc_label("jz", not_found.clone());
                if key_drops {
                    em.b.mov_rr(R10, RSP);
                    emit_drop_value_at(ctx, &mut em.b, key_ty, R10)?;
                }
                if instr.result.is_none() && val_drops {
                    em.b.lea_base(R10, RSP, k_bytes as i64 + pay_off as i64);
                    emit_drop_value_at(ctx, &mut em.b, val_ty, R10)?;
                }
                em.b.label(not_found);
            }
            if let (Some(res_id), Some(shell)) = (instr.result, res_shell) {
                emit_drop_local_slot(ctx, em, res_id)?;
                let res_off = em.local_off(res_id)?;
                em.b.lea_rbp(R10, res_off);
                em.b.lea_base(R11, RSP, k_bytes as i64);
                em.b.emit_copy_bytes(R10, R11, shell.size);
            }
            if stack > 0 {
                em.b.emit_add_rsp(stack);
            }
        }
        ContainerMutateOp::MapContains => {
            em.b.mov_rr(RDI, RBX);
            let _ = emit_load_arg_of_type_addr(ctx, em, args[0], key_ty, RSI)?;
            em.b.call_sym("fol_rt_map_contains");
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(RBP, res_off, RAX, 1);
            }
        }
        ContainerMutateOp::MapClear => {
            if type_needs_drop(ctx, key_ty)? || type_needs_drop(ctx, val_ty)? {
                em.b.emit_sub_rsp(16);
                em.b.store_gpr_to_mem(RSP, 0, RBX, 8);
                emit_drop_map_contents_from_rsp0(ctx, &mut em.b, key_ty, val_ty)?;
                em.b.emit_add_rsp(16);
            }
            em.b.mov_rr(RDI, RBX);
            em.b.call_sym("fol_rt_map_clear");
        }
        ContainerMutateOp::MapKeys | ContainerMutateOp::MapValues => {
            if let Some(res_id) = instr.result {
                emit_drop_local_slot(ctx, em, res_id)?;
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                let elem_ty = if op == ContainerMutateOp::MapKeys {
                    key_ty
                } else {
                    val_ty
                };
                em.b.mov_rr(RDI, RBX);
                em.b.lea_rbp(RSI, res_off);
                em.b.call_sym(if op == ContainerMutateOp::MapKeys {
                    "fol_rt_map_keys"
                } else {
                    "fol_rt_map_values"
                });
                if type_needs_clone(ctx, elem_ty)? {
                    em.b.lea_rbp(R10, res_off);
                    emit_deep_clone_vec_elements_in_place(ctx, &mut em.b, R10, elem_ty)?;
                } else if type_needs_drop(ctx, elem_ty)? {
                    em.b.lea_rbp(R10, res_off);
                    emit_rc_inc_value_at(ctx, &mut em.b, res_ty, R10)?;
                }
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn emit_pass_finalize_elem(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    callee_id: LoweredRoutineId,
    elem_ptr_reg: u8,
) -> BackendResult<()> {
    let callee = ctx.routine(callee_id)?;
    let callee_abi = ctx.layout.routine_abi(callee)?;
    let callee_sym = ctx.routine_symbol(callee_id)?;
    let param_is_borrow = match callee_abi.params.first() {
        Some(p0) => ctx.is_borrowed_type(p0.type_id)?,
        None => false,
    };

    if let Some(p0) = callee_abi.params.first() {
        if param_is_borrow {
            em.b.mov_rr(RDI, elem_ptr_reg);
            em.b.call_sym(callee_sym);
            return Ok(());
        }
        if type_needs_clone(ctx, p0.type_id)? {
            let tmp_bytes = align_up(p0.layout.size.max(1), 16);
            em.b.emit_sub_rsp(tmp_bytes);
            em.b.mov_rr(R11, elem_ptr_reg);
            em.b.mov_rr(R10, RSP);
            emit_deep_clone_value_at(ctx, &mut em.b, p0.type_id, R10, R11)?;
            if p0.by_ptr {
                em.b.mov_rr(RDI, RSP);
            } else if let ValueClass::Float { bits } = p0.layout.class {
                em.b.load_xmm_from_mem(0, RSP, 0, bits);
            } else if !p0.layout.is_zero_sized() {
                em.b.load_from_mem(RDI, RSP, 0, p0.layout);
            }
            em.b.call_sym(callee_sym);
            em.b.emit_add_rsp(tmp_bytes);
            return Ok(());
        }
        if type_needs_drop(ctx, p0.type_id)? {
            em.b.emit_sub_rsp(16);
            em.b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(elem_ptr_reg)),
            );
            em.b.mov_rr(R10, elem_ptr_reg);
            emit_rc_inc_value_at(ctx, &mut em.b, p0.type_id, R10)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            em.b.emit_add_rsp(16);
            if p0.by_ptr {
                em.b.mov_rr(RDI, R10);
            } else if let ValueClass::Float { bits } = p0.layout.class {
                em.b.load_xmm_from_mem(0, R10, 0, bits);
            } else if !p0.layout.is_zero_sized() {
                em.b.load_from_mem(RDI, R10, 0, p0.layout);
            }
            em.b.call_sym(callee_sym);
            return Ok(());
        }
        if p0.by_ptr {
            em.b.mov_rr(RDI, elem_ptr_reg);
        } else if let ValueClass::Float { bits } = p0.layout.class {
            em.b.load_xmm_from_mem(0, elem_ptr_reg, 0, bits);
        } else if !p0.layout.is_zero_sized() {
            em.b.load_from_mem(RDI, elem_ptr_reg, 0, p0.layout);
        }
    }
    em.b.call_sym(callee_sym);
    Ok(())
}

fn emit_finalize_each(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    container: LoweredLocalId,
    start: Option<LoweredLocalId>,
    callee_id: LoweredRoutineId,
    secondary_callee: Option<LoweredRoutineId>,
    form: FinalizeEachForm,
) -> BackendResult<()> {
    let cont_ty = emit_load_value_addr(ctx, em, container, RBX)?;
    let resolved_cont = ctx.layout.resolve_type_id(cont_ty)?;

    match form {
        FinalizeEachForm::OptionalPayload | FinalizeEachForm::ErrorPayload => {
            let shell = ctx.layout.shell_layout(resolved_cont)?;
            em.b.emit2(
                "cmp",
                Operand::Mem(mem_base(RBX, 0, Some(8))),
                Operand::Imm(0),
            );
            let done_lbl = em.b.fresh_label("fin_done");
            em.b.jcc_label("je", done_lbl.clone());
            em.b.lea_base(R10, RBX, shell.payload_offset as i64);
            emit_pass_finalize_elem(ctx, em, callee_id, R10)?;
            em.b.label(done_lbl);
            Ok(())
        }
        FinalizeEachForm::Array | FinalizeEachForm::Linear => {
            let (elem_ty, static_len) = match ctx.workspace.type_table().get(resolved_cont) {
                Some(LoweredType::Array {
                    element_type,
                    size: Some(n),
                }) => (*element_type, Some(*n as u64)),
                Some(
                    LoweredType::Vector { element_type } | LoweredType::Sequence { element_type },
                ) => (*element_type, None),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("FinalizeEach container has unexpected type {other:?}"),
                    ));
                }
            };
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            let stride = elem_layout.stride();
            em.b.emit_sub_rsp(32);
            if let Some(start) = start {
                emit_load_scalar_peeled(ctx, em, start, RAX)?;
            } else {
                em.b.mov_ri(RAX, 0);
            }
            em.b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            if let Some(n) = static_len {
                em.b.mov_ri(RAX, n as i64);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(8, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(16, Some(64))),
                    Operand::Reg(reg64(RBX)),
                );
            } else {
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(RBX, 8, Some(64))),
                );
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(8, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(RBX, 0, Some(64))),
                );
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(16, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
            }

            let loop_lbl = em.b.fresh_label("fin_loop");
            let done_lbl = em.b.fresh_label("fin_done");
            em.b.label(loop_lbl.clone());
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            em.b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            em.b.jcc_label("jae", done_lbl.clone());
            em.b.mov_ri(RCX, stride as i64);
            em.b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            em.b.emit2(
                "add",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(16, Some(64))),
            );
            emit_pass_finalize_elem(ctx, em, callee_id, RAX)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            em.b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            em.b.jmp_label(loop_lbl);
            em.b.label(done_lbl);
            em.b.emit_add_rsp(32);
            Ok(())
        }
        FinalizeEachForm::Set => {
            let elem_ty = match ctx.workspace.type_table().get(resolved_cont) {
                Some(LoweredType::Set { member_types }) if member_types.len() == 1 => {
                    member_types[0]
                }
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("FinalizeEach Set expected single-member Set type, got {other:?}"),
                    ));
                }
            };
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            let buf_bytes = align_up(elem_layout.size.max(1), 16);
            // [rsp+0]=idx, [rsp+8]=len, [rsp+16..]=elem_buf; RBX holds set handle.
            let stack = 16 + buf_bytes;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RBX)),
                Operand::Mem(mem_base(RBX, 0, Some(64))),
            );
            em.b.emit_sub_rsp(stack);
            em.b.mov_rr(RDI, RBX);
            em.b.call_sym("fol_rt_set_len");
            em.b.store_gpr_to_mem(RSP, 8, RAX, 8);
            em.b.mov_ri(RAX, 0);
            em.b.store_gpr_to_mem(RSP, 0, RAX, 8);

            let loop_lbl = em.b.fresh_label("fin_set_lp");
            let done_lbl = em.b.fresh_label("fin_set_dn");
            em.b.label(loop_lbl.clone());
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            em.b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            em.b.jcc_label("jae", done_lbl.clone());
            em.b.mov_rr(RDI, RBX);
            em.b.mov_rr(RSI, RAX);
            em.b.lea_base(RDX, RSP, 16);
            em.b.call_sym("fol_rt_set_get_at");
            em.b.lea_base(R10, RSP, 16);
            emit_pass_finalize_elem(ctx, em, callee_id, R10)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            em.b.store_gpr_to_mem(RSP, 0, RAX, 8);
            em.b.jmp_label(loop_lbl);
            em.b.label(done_lbl);
            em.b.emit_add_rsp(stack);
            Ok(())
        }
        FinalizeEachForm::MapKey | FinalizeEachForm::MapValue | FinalizeEachForm::MapKeyValue => {
            let (key_ty, val_ty) = match ctx.workspace.type_table().get(resolved_cont) {
                Some(LoweredType::Map {
                    key_type,
                    value_type,
                }) => (*key_type, *value_type),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("FinalizeEach Map expected Map type, got {other:?}"),
                    ));
                }
            };
            let key_layout = ctx.layout.layout_of(key_ty)?;
            let val_layout = ctx.layout.layout_of(val_ty)?;
            let k_stride = key_layout.stride();
            let v_stride = val_layout.stride();
            let k_align = key_layout.align.max(1);
            let v_align = val_layout.align.max(1);

            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RBX)),
                Operand::Mem(mem_base(RBX, 0, Some(64))),
            );

            match form {
                FinalizeEachForm::MapKey | FinalizeEachForm::MapValue => {
                    let is_key = form == FinalizeEachForm::MapKey;
                    let (stride, align, extract_sym) = if is_key {
                        (k_stride, k_align, "fol_rt_map_keys")
                    } else {
                        (v_stride, v_align, "fol_rt_map_values")
                    };
                    // [rsp+0]=idx, [rsp+8..32]=vec(24)
                    em.b.emit_sub_rsp(32);
                    em.b.mov_rr(RDI, RBX);
                    em.b.lea_base(RSI, RSP, 8);
                    em.b.call_sym(extract_sym);
                    em.b.mov_ri(RAX, 0);
                    em.b.store_gpr_to_mem(RSP, 0, RAX, 8);

                    let lp = em.b.fresh_label("fin_mk_lp");
                    let dn = em.b.fresh_label("fin_mk_dn");
                    em.b.label(lp.clone());
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.emit2(
                        "cmp",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(8 + 8, Some(64))),
                    );
                    em.b.jcc_label("jae", dn.clone());
                    em.b.mov_ri(RCX, stride as i64);
                    em.b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                    em.b.emit2(
                        "add",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(8, Some(64))),
                    );
                    emit_pass_finalize_elem(ctx, em, callee_id, RAX)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                    em.b.store_gpr_to_mem(RSP, 0, RAX, 8);
                    em.b.jmp_label(lp);
                    em.b.label(dn);
                    emit_free_cvec_at_rsp(&mut em.b, 8, stride, align);
                    em.b.emit_add_rsp(32);
                }
                FinalizeEachForm::MapKeyValue => {
                    let sec_id = secondary_callee.ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            "MapKeyValue FinalizeEach requires secondary_callee",
                        )
                    })?;
                    // [rsp+0]=idx, [rsp+16..40]=kvec(24), [rsp+40..64]=vvec(24) => 64 bytes
                    em.b.emit_sub_rsp(64);
                    em.b.mov_rr(RDI, RBX);
                    em.b.lea_base(RSI, RSP, 16);
                    em.b.call_sym("fol_rt_map_keys");
                    em.b.mov_rr(RDI, RBX);
                    em.b.lea_base(RSI, RSP, 40);
                    em.b.call_sym("fol_rt_map_values");
                    em.b.mov_ri(RAX, 0);
                    em.b.store_gpr_to_mem(RSP, 0, RAX, 8);

                    let lp = em.b.fresh_label("fin_mkv_lp");
                    let dn = em.b.fresh_label("fin_mkv_dn");
                    em.b.label(lp.clone());
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.emit2(
                        "cmp",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(16 + 8, Some(64))),
                    );
                    em.b.jcc_label("jae", dn.clone());

                    em.b.mov_ri(RCX, k_stride as i64);
                    em.b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                    em.b.emit2(
                        "add",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(16, Some(64))),
                    );
                    emit_pass_finalize_elem(ctx, em, callee_id, RAX)?;

                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.mov_ri(RCX, v_stride as i64);
                    em.b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                    em.b.emit2(
                        "add",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(40, Some(64))),
                    );
                    emit_pass_finalize_elem(ctx, em, sec_id, RAX)?;

                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                    em.b.store_gpr_to_mem(RSP, 0, RAX, 8);
                    em.b.jmp_label(lp);
                    em.b.label(dn);
                    emit_free_cvec_at_rsp(&mut em.b, 16, k_stride, k_align);
                    emit_free_cvec_at_rsp(&mut em.b, 40, v_stride, v_align);
                    em.b.emit_add_rsp(64);
                }
                _ => unreachable!(),
            }
            Ok(())
        }
    }
}

fn emit_cast(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    operand: LoweredLocalId,
    target_type: LoweredTypeId,
) -> BackendResult<()> {
    let Some(res_id) = result else {
        return Ok(());
    };
    let (src_ty, src_layout) = hooks::peeled_local_info(ctx, em, operand)?;
    let dst_layout = ctx.layout.layout_of(target_type)?;
    let src_128 = ctx.int128_signedness(src_ty)?;
    let dst_128 = ctx.int128_signedness(target_type)?;
    match (src_128, dst_128) {
        (Some(_), Some(_)) => {
            let res_off = em.local_off(res_id)?;
            helpers::emit_load_128(ctx, em, operand, RAX, RDX)?;
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
            return Ok(());
        }
        (Some(src_signed), None) => {
            let res_off = em.local_off(res_id)?;
            return helpers::emit_cast_from_128(ctx, em, operand, src_signed, dst_layout, res_off);
        }
        (None, Some(dst_signed)) => {
            let res_off = em.local_off(res_id)?;
            return helpers::emit_cast_to_128(ctx, em, operand, src_layout, dst_signed, res_off);
        }
        (None, None) => {}
    }

    match (src_layout.class, dst_layout.class) {
        // Float -> Float
        (ValueClass::Float { bits: sb }, ValueClass::Float { bits: db }) => {
            let src_xmm = if let Some((r, _)) = em.xmm_of(operand) {
                r
            } else {
                emit_load_value_addr(ctx, em, operand, R10)?;
                em.b.load_xmm_from_mem(0, R10, 0, sb);
                0
            };
            let dst_xmm = em.xmm_of(res_id).map(|(r, _)| r).unwrap_or(0);
            if sb == 32 && db == 64 {
                em.b.emit2(
                    "cvtss2sd",
                    Operand::Reg(reg_xmm(dst_xmm)),
                    Operand::Reg(reg_xmm(src_xmm)),
                );
            } else if sb == 64 && db == 32 {
                em.b.emit2(
                    "cvtsd2ss",
                    Operand::Reg(reg_xmm(dst_xmm)),
                    Operand::Reg(reg_xmm(src_xmm)),
                );
            } else {
                em.b.mov_xmm(dst_xmm, src_xmm, db);
            }
            if em.xmm_of(res_id).is_none() {
                let res_off = em.local_off(res_id)?;
                em.b.store_xmm_to_mem(RBP, res_off, dst_xmm, db);
            }
        }
        // Float -> Bool (`v != 0.0`, so `-0.0` is false and `NaN` is true).
        (ValueClass::Float { bits: sb }, ValueClass::Bool) => {
            let src_xmm = if let Some((r, _)) = em.xmm_of(operand) {
                r
            } else {
                emit_load_value_addr(ctx, em, operand, R10)?;
                em.b.load_xmm_from_mem(0, R10, 0, sb);
                0
            };
            let xor = if sb == 32 { "xorps" } else { "xorpd" };
            let ucomi = if sb == 32 { "ucomiss" } else { "ucomisd" };
            em.b.emit2(xor, Operand::Reg(reg_xmm(1)), Operand::Reg(reg_xmm(1)));
            em.b.emit2(
                ucomi,
                Operand::Reg(reg_xmm(src_xmm)),
                Operand::Reg(reg_xmm(1)),
            );
            em.b.emit1("setne", Operand::Reg(reg8(RAX)));
            em.b.emit1("setp", Operand::Reg(reg8(RCX)));
            em.b.emit2("or", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RCX)));
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        // Int/Bool/Char -> Float
        (
            ValueClass::Int {
                bits: 64,
                signed: false,
            },
            ValueClass::Float { bits: db },
        ) => {
            emit_load_scalar_peeled(ctx, em, operand, RAX)?;
            em.b.emit_u64_to_float(db);
            emit_store_local_xmm(em, res_id, 0, db)?;
        }
        (
            ValueClass::Int { .. } | ValueClass::Bool | ValueClass::Char,
            ValueClass::Float { bits: db },
        ) => {
            let src_gpr = if let Some(r) = em.value_reg_of(operand) {
                r
            } else {
                emit_load_scalar_peeled(ctx, em, operand, RAX)?;
                RAX
            };
            let cvt = if db == 32 { "cvtsi2ss" } else { "cvtsi2sd" };
            if let Some((dst_xmm, _)) = em.xmm_of(res_id) {
                em.b.emit2(
                    cvt,
                    Operand::Reg(reg_xmm(dst_xmm)),
                    Operand::Reg(reg64(src_gpr)),
                );
            } else {
                let res_off = em.local_off(res_id)?;
                em.b.emit2(cvt, Operand::Reg(reg_xmm(0)), Operand::Reg(reg64(src_gpr)));
                em.b.store_xmm_to_mem(RBP, res_off, 0, db);
            }
        }
        // Float -> Signed Int
        (
            ValueClass::Float { bits: sb },
            ValueClass::Int {
                bits: db,
                signed: true,
            },
        ) => {
            emit_load_xmm_peeled(ctx, em, operand, 0, sb)?;
            if sb == 32 {
                em.b.emit2(
                    "cvtss2sd",
                    Operand::Reg(reg_xmm(0)),
                    Operand::Reg(reg_xmm(0)),
                );
            }
            em.b.emit_f64_to_i64_saturating();
            if db < 64 {
                let (min_v, max_v) = match db {
                    8 => (i8::MIN as i64, i8::MAX as i64),
                    16 => (i16::MIN as i64, i16::MAX as i64),
                    _ => (i32::MIN as i64, i32::MAX as i64),
                };
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(min_v));
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.emit2("cmovl", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(max_v));
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.emit2("cmovg", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            }
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        // Float -> Unsigned Int
        (
            ValueClass::Float { bits: sb },
            ValueClass::Int {
                bits: db,
                signed: false,
            },
        ) => {
            emit_load_xmm_peeled(ctx, em, operand, 0, sb)?;
            if sb == 32 {
                em.b.emit2(
                    "cvtss2sd",
                    Operand::Reg(reg_xmm(0)),
                    Operand::Reg(reg_xmm(0)),
                );
            }
            if db < 64 {
                em.b.emit_f64_to_i64_saturating();
                let max_u: i64 = match db {
                    8 => u8::MAX as i64,
                    16 => u16::MAX as i64,
                    _ => u32::MAX as i64,
                };
                em.b.mov_ri(RCX, 0);
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.emit2("cmovl", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(max_u));
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.emit2("cmovg", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            } else {
                let sym_2p63 = ctx.intern_u64(0x43e0_0000_0000_0000_u64);
                let sym_2p64 = ctx.intern_u64(0x43f0_0000_0000_0000_u64);
                let zero_lbl = em.b.fresh_label("f2u_z");
                let hi_lbl = em.b.fresh_label("f2u_hi");
                let max_lbl = em.b.fresh_label("f2u_max");
                let done_lbl = em.b.fresh_label("f2u_d");

                em.b.emit2("xorpd", Operand::Reg(reg_xmm(1)), Operand::Reg(reg_xmm(1)));
                em.b.emit2(
                    "ucomisd",
                    Operand::Reg(reg_xmm(0)),
                    Operand::Reg(reg_xmm(1)),
                );
                em.b.jcc_label("jp", zero_lbl.clone());
                em.b.jcc_label("jbe", zero_lbl.clone());

                em.b.emit2(
                    "movsd",
                    Operand::Reg(reg_xmm(1)),
                    Operand::Mem(mem_rip_sym(sym_2p63, 0, None)),
                );
                em.b.emit2(
                    "ucomisd",
                    Operand::Reg(reg_xmm(0)),
                    Operand::Reg(reg_xmm(1)),
                );
                em.b.jcc_label("jae", hi_lbl.clone());
                em.b.emit2(
                    "cvttsd2si",
                    Operand::Reg(reg64(RAX)),
                    Operand::Reg(reg_xmm(0)),
                );
                em.b.jmp_label(done_lbl.clone());

                em.b.label(hi_lbl);
                em.b.emit2(
                    "movsd",
                    Operand::Reg(reg_xmm(2)),
                    Operand::Mem(mem_rip_sym(sym_2p64, 0, None)),
                );
                em.b.emit2(
                    "ucomisd",
                    Operand::Reg(reg_xmm(0)),
                    Operand::Reg(reg_xmm(2)),
                );
                em.b.jcc_label("jae", max_lbl.clone());
                em.b.emit2("subsd", Operand::Reg(reg_xmm(0)), Operand::Reg(reg_xmm(1)));
                em.b.emit2(
                    "cvttsd2si",
                    Operand::Reg(reg64(RAX)),
                    Operand::Reg(reg_xmm(0)),
                );
                em.b.emit2("btc", Operand::Reg(reg64(RAX)), Operand::Imm(63));
                em.b.jmp_label(done_lbl.clone());

                em.b.label(zero_lbl);
                em.b.mov_ri(RAX, 0);
                em.b.jmp_label(done_lbl.clone());

                em.b.label(max_lbl);
                em.b.mov_ri(RAX, -1);
                em.b.label(done_lbl);
            }
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        // Scalar Int/Bool/Char/Ptr -> Bool
        (
            ValueClass::Int { .. } | ValueClass::Bool | ValueClass::Char | ValueClass::Ptr,
            ValueClass::Bool,
        ) => {
            emit_load_scalar_peeled(ctx, em, operand, RAX)?;
            em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            em.b.emit1("setne", Operand::Reg(reg8(RAX)));
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        // Int/Bool/Char/Ptr <-> Int/Char/Ptr
        (
            ValueClass::Int { .. } | ValueClass::Bool | ValueClass::Char | ValueClass::Ptr,
            ValueClass::Int { .. } | ValueClass::Char | ValueClass::Ptr,
        ) => {
            emit_load_scalar_peeled(ctx, em, operand, RAX)?;
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        (src_cls, dst_cls) => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("unsupported cast from {:?} to {:?}", src_cls, dst_cls),
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnsignedMagic {
    pub magic: u64,
    pub add_indicator: bool,
    pub shift: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SignedMagic {
    pub magic: i64,
    pub add_adjust: bool,
    pub shift: u8,
}

pub(crate) fn compute_unsigned_magic(d: u64) -> UnsignedMagic {
    debug_assert!(d > 1 && !d.is_power_of_two());
    let two63: u64 = 1u64 << 63;
    let mut add_indicator = false;
    let nc: u64 = u64::MAX - (0u64.wrapping_sub(d) % d);
    let mut p: u32 = 63;
    let mut q1: u64 = two63 / nc;
    let mut r1: u64 = two63 - q1 * nc;
    let mut q2: u64 = (two63 - 1) / d;
    let mut r2: u64 = (two63 - 1) - q2 * d;

    loop {
        p += 1;
        if r1 >= nc - r1 {
            q1 = q1.wrapping_mul(2).wrapping_add(1);
            r1 = r1.wrapping_mul(2).wrapping_sub(nc);
        } else {
            q1 = q1.wrapping_mul(2);
            r1 = r1.wrapping_mul(2);
        }
        if r2.wrapping_add(1) >= d - r2 {
            if q2 >= two63 - 1 {
                add_indicator = true;
            }
            q2 = q2.wrapping_mul(2).wrapping_add(1);
            r2 = r2.wrapping_mul(2).wrapping_add(1).wrapping_sub(d);
        } else {
            if q2 >= two63 {
                add_indicator = true;
            }
            q2 = q2.wrapping_mul(2);
            r2 = r2.wrapping_mul(2).wrapping_add(1);
        }
        let delta = d - 1 - r2;
        if !(p < 128 && (q1 < delta || (q1 == delta && r1 == 0))) {
            break;
        }
    }

    UnsignedMagic {
        magic: q2.wrapping_add(1),
        add_indicator,
        shift: (p - 64) as u8,
    }
}

pub(crate) fn compute_signed_magic(d: i64) -> SignedMagic {
    debug_assert!(d >= 3 && !(d as u64).is_power_of_two());
    let ad = d as u64;
    let two63: u64 = 1u64 << 63;
    let anc: u64 = two63 - 1 - (two63 % ad);
    let mut p: u32 = 63;
    let mut q1: u64 = two63 / anc;
    let mut r1: u64 = two63 - q1 * anc;
    let mut q2: u64 = two63 / ad;
    let mut r2: u64 = two63 - q2 * ad;

    loop {
        p += 1;
        q1 = q1.wrapping_mul(2);
        r1 = r1.wrapping_mul(2);
        if r1 >= anc {
            q1 = q1.wrapping_add(1);
            r1 = r1.wrapping_sub(anc);
        }
        q2 = q2.wrapping_mul(2);
        r2 = r2.wrapping_mul(2);
        if r2 >= ad {
            q2 = q2.wrapping_add(1);
            r2 = r2.wrapping_sub(ad);
        }
        let delta = ad - r2;
        if !(q1 < delta || (q1 == delta && r1 == 0)) {
            break;
        }
    }

    let magic = q2.wrapping_add(1) as i64;
    SignedMagic {
        magic,
        add_adjust: magic < 0,
        shift: (p - 64) as u8,
    }
}

fn emit_const_div_mod_64(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    op: LoweredBinaryOp,
    signed: bool,
    left: LoweredLocalId,
    d_raw: i64,
    res_id: LoweredLocalId,
) -> BackendResult<bool> {
    if !signed {
        let d = d_raw as u64;
        if d == 0 {
            return Ok(false);
        }
        emit_load_scalar_peeled(ctx, em, left, RAX)?;
        if d == 1 {
            if op == LoweredBinaryOp::Mod {
                em.b.mov_ri(RAX, 0);
            }
            emit_store_local_gpr(em, res_id, RAX)?;
            return Ok(true);
        }
        if d.is_power_of_two() {
            if op == LoweredBinaryOp::Div {
                em.b.emit2(
                    "shr",
                    Operand::Reg(reg64(RAX)),
                    Operand::Imm(i64::from(d.trailing_zeros())),
                );
            } else {
                let mask = (d - 1) as i64;
                if let Some(imm) = fits_cmp_imm(mask) {
                    em.b.emit2("and", Operand::Reg(reg64(RAX)), Operand::Imm(imm));
                } else {
                    em.b.mov_ri(RCX, mask);
                    em.b.emit2("and", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                }
            }
            emit_store_local_gpr(em, res_id, RAX)?;
            return Ok(true);
        }

        let m = compute_unsigned_magic(d);
        if op == LoweredBinaryOp::Mod || m.add_indicator {
            em.b.mov_rr(R8, RAX);
        }
        em.b.mov_ri(RCX, m.magic as i64);
        em.b.emit1("mul", Operand::Reg(reg64(RCX)));
        let q_reg = if !m.add_indicator {
            if m.shift > 0 {
                em.b.emit2(
                    "shr",
                    Operand::Reg(reg64(RDX)),
                    Operand::Imm(i64::from(m.shift)),
                );
            }
            RDX
        } else {
            em.b.mov_rr(RAX, R8);
            em.b.emit2("sub", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
            em.b.emit2("shr", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
            if m.shift > 1 {
                em.b.emit2(
                    "shr",
                    Operand::Reg(reg64(RAX)),
                    Operand::Imm(i64::from(m.shift - 1)),
                );
            }
            RAX
        };
        if op == LoweredBinaryOp::Div {
            emit_store_local_gpr(em, res_id, q_reg)?;
        } else {
            if d <= i32::MAX as u64 {
                em.b.emit3(
                    "imul",
                    Operand::Reg(reg64(q_reg)),
                    Operand::Reg(reg64(q_reg)),
                    Operand::Imm(d as i64),
                );
            } else {
                em.b.mov_ri(RCX, d as i64);
                em.b.emit2("imul", Operand::Reg(reg64(q_reg)), Operand::Reg(reg64(RCX)));
            }
            em.b.emit2("sub", Operand::Reg(reg64(R8)), Operand::Reg(reg64(q_reg)));
            emit_store_local_gpr(em, res_id, R8)?;
        }
        return Ok(true);
    }

    if d_raw <= 0 {
        return Ok(false);
    }
    emit_load_scalar_peeled(ctx, em, left, RAX)?;
    if d_raw == 1 {
        if op == LoweredBinaryOp::Mod {
            em.b.mov_ri(RAX, 0);
        }
        emit_store_local_gpr(em, res_id, RAX)?;
        return Ok(true);
    }
    // The optimizer finds the shortest way itself.
    if ctx.optimizes && (d_raw as u64).is_power_of_two() {
        em.b.mov_ri(RCX, d_raw);
        em.b.emit0("cqo");
        em.b.emit1("idiv", Operand::Reg(reg64(RCX)));
        let result = match op {
            LoweredBinaryOp::Div => RAX,
            _ => RDX,
        };
        emit_store_local_gpr(em, res_id, result)?;
        return Ok(true);
    }
    if (d_raw as u64).is_power_of_two() {
        let k = i64::from(d_raw.trailing_zeros());
        em.b.mov_rr(R8, RAX);
        if k == 1 {
            em.b.emit2("shr", Operand::Reg(reg64(RAX)), Operand::Imm(63));
        } else {
            em.b.emit2("sar", Operand::Reg(reg64(RAX)), Operand::Imm(63));
            em.b.emit2("shr", Operand::Reg(reg64(RAX)), Operand::Imm(64 - k));
        }
        em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(R8)));
        em.b.emit2("sar", Operand::Reg(reg64(RAX)), Operand::Imm(k));
        if op == LoweredBinaryOp::Div {
            emit_store_local_gpr(em, res_id, RAX)?;
        } else {
            em.b.emit2("shl", Operand::Reg(reg64(RAX)), Operand::Imm(k));
            em.b.emit2("sub", Operand::Reg(reg64(R8)), Operand::Reg(reg64(RAX)));
            emit_store_local_gpr(em, res_id, R8)?;
        }
        return Ok(true);
    }

    let m = compute_signed_magic(d_raw);
    em.b.mov_rr(R8, RAX);
    em.b.mov_ri(RCX, m.magic);
    em.b.emit1("imul", Operand::Reg(reg64(RCX)));
    if m.add_adjust {
        em.b.emit2("add", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
    }
    if m.shift > 0 {
        em.b.emit2(
            "sar",
            Operand::Reg(reg64(RDX)),
            Operand::Imm(i64::from(m.shift)),
        );
    }
    em.b.mov_rr(RAX, R8);
    em.b.emit2("shr", Operand::Reg(reg64(RAX)), Operand::Imm(63));
    em.b.emit2("add", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RAX)));
    if op == LoweredBinaryOp::Div {
        emit_store_local_gpr(em, res_id, RDX)?;
    } else {
        if let Some(imm) = fits_cmp_imm(d_raw) {
            em.b.emit3(
                "imul",
                Operand::Reg(reg64(RDX)),
                Operand::Reg(reg64(RDX)),
                Operand::Imm(imm),
            );
        } else {
            em.b.mov_ri(RCX, d_raw);
            em.b.emit2("imul", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
        }
        em.b.mov_rr(RAX, R8);
        em.b.emit2("sub", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
        emit_store_local_gpr(em, res_id, RAX)?;
    }
    Ok(true)
}

/// Whether a local holds a text itself and not a way to one.
fn owns_text(
    ctx: &ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    local: LoweredLocalId,
) -> BackendResult<bool> {
    let ty = ctx.layout.resolve_type_id(em.local_type(local)?)?;
    let text = LoweredType::Builtin(LoweredBuiltinType::Str);
    Ok(!em.is_mutex_local(local)
        && em.routine.recoverable_error_type(local).is_none()
        && ctx.workspace.type_table().get(ty) == Some(&text))
}

/// Marks the text of a local as given away.
fn forget_text(em: &mut RoutineEmitter<'_>, local: LoweredLocalId) -> BackendResult<()> {
    if em.owned.zeroed.contains(&local) {
        let off = em.local_off(local)?;
        em.b.emit2("mov", Operand::Mem(mem_rbp(off, Some(64))), Operand::Imm(0));
    }
    em.taken.push(local);
    Ok(())
}

fn emit_binary_op(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    op: LoweredBinaryOp,
    left: LoweredLocalId,
    right: LoweredLocalId,
    proven_safe: bool,
) -> BackendResult<()> {
    let Some(res_id) = result else {
        return Ok(());
    };
    let skip_overflow = proven_safe || !ctx.overflow_checks;

    if matches!(
        op,
        LoweredBinaryOp::Eq
            | LoweredBinaryOp::Ne
            | LoweredBinaryOp::Lt
            | LoweredBinaryOp::Le
            | LoweredBinaryOp::Gt
            | LoweredBinaryOp::Ge
    ) {
        let cmp = match op {
            LoweredBinaryOp::Eq => CmpKind::Eq,
            LoweredBinaryOp::Ne => CmpKind::Ne,
            LoweredBinaryOp::Lt => CmpKind::Lt,
            LoweredBinaryOp::Le => CmpKind::Le,
            LoweredBinaryOp::Gt => CmpKind::Gt,
            LoweredBinaryOp::Ge => CmpKind::Ge,
            _ => unreachable!(),
        };
        return hooks::emit_scalar_or_str_cmp(ctx, em, left, right, cmp, res_id);
    }

    let (peeled_ty, val_layout) = hooks::peeled_local_info(ctx, em, left)?;
    if let Some(signed_128) = ctx.int128_signedness(peeled_ty)? {
        let res_off = em.local_off(res_id)?;
        return helpers::emit_binary_op_128(
            ctx,
            em,
            res_off,
            op,
            left,
            right,
            signed_128,
            proven_safe,
        );
    }
    let (rhs_peeled_ty, _) = hooks::peeled_local_info(ctx, em, right)?;
    let lhs_is_str = matches!(
        ctx.workspace.type_table().get(peeled_ty),
        Some(LoweredType::Builtin(LoweredBuiltinType::Str))
    );
    let rhs_is_str = matches!(
        ctx.workspace.type_table().get(rhs_peeled_ty),
        Some(LoweredType::Builtin(LoweredBuiltinType::Str))
    );
    if lhs_is_str || rhs_is_str {
        if op == LoweredBinaryOp::Add {
            let grows_itself = lhs_is_str && left == res_id && right != left;
            let extends = match grows_itself {
                true => owns_text(ctx, em, left)?,
                false => lhs_is_str && takes_last_use(ctx, em, left, em.local_type(res_id)?)?,
            };
            let has_old = !(grows_itself && extends);
            let joins = match extends {
                true => "fol_rt_str_append",
                false => "fol_rt_str_concat",
            };
            if lhs_is_str && rhs_is_str {
                return hooks::emit_out_str_over(em, Some(res_id), has_old, |em, out_reg| {
                    emit_load_str_parts(ctx, em, left, RDI, RSI)?;
                    emit_load_str_parts(ctx, em, right, RDX, RCX)?;
                    em.b.mov_rr(R8, out_reg);
                    em.b.call_sym(joins);
                    if extends && !grows_itself {
                        forget_text(em, left)?;
                    }
                    Ok(())
                });
            }
            return hooks::emit_out_str_over(em, Some(res_id), has_old, |em, out_reg| {
                em.b.emit_sub_rsp(16);
                if lhs_is_str {
                    emit_load_scalar_peeled(ctx, em, right, RDI)?;
                    em.b.mov_rr(RSI, RSP);
                    em.b.call_sym("fol_rt_chr_to_str");
                    emit_load_str_parts(ctx, em, left, RDI, RSI)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RCX)),
                        Operand::Mem(mem_rsp(8, Some(64))),
                    );
                } else {
                    emit_load_scalar_peeled(ctx, em, left, RDI)?;
                    em.b.mov_rr(RSI, RSP);
                    em.b.call_sym("fol_rt_chr_to_str");
                    emit_load_str_parts(ctx, em, right, RDX, RCX)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RSI)),
                        Operand::Mem(mem_rsp(8, Some(64))),
                    );
                }
                em.b.lea_base(R8, out_reg, 16);
                em.b.call_sym(joins);
                if extends && !grows_itself {
                    forget_text(em, left)?;
                }
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(0, Some(64))),
                );
                em.b.call_sym("fol_rt_str_release");
                em.b.emit_add_rsp(16);
                Ok(())
            });
        }
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported binary op {:?} on str", op),
        ));
    }

    match val_layout.class {
        ValueClass::Bool => {
            emit_load_scalar_peeled(ctx, em, left, RAX)?;
            emit_load_scalar_peeled(ctx, em, right, RCX)?;
            let mnem = match op {
                LoweredBinaryOp::And => "and",
                LoweredBinaryOp::Or => "or",
                LoweredBinaryOp::Xor => "xor",
                _ => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported bool binary op {:?}", op),
                    ));
                }
            };
            em.b.emit2(mnem, Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RCX)));
            emit_store_local_gpr(em, res_id, RAX)
        }
        ValueClass::Float { bits } => {
            match op {
                LoweredBinaryOp::Add
                | LoweredBinaryOp::Sub
                | LoweredBinaryOp::Mul
                | LoweredBinaryOp::Div => {
                    let mnem = match (op, bits) {
                        (LoweredBinaryOp::Add, 32) => "addss",
                        (LoweredBinaryOp::Add, _) => "addsd",
                        (LoweredBinaryOp::Sub, 32) => "subss",
                        (LoweredBinaryOp::Sub, _) => "subsd",
                        (LoweredBinaryOp::Mul, 32) => "mulss",
                        (LoweredBinaryOp::Mul, _) => "mulsd",
                        (LoweredBinaryOp::Div, 32) => "divss",
                        (LoweredBinaryOp::Div, _) => "divsd",
                        _ => unreachable!(),
                    };
                    let dst_x = em.xmm_of(res_id).map(|(r, _)| r);
                    let lhs_x = em.xmm_of(left).map(|(r, _)| r);
                    let rhs_x = em.xmm_of(right).map(|(r, _)| r);
                    let commutative = matches!(op, LoweredBinaryOp::Add | LoweredBinaryOp::Mul);

                    if let Some(d) = dst_x {
                        if lhs_x == Some(d) {
                            let r = if let Some(rx) = rhs_x {
                                rx
                            } else {
                                emit_load_xmm_peeled(ctx, em, right, 1, bits)?;
                                1
                            };
                            em.b.emit2(mnem, Operand::Reg(reg_xmm(d)), Operand::Reg(reg_xmm(r)));
                            return Ok(());
                        }
                        if commutative && rhs_x == Some(d) {
                            let l = if let Some(lx) = lhs_x {
                                lx
                            } else {
                                emit_load_xmm_peeled(ctx, em, left, 1, bits)?;
                                1
                            };
                            em.b.emit2(mnem, Operand::Reg(reg_xmm(d)), Operand::Reg(reg_xmm(l)));
                            return Ok(());
                        }
                        if rhs_x != Some(d) {
                            emit_load_xmm_peeled(ctx, em, left, d, bits)?;
                            let r = if let Some(rx) = rhs_x {
                                rx
                            } else {
                                emit_load_xmm_peeled(ctx, em, right, 1, bits)?;
                                1
                            };
                            em.b.emit2(mnem, Operand::Reg(reg_xmm(d)), Operand::Reg(reg_xmm(r)));
                            return Ok(());
                        }
                    }

                    emit_load_xmm_peeled(ctx, em, left, 0, bits)?;
                    let r = if let Some(rx) = rhs_x {
                        rx
                    } else {
                        emit_load_xmm_peeled(ctx, em, right, 1, bits)?;
                        1
                    };
                    em.b.emit2(mnem, Operand::Reg(reg_xmm(0)), Operand::Reg(reg_xmm(r)));
                    emit_store_local_xmm(em, res_id, 0, bits)?;
                }
                LoweredBinaryOp::Mod | LoweredBinaryOp::Pow => {
                    let res_off = em.local_off(res_id)?;
                    emit_load_xmm_peeled(ctx, em, left, 0, bits)?;
                    emit_load_xmm_peeled(ctx, em, right, 1, bits)?;
                    if bits == 32 {
                        em.b.emit2(
                            "cvtss2sd",
                            Operand::Reg(reg_xmm(0)),
                            Operand::Reg(reg_xmm(0)),
                        );
                        em.b.emit2(
                            "cvtss2sd",
                            Operand::Reg(reg_xmm(1)),
                            Operand::Reg(reg_xmm(1)),
                        );
                    }
                    let sym = if op == LoweredBinaryOp::Mod {
                        "fol_rt_rem_f64"
                    } else {
                        "fol_rt_pow_f64"
                    };
                    em.b.call_sym(sym);
                    if bits == 32 {
                        em.b.emit2(
                            "cvtsd2ss",
                            Operand::Reg(reg_xmm(0)),
                            Operand::Reg(reg_xmm(0)),
                        );
                    }
                    em.b.store_xmm_to_mem(RBP, res_off, 0, bits);
                }
                _ => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported float binary op {:?}", op),
                    ));
                }
            }
            Ok(())
        }
        ValueClass::Int { bits, signed } => {
            let bytes = (bits / 8) as u64;
            let ra = reg_of_bytes(RAX, bytes);
            let rc = reg_of_bytes(RCX, bytes);
            match op {
                LoweredBinaryOp::Add | LoweredBinaryOp::Sub | LoweredBinaryOp::Xor => {
                    let mnem = match op {
                        LoweredBinaryOp::Add => "add",
                        LoweredBinaryOp::Sub => "sub",
                        _ => "xor",
                    };
                    let rhs_imm = em
                        .known_int_const(right)
                        .and_then(|v| fits_alu_imm(v, bits));

                    if bits == 64 {
                        if let (Some(dreg), Some(lreg)) =
                            (em.value_reg_of(res_id), em.value_reg_of(left))
                        {
                            let need_ov_check = op != LoweredBinaryOp::Xor && !skip_overflow;
                            if dreg == lreg {
                                if let Some(imm) = rhs_imm {
                                    em.b.emit2(mnem, Operand::Reg(reg64(dreg)), Operand::Imm(imm));
                                } else if let Some(rreg) = em.value_reg_of(right) {
                                    em.b.emit2(
                                        mnem,
                                        Operand::Reg(reg64(dreg)),
                                        Operand::Reg(reg64(rreg)),
                                    );
                                } else {
                                    emit_load_scalar_peeled(ctx, em, right, RCX)?;
                                    em.b.emit2(
                                        mnem,
                                        Operand::Reg(reg64(dreg)),
                                        Operand::Reg(reg64(RCX)),
                                    );
                                }
                                if need_ov_check {
                                    let ok_lbl = em.b.fresh_label("ov_ok");
                                    em.b.jcc_label(
                                        if signed { "jno" } else { "jnc" },
                                        ok_lbl.clone(),
                                    );
                                    em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                                    em.b.emit0("ud2");
                                    em.b.label(ok_lbl);
                                }
                                return Ok(());
                            }

                            // 3-op LEA for non-trapping 64-bit Add/Sub with distinct dst/src regs.
                            if skip_overflow {
                                if op == LoweredBinaryOp::Add {
                                    if let Some(imm) = rhs_imm {
                                        em.b.lea_base(dreg, lreg, imm);
                                        return Ok(());
                                    }
                                    if let Some(rreg) = em.value_reg_of(right) {
                                        em.b.lea_base_index(dreg, lreg, rreg, 1);
                                        return Ok(());
                                    }
                                } else if op == LoweredBinaryOp::Sub {
                                    if let Some(neg_imm) =
                                        rhs_imm.and_then(|v| v.checked_neg()).and_then(fits_cmp_imm)
                                    {
                                        em.b.lea_base(dreg, lreg, neg_imm);
                                        return Ok(());
                                    }
                                }
                            }

                            // Direct dst = lreg op rhs without RAX roundtrip when dst != rreg.
                            let rreg_opt = em.value_reg_of(right);
                            if rhs_imm.is_some() || rreg_opt.is_some_and(|r| r != dreg) {
                                em.b.mov_rr(dreg, lreg);
                                if let Some(imm) = rhs_imm {
                                    em.b.emit2(mnem, Operand::Reg(reg64(dreg)), Operand::Imm(imm));
                                } else if let Some(rreg) = rreg_opt {
                                    em.b.emit2(
                                        mnem,
                                        Operand::Reg(reg64(dreg)),
                                        Operand::Reg(reg64(rreg)),
                                    );
                                }
                                if need_ov_check {
                                    let ok_lbl = em.b.fresh_label("ov_ok");
                                    em.b.jcc_label(
                                        if signed { "jno" } else { "jnc" },
                                        ok_lbl.clone(),
                                    );
                                    em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                                    em.b.emit0("ud2");
                                    em.b.label(ok_lbl);
                                }
                                return Ok(());
                            }
                        }
                    }

                    emit_load_scalar_peeled(ctx, em, left, RAX)?;
                    if let Some(imm) = rhs_imm {
                        em.b.emit2(mnem, Operand::Reg(ra), Operand::Imm(imm));
                    } else if let Some(rreg) = em.value_reg_of(right) {
                        em.b.emit2(
                            mnem,
                            Operand::Reg(ra),
                            Operand::Reg(reg_of_bytes(rreg, bytes)),
                        );
                    } else {
                        emit_load_scalar_peeled(ctx, em, right, RCX)?;
                        em.b.emit2(mnem, Operand::Reg(ra), Operand::Reg(rc));
                    }
                    if op != LoweredBinaryOp::Xor && !skip_overflow {
                        let ok_lbl = em.b.fresh_label("ov_ok");
                        em.b.jcc_label(if signed { "jno" } else { "jnc" }, ok_lbl.clone());
                        em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                        em.b.emit0("ud2");
                        em.b.label(ok_lbl);
                    }
                    emit_store_local_gpr(em, res_id, RAX)?;
                }
                LoweredBinaryOp::Mul => {
                    emit_load_scalar_peeled(ctx, em, left, RAX)?;
                    let pow2_shift = if skip_overflow {
                        em.known_int_const(right).and_then(|v| {
                            if v > 0 && (v as u64).is_power_of_two() {
                                let sh = v.trailing_zeros();
                                (sh >= 1 && sh < u32::from(bits)).then_some(sh as i64)
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };
                    if let Some(shift) = pow2_shift {
                        em.b.emit2("shl", Operand::Reg(ra), Operand::Imm(shift));
                        emit_store_local_gpr(em, res_id, RAX)?;
                        return Ok(());
                    }
                    emit_load_scalar_peeled(ctx, em, right, RCX)?;
                    if signed {
                        if bytes == 1 {
                            em.b.emit1("imul", Operand::Reg(reg8(RCX)));
                        } else {
                            em.b.emit2("imul", Operand::Reg(ra), Operand::Reg(rc));
                        }
                    } else {
                        em.b.emit1("mul", Operand::Reg(rc));
                    }
                    if !skip_overflow {
                        let ok_lbl = em.b.fresh_label("mul_ok");
                        em.b.jcc_label(if signed { "jno" } else { "jnc" }, ok_lbl.clone());
                        em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                        em.b.emit0("ud2");
                        em.b.label(ok_lbl);
                    }
                    emit_store_local_gpr(em, res_id, RAX)?;
                }
                LoweredBinaryOp::Div | LoweredBinaryOp::Mod => {
                    if bits == 64 {
                        if let Some(d_raw) = em.known_int_const(right) {
                            if emit_const_div_mod_64(ctx, em, op, signed, left, d_raw, res_id)? {
                                return Ok(());
                            }
                        }
                    }
                    emit_load_scalar_peeled(ctx, em, left, RAX)?;
                    emit_load_scalar_peeled(ctx, em, right, RCX)?;
                    if !proven_safe {
                        em.b.emit2("test", Operand::Reg(rc.clone()), Operand::Reg(rc.clone()));
                        let nz_lbl = em.b.fresh_label("div_nz");
                        em.b.jcc_label("jnz", nz_lbl.clone());
                        em.b.call_sym(ctx.trap_symbol("fol_rt_panic_div_zero"));
                        em.b.emit0("ud2");
                        em.b.label(nz_lbl);
                        if signed && !skip_overflow {
                            let min_val = match bits {
                                8 => i8::MIN as i64,
                                16 => i16::MIN as i64,
                                32 => i32::MIN as i64,
                                _ => i64::MIN,
                            };
                            let ok_lbl = em.b.fresh_label("div_ok");
                            em.b.emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Imm(-1));
                            em.b.jcc_label("jne", ok_lbl.clone());
                            em.b.emit2("mov", Operand::Reg(reg64(RDX)), Operand::Imm(min_val));
                            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
                            em.b.jcc_label("jne", ok_lbl.clone());
                            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                            em.b.emit0("ud2");
                            em.b.label(ok_lbl);
                        }
                    }
                    if signed {
                        match bits {
                            8 => {
                                em.b.emit0("cbw");
                                em.b.emit1("idiv", Operand::Reg(reg8(RCX)));
                            }
                            16 => {
                                em.b.emit0("cwd");
                                em.b.emit1("idiv", Operand::Reg(reg16(RCX)));
                            }
                            32 => {
                                em.b.emit0("cdq");
                                em.b.emit1("idiv", Operand::Reg(reg32(RCX)));
                            }
                            _ => {
                                em.b.emit0("cqo");
                                em.b.emit1("idiv", Operand::Reg(reg64(RCX)));
                            }
                        }
                    } else {
                        match bits {
                            8 => {
                                em.b.emit2(
                                    "movzx",
                                    Operand::Reg(reg16(RAX)),
                                    Operand::Reg(reg8(RAX)),
                                );
                                em.b.emit1("div", Operand::Reg(reg8(RCX)));
                            }
                            16 => {
                                em.b.emit2(
                                    "xor",
                                    Operand::Reg(reg32(RDX)),
                                    Operand::Reg(reg32(RDX)),
                                );
                                em.b.emit1("div", Operand::Reg(reg16(RCX)));
                            }
                            32 => {
                                em.b.emit2(
                                    "xor",
                                    Operand::Reg(reg32(RDX)),
                                    Operand::Reg(reg32(RDX)),
                                );
                                em.b.emit1("div", Operand::Reg(reg32(RCX)));
                            }
                            _ => {
                                em.b.emit2(
                                    "xor",
                                    Operand::Reg(reg32(RDX)),
                                    Operand::Reg(reg32(RDX)),
                                );
                                em.b.emit1("div", Operand::Reg(reg64(RCX)));
                            }
                        }
                    }
                    if op == LoweredBinaryOp::Mod {
                        if bits == 8 {
                            em.b.emit2("shr", Operand::Reg(reg16(RAX)), Operand::Imm(8));
                            emit_store_local_gpr(em, res_id, RAX)?;
                        } else {
                            emit_store_local_gpr(em, res_id, RDX)?;
                        }
                    } else {
                        emit_store_local_gpr(em, res_id, RAX)?;
                    }
                }
                LoweredBinaryOp::Pow => {
                    emit_load_scalar_peeled(ctx, em, left, RAX)?;
                    emit_load_scalar_peeled(ctx, em, right, RCX)?;
                    em.b.mov_rr(RDI, RAX);
                    em.b.mov_rr(RSI, RCX);
                    em.b.call_sym(if signed {
                        "fol_rt_pow_i64"
                    } else {
                        "fol_rt_pow_u64"
                    });
                    if bits < 64 && !skip_overflow {
                        let ok_lbl = em.b.fresh_label("pow_ok");
                        let trap_lbl = em.b.fresh_label("pow_ov");
                        if signed {
                            let (min_v, max_v) = match bits {
                                8 => (i8::MIN as i64, i8::MAX as i64),
                                16 => (i16::MIN as i64, i16::MAX as i64),
                                _ => (i32::MIN as i64, i32::MAX as i64),
                            };
                            em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(min_v));
                            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                            em.b.jcc_label("jl", trap_lbl.clone());
                            em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(max_v));
                            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                            em.b.jcc_label("jle", ok_lbl.clone());
                        } else {
                            let max_u: i64 = match bits {
                                8 => u8::MAX as i64,
                                16 => u16::MAX as i64,
                                _ => u32::MAX as i64,
                            };
                            em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(max_u));
                            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                            em.b.jcc_label("jbe", ok_lbl.clone());
                        }
                        em.b.label(trap_lbl);
                        em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                        em.b.emit0("ud2");
                        em.b.label(ok_lbl);
                    }
                    emit_store_local_gpr(em, res_id, RAX)?;
                }
                _ => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported integer binary op {:?}", op),
                    ));
                }
            }
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported binary op {:?} on class {:?}", op, other),
        )),
    }
}

fn emit_unary_op(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    op: LoweredUnaryOp,
    operand: LoweredLocalId,
    proven_safe: bool,
) -> BackendResult<()> {
    let Some(res_id) = result else {
        return Ok(());
    };
    let skip_overflow = proven_safe || !ctx.overflow_checks;
    let (peeled_ty, val_layout) = hooks::peeled_local_info(ctx, em, operand)?;
    if let Some(signed_128) = ctx.int128_signedness(peeled_ty)? {
        let res_off = em.local_off(res_id)?;
        return helpers::emit_unary_op_128(ctx, em, res_off, op, operand, signed_128, proven_safe);
    }

    match (op, val_layout.class) {
        (LoweredUnaryOp::Neg, ValueClass::Int { bits, signed: true }) => {
            let bytes = (bits / 8) as u64;
            emit_load_scalar_peeled(ctx, em, operand, RAX)?;
            let ra = reg_of_bytes(RAX, bytes);
            em.b.emit1("neg", Operand::Reg(ra));
            if !skip_overflow {
                let ok_lbl = em.b.fresh_label("neg_ok");
                em.b.jcc_label("jno", ok_lbl.clone());
                em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                em.b.emit0("ud2");
                em.b.label(ok_lbl);
            }
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        (LoweredUnaryOp::Neg, ValueClass::Float { bits: 64 }) => {
            if let Some((src_xmm, _)) = em.xmm_of(operand) {
                em.b.emit2(
                    "movq",
                    Operand::Reg(reg64(RAX)),
                    Operand::Reg(reg_xmm(src_xmm)),
                );
            } else {
                emit_load_value_addr(ctx, em, operand, R10)?;
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(R10, 0, Some(64))),
                );
            }
            em.b.emit2("btc", Operand::Reg(reg64(RAX)), Operand::Imm(63));
            if let Some((dst_xmm, _)) = em.xmm_of(res_id) {
                em.b.emit2(
                    "movq",
                    Operand::Reg(reg_xmm(dst_xmm)),
                    Operand::Reg(reg64(RAX)),
                );
            } else {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            }
        }
        (LoweredUnaryOp::Neg, ValueClass::Float { bits: 32 }) => {
            if let Some((src_xmm, _)) = em.xmm_of(operand) {
                em.b.emit2(
                    "movq",
                    Operand::Reg(reg64(RAX)),
                    Operand::Reg(reg_xmm(src_xmm)),
                );
            } else {
                emit_load_value_addr(ctx, em, operand, R10)?;
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg32(RAX)),
                    Operand::Mem(mem_base(R10, 0, Some(32))),
                );
            }
            em.b.emit2("btc", Operand::Reg(reg32(RAX)), Operand::Imm(31));
            if let Some((dst_xmm, _)) = em.xmm_of(res_id) {
                em.b.emit2(
                    "movq",
                    Operand::Reg(reg_xmm(dst_xmm)),
                    Operand::Reg(reg64(RAX)),
                );
            } else {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(RBP, res_off, RAX, 4);
            }
        }
        (LoweredUnaryOp::Not, ValueClass::Bool) => {
            emit_load_scalar_peeled(ctx, em, operand, RAX)?;
            em.b.emit2("xor", Operand::Reg(reg8(RAX)), Operand::Imm(1));
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        (LoweredUnaryOp::Not, ValueClass::Int { bits, .. }) => {
            let bytes = (bits / 8) as u64;
            emit_load_scalar_peeled(ctx, em, operand, RAX)?;
            em.b.emit1("not", Operand::Reg(reg_of_bytes(RAX, bytes)));
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        other => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("unsupported unary op {:?}", other),
            ));
        }
    }
    Ok(())
}

fn emit_direct_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    callee_id: LoweredRoutineId,
    args: &[LoweredLocalId],
) -> BackendResult<()> {
    let callee = ctx.routine(callee_id)?;
    let callee_abi = ctx.layout.routine_abi(callee)?;
    let callee_sym = ctx.routine_symbol(callee_id)?;
    let sig_id = callee.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("callee '{}' missing signature", callee.name),
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let (ret_ty, err_ty) = match ctx.workspace.type_table().get(resolved_sig) {
        Some(LoweredType::Routine(sig)) => (sig.return_type, sig.error_type),
        _ => (None, None),
    };
    emit_call_with_abi(
        ctx,
        em,
        result,
        &callee_abi,
        ret_ty,
        err_ty,
        args,
        CallTarget::Symbol(callee_sym),
        false,
    )
}

fn emit_indirect_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    callee_local: LoweredLocalId,
    args: &[LoweredLocalId],
) -> BackendResult<()> {
    let callee_ty = em.local_type(callee_local)?;
    let peeled = ctx.peel_owned_and_borrowed(callee_ty)?;
    let sig = match ctx.workspace.type_table().get(peeled) {
        Some(LoweredType::Routine(sig)) => sig.clone(),
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("CallIndirect callee is not a routine type: {other:?}"),
            ));
        }
    };
    let thunk_abi = ctx.thunk_abi_for_signature(&sig)?;
    let set = em.b.fresh_label("callee_set");
    let _ = emit_load_value_addr(ctx, em, callee_local, RAX)?;
    em.b.emit2(
        "cmp",
        Operand::Mem(mem_base(RAX, 0, Some(64))),
        Operand::Imm(0),
    );
    em.b.jcc_label("jne", set.clone());
    let text = b"uninitialized routine value";
    let text_sym = ctx.intern_str(text);
    em.b.lea_sym(RDI, text_sym);
    em.b.mov_ri(RSI, text.len() as i64);
    em.b.call_sym(ctx.trap_symbol("fol_rt_panic_msg"));
    em.b.emit0("ud2");
    em.b.label(set);
    emit_call_with_abi(
        ctx,
        em,
        result,
        &thunk_abi,
        sig.return_type,
        sig.error_type,
        args,
        CallTarget::Indirect(callee_local),
        true,
    )
}

enum CallTarget {
    Symbol(String),
    Indirect(LoweredLocalId),
}

#[allow(clippy::too_many_arguments)]
fn emit_call_with_abi(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    abi: &RoutineAbi,
    ret_ty: Option<LoweredTypeId>,
    err_ty: Option<LoweredTypeId>,
    args: &[LoweredLocalId],
    target: CallTarget,
    is_indirect: bool,
) -> BackendResult<()> {
    let param_slice = if is_indirect {
        &abi.params[1..]
    } else {
        &abi.params[..]
    };

    let stack_arg_base = align_up(abi.stack_arg_bytes, 16);
    // Plan stack staging slots for args that need deep cloning or mutex marshaling.
    let mut clone_offsets: Vec<Option<i64>> = vec![None; args.len()];
    let mut staging_bytes = 0u64;
    for (idx, param) in param_slice.iter().enumerate() {
        if idx >= args.len() {
            break;
        }
        let arg_is_mutex = em.is_mutex_local(args[idx]);
        if param.is_mutex || arg_is_mutex || type_needs_clone(ctx, param.type_id)? {
            let aligned = align_up(staging_bytes, param.layout.align.max(1));
            clone_offsets[idx] = Some((stack_arg_base + aligned) as i64);
            staging_bytes = aligned + param.layout.size;
        }
    }

    let result_aliases_arg = result.is_some_and(|res_id| args.contains(&res_id));
    let needs_stage_sret = abi.has_sret && (result.is_none() || result_aliases_arg);
    let stage_sret_off = stack_arg_base + align_up(staging_bytes, 16);
    let stage_sret_bytes = if needs_stage_sret {
        align_up(abi.return_layout.size.max(1), 16)
    } else {
        0
    };
    let stack_alloc = align_up(
        stack_arg_base + align_up(staging_bytes, 16) + stage_sret_bytes,
        16,
    );

    // Drop old result slot before call when it does not alias any argument.
    if let Some(res_id) = result {
        if !result_aliases_arg {
            emit_drop_local_slot(ctx, em, res_id)?;
        }
    }

    if stack_alloc > 0 {
        em.b.emit_sub_rsp(stack_alloc);
    }

    if em.cleanup_off.is_some() {
        for (&arg, param) in args.iter().zip(param_slice) {
            if em.is_mutex_local(arg) && !param.is_mutex {
                emit_load_mutex_guard_ptr(em, arg, R11)?;
            }
        }
    }

    // 0. Deep-clone heap-owning args, marshal mutex handles, and rc_inc RC-bearing args.
    for (idx, (&arg_local, param)) in args.iter().zip(param_slice.iter()).enumerate() {
        let arg_is_mutex = em.is_mutex_local(arg_local);
        if let Some(rsp_off) = clone_offsets[idx] {
            if param.is_mutex {
                if arg_is_mutex {
                    let arg_off = em.local_off(arg_local)?;
                    emit_ensure_mutex_handle_initialized(ctx, em, arg_local)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(arg_off, Some(64))),
                    );
                    em.b.call_sym("fol_rt_mutex_clone");
                    em.b.store_gpr_to_mem(RSP, rsp_off, RAX, 8);
                } else {
                    let inner_layout = ctx.layout.layout_of(param.type_id)?;
                    let tmp_bytes = align_up(inner_layout.size.max(1), 16);
                    em.b.emit_sub_rsp(tmp_bytes);
                    let _ = emit_load_arg_of_type_addr(ctx, em, arg_local, param.type_id, R11)?;
                    em.b.mov_rr(R10, RSP);
                    emit_transfer_local_at(ctx, em, arg_local, param.type_id, R10, R11)?;
                    em.b.mov_ri(RDI, inner_layout.size as i64);
                    em.b.mov_ri(RSI, inner_layout.align.max(1) as i64);
                    em.b.mov_rr(RDX, RSP);
                    emit_load_drop_fn_ptr(ctx, &mut em.b, param.type_id, RCX)?;
                    em.b.call_sym("fol_rt_mutex_new");
                    em.b.emit_add_rsp(tmp_bytes);
                    em.b.store_gpr_to_mem(RSP, rsp_off, RAX, 8);
                }
            } else if arg_is_mutex {
                em.b.lea_base(R10, RSP, rsp_off);
                emit_load_mutex_guard_ptr(em, arg_local, R11)?;
                emit_deep_clone_value_at(ctx, &mut em.b, param.type_id, R10, R11)?;
            } else {
                let arg_off = em.local_off(arg_local)?;
                em.b.lea_base(R10, RSP, rsp_off);
                em.b.lea_rbp(R11, arg_off);
                emit_transfer_local_at(ctx, em, arg_local, param.type_id, R10, R11)?;
            }
        } else if type_needs_drop(ctx, param.type_id)? {
            let arg_off = em.local_off(arg_local)?;
            em.b.lea_rbp(R10, arg_off);
            emit_rc_inc_value_at(ctx, &mut em.b, param.type_id, R10)?;
        }
    }

    // 1. Place stack-overflow arguments first.
    for (idx, (&arg_local, param)) in args.iter().zip(param_slice.iter()).enumerate() {
        let ParamLoc::StackArg(callee_rbp_off) = param.loc else {
            continue;
        };
        let rsp_off = callee_rbp_off - 16;
        if let Some(stage_off) = clone_offsets[idx] {
            if param.by_ptr {
                em.b.lea_base(RAX, RSP, stage_off);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(rsp_off, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
            } else if let ValueClass::Float { bits } = param.layout.class {
                em.b.load_xmm_from_mem(0, RSP, stage_off, bits);
                em.b.store_xmm_to_mem(RSP, rsp_off, 0, bits);
            } else {
                em.b.load_from_mem(RAX, RSP, stage_off, param.layout);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(rsp_off, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
            }
        } else if param.by_ptr {
            let arg_off = em.local_off(arg_local)?;
            em.b.lea_rbp(RAX, arg_off);
            em.b.emit2(
                "mov",
                Operand::Mem(mem_rsp(rsp_off, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        } else if let ValueClass::Float { bits } = param.layout.class {
            if let Some((src_xmm, _)) = em.xmm_of(arg_local) {
                em.b.store_xmm_to_mem(RSP, rsp_off, src_xmm, bits);
            } else {
                let arg_off = em.local_off(arg_local)?;
                em.b.load_xmm_from_mem(0, RBP, arg_off, bits);
                em.b.store_xmm_to_mem(RSP, rsp_off, 0, bits);
            }
        } else {
            emit_load_call_scalar_arg(ctx, em, arg_local, param.type_id, param.layout, RAX)?;
            em.b.emit2(
                "mov",
                Operand::Mem(mem_rsp(rsp_off, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        }
    }

    // 2. Load XMM arguments (register-to-register first via parallel moves, then memory loads).
    let mut xmm_arg_moves: Vec<(u8, u8, u16)> = Vec::new();
    let mut xmm_mem_loads: Vec<(u8, Option<i64>, LoweredLocalId, u16)> = Vec::new();
    for (idx, (&arg_local, param)) in args.iter().zip(param_slice.iter()).enumerate() {
        if let ParamLoc::RegXmm(xmm_idx) = param.loc {
            let bits = match param.layout.class {
                ValueClass::Float { bits } => bits,
                _ => 64,
            };
            if let Some(stage_off) = clone_offsets[idx] {
                xmm_mem_loads.push((xmm_idx, Some(stage_off), arg_local, bits));
            } else if let Some((src_xmm, _)) = em.xmm_of(arg_local) {
                xmm_arg_moves.push((xmm_idx, src_xmm, bits));
            } else {
                xmm_mem_loads.push((xmm_idx, None, arg_local, bits));
            }
        }
    }
    if !xmm_arg_moves.is_empty() {
        emit_xmm_parallel_moves(&mut em.b, &xmm_arg_moves, false);
    }
    for (xmm_idx, stage_off, arg_local, bits) in xmm_mem_loads {
        if let Some(off) = stage_off {
            em.b.load_xmm_from_mem(xmm_idx, RSP, off, bits);
        } else {
            let arg_off = em.local_off(arg_local)?;
            em.b.load_xmm_from_mem(xmm_idx, RBP, arg_off, bits);
        }
    }

    // 3. Load GPR arguments.
    for (idx, (&arg_local, param)) in args.iter().zip(param_slice.iter()).enumerate() {
        if let ParamLoc::RegGpr(gpr_idx) = param.loc {
            let reg = SYSV_GPR_ARGS[gpr_idx as usize];
            if let Some(stage_off) = clone_offsets[idx] {
                if param.by_ptr {
                    em.b.lea_base(reg, RSP, stage_off);
                } else {
                    em.b.load_from_mem(reg, RSP, stage_off, param.layout);
                }
            } else if param.by_ptr {
                let arg_off = em.local_off(arg_local)?;
                em.b.lea_rbp(reg, arg_off);
            } else {
                emit_load_call_scalar_arg(ctx, em, arg_local, param.type_id, param.layout, reg)?;
            }
        }
    }

    // 4. Load hidden `sret` into RDI (if present).
    if abi.has_sret {
        if needs_stage_sret {
            em.b.lea_base(RDI, RSP, stage_sret_off as i64);
        } else if let Some(res_id) = result {
            let res_off = em.local_off(res_id)?;
            em.b.lea_rbp(RDI, res_off);
        }
    }

    // 5. Invoke target.
    let note = CallNote {
        shape: shape_of(abi),
        stack: abi.stack_arg_bytes,
        forgets: ctx.optimizes && super::owned::forgets_addresses(ctx, abi, [ret_ty, err_ty])?,
    };
    match target {
        CallTarget::Symbol(sym) => {
            em.b.call_notes.insert(em.b.items.len(), note);
            em.b.call_sym(sym);
        }
        CallTarget::Indirect(callee_local) => {
            let _ = emit_load_value_addr(ctx, em, callee_local, R11)?;
            let env_reg = if abi.has_sret { RSI } else { RDI };
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(env_reg)),
                Operand::Mem(mem_base(R11, 8, Some(64))),
            );
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            em.b.call_notes.insert(em.b.items.len(), note);
            em.b.call_reg(R10);
        }
    }

    // Commit staged sret result or drop ignored RC-bearing return value.
    if let Some(res_id) = result {
        if abi.has_sret && result_aliases_arg {
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            em.b.lea_rbp(R10, res_off);
            em.b.lea_base(R11, RSP, stage_sret_off as i64);
            em.b.emit_copy_bytes(R10, R11, abi.return_layout.size);
        }
    } else if abi.has_sret {
        if let Some(et) = err_ty {
            let rec = ctx.layout.recover_layout(ret_ty, et)?;
            let ok_rc = ret_ty
                .map(|t| type_needs_drop(ctx, t))
                .transpose()?
                .unwrap_or(false);
            let err_rc = type_needs_drop(ctx, et)?;
            if ok_rc || err_rc {
                let err_lbl = em.b.fresh_label("ign_rec_e");
                let done_lbl = em.b.fresh_label("ign_rec_d");
                em.b.emit2(
                    "cmp",
                    Operand::Mem(mem_rsp(stage_sret_off as i64, Some(8))),
                    Operand::Imm(0),
                );
                em.b.jcc_label("jne", err_lbl.clone());
                if let Some(ot) = ret_ty {
                    if ok_rc {
                        em.b.lea_base(R10, RSP, (stage_sret_off + rec.payload_offset) as i64);
                        emit_drop_value_at(ctx, &mut em.b, ot, R10)?;
                    }
                }
                em.b.jmp_label(done_lbl.clone());
                em.b.label(err_lbl);
                if err_rc {
                    em.b.lea_base(R10, RSP, (stage_sret_off + rec.payload_offset) as i64);
                    emit_drop_value_at(ctx, &mut em.b, et, R10)?;
                }
                em.b.label(done_lbl);
            }
        } else if let Some(rt) = ret_ty {
            if type_needs_drop(ctx, rt)? {
                em.b.lea_base(R10, RSP, stage_sret_off as i64);
                emit_drop_value_at(ctx, &mut em.b, rt, R10)?;
            }
        }
    } else if abi.return_loc == ReturnLoc::GprRax {
        if let Some(rt) = ret_ty {
            if type_needs_drop(ctx, rt)? {
                em.b.emit_sub_rsp(16);
                em.b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(0, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
                em.b.mov_rr(R10, RSP);
                emit_drop_value_at(ctx, &mut em.b, rt, R10)?;
                em.b.emit_add_rsp(16);
            }
        }
    }

    if stack_alloc > 0 {
        em.b.emit_add_rsp(stack_alloc);
    }

    // 6. Store scalar return value into `result` slot (if any).
    if let Some(res_id) = result {
        match abi.return_loc {
            ReturnLoc::Void | ReturnLoc::Sret => {}
            ReturnLoc::GprRax => {
                if result_aliases_arg && em.reg_of(res_id).is_none() {
                    em.b.emit_sub_rsp(16);
                    em.b.emit2(
                        "mov",
                        Operand::Mem(mem_rsp(0, Some(64))),
                        Operand::Reg(reg64(RAX)),
                    );
                    emit_drop_local_slot(ctx, em, res_id)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    em.b.emit_add_rsp(16);
                }
                emit_store_local_gpr(em, res_id, RAX)?;
            }
            ReturnLoc::Xmm0 => {
                let bits = match abi.return_layout.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                emit_store_local_xmm(em, res_id, 0, bits)?;
            }
        }
    }

    Ok(())
}

/// Loads a scalar argument into `dst_reg`, handling raw-pointer marshaling for `asm` routines.
/// Clobbers ONLY `R10` and `dst_reg`.
fn emit_load_call_scalar_arg(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_local: LoweredLocalId,
    param_ty: LoweredTypeId,
    param_layout: TypeLayout,
    dst_reg: u8,
) -> BackendResult<()> {
    let resolved_param = ctx.layout.resolve_type_id(param_ty)?;
    if matches!(
        ctx.workspace.type_table().get(resolved_param),
        Some(LoweredType::Pointer { raw: true, .. })
    ) {
        if let Ok(arg_ty) = em.local_type(arg_local) {
            if let Some(LoweredType::Borrowed { inner, .. }) = ctx
                .workspace
                .type_table()
                .get(ctx.layout.resolve_type_id(arg_ty)?)
            {
                if matches!(
                    ctx.workspace
                        .type_table()
                        .get(ctx.layout.resolve_type_id(*inner)?),
                    Some(LoweredType::Vector { .. })
                ) {
                    if let Some(breg) = em.borrow_reg_of(arg_local) {
                        em.b.emit2(
                            "mov",
                            Operand::Reg(reg64(dst_reg)),
                            Operand::Mem(mem_base(breg, 0, Some(64))),
                        );
                    } else {
                        let arg_off = em.local_off(arg_local)?;
                        em.b.emit2(
                            "mov",
                            Operand::Reg(reg64(dst_reg)),
                            Operand::Mem(mem_rbp(arg_off, Some(64))),
                        );
                        em.b.emit2(
                            "mov",
                            Operand::Reg(reg64(dst_reg)),
                            Operand::Mem(mem_base(dst_reg, 0, Some(64))),
                        );
                    }
                    return Ok(());
                }
            }
        }
    }
    if let Some(reg) = em.reg_of(arg_local) {
        em.b.mov_rr(dst_reg, reg);
        return Ok(());
    }
    let arg_off = em.local_off(arg_local)?;
    em.b.load_from_mem(dst_reg, RBP, arg_off, param_layout);
    Ok(())
}

/// Allocates and populates the heap argument environment for `SpawnCall` / `AsyncCall`.
/// Leaves the environment pointer in `RBX` (or `0` when the environment is zero-sized).
fn emit_pack_spawn_env(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    callee_id: LoweredRoutineId,
    args: &[LoweredLocalId],
) -> BackendResult<RoutineAbi> {
    let callee = ctx.routine(callee_id)?;
    let callee_abi = ctx.layout.routine_abi(callee)?;
    let (env_size, env_align, env_fields) = ctx.spawn_env_layout(&callee_abi.params)?;
    if env_size == 0 {
        em.b.mov_ri(RBX, 0);
        return Ok(callee_abi);
    }

    em.b.mov_ri(RDI, env_size as i64);
    em.b.mov_ri(RSI, env_align.max(1) as i64);
    em.b.call_sym("fol_rt_alloc");
    em.b.mov_rr(RBX, RAX);
    if em.cleanup_off.is_some() {
        ctx.env_drops.insert(callee_id);
        emit_cleanup_hold(em, RBX, ModuleContext::env_drop_symbol(callee_id));
    }

    for ((&arg_local, param), &(field_off, field_layout)) in args
        .iter()
        .zip(callee_abi.params.iter())
        .zip(env_fields.iter())
    {
        if field_layout.size == 0 {
            continue;
        }
        let arg_off = em.local_off(arg_local)?;
        let arg_is_mutex = em.is_mutex_local(arg_local);
        if param.is_mutex {
            if arg_is_mutex {
                emit_ensure_mutex_handle_initialized(ctx, em, arg_local)?;
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rbp(arg_off, Some(64))),
                );
                em.b.call_sym("fol_rt_mutex_clone");
                em.b.store_gpr_to_mem(RBX, field_off as i64, RAX, 8);
            } else {
                let inner_layout = ctx.layout.layout_of(param.type_id)?;
                let tmp_bytes = align_up(inner_layout.size.max(1), 16);
                em.b.emit_sub_rsp(tmp_bytes);
                let _ = emit_load_arg_of_type_addr(ctx, em, arg_local, param.type_id, R11)?;
                em.b.mov_rr(R10, RSP);
                emit_transfer_local_at(ctx, em, arg_local, param.type_id, R10, R11)?;
                em.b.mov_ri(RDI, inner_layout.size as i64);
                em.b.mov_ri(RSI, inner_layout.align.max(1) as i64);
                em.b.mov_rr(RDX, RSP);
                emit_load_drop_fn_ptr(ctx, &mut em.b, param.type_id, RCX)?;
                em.b.call_sym("fol_rt_mutex_new");
                em.b.emit_add_rsp(tmp_bytes);
                em.b.store_gpr_to_mem(RBX, field_off as i64, RAX, 8);
            }
        } else {
            let _ = emit_load_arg_of_type_addr(ctx, em, arg_local, param.type_id, R11)?;
            em.b.lea_base(R10, RBX, field_off as i64);
            emit_transfer_local_at(ctx, em, arg_local, param.type_id, R10, R11)?;
        }
    }

    Ok(callee_abi)
}

fn emit_spawn_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    callee_id: LoweredRoutineId,
    args: &[LoweredLocalId],
    detached: bool,
) -> BackendResult<()> {
    ctx.spawn_thunks.insert(callee_id);
    let _ = emit_pack_spawn_env(ctx, em, callee_id, args)?;
    let thunk_sym = ModuleContext::spawn_thunk_symbol(callee_id);
    em.b.lea_sym(RDI, thunk_sym);
    em.b.mov_rr(RSI, RBX);
    em.b.mov_ri(RDX, i64::from(detached));
    em.b.call_sym("fol_rt_spawn_task");
    emit_cleanup_release(em);
    Ok(())
}

fn emit_async_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    callee_id: LoweredRoutineId,
    args: &[LoweredLocalId],
) -> BackendResult<()> {
    ctx.async_thunks.insert(callee_id);
    let callee_abi = emit_pack_spawn_env(ctx, em, callee_id, args)?;
    let callee = ctx.routine(callee_id)?;
    let sig_id = callee.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("async callee '{}' missing signature", callee.name),
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let (ret_ty, err_ty) = match ctx.workspace.type_table().get(resolved_sig) {
        Some(LoweredType::Routine(sig)) => (sig.return_type, sig.error_type),
        _ => (None, None),
    };
    let thunk_sym = ModuleContext::async_thunk_symbol(callee_id);
    let res_size = callee_abi.return_layout.size;
    let res_align = callee_abi.return_layout.align.max(1);
    em.b.lea_sym(RDI, thunk_sym);
    em.b.mov_rr(RSI, RBX);
    em.b.mov_ri(RDX, res_size as i64);
    em.b.mov_ri(RCX, res_align as i64);
    if let Some(et) = err_ty {
        let ok_rc = ret_ty
            .map(|t| type_needs_drop(ctx, t))
            .transpose()?
            .unwrap_or(false);
        let err_rc = type_needs_drop(ctx, et)?;
        if ok_rc || err_rc {
            let drop_sym = ctx.queue_drop_recover(ret_ty, et)?;
            em.b.lea_sym(R8, drop_sym);
        } else {
            em.b.mov_ri(R8, 0);
        }
    } else if let Some(rt) = ret_ty {
        emit_load_drop_fn_ptr(ctx, &mut em.b, rt, R8)?;
    } else {
        em.b.mov_ri(R8, 0);
    }
    em.b.call_sym("fol_rt_eventual_spawn");
    emit_cleanup_release(em);
    if let Some(res_id) = result {
        em.b.emit_sub_rsp(16);
        em.b.store_gpr_to_mem(RSP, 0, RAX, 8);
        emit_drop_local_slot(ctx, em, res_id)?;
        let res_off = em.local_off(res_id)?;
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
        em.b.emit_add_rsp(16);
    } else {
        em.b.mov_rr(RDI, RAX);
        em.b.call_sym("fol_rt_eventual_drop");
    }
    Ok(())
}

fn emit_await_eventual(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    eventual: LoweredLocalId,
    error_type: Option<LoweredTypeId>,
) -> BackendResult<()> {
    let evt_ty = emit_load_value_addr(ctx, em, eventual, R10)?;
    let resolved_evt = ctx.layout.resolve_type_id(evt_ty)?;
    let (value_type, evt_err) = match ctx.workspace.type_table().get(resolved_evt) {
        Some(LoweredType::Eventual {
            value_type,
            error_type,
        }) => (*value_type, *error_type),
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("AwaitEventual expected Eventual type, got {other:?}"),
            ));
        }
    };
    let effective_err = error_type.or(evt_err);
    let res_layout = if let Some(err_ty) = effective_err {
        ctx.layout
            .recover_layout(Some(value_type), err_ty)?
            .as_type_layout()
    } else {
        ctx.layout.layout_of(value_type)?
    };

    // Take ownership of the eventual handle and zero the source slot to prevent exit double-drop.
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RBX)),
        Operand::Mem(mem_base(R10, 0, Some(64))),
    );
    em.b.mov_ri(RAX, 0);
    em.b.store_gpr_to_mem(R10, 0, RAX, 8);

    if let Some(res_id) = result {
        let slot_layout = em.local_layout(res_id)?;
        if slot_layout.size != res_layout.size {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "AwaitEventual result local {:?} size {} does not match eventual payload size {}",
                    res_id, slot_layout.size, res_layout.size
                ),
            ));
        }
        em.b.emit_sub_rsp(16);
        em.b.store_gpr_to_mem(RSP, 0, RBX, 8);
        emit_drop_local_slot(ctx, em, res_id)?;
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        em.b.emit_add_rsp(16);
        let res_off = em.local_off(res_id)?;
        em.b.lea_rbp(RSI, res_off);
        em.b.mov_ri(RDX, res_layout.size as i64);
        em.b.call_sym("fol_rt_eventual_await");
    } else {
        let tmp_bytes = align_up(res_layout.size.max(1), 16);
        em.b.emit_sub_rsp(tmp_bytes);
        em.b.mov_rr(RDI, RBX);
        em.b.mov_rr(RSI, RSP);
        em.b.mov_ri(RDX, res_layout.size as i64);
        em.b.call_sym("fol_rt_eventual_await");
        if let Some(err_ty) = effective_err {
            let rec = ctx.layout.recover_layout(Some(value_type), err_ty)?;
            let ok_rc = type_needs_drop(ctx, value_type)?;
            let err_rc = type_needs_drop(ctx, err_ty)?;
            if ok_rc || err_rc {
                let err_lbl = em.b.fresh_label("awt_ign_e");
                let done_lbl = em.b.fresh_label("awt_ign_d");
                em.b.emit2("cmp", Operand::Mem(mem_rsp(0, Some(8))), Operand::Imm(0));
                em.b.jcc_label("jne", err_lbl.clone());
                if ok_rc {
                    em.b.lea_base(R10, RSP, rec.payload_offset as i64);
                    emit_drop_value_at(ctx, &mut em.b, value_type, R10)?;
                }
                em.b.jmp_label(done_lbl.clone());
                em.b.label(err_lbl);
                if err_rc {
                    em.b.lea_base(R10, RSP, rec.payload_offset as i64);
                    emit_drop_value_at(ctx, &mut em.b, err_ty, R10)?;
                }
                em.b.label(done_lbl);
            }
        } else if type_needs_drop(ctx, value_type)? {
            em.b.mov_rr(R10, RSP);
            emit_drop_value_at(ctx, &mut em.b, value_type, R10)?;
        }
        em.b.emit_add_rsp(tmp_bytes);
    }
    Ok(())
}

fn emit_init_channel(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    channel: LoweredLocalId,
) -> BackendResult<()> {
    emit_drop_local_slot(ctx, em, channel)?;
    let ch_off = em.local_off(channel)?;
    let ch_ty = ctx.layout.resolve_type_id(em.local_type(channel)?)?;
    let elem_ty = match ctx.workspace.type_table().get(ch_ty) {
        Some(LoweredType::Channel { element_type }) => *element_type,
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("InitChannel expected Channel type, got {other:?}"),
            ));
        }
    };
    let elem_layout = ctx.layout.layout_of(elem_ty)?;
    em.b.mov_ri(RDI, elem_layout.size as i64);
    em.b.mov_ri(RSI, elem_layout.align.max(1) as i64);
    emit_load_drop_fn_ptr(ctx, &mut em.b, elem_ty, RDX)?;
    em.b.call_sym("fol_rt_chan_new");
    em.b.store_gpr_to_mem(RBP, ch_off, RAX, 8);
    Ok(())
}

fn emit_channel_sender(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    channel: LoweredLocalId,
) -> BackendResult<()> {
    let Some(res_id) = result else {
        return Ok(());
    };
    emit_drop_local_slot(ctx, em, res_id)?;
    let res_off = em.local_off(res_id)?;
    let ch_ty = emit_load_value_addr(ctx, em, channel, R10)?;
    let resolved = ctx.layout.resolve_type_id(ch_ty)?;
    let is_sender = matches!(
        ctx.workspace.type_table().get(resolved),
        Some(LoweredType::ChannelSender { .. })
    );
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_base(R10, 0, Some(64))),
    );
    em.b.call_sym(if is_sender {
        "fol_rt_sender_clone"
    } else {
        "fol_rt_chan_acquire_sender"
    });
    em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
    Ok(())
}

fn emit_channel_receiver(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    channel: LoweredLocalId,
) -> BackendResult<()> {
    let Some(res_id) = result else {
        return Ok(());
    };
    emit_drop_local_slot(ctx, em, res_id)?;
    let res_off = em.local_off(res_id)?;
    let _ = emit_load_value_addr(ctx, em, channel, R10)?;
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_base(R10, 0, Some(64))),
    );
    em.b.call_sym("fol_rt_chan_acquire_receiver");
    em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
    // A receive that finds no receiver gives up the channel's own sender.
    let ch_ty = ctx.peel_owned_and_borrowed(em.local_type(channel)?)?;
    if let Some(LoweredType::Channel { element_type }) = ctx.workspace.type_table().get(ch_ty) {
        let size = ctx.layout.layout_of(*element_type)?.size;
        em.b.mov_rr(RDI, RAX);
        em.b.mov_ri(RSI, 0);
        em.b.mov_ri(RDX, size as i64);
        em.b.call_sym("fol_rt_chan_try_recv");
    }
    Ok(())
}

fn emit_channel_send(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    channel: LoweredLocalId,
    value: LoweredLocalId,
) -> BackendResult<()> {
    let ch_ty_raw = em.local_type(channel)?;
    let ch_ty = ctx.peel_owned_and_borrowed(ch_ty_raw)?;
    let (elem_ty, is_sender) = match ctx.workspace.type_table().get(ch_ty) {
        Some(LoweredType::Channel { element_type }) => (*element_type, false),
        Some(LoweredType::ChannelSender { element_type }) => (*element_type, true),
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("ChannelSend expected Channel or ChannelSender, got {other:?}"),
            ));
        }
    };
    let elem_layout = ctx.layout.layout_of(elem_ty)?;
    let tmp_bytes = align_up(elem_layout.size.max(1), 16);
    let stack = 16 + tmp_bytes;
    em.b.emit_sub_rsp(stack);

    // Stage an owned copy/transfer of the element at [rsp + 16].
    if elem_layout.size > 0 {
        let _ = emit_load_arg_of_type_addr(ctx, em, value, elem_ty, R11)?;
        em.b.lea_base(R10, RSP, 16);
        emit_transfer_local_at(ctx, em, value, elem_ty, R10, R11)?;
    }

    let _ = emit_load_value_addr(ctx, em, channel, R10)?;
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_base(R10, 0, Some(64))),
    );
    em.b.lea_base(RSI, RSP, 16);
    em.b.mov_ri(RDX, elem_layout.size as i64);
    em.b.call_sym(if is_sender {
        "fol_rt_sender_send"
    } else {
        "fol_rt_chan_send"
    });
    em.b.store_gpr_to_mem(RSP, 0, RAX, 1);

    if let Some(res_id) = result {
        emit_drop_local_slot(ctx, em, res_id)?;
        let res_off = em.local_off(res_id)?;
        let res_ty = em.local_type(res_id)?;
        let shell = ctx.layout.shell_layout(res_ty)?;
        em.b.lea_rbp(R10, res_off);
        em.b.emit_zero_bytes(R10, shell.size);

        let ok_lbl = em.b.fresh_label("ch_snd_ok");
        em.b.emit2("cmp", Operand::Mem(mem_rsp(0, Some(8))), Operand::Imm(0));
        em.b.jcc_label("je", ok_lbl.clone());
        em.b.emit2(
            "mov",
            Operand::Mem(mem_rbp(res_off, Some(8))),
            Operand::Imm(1),
        );
        if elem_layout.size > 0 {
            em.b.lea_rbp(R10, res_off + shell.payload_offset as i64);
            em.b.lea_base(R11, RSP, 16);
            em.b.emit_copy_bytes(R10, R11, elem_layout.size);
        }
        em.b.label(ok_lbl);
    } else if type_needs_drop(ctx, elem_ty)? {
        let ok_lbl = em.b.fresh_label("ch_snd_ign_ok");
        em.b.emit2("cmp", Operand::Mem(mem_rsp(0, Some(8))), Operand::Imm(0));
        em.b.jcc_label("je", ok_lbl.clone());
        em.b.lea_base(R10, RSP, 16);
        emit_drop_value_at(ctx, &mut em.b, elem_ty, R10)?;
        em.b.label(ok_lbl);
    }

    em.b.emit_add_rsp(stack);
    Ok(())
}

fn emit_channel_receive(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    channel: LoweredLocalId,
    non_blocking: bool,
) -> BackendResult<()> {
    let ch_ty_raw = em.local_type(channel)?;
    let ch_ty = ctx.peel_owned_and_borrowed(ch_ty_raw)?;
    let (elem_ty, is_receiver) = match ctx.workspace.type_table().get(ch_ty) {
        Some(LoweredType::Channel { element_type }) => (*element_type, false),
        Some(LoweredType::ChannelReceiver { element_type }) => (*element_type, true),
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("channel receive expected Channel or ChannelReceiver, got {other:?}"),
            ));
        }
    };
    let elem_layout = ctx.layout.layout_of(elem_ty)?;
    let sym = match (is_receiver, non_blocking) {
        (true, false) => "fol_rt_receiver_recv",
        (true, true) => "fol_rt_receiver_try_recv",
        (false, false) => "fol_rt_chan_recv",
        (false, true) => "fol_rt_chan_try_recv",
    };

    if let Some(res_id) = result {
        emit_drop_local_slot(ctx, em, res_id)?;
        let res_off = em.local_off(res_id)?;
        let res_ty = em.local_type(res_id)?;
        let shell = ctx.layout.shell_layout(res_ty)?;
        em.b.lea_rbp(R10, res_off);
        em.b.emit_zero_bytes(R10, shell.size);

        let _ = emit_load_value_addr(ctx, em, channel, R10)?;
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_base(R10, 0, Some(64))),
        );
        em.b.lea_rbp(RSI, res_off + shell.payload_offset as i64);
        em.b.mov_ri(RDX, elem_layout.size as i64);
        em.b.call_sym(sym);
        em.b.store_gpr_to_mem(RBP, res_off, RAX, 1);
    } else {
        let tmp_bytes = align_up(elem_layout.size.max(1), 16);
        em.b.emit_sub_rsp(tmp_bytes);
        let _ = emit_load_value_addr(ctx, em, channel, R10)?;
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_base(R10, 0, Some(64))),
        );
        em.b.mov_rr(RSI, RSP);
        em.b.mov_ri(RDX, elem_layout.size as i64);
        em.b.call_sym(sym);
        if type_needs_drop(ctx, elem_ty)? {
            let empty_lbl = em.b.fresh_label("ch_rcv_nil");
            em.b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
            em.b.jcc_label("jz", empty_lbl.clone());
            em.b.mov_rr(R10, RSP);
            emit_drop_value_at(ctx, &mut em.b, elem_ty, R10)?;
            em.b.label(empty_lbl);
        }
        em.b.emit_add_rsp(tmp_bytes);
    }
    Ok(())
}

fn emit_channel_is_closed(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    channel: LoweredLocalId,
) -> BackendResult<()> {
    let ch_ty = emit_load_value_addr(ctx, em, channel, R10)?;
    let resolved = ctx.layout.resolve_type_id(ch_ty)?;
    let is_receiver = matches!(
        ctx.workspace.type_table().get(resolved),
        Some(LoweredType::ChannelReceiver { .. })
    );
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_base(R10, 0, Some(64))),
    );
    em.b.call_sym(if is_receiver {
        "fol_rt_receiver_is_closed"
    } else {
        "fol_rt_chan_is_closed"
    });
    if let Some(res_id) = result {
        let res_off = em.local_off(res_id)?;
        em.b.store_gpr_to_mem(RBP, res_off, RAX, 1);
    }
    Ok(())
}

/// Computes `ChannelSender` locals that should be dropped immediately after their last use
/// or on CFG edges where they transition from live/defined to dead, so channel receivers observe
/// EOF without waiting for the enclosing routine to return.
#[allow(clippy::type_complexity)]
fn compute_sender_last_use_drops(
    ctx: &ModuleContext<'_>,
    routine: &LoweredRoutine,
) -> BackendResult<(
    HashMap<LoweredInstrId, Vec<LoweredLocalId>>,
    HashMap<LoweredBlockId, Vec<LoweredLocalId>>,
)> {
    let mut borrowed_owners: HashSet<LoweredLocalId> = HashSet::default();
    for instr in routine.instructions.iter() {
        if let LoweredInstrKind::ConstructBorrow { owner, .. } = instr.kind {
            borrowed_owners.insert(owner);
        }
    }

    let mut sender_locals: HashSet<LoweredLocalId> = HashSet::default();
    for local in routine.locals.iter() {
        if borrowed_owners.contains(&local.id)
            || routine.mutex_params.contains(&local.id)
            || routine.recoverable_error_type(local.id).is_some()
        {
            continue;
        }
        if let Some(ty_id) = local.type_id {
            let resolved = ctx.layout.resolve_type_id(ty_id)?;
            if matches!(
                ctx.workspace.type_table().get(resolved),
                Some(LoweredType::ChannelSender { .. })
            ) {
                sender_locals.insert(local.id);
            }
        }
    }

    if sender_locals.is_empty() {
        return Ok((HashMap::default(), HashMap::default()));
    }

    let block_count = routine.blocks.len();
    let mut use_sets: Vec<HashSet<LoweredLocalId>> = vec![HashSet::default(); block_count];
    let mut def_sets: Vec<HashSet<LoweredLocalId>> = vec![HashSet::default(); block_count];
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); block_count];

    for block in routine.blocks.iter() {
        let b = block.id.0;
        for &instr_id in &block.instructions {
            let Some(instr) = routine.instructions.get(instr_id) else {
                continue;
            };
            let mut reads = Vec::new();
            collect_sender_reads(instr, &mut reads);
            for lid in reads {
                if sender_locals.contains(&lid) && !def_sets[b].contains(&lid) {
                    use_sets[b].insert(lid);
                }
            }
            if let Some(written) = instr_written_local(instr) {
                if sender_locals.contains(&written) {
                    def_sets[b].insert(written);
                }
            }
        }
        if let Some(term) = &block.terminator {
            let mut reads = Vec::new();
            collect_terminator_reads(term, &mut reads);
            for lid in reads {
                if sender_locals.contains(&lid) && !def_sets[b].contains(&lid) {
                    use_sets[b].insert(lid);
                }
            }
            match term {
                LoweredTerminator::Jump { target } => succs[b].push(target.0),
                LoweredTerminator::Branch {
                    then_block,
                    else_block,
                    ..
                } => {
                    succs[b].push(then_block.0);
                    succs[b].push(else_block.0);
                }
                LoweredTerminator::Switch { cases, default, .. } => {
                    for (_, target) in cases {
                        succs[b].push(target.0);
                    }
                    if let Some(def) = default {
                        succs[b].push(def.0);
                    }
                }
                LoweredTerminator::Return { .. }
                | LoweredTerminator::Report { .. }
                | LoweredTerminator::Panic { .. }
                | LoweredTerminator::Unreachable => {}
            }
        }
    }

    let mut live_in: Vec<HashSet<LoweredLocalId>> = vec![HashSet::default(); block_count];
    let mut live_out: Vec<HashSet<LoweredLocalId>> = vec![HashSet::default(); block_count];
    let mut changed = true;
    while changed {
        changed = false;
        for b in (0..block_count).rev() {
            let mut out = HashSet::default();
            for &s in &succs[b] {
                if s < block_count {
                    out.extend(live_in[s].iter().copied());
                }
            }
            let mut inn = use_sets[b].clone();
            for &v in &out {
                if !def_sets[b].contains(&v) {
                    inn.insert(v);
                }
            }
            if out != live_out[b] || inn != live_in[b] {
                live_out[b] = out;
                live_in[b] = inn;
                changed = true;
            }
        }
    }

    let mut drops: HashMap<LoweredInstrId, Vec<LoweredLocalId>> = HashMap::default();
    for block in routine.blocks.iter() {
        let b = block.id.0;
        let mut live = live_out[b].clone();
        if let Some(term) = &block.terminator {
            let mut reads = Vec::new();
            collect_terminator_reads(term, &mut reads);
            for lid in reads {
                if sender_locals.contains(&lid) {
                    live.insert(lid);
                }
            }
        }
        for &instr_id in block.instructions.iter().rev() {
            let Some(instr) = routine.instructions.get(instr_id) else {
                continue;
            };
            let written = instr_written_local(instr);
            if let Some(w) = written {
                live.remove(&w);
            }
            let mut reads = Vec::new();
            collect_sender_reads(instr, &mut reads);
            if !matches!(instr.kind, LoweredInstrKind::DropLocal { .. }) {
                let mut seen = HashSet::default();
                for &lid in &reads {
                    if sender_locals.contains(&lid)
                        && !live.contains(&lid)
                        && written != Some(lid)
                        && seen.insert(lid)
                    {
                        drops.entry(instr_id).or_default().push(lid);
                    }
                }
            }
            for lid in reads {
                if sender_locals.contains(&lid) {
                    live.insert(lid);
                }
            }
        }
    }

    // Drop senders on block entries where a predecessor leaves the sender live or defined
    // while the successor block no longer uses it (e.g. loop exits and non-using branches).
    let mut entry_sets: HashMap<LoweredBlockId, BTreeSet<LoweredLocalId>> = HashMap::default();
    for (p, p_succs) in succs.iter().enumerate() {
        for &v in p_succs {
            if v >= block_count {
                continue;
            }
            for &tx in &sender_locals {
                if !live_in[v].contains(&tx)
                    && (live_out[p].contains(&tx) || def_sets[p].contains(&tx))
                {
                    entry_sets.entry(LoweredBlockId(v)).or_default().insert(tx);
                }
            }
        }
    }
    let block_entry_drops: HashMap<LoweredBlockId, Vec<LoweredLocalId>> = entry_sets
        .into_iter()
        .map(|(bid, set)| (bid, set.into_iter().collect()))
        .collect();

    Ok((drops, block_entry_drops))
}

fn instr_written_local(instr: &LoweredInstr) -> Option<LoweredLocalId> {
    match &instr.kind {
        LoweredInstrKind::StoreLocal { local, .. } => Some(*local),
        LoweredInstrKind::InitChannel { channel } => Some(*channel),
        _ => instr.result,
    }
}

fn collect_path_reads(path: &[LoweredPlaceProj], out: &mut Vec<LoweredLocalId>) {
    out.extend(path.iter().filter_map(LoweredPlaceProj::selector));
}

fn collect_sender_reads(instr: &LoweredInstr, out: &mut Vec<LoweredLocalId>) {
    match &instr.kind {
        LoweredInstrKind::Const(LoweredOperand::Local(l)) => out.push(*l),
        LoweredInstrKind::Const(_)
        | LoweredInstrKind::LoadGlobal { .. }
        | LoweredInstrKind::RoutineRef { .. }
        | LoweredInstrKind::InitChannel { .. }
        | LoweredInstrKind::ProcessorYield
        | LoweredInstrKind::DropLocal { .. } => {}
        LoweredInstrKind::LoadLocal { local } | LoweredInstrKind::CloneLocal { local } => {
            out.push(*local)
        }
        LoweredInstrKind::StoreLocal { value, .. }
        | LoweredInstrKind::StoreGlobal { value, .. }
        | LoweredInstrKind::ConstructOwned { value, .. }
        | LoweredInstrKind::ConsumeOwned { value }
        | LoweredInstrKind::ConstructPointer { value, .. } => out.push(*value),
        LoweredInstrKind::Call { args, .. }
        | LoweredInstrKind::SpawnCall { args, .. }
        | LoweredInstrKind::AsyncCall { args, .. }
        | LoweredInstrKind::IntrinsicCall { args, .. }
        | LoweredInstrKind::RuntimeHook { args, .. } => out.extend_from_slice(args),
        LoweredInstrKind::CallIndirect { callee, args, .. } => {
            out.push(*callee);
            out.extend_from_slice(args);
        }
        LoweredInstrKind::AwaitEventual { eventual, .. } => out.push(*eventual),
        LoweredInstrKind::ChannelSender { channel }
        | LoweredInstrKind::ChannelReceiver { channel }
        | LoweredInstrKind::ChannelReceiveOptional { channel }
        | LoweredInstrKind::ChannelTryReceive { channel }
        | LoweredInstrKind::ChannelIsClosed { channel } => out.push(*channel),
        LoweredInstrKind::ChannelSend { channel, value } => {
            out.push(*channel);
            out.push(*value);
        }
        LoweredInstrKind::MutexLock { mutex } | LoweredInstrKind::MutexUnlock { mutex } => {
            out.push(*mutex);
        }
        LoweredInstrKind::StoreMutexValue { mutex, value } => {
            out.push(*mutex);
            out.push(*value);
        }
        LoweredInstrKind::ConstructRecord { fields, .. } => {
            for (_, v) in fields {
                out.push(*v);
            }
        }
        LoweredInstrKind::ConstructEntry { payload, .. } => {
            if let Some(p) = payload {
                out.push(*p);
            }
        }
        LoweredInstrKind::ConstructOptional { value, .. }
        | LoweredInstrKind::ConstructError { value, .. } => {
            if let Some(v) = value {
                out.push(*v);
            }
        }
        LoweredInstrKind::ConstructLinear { elements, .. } => out.extend_from_slice(elements),
        LoweredInstrKind::ConstructSet { members, .. } => out.extend_from_slice(members),
        LoweredInstrKind::ConstructMap { entries, .. } => {
            for &(k, v) in entries {
                out.push(k);
                out.push(v);
            }
        }
        LoweredInstrKind::FieldAccess { base, .. } => out.push(*base),
        LoweredInstrKind::StoreField {
            base, path, value, ..
        } => {
            out.push(*base);
            collect_path_reads(path, out);
            out.push(*value);
        }
        LoweredInstrKind::ReadPlace { base, path }
        | LoweredInstrKind::LengthOfPlace { base, path } => {
            out.push(*base);
            collect_path_reads(path, out);
        }
        LoweredInstrKind::IndexAccess { container, index } => {
            out.push(*container);
            out.push(*index);
        }
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            out.push(*base);
            collect_path_reads(path, out);
            out.push(*index);
            out.push(*value);
        }
        LoweredInstrKind::SliceAccess {
            container,
            start,
            end,
        } => {
            out.push(*container);
            out.push(*start);
            out.push(*end);
        }
        LoweredInstrKind::ContainerMutate {
            base, path, args, ..
        } => {
            out.push(*base);
            collect_path_reads(path, out);
            out.extend_from_slice(args);
        }
        LoweredInstrKind::ConstructBorrow { owner, path, .. } => {
            out.push(*owner);
            collect_path_reads(path, out);
        }
        LoweredInstrKind::ReadBorrow { borrow } | LoweredInstrKind::GiveBackBorrow { borrow } => {
            out.push(*borrow);
        }
        LoweredInstrKind::WeakDowngrade { pointer, .. }
        | LoweredInstrKind::WeakUpgrade { pointer, .. }
        | LoweredInstrKind::DerefPointer { pointer, .. } => out.push(*pointer),
        LoweredInstrKind::StoreDeref { pointer, value } => {
            out.push(*pointer);
            out.push(*value);
        }
        LoweredInstrKind::FinalizeEach {
            container, start, ..
        } => {
            out.push(*container);
            out.extend(*start);
        }
        LoweredInstrKind::ClosureRef { env, .. } => out.extend_from_slice(env),
        LoweredInstrKind::BinaryOp { left, right, .. } => {
            out.push(*left);
            out.push(*right);
        }
        LoweredInstrKind::UnaryOp { operand, .. }
        | LoweredInstrKind::Cast { operand, .. }
        | LoweredInstrKind::CheckRecoverable { operand }
        | LoweredInstrKind::UnwrapRecoverable { operand }
        | LoweredInstrKind::ExtractRecoverableError { operand }
        | LoweredInstrKind::OptionalHasValue { operand }
        | LoweredInstrKind::UnwrapShell { operand }
        | LoweredInstrKind::LengthOf { operand }
        | LoweredInstrKind::TypeNameOf { operand }
        | LoweredInstrKind::SizeOfValue { operand } => out.push(*operand),
        LoweredInstrKind::ConstructRelation { tuples, .. } => {
            for tuple in tuples {
                out.extend_from_slice(tuple);
            }
        }
        LoweredInstrKind::RelationOp { base, values, .. } => {
            out.push(*base);
            out.extend_from_slice(values);
        }
        LoweredInstrKind::Query(q) => {
            if let LoweredQueryRelation::Value(local) = q.relation {
                out.push(local);
            }
            out.extend_from_slice(&q.rel_args);
            out.extend_from_slice(&q.args);
        }
        LoweredInstrKind::ForeignCall(fc) => out.extend_from_slice(&fc.args),
        LoweredInstrKind::ConstraintCall { .. } => {}
    }
}

/// Keeps the text columns of the row at `[rsp]` alive: relations store rows as
/// plain bytes and share them with the rules derived from them.
fn emit_pin_row_text(
    b: &mut FnBuilder,
    col_types: &[fol_logic::ColumnType],
    row_layout: &crate::direct::layout::RowLayout,
) {
    for (col_type, offset) in col_types.iter().zip(&row_layout.offsets) {
        if *col_type == fol_logic::ColumnType::Str {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rsp(*offset as i64, Some(64))),
            );
            b.call_sym("fol_rt_str_pin");
        }
    }
}

fn emit_construct_relation(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    type_id: LoweredTypeId,
    tuples: &[Vec<LoweredLocalId>],
) -> BackendResult<()> {
    let Some(res_id) = instr.result else {
        return Ok(());
    };
    emit_drop_local_slot(ctx, em, res_id)?;
    let res_off = em.local_off(res_id)?;
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let columns = match ctx.workspace.type_table().get(resolved).cloned() {
        Some(LoweredType::Relation { columns }) => columns,
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("ConstructRelation expected Relation type, got {other:?}"),
            ));
        }
    };
    let col_types = ctx.layout.lowered_columns_to_logic(&columns)?;
    let row_layout = column_row_layout(&col_types)?;

    logic::emit_rel_new(ctx, &mut em.b, &col_types, &row_layout);
    em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);

    if !tuples.is_empty() {
        let tmp_bytes = align_up(row_layout.size.max(1), 16);
        em.b.emit_sub_rsp(tmp_bytes);
        for tuple in tuples {
            if row_layout.size > 0 {
                em.b.mov_rr(R10, RSP);
                em.b.emit_zero_bytes(R10, row_layout.size);
            }
            for (col_idx, &val_id) in tuple.iter().enumerate() {
                let _ = emit_load_arg_of_type_addr(ctx, em, val_id, columns[col_idx], R11)?;
                em.b.lea_base(R10, RSP, row_layout.offsets[col_idx] as i64);
                em.b.emit_copy_bytes(R10, R11, row_layout.col_layouts[col_idx].size);
            }
            emit_pin_row_text(&mut em.b, &col_types, &row_layout);
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(res_off, Some(64))),
            );
            em.b.mov_rr(RSI, RSP);
            em.b.call_sym("fol_rt_rel_add");
        }
        em.b.emit_add_rsp(tmp_bytes);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_relation_op(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    base: LoweredLocalId,
    field: Option<&str>,
    op: RelationOp,
    values: &[LoweredLocalId],
    proven_safe: bool,
) -> BackendResult<()> {
    let path: Vec<LoweredPlaceProj> = field
        .into_iter()
        .map(|name| LoweredPlaceProj::Field(name.to_string()))
        .collect();
    let cont_ty = resolve_place_addr(ctx, em, base, &path, FinalDeref::All, proven_safe, RBX)?;
    let resolved = ctx.layout.resolve_type_id(cont_ty)?;
    let columns = match ctx.workspace.type_table().get(resolved).cloned() {
        Some(LoweredType::Relation { columns }) => columns,
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("RelationOp expected Relation type, got {other:?}"),
            ));
        }
    };

    if op == RelationOp::Len {
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_base(RBX, 0, Some(64))),
        );
        em.b.call_sym("fol_rt_rel_len");
        if let Some(res_id) = instr.result {
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        return Ok(());
    }

    let col_types = ctx.layout.lowered_columns_to_logic(&columns)?;
    let row_layout = column_row_layout(&col_types)?;
    let tmp_bytes = align_up(row_layout.size.max(1), 16);
    let stack = tmp_bytes + 16;
    em.b.emit_sub_rsp(stack);
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_base(RBX, 0, Some(64))),
    );
    em.b.store_gpr_to_mem(RSP, tmp_bytes as i64, RAX, 8);
    if row_layout.size > 0 {
        em.b.mov_rr(R10, RSP);
        em.b.emit_zero_bytes(R10, row_layout.size);
    }
    for (col_idx, &val_id) in values.iter().enumerate() {
        let _ = emit_load_arg_of_type_addr(ctx, em, val_id, columns[col_idx], R11)?;
        em.b.lea_base(R10, RSP, row_layout.offsets[col_idx] as i64);
        em.b.emit_copy_bytes(R10, R11, row_layout.col_layouts[col_idx].size);
    }
    if op == RelationOp::Add {
        emit_pin_row_text(&mut em.b, &col_types, &row_layout);
    }
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_rsp(tmp_bytes as i64, Some(64))),
    );
    em.b.mov_rr(RSI, RSP);
    let sym = match op {
        RelationOp::Add => "fol_rt_rel_add",
        RelationOp::Remove => "fol_rt_rel_remove",
        RelationOp::Has => "fol_rt_rel_has",
        RelationOp::Len => unreachable!(),
    };
    em.b.call_sym(sym);
    em.b.emit_add_rsp(stack);
    if let Some(res_id) = instr.result {
        emit_store_local_gpr(em, res_id, RAX)?;
    }
    Ok(())
}

fn emit_query(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    q: &LoweredQuery,
) -> BackendResult<()> {
    let (col_types, drop_rel_after) = match &q.relation {
        LoweredQueryRelation::Value(local) => {
            let cont_ty = emit_load_place_base_addr(ctx, em, *local, RBX)?;
            let resolved = ctx.layout.resolve_type_id(cont_ty)?;
            let columns = match ctx.workspace.type_table().get(resolved).cloned() {
                Some(LoweredType::Relation { columns }) => columns,
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("value query expected Relation type, got {other:?}"),
                    ));
                }
            };
            let col_types = ctx.layout.lowered_columns_to_logic(&columns)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RBX)),
                Operand::Mem(mem_base(RBX, 0, Some(64))),
            );
            (col_types, false)
        }
        LoweredQueryRelation::Rules { package, relation } => {
            let pkg = ctx.workspace.package(package).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("query package '{}' not found", package.display_name),
                )
            })?;
            let logic_tbl = pkg.logic.as_ref().ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "query package '{}' missing logic table",
                        package.display_name
                    ),
                )
            })?;
            let col_types = logic_tbl
                .program
                .program()
                .relation(*relation)
                .column_types();
            let cached = crate::direct::relations::stratum_of(logic_tbl, *relation)
                .is_some_and(|stratum| stratum.cached);
            let rel_sym = logic::logic_relation_symbol(pkg.id.0, *relation);

            if !q.rel_args.is_empty() {
                let arg_spill = align_up((q.rel_args.len() as u64) * 8, 16);
                let out_stack = align_up((q.rel_args.len().saturating_sub(6) as u64) * 8, 16);
                let total = arg_spill + out_stack;
                em.b.emit_sub_rsp(total);
                for (idx, &arg_local) in q.rel_args.iter().enumerate() {
                    let _ = emit_load_place_base_addr(ctx, em, arg_local, R10)?;
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_base(R10, 0, Some(64))),
                    );
                    em.b.store_gpr_to_mem(RSP, (out_stack + (idx as u64) * 8) as i64, RAX, 8);
                }
                for idx in 6..q.rel_args.len() {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp((out_stack + (idx as u64) * 8) as i64, Some(64))),
                    );
                    em.b.store_gpr_to_mem(RSP, ((idx - 6) as i64) * 8, RAX, 8);
                }
                for (idx, &reg) in SYSV_GPR_ARGS
                    .iter()
                    .enumerate()
                    .take(q.rel_args.len().min(6))
                {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(reg)),
                        Operand::Mem(mem_rsp((out_stack + (idx as u64) * 8) as i64, Some(64))),
                    );
                }
                em.b.call_sym(rel_sym);
                em.b.emit_add_rsp(total);
            } else {
                em.b.call_sym(rel_sym);
            }
            em.b.mov_rr(RBX, RAX);
            (col_types, !cached)
        }
    };

    let arity = col_types.len();
    let row_layout = column_row_layout(&col_types)?;
    let free_count = q.free_mask.count_ones() as usize;

    // 0 free columns: membership test returning bool.
    if free_count == 0 {
        let probe_bytes = align_up(row_layout.size.max(1), 16);
        let total = probe_bytes + 16;
        em.b.emit_sub_rsp(total);
        em.b.store_gpr_to_mem(RSP, probe_bytes as i64, RBX, 8);
        if row_layout.size > 0 {
            em.b.mov_rr(R10, RSP);
            em.b.emit_zero_bytes(R10, row_layout.size);
        }
        for (col_idx, &arg_local) in q.args.iter().enumerate() {
            let _ = emit_load_value_addr(ctx, em, arg_local, R11)?;
            em.b.lea_base(R10, RSP, row_layout.offsets[col_idx] as i64);
            em.b.emit_copy_bytes(R10, R11, row_layout.col_layouts[col_idx].size);
        }
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(probe_bytes as i64, Some(64))),
        );
        em.b.mov_rr(RSI, RSP);
        em.b.call_sym("fol_rt_rel_has");
        em.b.store_gpr_to_mem(RSP, (probe_bytes + 8) as i64, RAX, 8);
        if drop_rel_after {
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rsp(probe_bytes as i64, Some(64))),
            );
            em.b.call_sym("fol_rt_rel_drop");
        }
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp((probe_bytes + 8) as i64, Some(64))),
        );
        em.b.emit_add_rsp(total);
        if let Some(res_id) = instr.result {
            emit_store_local_gpr(em, res_id, RAX)?;
        }
        return Ok(());
    }

    let Some(res_id) = instr.result else {
        if drop_rel_after {
            em.b.mov_rr(RDI, RBX);
            em.b.call_sym("fol_rt_rel_drop");
        }
        return Ok(());
    };

    let mut free_cols = Vec::with_capacity(free_count);
    let mut bound_cols = Vec::with_capacity(q.args.len());
    let mut bound_arg_idx = 0usize;
    for col in 0..arity {
        if q.free_mask & (1 << col) != 0 {
            free_cols.push(col);
        } else {
            bound_cols.push((col, q.args[bound_arg_idx]));
            bound_arg_idx += 1;
        }
    }

    // Fast path: all columns free and result is a relation.
    if free_count >= 2 && bound_cols.is_empty() {
        if !drop_rel_after {
            em.b.mov_rr(RDI, RBX);
            em.b.call_sym("fol_rt_rel_clone");
            em.b.mov_rr(RBX, RAX);
        }
        em.b.emit_sub_rsp(16);
        em.b.store_gpr_to_mem(RSP, 0, RBX, 8);
        emit_drop_local_slot(ctx, em, res_id)?;
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        em.b.emit_add_rsp(16);
        let res_off = em.local_off(res_id)?;
        em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
        return Ok(());
    }

    let out_col_types: Vec<fol_logic::ColumnType> =
        free_cols.iter().map(|&c| col_types[c]).collect();
    let out_row_layout = if free_count >= 2 {
        Some(column_row_layout(&out_col_types)?)
    } else {
        None
    };

    // Layout [rsp + ...]: 0=rel_ptr, 8=out_handle, 16=idx, 24=len, row_buf, out_row_buf?, bound_vals...
    let mut cursor = 32u64;
    let row_buf_off = align_up(cursor, row_layout.align.max(1));
    cursor = row_buf_off + row_layout.size.max(1);
    let out_row_buf_off = if let Some(orl) = &out_row_layout {
        let off = align_up(cursor, orl.align.max(1));
        cursor = off + orl.size.max(1);
        off
    } else {
        0
    };
    let mut bound_offs = Vec::with_capacity(bound_cols.len());
    for &(col_idx, _) in &bound_cols {
        let cl = row_layout.col_layouts[col_idx];
        let off = align_up(cursor, cl.align.max(1));
        bound_offs.push(off);
        cursor = off + cl.size.max(1);
    }
    let total_stack = align_up(cursor, 16);

    em.b.emit_sub_rsp(total_stack);
    em.b.store_gpr_to_mem(RSP, 0, RBX, 8);

    for (k, &(col_idx, arg_local)) in bound_cols.iter().enumerate() {
        let _ = emit_load_value_addr(ctx, em, arg_local, R11)?;
        em.b.lea_base(R10, RSP, bound_offs[k] as i64);
        em.b.emit_copy_bytes(R10, R11, row_layout.col_layouts[col_idx].size);
    }

    if free_count == 1 {
        let res_ty = em.local_type(res_id)?;
        let resolved_res = ctx.layout.resolve_type_id(res_ty)?;
        let elem_ty = match ctx.workspace.type_table().get(resolved_res) {
            Some(LoweredType::Set { member_types }) if member_types.len() == 1 => member_types[0],
            other => {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("1-free-col query expected Set result type, got {other:?}"),
                ));
            }
        };
        let elem_layout = ctx.layout.layout_of(elem_ty)?;
        let ord_sym = ctx.queue_ord_type(elem_ty)?;
        em.b.mov_ri(RDI, elem_layout.stride() as i64);
        em.b.mov_ri(RSI, elem_layout.align.max(1) as i64);
        em.b.lea_sym(RDX, ord_sym);
        em.b.call_sym("fol_rt_set_new");
    } else {
        let orl = out_row_layout.as_ref().unwrap();
        logic::emit_rel_new(ctx, &mut em.b, &out_col_types, orl);
    }
    em.b.store_gpr_to_mem(RSP, 8, RAX, 8);

    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_rsp(0, Some(64))),
    );
    em.b.call_sym("fol_rt_rel_len");
    em.b.store_gpr_to_mem(RSP, 24, RAX, 8);
    em.b.mov_ri(RAX, 0);
    em.b.store_gpr_to_mem(RSP, 16, RAX, 8);

    let lp = em.b.fresh_label("qry_lp");
    let cont = em.b.fresh_label("qry_ct");
    let dn = em.b.fresh_label("qry_dn");
    em.b.label(lp.clone());
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(16, Some(64))),
    );
    em.b.emit2(
        "cmp",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(24, Some(64))),
    );
    em.b.jcc_label("jae", dn.clone());

    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_rsp(0, Some(64))),
    );
    em.b.mov_rr(RSI, RAX);
    em.b.lea_base(RDX, RSP, row_buf_off as i64);
    em.b.call_sym("fol_rt_rel_get_at");

    for (k, &(col_idx, _)) in bound_cols.iter().enumerate() {
        logic::emit_logic_col_cmp_jump_if_false(
            ctx,
            &mut em.b,
            col_types[col_idx],
            fol_logic::CmpOp::Eq,
            RSP,
            (row_buf_off + row_layout.offsets[col_idx]) as i64,
            RSP,
            bound_offs[k] as i64,
            &cont,
        );
    }

    if free_count == 1 {
        let free_col = free_cols[0];
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(8, Some(64))),
        );
        em.b.lea_base(
            RSI,
            RSP,
            (row_buf_off + row_layout.offsets[free_col]) as i64,
        );
        em.b.call_sym("fol_rt_set_insert");
    } else {
        let orl = out_row_layout.as_ref().unwrap();
        if orl.size > 0 {
            em.b.lea_base(R10, RSP, out_row_buf_off as i64);
            em.b.emit_zero_bytes(R10, orl.size);
        }
        for (out_c, &src_c) in free_cols.iter().enumerate() {
            em.b.lea_base(R10, RSP, (out_row_buf_off + orl.offsets[out_c]) as i64);
            em.b.lea_base(R11, RSP, (row_buf_off + row_layout.offsets[src_c]) as i64);
            em.b.emit_copy_bytes(R10, R11, orl.col_layouts[out_c].size);
        }
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(8, Some(64))),
        );
        em.b.lea_base(RSI, RSP, out_row_buf_off as i64);
        em.b.call_sym("fol_rt_rel_add");
    }

    em.b.label(cont);
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(16, Some(64))),
    );
    em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
    em.b.store_gpr_to_mem(RSP, 16, RAX, 8);
    em.b.jmp_label(lp);
    em.b.label(dn);

    if drop_rel_after {
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        em.b.call_sym("fol_rt_rel_drop");
    }
    emit_drop_local_slot(ctx, em, res_id)?;
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(8, Some(64))),
    );
    em.b.emit_add_rsp(total_stack);
    let res_off = em.local_off(res_id)?;
    em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
    Ok(())
}

fn collect_terminator_reads(term: &LoweredTerminator, out: &mut Vec<LoweredLocalId>) {
    match term {
        LoweredTerminator::Return { value }
        | LoweredTerminator::Report { value }
        | LoweredTerminator::Panic { value, .. } => {
            if let Some(v) = value {
                out.push(*v);
            }
        }
        LoweredTerminator::Branch { condition, .. } => out.push(*condition),
        LoweredTerminator::Switch { scrutinee, .. } => out.push(*scrutinee),
        LoweredTerminator::Jump { .. } | LoweredTerminator::Unreachable => {}
    }
}
