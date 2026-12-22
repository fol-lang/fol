//! Per-type structural comparator, aggregate formatter, and 128-bit integer helpers.

use super::emit::{
    mem_base, mem_rbp, mem_rsp, reg32, reg64, reg8, reg_xmm, FnBuilder, R10, R11, R12, R8, R9, RAX,
    RBP, RBX, RCX, RDI, RDX, RSI, RSP,
};
use super::hooks::CmpKind;
use super::instr::{emit_load_scalar_peeled, emit_load_value_addr, RoutineEmitter};
use super::{make_asma_function, ModuleContext};
use crate::direct::layout::{align_up, TypeLayout, ValueClass};
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::{Function, Operand};
use fol_lower::{
    LoweredBinaryOp, LoweredBuiltinType, LoweredLocalId, LoweredType, LoweredTypeId, LoweredUnaryOp,
};
use fol_types::{FloatWidth, IntWidth};
use std::collections::HashSet;

pub fn emit_cmp_type_fn(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
) -> BackendResult<Function> {
    emit_cmp_or_ord_fn(ctx, type_id, false)
}

pub fn emit_ord_type_fn(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
) -> BackendResult<Function> {
    emit_cmp_or_ord_fn(ctx, type_id, true)
}

fn queue_cmp_or_ord(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
    total_order: bool,
) -> BackendResult<String> {
    if total_order {
        ctx.queue_ord_type(type_id)
    } else {
        ctx.queue_cmp_type(type_id)
    }
}

