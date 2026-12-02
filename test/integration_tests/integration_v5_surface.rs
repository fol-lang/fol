use super::*;
use std::collections::BTreeMap;

fn plain_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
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
        out.push(ch);
    }
    out
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("fixture copy target should be creatable");
    for entry in std::fs::read_dir(from).expect("fixture directory should be readable") {
        let entry = entry.expect("fixture entry should be readable");
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("fixture file should copy");
        }
    }
}

/// Copies a `test/proof_surface` package to `<temp>/workspace`, so two copies
/// of different fixtures emit under the same package name.
fn workspace_copy(fixture: &str) -> crate::fixture::TempFixture {
    let temp_root = unique_temp_root(&format!("v5_surface_{fixture}"));
    let workspace = temp_root.child("workspace");
    copy_tree(
        &repo_root().join("test/proof_surface").join(fixture),
        &workspace,
    );
    std::fs::create_dir_all(workspace.join(".git")).expect("workspace marker should be creatable");
    workspace
}

fn emitted_rust_sources(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let build = run_fol_in_dir(root, &["code", "build", "--keep-build-dir"]);
    let stdout = plain_text(&build.stdout);
    assert!(
        build.status.success(),
        "{} should build: stdout=\n{stdout}\nstderr=\n{}",
        root.display(),
        plain_text(&build.stderr)
    );
    let crate_root = stdout
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("emitted-rust")
                .map(|rest| PathBuf::from(rest.trim()))
        })
        .expect("a kept build should report its emitted crate");

    let mut sources = BTreeMap::new();
    let mut pending = vec![crate_root.join("src")];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("emitted crate should be readable") {
            let path = entry.expect("emitted entry should be readable").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let relative = path
                    .strip_prefix(&crate_root)
                    .expect("emitted file should sit under its crate")
                    .display()
                    .to_string();
                sources.insert(relative, std::fs::read(&path).expect("emitted file reads"));
            }
        }
    }
    sources
}

#[test]
fn test_ghost_and_proof_declarations_erase_to_byte_identical_rust() {
    let with_ghosts = workspace_copy("erasure_ghost");
    let without_ghosts = workspace_copy("erasure_plain");

    let ghost_sources = emitted_rust_sources(&with_ghosts);
    let plain_sources = emitted_rust_sources(&without_ghosts);

    assert!(
        !plain_sources.is_empty(),
        "the plain program should emit Rust sources"
    );
    assert_eq!(
        ghost_sources.keys().collect::<Vec<_>>(),
        plain_sources.keys().collect::<Vec<_>>(),
        "ghost declarations must not add or remove emitted files"
    );
    for (path, plain) in &plain_sources {
        assert!(
            ghost_sources[path] == *plain,
            "emitted '{path}' differs once ghost and proof declarations are added"
        );
    }
}

#[test]
fn test_exec_logicals_build_and_answer_a_query() {
    let root = workspace_copy("logicals_run");
    let run = run_fol_in_dir(&root, &["code", "run"]);
    let combined = format!("{}\n{}", plain_text(&run.stdout), plain_text(&run.stderr));
    assert!(
        run.status.success(),
        "an exec logical should build and its query hold, got:\n{combined}"
    );
}

#[test]
fn test_exec_code_cannot_use_a_ghost_declaration() {
    let root = workspace_copy("ghost_in_exec");
    let check = run_fol_in_dir(&root, &["code", "check"]);
    let combined = format!(
        "{}\n{}",
        plain_text(&check.stdout),
        plain_text(&check.stderr)
    );
    assert!(
        !check.status.success(),
        "exec code naming a ghost should fail"
    );
    assert!(
        combined.contains("V1001")
            && combined.contains("names 'twice', a ghost or proof declaration"),
        "the rejection should be V1001 naming the ghost declaration, got:\n{combined}"
    );
    assert!(
        !combined.contains("T1002"),
        "ghost use is V1001 only, got:\n{combined}"
    );
}

#[test]
fn test_logic_codes_explain_themselves() {
    let output = run_fol(&["code", "explain", "Q1002"]);
    let stdout = plain_text(&output.stdout);
    assert!(output.status.success(), "explain should succeed: {stdout}");
    assert!(
        stdout.contains("negation inside a recursive component"),
        "Q1002 should explain itself, got:\n{stdout}"
    );
    let retired = run_fol(&["code", "explain", "T1009"]);
    assert!(
        !retired.status.success(),
        "the pending-logicals code is gone: {}",
        plain_text(&retired.stdout)
    );
}

