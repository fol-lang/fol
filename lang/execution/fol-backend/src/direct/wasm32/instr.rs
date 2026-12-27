//! MIR instruction, terminator, CFG, intrinsic, hook, and comparator codegen for `wasm32`.

use super::encode::{BlockType, ValType, WasmBody};
use super::{
    BrowserHelperKind, WasmModuleContext, WasmParamInfo, WasmRoutineSig, FUNC_MEMCPY, FUNC_MEMZERO,
    GLOBAL_SP,
};
use crate::direct::layout::{align_up, RecoverLayout, TypeLayout, ValueClass, CAPTURE_BYTES};
use crate::direct::slots::SharedSlots;
use crate::direct::wide;
use crate::{BackendError, BackendErrorKind, BackendResult};
use fol_intrinsics::intrinsic_by_id;
use fol_lower::{
    LoweredBinaryOp, LoweredBlockId, LoweredInstr, LoweredInstrKind, LoweredLinearKind,
    LoweredLocalId, LoweredOperand, LoweredPlaceProj, LoweredRoutine, LoweredRoutineId,
    LoweredSwitchCase, LoweredTerminator, LoweredType, LoweredTypeId, LoweredUnaryOp,
};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpKind {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

pub(super) struct WasmFrame {
    local_offsets: HashMap<LoweredLocalId, u32>,
    local_layouts: HashMap<LoweredLocalId, TypeLayout>,
    discard_sret_off: u32,
    pub(super) foreign_off: u32,
    frame_size: u32,
}

pub(super) struct WasmRoutineEmitter<'a> {
    routine: &'a LoweredRoutine,
    sig: WasmRoutineSig,
    pub(super) frame: WasmFrame,
    block_indices: HashMap<LoweredBlockId, usize>,
    is_straight_line: bool,
    pub(super) b: WasmBody,
    sp: Option<u32>,
    pc: Option<u32>,
    ret_val: Option<u32>,
    pub(super) p0: u32,
    pub(super) p1: u32,
    p2: u32,
    pub(super) v0: u32,
    v1: u32,
    v2: u32,
    v3: u32,
    v4: u32,
    pub(super) f0: u32,
    pub(super) fs0: u32,
}

impl<'a> WasmRoutineEmitter<'a> {
    pub(super) fn local_off(&self, id: LoweredLocalId) -> BackendResult<u32> {
        self.frame.local_offsets.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("local {:?} missing from the frame", id),
            )
        })
    }

    fn local_layout(&self, id: LoweredLocalId) -> BackendResult<TypeLayout> {
        self.frame.local_layouts.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("local {:?} layout missing from the frame", id),
            )
        })
    }

    pub(super) fn local_type(&self, id: LoweredLocalId) -> BackendResult<LoweredTypeId> {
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

    fn block_idx(&self, id: LoweredBlockId) -> BackendResult<usize> {
        self.block_indices.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "block {:?} missing from routine '{}'",
                    id, self.routine.name
                ),
            )
        })
    }

    pub(super) fn sp(&self) -> u32 {
        self.sp
            .expect("shadow stack pointer required when frame_size > 0")
    }

    pub(super) fn push_slot_addr(&mut self, off: u32) {
        if let Some(sp_local) = self.sp {
            self.b.local_get(sp_local);
            if off > 0 {
                self.b.i32_const(off as i32);
                self.b.i32_add();
            }
        } else {
            self.b.i32_const(16);
        }
    }
}

fn build_wasm_frame(
    ctx: &mut WasmModuleContext<'_>,
    routine: &LoweredRoutine,
) -> BackendResult<WasmFrame> {
    let mut local_offsets = HashMap::with_capacity(routine.locals.len());
    let mut local_layouts = HashMap::with_capacity(routine.locals.len());
    let mut cursor = 0u64;

    for local in routine.locals.iter() {
        let layout = if let Some(err_ty) = routine.recoverable_error_type(local.id) {
            ctx.layout
                .recover_layout(local.type_id, err_ty)?
                .as_type_layout()
        } else if let Some(ty_id) = local.type_id {
            ctx.layout.layout_of(ty_id)?
        } else {
            TypeLayout::ZERO
        };
        local_layouts.insert(local.id, layout);
    }
    let shared = SharedSlots::new(routine, ctx.workspace.type_table(), &local_layouts);
    for local in routine.locals.iter() {
        let layout = local_layouts[&local.id];
        let place = match shared.offsets.get(&local.id) {
            Some(&offset) => offset,
            None => {
                let place = align_up(cursor.max(shared.bytes), layout.align.max(1));
                cursor = place.saturating_add(layout.size);
                place
            }
        };
        let off = u32::try_from(place).map_err(|_| {
            BackendError::new(BackendErrorKind::InvalidInput, "frame offset overflow")
        })?;
        local_offsets.insert(local.id, off);
    }
    cursor = cursor.max(shared.bytes);

    // Reserve a single scratch sret slot if any call discards an aggregate/recoverable return.
    let mut max_discard_sret = 0u64;
    let mut max_foreign = 0u64;
    for instr in routine.instructions.iter() {
        if let LoweredInstrKind::ForeignCall(call) = &instr.kind {
            max_foreign = max_foreign.max(super::c_abi::scratch_bytes(ctx, call).into());
        }
        if instr.result.is_some() {
            continue;
        }
        match &instr.kind {
            LoweredInstrKind::Call { callee, .. } => {
                let c_sig = ctx.routine_sig(*callee)?;
                if c_sig.has_sret {
                    max_discard_sret = max_discard_sret.max(c_sig.return_layout.size);
                }
            }
            LoweredInstrKind::CallIndirect { callee, .. } => {
                if let Some(ty) = routine.locals.get(*callee).and_then(|l| l.type_id) {
                    let peeled = ctx.peel_borrowed(ty)?;
                    if let Some(LoweredType::Routine(sig)) =
                        ctx.workspace.type_table().get(peeled).cloned()
                    {
                        let c_sig = ctx.compute_sig_from_type(None, &sig)?;
                        if c_sig.has_sret {
                            max_discard_sret = max_discard_sret.max(c_sig.return_layout.size);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    cursor = align_up(cursor, 8);
    let discard_sret_off = u32::try_from(cursor).map_err(|_| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            "discarded result offset overflow",
        )
    })?;
    cursor = align_up(cursor.saturating_add(max_discard_sret), 8);
    let foreign_off = cursor as u32;
    cursor = cursor.saturating_add(max_foreign);

    let frame_size = u32::try_from(align_up(cursor, 16))
        .map_err(|_| BackendError::new(BackendErrorKind::InvalidInput, "frame size overflow"))?;
    let max_frame = (super::module::STACK_BYTES as u32) - 16;
    if frame_size > max_frame {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "routine '{}' needs a frame of {frame_size} bytes and the stack has {max_frame}",
                routine.name
            ),
        ));
    }

    Ok(WasmFrame {
        local_offsets,
        local_layouts,
        discard_sret_off,
        foreign_off,
        frame_size,
    })
}

pub fn emit_routine(
    ctx: &mut WasmModuleContext<'_>,
    routine_id: LoweredRoutineId,
) -> BackendResult<Vec<u8>> {
    let routine = ctx.routine(routine_id)?;
    let sig = ctx.routine_sig(routine_id)?;
    let frame = build_wasm_frame(ctx, routine)?;

    let mut block_indices = HashMap::with_capacity(routine.blocks.len());
    for (i, blk) in routine.blocks.iter().enumerate() {
        block_indices.insert(blk.id, i);
    }

    let is_straight_line = routine.blocks.len() == 1
        && !matches!(
            routine
                .blocks
                .iter()
                .next()
                .and_then(|b| b.terminator.as_ref()),
            Some(
                LoweredTerminator::Jump { .. }
                    | LoweredTerminator::Branch { .. }
                    | LoweredTerminator::Switch { .. }
            )
        );

    let param_count = sig.wasm_func_type.params.len() as u32;
    let mut b = WasmBody::new(param_count);

    let sp = (frame.frame_size > 0).then(|| b.add_local(ValType::I32));
    let pc = (!is_straight_line).then(|| b.add_local(ValType::I32));
    let ret_val = sig.return_wasm_type.map(|vt| b.add_local(vt));

    let p0 = b.add_local(ValType::I32);
    let p1 = b.add_local(ValType::I32);
    let p2 = b.add_local(ValType::I32);
    let v0 = b.add_local(ValType::I64);
    let v1 = b.add_local(ValType::I64);
    let v2 = b.add_local(ValType::I64);
    let v3 = b.add_local(ValType::I64);
    let v4 = b.add_local(ValType::I64);
    let f0 = b.add_local(ValType::F64);
    let fs0 = b.add_local(ValType::F32);

    let mut em = WasmRoutineEmitter {
        routine,
        sig,
        frame,
        block_indices,
        is_straight_line,
        b,
        sp,
        pc,
        ret_val,
        p0,
        p1,
        p2,
        v0,
        v1,
        v2,
        v3,
        v4,
        f0,
        fs0,
    };

    // Prologue: verify unsigned stack headroom, then allocate and zero shadow stack frame.
    if let Some(sp_local) = em.sp {
        let fsz = em.frame.frame_size;
        if ctx.native {
            em.b.reserve(fsz);
            em.b.local_set(sp_local);
        } else {
            em.b.global_get(GLOBAL_SP);
            em.b.i32_const((fsz + 16) as i32);
            em.b.i32_lt_u();
            em.b.if_block(BlockType::Empty);
            em.b.unreachable();
            em.b.end();
            em.b.global_get(GLOBAL_SP);
            em.b.i32_const(fsz as i32);
            em.b.i32_sub();
            em.b.local_tee(sp_local);
            em.b.global_set(GLOBAL_SP);
            em.b.local_get(sp_local);
            em.b.i32_const(fsz as i32);
            em.b.call(FUNC_MEMZERO);
        }
    }

    // Spill incoming Wasm parameters into shadow stack slots.
    let mut wp_idx = u32::from(em.sig.has_sret);
    let param_pairs: Vec<(LoweredLocalId, WasmParamInfo)> = routine
        .params
        .iter()
        .copied()
        .zip(em.sig.params.clone())
        .collect();
    for (local_id, param) in param_pairs {
        let Some(wt) = param.wasm_type else {
            continue;
        };
        let off = em.local_off(local_id)?;
        if param.by_ptr {
            em.push_slot_addr(off);
            em.b.local_get(wp_idx);
            em.b.i32_const(param.layout.size as i32);
            em.b.call(FUNC_MEMCPY);
        } else {
            em.b.local_get(em.sp());
            em.b.local_get(wp_idx);
            match wt {
                ValType::I32 => match param.layout.size {
                    1 => em.b.i32_store8(off),
                    2 => em.b.i32_store16(off),
                    _ => em.b.i32_store(off),
                },
                ValType::I64 => em.b.i64_store(off),
                ValType::F32 => em.b.f32_store(off),
                ValType::F64 => em.b.f64_store(off),
            }
        }
        wp_idx += 1;
    }

    let block_count = routine.blocks.len();
    if block_count == 0 {
        emit_epilogue(&mut em);
        return Ok(em.b.finish());
    }

    if em.is_straight_line {
        em.b.block(BlockType::Empty);
        let blk = routine.blocks.iter().next().unwrap();
        for &instr_id in &blk.instructions {
            let instr = routine.instructions.get(instr_id).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("missing instruction {:?} in '{}'", instr_id, routine.name),
                )
            })?;
            emit_instruction(ctx, &mut em, instr)?;
        }
        if let Some(term) = &blk.terminator {
            emit_terminator(ctx, &mut em, term, 0, 0)?;
        }
        em.b.end();
    } else {
        let entry_idx = em.block_idx(routine.entry_block)?;
        let pc_local = em.pc.unwrap();
        em.b.i32_const(entry_idx as i32);
        em.b.local_set(pc_local);

        // Outer $exit block and $dispatch loop enclosing N nested block wrappers.
        em.b.block(BlockType::Empty);
        em.b.loop_block(BlockType::Empty);
        for _ in 0..block_count {
            em.b.block(BlockType::Empty);
        }
        em.b.local_get(pc_local);
        let targets: Vec<u32> = (0..block_count as u32).collect();
        em.b.br_table(&targets, (block_count - 1) as u32);

        for (idx, blk) in routine.blocks.iter().enumerate() {
            em.b.end();
            let depth_to_dispatch = (block_count - 1 - idx) as u32;
            let depth_to_exit = (block_count - idx) as u32;
            for &instr_id in &blk.instructions {
                let instr = routine.instructions.get(instr_id).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("missing instruction {:?} in '{}'", instr_id, routine.name),
                    )
                })?;
                emit_instruction(ctx, &mut em, instr)?;
            }
            if let Some(term) = &blk.terminator {
                emit_terminator(ctx, &mut em, term, depth_to_dispatch, depth_to_exit)?;
            } else {
                em.b.br(depth_to_exit);
            }
        }
        em.b.end(); // end loop $dispatch
        em.b.end(); // end block $exit
    }

    emit_epilogue(&mut em);
    Ok(em.b.finish())
}

fn emit_epilogue(em: &mut WasmRoutineEmitter<'_>) {
    if let Some(sp_local) = em.sp {
        em.b.local_get(sp_local);
        em.b.i32_const(em.frame.frame_size as i32);
        em.b.i32_add();
        em.b.global_set(GLOBAL_SP);
    }
    if let Some(ret_local) = em.ret_val {
        em.b.local_get(ret_local);
    }
}

fn peeled_local_info(
    ctx: &mut WasmModuleContext<'_>,
    em: &WasmRoutineEmitter<'_>,
    local_id: LoweredLocalId,
) -> BackendResult<(LoweredTypeId, TypeLayout)> {
    let ty = em.local_type(local_id)?;
    let peeled = ctx.peel_borrowed(ty)?;
    let layout = ctx.layout.layout_of(peeled)?;
    Ok((peeled, layout))
}

