use fol_lower::{LoweredGlobalId, LoweredLocalId, LoweredRoutineId, LoweredTypeId};
use fol_resolver::{PackageIdentity, PackageSourceKind};

pub fn sanitize_backend_ident(raw: &str) -> String {
    let mut output = String::new();
    let mut last_was_underscore = false;

    for ch in raw.chars() {
        let next = if ch.is_ascii_alphanumeric() {
            ch.to_ascii_lowercase()
        } else {
            '_'
        };
        if next == '_' {
            if !last_was_underscore {
                output.push(next);
            }
            last_was_underscore = true;
        } else {
            output.push(next);
            last_was_underscore = false;
        }
    }

    let output = output.trim_matches('_').to_string();
    if output.is_empty() {
        "_".to_string()
    } else if output.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        format!("_{output}")
    } else {
        // Namespace/module segments become Rust identifiers verbatim, so a
        // FOL name that collides with a Rust keyword must be escaped.
        fol_types::rust_ident::escape_rust_module_segment(&output)
    }
}

/// Escape a FOL field or entry-variant name for a Rust IDENTIFIER position
/// (struct field, enum variant, field access). FOL's keyword set does not
/// overlap Rust's, so names like `type` or `match` are valid FOL field names
/// but reserved in Rust — emit them as raw identifiers. `crate`/`self`/
/// `super`/`Self` cannot be raw identifiers, so those few fall back to the
/// `_kw` suffix (the same escape module names use). String-literal positions
/// (runtime field labels) must keep the raw FOL name and NOT use this.
pub fn sanitize_generic_param_name(raw: &str) -> String {
    let valid_direct = !raw.is_empty()
        && raw != "_"
        && !raw.starts_with("G__")
        && raw
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && fol_types::rust_ident::escape_rust_identifier(raw) == raw;
    if valid_direct {
        raw.to_string()
    } else {
        let mut encoded = String::with_capacity(3 + raw.len() * 2);
        encoded.push_str("G__");
        for byte in raw.bytes() {
            use std::fmt::Write;
            let _ = write!(&mut encoded, "{byte:02x}");
        }
        encoded
    }
}

pub fn escape_rust_field_ident(name: &str) -> String {
    fol_types::rust_ident::escape_rust_identifier(name)
}

/// The auxiliary crate that carries every import's generated safe adapters.
///
/// One crate holds them all, each import in its own module, because the
/// auxiliary plan's last crate is the one generated `main` links directly.
/// `fol-interop` writes it under the same name; the two are checked against
/// each other by `the_adapter_crate_name_matches_the_interop_spelling`.
pub const FOREIGN_ADAPTER_CRATE: &str = "fol_h7_anchor";

/// The private module holding one C import's FOL-owned safe adapters.
///
/// Named from the import alias, which the build layer already constrains to
/// `[a-z][a-z0-9_]*`, so no sanitizing is needed -- but it is prefixed, so an
/// import cannot collide with a package module or a generated type.
pub fn foreign_adapter_module_name(alias: &str) -> String {
    format!("cimp__{}", sanitize_backend_ident(alias))
}

pub fn mangle_package_module_name(identity: &PackageIdentity) -> String {
    let name = sanitize_backend_ident(&identity.display_name);
    let tag = package_kind_tag(identity.source_kind);
    // Local basenames and package metadata names may repeat across roots.
    match identity.source_kind {
        PackageSourceKind::Local => format!(
            "pkg__{tag}__{name}__{:08x}",
            crate::identity::fnv1a64(identity.canonical_root.as_bytes()) as u32
        ),
        PackageSourceKind::Package => format!(
            "pkg__{tag}__{name}__{:016x}",
            crate::identity::fnv1a64(identity.canonical_root.as_bytes())
        ),
        _ => format!("pkg__{tag}__{name}"),
    }
}

pub fn mangle_type_name(identity: &PackageIdentity, type_id: LoweredTypeId, name: &str) -> String {
    format!(
        "ty__{}__t{}__{}",
        mangle_package_module_name(identity),
        type_id.0,
        sanitize_backend_ident(name)
    )
}

pub fn mangle_global_name(
    identity: &PackageIdentity,
    global_id: LoweredGlobalId,
    name: &str,
) -> String {
    format!(
        "g__{}__g{}__{}",
        mangle_package_module_name(identity),
        global_id.0,
        sanitize_backend_ident(name)
    )
}

pub fn mangle_routine_name(
    identity: &PackageIdentity,
    routine_id: LoweredRoutineId,
    name: &str,
) -> String {
    format!(
        "r__{}__r{}__{}",
        mangle_package_module_name(identity),
        routine_id.0,
        sanitize_backend_ident(name)
    )
}

