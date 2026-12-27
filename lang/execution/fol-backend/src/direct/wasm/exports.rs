//! Routines of a program that JavaScript calls.
//!
//! Each is reached through a function that takes a frame with the arguments and
//! leaves the result in it. The script that comes with the program learns from a
//! description how the values lie in there.

use crate::direct::layout::ValueClass;
use crate::direct::x86_64::abi_export::{compute_call_ctx_layout, emit_inner_call_thunk};
use crate::direct::x86_64::emit::{mem_rip_sym, FnBuilder, RDI, RSI};
use crate::direct::x86_64::instr::type_needs_drop;
use crate::direct::x86_64::{make_asma_function, ModuleContext};
use crate::{BackendConfig, BackendError, BackendErrorKind, BackendResult};
use asma::ir::{DataItem, Operand};
use fol_lower::abi::{AbiExportHandle, AbiExportHandleRole};
use fol_lower::{
    LoweredBuiltinType, LoweredRoutineId, LoweredRoutineType, LoweredType, LoweredTypeId,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

const START: &str = "__fol_script_";
const INIT: &str = "__fol_init_globals";
/// What the runtime offers the script.
const SUPPORT: [&str; 3] = ["alloc", "free", "text"];

/// The functions for the script, with the description of the routines.
#[derive(Default)]
pub struct Exports {
    /// Symbols with the names that the module gives them.
    pub functions: Vec<(String, String)>,
    pub description: String,
}

fn unsupported(message: String) -> BackendError {
    BackendError::new(BackendErrorKind::Unsupported, message)
}

/// A routine that a configuration exports.
pub struct Wanted {
    pub id: LoweredRoutineId,
    pub name: String,
    /// How it deals with values that JavaScript holds without seeing them.
    handle: Option<AbiExportHandle>,
}

/// The routines that a configuration exports.
pub fn requested(
    workspace: &fol_lower::LoweredWorkspace,
    config: &BackendConfig,
) -> Result<Vec<Wanted>, String> {
    let Some(set) = &config.abi_exports else {
        return Ok(Vec::new());
    };
    let mut names = BTreeSet::new();
    let mut routines = Vec::new();
    for one in &set.exports {
        if !names.insert(&one.symbol) || matches!(one.symbol.as_str(), "run" | "files" | "instance")
        {
            return Err(format!("the exported name '{}' is taken", one.symbol));
        }
        // A plain name is one of the program itself before it is one of a package.
        let own = workspace.entry_package().routine_decls.values();
        let mut own =
            own.filter(|routine| routine.name == one.routine && routine.receiver_type.is_none());
        let routine = match (own.next(), own.next()) {
            (Some(routine), None) => Some(routine),
            _ => crate::abi::surface::find_exported_routine_in_workspace(workspace, &one.routine)
                .map(|(_, routine)| routine),
        };
        let routine =
            routine.ok_or_else(|| format!("exported routine '{}' not found", one.routine))?;
        routines.push(Wanted {
            id: routine.id,
            name: one.symbol.clone(),
            handle: one.handle.clone(),
        });
    }
    Ok(routines)
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for one in text.chars() {
        match one {
            '"' | '\\' => {
                out.push('\\');
                out.push(one);
            }
            one if (one as u32) < 32 => {
                let _ = write!(out, "\\u{:04x}", one as u32);
            }
            one => out.push(one),
        }
    }
    out.push('"');
    out
}

/// How a type lies in memory.
fn describe(ctx: &mut ModuleContext<'_>, id: LoweredTypeId, depth: usize) -> BackendResult<String> {
    if depth > 16 {
        return Err(unsupported("a type that holds itself".to_string()));
    }
    let resolved = ctx.layout.resolve_type_id(id)?;
    let layout = ctx.layout.layout_of(id)?;
    let (size, align) = (layout.size, layout.align);
    let found = ctx.workspace.type_table().get(resolved).cloned();
    let shape = match found {
        Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => "\"kind\":\"str\"".to_string(),
        Some(LoweredType::Builtin(_)) => match layout.class {
            ValueClass::Int { signed, .. } => format!("\"kind\":\"int\",\"signed\":{signed}"),
            ValueClass::Float { .. } => "\"kind\":\"flt\"".to_string(),
            ValueClass::Bool => "\"kind\":\"bol\"".to_string(),
            ValueClass::Char => "\"kind\":\"chr\"".to_string(),
            _ => return Err(unsupported("a value of no type".to_string())),
        },
        Some(LoweredType::Vector { element_type } | LoweredType::Sequence { element_type }) => {
            let of = describe(ctx, element_type, depth + 1)?;
            format!("\"kind\":\"vec\",\"of\":{of}")
        }
        Some(LoweredType::Array {
            element_type,
            size: Some(count),
        }) => {
            let of = describe(ctx, element_type, depth + 1)?;
            format!("\"kind\":\"arr\",\"count\":{count},\"of\":{of}")
        }
        Some(LoweredType::Optional { inner }) => {
            let at = ctx.layout.shell_layout(id)?.payload_offset;
            let of = describe(ctx, inner, depth + 1)?;
            format!("\"kind\":\"opt\",\"at\":{at},\"of\":{of}")
        }
        Some(LoweredType::Record {
            fields,
            finalized: false,
            ..
        }) => {
            let places = ctx.layout.record_layout(id)?;
            let mut list = Vec::new();
            for (name, field) in fields {
                let place = places.field(&name).map_or(0, |field| field.offset);
                let of = describe(ctx, field, depth + 1)?;
                let name = quoted(&name);
                list.push(format!("{{\"name\":{name},\"at\":{place},\"of\":{of}}}"));
            }
            format!("\"kind\":\"rec\",\"fields\":[{}]", list.join(","))
        }
        _ => return Err(unsupported(
            "only numbers, bol, chr, str, vec, arr, opt and records of these cross to JavaScript"
                .to_string(),
        )),
    };
    Ok(format!("{{{shape},\"size\":{size},\"align\":{align}}}"))
}

fn signature_of(
    ctx: &ModuleContext<'_>,
    id: LoweredRoutineId,
) -> BackendResult<LoweredRoutineType> {
    let routine = ctx.routine(id)?;
    let found = match routine.signature {
        Some(id) => ctx
            .workspace
            .type_table()
            .get(ctx.layout.resolve_type_id(id)?),
        None => None,
    };
    match found {
        Some(LoweredType::Routine(signature)) => Ok(signature.clone()),
        _ => Err(unsupported(format!(
            "routine '{}' has no signature",
            routine.name
        ))),
    }
}

/// The type of each kind of handle, by the routine that makes one.
fn domains(
    ctx: &ModuleContext<'_>,
    routines: &[Wanted],
) -> BackendResult<BTreeMap<String, LoweredTypeId>> {
    let mut domains = BTreeMap::new();
    for Wanted { id, name, handle } in routines {
        let Some(handle) = handle else { continue };
        if handle.role != AbiExportHandleRole::Produces {
            continue;
        }
        let made = signature_of(ctx, *id)?.return_type;
        let made = made.ok_or_else(|| unsupported(format!("'{name}' makes no handle")))?;
        let made = ctx.layout.resolve_type_id(made)?;
        if domains.insert(handle.domain.clone(), made).is_some() {
            let domain = &handle.domain;
            return Err(unsupported(format!("two routines make '{domain}'")));
        }
    }
    Ok(domains)
}

/// How a routine gets a handle: as a loan or for good. `None` for other values.
fn describe_handle(
    ctx: &ModuleContext<'_>,
    handle: &AbiExportHandle,
    domains: &BTreeMap<String, LoweredTypeId>,
    ty: LoweredTypeId,
) -> BackendResult<Option<String>> {
    let Some(&held) = domains.get(&handle.domain) else {
        let domain = &handle.domain;
        return Err(unsupported(format!("no routine makes '{domain}'")));
    };
    let resolved = ctx.layout.resolve_type_id(ty)?;
    let inner = match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Borrowed { inner, .. }) => Some(ctx.layout.resolve_type_id(*inner)?),
        _ => None,
    };
    let kind = match handle.role {
        AbiExportHandleRole::Borrows if inner == Some(held) => "loan",
        AbiExportHandleRole::Consumes if resolved == held => "give",
        _ => return Ok(None),
    };
    let domain = quoted(&handle.domain);
    Ok(Some(format!("{{\"kind\":\"{kind}\",\"domain\":{domain}}}")))
}

