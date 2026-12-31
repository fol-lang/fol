//! Direct x86_64 C ABI export wrapper emission and self-contained panic containment.

use super::abi_buffer::{
    element_type, emit_copy_slice, emit_end_loans, emit_give_owned, emit_lend_slice,
    emit_release_routine, emit_require_lengths, emit_same_array, emit_validate_array,
    emit_validate_lent, emit_validate_slice, owned_domain, require_same_layout, CallerBuffer,
    LentValue, WriteBack,
};
use super::emit::{
    mem_base, mem_rbp, mem_rsp, reg32, reg64, reg8, FnBuilder, R10, R11, R12, R13, R14, R15, R8,
    RAX, RBP, RBX, RCX, RDI, RDX, RSI, RSP, SYSV_GPR_ARGS,
};
use super::foreign_import::emit_abort;
use super::instr::type_needs_drop;
use super::{make_asma_function, ModuleContext};
use crate::direct::layout::{
    align_up, checked_align_up, ParamLoc, ReturnLoc, RoutineAbi, TypeLayout, ValueClass,
};
use crate::direct::translate::boundary::{CPart, CShape, CValue};
use crate::{BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession};
use asma::ir::{DataItem, Function, Operand};
use fol_abi::{
    AbiDirection, AbiErrorContract, AbiFacing, AbiMutability, AbiResultPlace, AbiScalar, AbiType,
    AbiTypeId, AbiTypeTable, ForeignRoutine,
};
use fol_lower::{LoweredRoutineId, LoweredRoutineType, LoweredType, LoweredTypeId};
use fol_types::IntWidth;
use std::collections::BTreeSet;

pub(super) const STATUS_OK: i64 = 0;
const STATUS_REPORT: i64 = 1;
pub(super) const STATUS_INVALID_ARGUMENT: i64 = -1;
const STATUS_PANIC: i64 = -2;
const STATUS_INTERNAL: i64 = -3;
const STATUS_BUFFER_TOO_SMALL: i64 = -4;

pub(super) fn abi_handle_domain_id(artifact_name: &str, domain: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in artifact_name
        .as_bytes()
        .iter()
        .chain(b"::".iter())
        .chain(domain.as_bytes().iter())
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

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
        export_set,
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
        let (_, fol_routine) =
            fol_lower::abi::find_exported_routine(ctx.workspace, &routine.fol_path).ok_or_else(
                || {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("C ABI export '{}' routine not found", routine.fol_path),
                    )
                },
            )?;
        let fol_rid = fol_routine.id;
        let thunk_sym = format!("__fol_abi_thunk_{export_idx}");
        let (wrapper_fn, thunk_fn, cb_thunks) = emit_export_wrapper_pair(
            ctx,
            artifact_name,
            export_idx,
            table,
            routine,
            fol_rid,
            thunk_sym,
            has_globals_init,
        )?;
        for cb_fn in cb_thunks {
            ctx.text.functions.push(cb_fn);
        }
        ctx.text.functions.push(thunk_fn);
        ctx.text.functions.push(wrapper_fn);
        public_symbols.insert(routine.symbol.clone());
    }
    for release in &surface.interface.releases {
        let domain = owned_domain(artifact_name, table, release.type_id);
        let routine = emit_release_routine(ctx, &release.symbol, domain);
        ctx.text.functions.push(routine);
        public_symbols.insert(release.symbol.clone());
    }

    Ok(public_symbols)
}

