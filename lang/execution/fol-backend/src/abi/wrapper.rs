//! Generated `extern "C"` wrappers.
//!
//! Every exported routine gets a public wrapper with the exact allowlisted
//! symbol, and the FOL routine it calls stays private and ID-mangled. The
//! wrapper owns four things the FOL routine does not: the uniform status
//! return, validation of inbound scalar bit patterns, panic containment, and
//! the out-parameter initialization rules.

use fol_abi::{
    AbiDirection, AbiErrorContract, AbiScalar, AbiType, AbiTypeId, AbiTypeTable, ForeignRoutine,
};

/// The Rust spelling of an ABI type, for a generated wrapper signature.
///
/// These are the C representation types, not FOL's runtime types: a wrapper
/// takes `u8` for a boolean because that is what crosses, and converts.
pub fn rust_repr(table: &AbiTypeTable, id: AbiTypeId) -> String {
    match table.get(id) {
        Some(AbiType::Scalar(AbiScalar::Int(width))) => width.rust_primitive().to_string(),
        Some(AbiType::Scalar(AbiScalar::Float(width))) => width.rust_primitive().to_string(),
        Some(AbiType::Scalar(AbiScalar::Bool)) => "u8".to_string(),
        Some(AbiType::Scalar(AbiScalar::Char)) => "u32".to_string(),
        Some(AbiType::Void) => "()".to_string(),
        Some(AbiType::Record { name, .. }) | Some(AbiType::Entry { name, .. }) => {
            c_repr_struct_name(name)
        }
        Some(AbiType::BorrowedString) => STR_VIEW_STRUCT.to_string(),
        // C holds it as an address and nothing else, so the wrapper's ABI
        // spelling is an address and nothing else. What it points at is FOL's
        // own value, boxed by the producing wrapper.
        Some(AbiType::OpaqueHandle { .. }) => "*mut core::ffi::c_void".to_string(),
        _ => "()".to_string(),
    }
}

/// The `repr(C)` twin of `fol_str_view_t`.
pub const STR_VIEW_STRUCT: &str = "FolAbiStrView";

/// The definition of the borrowed-string view, emitted once per surface.
fn render_str_view_struct() -> String {
    format!(
        "/// The C representation of borrowed UTF-8 text.\n\
         ///\n\
         /// The caller owns the bytes for the duration of the call. Nothing here\n\
         /// keeps the pointer: each wrapper validates it and copies into FOL's own\n\
         /// owning string before doing anything else.\n\
         #[repr(C)]\n#[derive(Clone, Copy)]\npub struct {STR_VIEW_STRUCT} {{\n    \
         pub ptr: *const u8,\n    pub len: usize,\n}}\n\n"
    )
}

/// The generated `#[repr(C)]` struct standing for one exported record.
///
/// A record crosses as a C struct, so the wrapper cannot take FOL's internal
/// record type: that one is `#[repr(Rust)]` and its layout is not guaranteed.
/// The wrapper takes this instead and converts field by field.
pub fn c_repr_struct_name(record: &str) -> String {
    format!("FolAbi{record}")
}

/// Render the `#[repr(C)]` definitions for every record in the surface.
///
/// Fields are emitted in the ABI table's order, which is the FOL declaration
/// order, because that is what decides every offset.
pub fn render_record_structs(table: &AbiTypeTable) -> String {
    let mut out = String::new();
    if table
        .iter()
        .any(|(_, ty)| matches!(ty, AbiType::BorrowedString))
    {
        out.push_str(&render_str_view_struct());
    }
    for (_, ty) in table.iter() {
        if let AbiType::Entry {
            name,
            tag,
            variants,
        } = ty
        {
            out.push_str(&render_entry_struct(table, name, *tag, variants));
            continue;
        }
        let AbiType::Record { name, fields, .. } = ty else {
            continue;
        };
        out.push_str(&format!(
            "/// The C representation of FOL's `{name}`.\n\
             ///\n\
             /// `repr(C)` because the field order and padding below are the ABI;\n\
             /// FOL's own record type is `repr(Rust)` and may be laid out any way.\n\
             #[repr(C)]\n#[derive(Clone, Copy)]\npub struct {} {{\n",
            c_repr_struct_name(name)
        ));
        for field in fields {
            out.push_str(&format!(
                "    pub {}: {},\n",
                crate::mangle::escape_rust_field_ident(&field.name),
                rust_repr(table, field.type_id)
            ));
        }
        out.push_str("}\n\n");
    }
    out
}

/// The union member holding one entry's payloads.
fn c_repr_union_name(entry: &str) -> String {
    format!("FolAbi{entry}Payload")
}

