//! Repository-wide guards that keep the V4 close-out from eroding.
//!
//! Each test asserts an absence across the source tree. They are deliberately
//! textual: the thing they forbid is a spelling, and a spelling is what drifts.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_sources(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name == "target" || name.starts_with('.') {
                continue;
            }
            rust_sources(&path, out);
        } else if name.ends_with(".rs") {
            out.push(path);
        }
    }
}

fn workspace_rust_sources() -> Vec<PathBuf> {
    let root = repo_root();
    let mut files = Vec::new();
    rust_sources(&root.join("test"), &mut files);
    rust_sources(&root.join("lang"), &mut files);
    files
}

/// Every skip goes through `fol_testkit::skip`, which fails under
/// `FOL_H7_REQUIRED`. A lane that prints its own skip line can pass by not
/// running, which is the failure this guard exists to make impossible.
#[test]
fn every_test_skip_goes_through_the_testkit_helper() {
    let root = repo_root();
    let helper = root.join("lang/tooling/fol-testkit/src/lib.rs");
    let eprintln_prefix = ["eprintln", "!("].concat();
    let needles = [
        [eprintln_prefix.as_str(), "\"", "skip", "ping"].concat(),
        [eprintln_prefix.as_str(), "\"", "SK", "IP"].concat(),
        ["fn ", "skip("].concat(),
    ];
    let skip_words = [
        ["skip", "ping"].concat(),
        ["skip", "ped"].concat(),
        ["SK", "IP"].concat(),
    ];
    let mut offenders = Vec::new();
    for file in workspace_rust_sources() {
        if file == helper {
            continue;
        }
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if needles.iter().any(|needle| line.contains(needle.as_str())) {
                offenders.push(format!(
                    "{}:{}",
                    file.strip_prefix(&root).unwrap_or(&file).display(),
                    index + 1
                ));
                continue;
            }
            if line.contains(eprintln_prefix.as_str()) {
                let mut stmt = (*line).to_string();
                let mut cursor = index;
                while !stmt.contains(");") && cursor + 1 < lines.len() && cursor - index < 6 {
                    cursor += 1;
                    stmt.push(' ');
                    stmt.push_str(lines[cursor]);
                }
                if skip_words.iter().any(|word| stmt.contains(word.as_str())) {
                    offenders.push(format!(
                        "{}:{}",
                        file.strip_prefix(&root).unwrap_or(&file).display(),
                        index + 1
                    ));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "skip through fol_testkit::skip instead of printing a skip line:\n{}",
        offenders.join("\n")
    );
}

/// Production source of the compiler, runtime, and tooling crates: test files
/// and everything after a file's `#[cfg(test)]` marker are skipped, so a test
/// may name a removed form to prove it stays removed.
fn production_rust_sources() -> Vec<(PathBuf, String)> {
    let root = repo_root();
    let mut files = Vec::new();
    rust_sources(&root.join("lang"), &mut files);
    files
        .into_iter()
        .filter(|path| {
            let text = path.to_string_lossy();
            !text.contains("/tests/") && !text.ends_with("/tests.rs") && !text.contains("/test_")
        })
        .filter_map(|path| {
            let text = fs::read_to_string(&path).ok()?;
            let production = match text.find("#[cfg(test)]") {
                Some(index) => text[..index].to_string(),
                None => text,
            };
            Some((path, production))
        })
        .collect()
}

/// No user-facing string narrates a removed form.
///
/// FOL deletes a replaced form outright, so the parser's or checker's ordinary
/// error is the whole answer. A message that names the old spelling, calls
/// something legacy or deprecated, or says what it was renamed to is a
/// migration path, which the no-legacy rule forbids. Ordinary guidance ("bind
/// it ... instead of discarding it") is not migration and is not matched.
#[test]
fn no_string_in_production_code_narrates_a_removed_form() {
    let root = repo_root();
    let forbidden = [
        "legacy",
        "deprecated",
        "old syntax",
        "old form",
        "the old ",
        "no longer supported",
        "was removed",
        "has been removed",
        "renamed to",
        "formerly",
    ];
    let mut offenders = Vec::new();
    for (path, text) in production_rust_sources() {
        for (index, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            for literal in line.split('"').skip(1).step_by(2) {
                let lower = literal.to_ascii_lowercase();
                if let Some(word) = forbidden.iter().find(|word| lower.contains(*word)) {
                    offenders.push(format!(
                        "{}:{}: '{word}' in \"{literal}\"",
                        path.strip_prefix(&root).unwrap_or(&path).display(),
                        index + 1
                    ));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "user-facing strings must not narrate removed forms:\n{}",
        offenders.join("\n")
    );
}

/// Each keyword and type has one spelling in the parser's tables.
///
/// The English long forms (`move`, `bool`, `export`, ...) were second
/// spellings of the three-letter forms and are deleted; this keeps any from
/// coming back as a match alternative.
#[test]
fn the_parser_accepts_one_spelling_per_option_and_type() {
    let root = repo_root();
    let parser = root.join("lang/compiler/fol-parser/src");
    let mut files = Vec::new();
    rust_sources(&parser, &mut files);
    let second_spellings = [
        "\"move\"",
        "\"copy\" =>",
        "\"clone\" =>",
        "\"borrow\"",
        "\"borrowing\"",
        "\"float\"",
        "\"bool\"",
        "\"char\"",
        "\"none\"",
        "\"export\"",
        "\"pub\"",
        "\"hidden\"",
        "\"normal\"",
        "\"mutable\"",
        "\"immutable\"",
        "\"static\"",
        "\"reactive\"",
        "\"nothing\"",
        "\"iterator\"",
        "\"iter\"",
    ];
    let mut offenders = Vec::new();
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for spelling in second_spellings {
                if line.contains(spelling) {
                    offenders.push(format!(
                        "{}:{}: {spelling}",
                        file.strip_prefix(&root).unwrap_or(&file).display(),
                        index + 1
                    ));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "a second spelling is back in the parser:\n{}",
        offenders.join("\n")
    );
}