fn emit_abi_containment_runtime(ctx: &mut ModuleContext<'_>) {
    if ctx.is_small() {
        return;
    }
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

    ctx.c_boundary
        .add_entry(ABI_INIT_KEY_SYM, CShape::registers(), false);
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
pub(super) enum EightbyteClass {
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
pub(super) enum CRegKind {
    Gpr(u8),
    Xmm(u8),
}

#[derive(Debug, Clone)]
pub(super) enum CParamLoc {
    Empty,
    Regs(Vec<CRegKind>),
    Stack(i64),
    Callback {
        fn_loc: Box<CParamLoc>,
        ctx_loc: Box<CParamLoc>,
    },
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

pub(super) fn abi_type_size_align(
    table: &AbiTypeTable,
    id: AbiTypeId,
) -> BackendResult<(u64, u64)> {
    match table.get(id) {
        Some(AbiType::Void) => Ok((0, 1)),
        Some(ty) if is_span(ty) => Ok((16, 8)),
        Some(AbiType::OpaqueHandle { .. }) => Ok((8, 8)),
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

/// Whether a type is an address and a length in C.
fn is_span(ty: &AbiType) -> bool {
    matches!(
        ty,
        AbiType::BorrowedString
            | AbiType::BorrowedSlice { .. }
            | AbiType::OwnedString
            | AbiType::OwnedSlice { .. }
    )
}

/// Where the value of an optional starts, behind its flag. An optional handle
/// has no flag.
pub(super) fn abi_optional_offset(table: &AbiTypeTable, value: AbiTypeId) -> BackendResult<u64> {
    match table.get(value) {
        Some(AbiType::OpaqueHandle { .. }) => Ok(0),
        _ => Ok(abi_type_size_align(table, value)?.1),
    }
}

pub(super) fn classify_abi_type_eightbytes(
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
        Some(
            AbiType::Scalar(_)
            | AbiType::OpaqueHandle { .. }
            | AbiType::Pointer { .. }
            | AbiType::CString { .. },
        ) => {
            let idx = (base_off / 8) as usize;
            classes[idx] = merge_eightbyte(classes[idx], EightbyteClass::Integer);
            Ok(())
        }
        Some(ty) if is_span(ty) => {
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
        Some(AbiType::Array { element, len }) => {
            let (size, align) = abi_type_size_align(table, *element)?;
            let stride = align_up(size, align.max(1));
            for index in 0..*len {
                classify_abi_type_eightbytes(table, *element, base_off + index * stride, classes)?;
            }
            Ok(())
        }
        Some(AbiType::Optional { value }) => {
            let offset = abi_optional_offset(table, *value)?;
            let flag = (base_off / 8) as usize;
            classes[flag] = merge_eightbyte(classes[flag], EightbyteClass::Integer);
            classify_abi_type_eightbytes(table, *value, base_off + offset, classes)
        }
        Some(AbiType::Void) => Ok(()),
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported C ABI parameter classification for {other:?}"),
        )),
    }
}

/// The layout of a C argument or result; `None` when it takes no space.
pub(super) fn c_value(table: &AbiTypeTable, id: AbiTypeId) -> BackendResult<Option<CValue>> {
    let (size, align) = abi_type_size_align(table, id)?;
    if size == 0 {
        return Ok(None);
    }
    Ok(Some(match table.get(id) {
        Some(AbiType::Scalar(AbiScalar::Float(_))) => CValue::scalar(size, true),
        Some(
            AbiType::BorrowedString
            | AbiType::OwnedString
            | AbiType::OwnedSlice { .. }
            | AbiType::BorrowedSlice { .. }
            | AbiType::Record { .. }
            | AbiType::Entry { .. }
            | AbiType::Optional { .. }
            | AbiType::Array { .. },
        ) => {
            let mut parts = Vec::new();
            collect_c_parts(table, id, 0, &mut parts)?;
            CValue::aggregate(size, align, parts)
        }
        _ => CValue::scalar(size, false),
    }))
}

fn collect_c_parts(
    table: &AbiTypeTable,
    id: AbiTypeId,
    offset: u64,
    parts: &mut Vec<CPart>,
) -> BackendResult<()> {
    let mut add = |offset, bytes, float| {
        parts.push(CPart {
            offset,
            bytes,
            float,
        });
    };
    match table.get(id) {
        Some(ty) if is_span(ty) => {
            add(offset, 8, false);
            add(offset + 8, 8, false);
        }
        Some(AbiType::Record { fields, .. }) => {
            let layout = fol_abi::record_layout(table, id)
                .map_err(|e| BackendError::new(BackendErrorKind::InvalidInput, e.to_string()))?;
            for (field, placement) in fields.iter().zip(&layout.fields) {
                collect_c_parts(table, field.type_id, offset + placement.offset, parts)?;
            }
        }
        Some(AbiType::Entry { variants, .. }) => {
            let info = abi_entry_info(table, id)?;
            add(offset, info.tag_bytes, false);
            for payload in variants.iter().filter_map(|variant| variant.payload) {
                collect_c_parts(table, payload, offset + info.payload_offset, parts)?;
            }
        }
        Some(AbiType::Array { element, len }) => {
            let (size, align) = abi_type_size_align(table, *element)?;
            let stride = align_up(size, align.max(1));
            for index in 0..*len {
                collect_c_parts(table, *element, offset + index * stride, parts)?;
            }
        }
        Some(AbiType::Optional { value }) => {
            let start = abi_optional_offset(table, *value)?;
            if start > 0 {
                add(offset, 1, false);
            }
            collect_c_parts(table, *value, offset + start, parts)?;
        }
        Some(AbiType::Void) => {}
        Some(AbiType::Scalar(AbiScalar::Float(_))) => {
            add(offset, abi_type_size_align(table, id)?.0, true);
        }
        _ => add(offset, abi_type_size_align(table, id)?.0, false),
    }
    Ok(())
}

pub(super) struct SysVArgAllocator {
    /// The parameters placed so far.
    pub(super) shape: CShape,
    next_gpr: u8,
    pub(super) next_xmm: u8,
    pub(super) next_stack_off: i64,
}

impl SysVArgAllocator {
    pub(super) fn new() -> Self {
        Self {
            shape: CShape::default(),
            next_gpr: 0,
            next_xmm: 0,
            next_stack_off: 16,
        }
    }

    /// Reserves the register that names the memory of a result.
    pub(super) fn reserve_result(&mut self) {
        self.next_gpr += 1;
    }

    pub(super) fn alloc_ptr(&mut self) -> CParamLoc {
        self.shape.params.push(CValue::address());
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

    /// Places a size.
    fn alloc_word(&mut self) -> CParamLoc {
        let loc = self.alloc_ptr();
        if let Some(value) = self.shape.params.last_mut() {
            *value = CValue::scalar(8, false);
        }
        loc
    }

    /// Places an argument in the area that starts 16 bytes above `rbp`.
    fn alloc_stack(&mut self, size: u64, align: u64) -> CParamLoc {
        let used = align_up((self.next_stack_off - 16) as u64, align.max(8));
        let off = used as i64 + 16;
        self.next_stack_off = off + align_up(size, 8) as i64;
        CParamLoc::Stack(off)
    }

    pub(super) fn alloc_type(
        &mut self,
        table: &AbiTypeTable,
        id: AbiTypeId,
    ) -> BackendResult<CParamLoc> {
        if matches!(table.get(id), Some(AbiType::Callback { .. })) {
            let fn_loc = self.alloc_ptr();
            let ctx_loc = self.alloc_ptr();
            return Ok(CParamLoc::Callback {
                fn_loc: Box::new(fn_loc),
                ctx_loc: Box::new(ctx_loc),
            });
        }
        let (size, align) = abi_type_size_align(table, id)?;
        if size == 0 {
            return Ok(CParamLoc::Empty);
        }
        self.shape.params.extend(c_value(table, id)?);
        if size > 16 {
            return Ok(self.alloc_stack(size, align));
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
            Ok(self.alloc_stack(size, align))
        }
    }
}

pub(in crate::direct) struct CallCtxLayout {
    pub size: u64,
    align: u64,
    pub param_offsets: Vec<u64>,
    pub ret_offset: Option<u64>,
}

pub(in crate::direct) fn compute_call_ctx_layout(
    fol_abi: &RoutineAbi,
) -> BackendResult<CallCtxLayout> {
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

pub(super) fn alloc_frame_slot(cursor: &mut u64, size: u64, align: u64) -> BackendResult<i64> {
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

#[allow(clippy::too_many_arguments)]
fn emit_export_wrapper_pair(
    ctx: &mut ModuleContext<'_>,
    artifact_name: &str,
    export_idx: usize,
    table: &AbiTypeTable,
    routine: &ForeignRoutine,
    fol_rid: LoweredRoutineId,
    thunk_sym: String,
    has_globals_init: bool,
) -> BackendResult<(Function, Function, Vec<Function>)> {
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

    let mut alloc = SysVArgAllocator::new();
    let is_direct = routine.result_place == AbiResultPlace::Returned;
    let returned = match is_direct {
        true => c_value(table, routine.result)?,
        false => None,
    };
    // C passes the address for a result that registers cannot hold.
    let is_in_memory = returned.as_ref().is_some_and(|value| value.size > 16);
    if is_in_memory {
        alloc.reserve_result();
    }
    let mut c_param_locs = Vec::with_capacity(routine.parameters.len());
    for param in &routine.parameters {
        c_param_locs.push(alloc.alloc_type(table, param.type_id)?);
    }
    let has_result = !matches!(table.get(routine.result), Some(AbiType::Void));
    let fills_buffer = routine.result_place == AbiResultPlace::CallerBuffer;
    let mut out_locs: Vec<CParamLoc> = Vec::new();
    if fills_buffer {
        out_locs.extend([alloc.alloc_ptr(), alloc.alloc_word(), alloc.alloc_ptr()]);
    } else if has_result && !is_direct {
        out_locs.push(alloc.alloc_ptr());
    }
    let has_error = matches!(routine.error, AbiErrorContract::Recoverable { .. });
    if has_error {
        out_locs.push(alloc.alloc_ptr());
    }

    let mut shape = std::mem::take(&mut alloc.shape);
    shape.result = match is_direct {
        true => returned.clone(),
        false => Some(CValue::scalar(4, false)),
    };
    ctx.c_boundary
        .add_entry(routine.symbol.clone(), shape, true);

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
            CParamLoc::Callback { .. } => {
                let off = alloc_frame_slot(&mut cursor, 16, 8)?;
                c_param_rbp_offs.push(Some(off));
            }
        }
    }
    let mut out_slots = Vec::with_capacity(out_locs.len());
    for loc in &out_locs {
        out_slots.push(match loc {
            CParamLoc::Stack(disp) => *disp,
            _ => alloc_frame_slot(&mut cursor, 8, 8)?,
        });
    }
    let returned_buffer = match (&returned, is_in_memory) {
        (Some(value), false) => Some(alloc_frame_slot(&mut cursor, 16, value.align.max(8))?),
        _ => None,
    };
    let out_error_slot = out_slots.last().copied().filter(|_| has_error);
    // The slot holds the address where the C result goes.
    let out_result_slot = match &returned {
        Some(_) => Some(alloc_frame_slot(&mut cursor, 8, 8)?),
        None => out_slots
            .first()
            .copied()
            .filter(|_| has_result && !fills_buffer),
    };
    let caller_buffer = fills_buffer.then(|| CallerBuffer {
        address: out_slots[0],
        capacity: out_slots[1],
        length: out_slots[2],
    });
    // What FOL only borrows is kept in the frame, and a list that it may change
    // has its first length behind the call context.
    let mut lent: Vec<LentValue> = Vec::new();
    let mut fixed_lengths: Vec<(u64, u64)> = Vec::new();
    let lengths_at = align_up(call_ctx.size, 8);
    for (idx, param) in routine.parameters.iter().enumerate() {
        let fol_param = fol_abi.params[idx].type_id;
        let resolved = ctx.layout.resolve_type_id(fol_param)?;
        let inner = match ctx.workspace.type_table().get(resolved) {
            Some(LoweredType::Borrowed { inner, .. }) => *inner,
            _ => continue,
        };
        let written_back = match table.get(param.type_id) {
            Some(AbiType::BorrowedSlice {
                element,
                mutability: AbiMutability::Mutable,
            }) => WriteBack::Elements(abi_type_size_align(table, *element)?.0),
            Some(AbiType::Pointer {
                target,
                mutability: AbiMutability::Mutable,
                ..
            }) => WriteBack::Value(*target),
            Some(
                AbiType::BorrowedSlice { .. }
                | AbiType::BorrowedString
                | AbiType::CString { .. }
                | AbiType::Pointer { .. },
            ) => WriteBack::Nothing,
            _ => continue,
        };
        let layout = ctx.layout.layout_of(inner)?;
        let is_changed_list = matches!(written_back, WriteBack::Elements(_));
        if is_changed_list {
            let length = lengths_at + 8 * fixed_lengths.len() as u64;
            fixed_lengths.push((call_ctx.param_offsets[idx], length));
        }
        let is_list = matches!(
            table.get(param.type_id),
            Some(AbiType::BorrowedSlice { .. })
        );
        lent.push(LentValue {
            param: idx,
            slot: alloc_frame_slot(&mut cursor, layout.size, layout.align.max(8))?,
            type_id: inner,
            c_slot: c_param_rbp_offs[idx].unwrap_or_default(),
            written_back,
            is_owned: !is_list || is_changed_list,
        });
    }
    let ctx_size = lengths_at + 8 * fixed_lengths.len() as u64;
    let call_ctx_rbp_off = alloc_frame_slot(&mut cursor, ctx_size, call_ctx.align.max(8))?;
    let thunk_fn = emit_inner_call_thunk(
        Some((ctx, &fixed_lengths)),
        &thunk_sym,
        &fol_sym,
        &fol_abi,
        &call_ctx,
        has_globals_init,
    );
    let consumed_handle_indices: Vec<(usize, u64, i64)> = routine
        .parameters
        .iter()
        .enumerate()
        .filter(|(_, param)| param.direction == AbiDirection::Take)
        .filter_map(
            |(idx, param)| match (table.get(param.type_id), c_param_rbp_offs[idx]) {
                (Some(AbiType::OpaqueHandle { name }), Some(c_off)) => {
                    Some((idx, abi_handle_domain_id(artifact_name, name), c_off))
                }
                _ => None,
            },
        )
        .collect();
    let poisoned_slot = match consumed_handle_indices.is_empty() {
        true => None,
        false => Some(alloc_frame_slot(&mut cursor, 8, 8)?),
    };
    let mut multi_consume_valid_slots: Vec<i64> = Vec::new();
    if consumed_handle_indices.len() > 1 {
        for _ in &consumed_handle_indices {
            multi_consume_valid_slots.push(alloc_frame_slot(&mut cursor, 8, 8)?);
        }
    }
    let multi_consume_flags_slot = if consumed_handle_indices.len() > 1 {
        Some(alloc_frame_slot(&mut cursor, 8, 8)?)
    } else {
        None
    };
    let frame_size = align_up(cursor - 16, 16);

    let mut b = FnBuilder::new(routine.symbol.clone());
    let invalid_lbl = b.fresh_label("invalid");
    let panic_lbl = b.fresh_label("panic");
    let internal_lbl = b.fresh_label("internal");
    let too_small_lbl = b.fresh_label("too_small");

    b.emit_prologue(frame_size);

    // 1. Spill all register-passed C arguments before any call can clobber them.
    for (loc, slot_opt) in c_param_locs.iter().zip(c_param_rbp_offs.iter()) {
        let Some(slot_off) = *slot_opt else {
            continue;
        };
        match loc {
            CParamLoc::Regs(regs) => {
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
            CParamLoc::Callback { fn_loc, ctx_loc } => {
                for (sub_loc, field_disp) in [(fn_loc.as_ref(), 0i64), (ctx_loc.as_ref(), 8i64)] {
                    match sub_loc {
                        CParamLoc::Regs(regs) => {
                            if let Some(CRegKind::Gpr(gpr_idx)) = regs.first() {
                                b.store_gpr_to_mem(
                                    RBP,
                                    slot_off + field_disp,
                                    SYSV_GPR_ARGS[*gpr_idx as usize],
                                    8,
                                );
                            }
                        }
                        CParamLoc::Stack(disp) => {
                            b.emit2(
                                "mov",
                                Operand::Reg(reg64(RAX)),
                                Operand::Mem(mem_rbp(*disp, Some(64))),
                            );
                            b.store_gpr_to_mem(RBP, slot_off + field_disp, RAX, 8);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    for (loc, slot_off) in out_locs.iter().zip(&out_slots) {
        if let CParamLoc::Regs(regs) = loc {
            if let Some(CRegKind::Gpr(gpr_idx)) = regs.first() {
                b.store_gpr_to_mem(RBP, *slot_off, SYSV_GPR_ARGS[*gpr_idx as usize], 8);
            }
        }
    }
    if let (Some(_), Some(slot)) = (&returned, out_result_slot) {
        if let Some(buffer) = returned_buffer {
            b.lea_rbp(RDI, buffer);
            b.emit_zero_bytes(RDI, 16);
        }
        b.store_gpr_to_mem(RBP, slot, RDI, 8);
    }

    // 2. Validate required out pointers upfront (non-null and properly aligned).
    if let Some(buffer) = &caller_buffer {
        let align = match table.get(routine.result) {
            Some(AbiType::OwnedSlice { element }) => abi_type_size_align(table, *element)?.1,
            _ => 1,
        };
        buffer.emit_validate(&mut b, align, &invalid_lbl);
    }
    if let Some(slot_off) = out_result_slot.filter(|_| !is_direct) {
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
        if let Some(AbiType::Pointer { target, .. }) = table.get(param.type_id) {
            emit_validate_lent(&mut b, table, *target, c_off, &invalid_lbl)?;
            continue;
        }
        b.lea_rbp(RBX, c_off);
        emit_inbound_validate(&mut b, table, param.type_id, &invalid_lbl)?;
    }

    // 3b. Acquire opaque handles before allocating heap strings so handle refusal never leaks.
    let mut active_loans: Vec<(u64, i64, bool)> = Vec::new();
    if consumed_handle_indices.len() > 1 {
        for left in 0..consumed_handle_indices.len() {
            for right in (left + 1)..consumed_handle_indices.len() {
                let lhs_off = consumed_handle_indices[left].2;
                let rhs_off = consumed_handle_indices[right].2;
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(lhs_off, Some(64))),
                );
                b.emit2(
                    "cmp",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(rhs_off, Some(64))),
                );
                b.jcc_label("je", invalid_lbl.clone());
            }
        }
        let any_fail_lbl = b.fresh_label("mc_fail");
        let all_ok_lbl = b.fresh_label("mc_ok");
        let flags_slot = multi_consume_flags_slot.expect("multi-consume flags slot");
        b.mov_ri(RAX, 0);
        b.store_gpr_to_mem(RBP, flags_slot, RAX, 8);
        for (&(_, domain_id, c_off), &valid_slot) in consumed_handle_indices
            .iter()
            .zip(multi_consume_valid_slots.iter())
        {
            b.mov_ri(RDI, domain_id as i64);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(c_off, Some(64))),
            );
            b.call_sym("fol_rt_abi_handle_lend_mut");
            b.store_gpr_to_mem(RBP, valid_slot, RAX, 8);
            b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            let ok_next = b.fresh_label("mc_one_ok");
            b.jcc_label("jnz", ok_next.clone());
            b.mov_ri(RAX, 1);
            b.store_gpr_to_mem(RBP, flags_slot, RAX, 1);
            b.label(ok_next);
        }
        b.emit2(
            "cmp",
            Operand::Mem(mem_rbp(flags_slot, Some(8))),
            Operand::Imm(0),
        );
        b.jcc_label("je", all_ok_lbl.clone());

        b.label(any_fail_lbl);
        let p_slot = poisoned_slot.expect("poisoned slot");
        // flags_slot+1 = any_invalid, flags_slot+2 = any_poisoned
        for (&(_, domain_id, c_off), &valid_slot) in consumed_handle_indices
            .iter()
            .zip(multi_consume_valid_slots.iter())
        {
            let skip_lbl = b.fresh_label("mc_skip_valid");
            b.emit2(
                "cmp",
                Operand::Mem(mem_rbp(valid_slot, Some(64))),
                Operand::Imm(0),
            );
            b.jcc_label("jne", skip_lbl.clone());
            b.mov_ri(RDI, domain_id as i64);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(c_off, Some(64))),
            );
            b.mov_ri(RDX, 0);
            b.lea_rbp(RCX, p_slot);
            b.call_sym("fol_rt_abi_handle_take");
            let was_taken_lbl = b.fresh_label("mc_taken");
            b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
            b.jcc_label("jnz", was_taken_lbl.clone());
            b.mov_ri(RAX, 1);
            b.store_gpr_to_mem(RBP, flags_slot + 1, RAX, 1);
            b.jmp_label(skip_lbl.clone());
            b.label(was_taken_lbl);
            b.emit2(
                "movzx",
                Operand::Reg(reg32(RAX)),
                Operand::Mem(mem_rbp(p_slot, Some(8))),
            );
            b.emit2(
                "or",
                Operand::Mem(mem_rbp(flags_slot + 2, Some(8))),
                Operand::Reg(reg8(RAX)),
            );
            b.label(skip_lbl);
        }
        // Release all temporary lend_mut guards before returning or reclaiming.
        for (&(_, domain_id, c_off), &valid_slot) in consumed_handle_indices
            .iter()
            .zip(multi_consume_valid_slots.iter())
        {
            let skip_unlend = b.fresh_label("mc_unlend_skip");
            b.emit2(
                "cmp",
                Operand::Mem(mem_rbp(valid_slot, Some(64))),
                Operand::Imm(0),
            );
            b.jcc_label("je", skip_unlend.clone());
            b.mov_ri(RDI, domain_id as i64);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(c_off, Some(64))),
            );
            b.mov_ri(RDX, 0);
            b.call_sym("fol_rt_abi_handle_unlend_mut");
            b.label(skip_unlend);
        }
        b.emit2(
            "cmp",
            Operand::Mem(mem_rbp(flags_slot + 1, Some(8))),
            Operand::Imm(0),
        );
        b.jcc_label("jne", invalid_lbl.clone());
        let not_poisoned_lbl = b.fresh_label("mc_not_poisoned");
        b.emit2(
            "cmp",
            Operand::Mem(mem_rbp(flags_slot + 2, Some(8))),
            Operand::Imm(0),
        );
        b.jcc_label("je", not_poisoned_lbl.clone());
        for (&(_, domain_id, c_off), &valid_slot) in consumed_handle_indices
            .iter()
            .zip(multi_consume_valid_slots.iter())
        {
            let skip_reclaim = b.fresh_label("mc_reclaim_skip");
            b.emit2(
                "cmp",
                Operand::Mem(mem_rbp(valid_slot, Some(64))),
                Operand::Imm(0),
            );
            b.jcc_label("je", skip_reclaim.clone());
            b.mov_ri(RDI, domain_id as i64);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(c_off, Some(64))),
            );
            b.mov_ri(RDX, 0);
            b.mov_ri(RCX, 0);
            b.call_sym("fol_rt_abi_handle_take");
            b.label(skip_reclaim);
        }
        b.jmp_label(panic_lbl.clone());
        b.label(not_poisoned_lbl);
        b.jmp_label(invalid_lbl.clone());

        b.label(all_ok_lbl);
    }

    let mut held_multi_guards: Vec<(usize, u64, i64)> = if consumed_handle_indices.len() > 1 {
        consumed_handle_indices.clone()
    } else {
        Vec::new()
    };
    let mut taken_slots: Vec<(i64, LoweredTypeId)> = Vec::new();

    // Loans come first: a refused loan then leaves every other handle to the caller.
    let handle_order = (0..routine.parameters.len()).map(|idx| (idx, &routine.parameters[idx]));
    let (taken, borrowed): (Vec<_>, Vec<_>) =
        handle_order.partition(|(_, param)| param.direction == AbiDirection::Take);
    for (idx, param) in borrowed.into_iter().chain(taken) {
        let Some(c_off) = c_param_rbp_offs[idx] else {
            continue;
        };
        let Some(AbiType::OpaqueHandle { name }) = table.get(param.type_id) else {
            continue;
        };
        let domain_id = abi_handle_domain_id(artifact_name, name);
        let fol_off = call_ctx_rbp_off + call_ctx.param_offsets[idx] as i64;
        if param.direction == AbiDirection::Take {
            if let Some(pos) = held_multi_guards.iter().position(|&(pi, _, _)| pi == idx) {
                let (_, g_dom, g_off) = held_multi_guards.remove(pos);
                b.mov_ri(RDI, g_dom as i64);
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RSI)),
                    Operand::Mem(mem_rbp(g_off, Some(64))),
                );
                b.mov_ri(RDX, 0);
                b.call_sym("fol_rt_abi_handle_unlend_mut");
            }
            let p_slot = poisoned_slot.expect("poisoned slot");
            b.mov_ri(RDI, domain_id as i64);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(c_off, Some(64))),
            );
            b.lea_rbp(RDX, fol_off);
            b.lea_rbp(RCX, p_slot);
            b.call_sym("fol_rt_abi_handle_take");
            let taken_ok = b.fresh_label("handle_taken_ok");
            b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
            b.jcc_label("jnz", taken_ok.clone());
            emit_cleanup_partial_handles(
                ctx,
                &mut b,
                &active_loans,
                &held_multi_guards,
                &taken_slots,
            )?;
            b.jmp_label(invalid_lbl.clone());
            b.label(taken_ok);
            let not_poisoned = b.fresh_label("handle_clean");
            b.emit2(
                "cmp",
                Operand::Mem(mem_rbp(p_slot, Some(8))),
                Operand::Imm(0),
            );
            b.jcc_label("je", not_poisoned.clone());
            emit_cleanup_partial_handles(
                ctx,
                &mut b,
                &active_loans,
                &held_multi_guards,
                &taken_slots,
            )?;
            b.jmp_label(panic_lbl.clone());
            b.label(not_poisoned);
            taken_slots.push((fol_off, fol_abi.params[idx].type_id));
        } else {
            let is_mut = param.direction == AbiDirection::InOut;
            b.mov_ri(RDI, domain_id as i64);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_rbp(c_off, Some(64))),
            );
            b.call_sym(if is_mut {
                "fol_rt_abi_handle_lend_mut"
            } else {
                "fol_rt_abi_handle_lend"
            });
            let lent_ok = b.fresh_label("handle_lent_ok");
            b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            b.jcc_label("jnz", lent_ok.clone());
            emit_cleanup_partial_handles(
                ctx,
                &mut b,
                &active_loans,
                &held_multi_guards,
                &taken_slots,
            )?;
            b.jmp_label(invalid_lbl.clone());
            b.label(lent_ok);
            b.store_gpr_to_mem(RBP, fol_off, RAX, 8);
            active_loans.push((domain_id, c_off, is_mut));
        }
    }

    // 3c. Convert remaining validated inbound C parameters into CallCtx.
    let mut cb_thunks = Vec::new();
    for (idx, param) in routine.parameters.iter().enumerate() {
        let Some(c_off) = c_param_rbp_offs[idx] else {
            continue;
        };
        if matches!(table.get(param.type_id), Some(AbiType::OpaqueHandle { .. })) {
            continue;
        }
        let fol_ty = fol_abi.params[idx].type_id;
        let fol_off = call_ctx_rbp_off + call_ctx.param_offsets[idx] as i64;
        if let Some(AbiType::Callback {
            parameters: cb_c_params,
            result: cb_c_ret,
            ..
        }) = table.get(param.type_id)
        {
            let cb_sym = format!("__fol_abi_cb_{export_idx}_{idx}");
            let cb_fn = emit_export_callback_thunk(
                ctx,
                artifact_name,
                table,
                &cb_sym,
                cb_c_params,
                *cb_c_ret,
                fol_ty,
            )?;
            cb_thunks.push(cb_fn);
            b.lea_sym(RAX, cb_sym);
            b.store_gpr_to_mem(RBP, fol_off, RAX, 8);
            // The environment is lent for the call, which an odd address marks.
            b.lea_rbp(RAX, c_off + 1);
            b.store_gpr_to_mem(RBP, fol_off + 8, RAX, 8);
            continue;
        }
        b.lea_rbp(RBX, c_off);
        if let Some(value) = lent.iter().find(|value| value.param == idx) {
            b.lea_rbp(R12, value.slot);
            match table.get(param.type_id) {
                Some(AbiType::BorrowedSlice { element, .. }) => {
                    let fol_element = element_type(ctx, value.type_id)?;
                    require_same_layout(ctx, table, *element, fol_element)?;
                    if matches!(value.written_back, WriteBack::Elements(_)) {
                        emit_copy_slice(&mut b, table, *element)?;
                    } else {
                        emit_lend_slice(&mut b, abi_type_size_align(table, *element)?.1);
                    }
                }
                Some(AbiType::Pointer { target, .. }) => {
                    b.emit2(
                        "mov",
                        Operand::Reg(reg64(RBX)),
                        Operand::Mem(mem_rbp(c_off, Some(64))),
                    );
                    emit_inbound_convert(ctx, &mut b, table, *target, value.type_id)?;
                }
                _ => emit_inbound_convert(ctx, &mut b, table, param.type_id, value.type_id)?,
            }
            b.lea_rbp(RAX, value.slot);
            b.store_gpr_to_mem(RBP, fol_off, RAX, 8);
            let field = call_ctx.param_offsets[idx];
            if let Some((_, length)) = fixed_lengths.iter().find(|(list, _)| *list == field) {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(value.slot + 8, Some(64))),
                );
                b.store_gpr_to_mem(RBP, call_ctx_rbp_off + *length as i64, RAX, 8);
            }
            continue;
        }
        b.lea_rbp(R12, fol_off);
        emit_inbound_convert(ctx, &mut b, table, param.type_id, fol_ty)?;
    }

    // 4. Execute the FOL routine (and lazy global init) under panic containment.
    let attempt_sym = if ctx.abi_trap_containment {
        ABI_ATTEMPT_SYM
    } else if is_direct {
        // Nothing else would tell why the process ends.
        "__fol_rt_attempt_loud"
    } else {
        "fol_rt_logic_attempt"
    };
    if ctx.is_small() {
        b.lea_rbp(RDI, call_ctx_rbp_off);
        b.call_sym(thunk_sym);
    } else {
        b.lea_sym(RDI, thunk_sym);
        b.lea_rbp(RSI, call_ctx_rbp_off);
        b.call_sym(attempt_sym);
    }
    if ctx.is_small() {
        // A fault stops the processor, so the call came back whole.
    } else if active_loans.is_empty() && lent.is_empty() {
        b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
        b.jcc_label("jz", panic_lbl.clone());
    } else {
        let call_ok_lbl = b.fresh_label("attempt_ok");
        b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
        b.jcc_label("jnz", call_ok_lbl.clone());
        emit_release_active_loans(&mut b, &active_loans, true);
        emit_end_loans(ctx, &mut b, artifact_name, table, &lent, false)?;
        b.jmp_label(panic_lbl.clone());
        b.label(call_ok_lbl);
        emit_release_active_loans(&mut b, &active_loans, false);
        emit_end_loans(ctx, &mut b, artifact_name, table, &lent, true)?;
    }

    // 5. Write outbound results and return the uniform status code.
    match &routine.error {
        AbiErrorContract::Infallible => {
            if let (Some(buffer), Some(fol_ret_ty)) = (&caller_buffer, fol_sig.return_type) {
                b.lea_rbp(
                    RBX,
                    call_ctx_rbp_off + call_ctx.ret_offset.unwrap_or(0) as i64,
                );
                let kind = routine.result;
                buffer.emit_fill(ctx, &mut b, table, kind, fol_ret_ty, &too_small_lbl)?;
            }
            if let (Some(out_slot), Some(fol_ret_ty)) = (out_result_slot, fol_sig.return_type) {
                if let Some(ret_off) = call_ctx.ret_offset {
                    b.lea_rbp(RBX, call_ctx_rbp_off + ret_off as i64);
                } else {
                    b.mov_ri(RBX, 0);
                }
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R12)),
                    Operand::Mem(mem_rbp(out_slot, Some(64))),
                );
                emit_outbound_convert(
                    ctx,
                    &mut b,
                    artifact_name,
                    table,
                    routine.result,
                    fol_ret_ty,
                    &internal_lbl,
                )?;
            }
            match (&returned, out_result_slot) {
                (Some(value), Some(slot)) => {
                    emit_return_value(&mut b, table, routine.result, value, slot)?;
                }
                _ => b.mov_ri(RAX, STATUS_OK),
            }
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

            if let (Some(buffer), Some(fol_ret_ty)) = (&caller_buffer, fol_sig.return_type) {
                b.lea_rbp(
                    RBX,
                    call_ctx_rbp_off + ret_off as i64 + rec.payload_offset as i64,
                );
                let kind = routine.result;
                buffer.emit_fill(ctx, &mut b, table, kind, fol_ret_ty, &too_small_lbl)?;
            }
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
                emit_outbound_convert(
                    ctx,
                    &mut b,
                    artifact_name,
                    table,
                    routine.result,
                    fol_ok_ty,
                    &internal_lbl,
                )?;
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
                emit_outbound_convert(
                    ctx,
                    &mut b,
                    artifact_name,
                    table,
                    *error_type,
                    fol_err_ty,
                    &internal_lbl,
                )?;
            }
            b.mov_ri(RAX, STATUS_REPORT);
            b.jmp_label(b.epilogue_label.clone());
        }
    }

    let endings = [
        (
            invalid_lbl,
            STATUS_INVALID_ARGUMENT,
            "got an argument that it cannot take",
        ),
        (
            too_small_lbl,
            STATUS_BUFFER_TOO_SMALL,
            "got a buffer that is too small",
        ),
        (
            internal_lbl,
            STATUS_INTERNAL,
            "could not hand over its result",
        ),
        (
            panic_lbl,
            STATUS_PANIC,
            "panicked, and its C signature cannot say so",
        ),
    ];
    for (label, status, what) in endings {
        b.label(label);
        if is_direct {
            let text = format!("fol runtime fault: '{}' {what}", routine.symbol);
            emit_abort(ctx, &mut b, &text);
        } else {
            b.mov_ri(RAX, status);
            b.jmp_label(b.epilogue_label.clone());
        }
    }

    b.emit_epilogue(frame_size);
    let wrapper_fn = make_asma_function(routine.symbol.clone(), true, b.items);
    Ok((wrapper_fn, thunk_fn, cb_thunks))
}