/// Render the `#[repr(C)]` twin of one entry: a tag beside a payload union.
///
/// The union is `repr(C)` and its members are `Copy`, so no Rust drop glue is
/// involved. Reading the wrong member is what the tag exists to prevent, and
/// the wrapper checks the tag before reading anything.
fn render_entry_struct(
    table: &AbiTypeTable,
    name: &str,
    tag: fol_types::IntWidth,
    variants: &[fol_abi::AbiVariant],
) -> String {
    let struct_name = c_repr_struct_name(name);
    let union_name = c_repr_union_name(name);
    let tag_rust = tag.rust_primitive();
    let payloads: Vec<&fol_abi::AbiVariant> = variants
        .iter()
        .filter(|variant| variant.payload.is_some())
        .collect();

    let mut out = String::new();
    if payloads.is_empty() {
        out.push_str(&format!(
            "/// The C representation of FOL's `{name}`. Every variant is tag-only.\n\
             #[repr(C)]\n#[derive(Clone, Copy)]\npub struct {struct_name} {{\n    pub tag: {tag_rust},\n}}\n\n"
        ));
        return out;
    }

    out.push_str(&format!(
        "/// Payloads of FOL's `{name}`. Only the member the tag names is live.\n\
         #[repr(C)]\n#[derive(Clone, Copy)]\npub union {union_name} {{\n"
    ));
    for variant in &payloads {
        let payload = variant.payload.expect("filtered to payload variants");
        out.push_str(&format!(
            "    pub {}: {},\n",
            crate::mangle::escape_rust_field_ident(&variant.name),
            rust_repr(table, payload)
        ));
    }
    out.push_str("}\n\n");

    out.push_str(&format!(
        "/// The C representation of FOL's `{name}`.\n\
         #[repr(C)]\n#[derive(Clone, Copy)]\npub struct {struct_name} {{\n    \
         pub tag: {tag_rust},\n    pub payload: {union_name},\n}}\n\n"
    ));
    out
}

/// Wrap a C function pointer as the FOL closure the routine expects.
///
/// The closure captures the pointer and the context and calls straight through,
/// so FOL invokes C exactly as it would invoke any other routine value. It is
/// valid only for the duration of this call, which is the same contract the
/// import direction states -- and here FOL is the one honouring it, because
/// nothing keeps the closure past the call.
///
/// A null pointer is refused before anything captures it: calling through one
/// is undefined, and a caller passing null is making a mistake C cannot stop.
fn fol_rust_type(
    table: &AbiTypeTable,
    id: AbiTypeId,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    match table.get(id) {
        Some(AbiType::Scalar(AbiScalar::Int(width))) => width.rust_primitive().to_string(),
        Some(AbiType::Scalar(AbiScalar::Float(width))) => width.rust_primitive().to_string(),
        Some(AbiType::Scalar(AbiScalar::Bool)) => "bool".to_string(),
        Some(AbiType::Scalar(AbiScalar::Char)) => "char".to_string(),
        Some(AbiType::Void) => "()".to_string(),
        Some(AbiType::BorrowedString) => "rt_model::FolStr".to_string(),
        Some(AbiType::Record { name, .. })
        | Some(AbiType::Entry { name, .. })
        | Some(AbiType::OpaqueHandle { name }) => record_paths
            .get(name)
            .cloned()
            .unwrap_or_else(|| c_repr_struct_name(name)),
        _ => "()".to_string(),
    }
}

fn contains_opaque_handle(
    table: &AbiTypeTable,
    id: AbiTypeId,
    visited: &mut std::collections::BTreeSet<AbiTypeId>,
) -> bool {
    if !visited.insert(id) {
        return false;
    }
    match table.get(id) {
        Some(AbiType::OpaqueHandle { .. }) => true,
        Some(AbiType::Record { fields, .. }) => fields
            .iter()
            .any(|field| contains_opaque_handle(table, field.type_id, visited)),
        Some(AbiType::Entry { variants, .. }) => variants.iter().any(|variant| {
            variant
                .payload
                .is_some_and(|payload| contains_opaque_handle(table, payload, visited))
        }),
        _ => false,
    }
}

fn callback_param_outbound(
    table: &AbiTypeTable,
    id: AbiTypeId,
    expr: &str,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    callback_param_outbound_inner(table, id, expr, record_paths, false)
}

