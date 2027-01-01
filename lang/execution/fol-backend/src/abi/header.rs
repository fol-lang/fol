//! C header generation.
//!
//! Generated from the same `ResolvedAbiSurface` the manifest is, so the two
//! cannot describe different things. The shape is frozen in section 4.16 and
//! checked against `examples/v4_contract_header/demo.h`.

use fol_abi::{
    AbiErrorContract, AbiResultPlace, AbiScalar, AbiType, AbiTypeId, AbiTypeTable,
    ResolvedAbiSurface,
};

/// The include guard for an artifact, per section 4.16.
///
/// `FOL_` prefixed and uppercased with non-alphanumerics replaced, so a short
/// artifact name cannot collide with a consumer's own guard.
pub fn include_guard(artifact: &str) -> String {
    let mut guard = String::from("FOL_");
    for ch in artifact.chars() {
        if ch.is_ascii_alphanumeric() {
            guard.push(ch.to_ascii_uppercase());
        } else {
            guard.push('_');
        }
    }
    guard.push_str("_H");
    guard
}

fn c_type(table: &AbiTypeTable, id: AbiTypeId) -> String {
    match table.get(id) {
        Some(AbiType::Scalar(scalar)) => scalar.c_type(),
        Some(AbiType::Void) => "void".to_string(),
        Some(AbiType::Record { name, .. }) | Some(AbiType::Entry { name, .. }) => {
            c_struct_name(name)
        }
        Some(
            AbiType::BorrowedString
            | AbiType::BorrowedSlice { .. }
            | AbiType::OwnedString
            | AbiType::OwnedSlice { .. },
        ) => table.c_span_name(id).unwrap_or_default(),
        // A pointer to an incomplete type: the consumer may hold it and hand
        // it back, and cannot read through it. The domain *is* the identity,
        // so two domains are two C types and the compiler keeps them apart.
        Some(AbiType::OpaqueHandle { name }) => format!("{} *", c_handle_name(name)),
        Some(AbiType::CString { .. }) => "const char *".to_string(),
        Some(AbiType::Optional { value }) => match table.get(*value) {
            Some(AbiType::OpaqueHandle { .. }) => c_type(table, *value),
            _ => table.c_span_name(id).unwrap_or_default(),
        },
        Some(AbiType::Pointer {
            target, mutability, ..
        }) => match mutability {
            fol_abi::AbiMutability::Const => format!("const {} *", c_type(table, *target)),
            fol_abi::AbiMutability::Mutable => format!("{} *", c_type(table, *target)),
        },
        // Rendered where the parameter name is known, because a C function
        // pointer puts the name inside the type rather than after it.
        Some(AbiType::Callback { .. }) => "void".to_string(),
        _ => "void".to_string(),
    }
}

/// A type and the name it declares; the star of an address stays at the name.
fn spaced(ty: &str, name: &str) -> String {
    let gap = if ty.ends_with('*') { "" } else { " " };
    format!("{ty}{gap}{name}")
}

/// Declares `name` with a type. An array puts its length behind the name.
fn declare(table: &AbiTypeTable, id: AbiTypeId, name: &str) -> String {
    match table.get(id) {
        Some(AbiType::Array { element, len }) => {
            declare(table, *element, &format!("{name}[{len}]"))
        }
        _ => spaced(&c_type(table, id), name),
    }
}

