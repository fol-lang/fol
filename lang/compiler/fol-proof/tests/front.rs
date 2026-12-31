//! The proof front end end to end: FOL source to verdicts.

mod rsupport;

use fol_proof::front::{check, ProofOptions};

fn run(rel: &str) -> fol_proof::front::ProofOutcome {
    let path = rsupport::repo_root().join(rel);
    let (input, lowered) = rsupport::front_path(&path).unwrap_or_else(|e| panic!("{rel}: {e}"));
    let lowered = lowered.ok();
    check(&input, lowered.as_ref(), &ProofOptions::default())
}

#[test]
fn acceptance_theorems_check() {
    for f in ["even_four", "zero_add", "and_swap"] {
        let out = run(&format!("test/proof/accept/{f}.fol"));
        let msgs: Vec<String> = out
            .diagnostics
            .iter()
            .map(|d| d.error.to_string())
            .collect();
        assert!(out.is_ok(), "{f}: {msgs:#?}");
        assert!(out.theorems().all(|v| v.accepted), "{f}");
    }
}

#[test]
fn the_erasure_fixture_checks() {
    let out = run("test/proof_surface/erasure_ghost");
    let msgs: Vec<String> = out
        .diagnostics
        .iter()
        .map(|d| format!("{}:{}: {}", d.line, d.column, d.error))
        .collect();
    assert!(out.is_ok(), "{msgs:#?}");
}

#[test]
fn shared_dependencies_preserve_the_exact_transitive_axiom_inventory() {
    let temp = fol_testkit::TempFixture::new("fol_proof_axiom_dag");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("dag.fol");
    std::fs::write(
        &file,
        r#"
thm[axm] seed_a(p: prp): p -> p;
thm[axm] seed_b(p: prp): p -> p;
thm left_branch(p: prp): p -> p = prf { fix h; qed seed_a(p, h); };
thm right_branch(p: prp): p -> p = prf { fix h; qed seed_b(p, seed_a(p, h)); };
thm merged(p: prp): p -> p = prf { fix h; qed left_branch(p, right_branch(p, h)); };
thm independent(p: prp): p -> p = prf { fix h; qed h; };
"#,
    )
    .expect("writes");
    let (input, lowered) = rsupport::front_path(&file).expect("resolves");
    let lowered = lowered.expect("lowers");
    let opts = ProofOptions {
        cache_path: Some(temp.join("verdicts")),
        ..ProofOptions::default()
    };
    for cached in [false, true] {
        let out = check(&input, Some(&lowered), &opts);
        assert!(out.is_ok(), "{:?}", out.diagnostics);
        let session = out.session.as_ref().unwrap();
        assert_eq!(out.theorems().count(), 6);
        for theorem in out.theorems() {
            let name = theorem.path.rsplit("::").next().unwrap();
            let expected: &[&str] = match name {
                "seed_a" | "left_branch" => &["seed_a"],
                "seed_b" => &["seed_b"],
                "right_branch" | "merged" => &["seed_a", "seed_b"],
                "independent" => &[],
                _ => panic!("unexpected theorem {name}"),
            };
            assert_eq!(theorem.axioms, session.axioms_of(&theorem.path).unwrap());
            let short: Vec<_> = theorem
                .axioms
                .iter()
                .map(|a| a.rsplit("::").next().unwrap())
                .collect();
            assert_eq!(short, expected, "{name}");
            assert_eq!(theorem.cached, cached, "{name}");
        }
    }
}

#[test]
fn loop_measures_map_to_the_ordinals_reflection_uses() {
    let path = rsupport::repo_root().join("lang/compiler/fol-proof/tests/reflect_fixtures/loops");
    let (input, lowered) = rsupport::front_path(&path).expect("the fixture resolves");
    let lowered = lowered.expect("the fixture lowers");
    assert_eq!(input.measures.len(), 4, "{:?}", input.measures);
    let opts = fol_proof::front::run::measures(&input, &lowered);
    let mut seen: Vec<(String, Vec<usize>)> = opts
        .measures
        .iter()
        .map(|(r, m)| {
            (
                r.rsplit("::").next().unwrap_or("").to_string(),
                m.keys().copied().collect(),
            )
        })
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        vec![
            ("branch_loop".to_string(), vec![0, 1]),
            ("two_loops".to_string(), vec![0, 1]),
        ]
    );
    let first = &opts
        .measures
        .iter()
        .find(|(r, _)| r.ends_with("two_loops"))
        .unwrap()
        .1[&0];
    assert!(
        format!("{first:?}").contains("\"i\""),
        "loop 0 of two_loops is the `i` loop: {first:?}"
    );
    let out = check(&input, Some(&lowered), &ProofOptions::default());
    let msgs: Vec<String> = out
        .diagnostics
        .iter()
        .map(|d| d.error.to_string())
        .collect();
    assert!(out.is_ok(), "{msgs:#?}");
    assert_eq!(out.theorems().filter(|v| v.accepted).count(), 2);
}