fn callback_param_outbound_inner(
    table: &AbiTypeTable,
    id: AbiTypeId,
    expr: &str,
    record_paths: &std::collections::BTreeMap<String, String>,
    by_ref: bool,
) -> String {
    match table.get(id) {
        Some(AbiType::BorrowedString) => format!(
            "{STR_VIEW_STRUCT} {{ ptr: {expr}.as_str().as_ptr(), len: {expr}.as_str().len() }}"
        ),
        Some(AbiType::OpaqueHandle { name }) => format!(
            "match {}.adopt({expr}) {{\n                \
             Some(__fol_token) => __fol_token,\n                \
             None => panic!(\"failed to adopt opaque handle '{name}'\"),\n            }}",
            handle_registry_name(name)
        ),
        Some(AbiType::Entry { name, variants, .. }) => {
            let Some(path) = record_paths.get(name) else {
                return if by_ref {
                    format!("*{expr}")
                } else {
                    expr.to_string()
                };
            };
            let struct_name = c_repr_struct_name(name);
            let union_name = c_repr_union_name(name);
            let has_payload = variants.iter().any(|variant| variant.payload.is_some());
            let borrow = by_ref
                || !contains_opaque_handle(table, id, &mut std::collections::BTreeSet::new());
            let scrutinee = if by_ref {
                expr.to_string()
            } else if borrow {
                format!("&{expr}")
            } else {
                expr.to_string()
            };
            let mut arms = String::new();
            for variant in variants {
                let ident = crate::mangle::escape_rust_field_ident(&variant.name);
                let tag = variant.discriminant;
                let arm = match (variant.payload, has_payload) {
                    (Some(payload), _) => {
                        let value = callback_param_outbound_inner(
                            table,
                            payload,
                            "__fol_payload",
                            record_paths,
                            borrow,
                        );
                        format!(
                            "{path}::{ident}(__fol_payload) => {struct_name} {{ tag: {tag}, \
                             payload: {union_name} {{ {ident}: {value} }} }}"
                        )
                    }
                    (None, true) => format!(
                        "{path}::{ident} => {struct_name} {{ tag: {tag}, \
                         payload: unsafe {{ core::mem::zeroed() }} }}"
                    ),
                    (None, false) => format!("{path}::{ident} => {struct_name} {{ tag: {tag} }}"),
                };
                arms.push_str(&format!("        {arm},\n"));
            }
            format!("match {scrutinee} {{\n{arms}    }}")
        }
        Some(AbiType::Record { name, fields, .. }) => {
            let borrow = by_ref
                || !contains_opaque_handle(table, id, &mut std::collections::BTreeSet::new());
            let binding = if by_ref {
                expr.to_string()
            } else if borrow {
                format!("&{expr}")
            } else {
                expr.to_string()
            };
            let assignments = fields
                .iter()
                .map(|field| {
                    let ident = crate::mangle::escape_rust_field_ident(&field.name);
                    let value = callback_param_outbound_inner(
                        table,
                        field.type_id,
                        &format!("__fol_record.{ident}"),
                        record_paths,
                        false,
                    );
                    format!("{ident}: {value}")
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "{{ let __fol_record = {binding}; {} {{ {assignments} }} }}",
                c_repr_struct_name(name)
            )
        }
        Some(AbiType::Scalar(AbiScalar::Bool)) => {
            if by_ref {
                format!("if *{expr} {{ 1u8 }} else {{ 0u8 }}")
            } else {
                format!("if {expr} {{ 1u8 }} else {{ 0u8 }}")
            }
        }
        Some(AbiType::Scalar(AbiScalar::Char)) => {
            if by_ref {
                format!("(*{expr}) as u32")
            } else {
                format!("({expr}) as u32")
            }
        }
        _ => {
            if by_ref {
                format!("*{expr}")
            } else {
                expr.to_string()
            }
        }
    }
}

fn callback_return_inbound(
    table: &AbiTypeTable,
    id: AbiTypeId,
    expr: &str,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    match table.get(id) {
        Some(AbiType::Scalar(AbiScalar::Bool)) => {
            format!(
                "match {expr} {{ 0 => false, 1 => true, _ => panic!(\"invalid callback bool\") }}"
            )
        }
        Some(AbiType::Scalar(AbiScalar::Char)) => {
            format!("char::from_u32({expr}).expect(\"invalid callback char\")")
        }
        Some(AbiType::Record {
            name: record,
            fields,
            ..
        }) => {
            let Some(path) = record_paths.get(record) else {
                return expr.to_string();
            };
            let assignments = fields
                .iter()
                .map(|field| {
                    let ident = crate::mangle::escape_rust_field_ident(&field.name);
                    let value = callback_return_inbound(
                        table,
                        field.type_id,
                        &format!("__fol_cb_ret.{ident}"),
                        record_paths,
                    );
                    format!("{ident}: {value}")
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{ let __fol_cb_ret = {expr}; {path} {{ {assignments} }} }}")
        }
        Some(AbiType::Entry {
            name: entry,
            variants,
            ..
        }) => {
            let Some(path) = record_paths.get(entry) else {
                return expr.to_string();
            };
            let mut arms = String::new();
            for variant in variants {
                let ident = crate::mangle::escape_rust_field_ident(&variant.name);
                let construction = match variant.payload {
                    Some(payload) => {
                        let value = callback_return_inbound(
                            table,
                            payload,
                            &format!("unsafe {{ __fol_cb_ret.payload.{ident} }}"),
                            record_paths,
                        );
                        format!("{path}::{ident}({value})")
                    }
                    None => format!("{path}::{ident}"),
                };
                arms.push_str(&format!("{} => {construction}, ", variant.discriminant));
            }
            format!(
                "{{ let __fol_cb_ret = {expr}; match __fol_cb_ret.tag {{ {arms}_ => panic!(\"invalid callback entry tag\") }} }}"
            )
        }
        _ => expr.to_string(),
    }
}

fn callback_inbound_conversion(
    table: &AbiTypeTable,
    name: &str,
    parameters: &[AbiTypeId],
    result: AbiTypeId,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    let typed: Vec<String> = parameters
        .iter()
        .enumerate()
        .map(|(index, id)| {
            format!(
                "__fol_a{index}: {}",
                fol_rust_type(table, *id, record_paths)
            )
        })
        .collect();
    let returns = match table.get(result) {
        Some(AbiType::Void) => String::new(),
        _ => format!(" -> {}", fol_rust_type(table, result, record_paths)),
    };
    let mut conversions = String::new();
    let mut forwarded_args = vec![format!("{name}_context")];
    for (index, id) in parameters.iter().enumerate() {
        let converted =
            callback_param_outbound(table, *id, &format!("__fol_a{index}"), record_paths);
        conversions.push_str(&format!("        let __fol_c{index} = {converted};\n"));
        forwarded_args.push(format!("__fol_c{index}"));
    }
    let forwarded = forwarded_args.join(", ");
    let raw_call = format!("unsafe {{ {name}({forwarded}) }}");
    let body_result = match table.get(result) {
        Some(AbiType::Void) => format!("        {raw_call};\n"),
        _ => {
            let converted = callback_return_inbound(table, result, "__fol_raw_ret", record_paths);
            format!("        let __fol_raw_ret = {raw_call};\n        {converted}\n")
        }
    };

    format!(
        "    let Some({name}) = {name} else {{\n\
         \x20       return {invalid};\n\
         \x20   }};\n\
         \x20   let {name}_context = {name}_context;\n\
         \x20   let {name} = std::rc::Rc::new(move |{}|{returns} {{\n\
         {conversions}\
         {body_result}\
         \x20   }});\n",
        typed.join(", "),
        invalid = super::status::INVALID_ARGUMENT
    )
}

/// The static registry of one exported handle domain's live values.
fn handle_registry_name(domain: &str) -> String {
    format!("FOL_HANDLES_{domain}")
}

/// Render one registry per exported handle domain.
pub fn render_handle_registries(
    table: &AbiTypeTable,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    let mut domains: Vec<&str> = table
        .iter()
        .filter_map(|(_, ty)| match ty {
            AbiType::OpaqueHandle { name } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    domains.sort_unstable();
    domains.dedup();
    let mut out = String::new();
    for domain in domains {
        let Some(path) = record_paths.get(domain) else {
            continue;
        };
        out.push_str(&format!(
            "/// The live `{domain}` handles, keyed by the token C holds.\n\
             #[allow(non_upper_case_globals)]\n\
             static {}: rt::abi::ExportedHandles<{path}> = rt::abi::ExportedHandles::new();\n\n",
            handle_registry_name(domain)
        ));
    }
    out
}

/// Turn an incoming token back into the FOL value behind it.
///
/// A borrower gets a loan and must not release anything; a consumer takes the
/// value out of the domain's registry, which happens at most once per token.
/// A null token is refused in the check phase, and a token the registry does
/// not hold, or holds on loan to a running call, is refused in the take phase.
///
/// The check and the take are emitted separately. Every check of every
/// argument runs before any handle is taken back, so a call refused with
/// `INVALID_ARGUMENT` has released nothing and the caller still owns what it
/// passed.
fn handle_inbound_check(
    domain: &str,
    name: &str,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    if !record_paths.contains_key(domain) {
        return String::new();
    }
    format!(
        "    if {name}.is_null() {{\n\
         \x20       return {};\n\
         \x20   }}\n",
        super::status::INVALID_ARGUMENT
    )
}

fn handle_inbound_take(
    domain: &str,
    name: &str,
    role: fol_abi::HandleRole,
    direction: AbiDirection,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    if !record_paths.contains_key(domain) {
        return String::new();
    }
    let registry = handle_registry_name(domain);
    let invalid = super::status::INVALID_ARGUMENT;
    let panic = super::status::PANIC;
    match role {
        fol_abi::HandleRole::Consumes => format!(
            "    // SAFETY: the header requires one thread at a time per handle.\n\
             \x20   let Some(({name}, __fol_poisoned_{name})) = (unsafe {{ {registry}.take_with_health({name}) }}) else {{\n\
             \x20       return {invalid};\n\
             \x20   }};\n\
             \x20   if __fol_poisoned_{name} {{\n\
             \x20       let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop({name})));\n\
             \x20       return {panic};\n\
             \x20   }}\n"
        ),
        _ if direction == AbiDirection::InOut => format!(
            "    let Some(mut __fol_loan_{name}) = (unsafe {{ {registry}.lend_mut({name}) }}) else {{\n\
             \x20       return {invalid};\n\
             \x20   }};\n\
             \x20   let {name} = __fol_loan_{name}.value_mut();\n"
        ),
        _ => format!(
            "    // SAFETY: the header requires one thread at a time per handle.\n\
             \x20   let Some(__fol_loan_{name}) = (unsafe {{ {registry}.lend({name}) }}) else {{\n\
             \x20       return {invalid};\n\
             \x20   }};\n\
             \x20   let {name} = __fol_loan_{name}.value();\n"
        ),
    }
}

fn inbound_value(
    table: &AbiTypeTable,
    id: AbiTypeId,
    expr: &str,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    let binding = "__fol_field_value";
    let convert = inbound_conversion(table, id, binding, record_paths);
    if convert.is_empty() {
        expr.to_string()
    } else {
        format!("{{ let {binding} = {expr}; {convert} {binding} }}")
    }
}

/// Validation and conversion from the C representation to the FOL value.
///
/// Returns `None` when no validation is needed. A boolean and a character are
/// the two scalars where a C caller can hand over a bit pattern FOL has no
/// value for, so those are checked rather than transmuted.
fn inbound_conversion(
    table: &AbiTypeTable,
    id: AbiTypeId,
    name: &str,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    // Borrowed text is the most dangerous thing a C caller can hand over, so
    // every way it can be wrong is checked before the bytes are touched:
    //
    //   - a null pointer with a non-zero length is a lie about the buffer
    //   - a length past `isize::MAX` cannot be a valid slice, and constructing
    //     one is undefined behaviour rather than a big slice
    //   - bytes that are not UTF-8 are not a FOL `str`
    //
    // A null pointer with length zero is *accepted* as the empty string: C
    // code routinely represents "no text" that way, and refusing it would make
    // the empty string unspellable from C.
    if matches!(table.get(id), Some(AbiType::BorrowedString)) {
        return format!(
            "    if {name}.ptr.is_null() && {name}.len != 0 {{\n        return {invalid};\n    }}\n\
             \x20   if {name}.len > isize::MAX as usize {{\n        return {invalid};\n    }}\n\
             \x20   let {name} = if {name}.len == 0 {{\n        \
             rt_model::FolStr::new(\"\")\n    }} else {{\n        \
             // Safe by the two checks above: non-null, and a length that fits\n        \
             // an `isize`. The slice lives only until the copy below.\n        \
             let __fol_bytes = unsafe {{ core::slice::from_raw_parts({name}.ptr, {name}.len) }};\n        \
             match core::str::from_utf8(__fol_bytes) {{\n            \
             Ok(__fol_text) => rt_model::FolStr::new(__fol_text),\n            \
             Err(_) => return {invalid},\n        }}\n    }};\n",
            invalid = super::status::INVALID_ARGUMENT
        );
    }

    // A record arrives as its `repr(C)` twin and is rebuilt field by field
    // into FOL's own type. Transmuting instead would assume the two layouts
    // match, which is exactly what `repr(Rust)` does not promise.
    // An entry's tag is checked before any payload is read. C can hand over a
    // tag that names no variant, and reading the union for one would be
    // reading whatever bytes happen to be there.
    if let Some(AbiType::Entry {
        name: entry,
        variants,
        ..
    }) = table.get(id)
    {
        let Some(path) = record_paths.get(entry) else {
            return String::new();
        };
        let mut arms = String::new();
        for variant in variants {
            let ident = crate::mangle::escape_rust_field_ident(&variant.name);
            let construction = match variant.payload {
                // The union read is the one place `unsafe` is needed, and it
                // happens only on the arm whose tag was just matched.
                Some(payload) => {
                    let value = inbound_value(
                        table,
                        payload,
                        &format!("unsafe {{ {name}.payload.{ident} }}"),
                        record_paths,
                    );
                    format!("{path}::{ident}({value})")
                }
                None => format!("{path}::{ident}"),
            };
            arms.push_str(&format!(
                "        {} => {construction},\n",
                variant.discriminant
            ));
        }
        return format!(
            "    let {name} = match {name}.tag {{\n{arms}        \
             // A tag naming no variant is not an entry value.\n        \
             _ => return {},\n    }};\n",
            super::status::INVALID_ARGUMENT
        );
    }

    if let Some(AbiType::Record {
        name: record,
        fields,
        ..
    }) = table.get(id)
    {
        let Some(path) = record_paths.get(record) else {
            return String::new();
        };
        let assignments = fields
            .iter()
            .map(|field| {
                let ident = crate::mangle::escape_rust_field_ident(&field.name);
                let value = inbound_value(
                    table,
                    field.type_id,
                    &format!("{name}.{ident}"),
                    record_paths,
                );
                format!("{ident}: {value}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        return format!("    let {name} = {path} {{ {assignments} }};\n");
    }
    match table.get(id) {
        Some(AbiType::Scalar(AbiScalar::Bool)) => format!(
            "    let {name} = match {name} {{\n        \
             0 => false,\n        \
             1 => true,\n        \
             // Any other bit pattern is not a boolean. C has no such type, so\n        \
             // this is the boundary that has to say no.\n        \
             _ => return {},\n    }};\n",
            super::status::INVALID_ARGUMENT
        ),
        Some(AbiType::Scalar(AbiScalar::Char)) => format!(
            "    let {name} = match char::from_u32({name}) {{\n        \
             Some(value) => value,\n        \
             // A surrogate or an out-of-range code point is not a Unicode\n        \
             // scalar value, which is what FOL's `chr` holds.\n        \
             None => return {},\n    }};\n",
            super::status::INVALID_ARGUMENT
        ),
        _ => String::new(),
    }
}

/// Conversion from the FOL value back to the C representation.
fn outbound_conversion(
    table: &AbiTypeTable,
    id: AbiTypeId,
    expr: &str,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    // The value moves into the domain's registry and the caller receives its
    // token; the paired destroy routine takes it back out.
    if let Some(AbiType::OpaqueHandle { name }) = table.get(id) {
        return format!(
            "match {}.adopt({expr}) {{\n                \
             Some(__fol_token) => __fol_token,\n                \
             None => return {},\n            }}",
            handle_registry_name(name),
            super::status::INTERNAL
        );
    }
    if let Some(AbiType::Entry { name, variants, .. }) = table.get(id) {
        let Some(path) = record_paths.get(name) else {
            return expr.to_string();
        };
        let struct_name = c_repr_struct_name(name);
        let union_name = c_repr_union_name(name);
        let has_payload = variants.iter().any(|variant| variant.payload.is_some());
        let mut arms = String::new();
        for variant in variants {
            let ident = crate::mangle::escape_rust_field_ident(&variant.name);
            let tag = variant.discriminant;
            let arm = match (variant.payload, has_payload) {
                (Some(payload), _) => {
                    let value = outbound_conversion(table, payload, "__fol_payload", record_paths);
                    format!(
                        "{path}::{ident}(__fol_payload) => {struct_name} {{ tag: {tag}, \
                         payload: {union_name} {{ {ident}: {value} }} }}"
                    )
                }
                // A tag-only variant of an entry that has payloads still needs
                // a union value; any member will do, and the tag says it is
                // not to be read.
                (None, true) => format!(
                    "{path}::{ident} => {struct_name} {{ tag: {tag}, \
                     payload: unsafe {{ core::mem::zeroed() }} }}"
                ),
                (None, false) => format!("{path}::{ident} => {struct_name} {{ tag: {tag} }}"),
            };
            arms.push_str(&format!("        {arm},\n"));
        }
        return format!("match {expr} {{\n{arms}    }}");
    }

    if let Some(AbiType::Record { name, fields, .. }) = table.get(id) {
        let assignments = fields
            .iter()
            .map(|field| {
                let ident = crate::mangle::escape_rust_field_ident(&field.name);
                let value = outbound_conversion(
                    table,
                    field.type_id,
                    &format!("__fol_record.{ident}"),
                    record_paths,
                );
                format!("{ident}: {value}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        return format!(
            "{{ let __fol_record = {expr}; {} {{ {assignments} }} }}",
            c_repr_struct_name(name)
        );
    }
    match table.get(id) {
        Some(AbiType::Scalar(AbiScalar::Bool)) => format!("if {expr} {{ 1u8 }} else {{ 0u8 }}"),
        Some(AbiType::Scalar(AbiScalar::Char)) => format!("({expr}) as u32"),
        _ => expr.to_string(),
    }
}

/// Render one exported wrapper.
///
/// `internal_path` is the private Rust path of the FOL routine, which keeps its
/// ID-mangled name: section 4.10 requires a public symbol to carry no internal
/// ID, and the wrapper is what carries the public name.
///
/// `record_paths` maps an exported record's name to the private Rust path of
/// FOL's own type for it, which is what the wrapper converts to and from.
pub fn render_wrapper(
    table: &AbiTypeTable,
    routine: &ForeignRoutine,
    internal_path: &str,
    record_paths: &std::collections::BTreeMap<String, String>,
) -> String {
    render_wrapper_with_policy(table, routine, internal_path, record_paths, false)
}

pub(super) fn render_wrapper_with_policy(
    table: &AbiTypeTable,
    routine: &ForeignRoutine,
    internal_path: &str,
    record_paths: &std::collections::BTreeMap<String, String>,
    freestanding: bool,
) -> String {
    let mut out = String::new();

    let mut params: Vec<String> = routine
        .parameters
        .iter()
        .flat_map(|parameter| match table.get(parameter.type_id) {
            // Two ABI slots, matching the header: the function pointer and the
            // context it is handed back. `Option<fn>` rather than a bare `fn`
            // so a null pointer is a value the wrapper can test rather than
            // undefined behaviour on the first call.
            Some(AbiType::Callback {
                parameters, result, ..
            }) => {
                let arguments = std::iter::once("*mut core::ffi::c_void".to_string())
                    .chain(parameters.iter().map(|id| rust_repr(table, *id)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let returns = match table.get(*result) {
                    Some(AbiType::Void) => String::new(),
                    _ => format!(" -> {}", rust_repr(table, *result)),
                };
                vec![
                    format!(
                        "{}: Option<unsafe extern \"C\" fn({arguments}){returns}>",
                        parameter.name
                    ),
                    format!("{}_context: *mut core::ffi::c_void", parameter.name),
                ]
            }
            _ => vec![format!(
                "{}: {}",
                parameter.name,
                rust_repr(table, parameter.type_id)
            )],
        })
        .collect();

    let has_result = !matches!(table.get(routine.result), Some(AbiType::Void));
    if has_result {
        params.push(format!(
            "out_result: *mut {}",
            rust_repr(table, routine.result)
        ));
    }
    if let AbiErrorContract::Recoverable { error_type } = &routine.error {
        params.push(format!("out_error: *mut {}", rust_repr(table, *error_type)));
    }

    // `#[unsafe(no_mangle)]` is the 2024 spelling; the generated crate pins its
    // edition, so this stays valid rather than depending on the caller's.
    out.push_str("#[unsafe(no_mangle)]\n");
    out.push_str(&format!(
        "pub unsafe extern \"C\" fn {}({}) -> i32 {{\n",
        routine.symbol,
        params.join(", ")
    ));

    // A null required out pointer is a caller error, checked before any work
    // so a failing call has no side effects.
    if has_result {
        out.push_str(&format!(
            "    if out_result.is_null() || !out_result.is_aligned() {{\n        return {};\n    }}\n",
            super::status::INVALID_ARGUMENT
        ));
    }
    if matches!(routine.error, AbiErrorContract::Recoverable { .. }) {
        out.push_str(&format!(
            "    if out_error.is_null() || !out_error.is_aligned() {{\n        return {};\n    }}\n",
            super::status::INVALID_ARGUMENT
        ));
    }

    for parameter in &routine.parameters {
        if let Some(AbiType::Callback {
            parameters, result, ..
        }) = table.get(parameter.type_id)
        {
            out.push_str(&callback_inbound_conversion(
                table,
                &parameter.name,
                parameters,
                *result,
                record_paths,
            ));
            continue;
        }
        if let Some(AbiType::OpaqueHandle { name }) = table.get(parameter.type_id) {
            out.push_str(&handle_inbound_check(name, &parameter.name, record_paths));
            continue;
        }
        out.push_str(&inbound_conversion(
            table,
            parameter.type_id,
            &parameter.name,
            record_paths,
        ));
    }
    let handle_role = routine
        .handle
        .as_ref()
        .map(|use_| use_.role)
        .unwrap_or(fol_abi::HandleRole::Borrows);
    let mut consumed_handles: Vec<(&str, &str)> = Vec::new();
    for parameter in &routine.parameters {
        if let Some(AbiType::OpaqueHandle { name }) = table.get(parameter.type_id) {
            if handle_role == fol_abi::HandleRole::Consumes {
                if record_paths.contains_key(name.as_str()) {
                    consumed_handles.push((name.as_str(), parameter.name.as_str()));
                }
            } else {
                out.push_str(&handle_inbound_take(
                    name,
                    &parameter.name,
                    handle_role,
                    parameter.direction,
                    record_paths,
                ));
            }
        }
    }
    if consumed_handles.len() > 1 {
        let invalid = super::status::INVALID_ARGUMENT;
        let panic = super::status::PANIC;
        for left in 0..consumed_handles.len() {
            for right in (left + 1)..consumed_handles.len() {
                let lhs = consumed_handles[left].1;
                let rhs = consumed_handles[right].1;
                out.push_str(&format!(
                    "    if {lhs} == {rhs} {{\n        return {invalid};\n    }}\n"
                ));
            }
        }
        for (domain, param_name) in &consumed_handles {
            let registry = handle_registry_name(domain);
            out.push_str(&format!(
                "    let mut __fol_valid_{param_name} = unsafe {{ {registry}.lend_mut({param_name}) }};\n"
            ));
        }
        let any_none = consumed_handles
            .iter()
            .map(|(_, param_name)| format!("__fol_valid_{param_name}.is_none()"))
            .collect::<Vec<_>>()
            .join(" || ");
        out.push_str(&format!(
            "    if {any_none} {{\n\
             \x20       let mut __fol_any_poisoned = false;\n\
             \x20       let mut __fol_any_invalid = false;\n"
        ));
        for (domain, param_name) in &consumed_handles {
            let registry = handle_registry_name(domain);
            out.push_str(&format!(
                "        if __fol_valid_{param_name}.is_none() {{\n\
                 \x20           match unsafe {{ {registry}.take_with_health({param_name}) }} {{\n\
                 \x20               Some((__fol_reclaimed, __fol_poisoned)) => {{\n\
                 \x20                   __fol_any_poisoned |= __fol_poisoned;\n\
                 \x20                   let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(__fol_reclaimed)));\n\
                 \x20               }}\n\
                 \x20               None => {{\n\
                 \x20                   __fol_any_invalid = true;\n\
                 \x20               }}\n\
                 \x20           }}\n\
                 \x20       }}\n"
            ));
        }
        out.push_str(&format!(
            "        if __fol_any_invalid {{\n\
             \x20           return {invalid};\n\
             \x20       }}\n\
             \x20       if __fol_any_poisoned {{\n"
        ));
        for (domain, param_name) in &consumed_handles {
            let registry = handle_registry_name(domain);
            out.push_str(&format!(
                "            if let Some(__fol_guard) = __fol_valid_{param_name}.take() {{\n\
                 \x20               drop(__fol_guard);\n\
                 \x20               if let Some((__fol_reclaimed, _)) = unsafe {{ {registry}.take_with_health({param_name}) }} {{\n\
                 \x20                   let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(__fol_reclaimed)));\n\
                 \x20               }}\n\
                 \x20           }}\n"
            ));
        }
        out.push_str(&format!(
            "            return {panic};\n\
             \x20       }}\n\
             \x20       return {invalid};\n\
             \x20   }}\n"
        ));
    }
    let multi_consume = consumed_handles.len() > 1;
    for parameter in &routine.parameters {
        if let Some(AbiType::OpaqueHandle { name }) = table.get(parameter.type_id) {
            if handle_role == fol_abi::HandleRole::Consumes {
                if multi_consume && record_paths.contains_key(name.as_str()) {
                    out.push_str(&format!("    drop(__fol_valid_{});\n", parameter.name));
                }
                out.push_str(&handle_inbound_take(
                    name,
                    &parameter.name,
                    handle_role,
                    parameter.direction,
                    record_paths,
                ));
            }
        }
    }

    let call_args: Vec<String> = routine
        .parameters
        .iter()
        .map(|parameter| parameter.name.clone())
        .collect();

    let mutable_handles: Vec<_> = routine
        .parameters
        .iter()
        .filter(|parameter| {
            parameter.direction == AbiDirection::InOut
                && matches!(
                    table.get(parameter.type_id),
                    Some(AbiType::OpaqueHandle { .. })
                )
        })
        .map(|parameter| parameter.name.as_str())
        .collect();
    if freestanding {
        out.push_str("    let __fol_outcome: Result<_, core::convert::Infallible> = Ok(\n");
    } else {
        out.push_str(
            "    let __fol_outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {\n",
        );
    }
    out.push_str(&format!(
        "        {internal_path}({})\n",
        call_args.join(", ")
    ));
    if freestanding {
        out.push_str("    );\n");
    } else {
        out.push_str("    }));\n");
        if !mutable_handles.is_empty() {
            out.push_str("    if __fol_outcome.is_err() {\n");
            for name in mutable_handles {
                out.push_str(&format!("        __fol_loan_{name}.poison();\n"));
            }
            out.push_str("    }\n");
        }
    }
    out.push_str("    match __fol_outcome {\n");

    match &routine.error {
        AbiErrorContract::Infallible => {
            if has_result {
                out.push_str(&format!(
                    "        Ok(__fol_value) => {{\n            unsafe {{ *out_result = {}; }}\n            {}\n        }}\n",
                    outbound_conversion(table, routine.result, "__fol_value", record_paths),
                    super::status::OK
                ));
            } else {
                out.push_str(&format!("        Ok(_) => {},\n", super::status::OK));
            }
        }
        AbiErrorContract::Recoverable { error_type } => {
            // On a report only the error out is written: section 4.7 requires
            // the success out to stay uninitialized, so a caller that reads it
            // anyway is reading its own memory rather than a value FOL claimed
            // to produce.
            let write_result = if has_result {
                format!(
                    "                    unsafe {{ *out_result = {}; }}\n",
                    outbound_conversion(table, routine.result, "__fol_ok", record_paths)
                )
            } else {
                String::new()
            };
            let split = if freestanding {
                "core::result::Result::from"
            } else {
                "rt::abi::split_recoverable"
            };
            out.push_str(&format!(
                "        Ok(__fol_recover) => match {split}(__fol_recover) {{\n\
                 \x20           Ok(__fol_ok) => {{\n{write_result}                    {}\n                }}\n\
                 \x20           Err(__fol_error) => {{\n                    unsafe {{ *out_error = {}; }}\n                    {}\n                }}\n        }},\n",
                super::status::OK,
                outbound_conversion(table, *error_type, "__fol_error", record_paths),
                super::status::REPORT
            ));
        }
    }

    if freestanding {
        out.push_str("        Err(never) => match never {},\n    }\n}\n");
    } else {
        out.push_str(&format!(
            "        Err(_) => {},\n    }}\n}}\n",
            super::status::PANIC
        ));
    }
    out
}
