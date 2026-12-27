//! MIR instruction, terminator, intrinsic, and pure-hook codegen for the direct RISC-V 64 backend.

use super::emit::{
    rfpr, rgpr, FloatCmpOp, FnBuilder, A0, A1, A2, A3, A4, A5, FA0, FT0, FT1, LP64D_FPR_ARGS,
    LP64D_GPR_ARGS, RV64_CALLEE_SAVED_BYTES, S0, S1, S2, T0, T1, T2, T3, T4, T5, T6, ZERO,
};
use super::{make_asma_function, ModuleContext};
use crate::direct::layout::{
    align_up, FrameLayout, ParamLoc, RecoverLayout, ReturnLoc, TypeLayout, ValueClass,
};
use crate::direct::wide;
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::{Function, Operand};
use fol_intrinsics::intrinsic_by_id;
use fol_lower::{
    LoweredBinaryOp, LoweredBlockId, LoweredInstr, LoweredInstrKind, LoweredLinearKind,
    LoweredLocalId, LoweredOperand, LoweredPlaceProj, LoweredRoutine, LoweredRoutineId,
    LoweredSwitchCase, LoweredTerminator, LoweredType, LoweredTypeId, LoweredUnaryOp,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpKind {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

pub struct RoutineEmitter<'a> {
    pub routine: &'a LoweredRoutine,
    pub frame: FrameLayout,
    pub b: FnBuilder,
}

impl<'a> RoutineEmitter<'a> {
    pub fn local_off(&self, id: LoweredLocalId) -> BackendResult<i64> {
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

    pub fn block_label(&self, block_id: LoweredBlockId) -> String {
        format!(".L{}_bb_{}", self.b.fn_name, block_id.0)
    }
}

pub fn emit_routine(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
) -> BackendResult<Function> {
    let fn_name = ctx.routine_symbol(routine_id)?;
    let routine = ctx.routine(routine_id)?;
    let frame = ctx.layout.frame_layout(routine)?;
    let mut em = RoutineEmitter {
        routine,
        frame,
        b: FnBuilder::new(fn_name.clone()),
    };

    em.b.emit_prologue(em.frame.frame_size);
    if em.frame.abi.has_sret {
        em.b.mov_rr(S1, A0);
    }
    if em.frame.frame_size > 0 {
        em.b.emit_frame_addr(
            T1,
            -((RV64_CALLEE_SAVED_BYTES + em.frame.frame_size) as i64),
        );
        em.b.emit_zero_bytes(T1, em.frame.frame_size);
    }

    // Store incoming parameters into their frame slots.
    let param_pairs: Vec<(LoweredLocalId, _)> = routine
        .params
        .iter()
        .copied()
        .zip(em.frame.abi.params.clone())
        .collect();
    for (local_id, param) in param_pairs {
        let local_off = em.local_off(local_id)?;
        match param.loc {
            ParamLoc::None => {}
            ParamLoc::RegGpr(gpr_idx) => {
                let reg = LP64D_GPR_ARGS[gpr_idx as usize];
                if param.by_ptr {
                    em.b.emit_frame_addr(T1, local_off);
                    em.b.emit_copy_bytes(T1, reg, param.layout.size);
                } else {
                    em.b.store_gpr_to_mem(S0, local_off, reg, param.layout.size);
                }
            }
            ParamLoc::RegXmm(fp_idx) => {
                let bits = match param.layout.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                em.b.store_fp_to_mem(S0, local_off, LP64D_FPR_ARGS[fp_idx as usize], bits);
            }
            ParamLoc::StackArg(in_fp_off) => {
                if param.by_ptr {
                    em.b.load_u64_from_mem(T2, S0, in_fp_off);
                    em.b.emit_frame_addr(T1, local_off);
                    em.b.emit_copy_bytes(T1, T2, param.layout.size);
                } else if let ValueClass::Float { bits } = param.layout.class {
                    em.b.load_fp_from_mem(FT0, S0, in_fp_off, bits);
                    em.b.store_fp_to_mem(S0, local_off, FT0, bits);
                } else {
                    em.b.load_u64_from_mem(T0, S0, in_fp_off);
                    em.b.store_gpr_to_mem(S0, local_off, T0, param.layout.size);
                }
            }
        }
    }

    if let Some(first_blk) = routine.blocks.iter().next() {
        if first_blk.id != routine.entry_block {
            let entry_lbl = em.block_label(routine.entry_block);
            em.b.j_label(entry_lbl);
        }
    }

    for block in routine.blocks.iter() {
        let lbl = em.block_label(block.id);
        em.b.label(lbl);
        for &instr_id in &block.instructions {
            let instr = routine.instructions.get(instr_id).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("missing instruction {:?} in '{}'", instr_id, routine.name),
                )
            })?;
            emit_instruction(ctx, &mut em, instr)?;
        }
        if let Some(term) = &block.terminator {
            emit_terminator(ctx, &mut em, term)?;
        } else {
            let epilogue = em.b.epilogue_label.clone();
            em.b.j_label(epilogue);
        }
    }

    em.b.emit_epilogue(em.frame.frame_size);
    Ok(make_asma_function(fn_name, false, em.b.items))
}

fn peeled_local_info(
    ctx: &mut ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    local_id: LoweredLocalId,
) -> BackendResult<(LoweredTypeId, TypeLayout)> {
    let ty = em.local_type(local_id)?;
    let peeled = ctx.peel_borrowed(ty)?;
    let layout = ctx.layout.layout_of(peeled)?;
    Ok((peeled, layout))
}

/// Loads the address of `local_id`'s underlying value into `dst_reg`, dereferencing borrows.
fn emit_load_value_addr(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    dst_reg: u8,
) -> BackendResult<LoweredTypeId> {
    let off = em.local_off(local_id)?;
    let mut ty = em.local_type(local_id)?;
    if ctx.is_borrowed_type(ty)? {
        em.b.load_u64_from_mem(dst_reg, S0, off);
        loop {
            let resolved = ctx.layout.resolve_type_id(ty)?;
            match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Borrowed { inner, .. }) => {
                    ty = *inner;
                    if ctx.is_borrowed_type(ty)? {
                        em.b.load_u64_from_mem(dst_reg, dst_reg, 0);
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        Ok(ty)
    } else {
        em.b.emit_frame_addr(dst_reg, off);
        Ok(ty)
    }
}

/// Loads a scalar local's canonical 64-bit value into `dst_reg`. Clobbers `T2`.
fn emit_load_scalar_peeled(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    dst_reg: u8,
) -> BackendResult<TypeLayout> {
    let (_, layout) = peeled_local_info(ctx, em, local_id)?;
    if layout.is_zero_sized() {
        em.b.emit_mov_u64(dst_reg, 0);
        return Ok(layout);
    }
    let _ = emit_load_value_addr(ctx, em, local_id, T2)?;
    em.b.load_from_mem(dst_reg, T2, 0, layout);
    Ok(layout)
}

/// Loads the halves of a 128-bit integer. Clobbers `T2`.
fn emit_load_wide(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local: LoweredLocalId,
    low: u8,
    high: u8,
) -> BackendResult<()> {
    let _ = emit_load_value_addr(ctx, em, local, T2)?;
    em.b.load_u64_from_mem(low, T2, 0);
    em.b.load_u64_from_mem(high, T2, 8);
    Ok(())
}

/// Loads a float local into `dst_fp`, returning its bit width (32 or 64). Clobbers `T2`.
fn emit_load_fp_peeled(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    dst_fp: u8,
) -> BackendResult<u16> {
    let (_, layout) = peeled_local_info(ctx, em, local_id)?;
    let bits = match layout.class {
        ValueClass::Float { bits } => bits,
        _ => 64,
    };
    let _ = emit_load_value_addr(ctx, em, local_id, T2)?;
    em.b.load_fp_from_mem(dst_fp, T2, 0, bits);
    Ok(bits)
}

/// Copies `src_local` into `[dst_addr_reg]`, respecting borrow vs value target types.
fn emit_copy_local_to_addr(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    src_local: LoweredLocalId,
    dst_addr_reg: u8,
    dst_is_borrow: bool,
    dst_size: u64,
) -> BackendResult<()> {
    if dst_size == 0 {
        return Ok(());
    }
    if dst_is_borrow {
        let src_off = em.local_off(src_local)?;
        em.b.load_u64_from_mem(T0, S0, src_off);
        em.b.store_gpr_to_mem(dst_addr_reg, 0, T0, 8);
    } else {
        let _ = emit_load_value_addr(ctx, em, src_local, T2)?;
        em.b.emit_copy_bytes(dst_addr_reg, T2, dst_size);
    }
    Ok(())
}

/// Whether `ty` is a loan of something that is itself a loan.
fn lends_a_borrow(ctx: &ModuleContext<'_>, ty: LoweredTypeId) -> BackendResult<bool> {
    match ctx
        .workspace
        .type_table()
        .get(ctx.layout.resolve_type_id(ty)?)
    {
        Some(LoweredType::Borrowed { inner, .. }) => ctx.is_borrowed_type(*inner),
        _ => Ok(false),
    }
}

/// Turns the address of a loan into the address of what is lent, and returns
/// the type of that.
fn emit_follow_borrows(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    mut ty: LoweredTypeId,
    addr_reg: u8,
) -> BackendResult<LoweredTypeId> {
    while let Some(LoweredType::Borrowed { inner, .. }) = ctx
        .workspace
        .type_table()
        .get(ctx.layout.resolve_type_id(ty)?)
    {
        em.b.load_u64_from_mem(addr_reg, addr_reg, 0);
        ty = *inner;
    }
    Ok(ty)
}

/// Resolves `base + path` into `dst_reg` (must not be `T0` or `T2`), returning the leaf type.
fn emit_resolve_place_addr(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    base: LoweredLocalId,
    path: &[LoweredPlaceProj],
    dst_reg: u8,
    proven_safe: bool,
) -> BackendResult<LoweredTypeId> {
    debug_assert_ne!(dst_reg, T0);
    debug_assert_ne!(dst_reg, T2);
    let mut cur_ty = emit_load_value_addr(ctx, em, base, dst_reg)?;
    for step in path {
        let cur_peeled = emit_follow_borrows(ctx, em, cur_ty, dst_reg)?;
        match step {
            LoweredPlaceProj::Field(field_name) => {
                let rec = ctx.layout.record_layout(cur_peeled)?;
                let field = rec.field(field_name).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("field '{field_name}' missing on record {:?}", cur_peeled),
                    )
                })?;
                em.b.emit_base_addr(dst_reg, dst_reg, field.offset as i64);
                cur_ty = field.type_id;
            }
            LoweredPlaceProj::Index(idx_local) => {
                let resolved = ctx.layout.resolve_type_id(cur_peeled)?;
                let (elem_ty, arr_len) = match ctx.workspace.type_table().get(resolved) {
                    Some(LoweredType::Array {
                        element_type,
                        size: Some(len),
                    }) => (*element_type, *len as u64),
                    other => {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            format!("unsupported indexed place type {other:?} on riscv64"),
                        ));
                    }
                };
                emit_load_scalar_peeled(ctx, em, *idx_local, T0)?;
                if !proven_safe {
                    emit_bounds_check(&mut em.b, T0, arr_len);
                }
                let elem_stride = ctx.layout.layout_of(elem_ty)?.stride();
                em.b.emit_mov_u64(T2, elem_stride);
                em.b.emit3(
                    "mul",
                    Operand::Reg(rgpr(T2)),
                    Operand::Reg(rgpr(T0)),
                    Operand::Reg(rgpr(T2)),
                );
                em.b.emit3(
                    "add",
                    Operand::Reg(rgpr(dst_reg)),
                    Operand::Reg(rgpr(dst_reg)),
                    Operand::Reg(rgpr(T2)),
                );
                cur_ty = elem_ty;
            }
            LoweredPlaceProj::Payload => {
                let resolved = ctx.layout.resolve_type_id(cur_peeled)?;
                match ctx.workspace.type_table().get(resolved) {
                    Some(LoweredType::Pointer { target, .. }) => {
                        cur_ty = *target;
                        em.b.load_u64_from_mem(dst_reg, dst_reg, 0);
                    }
                    Some(
                        LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) },
                    ) => {
                        cur_ty = *inner;
                        let shell = ctx.layout.shell_layout(resolved)?;
                        let held = em.b.fresh_label("held_ok");
                        em.b.load_u8_from_mem(T0, dst_reg, 0);
                        em.b.b_short("bne", T0, ZERO, held.clone());
                        em.b.emit_trap();
                        em.b.label(held);
                        em.b.emit_base_addr(dst_reg, dst_reg, shell.payload_offset as i64);
                    }
                    other => {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            format!("unsupported loan out of {other:?} on riscv64"),
                        ));
                    }
                }
            }
            LoweredPlaceProj::Key(_) => {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "a loan of a map value is unsupported on riscv64",
                ));
            }
        }
    }
    Ok(cur_ty)
}

