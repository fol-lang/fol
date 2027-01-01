//! Entry wrapper (`main`), global initializer (`__fol_init_globals`), and indirect-call thunks.

use super::emit::{
    mem_rbp, mem_rip_sym, mem_rsp, reg32, reg64, reg_xmm, FnBuilder, R10, R11, R12, R8, R9, RAX,
    RBP, RBX, RCX, RDI, RDX, RSI, RSP, SYSV_GPR_ARGS,
};
use super::finish::add_helper;
use super::instr::{
    emit_deep_clone_value_at, emit_drop_value_at, emit_rc_inc_value_at, emit_store_operand_to_mem,
    type_needs_clone, type_needs_drop,
};
use super::machine::{shape_of, CallShape};
use super::{make_asma_function, return_is_int_type, ModuleContext};
use crate::direct::layout::{
    align_up, checked_align_up, ParamLoc, ReturnLoc, RoutineAbi, TypeLayout, ValueClass,
};
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::{DataItem, Function, Operand};
use fol_lower::{
    LoweredBuiltinType, LoweredGlobalId, LoweredGlobalInit, LoweredOperand, LoweredRoutineId,
    LoweredRoutineType, LoweredType, LoweredTypeId,
};
use fol_types::tables::HashSet;
use fol_types::{FloatWidth, IntWidth};

pub fn emit_all_thunks(ctx: &mut ModuleContext<'_>) -> BackendResult<()> {
    let routine_ids: Vec<LoweredRoutineId> = ctx.routine_thunks.iter().copied().collect();
    for rid in routine_ids {
        emit_routine_thunk(ctx, rid)?;
    }
    let closure_specs: Vec<(LoweredRoutineId, usize)> =
        ctx.closure_thunks.iter().copied().collect();
    for (rid, env_len) in closure_specs {
        emit_closure_thunk(ctx, rid, env_len)?;
        let func = emit_closure_drop(ctx, rid, env_len)?;
        add_helper(ctx, func, CallShape::of(1, false));
    }
    let spawn_ids: Vec<LoweredRoutineId> = ctx.spawn_thunks.iter().copied().collect();
    for rid in spawn_ids {
        let func = emit_spawn_thunk(ctx, rid)?;
        ctx.text.functions.push(func);
    }
    let async_ids: Vec<LoweredRoutineId> = ctx.async_thunks.iter().copied().collect();
    for rid in async_ids {
        let func = emit_async_thunk(ctx, rid)?;
        ctx.text.functions.push(func);
    }
    let env_ids: Vec<LoweredRoutineId> = ctx.env_drops.iter().copied().collect();
    for rid in env_ids {
        let func = emit_env_drop(ctx, rid)?;
        ctx.text.functions.push(func);
    }
    Ok(())
}

