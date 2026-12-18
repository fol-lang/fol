//! End-to-end tests for BETTER_PROOF M5.2: opt-in proof-guided overflow check
//! elision (`--proof-opt`), emitting safe `wrapping_add`/`wrapping_sub`/`wrapping_mul`
//! ONLY for unconditionally total routines with accepted, axiom-free, admit-free proofs.

mod rsupport;

use fol_proof::front::{check, ProofOptions};

fn emit_rust(
    name: &str,
    source: &str,
    proof_opt: bool,
) -> (fol_proof::front::ProofOutcome, String) {
    let temp = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("write");
    let (input, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut lowered = lowered.expect("lower");
    let outcome = check(&input, Some(&lowered), &ProofOptions::default());
    if proof_opt {
        lowered.mark_proven_safe_routines(&outcome.verified_total_routines);
    }
    let session = fol_backend::BackendSession::new(lowered);
    let rust_text = match fol_backend::emit_generated_crate_skeleton(&session).expect("emit") {
        fol_backend::BackendArtifact::RustSourceCrate { files, .. } => files
            .into_iter()
            .filter(|f| f.path.ends_with("root.rs"))
            .map(|f| f.contents)
            .collect::<Vec<_>>()
            .join("\n"),
        other => panic!("expected RustSourceCrate, got {other:?}"),
    };
    (outcome, rust_text)
}

#[test]
fn m5_proof_opt_elides_overflow_checks_only_for_axiom_free_total_proofs() {
    let proven_src = r#"
fun[exp] safe_bump(x: int): int = {
    if (x < 1000 and x > -1000) {
        return x + 1;
    } else {
        return 0;
    };
};

thm safe_bump_total(x: int): .ret(safe_bump(x)) = prf {
    unf safe_bump;
    lia;
};

fun[] main(): int = {
    return safe_bump(5);
};
"#;

    // Without `--proof-opt`: checked `+`, no `wrapping_add`.
    let (out_no_opt, rust_no_opt) = emit_rust("m5_no_opt", proven_src, false);
    assert!(out_no_opt.is_ok(), "{:?}", out_no_opt.diagnostics);
    assert!(
        !rust_no_opt.contains("wrapping_add"),
        "must not emit wrapping_add without --proof-opt:\n{rust_no_opt}"
    );

    // With `--proof-opt` and accepted axiom-free proof: emits safe `wrapping_add` (zero `unsafe`).
    let (out_opt, rust_opt) = emit_rust("m5_with_opt", proven_src, true);
    assert!(out_opt.is_ok(), "{:?}", out_opt.diagnostics);
    assert!(
        !out_opt.verified_total_routines.is_empty(),
        "expected safe_bump in verified_total_routines"
    );
    assert!(
        rust_opt.contains(".wrapping_add("),
        "expected wrapping_add with --proof-opt and axiom-free total proof:\n{rust_opt}"
    );
    assert!(
        !rust_opt.contains("unsafe"),
        "proof-guided elision must stay 100% safe Rust:\n{rust_opt}"
    );

    // With `admit;` (depends on `Proof::admit`): MUST NOT elide overflow checks!
    let admitted_src = proven_src.replace("unf safe_bump;\n    lia;", "admit;");
    let (out_admit, rust_admit) = emit_rust("m5_admit_opt", &admitted_src, true);
    assert!(out_admit.is_ok(), "{:?}", out_admit.diagnostics);
    assert!(
        out_admit.verified_total_routines.is_empty(),
        "admitted theorem must NEVER enter verified_total_routines"
    );
    assert!(
        !rust_admit.contains("wrapping_add"),
        "admitted proof must revert to checked `+`:\n{rust_admit}"
    );

    // With `thm[axm]`: MUST NOT elide overflow checks!
    let axiom_src = r#"
fun[exp] safe_bump(x: int): int = {
    if (x < 1000 and x > -1000) {
        return x + 1;
    } else {
        return 0;
    };
};

thm[axm] safe_bump_total(x: int): .ret(safe_bump(x));

fun[] main(): int = {
    return safe_bump(5);
};
"#;
    let (out_axm, rust_axm) = emit_rust("m5_axm_opt", axiom_src, true);
    assert!(out_axm.is_ok(), "{:?}", out_axm.diagnostics);
    assert!(
        out_axm.verified_total_routines.is_empty(),
        "thm[axm] must NEVER enter verified_total_routines"
    );
    assert!(
        !rust_axm.contains("wrapping_add"),
        "thm[axm] must revert to checked `+`:\n{rust_axm}"
    );
}

#[test]
fn p0_03_asm_fallback_refused_by_reflection() {
    let src = r#"
asm safe_asm(x: int[64]): int[64] = {
    x86_64 = {
        mov $ret, $x;
        ret;
    };
    fallback = {
        if (x < 100 and x > -100) {
            return x + 1;
        } else {
            return 0;
        };
    };
};

thm safe_asm_total(x: int): .ret(safe_asm(x)) = prf {
    unf safe_asm;
    lia;
};

fun[] main(): int = {
    return safe_asm(5);
};
"#;
    let temp = fol_testkit::TempFixture::new("p0_03_asm_fallback");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, src).expect("write");
    let (input, lowered) = rsupport::front_path(&file).expect("front");
    let lowered = lowered.expect("lower");
    let outcome = check(&input, Some(&lowered), &ProofOptions::default());
    assert!(
        !outcome.is_ok(),
        "expected asm fallback reflection to be rejected"
    );
    assert!(
        outcome.diagnostics.iter().any(|d| d
            .error
            .to_string()
            .contains("assembly routines cannot be reflected from fallback bodies")),
        "expected asm refusal diagnostic, got: {:?}",
        outcome.diagnostics
    );
    assert!(
        outcome.verified_total_routines.is_empty(),
        "asm routine must never enter verified_total_routines"
    );
}