fn emit_bounds_check(b: &mut FnBuilder, idx_reg: u8, len: u64) {
    let ok_lbl = b.fresh_label("bnd_ok");
    b.emit_mov_u64(T2, len);
    b.b_short("bltu", idx_reg, T2, ok_lbl.clone());
    b.emit_trap();
    b.label(ok_lbl);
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
            let res_off = em.local_off(res_id)?;
            let layout = em.local_layout(res_id)?;
            if layout.is_zero_sized() {
                return Ok(());
            }
            match op {
                LoweredOperand::Int(_) | LoweredOperand::UInt(_) if layout.size == 16 => {
                    let (low, high) = wide::halves(op).unwrap_or_default();
                    for (offset, half) in [(res_off, low), (res_off + 8, high)] {
                        em.b.emit_mov_i64(T0, half);
                        em.b.store_gpr_to_mem(S0, offset, T0, 8);
                    }
                }
                LoweredOperand::Int(v) => {
                    em.b.emit_mov_i64(T0, *v as i64);
                    em.b.store_gpr_to_mem(S0, res_off, T0, layout.size);
                }
                LoweredOperand::UInt(v) => {
                    em.b.emit_mov_u64(T0, *v as u64);
                    em.b.store_gpr_to_mem(S0, res_off, T0, layout.size);
                }
                LoweredOperand::Bool(v) => {
                    em.b.emit_mov_u64(T0, u64::from(*v));
                    em.b.store_gpr_to_mem(S0, res_off, T0, 1);
                }
                LoweredOperand::Char(c) => {
                    em.b.emit_mov_u64(T0, *c as u64);
                    em.b.store_gpr_to_mem(S0, res_off, T0, 4);
                }
                LoweredOperand::Float(bits) => match layout.class {
                    ValueClass::Float { bits: 32 } => {
                        let f32_bits = (f64::from_bits(*bits) as f32).to_bits();
                        let sym = ctx.intern_u32(f32_bits);
                        em.b.emit_sym_addr(T0, sym);
                        em.b.load_fp_from_mem(FT0, T0, 0, 32);
                        em.b.store_fp_to_mem(S0, res_off, FT0, 32);
                    }
                    _ => {
                        let sym = ctx.intern_u64(*bits);
                        em.b.emit_sym_addr(T0, sym);
                        em.b.load_fp_from_mem(FT0, T0, 0, 64);
                        em.b.store_fp_to_mem(S0, res_off, FT0, 64);
                    }
                },
                LoweredOperand::Nil => {
                    em.b.emit_frame_addr(T1, res_off);
                    em.b.emit_zero_bytes(T1, layout.size);
                }
                LoweredOperand::Local(src) => {
                    if em.routine.recoverable_error_type(*src).is_some()
                        || em.routine.recoverable_error_type(res_id).is_some()
                    {
                        let src_off = em.local_off(*src)?;
                        em.b.emit_frame_addr(T1, res_off);
                        em.b.emit_frame_addr(T2, src_off);
                        em.b.emit_copy_bytes(T1, T2, layout.size);
                    } else {
                        let res_is_bor = ctx.is_borrowed_type(em.local_type(res_id)?)?;
                        em.b.emit_frame_addr(T1, res_off);
                        emit_copy_local_to_addr(ctx, em, *src, T1, res_is_bor, layout.size)?;
                    }
                }
                LoweredOperand::Global(gid) => {
                    em.b.emit_frame_addr(T1, res_off);
                    em.b.emit_sym_addr(T2, ModuleContext::global_symbol(*gid));
                    em.b.emit_copy_bytes(T1, T2, layout.size);
                }
                LoweredOperand::Str(_) => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        "string constants are unsupported on riscv64",
                    ));
                }
            }
            Ok(())
        }
        LoweredInstrKind::LoadGlobal { global } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let layout = em.local_layout(res_id)?;
            em.b.emit_frame_addr(T1, res_off);
            em.b.emit_sym_addr(T2, ModuleContext::global_symbol(*global));
            em.b.emit_copy_bytes(T1, T2, layout.size);
            Ok(())
        }
        LoweredInstrKind::StoreGlobal { global, value } => {
            let g_ty = ctx.global(*global)?.type_id;
            let layout = ctx.layout.layout_of(g_ty)?;
            em.b.emit_sym_addr(T1, ModuleContext::global_symbol(*global));
            emit_copy_local_to_addr(ctx, em, *value, T1, false, layout.size)?;
            Ok(())
        }
        LoweredInstrKind::LoadLocal { local } | LoweredInstrKind::CloneLocal { local } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let layout = em.local_layout(res_id)?;
            if layout.is_zero_sized() {
                return Ok(());
            }
            let res_off = em.local_off(res_id)?;
            if em.routine.recoverable_error_type(*local).is_some()
                || em.routine.recoverable_error_type(res_id).is_some()
            {
                let src_off = em.local_off(*local)?;
                em.b.emit_frame_addr(T1, res_off);
                em.b.emit_frame_addr(T2, src_off);
                em.b.emit_copy_bytes(T1, T2, layout.size);
                return Ok(());
            }
            let res_is_bor = ctx.is_borrowed_type(em.local_type(res_id)?)?;
            em.b.emit_frame_addr(T1, res_off);
            emit_copy_local_to_addr(ctx, em, *local, T1, res_is_bor, layout.size)
        }
        LoweredInstrKind::StoreLocal { local, value } => {
            if local == value {
                return Ok(());
            }
            let layout = em.local_layout(*local)?;
            if layout.is_zero_sized() {
                return Ok(());
            }
            let dst_off = em.local_off(*local)?;
            if em.routine.recoverable_error_type(*local).is_some()
                || em.routine.recoverable_error_type(*value).is_some()
            {
                let src_off = em.local_off(*value)?;
                em.b.emit_frame_addr(T1, dst_off);
                em.b.emit_frame_addr(T2, src_off);
                em.b.emit_copy_bytes(T1, T2, layout.size);
                return Ok(());
            }
            let dst_ty = em.local_type(*local)?;
            let src_ty = em.local_type(*value)?;
            let dst_is_mut_bor = ctx.is_mut_borrowed_type(dst_ty)?;
            let src_is_bor = ctx.is_borrowed_type(src_ty)?;
            if dst_is_mut_bor && !src_is_bor {
                let inner_ty = ctx.peel_borrowed(dst_ty)?;
                let inner_layout = ctx.layout.layout_of(inner_ty)?;
                em.b.load_u64_from_mem(T1, S0, dst_off);
                return emit_copy_local_to_addr(ctx, em, *value, T1, false, inner_layout.size);
            }
            let dst_is_bor = ctx.is_borrowed_type(dst_ty)?;
            em.b.emit_frame_addr(T1, dst_off);
            emit_copy_local_to_addr(ctx, em, *value, T1, dst_is_bor, layout.size)
        }
        LoweredInstrKind::DropLocal { .. } | LoweredInstrKind::GiveBackBorrow { .. } => Ok(()),
        LoweredInstrKind::CheckRecoverable { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let op_off = em.local_off(*operand)?;
            let res_off = em.local_off(res_id)?;
            em.b.load_u8_from_mem(T0, S0, op_off);
            em.b.emit2("snez", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T0)));
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        LoweredInstrKind::UnwrapRecoverable { operand } => {
            let op_off = em.local_off(*operand)?;
            let ok_ty = em.routine.locals.get(*operand).and_then(|l| l.type_id);
            let err_ty = em.routine.recoverable_error_type(*operand).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "UnwrapRecoverable operand is not recoverable",
                )
            })?;
            let rec = ctx.layout.recover_layout(ok_ty, err_ty)?;
            let ok_lbl = em.b.fresh_label("unw_rec_ok");
            em.b.load_u8_from_mem(T0, S0, op_off);
            em.b.b_short("beq", T0, ZERO, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                if rec.ok_layout.size > 0 {
                    em.b.emit_frame_addr(T1, res_off);
                    em.b.emit_frame_addr(T2, op_off + rec.payload_offset as i64);
                    em.b.emit_copy_bytes(T1, T2, rec.ok_layout.size);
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
                    "ExtractRecoverableError operand is not recoverable",
                )
            })?;
            let rec = ctx.layout.recover_layout(ok_ty, err_ty)?;
            let ok_lbl = em.b.fresh_label("ext_err_ok");
            em.b.load_u8_from_mem(T0, S0, op_off);
            em.b.b_short("bne", T0, ZERO, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                if rec.err_layout.size > 0 {
                    em.b.emit_frame_addr(T1, res_off);
                    em.b.emit_frame_addr(T2, op_off + rec.payload_offset as i64);
                    em.b.emit_copy_bytes(T1, T2, rec.err_layout.size);
                }
            }
            Ok(())
        }
        LoweredInstrKind::OptionalHasValue { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let _ = emit_load_value_addr(ctx, em, *operand, T1)?;
            em.b.load_u8_from_mem(T0, T1, 0);
            em.b.emit2("snez", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T0)));
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        LoweredInstrKind::UnwrapShell { operand } => {
            let op_ty = em.local_type(*operand)?;
            let peeled_ty = emit_load_value_addr(ctx, em, *operand, T1)?;
            let resolved_shell = ctx.layout.resolve_type_id(peeled_ty)?;
            let shell = ctx.layout.shell_layout(resolved_shell)?;
            let ok_lbl = em.b.fresh_label("unw_sh_ok");
            em.b.load_u8_from_mem(T0, T1, 0);
            em.b.b_short("bne", T0, ZERO, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                if ctx.is_borrowed_type(op_ty)? && ctx.is_borrowed_type(res_ty)? {
                    em.b.emit_base_addr(T0, T1, shell.payload_offset as i64);
                    em.b.store_gpr_to_mem(S0, res_off, T0, 8);
                } else if res_layout.size > 0 {
                    em.b.emit_base_addr(T2, T1, shell.payload_offset as i64);
                    em.b.emit_frame_addr(T1, res_off);
                    em.b.emit_copy_bytes(T1, T2, res_layout.size);
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructOptional { type_id, value }
        | LoweredInstrKind::ConstructError { type_id, value } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let shell = ctx.layout.shell_layout(*type_id)?;
            em.b.emit_frame_addr(T1, res_off);
            em.b.emit_zero_bytes(T1, shell.size);
            if let Some(val_id) = value {
                em.b.emit_mov_u64(T0, 1);
                em.b.store_gpr_to_mem(S0, res_off, T0, 1);
                if let Some(pl) = shell.payload_layout {
                    if pl.size > 0 {
                        em.b.emit_frame_addr(T1, res_off + shell.payload_offset as i64);
                        emit_copy_local_to_addr(ctx, em, *val_id, T1, false, pl.size)?;
                    }
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructRecord { type_id, fields } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let rec = ctx.layout.record_layout(*type_id)?;
            em.b.emit_frame_addr(T1, res_off);
            em.b.emit_zero_bytes(T1, rec.size);
            for (fname, val_id) in fields {
                let field = rec.field(fname).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("record missing field '{fname}'"),
                    )
                })?;
                if field.layout.size > 0 {
                    let is_bor = ctx.is_borrowed_type(field.type_id)?;
                    em.b.emit_frame_addr(T1, res_off + field.offset as i64);
                    emit_copy_local_to_addr(ctx, em, *val_id, T1, is_bor, field.layout.size)?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructEntry {
            type_id,
            variant,
            payload,
        } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let ent = ctx.layout.entry_layout(*type_id)?;
            let v = ent.variant(variant).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("entry missing variant '{variant}'"),
                )
            })?;
            em.b.emit_frame_addr(T1, res_off);
            em.b.emit_zero_bytes(T1, ent.size);
            em.b.emit_mov_i64(T0, v.tag);
            em.b.store_gpr_to_mem(S0, res_off + ent.tag_offset as i64, T0, 8);
            if let (Some(val_id), Some(pl)) = (payload, v.payload_layout) {
                if pl.size > 0 {
                    em.b.emit_frame_addr(T1, res_off + v.payload_offset as i64);
                    emit_copy_local_to_addr(ctx, em, *val_id, T1, false, pl.size)?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructLinear {
            kind: LoweredLinearKind::Array,
            type_id,
            elements,
        } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let resolved = ctx.layout.resolve_type_id(*type_id)?;
            let (elem_ty, arr_layout) = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    element_type,
                    size: Some(_),
                }) => (*element_type, ctx.layout.layout_of(resolved)?),
                _ => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        "ConstructLinear requires sized array on riscv64",
                    ));
                }
            };
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            let stride = elem_layout.stride();
            em.b.emit_frame_addr(T1, res_off);
            em.b.emit_zero_bytes(T1, arr_layout.size);
            for (idx, elem_id) in elements.iter().enumerate() {
                if elem_layout.size > 0 {
                    em.b.emit_frame_addr(T1, res_off + (idx as u64 * stride) as i64);
                    emit_copy_local_to_addr(ctx, em, *elem_id, T1, false, elem_layout.size)?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::FieldAccess { base, field } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let val_ty = emit_load_value_addr(ctx, em, *base, T1)?;
            let rec = ctx.layout.record_layout(val_ty)?;
            let f = rec.field(field).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("FieldAccess missing field '{field}'"),
                )
            })?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            if ctx.is_borrowed_type(res_ty)? && !ctx.is_borrowed_type(f.type_id)? {
                em.b.emit_base_addr(T0, T1, f.offset as i64);
                em.b.store_gpr_to_mem(S0, res_off, T0, 8);
            } else if f.layout.size > 0 {
                em.b.emit_base_addr(T2, T1, f.offset as i64);
                em.b.emit_frame_addr(T1, res_off);
                em.b.emit_copy_bytes(T1, T2, f.layout.size);
            }
            Ok(())
        }
        LoweredInstrKind::StoreField {
            base,
            path,
            field,
            value,
        } => {
            let cur_ty = emit_resolve_place_addr(ctx, em, *base, path, T1, proven_safe)?;
            let cur_ty = emit_follow_borrows(ctx, em, cur_ty, T1)?;
            let rec = ctx.layout.record_layout(cur_ty)?;
            let f = rec.field(field).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("StoreField missing field '{field}'"),
                )
            })?;
            em.b.emit_base_addr(T1, T1, f.offset as i64);
            let is_bor = ctx.is_borrowed_type(f.type_id)?;
            emit_copy_local_to_addr(ctx, em, *value, T1, is_bor, f.layout.size)
        }
        LoweredInstrKind::IndexAccess { container, index } => {
            let val_ty = emit_load_value_addr(ctx, em, *container, T1)?;
            let resolved = ctx.layout.resolve_type_id(val_ty)?;
            let (elem_ty, arr_len) = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    element_type,
                    size: Some(len),
                }) => (*element_type, *len as u64),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("IndexAccess unsupported container {other:?} on riscv64"),
                    ));
                }
            };
            emit_load_scalar_peeled(ctx, em, *index, T0)?;
            if !proven_safe {
                emit_bounds_check(&mut em.b, T0, arr_len);
            }
            if let Some(res_id) = instr.result {
                let elem_layout = ctx.layout.layout_of(elem_ty)?;
                let stride = elem_layout.stride();
                em.b.emit_mov_u64(T2, stride);
                em.b.emit3(
                    "mul",
                    Operand::Reg(rgpr(T2)),
                    Operand::Reg(rgpr(T0)),
                    Operand::Reg(rgpr(T2)),
                );
                em.b.emit3(
                    "add",
                    Operand::Reg(rgpr(T2)),
                    Operand::Reg(rgpr(T1)),
                    Operand::Reg(rgpr(T2)),
                );
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                if ctx.is_borrowed_type(res_ty)? {
                    em.b.store_gpr_to_mem(S0, res_off, T2, 8);
                } else if elem_layout.size > 0 {
                    em.b.emit_frame_addr(T1, res_off);
                    em.b.emit_copy_bytes(T1, T2, elem_layout.size);
                }
            }
            Ok(())
        }
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            let cur_ty = emit_resolve_place_addr(ctx, em, *base, path, T1, proven_safe)?;
            let cur_ty = emit_follow_borrows(ctx, em, cur_ty, T1)?;
            let resolved = ctx.layout.resolve_type_id(cur_ty)?;
            let (elem_ty, arr_len) = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    element_type,
                    size: Some(len),
                }) => (*element_type, *len as u64),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("StoreIndex unsupported container {other:?} on riscv64"),
                    ));
                }
            };
            emit_load_scalar_peeled(ctx, em, *index, T0)?;
            if !proven_safe {
                emit_bounds_check(&mut em.b, T0, arr_len);
            }
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            em.b.emit_mov_u64(T2, elem_layout.stride());
            em.b.emit3(
                "mul",
                Operand::Reg(rgpr(T2)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T2)),
            );
            em.b.emit3(
                "add",
                Operand::Reg(rgpr(T1)),
                Operand::Reg(rgpr(T1)),
                Operand::Reg(rgpr(T2)),
            );
            emit_copy_local_to_addr(ctx, em, *value, T1, false, elem_layout.size)
        }
        LoweredInstrKind::ReadPlace { base, path } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let leaf_ty = emit_resolve_place_addr(ctx, em, *base, path, T1, proven_safe)?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            if ctx.is_borrowed_type(res_ty)? && !ctx.is_borrowed_type(leaf_ty)? {
                em.b.store_gpr_to_mem(S0, res_off, T1, 8);
            } else {
                if !ctx.is_borrowed_type(res_ty)? {
                    emit_follow_borrows(ctx, em, leaf_ty, T1)?;
                }
                let layout = em.local_layout(res_id)?;
                if layout.size > 0 {
                    em.b.mov_rr(T2, T1);
                    em.b.emit_frame_addr(T1, res_off);
                    em.b.emit_copy_bytes(T1, T2, layout.size);
                }
            }
            Ok(())
        }
        LoweredInstrKind::LengthOf { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let (peeled, _) = peeled_local_info(ctx, em, *operand)?;
            let len = match ctx.workspace.type_table().get(peeled) {
                Some(LoweredType::Array {
                    size: Some(len), ..
                }) => *len as u64,
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("LengthOf unsupported type {other:?} on riscv64"),
                    ));
                }
            };
            let res_off = em.local_off(res_id)?;
            em.b.emit_mov_u64(T0, len);
            em.b.store_gpr_to_mem(S0, res_off, T0, 8);
            Ok(())
        }
        LoweredInstrKind::LengthOfPlace { base, path } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let leaf_ty = emit_resolve_place_addr(ctx, em, *base, path, T1, proven_safe)?;
            let resolved = ctx.layout.resolve_type_id(ctx.peel_borrowed(leaf_ty)?)?;
            let len = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    size: Some(len), ..
                }) => *len as u64,
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("LengthOfPlace unsupported type {other:?} on riscv64"),
                    ));
                }
            };
            let res_off = em.local_off(res_id)?;
            em.b.emit_mov_u64(T0, len);
            em.b.store_gpr_to_mem(S0, res_off, T0, 8);
            Ok(())
        }
        LoweredInstrKind::SizeOfValue { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let (_, layout) = peeled_local_info(ctx, em, *operand)?;
            let res_off = em.local_off(res_id)?;
            em.b.emit_mov_u64(T0, layout.size);
            em.b.store_gpr_to_mem(S0, res_off, T0, 8);
            Ok(())
        }
        LoweredInstrKind::ConstructBorrow { owner, path, .. } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let lent_ty = emit_resolve_place_addr(ctx, em, *owner, path, T1, proven_safe)?;
            if !lends_a_borrow(ctx, em.local_type(res_id)?)? {
                emit_follow_borrows(ctx, em, lent_ty, T1)?;
            }
            let res_off = em.local_off(res_id)?;
            em.b.store_gpr_to_mem(S0, res_off, T1, 8);
            Ok(())
        }
        LoweredInstrKind::ReadBorrow { borrow } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let bor_off = em.local_off(*borrow)?;
            let res_off = em.local_off(res_id)?;
            let layout = em.local_layout(res_id)?;
            if layout.size > 0 {
                em.b.load_u64_from_mem(T2, S0, bor_off);
                em.b.emit_frame_addr(T1, res_off);
                em.b.emit_copy_bytes(T1, T2, layout.size);
            }
            Ok(())
        }
        LoweredInstrKind::DerefPointer { pointer, .. } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let layout = em.local_layout(res_id)?;
            if layout.size > 0 {
                emit_load_scalar_peeled(ctx, em, *pointer, T2)?;
                em.b.emit_frame_addr(T1, res_off);
                em.b.emit_copy_bytes(T1, T2, layout.size);
            }
            Ok(())
        }
        LoweredInstrKind::StoreDeref { pointer, value } => {
            let ptr_ty = ctx.peel_borrowed(em.local_type(*pointer)?)?;
            let target_ty = match ctx.workspace.type_table().get(ptr_ty) {
                Some(LoweredType::Pointer { target, .. }) => *target,
                _ => em.local_type(*value)?,
            };
            let layout = ctx.layout.layout_of(target_ty)?;
            emit_load_scalar_peeled(ctx, em, *pointer, T1)?;
            emit_copy_local_to_addr(ctx, em, *value, T1, false, layout.size)
        }
        LoweredInstrKind::RoutineRef { routine: target } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            ctx.routine_thunks.insert(*target);
            let res_off = em.local_off(res_id)?;
            em.b.emit_sym_addr(T0, ModuleContext::routine_thunk_symbol(*target));
            em.b.store_gpr_to_mem(S0, res_off, T0, 8);
            em.b.emit_mov_u64(T0, 0);
            em.b.store_gpr_to_mem(S0, res_off + 8, T0, 8);
            Ok(())
        }
        LoweredInstrKind::ClosureRef {
            routine: target,
            env,
        } => {
            if !env.is_empty() {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "capturing closures are unsupported on riscv64",
                ));
            }
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            ctx.routine_thunks.insert(*target);
            let res_off = em.local_off(res_id)?;
            em.b.emit_sym_addr(T0, ModuleContext::routine_thunk_symbol(*target));
            em.b.store_gpr_to_mem(S0, res_off, T0, 8);
            em.b.emit_mov_u64(T0, 0);
            em.b.store_gpr_to_mem(S0, res_off + 8, T0, 8);
            Ok(())
        }
        LoweredInstrKind::Call { callee, args, .. } => {
            emit_direct_call(ctx, em, *callee, args, instr.result)
        }
        LoweredInstrKind::CallIndirect { callee, args, .. } => {
            emit_indirect_call(ctx, em, *callee, args, instr.result)
        }
        LoweredInstrKind::BinaryOp { op, left, right } => {
            emit_binary_op(ctx, em, *op, *left, *right, instr.result, proven_safe)
        }
        LoweredInstrKind::UnaryOp { op, operand } => {
            emit_unary_op(ctx, em, *op, *operand, instr.result, proven_safe)
        }
        LoweredInstrKind::Cast {
            operand,
            target_type,
        } => emit_cast(ctx, em, instr.result, *operand, *target_type),
        LoweredInstrKind::IntrinsicCall { intrinsic, args } => {
            emit_intrinsic_call(ctx, em, instr.result, *intrinsic, args)
        }
        LoweredInstrKind::RuntimeHook {
            intrinsic, args, ..
        } => emit_runtime_hook(ctx, em, instr.result, *intrinsic, args),
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported MIR instruction {other:?} on riscv64"),
        )),
    }
}

