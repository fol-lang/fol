//! The C boundary of a library for a target without an operating system.
//!
//! C passes a record like the words it consists of, so every C signature here
//! is an ordinary function type.

use super::encode::{BlockType, FuncType, ValType, WasmBody};
use super::instr::WasmRoutineEmitter;
use super::{WasmModuleContext, FUNC_MEMCPY};
use crate::direct::layout::{TypeLayout, ValueClass, CAPTURE_BYTES};
use crate::{BackendError, BackendErrorKind, BackendResult};
use fol_abi::{
    AbiErrorContract, AbiScalar, AbiType, AbiTypeId, AbiTypeTable, FieldRead, FieldReadKind,
    ForeignRoutine, HandleRole, ImportErrorConvention, ImportedRoutine, LinkedImport,
};
use fol_lower::{
    LoweredForeignCall, LoweredInstr, LoweredLocalId, LoweredRoutineType, LoweredType,
    LoweredTypeId,
};
use fol_types::FloatWidth;

const STATUS_OK: i32 = 0;
const STATUS_REPORT: i32 = 1;
const STATUS_INVALID_ARGUMENT: i32 = -1;

/// Callbacks that one call site can have registered at the same time.
const SLOTS: u32 = 4;
const SLOT_CLAIMED: u32 = 0;
const SLOT_TOKEN: u32 = 4;
const SLOT_ACTIVE: u32 = 8;
const SLOT_ROUTINE: u32 = 16;
const ROUTINE_BYTES: u32 = 8 + CAPTURE_BYTES as u32;
const SLOT_BYTES: u32 = SLOT_ROUTINE + ROUTINE_BYTES;

/// Scratch memory of a foreign call: the out cell, the raw result, and one
/// word for each argument that is passed by address.
const OUT_CELL: u32 = 0;
const RETURNED: u32 = 8;
const ADDRESSED: u32 = 16;

fn unsupported(symbol: &str, detail: impl std::fmt::Display) -> BackendError {
    BackendError::new(
        BackendErrorKind::Unsupported,
        format!("freestanding C archive: '{symbol}' {detail}"),
    )
}

/// How C holds a scalar.
fn scalar_layout(symbol: &str, scalar: &AbiScalar) -> BackendResult<TypeLayout> {
    let (size, class) = match scalar {
        AbiScalar::Bool => (1, ValueClass::Bool),
        AbiScalar::Char => (4, ValueClass::Char),
        AbiScalar::Float(FloatWidth::F32) => (4, ValueClass::Float { bits: 32 }),
        AbiScalar::Float(_) => (8, ValueClass::Float { bits: 64 }),
        AbiScalar::Int(width) => {
            let bits = width.bits().unwrap_or(32);
            if bits > 64 {
                return Err(unsupported(symbol, "uses a 128-bit integer"));
            }
            let signed = width.is_signed();
            (u64::from(bits) / 8, ValueClass::Int { signed, bits })
        }
    };
    Ok(TypeLayout {
        size,
        align: size,
        class,
    })
}

fn word_type(layout: TypeLayout) -> ValType {
    super::val_type_for_layout(layout).unwrap_or(ValType::I32)
}

/// The words that carry one C argument.
fn argument_types(
    symbol: &str,
    table: &AbiTypeTable,
    id: AbiTypeId,
) -> BackendResult<Vec<ValType>> {
    match table.get(id) {
        Some(AbiType::Scalar(scalar)) => Ok(vec![word_type(scalar_layout(symbol, scalar)?)]),
        Some(AbiType::Record { .. }) => {
            let (size, align) = record_size(symbol, table, id)?;
            Ok(if align == 8 {
                vec![ValType::I64; size as usize / 8]
            } else {
                vec![ValType::I32; size.div_ceil(4) as usize]
            })
        }
        _ => Ok(vec![ValType::I32]),
    }
}

fn record_size(symbol: &str, table: &AbiTypeTable, id: AbiTypeId) -> BackendResult<(u32, u32)> {
    let record = fol_abi::record_layout(table, id).map_err(|error| unsupported(symbol, error))?;
    if record.align > 8 {
        return Err(unsupported(symbol, "uses a record aligned past 8 bytes"));
    }
    Ok((record.size as u32, record.align as u32))
}

/// One scalar inside a value, at its places in C's and in FOL's layout.
struct Leaf {
    c_offset: u32,
    fol_offset: u32,
    layout: TypeLayout,
}