fn plain_output(output: &std::process::Output) -> String {
    format!(
        "{}\n{}",
        plain_text(&output.stdout),
        plain_text(&output.stderr)
    )
}

#[test]
fn test_check_proves_theorems_and_reports_axioms_and_caches_verdicts() {
    let root = workspace_copy("erasure_ghost");
    let first = run_fol_in_dir(&root, &["code", "check"]);
    let first_text = plain_output(&first);
    assert!(
        first.status.success(),
        "the proofs should check:\n{first_text}"
    );
    assert!(
        first_text.contains("2 theorem(s) proved")
            && first_text.contains("workspace::excluded_middle: assumed by `thm[axm]`"),
        "check should count theorems and report the axiom:\n{first_text}"
    );
    let proof_dir = root.join(".fol/build/proof");
    let caches: Vec<_> = std::fs::read_dir(&proof_dir)
        .expect("the verdict cache should live in the build directory")
        .flatten()
        .collect();
    assert_eq!(caches.len(), 1, "one cache file per package");

    let second = run_fol_in_dir(&root, &["code", "check"]);
    let second_text = plain_output(&second);
    assert!(
        second.status.success() && second_text.contains("(2 from the verdict cache)"),
        "a second check should replay cached verdicts:\n{second_text}"
    );
    let recheck = run_fol_in_dir(&root, &["code", "check", "--recheck"]);
    let recheck_text = plain_output(&recheck);
    assert!(
        recheck.status.success() && !recheck_text.contains("verdict cache"),
        "--recheck should ignore the cache:\n{recheck_text}"
    );
}

/// A theorem about `twice`, which calls `bump`; only `bump` changes.
const CALLER_AND_CALLEE: &str = "fun[exp] bump(x: int): int = {
    return x + 1;
};

fun[exp] twice(x: int): int = {
    return bump(bump(x));
};

thm twice_one: twice(1) == 3 = prf { evl; };

pro[] main(): int = {
    return twice(1) - 3;
};
";

#[test]
fn test_a_changed_callee_rechecks_its_callers_theorem() {
    let root = workspace_copy("erasure_ghost");
    let main = root.join("src/main.fol");
    std::fs::write(&main, CALLER_AND_CALLEE).expect("fixture source writes");
    let first = run_fol_in_dir(&root, &["code", "check"]);
    let first_text = plain_output(&first);
    assert!(
        first.status.success()
            && first_text.contains("1 theorem(s) proved")
            && !first_text.contains("verdict cache"),
        "the first check proves the theorem:\n{first_text}"
    );
    let second = run_fol_in_dir(&root, &["code", "check"]);
    let second_text = plain_output(&second);
    assert!(
        second.status.success() && second_text.contains("(1 from the verdict cache)"),
        "an unchanged program replays the verdict:\n{second_text}"
    );
    let changed = CALLER_AND_CALLEE.replace("return x + 1;", "return 1 + x;");
    assert_ne!(changed, CALLER_AND_CALLEE);
    std::fs::write(&main, changed).expect("fixture source writes");
    let third = run_fol_in_dir(&root, &["code", "check"]);
    let third_text = plain_output(&third);
    assert!(
        third.status.success()
            && third_text.contains("1 theorem(s) proved")
            && !third_text.contains("verdict cache"),
        "a changed callee proves the caller's theorem again, not from the cache:\n{third_text}"
    );
}

#[test]
fn test_a_failing_proof_fails_check_and_build_with_its_goal() {
    let root = workspace_copy("erasure_ghost");
    let main = root.join("src/main.fol");
    let source = std::fs::read_to_string(&main).expect("fixture source reads");
    std::fs::write(
        &main,
        format!("{source}\nthm wrong(n: nat): n + 1 == n = prf {{\n    rfl;\n}};\n"),
    )
    .expect("fixture source writes");
    for command in ["check", "build"] {
        let output = run_fol_in_dir(&root, &["code", command]);
        let text = plain_output(&output);
        assert!(
            !output.status.success(),
            "`code {command}` must fail:\n{text}"
        );
        assert!(
            text.contains("V1004") && text.contains("|- n + 1 == n"),
            "`code {command}` should print V1004 with the goal:\n{text}"
        );
    }
}