fn emit_direct_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    callee_id: LoweredRoutineId,
    args: &[LoweredLocalId],
    result: Option<LoweredLocalId>,
) -> BackendResult<()> {
    let callee_routine = ctx.routine(callee_id)?;
    let callee_abi = ctx.layout.routine_abi(callee_routine)?;
    let callee_sym = ctx.routine_symbol(callee_id)?;

    let out_stack = align_up(callee_abi.stack_arg_bytes, 16);
    let discard_sret = if callee_abi.has_sret && result.is_none() {
        align_up(callee_abi.return_layout.size.max(1), 16)
    } else {
        0
    };
    let total_sp = out_stack + discard_sret;
    if total_sp > 0 {
        em.b.emit_sub_sp(total_sp);
    }

    emit_call_args(ctx, em, &callee_abi.params, args)?;

    if callee_abi.has_sret {
        if let Some(res_id) = result {
            let res_off = em.local_off(res_id)?;
            em.b.emit_frame_addr(A0, res_off);
        } else {
            em.b.emit_sp_addr(A0, out_stack as i64);
        }
    }

    em.b.call_sym(callee_sym);

    if total_sp > 0 {
        em.b.emit_add_sp(total_sp);
    }

    emit_store_call_result(em, &callee_abi, result)
}

fn emit_indirect_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    callee_local: LoweredLocalId,
    args: &[LoweredLocalId],
    result: Option<LoweredLocalId>,
) -> BackendResult<()> {
    let callee_ty = ctx.peel_borrowed(em.local_type(callee_local)?)?;
    let sig = match ctx.workspace.type_table().get(callee_ty) {
        Some(LoweredType::Routine(sig)) => sig.clone(),
        _ => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "CallIndirect callee is not a routine type",
            ));
        }
    };
    let thunk_abi = ctx.thunk_abi_for_signature(&sig)?;

    let out_stack = align_up(thunk_abi.stack_arg_bytes, 16);
    let discard_sret = if thunk_abi.has_sret && result.is_none() {
        align_up(thunk_abi.return_layout.size.max(1), 16)
    } else {
        0
    };
    let total_sp = out_stack + discard_sret;
    if total_sp > 0 {
        em.b.emit_sub_sp(total_sp);
    }

    // Place visible args (params[1..]).
    emit_call_args(ctx, em, &thunk_abi.params[1..], args)?;

    // Load env_ptr into a0 (or a1 when sret occupies a0) and thunk_ptr into t6.
    let _ = emit_load_value_addr(ctx, em, callee_local, T1)?;
    let env_reg = if thunk_abi.has_sret { A1 } else { A0 };
    em.b.load_u64_from_mem(env_reg, T1, 8);
    em.b.load_u64_from_mem(T6, T1, 0);

    if thunk_abi.has_sret {
        if let Some(res_id) = result {
            let res_off = em.local_off(res_id)?;
            em.b.emit_frame_addr(A0, res_off);
        } else {
            em.b.emit_sp_addr(A0, out_stack as i64);
        }
    }

    let set = em.b.fresh_label("callee_set");
    em.b.b_short("bne", T6, ZERO, set.clone());
    em.b.emit_trap();
    em.b.label(set);
    em.b.jalr_reg(T6);

    if total_sp > 0 {
        em.b.emit_add_sp(total_sp);
    }

    emit_store_call_result(em, &thunk_abi, result)
}

fn emit_call_args(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    params: &[crate::direct::layout::ParamAbi],
    args: &[LoweredLocalId],
) -> BackendResult<()> {
    // 1. Outgoing stack arguments at [sp + callee_fp_off].
    for (param, &arg_id) in params.iter().zip(args.iter()) {
        let ParamLoc::StackArg(callee_fp_off) = param.loc else {
            continue;
        };
        if param.by_ptr {
            let _ = emit_load_value_addr(ctx, em, arg_id, T0)?;
            em.b.store_gpr_to_sp(callee_fp_off, T0, 8);
        } else if ctx.is_borrowed_type(param.type_id)? {
            let arg_off = em.local_off(arg_id)?;
            em.b.load_u64_from_mem(T0, S0, arg_off);
            em.b.store_gpr_to_sp(callee_fp_off, T0, 8);
        } else if let ValueClass::Float { bits } = param.layout.class {
            emit_load_fp_peeled(ctx, em, arg_id, FT0)?;
            em.b.store_fp_to_sp(callee_fp_off, FT0, bits);
        } else {
            emit_load_scalar_peeled(ctx, em, arg_id, T0)?;
            em.b.store_gpr_to_sp(callee_fp_off, T0, 8);
        }
    }

    // 2. Outgoing FP arguments.
    for (param, &arg_id) in params.iter().zip(args.iter()) {
        let ParamLoc::RegXmm(fp_idx) = param.loc else {
            continue;
        };
        emit_load_fp_peeled(ctx, em, arg_id, LP64D_FPR_ARGS[fp_idx as usize])?;
    }

    // 3. Outgoing GPR arguments.
    for (param, &arg_id) in params.iter().zip(args.iter()) {
        let ParamLoc::RegGpr(gpr_idx) = param.loc else {
            continue;
        };
        let dst_reg = LP64D_GPR_ARGS[gpr_idx as usize];
        if param.by_ptr {
            let _ = emit_load_value_addr(ctx, em, arg_id, dst_reg)?;
        } else if ctx.is_borrowed_type(param.type_id)? {
            let arg_off = em.local_off(arg_id)?;
            em.b.load_u64_from_mem(dst_reg, S0, arg_off);
        } else {
            emit_load_scalar_peeled(ctx, em, arg_id, dst_reg)?;
        }
    }

    Ok(())
}

fn emit_store_call_result(
    em: &mut RoutineEmitter<'_>,
    callee_abi: &crate::direct::layout::RoutineAbi,
    result: Option<LoweredLocalId>,
) -> BackendResult<()> {
    let Some(res_id) = result else {
        return Ok(());
    };
    let res_off = em.local_off(res_id)?;
    match callee_abi.return_loc {
        ReturnLoc::Void | ReturnLoc::Sret => {}
        ReturnLoc::GprRax => {
            em.b.store_gpr_to_mem(S0, res_off, A0, callee_abi.return_layout.size);
        }
        ReturnLoc::Xmm0 => {
            let bits = match callee_abi.return_layout.class {
                ValueClass::Float { bits } => bits,
                _ => 64,
            };
            em.b.store_fp_to_mem(S0, res_off, FA0, bits);
        }
    }
    Ok(())
}

