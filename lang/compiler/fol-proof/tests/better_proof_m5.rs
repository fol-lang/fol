//! End-to-end tests for BETTER_PROOF M5.2: opt-in proof-guided overflow check
//! elision (`--proof-opt`). The compiled object drops its checks ONLY for unconditionally total routines with accepted, axiom-free, admit-free proofs.

mod rsupport;

use std::collections::BTreeSet;

use fol_proof::front::{check, ProofOptions};

const OVERFLOW: &str = "fol_rt_panic_overflow";
const BOUNDS: &str = "fol_rt_panic_bounds";

/// The proof outcome of `source` and the runtime names its object uses, and
/// the lowered workspace it was built from.
fn compiled(
    name: &str,
    source: &str,
    proof_opt: bool,
) -> (
    fol_proof::front::ProofOutcome,
    BTreeSet<String>,
    fol_lower::LoweredWorkspace,
) {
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
    let config = fol_backend::BackendConfig {
        build_profile: fol_backend::BackendBuildProfile::Debug,
        ..Default::default()
    };
    let names = rsupport::object_names(&lowered, &config, "fol_rt_");
    (outcome, names, lowered)
}

#[test]
fn m5_proof_opt_elides_overflow_checks_only_for_axiom_free_total_proofs() {
    let proven_src = r#"
fun[exp] safe_bump(x: int, y: int): int = {
    if (x < y) {
        return x + 1;
    } else {
        return 0;
    };
};

thm safe_bump_total(x: int, y: int): .ret(safe_bump(x, y)) = prf {
    unf safe_bump;
    lia;
};

fun[] main(n: int): int = {
    return safe_bump(n, 9);
};
"#;

    // Without `--proof-opt`: checked `+`.
    let (out_no_opt, names_no_opt, _) = compiled("m5_no_opt", proven_src, false);
    assert!(out_no_opt.is_ok(), "{:?}", out_no_opt.diagnostics);
    assert!(
        names_no_opt.contains(OVERFLOW),
        "must keep the overflow check without --proof-opt: {names_no_opt:?}"
    );

    // With `--proof-opt` and accepted axiom-free proof: unchecked `+`.
    let (out_opt, names_opt, _) = compiled("m5_with_opt", proven_src, true);
    assert!(out_opt.is_ok(), "{:?}", out_opt.diagnostics);
    assert!(
        !out_opt.verified_total_routines.is_empty(),
        "expected safe_bump in verified_total_routines"
    );
    assert!(
        !names_opt.contains(OVERFLOW),
        "expected no overflow check with --proof-opt and axiom-free total proof: {names_opt:?}"
    );

    // With `admit;` (depends on `Proof::admit`): MUST NOT elide overflow checks!
    let admitted_src = proven_src.replace("unf safe_bump;\n    lia;", "admit;");
    let (out_admit, names_admit, _) = compiled("m5_admit_opt", &admitted_src, true);
    assert!(out_admit.is_ok(), "{:?}", out_admit.diagnostics);
    assert!(
        out_admit.verified_total_routines.is_empty(),
        "admitted theorem must NEVER enter verified_total_routines"
    );
    assert!(
        names_admit.contains(OVERFLOW),
        "admitted proof must revert to checked `+`: {names_admit:?}"
    );

    // With `thm[axm]`: MUST NOT elide overflow checks!
    let axiom_src = r#"
fun[exp] safe_bump(x: int, y: int): int = {
    if (x < y) {
        return x + 1;
    } else {
        return 0;
    };
};

thm[axm] safe_bump_total(x: int, y: int): .ret(safe_bump(x, y));

fun[] main(n: int): int = {
    return safe_bump(n, 9);
};
"#;
    let (out_axm, names_axm, _) = compiled("m5_axm_opt", axiom_src, true);
    assert!(out_axm.is_ok(), "{:?}", out_axm.diagnostics);
    assert!(
        out_axm.verified_total_routines.is_empty(),
        "thm[axm] must NEVER enter verified_total_routines"
    );
    assert!(
        names_axm.contains(OVERFLOW),
        "thm[axm] must revert to checked `+`: {names_axm:?}"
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

#[test]
fn m1_proof_opt_v2_elides_div_mod_and_bounds_only_for_unconditional_total_proofs() {
    let src = r#"
fun[exp] safe_div_mod(a: int): int = {
    if (a > -1000 and a < 1000) {
        return (a / 3) + (a % 3);
    } else {
        return 0;
    };
};

thm safe_div_mod_total(a: int): .ret(safe_div_mod(a)) = prf {
    unf safe_div_mod;
    lia;
};

fun[exp] safe_vec_rw(a: int, b: int): int = {
    if (a > -1000 and a < 1000 and b > -1000 and b < 1000) {
        var[mut] xs: vec[int] = { a, b };
        xs[1] = a;
        return xs[0] + xs[1];
    } else {
        return 0;
    };
};

thm safe_vec_rw_total(a: int, b: int): .ret(safe_vec_rw(a, b)) = prf {
    unf safe_vec_rw;
    lia;
};

fun[exp] cond_div(a: int): int = {
    return a / 2;
};

thm cond_div_guarded(a: int): a > -1000 and a < 1000 -> .ret(cond_div(a)) = prf {
    fix h;
    unf cond_div;
    lia;
};

fun[] main(): int = {
    return safe_div_mod(17) + safe_vec_rw(10, 20) + cond_div(10);
};
"#;

    let (out_no_opt, names_no_opt, _) = compiled("m1_v2_no_opt", src, false);
    assert!(out_no_opt.is_ok(), "{:?}", out_no_opt.diagnostics);
    assert!(
        names_no_opt.contains(BOUNDS),
        "bounds checks must stay without --proof-opt: {names_no_opt:?}"
    );

    let (out_opt, names_opt, marked) = compiled("m1_v2_with_opt", src, true);
    assert!(out_opt.is_ok(), "{:?}", out_opt.diagnostics);
    assert!(
        out_opt
            .verified_total_routines
            .keys()
            .any(|p| p.ends_with("safe_div_mod")),
        "expected safe_div_mod in verified_total_routines: {:?}",
        out_opt.verified_total_routines
    );
    assert!(
        out_opt
            .verified_total_routines
            .keys()
            .any(|p| p.ends_with("safe_vec_rw")),
        "expected safe_vec_rw in verified_total_routines: {:?}",
        out_opt.verified_total_routines
    );
    assert!(
        !out_opt
            .verified_total_routines
            .keys()
            .any(|p| p.ends_with("cond_div")),
        "conditional theorem with Prop precondition must NOT enter verified_total_routines"
    );
    assert!(
        !names_opt.contains(BOUNDS),
        "expected unchecked vec read/write in safe_vec_rw: {names_opt:?}"
    );

    let marks = |name: &str| {
        let mut routines = marked.entry_package().routine_decls.values();
        let routine = routines.find(|it| it.name == name).expect("routine");
        let binary = |instr: &fol_lower::LoweredInstr| match &instr.kind {
            fol_lower::LoweredInstrKind::BinaryOp { op, .. } => Some(format!("{op:?}")),
            _ => None,
        };
        let proven =
            |instr: &&fol_lower::LoweredInstr| routine.proven_safe_instrs.contains_key(&instr.id);
        routine
            .instructions
            .iter()
            .filter(proven)
            .filter_map(binary)
            .collect::<Vec<_>>()
    };
    let safe = marks("safe_div_mod");
    assert!(
        ["Div", "Mod"]
            .iter()
            .all(|op| safe.iter().any(|it| it == op)),
        "expected unchecked div/mod in safe_div_mod: {safe:?}"
    );
    let guarded = marks("cond_div");
    assert!(
        guarded.is_empty(),
        "cond_div (preconditioned) must stay checked: {guarded:?}"
    );
}

#[test]
fn every_removed_check_names_an_accepted_theorem() {
    let source = r#"
fun[exp] safe_bump(x: int, y: int): int = {
    if (x < y) {
        return x + 1;
    } else {
        return 0;
    };
};

thm safe_bump_total(x: int, y: int): .ret(safe_bump(x, y)) = prf {
    unf safe_bump;
    lia;
};

thm guessed(x: int, y: int): .ret(safe_bump(x, y)) = prf { admit; };

fun[] main(n: int): int = {
    return safe_bump(n, 9) + 1;
};
"#;
    let (mut outcome, _, mut lowered) = compiled("m5_witness", source, false);
    assert!(outcome.is_ok(), "{:?}", outcome.diagnostics);
    let untouched = lowered.clone();
    outcome
        .remove_checks(&mut lowered, false)
        .expect("the theorem is accepted");
    let relied_on = lowered.theorems_relied_on();
    let relied_on: Vec<_> = relied_on.into_iter().collect();
    let theorem = outcome.verified_total_routines.values().next();
    let theorem = theorem.expect("safe_bump is total").clone();
    assert!(theorem.ends_with("::safe_bump_total"), "{theorem}");
    assert_eq!(relied_on, [(theorem.as_str(), "safe_bump")]);
    let shown = fol_lower::render_lowered_workspace(&lowered);
    let unchecked: Vec<&str> = shown
        .lines()
        .filter(|line| line.contains("unchecked by"))
        .collect();
    assert_eq!(unchecked.len(), 1, "{shown}");
    assert!(
        unchecked[0].contains(&format!("theorem {theorem}")),
        "{shown}"
    );

    for made_up in [
        theorem.replace("safe_bump_total", "guessed"),
        "no::such".to_string(),
    ] {
        let mut lowered = untouched.clone();
        for known in outcome.verified_total_routines.values_mut() {
            known.clone_from(&made_up);
        }
        let error = outcome.remove_checks(&mut lowered, false).unwrap_err();
        assert!(
            error.contains(&made_up) && error.contains("not proved"),
            "{error}"
        );
    }
}