pub fn mangle_local_name(
    identity: &PackageIdentity,
    routine_id: LoweredRoutineId,
    local_id: LoweredLocalId,
    name: Option<&str>,
) -> String {
    format!(
        "l__{}__r{}__l{}__{}",
        mangle_package_module_name(identity),
        routine_id.0,
        local_id.0,
        sanitize_backend_ident(name.unwrap_or("tmp"))
    )
}

fn package_kind_tag(kind: PackageSourceKind) -> &'static str {
    match kind {
        PackageSourceKind::Entry => "entry",
        PackageSourceKind::Local => "local",
        PackageSourceKind::Standard => "std",
        PackageSourceKind::Package => "pkg",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        mangle_global_name, mangle_local_name, mangle_package_module_name, mangle_routine_name,
        mangle_type_name, sanitize_backend_ident,
    };
    use crate::testing::package_identity;
    use fol_lower::{LoweredGlobalId, LoweredLocalId, LoweredRoutineId, LoweredTypeId};
    use fol_resolver::PackageSourceKind;

    #[test]
    fn backend_name_mangling_keeps_package_and_symbol_ids_stable() {
        let identity = package_identity("my-app", PackageSourceKind::Entry, "/workspace/my-app");

        assert_eq!(sanitize_backend_ident("Hello-World"), "hello_world");
        assert_eq!(mangle_package_module_name(&identity), "pkg__entry__my_app");
        assert_eq!(
            mangle_type_name(&identity, LoweredTypeId(3), "User"),
            "ty__pkg__entry__my_app__t3__user"
        );
        assert_eq!(
            mangle_global_name(&identity, LoweredGlobalId(4), "default-name"),
            "g__pkg__entry__my_app__g4__default_name"
        );
        assert_eq!(
            mangle_routine_name(&identity, LoweredRoutineId(5), "run"),
            "r__pkg__entry__my_app__r5__run"
        );
        assert_eq!(
            mangle_local_name(
                &identity,
                LoweredRoutineId(5),
                LoweredLocalId(2),
                Some("Flag")
            ),
            "l__pkg__entry__my_app__r5__l2__flag"
        );
    }

    #[test]
    fn backend_name_mangling_is_deterministic_and_source_kind_sensitive() {
        let entry_identity = package_identity("shared", PackageSourceKind::Entry, "/workspace/app");
        let local_identity =
            package_identity("shared", PackageSourceKind::Local, "/workspace/shared");

        let entry_module = mangle_package_module_name(&entry_identity);
        let local_module = mangle_package_module_name(&local_identity);

        assert_eq!(entry_module, mangle_package_module_name(&entry_identity));
        assert_ne!(entry_module, local_module);
        assert_eq!(sanitize_backend_ident("99-bottles"), "_99_bottles");
        assert_eq!(
            mangle_local_name(
                &entry_identity,
                LoweredRoutineId(0),
                LoweredLocalId(1),
                None
            ),
            "l__pkg__entry__shared__r0__l1__tmp"
        );
    }

    #[test]
    fn same_display_name_packages_receive_distinct_modules_and_symbols() {
        let east = package_identity("provider", PackageSourceKind::Package, "/store/east");
        let west = package_identity("provider", PackageSourceKind::Package, "/store/west");
        assert_ne!(
            mangle_package_module_name(&east),
            mangle_package_module_name(&west)
        );
        assert_ne!(
            mangle_routine_name(&east, LoweredRoutineId(0), "value"),
            mangle_routine_name(&west, LoweredRoutineId(0), "value")
        );
        assert_ne!(
            mangle_type_name(&east, LoweredTypeId(0), "Value"),
            mangle_type_name(&west, LoweredTypeId(0), "Value")
        );
    }
}

#[cfg(test)]
mod keyword_tests {
    use super::sanitize_backend_ident;

    #[test]
    fn sanitize_escapes_rust_keywords() {
        assert_eq!(sanitize_backend_ident("mod"), "mod_kw");
        assert_eq!(sanitize_backend_ident("impl"), "impl_kw");
        assert_eq!(sanitize_backend_ident("type"), "type_kw");
        assert_eq!(sanitize_backend_ident("helper"), "helper");
    }

    #[test]
    fn generic_param_sanitization_is_collision_free() {
        use super::sanitize_generic_param_name;
        assert_ne!(
            sanitize_generic_param_name("T"),
            sanitize_generic_param_name("t")
        );
        assert_ne!(
            sanitize_generic_param_name("_T"),
            sanitize_generic_param_name("T")
        );
        assert_ne!(
            sanitize_generic_param_name("A_B"),
            sanitize_generic_param_name("a__b")
        );
        assert_ne!(
            sanitize_generic_param_name("type"),
            sanitize_generic_param_name("type_kw")
        );
        assert_ne!(
            sanitize_generic_param_name("G__74797065"),
            sanitize_generic_param_name("type")
        );
        assert_ne!(sanitize_generic_param_name("_"), "_");
    }
}
