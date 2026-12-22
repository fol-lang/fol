//! Direct x86_64 C ABI export wrapper emission and self-contained panic containment.

use super::emit::{
    mem_base, mem_rbp, mem_rsp, reg32, reg64, reg8, FnBuilder, R12, R13, R14, R15, R8, RAX, RBP,
    RBX, RCX, RDI, RDX, RSI, RSP, SYSV_GPR_ARGS,
};
use super::{make_asma_function, ModuleContext};
use crate::direct::layout::{
    align_up, checked_align_up, ParamLoc, ReturnLoc, RoutineAbi, TypeLayout, ValueClass,
};
use crate::{BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession};
use asma::ir::{DataItem, Function, Operand};
use fol_abi::{
    AbiErrorContract, AbiFacing, AbiScalar, AbiType, AbiTypeId, AbiTypeTable, ForeignRoutine,
};
use fol_lower::{LoweredRoutineId, LoweredRoutineType, LoweredType, LoweredTypeId};
use fol_types::IntWidth;
use std::collections::BTreeSet;

const STATUS_OK: i64 = 0;
const STATUS_REPORT: i64 = 1;
const STATUS_INVALID_ARGUMENT: i64 = -1;
const STATUS_PANIC: i64 = -2;

const ABI_TLS_ONCE_SYM: &str = "__fol_abi_tls_once";
const ABI_TLS_KEY_SYM: &str = "__fol_abi_tls_key";
const ABI_GLOBALS_ONCE_SYM: &str = "__fol_abi_globals_once";
const ABI_INIT_KEY_SYM: &str = "__fol_abi_init_key";
const ABI_ATTEMPT_ENTER_SYM: &str = "__fol_abi_attempt_enter";
const ABI_ATTEMPT_ABORT_SYM: &str = "__fol_abi_attempt_abort";
const ABI_ATTEMPT_SYM: &str = "__fol_abi_attempt";
pub const ABI_TRAP_OR_ABORT_SYM: &str = "__fol_abi_trap_or_abort";

pub fn emit_abi_exports(
    ctx: &mut ModuleContext<'_>,
    session: &BackendSession,
    config: &BackendConfig,
    has_globals_init: bool,
) -> BackendResult<BTreeSet<String>> {
    let Some(export_set) = &config.abi_exports else {
        return Ok(BTreeSet::new());
    };
    let artifact_name = config
        .artifact_plan
        .as_ref()
        .map(|p| p.name.as_str())
        .unwrap_or_else(|| ctx.workspace.entry_identity().display_name.as_str());
    let surface = crate::abi::surface::resolve_surface(
        session,
        artifact_name,
        export_set.major,
        export_set.minor,
        &export_set.exports,
        config.machine_target.clone(),
    )?;

    if ctx.abi_trap_containment {
        emit_abi_containment_runtime(ctx);
    }
    if has_globals_init {
        ctx.bss.data.push(DataItem::Align(8));
        ctx.bss.data.push(DataItem::Label {
            name: ABI_GLOBALS_ONCE_SYM.to_string(),
            export: false,
        });
        ctx.bss.data.push(DataItem::Zero(8));
    }

    let table = &surface.interface.types;
    let mut public_symbols = BTreeSet::new();
    for (export_idx, routine) in surface.interface.facing(AbiFacing::Export).enumerate() {
        let (_, fol_routine) = crate::abi::surface::find_exported_routine_in_workspace(
            ctx.workspace,
            &routine.fol_path,
        )
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("C ABI export '{}' routine not found", routine.fol_path),
            )
        })?;
        let fol_rid = fol_routine.id;
        let thunk_sym = format!("__fol_abi_thunk_{export_idx}");
        let (wrapper_fn, thunk_fn) =
            emit_export_wrapper_pair(ctx, table, routine, fol_rid, thunk_sym, has_globals_init)?;
        ctx.text.functions.push(thunk_fn);
        ctx.text.functions.push(wrapper_fn);
        public_symbols.insert(routine.symbol.clone());
    }

    Ok(public_symbols)
}

fn emit_abi_containment_runtime(ctx: &mut ModuleContext<'_>) {
    ctx.bss.data.push(DataItem::Align(8));
    ctx.bss.data.push(DataItem::Label {
        name: ABI_TLS_ONCE_SYM.to_string(),
        export: false,
    });
    ctx.bss.data.push(DataItem::Zero(8));

    ctx.bss.data.push(DataItem::Align(8));
    ctx.bss.data.push(DataItem::Label {
        name: ABI_TLS_KEY_SYM.to_string(),
        export: false,
    });
    ctx.bss.data.push(DataItem::Zero(8));

    ctx.text.functions.push(emit_init_key_fn());
    ctx.text.functions.push(emit_attempt_enter_fn());
    ctx.text.functions.push(emit_attempt_abort_fn());
    ctx.text.functions.push(emit_attempt_fn());
    ctx.text.functions.push(emit_trap_or_abort_fn());
}

fn emit_init_key_fn() -> Function {
    let mut b = FnBuilder::new(ABI_INIT_KEY_SYM);
    b.emit_prologue(0);
    b.lea_sym(RDI, ABI_TLS_KEY_SYM);
    b.mov_ri(RSI, 0);
    b.call_sym("pthread_key_create");
    b.emit_epilogue(0);
    make_asma_function(ABI_INIT_KEY_SYM.to_string(), false, b.items)
}

fn emit_attempt_enter_fn() -> Function {
    let mut b = FnBuilder::new(ABI_ATTEMPT_ENTER_SYM);
    let saved = [
        (RBX, 0i64),
        (RBP, 8),
        (R12, 16),
        (R13, 24),
        (R14, 32),
        (R15, 40),
        (RSP, 48),
    ];
    for (reg, off) in saved {
        b.store_gpr_to_mem(RDI, off, reg, 8);
    }
    b.emit_sub_rsp(8);
    b.mov_rr(RDI, RDX);
    b.call_reg(RSI);
    b.emit_add_rsp(8);
    b.mov_ri(RAX, 1);
    b.emit0("ret");
    make_asma_function(ABI_ATTEMPT_ENTER_SYM.to_string(), false, b.items)
}