fn leaves(
    ctx: &mut WasmModuleContext<'_>,
    symbol: &str,
    table: &AbiTypeTable,
    id: AbiTypeId,
    fol_type: LoweredTypeId,
    at: (u32, u32),
    found: &mut Vec<Leaf>,
) -> BackendResult<()> {
    match table.get(id) {
        Some(AbiType::Scalar(scalar)) => {
            let layout = scalar_layout(symbol, scalar)?;
            if ctx.layout.layout_of(fol_type)?.size != layout.size {
                return Err(unsupported(symbol, "has a scalar of another size in FOL"));
            }
            found.push(Leaf {
                c_offset: at.0,
                fol_offset: at.1,
                layout,
            });
            Ok(())
        }
        Some(AbiType::Record { fields, .. }) => {
            let c_record =
                fol_abi::record_layout(table, id).map_err(|error| unsupported(symbol, error))?;
            let fol_record = ctx.layout.record_layout(fol_type)?;
            for (field, place) in fields.iter().zip(&c_record.fields) {
                let own = fol_record.field(&field.name).ok_or_else(|| {
                    unsupported(symbol, format!("has no FOL field '{}'", field.name))
                })?;
                leaves(
                    ctx,
                    symbol,
                    table,
                    field.type_id,
                    own.type_id,
                    (at.0 + place.offset as u32, at.1 + own.offset as u32),
                    found,
                )?;
            }
            Ok(())
        }
        _ => Err(unsupported(
            symbol,
            "exchanges a value that is not plain data",
        )),
    }
}

/// Loads a scalar from the address on the stack in its own width.
fn load_scalar(b: &mut WasmBody, layout: TypeLayout, offset: u32) {
    match (layout.class, layout.size) {
        (ValueClass::Float { bits: 32 }, _) => b.f32_load(offset),
        (ValueClass::Float { .. }, _) => b.f64_load(offset),
        (ValueClass::Int { signed: true, .. }, 1) => b.i32_load8_s(offset),
        (ValueClass::Int { signed: true, .. }, 2) => b.i32_load16_s(offset),
        (_, 1) => b.i32_load8_u(offset),
        (_, 2) => b.i32_load16_u(offset),
        (_, 4) => b.i32_load(offset),
        _ => b.i64_load(offset),
    }
}

/// Stores the scalar on the stack at the address below it.
fn store_scalar(b: &mut WasmBody, layout: TypeLayout, offset: u32) {
    match (layout.class, layout.size) {
        (ValueClass::Float { bits: 32 }, _) => b.f32_store(offset),
        (ValueClass::Float { .. }, _) => b.f64_store(offset),
        (_, 1) => b.i32_store8(offset),
        (_, 2) => b.i32_store16(offset),
        (_, 4) => b.i32_store(offset),
        _ => b.i64_store(offset),
    }
}

/// Runs `then` when the condition on the stack holds.
fn when(b: &mut WasmBody, then: impl FnOnce(&mut WasmBody)) {
    b.if_block(BlockType::Empty);
    then(b);
    b.end();
}

fn trap_when(b: &mut WasmBody) {
    when(b, WasmBody::unreachable);
}

fn refuse_argument(b: &mut WasmBody) {
    b.i32_const(STATUS_INVALID_ARGUMENT);
    b.ret();
}

/// Returns early when the scalar that `load` pushes is no FOL value.
fn check_scalar(b: &mut WasmBody, layout: TypeLayout, load: impl Fn(&mut WasmBody)) {
    match layout.class {
        ValueClass::Bool => {
            load(b);
            b.i32_const(1);
            b.i32_gt_u();
            when(b, refuse_argument);
        }
        ValueClass::Char => {
            load(b);
            b.i32_const(0x10ffff);
            b.i32_gt_u();
            load(b);
            b.i32_const(0xd800);
            b.i32_sub();
            b.i32_const(0x800);
            b.i32_lt_u();
            b.i32_or();
            when(b, refuse_argument);
        }
        _ => {}
    }
}

/// How a wrapper hands one parameter to the FOL routine.
enum Argument {
    Scalar(u32),
    Record(u32),
}

struct OutValue {
    pointer: u32,
    leaves: Vec<Leaf>,
}