fn emit_cmp_or_ord_fn(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
    total_order: bool,
) -> BackendResult<Function> {
    let sym = if total_order {
        ModuleContext::ord_type_symbol(type_id)
    } else {
        ModuleContext::cmp_type_symbol(type_id)
    };
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let ty = ctx
        .workspace
        .type_table()
        .get(resolved)
        .cloned()
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("comparator target type {:?} missing", type_id),
            )
        })?;

    match ty {
        LoweredType::Builtin(LoweredBuiltinType::Never) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_ri(RAX, 0);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Bool) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "movzx",
                Operand::Reg(reg32(RAX)),
                Operand::Mem(mem_base(RDI, 0, Some(8))),
            );
            b.emit2(
                "movzx",
                Operand::Reg(reg32(RCX)),
                Operand::Mem(mem_base(RSI, 0, Some(8))),
            );
            emit_gpr_three_way(&mut b, RAX, RCX, false);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Char(_)) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "mov",
                Operand::Reg(reg32(RAX)),
                Operand::Mem(mem_base(RDI, 0, Some(32))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg32(RCX)),
                Operand::Mem(mem_base(RSI, 0, Some(32))),
            );
            emit_gpr_three_way(&mut b, RAX, RCX, false);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I128 | IntWidth::U128)) => {
            let signed = matches!(
                ty,
                LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I128))
            );
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            let lt_lbl = b.fresh_label("c128_lt");
            let gt_lbl = b.fresh_label("c128_gt");
            let eq_lbl = b.fresh_label("c128_eq");
            let epi = b.epilogue_label.clone();

            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RDI, 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(RSI, 8, Some(64))),
            );
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.jcc_label(if signed { "jl" } else { "jb" }, lt_lbl.clone());
            b.jcc_label(if signed { "jg" } else { "ja" }, gt_lbl.clone());

            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(RSI, 0, Some(64))),
            );
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.jcc_label("jb", lt_lbl.clone());
            b.jcc_label("ja", gt_lbl.clone());
            b.jmp_label(eq_lbl.clone());

            b.label(lt_lbl);
            b.mov_ri(RAX, -1);
            b.jmp_label(epi.clone());

            b.label(gt_lbl);
            b.mov_ri(RAX, 1);
            b.jmp_label(epi.clone());

            b.label(eq_lbl);
            b.mov_ri(RAX, 0);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Int(_)) => {
            let layout = ctx.layout.layout_of(resolved)?;
            let signed = matches!(layout.class, ValueClass::Int { signed: true, .. });
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.load_from_mem(RAX, RDI, 0, layout);
            b.load_from_mem(RCX, RSI, 0, layout);
            emit_gpr_three_way(&mut b, RAX, RCX, signed);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Float(width)) => {
            let bits = match width {
                FloatWidth::F32 => 32,
                FloatWidth::F64 | FloatWidth::Arch => 64,
            };
            let ucomi = if bits == 32 { "ucomiss" } else { "ucomisd" };
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            let lt_lbl = b.fresh_label("cf_lt");
            let gt_lbl = b.fresh_label("cf_gt");
            let epi = b.epilogue_label.clone();

            b.load_xmm_from_mem(0, RDI, 0, bits);
            b.load_xmm_from_mem(1, RSI, 0, bits);
            b.emit2(ucomi, Operand::Reg(reg_xmm(0)), Operand::Reg(reg_xmm(1)));
            if total_order {
                // Total order for BTreeSet/BTreeMap: NaNs ordered last and equal to each other.
                let nan_lbl = b.fresh_label("cf_nan");
                let a_nan_lbl = b.fresh_label("cf_anan");
                let both_nan_lbl = b.fresh_label("cf_bnan");
                b.jcc_label("jp", nan_lbl.clone());
                b.jcc_label("jb", lt_lbl.clone());
                b.jcc_label("ja", gt_lbl.clone());
                b.mov_ri(RAX, 0);
                b.jmp_label(epi.clone());

                b.label(nan_lbl);
                b.emit2(ucomi, Operand::Reg(reg_xmm(0)), Operand::Reg(reg_xmm(0)));
                b.jcc_label("jp", a_nan_lbl.clone());
                b.jmp_label(lt_lbl.clone());

                b.label(a_nan_lbl);
                b.emit2(ucomi, Operand::Reg(reg_xmm(1)), Operand::Reg(reg_xmm(1)));
                b.jcc_label("jp", both_nan_lbl.clone());
                b.jmp_label(gt_lbl.clone());

                b.label(both_nan_lbl);
                b.mov_ri(RAX, 0);
                b.jmp_label(epi.clone());
            } else {
                let unord_lbl = b.fresh_label("cf_nan");
                b.jcc_label("jp", unord_lbl.clone());
                b.jcc_label("jb", lt_lbl.clone());
                b.jcc_label("ja", gt_lbl.clone());
                b.mov_ri(RAX, 0);
                b.jmp_label(epi.clone());

                b.label(unord_lbl);
                b.mov_ri(RAX, 2);
                b.jmp_label(epi.clone());
            }

            b.label(lt_lbl);
            b.mov_ri(RAX, -1);
            b.jmp_label(epi.clone());

            b.label(gt_lbl);
            b.mov_ri(RAX, 1);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Str) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(R10, RDI);
            b.mov_rr(R11, RSI);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(R10, 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDX)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(R11, 8, Some(64))),
            );
            b.call_sym("fol_rt_str_cmp");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. } => {
            let child_sym = queue_cmp_or_ord(ctx, inner, total_order)?;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(RSI, 0, Some(64))),
            );
            b.call_sym(child_sym);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Pointer {
            target,
            raw: false,
            weak: false,
            ..
        } => {
            let child_sym = queue_cmp_or_ord(ctx, target, total_order)?;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(RSI, 0, Some(64))),
            );
            b.call_sym(child_sym);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Pointer { .. } | LoweredType::ForeignHandle { .. } => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(RSI, 0, Some(64))),
            );
            emit_gpr_three_way(&mut b, RAX, RCX, false);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Optional { inner } => {
            emit_cmp_shell_fn(ctx, sym, resolved, Some(inner), total_order)
        }
        LoweredType::Error { inner } => emit_cmp_shell_fn(ctx, sym, resolved, inner, total_order),
        LoweredType::Record { .. } | LoweredType::ForeignRecord { .. } => {
            let rec = ctx.layout.record_layout(type_id)?;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(RBX, RDI);
            b.mov_rr(R12, RSI);
            let epi = b.epilogue_label.clone();

            for field in &rec.fields {
                if field.layout.size == 0 {
                    continue;
                }
                let f_sym = queue_cmp_or_ord(ctx, field.type_id, total_order)?;
                b.lea_base(RDI, RBX, field.offset as i64);
                b.lea_base(RSI, R12, field.offset as i64);
                b.call_sym(f_sym);
                b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
                b.jcc_label("jnz", epi.clone());
            }
            b.mov_ri(RAX, 0);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Entry { .. } => {
            let entry = ctx.layout.entry_layout(type_id)?;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(RBX, RDI);
            b.mov_rr(R12, RSI);
            let epi = b.epilogue_label.clone();

            let monotonic = entry
                .variants
                .iter()
                .enumerate()
                .all(|(i, v)| v.discriminant == i as i64);
            let same_tag_lbl = b.fresh_label("cent_same");
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RBX, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(R12, 0, Some(64))),
            );
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.jcc_label("je", same_tag_lbl.clone());

            if monotonic {
                emit_gpr_three_way(&mut b, RAX, RCX, true);
                b.jmp_label(epi.clone());
            } else {
                // Map discriminants to variant declaration indices before ordering.
                let emit_map_rank = |b: &mut FnBuilder, src_reg: u8, dst_reg: u8| {
                    let done = b.fresh_label("rank_d");
                    b.mov_ri(dst_reg, 0);
                    for (idx, v) in entry.variants.iter().enumerate() {
                        let next = b.fresh_label("rank_n");
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(R10)),
                            Operand::Imm(v.discriminant),
                        );
                        b.emit2(
                            "cmp",
                            Operand::Reg(reg64(src_reg)),
                            Operand::Reg(reg64(R10)),
                        );
                        b.jcc_label("jne", next.clone());
                        b.mov_ri(dst_reg, idx as i64);
                        b.jmp_label(done.clone());
                        b.label(next);
                    }
                    b.label(done);
                };
                emit_map_rank(&mut b, RAX, R8);
                emit_map_rank(&mut b, RCX, R9);
                emit_gpr_three_way(&mut b, R8, R9, false);
                b.jmp_label(epi.clone());
            }

            b.label(same_tag_lbl);
            for v in &entry.variants {
                if let (Some(pay_ty), Some(pl)) = (v.payload_type, v.payload_layout) {
                    if pl.size > 0 {
                        let next_lbl = b.fresh_label("cent_n");
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(RAX)),
                            Operand::Mem(mem_base(RBX, 0, Some(64))),
                        );
                        b.emit2(
                            "mov",
                            Operand::Reg(reg64(RCX)),
                            Operand::Imm(v.discriminant),
                        );
                        b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                        b.jcc_label("jne", next_lbl.clone());
                        let pay_sym = queue_cmp_or_ord(ctx, pay_ty, total_order)?;
                        b.lea_base(RDI, RBX, v.payload_offset as i64);
                        b.lea_base(RSI, R12, v.payload_offset as i64);
                        b.call_sym(pay_sym);
                        b.jmp_label(epi.clone());
                        b.label(next_lbl);
                    }
                }
            }
            b.mov_ri(RAX, 0);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Array {
            element_type,
            size: Some(n),
        } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            let elem_sym = queue_cmp_or_ord(ctx, element_type, total_order)?;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(16);
            b.mov_rr(RBX, RDI);
            b.mov_rr(R12, RSI);
            let epi = b.epilogue_label.clone();

            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(RBP, -24, RAX, 8);
            let loop_lbl = b.fresh_label("carr_lp");
            let done_lbl = b.fresh_label("carr_dn");
            b.label(loop_lbl.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-24, Some(64))),
            );
            b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(n as i64));
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.jcc_label("jae", done_lbl.clone());
            b.mov_ri(RCX, stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.lea_base(RDI, RBX, 0);
            b.emit2("add", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RAX)));
            b.lea_base(RSI, R12, 0);
            b.emit2("add", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RAX)));
            b.call_sym(elem_sym);
            b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
            b.jcc_label("jnz", epi);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-24, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            b.store_gpr_to_mem(RBP, -24, RAX, 8);
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            b.mov_ri(RAX, 0);
            b.emit_epilogue(16);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Vector { element_type } | LoweredType::Sequence { element_type } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            let elem_sym = queue_cmp_or_ord(ctx, element_type, total_order)?;
            // Frame slots: -24=idx, -32=min_len
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(16);
            b.mov_rr(RBX, RDI);
            b.mov_rr(R12, RSI);
            let epi = b.epilogue_label.clone();

            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RBX, 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(R12, 8, Some(64))),
            );
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2("cmova", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.store_gpr_to_mem(RBP, -32, RAX, 8);
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(RBP, -24, RAX, 8);

            let loop_lbl = b.fresh_label("cvec_lp");
            let len_lbl = b.fresh_label("cvec_len");
            b.label(loop_lbl.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-24, Some(64))),
            );
            b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-32, Some(64))),
            );
            b.jcc_label("jae", len_lbl.clone());
            b.mov_ri(RCX, stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RBX, 0, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RAX)));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(R12, 0, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RAX)));
            b.call_sym(elem_sym);
            b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
            b.jcc_label("jnz", epi);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-24, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            b.store_gpr_to_mem(RBP, -24, RAX, 8);
            b.jmp_label(loop_lbl);

            b.label(len_lbl);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RBX, 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(R12, 8, Some(64))),
            );
            emit_gpr_three_way(&mut b, RAX, RCX, false);
            b.emit_epilogue(16);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Set { member_types } => {
            let [element_type] = member_types.as_slice() else {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "heterogeneous sets are unsupported in direct backend",
                ));
            };
            let element_type = *element_type;
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let buf_size = align_up(elem_layout.size.max(1), 16);
            let elem_sym = queue_cmp_or_ord(ctx, element_type, total_order)?;
            // -24=a_len, -32=b_len, -40=min_len, -48=idx, buf_a=-48-buf_size, buf_b=-48-2*buf_size
            let buf_a_off = -48 - (buf_size as i64);
            let buf_b_off = buf_a_off - (buf_size as i64);
            let frame_size = align_up(32 + 2 * buf_size, 16);
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(frame_size);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RBX)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(R12)),
                Operand::Mem(mem_base(RSI, 0, Some(64))),
            );
            let epi = b.epilogue_label.clone();

            b.mov_rr(RDI, RBX);
            b.call_sym("fol_rt_set_len");
            b.store_gpr_to_mem(RBP, -24, RAX, 8);
            b.mov_rr(RDI, R12);
            b.call_sym("fol_rt_set_len");
            b.store_gpr_to_mem(RBP, -32, RAX, 8);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_rbp(-24, Some(64))),
            );
            b.emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RAX)));
            b.emit2("cmova", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RAX)));
            b.store_gpr_to_mem(RBP, -40, RCX, 8);
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(RBP, -48, RAX, 8);

            let loop_lbl = b.fresh_label("cset_lp");
            let len_lbl = b.fresh_label("cset_len");
            b.label(loop_lbl.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-48, Some(64))),
            );
            b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-40, Some(64))),
            );
            b.jcc_label("jae", len_lbl.clone());

            b.mov_rr(RDI, RBX);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(-48, Some(64))),
            );
            b.lea_rbp(RDX, buf_a_off);
            b.call_sym("fol_rt_set_get_at");

            b.mov_rr(RDI, R12);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(-48, Some(64))),
            );
            b.lea_rbp(RDX, buf_b_off);
            b.call_sym("fol_rt_set_get_at");

            b.lea_rbp(RDI, buf_a_off);
            b.lea_rbp(RSI, buf_b_off);
            b.call_sym(elem_sym);
            b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
            b.jcc_label("jnz", epi);

            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-48, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            b.store_gpr_to_mem(RBP, -48, RAX, 8);
            b.jmp_label(loop_lbl);

            b.label(len_lbl);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-24, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_rbp(-32, Some(64))),
            );
            emit_gpr_three_way(&mut b, RAX, RCX, false);
            b.emit_epilogue(frame_size);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            let key_layout = ctx.layout.layout_of(key_type)?;
            let val_layout = ctx.layout.layout_of(value_type)?;
            let key_stride = key_layout.stride();
            let val_stride = val_layout.stride();
            let key_cmp = queue_cmp_or_ord(ctx, key_type, total_order)?;
            let val_cmp = queue_cmp_or_ord(ctx, value_type, total_order)?;
            // Frame slots (128 bytes):
            // -40=a_keys(24), -64=b_keys(24), -88=a_vals(24), -112=b_vals(24),
            // -120=min_len, -128=idx, -136=saved_res
            let frame_size = 128u64;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(frame_size);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RBX)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(R12)),
                Operand::Mem(mem_base(RSI, 0, Some(64))),
            );

            b.mov_rr(RDI, RBX);
            b.lea_rbp(RSI, -40);
            b.call_sym("fol_rt_map_keys");
            b.mov_rr(RDI, R12);
            b.lea_rbp(RSI, -64);
            b.call_sym("fol_rt_map_keys");
            b.mov_rr(RDI, RBX);
            b.lea_rbp(RSI, -88);
            b.call_sym("fol_rt_map_values");
            b.mov_rr(RDI, R12);
            b.lea_rbp(RSI, -112);
            b.call_sym("fol_rt_map_values");

            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-40 + 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_rbp(-64 + 8, Some(64))),
            );
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2("cmova", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.store_gpr_to_mem(RBP, -120, RAX, 8);
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(RBP, -128, RAX, 8);

            let loop_lbl = b.fresh_label("cmap_lp");
            let len_lbl = b.fresh_label("cmap_len");
            let cleanup_lbl = b.fresh_label("cmap_cln");

            b.label(loop_lbl.clone());
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-128, Some(64))),
            );
            b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-120, Some(64))),
            );
            b.jcc_label("jae", len_lbl.clone());

            b.mov_ri(RCX, key_stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(-40, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RAX)));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(-64, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RAX)));
            b.call_sym(key_cmp);
            b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
            b.jcc_label("jnz", cleanup_lbl.clone());

            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-128, Some(64))),
            );
            b.mov_ri(RCX, val_stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(-88, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RAX)));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(-112, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RAX)));
            b.call_sym(val_cmp);
            b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
            b.jcc_label("jnz", cleanup_lbl.clone());

            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-128, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            b.store_gpr_to_mem(RBP, -128, RAX, 8);
            b.jmp_label(loop_lbl);

            b.label(len_lbl);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-40 + 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_rbp(-64 + 8, Some(64))),
            );
            emit_gpr_three_way(&mut b, RAX, RCX, false);

            b.label(cleanup_lbl);
            b.store_gpr_to_mem(RBP, -136, RAX, 8);
            emit_free_cvec_at_rbp(&mut b, -40, key_stride, key_layout.align.max(1));
            emit_free_cvec_at_rbp(&mut b, -64, key_stride, key_layout.align.max(1));
            emit_free_cvec_at_rbp(&mut b, -88, val_stride, val_layout.align.max(1));
            emit_free_cvec_at_rbp(&mut b, -112, val_stride, val_layout.align.max(1));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(-136, Some(64))),
            );
            b.emit_epilogue(frame_size);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Relation { .. } => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(RSI, 0, Some(64))),
            );
            b.call_sym("fol_rt_rel_cmp");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Routine(_) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            let done_lbl = b.epilogue_label.clone();
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(RSI, 0, Some(64))),
            );
            let eq_fn = b.fresh_label("cr_eq");
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.jcc_label("je", eq_fn.clone());
            emit_gpr_three_way(&mut b, RAX, RCX, false);
            b.jmp_label(done_lbl);
            b.label(eq_fn);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RDI, 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(RSI, 8, Some(64))),
            );
            emit_gpr_three_way(&mut b, RAX, RCX, false);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported comparator type {other:?}"),
        )),
    }
}