fn emit_attempt_abort_fn() -> Function {
    let mut b = FnBuilder::new(ABI_ATTEMPT_ABORT_SYM);
    let restored = [
        (RBX, 0i64),
        (RBP, 8),
        (R12, 16),
        (R13, 24),
        (R14, 32),
        (R15, 40),
        (RSP, 48),
    ];
    for (reg, off) in restored {
        b.emit2(
            "mov",
            Operand::Reg(reg64(reg)),
            Operand::Mem(mem_base(RDI, off, Some(64))),
        );
    }
    b.mov_ri(RAX, 0);
    b.emit0("ret");
    make_asma_function(ABI_ATTEMPT_ABORT_SYM.to_string(), false, b.items)
}

fn emit_attempt_fn() -> Function {
    let mut b = FnBuilder::new(ABI_ATTEMPT_SYM);
    // Node at [rbp - 96..rbp - 32]: 7 saved regs (0..56) + prev_node pointer at +56.
    const NODE_OFF: i64 = -96;
    const PREV_OFF: i64 = NODE_OFF + 56;
    b.emit_prologue(96);
    b.mov_rr(RBX, RDI);
    b.mov_rr(R12, RSI);

    b.lea_sym(RDI, ABI_TLS_ONCE_SYM);
    b.lea_sym(RSI, ABI_INIT_KEY_SYM);
    b.call_sym("pthread_once");

    b.lea_sym(RAX, ABI_TLS_KEY_SYM);
    b.emit2(
        "mov",
        Operand::Reg(reg32(RDI)),
        Operand::Mem(mem_base(RAX, 0, Some(32))),
    );
    b.call_sym("pthread_getspecific");
    b.store_gpr_to_mem(RBP, PREV_OFF, RAX, 8);

    b.lea_sym(RAX, ABI_TLS_KEY_SYM);
    b.emit2(
        "mov",
        Operand::Reg(reg32(RDI)),
        Operand::Mem(mem_base(RAX, 0, Some(32))),
    );
    b.lea_rbp(RSI, NODE_OFF);
    b.call_sym("pthread_setspecific");

    b.lea_rbp(RDI, NODE_OFF);
    b.mov_rr(RSI, RBX);
    b.mov_rr(RDX, R12);
    b.call_sym(ABI_ATTEMPT_ENTER_SYM);
    b.mov_rr(RBX, RAX);

    b.lea_sym(RAX, ABI_TLS_KEY_SYM);
    b.emit2(
        "mov",
        Operand::Reg(reg32(RDI)),
        Operand::Mem(mem_base(RAX, 0, Some(32))),
    );
    b.emit2(
        "mov",
        Operand::Reg(reg64(RSI)),
        Operand::Mem(mem_rbp(PREV_OFF, Some(64))),
    );
    b.call_sym("pthread_setspecific");

    b.mov_rr(RAX, RBX);
    b.emit_epilogue(96);
    make_asma_function(ABI_ATTEMPT_SYM.to_string(), false, b.items)
}

fn emit_trap_or_abort_fn() -> Function {
    let mut b = FnBuilder::new(ABI_TRAP_OR_ABORT_SYM);
    let no_attempt_lbl = b.fresh_label("no_attempt");
    b.emit_prologue(0);

    b.lea_sym(RDI, ABI_TLS_ONCE_SYM);
    b.lea_sym(RSI, ABI_INIT_KEY_SYM);
    b.call_sym("pthread_once");

    b.lea_sym(RAX, ABI_TLS_KEY_SYM);
    b.emit2(
        "mov",
        Operand::Reg(reg32(RDI)),
        Operand::Mem(mem_base(RAX, 0, Some(32))),
    );
    b.call_sym("pthread_getspecific");
    b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
    b.jcc_label("jz", no_attempt_lbl.clone());
    b.mov_rr(RDI, RAX);
    b.call_sym(ABI_ATTEMPT_ABORT_SYM);

    b.label(no_attempt_lbl);
    b.call_sym("abort");
    b.emit0("ud2");
    b.emit_epilogue(0);
    make_asma_function(ABI_TRAP_OR_ABORT_SYM.to_string(), false, b.items)
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CRegKind {
    Gpr(u8),
    Xmm(u8),
}

#[derive(Debug, Clone)]
enum CParamLoc {
    Empty,
    Regs(Vec<CRegKind>),
    Stack(i64),
}

struct EntryCInfo {
    size: u64,
    align: u64,
    tag_width: IntWidth,
    tag_bytes: u64,
    payload_offset: u64,
    has_payload: bool,
}

fn abi_entry_info(table: &AbiTypeTable, id: AbiTypeId) -> BackendResult<EntryCInfo> {
    let Some(AbiType::Entry { tag, variants, .. }) = table.get(id) else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            "expected ABI entry type",
        ));
    };
    let tag_bytes = u64::from(tag.bits().ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            "ABI entry tag width is unsized",
        )
    })?) / 8;
    let mut has_payload = false;
    let mut max_p_size = 0u64;
    let mut max_p_align = 1u64;
    for variant in variants {
        if let Some(payload_id) = variant.payload {
            has_payload = true;
            let (ps, pa) = abi_type_size_align(table, payload_id)?;
            max_p_size = max_p_size.max(ps);
            max_p_align = max_p_align.max(pa);
        }
    }
    if !has_payload {
        Ok(EntryCInfo {
            size: tag_bytes,
            align: tag_bytes,
            tag_width: *tag,
            tag_bytes,
            payload_offset: tag_bytes,
            has_payload: false,
        })
    } else {
        let union_size = align_up(max_p_size, max_p_align);
        let payload_offset = align_up(tag_bytes, max_p_align);
        let struct_align = tag_bytes.max(max_p_align);
        let size = align_up(payload_offset + union_size, struct_align);
        Ok(EntryCInfo {
            size,
            align: struct_align,
            tag_width: *tag,
            tag_bytes,
            payload_offset,
            has_payload: true,
        })
    }
}

fn abi_type_size_align(table: &AbiTypeTable, id: AbiTypeId) -> BackendResult<(u64, u64)> {
    match table.get(id) {
        Some(AbiType::Void) => Ok((0, 1)),
        Some(AbiType::BorrowedString) => Ok((16, 8)),
        Some(AbiType::Entry { .. }) => {
            let info = abi_entry_info(table, id)?;
            Ok((info.size, info.align))
        }
        Some(_) => fol_abi::size_and_align(table, id)
            .map_err(|e| BackendError::new(BackendErrorKind::InvalidInput, e.to_string())),
        None => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            "missing ABI type in table",
        )),
    }
}