/// Puts the C value whose address is in the frame at `slot` where a C function
/// returns it. One in memory stays there, and its address is the answer.
fn emit_return_value(
    b: &mut FnBuilder,
    table: &AbiTypeTable,
    id: AbiTypeId,
    value: &CValue,
    slot: i64,
) -> BackendResult<()> {
    let address = if value.size > 16 { RAX } else { R11 };
    let place = Operand::Mem(mem_rbp(slot, Some(64)));
    b.emit2("mov", Operand::Reg(reg64(address)), place);
    if value.size > 16 {
        return Ok(());
    }
    // C reads a small number as one that fills its register.
    let signed = match table.get(id) {
        Some(AbiType::Scalar(AbiScalar::Int(width))) if width.is_signed() => width.bits(),
        _ => None,
    };
    if let Some(bits @ (8 | 16)) = signed {
        let from = Operand::Mem(mem_base(R11, 0, Some(bits)));
        b.emit2("movsx", Operand::Reg(reg64(RAX)), from);
        return Ok(());
    }
    let mut classes = [EightbyteClass::NoClass; 2];
    classify_abi_type_eightbytes(table, id, 0, &mut classes)?;
    let (mut general, mut vector) = ([RAX, RDX].into_iter(), 0..2u8);
    for (index, class) in classes.into_iter().enumerate() {
        let at = index as i64 * 8;
        match class {
            EightbyteClass::Sse => {
                let register = vector.next().unwrap_or_default();
                b.load_xmm_from_mem(register, R11, at, 64);
            }
            EightbyteClass::Integer | EightbyteClass::Memory => {
                let register = general.next().unwrap_or(RAX);
                let from = Operand::Mem(mem_base(R11, at, Some(64)));
                b.emit2("mov", Operand::Reg(reg64(register)), from);
            }
            EightbyteClass::NoClass => {}
        }
    }
    Ok(())
}

