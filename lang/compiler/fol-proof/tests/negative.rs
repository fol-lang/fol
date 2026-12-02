//! The negative corpus: each wrong proof fails with its expected code and goal.

mod common;

use common::*;
use fol_proof::text::{parse_sexps, read_decl, Sx};

#[test]
fn every_wrong_proof_fails_as_expected() {
    let text = read_corpus("negative.sexp");
    let forms = parse_sexps(&text).expect("negative.sexp parses");
    let mut count = 0;
    for f in &forms {
        let items = f.list().expect("case form");
        assert_eq!(items[0].atom(), Some("case"));
        let name = items[1].atom().expect("case name");
        let code = items[2].atom().expect("case code");
        let expect = match &items[3] {
            Sx::Str(s, _) => s.clone(),
            _ => panic!("{name}: expected text"),
        };
        let decls = items[4..]
            .iter()
            .map(|d| read_decl(d).unwrap_or_else(|e| panic!("{name}: {e}")))
            .collect();
        let m = fol_proof::pre::Module {
            namespace: Vec::new(),
            file: name.to_string(),
            decls,
        };
        let mut s = session();
        let r = s.check_module(&m);
        let last = m.decls.last().expect("a declaration").name().text.clone();
        let err = r
            .errors
            .iter()
            .find(|e| e.decl == last || e.decl.ends_with(&format!("::{last}")))
            .or(r.errors.last())
            .unwrap_or_else(|| panic!("{name}: expected {code}, but everything was accepted"));
        assert_eq!(err.code(), code, "{name}: {err}");
        assert!(
            err.message().contains(&expect),
            "{name}: expected {expect:?} in:\n{}",
            err.message()
        );
        assert!(
            !r.accepted.contains(&last) || name == "duplicate_declaration",
            "{name}"
        );
        count += 1;
    }
    assert!(count >= 20);
}
