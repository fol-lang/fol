//! Pure intrinsic and C-ABI runtime hook lowering for the direct x86_64 backend.

use super::emit::{
    mem_base, mem_base_index, mem_rbp, mem_rsp, reg32, reg64, reg8, reg_of_bytes, reg_xmm,
    FloatCmpOp, FnBuilder, R10, R11, R8, R9, RAX, RBX, RCX, RDI, RDX, RSI,
};
use super::helpers;
use super::instr::{
    emit_deep_clone_value_at, emit_drop_local_slot, emit_load_arg_of_type_addr,
    emit_load_scalar_peeled, emit_load_str_parts, emit_load_value_addr, emit_store_local_gpr,
    fits_cmp_imm, RoutineEmitter,
};
use super::ModuleContext;
use crate::direct::eligibility::{hosted_hook_spec, HostedHookSpec, HostedValueType};
use crate::direct::layout::{RecoverLayout, TypeLayout, ValueClass};
use crate::direct::translate::boundary::CShape;
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::Operand;
use fol_intrinsics::intrinsic_by_id;
use fol_lower::{LoweredBuiltinType, LoweredInstr, LoweredLocalId, LoweredType, LoweredUnaryOp};

pub fn emit_intrinsic_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    intrinsic: fol_intrinsics::IntrinsicId,
    args: &[LoweredLocalId],
) -> BackendResult<()> {
    let entry = intrinsic_by_id(intrinsic).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("unknown intrinsic {:?}", intrinsic),
        )
    })?;
    let Some(res_id) = instr.result else {
        return Ok(());
    };

    match entry.name {
        "not" => {
            let arg_id = args[0];
            let (peeled_ty, val_layout) = peeled_local_info(ctx, em, arg_id)?;
            if let Some(signed_128) = ctx.int128_signedness(peeled_ty)? {
                let res_off = em.local_off(res_id)?;
                return helpers::emit_unary_op_128(
                    ctx,
                    em,
                    res_off,
                    LoweredUnaryOp::Not,
                    arg_id,
                    signed_128,
                    true,
                );
            }
            emit_load_scalar_peeled(ctx, em, arg_id, RAX)?;
            match val_layout.class {
                ValueClass::Bool => {
                    em.b.emit2("xor", Operand::Reg(reg8(RAX)), Operand::Imm(1));
                    store_res_gpr(em, res_id, RAX)?;
                }
                ValueClass::Int { bits, .. } => {
                    let bytes = (bits / 8) as u64;
                    em.b.emit1("not", Operand::Reg(reg_of_bytes(RAX, bytes)));
                    store_res_gpr(em, res_id, RAX)?;
                }
                _ => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("unsupported .not operand type {:?}", peeled_ty),
                    ));
                }
            }
            Ok(())
        }
        "eq" | "nq" | "lt" | "gt" | "ge" | "le" => {
            let cmp = match entry.name {
                "eq" => CmpKind::Eq,
                "nq" => CmpKind::Ne,
                "lt" => CmpKind::Lt,
                "le" => CmpKind::Le,
                "gt" => CmpKind::Gt,
                "ge" => CmpKind::Ge,
                _ => unreachable!(),
            };
            emit_scalar_or_str_cmp(ctx, em, args[0], args[1], cmp, res_id)
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported intrinsic '.{other}'"),
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpKind {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

pub fn emit_scalar_or_str_cmp(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    lhs_id: LoweredLocalId,
    rhs_id: LoweredLocalId,
    kind: CmpKind,
    res_id: LoweredLocalId,
) -> BackendResult<()> {
    let (peeled_ty, val_layout) = peeled_local_info(ctx, em, lhs_id)?;
    if matches!(
        ctx.workspace.type_table().get(peeled_ty),
        Some(LoweredType::Builtin(LoweredBuiltinType::Str))
    ) {
        emit_load_str_parts(ctx, em, lhs_id, RDI, RSI)?;
        emit_load_str_parts(ctx, em, rhs_id, RDX, RCX)?;
        match kind {
            CmpKind::Eq => {
                em.b.call_sym("fol_rt_str_eq");
            }
            CmpKind::Ne => {
                em.b.call_sym("fol_rt_str_eq");
                em.b.emit2("xor", Operand::Reg(reg8(RAX)), Operand::Imm(1));
            }
            CmpKind::Lt | CmpKind::Le | CmpKind::Gt | CmpKind::Ge => {
                em.b.call_sym("fol_rt_str_cmp");
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Imm(0));
                let setcc = match kind {
                    CmpKind::Lt => "setl",
                    CmpKind::Le => "setle",
                    CmpKind::Gt => "setg",
                    CmpKind::Ge => "setge",
                    _ => unreachable!(),
                };
                em.b.emit1(setcc, Operand::Reg(reg8(RAX)));
            }
        }
        return store_res_gpr(em, res_id, RAX);
    }

    if let Some(signed_128) = ctx.int128_signedness(peeled_ty)? {
        let res_off = em.local_off(res_id)?;
        return helpers::emit_cmp_128(ctx, em, lhs_id, rhs_id, signed_128, kind, res_off);
    }

    let is_raw_or_weak_ptr = matches!(
        ctx.workspace.type_table().get(peeled_ty),
        Some(LoweredType::Pointer { raw: true, .. } | LoweredType::Pointer { weak: true, .. })
    );

    match val_layout.class {
        ValueClass::Float { bits } => {
            let lhs_xmm = if let Some((r, _)) = em.xmm_of(lhs_id) {
                r
            } else {
                emit_load_value_addr(ctx, em, lhs_id, R10)?;
                em.b.load_xmm_from_mem(0, R10, 0, bits);
                0
            };
            let rhs_xmm = if let Some((r, _)) = em.xmm_of(rhs_id) {
                r
            } else {
                emit_load_value_addr(ctx, em, rhs_id, R10)?;
                em.b.load_xmm_from_mem(1, R10, 0, bits);
                1
            };
            let fop = match kind {
                CmpKind::Eq => FloatCmpOp::Eq,
                CmpKind::Ne => FloatCmpOp::Ne,
                CmpKind::Lt => FloatCmpOp::Lt,
                CmpKind::Le => FloatCmpOp::Le,
                CmpKind::Gt => FloatCmpOp::Gt,
                CmpKind::Ge => FloatCmpOp::Ge,
            };
            em.b.emit_float_cmp_regs(bits, fop, lhs_xmm, rhs_xmm);
            store_res_gpr(em, res_id, RAX)?;
        }
        ValueClass::Int { signed, .. } => {
            let lhs_reg = if let Some(r) = em.value_reg_of(lhs_id) {
                r
            } else {
                emit_load_scalar_peeled(ctx, em, lhs_id, RAX)?;
                RAX
            };
            if let Some(imm) = em.known_int_const(rhs_id).and_then(fits_cmp_imm) {
                em.b.emit2("cmp", Operand::Reg(reg64(lhs_reg)), Operand::Imm(imm));
            } else if let Some(r) = em.value_reg_of(rhs_id) {
                em.b.emit2("cmp", Operand::Reg(reg64(lhs_reg)), Operand::Reg(reg64(r)));
            } else {
                emit_load_scalar_peeled(ctx, em, rhs_id, RCX)?;
                em.b.emit2(
                    "cmp",
                    Operand::Reg(reg64(lhs_reg)),
                    Operand::Reg(reg64(RCX)),
                );
            }
            let setcc = match (kind, signed) {
                (CmpKind::Eq, _) => "sete",
                (CmpKind::Ne, _) => "setne",
                (CmpKind::Lt, true) => "setl",
                (CmpKind::Le, true) => "setle",
                (CmpKind::Gt, true) => "setg",
                (CmpKind::Ge, true) => "setge",
                (CmpKind::Lt, false) => "setb",
                (CmpKind::Le, false) => "setbe",
                (CmpKind::Gt, false) => "seta",
                (CmpKind::Ge, false) => "setae",
            };
            em.b.emit1(setcc, Operand::Reg(reg8(RAX)));
            store_res_gpr(em, res_id, RAX)?;
        }
        ValueClass::Bool | ValueClass::Char => {
            emit_load_scalar_peeled(ctx, em, lhs_id, RAX)?;
            emit_load_scalar_peeled(ctx, em, rhs_id, RCX)?;
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            let setcc = match kind {
                CmpKind::Eq => "sete",
                CmpKind::Ne => "setne",
                CmpKind::Lt => "setb",
                CmpKind::Le => "setbe",
                CmpKind::Gt => "seta",
                CmpKind::Ge => "setae",
            };
            em.b.emit1(setcc, Operand::Reg(reg8(RAX)));
            store_res_gpr(em, res_id, RAX)?;
        }
        ValueClass::Ptr if is_raw_or_weak_ptr => {
            emit_load_scalar_peeled(ctx, em, lhs_id, RAX)?;
            emit_load_scalar_peeled(ctx, em, rhs_id, RCX)?;
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            let setcc = match kind {
                CmpKind::Eq => "sete",
                CmpKind::Ne => "setne",
                CmpKind::Lt => "setb",
                CmpKind::Le => "setbe",
                CmpKind::Gt => "seta",
                CmpKind::Ge => "setae",
            };
            em.b.emit1(setcc, Operand::Reg(reg8(RAX)));
            store_res_gpr(em, res_id, RAX)?;
        }
        _ => {
            let lhs_val_ty = emit_load_value_addr(ctx, em, lhs_id, RDI)?;
            let _ = emit_load_value_addr(ctx, em, rhs_id, RSI)?;
            let cmp_sym = ctx.queue_cmp_type(lhs_val_ty)?;
            em.b.call_sym(cmp_sym);
            match kind {
                CmpKind::Eq => {
                    em.b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(0));
                    em.b.emit1("sete", Operand::Reg(reg8(RAX)));
                }
                CmpKind::Ne => {
                    em.b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(0));
                    em.b.emit1("setne", Operand::Reg(reg8(RAX)));
                }
                CmpKind::Lt => {
                    em.b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(-1));
                    em.b.emit1("sete", Operand::Reg(reg8(RAX)));
                }
                CmpKind::Le => {
                    em.b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(-1));
                    em.b.emit1("sete", Operand::Reg(reg8(RCX)));
                    em.b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(0));
                    em.b.emit1("sete", Operand::Reg(reg8(RAX)));
                    em.b.emit2("or", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RCX)));
                }
                CmpKind::Gt => {
                    em.b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(1));
                    em.b.emit1("sete", Operand::Reg(reg8(RAX)));
                }
                CmpKind::Ge => {
                    em.b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(1));
                    em.b.emit1("sete", Operand::Reg(reg8(RCX)));
                    em.b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(0));
                    em.b.emit1("sete", Operand::Reg(reg8(RAX)));
                    em.b.emit2("or", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RCX)));
                }
            }
            store_res_gpr(em, res_id, RAX)?;
        }
    }
    Ok(())
}

