//! The FOL-owned safe adapters over one import's raw declarations.
//!
//! Section 4.13 splits responsibility deliberately: GERC emits the one private
//! `extern "C"` module and nothing else, and everything that is a *language*
//! decision -- validation, the error convention, what a caller is allowed to
//! see -- lives in adapters FOL generates. This module is those adapters.
//!
//! Each adapter is the only place an `unsafe` call appears for its symbol, and
//! the only place the provider's status convention is interpreted. A FOL
//! caller reaches the adapter, never the extern.

use fol_abi::{
    handle_pointee_alias, AbiScalar, AbiType, AbiTypeId, AbiTypeTable, ImportErrorConvention,
    ImportedInterface, ImportedRoutine,
};

/// How the generated adapter invokes native symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterDispatch {
    Linked,
    Dynamic { default_soname: String },
}

/// Render the adapter module for one import using direct linked symbols.
pub fn render_adapter_module(
    interface: &ImportedInterface,
    raw_crate: &str,
    pointees: &crate::interface::HandlePointees,
) -> Result<String, AdapterError> {
    let empty_sigs = crate::interface::RawFnSignatures::new();
    render_adapter_module_with_dispatch(
        interface,
        raw_crate,
        pointees,
        &empty_sigs,
        &AdapterDispatch::Linked,
    )
}

