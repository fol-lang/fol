mod common;

use common::*;
use fol_kernel::{Declaration, Hints};
use fol_proof::{fingerprint_decl, text::read_module, VerdictCache};

fn transplant(
    source: &str,
    donor: &str,
    change: impl FnOnce(&mut Vec<Declaration>),
) -> (fol_proof::Session, fol_proof::ModuleReport) {
    let module = read_module("source", source).unwrap();
    let (donor, report) = check_text("donor", donor);
    assert_ok(&report);
    let mut declarations = donor.engine.emitted[donor.prelude_len..].to_vec();
    change(&mut declarations);
    let export = fol_kernel::write_export(&donor.engine.k.store, &declarations);
    let mut session = session();
    let fingerprint = fingerprint_decl(&session.engine, &module.namespace, &module.decls[0]);
    let mut cache = VerdictCache::new();
    cache.store("t", fingerprint, export);
    let report = session.check_module_cached(&module, Some(&mut cache));
    (session, report)
}

#[test]
fn cached_theorem_must_prove_the_source_statement() {
    let source = "(thm t () () (== 0 1) rfl)";
    let (_, fresh) = check_text("fresh", source);
    assert_eq!(fresh.errors.len(), 1);
    let (session, report) = transplant(source, "(thm t () () (== 0 0) rfl)", |_| {});
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.accepted.is_empty());
    assert!(report.cached.is_empty());
    assert!(!session.records["t"].accepted);
}

#[test]
fn cached_axiom_cannot_impersonate_a_proved_theorem() {
    let source = "(thm t () () (== 0 1) rfl)";
    let (_, report) = transplant(source, "(thm t () () (== 0 1) :axm)", |_| {});
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert!(report.cached.is_empty());
}

#[test]
fn cache_rejects_wrong_kind_and_rechecks_the_original_proof() {
    let source = "(thm t () ((n nat)) (== n n) rfl)";
    for kind in ["axiom", "definition", "opaque"] {
        let (session, report) = transplant(source, source, |decls| {
            let Declaration::Theorem {
                name,
                level_params,
                ty,
                value,
            } = decls.remove(0)
            else {
                panic!("theorem expected")
            };
            decls.push(match kind {
                "axiom" => Declaration::Axiom {
                    name,
                    level_params,
                    ty,
                },
                "definition" => Declaration::Definition {
                    name,
                    level_params,
                    ty,
                    value,
                    hints: Hints::Abbrev,
                },
                _ => Declaration::Opaque {
                    name,
                    level_params,
                    ty,
                    value,
                },
            });
        });
        assert_ok(&report);
        assert!(report.cached.is_empty(), "{kind}: {report:?}");
        assert!(session.axioms_of("t").unwrap().is_empty());
        session.recheck_fresh().unwrap();
    }
}

#[test]
fn cache_cannot_introduce_extra_declarations() {
    let source = "(thm t () () (== 0 0) rfl)";
    for extra in [
        "(thm injected () () (== 0 1) :axm)",
        "(thm injected () () (== 1 1) rfl)",
    ] {
        let (mut session, report) = transplant(source, &format!("{extra}\n{source}"), |_| {});
        assert_ok(&report);
        assert!(report.cached.is_empty(), "{report:?}");
        let injected = session.engine.k.store.name("injected");
        assert!(!session.engine.k.env.contains(injected));
        assert!(session.axioms_of("t").unwrap().is_empty());
    }
}

#[test]
fn cached_type_binders_and_universes_are_bound_to_source() {
    for (source, donor) in [
        (
            "(thm t () ((n nat)) (== n n) rfl)",
            "(thm t () ((n big)) (== n n) rfl)",
        ),
        (
            "(thm t (T) ((x T)) (== x x) rfl)",
            "(thm t () ((x nat)) (== x x) rfl)",
        ),
        (
            "(thm t () ((p prp) (q prp)) (-> p q p) (fix hp hq) (qed hp))",
            "(thm t () ((p prp) (q prp)) (-> p q q) (fix hp hq) (qed hq))",
        ),
    ] {
        let (session, report) = transplant(source, donor, |_| {});
        assert_ok(&report);
        assert!(report.cached.is_empty(), "{report:?}");
        let (fresh, expected) = check_text("source", source);
        assert_ok(&expected);
        assert_eq!(session.export(), fresh.export());
    }
}