/// Emits the functions that a script calls.
pub fn emit(ctx: &mut ModuleContext<'_>, routines: &[Wanted]) -> BackendResult<Exports> {
    let mut exports = Exports::default();
    if routines.is_empty() {
        return Ok(exports);
    }
    guard_globals(ctx);
    for name in SUPPORT {
        let function = (format!("{START}{name}"), format!("fol:{name}"));
        exports.functions.push(function);
    }
    let init = format!("{START}init");
    emit_attempt(ctx, &init, INIT);
    exports.functions.push((init, "fol:init".to_string()));

    let mut descriptions = Vec::new();
    let domains = domains(ctx, routines)?;
    for (number, Wanted { id, name, handle }) in routines.iter().enumerate() {
        let routine = ctx.routine(*id)?;
        let label = routine.name.clone();
        let refuse = |error: BackendError| {
            unsupported(format!(
                "routine '{label}' cannot be exported: {}",
                error.message()
            ))
        };
        if routine.receiver_type.is_some() {
            return Err(refuse(unsupported("it is a method".to_string())));
        }
        let abi = ctx.layout.routine_abi(routine)?;
        let frame = compute_call_ctx_layout(&abi)?;
        let signature = signature_of(ctx, *id).map_err(refuse)?;

        let symbol = format!("{START}call_{number}");
        let body = format!("{symbol}_body");
        let target = ctx.routine_symbol(*id)?;
        let thunk = emit_inner_call_thunk(&body, &target, &abi, &frame, false);
        ctx.text.functions.push(thunk);
        emit_attempt(ctx, &symbol, &body);
        exports.functions.push((symbol, format!("fol:call:{name}")));

        let mut takes = Vec::new();
        for (&ty, at) in signature.params.iter().zip(&frame.param_offsets) {
            let held = match handle {
                Some(handle) => describe_handle(ctx, handle, &domains, ty).map_err(refuse)?,
                None => None,
            };
            let of = match held {
                Some(held) => held,
                None => describe(ctx, ty, 0).map_err(refuse)?,
            };
            takes.push(format!("{{\"at\":{at},\"of\":{of}}}"));
        }
        let mut gives = "null".to_string();
        let mut fails = "null".to_string();
        let at = frame.ret_offset.unwrap_or(0);
        let inner = abi
            .recover_layout
            .as_ref()
            .map(|one| at + one.payload_offset);
        if let Some(ty) = signature.return_type {
            let made = handle.as_ref();
            let made = made.filter(|one| one.role == AbiExportHandleRole::Produces);
            let of = match made {
                Some(handle) => {
                    let layout = ctx.layout.layout_of(ty)?;
                    let destroy = handle.destroy.as_deref().map_or("null".into(), quoted);
                    let domain = quoted(&handle.domain);
                    let (size, align) = (layout.size, layout.align);
                    format!(
                        "{{\"kind\":\"own\",\"domain\":{domain},\"destroy\":{destroy},\"size\":{size},\"align\":{align}}}"
                    )
                }
                None => describe(ctx, ty, 0).map_err(refuse)?,
            };
            gives = format!("{{\"at\":{},\"of\":{of}}}", inner.unwrap_or(at));
        }
        if let (Some(ty), Some(inner)) = (signature.error_type, inner) {
            let of = describe(ctx, ty, 0).map_err(refuse)?;
            fails = format!("{{\"tag\":{at},\"at\":{inner},\"of\":{of}}}");
        }

        // What the routine gave belongs to the caller, who has it dropped.
        let release = match (signature.return_type, signature.error_type) {
            (ok, Some(error)) => {
                let is_held = type_needs_drop(ctx, error)?
                    || ok.is_some_and(|ok| type_needs_drop(ctx, ok).unwrap_or(false));
                is_held
                    .then(|| ctx.queue_drop_recover(ok, error))
                    .transpose()?
            }
            (Some(ok), None) => type_needs_drop(ctx, ok)?
                .then(|| ctx.queue_drop_type(ok))
                .transpose()?,
            (None, None) => None,
        };
        let has_release = release.is_some();
        if let Some(release) = release {
            let symbol = format!("{START}drop_{number}");
            let mut b = FnBuilder::new(&symbol);
            b.lea_base(RDI, RDI, at as i64);
            b.jmp_sym(release);
            let function = make_asma_function(symbol.clone(), true, b.items);
            ctx.text.functions.push(function);
            exports.functions.push((symbol, format!("fol:drop:{name}")));
        }
        descriptions.push(format!(
            "{{\"name\":{},\"size\":{},\"takes\":[{}],\"gives\":{gives},\"fails\":{fails},\"drops\":{has_release}}}",
            quoted(name),
            frame.size,
            takes.join(",")
        ));
    }
    exports.description = format!("[{}]", descriptions.join(","));
    Ok(exports)
}