/// Defines the C function that calls an exported routine.
pub(super) fn emit_export(
    ctx: &mut WasmModuleContext<'_>,
    table: &AbiTypeTable,
    export: &ForeignRoutine,
) -> BackendResult<u32> {
    let symbol = export.symbol.as_str();
    let (_, routine) =
        crate::abi::surface::find_exported_routine_in_workspace(ctx.workspace, &export.fol_path)
            .ok_or_else(|| unsupported(symbol, "names a routine that does not exist"))?;
    let callee = ctx.routine_func_idx(routine.id)?;
    let sig = ctx.routine_sig(routine.id)?;
    let Some(LoweredType::Routine(signature)) = routine
        .signature
        .and_then(|id| ctx.workspace.type_table().get(id))
        .cloned()
    else {
        return Err(unsupported(symbol, "has no routine signature"));
    };
    if sig.params.len() != export.parameters.len() {
        return Err(unsupported(symbol, "takes other parameters in FOL"));
    }

    let mut params = Vec::new();
    let mut firsts = Vec::new();
    for parameter in &export.parameters {
        firsts.push(params.len() as u32);
        params.extend(argument_types(symbol, table, parameter.type_id)?);
    }
    let mut out_value = |ctx: &mut WasmModuleContext<'_>, id, fol_type| {
        let mut found = Vec::new();
        leaves(ctx, symbol, table, id, fol_type, (0, 0), &mut found)?;
        params.push(ValType::I32);
        Ok::<_, BackendError>(OutValue {
            pointer: params.len() as u32 - 1,
            leaves: found,
        })
    };
    let result = match (table.get(export.result), signature.return_type) {
        (Some(AbiType::Void), _) => None,
        (_, Some(own)) => Some(out_value(ctx, export.result, own)?),
        _ => return Err(unsupported(symbol, "returns nothing in FOL")),
    };
    let error = match (&export.error, signature.error_type) {
        (AbiErrorContract::Recoverable { error_type }, Some(own)) => {
            Some(out_value(ctx, *error_type, own)?)
        }
        (AbiErrorContract::Infallible, None) => None,
        _ => return Err(unsupported(symbol, "reports errors differently in FOL")),
    };

    let mut b = WasmBody::new(params.len() as u32);
    let frame = b.add_local(ValType::I32);
    let direct = sig.return_wasm_type.map(|kind| b.add_local(kind));

    // The frame holds each record in both layouts, then the returned aggregate.
    let mut size = 0u32;
    let mut arguments = Vec::new();
    let mut records = Vec::new();
    for ((parameter, own), &first) in export.parameters.iter().zip(&sig.params).zip(&firsts) {
        let id = parameter.type_id;
        if !own.by_ptr {
            arguments.push(Argument::Scalar(first));
            continue;
        }
        let mut found = Vec::new();
        leaves(ctx, symbol, table, id, own.type_id, (0, 0), &mut found)?;
        let words = argument_types(symbol, table, id)?;
        let given = size.next_multiple_of(8);
        let converted = (given + 8 * words.len() as u32).next_multiple_of(8);
        size = converted + own.layout.size as u32;
        arguments.push(Argument::Record(converted));
        records.push((first, words, given, converted, found));
    }
    let returned = size.next_multiple_of(8);
    if sig.has_sret {
        size = returned + sig.return_layout.size as u32;
    }
    if size > 0 {
        b.reserve(size.next_multiple_of(8));
        b.local_set(frame);
    }

    for out in result.iter().chain(&error) {
        let align = out.leaves.iter().map(|leaf| leaf.layout.align).max();
        b.local_get(out.pointer);
        b.i32_eqz();
        b.local_get(out.pointer);
        b.i32_const(align.unwrap_or(1) as i32 - 1);
        b.i32_and();
        b.i32_or();
        when(&mut b, refuse_argument);
    }
    for (parameter, argument) in export.parameters.iter().zip(&arguments) {
        let (Some(AbiType::Scalar(scalar)), Argument::Scalar(local)) =
            (table.get(parameter.type_id), argument)
        else {
            continue;
        };
        check_scalar(&mut b, scalar_layout(symbol, scalar)?, |b| {
            b.local_get(*local)
        });
    }
    for (first, words, given, converted, found) in &records {
        let mut offset = *given;
        for (index, word) in words.iter().enumerate() {
            b.local_get(frame);
            b.local_get(first + index as u32);
            if *word == ValType::I64 {
                b.i64_store(offset);
                offset += 8;
            } else {
                b.i32_store(offset);
                offset += 4;
            }
        }
        for leaf in found {
            let load = |b: &mut WasmBody| {
                b.local_get(frame);
                load_scalar(b, leaf.layout, given + leaf.c_offset);
            };
            check_scalar(&mut b, leaf.layout, load);
            b.local_get(frame);
            load(&mut b);
            store_scalar(&mut b, leaf.layout, converted + leaf.fol_offset);
        }
    }

    if sig.has_sret {
        b.local_get(frame);
        b.i32_const(returned as i32);
        b.i32_add();
    }
    for argument in &arguments {
        match argument {
            Argument::Scalar(local) => b.local_get(*local),
            Argument::Record(offset) => {
                b.local_get(frame);
                b.i32_const(*offset as i32);
                b.i32_add();
            }
        }
    }
    b.call(callee);
    if let Some(local) = direct {
        b.local_set(local);
    }

    let copy_out = |b: &mut WasmBody, out: &OutValue, from: u32| {
        for leaf in &out.leaves {
            b.local_get(out.pointer);
            match direct {
                Some(local) => b.local_get(local),
                None => {
                    b.local_get(frame);
                    load_scalar(b, leaf.layout, from + leaf.fol_offset);
                }
            }
            store_scalar(b, leaf.layout, leaf.c_offset);
        }
    };
    let payload = sig
        .recover_layout
        .as_ref()
        .map_or(returned, |recover| returned + recover.payload_offset as u32);
    if let Some(error) = &error {
        b.local_get(frame);
        b.i32_load8_u(returned);
        when(&mut b, |b| {
            copy_out(b, error, payload);
            b.i32_const(STATUS_REPORT);
            b.ret();
        });
    }
    if let Some(result) = &result {
        copy_out(&mut b, result, payload);
    }
    b.i32_const(STATUS_OK);

    let kind = ctx.builder.intern_type(FuncType {
        params,
        results: vec![ValType::I32],
    });
    let index = ctx.builder.reserve_func(kind);
    ctx.builder.define_func_body(index, b.finish());
    ctx.named.insert(index, symbol.to_string());
    Ok(index)
}

/// The scratch bytes that calling this import takes.
pub(super) fn scratch_bytes(ctx: &WasmModuleContext<'_>, call: &LoweredForeignCall) -> u32 {
    let count = ctx
        .imports
        .and_then(|set| set.import(&call.alias))
        .and_then(|import| import.interface.routine(&call.adapter))
        .map_or(0, |routine| routine.parameters.len());
    ADDRESSED + 4 * count as u32
}

