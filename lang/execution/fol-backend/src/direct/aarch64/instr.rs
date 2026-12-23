//! MIR instruction, terminator, intrinsic, and pure-hook codegen for the direct AArch64 backend.

use super::emit::{
    rd, rfp, rs, rw, rx, FloatCmpOp, FnBuilder, AAPCS_GPR_ARGS, X0, X1, X10, X11, X12, X19, X20,
    X29, X8, X9,
};
use super::{make_asma_function, ModuleContext};
use crate::direct::layout::{align_up, FrameLayout, ParamLoc, ReturnLoc, TypeLayout, ValueClass};
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::{CondCode, Function, Operand, ShiftKind};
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
        em.b.mov_rr(X19, X8);
    }
    if em.frame.frame_size > 0 {
        em.b.emit_frame_addr(X10, -((16 + em.frame.frame_size) as i64));
        em.b.emit_zero_bytes(X10, em.frame.frame_size);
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
                let reg = AAPCS_GPR_ARGS[gpr_idx as usize];
                if param.by_ptr {
                    em.b.emit_frame_addr(X10, local_off);
                    em.b.emit_copy_bytes(X10, reg, param.layout.size);
                } else {
                    em.b.store_gpr_to_mem(X29, local_off, reg, param.layout.size);
                }
            }
            ParamLoc::RegXmm(fp_idx) => {
                let bits = match param.layout.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                em.b.store_fp_to_mem(X29, local_off, fp_idx, bits);
            }
            ParamLoc::StackArg(in_fp_off) => {
                if param.by_ptr {
                    em.b.load_u64_from_mem(X11, X29, in_fp_off);
                    em.b.emit_frame_addr(X10, local_off);
                    em.b.emit_copy_bytes(X10, X11, param.layout.size);
                } else if let ValueClass::Float { bits } = param.layout.class {
                    em.b.load_fp_from_mem(16, X29, in_fp_off, bits);
                    em.b.store_fp_to_mem(X29, local_off, 16, bits);
                } else {
                    em.b.load_u64_from_mem(X9, X29, in_fp_off);
                    em.b.store_gpr_to_mem(X29, local_off, X9, param.layout.size);
                }
            }
        }
    }

    if let Some(first_blk) = routine.blocks.iter().next() {
        if first_blk.id != routine.entry_block {
            let entry_lbl = em.block_label(routine.entry_block);
            em.b.b_label(entry_lbl);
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
            em.b.b_label(epilogue);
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
        em.b.load_u64_from_mem(dst_reg, X29, off);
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

/// Loads a scalar local's canonical 64-bit value into `dst_reg`. Clobbers `X11`.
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
    let _ = emit_load_value_addr(ctx, em, local_id, X11)?;
    em.b.load_from_mem(dst_reg, X11, 0, layout);
    Ok(layout)
}

/// Loads a float local into `dst_fp`, returning its bit width (32 or 64). Clobbers `X11`.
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
    let _ = emit_load_value_addr(ctx, em, local_id, X11)?;
    em.b.load_fp_from_mem(dst_fp, X11, 0, bits);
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
        em.b.load_u64_from_mem(X9, X29, src_off);
        em.b.store_gpr_to_mem(dst_addr_reg, 0, X9, 8);
    } else {
        let _ = emit_load_value_addr(ctx, em, src_local, X11)?;
        em.b.emit_copy_bytes(dst_addr_reg, X11, dst_size);
    }
    Ok(())
}

/// Resolves `base + path` into `dst_reg` (must not be `X9` or `X11`), returning the leaf type.
fn emit_resolve_place_addr(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    base: LoweredLocalId,
    path: &[LoweredPlaceProj],
    dst_reg: u8,
    proven_safe: bool,
) -> BackendResult<LoweredTypeId> {
    debug_assert_ne!(dst_reg, X9);
    debug_assert_ne!(dst_reg, X11);
    let mut cur_ty = emit_load_value_addr(ctx, em, base, dst_reg)?;
    for step in path {
        let cur_peeled = ctx.peel_borrowed_preserve_named(cur_ty);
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
                            format!("unsupported indexed place type {other:?} on aarch64"),
                        ));
                    }
                };
                emit_load_scalar_peeled(ctx, em, *idx_local, X9)?;
                if !proven_safe {
                    emit_bounds_check(&mut em.b, X9, arr_len);
                }
                let elem_stride = ctx.layout.layout_of(elem_ty)?.stride();
                em.b.emit_mov_u64(X11, elem_stride);
                em.b.emit4(
                    "madd",
                    Operand::Reg(rx(dst_reg)),
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X11)),
                    Operand::Reg(rx(dst_reg)),
                );
                cur_ty = elem_ty;
            }
        }
    }
    Ok(cur_ty)
}

fn emit_bounds_check(b: &mut FnBuilder, idx_reg: u8, len: u64) {
    let ok_lbl = b.fresh_label("bnd_ok");
    b.emit_mov_u64(X11, len);
    b.emit2("cmp", Operand::Reg(rx(idx_reg)), Operand::Reg(rx(X11)));
    b.b_cond(CondCode::Cc, ok_lbl.clone());
    b.emit_trap();
    b.label(ok_lbl);
}

