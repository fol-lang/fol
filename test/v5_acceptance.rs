//! The V5 acceptance programs: the logicals of `plan/FINISHED/V5_LOGIC.md`
//! under `test/logic/` and the proofs of `plan/FINISHED/V5_PROOF.md` under
//! `test/proof/`.
//!
//! Each file names its intended outcome on its first line:
//!
//! - `// expect: exit N` -- checks clean, builds, and exits with status `N`;
//! - `// expect: check` -- checks clean (a proof file has nothing to run);
//! - `// expect: Q1001` (any code) -- fails `fol code check` with that code.
//!
//! Every directory has its intended outcome. Each logic accept program builds
//! and its `main`, which checks every answer it queries, exits with the named
//! status; each logic reject program reports its Q-code and no other code. Each
//! proof accept program checks, and each proof reject program fails with its
//! V-code. A subdirectory of `test/logic/accept` is one program over packages:
//! its `main.fol` and one `loc` package per subdirectory of its own. A
//! subdirectory of `test/proof/accept` is a package a proof program imports.

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[derive(Debug, PartialEq, Eq)]
enum Expect {
    Exit(i32),
    Check,
    Code(String),
}

fn expectation(source: &str) -> Option<Expect> {
    let header = source.lines().next()?.strip_prefix("// expect: ")?.trim();
    if header == "check" {
        return Some(Expect::Check);
    }
    if let Some(status) = header.strip_prefix("exit ") {
        return status.parse().ok().map(Expect::Exit);
    }
    let code = header.as_bytes();
    (code.len() == 5 && code[0].is_ascii_uppercase() && code[1..].iter().all(u8::is_ascii_digit))
        .then(|| Expect::Code(header.to_string()))
}

fn programs(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{} should be readable: {error}", dir.display()))
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "fol"))
        .collect();
    found.sort();
    found
}

/// Every diagnostic code parse, resolve, and typecheck report for a program.
fn diagnostic_codes(path: &Path) -> Vec<String> {
    use fol_diagnostics::ToDiagnostic;
    let path = path.to_str().expect("program paths are utf-8");
    let mut stream = fol_stream::FileStream::from_file(path).expect("program should open");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let syntax = match fol_parser::ast::AstParser::new().parse_package(&mut lexer) {
        Ok(syntax) => syntax,
        Err(diagnostics) => {
            return diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code.to_string())
                .collect()
        }
    };
    let resolved = match fol_resolver::resolve_package(syntax) {
        Ok(resolved) => resolved,
        Err(errors) => {
            return errors
                .iter()
                .map(|error| error.to_diagnostic().code.to_string())
                .collect()
        }
    };
    match fol_typecheck::Typechecker::new().check_resolved_program(resolved) {
        Ok(_) => Vec::new(),
        Err(errors) => errors
            .iter()
            .map(|error| error.to_diagnostic().code.to_string())
            .collect(),
    }
}

const BUILD_FOL: &str = "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"acceptance\", version = \"0.1.0\" });\n    var graph = build.graph();\n    var app = graph.add_exe({ name = \"acceptance\", root = \"src/main.fol\", fol_model = \"memo\" });\n    graph.install(app);\n    graph.add_run(app);\n    return;\n};\n";

/// Every subdirectory of `dir`.
fn fixture_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{} should be readable: {error}", dir.display()))
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    found.sort();
    found
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("a copy target should be creatable");
    for entry in std::fs::read_dir(from)
        .expect("a fixture directory reads")
        .flatten()
    {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target);
        } else {
            std::fs::copy(&path, &target).expect("a fixture file copies");
        }
    }
}

