mod rsupport;

use std::path::Path;

use fol_proof::front::{check, ProofOptions};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fol_proof_cw_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn check_src_with_cache(
    dir: &Path,
    src: &str,
    cache_path: &Path,
) -> fol_proof::front::ProofOutcome {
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

    assert!(
        v_helper.accepted && !v_helper.cached,
        "helper::spec must re-prove: {v_helper:?}"
    );
    assert!(
        v_caller.accepted && v_caller.cached,
        "caller::spec must stay cached: {v_caller:?}"
    );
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
    assert_eq!(
        seq_summary, par_summary,
        "parallel verdict order/status must match sequential"
    );
    assert_eq!(seq.diagnostics.len(), par.diagnostics.len());
    assert_eq!(seq.diagnostics.len(), 1);
    assert!(par.diagnostics[0].error.decl.ends_with("t7_bad"));
    assert!(par.diagnostics[0].counterexample.is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn call_site_req_enforcement_and_preconditioned_proof_opt_clone_dispatch() {
    let dir = temp_dir("call_reqs");
    let src = r#"
fun[exp, req = a > -1000 and a < 1000 and b > -1000 and b < 1000, ens = true] get4(a: int, b: int): int = {
    var xs: arr[int, 4] = { a, b, 30, 40 };
    return xs[0] + xs[1];
};

fun[exp, req = a > -1000 and a < 1000, ens = true] safe_div(a: int): int = {
    return a / 3;
};

fun[exp] verified_caller(a: int, b: int): int = {
    if (a > -1000 and a < 1000 and b > -1000 and b < 1000) {
        return get4(a, b);
    } else {
        return 0;
    };
};

fun[exp] const_caller(): int = {
    return get4(10, 20) + safe_div(42);
};

pro[exp] guarded_in_pro(a: int, b: int): int = {
    .echo(a);
    if (a > -1000 and a < 1000 and b > -1000 and b < 1000) {
        return get4(a, b);
    } else {
        return 0;
    };
};

pro[] main(): int = {
    return verified_caller(10, 20) + const_caller() + guarded_in_pro(10, 20);
};
"#;
    let file = dir.join("main.fol");
    std::fs::write(&file, src).expect("write fol source");
    let (input, lowered) = rsupport::front_path(&file).expect("front_path");
    let mut lowered = lowered.expect("lower");

    // 1. Default check (no flags): all guarded/constant callers pass and enter verified_call_sites.
    let out = check(&input, Some(&lowered), &ProofOptions::default());
    assert!(out.is_ok(), "default check failed: {:?}", out.diagnostics);
    assert!(
        out.verified_guarded_routines
            .keys()
            .any(|p| p.ends_with("get4")),
        "expected get4 in verified_guarded_routines: {:?}",
        out.verified_guarded_routines
    );
    assert!(
        out.verified_guarded_routines
            .keys()
            .any(|p| p.ends_with("safe_div")),
        "expected safe_div in verified_guarded_routines: {:?}",
        out.verified_guarded_routines
    );
    assert!(
        out.verified_call_sites
            .keys()
            .any(|k| k.ends_with("verified_caller")),
        "expected verified_caller in verified_call_sites: {:?}",
        out.verified_call_sites
    );
    assert!(
        out.verified_call_sites
            .keys()
            .any(|k| k.ends_with("const_caller")),
        "expected const_caller in verified_call_sites: {:?}",
        out.verified_call_sites
    );
    assert!(
        out.verified_call_sites
            .keys()
            .any(|k| k.ends_with("guarded_in_pro")),
        "expected guarded_in_pro in verified_call_sites: {:?}",
        out.verified_call_sites
    );

    // 2. Apply release proof optimization: the verified clones run unchecked, the
    //    exported routines stay checked, and verified callers call the clones.
    lowered.mark_proven_safe_workspace(
        &out.verified_total_routines,
        &out.verified_guarded_routines,
        &out.verified_call_sites,
    );
    let routines = &lowered.entry_package().routine_decls;
    let named = |name: &str| {
        let found = routines.values().find(|it| it.name == name);
        found.unwrap_or_else(|| panic!("routine {name}"))
    };
    for name in ["get4", "safe_div"] {
        assert!(named(name).proven_safe_instrs.is_empty(), "{name}");
        let clone = named(&format!("{name}__fol_verified"));
        assert!(!clone.proven_safe_instrs.is_empty(), "{name}");
    }
    for (caller, callee) in [
        ("verified_caller", "get4"),
        ("const_caller", "safe_div"),
        ("guarded_in_pro", "get4"),
    ] {
        let clone = named(&format!("{callee}__fol_verified")).id;
        let calls_clone = named(caller).instructions.iter().any(|instr| {
            matches!(&instr.kind, fol_lower::LoweredInstrKind::Call { callee, .. } if *callee == clone)
        });
        assert!(calls_clone, "{caller} calls the verified {callee}");
    }
    let config = fol_backend::BackendConfig::default();
    let names = rsupport::object_names(&lowered, &config, "fol_rt_");
    assert!(!names.is_empty(), "the marked workspace compiles");

    // 3. Default check (no flags) rejects unverified call sites with V1008.
    let unverified_src = r#"
fun[exp, req = a > -1000 and a < 1000 and b > -1000 and b < 1000, ens = true] get4(a: int, b: int): int = {
    var xs: arr[int, 4] = { a, b, 30, 40 };
    return xs[0] + xs[1];
};

pro[exp] unverified_caller(a: int, b: int): int = {
    .echo(a);
    return get4(a, b);
};
"#;
    let file_unv = dir.join("unverified.fol");
    std::fs::write(&file_unv, unverified_src).expect("write unverified");
    let (in_unv, low_unv) = rsupport::front_path(&file_unv).expect("front unverified");
    let low_unv = low_unv.expect("lower unverified");
    let out_unv = check(&in_unv, Some(&low_unv), &ProofOptions::default());
    assert!(
        !out_unv.is_ok(),
        "default check must reject unverified_caller -> get4"
    );
    assert!(
        out_unv
            .diagnostics
            .iter()
            .any(|d| d.error.decl.contains("unverified_caller") && d.error.decl.contains("get4")),
        "expected V1008 citing unverified_caller -> get4, got: {:?}",
        out_unv.diagnostics
    );

    // 4. Negative soundness test: mutating `a` AFTER the `if` branch must fail by default!
    let mutated_src = r#"
fun[exp, req = a > -1000 and a < 1000, ens = true] safe_div(a: int): int = {
    return a / 3;
};

pro[exp] mutated_after_guard(a0: int): int = {
    var[mut] a: int = a0;
    .echo(a);
    if (a > -1000 and a < 1000) {
        a = a + 5000;
        return safe_div(a);
    } else {
        return 0;
    };
};
"#;
    let file2 = dir.join("mutated.fol");
    std::fs::write(&file2, mutated_src).expect("write mutated");
    let (in2, low2) = rsupport::front_path(&file2).expect("front mutated");
    let low2 = low2.expect("lower mutated");
    let out2 = check(&in2, Some(&low2), &ProofOptions::default());
    assert!(
        !out2
            .verified_call_sites
            .keys()
            .any(|k| k.ends_with("mutated_after_guard")),
        "mutating a after guard must NEVER enter verified_call_sites!"
    );
    assert!(
        !out2.is_ok(),
        "default check must reject mutated_after_guard"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prelude_cache_roundtrip_matches_fresh_build_and_recovers_from_corruption() {
    let dir = temp_dir("prelude_cache");
    std::env::set_var("FOL_PRELUDE_CACHE_DIR", &dir);
    std::env::remove_var("FOL_NO_PRELUDE_CACHE");

    let fresh = fol_proof::prelude::build_for_fresh(64).expect("fresh prelude");
    let first = fol_proof::prelude::build_for(64).expect("populate cache");
    let cached = fol_proof::prelude::build_for(64).expect("load from cache");

    assert_eq!(fresh.prelude_len, first.prelude_len);
    assert_eq!(fresh.prelude_len, cached.prelude_len);
    assert_eq!(fresh.engine.emitted.len(), cached.engine.emitted.len());
    assert_eq!(fresh.engine.heights.len(), cached.engine.heights.len());
    assert_eq!(
        fresh.engine.globals.info.len(),
        cached.engine.globals.info.len()
    );
    assert_eq!(
        fresh.engine.globals.fingerprints,
        cached.engine.globals.fingerprints
    );
    let render_vec =
        |s: &fol_proof::session::Session, names: &[fol_kernel::NameId]| -> Vec<String> {
            names
                .iter()
                .map(|&n| s.engine.k.store.render_name(n))
                .collect()
        };
    assert_eq!(
        render_vec(&fresh, &fresh.engine.globals.order),
        render_vec(&cached, &cached.engine.globals.order)
    );
    assert_eq!(
        render_vec(&fresh, &fresh.engine.globals.smp),
        render_vec(&cached, &cached.engine.globals.smp)
    );
    assert_eq!(
        render_vec(&fresh, &fresh.engine.globals.instances),
        render_vec(&cached, &cached.engine.globals.instances)
    );

    let cache_files: Vec<_> = std::fs::read_dir(&dir)
        .expect("read cache dir")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    assert_eq!(cache_files.len(), 1, "expected 1 prelude cache file");

    std::fs::write(&cache_files[0], "FOL_PRELUDE_CACHE_V1\nCORRUPTED\n").expect("corrupt cache");
    let recovered = fol_proof::prelude::build_for(64).expect("recover from corrupt cache");
    assert_eq!(recovered.prelude_len, fresh.prelude_len);

    std::env::remove_var("FOL_PRELUDE_CACHE_DIR");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bodies_and_proofs_of_others_leave_a_cached_proof_alone() {
    let dir = temp_dir("surface_cache");
    let cache = dir.join("verdicts.cache");
    let source = |body: &str, script: &str| {
        format!(
            r#"
fun[] helper(x: int): int = {{
    {body}
}};

fun[] caller(x: int): int = {{
    return helper(x);
}};

thm calls(x: int): caller(x) == caller(x) = prf {{
    rfl;
}};

thm small(x: int): 0 <= x -> 0 <= x = prf {{
    {script}
}};

thm cites(x: int): 0 <= x -> 0 <= x = prf {{
    qed small(x);
}};
"#
        )
    };
    let states = |out: &fol_proof::front::ProofOutcome| -> Vec<(String, bool, bool)> {
        let verdicts = out.verdicts.iter();
        let mut states: Vec<_> = verdicts
            .map(|v| {
                let name = v.path.rsplit("::").next().unwrap().to_string();
                (name, v.accepted, v.cached)
            })
            .collect();
        states.sort();
        states
    };
    let state = |name: &str, cached| (name.to_string(), true, cached);

    let first = check_src_with_cache(&dir, &source("return x;", "fix h; lia;"), &cache);
    assert!(first.is_ok(), "{:?}", first.diagnostics);
    assert_eq!(
        states(&first),
        [
            state("calls", false),
            state("cites", false),
            state("small", false)
        ]
    );

    let changed = source("var y: int = x; return y;", "fix h; qed h;");
    let second = check_src_with_cache(&dir, &changed, &cache);
    assert!(second.is_ok(), "{:?}", second.diagnostics);
    assert_eq!(
        states(&second),
        [
            state("calls", true),
            state("cites", true),
            state("small", false)
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}
