//! Lists and text at the C boundary: what C lends for a call, what the library
//! allocates for C, and what it writes into a buffer of the caller.

use super::abi_export::{
    abi_handle_domain_id, abi_type_size_align, emit_inbound_validate, emit_outbound_convert,
    STATUS_INVALID_ARGUMENT, STATUS_OK,
};
use super::emit::{
    mem_base, mem_rbp, reg32, reg64, FnBuilder, R12, R8, RAX, RBP, RBX, RCX, RDI, RDX, RSI, RSP,
};
use super::foreign_import::emit_fault;
use super::instr::type_needs_drop;
use super::{make_asma_function, ModuleContext};
use crate::direct::translate::boundary::{CPart, CShape, CValue};
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::{Function, Operand};
use fol_abi::{AbiScalar, AbiType, AbiTypeId, AbiTypeTable};
use fol_lower::{LoweredType, LoweredTypeId};

fn load64(b: &mut FnBuilder, reg: u8, base: u8, offset: i64) {
    b.emit2(
        "mov",
        Operand::Reg(reg64(reg)),
        Operand::Mem(mem_base(base, offset, Some(64))),
    );
}

fn load_slot(b: &mut FnBuilder, reg: u8, slot: i64) {
    load64(b, reg, RBP, slot);
}

fn test64(b: &mut FnBuilder, reg: u8) {
    b.emit2("test", Operand::Reg(reg64(reg)), Operand::Reg(reg64(reg)));
}

/// What goes back into C's memory when a call succeeds.
#[derive(Clone, Copy)]
pub(super) enum WriteBack {
    Nothing,
    /// The elements of a list, each of this many bytes.
    Elements(u64),
    /// One value of this type.
    Value(AbiTypeId),
}

/// A value that the wrapper keeps in its frame while FOL borrows it.
pub(super) struct LentValue {
    pub param: usize,
    /// Where the value starts, relative to `rbp`.
    pub slot: i64,
    pub type_id: LoweredTypeId,
    /// The C argument.
    pub c_slot: i64,
    /// What C gets back after the call.
    pub written_back: WriteBack,
    /// Whether the value has memory of its own.
    pub is_owned: bool,
}

/// Whether some bytes of a type are no value of it.
fn has_invalid_bytes(table: &AbiTypeTable, id: AbiTypeId) -> bool {
    match table.get(id) {
        Some(AbiType::Scalar(AbiScalar::Int(_) | AbiScalar::Float(_)) | AbiType::Void) => false,
        Some(AbiType::Record { fields, .. }) => fields
            .iter()
            .any(|field| has_invalid_bytes(table, field.type_id)),
        Some(AbiType::Array { element, .. }) => has_invalid_bytes(table, *element),
        _ => true,
    }
}

/// Fails the build when FOL and C place a list's elements differently.
pub(super) fn require_same_layout(
    ctx: &mut ModuleContext<'_>,
    table: &AbiTypeTable,
    c_type: AbiTypeId,
    type_id: LoweredTypeId,
) -> BackendResult<()> {
    let differs = |what: &str| {
        BackendError::new(
            BackendErrorKind::Unsupported,
            format!("FOL and C place {what} differently, so it cannot be a list element for C"),
        )
    };
    let (size, align) = abi_type_size_align(table, c_type)?;
    let layout = ctx.layout.layout_of(type_id)?;
    if (layout.size, layout.align.max(1)) != (size, align) {
        return Err(differs(&table.short_name(c_type)));
    }
    if let Some(AbiType::Record { name, fields, .. }) = table.get(c_type) {
        let c_places = fol_abi::record_layout(table, c_type)
            .map_err(|e| BackendError::new(BackendErrorKind::InvalidInput, e.to_string()))?;
        let places = ctx.layout.record_layout(type_id)?;
        for (field, place) in fields.iter().zip(&c_places.fields) {
            let found = places.field(&field.name);
            let found = found.filter(|found| found.offset == place.offset);
            let found = found.ok_or_else(|| differs(name))?.type_id;
            require_same_layout(ctx, table, field.type_id, found)?;
        }
    }
    Ok(())
}