fn emit_instruction(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
) -> BackendResult<()> {
    let proven_safe = em.routine.proven_safe_instrs.contains(&instr.id);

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
                LoweredOperand::Int(v) => {
                    em.b.emit_mov_i64(X9, *v as i64);
                    em.b.store_gpr_to_mem(X29, res_off, X9, layout.size);
                }
                LoweredOperand::UInt(v) => {
                    em.b.emit_mov_u64(X9, *v as u64);
                    em.b.store_gpr_to_mem(X29, res_off, X9, layout.size);
                }
                LoweredOperand::Bool(v) => {
                    em.b.emit_mov_u64(X9, u64::from(*v));
                    em.b.store_gpr_to_mem(X29, res_off, X9, 1);
                }
                LoweredOperand::Char(c) => {
                    em.b.emit_mov_u64(X9, *c as u64);
                    em.b.store_gpr_to_mem(X29, res_off, X9, 4);
                }
                LoweredOperand::Float(bits) => match layout.class {
                    ValueClass::Float { bits: 32 } => {
                        let f32_bits = (f64::from_bits(*bits) as f32).to_bits();
                        let sym = ctx.intern_u32(f32_bits);
                        em.b.emit_adrp_sym(X9, sym);
                        em.b.load_fp_from_mem(16, X9, 0, 32);
                        em.b.store_fp_to_mem(X29, res_off, 16, 32);
                    }
                    _ => {
                        let sym = ctx.intern_u64(*bits);
                        em.b.emit_adrp_sym(X9, sym);
                        em.b.load_fp_from_mem(16, X9, 0, 64);
                        em.b.store_fp_to_mem(X29, res_off, 16, 64);
                    }
                },
                LoweredOperand::Nil => {
                    em.b.emit_frame_addr(X10, res_off);
                    em.b.emit_zero_bytes(X10, layout.size);
                }
                LoweredOperand::Local(src) => {
                    if em.routine.recoverable_error_type(*src).is_some()
                        || em.routine.recoverable_error_type(res_id).is_some()
                    {
                        let src_off = em.local_off(*src)?;
                        em.b.emit_frame_addr(X10, res_off);
                        em.b.emit_frame_addr(X11, src_off);
                        em.b.emit_copy_bytes(X10, X11, layout.size);
                    } else {
                        let res_is_bor = ctx.is_borrowed_type(em.local_type(res_id)?)?;
                        em.b.emit_frame_addr(X10, res_off);
                        emit_copy_local_to_addr(ctx, em, *src, X10, res_is_bor, layout.size)?;
                    }
                }
                LoweredOperand::Global(gid) => {
                    em.b.emit_frame_addr(X10, res_off);
                    em.b.emit_adrp_sym(X11, ModuleContext::global_symbol(*gid));
                    em.b.emit_copy_bytes(X10, X11, layout.size);
                }
                LoweredOperand::Str(_) => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        "string constants are unsupported on aarch64",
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
            em.b.emit_frame_addr(X10, res_off);
            em.b.emit_adrp_sym(X11, ModuleContext::global_symbol(*global));
            em.b.emit_copy_bytes(X10, X11, layout.size);
            Ok(())
        }
        LoweredInstrKind::StoreGlobal { global, value } => {
            let g_ty = ctx.global(*global)?.type_id;
            let layout = ctx.layout.layout_of(g_ty)?;
            em.b.emit_adrp_sym(X10, ModuleContext::global_symbol(*global));
            emit_copy_local_to_addr(ctx, em, *value, X10, false, layout.size)?;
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
                em.b.emit_frame_addr(X10, res_off);
                em.b.emit_frame_addr(X11, src_off);
                em.b.emit_copy_bytes(X10, X11, layout.size);
                return Ok(());
            }
            let res_is_bor = ctx.is_borrowed_type(em.local_type(res_id)?)?;
            em.b.emit_frame_addr(X10, res_off);
            emit_copy_local_to_addr(ctx, em, *local, X10, res_is_bor, layout.size)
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
                em.b.emit_frame_addr(X10, dst_off);
                em.b.emit_frame_addr(X11, src_off);
                em.b.emit_copy_bytes(X10, X11, layout.size);
                return Ok(());
            }
            let dst_ty = em.local_type(*local)?;
            let src_ty = em.local_type(*value)?;
            let dst_is_mut_bor = ctx.is_mut_borrowed_type(dst_ty)?;
            let src_is_bor = ctx.is_borrowed_type(src_ty)?;
            if dst_is_mut_bor && !src_is_bor {
                let inner_ty = ctx.peel_borrowed(dst_ty)?;
                let inner_layout = ctx.layout.layout_of(inner_ty)?;
                em.b.load_u64_from_mem(X10, X29, dst_off);
                return emit_copy_local_to_addr(ctx, em, *value, X10, false, inner_layout.size);
            }
            let dst_is_bor = ctx.is_borrowed_type(dst_ty)?;
            em.b.emit_frame_addr(X10, dst_off);
            emit_copy_local_to_addr(ctx, em, *value, X10, dst_is_bor, layout.size)
        }
        LoweredInstrKind::DropLocal { .. } | LoweredInstrKind::GiveBackBorrow { .. } => Ok(()),
        LoweredInstrKind::CheckRecoverable { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let op_off = em.local_off(*operand)?;
            let res_off = em.local_off(res_id)?;
            em.b.load_u8_from_mem(X9, X29, op_off);
            em.b.emit2("cmp", Operand::Reg(rw(X9)), Operand::Imm(0));
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Ne));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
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
            em.b.load_u8_from_mem(X9, X29, op_off);
            em.b.cbz(X9, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                if rec.ok_layout.size > 0 {
                    em.b.emit_frame_addr(X10, res_off);
                    em.b.emit_frame_addr(X11, op_off + rec.payload_offset as i64);
                    em.b.emit_copy_bytes(X10, X11, rec.ok_layout.size);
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
            em.b.load_u8_from_mem(X9, X29, op_off);
            em.b.cbnz(X9, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                if rec.err_layout.size > 0 {
                    em.b.emit_frame_addr(X10, res_off);
                    em.b.emit_frame_addr(X11, op_off + rec.payload_offset as i64);
                    em.b.emit_copy_bytes(X10, X11, rec.err_layout.size);
                }
            }
            Ok(())
        }
        LoweredInstrKind::OptionalHasValue { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            let _ = emit_load_value_addr(ctx, em, *operand, X10)?;
            em.b.load_u8_from_mem(X9, X10, 0);
            em.b.emit2("cmp", Operand::Reg(rw(X9)), Operand::Imm(0));
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Ne));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        LoweredInstrKind::UnwrapShell { operand } => {
            let op_ty = em.local_type(*operand)?;
            let peeled_ty = emit_load_value_addr(ctx, em, *operand, X10)?;
            let resolved_shell = ctx.layout.resolve_type_id(peeled_ty)?;
            let shell = ctx.layout.shell_layout(resolved_shell)?;
            let ok_lbl = em.b.fresh_label("unw_sh_ok");
            em.b.load_u8_from_mem(X9, X10, 0);
            em.b.cbnz(X9, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                if ctx.is_borrowed_type(op_ty)? && ctx.is_borrowed_type(res_ty)? {
                    em.b.emit_base_addr(X9, X10, shell.payload_offset as i64);
                    em.b.store_gpr_to_mem(X29, res_off, X9, 8);
                } else if res_layout.size > 0 {
                    em.b.emit_base_addr(X11, X10, shell.payload_offset as i64);
                    em.b.emit_frame_addr(X10, res_off);
                    em.b.emit_copy_bytes(X10, X11, res_layout.size);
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
            em.b.emit_frame_addr(X10, res_off);
            em.b.emit_zero_bytes(X10, shell.size);
            if let Some(val_id) = value {
                em.b.emit_mov_u64(X9, 1);
                em.b.store_gpr_to_mem(X29, res_off, X9, 1);
                if let Some(pl) = shell.payload_layout {
                    if pl.size > 0 {
                        em.b.emit_frame_addr(X10, res_off + shell.payload_offset as i64);
                        emit_copy_local_to_addr(ctx, em, *val_id, X10, false, pl.size)?;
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
            em.b.emit_frame_addr(X10, res_off);
            em.b.emit_zero_bytes(X10, rec.size);
            for (fname, val_id) in fields {
                let field = rec.field(fname).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("record missing field '{fname}'"),
                    )
                })?;
                if field.layout.size > 0 {
                    let is_bor = ctx.is_borrowed_type(field.type_id)?;
                    em.b.emit_frame_addr(X10, res_off + field.offset as i64);
                    emit_copy_local_to_addr(ctx, em, *val_id, X10, is_bor, field.layout.size)?;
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
            em.b.emit_frame_addr(X10, res_off);
            em.b.emit_zero_bytes(X10, ent.size);
            em.b.emit_mov_i64(X9, v.discriminant);
            em.b.store_gpr_to_mem(X29, res_off + ent.tag_offset as i64, X9, 8);
            if let (Some(val_id), Some(pl)) = (payload, v.payload_layout) {
                if pl.size > 0 {
                    em.b.emit_frame_addr(X10, res_off + v.payload_offset as i64);
                    emit_copy_local_to_addr(ctx, em, *val_id, X10, false, pl.size)?;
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
                        "ConstructLinear requires sized array on aarch64",
                    ));
                }
            };
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            let stride = elem_layout.stride();
            em.b.emit_frame_addr(X10, res_off);
            em.b.emit_zero_bytes(X10, arr_layout.size);
            for (idx, elem_id) in elements.iter().enumerate() {
                if elem_layout.size > 0 {
                    em.b.emit_frame_addr(X10, res_off + (idx as u64 * stride) as i64);
                    emit_copy_local_to_addr(ctx, em, *elem_id, X10, false, elem_layout.size)?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::FieldAccess { base, field } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let val_ty = emit_load_value_addr(ctx, em, *base, X10)?;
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
                em.b.emit_base_addr(X9, X10, f.offset as i64);
                em.b.store_gpr_to_mem(X29, res_off, X9, 8);
            } else if f.layout.size > 0 {
                em.b.emit_base_addr(X11, X10, f.offset as i64);
                em.b.emit_frame_addr(X10, res_off);
                em.b.emit_copy_bytes(X10, X11, f.layout.size);
            }
            Ok(())
        }
        LoweredInstrKind::StoreField {
            base,
            path,
            field,
            value,
        } => {
            let cur_ty = emit_resolve_place_addr(ctx, em, *base, path, X10, proven_safe)?;
            let rec = ctx
                .layout
                .record_layout(ctx.peel_borrowed_preserve_named(cur_ty))?;
            let f = rec.field(field).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("StoreField missing field '{field}'"),
                )
            })?;
            em.b.emit_base_addr(X10, X10, f.offset as i64);
            let is_bor = ctx.is_borrowed_type(f.type_id)?;
            emit_copy_local_to_addr(ctx, em, *value, X10, is_bor, f.layout.size)
        }
        LoweredInstrKind::IndexAccess { container, index } => {
            let val_ty = emit_load_value_addr(ctx, em, *container, X10)?;
            let resolved = ctx.layout.resolve_type_id(val_ty)?;
            let (elem_ty, arr_len) = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    element_type,
                    size: Some(len),
                }) => (*element_type, *len as u64),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("IndexAccess unsupported container {other:?} on aarch64"),
                    ));
                }
            };
            emit_load_scalar_peeled(ctx, em, *index, X9)?;
            if !proven_safe {
                emit_bounds_check(&mut em.b, X9, arr_len);
            }
            if let Some(res_id) = instr.result {
                let elem_layout = ctx.layout.layout_of(elem_ty)?;
                let stride = elem_layout.stride();
                em.b.emit_mov_u64(X11, stride);
                em.b.emit4(
                    "madd",
                    Operand::Reg(rx(X11)),
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X11)),
                    Operand::Reg(rx(X10)),
                );
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                if ctx.is_borrowed_type(res_ty)? {
                    em.b.store_gpr_to_mem(X29, res_off, X11, 8);
                } else if elem_layout.size > 0 {
                    em.b.emit_frame_addr(X10, res_off);
                    em.b.emit_copy_bytes(X10, X11, elem_layout.size);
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
            let cur_ty = emit_resolve_place_addr(ctx, em, *base, path, X10, proven_safe)?;
            let resolved = ctx.layout.resolve_type_id(ctx.peel_borrowed(cur_ty)?)?;
            let (elem_ty, arr_len) = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    element_type,
                    size: Some(len),
                }) => (*element_type, *len as u64),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("StoreIndex unsupported container {other:?} on aarch64"),
                    ));
                }
            };
            emit_load_scalar_peeled(ctx, em, *index, X9)?;
            if !proven_safe {
                emit_bounds_check(&mut em.b, X9, arr_len);
            }
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            em.b.emit_mov_u64(X11, elem_layout.stride());
            em.b.emit4(
                "madd",
                Operand::Reg(rx(X10)),
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X11)),
                Operand::Reg(rx(X10)),
            );
            emit_copy_local_to_addr(ctx, em, *value, X10, false, elem_layout.size)
        }
        LoweredInstrKind::ReadPlace { base, path } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let leaf_ty = emit_resolve_place_addr(ctx, em, *base, path, X10, proven_safe)?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            if ctx.is_borrowed_type(res_ty)? && !ctx.is_borrowed_type(leaf_ty)? {
                em.b.store_gpr_to_mem(X29, res_off, X10, 8);
            } else {
                let layout = em.local_layout(res_id)?;
                if layout.size > 0 {
                    em.b.mov_rr(X11, X10);
                    em.b.emit_frame_addr(X10, res_off);
                    em.b.emit_copy_bytes(X10, X11, layout.size);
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
                        format!("LengthOf unsupported type {other:?} on aarch64"),
                    ));
                }
            };
            let res_off = em.local_off(res_id)?;
            em.b.emit_mov_u64(X9, len);
            em.b.store_gpr_to_mem(X29, res_off, X9, 8);
            Ok(())
        }
        LoweredInstrKind::LengthOfPlace { base, path } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let leaf_ty = emit_resolve_place_addr(ctx, em, *base, path, X10, proven_safe)?;
            let resolved = ctx.layout.resolve_type_id(ctx.peel_borrowed(leaf_ty)?)?;
            let len = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    size: Some(len), ..
                }) => *len as u64,
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("LengthOfPlace unsupported type {other:?} on aarch64"),
                    ));
                }
            };
            let res_off = em.local_off(res_id)?;
            em.b.emit_mov_u64(X9, len);
            em.b.store_gpr_to_mem(X29, res_off, X9, 8);
            Ok(())
        }
        LoweredInstrKind::SizeOfValue { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let (_, layout) = peeled_local_info(ctx, em, *operand)?;
            let res_off = em.local_off(res_id)?;
            em.b.emit_mov_u64(X9, layout.size);
            em.b.store_gpr_to_mem(X29, res_off, X9, 8);
            Ok(())
        }
        LoweredInstrKind::ConstructBorrow { owner, path, .. } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let _ = emit_resolve_place_addr(ctx, em, *owner, path, X10, proven_safe)?;
            let res_off = em.local_off(res_id)?;
            em.b.store_gpr_to_mem(X29, res_off, X10, 8);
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
                em.b.load_u64_from_mem(X11, X29, bor_off);
                em.b.emit_frame_addr(X10, res_off);
                em.b.emit_copy_bytes(X10, X11, layout.size);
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
                emit_load_scalar_peeled(ctx, em, *pointer, X11)?;
                em.b.emit_frame_addr(X10, res_off);
                em.b.emit_copy_bytes(X10, X11, layout.size);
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
            emit_load_scalar_peeled(ctx, em, *pointer, X10)?;
            emit_copy_local_to_addr(ctx, em, *value, X10, false, layout.size)
        }
        LoweredInstrKind::RoutineRef { routine: target } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            ctx.routine_thunks.insert(*target);
            let res_off = em.local_off(res_id)?;
            em.b.emit_adrp_sym(X9, ModuleContext::routine_thunk_symbol(*target));
            em.b.store_gpr_to_mem(X29, res_off, X9, 8);
            em.b.emit_mov_u64(X9, 0);
            em.b.store_gpr_to_mem(X29, res_off + 8, X9, 8);
            Ok(())
        }
        LoweredInstrKind::ClosureRef {
            routine: target,
            env,
        } => {
            if !env.is_empty() {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "capturing closures are unsupported on aarch64",
                ));
            }
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            ctx.routine_thunks.insert(*target);
            let res_off = em.local_off(res_id)?;
            em.b.emit_adrp_sym(X9, ModuleContext::routine_thunk_symbol(*target));
            em.b.store_gpr_to_mem(X29, res_off, X9, 8);
            em.b.emit_mov_u64(X9, 0);
            em.b.store_gpr_to_mem(X29, res_off + 8, X9, 8);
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
            format!("unsupported MIR instruction {other:?} on aarch64"),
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
            em.b.emit_frame_addr(X8, res_off);
        } else {
            em.b.emit_sp_addr(X8, out_stack as i64);
        }
    }

    em.b.bl_sym(callee_sym);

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

    // Load thunk_ptr -> X20 and env_ptr -> X0.
    let _ = emit_load_value_addr(ctx, em, callee_local, X10)?;
    em.b.load_u64_from_mem(X20, X10, 0);
    em.b.load_u64_from_mem(X0, X10, 8);

    if thunk_abi.has_sret {
        if let Some(res_id) = result {
            let res_off = em.local_off(res_id)?;
            em.b.emit_frame_addr(X8, res_off);
        } else {
            em.b.emit_sp_addr(X8, out_stack as i64);
        }
    }

    em.b.blr_reg(X20);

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
    // 1. Outgoing stack arguments.
    for (param, &arg_id) in params.iter().zip(args.iter()) {
        let ParamLoc::StackArg(callee_fp_off) = param.loc else {
            continue;
        };
        let sp_off = callee_fp_off - 16;
        if param.by_ptr {
            let _ = emit_load_value_addr(ctx, em, arg_id, X9)?;
            em.b.store_gpr_to_sp(sp_off, X9, 8);
        } else if ctx.is_borrowed_type(param.type_id)? {
            let arg_off = em.local_off(arg_id)?;
            em.b.load_u64_from_mem(X9, X29, arg_off);
            em.b.store_gpr_to_sp(sp_off, X9, 8);
        } else if let ValueClass::Float { bits } = param.layout.class {
            emit_load_fp_peeled(ctx, em, arg_id, 16)?;
            em.b.store_fp_to_sp(sp_off, 16, bits);
        } else {
            emit_load_scalar_peeled(ctx, em, arg_id, X9)?;
            em.b.store_gpr_to_sp(sp_off, X9, 8);
        }
    }

    // 2. Outgoing FP arguments.
    for (param, &arg_id) in params.iter().zip(args.iter()) {
        let ParamLoc::RegXmm(fp_idx) = param.loc else {
            continue;
        };
        emit_load_fp_peeled(ctx, em, arg_id, fp_idx)?;
    }

    // 3. Outgoing GPR arguments.
    for (param, &arg_id) in params.iter().zip(args.iter()) {
        let ParamLoc::RegGpr(gpr_idx) = param.loc else {
            continue;
        };
        let dst_reg = AAPCS_GPR_ARGS[gpr_idx as usize];
        if param.by_ptr {
            let _ = emit_load_value_addr(ctx, em, arg_id, dst_reg)?;
        } else if ctx.is_borrowed_type(param.type_id)? {
            let arg_off = em.local_off(arg_id)?;
            em.b.load_u64_from_mem(dst_reg, X29, arg_off);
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
            em.b.store_gpr_to_mem(X29, res_off, X0, callee_abi.return_layout.size);
        }
        ReturnLoc::Xmm0 => {
            let bits = match callee_abi.return_layout.class {
                ValueClass::Float { bits } => bits,
                _ => 64,
            };
            em.b.store_fp_to_mem(X29, res_off, 0, bits);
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

    let (_, lhs_layout) = peeled_local_info(ctx, em, left)?;
    let skip_ov = proven_safe || !ctx.overflow_checks;

    match lhs_layout.class {
        ValueClass::Float { bits } => {
            emit_load_fp_peeled(ctx, em, left, 16)?;
            emit_load_fp_peeled(ctx, em, right, 17)?;
            let mnem = match op {
                LoweredBinaryOp::Add => "fadd",
                LoweredBinaryOp::Sub => "fsub",
                LoweredBinaryOp::Mul => "fmul",
                LoweredBinaryOp::Div => "fdiv",
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported float binary op {other:?} on aarch64"),
                    ));
                }
            };
            em.b.emit3(
                mnem,
                Operand::Reg(rfp(16, bits)),
                Operand::Reg(rfp(16, bits)),
                Operand::Reg(rfp(17, bits)),
            );
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_fp_to_mem(X29, res_off, 16, bits);
            }
            Ok(())
        }
        ValueClass::Bool => {
            emit_load_scalar_peeled(ctx, em, left, X9)?;
            emit_load_scalar_peeled(ctx, em, right, X10)?;
            let mnem = match op {
                LoweredBinaryOp::And => "and",
                LoweredBinaryOp::Or => "orr",
                LoweredBinaryOp::Xor => "eor",
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported bool binary op {other:?} on aarch64"),
                    ));
                }
            };
            em.b.emit3(
                mnem,
                Operand::Reg(rw(X9)),
                Operand::Reg(rw(X9)),
                Operand::Reg(rw(X10)),
            );
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            }
            Ok(())
        }
        ValueClass::Int { bits, signed } => {
            emit_load_scalar_peeled(ctx, em, left, X10)?;
            emit_load_scalar_peeled(ctx, em, right, X11)?;
            match op {
                LoweredBinaryOp::Add => {
                    emit_checked_add(&mut em.b, X9, X10, X11, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Sub => {
                    emit_checked_sub(&mut em.b, X9, X10, X11, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Mul => {
                    emit_checked_mul(&mut em.b, X9, X10, X11, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Div | LoweredBinaryOp::Mod => {
                    emit_div_or_mod(
                        &mut em.b,
                        X9,
                        X10,
                        X11,
                        bits,
                        signed,
                        op == LoweredBinaryOp::Mod,
                        proven_safe,
                    );
                }
                LoweredBinaryOp::Pow => {
                    emit_int_pow(&mut em.b, X9, X10, X11, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Xor => {
                    em.b.emit3(
                        "eor",
                        Operand::Reg(rx(X9)),
                        Operand::Reg(rx(X10)),
                        Operand::Reg(rx(X11)),
                    );
                }
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported int binary op {other:?} on aarch64"),
                    ));
                }
            }
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(X29, res_off, X9, lhs_layout.size);
            }
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported binary op operand class {other:?} on aarch64"),
        )),
    }
}

fn emit_narrow_overflow_check(b: &mut FnBuilder, val_reg: u8, bits: u16, signed: bool) {
    let ok_lbl = b.fresh_label("ov_ok");
    let mnem = if signed { "sbfx" } else { "ubfx" };
    b.emit4(
        mnem,
        Operand::Reg(rx(X12)),
        Operand::Reg(rx(val_reg)),
        Operand::Imm(0),
        Operand::Imm(bits as i64),
    );
    b.emit2("cmp", Operand::Reg(rx(val_reg)), Operand::Reg(rx(X12)));
    b.b_cond(CondCode::Eq, ok_lbl.clone());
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
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        return;
    }
    if bits < 64 {
        b.emit3(
            "add",
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        emit_narrow_overflow_check(b, dst, bits, signed);
    } else {
        let ok_lbl = b.fresh_label("add_ok");
        b.emit3(
            "adds",
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        b.b_cond(
            if signed { CondCode::Vc } else { CondCode::Cc },
            ok_lbl.clone(),
        );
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
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        return;
    }
    if bits < 64 {
        b.emit3(
            "sub",
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        emit_narrow_overflow_check(b, dst, bits, signed);
    } else {
        let ok_lbl = b.fresh_label("sub_ok");
        b.emit3(
            "subs",
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        // ARM64 subs sets C=1 when no unsigned borrow, C=0 on borrow.
        b.b_cond(
            if signed { CondCode::Vc } else { CondCode::Cs },
            ok_lbl.clone(),
        );
        b.emit_trap();
        b.label(ok_lbl);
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
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        return;
    }
    if bits < 64 {
        b.emit3(
            "mul",
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        emit_narrow_overflow_check(b, dst, bits, signed);
    } else if signed {
        let ok_lbl = b.fresh_label("smul_ok");
        b.emit3(
            "smulh",
            Operand::Reg(rx(X12)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        b.emit3(
            "mul",
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        b.emit3(
            "cmp",
            Operand::Reg(rx(X12)),
            Operand::Reg(rx(dst)),
            Operand::Shift {
                kind: ShiftKind::Asr,
                amount: 63,
            },
        );
        b.b_cond(CondCode::Eq, ok_lbl.clone());
        b.emit_trap();
        b.label(ok_lbl);
    } else {
        let ok_lbl = b.fresh_label("umul_ok");
        b.emit3(
            "umulh",
            Operand::Reg(rx(X12)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        b.emit3(
            "mul",
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(lhs)),
            Operand::Reg(rx(rhs)),
        );
        b.cbz(X12, ok_lbl.clone());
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
        b.cbnz(rhs, nz_lbl.clone());
        b.emit_trap();
        b.label(nz_lbl);

        if signed {
            let ok_lbl = b.fresh_label("div_ok");
            let min_v = signed_min(bits);
            b.emit_mov_i64(X12, -1);
            b.emit2("cmp", Operand::Reg(rx(rhs)), Operand::Reg(rx(X12)));
            b.b_cond(CondCode::Ne, ok_lbl.clone());
            b.emit_mov_i64(X12, min_v);
            b.emit2("cmp", Operand::Reg(rx(lhs)), Operand::Reg(rx(X12)));
            b.b_cond(CondCode::Ne, ok_lbl.clone());
            b.emit_trap();
            b.label(ok_lbl);
        }
    }

    let div_op = if signed { "sdiv" } else { "udiv" };
    b.emit3(
        div_op,
        Operand::Reg(rx(X12)),
        Operand::Reg(rx(lhs)),
        Operand::Reg(rx(rhs)),
    );
    if is_mod {
        b.emit4(
            "msub",
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(X12)),
            Operand::Reg(rx(rhs)),
            Operand::Reg(rx(lhs)),
        );
    } else {
        b.mov_rr(dst, X12);
    }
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
    // Reject negative exponents for signed integer exponentiation.
    if signed {
        let pos_lbl = b.fresh_label("pow_pos");
        b.emit2("cmp", Operand::Reg(rx(exp_in)), Operand::Imm(0));
        b.b_cond(CondCode::Ge, pos_lbl.clone());
        b.emit_trap();
        b.label(pos_lbl);
    }

    let loop_lbl = b.fresh_label("pow_lp");
    let skip_mul_lbl = b.fresh_label("pow_skp");
    let done_lbl = b.fresh_label("pow_done");

    b.emit_mov_u64(dst, 1);
    b.label(loop_lbl.clone());
    b.cbz(exp_in, done_lbl.clone());
    b.emit3(
        "and",
        Operand::Reg(rx(X12)),
        Operand::Reg(rx(exp_in)),
        Operand::Imm(1),
    );
    b.cbz(X12, skip_mul_lbl.clone());
    emit_checked_mul(b, dst, dst, base_in, bits, signed, skip_ov);
    b.label(skip_mul_lbl);
    b.emit3(
        "lsr",
        Operand::Reg(rx(exp_in)),
        Operand::Reg(rx(exp_in)),
        Operand::Imm(1),
    );
    b.cbz(exp_in, done_lbl.clone());
    emit_checked_mul(b, base_in, base_in, base_in, bits, signed, skip_ov);
    b.b_label(loop_lbl);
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
    let (_, layout) = peeled_local_info(ctx, em, operand)?;
    let skip_ov = proven_safe || !ctx.overflow_checks;

    match (op, layout.class) {
        (LoweredUnaryOp::Neg, ValueClass::Float { bits }) => {
            emit_load_fp_peeled(ctx, em, operand, 16)?;
            em.b.emit2(
                "fneg",
                Operand::Reg(rfp(16, bits)),
                Operand::Reg(rfp(16, bits)),
            );
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_fp_to_mem(X29, res_off, 16, bits);
            }
            Ok(())
        }
        (LoweredUnaryOp::Neg, ValueClass::Int { bits, signed: true }) => {
            emit_load_scalar_peeled(ctx, em, operand, X10)?;
            if !skip_ov {
                let ok_lbl = em.b.fresh_label("neg_ok");
                em.b.emit_mov_i64(X12, signed_min(bits));
                em.b.emit2("cmp", Operand::Reg(rx(X10)), Operand::Reg(rx(X12)));
                em.b.b_cond(CondCode::Ne, ok_lbl.clone());
                em.b.emit_trap();
                em.b.label(ok_lbl);
            }
            em.b.emit2("neg", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(X29, res_off, X9, layout.size);
            }
            Ok(())
        }
        (LoweredUnaryOp::Not, ValueClass::Bool) => {
            emit_load_scalar_peeled(ctx, em, operand, X9)?;
            em.b.emit3(
                "eor",
                Operand::Reg(rw(X9)),
                Operand::Reg(rw(X9)),
                Operand::Imm(1),
            );
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            }
            Ok(())
        }
        (LoweredUnaryOp::Not, ValueClass::Int { .. }) => {
            emit_load_scalar_peeled(ctx, em, operand, X9)?;
            em.b.emit2("mvn", Operand::Reg(rx(X9)), Operand::Reg(rx(X9)));
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(X29, res_off, X9, layout.size);
            }
            Ok(())
        }
        _ => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported unary op {op:?} on {:?}", layout.class),
        )),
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
            emit_load_fp_peeled(ctx, em, lhs_id, 16)?;
            emit_load_fp_peeled(ctx, em, rhs_id, 17)?;
            let fop = match kind {
                CmpKind::Eq => FloatCmpOp::Eq,
                CmpKind::Ne => FloatCmpOp::Ne,
                CmpKind::Lt => FloatCmpOp::Lt,
                CmpKind::Le => FloatCmpOp::Le,
                CmpKind::Gt => FloatCmpOp::Gt,
                CmpKind::Ge => FloatCmpOp::Ge,
            };
            em.b.emit_float_cmp(X9, 16, 17, bits, fop);
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        ValueClass::Int { signed, .. } => {
            emit_load_scalar_peeled(ctx, em, lhs_id, X9)?;
            emit_load_scalar_peeled(ctx, em, rhs_id, X10)?;
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            let cc = match (kind, signed) {
                (CmpKind::Eq, _) => CondCode::Eq,
                (CmpKind::Ne, _) => CondCode::Ne,
                (CmpKind::Lt, true) => CondCode::Lt,
                (CmpKind::Le, true) => CondCode::Le,
                (CmpKind::Gt, true) => CondCode::Gt,
                (CmpKind::Ge, true) => CondCode::Ge,
                (CmpKind::Lt, false) => CondCode::Cc,
                (CmpKind::Le, false) => CondCode::Ls,
                (CmpKind::Gt, false) => CondCode::Hi,
                (CmpKind::Ge, false) => CondCode::Cs,
            };
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(cc));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        ValueClass::Bool | ValueClass::Char => {
            emit_load_scalar_peeled(ctx, em, lhs_id, X9)?;
            emit_load_scalar_peeled(ctx, em, rhs_id, X10)?;
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            let cc = match kind {
                CmpKind::Eq => CondCode::Eq,
                CmpKind::Ne => CondCode::Ne,
                CmpKind::Lt => CondCode::Cc,
                CmpKind::Le => CondCode::Ls,
                CmpKind::Gt => CondCode::Hi,
                CmpKind::Ge => CondCode::Cs,
            };
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(cc));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        ValueClass::Ptr if is_raw_or_weak_ptr => {
            emit_load_scalar_peeled(ctx, em, lhs_id, X9)?;
            emit_load_scalar_peeled(ctx, em, rhs_id, X10)?;
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            let cc = match kind {
                CmpKind::Eq => CondCode::Eq,
                CmpKind::Ne => CondCode::Ne,
                CmpKind::Lt => CondCode::Cc,
                CmpKind::Le => CondCode::Ls,
                CmpKind::Gt => CondCode::Hi,
                CmpKind::Ge => CondCode::Cs,
            };
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(cc));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        ValueClass::Void => {
            let v = matches!(kind, CmpKind::Eq | CmpKind::Le | CmpKind::Ge);
            em.b.emit_mov_u64(X9, u64::from(v));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        _ => {
            let lhs_val_ty = emit_load_value_addr(ctx, em, lhs_id, X0)?;
            let _ = emit_load_value_addr(ctx, em, rhs_id, X1)?;
            let cmp_sym = ctx.queue_cmp_type(lhs_val_ty)?;
            em.b.bl_sym(cmp_sym);
            // Sentinel codes: -1 (lt), 0 (eq), 1 (gt), 2 (unordered/NaN).
            match kind {
                CmpKind::Eq => {
                    em.b.emit2("cmp", Operand::Reg(rw(X0)), Operand::Imm(0));
                    em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Eq));
                }
                CmpKind::Ne => {
                    em.b.emit2("cmp", Operand::Reg(rw(X0)), Operand::Imm(0));
                    em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Ne));
                }
                CmpKind::Lt => {
                    em.b.emit_mov_i64(X10, -1);
                    em.b.emit2("cmp", Operand::Reg(rw(X0)), Operand::Reg(rw(X10)));
                    em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Eq));
                }
                CmpKind::Le => {
                    em.b.emit_mov_i64(X10, -1);
                    em.b.emit2("cmp", Operand::Reg(rw(X0)), Operand::Reg(rw(X10)));
                    em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Eq));
                    em.b.emit2("cmp", Operand::Reg(rw(X0)), Operand::Imm(0));
                    em.b.emit2("cset", Operand::Reg(rw(X10)), Operand::Cond(CondCode::Eq));
                    em.b.emit3(
                        "orr",
                        Operand::Reg(rw(X9)),
                        Operand::Reg(rw(X9)),
                        Operand::Reg(rw(X10)),
                    );
                }
                CmpKind::Gt => {
                    em.b.emit2("cmp", Operand::Reg(rw(X0)), Operand::Imm(1));
                    em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Eq));
                }
                CmpKind::Ge => {
                    em.b.emit2("cmp", Operand::Reg(rw(X0)), Operand::Imm(1));
                    em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Eq));
                    em.b.emit2("cmp", Operand::Reg(rw(X0)), Operand::Imm(0));
                    em.b.emit2("cset", Operand::Reg(rw(X10)), Operand::Cond(CondCode::Eq));
                    em.b.emit3(
                        "orr",
                        Operand::Reg(rw(X9)),
                        Operand::Reg(rw(X9)),
                        Operand::Reg(rw(X10)),
                    );
                }
            }
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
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
            emit_load_fp_peeled(ctx, em, operand, 16)?;
            if sb != db {
                em.b.emit2("fcvt", Operand::Reg(rfp(16, db)), Operand::Reg(rfp(16, sb)));
            }
            em.b.store_fp_to_mem(X29, res_off, 16, db);
        }
        (ValueClass::Float { bits: sb }, ValueClass::Bool) => {
            emit_load_fp_peeled(ctx, em, operand, 16)?;
            em.b.emit2("fcmp", Operand::Reg(rfp(16, sb)), Operand::Imm(0));
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Ne));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
        }
        (
            ValueClass::Int {
                signed: src_signed, ..
            },
            ValueClass::Float { bits: db },
        ) => {
            emit_load_scalar_peeled(ctx, em, operand, X9)?;
            let mnem = if src_signed { "scvtf" } else { "ucvtf" };
            em.b.emit2(mnem, Operand::Reg(rfp(16, db)), Operand::Reg(rx(X9)));
            em.b.store_fp_to_mem(X29, res_off, 16, db);
        }
        (ValueClass::Bool | ValueClass::Char, ValueClass::Float { bits: db }) => {
            emit_load_scalar_peeled(ctx, em, operand, X9)?;
            em.b.emit2("ucvtf", Operand::Reg(rfp(16, db)), Operand::Reg(rx(X9)));
            em.b.store_fp_to_mem(X29, res_off, 16, db);
        }
        (
            ValueClass::Float { bits: sb },
            ValueClass::Int {
                bits: db,
                signed: true,
            },
        ) => {
            emit_load_fp_peeled(ctx, em, operand, 16)?;
            em.b.emit2("fcvtzs", Operand::Reg(rx(X9)), Operand::Reg(rfp(16, sb)));
            if db < 64 {
                let (min_v, max_v) = signed_bounds(db);
                em.b.emit_mov_i64(X10, min_v);
                em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
                em.b.emit4(
                    "csel",
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X10)),
                    Operand::Reg(rx(X9)),
                    Operand::Cond(CondCode::Lt),
                );
                em.b.emit_mov_i64(X10, max_v);
                em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
                em.b.emit4(
                    "csel",
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X10)),
                    Operand::Reg(rx(X9)),
                    Operand::Cond(CondCode::Gt),
                );
            }
            em.b.store_gpr_to_mem(X29, res_off, X9, dst_layout.size);
        }
        (
            ValueClass::Float { bits: sb },
            ValueClass::Int {
                bits: db,
                signed: false,
            },
        ) => {
            emit_load_fp_peeled(ctx, em, operand, 16)?;
            em.b.emit2("fcvtzu", Operand::Reg(rx(X9)), Operand::Reg(rfp(16, sb)));
            if db < 64 {
                let max_u = unsigned_max(db);
                em.b.emit_mov_u64(X10, max_u);
                em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
                em.b.emit4(
                    "csel",
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X10)),
                    Operand::Reg(rx(X9)),
                    Operand::Cond(CondCode::Hi),
                );
            }
            em.b.store_gpr_to_mem(X29, res_off, X9, dst_layout.size);
        }
        (_, ValueClass::Bool) => {
            emit_load_scalar_peeled(ctx, em, operand, X9)?;
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Imm(0));
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Ne));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
        }
        _ => {
            emit_load_scalar_peeled(ctx, em, operand, X9)?;
            em.b.emit_canonicalize_gpr(X9, X9, dst_layout);
            em.b.store_gpr_to_mem(X29, res_off, X9, dst_layout.size);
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
            format!("unsupported intrinsic '.{other}' on aarch64"),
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

    match name {
        "assert" => {
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            let ok_lbl = em.b.fresh_label("assert_ok");
            em.b.cbnz(X9, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                if !res_layout.is_zero_sized() {
                    em.b.emit_mov_u64(X9, 0);
                    em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
                }
            }
            Ok(())
        }
        "widen" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "narrow" => emit_narrow_hook(ctx, em, args[0], res),
        "min" | "max" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            emit_load_scalar_peeled(ctx, em, args[1], X10)?;
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            let cc = if name == "min" {
                CondCode::Lt
            } else {
                CondCode::Gt
            };
            em.b.emit4(
                "csel",
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X10)),
                Operand::Cond(cc),
            );
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "abs" => {
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            let ok_lbl = em.b.fresh_label("abs_ok");
            em.b.emit_mov_i64(X10, i64::MIN);
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            em.b.b_cond(CondCode::Ne, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Imm(0));
                em.b.emit3(
                    "cneg",
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X9)),
                    Operand::Cond(CondCode::Lt),
                );
                em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            }
            Ok(())
        }
        "bit_and" | "bit_or" | "bit_xor" | "wrapping_add" | "wrapping_sub" | "wrapping_mul" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            emit_load_scalar_peeled(ctx, em, args[1], X10)?;
            let mnem = match name {
                "bit_and" => "and",
                "bit_or" => "orr",
                "bit_xor" => "eor",
                "wrapping_add" => "add",
                "wrapping_sub" => "sub",
                "wrapping_mul" => "mul",
                _ => unreachable!(),
            };
            em.b.emit3(
                mnem,
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X10)),
            );
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "bit_not" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            em.b.emit2("mvn", Operand::Reg(rx(X9)), Operand::Reg(rx(X9)));
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "shl" | "shr" | "ushr" => {
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            emit_load_scalar_peeled(ctx, em, args[1], X10)?;
            let ok_lbl = em.b.fresh_label("sh_ok");
            em.b.emit2("cmp", Operand::Reg(rx(X10)), Operand::Imm(64));
            em.b.b_cond(CondCode::Cc, ok_lbl.clone());
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                let mnem = match name {
                    "shl" => "lsl",
                    "shr" => "asr",
                    "ushr" => "lsr",
                    _ => unreachable!(),
                };
                em.b.emit3(
                    mnem,
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X10)),
                );
                em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            }
            Ok(())
        }
        "ult" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            emit_load_scalar_peeled(ctx, em, args[1], X10)?;
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Cc));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        "rotl" | "rotr" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            emit_load_scalar_peeled(ctx, em, args[1], X10)?;
            if name == "rotl" {
                em.b.emit2("neg", Operand::Reg(rx(X10)), Operand::Reg(rx(X10)));
            }
            em.b.emit3(
                "ror",
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X10)),
            );
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "pop_count" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            emit_swar_popcount(&mut em.b, X9);
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "clz" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            em.b.emit2("clz", Operand::Reg(rx(X9)), Operand::Reg(rx(X9)));
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "ctz" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            em.b.emit2("rbit", Operand::Reg(rx(X9)), Operand::Reg(rx(X9)));
            em.b.emit2("clz", Operand::Reg(rx(X9)), Operand::Reg(rx(X9)));
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "checked_add" | "checked_sub" | "checked_mul" | "checked_div" => {
            emit_load_scalar_peeled(ctx, em, args[0], X10)?;
            emit_load_scalar_peeled(ctx, em, args[1], X11)?;
            match name {
                "checked_add" => emit_checked_add(&mut em.b, X9, X10, X11, 64, true, false),
                "checked_sub" => emit_checked_sub(&mut em.b, X9, X10, X11, 64, true, false),
                "checked_mul" => emit_checked_mul(&mut em.b, X9, X10, X11, 64, true, false),
                "checked_div" => emit_div_or_mod(&mut em.b, X9, X10, X11, 64, true, false, false),
                _ => unreachable!(),
            }
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            }
            Ok(())
        }
        "saturating_add" | "saturating_sub" | "saturating_mul" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X10)?;
            emit_load_scalar_peeled(ctx, em, args[1], X11)?;
            let ok_lbl = em.b.fresh_label("sat_ok");
            match name {
                "saturating_add" => {
                    em.b.mov_rr(X12, X10);
                    em.b.emit3(
                        "adds",
                        Operand::Reg(rx(X9)),
                        Operand::Reg(rx(X10)),
                        Operand::Reg(rx(X11)),
                    );
                    em.b.b_cond(CondCode::Vc, ok_lbl.clone());
                }
                "saturating_sub" => {
                    em.b.mov_rr(X12, X10);
                    em.b.emit3(
                        "subs",
                        Operand::Reg(rx(X9)),
                        Operand::Reg(rx(X10)),
                        Operand::Reg(rx(X11)),
                    );
                    em.b.b_cond(CondCode::Vc, ok_lbl.clone());
                }
                "saturating_mul" => {
                    em.b.emit3(
                        "mul",
                        Operand::Reg(rx(X9)),
                        Operand::Reg(rx(X10)),
                        Operand::Reg(rx(X11)),
                    );
                    em.b.emit3(
                        "smulh",
                        Operand::Reg(rx(X12)),
                        Operand::Reg(rx(X10)),
                        Operand::Reg(rx(X11)),
                    );
                    em.b.emit3(
                        "cmp",
                        Operand::Reg(rx(X12)),
                        Operand::Reg(rx(X9)),
                        Operand::Shift {
                            kind: ShiftKind::Asr,
                            amount: 63,
                        },
                    );
                    em.b.b_cond(CondCode::Eq, ok_lbl.clone());
                    em.b.emit3(
                        "eor",
                        Operand::Reg(rx(X12)),
                        Operand::Reg(rx(X10)),
                        Operand::Reg(rx(X11)),
                    );
                }
                _ => unreachable!(),
            }
            em.b.emit3(
                "asr",
                Operand::Reg(rx(X12)),
                Operand::Reg(rx(X12)),
                Operand::Imm(63),
            );
            em.b.emit_mov_i64(X9, i64::MAX);
            em.b.emit3(
                "eor",
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X12)),
            );
            em.b.label(ok_lbl);
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "int_to_flt" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            em.b.emit2("scvtf", Operand::Reg(rd(16)), Operand::Reg(rx(X9)));
            store_res_f64(em, res_id, 16)
        }
        "flt_to_int" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            load_f64_arg(ctx, em, args[0], 16)?;
            em.b.emit2("fcvtzs", Operand::Reg(rx(X9)), Operand::Reg(rd(16)));
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "flt_abs" => {
            let Some(res_id) = res else { return Ok(()) };
            load_f64_arg(ctx, em, args[0], 16)?;
            em.b.emit2("fabs", Operand::Reg(rd(16)), Operand::Reg(rd(16)));
            store_res_f64(em, res_id, 16)
        }
        "flt_bits" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            load_f64_arg(ctx, em, args[0], 16)?;
            em.b.emit2("fmov", Operand::Reg(rx(X9)), Operand::Reg(rd(16)));
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "flt_from_bits" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            em.b.emit2("fmov", Operand::Reg(rd(16)), Operand::Reg(rx(X9)));
            store_res_f64(em, res_id, 16)
        }
        "is_nan" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            load_f64_arg(ctx, em, args[0], 16)?;
            em.b.emit2("fcmp", Operand::Reg(rd(16)), Operand::Reg(rd(16)));
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Vs));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        "is_inf" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            load_f64_arg(ctx, em, args[0], 16)?;
            em.b.emit2("fabs", Operand::Reg(rd(16)), Operand::Reg(rd(16)));
            em.b.emit2("fmov", Operand::Reg(rx(X9)), Operand::Reg(rd(16)));
            em.b.emit_mov_u64(X10, 0x7ff0_0000_0000_0000);
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Eq));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        "flt_is_finite" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            load_f64_arg(ctx, em, args[0], 16)?;
            em.b.emit2("fabs", Operand::Reg(rd(16)), Operand::Reg(rd(16)));
            em.b.emit2("fmov", Operand::Reg(rx(X9)), Operand::Reg(rd(16)));
            em.b.emit_mov_u64(X10, 0x7ff0_0000_0000_0000);
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            em.b.emit2("cset", Operand::Reg(rw(X9)), Operand::Cond(CondCode::Cc));
            em.b.store_gpr_to_mem(X29, res_off, X9, 1);
            Ok(())
        }
        "chr_to_int" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            em.b.store_gpr_to_mem(X29, res_off, X9, res_layout.size);
            Ok(())
        }
        "int_to_chr" => {
            emit_load_scalar_peeled(ctx, em, args[0], X9)?;
            let bad_lbl = em.b.fresh_label("i2c_bad");
            let ok_lbl = em.b.fresh_label("i2c_ok");
            em.b.emit_mov_u64(X10, 0x10_FFFF);
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            em.b.b_cond(CondCode::Hi, bad_lbl.clone());
            em.b.emit_mov_u64(X10, 0xD800);
            em.b.emit3(
                "sub",
                Operand::Reg(rx(X10)),
                Operand::Reg(rx(X9)),
                Operand::Reg(rx(X10)),
            );
            em.b.emit_mov_u64(X11, 0x0800);
            em.b.emit2("cmp", Operand::Reg(rx(X10)), Operand::Reg(rx(X11)));
            em.b.b_cond(CondCode::Cs, ok_lbl.clone());
            em.b.label(bad_lbl);
            em.b.emit_trap();
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                em.b.store_gpr_to_mem(X29, res_off, X9, 4);
            }
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("runtime hook '.{other}' is unsupported on aarch64"),
        )),
    }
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

    emit_load_scalar_peeled(ctx, em, arg_id, X9)?;
    let fail_lbl = em.b.fresh_label("nar_err");
    let done_lbl = em.b.fresh_label("nar_done");

    match (src_signed, dst_signed) {
        (true, true) => {
            if dst_bits < src_bits {
                let (min_v, max_v) = signed_bounds(dst_bits);
                em.b.emit_mov_i64(X10, min_v);
                em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
                em.b.b_cond(CondCode::Lt, fail_lbl.clone());
                em.b.emit_mov_i64(X10, max_v);
                em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
                em.b.b_cond(CondCode::Gt, fail_lbl.clone());
            }
        }
        (false, false) => {
            if dst_bits < src_bits {
                em.b.emit_mov_u64(X10, unsigned_max(dst_bits));
                em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
                em.b.b_cond(CondCode::Hi, fail_lbl.clone());
            }
        }
        (true, false) => {
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Imm(0));
            em.b.b_cond(CondCode::Lt, fail_lbl.clone());
            if dst_bits < 64 {
                em.b.emit_mov_u64(X10, unsigned_max(dst_bits));
                em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
                em.b.b_cond(CondCode::Hi, fail_lbl.clone());
            }
        }
        (false, true) => {
            let (_, max_s) = signed_bounds(dst_bits);
            em.b.emit_mov_u64(X10, max_s as u64);
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            em.b.b_cond(CondCode::Hi, fail_lbl.clone());
        }
    }

    em.b.emit_mov_u64(X10, 0);
    em.b.store_gpr_to_mem(X29, res_off, X10, 1);
    em.b.store_gpr_to_mem(
        X29,
        res_off + rec.payload_offset as i64,
        X9,
        rec.ok_layout.size,
    );
    em.b.b_label(done_lbl.clone());

    em.b.label(fail_lbl);
    em.b.emit_mov_u64(X10, 1);
    em.b.store_gpr_to_mem(X29, res_off, X10, 1);
    em.b.store_gpr_to_mem(
        X29,
        res_off + rec.payload_offset as i64,
        X9,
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
        em.b.emit2("fcvt", Operand::Reg(rd(dst_fp)), Operand::Reg(rs(dst_fp)));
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
        em.b.emit2("fcvt", Operand::Reg(rs(src_fp)), Operand::Reg(rd(src_fp)));
        em.b.store_fp_to_mem(X29, off, src_fp, 32);
    } else {
        em.b.store_fp_to_mem(X29, off, src_fp, 64);
    }
    Ok(())
}