/// Pushes the linear-memory `i32` address of `local_id`'s underlying value, dereferencing borrows.
pub(super) fn emit_push_value_addr(
    ctx: &WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    local_id: LoweredLocalId,
) -> BackendResult<LoweredTypeId> {
    let off = em.local_off(local_id)?;
    let mut ty = em.local_type(local_id)?;
    if ctx.is_borrowed_type(ty)? {
        em.b.local_get(em.sp());
        em.b.i32_load(off);
        loop {
            let resolved = ctx.layout.resolve_type_id(ty)?;
            match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Borrowed { inner, .. }) => {
                    ty = *inner;
                    if ctx.is_borrowed_type(ty)? {
                        em.b.i32_load(0);
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        Ok(ty)
    } else {
        em.push_slot_addr(off);
        Ok(ty)
    }
}

/// Pushes a scalar local's canonical 64-bit integer value onto the stack.
fn emit_push_i64_peeled(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    local_id: LoweredLocalId,
) -> BackendResult<TypeLayout> {
    let (_, layout) = peeled_local_info(ctx, em, local_id)?;
    if layout.is_zero_sized() {
        em.b.i64_const(0);
        return Ok(layout);
    }
    let _ = emit_push_value_addr(ctx, em, local_id)?;
    emit_load_i64_from_top_addr(&mut em.b, layout, 0);
    Ok(layout)
}

fn emit_load_i64_from_top_addr(b: &mut WasmBody, layout: TypeLayout, offset: u32) {
    match layout.class {
        ValueClass::Bool => b.i64_load8_u(offset),
        ValueClass::Char | ValueClass::Ptr => b.i64_load32_u(offset),
        ValueClass::Int { bits: 8, signed } => {
            if signed {
                b.i64_load8_s(offset);
            } else {
                b.i64_load8_u(offset);
            }
        }
        ValueClass::Int { bits: 16, signed } => {
            if signed {
                b.i64_load16_s(offset);
            } else {
                b.i64_load16_u(offset);
            }
        }
        ValueClass::Int { bits: 32, signed } => {
            if signed {
                b.i64_load32_s(offset);
            } else {
                b.i64_load32_u(offset);
            }
        }
        _ => b.i64_load(offset),
    }
}

fn emit_store_i64_to_slot(em: &mut WasmRoutineEmitter<'_>, off: u32, val_local: u32, size: u64) {
    if size == 0 {
        return;
    }
    em.b.local_get(em.sp());
    em.b.local_get(val_local);
    match size {
        1 => em.b.i64_store8(off),
        2 => em.b.i64_store16(off),
        4 => em.b.i64_store32(off),
        _ => em.b.i64_store(off),
    }
}

/// Pushes the halves of a 128-bit integer, the lower one first.
fn emit_push_wide(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    local: LoweredLocalId,
) -> BackendResult<()> {
    for offset in [0, 8] {
        let _ = emit_push_value_addr(ctx, em, local)?;
        em.b.i64_load(offset);
    }
    Ok(())
}

/// Pushes the address where a support function stores its result.
fn emit_push_wide_result(
    em: &mut WasmRoutineEmitter<'_>,
    result: LoweredLocalId,
) -> BackendResult<()> {
    let offset = em.local_off(result)?;
    em.push_slot_addr(offset);
    em.b.i64_extend_i32_u();
    Ok(())
}

fn emit_push_f32_peeled(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    local_id: LoweredLocalId,
) -> BackendResult<()> {
    let _ = emit_push_value_addr(ctx, em, local_id)?;
    em.b.f32_load(0);
    Ok(())
}

fn emit_push_f64_peeled(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    local_id: LoweredLocalId,
) -> BackendResult<()> {
    let _ = emit_push_value_addr(ctx, em, local_id)?;
    em.b.f64_load(0);
    Ok(())
}

fn emit_push_f64_promoted_peeled(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    local_id: LoweredLocalId,
) -> BackendResult<()> {
    let (_, layout) = peeled_local_info(ctx, em, local_id)?;
    if matches!(layout.class, ValueClass::Float { bits: 32 }) {
        emit_push_f32_peeled(ctx, em, local_id)?;
        em.b.f64_promote_f32();
    } else {
        emit_push_f64_peeled(ctx, em, local_id)?;
    }
    Ok(())
}

fn emit_store_f64_to_res(
    em: &mut WasmRoutineEmitter<'_>,
    res_id: LoweredLocalId,
    f64_local: u32,
) -> BackendResult<()> {
    let off = em.local_off(res_id)?;
    let layout = em.local_layout(res_id)?;
    em.b.local_get(em.sp());
    em.b.local_get(f64_local);
    if matches!(layout.class, ValueClass::Float { bits: 32 }) {
        em.b.f32_demote_f64();
        em.b.f32_store(off);
    } else {
        em.b.f64_store(off);
    }
    Ok(())
}

/// Copies `src_local` into the address held in `dst_addr_local`.
fn emit_copy_local_to_addr_local(
    ctx: &WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    src_local: LoweredLocalId,
    dst_addr_local: u32,
    dst_is_borrow: bool,
    dst_size: u64,
) -> BackendResult<()> {
    if dst_size == 0 {
        return Ok(());
    }
    if dst_is_borrow {
        let src_off = em.local_off(src_local)?;
        em.b.local_get(dst_addr_local);
        em.b.local_get(em.sp());
        em.b.i32_load(src_off);
        em.b.i32_store(0);
    } else {
        em.b.local_get(dst_addr_local);
        let _ = emit_push_value_addr(ctx, em, src_local)?;
        em.b.i32_const(dst_size as i32);
        em.b.call(FUNC_MEMCPY);
    }
    Ok(())
}

/// Whether `ty` is a loan of something that is itself a loan.
fn lends_a_borrow(ctx: &WasmModuleContext<'_>, ty: LoweredTypeId) -> BackendResult<bool> {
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
    ctx: &WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    mut ty: LoweredTypeId,
    addr_local: u32,
) -> BackendResult<LoweredTypeId> {
    while let Some(LoweredType::Borrowed { inner, .. }) = ctx
        .workspace
        .type_table()
        .get(ctx.layout.resolve_type_id(ty)?)
    {
        em.b.local_get(addr_local);
        em.b.i32_load(0);
        em.b.local_set(addr_local);
        ty = *inner;
    }
    Ok(ty)
}

/// Resolves `base + path` into `dst_addr_local`, returning the leaf type.
fn emit_resolve_place_addr(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    base: LoweredLocalId,
    path: &[LoweredPlaceProj],
    dst_addr_local: u32,
    proven_safe: bool,
) -> BackendResult<LoweredTypeId> {
    let mut cur_ty = emit_push_value_addr(ctx, em, base)?;
    em.b.local_set(dst_addr_local);
    for step in path {
        let cur_peeled = emit_follow_borrows(ctx, em, cur_ty, dst_addr_local)?;
        match step {
            LoweredPlaceProj::Field(field_name) => {
                let rec = ctx.layout.record_layout(cur_peeled)?;
                let field = rec.field(field_name).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("field '{field_name}' missing on record {:?}", cur_peeled),
                    )
                })?;
                if field.offset > 0 {
                    em.b.local_get(dst_addr_local);
                    em.b.i32_const(field.offset as i32);
                    em.b.i32_add();
                    em.b.local_set(dst_addr_local);
                }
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
                            format!(
                                "unsupported indexed place type {other:?} on this 32-bit target"
                            ),
                        ));
                    }
                };
                emit_push_i64_peeled(ctx, em, *idx_local)?;
                em.b.local_tee(em.v0);
                if !proven_safe {
                    em.b.i64_const(arr_len as i64);
                    em.b.i64_ge_u();
                    em.b.if_block(BlockType::Empty);
                    em.b.unreachable();
                    em.b.end();
                } else {
                    em.b.drop_val();
                }
                let elem_stride = ctx.layout.layout_of(elem_ty)?.stride() as i32;
                em.b.local_get(dst_addr_local);
                em.b.local_get(em.v0);
                em.b.i32_wrap_i64();
                em.b.i32_const(elem_stride);
                em.b.i32_mul();
                em.b.i32_add();
                em.b.local_set(dst_addr_local);
                cur_ty = elem_ty;
            }
            LoweredPlaceProj::Payload => {
                let resolved = ctx.layout.resolve_type_id(cur_peeled)?;
                match ctx.workspace.type_table().get(resolved) {
                    Some(LoweredType::Pointer { target, .. }) => {
                        cur_ty = *target;
                        let layout = ctx.layout.layout_of(resolved)?;
                        em.b.local_get(dst_addr_local);
                        emit_load_i64_from_top_addr(&mut em.b, layout, 0);
                        em.b.i32_wrap_i64();
                        em.b.local_set(dst_addr_local);
                    }
                    Some(
                        LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) },
                    ) => {
                        cur_ty = *inner;
                        let shell = ctx.layout.shell_layout(resolved)?;
                        em.b.local_get(dst_addr_local);
                        em.b.i32_load8_u(0);
                        em.b.i32_eqz();
                        em.b.if_block(BlockType::Empty);
                        em.b.unreachable();
                        em.b.end();
                        em.b.local_get(dst_addr_local);
                        em.b.i32_const(shell.payload_offset as i32);
                        em.b.i32_add();
                        em.b.local_set(dst_addr_local);
                    }
                    other => {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            format!("unsupported loan out of {other:?} on this 32-bit target"),
                        ));
                    }
                }
            }
            LoweredPlaceProj::Key(_) => {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "a loan of a map value is unsupported on this 32-bit target",
                ));
            }
        }
    }
    Ok(cur_ty)
}