fn emit_unpack_env_args(
    b: &mut FnBuilder,
    callee_abi: &RoutineAbi,
    env_fields: &[(u64, TypeLayout)],
) {
    // 1. Outgoing stack arguments.
    for (idx, param) in callee_abi.params.iter().enumerate() {
        let ParamLoc::StackArg(callee_rbp_off) = param.loc else {
            continue;
        };
        let rsp_off = callee_rbp_off - 16;
        let (field_off, field_layout) = env_fields[idx];
        if param.by_ptr {
            b.lea_base(RAX, RBX, field_off as i64);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(rsp_off, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        } else if let ValueClass::Float { bits } = field_layout.class {
            b.load_xmm_from_mem(0, RBX, field_off as i64, bits);
            b.store_xmm_to_mem(RSP, rsp_off, 0, bits);
        } else {
            b.load_from_mem(RAX, RBX, field_off as i64, field_layout);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(rsp_off, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        }
    }

    // 2. Outgoing XMM arguments.
    for (idx, param) in callee_abi.params.iter().enumerate() {
        let ParamLoc::RegXmm(xmm_idx) = param.loc else {
            continue;
        };
        let (field_off, _) = env_fields[idx];
        let bits = match param.layout.class {
            ValueClass::Float { bits } => bits,
            _ => 64,
        };
        b.load_xmm_from_mem(xmm_idx, RBX, field_off as i64, bits);
    }

    // 3. Outgoing GPR arguments.
    for (idx, param) in callee_abi.params.iter().enumerate() {
        let ParamLoc::RegGpr(gpr_idx) = param.loc else {
            continue;
        };
        let reg = SYSV_GPR_ARGS[gpr_idx as usize];
        let (field_off, field_layout) = env_fields[idx];
        if param.by_ptr {
            b.lea_base(reg, RBX, field_off as i64);
        } else {
            b.load_from_mem(reg, RBX, field_off as i64, field_layout);
        }
    }
}

/// Emits the function that drops the arguments of a task that never started.
fn emit_env_drop(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
) -> BackendResult<Function> {
    let abi = ctx.layout.routine_abi(ctx.routine(routine_id)?)?;
    let (env_size, env_align, env_fields) = ctx.spawn_env_layout(&abi.params)?;
    let name = ModuleContext::env_drop_symbol(routine_id);
    let mut b = FnBuilder::new(&name);
    b.emit_prologue(0);
    b.mov_rr(RBX, RDI);
    for (param, &(offset, layout)) in abi.params.iter().zip(&env_fields) {
        if param.is_mutex {
            b.load_from_mem(RDI, RBX, offset as i64, layout);
            b.call_sym("fol_rt_mutex_drop");
        } else if type_needs_drop(ctx, param.type_id)? {
            b.lea_base(R10, RBX, offset as i64);
            emit_drop_value_at(ctx, &mut b, param.type_id, R10)?;
        }
    }
    emit_free_env(&mut b, env_size, env_align);
    b.emit_epilogue(0);
    Ok(make_asma_function(name, false, b.items))
}

/// Frees the argument block at `RBX`.
fn emit_free_env(b: &mut FnBuilder, env_size: u64, env_align: u64) {
    if env_size > 0 {
        b.mov_rr(RDI, RBX);
        b.mov_ri(RSI, env_size as i64);
        b.mov_ri(RDX, env_align.max(1) as i64);
        b.call_sym("fol_rt_free");
    }
}

/// Moves the argument block at `RBX` to the stack at `env_off` and frees it.
fn emit_move_env_to_stack(b: &mut FnBuilder, env_off: i64, env_size: u64, env_align: u64) {
    b.lea_rbp(R10, env_off);
    b.emit_copy_bytes(R10, RBX, env_size);
    emit_free_env(b, env_size, env_align);
    b.lea_rbp(RBX, env_off);
}

fn emit_spawn_thunk(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
) -> BackendResult<Function> {
    let routine = ctx.routine(routine_id)?;
    let callee_abi = ctx.layout.routine_abi(routine)?;
    let target_sym = ctx.routine_symbol(routine_id)?;
    let thunk_name = ModuleContext::spawn_thunk_symbol(routine_id);
    let sig_id = routine.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("spawn callee '{}' missing signature", routine.name),
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let (ret_ty, err_ty) = match ctx.workspace.type_table().get(resolved_sig) {
        Some(LoweredType::Routine(sig)) => (sig.return_type, sig.error_type),
        _ => (None, None),
    };
    let (env_size, env_align, env_fields) = ctx.spawn_env_layout(&callee_abi.params)?;

    let sret_bytes = if callee_abi.has_sret {
        align_up(callee_abi.return_layout.size.max(1), 16)
    } else {
        0
    };
    let sret_off = -((16 + sret_bytes) as i64);
    let moves_env = ctx.contained_cleanup && env_size > 0;
    let env_bytes = if moves_env { align_up(env_size, 16) } else { 0 };
    let frame_size = sret_bytes + env_bytes;

    let mut b = FnBuilder::new(thunk_name.clone());
    b.emit_prologue(frame_size);
    b.mov_rr(RBX, RDI);
    if moves_env {
        emit_move_env_to_stack(&mut b, -((16 + frame_size) as i64), env_size, env_align);
    }

    let out_stack = align_up(callee_abi.stack_arg_bytes, 16);
    if out_stack > 0 {
        b.emit_sub_rsp(out_stack);
    }
    emit_unpack_env_args(&mut b, &callee_abi, &env_fields);
    if callee_abi.has_sret {
        b.lea_rbp(RDI, sret_off);
    }
    b.call_sym(target_sym);
    if out_stack > 0 {
        b.emit_add_rsp(out_stack);
    }

    // Drop any ignored return value produced by the spawned routine.
    if callee_abi.has_sret {
        if let Some(et) = err_ty {
            let rec = ctx.layout.recover_layout(ret_ty, et)?;
            let ok_rc = ret_ty
                .map(|t| type_needs_drop(ctx, t))
                .transpose()?
                .unwrap_or(false);
            let err_rc = type_needs_drop(ctx, et)?;
            if ok_rc || err_rc {
                let err_lbl = b.fresh_label("spn_ign_e");
                let done_lbl = b.fresh_label("spn_ign_d");
                b.emit2(
                    "cmp",
                    Operand::Mem(mem_rbp(sret_off, Some(8))),
                    Operand::Imm(0),
                );
                b.jcc_label("jne", err_lbl.clone());
                if let Some(ot) = ret_ty {
                    if ok_rc {
                        b.lea_rbp(R10, sret_off + rec.payload_offset as i64);
                        emit_drop_value_at(ctx, &mut b, ot, R10)?;
                    }
                }
                b.jmp_label(done_lbl.clone());
                b.label(err_lbl);
                if err_rc {
                    b.lea_rbp(R10, sret_off + rec.payload_offset as i64);
                    emit_drop_value_at(ctx, &mut b, et, R10)?;
                }
                b.label(done_lbl);
            }
        } else if let Some(rt) = ret_ty {
            if type_needs_drop(ctx, rt)? {
                b.lea_rbp(R10, sret_off);
                emit_drop_value_at(ctx, &mut b, rt, R10)?;
            }
        }
    } else if callee_abi.return_loc == ReturnLoc::GprRax {
        if let Some(rt) = ret_ty {
            if type_needs_drop(ctx, rt)? {
                b.emit_sub_rsp(16);
                b.store_gpr_to_mem(RSP, 0, RAX, 8);
                b.mov_rr(R10, RSP);
                emit_drop_value_at(ctx, &mut b, rt, R10)?;
                b.emit_add_rsp(16);
            }
        }
    }

    if !moves_env {
        emit_free_env(&mut b, env_size, env_align);
    }

    b.emit_epilogue(frame_size);
    Ok(make_asma_function(thunk_name, false, b.items))
}

fn emit_async_thunk(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
) -> BackendResult<Function> {
    let routine = ctx.routine(routine_id)?;
    let callee_abi = ctx.layout.routine_abi(routine)?;
    let target_sym = ctx.routine_symbol(routine_id)?;
    let thunk_name = ModuleContext::async_thunk_symbol(routine_id);
    let (env_size, env_align, env_fields) = ctx.spawn_env_layout(&callee_abi.params)?;

    let moves_env = ctx.contained_cleanup && env_size > 0;
    let frame_size = if moves_env { align_up(env_size, 16) } else { 0 };

    let mut b = FnBuilder::new(thunk_name.clone());
    b.emit_prologue(frame_size);
    b.mov_rr(RBX, RDI);
    b.mov_rr(R12, RSI);
    if moves_env {
        emit_move_env_to_stack(&mut b, -((16 + frame_size) as i64), env_size, env_align);
    }

    let out_stack = align_up(callee_abi.stack_arg_bytes, 16);
    if out_stack > 0 {
        b.emit_sub_rsp(out_stack);
    }
    emit_unpack_env_args(&mut b, &callee_abi, &env_fields);
    if callee_abi.has_sret {
        b.mov_rr(RDI, R12);
    }
    b.call_sym(target_sym);
    if out_stack > 0 {
        b.emit_add_rsp(out_stack);
    }

    match callee_abi.return_loc {
        ReturnLoc::Void | ReturnLoc::Sret => {}
        ReturnLoc::GprRax => {
            b.store_gpr_to_mem(R12, 0, RAX, callee_abi.return_layout.size);
        }
        ReturnLoc::Xmm0 => {
            let bits = match callee_abi.return_layout.class {
                ValueClass::Float { bits } => bits,
                _ => 64,
            };
            b.store_xmm_to_mem(R12, 0, 0, bits);
        }
    }

    if !moves_env {
        emit_free_env(&mut b, env_size, env_align);
    }

    b.emit_epilogue(frame_size);
    Ok(make_asma_function(thunk_name, false, b.items))
}

fn emit_routine_thunk(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
) -> BackendResult<()> {
    let routine = ctx.routine(routine_id)?;
    let sig_id = routine.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("routine '{}' missing signature for thunk", routine.name),
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let sig = match ctx.workspace.type_table().get(resolved_sig) {
        Some(LoweredType::Routine(sig)) => sig.clone(),
        _ => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "routine thunk signature is not a routine type",
            ));
        }
    };
    let incoming_abi = ctx.thunk_abi_for_signature(&sig)?;
    let outgoing_abi = ctx.layout.routine_abi(routine)?;
    let target_sym = ctx.routine_symbol(routine_id)?;
    let thunk_name = ModuleContext::routine_thunk_symbol(routine_id);

    emit_forwarding_thunk(
        ctx,
        thunk_name,
        target_sym,
        &incoming_abi,
        &outgoing_abi,
        &[],
        &[],
    )
}

