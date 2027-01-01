//! Direct x86_64 emission of calls into measured C imports.
//!
//! Arguments follow the provider's own parameter list. Each one is staged in
//! the call frame before any argument register is loaded, so marshaling calls
//! never clobber a sibling argument.

use super::abi_export::{
    abi_type_size_align, alloc_frame_slot, c_value, classify_abi_type_eightbytes, CParamLoc,
    CRegKind, EightbyteClass, SysVArgAllocator,
};
use super::emit::{
    mem_base, mem_rip_sym, reg64, reg8, FnBuilder, R10, R11, R8, R9, RAX, RBP, RCX, RDI, RDX, RSI,
    RSP, SYSV_GPR_ARGS,
};
use super::instr::{emit_drop_local_slot, emit_load_value_addr, RoutineEmitter};
use super::{make_asma_function, ModuleContext};
use crate::direct::layout::{align_up, ParamLoc, ReturnLoc, RoutineAbi, TypeLayout, ValueClass};
use crate::direct::translate::boundary::{CShape, CValue};
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::{DataItem, Operand};
use fol_abi::{
    AbiOwnership, AbiScalar, AbiType, AbiTypeId, AbiTypeTable, BufferRole, FieldRead,
    FieldReadKind, ImportErrorConvention, ImportedRoutine, LinkedImport, MeasuredRecord,
    WrittenLengthIn, DYNAMIC_AVAILABLE_SYMBOL, DYNAMIC_ERROR_SYMBOL, DYNAMIC_LOAD_SYMBOL,
};
use fol_lower::{
    LoweredBuiltinType, LoweredForeignCall, LoweredInstr, LoweredLocalId, LoweredType,
    LoweredTypeId,
};
use std::sync::Arc;

const CSTR_BYTES: u64 = 24;
const CSTR_ALIGN: u64 = 8;
const RESULT_BYTES: u64 = 32;

/// Codes returned by `fol_rt_foreign_buffer_check`.
const BUFFER_EMPTY: i64 = 1;
const BUFFER_NULL: i64 = 2;
const BUFFER_BAD_CAPACITY: i64 = 3;
const BUFFER_BAD_LENGTH: i64 = 4;
const BUFFER_OVERRUN: i64 = 5;

fn unsupported(symbol: &str, detail: impl std::fmt::Display) -> BackendError {
    BackendError::new(
        BackendErrorKind::Unsupported,
        format!("C import '{symbol}' {detail}"),
    )
}

fn invalid(symbol: &str, detail: impl std::fmt::Display) -> BackendError {
    BackendError::new(
        BackendErrorKind::InvalidInput,
        format!("C import '{symbol}' {detail}"),
    )
}

/// Call-frame storage addressed upward from `rsp`.
struct Frame {
    cursor: u64,
}

impl Frame {
    fn take(&mut self, size: u64, align: u64) -> i64 {
        self.cursor = align_up(self.cursor, align.clamp(8, 16));
        let off = self.cursor as i64;
        self.cursor += align_up(size.max(1), 8);
        off
    }

    fn area(&mut self, size: u64, align: u64) -> Area {
        let slack = if align > 16 { align } else { 0 };
        Area {
            off: self.take(size + slack, align),
            align,
        }
    }
}

/// Storage whose alignment may exceed what `rsp` guarantees.
#[derive(Debug, Clone, Copy)]
struct Area {
    off: i64,
    align: u64,
}

impl Area {
    fn emit_addr(self, b: &mut FnBuilder, dst: u8) {
        b.lea_base(dst, RSP, self.off);
        if self.align > 16 {
            b.emit2(
                "add",
                Operand::Reg(reg64(dst)),
                Operand::Imm(self.align as i64 - 1),
            );
            b.emit2(
                "and",
                Operand::Reg(reg64(dst)),
                Operand::Imm(-(self.align as i64)),
            );
        }
    }
}

enum ArgSource {
    Zero,
    Scalar {
        local: LoweredLocalId,
    },
    HandleAddress {
        local: LoweredLocalId,
        slot: i64,
    },
    Record {
        local: LoweredLocalId,
        size: u64,
        staged: Option<Area>,
    },
    RecordValue {
        local: LoweredLocalId,
        size: u64,
    },
    CString {
        index: usize,
    },
    List {
        index: usize,
    },
    VecData {
        local: LoweredLocalId,
        null_when_empty: bool,
    },
    VecLength {
        local: LoweredLocalId,
        max: Option<i64>,
    },
    Address {
        area: Area,
    },
    Callback {
        index: usize,
    },
    Context,
    Table,
}

/// One callback argument and the C function that stands in for it.
struct Trampoline {
    local: LoweredLocalId,
    parameter: String,
    symbol: String,
}

struct PlannedArg {
    source: ArgSource,
    loc: CParamLoc,
    slot: i64,
    size: u64,
}

struct ForeignListPlan {
    local: LoweredLocalId,
    /// NUL-terminated strings, or raw handle addresses.
    strings: Option<bool>,
    indirect: bool,
    slot: i64,
}

/// Where a kept callback's keeper address comes from.
enum Keeper {
    Argument { slot: i64 },
    Context { slot: i64 },
}

struct Site<'a> {
    import: Arc<LinkedImport>,
    routine: &'a ImportedRoutine,
    visible: Vec<LoweredLocalId>,
}

impl Site<'_> {
    fn types(&self) -> &AbiTypeTable {
        &self.import.interface.types
    }

    fn symbol(&self) -> &str {
        &self.routine.symbol
    }

    fn fault(&self, detail: &str) -> String {
        format!("fol interop fault: '{}' {detail}", self.symbol())
    }
}

fn load64(b: &mut FnBuilder, dst: u8, base: u8, off: i64) {
    b.emit2(
        "mov",
        Operand::Reg(reg64(dst)),
        Operand::Mem(mem_base(base, off, Some(64))),
    );
}

fn test_reg(b: &mut FnBuilder, reg: u8) {
    b.emit2("test", Operand::Reg(reg64(reg)), Operand::Reg(reg64(reg)));
}

fn emit_text_args(ctx: &mut ModuleContext<'_>, b: &mut FnBuilder, ptr: u8, len: u8, text: &str) {
    if ctx.is_small() {
        b.mov_ri(ptr, 0);
        b.mov_ri(len, 0);
        return;
    }
    let sym = ctx.intern_str(text.as_bytes());
    b.lea_sym(ptr, sym);
    b.mov_ri(len, text.len() as i64);
}

/// Ends the process with `text`, whose `{}` prints the value in `rdx`.
pub(super) fn emit_fault(ctx: &mut ModuleContext<'_>, b: &mut FnBuilder, text: &str) {
    emit_text_args(ctx, b, RDI, RSI, text);
    if !text.contains("{}") {
        b.mov_ri(RDX, 0);
    }
    b.call_sym("fol_rt_foreign_fault");
    b.emit0("ud2");
}

/// Aborts the process with `text`, whose `{}` prints the value in `rdx`.
pub(super) fn emit_abort(ctx: &mut ModuleContext<'_>, b: &mut FnBuilder, text: &str) {
    emit_text_args(ctx, b, RDI, RSI, text);
    if !text.contains("{}") {
        b.mov_ri(RDX, 0);
    }
    b.call_sym("fol_rt_foreign_abort");
    b.emit0("ud2");
}

fn is_handle(types: &AbiTypeTable, id: AbiTypeId) -> bool {
    matches!(types.get(id), Some(AbiType::OpaqueHandle { .. }))
}

/// The type an out-parameter points at.
fn pointee(site: &Site<'_>, index: usize) -> BackendResult<AbiTypeId> {
    match site.types().get(site.routine.parameters[index].type_id) {
        Some(AbiType::Pointer { target, .. }) => Ok(*target),
        _ => Err(invalid(
            site.symbol(),
            "has an out-parameter that is not a pointer",
        )),
    }
}

/// How one scalar-sized C value is loaded and stored.
fn scalar_layout(types: &AbiTypeTable, id: AbiTypeId) -> TypeLayout {
    let (size, class) = match types.get(id) {
        Some(AbiType::Scalar(AbiScalar::Int(width))) => {
            let bits = width.bits().unwrap_or(64);
            (
                u64::from(bits) / 8,
                ValueClass::Int {
                    signed: width.is_signed(),
                    bits,
                },
            )
        }
        Some(AbiType::Scalar(AbiScalar::Float(fol_types::FloatWidth::F32))) => {
            (4, ValueClass::Float { bits: 32 })
        }
        Some(AbiType::Scalar(AbiScalar::Float(_))) => (8, ValueClass::Float { bits: 64 }),
        Some(AbiType::Scalar(AbiScalar::Bool)) => (
            1,
            ValueClass::Int {
                signed: false,
                bits: 8,
            },
        ),
        Some(AbiType::Scalar(AbiScalar::Char)) => (
            4,
            ValueClass::Int {
                signed: false,
                bits: 32,
            },
        ),
        _ => (8, ValueClass::Ptr),
    };
    TypeLayout {
        size,
        align: size,
        class,
    }
}

/// Registers or stack storage for one C argument of type `id`.
fn allocate_argument(
    alloc: &mut SysVArgAllocator,
    types: &AbiTypeTable,
    id: AbiTypeId,
) -> BackendResult<CParamLoc> {
    match types.get(id) {
        Some(AbiType::Scalar(_) | AbiType::Record { .. }) => alloc.alloc_type(types, id),
        _ => Ok(alloc.alloc_ptr()),
    }
}

/// The layout of a provider's return value.
fn c_result(types: &AbiTypeTable, id: AbiTypeId) -> BackendResult<Option<CValue>> {
    match types.get(id) {
        Some(AbiType::Void) => Ok(None),
        Some(AbiType::Scalar(_) | AbiType::Record { .. }) => c_value(types, id),
        _ => Ok(Some(CValue::address())),
    }
}

/// Refuses a record whose FOL layout differs from the provider's measurement.
fn verify_record(
    ctx: &mut ModuleContext<'_>,
    import: &LinkedImport,
    type_id: LoweredTypeId,
) -> BackendResult<(u64, u64)> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let Some(LoweredType::ForeignRecord { name, .. }) =
        ctx.workspace.type_table().get(resolved).cloned()
    else {
        return Err(invalid(
            &import.interface.alias,
            "expected a foreign record",
        ));
    };
    let layout = ctx.layout.record_layout(resolved)?;
    if let Some(measured) = import.records.get(&name) {
        for theirs in &measured.fields {
            let Some(ours) = layout.field(&theirs.name) else {
                continue;
            };
            if ours.offset != theirs.offset {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "field '{name}.{}' is at byte {} in FOL but {} in the provider",
                        theirs.name, ours.offset, theirs.offset
                    ),
                ));
            }
        }
        if layout.size != measured.size || layout.align != measured.align {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "record '{name}' is {} byte(s) aligned to {} in FOL but {} aligned to {} in \
                     the provider",
                    layout.size, layout.align, measured.size, measured.align
                ),
            ));
        }
    }
    Ok((layout.size, layout.align))
}

fn peeled_type(
    ctx: &ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    local: LoweredLocalId,
) -> BackendResult<(LoweredTypeId, LoweredType)> {
    let id = ctx.peel_owned_and_borrowed(em.local_type(local)?)?;
    let ty = ctx.workspace.type_table().get(id).cloned().ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("missing lowered type {id:?} for a foreign argument"),
        )
    })?;
    Ok((id, ty))
}

