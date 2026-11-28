//! The kernel is the trusted base: it may depend on nothing.

use std::path::PathBuf;

fn manifest() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    std::fs::read_to_string(path).expect("fol-kernel's manifest should be readable")
}

fn section<'m>(text: &'m str, header: &str) -> Vec<&'m str> {
    match text.split(header).nth(1) {
        Some(rest) => rest
            .split("\n[")
            .next()
            .unwrap_or("")
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect(),
        None => Vec::new(),
    }
}

#[test]
fn fol_kernel_has_no_dependencies() {
    let text = manifest();
    for header in [
        "[dependencies]",
        "[dev-dependencies]",
        "[build-dependencies]",
        "[target.",
    ] {
        assert!(
            section(&text, header).is_empty(),
            "fol-kernel must declare no {header}"
        );
    }
}

#[test]
fn fol_kernel_forbids_unsafe() {
    let lib = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"))
        .expect("lib.rs readable");
    assert!(lib.contains("#![forbid(unsafe_code)]"));
}
