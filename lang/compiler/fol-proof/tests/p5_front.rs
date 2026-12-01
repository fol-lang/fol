//! The P5 hookup end to end: theorems over exec logicals, mounted from the
//! lowered relation tables, with clause-callable `fun`s modelled from their
//! reflected definitions.

mod rsupport;

use fol_proof::front::{check, ProofOptions, ProofOutcome};

fn run_path(path: &std::path::Path, opts: &ProofOptions) -> ProofOutcome {
    let (input, lowered) =
        rsupport::front_path(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let lowered = lowered.unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    check(&input, Some(&lowered), opts)
}

fn run_source(label: &str, source: &str) -> ProofOutcome {
    let temp = fol_testkit::TempFixture::new(label);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("writes");
    run_path(&file, &ProofOptions::default())
}

fn messages(out: &ProofOutcome) -> Vec<String> {
    out.diagnostics
        .iter()
        .map(|d| d.error.to_string())
        .collect()
}

fn refused(out: &ProofOutcome, decl: &str) -> String {
    out.diagnostics
        .iter()
        .find(|d| d.error.decl.ends_with(decl))
        .map(|d| d.error.to_string())
        .unwrap_or_else(|| panic!("`{decl}` was not refused: {:#?}", messages(out)))
}

#[test]
fn the_logicals_acceptance_programs_and_showcase_check() {
    for rel in [
        "test/proof/accept/carl.fol",
        "test/proof/accept/dating_sym.fol",
        "test/proof/accept/mutual_cases.fol",
        "test/proof/accept/mutual_ind.fol",
        "test/proof/accept/literal_reach.fol",
        "test/proof/accept/imported_rule.fol",
        "test/logic/accept/opt_call.fol",
        "test/logic/accept/split_labels.fol",
        "test/apps/showcases/proven_logic/src",
    ] {
        let out = run_path(&rsupport::repo_root().join(rel), &ProofOptions::default());
        assert!(out.is_ok(), "{rel}: {:#?}", messages(&out));
        assert!(out.theorems().count() > 0, "{rel}: no theorem");
        assert!(out.theorems().all(|v| v.accepted), "{rel}");
    }
}

#[test]
fn mutual_and_relation_literal_refusals_name_the_cause() {
    for (rel, code, says) in [
        (
            "test/proof/reject/mutual_motive.fol",
            "V1004",
            "needs a motive for `odd`, its partner in the mutual block `even`, `odd`",
        ),
        (
            "test/proof/reject/literal_false_query.fol",
            "V1004",
            "is false",
        ),
        (
            "test/proof/reject/literal_not_constant.fol",
            "V1007",
            "a relation literal holds constants only",
        ),
    ] {
        let out = run_path(&rsupport::repo_root().join(rel), &ProofOptions::default());
        let shown = messages(&out);
        assert_eq!(shown.len(), 1, "{rel}: {shown:#?}");
        assert!(
            shown[0].starts_with(code) && shown[0].contains(says),
            "{rel}: {}",
            shown[0]
        );
    }
}

const DOUBLED: &str = r#"
fun[exp] double(n: int): int = {
    return n * 2;
};

con sizes: rel[int] = { 1, 2, 4611686018427387904 };

log doubled(n, m: int) = {
    sizes(n) and m == double(n);
};
"#;

#[test]
fn clause_calls_are_decided_from_the_reflected_routine() {
    let source = format!(
        "{DOUBLED}
thm one_two: doubled(1, 2) = prf {{ evl; }};
thm not_one_three: not doubled(1, 3) = prf {{ evl; }};
thm overflow: not doubled(4611686018427387904, -9223372036854775808) = prf {{ evl; }};
thm size_of(n, m: big): doubled(n, m) -> sizes(n) = prf {{
    fix h;
    cas h {{ is c0(s, d) -> {{ qed s; }}; }};
}};
"
    );
    let out = run_source("fol_p5_doubled", &source);
    assert!(out.is_ok(), "{:#?}", messages(&out));
    assert_eq!(out.theorems().filter(|v| v.accepted).count(), 4);
    assert!(out.reflected.iter().any(|r| r.ends_with("double")));
}

#[test]
fn false_clause_queries_are_refused() {
    let source = format!(
        "{DOUBLED}
thm f1: doubled(1, 3) = prf {{ evl; }};
thm f2: not doubled(2, 4) = prf {{ evl; }};
thm f3: doubled(4611686018427387904, -9223372036854775808) = prf {{ evl; }};
"
    );
    let out = run_source("fol_p5_doubled_false", &source);
    for decl in ["f1", "f2", "f3"] {
        let shown = refused(&out, decl);
        assert!(
            shown.starts_with("V1004") && shown.contains("is false"),
            "{shown}"
        );
    }
}

const HALVES: &str = r#"
fun[exp] half(n: int): opt[int] = {
    if (n % 2 == 0) {
        return n / 2;
    };
    return nil;
};

con nums: rel[int] = { 2, 3, 4 };

log halves(n, m: int) = {
    nums(n) and m == half(n);
};
"#;

#[test]
fn an_opt_clause_call_holds_on_its_value_and_fails_on_nil() {
    let source = format!(
        "{HALVES}
thm two_one: halves(2, 1) = prf {{ evl; }};
thm four_two: halves(4, 2) = prf {{ evl; }};
thm three_none: not halves(3, 0) and not halves(3, 1) = prf {{ evl; }};
thm has_half(n, m: big): halves(n, m) -> half::dom(n) = prf {{
    fix h;
    cas h {{ is c0(s, d) -> {{ qed d.left; }}; }};
}};
thm f1: halves(3, 0) = prf {{ evl; }};
thm f2: not halves(2, 1) = prf {{ evl; }};
"
    );
    let out = run_source("fol_p5_halves", &source);
    for decl in ["two_one", "four_two", "three_none", "has_half"] {
        assert!(
            out.theorems().any(|v| v.path.ends_with(decl) && v.accepted),
            "`{decl}`: {:#?}",
            messages(&out)
        );
    }
    for decl in ["f1", "f2"] {
        let shown = refused(&out, decl);
        assert!(
            shown.starts_with("V1004") && shown.contains("is false"),
            "{shown}"
        );
    }
}

#[test]
fn a_logical_the_prover_cannot_read_is_v1003_with_the_reason() {
    let out = run_source(
        "fol_p5_unreadable",
        r#"
fun[exp] count(n: int): int = {
    var[mut] i: int = 0;
    loop(i < n) {
        i = i + 1;
    };
    return i;
};

con nums: rel[int] = { 1, 2 };

log counted(n, m: int) = {
    nums(n) and m == count(n);
};

thm one: counted(1, 1) = prf { evl; };
thm unrelated(n: nat): 0 + n == n = prf { lia; };
"#,
    );
    let shown = refused(&out, "one");
    assert!(shown.starts_with("V1003"), "{shown}");
    assert!(
        shown.contains("counted") && shown.contains("dec = m"),
        "{shown}"
    );
    assert_eq!(out.diagnostics.len(), 1, "{:#?}", messages(&out));
}

#[test]
fn a_package_of_relation_constants_alone_is_mounted() {
    let out = run_source(
        "fol_p5_no_rules",
        r#"
con alone: rel[str] = { "x" };
thm x: alone("x") = prf { evl; };
thm not_y: not alone("y") = prf { evl; };
"#,
    );
    assert!(out.is_ok(), "{:#?}", messages(&out));
    assert_eq!(out.theorems().filter(|v| v.accepted).count(), 2);
}

#[test]
fn a_changed_fact_base_is_rechecked_not_replayed() {
    let temp = fol_testkit::TempFixture::new("fol_p5_cache");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let src = rsupport::repo_root().join("test/proof/accept/carl.fol");
    let file = temp.join("main.fol");
    std::fs::copy(&src, &file).expect("fixture copies");
    let opts = ProofOptions {
        cache_path: Some(temp.join("verdicts")),
        ..ProofOptions::default()
    };
    let first = run_path(&file, &opts);
    assert!(first.is_ok(), "{:#?}", messages(&first));
    let second = run_path(&file, &opts);
    assert!(second.is_ok());
    assert!(second.theorems().all(|v| v.accepted));
    let cached: Vec<_> = second.theorems().filter(|v| v.cached).collect();
    assert_eq!(cached.len(), 1);
    assert!(cached[0].path.ends_with("::carl"));
    let absence = second
        .theorems()
        .find(|v| v.path.ends_with("::not_reverse"))
        .unwrap();
    assert!(
        !absence.cached,
        "closed-world auxiliary declarations must be regenerated"
    );
    assert!(absence.axioms.is_empty());
    second.session.as_ref().unwrap().recheck_fresh().unwrap();

    let source = std::fs::read_to_string(&file).expect("reads");
    let changed = source.replace("{ \"bob\", \"carl\" }", "{ \"bob\", \"dora\" }");
    assert_ne!(source, changed);
    std::fs::write(&file, changed).expect("writes");
    let after = run_path(&file, &opts);
    let shown = refused(&after, "carl");
    assert!(shown.contains("is false"), "{shown}");
}

#[test]
fn theorems_name_the_logicals_of_an_imported_package() {
    let temp = fol_testkit::TempFixture::new("fol_p5_imported");
    let (app, fam) = (temp.join("app"), temp.join("fam"));
    std::fs::create_dir_all(&app).expect("scratch");
    std::fs::create_dir_all(&fam).expect("scratch");
    std::fs::write(
        fam.join("lib.fol"),
        r#"
con[exp] parent: rel[str, str] = { { "abe", "homer" }, { "homer", "bart" } };

log[exp] grandparent(g, c: str) = {
    via => exi p: str, parent(g, p) and parent(p, c);
};
"#,
    )
    .expect("writes");
    std::fs::write(
        app.join("main.fol"),
        r#"
use fam: loc = {"../fam"};

thm abe_bart: fam::grandparent("abe", "bart") = prf { evl; };
thm wrong: fam::grandparent("bart", "abe") = prf { evl; };
"#,
    )
    .expect("writes");
    let out = run_path(&app.join("main.fol"), &ProofOptions::default());
    assert!(
        out.theorems()
            .any(|v| v.path.ends_with("abe_bart") && v.accepted),
        "{:#?}",
        messages(&out)
    );
    let shown = refused(&out, "wrong");
    assert!(shown.contains("is false"), "{shown}");
}

const FAMILY: &str = r#"
con[exp] parent: rel[str, str] = { { "abe", "homer" }, { "homer", "bart" } };

log[exp] ancestor(a, d: str) = {
    direct => parent(a, d);
    step => exi m: str, parent(a, m) and ancestor(m, d);
};
"#;

#[test]
fn a_rule_over_a_dependency_is_decided_and_rechecked_when_it_changes() {
    let temp = fol_testkit::TempFixture::new("fol_p5_imported_rule");
    let (app, fam) = (temp.join("app"), temp.join("fam"));
    std::fs::create_dir_all(&app).expect("scratch");
    std::fs::create_dir_all(&fam).expect("scratch");
    std::fs::write(fam.join("lib.fol"), FAMILY).expect("writes");
    std::fs::write(
        app.join("main.fol"),
        r#"
use fam: loc = {"../fam"};

log elder(a: str) = {
    exi d: str, fam::ancestor(a, d) and not fam::parent(a, d);
};

thm abe: elder("abe") = prf { evl; };
thm not_homer: not elder("homer") = prf { evl; };
thm wrong: elder("homer") = prf { evl; };
thm starts(a: str): elder(a) -> exi d: str, fam::ancestor(a, d) = prf {
    fix h;
    cas h { is c0(d, an, np) -> { wit d; }; };
};
"#,
    )
    .expect("writes");
    let opts = ProofOptions {
        cache_path: Some(temp.join("verdicts")),
        ..ProofOptions::default()
    };
    let out = run_path(&app.join("main.fol"), &opts);
    for decl in ["abe", "not_homer", "starts"] {
        assert!(
            out.theorems().any(|v| v.path.ends_with(decl) && v.accepted),
            "`{decl}`: {:#?}",
            messages(&out)
        );
    }
    assert!(refused(&out, "wrong").contains("is false"));

    let changed = FAMILY.replace(r#"{ "homer", "bart" }"#, r#"{ "bart", "homer" }"#);
    assert_ne!(FAMILY, changed);
    std::fs::write(fam.join("lib.fol"), changed).expect("writes");
    let after = run_path(&app.join("main.fol"), &opts);
    assert!(
        after
            .theorems()
            .all(|v| !(v.path.ends_with("abe") && v.cached)),
        "{:#?}",
        messages(&after)
    );
    assert!(refused(&after, "abe").contains("is false"));
}

#[test]
fn a_changed_clause_function_misses_the_cache() {
    let temp = fol_testkit::TempFixture::new("fol_p5_fun_cache");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    let source = format!("{DOUBLED}\nthm one_two: doubled(1, 2) = prf {{ evl; }};\n");
    std::fs::write(&file, &source).expect("writes");
    let opts = ProofOptions {
        cache_path: Some(temp.join("verdicts")),
        ..ProofOptions::default()
    };
    assert!(run_path(&file, &opts).is_ok());
    let again = run_path(&file, &opts);
    assert_eq!(again.theorems().filter(|v| v.cached).count(), 1);

    let changed = source.replace("return n * 2;", "return n * 2 + 1;");
    assert_ne!(source, changed);
    std::fs::write(&file, changed).expect("writes");
    let after = run_path(&file, &opts);
    assert_eq!(after.theorems().filter(|v| v.cached).count(), 0);
    let shown = refused(&after, "one_two");
    assert!(shown.contains("is false"), "{shown}");
}

#[test]
fn single_character_strings_fit_str_and_chr_columns() {
    let out = run_source(
        "fol_p5_chars",
        r#"
con tag: rel[str] = { "a", "bc" };
con letter: rel[chr] = { 'x' };

log tagged(t: str) = {
    tag(t);
};

log lettered(c: chr) = {
    letter(c);
};

thm a: tagged("a") = prf { evl; };
thm not_b: not tagged("b") = prf { evl; };
thm x: lettered("x") = prf { evl; };
thm not_y: not lettered('y') = prf { evl; };
"#,
    );
    assert!(out.is_ok(), "{:#?}", messages(&out));
}