/// Refuses what only an import with an allocator or an operating system can do.
fn check_small(site: &Site<'_>, fc: &LoweredForeignCall) -> BackendResult<()> {
    let routine = site.routine;
    let refused = [
        (
            site.import.dynamic_soname.is_some(),
            "is loaded at run time",
        ),
        (routine.loader.is_some(), "is found by a loader"),
        (routine.callback_table.is_some(), "takes a callback table"),
        (routine.written.is_some(), "writes a buffer"),
        (routine.owned_buffer.is_some(), "transfers a buffer"),
        (routine.borrowed_array_length.is_some(), "returns an array"),
        (!routine.buffers.is_empty(), "takes a buffer"),
        (!routine.string_lists.is_empty(), "takes a list of strings"),
        (!fc.string_args.is_empty(), "takes text"),
    ];
    if let Some((_, detail)) = refused.iter().find(|(applies, _)| *applies) {
        return Err(unsupported(&routine.symbol, detail));
    }
    let types = site.types();
    let pointed = routine
        .parameters
        .iter()
        .filter_map(|one| match types.get(one.type_id) {
            Some(AbiType::Pointer { target, .. }) => Some(*target),
            _ => None,
        });
    let own = routine.parameters.iter().map(|one| one.type_id);
    let mut all = own.chain([routine.result]).chain(pointed);
    if all.any(|id| matches!(types.get(id), Some(AbiType::Record { .. }))) {
        return Err(unsupported(&routine.symbol, "exchanges a record"));
    }

    let callbacks = fc.callbacks.as_ref();
    if callbacks.callback_args.len() > 1 {
        return Err(unsupported(&routine.symbol, "takes several callbacks"));
    }
    let Some(keeper) = callbacks.callback_kept_by else {
        return Ok(());
    };
    if fc.error_type.is_some() {
        return Err(unsupported(&routine.symbol, "can fail to keep a callback"));
    }
    let keeper = routine.call_parameters().get(keeper).map(|one| one.type_id);
    let domain = keeper.and_then(|id| match types.get(id) {
        Some(AbiType::OpaqueHandle { name }) => Some(name),
        _ => None,
    });
    let is_released = site.import.interface.routines.iter().any(|other| {
        let used = other.handle.as_ref();
        used.is_some_and(|used| {
            used.role == fol_abi::HandleRole::Consumes && Some(&used.domain) == domain
        })
    });
    if !is_released {
        return Err(unsupported(
            &routine.symbol,
            "keeps a callback for a handle that nothing releases",
        ));
    }
    Ok(())
}

/// Emits a call through an import the build measured.
pub fn emit_imported_call(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    fc: &LoweredForeignCall,
    import: Arc<LinkedImport>,
) -> BackendResult<()> {
    let owned = import
        .interface
        .routine(&fc.adapter)
        .cloned()
        .ok_or_else(|| invalid(&fc.symbol, "is not part of its measured interface"))?;
    let visible_count = owned.call_parameters().len();
    if fc.args.len() != visible_count {
        return Err(invalid(
            &fc.symbol,
            format!(
                "takes {visible_count} argument(s) but {} were lowered",
                fc.args.len()
            ),
        ));
    }
    let site = Site {
        import,
        routine: &owned,
        visible: fc.args.clone(),
    };
    if ctx.is_small() {
        check_small(&site, fc)?;
    }
    if let Some(read) = &owned.field_read {
        return emit_field_read(ctx, em, instr, &site, read);
    }
    if matches!(
        owned.symbol.as_str(),
        DYNAMIC_LOAD_SYMBOL | DYNAMIC_AVAILABLE_SYMBOL | DYNAMIC_ERROR_SYMBOL
    ) {
        return emit_dynamic_control(ctx, em, instr, &site);
    }
    CallEmitter::plan(ctx, em, instr, fc, &site)?.emit(ctx, em, instr, fc)
}

struct ResultPlan {
    /// Frame storage holding the finished result until it is committed.
    area: Area,
    size: u64,
    /// Offset of the success value inside `area`.
    payload: i64,
    ok_type: LoweredTypeId,
    error: Option<TypeLayout>,
}

struct CallEmitter<'s> {
    site: &'s Site<'s>,
    args: Vec<PlannedArg>,
    cstrings: Vec<(LoweredLocalId, i64)>,
    lists: Vec<ForeignListPlan>,
    /// Zeroed cells the provider writes, by parameter index.
    outs: Vec<(usize, Area)>,
    trampolines: Vec<Trampoline>,
    keeper: Option<Keeper>,
    table: Option<(Area, i64, MeasuredRecord)>,
    consumed: Vec<(LoweredLocalId, i64)>,
    released: Option<(LoweredLocalId, i64)>,
    sret: Option<Area>,
    result: Option<ResultPlan>,
    returned: i64,
    callee: Option<(String, i64)>,
    shape: CShape,
    xmm_used: u8,
    frame_bytes: u64,
}

impl<'s> CallEmitter<'s> {
    fn plan(
        ctx: &mut ModuleContext<'_>,
        em: &RoutineEmitter<'_>,
        instr: &LoweredInstr,
        fc: &LoweredForeignCall,
        site: &'s Site<'s>,
    ) -> BackendResult<Self> {
        let routine = site.routine;
        let types = site.types();
        let sret_layout = match types.get(routine.result) {
            Some(AbiType::Record { .. }) => {
                let (size, align) = abi_type_size_align(types, routine.result)?;
                (size > 16).then_some((size, align))
            }
            _ => None,
        };

        let mut alloc = SysVArgAllocator::new();
        if sret_layout.is_some() {
            alloc.reserve_result();
        }
        let table_callbacks: Vec<&str> = routine
            .callback_table
            .iter()
            .flat_map(|table| table.fields.iter())
            .filter_map(|field| field.callback.as_deref())
            .collect();
        let mut table_placed = false;
        let mut locs = Vec::with_capacity(routine.parameters.len());
        for parameter in &routine.parameters {
            if table_callbacks.contains(&parameter.name.as_str()) {
                if table_placed {
                    locs.push(None);
                    continue;
                }
                table_placed = true;
            }
            locs.push(Some(allocate_argument(
                &mut alloc,
                types,
                parameter.type_id,
            )?));
        }

        let mut plan = Self {
            site,
            args: Vec::new(),
            cstrings: Vec::new(),
            lists: Vec::new(),
            outs: Vec::new(),
            trampolines: Vec::new(),
            keeper: None,
            table: None,
            consumed: Vec::new(),
            released: None,
            sret: None,
            result: None,
            returned: 0,
            callee: None,
            shape: CShape {
                result: c_result(types, routine.result)?,
                ..std::mem::take(&mut alloc.shape)
            },
            xmm_used: alloc.next_xmm,
            frame_bytes: 0,
        };
        let mut frame = Frame {
            cursor: align_up((alloc.next_stack_off - 16).max(0) as u64, 16),
        };

        let visible: Vec<&str> = routine
            .call_parameters()
            .iter()
            .map(|parameter| parameter.name.as_str())
            .collect();
        for (index, (parameter, loc)) in routine.parameters.iter().zip(locs).enumerate() {
            let position = visible.iter().position(|name| *name == parameter.name);
            let is_callback = position.is_some_and(|k| fc.callbacks.callback_args.contains(&k));
            if let (true, Some(k)) = (is_callback, position) {
                plan.trampolines.push(Trampoline {
                    local: site.visible[k],
                    parameter: parameter.name.clone(),
                    symbol: ctx.fresh_import_symbol("cb"),
                });
            }
            let Some(loc) = loc else { continue };
            let source = if table_callbacks.contains(&parameter.name.as_str()) {
                ArgSource::Table
            } else if is_callback {
                ArgSource::Callback {
                    index: plan.trampolines.len() - 1,
                }
            } else {
                plan.plan_argument(ctx, em, fc, &mut frame, index, position)?
            };
            let size = match &source {
                ArgSource::RecordValue { size, .. } => *size,
                _ => 8,
            };
            if let (ArgSource::RecordValue { .. }, CParamLoc::Stack(_)) = (&source, &loc) {
                let (_, align) = abi_type_size_align(types, parameter.type_id)?;
                if align > 16 {
                    return Err(unsupported(
                        site.symbol(),
                        "takes a record aligned past 16 bytes by value",
                    ));
                }
            }
            let slot = frame.take(size, 16);
            plan.args.push(PlannedArg {
                source,
                loc,
                slot,
                size,
            });
        }

        plan.plan_ownership(ctx, em, fc, &mut frame)?;
        if let Some((size, align)) = sret_layout {
            plan.sret = Some(frame.area(size, align));
        }
        if let Some(local) = instr.result {
            plan.result = Some(plan_result(ctx, em, fc.error_type, &mut frame, local)?);
        }
        plan.returned = frame.take(RESULT_BYTES, 16);
        if site.import.dynamic_soname.is_some() || routine.loader.is_some() {
            let resolver = emit_symbol_resolver(ctx, &site.import, &routine.symbol)?;
            plan.callee = Some((resolver, frame.take(8, 8)));
        }
        plan.frame_bytes = align_up(frame.cursor, 16);
        Ok(plan)
    }

    /// Chooses how one provider parameter is produced.
    fn plan_argument(
        &mut self,
        ctx: &mut ModuleContext<'_>,
        em: &RoutineEmitter<'_>,
        fc: &LoweredForeignCall,
        frame: &mut Frame,
        index: usize,
        position: Option<usize>,
    ) -> BackendResult<ArgSource> {
        let site = self.site;
        let routine = site.routine;
        let types = site.types();
        let parameter = &routine.parameters[index];
        let name = parameter.name.as_str();

        if routine.pass_null.contains(name) {
            return Ok(ArgSource::Zero);
        }
        if routine.callback_context_index() == Some(index) {
            return Ok(ArgSource::Context);
        }
        let paired = routine
            .buffers
            .iter()
            .find(|use_| use_.length == name)
            .map(|use_| use_.parameter.as_str())
            .or_else(|| {
                routine
                    .string_lists
                    .iter()
                    .find(|use_| use_.length.as_deref() == Some(name))
                    .map(|use_| use_.parameter.as_str())
            });
        if let Some(owner) = paired {
            let k = routine
                .call_parameters()
                .iter()
                .position(|candidate| candidate.name == owner)
                .ok_or_else(|| invalid(site.symbol(), "pairs a length with a hidden buffer"))?;
            return Ok(ArgSource::VecLength {
                local: site.visible[k],
                max: length_limit(types, parameter.type_id),
            });
        }
        let Some(position) = position else {
            let target = pointee(site, index)?;
            let (size, align) = match types.get(target) {
                Some(AbiType::Record { .. }) => abi_type_size_align(types, target)?,
                _ => (8, 8),
            };
            let area = frame.area(size, align);
            self.outs.push((index, area));
            return Ok(ArgSource::Address { area });
        };

        let local = site.visible[position];
        if fc.string_args.contains(&position) {
            let slot = frame.take(16, 8);
            self.cstrings.push((local, slot));
            return Ok(ArgSource::CString {
                index: self.cstrings.len() - 1,
            });
        }
        if let Some((_, counted)) = fc
            .callbacks
            .string_list_args
            .iter()
            .find(|(k, _)| *k == position)
        {
            return Ok(self.push_list(frame, local, Some(!counted), false));
        }
        let raw_bytes = fc.callbacks.raw_bytes_args.contains(&position);
        let written = fc.callbacks.written_arg == Some(position);
        if raw_bytes || written || fc.buffer_args.contains(&position) {
            return self.plan_buffer(ctx, em, frame, local, raw_bytes);
        }
        self.plan_value(ctx, em, frame, parameter.type_id, local)
    }