fn emit_binary_op(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    op: LoweredBinaryOp,
    left: LoweredLocalId,
    right: LoweredLocalId,
    result: Option<LoweredLocalId>,
    proven_safe: bool,
) -> BackendResult<()> {
    if matches!(
        op,
        LoweredBinaryOp::Eq
            | LoweredBinaryOp::Ne
            | LoweredBinaryOp::Lt
            | LoweredBinaryOp::Le
            | LoweredBinaryOp::Gt
            | LoweredBinaryOp::Ge
    ) {
        let Some(res_id) = result else {
            return Ok(());
        };
        let kind = match op {
            LoweredBinaryOp::Eq => CmpKind::Eq,
            LoweredBinaryOp::Ne => CmpKind::Ne,
            LoweredBinaryOp::Lt => CmpKind::Lt,
            LoweredBinaryOp::Le => CmpKind::Le,
            LoweredBinaryOp::Gt => CmpKind::Gt,
            LoweredBinaryOp::Ge => CmpKind::Ge,
            _ => unreachable!(),
        };
        return emit_compare(ctx, em, left, right, kind, res_id);
    }

    let (lhs_ty, lhs_layout) = peeled_local_info(ctx, em, left)?;
    let skip_ov = proven_safe || !ctx.overflow_checks;

    if let Some(signed) = wide::signedness(ctx.workspace.type_table().get(lhs_ty)) {
        let Some(res_id) = result else { return Ok(()) };
        let (name, mode) = wide::binary(op, signed, !skip_ov).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::Unsupported,
                format!("unsupported 128-bit binary op {op:?} on riscv64"),
            )
        })?;
        emit_load_wide(ctx, em, left, A1, A2)?;
        emit_load_wide(ctx, em, right, A3, A4)?;
        let res_off = em.local_off(res_id)?;
        em.b.emit_frame_addr(A0, res_off);
        em.b.emit_mov_i64(A5, mode);
        ctx.call_support(&mut em.b, name);
        return Ok(());
    }

    match lhs_layout.class {
        ValueClass::Float { .. } if op == LoweredBinaryOp::Mod => {
            let Some(res_id) = result else { return Ok(()) };
            for (operand, to) in [(left, A0), (right, A1)] {
                load_f64_arg(ctx, em, operand, FT0)?;
                em.b.emit2("fmv.x.d", Operand::Reg(rgpr(to)), Operand::Reg(rfpr(FT0)));
            }
            ctx.call_support(&mut em.b, wide::FLOAT_REM);
            em.b.emit2("fmv.d.x", Operand::Reg(rfpr(FT0)), Operand::Reg(rgpr(A0)));
            store_res_f64(em, res_id, FT0)
        }
        ValueClass::Float { bits } => {
            emit_load_fp_peeled(ctx, em, left, FT0)?;
            emit_load_fp_peeled(ctx, em, right, FT1)?;
            let sfx = if bits == 32 { "s" } else { "d" };
            let base = match op {
                LoweredBinaryOp::Add => "fadd",
                LoweredBinaryOp::Sub => "fsub",
                LoweredBinaryOp::Mul => "fmul",
                LoweredBinaryOp::Div => "fdiv",
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported float binary op {other:?} on riscv64"),
                    ));
                }
            };
            em.b.emit3(
                &format!("{base}.{sfx}"),
                Operand::Reg(rfpr(FT0)),
                Operand::Reg(rfpr(FT0)),
                Operand::Reg(rfpr(FT1)),
            );
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_fp_to_mem(S0, res_off, FT0, bits);
            }
            Ok(())
        }
        ValueClass::Bool => {
            emit_load_scalar_peeled(ctx, em, left, T0)?;
            emit_load_scalar_peeled(ctx, em, right, T1)?;
            let mnem = match op {
                LoweredBinaryOp::And => "and",
                LoweredBinaryOp::Or => "or",
                LoweredBinaryOp::Xor => "xor",
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported bool binary op {other:?} on riscv64"),
                    ));
                }
            };
            em.b.emit3(
                mnem,
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T1)),
            );
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            }
            Ok(())
        }
        ValueClass::Int { bits, signed } => {
            emit_load_scalar_peeled(ctx, em, left, T1)?;
            emit_load_scalar_peeled(ctx, em, right, T2)?;
            match op {
                LoweredBinaryOp::Add => {
                    emit_checked_add(&mut em.b, T0, T1, T2, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Sub => {
                    emit_checked_sub(&mut em.b, T0, T1, T2, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Mul => {
                    emit_checked_mul(&mut em.b, T0, T1, T2, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Div | LoweredBinaryOp::Mod => {
                    emit_div_or_mod(
                        &mut em.b,
                        T0,
                        T1,
                        T2,
                        bits,
                        signed,
                        op == LoweredBinaryOp::Mod,
                        proven_safe,
                    );
                }
                LoweredBinaryOp::Pow => {
                    emit_int_pow(&mut em.b, T0, T1, T2, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Xor => {
                    em.b.emit3(
                        "xor",
                        Operand::Reg(rgpr(T0)),
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(T2)),
                    );
                }
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported int binary op {other:?} on riscv64"),
                    ));
                }
            }
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(S0, res_off, T0, lhs_layout.size);
            }
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported binary op operand class {other:?} on riscv64"),
        )),
    }
}

fn emit_narrow_overflow_check(b: &mut FnBuilder, val_reg: u8, bits: u16, signed: bool) {
    let ok_lbl = b.fresh_label("ov_ok");
    let layout = TypeLayout {
        size: (bits / 8) as u64,
        align: (bits / 8) as u64,
        class: ValueClass::Int { bits, signed },
    };
    b.emit_canonicalize_gpr(T3, val_reg, layout);
    b.b_short("beq", val_reg, T3, ok_lbl.clone());
    b.emit_trap();
    b.label(ok_lbl);
}

fn emit_checked_add(
    b: &mut FnBuilder,
    dst: u8,
    lhs: u8,
    rhs: u8,
    bits: u16,
    signed: bool,
    skip_ov: bool,
) {
    if skip_ov {
        b.emit3(
            "add",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        return;
    }
    if bits < 64 {
        b.emit3(
            "add",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        emit_narrow_overflow_check(b, dst, bits, signed);
    } else if signed {
        let ok_lbl = b.fresh_label("sadd_ok");
        // Preserve lhs/rhs if dst aliases either operand.
        let lhs_r = if dst == lhs {
            b.mov_rr(T5, lhs);
            T5
        } else {
            lhs
        };
        let rhs_r = if dst == rhs {
            b.mov_rr(T6, rhs);
            T6
        } else {
            rhs
        };
        b.emit3(
            "add",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs_r)),
            Operand::Reg(rgpr(rhs_r)),
        );
        b.emit3(
            "slti",
            Operand::Reg(rgpr(T3)),
            Operand::Reg(rgpr(rhs_r)),
            Operand::Imm(0),
        );
        b.emit3(
            "slt",
            Operand::Reg(rgpr(T4)),
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs_r)),
        );
        b.b_short("beq", T3, T4, ok_lbl.clone());
        b.emit_trap();
        b.label(ok_lbl);
    } else {
        let ok_lbl = b.fresh_label("uadd_ok");
        let lhs_r = if dst == lhs {
            b.mov_rr(T5, lhs);
            T5
        } else {
            lhs
        };
        b.emit3(
            "add",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs_r)),
            Operand::Reg(rgpr(rhs)),
        );
        b.b_short("bgeu", dst, lhs_r, ok_lbl.clone());
        b.emit_trap();
        b.label(ok_lbl);
    }
}

fn emit_checked_sub(
    b: &mut FnBuilder,
    dst: u8,
    lhs: u8,
    rhs: u8,
    bits: u16,
    signed: bool,
    skip_ov: bool,
) {
    if skip_ov {
        b.emit3(
            "sub",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        return;
    }
    if bits < 64 {
        b.emit3(
            "sub",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        emit_narrow_overflow_check(b, dst, bits, signed);
    } else if signed {
        let ok_lbl = b.fresh_label("ssub_ok");
        let lhs_r = if dst == lhs {
            b.mov_rr(T5, lhs);
            T5
        } else {
            lhs
        };
        let rhs_r = if dst == rhs {
            b.mov_rr(T6, rhs);
            T6
        } else {
            rhs
        };
        b.emit3(
            "sub",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs_r)),
            Operand::Reg(rgpr(rhs_r)),
        );
        b.emit3(
            "slti",
            Operand::Reg(rgpr(T3)),
            Operand::Reg(rgpr(rhs_r)),
            Operand::Imm(0),
        );
        b.emit3(
            "slt",
            Operand::Reg(rgpr(T4)),
            Operand::Reg(rgpr(lhs_r)),
            Operand::Reg(rgpr(dst)),
        );
        b.b_short("beq", T3, T4, ok_lbl.clone());
        b.emit_trap();
        b.label(ok_lbl);
    } else {
        let ok_lbl = b.fresh_label("usub_ok");
        b.b_short("bgeu", lhs, rhs, ok_lbl.clone());
        b.emit_trap();
        b.label(ok_lbl);
        b.emit3(
            "sub",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
    }
}

fn emit_checked_mul(
    b: &mut FnBuilder,
    dst: u8,
    lhs: u8,
    rhs: u8,
    bits: u16,
    signed: bool,
    skip_ov: bool,
) {
    if skip_ov {
        b.emit3(
            "mul",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        return;
    }
    if bits < 64 {
        b.emit3(
            "mul",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        emit_narrow_overflow_check(b, dst, bits, signed);
    } else if signed {
        let ok_lbl = b.fresh_label("smul_ok");
        b.emit3(
            "mulh",
            Operand::Reg(rgpr(T3)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        b.emit3(
            "mul",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        b.emit3(
            "srai",
            Operand::Reg(rgpr(T4)),
            Operand::Reg(rgpr(dst)),
            Operand::Imm(63),
        );
        b.b_short("beq", T3, T4, ok_lbl.clone());
        b.emit_trap();
        b.label(ok_lbl);
    } else {
        let ok_lbl = b.fresh_label("umul_ok");
        b.emit3(
            "mulhu",
            Operand::Reg(rgpr(T3)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        b.emit3(
            "mul",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(lhs)),
            Operand::Reg(rgpr(rhs)),
        );
        b.b_short("beq", T3, ZERO, ok_lbl.clone());
        b.emit_trap();
        b.label(ok_lbl);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_div_or_mod(
    b: &mut FnBuilder,
    dst: u8,
    lhs: u8,
    rhs: u8,
    bits: u16,
    signed: bool,
    is_mod: bool,
    proven_safe: bool,
) {
    if !proven_safe {
        let nz_lbl = b.fresh_label("div_nz");
        b.b_short("bne", rhs, ZERO, nz_lbl.clone());
        b.emit_trap();
        b.label(nz_lbl);

        if signed {
            let ok_lbl = b.fresh_label("div_ok");
            let min_v = signed_min(bits);
            b.emit_mov_i64(T3, -1);
            b.b_short("bne", rhs, T3, ok_lbl.clone());
            b.emit_mov_i64(T3, min_v);
            b.b_short("bne", lhs, T3, ok_lbl.clone());
            b.emit_trap();
            b.label(ok_lbl);
        }
    }

    let op = match (signed, is_mod) {
        (true, false) => "div",
        (false, false) => "divu",
        (true, true) => "rem",
        (false, true) => "remu",
    };
    b.emit3(
        op,
        Operand::Reg(rgpr(dst)),
        Operand::Reg(rgpr(lhs)),
        Operand::Reg(rgpr(rhs)),
    );
}

fn emit_int_pow(
    b: &mut FnBuilder,
    dst: u8,
    base_in: u8,
    exp_in: u8,
    bits: u16,
    signed: bool,
    skip_ov: bool,
) {
    if signed {
        let pos_lbl = b.fresh_label("pow_pos");
        b.b_short("bge", exp_in, ZERO, pos_lbl.clone());
        b.emit_trap();
        b.label(pos_lbl);
    }

    let loop_lbl = b.fresh_label("pow_lp");
    let skip_mul_lbl = b.fresh_label("pow_skp");
    let done_lbl = b.fresh_label("pow_done");

    b.emit_mov_u64(dst, 1);
    b.label(loop_lbl.clone());
    b.b_short("beq", exp_in, ZERO, done_lbl.clone());
    b.emit3(
        "andi",
        Operand::Reg(rgpr(T3)),
        Operand::Reg(rgpr(exp_in)),
        Operand::Imm(1),
    );
    b.b_short("beq", T3, ZERO, skip_mul_lbl.clone());
    emit_checked_mul(b, dst, dst, base_in, bits, signed, skip_ov);
    b.label(skip_mul_lbl);
    b.emit3(
        "srli",
        Operand::Reg(rgpr(exp_in)),
        Operand::Reg(rgpr(exp_in)),
        Operand::Imm(1),
    );
    b.b_short("beq", exp_in, ZERO, done_lbl.clone());
    emit_checked_mul(b, base_in, base_in, base_in, bits, signed, skip_ov);
    b.j_label(loop_lbl);
    b.label(done_lbl);
}

fn emit_unary_op(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    op: LoweredUnaryOp,
    operand: LoweredLocalId,
    result: Option<LoweredLocalId>,
    proven_safe: bool,
) -> BackendResult<()> {
    let (ty, layout) = peeled_local_info(ctx, em, operand)?;
    let skip_ov = proven_safe || !ctx.overflow_checks;

    let signed = wide::signedness(ctx.workspace.type_table().get(ty));
    if let (LoweredUnaryOp::Neg, Some(signed)) = (op, signed) {
        let Some(res_id) = result else { return Ok(()) };
        em.b.mov_rr(A1, ZERO);
        em.b.mov_rr(A2, ZERO);
        emit_load_wide(ctx, em, operand, A3, A4)?;
        let res_off = em.local_off(res_id)?;
        em.b.emit_frame_addr(A0, res_off);
        em.b.emit_mov_i64(A5, wide::overflow_mode(!skip_ov, signed));
        ctx.call_support(&mut em.b, wide::SUB);
        return Ok(());
    }

    match (op, layout.class) {
        (LoweredUnaryOp::Neg, ValueClass::Float { bits }) => {
            emit_load_fp_peeled(ctx, em, operand, FT0)?;
            let mnem = if bits == 32 { "fneg.s" } else { "fneg.d" };
            em.b.emit2(mnem, Operand::Reg(rfpr(FT0)), Operand::Reg(rfpr(FT0)));
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_fp_to_mem(S0, res_off, FT0, bits);
            }
            Ok(())
        }
        (LoweredUnaryOp::Neg, ValueClass::Int { bits, signed: true }) => {
            emit_load_scalar_peeled(ctx, em, operand, T1)?;
            if !skip_ov {
                let ok_lbl = em.b.fresh_label("neg_ok");
                em.b.emit_mov_i64(T3, signed_min(bits));
                em.b.b_short("bne", T1, T3, ok_lbl.clone());
                em.b.emit_trap();
                em.b.label(ok_lbl);
            }
            em.b.emit2("neg", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T1)));
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(S0, res_off, T0, layout.size);
            }
            Ok(())
        }
        (LoweredUnaryOp::Not, ValueClass::Bool) => {
            emit_load_scalar_peeled(ctx, em, operand, T0)?;
            em.b.emit3(
                "xori",
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Imm(1),
            );
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            }
            Ok(())
        }
        (LoweredUnaryOp::Not, ValueClass::Int { .. }) => {
            emit_load_scalar_peeled(ctx, em, operand, T0)?;
            em.b.emit2("not", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T0)));
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(S0, res_off, T0, layout.size);
            }
            Ok(())
        }
        _ => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported unary op {op:?} on {:?}", layout.class),
        )),
    }
}