fn classify_abi_type_eightbytes(
    table: &AbiTypeTable,
    id: AbiTypeId,
    base_off: u64,
    classes: &mut [EightbyteClass; 2],
) -> BackendResult<()> {
    match table.get(id) {
        Some(AbiType::Scalar(AbiScalar::Float(_))) => {
            let idx = (base_off / 8) as usize;
            classes[idx] = merge_eightbyte(classes[idx], EightbyteClass::Sse);
            Ok(())
        }
        Some(AbiType::Scalar(_)) => {
            let idx = (base_off / 8) as usize;
            classes[idx] = merge_eightbyte(classes[idx], EightbyteClass::Integer);
            Ok(())
        }
        Some(AbiType::BorrowedString) => {
            let i0 = (base_off / 8) as usize;
            let i1 = ((base_off + 8) / 8) as usize;
            classes[i0] = merge_eightbyte(classes[i0], EightbyteClass::Integer);
            classes[i1] = merge_eightbyte(classes[i1], EightbyteClass::Integer);
            Ok(())
        }
        Some(AbiType::Record { fields, .. }) => {
            let rec = fol_abi::record_layout(table, id)
                .map_err(|e| BackendError::new(BackendErrorKind::InvalidInput, e.to_string()))?;
            for (field, placement) in fields.iter().zip(rec.fields.iter()) {
                classify_abi_type_eightbytes(
                    table,
                    field.type_id,
                    base_off + placement.offset,
                    classes,
                )?;
            }
            Ok(())
        }
        Some(AbiType::Entry { variants, .. }) => {
            let info = abi_entry_info(table, id)?;
            let tag_idx = (base_off / 8) as usize;
            classes[tag_idx] = merge_eightbyte(classes[tag_idx], EightbyteClass::Integer);
            if info.has_payload {
                for variant in variants {
                    if let Some(payload_id) = variant.payload {
                        classify_abi_type_eightbytes(
                            table,
                            payload_id,
                            base_off + info.payload_offset,
                            classes,
                        )?;
                    }
                }
            }
            Ok(())
        }
        Some(AbiType::Void) => Ok(()),
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported C ABI parameter classification for {other:?}"),
        )),
    }
}

struct SysVArgAllocator {
    next_gpr: u8,
    next_xmm: u8,
    next_stack_off: i64,
}

impl SysVArgAllocator {
    fn new() -> Self {
        Self {
            next_gpr: 0,
            next_xmm: 0,
            next_stack_off: 16,
        }
    }

    fn alloc_ptr(&mut self) -> CParamLoc {
        if self.next_gpr < 6 {
            let r = self.next_gpr;
            self.next_gpr += 1;
            CParamLoc::Regs(vec![CRegKind::Gpr(r)])
        } else {
            let off = self.next_stack_off;
            self.next_stack_off += 8;
            CParamLoc::Stack(off)
        }
    }

    fn alloc_type(&mut self, table: &AbiTypeTable, id: AbiTypeId) -> BackendResult<CParamLoc> {
        let (size, align) = abi_type_size_align(table, id)?;
        if size == 0 {
            return Ok(CParamLoc::Empty);
        }
        if size > 16 {
            self.next_stack_off = align_up(self.next_stack_off as u64, align.max(8)) as i64;
            let off = self.next_stack_off;
            self.next_stack_off += align_up(size, 8) as i64;
            return Ok(CParamLoc::Stack(off));
        }
        let mut classes = [EightbyteClass::NoClass; 2];
        classify_abi_type_eightbytes(table, id, 0, &mut classes)?;
        let n_eb = if size > 8 { 2 } else { 1 };
        let mut need_gpr = 0u8;
        let mut need_xmm = 0u8;
        let mut mem = false;
        for &c in &classes[..n_eb] {
            match c {
                EightbyteClass::Integer => need_gpr += 1,
                EightbyteClass::Sse => need_xmm += 1,
                EightbyteClass::Memory => mem = true,
                EightbyteClass::NoClass => {}
            }
        }
        if !mem && self.next_gpr + need_gpr <= 6 && self.next_xmm + need_xmm <= 8 {
            let mut regs = Vec::with_capacity(n_eb);
            for &c in &classes[..n_eb] {
                match c {
                    EightbyteClass::Integer => {
                        regs.push(CRegKind::Gpr(self.next_gpr));
                        self.next_gpr += 1;
                    }
                    EightbyteClass::Sse => {
                        regs.push(CRegKind::Xmm(self.next_xmm));
                        self.next_xmm += 1;
                    }
                    EightbyteClass::NoClass | EightbyteClass::Memory => {}
                }
            }
            Ok(CParamLoc::Regs(regs))
        } else {
            self.next_stack_off = align_up(self.next_stack_off as u64, align.max(8)) as i64;
            let off = self.next_stack_off;
            self.next_stack_off += align_up(size, 8) as i64;
            Ok(CParamLoc::Stack(off))
        }
    }
}

struct CallCtxLayout {
    size: u64,
    align: u64,
    param_offsets: Vec<u64>,
    ret_offset: Option<u64>,
}

fn compute_call_ctx_layout(fol_abi: &RoutineAbi) -> BackendResult<CallCtxLayout> {
    let mut offset = 0u64;
    let mut max_align = 8u64;
    let mut param_offsets = Vec::with_capacity(fol_abi.params.len());
    for param in &fol_abi.params {
        let align = param.layout.align.max(1);
        offset = checked_align_up(offset, align).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "ABI call context overflow")
        })?;
        max_align = max_align.max(align);
        param_offsets.push(offset);
        offset = offset.checked_add(param.layout.size).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "ABI call context overflow")
        })?;
    }
    let ret_offset = if fol_abi.return_loc != ReturnLoc::Void {
        let ret_layout = fol_abi.return_layout;
        let align = ret_layout.align.max(1);
        offset = checked_align_up(offset, align).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "ABI call context overflow")
        })?;
        max_align = max_align.max(align);
        let roff = offset;
        offset = offset.checked_add(ret_layout.size).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "ABI call context overflow")
        })?;
        Some(roff)
    } else {
        None
    };
    let size = checked_align_up(offset.max(1), max_align).ok_or_else(|| {
        BackendError::new(BackendErrorKind::InvalidInput, "ABI call context overflow")
    })?;
    Ok(CallCtxLayout {
        size,
        align: max_align,
        param_offsets,
        ret_offset,
    })
}

