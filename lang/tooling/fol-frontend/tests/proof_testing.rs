//! Integration tests for proof-native `fol code test` and `--fuzz` falsification.

use fol_frontend::{run_command_from_args_in_dir, FrontendArtifactKind};
use std::fs;
use std::path::Path;

fn make_pkg(label: &str, build_fol: &str, files: &[(&str, &str)]) -> fol_testkit::TempFixture {
    let temp = fol_testkit::TempFixture::new(&format!("fol_proof_testing_{label}"));
    fs::create_dir_all(temp.path()).expect("create temp dir");
    fs::write(temp.join("build.fol"), build_fol).expect("write build.fol");
    for (rel, body) in files {
        let p = temp.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&p, body).expect("write source");
    }
    temp
}

fn run_args(
    dir: &Path,
    args: &[&str],
) -> fol_frontend::FrontendResult<fol_frontend::FrontendCommandResult> {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    run_command_from_args_in_dir(owned, dir).map(|(_, result)| result)
}

const SINGLE_TEST_BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "demo", version = "0.1.0" });
    var graph = build.graph();
    graph.add_test({ name = "spec_test", root = "test/spec.fol" });
};
"#;

#[test]
fn proof_only_add_test_runs_without_main_and_reports_theorems() {
    let pkg = make_pkg(
        "proof_only_target",
        SINGLE_TEST_BUILD,
        &[(
            "test/spec.fol",
            r#"
fun[req = 0 <= x and x <= 1000, ens = res == x + 1] inc(x: int): int = {
    return x + 1;
};

thm inc_zero: inc(0) == 1 = prf {
    evl;
};
"#,
        )],
    );
    let result = run_args(pkg.path(), &["fol", "code", "test", "--deny-admit"])
        .expect("proof-only test target should pass");
    assert!(
        result.summary.contains("tested 1 workspace artifact(s)"),
        "unexpected summary: {}",
        result.summary
    );
    assert!(
        result.summary.contains("theorem(s) proved"),
        "expected theorem count in summary: {}",
        result.summary
    );
    assert!(
        !result
            .artifacts
            .iter()
            .any(|a| a.kind == FrontendArtifactKind::Binary),
        "proof-only target should not emit a native binary"
    );
}

#[test]
fn proof_only_test_enforces_deny_admit_and_release_profile() {
    let pkg = make_pkg(
        "deny_admit",
        SINGLE_TEST_BUILD,
        &[(
            "test/spec.fol",
            r#"
thm unproved(x: int): x == x + 1 = prf {
    admit;
};
"#,
        )],
    );
    let ok = run_args(pkg.path(), &["fol", "code", "test"])
        .expect("default test should accept admit with axiom report");
    assert!(
        ok.summary.contains("axiom:"),
        "expected axiom line in summary: {}",
        ok.summary
    );
    let err = run_args(
        pkg.path(),
        &["fol", "code", "test", "--deny-admit", "--recheck"],
    )
    .expect_err("expected --deny-admit to reject admit");
    let err_dbg = format!("{err:?}");
    assert!(
        err_dbg.contains("admit") || err_dbg.contains("V1004"),
        "unexpected deny-admit error: {err_dbg}"
    );
    let rel_err = run_args(
        pkg.path(),
        &["fol", "code", "test", "--release", "--recheck"],
    )
    .expect_err("expected --release to imply --deny-admit");
    let rel_dbg = format!("{rel_err:?}");
    assert!(
        rel_dbg.contains("admit") || rel_dbg.contains("V1004"),
        "unexpected release error: {rel_dbg}"
    );
}

#[test]
fn hybrid_test_runs_proofs_and_binary_and_supports_proof_only_flag() {
    let pkg = make_pkg(
        "hybrid_target",
        SINGLE_TEST_BUILD,
        &[(
            "test/spec.fol",
            r#"
fun[req = 0 <= x and x <= 1000, ens = res == x + 2] add2(x: int): int = {
    return x + 2;
};

thm add2_three: add2(3) == 5 = prf {
    evl;
};

pro[] main(): int = {
    if (add2(3) == 5) {
        return 0;
    } else {
        return 1;
    };
};
"#,
        )],
    );
    let proof_only = run_args(pkg.path(), &["fol", "code", "test", "--proof-only"])
        .expect("--proof-only should pass");
    assert!(proof_only.summary.contains("theorem(s) proved"));
    assert!(
        !proof_only
            .artifacts
            .iter()
            .any(|a| a.kind == FrontendArtifactKind::Binary),
        "--proof-only should skip binary compilation"
    );

    let full = run_args(pkg.path(), &["fol", "code", "test"])
        .expect("hybrid test should verify proofs and run binary");
    assert!(full.summary.contains("theorem(s) proved"));
    assert!(
        full.artifacts
            .iter()
            .any(|a| a.kind == FrontendArtifactKind::Binary),
        "hybrid test should compile and run native binary"
    );
}