pub fn emit_runtime_hook(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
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
    let res = instr.result;
    if let Some(res_id) = res.filter(|res_id| !args.contains(res_id)) {
        let ty = em.local_type(res_id)?;
        let (peeled, _) = peeled_local_info(ctx, em, res_id)?;
        let is_text = matches!(
            ctx.workspace.type_table().get(peeled),
            Some(LoweredType::Builtin(LoweredBuiltinType::Str))
        );
        if !is_text && super::instr::type_needs_drop(ctx, ty)? {
            emit_drop_local_slot(ctx, em, res_id)?;
        }
    }

    if name.starts_with("board_") {
        for (&arg, register) in args.iter().zip([RDI, RSI, RDX]) {
            emit_load_scalar_peeled(ctx, em, arg, register)?;
        }
        ctx.mark_c_call(&mut em.b, CShape::registers());
        em.b.call_sym(format!("__fol_{name}"));
        if let Some(result) = res {
            let layout = em.local_layout(result)?;
            if !layout.is_zero_sized() {
                let offset = em.local_off(result)?;
                em.b.store_gpr_to_mem(super::emit::RBP, offset, RAX, layout.size);
            }
        }
        return Ok(());
    }

    match name {
        "echo" => emit_print_hook(ctx, em, args[0], res, PrintTarget::Echo),
        "write" => emit_print_hook(ctx, em, args[0], res, PrintTarget::Write),
        "write_err" => emit_print_hook(ctx, em, args[0], res, PrintTarget::WriteErr),
        "assert" => {
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            em.b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
            let ok_lbl = em.b.fresh_label("assert_ok");
            em.b.jcc_label("jnz", ok_lbl.clone());
            if let Some(&msg_id) = args.get(1) {
                emit_load_str_parts(ctx, em, msg_id, RDI, RSI)?;
            } else {
                em.b.mov_ri(RDI, 0);
                em.b.mov_ri(RSI, 0);
            }
            em.b.call_sym(ctx.trap_symbol("fol_rt_assert_fail"));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let res_off = em.local_off(res_id)?;
                let res_layout = em.local_layout(res_id)?;
                if !res_layout.is_zero_sized() {
                    em.b.mov_ri(RAX, 0);
                    em.b.store_gpr_to_mem(super::emit::RBP, res_off, RAX, res_layout.size);
                }
            }
            Ok(())
        }
        "exit_process" => {
            emit_load_scalar_peeled(ctx, em, args[0], RDI)?;
            em.b.call_sym("fol_rt_exit_process");
            em.b.emit0("ud2");
            Ok(())
        }
        "widen" => {
            let Some(res_id) = res else { return Ok(()) };
            let res_ty = em.local_type(res_id)?;
            if let Some(dst_signed) = ctx.int128_signedness(res_ty)? {
                let res_off = em.local_off(res_id)?;
                let (_, src_layout) = peeled_local_info(ctx, em, args[0])?;
                return helpers::emit_cast_to_128(
                    ctx, em, args[0], src_layout, dst_signed, res_off,
                );
            }
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            store_res_gpr(em, res_id, RAX)
        }
        "narrow" => emit_narrow_hook(ctx, em, args[0], res),
        "min" | "max" => {
            let Some(res_id) = res else { return Ok(()) };
            let (_, val_layout) = peeled_local_info(ctx, em, args[0])?;
            let is_signed = matches!(val_layout.class, ValueClass::Int { signed: true, .. });
            let cmov = match (name, is_signed) {
                ("min", true) => "cmovg",
                ("min", false) => "cmova",
                ("max", true) => "cmovl",
                _ => "cmovb",
            };
            if let (Some(dreg), Some(areg), Some(breg)) = (
                em.value_reg_of(res_id),
                em.value_reg_of(args[0]),
                em.value_reg_of(args[1]),
            ) {
                if dreg == areg {
                    em.b.emit2("cmp", Operand::Reg(reg64(dreg)), Operand::Reg(reg64(breg)));
                    em.b.emit2(cmov, Operand::Reg(reg64(dreg)), Operand::Reg(reg64(breg)));
                    return Ok(());
                }
                if dreg == breg {
                    em.b.emit2("cmp", Operand::Reg(reg64(dreg)), Operand::Reg(reg64(areg)));
                    em.b.emit2(cmov, Operand::Reg(reg64(dreg)), Operand::Reg(reg64(areg)));
                    return Ok(());
                }
                em.b.mov_rr(dreg, areg);
                em.b.emit2("cmp", Operand::Reg(reg64(dreg)), Operand::Reg(reg64(breg)));
                em.b.emit2(cmov, Operand::Reg(reg64(dreg)), Operand::Reg(reg64(breg)));
                return Ok(());
            }
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            let rhs_reg = if let Some(breg) = em.value_reg_of(args[1]) {
                breg
            } else {
                emit_load_scalar_peeled(ctx, em, args[1], RCX)?;
                RCX
            };
            em.b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Reg(reg64(rhs_reg)),
            );
            em.b.emit2(cmov, Operand::Reg(reg64(RAX)), Operand::Reg(reg64(rhs_reg)));
            store_res_gpr(em, res_id, RAX)
        }
        "abs" => {
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(i64::MIN));
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            let ok_lbl = em.b.fresh_label("abs_ok");
            em.b.jcc_label("jne", ok_lbl.clone());
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                em.b.mov_rr(RCX, RAX);
                em.b.emit1("neg", Operand::Reg(reg64(RCX)));
                em.b.emit2("cmovns", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "bit_and" => emit_bin_gpr_hook(ctx, em, args, res, "and"),
        "bit_or" => emit_bin_gpr_hook(ctx, em, args, res, "or"),
        "bit_xor" => emit_bin_gpr_hook(ctx, em, args, res, "xor"),
        "bit_not" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            em.b.emit1("not", Operand::Reg(reg64(RAX)));
            store_res_gpr(em, res_id, RAX)
        }
        "shl" | "shr" | "ushr" => {
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            emit_load_scalar_peeled(ctx, em, args[1], RCX)?;
            em.b.emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Imm(64));
            let ok_lbl = em.b.fresh_label("sh_ok");
            em.b.jcc_label("jb", ok_lbl.clone());
            em.b.mov_rr(RDI, RCX);
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_shift"));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                let op = match name {
                    "shl" => "shl",
                    "shr" => "sar",
                    "ushr" => "shr",
                    _ => unreachable!(),
                };
                em.b.emit2(op, Operand::Reg(reg64(RAX)), Operand::Reg(reg8(RCX)));
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "ult" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            emit_load_scalar_peeled(ctx, em, args[1], RCX)?;
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            em.b.emit1("setb", Operand::Reg(reg8(RAX)));
            store_res_gpr(em, res_id, RAX)
        }
        "rotl" | "rotr" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            emit_load_scalar_peeled(ctx, em, args[1], RCX)?;
            let op = if name == "rotl" { "rol" } else { "ror" };
            em.b.emit2(op, Operand::Reg(reg64(RAX)), Operand::Reg(reg8(RCX)));
            store_res_gpr(em, res_id, RAX)
        }
        "pop_count" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            emit_swar_popcount(&mut em.b);
            store_res_gpr(em, res_id, RAX)
        }
        "clz" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            let zero_lbl = em.b.fresh_label("clz_z");
            let done_lbl = em.b.fresh_label("clz_d");
            em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            em.b.jcc_label("jz", zero_lbl.clone());
            em.b.emit2("bsr", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            em.b.emit2("xor", Operand::Reg(reg64(RAX)), Operand::Imm(63));
            em.b.jmp_label(done_lbl.clone());
            em.b.label(zero_lbl);
            em.b.mov_ri(RAX, 64);
            em.b.label(done_lbl);
            store_res_gpr(em, res_id, RAX)
        }
        "ctz" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            let zero_lbl = em.b.fresh_label("ctz_z");
            let done_lbl = em.b.fresh_label("ctz_d");
            em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            em.b.jcc_label("jz", zero_lbl.clone());
            em.b.emit2("bsf", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            em.b.jmp_label(done_lbl.clone());
            em.b.label(zero_lbl);
            em.b.mov_ri(RAX, 64);
            em.b.label(done_lbl);
            store_res_gpr(em, res_id, RAX)
        }
        "checked_add" | "checked_sub" | "checked_mul" => {
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            emit_load_scalar_peeled(ctx, em, args[1], RCX)?;
            let op = match name {
                "checked_add" => "add",
                "checked_sub" => "sub",
                "checked_mul" => "imul",
                _ => unreachable!(),
            };
            em.b.emit2(op, Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            let ok_lbl = em.b.fresh_label("chk_ok");
            em.b.jcc_label("jno", ok_lbl.clone());
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "checked_div" => {
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            emit_load_scalar_peeled(ctx, em, args[1], RCX)?;
            em.b.emit2("test", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RCX)));
            let nz_lbl = em.b.fresh_label("cdiv_nz");
            em.b.jcc_label("jnz", nz_lbl.clone());
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_div_zero"));
            em.b.emit0("ud2");
            em.b.label(nz_lbl);
            let ok_lbl = em.b.fresh_label("cdiv_ok");
            em.b.emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Imm(-1));
            em.b.jcc_label("jne", ok_lbl.clone());
            em.b.emit2("mov", Operand::Reg(reg64(RDX)), Operand::Imm(i64::MIN));
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
            em.b.jcc_label("jne", ok_lbl.clone());
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
            em.b.emit0("cqo");
            em.b.emit1("idiv", Operand::Reg(reg64(RCX)));
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "wrapping_add" => emit_bin_gpr_hook(ctx, em, args, res, "add"),
        "wrapping_sub" => emit_bin_gpr_hook(ctx, em, args, res, "sub"),
        "wrapping_mul" => emit_bin_gpr_hook(ctx, em, args, res, "imul"),
        "saturating_add" | "saturating_sub" | "saturating_mul" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            emit_load_scalar_peeled(ctx, em, args[1], RCX)?;
            em.b.mov_rr(RDX, RAX);
            if name == "saturating_mul" {
                em.b.emit2("xor", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
            }
            let op = match name {
                "saturating_add" => "add",
                "saturating_sub" => "sub",
                "saturating_mul" => "imul",
                _ => unreachable!(),
            };
            em.b.emit2(op, Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            let ok_lbl = em.b.fresh_label("sat_ok");
            em.b.jcc_label("jno", ok_lbl.clone());
            em.b.emit2("sar", Operand::Reg(reg64(RDX)), Operand::Imm(63));
            em.b.emit2("mov", Operand::Reg(reg64(RAX)), Operand::Imm(i64::MAX));
            em.b.emit2("xor", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
            em.b.label(ok_lbl);
            store_res_gpr(em, res_id, RAX)
        }
        "int_to_flt" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            em.b.emit2(
                "cvtsi2sd",
                Operand::Reg(reg_xmm(0)),
                Operand::Reg(reg64(RAX)),
            );
            store_res_xmm64(em, res_id, 0)
        }
        "flt_to_int" => {
            let Some(res_id) = res else { return Ok(()) };
            load_f64_arg(ctx, em, args[0], 0)?;
            em.b.emit_f64_to_i64_saturating();
            store_res_gpr(em, res_id, RAX)
        }
        "flt_abs" => {
            let Some(res_id) = res else { return Ok(()) };
            load_f64_arg(ctx, em, args[0], 0)?;
            em.b.emit2("movq", Operand::Reg(reg64(RAX)), Operand::Reg(reg_xmm(0)));
            em.b.emit2("btr", Operand::Reg(reg64(RAX)), Operand::Imm(63));
            em.b.emit2("movq", Operand::Reg(reg_xmm(0)), Operand::Reg(reg64(RAX)));
            store_res_xmm64(em, res_id, 0)
        }
        "flt_bits" => {
            let Some(res_id) = res else { return Ok(()) };
            load_f64_arg(ctx, em, args[0], 0)?;
            em.b.emit2("movq", Operand::Reg(reg64(RAX)), Operand::Reg(reg_xmm(0)));
            store_res_gpr(em, res_id, RAX)
        }
        "flt_from_bits" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            em.b.emit2("movq", Operand::Reg(reg_xmm(0)), Operand::Reg(reg64(RAX)));
            store_res_xmm64(em, res_id, 0)
        }
        "is_nan" => {
            let Some(res_id) = res else { return Ok(()) };
            load_f64_arg(ctx, em, args[0], 0)?;
            em.b.emit2(
                "ucomisd",
                Operand::Reg(reg_xmm(0)),
                Operand::Reg(reg_xmm(0)),
            );
            em.b.emit1("setp", Operand::Reg(reg8(RAX)));
            store_res_gpr(em, res_id, RAX)
        }
        "is_inf" => {
            let Some(res_id) = res else { return Ok(()) };
            load_f64_arg(ctx, em, args[0], 0)?;
            em.b.emit2("movq", Operand::Reg(reg64(RAX)), Operand::Reg(reg_xmm(0)));
            em.b.emit2("btr", Operand::Reg(reg64(RAX)), Operand::Imm(63));
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Imm(0x7ff0_0000_0000_0000_u64 as i64),
            );
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            em.b.emit1("sete", Operand::Reg(reg8(RAX)));
            store_res_gpr(em, res_id, RAX)
        }
        "flt_is_finite" => {
            let Some(res_id) = res else { return Ok(()) };
            load_f64_arg(ctx, em, args[0], 0)?;
            em.b.emit2("movq", Operand::Reg(reg64(RAX)), Operand::Reg(reg_xmm(0)));
            em.b.emit2("btr", Operand::Reg(reg64(RAX)), Operand::Imm(63));
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Imm(0x7ff0_0000_0000_0000_u64 as i64),
            );
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            em.b.emit1("setb", Operand::Reg(reg8(RAX)));
            store_res_gpr(em, res_id, RAX)
        }
        "flt_copysign" => emit_f64_bin_call(ctx, em, args, res, "fol_rt_copysign_f64"),
        "chr_to_int" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            store_res_gpr(em, res_id, RAX)
        }
        "int_to_chr" => {
            emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
            let bad_lbl = em.b.fresh_label("i2c_bad");
            let ok_lbl = em.b.fresh_label("i2c_ok");
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Imm(0x10_FFFF));
            em.b.jcc_label("ja", bad_lbl.clone());
            em.b.mov_rr(RCX, RAX);
            em.b.emit2("sub", Operand::Reg(reg64(RCX)), Operand::Imm(0xD800));
            em.b.emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Imm(0x0800));
            em.b.jcc_label("jae", ok_lbl.clone());
            em.b.label(bad_lbl);
            em.b.mov_rr(RDI, RAX);
            em.b.call_sym(ctx.trap_symbol("fol_rt_panic_code_point"));
            em.b.emit0("ud2");
            em.b.label(ok_lbl);
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        // String and character helpers
        "str_byte_len" => {
            let Some(res_id) = res else { return Ok(()) };
            emit_load_str_parts(ctx, em, args[0], R11, RAX)?;
            store_res_gpr(em, res_id, RAX)
        }
        "str_char_len" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_str_char_len"),
        "str_width" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_str_width"),
        "str_valid_utf8" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_str_valid_utf8"),
        "hash_bytes" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_hash_bytes"),
        "chr_width" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_chr_width"),
        "chr_upper" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_chr_upper"),
        "chr_lower" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_chr_lower"),
        "chr_is_alpha" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_chr_is_alpha"),
        "chr_is_digit" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_chr_is_digit"),
        "chr_is_space" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_chr_is_space"),
        "str_sub" => emit_out_str_call(em, res, |em, out_reg| {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            emit_load_scalar_peeled(ctx, em, args[1], RDX)?;
            emit_load_scalar_peeled(ctx, em, args[2], RCX)?;
            em.b.mov_rr(R8, out_reg);
            em.b.call_sym("fol_rt_str_sub");
            Ok(())
        }),
        "str_char" => {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            emit_load_scalar_peeled(ctx, em, args[1], RDX)?;
            em.b.call_sym("fol_rt_str_char");
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "str_char_index" => {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            emit_load_scalar_peeled(ctx, em, args[1], RDX)?;
            em.b.call_sym("fol_rt_str_char_index");
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "utf8_prefix_len" => emit_vec_to_gpr_call(ctx, em, args[0], res, "fol_rt_utf8_prefix_len"),
        "bytes_valid_utf8" => {
            emit_vec_to_gpr_call(ctx, em, args[0], res, "fol_rt_bytes_valid_utf8")
        }
        "str_bytes" => emit_str_to_vec_call(ctx, em, args[0], res, "fol_rt_str_bytes"),
        "str_from_bytes" => emit_vec_to_str_call(ctx, em, args[0], res, "fol_rt_str_from_bytes"),
        "str_chars" => emit_str_to_vec_call(ctx, em, args[0], res, "fol_rt_str_chars"),
        "str_from_chars" => emit_vec_to_str_call(ctx, em, args[0], res, "fol_rt_str_from_chars"),
        "bytes_equal_ct" => emit_str2_to_gpr_call(ctx, em, args, res, "fol_rt_bytes_equal_ct"),
        "str_byte" => {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            emit_load_scalar_peeled(ctx, em, args[1], RDX)?;
            let done = em.b.fresh_label("byte");
            em.b.mov_ri(RAX, -1);
            em.b.emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RSI)));
            em.b.jcc_label("jae", done.clone());
            let place = Operand::Mem(mem_base_index(RDI, RDX, 1, 0, Some(8)));
            em.b.emit2("movzx", Operand::Reg(reg32(RAX)), place);
            em.b.label(done);
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "byte_to_str" => emit_out_str_call(em, res, |em, out_reg| {
            emit_load_scalar_peeled(ctx, em, args[0], RDI)?;
            em.b.mov_rr(RSI, out_reg);
            em.b.call_sym("fol_rt_byte_to_str");
            Ok(())
        }),
        "chr_to_str" => emit_out_str_call(em, res, |em, out_reg| {
            emit_load_scalar_peeled(ctx, em, args[0], RDI)?;
            em.b.mov_rr(RSI, out_reg);
            em.b.call_sym("fol_rt_chr_to_str");
            Ok(())
        }),
        "str_find" => {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            emit_load_str_parts(ctx, em, args[1], RDX, RCX)?;
            em.b.call_sym("fol_rt_str_find");
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "str_find_from" => {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            emit_load_str_parts(ctx, em, args[1], RDX, RCX)?;
            emit_load_scalar_peeled(ctx, em, args[2], R8)?;
            em.b.call_sym("fol_rt_str_find_from");
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "str_replace" => emit_out_str_call(em, res, |em, out_reg| {
            // The out pointer is the seventh argument and goes on the stack.
            em.b.mov_rr(RAX, out_reg);
            em.b.emit_sub_rsp(16);
            em.b.emit2(
                "mov",
                Operand::Mem(mem_rsp(0, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            emit_load_str_parts(ctx, em, args[1], RDX, RCX)?;
            emit_load_str_parts(ctx, em, args[2], R8, R9)?;
            em.b.call_sym("fol_rt_str_replace");
            em.b.emit_add_rsp(16);
            Ok(())
        }),
        "str_trim" => emit_str_to_str_call(ctx, em, args[0], res, "fol_rt_str_trim"),
        "str_upper" => emit_str_to_str_call(ctx, em, args[0], res, "fol_rt_str_upper"),
        "str_lower" => emit_str_to_str_call(ctx, em, args[0], res, "fol_rt_str_lower"),
        "str_normalize" => emit_out_str_call(em, res, |em, out_reg| {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            emit_load_scalar_peeled(ctx, em, args[1], RDX)?;
            em.b.mov_rr(RCX, out_reg);
            em.b.call_sym("fol_rt_str_normalize");
            Ok(())
        }),
        "str_is_normalized" => {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            emit_load_scalar_peeled(ctx, em, args[1], RDX)?;
            em.b.call_sym("fol_rt_str_is_normalized");
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "int_to_str" => emit_out_str_call(em, res, |em, out_reg| {
            emit_load_scalar_peeled(ctx, em, args[0], RDI)?;
            em.b.mov_rr(RSI, out_reg);
            em.b.call_sym("fol_rt_int_to_str");
            Ok(())
        }),
        "float_to_str" => emit_out_str_call(em, res, |em, out_reg| {
            load_f64_arg(ctx, em, args[0], 0)?;
            emit_load_scalar_peeled(ctx, em, args[1], RDI)?;
            em.b.mov_rr(RSI, out_reg);
            em.b.call_sym("fol_rt_float_to_str_fixed");
            Ok(())
        }),
        "flt_to_str_exact" => emit_out_str_call(em, res, |em, out_reg| {
            load_f64_arg(ctx, em, args[0], 0)?;
            em.b.mov_rr(RDI, out_reg);
            em.b.call_sym("fol_rt_float_to_str");
            Ok(())
        }),
        "parse_int" => {
            em.b.emit_sub_rsp(16);
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            em.b.mov_rr(RDX, super::emit::RSP);
            em.b.call_sym("fol_rt_parse_int");
            em.b.emit2("cmp", Operand::Mem(mem_rsp(0, Some(8))), Operand::Imm(0));
            let ok_lbl = em.b.fresh_label("pi_ok");
            em.b.jcc_label("jne", ok_lbl.clone());
            emit_load_scalar_peeled(ctx, em, args[1], RAX)?;
            em.b.label(ok_lbl);
            em.b.emit_add_rsp(16);
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "parse_flt" => {
            em.b.emit_sub_rsp(16);
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            em.b.mov_rr(RDX, super::emit::RSP);
            em.b.call_sym("fol_rt_parse_flt");
            em.b.emit2("cmp", Operand::Mem(mem_rsp(0, Some(8))), Operand::Imm(0));
            let ok_lbl = em.b.fresh_label("pf_ok");
            em.b.jcc_label("jne", ok_lbl.clone());
            load_f64_arg(ctx, em, args[1], 0)?;
            em.b.label(ok_lbl);
            em.b.emit_add_rsp(16);
            if let Some(res_id) = res {
                store_res_xmm64(em, res_id, 0)?;
            }
            Ok(())
        }
        "parse_flt_strict" => {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            em.b.mov_ri(RDX, 0);
            em.b.call_sym("fol_rt_parse_flt_strict");
            if let Some(res_id) = res {
                store_res_xmm64(em, res_id, 0)?;
            }
            Ok(())
        }
        // Math
        "sqrt" => emit_sqrt(ctx, em, args[0], res),
        "sin" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_sin_f64"),
        "cos" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_cos_f64"),
        "tan" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_tan_f64"),
        "asin" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_asin_f64"),
        "acos" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_acos_f64"),
        "atan" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_atan_f64"),
        "atan2" => emit_f64_bin_call(ctx, em, args, res, "fol_rt_atan2_f64"),
        "ln" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_ln_f64"),
        "log2" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_log2_f64"),
        "log10" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_log10_f64"),
        "exp" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_exp_f64"),
        "hypot" => emit_f64_bin_call(ctx, em, args, res, "fol_rt_hypot_f64"),
        "flt_floor" => emit_f64_round_to_int(ctx, em, args[0], res, "fol_rt_floor_f64"),
        "flt_ceil" => emit_f64_round_to_int(ctx, em, args[0], res, "fol_rt_ceil_f64"),
        "flt_round" => emit_f64_round_to_int(ctx, em, args[0], res, "fol_rt_round_f64"),
        "flt_floor_f" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_floor_f64"),
        "flt_ceil_f" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_ceil_f64"),
        "flt_trunc_f" => emit_f64_un_call(ctx, em, args[0], res, "fol_rt_trunc_f64"),
        "flt_rem" => emit_f64_bin_call(ctx, em, args, res, "fol_rt_rem_f64"),
        "flt_mul_add" => {
            load_f64_arg(ctx, em, args[0], 0)?;
            load_f64_arg(ctx, em, args[1], 1)?;
            load_f64_arg(ctx, em, args[2], 2)?;
            em.b.call_sym("fol_rt_mul_add_f64");
            if let Some(res_id) = res {
                store_res_xmm64(em, res_id, 0)?;
            }
            Ok(())
        }
        "flt_next_after" => emit_f64_bin_call(ctx, em, args, res, "fol_rt_next_after_f64"),
        // Time, threads, random, and process metadata
        "now_ms" => emit_nullary_gpr_call(em, res, "fol_rt_now_ms"),
        "now_ns" => emit_nullary_gpr_call(em, res, "fol_rt_now_ns"),
        "mono_ns" => emit_nullary_gpr_call(em, res, "fol_rt_mono_ns"),
        "clock_monotonic_ns" => emit_nullary_gpr_call(em, res, "fol_rt_clock_monotonic_ns"),
        "sleep_ms" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_sleep_ms"),
        "sleep_ns" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_sleep_ns"),
        "cpu_count" => emit_nullary_gpr_call(em, res, "fol_rt_cpu_count"),
        "thread_id" => emit_nullary_gpr_call(em, res, "fol_rt_thread_id"),
        "thread_yield" => emit_nullary_gpr_call(em, res, "fol_rt_thread_yield"),
        "random_int" => {
            emit_load_scalar_peeled(ctx, em, args[0], RDI)?;
            emit_load_scalar_peeled(ctx, em, args[1], RSI)?;
            em.b.call_sym("fol_rt_random_int");
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "random_flt" => {
            em.b.call_sym("fol_rt_random_flt");
            if let Some(res_id) = res {
                store_res_xmm64(em, res_id, 0)?;
            }
            Ok(())
        }
        "random_bytes" => emit_out_vec_call(em, res, |em, out_reg| {
            emit_load_scalar_peeled(ctx, em, args[0], RDI)?;
            em.b.mov_rr(RSI, out_reg);
            em.b.call_sym("fol_rt_random_bytes");
            Ok(())
        }),
        "process_id" => emit_nullary_gpr_call(em, res, "fol_rt_process_id"),
        "arg_count" => emit_nullary_gpr_call(em, res, "fol_rt_arg_count"),
        "arg_program" => emit_nullary_str_call(em, res, "fol_rt_arg_program"),
        "arg_at" => emit_out_str_call(em, res, |em, out_reg| {
            emit_load_scalar_peeled(ctx, em, args[0], RDI)?;
            em.b.mov_rr(RSI, out_reg);
            em.b.call_sym("fol_rt_arg_at");
            Ok(())
        }),
        "env_var" => emit_str_to_str_call(ctx, em, args[0], res, "fol_rt_env_var"),
        "set_env_var" => emit_str2_to_gpr_call(ctx, em, args, res, "fol_rt_set_env_var"),
        "unset_env_var" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_unset_env_var"),
        "run_status" => {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            let _ = emit_load_value_addr(ctx, em, args[1], RDX)?;
            em.b.call_sym("fol_rt_run_status");
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        "shell" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_shell"),
        "shell_out" => emit_str_to_str_call(ctx, em, args[0], res, "fol_rt_shell_out"),
        // Filesystem hooks
        "file_exists" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_file_exists"),
        "is_file" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_is_file"),
        "is_dir" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_is_dir"),
        "file_size" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_file_size"),
        "file_mtime" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_file_mtime"),
        "read_file" => emit_str_to_str_call(ctx, em, args[0], res, "fol_rt_read_file"),
        "write_file" => emit_str2_to_gpr_call(ctx, em, args, res, "fol_rt_write_file"),
        "append_file" => emit_str2_to_gpr_call(ctx, em, args, res, "fol_rt_append_file"),
        "rename_file" => emit_str2_to_gpr_call(ctx, em, args, res, "fol_rt_rename_file"),
        "copy_file" => emit_str2_to_gpr_call(ctx, em, args, res, "fol_rt_copy_file"),
        "remove_file" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_remove_file"),
        "make_dir" => emit_str_to_gpr_call(ctx, em, args[0], res, "fol_rt_make_dir"),
        "current_dir" => emit_nullary_str_call(em, res, "fol_rt_current_dir"),
        "temp_dir" => emit_nullary_str_call(em, res, "fol_rt_temp_dir"),
        "home_dir" => emit_nullary_str_call(em, res, "fol_rt_home_dir"),
        "read_bytes" => emit_str_to_vec_call(ctx, em, args[0], res, "fol_rt_read_bytes"),
        "write_bytes" => {
            emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
            let _ = emit_load_value_addr(ctx, em, args[1], RDX)?;
            em.b.call_sym("fol_rt_write_bytes");
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
        // Terminal hooks
        "term_cols" => emit_nullary_gpr_call(em, res, "fol_rt_term_cols"),
        "term_rows" => emit_nullary_gpr_call(em, res, "fol_rt_term_rows"),
        "raw_mode" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_raw_mode"),
        "read_key" => emit_nullary_gpr_call(em, res, "fol_rt_read_key"),
        "read_key_ms" => emit_gpr1_to_gpr_call(ctx, em, args[0], res, "fol_rt_read_key_ms"),
        other => {
            if let Some(spec) = hosted_hook_spec(other) {
                emit_flat_c_hook_call(ctx, em, spec, args, res)
            } else {
                Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    format!("runtime hook '.{other}' is unsupported"),
                ))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum FlatSlot {
    Scalar(LoweredLocalId),
    Addr(LoweredLocalId),
    StrPtr(LoweredLocalId),
    StrLen(LoweredLocalId),
    OutPtr(Option<LoweredLocalId>),
    /// The scratch text slot this many bytes above the stack pointer.
    OutText(i64),
}

/// Loads one flat C-ABI argument slot into `dst_reg`, clobbering at most `R10` and `dst_reg`.
fn emit_load_flat_slot(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    slot: FlatSlot,
    dst_reg: u8,
) -> BackendResult<()> {
    match slot {
        FlatSlot::Scalar(local_id) => {
            let _ = emit_load_scalar_peeled(ctx, em, local_id, dst_reg)?;
        }
        FlatSlot::Addr(local_id) => {
            let _ = emit_load_value_addr(ctx, em, local_id, dst_reg)?;
        }
        FlatSlot::StrPtr(local_id) => {
            let _ = emit_load_value_addr(ctx, em, local_id, R10)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
        }
        FlatSlot::StrLen(local_id) => {
            let _ = emit_load_value_addr(ctx, em, local_id, R10)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_base(R10, 8, Some(64))),
            );
        }
        FlatSlot::OutPtr(Some(res_id)) => {
            let res_off = em.local_off(res_id)?;
            em.b.lea_rbp(dst_reg, res_off);
        }
        FlatSlot::OutText(offset) => {
            em.b.emit2(
                "lea",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_rsp(offset, None)),
            );
        }
        FlatSlot::OutPtr(None) => {
            em.b.mov_ri(dst_reg, 0);
        }
    }
    Ok(())
}

/// Marshals flat SysV AMD64 GPR arguments (including stack spills past 6 slots) and calls a hosted C-ABI hook.
fn emit_flat_c_hook_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    spec: HostedHookSpec,
    args: &[LoweredLocalId],
    res: Option<LoweredLocalId>,
) -> BackendResult<()> {
    if args.len() != spec.params.len() {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "runtime hook '{}' expected {} argument(s), got {}",
                spec.symbol,
                spec.params.len(),
                args.len()
            ),
        ));
    }
    let mut slots = Vec::with_capacity(spec.params.len() + 2);
    for (&kind, &arg_id) in spec.params.iter().zip(args.iter()) {
        match kind {
            HostedValueType::Int | HostedValueType::Bool => slots.push(FlatSlot::Scalar(arg_id)),
            HostedValueType::Str => {
                slots.push(FlatSlot::StrPtr(arg_id));
                slots.push(FlatSlot::StrLen(arg_id));
            }
            HostedValueType::VecInt
            | HostedValueType::VecU8
            | HostedValueType::MutBorrowVecU8
            | HostedValueType::VecStr => {
                slots.push(FlatSlot::Addr(arg_id));
            }
        }
    }
    match spec.ret {
        HostedValueType::Str => {
            slots.push(FlatSlot::OutText(flat_stack_bytes(slots.len() + 1) as i64));
            emit_out_str_call(em, res, |em, _| {
                emit_flat_slots_call(ctx, em, spec.symbol, &slots)
            })
        }
        HostedValueType::VecInt
        | HostedValueType::VecU8
        | HostedValueType::MutBorrowVecU8
        | HostedValueType::VecStr => {
            slots.push(FlatSlot::OutPtr(res));
            emit_flat_slots_call(ctx, em, spec.symbol, &slots)
        }
        HostedValueType::Int | HostedValueType::Bool => {
            emit_flat_slots_call(ctx, em, spec.symbol, &slots)?;
            if let Some(res_id) = res {
                store_res_gpr(em, res_id, RAX)?;
            }
            Ok(())
        }
    }
}

/// The stack space of the arguments past the sixth, rounded to 16 bytes.
fn flat_stack_bytes(slots: usize) -> u64 {
    ((slots.saturating_sub(6) * 8 + 15) & !15) as u64
}

fn emit_flat_slots_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    symbol: &str,
    slots: &[FlatSlot],
) -> BackendResult<()> {
    let stack_bytes = flat_stack_bytes(slots.len());
    if stack_bytes > 0 {
        em.b.emit_sub_rsp(stack_bytes);
        for (i, &slot) in slots[6..].iter().enumerate() {
            emit_load_flat_slot(ctx, em, slot, RAX)?;
            em.b.emit2(
                "mov",
                Operand::Mem(mem_rsp((i * 8) as i64, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        }
    }

    const ARG_REGS: [u8; 6] = [RDI, RSI, RDX, RCX, R8, R9];
    for (&slot, &reg) in slots.iter().take(6).zip(ARG_REGS.iter()) {
        emit_load_flat_slot(ctx, em, slot, reg)?;
    }

    em.b.call_sym(symbol);
    if stack_bytes > 0 {
        em.b.emit_add_rsp(stack_bytes);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum PrintTarget {
    Echo,
    Write,
    WriteErr,
}

fn emit_print_hook(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
    target: PrintTarget,
) -> BackendResult<()> {
    let (peeled_ty, val_layout) = peeled_local_info(ctx, em, arg_id)?;
    let is_str = matches!(
        ctx.workspace.type_table().get(peeled_ty),
        Some(LoweredType::Builtin(LoweredBuiltinType::Str))
    );

    if is_str {
        emit_load_str_parts(ctx, em, arg_id, RDI, RSI)?;
        let sym = match target {
            PrintTarget::Echo => "fol_rt_echo_str",
            PrintTarget::Write => "fol_rt_write_str",
            PrintTarget::WriteErr => "fol_rt_write_err_str",
        };
        em.b.call_sym(sym);
    } else if matches!(target, PrintTarget::WriteErr) {
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "write_err requires a str operand",
        ));
    } else if let Some(signed_128) = ctx.int128_signedness(peeled_ty)? {
        helpers::emit_load_128(ctx, em, arg_id, RDI, RSI)?;
        let sym = match (target, signed_128) {
            (PrintTarget::Echo, true) => "fol_rt_echo_i128",
            (PrintTarget::Echo, false) => "fol_rt_echo_u128",
            (PrintTarget::Write, true) => "fol_rt_write_i128",
            (PrintTarget::Write, false) => "fol_rt_write_u128",
            (PrintTarget::WriteErr, _) => unreachable!(),
        };
        em.b.call_sym(sym);
    } else {
        match (target, val_layout.class) {
            (PrintTarget::Echo, ValueClass::Int { signed: true, .. }) => {
                emit_load_scalar_peeled(ctx, em, arg_id, RDI)?;
                em.b.call_sym("fol_rt_echo_i64");
            }
            (PrintTarget::Echo, ValueClass::Int { signed: false, .. }) => {
                emit_load_scalar_peeled(ctx, em, arg_id, RDI)?;
                em.b.call_sym("fol_rt_echo_u64");
            }
            (PrintTarget::Echo, ValueClass::Float { bits: 64 }) => {
                emit_load_value_addr(ctx, em, arg_id, R10)?;
                em.b.load_xmm_from_mem(0, R10, 0, 64);
                em.b.call_sym("fol_rt_echo_f64");
            }
            (PrintTarget::Echo, ValueClass::Float { bits: 32 }) => {
                emit_load_value_addr(ctx, em, arg_id, R10)?;
                em.b.load_xmm_from_mem(0, R10, 0, 32);
                em.b.call_sym("fol_rt_echo_f32");
            }
            (PrintTarget::Echo, ValueClass::Bool) => {
                emit_load_scalar_peeled(ctx, em, arg_id, RDI)?;
                em.b.call_sym("fol_rt_echo_bool");
            }
            (PrintTarget::Echo, ValueClass::Char) => {
                emit_load_scalar_peeled(ctx, em, arg_id, RDI)?;
                em.b.call_sym("fol_rt_echo_char");
            }
            (PrintTarget::Write, ValueClass::Int { signed: true, .. }) => {
                emit_load_scalar_peeled(ctx, em, arg_id, RDI)?;
                em.b.call_sym("fol_rt_write_i64");
            }
            (PrintTarget::Write, ValueClass::Int { signed: false, .. }) => {
                emit_load_scalar_peeled(ctx, em, arg_id, RDI)?;
                em.b.call_sym("fol_rt_write_u64");
            }
            (PrintTarget::Write, ValueClass::Float { bits: 64 }) => {
                emit_load_value_addr(ctx, em, arg_id, R10)?;
                em.b.load_xmm_from_mem(0, R10, 0, 64);
                em.b.call_sym("fol_rt_write_f64");
            }
            (PrintTarget::Write, ValueClass::Float { bits: 32 }) => {
                emit_load_value_addr(ctx, em, arg_id, R10)?;
                em.b.load_xmm_from_mem(0, R10, 0, 32);
                em.b.call_sym("fol_rt_write_f32");
            }
            (PrintTarget::Write, ValueClass::Bool) => {
                emit_load_scalar_peeled(ctx, em, arg_id, RDI)?;
                em.b.call_sym("fol_rt_write_bool");
            }
            (PrintTarget::Write, ValueClass::Char) => {
                emit_load_scalar_peeled(ctx, em, arg_id, RDI)?;
                em.b.call_sym("fol_rt_write_char");
            }
            _ => {
                let val_ty = emit_load_value_addr(ctx, em, arg_id, RDI)?;
                let fmt_sym = ctx.queue_fmt_type(val_ty)?;
                em.b.call_sym(fmt_sym);
                if matches!(target, PrintTarget::Echo) {
                    em.b.call_sym("fol_rt_write_newline");
                }
            }
        }
    }

    if let Some(res_id) = res {
        if res_id != arg_id {
            emit_drop_local_slot(ctx, em, res_id)?;
            let res_off = em.local_off(res_id)?;
            let res_ty = em.local_type(res_id)?;
            let arg_off = em.local_off(arg_id)?;
            let arg_ty = em.local_type(arg_id)?;
            let arg_is_borrow = ctx.is_borrowed_type(arg_ty)?;
            let res_is_borrow = ctx.is_borrowed_type(res_ty)?;
            let arg_is_owned = ctx.is_owned_type(arg_ty)?;
            let res_is_owned = ctx.is_owned_type(res_ty)?;
            if (arg_is_borrow && !res_is_borrow)
                || (arg_is_owned && !res_is_owned)
                || em.is_mutex_local(arg_id)
            {
                let _ = emit_load_arg_of_type_addr(ctx, em, arg_id, res_ty, R11)?;
                em.b.lea_rbp(R10, res_off);
                emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
            } else {
                em.b.lea_rbp(R10, res_off);
                em.b.lea_rbp(R11, arg_off);
                emit_deep_clone_value_at(ctx, &mut em.b, res_ty, R10, R11)?;
            }
        }
    }
    Ok(())
}

/// Narrows from or to a 128-bit integer, whose signedness is given.
#[allow(clippy::too_many_arguments)]
fn emit_narrow_wide(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    source: LoweredLocalId,
    source_layout: TypeLayout,
    wide_source: Option<bool>,
    wide_result: Option<bool>,
    res_off: i64,
    rec: &RecoverLayout,
) -> BackendResult<()> {
    let is_signed =
        |layout: TypeLayout| matches!(layout.class, ValueClass::Int { signed: true, .. });
    let from_signed = wide_source.unwrap_or(is_signed(source_layout));
    let to_signed = wide_result.unwrap_or(is_signed(rec.ok_layout));
    let upper_half = |em: &mut RoutineEmitter<'_>, to: u8, from: u8, signed: bool| {
        if signed {
            em.b.emit2("mov", Operand::Reg(reg64(to)), Operand::Reg(reg64(from)));
            em.b.emit2("sar", Operand::Reg(reg64(to)), Operand::Imm(63));
        } else {
            em.b.emit2("mov", Operand::Reg(reg64(to)), Operand::Imm(0));
        }
    };
    if wide_source.is_some() {
        helpers::emit_load_128(ctx, em, source, RAX, RDX)?;
    } else {
        emit_load_scalar_peeled(ctx, em, source, RAX)?;
        upper_half(em, RDX, RAX, from_signed);
    }

    let failed = em.b.fresh_label("nar_err");
    let done = em.b.fresh_label("nar_done");
    if from_signed != to_signed {
        em.b.emit2("test", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RDX)));
        em.b.jcc_label("js", failed.clone());
    }
    if let ValueClass::Int { bits, signed } = rec.ok_layout.class {
        // The value fits when its lowest bits, extended again, give it back.
        em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RAX)));
        if bits < 64 {
            let unused = Operand::Imm(64 - i64::from(bits));
            let back = if signed { "sar" } else { "shr" };
            em.b.emit2("shl", Operand::Reg(reg64(RCX)), unused.clone());
            em.b.emit2(back, Operand::Reg(reg64(RCX)), unused);
        }
        em.b.emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RAX)));
        em.b.jcc_label("jne", failed.clone());
        upper_half(em, RCX, RAX, signed);
        em.b.emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RDX)));
        em.b.jcc_label("jne", failed.clone());
    }
    let payload = res_off + rec.payload_offset as i64;
    for (tag, layout) in [(0, rec.ok_layout), (1, rec.err_layout)] {
        let place = Operand::Mem(mem_rbp(res_off, Some(8)));
        em.b.emit2("mov", place, Operand::Imm(tag));
        em.b.store_gpr_to_mem(super::emit::RBP, payload, RAX, layout.size.min(8));
        if layout.size == 16 {
            em.b.store_gpr_to_mem(super::emit::RBP, payload + 8, RDX, 8);
        }
        if tag == 0 {
            em.b.jmp_label(done.clone());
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
    let ok_ty = em
        .routine
        .locals
        .get(res_id)
        .and_then(|l| l.type_id)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "narrow result missing ok type",
            )
        })?;
    let err_ty = em.routine.recoverable_error_type(res_id).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            "narrow result missing recoverable error type",
        )
    })?;
    let rec = ctx.layout.recover_layout(Some(ok_ty), err_ty)?;
    let (src_ty, src_layout) = peeled_local_info(ctx, em, arg_id)?;
    let wide_source = ctx.int128_signedness(src_ty)?;
    let wide_result = ctx.int128_signedness(ok_ty)?;
    if wide_source.is_some() || wide_result.is_some() {
        let (signed, to_signed) = (wide_source, wide_result);
        return emit_narrow_wide(
            ctx, em, arg_id, src_layout, signed, to_signed, res_off, &rec,
        );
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

    emit_load_scalar_peeled(ctx, em, arg_id, RAX)?;
    let fail_lbl = em.b.fresh_label("nar_err");
    let done_lbl = em.b.fresh_label("nar_done");

    match (src_signed, dst_signed) {
        (true, true) => {
            if dst_bits < src_bits {
                let (min_v, max_v) = signed_bounds(dst_bits);
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(min_v));
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.jcc_label("jl", fail_lbl.clone());
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(max_v));
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.jcc_label("jg", fail_lbl.clone());
            }
        }
        (false, false) => {
            if dst_bits < src_bits {
                let max_u = unsigned_max(dst_bits);
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(max_u as i64));
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.jcc_label("ja", fail_lbl.clone());
            }
        }
        (true, false) => {
            em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            em.b.jcc_label("js", fail_lbl.clone());
            if dst_bits < 64 {
                let max_u = unsigned_max(dst_bits);
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(max_u as i64));
                em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.jcc_label("ja", fail_lbl.clone());
            }
        }
        (false, true) => {
            let (_, max_s) = signed_bounds(dst_bits);
            em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(max_s));
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            em.b.jcc_label("ja", fail_lbl.clone());
        }
    }

    // Fits: tag = 0, payload = truncated dst value.
    em.b.emit2(
        "mov",
        Operand::Mem(mem_rbp(res_off, Some(8))),
        Operand::Imm(0),
    );
    em.b.store_gpr_to_mem(
        super::emit::RBP,
        res_off + rec.payload_offset as i64,
        RAX,
        rec.ok_layout.size,
    );
    em.b.jmp_label(done_lbl.clone());

    // Out of range: tag = 1, payload = original src value.
    em.b.label(fail_lbl);
    em.b.emit2(
        "mov",
        Operand::Mem(mem_rbp(res_off, Some(8))),
        Operand::Imm(1),
    );
    em.b.store_gpr_to_mem(
        super::emit::RBP,
        res_off + rec.payload_offset as i64,
        RAX,
        rec.err_layout.size,
    );
    em.b.label(done_lbl);
    Ok(())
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