    fn push_list(
        &mut self,
        frame: &mut Frame,
        local: LoweredLocalId,
        strings: Option<bool>,
        indirect: bool,
    ) -> ArgSource {
        let slot = frame.take(16, 8);
        self.lists.push(ForeignListPlan {
            local,
            strings,
            indirect,
            slot,
        });
        ArgSource::List {
            index: self.lists.len() - 1,
        }
    }

    fn plan_buffer(
        &mut self,
        ctx: &mut ModuleContext<'_>,
        em: &RoutineEmitter<'_>,
        frame: &mut Frame,
        local: LoweredLocalId,
        null_when_empty: bool,
    ) -> BackendResult<ArgSource> {
        let (_, ty) = peeled_type(ctx, em, local)?;
        let LoweredType::Vector { element_type } = ty else {
            return Err(invalid(
                self.site.symbol(),
                "takes a buffer that is not a vector",
            ));
        };
        let element = ctx.layout.resolve_type_id(element_type)?;
        match ctx.workspace.type_table().get(element) {
            Some(LoweredType::ForeignHandle { .. }) => {
                return Ok(self.push_list(frame, local, None, false));
            }
            Some(LoweredType::Borrowed { inner, .. })
                if matches!(
                    ctx.workspace
                        .type_table()
                        .get(ctx.layout.resolve_type_id(*inner)?),
                    Some(LoweredType::ForeignHandle { .. })
                ) =>
            {
                return Ok(self.push_list(frame, local, None, true));
            }
            Some(LoweredType::ForeignRecord { .. }) => {
                verify_record(ctx, &self.site.import, element)?;
            }
            _ => {}
        }
        Ok(ArgSource::VecData {
            local,
            null_when_empty,
        })
    }

    fn plan_value(
        &mut self,
        ctx: &mut ModuleContext<'_>,
        em: &RoutineEmitter<'_>,
        frame: &mut Frame,
        type_id: AbiTypeId,
        local: LoweredLocalId,
    ) -> BackendResult<ArgSource> {
        let types = self.site.types();
        let (lowered_id, lowered) = peeled_type(ctx, em, local)?;
        if matches!(lowered, LoweredType::ForeignRecord { .. }) {
            let (size, align) = verify_record(ctx, &self.site.import, lowered_id)?;
            return Ok(match types.get(type_id) {
                Some(AbiType::Record { .. }) => ArgSource::RecordValue { local, size },
                _ => ArgSource::Record {
                    local,
                    size,
                    staged: (align > 16).then(|| frame.area(size, align)),
                },
            });
        }
        Ok(match types.get(type_id) {
            Some(AbiType::Pointer {
                target,
                ownership: AbiOwnership::Transferred,
                destructor: None,
                ..
            }) if is_handle(types, *target) => ArgSource::HandleAddress {
                local,
                slot: frame.take(8, 8),
            },
            _ => ArgSource::Scalar { local },
        })
    }

    /// Reserves storage for keepers, callback tables, and consumed handles.
    fn plan_ownership(
        &mut self,
        ctx: &mut ModuleContext<'_>,
        em: &RoutineEmitter<'_>,
        fc: &LoweredForeignCall,
        frame: &mut Frame,
    ) -> BackendResult<()> {
        let callbacks = fc.callbacks.as_ref();
        self.keeper = if callbacks.callback_kept_by_return {
            Some(Keeper::Context {
                slot: frame.take(8, 8),
            })
        } else {
            callbacks.callback_kept_by.map(|_| Keeper::Argument {
                slot: frame.take(8, 8),
            })
        };
        let moves = |arg: &PlannedArg| {
            matches!(
                arg.source,
                ArgSource::Record {
                    staged: Some(_),
                    ..
                }
            )
        };
        if (self.keeper.is_some() || callbacks.releases_kept.is_some())
            && self.args.iter().any(moves)
        {
            return Err(unsupported(
                self.site.symbol(),
                "keeps a callback under a record aligned past 16 bytes",
            ));
        }
        if let Some(table) = &self.site.routine.callback_table {
            let measured = self
                .site
                .import
                .records
                .get(&table.record)
                .cloned()
                .ok_or_else(|| invalid(self.site.symbol(), "takes an unmeasured callback table"))?;
            let area = frame.area(measured.size, measured.align);
            self.table = Some((area, frame.take(8, 8), measured));
        }
        for (position, &local) in fc.args.iter().enumerate() {
            if callbacks.callback_args.contains(&position) {
                continue;
            }
            let id = ctx.layout.resolve_type_id(em.local_type(local)?)?;
            if matches!(
                ctx.workspace.type_table().get(id),
                Some(LoweredType::ForeignHandle { .. })
            ) {
                self.consumed.push((local, frame.take(8, 8)));
            }
        }
        if let Some(position) = callbacks.releases_kept {
            self.released = Some((fc.args[position], frame.take(8, 8)));
        }
        Ok(())
    }

    fn emit(
        self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
        instr: &LoweredInstr,
        fc: &LoweredForeignCall,
    ) -> BackendResult<()> {
        em.b.emit_sub_rsp(self.frame_bytes);
        self.emit_strings(ctx, em)?;
        self.emit_lists(ctx, em)?;
        self.emit_ownership(ctx, em, fc)?;
        self.emit_callbacks(ctx, em, fc)?;
        self.emit_out_cells(ctx, em)?;
        for arg in &self.args {
            self.emit_stage(ctx, em, arg)?;
        }
        self.emit_native_call(ctx, em);
        self.emit_result(ctx, em)?;
        self.emit_cleanup(ctx, em)?;
        if let (Some(local), Some(result)) = (instr.result, &self.result) {
            commit_result(ctx, em, local, result)?;
        }
        em.b.emit_add_rsp(self.frame_bytes);
        Ok(())
    }

    /// The fault raised for text a C string cannot carry whole.
    fn nul_fault(&self) -> String {
        format!(
            "fol runtime fault: text passed to '{}' contains a NUL byte, and a C string ends at \
             its first NUL. The provider would read a shorter string than FOL holds.",
            self.site.symbol()
        )
    }

    fn emit_strings(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
    ) -> BackendResult<()> {
        for validate_only in [true, false] {
            for &(local, slot) in &self.cstrings {
                let _ = emit_load_value_addr(ctx, em, local, R10)?;
                load64(&mut em.b, RDI, R10, 0);
                load64(&mut em.b, RSI, R10, 8);
                if validate_only {
                    emit_text_args(ctx, &mut em.b, RDX, RCX, &self.nul_fault());
                    em.b.call_sym("fol_rt_foreign_text_check");
                } else {
                    em.b.store_gpr_to_mem(RSP, slot + 8, RSI, 8);
                    em.b.call_sym("fol_rt_cstr_new");
                    em.b.store_gpr_to_mem(RSP, slot, RAX, 8);
                }
            }
        }
        Ok(())
    }

    fn emit_lists(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
    ) -> BackendResult<()> {
        let nul = self.nul_fault();
        for list in &self.lists {
            let _ = emit_load_value_addr(ctx, em, list.local, RDI)?;
            match list.strings {
                Some(terminated) => {
                    em.b.mov_ri(RSI, i64::from(terminated));
                    emit_text_args(ctx, &mut em.b, RDX, RCX, &nul);
                    em.b.lea_base(R8, RSP, list.slot);
                    em.b.call_sym("fol_rt_foreign_strings_new");
                }
                None => {
                    em.b.mov_ri(RSI, i64::from(list.indirect));
                    em.b.lea_base(RDX, RSP, list.slot);
                    em.b.call_sym("fol_rt_foreign_handles_new");
                }
            }
        }
        Ok(())
    }

    /// Reads every handle address that must outlive the call.
    fn emit_ownership(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
        fc: &LoweredForeignCall,
    ) -> BackendResult<()> {
        for &(local, slot) in &self.consumed {
            emit_keeper_address(ctx, em, local, RAX)?;
            em.b.store_gpr_to_mem(RSP, slot, RAX, 8);
        }
        if let Some((local, slot)) = self.released {
            emit_keeper_address(ctx, em, local, RAX)?;
            em.b.store_gpr_to_mem(RSP, slot, RAX, 8);
        }
        match (&self.keeper, fc.callbacks.callback_kept_by) {
            (Some(Keeper::Context { slot }), _) => {
                em.b.call_sym("fol_rt_callback_context_new");
                em.b.store_gpr_to_mem(RSP, *slot, RAX, 8);
            }
            (Some(Keeper::Argument { slot }), Some(position)) => {
                emit_keeper_address(ctx, em, fc.args[position], RAX)?;
                em.b.store_gpr_to_mem(RSP, *slot, RAX, 8);
            }
            _ => {}
        }
        Ok(())
    }

    fn keeper_slot(&self) -> Option<i64> {
        self.keeper.as_ref().map(|keeper| match keeper {
            Keeper::Argument { slot } | Keeper::Context { slot } => *slot,
        })
    }

    /// Emits each trampoline and lends or keeps the closure behind it.
    fn emit_callbacks(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
        fc: &LoweredForeignCall,
    ) -> BackendResult<()> {
        for trampoline in &self.trampolines {
            let name = &trampoline.symbol;
            let (_, closure) = peeled_type(ctx, em, trampoline.local)?;
            emit_trampoline(ctx, self.site, trampoline, closure, fc)?;
            let _ = emit_load_value_addr(ctx, em, trampoline.local, R10)?;
            if let Some(slot) = self.keeper_slot() {
                em.b.mov_rr(RDX, R10);
                em.b.lea_sym(RSI, name.clone());
                load64(&mut em.b, RDI, RSP, slot);
                em.b.call_sym("fol_rt_callback_keep");
            } else {
                em.b.mov_rr(RSI, R10);
                em.b.lea_sym(RDI, name.clone());
                em.b.call_sym("fol_rt_callback_enter");
            }
        }
        if let (Some(setter), Some(slot)) = (
            fc.callbacks.callback_context_setter.as_deref(),
            self.keeper_slot(),
        ) {
            let symbol = self
                .site
                .import
                .interface
                .routine(setter)
                .map(|routine| routine.symbol.clone())
                .ok_or_else(|| invalid(self.site.symbol(), "names an unknown context setter"))?;
            emit_provider_call(ctx, &mut em.b, &self.site.import, &symbol, |b| {
                load64(b, RDI, RSP, slot);
                load64(b, RSI, RSP, slot);
            })?;
        }
        self.emit_table(em)
    }

    /// Fills the struct of callbacks, on the heap when the keeper owns it.
    fn emit_table(&self, em: &mut RoutineEmitter<'_>) -> BackendResult<()> {
        let (Some((area, pointer, measured)), Some(table)) =
            (&self.table, &self.site.routine.callback_table)
        else {
            return Ok(());
        };
        if self.keeper.is_some() {
            em.b.mov_ri(RDI, measured.size as i64);
            em.b.mov_ri(RSI, measured.align as i64);
            em.b.call_sym("fol_rt_alloc");
        } else {
            area.emit_addr(&mut em.b, R10);
            em.b.emit_zero_bytes(R10, measured.size);
            area.emit_addr(&mut em.b, RAX);
        }
        em.b.store_gpr_to_mem(RSP, *pointer, RAX, 8);
        for field in &table.fields {
            let Some(callback) = &field.callback else {
                continue;
            };
            let placement = measured.field(&field.field).ok_or_else(|| {
                invalid(
                    self.site.symbol(),
                    format!("has no measured field '{}'", field.field),
                )
            })?;
            let trampoline = self
                .trampolines
                .iter()
                .find(|trampoline| trampoline.parameter == *callback)
                .ok_or_else(|| invalid(self.site.symbol(), "leaves a table callback unfilled"))?;
            load64(&mut em.b, R10, RSP, *pointer);
            em.b.lea_sym(RAX, trampoline.symbol.clone());
            em.b.store_gpr_to_mem(R10, placement.offset as i64, RAX, 8);
        }
        if let Some(slot) = self.keeper_slot() {
            load64(&mut em.b, RDI, RSP, slot);
            load64(&mut em.b, RSI, RSP, *pointer);
            em.b.mov_ri(RDX, measured.size as i64);
            em.b.mov_ri(RCX, measured.align as i64);
            em.b.call_sym("fol_rt_callback_keep_table");
        }
        Ok(())
    }