/// Builds `program` as the root of a fresh memo package and runs it, returning
/// its exit status. Each directory in `packages` is copied beside the package
/// root, where a `loc` import of `../../<name>` finds it.
fn build_and_run(program: &Path, packages: &[PathBuf]) -> i32 {
    let fixture = fol_testkit::TempFixture::new("fol_v5_logic_accept");
    let root = fixture.path().join("acceptance");
    std::fs::create_dir_all(root.join("src")).expect("package root should be creatable");
    std::fs::create_dir_all(root.join(".git")).expect("workspace marker should be creatable");
    std::fs::write(root.join("build.fol"), BUILD_FOL).expect("build.fol should write");
    std::fs::copy(program, root.join("src/main.fol")).expect("program should copy");
    for package in packages {
        let name = package.file_name().expect("a package directory has a name");
        copy_dir(package, &fixture.path().join(name));
    }
    let build = std::process::Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .current_dir(&root)
        .output()
        .expect("the compiler should run");
    assert!(
        build.status.success(),
        "{} should build:\n{}{}",
        program.display(),
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let binary = root.join(".fol/install/bin/acceptance");
    let run = std::process::Command::new(&binary)
        .output()
        .unwrap_or_else(|error| panic!("{} should run: {error}", binary.display()));
    run.status
        .code()
        .unwrap_or_else(|| panic!("{} ended by a signal", program.display()))
}

#[test]
fn logic_acceptance_programs_answer_their_queries() {
    let found = programs(&repo_root().join("test/logic/accept"));
    assert!(found.len() >= 3, "test/logic/accept holds the L0 programs");
    for path in found {
        let source = std::fs::read_to_string(&path).expect("program should be readable");
        let Some(Expect::Exit(status)) = expectation(&source) else {
            panic!("{} must open with `// expect: exit N`", path.display());
        };
        assert_eq!(
            diagnostic_codes(&path),
            Vec::<String>::new(),
            "{} should check clean",
            path.display()
        );
        assert_eq!(
            build_and_run(&path, &[]),
            status,
            "{} exits with the number of wrong answers; expected {status}",
            path.display()
        );
    }
}

/// A directory under `test/logic/accept` is a program over packages: its
/// `main.fol` names its outcome and imports each subdirectory as a `loc`
/// package. It checks and runs as part of building.
#[test]
fn logic_acceptance_programs_over_packages_answer_their_queries() {
    let found = fixture_dirs(&repo_root().join("test/logic/accept"));
    assert!(
        !found.is_empty(),
        "test/logic/accept holds a program over packages"
    );
    for dir in found {
        let main = dir.join("main.fol");
        let source = std::fs::read_to_string(&main)
            .unwrap_or_else(|error| panic!("{} should be readable: {error}", main.display()));
        let Some(Expect::Exit(status)) = expectation(&source) else {
            panic!("{} must open with `// expect: exit N`", main.display());
        };
        let packages = fixture_dirs(&dir);
        assert!(!packages.is_empty(), "{} imports no package", dir.display());
        assert_eq!(
            build_and_run(&main, &packages),
            status,
            "{} exits with the number of wrong answers; expected {status}",
            main.display()
        );
    }
}

#[test]
fn every_logic_diagnostic_has_a_program_that_reports_only_its_code() {
    let found = programs(&repo_root().join("test/logic/reject"));
    assert!(
        found.len() >= 7,
        "test/logic/reject holds one program per Q-code"
    );
    for path in &found {
        let source = std::fs::read_to_string(path).expect("program should be readable");
        let Some(Expect::Code(code)) = expectation(&source) else {
            panic!("{} must open with `// expect: <CODE>`", path.display());
        };
        assert!(code.starts_with('Q'), "{} names {code}", path.display());
        let codes = diagnostic_codes(path);
        assert!(
            !codes.is_empty() && codes.iter().all(|found| *found == code),
            "{} should report {code} and nothing else, got {codes:?}",
            path.display()
        );
    }
    let named: Vec<String> = programs(&repo_root().join("test/logic/reject"))
        .iter()
        .filter_map(|path| expectation(&std::fs::read_to_string(path).ok()?))
        .filter_map(|expect| match expect {
            Expect::Code(code) => Some(code),
            _ => None,
        })
        .collect();
    for code in (1001..=1007).map(|number| format!("Q{number}")) {
        assert!(
            named.contains(&code),
            "no program under test/logic/reject expects {code}"
        );
    }
}

/// `fol code check <path>`: whether it succeeded, and its output without ANSI.
fn fol_check(path: &Path) -> (bool, String) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "check"])
        .arg(path)
        .current_dir(repo_root())
        .output()
        .expect("folc should run");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && matches!(chars.peek(), Some('[')) {
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        plain.push(ch);
    }
    (output.status.success(), plain)
}

#[test]
fn proof_acceptance_programs_check() {
    let found = programs(&repo_root().join("test/proof/accept"));
    assert!(found.len() >= 5, "test/proof/accept holds {}", found.len());
    for path in found {
        let source = std::fs::read_to_string(&path).expect("program should be readable");
        assert_eq!(
            expectation(&source),
            Some(Expect::Check),
            "{} must open with `// expect: check`",
            path.display()
        );
        let (ok, output) = fol_check(&path);
        assert!(ok, "{} should check:\n{output}", path.display());
    }
}

#[test]
fn every_proof_diagnostic_has_a_program_that_fails_with_it() {
    let found = programs(&repo_root().join("test/proof/reject"));
    let mut named = Vec::new();
    for path in found {
        let source = std::fs::read_to_string(&path).expect("program should be readable");
        let Some(Expect::Code(code)) = expectation(&source) else {
            panic!("{} must open with `// expect: <CODE>`", path.display());
        };
        assert!(code.starts_with('V'), "{}: {code}", path.display());
        let (ok, output) = fol_check(&path);
        assert!(!ok, "{} should be refused:\n{output}", path.display());
        assert!(
            output.contains(&code),
            "{} should fail with {code}:\n{output}",
            path.display()
        );
        assert!(
            !output.contains("panicked"),
            "{}:\n{output}",
            path.display()
        );
        named.push(code);
    }
    for code in (1001..=1008).map(|number| format!("V{number}")) {
        assert!(
            named.contains(&code),
            "no program under test/proof/reject expects {code}"
        );
    }
}