/// A list that crosses: an address, a length, and who owns the memory.
fn render_span_definition(surface: &ResolvedAbiSurface, id: AbiTypeId, ty: &AbiType) -> String {
    let table = &surface.interface.types;
    let release_of = |id: AbiTypeId| {
        let mut releases = surface.interface.releases.iter();
        releases.find(|one| one.type_id == id)
    };

    let (element, text) = match ty {
        AbiType::BorrowedSlice {
            element,
            mutability: fol_abi::AbiMutability::Const,
        } => (
            format!("const {}", c_type(table, *element)),
            "Elements the caller lends for one call. `ptr` may be NULL only when `len`\n \
                 * is 0, and must be aligned for its type."
                .to_string(),
        ),
        AbiType::BorrowedSlice { element, .. } => (
            c_type(table, *element),
            "Elements the caller lends for one call, which may change them. They change\n \
                 * only when the call succeeds, and their number stays the same."
                .to_string(),
        ),
        AbiType::OwnedString | AbiType::OwnedSlice { .. } => {
            // One that goes into a caller's buffer has no type of its own.
            let Some(release) = release_of(id) else {
                return String::new();
            };
            let (element, what) = match ty {
                AbiType::OwnedSlice { element } => (c_type(table, *element), "Elements"),
                _ => ("uint8_t".to_string(), "UTF-8 text, with a zero behind it,"),
            };
            (
                format!("const {element}"),
                format!(
                    "{what} the caller owns and gives back with {}.",
                    release.symbol
                ),
            )
        }
        _ => return String::new(),
    };
    let name = c_type(table, id);
    let definition = format!(
        "/* {text} */\ntypedef struct {{\n    {element} *ptr;\n    size_t len;\n}} {name};\n"
    );
    let holds_record = match ty {
        AbiType::BorrowedSlice { element, .. } | AbiType::OwnedSlice { element } => {
            matches!(table.get(*element), Some(AbiType::Record { .. }))
        }
        _ => false,
    };
    match holds_record {
        true => format!("{definition}\n"),
        false => shared_definition(&name, &definition),
    }
}

/// The types of the surface. Each comes after those it is made of, which is
/// the order in which they were interned.
fn render_type_definitions(surface: &ResolvedAbiSurface) -> String {
    let table = &surface.interface.types;
    let pointer_width = surface.interface.target.pointer_width();
    let mut out = String::new();
    for (id, ty) in table.iter() {
        out.push_str(&match ty {
            AbiType::Record { .. } | AbiType::Entry { .. } => {
                render_record_definition(table, id, ty, pointer_width)
            }
            AbiType::Optional { value } => render_optional_definition(table, id, *value),
            _ => render_span_definition(surface, id, ty),
        });
    }
    out
}

/// A value that may be missing. A missing handle is a null address and needs no
/// type of its own.
fn render_optional_definition(table: &AbiTypeTable, id: AbiTypeId, value: AbiTypeId) -> String {
    let Some(name) = table.c_span_name(id) else {
        return String::new();
    };
    let definition = format!(
        "/* `value` counts only when `has_value` is 1. */\ntypedef struct {{\n    \
         fol_bool_t has_value;\n    {};\n}} {name};\n",
        declare(table, value, "value")
    );
    match table.get(value) {
        Some(AbiType::Record { .. } | AbiType::Entry { .. } | AbiType::OwnedSlice { .. }) => {
            format!("{definition}\n")
        }
        _ => shared_definition(&name, &definition),
    }
}

/// A type that every FOL header spells the same, defined by the first header
/// of a program that needs it.
fn shared_definition(name: &str, definition: &str) -> String {
    let guard = format!("{}_DEFINED", name.to_uppercase());
    format!("#ifndef {guard}\n#define {guard}\n{definition}#endif\n\n")
}

/// What a declaration starts with: on Windows, that the function lies in a
/// library of its own.
fn storage(surface: &ResolvedAbiSurface) -> &'static str {
    match surface.interface.target.os() {
        fol_types::TargetOs::Windows => "__declspec(dllimport) ",
        _ => "",
    }
}

/// The routines that take back what the library allocated.
fn render_releases(surface: &ResolvedAbiSurface) -> String {
    let table = &surface.interface.types;
    let mut releases: Vec<_> = surface.interface.releases.iter().collect();
    releases.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    let mut out = String::new();
    for release in releases {
        out.push_str(&format!(
            "/* Releases one value. A second release, and an address that is not the\n \
             * library's, are refused with FOL_STATUS_INVALID_ARGUMENT. */\n\
             {}fol_status_t {}({} value);\n\n",
            storage(surface),
            release.symbol,
            c_type(table, release.type_id)
        ));
    }
    out
}

