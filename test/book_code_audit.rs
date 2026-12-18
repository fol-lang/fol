//! The book's `fol` code blocks are never compiled, so they rot silently as the
//! language moves. These lock the failure modes that have actually happened: a
//! stale `std::` module path left behind by a library change, an `ali` without
//! its terminator, and a routine exported from `std` that no chapter lists. Each
//! was a real defect, found by extracting all 306 blocks and type-checking them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every markdown file under `book/src`.
fn book_pages(root: &Path) -> Vec<PathBuf> {
    let mut pages = Vec::new();
    let mut stack = vec![root.join("book/src")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "md") {
                pages.push(path);
            }
        }
    }
    pages.sort();
    pages
}

/// The lines inside ```fol fences, paired with their 1-based line number.
fn fol_block_lines(text: &str) -> Vec<(usize, String)> {
    let mut inside = false;
    let mut lines = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_end();
        if trimmed == "```fol" {
            inside = true;
            continue;
        }
        if trimmed == "```" && inside {
            inside = false;
            continue;
        }
        if inside {
            lines.push((index + 1, line.to_string()));
        }
    }
    lines
}

fn page_label(root: &Path, page: &Path) -> String {
    page.strip_prefix(root)
        .unwrap_or(page)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn book_code_names_only_std_modules_that_exist() {
    let root = repo_root();
    let std_root = root.join("lang/library/std");
    let available: BTreeSet<String> = std::fs::read_dir(&std_root)
        .expect("the bundled std library should be readable")
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        available.contains("fmt"),
        "sanity: std should expose an 'fmt' module, found {available:?}"
    );

    let mut stale = Vec::new();
    for page in book_pages(&root) {
        let text = std::fs::read_to_string(&page).expect("book page should be readable");
        // Every line, not just ```fol blocks: plenty of book code sits in plain
        // ``` fences, and a `std::` path named in prose has to be right too.
        for (index, line) in text.lines().enumerate() {
            let line_number = index + 1;
            for module in referenced_std_modules(line) {
                if !available.contains(&module) {
                    stale.push(format!(
                        "{}:{line_number} names std::{module}, which is not a module of the bundled std",
                        page_label(&root, &page)
                    ));
                }
            }
        }
    }
    assert!(
        stale.is_empty(),
        "book code references std modules that do not exist:\n{}",
        stale.join("\n")
    );
}

/// Every `std::<module>::<routine>` path on one line, as (module, routine).
fn referenced_std_routines(line: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("std::") {
        rest = &rest[at + "std::".len()..];
        let module: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let after = &rest[module.len()..];
        let Some(tail) = after.strip_prefix("::") else {
            continue;
        };
        let routine: String = tail
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        // A third `::` means a nested path, which the module test already reports.
        if !module.is_empty() && !routine.is_empty() && !tail[routine.len()..].starts_with("::") {
            found.push((module, routine));
        }
    }
    found
}

#[test]
fn book_code_names_only_std_routines_that_exist() {
    let root = repo_root();
    let mut stale = Vec::new();
    for page in book_pages(&root) {
        let text = std::fs::read_to_string(&page).expect("book page should be readable");
        for (index, line) in text.lines().enumerate() {
            // Rust's own `std::` paths appear when the book describes what a FOL
            // surface is built on; those name Rust items, not FOL ones.
            if line.contains("Rust's") {
                continue;
            }
            for (module, routine) in referenced_std_routines(line) {
                let dir = root.join("lang/library/std").join(&module);
                if !dir.is_dir() {
                    continue; // the module test owns this case
                }
                let declared = std::fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "fol"))
                    .any(|entry| {
                        let source = std::fs::read_to_string(entry.path()).unwrap_or_default();
                        let lines: Vec<&str> = source.lines().collect();
                        lines.iter().enumerate().any(|(i, declaration)| {
                            let declaration = declaration.trim_start();
                            let kinds = ["fun", "pro", "log", "con", "typ", "ali", "thm"];
                            if kinds.iter().any(|kind| {
                                declaration.starts_with(kind)
                                    && (declaration.contains(&format!(" {routine}("))
                                        || declaration.contains(&format!(" {routine}:")))
                            }) {
                                return true;
                            }
                            (declaration.starts_with(&format!("{routine}("))
                                || declaration.starts_with(&format!("{routine}:")))
                                && i > 0
                                && kinds
                                    .iter()
                                    .any(|kind| lines[i - 1].trim_start().starts_with(kind))
                        })
                    });
                if !declared {
                    stale.push(format!(
                        "{}:{} names std::{module}::{routine}, which that module does not declare",
                        page_label(&root, &page),
                        index + 1
                    ));
                }
            }
        }
    }
    assert!(
        stale.is_empty(),
        "book code references std routines that do not exist:\n{}",
        stale.join("\n")
    );
}

