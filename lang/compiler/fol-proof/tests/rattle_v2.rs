mod rsupport;

use std::path::Path;

use fol_proof::front::{check, ProofOptions};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fol_rattle_v2_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn check_src_with_cache(dir: &Path, src: &str, cache_path: &Path) -> fol_proof::front::ProofOutcome {
    let file = dir.join("main.fol");
    std::fs::write(&file, src).expect("write fol source");
    let (input, lowered) = rsupport::front_path(&file).expect("front_path");
    let lowered = lowered.expect("lower");
    let opts = ProofOptions {
        cache_path: Some(cache_path.to_path_buf()),
        ..ProofOptions::default()
    };
    check(&input, Some(&lowered), &opts)
}

#[test]
fn spec_only_cache_hits_on_callee_body_refactor_and_invalidates_on_unfold_or_spec_change() {
    let dir = temp_dir("spec_cache");
    let cache = dir.join("verdicts.cache");

    let v1 = r#"
fun[exp, req = 0 <= x and x <= 1000, ens = res >= x] helper(x: int): int = {
    return x + 1;
};

fun[exp, req = 0 <= x and x <= 1000, ens = res >= x] caller(x: int): int = {
    return helper(x);
};

thm downstream_opaque(x: int): 0 <= x and x <= 1000 -> helper(x) >= x = prf {
    fix h;
    lia;
};

thm downstream_unfolded(x: int): 0 <= x and x <= 1000 -> helper(x) == x + 1 = prf {
    fix h;
    unf helper;
    lia;
};
"#;

    let out1 = check_src_with_cache(&dir, v1, &cache);
    assert!(out1.is_ok(), "v1 failed: {:?}", out1.diagnostics);
    assert!(out1.verdicts.iter().all(|v| v.accepted && !v.cached));

    // Refactor `helper` body (`x + 1` -> `x + 2`) while keeping `req`/`ens` identical.
    // `helper::spec` re-proves; `caller::spec` and `downstream_opaque` stay cache hits;
    // `downstream_unfolded` explicitly unfolds `helper` so it must miss cache and fail.
    let v2 = r#"
fun[exp, req = 0 <= x and x <= 1000, ens = res >= x] helper(x: int): int = {
    return x + 2;
};

fun[exp, req = 0 <= x and x <= 1000, ens = res >= x] caller(x: int): int = {
    return helper(x);
};

thm downstream_opaque(x: int): 0 <= x and x <= 1000 -> helper(x) >= x = prf {
    fix h;
    lia;
};

thm downstream_unfolded(x: int): 0 <= x and x <= 1000 -> helper(x) == x + 1 = prf {
    fix h;
    unf helper;
    lia;
};
"#;

    let out2 = check_src_with_cache(&dir, v2, &cache);
    let v_helper = out2
        .verdicts
        .iter()
        .find(|v| v.path.ends_with("helper::spec"))
        .expect("helper::spec verdict");
    let v_caller = out2
        .verdicts
        .iter()
        .find(|v| v.path.ends_with("caller::spec"))
        .expect("caller::spec verdict");
    let v_opaque = out2
        .verdicts
        .iter()
        .find(|v| v.path.ends_with("downstream_opaque"))
        .expect("downstream_opaque verdict");
    let v_unfolded = out2
        .verdicts
        .iter()
        .find(|v| v.path.ends_with("downstream_unfolded"))
        .expect("downstream_unfolded verdict");

    assert!(v_helper.accepted && !v_helper.cached, "helper::spec must re-prove: {v_helper:?}");
    assert!(v_caller.accepted && v_caller.cached, "caller::spec must stay cached: {v_caller:?}");
    assert!(
        v_opaque.accepted && v_opaque.cached,
        "downstream_opaque must stay cached across callee body refactor: {v_opaque:?}"
    );
    assert!(
        !v_unfolded.accepted && !v_unfolded.cached,
        "downstream_unfolded must invalidate and fail: {v_unfolded:?}"
    );

    // Weaken `helper`'s `ens` contract (`res >= x` -> `res >= 0`): now `caller::spec`
    // and `downstream_opaque` must invalidate their cache and re-check (failing).
    let v3 = r#"
fun[exp, req = 0 <= x and x <= 1000, ens = res >= 0] helper(x: int): int = {
    return x + 2;
};

fun[exp, req = 0 <= x and x <= 1000, ens = res >= x] caller(x: int): int = {
    return helper(x);
};

thm downstream_opaque(x: int): 0 <= x and x <= 1000 -> helper(x) >= x = prf {
    fix h;
    lia;
};
"#;

    let out3 = check_src_with_cache(&dir, v3, &cache);
    let v3_caller = out3
        .verdicts
        .iter()
        .find(|v| v.path.ends_with("caller::spec"))
        .expect("v3 caller::spec");
    let v3_opaque = out3
        .verdicts
        .iter()
        .find(|v| v.path.ends_with("downstream_opaque"))
        .expect("v3 downstream_opaque");
    assert!(
        !v3_caller.accepted && !v3_caller.cached,
        "changing helper's ens must invalidate caller::spec: {v3_caller:?}"
    );
    assert!(
        !v3_opaque.accepted && !v3_opaque.cached,
        "changing helper's ens must invalidate downstream_opaque: {v3_opaque:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parallel_waves_match_sequential_verdicts_and_diagnostics_deterministically() {
    let dir = temp_dir("parallel_waves");
    let src = r#"
fun[exp, req = 0 <= x and x <= 1000, ens = res == x + 1] inc1(x: int): int = { return x + 1; };
fun[exp, req = 0 <= x and x <= 1000, ens = res == x + 2] inc2(x: int): int = { return x + 2; };
fun[exp, req = 0 <= x and x <= 1000, ens = res == x + 3] inc3(x: int): int = { return x + 3; };
fun[exp, req = 0 <= x and x <= 1000, ens = res == x + 4] inc4(x: int): int = { return x + 4; };
fun[exp, req = 0 <= x and x <= 500, ens = res == x + 5] chain(x: int): int = { return inc2(inc3(x)); };

thm t1(a: int, b: int): a > -1000 and a < 1000 and b > -1000 and b < 1000 -> a + b == b + a = prf { fix h; lia; };
thm t2(a: int): a > 0 and a < 1000 -> inc1(a) > a = prf { fix h; lia; };
thm t3(a: int): a > 0 and a < 1000 -> inc2(a) > inc1(a) = prf { fix h; lia; };
thm t4(a: int): a > 0 and a < 1000 -> inc3(a) > inc2(a) = prf { fix h; lia; };
thm t5(a: int): a > 0 and a < 1000 -> inc4(a) > inc3(a) = prf { fix h; lia; };
thm t6(a: int): a > 0 and a < 500 -> chain(a) == a + 5 = prf { fix h; lia; };
thm t7_bad(a: int): a > 0 and a < 1000 -> a + 1 < a = prf { fix h; lia; };
thm t8(a: int): a > 0 and a < 1000 -> inc4(a) == a + 4 = prf { fix h; lia; };
"#;
    let file = dir.join("main.fol");
    std::fs::write(&file, src).expect("write fol source");
    let (input, lowered) = rsupport::front_path(&file).expect("front_path");
    let lowered = lowered.expect("lower");

    std::env::set_var("FOL_PROOF_JOBS", "1");
    let seq = check(&input, Some(&lowered), &ProofOptions::default());

    std::env::set_var("FOL_PROOF_JOBS", "4");
    let par = check(&input, Some(&lowered), &ProofOptions::default());
    std::env::remove_var("FOL_PROOF_JOBS");

    let seq_summary: Vec<(String, bool, bool)> = seq
        .verdicts
        .iter()
        .map(|v| (v.path.clone(), v.accepted, v.cached))
        .collect();
    let par_summary: Vec<(String, bool, bool)> = par
        .verdicts
        .iter()
        .map(|v| (v.path.clone(), v.accepted, v.cached))
        .collect();
    assert_eq!(seq_summary, par_summary, "parallel verdict order/status must match sequential");
    assert_eq!(seq.diagnostics.len(), par.diagnostics.len());
    assert_eq!(seq.diagnostics.len(), 1);
    assert!(par.diagnostics[0].error.decl.ends_with("t7_bad"));
    assert!(par.diagnostics[0].counterexample.is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