/// The number of a function that another object or the support code defines.
fn external(
    ctx: &mut WasmModuleContext<'_>,
    symbol: &str,
    signature: FuncType,
) -> BackendResult<u32> {
    let kind = ctx.builder.intern_type(signature);
    if let Some(&(known, index)) = ctx.externals.get(symbol) {
        if known != kind {
            return Err(unsupported(symbol, "is imported with two signatures"));
        }
        return Ok(index);
    }
    let index = ctx.builder.reserve_func(kind);
    ctx.externals.insert(symbol.to_string(), (kind, index));
    ctx.named.insert(index, symbol.to_string());
    Ok(index)
}

fn words(count: usize) -> Vec<ValType> {
    vec![ValType::I32; count]
}

/// The support functions that keep C callbacks and the routines behind them.
#[derive(Debug, Clone, Copy)]
pub(super) struct CallbackSupport {
    add: u32,
    enter: u32,
    leave: u32,
    remove: u32,
}

fn callback_support(ctx: &mut WasmModuleContext<'_>) -> BackendResult<CallbackSupport> {
    if let Some(support) = ctx.callbacks {
        return Ok(support);
    }
    let two = |results| FuncType {
        params: words(2),
        results,
    };
    let swap = external(ctx, "__fol_atomic_swap", two(words(1)))?;
    let add = external(ctx, "__fol_atomic_add", two(words(1)))?;
    let last_token = ctx.reserve_static(4, 4);
    let define = |ctx: &mut WasmModuleContext<'_>, name: &str, signature, body: WasmBody| {
        let kind = ctx.builder.intern_type(signature);
        let index = ctx.builder.reserve_func(kind);
        ctx.builder.define_func_body(index, body.finish());
        ctx.named.insert(index, name.to_string());
        index
    };
    // Visits the slots of the registry in local 0 and traps after the last.
    let each_slot = |b: &mut WasmBody, visit: &dyn Fn(&mut WasmBody, u32)| {
        let slot = b.add_local(ValType::I32);
        b.local_get(0);
        b.local_set(slot);
        b.loop_block(BlockType::Empty);
        visit(b, slot);
        b.local_get(slot);
        b.i32_const(SLOT_BYTES as i32);
        b.i32_add();
        b.local_tee(slot);
        b.local_get(0);
        b.i32_sub();
        b.i32_const((SLOTS * SLOT_BYTES) as i32);
        b.i32_lt_u();
        b.br_if(0);
        b.end();
        b.unreachable();
    };
    let field = |b: &mut WasmBody, slot: u32, offset: u32| {
        b.local_get(slot);
        b.i32_const(offset as i32);
        b.i32_add();
    };

    // Claims a slot, fills it with the routine in local 1, then publishes it.
    let mut b = WasmBody::new(2);
    let token = b.add_local(ValType::I32);
    each_slot(&mut b, &|b, slot| {
        field(b, slot, SLOT_CLAIMED);
        b.i32_const(1);
        b.call(swap);
        b.i32_eqz();
        when(b, |b| {
            field(b, slot, SLOT_ROUTINE);
            b.local_get(1);
            b.i32_const(ROUTINE_BYTES as i32);
            b.call(FUNC_MEMCPY);
            ctx.push_address(b, last_token);
            b.i32_const(1);
            b.call(add);
            b.i32_const(1);
            b.i32_add();
            b.local_tee(token);
            b.i32_const(-1);
            b.i32_eq();
            trap_when(b);
            field(b, slot, SLOT_TOKEN);
            b.local_get(token);
            b.call(swap);
            b.drop_val();
            b.local_get(slot);
            b.ret();
        });
    });
    let added = define(ctx, "__fol_callback_add", two(words(1)), b);

    // Finds the slot of the context in local 1 and counts the call in it.
    let mut b = WasmBody::new(2);
    b.local_get(1);
    b.i32_eqz();
    trap_when(&mut b);
    each_slot(&mut b, &|b, slot| {
        let holds = |b: &mut WasmBody| {
            b.local_get(slot);
            b.i32_load(SLOT_TOKEN);
            b.local_get(1);
        };
        holds(b);
        b.i32_eq();
        when(b, |b| {
            field(b, slot, SLOT_ACTIVE);
            b.i32_const(1);
            b.call(add);
            b.drop_val();
            holds(b);
            b.i32_ne();
            trap_when(b);
            b.local_get(slot);
            b.ret();
        });
    });
    let enter = define(ctx, "__fol_callback_enter", two(words(1)), b);

    let one = || FuncType {
        params: words(1),
        results: Vec::new(),
    };
    let mut b = WasmBody::new(1);
    field(&mut b, 0, SLOT_ACTIVE);
    b.i32_const(-1);
    b.call(add);
    b.drop_val();
    let leave = define(ctx, "__fol_callback_leave", one(), b);

    // Withdraws the slot and frees it once no call is inside the routine.
    let mut b = WasmBody::new(1);
    field(&mut b, 0, SLOT_TOKEN);
    b.i32_const(0);
    b.call(swap);
    b.drop_val();
    b.local_get(0);
    b.i32_load(SLOT_ACTIVE);
    trap_when(&mut b);
    field(&mut b, 0, SLOT_CLAIMED);
    b.i32_const(0);
    b.call(swap);
    b.drop_val();
    let remove = define(ctx, "__fol_callback_remove", one(), b);

    let support = CallbackSupport {
        add: added,
        enter,
        leave,
        remove,
    };
    ctx.callbacks = Some(support);
    Ok(support)
}