    /// Zeroes the provider's out cells and seeds a written buffer's count.
    fn emit_out_cells(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
    ) -> BackendResult<()> {
        let routine = self.site.routine;
        for &(index, area) in &self.outs {
            let target = pointee(self.site, index)?;
            let size = match self.site.types().get(target) {
                Some(AbiType::Record { .. }) => abi_type_size_align(self.site.types(), target)?.0,
                _ => 8,
            };
            area.emit_addr(&mut em.b, R10);
            em.b.emit_zero_bytes(R10, size.max(1));
        }
        let Some(written) = &routine.written else {
            return Ok(());
        };
        let local = self.written_local()?;
        let _ = emit_load_value_addr(ctx, em, local, R10)?;
        load64(&mut em.b, RDX, R10, 8);
        let ok = em.b.fresh_label("wr_cap");
        em.b.mov_ri(RAX, written.capacity as i64);
        em.b.emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RAX)));
        em.b.jcc_label("jae", ok.clone());
        let text = self.site.fault(&format!(
            "writes up to {} element(s) into '{}', and was handed a buffer of {{}}",
            written.capacity, written.parameter
        ));
        emit_fault(ctx, &mut em.b, &text);
        em.b.label(ok);
        if written.length_in == WrittenLengthIn::Capacity {
            let (area, layout) = self.written_count()?;
            if let Some(max) = length_limit_of(layout) {
                let fits = em.b.fresh_label("wr_max");
                em.b.mov_ri(RAX, max);
                em.b.emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RAX)));
                em.b.jcc_label("jbe", fits.clone());
                em.b.mov_rr(RDX, RAX);
                em.b.label(fits);
            }
            em.b.store_gpr_to_mem(RSP, area.off, RDX, layout.size);
        }
        Ok(())
    }

    fn written_local(&self) -> BackendResult<LoweredLocalId> {
        let name = self
            .site
            .routine
            .written
            .as_ref()
            .map(|written| written.parameter.as_str());
        self.site
            .routine
            .call_parameters()
            .iter()
            .position(|parameter| Some(parameter.name.as_str()) == name)
            .map(|position| self.site.visible[position])
            .ok_or_else(|| invalid(self.site.symbol(), "writes a buffer FOL does not pass"))
    }

    fn written_count(&self) -> BackendResult<(Area, TypeLayout)> {
        let routine = self.site.routine;
        let index = routine
            .written
            .as_ref()
            .and_then(|written| {
                routine
                    .parameters
                    .iter()
                    .position(|parameter| parameter.name == written.length)
            })
            .ok_or_else(|| invalid(self.site.symbol(), "reports no written count"))?;
        self.out_cell(index)
    }

    fn out_cell(&self, index: usize) -> BackendResult<(Area, TypeLayout)> {
        let area = self
            .outs
            .iter()
            .find(|(candidate, _)| *candidate == index)
            .map(|(_, area)| *area)
            .ok_or_else(|| invalid(self.site.symbol(), "has no storage for an out-parameter"))?;
        let target = pointee(self.site, index)?;
        Ok((area, scalar_layout(self.site.types(), target)))
    }

    /// Computes one argument and stores it in its staging slot.
    fn emit_stage(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
        arg: &PlannedArg,
    ) -> BackendResult<()> {
        match &arg.source {
            ArgSource::Zero => em.b.mov_ri(RAX, 0),
            ArgSource::Scalar { local } => {
                let id = emit_load_value_addr(ctx, em, *local, R10)?;
                let layout = ctx.layout.layout_of(id)?;
                if let ValueClass::Float { bits } = layout.class {
                    em.b.load_xmm_from_mem(0, R10, 0, bits);
                    em.b.store_xmm_to_mem(RSP, arg.slot, 0, bits);
                    return Ok(());
                }
                if layout.size > 8 {
                    return Err(unsupported(
                        self.site.symbol(),
                        "takes a wide scalar argument",
                    ));
                }
                em.b.load_from_mem(RAX, R10, 0, layout);
            }
            ArgSource::HandleAddress { local, slot } => {
                let _ = emit_load_value_addr(ctx, em, *local, R10)?;
                load64(&mut em.b, RAX, R10, 0);
                em.b.store_gpr_to_mem(RSP, *slot, RAX, 8);
                em.b.lea_base(RAX, RSP, *slot);
            }
            ArgSource::Record {
                local,
                size,
                staged,
            } => {
                let _ = emit_load_value_addr(ctx, em, *local, R11)?;
                match staged {
                    Some(area) => {
                        area.emit_addr(&mut em.b, R10);
                        em.b.emit_copy_bytes(R10, R11, *size);
                        area.emit_addr(&mut em.b, RAX);
                    }
                    None => em.b.mov_rr(RAX, R11),
                }
            }
            ArgSource::RecordValue { local, size } => {
                let _ = emit_load_value_addr(ctx, em, *local, R11)?;
                em.b.lea_base(R10, RSP, arg.slot);
                em.b.emit_copy_bytes(R10, R11, *size);
                return Ok(());
            }
            ArgSource::CString { index } => load64(&mut em.b, RAX, RSP, self.cstrings[*index].1),
            ArgSource::List { index } => load64(&mut em.b, RAX, RSP, self.lists[*index].slot),
            ArgSource::VecData {
                local,
                null_when_empty,
            } => {
                let _ = emit_load_value_addr(ctx, em, *local, R10)?;
                load64(&mut em.b, RAX, R10, 0);
                if *null_when_empty {
                    let filled = em.b.fresh_label("raw_full");
                    load64(&mut em.b, R11, R10, 8);
                    test_reg(&mut em.b, R11);
                    em.b.jcc_label("jnz", filled.clone());
                    em.b.mov_ri(RAX, 0);
                    em.b.label(filled);
                }
            }
            ArgSource::VecLength { local, max } => {
                let _ = emit_load_value_addr(ctx, em, *local, R10)?;
                load64(&mut em.b, RAX, R10, 8);
                if let Some(max) = max {
                    let ok = em.b.fresh_label("len_fits");
                    em.b.mov_ri(R11, *max);
                    em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(R11)));
                    em.b.jcc_label("jbe", ok.clone());
                    em.b.mov_rr(RDX, RAX);
                    let text = format!(
                        "fol runtime fault: a buffer of {{}} element(s) does not fit the length \
                         type '{}' declares. Passing it would hand C a count it cannot represent.",
                        self.site.symbol()
                    );
                    emit_abort(ctx, &mut em.b, &text);
                    em.b.label(ok);
                }
            }
            ArgSource::Address { area } => area.emit_addr(&mut em.b, RAX),
            ArgSource::Callback { index } => {
                em.b.lea_sym(RAX, self.trampolines[*index].symbol.clone());
            }
            ArgSource::Context => match (self.keeper_slot(), self.trampolines.first()) {
                (Some(slot), _) => load64(&mut em.b, RAX, RSP, slot),
                (None, Some(trampoline)) => {
                    let _ = emit_load_value_addr(ctx, em, trampoline.local, RAX)?;
                }
                (None, None) => em.b.mov_ri(RAX, 0),
            },
            ArgSource::Table => {
                let pointer = self
                    .table
                    .as_ref()
                    .map(|(_, pointer, _)| *pointer)
                    .ok_or_else(|| invalid(self.site.symbol(), "has no callback table"))?;
                load64(&mut em.b, RAX, RSP, pointer);
            }
        }
        em.b.store_gpr_to_mem(RSP, arg.slot, RAX, 8);
        Ok(())
    }

    /// Loads the staged arguments, calls the provider, and saves its registers.
    fn emit_native_call(&self, ctx: &mut ModuleContext<'_>, em: &mut RoutineEmitter<'_>) {
        if ctx.is_small() {
            ctx.c_boundary
                .add_import(self.site.symbol(), self.shape.clone());
        }
        let b = &mut em.b;
        if let Some((resolver, slot)) = &self.callee {
            b.call_sym(resolver.clone());
            b.store_gpr_to_mem(RSP, *slot, RAX, 8);
        }
        for arg in &self.args {
            if let CParamLoc::Stack(disp) = arg.loc {
                b.lea_base(R10, RSP, disp - 16);
                b.lea_base(R11, RSP, arg.slot);
                b.emit_copy_bytes(R10, R11, arg.size);
            }
        }
        for arg in &self.args {
            let CParamLoc::Regs(regs) = &arg.loc else {
                continue;
            };
            for (eightbyte, reg) in regs.iter().enumerate() {
                let off = arg.slot + eightbyte as i64 * 8;
                match *reg {
                    CRegKind::Xmm(xmm) => b.load_xmm_from_mem(xmm, RSP, off, 64),
                    CRegKind::Gpr(gpr) => load64(b, SYSV_GPR_ARGS[gpr as usize], RSP, off),
                }
            }
        }
        if let Some(area) = self.sret {
            area.emit_addr(b, RDI);
        }
        match &self.callee {
            Some((_, slot)) => {
                load64(b, R11, RSP, *slot);
                b.mov_ri(RAX, i64::from(self.xmm_used));
                ctx.mark_c_call(b, self.shape.clone());
                b.call_reg(R11);
            }
            None => {
                b.mov_ri(RAX, i64::from(self.xmm_used));
                ctx.mark_c_call(b, self.shape.clone());
                b.call_sym(self.site.symbol());
            }
        }
        b.store_gpr_to_mem(RSP, self.returned, RAX, 8);
        b.store_gpr_to_mem(RSP, self.returned + 8, RDX, 8);
        b.store_xmm_to_mem(RSP, self.returned + 16, 0, 64);
        b.store_xmm_to_mem(RSP, self.returned + 24, 1, 64);
    }

    /// Builds the FOL result from the provider's return value and out cells.
    fn emit_result(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
    ) -> BackendResult<()> {
        let routine = self.site.routine;
        let types = self.site.types();
        let ImportErrorConvention::Status { success, .. } = &routine.error else {
            if routine.written.is_some() {
                self.emit_written(ctx, em)?;
            }
            return self.emit_success(ctx, em);
        };
        let ok = em.b.fresh_label("st_ok");
        let done = em.b.fresh_label("st_done");
        let status = scalar_layout(types, routine.result);
        em.b.load_from_mem(RAX, RSP, self.returned, status);
        for code in success {
            em.b.mov_ri(R11, *code);
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(R11)));
            em.b.jcc_label("je", ok.clone());
        }
        if let Some(ResultPlan {
            area,
            payload,
            error: Some(error),
            ..
        }) = &self.result
        {
            area.emit_addr(&mut em.b, R10);
            em.b.store_gpr_to_mem(R10, *payload, RAX, error.size);
            em.b.mov_ri(RAX, 1);
            em.b.store_gpr_to_mem(R10, 0, RAX, 1);
        }
        if routine.written.is_some() {
            let _ = emit_load_value_addr(ctx, em, self.written_local()?, RDI)?;
            em.b.mov_ri(RSI, 0);
            em.b.call_sym("fol_rt_vec_truncate");
        }
        em.b.jmp_label(done.clone());
        em.b.label(ok);
        if let Some(result) = &self.result {
            result.area.emit_addr(&mut em.b, R10);
            em.b.mov_ri(RAX, 0);
            em.b.store_gpr_to_mem(R10, 0, RAX, 1);
        }
        if routine.written.is_some() {
            let (count, layout) = self.emit_written(ctx, em)?;
            if let Some(result) = &self.result {
                result.area.emit_addr(&mut em.b, R10);
                em.b.load_from_mem(RAX, RSP, count.off, layout);
                em.b.store_gpr_to_mem(R10, result.payload, RAX, layout.size);
            }
        } else if let (Some(result), Some(index)) = (&self.result, routine.out_parameter_index()) {
            let (cell, layout) = self.out_cell(index)?;
            if matches!(
                types.get(pointee(self.site, index)?),
                Some(AbiType::Record { .. })
            ) {
                self.emit_copy_record(ctx, em, result, |b| cell.emit_addr(b, R11))?;
            } else {
                emit_scalar_load(&mut em.b, cell.off, layout);
                self.emit_adopt(ctx, em, result, layout)?;
            }
        }
        em.b.label(done);
        Ok(())
    }

    /// Checks the reported count and shortens FOL's vector to it.
    fn emit_written(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
    ) -> BackendResult<(Area, TypeLayout)> {
        let (count, layout) = self.written_count()?;
        let local = self.written_local()?;
        let ok = em.b.fresh_label("wr_ok");
        let _ = emit_load_value_addr(ctx, em, local, R10)?;
        em.b.load_from_mem(RDX, RSP, count.off, layout);
        em.b.emit2(
            "cmp",
            Operand::Reg(reg64(RDX)),
            Operand::Mem(mem_base(R10, 8, Some(64))),
        );
        em.b.jcc_label("jbe", ok.clone());
        let text = self
            .site
            .fault("reported writing {} element(s), more than its buffer holds");
        emit_fault(ctx, &mut em.b, &text);
        em.b.label(ok);
        em.b.mov_rr(RSI, RDX);
        em.b.mov_rr(RDI, R10);
        em.b.call_sym("fol_rt_vec_truncate");
        Ok((count, layout))
    }

    /// Converts an infallible routine's return value.
    fn emit_success(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
    ) -> BackendResult<()> {
        let routine = self.site.routine;
        let types = self.site.types();
        let produces = routine
            .owned_buffer
            .as_ref()
            .is_some_and(|use_| use_.role == BufferRole::Produces);
        let Some(result) = &self.result else {
            return Ok(());
        };
        if produces || routine.borrowed_array_length.is_some() {
            return self.emit_copied_buffer(ctx, em, result, produces);
        }
        if let Some(AbiType::Record { .. }) = types.get(routine.result) {
            if let Some(area) = self.sret {
                return self.emit_copy_record(ctx, em, result, |b| area.emit_addr(b, R11));
            }
            let (size, _) = abi_type_size_align(types, routine.result)?;
            let mut classes = [EightbyteClass::NoClass; 2];
            classify_abi_type_eightbytes(types, routine.result, 0, &mut classes)?;
            let mut gpr = 0;
            let mut xmm = 16;
            let staged = self.returned;
            for (index, class) in classes[..size.div_ceil(8) as usize].iter().enumerate() {
                let next = if *class == EightbyteClass::Sse {
                    &mut xmm
                } else {
                    &mut gpr
                };
                load64(
                    &mut em.b,
                    if index == 0 { RAX } else { RDX },
                    RSP,
                    staged + *next,
                );
                *next += 8;
            }
            em.b.store_gpr_to_mem(RSP, staged, RAX, 8);
            em.b.store_gpr_to_mem(RSP, staged + 8, RDX, 8);
            return self.emit_copy_record(ctx, em, result, |b| b.lea_base(R11, RSP, staged));
        }
        let layout = scalar_layout(types, routine.result);
        let off = match layout.class {
            ValueClass::Float { .. } => self.returned + 16,
            _ => self.returned,
        };
        emit_scalar_load(&mut em.b, off, layout);
        self.emit_adopt(ctx, em, result, layout)
    }

    fn emit_copy_record(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
        result: &ResultPlan,
        source: impl FnOnce(&mut FnBuilder),
    ) -> BackendResult<()> {
        let (size, _) = verify_record(ctx, &self.site.import, result.ok_type)?;
        source(&mut em.b);
        result.area.emit_addr(&mut em.b, R10);
        em.b.lea_base(R10, R10, result.payload);
        em.b.emit_copy_bytes(R10, R11, size);
        Ok(())
    }

    /// Copies provider memory into an owned vector, releasing it when owned.
    fn emit_copied_buffer(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
        result: &ResultPlan,
        owned: bool,
    ) -> BackendResult<()> {
        let routine = self.site.routine;
        let resolved = ctx.layout.resolve_type_id(result.ok_type)?;
        let Some(LoweredType::Vector { element_type }) =
            ctx.workspace.type_table().get(resolved).cloned()
        else {
            return Err(invalid(
                self.site.symbol(),
                "returns a buffer that is not a vector",
            ));
        };
        let element = ctx.layout.resolve_type_id(element_type)?;
        if matches!(
            ctx.workspace.type_table().get(element),
            Some(LoweredType::ForeignRecord { .. })
        ) {
            verify_record(ctx, &self.site.import, element)?;
        }
        let element = ctx.layout.layout_of(element)?;
        let length_index = if owned {
            routine.owned_length_index()
        } else {
            routine.borrowed_array_length_index()
        }
        .ok_or_else(|| invalid(self.site.symbol(), "reports no buffer length"))?;
        let length = self.out_cell(length_index)?;
        let capacity = routine
            .owned_capacity_index()
            .map(|index| self.out_cell(index))
            .transpose()?;

        load64(&mut em.b, RDI, RSP, self.returned);
        em.b.load_from_mem(RSI, RSP, length.0.off, length.1);
        match capacity {
            Some((area, layout)) => em.b.load_from_mem(RDX, RSP, area.off, layout),
            None => em.b.mov_ri(RDX, 0),
        }
        em.b.mov_ri(RCX, i64::from(capacity.is_some()));
        em.b.mov_ri(R8, element.stride() as i64);
        em.b.mov_ri(R9, element.align.max(1) as i64);
        let copy = em.b.fresh_label("buf_copy");
        let done = em.b.fresh_label("buf_done");
        let empty = em.b.fresh_label("buf_empty");
        if !owned {
            // A lent array is empty when either half of it is missing.
            let counted = em.b.fresh_label("buf_counted");
            test_reg(&mut em.b, RSI);
            em.b.jcc_label("jz", empty.clone());
            em.b.jcc_label("js", counted.clone());
            test_reg(&mut em.b, RDI);
            em.b.jcc_label("jz", empty.clone());
            em.b.label(counted);
        }
        em.b.call_sym("fol_rt_foreign_buffer_check");
        em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Imm(0));
        em.b.jcc_label("je", copy.clone());
        em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Imm(BUFFER_EMPTY));
        em.b.jcc_label("je", empty.clone());

        let faults = [
            (
                BUFFER_NULL,
                "returned NULL but reported a nonzero length",
                None,
            ),
            (
                BUFFER_BAD_CAPACITY,
                "reported an invalid buffer capacity",
                Some(None),
            ),
            (
                BUFFER_BAD_LENGTH,
                "reported an invalid buffer length",
                Some(capacity),
            ),
            (
                BUFFER_OVERRUN,
                "reported a longer buffer than the capacity it allocated",
                Some(capacity),
            ),
        ];
        for (code, text, release) in faults {
            let next = em.b.fresh_label("buf_next");
            em.b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Imm(code));
            em.b.jcc_label("jne", next.clone());
            if let (true, Some(length)) = (owned, release) {
                self.emit_release_buffer(ctx, em, length)?;
            }
            let text = self.site.fault(text);
            emit_fault(ctx, &mut em.b, &text);
            em.b.label(next);
        }
        if owned {
            self.emit_release_buffer(ctx, em, Some(length))?;
        }
        let text = self.site.fault("returned an unaligned buffer pointer");
        emit_fault(ctx, &mut em.b, &text);

        for (label, release) in [(copy, owned), (empty, false)] {
            em.b.label(label);
            load64(&mut em.b, RDI, RSP, self.returned);
            em.b.load_from_mem(RSI, RSP, length.0.off, length.1);
            em.b.mov_ri(RDX, element.stride() as i64);
            em.b.mov_ri(RCX, element.align.max(1) as i64);
            result.area.emit_addr(&mut em.b, R8);
            em.b.lea_base(R8, R8, result.payload);
            em.b.call_sym("fol_rt_foreign_buffer_copy");
            if release {
                self.emit_release_buffer(ctx, em, Some(length))?;
            }
            em.b.jmp_label(done.clone());
        }
        em.b.label(done);
        Ok(())
    }

    /// Calls the buffer domain's release with the address and `length`.
    fn emit_release_buffer(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
        length: Option<(Area, TypeLayout)>,
    ) -> BackendResult<()> {
        let routine = self.site.routine;
        let release = routine
            .owned_destroy
            .as_ref()
            .and_then(|symbol| {
                self.site
                    .import
                    .interface
                    .routines
                    .iter()
                    .find(|candidate| candidate.symbol == *symbol)
            })
            .ok_or_else(|| invalid(self.site.symbol(), "has no release for its buffer"))?;
        let length_name = release
            .owned_buffer
            .as_ref()
            .map(|use_| use_.length.as_str())
            .unwrap_or_default();
        if release.parameters.len() > SYSV_GPR_ARGS.len() {
            return Err(unsupported(
                &release.symbol,
                "takes too many release arguments",
            ));
        }
        let returned = self.returned;
        emit_provider_call(ctx, &mut em.b, &self.site.import, &release.symbol, |b| {
            for (parameter, &reg) in release.parameters.iter().zip(&SYSV_GPR_ARGS) {
                if parameter.name != length_name {
                    load64(b, reg, RSP, returned);
                } else if let Some((area, layout)) = length {
                    b.load_from_mem(reg, RSP, area.off, layout);
                } else {
                    b.mov_ri(reg, 0);
                }
            }
        })
    }

    /// Stores the value in `rax` or `xmm0` as the routine's success value.
    fn emit_adopt(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
        result: &ResultPlan,
        layout: TypeLayout,
    ) -> BackendResult<()> {
        let context = match &self.keeper {
            Some(Keeper::Context { slot }) => Some(*slot),
            _ => None,
        };
        emit_adopt_value(ctx, em, self.site, result, layout, context)
    }

    fn emit_cleanup(
        &self,
        ctx: &mut ModuleContext<'_>,
        em: &mut RoutineEmitter<'_>,
    ) -> BackendResult<()> {
        if self.keeper.is_none() && !self.trampolines.is_empty() {
            em.b.mov_ri(RDI, self.trampolines.len() as i64);
            em.b.call_sym("fol_rt_callback_leave");
        }
        for &(_, slot) in &self.cstrings {
            load64(&mut em.b, RDI, RSP, slot);
            load64(&mut em.b, RSI, RSP, slot + 8);
            em.b.call_sym("fol_rt_cstr_free");
        }
        for list in &self.lists {
            load64(&mut em.b, RDI, RSP, list.slot + 8);
            em.b.call_sym("fol_rt_foreign_list_free");
        }
        for arg in &self.args {
            if let ArgSource::Record {
                local,
                size,
                staged: Some(area),
            } = &arg.source
            {
                let _ = emit_load_value_addr(ctx, em, *local, R10)?;
                area.emit_addr(&mut em.b, R11);
                em.b.emit_copy_bytes(R10, R11, *size);
            }
        }
        for slot in self
            .consumed
            .iter()
            .chain(self.released.iter())
            .map(|(_, slot)| *slot)
        {
            load64(&mut em.b, RDI, RSP, slot);
            em.b.call_sym("fol_rt_callback_release");
        }
        Ok(())
    }
}