/// Computes 64-bit popcount of `reg` in-place using SWAR arithmetic. Clobbers `X10`, `X11`.
fn emit_swar_popcount(b: &mut FnBuilder, reg: u8) {
    b.emit_mov_u64(X10, 0x5555_5555_5555_5555);
    b.emit3(
        "lsr",
        Operand::Reg(rx(X11)),
        Operand::Reg(rx(reg)),
        Operand::Imm(1),
    );
    b.emit3(
        "and",
        Operand::Reg(rx(X11)),
        Operand::Reg(rx(X11)),
        Operand::Reg(rx(X10)),
    );
    b.emit3(
        "sub",
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(X11)),
    );

    b.emit_mov_u64(X10, 0x3333_3333_3333_3333);
    b.emit3(
        "lsr",
        Operand::Reg(rx(X11)),
        Operand::Reg(rx(reg)),
        Operand::Imm(2),
    );
    b.emit3(
        "and",
        Operand::Reg(rx(X11)),
        Operand::Reg(rx(X11)),
        Operand::Reg(rx(X10)),
    );
    b.emit3(
        "and",
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(X10)),
    );
    b.emit3(
        "add",
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(X11)),
    );

    b.emit3(
        "lsr",
        Operand::Reg(rx(X11)),
        Operand::Reg(rx(reg)),
        Operand::Imm(4),
    );
    b.emit3(
        "add",
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(X11)),
    );
    b.emit_mov_u64(X10, 0x0f0f_0f0f_0f0f_0f0f);
    b.emit3(
        "and",
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(X10)),
    );

    b.emit_mov_u64(X10, 0x0101_0101_0101_0101);
    b.emit3(
        "mul",
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(X10)),
    );
    b.emit3(
        "lsr",
        Operand::Reg(rx(reg)),
        Operand::Reg(rx(reg)),
        Operand::Imm(56),
    );
}