fn emit_cmp_shell_fn(
    ctx: &mut ModuleContext<'_>,
    sym: String,
    resolved: LoweredTypeId,
    inner: Option<LoweredTypeId>,
    total_order: bool,
) -> BackendResult<Function> {
    let shell = ctx.layout.shell_layout(resolved)?;
    let mut b = FnBuilder::new(sym.clone());
    b.emit_prologue(0);
    b.mov_rr(RBX, RDI);
    b.mov_rr(R12, RSI);
    let epi = b.epilogue_label.clone();

    // Rust FolOption/FolError order: Some/Err (tag=1) < Nil (tag=0).
    let same_lbl = b.fresh_label("csh_same");
    let lt_lbl = b.fresh_label("csh_lt");
    b.emit2(
        "movzx",
        Operand::Reg(reg32(RAX)),
        Operand::Mem(mem_base(RBX, 0, Some(8))),
    );
    b.emit2(
        "movzx",
        Operand::Reg(reg32(RCX)),
        Operand::Mem(mem_base(R12, 0, Some(8))),
    );
    b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RCX)));
    b.jcc_label("je", same_lbl.clone());
    b.jcc_label("ja", lt_lbl.clone());
    b.mov_ri(RAX, 1);
    b.jmp_label(epi.clone());

    b.label(lt_lbl);
    b.mov_ri(RAX, -1);
    b.jmp_label(epi.clone());

    b.label(same_lbl);
    let nil_lbl = b.fresh_label("csh_nil");
    b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
    b.jcc_label("jz", nil_lbl.clone());
    if let (Some(inner_ty), Some(pl)) = (inner, shell.payload_layout) {
        if pl.size > 0 {
            let child_sym = queue_cmp_or_ord(ctx, inner_ty, total_order)?;
            b.lea_base(RDI, RBX, shell.payload_offset as i64);
            b.lea_base(RSI, R12, shell.payload_offset as i64);
            b.call_sym(child_sym);
            b.jmp_label(epi);
        }
    }
    b.label(nil_lbl);
    b.mov_ri(RAX, 0);
    b.emit_epilogue(0);
    Ok(make_asma_function(sym, false, b.items))
}

fn emit_gpr_three_way(b: &mut FnBuilder, lhs: u8, rhs: u8, signed: bool) {
    let lt_lbl = b.fresh_label("cmp3_lt");
    let gt_lbl = b.fresh_label("cmp3_gt");
    let done_lbl = b.fresh_label("cmp3_dn");
    b.emit2("cmp", Operand::Reg(reg64(lhs)), Operand::Reg(reg64(rhs)));
    b.jcc_label(if signed { "jl" } else { "jb" }, lt_lbl.clone());
    b.jcc_label(if signed { "jg" } else { "ja" }, gt_lbl.clone());
    b.mov_ri(RAX, 0);
    b.jmp_label(done_lbl.clone());
    b.label(lt_lbl);
    b.mov_ri(RAX, -1);
    b.jmp_label(done_lbl.clone());
    b.label(gt_lbl);
    b.mov_ri(RAX, 1);
    b.label(done_lbl);
}

pub fn emit_free_cvec_at_rbp(b: &mut FnBuilder, vec_off: i64, elem_stride: u64, elem_align: u64) {
    if elem_stride == 0 {
        return;
    }
    let skip_lbl = b.fresh_label("fvec_sk");
    b.emit2(
        "mov",
        Operand::Reg(reg64(RSI)),
        Operand::Mem(mem_rbp(vec_off + 16, Some(64))),
    );
    b.emit2("test", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RSI)));
    b.jcc_label("jz", skip_lbl.clone());
    b.mov_ri(RCX, elem_stride as i64);
    b.emit2("imul", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RCX)));
    b.emit2(
        "mov",
        Operand::Reg(reg64(RDI)),
        Operand::Mem(mem_rbp(vec_off, Some(64))),
    );
    b.mov_ri(RDX, elem_align as i64);
    b.call_sym("fol_rt_free");
    b.label(skip_lbl);
}

fn emit_write_lit(ctx: &mut ModuleContext<'_>, b: &mut FnBuilder, text: &str) {
    if text.is_empty() {
        return;
    }
    let sym = ctx.intern_str(text.as_bytes());
    b.lea_sym(RDI, sym);
    b.mov_ri(RSI, text.len() as i64);
    b.call_sym("fol_rt_write_lit");
}

fn type_contains_routine(
    ctx: &ModuleContext<'_>,
    type_id: LoweredTypeId,
    seen: &mut HashSet<LoweredTypeId>,
) -> bool {
    let Ok(resolved) = ctx.layout.resolve_type_id(type_id) else {
        return false;
    };
    if !seen.insert(resolved) {
        return false;
    }
    match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Routine(_)) => true,
        Some(
            LoweredType::Owned { inner }
            | LoweredType::Borrowed { inner, .. }
            | LoweredType::Optional { inner }
            | LoweredType::Pointer { target: inner, .. }
            | LoweredType::Array {
                element_type: inner,
                ..
            }
            | LoweredType::Vector {
                element_type: inner,
            }
            | LoweredType::Sequence {
                element_type: inner,
            },
        ) => type_contains_routine(ctx, *inner, seen),
        Some(LoweredType::Set { member_types }) => member_types
            .iter()
            .any(|&m| type_contains_routine(ctx, m, seen)),
        Some(LoweredType::Error { inner: Some(inner) }) => type_contains_routine(ctx, *inner, seen),
        Some(LoweredType::Map {
            key_type,
            value_type,
        }) => {
            type_contains_routine(ctx, *key_type, seen)
                || type_contains_routine(ctx, *value_type, seen)
        }
        Some(LoweredType::Record { fields, .. }) => fields
            .values()
            .any(|&fty| type_contains_routine(ctx, fty, seen)),
        Some(LoweredType::ForeignRecord { fields, .. }) => fields
            .iter()
            .any(|(_, fty)| type_contains_routine(ctx, *fty, seen)),
        Some(LoweredType::Entry { variants }) => variants
            .values()
            .flatten()
            .any(|&pty| type_contains_routine(ctx, pty, seen)),
        _ => false,
    }
}