/// Loads a staged C scalar into `rax` or `xmm0`.
fn emit_scalar_load(b: &mut FnBuilder, off: i64, layout: TypeLayout) {
    match layout.class {
        ValueClass::Float { bits } => b.load_xmm_from_mem(0, RSP, off, bits),
        _ => b.load_from_mem(RAX, RSP, off, layout),
    }
}

/// The largest count a length parameter can carry, when it is narrower than 64 bits.
fn length_limit(types: &AbiTypeTable, id: AbiTypeId) -> Option<i64> {
    length_limit_of(scalar_layout(types, id))
}

fn length_limit_of(layout: TypeLayout) -> Option<i64> {
    match layout.class {
        ValueClass::Int { signed, bits } if bits < 64 => {
            let bits = if signed { bits - 1 } else { bits };
            Some((1i64 << bits) - 1)
        }
        _ => None,
    }
}

/// The address a keeper is known by: a handle's value, or a record's address.
fn emit_keeper_address(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local: LoweredLocalId,
    dst: u8,
) -> BackendResult<()> {
    let (_, ty) = peeled_type(ctx, em, local)?;
    let _ = emit_load_value_addr(ctx, em, local, R10)?;
    if matches!(ty, LoweredType::ForeignRecord { .. }) {
        em.b.mov_rr(dst, R10);
    } else {
        load64(&mut em.b, dst, R10, 0);
    }
    Ok(())
}