#[test]
fn test_proof_tool_lists_axioms_shows_reflections_and_prints_goals() {
    let root = workspace_copy("erasure_ghost");
    let axioms = run_fol_in_dir(&root, &["tool", "proof", "axioms", "excluded_middle"]);
    let axioms_text = plain_output(&axioms);
    assert!(
        axioms.status.success() && axioms_text.contains("workspace::excluded_middle: assumed"),
        "axioms should report the assumption:\n{axioms_text}"
    );
    let clean = run_fol_in_dir(&root, &["tool", "proof", "axioms", "even_four"]);
    assert!(
        plain_output(&clean).contains("workspace::even_four: no axioms"),
        "even_four rests on no axiom:\n{}",
        plain_output(&clean)
    );

    let show = run_fol_in_dir(&root, &["tool", "proof", "show", "half_sum"]);
    let show_text = plain_output(&show);
    assert!(
        show.status.success()
            && show_text.contains("fun workspace::half_sum(a: int, b: int): int = {")
            && show_text.contains("check (a + b) fits int;"),
        "show should print the reflected definition:\n{show_text}"
    );

    let source = std::fs::read_to_string(root.join("src/main.fol")).expect("source reads");
    let line = source
        .lines()
        .position(|l| l.trim() == "unf half_sum;")
        .expect("the fixture unfolds half_sum")
        + 1;
    let position = format!("src/main.fol:{line}:5");
    let goals = run_fol_in_dir(&root, &["tool", "proof", "goals", &position]);
    let goals_text = plain_output(&goals);
    assert!(
        goals.status.success()
            && goals_text.contains("h: (0 <= a and a <= b) and b <= 1000000")
            && goals_text.contains("|- out::holds(workspace::half_sum(a, b)"),
        "goals should print the goal before `unf`:\n{goals_text}"
    );

    let missing = run_fol_in_dir(&root, &["tool", "proof", "axioms", "no_such_theorem"]);
    assert!(!missing.status.success(), "an unknown theorem is an error");
}

/// Ghost and proof declarations appended to an example by the erasure gate.
const INJECTED_GHOSTS: &str = "
typ[gho] zz_erasure_list(T): ent = {
    con zz_nil;
    con zz_cons(head: T, tail: zz_erasure_list[T]);
};

fun[gho] zz_erasure_len(T)(xs: zz_erasure_list[T]): nat = when(xs) {
    is zz_nil -> 0;
    is zz_cons(_, tail) -> zz_erasure_len(tail) + 1;
};

log[gho] zz_erasure_even(n: nat) = {
    zero => n == 0;
    step => exi k: nat, n == k + 2 and zz_erasure_even(k);
};

thm zz_erasure_even_two: zz_erasure_even(2) = prf {
    app zz_erasure_even::step;
    app zz_erasure_even::zero;
};

thm zz_erasure_swap(p, q: prp): p and q -> q and p = prf {
    fix h;
    cas h { is intro(hp, hq) -> { ctr; qed hq; qed hp; }; };
};
";

/// The emitted Rust of the package at `root`, or the error that stopped it.
fn emitted_in_process(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let discovered = fol_frontend::require_discovered_root(root).map_err(|e| format!("{e:?}"))?;
    let mut config = fol_frontend::FrontendConfig {
        working_directory: root.to_path_buf(),
        build_root_override: Some(root.join(".fol/build")),
        ..fol_frontend::FrontendConfig::default()
    };
    config.std_root_override = Some(repo_root().join("lang/library/std"));
    config.package_store_root_override = Some(repo_root().join("lang/library"));
    let workspace = fol_frontend::load_frontend_workspace(&discovered, &config)
        .map_err(|e| format!("{e:?}"))?;
    let result =
        fol_frontend::emit_rust_with_config(&workspace, &config).map_err(|e| format!("{e:?}"))?;
    let mut sources = BTreeMap::new();
    for artifact in &result.artifacts {
        if artifact.kind != fol_frontend::FrontendArtifactKind::EmittedRust {
            continue;
        }
        let Some(crate_root) = artifact.path.clone() else {
            continue;
        };
        let mut pending = vec![crate_root.join("src")];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir)
                .expect("emitted crate reads")
                .flatten()
            {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let relative = path
                        .strip_prefix(&crate_root)
                        .expect("emitted file sits under its crate")
                        .display()
                        .to_string();
                    sources.insert(relative, std::fs::read(&path).expect("emitted file reads"));
                }
            }
        }
    }
    Ok(sources)
}