fn emit_export_callback_thunk(
    ctx: &mut ModuleContext<'_>,
    artifact_name: &str,
    table: &AbiTypeTable,
    cb_sym: &str,
    c_params: &[AbiTypeId],
    c_ret: AbiTypeId,
    fol_routine_ty: LoweredTypeId,
) -> BackendResult<Function> {
    let resolved_fol = ctx.peel_owned_and_borrowed(fol_routine_ty)?;
    let fol_sig = match ctx.workspace.type_table().get(resolved_fol) {
        Some(LoweredType::Routine(sig)) => sig.clone(),
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("ABI callback param is not a routine type: {other:?}"),
            ));
        }
    };
    let thunk_abi = ctx.thunk_abi_for_signature(&fol_sig)?;

    let (c_ret_size, c_ret_align) = abi_type_size_align(table, c_ret)?;
    let mut c_ret_classes = [EightbyteClass::NoClass; 2];
    let c_ret_sret = if c_ret_size == 0 {
        false
    } else if c_ret_size > 16 {
        true
    } else {
        classify_abi_type_eightbytes(table, c_ret, 0, &mut c_ret_classes)?;
        let n_eb = if c_ret_size > 8 { 2 } else { 1 };
        c_ret_classes[..n_eb].contains(&EightbyteClass::Memory)
    };

    let mut c_alloc = SysVArgAllocator::new();
    if c_ret_sret {
        c_alloc.reserve_result();
    }
    let c_ctx_loc = c_alloc.alloc_ptr();
    let mut c_arg_locs = Vec::with_capacity(c_params.len());
    for &c_pty in c_params {
        c_arg_locs.push(c_alloc.alloc_type(table, c_pty)?);
    }
    let c_out_stack = align_up((c_alloc.next_stack_off - 16).max(0) as u64, 16);

    let mut cursor = 16u64;
    let fol_sret_slot = thunk_abi
        .has_sret
        .then(|| alloc_frame_slot(&mut cursor, 8, 8))
        .transpose()?;
    let env_slot = alloc_frame_slot(&mut cursor, 8, 8)?;
    let mut fol_param_slots: Vec<Option<i64>> = Vec::with_capacity(fol_sig.params.len());
    for p in &thunk_abi.params[1..] {
        if p.layout.is_zero_sized() {
            fol_param_slots.push(None);
        } else if p.by_ptr {
            fol_param_slots.push(Some(alloc_frame_slot(&mut cursor, 8, 8)?));
        } else {
            fol_param_slots.push(Some(alloc_frame_slot(
                &mut cursor,
                p.layout.size.max(8),
                p.layout.align.max(8),
            )?));
        }
    }
    // The arguments to drop after the call, with the storage they are kept in.
    let mut owned_params: Vec<(usize, i64, LoweredTypeId)> = Vec::new();
    for (idx, (p, slot)) in thunk_abi.params[1..]
        .iter()
        .zip(&fol_param_slots)
        .enumerate()
    {
        let Some(slot) = *slot else {
            continue;
        };
        if type_needs_drop(ctx, p.type_id)? {
            let own_slot = if p.by_ptr {
                alloc_frame_slot(&mut cursor, p.layout.size.max(8), p.layout.align.max(8))?
            } else {
                slot
            };
            owned_params.push((idx, own_slot, p.type_id));
        }
    }
    let mut c_arg_slots: Vec<Option<i64>> = Vec::with_capacity(c_params.len());
    for &c_pty in c_params {
        let (sz, al) = abi_type_size_align(table, c_pty)?;
        if sz == 0 {
            c_arg_slots.push(None);
        } else {
            c_arg_slots.push(Some(alloc_frame_slot(&mut cursor, sz.max(8), al.max(8))?));
        }
    }
    let c_ret_slot = if c_ret_size > 0 {
        Some(alloc_frame_slot(
            &mut cursor,
            c_ret_size.max(16),
            c_ret_align.max(8),
        )?)
    } else {
        None
    };
    let fol_ret_slot = if thunk_abi.return_loc != ReturnLoc::Void && !thunk_abi.has_sret {
        Some(alloc_frame_slot(
            &mut cursor,
            thunk_abi.return_layout.size.max(8),
            thunk_abi.return_layout.align.max(8),
        )?)
    } else {
        None
    };
    let frame_size = align_up(cursor - 16, 16);

    let mut b = FnBuilder::new(cb_sym);
    let trap_lbl = b.fresh_label("cb_invalid");
    b.emit_prologue(frame_size);

    if let Some(sret_off) = fol_sret_slot {
        b.store_gpr_to_mem(RBP, sret_off, RDI, 8);
    }
    if let ParamLoc::RegGpr(env_gpr) = thunk_abi.params[0].loc {
        let env_reg = SYSV_GPR_ARGS[env_gpr as usize];
        b.lea_base(env_reg, env_reg, -1);
        b.store_gpr_to_mem(RBP, env_slot, env_reg, 8);
    }
    for (p, slot_opt) in thunk_abi.params[1..].iter().zip(fol_param_slots.iter()) {
        let Some(slot_off) = *slot_opt else {
            continue;
        };
        match p.loc {
            ParamLoc::RegGpr(gpr_idx) => {
                b.store_gpr_to_mem(RBP, slot_off, SYSV_GPR_ARGS[gpr_idx as usize], 8);
            }
            ParamLoc::RegXmm(xmm_idx) => {
                let bits = match p.layout.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                b.store_xmm_to_mem(RBP, slot_off, xmm_idx, bits);
            }
            ParamLoc::StackArg(disp) => {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(disp, Some(64))),
                );
                b.store_gpr_to_mem(RBP, slot_off, RAX, 8);
            }
            ParamLoc::None => {}
        }
    }

    for &(idx, own_slot, _) in &owned_params {
        let p = &thunk_abi.params[idx + 1];
        if let (true, Some(slot)) = (p.by_ptr, fol_param_slots[idx]) {
            b.emit2(
                "mov",
                Operand::Reg(reg64(R11)),
                Operand::Mem(mem_rbp(slot, Some(64))),
            );
            b.lea_rbp(R10, own_slot);
            b.emit_copy_bytes(R10, R11, p.layout.size);
        }
    }

    for (idx, (&c_pty, &fol_pty)) in c_params.iter().zip(fol_sig.params.iter()).enumerate() {
        let Some(c_off) = c_arg_slots[idx] else {
            continue;
        };
        let (c_sz, _) = abi_type_size_align(table, c_pty)?;
        b.lea_rbp(R12, c_off);
        b.emit_zero_bytes(R12, c_sz.max(8));
        if let Some(&(_, own_slot, _)) = owned_params.iter().find(|owned| owned.0 == idx) {
            b.lea_rbp(RBX, own_slot);
        } else if let Some(fol_off) = fol_param_slots[idx] {
            if thunk_abi.params[idx + 1].by_ptr {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RBX)),
                    Operand::Mem(mem_rbp(fol_off, Some(64))),
                );
            } else {
                b.lea_rbp(RBX, fol_off);
            }
        } else {
            b.mov_ri(RBX, 0);
        }
        b.lea_rbp(R12, c_off);
        emit_outbound_convert(ctx, &mut b, artifact_name, table, c_pty, fol_pty, &trap_lbl)?;
    }

    if c_out_stack > 0 {
        b.emit_sub_rsp(c_out_stack);
    }

    // Place outgoing C stack arguments first.
    for (idx, loc) in c_arg_locs.iter().enumerate() {
        let (CParamLoc::Stack(disp), Some(c_off)) = (loc, c_arg_slots[idx]) else {
            continue;
        };
        let (sz, _) = abi_type_size_align(table, c_params[idx])?;
        let rsp_off = disp - 16;
        b.lea_base(R12, RSP, rsp_off);
        b.lea_rbp(RBX, c_off);
        b.emit_copy_bytes(R12, RBX, sz);
    }

    // Load outgoing C register arguments (XMM then GPR).
    for (idx, loc) in c_arg_locs.iter().enumerate() {
        let (CParamLoc::Regs(regs), Some(c_off)) = (loc, c_arg_slots[idx]) else {
            continue;
        };
        for (eb_idx, reg) in regs.iter().enumerate() {
            if let CRegKind::Xmm(xmm_idx) = *reg {
                b.load_xmm_from_mem(xmm_idx, RBP, c_off + (eb_idx as i64) * 8, 64);
            }
        }
    }
    for (idx, loc) in c_arg_locs.iter().enumerate() {
        let (CParamLoc::Regs(regs), Some(c_off)) = (loc, c_arg_slots[idx]) else {
            continue;
        };
        for (eb_idx, reg) in regs.iter().enumerate() {
            if let CRegKind::Gpr(gpr_idx) = *reg {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(SYSV_GPR_ARGS[gpr_idx as usize])),
                    Operand::Mem(mem_rbp(c_off + (eb_idx as i64) * 8, Some(64))),
                );
            }
        }
    }

    // Load C context pointer and hidden C sret (if any).
    b.emit2(
        "mov",
        Operand::Reg(reg64(RBX)),
        Operand::Mem(mem_rbp(env_slot, Some(64))),
    );
    if let CParamLoc::Regs(regs) = &c_ctx_loc {
        if let Some(CRegKind::Gpr(gpr_idx)) = regs.first() {
            b.emit2(
                "mov",
                Operand::Reg(reg64(SYSV_GPR_ARGS[*gpr_idx as usize])),
                Operand::Mem(mem_base(RBX, 8, Some(64))),
            );
        }
    }
    if c_ret_sret {
        if let Some(ret_off) = c_ret_slot {
            b.lea_rbp(RDI, ret_off);
        }
    }

    b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_base(RBX, 0, Some(64))),
    );
    let mut shape = std::mem::take(&mut c_alloc.shape);
    shape.result = c_value(table, c_ret)?;
    ctx.mark_c_call(&mut b, shape);
    b.call_reg(RAX);

    if c_out_stack > 0 {
        b.emit_add_rsp(c_out_stack);
    }

    if let (Some(c_off), Some(fol_ret_ty)) = (c_ret_slot, fol_sig.return_type) {
        if !c_ret_sret {
            let n_eb = if c_ret_size > 8 { 2 } else { 1 };
            let mut next_gpr = 0usize;
            let mut next_xmm = 0u8;
            let ret_gprs = [RAX, RDX];
            for (eb_idx, &cls) in c_ret_classes[..n_eb].iter().enumerate() {
                let disp = c_off + (eb_idx as i64) * 8;
                match cls {
                    EightbyteClass::Integer => {
                        b.store_gpr_to_mem(RBP, disp, ret_gprs[next_gpr], 8);
                        next_gpr += 1;
                    }
                    EightbyteClass::Sse => {
                        b.store_xmm_to_mem(RBP, disp, next_xmm, 64);
                        next_xmm += 1;
                    }
                    EightbyteClass::NoClass | EightbyteClass::Memory => {}
                }
            }
        }
        b.lea_rbp(RBX, c_off);
        emit_inbound_validate(&mut b, table, c_ret, &trap_lbl)?;
        if let Some(sret_off) = fol_sret_slot {
            b.emit2(
                "mov",
                Operand::Reg(reg64(R12)),
                Operand::Mem(mem_rbp(sret_off, Some(64))),
            );
        } else if let Some(ret_off) = fol_ret_slot {
            b.lea_rbp(R12, ret_off);
        }
        emit_inbound_convert(ctx, &mut b, table, c_ret, fol_ret_ty)?;
    }
    emit_drop_callback_params(ctx, &mut b, &owned_params)?;
    if let (Some(ret_off), Some(_)) = (fol_ret_slot, c_ret_slot) {
        match thunk_abi.return_loc {
            ReturnLoc::GprRax => {
                b.load_from_mem(RAX, RBP, ret_off, thunk_abi.return_layout);
            }
            ReturnLoc::Xmm0 => {
                let bits = match thunk_abi.return_layout.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                b.load_xmm_from_mem(0, RBP, ret_off, bits);
            }
            ReturnLoc::Void | ReturnLoc::Sret => {}
        }
    }

    b.jmp_label(b.epilogue_label.clone());
    b.label(trap_lbl);
    emit_drop_callback_params(ctx, &mut b, &owned_params)?;
    let trap_sym = ctx.trap_symbol("fol_rt_panic_overflow");
    b.call_sym(trap_sym);
    b.emit_epilogue(frame_size);
    Ok(make_asma_function(cb_sym.to_string(), false, b.items))
}

