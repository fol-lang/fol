//! Rust's reserved words, for every layer that emits Rust identifiers.
//!
//! FOL's keyword set does not overlap Rust's, so `box`, `try`, or `match` are
//! ordinary FOL names that must still become legal Rust. The backend, the
//! auxiliary crates, and the C-import adapters all read this one list, so a
//! word added here is escaped everywhere at once.

/// Strict keywords of the editions the backend emits.
pub const RUST_STRICT_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while",
];

/// Keywords reserved for future use, including `gen` (reserved from 2024).
pub const RUST_RESERVED_KEYWORDS: &[&str] = &[
    "abstract", "become", "box", "do", "final", "gen", "macro", "override", "priv", "try",
    "typeof", "unsized", "virtual", "yield",
];

/// Contextual keywords escaped in item positions.
pub const RUST_CONTEXTUAL_KEYWORDS: &[&str] = &["union"];

/// Whether `name` is a Rust keyword that cannot be used verbatim.
pub fn is_rust_keyword(name: &str) -> bool {
    [
        RUST_STRICT_KEYWORDS,
        RUST_RESERVED_KEYWORDS,
        RUST_CONTEXTUAL_KEYWORDS,
    ]
    .iter()
    .any(|keywords| keywords.contains(&name))
}

/// The keywords a raw identifier cannot spell.
fn is_path_keyword(name: &str) -> bool {
    matches!(name, "crate" | "self" | "super" | "Self")
}

/// A Rust identifier for `name` in an identifier position: unchanged when it
/// is not a keyword, `r#name` when it is, and `name_kw` for the four path
/// keywords raw identifiers cannot spell.
pub fn escape_rust_identifier(name: &str) -> String {
    if is_path_keyword(name) {
        format!("{name}_kw")
    } else if is_rust_keyword(name) {
        format!("r#{name}")
    } else {
        name.to_string()
    }
}

/// A Rust identifier for a module or crate segment, which cannot be raw:
/// every keyword takes the `_kw` suffix.
pub fn escape_rust_module_segment(name: &str) -> String {
    if is_rust_keyword(name) {
        format!("{name}_kw")
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{escape_rust_identifier, escape_rust_module_segment, is_rust_keyword};

    #[test]
    fn reserved_words_are_keywords() {
        for word in [
            "try", "box", "final", "macro", "abstract", "become", "override", "priv",
        ] {
            assert!(is_rust_keyword(word), "{word}");
        }
        for word in [
            "typeof", "unsized", "virtual", "gen", "yield", "match", "type",
        ] {
            assert!(is_rust_keyword(word), "{word}");
        }
        assert!(!is_rust_keyword("value"));
    }

    #[test]
    fn identifiers_escape_raw_and_path_keywords_take_a_suffix() {
        assert_eq!(escape_rust_identifier("box"), "r#box");
        assert_eq!(escape_rust_identifier("self"), "self_kw");
        assert_eq!(escape_rust_identifier("total"), "total");
        assert_eq!(escape_rust_module_segment("macro"), "macro_kw");
    }
}
