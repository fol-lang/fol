//! Test support: run corpus modules through a prelude session.

#![allow(dead_code)]

use std::path::PathBuf;

use fol_proof::text::read_module;
use fol_proof::{ModuleReport, Session};

pub fn corpus_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
        .join(name)
}

pub fn read_corpus(name: &str) -> String {
    let p = corpus_path(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("reading {}: {e}", p.display()))
}

pub fn session() -> Session {
    match Session::new() {
        Ok(s) => s,
        Err(e) => panic!("prelude failed: {e}"),
    }
}

/// Checks `text` as a module named `file` in a fresh prelude session.
pub fn check_text(file: &str, text: &str) -> (Session, ModuleReport) {
    let m = read_module(file, text).unwrap_or_else(|e| panic!("{file}: {e}"));
    let mut s = session();
    let r = s.check_module(&m);
    (s, r)
}

pub fn check_corpus(name: &str) -> (Session, ModuleReport) {
    check_text(name, &read_corpus(name))
}

pub fn assert_ok(r: &ModuleReport) {
    if !r.errors.is_empty() {
        let msgs: Vec<String> = r.errors.iter().map(|e| e.to_string()).collect();
        panic!("{} error(s):\n{}", msgs.len(), msgs.join("\n\n"));
    }
}
