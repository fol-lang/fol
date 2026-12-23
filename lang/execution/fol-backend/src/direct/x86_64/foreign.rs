//! Direct x86_64 SysV AMD64 C-FFI call emission (`LoweredInstrKind::ForeignCall`).

use super::emit::{
    mem_base, mem_rsp, reg32, reg64, reg8, FnBuilder, R10, R11, RAX, RCX, RDI, RDX, RSI, RSP,
    SYSV_GPR_ARGS,
};
use super::instr::{emit_drop_local_slot, emit_load_value_addr, type_needs_drop, RoutineEmitter};
use super::ModuleContext;
use crate::direct::layout::{align_up, TypeLayout};
use crate::direct::translate::boundary::{CPart, CShape, CValue};
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::Operand;
use fol_lower::{
    LoweredBuiltinType, LoweredForeignCall, LoweredInstr, LoweredLocalId, LoweredType,
    LoweredTypeId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EightbyteClass {
    NoClass,
    Integer,
    Sse,
    Memory,
}

fn merge_eightbyte(a: EightbyteClass, b: EightbyteClass) -> EightbyteClass {
    use EightbyteClass::*;
    if a == b {
        a
    } else if a == NoClass {
        b
    } else if b == NoClass {
        a
    } else if a == Memory || b == Memory {
        Memory
    } else if a == Integer || b == Integer {
        Integer
    } else {
        Sse
    }
}

fn classify_c_type_eightbytes(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
    base_off: u64,
    classes: &mut [EightbyteClass; 2],
) -> BackendResult<()> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let ty = ctx
        .workspace
        .type_table()
        .get(resolved)
        .cloned()
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "missing lowered type {:?} during C ABI classification",
                    type_id
                ),
            )
        })?;

    match ty {
        LoweredType::Builtin(LoweredBuiltinType::Float(_)) => {
            let idx = (base_off / 8) as usize;
            classes[idx] = merge_eightbyte(classes[idx], EightbyteClass::Sse);
            Ok(())
        }
        LoweredType::Builtin(
            LoweredBuiltinType::Int(_) | LoweredBuiltinType::Bool | LoweredBuiltinType::Char(_),
        )
        | LoweredType::Pointer { raw: true, .. }
        | LoweredType::ForeignHandle { .. } => {
            let idx = (base_off / 8) as usize;
            classes[idx] = merge_eightbyte(classes[idx], EightbyteClass::Integer);
            Ok(())
        }
        LoweredType::ForeignRecord { .. } => {
            let rec = ctx.layout.record_layout(resolved)?;
            for field in &rec.fields {
                classify_c_type_eightbytes(ctx, field.type_id, base_off + field.offset, classes)?;
            }
            Ok(())
        }
        LoweredType::Array {
            element_type,
            size: Some(count),
        } => {
            let elem_layout = ctx.layout.layout_of(element_type)?;
            let stride = elem_layout.stride();
            for i in 0..count {
                classify_c_type_eightbytes(
                    ctx,
                    element_type,
                    base_off + (i as u64) * stride,
                    classes,
                )?;
            }
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported C ABI eightbyte classification for {other:?}"),
        )),
    }
}

fn record_c_value(ctx: &mut ModuleContext<'_>, type_id: LoweredTypeId) -> BackendResult<CValue> {
    let layout = ctx.layout.layout_of(type_id)?;
    let mut parts = Vec::new();
    collect_record_parts(ctx, type_id, 0, &mut parts)?;
    let mut member_align = 1;
    for field in &ctx.layout.record_layout(type_id)?.fields {
        member_align = member_align.max(ctx.layout.layout_of(field.type_id)?.align);
    }
    Ok(CValue::aggregate(layout.size, layout.align, parts).with_member_align(member_align))
}

