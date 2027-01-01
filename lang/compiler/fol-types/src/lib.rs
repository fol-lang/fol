// FOL Types - Shared types, traits, and core abstractions

#[macro_use]
pub mod r#mod;
pub mod bytes;
pub mod scalar;
pub mod tables;
pub mod target;

// Basic types
pub use r#mod::*;
pub use scalar::{CharEncoding, FloatWidth, IntWidth};
pub use target::{
    Endianness, ObjectFormat, ResolveTargetError, ResolvedTarget, TargetArch, TargetBoard,
    TargetEnv, TargetExecution, TargetFacts, TargetNaming, TargetOs, TargetTier, TargetVendor,
    TARGETS,
};

pub fn canonical_identifier_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len());
    let kept = name.chars().filter(|ch| *ch != '_');
    key.extend(kept.map(|ch| ch.to_ascii_lowercase()));
    key
}

#[cfg(test)]
mod tests {
    use super::canonical_identifier_key;

    #[test]
    fn canonical_identifier_key_normalizes_ascii_case_and_underscores() {
        assert_eq!(canonical_identifier_key("Foo_Bar"), "foobar");
        assert_eq!(canonical_identifier_key("foo__bar"), "foobar");
        assert_eq!(canonical_identifier_key("MIXED_Case_Name"), "mixedcasename");
    }

    #[test]
    fn canonical_identifier_key_preserves_non_ascii_while_normalizing_ascii() {
        assert_eq!(canonical_identifier_key("Straße_Name"), "straßename");
        assert_eq!(canonical_identifier_key("Δelta_Name"), "Δeltaname");
    }
}
