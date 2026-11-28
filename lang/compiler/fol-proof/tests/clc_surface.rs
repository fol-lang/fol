//! `clc` from FOL source: steps as tactic arguments, justified automatically
//! or by numbered arms, composed over `nat`, `big`, and `int`.

mod rsupport;

use fol_proof::front::{check, ProofOptions, ProofOutcome};
use fol_proof::ProofErrorKind;

fn run_source(label: &str, source: &str) -> ProofOutcome {
    let temp = fol_testkit::TempFixture::new(label);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("writes");
    let (input, lowered) = rsupport::front_path(&file).expect("resolves");
    let lowered = lowered.expect("lowers");
    check(&input, Some(&lowered), &ProofOptions::default())
}

fn messages(out: &ProofOutcome) -> Vec<String> {
    out.diagnostics
        .iter()
        .map(|d| d.error.to_string())
        .collect()
}

#[test]
fn chains_compose_over_every_order() {
    let out = run_source(
        "fol_clc_chains",
        r#"
thm nat_chain(a, b, c, d: nat): a <= b -> b <= c -> c < d -> a < d = prf {
    fix hab, hbc, hcd;
    clc a <= b, b <= c, c < d;
};

thm nat_weaker(a, b, c: nat): a < b -> b < c -> a <= c = prf {
    fix hab, hbc;
    clc a < b, b < c;
};

thm eq_chain(a, b, c: nat): a == b -> b == c -> a == c = prf {
    fix hab, hbc;
    clc a == b, b == c;
};

thm int_chain(x, y: int): x <= y -> x < y + 2 = prf {
    fix h;
    clc x <= y, y < y + 2;
};

thm big_chain(a, b, c: big): a < b -> b == c -> a < c + 1 = prf {
    fix hab, hbc;
    clc a < b, b == c, c < c + 1;
};

thm by_arms(a, b, c: nat): a == b -> b <= c -> a <= c = prf {
    fix hab, hbc;
    clc a == b, b <= c {
        is 1 -> qed hab;
        is 2 -> { qed hbc; };
    };
};
"#,
    );
    assert!(out.is_ok(), "{:#?}", messages(&out));
    assert_eq!(out.theorems().filter(|v| v.accepted).count(), 6);
}

/// The V1004 message and the goals it carries for one failing theorem.
fn failure(label: &str, source: &str) -> (String, Vec<String>) {
    let out = run_source(label, source);
    assert_eq!(out.diagnostics.len(), 1, "{:#?}", messages(&out));
    let e = &out.diagnostics[0].error;
    assert_eq!(e.code(), "V1004", "{e}");
    let ProofErrorKind::TacticFailed { message, goals, .. } = &e.kind else {
        panic!("{e}");
    };
    (message.clone(), goals.iter().map(|g| g.render()).collect())
}

#[test]
fn an_unjustified_step_is_v1004_with_its_goal() {
    let (message, goals) = failure(
        "fol_clc_gap",
        r#"
thm gap(a, b, c: nat): a <= b -> a <= c = prf {
    fix hab;
    clc a <= b, b <= c;
};
"#,
    );
    assert!(message.contains("proves the step `b <= c`"), "{message}");
    assert_eq!(goals.len(), 1);
    assert!(
        goals[0].contains("hab: a <= b") && goals[0].contains("|- b <= c"),
        "{goals:?}"
    );
}

#[test]
fn malformed_chains_are_refused() {
    for (label, body, needle) in [
        (
            "fol_clc_arm",
            "fix h; clc a <= b { is 3 -> qed h; };",
            "step number k from 1 to 1",
        ),
        (
            "fol_clc_twice",
            "fix h; clc a <= b { is 1 -> qed h; is 1 -> qed h; };",
            "justified twice",
        ),
        (
            "fol_clc_goal",
            "fix h; clc a <= b, b <= b;",
            "does not prove the goal",
        ),
        (
            "fol_clc_gap_start",
            "fix h; clc a <= b, a <= b;",
            "the chain is at",
        ),
    ] {
        let source = format!("thm t(a, b: nat): a <= b -> b <= a = prf {{ {body} }};\n");
        let (message, _) = failure(label, &source);
        assert!(message.contains(needle), "{label}: {message}");
    }
}