fn collect_record_parts(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
    offset: u64,
    parts: &mut Vec<CPart>,
) -> BackendResult<()> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::ForeignRecord { .. }) => {
            let record = ctx.layout.record_layout(resolved)?;
            for field in &record.fields {
                collect_record_parts(ctx, field.type_id, offset + field.offset, parts)?;
            }
        }
        Some(LoweredType::Array {
            element_type,
            size: Some(count),
        }) => {
            let stride = ctx.layout.layout_of(*element_type)?.stride();
            for index in 0..*count as u64 {
                collect_record_parts(ctx, *element_type, offset + index * stride, parts)?;
            }
        }
        other => parts.push(CPart {
            offset,
            bytes: ctx.layout.layout_of(resolved)?.size,
            float: matches!(
                other,
                Some(LoweredType::Builtin(LoweredBuiltinType::Float(_)))
            ),
        }),
    }
    Ok(())
}

#[derive(Debug, Clone)]
enum ForeignReturnKind {
    Void,
    ScalarGpr(TypeLayout),
    ScalarXmm(u16),
    ForeignHandle,
    OptionalForeignHandle {
        payload_offset: u64,
        shell_size: u64,
    },
    CStringToFolStr,
    RecordByReg {
        size: u64,
        classes: Vec<EightbyteClass>,
    },
    RecordSret {
        size: u64,
    },
    RecordEmpty,
}

fn classify_foreign_return(
    ctx: &mut ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    result: Option<LoweredLocalId>,
) -> BackendResult<ForeignReturnKind> {
    let Some(res_id) = result else {
        return Ok(ForeignReturnKind::Void);
    };
    let res_ty = em.local_type(res_id)?;
    let resolved = ctx.layout.resolve_type_id(res_ty)?;
    let ty = ctx
        .workspace
        .type_table()
        .get(resolved)
        .cloned()
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("foreign call result type {:?} missing", res_ty),
            )
        })?;

    match ty {
        LoweredType::Builtin(LoweredBuiltinType::Never) => Ok(ForeignReturnKind::Void),
        LoweredType::Builtin(LoweredBuiltinType::Str) => Ok(ForeignReturnKind::CStringToFolStr),
        LoweredType::ForeignHandle { .. } => Ok(ForeignReturnKind::ForeignHandle),
        LoweredType::Optional { inner } => {
            let inner_res = ctx.layout.resolve_type_id(inner)?;
            if !matches!(
                ctx.workspace.type_table().get(inner_res),
                Some(LoweredType::ForeignHandle { .. })
            ) {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "foreign call optional return must wrap a foreign handle",
                ));
            }
            let shell = ctx.layout.shell_layout(resolved)?;
            Ok(ForeignReturnKind::OptionalForeignHandle {
                payload_offset: shell.payload_offset,
                shell_size: shell.size,
            })
        }
        LoweredType::ForeignRecord { .. } => {
            let layout = ctx.layout.layout_of(resolved)?;
            if layout.size == 0 {
                return Ok(ForeignReturnKind::RecordEmpty);
            }
            if layout.size > 16 {
                return Ok(ForeignReturnKind::RecordSret { size: layout.size });
            }
            let mut classes = [EightbyteClass::NoClass; 2];
            classify_c_type_eightbytes(ctx, resolved, 0, &mut classes)?;
            let n_eb = if layout.size > 8 { 2 } else { 1 };
            if classes[..n_eb].contains(&EightbyteClass::Memory) {
                return Ok(ForeignReturnKind::RecordSret { size: layout.size });
            }
            Ok(ForeignReturnKind::RecordByReg {
                size: layout.size,
                classes: classes[..n_eb].to_vec(),
            })
        }
        LoweredType::Builtin(LoweredBuiltinType::Float(width)) => {
            let bits = match width {
                fol_types::FloatWidth::F32 => 32,
                fol_types::FloatWidth::F64 | fol_types::FloatWidth::Arch => 64,
            };
            Ok(ForeignReturnKind::ScalarXmm(bits))
        }
        _ => {
            let layout = ctx.layout.layout_of(resolved)?;
            Ok(ForeignReturnKind::ScalarGpr(layout))
        }
    }
}