fn emit_swar_popcount(b: &mut FnBuilder) {
    // Baseline x86_64 SWAR popcount on RAX, result in RAX.
    b.mov_rr(RCX, RAX);
    b.emit2("shr", Operand::Reg(reg64(RCX)), Operand::Imm(1));
    b.emit2(
        "mov",
        Operand::Reg(reg64(RDX)),
        Operand::Imm(0x5555_5555_5555_5555_u64 as i64),
    );
    b.emit2("and", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RDX)));
    b.emit2("sub", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));

    b.mov_rr(RCX, RAX);
    b.emit2(
        "mov",
        Operand::Reg(reg64(RDX)),
        Operand::Imm(0x3333_3333_3333_3333_u64 as i64),
    );
    b.emit2("and", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
    b.emit2("shr", Operand::Reg(reg64(RCX)), Operand::Imm(2));
    b.emit2("and", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RDX)));
    b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));

    b.mov_rr(RCX, RAX);
    b.emit2("shr", Operand::Reg(reg64(RCX)), Operand::Imm(4));
    b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
    b.emit2(
        "mov",
        Operand::Reg(reg64(RDX)),
        Operand::Imm(0x0f0f_0f0f_0f0f_0f0f_u64 as i64),
    );
    b.emit2("and", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));

    b.emit2(
        "mov",
        Operand::Reg(reg64(RDX)),
        Operand::Imm(0x0101_0101_0101_0101_u64 as i64),
    );
    b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
    b.emit2("shr", Operand::Reg(reg64(RAX)), Operand::Imm(56));
}