/// Defines the C function that calls the routine registered for its context.
fn emit_trampoline(
    ctx: &mut WasmModuleContext<'_>,
    symbol: &str,
    c_params: &[TypeLayout],
    signature: &LoweredRoutineType,
    registry: u32,
    context_last: bool,
) -> BackendResult<u32> {
    let support = callback_support(ctx)?;
    let (own, thunk) = ctx.thunk_sig_for_type(signature)?;
    let c_types: Vec<ValType> = c_params.iter().map(|&layout| word_type(layout)).collect();
    if own.has_sret || own.wasm_func_type.params != c_types {
        return Err(unsupported(symbol, "takes a callback of another signature"));
    }
    let thunk = ctx.builder.intern_type(thunk);
    ctx.builder.require_table();

    let count = c_types.len() as u32;
    let (context, first) = if context_last { (count, 0) } else { (0, 1) };
    let mut b = WasmBody::new(count + 1);
    let slot = b.add_local(ValType::I32);
    let value = own.return_wasm_type.map(|kind| b.add_local(kind));
    ctx.push_address(&mut b, registry);
    b.local_get(context);
    b.call(support.enter);
    b.local_tee(slot);
    b.i32_const(SLOT_ROUTINE as i32 + 8);
    b.i32_add();
    for index in 0..count {
        b.local_get(first + index);
    }
    b.local_get(slot);
    b.i32_load(SLOT_ROUTINE);
    b.call_indirect(thunk);
    if let Some(value) = value {
        b.local_set(value);
    }
    b.local_get(slot);
    b.call(support.leave);
    if let Some(value) = value {
        b.local_get(value);
    }

    let mut params = c_types;
    params.insert(context as usize, ValType::I32);
    let kind = ctx.builder.intern_type(FuncType {
        params,
        results: own.return_wasm_type.into_iter().collect(),
    });
    let index = ctx.builder.reserve_func(kind);
    ctx.builder.define_func_body(index, b.finish());
    ctx.named.insert(index, format!("fol.{index}.callback"));
    Ok(index)
}

/// Refuses what only an import with an allocator or an operating system can do.
fn check_import(import: &LinkedImport, routine: &ImportedRoutine) -> BackendResult<()> {
    let refused = [
        (import.dynamic_soname.is_some(), "is loaded at run time"),
        (routine.loader.is_some(), "is found by a loader"),
        (routine.callback_table.is_some(), "takes a callback table"),
        (routine.written.is_some(), "writes a buffer"),
        (routine.owned_buffer.is_some(), "transfers a buffer"),
        (routine.borrowed_array_length.is_some(), "returns an array"),
        (!routine.buffers.is_empty(), "takes a buffer"),
        (!routine.string_lists.is_empty(), "takes a list of strings"),
    ];
    match refused.iter().find(|(applies, _)| *applies) {
        Some((_, detail)) => Err(unsupported(&routine.symbol, detail)),
        None => Ok(()),
    }
}

/// Whether the import has a routine that consumes handles like `parameter`.
fn is_released(import: &LinkedImport, routine: &ImportedRoutine, parameter: &str) -> bool {
    let domain = routine
        .parameters
        .iter()
        .find(|candidate| candidate.name == parameter)
        .and_then(
            |parameter| match import.interface.types.get(parameter.type_id) {
                Some(AbiType::OpaqueHandle { name }) => Some(name),
                _ => None,
            },
        );
    import.interface.routines.iter().any(|other| {
        other
            .handle
            .as_ref()
            .is_some_and(|used| used.role == HandleRole::Consumes && Some(&used.domain) == domain)
    })
}

/// The scalar a C type is held in; handles and pointers are addresses.
fn held_layout(symbol: &str, table: &AbiTypeTable, id: AbiTypeId) -> BackendResult<TypeLayout> {
    match table.get(id) {
        Some(AbiType::Scalar(scalar)) => scalar_layout(symbol, scalar),
        Some(AbiType::Record { .. }) => Err(unsupported(symbol, "exchanges a record")),
        _ => Ok(TypeLayout {
            size: 4,
            align: 4,
            class: ValueClass::Ptr,
        }),
    }
}