fn emit_int_cmp_to_bool(b: &mut FnBuilder, dst: u8, lhs: u8, rhs: u8, kind: CmpKind, signed: bool) {
    let slt_op = if signed { "slt" } else { "sltu" };
    match kind {
        CmpKind::Eq => {
            b.emit3(
                "sub",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(lhs)),
                Operand::Reg(rgpr(rhs)),
            );
            b.emit2("seqz", Operand::Reg(rgpr(dst)), Operand::Reg(rgpr(dst)));
        }
        CmpKind::Ne => {
            b.emit3(
                "sub",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(lhs)),
                Operand::Reg(rgpr(rhs)),
            );
            b.emit2("snez", Operand::Reg(rgpr(dst)), Operand::Reg(rgpr(dst)));
        }
        CmpKind::Lt => {
            b.emit3(
                slt_op,
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(lhs)),
                Operand::Reg(rgpr(rhs)),
            );
        }
        CmpKind::Le => {
            b.emit3(
                slt_op,
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(rhs)),
                Operand::Reg(rgpr(lhs)),
            );
            b.emit3(
                "xori",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(dst)),
                Operand::Imm(1),
            );
        }
        CmpKind::Gt => {
            b.emit3(
                slt_op,
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(rhs)),
                Operand::Reg(rgpr(lhs)),
            );
        }
        CmpKind::Ge => {
            b.emit3(
                slt_op,
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(lhs)),
                Operand::Reg(rgpr(rhs)),
            );
            b.emit3(
                "xori",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(dst)),
                Operand::Imm(1),
            );
        }
    }
}

fn emit_compare(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    lhs_id: LoweredLocalId,
    rhs_id: LoweredLocalId,
    kind: CmpKind,
    res_id: LoweredLocalId,
) -> BackendResult<()> {
    let (peeled_ty, val_layout) = peeled_local_info(ctx, em, lhs_id)?;
    let res_off = em.local_off(res_id)?;
    let is_raw_or_weak_ptr = matches!(
        ctx.workspace.type_table().get(peeled_ty),
        Some(LoweredType::Pointer { raw: true, .. } | LoweredType::Pointer { weak: true, .. })
    );

    match val_layout.class {
        ValueClass::Float { bits } => {
            emit_load_fp_peeled(ctx, em, lhs_id, FT0)?;
            emit_load_fp_peeled(ctx, em, rhs_id, FT1)?;
            let fop = match kind {
                CmpKind::Eq => FloatCmpOp::Eq,
                CmpKind::Ne => FloatCmpOp::Ne,
                CmpKind::Lt => FloatCmpOp::Lt,
                CmpKind::Le => FloatCmpOp::Le,
                CmpKind::Gt => FloatCmpOp::Gt,
                CmpKind::Ge => FloatCmpOp::Ge,
            };
            em.b.emit_float_cmp(T0, FT0, FT1, bits, fop);
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        ValueClass::Int { signed, .. } => {
            emit_load_scalar_peeled(ctx, em, lhs_id, T0)?;
            emit_load_scalar_peeled(ctx, em, rhs_id, T1)?;
            emit_int_cmp_to_bool(&mut em.b, T0, T0, T1, kind, signed);
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        ValueClass::Bool | ValueClass::Char => {
            emit_load_scalar_peeled(ctx, em, lhs_id, T0)?;
            emit_load_scalar_peeled(ctx, em, rhs_id, T1)?;
            emit_int_cmp_to_bool(&mut em.b, T0, T0, T1, kind, false);
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        ValueClass::Ptr if is_raw_or_weak_ptr => {
            emit_load_scalar_peeled(ctx, em, lhs_id, T0)?;
            emit_load_scalar_peeled(ctx, em, rhs_id, T1)?;
            emit_int_cmp_to_bool(&mut em.b, T0, T0, T1, kind, false);
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        ValueClass::Void => {
            let v = matches!(kind, CmpKind::Eq | CmpKind::Le | CmpKind::Ge);
            em.b.emit_mov_u64(T0, u64::from(v));
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        _ => {
            let lhs_val_ty = emit_load_value_addr(ctx, em, lhs_id, A0)?;
            let _ = emit_load_value_addr(ctx, em, rhs_id, A1)?;
            let cmp_sym = ctx.queue_cmp_type(lhs_val_ty)?;
            em.b.call_sym(cmp_sym);
            // Sentinel codes in A0: -1 (lt), 0 (eq), 1 (gt), 2 (unordered/NaN).
            match kind {
                CmpKind::Eq => {
                    em.b.emit2("seqz", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(A0)));
                }
                CmpKind::Ne => {
                    em.b.emit2("snez", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(A0)));
                }
                CmpKind::Lt => {
                    em.b.emit3(
                        "addi",
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(A0)),
                        Operand::Imm(1),
                    );
                    em.b.emit2("seqz", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T1)));
                }
                CmpKind::Le => {
                    // True iff A0 is -1 or 0 (i.e. (A0 + 1) <u 2).
                    em.b.emit3(
                        "addi",
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(A0)),
                        Operand::Imm(1),
                    );
                    em.b.emit3(
                        "sltiu",
                        Operand::Reg(rgpr(T0)),
                        Operand::Reg(rgpr(T1)),
                        Operand::Imm(2),
                    );
                }
                CmpKind::Gt => {
                    em.b.emit3(
                        "addi",
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(A0)),
                        Operand::Imm(-1),
                    );
                    em.b.emit2("seqz", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T1)));
                }
                CmpKind::Ge => {
                    // True iff A0 is 0 or 1 (i.e. A0 <u 2).
                    em.b.emit3(
                        "sltiu",
                        Operand::Reg(rgpr(T0)),
                        Operand::Reg(rgpr(A0)),
                        Operand::Imm(2),
                    );
                }
            }
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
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
    let (_, src_layout) = peeled_local_info(ctx, em, operand)?;
    let dst_layout = ctx.layout.layout_of(target_type)?;
    let res_off = em.local_off(res_id)?;

    match (src_layout.class, dst_layout.class) {
        (ValueClass::Float { bits: sb }, ValueClass::Float { bits: db }) => {
            emit_load_fp_peeled(ctx, em, operand, FT0)?;
            if sb == 32 && db == 64 {
                em.b.emit2("fcvt.d.s", Operand::Reg(rfpr(FT0)), Operand::Reg(rfpr(FT0)));
            } else if sb == 64 && db == 32 {
                em.b.emit2("fcvt.s.d", Operand::Reg(rfpr(FT0)), Operand::Reg(rfpr(FT0)));
            }
            em.b.store_fp_to_mem(S0, res_off, FT0, db);
        }
        (ValueClass::Float { bits: sb }, ValueClass::Bool) => {
            emit_load_fp_peeled(ctx, em, operand, FT0)?;
            let (mv_op, eq_op) = if sb == 32 {
                ("fmv.w.x", "feq.s")
            } else {
                ("fmv.d.x", "feq.d")
            };
            em.b.emit2(mv_op, Operand::Reg(rfpr(FT1)), Operand::Reg(rgpr(ZERO)));
            em.b.emit3(
                eq_op,
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rfpr(FT0)),
                Operand::Reg(rfpr(FT1)),
            );
            em.b.emit3(
                "xori",
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Imm(1),
            );
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
        }
        (
            ValueClass::Int {
                signed: src_signed, ..
            },
            ValueClass::Float { bits: db },
        ) => {
            emit_load_scalar_peeled(ctx, em, operand, T0)?;
            let mnem = match (db, src_signed) {
                (32, true) => "fcvt.s.l",
                (32, false) => "fcvt.s.lu",
                (_, true) => "fcvt.d.l",
                (_, false) => "fcvt.d.lu",
            };
            em.b.emit2(mnem, Operand::Reg(rfpr(FT0)), Operand::Reg(rgpr(T0)));
            em.b.store_fp_to_mem(S0, res_off, FT0, db);
        }
        (ValueClass::Bool | ValueClass::Char, ValueClass::Float { bits: db }) => {
            emit_load_scalar_peeled(ctx, em, operand, T0)?;
            let mnem = if db == 32 { "fcvt.s.lu" } else { "fcvt.d.lu" };
            em.b.emit2(mnem, Operand::Reg(rfpr(FT0)), Operand::Reg(rgpr(T0)));
            em.b.store_fp_to_mem(S0, res_off, FT0, db);
        }
        (
            ValueClass::Float { bits: sb },
            ValueClass::Int {
                bits: db,
                signed: true,
            },
        ) => {
            emit_load_fp_peeled(ctx, em, operand, FT0)?;
            if sb == 32 {
                em.b.emit2("fcvt.d.s", Operand::Reg(rfpr(FT0)), Operand::Reg(rfpr(FT0)));
            }
            em.b.emit_f64_to_int_trunc(T0, FT0, true);
            if db < 64 {
                let (min_v, max_v) = signed_bounds(db);
                let ok_min = em.b.fresh_label("cl_min");
                let ok_max = em.b.fresh_label("cl_max");
                em.b.emit_mov_i64(T1, min_v);
                em.b.b_short("bge", T0, T1, ok_min.clone());
                em.b.mov_rr(T0, T1);
                em.b.label(ok_min);
                em.b.emit_mov_i64(T1, max_v);
                em.b.b_short("ble", T0, T1, ok_max.clone());
                em.b.mov_rr(T0, T1);
                em.b.label(ok_max);
            }
            em.b.store_gpr_to_mem(S0, res_off, T0, dst_layout.size);
        }
        (
            ValueClass::Float { bits: sb },
            ValueClass::Int {
                bits: db,
                signed: false,
            },
        ) => {
            emit_load_fp_peeled(ctx, em, operand, FT0)?;
            if sb == 32 {
                em.b.emit2("fcvt.d.s", Operand::Reg(rfpr(FT0)), Operand::Reg(rfpr(FT0)));
            }
            em.b.emit_f64_to_int_trunc(T0, FT0, false);
            if db < 64 {
                let max_u = unsigned_max(db);
                let ok_max = em.b.fresh_label("clu_max");
                em.b.emit_mov_u64(T1, max_u);
                em.b.b_short("bleu", T0, T1, ok_max.clone());
                em.b.mov_rr(T0, T1);
                em.b.label(ok_max);
            }
            em.b.store_gpr_to_mem(S0, res_off, T0, dst_layout.size);
        }
        (_, ValueClass::Bool) => {
            emit_load_scalar_peeled(ctx, em, operand, T0)?;
            em.b.emit2("snez", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T0)));
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
        }
        _ => {
            emit_load_scalar_peeled(ctx, em, operand, T0)?;
            em.b.emit_canonicalize_gpr(T0, T0, dst_layout);
            em.b.store_gpr_to_mem(S0, res_off, T0, dst_layout.size);
        }
    }
    Ok(())
}

fn emit_intrinsic_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
    intrinsic: fol_intrinsics::IntrinsicId,
    args: &[LoweredLocalId],
) -> BackendResult<()> {
    let entry = intrinsic_by_id(intrinsic).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("unknown intrinsic {:?}", intrinsic),
        )
    })?;
    let Some(res_id) = result else {
        return Ok(());
    };
    match entry.name {
        "not" => emit_unary_op(ctx, em, LoweredUnaryOp::Not, args[0], Some(res_id), true),
        "eq" => emit_compare(ctx, em, args[0], args[1], CmpKind::Eq, res_id),
        "nq" => emit_compare(ctx, em, args[0], args[1], CmpKind::Ne, res_id),
        "lt" => emit_compare(ctx, em, args[0], args[1], CmpKind::Lt, res_id),
        "le" => emit_compare(ctx, em, args[0], args[1], CmpKind::Le, res_id),
        "gt" => emit_compare(ctx, em, args[0], args[1], CmpKind::Gt, res_id),
        "ge" => emit_compare(ctx, em, args[0], args[1], CmpKind::Ge, res_id),
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported intrinsic '.{other}' on riscv64"),
        )),
    }
}