enum CArgSource {
    CStringSlot {
        cstr_slot_idx: usize,
    },
    BufferPtr {
        local: LoweredLocalId,
    },
    BufferLen {
        local: LoweredLocalId,
    },
    RawBytesPtr {
        local: LoweredLocalId,
    },
    HandleVal {
        local: LoweredLocalId,
    },
    RecordPtr {
        local: LoweredLocalId,
    },
    ScalarGpr {
        local: LoweredLocalId,
        layout: TypeLayout,
    },
    ScalarXmm {
        local: LoweredLocalId,
        bits: u16,
    },
    RecordByRegEightbyte {
        local: LoweredLocalId,
        eb_offset: u64,
        eb_bytes: u64,
        is_sse: bool,
    },
    RecordStackCopy {
        local: LoweredLocalId,
        size: u64,
    },
}

#[derive(Debug, Clone, Copy)]
enum CArgDest {
    Gpr(u8),
    Xmm(u8),
    Stack(i64),
}

struct PlannedCArg {
    src: CArgSource,
    dst: CArgDest,
}

struct SysVCallAlloc {
    shape: CShape,
    next_gpr: u8,
    next_xmm: u8,
    next_stack_off: u64,
}

impl SysVCallAlloc {
    fn new(has_sret: bool) -> Self {
        Self {
            shape: CShape::default(),
            next_gpr: if has_sret { 1 } else { 0 },
            next_xmm: 0,
            next_stack_off: 0,
        }
    }

    /// Places an integer or pointer argument.
    fn alloc_word(&mut self) -> CArgDest {
        self.shape.params.push(CValue::int());
        self.alloc_gpr()
    }

    fn alloc_gpr(&mut self) -> CArgDest {
        if self.next_gpr < 6 {
            let reg = SYSV_GPR_ARGS[self.next_gpr as usize];
            self.next_gpr += 1;
            CArgDest::Gpr(reg)
        } else {
            let off = self.next_stack_off as i64;
            self.next_stack_off += 8;
            CArgDest::Stack(off)
        }
    }

    fn alloc_xmm(&mut self) -> CArgDest {
        if self.next_xmm < 8 {
            let reg = self.next_xmm;
            self.next_xmm += 1;
            CArgDest::Xmm(reg)
        } else {
            let off = self.next_stack_off as i64;
            self.next_stack_off += 8;
            CArgDest::Stack(off)
        }
    }

    fn alloc_stack_struct(&mut self, size: u64, align: u64) -> i64 {
        self.next_stack_off = align_up(self.next_stack_off, align.max(8));
        let off = self.next_stack_off as i64;
        self.next_stack_off += align_up(size, 8);
        off
    }
}