#[test]
fn cache_preserves_valid_theorems_generics_and_explicit_axioms() {
    let source = "(thm t (T) ((x T)) (== x x) rfl)\n(thm a () ((p prp)) p :axm)";
    let module = read_module("source", source).unwrap();
    let mut cache = VerdictCache::new();
    let mut first = session();
    assert_ok(&first.check_module_cached(&module, Some(&mut cache)));
    let mut second = session();
    let report = second.check_module_cached(&module, Some(&mut cache));
    assert_ok(&report);
    assert_eq!(report.cached, ["t", "a"]);
    assert_eq!(first.export(), second.export());
    assert!(second.axioms_of("t").unwrap().is_empty());
    assert_eq!(second.axioms_of("a").unwrap(), ["a"]);
    second.recheck_fresh().unwrap();
}

#[test]
fn malformed_cached_export_rolls_back_before_rechecking() {
    let source = "(thm t () () (== 0 0) rfl)";
    let module = read_module("source", source).unwrap();
    let (donor, report) = check_text("donor", source);
    assert_ok(&report);
    let text = fol_kernel::write_export(
        &donor.engine.k.store,
        &donor.engine.emitted[donor.prelude_len..],
    );
    for corrupted in [
        String::new(),
        format!("{text}#THM nonsense\n"),
        text.replace("#THM 1", "#THM 999999"),
    ] {
        let mut session = session();
        let fingerprint = fingerprint_decl(&session.engine, &[], &module.decls[0]);
        let mut cache = VerdictCache::new();
        cache.store("t", fingerprint, corrupted);
        let report = session.check_module_cached(&module, Some(&mut cache));
        assert_ok(&report);
        assert!(report.cached.is_empty(), "{report:?}");
        assert_eq!(session.export(), donor.export());
        assert_eq!(
            session.engine.k.store.expr_count(),
            donor.engine.k.store.expr_count()
        );
        assert_eq!(
            session.engine.meta.decls.len(),
            donor.engine.meta.decls.len()
        );
    }
}

#[test]
fn cache_parser_rejects_oversized_and_truncated_lengths_without_panicking() {
    for text in [
        format!("entry t 0000000000000000 {}\n", usize::MAX),
        "entry t 0000000000000000 20\nshort".into(),
        "entry t 0000000000000000 1\nπ".into(),
    ] {
        assert!(VerdictCache::from_text(&text).is_none());
    }
}

#[test]
fn pointer_width_separates_arch_proofs_and_verdict_caches() {
    let bound32 = "(thm arch_le_i32_max () ((x arch)) (<= x 2147483647) lia)";
    let bound_u32 = "(thm uarch_le_u32_max () ((x uarch)) (<= x 4294967295) lia)";
    let module32 = read_module("w32", bound32).unwrap();
    let module_u32 = read_module("u32", bound_u32).unwrap();

    let mut s32 = fol_proof::Session::new_for(32).expect("32-bit prelude");
    let mut cache = VerdictCache::new();
    let rep32 = s32.check_module_cached(&module32, Some(&mut cache));
    assert_ok(&rep32);
    assert!(s32.axioms_of("arch_le_i32_max").unwrap().is_empty());
    s32.recheck_fresh().unwrap();

    let rep_u32 = s32.check_module_cached(&module_u32, Some(&mut cache));
    assert_ok(&rep_u32);

    // The same 32-bit bound claim must fail on 64-bit even when sharing the
    // populated 32-bit cache, and must also reject a transplanted fingerprint.
    let mut s64 = fol_proof::Session::new_for(64).expect("64-bit prelude");
    let fp32 = fingerprint_decl(&s32.engine, &[], &module32.decls[0]);
    let fp64 = fingerprint_decl(&s64.engine, &[], &module32.decls[0]);
    assert_ne!(fp32, fp64);
    let rep64 = s64.check_module_cached(&module32, Some(&mut cache));
    assert!(!rep64.is_ok(), "{rep64:?}");
    assert!(rep64.cached.is_empty());

    let exported32 =
        fol_kernel::write_export(&s32.engine.k.store, &s32.engine.emitted[s32.prelude_len..]);
    let mut forged = VerdictCache::new();
    forged.store("arch_le_i32_max", fp64, exported32);
    let mut s64_forged = fol_proof::Session::new_for(64).expect("64-bit prelude");
    let rep_forged = s64_forged.check_module_cached(&module32, Some(&mut forged));
    assert!(!rep_forged.is_ok(), "{rep_forged:?}");
    assert!(rep_forged.cached.is_empty());

    // A second 32-bit session hits the 32-bit cache cleanly.
    let mut s32_cached = fol_proof::Session::new_for(32).expect("32-bit prelude");
    let rep32_cached = s32_cached.check_module_cached(&module32, Some(&mut cache));
    assert_ok(&rep32_cached);
    assert_eq!(rep32_cached.cached, ["arch_le_i32_max"]);
}