pub fn emit_fmt_type_fn(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
) -> BackendResult<Function> {
    let sym = ModuleContext::fmt_type_symbol(type_id);
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let ty = ctx
        .workspace
        .type_table()
        .get(resolved)
        .cloned()
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("formatter target type {:?} missing", type_id),
            )
        })?;

    match ty {
        LoweredType::Builtin(LoweredBuiltinType::Never) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Bool) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "movzx",
                Operand::Reg(reg32(RDI)),
                Operand::Mem(mem_base(RDI, 0, Some(8))),
            );
            b.call_sym("fol_rt_write_bool");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Char(_)) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "mov",
                Operand::Reg(reg32(RDI)),
                Operand::Mem(mem_base(RDI, 0, Some(32))),
            );
            b.call_sym("fol_rt_write_char");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I128)) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(R10, RDI);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(R10, 8, Some(64))),
            );
            b.call_sym("fol_rt_write_i128");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::U128)) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(R10, RDI);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(R10, 8, Some(64))),
            );
            b.call_sym("fol_rt_write_u128");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Int(_)) => {
            let layout = ctx.layout.layout_of(resolved)?;
            let signed = matches!(layout.class, ValueClass::Int { signed: true, .. });
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.load_from_mem(RDI, RDI, 0, layout);
            b.call_sym(if signed {
                "fol_rt_write_i64"
            } else {
                "fol_rt_write_u64"
            });
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Float(width)) => {
            let bits = match width {
                FloatWidth::F32 => 32,
                FloatWidth::F64 | FloatWidth::Arch => 64,
            };
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.load_xmm_from_mem(0, RDI, 0, bits);
            b.call_sym(if bits == 32 {
                "fol_rt_write_f32"
            } else {
                "fol_rt_write_f64"
            });
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Builtin(LoweredBuiltinType::Str) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(R10, RDI);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(R10, 8, Some(64))),
            );
            b.call_sym("fol_rt_write_str");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. } => {
            let child_sym = ctx.queue_fmt_type(inner)?;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.call_sym(child_sym);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Pointer {
            target,
            raw: false,
            weak: false,
            ..
        } => {
            let child_sym = ctx.queue_fmt_type(target)?;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            b.call_sym(child_sym);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Pointer { weak: true, .. } => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            emit_write_lit(ctx, &mut b, "weak");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Pointer { raw: true, .. } => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            emit_write_lit(ctx, &mut b, "<foreign pointer>");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::ForeignHandle { .. } => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            emit_write_lit(ctx, &mut b, "<foreign handle>");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Routine(_) => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            emit_write_lit(ctx, &mut b, "<routine>");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::ChannelSender { .. } => {
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            emit_write_lit(ctx, &mut b, "<channel sender>");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Optional { inner } => {
            emit_fmt_shell_fn(ctx, sym, resolved, "some(", Some(inner))
        }
        LoweredType::Error { inner } => emit_fmt_shell_fn(ctx, sym, resolved, "err(", inner),
        LoweredType::Record { .. } | LoweredType::ForeignRecord { .. } => {
            let rec = ctx.layout.record_layout(type_id)?;
            let rec_name = ctx
                .layout
                .record_name_of(type_id)
                .unwrap_or("Record")
                .to_string();
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(RBX, RDI);
            emit_write_lit(ctx, &mut b, &format!("{rec_name} {{ "));
            for (idx, field) in rec.fields.iter().enumerate() {
                let sep = if idx > 0 { ", " } else { "" };
                let mut seen = HashSet::new();
                if type_contains_routine(ctx, field.type_id, &mut seen) {
                    emit_write_lit(ctx, &mut b, &format!("{sep}{}: <routine>", field.name));
                } else {
                    emit_write_lit(ctx, &mut b, &format!("{sep}{}: ", field.name));
                    let f_sym = ctx.queue_fmt_type(field.type_id)?;
                    b.lea_base(RDI, RBX, field.offset as i64);
                    b.call_sym(f_sym);
                }
            }
            emit_write_lit(ctx, &mut b, " }");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Entry { .. } => {
            let entry = ctx.layout.entry_layout(type_id)?;
            let entry_name = ctx
                .layout
                .entry_name_of(type_id)
                .unwrap_or("Entry")
                .to_string();
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(RBX, RDI);
            let done_lbl = b.fresh_label("fent_dn");

            for v in &entry.variants {
                let next_lbl = b.fresh_label("fent_nx");
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(RBX, 0, Some(64))),
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Imm(v.discriminant),
                );
                b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.jcc_label("jne", next_lbl.clone());

                if let Some(pay_ty) = v.payload_type {
                    let mut seen = HashSet::new();
                    if type_contains_routine(ctx, pay_ty, &mut seen) {
                        emit_write_lit(
                            ctx,
                            &mut b,
                            &format!("{entry_name}.{} {{ payload: <routine> }}", v.name),
                        );
                    } else {
                        emit_write_lit(
                            ctx,
                            &mut b,
                            &format!("{entry_name}.{} {{ payload: ", v.name),
                        );
                        let pay_sym = ctx.queue_fmt_type(pay_ty)?;
                        b.lea_base(RDI, RBX, v.payload_offset as i64);
                        b.call_sym(pay_sym);
                        emit_write_lit(ctx, &mut b, " }");
                    }
                } else {
                    emit_write_lit(ctx, &mut b, &format!("{entry_name}.{}", v.name));
                }
                b.jmp_label(done_lbl.clone());
                b.label(next_lbl);
            }
            b.label(done_lbl);
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Array {
            element_type,
            size: Some(n),
        } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            let elem_sym = ctx.queue_fmt_type(element_type)?;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(RBX, RDI);
            b.mov_ri(R12, 0);
            emit_write_lit(ctx, &mut b, "arr[");
            let loop_lbl = b.fresh_label("farr_lp");
            let done_lbl = b.fresh_label("farr_dn");
            let nosep_lbl = b.fresh_label("farr_ns");
            b.label(loop_lbl.clone());
            b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(n as i64));
            b.emit2("cmp", Operand::Reg(reg64(R12)), Operand::Reg(reg64(RCX)));
            b.jcc_label("jae", done_lbl.clone());
            b.emit2("test", Operand::Reg(reg64(R12)), Operand::Reg(reg64(R12)));
            b.jcc_label("jz", nosep_lbl.clone());
            emit_write_lit(ctx, &mut b, ", ");
            b.label(nosep_lbl.clone());
            b.mov_rr(RAX, R12);
            b.mov_ri(RCX, stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.lea_base(RDI, RBX, 0);
            b.emit2("add", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RAX)));
            b.call_sym(elem_sym);
            b.emit2("add", Operand::Reg(reg64(R12)), Operand::Imm(1));
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            emit_write_lit(ctx, &mut b, "]");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Vector { element_type } | LoweredType::Sequence { element_type } => {
            let prefix = if matches!(ty, LoweredType::Sequence { .. }) {
                "seq["
            } else {
                "vec["
            };
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            let elem_sym = ctx.queue_fmt_type(element_type)?;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(0);
            b.mov_rr(RBX, RDI);
            b.mov_ri(R12, 0);
            emit_write_lit(ctx, &mut b, prefix);
            let loop_lbl = b.fresh_label("fvec_lp");
            let done_lbl = b.fresh_label("fvec_dn");
            let nosep_lbl = b.fresh_label("fvec_ns");
            b.label(loop_lbl.clone());
            b.emit2(
                "cmp",
                Operand::Reg(reg64(R12)),
                Operand::Mem(mem_base(RBX, 8, Some(64))),
            );
            b.jcc_label("jae", done_lbl.clone());
            b.emit2("test", Operand::Reg(reg64(R12)), Operand::Reg(reg64(R12)));
            b.jcc_label("jz", nosep_lbl.clone());
            emit_write_lit(ctx, &mut b, ", ");
            b.label(nosep_lbl.clone());
            b.mov_rr(RAX, R12);
            b.mov_ri(RCX, stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RBX, 0, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RAX)));
            b.call_sym(elem_sym);
            b.emit2("add", Operand::Reg(reg64(R12)), Operand::Imm(1));
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            emit_write_lit(ctx, &mut b, "]");
            b.emit_epilogue(0);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Set { member_types } => {
            let [element_type] = member_types.as_slice() else {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "heterogeneous sets are unsupported in direct backend",
                ));
            };
            let element_type = *element_type;
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let buf_size = align_up(elem_layout.size.max(1), 16);
            let elem_sym = ctx.queue_fmt_type(element_type)?;
            // -24=len, elem_buf=-32-buf_size
            let buf_off = -32 - (buf_size as i64);
            let frame_size = align_up(16 + buf_size, 16);
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(frame_size);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RBX)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            emit_write_lit(ctx, &mut b, "set{");
            b.mov_rr(RDI, RBX);
            b.call_sym("fol_rt_set_len");
            b.store_gpr_to_mem(RBP, -24, RAX, 8);
            b.mov_ri(R12, 0);

            let loop_lbl = b.fresh_label("fset_lp");
            let done_lbl = b.fresh_label("fset_dn");
            let nosep_lbl = b.fresh_label("fset_ns");
            b.label(loop_lbl.clone());
            b.emit2(
                "cmp",
                Operand::Reg(reg64(R12)),
                Operand::Mem(mem_rbp(-24, Some(64))),
            );
            b.jcc_label("jae", done_lbl.clone());
            b.emit2("test", Operand::Reg(reg64(R12)), Operand::Reg(reg64(R12)));
            b.jcc_label("jz", nosep_lbl.clone());
            emit_write_lit(ctx, &mut b, ", ");
            b.label(nosep_lbl.clone());
            b.mov_rr(RDI, RBX);
            b.mov_rr(RSI, R12);
            b.lea_rbp(RDX, buf_off);
            b.call_sym("fol_rt_set_get_at");
            b.lea_rbp(RDI, buf_off);
            b.call_sym(elem_sym);
            b.emit2("add", Operand::Reg(reg64(R12)), Operand::Imm(1));
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            emit_write_lit(ctx, &mut b, "}");
            b.emit_epilogue(frame_size);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            let key_layout = ctx.layout.layout_of(key_type)?;
            let val_layout = ctx.layout.layout_of(value_type)?;
            let key_stride = key_layout.stride();
            let val_stride = val_layout.stride();
            let key_sym = ctx.queue_fmt_type(key_type)?;
            let val_sym = ctx.queue_fmt_type(value_type)?;
            // -40=kvec(24), -64=vvec(24) => frame_size = 48 -> aligned 64
            let frame_size = 64u64;
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(frame_size);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RBX)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            emit_write_lit(ctx, &mut b, "map{");
            b.mov_rr(RDI, RBX);
            b.lea_rbp(RSI, -40);
            b.call_sym("fol_rt_map_keys");
            b.mov_rr(RDI, RBX);
            b.lea_rbp(RSI, -64);
            b.call_sym("fol_rt_map_values");
            b.mov_ri(R12, 0);

            let loop_lbl = b.fresh_label("fmap_lp");
            let done_lbl = b.fresh_label("fmap_dn");
            let nosep_lbl = b.fresh_label("fmap_ns");
            b.label(loop_lbl.clone());
            b.emit2(
                "cmp",
                Operand::Reg(reg64(R12)),
                Operand::Mem(mem_rbp(-40 + 8, Some(64))),
            );
            b.jcc_label("jae", done_lbl.clone());
            b.emit2("test", Operand::Reg(reg64(R12)), Operand::Reg(reg64(R12)));
            b.jcc_label("jz", nosep_lbl.clone());
            emit_write_lit(ctx, &mut b, ", ");
            b.label(nosep_lbl.clone());

            b.mov_rr(RAX, R12);
            b.mov_ri(RCX, key_stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(-40, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RAX)));
            b.call_sym(key_sym);

            emit_write_lit(ctx, &mut b, ": ");

            b.mov_rr(RAX, R12);
            b.mov_ri(RCX, val_stride as i64);
            b.emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(-64, Some(64))),
            );
            b.emit2("add", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RAX)));
            b.call_sym(val_sym);

            b.emit2("add", Operand::Reg(reg64(R12)), Operand::Imm(1));
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            emit_free_cvec_at_rbp(&mut b, -40, key_stride, key_layout.align.max(1));
            emit_free_cvec_at_rbp(&mut b, -64, val_stride, val_layout.align.max(1));
            emit_write_lit(ctx, &mut b, "}");
            b.emit_epilogue(frame_size);
            Ok(make_asma_function(sym, false, b.items))
        }
        LoweredType::Relation { columns } => {
            let row_layout = ctx.layout.relation_row_layout(&columns)?;
            let buf_size = align_up(row_layout.size.max(1), 16);
            let mut col_fmt_syms = Vec::with_capacity(columns.len());
            for &col_ty in &columns {
                col_fmt_syms.push(ctx.queue_fmt_type(col_ty)?);
            }
            let buf_off = -32 - (buf_size as i64);
            let frame_size = align_up(16 + buf_size, 16);
            let mut b = FnBuilder::new(sym.clone());
            b.emit_prologue(frame_size);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RBX)),
                Operand::Mem(mem_base(RDI, 0, Some(64))),
            );
            emit_write_lit(ctx, &mut b, "rel{");
            b.mov_rr(RDI, RBX);
            b.call_sym("fol_rt_rel_len");
            b.store_gpr_to_mem(RBP, -24, RAX, 8);
            b.mov_ri(R12, 0);

            let loop_lbl = b.fresh_label("frel_lp");
            let done_lbl = b.fresh_label("frel_dn");
            let nosep_lbl = b.fresh_label("frel_ns");
            b.label(loop_lbl.clone());
            b.emit2(
                "cmp",
                Operand::Reg(reg64(R12)),
                Operand::Mem(mem_rbp(-24, Some(64))),
            );
            b.jcc_label("jae", done_lbl.clone());
            b.emit2("test", Operand::Reg(reg64(R12)), Operand::Reg(reg64(R12)));
            b.jcc_label("jz", nosep_lbl.clone());
            emit_write_lit(ctx, &mut b, ", ");
            b.label(nosep_lbl.clone());
            b.mov_rr(RDI, RBX);
            b.mov_rr(RSI, R12);
            b.lea_rbp(RDX, buf_off);
            b.call_sym("fol_rt_rel_get_at");
            if columns.len() == 1 {
                b.lea_rbp(RDI, buf_off);
                b.call_sym(col_fmt_syms[0].clone());
            } else {
                emit_write_lit(ctx, &mut b, "(");
                for (c_idx, col_sym) in col_fmt_syms.iter().enumerate() {
                    if c_idx > 0 {
                        emit_write_lit(ctx, &mut b, ", ");
                    }
                    b.lea_rbp(RDI, buf_off + row_layout.offsets[c_idx] as i64);
                    b.call_sym(col_sym.clone());
                }
                emit_write_lit(ctx, &mut b, ")");
            }
            b.emit2("add", Operand::Reg(reg64(R12)), Operand::Imm(1));
            b.jmp_label(loop_lbl);
            b.label(done_lbl);
            emit_write_lit(ctx, &mut b, "}");
            b.emit_epilogue(frame_size);
            Ok(make_asma_function(sym, false, b.items))
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported formatter type {other:?}"),
        )),
    }
}