#[test]
fn p0_03_proof_opt_qualifies_receiver_methods() {
    let src = r#"
typ[exp] Box: rec = { val: int };

fun[exp] add(x: int): int = {
    if (x < 100 and x > -100) {
        return x + 1;
    } else {
        return 0;
    };
};

fun[exp] (Box)add(x: int): int = {
    return self.val + x;
};

fun[exp] (Box)safe_add(x: int): int = {
    if (self.val < 100 and self.val > -100 and x < 100 and x > -100) {
        return self.val + x;
    } else {
        return 0;
    };
};

thm add_total(x: int): .ret(add(x)) = prf {
    unf add;
    lia;
};

thm box_safe_add_total(b: Box, x: int): .ret(Box::safe_add(b, x)) = prf {
    unf Box::safe_add;
    lia;
};

fun[] main(): int = {
    var b: Box = { val = 1 };
    return b.add(2) + b.safe_add(3);
};
"#;
    let temp = fol_testkit::TempFixture::new("p0_03_receiver_qual");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, src).expect("write");
    let (input, lowered) = rsupport::front_path(&file).expect("front");
    let mut lowered = lowered.expect("lower");
    let outcome = check(&input, Some(&lowered), &ProofOptions::default());
    assert!(outcome.is_ok(), "{:?}", outcome.diagnostics);

    lowered.mark_proven_safe_routines(&outcome.verified_total_routines);

    let pkg = lowered.entry_package();
    let free_add = pkg
        .routine_decls
        .values()
        .find(|r| r.name == "add" && r.receiver_type.is_none())
        .expect("free add");
    let method_add = pkg
        .routine_decls
        .values()
        .find(|r| r.name == "add" && r.receiver_type.is_some())
        .expect("method (Box)add");
    let method_safe_add = pkg
        .routine_decls
        .values()
        .find(|r| r.name == "safe_add" && r.receiver_type.is_some())
        .expect("method (Box)safe_add");

    assert!(
        !free_add.proven_safe_instrs.is_empty(),
        "proved free add should be marked proven_safe"
    );
    assert!(
        method_add.proven_safe_instrs.is_empty(),
        "unproved (Box)add must NOT be marked proven_safe"
    );
    assert!(
        !method_safe_add.proven_safe_instrs.is_empty(),
        "proved (Box)safe_add should be marked proven_safe"
    );
}