fn emit_instruction(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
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
                        em.b.local_get(em.sp());
                        em.b.i64_const(half);
                        em.b.i64_store(offset);
                    }
                }
                LoweredOperand::Int(v) => {
                    em.b.i64_const(*v as i64);
                    em.b.local_set(em.v0);
                    emit_store_i64_to_slot(em, res_off, em.v0, layout.size);
                }
                LoweredOperand::UInt(v) => {
                    em.b.i64_const(*v as i64);
                    em.b.local_set(em.v0);
                    emit_store_i64_to_slot(em, res_off, em.v0, layout.size);
                }
                LoweredOperand::Bool(v) => {
                    em.b.local_get(em.sp());
                    em.b.i32_const(i32::from(*v));
                    em.b.i32_store8(res_off);
                }
                LoweredOperand::Char(c) => {
                    em.b.local_get(em.sp());
                    em.b.i32_const(*c as i32);
                    em.b.i32_store(res_off);
                }
                LoweredOperand::Float(bits) => {
                    em.b.local_get(em.sp());
                    match layout.class {
                        ValueClass::Float { bits: 32 } => {
                            let f32_bits = (f64::from_bits(*bits) as f32).to_bits();
                            em.b.f32_const_bits(f32_bits);
                            em.b.f32_store(res_off);
                        }
                        _ => {
                            em.b.f64_const_bits(*bits);
                            em.b.f64_store(res_off);
                        }
                    }
                }
                LoweredOperand::Nil => {
                    em.push_slot_addr(res_off);
                    em.b.i32_const(layout.size as i32);
                    em.b.call(FUNC_MEMZERO);
                }
                LoweredOperand::Local(src) => {
                    if em.routine.recoverable_error_type(*src).is_some()
                        || em.routine.recoverable_error_type(res_id).is_some()
                    {
                        let src_off = em.local_off(*src)?;
                        em.push_slot_addr(res_off);
                        em.push_slot_addr(src_off);
                        em.b.i32_const(layout.size as i32);
                        em.b.call(FUNC_MEMCPY);
                    } else {
                        let res_is_bor = ctx.is_borrowed_type(em.local_type(res_id)?)?;
                        em.push_slot_addr(res_off);
                        em.b.local_set(em.p0);
                        emit_copy_local_to_addr_local(
                            ctx,
                            em,
                            *src,
                            em.p0,
                            res_is_bor,
                            layout.size,
                        )?;
                    }
                }
                LoweredOperand::Global(gid) => {
                    let g_addr = ctx.global_addr(*gid)?;
                    em.push_slot_addr(res_off);
                    ctx.push_address(&mut em.b, g_addr);
                    em.b.i32_const(layout.size as i32);
                    em.b.call(FUNC_MEMCPY);
                }
                LoweredOperand::Str(_) => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        "string constants are unsupported on this 32-bit target",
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
            if layout.size > 0 {
                let g_addr = ctx.global_addr(*global)?;
                em.push_slot_addr(res_off);
                ctx.push_address(&mut em.b, g_addr);
                em.b.i32_const(layout.size as i32);
                em.b.call(FUNC_MEMCPY);
            }
            Ok(())
        }
        LoweredInstrKind::StoreGlobal { global, value } => {
            let g_ty = ctx.global(*global)?.type_id;
            let layout = ctx.layout.layout_of(g_ty)?;
            if layout.size > 0 {
                let g_addr = ctx.global_addr(*global)?;
                ctx.push_address(&mut em.b, g_addr);
                em.b.local_set(em.p0);
                emit_copy_local_to_addr_local(ctx, em, *value, em.p0, false, layout.size)?;
            }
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
                em.push_slot_addr(res_off);
                em.push_slot_addr(src_off);
                em.b.i32_const(layout.size as i32);
                em.b.call(FUNC_MEMCPY);
                return Ok(());
            }
            let res_is_bor = ctx.is_borrowed_type(em.local_type(res_id)?)?;
            em.push_slot_addr(res_off);
            em.b.local_set(em.p0);
            emit_copy_local_to_addr_local(ctx, em, *local, em.p0, res_is_bor, layout.size)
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
                em.push_slot_addr(dst_off);
                em.push_slot_addr(src_off);
                em.b.i32_const(layout.size as i32);
                em.b.call(FUNC_MEMCPY);
                return Ok(());
            }
            let dst_ty = em.local_type(*local)?;
            let src_ty = em.local_type(*value)?;
            let dst_is_mut_bor = ctx.is_mut_borrowed_type(dst_ty)?;
            let src_is_bor = ctx.is_borrowed_type(src_ty)?;
            if dst_is_mut_bor && !src_is_bor {
                let inner_ty = ctx.peel_borrowed(dst_ty)?;
                let inner_layout = ctx.layout.layout_of(inner_ty)?;
                em.b.local_get(em.sp());
                em.b.i32_load(dst_off);
                em.b.local_set(em.p0);
                return emit_copy_local_to_addr_local(
                    ctx,
                    em,
                    *value,
                    em.p0,
                    false,
                    inner_layout.size,
                );
            }
            let dst_is_bor = ctx.is_borrowed_type(dst_ty)?;
            em.push_slot_addr(dst_off);
            em.b.local_set(em.p0);
            emit_copy_local_to_addr_local(ctx, em, *value, em.p0, dst_is_bor, layout.size)
        }
        LoweredInstrKind::DropLocal { .. } | LoweredInstrKind::GiveBackBorrow { .. } => Ok(()),
        LoweredInstrKind::CheckRecoverable { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let op_off = em.local_off(*operand)?;
            let res_off = em.local_off(res_id)?;
            em.b.local_get(em.sp());
            em.b.local_get(em.sp());
            em.b.i32_load8_u(op_off);
            em.b.i32_const(0);
            em.b.i32_ne();
            em.b.i32_store8(res_off);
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
            em.b.local_get(em.sp());
            em.b.i32_load8_u(op_off);
            em.b.i32_const(0);
            em.b.i32_ne();
            em.b.if_block(BlockType::Empty);
            em.b.unreachable();
            em.b.end();
            if let Some(res_id) = instr.result {
                if rec.ok_layout.size > 0 {
                    let res_off = em.local_off(res_id)?;
                    em.push_slot_addr(res_off);
                    em.push_slot_addr(op_off + rec.payload_offset as u32);
                    em.b.i32_const(rec.ok_layout.size as i32);
                    em.b.call(FUNC_MEMCPY);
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
            em.b.local_get(em.sp());
            em.b.i32_load8_u(op_off);
            em.b.i32_eqz();
            em.b.if_block(BlockType::Empty);
            em.b.unreachable();
            em.b.end();
            if let Some(res_id) = instr.result {
                if rec.err_layout.size > 0 {
                    let res_off = em.local_off(res_id)?;
                    em.push_slot_addr(res_off);
                    em.push_slot_addr(op_off + rec.payload_offset as u32);
                    em.b.i32_const(rec.err_layout.size as i32);
                    em.b.call(FUNC_MEMCPY);
                }
            }
            Ok(())
        }
        LoweredInstrKind::OptionalHasValue { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let res_off = em.local_off(res_id)?;
            em.b.local_get(em.sp());
            let _ = emit_push_value_addr(ctx, em, *operand)?;
            em.b.i32_load8_u(0);
            em.b.i32_const(0);
            em.b.i32_ne();
            em.b.i32_store8(res_off);
            Ok(())
        }
        LoweredInstrKind::UnwrapShell { operand } => {
            let op_ty = em.local_type(*operand)?;
            let peeled_ty = emit_push_value_addr(ctx, em, *operand)?;
            em.b.local_tee(em.p1);
            let resolved_shell = ctx.layout.resolve_type_id(peeled_ty)?;
            let shell = ctx.layout.shell_layout(resolved_shell)?;
            em.b.i32_load8_u(0);
            em.b.i32_eqz();
            em.b.if_block(BlockType::Empty);
            em.b.unreachable();
            em.b.end();
            if let Some(res_id) = instr.result {
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                if ctx.is_borrowed_type(op_ty)? && ctx.is_borrowed_type(res_ty)? {
                    em.b.local_get(em.sp());
                    em.b.local_get(em.p1);
                    if shell.payload_offset > 0 {
                        em.b.i32_const(shell.payload_offset as i32);
                        em.b.i32_add();
                    }
                    em.b.i32_store(res_off);
                } else if res_layout.size > 0 {
                    em.push_slot_addr(res_off);
                    em.b.local_get(em.p1);
                    if shell.payload_offset > 0 {
                        em.b.i32_const(shell.payload_offset as i32);
                        em.b.i32_add();
                    }
                    em.b.i32_const(res_layout.size as i32);
                    em.b.call(FUNC_MEMCPY);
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
            em.push_slot_addr(res_off);
            em.b.i32_const(shell.size as i32);
            em.b.call(FUNC_MEMZERO);
            if let Some(val_id) = value {
                em.b.local_get(em.sp());
                em.b.i32_const(1);
                em.b.i32_store8(res_off);
                if let Some(pl) = shell.payload_layout {
                    if pl.size > 0 {
                        em.push_slot_addr(res_off + shell.payload_offset as u32);
                        em.b.local_set(em.p0);
                        emit_copy_local_to_addr_local(ctx, em, *val_id, em.p0, false, pl.size)?;
                    }
                }
            }
            Ok(())
        }
        LoweredInstrKind::ConstructRecord { type_id, fields } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let rec = ctx.layout.record_layout(*type_id)?;
            if rec.size == 0 {
                return Ok(());
            }
            let res_off = em.local_off(res_id)?;
            em.push_slot_addr(res_off);
            em.b.i32_const(rec.size as i32);
            em.b.call(FUNC_MEMZERO);
            for (fname, val_id) in fields {
                let field = rec.field(fname).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("record missing field '{fname}'"),
                    )
                })?;
                if field.layout.size > 0 {
                    let is_bor = ctx.is_borrowed_type(field.type_id)?;
                    em.push_slot_addr(res_off + field.offset as u32);
                    em.b.local_set(em.p0);
                    emit_copy_local_to_addr_local(
                        ctx,
                        em,
                        *val_id,
                        em.p0,
                        is_bor,
                        field.layout.size,
                    )?;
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
            em.push_slot_addr(res_off);
            em.b.i32_const(ent.size as i32);
            em.b.call(FUNC_MEMZERO);
            em.b.local_get(em.sp());
            em.b.i64_const(v.tag);
            em.b.i64_store(res_off + ent.tag_offset as u32);
            if let (Some(val_id), Some(pl)) = (payload, v.payload_layout) {
                if pl.size > 0 {
                    em.push_slot_addr(res_off + v.payload_offset as u32);
                    em.b.local_set(em.p0);
                    emit_copy_local_to_addr_local(ctx, em, *val_id, em.p0, false, pl.size)?;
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
                        "ConstructLinear requires sized array on this 32-bit target",
                    ));
                }
            };
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            if arr_layout.size == 0 {
                return Ok(());
            }
            let stride = elem_layout.stride() as u32;
            em.push_slot_addr(res_off);
            em.b.i32_const(arr_layout.size as i32);
            em.b.call(FUNC_MEMZERO);
            for (idx, elem_id) in elements.iter().enumerate() {
                if elem_layout.size > 0 {
                    em.push_slot_addr(res_off + (idx as u32) * stride);
                    em.b.local_set(em.p0);
                    emit_copy_local_to_addr_local(
                        ctx,
                        em,
                        *elem_id,
                        em.p0,
                        false,
                        elem_layout.size,
                    )?;
                }
            }
            Ok(())
        }
        LoweredInstrKind::FieldAccess { base, field } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let val_ty = emit_push_value_addr(ctx, em, *base)?;
            em.b.local_set(em.p1);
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
                em.b.local_get(em.sp());
                em.b.local_get(em.p1);
                if f.offset > 0 {
                    em.b.i32_const(f.offset as i32);
                    em.b.i32_add();
                }
                em.b.i32_store(res_off);
            } else if f.layout.size > 0 {
                em.push_slot_addr(res_off);
                em.b.local_get(em.p1);
                if f.offset > 0 {
                    em.b.i32_const(f.offset as i32);
                    em.b.i32_add();
                }
                em.b.i32_const(f.layout.size as i32);
                em.b.call(FUNC_MEMCPY);
            }
            Ok(())
        }
        LoweredInstrKind::StoreField {
            base,
            path,
            field,
            value,
        } => {
            let cur_ty = emit_resolve_place_addr(ctx, em, *base, path, em.p0, proven_safe)?;
            let cur_ty = emit_follow_borrows(ctx, em, cur_ty, em.p0)?;
            let rec = ctx.layout.record_layout(cur_ty)?;
            let f = rec.field(field).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("StoreField missing field '{field}'"),
                )
            })?;
            if f.offset > 0 {
                em.b.local_get(em.p0);
                em.b.i32_const(f.offset as i32);
                em.b.i32_add();
                em.b.local_set(em.p0);
            }
            let is_bor = ctx.is_borrowed_type(f.type_id)?;
            emit_copy_local_to_addr_local(ctx, em, *value, em.p0, is_bor, f.layout.size)
        }
        LoweredInstrKind::IndexAccess { container, index } => {
            let val_ty = emit_push_value_addr(ctx, em, *container)?;
            em.b.local_set(em.p1);
            let resolved = ctx.layout.resolve_type_id(val_ty)?;
            let (elem_ty, arr_len) = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    element_type,
                    size: Some(len),
                }) => (*element_type, *len as u64),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!(
                            "IndexAccess unsupported container {other:?} on this 32-bit target"
                        ),
                    ));
                }
            };
            emit_push_i64_peeled(ctx, em, *index)?;
            em.b.local_tee(em.v0);
            if !proven_safe {
                em.b.i64_const(arr_len as i64);
                em.b.i64_ge_u();
                em.b.if_block(BlockType::Empty);
                em.b.unreachable();
                em.b.end();
            } else {
                em.b.drop_val();
            }
            if let Some(res_id) = instr.result {
                let elem_layout = ctx.layout.layout_of(elem_ty)?;
                let stride = elem_layout.stride() as i32;
                em.b.local_get(em.p1);
                em.b.local_get(em.v0);
                em.b.i32_wrap_i64();
                em.b.i32_const(stride);
                em.b.i32_mul();
                em.b.i32_add();
                em.b.local_set(em.p2);
                let res_off = em.local_off(res_id)?;
                let res_ty = em.local_type(res_id)?;
                if ctx.is_borrowed_type(res_ty)? && !ctx.is_borrowed_type(elem_ty)? {
                    em.b.local_get(em.sp());
                    em.b.local_get(em.p2);
                    em.b.i32_store(res_off);
                } else if elem_layout.size > 0 {
                    em.push_slot_addr(res_off);
                    em.b.local_get(em.p2);
                    em.b.i32_const(elem_layout.size as i32);
                    em.b.call(FUNC_MEMCPY);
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
            let cur_ty = emit_resolve_place_addr(ctx, em, *base, path, em.p0, proven_safe)?;
            let cur_ty = emit_follow_borrows(ctx, em, cur_ty, em.p0)?;
            let resolved = ctx.layout.resolve_type_id(cur_ty)?;
            let (elem_ty, arr_len) = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    element_type,
                    size: Some(len),
                }) => (*element_type, *len as u64),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("StoreIndex unsupported container {other:?} on this 32-bit target"),
                    ));
                }
            };
            emit_push_i64_peeled(ctx, em, *index)?;
            em.b.local_tee(em.v0);
            if !proven_safe {
                em.b.i64_const(arr_len as i64);
                em.b.i64_ge_u();
                em.b.if_block(BlockType::Empty);
                em.b.unreachable();
                em.b.end();
            } else {
                em.b.drop_val();
            }
            let elem_layout = ctx.layout.layout_of(elem_ty)?;
            em.b.local_get(em.p0);
            em.b.local_get(em.v0);
            em.b.i32_wrap_i64();
            em.b.i32_const(elem_layout.stride() as i32);
            em.b.i32_mul();
            em.b.i32_add();
            em.b.local_set(em.p0);
            emit_copy_local_to_addr_local(ctx, em, *value, em.p0, false, elem_layout.size)
        }
        LoweredInstrKind::ReadPlace { base, path } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let leaf_ty = emit_resolve_place_addr(ctx, em, *base, path, em.p1, proven_safe)?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            if ctx.is_borrowed_type(res_ty)? && !ctx.is_borrowed_type(leaf_ty)? {
                em.b.local_get(em.sp());
                em.b.local_get(em.p1);
                em.b.i32_store(res_off);
            } else {
                if !ctx.is_borrowed_type(res_ty)? {
                    emit_follow_borrows(ctx, em, leaf_ty, em.p1)?;
                }
                let layout = em.local_layout(res_id)?;
                if layout.size > 0 {
                    em.push_slot_addr(res_off);
                    em.b.local_get(em.p1);
                    em.b.i32_const(layout.size as i32);
                    em.b.call(FUNC_MEMCPY);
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
                }) => *len as i64,
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("LengthOf unsupported type {other:?} on this 32-bit target"),
                    ));
                }
            };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            em.b.i64_const(len);
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        LoweredInstrKind::LengthOfPlace { base, path } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let leaf_ty = emit_resolve_place_addr(ctx, em, *base, path, em.p1, proven_safe)?;
            let resolved = ctx.layout.resolve_type_id(ctx.peel_borrowed(leaf_ty)?)?;
            let len = match ctx.workspace.type_table().get(resolved) {
                Some(LoweredType::Array {
                    size: Some(len), ..
                }) => *len as i64,
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("LengthOfPlace unsupported type {other:?} on this 32-bit target"),
                    ));
                }
            };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            em.b.i64_const(len);
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        LoweredInstrKind::SizeOfValue { operand } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let (_, layout) = peeled_local_info(ctx, em, *operand)?;
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            em.b.i64_const(layout.size as i64);
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        LoweredInstrKind::ConstructBorrow { owner, path, .. } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            let lent_ty = emit_resolve_place_addr(ctx, em, *owner, path, em.p1, proven_safe)?;
            if !lends_a_borrow(ctx, em.local_type(res_id)?)? {
                emit_follow_borrows(ctx, em, lent_ty, em.p1)?;
            }
            let res_off = em.local_off(res_id)?;
            em.b.local_get(em.sp());
            em.b.local_get(em.p1);
            em.b.i32_store(res_off);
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
                em.push_slot_addr(res_off);
                em.b.local_get(em.sp());
                em.b.i32_load(bor_off);
                em.b.i32_const(layout.size as i32);
                em.b.call(FUNC_MEMCPY);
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
                emit_push_i64_peeled(ctx, em, *pointer)?;
                em.b.i32_wrap_i64();
                em.b.local_set(em.p1);
                em.push_slot_addr(res_off);
                em.b.local_get(em.p1);
                em.b.i32_const(layout.size as i32);
                em.b.call(FUNC_MEMCPY);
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
            emit_push_i64_peeled(ctx, em, *pointer)?;
            em.b.i32_wrap_i64();
            em.b.local_set(em.p0);
            emit_copy_local_to_addr_local(ctx, em, *value, em.p0, false, layout.size)
        }
        LoweredInstrKind::RoutineRef { routine: target } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_routine_value(ctx, em, res_id, *target, &[])
        }
        LoweredInstrKind::ClosureRef {
            routine: target,
            env,
        } => {
            let Some(res_id) = instr.result else {
                return Ok(());
            };
            emit_routine_value(ctx, em, res_id, *target, env)
        }
        LoweredInstrKind::ForeignCall(call) => {
            super::c_abi::emit_foreign_call(ctx, em, instr, call)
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
            format!("unsupported MIR instruction {other:?} on this 32-bit target"),
        )),
    }
}