fn emit_closure_thunk(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
    env_len: usize,
) -> BackendResult<()> {
    let routine = ctx.routine(routine_id)?;
    let sig_id = routine.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("closure '{}' missing signature for thunk", routine.name),
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let full_sig = match ctx.workspace.type_table().get(resolved_sig) {
        Some(LoweredType::Routine(sig)) => sig.clone(),
        _ => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "closure thunk signature is not a routine type",
            ));
        }
    };
    let env_types = full_sig.params[..env_len].to_vec();
    let visible_sig = LoweredRoutineType {
        params: full_sig.params[env_len..].to_vec(),
        return_type: full_sig.return_type,
        error_type: full_sig.error_type,
    };
    let (_, _, env_fields) = ctx.env_struct_layout(&env_types)?;
    let incoming_abi = ctx.thunk_abi_for_signature(&visible_sig)?;
    let outgoing_abi = ctx.layout.routine_abi(routine)?;
    let target_sym = ctx.routine_symbol(routine_id)?;
    let thunk_name = ModuleContext::closure_thunk_symbol(routine_id, env_len);

    emit_forwarding_thunk(
        ctx,
        thunk_name,
        target_sym,
        &incoming_abi,
        &outgoing_abi,
        &env_types,
        &env_fields,
    )
}

/// Emits the function that drops the captures of one closure environment.
fn emit_closure_drop(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
    env_len: usize,
) -> BackendResult<Function> {
    let routine = ctx.routine(routine_id)?;
    let resolved = routine
        .signature
        .map(|signature| ctx.layout.resolve_type_id(signature))
        .transpose()?;
    let env_types = match resolved.and_then(|id| ctx.workspace.type_table().get(id)) {
        Some(LoweredType::Routine(signature)) => signature.params[..env_len].to_vec(),
        _ => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("closure '{}' has no routine signature", routine.name),
            ));
        }
    };
    let (_, _, env_fields) = ctx.env_struct_layout(&env_types)?;
    let name = ModuleContext::closure_drop_symbol(routine_id, env_len);
    let mut b = FnBuilder::new(&name);
    b.emit_prologue(0);
    b.mov_rr(RBX, RDI);
    for (&env_ty, &(offset, _)) in env_types.iter().zip(&env_fields) {
        if type_needs_drop(ctx, env_ty)? {
            b.lea_base(R10, RBX, offset as i64);
            emit_drop_value_at(ctx, &mut b, env_ty, R10)?;
        }
    }
    b.emit_epilogue(0);
    Ok(make_asma_function(name, false, b.items))
}