pub fn emit_foreign_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    fc: &LoweredForeignCall,
) -> BackendResult<()> {
    if let Some(import) = ctx.imports.get(&fc.alias).cloned() {
        return super::foreign_import::emit_imported_call(ctx, em, instr, fc, import);
    }
    let ret_kind = classify_foreign_return(ctx, em, instr.result)?;
    let sret_size = match ret_kind {
        ForeignReturnKind::RecordSret { size } => Some(size),
        _ => None,
    };
    let has_sret = sret_size.is_some();
    let mut alloc = SysVCallAlloc::new(has_sret);
    let mut planned: Vec<PlannedCArg> = Vec::new();
    let mut cstr_locals: Vec<LoweredLocalId> = Vec::new();

    for (pos, &arg_id) in fc.args.iter().enumerate() {
        if fc.string_args.contains(&pos) {
            let slot_idx = cstr_locals.len();
            cstr_locals.push(arg_id);
            let dst = alloc.alloc_word();
            planned.push(PlannedCArg {
                src: CArgSource::CStringSlot {
                    cstr_slot_idx: slot_idx,
                },
                dst,
            });
            continue;
        }
        if fc.buffer_args.contains(&pos) {
            let ptr_dst = alloc.alloc_word();
            let len_dst = alloc.alloc_word();
            planned.push(PlannedCArg {
                src: CArgSource::BufferPtr { local: arg_id },
                dst: ptr_dst,
            });
            planned.push(PlannedCArg {
                src: CArgSource::BufferLen { local: arg_id },
                dst: len_dst,
            });
            continue;
        }
        if fc.callbacks.raw_bytes_args.contains(&pos) {
            let dst = alloc.alloc_word();
            planned.push(PlannedCArg {
                src: CArgSource::RawBytesPtr { local: arg_id },
                dst,
            });
            continue;
        }

        let arg_ty = em.local_type(arg_id)?;
        let resolved = ctx.layout.resolve_type_id(arg_ty)?;
        let ty = ctx
            .workspace
            .type_table()
            .get(resolved)
            .cloned()
            .ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("foreign call argument type {:?} missing", arg_ty),
                )
            })?;

        match ty {
            LoweredType::Borrowed { inner, .. } => {
                let inner_res = ctx.layout.resolve_type_id(inner)?;
                match ctx.workspace.type_table().get(inner_res) {
                    Some(LoweredType::ForeignHandle { .. }) => {
                        let dst = alloc.alloc_word();
                        planned.push(PlannedCArg {
                            src: CArgSource::HandleVal { local: arg_id },
                            dst,
                        });
                    }
                    Some(LoweredType::ForeignRecord { .. }) => {
                        let dst = alloc.alloc_word();
                        planned.push(PlannedCArg {
                            src: CArgSource::RecordPtr { local: arg_id },
                            dst,
                        });
                    }
                    other => {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            format!("unsupported borrowed foreign call arg {other:?}"),
                        ));
                    }
                }
            }
            LoweredType::ForeignHandle { .. } => {
                let dst = alloc.alloc_word();
                planned.push(PlannedCArg {
                    src: CArgSource::HandleVal { local: arg_id },
                    dst,
                });
            }
            LoweredType::ForeignRecord { .. } => {
                let layout = ctx.layout.layout_of(resolved)?;
                if layout.size == 0 {
                    continue;
                }
                alloc.shape.params.push(record_c_value(ctx, resolved)?);
                if layout.size > 16 {
                    let off = alloc.alloc_stack_struct(layout.size, layout.align);
                    planned.push(PlannedCArg {
                        src: CArgSource::RecordStackCopy {
                            local: arg_id,
                            size: layout.size,
                        },
                        dst: CArgDest::Stack(off),
                    });
                } else {
                    let mut classes = [EightbyteClass::NoClass; 2];
                    classify_c_type_eightbytes(ctx, resolved, 0, &mut classes)?;
                    let n_eb = if layout.size > 8 { 2 } else { 1 };
                    let mut need_gpr = 0u8;
                    let mut need_xmm = 0u8;
                    let mut mem = false;
                    for &cls in &classes[..n_eb] {
                        match cls {
                            EightbyteClass::Integer => need_gpr += 1,
                            EightbyteClass::Sse => need_xmm += 1,
                            EightbyteClass::Memory => mem = true,
                            EightbyteClass::NoClass => {}
                        }
                    }
                    if !mem && alloc.next_gpr + need_gpr <= 6 && alloc.next_xmm + need_xmm <= 8 {
                        for (eb_idx, &cls) in classes[..n_eb].iter().enumerate() {
                            let eb_offset = (eb_idx as u64) * 8;
                            let eb_bytes = (layout.size - eb_offset).min(8);
                            match cls {
                                EightbyteClass::Integer => {
                                    let dst = alloc.alloc_gpr();
                                    planned.push(PlannedCArg {
                                        src: CArgSource::RecordByRegEightbyte {
                                            local: arg_id,
                                            eb_offset,
                                            eb_bytes,
                                            is_sse: false,
                                        },
                                        dst,
                                    });
                                }
                                EightbyteClass::Sse => {
                                    let dst = alloc.alloc_xmm();
                                    planned.push(PlannedCArg {
                                        src: CArgSource::RecordByRegEightbyte {
                                            local: arg_id,
                                            eb_offset,
                                            eb_bytes,
                                            is_sse: true,
                                        },
                                        dst,
                                    });
                                }
                                EightbyteClass::NoClass | EightbyteClass::Memory => {}
                            }
                        }
                    } else {
                        let off = alloc.alloc_stack_struct(layout.size, layout.align);
                        planned.push(PlannedCArg {
                            src: CArgSource::RecordStackCopy {
                                local: arg_id,
                                size: layout.size,
                            },
                            dst: CArgDest::Stack(off),
                        });
                    }
                }
            }
            LoweredType::Builtin(LoweredBuiltinType::Float(width)) => {
                let bits = match width {
                    fol_types::FloatWidth::F32 => 32,
                    fol_types::FloatWidth::F64 | fol_types::FloatWidth::Arch => 64,
                };
                alloc
                    .shape
                    .params
                    .push(CValue::scalar(u64::from(bits / 8), true));
                let dst = alloc.alloc_xmm();
                planned.push(PlannedCArg {
                    src: CArgSource::ScalarXmm {
                        local: arg_id,
                        bits,
                    },
                    dst,
                });
            }
            _ => {
                let layout = ctx.layout.layout_of(resolved)?;
                let dst = alloc.alloc_word();
                planned.push(PlannedCArg {
                    src: CArgSource::ScalarGpr {
                        local: arg_id,
                        layout,
                    },
                    dst,
                });
            }
        }
    }

    let res_needs_drop = match instr.result {
        Some(res_id) => type_needs_drop(ctx, em.local_type(res_id)?)?,
        None => false,
    };
    let out_stack_bytes = align_up(alloc.next_stack_off, 8);
    let cstr_base = out_stack_bytes;
    let after_cstrs = cstr_base + (cstr_locals.len() as u64) * 16;
    let sret_stage_off = align_up(after_cstrs, 16);
    let sret_stage_bytes = match sret_size {
        Some(size) => align_up(size.max(1), 16),
        None => 0,
    };
    let needs_ret_save = match &ret_kind {
        ForeignReturnKind::Void
        | ForeignReturnKind::RecordEmpty
        | ForeignReturnKind::RecordSret { .. } => false,
        ForeignReturnKind::CStringToFolStr => res_needs_drop,
        ForeignReturnKind::RecordByReg { .. } => true,
        _ => !cstr_locals.is_empty() || res_needs_drop,
    };
    let ret_save_off = align_up(sret_stage_off + sret_stage_bytes, 16);
    let raw_total = if needs_ret_save {
        ret_save_off + 32
    } else {
        sret_stage_off + sret_stage_bytes
    };
    let total_sub = align_up(raw_total, 16);

    if total_sub > 0 {
        em.b.emit_sub_rsp(total_sub);
    }

    // Validate all string arguments upfront when multiple exist so a later fault cannot leak earlier allocations.
    if cstr_locals.len() > 1 {
        for &arg_id in &cstr_locals {
            let _ = emit_load_value_addr(ctx, em, arg_id, R10)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(R10, 8, Some(64))),
            );
            em.b.call_sym("fol_rt_cstr_validate");
        }
    }

    // Allocate NUL-terminated C strings before populating call registers.
    for (idx, &arg_id) in cstr_locals.iter().enumerate() {
        let _ = emit_load_value_addr(ctx, em, arg_id, R10)?;
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_base(R10, 0, Some(64))),
        );
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RSI)),
            Operand::Mem(mem_base(R10, 8, Some(64))),
        );
        let slot_off = (cstr_base + (idx as u64) * 16) as i64;
        em.b.store_gpr_to_mem(RSP, slot_off + 8, RSI, 8);
        em.b.call_sym("fol_rt_cstr_new");
        em.b.store_gpr_to_mem(RSP, slot_off, RAX, 8);
    }

    // Populate outgoing stack arguments first while all scratch registers are free.
    for arg in &planned {
        let CArgDest::Stack(off) = arg.dst else {
            continue;
        };
        match &arg.src {
            CArgSource::RecordStackCopy { local, size } => {
                let _ = emit_load_value_addr(ctx, em, *local, R11)?;
                em.b.lea_base(R10, RSP, off);
                em.b.emit_copy_bytes(R10, R11, *size);
            }
            CArgSource::ScalarXmm { local, bits } => {
                let _ = emit_load_value_addr(ctx, em, *local, R10)?;
                em.b.load_xmm_from_mem(0, R10, 0, *bits);
                if *bits == 32 {
                    em.b.mov_ri(RAX, 0);
                    em.b.store_gpr_to_mem(RSP, off, RAX, 8);
                }
                em.b.store_xmm_to_mem(RSP, off, 0, *bits);
            }
            _ => {
                emit_load_c_gpr_arg(ctx, em, &arg.src, RAX, cstr_base)?;
                em.b.store_gpr_to_mem(RSP, off, RAX, 8);
            }
        }
    }

    // Populate XMM register arguments.
    for arg in &planned {
        let CArgDest::Xmm(xmm_idx) = arg.dst else {
            continue;
        };
        match &arg.src {
            CArgSource::ScalarXmm { local, bits } => {
                let _ = emit_load_value_addr(ctx, em, *local, R10)?;
                em.b.load_xmm_from_mem(xmm_idx, R10, 0, *bits);
            }
            CArgSource::RecordByRegEightbyte {
                local,
                eb_offset,
                eb_bytes,
                is_sse: true,
            } => {
                let _ = emit_load_value_addr(ctx, em, *local, R10)?;
                let bits = if *eb_bytes <= 4 { 32 } else { 64 };
                em.b.load_xmm_from_mem(xmm_idx, R10, *eb_offset as i64, bits);
            }
            _ => {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "unexpected non-SSE source for XMM foreign call argument",
                ));
            }
        }
    }

    // Populate GPR register arguments without clobbering sibling argument registers.
    for arg in &planned {
        let CArgDest::Gpr(reg) = arg.dst else {
            continue;
        };
        emit_load_c_gpr_arg(ctx, em, &arg.src, reg, cstr_base)?;
    }

    if has_sret {
        em.b.lea_base(RDI, RSP, sret_stage_off as i64);
    }

    em.b.mov_ri(RAX, i64::from(alloc.next_xmm));
    let shape = CShape {
        result: match &ret_kind {
            ForeignReturnKind::Void | ForeignReturnKind::RecordEmpty => None,
            ForeignReturnKind::ScalarXmm(bits) => Some(CValue::scalar(u64::from(bits / 8), true)),
            ForeignReturnKind::RecordByReg { .. } | ForeignReturnKind::RecordSret { .. } => {
                let result = instr.result.map(|id| em.local_type(id)).transpose()?;
                result.map(|id| record_c_value(ctx, id)).transpose()?
            }
            _ => Some(CValue::int()),
        },
        ..alloc.shape
    };
    ctx.mark_c_call(&mut em.b, shape);
    em.b.call_sym(&fc.symbol);

    // Convert returned C string before freeing temporary string_args in case it aliases an input.
    if matches!(ret_kind, ForeignReturnKind::CStringToFolStr) {
        if let Some(res_id) = instr.result {
            if res_needs_drop {
                em.b.store_gpr_to_mem(RSP, ret_save_off as i64, RAX, 8);
                emit_drop_local_slot(ctx, em, res_id)?;
                em.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rsp(ret_save_off as i64, Some(64))),
                );
            } else {
                em.b.mov_rr(RDI, RAX);
            }
            let res_off = em.local_off(res_id)?;
            em.b.lea_rbp(RSI, res_off);
            em.b.call_sym("fol_rt_str_from_cstr");
        }
    }

    // Save return registers before freeing temporary C strings or copying partial structs.
    if needs_ret_save {
        match &ret_kind {
            ForeignReturnKind::ScalarGpr(_)
            | ForeignReturnKind::ForeignHandle
            | ForeignReturnKind::OptionalForeignHandle { .. } => {
                em.b.store_gpr_to_mem(RSP, ret_save_off as i64, RAX, 8);
            }
            ForeignReturnKind::ScalarXmm(bits) => {
                em.b.store_xmm_to_mem(RSP, ret_save_off as i64, 0, *bits);
            }
            ForeignReturnKind::RecordByReg { classes, .. } => {
                let mut gpr_idx = 0u8;
                let mut xmm_idx = 0u8;
                for (eb_idx, &cls) in classes.iter().enumerate() {
                    let off = (ret_save_off + (eb_idx as u64) * 8) as i64;
                    match cls {
                        EightbyteClass::Integer => {
                            let reg = if gpr_idx == 0 { RAX } else { RDX };
                            em.b.store_gpr_to_mem(RSP, off, reg, 8);
                            gpr_idx += 1;
                        }
                        EightbyteClass::Sse => {
                            em.b.store_xmm_to_mem(RSP, off, xmm_idx, 64);
                            xmm_idx += 1;
                        }
                        EightbyteClass::NoClass | EightbyteClass::Memory => {}
                    }
                }
            }
            ForeignReturnKind::Void
            | ForeignReturnKind::RecordEmpty
            | ForeignReturnKind::RecordSret { .. }
            | ForeignReturnKind::CStringToFolStr => {}
        }
    }

    // Free all temporary C strings allocated for string_args.
    for idx in 0..cstr_locals.len() {
        let slot_off = (cstr_base + (idx as u64) * 16) as i64;
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rsp(slot_off, Some(64))),
        );
        em.b.emit2(
            "mov",
            Operand::Reg(reg64(RSI)),
            Operand::Mem(mem_rsp(slot_off + 8, Some(64))),
        );
        em.b.call_sym("fol_rt_cstr_free");
    }

    // Store the call result into the destination local slot.
    if let Some(res_id) = instr.result {
        if !matches!(ret_kind, ForeignReturnKind::CStringToFolStr) {
            emit_drop_local_slot(ctx, em, res_id)?;
        }
        let res_off = em.local_off(res_id)?;
        match ret_kind {
            ForeignReturnKind::Void
            | ForeignReturnKind::RecordEmpty
            | ForeignReturnKind::CStringToFolStr => {}
            ForeignReturnKind::RecordSret { size } => {
                em.b.lea_rbp(R10, res_off);
                em.b.lea_base(R11, RSP, sret_stage_off as i64);
                em.b.emit_copy_bytes(R10, R11, size);
            }
            ForeignReturnKind::ScalarGpr(layout) => {
                if needs_ret_save {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(ret_save_off as i64, Some(64))),
                    );
                }
                em.b.store_gpr_to_mem(super::emit::RBP, res_off, RAX, layout.size);
            }
            ForeignReturnKind::ScalarXmm(bits) => {
                if needs_ret_save {
                    em.b.load_xmm_from_mem(0, RSP, ret_save_off as i64, bits);
                }
                em.b.store_xmm_to_mem(super::emit::RBP, res_off, 0, bits);
            }
            ForeignReturnKind::ForeignHandle => {
                if needs_ret_save {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rsp(ret_save_off as i64, Some(64))),
                    );
                }
                let ok_lbl = em.b.fresh_label("fhandle_ok");
                em.b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
                em.b.jcc_label("jnz", ok_lbl.clone());
                em.b.call_sym("fol_rt_panic_null_foreign_handle");
                em.b.emit0("ud2");
                em.b.label(ok_lbl);
                em.b.store_gpr_to_mem(super::emit::RBP, res_off, RAX, 8);
            }
            ForeignReturnKind::OptionalForeignHandle {
                payload_offset,
                shell_size,
            } => {
                if needs_ret_save {
                    em.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RCX)),
                        Operand::Mem(mem_rsp(ret_save_off as i64, Some(64))),
                    );
                } else {
                    em.b.mov_rr(RCX, RAX);
                }
                em.b.lea_rbp(R10, res_off);
                em.b.emit_zero_bytes(R10, shell_size);
                em.b.emit2("test", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RCX)));
                em.b.emit1("setne", Operand::Reg(reg8(RAX)));
                em.b.store_gpr_to_mem(super::emit::RBP, res_off, RAX, 1);
                em.b.store_gpr_to_mem(super::emit::RBP, res_off + payload_offset as i64, RCX, 8);
            }
            ForeignReturnKind::RecordByReg { size, .. } => {
                em.b.lea_rbp(R10, res_off);
                em.b.lea_base(R11, RSP, ret_save_off as i64);
                em.b.emit_copy_bytes(R10, R11, size);
            }
        }
    }

    if total_sub > 0 {
        em.b.emit_add_rsp(total_sub);
    }

    Ok(())
}