/// The element type of a list, behind a loan or not.
pub(super) fn element_type(
    ctx: &ModuleContext<'_>,
    list: LoweredTypeId,
) -> BackendResult<LoweredTypeId> {
    let resolved = ctx.layout.resolve_type_id(list)?;
    match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Borrowed { inner, .. }) => element_type(ctx, *inner),
        Some(LoweredType::Vector { element_type }) => Ok(*element_type),
        other => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("expected a list at the C boundary, found {other:?}"),
        )),
    }
}

/// Runs `body` for each of the elements that start at `[rbx]`. `body` keeps
/// `rbx`, and leaves for `invalid` only through the label it is given.
fn emit_each(
    b: &mut FnBuilder,
    stride: u64,
    invalid: &str,
    count: impl FnOnce(&mut FnBuilder),
    body: impl FnOnce(&mut FnBuilder, &str) -> BackendResult<()>,
) -> BackendResult<()> {
    let again = b.fresh_label("each");
    let failed = b.fresh_label("each_failed");
    let done = b.fresh_label("each_done");
    count(b);
    b.emit1("push", Operand::Reg(reg64(RBX)));
    b.emit1("push", Operand::Reg(reg64(RAX)));
    b.label(again.clone());
    b.emit2(
        "cmp",
        Operand::Mem(mem_base(RSP, 0, Some(64))),
        Operand::Imm(0),
    );
    b.jcc_label("je", done.clone());
    body(b, &failed)?;
    b.emit2("add", Operand::Reg(reg64(RBX)), Operand::Imm(stride as i64));
    b.emit2(
        "sub",
        Operand::Mem(mem_base(RSP, 0, Some(64))),
        Operand::Imm(1),
    );
    b.jmp_label(again);
    b.label(failed);
    b.emit_add_rsp(8);
    b.emit1("pop", Operand::Reg(reg64(RBX)));
    b.jmp_label(invalid);
    b.label(done);
    b.emit_add_rsp(8);
    b.emit1("pop", Operand::Reg(reg64(RBX)));
    Ok(())
}

/// Checks the `{ptr, len}` at `[rbx]` and every element behind it.
pub(super) fn emit_validate_slice(
    b: &mut FnBuilder,
    table: &AbiTypeTable,
    element: AbiTypeId,
    invalid: &str,
) -> BackendResult<()> {
    let (size, align) = abi_type_size_align(table, element)?;
    let done = b.fresh_label("slice_ok");
    load64(b, RSI, RBX, 8);
    test64(b, RSI);
    b.jcc_label("jz", done.clone());
    b.mov_ri(RAX, i64::MAX / size.max(1) as i64);
    b.emit2("cmp", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RAX)));
    b.jcc_label("ja", invalid);
    load64(b, RDI, RBX, 0);
    test64(b, RDI);
    b.jcc_label("jz", invalid);
    emit_require_aligned(b, RDI, align, invalid);
    if has_invalid_bytes(table, element) {
        b.emit1("push", Operand::Reg(reg64(RBX)));
        b.emit_sub_rsp(8);
        let failed = b.fresh_label("slice_bad");
        b.mov_rr(RAX, RSI);
        b.mov_rr(RBX, RDI);
        emit_each(
            b,
            size,
            &failed,
            |_| {},
            |b, failed| emit_inbound_validate(b, table, element, failed),
        )?;
        b.emit_add_rsp(8);
        b.emit1("pop", Operand::Reg(reg64(RBX)));
        b.jmp_label(done.clone());
        b.label(failed);
        b.emit_add_rsp(8);
        b.emit1("pop", Operand::Reg(reg64(RBX)));
        b.jmp_label(invalid);
    }
    b.label(done);
    Ok(())
}