/// Stores a routine as a value: its table entry, then the captured scalars.
fn emit_routine_value(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    result: LoweredLocalId,
    target: LoweredRoutineId,
    env: &[LoweredLocalId],
) -> BackendResult<()> {
    let refuse = |detail: &str| Err(BackendError::new(BackendErrorKind::Unsupported, detail));
    if !env.is_empty() && !ctx.library {
        return refuse("capturing closures are unsupported on this 32-bit target");
    }
    let mut bytes = 0;
    for &captured in env {
        bytes += em.local_layout(captured)?.size.next_multiple_of(8);
    }
    if bytes > CAPTURE_BYTES {
        return refuse("portable callback capture exceeds four 64-bit words");
    }
    let table_idx = ctx.ensure_routine_thunk(target, env.len())?;
    let res_off = em.local_off(result)?;
    let mut offset = res_off + 8;
    for &captured in env {
        let layout = em.local_layout(captured)?;
        let ty = ctx.layout.resolve_type_id(em.local_type(captured)?)?;
        if wide::signedness(ctx.workspace.type_table().get(ty)).is_some() {
            let from = em.local_off(captured)?;
            em.push_slot_addr(offset);
            em.push_slot_addr(from);
            em.b.i32_const(16);
            em.b.call(FUNC_MEMCPY);
            offset += 16;
            continue;
        }
        let Some(kind) = super::val_type_for_layout(layout).filter(|_| !layout.is_aggregate())
        else {
            return refuse("portable callback requires captures by scalar value");
        };
        em.b.local_get(em.sp());
        emit_push_scalar(ctx, em, captured, kind)?;
        match kind {
            ValType::I32 => em.b.i32_store(offset),
            ValType::I64 => em.b.i64_store(offset),
            ValType::F32 => em.b.f32_store(offset),
            ValType::F64 => em.b.f64_store(offset),
        }
        offset += 8;
    }
    em.b.local_get(em.sp());
    em.b.i32_const(table_idx as i32);
    em.b.i32_store(res_off);
    em.b.local_get(em.sp());
    em.b.i32_const(0);
    em.b.i32_store(res_off + 4);
    Ok(())
}

/// Loads a captured scalar from the captures whose address is on the stack.
pub(super) fn emit_load_captured(b: &mut WasmBody, layout: TypeLayout, offset: u32) {
    if layout.is_aggregate() {
        b.i32_const(offset as i32);
        b.i32_add();
        return;
    }
    match super::val_type_for_layout(layout) {
        Some(ValType::I64) => b.i64_load(offset),
        Some(ValType::F32) => b.f32_load(offset),
        Some(ValType::F64) => b.f64_load(offset),
        _ => b.i32_load(offset),
    }
}

/// Pushes a scalar local as a value of the given type.
pub(super) fn emit_push_scalar(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    local: LoweredLocalId,
    kind: ValType,
) -> BackendResult<()> {
    match kind {
        ValType::F32 => emit_push_f32_peeled(ctx, em, local),
        ValType::F64 => emit_push_f64_peeled(ctx, em, local),
        ValType::I64 => emit_push_i64_peeled(ctx, em, local).map(|_| ()),
        ValType::I32 => {
            emit_push_i64_peeled(ctx, em, local)?;
            em.b.i32_wrap_i64();
            Ok(())
        }
    }
}

fn emit_direct_call(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    callee_id: LoweredRoutineId,
    args: &[LoweredLocalId],
    result: Option<LoweredLocalId>,
) -> BackendResult<()> {
    let callee_sig = ctx.routine_sig(callee_id)?;
    let callee_fidx = ctx.routine_func_idx(callee_id)?;

    if callee_sig.has_sret {
        let sret_off = match result {
            Some(res_id) => em.local_off(res_id)?,
            None => em.frame.discard_sret_off,
        };
        em.push_slot_addr(sret_off);
    }

    emit_push_call_args(ctx, em, &callee_sig.params, args)?;
    em.b.call(callee_fidx);
    emit_store_call_result(em, &callee_sig, result)
}

fn emit_indirect_call(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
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
    let (base_sig, thunk_ft) = ctx.thunk_sig_for_type(&sig)?;
    let thunk_type_idx = ctx.builder.intern_type(thunk_ft);
    ctx.builder.require_table();

    let _ = emit_push_value_addr(ctx, em, callee_local)?;
    em.b.local_set(em.p2);

    if base_sig.has_sret {
        let sret_off = match result {
            Some(res_id) => em.local_off(res_id)?,
            None => em.frame.discard_sret_off,
        };
        em.push_slot_addr(sret_off);
    }

    // Push the captures: inside the value in a library, else its env_ptr.
    em.b.local_get(em.p2);
    if ctx.library {
        em.b.i32_const(8);
        em.b.i32_add();
    } else {
        em.b.i32_load(4);
    }

    emit_push_call_args(ctx, em, &base_sig.params, args)?;

    // Push table_idx from [callee + 0].
    em.b.local_get(em.p2);
    em.b.i32_load(0);
    em.b.call_indirect(thunk_type_idx);

    emit_store_call_result(em, &base_sig, result)
}

fn emit_push_call_args(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    params: &[WasmParamInfo],
    args: &[LoweredLocalId],
) -> BackendResult<()> {
    for (param, &arg_id) in params.iter().zip(args.iter()) {
        let Some(wt) = param.wasm_type else {
            continue;
        };
        if param.by_ptr {
            let _ = emit_push_value_addr(ctx, em, arg_id)?;
        } else if ctx.is_borrowed_type(param.type_id)? {
            let arg_off = em.local_off(arg_id)?;
            em.b.local_get(em.sp());
            em.b.i32_load(arg_off);
        } else {
            emit_push_scalar(ctx, em, arg_id, wt)?;
        }
    }
    Ok(())
}

fn emit_store_call_result(
    em: &mut WasmRoutineEmitter<'_>,
    callee_sig: &WasmRoutineSig,
    result: Option<LoweredLocalId>,
) -> BackendResult<()> {
    let Some(ret_wt) = callee_sig.return_wasm_type else {
        return Ok(());
    };
    let Some(res_id) = result else {
        em.b.drop_val();
        return Ok(());
    };
    let res_off = em.local_off(res_id)?;
    match ret_wt {
        ValType::I32 => {
            em.b.local_set(em.p0);
            em.b.local_get(em.sp());
            em.b.local_get(em.p0);
            match callee_sig.return_layout.size {
                1 => em.b.i32_store8(res_off),
                2 => em.b.i32_store16(res_off),
                _ => em.b.i32_store(res_off),
            }
        }
        ValType::I64 => {
            em.b.local_set(em.v0);
            em.b.local_get(em.sp());
            em.b.local_get(em.v0);
            em.b.i64_store(res_off);
        }
        ValType::F32 => {
            em.b.local_set(em.fs0);
            em.b.local_get(em.sp());
            em.b.local_get(em.fs0);
            em.b.f32_store(res_off);
        }
        ValType::F64 => {
            em.b.local_set(em.f0);
            em.b.local_get(em.sp());
            em.b.local_get(em.f0);
            em.b.f64_store(res_off);
        }
    }
    Ok(())
}

fn emit_binary_op(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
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
                format!("unsupported 128-bit binary op {op:?} on this 32-bit target"),
            )
        })?;
        let function = ctx.support(name)?;
        emit_push_wide_result(em, res_id)?;
        emit_push_wide(ctx, em, left)?;
        emit_push_wide(ctx, em, right)?;
        em.b.i64_const(mode);
        em.b.call(function);
        return Ok(());
    }

    match lhs_layout.class {
        ValueClass::Float { bits } if op == LoweredBinaryOp::Mod => {
            let Some(res_id) = result else { return Ok(()) };
            let function = ctx.support(wide::FLOAT_REM)?;
            for operand in [left, right] {
                if bits == 32 {
                    emit_push_f32_peeled(ctx, em, operand)?;
                    em.b.f64_promote_f32();
                } else {
                    emit_push_f64_peeled(ctx, em, operand)?;
                }
                em.b.i64_reinterpret_f64();
            }
            em.b.call(function);
            em.b.f64_reinterpret_i64();
            em.b.local_set(em.f0);
            emit_store_f64_to_res(em, res_id, em.f0)
        }
        ValueClass::Float { bits: 32 } => {
            emit_push_f32_peeled(ctx, em, left)?;
            emit_push_f32_peeled(ctx, em, right)?;
            match op {
                LoweredBinaryOp::Add => em.b.f32_add(),
                LoweredBinaryOp::Sub => em.b.f32_sub(),
                LoweredBinaryOp::Mul => em.b.f32_mul(),
                LoweredBinaryOp::Div => em.b.f32_div(),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported f32 binary op {other:?} on this 32-bit target"),
                    ));
                }
            }
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.fs0);
                em.b.local_get(em.sp());
                em.b.local_get(em.fs0);
                em.b.f32_store(res_off);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        ValueClass::Float { .. } => {
            emit_push_f64_peeled(ctx, em, left)?;
            emit_push_f64_peeled(ctx, em, right)?;
            match op {
                LoweredBinaryOp::Add => em.b.f64_add(),
                LoweredBinaryOp::Sub => em.b.f64_sub(),
                LoweredBinaryOp::Mul => em.b.f64_mul(),
                LoweredBinaryOp::Div => em.b.f64_div(),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported f64 binary op {other:?} on this 32-bit target"),
                    ));
                }
            }
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.f0);
                em.b.local_get(em.sp());
                em.b.local_get(em.f0);
                em.b.f64_store(res_off);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        ValueClass::Bool => {
            emit_push_i64_peeled(ctx, em, left)?;
            emit_push_i64_peeled(ctx, em, right)?;
            match op {
                LoweredBinaryOp::And => em.b.i64_and(),
                LoweredBinaryOp::Or => em.b.i64_or(),
                LoweredBinaryOp::Xor => em.b.i64_xor(),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported bool binary op {other:?} on this 32-bit target"),
                    ));
                }
            }
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.v0);
                emit_store_i64_to_slot(em, res_off, em.v0, 1);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        ValueClass::Int { bits, signed } => {
            emit_push_i64_peeled(ctx, em, left)?;
            em.b.local_set(em.v1);
            emit_push_i64_peeled(ctx, em, right)?;
            em.b.local_set(em.v2);
            match op {
                LoweredBinaryOp::Add => {
                    emit_checked_add(&mut em.b, em.v0, em.v1, em.v2, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Sub => {
                    emit_checked_sub(&mut em.b, em.v0, em.v1, em.v2, bits, signed, skip_ov);
                }
                LoweredBinaryOp::Mul => {
                    emit_checked_mul(
                        &mut em.b, em.v0, em.v1, em.v2, em.v3, em.v4, bits, signed, skip_ov,
                    );
                }
                LoweredBinaryOp::Div | LoweredBinaryOp::Mod => {
                    emit_div_or_mod(
                        &mut em.b,
                        em.v0,
                        em.v1,
                        em.v2,
                        bits,
                        signed,
                        op == LoweredBinaryOp::Mod,
                        proven_safe,
                    );
                }
                LoweredBinaryOp::Pow => {
                    emit_int_pow(
                        &mut em.b, em.v0, em.v1, em.v2, em.v3, em.v4, bits, signed, skip_ov,
                    );
                }
                LoweredBinaryOp::Xor => {
                    em.b.local_get(em.v1);
                    em.b.local_get(em.v2);
                    em.b.i64_xor();
                    em.b.local_set(em.v0);
                }
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported int binary op {other:?} on this 32-bit target"),
                    ));
                }
            }
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                emit_store_i64_to_slot(em, res_off, em.v0, lhs_layout.size);
            }
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported binary op operand class {other:?} on this 32-bit target"),
        )),
    }
}

fn emit_canonicalize_top_i64(b: &mut WasmBody, bits: u16, signed: bool) {
    if bits >= 64 {
        return;
    }
    if signed {
        let shift = (64 - bits) as i64;
        b.i64_const(shift);
        b.i64_shl();
        b.i64_const(shift);
        b.i64_shr_s();
    } else {
        let mask = ((1u64 << bits) - 1) as i64;
        b.i64_const(mask);
        b.i64_and();
    }
}

fn emit_narrow_overflow_check(b: &mut WasmBody, val_local: u32, bits: u16, signed: bool) {
    b.local_get(val_local);
    emit_canonicalize_top_i64(b, bits, signed);
    b.local_get(val_local);
    b.i64_ne();
    b.if_block(BlockType::Empty);
    b.unreachable();
    b.end();
}

fn emit_checked_add(
    b: &mut WasmBody,
    dst: u32,
    lhs: u32,
    rhs: u32,
    bits: u16,
    signed: bool,
    skip_ov: bool,
) {
    b.local_get(lhs);
    b.local_get(rhs);
    b.i64_add();
    b.local_set(dst);
    if skip_ov {
        return;
    }
    if bits < 64 {
        emit_narrow_overflow_check(b, dst, bits, signed);
    } else if signed {
        // Signed overflow iff ((dst ^ lhs) & (dst ^ rhs)) < 0.
        b.local_get(dst);
        b.local_get(lhs);
        b.i64_xor();
        b.local_get(dst);
        b.local_get(rhs);
        b.i64_xor();
        b.i64_and();
        b.i64_const(0);
        b.i64_lt_s();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
    } else {
        b.local_get(dst);
        b.local_get(lhs);
        b.i64_lt_u();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
    }
}

