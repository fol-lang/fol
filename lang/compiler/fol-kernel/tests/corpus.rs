//! The P1 corpus gate: `core.export` is accepted end to end, every negative
//! case is rejected for its rule, and the checked-in export files are exactly
//! what their `.sexp` sources compile to.

mod common;

use common::{corpus_dir, export_of, export_of_text, negative_cases, read_corpus, with_big_stack};
use fol_kernel::{
    check_export, check_export_into, write_export, ConstantKind, ExportReader, Kernel, Limits,
    ReaderLimits, Store,
};

#[test]
fn export_reader_and_writer_round_trip() {
    let text = read_corpus("core.export");
    let mut store = Store::new();
    let mut reader = ExportReader::new(&text);
    let mut decls = Vec::new();
    while let Some(item) = reader.next_declaration(&mut store) {
        decls.push(item.expect("core.export reads").1);
    }
    assert_eq!(write_export(&store, &decls), text);
}

#[test]
fn a_rejected_declaration_leaves_the_environment_unchanged() {
    with_big_stack(|| {
        let mut kernel = load_core();
        let before = kernel.env.len();
        let bad = export_of_text(
            "(inductive () 0 (Good Type (Good.mk Good)) (Bad Type (Bad.mk (-> (-> Bad Nat) Bad))))",
        )
        .expect("compiles");
        let r = check_export_into(&mut kernel, &bad, ReaderLimits::default());
        assert_eq!(r.map_err(|e| e.error.rule()), Err("positivity"));
        assert_eq!(kernel.env.len(), before);
        let good = kernel.store.name("Good");
        assert!(kernel.env.find(good).is_none());
        let ok = export_of_text("(inductive () 0 (Good Type (Good.mk Good)))").expect("compiles");
        check_export_into(&mut kernel, &ok, ReaderLimits::default()).expect("Good alone is fine");
    });
}

#[test]
fn recursive_inductive_names_are_not_allowed_inside_indices() {
    for (ctor, expected) in [
        ("(Indexed (Indexed Token))", "ctor-result"),
        (
            "(-> (Indexed (Indexed Token)) (Indexed Token))",
            "invalid-occurrence",
        ),
    ] {
        let text = export_of_text(&format!(
            "(axiom Token () Type) (inductive () 0 (Indexed (-> Type Type) (Indexed.mk {ctor})))"
        ))
        .unwrap();
        let (mut kernel, result) = check_export(&text, Limits::default());
        assert_eq!(result.unwrap_err().error.rule(), expected);
        assert_eq!(kernel.env.len(), 1);
        let name = kernel.store.name("Indexed");
        assert!(!kernel.env.contains(name));
    }

    let control = export_of_text(
        "(axiom Token () Type) \
         (inductive () 0 (Indexed (-> Type Type) (Indexed.mk (-> (Indexed Token) (Indexed Token)))))",
    )
    .unwrap();
    assert!(check_export(&control, Limits::default()).1.is_ok());
}

fn update_requested() -> bool {
    std::env::var("FOL_KERNEL_CORPUS_UPDATE").is_ok_and(|v| v == "1")
}

fn check_generated(path: &std::path::Path, generated: &str, stale: &mut Vec<String>) {
    if update_requested() {
        std::fs::write(path, generated).expect("write generated corpus");
        return;
    }
    match std::fs::read_to_string(path) {
        Ok(current) if current == generated => {}
        _ => stale.push(path.display().to_string()),
    }
}

#[test]
fn checked_in_exports_match_their_sources() {
    let mut stale = Vec::new();
    let core = export_of_text(&read_corpus("core.sexp")).expect("core.sexp compiles");
    check_generated(&corpus_dir().join("core.export"), &core, &mut stale);
    let negative_dir = corpus_dir().join("negative");
    let mut expected_files = Vec::new();
    for case in negative_cases() {
        let text = export_of(&case.decls).unwrap_or_else(|e| panic!("case {}: {e}", case.name));
        let file = format!("{}.export", case.name);
        check_generated(&negative_dir.join(&file), &text, &mut stale);
        expected_files.push(file);
    }
    let mut present: Vec<String> = std::fs::read_dir(&negative_dir)
        .expect("negative dir")
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect();
    present.sort();
    expected_files.sort();
    assert_eq!(
        present, expected_files,
        "negative/ holds exactly one file per case"
    );
    assert!(
        stale.is_empty(),
        "generated corpus files are stale; rerun with FOL_KERNEL_CORPUS_UPDATE=1: {stale:?}"
    );
}

fn load_core() -> Kernel {
    let text = read_corpus("core.export");
    let (kernel, result) = check_export(&text, Limits::default());
    if let Err(rejection) = result {
        panic!("core.export rejected: {rejection}");
    }
    kernel
}