/// The constants, behind everything that a macro could change.
fn render_constants(surface: &ResolvedAbiSurface) -> String {
    let table = &surface.interface.types;
    let mut constants: Vec<_> = surface.interface.constants.iter().collect();
    constants.sort_by(|left, right| left.name.cmp(&right.name));
    let mut out = String::new();
    for constant in constants {
        let value = c_literal(table.get(constant.type_id), &constant.value);
        out.push_str(&format!("#define {} {value}\n", constant.name));
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// A value as C writes it, with the type that the constant has.
fn c_literal(ty: Option<&AbiType>, value: &str) -> String {
    let scalar = match ty {
        Some(AbiType::Scalar(scalar)) => *scalar,
        _ => return c_text_literal(value),
    };
    let signed = |literal: String, is_negative: bool| match is_negative {
        true => format!("(-{literal})"),
        false => literal,
    };
    let digits = value.trim_start_matches('-');
    let is_negative = value.starts_with('-');
    match scalar {
        AbiScalar::Bool => if value == "true" { "1" } else { "0" }.to_string(),
        AbiScalar::Char => format!("UINT32_C({value})"),
        AbiScalar::Float(fol_types::FloatWidth::F32) => signed(format!("{digits}f"), is_negative),
        AbiScalar::Float(_) => signed(digits.to_string(), is_negative),
        // C has no literal for the lowest number: its digits alone are too big.
        AbiScalar::Int(_) if value == i64::MIN.to_string() => {
            format!("(-INT64_C({}) - 1)", i64::MAX)
        }
        AbiScalar::Int(width) => {
            let bits = width.bits().unwrap_or(64);
            let sign = if width.is_signed() { "" } else { "U" };
            signed(format!("{sign}INT{bits}_C({digits})"), is_negative)
        }
    }
}

/// Text in quotes. Every byte that is not a plain character is three octal
/// digits, which cannot run into the next one.
fn c_text_literal(text: &str) -> String {
    let mut out = String::from("\"");
    for byte in text.bytes() {
        match byte {
            b'"' | b'\\' => out.extend(['\\', char::from(byte)]),
            b'?' => out.push_str("\\?"),
            b' '..=b'~' => out.push(char::from(byte)),
            _ => out.push_str(&format!("\\{byte:03o}")),
        }
    }
    out.push('"');
    out
}

/// One incomplete struct per exported handle domain.
///
/// Declared and never defined, which is the whole contract: a consumer can hold
/// the pointer and hand it back, and the C compiler refuses to let it read
/// through or copy what is behind it. Nothing here says how big it is, because
/// nothing outside this library is entitled to know.
fn render_handle_definitions(table: &fol_abi::AbiTypeTable) -> String {
    let mut domains: Vec<&str> = table
        .iter()
        .filter_map(|(_, ty)| match ty {
            AbiType::OpaqueHandle { name } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    domains.sort_unstable();
    domains.dedup();
    if domains.is_empty() {
        return String::new();
    }

    let mut out = String::from(
        "/* Opaque resources this library owns. Each is declared and never\n \
         * defined: hold the pointer, hand it back, and release it through the\n \
         * routine paired with it, using each handle from one thread at a time.\n \
         *\n \
         * A handle that is NULL, already released, never produced by this\n \
         * library, or still lent to a running call when a releasing call\n \
         * arrives is refused with FOL_STATUS_INVALID_ARGUMENT, and nothing\n \
         * behind it is touched. A handle never released is a leak that\n \
         * LeakSanitizer reports against its producing routine. */\n",
    );
    for domain in domains {
        let name = c_handle_name(domain);
        out.push_str(&format!("typedef struct {name} {name};\n"));
    }
    out.push('\n');
    out
}

/// The C spelling of an exported handle domain.
fn c_handle_name(domain: &str) -> String {
    format!("fol_{}_t", domain.to_lowercase())
}

/// The C spelling of an entry's tag enum.
fn c_tag_name(entry: &str) -> String {
    format!("fol_{}_tag_t", entry.to_lowercase())
}

/// The C spelling of one variant's tag constant.
fn c_tag_constant(entry: &str, variant: &str) -> String {
    format!("FOL_{}_{}", entry.to_uppercase(), variant.to_uppercase())
}

/// Render one entry as an explicitly tagged struct.
///
/// A bare C `union` cannot say which member is live, so the generated form is
/// a struct pairing a fixed-width tag with the payload union. The tag values
/// are the FOL discriminants, written out rather than left to C's implicit
/// numbering: section 12.2 requires that reordering the declaration cannot
/// renumber a tag, and only explicit values give that.
fn escape_c_ident(name: &str) -> String {
    if fol_abi::compat::is_c_keyword(name) {
        format!("{name}_")
    } else {
        name.to_string()
    }
}

fn render_entry_definition(
    table: &AbiTypeTable,
    name: &str,
    tag: fol_types::IntWidth,
    variants: &[fol_abi::AbiVariant],
    pointer_width: u16,
) -> String {
    let mut out = String::new();
    let tag_name = c_tag_name(name);
    let struct_name = c_struct_name(name);

    out.push_str(&format!(
        "/* FOL `{name}`. The tag values are the FOL discriminants; they are written\n \
         * out so reordering the declaration cannot renumber them. */\ntypedef enum {{\n"
    ));
    for variant in variants {
        out.push_str(&format!(
            "    {} = {},\n",
            c_tag_constant(name, &variant.name),
            variant.discriminant
        ));
    }
    out.push_str(&format!("}} {tag_name};\n\n"));

    let payloads: Vec<&fol_abi::AbiVariant> = variants
        .iter()
        .filter(|variant| variant.payload.is_some())
        .collect();

    let tag_c_type = match tag {
        fol_types::IntWidth::Arch => "intptr_t".to_string(),
        fol_types::IntWidth::UArch => "uintptr_t".to_string(),
        other => fol_abi::AbiScalar::Int(other).c_type(),
    };
    out.push_str(&format!(
        "typedef struct {{\n    {tag_c_type} tag; /* one of {tag_name} */\n"
    ));
    if payloads.is_empty() {
        // A tag-only entry gets no union member: an empty union is not C.
        out.push_str("    /* Every variant is tag-only, so there is no payload. */\n");
    } else {
        out.push_str("    union {\n");
        for variant in &payloads {
            let payload = variant.payload.expect("filtered to payload variants");
            out.push_str(&format!(
                "        {};\n",
                declare(table, payload, &escape_c_ident(&variant.name))
            ));
        }
        out.push_str("    } payload;\n");
    }
    out.push_str(&format!("}} {struct_name};\n"));
    let tag_bytes = tag.bits_for(pointer_width) / 8;
    out.push_str(&format!(
        "_Static_assert(sizeof((({struct_name} *)0)->tag) == {tag_bytes}, \"FOL and C disagree on the width of {struct_name}'s tag\");\n\n"
    ));
    out
}

/// The C spelling of an exported record.
///
/// Suffixed `_t` because the header emits a `typedef`, and prefixed with the
/// artifact-neutral `fol_` so a consumer including two FOL headers does not
/// collide on a common record name.
pub fn c_struct_name(record: &str) -> String {
    format!("fol_{}_t", record.to_lowercase())
}

/// Render one struct definition and its layout assertions.
///
/// The `_Static_assert`s are the point: they make the C compiler check the
/// size, alignment, and every field offset against what FOL computed. A
/// disagreement is a compile error in the consumer's own translation unit,
/// which is the only place the question can be settled honestly.
fn render_record_definition(
    table: &AbiTypeTable,
    type_id: AbiTypeId,
    ty: &AbiType,
    pointer_width: u16,
) -> String {
    let mut out = String::new();

    if let AbiType::Entry {
        name,
        tag,
        variants,
    } = ty
    {
        out.push_str(&render_entry_definition(
            table,
            name,
            *tag,
            variants,
            pointer_width,
        ));
        return out;
    }
    let AbiType::Record { name, fields, .. } = ty else {
        return out;
    };
    let struct_name = c_struct_name(name);
    out.push_str(&format!(
        "/* FOL `{name}`. Field order is the FOL declaration order and decides\n \
             * every offset; it is not sorted. */\ntypedef struct {{\n"
    ));
    for field in fields {
        out.push_str(&format!(
            "    {};\n",
            declare(table, field.type_id, &escape_c_ident(&field.name))
        ));
    }
    out.push_str(&format!("}} {struct_name};\n\n"));

    // FOL computed these from the System V rules; the C compiler recomputes
    // them from its own. If the two ever disagree the consumer fails to
    // compile, which is the only honest place to settle the question.
    let Ok(layout) = fol_abi::record_layout(table, type_id) else {
        return out;
    };
    out.push_str(&format!(
            "_Static_assert(sizeof({struct_name}) == {}, \"FOL and C disagree on sizeof({struct_name})\");\n",
            layout.size
        ));
    out.push_str(&format!(
            "_Static_assert(_Alignof({struct_name}) == {}, \"FOL and C disagree on _Alignof({struct_name})\");\n",
            layout.align
        ));
    for placement in &layout.fields {
        let escaped = escape_c_ident(&placement.name);
        out.push_str(&format!(
                "_Static_assert(offsetof({struct_name}, {escaped}) == {}, \"FOL and C disagree on {struct_name}.{}\");\n",
                placement.offset, placement.name
            ));
    }
    out.push('\n');
    out
}

/// Render the complete header for one surface.
pub fn render_header(surface: &ResolvedAbiSurface) -> String {
    let guard = include_guard(&surface.artifact);
    let table = &surface.interface.types;
    let freestanding = surface.interface.target.supports_freestanding_c_archive();
    let mut out = String::new();

    out.push_str(&format!(
        "/* {}.h -- generated by FOL. Do not edit.\n *\n * ABI {}.{} for {}.\n */\n\n",
        surface.artifact,
        surface.major,
        surface.minor,
        surface.interface.target.rust_target_triple()
    ));
    out.push_str(&format!("#ifndef {guard}\n#define {guard}\n\n"));
    out.push_str("#include <stdint.h>\n#include <stddef.h>\n\n");
    if freestanding {
        out.push_str(
            "#if !defined(__thumb__) || !defined(__ARM_ARCH_7EM__) || defined(__ARMEB__) || defined(__ARM_PCS_VFP) || UINTPTR_MAX != UINT32_MAX\n\
             #error FOL archive requires little-endian Thumbv7E-M with base AAPCS\n\
             #endif\n\n",
        );
    }

    if freestanding {
        out.push_str(
            "/* Results travel through caller-owned, aligned writable out parameters.\n \
             * A FOL panic raises a CPU fault instead of returning a status. The linked\n \
             * firmware owns exception handlers, startup and memory routines. */\n",
        );
    } else {
        out.push_str(
            "/* Every exported FOL routine returns this. Ordinary results travel through out\n \
         * parameters, so an infallible-looking function still has a panic and\n \
         * validation channel. */\n",
        );
    }
    out.push_str("typedef int32_t fol_status_t;\n\n");
    out.push_str(
        "/* Only 0 and 1 are valid. Imports validate. */\ntypedef uint8_t fol_bool_t;\n\n",
    );
    out.push_str(
        "/* A Unicode scalar value. Imports validate. */\ntypedef uint32_t fol_char_t;\n\n",
    );
    out.push_str(
        "/* UTF-8 text the caller owns and lends for the duration of one call.\n \
         *\n \
         * The callee copies what it needs before returning and never retains `ptr`,\n \
         * so the caller may free or reuse the buffer as soon as the call returns.\n \
         * `ptr` may be NULL only when `len` is 0. The bytes must be valid UTF-8;\n \
         * they are validated on entry and the call is refused if they are not. */\n",
    );
    out.push_str(&shared_definition(
        "fol_str_view_t",
        "typedef struct {\n    const uint8_t *ptr;\n    size_t len;\n} fol_str_view_t;\n",
    ));

    for (name, value, description) in fol_abi::STATUS_VALUES {
        // Negative macros are parenthesized: `x == -1` and `x == (-1)` differ
        // once the macro is pasted into a larger expression.
        let rendered = if *value < 0 {
            format!("({value})")
        } else {
            value.to_string()
        };
        let description = if freestanding && *name == "FOL_STATUS_PANIC" {
            "Reserved here; a freestanding panic raises a CPU fault."
        } else {
            description
        };
        out.push_str(&format!("/* {description} */\n#define {name} {rendered}\n"));
    }
    out.push('\n');

    out.push_str(&render_handle_definitions(table));
    out.push_str(&render_type_definitions(surface));

    out.push_str(
        "/* On any failure the success out values are left uninitialized. The caller\n \
         * must not read or free them. On FOL_STATUS_REPORT, and only then, the typed\n \
         * error out parameter is initialized. */\n\n",
    );

    // Sorted by symbol, matching the manifest's canonical ordering, so a
    // reordered source file does not produce a different header.
    let mut routines: Vec<_> = surface
        .interface
        .facing(fol_abi::AbiFacing::Export)
        .collect();
    routines.sort_by(|left, right| left.symbol.cmp(&right.symbol));

    for routine in routines {
        if routine.parameters.iter().any(|parameter| {
            parameter.direction == fol_abi::AbiDirection::InOut
                && matches!(
                    table.get(parameter.type_id),
                    Some(AbiType::OpaqueHandle { .. })
                )
        }) {
            out.push_str(
                "/* Exclusive handle loan for this call. Reentry on that handle is refused.\n\
                 \x20* After a contained panic, the handle can only be released. Releasing a\n\
                 \x20* poisoned handle reclaims it, returning FOL_STATUS_PANIC without outputs. */\n",
            );
        }
        for parameter in &routine.parameters {
            if let Some(AbiType::CString { .. }) = table.get(parameter.type_id) {
                let name = escape_c_ident(&parameter.name);
                out.push_str(&format!(
                    "/* `{name}` is UTF-8 with a zero at its end. */\n"
                ));
            }
        }
        for parameter in &routine.parameters {
            if let Some(AbiType::Pointer {
                mutability: fol_abi::AbiMutability::Mutable,
                ..
            }) = table.get(parameter.type_id)
            {
                let name = escape_c_ident(&parameter.name);
                out.push_str(&format!(
                    "/* `{name}` changes when the call succeeds or reports. */\n"
                ));
            }
        }
        for parameter in &routine.parameters {
            if parameter.direction == fol_abi::AbiDirection::Take {
                out.push_str(&format!(
                    "/* Releases `{}`, unless the call is refused. */\n",
                    escape_c_ident(&parameter.name)
                ));
            }
        }
        let is_direct = routine.result_place == AbiResultPlace::Returned;
        if is_direct {
            out.push_str(
                "/* Has no status: a panic, and an argument that the routine cannot take, end\n \
                 * the process with a message. */\n",
            );
        }
        let mut params: Vec<String> = routine
            .parameters
            .iter()
            .flat_map(|parameter| match table.get(parameter.type_id) {
                // A callback declares two parameters: the function pointer,
                // whose own first argument is the context, and the context
                // itself. The context travels beside it because C has nowhere
                // else to put the state a callback needs.
                Some(AbiType::Callback {
                    parameters, result, ..
                }) => {
                    let arguments = std::iter::once("void *".to_string())
                        .chain(parameters.iter().map(|id| c_type(table, *id)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let param_name = escape_c_ident(&parameter.name);
                    vec![
                        format!("{} (*{param_name})({arguments})", c_type(table, *result),),
                        format!("void *{param_name}_context"),
                    ]
                }
                _ => vec![spaced(
                    &c_type(table, parameter.type_id),
                    &escape_c_ident(&parameter.name),
                )],
            })
            .collect();
        let element = match table.get(routine.result) {
            Some(AbiType::OwnedSlice { element }) => c_type(table, *element),
            _ => "uint8_t".to_string(),
        };
        match routine.result_place {
            AbiResultPlace::CallerBuffer => {
                out.push_str(
                    "/* Fills a buffer of the caller. `out_length` tells how many elements there\n \
                     * are, also when FOL_STATUS_BUFFER_TOO_SMALL says that they do not fit and\n \
                     * nothing is written. A capacity of 0 only asks for the length. */\n",
                );
                params.push(format!("{element} *out_buffer"));
                params.push("size_t out_capacity".to_string());
                params.push("size_t *out_length".to_string());
            }
            AbiResultPlace::OutPointer
                if !matches!(table.get(routine.result), Some(AbiType::Void)) =>
            {
                params.push(spaced(&c_type(table, routine.result), "*out_result"));
            }
            AbiResultPlace::OutPointer | AbiResultPlace::Returned => {}
        }
        if let AbiErrorContract::Recoverable { error_type } = &routine.error {
            params.push(spaced(&c_type(table, *error_type), "*out_error"));
        }
        if params.is_empty() {
            params.push("void".to_string());
        }
        let result = match is_direct {
            true => c_type(table, routine.result),
            false => "fol_status_t".to_string(),
        };
        out.push_str(&format!(
            "/* {} */\n{}{}({});\n\n",
            routine.fol_path,
            storage(surface),
            spaced(&result, &routine.symbol),
            params.join(", ")
        ));
    }

    out.push_str(&render_releases(surface));
    out.push_str(&render_constants(surface));
    out.push_str(&format!("#endif /* {guard} */\n"));
    out
}