fn emit_fmt_shell_fn(
    ctx: &mut ModuleContext<'_>,
    sym: String,
    resolved: LoweredTypeId,
    prefix: &str,
    inner: Option<LoweredTypeId>,
) -> BackendResult<Function> {
    let shell = ctx.layout.shell_layout(resolved)?;
    let mut b = FnBuilder::new(sym.clone());
    b.emit_prologue(0);
    b.mov_rr(RBX, RDI);
    let nil_lbl = b.fresh_label("fsh_nil");
    let done_lbl = b.fresh_label("fsh_dn");
    b.emit2(
        "cmp",
        Operand::Mem(mem_base(RBX, 0, Some(8))),
        Operand::Imm(0),
    );
    b.jcc_label("je", nil_lbl.clone());
    emit_write_lit(ctx, &mut b, prefix);
    if let (Some(inner_ty), Some(pl)) = (inner, shell.payload_layout) {
        if pl.size > 0 {
            let child_sym = ctx.queue_fmt_type(inner_ty)?;
            b.lea_base(RDI, RBX, shell.payload_offset as i64);
            b.call_sym(child_sym);
        }
    }
    emit_write_lit(ctx, &mut b, ")");
    b.jmp_label(done_lbl.clone());
    b.label(nil_lbl);
    emit_write_lit(ctx, &mut b, "nil");
    b.label(done_lbl);
    b.emit_epilogue(0);
    Ok(make_asma_function(sym, false, b.items))
}

// 128-bit integer operations.

pub fn emit_load_128(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local_id: LoweredLocalId,
    lo_reg: u8,
    hi_reg: u8,
) -> BackendResult<()> {
    let _ = emit_load_value_addr(ctx, em, local_id, R10)?;
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(lo_reg)),
        Operand::Mem(mem_base(R10, 0, Some(64))),
    );
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(hi_reg)),
        Operand::Mem(mem_base(R10, 8, Some(64))),
    );
    Ok(())
}