fn emit_checked_sub(
    b: &mut WasmBody,
    dst: u32,
    lhs: u32,
    rhs: u32,
    bits: u16,
    signed: bool,
    skip_ov: bool,
) {
    if !skip_ov && bits == 64 && !signed {
        b.local_get(lhs);
        b.local_get(rhs);
        b.i64_lt_u();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
    }
    b.local_get(lhs);
    b.local_get(rhs);
    b.i64_sub();
    b.local_set(dst);
    if skip_ov {
        return;
    }
    if bits < 64 {
        emit_narrow_overflow_check(b, dst, bits, signed);
    } else if signed {
        // Signed sub overflow iff ((lhs ^ rhs) & (lhs ^ dst)) < 0.
        b.local_get(lhs);
        b.local_get(rhs);
        b.i64_xor();
        b.local_get(lhs);
        b.local_get(dst);
        b.i64_xor();
        b.i64_and();
        b.i64_const(0);
        b.i64_lt_s();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_checked_mul(
    b: &mut WasmBody,
    dst: u32,
    lhs: u32,
    rhs: u32,
    tmp_l: u32,
    tmp_r: u32,
    bits: u16,
    signed: bool,
    skip_ov: bool,
) {
    b.local_get(lhs);
    b.local_set(tmp_l);
    b.local_get(rhs);
    b.local_set(tmp_r);

    b.local_get(tmp_l);
    b.local_get(tmp_r);
    b.i64_mul();
    b.local_set(dst);
    if skip_ov {
        return;
    }
    if bits < 64 {
        emit_narrow_overflow_check(b, dst, bits, signed);
    } else if signed {
        b.local_get(tmp_l);
        b.i64_const(0);
        b.i64_ne();
        b.if_block(BlockType::Empty);
        b.local_get(tmp_l);
        b.i64_const(-1);
        b.i64_eq();
        b.if_block(BlockType::Empty);
        b.local_get(tmp_r);
        b.i64_const(i64::MIN);
        b.i64_eq();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
        b.else_block();
        b.local_get(dst);
        b.local_get(tmp_l);
        b.i64_div_s();
        b.local_get(tmp_r);
        b.i64_ne();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
        b.end();
        b.end();
    } else {
        b.local_get(tmp_l);
        b.i64_const(0);
        b.i64_ne();
        b.if_block(BlockType::Empty);
        b.local_get(dst);
        b.local_get(tmp_l);
        b.i64_div_u();
        b.local_get(tmp_r);
        b.i64_ne();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
        b.end();
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_div_or_mod(
    b: &mut WasmBody,
    dst: u32,
    lhs: u32,
    rhs: u32,
    bits: u16,
    signed: bool,
    is_mod: bool,
    proven_safe: bool,
) {
    if !proven_safe {
        b.local_get(rhs);
        b.i64_eqz();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
        if signed {
            b.local_get(rhs);
            b.i64_const(-1);
            b.i64_eq();
            b.if_block(BlockType::Empty);
            b.local_get(lhs);
            b.i64_const(signed_min(bits));
            b.i64_eq();
            b.if_block(BlockType::Empty);
            b.unreachable();
            b.end();
            b.end();
        }
    }
    b.local_get(lhs);
    b.local_get(rhs);
    match (signed, is_mod) {
        (true, false) => b.i64_div_s(),
        (false, false) => b.i64_div_u(),
        (true, true) => b.i64_rem_s(),
        (false, true) => b.i64_rem_u(),
    }
    b.local_set(dst);
}

#[allow(clippy::too_many_arguments)]
fn emit_int_pow(
    b: &mut WasmBody,
    dst: u32,
    base: u32,
    exp: u32,
    tmp_l: u32,
    tmp_r: u32,
    bits: u16,
    signed: bool,
    skip_ov: bool,
) {
    if signed {
        b.local_get(exp);
        b.i64_const(0);
        b.i64_lt_s();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
    }
    b.i64_const(1);
    b.local_set(dst);
    b.block(BlockType::Empty);
    b.loop_block(BlockType::Empty);
    b.local_get(exp);
    b.i64_eqz();
    b.br_if(1);
    b.local_get(exp);
    b.i64_const(1);
    b.i64_and();
    b.i64_const(0);
    b.i64_ne();
    b.if_block(BlockType::Empty);
    emit_checked_mul(b, dst, dst, base, tmp_l, tmp_r, bits, signed, skip_ov);
    b.end();
    b.local_get(exp);
    b.i64_const(1);
    b.i64_shr_u();
    b.local_tee(exp);
    b.i64_eqz();
    b.br_if(1);
    emit_checked_mul(b, base, base, base, tmp_l, tmp_r, bits, signed, skip_ov);
    b.br(0);
    b.end();
    b.end();
}

fn emit_unary_op(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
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
        let function = ctx.support(wide::SUB)?;
        emit_push_wide_result(em, res_id)?;
        em.b.i64_const(0);
        em.b.i64_const(0);
        emit_push_wide(ctx, em, operand)?;
        em.b.i64_const(wide::overflow_mode(!skip_ov, signed));
        em.b.call(function);
        return Ok(());
    }

    match (op, layout.class) {
        (LoweredUnaryOp::Neg, ValueClass::Float { bits: 32 }) => {
            emit_push_f32_peeled(ctx, em, operand)?;
            em.b.f32_neg();
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.fs0);
                em.b.local_get(em.sp());
                em.b.local_get(em.fs0);
                em.b.f32_store(res_off);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        (LoweredUnaryOp::Neg, ValueClass::Float { .. }) => {
            emit_push_f64_peeled(ctx, em, operand)?;
            em.b.f64_neg();
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.f0);
                em.b.local_get(em.sp());
                em.b.local_get(em.f0);
                em.b.f64_store(res_off);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        (LoweredUnaryOp::Neg, ValueClass::Int { bits, signed: true }) => {
            emit_push_i64_peeled(ctx, em, operand)?;
            em.b.local_set(em.v1);
            if !skip_ov {
                em.b.local_get(em.v1);
                em.b.i64_const(signed_min(bits));
                em.b.i64_eq();
                em.b.if_block(BlockType::Empty);
                em.b.unreachable();
                em.b.end();
            }
            em.b.i64_const(0);
            em.b.local_get(em.v1);
            em.b.i64_sub();
            em.b.local_set(em.v0);
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                emit_store_i64_to_slot(em, res_off, em.v0, layout.size);
            }
            Ok(())
        }
        (LoweredUnaryOp::Not, ValueClass::Bool) => {
            emit_push_i64_peeled(ctx, em, operand)?;
            em.b.i64_const(1);
            em.b.i64_xor();
            em.b.local_set(em.v0);
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                emit_store_i64_to_slot(em, res_off, em.v0, 1);
            }
            Ok(())
        }
        (LoweredUnaryOp::Not, ValueClass::Int { .. }) => {
            emit_push_i64_peeled(ctx, em, operand)?;
            em.b.i64_const(-1);
            em.b.i64_xor();
            em.b.local_set(em.v0);
            if let Some(res_id) = result {
                let res_off = em.local_off(res_id)?;
                emit_store_i64_to_slot(em, res_off, em.v0, layout.size);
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
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    lhs_id: LoweredLocalId,
    rhs_id: LoweredLocalId,
    kind: CmpKind,
    res_id: LoweredLocalId,
) -> BackendResult<()> {
    let (peeled_ty, val_layout) = peeled_local_info(ctx, em, lhs_id)?;
    let res_off = em.local_off(res_id)?;
    if val_layout.is_zero_sized() {
        let v = i32::from(matches!(kind, CmpKind::Eq | CmpKind::Le | CmpKind::Ge));
        em.b.local_get(em.sp());
        em.b.i32_const(v);
        em.b.i32_store8(res_off);
        return Ok(());
    }
    let is_raw_or_weak_ptr = matches!(
        ctx.workspace.type_table().get(peeled_ty),
        Some(LoweredType::Pointer { raw: true, .. } | LoweredType::Pointer { weak: true, .. })
    );

    match val_layout.class {
        ValueClass::Float { bits: 32 } => {
            em.b.local_get(em.sp());
            emit_push_f32_peeled(ctx, em, lhs_id)?;
            emit_push_f32_peeled(ctx, em, rhs_id)?;
            match kind {
                CmpKind::Eq => em.b.f32_eq(),
                CmpKind::Ne => em.b.f32_ne(),
                CmpKind::Lt => em.b.f32_lt(),
                CmpKind::Le => em.b.f32_le(),
                CmpKind::Gt => em.b.f32_gt(),
                CmpKind::Ge => em.b.f32_ge(),
            }
            em.b.i32_store8(res_off);
            Ok(())
        }
        ValueClass::Float { .. } => {
            em.b.local_get(em.sp());
            emit_push_f64_peeled(ctx, em, lhs_id)?;
            emit_push_f64_peeled(ctx, em, rhs_id)?;
            match kind {
                CmpKind::Eq => em.b.f64_eq(),
                CmpKind::Ne => em.b.f64_ne(),
                CmpKind::Lt => em.b.f64_lt(),
                CmpKind::Le => em.b.f64_le(),
                CmpKind::Gt => em.b.f64_gt(),
                CmpKind::Ge => em.b.f64_ge(),
            }
            em.b.i32_store8(res_off);
            Ok(())
        }
        ValueClass::Int { signed, .. } => {
            em.b.local_get(em.sp());
            emit_push_i64_peeled(ctx, em, lhs_id)?;
            emit_push_i64_peeled(ctx, em, rhs_id)?;
            emit_i64_cmp_op(&mut em.b, kind, signed);
            em.b.i32_store8(res_off);
            Ok(())
        }
        ValueClass::Bool | ValueClass::Char => {
            em.b.local_get(em.sp());
            emit_push_i64_peeled(ctx, em, lhs_id)?;
            emit_push_i64_peeled(ctx, em, rhs_id)?;
            emit_i64_cmp_op(&mut em.b, kind, false);
            em.b.i32_store8(res_off);
            Ok(())
        }
        ValueClass::Ptr if is_raw_or_weak_ptr => {
            em.b.local_get(em.sp());
            emit_push_i64_peeled(ctx, em, lhs_id)?;
            emit_push_i64_peeled(ctx, em, rhs_id)?;
            emit_i64_cmp_op(&mut em.b, kind, false);
            em.b.i32_store8(res_off);
            Ok(())
        }
        ValueClass::Void => {
            let v = i32::from(matches!(kind, CmpKind::Eq | CmpKind::Le | CmpKind::Ge));
            em.b.local_get(em.sp());
            em.b.i32_const(v);
            em.b.i32_store8(res_off);
            Ok(())
        }
        _ => {
            let lhs_val_ty = emit_push_value_addr(ctx, em, lhs_id)?;
            em.b.local_set(em.p0);
            let _ = emit_push_value_addr(ctx, em, rhs_id)?;
            em.b.local_set(em.p1);
            let cmp_fidx = ctx.queue_cmp_type(lhs_val_ty)?;
            em.b.local_get(em.sp());
            em.b.local_get(em.p0);
            em.b.local_get(em.p1);
            em.b.call(cmp_fidx);
            // Sentinel codes: -1 (lt), 0 (eq), 1 (gt), 2 (unordered/NaN).
            match kind {
                CmpKind::Eq => em.b.i32_eqz(),
                CmpKind::Ne => {
                    em.b.i32_const(0);
                    em.b.i32_ne();
                }
                CmpKind::Lt => {
                    em.b.i32_const(-1);
                    em.b.i32_eq();
                }
                CmpKind::Le => {
                    em.b.i32_const(1);
                    em.b.i32_add();
                    em.b.i32_const(2);
                    em.b.i32_lt_u();
                }
                CmpKind::Gt => {
                    em.b.i32_const(1);
                    em.b.i32_eq();
                }
                CmpKind::Ge => {
                    em.b.i32_const(2);
                    em.b.i32_lt_u();
                }
            }
            em.b.i32_store8(res_off);
            Ok(())
        }
    }
}

fn emit_i64_cmp_op(b: &mut WasmBody, kind: CmpKind, signed: bool) {
    match (kind, signed) {
        (CmpKind::Eq, _) => b.i64_eq(),
        (CmpKind::Ne, _) => b.i64_ne(),
        (CmpKind::Lt, true) => b.i64_lt_s(),
        (CmpKind::Lt, false) => b.i64_lt_u(),
        (CmpKind::Le, true) => b.i64_le_s(),
        (CmpKind::Le, false) => b.i64_le_u(),
        (CmpKind::Gt, true) => b.i64_gt_s(),
        (CmpKind::Gt, false) => b.i64_gt_u(),
        (CmpKind::Ge, true) => b.i64_ge_s(),
        (CmpKind::Ge, false) => b.i64_ge_u(),
    }
}

fn emit_f64_to_int_sat(b: &mut WasmBody, f64_local: u32, dst_i64: u32, signed: bool) {
    if signed {
        b.local_get(f64_local);
        b.local_get(f64_local);
        b.f64_ne();
        b.if_block(BlockType::Val(ValType::I64));
        b.i64_const(0);
        b.else_block();
        b.local_get(f64_local);
        // -2^63 = -9223372036854775808.0 (exact in f64)
        b.f64_const_bits(0xc3e0_0000_0000_0000);
        b.f64_le();
        b.if_block(BlockType::Val(ValType::I64));
        b.i64_const(i64::MIN);
        b.else_block();
        b.local_get(f64_local);
        // +2^63 = 9223372036854775808.0 (exact in f64)
        b.f64_const_bits(0x43e0_0000_0000_0000);
        b.f64_ge();
        b.if_block(BlockType::Val(ValType::I64));
        b.i64_const(i64::MAX);
        b.else_block();
        b.local_get(f64_local);
        b.i64_trunc_f64_s();
        b.end();
        b.end();
        b.end();
    } else {
        b.local_get(f64_local);
        b.f64_const_bits(0);
        b.f64_gt();
        b.i32_eqz();
        b.if_block(BlockType::Val(ValType::I64));
        b.i64_const(0);
        b.else_block();
        b.local_get(f64_local);
        // +2^64 = 18446744073709551616.0 (exact in f64)
        b.f64_const_bits(0x43f0_0000_0000_0000);
        b.f64_ge();
        b.if_block(BlockType::Val(ValType::I64));
        b.i64_const(-1);
        b.else_block();
        b.local_get(f64_local);
        b.i64_trunc_f64_u();
        b.end();
        b.end();
    }
    b.local_set(dst_i64);
}

fn emit_cast(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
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
            em.b.local_get(em.sp());
            if sb == 32 {
                emit_push_f32_peeled(ctx, em, operand)?;
                if db == 64 {
                    em.b.f64_promote_f32();
                    em.b.f64_store(res_off);
                } else {
                    em.b.f32_store(res_off);
                }
            } else {
                emit_push_f64_peeled(ctx, em, operand)?;
                if db == 32 {
                    em.b.f32_demote_f64();
                    em.b.f32_store(res_off);
                } else {
                    em.b.f64_store(res_off);
                }
            }
        }
        (ValueClass::Float { .. }, ValueClass::Bool) => {
            emit_push_f64_promoted_peeled(ctx, em, operand)?;
            em.b.local_set(em.f0);
            em.b.local_get(em.sp());
            em.b.local_get(em.f0);
            em.b.f64_const_bits(0);
            em.b.f64_ne();
            em.b.i32_store8(res_off);
        }
        (
            ValueClass::Int {
                signed: src_signed, ..
            },
            ValueClass::Float { bits: db },
        ) => {
            emit_push_i64_peeled(ctx, em, operand)?;
            em.b.local_set(em.v0);
            em.b.local_get(em.sp());
            em.b.local_get(em.v0);
            match (db, src_signed) {
                (32, true) => {
                    em.b.f32_convert_i64_s();
                    em.b.f32_store(res_off);
                }
                (32, false) => {
                    em.b.f32_convert_i64_u();
                    em.b.f32_store(res_off);
                }
                (_, true) => {
                    em.b.f64_convert_i64_s();
                    em.b.f64_store(res_off);
                }
                (_, false) => {
                    em.b.f64_convert_i64_u();
                    em.b.f64_store(res_off);
                }
            }
        }
        (ValueClass::Bool | ValueClass::Char, ValueClass::Float { bits: db }) => {
            emit_push_i64_peeled(ctx, em, operand)?;
            em.b.local_set(em.v0);
            em.b.local_get(em.sp());
            em.b.local_get(em.v0);
            if db == 32 {
                em.b.f32_convert_i64_u();
                em.b.f32_store(res_off);
            } else {
                em.b.f64_convert_i64_u();
                em.b.f64_store(res_off);
            }
        }
        (
            ValueClass::Float { .. },
            ValueClass::Int {
                bits: db,
                signed: true,
            },
        ) => {
            emit_push_f64_promoted_peeled(ctx, em, operand)?;
            em.b.local_set(em.f0);
            emit_f64_to_int_sat(&mut em.b, em.f0, em.v0, true);
            if db < 64 {
                let (min_v, max_v) = signed_bounds(db);
                em.b.local_get(em.v0);
                em.b.i64_const(min_v);
                em.b.i64_lt_s();
                em.b.if_block(BlockType::Empty);
                em.b.i64_const(min_v);
                em.b.local_set(em.v0);
                em.b.end();
                em.b.local_get(em.v0);
                em.b.i64_const(max_v);
                em.b.i64_gt_s();
                em.b.if_block(BlockType::Empty);
                em.b.i64_const(max_v);
                em.b.local_set(em.v0);
                em.b.end();
            }
            emit_store_i64_to_slot(em, res_off, em.v0, dst_layout.size);
        }
        (
            ValueClass::Float { .. },
            ValueClass::Int {
                bits: db,
                signed: false,
            },
        ) => {
            emit_push_f64_promoted_peeled(ctx, em, operand)?;
            em.b.local_set(em.f0);
            emit_f64_to_int_sat(&mut em.b, em.f0, em.v0, false);
            if db < 64 {
                let max_u = unsigned_max(db) as i64;
                em.b.local_get(em.v0);
                em.b.i64_const(max_u);
                em.b.i64_gt_u();
                em.b.if_block(BlockType::Empty);
                em.b.i64_const(max_u);
                em.b.local_set(em.v0);
                em.b.end();
            }
            emit_store_i64_to_slot(em, res_off, em.v0, dst_layout.size);
        }
        (_, ValueClass::Bool) => {
            emit_push_i64_peeled(ctx, em, operand)?;
            em.b.local_set(em.v0);
            em.b.local_get(em.sp());
            em.b.local_get(em.v0);
            em.b.i64_const(0);
            em.b.i64_ne();
            em.b.i32_store8(res_off);
        }
        _ => {
            emit_push_i64_peeled(ctx, em, operand)?;
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, dst_layout.size);
        }
    }
    Ok(())
}

fn emit_intrinsic_call(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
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
            format!("unsupported intrinsic '.{other}' on this 32-bit target"),
        )),
    }
}