#[allow(clippy::too_many_arguments)]
fn emit_forwarding_thunk(
    ctx: &mut ModuleContext<'_>,
    thunk_name: String,
    target_sym: String,
    incoming_abi: &RoutineAbi,
    outgoing_abi: &RoutineAbi,
    env_types: &[LoweredTypeId],
    env_fields: &[(u64, crate::direct::layout::TypeLayout)],
) -> BackendResult<()> {
    let vis_count = incoming_abi.params.len().saturating_sub(1);
    let mut cursor = 16u64 + (vis_count as u64) * 8;

    // Allocate staging slots for env captures that need deep cloning so each call gets an independent copy.
    let mut env_clone_slots: Vec<Option<i64>> = vec![None; env_fields.len()];
    for (idx, (&env_ty, &(_, env_layout))) in env_types.iter().zip(env_fields.iter()).enumerate() {
        let needs_clone_slot = type_needs_clone(ctx, env_ty)?;
        if needs_clone_slot {
            let align = env_layout.align.max(1);
            let end = checked_align_up(cursor + env_layout.size, align).ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "thunk frame overflow")
            })?;
            env_clone_slots[idx] = Some(-(end as i64));
            cursor = end;
        }
    }

    let frame_size = align_up(cursor - 16, 16);
    let mut b = FnBuilder::new(thunk_name.clone());
    b.emit_prologue(frame_size);

    if incoming_abi.has_sret {
        b.mov_rr(R12, RDI);
    }
    let env_param_reg = if incoming_abi.has_sret { RSI } else { RDI };
    b.mov_rr(RBX, env_param_reg);

    // Spill all incoming visible arguments into [rbp - 16 - (i+1)*8].
    for (idx, param) in incoming_abi.params[1..].iter().enumerate() {
        let slot_off = -16 - ((idx as i64) + 1) * 8;
        match param.loc {
            ParamLoc::None => {}
            ParamLoc::RegGpr(gpr_idx) => {
                let reg = SYSV_GPR_ARGS[gpr_idx as usize];
                b.store_gpr_to_mem(RBP, slot_off, reg, 8);
            }
            ParamLoc::RegXmm(xmm_idx) => {
                let bits = match param.layout.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                b.store_xmm_to_mem(RBP, slot_off, xmm_idx, bits);
            }
            ParamLoc::StackArg(in_rbp_off) => {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(in_rbp_off, Some(64))),
                );
                b.store_gpr_to_mem(RBP, slot_off, RAX, 8);
            }
        }
    }

    // Clone heap-owning env captures into staging slots and increment Rc refcounts for callee ownership.
    for (idx, (&env_ty, &(env_off, _))) in env_types.iter().zip(env_fields.iter()).enumerate() {
        if let Some(slot_off) = env_clone_slots[idx] {
            b.lea_rbp(R10, slot_off);
            b.lea_base(R11, RBX, env_off as i64);
            emit_deep_clone_value_at(ctx, &mut b, env_ty, R10, R11)?;
        } else if type_needs_drop(ctx, env_ty)? {
            b.lea_base(R10, RBX, env_off as i64);
            emit_rc_inc_value_at(ctx, &mut b, env_ty, R10)?;
        }
    }

    let out_stack = align_up(outgoing_abi.stack_arg_bytes, 16);
    if out_stack > 0 {
        b.emit_sub_rsp(out_stack);
    }

    let env_len = env_fields.len();

    // 1. Outgoing stack arguments.
    for (out_idx, out_param) in outgoing_abi.params.iter().enumerate() {
        let ParamLoc::StackArg(callee_rbp_off) = out_param.loc else {
            continue;
        };
        let rsp_off = callee_rbp_off - 16;
        if out_idx < env_len {
            let (env_off, env_layout) = env_fields[out_idx];
            if let Some(slot_off) = env_clone_slots[out_idx] {
                if out_param.by_ptr {
                    b.lea_rbp(RAX, slot_off);
                } else {
                    b.load_from_mem(RAX, RBP, slot_off, env_layout);
                }
                b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(rsp_off, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
            } else if out_param.by_ptr {
                b.lea_base(RAX, RBX, env_off as i64);
                b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(rsp_off, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
            } else if let ValueClass::Float { bits } = env_layout.class {
                b.load_xmm_from_mem(0, RBX, env_off as i64, bits);
                b.store_xmm_to_mem(RSP, rsp_off, 0, bits);
            } else {
                b.load_from_mem(RAX, RBX, env_off as i64, env_layout);
                b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(rsp_off, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
            }
        } else {
            let vis_idx = out_idx - env_len;
            let slot_off = -16 - ((vis_idx as i64) + 1) * 8;
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(slot_off, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(rsp_off, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        }
    }

    // 2. Outgoing XMM arguments.
    for (out_idx, out_param) in outgoing_abi.params.iter().enumerate() {
        let ParamLoc::RegXmm(xmm_idx) = out_param.loc else {
            continue;
        };
        let bits = match out_param.layout.class {
            ValueClass::Float { bits } => bits,
            _ => 64,
        };
        if out_idx < env_len {
            let (env_off, _) = env_fields[out_idx];
            b.load_xmm_from_mem(xmm_idx, RBX, env_off as i64, bits);
        } else {
            let vis_idx = out_idx - env_len;
            let slot_off = -16 - ((vis_idx as i64) + 1) * 8;
            b.load_xmm_from_mem(xmm_idx, RBP, slot_off, bits);
        }
    }

    // 3. Outgoing GPR arguments.
    for (out_idx, out_param) in outgoing_abi.params.iter().enumerate() {
        let ParamLoc::RegGpr(gpr_idx) = out_param.loc else {
            continue;
        };
        let reg = SYSV_GPR_ARGS[gpr_idx as usize];
        if out_idx < env_len {
            let (env_off, env_layout) = env_fields[out_idx];
            if let Some(slot_off) = env_clone_slots[out_idx] {
                if out_param.by_ptr {
                    b.lea_rbp(reg, slot_off);
                } else {
                    b.load_from_mem(reg, RBP, slot_off, env_layout);
                }
            } else if out_param.by_ptr {
                b.lea_base(reg, RBX, env_off as i64);
            } else {
                b.load_from_mem(reg, RBX, env_off as i64, env_layout);
            }
        } else {
            let vis_idx = out_idx - env_len;
            let slot_off = -16 - ((vis_idx as i64) + 1) * 8;
            b.emit2(
                "mov",
                Operand::Reg(reg64(reg)),
                Operand::Mem(mem_rbp(slot_off, Some(64))),
            );
        }
    }

    if outgoing_abi.has_sret {
        b.mov_rr(RDI, R12);
    }

    b.call_sym(target_sym);
    if out_stack > 0 {
        b.emit_add_rsp(out_stack);
    }
    b.emit_epilogue(frame_size);
    let thunk = make_asma_function(thunk_name, false, b.items);
    add_helper(ctx, thunk, shape_of(incoming_abi));
    Ok(())
}

/// Put an initialization guard in front of every exported routine of a library.
///
/// The public symbol becomes a stub that runs `__fol_init_globals` once and then
/// jumps to the renamed body with every argument register and stack argument
/// as the caller left it.
pub fn guard_library_exports(ctx: &mut ModuleContext<'_>) {
    const READY_SYM: &str = "__fol_library_ready";
    const ONCE_SYM: &str = "__fol_library_once";
    const SAVED_GPRS: [u8; 8] = [RAX, RCX, RDX, RSI, RDI, R8, R9, R10];
    const SAVED_XMMS: u8 = 8;
    let frame_size = 8 * (SAVED_GPRS.len() as u64 + u64::from(SAVED_XMMS));

    for name in [READY_SYM, ONCE_SYM] {
        ctx.bss.data.push(DataItem::Align(8));
        ctx.bss.data.push(DataItem::Label {
            name: name.to_string(),
            export: false,
        });
        ctx.bss.data.push(DataItem::Zero(8));
    }

    let mut stubs = Vec::new();
    for body in ctx.text.functions.iter_mut().filter(|func| func.export) {
        let public_name = body.name.clone();
        let body_name = format!("{public_name}__body");
        body.name = body_name.clone();
        body.export = false;

        let mut b = FnBuilder::new(&public_name);
        let ready = b.fresh_label("library_ready");
        b.emit2(
            "cmp",
            Operand::Mem(mem_rip_sym(READY_SYM, 0, Some(8))),
            Operand::Imm(0),
        );
        b.jcc_label("jne", ready.clone());

        // Initialization path: spill the argument registers around pthread_once.
        b.emit_prologue(frame_size);
        for (slot, reg) in SAVED_GPRS.iter().enumerate() {
            b.store_gpr_to_mem(RSP, 8 * slot as i64, *reg, 8);
        }
        let xmm_base = 8 * SAVED_GPRS.len() as i64;
        for xmm in 0..SAVED_XMMS {
            b.store_xmm_to_mem(RSP, xmm_base + 8 * i64::from(xmm), xmm, 64);
        }
        b.lea_sym(RDI, ONCE_SYM);
        b.lea_sym(RSI, "__fol_init_globals");
        b.call_sym("pthread_once");
        b.emit2(
            "mov",
            Operand::Mem(mem_rip_sym(READY_SYM, 0, Some(8))),
            Operand::Imm(1),
        );
        for xmm in 0..SAVED_XMMS {
            b.load_xmm_from_mem(xmm, RSP, xmm_base + 8 * i64::from(xmm), 64);
        }
        for (slot, reg) in SAVED_GPRS.iter().enumerate() {
            b.emit2(
                "mov",
                Operand::Reg(reg64(*reg)),
                Operand::Mem(mem_rsp(8 * slot as i64, Some(64))),
            );
        }
        b.emit_add_rsp(frame_size);
        for reg in [R12, RBX, RBP] {
            b.emit1("pop", Operand::Reg(reg64(reg)));
        }
        b.label(ready);
        b.jmp_sym(body_name);
        stubs.push(make_asma_function(public_name, true, b.items));
    }
    ctx.text.functions.extend(stubs);
}

pub fn emit_init_globals(ctx: &mut ModuleContext<'_>) -> BackendResult<Function> {
    let ordered = topo_sort_globals(ctx)?;
    let mut b = FnBuilder::new("__fol_init_globals");
    b.emit_prologue(0);

    for gid in ordered {
        let global = ctx.global(gid)?;
        let layout = ctx.layout.layout_of(global.type_id)?;
        let glob_sym = ModuleContext::global_symbol(gid);
        match &global.initializer {
            None => {
                if type_needs_default_relation_init(ctx, global.type_id, &mut HashSet::default())? {
                    b.lea_sym(RBX, glob_sym);
                    emit_default_init_global_value(ctx, &mut b, global.type_id, RBX, 0)?;
                }
            }
            Some(LoweredGlobalInit::Operand(op)) => {
                b.lea_sym(RBX, glob_sym);
                emit_init_global_operand(ctx, &mut b, global.type_id, op, RBX, 0)?;
            }
            Some(LoweredGlobalInit::GlobalRef { package, symbol }) => {
                let target_gid = ctx
                    .globals_by_symbol
                    .get(&(package.clone(), *symbol))
                    .copied()
                    .ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!(
                                "global '{}' references unresolved symbol {:?}",
                                global.name, symbol
                            ),
                        )
                    })?;
                let target_sym = ModuleContext::global_symbol(target_gid);
                b.lea_sym(R10, glob_sym);
                b.lea_sym(R11, target_sym);
                if type_needs_clone(ctx, global.type_id)? {
                    emit_deep_clone_value_at(ctx, &mut b, global.type_id, R10, R11)?;
                } else {
                    b.emit_copy_bytes(R10, R11, layout.size);
                }
            }
            Some(
                init @ (LoweredGlobalInit::Record { .. }
                | LoweredGlobalInit::Entry { .. }
                | LoweredGlobalInit::Shell(_)),
            ) => {
                b.lea_sym(RBX, glob_sym);
                emit_init_global_constant(ctx, &mut b, global.type_id, init, RBX, 0)?;
            }
            Some(LoweredGlobalInit::Relation { tuples }) => {
                let resolved_ty = ctx.layout.resolve_type_id(global.type_id)?;
                let columns = match ctx.workspace.type_table().get(resolved_ty).cloned() {
                    Some(LoweredType::Relation { columns }) => columns,
                    other => {
                        return Err(BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!(
                                "relation global '{}' has non-relation type {other:?}",
                                global.name
                            ),
                        ));
                    }
                };
                let col_types = ctx.layout.lowered_columns_to_logic(&columns)?;
                let row_layout = crate::direct::layout::column_row_layout(&col_types)?;
                super::logic::emit_rel_new(ctx, &mut b, &col_types, &row_layout);
                b.mov_rr(RBX, RAX);
                b.lea_sym(R10, glob_sym);
                b.store_gpr_to_mem(R10, 0, RBX, 8);

                if !tuples.is_empty() {
                    let tmp_bytes = align_up(row_layout.size.max(1), 16);
                    b.emit_sub_rsp(tmp_bytes);
                    for tuple in tuples {
                        if row_layout.size > 0 {
                            b.mov_rr(R10, RSP);
                            b.emit_zero_bytes(R10, row_layout.size);
                        }
                        for (col_idx, op) in tuple.iter().enumerate() {
                            emit_init_global_operand(
                                ctx,
                                &mut b,
                                columns[col_idx],
                                op,
                                RSP,
                                row_layout.offsets[col_idx] as i64,
                            )?;
                        }
                        b.mov_rr(RDI, RBX);
                        b.mov_rr(RSI, RSP);
                        b.call_sym("fol_rt_rel_add");
                    }
                    b.emit_add_rsp(tmp_bytes);
                }
            }
        }
    }

    b.emit_epilogue(0);
    Ok(make_asma_function(
        "__fol_init_globals".to_string(),
        false,
        b.items,
    ))
}