pub fn emit_cmp_128(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    lhs_id: LoweredLocalId,
    rhs_id: LoweredLocalId,
    signed: bool,
    kind: CmpKind,
    res_off: i64,
) -> BackendResult<()> {
    emit_load_128(ctx, em, lhs_id, RAX, RDX)?;
    emit_load_128(ctx, em, rhs_id, RCX, R8)?;
    match kind {
        CmpKind::Eq | CmpKind::Ne => {
            em.b.emit2("xor", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            em.b.emit2("xor", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
            em.b.emit2("or", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
            em.b.emit1(
                if kind == CmpKind::Eq { "sete" } else { "setne" },
                Operand::Reg(reg8(RAX)),
            );
        }
        CmpKind::Lt | CmpKind::Le | CmpKind::Gt | CmpKind::Ge => {
            let eq_hi = em.b.fresh_label("c128_hi");
            let done_lbl = em.b.fresh_label("c128_dn");
            em.b.emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
            em.b.jcc_label("je", eq_hi.clone());
            let hi_setcc = match (kind, signed) {
                (CmpKind::Lt | CmpKind::Le, true) => "setl",
                (CmpKind::Gt | CmpKind::Ge, true) => "setg",
                (CmpKind::Lt | CmpKind::Le, false) => "setb",
                (CmpKind::Gt | CmpKind::Ge, false) => "seta",
                _ => unreachable!(),
            };
            em.b.emit1(hi_setcc, Operand::Reg(reg8(RAX)));
            em.b.jmp_label(done_lbl.clone());
            em.b.label(eq_hi);
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            let lo_setcc = match kind {
                CmpKind::Lt => "setb",
                CmpKind::Le => "setbe",
                CmpKind::Gt => "seta",
                CmpKind::Ge => "setae",
                _ => unreachable!(),
            };
            em.b.emit1(lo_setcc, Operand::Reg(reg8(RAX)));
            em.b.label(done_lbl);
        }
    }
    em.b.store_gpr_to_mem(RBP, res_off, RAX, 1);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn emit_binary_op_128(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    res_off: i64,
    op: LoweredBinaryOp,
    left: LoweredLocalId,
    right: LoweredLocalId,
    signed: bool,
    proven_safe: bool,
) -> BackendResult<()> {
    match op {
        LoweredBinaryOp::Add | LoweredBinaryOp::Sub => {
            emit_load_128(ctx, em, left, RAX, RDX)?;
            emit_load_128(ctx, em, right, RCX, R8)?;
            if op == LoweredBinaryOp::Add {
                em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.emit2("adc", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
            } else {
                em.b.emit2("sub", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                em.b.emit2("sbb", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
            }
            if !proven_safe && ctx.overflow_checks {
                let ok_lbl = em.b.fresh_label("ov128_ok");
                em.b.jcc_label(if signed { "jno" } else { "jnc" }, ok_lbl.clone());
                em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                em.b.emit0("ud2");
                em.b.label(ok_lbl);
            }
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
            Ok(())
        }
        LoweredBinaryOp::Mul => emit_mul_128(
            ctx,
            em,
            res_off,
            left,
            right,
            signed,
            proven_safe || !ctx.overflow_checks,
        ),
        LoweredBinaryOp::Div | LoweredBinaryOp::Mod => {
            emit_load_128(ctx, em, left, RDI, RSI)?;
            emit_load_128(ctx, em, right, RDX, RCX)?;
            em.b.mov_ri(R8, i64::from(!proven_safe));
            em.b.lea_rbp(R9, res_off);
            let sym = match (op, signed) {
                (LoweredBinaryOp::Div, true) => "fol_rt_i128_div",
                (LoweredBinaryOp::Div, false) => "fol_rt_u128_div",
                (LoweredBinaryOp::Mod, true) => "fol_rt_i128_mod",
                (LoweredBinaryOp::Mod, false) => "fol_rt_u128_mod",
                _ => unreachable!(),
            };
            em.b.call_sym(sym);
            Ok(())
        }
        LoweredBinaryOp::Pow => {
            emit_load_128(ctx, em, left, RDI, RSI)?;
            emit_load_128(ctx, em, right, RDX, RCX)?;
            em.b.lea_rbp(R8, res_off);
            em.b.call_sym(if signed {
                "fol_rt_i128_pow"
            } else {
                "fol_rt_u128_pow"
            });
            Ok(())
        }
        LoweredBinaryOp::Xor => {
            emit_load_128(ctx, em, left, RAX, RDX)?;
            emit_load_128(ctx, em, right, RCX, R8)?;
            em.b.emit2("xor", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            em.b.emit2("xor", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported 128-bit binary op {other:?}"),
        )),
    }
}

fn emit_mul_128(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    res_off: i64,
    left: LoweredLocalId,
    right: LoweredLocalId,
    signed: bool,
    proven_safe: bool,
) -> BackendResult<()> {
    // Load a=(R8=a_lo, R9=a_hi), b=(R11=b_lo, RBX=b_hi) -> use stack temp so RBX stays intact.
    // Stack: [rsp+0]=a_lo, [rsp+8]=a_hi, [rsp+16]=b_lo, [rsp+24]=b_hi, [rsp+32]=sign
    em.b.emit_sub_rsp(48);
    emit_load_128(ctx, em, left, RAX, RDX)?;
    em.b.store_gpr_to_mem(RSP, 0, RAX, 8);
    em.b.store_gpr_to_mem(RSP, 8, RDX, 8);
    emit_load_128(ctx, em, right, RAX, RDX)?;
    em.b.store_gpr_to_mem(RSP, 16, RAX, 8);
    em.b.store_gpr_to_mem(RSP, 24, RDX, 8);

    if proven_safe {
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        em.b.emit1("mul", Operand::Mem(mem_rsp(16, Some(64))));
        // RAX = p_lo, RDX = p_hi_carry
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RCX)),
            Operand::Mem(mem_rsp(8, Some(64))),
        );
        em.b.emit2(
            "imul",
            Operand::Reg(reg64(RCX)),
            Operand::Mem(mem_rsp(16, Some(64))),
        );
        em.b.emit2("add", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RCX)),
            Operand::Mem(mem_rsp(0, Some(64))),
        );
        em.b.emit2(
            "imul",
            Operand::Reg(reg64(RCX)),
            Operand::Mem(mem_rsp(24, Some(64))),
        );
        em.b.emit2("add", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
        em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
        em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
        em.b.emit_add_rsp(48);
        return Ok(());
    }

    let ov_lbl = em.b.fresh_label("mul128_ov");
    let done_lbl = em.b.fresh_label("mul128_dn");

    if signed {
        // Compute sign = (a_hi ^ b_hi) < 0, and convert a, b to unsigned magnitudes in [rsp+0..32].
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp(8, Some(64))),
        );
        em.b.emit2(
            "xor",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rsp(24, Some(64))),
        );
        em.b.store_gpr_to_mem(RSP, 32, RAX, 8);

        for base_off in [0i64, 16i64] {
            let pos_lbl = em.b.fresh_label("m128_pos");
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDX)),
                Operand::Mem(mem_rsp(base_off + 8, Some(64))),
            );
            em.b.emit2("test", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RDX)));
            em.b.jcc_label("jns", pos_lbl.clone());
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rsp(base_off, Some(64))),
            );
            em.b.emit1("not", Operand::Reg(reg64(RAX)));
            em.b.emit1("not", Operand::Reg(reg64(RDX)));
            em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            em.b.emit2("adc", Operand::Reg(reg64(RDX)), Operand::Imm(0));
            em.b.store_gpr_to_mem(RSP, base_off, RAX, 8);
            em.b.store_gpr_to_mem(RSP, base_off + 8, RDX, 8);
            em.b.label(pos_lbl);
        }
    }

    // Unsigned 128x128 checked multiply of [rsp+0..16] * [rsp+16..32].
    // Check a_hi != 0 && b_hi != 0 -> overflow.
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(8, Some(64))),
    );
    em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
    let hi_ok = em.b.fresh_label("m128_hiok");
    em.b.jcc_label("jz", hi_ok.clone());
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RCX)),
        Operand::Mem(mem_rsp(24, Some(64))),
    );
    em.b.emit2("test", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RCX)));
    em.b.jcc_label("jnz", ov_lbl.clone());
    em.b.label(hi_ok);

    // R8 = a_hi * b_lo (must fit in 64 bits)
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(8, Some(64))),
    );
    em.b.emit1("mul", Operand::Mem(mem_rsp(16, Some(64))));
    em.b.jcc_label("jc", ov_lbl.clone());
    em.b.mov_rr(R8, RAX);

    // R9 = a_lo * b_hi (must fit in 64 bits)
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(0, Some(64))),
    );
    em.b.emit1("mul", Operand::Mem(mem_rsp(24, Some(64))));
    em.b.jcc_label("jc", ov_lbl.clone());
    em.b.mov_rr(R9, RAX);

    // (RAX, RDX) = a_lo * b_lo
    em.b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rsp(0, Some(64))),
    );
    em.b.emit1("mul", Operand::Mem(mem_rsp(16, Some(64))));
    em.b.emit2("add", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
    em.b.jcc_label("jc", ov_lbl.clone());
    em.b.emit2("add", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R9)));
    em.b.jcc_label("jc", ov_lbl.clone());

    if signed {
        let neg_res = em.b.fresh_label("m128_neg");
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RCX)),
            Operand::Mem(mem_rsp(32, Some(64))),
        );
        em.b.emit2("test", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RCX)));
        em.b.jcc_label("js", neg_res.clone());
        // Non-negative result: mag_hi must have bit 63 == 0.
        em.b.emit2("test", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RDX)));
        em.b.jcc_label("js", ov_lbl.clone());
        em.b.jmp_label(done_lbl.clone());

        em.b.label(neg_res);
        // Negative result: (mag_hi, mag_lo) <= (0x8000_0000_0000_0000, 0).
        em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(i64::MIN));
        em.b.emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
        em.b.jcc_label("ja", ov_lbl.clone());
        let apply_neg = em.b.fresh_label("m128_aneg");
        em.b.jcc_label("jb", apply_neg.clone());
        em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
        em.b.jcc_label("jnz", ov_lbl.clone());
        em.b.label(apply_neg);
        em.b.emit1("not", Operand::Reg(reg64(RAX)));
        em.b.emit1("not", Operand::Reg(reg64(RDX)));
        em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
        em.b.emit2("adc", Operand::Reg(reg64(RDX)), Operand::Imm(0));
    }

    em.b.jmp_label(done_lbl.clone());
    em.b.label(ov_lbl);
    em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
    em.b.emit0("ud2");

    em.b.label(done_lbl);
    em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
    em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
    em.b.emit_add_rsp(48);
    Ok(())
}

