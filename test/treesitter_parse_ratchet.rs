//! The tree-sitter grammar is a hand-written second parser, so it drifts from
//! the compiler's silently — nothing in the suite parsed a `.fol` file with it
//! until this test. Every file that still produces `ERROR` nodes is listed in
//! `tree-sitter/test/known-parse-gaps.txt`, and that list is a **ratchet**: a new
//! entry fails the build, and a fixed entry must be removed from the list.
//!
//! Regenerating the grammar cannot hide a regression behind "it still compiles".

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn known_gaps(root: &Path) -> BTreeSet<String> {
    let listing = root.join("lang/tooling/fol-editor/tree-sitter/test/known-parse-gaps.txt");
    std::fs::read_to_string(&listing)
        .expect("the known-parse-gaps listing should be readable")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// Every `.fol` file worth parsing, as a repo-relative path. Only committed
/// files count: other tests write `.fol` fixtures under `test/` while this one
/// runs, and those would otherwise read as regressions.
fn fol_sources(root: &Path) -> Vec<String> {
    let listing = std::process::Command::new("git")
        .args(["ls-files", "-z", "--", "*.fol"])
        .current_dir(root)
        .output()
        .expect("git should list the tracked sources");
    // A failed listing is an empty one, and an empty corpus passes every
    // ratchet: the guard would be green while checking nothing.
    assert!(
        listing.status.success(),
        "git ls-files failed, so the ratchet cannot see the corpus: {}",
        String::from_utf8_lossy(&listing.stderr)
    );

    let mut found: Vec<String> = String::from_utf8_lossy(&listing.stdout)
        .split('\0')
        .filter(|path| !path.is_empty())
        .filter(|path| {
            ["examples/", "lang/library/", "test/", "book/"]
                .iter()
                .any(|prefix| path.starts_with(prefix))
        })
        .map(str::to_string)
        .collect();
    found.sort();
    assert!(
        found.len() >= 100,
        "the ratchet found only {} tracked .fol sources; the corpus is hundreds of files, so the listing is wrong",
        found.len()
    );
    found
}

fn rewrite_listing(root: &Path, added: &[String], removed: &[String]) {
    let path = root.join("lang/tooling/fol-editor/tree-sitter/test/known-parse-gaps.txt");
    let previous = std::fs::read_to_string(&path).expect("the listing should be readable");
    let header: Vec<&str> = previous
        .lines()
        .take_while(|line| line.starts_with('#'))
        .collect();

    let mut entries = known_gaps(root);
    entries.extend(added.iter().cloned());
    for entry in removed {
        entries.remove(entry);
    }

    let body: Vec<String> = header
        .iter()
        .map(|line| (*line).to_string())
        .chain(entries)
        .collect();
    std::fs::write(&path, format!("{}\n", body.join("\n")))
        .expect("the listing should be writable");
}

#[test]
fn treesitter_parse_ratchet() {
    let root = repo_root();
    let listed = known_gaps(&root);

    let mut newly_broken = Vec::new();
    let mut newly_fixed = Vec::new();
    let sources = fol_sources(&root);
    // An entry for a file that is no longer tracked guards nothing.
    let stale: Vec<String> = listed
        .iter()
        .filter(|entry| !sources.contains(entry))
        .cloned()
        .collect();
    for relative in sources {
        let Ok(summary) = fol_editor::editor_parse_file(&root.join(&relative)) else {
            newly_broken.push(relative);
            continue;
        };
        // `editor_parse_file` reports `error_count=N` and `missing_count=N` for the tree-sitter parse.
        let has_error = !summary
            .details
            .iter()
            .any(|detail| detail == "error_count=0")
            || !summary
                .details
                .iter()
                .any(|detail| detail == "missing_count=0");
        match (has_error, listed.contains(&relative)) {
            (true, false) => newly_broken.push(relative),
            (false, true) => newly_fixed.push(relative),
            _ => {}
        }
    }

    // Rebuilding the baseline by hand drifts from what the test actually scans.
    if std::env::var_os("FOL_RATCHET_UPDATE").is_some() {
        let removed: Vec<String> = newly_fixed.iter().chain(&stale).cloned().collect();
        rewrite_listing(&root, &newly_broken, &removed);
        return;
    }

    assert!(
        stale.is_empty(),
        "these entries name files that are no longer tracked — remove them from tree-sitter/test/known-parse-gaps.txt:\n  {}",
        stale.join("\n  ")
    );

    assert!(
        newly_broken.is_empty(),
        "the grammar no longer parses these files:\n  {}",
        newly_broken.join("\n  ")
    );
    assert!(
        newly_fixed.is_empty(),
        "these now parse — remove them from tree-sitter/test/known-parse-gaps.txt:\n  {}",
        newly_fixed.join("\n  ")
    );
}