fn emit_bin_gpr_hook(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    args: &[LoweredLocalId],
    res: Option<LoweredLocalId>,
    op: &str,
) -> BackendResult<()> {
    let Some(res_id) = res else { return Ok(()) };
    emit_load_scalar_peeled(ctx, em, args[0], RAX)?;
    emit_load_scalar_peeled(ctx, em, args[1], RCX)?;
    em.b.emit2(op, Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
    store_res_gpr(em, res_id, RAX)
}

fn emit_nullary_gpr_call(
    em: &mut RoutineEmitter<'_>,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    em.b.call_sym(sym);
    if let Some(res_id) = res {
        store_res_gpr(em, res_id, RAX)?;
    }
    Ok(())
}

fn emit_gpr1_to_gpr_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    emit_load_scalar_peeled(ctx, em, arg_id, RDI)?;
    em.b.call_sym(sym);
    if let Some(res_id) = res {
        store_res_gpr(em, res_id, RAX)?;
    }
    Ok(())
}

fn emit_str_to_gpr_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    emit_load_str_parts(ctx, em, arg_id, RDI, RSI)?;
    em.b.call_sym(sym);
    if let Some(res_id) = res {
        store_res_gpr(em, res_id, RAX)?;
    }
    Ok(())
}

fn emit_str_to_str_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    emit_out_str_call(em, res, |em, out_reg| {
        emit_load_str_parts(ctx, em, arg_id, RDI, RSI)?;
        em.b.mov_rr(RDX, out_reg);
        em.b.call_sym(sym);
        Ok(())
    })
}