fn emit_runtime_hook(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    res: Option<LoweredLocalId>,
    intrinsic: fol_intrinsics::IntrinsicId,
    args: &[LoweredLocalId],
) -> BackendResult<()> {
    let entry = intrinsic_by_id(intrinsic).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("unknown runtime hook {:?}", intrinsic),
        )
    })?;
    let name = entry.name;

    if name.starts_with("board_") {
        for (&arg, register) in args.iter().zip([A0, A1, A2]) {
            emit_load_scalar_peeled(ctx, em, arg, register)?;
        }
        em.b.call_sym(format!("__fol_{name}"));
        if let Some(res_id) = res {
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            if !res_layout.is_zero_sized() {
                em.b.store_gpr_to_mem(S0, res_off, A0, res_layout.size);
            }
        }
        return Ok(());
    }

    match name {
        "assert" => {
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            let ok_lbl = em.b.fresh_label("assert_ok");
            em.b.b_short("bne", T0, ZERO, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                if !res_layout.is_zero_sized() {
                    em.b.emit_mov_u64(T0, 0);
                    em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
                }
            }
            Ok(())
        }
        "widen" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            let source = emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size.min(8));
            if res_layout.size == 16 {
                emit_upper_half(&mut em.b, T1, T0, source);
                em.b.store_gpr_to_mem(S0, res_off + 8, T1, 8);
            }
            Ok(())
        }
        "narrow" => emit_narrow_hook(ctx, em, args[0], res),
        "min" | "max" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            emit_load_scalar_peeled(ctx, em, args[1], T1)?;
            let done_lbl = em.b.fresh_label("mm_done");
            let keep_first = if name == "min" { "blt" } else { "bge" };
            em.b.b_short(keep_first, T0, T1, done_lbl.clone());
            em.b.mov_rr(T0, T1);
            em.b.label(done_lbl);
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "abs" => {
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            let ok_lbl = em.b.fresh_label("abs_ok");
            em.b.emit_mov_i64(T1, i64::MIN);
            em.b.b_short("bne", T0, T1, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                let pos_lbl = em.b.fresh_label("abs_pos");
                em.b.b_short("bge", T0, ZERO, pos_lbl.clone());
                em.b.emit2("neg", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T0)));
                em.b.label(pos_lbl);
                em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            }
            Ok(())
        }
        "bit_and" | "bit_or" | "bit_xor" | "wrapping_add" | "wrapping_sub" | "wrapping_mul" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            emit_load_scalar_peeled(ctx, em, args[1], T1)?;
            let mnem = match name {
                "bit_and" => "and",
                "bit_or" => "or",
                "bit_xor" => "xor",
                "wrapping_add" => "add",
                "wrapping_sub" => "sub",
                "wrapping_mul" => "mul",
                _ => unreachable!(),
            };
            em.b.emit3(
                mnem,
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T1)),
            );
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "bit_not" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            em.b.emit2("not", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T0)));
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "shl" | "shr" | "ushr" => {
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            emit_load_scalar_peeled(ctx, em, args[1], T1)?;
            let ok_lbl = em.b.fresh_label("sh_ok");
            em.b.emit_mov_u64(T2, 64);
            em.b.b_short("bltu", T1, T2, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                let mnem = match name {
                    "shl" => "sll",
                    "shr" => "sra",
                    "ushr" => "srl",
                    _ => unreachable!(),
                };
                em.b.emit3(
                    mnem,
                    Operand::Reg(rgpr(T0)),
                    Operand::Reg(rgpr(T0)),
                    Operand::Reg(rgpr(T1)),
                );
                em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            }
            Ok(())
        }
        "ult" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            emit_load_scalar_peeled(ctx, em, args[1], T1)?;
            em.b.emit3(
                "sltu",
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T1)),
            );
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        "rotl" | "rotr" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            emit_load_scalar_peeled(ctx, em, args[1], T1)?;
            em.b.emit3(
                "andi",
                Operand::Reg(rgpr(T1)),
                Operand::Reg(rgpr(T1)),
                Operand::Imm(63),
            );
            em.b.emit2("neg", Operand::Reg(rgpr(T2)), Operand::Reg(rgpr(T1)));
            let (op_a, op_b) = if name == "rotl" {
                ("sll", "srl")
            } else {
                ("srl", "sll")
            };
            em.b.emit3(
                op_a,
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T1)),
            );
            em.b.emit3(
                op_b,
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T2)),
            );
            em.b.emit3(
                "or",
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T3)),
            );
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "pop_count" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            emit_swar_popcount(&mut em.b, T0);
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "clz" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            emit_soft_clz(&mut em.b, T0);
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "ctz" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            emit_soft_ctz(&mut em.b, T0);
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "checked_add" | "checked_sub" | "checked_mul" | "checked_div" => {
            emit_load_scalar_peeled(ctx, em, args[0], T1)?;
            emit_load_scalar_peeled(ctx, em, args[1], T2)?;
            match name {
                "checked_add" => emit_checked_add(&mut em.b, T0, T1, T2, 64, true, false),
                "checked_sub" => emit_checked_sub(&mut em.b, T0, T1, T2, 64, true, false),
                "checked_mul" => emit_checked_mul(&mut em.b, T0, T1, T2, 64, true, false),
                "checked_div" => emit_div_or_mod(&mut em.b, T0, T1, T2, 64, true, false, false),
                _ => unreachable!(),
            }
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            }
            Ok(())
        }
        "saturating_add" | "saturating_sub" | "saturating_mul" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T1)?;
            emit_load_scalar_peeled(ctx, em, args[1], T2)?;
            let ok_lbl = em.b.fresh_label("sat_ok");
            match name {
                "saturating_add" => {
                    em.b.emit3(
                        "add",
                        Operand::Reg(rgpr(T0)),
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(T2)),
                    );
                    em.b.emit3(
                        "slti",
                        Operand::Reg(rgpr(T3)),
                        Operand::Reg(rgpr(T2)),
                        Operand::Imm(0),
                    );
                    em.b.emit3(
                        "slt",
                        Operand::Reg(rgpr(T4)),
                        Operand::Reg(rgpr(T0)),
                        Operand::Reg(rgpr(T1)),
                    );
                    em.b.b_short("beq", T3, T4, ok_lbl.clone());
                    em.b.mov_rr(T3, T1);
                }
                "saturating_sub" => {
                    em.b.emit3(
                        "sub",
                        Operand::Reg(rgpr(T0)),
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(T2)),
                    );
                    em.b.emit3(
                        "slti",
                        Operand::Reg(rgpr(T3)),
                        Operand::Reg(rgpr(T2)),
                        Operand::Imm(0),
                    );
                    em.b.emit3(
                        "slt",
                        Operand::Reg(rgpr(T4)),
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(T0)),
                    );
                    em.b.b_short("beq", T3, T4, ok_lbl.clone());
                    em.b.mov_rr(T3, T1);
                }
                "saturating_mul" => {
                    em.b.emit3(
                        "mulh",
                        Operand::Reg(rgpr(T3)),
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(T2)),
                    );
                    em.b.emit3(
                        "mul",
                        Operand::Reg(rgpr(T0)),
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(T2)),
                    );
                    em.b.emit3(
                        "srai",
                        Operand::Reg(rgpr(T4)),
                        Operand::Reg(rgpr(T0)),
                        Operand::Imm(63),
                    );
                    em.b.b_short("beq", T3, T4, ok_lbl.clone());
                    em.b.emit3(
                        "xor",
                        Operand::Reg(rgpr(T3)),
                        Operand::Reg(rgpr(T1)),
                        Operand::Reg(rgpr(T2)),
                    );
                }
                _ => unreachable!(),
            }
            em.b.emit3(
                "srai",
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rgpr(T3)),
                Operand::Imm(63),
            );
            em.b.emit_mov_i64(T0, i64::MAX);
            em.b.emit3(
                "xor",
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T3)),
            );
            em.b.label(ok_lbl);
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "int_to_flt" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            em.b.emit2("fcvt.d.l", Operand::Reg(rfpr(FT0)), Operand::Reg(rgpr(T0)));
            store_res_f64(em, res_id, FT0)
        }
        "flt_to_int" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            load_f64_arg(ctx, em, args[0], FT0)?;
            em.b.emit_f64_to_int_trunc(T0, FT0, true);
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "flt_abs" => {
            let Some(res_id) = res else { return Ok(()) };
            load_f64_arg(ctx, em, args[0], FT0)?;
            em.b.emit2("fabs.d", Operand::Reg(rfpr(FT0)), Operand::Reg(rfpr(FT0)));
            store_res_f64(em, res_id, FT0)
        }
        "flt_bits" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            load_f64_arg(ctx, em, args[0], FT0)?;
            em.b.emit2("fmv.x.d", Operand::Reg(rgpr(T0)), Operand::Reg(rfpr(FT0)));
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "flt_from_bits" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            em.b.emit2("fmv.d.x", Operand::Reg(rfpr(FT0)), Operand::Reg(rgpr(T0)));
            store_res_f64(em, res_id, FT0)
        }
        "is_nan" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            load_f64_arg(ctx, em, args[0], FT0)?;
            em.b.emit3(
                "feq.d",
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rfpr(FT0)),
                Operand::Reg(rfpr(FT0)),
            );
            em.b.emit3(
                "xori",
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Imm(1),
            );
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        "is_inf" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            load_f64_arg(ctx, em, args[0], FT0)?;
            em.b.emit2("fabs.d", Operand::Reg(rfpr(FT0)), Operand::Reg(rfpr(FT0)));
            em.b.emit2("fmv.x.d", Operand::Reg(rgpr(T0)), Operand::Reg(rfpr(FT0)));
            em.b.emit_mov_u64(T1, 0x7ff0_0000_0000_0000);
            em.b.emit3(
                "sub",
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T1)),
            );
            em.b.emit2("seqz", Operand::Reg(rgpr(T0)), Operand::Reg(rgpr(T0)));
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        "flt_is_finite" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            load_f64_arg(ctx, em, args[0], FT0)?;
            em.b.emit2("fabs.d", Operand::Reg(rfpr(FT0)), Operand::Reg(rfpr(FT0)));
            em.b.emit2("fmv.x.d", Operand::Reg(rgpr(T0)), Operand::Reg(rfpr(FT0)));
            em.b.emit_mov_u64(T1, 0x7ff0_0000_0000_0000);
            em.b.emit3(
                "sltu",
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T1)),
            );
            em.b.store_gpr_to_mem(S0, res_off, T0, 1);
            Ok(())
        }
        "chr_to_int" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            em.b.store_gpr_to_mem(S0, res_off, T0, res_layout.size);
            Ok(())
        }
        "int_to_chr" => {
            emit_load_scalar_peeled(ctx, em, args[0], T0)?;
            let bad_lbl = em.b.fresh_label("i2c_bad");
            let ok_lbl = em.b.fresh_label("i2c_ok");
            em.b.emit_mov_u64(T1, 0x10_FFFF);
            em.b.b_short("bltu", T1, T0, bad_lbl.clone());
            em.b.emit_mov_u64(T1, 0xD800);
            em.b.emit3(
                "sub",
                Operand::Reg(rgpr(T1)),
                Operand::Reg(rgpr(T0)),
                Operand::Reg(rgpr(T1)),
            );
            em.b.emit_mov_u64(T2, 0x0800);
            em.b.b_short("bgeu", T1, T2, ok_lbl.clone());
            em.b.label(bad_lbl);
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(S0, res_off, T0, 4);
            }
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("runtime hook '.{other}' is unsupported on riscv64"),
        )),
    }
}

/// Sets `to` to the upper half of the integer in `from`.
fn emit_upper_half(b: &mut FnBuilder, to: u8, from: u8, layout: TypeLayout) {
    if matches!(layout.class, ValueClass::Int { signed: true, .. }) {
        b.emit3(
            "srai",
            Operand::Reg(rgpr(to)),
            Operand::Reg(rgpr(from)),
            Operand::Imm(63),
        );
    } else {
        b.mov_rr(to, ZERO);
    }
}

/// Narrows from or to a 128-bit integer.
fn emit_narrow_wide(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    source: LoweredLocalId,
    result: LoweredLocalId,
    rec: &RecoverLayout,
) -> BackendResult<()> {
    let offset = em.local_off(result)?;
    let (from, from_layout) = peeled_local_info(ctx, em, source)?;
    let to = ctx.peel_borrowed(em.local_type(result)?)?;
    let is_signed = |ty, layout: TypeLayout| {
        wide::signedness(ctx.workspace.type_table().get(ty))
            .unwrap_or(matches!(layout.class, ValueClass::Int { signed: true, .. }))
    };
    let from_signed = is_signed(from, from_layout);
    let to_signed = is_signed(to, rec.ok_layout);
    if from_layout.size == 16 {
        emit_load_wide(ctx, em, source, T0, T1)?;
    } else {
        emit_load_scalar_peeled(ctx, em, source, T0)?;
        emit_upper_half(&mut em.b, T1, T0, from_layout);
    }

    let failed = em.b.fresh_label("nar_err");
    let done = em.b.fresh_label("nar_done");
    if from_signed != to_signed {
        em.b.b_short("blt", T1, ZERO, failed.clone());
    }
    if let ValueClass::Int { .. } = rec.ok_layout.class {
        // The value fits when its lowest bits, extended again, give it back.
        em.b.emit_canonicalize_gpr(T3, T0, rec.ok_layout);
        em.b.b_short("bne", T3, T0, failed.clone());
        emit_upper_half(&mut em.b, T4, T3, rec.ok_layout);
        em.b.b_short("bne", T4, T1, failed.clone());
    }
    let payload = offset + rec.payload_offset as i64;
    for (tag, layout) in [(0, rec.ok_layout), (1, rec.err_layout)] {
        em.b.emit_mov_u64(T3, tag);
        em.b.store_gpr_to_mem(S0, offset, T3, 1);
        em.b.store_gpr_to_mem(S0, payload, T0, layout.size.min(8));
        if layout.size == 16 {
            em.b.store_gpr_to_mem(S0, payload + 8, T1, 8);
        }
        if tag == 0 {
            em.b.j_label(done.clone());
            em.b.label(failed.clone());
        }
    }
    em.b.label(done);
    Ok(())
}

fn emit_narrow_hook(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
) -> BackendResult<()> {
    let Some(res_id) = res else { return Ok(()) };
    let res_off = em.local_off(res_id)?;
    let ok_ty = em.local_type(res_id)?;
    let err_ty = em.routine.recoverable_error_type(res_id).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            "narrow result missing recoverable error type",
        )
    })?;
    let rec = ctx.layout.recover_layout(Some(ok_ty), err_ty)?;
    let (_, src_layout) = peeled_local_info(ctx, em, arg_id)?;
    if src_layout.size == 16 || rec.ok_layout.size == 16 {
        return emit_narrow_wide(ctx, em, arg_id, res_id, &rec);
    }
    let ValueClass::Int {
        bits: src_bits,
        signed: src_signed,
    } = src_layout.class
    else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            "narrow source is not an integer",
        ));
    };
    let ValueClass::Int {
        bits: dst_bits,
        signed: dst_signed,
    } = rec.ok_layout.class
    else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            "narrow destination ok type is not an integer",
        ));
    };

    emit_load_scalar_peeled(ctx, em, arg_id, T0)?;
    let fail_lbl = em.b.fresh_label("nar_err");
    let done_lbl = em.b.fresh_label("nar_done");

    match (src_signed, dst_signed) {
        (true, true) => {
            if dst_bits < src_bits {
                let (min_v, max_v) = signed_bounds(dst_bits);
                em.b.emit_mov_i64(T1, min_v);
                em.b.b_short("blt", T0, T1, fail_lbl.clone());
                em.b.emit_mov_i64(T1, max_v);
                em.b.b_short("blt", T1, T0, fail_lbl.clone());
            }
        }
        (false, false) => {
            if dst_bits < src_bits {
                em.b.emit_mov_u64(T1, unsigned_max(dst_bits));
                em.b.b_short("bltu", T1, T0, fail_lbl.clone());
            }
        }
        (true, false) => {
            em.b.b_short("blt", T0, ZERO, fail_lbl.clone());
            if dst_bits < 64 {
                em.b.emit_mov_u64(T1, unsigned_max(dst_bits));
                em.b.b_short("bltu", T1, T0, fail_lbl.clone());
            }
        }
        (false, true) => {
            let (_, max_s) = signed_bounds(dst_bits);
            em.b.emit_mov_u64(T1, max_s as u64);
            em.b.b_short("bltu", T1, T0, fail_lbl.clone());
        }
    }

    em.b.emit_mov_u64(T1, 0);
    em.b.store_gpr_to_mem(S0, res_off, T1, 1);
    em.b.store_gpr_to_mem(
        S0,
        res_off + rec.payload_offset as i64,
        T0,
        rec.ok_layout.size,
    );
    em.b.j_label(done_lbl.clone());

    em.b.label(fail_lbl);
    em.b.emit_mov_u64(T1, 1);
    em.b.store_gpr_to_mem(S0, res_off, T1, 1);
    em.b.store_gpr_to_mem(
        S0,
        res_off + rec.payload_offset as i64,
        T0,
        rec.err_layout.size,
    );
    em.b.label(done_lbl);
    Ok(())
}