fn alloc_frame_slot(cursor: &mut u64, size: u64, align: u64) -> BackendResult<i64> {
    let align = align.max(1);
    let raw = cursor.checked_add(size.max(1)).ok_or_else(|| {
        BackendError::new(BackendErrorKind::InvalidInput, "wrapper frame overflow")
    })?;
    let end = checked_align_up(raw, align).ok_or_else(|| {
        BackendError::new(BackendErrorKind::InvalidInput, "wrapper frame overflow")
    })?;
    *cursor = end;
    Ok(-(end as i64))
}

fn emit_export_wrapper_pair(
    ctx: &mut ModuleContext<'_>,
    table: &AbiTypeTable,
    routine: &ForeignRoutine,
    fol_rid: LoweredRoutineId,
    thunk_sym: String,
    has_globals_init: bool,
) -> BackendResult<(Function, Function)> {
    let fol_routine = ctx.routine(fol_rid)?;
    let fol_abi = ctx.layout.routine_abi(fol_routine)?;
    let fol_sym = ctx.routine_symbol(fol_rid)?;
    let sig_id = fol_routine.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("exported routine '{}' missing signature", fol_routine.name),
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let fol_sig: LoweredRoutineType = match ctx.workspace.type_table().get(resolved_sig) {
        Some(LoweredType::Routine(sig)) => sig.clone(),
        _ => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "exported routine signature is not a routine type",
            ));
        }
    };

    let call_ctx = compute_call_ctx_layout(&fol_abi)?;
    let thunk_fn = emit_inner_call_thunk(&thunk_sym, &fol_sym, &fol_abi, &call_ctx);

    let mut alloc = SysVArgAllocator::new();
    let mut c_param_locs = Vec::with_capacity(routine.parameters.len());
    for param in &routine.parameters {
        c_param_locs.push(alloc.alloc_type(table, param.type_id)?);
    }
    let has_result = !matches!(table.get(routine.result), Some(AbiType::Void));
    let out_result_loc = has_result.then(|| alloc.alloc_ptr());
    let out_error_loc =
        matches!(routine.error, AbiErrorContract::Recoverable { .. }).then(|| alloc.alloc_ptr());

    // Allocate stack slots inside wrapper frame (starting past saved RBX/R12 at [rbp - 16]).
    let mut cursor = 16u64;
    let mut c_param_rbp_offs: Vec<Option<i64>> = Vec::with_capacity(routine.parameters.len());
    for (param, loc) in routine.parameters.iter().zip(c_param_locs.iter()) {
        match loc {
            CParamLoc::Empty => c_param_rbp_offs.push(None),
            CParamLoc::Stack(disp) => c_param_rbp_offs.push(Some(*disp)),
            CParamLoc::Regs(regs) => {
                let (size, align) = abi_type_size_align(table, param.type_id)?;
                let slot_bytes = size.max((regs.len() as u64) * 8);
                let off = alloc_frame_slot(&mut cursor, slot_bytes, align.max(8))?;
                c_param_rbp_offs.push(Some(off));
            }
        }
    }
    let out_result_slot = match &out_result_loc {
        Some(CParamLoc::Stack(disp)) => Some(*disp),
        Some(CParamLoc::Regs(_)) => Some(alloc_frame_slot(&mut cursor, 8, 8)?),
        _ => None,
    };
    let out_error_slot = match &out_error_loc {
        Some(CParamLoc::Stack(disp)) => Some(*disp),
        Some(CParamLoc::Regs(_)) => Some(alloc_frame_slot(&mut cursor, 8, 8)?),
        _ => None,
    };
    let call_ctx_rbp_off = alloc_frame_slot(&mut cursor, call_ctx.size, call_ctx.align.max(8))?;
    let frame_size = align_up(cursor - 16, 16);

    let mut b = FnBuilder::new(routine.symbol.clone());
    let invalid_lbl = b.fresh_label("invalid");
    let panic_lbl = b.fresh_label("panic");

    b.emit_prologue(frame_size);

    // 1. Spill all register-passed C arguments before any call can clobber them.
    for (loc, slot_opt) in c_param_locs.iter().zip(c_param_rbp_offs.iter()) {
        let (CParamLoc::Regs(regs), Some(slot_off)) = (loc, *slot_opt) else {
            continue;
        };
        for (eb_idx, reg) in regs.iter().enumerate() {
            let disp = slot_off + (eb_idx as i64) * 8;
            match *reg {
                CRegKind::Gpr(gpr_idx) => {
                    b.store_gpr_to_mem(RBP, disp, SYSV_GPR_ARGS[gpr_idx as usize], 8);
                }
                CRegKind::Xmm(xmm_idx) => {
                    b.store_xmm_to_mem(RBP, disp, xmm_idx, 64);
                }
            }
        }
    }
    if let (Some(CParamLoc::Regs(regs)), Some(slot_off)) = (&out_result_loc, out_result_slot) {
        if let Some(CRegKind::Gpr(gpr_idx)) = regs.first() {
            b.store_gpr_to_mem(RBP, slot_off, SYSV_GPR_ARGS[*gpr_idx as usize], 8);
        }
    }
    if let (Some(CParamLoc::Regs(regs)), Some(slot_off)) = (&out_error_loc, out_error_slot) {
        if let Some(CRegKind::Gpr(gpr_idx)) = regs.first() {
            b.store_gpr_to_mem(RBP, slot_off, SYSV_GPR_ARGS[*gpr_idx as usize], 8);
        }
    }

    // 2. Validate required out pointers upfront (non-null and properly aligned).
    if let Some(slot_off) = out_result_slot {
        let (_, align) = abi_type_size_align(table, routine.result)?;
        emit_validate_out_ptr(&mut b, slot_off, align, &invalid_lbl);
    }
    if let (AbiErrorContract::Recoverable { error_type }, Some(slot_off)) =
        (&routine.error, out_error_slot)
    {
        let (_, align) = abi_type_size_align(table, *error_type)?;
        emit_validate_out_ptr(&mut b, slot_off, align, &invalid_lbl);
    }

    // 3a. Validate all inbound C parameters upfront with zero heap allocations.
    for (idx, param) in routine.parameters.iter().enumerate() {
        let Some(c_off) = c_param_rbp_offs[idx] else {
            continue;
        };
        b.lea_rbp(RBX, c_off);
        emit_inbound_validate(&mut b, table, param.type_id, &invalid_lbl)?;
    }

    // 3b. Convert validated inbound C parameters into CallCtx.
    for (idx, param) in routine.parameters.iter().enumerate() {
        let Some(c_off) = c_param_rbp_offs[idx] else {
            continue;
        };
        let fol_ty = fol_abi.params[idx].type_id;
        let fol_off = call_ctx_rbp_off + call_ctx.param_offsets[idx] as i64;
        b.lea_rbp(RBX, c_off);
        b.lea_rbp(R12, fol_off);
        emit_inbound_convert(ctx, &mut b, table, param.type_id, fol_ty)?;
    }

    // 4. Initialize library globals once if present.
    if has_globals_init {
        b.lea_sym(RDI, ABI_GLOBALS_ONCE_SYM);
        b.lea_sym(RSI, "__fol_init_globals");
        b.call_sym("pthread_once");
    }

    // 5. Execute the FOL routine under panic containment.
    b.lea_sym(RDI, thunk_sym);
    b.lea_rbp(RSI, call_ctx_rbp_off);
    let attempt_sym = if ctx.abi_trap_containment {
        ABI_ATTEMPT_SYM
    } else {
        "fol_rt_logic_attempt"
    };
    b.call_sym(attempt_sym);
    b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
    b.jcc_label("jz", panic_lbl.clone());

    // 6. Write outbound results and return the uniform status code.
    match &routine.error {
        AbiErrorContract::Infallible => {
            if let (Some(out_slot), Some(ret_off), Some(fol_ret_ty)) =
                (out_result_slot, call_ctx.ret_offset, fol_sig.return_type)
            {
                b.lea_rbp(RBX, call_ctx_rbp_off + ret_off as i64);
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R12)),
                    Operand::Mem(mem_rbp(out_slot, Some(64))),
                );
                emit_outbound_convert(ctx, &mut b, table, routine.result, fol_ret_ty)?;
            }
            b.mov_ri(RAX, STATUS_OK);
            b.jmp_label(b.epilogue_label.clone());
        }
        AbiErrorContract::Recoverable { error_type } => {
            let rec = fol_abi.recover_layout.as_ref().ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "recoverable export missing FOL recover layout",
                )
            })?;
            let ret_off = call_ctx.ret_offset.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "recoverable export missing CallCtx return slot",
                )
            })?;
            let fol_err_ty = fol_sig.error_type.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "recoverable export missing FOL error type",
                )
            })?;
            let report_lbl = b.fresh_label("report");
            b.emit2(
                "cmp",
                Operand::Mem(mem_rbp(call_ctx_rbp_off + ret_off as i64, Some(8))),
                Operand::Imm(0),
            );
            b.jcc_label("jne", report_lbl.clone());

            if let (Some(out_slot), Some(fol_ok_ty)) = (out_result_slot, fol_sig.return_type) {
                b.lea_rbp(
                    RBX,
                    call_ctx_rbp_off + ret_off as i64 + rec.payload_offset as i64,
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R12)),
                    Operand::Mem(mem_rbp(out_slot, Some(64))),
                );
                emit_outbound_convert(ctx, &mut b, table, routine.result, fol_ok_ty)?;
            }
            b.mov_ri(RAX, STATUS_OK);
            b.jmp_label(b.epilogue_label.clone());

            b.label(report_lbl);
            if let Some(err_slot) = out_error_slot {
                b.lea_rbp(
                    RBX,
                    call_ctx_rbp_off + ret_off as i64 + rec.payload_offset as i64,
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R12)),
                    Operand::Mem(mem_rbp(err_slot, Some(64))),
                );
                emit_outbound_convert(ctx, &mut b, table, *error_type, fol_err_ty)?;
            }
            b.mov_ri(RAX, STATUS_REPORT);
            b.jmp_label(b.epilogue_label.clone());
        }
    }

    b.label(invalid_lbl);
    b.mov_ri(RAX, STATUS_INVALID_ARGUMENT);
    b.jmp_label(b.epilogue_label.clone());

    b.label(panic_lbl);
    b.mov_ri(RAX, STATUS_PANIC);

    b.emit_epilogue(frame_size);
    let wrapper_fn = make_asma_function(routine.symbol.clone(), true, b.items);
    Ok((wrapper_fn, thunk_fn))
}