fn plan_result(
    ctx: &mut ModuleContext<'_>,
    em: &RoutineEmitter<'_>,
    error_type: Option<LoweredTypeId>,
    frame: &mut Frame,
    local: LoweredLocalId,
) -> BackendResult<ResultPlan> {
    let ok_type = em.local_type(local)?;
    if let Some(error_type) = error_type {
        let recover = ctx.layout.recover_layout(Some(ok_type), error_type)?;
        return Ok(ResultPlan {
            area: frame.area(recover.size, recover.align),
            size: recover.size,
            payload: recover.payload_offset as i64,
            ok_type,
            error: Some(recover.err_layout),
        });
    }
    let layout = ctx.layout.layout_of(ok_type)?;
    Ok(ResultPlan {
        area: frame.area(layout.size, layout.align),
        size: layout.size,
        payload: 0,
        ok_type,
        error: None,
    })
}

/// Stores the C value in `rax` or `xmm0` as the FOL type `result` expects.
fn emit_adopt_value(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    site: &Site<'_>,
    result: &ResultPlan,
    layout: TypeLayout,
    context: Option<i64>,
) -> BackendResult<()> {
    let resolved = ctx.layout.resolve_type_id(result.ok_type)?;
    let ty = ctx.workspace.type_table().get(resolved).cloned();
    match ty {
        Some(LoweredType::Builtin(LoweredBuiltinType::Never)) => Ok(()),
        Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => {
            em.b.mov_rr(RDI, RAX);
            result.area.emit_addr(&mut em.b, RSI);
            em.b.lea_base(RSI, RSI, result.payload);
            em.b.call_sym("fol_rt_str_from_cstr");
            Ok(())
        }
        Some(LoweredType::ForeignHandle { .. }) => {
            let live = em.b.fresh_label("h_live");
            result.area.emit_addr(&mut em.b, R10);
            em.b.store_gpr_to_mem(R10, result.payload, RAX, 8);
            test_reg(&mut em.b, RAX);
            em.b.jcc_label("jnz", live.clone());
            let text = format!(
                "fol runtime fault: '{}' is declared to produce an opaque handle but returned \
                 NULL. Adopting it would owe a release on nothing. If NULL is how this routine \
                 reports failure, declare a status convention for it in the annotation overlay.",
                site.symbol()
            );
            emit_abort(ctx, &mut em.b, &text);
            em.b.label(live);
            if let Some(slot) = context {
                em.b.mov_rr(RDI, RAX);
                load64(&mut em.b, RSI, RSP, slot);
                em.b.call_sym("fol_rt_callback_bind");
            }
            Ok(())
        }
        Some(LoweredType::Optional { inner }) => {
            let inner = ctx.layout.resolve_type_id(inner)?;
            if !matches!(
                ctx.workspace.type_table().get(inner),
                Some(LoweredType::ForeignHandle { .. })
            ) {
                return Err(unsupported(
                    site.symbol(),
                    "returns an optional that is not a handle",
                ));
            }
            let shell = ctx.layout.shell_layout(resolved)?;
            em.b.mov_rr(RCX, RAX);
            result.area.emit_addr(&mut em.b, R10);
            em.b.lea_base(R10, R10, result.payload);
            em.b.emit_zero_bytes(R10, shell.size);
            test_reg(&mut em.b, RCX);
            em.b.emit1("setne", Operand::Reg(reg8(RAX)));
            result.area.emit_addr(&mut em.b, R10);
            em.b.store_gpr_to_mem(R10, result.payload, RAX, 1);
            em.b.store_gpr_to_mem(R10, result.payload + shell.payload_offset as i64, RCX, 8);
            if let Some(slot) = context {
                let nil = em.b.fresh_label("h_nil");
                let done = em.b.fresh_label("h_done");
                test_reg(&mut em.b, RCX);
                em.b.jcc_label("jz", nil.clone());
                em.b.mov_rr(RDI, RCX);
                load64(&mut em.b, RSI, RSP, slot);
                em.b.call_sym("fol_rt_callback_bind");
                em.b.jmp_label(done.clone());
                em.b.label(nil);
                load64(&mut em.b, RDI, RSP, slot);
                em.b.call_sym("fol_rt_callback_release");
                em.b.label(done);
            }
            Ok(())
        }
        Some(LoweredType::Borrowed { .. } | LoweredType::Owned { .. }) => {
            Err(unsupported(site.symbol(), "returns a loan"))
        }
        _ => {
            let stored = ctx.layout.layout_of(resolved)?;
            result.area.emit_addr(&mut em.b, R10);
            match (stored.class, layout.class) {
                (ValueClass::Float { bits }, ValueClass::Float { .. }) => {
                    em.b.store_xmm_to_mem(R10, result.payload, 0, bits);
                }
                _ if stored.size <= 8 => {
                    em.b.store_gpr_to_mem(R10, result.payload, RAX, stored.size);
                }
                _ => return Err(unsupported(site.symbol(), "returns an unsupported value")),
            }
            Ok(())
        }
    }
}

/// The function that resolves `symbol` at run time, or `None` when it is linked.
fn import_resolver(
    ctx: &mut ModuleContext<'_>,
    import: &LinkedImport,
    symbol: &str,
) -> BackendResult<Option<String>> {
    let loaded = import
        .interface
        .routines
        .iter()
        .any(|routine| routine.symbol == symbol && routine.loader.is_some());
    if loaded || import.dynamic_soname.is_some() {
        emit_symbol_resolver(ctx, import, symbol).map(Some)
    } else {
        Ok(None)
    }
}

/// Calls a provider routine whose arguments `load` places without touching `rax`.
fn emit_provider_call(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    import: &LinkedImport,
    symbol: &str,
    load: impl FnOnce(&mut FnBuilder),
) -> BackendResult<()> {
    match import_resolver(ctx, import, symbol)? {
        Some(resolver) => {
            b.call_sym(resolver);
            load(b);
            ctx.mark_c_call(b, CShape::registers());
            b.call_reg(RAX);
        }
        None => {
            load(b);
            b.call_sym(symbol);
        }
    }
    Ok(())
}

/// Emits, once per symbol, a function returning its cached run-time address.
///
/// The cache is `{generation, address}`. The runtime publishes both under the
/// lock that opens libraries, address first, and the address is read last here,
/// so a matching generation always comes with an address resolved in it.
fn emit_symbol_resolver(
    ctx: &mut ModuleContext<'_>,
    import: &LinkedImport,
    symbol: &str,
) -> BackendResult<String> {
    let alias = &import.interface.alias;
    let name = format!("__fol_import_{}_{alias}_{symbol}", alias.len());
    if !ctx.import_resolvers.insert(name.clone()) {
        return Ok(name);
    }
    let cache = resolver_cache(&name);

    let loader = import
        .interface
        .routines
        .iter()
        .find(|routine| routine.symbol == symbol)
        .and_then(|routine| routine.loader.clone());
    let dynamic = import.dynamic_soname.as_deref();
    let mut b = FnBuilder::new(&name);
    let resolve = b.fresh_label("sym_resolve");
    let mut cursor = 16u64;
    let generation = alloc_frame_slot(&mut cursor, 8, 8)?;
    b.emit_prologue(16);
    if dynamic.is_some() {
        b.call_sym("fol_rt_dynamic_generation");
        b.store_gpr_to_mem(RBP, generation, RAX, 8);
        b.emit2(
            "cmp",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rip_sym(cache.clone(), 0, Some(64))),
        );
        b.jcc_label("jne", resolve.clone());
    }
    b.lea_sym(R10, cache.clone());
    load64(&mut b, RAX, R10, 8);
    test_reg(&mut b, RAX);
    b.jcc_label("jnz", b.epilogue_label.clone());
    b.label(resolve);

    let text = ctx.intern_str(symbol.as_bytes());
    match (&loader, dynamic) {
        (Some(loader), _) => {
            if loader == symbol {
                return Err(invalid(symbol, "names itself as its loader"));
            }
            emit_provider_call(ctx, &mut b, import, loader, |b| b.lea_sym(RDI, text))?;
            let found = b.fresh_label("sym_found");
            test_reg(&mut b, RAX);
            b.jcc_label("jnz", found.clone());
            emit_fault(
                ctx,
                &mut b,
                &format!("fol interop fault: loader '{loader}' returned NULL for '{symbol}'"),
            );
            b.label(found);
        }
        (None, Some(soname)) => {
            emit_import_args(ctx, &mut b, alias, soname);
            b.lea_sym(RCX, text);
            b.call_sym("fol_rt_dynamic_symbol");
        }
        (None, None) => return Err(invalid(symbol, "has no run-time source")),
    }
    if dynamic.is_some() {
        b.lea_sym(RDI, cache);
        load64(&mut b, RSI, RBP, generation);
        b.mov_rr(RDX, RAX);
        b.call_sym("fol_rt_dynamic_publish");
    } else {
        b.lea_sym(R10, cache);
        b.store_gpr_to_mem(R10, 8, RAX, 8);
    }
    b.emit_epilogue(16);
    ctx.text
        .functions
        .push(make_asma_function(name.clone(), false, b.items));
    Ok(name)
}

fn resolver_cache(resolver: &str) -> String {
    format!("{resolver}_cache")
}

/// Makes room for the addresses that resolvers find.
pub fn emit_resolver_caches(ctx: &mut ModuleContext<'_>) {
    for name in &ctx.import_resolvers {
        let label = DataItem::Label {
            name: resolver_cache(name),
            export: false,
        };
        let cache = [DataItem::Align(8), label, DataItem::Zero(16)];
        ctx.bss.data.extend(cache);
    }
}