/// The source file of `package` the gate appends its ghost declarations to.
fn injection_target(package: &Path) -> Option<PathBuf> {
    for name in ["src/main.fol", "src/lib.fol"] {
        if package.join(name).is_file() {
            return Some(package.join(name));
        }
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(package.join("src"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "fol"))
        .collect();
    found.sort();
    found.into_iter().next()
}

/// Definition of done item 2: for every example package, the emitted Rust is
/// byte-identical with and without ghost and proof declarations. Each example
/// is emitted as written and again with `INJECTED_GHOSTS` appended, at the
/// same path, so nothing but the ghosts differs. An example that does not emit
/// on its own (a `fail_*` program, a library without an entry, a C import
/// whose native artifacts are built elsewhere) must fail identically.
#[test]
fn test_every_example_emits_byte_identical_rust_with_ghost_declarations() {
    let mut examples: Vec<PathBuf> = std::fs::read_dir(repo_root().join("examples"))
        .expect("examples should be readable")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("build.fol").is_file() && injection_target(p).is_some())
        .collect();
    examples.sort();
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8);
    let chunks: Vec<Vec<PathBuf>> = (0..workers)
        .map(|w| examples.iter().skip(w).step_by(workers).cloned().collect())
        .collect();
    let results: Vec<(usize, usize, Vec<String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .into_iter()
            .enumerate()
            .map(|(w, chunk)| {
                scope.spawn(move || {
                    let temp = unique_temp_root(&format!("v5_erasure_gate_{w}"));
                    let (mut emitted, mut refused) = (0, 0);
                    let mut failures = Vec::new();
                    for example in chunk {
                        let name = example.file_name().unwrap().to_string_lossy().to_string();
                        let root = temp.join(&name);
                        copy_tree(&example, &root);
                        std::fs::create_dir_all(root.join(".git")).expect("marker");
                        let plain = emitted_in_process(&root);
                        let _ = std::fs::remove_dir_all(root.join(".fol"));
                        let target = injection_target(&root).expect("a source file");
                        let mut source = std::fs::read_to_string(&target).expect("source reads");
                        source.push_str(INJECTED_GHOSTS);
                        std::fs::write(&target, source).expect("source writes");
                        match (plain, emitted_in_process(&root)) {
                            (Ok(a), Ok(b)) if a == b && !a.is_empty() => emitted += 1,
                            (Ok(_), Ok(_)) => {
                                failures.push(format!("{name}: emitted Rust differs"))
                            }
                            (Err(a), Err(b)) if a == b => refused += 1,
                            (Err(a), Err(b)) => {
                                failures.push(format!("{name}: the failure changed:\n{a}\n{b}"))
                            }
                            (Ok(_), Err(e)) => {
                                failures.push(format!("{name}: no longer emits with ghosts: {e}"))
                            }
                            (Err(e), Ok(_)) => {
                                failures.push(format!("{name}: emits only with ghosts: {e}"))
                            }
                        }
                    }
                    (emitted, refused, failures)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("worker"))
            .collect()
    });
    let emitted: usize = results.iter().map(|r| r.0).sum();
    let refused: usize = results.iter().map(|r| r.1).sum();
    let failures: Vec<String> = results.into_iter().flat_map(|r| r.2).collect();
    assert!(
        failures.is_empty(),
        "erasure gate failures:\n{}",
        failures.join("\n")
    );
    assert_eq!(
        emitted + refused,
        examples.len(),
        "every example is compared"
    );
    assert!(
        emitted >= 120,
        "only {emitted} of {} examples emitted Rust to compare",
        examples.len()
    );
}

/// The indented lines after `heading` in an explanation body.
fn explain_example(body: &str, heading: &str) -> String {
    let lines = body.lines().skip_while(|l| l.trim() != heading).skip(1);
    let mut out = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            break;
        }
        out.push(line.trim_start().to_string());
    }
    out.join("\n") + "\n"
}

/// Every V-family `fol code explain` entry's failing example fails with its
/// code and its fixed example checks.
#[test]
fn test_proof_explanations_show_examples_that_behave_as_described() {
    let temp = unique_temp_root("v5_explain_examples");
    std::fs::create_dir_all(temp.path()).expect("scratch directory");
    for number in 1001..=1008 {
        let code = format!("V{number}");
        let entry = fol_diagnostics::explanation(&code)
            .unwrap_or_else(|| panic!("{code} has an explanation"));
        for (heading, should_pass) in [("Failing:", false), ("Fixed:", true)] {
            let source = explain_example(entry.body, heading);
            let file = temp.join(format!(
                "{code}_{}.fol",
                if should_pass { "fixed" } else { "failing" }
            ));
            std::fs::write(&file, &source).expect("example writes");
            let output = run_fol(&["code", "check", file.to_str().expect("utf-8 path")]);
            let text = plain_output(&output);
            if should_pass {
                assert!(
                    output.status.success(),
                    "{code} fixed example should check:\n{source}\n{text}"
                );
            } else {
                assert!(
                    !output.status.success() && text.contains(&code),
                    "{code} failing example should fail with {code}:\n{source}\n{text}"
                );
            }
        }
    }
}