fn emit_validate_out_ptr(b: &mut FnBuilder, slot_off: i64, align: u64, invalid_lbl: &str) {
    b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rbp(slot_off, Some(64))),
    );
    b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
    b.jcc_label("jz", invalid_lbl);
    if align > 1 {
        b.mov_ri(RCX, (align - 1) as i64);
        b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
        b.jcc_label("jnz", invalid_lbl);
    }
}

fn emit_inner_call_thunk(
    thunk_sym: &str,
    fol_sym: &str,
    fol_abi: &RoutineAbi,
    call_ctx: &CallCtxLayout,
) -> Function {
    let mut b = FnBuilder::new(thunk_sym);
    b.emit_prologue(0);
    b.mov_rr(RBX, RDI);

    let out_stack = align_up(fol_abi.stack_arg_bytes, 16);
    if out_stack > 0 {
        b.emit_sub_rsp(out_stack);
    }

    // 1. Outgoing stack arguments.
    for (idx, param) in fol_abi.params.iter().enumerate() {
        let ParamLoc::StackArg(callee_rbp_off) = param.loc else {
            continue;
        };
        let rsp_off = callee_rbp_off - 16;
        let field_off = call_ctx.param_offsets[idx] as i64;
        if param.by_ptr {
            b.lea_base(RAX, RBX, field_off);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(rsp_off, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        } else if let ValueClass::Float { bits } = param.layout.class {
            b.load_xmm_from_mem(0, RBX, field_off, bits);
            b.store_xmm_to_mem(RSP, rsp_off, 0, bits);
        } else {
            b.load_from_mem(RAX, RBX, field_off, param.layout);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(rsp_off, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        }
    }

    // 2. Outgoing XMM arguments.
    for (idx, param) in fol_abi.params.iter().enumerate() {
        let ParamLoc::RegXmm(xmm_idx) = param.loc else {
            continue;
        };
        let field_off = call_ctx.param_offsets[idx] as i64;
        let bits = match param.layout.class {
            ValueClass::Float { bits } => bits,
            _ => 64,
        };
        b.load_xmm_from_mem(xmm_idx, RBX, field_off, bits);
    }

    // 3. Outgoing GPR arguments.
    for (idx, param) in fol_abi.params.iter().enumerate() {
        let ParamLoc::RegGpr(gpr_idx) = param.loc else {
            continue;
        };
        let reg = SYSV_GPR_ARGS[gpr_idx as usize];
        let field_off = call_ctx.param_offsets[idx] as i64;
        if param.by_ptr {
            b.lea_base(reg, RBX, field_off);
        } else {
            b.load_from_mem(reg, RBX, field_off, param.layout);
        }
    }

    if fol_abi.has_sret {
        if let Some(ret_off) = call_ctx.ret_offset {
            b.lea_base(RDI, RBX, ret_off as i64);
        }
    }

    b.call_sym(fol_sym);
    if out_stack > 0 {
        b.emit_add_rsp(out_stack);
    }

    if let Some(ret_off) = call_ctx.ret_offset {
        match fol_abi.return_loc {
            ReturnLoc::Void | ReturnLoc::Sret => {}
            ReturnLoc::GprRax => {
                b.store_gpr_to_mem(RBX, ret_off as i64, RAX, fol_abi.return_layout.size);
            }
            ReturnLoc::Xmm0 => {
                let bits = match fol_abi.return_layout.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                b.store_xmm_to_mem(RBX, ret_off as i64, 0, bits);
            }
        }
    }

    b.emit_epilogue(0);
    make_asma_function(thunk_sym.to_string(), false, b.items)
}

/// Validates C ABI bytes at `[RBX]` with zero heap allocations.
/// Preserves `RBX` and `RSP` across recursion and validation calls.
fn emit_inbound_validate(
    b: &mut FnBuilder,
    table: &AbiTypeTable,
    c_ty_id: AbiTypeId,
    invalid_lbl: &str,
) -> BackendResult<()> {
    match table.get(c_ty_id) {
        Some(AbiType::Scalar(AbiScalar::Int(_) | AbiScalar::Float(_)) | AbiType::Void) => Ok(()),
        Some(AbiType::Scalar(AbiScalar::Bool)) => {
            b.emit2(
                "movzx",
                Operand::Reg(reg32(RAX)),
                Operand::Mem(mem_base(RBX, 0, Some(8))),
            );
            b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(1));
            b.jcc_label("ja", invalid_lbl);
            Ok(())
        }
        Some(AbiType::Scalar(AbiScalar::Char)) => {
            b.emit2(
                "mov",
                Operand::Reg(reg32(RAX)),
                Operand::Mem(mem_base(RBX, 0, Some(32))),
            );
            b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(0x10_FFFF));
            b.jcc_label("ja", invalid_lbl);
            b.mov_rr(RCX, RAX);
            b.emit2("sub", Operand::Reg(reg32(RCX)), Operand::Imm(0xD800));
            b.emit2("cmp", Operand::Reg(reg32(RCX)), Operand::Imm(0x0800));
            b.jcc_label("jb", invalid_lbl);
            Ok(())
        }
        Some(AbiType::BorrowedString) => {
            let ok_lbl = b.fresh_label("str_val_ok");
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RBX, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(RBX, 8, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RSI)));
            b.jcc_label("jz", ok_lbl.clone());
            b.jcc_label("js", invalid_lbl);
            b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
            b.jcc_label("jz", invalid_lbl);
            b.call_sym("fol_rt_str_valid_utf8");
            b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
            b.jcc_label("jz", invalid_lbl);
            b.label(ok_lbl);
            Ok(())
        }
        Some(AbiType::Record { fields, .. }) => {
            let c_rec = fol_abi::record_layout(table, c_ty_id)
                .map_err(|e| BackendError::new(BackendErrorKind::InvalidInput, e.to_string()))?;
            for (c_field, c_place) in fields.iter().zip(c_rec.fields.iter()) {
                if c_place.offset != 0 {
                    b.emit2(
                        "add",
                        Operand::Reg(reg64(RBX)),
                        Operand::Imm(c_place.offset as i64),
                    );
                }
                emit_inbound_validate(b, table, c_field.type_id, invalid_lbl)?;
                if c_place.offset != 0 {
                    b.emit2(
                        "sub",
                        Operand::Reg(reg64(RBX)),
                        Operand::Imm(c_place.offset as i64),
                    );
                }
            }
            Ok(())
        }
        Some(AbiType::Entry { variants, .. }) => {
            let c_info = abi_entry_info(table, c_ty_id)?;
            emit_load_c_tag(b, RBX, c_info.tag_width)?;
            let done_lbl = b.fresh_label("ent_val_done");
            let mut var_labels = Vec::with_capacity(variants.len());
            for variant in variants {
                let lbl = b.fresh_label("ent_val_var");
                b.mov_ri(RCX, variant.discriminant);
                b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.jcc_label("je", lbl.clone());
                var_labels.push(lbl);
            }
            b.jmp_label(invalid_lbl);

            for (variant, lbl) in variants.iter().zip(var_labels.into_iter()) {
                b.label(lbl);
                if let Some(c_payload_ty) = variant.payload {
                    if c_info.payload_offset != 0 {
                        b.emit2(
                            "add",
                            Operand::Reg(reg64(RBX)),
                            Operand::Imm(c_info.payload_offset as i64),
                        );
                    }
                    emit_inbound_validate(b, table, c_payload_ty, invalid_lbl)?;
                    if c_info.payload_offset != 0 {
                        b.emit2(
                            "sub",
                            Operand::Reg(reg64(RBX)),
                            Operand::Imm(c_info.payload_offset as i64),
                        );
                    }
                }
                b.jmp_label(done_lbl.clone());
            }
            b.label(done_lbl);
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported inbound C ABI validation for {other:?}"),
        )),
    }
}