/// The module segments of each `std::...` path on one line.
///
/// A path is `std::<module>::<routine>`: bundled std is flat, so every segment
/// before the routine is a module and there is only ever one. Returning the whole
/// chain is what catches `std::fmt::math::answer()`, where the first segment
/// exists and the second does not — checking only the first segment misses it.
fn referenced_std_modules(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("std::") {
        rest = &rest[at + "std::".len()..];
        loop {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let after = &rest[name.len()..];
            // A segment followed by `::` is a module; the one that is not is the
            // routine, and ends this path.
            if name.is_empty() || !after.starts_with("::") {
                break;
            }
            found.push(name);
            rest = &after["::".len()..];
        }
    }
    found
}

#[test]
fn book_code_terminates_alias_declarations() {
    let root = repo_root();
    let mut unterminated = Vec::new();
    for page in book_pages(&root) {
        let text = std::fs::read_to_string(&page).expect("book page should be readable");
        for (line_number, line) in fol_block_lines(&text) {
            let trimmed = line.trim();
            // A declaration names a type: `ali Failure: err[str];`. A bare `ali`
            // followed by a comment is the keyword vocabulary table, not code.
            let is_alias = (trimmed.starts_with("ali ") || trimmed.starts_with("ali["))
                && trimmed
                    .split("//")
                    .next()
                    .is_some_and(|code| code.contains(':'));
            if is_alias && !trimmed.ends_with(';') && !trimmed.ends_with('{') {
                unterminated.push(format!(
                    "{}:{line_number}  {trimmed}",
                    page_label(&root, &page)
                ));
            }
        }
    }
    assert!(
        unterminated.is_empty(),
        "an `ali` declaration without its `;` does not parse:\n{}",
        unterminated.join("\n")
    );
}

/// Every routine `std` exports has to appear in the library chapter, or it ships
/// with no way for a reader to discover it. The chapter lists them as signatures,
/// so the name alone is what this looks for.
#[test]
fn the_library_chapter_lists_every_exported_std_routine() {
    let root = repo_root();

    let mut documented = BTreeSet::new();
    let chapter = root.join("book/src/625_library");
    for entry in std::fs::read_dir(&chapter)
        .expect("the library chapter should be readable")
        .flatten()
    {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        for line in text.lines() {
            let line = line.trim_start();
            for kind in ["fun[exp] ", "pro[exp] "] {
                if let Some(rest) = line.strip_prefix(kind) {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() {
                        documented.insert(name);
                    }
                }
            }
        }
    }

    let mut missing = Vec::new();
    let std_root = root.join("lang/library/std");
    for module in std::fs::read_dir(&std_root)
        .expect("the bundled std library should be readable")
        .flatten()
        .filter(|entry| entry.path().is_dir())
    {
        for source in std::fs::read_dir(module.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            if source.path().extension().is_none_or(|ext| ext != "fol") {
                continue;
            }
            let text = std::fs::read_to_string(source.path()).unwrap_or_default();
            for line in text.lines() {
                for kind in ["fun[exp] ", "pro[exp] "] {
                    if let Some(rest) = line.strip_prefix(kind) {
                        let name: String = rest
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .collect();
                        if !name.is_empty() && !documented.contains(&name) {
                            missing.push(format!(
                                "std::{}::{name}",
                                module.file_name().to_string_lossy()
                            ));
                        }
                    }
                }
            }
        }
    }
    missing.sort();
    missing.dedup();
    assert!(
        missing.is_empty(),
        "these std routines are exported but never listed in book/src/625_library:\n  {}",
        missing.join("\n  ")
    );
}

/// The markers that say a `fol` fence is not meant to parse, on the line
/// directly above it so the claim is visible where the code is:
///
/// - design: syntax the chapter describes but the compiler does not accept;
/// - fragment: a signature listing, a grammar template, or an elided body --
///   real syntax, shown in a shape that is not a whole program.
const DESIGN_MARKER: &str = "<!-- fol: design -->";
const FRAGMENT_MARKER: &str = "<!-- fol: fragment -->";

/// Every ```fol fence, with its opening line number and whether the line
/// above it carries a marker.
fn fol_fences(text: &str) -> Vec<(usize, String, bool)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut fences = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].trim_end() == "```fol" {
            let opened = index;
            let marked =
                index > 0 && matches!(lines[index - 1].trim(), DESIGN_MARKER | FRAGMENT_MARKER);
            let mut body = Vec::new();
            index += 1;
            while index < lines.len() && lines[index].trim_end() != "```" {
                body.push(lines[index]);
                index += 1;
            }
            fences.push((opened + 1, body.join("\n"), marked));
        }
        index += 1;
    }
    fences
}