fn emit_str2_to_gpr_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    args: &[LoweredLocalId],
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    emit_load_str_parts(ctx, em, args[0], RDI, RSI)?;
    emit_load_str_parts(ctx, em, args[1], RDX, RCX)?;
    em.b.call_sym(sym);
    if let Some(res_id) = res {
        store_res_gpr(em, res_id, RAX)?;
    }
    Ok(())
}

fn emit_nullary_str_call(
    em: &mut RoutineEmitter<'_>,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    emit_out_str_call(em, res, |em, out_reg| {
        em.b.mov_rr(RDI, out_reg);
        em.b.call_sym(sym);
        Ok(())
    })
}

fn emit_vec_to_gpr_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    let _ = emit_load_value_addr(ctx, em, arg_id, RDI)?;
    em.b.call_sym(sym);
    if let Some(res_id) = res {
        store_res_gpr(em, res_id, RAX)?;
    }
    Ok(())
}

fn emit_vec_to_str_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    emit_out_str_call(em, res, |em, out_reg| {
        let _ = emit_load_value_addr(ctx, em, arg_id, RDI)?;
        em.b.mov_rr(RSI, out_reg);
        em.b.call_sym(sym);
        Ok(())
    })
}

fn emit_str_to_vec_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    emit_out_vec_call(em, res, |em, out_reg| {
        emit_load_str_parts(ctx, em, arg_id, RDI, RSI)?;
        em.b.mov_rr(RDX, out_reg);
        em.b.call_sym(sym);
        Ok(())
    })
}