impl WasmRoutineEmitter<'_> {
    fn is_handle(&self, ctx: &WasmModuleContext<'_>, local: LoweredLocalId) -> BackendResult<bool> {
        let id = ctx.layout.resolve_type_id(self.local_type(local)?)?;
        Ok(matches!(
            ctx.workspace.type_table().get(id),
            Some(LoweredType::ForeignHandle { .. })
        ))
    }

    fn push_scratch(&mut self, offset: u32) {
        self.push_slot_addr(self.frame.foreign_off + offset);
    }

    /// Stores what `load` pushes as the FOL value at `offset` in the frame.
    fn adopt(
        &mut self,
        ctx: &mut WasmModuleContext<'_>,
        symbol: &str,
        own: LoweredTypeId,
        offset: u32,
        layout: TypeLayout,
        load: impl Fn(&mut WasmBody),
    ) -> BackendResult<()> {
        let id = ctx.layout.resolve_type_id(own)?;
        if let Some(LoweredType::ForeignHandle { .. }) = ctx.workspace.type_table().get(id) {
            load(&mut self.b);
            self.b.local_tee(self.p0);
            self.b.i32_eqz();
            trap_when(&mut self.b);
            self.b.local_get(self.sp());
            self.b.local_get(self.p0);
            self.b.i64_extend_i32_u();
            self.b.i64_store(offset);
            return Ok(());
        }
        let stored = ctx.layout.layout_of(id)?;
        if stored.is_zero_sized() {
            return Ok(());
        }
        if stored.is_aggregate() || word_type(stored) != word_type(layout) {
            return Err(unsupported(symbol, "gives a value FOL holds differently"));
        }
        self.b.local_get(self.sp());
        load(&mut self.b);
        store_scalar(&mut self.b, stored, offset);
        Ok(())
    }
}

