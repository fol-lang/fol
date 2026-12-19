use super::*;
use crate::v3_example_inventory::{
    assert_checked_in_example_directories, V3FailureExample, V3_MEM_M1_FAILURES,
    V3_MEM_M1_POSITIVES, V3_MEM_M2_FAILURES, V3_MEM_M2_POSITIVES, V3_MEM_M3_FAILURES,
    V3_MEM_M3_POSITIVES, V3_PROC_M1_FAILURES, V3_PROC_M1_POSITIVES, V3_PROC_M2_FAILURES,
    V3_PROC_M2_POSITIVES, V3_PROC_M3_FAILURES, V3_PROC_M3_POSITIVES, V3_PROC_M4_FAILURES,
    V3_PROC_M4_POSITIVES,
};
use fol_editor::{LspDefinitionParams, LspHover, LspHoverParams, LspLocation};

fn strip_ansi(value: &str) -> String {
    let mut stripped = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && matches!(chars.peek(), Some('[')) {
            chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }

        stripped.push(ch);
    }

    stripped
}

/// `main`'s `int` return is the process exit status, and these examples answer
/// with a computed value rather than a status. What a build-and-run check
/// establishes is that the program reached its own end: it was not killed by a
/// signal and did not abort through the runtime's panic status. The output
/// assertions beside each call carry the behavioral weight.
fn assert_ran_to_its_own_end(output: &std::process::Output, context: &str) {
    let stdout = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&output.stderr));
    let code = output.status.code();
    assert!(
        code.is_some(),
        "{context} should terminate on its own terms, not on a signal: stdout=\n{stdout}\nstderr=\n{stderr}"
    );
    assert_ne!(
        code,
        Some(101),
        "{context} should not abort with a runtime panic: stdout=\n{stdout}\nstderr=\n{stderr}"
    );
}

fn find_file_by_name(root: &std::path::Path, target_name: &str) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries {
        let entry = entry.ok()?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file_by_name(&path, target_name) {
                return Some(found);
            }
        } else if path.file_name().and_then(|name| name.to_str()) == Some(target_name) {
            return Some(path);
        }
    }
    None
}

fn collect_rust_source_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(collect_rust_source_files(&path));
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            found.push(path);
        }
    }
    found
}

fn collect_text_matches(
    path: &std::path::Path,
    excluded: &std::path::Path,
    needles: &[&str],
    matches: &mut Vec<String>,
) -> Result<(), String> {
    if path == excluded {
        return Ok(());
    }

    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| format!("failed to inspect '{}': {error}", path.display()))?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if metadata.is_dir() {
        let mut entries = std::fs::read_dir(path)
            .map_err(|error| format!("failed to read '{}': {error}", path.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("failed to enumerate '{}': {error}", path.display()))?;
        entries.sort_by_key(|entry| entry.path());
        for entry in entries {
            if entry.file_name() == ".fol" {
                continue;
            }
            collect_text_matches(&entry.path(), excluded, needles, matches)?;
        }
        return Ok(());
    }
    if !metadata.is_file() {
        return Ok(());
    }

    let contents = std::fs::read(path)
        .map_err(|error| format!("failed to read '{}': {error}", path.display()))?;
    for needle in needles {
        if contents
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
        {
            matches.push(format!("{} contains {needle:?}", path.display()));
        }
    }
    Ok(())
}

fn emitted_crate_root(output: &std::process::Output) -> std::path::PathBuf {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let root = stdout
        .lines()
        .find_map(|line| {
            let plain = strip_ansi(line);
            if let Some(tail) = plain.split("crate_root=").nth(1) {
                return tail
                    .split(" binary=")
                    .next()
                    .map(str::trim)
                    .map(str::to_string);
            }
            if plain.contains("emitted-rust") {
                return plain.split_whitespace().last().map(str::to_string);
            }
            None
        })
        .expect("compile success should report a crate root");
    std::path::PathBuf::from(root)
}

fn built_binary_path(output: &std::process::Output) -> std::path::PathBuf {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let binary = stdout
        .lines()
        .find_map(|line| {
            let plain = strip_ansi(line);
            if let Some(tail) = plain.split("binary=").nth(1) {
                return Some(tail.trim().to_string());
            }
            if let Some(after) = plain.split("binary").nth(1) {
                return after.split_whitespace().next().map(str::to_string);
            }
            None
        })
        .expect("compile success should report a binary path");
    std::path::PathBuf::from(binary)
}

fn example_declares_bundled_std(root: &std::path::Path) -> bool {
    std::fs::read_to_string(root.join("build.fol"))
        .map(|source| {
            source.contains("source = \"internal\"") && source.contains("target = \"standard\"")
        })
        .unwrap_or(false)
}

fn run_example_compile(root: &std::path::Path, keep_build_dir: bool) -> std::process::Output {
    if example_declares_bundled_std(root) {
        if keep_build_dir {
            run_fol_with_store_in_dir(
                root,
                &repo_root().join("lang/library"),
                &["code", "build", "--keep-build-dir"],
            )
        } else {
            run_fol_with_store_in_dir(root, &repo_root().join("lang/library"), &["code", "build"])
        }
    } else if keep_build_dir {
        run_fol_in_dir(root, &["code", "build", "--keep-build-dir"])
    } else {
        run_fol_in_dir(root, &["code", "build"])
    }
}

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) {
    std::fs::create_dir_all(dst).expect("should create destination directory");
    for entry in std::fs::read_dir(src).expect("should read source directory") {
        let entry = entry.expect("should read source entry");
        let file_type = entry.file_type().expect("should read source file type");
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&from, &to);
        } else {
            std::fs::copy(&from, &to).expect("should copy source file");
        }
    }
}

fn write_temp_app(root_name: &str, main_source: &str) -> crate::fixture::TempFixture {
    let root = unique_temp_root(root_name);
    std::fs::create_dir_all(root.join("src")).expect("temp app src should exist");
    std::fs::write(
        root.join("build.fol"),
        format!(
            "pro[] build(): non = {{\n    var build = .build();\n    build.meta({{\n        name = \"{root_name}\",\n        version = \"0.1.0\",\n    }});\n\n    var graph = build.graph();\n    graph.add_exe({{\n        name = \"{root_name}\",\n        root = \"src/main.fol\",\n        fol_model = \"memo\",\n    }});\n    return;\n}};\n"
        ),
    )
    .expect("temp app build file should write");
    std::fs::write(root.join("src/main.fol"), main_source)
        .expect("temp app main source should write");
    root
}

fn temp_example_root(example_path: &str) -> crate::fixture::TempFixture {
    let source = repo_root().join(example_path);
    let temp_root = unique_temp_root(&format!("example_copy_{}", example_path.replace('/', "_")));
    let target = temp_root.child("workspace");
    copy_dir_all(&source, &target);
    std::fs::create_dir_all(target.join(".git"))
        .expect("copied example workspace marker should be creatable");
    target
}

fn materialize_local_bundled_std_alias_as(root: &std::path::Path, alias: &str) {
    let bundled_std_root =
        fol_package::available_bundled_std_root().expect("bundled std root should exist");
    copy_dir_all(&bundled_std_root, &root.join(".fol/pkg").join(alias));
    std::fs::write(root.join("fol.work.yaml"), "package_store_root: .fol/pkg\n")
        .expect("should write workspace package-store override");
}

fn materialize_local_bundled_std_alias(root: &std::path::Path) {
    materialize_local_bundled_std_alias_as(root, "std");
}

fn expected_runtime_import_for_model(model: &str) -> String {
    format!("use fol_runtime::{model} as rt;")
}

fn positive_runtime_model_examples() -> &'static [(&'static str, &'static str)] {
    &[
        ("examples/core_run_min", "core"),
        ("examples/core_blink_shape", "core"),
        ("examples/core_dfr", "core"),
        ("examples/core_records", "core"),
        ("examples/core_surface_showcase", "core"),
        ("examples/memo_run_min", "memo"),
        ("examples/memo_defaults", "memo"),
        ("examples/memo_containers", "memo"),
        ("examples/memo_collections", "memo"),
        ("examples/memo_surface_showcase", "memo"),
        ("examples/std_bundled_fmt", "std"),
        ("examples/std_bundled_io", "std"),
        ("examples/std_explicit_pkg", "std"),
        ("examples/std_cli", "std"),
        ("examples/std_echo_min", "std"),
        ("examples/std_named_calls", "std"),
        ("examples/std_substrate_echo", "std"),
        ("examples/std_surface_showcase", "std"),
        ("examples/mixed_models_workspace", "std"),
    ]
}