fn emit_terminator(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    term: &LoweredTerminator,
) -> BackendResult<()> {
    match term {
        LoweredTerminator::Jump { target } => {
            let lbl = em.block_label(*target);
            em.b.b_label(lbl);
            Ok(())
        }
        LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        } => {
            emit_load_scalar_peeled(ctx, em, *condition, X9)?;
            let then_lbl = em.block_label(*then_block);
            let else_lbl = em.block_label(*else_block);
            em.b.cbnz(X9, then_lbl);
            em.b.b_label(else_lbl);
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
                em.b.emit_mov_u64(X9, 0);
                em.b.store_gpr_to_mem(X19, 0, X9, 1);
                if let Some(val_id) = value {
                    if rec.ok_layout.size > 0 {
                        em.b.emit_base_addr(X10, X19, rec.payload_offset as i64);
                        emit_copy_local_to_addr(
                            ctx,
                            em,
                            *val_id,
                            X10,
                            ret_is_bor,
                            rec.ok_layout.size,
                        )?;
                    }
                }
                em.b.b_label(epilogue);
                return Ok(());
            }
            match em.frame.abi.return_loc {
                ReturnLoc::Void => {}
                ReturnLoc::GprRax => {
                    if let Some(val_id) = value {
                        if ret_is_bor {
                            let val_off = em.local_off(*val_id)?;
                            em.b.load_u64_from_mem(X0, X29, val_off);
                        } else {
                            emit_load_scalar_peeled(ctx, em, *val_id, X0)?;
                        }
                    } else {
                        em.b.emit_mov_u64(X0, 0);
                    }
                }
                ReturnLoc::Xmm0 => {
                    if let Some(val_id) = value {
                        emit_load_fp_peeled(ctx, em, *val_id, 0)?;
                    }
                }
                ReturnLoc::Sret => {
                    if let Some(val_id) = value {
                        let size = em.frame.abi.return_layout.size;
                        emit_copy_local_to_addr(ctx, em, *val_id, X19, false, size)?;
                    }
                }
            }
            em.b.b_label(epilogue);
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
            em.b.emit_mov_u64(X9, 1);
            em.b.store_gpr_to_mem(X19, 0, X9, 1);
            if let Some(val_id) = value {
                if rec.err_layout.size > 0 {
                    em.b.emit_base_addr(X10, X19, rec.payload_offset as i64);
                    emit_copy_local_to_addr(
                        ctx,
                        em,
                        *val_id,
                        X10,
                        err_is_bor,
                        rec.err_layout.size,
                    )?;
                }
            }
            em.b.b_label(epilogue);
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
            em.b.b_label(def_lbl);
        } else {
            em.b.emit_trap();
        }
        return Ok(());
    }

    let is_entry = cases
        .iter()
        .any(|(c, _)| matches!(c, LoweredSwitchCase::EntryVariant { .. }));

    if is_entry {
        let val_ty = emit_load_value_addr(ctx, em, scrutinee, X10)?;
        let ent = ctx.layout.entry_layout(val_ty)?;
        em.b.load_u64_from_mem(X9, X10, ent.tag_offset as i64);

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
            em.b.emit_mov_i64(X11, v.discriminant);
            em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X11)));
            if let Some(bind_local) = payload_binding {
                let stub_lbl = em.b.fresh_label("sw_bind");
                em.b.b_cond(CondCode::Eq, stub_lbl.clone());
                bind_stubs.push((
                    stub_lbl,
                    *bind_local,
                    v.payload_offset,
                    v.payload_layout,
                    *target,
                ));
            } else {
                let target_lbl = em.block_label(*target);
                em.b.b_cond(CondCode::Eq, target_lbl);
            }
        }
        if let Some(def_blk) = default {
            let def_lbl = em.block_label(def_blk);
            em.b.b_label(def_lbl);
        } else {
            em.b.emit_trap();
        }
        for (stub_lbl, bind_local, payload_off, payload_layout, target) in bind_stubs {
            em.b.label(stub_lbl);
            if let Some(pl) = payload_layout {
                if pl.size > 0 {
                    let dst_off = em.local_off(bind_local)?;
                    em.b.emit_base_addr(X11, X10, payload_off as i64);
                    em.b.emit_frame_addr(X10, dst_off);
                    em.b.emit_copy_bytes(X10, X11, pl.size);
                }
            }
            let target_lbl = em.block_label(target);
            em.b.b_label(target_lbl);
        }
        return Ok(());
    }

    emit_load_scalar_peeled(ctx, em, scrutinee, X9)?;
    for (case, target) in cases {
        let LoweredSwitchCase::Int(val) = case else {
            continue;
        };
        em.b.emit_mov_i64(X10, *val);
        em.b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
        let target_lbl = em.block_label(*target);
        em.b.b_cond(CondCode::Eq, target_lbl);
    }
    if let Some(def_blk) = default {
        let def_lbl = em.block_label(def_blk);
        em.b.b_label(def_lbl);
    } else {
        em.b.emit_trap();
    }
    Ok(())
}