fn type_needs_default_relation_init(
    ctx: &ModuleContext<'_>,
    type_id: LoweredTypeId,
    seen: &mut HashSet<LoweredTypeId>,
) -> BackendResult<bool> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    if !seen.insert(resolved) {
        return Ok(false);
    }
    let result = match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Relation { .. }) => true,
        Some(LoweredType::Record { fields, .. }) => {
            let mut found = false;
            for &fty in fields.values() {
                if type_needs_default_relation_init(ctx, fty, seen)? {
                    found = true;
                    break;
                }
            }
            found
        }
        Some(LoweredType::Array {
            element_type,
            size: Some(n),
        }) if *n > 0 => type_needs_default_relation_init(ctx, *element_type, seen)?,
        _ => false,
    };
    seen.remove(&resolved);
    Ok(result)
}

fn emit_default_init_global_value(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    base_reg: u8,
    disp: i64,
) -> BackendResult<()> {
    if !type_needs_default_relation_init(ctx, type_id, &mut HashSet::default())? {
        return Ok(());
    }
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    match ctx.workspace.type_table().get(resolved).cloned() {
        Some(LoweredType::Relation { columns }) => {
            let col_types = ctx.layout.lowered_columns_to_logic(&columns)?;
            let row_layout = crate::direct::layout::column_row_layout(&col_types)?;
            b.emit_sub_rsp(16);
            b.lea_base(R10, base_reg, disp);
            b.store_gpr_to_mem(RSP, 0, R10, 8);
            super::logic::emit_rel_new(ctx, b, &col_types, &row_layout);
            b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.store_gpr_to_mem(R10, 0, RAX, 8);
            b.emit_add_rsp(16);
        }
        Some(LoweredType::Record { .. }) => {
            let rec = ctx.layout.record_layout(type_id)?;
            b.emit_sub_rsp(16);
            b.lea_base(R10, base_reg, disp);
            b.store_gpr_to_mem(RSP, 0, R10, 8);
            for field in &rec.fields {
                if type_needs_default_relation_init(ctx, field.type_id, &mut HashSet::default())? {
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(R11)),
                        Operand::Mem(mem_rsp(0, Some(64))),
                    );
                    emit_default_init_global_value(
                        ctx,
                        b,
                        field.type_id,
                        R11,
                        field.offset as i64,
                    )?;
                }
            }
            b.emit_add_rsp(16);
        }
        Some(LoweredType::Array {
            element_type,
            size: Some(n),
        }) => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            b.emit_sub_rsp(16);
            b.lea_base(R10, base_reg, disp);
            b.store_gpr_to_mem(RSP, 0, R10, 8);
            b.mov_ri(RAX, n as i64);
            b.store_gpr_to_mem(RSP, 8, RAX, 8);
            let lp = b.fresh_label("gdef_arr_lp");
            let dn = b.fresh_label("gdef_arr_dn");
            b.label(lp.clone());
            b.emit2("cmp", Operand::Mem(mem_rsp(8, Some(64))), Operand::Imm(0));
            b.jcc_label("je", dn.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            emit_default_init_global_value(ctx, b, element_type, R11, 0)?;
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.mov_ri(RCX, stride as i64);
            b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.store_gpr_to_mem(RSP, 0, RAX, 8);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(8, Some(64))),
            );
            b.emit2("sub", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            b.store_gpr_to_mem(RSP, 8, RAX, 8);
            b.jmp_label(lp);
            b.label(dn);
            b.emit_add_rsp(16);
        }
        _ => {}
    }
    Ok(())
}