fn parses(source: &str) -> bool {
    let source = fol_stream::Source {
        call: "book.fol".to_string(),
        path: "book.fol".to_string(),
        data: source.to_string(),
        namespace: String::new(),
        package: "book".to_string(),
    };
    let Ok(mut stream) = fol_stream::FileStream::from_preloaded(vec![source]) else {
        return false;
    };
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    fol_parser::ast::AstParser::new()
        .parse_script_package(&mut lexer)
        .is_ok()
}

/// A `fol` fence is current syntax or says it is not.
///
/// A snippet passes when it parses as a file, or as the body of a routine for
/// statement-level examples. Anything else is design text and must carry
/// [`DESIGN_MARKER`]; a fence that does neither is the book claiming syntax
/// the compiler rejects. A marked fence that parses is stale the other way.
#[test]
fn every_fol_fence_parses_or_is_marked_as_design() {
    let root = repo_root();
    let mut unmarked = Vec::new();
    let mut stale_markers = Vec::new();
    for page in book_pages(&root) {
        let text = std::fs::read_to_string(&page).expect("page should be readable");
        for (line, body, marked) in fol_fences(&text) {
            let current = parses(&body)
                || parses(&format!("fun[] book_snippet(): non = {{\n{body}\n}};\n"))
                || parses(&format!("fun[] book_snippet(): int = {{\n{body}\n}};\n"));
            let label = format!("{}:{line}", page_label(&root, &page));
            match (current, marked) {
                (false, false) => unmarked.push(label),
                (true, true) => stale_markers.push(label),
                _ => {}
            }
        }
    }
    assert!(
        unmarked.is_empty(),
        "{} fol fence(s) do not parse; fix them or put `{DESIGN_MARKER}` or `{FRAGMENT_MARKER}` above the fence:\n{}",
        unmarked.len(),
        unmarked.join("\n")
    );
    assert!(
        stale_markers.is_empty(),
        "{} fence(s) carry a design or fragment marker but parse; drop the marker:\n{}",
        stale_markers.len(),
        stale_markers.join("\n")
    );
}

/// The logicals chapter is implemented surface: its fences, read in order as
/// one program, type-check and lower into the checked rule IR.
#[test]
fn the_logicals_chapter_type_checks_as_one_program() {
    let root = repo_root();
    let page = root.join("book/src/500_items/200_routines/400_logicals.md");
    let text = std::fs::read_to_string(&page).expect("the logicals chapter should be readable");
    let fences = fol_fences(&text);
    assert!(
        fences.iter().all(|(_, _, marked)| !marked),
        "the logicals chapter is implemented; no fence may carry a design or fragment marker"
    );
    let program = fences
        .iter()
        .map(|(_, body, _)| body.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let fixture = fol_testkit::TempFixture::new("fol_book_logicals");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let file = fixture.path().join("logicals.fol");
    std::fs::write(&file, program).expect("the chapter program writes");
    let mut stream = fol_stream::FileStream::from_file(file.to_str().expect("utf-8 path"))
        .expect("the chapter program loads");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let syntax = fol_parser::ast::AstParser::new()
        .parse_package(&mut lexer)
        .expect("the chapter program parses");
    let resolved = fol_resolver::resolve_package(syntax).expect("the chapter program resolves");
    let typed = fol_typecheck::Typechecker::new()
        .check_resolved_program(resolved)
        .unwrap_or_else(|errors| panic!("the chapter program should type-check: {errors:#?}"));
    let logic = typed
        .logic()
        .expect("the chapter's rule sets lower into the rule IR");
    for name in ["grandparent", "ancestor", "lonely", "reach", "uncle"] {
        assert!(
            logic.checked().program().find(name).is_some(),
            "the chapter's '{name}' should be a checked relation"
        );
    }
}

const UNCHECKED_MARKER: &str = "<!-- fol: unchecked -->";

/// `fol code check` on `source` written to a scratch file: success and output.
fn proofs_check(label: &str, source: &str) -> (bool, String) {
    let temp = crate::fixture::TempFixture::new(&format!("book_proofs_{label}"));
    std::fs::create_dir_all(temp.path()).expect("scratch directory");
    let file = temp.join("chapter.fol");
    std::fs::write(&file, source).expect("scratch source writes");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["--output", "plain", "code", "check"])
        .arg(&file)
        .current_dir(repo_root())
        .output()
        .expect("folc should run");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.success(), text)
}