/// Emits a call of a measured C import.
pub(super) fn emit_foreign_call(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    instr: &LoweredInstr,
    call: &LoweredForeignCall,
) -> BackendResult<()> {
    let symbol = call.symbol.as_str();
    let import = ctx
        .imports
        .and_then(|set| set.import(&call.alias))
        .ok_or_else(|| unsupported(symbol, "has no measured C import"))?;
    let routine = import
        .interface
        .routine(&call.adapter)
        .ok_or_else(|| unsupported(symbol, "is not part of its measured interface"))?;
    check_import(import, routine)?;
    if let Some(read) = &routine.field_read {
        return emit_field_read(ctx, em, instr, call, import, routine, read);
    }
    let table = &import.interface.types;
    let callbacks = call.callbacks.as_ref();
    let visible: Vec<String> = routine
        .call_parameters()
        .iter()
        .map(|parameter| parameter.name.clone())
        .collect();
    if visible.len() != call.args.len() {
        return Err(unsupported(symbol, "is called with other arguments"));
    }

    // Handles that the provider takes over give up their callbacks first.
    for (position, &local) in call.args.iter().enumerate() {
        if callbacks.callback_args.contains(&position) || !em.is_handle(ctx, local)? {
            continue;
        }
        let support = callback_support(ctx)?;
        let offset = em.local_off(local)? + 4;
        em.b.local_get(em.sp());
        em.b.i32_load(offset);
        em.b.if_block(BlockType::Empty);
        em.b.local_get(em.sp());
        em.b.i32_load(offset);
        em.b.call(support.remove);
        em.b.local_get(em.sp());
        em.b.i32_const(0);
        em.b.i32_store(offset);
        em.b.end();
    }

    let registration = em.b.add_local(ValType::I32);
    let mut trampoline = None;
    if let [position] = callbacks.callback_args[..] {
        let local = call.args[position];
        let id = ctx.peel_borrowed(em.local_type(local)?)?;
        let Some(LoweredType::Routine(signature)) = ctx.workspace.type_table().get(id).cloned()
        else {
            return Err(unsupported(symbol, "takes a callback that is no routine"));
        };
        let c_params = routine
            .parameters
            .iter()
            .find(|parameter| parameter.name == visible[position])
            .and_then(|parameter| match table.get(parameter.type_id) {
                Some(AbiType::Callback { parameters, .. }) => Some(parameters),
                _ => None,
            })
            .ok_or_else(|| unsupported(symbol, "takes a callback without a C signature"))?
            .iter()
            .map(|&id| held_layout(symbol, table, id))
            .collect::<BackendResult<Vec<_>>>()?;
        let registry = ctx.reserve_static(SLOTS * SLOT_BYTES, 8);
        trampoline = Some(emit_trampoline(
            ctx,
            symbol,
            &c_params,
            &signature,
            registry,
            callbacks.callback_context_last,
        )?);
        if let Some(keeper) = callbacks.callback_kept_by {
            if call.error_type.is_some() {
                return Err(unsupported(symbol, "can fail to keep a callback"));
            }
            if !is_released(import, routine, &visible[keeper]) {
                return Err(unsupported(
                    symbol,
                    "keeps a callback for a handle that nothing releases",
                ));
            }
            let _ = super::instr::emit_push_value_addr(ctx, em, call.args[keeper])?;
            em.b.local_tee(em.p1);
            em.b.i32_load(0);
            em.b.i32_eqz();
            em.b.local_get(em.p1);
            em.b.i32_load(4);
            em.b.i32_or();
            trap_when(&mut em.b);
        }
        let support = callback_support(ctx)?;
        ctx.push_address(&mut em.b, registry);
        let _ = super::instr::emit_push_value_addr(ctx, em, local)?;
        em.b.call(support.add);
        em.b.local_set(registration);
    } else if !callbacks.callback_args.is_empty() {
        return Err(unsupported(symbol, "takes several callbacks"));
    }

    let mut signature = FuncType {
        params: Vec::new(),
        results: Vec::new(),
    };
    let out = routine.out_parameter_index();
    if out.is_some() {
        em.push_scratch(OUT_CELL);
        em.b.i64_const(0);
        em.b.i64_store(0);
    }
    for (index, parameter) in routine.parameters.iter().enumerate() {
        let position = visible.iter().position(|name| *name == parameter.name);
        if routine.pass_null.contains(&parameter.name) {
            em.b.i32_const(0);
            signature.params.push(ValType::I32);
            continue;
        }
        if routine.callback_context_index() == Some(index) {
            em.b.local_get(registration);
            em.b.i32_load(SLOT_TOKEN);
            signature.params.push(ValType::I32);
            continue;
        }
        if Some(index) == out {
            em.push_scratch(OUT_CELL);
            signature.params.push(ValType::I32);
            continue;
        }
        let Some(position) = position else {
            return Err(unsupported(symbol, "has a parameter without a value"));
        };
        let local = call.args[position];
        if let (true, Some(trampoline)) = (callbacks.callback_args.contains(&position), trampoline)
        {
            em.b.function(trampoline);
            signature.params.push(ValType::I32);
            continue;
        }
        let layout = held_layout(symbol, table, parameter.type_id)?;
        signature.params.push(word_type(layout));
        let own = ctx.peel_borrowed(em.local_type(local)?)?;
        let handle = matches!(
            ctx.workspace.type_table().get(own),
            Some(LoweredType::ForeignHandle { .. })
        );
        if !handle {
            if word_type(ctx.layout.layout_of(own)?) != word_type(layout) {
                return Err(unsupported(symbol, "takes a value FOL holds differently"));
            }
            super::instr::emit_push_scalar(ctx, em, local, word_type(layout))?;
            continue;
        }
        let by_address = matches!(
            table.get(parameter.type_id),
            Some(AbiType::Pointer { target, .. })
                if matches!(table.get(*target), Some(AbiType::OpaqueHandle { .. }))
        );
        if by_address {
            let cell = ADDRESSED + 4 * index as u32;
            em.push_scratch(cell);
            let _ = super::instr::emit_push_value_addr(ctx, em, local)?;
            em.b.i32_load(0);
            em.b.i32_store(0);
            em.push_scratch(cell);
        } else {
            let _ = super::instr::emit_push_value_addr(ctx, em, local)?;
            em.b.i32_load(0);
        }
    }

    let returned = match table.get(routine.result) {
        Some(AbiType::Void) => None,
        _ => Some(held_layout(symbol, table, routine.result)?),
    };
    signature.results.extend(returned.map(word_type));
    let callee = external(ctx, symbol, signature)?;
    em.b.call(callee);
    if let Some(layout) = returned {
        // The value is kept in its C width, which drops any upper bits.
        let kept = match word_type(layout) {
            ValType::I32 => em.p0,
            ValType::I64 => em.v0,
            ValType::F32 => em.fs0,
            ValType::F64 => em.f0,
        };
        em.b.local_set(kept);
        em.push_scratch(RETURNED);
        em.b.local_get(kept);
        store_scalar(&mut em.b, layout, 0);
    }
    if trampoline.is_some() {
        if let Some(keeper) = callbacks.callback_kept_by {
            let _ = super::instr::emit_push_value_addr(ctx, em, call.args[keeper])?;
            em.b.local_get(registration);
            em.b.i32_store(4);
        } else {
            let support = callback_support(ctx)?;
            em.b.local_get(registration);
            em.b.call(support.remove);
        }
    }

    let scratch = em.frame.foreign_off;
    let sp = em.sp();
    let load_from = move |offset: u32, layout: TypeLayout| {
        move |b: &mut WasmBody| {
            b.local_get(sp);
            load_scalar(b, layout, scratch + offset);
        }
    };
    let ImportErrorConvention::Status { success, .. } = &routine.error else {
        let (Some(local), Some(layout)) = (instr.result, returned) else {
            return Ok(());
        };
        let own = em.local_type(local)?;
        let offset = em.local_off(local)?;
        return em.adopt(
            ctx,
            symbol,
            own,
            offset,
            layout,
            load_from(RETURNED, layout),
        );
    };

    let status = returned.ok_or_else(|| unsupported(symbol, "returns no status"))?;
    let Some(local) = instr.result else {
        return Ok(());
    };
    let error_type = call
        .error_type
        .ok_or_else(|| unsupported(symbol, "reports a status FOL does not take"))?;
    let own = em.local_type(local)?;
    let offset = em.local_off(local)?;
    let recover = ctx.layout.recover_layout(Some(own), error_type)?;
    let payload = offset + recover.payload_offset as u32;
    if recover.err_layout.size != status.size {
        return Err(unsupported(symbol, "returns a status of another width"));
    }
    em.b.i32_const(0);
    for &code in success {
        load_from(RETURNED, status)(&mut em.b);
        if word_type(status) == ValType::I64 {
            em.b.i64_const(code);
            em.b.i64_eq();
        } else {
            em.b.i32_const(code as i32);
            em.b.i32_eq();
        }
        em.b.i32_or();
    }
    em.b.if_block(BlockType::Empty);
    em.b.local_get(sp);
    em.b.i32_const(0);
    em.b.i32_store8(offset);
    if let Some(index) = out {
        let Some(AbiType::Pointer { target, .. }) = table.get(routine.parameters[index].type_id)
        else {
            return Err(unsupported(
                symbol,
                "has an out-parameter that is no pointer",
            ));
        };
        let layout = held_layout(symbol, table, *target)?;
        em.adopt(
            ctx,
            symbol,
            own,
            payload,
            layout,
            load_from(OUT_CELL, layout),
        )?;
    }
    em.b.else_block();
    em.b.local_get(sp);
    em.b.i32_const(1);
    em.b.i32_store8(offset);
    em.b.local_get(sp);
    load_from(RETURNED, status)(&mut em.b);
    store_scalar(&mut em.b, status, payload);
    em.b.end();
    Ok(())
}