/// Drops the old value of `local` and moves the finished result into it.
fn commit_result(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    local: LoweredLocalId,
    result: &ResultPlan,
) -> BackendResult<()> {
    emit_drop_local_slot(ctx, em, local)?;
    let off = em.local_off(local)?;
    em.b.lea_rbp(R10, off);
    result.area.emit_addr(&mut em.b, R11);
    em.b.emit_copy_bytes(R10, R11, result.size);
    Ok(())
}

/// Passes a dynamic import's alias and default library as the first arguments.
fn emit_import_args(ctx: &mut ModuleContext<'_>, b: &mut FnBuilder, alias: &str, soname: &str) {
    let alias = ctx.intern_str(alias.as_bytes());
    b.lea_sym(RDI, alias);
    emit_text_args(ctx, b, RSI, RDX, soname);
}

/// Emits `load`, `available`, and `load_error` of a dynamic import.
fn emit_dynamic_control(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    site: &Site<'_>,
) -> BackendResult<()> {
    let soname = site
        .import
        .dynamic_soname
        .clone()
        .ok_or_else(|| invalid(site.symbol(), "controls an import that is not dynamic"))?;
    let alias = &site.import.interface.alias;
    let mut frame = Frame { cursor: 0 };
    let path = frame.take(16, 8);
    let answer = frame.take(8, 8);
    let result = instr
        .result
        .map(|local| plan_result(ctx, em, None, &mut frame, local).map(|plan| (local, plan)))
        .transpose()?;
    let frame_bytes = align_up(frame.cursor, 16);
    em.b.emit_sub_rsp(frame_bytes);
    match (site.symbol(), &result) {
        (DYNAMIC_ERROR_SYMBOL, Some((_, plan))) => {
            emit_import_args(ctx, &mut em.b, alias, &soname);
            plan.area.emit_addr(&mut em.b, RSI);
            em.b.call_sym("fol_rt_dynamic_error");
        }
        (DYNAMIC_ERROR_SYMBOL, None) => {}
        (DYNAMIC_AVAILABLE_SYMBOL, _) => {
            emit_import_args(ctx, &mut em.b, alias, &soname);
            em.b.call_sym("fol_rt_dynamic_available");
            em.b.store_gpr_to_mem(RSP, answer, RAX, 8);
        }
        _ => {
            let &local = site
                .visible
                .first()
                .ok_or_else(|| invalid(site.symbol(), "loads a library without a path"))?;
            let _ = emit_load_value_addr(ctx, em, local, R10)?;
            load64(&mut em.b, RDI, R10, 0);
            load64(&mut em.b, RSI, R10, 8);
            em.b.store_gpr_to_mem(RSP, path + 8, RSI, 8);
            em.b.call_sym("fol_rt_cstr_new");
            em.b.store_gpr_to_mem(RSP, path, RAX, 8);
            emit_import_args(ctx, &mut em.b, alias, &soname);
            load64(&mut em.b, RCX, RSP, path);
            em.b.call_sym("fol_rt_dynamic_load");
            em.b.store_gpr_to_mem(RSP, answer, RAX, 8);
            load64(&mut em.b, RDI, RSP, path);
            load64(&mut em.b, RSI, RSP, path + 8);
            em.b.call_sym("fol_rt_cstr_free");
        }
    }
    if let Some((local, plan)) = &result {
        if site.symbol() != DYNAMIC_ERROR_SYMBOL {
            load64(&mut em.b, RAX, RSP, answer);
            plan.area.emit_addr(&mut em.b, R10);
            em.b.store_gpr_to_mem(R10, 0, RAX, 1);
        }
        commit_result(ctx, em, *local, plan)?;
    }
    em.b.emit_add_rsp(frame_bytes);
    Ok(())
}

/// Emits a fault taken when `reg` is not a multiple of `align`.
fn emit_require_aligned(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    reg: u8,
    align: u64,
    text: &str,
) {
    if align <= 1 {
        return;
    }
    let ok = b.fresh_label("aligned");
    b.emit2(
        "test",
        Operand::Reg(reg64(reg)),
        Operand::Imm(align as i64 - 1),
    );
    b.jcc_label("jz", ok.clone());
    emit_fault(ctx, b, text);
    b.label(ok);
}

/// Reads one field of the record behind a handle, without calling the provider.
fn emit_field_read(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    instr: &LoweredInstr,
    site: &Site<'_>,
    read: &FieldRead,
) -> BackendResult<()> {
    let Some(local) = instr.result else {
        return Ok(());
    };
    let routine = site.routine;
    let types = site.types();
    let name = &routine.fol_name;
    let domain = match routine
        .parameters
        .first()
        .and_then(|parameter| types.get(parameter.type_id))
    {
        Some(AbiType::OpaqueHandle { name }) => name.clone(),
        _ => routine
            .handle
            .as_ref()
            .map(|use_| use_.domain.clone())
            .unwrap_or_default(),
    };
    let record = site
        .import
        .handle_record(&domain)
        .ok_or_else(|| invalid(name, format!("reads through unmeasured handle '{domain}'")))?;
    let field = record
        .field(&read.field)
        .ok_or_else(|| invalid(name, format!("reads unmeasured field '{}'", read.field)))?
        .clone();
    let record_align = record.align;
    let &handle = site
        .visible
        .first()
        .ok_or_else(|| invalid(name, "reads a field without a handle"))?;

    let mut frame = Frame { cursor: 0 };
    let result = plan_result(ctx, em, None, &mut frame, local)?;
    let frame_bytes = align_up(frame.cursor, 16);
    let handle_fault = format!("fol interop fault: '{name}' received null or unaligned handle");
    em.b.emit_sub_rsp(frame_bytes);
    emit_keeper_address(ctx, em, handle, RCX)?;
    let live = em.b.fresh_label("fr_live");
    test_reg(&mut em.b, RCX);
    em.b.jcc_label("jnz", live.clone());
    emit_fault(ctx, &mut em.b, &handle_fault);
    em.b.label(live);
    emit_require_aligned(ctx, &mut em.b, RCX, record_align, &handle_fault);

    let value = scalar_layout(types, routine.result);
    let offset = field.offset as i64;
    match read.kind {
        FieldReadKind::ScalarOrHandle if read.by_address => {
            em.b.lea_base(RAX, RCX, offset);
            emit_adopt_value(ctx, em, site, &result, value, None)?;
        }
        FieldReadKind::ScalarOrHandle => {
            let stored = stored_layout(value, field.size, name)?;
            match stored.class {
                ValueClass::Float { bits } => em.b.load_xmm_from_mem(0, RCX, offset, bits),
                _ => em.b.load_from_mem(RAX, RCX, offset, stored),
            }
            emit_adopt_value(ctx, em, site, &result, value, None)?;
        }
        FieldReadKind::CopiedString => {
            load64(&mut em.b, RAX, RCX, offset);
            emit_adopt_value(ctx, em, site, &result, value, None)?;
        }
        FieldReadKind::ByteSlice => {
            let &count = site
                .visible
                .get(1)
                .ok_or_else(|| invalid(name, "reads bytes without a count"))?;
            let positive = em.b.fresh_label("fr_count");
            load64(&mut em.b, RDI, RCX, offset);
            let _ = emit_load_value_addr(ctx, em, count, R10)?;
            load64(&mut em.b, RSI, R10, 0);
            em.b.emit2("cmp", Operand::Reg(reg64(RSI)), Operand::Imm(0));
            em.b.jcc_label("jg", positive.clone());
            em.b.mov_ri(RSI, 0);
            em.b.label(positive);
            em.b.mov_ri(RDX, 1);
            em.b.mov_ri(RCX, 1);
            result.area.emit_addr(&mut em.b, R8);
            em.b.call_sym("fol_rt_foreign_buffer_copy");
        }
        FieldReadKind::ArrayElement { double_indirection } => {
            emit_element_read(ctx, em, site, &result, offset, double_indirection)?;
        }
    }
    commit_result(ctx, em, local, &result)?;
    em.b.emit_add_rsp(frame_bytes);
    Ok(())
}

/// The layout of a field whose C width may differ from the value FOL reads.
fn stored_layout(value: TypeLayout, size: u64, name: &str) -> BackendResult<TypeLayout> {
    let class = match value.class {
        ValueClass::Int { signed, .. } if matches!(size, 1 | 2 | 4 | 8) => ValueClass::Int {
            signed,
            bits: size as u16 * 8,
        },
        class if size == value.size => class,
        _ => return Err(unsupported(name, "reads a field of another width")),
    };
    Ok(TypeLayout {
        size,
        align: size,
        class,
    })
}

/// Reads element `index` of the array whose pointer is at `rcx + offset`.
fn emit_element_read(
    ctx: &mut ModuleContext<'_>,
    em: &mut RoutineEmitter<'_>,
    site: &Site<'_>,
    result: &ResultPlan,
    offset: i64,
    double_indirection: bool,
) -> BackendResult<()> {
    let routine = site.routine;
    let types = site.types();
    let name = &routine.fol_name;
    let &index = site
        .visible
        .get(1)
        .ok_or_else(|| invalid(name, "reads an element without an index"))?;
    let value = scalar_layout(types, routine.result);
    let (stride, align) = match types.get(routine.result) {
        Some(AbiType::Record { .. }) => abi_type_size_align(types, routine.result)?,
        Some(AbiType::OpaqueHandle { .. }) if double_indirection => (8, 8),
        Some(AbiType::OpaqueHandle { name: domain }) => site
            .import
            .handle_record(domain)
            .map(|record| (record.size, record.align))
            .ok_or_else(|| invalid(name, format!("indexes unmeasured handle '{domain}'")))?,
        _ => (value.size, value.align),
    };
    let is_handle = is_handle(types, routine.result);
    let missing = em.b.fresh_label("el_missing");
    let done = em.b.fresh_label("el_done");

    let _ = emit_load_value_addr(ctx, em, index, R10)?;
    load64(&mut em.b, RDX, R10, 0);
    let faults = [
        (RDX, "jns", "negative array index on"),
        (RCX, "jnz", "null array pointer on"),
    ];
    for (reg, passes, text) in faults {
        if reg == RCX {
            load64(&mut em.b, RCX, RCX, offset);
        }
        test_reg(&mut em.b, reg);
        let ok = em.b.fresh_label("el_ok");
        em.b.jcc_label(passes, ok.clone());
        if is_handle {
            em.b.jmp_label(missing.clone());
        } else {
            let text = format!("fol interop fault: {text} '{name}'");
            emit_fault(ctx, &mut em.b, &text);
        }
        em.b.label(ok);
    }
    if ctx.is_small() {
        // Greater ones would lead around the whole memory.
        let near = em.b.fresh_label("el_near");
        em.b.mov_ri(RAX, (1 << 32) / stride.max(1) as i64);
        em.b.emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RAX)));
        em.b.jcc_label("jb", near.clone());
        let text = format!("fol interop fault: far array index on '{name}'");
        emit_fault(ctx, &mut em.b, &text);
        em.b.label(near);
    }
    let text = format!("fol interop fault: unaligned array pointer on '{name}'");
    emit_require_aligned(ctx, &mut em.b, RCX, align, &text);
    em.b.mov_ri(RAX, stride as i64);
    em.b.emit2("imul", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RAX)));
    em.b.emit2("add", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RDX)));

    if matches!(types.get(routine.result), Some(AbiType::Record { .. })) {
        let (size, _) = verify_record(ctx, &site.import, result.ok_type)?;
        result.area.emit_addr(&mut em.b, R10);
        em.b.emit_copy_bytes(R10, RCX, size);
        return Ok(());
    }
    if is_handle {
        if double_indirection {
            load64(&mut em.b, RAX, RCX, 0);
        } else {
            em.b.mov_rr(RAX, RCX);
        }
        em.b.jmp_label(done.clone());
        em.b.label(missing);
        em.b.mov_ri(RAX, 0);
        em.b.label(done);
    } else if let ValueClass::Float { bits } = value.class {
        em.b.load_xmm_from_mem(0, RCX, 0, bits);
    } else {
        em.b.load_from_mem(RAX, RCX, 0, value);
    }
    emit_adopt_value(ctx, em, site, result, value, None)
}