/// Every fence of the Proofs chapter is one program whose theorems the kernel
/// checks. A fence marked `<!-- fol: unchecked -->` names a surface the
/// pipeline does not check yet and must still be refused, never accepted.
#[test]
fn the_proofs_chapter_checks_every_theorem() {
    let page = repo_root().join("book/src/925_proofs/_index.md");
    let text = std::fs::read_to_string(&page).expect("the Proofs chapter exists");
    let lines: Vec<&str> = text.lines().collect();
    let mut checked = Vec::new();
    let mut unchecked = Vec::new();
    for (line, body, marked) in fol_fences(&text) {
        assert!(
            !marked,
            "925_proofs:{line}: proofs fences are checked, not design text"
        );
        let unchecked_marker = line >= 2 && lines[line - 2].trim() == UNCHECKED_MARKER;
        if unchecked_marker {
            unchecked.push((line, body));
        } else {
            checked.push(body);
        }
    }
    assert!(checked.len() >= 5, "the chapter lost its proofs");
    let program = checked.join("\n\n") + "\n";
    let (ok, output) = proofs_check("checked", &program);
    assert!(ok, "the Proofs chapter's theorems must check:\n{output}");
    for (line, body) in unchecked {
        let (ok, output) = proofs_check(&format!("unchecked_{line}"), &(body + "\n"));
        assert!(
            !ok,
            "925_proofs:{line} is marked `{UNCHECKED_MARKER}` but now checks; drop the marker:\n{output}"
        );
    }
}

#[test]
fn book_pages_avoid_local_paths_and_retired_contradictions() {
    let root = repo_root();
    let mut findings = Vec::new();

    for page in book_pages(&root) {
        let label = page_label(&root, &page);
        let text = std::fs::read_to_string(&page).expect("book page should be readable");
        let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");

        if text.contains("/home/bresilla/") {
            findings.push(format!(
                "{label} contains a machine-local /home/bresilla/ link"
            ));
        }
        if label == "book/src/055_build/600_artifacts.md" {
            for retired in ["declared only", "fol code build docs"] {
                if flat.contains(retired) {
                    findings.push(format!("{label} still contains retired phrase {retired:?}"));
                }
            }
        }
        if label == "book/src/950_interop/_index.md" {
            for retired in [
                "multiple imports per artifact remain uncertified",
                "is not yet importable",
                "as sibling checkouts",
            ] {
                if flat.contains(retired) {
                    findings.push(format!("{label} still contains retired phrase {retired:?}"));
                }
            }
        }
        if label == "book/src/100_lexical/100_keywords.md" {
            for retired in [
                "No grammar accepts them yet",
                "BK_YEILD",
                "TTKVEC",
                "recomanded",
            ] {
                if text.contains(retired) {
                    findings.push(format!("{label} still contains outdated text {retired:?}"));
                }
            }
        }
        if label == "book/src/625_library/400_data.md" && flat.contains("FOL has no recursive type")
        {
            findings.push(format!("{label} still claims FOL has no recursive type"));
        }
    }

    assert!(
        findings.is_empty(),
        "book audit found stale or contradictory documentation:\n{}",
        findings.join("\n")
    );
}

fn find_invalid_non_fragment_routine_headers(label: &str, text: &str) -> Vec<String> {
    let mut invalid = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim_end();
        if let Some(info) = trimmed.strip_prefix("```") {
            let lang = info.trim();
            let is_fol_block = lang.is_empty() || lang == "fol";
            let marked =
                index > 0 && matches!(lines[index - 1].trim(), DESIGN_MARKER | FRAGMENT_MARKER);
            let mut cursor = index + 1;
            while cursor < lines.len() && lines[cursor].trim_end() != "```" {
                if is_fol_block && !marked {
                    let line = lines[cursor].trim_start();
                    let header = line.split("= {").next().unwrap_or("");
                    let missing_brackets = ["pro ", "fun ", "log ", "asm "]
                        .iter()
                        .any(|kw| line.starts_with(kw))
                        && header.contains(": ")
                        && !header.contains('(')
                        && !header.split(':').next().unwrap_or("").contains('[');
                    if missing_brackets {
                        invalid.push(format!("{label}:{}: {line}", cursor + 1));
                    }
                }
                cursor += 1;
            }
            index = cursor + 1;
            continue;
        }
        index += 1;
    }
    invalid
}

#[test]
fn book_non_fragment_routines_have_valid_headers() {
    let root = repo_root();
    let mut invalid = Vec::new();

    for page in book_pages(&root) {
        let label = page_label(&root, &page);
        let text = std::fs::read_to_string(&page).expect("book page should be readable");
        invalid.extend(find_invalid_non_fragment_routine_headers(&label, &text));
    }

    assert!(
        invalid.is_empty(),
        "non-fragment routine headers missing `[]`/`()` parameter syntax:\n{}",
        invalid.join("\n")
    );
}

#[test]
fn non_fol_closing_fence_does_not_open_phantom_fol_block() {
    let sample = concat!(
        "```sh\n",
        "echo hi\n",
        "```\n",
        "fun bad_prose: int = { return 0; };\n",
        "```\n",
        "fun real_bad: int = { return 1; };\n",
        "```\n",
    );
    let invalid = find_invalid_non_fragment_routine_headers("sample.md", sample);
    assert_eq!(
        invalid,
        vec!["sample.md:6: fun real_bad: int = { return 1; };"]
    );
}