/// Runs `body` with `rsp` pointing at a stack slot for a new text, then moves
/// the text into the result and releases the one it replaces.
pub(super) fn emit_out_str_call(
    em: &mut RoutineEmitter<'_>,
    res: Option<LoweredLocalId>,
    body: impl FnOnce(&mut RoutineEmitter<'_>, u8) -> BackendResult<()>,
) -> BackendResult<()> {
    emit_out_str_over(em, res, true, body)
}

/// Emits a call that writes a text, and stores it in `res`, whose old value is
/// released unless it `has_old` no longer.
pub(super) fn emit_out_str_over(
    em: &mut RoutineEmitter<'_>,
    res: Option<LoweredLocalId>,
    has_old: bool,
    body: impl FnOnce(&mut RoutineEmitter<'_>, u8) -> BackendResult<()>,
) -> BackendResult<()> {
    em.b.emit_sub_rsp(16);
    body(em, super::emit::RSP)?;
    let mut replaces = true;
    if let Some(res_id) = res {
        let res_off = em.local_off(res_id)?;
        replaces = has_old && !em.is_empty_slot(res_id);
        if replaces {
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(res_off, Some(64))),
            );
        }
        for word in [0, 8] {
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(word, Some(64))),
            );
            em.b.store_gpr_to_mem(super::emit::RBP, res_off + word, RAX, 8);
        }
    } else {
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
    }
    if replaces {
        em.b.call_sym("fol_rt_str_release");
    }
    em.b.emit_add_rsp(16);
    Ok(())
}