#[test]
fn core_export_is_accepted() {
    with_big_stack(|| {
        let text = read_corpus("core.export");
        let (kernel, result) = check_export(&text, Limits::default());
        let report = result.unwrap_or_else(|r| panic!("core.export rejected: {r}"));
        eprintln!("core.export: {report:?}");
        assert!(report.declarations >= 70, "{report:?}");
        let has = |name: &str| {
            kernel
                .env
                .names()
                .iter()
                .any(|&n| kernel.store.render_name(n) == name)
        };
        for name in [
            "Eq.rec",
            "Nat.rec",
            "List.rec",
            "Prod.rec",
            "Even.rec",
            "Odd.rec",
            "Rose.rec",
            "Rose.rec_1",
            "Quot.lift",
            "Quot.ind",
            "Nat.zero_add",
            "two_pow_64_succ",
            "Prod.eta",
            "proof_irrel",
            "Rose.size_demo",
        ] {
            assert!(has(name), "{name} missing from the checked environment");
        }
    });
}

#[test]
fn recursors_have_lean_elimination_rules() {
    with_big_stack(|| {
        let mut kernel = load_core();
        let rec = |kernel: &mut Kernel, name: &str| {
            let n = kernel.store.name(name);
            let info = kernel.env.find(n).cloned().expect("recursor declared");
            match info.kind {
                ConstantKind::Recursor(rv) => (info.level_params.len(), rv),
                other => panic!("{name} is not a recursor: {other:?}"),
            }
        };
        // Large elimination: an extra universe parameter for the motive.
        assert_eq!(rec(&mut kernel, "Nat.rec").0, 1);
        assert_eq!(rec(&mut kernel, "Eq.rec").0, 2);
        assert_eq!(rec(&mut kernel, "And.rec").0, 1);
        assert_eq!(rec(&mut kernel, "False.rec").0, 1);
        assert_eq!(rec(&mut kernel, "Prod.rec").0, 3);
        assert_eq!(rec(&mut kernel, "Acc.rec").0, 2);
        let (_, trie) = rec(&mut kernel, "Trie.rec");
        assert_eq!((trie.num_motives, trie.num_minors), (3, 4));
        assert!(kernel.env.find(kernel.store.name("Trie.rec_2")).is_some());
        // Prop-only elimination: only the inductive's own parameters.
        assert_eq!(rec(&mut kernel, "Or.rec").0, 0);
        assert_eq!(rec(&mut kernel, "Exists.rec").0, 1);
        assert_eq!(rec(&mut kernel, "Even.rec").0, 0);
        // K-like reduction for Eq and True only.
        assert!(rec(&mut kernel, "Eq.rec").1.k);
        assert!(rec(&mut kernel, "True.rec").1.k);
        assert!(!rec(&mut kernel, "Nat.rec").1.k);
        assert!(!rec(&mut kernel, "And.rec").1.k);
        // Mutual and nested blocks share their motives.
        let (_, even) = rec(&mut kernel, "Even.rec");
        assert_eq!(
            (even.num_motives, even.num_minors, even.num_indices),
            (2, 3, 1)
        );
        let (_, rose) = rec(&mut kernel, "Rose.rec");
        assert_eq!((rose.num_motives, rose.num_minors), (2, 3));
        let (_, rose1) = rec(&mut kernel, "Rose.rec_1");
        let list = kernel.store.name("List");
        assert_eq!(rose1.major_induct, list);
        let ctors: Vec<String> = rose1
            .rules
            .iter()
            .map(|r| kernel.store.render_name(r.ctor))
            .collect();
        assert_eq!(ctors, ["List.nil", "List.cons"]);
    });
}

#[test]
fn negative_corpus_is_rejected_rule_by_rule() {
    with_big_stack(|| {
        let core = read_corpus("core.export");
        let mut base = Kernel::new();
        check_export_into(&mut base, &core, ReaderLimits::default()).expect("core accepted");
        let cases = negative_cases();
        assert!(cases.len() >= 25);
        let mut failures = Vec::new();
        for case in cases {
            let text = read_corpus(&format!("negative/{}.export", case.name));
            let mut kernel = if case.empty_base {
                Kernel::new()
            } else {
                base.clone()
            };
            if let Some(fuel) = case.fuel {
                kernel.limits.fuel = fuel;
            }
            let last_decl_line = text
                .lines()
                .enumerate()
                .filter(|(_, l)| l.starts_with('#'))
                .map(|(i, _)| i + 1)
                .last()
                .unwrap_or(0);
            match check_export_into(&mut kernel, &text, ReaderLimits::default()) {
                Ok(report) => failures.push(format!("{}: accepted ({report:?})", case.name)),
                Err(r) if r.error.rule() == case.rule && r.line == last_decl_line => {}
                Err(r) => failures.push(format!(
                    "{}: expected [{}] at line {last_decl_line}, got {r}",
                    case.name, case.rule
                )),
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    });
}