/// Loads one GPR C-FFI argument into `dst_reg`.
/// Clobbers only `dst_reg`, `RAX`, `R10`, and `R11`.
fn emit_load_c_gpr_arg(
    ctx: &ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    src: &CArgSource,
    dst_reg: u8,
    cstr_base: u64,
) -> BackendResult<()> {
    match src {
        CArgSource::CStringSlot { cstr_slot_idx } => {
            let slot_off = (cstr_base + (*cstr_slot_idx as u64) * 16) as i64;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_rsp(slot_off, Some(64))),
            );
            Ok(())
        }
        CArgSource::BufferPtr { local } => {
            let _ = emit_load_value_addr(ctx, em, *local, R10)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
            Ok(())
        }
        CArgSource::BufferLen { local } => {
            let _ = emit_load_value_addr(ctx, em, *local, R10)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_base(R10, 8, Some(64))),
            );
            Ok(())
        }
        CArgSource::RawBytesPtr { local } => {
            let _ = emit_load_value_addr(ctx, em, *local, R10)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_base(R10, 8, Some(64))),
            );
            em.b.mov_ri(R10, 0);
            em.b.emit2("test", Operand::Reg(reg64(R11)), Operand::Reg(reg64(R11)));
            em.b.emit2(
                "cmove",
                Operand::Reg(reg64(dst_reg)),
                Operand::Reg(reg64(R10)),
            );
            Ok(())
        }
        CArgSource::HandleVal { local } => {
            let _ = emit_load_value_addr(ctx, em, *local, R10)?;
            em.b.emit2(
                "mov",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
            Ok(())
        }
        CArgSource::RecordPtr { local } => {
            let _ = emit_load_value_addr(ctx, em, *local, dst_reg)?;
            Ok(())
        }
        CArgSource::ScalarGpr { local, layout } => {
            let _ = emit_load_value_addr(ctx, em, *local, R10)?;
            em.b.load_from_mem(dst_reg, R10, 0, *layout);
            Ok(())
        }
        CArgSource::RecordByRegEightbyte {
            local,
            eb_offset,
            eb_bytes,
            is_sse: false,
        } => {
            let _ = emit_load_value_addr(ctx, em, *local, R10)?;
            emit_load_partial_qword(&mut em.b, dst_reg, R10, *eb_offset as i64, *eb_bytes);
            Ok(())
        }
        _ => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            "unexpected non-GPR source for GPR foreign call argument",
        )),
    }
}