/// Checks the address in the frame at `slot`, and the value of `target` there.
pub(super) fn emit_validate_lent(
    b: &mut FnBuilder,
    table: &AbiTypeTable,
    target: AbiTypeId,
    slot: i64,
    invalid: &str,
) -> BackendResult<()> {
    let (_, align) = abi_type_size_align(table, target)?;
    load_slot(b, RBX, slot);
    test64(b, RBX);
    b.jcc_label("jz", invalid);
    emit_require_aligned(b, RBX, align, invalid);
    emit_inbound_validate(b, table, target, invalid)
}

/// Checks each element of the array at `[rbx]`.
pub(super) fn emit_validate_array(
    b: &mut FnBuilder,
    table: &AbiTypeTable,
    element: AbiTypeId,
    len: u64,
    invalid: &str,
) -> BackendResult<()> {
    if !has_invalid_bytes(table, element) {
        return Ok(());
    }
    let (size, _) = abi_type_size_align(table, element)?;
    let count = |b: &mut FnBuilder| b.mov_ri(RAX, len as i64);
    emit_each(b, size, invalid, count, |b, failed| {
        emit_inbound_validate(b, table, element, failed)
    })
}

fn emit_require_aligned(b: &mut FnBuilder, reg: u8, align: u64, invalid: &str) {
    if align > 1 {
        b.mov_ri(RCX, (align - 1) as i64);
        b.emit2("test", Operand::Reg(reg64(reg)), Operand::Reg(reg64(RCX)));
        b.jcc_label("jnz", invalid);
    }
}

/// Copies the elements of the `{ptr, len}` at `[rbx]` into a list at `[r12]`.
pub(super) fn emit_copy_slice(
    b: &mut FnBuilder,
    table: &AbiTypeTable,
    element: AbiTypeId,
) -> BackendResult<()> {
    let (size, align) = abi_type_size_align(table, element)?;
    load64(b, RDI, RBX, 0);
    load64(b, RSI, RBX, 8);
    b.mov_ri(RDX, size as i64);
    b.mov_ri(RCX, align as i64);
    b.mov_rr(R8, R12);
    b.call_sym("fol_rt_foreign_buffer_copy");
    Ok(())
}

/// Makes a list header at `[r12]` for the elements that the `{ptr, len}` at
/// `[rbx]` names, which stay where they are.
pub(super) fn emit_lend_slice(b: &mut FnBuilder, align: u64) {
    let named = b.fresh_label("slice_named");
    load64(b, RAX, RBX, 0);
    load64(b, RCX, RBX, 8);
    test64(b, RAX);
    b.jcc_label("jnz", named.clone());
    b.mov_ri(RAX, align.max(1) as i64);
    b.label(named);
    b.store_gpr_to_mem(R12, 0, RAX, 8);
    b.store_gpr_to_mem(R12, 8, RCX, 8);
    b.store_gpr_to_mem(R12, 16, RCX, 8);
}

/// Ends the loans of a call: a list that FOL changed goes back to C, and what
/// the wrapper allocated is dropped.
pub(super) fn emit_end_loans(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    artifact: &str,
    table: &AbiTypeTable,
    lent: &[LentValue],
    returned: bool,
) -> BackendResult<()> {
    for value in lent {
        if let (WriteBack::Elements(size), true) = (value.written_back, returned) {
            load_slot(b, RDI, value.c_slot);
            load_slot(b, RSI, value.slot);
            b.mov_ri(RDX, size as i64);
            b.emit2(
                "imul",
                Operand::Reg(reg64(RDX)),
                Operand::Mem(mem_rbp(value.slot + 8, Some(64))),
            );
            b.call_sym("__fol_rt_move");
        }
        if let (WriteBack::Value(target), true) = (value.written_back, returned) {
            // A plain value has nothing to allocate, so this cannot fail.
            let unreached = b.fresh_label("lent_failed");
            b.lea_rbp(RBX, value.slot);
            load_slot(b, R12, value.c_slot);
            let type_id = value.type_id;
            emit_outbound_convert(ctx, b, artifact, table, target, type_id, &unreached)?;
            b.label(unreached);
        }
        if value.is_owned && type_needs_drop(ctx, value.type_id)? {
            let drop_sym = ctx.queue_drop_type(value.type_id)?;
            b.lea_rbp(RDI, value.slot);
            b.call_sym(drop_sym);
        }
    }
    Ok(())
}