/// Drops the arguments a callback received. A handle that C adopted left empty
/// storage behind.
fn emit_drop_callback_params(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    owned_params: &[(usize, i64, LoweredTypeId)],
) -> BackendResult<()> {
    for &(_, slot, type_id) in owned_params {
        let drop_sym = ctx.queue_drop_type(type_id)?;
        b.lea_rbp(RDI, slot);
        b.call_sym(drop_sym);
    }
    Ok(())
}

fn emit_release_active_loans(b: &mut FnBuilder, loans: &[(u64, i64, bool)], panicked: bool) {
    for &(domain_id, token_off, is_mut) in loans.iter().rev() {
        b.mov_ri(RDI, domain_id as i64);
        b.emit2(
            "mov",
            Operand::Reg(reg64(RSI)),
            Operand::Mem(mem_rbp(token_off, Some(64))),
        );
        if is_mut {
            b.mov_ri(RDX, i64::from(panicked));
            b.call_sym("fol_rt_abi_handle_unlend_mut");
        } else {
            b.call_sym("fol_rt_abi_handle_unlend");
        }
    }
}

fn emit_cleanup_partial_handles(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    active_loans: &[(u64, i64, bool)],
    held_multi_guards: &[(usize, u64, i64)],
    taken_slots: &[(i64, LoweredTypeId)],
) -> BackendResult<()> {
    emit_release_active_loans(b, active_loans, false);
    for &(_, domain_id, token_off) in held_multi_guards.iter().rev() {
        b.mov_ri(RDI, domain_id as i64);
        b.emit2(
            "mov",
            Operand::Reg(reg64(RSI)),
            Operand::Mem(mem_rbp(token_off, Some(64))),
        );
        b.mov_ri(RDX, 0);
        b.call_sym("fol_rt_abi_handle_unlend_mut");
    }
    for &(fol_off, fol_ty) in taken_slots.iter().rev() {
        if type_needs_drop(ctx, fol_ty)? {
            let drop_sym = ctx.queue_drop_type(fol_ty)?;
            b.lea_rbp(RDI, fol_off);
            b.call_sym(drop_sym);
        }
    }
    Ok(())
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

pub(in crate::direct) fn emit_inner_call_thunk(
    fixed_lengths: Option<(&mut ModuleContext<'_>, &[(u64, u64)])>,
    thunk_sym: &str,
    fol_sym: &str,
    fol_abi: &RoutineAbi,
    call_ctx: &CallCtxLayout,
    has_globals_init: bool,
) -> Function {
    let mut b = FnBuilder::new(thunk_sym);
    b.emit_prologue(0);
    b.mov_rr(RBX, RDI);

    if has_globals_init {
        b.lea_sym(RDI, ABI_GLOBALS_ONCE_SYM);
        b.lea_sym(RSI, "__fol_init_globals");
        b.call_sym("pthread_once");
    }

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

    if let Some((ctx, fixed)) = fixed_lengths {
        emit_require_lengths(ctx, &mut b, fixed);
    }
    b.emit_epilogue(0);
    make_asma_function(thunk_sym.to_string(), false, b.items)
}

/// Validates C ABI bytes at `[RBX]` with zero heap allocations.
/// Preserves `RBX` and `RSP` across recursion and validation calls.
pub(super) fn emit_inbound_validate(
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
        Some(AbiType::OpaqueHandle { .. } | AbiType::Callback { .. }) => {
            b.emit2(
                "cmp",
                Operand::Mem(mem_base(RBX, 0, Some(64))),
                Operand::Imm(0),
            );
            b.jcc_label("je", invalid_lbl);
            Ok(())
        }
        Some(ty @ (AbiType::BorrowedString | AbiType::CString { .. })) => {
            let ok_lbl = b.fresh_label("str_val_ok");
            emit_load_text(b, ty, Some(invalid_lbl));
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
        Some(AbiType::BorrowedSlice { element, .. }) => {
            emit_validate_slice(b, table, *element, invalid_lbl)
        }
        Some(AbiType::Array { element, len }) => {
            emit_validate_array(b, table, *element, *len, invalid_lbl)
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
        Some(AbiType::Optional { value }) => {
            let offset = abi_optional_offset(table, *value)? as i64;
            let missing = b.fresh_label("opt_val_none");
            b.emit2(
                "movzx",
                Operand::Reg(reg32(RAX)),
                Operand::Mem(mem_base(RBX, 0, Some(8))),
            );
            b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(1));
            b.jcc_label("ja", invalid_lbl);
            b.jcc_label("jb", missing.clone());
            b.emit2("add", Operand::Reg(reg64(RBX)), Operand::Imm(offset));
            emit_inbound_validate(b, table, *value, invalid_lbl)?;
            b.emit2("sub", Operand::Reg(reg64(RBX)), Operand::Imm(offset));
            b.label(missing);
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported inbound C ABI validation for {other:?}"),
        )),
    }
}

/// Loads the text at `RBX` as an address in `RDI` and a length in `RSI`. A C
/// string is counted up to its zero, and one with a null address is `invalid`.
fn emit_load_text(b: &mut FnBuilder, ty: &AbiType, invalid: Option<&str>) {
    let address = Operand::Mem(mem_base(RBX, 0, Some(64)));
    b.emit2("mov", Operand::Reg(reg64(RDI)), address);
    if !matches!(ty, AbiType::CString { .. }) {
        let length = Operand::Mem(mem_base(RBX, 8, Some(64)));
        b.emit2("mov", Operand::Reg(reg64(RSI)), length);
        return;
    }
    if let Some(invalid) = invalid {
        b.emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
        b.jcc_label("jz", invalid);
    }
    let (next, end) = (b.fresh_label("cstr_next"), b.fresh_label("cstr_end"));
    b.mov_rr(RSI, RDI);
    b.label(next.clone());
    b.emit2(
        "cmp",
        Operand::Mem(mem_base(RSI, 0, Some(8))),
        Operand::Imm(0),
    );
    b.jcc_label("je", end.clone());
    b.emit2("add", Operand::Reg(reg64(RSI)), Operand::Imm(1));
    b.jmp_label(next);
    b.label(end);
    b.emit2("sub", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RDI)));
}