/// Loads `1..=8` bytes from `[base_reg + disp]` into `dst_reg` in little-endian order.
/// Clobbers only `dst_reg` and `R11` (never touches `base_reg` or `RAX` unless `dst_reg == RAX`).
fn emit_load_partial_qword(b: &mut FnBuilder, dst_reg: u8, base_reg: u8, disp: i64, bytes: u64) {
    match bytes {
        0 => b.mov_ri(dst_reg, 0),
        1 => {
            b.emit2(
                "movzx",
                Operand::Reg(reg32(dst_reg)),
                Operand::Mem(mem_base(base_reg, disp, Some(8))),
            );
        }
        2 => {
            b.emit2(
                "movzx",
                Operand::Reg(reg32(dst_reg)),
                Operand::Mem(mem_base(base_reg, disp, Some(16))),
            );
        }
        4 => {
            b.emit2(
                "mov",
                Operand::Reg(reg32(dst_reg)),
                Operand::Mem(mem_base(base_reg, disp, Some(32))),
            );
        }
        8 => {
            b.emit2(
                "mov",
                Operand::Reg(reg64(dst_reg)),
                Operand::Mem(mem_base(base_reg, disp, Some(64))),
            );
        }
        n => {
            let count = n.min(8);
            b.mov_ri(dst_reg, 0);
            for byte_idx in (0..count).rev() {
                b.emit2("shl", Operand::Reg(reg64(dst_reg)), Operand::Imm(8));
                b.emit2(
                    "movzx",
                    Operand::Reg(reg32(R11)),
                    Operand::Mem(mem_base(base_reg, disp + byte_idx as i64, Some(8))),
                );
                b.emit2("or", Operand::Reg(reg64(dst_reg)), Operand::Reg(reg64(R11)));
            }
        }
    }
}