/// Faults when a routine changed the length of a list that C lent: each pair is
/// the place of the list and of its first length, from `rbx`.
pub(super) fn emit_require_lengths(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    fixed: &[(u64, u64)],
) {
    for &(list, length) in fixed {
        let same = b.fresh_label("same_length");
        load64(b, RAX, RBX, list as i64);
        load64(b, RCX, RAX, 8);
        b.emit2(
            "cmp",
            Operand::Reg(reg64(RCX)),
            Operand::Mem(mem_base(RBX, length as i64, Some(64))),
        );
        b.jcc_label("je", same.clone());
        let text = "fol interop fault: a routine changed the length of a list that C lent";
        emit_fault(ctx, b, text);
        b.label(same);
    }
}

/// The registry domain of one kind of value that C releases.
pub(super) fn owned_domain(artifact: &str, table: &AbiTypeTable, id: AbiTypeId) -> u64 {
    abi_handle_domain_id(artifact, &format!("free::{}", table.short_name(id)))
}

/// Hands the text or list at `[rbx]` to C as a `{ptr, len}` at `[r12]`, in a
/// block of its own, and drops the FOL value.
pub(super) fn emit_give_owned(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    artifact: &str,
    table: &AbiTypeTable,
    id: AbiTypeId,
    type_id: LoweredTypeId,
    internal: &str,
) -> BackendResult<()> {
    let (size, align) = owned_element(ctx, table, id, type_id)?;
    b.mov_ri(RDI, owned_domain(artifact, table, id) as i64);
    load64(b, RSI, RBX, 0);
    b.mov_ri(RDX, size as i64);
    b.emit2(
        "imul",
        Operand::Reg(reg64(RDX)),
        Operand::Mem(mem_base(RBX, 8, Some(64))),
    );
    b.mov_ri(RCX, align as i64);
    b.call_sym("fol_rt_abi_buffer_adopt");
    b.store_gpr_to_mem(R12, 0, RAX, 8);
    load64(b, RCX, RBX, 8);
    b.store_gpr_to_mem(R12, 8, RCX, 8);
    emit_drop_at_rbx(ctx, b, type_id)?;
    load64(b, RAX, R12, 0);
    test64(b, RAX);
    b.jcc_label("jz", internal);
    Ok(())
}

fn owned_element(
    ctx: &mut ModuleContext<'_>,
    table: &AbiTypeTable,
    id: AbiTypeId,
    type_id: LoweredTypeId,
) -> BackendResult<(u64, u64)> {
    match table.get(id) {
        Some(AbiType::OwnedSlice { element }) => {
            let fol_element = element_type(ctx, type_id)?;
            require_same_layout(ctx, table, *element, fol_element)?;
            abi_type_size_align(table, *element)
        }
        _ => Ok((1, 1)),
    }
}

fn emit_drop_at_rbx(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
) -> BackendResult<()> {
    if type_needs_drop(ctx, type_id)? {
        let drop_sym = ctx.queue_drop_type(type_id)?;
        b.mov_rr(RDI, RBX);
        b.call_sym(drop_sym);
    }
    Ok(())
}

/// The places of a caller's buffer: its address, its capacity, and where the
/// length goes.
#[derive(Clone, Copy)]
pub(super) struct CallerBuffer {
    pub address: i64,
    pub capacity: i64,
    pub length: i64,
}

