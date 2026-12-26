//! Default values of types that own memory from the start. Zeroed storage is
//! the default value of every other type.

use super::emit::{mem_base, reg64, FnBuilder, R12, RAX, RBX, RDI, RSI, RSP};
use super::instr::RoutineEmitter;
use super::{make_asma_function, ModuleContext};
use crate::direct::layout::align_up;
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::{Function, Operand};
use fol_lower::{LoweredType, LoweredTypeId};

/// Emits the routine that turns zeroed storage at `[rdi]` into the default value
/// of `type_id`. Pointers that are set stay as they are.
pub fn emit_default_type_fn(
    ctx: &mut ModuleContext<'_>,
    type_id: LoweredTypeId,
) -> BackendResult<Function> {
    let sym = ModuleContext::default_type_symbol(type_id);
    let mut b = FnBuilder::new(sym.clone());
    b.emit_prologue(0);
    b.mov_rr(RBX, RDI);
    let done = b.fresh_label("dflt_done");
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    match ctx.workspace.type_table().get(resolved).cloned() {
        Some(LoweredType::Owned { inner: target }) => {
            emit_default_target(ctx, &mut b, target, "fol_rt_alloc", &done)?;
        }
        Some(LoweredType::Pointer {
            target,
            shared,
            sync,
            ..
        }) => {
            let alloc = match (shared, sync) {
                (true, true) => "fol_rt_arc_new",
                (true, false) => "fol_rt_rc_new",
                (false, _) => "fol_rt_alloc",
            };
            emit_default_target(ctx, &mut b, target, alloc, &done)?;
        }
        Some(LoweredType::Record { .. }) => {
            for field in ctx.layout.record_layout(type_id)?.fields {
                emit_default_value_at(ctx, &mut b, field.type_id, RBX, field.offset as i64)?;
            }
        }
        Some(LoweredType::Entry { .. }) => {
            let entry = ctx.layout.entry_layout(type_id)?;
            let payload = entry
                .variants
                .iter()
                .find(|variant| variant.tag == 0)
                .and_then(|variant| variant.payload_type);
            if let Some(payload) = payload {
                b.emit2(
                    "cmp",
                    Operand::Mem(mem_base(RBX, 0, Some(64))),
                    Operand::Imm(0),
                );
                b.jcc_label("jne", done.clone());
                emit_default_value_at(ctx, &mut b, payload, RBX, entry.payload_offset as i64)?;
            }
        }
        Some(LoweredType::Array {
            element_type,
            size: Some(size),
        }) => {
            let stride = ctx.layout.layout_of(element_type)?.stride();
            let next = b.fresh_label("dflt_next");
            b.mov_ri(R12, size as i64);
            b.label(next.clone());
            emit_default_value_at(ctx, &mut b, element_type, RBX, 0)?;
            b.lea_base(RBX, RBX, stride as i64);
            b.emit2("sub", Operand::Reg(reg64(R12)), Operand::Imm(1));
            b.jcc_label("jnz", next);
        }
        other => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("zeroed storage is already the default value of {other:?}"),
            ));
        }
    }
    b.label(done);
    b.emit_epilogue(0);
    Ok(make_asma_function(sym, false, b.items))
}

/// Points the null pointer at `[rbx]` to a new default value of `target`.
fn emit_default_target(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    target: LoweredTypeId,
    alloc: &str,
    done: &str,
) -> BackendResult<()> {
    let layout = ctx.layout.layout_of(target)?;
    b.emit2(
        "cmp",
        Operand::Mem(mem_base(RBX, 0, Some(64))),
        Operand::Imm(0),
    );
    b.jcc_label("jne", done.to_string());
    b.mov_ri(RDI, layout.size as i64);
    b.mov_ri(RSI, layout.align.max(1) as i64);
    b.call_sym(alloc);
    b.store_gpr_to_mem(RBX, 0, RAX, 8);
    emit_default_value_at(ctx, b, target, RAX, 0)
}

/// Completes zeroed storage at `[base + disp]` to the default value of `type_id`.
/// Emits nothing where zero is that value.
pub fn emit_default_value_at(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    type_id: LoweredTypeId,
    base: u8,
    disp: i64,
) -> BackendResult<()> {
    if ctx.layout.default_allocates(type_id)? {
        let sym = ctx.queue_default_type(type_id)?;
        b.lea_base(RDI, base, disp);
        b.call_sym(sym);
    }
    Ok(())
}

/// Like `emit_default_value_at` between two instructions of a routine, whose
/// floating-point locals keep their registers.
pub fn emit_default_local_at(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    type_id: LoweredTypeId,
    base: u8,
    disp: i64,
) -> BackendResult<()> {
    let mut live: Vec<(u8, u16)> = em.regalloc.xmm_bindings.values().copied().collect();
    live.sort_unstable();
    live.dedup();
    let saved = align_up(live.len() as u64 * 8, 16);
    if saved > 0 {
        em.b.emit_sub_rsp(saved);
    }
    for (slot, &(xmm, bits)) in live.iter().enumerate() {
        em.b.store_xmm_to_mem(RSP, slot as i64 * 8, xmm, bits);
    }
    emit_default_value_at(ctx, &mut em.b, type_id, base, disp)?;
    for (slot, &(xmm, bits)) in live.iter().enumerate() {
        em.b.load_xmm_from_mem(xmm, RSP, slot as i64 * 8, bits);
    }
    if saved > 0 {
        em.b.emit_add_rsp(saved);
    }
    Ok(())
}