#[test]
fn a_changed_callee_is_seen_by_the_kernel_not_by_the_cache() {
    let temp = fol_testkit::TempFixture::new("fol_proof_callee_cache");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    let program = "fun[exp] bump(x: int): int = {\n    return x + 1;\n};\n\n\
                   fun[exp] twice(x: int): int = {\n    return bump(bump(x));\n};\n\n\
                   thm twice_one: twice(1) == 3 = prf { evl; };\n";
    std::fs::write(&file, program).expect("writes");
    let opts = ProofOptions {
        cache_path: Some(temp.join("verdicts")),
        ..ProofOptions::default()
    };
    let run = || {
        let (input, lowered) = rsupport::front_path(&file).expect("resolves");
        let lowered = lowered.expect("lowers");
        check(&input, Some(&lowered), &opts)
    };
    let cached = |o: &fol_proof::front::ProofOutcome| o.theorems().filter(|v| v.cached).count();
    let first = run();
    assert!(first.is_ok());
    assert_eq!(cached(&first), 0);
    assert_eq!(
        cached(&run()),
        1,
        "an unchanged program replays the verdict"
    );
    std::fs::write(&file, program.replace("return x + 1;", "return 1 + x;")).expect("writes");
    let after = run();
    assert!(after.is_ok());
    assert_eq!(after.theorems().filter(|v| v.accepted).count(), 1);
    assert_eq!(cached(&after), 1, "the kernel accepts the kept proof");

    std::fs::write(&file, program.replace("return x + 1;", "return x + 2;")).expect("writes");
    let wrong = run();
    assert!(!wrong.is_ok(), "twice(1) is 5 now");
    assert_eq!(cached(&wrong), 0);
    assert_eq!(wrong.theorems().filter(|v| v.accepted).count(), 0);
}

#[test]
fn cached_verdicts_replay_and_a_changed_exec_routine_invalidates_them() {
    let temp = fol_testkit::TempFixture::new("fol_proof_cache");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let src = rsupport::repo_root().join("test/proof_surface/erasure_ghost/src/main.fol");
    let file = temp.join("main.fol");
    std::fs::copy(&src, &file).expect("fixture copies");
    let opts = ProofOptions {
        cache_path: Some(temp.join("verdicts")),
        ..ProofOptions::default()
    };
    let run = |opts: &ProofOptions| {
        let (input, lowered) = rsupport::front_path(&file).expect("resolves");
        let lowered = lowered.expect("lowers");
        check(&input, Some(&lowered), opts)
    };
    let first = run(&opts);
    assert!(first.is_ok());
    assert_eq!(first.theorems().filter(|v| v.cached).count(), 0);
    let second = run(&opts);
    assert!(second.is_ok());
    assert_eq!(second.theorems().filter(|v| v.cached).count(), 3);
    let recheck = run(&ProofOptions {
        recheck: true,
        ..opts.clone()
    });
    assert_eq!(recheck.theorems().filter(|v| v.cached).count(), 0);

    let source = std::fs::read_to_string(&file).expect("reads");
    let changed = source.replace("return (a + b) / 2;", "return (a + b) / 2 + 1;");
    assert_ne!(source, changed);
    std::fs::write(&file, changed).expect("writes");
    let after = run(&opts);
    let refused: Vec<&str> = after
        .diagnostics
        .iter()
        .map(|d| d.error.decl.as_str())
        .collect();
    assert!(
        refused.iter().any(|d| d.ends_with("half_sum_le")),
        "a theorem about a changed routine is re-checked, not replayed: {refused:?}"
    );
}

#[test]
fn qualified_generic_calls_work_in_proof_expressions() {
    let temp = fol_testkit::TempFixture::new("fol_proof_qualified_generic_call");
    std::fs::create_dir_all(temp.join("sub")).expect("scratch sub dir");
    std::fs::write(
        temp.join("sub/helper.fol"),
        "fun[exp] id(T)(x: T): T = { return x; };\n",
    )
    .expect("write helper");
    std::fs::write(
        temp.join("main.fol"),
        "thm sub_id_int: sub::id::[int](7) == 7 = prf { evl; };\n",
    )
    .expect("write main");

    let (input, lowered) = rsupport::front_path(temp.path()).expect("resolves");
    let lowered = lowered.expect("lowers");
    let out = check(&input, Some(&lowered), &ProofOptions::default());
    let msgs: Vec<String> = out
        .diagnostics
        .iter()
        .map(|d| d.error.to_string())
        .collect();
    assert!(out.is_ok(), "{msgs:#?}");
    assert_eq!(out.theorems().filter(|v| v.accepted).count(), 1);
}

#[test]
fn chosen_theorems_are_traced_in_one_pass_and_a_cancelled_pass_stores_nothing() {
    let temp = fol_testkit::TempFixture::new("fol_proof_trace");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    let theorems = (0..6).map(|n| format!("thm same_{n}(a: int): a == a = prf {{ rfl; }};\n"));
    std::fs::write(&file, theorems.collect::<String>()).expect("writes");
    let (input, _) = rsupport::front_path(&file).expect("resolves");
    let cancelled = ProofOptions {
        cache_path: Some(temp.join("cancelled")),
        cancel: Some(std::sync::Arc::new(true.into())),
        ..ProofOptions::default()
    };
    assert_eq!(check(&input, None, &cancelled).theorems().count(), 0);
    assert!(!temp.join("cancelled").exists());

    let opts = ProofOptions {
        cache_path: Some(temp.join("verdicts")),
        record_trace: true,
        ..ProofOptions::default()
    };
    assert!(check(&input, None, &opts).is_ok());
    let replayed = check(&input, None, &opts);
    let session = replayed.session.as_ref().expect("a session");
    let paths: Vec<String> = replayed.theorems().map(|v| v.path.clone()).collect();
    let lacks_trace = |path: &String| session.record(path).expect("a record").lacks_trace();
    assert!(paths.iter().all(lacks_trace), "{paths:?}");

    let wanted = [paths[1].clone(), paths[4].clone()];
    let traced = check(
        &input,
        None,
        &ProofOptions {
            trace: wanted.iter().cloned().collect(),
            ..opts
        },
    );
    let session = traced.session.as_ref().expect("a session");
    for path in &wanted {
        let record = session.record(path).expect("a record");
        assert!(record.accepted && !record.trace.is_empty(), "{record:?}");
        let moved = record.clone().moved(7);
        assert_eq!(moved.trace[0].span.start, record.trace[0].span.start + 7);
    }
}