impl CallerBuffer {
    /// Checks the buffer before anything runs. One of no capacity only asks for
    /// the length.
    pub fn emit_validate(&self, b: &mut FnBuilder, align: u64, invalid: &str) {
        load_slot(b, RAX, self.length);
        test64(b, RAX);
        b.jcc_label("jz", invalid);
        emit_require_aligned(b, RAX, 8, invalid);
        let done = b.fresh_label("buffer_ok");
        load_slot(b, RCX, self.capacity);
        test64(b, RCX);
        b.jcc_label("jz", done.clone());
        load_slot(b, RAX, self.address);
        test64(b, RAX);
        b.jcc_label("jz", invalid);
        emit_require_aligned(b, RAX, align, invalid);
        b.label(done);
    }

    /// Writes the text or list at `[rbx]`, drops it, and goes to `too_small`
    /// when it does not fit. The length is told either way.
    pub fn emit_fill(
        &self,
        ctx: &mut ModuleContext<'_>,
        b: &mut FnBuilder,
        table: &AbiTypeTable,
        id: AbiTypeId,
        type_id: LoweredTypeId,
        too_small: &str,
    ) -> BackendResult<()> {
        let (size, _) = owned_element(ctx, table, id, type_id)?;
        let no_room = b.fresh_label("buffer_full");
        let done = b.fresh_label("buffer_done");
        load64(b, RCX, RBX, 8);
        load_slot(b, RAX, self.length);
        b.store_gpr_to_mem(RAX, 0, RCX, 8);
        b.emit2(
            "cmp",
            Operand::Reg(reg64(RCX)),
            Operand::Mem(mem_rbp(self.capacity, Some(64))),
        );
        b.jcc_label("ja", no_room.clone());
        load_slot(b, RDI, self.address);
        load64(b, RSI, RBX, 0);
        b.mov_ri(RDX, size as i64);
        b.emit2("imul", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
        b.call_sym("__fol_rt_move");
        emit_drop_at_rbx(ctx, b, type_id)?;
        b.jmp_label(done.clone());
        b.label(no_room);
        emit_drop_at_rbx(ctx, b, type_id)?;
        b.jmp_label(too_small);
        b.label(done);
        Ok(())
    }
}

/// The routine that releases one kind of value: it takes the `{ptr, len}` that
/// C received. A null address is nothing to release.
pub(super) fn emit_release_routine(
    ctx: &mut ModuleContext<'_>,
    symbol: &str,
    domain: u64,
) -> Function {
    let word = |offset| CPart {
        offset,
        bytes: 8,
        float: false,
    };
    let shape = CShape {
        params: vec![CValue::aggregate(16, 8, vec![word(0), word(8)])],
        result: Some(CValue::scalar(4, false)),
    };
    ctx.c_boundary.add_entry(symbol, shape, true);
    let mut b = FnBuilder::new(symbol);
    let nothing = b.fresh_label("nothing");
    let refused = b.fresh_label("refused");
    b.emit_prologue(0);
    test64(&mut b, RDI);
    b.jcc_label("jz", nothing.clone());
    b.mov_rr(RSI, RDI);
    b.mov_ri(RDI, domain as i64);
    b.call_sym("fol_rt_abi_buffer_free");
    b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
    b.jcc_label("jz", refused.clone());
    b.label(nothing);
    b.mov_ri(RAX, STATUS_OK);
    b.jmp_label(b.epilogue_label.clone());
    b.label(refused);
    b.mov_ri(RAX, STATUS_INVALID_ARGUMENT);
    b.emit_epilogue(0);
    make_asma_function(symbol.to_string(), true, b.items)
}

/// Copies the array at `[rbx]` to `[r12]`, whose elements lie alike in FOL and C.
pub(super) fn emit_same_array(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    table: &AbiTypeTable,
    id: AbiTypeId,
    type_id: LoweredTypeId,
) -> BackendResult<()> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let element_type = match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Array { element_type, .. }) => *element_type,
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("expected an array at the C boundary, found {other:?}"),
            ))
        }
    };
    if let Some(AbiType::Array { element, .. }) = table.get(id) {
        require_same_layout(ctx, table, *element, element_type)?;
    }
    let (size, _) = abi_type_size_align(table, id)?;
    b.emit_copy_bytes(R12, RBX, size);
    Ok(())
}