pub fn emit_unary_op_128(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    res_off: i64,
    op: LoweredUnaryOp,
    operand: LoweredLocalId,
    signed: bool,
    proven_safe: bool,
) -> BackendResult<()> {
    emit_load_128(ctx, em, operand, RAX, RDX)?;
    match op {
        LoweredUnaryOp::Neg if signed => {
            if !proven_safe && ctx.overflow_checks {
                let ok_lbl = em.b.fresh_label("neg128_ok");
                em.b.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(i64::MIN));
                em.b.emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
                em.b.jcc_label("jne", ok_lbl.clone());
                em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
                em.b.jcc_label("jnz", ok_lbl.clone());
                em.b.call_sym(ctx.trap_symbol("fol_rt_panic_overflow"));
                em.b.emit0("ud2");
                em.b.label(ok_lbl);
            }
            em.b.emit1("not", Operand::Reg(reg64(RAX)));
            em.b.emit1("not", Operand::Reg(reg64(RDX)));
            em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            em.b.emit2("adc", Operand::Reg(reg64(RDX)), Operand::Imm(0));
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
            Ok(())
        }
        LoweredUnaryOp::Not => {
            em.b.emit1("not", Operand::Reg(reg64(RAX)));
            em.b.emit1("not", Operand::Reg(reg64(RDX)));
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
            Ok(())
        }
        _ => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported 128-bit unary op {op:?}"),
        )),
    }
}

pub fn emit_cast_from_128(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    operand: LoweredLocalId,
    src_signed: bool,
    dst_layout: TypeLayout,
    res_off: i64,
) -> BackendResult<()> {
    emit_load_128(ctx, em, operand, RAX, RDX)?;
    match dst_layout.class {
        ValueClass::Bool => {
            em.b.emit2("or", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
            em.b.emit1("setne", Operand::Reg(reg8(RAX)));
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 1);
            Ok(())
        }
        ValueClass::Int { .. } | ValueClass::Char | ValueClass::Ptr => {
            em.b.store_gpr_to_mem(RBP, res_off, RAX, dst_layout.size);
            Ok(())
        }
        ValueClass::Float { bits: db } => {
            // Convert (RAX=lo, RDX=hi) to IEEE-754 float with round-to-nearest-even.
            // R9 records sign flag (0 or 1).
            em.b.mov_ri(R9, 0);
            if src_signed {
                let pos_lbl = em.b.fresh_label("i128f_pos");
                em.b.emit2("test", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RDX)));
                em.b.jcc_label("jns", pos_lbl.clone());
                em.b.mov_ri(R9, 1);
                em.b.emit1("not", Operand::Reg(reg64(RAX)));
                em.b.emit1("not", Operand::Reg(reg64(RDX)));
                em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                em.b.emit2("adc", Operand::Reg(reg64(RDX)), Operand::Imm(0));
                em.b.label(pos_lbl);
            }
            let hi_nz = em.b.fresh_label("u128f_hi");
            let apply_sign = em.b.fresh_label("u128f_sgn");
            em.b.emit2("test", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RDX)));
            em.b.jcc_label("jnz", hi_nz.clone());
            em.b.emit_u64_to_float(db);
            em.b.jmp_label(apply_sign.clone());

            em.b.label(hi_nz);
            // shift = bsr(RDX) + 1 in 1..=64
            em.b.emit2("bsr", Operand::Reg(reg64(R8)), Operand::Reg(reg64(RDX)));
            em.b.emit2("add", Operand::Reg(reg64(R8)), Operand::Imm(1));
            let s64_lbl = em.b.fresh_label("u128f_64");
            let cvt_lbl = em.b.fresh_label("u128f_cvt");
            em.b.emit2("cmp", Operand::Reg(reg64(R8)), Operand::Imm(64));
            em.b.jcc_label("je", s64_lbl.clone());

            // 1 <= shift <= 63: mant = (lo >> shift) | (hi << (64 - shift)), sticky = (lo << (64 - shift)) != 0
            em.b.mov_rr(R11, RAX);
            em.b.mov_rr(RCX, R8);
            em.b.emit2("shr", Operand::Reg(reg64(RAX)), Operand::Reg(reg8(RCX)));
            em.b.mov_ri(RCX, 64);
            em.b.emit2("sub", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(R8)));
            em.b.emit2("shl", Operand::Reg(reg64(RDX)), Operand::Reg(reg8(RCX)));
            em.b.emit2("or", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
            em.b.emit2("shl", Operand::Reg(reg64(R11)), Operand::Reg(reg8(RCX)));
            em.b.emit2("test", Operand::Reg(reg64(R11)), Operand::Reg(reg64(R11)));
            em.b.emit1("setne", Operand::Reg(reg8(R10)));
            em.b.emit2("movzx", Operand::Reg(reg32(R10)), Operand::Reg(reg8(R10)));
            em.b.emit2("or", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(R10)));
            em.b.jmp_label(cvt_lbl.clone());

            em.b.label(s64_lbl);
            // shift == 64: mant = hi | (lo != 0)
            em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            em.b.emit1("setne", Operand::Reg(reg8(R10)));
            em.b.emit2("movzx", Operand::Reg(reg32(R10)), Operand::Reg(reg8(R10)));
            em.b.mov_rr(RAX, RDX);
            em.b.emit2("or", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(R10)));

            em.b.label(cvt_lbl);
            em.b.emit_u64_to_float(db);
            if db == 32 {
                // 2^shift as f32: (127 + shift) << 23
                em.b.mov_rr(RCX, R8);
                em.b.emit2("add", Operand::Reg(reg64(RCX)), Operand::Imm(127));
                em.b.emit2("shl", Operand::Reg(reg64(RCX)), Operand::Imm(23));
                em.b.emit2("movq", Operand::Reg(reg_xmm(1)), Operand::Reg(reg64(RCX)));
                em.b.emit2("mulss", Operand::Reg(reg_xmm(0)), Operand::Reg(reg_xmm(1)));
            } else {
                // 2^shift as f64: (1023 + shift) << 52
                em.b.mov_rr(RCX, R8);
                em.b.emit2("add", Operand::Reg(reg64(RCX)), Operand::Imm(1023));
                em.b.emit2("shl", Operand::Reg(reg64(RCX)), Operand::Imm(52));
                em.b.emit2("movq", Operand::Reg(reg_xmm(1)), Operand::Reg(reg64(RCX)));
                em.b.emit2("mulsd", Operand::Reg(reg_xmm(0)), Operand::Reg(reg_xmm(1)));
            }

            em.b.label(apply_sign);
            if src_signed {
                let done_s = em.b.fresh_label("u128f_dn");
                em.b.emit2("test", Operand::Reg(reg64(R9)), Operand::Reg(reg64(R9)));
                em.b.jcc_label("jz", done_s.clone());
                em.b.emit2("movq", Operand::Reg(reg64(RAX)), Operand::Reg(reg_xmm(0)));
                em.b.emit2(
                    "btc",
                    Operand::Reg(reg64(RAX)),
                    Operand::Imm(if db == 32 { 31 } else { 63 }),
                );
                em.b.emit2("movq", Operand::Reg(reg_xmm(0)), Operand::Reg(reg64(RAX)));
                em.b.label(done_s);
            }
            em.b.store_xmm_to_mem(RBP, res_off, 0, db);
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported cast from 128-bit int to {other:?}"),
        )),
    }
}