/// The type of the value that an optional may hold.
fn optional_value_type(ctx: &ModuleContext<'_>, id: LoweredTypeId) -> BackendResult<LoweredTypeId> {
    let resolved = ctx.layout.resolve_type_id(id)?;
    match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Optional { inner }) => Ok(*inner),
        other => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("expected an optional at the C boundary, found {other:?}"),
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
        Some(ty @ (AbiType::BorrowedString | AbiType::CString { .. })) => {
            let empty_lbl = b.fresh_label("str_empty");
            let done_lbl = b.fresh_label("str_done");
            emit_load_text(b, ty, None);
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
        Some(AbiType::BorrowedSlice { element, .. }) => {
            let fol_element = element_type(ctx, fol_ty_id)?;
            require_same_layout(ctx, table, *element, fol_element)?;
            emit_copy_slice(b, table, *element)
        }
        Some(AbiType::Array { .. }) => emit_same_array(ctx, b, table, c_ty_id, fol_ty_id),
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
                let fol_var = fol_entry.variant(&variant.name).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("FOL entry missing variant '{}'", variant.name),
                    )
                })?;
                b.mov_ri(RAX, fol_var.tag);
                b.store_gpr_to_mem(R12, fol_entry.tag_offset as i64, RAX, 8);
                if let Some(c_payload_ty) = variant.payload {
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
        Some(AbiType::Optional { value }) => {
            let shell = ctx.layout.shell_layout(fol_ty_id)?;
            let inner = optional_value_type(ctx, fol_ty_id)?;
            let offset = abi_optional_offset(table, *value)? as i64;
            let start = shell.payload_offset as i64;
            let missing = b.fresh_label("opt_in_none");
            b.emit_zero_bytes(R12, shell.size);
            b.emit2(
                "cmp",
                Operand::Mem(mem_base(RBX, 0, Some(8))),
                Operand::Imm(0),
            );
            b.jcc_label("je", missing.clone());
            b.mov_ri(RAX, 1);
            b.store_gpr_to_mem(R12, 0, RAX, 1);
            b.emit2("add", Operand::Reg(reg64(RBX)), Operand::Imm(offset));
            b.emit2("add", Operand::Reg(reg64(R12)), Operand::Imm(start));
            emit_inbound_convert(ctx, b, table, *value, inner)?;
            b.emit2("sub", Operand::Reg(reg64(RBX)), Operand::Imm(offset));
            b.emit2("sub", Operand::Reg(reg64(R12)), Operand::Imm(start));
            b.label(missing);
            Ok(())
        }
        other => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("unsupported inbound C ABI conversion for {other:?}"),
        )),
    }
}