fn load_f64_arg(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    dst_fp: u8,
) -> BackendResult<()> {
    let bits = emit_load_fp_peeled(ctx, em, local_id, dst_fp)?;
    if bits == 32 {
        em.b.emit2(
            "fcvt.d.s",
            Operand::Reg(rfpr(dst_fp)),
            Operand::Reg(rfpr(dst_fp)),
        );
    }
    Ok(())
}

fn store_res_f64(
    em: &mut RoutineEmitter<'_>,
    res_id: LoweredLocalId,
    src_fp: u8,
) -> BackendResult<()> {
    let off = em.local_off(res_id)?;
    let layout = em.local_layout(res_id)?;
    if matches!(layout.class, ValueClass::Float { bits: 32 }) {
        em.b.emit2(
            "fcvt.s.d",
            Operand::Reg(rfpr(src_fp)),
            Operand::Reg(rfpr(src_fp)),
        );
        em.b.store_fp_to_mem(S0, off, src_fp, 32);
    } else {
        em.b.store_fp_to_mem(S0, off, src_fp, 64);
    }
    Ok(())
}

/// Computes 64-bit popcount of `reg` in-place via SWAR arithmetic. Clobbers `T1`, `T2`.
fn emit_swar_popcount(b: &mut FnBuilder, reg: u8) {
    b.emit_mov_u64(T1, 0x5555_5555_5555_5555);
    b.emit3(
        "srli",
        Operand::Reg(rgpr(T2)),
        Operand::Reg(rgpr(reg)),
        Operand::Imm(1),
    );
    b.emit3(
        "and",
        Operand::Reg(rgpr(T2)),
        Operand::Reg(rgpr(T2)),
        Operand::Reg(rgpr(T1)),
    );
    b.emit3(
        "sub",
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(T2)),
    );

    b.emit_mov_u64(T1, 0x3333_3333_3333_3333);
    b.emit3(
        "srli",
        Operand::Reg(rgpr(T2)),
        Operand::Reg(rgpr(reg)),
        Operand::Imm(2),
    );
    b.emit3(
        "and",
        Operand::Reg(rgpr(T2)),
        Operand::Reg(rgpr(T2)),
        Operand::Reg(rgpr(T1)),
    );
    b.emit3(
        "and",
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(T1)),
    );
    b.emit3(
        "add",
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(T2)),
    );

    b.emit3(
        "srli",
        Operand::Reg(rgpr(T2)),
        Operand::Reg(rgpr(reg)),
        Operand::Imm(4),
    );
    b.emit3(
        "add",
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(T2)),
    );
    b.emit_mov_u64(T1, 0x0f0f_0f0f_0f0f_0f0f);
    b.emit3(
        "and",
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(T1)),
    );

    b.emit_mov_u64(T1, 0x0101_0101_0101_0101);
    b.emit3(
        "mul",
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(T1)),
    );
    b.emit3(
        "srli",
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(reg)),
        Operand::Imm(56),
    );
}

/// Computes 64-bit leading-zero count of `reg` in-place (0 -> 64). Clobbers `T1`.
pub(super) fn emit_soft_clz(b: &mut FnBuilder, reg: u8) {
    let nz_lbl = b.fresh_label("clz_nz");
    let lp_lbl = b.fresh_label("clz_lp");
    let found_lbl = b.fresh_label("clz_fd");
    let done_lbl = b.fresh_label("clz_dn");

    b.b_short("bne", reg, ZERO, nz_lbl.clone());
    b.emit_mov_u64(reg, 64);
    b.j_label(done_lbl.clone());
    b.label(nz_lbl);
    b.emit_mov_u64(T1, 0);
    b.label(lp_lbl.clone());
    b.b_short("blt", reg, ZERO, found_lbl.clone());
    b.emit3(
        "slli",
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(reg)),
        Operand::Imm(1),
    );
    b.emit3(
        "addi",
        Operand::Reg(rgpr(T1)),
        Operand::Reg(rgpr(T1)),
        Operand::Imm(1),
    );
    b.j_label(lp_lbl);
    b.label(found_lbl);
    b.mov_rr(reg, T1);
    b.label(done_lbl);
}

/// Computes 64-bit trailing-zero count of `reg` in-place (0 -> 64). Clobbers `T1`, `T2`.
fn emit_soft_ctz(b: &mut FnBuilder, reg: u8) {
    let nz_lbl = b.fresh_label("ctz_nz");
    let lp_lbl = b.fresh_label("ctz_lp");
    let found_lbl = b.fresh_label("ctz_fd");
    let done_lbl = b.fresh_label("ctz_dn");

    b.b_short("bne", reg, ZERO, nz_lbl.clone());
    b.emit_mov_u64(reg, 64);
    b.j_label(done_lbl.clone());
    b.label(nz_lbl);
    b.emit_mov_u64(T1, 0);
    b.label(lp_lbl.clone());
    b.emit3(
        "andi",
        Operand::Reg(rgpr(T2)),
        Operand::Reg(rgpr(reg)),
        Operand::Imm(1),
    );
    b.b_short("bne", T2, ZERO, found_lbl.clone());
    b.emit3(
        "srli",
        Operand::Reg(rgpr(reg)),
        Operand::Reg(rgpr(reg)),
        Operand::Imm(1),
    );
    b.emit3(
        "addi",
        Operand::Reg(rgpr(T1)),
        Operand::Reg(rgpr(T1)),
        Operand::Imm(1),
    );
    b.j_label(lp_lbl);
    b.label(found_lbl);
    b.mov_rr(reg, T1);
    b.label(done_lbl);
}

fn emit_terminator(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    term: &LoweredTerminator,
) -> BackendResult<()> {
    match term {
        LoweredTerminator::Jump { target } => {
            let lbl = em.block_label(*target);
            em.b.j_label(lbl);
            Ok(())
        }
        LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        } => {
            emit_load_scalar_peeled(ctx, em, *condition, T0)?;
            let then_lbl = em.block_label(*then_block);
            let else_lbl = em.block_label(*else_block);
            em.b.b_far("bne", T0, ZERO, then_lbl);
            em.b.j_label(else_lbl);
            Ok(())
        }
        LoweredTerminator::Switch {
            scrutinee,
            cases,
            default,
        } => emit_switch(ctx, em, *scrutinee, cases, *default),
        LoweredTerminator::Return { value } => {
            let epilogue = em.b.epilogue_label.clone();
            let ret_is_bor = em
                .routine
                .signature
                .and_then(|s| ctx.layout.resolve_type_id(s).ok())
                .and_then(|s| match ctx.workspace.type_table().get(s) {
                    Some(LoweredType::Routine(sig)) => sig.return_type,
                    _ => None,
                })
                .map(|rt| ctx.is_borrowed_type(rt))
                .transpose()?
                .unwrap_or(false);
            if let Some(rec) = em.frame.abi.recover_layout.clone() {
                em.b.emit_mov_u64(T0, 0);
                em.b.store_gpr_to_mem(S1, 0, T0, 1);
                if let Some(val_id) = value {
                    if rec.ok_layout.size > 0 {
                        em.b.emit_base_addr(T1, S1, rec.payload_offset as i64);
                        emit_copy_local_to_addr(
                            ctx,
                            em,
                            *val_id,
                            T1,
                            ret_is_bor,
                            rec.ok_layout.size,
                        )?;
                    }
                }
                em.b.j_label(epilogue);
                return Ok(());
            }
            match em.frame.abi.return_loc {
                ReturnLoc::Void => {}
                ReturnLoc::GprRax => {
                    if let Some(val_id) = value {
                        if ret_is_bor {
                            let val_off = em.local_off(*val_id)?;
                            em.b.load_u64_from_mem(A0, S0, val_off);
                        } else {
                            emit_load_scalar_peeled(ctx, em, *val_id, A0)?;
                        }
                    } else {
                        em.b.emit_mov_u64(A0, 0);
                    }
                }
                ReturnLoc::Xmm0 => {
                    if let Some(val_id) = value {
                        emit_load_fp_peeled(ctx, em, *val_id, FA0)?;
                    }
                }
                ReturnLoc::Sret => {
                    if let Some(val_id) = value {
                        let size = em.frame.abi.return_layout.size;
                        emit_copy_local_to_addr(ctx, em, *val_id, S1, false, size)?;
                    }
                }
            }
            em.b.j_label(epilogue);
            Ok(())
        }
        LoweredTerminator::Report { value } => {
            let epilogue = em.b.epilogue_label.clone();
            let rec = em.frame.abi.recover_layout.clone().ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "Report terminator in non-recoverable routine",
                )
            })?;
            let err_is_bor = em
                .routine
                .signature
                .and_then(|s| ctx.layout.resolve_type_id(s).ok())
                .and_then(|s| match ctx.workspace.type_table().get(s) {
                    Some(LoweredType::Routine(sig)) => sig.error_type,
                    _ => None,
                })
                .map(|et| ctx.is_borrowed_type(et))
                .transpose()?
                .unwrap_or(false);
            em.b.emit_mov_u64(T0, 1);
            em.b.store_gpr_to_mem(S1, 0, T0, 1);
            if let Some(val_id) = value {
                if rec.err_layout.size > 0 {
                    em.b.emit_base_addr(T1, S1, rec.payload_offset as i64);
                    emit_copy_local_to_addr(ctx, em, *val_id, T1, err_is_bor, rec.err_layout.size)?;
                }
            }
            em.b.j_label(epilogue);
            Ok(())
        }
        LoweredTerminator::Panic { .. } | LoweredTerminator::Unreachable => {
            em.b.emit_trap();
            Ok(())
        }
    }
}

fn emit_switch(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    scrutinee: LoweredLocalId,
    cases: &[(LoweredSwitchCase, LoweredBlockId)],
    default: Option<LoweredBlockId>,
) -> BackendResult<()> {
    if cases.is_empty() {
        if let Some(def_blk) = default {
            let def_lbl = em.block_label(def_blk);
            em.b.j_label(def_lbl);
        } else {
            em.b.emit_trap();
        }
        return Ok(());
    }

    let is_entry = cases
        .iter()
        .any(|(c, _)| matches!(c, LoweredSwitchCase::EntryVariant { .. }));

    if is_entry {
        let val_ty = emit_load_value_addr(ctx, em, scrutinee, T1)?;
        let ent = ctx.layout.entry_layout(val_ty)?;
        em.b.load_u64_from_mem(T0, T1, ent.tag_offset as i64);

        let mut bind_stubs = Vec::new();
        for (case, target) in cases {
            let LoweredSwitchCase::EntryVariant {
                variant,
                payload_binding,
            } = case
            else {
                continue;
            };
            let v = ent.variant(variant).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("switch references unknown entry variant '{variant}'"),
                )
            })?;
            em.b.emit_mov_i64(T2, v.tag);
            if let Some(bind_local) = payload_binding {
                let stub_lbl = em.b.fresh_label("sw_bind");
                em.b.b_far("beq", T0, T2, stub_lbl.clone());
                bind_stubs.push((
                    stub_lbl,
                    *bind_local,
                    v.payload_offset,
                    v.payload_layout,
                    *target,
                ));
            } else {
                let target_lbl = em.block_label(*target);
                em.b.b_far("beq", T0, T2, target_lbl);
            }
        }
        if let Some(def_blk) = default {
            let def_lbl = em.block_label(def_blk);
            em.b.j_label(def_lbl);
        } else {
            em.b.emit_trap();
        }
        for (stub_lbl, bind_local, payload_off, payload_layout, target) in bind_stubs {
            em.b.label(stub_lbl);
            if let Some(pl) = payload_layout {
                if pl.size > 0 {
                    let dst_off = em.local_off(bind_local)?;
                    em.b.emit_base_addr(T2, T1, payload_off as i64);
                    em.b.emit_frame_addr(T1, dst_off);
                    em.b.emit_copy_bytes(T1, T2, pl.size);
                }
            }
            let target_lbl = em.block_label(target);
            em.b.j_label(target_lbl);
        }
        return Ok(());
    }

    emit_load_scalar_peeled(ctx, em, scrutinee, T0)?;
    for (case, target) in cases {
        let LoweredSwitchCase::Int(val) = case else {
            continue;
        };
        em.b.emit_mov_i64(T1, *val);
        let target_lbl = em.block_label(*target);
        em.b.b_far("beq", T0, T1, target_lbl);
    }
    if let Some(def_blk) = default {
        let def_lbl = em.block_label(def_blk);
        em.b.j_label(def_lbl);
    } else {
        em.b.emit_trap();
    }
    Ok(())
}

/// Emits queued comparison helpers `(lhs_ptr: a0, rhs_ptr: a1) -> i64 in a0 (-1, 0, 1, 2=unordered)`.
pub fn emit_all_cmp_helpers(ctx: &mut ModuleContext<'_>) -> BackendResult<()> {
    let mut idx = 0;
    while idx < ctx.pending_cmp_types.len() {
        let type_id = ctx.pending_cmp_types[idx];
        idx += 1;
        let func = emit_cmp_type_helper(ctx, type_id)?;
        ctx.text.functions.push(func);
    }
    Ok(())
}