/// Reads a field of the record behind a handle without calling the provider.
fn emit_field_read(
    ctx: &mut WasmModuleContext<'_>,
    em: &mut WasmRoutineEmitter<'_>,
    instr: &LoweredInstr,
    call: &LoweredForeignCall,
    import: &LinkedImport,
    routine: &ImportedRoutine,
    read: &FieldRead,
) -> BackendResult<()> {
    let Some(local) = instr.result else {
        return Ok(());
    };
    let name = routine.fol_name.as_str();
    let table = &import.interface.types;
    let domain = match routine
        .parameters
        .first()
        .and_then(|parameter| table.get(parameter.type_id))
    {
        Some(AbiType::OpaqueHandle { name }) => name.clone(),
        _ => routine
            .handle
            .as_ref()
            .map(|handle| handle.domain.clone())
            .unwrap_or_default(),
    };
    let (Some(record), Some(&handle)) = (import.handle_record(&domain), call.args.first()) else {
        return Err(unsupported(name, "reads a record that was not measured"));
    };
    let field = record
        .field(&read.field)
        .ok_or_else(|| unsupported(name, "reads a field that was not measured"))?;
    let mut offset = field.offset as u32;
    let value = held_layout(name, table, routine.result)?;

    let trap_unless_usable = |em: &mut WasmRoutineEmitter<'_>, align: u64| {
        em.b.local_get(em.p1);
        em.b.i32_eqz();
        em.b.local_get(em.p1);
        em.b.i32_const(align as i32 - 1);
        em.b.i32_and();
        em.b.i32_or();
        trap_when(&mut em.b);
    };
    let _ = super::instr::emit_push_value_addr(ctx, em, handle)?;
    em.b.i32_load(0);
    em.b.local_set(em.p1);
    trap_unless_usable(em, record.align);

    let mut stored = value;
    match read.kind {
        FieldReadKind::ScalarOrHandle if !read.by_address => {
            stored = match value.class {
                ValueClass::Int { signed, .. } if matches!(field.size, 1 | 2 | 4 | 8) => {
                    TypeLayout {
                        size: field.size,
                        align: field.size,
                        class: ValueClass::Int {
                            signed,
                            bits: field.size as u16 * 8,
                        },
                    }
                }
                _ if field.size == value.size => value,
                _ => return Err(unsupported(name, "reads a field of another width")),
            };
        }
        FieldReadKind::ScalarOrHandle => {}
        FieldReadKind::ArrayElement { .. } if value.class != ValueClass::Ptr => {
            let &index = call
                .args
                .get(1)
                .ok_or_else(|| unsupported(name, "reads an element without an index"))?;
            super::instr::emit_push_scalar(ctx, em, index, ValType::I64)?;
            em.b.local_tee(em.v0);
            em.b.i64_const(1 << 32);
            em.b.i64_ge_u();
            trap_when(&mut em.b);
            em.b.local_get(em.p1);
            em.b.i32_load(offset);
            em.b.local_set(em.p1);
            trap_unless_usable(em, value.align);
            em.b.local_get(em.p1);
            em.b.local_get(em.v0);
            em.b.i32_wrap_i64();
            em.b.i32_const(value.size as i32);
            em.b.i32_mul();
            em.b.i32_add();
            em.b.local_set(em.p1);
            offset = 0;
        }
        _ => return Err(unsupported(name, "reads a field that needs an allocator")),
    }

    let own = em.local_type(local)?;
    let result = em.local_off(local)?;
    let (address, by_address) = (em.p1, read.by_address);
    let load = move |b: &mut WasmBody| {
        b.local_get(address);
        if by_address {
            b.i32_const(offset as i32);
            b.i32_add();
        } else {
            load_scalar(b, stored, offset);
        }
    };
    if word_type(stored) == word_type(value) {
        return em.adopt(ctx, name, own, result, value, load);
    }
    let signed = matches!(value.class, ValueClass::Int { signed: true, .. });
    em.adopt(ctx, name, own, result, value, move |b| {
        load(b);
        match (word_type(stored), signed) {
            (ValType::I64, _) => b.i32_wrap_i64(),
            (_, true) => b.i64_extend_i32_s(),
            _ => b.i64_extend_i32_u(),
        }
    })
}