/// How a trampoline turns one C argument into the closure's argument.
enum CallbackArg {
    /// Registers or stack words passed on unchanged.
    Raw,
    /// A provider pointer the closure sees as a loan of a handle.
    Loan,
    Text,
    TextList,
    /// A record by value, handed over by address.
    Record,
}

fn callback_arg(
    ctx: &ModuleContext<'_>,
    symbol: &str,
    type_id: LoweredTypeId,
    layout: TypeLayout,
) -> BackendResult<CallbackArg> {
    let table = ctx.workspace.type_table();
    let get = |id| ctx.layout.resolve_type_id(id).map(|id| table.get(id));
    Ok(match get(type_id)? {
        Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => CallbackArg::Text,
        Some(LoweredType::Vector { element_type })
            if matches!(
                get(*element_type)?,
                Some(LoweredType::Builtin(LoweredBuiltinType::Str))
            ) =>
        {
            CallbackArg::TextList
        }
        Some(LoweredType::Borrowed { inner, .. })
            if matches!(get(*inner)?, Some(LoweredType::ForeignHandle { .. })) =>
        {
            CallbackArg::Loan
        }
        Some(LoweredType::ForeignRecord { .. }) => CallbackArg::Record,
        _ if layout.size <= 8 && layout.class != ValueClass::Aggregate => CallbackArg::Raw,
        _ => {
            return Err(unsupported(
                symbol,
                "takes a callback with an unsupported argument",
            ))
        }
    })
}

/// The C parameter types of the callback passed as `parameter`.
fn callback_signature<'t>(site: &'t Site<'_>, parameter: &str) -> BackendResult<&'t [AbiTypeId]> {
    site.routine
        .parameters
        .iter()
        .find(|candidate| candidate.name == parameter)
        .and_then(|candidate| match site.types().get(candidate.type_id) {
            Some(AbiType::Callback { parameters, .. }) => Some(parameters.as_slice()),
            _ => None,
        })
        .ok_or_else(|| invalid(site.symbol(), "passes a callback that has no C signature"))
}

/// Emits the C function a provider calls back through.
///
/// It converts the arguments, asks the runtime for the closure, calls it, and
/// returns its value to the provider.
fn emit_trampoline(
    ctx: &mut ModuleContext<'_>,
    site: &Site<'_>,
    trampoline: &Trampoline,
    closure: LoweredType,
    fc: &LoweredForeignCall,
) -> BackendResult<()> {
    let symbol = site.symbol();
    let LoweredType::Routine(signature) = closure else {
        return Err(invalid(symbol, "passes a callback that is not a routine"));
    };
    if signature.error_type.is_some() {
        return Err(unsupported(symbol, "takes a fallible callback"));
    }
    let types = site.types();
    let c_params = callback_signature(site, &trampoline.parameter)?;
    if c_params.len() != signature.params.len() {
        return Err(invalid(symbol, "passes a callback of another arity"));
    }
    let abi = ctx.thunk_abi_for_signature(&signature)?;
    if abi.has_sret {
        return Err(unsupported(
            symbol,
            "takes a callback returning an aggregate",
        ));
    }

    let callbacks = fc.callbacks.as_ref();
    let kept = callbacks.callback_kept_by.is_some() || callbacks.callback_kept_by_return;
    let has_context = callbacks.callback_context
        || callbacks.callback_context_setter.is_some()
        || callbacks.callback_keeper_record.is_some();
    let keeper_is_argument = callbacks.callback_keeper_context
        && callbacks.callback_context_setter.is_none()
        && callbacks.callback_keeper_record.is_none();

    let mut alloc = SysVArgAllocator::new();
    let context_first =
        (has_context && !callbacks.callback_context_last).then(|| alloc.alloc_ptr());
    let mut locs = Vec::with_capacity(c_params.len());
    for &type_id in c_params {
        locs.push(allocate_argument(&mut alloc, types, type_id)?);
    }
    let context_loc = context_first
        .or_else(|| (has_context && callbacks.callback_context_last).then(|| alloc.alloc_ptr()));

    let shape = CShape {
        result: match abi.return_loc {
            ReturnLoc::Xmm0 => Some(CValue::scalar(abi.return_layout.size, true)),
            _ => Some(CValue::int()),
        },
        ..std::mem::take(&mut alloc.shape)
    };
    ctx.c_boundary
        .add_entry(trampoline.symbol.clone(), shape, false);

    let mut cursor = 16u64;
    let context_slot = alloc_frame_slot(&mut cursor, 8, 8)?;
    let closure_slot = alloc_frame_slot(&mut cursor, 16, 8)?;
    let value_slot = alloc_frame_slot(&mut cursor, 16, 8)?;
    let mut slots = Vec::with_capacity(c_params.len());
    for (param, &type_id) in abi.params[1..].iter().zip(&signature.params) {
        let kind = callback_arg(ctx, symbol, type_id, param.layout)?;
        let raw = alloc_frame_slot(&mut cursor, param.layout.size.max(16), 16)?;
        let owned = match kind {
            CallbackArg::Text | CallbackArg::TextList => {
                alloc_frame_slot(&mut cursor, CSTR_BYTES, CSTR_ALIGN)?
            }
            _ => raw,
        };
        slots.push((kind, raw, owned));
    }
    let frame_size = align_up(cursor - 16, 16);

    let mut b = FnBuilder::new(&trampoline.symbol);
    b.emit_prologue(frame_size);
    if let Some(loc) = &context_loc {
        emit_spill_argument(&mut b, loc, context_slot, 8);
    }
    for ((loc, param), (_, raw, _)) in locs.iter().zip(&abi.params[1..]).zip(&slots) {
        if matches!(loc, CParamLoc::Regs(_)) {
            emit_spill_argument(&mut b, loc, *raw, param.layout.size);
        }
    }
    for ((loc, param), (_, raw, _)) in locs.iter().zip(&abi.params[1..]).zip(&slots) {
        if matches!(loc, CParamLoc::Stack(_)) {
            emit_spill_argument(&mut b, loc, *raw, param.layout.size.max(8));
        }
    }

    // Copies of provider text are made before the closure is looked up.
    for (kind, raw, owned) in &slots {
        load64(&mut b, RDI, RBP, *raw);
        match kind {
            CallbackArg::Text => {
                let present = b.fresh_label("cb_text");
                test_reg(&mut b, RDI);
                b.jcc_label("jnz", present.clone());
                let text = format!(
                    "fol runtime fault: '{symbol}' invoked a FOL callback with a null where the \
                     overlay declared text; a `callback_strings` position must never be NULL"
                );
                emit_abort(ctx, &mut b, &text);
                b.label(present);
                b.lea_rbp(RSI, *owned);
                b.call_sym("fol_rt_str_from_cstr");
            }
            CallbackArg::TextList => {
                b.lea_rbp(RSI, *owned);
                b.call_sym("fol_rt_foreign_text_list");
            }
            CallbackArg::Raw | CallbackArg::Loan | CallbackArg::Record => {}
        }
    }

    b.mov_ri(RDI, if kept { 2 } else { i64::from(has_context) });
    match slots.first() {
        Some((_, raw, _)) if kept && keeper_is_argument => load64(&mut b, RSI, RBP, *raw),
        _ if has_context => load64(&mut b, RSI, RBP, context_slot),
        _ => b.mov_ri(RSI, 0),
    }
    b.lea_sym(RDX, trampoline.symbol.clone());
    emit_text_args(ctx, &mut b, RCX, R8, symbol);
    b.lea_rbp(R9, closure_slot);
    b.call_sym("fol_rt_callback_begin");

    emit_closure_call(&mut b, &abi, &slots, closure_slot);
    match abi.return_loc {
        ReturnLoc::GprRax => b.store_gpr_to_mem(RBP, value_slot, RAX, 8),
        ReturnLoc::Xmm0 => b.store_xmm_to_mem(RBP, value_slot, 0, 64),
        ReturnLoc::Void | ReturnLoc::Sret => {}
    }
    b.call_sym("fol_rt_callback_end");
    match abi.return_loc {
        ReturnLoc::GprRax => load64(&mut b, RAX, RBP, value_slot),
        ReturnLoc::Xmm0 => b.load_xmm_from_mem(0, RBP, value_slot, 64),
        ReturnLoc::Void | ReturnLoc::Sret => {}
    }
    b.emit_epilogue(frame_size);
    ctx.text.functions.push(make_asma_function(
        trampoline.symbol.clone(),
        false,
        b.items,
    ));
    Ok(())
}

/// Stores one incoming C argument in the trampoline's frame.
fn emit_spill_argument(b: &mut FnBuilder, loc: &CParamLoc, slot: i64, size: u64) {
    match loc {
        CParamLoc::Regs(regs) => {
            for (index, reg) in regs.iter().enumerate() {
                let off = slot + index as i64 * 8;
                match *reg {
                    CRegKind::Gpr(gpr) => {
                        b.store_gpr_to_mem(RBP, off, SYSV_GPR_ARGS[gpr as usize], 8);
                    }
                    CRegKind::Xmm(xmm) => b.store_xmm_to_mem(RBP, off, xmm, 64),
                }
            }
        }
        CParamLoc::Stack(disp) => {
            b.lea_rbp(R10, slot);
            b.lea_rbp(R11, *disp);
            b.emit_copy_bytes(R10, R11, size);
        }
        _ => {}
    }
}

/// Calls the closure at `closure_slot` with the converted arguments.
fn emit_closure_call(
    b: &mut FnBuilder,
    abi: &RoutineAbi,
    slots: &[(CallbackArg, i64, i64)],
    closure_slot: i64,
) {
    let stack_bytes = align_up(abi.stack_arg_bytes, 16);
    b.emit_sub_rsp(stack_bytes);
    let params = || abi.params[1..].iter().zip(slots);
    let by_address = |kind: &CallbackArg, by_ptr: bool| by_ptr || matches!(kind, CallbackArg::Loan);
    for (param, (kind, _, owned)) in params() {
        let ParamLoc::StackArg(disp) = param.loc else {
            continue;
        };
        if by_address(kind, param.by_ptr) {
            b.lea_rbp(RAX, *owned);
        } else {
            load64(b, RAX, RBP, *owned);
        }
        b.store_gpr_to_mem(RSP, disp - 16, RAX, 8);
    }
    for (param, (kind, _, owned)) in params() {
        match param.loc {
            ParamLoc::RegXmm(xmm) => b.load_xmm_from_mem(xmm, RBP, *owned, 64),
            ParamLoc::RegGpr(gpr) if by_address(kind, param.by_ptr) => {
                b.lea_rbp(SYSV_GPR_ARGS[gpr as usize], *owned);
            }
            ParamLoc::RegGpr(gpr) => {
                b.load_from_mem(SYSV_GPR_ARGS[gpr as usize], RBP, *owned, param.layout);
            }
            ParamLoc::StackArg(_) | ParamLoc::None => {}
        }
    }
    load64(b, RDI, RBP, closure_slot + 8);
    load64(b, R10, RBP, closure_slot);
    b.call_reg(R10);
    b.emit_add_rsp(stack_bytes);
}
