//! `fol-proof` depends on the trusted kernel, the rule IR, the lowered IR
//! reflection reads (with the intrinsic names and scalar widths it carries),
//! and the parser and resolver models its front end converts from, as plan
//! section 5.3 lists.

const ALLOWED: &[&str] = &[
    "fol-diagnostics",
    "fol-kernel",
    "fol-logic",
    "fol-lower",
    "fol-intrinsics",
    "fol-parser",
    "fol-resolver",
    "fol-types",
];

#[test]
fn depends_only_on_the_kernel_the_ir_and_the_front_end_models() {
    let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("manifest");
    let deps = manifest
        .split("[dependencies]")
        .nth(1)
        .expect("a dependency section");
    let deps = deps.split("\n[").next().unwrap_or(deps);
    let names: Vec<&str> = deps
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('['))
        .filter_map(|l| l.split('=').next().map(str::trim))
        .collect();
    assert!(names.contains(&"fol-kernel"), "{names:?}");
    for n in &names {
        assert!(ALLOWED.contains(n), "unexpected dependency `{n}`");
    }
}