/// Stores the constant `init` of type `type_id` at `base + disp`, which is
/// zeroed.
fn emit_init_global_constant(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    init: &LoweredGlobalInit,
    base: u8,
    disp: i64,
) -> BackendResult<()> {
    let invalid = |message: String| BackendError::new(BackendErrorKind::InvalidInput, message);
    match init {
        LoweredGlobalInit::Operand(op) => emit_init_global_operand(ctx, b, type_id, op, base, disp),
        LoweredGlobalInit::Record { fields } => {
            let rec = ctx.layout.record_layout(type_id)?;
            for field in &rec.fields {
                if !fields.iter().any(|(name, _)| *name == field.name)
                    && type_needs_default_relation_init(
                        ctx,
                        field.type_id,
                        &mut HashSet::default(),
                    )?
                {
                    emit_default_init_global_value(
                        ctx,
                        b,
                        field.type_id,
                        base,
                        disp + field.offset as i64,
                    )?;
                }
            }
            for (name, value) in fields {
                let field = rec
                    .field(name)
                    .ok_or_else(|| invalid(format!("global record has no field '{name}'")))?;
                let at = disp + field.offset as i64;
                emit_init_global_constant(ctx, b, field.type_id, value, base, at)?;
            }
            Ok(())
        }
        LoweredGlobalInit::Entry { variant, payload } => {
            let entry = ctx.layout.entry_layout(type_id)?;
            let chosen = entry
                .variant(variant)
                .ok_or_else(|| invalid(format!("global entry has no variant '{variant}'")))?;
            b.mov_ri(RAX, chosen.tag);
            b.store_gpr_to_mem(base, disp + entry.tag_offset as i64, RAX, 8);
            if let (Some(payload), Some(payload_type)) = (payload, chosen.payload_type) {
                let at = disp + chosen.payload_offset as i64;
                emit_init_global_constant(ctx, b, payload_type, payload, base, at)?;
            }
            Ok(())
        }
        LoweredGlobalInit::Shell(value) => {
            let shell = ctx.layout.shell_layout(type_id)?;
            let inner = match ctx
                .workspace
                .type_table()
                .get(ctx.layout.resolve_type_id(type_id)?)
            {
                Some(LoweredType::Optional { inner })
                | Some(LoweredType::Error { inner: Some(inner) }) => *inner,
                _ => return Err(invalid("global constant is no shell".to_string())),
            };
            b.mov_ri(RAX, 1);
            b.store_gpr_to_mem(base, disp, RAX, 1);
            let at = disp + shell.payload_offset as i64;
            emit_init_global_constant(ctx, b, inner, value, base, at)
        }
        LoweredGlobalInit::GlobalRef { .. } | LoweredGlobalInit::Relation { .. } => {
            Err(invalid("global constant holds another global".to_string()))
        }
    }
}

fn emit_init_global_operand(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    op: &LoweredOperand,
    base: u8,
    disp: i64,
) -> BackendResult<()> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let shell_inner = match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Optional { inner }) => Some(Some(*inner)),
        Some(LoweredType::Error { inner }) => Some(*inner),
        _ => None,
    };
    if let Some(inner_opt) = shell_inner {
        let shell = ctx.layout.shell_layout(resolved)?;
        if matches!(op, LoweredOperand::Nil) {
            b.lea_base(R10, base, disp);
            b.emit_zero_bytes(R10, shell.size);
            return Ok(());
        }
        if let LoweredOperand::Global(gid) = op {
            if type_needs_clone(ctx, type_id)? {
                let target_sym = ModuleContext::global_symbol(*gid);
                b.lea_base(R10, base, disp);
                b.lea_sym(R11, target_sym);
                return emit_deep_clone_value_at(ctx, b, type_id, R10, R11);
            }
            let layout = shell.as_type_layout();
            return emit_store_operand_to_mem(ctx, b, op, base, disp, layout, None);
        }
        b.mov_ri(RAX, 1);
        b.store_gpr_to_mem(base, disp, RAX, 1);
        if let Some(inner_ty) = inner_opt {
            emit_init_global_operand(
                ctx,
                b,
                inner_ty,
                op,
                base,
                disp + shell.payload_offset as i64,
            )?;
        }
        return Ok(());
    }
    if let LoweredOperand::Global(gid) = op {
        if type_needs_clone(ctx, type_id)? {
            let target_sym = ModuleContext::global_symbol(*gid);
            b.lea_base(R10, base, disp);
            b.lea_sym(R11, target_sym);
            return emit_deep_clone_value_at(ctx, b, type_id, R10, R11);
        }
    }
    let layout = ctx.layout.layout_of(type_id)?;
    emit_store_operand_to_mem(ctx, b, op, base, disp, layout, None)
}

fn topo_sort_globals(ctx: &ModuleContext<'_>) -> BackendResult<Vec<LoweredGlobalId>> {
    let mut visited = HashSet::default();
    let mut order = Vec::with_capacity(ctx.plan.reachable_globals.len());

    fn visit(
        ctx: &ModuleContext<'_>,
        gid: LoweredGlobalId,
        visited: &mut HashSet<LoweredGlobalId>,
        order: &mut Vec<LoweredGlobalId>,
    ) -> BackendResult<()> {
        if !visited.insert(gid) {
            return Ok(());
        }
        let global = ctx.global(gid)?;
        let dep = match &global.initializer {
            Some(LoweredGlobalInit::GlobalRef { package, symbol }) => ctx
                .globals_by_symbol
                .get(&(package.clone(), *symbol))
                .copied(),
            Some(LoweredGlobalInit::Operand(LoweredOperand::Global(target))) => Some(*target),
            _ => None,
        };
        if let Some(dep_gid) = dep {
            if ctx.plan.reachable_globals.contains(&dep_gid) {
                visit(ctx, dep_gid, visited, order)?;
            }
        }
        order.push(gid);
        Ok(())
    }

    for &gid in &ctx.plan.reachable_globals {
        visit(ctx, gid, &mut visited, &mut order)?;
    }
    Ok(order)
}