/// Render the adapter module for one import with the chosen symbol dispatch mode.
pub fn render_adapter_module_with_dispatch(
    interface: &ImportedInterface,
    raw_crate: &str,
    pointees: &crate::interface::HandlePointees,
    raw_sigs: &crate::interface::RawFnSignatures,
    dispatch: &AdapterDispatch,
) -> Result<String, AdapterError> {
    let no_std = is_no_std_target(&interface.target);
    if no_std && matches!(dispatch, AdapterDispatch::Dynamic { .. }) {
        return Err(AdapterError::UnsupportedType {
            symbol: interface.alias.clone(),
            detail: "dynamic loading requires std and is not supported on no_std targets"
                .to_string(),
        });
    }

    let mut rendered = String::new();
    rendered.push_str(&format!(
        "// Generated FOL-owned safe adapters for C import '{}'.\n\
         // Every `unsafe` call to this provider appears here and nowhere else.\n\
         #[allow(dead_code, non_snake_case)]\n\
         #[deny(unsafe_op_in_unsafe_fn)]\n\
         #[deny(clippy::undocumented_unsafe_blocks)]\n\
         #[deny(clippy::not_unsafe_ptr_arg_deref)]\n\
         #[deny(clippy::cast_ptr_alignment)]\n\
         pub mod {} {{\n",
        interface.alias,
        adapter_module_name(&interface.alias),
    ));

    if let AdapterDispatch::Dynamic { default_soname } = dispatch {
        rendered.push_str(&render_dynamic_runtime(default_soname));
    }

    // The shared spelling, one per domain, before anything refers to it.
    for (domain, provider) in pointees {
        if provider == "core::ffi::c_void" {
            rendered.push_str(&format!(
                "    pub type {} = core::ffi::c_void;\n",
                handle_pointee_alias(domain)
            ));
        } else {
            rendered.push_str(&format!(
                "    pub use {raw_crate}::{provider} as {};\n",
                handle_pointee_alias(domain)
            ));
        }
    }
    if !pointees.is_empty() {
        rendered.push('\n');
    }
    let mut records: Vec<&str> = interface
        .types
        .iter()
        .filter_map(|(_, ty)| match ty {
            AbiType::Record { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    records.sort_unstable();
    records.dedup();
    for name in &records {
        rendered.push_str(&format!(
            "    pub use {raw_crate}::{name} as {};\n",
            fol_abi::record_layout_alias(name)
        ));
    }
    if !records.is_empty() {
        rendered.push('\n');
    }

    let is_dynamic = matches!(dispatch, AdapterDispatch::Dynamic { .. });
    for routine in &interface.routines {
        if matches!(
            routine.symbol.as_str(),
            crate::interface::DYNAMIC_LOAD_SYMBOL
                | crate::interface::DYNAMIC_AVAILABLE_SYMBOL
                | crate::interface::DYNAMIC_ERROR_SYMBOL
        ) {
            continue;
        }
        if routine.field_read.is_some() {
            continue;
        }
        if routine.loader.is_some() || is_dynamic {
            if no_std {
                return Err(AdapterError::UnsupportedType {
                    symbol: routine.symbol.clone(),
                    detail:
                        "runtime symbol loading requires std and is not supported on no_std targets"
                            .to_string(),
                });
            }
            rendered.push_str(&render_symbol_resolver(
                interface, routine, raw_crate, raw_sigs, is_dynamic,
            )?);
        }
    }

    for routine in &interface.routines {
        if !routine.renders_adapter() {
            continue;
        }
        rendered.push_str(&render_adapter(
            interface, routine, raw_crate, is_dynamic, no_std,
        )?);
    }

    rendered.push_str("}\n");
    Ok(rendered)
}

fn is_no_std_target(target: &fol_types::ResolvedTarget) -> bool {
    target.rust_target_triple() == crate::CORTEX_M_STATIC_IMPORT_TARGET
        || target.os() == fol_types::TargetOs::BareMetal
}

fn render_dynamic_runtime(default_soname: &str) -> String {
    format!(
        "    const __FOL_DEFAULT_SONAME: &str = {default_soname:?};\n\
         \x20   const __FOL_RTLD_NOW_LOCAL: core::ffi::c_int = 2;\n\
         \x20   static __FOL_DL_HANDLE: std::sync::Mutex<Option<(std::string::String, usize)>> = std::sync::Mutex::new(None);\n\
         \x20   static __FOL_DL_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n\
         \x20   static __FOL_DL_ERR: std::sync::Mutex<std::string::String> = std::sync::Mutex::new(std::string::String::new());\n\
         \x20   extern \"C\" {{\n\
         \x20       fn dlopen(filename: *const core::ffi::c_char, flags: core::ffi::c_int) -> *mut core::ffi::c_void;\n\
         \x20       fn dlsym(handle: *mut core::ffi::c_void, symbol: *const core::ffi::c_char) -> *mut core::ffi::c_void;\n\
         \x20       fn dlerror() -> *const core::ffi::c_char;\n\
         \x20   }}\n\
         \x20   fn __fol_set_dl_err(msg: std::string::String) {{\n\
         \x20       if let Ok(mut guard) = __FOL_DL_ERR.lock() {{\n\
         \x20           *guard = msg;\n\
         \x20       }}\n\
         \x20   }}\n\
         \x20   fn __fol_open_path(path: &str) -> Result<(u64, usize), std::string::String> {{\n\
         \x20       let mut guard = __FOL_DL_HANDLE.lock().unwrap_or_else(|e| e.into_inner());\n\
         \x20       if let Some((ref loaded_path, h)) = *guard {{\n\
         \x20           if loaded_path == path {{\n\
         \x20               return Ok((__FOL_DL_GEN.load(std::sync::atomic::Ordering::Acquire), h));\n\
         \x20           }}\n\
         \x20       }}\n\
         \x20       let cpath = std::ffi::CString::new(path)\n\
         \x20           .map_err(|_| std::string::String::from(\"library path contains interior NUL\"))?;\n\
         \x20       let handle = unsafe {{ dlopen(cpath.as_ptr(), __FOL_RTLD_NOW_LOCAL) }};\n\
         \x20       if handle.is_null() {{\n\
         \x20           let msg = unsafe {{\n\
         \x20               let err = dlerror();\n\
         \x20               if err.is_null() {{\n\
         \x20                   std::string::String::from(\"dlopen failed\")\n\
         \x20               }} else {{\n\
         \x20                   core::ffi::CStr::from_ptr(err).to_string_lossy().into_owned()\n\
         \x20               }}\n\
         \x20           }};\n\
         \x20           __fol_set_dl_err(msg.clone());\n\
         \x20           return Err(msg);\n\
         \x20       }}\n\
         \x20       __fol_set_dl_err(std::string::String::new());\n\
         \x20       let addr = handle as usize;\n\
         \x20       *guard = Some((std::string::String::from(path), addr));\n\
         \x20       let gen = __FOL_DL_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;\n\
         \x20       Ok((gen, addr))\n\
         \x20   }}\n\
         \x20   fn __fol_current_or_default() -> Result<(u64, usize), std::string::String> {{\n\
         \x20       {{\n\
         \x20           let guard = __FOL_DL_HANDLE.lock().unwrap_or_else(|e| e.into_inner());\n\
         \x20           if let Some((_, h)) = *guard {{\n\
         \x20               return Ok((__FOL_DL_GEN.load(std::sync::atomic::Ordering::Acquire), h));\n\
         \x20           }}\n\
         \x20       }}\n\
         \x20       __fol_open_path(__FOL_DEFAULT_SONAME)\n\
         \x20   }}\n\
         \x20   fn __fol_resolve_sym(name: &str) -> (u64, *mut core::ffi::c_void) {{\n\
         \x20       let (gen, handle) = __fol_current_or_default().unwrap_or_else(|err| {{\n\
         \x20           panic!(\"fol interop fault: failed to dynamically load '{{__FOL_DEFAULT_SONAME}}': {{err}}\")\n\
         \x20       }});\n\
         \x20       let cname = std::ffi::CString::new(name).expect(\"C symbol has no interior NUL\");\n\
         \x20       let ptr = unsafe {{ dlsym(handle as *mut core::ffi::c_void, cname.as_ptr()) }};\n\
         \x20       if ptr.is_null() {{\n\
         \x20           panic!(\"fol interop fault: symbol '{{name}}' not found in '{{__FOL_DEFAULT_SONAME}}'\");\n\
         \x20       }}\n\
         \x20       (gen, ptr)\n\
         \x20   }}\n\n"
    )
}

fn render_symbol_resolver(
    interface: &ImportedInterface,
    routine: &ImportedRoutine,
    raw_crate: &str,
    raw_sigs: &crate::interface::RawFnSignatures,
    is_dynamic: bool,
) -> Result<String, AdapterError> {
    let symbol = &routine.symbol;
    let fn_sig = raw_sigs
        .get(symbol)
        .ok_or_else(|| AdapterError::UnsupportedType {
            symbol: symbol.clone(),
            detail: "missing raw C function signature for runtime symbol dispatch".to_string(),
        })?;
    let helper = if let Some(loader) = &routine.loader {
        let loader_uses_slot = is_dynamic
            || interface
                .routines
                .iter()
                .any(|r| r.symbol == *loader && r.loader.is_some());
        let loader_call = if loader_uses_slot {
            format!("(__fol_sym_{loader}())")
        } else {
            format!("{raw_crate}::{loader}")
        };
        let resolve_expr = format!(
            "let __cname = std::ffi::CString::new({symbol:?}).expect(\"symbol has no NUL\");\n\
             \x20               let __raw = unsafe {{ {loader_call}(__cname.as_ptr() as *const _) }};\n\
             \x20               let __addr = __fol_proc_addr(__raw);\n\
             \x20               if __addr == 0 {{\n\
             \x20                   panic!(\"fol interop fault: loader '{loader}' returned NULL for '{symbol}'\");\n\
             \x20               }}\n\
             \x20               __addr"
        );
        if is_dynamic {
            format!(
                "    #[inline]\n\
                 \x20   fn __fol_sym_{symbol}() -> {fn_sig} {{\n\
                 \x20       #[inline(always)]\n\
                 \x20       fn __fol_proc_addr<T>(v: T) -> usize {{\n\
                 \x20           const {{ assert!(core::mem::size_of::<T>() == core::mem::size_of::<usize>()); }}\n\
                 \x20           unsafe {{ core::mem::transmute_copy(&v) }}\n\
                 \x20       }}\n\
                 \x20       static __SLOT: std::sync::RwLock<Option<(u64, {fn_sig})>> = std::sync::RwLock::new(None);\n\
                 \x20       let __cur_gen = __FOL_DL_GEN.load(std::sync::atomic::Ordering::Acquire);\n\
                 \x20       if __cur_gen != 0 {{\n\
                 \x20           let __guard = __SLOT.read().unwrap_or_else(|e| e.into_inner());\n\
                 \x20           if let Some((__gen, __func)) = *__guard {{\n\
                 \x20               if __gen == __cur_gen {{\n\
                 \x20                   return __func;\n\
                 \x20               }}\n\
                 \x20           }}\n\
                 \x20       }}\n\
                 \x20       let __addr = {{\n\
                 \x20           {resolve_expr}\n\
                 \x20       }};\n\
                 \x20       let __resolved_gen = __FOL_DL_GEN.load(std::sync::atomic::Ordering::Acquire);\n\
                 \x20       let __func: {fn_sig} = unsafe {{ core::mem::transmute::<usize, {fn_sig}>(__addr) }};\n\
                 \x20       let mut __guard = __SLOT.write().unwrap_or_else(|e| e.into_inner());\n\
                 \x20       *__guard = Some((__resolved_gen, __func));\n\
                 \x20       __func\n\
                 \x20   }}\n"
            )
        } else {
            format!(
                "    #[inline]\n\
                 \x20   fn __fol_sym_{symbol}() -> {fn_sig} {{\n\
                 \x20       #[inline(always)]\n\
                 \x20       fn __fol_proc_addr<T>(v: T) -> usize {{\n\
                 \x20           const {{ assert!(core::mem::size_of::<T>() == core::mem::size_of::<usize>()); }}\n\
                 \x20           unsafe {{ core::mem::transmute_copy(&v) }}\n\
                 \x20       }}\n\
                 \x20       static __SLOT: std::sync::OnceLock<{fn_sig}> = std::sync::OnceLock::new();\n\
                 \x20       *__SLOT.get_or_init(|| {{\n\
                 \x20           let __addr = {{\n\
                 \x20               {resolve_expr}\n\
                 \x20           }};\n\
                 \x20           unsafe {{ core::mem::transmute::<usize, {fn_sig}>(__addr) }}\n\
                 \x20       }})\n\
                 \x20   }}\n"
            )
        }
    } else {
        format!(
            "    #[inline]\n\
             \x20   fn __fol_sym_{symbol}() -> {fn_sig} {{\n\
             \x20       static __SLOT: std::sync::RwLock<Option<(u64, {fn_sig})>> = std::sync::RwLock::new(None);\n\
             \x20       let __cur_gen = __FOL_DL_GEN.load(std::sync::atomic::Ordering::Acquire);\n\
             \x20       if __cur_gen != 0 {{\n\
             \x20           let __guard = __SLOT.read().unwrap_or_else(|e| e.into_inner());\n\
             \x20           if let Some((__gen, __func)) = *__guard {{\n\
             \x20               if __gen == __cur_gen {{\n\
             \x20                   return __func;\n\
             \x20               }}\n\
             \x20           }}\n\
             \x20       }}\n\
             \x20       let (__resolved_gen, __ptr) = __fol_resolve_sym({symbol:?});\n\
             \x20       let __func: {fn_sig} = unsafe {{ core::mem::transmute::<*mut core::ffi::c_void, {fn_sig}>(__ptr) }};\n\
             \x20       let mut __guard = __SLOT.write().unwrap_or_else(|e| e.into_inner());\n\
             \x20       *__guard = Some((__resolved_gen, __func));\n\
             \x20       __func\n\
             \x20   }}\n"
        )
    };
    Ok(helper)
}

/// Mirrors `fol_backend::mangle::foreign_adapter_module_name`.
///
/// Duplicated rather than shared because `fol-interop` does not depend on the
/// backend; the duplication is guarded by a test that fails if either moves.
pub fn adapter_module_name(alias: &str) -> String {
    format!("cimp__{alias}")
}

fn render_adapter(
    interface: &ImportedInterface,
    routine: &ImportedRoutine,
    raw_crate: &str,
    is_dynamic: bool,
    no_std: bool,
) -> Result<String, AdapterError> {
    if routine.symbol == crate::interface::DYNAMIC_LOAD_SYMBOL {
        return Ok(
            "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n\
             \x20   #[inline]\n\
             \x20   pub fn load(path: *const core::ffi::c_char) -> bool {\n\
             \x20       if path.is_null() {\n\
             \x20           return false;\n\
             \x20       }\n\
             \x20       // SAFETY: `path` is a NUL-terminated C string built by the FOL call site.\n\
             \x20       let text = unsafe { core::ffi::CStr::from_ptr(path) }.to_string_lossy();\n\
             \x20       __fol_open_path(&text).is_ok()\n\
             \x20   }\n"
                .to_string(),
        );
    }
    if routine.symbol == crate::interface::DYNAMIC_AVAILABLE_SYMBOL {
        return Ok("    #[inline]\n\
             \x20   pub fn available() -> bool {\n\
             \x20       __fol_current_or_default().is_ok()\n\
             \x20   }\n"
            .to_string());
    }
    if routine.symbol == crate::interface::DYNAMIC_ERROR_SYMBOL {
        return Ok("    #[inline]\n\
             \x20   pub fn load_error() -> std::string::String {\n\
             \x20       __FOL_DL_ERR.lock().map(|g| g.clone()).unwrap_or_default()\n\
             \x20   }\n"
            .to_string());
    }
    if let Some(read) = &routine.field_read {
        return render_field_read(interface, routine, read, no_std);
    }
    let raw = if routine.loader.is_some() || is_dynamic {
        format!("(__fol_sym_{}())", routine.symbol)
    } else {
        format!("{raw_crate}::{}", routine.symbol)
    };
    let mut params = Vec::new();
    // Whether any record crosses this adapter by address. Such a function
    // reads or writes through a raw pointer it was handed, which is what the
    // module-wide `not_unsafe_ptr_arg_deref` denial exists to flag -- so the
    // denial is lifted for exactly these, and the contract is stated where it
    // is relied on.
    let mut touches_record = false;
    for parameter in routine.call_parameters() {
        // A record arrives by address. FOL's struct for it is emitted
        // `repr(C)` in declaration order and asserted, field by field, to sit
        // at the offsets GERC measured -- so the address of FOL's own value is
        // an address of the provider's own struct, and nothing is rebuilt.
        if let Some((record, _, _, mutable)) = record_behind(&interface.types, parameter.type_id) {
            touches_record = true;
            // A mutable pointer is an out-parameter the provider writes back
            // through, so the adapter takes a `*mut` and the call site hands it
            // the address of a FOL value it owns.
            let konst = if mutable { "mut" } else { "const" };
            params.push(format!(
                "{}: *{konst} {}",
                rust_param_name(&parameter.name),
                fol_abi::record_layout_alias(record)
            ));
            continue;
        }
        // A context setter's slot: the one `void *` an adapter takes as itself,
        // because what goes through it is the keeper's own address, and the
        // installing call site is the only caller.
        if routine.context_setter_for.is_some()
            && matches!(
                interface.types.get(parameter.type_id),
                Some(AbiType::Pointer { target, .. })
                    if matches!(interface.types.get(*target), Some(AbiType::Void))
            )
        {
            params.push(format!(
                "{}: *mut core::ffi::c_void",
                rust_param_name(&parameter.name)
            ));
            continue;
        }
        params.push(format!(
            "{}: {}",
            rust_param_name(&parameter.name),
            rust_scalar(&interface.types, parameter.type_id, &routine.symbol, no_std)?
        ));
        // A written buffer's capacity is the FOL vector's own length, checked
        // against what the provider needs before the call.
        if routine
            .written
            .as_ref()
            .is_some_and(|written| written.parameter == parameter.name)
        {
            params.push(format!(
                "{}_capacity: usize",
                rust_param_name(&parameter.name)
            ));
        }
        // A paired buffer is one FOL value and two C parameters, so its length
        // is declared here rather than beside the other visible parameters:
        // the provider takes it right after the address, and the call site
        // derives it from the value it just passed.
        if let Some(use_) = routine.buffer_named(&parameter.name) {
            let length = routine
                .parameters
                .iter()
                .find(|candidate| candidate.name == use_.length)
                .ok_or_else(|| AdapterError::UnknownType {
                    symbol: routine.symbol.clone(),
                })?;
            params.push(format!(
                "{}: {}",
                rust_param_name(&length.name),
                rust_scalar(&interface.types, length.type_id, &routine.symbol, no_std)?
            ));
        }
        if let Some(len_name) = routine
            .string_list_named(&parameter.name)
            .and_then(|use_| use_.length.as_deref())
        {
            let length = routine
                .parameters
                .iter()
                .find(|candidate| candidate.name == len_name)
                .ok_or_else(|| AdapterError::UnknownType {
                    symbol: routine.symbol.clone(),
                })?;
            params.push(format!(
                "{}: {}",
                rust_param_name(&length.name),
                rust_scalar(&interface.types, length.type_id, &routine.symbol, no_std)?
            ));
        }
    }
    // The context is hidden from FOL but not from the adapter: FOL passes the
    // trampoline and the closure address as two ordinary arguments here, and
    // the adapter forwards both. The trampoline itself is emitted by the
    // backend, which is the only layer that knows the closure's Rust type.
    // Only when the provider has one: a context-free callback -- `qsort`'s
    // comparator, `lua_CFunction` -- has no slot to fill.
    if let Some(index) = routine.callback_context_index() {
        params.push(format!(
            "{}: *mut core::ffi::c_void",
            rust_param_name(&routine.parameters[index].name)
        ));
    }
    let params = params.join(", ");
    let attributes = if touches_record {
        "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n"
    } else {
        ""
    };

    // A produced buffer is its own shape: the provider's memory is validated,
    // copied out of, and released before the call returns, so nothing FOL
    // holds afterwards points into it.
    if let Some(body) = owned_buffer_body(interface, routine, raw_crate, &raw, is_dynamic, no_std)?
    {
        return Ok(format!(
            "    #[inline]\n    pub fn {}({params}) -> {} {{\n{body}    }}\n",
            rust_param_name(&routine.fol_name),
            owned_buffer_return(interface, routine, no_std)?,
        ));
    }

    // A returned string is its own shape too, and for the same reason: the
    // provider keeps its memory, so the bytes are read here and FOL is handed
    // a string of its own.
    if matches!(
        interface.types.get(routine.result),
        Some(AbiType::CopiedString)
    ) {
        if no_std {
            return Err(AdapterError::UnsupportedType {
                symbol: routine.symbol.clone(),
                detail: "copied string return requires std and is not supported on no_std targets"
                    .to_string(),
            });
        }
        let call_args = routine
            .parameters
            .iter()
            .map(|parameter| cast_argument(&interface.types, routine, parameter))
            .collect::<Vec<_>>()
            .join(", ");
        let symbol = &routine.symbol;
        let body = format!(
            "        // SAFETY: `{raw}` is the LINC-certified declaration of a symbol this\n\
             \x20       // provider defines, called with the arity and types the header\n\
             \x20       // states and the overlay accepted.\n\
             \x20       let __fol_text = unsafe {{ {raw}({call_args}) }};\n\
             \x20       if __fol_text.is_null() {{\n\
             \x20           // A provider reports 'no text' by returning NULL, the same way a\n\
             \x20           // produced buffer does, and empty is what that is.\n\
             \x20           return std::string::String::new();\n\
             \x20       }}\n\
             \x20       // SAFETY: `{symbol}` is declared to return a NUL-terminated string, and\n\
             \x20       // the address is non-null, so the terminator bounds the read.\n\
             \x20       let __fol_bytes = unsafe {{ core::ffi::CStr::from_ptr(__fol_text as *const core::ffi::c_char) }};\n\
             \x20       // Lossy, because C guarantees no encoding at all and one bad byte in a\n\
             \x20       // message is not a reason to end the process. Copied, because the\n\
             \x20       // address is the provider's and it may reuse it on its next call.\n\
             \x20       __fol_bytes.to_string_lossy().into_owned()\n"
        );
        return Ok(format!(
            "    #[inline]\n    pub fn {}({params}) -> std::string::String {{\n{body}    }}\n",
            rust_param_name(&routine.fol_name),
        ));
    }

    // An output buffer whose written count comes back through a pointer: the
    // adapter owns that pointer's storage, checks both numbers, and hands the
    // count to the call site, which shortens FOL's vector to it.
    if let Some(written) = &routine.written {
        return render_written_buffer(interface, routine, written, &raw, &params, no_std);
    }
    if let Some(table) = &routine.callback_table {
        return render_callback_table(interface, routine, table, raw_crate, &raw, &params, no_std);
    }
    if routine.borrowed_array_length.is_some() {
        return render_borrowed_array(interface, routine, &raw, &params, no_std);
    }

    match &routine.error {
        ImportErrorConvention::Infallible => {
            // Every declared parameter, in the provider's own order -- including
            // the context, which the adapter passes through even though FOL
            // never named it. Its value comes from the extra argument above.
            let call_args = routine
                .parameters
                .iter()
                .map(|parameter| cast_argument(&interface.types, routine, parameter))
                .collect::<Vec<_>>()
                .join(", ");
            // A record result is written into storage the call site owns. FOL
            // cannot be handed the provider's struct by value -- it cannot name
            // the type -- but it can hand over the address of its own, which
            // has the same layout, and take the value back from there.
            if let Some(AbiType::Record { name: record, .. }) = interface.types.get(routine.result)
            {
                let out_type = fol_abi::record_layout_alias(record);
                let symbol = &routine.symbol;
                let body = format!(
                    "        assert!(\n\
                     \x20           !__fol_out.is_null() && __fol_out.is_aligned(),\n\
                     \x20           \"fol interop fault: '{symbol}' received null or unaligned out pointer\"\n\
                     \x20       );\n\
                     \x20       // SAFETY: `{raw}` is the LINC-certified declaration of a symbol this\n\
                     \x20       // provider defines, called with the arity and types the header\n\
                     \x20       // states and the overlay accepted. `__fol_out` is verified non-null\n\
                     \x20       // and aligned for `{out_type}`.\n\
                     \x20       unsafe {{ core::ptr::write(__fol_out, {raw}({call_args})) }}\n"
                );
                return Ok(format!(
                    "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
                     pub fn {name}({params}{sep}__fol_out: *mut {out_type}) {{\n{body}    }}\n",
                    name = rust_param_name(&routine.fol_name),
                    sep = if params.is_empty() { "" } else { ", " },
                ));
            }

            // A `void` provider and a value-returning one render the same
            // call; only the adapter's declared return type differs.
            let returns_handle = matches!(
                interface.types.get(routine.result),
                Some(AbiType::OpaqueHandle { .. })
            );
            let body = if routine.result_is_function_pointer {
                // A function pointer is `Option<fn>` in the raw crate: `None`
                // for a null, and a live one casts to a raw pointer with `as`
                // -- no `transmute`. FOL is handed that address to hand back,
                // never to call.
                format!(
                    "    // SAFETY: `{raw}` is the LINC-certified declaration of a symbol this\n\
                     \x20   // provider defines, called with the arity and types the header\n\
                     \x20   // states and the overlay accepted. The result is an address FOL\n\
                     \x20   // does not call through here.\n\
                     \x20   unsafe {{ {raw}({call_args}) }}\n\
                     \x20       .map_or(core::ptr::null_mut(), |__fol_fp| __fol_fp as *mut core::ffi::c_void)\n"
                )
            } else if returns_handle {
                // Back to `c_void` on the way out, for the same reason the
                // arguments cast on the way in: this crate does not name the
                // provider's projected opaque struct.
                format!(
                    "    // SAFETY: `{raw}` is the LINC-certified declaration of a symbol this\n\
                     \x20   // provider defines, called with the arity and types the header\n\
                     \x20   // states and the overlay accepted. The result is an address FOL\n\
                     \x20   // does not read through here.\n\
                     \x20   unsafe {{ {raw}({call_args}) as *mut core::ffi::c_void }}\n"
                )
            } else {
                format!(
                    "    // SAFETY: `{raw}` is the LINC-certified declaration of a symbol this\n\
                     \x20   // provider defines, called with the arity and types the header\n\
                     \x20   // states and the overlay accepted.\n\
                     \x20   unsafe {{ {raw}({call_args}) }}\n"
                )
            };
            let return_type = match interface.types.get(routine.result) {
                Some(AbiType::Void) => String::new(),
                _ => format!(
                    " -> {}",
                    rust_scalar(&interface.types, routine.result, &routine.symbol, no_std)?
                ),
            };
            Ok(format!(
                "{attributes}    #[inline]\n    pub fn {}({params}){return_type} {{\n{body}    }}\n",
                rust_param_name(&routine.fol_name),
            ))
        }
        ImportErrorConvention::Status {
            success,
            out_parameter,
            ..
        } => {
            let index = routine.out_parameter_index().ok_or_else(|| {
                AdapterError::UnresolvedOutParameter {
                    symbol: routine.symbol.clone(),
                    parameter: out_parameter.clone(),
                }
            })?;

            let status_type =
                rust_scalar(&interface.types, routine.result, &routine.symbol, no_std)?;

            // The out storage belongs to the adapter, so a caller cannot
            // observe it before the status has been checked.
            // A handle out-parameter needs the same bridge a handle argument
            // needs. The adapter holds it as `*mut c_void`, the provider
            // declares `T **`, and `&mut` coerces to a raw pointer only when
            // the pointee already matches -- which it does for a scalar and
            // does not for a handle. The `as *mut _` infers its target from
            // the callee, so this crate still never names GERC's struct.
            let out_is_handle = matches!(
                out_target(&interface.types, routine, index),
                Some(AbiType::OpaqueHandle { .. })
            );
            // A record out-parameter is already the pointer the provider
            // wants: the call site handed over the address of its own storage.
            let out_is_record = matches!(
                out_target(&interface.types, routine, index),
                Some(AbiType::Record { .. })
            );
            let out_is_string = matches!(
                out_target(&interface.types, routine, index),
                Some(AbiType::CopiedString)
            );
            let out_argument = if out_is_record {
                "__fol_out"
            } else if out_is_handle || out_is_string {
                "core::ptr::addr_of_mut!(__fol_out).cast()"
            } else {
                "&mut __fol_out"
            };
            let mut call_args = Vec::new();
            for (position, parameter) in routine.parameters.iter().enumerate() {
                if position == index {
                    call_args.push(out_argument.to_string());
                } else {
                    call_args.push(cast_argument(&interface.types, routine, parameter));
                }
            }
            let call_args = call_args.join(", ");
            let success_arms = success
                .iter()
                .map(|code| code.to_string())
                .collect::<Vec<_>>()
                .join(" | ");

            // A record out-parameter is written straight into storage the call
            // site owns: FOL's twin has the provider's layout, so its address
            // is the address C wants. The provider writes on every code; the
            // call site reads the value back only on one the overlay called
            // success, which is what the `Result` below decides.
            if let Some(AbiType::Record { name: record, .. }) =
                out_target(&interface.types, routine, index)
            {
                let out_type = fol_abi::record_layout_alias(record);
                let symbol = &routine.symbol;
                let body = format!(
                    "        assert!(\n\
                     \x20           !__fol_out.is_null() && __fol_out.is_aligned(),\n\
                     \x20           \"fol interop fault: '{symbol}' received null or unaligned out pointer\"\n\
                     \x20       );\n\
                     \x20       // SAFETY: `{raw}` is the LINC-certified declaration of a symbol\n\
                     \x20       // this provider defines. `__fol_out` is verified non-null and\n\
                     \x20       // aligned for `{out_type}`.\n\
                     \x20       let __fol_status = unsafe {{ {raw}({call_args}) }};\n\
                     \x20       match __fol_status {{\n\
                     \x20           {success_arms} => Ok(()),\n\
                     \x20           other => Err(other),\n\
                     \x20       }}\n"
                );
                return Ok(format!(
                    "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
                     pub fn {name}({params}{sep}__fol_out: *mut {out_type}) -> Result<(), {status_type}> {{\n{body}    }}\n",
                    name = rust_param_name(&routine.fol_name),
                    sep = if params.is_empty() { "" } else { ", " },
                ));
            }

            if out_is_string {
                if no_std {
                    return Err(AdapterError::UnsupportedType {
                        symbol: routine.symbol.clone(),
                        detail:
                            "copied out-string requires std and is not supported on no_std targets"
                                .to_string(),
                    });
                }
                let body = format!(
                    "        let mut __fol_out: *mut core::ffi::c_void = core::ptr::null_mut();\n\
                     \x20       // SAFETY: `{raw}` is the LINC-certified declaration of a symbol\n\
                     \x20       // this provider defines; `__fol_out` receives a borrowed C string pointer.\n\
                     \x20       let __fol_status = unsafe {{ {raw}({call_args}) }};\n\
                     \x20       match __fol_status {{\n\
                     \x20           {success_arms} => {{\n\
                     \x20               if __fol_out.is_null() {{\n\
                     \x20                   Ok(std::string::String::new())\n\
                     \x20               }} else {{\n\
                     \x20                   // SAFETY: provider wrote a NUL-terminated string pointer on success.\n\
                     \x20                   Ok(unsafe {{ core::ffi::CStr::from_ptr(__fol_out.cast()).to_string_lossy().into_owned() }})\n\
                     \x20               }}\n\
                     \x20           }}\n\
                     \x20           other => Err(other),\n\
                     \x20       }}\n"
                );
                return Ok(format!(
                    "{attributes}    #[inline]\n\
                     \x20   pub fn {name}({params}) -> Result<std::string::String, {status_type}> {{\n\
                     {body}\
                     \x20   }}\n",
                    name = rust_param_name(&routine.fol_name),
                ));
            }

            let out_type = out_pointee(&interface.types, routine, index, no_std)?;
            // A plain `Result`, not the FOL runtime's carrier: this crate is
            // linked without the runtime, and the call site converts. That
            // keeps the adapter layer dependency-free.
            Ok(format!(
                "{attributes}    #[inline]\n\
                 \x20   pub fn {name}({params}) -> Result<{out_type}, {status_type}> {{\n\
                 \x20       let mut __fol_out: {out_type} = Default::default();\n\
                 \x20       // SAFETY: `{raw}` is the LINC-certified declaration of a symbol\n\
                 \x20       // this provider defines. `__fol_out` is a live local of the\n\
                 \x20       // declared out type, so the pointer handed over is valid and\n\
                 \x20       // aligned for the whole call, and it is read below only on a\n\
                 \x20       // status the overlay enumerated as success.\n\
                 \x20       let __fol_status = unsafe {{ {raw}({call_args}) }};\n\
                 \x20       match __fol_status {{\n\
                 \x20           {success_arms} => Ok(__fol_out),\n\
                 \x20           // Any other code is a failure, including one the\n\
                 \x20           // overlay did not enumerate: reading the out value\n\
                 \x20           // for an unknown status would be reading whatever\n\
                 \x20           // the provider happened to leave there.\n\
                 \x20           other => Err(other),\n\
                 \x20       }}\n\
                 \x20   }}\n",
                name = rust_param_name(&routine.fol_name),
            ))
        }
    }
}

/// The record a parameter carries: by value, or behind a `const` pointer.
///
/// Both arrive as an address -- FOL's struct for the record is `repr(C)` and
/// pinned to the provider's offsets, so the address of FOL's value is the
/// address C wants. The only difference is whether that address is read
/// through for a by-value call, or handed on as the pointer C asked for.
/// The record a parameter carries, whether it is behind a pointer, and whether
/// that pointer is mutable -- an out-parameter the provider writes through.
/// An infallible routine taking a struct of callbacks (`FT_Outline_Decompose`).
///
/// The adapter declares its own `repr(C)` mirror of the provider's record: the
/// callback fields spelled as FOL's trampolines are, the rest scalars left
/// zero. A `const T *` callback argument is `*mut` in FOL's spelling, and Rust
/// casts no function pointer to another, so the provider's own struct cannot
/// be filled directly; the mirror is asserted field by field against it and its
/// address is handed over instead.
fn render_callback_table(
    interface: &ImportedInterface,
    routine: &ImportedRoutine,
    table: &fol_abi::CallbackTable,
    raw_crate: &str,
    raw: &str,
    params: &str,
    no_std: bool,
) -> Result<String, AdapterError> {
    let symbol = &routine.symbol;
    if !matches!(routine.error, ImportErrorConvention::Infallible) {
        return Err(AdapterError::UnsupportedType {
            symbol: symbol.clone(),
            detail: "a callback table under a status convention".to_string(),
        });
    }
    let provider = format!("{raw_crate}::{}", table.record);
    let mut declared = String::new();
    let mut asserted = String::new();
    let mut filled = String::new();
    for field in &table.fields {
        let name = &field.field;
        let spelled = rust_scalar(&interface.types, field.type_id, symbol, no_std)?;
        declared.push_str(&format!("            {name}: {spelled},\n"));
        asserted.push_str(&format!(
            "        const _: () = assert!(core::mem::offset_of!(__FolTable, {name}) \
             == core::mem::offset_of!({provider}, {name}));\n"
        ));
        let value = match &field.callback {
            Some(callback) => rust_param_name(callback),
            None => match interface.types.get(field.type_id) {
                Some(AbiType::Scalar(AbiScalar::Float(_))) => "0.0".to_string(),
                Some(AbiType::Scalar(AbiScalar::Bool)) => "false".to_string(),
                _ => "0".to_string(),
            },
        };
        filled.push_str(&format!("            {name}: {value},\n"));
    }
    let kept_table = routine
        .callback
        .as_ref()
        .and_then(|use_| use_.kept_by.as_deref())
        .is_some();
    let callbacks: Vec<&str> = table
        .fields
        .iter()
        .filter_map(|field| field.callback.as_deref())
        .collect();
    let mut placed = false;
    let mut call_args = Vec::new();
    for parameter in &routine.parameters {
        if callbacks.contains(&parameter.name.as_str()) {
            if !placed {
                call_args.push(if kept_table {
                    "__fol_table_ptr as _".to_string()
                } else {
                    "core::ptr::addr_of!(__fol_table) as _".to_string()
                });
                placed = true;
            }
            continue;
        }
        call_args.push(cast_argument(&interface.types, routine, parameter));
    }
    let call_args = call_args.join(", ");
    let return_type = match interface.types.get(routine.result) {
        Some(AbiType::Void) => String::new(),
        _ => format!(
            " -> {}",
            rust_scalar(&interface.types, routine.result, symbol, no_std)?
        ),
    };
    let return_cast = match interface.types.get(routine.result) {
        Some(AbiType::OpaqueHandle { .. }) => " as *mut core::ffi::c_void",
        _ => "",
    };
    if kept_table {
        if no_std {
            return Err(AdapterError::UnsupportedType {
                symbol: symbol.clone(),
                detail: "kept callback table requires std and is not supported on no_std targets"
                    .to_string(),
            });
        }
        let sep = if params.is_empty() { "" } else { ", " };
        return Ok(format!(
            "    #[inline]\n    pub fn {name}({params}{sep}__fol_kept_table: &mut (*mut core::ffi::c_void, unsafe fn(*mut core::ffi::c_void))){return_type} {{\n        \
             #[repr(C)]\n        struct __FolTable {{\n{declared}        }}\n        \
             unsafe fn __fol_drop_table(ptr: *mut core::ffi::c_void) {{\n            \
                 unsafe {{ drop(std::boxed::Box::from_raw(ptr as *mut __FolTable)); }}\n        }}\n        \
             const _: () = assert!(core::mem::size_of::<__FolTable>() \
             == core::mem::size_of::<{provider}>());\n        \
             const _: () = assert!(core::mem::align_of::<__FolTable>() \
             == core::mem::align_of::<{provider}>());\n{asserted}        \
             let __fol_table_ptr = std::boxed::Box::into_raw(std::boxed::Box::new(__FolTable {{\n{filled}        }}));\n        \
             *__fol_kept_table = (__fol_table_ptr as *mut core::ffi::c_void, __fol_drop_table);\n        \
             // SAFETY: `{raw}` is the LINC-certified declaration of a symbol this\n        \
             // provider defines. `__fol_table_ptr` is heap-pinned with matching layout\n        \
             // and owned by the caller's keeper registry until release.\n        \
             unsafe {{ {raw}({call_args}){return_cast} }}\n    }}\n",
            name = rust_param_name(&routine.fol_name),
        ));
    }
    Ok(format!(
        "    #[inline]\n    pub fn {name}({params}){return_type} {{\n        \
         #[repr(C)]\n        struct __FolTable {{\n{declared}        }}\n        \
         const _: () = assert!(core::mem::size_of::<__FolTable>() \
         == core::mem::size_of::<{provider}>());\n        \
         const _: () = assert!(core::mem::align_of::<__FolTable>() \
         == core::mem::align_of::<{provider}>());\n{asserted}        \
         let __fol_table = __FolTable {{\n{filled}        }};\n        \
         // SAFETY: `{raw}` is the LINC-certified declaration of a symbol this\n        \
         // provider defines. `__fol_table` has the provider's record layout, asserted\n        \
         // field by field above, and lives for the whole call.\n        \
         unsafe {{ {raw}({call_args}){return_cast} }}\n    }}\n",
        name = rust_param_name(&routine.fol_name),
    ))
}

/// A routine writing into a buffer and reporting how much through a pointer:
/// `EVP_DigestFinal_ex(ctx, md, &s)`, or zlib's `compress(dest, &destLen, ...)`,
/// whose count pointer also carries the room in and whose result is a status.
fn render_written_buffer(
    interface: &ImportedInterface,
    routine: &ImportedRoutine,
    written: &fol_abi::WrittenBuffer,
    raw: &str,
    params: &str,
    no_std: bool,
) -> Result<String, AdapterError> {
    let symbol = &routine.symbol;
    let buffer = rust_param_name(&written.parameter);
    let capacity = written.capacity;
    let count_type = routine
        .parameters
        .iter()
        .find(|parameter| parameter.name == written.length)
        .and_then(|parameter| match interface.types.get(parameter.type_id) {
            Some(AbiType::Pointer { target, .. }) => Some(*target),
            _ => None,
        })
        .ok_or_else(|| AdapterError::UnknownType {
            symbol: symbol.clone(),
        })
        .and_then(|target| rust_scalar(&interface.types, target, symbol, no_std))?;
    let call_args = routine
        .parameters
        .iter()
        .map(|parameter| {
            if parameter.name == written.length {
                "&mut __fol_count as *mut _".to_string()
            } else {
                cast_argument(&interface.types, routine, parameter)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let params = if params.is_empty() {
        "__fol_written: &mut usize".to_string()
    } else {
        format!("{params}, __fol_written: &mut usize")
    };
    let count_in = match written.length_in {
        fol_abi::WrittenLengthIn::Zero => "0".to_string(),
        fol_abi::WrittenLengthIn::Capacity => {
            format!("<{count_type}>::try_from({buffer}_capacity).unwrap_or(<{count_type}>::MAX)")
        }
    };
    let call = format!(
        "        if {buffer}_capacity < {capacity} {{\n            \
         panic!(\"fol interop fault: '{symbol}' writes up to {capacity} element(s) into \
         '{written_parameter}', and was handed a buffer of {{}}\", {buffer}_capacity);\n        \
         }}\n        \
         let mut __fol_count: {count_type} = {count_in};\n        \
         // SAFETY: `{raw}` is the LINC-certified declaration of a symbol this\n        \
         // provider defines; the buffer holds at least the {capacity} element(s) the\n        \
         // overlay says it writes, and the count is this frame's own storage.\n        \
         let __fol_result = unsafe {{ {raw}({call_args}) }};\n",
        written_parameter = written.parameter,
    );
    let report = format!(
        "let __fol_reported = usize::try_from(__fol_count).unwrap_or(usize::MAX);\n        \
         if __fol_reported > {buffer}_capacity {{\n            \
         panic!(\"fol interop fault: '{symbol}' reported writing {{}} element(s) into a \
         buffer of {{}}\", __fol_reported, {buffer}_capacity);\n        \
         }}\n        \
         *__fol_written = __fol_reported;\n"
    );
    let name = rust_param_name(&routine.fol_name);
    match &routine.error {
        ImportErrorConvention::Infallible => {
            let return_type = match interface.types.get(routine.result) {
                Some(AbiType::Void) => String::new(),
                _ => format!(
                    " -> {}",
                    rust_scalar(&interface.types, routine.result, symbol, no_std)?
                ),
            };
            Ok(format!(
                "    #[inline]\n    pub fn {name}({params}){return_type} {{\n{call}        \
                 {report}        __fol_result\n    }}\n"
            ))
        }
        // The count is read only on a status the overlay calls success; on any
        // other, nothing was written that FOL may read, and the count stays 0.
        ImportErrorConvention::Status { success, .. } => {
            let status_type = rust_scalar(&interface.types, routine.result, symbol, no_std)?;
            let success_arms = success
                .iter()
                .map(|code| code.to_string())
                .collect::<Vec<_>>()
                .join(" | ");
            Ok(format!(
                "    #[inline]\n    pub fn {name}({params}) -> Result<{count_type}, {status_type}> {{\n\
                 {call}        match __fol_result {{\n            \
                 {success_arms} => {{\n        {report}        Ok(__fol_count)\n            }}\n            \
                 other => Err(other),\n        }}\n    }}\n"
            ))
        }
    }
}

/// A getter a domain's `fields` declared: one field read through the borrowed
/// handle, with no provider call. A scalar is copied out; a pointer to another
/// domain's record is handed back as that handle; an embedded one as its
/// address.
fn render_borrowed_array(
    interface: &ImportedInterface,
    routine: &ImportedRoutine,
    raw: &str,
    params: &str,
    no_std: bool,
) -> Result<String, AdapterError> {
    let symbol = &routine.symbol;
    let len_index =
        routine
            .borrowed_array_length_index()
            .ok_or_else(|| AdapterError::UnsupportedType {
                symbol: symbol.clone(),
                detail: "borrowed_array_length parameter was not resolved".to_string(),
            })?;
    let len_name = rust_param_name(&routine.parameters[len_index].name);
    let len_type = out_pointee(&interface.types, routine, len_index, no_std)?;
    let Some(AbiType::CopiedSlice { element }) = interface.types.get(routine.result) else {
        return Err(AdapterError::UnsupportedType {
            symbol: symbol.clone(),
            detail: "borrowed_array_length routine must return CopiedSlice".to_string(),
        });
    };
    let mut call_args = Vec::new();
    for (position, parameter) in routine.parameters.iter().enumerate() {
        if position == len_index {
            call_args.push(format!("&mut {len_name}"));
        } else {
            call_args.push(cast_argument(&interface.types, routine, parameter));
        }
    }
    let call_args = call_args.join(", ");
    let name = rust_param_name(&routine.fol_name);
    if let Some(AbiType::Record { name: rec_name, .. }) = interface.types.get(*element) {
        let out_type = fol_abi::record_layout_alias(rec_name);
        let sep = if params.is_empty() { "" } else { ", " };
        return Ok(format!(
            "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
             pub fn {name}({params}{sep}mut __fol_alloc: impl FnMut(usize) -> *mut {out_type}) {{\n        \
             let mut {len_name}: {len_type} = 0;\n        \
             // SAFETY: `{raw}` is a certified symbol; `&mut {len_name}` receives the element count.\n        \
             let __fol_ptr = unsafe {{ {raw}({call_args}) }};\n        \
             let __fol_count = usize::try_from({len_name}).unwrap_or_else(|_| {{\n            \
             panic!(\"fol interop fault: '{symbol}' reported invalid length {{}}\", {len_name});\n        \
             }});\n        \
             if __fol_ptr.is_null() || __fol_count == 0 {{\n            \
             return;\n        \
             }}\n        \
             assert!(\n            \
             __fol_count.checked_mul(core::mem::size_of::<{out_type}>()).is_some_and(|n| n <= isize::MAX as usize),\n            \
             \"fol interop fault: '{symbol}' reported oversized length {{}}\",\n            \
             __fol_count\n        \
             );\n        \
             assert!(\n            \
             __fol_ptr.is_aligned(),\n            \
             \"fol interop fault: '{symbol}' returned unaligned pointer\"\n        \
             );\n        \
             let __fol_dst = __fol_alloc(__fol_count);\n        \
             assert!(\n            \
             !__fol_dst.is_null() && __fol_dst.is_aligned(),\n            \
             \"fol interop fault: '{symbol}' received null or unaligned destination pointer\"\n        \
             );\n        \
             // SAFETY: `__fol_ptr` and `__fol_dst` are verified non-null, aligned, and within isize::MAX bytes.\n        \
             unsafe {{ core::ptr::copy_nonoverlapping(__fol_ptr, __fol_dst, __fol_count); }}\n    \
             }}\n"
        ));
    }
    if no_std {
        return Err(AdapterError::UnsupportedType {
            symbol: symbol.clone(),
            detail:
                "borrowed scalar array copy requires std and is not supported on no_std targets"
                    .to_string(),
        });
    }
    let elem_ty = rust_scalar(&interface.types, *element, symbol, no_std)?;
    Ok(format!(
        "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
         pub fn {name}({params}) -> std::vec::Vec<{elem_ty}> {{\n        \
         let mut {len_name}: {len_type} = 0;\n        \
         // SAFETY: `{raw}` is a certified symbol; `&mut {len_name}` receives the element count.\n        \
         let __fol_ptr = unsafe {{ {raw}({call_args}) }};\n        \
         let __fol_count = usize::try_from({len_name}).unwrap_or_else(|_| {{\n            \
         panic!(\"fol interop fault: '{symbol}' reported invalid length {{}}\", {len_name});\n        \
         }});\n        \
         if __fol_ptr.is_null() || __fol_count == 0 {{\n            \
         return std::vec::Vec::new();\n        \
         }}\n        \
         let __fol_typed = __fol_ptr as *const {elem_ty};\n        \
         assert!(\n            \
         __fol_count.checked_mul(core::mem::size_of::<{elem_ty}>()).is_some_and(|n| n <= isize::MAX as usize),\n            \
         \"fol interop fault: '{symbol}' reported oversized length {{}}\",\n            \
         __fol_count\n        \
         );\n        \
         assert!(\n            \
         __fol_typed.is_aligned(),\n            \
         \"fol interop fault: '{symbol}' returned unaligned pointer\"\n        \
         );\n        \
         // SAFETY: `__fol_typed` is verified non-null, aligned, and valid for `__fol_count` elements.\n        \
         unsafe {{ core::slice::from_raw_parts(__fol_typed, __fol_count).to_vec() }}\n    \
         }}\n"
    ))
}

fn render_field_read(
    interface: &ImportedInterface,
    routine: &ImportedRoutine,
    read: &fol_abi::FieldRead,
    no_std: bool,
) -> Result<String, AdapterError> {
    let Some(fol_abi::HandleUse { domain, role }) = &routine.handle else {
        return Err(AdapterError::UnsupportedType {
            symbol: routine.symbol.clone(),
            detail: "a field getter without a handle".to_string(),
        });
    };
    let owner = match (role, interface.types.get(routine.parameters[0].type_id)) {
        (_, Some(AbiType::OpaqueHandle { name })) => name.clone(),
        _ => domain.clone(),
    };
    let record = handle_pointee_alias(&owner);
    let field = &read.field;
    let name = rust_param_name(&routine.fol_name);
    let handle_guard = format!(
        "let __fol_handle = handle.cast::<{record}>();\n        \
         assert!(\n            \
         !__fol_handle.is_null() && __fol_handle.is_aligned(),\n            \
         \"fol interop fault: '{name}' received null or unaligned handle\"\n        \
         );"
    );
    match read.kind {
        fol_abi::FieldReadKind::ScalarOrHandle => {
            let (return_type, value) = match interface.types.get(routine.result) {
                Some(AbiType::OpaqueHandle { .. }) if read.by_address => (
                    "*mut core::ffi::c_void".to_string(),
                    format!("core::ptr::addr_of_mut!((*__fol_handle).{field}).cast()"),
                ),
                Some(AbiType::OpaqueHandle { .. }) => (
                    "*mut core::ffi::c_void".to_string(),
                    format!("(*__fol_handle).{field}.cast()"),
                ),
                _ => {
                    let scalar =
                        rust_scalar(&interface.types, routine.result, &routine.symbol, no_std)?;
                    let value = format!("(*__fol_handle).{field} as {scalar}");
                    (scalar, value)
                }
            };
            Ok(format!(
                "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
                 pub fn {name}(handle: *mut core::ffi::c_void) -> {return_type} {{\n        \
                 {handle_guard}\n        \
                 // SAFETY: `__fol_handle` is verified non-null and aligned for `{record}`.\n        \
                 unsafe {{ {value} }}\n    }}\n"
            ))
        }
        fol_abi::FieldReadKind::CopiedString => {
            if no_std {
                return Err(AdapterError::UnsupportedType {
                    symbol: routine.symbol.clone(),
                    detail:
                        "copied string field read requires std and is not supported on no_std targets"
                            .to_string(),
                });
            }
            Ok(format!(
                "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
                 pub fn {name}(handle: *mut core::ffi::c_void) -> std::string::String {{\n        \
                 {handle_guard}\n        \
                 // SAFETY: `__fol_handle` is verified non-null and aligned for `{record}`.\n        \
                 let __p = unsafe {{ (*__fol_handle).{field} }};\n        \
                 if __p.is_null() {{\n            \
                 return std::string::String::new();\n        \
                 }}\n        \
                 // SAFETY: `{field}` is declared as a NUL-terminated C string pointer.\n        \
                 unsafe {{ core::ffi::CStr::from_ptr(__p as *const core::ffi::c_char).to_string_lossy().into_owned() }}\n    \
                 }}\n"
            ))
        }
        fol_abi::FieldReadKind::ByteSlice => {
            if no_std {
                return Err(AdapterError::UnsupportedType {
                    symbol: routine.symbol.clone(),
                    detail:
                        "byte slice field read requires std and is not supported on no_std targets"
                            .to_string(),
                });
            }
            Ok(format!(
                "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
                 pub fn {name}(handle: *mut core::ffi::c_void, count: i64) -> std::vec::Vec<u8> {{\n        \
                 {handle_guard}\n        \
                 if count <= 0 {{\n            \
                 return std::vec::Vec::new();\n        \
                 }}\n        \
                 let __fol_count = usize::try_from(count).unwrap_or_else(|_| {{\n            \
                 panic!(\"fol interop fault: invalid byte count on '{name}'\");\n        \
                 }});\n        \
                 assert!(\n            \
                 __fol_count <= isize::MAX as usize,\n            \
                 \"fol interop fault: oversized byte count on '{name}'\"\n        \
                 );\n        \
                 // SAFETY: `__fol_handle` is verified non-null and aligned for `{record}`.\n        \
                 let __p = unsafe {{ (*__fol_handle).{field} }};\n        \
                 if __p.is_null() {{\n            \
                 return std::vec::Vec::new();\n        \
                 }}\n        \
                 // SAFETY: caller supplies the byte count for `{field}`.\n        \
                 unsafe {{ core::slice::from_raw_parts(__p as *const u8, __fol_count).to_vec() }}\n    \
                 }}\n"
            ))
        }
        fol_abi::FieldReadKind::ArrayElement { double_indirection } => {
            if let Some(AbiType::Record { name: rec_name, .. }) =
                interface.types.get(routine.result)
            {
                let out_type = fol_abi::record_layout_alias(rec_name);
                return Ok(format!(
                    "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
                     pub fn {name}(handle: *mut core::ffi::c_void, index: i64, __fol_out: *mut {out_type}) {{\n        \
                     {handle_guard}\n        \
                     assert!(\n            \
                     !__fol_out.is_null() && __fol_out.is_aligned(),\n            \
                     \"fol interop fault: '{name}' received null or unaligned out pointer\"\n        \
                     );\n        \
                     let __fol_index = usize::try_from(index).unwrap_or_else(|_| {{\n            \
                     panic!(\"fol interop fault: negative array index on '{name}'\");\n        \
                     }});\n        \
                     // SAFETY: `__fol_handle` is verified non-null and aligned for `{record}`.\n        \
                     let __p = unsafe {{ (*__fol_handle).{field} }};\n        \
                     if __p.is_null() {{\n            \
                     panic!(\"fol interop fault: null array pointer on '{name}'\");\n        \
                     }}\n        \
                     assert!(\n            \
                     __p.is_aligned(),\n            \
                     \"fol interop fault: unaligned array pointer on '{name}'\"\n        \
                     );\n        \
                     // SAFETY: caller bounds `index` by the struct's count field and pointers are verified aligned.\n        \
                     unsafe {{ core::ptr::write(__fol_out, core::ptr::read(__p.add(__fol_index))); }}\n    \
                     }}\n"
                ));
            }
            if matches!(
                interface.types.get(routine.result),
                Some(AbiType::OpaqueHandle { .. })
            ) {
                let expr = if double_indirection {
                    "(*__p.add(__fol_index)).cast()"
                } else {
                    "__p.add(__fol_index).cast()"
                };
                return Ok(format!(
                    "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
                     pub fn {name}(handle: *mut core::ffi::c_void, index: i64) -> *mut core::ffi::c_void {{\n        \
                     {handle_guard}\n        \
                     let Ok(__fol_index) = usize::try_from(index) else {{\n            \
                     return core::ptr::null_mut();\n        \
                     }};\n        \
                     // SAFETY: `__fol_handle` is verified non-null and aligned for `{record}`.\n        \
                     let __p = unsafe {{ (*__fol_handle).{field} }};\n        \
                     if __p.is_null() {{\n            \
                     return core::ptr::null_mut();\n        \
                     }}\n        \
                     assert!(\n            \
                     __p.is_aligned(),\n            \
                     \"fol interop fault: unaligned array pointer on '{name}'\"\n        \
                     );\n        \
                     // SAFETY: caller bounds `index` by the struct's count field and `__p` is aligned.\n        \
                     unsafe {{ {expr} }}\n    \
                     }}\n"
                ));
            }
            let scalar = rust_scalar(&interface.types, routine.result, &routine.symbol, no_std)?;
            Ok(format!(
                "    #[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    \
                 pub fn {name}(handle: *mut core::ffi::c_void, index: i64) -> {scalar} {{\n        \
                 {handle_guard}\n        \
                 let __fol_index = usize::try_from(index).unwrap_or_else(|_| {{\n            \
                 panic!(\"fol interop fault: negative array index on '{name}'\");\n        \
                 }});\n        \
                 // SAFETY: `__fol_handle` is verified non-null and aligned for `{record}`.\n        \
                 let __p = unsafe {{ (*__fol_handle).{field} }};\n        \
                 if __p.is_null() {{\n            \
                 panic!(\"fol interop fault: null array pointer on '{name}'\");\n        \
                 }}\n        \
                 assert!(\n            \
                 __p.is_aligned(),\n            \
                 \"fol interop fault: unaligned array pointer on '{name}'\"\n        \
                 );\n        \
                 // SAFETY: caller bounds `index` by the struct's count field and `__p` is aligned.\n        \
                 unsafe {{ *__p.add(__fol_index) as {scalar} }}\n    \
                 }}\n"
            ))
        }
    }
}

fn record_behind(
    types: &AbiTypeTable,
    type_id: AbiTypeId,
) -> Option<(&str, &[fol_abi::AbiField], bool, bool)> {
    match types.get(type_id) {
        Some(AbiType::Record { name, fields, .. }) => Some((name, fields, false, false)),
        Some(AbiType::Pointer {
            target, mutability, ..
        }) => match types.get(*target) {
            Some(AbiType::Record { name, fields, .. }) => Some((
                name,
                fields,
                true,
                matches!(mutability, fol_abi::AbiMutability::Mutable),
            )),
            _ => None,
        },
        _ => None,
    }
}

/// The Rust type a produced buffer hands back.
///
/// `std::vec::Vec`, not FOL's own vector: this crate is linked without the
/// runtime, and the call site converts.
fn owned_buffer_return(
    interface: &ImportedInterface,
    routine: &ImportedRoutine,
    no_std: bool,
) -> Result<String, AdapterError> {
    if no_std {
        return Err(AdapterError::UnsupportedType {
            symbol: routine.symbol.clone(),
            detail: "owned buffer allocation requires std and is not supported on no_std targets"
                .to_string(),
        });
    }
    let Some(AbiType::Pointer { target, .. }) = interface.types.get(routine.result) else {
        return Err(AdapterError::UnsupportedType {
            symbol: routine.symbol.clone(),
            detail: "a produced buffer whose result is not a pointer".to_string(),
        });
    };
    Ok(format!(
        "std::vec::Vec<{}>",
        rust_scalar(&interface.types, *target, &routine.symbol, no_std)?
    ))
}

/// The body of a routine that produces an owned buffer.
///
/// Three things happen here that cannot happen anywhere else. The provider's
/// report is *validated* -- a null address with a nonzero length, or a length
/// past the capacity it reported, is a provider contradicting itself, and
/// reading the buffer on either would read memory that was never described.
/// The bytes are *copied*, because FOL's allocator did not make this
/// allocation and must never free it. And the domain's release is *called*,
/// exactly once, before the copy is handed back or a refused report faults.
fn owned_buffer_body(
    interface: &ImportedInterface,
    routine: &ImportedRoutine,
    raw_crate: &str,
    raw: &str,
    is_dynamic: bool,
    no_std: bool,
) -> Result<Option<String>, AdapterError> {
    let Some(use_) = &routine.owned_buffer else {
        return Ok(None);
    };
    if use_.role != fol_abi::BufferRole::Produces {
        return Ok(None);
    }
    if no_std {
        return Err(AdapterError::UnsupportedType {
            symbol: routine.symbol.clone(),
            detail: "owned buffer allocation requires std and is not supported on no_std targets"
                .to_string(),
        });
    }
    let (Some(destroy), Some(length_index)) =
        (&routine.owned_destroy, routine.owned_length_index())
    else {
        return Err(AdapterError::UnsupportedType {
            symbol: routine.symbol.clone(),
            detail: "a produced buffer with no resolved release or length".to_string(),
        });
    };
    let Some(AbiType::Pointer { target, .. }) = interface.types.get(routine.result) else {
        return Err(AdapterError::UnsupportedType {
            symbol: routine.symbol.clone(),
            detail: "a produced buffer whose result is not a pointer".to_string(),
        });
    };
    let elem_ty = rust_scalar(&interface.types, *target, &routine.symbol, no_std)?;
    let length_name = rust_param_name(&routine.parameters[length_index].name);
    let length_type = out_pointee(&interface.types, routine, length_index, no_std)?;
    let capacity_index = routine.owned_capacity_index();

    let destroy_has_loader = interface
        .routines
        .iter()
        .any(|r| r.symbol == *destroy && r.loader.is_some());
    let destroy_callee = if is_dynamic || destroy_has_loader {
        format!("(__fol_sym_{destroy}())")
    } else {
        format!("{raw_crate}::{destroy}")
    };
    let symbol = &routine.symbol;
    let zero_release = release_arguments(interface, routine, destroy, "0")?;
    let mut lines = vec![format!("        let mut {length_name}: {length_type} = 0;")];
    let mut capacity_validate = Vec::new();
    let mut capacity_bounds_check = Vec::new();
    let mut invalid_length_release = zero_release.clone();
    if let Some(index) = capacity_index {
        let name = rust_param_name(&routine.parameters[index].name);
        let ty = out_pointee(&interface.types, routine, index, no_std)?;
        lines.push(format!("        let mut {name}: {ty} = 0;"));
        let refused_release = release_arguments(interface, routine, destroy, &name)?;
        invalid_length_release = refused_release.clone();
        capacity_validate = vec![
            format!("        let __fol_cap = match usize::try_from({name}) {{"),
            "            Ok(cap) => cap,".to_string(),
            "            Err(_) => {".to_string(),
            format!("                unsafe {{ {destroy_callee}({zero_release}) }};"),
            format!(
                "                panic!(\"fol interop fault: '{symbol}' reported an invalid buffer capacity\");"
            ),
            "            }".to_string(),
            "        };".to_string(),
        ];
        capacity_bounds_check = vec![
            "        if __fol_len > __fol_cap {".to_string(),
            format!("            unsafe {{ {destroy_callee}({refused_release}) }};"),
            format!(
                "            panic!(\"fol interop fault: '{symbol}' reported a longer buffer than \
                 the capacity it allocated\");"
            ),
            "        }".to_string(),
        ];
    }

    let call_args = routine
        .parameters
        .iter()
        .enumerate()
        .map(|(position, parameter)| {
            if position == length_index || Some(position) == capacity_index {
                format!("&mut {}", rust_param_name(&parameter.name))
            } else {
                cast_argument(&interface.types, routine, parameter)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");

    let release_args = release_arguments(interface, routine, destroy, &length_name)?;
    lines.extend([
        format!("        let __fol_address = unsafe {{ {raw}({call_args}) }};"),
        "        if __fol_address.is_null() {".to_string(),
        format!("            if {length_name} != 0 {{"),
        format!(
            "                panic!(\"fol interop fault: '{symbol}' returned NULL but reported a nonzero length\");"
        ),
        "            }".to_string(),
        "            return std::vec::Vec::new();".to_string(),
        "        }".to_string(),
    ]);
    lines.extend(capacity_validate);
    lines.extend([
        format!("        let __fol_len = match usize::try_from({length_name}) {{"),
        format!(
            "            Ok(len) if len.checked_mul(core::mem::size_of::<{elem_ty}>()).is_some_and(|n| n <= isize::MAX as usize) => len,"
        ),
        "            _ => {".to_string(),
        format!("                unsafe {{ {destroy_callee}({invalid_length_release}) }};"),
        format!(
            "                panic!(\"fol interop fault: '{symbol}' reported an invalid buffer length\");"
        ),
        "            }".to_string(),
        "        };".to_string(),
    ]);
    lines.extend(capacity_bounds_check);
    lines.extend([
        format!("        let __fol_typed = __fol_address as *const {elem_ty};"),
        "        if !__fol_typed.is_aligned() {".to_string(),
        "            // SAFETY: the address came from this domain's producer and is released before faulting."
            .to_string(),
        format!("            unsafe {{ {destroy_callee}({release_args}) }};"),
        format!(
            "            panic!(\"fol interop fault: '{symbol}' returned an unaligned buffer pointer\");"
        ),
        "        }".to_string(),
        "        // Copied, never adopted: this allocation is the provider's, and freeing"
            .to_string(),
        "        // it with FOL's allocator would be freeing memory that allocator never"
            .to_string(),
        "        // made.".to_string(),
        "        let __fol_copy = unsafe {".to_string(),
        "            core::slice::from_raw_parts(__fol_typed, __fol_len)".to_string(),
        "        }".to_string(),
        "        .to_vec();".to_string(),
        "        // SAFETY: the address came from this domain's one producer and has not"
            .to_string(),
        "        // been released; the copy above no longer points into it.".to_string(),
        format!("        unsafe {{ {destroy_callee}({release_args}) }};"),
        "        __fol_copy".to_string(),
    ]);
    Ok(Some(format!("{}\n", lines.join("\n"))))
}

/// The arguments the domain's release takes, in its own declared order.
fn release_arguments(
    interface: &ImportedInterface,
    routine: &ImportedRoutine,
    destroy: &str,
    length_name: &str,
) -> Result<String, AdapterError> {
    let Some(release) = interface
        .routines
        .iter()
        .find(|candidate| candidate.symbol == destroy)
    else {
        return Err(AdapterError::UnsupportedType {
            symbol: routine.symbol.clone(),
            detail: format!("release '{destroy}' is not part of this interface"),
        });
    };
    let length = release
        .owned_buffer
        .as_ref()
        .map(|use_| use_.length.clone())
        .unwrap_or_default();
    Ok(release
        .parameters
        .iter()
        .map(|parameter| {
            if parameter.name == length {
                format!("{length_name} as _")
            } else {
                "__fol_address as *mut _".to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", "))
}

/// What the status out-parameter points at, before it is spelled in Rust.
fn out_target<'a>(
    types: &'a AbiTypeTable,
    routine: &ImportedRoutine,
    index: usize,
) -> Option<&'a AbiType> {
    let parameter = routine.parameters.get(index)?;
    let AbiType::Pointer { target, .. } = types.get(parameter.type_id)? else {
        return None;
    };
    types.get(*target)
}

fn out_pointee(
    types: &AbiTypeTable,
    routine: &ImportedRoutine,
    index: usize,
    no_std: bool,
) -> Result<String, AdapterError> {
    let parameter = &routine.parameters[index];
    let Some(AbiType::Pointer { target, .. }) = types.get(parameter.type_id) else {
        return Err(AdapterError::UnresolvedOutParameter {
            symbol: routine.symbol.clone(),
            parameter: parameter.name.clone(),
        });
    };
    rust_scalar(types, *target, &routine.symbol, no_std)
}

/// One argument as it is passed to the raw provider.
///
/// A handle crosses the adapter boundary as `*mut c_void` and reaches the
/// provider as its own opaque pointee. `as *mut _` bridges the two without
/// this crate ever naming GERC's projected struct: the target type is inferred
/// from the callee's declared parameter.
fn cast_argument(
    types: &AbiTypeTable,
    routine: &ImportedRoutine,
    parameter: &fol_abi::AbiParameter,
) -> String {
    // A slot FOL was never given. The null is typed by the provider's own
    // declaration at the call, which is the only place the pointee is named.
    if routine.pass_null.contains(&parameter.name) {
        return match types.get(parameter.type_id) {
            Some(AbiType::Pointer {
                mutability: fol_abi::AbiMutability::Const,
                ..
            }) => "core::ptr::null()".to_string(),
            // A nulled function pointer: GERC projects it as an `Option` of
            // the signature, and `None` is its null.
            Some(AbiType::Callback { .. }) => "None".to_string(),
            _ => "core::ptr::null_mut()".to_string(),
        };
    }
    let name = rust_param_name(&parameter.name);
    match types.get(parameter.type_id) {
        Some(AbiType::OpaqueHandle { .. }) => format!("{name} as *mut _"),
        // A handle consumed through its address: C frees it and nulls the
        // slot, so it gets the address of a copy that lives for the call.
        Some(AbiType::Pointer {
            target,
            ownership: fol_abi::AbiOwnership::Transferred,
            destructor: None,
            ..
        }) if matches!(types.get(*target), Some(AbiType::OpaqueHandle { .. })) => {
            format!("(&mut {{ {name} }} as *mut *mut core::ffi::c_void).cast()")
        }
        // A buffer's address, cast to the pointee the provider declared: a
        // `void *` buffer reaches FOL as bytes but GERC spells the parameter
        // `*mut c_void`, and the cast is an identity for a byte pointer.
        // A list of handle addresses: C adjusts `const T *list[]` to a
        // pointer to pointers, and its own spelling of the outer pointer's
        // constness decides the cast.
        Some(AbiType::BorrowedSlice { element, .. })
            if matches!(types.get(*element), Some(AbiType::OpaqueHandle { .. })) =>
        {
            format!("{name} as _")
        }
        Some(AbiType::BorrowedSlice { mutability, .. })
        | Some(AbiType::RawBytes { mutability })
        | Some(AbiType::RawSlice { mutability, .. })
        | Some(AbiType::CString { mutability }) => match mutability {
            fol_abi::AbiMutability::Const => format!("{name} as *const _"),
            fol_abi::AbiMutability::Mutable => format!("{name} as *mut _"),
        },
        Some(AbiType::OffsetPointer) => format!("{name} as usize as *const core::ffi::c_void"),
        Some(AbiType::CStringList { .. }) => format!("{name} as _"),
        // The address FOL handed over is an address of the provider's own
        // struct: FOL's twin is `repr(C)` and pinned to GERC's offsets field by
        // field at compile time. A `const` pointer parameter is that address;
        // a by-value one is a bitwise read through it.
        _ if record_behind(types, parameter.type_id).is_some() => {
            let (_, _, behind_pointer, _) =
                record_behind(types, parameter.type_id).expect("checked");
            if behind_pointer && routine.upcasts.contains(&parameter.name) {
                // A derived record whose fields begin with the base's: the
                // provider is handed the same address, typed as its base.
                format!("{name}.cast()")
            } else if behind_pointer {
                name
            } else {
                format!(
                    "{{ assert!(!{name}.is_null() && {name}.is_aligned(), \"fol interop fault: null or unaligned record argument '{name}'\"); unsafe {{ core::ptr::read({name}) }} }}"
                )
            }
        }
        // A context the provider declares as something other than `void *`:
        // the adapter carries it as `*mut c_void`, like every context, and
        // hands the provider the same address at its own pointee type. The
        // function pointer differs from the provider's spelling only in that
        // slot, and every object pointer has one ABI, so it is reinterpreted.
        _ if has_typed_context(types, routine) && is_context_parameter(routine, parameter) => {
            format!("{name} as _")
        }
        Some(AbiType::Callback { .. }) if has_typed_context(types, routine) => {
            format!("unsafe {{ core::mem::transmute::<_, Option<_>>({name}) }}")
        }
        // A callback and its context both already have the provider's own
        // spelling: the adapter declares the function pointer exactly as GERC
        // projected it, and `void *` projects to `*mut c_void` on both sides.
        _ => name,
    }
}

/// Whether the routine's callback context is a pointer to something other
/// than `void`.
fn has_typed_context(types: &AbiTypeTable, routine: &ImportedRoutine) -> bool {
    let Some(index) = routine.callback_context_index() else {
        return false;
    };
    !matches!(
        types.get(routine.parameters[index].type_id),
        Some(AbiType::Pointer { target, .. }) if matches!(types.get(*target), Some(AbiType::Void))
    )
}

fn is_context_parameter(routine: &ImportedRoutine, parameter: &fol_abi::AbiParameter) -> bool {
    routine
        .callback_context_index()
        .is_some_and(|index| routine.parameters[index].name == parameter.name)
}

/// A C parameter may be named for a Rust keyword; raw identifiers keep the
/// provider's own spelling rather than renaming its API.
fn rust_param_name(name: &str) -> String {
    fol_types::rust_ident::escape_rust_identifier(name)
}

/// One position inside a callback's signature.
///
/// A handle is `*mut c_void` everywhere else here, and the generated crate
/// converts values across that with `as_raw`. Inside a function pointer there
/// is no value to convert: the two signatures must be the *same Rust type* or
/// neither compiles. Both sides therefore spell the re-exported provider type.
fn callback_component(
    types: &AbiTypeTable,
    type_id: AbiTypeId,
    symbol: &str,
    no_std: bool,
) -> Result<String, AdapterError> {
    if let Some(AbiType::OpaqueHandle { name }) = types.get(type_id) {
        return Ok(format!("*mut {}", handle_pointee_alias(name)));
    }
    // Text inside the signature is the provider's own pointer; the copy the
    // closure receives is made in the trampoline, past this signature.
    if let Some(AbiType::CopiedString) = types.get(type_id) {
        return Ok("*const core::ffi::c_char".to_string());
    }
    if let Some(AbiType::CopiedStringList) = types.get(type_id) {
        return Ok("*mut *const core::ffi::c_char".to_string());
    }
    rust_scalar(types, type_id, symbol, no_std)
}

fn rust_scalar(
    types: &AbiTypeTable,
    type_id: AbiTypeId,
    symbol: &str,
    no_std: bool,
) -> Result<String, AdapterError> {
    let Some(abi_type) = types.get(type_id) else {
        return Err(AdapterError::UnknownType {
            symbol: symbol.to_string(),
        });
    };
    Ok(match abi_type {
        AbiType::Scalar(AbiScalar::Int(width)) => {
            let bits = width.bits().ok_or_else(|| AdapterError::UnsupportedType {
                symbol: symbol.to_string(),
                detail: "an architecture-sized integer".to_string(),
            })?;
            format!("{}{bits}", if width.is_signed() { "i" } else { "u" })
        }
        AbiType::Scalar(AbiScalar::Float(width)) => match width {
            fol_types::FloatWidth::F32 => "f32".to_string(),
            _ => "f64".to_string(),
        },
        AbiType::Scalar(AbiScalar::Bool) => "bool".to_string(),
        AbiType::Scalar(AbiScalar::Char) => "char".to_string(),
        AbiType::Void => "()".to_string(),
        // An opaque handle is the address and nothing else. It is spelled
        // `c_void` rather than the provider's own opaque struct because this
        // crate never names GERC's projected types: the raw call site casts
        // with `as *mut _`, which infers the pointee from the callee.
        AbiType::OpaqueHandle { .. } => "*mut core::ffi::c_void".to_string(),
        // A handle consumed through its address is still the handle to FOL.
        AbiType::Pointer {
            target,
            ownership: fol_abi::AbiOwnership::Transferred,
            destructor: None,
            ..
        } if matches!(types.get(*target), Some(AbiType::OpaqueHandle { .. })) => {
            "*mut core::ffi::c_void".to_string()
        }
        // A NUL-terminated string is an address and nothing else. The bytes it
        // points at are built by the call site, which owns them for exactly
        // the length of the call.
        AbiType::CString { mutability } => format!(
            "*{} core::ffi::c_char",
            match mutability {
                fol_abi::AbiMutability::Const => "const",
                fol_abi::AbiMutability::Mutable => "mut",
            }
        ),
        AbiType::CStringList { .. } => "*const *const core::ffi::c_char".to_string(),
        AbiType::RawBytes { mutability } => format!(
            "*{} u8",
            match mutability {
                fol_abi::AbiMutability::Const => "const",
                fol_abi::AbiMutability::Mutable => "mut",
            }
        ),
        AbiType::RawSlice {
            element,
            mutability,
        } => format!(
            "*{} {}",
            match mutability {
                fol_abi::AbiMutability::Const => "const",
                fol_abi::AbiMutability::Mutable => "mut",
            },
            rust_scalar(types, *element, symbol, no_std)?
        ),
        AbiType::OffsetPointer => "i64".to_string(),
        AbiType::CopiedSlice { element } => {
            if no_std {
                return Err(AdapterError::UnsupportedType {
                    symbol: symbol.to_string(),
                    detail: "copied slice requires std and is not supported on no_std targets"
                        .to_string(),
                });
            }
            format!(
                "std::vec::Vec<{}>",
                rust_scalar(types, *element, symbol, no_std)?
            )
        }
        // An address token: a record's private pointer or a function pointer
        // handed back. The adapter passes it through as the bare address it is.
        AbiType::Pointer {
            target, mutability, ..
        } if matches!(types.get(*target), Some(AbiType::Void)) => {
            format!(
                "*{} core::ffi::c_void",
                match mutability {
                    fol_abi::AbiMutability::Const => "const",
                    fol_abi::AbiMutability::Mutable => "mut",
                }
            )
        }
        // FOL's own string, not an address. This is the one place the adapter
        // hands back an owned value: the bytes are read and copied before the
        // call returns, so nothing FOL holds points into the provider.
        AbiType::CopiedString => {
            if no_std {
                return Err(AdapterError::UnsupportedType {
                    symbol: symbol.to_string(),
                    detail: "copied string requires std and is not supported on no_std targets"
                        .to_string(),
                });
            }
            "std::string::String".to_string()
        }
        AbiType::CopiedStringList => {
            if no_std {
                return Err(AdapterError::UnsupportedType {
                    symbol: symbol.to_string(),
                    detail:
                        "copied string list requires std and is not supported on no_std targets"
                            .to_string(),
                });
            }
            "std::vec::Vec<std::string::String>".to_string()
        }
        // Only the address: the length travels as its own parameter, which is
        // the shape C has and the reason the pairing had to be declared.
        AbiType::BorrowedSlice {
            element,
            mutability,
        } => format!(
            "*{} {}",
            match mutability {
                fol_abi::AbiMutability::Const => "const",
                fol_abi::AbiMutability::Mutable => "mut",
            },
            rust_scalar(types, *element, symbol, no_std)?
        ),
        // The provider's own struct, under the name this module re-exports it
        // as. A record crosses by address, so this is the pointee spelled
        // behind `*const` and `*mut` -- never a value the adapter builds.
        AbiType::Record { name, .. } => fol_abi::record_layout_alias(name),
        // Inline elements, the same `[T; N]` on both sides; only ever reached
        // as part of a record's spelling, since a record crosses by address.
        AbiType::Array { element, len } => {
            format!("[{}; {len}]", rust_scalar(types, *element, symbol, no_std)?)
        }
        // Rendered as GERC projects a C function pointer, with the context
        // restored at the front: the canonical shape puts it first, and the
        // stored `parameters` are what FOL sees, which is everything after it.
        AbiType::Callback {
            parameters,
            result,
            context,
            keeper_record,
        } => {
            // The context is restored where the provider hands it back, first
            // or last; `parameters` is what FOL sees, which is everything else.
            // A context-free provider takes exactly what FOL sees. A record
            // keeper's context is spelled as the provider's own record pointer,
            // so the function-pointer type is GERC's exactly.
            let mut components = parameters
                .iter()
                .map(|parameter| callback_component(types, *parameter, symbol, no_std))
                .collect::<Result<Vec<_>, _>>()?;
            let context_type = match keeper_record {
                Some(record) => format!("*mut {}", fol_abi::record_layout_alias(record)),
                None => "*mut core::ffi::c_void".to_string(),
            };
            match context {
                fol_abi::CallbackContextSlot::First => components.insert(0, context_type),
                fol_abi::CallbackContextSlot::Last => components.push(context_type),
                fol_abi::CallbackContextSlot::Absent => {}
            }
            let mut rendered = String::from("Option<unsafe extern \"C\" fn(");
            rendered.push_str(&components.join(", "));
            rendered.push(')');
            if !matches!(types.get(*result), Some(AbiType::Void)) {
                rendered.push_str(" -> ");
                rendered.push_str(&callback_component(types, *result, symbol, no_std)?);
            }
            rendered.push('>');
            rendered
        }
        other => {
            return Err(AdapterError::UnsupportedType {
                symbol: symbol.to_string(),
                detail: format!("a {} type", other.kind_name()),
            })
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterError {
    UnknownType { symbol: String },
    UnsupportedType { symbol: String, detail: String },
    UnresolvedOutParameter { symbol: String, parameter: String },
}

impl std::fmt::Display for AdapterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownType { symbol } => write!(
                f,
                "cannot generate an adapter for '{symbol}': it references a type the manifest \
                 does not define"
            ),
            Self::UnsupportedType { symbol, detail } => write!(
                f,
                "cannot generate an adapter for '{symbol}': it uses {detail}"
            ),
            Self::UnresolvedOutParameter { symbol, parameter } => write!(
                f,
                "cannot generate an adapter for '{symbol}': out-parameter '{parameter}' is not a \
                 writable pointer"
            ),
        }
    }
}

impl std::error::Error for AdapterError {}

#[cfg(test)]
mod tests {
    use super::*;
    use fol_abi::{
        AbiCallingConvention, AbiDirection, AbiEscape, AbiMutability, AbiNullability, AbiOwnership,
        AbiParameter, AbiSourceOrigin, ImportEffects,
    };

    fn scalar_interface() -> ImportedInterface {
        let mut types = AbiTypeTable::new();
        let i32_id = types.intern_int(fol_types::IntWidth::I32);
        let out_id = types.intern(AbiType::Pointer {
            target: i32_id,
            mutability: AbiMutability::Mutable,
            nullability: AbiNullability::NonNull,
            ownership: AbiOwnership::Borrowed,
            escape: AbiEscape::CallScoped,
            destructor: None,
        });

        ImportedInterface {
            alias: "c_math".to_string(),
            type_aliases: Default::default(),
            constants: Default::default(),
            target: fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu")
                .expect("certified target"),
            types,
            routines: vec![
                ImportedRoutine {
                    symbol: "c_math_add_one".to_string(),
                    fol_name: "add_one".to_string(),
                    convention: AbiCallingConvention::C,
                    parameters: vec![AbiParameter {
                        name: "value".to_string(),
                        type_id: i32_id,
                        direction: AbiDirection::In,
                    }],
                    result: i32_id,
                    error: ImportErrorConvention::Infallible,
                    effects: ImportEffects::default(),
                    handle: None,
                    callback: None,
                    buffers: Vec::new(),
                    strings: Default::default(),
                    string_lists: Default::default(),
                    loader: None,
                    nullable_result: false,
                    borrowed_array_length: None,
                    out_string: false,
                    handle_borrows: Default::default(),
                    pass_null: Default::default(),
                    owned_buffer: None,
                    owned_destroy: None,
                    context_setter_for: None,
                    result_is_function_pointer: false,
                    releases_kept: None,
                    field_read: None,
                    written: None,
                    upcasts: Default::default(),
                    callback_table: None,
                    origin: AbiSourceOrigin::default(),
                },
                ImportedRoutine {
                    symbol: "c_math_checked_div".to_string(),
                    fol_name: "checked_div".to_string(),
                    convention: AbiCallingConvention::C,
                    parameters: vec![
                        AbiParameter {
                            name: "lhs".to_string(),
                            type_id: i32_id,
                            direction: AbiDirection::In,
                        },
                        AbiParameter {
                            name: "result".to_string(),
                            type_id: out_id,
                            direction: AbiDirection::Out,
                        },
                    ],
                    result: i32_id,
                    error: ImportErrorConvention::Status {
                        success: vec![0],
                        failure: vec![1, 2],
                        out_parameter: "result".to_string(),
                    },
                    effects: ImportEffects::default(),
                    handle: None,
                    callback: None,
                    buffers: Vec::new(),
                    strings: Default::default(),
                    string_lists: Default::default(),
                    loader: None,
                    nullable_result: false,
                    borrowed_array_length: None,
                    out_string: false,
                    handle_borrows: Default::default(),
                    pass_null: Default::default(),
                    owned_buffer: None,
                    owned_destroy: None,
                    context_setter_for: None,
                    result_is_function_pointer: false,
                    releases_kept: None,
                    field_read: None,
                    written: None,
                    upcasts: Default::default(),
                    callback_table: None,
                    origin: AbiSourceOrigin::default(),
                },
            ],
        }
    }

    #[test]
    fn an_infallible_adapter_calls_the_raw_symbol_directly() {
        let rendered = render_adapter_module(&scalar_interface(), "fol_raw", &Default::default())
            .expect("adapters should render");

        assert!(
            rendered.contains("pub fn add_one(value: i32) -> i32"),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains("unsafe { fol_raw::c_math_add_one(value) }"),
            "got:\n{rendered}"
        );
    }

    #[test]
    fn a_status_adapter_owns_the_out_storage_and_checks_before_reading_it() {
        let rendered = render_adapter_module(&scalar_interface(), "fol_raw", &Default::default())
            .expect("adapters should render");

        // The caller's signature has no out-parameter.
        assert!(
            rendered.contains("pub fn checked_div(lhs: i32) -> Result<i32, i32>"),
            "got:\n{rendered}"
        );
        // The adapter declares the storage and passes a pointer to its own.
        assert!(
            rendered.contains("let mut __fol_out: i32 = Default::default();"),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains("fol_raw::c_math_checked_div(lhs, &mut __fol_out)"),
            "got:\n{rendered}"
        );
        // The out value is read only on an enumerated success code.
        assert!(rendered.contains("0 => Ok(__fol_out),"), "got:\n{rendered}");
        assert!(
            rendered.contains("other => Err(other),"),
            "got:\n{rendered}"
        );
    }

    #[test]
    fn an_unenumerated_status_is_a_failure_rather_than_a_success() {
        let rendered = render_adapter_module(&scalar_interface(), "fol_raw", &Default::default())
            .expect("adapters should render");

        // The catch-all arm must come last and must be the Err arm: treating an
        // unknown code as success would read uninitialized out storage.
        let ok_at = rendered.find("Ok(__fol_out)").expect("an Ok arm");
        let err_at = rendered.find("Err(other)").expect("an Err arm");
        assert!(ok_at < err_at, "the catch-all must be the failure arm");
    }

    #[test]
    fn every_unsafe_call_is_inside_an_adapter() {
        let rendered = render_adapter_module(&scalar_interface(), "fol_raw", &Default::default())
            .expect("adapters should render");

        // Two routines, two unsafe blocks, no others.
        assert_eq!(rendered.matches("unsafe {").count(), 2, "got:\n{rendered}");
    }

    #[test]
    fn the_adapter_crate_name_matches_the_interop_spelling() {
        // The backend emits `<crate>::cimp__<alias>::<fn>` at every foreign
        // call site, and this crate writes the file that has to define it. The
        // two names live in different crates because neither depends on the
        // other, so the agreement is asserted rather than assumed.
        assert_eq!(crate::anchor::H7_ANCHOR_CRATE_NAME, "fol_h7_anchor");
    }

    #[test]
    fn the_module_name_matches_what_the_backend_calls() {
        // The backend renders `cimp__<alias>::<fn>` at every foreign call site.
        // If either spelling moves, generated code stops resolving, so the two
        // are asserted equal here rather than left to agree by habit.
        assert_eq!(adapter_module_name("c_math"), "cimp__c_math");
        let rendered = render_adapter_module(&scalar_interface(), "fol_raw", &Default::default())
            .expect("adapters should render");
        assert!(
            rendered.contains("pub mod cimp__c_math {"),
            "got:\n{rendered}"
        );
    }

    #[test]
    fn a_c_parameter_named_for_a_rust_keyword_keeps_its_spelling() {
        let mut interface = scalar_interface();
        interface.routines[0].parameters[0].name = "type".to_string();
        let rendered = render_adapter_module(&interface, "fol_raw", &Default::default())
            .expect("adapters should render");

        assert!(
            rendered.contains("pub fn add_one(r#type: i32)"),
            "a provider's parameter name is not ours to rename; got:\n{rendered}"
        );
        assert!(rendered.contains("(r#type)"), "got:\n{rendered}");
    }

    /// Inside a callback a handle is the re-exported provider type, not
    /// `c_void`, and both crates derive that name the same way.
    ///
    /// Everywhere else a handle is an address the two sides cast between. In a
    /// function pointer there is nothing to cast: the adapter's parameter and
    /// the generated trampoline must be the *same* Rust type, or neither
    /// compiles. `fol_abi::handle_pointee_alias` is what keeps the two
    /// spellings from drifting, so this asserts the emitted text uses it.
    #[test]
    fn a_handle_inside_a_callback_uses_the_shared_provider_spelling() {
        let mut interface = scalar_interface();
        let handle = interface.types.intern(AbiType::OpaqueHandle {
            name: "Widget".to_string(),
        });
        let callback = interface.types.intern(AbiType::Callback {
            parameters: vec![handle],
            result: handle,
            context: fol_abi::CallbackContextSlot::Absent,
            keeper_record: None,
        });
        interface.routines[0].parameters[0].type_id = callback;

        let pointees =
            std::collections::BTreeMap::from([("Widget".to_string(), "Widget_9f2c".to_string())]);
        let rendered = render_adapter_module(&interface, "fol_raw", &pointees)
            .expect("a callback adapter should render");

        let shared = fol_abi::handle_pointee_alias("Widget");
        assert!(
            rendered.contains(&format!("pub use fol_raw::Widget_9f2c as {shared};")),
            "the provider's own type is re-exported once, got:\n{rendered}"
        );
        assert!(
            rendered.contains(&format!("fn(*mut {shared}) -> *mut {shared}")),
            "and the callback spells it on both sides, got:\n{rendered}"
        );
        assert!(
            !rendered.contains("fn(*mut core::ffi::c_void) -> *mut core::ffi::c_void"),
            "a handle in a callback must not fall back to c_void, got:\n{rendered}"
        );
    }

    /// A handle crosses as a bare address, cast at the raw call in both
    /// directions.
    ///
    /// The casts are the point: this crate must never name the opaque struct
    /// GERC projects for the provider's incomplete type. `as *mut _` on the way
    /// in infers the pointee from the callee, and `as *mut c_void` on the way
    /// out returns to the spelling the adapter declares.
    #[test]
    fn a_handle_crosses_as_an_address_and_is_cast_at_the_raw_call() {
        let mut interface = scalar_interface();
        let handle = interface.types.intern(AbiType::OpaqueHandle {
            name: "Widget".to_string(),
        });
        interface.routines[0].result = handle;
        interface.routines[0].parameters[0].type_id = handle;

        let rendered = render_adapter_module(&interface, "fol_raw", &Default::default())
            .expect("a handle adapter should render");
        assert!(
            rendered.contains("pub fn add_one(value: *mut core::ffi::c_void)"),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains(" -> *mut core::ffi::c_void"),
            "got:\n{rendered}"
        );
        assert!(rendered.contains("(value as *mut _)"), "got:\n{rendered}");
        assert!(
            rendered.contains("as *mut core::ffi::c_void }"),
            "the result casts back to the declared spelling; got:\n{rendered}"
        );
    }

    /// A shape with no handle role behind it is still refused by name.
    /// A record result is written into storage the call site owns.
    ///
    /// This lane used to assert the opposite -- that an aggregate result was
    /// refused rather than guessed at -- and then, for a while, that it
    /// crossed as a tuple of its fields. It crosses by address now: the
    /// adapter writes the provider's struct through a pointer the call site
    /// hands it, into FOL storage whose layout is pinned to the provider's.
    #[test]
    fn a_record_result_is_written_through_an_out_pointer() {
        let mut interface = scalar_interface();
        let scalar = interface
            .types
            .intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::I32)));
        let record = interface.types.intern(AbiType::Record {
            name: "Point".to_string(),
            fields: vec![
                fol_abi::AbiField {
                    name: "y".to_string(),
                    type_id: scalar,
                },
                fol_abi::AbiField {
                    name: "x".to_string(),
                    type_id: scalar,
                },
            ],
            align: None,
        });
        interface.routines[0].result = record;

        let rendered = render_adapter_module(&interface, "fol_raw", &Default::default())
            .expect("a record result renders");
        // The provider's type is re-exported once, for the layout assertion.
        assert!(
            rendered.contains("pub use fol_raw::Point as __fol_record__Point;"),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains("pub fn add_one(value: i32, __fol_out: *mut __fol_record__Point)"),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains("!__fol_out.is_null() && __fol_out.is_aligned()"),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains("core::ptr::write(__fol_out, fol_raw::c_math_add_one(value))"),
            "got:\n{rendered}"
        );
        // Dereferencing a raw pointer argument is exactly what the module's
        // denial exists to catch, so the lift has to be on this function.
        assert!(
            rendered.contains(
                "#[allow(clippy::not_unsafe_ptr_arg_deref)]\n    #[inline]\n    pub fn add_one("
            ),
            "got:\n{rendered}"
        );
    }

    #[test]
    fn borrowed_array_and_owned_buffer_validate_signed_lengths_and_alignment() {
        let mut interface = scalar_interface();
        let i32_id = interface.types.intern_int(fol_types::IntWidth::I32);
        let len_ptr = interface.types.intern(AbiType::Pointer {
            target: i32_id,
            mutability: AbiMutability::Mutable,
            nullability: AbiNullability::NonNull,
            ownership: AbiOwnership::Borrowed,
            escape: AbiEscape::CallScoped,
            destructor: None,
        });
        let copied_slice = interface
            .types
            .intern(AbiType::CopiedSlice { element: i32_id });
        let buf_ptr = interface.types.intern(AbiType::Pointer {
            target: i32_id,
            mutability: AbiMutability::Mutable,
            nullability: AbiNullability::Nullable,
            ownership: AbiOwnership::Transferred,
            escape: AbiEscape::CallScoped,
            destructor: Some("c_free_buf".to_string()),
        });
        let void_id = interface.types.intern(AbiType::Void);

        let mut borrowed = interface.routines[0].clone();
        borrowed.symbol = "c_borrowed_items".to_string();
        borrowed.fol_name = "borrowed_items".to_string();
        borrowed.parameters = vec![AbiParameter {
            name: "len".to_string(),
            type_id: len_ptr,
            direction: AbiDirection::Out,
        }];
        borrowed.result = copied_slice;
        borrowed.borrowed_array_length = Some("len".to_string());

        let mut producer = interface.routines[0].clone();
        producer.symbol = "c_make_buf".to_string();
        producer.fol_name = "make_buf".to_string();
        producer.parameters = vec![
            AbiParameter {
                name: "len".to_string(),
                type_id: len_ptr,
                direction: AbiDirection::Out,
            },
            AbiParameter {
                name: "cap".to_string(),
                type_id: len_ptr,
                direction: AbiDirection::Out,
            },
        ];
        producer.result = buf_ptr;
        producer.owned_buffer = Some(fol_abi::OwnedBufferUse {
            domain: "Buf".to_string(),
            role: fol_abi::BufferRole::Produces,
            length: "len".to_string(),
            capacity: Some("cap".to_string()),
        });
        producer.owned_destroy = Some("c_free_buf".to_string());

        let mut destroy = interface.routines[0].clone();
        destroy.symbol = "c_free_buf".to_string();
        destroy.fol_name = "free_buf".to_string();
        destroy.parameters = vec![
            AbiParameter {
                name: "ptr".to_string(),
                type_id: buf_ptr,
                direction: AbiDirection::In,
            },
            AbiParameter {
                name: "len".to_string(),
                type_id: i32_id,
                direction: AbiDirection::In,
            },
        ];
        destroy.result = void_id;
        destroy.owned_buffer = Some(fol_abi::OwnedBufferUse {
            domain: "Buf".to_string(),
            role: fol_abi::BufferRole::Consumes,
            length: "len".to_string(),
            capacity: None,
        });

        interface.routines = vec![borrowed, producer, destroy];
        let rendered = render_adapter_module(&interface, "fol_raw", &Default::default())
            .expect("buffer adapters should render");

        assert!(
            rendered.contains("usize::try_from(len)"),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains("usize::try_from(cap)"),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains("__fol_typed.is_aligned()"),
            "got:\n{rendered}"
        );
        assert!(rendered.contains("isize::MAX as usize"), "got:\n{rendered}");
        assert!(
            !rendered.contains("len as usize"),
            "signed len must not cast directly with `as usize`; got:\n{rendered}"
        );
    }

    #[test]
    fn field_read_and_by_value_record_check_null_and_alignment() {
        let mut interface = scalar_interface();
        let i32_id = interface.types.intern_int(fol_types::IntWidth::I32);
        let handle_id = interface.types.intern(AbiType::OpaqueHandle {
            name: "Node".to_string(),
        });
        let record_id = interface.types.intern(AbiType::Record {
            name: "Pair".to_string(),
            fields: vec![fol_abi::AbiField {
                name: "x".to_string(),
                type_id: i32_id,
            }],
            align: None,
        });

        let mut getter = interface.routines[0].clone();
        getter.symbol = "node_val".to_string();
        getter.fol_name = "node_val".to_string();
        getter.parameters = vec![AbiParameter {
            name: "handle".to_string(),
            type_id: handle_id,
            direction: AbiDirection::In,
        }];
        getter.result = i32_id;
        getter.handle = Some(fol_abi::HandleUse {
            domain: "Node".to_string(),
            role: fol_abi::HandleRole::Borrows,
        });
        getter.field_read = Some(fol_abi::FieldRead {
            field: "val".to_string(),
            by_address: false,
            kind: fol_abi::FieldReadKind::ScalarOrHandle,
        });

        let mut take_rec = interface.routines[0].clone();
        take_rec.symbol = "c_take_pair".to_string();
        take_rec.fol_name = "take_pair".to_string();
        take_rec.parameters = vec![AbiParameter {
            name: "pair".to_string(),
            type_id: record_id,
            direction: AbiDirection::In,
        }];
        take_rec.result = i32_id;

        interface.routines = vec![getter, take_rec];
        let rendered = render_adapter_module(&interface, "fol_raw", &Default::default())
            .expect("field read and record adapters should render");

        assert!(
            rendered.contains("!__fol_handle.is_null() && __fol_handle.is_aligned()"),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains("!pair.is_null() && pair.is_aligned()"),
            "got:\n{rendered}"
        );
    }

    #[test]
    fn loader_and_dynamic_resolvers_use_size_assert_typed_oncelock_and_reopenable_mutex() {
        let mut interface = scalar_interface();
        interface.routines.truncate(1);
        interface.routines[0].loader = Some("get_proc".to_string());
        crate::interface::attach_dynamic_loader_routines(&mut interface);

        let mut raw_sigs = crate::interface::RawFnSignatures::new();
        raw_sigs.insert(
            "c_math_add_one".to_string(),
            "unsafe extern \"C\" fn(i32) -> i32".to_string(),
        );
        let rendered = render_adapter_module_with_dispatch(
            &interface,
            "fol_raw",
            &Default::default(),
            &raw_sigs,
            &AdapterDispatch::Dynamic {
                default_soname: "libmath.so".to_string(),
            },
        )
        .expect("dynamic loader adapter should render");

        assert!(
            rendered.contains(
                "const { assert!(core::mem::size_of::<T>() == core::mem::size_of::<usize>()); }"
            ),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains(
                "static __SLOT: std::sync::RwLock<Option<(u64, unsafe extern \"C\" fn(i32) -> i32)>>"
            ),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains(
                "static __FOL_DL_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);"
            ),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains(
                "static __FOL_DL_HANDLE: std::sync::Mutex<Option<(std::string::String, usize)>>"
            ),
            "got:\n{rendered}"
        );
        assert!(
            rendered.contains("if loaded_path == path"),
            "load must reopen when a different path is requested; got:\n{rendered}"
        );
    }

    #[test]
    fn non_kept_callback_table_returning_handle_emits_return_cast() {
        let mut interface = scalar_interface();
        let handle = interface.types.intern(AbiType::OpaqueHandle {
            name: "Ctx".to_string(),
        });
        let void_id = interface.types.intern(AbiType::Void);
        let cb = interface.types.intern(AbiType::Callback {
            parameters: Vec::new(),
            result: void_id,
            context: fol_abi::CallbackContextSlot::Absent,
            keeper_record: None,
        });
        interface.routines.truncate(1);
        interface.routines[0].parameters = vec![AbiParameter {
            name: "on_step".to_string(),
            type_id: cb,
            direction: AbiDirection::In,
        }];
        interface.routines[0].result = handle;
        interface.routines[0].callback_table = Some(fol_abi::CallbackTable {
            parameter: "ops".to_string(),
            record: "StepOps".to_string(),
            fields: vec![fol_abi::CallbackTableField {
                field: "step".to_string(),
                type_id: cb,
                callback: Some("on_step".to_string()),
            }],
        });

        let rendered = render_adapter_module(&interface, "fol_raw", &Default::default())
            .expect("callback table adapter should render");
        assert!(
            rendered.contains("as *mut core::ffi::c_void }"),
            "non-kept callback table returning handle must emit return_cast; got:\n{rendered}"
        );
    }

    #[test]
    fn cortex_m_no_std_adapter_emits_no_std_paths_and_rejects_std_features() {
        let mut interface = scalar_interface();
        interface.target = fol_types::ResolvedTarget::resolve(crate::CORTEX_M_STATIC_IMPORT_TARGET)
            .expect("cortex-m target");

        let rendered = render_adapter_module(&interface, "fol_raw", &Default::default())
            .expect("scalar cortex-m adapter should render");
        assert!(
            !rendered.contains("std::"),
            "no_std cortex-m adapter must contain zero std:: paths; got:\n{rendered}"
        );

        let copied_str = interface.types.intern(AbiType::CopiedString);
        interface.routines[0].result = copied_str;
        let err = render_adapter_module(&interface, "fol_raw", &Default::default()).unwrap_err();
        assert!(
            matches!(err, AdapterError::UnsupportedType { .. }),
            "expected no_std rejection, got: {err}"
        );
    }

    #[test]
    fn generated_adapters_reject_negative_lengths_null_handles_and_bad_dynamic_load_at_runtime() {
        let mut interface = scalar_interface();
        let i32_id = interface.types.intern_int(fol_types::IntWidth::I32);
        let len_ptr = interface.types.intern(AbiType::Pointer {
            target: i32_id,
            mutability: AbiMutability::Mutable,
            nullability: AbiNullability::NonNull,
            ownership: AbiOwnership::Borrowed,
            escape: AbiEscape::CallScoped,
            destructor: None,
        });
        let copied_slice = interface
            .types
            .intern(AbiType::CopiedSlice { element: i32_id });
        let buf_ptr = interface.types.intern(AbiType::Pointer {
            target: i32_id,
            mutability: AbiMutability::Mutable,
            nullability: AbiNullability::Nullable,
            ownership: AbiOwnership::Transferred,
            escape: AbiEscape::CallScoped,
            destructor: Some("c_free_buf".to_string()),
        });
        let void_id = interface.types.intern(AbiType::Void);
        let handle_id = interface.types.intern(AbiType::OpaqueHandle {
            name: "Node".to_string(),
        });

        let mut borrowed = interface.routines[0].clone();
        borrowed.symbol = "c_borrowed_items".to_string();
        borrowed.fol_name = "borrowed_items".to_string();
        borrowed.parameters = vec![AbiParameter {
            name: "len".to_string(),
            type_id: len_ptr,
            direction: AbiDirection::Out,
        }];
        borrowed.result = copied_slice;
        borrowed.borrowed_array_length = Some("len".to_string());

        let mut producer = interface.routines[0].clone();
        producer.symbol = "c_make_buf".to_string();
        producer.fol_name = "make_buf".to_string();
        producer.parameters = vec![AbiParameter {
            name: "len".to_string(),
            type_id: len_ptr,
            direction: AbiDirection::Out,
        }];
        producer.result = buf_ptr;
        producer.owned_buffer = Some(fol_abi::OwnedBufferUse {
            domain: "Buf".to_string(),
            role: fol_abi::BufferRole::Produces,
            length: "len".to_string(),
            capacity: None,
        });
        producer.owned_destroy = Some("c_free_buf".to_string());

        let mut destroy = interface.routines[0].clone();
        destroy.symbol = "c_free_buf".to_string();
        destroy.fol_name = "free_buf".to_string();
        destroy.parameters = vec![
            AbiParameter {
                name: "ptr".to_string(),
                type_id: buf_ptr,
                direction: AbiDirection::In,
            },
            AbiParameter {
                name: "len".to_string(),
                type_id: i32_id,
                direction: AbiDirection::In,
            },
        ];
        destroy.result = void_id;
        destroy.owned_buffer = Some(fol_abi::OwnedBufferUse {
            domain: "Buf".to_string(),
            role: fol_abi::BufferRole::Consumes,
            length: "len".to_string(),
            capacity: None,
        });

        let mut getter = interface.routines[0].clone();
        getter.symbol = "node_val".to_string();
        getter.fol_name = "node_val".to_string();
        getter.parameters = vec![AbiParameter {
            name: "handle".to_string(),
            type_id: handle_id,
            direction: AbiDirection::In,
        }];
        getter.result = i32_id;
        getter.handle = Some(fol_abi::HandleUse {
            domain: "Node".to_string(),
            role: fol_abi::HandleRole::Borrows,
        });
        getter.field_read = Some(fol_abi::FieldRead {
            field: "val".to_string(),
            by_address: false,
            kind: fol_abi::FieldReadKind::ScalarOrHandle,
        });

        interface.routines = vec![borrowed, producer, destroy, getter];
        let pointees = std::collections::BTreeMap::from([("Node".to_string(), "Node".to_string())]);
        let linked_adapter =
            render_adapter_module(&interface, "crate::fol_raw", &pointees).unwrap();

        let mut dyn_interface = scalar_interface();
        dyn_interface.alias = "c_dyn".to_string();
        dyn_interface.routines.clear();
        crate::interface::attach_dynamic_loader_routines(&mut dyn_interface);
        let dyn_adapter = render_adapter_module_with_dispatch(
            &dyn_interface,
            "crate::fol_raw",
            &Default::default(),
            &Default::default(),
            &AdapterDispatch::Dynamic {
                default_soname: "libc.so.6".to_string(),
            },
        )
        .unwrap();

        let fixture = fol_testkit::TempFixture::new("fol_adapter_runtime_checks");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let src = fixture.path().join("driver.rs");
        let bin = fixture.path().join("driver");
        let program = format!(
            "pub mod fol_raw {{\n\
             \x20   use std::sync::atomic::{{AtomicBool, Ordering}};\n\
             \x20   pub static FREED: AtomicBool = AtomicBool::new(false);\n\
             \x20   #[repr(C)]\n\
             \x20   pub struct Node {{ pub val: i32 }}\n\
             \x20   static ELEM: i32 = 7;\n\
             \x20   pub unsafe fn c_borrowed_items(len: *mut i32) -> *const i32 {{\n\
             \x20       unsafe {{ *len = -1; }}\n\
             \x20       &ELEM as *const i32\n\
             \x20   }}\n\
             \x20   pub unsafe fn c_make_buf(len: *mut i32) -> *mut i32 {{\n\
             \x20       unsafe {{ *len = -1; }}\n\
             \x20       &ELEM as *const i32 as *mut i32\n\
             \x20   }}\n\
             \x20   pub unsafe fn c_free_buf(_ptr: *mut i32, _len: i32) {{\n\
             \x20       FREED.store(true, Ordering::SeqCst);\n\
             \x20   }}\n\
             }}\n\
             {linked_adapter}\n\
             {dyn_adapter}\n\
             fn main() {{\n\
             \x20   assert!(std::panic::catch_unwind(|| cimp__c_math::borrowed_items()).is_err());\n\
             \x20   assert!(std::panic::catch_unwind(|| cimp__c_math::make_buf()).is_err());\n\
             \x20   assert!(fol_raw::FREED.load(std::sync::atomic::Ordering::SeqCst));\n\
             \x20   assert!(std::panic::catch_unwind(|| cimp__c_math::node_val(core::ptr::null_mut())).is_err());\n\
             \x20   let _ = cimp__c_dyn::available();\n\
             \x20   let bad = std::ffi::CString::new(\"/nonexistent/libfol_missing.so\").unwrap();\n\
             \x20   assert!(!cimp__c_dyn::load(bad.as_ptr()));\n\
             }}\n"
        );
        std::fs::write(&src, program).unwrap();

        let compile = std::process::Command::new("rustc")
            .args(["--edition", "2021"])
            .arg(&src)
            .arg("-o")
            .arg(&bin)
            .output()
            .expect("rustc should execute");
        assert!(
            compile.status.success(),
            "generated adapter failed rustc:\n{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let run = std::process::Command::new(&bin)
            .output()
            .expect("driver should execute");
        assert!(
            run.status.success(),
            "runtime check failed:\n{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }

    #[test]
    fn owned_buffer_validates_cap_before_len_and_dynamic_load_invalidates_symbol_cache() {
        let mut cap_iface = scalar_interface();
        let i32_id = cap_iface.types.intern_int(fol_types::IntWidth::I32);
        let out_i32 = cap_iface.types.intern(AbiType::Pointer {
            target: i32_id,
            mutability: AbiMutability::Mutable,
            nullability: AbiNullability::NonNull,
            ownership: AbiOwnership::Borrowed,
            escape: AbiEscape::CallScoped,
            destructor: None,
        });
        let buf_ptr = cap_iface.types.intern(AbiType::Pointer {
            target: i32_id,
            mutability: AbiMutability::Mutable,
            nullability: AbiNullability::Nullable,
            ownership: AbiOwnership::Transferred,
            escape: AbiEscape::CallScoped,
            destructor: Some("c_free_cap_buf".to_string()),
        });
        let void_id = cap_iface.types.intern(AbiType::Void);

        let mut producer = cap_iface.routines[0].clone();
        producer.symbol = "c_make_cap_buf".to_string();
        producer.fol_name = "make_cap_buf".to_string();
        producer.parameters = vec![
            AbiParameter {
                name: "len".to_string(),
                type_id: out_i32,
                direction: AbiDirection::Out,
            },
            AbiParameter {
                name: "cap".to_string(),
                type_id: out_i32,
                direction: AbiDirection::Out,
            },
        ];
        producer.result = buf_ptr;
        producer.owned_buffer = Some(fol_abi::OwnedBufferUse {
            domain: "CapBuf".to_string(),
            role: fol_abi::BufferRole::Produces,
            length: "len".to_string(),
            capacity: Some("cap".to_string()),
        });
        producer.owned_destroy = Some("c_free_cap_buf".to_string());

        let mut destroy = cap_iface.routines[0].clone();
        destroy.symbol = "c_free_cap_buf".to_string();
        destroy.fol_name = "free_cap_buf".to_string();
        destroy.parameters = vec![
            AbiParameter {
                name: "ptr".to_string(),
                type_id: buf_ptr,
                direction: AbiDirection::In,
            },
            AbiParameter {
                name: "cap".to_string(),
                type_id: i32_id,
                direction: AbiDirection::In,
            },
        ];
        destroy.result = void_id;
        destroy.owned_buffer = Some(fol_abi::OwnedBufferUse {
            domain: "CapBuf".to_string(),
            role: fol_abi::BufferRole::Consumes,
            length: "cap".to_string(),
            capacity: None,
        });

        cap_iface.routines = vec![producer, destroy];
        let cap_adapter =
            render_adapter_module(&cap_iface, "crate::fol_raw", &Default::default()).unwrap();

        let mut dyn_iface = scalar_interface();
        dyn_iface.alias = "c_swap".to_string();
        dyn_iface.routines.truncate(1);
        dyn_iface.routines[0].symbol = "c_version".to_string();
        dyn_iface.routines[0].fol_name = "version".to_string();
        dyn_iface.routines[0].parameters.clear();
        crate::interface::attach_dynamic_loader_routines(&mut dyn_iface);
        let mut raw_sigs = crate::interface::RawFnSignatures::new();
        raw_sigs.insert(
            "c_version".to_string(),
            "unsafe extern \"C\" fn() -> i32".to_string(),
        );
        let dyn_adapter = render_adapter_module_with_dispatch(
            &dyn_iface,
            "crate::fol_raw",
            &Default::default(),
            &raw_sigs,
            &AdapterDispatch::Dynamic {
                default_soname: "libmissing_default.so".to_string(),
            },
        )
        .unwrap();

        let fixture = fol_testkit::TempFixture::new("fol_adapter_cap_and_reload");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let v1_rs = fixture.path().join("v1.rs");
        let v2_rs = fixture.path().join("v2.rs");
        let v1_so = fixture.path().join("libv1.so");
        let v2_so = fixture.path().join("libv2.so");
        std::fs::write(
            &v1_rs,
            "#[no_mangle] pub extern \"C\" fn c_version() -> i32 { 11 }\n",
        )
        .unwrap();
        std::fs::write(
            &v2_rs,
            "#[no_mangle] pub extern \"C\" fn c_version() -> i32 { 22 }\n",
        )
        .unwrap();
        for (src, out) in [(&v1_rs, &v1_so), (&v2_rs, &v2_so)] {
            let status = std::process::Command::new("rustc")
                .args(["--edition", "2021", "--crate-type", "cdylib"])
                .arg(src)
                .arg("-o")
                .arg(out)
                .status()
                .expect("rustc should build cdylib");
            assert!(
                status.success(),
                "cdylib build failed for {}",
                src.display()
            );
        }

        let driver_rs = fixture.path().join("driver.rs");
        let driver_bin = fixture.path().join("driver");
        let program = format!(
            "pub mod fol_raw {{\n\
             \x20   use std::sync::atomic::{{AtomicI32, Ordering}};\n\
             \x20   pub static FREED_CAP: AtomicI32 = AtomicI32::new(-99);\n\
             \x20   static ELEM: i32 = 1;\n\
             \x20   pub unsafe fn c_make_cap_buf(len: *mut i32, cap: *mut i32) -> *mut i32 {{\n\
             \x20       unsafe {{ *len = -1; *cap = -1; }}\n\
             \x20       &ELEM as *const i32 as *mut i32\n\
             \x20   }}\n\
             \x20   pub unsafe fn c_free_cap_buf(_ptr: *mut i32, cap: i32) {{\n\
             \x20       FREED_CAP.store(cap, Ordering::SeqCst);\n\
             \x20   }}\n\
             }}\n\
             {cap_adapter}\n\
             {dyn_adapter}\n\
             fn main() {{\n\
             \x20   assert!(std::panic::catch_unwind(|| cimp__c_math::make_cap_buf()).is_err());\n\
             \x20   assert_eq!(fol_raw::FREED_CAP.load(std::sync::atomic::Ordering::SeqCst), 0);\n\
             \x20   let v1 = std::ffi::CString::new({v1_path:?}).unwrap();\n\
             \x20   let v2 = std::ffi::CString::new({v2_path:?}).unwrap();\n\
             \x20   assert!(cimp__c_swap::load(v1.as_ptr()));\n\
             \x20   assert_eq!(cimp__c_swap::version(), 11);\n\
             \x20   assert!(cimp__c_swap::load(v2.as_ptr()));\n\
             \x20   assert_eq!(cimp__c_swap::version(), 22);\n\
             }}\n",
            v1_path = v1_so.to_string_lossy(),
            v2_path = v2_so.to_string_lossy(),
        );
        std::fs::write(&driver_rs, program).unwrap();

        let compile = std::process::Command::new("rustc")
            .args(["--edition", "2021"])
            .arg(&driver_rs)
            .arg("-o")
            .arg(&driver_bin)
            .output()
            .expect("rustc should compile driver");
        assert!(
            compile.status.success(),
            "driver failed rustc:\n{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let run = std::process::Command::new(&driver_bin)
            .output()
            .expect("driver should run");
        assert!(
            run.status.success(),
            "driver failed at runtime:\n{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
}