fn emit_out_vec_call(
    em: &mut RoutineEmitter<'_>,
    res: Option<LoweredLocalId>,
    body: impl FnOnce(&mut RoutineEmitter<'_>, u8) -> BackendResult<()>,
) -> BackendResult<()> {
    if let Some(res_id) = res {
        let res_off = em.local_off(res_id)?;
        em.b.lea_rbp(RBX, res_off);
        body(em, RBX)
    } else {
        em.b.emit_sub_rsp(32);
        em.b.mov_rr(RBX, super::emit::RSP);
        body(em, RBX)?;
        em.b.emit_add_rsp(32);
        Ok(())
    }
}

/// Takes the square root, and leaves negative numbers to the runtime.
fn emit_sqrt(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg: LoweredLocalId,
    res: Option<LoweredLocalId>,
) -> BackendResult<()> {
    let root = em.b.fresh_label("sqrt");
    load_f64_arg(ctx, em, arg, 0)?;
    let [value, zero] = [0, 1].map(|reg| Operand::Reg(reg_xmm(reg)));
    em.b.emit2("xorps", zero.clone(), zero.clone());
    em.b.emit2("ucomisd", zero, value.clone());
    em.b.jcc_label("jbe", root.clone());
    em.b.call_sym("fol_rt_sqrt_f64");
    em.b.emit0("ud2");
    em.b.label(root);
    em.b.emit2("sqrtsd", value.clone(), value);
    if let Some(res) = res {
        store_res_xmm64(em, res, 0)?;
    }
    Ok(())
}

fn emit_f64_un_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    load_f64_arg(ctx, em, arg_id, 0)?;
    em.b.call_sym(sym);
    if let Some(res_id) = res {
        store_res_xmm64(em, res_id, 0)?;
    }
    Ok(())
}