pub fn emit_c_main(ctx: &mut ModuleContext<'_>) -> BackendResult<Function> {
    let entry_id = ctx.plan.entry_routine.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            "cannot emit C main without an entry routine",
        )
    })?;
    let entry_routine = ctx.routine(entry_id)?;
    let entry_abi = ctx.layout.routine_abi(entry_routine)?;
    let entry_sym = ctx.routine_symbol(entry_id)?;
    let sig_id = entry_routine.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            "entry routine missing signature",
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let sig = match ctx.workspace.type_table().get(resolved_sig) {
        Some(LoweredType::Routine(sig)) => sig.clone(),
        _ => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "entry routine signature is not a routine",
            ));
        }
    };
    let returns_int = return_is_int_type(ctx, sig.return_type);

    let mut cursor = 16u64;
    let mut param_offsets = Vec::with_capacity(entry_abi.params.len());
    for param in &entry_abi.params {
        let align = param.layout.align.max(1);
        let end = checked_align_up(cursor + param.layout.size, align).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "main frame overflow")
        })?;
        param_offsets.push(-(end as i64));
        cursor = end;
    }
    let result_slot_off = if entry_abi.has_sret {
        let align = entry_abi.return_layout.align.max(16);
        let end = checked_align_up(cursor + entry_abi.return_layout.size.max(1), align)
            .ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "main frame overflow")
            })?;
        cursor = end;
        -(end as i64)
    } else {
        0
    };
    let frame_size = align_up(cursor - 16, 16);

    let mut b = FnBuilder::new("main");
    b.emit_prologue(frame_size);

    if ctx.plan.needs_runtime_archive {
        b.call_sym("fol_rt_init_args");
        b.call_sym("fol_rt_ignore_sigpipe");
        b.call_sym("fol_rt_guard_stack");
        b.lea_sym(RDI, super::places::TABLE);
        b.lea_sym(RSI, super::places::CODE);
        b.lea_sym(RDX, super::places::IMAGE);
        b.call_sym("fol_rt_set_places");
        let is_alone = ctx.imports.is_empty() && ctx.smoke_symbol.is_none();
        b.call_sym(match is_alone {
            true => "__fol_rt_heap_alone",
            false => "__fol_rt_heap_watch",
        });
    }
    b.call_sym("__fol_init_globals");
    if let Some(symbol) = ctx.smoke_symbol.clone() {
        b.mov_ri(RAX, 0);
        b.call_sym(symbol);
        b.emit2("movsxd", Operand::Reg(reg64(RDI)), Operand::Reg(reg32(RAX)));
        b.call_sym("fol_rt_echo_i64");
    }

    // Parse CLI arguments for parameterized entry routines.
    for (idx, (param, &slot_off)) in entry_abi
        .params
        .iter()
        .zip(param_offsets.iter())
        .enumerate()
    {
        let resolved_pty = ctx.layout.resolve_type_id(param.type_id)?;
        let Some(ty) = ctx.workspace.type_table().get(resolved_pty).cloned() else {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("entry parameter {idx} missing lowered type"),
            ));
        };
        match ty {
            LoweredType::Builtin(LoweredBuiltinType::Int(
                width @ (IntWidth::I128 | IntWidth::U128),
            )) => {
                b.mov_ri(RDI, idx as i64);
                b.lea_rbp(RSI, slot_off);
                b.call_sym(if width.is_signed() {
                    "fol_rt_entry_arg_i128"
                } else {
                    "fol_rt_entry_arg_u128"
                });
            }
            LoweredType::Builtin(LoweredBuiltinType::Int(width)) => {
                let spelling = width.fol_spelling();
                let name_sym = ctx.intern_str(spelling.as_bytes());
                if width.is_signed() {
                    let (min_v, max_v) = match width {
                        IntWidth::I8 => (i8::MIN as i64, i8::MAX as i64),
                        IntWidth::I16 => (i16::MIN as i64, i16::MAX as i64),
                        IntWidth::I32 => (i32::MIN as i64, i32::MAX as i64),
                        _ => (i64::MIN, i64::MAX),
                    };
                    b.mov_ri(RDI, idx as i64);
                    b.mov_ri(RSI, min_v);
                    b.mov_ri(RDX, max_v);
                    b.lea_sym(RCX, name_sym);
                    b.mov_ri(R8, spelling.len() as i64);
                    b.call_sym("fol_rt_entry_arg_i64");
                } else {
                    let max_u: u64 = match width {
                        IntWidth::U8 => u8::MAX as u64,
                        IntWidth::U16 => u16::MAX as u64,
                        IntWidth::U32 => u32::MAX as u64,
                        _ => u64::MAX,
                    };
                    b.mov_ri(RDI, idx as i64);
                    b.mov_ri(RSI, max_u as i64);
                    b.lea_sym(RDX, name_sym);
                    b.mov_ri(RCX, spelling.len() as i64);
                    b.call_sym("fol_rt_entry_arg_u64");
                }
                b.store_gpr_to_mem(RBP, slot_off, RAX, param.layout.size);
            }
            LoweredType::Builtin(LoweredBuiltinType::Float(width)) => {
                let is_f32 = matches!(width, FloatWidth::F32);
                let spelling = width.fol_spelling();
                let name_sym = ctx.intern_str(spelling.as_bytes());
                b.mov_ri(RDI, idx as i64);
                b.mov_ri(RSI, i64::from(is_f32));
                b.lea_sym(RDX, name_sym);
                b.mov_ri(RCX, spelling.len() as i64);
                b.call_sym("fol_rt_entry_arg_f64");
                if is_f32 {
                    b.emit2(
                        "cvtsd2ss",
                        Operand::Reg(reg_xmm(0)),
                        Operand::Reg(reg_xmm(0)),
                    );
                    b.store_xmm_to_mem(RBP, slot_off, 0, 32);
                } else {
                    b.store_xmm_to_mem(RBP, slot_off, 0, 64);
                }
            }
            LoweredType::Builtin(LoweredBuiltinType::Bool) => {
                b.mov_ri(RDI, idx as i64);
                b.call_sym("fol_rt_entry_arg_bool");
                b.store_gpr_to_mem(RBP, slot_off, RAX, 1);
            }
            LoweredType::Builtin(LoweredBuiltinType::Char(_)) => {
                b.mov_ri(RDI, idx as i64);
                b.call_sym("fol_rt_entry_arg_char");
                b.store_gpr_to_mem(RBP, slot_off, RAX, 4);
            }
            LoweredType::Builtin(LoweredBuiltinType::Str) => {
                b.mov_ri(RDI, idx as i64);
                b.lea_rbp(RSI, slot_off);
                b.call_sym("fol_rt_entry_arg_str");
            }
            other => {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    format!("unsupported entry CLI parameter type {other:?}"),
                ));
            }
        }
    }

    let out_stack = align_up(entry_abi.stack_arg_bytes, 16);
    if out_stack > 0 {
        b.emit_sub_rsp(out_stack);
    }

    // Place outgoing arguments per entry_abi.
    for (param, &slot_off) in entry_abi.params.iter().zip(param_offsets.iter()) {
        if let ParamLoc::StackArg(callee_rbp_off) = param.loc {
            let rsp_off = callee_rbp_off - 16;
            if param.by_ptr {
                b.lea_rbp(RAX, slot_off);
                b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(rsp_off, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
            } else if let ValueClass::Float { bits } = param.layout.class {
                b.load_xmm_from_mem(0, RBP, slot_off, bits);
                b.store_xmm_to_mem(RSP, rsp_off, 0, bits);
            } else {
                b.load_from_mem(RAX, RBP, slot_off, param.layout);
                b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(rsp_off, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
            }
        }
    }
    for (param, &slot_off) in entry_abi.params.iter().zip(param_offsets.iter()) {
        if let ParamLoc::RegXmm(xmm_idx) = param.loc {
            let bits = match param.layout.class {
                ValueClass::Float { bits } => bits,
                _ => 64,
            };
            b.load_xmm_from_mem(xmm_idx, RBP, slot_off, bits);
        }
    }
    for (param, &slot_off) in entry_abi.params.iter().zip(param_offsets.iter()) {
        if let ParamLoc::RegGpr(gpr_idx) = param.loc {
            let reg = SYSV_GPR_ARGS[gpr_idx as usize];
            if param.by_ptr {
                b.lea_rbp(reg, slot_off);
            } else {
                b.load_from_mem(reg, RBP, slot_off, param.layout);
            }
        }
    }
    if entry_abi.has_sret {
        b.lea_rbp(RDI, result_slot_off);
    }
    b.call_sym(entry_sym);
    if out_stack > 0 {
        b.emit_add_rsp(out_stack);
    }
    if ctx.plan.uses_tasks {
        if entry_abi.return_loc == ReturnLoc::GprRax {
            b.emit_sub_rsp(16);
            b.store_gpr_to_mem(RSP, 0, RAX, 8);
            b.call_sym("fol_rt_join_all_tasks");
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(0, Some(64))),
            );
            b.emit_add_rsp(16);
        } else {
            b.call_sym("fol_rt_join_all_tasks");
        }
    }

    if let Some(rec) = &entry_abi.recover_layout {
        let err_ty = sig.error_type.ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "recoverable entry missing error type",
            )
        })?;
        let peeled_err = ctx.peel_owned_and_borrowed(err_ty)?;
        let err_lbl = b.fresh_label("main_err");
        b.emit2(
            "cmp",
            Operand::Mem(mem_rbp(result_slot_off, Some(8))),
            Operand::Imm(0),
        );
        b.jcc_label("jne", err_lbl.clone());

        if returns_int {
            if rec.ok_layout.size == 16 {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(
                        result_slot_off + rec.payload_offset as i64,
                        Some(64),
                    )),
                );
            } else {
                b.load_from_mem(
                    RAX,
                    RBP,
                    result_slot_off + rec.payload_offset as i64,
                    rec.ok_layout,
                );
            }
        } else {
            b.mov_ri(RAX, 0);
        }
        let epilogue = b.epilogue_label.clone();
        b.jmp_label(epilogue.clone());

        b.label(err_lbl);
        let pay_off = result_slot_off + rec.payload_offset as i64;
        if matches!(
            ctx.workspace.type_table().get(peeled_err),
            Some(LoweredType::Builtin(LoweredBuiltinType::Str))
        ) {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(pay_off, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(pay_off + 8, Some(64))),
            );
            b.call_sym("fol_rt_eprintln_str");
        } else if let Some(signed_128) = ctx.int128_signedness(peeled_err)? {
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(pay_off, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(pay_off + 8, Some(64))),
            );
            b.call_sym(if signed_128 {
                "fol_rt_eprintln_i128"
            } else {
                "fol_rt_eprintln_u128"
            });
        } else {
            match rec.err_layout.class {
                ValueClass::Int { signed: true, .. } => {
                    b.load_from_mem(RDI, RBP, pay_off, rec.err_layout);
                    b.call_sym("fol_rt_eprintln_i64");
                }
                ValueClass::Int { signed: false, .. } => {
                    b.load_from_mem(RDI, RBP, pay_off, rec.err_layout);
                    b.call_sym("fol_rt_eprintln_u64");
                }
                ValueClass::Float { bits: 64 } => {
                    b.load_xmm_from_mem(0, RBP, pay_off, 64);
                    b.call_sym("fol_rt_eprintln_f64");
                }
                ValueClass::Float { bits: 32 } => {
                    b.load_xmm_from_mem(0, RBP, pay_off, 32);
                    b.call_sym("fol_rt_eprintln_f32");
                }
                ValueClass::Bool => {
                    b.load_from_mem(RDI, RBP, pay_off, rec.err_layout);
                    b.call_sym("fol_rt_eprintln_bool");
                }
                ValueClass::Char => {
                    b.load_from_mem(RDI, RBP, pay_off, rec.err_layout);
                    b.call_sym("fol_rt_eprintln_char");
                }
                _ => {
                    let format = ctx.queue_fmt_type(err_ty)?;
                    b.call_sym("fol_rt_panic_capture");
                    b.lea_rbp(RDI, pay_off);
                    b.call_sym(format);
                    b.call_sym("fol_rt_eprintln_captured");
                }
            }
        }
        b.mov_ri(RAX, 1);
        b.jmp_label(epilogue);
    } else if !returns_int {
        b.mov_ri(RAX, 0);
    } else if entry_abi.has_sret {
        b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rbp(result_slot_off, Some(64))),
        );
    }

    b.emit_epilogue(frame_size);
    Ok(make_asma_function("main".to_string(), true, b.items))
}