fn emit_runtime_hook(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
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

    if ctx.native && name.starts_with("board_") {
        for &arg in args {
            emit_push_i64_peeled(ctx, em, arg)?;
        }
        let layout = match res {
            Some(res_id) => em.local_layout(res_id)?,
            None => TypeLayout::ZERO,
        };
        let result = match name {
            "board_uart_try_read" => Some(ValType::I64),
            _ => Some(ValType::I32),
        };
        let index = ctx.board_hook(name, args.len(), result);
        em.b.call(index);
        let Some(res_id) = res.filter(|_| !layout.is_zero_sized()) else {
            em.b.drop_val();
            return Ok(());
        };
        if result == Some(ValType::I32) {
            em.b.i64_extend_i32_u();
        }
        em.b.local_set(em.v0);
        let res_off = em.local_off(res_id)?;
        emit_store_i64_to_slot(em, res_off, em.v0, layout.size);
        return Ok(());
    }

    match name {
        "browser_resize" => {
            let fidx = ctx.ensure_browser_helper(BrowserHelperKind::Resize);
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.call(fidx);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.p0);
                em.b.local_get(em.sp());
                em.b.local_get(em.p0);
                em.b.i32_store8(res_off);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        "browser_len" => {
            let fidx = ctx.ensure_browser_helper(BrowserHelperKind::Len);
            em.b.call(fidx);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.v0);
                emit_store_i64_to_slot(em, res_off, em.v0, 8);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        "browser_pages" => {
            let fidx = ctx.ensure_browser_helper(BrowserHelperKind::Pages);
            em.b.call(fidx);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.v0);
                emit_store_i64_to_slot(em, res_off, em.v0, 8);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        "browser_get" => {
            let fidx = ctx.ensure_browser_helper(BrowserHelperKind::Get);
            emit_push_i64_peeled(ctx, em, args[0])?;
            emit_push_i64_peeled(ctx, em, args[1])?;
            em.b.call(fidx);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.v0);
                emit_store_i64_to_slot(em, res_off, em.v0, 8);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        "browser_put" => {
            let fidx = ctx.ensure_browser_helper(BrowserHelperKind::Put);
            emit_push_i64_peeled(ctx, em, args[0])?;
            emit_push_i64_peeled(ctx, em, args[1])?;
            em.b.call(fidx);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                em.b.local_set(em.p0);
                em.b.local_get(em.sp());
                em.b.local_get(em.p0);
                em.b.i32_store8(res_off);
            } else {
                em.b.drop_val();
            }
            Ok(())
        }
        "assert" => {
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.i64_eqz();
            em.b.if_block(BlockType::Empty);
            em.b.unreachable();
            em.b.end();
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                if !res_layout.is_zero_sized() {
                    em.b.i64_const(0);
                    em.b.local_set(em.v0);
                    emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
                }
            }
            Ok(())
        }
        "widen" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            let source = emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            if res_layout.size == 16 {
                emit_upper_half(em, source);
                emit_store_i64_to_slot(em, res_off + 8, em.v1, 8);
            }
            Ok(())
        }
        "narrow" => emit_narrow_hook(ctx, em, args[0], res),
        "min" | "max" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.local_set(em.v1);
            emit_push_i64_peeled(ctx, em, args[1])?;
            em.b.local_set(em.v2);
            em.b.local_get(em.v1);
            em.b.local_get(em.v2);
            em.b.local_get(em.v1);
            em.b.local_get(em.v2);
            if name == "min" {
                em.b.i64_lt_s();
            } else {
                em.b.i64_gt_s();
            }
            em.b.select();
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        "abs" => {
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.local_tee(em.v1);
            em.b.i64_const(i64::MIN);
            em.b.i64_eq();
            em.b.if_block(BlockType::Empty);
            em.b.unreachable();
            em.b.end();
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                em.b.i64_const(0);
                em.b.local_get(em.v1);
                em.b.i64_sub();
                em.b.local_get(em.v1);
                em.b.local_get(em.v1);
                em.b.i64_const(0);
                em.b.i64_lt_s();
                em.b.select();
                em.b.local_set(em.v0);
                emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            }
            Ok(())
        }
        "bit_and" | "bit_or" | "bit_xor" | "wrapping_add" | "wrapping_sub" | "wrapping_mul"
        | "rotl" | "rotr" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_push_i64_peeled(ctx, em, args[0])?;
            emit_push_i64_peeled(ctx, em, args[1])?;
            match name {
                "bit_and" => em.b.i64_and(),
                "bit_or" => em.b.i64_or(),
                "bit_xor" => em.b.i64_xor(),
                "wrapping_add" => em.b.i64_add(),
                "wrapping_sub" => em.b.i64_sub(),
                "wrapping_mul" => em.b.i64_mul(),
                "rotl" => em.b.i64_rotl(),
                "rotr" => em.b.i64_rotr(),
                _ => unreachable!(),
            }
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        "bit_not" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.i64_const(-1);
            em.b.i64_xor();
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        "shl" | "shr" | "ushr" => {
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.local_set(em.v1);
            emit_push_i64_peeled(ctx, em, args[1])?;
            em.b.local_tee(em.v2);
            em.b.i64_const(64);
            em.b.i64_ge_u();
            em.b.if_block(BlockType::Empty);
            em.b.unreachable();
            em.b.end();
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                em.b.local_get(em.v1);
                em.b.local_get(em.v2);
                match name {
                    "shl" => em.b.i64_shl(),
                    "shr" => em.b.i64_shr_s(),
                    "ushr" => em.b.i64_shr_u(),
                    _ => unreachable!(),
                }
                em.b.local_set(em.v0);
                emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            }
            Ok(())
        }
        "ult" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            em.b.local_get(em.sp());
            emit_push_i64_peeled(ctx, em, args[0])?;
            emit_push_i64_peeled(ctx, em, args[1])?;
            em.b.i64_lt_u();
            em.b.i32_store8(res_off);
            Ok(())
        }
        "pop_count" | "clz" | "ctz" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_push_i64_peeled(ctx, em, args[0])?;
            match name {
                "pop_count" => em.b.i64_popcnt(),
                "clz" => em.b.i64_clz(),
                "ctz" => em.b.i64_ctz(),
                _ => unreachable!(),
            }
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        "checked_add" | "checked_sub" | "checked_mul" | "checked_div" => {
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.local_set(em.v1);
            emit_push_i64_peeled(ctx, em, args[1])?;
            em.b.local_set(em.v2);
            match name {
                "checked_add" => emit_checked_add(&mut em.b, em.v0, em.v1, em.v2, 64, true, false),
                "checked_sub" => emit_checked_sub(&mut em.b, em.v0, em.v1, em.v2, 64, true, false),
                "checked_mul" => emit_checked_mul(
                    &mut em.b, em.v0, em.v1, em.v2, em.v3, em.v4, 64, true, false,
                ),
                "checked_div" => {
                    emit_div_or_mod(&mut em.b, em.v0, em.v1, em.v2, 64, true, false, false)
                }
                _ => unreachable!(),
            }
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            }
            Ok(())
        }
        "saturating_add" | "saturating_sub" | "saturating_mul" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.local_set(em.v1);
            emit_push_i64_peeled(ctx, em, args[1])?;
            em.b.local_set(em.v2);
            match name {
                "saturating_add" => {
                    em.b.local_get(em.v1);
                    em.b.local_get(em.v2);
                    em.b.i64_add();
                    em.b.local_set(em.v0);
                    em.b.local_get(em.v0);
                    em.b.local_get(em.v1);
                    em.b.i64_xor();
                    em.b.local_get(em.v0);
                    em.b.local_get(em.v2);
                    em.b.i64_xor();
                    em.b.i64_and();
                    em.b.i64_const(0);
                    em.b.i64_lt_s();
                    em.b.if_block(BlockType::Empty);
                    em.b.i64_const(i64::MIN);
                    em.b.i64_const(i64::MAX);
                    em.b.local_get(em.v1);
                    em.b.i64_const(0);
                    em.b.i64_lt_s();
                    em.b.select();
                    em.b.local_set(em.v0);
                    em.b.end();
                }
                "saturating_sub" => {
                    em.b.local_get(em.v1);
                    em.b.local_get(em.v2);
                    em.b.i64_sub();
                    em.b.local_set(em.v0);
                    em.b.local_get(em.v1);
                    em.b.local_get(em.v2);
                    em.b.i64_xor();
                    em.b.local_get(em.v1);
                    em.b.local_get(em.v0);
                    em.b.i64_xor();
                    em.b.i64_and();
                    em.b.i64_const(0);
                    em.b.i64_lt_s();
                    em.b.if_block(BlockType::Empty);
                    em.b.i64_const(i64::MIN);
                    em.b.i64_const(i64::MAX);
                    em.b.local_get(em.v1);
                    em.b.i64_const(0);
                    em.b.i64_lt_s();
                    em.b.select();
                    em.b.local_set(em.v0);
                    em.b.end();
                }
                "saturating_mul" => {
                    em.b.local_get(em.v1);
                    em.b.local_get(em.v2);
                    em.b.i64_mul();
                    em.b.local_set(em.v0);
                    em.b.i32_const(0);
                    em.b.local_set(em.p0); // overflow flag
                    em.b.local_get(em.v1);
                    em.b.i64_const(0);
                    em.b.i64_ne();
                    em.b.if_block(BlockType::Empty);
                    em.b.local_get(em.v1);
                    em.b.i64_const(-1);
                    em.b.i64_eq();
                    em.b.if_block(BlockType::Empty);
                    em.b.local_get(em.v2);
                    em.b.i64_const(i64::MIN);
                    em.b.i64_eq();
                    em.b.local_set(em.p0);
                    em.b.else_block();
                    em.b.local_get(em.v0);
                    em.b.local_get(em.v1);
                    em.b.i64_div_s();
                    em.b.local_get(em.v2);
                    em.b.i64_ne();
                    em.b.local_set(em.p0);
                    em.b.end();
                    em.b.end();
                    em.b.local_get(em.p0);
                    em.b.if_block(BlockType::Empty);
                    em.b.i64_const(i64::MIN);
                    em.b.i64_const(i64::MAX);
                    em.b.local_get(em.v1);
                    em.b.local_get(em.v2);
                    em.b.i64_xor();
                    em.b.i64_const(0);
                    em.b.i64_lt_s();
                    em.b.select();
                    em.b.local_set(em.v0);
                    em.b.end();
                }
                _ => unreachable!(),
            }
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        "int_to_flt" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.f64_convert_i64_s();
            em.b.local_set(em.f0);
            emit_store_f64_to_res(em, res_id, em.f0)
        }
        "flt_to_int" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_push_f64_promoted_peeled(ctx, em, args[0])?;
            em.b.local_set(em.f0);
            emit_f64_to_int_sat(&mut em.b, em.f0, em.v0, true);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        "flt_abs" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_push_f64_promoted_peeled(ctx, em, args[0])?;
            em.b.f64_abs();
            em.b.local_set(em.f0);
            emit_store_f64_to_res(em, res_id, em.f0)
        }
        "flt_bits" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_push_f64_promoted_peeled(ctx, em, args[0])?;
            em.b.i64_reinterpret_f64();
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        "flt_from_bits" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.f64_reinterpret_i64();
            em.b.local_set(em.f0);
            emit_store_f64_to_res(em, res_id, em.f0)
        }
        "is_nan" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            emit_push_f64_promoted_peeled(ctx, em, args[0])?;
            em.b.local_set(em.f0);
            em.b.local_get(em.sp());
            em.b.local_get(em.f0);
            em.b.local_get(em.f0);
            em.b.f64_ne();
            em.b.i32_store8(res_off);
            Ok(())
        }
        "is_inf" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            emit_push_f64_promoted_peeled(ctx, em, args[0])?;
            em.b.f64_abs();
            em.b.i64_reinterpret_f64();
            em.b.local_set(em.v0);
            em.b.local_get(em.sp());
            em.b.local_get(em.v0);
            em.b.i64_const(0x7ff0_0000_0000_0000);
            em.b.i64_eq();
            em.b.i32_store8(res_off);
            Ok(())
        }
        "flt_is_finite" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            emit_push_f64_promoted_peeled(ctx, em, args[0])?;
            em.b.f64_abs();
            em.b.i64_reinterpret_f64();
            em.b.local_set(em.v0);
            em.b.local_get(em.sp());
            em.b.local_get(em.v0);
            em.b.i64_const(0x7ff0_0000_0000_0000);
            em.b.i64_lt_u();
            em.b.i32_store8(res_off);
            Ok(())
        }
        "chr_to_int" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_off = em.local_off(res_id)?;
            let res_layout = em.local_layout(res_id)?;
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.local_set(em.v0);
            emit_store_i64_to_slot(em, res_off, em.v0, res_layout.size);
            Ok(())
        }
        "int_to_chr" => {
            emit_push_i64_peeled(ctx, em, args[0])?;
            em.b.local_tee(em.v0);
            em.b.i64_const(0x10_FFFF);
            em.b.i64_gt_u();
            em.b.if_block(BlockType::Empty);
            em.b.unreachable();
            em.b.end();
            em.b.local_get(em.v0);
            em.b.i64_const(0xD800);
            em.b.i64_sub();
            em.b.i64_const(0x0800);
            em.b.i64_lt_u();
            em.b.if_block(BlockType::Empty);
            em.b.unreachable();
            em.b.end();
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                emit_store_i64_to_slot(em, res_off, em.v0, 4);
            }
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("runtime hook '.{other}' is unsupported on this 32-bit target"),
        )),
    }
}