#[test]
fn test_generic_routine_m1_example_opens_cleanly_and_dumps_lowered() {
    let root = temp_example_root("examples/generic_routine_m1");

    let main = root.join("src/main.fol");
    let uri = format!("file://{}", main.display());
    let text = std::fs::read_to_string(&main).expect("generic routine example source should load");
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    let diagnostics = server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri,
                        language_id: "fol".to_string(),
                        version: 1,
                        text: text.clone(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen should succeed");
    assert!(
        diagnostics
            .iter()
            .all(|published| published.diagnostics.is_empty()),
        "generic routine M1 example should stay editor-clean before lowering: {diagnostics:#?}"
    );

    let build = run_fol_in_dir(&root, &["--dump-lowered", "."]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&build.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&build.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        build.status.success(),
        "generic routine M1 example should dump lowered output: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        combined.contains("GenericParameter"),
        "generic routine M1 example should surface lowered generic parameter types: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
}

#[test]
fn test_generic_routine_pair_m1_example_opens_cleanly_and_dumps_lowered() {
    let root = temp_example_root("examples/generic_routine_pair_m1");

    let main = root.join("src/main.fol");
    let uri = format!("file://{}", main.display());
    let text =
        std::fs::read_to_string(&main).expect("generic pair routine example source should load");
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    let diagnostics = server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri,
                        language_id: "fol".to_string(),
                        version: 1,
                        text: text.clone(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen should succeed");
    assert!(
        diagnostics
            .iter()
            .all(|published| published.diagnostics.is_empty()),
        "generic pair M1 example should stay editor-clean before lowering: {diagnostics:#?}"
    );

    let build = run_fol_in_dir(&root, &["--dump-lowered", "."]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&build.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&build.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(build.status.success());
    assert!(
        combined.contains("GenericParameter"),
        "generic pair M1 example should surface lowered generic parameter types: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
}

#[test]
fn test_generic_routine_cross_file_m1_example_opens_cleanly_and_dumps_lowered() {
    let root = temp_example_root("examples/generic_routine_cross_file_m1");

    let main = root.join("src/main.fol");
    let uri = format!("file://{}", main.display());
    let text = std::fs::read_to_string(&main)
        .expect("cross-file generic routine example source should load");
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    let diagnostics = server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri,
                        language_id: "fol".to_string(),
                        version: 1,
                        text: text.clone(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen should succeed");
    assert!(
        diagnostics
            .iter()
            .all(|published| published.diagnostics.is_empty()),
        "cross-file generic M1 example should stay editor-clean before lowering: {diagnostics:#?}"
    );

    let build = run_fol_in_dir(&root, &["--dump-lowered", "."]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&build.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&build.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(build.status.success());
    assert!(
        combined.contains("GenericParameter"),
        "cross-file generic M1 example should surface lowered generic parameter types: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
}

#[test]
fn test_generic_routine_m1_example_builds_and_executes_backend_binary() {
    let root = temp_example_root("examples/generic_routine_m1");
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic routine M1 example should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic routine M1 binary should execute");
    assert_ran_to_its_own_end(&run, "generic routine M1 backend binary");
}

#[test]
fn test_generic_routine_pair_m1_example_builds_and_executes_backend_binary() {
    let root = temp_example_root("examples/generic_routine_pair_m1");
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic pair M1 example should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic pair M1 binary should execute");
    assert_ran_to_its_own_end(&run, "generic pair M1 backend binary");
}

#[test]
fn test_generic_routine_cross_file_m1_builds_and_executes_backend_binary() {
    let root = temp_example_root("examples/generic_routine_cross_file_m1");
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "cross-file generic M1 example should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("cross-file generic M1 binary should execute");
    assert_ran_to_its_own_end(&run, "cross-file generic M1 backend binary");
}

#[test]
fn test_receiver_qualified_generic_routines_build_and_run() {
    let root = write_temp_app(
        "receiver_generic_m1",
        "typ Box: rec = {\n    value: int\n};\n\nvar current: Box = { value = 1 };\n\nfun (Box)pick(T)(value: T): T = {\n    return value;\n};\n\nfun[] main(): int = {\n    return current.pick(7);\n};\n",
    );
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "receiver-qualified generic routine should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("receiver-qualified generic binary should execute");
    assert_ran_to_its_own_end(&run, "receiver-qualified generic backend binary");
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_instantiated_generic_receiver_routines_build_and_run() {
    let root = write_temp_app(
        "receiver_generic_type_exec",
        "typ Box(T): rec = {\n    value: T\n};\n\nfun (Box[int])area(): int = {\n    return 1;\n};\n\nfun[] main(): int = {\n    var box: Box[int] = { value = 7 };\n    return box.area();\n};\n",
    );
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "instantiated generic receiver routine should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("instantiated generic receiver binary should execute");
    assert_ran_to_its_own_end(&run, "instantiated generic receiver backend binary");
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_default_argument_generic_routines_build_and_run() {
    let root = write_temp_app(
        "default_generic_m1",
        "fun pick(T)(value: T, fallback: int = 1): T = {\n    return value;\n};\n\nfun[] main(): int = {\n    return pick(7);\n};\n",
    );
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "default-argument generic routine should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("default-argument generic binary should execute");
    assert_ran_to_its_own_end(&run, "default-argument generic backend binary");
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_recoverable_generic_routines_with_concrete_error_types_build_and_run() {
    let root = write_temp_app(
        "recoverable_generic_m1",
        "fun pick(T)(value: T): T = {\n    return value;\n};\n\nfun bounce(T)(value: T, fail: bol): T / str = {\n    when(fail) {\n        case(true) { report(\"bad\"); }\n        * { return pick(value); }\n    }\n};\n\nfun[] main(): int = {\n    when(check(bounce(7, false))) {\n        case(true) { return 0; }\n        * { return 1; }\n    }\n};\n",
    );
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "recoverable generic routine should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("recoverable generic binary should execute");
    assert_ran_to_its_own_end(&run, "recoverable generic backend binary");
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_generic_type_semantic_m1m2_example_semantic_check_passes() {
    let root = temp_example_root("examples/generic_type_semantic_m1m2");

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    assert!(
        check.status.success(),
        "generic type example should pass semantic checking now: stdout=\n{stdout}\nstderr=\n{stderr}"
    );
}

#[test]
fn test_fail_generic_misuse_m1_example_rejects_cleanly() {
    let root = temp_example_root("examples/fail_generic_misuse_m1");

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        !check.status.success(),
        "generic misuse M1 example should fail semantic checking: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(
        combined.contains("must resolve to a standard declaration")
            || combined.contains("template instantiation is not yet supported"),
        "generic misuse M1 example should keep explicit misuse boundaries: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn test_fail_generic_cross_file_m1_example_rejects_cleanly() {
    let root = temp_example_root("examples/fail_generic_cross_file_m1");

    let main = root.join("src/main.fol");
    let uri = format!("file://{}", main.display());
    let text = std::fs::read_to_string(&main)
        .expect("cross-file generic misuse example source should load");
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    let diagnostics = server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri,
                        language_id: "fol".to_string(),
                        version: 1,
                        text: text.clone(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen should succeed");
    let all_messages = diagnostics
        .iter()
        .flat_map(|published| published.diagnostics.iter())
        .map(|diagnostic| diagnostic.message.clone())
        .collect::<Vec<_>>();
    assert!(
        all_messages
            .iter()
            .any(|message| message.contains("leaves generic parameter 'T' underconstrained")),
        "cross-file generic misuse example should surface the explicit underconstrained diagnostic in editor: {all_messages:#?}"
    );

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(!check.status.success());
    assert!(
        combined.contains("leaves generic parameter 'T' underconstrained"),
        "cross-file generic misuse example should keep the explicit underconstrained boundary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn test_standards_protocol_m2_example_opens_cleanly_and_runs() {
    let root = temp_example_root("examples/standards_protocol_m2");

    let main = root.join("src/main.fol");
    let uri = format!("file://{}", main.display());
    let text = std::fs::read_to_string(&main).expect("standards example source should load");
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    let diagnostics = server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri,
                        language_id: "fol".to_string(),
                        version: 1,
                        text: text.clone(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen should succeed");
    assert!(
        diagnostics
            .iter()
            .all(|published| published.diagnostics.is_empty()),
        "standards M2 example should stay editor-clean before lowering: {diagnostics:#?}"
    );

    let build = run_example_compile(&root, true);
    let stdout = strip_ansi(&String::from_utf8_lossy(&build.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&build.stderr));
    assert!(
        build.status.success(),
        "standards M2 example should now build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("built standards example should run");
    assert!(run.status.success(), "stdout=\n{stdout}\nstderr=\n{stderr}");
}

#[test]
fn test_standards_protocol_pair_m2_example_opens_cleanly_and_runs() {
    let root = temp_example_root("examples/standards_protocol_pair_m2");

    let main = root.join("src/main.fol");
    let uri = format!("file://{}", main.display());
    let text =
        std::fs::read_to_string(&main).expect("multi-routine standards example source should load");
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    let diagnostics = server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri,
                        language_id: "fol".to_string(),
                        version: 1,
                        text: text.clone(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen should succeed");
    assert!(
        diagnostics
            .iter()
            .all(|published| published.diagnostics.is_empty()),
        "multi-routine standards M2 example should stay editor-clean before lowering: {diagnostics:#?}"
    );

    let build = run_example_compile(&root, true);
    assert!(build.status.success());
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("built standards pair example should run");
    assert!(run.status.success());
}

#[test]
fn test_standards_protocol_multi_m2_example_opens_cleanly_and_runs() {
    let root = temp_example_root("examples/standards_protocol_multi_m2");

    let main = root.join("src/main.fol");
    let uri = format!("file://{}", main.display());
    let text = std::fs::read_to_string(&main)
        .expect("multi-standard standards example source should load");
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    let diagnostics = server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri,
                        language_id: "fol".to_string(),
                        version: 1,
                        text: text.clone(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen should succeed");
    assert!(
        diagnostics
            .iter()
            .all(|published| published.diagnostics.is_empty()),
        "multi-standard standards M2 example should stay editor-clean before lowering: {diagnostics:#?}"
    );

    let build = run_example_compile(&root, true);
    assert!(build.status.success());
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("built multi-standard example should run");
    assert!(run.status.success());
}

#[test]
fn test_fail_standard_missing_routine_m2_example_rejects_cleanly() {
    let root = temp_example_root("examples/fail_standard_missing_routine_m2");

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(!check.status.success());
    assert!(
        combined.contains("missing required routine 'perimeter'"),
        "missing-routine standards example should keep the explicit conformance diagnostic: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn test_fail_standard_signature_m2_example_rejects_cleanly() {
    let root = temp_example_root("examples/fail_standard_signature_m2");

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(!check.status.success());
    assert!(
        combined.contains("routine 'area' has incompatible signature"),
        "signature-mismatch standards example should keep the explicit conformance diagnostic: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn test_fail_standard_import_ambiguity_m2_example_rejects_cleanly() {
    let root = temp_example_root("examples/fail_standard_import_ambiguity_m2");

    let main = root.join("src/main.fol");
    let uri = format!("file://{}", main.display());
    let text = std::fs::read_to_string(&main)
        .expect("imported-standard ambiguity example source should load");
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    let diagnostics = server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri,
                        language_id: "fol".to_string(),
                        version: 1,
                        text: text.clone(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen should succeed");
    let all_messages = diagnostics
        .iter()
        .flat_map(|published| published.diagnostics.iter())
        .map(|diagnostic| diagnostic.message.clone())
        .collect::<Vec<_>>();
    assert!(
        all_messages
            .iter()
            .any(|message| message.contains("standard 'geo' is ambiguous in lexical scope")),
        "imported-standard ambiguity example should surface the resolver ambiguity in editor: {all_messages:#?}"
    );

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(!check.status.success());
    assert!(
        combined.contains("standard 'geo' is ambiguous in lexical scope"),
        "imported-standard ambiguity example should keep the resolver ambiguity boundary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn test_fail_standard_blueprint_m2_example_rejects_cleanly() {
    let root = temp_example_root("examples/fail_standard_blueprint_m2");

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        !check.status.success(),
        "negative standards M2 example should fail semantic checking: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(
        combined.contains(
            "type 'Rect' does not satisfy blueprint standard 'shape': missing required field 'size: int'",
        ),
        "fail_standard_blueprint_m2 should now surface the missing-field diagnostic: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn test_fail_generic_standard_constraint_m1m2_example_rejects_cleanly() {
    let root = temp_example_root("examples/fail_generic_standard_constraint_m1m2");

    let main = root.join("src/main.fol");
    let uri = format!("file://{}", main.display());
    let text =
        std::fs::read_to_string(&main).expect("generic-standard seam example source should load");
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    let diagnostics = server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri,
                        language_id: "fol".to_string(),
                        version: 1,
                        text: text.clone(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen should succeed");
    let all_messages = diagnostics
        .iter()
        .flat_map(|published| published.diagnostics.iter())
        .map(|diagnostic| diagnostic.message.clone())
        .collect::<Vec<_>>();
    assert!(
        all_messages.iter().any(|message| {
            message.contains("requires type 'Plain' to satisfy standard 'geo'")
        }),
        "generic-standard seam example should surface the conformance failure in editor: {all_messages:#?}"
    );

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(!check.status.success());
    assert!(
        combined.contains("requires type 'Plain' to satisfy standard 'geo'"),
        "generic-standard seam example should surface the generic conformance failure: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn test_standards_generic_m2_example_builds_and_runs() {
    let root = temp_example_root("examples/standards_generic_m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic standards example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic standards example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert_ran_to_its_own_end(&run, "generic standards example");
    assert!(stdout.contains("42") || stderr.contains("42"));
}

#[test]
fn test_standards_extended_m2_example_builds_and_runs() {
    let root = temp_example_root("examples/standards_extended_m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "extended standards example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("extended standards example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert_ran_to_its_own_end(&run, "extended standards example");
    assert!(stdout.contains("42") || stderr.contains("42"));
}

#[test]
fn test_standards_blueprint_m2_example_builds_and_runs() {
    let root = temp_example_root("examples/standards_blueprint_m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "blueprint example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("blueprint example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert_ran_to_its_own_end(&run, "blueprint example");
    assert!(stdout.contains("42") || stderr.contains("42"));
}

#[test]
fn test_standards_default_body_m2_example_builds_and_runs() {
    let root = temp_example_root("examples/standards_default_body_m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "default standard body example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("default standard body example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert_ran_to_its_own_end(&run, "default standard body example");
    assert!(stdout.contains("7") || stderr.contains("7"));
}

#[test]
fn test_generic_error_m1m2_example_builds_and_runs() {
    let root = temp_example_root("examples/generic_error_m1m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic error type example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic error type example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert!(
        run.status.success(),
        "generic error type example should run cleanly: stdout=\n{stdout}\nstderr=\n{stderr}"
    );
    assert!(stdout.contains("42") || stderr.contains("42"));
}

#[test]
fn test_generic_type_constrained_m1m2_example_builds_and_runs() {
    let root = temp_example_root("examples/generic_type_constrained_m1m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "constrained generic type example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("constrained generic type example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert_ran_to_its_own_end(&run, "constrained generic type example");
    assert!(stdout.contains("4") || stderr.contains("4"));
}

#[test]
fn test_generic_turbofish_m1_example_builds_and_runs() {
    let root = temp_example_root("examples/generic_turbofish_m1");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic turbofish example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic turbofish example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert_ran_to_its_own_end(&run, "generic turbofish example");
    assert!(stdout.contains("42") || stderr.contains("42"));
}

#[test]
fn test_generic_receiver_m1_example_builds_and_runs() {
    let root = temp_example_root("examples/generic_receiver_m1");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic receiver example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic receiver example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert!(
        run.status.success(),
        "generic receiver example should run cleanly: stdout=\n{stdout}\nstderr=\n{stderr}"
    );
    assert!(stdout.contains("42") && stdout.contains("boxed"));
}

#[test]
fn test_generic_receiver_overload_m1m2_example_builds_and_runs() {
    // Nominal identity: `Box[int]` and `Cup[int]` share a field shape but stay
    // distinct types, so `.tag()` dispatches to each type's own receiver
    // routine instead of gating as ambiguous.
    let root = temp_example_root("examples/generic_receiver_overload_m1m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic receiver overload example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic receiver overload example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    assert_ran_to_its_own_end(&run, "generic receiver overload example");
    // Box.tag() -> 10, Cup.tag() -> 20, Box[str].get() -> "boxed": each shared
    // method name dispatches to its own base's receiver routine.
    assert!(stdout.contains("10") && stdout.contains("20") && stdout.contains("boxed"));
}

#[test]
fn test_generic_receiver_cross_file_m1_example_builds_and_runs() {
    let root = temp_example_root("examples/generic_receiver_cross_file_m1");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "cross-file generic receiver example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("cross-file generic receiver example should run");
    assert_ran_to_its_own_end(&run, "cross-file generic receiver example");
}

#[test]
fn test_fail_generic_recursive_m1m2_example_rejects_cleanly() {
    // A recursive generic type (`typ Tree(T) = { kids: vec[Tree[T]] }`) has no
    // finite runtime shape: the checker rejects it with an honest boundary
    // diagnostic instead of overflowing the stack during lowering.
    let root = temp_example_root("examples/fail_generic_recursive_m1m2");

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        !check.status.success(),
        "recursive generic type example should fail semantic checking: stdout=\n{stdout}\nstderr=\n{stderr}"
    );
    assert!(combined.contains("recursive value type") && combined.contains("opt @"),
        "recursive generic type should point at owned heap indirection: stdout=\n{stdout}\nstderr=\n{stderr}");
}

#[test]
fn test_v3_memory_m1_examples_build_run_and_emit_unique_ownership() {
    for &(example, expected_output) in V3_MEM_M1_POSITIVES {
        let root = temp_example_root(example);
        let build = run_example_compile(&root, true);
        assert!(
            build.status.success(),
            "{example} should build: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(built_binary_path(&build))
            .output()
            .expect("V3 memory example binary should run");
        assert_ran_to_its_own_end(&run, example);
        if let Some(expected_output) = expected_output {
            assert_eq!(
                strip_ansi(&String::from_utf8_lossy(&run.stdout)),
                expected_output,
                "{example} should print the inventory-declared stdout"
            );
        }

        let emitted = collect_rust_source_files(&emitted_crate_root(&build))
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect::<Vec<_>>()
            .join("\n");
        if example.contains("linked_list") {
            assert!(emitted.contains("Box<"));
            assert!(emitted.contains("Box::new"));
            assert!(emitted.contains("FolOption<Box<"));
            assert!(emitted.contains("std::mem::take(&mut"));
            assert!(emitted.contains(".next);"));
            assert!(!emitted.contains(".next.clone()"));
            assert!(
                emitted.contains("if let rt::FolOption::Some(")
                    || emitted.contains("rt::unwrap_option(")
            );
            assert!(!emitted.contains("std::mem::forget"));
        } else if example.contains("tree") {
            assert!(emitted.contains("Box<"));
            assert!(emitted.contains("Box::new"));
            assert!(emitted.contains("FolOption<Box<"));
            assert!(emitted.contains("pub left:"));
            assert!(emitted.contains("pub right:"));
            assert!(emitted.contains("std::mem::take(&mut"));
            assert!(emitted.contains(".left);"));
            assert!(!emitted.contains(".left.clone()"));
            assert!(!emitted.contains(".right.clone()"));
            assert!(
                emitted.contains("if let rt::FolOption::Some(")
                    || emitted.contains("rt::unwrap_option(")
            );
            assert!(!emitted.contains("std::mem::forget"));
        } else if example.contains("move_stack_vs_heap") {
            assert!(emitted.contains("Box<"));
            assert!(emitted.contains("Box::new"));
            assert!(emitted.contains("std::mem::take"));
        } else if example.contains("owner_reinitialize") {
            assert!(emitted.contains("Box<"));
            assert!(emitted.contains("Box::new"));
            assert!(emitted.contains("std::mem::take"));
        } else if example.contains("set_observation") {
            assert!(emitted.contains("FolSet::from_items"));
            assert!(emitted.contains("rt::index_set"));
        }
    }
}

#[test]
fn test_v3_example_directories_match_the_canonical_inventories() {
    assert_checked_in_example_directories(&repo_root());
}

fn assert_v3_failure(failure: V3FailureExample) {
    let root = temp_example_root(failure.path);
    let check = if failure.needs_std {
        run_fol_with_store_in_dir(&root, &repo_root().join("lang/library"), &["code", "check"])
    } else {
        run_fol_in_dir(&root, &["code", "check"])
    };
    let combined = format!(
        "{}\n{}",
        strip_ansi(&String::from_utf8_lossy(&check.stdout)),
        strip_ansi(&String::from_utf8_lossy(&check.stderr))
    );
    assert!(!check.status.success(), "{} should reject", failure.path);
    assert!(
        combined.contains(failure.code),
        "{} should retain code '{}', got:\n{combined}",
        failure.path,
        failure.code
    );
    assert!(
        combined.contains(failure.message_contains),
        "{} should contain '{}', got:\n{combined}",
        failure.path,
        failure.message_contains
    );
}

#[test]
fn test_v3_memory_m1_negative_examples_reject_at_the_chosen_boundaries() {
    for &failure in V3_MEM_M1_FAILURES {
        assert_v3_failure(failure);
    }
}

#[test]
fn test_v3_memory_m2_examples_build_run_and_emit_borrows() {
    for &(example, expected_output) in V3_MEM_M2_POSITIVES {
        let root = temp_example_root(example);
        let build = run_example_compile(&root, true);
        assert!(
            build.status.success(),
            "{example} should build: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(built_binary_path(&build))
            .output()
            .expect("V3 memory borrow example binary should run");
        assert_ran_to_its_own_end(&run, example);
        if let Some(expected_output) = expected_output {
            assert_eq!(
                strip_ansi(&String::from_utf8_lossy(&run.stdout)),
                expected_output
            );
        }

        let emitted = collect_rust_source_files(&emitted_crate_root(&build))
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect::<Vec<_>>()
            .join("\n");
        if !example.contains("mem_edf") {
            assert!(emitted.contains("&"), "{example} should emit references");
            if example.contains("giveback") {
                assert!(emitted.contains("drop("));
            }
            if example.contains("mut_borrow") {
                assert!(emitted.contains("&mut "));
            }
        }
    }
}

#[test]
fn test_v3_memory_m2_negative_examples_reject_at_the_chosen_boundaries() {
    for &failure in V3_MEM_M2_FAILURES {
        assert_v3_failure(failure);
    }
}

#[test]
fn test_v3_memory_m3_examples_build_run_and_emit_typed_pointers() {
    for &(example, _) in V3_MEM_M3_POSITIVES {
        let root = temp_example_root(example);
        let build = run_example_compile(&root, true);
        assert!(
            build.status.success(),
            "{example} should build: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(built_binary_path(&build))
            .output()
            .expect("V3 typed-pointer example binary should run");
        assert_ran_to_its_own_end(&run, example);

        let emitted = collect_rust_source_files(&emitted_crate_root(&build))
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect::<Vec<_>>()
            .join("\n");
        if example.contains("unique") {
            assert!(emitted.contains("Box<"));
            assert!(emitted.contains("Box::new"));
            assert!(
                emitted.contains("*l__"),
                "unique pointer should dereference"
            );
            assert!(
                emitted.lines().any(|line| {
                    line.trim_start().starts_with("*l__") && line.contains("__extracted =")
                }),
                "unique pointer example should emit a dereference store"
            );
        } else if example.contains("weak") {
            // Weak managed pointers downgrade a shared pointer and upgrade back.
            assert!(emitted.contains("std::rc::Weak<"));
            assert!(emitted.contains("std::rc::Rc::downgrade"));
            assert!(emitted.contains(".upgrade()"));
        } else {
            assert!(emitted.contains("std::rc::Rc<"));
            assert!(emitted.contains("std::rc::Rc::new"));
            assert!(emitted.contains(".clone()"));
        }
    }
}

#[test]
fn test_unique_pointer_deref_moves_move_only_pointee_end_to_end() {
    let root = write_temp_app(
        "move_only_pointer_deref",
        "fun[] read(pointer[bor]: ptr[int]): int = {\n\
             return [drf]pointer;\n\
         };\n\
         pro[] main(): int = {\n\
             var seed: int = 41;\n\
             var inner: ptr[int] = [ref]seed;\n\
             var outer: ptr[ptr[int]] = [ref]inner;\n\
             var extracted: ptr[int] = [drf]outer;\n\
             var[bor] view: ptr[int] = extracted;\n\
             var observed: int = read(view);\n\
             [end]view;\n\
             return observed - 41;\n\
         };\n",
    );
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "move-only pointer dereference should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let emitted = collect_rust_source_files(&emitted_crate_root(&build))
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        emitted.contains("*std::mem::take(&mut") && emitted.contains("__outer"),
        "consuming dereference should move through the unique pointer: {emitted}"
    );
    assert!(
        emitted.contains("(**") && emitted.contains("__pointer).clone()"),
        "borrowed pointer dereference should observe through the borrow: {emitted}"
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("move-only pointer dereference binary should run");
    assert!(
        run.status.success(),
        "move-only pointer dereference should execute: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_when_on_shell_choice_binds_payload_and_runs_end_to_end() {
    // Safe shell choice (V3_MEM §3.3): `when` over an `opt[T]` binds the present
    // payload in `on(value)` and takes `*` on nil. The `on` branch lowers to a
    // presence test plus a payload unwrap, so `main` returns `value - 7 == 0`.
    let root = write_temp_app(
        "when_on_shell_choice",
        "fun[] first(): opt[int] = { return 7; };\n\
         fun[] main(): int = {\n\
             var slot: opt[int] = first();\n\
             when(slot) {\n\
                 on(value) { return value - 7; }\n\
                 * { return 99; }\n\
             }\n\
         };\n",
    );
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "when/on shell choice should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let emitted = collect_rust_source_files(&emitted_crate_root(&build))
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        emitted.contains(".is_some()"),
        "the 'on' branch should lower to a shell presence test: {emitted}"
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("when/on shell choice binary should run");
    assert!(
        run.status.success(),
        "when/on shell choice should execute: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_when_on_nil_takes_default_branch_without_panicking() {
    // A nil `opt[int]` must take the `*` branch. The `on` branch is guarded by a
    // presence test, so it never unwraps the empty shell; a clean run proves the
    // dispatch is correct (a wrong on-branch would panic unwrapping nil).
    let root = write_temp_app(
        "when_on_nil_default",
        "fun[] empty(): opt[int] = { return nil; };\n\
         fun[] main(): int = {\n\
             var slot: opt[int] = empty();\n\
             when(slot) {\n\
                 on(value) { return value; }\n\
                 * { return 0; }\n\
             }\n\
         };\n",
    );
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "nil when/on should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("nil when/on binary should run");
    assert!(
        run.status.success(),
        "a nil optional must take the default branch without panicking: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_when_on_over_a_nil_able_err_shell_uses_the_error_presence_test() {
    // `err[T]` is a nil-able shell: `return nil` is the no-error state and
    // `return payload` stores an error. `on(code)` binds the stored payload; `*`
    // takes nil. The `on` presence test must lower to the error-shell probe
    // `.is_err()` (not the optional `.is_some()`); `classify(3)` stores an error
    // so the on-branch returns `code - 3 == 0` and the binary runs cleanly.
    let root = write_temp_app(
        "when_on_err_shell",
        "fun[] classify(seed: int): err[int] = {\n\
             when(seed) {\n\
                 is(0) => return nil;\n\
                 * => return seed;\n\
             }\n\
         };\n\
         fun[] main(): int = {\n\
             var slot: err[int] = classify(3);\n\
             when(slot) {\n\
                 on(code) { return code - 3; }\n\
                 * { return 99; }\n\
             }\n\
         };\n",
    );
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "err[T] when/on should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let emitted = collect_rust_source_files(&emitted_crate_root(&build))
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        emitted.contains(".is_err()"),
        "an 'on' branch over 'err[T]' should lower to the error-shell presence test: {emitted}"
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("err[T] when/on binary should run");
    assert!(
        run.status.success(),
        "err[T] when/on should execute cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_v3_memory_m3_negative_examples_reject_at_the_chosen_boundaries() {
    for &failure in V3_MEM_M3_FAILURES {
        assert_v3_failure(failure);
    }
}

#[test]
fn test_v3_processor_m1_spawn_examples_build_run_and_join() {
    for &(example, expected_output) in V3_PROC_M1_POSITIVES {
        let expected_output = expected_output.expect("processor examples should declare stdout");
        let root = temp_example_root(example);
        let build = run_example_compile(&root, true);
        assert!(
            build.status.success(),
            "{example} should build: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(built_binary_path(&build))
            .output()
            .expect("V3 spawn example binary should run");
        assert_ran_to_its_own_end(&run, example);
        assert_eq!(
            strip_ansi(&String::from_utf8_lossy(&run.stdout)),
            expected_output,
            "{example} must finish its spawned work before process exit"
        );

        let emitted = collect_rust_source_files(&emitted_crate_root(&build))
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect::<Vec<_>>()
            .join("\n");
        if example.contains("detached") {
            // A detached task is spawned without a join handle (V3_PROC).
            assert!(emitted.contains("rt::spawn_detached(move ||"));
        } else {
            assert!(emitted.contains("rt::spawn_task(move ||"));
        }
        assert!(emitted.contains("rt::join_all_tasks()"));
        assert!(emitted.contains("rt::task_join_guard()"));
        if example.contains("move_heap") {
            assert!(emitted.contains(" = *l__"));
        } else if example.contains("shared_sync_ptr") {
            assert!(emitted.contains(".clone()"));
        }
        if example.contains("shared_sync_ptr") {
            assert!(
                emitted.contains("std::sync::Arc<"),
                "{example} should back a 'ptr[shared, sync, T]' with a thread-safe Arc"
            );
        }
    }
}

#[test]
fn test_v3_qualified_spawn_and_async_targets_execute() {
    let root = write_temp_app(
        "qualified_processor_targets",
        "pro[] main(): int = {\n\
             [>]workers::launch();\n\
             var pending = workers::compute() | async;\n\
             var value: int = pending | await;\n\
             return value - 42;\n\
         };\n",
    );
    let build_path = root.join("build.fol");
    let build_source = std::fs::read_to_string(&build_path)
        .expect("qualified processor build source should read")
        .replace(
            "    var graph = build.graph();",
            "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\n    var graph = build.graph();",
        );
    std::fs::write(&build_path, build_source)
        .expect("qualified processor build source should update");
    std::fs::create_dir_all(root.join("src/workers"))
        .expect("qualified processor namespace should exist");
    std::fs::write(
        root.join("src/workers/tasks.fol"),
        "use std: pkg = {\"std\"};\n\
         pro[] launch(value: int = 7): int = {\n\
             return std::io::echo_int(value);\n\
         };\n\
         fun[] compute(value: int = 41): int = {\n\
             return value + 1;\n\
         };\n",
    )
    .expect("qualified processor routines should write");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "qualified spawn/async targets should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let emitted = collect_rust_source_files(&emitted_crate_root(&build))
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(emitted.contains("rt::spawn_task(move ||"));
    assert!(emitted.contains("rt::spawn_eventual(move ||"));

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("qualified processor binary should run");
    assert!(
        run.status.success(),
        "qualified processor binary should succeed: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(strip_ansi(&String::from_utf8_lossy(&run.stdout)), "7\n");
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_v3_imported_qualified_processor_targets_execute() {
    let temp_root = unique_temp_root("imported_qualified_processor_targets");
    let store_root = temp_root.join("store");
    let app_root = temp_root.join("app");
    write_formal_model_package(
        &store_root.join("workers"),
        "workers",
        "core",
        "lib.fol",
        "fun[exp] launch(value: int = 7): int = { return value; };\n\
         fun[exp] compute(value: int = 41): int = { return value + 1; };\n",
    );
    write_model_app_package(
        &app_root,
        "app",
        "hosted",
        "use workers: pkg = {\"workers\"};\n\
         use std: pkg = {\"std\"};\n\
         pro[] main(): int = {\n\
             [>]workers::launch();\n\
             var pending = workers::compute() | async;\n\
             return std::io::echo_int(pending | await);\n\
         };\n",
        false,
    );
    let bundled_std_root =
        fol_package::available_bundled_std_root().expect("bundled std root should exist");
    copy_dir_all(&bundled_std_root, &store_root.join("std"));

    let build = run_fol_with_store_in_dir(
        &app_root,
        &store_root,
        &["code", "build", "--keep-build-dir"],
    );
    assert!(
        build.status.success(),
        "imported qualified processor targets should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let emitted = collect_rust_source_files(&emitted_crate_root(&build))
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(emitted.contains("rt::spawn_task(move ||"));
    assert!(emitted.contains("rt::spawn_eventual(move ||"));

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("imported qualified processor binary should run");
    assert_ran_to_its_own_end(&run, "imported qualified processor binary");
    assert_eq!(strip_ansi(&String::from_utf8_lossy(&run.stdout)), "42\n");
    std::fs::remove_dir_all(temp_root).ok();
}

#[test]
fn test_v3_processor_m1_spawn_negative_examples_reject() {
    for &failure in V3_PROC_M1_FAILURES {
        assert_v3_failure(failure);
    }
}

#[test]
fn test_v3_processor_m2_channel_examples_build_and_run() {
    for &(example, expected_output) in V3_PROC_M2_POSITIVES {
        let expected_output = expected_output.expect("processor examples should declare stdout");
        let root = temp_example_root(example);
        let build = run_example_compile(&root, true);
        assert!(build.status.success(), "{example} should build");
        let run = std::process::Command::new(built_binary_path(&build))
            .output()
            .expect("V3 channel example binary should run");
        assert_ran_to_its_own_end(&run, example);
        assert_eq!(
            strip_ansi(&String::from_utf8_lossy(&run.stdout)),
            expected_output
        );
        let emitted = collect_rust_source_files(&emitted_crate_root(&build))
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(emitted.contains("rt::FolChannel<"));
        assert!(emitted.contains("rt::join_all_tasks()"));
        assert!(emitted.contains("rt::task_join_guard()"));
        if example == "examples/proc_channel_m2" || example == "examples/proc_channel_capture_m2" {
            assert!(
                emitted.contains("rt::FolSender<"),
                "{example} should type spawned channel capabilities as senders"
            );
            assert!(
                emitted.contains(".acquire_sender()"),
                "{example} should extract a sender without cloning the channel receiver"
            );
        }
        if example == "examples/proc_receiver_endpoint_m2" {
            assert!(
                emitted.contains("rt::FolReceiver<"),
                "{example} should type the transferred receiver as a first-class chn[rx, T] value"
            );
            assert!(
                emitted.contains(".acquire_receiver()"),
                "{example} should transfer the channel's unique receiver out of the channel"
            );
        }
    }
}

#[test]
fn test_v3_channel_receiver_moves_into_a_synchronous_consumer() {
    let root = temp_example_root("examples/proc_channel_pull_m2");
    std::fs::write(
        root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\
         pro[] consume(channel: chn[int]): int = { return channel[rx][]; };\n\
         pro[] main(): int = {\n\
             var channel: chn[int];\n\
             var sent: err[int] = 42 | channel[tx];\n\
             return std::io::echo_int(consume([mov]channel));\n\
         };\n",
    )
    .expect("channel receiver transfer fixture should write");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "channel receiver transfer should build:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("channel receiver transfer binary should run");
    assert_ran_to_its_own_end(&run, "channel receiver transfer binary");
    assert_eq!(strip_ansi(&String::from_utf8_lossy(&run.stdout)), "42\n");
}

#[test]
fn test_v3_processor_m2_channel_negative_examples_reject() {
    for &failure in V3_PROC_M2_FAILURES {
        assert_v3_failure(failure);
    }
}

#[test]
fn test_v3_processor_m3_select_and_mutex_examples_build_and_run() {
    for &(example, expected_output) in V3_PROC_M3_POSITIVES {
        let root = temp_example_root(example);
        let build = run_example_compile(&root, true);
        assert!(build.status.success(), "{example} should build");
        // An example without declared stdout is build-only: draining a receiver
        // blocks until every sender is gone, so running it would never return.
        if let Some(expected_output) = expected_output {
            let run = std::process::Command::new(built_binary_path(&build))
                .output()
                .expect("V3 select/mutex example binary should run");
            assert_ran_to_its_own_end(&run, example);
            assert_eq!(
                strip_ansi(&String::from_utf8_lossy(&run.stdout)),
                expected_output
            );
        }
        let emitted = collect_rust_source_files(&emitted_crate_root(&build))
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(emitted.contains("rt::join_all_tasks()"));
        assert!(emitted.contains("rt::task_join_guard()"));
        if example.contains("select") {
            assert!(emitted.contains(".try_receive()"));
        } else if example.contains("mutex") {
            assert!(emitted.contains("rt::FolMutex<"));
            assert!(emitted.contains("std::sync::MutexGuard<'_"));
            assert!(emitted.contains("__fol_mutex_guard_l"));
            assert!(emitted.contains("drop(__fol_mutex_guard_l"));
        } else {
            // Iterating a first-class receiver lowers the same blocking receive
            // a full channel does, on `rt::FolReceiver` instead of `FolChannel`.
            assert!(
                emitted.contains("rt::FolReceiver<"),
                "{example} should type the receiver as a first-class chn[rx, T] value"
            );
            assert!(
                emitted.contains(".receive_optional()"),
                "{example} should lower a blocking receive"
            );
        }
        if example.contains("receiver") {
            assert!(
                emitted.contains("rt::FolReceiver<"),
                "{example} should carry the receive side as a chn[rx, T] value"
            );
        }
    }
}

#[test]
fn test_v3_processor_m3_dead_and_tier_forms_reject() {
    for &failure in V3_PROC_M3_FAILURES {
        assert_v3_failure(failure);
    }
}

#[test]
fn test_v3_processor_m4_eventual_examples_build_and_run() {
    for &(example, expected_output) in V3_PROC_M4_POSITIVES {
        let expected_output = expected_output.expect("processor examples should declare stdout");
        let root = temp_example_root(example);
        let build = run_example_compile(&root, true);
        assert!(build.status.success(), "{example} should build");
        let run = std::process::Command::new(built_binary_path(&build))
            .output()
            .expect("V3 eventual example binary should run");
        assert_ran_to_its_own_end(&run, example);
        assert_eq!(
            strip_ansi(&String::from_utf8_lossy(&run.stdout)),
            expected_output
        );
        let emitted = collect_rust_source_files(&emitted_crate_root(&build))
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(emitted.contains("rt::spawn_eventual(move ||"));
        assert!(emitted.contains(".await_value()"));
        assert!(emitted.contains("rt::join_all_tasks()"));
        assert!(emitted.contains("rt::task_join_guard()"));
    }
}

#[test]
fn test_v3_processor_m4_eventual_negative_examples_reject() {
    for &failure in V3_PROC_M4_FAILURES {
        assert_v3_failure(failure);
    }
}

#[test]
fn test_fail_generic_receiver_m1_example_rejects_cleanly() {
    let root = temp_example_root("examples/fail_generic_receiver_m1");

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        !check.status.success(),
        "generic receiver misuse example should fail semantic checking: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(
        combined.contains("underconstrained"),
        "generic receiver misuse should keep the argument-driven inference boundary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn test_generic_type_exec_m1m2_example_builds_and_runs() {
    let root = temp_example_root("examples/generic_type_exec_m1m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic type execution example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic type execution example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert_ran_to_its_own_end(&run, "generic type execution example");
    assert!(stdout.contains("42") || stderr.contains("42"));
}

#[test]
fn test_nested_generic_types_build_and_execute_backend_binary() {
    let root = write_temp_app(
        "nested_generic_type_exec",
        "typ Box(T): rec = {\n    value: T\n};\n\nfun[] take(value: Box[Box[int]]): int = {\n    return value.value.value;\n};\n\nfun[] main(): int = {\n    var inner: Box[int] = { value = 7 };\n    var outer: Box[Box[int]] = { value = inner };\n    return take(outer);\n};\n",
    );
    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "nested generic types should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("nested generic type binary should execute");
    assert_ran_to_its_own_end(&run, "nested generic backend binary");
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn test_generic_standard_constraint_m1m2_example_builds_and_runs() {
    let root = temp_example_root("examples/generic_standard_constraint_m1m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "constrained generic execution example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("constrained generic execution example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&run.stderr));
    assert_ran_to_its_own_end(&run, "constrained generic execution example");
    assert!(stdout.contains("1") || stderr.contains("1"));
}

#[test]
fn test_generic_standard_constraint_generic_m1m2_example_builds_and_runs() {
    // A generic standard used as a generic-parameter constraint
    // (`drive(T: Holder[int])`): the constraint call `box.fetch()` substitutes
    // the standard's own `Item` parameter to `int`, so the program builds and
    // runs, echoing `cell.fetch()` == 7.
    let root = temp_example_root("examples/generic_standard_constraint_generic_m1m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic-standard constraint example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic-standard constraint example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    assert_ran_to_its_own_end(&run, "generic-standard constraint example");
    assert!(stdout.contains("7"));
}

#[test]
fn test_generic_standard_conform_m1m2_example_builds_and_runs() {
    // Generic types conform through generic receiver routines: `measure(X:
    // sized)` reaches `Box[int]`, `Box[str]`, and the same-shaped `Cup[int]`
    // each at its own `size`, and `Box[int]` satisfies `holder[int]` through
    // the claim `holder[T]`.
    let root = temp_example_root("examples/generic_standard_conform_m1m2");

    let build = run_example_compile(&root, true);
    assert!(
        build.status.success(),
        "generic conformance example should build cleanly: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("generic conformance example should run");
    let stdout = strip_ansi(&String::from_utf8_lossy(&run.stdout));
    assert_ran_to_its_own_end(&run, "generic conformance example");
    let lines: Vec<&str> = stdout.lines().map(str::trim).collect();
    assert_eq!(lines, ["3", "5", "20", "4"], "stdout=\n{stdout}");
    assert_eq!(run.status.code(), Some(32));
}

#[test]
fn test_fail_standard_as_type_m2_example_rejects_cleanly() {
    let root = temp_example_root("examples/fail_standard_as_type_m2");

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    let combined = format!("{stdout}\n{stderr}");
    assert!(!check.status.success());
    assert!(
        combined.contains("standard 'geo' is a static contract, not a value type; use it as a generic constraint instead"),
        "negative standards-as-type example should keep the permanent rejection message: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

fn init_git_repo(root: &std::path::Path) {
    for args in [
        vec!["init"],
        vec!["config", "user.name", "FOL"],
        vec!["config", "user.email", "fol@example.com"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(root)
            .status()
            .expect("should run git command");
        assert!(status.success(), "git {:?} should succeed", args);
    }
}

fn git_output(root: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .expect("should run git command");
    assert!(output.status.success(), "git {:?} should succeed", args);
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn create_git_remote_from_logtiny_fixture(root: &std::path::Path) {
    let source = repo_root().join("test/fixtures/logtiny");
    copy_dir_all(&source, root);
    std::fs::remove_dir_all(root.join(".git")).ok();
    std::fs::remove_dir_all(root.join(".fol")).ok();
    init_git_repo(root);
    let rename = std::process::Command::new("git")
        .args(["branch", "-M", "main"])
        .current_dir(root)
        .status()
        .expect("should rename default branch");
    assert!(rename.success(), "git branch -M main should succeed");
    let tag = std::process::Command::new("git")
        .args(["tag", "v0.1.0"])
        .current_dir(root)
        .status()
        .expect("should create initial tag");
    assert!(tag.success(), "git tag v0.1.0 should succeed");
}

fn run_fol_with_store_in_dir(
    dir: &std::path::Path,
    store_root: &std::path::Path,
    args: &[&str],
) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["--package-store-root"])
        .arg(store_root)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("should run fol CLI with explicit package-store root")
}

#[test]
fn the_large_examples_workspace_checks_cleanly() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("test/large_examples");
    let check = run_fol_with_store_in_dir(&corpus.join("app"), &corpus, &["code", "check"]);
    let stdout = String::from_utf8_lossy(&check.stdout);
    assert!(
        check.status.success() && stdout.contains("checked 1 workspace package"),
        "test/large_examples should check: stdout=\n{stdout}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

fn write_formal_model_package(
    root: &std::path::Path,
    name: &str,
    runtime_contract: &str,
    source_name: &str,
    source: &str,
) {
    let (fol_model, std_dep) = if runtime_contract == "hosted" {
        (
            "memo",
            "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n",
        )
    } else {
        (runtime_contract, "")
    };
    std::fs::create_dir_all(root.join("src")).expect("should create package source root");
    std::fs::write(
        root.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"{name}\", version = \"0.1.0\" }});\n",
                "{std_dep}",
                "    var graph = build.graph();\n",
                "    var lib = graph.add_static_lib({{ name = \"{name}\", root = \"src/{source_name}\", fol_model = \"{fol_model}\" }});\n",
                "    graph.install(lib);\n",
                "}};\n",
            ),
            name = name,
            source_name = source_name,
            fol_model = fol_model,
            std_dep = std_dep,
        ),
    )
    .expect("should write package build");
    std::fs::write(root.join("src").join(source_name), source)
        .expect("should write package source");
}

fn write_model_app_package(
    root: &std::path::Path,
    name: &str,
    runtime_contract: &str,
    source: &str,
    add_run: bool,
) {
    let (fol_model, std_dep) = if runtime_contract == "hosted" {
        (
            "memo",
            "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n",
        )
    } else {
        (runtime_contract, "")
    };
    std::fs::create_dir_all(root.join("src")).expect("should create app source root");
    let run_line = if add_run {
        "    graph.add_run(app);\n"
    } else {
        ""
    };
    std::fs::write(
        root.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"{name}\", version = \"0.1.0\" }});\n",
                "{std_dep}",
                "    var graph = build.graph();\n",
                "    var app = graph.add_exe({{ name = \"{name}\", root = \"src/main.fol\", fol_model = \"{fol_model}\" }});\n",
                "    graph.install(app);\n",
                "{run_line}",
                "}};\n",
            ),
            name = name,
            fol_model = fol_model,
            std_dep = std_dep,
            run_line = run_line,
        ),
    )
    .expect("should write app build");
    std::fs::write(root.join("src/main.fol"), source).expect("should write app source");
}

#[test]
fn test_editor_file_commands_cover_build_fol_entry_files() {
    let parse = run_fol(&[
        "tool",
        "--output",
        "json",
        "parse",
        "test/fixtures/logtiny/build.fol",
    ]);
    assert!(
        parse.status.success(),
        "build.fol parse should succeed: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&parse.stdout),
        String::from_utf8_lossy(&parse.stderr)
    );
    let parse_json = parse_cli_json(&parse);
    assert_eq!(parse_json["command"], "parse");
    assert!(parse_json["summary"]
        .as_str()
        .expect("parse summary should be a string")
        .contains("test/fixtures/logtiny/build.fol"));

    let highlight = run_fol(&[
        "tool",
        "--output",
        "json",
        "highlight",
        "test/fixtures/logtiny/build.fol",
    ]);
    assert!(
        highlight.status.success(),
        "build.fol highlight should succeed: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&highlight.stdout),
        String::from_utf8_lossy(&highlight.stderr)
    );
    let highlight_json = parse_cli_json(&highlight);
    assert_eq!(highlight_json["command"], "highlight");
    assert!(highlight_json["summary"]
        .as_str()
        .expect("highlight summary should be a string")
        .contains("capture_count="));
    assert!(highlight_json["summary"]
        .as_str()
        .expect("highlight summary should be a string")
        .contains("test/fixtures/logtiny/build.fol"));

    let symbols = run_fol(&[
        "tool",
        "--output",
        "json",
        "symbols",
        "test/fixtures/logtiny/build.fol",
    ]);
    assert!(
        symbols.status.success(),
        "build.fol symbols should succeed: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&symbols.stdout),
        String::from_utf8_lossy(&symbols.stderr)
    );
    let symbols_json = parse_cli_json(&symbols);
    assert_eq!(symbols_json["command"], "symbols");
    assert!(symbols_json["summary"]
        .as_str()
        .expect("symbols summary should be a string")
        .contains("symbol_count="));
    assert!(symbols_json["summary"]
        .as_str()
        .expect("symbols summary should be a string")
        .contains("symbol=symbol."));
    assert!(symbols_json["summary"]
        .as_str()
        .expect("symbols summary should be a string")
        .contains("test/fixtures/logtiny/build.fol"));
}

#[test]
fn test_editor_file_commands_cover_standards_m2_example_sources() {
    let parse = run_fol(&[
        "tool",
        "--output",
        "json",
        "parse",
        "examples/standards_protocol_m2/src/main.fol",
    ]);
    assert!(
        parse.status.success(),
        "standards M2 example parse should succeed: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&parse.stdout),
        String::from_utf8_lossy(&parse.stderr)
    );

    let highlight = run_fol(&[
        "tool",
        "--output",
        "json",
        "highlight",
        "examples/standards_protocol_m2/src/main.fol",
    ]);
    assert!(
        highlight.status.success(),
        "standards M2 example highlight should succeed: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&highlight.stdout),
        String::from_utf8_lossy(&highlight.stderr)
    );
    let highlight_json = parse_cli_json(&highlight);
    assert_eq!(highlight_json["command"], "highlight");
    assert!(highlight_json["summary"]
        .as_str()
        .expect("highlight summary should be a string")
        .contains("capture_count="));
    assert!(highlight_json["summary"]
        .as_str()
        .expect("highlight summary should be a string")
        .contains("examples/standards_protocol_m2/src/main.fol"));
}

#[test]
fn test_lsp_covers_build_fol_symbols_hover_definition_and_completion() {
    let temp_root = unique_temp_root("lsp_build_fol");
    std::fs::create_dir_all(temp_root.join("src")).expect("should create source root");
    let build_text = concat!(
        "pro[] build(): non = {\n",
        "    var build = .build();\n",
        "    build.meta({{ name = \"demo\", version = \"0.1.0\" }});\n",
        "    var graph = build.graph();\n",
        "    var app = graph.add_exe({ name = \"demo\", root = \"src/main.fol\" });\n",
        "    graph.\n",
        "};\n",
    );
    std::fs::write(temp_root.join("build.fol"), build_text).expect("should write build file");
    let uri = format!("file://{}", temp_root.join("build.fol").display());

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_lsp_document(&mut server, uri.clone(), build_text);

    let symbols = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "textDocument/documentSymbol".to_string(),
            params: Some(
                fol_json::to_value(LspDocumentSymbolParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                })
                .expect("documentSymbol params should serialize"),
            ),
        })
        .expect("documentSymbol request should succeed")
        .expect("documentSymbol should produce a response");
    let symbols: Vec<LspDocumentSymbol> =
        fol_json::from_value(symbols.result.expect("symbols should have a result"))
            .expect("document symbols should deserialize");

    assert!(
            !symbols.is_empty(),
            "build.fol document symbols should include the build routine after resolver processes build units"
        );
    assert!(
        symbols.iter().any(|s| s.name == "build"),
        "build.fol document symbols should include the 'build' entry routine"
    );

    let hover = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(2),
            method: "textDocument/hover".to_string(),
            params: Some(
                fol_json::to_value(LspHoverParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    position: LspPosition {
                        line: 1,
                        character: 8,
                    },
                })
                .expect("hover params should serialize"),
            ),
        })
        .expect("hover request should succeed")
        .expect("hover should produce a response");
    let _hover: Option<LspHover> =
        fol_json::from_value(hover.result.expect("hover should have a result"))
            .expect("hover result should deserialize");

    let definition = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(3),
            method: "textDocument/definition".to_string(),
            params: Some(
                fol_json::to_value(LspDefinitionParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    position: LspPosition {
                        line: 1,
                        character: 8,
                    },
                })
                .expect("definition params should serialize"),
            ),
        })
        .expect("definition request should succeed")
        .expect("definition should produce a response");
    let _definition: Option<LspLocation> =
        fol_json::from_value(definition.result.expect("definition should have a result"))
            .expect("definition result should deserialize");

    let completion = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(4),
            method: "textDocument/completion".to_string(),
            params: Some(
                fol_json::to_value(LspCompletionParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    position: LspPosition {
                        line: 2,
                        character: 10,
                    },
                    context: None,
                })
                .expect("completion params should serialize"),
            ),
        })
        .expect("completion request should succeed")
        .expect("completion should produce a response");
    let completion: LspCompletionList =
        fol_json::from_value(completion.result.expect("completion should have a result"))
            .expect("completion result should deserialize");

    assert!(
        !completion.items.is_empty(),
        "build.fol completion should still return a non-empty list"
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_examples_tree_contains_discoverable_formal_packages() {
    for root in example_package_roots() {
        assert!(
            root.join("build.fol").is_file(),
            "missing build.fol in {}",
            root.display()
        );
        let display_name = root
            .file_name()
            .and_then(|name| name.to_str())
            .expect("example package name should be utf-8");
        let syntax =
            parse_directory_package_syntax(&root, display_name, PackageSourceKind::Package)
                .expect("formal example package syntax should parse");
        let discovered =
            infer_package_root(&syntax).expect("formal example package should be discoverable");
        assert_eq!(
            discovered,
            root.canonicalize()
                .expect("example package root should canonicalize")
        );
    }
}

#[test]
fn test_examples_build_files_parse_cleanly() {
    for root in example_package_roots() {
        let build = parse_package_build(&root.join("build.fol"))
            .expect("checked-in example build.fol should parse cleanly");
        assert_eq!(
            build.mode(),
            PackageBuildMode::ModernOnly,
            "example build should stay on the semantic build surface: {}",
            root.display()
        );
    }
}

#[test]
fn test_examples_formal_packages_keep_build_source_units_in_syntax() {
    for root in example_package_roots() {
        let display_name = root
            .file_name()
            .and_then(|name| name.to_str())
            .expect("example package name should be utf-8");
        let syntax =
            parse_directory_package_syntax(&root, display_name, PackageSourceKind::Package)
                .expect("formal example package syntax should parse");

        assert_eq!(
            syntax
                .source_units
                .iter()
                .filter(|unit| unit.kind == fol_parser::ast::ParsedSourceUnitKind::Build)
                .count(),
            1,
            "expected exactly one build source unit in {}",
            root.display()
        );
    }
}

#[test]
fn test_build_fixture_local_root_package_builds_and_runs() {
    let root = build_fixture_root("exe_object_config");
    let build_source = std::fs::read_to_string(root.join("build.fol"))
        .expect("build fixture should keep a checked-in build file");
    assert!(
        build_source.starts_with("pro[] build(): non"),
        "fixture should exercise the new build entry: {}",
        build_source
    );

    let build = run_fol_in_dir(&root, &["code", "build", "--keep-build-dir"]);
    assert!(
        build.status.success(),
        "local-root build fixture should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        String::from_utf8_lossy(&build.stdout).contains("built 1 workspace package(s)"),
        "local-root build fixture should report a build summary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = run_fol_in_dir(&root, &["code", "run"]);
    assert!(
        run.status.success(),
        "local-root build fixture should run: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("ran "),
        "local-root build fixture should report a run summary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn test_build_fixture_named_bundle_step_builds_from_new_semantic_entry() {
    let root = build_fixture_root("hybrid_bundle_step");
    let app_root = root.join("app");
    let build_source = std::fs::read_to_string(app_root.join("build.fol"))
        .expect("bundle fixture should keep a checked-in build file");
    assert!(
        build_source.starts_with("pro[] build(): non"),
        "bundle fixture should exercise the new build entry: {}",
        build_source
    );

    let build = run_fol_in_dir(&app_root, &["code", "build"]);
    assert!(
            build.status.success(),
            "bundle fixture should build through the new semantic build route: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
    assert!(
        String::from_utf8_lossy(&build.stdout).contains("built 1 workspace package(s)"),
        "bundle fixture should keep the routed build summary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let check = run_fol_in_dir(&app_root, &["code", "build", "--step", "bundle"]);
    assert!(
        check.status.success(),
        "bundle fixture should execute the named bundle step: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn test_build_fixture_nested_local_library_executes_default_run_route() {
    let root = build_fixture_root("run_step_chain");
    let build_source = std::fs::read_to_string(root.join("build.fol"))
        .expect("run-step fixture should keep a checked-in build file");
    assert!(
        build_source.starts_with("pro[] build(): non"),
        "run-step fixture should exercise the new build entry: {}",
        build_source
    );

    let run = run_fol_in_dir(&root, &["code", "run"]);
    assert!(
        run.status.success(),
        "nested local-library fixture should run successfully: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("ran "),
        "nested local-library fixture should report a run summary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn test_build_fixture_second_local_package_runs_with_new_semantic_entry() {
    let root = build_fixture_root("pkg_dependency_run");
    let app_root = root.join("app");
    let build_source = std::fs::read_to_string(app_root.join("build.fol"))
        .expect("secondary run fixture should keep a checked-in build file");
    assert!(
        build_source.starts_with("pro[] build(): non"),
        "secondary run fixture should exercise the new build entry: {}",
        build_source
    );

    let run = run_fol_in_dir(&app_root, &["code", "run"]);
    assert!(
        run.status.success(),
        "secondary run fixture should run with the new semantic entry: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("ran "),
        "secondary run fixture should report a run summary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn test_build_fixture_conditional_step_evaluates_when_condition() {
    let root = build_fixture_root("conditional_step");
    let build_path = root.join("build.fol");
    let source = std::fs::read_to_string(&build_path)
        .expect("conditional_step fixture should keep a build.fol");

    let request_release = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            optimize: Some(BuildOptimizeMode::ReleaseFast),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated_release = evaluate_build_source(&request_release, &build_path, &source)
        .expect("conditional_step should evaluate with release-fast")
        .expect("release-fast evaluation should produce operations");
    assert!(
        evaluated_release
            .result
            .graph
            .steps()
            .iter()
            .any(|s| s.name == "strip"),
        "release-fast should add the strip step"
    );

    let request_debug = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated_debug = evaluate_build_source(&request_debug, &build_path, &source)
        .expect("conditional_step should evaluate without optimize")
        .expect("debug evaluation should produce operations");
    assert!(
        !evaluated_debug
            .result
            .graph
            .steps()
            .iter()
            .any(|s| s.name == "strip"),
        "debug build should not add the strip step"
    );
}

#[test]
fn test_build_fixture_helper_routine_evaluates_correctly() {
    let root = build_fixture_root("helper_routine");
    let build_path = root.join("build.fol");
    let source = std::fs::read_to_string(&build_path)
        .expect("helper_routine fixture should keep a build.fol");

    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("helper_routine should evaluate")
        .expect("helper_routine should produce operations");

    let artifacts = evaluated.result.graph.artifacts();
    assert!(
        artifacts.iter().any(|a| a.name == "core"),
        "helper_routine should produce a core static lib"
    );
    assert!(
        artifacts.iter().any(|a| a.name == "io"),
        "helper_routine should produce an io static lib"
    );
    assert!(
        artifacts.iter().any(|a| a.name == "app"),
        "helper_routine should produce an app executable"
    );
}

#[test]
fn test_build_fixture_loop_libs_produces_multiple_artifacts() {
    let root = build_fixture_root("loop_libs");
    let build_path = root.join("build.fol");
    let source =
        std::fs::read_to_string(&build_path).expect("loop_libs fixture should keep a build.fol");

    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("loop_libs should evaluate")
        .expect("loop_libs should produce operations for each iteration");

    let artifacts = evaluated.result.graph.artifacts();
    assert!(
        artifacts.iter().any(|a| a.name == "core"),
        "loop should produce core artifact"
    );
    assert!(
        artifacts.iter().any(|a| a.name == "io"),
        "loop should produce io artifact"
    );
    assert!(
        artifacts.iter().any(|a| a.name == "utils"),
        "loop should produce utils artifact"
    );
}

#[test]
fn test_build_fixture_d_options_accepts_option_overrides() {
    let root = build_fixture_root("d_options");
    let build_path = root.join("build.fol");
    let source =
        std::fs::read_to_string(&build_path).expect("d_options fixture should keep a build.fol");

    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("d_options should evaluate")
        .expect("d_options should produce operations");

    let options = evaluated.result.graph.options();
    assert!(
        options.iter().any(|o| o.name == "root"),
        "d_options should declare the root user option"
    );
}

#[test]
fn test_build_fixture_mem_model_supports_string_values() {
    let root = build_fixture_root("model_memo_str");

    let build = run_fol_in_dir(&root, &["code", "build"]);
    assert!(
        build.status.success(),
        "memo string fixture should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        String::from_utf8_lossy(&build.stdout).contains("built 1 workspace package(s)"),
        "memo string fixture should report a build summary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
            String::from_utf8_lossy(&build.stdout).contains("capability_mode=memo"),
            "memo string fixture should surface its capability mode in the build summary: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
}

#[test]
fn test_build_fixture_mem_model_supports_sequences() {
    let root = build_fixture_root("model_memo_seq");

    let build = run_fol_in_dir(&root, &["code", "build"]);
    assert!(
        build.status.success(),
        "memo sequence fixture should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        String::from_utf8_lossy(&build.stdout).contains("built 1 workspace package(s)"),
        "memo sequence fixture should report a build summary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
}

#[test]
fn test_build_fixture_mem_model_supports_full_heap_surface() {
    let root = build_fixture_root("model_memo_surface_full");

    let build = run_fol_in_dir(&root, &["code", "build", "--keep-build-dir"]);
    assert!(
        build.status.success(),
        "memo full-surface fixture should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        String::from_utf8_lossy(&build.stdout).contains("capability_mode=memo"),
        "memo full-surface fixture should surface its model in the build summary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let generated = find_file_by_name(&root.join(".fol/build"), "main.rs")
        .expect("memo full-surface fixture should emit main.rs");
    let emitted = std::fs::read_to_string(&generated).expect("generated main should load");
    assert!(emitted.contains("use fol_runtime::memo as rt;"));
}

#[test]
fn test_build_fixture_bundled_std_effective_tier_runs_echo_programs() {
    let root = build_fixture_root("model_std_echo");

    let build = run_fol_with_store_in_dir(
        &root,
        &repo_root().join("lang/library"),
        &["code", "build", "--keep-build-dir"],
    );
    assert!(
        build.status.success(),
        "std echo fixture should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let build_stdout = String::from_utf8_lossy(&build.stdout);
    let binary = build_stdout
        .lines()
        .find_map(|line| {
            let plain = strip_ansi(line);
            if let Some(after) = plain.split("binary").nth(1) {
                after.split_whitespace().next().map(str::to_string)
            } else {
                None
            }
        })
        .expect("std echo build should report a binary path")
        .trim()
        .to_string();

    let run = Command::new(&binary)
        .output()
        .expect("std echo fixture binary should execute");
    assert!(
        run.status.success(),
        "std echo fixture binary should run: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("std-ready"),
        "std echo fixture should print through the hosted std runtime path: stdout=\n{}\nstderr=\n{}",
        stdout,
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn test_build_fixture_bundled_std_effective_tier_supports_hosted_memo_surfaces() {
    let root = build_fixture_root("model_std_hosted_alloc");

    let build = run_fol_with_store_in_dir(
        &root,
        &repo_root().join("lang/library"),
        &["code", "build", "--keep-build-dir"],
    );
    assert!(
        build.status.success(),
        "std hosted-memo fixture should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let build_stdout = String::from_utf8_lossy(&build.stdout);
    let binary = build_stdout
        .lines()
        .find_map(|line| {
            let plain = strip_ansi(line);
            if let Some(after) = plain.split("binary").nth(1) {
                after.split_whitespace().next().map(str::to_string)
            } else {
                None
            }
        })
        .expect("std hosted-memo build should report a binary path")
        .trim()
        .to_string();

    let run = Command::new(&binary)
        .output()
        .expect("std hosted-memo fixture binary should execute");
    assert_ran_to_its_own_end(&run, "std hosted-memo fixture binary");
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("std-ready"),
        "std hosted-memo fixture should print through std runtime: stdout=\n{}\nstderr=\n{}",
        stdout,
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn test_build_fixture_core_model_rejects_heap_backed_surfaces() {
    let root = build_fixture_root("model_core_heap_reject");

    let build = run_fol_in_dir(&root, &["code", "build"]);
    assert!(
        !build.status.success(),
        "core heap fixture should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        stderr.contains("seq[...] requires heap support and is unavailable in 'fol_model = core'"),
        "core heap fixture should keep the model diagnostic: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
}

#[test]
fn test_build_fixture_core_model_supports_full_foundation_surface() {
    let root = build_fixture_root("model_core_surface_full");
    let build = run_fol_in_dir(&root, &["code", "build", "--keep-build-dir"]);
    assert!(
        build.status.success(),
        "core full-surface fixture should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let generated = find_file_by_name(&root.join(".fol/build"), "main.rs")
        .expect("core full-surface fixture should emit main.rs");
    let emitted = std::fs::read_to_string(&generated).expect("generated main should load");
    assert!(emitted.contains("use fol_runtime::core as rt;"));
}

#[test]
fn test_build_fixture_core_model_supports_foundation_surface() {
    let root = build_fixture_root("model_core_foundation");

    let build = run_fol_in_dir(&root, &["code", "build"]);
    assert!(
        build.status.success(),
        "core foundation fixture should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        String::from_utf8_lossy(&build.stdout).contains("built 1 workspace package(s)"),
        "core foundation fixture should report a build summary: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
            String::from_utf8_lossy(&build.stdout).contains("capability_mode=core"),
            "core foundation fixture should surface its fol_model in the build summary: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
}

#[test]
fn test_build_fixture_mixed_models_workspace_keeps_per_artifact_models() {
    let root = build_fixture_root("mixed_models_workspace");
    let build_path = root.join("build.fol");
    let source =
        std::fs::read_to_string(&build_path).expect("mixed-model fixture should keep a build.fol");

    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("mixed-model fixture should evaluate")
        .expect("mixed-model fixture should produce a graph");

    let artifacts = &evaluated.evaluated.artifacts;
    let core = artifacts
        .iter()
        .find(|a| a.name == "corelib")
        .expect("corelib");
    let mem = artifacts
        .iter()
        .find(|a| a.name == "memolib")
        .expect("memolib");
    let tool = artifacts.iter().find(|a| a.name == "tool").expect("tool");

    assert_eq!(
        core.fol_model,
        fol_package::build_artifact::BuildArtifactFolModel::Core
    );
    assert_eq!(
        mem.fol_model,
        fol_package::build_artifact::BuildArtifactFolModel::Memo
    );
    assert_eq!(
        tool.fol_model,
        fol_package::build_artifact::BuildArtifactFolModel::Memo
    );

    let run = run_fol_with_store_in_dir(&root, &repo_root().join("lang/library"), &["code", "run"]);
    // `code run` exits with the program's own status. The std tool answers
    // with a computed value, so the run is reported under F1005 rather than
    // through the success summary — its own output is the evidence it ran.
    assert_ran_to_its_own_end(&run, "mixed-model fixture std tool run");
    assert!(String::from_utf8_lossy(&run.stdout).contains("7"));
    assert!(String::from_utf8_lossy(&run.stderr).contains("F1005"));
}

#[test]
fn test_core_artifact_accepts_transitive_core_pkg_dependency() {
    let temp_root = unique_temp_root("model_core_dep_core");
    let store_root = temp_root.join("store");
    let app_root = temp_root.join("app");
    write_formal_model_package(
        &store_root.join("corelib"),
        "corelib",
        "core",
        "lib.fol",
        "fun[exp] answer(): int = {\n    return 7;\n};\n",
    );
    write_model_app_package(
        &app_root,
        "app",
        "core",
        concat!(
            "use corelib: pkg = {\"corelib\"};\n",
            "fun[] main(): int = {\n",
            "    return corelib::answer();\n",
            "};\n",
        ),
        false,
    );

    let build = run_fol_with_store_in_dir(&app_root, &store_root, &["code", "build"]);
    assert!(
        build.status.success(),
        "core->core pkg dependency should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(String::from_utf8_lossy(&build.stdout).contains("capability_mode=core"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_core_artifact_rejects_transitive_mem_pkg_dependency() {
    let temp_root = unique_temp_root("model_core_dep_mem");
    let store_root = temp_root.join("store");
    let app_root = temp_root.join("app");
    write_formal_model_package(
        &store_root.join("memolib"),
        "memolib",
        "memo",
        "lib.fol",
        "fun[exp] helper(): str = {\n    return \"ok\";\n};\n",
    );
    write_model_app_package(
        &app_root,
        "app",
        "core",
        concat!(
            "use memolib: pkg = {\"memolib\"};\n",
            "fun[] main(): int = {\n",
            "    var value: str = memolib::helper();\n",
            "    return 0;\n",
            "};\n",
        ),
        false,
    );

    let build = run_fol_with_store_in_dir(&app_root, &store_root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        !build.status.success(),
        "core->memo pkg dependency should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
    assert!(stderr.contains("str requires heap support and is unavailable in 'fol_model = core'"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_core_artifact_rejects_transitive_hosted_pkg_dependency() {
    let temp_root = unique_temp_root("model_core_dep_std");
    let store_root = temp_root.join("store");
    let app_root = temp_root.join("app");
    write_formal_model_package(
        &store_root.join("stdlib"),
        "stdlib",
        "hosted",
        "lib.fol",
        "fun[exp] helper(): int = {\n    return .echo(1);\n};\n",
    );
    write_model_app_package(
        &app_root,
        "app",
        "core",
        concat!(
            "use stdlib: pkg = {\"stdlib\"};\n",
            "fun[] main(): int = {\n",
            "    return stdlib::helper();\n",
            "};\n",
        ),
        false,
    );

    let build = run_fol_with_store_in_dir(&app_root, &store_root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        !build.status.success(),
        "core->hosted pkg dependency should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
    assert!(stderr.contains("'.echo(...)' requires hosted std support"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_mem_artifact_accepts_transitive_mem_pkg_dependency() {
    let temp_root = unique_temp_root("model_memo_dep_mem");
    let store_root = temp_root.join("store");
    let app_root = temp_root.join("app");
    write_formal_model_package(
        &store_root.join("memolib"),
        "memolib",
        "memo",
        "lib.fol",
        concat!(
            "fun[exp] size(): int = {\n",
            "    var values: seq[int] = {1, 2, 3};\n",
            "    return .len(values);\n",
            "};\n",
        ),
    );
    write_model_app_package(
        &app_root,
        "app",
        "memo",
        concat!(
            "use memolib: pkg = {\"memolib\"};\n",
            "fun[] main(): int = {\n",
            "    return memolib::size();\n",
            "};\n",
        ),
        false,
    );

    let build = run_fol_with_store_in_dir(&app_root, &store_root, &["code", "build"]);
    assert!(
        build.status.success(),
        "memo->memo pkg dependency should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(String::from_utf8_lossy(&build.stdout).contains("capability_mode=memo"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_memo_artifact_rejects_transitive_hosted_echo_dependency() {
    let temp_root = unique_temp_root("model_memo_dep_std");
    let store_root = temp_root.join("store");
    let app_root = temp_root.join("app");
    write_formal_model_package(
        &store_root.join("stdlib"),
        "stdlib",
        "hosted",
        "lib.fol",
        "fun[exp] helper(): int = {\n    return .echo(1);\n};\n",
    );
    write_model_app_package(
        &app_root,
        "app",
        "memo",
        concat!(
            "use stdlib: pkg = {\"stdlib\"};\n",
            "fun[] main(): int = {\n",
            "    return stdlib::helper();\n",
            "};\n",
        ),
        false,
    );

    let build = run_fol_with_store_in_dir(&app_root, &store_root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        !build.status.success(),
        "memo should reject transitive hosted echo dependency: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
    assert!(stderr.contains("'.echo(...)' requires hosted std support"));
    assert!(stderr.contains("current artifact model is 'memo'"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_memo_plus_bundled_std_artifact_accepts_core_and_memo_pkg_dependencies() {
    let temp_root = unique_temp_root("model_std_dep_core_mem");
    let store_root = temp_root.join("store");
    let app_root = temp_root.join("app");
    write_formal_model_package(
        &store_root.join("corelib"),
        "corelib",
        "core",
        "lib.fol",
        "fun[exp] answer(): int = {\n    return 5;\n};\n",
    );
    write_formal_model_package(
        &store_root.join("memolib"),
        "memolib",
        "memo",
        "lib.fol",
        concat!(
            "fun[exp] size(): int = {\n",
            "    var values: seq[int] = {1, 2, 3};\n",
            "    return .len(values);\n",
            "};\n",
        ),
    );
    write_model_app_package(
        &app_root,
        "app",
        "hosted",
        concat!(
            "use corelib: pkg = {\"corelib\"};\n",
            "use memolib: pkg = {\"memolib\"};\n",
            "use std: pkg = {\"std\"};\n",
            "pro[] main(): int = {\n",
            "    return std::io::echo_int(corelib::answer() + memolib::size());\n",
            "};\n",
        ),
        true,
    );

    let bundled_std_root =
        fol_package::available_bundled_std_root().expect("bundled std root should exist");
    copy_dir_all(&bundled_std_root, &store_root.join("std"));
    let build = run_fol_with_store_in_dir(
        &app_root,
        &store_root,
        &["code", "build", "--keep-build-dir"],
    );
    let build_stdout = String::from_utf8_lossy(&build.stdout);
    assert!(
        build.status.success(),
        "memo+bundled-std dependency graph should build: stdout=\n{}\nstderr=\n{}",
        build_stdout,
        String::from_utf8_lossy(&build.stderr)
    );
    let binary = build_stdout
        .lines()
        .find_map(|line| {
            let plain = strip_ansi(line);
            if let Some(after) = plain.split("binary").nth(1) {
                after.split_whitespace().next().map(str::to_string)
            } else {
                None
            }
        })
        .expect("memo+bundled-std build should report a binary path")
        .trim()
        .to_string();
    let run = Command::new(&binary)
        .output()
        .expect("memo+bundled-std binary should execute");
    assert_ran_to_its_own_end(&run, "memo+bundled-std binary");
    assert!(String::from_utf8_lossy(&run.stdout).contains("8"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_memo_plus_bundled_std_consumer_emits_effective_std_runtime_only() {
    let temp_root = unique_temp_root("model_std_dep_mem_emit");
    let store_root = temp_root.join("store");
    let app_root = temp_root.join("app");
    write_formal_model_package(
        &store_root.join("memolib"),
        "memolib",
        "memo",
        "lib.fol",
        concat!(
            "fun[exp] size(): int = {\n",
            "    var values: seq[int] = {1, 2, 3};\n",
            "    return .len(values);\n",
            "};\n",
        ),
    );
    write_model_app_package(
        &app_root,
        "app",
        "hosted",
        concat!(
            "use memolib: pkg = {\"memolib\"};\n",
            "use std: pkg = {\"std\"};\n",
            "pro[] main(): int = {\n",
            "    return std::io::echo_int(memolib::size());\n",
            "};\n",
        ),
        true,
    );

    let bundled_std_root =
        fol_package::available_bundled_std_root().expect("bundled std root should exist");
    copy_dir_all(&bundled_std_root, &store_root.join("std"));
    let build = run_fol_with_store_in_dir(
        &app_root,
        &store_root,
        &["code", "build", "--keep-build-dir"],
    );
    assert!(
        build.status.success(),
        "memo+bundled-std consumer build should succeed: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let emitted = find_file_by_name(&app_root.join(".fol/build"), "main.rs")
        .expect("memo+bundled-std consumer should emit main.rs");
    let source = std::fs::read_to_string(&emitted).expect("generated main should load");
    assert!(source.contains("use fol_runtime::std as rt;"));
    assert!(!source.contains("use fol_runtime::memo as rt;"));
    assert!(!source.contains("use fol_runtime::core as rt;"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_core_illegal_dependency_failure_happens_before_emission() {
    let temp_root = unique_temp_root("model_core_dep_mem_no_emit");
    let store_root = temp_root.join("store");
    let app_root = temp_root.join("app");
    write_formal_model_package(
        &store_root.join("memolib"),
        "memolib",
        "memo",
        "lib.fol",
        "fun[exp] helper(): str = {\n    return \"ok\";\n};\n",
    );
    write_model_app_package(
        &app_root,
        "app",
        "core",
        concat!(
            "use memolib: pkg = {\"memolib\"};\n",
            "fun[] main(): int = {\n",
            "    var value: str = memolib::helper();\n",
            "    return 0;\n",
            "};\n",
        ),
        false,
    );

    let build = run_fol_with_store_in_dir(
        &app_root,
        &store_root,
        &["code", "build", "--keep-build-dir"],
    );
    assert!(
        !build.status.success(),
        "illegal core memo-consumer should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        find_file_by_name(&app_root.join(".fol/build"), "main.rs").is_none(),
        "illegal core memo-consumer should fail before Rust emission"
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_build_fixtures_emit_runtime_imports_for_each_effective_tier() {
    let cases = [
        (
            "core",
            false,
            "pro[] main(): int = {\n    return 7;\n};\n",
            "core",
        ),
        (
            "memo",
            false,
            "pro[] main(): str = {\n    return \"memo-ready\";\n};\n",
            "memo",
        ),
        (
            "memo_std",
            true,
            concat!(
                "use std: pkg = {\"std\"};\n",
                "pro[] main(): int = {\n",
                "    return std::io::echo_int(7);\n",
                "};\n",
            ),
            "std",
        ),
    ];

    for (label, add_std, main_source, expected_model) in cases {
        let temp_root = unique_temp_root(&format!("build_runtime_import_{label}"));
        let root = temp_root.join("demo");
        std::fs::create_dir_all(root.join("src")).expect("should create source root");
        std::fs::write(
            root.join("build.fol"),
            format!(
                concat!(
                    "pro[] build(): non = {{\n",
                    "    var build = .build();\n",
                    "    build.meta({{ name = \"demo\", version = \"0.1.0\" }});\n",
                    "{}",
                    "    var graph = build.graph();\n",
                    "    var app = graph.add_exe({{\n",
                    "        name = \"demo\",\n",
                    "        root = \"src/main.fol\",\n",
                    "        fol_model = \"{}\",\n",
                    "    }});\n",
                    "    graph.install(app);\n",
                    "    return;\n",
                    "}};\n",
                ),
                if add_std {
                    "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n"
                } else {
                    ""
                },
                if expected_model == "core" { "core" } else { "memo" }
            ),
        )
        .expect("should write build file");
        std::fs::write(root.join("src/main.fol"), main_source).expect("should write source");

        let build = if add_std {
            run_fol_with_store_in_dir(
                &root,
                &repo_root().join("lang/library"),
                &["code", "build", "--keep-build-dir"],
            )
        } else {
            run_fol_in_dir(&root, &["code", "build", "--keep-build-dir"])
        };
        assert!(
            build.status.success(),
            "runtime contract '{label}' should build: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );

        let generated = find_file_by_name(&root.join(".fol/build"), "main.rs")
            .expect("generated backend source should exist");
        let source =
            std::fs::read_to_string(&generated).expect("generated backend source should load");
        let expected_import = expected_runtime_import_for_model(expected_model);

        assert!(
            source.contains(&expected_import),
            "runtime contract '{label}' should emit '{expected_import}' in {:?}:\n{}",
            generated,
            source
        );

        std::fs::remove_dir_all(&temp_root).ok();
    }
}

#[test]
fn test_cli_build_emits_rust_for_runtime_contract_examples() {
    let cases = [
        ("examples/build_dep_handles", "use fol_runtime::memo as rt;"),
        ("examples/build_dep_args", "use fol_runtime::memo as rt;"),
        ("examples/build_dep_exports", "use fol_runtime::memo as rt;"),
        ("examples/build_dep_paths", "use fol_runtime::memo as rt;"),
        ("examples/build_dep_modes", "use fol_runtime::memo as rt;"),
        (
            "examples/build_described_steps",
            "use fol_runtime::memo as rt;",
        ),
        (
            "examples/build_generated_dirs",
            "use fol_runtime::memo as rt;",
        ),
        (
            "examples/build_install_prefix",
            "use fol_runtime::memo as rt;",
        ),
        (
            "examples/build_output_handles",
            "use fol_runtime::memo as rt;",
        ),
        ("examples/build_system_lib", "use fol_runtime::memo as rt;"),
        ("examples/build_system_tool", "use fol_runtime::memo as rt;"),
        (
            "examples/build_source_paths",
            "use fol_runtime::memo as rt;",
        ),
        ("examples/core_blink_shape", "use fol_runtime::core as rt;"),
        ("examples/core_dfr", "use fol_runtime::core as rt;"),
        ("examples/core_records", "use fol_runtime::core as rt;"),
        (
            "examples/core_surface_showcase",
            "use fol_runtime::core as rt;",
        ),
        ("examples/memo_defaults", "use fol_runtime::memo as rt;"),
        ("examples/memo_containers", "use fol_runtime::memo as rt;"),
        ("examples/memo_collections", "use fol_runtime::memo as rt;"),
        (
            "examples/memo_surface_showcase",
            "use fol_runtime::memo as rt;",
        ),
        ("examples/std_cli", "use fol_runtime::std as rt;"),
        ("examples/std_bundled_fmt", "use fol_runtime::std as rt;"),
        ("examples/std_explicit_pkg", "use fol_runtime::std as rt;"),
        ("examples/std_echo_min", "use fol_runtime::std as rt;"),
        ("examples/std_named_calls", "use fol_runtime::std as rt;"),
        (
            "examples/std_surface_showcase",
            "use fol_runtime::std as rt;",
        ),
    ];

    for (path, expected_import) in cases {
        let root = temp_example_root(path);
        let build = run_example_compile(&root, true);
        assert!(
            build.status.success(),
            "example '{path}' should build: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );

        let generated = find_file_by_name(&emitted_crate_root(&build), "main.rs")
            .expect("generated example backend source should exist");
        let source =
            std::fs::read_to_string(&generated).expect("generated example source should load");

        assert!(
            source.contains(expected_import),
            "example '{path}' should emit '{expected_import}' in {:?}:\n{}",
            generated,
            source
        );
    }
}

#[test]
fn test_cli_example_builds_emit_expected_effective_runtime_tiers() {
    let cases = [
        ("examples/build_dep_handles", "memo"),
        ("examples/build_dep_args", "memo"),
        ("examples/build_dep_exports", "memo"),
        ("examples/build_dep_paths", "memo"),
        ("examples/build_dep_modes", "memo"),
        ("examples/build_described_steps", "memo"),
        ("examples/build_generated_dirs", "memo"),
        ("examples/build_install_prefix", "memo"),
        ("examples/build_output_handles", "memo"),
        ("examples/build_system_lib", "memo"),
        ("examples/build_system_tool", "memo"),
        ("examples/build_source_paths", "memo"),
        ("examples/core_blink_shape", "core"),
        ("examples/core_dfr", "core"),
        ("examples/core_records", "core"),
        ("examples/core_surface_showcase", "core"),
        ("examples/memo_defaults", "memo"),
        ("examples/memo_containers", "memo"),
        ("examples/memo_collections", "memo"),
        ("examples/memo_surface_showcase", "memo"),
        ("examples/std_bundled_fmt", "std"),
        ("examples/std_explicit_pkg", "std"),
        ("examples/std_cli", "std"),
        ("examples/std_echo_min", "std"),
        ("examples/std_named_calls", "std"),
        ("examples/std_surface_showcase", "std"),
    ];

    for (path, expected_model) in cases {
        let root = temp_example_root(path);
        let build = run_example_compile(&root, true);
        let stdout = String::from_utf8_lossy(&build.stdout);
        assert!(
            build.status.success(),
            "example '{path}' should build: stdout=\n{}\nstderr=\n{}",
            stdout,
            String::from_utf8_lossy(&build.stderr)
        );
        let generated = find_file_by_name(&emitted_crate_root(&build), "main.rs")
            .expect("generated example backend source should exist");
        let source =
            std::fs::read_to_string(&generated).expect("generated example source should load");
        let expected_import = expected_runtime_import_for_model(expected_model);
        assert!(
            source.contains(&expected_import),
            "example '{path}' should map to runtime import '{expected_import}' in {:?}:\n{}",
            generated,
            source
        );
    }
}

#[test]
fn test_cli_std_examples_run_and_print_expected_output() {
    let cases = [
        ("examples/std_bundled_fmt", "13"),
        ("examples/std_bundled_io", "std-io"),
        ("examples/std_explicit_pkg", "std-explicit-pkg"),
        ("examples/std_cli", "std-ready"),
        ("examples/std_echo_min", "9"),
        ("examples/std_named_calls", "host-ok-ready"),
        ("examples/std_substrate_echo", "11"),
        ("examples/std_surface_showcase", "std-hosted-full"),
        // Terminal, clock, and raw-mode hooks had no example coverage at all.
        ("examples/std_terminal_hooks", "true"),
    ];

    for (path, expected_text) in cases {
        let root = temp_example_root(path);
        let build = run_example_compile(&root, true);
        let build_stdout = String::from_utf8_lossy(&build.stdout);
        assert!(
            build.status.success(),
            "std example '{path}' should build: stdout=\n{}\nstderr=\n{}",
            build_stdout,
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(built_binary_path(&build))
            .output()
            .expect("built std example should execute");
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert_ran_to_its_own_end(&run, &format!("std example '{path}' binary"));
        assert!(
            stdout.contains(expected_text),
            "std example '{path}' should print '{expected_text}': stdout=\n{}\nstderr=\n{}",
            stdout,
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn test_cli_core_and_memo_examples_build_and_run_without_std() {
    for (path, expected_model) in [
        ("examples/core_run_min", "core"),
        ("examples/memo_run_min", "memo"),
    ] {
        let root = temp_example_root(path);
        let build = run_example_compile(&root, true);
        let build_stdout = String::from_utf8_lossy(&build.stdout);
        assert!(
            build.status.success(),
            "no-std runnable example '{path}' should build: stdout=\n{}\nstderr=\n{}",
            build_stdout,
            String::from_utf8_lossy(&build.stderr)
        );

        let run = run_fol_in_dir(&root, &["code", "run"]);
        let output = format!(
            "{}\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(
            run.status.success(),
            "no-std example '{path}' should run on the host without bundled std: {output}"
        );
        assert!(output.contains("ran "), "missing run summary: {output}");
        assert!(
            output.contains(&format!("capability_mode={expected_model}")),
            "run summary should retain the declared capability model: {output}"
        );
        assert!(
            output.contains("bundled_std=0/1"),
            "running must not grant bundled std: {output}"
        );
    }
}

#[test]
fn test_bundled_std_discovery_stays_coherent_across_cli_and_editor() {
    use fol_editor::{
        EditorConfig, EditorDocumentUri, EditorLspServer, JsonRpcId, JsonRpcNotification,
        JsonRpcRequest, LspDefinitionParams, LspDidOpenTextDocumentParams, LspPosition,
        LspTextDocumentIdentifier, LspTextDocumentItem,
    };

    let root = temp_example_root("examples/std_bundled_fmt");
    let store_root = repo_root().join("lang/library");
    let build = run_fol_with_store_in_dir(
        &root,
        &store_root,
        &[root.to_str().expect("example root should be valid UTF-8")],
    );
    assert!(
        build.status.success(),
        "bundled std example should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let binary = String::from_utf8_lossy(&build.stdout)
        .lines()
        .find_map(|line| line.split("binary=").nth(1))
        .expect("build should report a binary path")
        .trim()
        .to_string();
    let run = std::process::Command::new(&binary)
        .output()
        .expect("bundled std example binary should execute");
    assert!(
        run.status.success(),
        "bundled std example should run: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("13"),
        "bundled std example should print through hosted std flow: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    materialize_local_bundled_std_alias(&root);
    let source_path = root.join("src/main.fol");
    let source = std::fs::read_to_string(&source_path).expect("example source should load");
    let uri = EditorDocumentUri::from_file_path(source_path)
        .expect("example uri should build")
        .as_str()
        .to_string();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let diagnostics = server
        .handle_notification(JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(LspDidOpenTextDocumentParams {
                    text_document: LspTextDocumentItem {
                        uri: uri.clone(),
                        language_id: "fol".to_string(),
                        version: 1,
                        text: source,
                    },
                })
                .unwrap(),
            ),
        })
        .expect("didOpen should succeed");
    assert!(
        diagnostics
            .iter()
            .all(|published| published.diagnostics.is_empty()),
        "bundled std example should stay editor-clean without override: {diagnostics:#?}"
    );

    let definition = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(3991),
            method: "textDocument/definition".to_string(),
            params: Some(
                fol_json::to_value(LspDefinitionParams {
                    text_document: LspTextDocumentIdentifier { uri },
                    position: LspPosition {
                        line: 2,
                        character: 27,
                    },
                })
                .unwrap(),
            ),
        })
        .expect("definition request should succeed");
    assert!(
        definition.is_some(),
        "bundled std definition request should complete"
    );
}

#[test]
fn test_bundled_std_io_example_builds_and_runs_without_override() {
    let root = temp_example_root("examples/std_bundled_io");
    let build = run_example_compile(&root, true);
    let stdout = String::from_utf8_lossy(&build.stdout);
    assert!(
        build.status.success(),
        "bundled std.io example should build: stdout=\n{}\nstderr=\n{}",
        stdout,
        String::from_utf8_lossy(&build.stderr)
    );
    let run = std::process::Command::new(built_binary_path(&build))
        .output()
        .expect("bundled std.io example should run");
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_ran_to_its_own_end(&run, "bundled std.io example");
    assert!(
        stdout.contains("std-io"),
        "bundled std.io example should print through the std.io wrapper: stdout=\n{}\nstderr=\n{}",
        stdout,
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        stdout.contains("true") && stdout.contains("z"),
        "bundled std.io example should exercise the new bool/char wrappers too: stdout=\n{}\nstderr=\n{}",
        stdout,
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn test_bundled_std_alias_example_builds_with_materialized_alias_root() {
    let root = temp_example_root("examples/std_alias_pkg");
    materialize_local_bundled_std_alias_as(&root, "standard_lib");
    std::fs::remove_file(root.join("fol.work.yaml"))
        .expect("alias build test should remove workspace override before CLI build");

    let build = run_fol_with_store_in_dir(
        &root,
        &root.join(".fol/pkg"),
        &["code", "build", "--keep-build-dir"],
    );
    assert!(
        build.status.success(),
        "bundled std alias example should build with a materialized alias root: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let generated = find_file_by_name(&emitted_crate_root(&build), "main.rs")
        .expect("bundled std alias example should emit main.rs");
    let source = std::fs::read_to_string(&generated).expect("generated main should load");
    assert!(source.contains("use fol_runtime::std as rt;"));

    let binary = built_binary_path(&build);
    let run = std::process::Command::new(&binary)
        .output()
        .expect("bundled std alias example should run");
    assert_ran_to_its_own_end(&run, "bundled std alias example");
    assert!(String::from_utf8_lossy(&run.stdout).contains("10"));
}

#[test]
fn test_bundled_std_package_root_checks_under_its_internal_hosted_tier() {
    let root = repo_root().join("lang/library/std");
    let build_root = crate::fixture::TempFixture::new("bundled_std_check_build");
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "check"])
        .current_dir(&root)
        .env("FOL_BUILD_ROOT", build_root.path())
        .output()
        .expect("Should run fol CLI in the bundled std root");
    assert!(
        !root.join(".fol").exists(),
        "checking the bundled std in place should not write into its source tree"
    );
    assert!(
        build.status.success(),
        "bundled std package root should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
}

#[test]
fn test_bundled_std_tree_stays_source_only_and_bootstrap_honest() {
    let root = repo_root().join("lang/library/std");

    assert!(
        root.join("build.fol").exists(),
        "bundled std should ship a real build.fol package root"
    );
    assert!(
        root.join("lib.fol").exists(),
        "bundled std should ship a real root source file"
    );
    assert!(
        root.join("fmt/root.fol").exists(),
        "bundled std bootstrap should ship std.fmt"
    );
    assert!(
        root.join("io/lib.fol").exists(),
        "bundled std bootstrap should ship std.io once it has honest public source"
    );
    assert!(
        root.join("os/lib.fol").exists(),
        "bundled std should ship std.os once it has honest public source"
    );
    assert!(
        root.join("fs/lib.fol").exists(),
        "bundled std should ship std.fs once it has honest public source"
    );
    assert!(
        !root.join(".fol").exists(),
        "bundled std tree should stay source-only in the repo"
    );
}

#[test]
fn test_build_rejects_std_imports_under_core_model() {
    let temp_root = unique_temp_root("build_core_use_std_reject");
    let app_root = temp_root.join("app");
    let store_root = temp_root.join("pkg");
    std::fs::create_dir_all(app_root.join("src")).expect("should create app source root");
    std::fs::create_dir_all(store_root.join("std/fmt")).expect("should create std source root");
    std::fs::write(
        store_root.join("std/build.fol"),
        "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"std\", version = \"0.1.0\" });\n};\n",
    )
    .expect("should write std build");
    std::fs::write(
        store_root.join("std/fmt/root.fol"),
        "fun[exp] answer(): int = {\n    return 42;\n};\n",
    )
    .expect("should write std source");
    std::fs::write(
        app_root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"core\" });\n",
            "    graph.install(app);\n",
            "};\n",
        ),
    )
    .expect("should write app build");
    std::fs::write(
        app_root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\nfun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write app source");

    let build = run_fol_with_store_in_dir(&app_root, &store_root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(!build.status.success(), "core std-import app should fail");
    assert!(
        stderr.contains(
            "bundled std imports require 'fol_model = memo'; current artifact model is 'core'"
        ),
        "core std-import app should keep the capability diagnostic: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
}

#[test]
fn test_build_rejects_std_imports_without_declared_dependency() {
    let temp_root = unique_temp_root("build_memo_use_std_missing_dep");
    let app_root = temp_root.join("app");
    std::fs::create_dir_all(app_root.join("src")).expect("should create app source root");
    std::fs::write(
        app_root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "    graph.install(app);\n",
            "};\n",
        ),
    )
    .expect("should write app build");
    std::fs::write(
        app_root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\nfun[] main(): int = {\n    return std::fmt::digit_count(1234567);\n};\n",
    )
    .expect("should write app source");

    let build = run_fol_in_dir(&app_root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        !build.status.success(),
        "memo std-import app should fail without declared dependency"
    );
    // The bundled store lets the import RESOLVE, so the failure now lands at
    // the hosted-support gate with the actionable add_dep hint instead of a
    // misleading unfetched-store message.
    assert!(
        stderr.contains("requires hosted std support")
            || stderr.contains(".fol/pkg/std")
            || stderr.contains("resolver pkg import target"),
        "memo std-import app should fail because bundled std is dependency-backed: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
}

#[test]
fn test_final_std_contract_negative_paths_fail_cleanly() {
    let temp_root = unique_temp_root("final_std_contract_negatives");

    let old_std_mode = temp_root.join("old_std_mode");
    std::fs::create_dir_all(old_std_mode.join("src"))
        .expect("should create std-mode app source root");
    std::fs::write(
        old_std_mode.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"std\" });\n",
            "};\n",
        ),
    )
    .expect("should write std-mode build");
    std::fs::write(
        old_std_mode.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .expect("should write std-mode main");
    let old_std_mode_output = run_fol_in_dir(&old_std_mode, &["code", "build"]);
    let old_std_mode_stderr = String::from_utf8_lossy(&old_std_mode_output.stderr);
    assert!(
        !old_std_mode_output.status.success(),
        "old std-mode spelling should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&old_std_mode_output.stdout),
        old_std_mode_stderr
    );
    assert!(
        old_std_mode_stderr.contains("artifact fol_model must be one of: core, memo (got 'std')"),
        "a removed model spelling should get the plain unknown-value error with no migration hint: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&old_std_mode_output.stdout),
        old_std_mode_stderr
    );

    let bad_internal = temp_root.join("bad_internal_target");
    std::fs::create_dir_all(bad_internal.join("src"))
        .expect("should create bad-internal app source root");
    std::fs::write(
        bad_internal.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"stdlib\" });\n",
            "    var graph = build.graph();\n",
            "    graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
            "};\n",
        ),
    )
    .expect("should write bad-internal build");
    std::fs::write(
        bad_internal.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .expect("should write bad-internal main");
    let bad_internal_output = run_fol_in_dir(&bad_internal, &["code", "build"]);
    let bad_internal_stderr = String::from_utf8_lossy(&bad_internal_output.stderr);
    assert!(
        !bad_internal_output.status.success(),
        "bad internal target should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&bad_internal_output.stdout),
        bad_internal_stderr
    );
    assert!(
        bad_internal_stderr.contains("may use internal source only with target 'standard'"),
        "bad internal target should keep the exact bundled-std target diagnostic: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&bad_internal_output.stdout),
        bad_internal_stderr
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_build_install_prefix_moves_without_changing_build_source() {
    let root = temp_example_root("examples/build_install_prefix");
    let build_path = root.join("build.fol");
    let source = std::fs::read_to_string(&build_path).expect("example build.fol");

    let request_a = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            install_prefix: root.join(".out-a").display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let request_b = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            install_prefix: root.join(".out-b").display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };

    let evaluated_a = evaluate_build_source(&request_a, &build_path, &source)
        .expect("example should evaluate")
        .expect("example should produce a graph");
    let evaluated_b = evaluate_build_source(&request_b, &build_path, &source)
        .expect("example should evaluate")
        .expect("example should produce a graph");

    let install_a = evaluated_a
        .result
        .graph
        .installs()
        .iter()
        .find(|install| install.name == "install")
        .expect("example install should exist")
        .projected_destination
        .clone();
    let install_b = evaluated_b
        .result
        .graph
        .installs()
        .iter()
        .find(|install| install.name == "install")
        .expect("example install should exist")
        .projected_destination
        .clone();

    assert_ne!(install_a, install_b);
    assert!(install_a.ends_with("/bin/demo"));
    assert!(install_b.ends_with("/bin/demo"));
}

#[test]
fn test_cli_build_summary_surfaces_install_prefix_and_outputs() {
    let root = temp_example_root("examples/build_install_prefix");
    let install_prefix = root.join(".custom-install");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .env("FOL_INSTALL_PREFIX", &install_prefix)
        .current_dir(&root)
        .output()
        .expect("should run fol CLI in directory");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "install-prefix example should build: stdout=\n{}\nstderr=\n{}",
        stdout,
        stderr
    );
    assert!(
        stdout.contains(&format!("install_prefix={}", install_prefix.display())),
        "build summary should surface install prefix: stdout=\n{}\nstderr=\n{}",
        stdout,
        stderr
    );
    assert!(
        stdout.contains("outputs="),
        "build summary should surface output count: stdout=\n{}\nstderr=\n{}",
        stdout,
        stderr
    );
}

fn source_directory_install_build(root: &Path, prefix: &Path) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["--output", "json", "code", "build"])
        .env("FOL_INSTALL_PREFIX", prefix)
        .current_dir(root)
        .output()
        .expect("directory install should run")
}

#[test]
fn source_directory_install_publishes_and_replaces_the_owned_tree() {
    let root = temp_example_root("examples/build_install_prefix");
    let source = root.join("assets");
    let prefix = root.join(".explicit-prefix");
    let destination = prefix.join("assets");
    std::fs::create_dir_all(source.join("nested/empty")).unwrap();
    std::fs::write(source.join("nested/data.bin"), [1, 0, 255]).unwrap();
    let output = source_directory_install_build(&root, &prefix);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(destination.join("nested/empty").is_dir());
    assert_eq!(
        std::fs::read(destination.join("nested/data.bin")).unwrap(),
        [1, 0, 255]
    );
    assert_eq!(
        std::fs::read(source.join("readme.txt")).unwrap(),
        std::fs::read(destination.join("readme.txt")).unwrap()
    );
    let receipt: fol_json::Value = fol_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        receipt["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["kind"] == "installed"
                && item["label"] == "assets"
                && item["path"].as_str() == destination.to_str())
            .count(),
        1
    );

    std::fs::remove_file(source.join("readme.txt")).unwrap();
    std::fs::write(source.join("nested/data.bin"), [4, 2]).unwrap();
    let output = source_directory_install_build(&root, &prefix);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!destination.join("readme.txt").exists());
    assert_eq!(
        std::fs::read(destination.join("nested/data.bin")).unwrap(),
        [4, 2]
    );
}

#[test]
fn source_directory_install_refuses_unowned_and_overlapping_outputs() {
    let root = temp_example_root("examples/build_install_prefix");
    let prefix = root.join(".occupied");
    let existing = prefix.join("assets");
    std::fs::create_dir_all(&existing).unwrap();
    std::fs::write(existing.join("keep"), "belongs to destination owner").unwrap();
    let output = source_directory_install_build(&root, &prefix);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unowned directory"));
    assert_eq!(
        std::fs::read_to_string(existing.join("keep")).unwrap(),
        "belongs to destination owner"
    );
    assert!(!existing.join("readme.txt").exists());

    std::fs::create_dir(root.join("bin")).unwrap();
    let file = root.join("build.fol");
    let build = std::fs::read_to_string(&file)
        .unwrap()
        .replace("\"assets\"", "\"bin\"");
    std::fs::write(&file, build).unwrap();
    let collision = root.join(".collision");
    let output = source_directory_install_build(&root, &collision);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("overlaps another declared output"));
    assert!(!collision.exists());
}

#[cfg(unix)]
#[test]
fn source_directory_install_failed_staging_preserves_the_previous_tree() {
    let root = temp_example_root("examples/build_install_prefix");
    let prefix = root.join(".explicit-prefix");
    let source = root.join("assets");
    let destination = prefix.join("assets");
    let first = source_directory_install_build(&root, &prefix);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let previous = std::fs::read(destination.join("readme.txt")).unwrap();
    std::fs::write(source.join("readme.txt"), "next version").unwrap();
    std::os::unix::fs::symlink(root.join("build.fol"), source.join("not-an-asset")).unwrap();
    let output = source_directory_install_build(&root, &prefix);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not an installable file or directory")
    );
    assert_eq!(
        std::fs::read(destination.join("readme.txt")).unwrap(),
        previous
    );
    assert!(!destination.join("not-an-asset").exists());
}

#[cfg(unix)]
#[test]
fn source_directory_install_recovers_an_interrupted_replace_before_staging() {
    let root = temp_example_root("examples/build_install_prefix");
    let prefix = root.join(".explicit-prefix");
    let source = root.join("assets");
    let destination = prefix.join("assets");
    let first = source_directory_install_build(&root, &prefix);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let original = std::fs::read(destination.join("readme.txt")).unwrap();
    let journal = std::fs::read_dir(prefix.join(".fol-source-installs"))
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_type().unwrap().is_dir())
        .unwrap()
        .path();
    std::fs::rename(&destination, journal.join("previous")).unwrap();
    std::fs::create_dir(journal.join("incoming")).unwrap();
    std::fs::write(journal.join("incoming/partial"), "not published").unwrap();
    std::os::unix::fs::symlink(root.join("build.fol"), source.join("not-an-asset")).unwrap();

    let failed = source_directory_install_build(&root, &prefix);
    assert!(!failed.status.success());
    assert_eq!(
        std::fs::read(destination.join("readme.txt")).unwrap(),
        original
    );
    assert!(!destination.join("partial").exists());
    assert!(!journal.join("incoming").exists());
    assert!(!journal.join("previous").exists());
}

#[test]
fn test_build_output_handle_example_keeps_generated_handles_composed() {
    let root = temp_example_root("examples/build_output_handles");
    let build_path = root.join("build.fol");
    let source = std::fs::read_to_string(&build_path).expect("example build.fol");
    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };

    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("output-handle example should evaluate")
        .expect("output-handle example should produce a graph");

    assert_eq!(evaluated.result.graph.generated_files().len(), 2);
    assert!(evaluated
        .result
        .graph
        .installs()
        .iter()
        .any(|install| install.name == "generated-cfg"));
    assert!(evaluated
        .result
        .graph
        .installs()
        .iter()
        .any(|install| install.name == "copied-banner"));
}

#[test]
fn test_build_dep_args_example_keeps_forwarded_dependency_args() {
    let root = temp_example_root("examples/build_dep_args");
    let build_path = root.join("build.fol");
    let source = std::fs::read_to_string(&build_path).expect("example build.fol");
    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            options: std::collections::BTreeMap::from([
                ("jobs".to_string(), "6".to_string()),
                ("flavor".to_string(), "strict".to_string()),
            ]),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };

    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("dep-arg example should evaluate")
        .expect("dep-arg example should produce a graph");
    let dep = evaluated
        .evaluated
        .dependencies
        .iter()
        .find(|dependency| dependency.alias == "shared")
        .expect("shared dependency should be recorded");
    let assets = evaluated
        .evaluated
        .dependencies
        .iter()
        .find(|dependency| dependency.alias == "assets")
        .expect("assets dependency should be recorded");
    let logtiny = evaluated
        .evaluated
        .dependencies
        .iter()
        .find(|dependency| dependency.alias == "logtiny")
        .expect("logtiny dependency should be recorded");

    assert_eq!(dep.args.get("jobs").map(String::as_str), Some("6"));
    assert_eq!(dep.args.get("flavor").map(String::as_str), Some("strict"));
    assert_eq!(
        dep.evaluation_mode,
        Some(fol_package::DependencyBuildEvaluationMode::Lazy)
    );
    assert_eq!(
        assets.evaluation_mode,
        Some(fol_package::DependencyBuildEvaluationMode::OnDemand)
    );
    assert_eq!(
        logtiny.evaluation_mode,
        Some(fol_package::DependencyBuildEvaluationMode::Eager)
    );
}

#[test]
fn test_build_dep_exports_example_keeps_only_explicit_build_surfaces() {
    let root = temp_example_root("examples/build_dep_exports");
    let shared_root = root.join("deps/shared");
    let mut stream = fol_stream::FileStream::from_folder(
        shared_root
            .to_str()
            .expect("shared example path should be utf-8"),
    )
    .expect("shared package stream should open");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = fol_parser::ast::AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("shared package syntax should parse");

    let surface =
        fol_package::build_dependency::project_dependency_surface("shared", &shared_root, &syntax)
            .expect("explicit export surface should project");

    assert_eq!(
        surface
            .modules
            .iter()
            .map(|module| module.name.as_str())
            .collect::<Vec<_>>(),
        vec!["api"]
    );
    assert_eq!(
        surface
            .artifacts
            .iter()
            .map(|artifact| artifact.name.as_str())
            .collect::<Vec<_>>(),
        vec!["runtime"]
    );
    assert_eq!(
        surface
            .steps
            .iter()
            .map(|step| step.name.as_str())
            .collect::<Vec<_>>(),
        vec!["install"]
    );
    assert_eq!(
        surface
            .generated_outputs
            .iter()
            .map(|output| output.name.as_str())
            .collect::<Vec<_>>(),
        vec!["schema"]
    );

    let build_path = root.join("build.fol");
    let source =
        std::fs::read_to_string(&build_path).expect("dep export example should keep a build.fol");
    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("dep export example should evaluate")
        .expect("dep export example should produce a graph");

    assert!(evaluated
        .evaluated
        .dependency_queries
        .iter()
        .any(|query| query.dependency_alias == "shared"
            && query.query_name == "api"
            && query.kind == fol_package::BuildRuntimeDependencyQueryKind::Module));
    assert!(evaluated
        .evaluated
        .dependency_queries
        .iter()
        .any(|query| query.dependency_alias == "shared"
            && query.query_name == "runtime"
            && query.kind == fol_package::BuildRuntimeDependencyQueryKind::Artifact));
    assert!(evaluated
        .evaluated
        .dependency_queries
        .iter()
        .any(|query| query.dependency_alias == "shared"
            && query.query_name == "install"
            && query.kind == fol_package::BuildRuntimeDependencyQueryKind::Step));
    assert!(evaluated
        .evaluated
        .dependency_queries
        .iter()
        .any(|query| query.dependency_alias == "shared"
            && query.query_name == "schema"
            && query.kind == fol_package::BuildRuntimeDependencyQueryKind::GeneratedOutput));
}

#[test]
fn test_build_dep_paths_example_keeps_explicit_path_surfaces_and_queries() {
    let root = temp_example_root("examples/build_dep_paths");
    let shared_root = root.join("deps/shared");
    let mut stream = fol_stream::FileStream::from_folder(
        shared_root
            .to_str()
            .expect("shared example path should be utf-8"),
    )
    .expect("shared package stream should open");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = fol_parser::ast::AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("shared package syntax should parse");

    let surface =
        fol_package::build_dependency::project_dependency_surface("shared", &shared_root, &syntax)
            .expect("explicit path export surface should project");

    assert_eq!(
        surface
            .files
            .iter()
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>(),
        vec!["defaults"]
    );
    assert_eq!(
        surface
            .dirs
            .iter()
            .map(|dir| dir.name.as_str())
            .collect::<Vec<_>>(),
        vec!["public"]
    );
    assert_eq!(
        surface
            .paths
            .iter()
            .map(|path| path.name.as_str())
            .collect::<Vec<_>>(),
        vec!["schema-path"]
    );

    let build_path = root.join("build.fol");
    let source =
        std::fs::read_to_string(&build_path).expect("dep path example should keep a build.fol");
    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("dep path example should evaluate")
        .expect("dep path example should produce a graph");

    assert!(evaluated
        .evaluated
        .dependency_queries
        .iter()
        .any(|query| query.dependency_alias == "shared"
            && query.query_name == "defaults"
            && query.kind == fol_package::BuildRuntimeDependencyQueryKind::File));
    assert!(evaluated
        .evaluated
        .dependency_queries
        .iter()
        .any(|query| query.dependency_alias == "shared"
            && query.query_name == "public"
            && query.kind == fol_package::BuildRuntimeDependencyQueryKind::Dir));
    assert!(evaluated
        .evaluated
        .dependency_queries
        .iter()
        .any(|query| query.dependency_alias == "shared"
            && query.query_name == "schema-path"
            && query.kind == fol_package::BuildRuntimeDependencyQueryKind::Path));
}

#[test]
fn test_build_generated_dirs_example_keeps_generated_dir_surfaces_and_queries() {
    let root = temp_example_root("examples/build_generated_dirs");
    let shared_root = root.join("deps/shared");
    let mut stream = fol_stream::FileStream::from_folder(
        shared_root
            .to_str()
            .expect("shared example path should be utf-8"),
    )
    .expect("shared package stream should open");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = fol_parser::ast::AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("shared package syntax should parse");

    let surface =
        fol_package::build_dependency::project_dependency_surface("shared", &shared_root, &syntax)
            .expect("generated dir export surface should project");

    assert_eq!(
        surface
            .dirs
            .iter()
            .map(|dir| dir.name.as_str())
            .collect::<Vec<_>>(),
        vec!["assets"]
    );

    let build_path = root.join("build.fol");
    let source = std::fs::read_to_string(&build_path)
        .expect("generated dir example should keep a build.fol");
    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("generated dir example should evaluate")
        .expect("generated dir example should produce a graph");

    assert!(evaluated
        .evaluated
        .dependency_queries
        .iter()
        .any(|query| query.dependency_alias == "shared"
            && query.query_name == "assets"
            && query.kind == fol_package::BuildRuntimeDependencyQueryKind::Dir));
    assert!(evaluated
        .result
        .graph
        .installs()
        .iter()
        .any(|install| install.name == "assets"
            && install.kind == fol_package::BuildInstallKind::Directory));
}

#[test]
fn test_build_dependency_surfaces_stay_empty_without_explicit_exports() {
    let root = unique_temp_root("dep_surface_requires_export");
    std::fs::create_dir_all(root.join("deps/shared/src"))
        .expect("should create dependency source root");
    std::fs::write(
            root.join("deps/shared/build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.meta({ name = \"shared\", version = \"0.1.0\" });\n",
                "    var graph = build.graph();\n",
                "    var lib = graph.add_static_lib({ name = \"shared\", root = \"src/root.fol\", fol_model = \"memo\" });\n",
                "    graph.install(lib);\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("should write dependency build");
    std::fs::write(
        root.join("deps/shared/src/root.fol"),
        "fun[exp] helper(): int = {\n    return 7;\n};\n",
    )
    .expect("should write dependency source");

    let shared_root = root.join("deps/shared");
    let mut stream = fol_stream::FileStream::from_folder(
        shared_root
            .to_str()
            .expect("shared dependency root should be utf-8"),
    )
    .expect("shared package stream should open");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = fol_parser::ast::AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("shared package syntax should parse");

    let surface =
        fol_package::build_dependency::project_dependency_surface("shared", &shared_root, &syntax)
            .expect("surface should project");

    let roots = surface
        .source_roots
        .iter()
        .map(|root| root.relative_path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(roots.len(), 1);
    assert!(
        roots[0].ends_with("deps/shared/src"),
        "dependency source roots should stay available for ordinary imports: {roots:?}"
    );
    assert!(surface.modules.is_empty());
    assert!(surface.artifacts.is_empty());
    assert!(surface.steps.is_empty());
    assert!(
        surface.generated_outputs.is_empty(),
        "non-exported dependency should not expose build-facing outputs"
    );

    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn test_build_described_steps_example_surfaces_known_step_descriptions() {
    let root = temp_example_root("examples/build_described_steps");
    let build_path = root.join("build.fol");
    let source = std::fs::read_to_string(&build_path)
        .expect("described step example should keep a build.fol");
    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("described step example should evaluate")
        .expect("described step example should produce a graph");

    assert!(evaluated
        .result
        .graph
        .steps()
        .iter()
        .any(|step| step.name == "compile"
            && step.description.as_deref() == Some("Compile the executable")));
    assert!(evaluated
        .result
        .graph
        .steps()
        .iter()
        .any(|step| step.name == "docs"
            && step.description.as_deref() == Some("Generate package documentation")));
    assert!(evaluated
        .result
        .graph
        .steps()
        .iter()
        .any(|step| step.name == "bundle"
            && step.description.as_deref() == Some("Assemble the release bundle")));
}

#[test]
fn test_build_system_tool_example_keeps_typed_tool_inputs() {
    let root = temp_example_root("examples/build_system_tool");
    let build_path = root.join("build.fol");
    let source =
        std::fs::read_to_string(&build_path).expect("system tool example should keep a build.fol");
    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("system tool example should evaluate")
        .expect("system tool example should produce a graph");

    let generated = evaluated
        .result
        .graph
        .generated_files()
        .iter()
        .find(|generated| {
            generated.kind == fol_package::BuildGeneratedFileKind::CaptureOutput
                && generated.name == "gen/schema.fol"
        })
        .expect("system tool example should keep the generated output");
    assert_eq!(generated.name, "gen/schema.fol");
    assert!(evaluated
        .result
        .graph
        .steps()
        .iter()
        .any(|step| step.name == "codegen"
            && step.description.as_deref() == Some("Generate schema bindings")));
}

#[test]
fn test_cli_build_rejects_negative_build_surface_examples() {
    let cases = [
            (
                "fail_dep_unknown_surface",
                concat!(
                    "pro[] build(): non = {\n",
                    "    var build = .build();\n",
                    "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
                    "    var dep = build.add_dep({ alias = \"shared\", source = \"loc\", target = \"deps/shared\" });\n",
                    "    var graph = build.graph();\n",
                    "    var app = graph.add_exe({ name = \"demo\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
                    "    var bindings = dep.generated(\"bindings\");\n",
                    "    app.add_generated(bindings);\n",
                    "    return;\n",
                    "};\n",
                ),
                Some(concat!(
                    "pro[] build(): non = {\n",
                    "    var build = .build();\n",
                    "    build.meta({ name = \"shared\", version = \"0.1.0\" });\n",
                    "    var graph = build.graph();\n",
                    "    var lib = graph.add_static_lib({ name = \"shared\", root = \"src/root.fol\", fol_model = \"memo\" });\n",
                    "    graph.install(lib);\n",
                    "    return;\n",
                    "};\n",
                )),
                "requires a local generated-output handle, not a dependency path handle",
            ),
            (
                "fail_dep_invalid_args",
                concat!(
                    "pro[] build(): non = {\n",
                    "    var build = .build();\n",
                    "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
                    "    var graph = build.graph();\n",
                    "    build.add_dep({ alias = \"core\", source = \"pkg\", target = \"core\", args = { target = graph } });\n",
                    "    return;\n",
                    "};\n",
                ),
                None,
                "dependency arg 'target' must evaluate to bool, int, str, or an option handle",
            ),
            (
                "fail_output_handle_usage",
                concat!(
                    "pro[] build(): non = {\n",
                    "    var build = .build();\n",
                    "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
                    "    var graph = build.graph();\n",
                    "    graph.install_file({ name = \"bad\", source = 1 });\n",
                    "    return;\n",
                    "};\n",
                ),
                None,
                "source-file handle or generated-output handle",
            ),
            (
                "fail_install_projection",
                concat!(
                    "pro[] build(): non = {\n",
                    "    var build = .build();\n",
                    "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
                    "    var graph = build.graph();\n",
                    "    var assets = graph.dir_from_root(\"\");\n",
                    "    graph.install_dir({ name = \"assets\", source = assets });\n",
                    "    return;\n",
                    "};\n",
                ),
                None,
                "dir_from_root requires a non-empty relative path",
            ),
        ];

    for (label, build_source, dep_build_source, expected) in cases {
        let root = unique_temp_root(label);
        std::fs::create_dir_all(root.join("src")).expect("should create source root");
        std::fs::write(root.join("build.fol"), build_source).expect("should write build file");
        std::fs::write(
            root.join("src/main.fol"),
            "fun[] main(): int = {\n    return 7;\n};\n",
        )
        .expect("should write source");
        if let Some(dep_source) = dep_build_source {
            std::fs::create_dir_all(root.join("deps/shared/src"))
                .expect("should create dependency root");
            std::fs::write(root.join("deps/shared/build.fol"), dep_source)
                .expect("should write dependency build");
            std::fs::write(
                root.join("deps/shared/src/root.fol"),
                "fun[exp] helper(): int = {\n    return 1;\n};\n",
            )
            .expect("should write dependency source");
        }

        let output = run_fol_in_dir(&root, &["code", "build"]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "negative build example '{label}' should fail: stdout=\n{}\nstderr=\n{}",
            stdout,
            stderr
        );
        assert!(
                stdout.contains(expected) || stderr.contains(expected),
                "negative build example '{label}' should mention '{expected}': stdout=\n{}\nstderr=\n{}",
                stdout,
                stderr
            );

        std::fs::remove_dir_all(&root).ok();
    }
}

#[test]
fn test_cli_build_and_run_mixed_model_example_workspace() {
    let root = temp_example_root("examples/mixed_models_workspace");

    let build_path = root.join("build.fol");
    let source =
        std::fs::read_to_string(&build_path).expect("mixed example should keep a build.fol");
    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("mixed example should evaluate")
        .expect("mixed example should produce a graph");
    let artifacts = &evaluated.evaluated.artifacts;
    assert!(artifacts.iter().any(|a| {
        a.name == "corelib"
            && a.fol_model == fol_package::build_artifact::BuildArtifactFolModel::Core
    }));
    assert!(artifacts.iter().any(|a| {
        a.name == "memolib"
            && a.fol_model == fol_package::build_artifact::BuildArtifactFolModel::Memo
    }));
    assert!(artifacts.iter().any(|a| {
        a.name == "tool" && a.fol_model == fol_package::build_artifact::BuildArtifactFolModel::Memo
    }));

    let build =
        run_fol_with_store_in_dir(&root, &repo_root().join("lang/library"), &["code", "build"]);
    assert!(
        build.status.success(),
        "mixed-model example should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = run_fol_with_store_in_dir(&root, &repo_root().join("lang/library"), &["code", "run"]);
    assert_ran_to_its_own_end(&run, "mixed-model example std tool run");
    // The tool answers with a computed value, so `code run` reports the
    // program's own status instead of its success summary.
    assert!(String::from_utf8_lossy(&run.stdout).contains("std-tool"));
    assert!(String::from_utf8_lossy(&run.stderr).contains("F1005"));
}

#[test]
fn test_cli_run_executes_core_example_route_without_std() {
    let temp_root = unique_temp_root("run_core_route_without_std");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({\n",
            "        name = \"demo\",\n",
            "        root = \"src/main.fol\",\n",
            "        fol_model = \"core\",\n",
            "    });\n",
            "    graph.add_run(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        concat!(
            "fun[] main(): int / int = {\n",
            "    when(false) {\n",
            "        case(true) { report 9; }\n",
            "        * { return 0; }\n",
            "    }\n",
            "};\n",
        ),
    )
    .expect("should write source");

    let run = run_fol_in_dir(&root, &["code", "run"]);
    let output = format!(
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.status.success(),
        "core route should host-execute without bundled std: {output}"
    );
    assert!(output.contains("ran "), "missing run summary: {output}");
    assert!(output.contains("capability_mode=core"), "{output}");
    assert!(output.contains("bundled_std=0/1"), "{output}");
    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_run_executes_memo_example_route_without_std() {
    let temp_root = unique_temp_root("run_memo_route_without_std");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({\n",
            "        name = \"demo\",\n",
            "        root = \"src/main.fol\",\n",
            "        fol_model = \"memo\",\n",
            "    });\n",
            "    graph.add_run(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        concat!(
            "fun[] main(): int / str = {\n",
            "    var text: str = \"memo\";\n",
            "    var size: int = .len(text);\n",
            "    when(false) {\n",
            "        case(true) { report \"memo-failure\"; }\n",
            "        * { return 0; }\n",
            "    }\n",
            "};\n",
        ),
    )
    .expect("should write source");

    let run = run_fol_in_dir(&root, &["code", "run"]);
    let output = format!(
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.status.success(),
        "memo route should host-execute without bundled std: {output}"
    );
    assert!(output.contains("ran "), "missing run summary: {output}");
    assert!(output.contains("capability_mode=memo"), "{output}");
    assert!(output.contains("bundled_std=0/1"), "{output}");

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_test_executes_memo_example_route_without_std() {
    let temp_root = unique_temp_root("test_memo_route_without_std");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var tests = graph.add_test({\n",
            "        name = \"demo-tests\",\n",
            "        root = \"src/main.fol\",\n",
            "        fol_model = \"memo\",\n",
            "    });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        concat!(
            "fun[] main(): int / str = {\n",
            "    var text: str = \"memo\";\n",
            "    var size: int = .len(text);\n",
            "    when(false) {\n",
            "        case(true) { report \"memo-failure\"; }\n",
            "        * { return 0; }\n",
            "    }\n",
            "};\n",
        ),
    )
    .expect("should write source");

    let run = run_fol_in_dir(&root, &["code", "test"]);
    let output = format!(
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.status.success(),
        "memo test route should host-execute without bundled std: {output}"
    );
    assert!(output.contains("tested "), "missing test summary: {output}");
    assert!(output.contains("capability_mode=memo"), "{output}");
    assert!(output.contains("bundled_std=0/1"), "{output}");

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_run_rejects_ambiguous_models_with_resolved_models() {
    let temp_root = unique_temp_root("run_mixed_route_ambiguous");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var blink = graph.add_exe({ name = \"blink\", root = \"src/blink.fol\", fol_model = \"core\" });\n",
            "    var heap = graph.add_exe({ name = \"heap\", root = \"src/heap.fol\", fol_model = \"memo\" });\n",
            "    graph.install(blink);\n",
            "    graph.install(heap);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/blink.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write core source");
    std::fs::write(
        root.join("src/heap.fol"),
        "fun[] main(): int = {\n    var shown: str = \"ok\";\n    return 0;\n};\n",
    )
    .expect("should write memo source");

    let run = run_fol_in_dir(&root, &["code", "run"]);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        !run.status.success(),
        "ambiguous route should require an explicit selection"
    );
    assert!(stderr.contains("requires an explicit named step"));
    assert!(stderr.contains("resolved model(s): core, memo"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_run_executes_explicit_core_run_step_without_std() {
    let temp_root = unique_temp_root("run_explicit_core_step_without_std");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var blink = graph.add_exe({ name = \"blink\", root = \"src/blink.fol\", fol_model = \"core\" });\n",
            "    graph.add_run(blink);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/blink.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write core source");

    let run = run_fol_in_dir(&root, &["code", "run", "--step", "run"]);
    let output = format!(
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.status.success(),
        "explicit core run step should execute without bundled std: {output}"
    );
    assert!(output.contains("ran "), "missing run summary: {output}");
    assert!(output.contains("capability_mode=core"), "{output}");
    assert!(output.contains("bundled_std=0/1"), "{output}");

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_run_reports_a_missing_entry_step_directly() {
    let temp_root = unique_temp_root("run_missing_entry_step");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    graph.step(\"docs\", \"Generate docs\");\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] helper(): int = {\n    return 0;\n};\n",
    )
    .expect("should write source");

    let run = run_fol_in_dir(&root, &["code", "run"]);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        !run.status.success(),
        "missing entry route should be rejected"
    );
    assert!(stderr.contains("workspace build execution does not define step 'run'"));
    assert!(stderr.contains("known steps:"));
    assert!(stderr.contains("docs"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_examples_emit_runtime_imports_in_generated_package_sources() {
    let cases = [
        ("examples/core_blink_shape", "use fol_runtime::core as rt;"),
        ("examples/core_dfr", "use fol_runtime::core as rt;"),
        ("examples/memo_collections", "use fol_runtime::memo as rt;"),
        ("examples/memo_defaults", "use fol_runtime::memo as rt;"),
        (
            "examples/build_generated_dirs",
            "use fol_runtime::memo as rt;",
        ),
        ("examples/build_system_lib", "use fol_runtime::memo as rt;"),
        ("examples/build_system_tool", "use fol_runtime::memo as rt;"),
        ("examples/std_cli", "use fol_runtime::std as rt;"),
        ("examples/std_bundled_fmt", "use fol_runtime::std as rt;"),
        ("examples/std_echo_min", "use fol_runtime::std as rt;"),
    ];

    for (path, expected_import) in cases {
        let root = temp_example_root(path);

        let build = run_example_compile(&root, true);
        assert!(
            build.status.success(),
            "example '{path}' should build: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );

        let generated = find_file_by_name(&emitted_crate_root(&build), "root.rs")
            .expect("generated package source should exist");
        let source =
            std::fs::read_to_string(&generated).expect("generated package source should load");

        assert!(
            source.contains(expected_import),
            "example '{path}' package source should emit '{expected_import}' in {:?}:\n{}",
            generated,
            source
        );
    }
}

#[test]
fn test_runtime_contract_examples_keep_imports_clean_across_emitted_rust_trees() {
    let cases = [
        (
            "examples/core_records",
            "use fol_runtime::core as rt;",
            Some("use fol_runtime::memo"),
            Some("use fol_runtime::std"),
        ),
        (
            "examples/memo_collections",
            "use fol_runtime::memo as rt;",
            None,
            Some("use fol_runtime::std"),
        ),
        (
            "examples/std_cli",
            "use fol_runtime::std as rt;",
            None,
            None,
        ),
    ];

    for (path, required, forbid_a, forbid_b) in cases {
        let root = temp_example_root(path);
        let build = run_example_compile(&root, true);
        assert!(
            build.status.success(),
            "example '{path}' should build: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );

        let rust_files = collect_rust_source_files(&emitted_crate_root(&build));
        assert!(
            !rust_files.is_empty(),
            "example '{path}' should emit Rust source files"
        );
        let joined = rust_files
            .iter()
            .map(|file| std::fs::read_to_string(file).expect("rust source should load"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains(required),
            "example '{path}' emitted tree should contain '{required}'"
        );
        if let Some(forbidden) = forbid_a {
            assert!(
                !joined.contains(forbidden),
                "example '{path}' emitted tree should not contain '{forbidden}'"
            );
        }
        if let Some(forbidden) = forbid_b {
            assert!(
                !joined.contains(forbidden),
                "example '{path}' emitted tree should not contain '{forbidden}'"
            );
        }
    }
}

#[test]
fn field_assignment_preserves_expected_integer_width() {
    let root = write_temp_app(
        "field_width",
        concat!(
            "typ Output: rec = { duty: int[32], generation: u16 };\n",
            "pro[] main(): int = {\n",
            "  var[mut] instance: Output = { duty = 17, generation = 1 };\n",
            "  instance.duty = 0;\n",
            "  instance.generation = 65535;\n",
            "  if (instance.duty == 0 and instance.generation == 65535) { return 0; };\n",
            "  return 1;\n",
            "};\n",
        ),
    );
    let check = run_fol_in_dir(&root, &["code", "check"]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let run = run_fol_in_dir(&root, &["code", "run"]);
    assert_eq!(
        run.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn each_over_borrowed_parameter_executes_without_cloning_the_iterable() {
    let root = write_temp_app("borrowed_each", concat!(
        "fun sum(bytes[bor]: vec[int]): int = {\n",
        "  var[mut] total: int = 0;\n",
        "  each (byte in bytes) { total = total + byte; };\n",
        "  return total;\n",
        "};\n",
        "fun[] main(): int = {\n",
        "  var bytes: vec[int] = {1, 2, 3};\n",
        "  var empty: vec[int] = {};\n",
        "  if (sum([bor]bytes) == 6 and sum([bor]empty) == 0 and .len(bytes) == 3) { return 0; };\n",
        "  return 1;\n",
        "};\n",
    ));
    let check = run_fol_in_dir(&root, &["code", "check"]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let run = run_fol_in_dir(&root, &["code", "run"]);
    assert_eq!(
        run.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn same_display_name_packages_compile_to_separate_calls() {
    let root = write_temp_app(
        "same_name_providers",
        concat!(
            "use east: pkg = {\"east\"};\n",
            "use west: pkg = {\"west\"};\n",
            "fun[] main(): int = {\n",
            "  if (east::value() == 7 and west::value() == 11) { return 0; };\n",
            "  return 1;\n",
            "};\n",
        ),
    );
    let build_path = root.join("build.fol");
    let build = std::fs::read_to_string(&build_path).unwrap().replace(
        "    var graph",
        concat!(
            "    build.add_dep({ alias = \"east\", source = \"loc\", target = \"deps/east\" });\n",
            "    build.add_dep({ alias = \"west\", source = \"loc\", target = \"deps/west\" });\n",
            "    var graph",
        ),
    );
    std::fs::write(&build_path, build).unwrap();
    for (alias, value) in [("east", 7), ("west", 11)] {
        let package = root.join("deps").join(alias);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("build.fol"), "pro[] build(): non = { var b = .build(); b.meta({ name = \"provider\", version = \"1.0.0\" }); return; };\n").unwrap();
        std::fs::write(
            package.join("lib.fol"),
            format!("fun[exp] value(): int = {{ return {value}; }};\n"),
        )
        .unwrap();
    }
    let fetch = run_fol_in_dir(&root, &["pack", "fetch", "--offline"]);
    assert!(
        fetch.status.success(),
        "{}",
        String::from_utf8_lossy(&fetch.stderr)
    );
    let run = run_fol_in_dir(&root, &["code", "run", "--locked"]);
    assert_eq!(
        run.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn test_std_logtiny_git_example_builds_against_local_git_remote() {
    let example_root = temp_example_root("examples/std_logtiny_git");
    let remote_root = example_root
        .parent()
        .expect("example temp root should have a parent")
        .join("logtiny-remote");
    create_git_remote_from_logtiny_fixture(&remote_root);
    let selected_revision = git_output(&remote_root, &["rev-parse", "HEAD"]);
    let short_hash = &selected_revision[..12];

    let build_path = example_root.join("build.fol");
    let build_source =
        std::fs::read_to_string(&build_path).expect("git example build file should load");
    std::fs::write(
        &build_path,
        build_source
            .replace(
                "target = \"git+https://github.com/bresilla/logtiny.git\",",
                &format!("target = \"git+file://{}\",", remote_root.display()),
            )
            .replace("version = \"tag:v0.1.3\",", "version = \"tag:v0.1.0\",")
            .replace(
                "hash = \"b242d319644a\",",
                &format!("hash = \"{short_hash}\","),
            ),
    )
    .expect("git example build file should rewrite");

    let fetch = run_fol_in_dir(&example_root, &["pack", "fetch"]);
    assert!(
        fetch.status.success(),
        "git dependency example should fetch: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&fetch.stdout),
        String::from_utf8_lossy(&fetch.stderr)
    );

    let build = run_fol_in_dir(&example_root, &["code", "build", "--keep-build-dir"]);
    assert!(
        build.status.success(),
        "git dependency example should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let build_stdout = String::from_utf8_lossy(&build.stdout);
    let binary = build_stdout
        .lines()
        .find_map(|line| {
            let plain = strip_ansi(line);
            if let Some(after) = plain.split("binary").nth(1) {
                after.split_whitespace().next().map(str::to_string)
            } else {
                None
            }
        })
        .expect("git dependency example build should report a binary path")
        .trim()
        .to_string();
    let run = std::process::Command::new(&binary)
        .output()
        .expect("git dependency example binary should execute");
    assert!(
        run.status.success(),
        "git dependency example should run: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

/// With FOL_HOME set, a git dependency is cloned and checked out once into the
/// shared `$FOL_HOME/pkg`, keyed by repository and revision, and every project
/// that fetches it gets only its own copy under its alias.
#[test]
fn test_fetches_share_one_download_through_fol_home() {
    let home = unique_temp_root("shared_fetch_home");
    let remote_root = unique_temp_root("shared_fetch_remote").join("logtiny-remote");
    create_git_remote_from_logtiny_fixture(&remote_root);
    let selected_revision = git_output(&remote_root, &["rev-parse", "HEAD"]);
    let short_hash = &selected_revision[..12];

    let in_home = |dir: &std::path::Path, args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(args)
            .env("FOL_HOME", &home)
            .current_dir(dir)
            .output()
            .expect("folc should run")
    };
    let mut projects = Vec::new();
    for _ in 0..2 {
        let example_root = temp_example_root("examples/std_logtiny_git");
        let build_path = example_root.join("build.fol");
        let build_source =
            std::fs::read_to_string(&build_path).expect("git example build file should load");
        std::fs::write(
            &build_path,
            build_source
                .replace(
                    "target = \"git+https://github.com/bresilla/logtiny.git\",",
                    &format!("target = \"git+file://{}\",", remote_root.display()),
                )
                .replace("version = \"tag:v0.1.3\",", "version = \"tag:v0.1.0\",")
                .replace(
                    "hash = \"b242d319644a\",",
                    &format!("hash = \"{short_hash}\","),
                ),
        )
        .expect("git example build file should rewrite");

        let fetch = in_home(&example_root, &["pack", "fetch"]);
        assert!(
            fetch.status.success(),
            "the fetch should succeed: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&fetch.stdout),
            String::from_utf8_lossy(&fetch.stderr)
        );
        projects.push(example_root);
    }

    let revisions = walk_dirs(&home.join("pkg/git"))
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("rev_"))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        revisions.len(),
        1,
        "both projects should share one checked-out revision: {revisions:?}"
    );
    assert!(revisions[0].join("build.fol").is_file());
    assert!(
        walk_dirs(&home.join("pkg/cache/git"))
            .iter()
            .any(|path| path.to_string_lossy().ends_with("logtiny-remote.git")),
        "the repository should be cloned once into the shared cache"
    );

    for project in &projects {
        assert!(
            project.join(".fol/pkg/logtiny/build.fol").is_file(),
            "the project keeps its own copy under its alias"
        );
        assert!(!project.join(".fol/pkg/git").exists());
        assert!(!project.join(".fol/cache/git").exists());
        let build = in_home(project, &["code", "build"]);
        assert!(
            build.status.success(),
            "a project fetched through the shared store should build: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
    }
}

fn walk_dirs(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.push(path.clone());
                pending.push(path);
            }
        }
    }
    found
}

#[test]
fn test_std_logtiny_git_example_supports_branch_tag_commit_and_hash_fields() {
    let remote_root = unique_temp_root("logtiny_selector_remote");
    create_git_remote_from_logtiny_fixture(&remote_root);
    let selected_revision = git_output(&remote_root, &["rev-parse", "HEAD"]);
    let short_hash = &selected_revision[..12];
    let remote_locator = format!("git+file://{}", remote_root.display());
    let cases = [
        (
            format!("target = \"{remote_locator}\","),
            "version = \"branch:main\",".to_string(),
            None,
        ),
        (
            format!("target = \"{remote_locator}\","),
            "version = \"tag:v0.1.0\",".to_string(),
            None,
        ),
        (
            format!("target = \"{remote_locator}\","),
            format!("version = \"commit:{selected_revision}\","),
            None,
        ),
        (
            format!("target = \"{remote_locator}\","),
            "version = \"branch:main\",".to_string(),
            Some(format!("hash = \"{short_hash}\",")),
        ),
    ];

    for (target_line, version_line, hash_line) in cases {
        let example_root = temp_example_root("examples/std_logtiny_git");
        let build_path = example_root.join("build.fol");
        let build_source =
            std::fs::read_to_string(&build_path).expect("git example build file should load");
        let build_source = build_source
            .replace(
                "target = \"git+https://github.com/bresilla/logtiny.git\",",
                &target_line,
            )
            .replace("version = \"tag:v0.1.3\",", &version_line);
        let build_source = match hash_line {
            Some(hash_line) => build_source.replace("hash = \"b242d319644a\",", &hash_line),
            None => build_source.replace("        hash = \"b242d319644a\",\n", ""),
        };
        std::fs::write(&build_path, build_source).expect("git example build file should rewrite");

        let fetch = run_fol_in_dir(&example_root, &["pack", "fetch"]);
        assert!(
            fetch.status.success(),
            "git selector example should fetch for '{target_line} {version_line}': stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&fetch.stdout),
            String::from_utf8_lossy(&fetch.stderr)
        );

        let build = run_fol_in_dir(&example_root, &["code", "build"]);
        assert!(
            build.status.success(),
            "git selector example should build for '{target_line} {version_line}': stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
    }
}

#[test]
fn test_mixed_model_example_keeps_graph_models_and_effective_std_emission() {
    let root = temp_example_root("examples/mixed_models_workspace");

    let build_path = root.join("build.fol");
    let source =
        std::fs::read_to_string(&build_path).expect("mixed example should keep a build.fol");
    let request = BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = evaluate_build_source(&request, &build_path, &source)
        .expect("mixed example should evaluate")
        .expect("mixed example should produce a graph");
    let artifacts = &evaluated.evaluated.artifacts;
    assert!(artifacts.iter().any(|a| {
        a.name == "corelib"
            && a.fol_model == fol_package::build_artifact::BuildArtifactFolModel::Core
    }));
    assert!(artifacts.iter().any(|a| {
        a.name == "memolib"
            && a.fol_model == fol_package::build_artifact::BuildArtifactFolModel::Memo
    }));
    assert!(artifacts.iter().any(|a| {
        a.name == "tool" && a.fol_model == fol_package::build_artifact::BuildArtifactFolModel::Memo
    }));

    let build = run_fol_with_store_in_dir(
        &root,
        &repo_root().join("lang/library"),
        &["code", "build", "--keep-build-dir"],
    );
    assert!(
        build.status.success(),
        "mixed-model example should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let generated = find_file_by_name(&root.join(".fol/build"), "main.rs")
        .expect("mixed example should emit main.rs");
    let emitted = std::fs::read_to_string(&generated).expect("generated main should load");
    assert!(emitted.contains("use fol_runtime::std as rt;"));
}

#[test]
fn test_work_info_surfaces_model_distribution_for_mixed_model_example() {
    let root = temp_example_root("examples/mixed_models_workspace");
    let info =
        run_fol_with_store_in_dir(&root, &repo_root().join("lang/library"), &["work", "info"]);
    let stdout = String::from_utf8_lossy(&info.stdout);
    assert!(
        info.status.success(),
        "work info should succeed for mixed-model example: stdout=\n{}\nstderr=\n{}",
        stdout,
        String::from_utf8_lossy(&info.stderr)
    );
    assert!(stdout.contains("artifact_models=core=1,memo=2"));
    assert!(stdout.contains("bundled_std_members=1/1"));
}

#[test]
fn test_docs_reference_real_example_packages() {
    let runtime_docs =
        std::fs::read_to_string(repo_root().join("book/src/055_build/800_runtime_models.md"))
            .expect("runtime model docs should exist");
    let build_docs = std::fs::read_to_string(repo_root().join("book/src/055_build/_index.md"))
        .expect("build docs index should exist");
    let runtime_examples = [
        "examples/core_run_min",
        "examples/core_blink_shape",
        "examples/core_dfr",
        "examples/core_records",
        "examples/core_surface_showcase",
        "examples/memo_run_min",
        "examples/memo_defaults",
        "examples/memo_containers",
        "examples/memo_collections",
        "examples/memo_surface_showcase",
        "examples/std_bundled_fmt",
        "examples/std_bundled_io",
        "examples/std_explicit_pkg",
        "examples/std_alias_pkg",
        "examples/std_cli",
        "examples/std_echo_min",
        "examples/std_logtiny_git",
        "examples/std_named_calls",
        "examples/std_substrate_echo",
        "examples/std_surface_showcase",
        "examples/std_terminal_hooks",
        "examples/mixed_models_workspace",
    ];
    let build_examples = [
        "examples/build_dep_exports",
        "examples/build_dep_modes",
        "examples/build_described_steps",
        "examples/build_generated_dirs",
        "examples/build_system_lib",
        "examples/build_system_tool",
        "examples/build_source_paths",
        "examples/build_dep_handles",
        "examples/build_output_handles",
        "examples/build_install_prefix",
    ];

    for example in runtime_examples.iter().chain(build_examples.iter()) {
        assert!(
            repo_root().join(example).exists(),
            "documented example path should exist: {example}"
        );
    }

    for example in runtime_examples {
        assert!(
            runtime_docs.contains(example),
            "runtime docs should mention {example}"
        );
    }
    let actual_runtime_examples = std::fs::read_dir(repo_root().join("examples"))
        .expect("examples root should exist")
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = path.file_name()?.to_str()?;
            let is_runtime_model_example = name.starts_with("core_")
                || name.starts_with("memo_")
                || name.starts_with("std_")
                || name == "mixed_models_workspace";
            is_runtime_model_example.then(|| format!("examples/{name}"))
        })
        .collect::<std::collections::BTreeSet<_>>();
    let documented_runtime_examples = runtime_examples
        .iter()
        .map(|example| (*example).to_string())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        actual_runtime_examples, documented_runtime_examples,
        "runtime model docs should track the full current set of runtime-model example packages"
    );
    for example in build_examples {
        assert!(
            build_docs.contains(example),
            "build docs should mention {example}"
        );
    }
}

#[test]
fn test_book_summary_includes_the_build_direction_page() {
    let summary = std::fs::read_to_string(repo_root().join("book/src/SUMMARY.md"))
        .expect("book summary should exist");

    assert!(
        summary.contains("./055_build/900_direction.md"),
        "book summary should include the build direction page"
    );
}

#[test]
fn test_book_documents_the_toolchain_manager_up_front() {
    let summary = std::fs::read_to_string(repo_root().join("book/src/SUMMARY.md"))
        .expect("book summary should exist");
    let position = summary
        .find("./025_toolchain/_index.md")
        .expect("book summary should include the toolchain chapter");
    assert!(
        position
            < summary
                .find("./000_overview/_index.md")
                .unwrap_or(usize::MAX),
        "the toolchain chapter should sit at the top of the book, before the overview"
    );

    let chapter = std::fs::read_to_string(repo_root().join("book/src/025_toolchain/_index.md"))
        .expect("toolchain chapter should exist");
    for claim in [
        "FOL_HOME",
        ".fol/toolchain",
        "//fol",
        "fol self install",
        "fol-compiler-and-lib-v",
        "runtime/",
    ] {
        assert!(
            chapter.contains(claim),
            "toolchain chapter should document {claim}"
        );
    }

    let readme =
        std::fs::read_to_string(repo_root().join("README.md")).expect("README should exist");
    for claim in [
        "FOL_HOME",
        "//fol 0.2.1",
        "fol self install",
        "fol-compiler-and-lib-v",
    ] {
        assert!(
            readme.contains(claim),
            "README should document the toolchain flow, missing: {claim}"
        );
    }
}

#[test]
fn test_v2_current_subset_inventory_stays_honest() {
    let generics_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/400_v2_generics_m1.md"))
            .expect("generic milestone note should load");
    let standards_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/500_v2_standards_m2.md"))
            .expect("standards milestone note should load");

    assert!(generics_note.contains("examples/generic_routine_m1"));
    assert!(generics_note.contains("examples/generic_routine_pair_m1"));
    assert!(generics_note.contains("examples/generic_routine_cross_file_m1"));
    assert!(generics_note.contains("examples/generic_type_semantic_m1m2"));
    assert!(generics_note.contains("examples/fail_generic_misuse_m1"));
    assert!(generics_note.contains("examples/fail_generic_cross_file_m1"));
    assert!(generics_note.contains("examples/fail_generic_standard_constraint_m1m2"));
    assert!(generics_note.contains("examples/generic_type_exec_m1m2"));
    assert!(generics_note.contains("examples/generic_standard_constraint_m1m2"));
    assert!(generics_note.contains("generic routine lowering now succeeds"));
    assert!(generics_note.contains("backend execution now works for the shipped positive"));
    assert!(generics_note.contains("receiver-qualified generic routines"));
    assert!(generics_note.contains("imported and cross-file generic routine calls"));

    assert!(standards_note.contains("examples/standards_protocol_m2"));
    assert!(standards_note.contains("examples/standards_protocol_pair_m2"));
    assert!(standards_note.contains("examples/standards_protocol_multi_m2"));
    assert!(standards_note.contains("examples/fail_standard_blueprint_m2"));
    assert!(standards_note.contains("examples/fail_standard_as_type_m2"));
    assert!(standards_note.contains("examples/fail_standard_missing_routine_m2"));
    assert!(standards_note.contains("examples/fail_standard_signature_m2"));
    assert!(standards_note.contains("examples/fail_standard_import_ambiguity_m2"));
    assert!(standards_note
        .contains("lowering now preserves protocol-standard and conformance metadata"));
    assert!(standards_note.contains("ordinary receiver-qualified routine emission"));
    assert!(standards_note.contains("not through a second"));
    assert!(standards_note.contains("multi-standard conformance on one type"));
    assert!(standards_note.contains("imported-standard conformance truth"));
}

#[test]
fn test_v2_full_contract_note_exists_and_freezes_the_target_scope() {
    let contract =
        std::fs::read_to_string(repo_root().join("book/src/990_records/100_v2_full_contract.md"))
            .expect("full V2 contract note should load");

    assert!(contract.contains("executable generic routines"));
    assert!(contract.contains("generic types"));
    assert!(contract.contains("executable protocol standards"));
    assert!(contract.contains("standards-as-constraints"));
    assert!(contract.contains("blueprint standards"));
    assert!(contract.contains("extended standards"));
    assert!(contract.contains("broad dispatch driven by standards"));
}

#[test]
fn test_v2_runtime_strategy_note_freezes_monomorphization() {
    let strategy = std::fs::read_to_string(
        repo_root().join("book/src/990_records/200_v2_runtime_strategy.md"),
    )
    .expect("V2 runtime strategy note should load");

    assert!(strategy.contains("monomorphization for executable generic routines"));
    assert!(strategy.contains("monomorphization for generic type instantiations"));
    assert!(strategy.contains("no dictionary passing for the current `V2` target"));
    assert!(strategy.contains("`fol-runtime` remains a runtime support crate"));
}

#[test]
fn test_runtime_crate_docs_align_with_the_v2_monomorphization_boundary() {
    let runtime_docs =
        std::fs::read_to_string(repo_root().join("lang/execution/fol-runtime/src/lib.rs"))
            .expect("runtime crate docs should load");
    let strategy = std::fs::read_to_string(
        repo_root().join("book/src/990_records/200_v2_runtime_strategy.md"),
    )
    .expect("V2 runtime strategy note should load");

    assert!(runtime_docs.contains("a runtime-owned generic reification model"));
    assert!(runtime_docs.contains("object-style standards/dispatch machinery"));
    assert!(runtime_docs
        .contains("The shipped `V2` generic-routine, generic-type, and procedural-standard"));
    assert!(runtime_docs.contains("subset executes through the current backend strategy"));
    assert!(runtime_docs.contains("does not define a second"));
    assert!(runtime_docs.contains("witness/dictionary system"));
    assert!(strategy.contains("`fol-runtime` remains a runtime support crate"));
}

#[test]
fn test_v2_standards_docs_keep_execution_semantics_procedural() {
    let standards_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/500_v2_standards_m2.md"))
            .expect("standards milestone note should load");
    let standards_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/400_standards.md"))
            .expect("standards book chapter should load");

    assert!(standards_note.contains("ordinary receiver-qualified routine emission"));
    assert!(standards_note
        .contains("docs must not imply that lowered protocol metadata creates a runtime witness"));
    assert!(standards_book
        .contains("ordinary receiver-qualified routine calls, not through a runtime object model"));
}

#[test]
fn test_v2_standards_execution_stays_free_of_runtime_dispatch_artifacts() {
    let strategy = std::fs::read_to_string(
        repo_root().join("book/src/990_records/200_v2_runtime_strategy.md"),
    )
    .expect("V2 runtime strategy note should load");

    for example in [
        "examples/standards_protocol_m2",
        "examples/generic_standard_constraint_m1m2",
    ] {
        let root = temp_example_root(example);
        let build = run_example_compile(&root, true);
        assert!(
            build.status.success(),
            "standards execution example '{example}' should build cleanly: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let generated = find_file_by_name(&emitted_crate_root(&build), "main.rs")
            .expect("generated backend source should exist");
        let source =
            std::fs::read_to_string(&generated).expect("generated backend source should load");
        for forbidden in ["dyn ", "vtable", "witness", "dictionary"] {
            assert!(
                !source.contains(forbidden),
                "standards example '{example}' should stay procedural without '{forbidden}' in {:?}:\n{}",
                generated,
                source
            );
        }
    }

    assert!(strategy.contains("ordinary emitted receiver-qualified"));
}

#[test]
fn test_editor_docs_track_the_current_shipped_v2_subset() {
    let editor_sync =
        std::fs::read_to_string(repo_root().join("book/src/050_tooling/700_editor_sync.md"))
            .expect("editor sync note should load");
    let lsp_book = std::fs::read_to_string(repo_root().join("book/src/050_tooling/500_lsp.md"))
        .expect("LSP book chapter should load");

    assert!(editor_sync.contains("generic-type"));
    assert!(editor_sync.contains("constrained-generic"));
    assert!(lsp_book.contains("generic-type"));
    assert!(lsp_book.contains("constrained-generic"));
    assert!(lsp_book.contains("- generic types"));
    assert!(lsp_book.contains("- constrained generics"));
    for example in [
        "examples/generic_type_exec_m1m2",
        "examples/generic_standard_constraint_m1m2",
        "examples/standards_protocol_m2",
    ] {
        assert!(
            editor_sync.contains(example),
            "editor sync docs should name the tested positive V2 example '{example}'"
        );
        assert!(
            lsp_book.contains(example),
            "LSP docs should name the tested positive V2 example '{example}'"
        );
    }
}

#[test]
fn test_v2_generic_type_contract_is_frozen_in_docs_and_book() {
    let contract =
        std::fs::read_to_string(repo_root().join("book/src/990_records/100_v2_full_contract.md"))
            .expect("full V2 contract note should load");
    let generics_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/500_generics.md"))
            .expect("generics book chapter should load");

    assert!(contract.contains("Full `V2` includes generic types."));
    assert!(contract.contains("typ Box(T: item): rec = { ... };"));
    assert!(contract.contains("generic records and generic aliases are part of the target"));
    assert!(generics_book
        .contains("Full `V2` now includes generic type declarations and explicit instantiation."));
    assert!(generics_book.contains("typ Box(T: item): rec = {"));
    assert!(generics_book.contains("typ Pair(T: left, U: right): map[T, U];"));
}

#[test]
fn test_v2_constraint_surface_is_frozen_as_standards_only() {
    let contract =
        std::fs::read_to_string(repo_root().join("book/src/990_records/100_v2_full_contract.md"))
            .expect("full V2 contract note should load");
    let generics_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/500_generics.md"))
            .expect("generics book chapter should load");

    assert!(contract.contains("Full `V2` includes standards-as-constraints."));
    assert!(contract.contains("protocol standards are the only constraint surface"));
    assert!(contract.contains("dispatch or inference driven by constraints"));
    assert!(generics_book.contains(
        "Full `V2` includes standards-as-constraints, but not broad dispatch semantics."
    ));
    assert!(generics_book.contains("protocol standards are the only generic-constraint surface"));
}

#[test]
fn test_standards_book_keeps_standards_as_constraints_in_current_v2_contract() {
    let standards_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/400_standards.md"))
            .expect("standards book chapter should load");

    assert!(!standards_book.contains("- generic constraints using standards"));
    assert!(standards_book.contains("standards-as-constraints through protocol standards"));
    assert!(standards_book.contains("procedural constrained-generic call binding"));
    assert!(standards_book.contains("static conformance checking for those constraints"));
}

#[test]
fn test_v2_contract_ships_blueprint_standards() {
    let contract =
        std::fs::read_to_string(repo_root().join("book/src/990_records/100_v2_full_contract.md"))
            .expect("full V2 contract note should load");
    let standards_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/400_standards.md"))
            .expect("standards book chapter should load");

    assert!(contract.contains("Blueprint standards are part of the shipped full `V2` contract"));
    assert!(contract.contains("examples/standards_blueprint_m2"));
    assert!(standards_book.contains("blueprint standards (`std X: blu`) as static field contracts"));
}

#[test]
fn test_v2_contract_ships_extended_standards() {
    let contract =
        std::fs::read_to_string(repo_root().join("book/src/990_records/100_v2_full_contract.md"))
            .expect("full V2 contract note should load");
    let standards_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/400_standards.md"))
            .expect("standards book chapter should load");

    assert!(contract.contains("Extended standards are part of the shipped full `V2` contract"));
    assert!(contract.contains("examples/standards_extended_m2"));
    assert!(standards_book
        .contains("extended standards (`std X: ext`) combining required routines and fields"));
}

#[test]
fn test_tree_sitter_suite_tracks_all_shipped_v2_example_roots() {
    let tree_sitter_tests =
        std::fs::read_to_string(repo_root().join("lang/tooling/fol-editor/src/tree_sitter.rs"))
            .expect("tree-sitter test module should exist");

    for relative_path in [
        "examples/generic_routine_m1/src/main.fol",
        "examples/generic_routine_pair_m1/src/main.fol",
        "examples/generic_routine_cross_file_m1/src/main.fol",
        "examples/generic_routine_cross_file_m1/src/shared.fol",
        "examples/generic_turbofish_m1/src/main.fol",
        "examples/generic_type_constrained_m1m2/src/main.fol",
        "examples/generic_error_m1m2/src/main.fol",
        "examples/standards_protocol_m2/src/main.fol",
        "examples/standards_protocol_pair_m2/src/main.fol",
        "examples/standards_protocol_multi_m2/src/main.fol",
        "examples/standards_protocol_multi_m2/src/contracts.fol",
        "examples/standards_protocol_multi_m2/src/rect.fol",
        "examples/standards_default_body_m2/src/main.fol",
        "examples/standards_blueprint_m2/src/main.fol",
        "examples/standards_extended_m2/src/main.fol",
        "examples/standards_generic_m2/src/main.fol",
        "examples/generic_type_semantic_m1m2/src/main.fol",
        "examples/fail_generic_misuse_m1/src/main.fol",
        "examples/fail_generic_standard_constraint_m1m2/src/main.fol",
        "examples/fail_standard_blueprint_m2/src/main.fol",
        "examples/fail_standard_as_type_m2/src/main.fol",
        "examples/fail_standard_missing_routine_m2/src/main.fol",
        "examples/fail_standard_signature_m2/src/main.fol",
        "examples/fail_standard_import_ambiguity_m2/src/main.fol",
        "examples/mem_linked_list_m1/src/main.fol",
        "examples/mem_tree_m1/src/main.fol",
        "examples/mem_move_stack_vs_heap_m1/src/main.fol",
        "examples/fail_mem_use_after_move_m1/src/main.fol",
        "examples/fail_mem_recursive_value_m1/src/main.fol",
        "examples/fail_mem_heap_in_core_m1/src/main.fol",
    ] {
        assert!(
            tree_sitter_tests.contains(relative_path),
            "tree-sitter tests should keep shipped V2 example query coverage for '{}'",
            relative_path
        );
    }
}

#[test]
fn test_v2_contract_keeps_broader_dispatch_out_of_scope() {
    let contract =
        std::fs::read_to_string(repo_root().join("book/src/990_records/100_v2_full_contract.md"))
            .expect("full V2 contract note should load");
    let standards_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/400_standards.md"))
            .expect("standards book chapter should load");

    assert!(contract.contains(
        "Broader dispatch and inference semantics are not part of the full `V2` target."
    ));
    assert!(contract.contains("full `V2` does not include standards-driven dispatch"));
    assert!(standards_book.contains("broader dispatch and inference semantics stay"));
}

#[test]
fn test_v2_milestone_notes_scope_themselves_against_the_full_contract() {
    let generics_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/400_v2_generics_m1.md"))
            .expect("generic milestone note should load");
    let standards_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/500_v2_standards_m2.md"))
            .expect("standards milestone note should load");

    // These notes record shipped surface; they must not narrate history.
    for note in [&generics_note, &standards_note] {
        assert!(note.contains("Scope:"));
        assert!(note.contains("the examples that pin it"));
        assert!(note.contains("(./100_v2_full_contract.md)"));
        assert!(!note.contains("Historical transition note"));
    }
}

#[test]
fn test_v2_surface_freeze_is_now_explicit_across_plan_docs_and_book() {
    let contract =
        std::fs::read_to_string(repo_root().join("book/src/990_records/100_v2_full_contract.md"))
            .expect("full V2 contract note should load");
    let generics_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/500_generics.md"))
            .expect("generics book chapter should load");
    let standards_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/400_standards.md"))
            .expect("standards book chapter should load");
    let generics_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/400_v2_generics_m1.md"))
            .expect("generic milestone note should load");
    let standards_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/500_v2_standards_m2.md"))
            .expect("standards milestone note should load");

    assert!(contract.contains("Current full `V2` target:"));
    assert!(contract.contains("Still out of scope for this `V2` target:"));
    assert!(generics_book.contains("Full `V2` now includes generic type declarations"));
    assert!(standards_book.contains("For the current full `V2` target"));
    assert!(generics_note.contains("Scope:"));
    assert!(standards_note.contains("Scope:"));
}

#[test]
fn test_v2_m1_example_matrix_stays_honest() {
    let actual_examples = [
        "examples/generic_routine_m1",
        "examples/generic_routine_pair_m1",
        "examples/generic_routine_cross_file_m1",
        "examples/generic_type_exec_m1m2",
        "examples/generic_standard_constraint_m1m2",
        "examples/generic_type_semantic_m1m2",
        "examples/fail_generic_misuse_m1",
        "examples/fail_generic_cross_file_m1",
        "examples/fail_generic_standard_constraint_m1m2",
    ]
    .into_iter()
    .map(|path| path.to_string())
    .collect::<std::collections::BTreeSet<_>>();
    let docs =
        std::fs::read_to_string(repo_root().join("book/src/990_records/400_v2_generics_m1.md"))
            .expect("generic milestone note should load");

    for example in &actual_examples {
        assert!(
            repo_root().join(example).is_dir(),
            "generic example should exist: {example}"
        );
        assert!(
            docs.contains(example),
            "generic docs should mention {example}"
        );
    }
}

#[test]
fn test_v2_m2_example_matrix_stays_honest() {
    let actual_examples = [
        "examples/standards_protocol_m2",
        "examples/standards_protocol_pair_m2",
        "examples/standards_protocol_multi_m2",
        "examples/fail_standard_blueprint_m2",
        "examples/fail_standard_as_type_m2",
        "examples/fail_standard_missing_routine_m2",
        "examples/fail_standard_signature_m2",
        "examples/fail_standard_import_ambiguity_m2",
    ]
    .into_iter()
    .map(|path| path.to_string())
    .collect::<std::collections::BTreeSet<_>>();
    let docs =
        std::fs::read_to_string(repo_root().join("book/src/990_records/500_v2_standards_m2.md"))
            .expect("standards milestone note should load");

    for example in &actual_examples {
        assert!(
            repo_root().join(example).is_dir(),
            "standards example should exist: {example}"
        );
        assert!(
            docs.contains(example),
            "standards docs should mention {example}"
        );
    }
}

#[test]
fn test_v2_example_inventory_by_naming_convention_stays_visible() {
    let examples_root = repo_root().join("examples");
    let actual_generics = std::fs::read_dir(&examples_root)
        .expect("examples directory should load")
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            ((name.starts_with("generic_") && (name.ends_with("_m1") || name.ends_with("_m1m2")))
                || (name.starts_with("fail_generic_")
                    && (name.ends_with("_m1") || name.ends_with("_m1m2"))))
            .then(|| format!("examples/{name}"))
        })
        .collect::<std::collections::BTreeSet<_>>();
    let actual_standards = std::fs::read_dir(&examples_root)
        .expect("examples directory should load")
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            ((name.starts_with("standards_") || name.starts_with("fail_standard_"))
                && name.ends_with("_m2"))
            .then(|| format!("examples/{name}"))
        })
        .collect::<std::collections::BTreeSet<_>>();

    let documented_generics = [
        "examples/generic_error_m1m2",
        "examples/generic_receiver_m1",
        "examples/generic_receiver_cross_file_m1",
        "examples/generic_receiver_overload_m1m2",
        "examples/generic_routine_m1",
        "examples/generic_routine_pair_m1",
        "examples/generic_routine_cross_file_m1",
        "examples/generic_turbofish_m1",
        "examples/generic_type_constrained_m1m2",
        "examples/generic_type_exec_m1m2",
        "examples/generic_standard_constraint_m1m2",
        "examples/generic_standard_constraint_generic_m1m2",
        "examples/generic_standard_conform_m1m2",
        "examples/generic_type_semantic_m1m2",
        "examples/fail_generic_misuse_m1",
        "examples/fail_generic_cross_file_m1",
        "examples/fail_generic_receiver_m1",
        "examples/fail_generic_recursive_m1m2",
        "examples/fail_generic_standard_constraint_m1m2",
    ]
    .into_iter()
    .map(|path| path.to_string())
    .collect::<std::collections::BTreeSet<_>>();
    let documented_standards = [
        "examples/standards_blueprint_m2",
        "examples/standards_default_body_m2",
        "examples/standards_extended_m2",
        "examples/standards_generic_m2",
        "examples/standards_protocol_m2",
        "examples/standards_protocol_pair_m2",
        "examples/standards_protocol_multi_m2",
        "examples/fail_standard_blueprint_m2",
        "examples/fail_standard_as_type_m2",
        "examples/fail_standard_missing_routine_m2",
        "examples/fail_standard_signature_m2",
        "examples/fail_standard_import_ambiguity_m2",
    ]
    .into_iter()
    .map(|path| path.to_string())
    .collect::<std::collections::BTreeSet<_>>();

    assert_eq!(actual_generics, documented_generics);
    assert_eq!(actual_standards, documented_standards);
}

#[test]
fn test_v2_docs_and_book_track_the_current_example_matrix() {
    let generics_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/400_v2_generics_m1.md"))
            .expect("generic milestone note should load");
    let standards_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/500_v2_standards_m2.md"))
            .expect("standards milestone note should load");
    let generics_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/500_generics.md"))
            .expect("generics book chapter should load");
    let standards_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/400_standards.md"))
            .expect("standards book chapter should load");

    for example in [
        "examples/generic_routine_m1",
        "examples/generic_routine_pair_m1",
        "examples/generic_routine_cross_file_m1",
        "examples/generic_type_semantic_m1m2",
        "examples/fail_generic_misuse_m1",
        "examples/fail_generic_cross_file_m1",
        "examples/fail_generic_standard_constraint_m1m2",
    ] {
        assert!(
            generics_note.contains(example),
            "generics milestone note should mention {example}"
        );
        assert!(
            generics_book.contains(example),
            "generics book chapter should mention {example}"
        );
    }

    for example in [
        "examples/standards_protocol_m2",
        "examples/standards_protocol_pair_m2",
        "examples/standards_protocol_multi_m2",
        "examples/fail_standard_blueprint_m2",
        "examples/fail_standard_as_type_m2",
        "examples/fail_standard_missing_routine_m2",
        "examples/fail_standard_signature_m2",
        "examples/fail_standard_import_ambiguity_m2",
    ] {
        assert!(
            standards_note.contains(example),
            "standards milestone note should mention {example}"
        );
        assert!(
            standards_book.contains(example),
            "standards book chapter should mention {example}"
        );
    }
}

#[test]
fn test_v2_generics_docs_retag_generic_type_example_honestly() {
    let generics_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/400_v2_generics_m1.md"))
            .expect("generic milestone note should load");
    let generics_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/500_generics.md"))
            .expect("generics book chapter should load");

    assert!(!generics_note.contains("generic types remain unsupported"));
    assert!(!generics_note.contains("- negative\n  - `examples/generic_type_semantic_m1m2`"));
    assert!(!generics_note.contains("historical example name `examples/fail_generic_type_m1`"));
    assert!(generics_note.contains("- `examples/generic_type_semantic_m1m2`"));
    assert!(!generics_book.contains("historical name retained"));
    assert!(generics_book.contains("examples/generic_type_semantic_m1m2"));
    assert!(generics_book.contains("positive semantic-check"));
}

#[test]
fn test_bundled_std_docs_pin_the_normal_v2_example_execution_path() {
    let bundled_std =
        std::fs::read_to_string(repo_root().join("book/src/625_library/600_bundled_std.md"))
            .expect("bundled std docs should load");

    for example in [
        "examples/generic_type_exec_m1m2",
        "examples/generic_standard_constraint_m1m2",
    ] {
        assert!(
            bundled_std.contains(example),
            "bundled std docs should mention shipped V2 std-consuming example {example}"
        );
    }

    assert!(bundled_std.contains("build.add_dep({"));
    assert!(bundled_std.contains("alias = \"std\""));
    assert!(bundled_std.contains("source = \"internal\""));
    assert!(bundled_std.contains("target = \"standard\""));
    assert!(bundled_std.contains("fol code build"));
    assert!(bundled_std.contains("fol code run"));
    assert!(bundled_std.contains("does not require `--package-store-root` or `--std-root`"));
}

#[test]
fn test_v2_docs_pin_remaining_narrow_boundaries_explicitly() {
    let generics_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/400_v2_generics_m1.md"))
            .expect("generic milestone note should load");
    let generics_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/500_generics.md"))
            .expect("generics book chapter should load");
    let standards_note =
        std::fs::read_to_string(repo_root().join("book/src/990_records/500_v2_standards_m2.md"))
            .expect("standards milestone note should load");
    let standards_book =
        std::fs::read_to_string(repo_root().join("book/src/500_items/400_standards.md"))
            .expect("standards book chapter should load");

    assert!(generics_note.contains("underconstrained generic calls are rejected"));
    assert!(generics_note.contains("generic routines are not first-class routine values"));
    assert!(generics_note.contains("generic error shells remain unsupported"));
    assert!(generics_book.contains(
        "generic error shells remain outside the current shipped Milestone 1 routine subset"
    ));
    assert!(generics_note.contains("recursive value edges remain rejected"));
    assert!(generics_note.contains("V3 owned heap edges such as"));
    assert!(generics_note
        .contains("implementation slice with parser, typecheck, editor, doc, and example updates"));

    assert!(standards_note.contains("required routine-signature surface"));
    assert!(standards_note.contains("generic required routine signatures remain unsupported"));
    assert!(standards_note
        .contains("receiver-qualified required routine signatures remain unsupported"));
    assert!(standards_note.contains("capturing required routine signatures remain unsupported"));
    assert!(standards_book
        .contains("richer requirement forms such as generic, receiver-qualified, and capturing"));
    assert!(standards_note.contains("standards cannot be used as ordinary value types"));
    assert!(standards_note.contains("default standard implementations remain unsupported"));
    assert!(standards_note
        .contains("implementation slice with compiler, backend, editor, doc, and example work"));
}

#[test]
fn test_tooling_docs_keep_workspace_symbols_root_scoped() {
    let lsp = std::fs::read_to_string(repo_root().join("book/src/050_tooling/500_lsp.md"))
        .expect("LSP chapter should load");
    let editor = std::fs::read_to_string(repo_root().join("book/src/050_tooling/300_editor.md"))
        .expect("editor tooling chapter should load");
    let lsp_impl =
        std::fs::read_to_string(repo_root().join("lang/tooling/fol-editor/src/lsp/mod.rs"))
            .expect("LSP implementation should load");

    assert!(lsp.contains(
        "workspace symbols across discovered `.fol` files under the mapped workspace root"
    ));
    assert!(editor.contains(
        "workspace symbols across discovered `.fol` files under the mapped workspace root"
    ));
    assert!(!lsp.contains("workspace symbols for current open workspace members"));
    assert!(!editor.contains("workspace symbols for current open workspace members"));
    assert!(lsp_impl
        .contains("fn collect_fol_files(root: &std::path::Path) -> Vec<std::path::PathBuf>"));
    assert!(lsp_impl.contains("visit(root, &mut files);"));
}

#[test]
fn test_v2_quality_gate_compiler_pipeline_is_tracked_in_repo_contract() {
    let gates =
        std::fs::read_to_string(repo_root().join("book/src/990_records/300_v2_quality_gates.md"))
            .expect("V2 quality gates note should load");

    for required in [
        "## Compiler Pipeline Gate",
        "parser coverage in `test/parser`",
        "resolver coverage in `test/resolver`",
        "typecheck coverage in `test/typecheck`",
        "lowering coverage in `lang/compiler/fol-lower`",
        "backend or emitted-Rust coverage in `test/integration_tests`",
        "compile-and-run app or example coverage in `test/apps` or `test/integration_tests`",
        "test/parser/test_parser_parts/v2_generics_m1.rs",
        "test/resolver/test_resolver_parts/generic_routines.rs",
        "test/typecheck/test_typecheck_generics_m1.rs",
        "test/typecheck/test_typecheck_standards_m2.rs",
        "lang/compiler/fol-lower/src/decls/tests.rs",
        "test/integration_tests/integration_editor_and_build.rs",
        "test/apps/test_apps.rs",
    ] {
        assert!(
            gates.contains(required),
            "compiler gate contract should mention {required}"
        );
    }

    for path in [
        "test/parser/test_parser_parts/v2_generics_m1.rs",
        "test/resolver/test_resolver_parts/generic_routines.rs",
        "test/typecheck/test_typecheck_generics_m1.rs",
        "test/typecheck/test_typecheck_standards_m2.rs",
        "lang/compiler/fol-lower/src/decls/tests.rs",
        "test/integration_tests/integration_editor_and_build.rs",
        "test/apps/test_apps.rs",
    ] {
        assert!(
            repo_root().join(path).is_file(),
            "compiler gate path should exist: {path}"
        );
    }
}

#[test]
fn test_v2_quality_gate_tooling_is_tracked_in_repo_contract() {
    let gates =
        std::fs::read_to_string(repo_root().join("book/src/990_records/300_v2_quality_gates.md"))
            .expect("V2 quality gates note should load");
    let lsp_tests = std::fs::read_to_string(
        repo_root().join("lang/tooling/fol-editor/src/lsp/tests/example_models.rs"),
    )
    .expect("V2 LSP example-model tests should load");
    let tree_sitter_tests =
        std::fs::read_to_string(repo_root().join("lang/tooling/fol-editor/src/tree_sitter.rs"))
            .expect("tree-sitter query tests should load");

    for required in [
        "## Tooling Gate",
        "editor-opened example coverage",
        "hover and definition coverage for new declarations",
        "tree-sitter query coverage for the shipped example matrix",
        "lang/tooling/fol-editor/src/lsp/tests/example_models.rs",
        "lang/tooling/fol-editor/src/tree_sitter.rs",
        "test/integration_tests/integration_editor_and_build.rs",
    ] {
        assert!(
            gates.contains(required),
            "tooling gate contract should mention {required}"
        );
    }

    for path in [
        "lang/tooling/fol-editor/src/lsp/tests/example_models.rs",
        "lang/tooling/fol-editor/src/tree_sitter.rs",
        "test/integration_tests/integration_editor_and_build.rs",
    ] {
        assert!(
            repo_root().join(path).is_file(),
            "tooling gate path should exist: {path}"
        );
    }

    for example in [
        "examples/generic_routine_m1",
        "examples/generic_routine_pair_m1",
        "examples/generic_routine_cross_file_m1",
        "examples/standards_protocol_multi_m2",
    ] {
        assert!(
            lsp_tests.contains(example),
            "tooling gate LSP tests should mention {example}"
        );
    }

    for source in [
        "examples/generic_routine_cross_file_m1/src/main.fol",
        "examples/generic_routine_cross_file_m1/src/shared.fol",
        "examples/standards_protocol_multi_m2/src/main.fol",
        "examples/standards_protocol_multi_m2/src/contracts.fol",
        "examples/standards_protocol_multi_m2/src/rect.fol",
    ] {
        assert!(
            tree_sitter_tests.contains(source),
            "tooling gate tree-sitter tests should mention {source}"
        );
    }
}

#[test]
fn test_v2_quality_gate_contract_is_tracked_in_repo_contract() {
    let gates =
        std::fs::read_to_string(repo_root().join("book/src/990_records/300_v2_quality_gates.md"))
            .expect("V2 quality gates note should load");

    for required in [
        "## Contract Gate",
        "the relevant book chapter updated",
        "docs notes updated or deleted",
        "the example matrix updated",
        "negative examples updated when the semantic boundary changes",
        "(./100_v2_full_contract.md)",
        "(./400_v2_generics_m1.md)",
        "(./500_v2_standards_m2.md)",
        "book/src/500_items/500_generics.md",
        "book/src/500_items/400_standards.md",
        "examples",
        "test/integration_tests/integration_editor_and_build.rs",
    ] {
        assert!(
            gates.contains(required),
            "contract gate contract should mention {required}"
        );
    }

    for path in [
        "book/src/990_records/100_v2_full_contract.md",
        "book/src/990_records/400_v2_generics_m1.md",
        "book/src/990_records/500_v2_standards_m2.md",
        "book/src/500_items/500_generics.md",
        "book/src/500_items/400_standards.md",
        "examples",
        "test/integration_tests/integration_editor_and_build.rs",
    ] {
        assert!(
            repo_root().join(path).exists(),
            "contract gate path should exist: {path}"
        );
    }
}

#[test]
fn test_bundled_std_docs_and_readme_keep_the_shipped_surface_honest() {
    let bundled_std_docs =
        std::fs::read_to_string(repo_root().join("book/src/625_library/600_bundled_std.md"))
            .expect("bundled std docs should exist");
    let bundled_std_readme =
        std::fs::read_to_string(repo_root().join("lang/library/std/README.md"))
            .expect("bundled std readme should exist");

    for path in [
        "lang/library/std/lib.fol",
        "lang/library/std/fmt/root.fol",
        "lang/library/std/io/lib.fol",
        "examples/std_bundled_fmt/build.fol",
        "examples/std_bundled_io/build.fol",
        "examples/std_alias_pkg/build.fol",
        "examples/std_substrate_echo/build.fol",
    ] {
        assert!(
            repo_root().join(path).is_file(),
            "bundled std shipped-surface contract should keep file '{}'",
            path
        );
    }
    // std.os and std.fs now ship real source, so the claim must be backed by it.
    for module in ["lang/library/std/os/lib.fol", "lang/library/std/fs/lib.fol"] {
        assert!(
            repo_root().join(module).is_file(),
            "bundled std claims a module that ships no source: {module}"
        );
    }

    // Every shipped std module directory and canonical example must appear in
    // both documents, while removed or unshipped modules remain absent.
    let mut modules: Vec<String> = std::fs::read_dir(repo_root().join("lang/library/std"))
        .expect("bundled std root should be readable")
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    modules.sort();
    assert!(
        !modules.is_empty(),
        "bundled std should ship module directories"
    );
    for module in &modules {
        let needle = format!("std::{module}");
        assert!(
            bundled_std_docs.contains(&needle),
            "bundled std docs should mention shipped module '{needle}'"
        );
        assert!(
            bundled_std_readme.contains(&needle),
            "bundled std readme should mention shipped module '{needle}'"
        );
    }

    for needle in [
        "fmt/root.fol",
        "examples/std_bundled_fmt",
        "examples/std_bundled_io",
        "examples/std_alias_pkg",
        "examples/std_substrate_echo",
    ] {
        assert!(
            bundled_std_docs.contains(needle),
            "bundled std docs should mention shipped surface item '{needle}'"
        );
        assert!(
            bundled_std_readme.contains(needle),
            "bundled std readme should mention shipped surface item '{needle}'"
        );
    }

    // Removed or unshipped modules may not be advertised.
    for forbidden in [
        "std.memo",
        "std.net",
        "std.http",
        "std.fmt.math",
        "fmt::math::answer",
    ] {
        assert!(
            !bundled_std_docs.contains(forbidden),
            "bundled std docs should not claim unshipped surface '{forbidden}'"
        );
        assert!(
            !bundled_std_readme.contains(forbidden),
            "bundled std readme should not claim unshipped surface '{forbidden}'"
        );
    }
}

#[test]
fn test_active_repo_surface_keeps_runtime_memo_name_and_no_stale_alloc_refs() {
    let tracked_roots = [
        "book",
        "examples",
        "lang/library/std",
        "lang/execution/fol-runtime/src",
        "lang/execution/fol-backend/src",
        "lang/tooling/fol-frontend/src",
        "lang/tooling/fol-editor/src",
        "test/integration_tests",
    ];

    let stale_needles = [
        "fol_runtime::alloc",
        "use fol_runtime::alloc",
        "alloc as rt",
        "runtime_module=fol_runtime::alloc",
        "base_alloc_tier",
        "pub mod alloc;",
        "include_str!(\"alloc.rs\")",
    ];

    let excluded = repo_root().join("test/integration_tests/integration_editor_and_build.rs");
    for root in tracked_roots {
        let path = repo_root().join(root);
        let mut matches = Vec::new();
        collect_text_matches(&path, &excluded, &stale_needles, &mut matches)
            .expect("active repo stale-name scan should read every tracked root");

        assert!(
            matches.is_empty(),
            "active repo surface '{}' should not keep stale alloc runtime refs:\n{}",
            root,
            matches.join("\n")
        );
    }

    let runtime_models =
        std::fs::read_to_string(repo_root().join("book/src/055_build/800_runtime_models.md"))
            .expect("runtime-model docs should exist");
    assert!(
        runtime_models.contains("fol_runtime::memo"),
        "runtime-model docs should name the internal memo seam"
    );
}

#[test]
fn test_standard_dependency_contract_matrix_holds() {
    let temp_root = unique_temp_root("standard_dependency_contract");
    let store_root = temp_root.join("pkg");
    let core_root = temp_root.join("core_app");
    let core_fail_root = temp_root.join("core_fail");
    let memo_root = temp_root.join("memo_app");
    let std_root = temp_root.join("std_app");
    let missing_root = temp_root.join("missing_std_app");

    write_model_app_package(
        &core_root,
        "core_app",
        "core",
        "fun[] main(): int = {\n    return 0;\n};\n",
        false,
    );
    write_model_app_package(
        &core_fail_root,
        "core_fail",
        "core",
        "fun[] main(): int = {\n    var bad: str = \"nope\";\n    return .len(bad);\n};\n",
        false,
    );
    write_model_app_package(
        &memo_root,
        "memo_app",
        "memo",
        "fun[] main(): int = {\n    var value: str = \"memo\";\n    return .len(value);\n};\n",
        false,
    );
    write_model_app_package(
        &std_root,
        "std_app",
        "memo",
        concat!(
            "use std: pkg = {\"std\"};\n",
            "fun[] main(): int = {\n",
            "    return std::fmt::digit_count(21) + 21;\n",
            "};\n",
        ),
        false,
    );
    let std_build =
        std::fs::read_to_string(std_root.join("build.fol")).expect("std build should exist");
    std::fs::write(
        std_root.join("build.fol"),
        std_build.replace(
            "    var graph = build.graph();\n",
            "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n    var graph = build.graph();\n",
        ),
    )
    .expect("std build should add bundled standard dependency");

    write_model_app_package(
        &missing_root,
        "missing_std_app",
        "memo",
        concat!(
            "use std: pkg = {\"std\"};\n",
            "fun[] main(): int = {\n",
            "    return std::fmt::digit_count(1234567);\n",
            "};\n",
        ),
        false,
    );

    let core_build = run_fol_in_dir(&core_root, &["code", "build"]);
    assert!(
        core_build.status.success(),
        "core app should build without std dependency: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&core_build.stdout),
        String::from_utf8_lossy(&core_build.stderr)
    );

    let memo_build = run_fol_in_dir(&memo_root, &["code", "build"]);
    assert!(
        memo_build.status.success(),
        "memo app should build without std dependency: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&memo_build.stdout),
        String::from_utf8_lossy(&memo_build.stderr)
    );

    let core_fail = run_fol_in_dir(&core_fail_root, &["code", "build"]);
    assert!(
        !core_fail.status.success(),
        "core app should reject heap-backed families: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&core_fail.stdout),
        String::from_utf8_lossy(&core_fail.stderr)
    );
    assert!(String::from_utf8_lossy(&core_fail.stderr).contains("fol_model = core"));

    let missing_build = run_fol_with_store_in_dir(&missing_root, &store_root, &["code", "build"]);
    assert!(
        !missing_build.status.success(),
        "pkg std import without declared dependency materialization should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&missing_build.stdout),
        String::from_utf8_lossy(&missing_build.stderr)
    );

    let workspace = fol_frontend::FrontendWorkspace {
        root: fol_frontend::WorkspaceRoot::new(std_root.clone()),
        members: vec![fol_frontend::PackageRoot::new(std_root.clone())],
        std_root_override: None,
        package_store_root_override: Some(store_root.clone()),
        build_root: std_root.join(".fol/build"),
        cache_root: std_root.join(".fol/cache"),
        git_cache_root: std_root.join(".fol/cache/git"),
        install_prefix: std_root.join(".fol/out"),
    };
    fol_frontend::fetch_workspace(&workspace)
        .expect("internal standard dependency should materialize");

    let std_build_output = run_fol_with_store_in_dir(&std_root, &store_root, &["code", "build"]);
    let std_stdout = String::from_utf8_lossy(&std_build_output.stdout);
    assert!(
        std_build_output.status.success(),
        "declared internal standard dependency should unlock pkg std imports: stdout=\n{}\nstderr=\n{}",
        std_stdout,
        String::from_utf8_lossy(&std_build_output.stderr)
    );
    assert!(std_stdout.contains("capability_mode=memo"));
    assert!(std_stdout.contains("bundled_std=1/1"));

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_bundled_std_bootstrap_contract_matrix_stays_coherent() {
    use fol_editor::{
        EditorConfig, EditorDocumentUri, EditorLspServer, JsonRpcId, JsonRpcNotification,
        JsonRpcRequest, LspDidOpenTextDocumentParams, LspSemanticTokens, LspSemanticTokensParams,
        LspTextDocumentIdentifier, LspTextDocumentItem,
    };

    let root = temp_example_root("examples/std_bundled_io");
    let store_root = repo_root().join("lang/library");
    let build = run_fol_with_store_in_dir(
        &root,
        &store_root,
        &[
            "--keep-build-dir",
            root.to_str().expect("example root should be valid UTF-8"),
        ],
    );
    assert!(
        build.status.success(),
        "bundled std contract matrix example should build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let crate_root = emitted_crate_root(&build);
    let generated = find_file_by_name(&crate_root, "main.rs")
        .expect("bundled std contract matrix should emit backend source");
    let source = std::fs::read_to_string(&generated).expect("generated source should load");
    assert!(source.contains("use fol_runtime::std as rt;"));

    let binary = built_binary_path(&build);
    let run = std::process::Command::new(&binary)
        .output()
        .expect("bundled std contract matrix binary should run");
    assert_ran_to_its_own_end(&run, "bundled std contract matrix binary");
    assert!(String::from_utf8_lossy(&run.stdout).contains("std-io"));

    materialize_local_bundled_std_alias(&root);
    let source_path = root.join("src/main.fol");
    let text = std::fs::read_to_string(&source_path).expect("example source should load");
    let uri = EditorDocumentUri::from_file_path(source_path)
        .expect("example uri should build")
        .as_str()
        .to_string();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let diagnostics = server
        .handle_notification(JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(LspDidOpenTextDocumentParams {
                    text_document: LspTextDocumentItem {
                        uri: uri.clone(),
                        language_id: "fol".to_string(),
                        version: 1,
                        text,
                    },
                })
                .unwrap(),
            ),
        })
        .expect("didOpen should succeed");
    assert!(diagnostics
        .iter()
        .all(|published| published.diagnostics.is_empty()));

    let semantic = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(4991),
            method: "textDocument/semanticTokens/full".to_string(),
            params: Some(
                fol_json::to_value(LspSemanticTokensParams {
                    text_document: LspTextDocumentIdentifier { uri },
                })
                .unwrap(),
            ),
        })
        .expect("semantic token request should succeed")
        .expect("semantic token response should exist");
    let tokens: LspSemanticTokens = fol_json::from_value(semantic.result.unwrap()).unwrap();
    assert!(
        !tokens.data.is_empty(),
        "bundled std contract matrix should keep editor readability"
    );
}

#[test]
fn test_positive_runtime_contract_examples_build_with_expected_runtime_imports() {
    for (path, expected_model) in positive_runtime_model_examples() {
        let root = temp_example_root(path);
        let build = run_example_compile(&root, true);
        let stdout = String::from_utf8_lossy(&build.stdout);
        assert!(
            build.status.success(),
            "positive runtime contract example '{path}' should build: stdout=\n{}\nstderr=\n{}",
            stdout,
            String::from_utf8_lossy(&build.stderr)
        );
        if *path != "examples/mixed_models_workspace" {
            let generated = find_file_by_name(&emitted_crate_root(&build), "main.rs")
                .expect("generated backend source should exist");
            let source =
                std::fs::read_to_string(&generated).expect("generated backend source should load");
            let expected_import = expected_runtime_import_for_model(expected_model);
            assert!(
                source.contains(&expected_import),
                "positive runtime contract example '{path}' should emit '{expected_import}' in {:?}:\n{}",
                generated,
                source
            );
        }
    }
}

#[test]
fn test_negative_runtime_contract_examples_fail_with_expected_boundary_class() {
    let cases = [
        (
            "examples/fail_core_heap_reject",
            None,
            "str requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "examples/fail_memo_echo",
            None,
            "'.echo(...)' requires hosted std support",
        ),
        (
            "examples/fail_core_alloc_boundary",
            Some("app"),
            "str requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "examples/fail_core_std_import",
            None,
            "bundled std imports require 'fol_model = memo'; current artifact model is 'core'",
        ),
        ("examples/fail_memo_std_missing_dep", None, "std"),
    ];

    for (path, subdir, expected_message) in cases {
        let root = temp_example_root(path);
        let working_root = subdir
            .map(|value| root.join(value))
            .unwrap_or_else(|| root.to_path_buf());
        let store_root = if path == "examples/fail_core_std_import" {
            let root = unique_temp_root("fail_core_std_import_matrix_store");
            std::fs::create_dir_all(root.join("std/fmt")).expect("should create std source root");
            std::fs::write(
                root.join("std/build.fol"),
                "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"std\", version = \"0.1.0\" });\n};\n",
            )
            .expect("should write std build");
            std::fs::write(
                root.join("std/fmt/root.fol"),
                "fun[exp] answer(): int = {\n    return 42;\n};\n",
            )
            .expect("should write std source");
            Some(root)
        } else {
            None
        };
        let build = if let Some(store_root) = store_root.as_ref() {
            run_fol_with_store_in_dir(&working_root, store_root, &["code", "build"])
        } else {
            run_fol_in_dir(&working_root, &["code", "build"])
        };
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            !build.status.success(),
            "negative runtime contract example '{path}' should fail: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            stderr
        );
        assert!(
            stderr.contains(expected_message),
            "negative runtime contract example '{path}' should report '{expected_message}': stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&build.stdout),
            stderr
        );
        if let Some(store_root) = store_root {
            std::fs::remove_dir_all(store_root).ok();
        }
    }
}

#[test]
fn test_runtime_contract_regression_matrix_stays_coherent_across_layers() {
    let direct_cases = [
        (
            "test/app/build/model_core_surface_full",
            true,
            Some("use fol_runtime::core as rt;"),
        ),
        (
            "test/app/build/model_memo_surface_full",
            true,
            Some("use fol_runtime::memo as rt;"),
        ),
        (
            "examples/fail_core_heap_reject",
            false,
            Some("str requires heap support and is unavailable in 'fol_model = core'"),
        ),
    ];

    for (path, should_succeed, expected) in direct_cases {
        let fixture = path
            .starts_with("examples/")
            .then(|| temp_example_root(path));
        let root = match fixture.as_ref() {
            Some(fixture) => fixture.to_path_buf(),
            None => repo_root().join(path),
        };
        let build = if path.starts_with("examples/") {
            run_example_compile(&root, true)
        } else {
            run_fol_in_dir(&root, &["code", "build", "--keep-build-dir"])
        };
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        assert_eq!(
            build.status.success(),
            should_succeed,
            "runtime matrix direct case '{path}' should have success={should_succeed}: output=\n{combined}"
        );
        if let Some(expected) = expected {
            if should_succeed {
                let generated = find_file_by_name(&emitted_crate_root(&build), "main.rs")
                    .expect("generated backend source should exist");
                let source = std::fs::read_to_string(&generated)
                    .expect("generated backend source should load");
                assert!(
                    source.contains(expected),
                    "runtime matrix direct case '{path}' should emit '{expected}' in {:?}:\n{}",
                    generated,
                    source
                );
            } else {
                assert!(
                    combined.contains(expected),
                    "runtime matrix direct case '{path}' should mention '{expected}': output=\n{combined}"
                );
            }
        }
    }

    let mixed_root = temp_example_root("examples/mixed_models_workspace");
    let run = run_fol_with_store_in_dir(
        &mixed_root,
        &repo_root().join("lang/library"),
        &["code", "run"],
    );
    let run_stdout = String::from_utf8_lossy(&run.stdout);
    assert_ran_to_its_own_end(&run, "mixed-model std run");
    // The example's own hosted-std output, not the run summary: `main` answers
    // 7, so `code run` reports that status instead of a success summary.
    assert!(run_stdout.contains("std-tool"));

    let emitted_root = temp_example_root("examples/std_surface_showcase");
    let build = run_example_compile(&emitted_root, true);
    assert!(
        build.status.success(),
        "std emitted-import matrix should build"
    );
    let generated = find_file_by_name(&emitted_crate_root(&build), "main.rs")
        .expect("generated std source should exist");
    let source = std::fs::read_to_string(generated).expect("generated std source should load");
    assert!(source.contains("use fol_runtime::std as rt;"));
}

#[test]
fn test_example_directories_stay_source_only_without_checked_in_build_artifacts() {
    let examples_root = repo_root().join("examples");
    for forbidden in [".fol", "package.yaml", "out.txt", "err.txt"] {
        let output = std::process::Command::new("find")
            .arg(&examples_root)
            .args(["-name", forbidden])
            .output()
            .expect("find should succeed");
        assert!(
            output.status.success(),
            "find should succeed for {forbidden}"
        );
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        assert!(
            stdout.is_empty(),
            "examples should not keep checked-in '{forbidden}' artifacts:\n{stdout}"
        );
    }
}

#[test]
fn test_build_fixtures_core_model_reject_forbidden_surfaces() {
    let cases = [
        (
            "model_core_reject_str",
            "str requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_seq",
            "seq[...] requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_vec",
            "vec[...] requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_set",
            "set[...] requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_map",
            "map[...] requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_inferred_str",
            "string literals require heap support and are unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_heap_mix",
            "requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_return_string",
            "str requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_body_vec",
            "vec[...] requires heap support and is unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_dynamic_len_string",
            "string literals require heap support and are unavailable in 'fol_model = core'",
        ),
        (
            "model_core_reject_echo",
            "'.echo(...)' requires hosted std support",
        ),
    ];

    for (fixture, needle) in cases {
        let root = build_fixture_root(fixture);
        let build = run_fol_in_dir(&root, &["code", "build"]);
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            !build.status.success(),
            "core forbidden-surface fixture should fail for {}: stdout=\n{}\nstderr=\n{}",
            fixture,
            String::from_utf8_lossy(&build.stdout),
            stderr
        );
        assert!(
                stderr.contains(needle),
                "core forbidden-surface fixture should report the expected diagnostic for {}: stdout=\n{}\nstderr=\n{}",
                fixture,
                String::from_utf8_lossy(&build.stdout),
                stderr
            );
    }
}

#[test]
fn test_build_fixture_mem_model_rejects_echo() {
    let root = build_fixture_root("model_memo_reject_echo");
    let build = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        !build.status.success(),
        "memo echo fixture should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
    assert!(stderr.contains("'.echo(...)' requires hosted std support"));
    assert!(stderr.contains("current artifact model is 'memo'"));
}

#[test]
fn test_negative_core_model_example_fails_with_heap_boundary_diagnostic() {
    let root = temp_example_root("examples/fail_core_heap_reject");
    let build = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);

    assert!(
        !build.status.success(),
        "negative core model example should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
    assert!(
        stderr.contains("str requires heap support and is unavailable in 'fol_model = core'"),
        "negative core model example should keep the heap-boundary wording: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
}

#[test]
fn test_negative_mem_model_example_fails_with_hosted_boundary_diagnostic() {
    let root = temp_example_root("examples/fail_memo_echo");
    let build = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);

    assert!(
        !build.status.success(),
        "negative memo model example should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
    assert!(
        stderr.contains("'.echo(...)' requires hosted std support"),
        "negative memo model example should keep the hosted-boundary wording: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
}

#[test]
fn test_negative_transitive_core_mem_boundary_example_fails_cleanly() {
    let root = temp_example_root("examples/fail_core_alloc_boundary");
    let build = run_fol_in_dir(&root.join("app"), &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);

    assert!(
        !build.status.success(),
        "negative transitive core/memo example should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
    assert!(
        stderr.contains("str requires heap support and is unavailable in 'fol_model = core'"),
        "negative transitive core/memo example should keep the heap-boundary wording: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
}

#[test]
fn test_negative_core_std_import_example_fails_with_std_boundary_diagnostic() {
    let root = temp_example_root("examples/fail_core_std_import");
    let store_root = unique_temp_root("fail_core_std_import_store");
    std::fs::create_dir_all(store_root.join("std/fmt")).expect("should create std source root");
    std::fs::write(
        store_root.join("std/build.fol"),
        "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"std\", version = \"0.1.0\" });\n};\n",
    )
    .expect("should write std build");
    std::fs::write(
        store_root.join("std/fmt/root.fol"),
        "fun[exp] answer(): int = {\n    return 42;\n};\n",
    )
    .expect("should write std source");
    let build = run_fol_with_store_in_dir(&root, &store_root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&build.stderr);

    assert!(
        !build.status.success(),
        "negative core std-import example should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
    assert!(
        stderr.contains("bundled std imports require 'fol_model = memo'; current artifact model is 'core'"),
        "negative core std-import example should keep the bundled std boundary wording: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );
    std::fs::remove_dir_all(store_root).ok();
}

#[test]
fn test_cli_code_build_rejects_old_root_build_syntax() {
    let root = unique_temp_root("old_root_build_syntax");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(root.join("build.fol"), "def root: loc = \"src\";\n")
        .expect("should write old build syntax");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "old root build syntax should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
        stderr.contains("canonical `pro[] build(): non` entry"),
        "old root build syntax should point at the canonical build entry: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );

    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn test_cli_code_build_rejects_plain_pro_build_headers() {
    let root = unique_temp_root("plain_pro_build_header");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        "pro build(): non = {\n    return;\n};\n",
    )
    .expect("should write non-canonical build header");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "plain pro build header should fail: stdout=;\n{};\nstderr=;\n{};",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
            stderr.contains("canonical `pro[] build(): non` entry")
                || stderr.contains("missing required field 'name'"),
            "plain pro build header should fail through the build.fol contract: stdout=;\n{};\nstderr=;\n{};",
            String::from_utf8_lossy(&output.stdout),
            stderr
        );

    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn test_cli_code_build_rejects_empty_build_file() {
    let root = unique_temp_root("empty_build_file");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(root.join("build.fol"), "").expect("should write empty build file");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);

    assert!(
        !output.status.success(),
        "empty build.fol should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn test_cli_code_build_rejects_missing_build_metadata() {
    let root = unique_temp_root("missing_build_metadata");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({ name = \"demo\", root = \"src/main.fol\" });\n",
            "    graph.install(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);

    assert!(
        !output.status.success(),
        "missing build metadata should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing required field 'name'"));

    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn test_cli_code_build_rejects_missing_source_root() {
    let root = unique_temp_root("missing_source_root");
    std::fs::create_dir_all(&root).expect("should create root dir");
    std::fs::write(root.join("build.fol"), semantic_bin_build("demo"))
        .expect("should write build file");
    // Intentionally no src/main.fol

    let output = run_fol_in_dir(&root, &["code", "build"]);

    assert!(
        !output.status.success(),
        "missing source root should fail: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn test_build_evaluator_rejects_unknown_expression_nodes_during_cli_build() {
    let temp_root = unique_temp_root("build_unknown_expression_node");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var keep = 1 + 2;\n",
            "    var app = graph.add_exe({ name = \"demo\", root = \"src/main.fol\" });\n",
            "    graph.install(app);\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "unknown build expression nodes should fail the CLI build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
        stderr.contains("build evaluation does not support expression node 'binary_op'"),
        "CLI build should preserve the explicit unknown-expression diagnostic: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_build_evaluator_rejects_condition_based_loops_during_cli_build() {
    let temp_root = unique_temp_root("build_condition_loop");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    loop(true) {\n",
            "        return;\n",
            "    };\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "condition-based build loops should fail the CLI build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
        stderr.contains("condition-based loops are not supported in build evaluation"),
        "CLI build should preserve the explicit loop-boundary diagnostic: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_build_evaluator_rejects_unknown_condition_nodes_during_cli_build() {
    let temp_root = unique_temp_root("build_unknown_condition_node");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    when(\"ready\") {\n",
            "        {\n",
            "            return;\n",
            "        }\n",
            "    };\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "unknown build condition nodes should fail the CLI build: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
        stderr.contains("build evaluation does not support condition node 'literal'"),
        "CLI build should preserve the explicit unknown-condition diagnostic: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_code_build_keeps_core_string_boundary_diagnostic() {
    let temp_root = unique_temp_root("build_core_string_boundary");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({\n",
            "        name = \"demo\",\n",
            "        root = \"src/main.fol\",\n",
            "        fol_model = \"core\",\n",
            "    });\n",
            "    graph.install(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): str = {\n    return \"ok\";\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success(), "core string boundary should fail");
    assert!(
        stderr.contains("str requires heap support and is unavailable in 'fol_model = core'"),
        "CLI should preserve the core string boundary wording: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_code_build_keeps_memo_echo_boundary_diagnostic() {
    let temp_root = unique_temp_root("build_memo_echo_boundary");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({\n",
            "        name = \"demo\",\n",
            "        root = \"src/main.fol\",\n",
            "        fol_model = \"memo\",\n",
            "    });\n",
            "    graph.install(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return .echo(1);\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success(), "memo echo boundary should fail");
    assert!(
        stderr.contains("'.echo(...)' requires hosted std support"),
        "CLI should preserve the memo echo boundary wording: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_code_build_keeps_core_dynamic_len_boundary_diagnostic() {
    let temp_root = unique_temp_root("build_core_len_boundary");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({\n",
            "        name = \"demo\",\n",
            "        root = \"src/main.fol\",\n",
            "        fol_model = \"core\",\n",
            "    });\n",
            "    graph.install(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return .len(\"Ada\");\n};\n",
    )
    .expect("should write app source");

    let output = run_fol_in_dir(&root, &["code", "build"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "core dynamic len boundary should fail"
    );
    assert!(
        stderr.contains(
            "string literals require heap support and are unavailable in 'fol_model = core'"
        ),
        "CLI should preserve the core dynamic len boundary wording: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_cli_code_build_and_run_keep_effective_std_runtime_path() {
    let temp_root = unique_temp_root("build_effective_std_runtime");
    let root = temp_root.join("demo");
    std::fs::create_dir_all(root.join("src")).expect("should create source root");
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
            "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({\n",
            "        name = \"demo\",\n",
            "        root = \"src/main.fol\",\n",
            "        fol_model = \"memo\",\n",
            "    });\n",
            "    graph.install(app);\n",
            "    graph.add_run(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("should write build file");
    std::fs::write(
        root.join("src/main.fol"),
        concat!(
            "use std: pkg = {\"std\"};\n",
            "pro[] main(): int = {\n",
            "    return std::io::echo_int(7);\n",
            "};\n",
        ),
    )
    .expect("should write app source");

    let build = run_fol_with_store_in_dir(
        &root,
        &repo_root().join("lang/library"),
        &["code", "build", "--keep-build-dir"],
    );
    let build_stdout = String::from_utf8_lossy(&build.stdout);
    assert!(
        build.status.success(),
        "memo+standard build should succeed: stdout=\n{}\nstderr=\n{}",
        build_stdout,
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        build_stdout.contains("built 1 workspace package(s)"),
        "memo+standard build should report a build summary: stdout=\n{}\nstderr=\n{}",
        build_stdout,
        String::from_utf8_lossy(&build.stderr)
    );

    let run = run_fol_with_store_in_dir(&root, &repo_root().join("lang/library"), &["code", "run"]);
    let run_stdout = String::from_utf8_lossy(&run.stdout);
    assert_ran_to_its_own_end(&run, "memo+standard run");
    assert!(
        run_stdout.contains("7"),
        "memo+standard run should execute through runtime std path: stdout=\n{}\nstderr=\n{}",
        run_stdout,
        String::from_utf8_lossy(&run.stderr)
    );
    // The program answers 7, so `code run` reports that status under F1005
    // rather than printing its success summary.
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("F1005"),
        "memo+standard run should name the launched artifact's own status: stdout=\n{}\nstderr=\n{}",
        run_stdout,
        String::from_utf8_lossy(&run.stderr)
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_lsp_unknown_method_returns_method_not_found_error() {
    let mut server = EditorLspServer::new(EditorConfig::default());

    let result = server.handle_request(JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: JsonRpcId::Number(999),
        method: "textDocument/nonExistentMethod".to_string(),
        params: None,
    });

    match result {
        Ok(Some(response)) => {
            assert!(
                response.error.is_some(),
                "Unknown LSP method should return an error response"
            );
        }
        Ok(None) => {
            // Also acceptable: server ignores unknown methods
        }
        Err(_) => {
            // Also acceptable: server rejects at dispatch level
        }
    }
}

#[test]
fn test_lsp_document_with_syntax_errors_returns_diagnostics() {
    let temp_root = unique_temp_root("lsp_syntax_errors");
    std::fs::create_dir_all(&temp_root).expect("should create temp root");
    std::fs::create_dir_all(temp_root.join(".git"))
        .expect("syntax-error LSP workspace marker should be creatable");
    let uri = format!("file://{}", temp_root.join("bad.fol").display());
    let bad_source = "fun[] main( = {\n    return;\n};\n";

    let mut server = EditorLspServer::new(EditorConfig::default());
    let diagnostics = server
        .handle_notification(JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(LspDidOpenTextDocumentParams {
                    text_document: LspTextDocumentItem {
                        uri: uri.clone(),
                        language_id: "fol".to_string(),
                        version: 1,
                        text: bad_source.to_string(),
                    },
                })
                .expect("didOpen params should serialize"),
            ),
        })
        .expect("didOpen with syntax errors should not crash the server");

    assert!(
        !diagnostics.is_empty(),
        "Documents with syntax errors should still produce diagnostic notifications"
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
fn test_lsp_hover_on_empty_document_does_not_crash() {
    let temp_root = unique_temp_root("lsp_empty_hover");
    std::fs::create_dir_all(&temp_root).expect("should create temp root");
    let uri = format!("file://{}", temp_root.join("empty.fol").display());

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_lsp_document(&mut server, uri.clone(), "");

    let hover = server.handle_request(JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: JsonRpcId::Number(1),
        method: "textDocument/hover".to_string(),
        params: Some(
            fol_json::to_value(LspHoverParams {
                text_document: LspTextDocumentIdentifier { uri },
                position: LspPosition {
                    line: 0,
                    character: 0,
                },
            })
            .expect("hover params should serialize"),
        ),
    });

    assert!(
        hover.is_ok(),
        "Hover on empty document should not crash: {:?}",
        hover
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
#[ignore = "exercises git fetch through a local fixture remote"]
fn test_frontend_fetches_public_logtiny_from_github() {
    let temp_root = unique_temp_root("frontend_fetch_public_logtiny");
    let app_root = temp_root.join("app");
    create_app_with_git_dependency_from_url(
        &app_root,
        "git+https://github.com/bresilla/logtiny.git",
        Some("tag:v0.1.4"),
        Some("7b8fe6b033e4"),
    );

    let output = run_fol_in_dir(&app_root, &["pack", "fetch"]);

    assert!(
        output.status.success(),
        "public git fetch should succeed: stdout=\n{}\nstderr=\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        app_root.join("fol.lock").is_file(),
        "public fetch should write fol.lock"
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("prepared 1 workspace package"),
        "public fetch should keep the fetch summary"
    );

    std::fs::remove_dir_all(&temp_root).ok();
}

#[test]
#[ignore = "exercises real github branch/tag/commit/hash git fetches"]
fn test_frontend_fetches_public_logtiny_version_matrix_from_github() {
    let cases = [
        (
            "branch",
            "git+https://github.com/bresilla/logtiny.git",
            Some("branch:develop"),
            None,
        ),
        (
            "tag",
            "git+https://github.com/bresilla/logtiny.git",
            Some("tag:v0.1.4"),
            None,
        ),
        (
            "commit",
            "git+https://github.com/bresilla/logtiny.git",
            Some("commit:7b8fe6b033e4ea1f1d5337d5f141353597db7a07"),
            None,
        ),
        (
            "hash",
            "git+https://github.com/bresilla/logtiny.git",
            Some("branch:develop"),
            Some("7b8fe6b033e4"),
        ),
    ];

    for (label, remote_url, version, hash) in cases {
        let temp_root = unique_temp_root(&format!("frontend_fetch_public_logtiny_{label}"));
        let app_root = temp_root.join("app");
        create_app_with_git_dependency_from_url(&app_root, remote_url, version, hash);

        let output = run_fol_in_dir(&app_root, &["pack", "fetch"]);
        assert!(
            output.status.success(),
            "public git fetch should succeed for {label}: stdout=\n{}\nstderr=\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            app_root.join("fol.lock").is_file(),
            "public fetch should write fol.lock for {label}"
        );

        std::fs::remove_dir_all(&temp_root).ok();
    }
}

fn create_app_with_git_dependency_from_url(
    app_root: &Path,
    remote_url: &str,
    version: Option<&str>,
    hash: Option<&str>,
) {
    std::fs::create_dir_all(app_root.join("src")).expect("Should create app source dir");
    let name = app_root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("app");
    let version_field = version
        .map(|value| format!("        version = \"{value}\",\n"))
        .unwrap_or_default();
    let hash_field = hash
        .map(|value| format!("        hash = \"{value}\",\n"))
        .unwrap_or_default();
    std::fs::write(
        app_root.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"{name}\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{\n",
                "        alias = \"logtiny\",\n",
                "        source = \"git\",\n",
                "        target = \"{remote}\",\n",
                "{version_field}",
                "{hash_field}",
                "    }});\n",
                "    var graph = build.graph();\n",
                "    var app = graph.add_exe({{ name = \"{name}\", root = \"src/main.fol\" }});\n",
                "    graph.install(app);\n",
                "    graph.add_run(app);\n",
                "}};\n",
            ),
            name = name,
            remote = remote_url,
            version_field = version_field,
            hash_field = hash_field,
        ),
    )
    .expect("Should write app build");
    std::fs::write(
        app_root.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("Should write app source");
}

#[test]
fn test_build_git_dep_versions_example_declares_every_version_form() {
    // The one example under `examples/` that no test referenced. It pins the
    // `version =` spellings a git dependency accepts, and `code check` resolves
    // the build file without fetching, so the syntax is verifiable offline.
    let root = temp_example_root("examples/build_git_dep_versions");

    let check = run_fol_in_dir(&root, &["code", "check"]);
    let stdout = strip_ansi(&String::from_utf8_lossy(&check.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&check.stderr));
    assert!(
        check.status.success(),
        "git dependency declarations should check offline: stdout=\n{stdout}\nstderr=\n{stderr}"
    );

    let build_file =
        std::fs::read_to_string(repo_root().join("examples/build_git_dep_versions/build.fol"))
            .expect("the git dependency example should be readable");
    for form in ["branch:", "tag:", "commit:"] {
        assert!(
            build_file.contains(form),
            "the example should keep documenting the '{form}' version form"
        );
    }
}

#[test]
fn install_instructions_name_the_current_release_version() {
    // `make release` runs `git rel` and touches no documentation, so the version
    // a reader is told to download drifts one release at a time. These two are
    // instructions someone copies, unlike the illustrative `0.2.1` elsewhere on
    // the same pages.
    let manifest = std::fs::read_to_string(repo_root().join("Cargo.toml"))
        .expect("the workspace manifest should be readable");
    let version = manifest
        .lines()
        .find_map(|line| line.strip_prefix("version = "))
        .map(|value| value.trim().trim_matches('"').to_string())
        .expect("the workspace manifest should declare a version");

    let readme = std::fs::read_to_string(repo_root().join("README.md"))
        .expect("the README should be readable");
    assert!(
        readme.contains(&format!("VERSION={version}")),
        "README's install snippet should offer the current release {version}"
    );

    let install_page = repo_root().join("book/src/025_toolchain/100_install.md");
    let install =
        std::fs::read_to_string(&install_page).expect("the install chapter should be readable");
    assert!(
        install.contains(&format!("download/v{version}/fol-v{version}-")),
        "the install chapter's download URL should name the current release {version}"
    );
}

#[test]
fn architecture_crate_map_lists_every_workspace_crate() {
    // A crate added to the workspace is invisible to a reader until the map
    // mentions it: `fol-testkit` sat undocumented from the day it was split out.
    let manifest = std::fs::read_to_string(repo_root().join("Cargo.toml"))
        .expect("the workspace manifest should be readable");
    let architecture = std::fs::read_to_string(repo_root().join("ARCHITECTURE.md"))
        .expect("ARCHITECTURE.md should be readable");

    let mut missing = Vec::new();
    for line in manifest.lines() {
        let trimmed = line.trim().trim_end_matches(',').trim_matches('"');
        let Some(name) = trimmed
            .strip_prefix("lang/")
            .and_then(|path| path.rsplit('/').next())
        else {
            continue;
        };
        if name.starts_with("fol-") && !architecture.contains(name) {
            missing.push(name.to_string());
        }
    }
    missing.sort();
    missing.dedup();
    assert!(
        missing.is_empty(),
        "ARCHITECTURE.md's workspace layout should name every crate; missing: {missing:?}"
    );
}