/// Converts already-validated C ABI bytes at `[RBX]` into FOL representation at `[R12]`.
/// Preserves `RBX`, `R12`, and `RSP` across recursion and external calls.
fn emit_inbound_convert(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    table: &AbiTypeTable,
    c_ty_id: AbiTypeId,
    fol_ty_id: LoweredTypeId,
) -> BackendResult<()> {
    match table.get(c_ty_id) {
        Some(AbiType::Scalar(AbiScalar::Int(width))) => {
            let bytes = u64::from(width.bits().ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "unsized ABI int width")
            })?) / 8;
            b.emit_copy_bytes(R12, RBX, bytes);
            Ok(())
        }
        Some(AbiType::Scalar(AbiScalar::Float(width))) => {
            let bytes = match width {
                fol_types::FloatWidth::F32 => 4,
                _ => 8,
            };
            b.emit_copy_bytes(R12, RBX, bytes);
            Ok(())
        }
        Some(AbiType::Scalar(AbiScalar::Bool)) => {
            b.emit_copy_bytes(R12, RBX, 1);
            Ok(())
        }
        Some(AbiType::Scalar(AbiScalar::Char)) => {
            b.emit_copy_bytes(R12, RBX, 4);
            Ok(())
        }
        Some(AbiType::BorrowedString) => {
            let empty_lbl = b.fresh_label("str_empty");
            let done_lbl = b.fresh_label("str_done");
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(RBX, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(RBX, 8, Some(64))),
            );
            b.emit2("test", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RSI)));
            b.jcc_label("jz", empty_lbl.clone());
            b.mov_ri(RDX, 0);
            b.mov_ri(RCX, 0);
            b.mov_rr(R8, R12);
            b.call_sym("fol_rt_str_concat");
            b.jmp_label(done_lbl.clone());

            b.label(empty_lbl);
            let empty_sym = ctx.intern_str(b"");
            b.lea_sym(RAX, empty_sym);
            b.store_gpr_to_mem(R12, 0, RAX, 8);
            b.mov_ri(RAX, 0);
            b.store_gpr_to_mem(R12, 8, RAX, 8);
            b.label(done_lbl);
            Ok(())
        }
        Some(AbiType::Record { fields, .. }) => {
            let c_rec = fol_abi::record_layout(table, c_ty_id)
                .map_err(|e| BackendError::new(BackendErrorKind::InvalidInput, e.to_string()))?;
            let fol_rec = ctx.layout.record_layout(fol_ty_id)?;
            b.emit_zero_bytes(R12, fol_rec.size);
            for (c_field, c_place) in fields.iter().zip(c_rec.fields.iter()) {
                let fol_field = fol_rec.field(&c_field.name).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("FOL record missing field '{}'", c_field.name),
                    )
                })?;
                if c_place.offset != 0 {
                    b.emit2(
                        "add",
                        Operand::Reg(reg64(RBX)),
                        Operand::Imm(c_place.offset as i64),
                    );
                }
                if fol_field.offset != 0 {
                    b.emit2(
                        "add",
                        Operand::Reg(reg64(R12)),
                        Operand::Imm(fol_field.offset as i64),
                    );
                }
                emit_inbound_convert(ctx, b, table, c_field.type_id, fol_field.type_id)?;
                if c_place.offset != 0 {
                    b.emit2(
                        "sub",
                        Operand::Reg(reg64(RBX)),
                        Operand::Imm(c_place.offset as i64),
                    );
                }
                if fol_field.offset != 0 {
                    b.emit2(
                        "sub",
                        Operand::Reg(reg64(R12)),
                        Operand::Imm(fol_field.offset as i64),
                    );
                }
            }
            Ok(())
        }
        Some(AbiType::Entry { variants, .. }) => {
            let c_info = abi_entry_info(table, c_ty_id)?;
            let fol_entry = ctx.layout.entry_layout(fol_ty_id)?;
            b.emit_zero_bytes(R12, fol_entry.size);
            emit_load_c_tag(b, RBX, c_info.tag_width)?;
            let done_lbl = b.fresh_label("ent_in_done");
            let mut var_labels = Vec::with_capacity(variants.len());
            for variant in variants {
                let lbl = b.fresh_label("ent_in_var");
                b.mov_ri(RCX, variant.discriminant);
                b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.jcc_label("je", lbl.clone());
                var_labels.push(lbl);
            }
            b.jmp_label(done_lbl.clone());

            for (variant, lbl) in variants.iter().zip(var_labels.into_iter()) {
                b.label(lbl);
                b.mov_ri(RAX, variant.discriminant);
                b.store_gpr_to_mem(R12, fol_entry.tag_offset as i64, RAX, 8);
                if let Some(c_payload_ty) = variant.payload {
                    let fol_var = fol_entry.variant(&variant.name).ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("FOL entry missing variant '{}'", variant.name),
                        )
                    })?;
                    let fol_payload_ty = fol_var.payload_type.ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("FOL entry variant '{}' missing payload type", variant.name),
                        )
                    })?;
                    if c_info.payload_offset != 0 {
                        b.emit2(
                            "add",
                            Operand::Reg(reg64(RBX)),
                            Operand::Imm(c_info.payload_offset as i64),
                        );
                    }
                    if fol_var.payload_offset != 0 {
                        b.emit2(
                            "add",
                            Operand::Reg(reg64(R12)),
                            Operand::Imm(fol_var.payload_offset as i64),
                        );
                    }
                    emit_inbound_convert(ctx, b, table, c_payload_ty, fol_payload_ty)?;
                    if c_info.payload_offset != 0 {
                        b.emit2(
                            "sub",
                            Operand::Reg(reg64(RBX)),
                            Operand::Imm(c_info.payload_offset as i64),
                        );
                    }
                    if fol_var.payload_offset != 0 {
                        b.emit2(
                            "sub",
                            Operand::Reg(reg64(R12)),
                            Operand::Imm(fol_var.payload_offset as i64),
                        );
                    }
                }
                b.jmp_label(done_lbl.clone());
            }
            b.label(done_lbl);
            Ok(())
        }
        Some(AbiType::Void) => Ok(()),
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported inbound C ABI conversion for {other:?}"),
        )),
    }
}