/// Converts FOL representation at `[RBX]` into C ABI representation at `[R12]`.
/// Preserves `RBX` and `R12`.
pub(super) fn emit_outbound_convert(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    artifact_name: &str,
    table: &AbiTypeTable,
    c_ty_id: AbiTypeId,
    fol_ty_id: LoweredTypeId,
    internal_lbl: &str,
) -> BackendResult<()> {
    match table.get(c_ty_id) {
        Some(AbiType::OpaqueHandle { name }) => {
            let domain_id = abi_handle_domain_id(artifact_name, name);
            let fol_layout = ctx.layout.layout_of(fol_ty_id)?;
            b.mov_ri(RDI, domain_id as i64);
            b.mov_rr(RSI, RBX);
            b.mov_ri(RDX, fol_layout.size as i64);
            b.mov_ri(RCX, fol_layout.align.max(1) as i64);
            if type_needs_drop(ctx, fol_ty_id)? {
                let drop_sym = ctx.queue_drop_type(fol_ty_id)?;
                b.lea_sym(R8, drop_sym);
            } else {
                b.mov_ri(R8, 0);
            }
            b.call_sym("fol_rt_abi_handle_adopt");
            b.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
            b.jcc_label("jz", internal_lbl);
            b.store_gpr_to_mem(R12, 0, RAX, 8);
            if type_needs_drop(ctx, fol_ty_id)? {
                b.emit_zero_bytes(RBX, fol_layout.size);
            }
            Ok(())
        }
        Some(AbiType::BorrowedString) => {
            b.emit_copy_bytes(R12, RBX, 16);
            Ok(())
        }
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
        Some(AbiType::OwnedString | AbiType::OwnedSlice { .. }) => emit_give_owned(
            ctx,
            b,
            artifact_name,
            table,
            c_ty_id,
            fol_ty_id,
            internal_lbl,
        ),
        Some(AbiType::Array { .. }) => emit_same_array(ctx, b, table, c_ty_id, fol_ty_id),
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
                emit_outbound_convert(
                    ctx,
                    b,
                    artifact_name,
                    table,
                    c_field.type_id,
                    fol_field.type_id,
                    internal_lbl,
                )?;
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
            let c_tag_lbl = b.fresh_label("ent_out_tag");
            for variant in &fol_entry.variants {
                if variant.tag != variant.discriminant {
                    let next_lbl = b.fresh_label("ent_out_next");
                    b.mov_ri(RCX, variant.tag);
                    b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                    b.jcc_label("jne", next_lbl.clone());
                    b.mov_ri(RAX, variant.discriminant);
                    b.jmp_label(c_tag_lbl.clone());
                    b.label(next_lbl);
                }
            }
            b.label(c_tag_lbl);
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
                    emit_outbound_convert(
                        ctx,
                        b,
                        artifact_name,
                        table,
                        c_payload_ty,
                        fol_payload_ty,
                        internal_lbl,
                    )?;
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
        Some(AbiType::Optional { value }) => {
            let shell = ctx.layout.shell_layout(fol_ty_id)?;
            let inner = optional_value_type(ctx, fol_ty_id)?;
            let offset = abi_optional_offset(table, *value)? as i64;
            let start = shell.payload_offset as i64;
            let missing = b.fresh_label("opt_out_none");
            b.emit_zero_bytes(R12, abi_type_size_align(table, c_ty_id)?.0);
            b.emit2(
                "cmp",
                Operand::Mem(mem_base(RBX, 0, Some(8))),
                Operand::Imm(0),
            );
            b.jcc_label("je", missing.clone());
            if offset > 0 {
                b.mov_ri(RAX, 1);
                b.store_gpr_to_mem(R12, 0, RAX, 1);
                b.emit2("add", Operand::Reg(reg64(R12)), Operand::Imm(offset));
            }
            b.emit2("add", Operand::Reg(reg64(RBX)), Operand::Imm(start));
            emit_outbound_convert(ctx, b, artifact_name, table, *value, inner, internal_lbl)?;
            b.emit2("sub", Operand::Reg(reg64(RBX)), Operand::Imm(start));
            if offset > 0 {
                b.emit2("sub", Operand::Reg(reg64(R12)), Operand::Imm(offset));
            }
            b.label(missing);
            Ok(())
        }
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