fn emit_cmp_type_helper(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
) -> BackendResult<Function> {
    let fn_name = ModuleContext::cmp_type_symbol(type_id);
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let ty = ctx.workspace.type_table().get(resolved).cloned();

    let frame_size = match ty {
        Some(LoweredType::Array { size: Some(_), .. }) => 16u64,
        _ => 0u64,
    };
    let mut b = FnBuilder::new(fn_name.clone());
    b.emit_prologue(frame_size);
    b.mov_rr(S1, A0);
    b.mov_rr(S2, A1);
    let epilogue = b.epilogue_label.clone();

    match ty {
        Some(LoweredType::Record { .. }) => {
            let rec = ctx.layout.record_layout(type_id)?;
            for field in &rec.fields {
                emit_cmp_at_offset(ctx, &mut b, field.type_id, field.offset as i64, &epilogue)?;
            }
            b.emit_mov_u64(A0, 0);
        }
        Some(LoweredType::Entry { .. }) => {
            let ent = ctx.layout.entry_layout(type_id)?;
            let monotonic = ent
                .variants
                .iter()
                .enumerate()
                .all(|(i, v)| v.tag == i as i64);
            b.load_u64_from_mem(T0, S1, ent.tag_offset as i64);
            b.load_u64_from_mem(T1, S2, ent.tag_offset as i64);
            let same_lbl = b.fresh_label("ecmp_same");
            b.b_far("beq", T0, T1, same_lbl.clone());
            if monotonic {
                emit_cmp_ne_result(&mut b, T0, T1, true);
                b.j_label(epilogue.clone());
            } else {
                let emit_rank = |b: &mut FnBuilder, src_reg: u8, dst_reg: u8| {
                    let done = b.fresh_label("erank_d");
                    b.emit_mov_u64(dst_reg, 0);
                    for (idx, v) in ent.variants.iter().enumerate() {
                        let next = b.fresh_label("erank_n");
                        b.emit_mov_i64(A0, v.tag);
                        b.b_short("bne", src_reg, A0, next.clone());
                        b.emit_mov_u64(dst_reg, idx as u64);
                        b.j_label(done.clone());
                        b.label(next);
                    }
                    b.label(done);
                };
                emit_rank(&mut b, T0, T2);
                emit_rank(&mut b, T1, T3);
                emit_cmp_ne_result(&mut b, T2, T3, false);
                b.j_label(epilogue.clone());
            }
            b.label(same_lbl);
            for v in &ent.variants {
                let Some(pay_ty) = v.payload_type else {
                    continue;
                };
                let next_lbl = b.fresh_label("ecmp_next");
                b.emit_mov_i64(T2, v.tag);
                b.b_far("bne", T0, T2, next_lbl.clone());
                emit_cmp_at_offset(ctx, &mut b, pay_ty, v.payload_offset as i64, &epilogue)?;
                b.emit_mov_u64(A0, 0);
                b.j_label(epilogue.clone());
                b.label(next_lbl);
            }
            b.emit_mov_u64(A0, 0);
        }
        Some(LoweredType::Optional { inner }) => {
            let shell = ctx.layout.shell_layout(resolved)?;
            emit_cmp_shell(
                ctx,
                &mut b,
                Some(inner),
                shell.payload_offset as i64,
                &epilogue,
            )?;
        }
        Some(LoweredType::Error { inner }) => {
            let shell = ctx.layout.shell_layout(resolved)?;
            emit_cmp_shell(ctx, &mut b, inner, shell.payload_offset as i64, &epilogue)?;
        }
        Some(LoweredType::Array {
            element_type,
            size: Some(len),
        }) => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            if len == 0 || elem_layout.is_zero_sized() {
                b.emit_mov_u64(A0, 0);
            } else {
                let elem_stride = elem_layout.stride();
                let elem_cmp = ctx.queue_cmp_type(element_type)?;
                let loop_lbl = b.fresh_label("acmp_lp");
                let done_eq_lbl = b.fresh_label("acmp_eq");
                let idx_off = -(RV64_CALLEE_SAVED_BYTES as i64) - 8;

                b.emit_mov_u64(T0, 0);
                b.store_gpr_to_mem(S0, idx_off, T0, 8);
                b.label(loop_lbl.clone());
                b.load_u64_from_mem(T0, S0, idx_off);
                b.emit_mov_u64(T1, len as u64);
                b.b_far("bgeu", T0, T1, done_eq_lbl.clone());
                b.emit_mov_u64(T2, elem_stride);
                b.emit3(
                    "mul",
                    Operand::Reg(rgpr(T2)),
                    Operand::Reg(rgpr(T0)),
                    Operand::Reg(rgpr(T2)),
                );
                b.emit3(
                    "add",
                    Operand::Reg(rgpr(A0)),
                    Operand::Reg(rgpr(S1)),
                    Operand::Reg(rgpr(T2)),
                );
                b.emit3(
                    "add",
                    Operand::Reg(rgpr(A1)),
                    Operand::Reg(rgpr(S2)),
                    Operand::Reg(rgpr(T2)),
                );
                b.call_sym(elem_cmp);
                b.b_far("bne", A0, ZERO, epilogue.clone());
                b.load_u64_from_mem(T0, S0, idx_off);
                b.emit3(
                    "addi",
                    Operand::Reg(rgpr(T0)),
                    Operand::Reg(rgpr(T0)),
                    Operand::Imm(1),
                );
                b.store_gpr_to_mem(S0, idx_off, T0, 8);
                b.j_label(loop_lbl);
                b.label(done_eq_lbl);
                b.emit_mov_u64(A0, 0);
            }
        }
        Some(LoweredType::Routine(_)) => {
            b.load_u64_from_mem(T0, S1, 0);
            b.load_u64_from_mem(T1, S2, 0);
            let eq_fn = b.fresh_label("rcmp_fn");
            b.b_short("beq", T0, T1, eq_fn.clone());
            emit_cmp_ne_result(&mut b, T0, T1, false);
            b.j_label(epilogue.clone());
            b.label(eq_fn);
            b.load_u64_from_mem(T0, S1, 8);
            b.load_u64_from_mem(T1, S2, 8);
            let eq_env = b.fresh_label("rcmp_env");
            b.b_short("beq", T0, T1, eq_env.clone());
            emit_cmp_ne_result(&mut b, T0, T1, false);
            b.j_label(epilogue.clone());
            b.label(eq_env);
            b.emit_mov_u64(A0, 0);
        }
        Some(LoweredType::Borrowed { inner, .. })
        | Some(LoweredType::Pointer {
            target: inner,
            raw: false,
            weak: false,
            ..
        }) => {
            let child_sym = ctx.queue_cmp_type(inner)?;
            b.load_u64_from_mem(A0, S1, 0);
            b.load_u64_from_mem(A1, S2, 0);
            b.call_sym(child_sym);
        }
        Some(LoweredType::Pointer { .. }) | Some(LoweredType::Builtin(_)) => {
            emit_cmp_scalar_at_offset(ctx, &mut b, resolved, 0, &epilogue)?;
            b.emit_mov_u64(A0, 0);
        }
        other => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("unsupported comparator type {other:?} on riscv64"),
            ));
        }
    }

    b.emit_epilogue(frame_size);
    Ok(make_asma_function(fn_name, false, b.items))
}

fn emit_cmp_shell(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    inner: Option<LoweredTypeId>,
    payload_offset: i64,
    epilogue: &str,
) -> BackendResult<()> {
    b.load_u8_from_mem(T0, S1, 0);
    b.load_u8_from_mem(T1, S2, 0);
    let same_lbl = b.fresh_label("scmp_same");
    b.b_short("beq", T0, T1, same_lbl.clone());
    // Some/Err (tag 1) orders before Nil (tag 0): lhs > rhs yields -1, lhs < rhs yields +1.
    let rhs_some = b.fresh_label("scmp_gt");
    b.b_short("bltu", T0, T1, rhs_some.clone());
    b.emit_mov_i64(A0, -1);
    b.j_label(epilogue);
    b.label(rhs_some);
    b.emit_mov_u64(A0, 1);
    b.j_label(epilogue);
    b.label(same_lbl);
    if let Some(inner_ty) = inner {
        let zero_lbl = b.fresh_label("scmp_zero");
        b.b_far("beq", T0, ZERO, zero_lbl.clone());
        emit_cmp_at_offset(ctx, b, inner_ty, payload_offset, epilogue)?;
        b.label(zero_lbl);
    }
    b.emit_mov_u64(A0, 0);
    Ok(())
}

fn emit_cmp_scalar_at_offset(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    resolved_ty: LoweredTypeId,
    offset: i64,
    epilogue: &str,
) -> BackendResult<()> {
    let layout = ctx.layout.layout_of(resolved_ty)?;
    if layout.is_zero_sized() {
        return Ok(());
    }
    let ty = ctx.workspace.type_table().get(resolved_ty).cloned();
    match layout.class {
        ValueClass::Int { signed, .. } => {
            b.load_from_mem(T0, S1, offset, layout);
            b.load_from_mem(T1, S2, offset, layout);
            let eq_lbl = b.fresh_label("fcmp_eq");
            b.b_short("beq", T0, T1, eq_lbl.clone());
            emit_cmp_ne_result(b, T0, T1, signed);
            b.j_label(epilogue);
            b.label(eq_lbl);
        }
        ValueClass::Bool | ValueClass::Char | ValueClass::Ptr => {
            b.load_from_mem(T0, S1, offset, layout);
            b.load_from_mem(T1, S2, offset, layout);
            let eq_lbl = b.fresh_label("fcmp_eq");
            b.b_short("beq", T0, T1, eq_lbl.clone());
            emit_cmp_ne_result(b, T0, T1, false);
            b.j_label(epilogue);
            b.label(eq_lbl);
        }
        ValueClass::Float { bits } => {
            b.load_fp_from_mem(FT0, S1, offset, bits);
            b.load_fp_from_mem(FT1, S2, offset, bits);
            let sfx = if bits == 32 { "s" } else { "d" };
            let eq_op = format!("feq.{sfx}");
            let lt_op = format!("flt.{sfx}");
            let eq_lbl = b.fresh_label("flcmp_eq");
            let lt_lbl = b.fresh_label("flcmp_lt");
            let ord_lbl = b.fresh_label("flcmp_ord");

            // NaN check: both operands must equal themselves.
            b.emit3(
                &eq_op,
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rfpr(FT0)),
                Operand::Reg(rfpr(FT0)),
            );
            b.emit3(
                &eq_op,
                Operand::Reg(rgpr(T4)),
                Operand::Reg(rfpr(FT1)),
                Operand::Reg(rfpr(FT1)),
            );
            b.emit3(
                "and",
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rgpr(T4)),
            );
            b.b_short("bne", T3, ZERO, ord_lbl.clone());
            b.emit_mov_u64(A0, 2);
            b.j_label(epilogue);
            b.label(ord_lbl);

            b.emit3(
                &eq_op,
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rfpr(FT0)),
                Operand::Reg(rfpr(FT1)),
            );
            b.b_short("bne", T3, ZERO, eq_lbl.clone());
            b.emit3(
                &lt_op,
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rfpr(FT0)),
                Operand::Reg(rfpr(FT1)),
            );
            b.b_short("bne", T3, ZERO, lt_lbl.clone());
            b.emit_mov_u64(A0, 1);
            b.j_label(epilogue);
            b.label(lt_lbl);
            b.emit_mov_i64(A0, -1);
            b.j_label(epilogue);
            b.label(eq_lbl);
        }
        ValueClass::Void => {}
        ValueClass::Aggregate if wide::signedness(ty.as_ref()).is_some() => {
            b.load_u64_from_mem(A0, S1, offset);
            b.load_u64_from_mem(A1, S1, offset + 8);
            b.load_u64_from_mem(A2, S2, offset);
            b.load_u64_from_mem(A3, S2, offset + 8);
            let signed = wide::signedness(ty.as_ref()) == Some(true);
            b.emit_mov_u64(A4, u64::from(signed));
            ctx.call_support(b, wide::COMPARE);
            b.b_far("bne", A0, ZERO, epilogue);
        }
        ValueClass::Aggregate => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!(
                    "unexpected aggregate scalar comparator for {:?}",
                    resolved_ty
                ),
            ));
        }
    }
    Ok(())
}

fn emit_cmp_at_offset(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    ty: LoweredTypeId,
    offset: i64,
    epilogue: &str,
) -> BackendResult<()> {
    let layout = ctx.layout.layout_of(ty)?;
    if layout.is_zero_sized() {
        return Ok(());
    }
    let resolved = ctx.layout.resolve_type_id(ty)?;
    match ctx.workspace.type_table().get(resolved).cloned() {
        Some(LoweredType::Borrowed { inner, .. })
        | Some(LoweredType::Pointer {
            target: inner,
            raw: false,
            weak: false,
            ..
        }) => {
            let child_sym = ctx.queue_cmp_type(inner)?;
            b.load_u64_from_mem(A0, S1, offset);
            b.load_u64_from_mem(A1, S2, offset);
            b.call_sym(child_sym);
            let eq_lbl = b.fresh_label("pcmp_eq");
            b.b_short("beq", A0, ZERO, eq_lbl.clone());
            b.j_label(epilogue);
            b.label(eq_lbl);
            Ok(())
        }
        Some(LoweredType::Builtin(_)) | Some(LoweredType::Pointer { .. }) => {
            emit_cmp_scalar_at_offset(ctx, b, resolved, offset, epilogue)
        }
        _ => {
            let helper = ctx.queue_cmp_type(ty)?;
            b.emit_base_addr(A0, S1, offset);
            b.emit_base_addr(A1, S2, offset);
            b.call_sym(helper);
            let eq_lbl = b.fresh_label("acmp_eq");
            b.b_short("beq", A0, ZERO, eq_lbl.clone());
            b.j_label(epilogue);
            b.label(eq_lbl);
            Ok(())
        }
    }
}

/// Given `lhs != rhs`, sets `A0 = -1` if `lhs < rhs`, else `A0 = 1`.
fn emit_cmp_ne_result(b: &mut FnBuilder, lhs: u8, rhs: u8, signed: bool) {
    let lt_op = if signed { "blt" } else { "bltu" };
    let lt_lbl = b.fresh_label("cne_lt");
    let done_lbl = b.fresh_label("cne_dn");
    b.b_short(lt_op, lhs, rhs, lt_lbl.clone());
    b.emit_mov_u64(A0, 1);
    b.j_label(done_lbl.clone());
    b.label(lt_lbl);
    b.emit_mov_i64(A0, -1);
    b.label(done_lbl);
}

fn signed_min(bits: u16) -> i64 {
    match bits {
        8 => i8::MIN as i64,
        16 => i16::MIN as i64,
        32 => i32::MIN as i64,
        _ => i64::MIN,
    }
}

fn signed_bounds(bits: u16) -> (i64, i64) {
    match bits {
        8 => (i8::MIN as i64, i8::MAX as i64),
        16 => (i16::MIN as i64, i16::MAX as i64),
        32 => (i32::MIN as i64, i32::MAX as i64),
        _ => (i64::MIN, i64::MAX),
    }
}

fn unsigned_max(bits: u16) -> u64 {
    match bits {
        8 => u8::MAX as u64,
        16 => u16::MAX as u64,
        32 => u32::MAX as u64,
        _ => u64::MAX,
    }
}