/// Sets `v1` to the upper half of the integer in `v0`.
fn emit_upper_half(em: &mut WasmRoutineEmitter<'_>, layout: TypeLayout) {
    if matches!(layout.class, ValueClass::Int { signed: true, .. }) {
        em.b.local_get(em.v0);
        em.b.i64_const(63);
        em.b.i64_shr_s();
    } else {
        em.b.i64_const(0);
    }
    em.b.local_set(em.v1);
}

/// Narrows from or to a 128-bit integer.
fn emit_narrow_wide(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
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
        emit_push_wide(ctx, em, source)?;
        em.b.local_set(em.v1);
        em.b.local_set(em.v0);
    } else {
        emit_push_i64_peeled(ctx, em, source)?;
        em.b.local_set(em.v0);
        emit_upper_half(em, from_layout);
    }

    em.b.i32_const(0);
    if from_signed != to_signed {
        em.b.local_get(em.v1);
        em.b.i64_const(0);
        em.b.i64_lt_s();
        em.b.i32_or();
    }
    if let ValueClass::Int { bits, signed } = rec.ok_layout.class {
        // The value fits when its lowest bits, extended again, give it back.
        em.b.local_get(em.v0);
        emit_canonicalize_top_i64(&mut em.b, bits, signed);
        em.b.local_tee(em.v2);
        em.b.local_get(em.v0);
        em.b.i64_ne();
        em.b.i32_or();
        if signed {
            em.b.local_get(em.v2);
            em.b.i64_const(63);
            em.b.i64_shr_s();
        } else {
            em.b.i64_const(0);
        }
        em.b.local_get(em.v1);
        em.b.i64_ne();
        em.b.i32_or();
    }
    em.b.local_set(em.p0);
    em.b.local_get(em.sp());
    em.b.local_get(em.p0);
    em.b.i32_store8(offset);

    let payload = offset + rec.payload_offset as u32;
    em.b.local_get(em.p0);
    em.b.if_block(BlockType::Empty);
    for (index, layout) in [rec.err_layout, rec.ok_layout].into_iter().enumerate() {
        if index == 1 {
            em.b.else_block();
        }
        emit_store_i64_to_slot(em, payload, em.v0, layout.size);
        if layout.size == 16 {
            emit_store_i64_to_slot(em, payload + 8, em.v1, 8);
        }
    }
    em.b.end();
    Ok(())
}

fn emit_narrow_hook(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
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

    emit_push_i64_peeled(ctx, em, arg_id)?;
    em.b.local_set(em.v0);

    // Compute `failed: i32` in `em.p0`.
    em.b.i32_const(0);
    em.b.local_set(em.p0);
    match (src_signed, dst_signed) {
        (true, true) => {
            if dst_bits < src_bits {
                let (min_v, max_v) = signed_bounds(dst_bits);
                em.b.local_get(em.v0);
                em.b.i64_const(min_v);
                em.b.i64_lt_s();
                em.b.local_get(em.v0);
                em.b.i64_const(max_v);
                em.b.i64_gt_s();
                em.b.i32_add();
                em.b.local_set(em.p0);
            }
        }
        (false, false) => {
            if dst_bits < src_bits {
                em.b.local_get(em.v0);
                em.b.i64_const(unsigned_max(dst_bits) as i64);
                em.b.i64_gt_u();
                em.b.local_set(em.p0);
            }
        }
        (true, false) => {
            em.b.local_get(em.v0);
            em.b.i64_const(0);
            em.b.i64_lt_s();
            if dst_bits < 64 {
                em.b.local_get(em.v0);
                em.b.i64_const(unsigned_max(dst_bits) as i64);
                em.b.i64_gt_u();
                em.b.i32_add();
            }
            em.b.local_set(em.p0);
        }
        (false, true) => {
            let (_, max_s) = signed_bounds(dst_bits);
            em.b.local_get(em.v0);
            em.b.i64_const(max_s);
            em.b.i64_gt_u();
            em.b.local_set(em.p0);
        }
    }

    let pay_off = res_off + rec.payload_offset as u32;
    em.b.local_get(em.p0);
    em.b.if_block(BlockType::Empty);
    em.b.local_get(em.sp());
    em.b.i32_const(1);
    em.b.i32_store8(res_off);
    emit_store_i64_to_slot(em, pay_off, em.v0, rec.err_layout.size);
    em.b.else_block();
    em.b.local_get(em.sp());
    em.b.i32_const(0);
    em.b.i32_store8(res_off);
    emit_store_i64_to_slot(em, pay_off, em.v0, rec.ok_layout.size);
    em.b.end();
    Ok(())
}

fn emit_terminator(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    term: &LoweredTerminator,
    depth_to_dispatch: u32,
    depth_to_exit: u32,
) -> BackendResult<()> {
    match term {
        LoweredTerminator::Jump { target } => {
            let idx = em.block_idx(*target)?;
            em.b.i32_const(idx as i32);
            em.b.local_set(em.pc.unwrap());
            em.b.br(depth_to_dispatch);
            Ok(())
        }
        LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        } => {
            let then_idx = em.block_idx(*then_block)?;
            let else_idx = em.block_idx(*else_block)?;
            em.b.i32_const(then_idx as i32);
            em.b.i32_const(else_idx as i32);
            emit_push_i64_peeled(ctx, em, *condition)?;
            em.b.i64_const(0);
            em.b.i64_ne();
            em.b.select();
            em.b.local_set(em.pc.unwrap());
            em.b.br(depth_to_dispatch);
            Ok(())
        }
        LoweredTerminator::Switch {
            scrutinee,
            cases,
            default,
        } => emit_switch(ctx, em, *scrutinee, cases, *default, depth_to_dispatch),
        LoweredTerminator::Return { value } => {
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

            if let Some(rec) = em.sig.recover_layout.clone() {
                // sret_ptr is always Wasm param 0.
                em.b.local_get(0);
                em.b.i32_const(0);
                em.b.i32_store8(0);
                if let Some(val_id) = value {
                    if rec.ok_layout.size > 0 {
                        em.b.local_get(0);
                        if rec.payload_offset > 0 {
                            em.b.i32_const(rec.payload_offset as i32);
                            em.b.i32_add();
                        }
                        em.b.local_set(em.p0);
                        emit_copy_local_to_addr_local(
                            ctx,
                            em,
                            *val_id,
                            em.p0,
                            ret_is_bor,
                            rec.ok_layout.size,
                        )?;
                    }
                }
                em.b.br(depth_to_exit);
                return Ok(());
            }

            if em.sig.has_sret {
                if let Some(val_id) = value {
                    let size = em.sig.return_layout.size;
                    em.b.local_get(0);
                    em.b.local_set(em.p0);
                    emit_copy_local_to_addr_local(ctx, em, *val_id, em.p0, false, size)?;
                }
                em.b.br(depth_to_exit);
                return Ok(());
            }

            if let Some(ret_wt) = em.sig.return_wasm_type {
                let ret_local = em.ret_val.unwrap();
                if let Some(val_id) = value {
                    if ret_is_bor {
                        let val_off = em.local_off(*val_id)?;
                        em.b.local_get(em.sp());
                        em.b.i32_load(val_off);
                        em.b.local_set(ret_local);
                    } else {
                        match ret_wt {
                            ValType::I32 => {
                                emit_push_i64_peeled(ctx, em, *val_id)?;
                                em.b.i32_wrap_i64();
                                em.b.local_set(ret_local);
                            }
                            ValType::I64 => {
                                emit_push_i64_peeled(ctx, em, *val_id)?;
                                em.b.local_set(ret_local);
                            }
                            ValType::F32 => {
                                emit_push_f32_peeled(ctx, em, *val_id)?;
                                em.b.local_set(ret_local);
                            }
                            ValType::F64 => {
                                emit_push_f64_peeled(ctx, em, *val_id)?;
                                em.b.local_set(ret_local);
                            }
                        }
                    }
                }
            }
            em.b.br(depth_to_exit);
            Ok(())
        }
        LoweredTerminator::Report { value } => {
            let rec = em.sig.recover_layout.clone().ok_or_else(|| {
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

            em.b.local_get(0);
            em.b.i32_const(1);
            em.b.i32_store8(0);
            if let Some(val_id) = value {
                if rec.err_layout.size > 0 {
                    em.b.local_get(0);
                    if rec.payload_offset > 0 {
                        em.b.i32_const(rec.payload_offset as i32);
                        em.b.i32_add();
                    }
                    em.b.local_set(em.p0);
                    emit_copy_local_to_addr_local(
                        ctx,
                        em,
                        *val_id,
                        em.p0,
                        err_is_bor,
                        rec.err_layout.size,
                    )?;
                }
            }
            em.b.br(depth_to_exit);
            Ok(())
        }
        LoweredTerminator::Panic { .. } | LoweredTerminator::Unreachable => {
            em.b.unreachable();
            Ok(())
        }
    }
}

fn emit_switch(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    scrutinee: LoweredLocalId,
    cases: &[(LoweredSwitchCase, LoweredBlockId)],
    default: Option<LoweredBlockId>,
    depth_to_dispatch: u32,
) -> BackendResult<()> {
    let pc_local = em.pc.unwrap();
    if cases.is_empty() {
        if let Some(def_blk) = default {
            let idx = em.block_idx(def_blk)?;
            em.b.i32_const(idx as i32);
            em.b.local_set(pc_local);
            em.b.br(depth_to_dispatch);
        } else {
            em.b.unreachable();
        }
        return Ok(());
    }

    let is_entry = cases
        .iter()
        .any(|(c, _)| matches!(c, LoweredSwitchCase::EntryVariant { .. }));

    if is_entry {
        let val_ty = emit_push_value_addr(ctx, em, scrutinee)?;
        em.b.local_tee(em.p1);
        let ent = ctx.layout.entry_layout(val_ty)?;
        em.b.i64_load(ent.tag_offset as u32);
        em.b.local_set(em.v0);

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
            let target_idx = em.block_idx(*target)?;
            em.b.local_get(em.v0);
            em.b.i64_const(v.tag);
            em.b.i64_eq();
            em.b.if_block(BlockType::Empty);
            if let (Some(bind_local), Some(pl)) = (payload_binding, v.payload_layout) {
                if pl.size > 0 {
                    let dst_off = em.local_off(*bind_local)?;
                    em.push_slot_addr(dst_off);
                    em.b.local_get(em.p1);
                    if v.payload_offset > 0 {
                        em.b.i32_const(v.payload_offset as i32);
                        em.b.i32_add();
                    }
                    em.b.i32_const(pl.size as i32);
                    em.b.call(FUNC_MEMCPY);
                }
            }
            em.b.i32_const(target_idx as i32);
            em.b.local_set(pc_local);
            em.b.br(depth_to_dispatch + 1);
            em.b.end();
        }
    } else {
        emit_push_i64_peeled(ctx, em, scrutinee)?;
        em.b.local_set(em.v0);
        for (case, target) in cases {
            let LoweredSwitchCase::Int(val) = case else {
                continue;
            };
            let target_idx = em.block_idx(*target)?;
            em.b.local_get(em.v0);
            em.b.i64_const(*val);
            em.b.i64_eq();
            em.b.if_block(BlockType::Empty);
            em.b.i32_const(target_idx as i32);
            em.b.local_set(pc_local);
            em.b.br(depth_to_dispatch + 1);
            em.b.end();
        }
    }

    if let Some(def_blk) = default {
        let idx = em.block_idx(def_blk)?;
        em.b.i32_const(idx as i32);
        em.b.local_set(pc_local);
        em.b.br(depth_to_dispatch);
    } else {
        em.b.unreachable();
    }
    Ok(())
}