fn emit_f64_bin_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    args: &[LoweredLocalId],
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    load_f64_arg(ctx, em, args[0], 0)?;
    load_f64_arg(ctx, em, args[1], 1)?;
    em.b.call_sym(sym);
    if let Some(res_id) = res {
        store_res_xmm64(em, res_id, 0)?;
    }
    Ok(())
}

fn emit_f64_round_to_int(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    arg_id: LoweredLocalId,
    res: Option<LoweredLocalId>,
    sym: &str,
) -> BackendResult<()> {
    load_f64_arg(ctx, em, arg_id, 0)?;
    em.b.call_sym(sym);
    if let Some(res_id) = res {
        em.b.emit_f64_to_i64_saturating();
        store_res_gpr(em, res_id, RAX)?;
    }
    Ok(())
}

fn load_f64_arg(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    xmm_reg: u8,
) -> BackendResult<()> {
    let (_, layout) = peeled_local_info(ctx, em, local_id)?;
    emit_load_value_addr(ctx, em, local_id, R10)?;
    match layout.class {
        ValueClass::Float { bits: 32 } => {
            em.b.load_xmm_from_mem(xmm_reg, R10, 0, 32);
            em.b.emit2(
                "cvtss2sd",
                Operand::Reg(reg_xmm(xmm_reg)),
                Operand::Reg(reg_xmm(xmm_reg)),
            );
        }
        _ => {
            em.b.load_xmm_from_mem(xmm_reg, R10, 0, 64);
        }
    }
    Ok(())
}

fn store_res_gpr(
    em: &mut RoutineEmitter<'_>,
    res_id: LoweredLocalId,
    reg: u8,
) -> BackendResult<()> {
    emit_store_local_gpr(em, res_id, reg)
}

fn store_res_xmm64(
    em: &mut RoutineEmitter<'_>,
    res_id: LoweredLocalId,
    xmm_reg: u8,
) -> BackendResult<()> {
    let off = em.local_off(res_id)?;
    let layout = em.local_layout(res_id)?;
    if matches!(layout.class, ValueClass::Float { bits: 32 }) {
        em.b.emit2(
            "cvtsd2ss",
            Operand::Reg(reg_xmm(xmm_reg)),
            Operand::Reg(reg_xmm(xmm_reg)),
        );
        em.b.store_xmm_to_mem(super::emit::RBP, off, xmm_reg, 32);
    } else {
        em.b.store_xmm_to_mem(super::emit::RBP, off, xmm_reg, 64);
    }
    Ok(())
}

pub fn peeled_local_info(
    ctx: &mut ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    local_id: LoweredLocalId,
) -> BackendResult<(fol_lower::LoweredTypeId, TypeLayout)> {
    let ty = em
        .routine
        .locals
        .get(local_id)
        .and_then(|l| l.type_id)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("local {:?} has no lowered type", local_id),
            )
        })?;
    let peeled = ctx.peel_owned_and_borrowed(ty)?;
    let layout = ctx.layout.layout_of(peeled)?;
    Ok((peeled, layout))
}