pub fn emit_cast_to_128(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    operand: LoweredLocalId,
    src_layout: TypeLayout,
    dst_signed: bool,
    res_off: i64,
) -> BackendResult<()> {
    match src_layout.class {
        ValueClass::Int { signed, .. } => {
            emit_load_scalar_peeled(ctx, em, operand, RAX)?;
            if signed {
                em.b.emit0("cqo");
            } else {
                em.b.mov_ri(RDX, 0);
            }
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
            Ok(())
        }
        ValueClass::Bool | ValueClass::Char | ValueClass::Ptr => {
            emit_load_scalar_peeled(ctx, em, operand, RAX)?;
            em.b.mov_ri(RDX, 0);
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
            Ok(())
        }
        ValueClass::Float { bits: sb } => {
            emit_load_value_addr(ctx, em, operand, R10)?;
            em.b.load_xmm_from_mem(0, R10, 0, sb);
            if sb == 32 {
                em.b.emit2(
                    "cvtss2sd",
                    Operand::Reg(reg_xmm(0)),
                    Operand::Reg(reg_xmm(0)),
                );
            }
            // RAX = raw f64 bits; R9 = sign (0/1); R8 = unbiased exp; R11 = 53-bit mantissa.
            em.b.emit2("movq", Operand::Reg(reg64(RAX)), Operand::Reg(reg_xmm(0)));
            em.b.mov_rr(R9, RAX);
            em.b.emit2("shr", Operand::Reg(reg64(R9)), Operand::Imm(63));

            em.b.mov_rr(R8, RAX);
            em.b.emit2("shr", Operand::Reg(reg64(R8)), Operand::Imm(52));
            em.b.emit2("and", Operand::Reg(reg64(R8)), Operand::Imm(0x7FF));

            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Imm(0x000F_FFFF_FFFF_FFFF_i64),
            );
            em.b.mov_rr(R11, RAX);
            em.b.emit2("and", Operand::Reg(reg64(R11)), Operand::Reg(reg64(RCX)));

            let zero_lbl = em.b.fresh_label("f128_z");
            let max_lbl = em.b.fresh_label("f128_max");
            let min_lbl = em.b.fresh_label("f128_min");
            let done_lbl = em.b.fresh_label("f128_dn");

            // NaN or Inf (biased exp == 2047)
            let not_special = em.b.fresh_label("f128_fin");
            em.b.emit2("cmp", Operand::Reg(reg64(R8)), Operand::Imm(0x7FF));
            em.b.jcc_label("jne", not_special.clone());
            em.b.emit2("test", Operand::Reg(reg64(R11)), Operand::Reg(reg64(R11)));
            em.b.jcc_label("jnz", zero_lbl.clone());
            // +/- Inf
            em.b.emit2("test", Operand::Reg(reg64(R9)), Operand::Reg(reg64(R9)));
            if dst_signed {
                em.b.jcc_label("jnz", min_lbl.clone());
            } else {
                em.b.jcc_label("jnz", zero_lbl.clone());
            }
            em.b.jmp_label(max_lbl.clone());

            em.b.label(not_special);
            // Unbias exp: exp = biased - 1023
            em.b.emit2("sub", Operand::Reg(reg64(R8)), Operand::Imm(1023));
            // |x| < 1.0 -> 0
            em.b.emit2("test", Operand::Reg(reg64(R8)), Operand::Reg(reg64(R8)));
            em.b.jcc_label("js", zero_lbl.clone());

            if !dst_signed {
                em.b.emit2("test", Operand::Reg(reg64(R9)), Operand::Reg(reg64(R9)));
                em.b.jcc_label("jnz", zero_lbl.clone());
                em.b.emit2("cmp", Operand::Reg(reg64(R8)), Operand::Imm(128));
                em.b.jcc_label("jge", max_lbl.clone());
            } else {
                let in_range = em.b.fresh_label("f128_in");
                em.b.emit2("cmp", Operand::Reg(reg64(R8)), Operand::Imm(127));
                em.b.jcc_label("jl", in_range.clone());
                em.b.emit2("test", Operand::Reg(reg64(R9)), Operand::Reg(reg64(R9)));
                em.b.jcc_label("jnz", min_lbl.clone());
                em.b.jmp_label(max_lbl.clone());
                em.b.label(in_range);
            }

            // Set implicit leading 1 bit on 53-bit mantissa.
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Imm(0x0010_0000_0000_0000_i64),
            );
            em.b.emit2("or", Operand::Reg(reg64(R11)), Operand::Reg(reg64(RCX)));

            // shift = exp - 52
            em.b.emit2("sub", Operand::Reg(reg64(R8)), Operand::Imm(52));
            let sh_ge0 = em.b.fresh_label("f128_ge0");
            let sh_ge64 = em.b.fresh_label("f128_ge64");
            let sh_eq0 = em.b.fresh_label("f128_eq0");
            let apply_sgn = em.b.fresh_label("f128_sgn");

            em.b.emit2("test", Operand::Reg(reg64(R8)), Operand::Reg(reg64(R8)));
            em.b.jcc_label("jns", sh_ge0.clone());
            // shift < 0: lo = mantissa >> (-shift), hi = 0
            em.b.mov_rr(RCX, R8);
            em.b.emit1("neg", Operand::Reg(reg64(RCX)));
            em.b.mov_rr(RAX, R11);
            em.b.emit2("shr", Operand::Reg(reg64(RAX)), Operand::Reg(reg8(RCX)));
            em.b.mov_ri(RDX, 0);
            em.b.jmp_label(apply_sgn.clone());

            em.b.label(sh_ge0);
            em.b.emit2("cmp", Operand::Reg(reg64(R8)), Operand::Imm(0));
            em.b.jcc_label("je", sh_eq0.clone());
            em.b.emit2("cmp", Operand::Reg(reg64(R8)), Operand::Imm(64));
            em.b.jcc_label("jge", sh_ge64.clone());

            // 1 <= shift <= 63: lo = mantissa << shift, hi = mantissa >> (64 - shift)
            em.b.mov_rr(RCX, R8);
            em.b.mov_rr(RAX, R11);
            em.b.emit2("shl", Operand::Reg(reg64(RAX)), Operand::Reg(reg8(RCX)));
            em.b.mov_ri(RCX, 64);
            em.b.emit2("sub", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(R8)));
            em.b.mov_rr(RDX, R11);
            em.b.emit2("shr", Operand::Reg(reg64(RDX)), Operand::Reg(reg8(RCX)));
            em.b.jmp_label(apply_sgn.clone());

            em.b.label(sh_eq0);
            em.b.mov_rr(RAX, R11);
            em.b.mov_ri(RDX, 0);
            em.b.jmp_label(apply_sgn.clone());

            em.b.label(sh_ge64);
            // 64 <= shift < 128: lo = 0, hi = mantissa << (shift - 64)
            em.b.mov_rr(RCX, R8);
            em.b.emit2("sub", Operand::Reg(reg64(RCX)), Operand::Imm(64));
            em.b.mov_ri(RAX, 0);
            em.b.mov_rr(RDX, R11);
            em.b.emit2("shl", Operand::Reg(reg64(RDX)), Operand::Reg(reg8(RCX)));

            em.b.label(apply_sgn);
            if dst_signed {
                em.b.emit2("test", Operand::Reg(reg64(R9)), Operand::Reg(reg64(R9)));
                em.b.jcc_label("jz", done_lbl.clone());
                em.b.emit1("not", Operand::Reg(reg64(RAX)));
                em.b.emit1("not", Operand::Reg(reg64(RDX)));
                em.b.emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                em.b.emit2("adc", Operand::Reg(reg64(RDX)), Operand::Imm(0));
            }
            em.b.jmp_label(done_lbl.clone());

            em.b.label(zero_lbl);
            em.b.mov_ri(RAX, 0);
            em.b.mov_ri(RDX, 0);
            em.b.jmp_label(done_lbl.clone());

            em.b.label(max_lbl);
            em.b.mov_ri(RAX, -1);
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDX)),
                Operand::Imm(if dst_signed { i64::MAX } else { -1 }),
            );
            em.b.jmp_label(done_lbl.clone());

            em.b.label(min_lbl);
            em.b.mov_ri(RAX, 0);
            em.b.emit2("mov", Operand::Reg(reg64(RDX)), Operand::Imm(i64::MIN));

            em.b.label(done_lbl);
            em.b.store_gpr_to_mem(RBP, res_off, RAX, 8);
            em.b.store_gpr_to_mem(RBP, res_off + 8, RDX, 8);
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported cast from {other:?} to 128-bit int"),
        )),
    }
}