/// Converts FOL representation at `[RBX]` into C ABI representation at `[R12]`.
/// Preserves `RBX` and `R12`.
fn emit_outbound_convert(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    table: &AbiTypeTable,
    c_ty_id: AbiTypeId,
    fol_ty_id: LoweredTypeId,
) -> BackendResult<()> {
    match table.get(c_ty_id) {
        Some(AbiType::Scalar(AbiScalar::Int(width))) => {
            let bytes = u64::from(width.bits().ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "unsized ABI int width")
            })?) / 8;
            b.emit_copy_bytes(R12, RBX, bytes);
            Ok(())
        }
        Some(AbiType::Scalar(AbiScalar::Float(width))) => {
            let bytes = match width {
                fol_types::FloatWidth::F32 => 4,
                _ => 8,
            };
            b.emit_copy_bytes(R12, RBX, bytes);
            Ok(())
        }
        Some(AbiType::Scalar(AbiScalar::Bool)) => {
            b.emit2(
                "cmp",
                Operand::Mem(mem_base(RBX, 0, Some(8))),
                Operand::Imm(0),
            );
            b.emit1("setne", Operand::Reg(reg8(RAX)));
            b.store_gpr_to_mem(R12, 0, RAX, 1);
            Ok(())
        }
        Some(AbiType::Scalar(AbiScalar::Char)) => {
            b.emit_copy_bytes(R12, RBX, 4);
            Ok(())
        }
        Some(AbiType::Record { fields, .. }) => {
            let c_rec = fol_abi::record_layout(table, c_ty_id)
                .map_err(|e| BackendError::new(BackendErrorKind::InvalidInput, e.to_string()))?;
            let fol_rec = ctx.layout.record_layout(fol_ty_id)?;
            b.emit_zero_bytes(R12, c_rec.size);
            for (c_field, c_place) in fields.iter().zip(c_rec.fields.iter()) {
                let fol_field = fol_rec.field(&c_field.name).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("FOL record missing field '{}'", c_field.name),
                    )
                })?;
                if fol_field.offset != 0 {
                    b.emit2(
                        "add",
                        Operand::Reg(reg64(RBX)),
                        Operand::Imm(fol_field.offset as i64),
                    );
                }
                if c_place.offset != 0 {
                    b.emit2(
                        "add",
                        Operand::Reg(reg64(R12)),
                        Operand::Imm(c_place.offset as i64),
                    );
                }
                emit_outbound_convert(ctx, b, table, c_field.type_id, fol_field.type_id)?;
                if fol_field.offset != 0 {
                    b.emit2(
                        "sub",
                        Operand::Reg(reg64(RBX)),
                        Operand::Imm(fol_field.offset as i64),
                    );
                }
                if c_place.offset != 0 {
                    b.emit2(
                        "sub",
                        Operand::Reg(reg64(R12)),
                        Operand::Imm(c_place.offset as i64),
                    );
                }
            }
            Ok(())
        }
        Some(AbiType::Entry { variants, .. }) => {
            let c_info = abi_entry_info(table, c_ty_id)?;
            let fol_entry = ctx.layout.entry_layout(fol_ty_id)?;
            b.emit_zero_bytes(R12, c_info.size);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RBX, fol_entry.tag_offset as i64, Some(64))),
            );
            b.store_gpr_to_mem(R12, 0, RAX, c_info.tag_bytes);
            if c_info.has_payload {
                let done_lbl = b.fresh_label("ent_out_done");
                let mut payload_arms = Vec::new();
                for variant in variants {
                    if let Some(c_payload_ty) = variant.payload {
                        let lbl = b.fresh_label("ent_out_var");
                        b.mov_ri(RCX, variant.discriminant);
                        b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                        b.jcc_label("je", lbl.clone());
                        payload_arms.push((variant, c_payload_ty, lbl));
                    }
                }
                b.jmp_label(done_lbl.clone());
                for (variant, c_payload_ty, lbl) in payload_arms {
                    b.label(lbl);
                    let fol_var = fol_entry.variant(&variant.name).ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("FOL entry missing variant '{}'", variant.name),
                        )
                    })?;
                    let fol_payload_ty = fol_var.payload_type.ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("FOL entry variant '{}' missing payload type", variant.name),
                        )
                    })?;
                    if fol_var.payload_offset != 0 {
                        b.emit2(
                            "add",
                            Operand::Reg(reg64(RBX)),
                            Operand::Imm(fol_var.payload_offset as i64),
                        );
                    }
                    if c_info.payload_offset != 0 {
                        b.emit2(
                            "add",
                            Operand::Reg(reg64(R12)),
                            Operand::Imm(c_info.payload_offset as i64),
                        );
                    }
                    emit_outbound_convert(ctx, b, table, c_payload_ty, fol_payload_ty)?;
                    if fol_var.payload_offset != 0 {
                        b.emit2(
                            "sub",
                            Operand::Reg(reg64(RBX)),
                            Operand::Imm(fol_var.payload_offset as i64),
                        );
                    }
                    if c_info.payload_offset != 0 {
                        b.emit2(
                            "sub",
                            Operand::Reg(reg64(R12)),
                            Operand::Imm(c_info.payload_offset as i64),
                        );
                    }
                    b.jmp_label(done_lbl.clone());
                }
                b.label(done_lbl);
            }
            Ok(())
        }
        Some(AbiType::Void) => Ok(()),
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported outbound C ABI conversion for {other:?}"),
        )),
    }
}

fn emit_load_c_tag(b: &mut FnBuilder, base_reg: u8, width: IntWidth) -> BackendResult<()> {
    let bits = width.bits().ok_or_else(|| {
        BackendError::new(BackendErrorKind::InvalidInput, "unsized ABI tag width")
    })?;
    let layout = TypeLayout {
        size: u64::from(bits) / 8,
        align: u64::from(bits) / 8,
        class: ValueClass::Int {
            bits,
            signed: width.is_signed(),
        },
    };
    b.load_from_mem(RAX, base_reg, 0, layout);
    Ok(())
}