/// Emits queued comparison helpers `(lhs_ptr: x0, rhs_ptr: x1) -> i32 in w0 (-1, 0, 1, 2=unordered)`.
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
    b.mov_rr(X19, X0);
    b.mov_rr(X20, X1);
    let epilogue = b.epilogue_label.clone();

    match ty {
        Some(LoweredType::Record { .. }) => {
            let rec = ctx.layout.record_layout(type_id)?;
            for field in &rec.fields {
                emit_cmp_at_offset(ctx, &mut b, field.type_id, field.offset as i64, &epilogue)?;
            }
            b.emit_mov_u64(X0, 0);
        }
        Some(LoweredType::Entry { .. }) => {
            let ent = ctx.layout.entry_layout(type_id)?;
            let monotonic = ent
                .variants
                .iter()
                .enumerate()
                .all(|(i, v)| v.discriminant == i as i64);
            b.load_u64_from_mem(X9, X19, ent.tag_offset as i64);
            b.load_u64_from_mem(X10, X20, ent.tag_offset as i64);
            let same_lbl = b.fresh_label("ecmp_same");
            b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            b.b_cond(CondCode::Eq, same_lbl.clone());
            if monotonic {
                emit_cmp_result_from_flags(&mut b, true);
                b.b_label(epilogue.clone());
            } else {
                let emit_rank = |b: &mut FnBuilder, src_reg: u8, dst_reg: u8| {
                    let done = b.fresh_label("erank_d");
                    b.emit_mov_u64(dst_reg, 0);
                    for (idx, v) in ent.variants.iter().enumerate() {
                        let next = b.fresh_label("erank_n");
                        b.emit_mov_i64(X0, v.discriminant);
                        b.emit2("cmp", Operand::Reg(rx(src_reg)), Operand::Reg(rx(X0)));
                        b.b_cond(CondCode::Ne, next.clone());
                        b.emit_mov_u64(dst_reg, idx as u64);
                        b.b_label(done.clone());
                        b.label(next);
                    }
                    b.label(done);
                };
                emit_rank(&mut b, X9, X11);
                emit_rank(&mut b, X10, X12);
                b.emit2("cmp", Operand::Reg(rx(X11)), Operand::Reg(rx(X12)));
                emit_cmp_result_from_flags(&mut b, false);
                b.b_label(epilogue.clone());
            }
            b.label(same_lbl);
            for v in &ent.variants {
                let Some(pay_ty) = v.payload_type else {
                    continue;
                };
                let next_lbl = b.fresh_label("ecmp_next");
                b.emit_mov_i64(X11, v.discriminant);
                b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X11)));
                b.b_cond(CondCode::Ne, next_lbl.clone());
                emit_cmp_at_offset(ctx, &mut b, pay_ty, v.payload_offset as i64, &epilogue)?;
                b.emit_mov_u64(X0, 0);
                b.b_label(epilogue.clone());
                b.label(next_lbl);
            }
            b.emit_mov_u64(X0, 0);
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
                b.emit_mov_u64(X0, 0);
            } else {
                let elem_stride = elem_layout.stride();
                let elem_cmp = ctx.queue_cmp_type(element_type)?;
                let loop_lbl = b.fresh_label("acmp_lp");
                let done_eq_lbl = b.fresh_label("acmp_eq");
                let idx_off = -24i64;

                b.emit_mov_u64(X9, 0);
                b.store_gpr_to_mem(X29, idx_off, X9, 8);
                b.label(loop_lbl.clone());
                b.load_u64_from_mem(X9, X29, idx_off);
                b.emit_mov_u64(X10, len as u64);
                b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
                b.b_cond(CondCode::Cs, done_eq_lbl.clone());
                b.emit_mov_u64(X11, elem_stride);
                b.emit3(
                    "mul",
                    Operand::Reg(rx(X11)),
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X11)),
                );
                b.emit3(
                    "add",
                    Operand::Reg(rx(X0)),
                    Operand::Reg(rx(X19)),
                    Operand::Reg(rx(X11)),
                );
                b.emit3(
                    "add",
                    Operand::Reg(rx(X1)),
                    Operand::Reg(rx(X20)),
                    Operand::Reg(rx(X11)),
                );
                b.bl_sym(elem_cmp);
                b.cbnz(X0, epilogue.clone());
                b.load_u64_from_mem(X9, X29, idx_off);
                b.emit3(
                    "add",
                    Operand::Reg(rx(X9)),
                    Operand::Reg(rx(X9)),
                    Operand::Imm(1),
                );
                b.store_gpr_to_mem(X29, idx_off, X9, 8);
                b.b_label(loop_lbl);
                b.label(done_eq_lbl);
                b.emit_mov_u64(X0, 0);
            }
        }
        Some(LoweredType::Routine(_)) => {
            b.load_u64_from_mem(X9, X19, 0);
            b.load_u64_from_mem(X10, X20, 0);
            let eq_fn = b.fresh_label("rcmp_fn");
            b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            b.b_cond(CondCode::Eq, eq_fn.clone());
            emit_cmp_result_from_flags(&mut b, false);
            b.b_label(epilogue.clone());
            b.label(eq_fn);
            b.load_u64_from_mem(X9, X19, 8);
            b.load_u64_from_mem(X10, X20, 8);
            let eq_env = b.fresh_label("rcmp_env");
            b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            b.b_cond(CondCode::Eq, eq_env.clone());
            emit_cmp_result_from_flags(&mut b, false);
            b.b_label(epilogue.clone());
            b.label(eq_env);
            b.emit_mov_u64(X0, 0);
        }
        Some(LoweredType::Borrowed { inner, .. })
        | Some(LoweredType::Pointer {
            target: inner,
            raw: false,
            weak: false,
            ..
        }) => {
            let child_sym = ctx.queue_cmp_type(inner)?;
            b.load_u64_from_mem(X0, X19, 0);
            b.load_u64_from_mem(X1, X20, 0);
            b.bl_sym(child_sym);
        }
        Some(LoweredType::Pointer { .. }) | Some(LoweredType::Builtin(_)) => {
            emit_cmp_scalar_at_offset(ctx, &mut b, resolved, 0, &epilogue)?;
            b.emit_mov_u64(X0, 0);
        }
        other => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("unsupported comparator type {other:?} on aarch64"),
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
    b.load_u8_from_mem(X9, X19, 0);
    b.load_u8_from_mem(X10, X20, 0);
    let same_lbl = b.fresh_label("scmp_same");
    b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
    b.b_cond(CondCode::Eq, same_lbl.clone());
    // Some/Err (tag 1) orders before Nil (tag 0): lhs > rhs yields -1, lhs < rhs yields +1.
    b.emit_mov_i64(X0, -1);
    b.emit_mov_u64(X11, 1);
    b.emit4(
        "csel",
        Operand::Reg(rx(X0)),
        Operand::Reg(rx(X0)),
        Operand::Reg(rx(X11)),
        Operand::Cond(CondCode::Hi),
    );
    b.b_label(epilogue);
    b.label(same_lbl);
    if let Some(inner_ty) = inner {
        let zero_lbl = b.fresh_label("scmp_zero");
        b.cbz(X9, zero_lbl.clone());
        emit_cmp_at_offset(ctx, b, inner_ty, payload_offset, epilogue)?;
        b.label(zero_lbl);
    }
    b.emit_mov_u64(X0, 0);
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
    match layout.class {
        ValueClass::Int { signed, .. } => {
            b.load_from_mem(X9, X19, offset, layout);
            b.load_from_mem(X10, X20, offset, layout);
            let eq_lbl = b.fresh_label("fcmp_eq");
            b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            b.b_cond(CondCode::Eq, eq_lbl.clone());
            emit_cmp_result_from_flags(b, signed);
            b.b_label(epilogue);
            b.label(eq_lbl);
        }
        ValueClass::Bool | ValueClass::Char | ValueClass::Ptr => {
            b.load_from_mem(X9, X19, offset, layout);
            b.load_from_mem(X10, X20, offset, layout);
            let eq_lbl = b.fresh_label("fcmp_eq");
            b.emit2("cmp", Operand::Reg(rx(X9)), Operand::Reg(rx(X10)));
            b.b_cond(CondCode::Eq, eq_lbl.clone());
            emit_cmp_result_from_flags(b, false);
            b.b_label(epilogue);
            b.label(eq_lbl);
        }
        ValueClass::Float { bits } => {
            b.load_fp_from_mem(16, X19, offset, bits);
            b.load_fp_from_mem(17, X20, offset, bits);
            let eq_lbl = b.fresh_label("flcmp_eq");
            let lt_lbl = b.fresh_label("flcmp_lt");
            let nan_lbl = b.fresh_label("flcmp_nan");
            b.emit2(
                "fcmp",
                Operand::Reg(rfp(16, bits)),
                Operand::Reg(rfp(17, bits)),
            );
            b.b_cond(CondCode::Vs, nan_lbl.clone());
            b.b_cond(CondCode::Eq, eq_lbl.clone());
            b.b_cond(CondCode::Mi, lt_lbl.clone());
            b.emit_mov_u64(X0, 1);
            b.b_label(epilogue);
            b.label(lt_lbl);
            b.emit_mov_i64(X0, -1);
            b.b_label(epilogue);
            b.label(nan_lbl);
            b.emit_mov_u64(X0, 2);
            b.b_label(epilogue);
            b.label(eq_lbl);
        }
        ValueClass::Void => {}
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
            b.load_u64_from_mem(X0, X19, offset);
            b.load_u64_from_mem(X1, X20, offset);
            b.bl_sym(child_sym);
            let eq_lbl = b.fresh_label("pcmp_eq");
            b.cbz(X0, eq_lbl.clone());
            b.b_label(epilogue);
            b.label(eq_lbl);
            Ok(())
        }
        Some(LoweredType::Builtin(_)) | Some(LoweredType::Pointer { .. }) => {
            emit_cmp_scalar_at_offset(ctx, b, resolved, offset, epilogue)
        }
        _ => {
            let helper = ctx.queue_cmp_type(ty)?;
            b.emit_base_addr(X0, X19, offset);
            b.emit_base_addr(X1, X20, offset);
            b.bl_sym(helper);
            let eq_lbl = b.fresh_label("acmp_eq");
            b.cbz(X0, eq_lbl.clone());
            b.b_label(epilogue);
            b.label(eq_lbl);
            Ok(())
        }
    }
}

fn emit_cmp_result_from_flags(b: &mut FnBuilder, signed: bool) {
    let lt_cc = if signed { CondCode::Lt } else { CondCode::Cc };
    b.emit_mov_i64(X0, -1);
    b.emit_mov_u64(X11, 1);
    b.emit4(
        "csel",
        Operand::Reg(rx(X0)),
        Operand::Reg(rx(X0)),
        Operand::Reg(rx(X11)),
        Operand::Cond(lt_cc),
    );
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