/// Emits queued aggregate comparison helpers `(lhs: i32, rhs: i32) -> i32 (-1, 0, 1, 2=unordered)`.
pub fn emit_all_cmp_helpers(ctx: &mut WasmModuleContext<'_>) -> BackendResult<()> {
    let mut idx = 0;
    while idx < ctx.pending_cmp_types.len() {
        let (type_id, fidx) = ctx.pending_cmp_types[idx];
        idx += 1;
        let body = emit_cmp_type_helper(ctx, type_id)?;
        ctx.builder.define_func_body(fidx, body);
    }
    Ok(())
}

fn emit_cmp_type_helper(
    ctx: &mut WasmModuleContext<'_>,
    type_id: LoweredTypeId,
) -> BackendResult<Vec<u8>> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let ty = ctx.workspace.type_table().get(resolved).cloned();

    // Params: 0 = lhs_ptr (i32), 1 = rhs_ptr (i32)
    let mut b = WasmBody::new(2);
    let c0 = b.add_local(ValType::I32);
    let c1 = b.add_local(ValType::I32);
    let c2 = b.add_local(ValType::I32);
    let l0 = b.add_local(ValType::I64);
    let l1 = b.add_local(ValType::I64);
    let fl0 = b.add_local(ValType::F64);
    let fl1 = b.add_local(ValType::F64);

    match ty {
        Some(LoweredType::Record { .. }) => {
            let rec = ctx.layout.record_layout(type_id)?;
            for field in &rec.fields {
                emit_cmp_at_offset(
                    ctx,
                    &mut b,
                    field.type_id,
                    field.offset as u32,
                    c0,
                    l0,
                    l1,
                    fl0,
                    fl1,
                )?;
            }
            b.i32_const(0);
        }
        Some(LoweredType::Entry { .. }) => {
            let ent = ctx.layout.entry_layout(type_id)?;
            let monotonic = ent
                .variants
                .iter()
                .enumerate()
                .all(|(i, v)| v.tag == i as i64);
            b.local_get(0);
            b.i64_load(ent.tag_offset as u32);
            b.local_set(l0);
            b.local_get(1);
            b.i64_load(ent.tag_offset as u32);
            b.local_set(l1);

            b.local_get(l0);
            b.local_get(l1);
            b.i64_ne();
            b.if_block(BlockType::Empty);
            if monotonic {
                b.i32_const(-1);
                b.i32_const(1);
                b.local_get(l0);
                b.local_get(l1);
                b.i64_lt_s();
                b.select();
                b.ret();
            } else {
                let emit_rank = |b: &mut WasmBody, tag_l: u32, rank_c: u32| {
                    b.i32_const(0);
                    b.local_set(rank_c);
                    for (rank, v) in ent.variants.iter().enumerate() {
                        b.local_get(tag_l);
                        b.i64_const(v.tag);
                        b.i64_eq();
                        b.if_block(BlockType::Empty);
                        b.i32_const(rank as i32);
                        b.local_set(rank_c);
                        b.end();
                    }
                };
                emit_rank(&mut b, l0, c0);
                emit_rank(&mut b, l1, c1);
                b.i32_const(-1);
                b.i32_const(1);
                b.local_get(c0);
                b.local_get(c1);
                b.i32_lt_u();
                b.select();
                b.ret();
            }
            b.end();

            for v in &ent.variants {
                let Some(pay_ty) = v.payload_type else {
                    continue;
                };
                b.local_get(l0);
                b.i64_const(v.tag);
                b.i64_eq();
                b.if_block(BlockType::Empty);
                emit_cmp_at_offset(
                    ctx,
                    &mut b,
                    pay_ty,
                    v.payload_offset as u32,
                    c0,
                    l0,
                    l1,
                    fl0,
                    fl1,
                )?;
                b.i32_const(0);
                b.ret();
                b.end();
            }
            b.i32_const(0);
        }
        Some(LoweredType::Optional { inner }) => {
            let shell = ctx.layout.shell_layout(resolved)?;
            emit_cmp_shell(
                ctx,
                &mut b,
                Some(inner),
                shell.payload_offset as u32,
                c0,
                c1,
                l0,
                l1,
                fl0,
                fl1,
            )?;
        }
        Some(LoweredType::Error { inner }) => {
            let shell = ctx.layout.shell_layout(resolved)?;
            emit_cmp_shell(
                ctx,
                &mut b,
                inner,
                shell.payload_offset as u32,
                c0,
                c1,
                l0,
                l1,
                fl0,
                fl1,
            )?;
        }
        Some(LoweredType::Array {
            element_type,
            size: Some(len),
        }) => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            if len == 0 || elem_layout.is_zero_sized() {
                b.i32_const(0);
            } else {
                let elem_stride = elem_layout.stride() as i32;
                let elem_cmp = ctx.queue_cmp_type(element_type)?;
                b.i32_const(0);
                b.local_set(c1); // loop index
                b.block(BlockType::Empty);
                b.loop_block(BlockType::Empty);
                b.local_get(c1);
                b.i32_const(len as i32);
                b.i32_ge_u();
                b.br_if(1);
                b.local_get(c1);
                b.i32_const(elem_stride);
                b.i32_mul();
                b.local_set(c2);
                b.local_get(0);
                b.local_get(c2);
                b.i32_add();
                b.local_get(1);
                b.local_get(c2);
                b.i32_add();
                b.call(elem_cmp);
                b.local_tee(c0);
                b.i32_const(0);
                b.i32_ne();
                b.if_block(BlockType::Empty);
                b.local_get(c0);
                b.ret();
                b.end();
                b.local_get(c1);
                b.i32_const(1);
                b.i32_add();
                b.local_set(c1);
                b.br(0);
                b.end();
                b.end();
                b.i32_const(0);
            }
        }
        Some(LoweredType::Routine(_)) => {
            // Compare (table_idx: u32, env_ptr: u32).
            for off in [0u32, 4u32] {
                b.local_get(0);
                b.i32_load(off);
                b.local_set(c0);
                b.local_get(1);
                b.i32_load(off);
                b.local_set(c1);
                b.local_get(c0);
                b.local_get(c1);
                b.i32_ne();
                b.if_block(BlockType::Empty);
                b.i32_const(-1);
                b.i32_const(1);
                b.local_get(c0);
                b.local_get(c1);
                b.i32_lt_u();
                b.select();
                b.ret();
                b.end();
            }
            b.i32_const(0);
        }
        Some(LoweredType::Borrowed { inner, .. })
        | Some(LoweredType::Pointer {
            target: inner,
            raw: false,
            weak: false,
            ..
        }) => {
            let child_fidx = ctx.queue_cmp_type(inner)?;
            b.local_get(0);
            b.i32_load(0);
            b.local_get(1);
            b.i32_load(0);
            b.call(child_fidx);
        }
        Some(LoweredType::Pointer { .. }) | Some(LoweredType::Builtin(_)) => {
            emit_cmp_scalar_at_offset(ctx, &mut b, resolved, 0, l0, l1, fl0, fl1)?;
            b.i32_const(0);
        }
        other => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("unsupported comparator type {other:?} on this 32-bit target"),
            ));
        }
    }

    Ok(b.finish())
}

#[allow(clippy::too_many_arguments)]
fn emit_cmp_shell(
    ctx: &mut WasmModuleContext<'_>,
    b: &mut WasmBody,
    inner: Option<LoweredTypeId>,
    payload_offset: u32,
    c0: u32,
    c1: u32,
    l0: u32,
    l1: u32,
    fl0: u32,
    fl1: u32,
) -> BackendResult<()> {
    b.local_get(0);
    b.i32_load8_u(0);
    b.local_set(c0);
    b.local_get(1);
    b.i32_load8_u(0);
    b.local_set(c1);
    b.local_get(c0);
    b.local_get(c1);
    b.i32_ne();
    b.if_block(BlockType::Empty);
    // Some/Err (tag 1) orders before Nil (tag 0): lhs > rhs yields -1, lhs < rhs yields +1.
    b.i32_const(-1);
    b.i32_const(1);
    b.local_get(c0);
    b.local_get(c1);
    b.i32_gt_u();
    b.select();
    b.ret();
    b.end();

    if let Some(inner_ty) = inner {
        b.local_get(c0);
        b.i32_const(0);
        b.i32_ne();
        b.if_block(BlockType::Empty);
        emit_cmp_at_offset(ctx, b, inner_ty, payload_offset, c0, l0, l1, fl0, fl1)?;
        b.end();
    }
    b.i32_const(0);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_cmp_scalar_at_offset(
    ctx: &mut WasmModuleContext<'_>,
    b: &mut WasmBody,
    resolved_ty: LoweredTypeId,
    offset: u32,
    l0: u32,
    l1: u32,
    fl0: u32,
    fl1: u32,
) -> BackendResult<()> {
    let layout = ctx.layout.layout_of(resolved_ty)?;
    if layout.is_zero_sized() {
        return Ok(());
    }
    let ty = ctx.workspace.type_table().get(resolved_ty).cloned();
    match layout.class {
        ValueClass::Int { signed, .. } => {
            b.local_get(0);
            emit_load_i64_from_top_addr(b, layout, offset);
            b.local_set(l0);
            b.local_get(1);
            emit_load_i64_from_top_addr(b, layout, offset);
            b.local_set(l1);
            b.local_get(l0);
            b.local_get(l1);
            b.i64_ne();
            b.if_block(BlockType::Empty);
            b.i32_const(-1);
            b.i32_const(1);
            b.local_get(l0);
            b.local_get(l1);
            if signed {
                b.i64_lt_s();
            } else {
                b.i64_lt_u();
            }
            b.select();
            b.ret();
            b.end();
        }
        ValueClass::Bool | ValueClass::Char | ValueClass::Ptr => {
            b.local_get(0);
            emit_load_i64_from_top_addr(b, layout, offset);
            b.local_set(l0);
            b.local_get(1);
            emit_load_i64_from_top_addr(b, layout, offset);
            b.local_set(l1);
            b.local_get(l0);
            b.local_get(l1);
            b.i64_ne();
            b.if_block(BlockType::Empty);
            b.i32_const(-1);
            b.i32_const(1);
            b.local_get(l0);
            b.local_get(l1);
            b.i64_lt_u();
            b.select();
            b.ret();
            b.end();
        }
        ValueClass::Float { bits } => {
            b.local_get(0);
            if bits == 32 {
                b.f32_load(offset);
                b.f64_promote_f32();
            } else {
                b.f64_load(offset);
            }
            b.local_set(fl0);
            b.local_get(1);
            if bits == 32 {
                b.f32_load(offset);
                b.f64_promote_f32();
            } else {
                b.f64_load(offset);
            }
            b.local_set(fl1);

            // Return 2 (unordered) if either operand is NaN.
            b.local_get(fl0);
            b.local_get(fl0);
            b.f64_ne();
            b.local_get(fl1);
            b.local_get(fl1);
            b.f64_ne();
            b.i32_add();
            b.if_block(BlockType::Empty);
            b.i32_const(2);
            b.ret();
            b.end();

            b.local_get(fl0);
            b.local_get(fl1);
            b.f64_ne();
            b.if_block(BlockType::Empty);
            b.i32_const(-1);
            b.i32_const(1);
            b.local_get(fl0);
            b.local_get(fl1);
            b.f64_lt();
            b.select();
            b.ret();
            b.end();
        }
        ValueClass::Void => {}
        ValueClass::Aggregate if wide::signedness(ty.as_ref()).is_some() => {
            let compare = ctx.support(wide::COMPARE)?;
            for operand in [0, 1] {
                for half in [0, 8] {
                    b.local_get(operand);
                    b.i64_load(offset + half);
                }
            }
            b.i64_const(i64::from(wide::signedness(ty.as_ref()) == Some(true)));
            b.call(compare);
            b.local_tee(l0);
            b.i64_const(0);
            b.i64_ne();
            b.if_block(BlockType::Empty);
            b.local_get(l0);
            b.i32_wrap_i64();
            b.ret();
            b.end();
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

#[allow(clippy::too_many_arguments)]
fn emit_cmp_at_offset(
    ctx: &mut WasmModuleContext<'_>,
    b: &mut WasmBody,
    ty: LoweredTypeId,
    offset: u32,
    c0: u32,
    l0: u32,
    l1: u32,
    fl0: u32,
    fl1: u32,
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
            let child_fidx = ctx.queue_cmp_type(inner)?;
            b.local_get(0);
            b.i32_load(offset);
            b.local_get(1);
            b.i32_load(offset);
            b.call(child_fidx);
            b.local_tee(c0);
            b.i32_const(0);
            b.i32_ne();
            b.if_block(BlockType::Empty);
            b.local_get(c0);
            b.ret();
            b.end();
            Ok(())
        }
        Some(LoweredType::Builtin(_)) | Some(LoweredType::Pointer { .. }) => {
            emit_cmp_scalar_at_offset(ctx, b, resolved, offset, l0, l1, fl0, fl1)
        }
        _ => {
            let helper_fidx = ctx.queue_cmp_type(ty)?;
            b.local_get(0);
            if offset > 0 {
                b.i32_const(offset as i32);
                b.i32_add();
            }
            b.local_get(1);
            if offset > 0 {
                b.i32_const(offset as i32);
                b.i32_add();
            }
            b.call(helper_fidx);
            b.local_tee(c0);
            b.i32_const(0);
            b.i32_ne();
            b.if_block(BlockType::Empty);
            b.local_get(c0);
            b.ret();
            b.end();
            Ok(())
        }
    }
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