/// Emits a function that runs `body` on its argument, reports a fault in it, and
/// returns zero after one.
fn emit_attempt(ctx: &mut ModuleContext<'_>, symbol: &str, body: &str) {
    let mut b = FnBuilder::new(symbol);
    b.mov_rr(RSI, RDI);
    b.lea_sym(RDI, body);
    b.jmp_sym("__fol_rt_attempt_loud");
    let function = make_asma_function(symbol.to_string(), true, b.items);
    ctx.text.functions.push(function);
}

/// Sets the globals once, whether the program or the script comes first.
fn guard_globals(ctx: &mut ModuleContext<'_>) {
    let ready = format!("{START}ready");
    ctx.bss.data.push(DataItem::Align(8));
    ctx.bss.data.push(DataItem::Label {
        name: ready.clone(),
        export: false,
    });
    ctx.bss.data.push(DataItem::Zero(8));
    let body = format!("{INIT}_body");
    let functions = ctx.text.functions.iter_mut();
    for function in functions.filter(|function| function.name == INIT) {
        function.name.clone_from(&body);
    }
    let mut b = FnBuilder::new(INIT);
    let done = b.fresh_label("ready");
    b.emit2(
        "cmp",
        Operand::Mem(mem_rip_sym(&ready, 0, Some(64))),
        Operand::Imm(0),
    );
    b.jcc_label("jne", done.clone());
    b.emit2(
        "mov",
        Operand::Mem(mem_rip_sym(&ready, 0, Some(64))),
        Operand::Imm(1),
    );
    b.jmp_sym(body);
    b.label(done);
    b.emit0("ret");
    let function = make_asma_function(INIT.to_string(), true, b.items);
    ctx.text.functions.push(function);
}