#[test]
fn test_fuzz_catches_broken_contract_and_passes_valid_contract() {
    let broken = make_pkg(
        "fuzz_broken",
        SINGLE_TEST_BUILD,
        &[(
            "test/spec.fol",
            r#"
fun[req = lo <= hi, ens = lo <= res and res <= hi] broken_clamp(x: int, lo: int, hi: int): int = {
    when(x < lo) { case(true) { return hi; } * { return x; } }
};
"#,
        )],
    );
    let err = run_args(broken.path(), &["fol", "code", "test", "--fuzz=32"])
        .expect_err("expected --fuzz to catch broken contract");
    let rendered = format!("{err:?}");
    assert!(
        rendered.contains("counterexample") || err.to_string().contains("counterexample"),
        "expected counterexample diagnostic, got: {err} / {rendered}"
    );

    let valid = make_pkg(
        "fuzz_valid",
        SINGLE_TEST_BUILD,
        &[(
            "test/spec.fol",
            r#"
fun[req = lo <= hi, ens = lo <= res and res <= hi] good_clamp(x: int, lo: int, hi: int): int = {
    when(x < lo) {
        case(true) { return lo; }
        * {
            when(x > hi) {
                case(true) { return hi; }
                * { return x; }
            }
        }
    }
};
"#,
        )],
    );
    let ok = run_args(
        valid.path(),
        &["fol", "code", "test", "--fuzz=32", "--proof-only"],
    )
    .expect("expected valid contract to pass --fuzz and proof check");
    assert!(
        ok.summary.contains("fuzz checked"),
        "expected fuzz sample count in summary: {}",
        ok.summary
    );
    assert!(
        ok.summary.contains("theorem(s) proved"),
        "expected theorem count in summary: {}",
        ok.summary
    );
}

#[test]
fn empty_test_without_main_or_proofs_still_errors() {
    let pkg = make_pkg(
        "empty_no_main",
        SINGLE_TEST_BUILD,
        &[(
            "test/spec.fol",
            "fun helper(x: int): int = { return x; };\n",
        )],
    );
    let err = run_args(pkg.path(), &["fol", "code", "test"])
        .expect_err("expected empty test target without main or proofs to fail");
    assert!(
        err.to_string().contains("runnable entry"),
        "unexpected error: {err}"
    );
}

#[test]
fn proof_tool_goals_and_axioms_emit_structured_json() {
    let pkg = make_pkg(
        "proof_json",
        SINGLE_TEST_BUILD,
        &[(
            "test/spec.fol",
            "thm ok(p: prp): p -> p = prf {\n    fix h;\n    qed h;\n};\n",
        )],
    );
    let goals_res = run_args(
        pkg.path(),
        &[
            "fol",
            "tool",
            "proof",
            "goals",
            "test/spec.fol:3:5",
            "--output",
            "json",
        ],
    )
    .expect("proof goals --output json should succeed");
    let goals_json: fol_json::Value =
        fol_json::from_str(goals_res.payload.as_deref().expect("json payload"))
            .expect("goals payload must be valid JSON");
    assert_eq!(goals_json["line"].as_u64(), Some(3));
    assert_eq!(goals_json["column"].as_u64(), Some(5));
    assert!(
        goals_json["goals"]
            .as_array()
            .is_some_and(|g| !g.is_empty()),
        "expected non-empty JSON goals: {goals_json}"
    );

    let axioms_res = run_args(
        pkg.path(),
        &["fol", "tool", "proof", "axioms", "ok", "--output", "json"],
    )
    .expect("proof axioms --output json should succeed");
    let axioms_json: fol_json::Value =
        fol_json::from_str(axioms_res.payload.as_deref().expect("json payload"))
            .expect("axioms payload must be valid JSON");
    let arr = axioms_json.as_array().expect("axioms JSON must be array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["status"].as_str(), Some("proved"));
}
