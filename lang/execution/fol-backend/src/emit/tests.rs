#![cfg(test)]
use super::build::{
    configure_auxiliary_crate_rustc_command, configure_generated_crate_rustc_command,
    configure_generated_crate_rustc_command_with_args,
    configure_generated_crate_rustc_command_with_auxiliary, configure_runtime_rustc_command,
};
use crate::emit::{
    backend_build_paths, backend_runtime_build_dir, backend_runtime_manifest_path,
    backend_runtime_manifest_path_with_override, backend_runtime_source_entry,
    backend_runtime_source_entry_with_override, backend_runtime_source_root,
    backend_runtime_source_root_with_override, build_generated_crate_with_auxiliary_plan,
    build_generated_crate_with_rustc, build_runtime_rlib_with_rustc, emit_backend_artifact,
    emit_cargo_toml, emit_generated_crate_skeleton, emit_generated_crate_skeleton_for_config,
    emit_main_rs, emit_main_rs_for_config, emit_namespace_module_shells,
    emit_namespace_module_shells_for_config, emit_package_module_shells,
    prepare_backend_build_paths, prepare_backend_runtime_build_dir, prepare_generated_build_dir,
    summarize_emitted_artifact, write_generated_crate,
};
use crate::{
    testing::{
        lowered_workspace_from_entry_path, lowered_workspace_from_entry_path_with_config,
        sample_local_module_name, sample_lowered_workspace,
    },
    BackendArtifact, BackendAuxiliaryRustCrate, BackendAuxiliaryRustPlan, BackendBuildProfile,
    BackendConfig, BackendFolModel, BackendMainEntryCall, BackendMainEntryResultObservation,
    BackendMode, BackendSession, ResolvedTarget,
};
use fol_package::PackageConfig;
use fol_resolver::ResolverConfig;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_root(label: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("fol_backend_{label}_{unique}"))
}

fn write_fixture(root: &Path, source: &str) -> PathBuf {
    fs::create_dir_all(root).expect("backend fixture root");
    let fixture = root.join("main.fol");
    fs::write(&fixture, source).expect("backend fixture source");
    fixture
}

fn write_auxiliary_source(root: &Path, file_name: &str, source: &str) -> PathBuf {
    fs::create_dir_all(root).expect("auxiliary source root");
    let source_root = root.join(file_name);
    fs::write(&source_root, source).expect("auxiliary Rust source");
    source_root
}

fn test_auxiliary_plan(
    root: &Path,
    target: ResolvedTarget,
    profile: BackendBuildProfile,
    final_rustc_argv: Vec<OsString>,
) -> BackendAuxiliaryRustPlan {
    test_auxiliary_plan_with_observation(
        root,
        target,
        profile,
        final_rustc_argv,
        BackendMainEntryResultObservation::Discard,
    )
}

fn test_auxiliary_plan_with_observation(
    root: &Path,
    target: ResolvedTarget,
    profile: BackendBuildProfile,
    final_rustc_argv: Vec<OsString>,
    result_observation: BackendMainEntryResultObservation,
) -> BackendAuxiliaryRustPlan {
    let raw = BackendAuxiliaryRustCrate::try_new(
        "fol_test_raw",
        write_auxiliary_source(
            root,
            "raw.rs",
            "#![no_std]\n\npub fn measured_value() -> i32 { 41 }\n",
        ),
        vec![],
    )
    .expect("raw auxiliary crate");
    let anchor = BackendAuxiliaryRustCrate::try_new(
        "fol_test_anchor",
        write_auxiliary_source(
            root,
            "anchor.rs",
            "#![no_std]\n\npub fn invoke() -> i32 { fol_test_raw::measured_value() + 1 }\n",
        ),
        vec!["fol_test_raw".to_string()],
    )
    .expect("anchor auxiliary crate");
    BackendAuxiliaryRustPlan::try_new(
        target,
        profile,
        vec![raw, anchor],
        Some(
            BackendMainEntryCall::try_new_with_result_observation(
                "fol_test_anchor",
                vec!["invoke".to_string()],
                result_observation,
            )
            .expect("safe auxiliary entry call"),
        ),
        final_rustc_argv,
    )
    .expect("auxiliary Rust plan")
}

fn build_and_run_fixture(source: &str) -> std::process::Output {
    build_and_run_fixture_for_model(source, BackendFolModel::Std)
}

fn build_and_run_fixture_for_model(
    source: &str,
    fol_model: BackendFolModel,
) -> std::process::Output {
    let fixture_root = temp_root("exec");
    let fixture = write_fixture(&fixture_root, source);
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);
    let artifact = emit_backend_artifact(
        &session,
        &BackendConfig {
            mode: BackendMode::BuildArtifact,
            keep_build_dir: true,
            fol_model,
            ..BackendConfig::default()
        },
        &fixture_root,
    )
    .expect("backend artifact");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected compiled binary artifact");
    };
    let output = Command::new(&binary_path)
        .output()
        .expect("run emitted binary");
    let _ = fs::remove_dir_all(&fixture_root);
    output
}

fn cargo_build_generated_crate_for_profile(
    crate_root: &Path,
    profile: BackendBuildProfile,
) -> PathBuf {
    let manifest_path = crate_root.join("Cargo.toml");
    let mut command = Command::new("cargo");
    command
        .arg("build")
        .arg("--manifest-path")
        .arg(&manifest_path);
    if matches!(profile, BackendBuildProfile::Release) {
        command.arg("--release");
    }
    let output: Output = command.output().expect("cargo build");
    assert!(
        output.status.success(),
        "cargo build failed for '{}'\nstdout:\n{}\nstderr:\n{}",
        manifest_path.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let package_name = crate_root
        .file_name()
        .and_then(|value| value.to_str())
        .expect("package name");
    let binary = crate_root
        .join("target")
        .join(profile.as_str())
        .join(package_name);
    assert!(
        binary.exists(),
        "cargo binary missing at '{}'",
        binary.display()
    );
    binary
}

fn build_and_run_fixture_with_cargo(source: &str) -> std::process::Output {
    let fixture_root = temp_root("exec_cargo");
    let fixture = write_fixture(&fixture_root, source);
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);
    let artifact = emit_generated_crate_skeleton(&session).expect("generated crate");
    let paths = prepare_backend_build_paths(&fixture_root).expect("prepare paths");
    let crate_root =
        write_generated_crate(Path::new(&paths.build_root), &artifact).expect("write crate");
    let binary = cargo_build_generated_crate_for_profile(&crate_root, BackendBuildProfile::Release);
    let output = Command::new(&binary)
        .output()
        .expect("run cargo emitted binary");
    let _ = fs::remove_dir_all(&fixture_root);
    output
}

fn build_and_run_fixture_with_rustc(source: &str) -> std::process::Output {
    let fixture_root = temp_root("exec_rustc");
    let fixture = write_fixture(&fixture_root, source);
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);
    let artifact = emit_generated_crate_skeleton(&session).expect("generated crate");
    let paths = prepare_backend_build_paths(&fixture_root).expect("prepare paths");
    let crate_root =
        write_generated_crate(Path::new(&paths.build_root), &artifact).expect("write crate");
    let binary = build_generated_crate_with_rustc(
        &crate_root,
        &paths,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Release,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .expect("rustc build");
    let output = Command::new(&binary)
        .output()
        .expect("run rustc emitted binary");
    let _ = fs::remove_dir_all(&fixture_root);
    output
}

fn build_and_run_workspace(
    entry_path: &Path,
    package_config: PackageConfig,
    resolver_config: ResolverConfig,
) -> std::process::Output {
    let lowered =
        lowered_workspace_from_entry_path_with_config(entry_path, package_config, resolver_config);
    let session = BackendSession::new(lowered);
    let output_root = temp_root("workspace_exec");
    let artifact = emit_backend_artifact(
        &session,
        &BackendConfig {
            mode: BackendMode::BuildArtifact,
            keep_build_dir: true,
            ..BackendConfig::default()
        },
        &output_root,
    )
    .expect("backend artifact");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected compiled binary artifact");
    };
    let output = Command::new(&binary_path)
        .output()
        .expect("run emitted binary");
    let _ = fs::remove_dir_all(&output_root);
    output
}

#[test]
fn cargo_toml_emission_keeps_runtime_dependency_and_generated_crate_identity() {
    let session = BackendSession::new(sample_lowered_workspace());

    let emitted = emit_cargo_toml(&session);

    assert_eq!(emitted.path, "Cargo.toml");
    assert_eq!(emitted.module_name, "cargo");
    assert!(emitted.contents.contains("[package]"));
    assert!(emitted.contents.contains("edition = \"2021\""));
    assert!(emitted.contents.contains(&format!(
        "name = \"{}\"",
        session.workspace_identity().crate_dir_name
    )));
    assert!(emitted.contents.contains("[dependencies]"));
    assert!(emitted.contents.contains("fol-runtime = { path = "));
    assert!(emitted.contents.contains("/fol-runtime"));
}

#[test]
fn main_rs_emission_keeps_effective_std_tier_import_and_entry_metadata() {
    let session = BackendSession::new(sample_lowered_workspace());

    let emitted = emit_main_rs(&session).expect("main.rs");

    assert_eq!(emitted.path, "src/main.rs");
    assert_eq!(emitted.module_name, "main");
    assert!(emitted.contents.contains("use fol_runtime::std as rt;"));
    assert!(emitted
        .contents
        .contains("use fol_runtime::std as rt_model;"));
    assert!(emitted.contents.contains("mod packages;"));
    assert!(emitted.contents.contains("let _entry_package = \"app\";"));
    assert!(emitted.contents.contains("let _entry_name = \"main\";"));
}

#[test]
fn main_rs_emission_uses_runtime_tier_specific_model_imports() {
    let session = BackendSession::new(sample_lowered_workspace());

    let core_emitted = emit_main_rs_for_config(
        &session,
        &BackendConfig {
            fol_model: BackendFolModel::Core,
            ..BackendConfig::default()
        },
    )
    .expect("core main");
    let mem_emitted = emit_main_rs_for_config(
        &session,
        &BackendConfig {
            fol_model: BackendFolModel::Memo,
            ..BackendConfig::default()
        },
    )
    .expect("memo main");

    assert!(core_emitted
        .contents
        .contains("use fol_runtime::core as rt_model;"));
    assert!(core_emitted
        .contents
        .contains("use fol_runtime::core as rt;"));
    assert!(mem_emitted
        .contents
        .contains("use fol_runtime::memo as rt_model;"));
    assert!(mem_emitted
        .contents
        .contains("use fol_runtime::memo as rt;"));
    assert!(core_emitted
        .contents
        .contains("let _runtime_tier = rt_model::tier_name();"));
    assert!(!core_emitted.contents.contains("use fol_runtime::memo"));
    assert!(!core_emitted.contents.contains("use fol_runtime::std"));
    assert!(!mem_emitted.contents.contains("use fol_runtime::core"));
    assert!(!mem_emitted.contents.contains("use fol_runtime::std"));

    let std_emitted = emit_main_rs_for_config(
        &session,
        &BackendConfig {
            fol_model: BackendFolModel::Std,
            ..BackendConfig::default()
        },
    )
    .expect("std main");
    assert!(std_emitted
        .contents
        .contains("use fol_runtime::std as rt_model;"));
    assert!(std_emitted.contents.contains("use fol_runtime::std as rt;"));
    assert!(!std_emitted.contents.contains("use fol_runtime::core"));
    assert!(!std_emitted.contents.contains("use fol_runtime::memo"));
}

#[test]
fn recoverable_main_emission_uses_capability_neutral_process_adapter() {
    let fixture_root = temp_root("recoverable_process_adapter");
    let fixture = write_fixture(
        &fixture_root,
        "fun[] main(): int / int = {\n    report 9;\n    return 0;\n};\n",
    );
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);

    for fol_model in [
        BackendFolModel::Core,
        BackendFolModel::Memo,
        BackendFolModel::Std,
    ] {
        let emitted = emit_main_rs_for_config(
            &session,
            &BackendConfig {
                fol_model,
                ..BackendConfig::default()
            },
        )
        .expect("recoverable main should emit for every runtime model");

        assert!(emitted
            .contents
            .contains("fol_runtime::process::outcome_from_recoverable"));
        assert!(emitted
            .contents
            .contains("fol_runtime::process::printable_outcome_message"));
        assert!(!emitted.contents.contains("rt::outcome_from_recoverable"));
        assert!(!emitted.contents.contains("rt::printable_outcome_message"));
    }

    let _ = fs::remove_dir_all(&fixture_root);
}

/// A `con` relation read by a rule and loaded as a global, a clause call that
/// breaks on one tuple, and an `each` over the loaded relation.
const CON_RELATION_FOL: &str = "fun[] double(n: int): int = {\n    return n * 2;\n};\n\ncon sizes: rel[int, int] = { { 9137, 1 }, { 9138, 2 }, { 4611686018427387904, 3 } };\n\nlog doubled(n, m: int) = {\n    exi k: int, sizes(n, k) and m == double(n);\n};\n\npro[] main(): int = {\n    var rows: rel[int, int] = sizes;\n    var[mut] total: int = 0;\n    each (t in rows) {\n        total = total + t.c1;\n    };\n    var twins: rel[int, int] = doubled(_, _);\n    return total + twins.len();\n};\n";

#[test]
fn con_relation_tuples_are_emitted_once_for_the_rules_and_the_global() {
    let fixture_root = temp_root("con_relation_once");
    let fixture = write_fixture(&fixture_root, CON_RELATION_FOL);
    let session = BackendSession::new(lowered_workspace_from_entry_path(&fixture));
    let BackendArtifact::RustSourceCrate { files, .. } =
        emit_generated_crate_skeleton(&session).expect("generated crate")
    else {
        panic!("expected a Rust source crate");
    };
    let emitted = files
        .iter()
        .map(|file| file.contents.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        emitted.matches("9137").count(),
        1,
        "the tuples of `sizes` are emitted more than once:\n{emitted}"
    );
    let facts = emitted
        .split("/// `sizes`, a fact base.\npub(crate) fn ")
        .nth(1)
        .and_then(|rest| rest.split('(').next())
        .expect("`sizes` is a fact base");
    let global_load = format!("::fol_logic::{facts}().clone()");
    for expected in [
        global_load.as_str(),
        "fol_runtime::logic::attempt(||",
        "fol_runtime::logic::Walk::new()",
    ] {
        assert!(
            emitted.contains(expected),
            "missing `{expected}` in:\n{emitted}"
        );
    }
    let _ = fs::remove_dir_all(&fixture_root);

    let output = build_and_run_fixture(CON_RELATION_FOL);
    assert_eq!(
        output.status.code(),
        Some(8),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn main_rs_emission_parses_bool_entry_params_from_cli_args() {
    let fixture_root = temp_root("bool_entry_signature");
    let fixture = write_fixture(
        &fixture_root,
        "fun[] main(flag: bol): bol = {\n    return .not(flag);\n};\n",
    );
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);

    let emitted = emit_main_rs(&session).expect("bool entry should emit");

    assert!(emitted.contents.contains("__fol_parse_bool"));
    assert!(emitted
        .contents
        .contains("let raw = __fol_entry_arg_raw(0, \"bol\");"));
    assert!(emitted.contents.contains("let _ = packages::"));
    let _ = fs::remove_dir_all(&fixture_root);
}

#[test]
fn entry_params_reject_missing_and_unparseable_command_line_arguments() {
    let fixture_root = temp_root("entry_arg_usage_errors");
    let fixture = write_fixture(
        &fixture_root,
        "fun[] main(count: int, label: str): non = {\n    return;\n};\n",
    );
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);

    let emitted = emit_main_rs(&session).expect("scalar entry params should emit");

    // A command line that does not satisfy the entry signature must be a
    // reported usage error, never the type's silent default.
    assert!(
        !emitted.contents.contains("unwrap_or_default"),
        "entry arguments must not fall back to a default:\n{}",
        emitted.contents
    );
    assert!(emitted
        .contents
        .contains("missing command-line argument #{} for entry parameter"));
    assert!(emitted.contents.contains("is not a valid `{}`"));
    assert!(emitted.contents.contains(&format!(
        "const __FOL_ENTRY_ARG_USAGE_EXIT: i32 = {};",
        crate::ENTRY_ARG_USAGE_EXIT_STATUS
    )));
    assert!(emitted
        .contents
        .contains("__fol_entry_arg_invalid(0, \"int\", &raw)"));
    assert!(emitted
        .contents
        .contains("rt_model::FolStr::from(__fol_entry_arg_raw(1, \"str\"))"));

    let _ = fs::remove_dir_all(&fixture_root);
}

#[test]
fn plain_int_entry_return_becomes_the_process_exit_status() {
    let fixture_root = temp_root("int_entry_exit_status");
    let fixture = write_fixture(&fixture_root, "fun[] main(): int = {\n    return 3;\n};\n");
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);

    let emitted = emit_main_rs(&session).expect("int entry should emit");

    assert!(
        !emitted.contents.contains("let _ = packages::"),
        "an int-returning entry must not have its result discarded:\n{}",
        emitted.contents
    );
    assert!(emitted
        .contents
        .contains("let __fol_exit_status: rt::FolInt = packages::"));
    assert!(emitted
        .contents
        .contains("std::process::exit(__fol_exit_status as i32);"));

    let _ = fs::remove_dir_all(&fixture_root);
}

#[test]
fn recoverable_int_entry_return_becomes_the_process_exit_status() {
    let fixture_root = temp_root("recoverable_int_entry_exit_status");
    let fixture = write_fixture(
        &fixture_root,
        "fun[] main(flag: bol): int / str = {\n    when(flag) {\n        case(true) { report \"boom\"; }\n        * { return 3; }\n    }\n};\n",
    );
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);

    let emitted = emit_main_rs(&session).expect("recoverable int entry should emit");

    assert!(emitted
        .contents
        .contains("fol_runtime::process::outcome_from_recoverable_exit_status"));
    assert!(emitted
        .contents
        .contains("std::process::exit(__fol_outcome.exit_code());"));

    let _ = fs::remove_dir_all(&fixture_root);
}

#[test]
fn non_returning_entry_keeps_its_result_discarded() {
    let fixture_root = temp_root("non_entry_exit_status");
    let fixture = write_fixture(&fixture_root, "fun[] main(): non = {\n    return;\n};\n");
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);

    let emitted = emit_main_rs(&session).expect("non entry should emit");

    assert!(emitted.contents.contains("let _ = packages::"));
    assert!(!emitted.contents.contains("__fol_exit_status"));

    let _ = fs::remove_dir_all(&fixture_root);
}

#[test]
fn main_rs_emission_rejects_receiver_entry_routines() {
    let fixture_root = temp_root("bad_entry_receiver");
    let fixture = write_fixture(
        &fixture_root,
        "typ App: rec = {\n    value: int;\n};\nfun (App)main(): int = {\n    return 0;\n};\n",
    );
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);

    let error = emit_main_rs(&session).expect_err("receiver entry should fail");

    assert!(error
        .message()
        .contains("entry routine 'main' must be a plain free routine"));
    let _ = fs::remove_dir_all(&fixture_root);
}

#[test]
fn package_module_emission_keeps_package_and_namespace_module_tree() {
    let session = BackendSession::new(sample_lowered_workspace());

    let emitted = emit_package_module_shells(&session);

    assert_eq!(emitted.len(), 3);
    assert_eq!(emitted[0].path, "src/packages/mod.rs");
    assert!(emitted[0].contents.contains("pub mod pkg__entry__app;"));
    assert!(emitted[0]
        .contents
        .contains(&format!("pub mod {};", sample_local_module_name())));
    assert_eq!(emitted[1].path, "src/packages/pkg__entry__app/mod.rs");
    assert!(emitted[1].contents.contains("pub mod root;"));
    assert!(emitted[1].contents.contains("pub mod math;"));
    assert_eq!(
        emitted[2].path,
        format!("src/packages/{}/mod.rs", sample_local_module_name())
    );
    assert!(emitted[2].contents.contains("pub mod root;"));
    assert!(emitted[2].contents.contains("pub mod util;"));
}

#[test]
fn namespace_module_shell_emission_keeps_runtime_imports_and_namespace_markers() {
    let session = BackendSession::new(sample_lowered_workspace());

    let emitted = emit_namespace_module_shells(&session).expect("namespace shells");

    assert_eq!(emitted.len(), 4);
    assert_eq!(emitted[0].path, "src/packages/pkg__entry__app/root.rs");
    assert!(emitted[0].contents.contains("use fol_runtime::std as rt;"));
    assert!(emitted[0]
        .contents
        .contains("use fol_runtime::std as rt_model;"));
    assert!(emitted[0]
        .contents
        .contains("NAMESPACE_NAME: &str = \"app\""));
    assert!(emitted[0]
        .contents
        .contains("SOURCE_UNIT_IDS: &[usize] = &[0]"));
    assert_eq!(emitted[1].path, "src/packages/pkg__entry__app/math.rs");
    assert!(emitted[1]
        .contents
        .contains("NAMESPACE_NAME: &str = \"app::math\""));
    assert_eq!(
        emitted[3].path,
        format!("src/packages/{}/util.rs", sample_local_module_name())
    );
    assert!(emitted[3]
        .contents
        .contains("NAMESPACE_NAME: &str = \"shared::util\""));
}

#[test]
fn straight_line_routines_omit_the_dispatcher_but_branching_routines_keep_it() {
    let root = temp_root("straight_line_routine");
    let path = write_fixture(
        &root,
        concat!(
            "fun constant(): int = { return 17; };\n",
            "fun branch(value: bol): int = { if (value) { return 22; }; return constant(); };\n",
            "fun[] main(): int = { return branch(false); };\n",
        ),
    );
    let workspace = lowered_workspace_from_entry_path(&path);
    let pkg = workspace.entry_package();
    let render = |name| {
        let routine = pkg.routine_decls.values().find(|r| r.name == name).unwrap();
        crate::render_routine_definition(&workspace, &pkg.identity, routine, workspace.type_table())
            .unwrap()
    };
    let code = render("constant");
    assert!(code.contains("17"));
    assert!(code.contains("return "));
    assert!(!code.contains("__fol_next_block"));
    let branch = render("branch");
    assert!(branch.contains("if "));
    assert!(!branch.contains("__fol_next_block"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn namespace_module_shell_emission_uses_runtime_tier_specific_model_imports() {
    let session = BackendSession::new(sample_lowered_workspace());

    let emitted = emit_namespace_module_shells_for_config(
        &session,
        &BackendConfig {
            fol_model: BackendFolModel::Core,
            ..BackendConfig::default()
        },
    )
    .expect("core namespace shells");

    assert!(emitted[0]
        .contents
        .contains("use fol_runtime::core as rt_model;"));
    assert!(emitted[0].contents.contains("use fol_runtime::core as rt;"));
    assert!(!emitted[0].contents.contains("use fol_runtime::memo"));
    assert!(!emitted[0].contents.contains("use fol_runtime::std"));
    assert!(emitted[0].contents.contains("rt_model::tier_name()"));
}

#[test]
fn namespace_module_emission_rejects_broken_routines_instead_of_emitting_todo_shells() {
    let workspace = sample_lowered_workspace();
    let mut packages = workspace
        .packages()
        .cloned()
        .map(|package| (package.identity.clone(), package))
        .collect::<std::collections::BTreeMap<_, _>>();
    let entry_identity = workspace.entry_identity().clone();
    let entry_package = packages
        .get_mut(&entry_identity)
        .expect("entry package should exist");
    let main_routine = entry_package
        .routine_decls
        .get_mut(&fol_lower::LoweredRoutineId(0))
        .expect("main routine should exist");
    // Give main an entry block that is missing its terminator, mimicking a
    // broken lowering the backend must reject rather than stub out.
    let entry_block_id = main_routine.entry_block;
    let pushed = main_routine.blocks.push(fol_lower::LoweredBlock {
        id: entry_block_id,
        instructions: Vec::new(),
        terminator: None,
    });
    assert_eq!(pushed, entry_block_id);

    let session = BackendSession::new(fol_lower::LoweredWorkspace::new(
        entry_identity,
        packages,
        workspace.entry_candidates().to_vec(),
        workspace.type_table().clone(),
        workspace.source_map().clone(),
        workspace.recoverable_abi().clone(),
    ));
    let error = emit_namespace_module_shells(&session)
        .expect_err("broken routines should fail emission instead of falling back to stubs");

    assert!(
        error
            .message()
            .contains("lowered block LoweredBlockId(0) is missing a terminator"),
        "namespace emission should surface the backend definition error: {error:?}"
    );
}

#[test]
fn generated_crate_skeleton_keeps_core_artifacts_off_alloc_and_std_imports() {
    let session = BackendSession::new(sample_lowered_workspace());

    let artifact = emit_generated_crate_skeleton_for_config(
        &session,
        &BackendConfig {
            fol_model: BackendFolModel::Core,
            ..BackendConfig::default()
        },
    )
    .expect("core artifact");

    let BackendArtifact::RustSourceCrate { files, .. } = artifact else {
        panic!("expected RustSourceCrate artifact");
    };

    for file in files {
        if !file.path.ends_with(".rs") {
            continue;
        }
        assert!(
            !file.contents.contains("use fol_runtime::memo"),
            "core artifact should not import memo runtime paths in {}:\n{}",
            file.path,
            file.contents
        );
        assert!(
            !file.contents.contains("use fol_runtime::std"),
            "core artifact should not import std runtime paths in {}:\n{}",
            file.path,
            file.contents
        );
    }
}

#[test]
fn generated_crate_skeleton_keeps_alloc_artifacts_off_std_imports() {
    let session = BackendSession::new(sample_lowered_workspace());

    let artifact = emit_generated_crate_skeleton_for_config(
        &session,
        &BackendConfig {
            fol_model: BackendFolModel::Memo,
            ..BackendConfig::default()
        },
    )
    .expect("memo artifact");

    let BackendArtifact::RustSourceCrate { files, .. } = artifact else {
        panic!("expected RustSourceCrate artifact");
    };

    for file in files {
        if !file.path.ends_with(".rs") {
            continue;
        }
        assert!(
            !file.contents.contains("use fol_runtime::std"),
            "memo artifact should not import std runtime paths in {}:\n{}",
            file.path,
            file.contents
        );
    }
}

#[test]
fn generated_crate_skeleton_snapshot_stays_stable_for_foundation_backend_shape() {
    let session = BackendSession::new(sample_lowered_workspace());

    let artifact = emit_generated_crate_skeleton(&session).expect("artifact");

    let BackendArtifact::RustSourceCrate { root, files } = artifact else {
        panic!("expected RustSourceCrate artifact");
    };

    let snapshot = files
        .iter()
        .map(|file| format!("== {} ==\n{}", file.path, file.contents))
        .collect::<Vec<_>>()
        .join("\n");

    assert!(root.starts_with("fol-build-app-"));
    assert_eq!(files.len(), 9);
    assert!(snapshot.contains("== Cargo.toml =="));
    assert!(snapshot.contains("== src/main.rs =="));
    assert!(snapshot.contains("== src/packages/mod.rs =="));
    assert!(snapshot.contains("== src/packages/pkg__entry__app/mod.rs =="));
    assert!(snapshot.contains(&format!(
        "== src/packages/{}/root.rs ==",
        sample_local_module_name()
    )));
    assert!(snapshot.contains("use fol_runtime::std as rt;"));
    assert!(snapshot.contains("use fol_runtime::std as rt_model;"));
    assert!(snapshot.contains("pub mod pkg__entry__app;"));
    assert!(snapshot.contains("NAMESPACE_NAME: &str = \"shared::util\""));
}

#[test]
fn generated_crate_skeleton_uses_runtime_tier_specific_model_modules() {
    let session = BackendSession::new(sample_lowered_workspace());

    let artifact = emit_generated_crate_skeleton_for_config(
        &session,
        &BackendConfig {
            fol_model: BackendFolModel::Memo,
            ..BackendConfig::default()
        },
    )
    .expect("artifact");

    let BackendArtifact::RustSourceCrate { files, .. } = artifact else {
        panic!("expected RustSourceCrate artifact");
    };

    let main_rs = files
        .iter()
        .find(|file| file.path == "src/main.rs")
        .expect("main rs");
    let root_namespace = files
        .iter()
        .find(|file| file.path == "src/packages/pkg__entry__app/root.rs")
        .expect("root namespace");

    assert!(main_rs.contents.contains("use fol_runtime::memo as rt;"));
    assert!(main_rs
        .contents
        .contains("use fol_runtime::memo as rt_model;"));
    assert!(root_namespace
        .contents
        .contains("use fol_runtime::memo as rt_model;"));
}

#[test]
fn core_generated_crate_keeps_heap_and_hosted_helpers_out_of_emitted_tree() {
    let session = BackendSession::new(sample_lowered_workspace());
    let artifact = emit_generated_crate_skeleton_for_config(
        &session,
        &BackendConfig {
            fol_model: BackendFolModel::Core,
            ..BackendConfig::default()
        },
    )
    .expect("core artifact");

    let BackendArtifact::RustSourceCrate { files, .. } = artifact else {
        panic!("expected RustSourceCrate artifact");
    };

    let snapshot = files
        .iter()
        .map(|file| file.contents.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!snapshot.contains("use fol_runtime::memo"));
    assert!(!snapshot.contains("use fol_runtime::std"));
    assert!(!snapshot.contains("rt::echo("));
    assert!(!snapshot.contains("FolSeq"));
    assert!(!snapshot.contains("FolVec"));
}

#[test]
fn model_specific_len_rendering_keeps_runtime_imports_pure() {
    let core_root = temp_root("core_len_emit");
    let core_fixture = write_fixture(
        &core_root,
        concat!(
            "fun[] main(): int = {\n",
            "    var values: arr[int, 3] = {1, 2, 3};\n",
            "    return .len(values);\n",
            "};\n",
        ),
    );
    let core_session = BackendSession::new(lowered_workspace_from_entry_path(&core_fixture));
    let core_artifact = emit_generated_crate_skeleton_for_config(
        &core_session,
        &BackendConfig {
            fol_model: BackendFolModel::Core,
            ..BackendConfig::default()
        },
    )
    .expect("core artifact");
    let BackendArtifact::RustSourceCrate {
        files: core_files, ..
    } = core_artifact
    else {
        panic!("expected RustSourceCrate artifact");
    };
    let core_snapshot = core_files
        .iter()
        .map(|file| file.contents.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(core_snapshot.contains("use fol_runtime::core as rt;"));
    assert!(core_snapshot.contains("rt::len("));
    assert!(!core_snapshot.contains("use fol_runtime::memo"));
    assert!(!core_snapshot.contains("use fol_runtime::std"));

    let mem_root = temp_root("mem_len_emit");
    let mem_fixture = write_fixture(
        &mem_root,
        concat!(
            "fun[] main(): int = {\n",
            "    var values: seq[int] = {1, 2, 3};\n",
            "    return .len(values);\n",
            "};\n",
        ),
    );
    let mem_session = BackendSession::new(lowered_workspace_from_entry_path(&mem_fixture));
    let mem_artifact = emit_generated_crate_skeleton_for_config(
        &mem_session,
        &BackendConfig {
            fol_model: BackendFolModel::Memo,
            ..BackendConfig::default()
        },
    )
    .expect("memo artifact");
    let BackendArtifact::RustSourceCrate {
        files: mem_files, ..
    } = mem_artifact
    else {
        panic!("expected RustSourceCrate artifact");
    };
    let mem_snapshot = mem_files
        .iter()
        .map(|file| file.contents.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(mem_snapshot.contains("use fol_runtime::memo as rt;"));
    assert!(mem_snapshot.contains("rt::len("));
    assert!(!mem_snapshot.contains("use fol_runtime::std"));

    let _ = fs::remove_dir_all(&core_root);
    let _ = fs::remove_dir_all(&mem_root);
}

#[test]
fn generated_crate_writer_materializes_files_under_backend_build_root() {
    let session = BackendSession::new(sample_lowered_workspace());
    let artifact = emit_generated_crate_skeleton(&session).expect("artifact");
    let temp_root = temp_root("write");
    let build_root = prepare_generated_build_dir(&temp_root).expect("build root");

    let crate_root = write_generated_crate(&build_root, &artifact).expect("write crate");

    assert!(crate_root.ends_with(session.workspace_identity().crate_dir_name.as_str()));
    assert!(crate_root.join("Cargo.toml").exists());
    assert!(crate_root.join("src/main.rs").exists());
    assert!(crate_root.join("src/packages/mod.rs").exists());

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn prepare_generated_build_dir_creates_the_expected_backend_root() {
    let temp_root = temp_root("build_root");

    let build_root = prepare_generated_build_dir(&temp_root).expect("prepare build root");

    assert!(build_root.ends_with("fol-backend"));
    assert!(build_root.exists());

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn backend_build_paths_keep_backend_roots_stable() {
    let temp_root = temp_root("paths");

    let paths = backend_build_paths(&temp_root);

    assert_eq!(paths.output_root, temp_root.display().to_string());
    assert!(paths.build_root.ends_with("fol-backend"));
    assert!(paths.bin_root.ends_with("bin"));
    assert!(paths.runtime_root.ends_with("fol-backend/runtime"));
}

#[test]
fn prepare_backend_build_paths_materializes_backend_directories() {
    let temp_root = temp_root("prepared_paths");

    let paths = prepare_backend_build_paths(&temp_root).expect("prepare paths");

    assert!(Path::new(&paths.build_root).exists());
    assert!(Path::new(&paths.bin_root).exists());
    assert!(Path::new(&paths.runtime_root).exists());

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn runtime_source_helpers_default_to_workspace_runtime_layout() {
    let runtime_root = backend_runtime_source_root();
    let manifest_path = backend_runtime_manifest_path();
    let source_entry = backend_runtime_source_entry();

    assert!(runtime_root.ends_with("lang/execution/fol-runtime"));
    assert_eq!(manifest_path, runtime_root.join("Cargo.toml"));
    assert_eq!(source_entry, runtime_root.join("src/lib.rs"));
}

#[test]
fn runtime_source_helpers_honor_explicit_runtime_override_without_mutating_env() {
    let temp_root = temp_root("runtime_override");
    let runtime_root = backend_runtime_source_root_with_override(Some(&temp_root));
    let manifest_path = backend_runtime_manifest_path_with_override(Some(&temp_root));
    let source_entry = backend_runtime_source_entry_with_override(Some(&temp_root));

    assert_eq!(runtime_root, temp_root);
    assert_eq!(manifest_path, temp_root.join("Cargo.toml"));
    assert_eq!(source_entry, temp_root.join("src/lib.rs"));
}

#[test]
fn runtime_build_dir_helpers_keep_profile_scoped_runtime_outputs() {
    let temp_root = temp_root("runtime_dirs");
    let paths = prepare_backend_build_paths(&temp_root).expect("prepare paths");

    let debug_dir = backend_runtime_build_dir(
        &paths,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Debug,
    )
    .expect("debug runtime dir");
    let release_dir = backend_runtime_build_dir(
        &paths,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Release,
    )
    .expect("release runtime dir");
    let prepared_release = prepare_backend_runtime_build_dir(
        &paths,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Release,
    )
    .expect("prepare runtime dir");

    let host = ResolvedTarget::host().unwrap();
    assert!(debug_dir.ends_with(format!("fol-backend/runtime/{}/debug", host.as_str())));
    assert!(release_dir.ends_with(format!("fol-backend/runtime/{}/release", host.as_str())));
    assert_eq!(prepared_release, release_dir);
    assert!(prepared_release.exists());

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn runtime_rustc_command_uses_target_for_cross_builds() {
    let runtime_source = PathBuf::from("/tmp/runtime/src/lib.rs");
    let runtime_build_dir = PathBuf::from("/tmp/runtime/out");
    let command = configure_runtime_rustc_command(
        &runtime_source,
        &runtime_build_dir,
        &ResolvedTarget::resolve("aarch64-macos-gnu").unwrap(),
        BackendBuildProfile::Release,
    )
    .expect("cross-target runtime command");
    let args = command
        .get_args()
        .map(|arg: &std::ffi::OsStr| arg.to_string_lossy().to_string())
        .collect::<Vec<_>>();

    assert!(args
        .windows(2)
        .any(|pair| { pair == ["--target", "aarch64-apple-darwin"] }));
}

#[test]
fn a_windows_target_is_refused_before_the_runtime_is_compiled() {
    // The runtime calls POSIX directly; on Windows it used to fail inside
    // rustc with an unresolved `std::os::unix` path instead of naming why.
    for triple in ["x86_64-pc-windows-gnu", "x86_64-pc-windows-msvc"] {
        let error = configure_runtime_rustc_command(
            &PathBuf::from("/tmp/runtime/src/lib.rs"),
            &PathBuf::from("/tmp/runtime/out"),
            &ResolvedTarget::resolve(triple).unwrap(),
            BackendBuildProfile::Debug,
        )
        .expect_err("a Windows runtime build must be refused");
        assert!(
            error.to_string().contains("supports only Unix targets"),
            "{triple}: {error}"
        );
    }
}

#[test]
fn runtime_rustc_command_uses_concrete_target_for_host_builds() {
    let runtime_source = PathBuf::from("/tmp/runtime/src/lib.rs");
    let runtime_build_dir = PathBuf::from("/tmp/runtime/out");
    let command = configure_runtime_rustc_command(
        &runtime_source,
        &runtime_build_dir,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Debug,
    )
    .expect("host runtime command");
    let args = command
        .get_args()
        .map(|arg: &std::ffi::OsStr| arg.to_string_lossy().to_string())
        .collect::<Vec<_>>();

    let host = ResolvedTarget::host().unwrap();
    assert!(args
        .windows(2)
        .any(|pair| pair == ["--target", host.as_str()]));
}

#[test]
fn generated_crate_rustc_command_uses_target_for_cross_builds() {
    let crate_root = PathBuf::from("/tmp/generated/demo");
    let main_rs = crate_root.join("src/main.rs");
    let runtime_rlib = PathBuf::from("/tmp/runtime/libfol_runtime.rlib");
    let binary_path = crate_root.join("target/app");
    let command = configure_generated_crate_rustc_command(
        &crate_root,
        &main_rs,
        &runtime_rlib,
        &binary_path,
        &ResolvedTarget::resolve("x86_64-linux-gnu").unwrap(),
        BackendBuildProfile::Release,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .expect("generated rustc command");
    let args = command
        .get_args()
        .map(|arg: &std::ffi::OsStr| arg.to_string_lossy().to_string())
        .collect::<Vec<_>>();

    assert!(args
        .windows(2)
        .any(|pair| { pair == ["--target", "x86_64-unknown-linux-gnu"] }));
}

#[test]
fn generated_crate_rustc_command_uses_concrete_target_for_host_builds() {
    let crate_root = PathBuf::from("/tmp/generated/demo");
    let main_rs = crate_root.join("src/main.rs");
    let runtime_rlib = PathBuf::from("/tmp/runtime/libfol_runtime.rlib");
    let binary_path = crate_root.join("target/app");
    let command = configure_generated_crate_rustc_command(
        &crate_root,
        &main_rs,
        &runtime_rlib,
        &binary_path,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Debug,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .expect("generated rustc command");
    let args = command
        .get_args()
        .map(|arg: &std::ffi::OsStr| arg.to_string_lossy().to_string())
        .collect::<Vec<_>>();

    let host = ResolvedTarget::host().unwrap();
    assert!(args
        .windows(2)
        .any(|pair| pair == ["--target", host.as_str()]));
}

#[test]
fn generated_crate_rustc_command_appends_typed_link_argv_without_reparsing() {
    let crate_root = PathBuf::from("/tmp/generated/demo");
    let main_rs = crate_root.join("src/main.rs");
    let runtime_rlib = PathBuf::from("/tmp/runtime/libfol_runtime.rlib");
    let binary_path = crate_root.join("target/app");
    let link_args = vec![
        std::ffi::OsString::from("-L"),
        std::ffi::OsString::from("native=/tmp/provider dir"),
        std::ffi::OsString::from("-C"),
        std::ffi::OsString::from("link-arg=/tmp/provider dir/libone.a"),
        std::ffi::OsString::from("-C"),
        std::ffi::OsString::from("link-arg=/tmp/provider dir/libone.a"),
    ];
    let command = configure_generated_crate_rustc_command_with_args(
        &crate_root,
        &main_rs,
        &runtime_rlib,
        &binary_path,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Debug,
        &link_args,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .expect("generated rustc command with typed native argv");
    let actual = command
        .get_args()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();

    assert_eq!(&actual[actual.len() - link_args.len()..], link_args);
}

#[cfg(unix)]
#[test]
fn generated_crate_rustc_command_preserves_non_utf8_native_argv_units() {
    use std::os::unix::ffi::OsStringExt as _;

    let crate_root = PathBuf::from("/tmp/generated/demo");
    let main_rs = crate_root.join("src/main.rs");
    let runtime_rlib = PathBuf::from("/tmp/runtime/libfol_runtime.rlib");
    let binary_path = crate_root.join("target/app");
    let native = std::ffi::OsString::from_vec(b"link-arg=/tmp/provider-\xff.o".to_vec());
    let link_args = vec![std::ffi::OsString::from("-C"), native];
    let command = configure_generated_crate_rustc_command_with_args(
        &crate_root,
        &main_rs,
        &runtime_rlib,
        &binary_path,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Debug,
        &link_args,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .expect("generated rustc command with non-UTF8 native argv");
    let actual = command
        .get_args()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();

    assert_eq!(&actual[actual.len() - link_args.len()..], link_args);
}

#[test]
fn auxiliary_rustc_command_uses_exact_target_profile_and_dependency_order() {
    let root = temp_root("auxiliary_command");
    let raw_rlib = root.join("out/libfol_test_raw.rlib");
    let anchor = BackendAuxiliaryRustCrate::try_new(
        "fol_test_anchor",
        write_auxiliary_source(
            &root,
            "anchor.rs",
            "#![no_std]\npub fn invoke() -> i32 { fol_test_raw::value() }\n",
        ),
        vec!["fol_test_raw".to_string()],
    )
    .expect("anchor crate");
    let mut dependency_rlibs = BTreeMap::new();
    dependency_rlibs.insert("fol_test_raw".to_string(), raw_rlib.clone());
    let build_dir = root.join("out");
    let target = ResolvedTarget::host().unwrap();
    let command = configure_auxiliary_crate_rustc_command(
        &anchor,
        &build_dir,
        &target,
        BackendBuildProfile::Release,
        &dependency_rlibs,
    )
    .expect("auxiliary rustc command");
    let args = command
        .get_args()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();

    assert!(args
        .windows(2)
        .any(|pair| { pair == [OsString::from("--target"), OsString::from(target.as_str())] }));
    assert!(args.windows(2).any(|pair| {
        pair == [OsString::from("--extern"), {
            let mut assignment = OsString::from("fol_test_raw=");
            assignment.push(raw_rlib.as_os_str());
            assignment
        }]
    }));
    assert!(args
        .windows(2)
        .any(|pair| { pair == [OsString::from("-C"), OsString::from("opt-level=3")] }));
    // Overflow must fault in release exactly as it does in debug: rustc turns
    // its own checks off above opt-level=0, so the flag is carried explicitly.
    assert!(args
        .windows(2)
        .any(|pair| { pair == [OsString::from("-C"), OsString::from("overflow-checks=yes"),] }));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn bundled_auxiliary_archive_excludes_hosted_argv_and_uses_portable_profile() {
    let root = temp_root("auxiliary_archive");
    let raw = BackendAuxiliaryRustCrate::try_new(
        "fol_test_raw",
        write_auxiliary_source(&root, "raw.rs", "#![no_std]\n"),
        vec![],
    )
    .unwrap();
    let path = root.join("libprovider.a");
    let digest = [3; 32];
    let target = ResolvedTarget::resolve("thumbv7em-none-eabi").unwrap();
    let plan_for = |target, argv| {
        BackendAuxiliaryRustPlan::try_new(
            target,
            BackendBuildProfile::Release,
            vec![raw.clone()],
            None,
            argv,
        )
        .unwrap()
    };
    assert!(plan_for(ResolvedTarget::host().unwrap(), vec![])
        .with_bundled_static_archive(path.clone(), digest)
        .is_err());
    assert!(plan_for(target.clone(), vec!["opaque".into()])
        .with_bundled_static_archive(path.clone(), digest)
        .is_err());
    let plan = plan_for(target.clone(), vec![])
        .with_bundled_static_archive(path.clone(), digest)
        .unwrap();
    assert_eq!(
        plan.bundled_static_archive(),
        Some((path.as_path(), digest))
    );
    assert!(plan.final_rustc_argv().is_empty());

    let command = configure_auxiliary_crate_rustc_command(
        &raw,
        &root,
        &target,
        BackendBuildProfile::Release,
        &BTreeMap::new(),
    )
    .unwrap();
    let args = command.get_args().collect::<Vec<_>>();
    for pair in [
        ["--target", "thumbv7em-none-eabi"],
        ["-C", "panic=abort"],
        ["-C", "overflow-checks=yes"],
        ["-C", "opt-level=2"],
    ] {
        assert!(args.windows(2).any(|actual| actual == pair));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn final_rustc_command_adds_exact_anchor_extern_before_opaque_argv() {
    let crate_root = PathBuf::from("/tmp/generated/demo");
    let main_rs = crate_root.join("src/main.rs");
    let runtime_rlib = PathBuf::from("/tmp/runtime/libfol_runtime.rlib");
    let binary_path = crate_root.join("target/app");
    let auxiliary_dir = PathBuf::from("/tmp/auxiliary dir");
    let anchor_rlib = auxiliary_dir.join("libfol_test_anchor.rlib");
    let opaque_argv = vec![
        OsString::from("-C"),
        OsString::from("link-arg=/tmp/provider dir/provider.o"),
        OsString::from("-C"),
        OsString::from("link-arg=/tmp/provider dir/provider.o"),
    ];
    let command = configure_generated_crate_rustc_command_with_auxiliary(
        &crate_root,
        &main_rs,
        &runtime_rlib,
        &binary_path,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Debug,
        "fol_test_anchor",
        &anchor_rlib,
        &auxiliary_dir,
        &opaque_argv,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .expect("generated command with auxiliary entry");
    let args = command
        .get_args()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let mut anchor_assignment = OsString::from("fol_test_anchor=");
    anchor_assignment.push(anchor_rlib.as_os_str());
    let anchor_position = args
        .windows(2)
        .position(|pair| pair == [OsString::from("--extern"), anchor_assignment.clone()])
        .expect("exact two-item anchor extern");

    assert!(anchor_position + 2 <= args.len() - opaque_argv.len());
    assert_eq!(&args[args.len() - opaque_argv.len()..], opaque_argv);
}

#[test]
fn emitted_main_calls_and_black_boxes_validated_auxiliary_entry() {
    let root = temp_root("auxiliary_main");
    let target = ResolvedTarget::host().unwrap();
    let plan = test_auxiliary_plan(&root, target.clone(), BackendBuildProfile::Debug, vec![]);
    let session = BackendSession::new(sample_lowered_workspace());
    let emitted = emit_main_rs_for_config(
        &session,
        &BackendConfig {
            machine_target: target,
            build_profile: BackendBuildProfile::Debug,
            auxiliary_rust_plan: Some(plan),
            ..BackendConfig::default()
        },
    )
    .expect("main with auxiliary entry");

    assert!(emitted
        .contents
        .contains("core::hint::black_box(fol_test_anchor::invoke());"));
    assert!(!emit_main_rs(&session)
        .expect("default main")
        .contents
        .contains("black_box"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn auxiliary_plan_builds_ordered_rlibs_and_runnable_final_binary() {
    let root = temp_root("auxiliary_link");
    let source_root = root.join("auxiliary-sources");
    let output_root = root.join("output");
    let target = ResolvedTarget::host().unwrap();
    let profile = BackendBuildProfile::Debug;
    let plan = test_auxiliary_plan_with_observation(
        &source_root,
        target.clone(),
        profile,
        vec![],
        BackendMainEntryResultObservation::StdoutI32,
    );
    let fixture = write_fixture(
        &root.join("program"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    );
    let session = BackendSession::new(lowered_workspace_from_entry_path(&fixture));
    let artifact = emit_backend_artifact(
        &session,
        &BackendConfig {
            machine_target: target.clone(),
            build_profile: profile,
            mode: BackendMode::BuildArtifact,
            keep_build_dir: true,
            auxiliary_rust_plan: Some(plan.clone()),
            ..BackendConfig::default()
        },
        &output_root,
    )
    .expect("backend build with auxiliary plan");
    let BackendArtifact::CompiledBinary {
        crate_root,
        binary_path,
    } = artifact
    else {
        panic!("expected compiled binary");
    };

    let auxiliary_build_dir = Path::new(&crate_root)
        .join("target")
        .join(target.as_str())
        .join(profile.as_str())
        .join("fol-auxiliary");
    assert!(auxiliary_build_dir.join("libfol_test_raw.rlib").is_file());
    assert!(auxiliary_build_dir
        .join("libfol_test_anchor.rlib")
        .is_file());
    let main_source = fs::read_to_string(Path::new(&crate_root).join("src/main.rs")).unwrap();
    assert!(main_source.contains(
        "let __fol_auxiliary_result: i32 = core::hint::black_box(fol_test_anchor::invoke());"
    ));
    assert!(main_source.contains("println!(\"{}\", __fol_auxiliary_result);"));
    let output = Command::new(binary_path)
        .output()
        .expect("run auxiliary-linked binary");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"42\n");

    // The lower-level API consumes the same exact validated plan.
    let second_root = root.join("second");
    let paths = prepare_backend_build_paths(&second_root).unwrap();
    let generated = emit_generated_crate_skeleton_for_config(
        &session,
        &BackendConfig {
            machine_target: target.clone(),
            build_profile: profile,
            auxiliary_rust_plan: Some(plan.clone()),
            ..BackendConfig::default()
        },
    )
    .unwrap();
    let generated_root = write_generated_crate(Path::new(&paths.build_root), &generated).unwrap();
    assert!(build_generated_crate_with_auxiliary_plan(
        &generated_root,
        &paths,
        &target,
        profile,
        &plan,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .unwrap()
    .is_file());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn stale_or_mismatched_auxiliary_plan_fails_before_backend_output_creation() {
    let root = temp_root("auxiliary_fail_closed");
    let source_root = root.join("sources");
    let output_root = root.join("must-not-exist");
    let target = ResolvedTarget::host().unwrap();
    let plan = test_auxiliary_plan(
        &source_root,
        target.clone(),
        BackendBuildProfile::Debug,
        vec![],
    );
    let session = BackendSession::new(sample_lowered_workspace());
    let mismatch = emit_backend_artifact(
        &session,
        &BackendConfig {
            machine_target: target.clone(),
            build_profile: BackendBuildProfile::Release,
            auxiliary_rust_plan: Some(plan.clone()),
            ..BackendConfig::default()
        },
        &output_root,
    )
    .expect_err("profile mismatch must fail");
    assert!(mismatch
        .message()
        .contains("does not match backend profile"));
    assert!(!output_root.exists());

    fs::remove_file(source_root.join("raw.rs")).unwrap();
    let stale = emit_backend_artifact(
        &session,
        &BackendConfig {
            machine_target: target,
            build_profile: BackendBuildProfile::Debug,
            auxiliary_rust_plan: Some(plan),
            ..BackendConfig::default()
        },
        &output_root,
    )
    .expect_err("removed source must fail");
    assert!(stale.message().contains("is unavailable"));
    assert!(!output_root.exists());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn rustc_runtime_builder_produces_release_runtime_rlib() {
    let temp_root = temp_root("runtime_rlib_release");
    let paths = prepare_backend_build_paths(&temp_root).expect("prepare paths");
    let host = ResolvedTarget::host().unwrap();

    let rlib = build_runtime_rlib_with_rustc(&paths, &host, BackendBuildProfile::Release)
        .expect("build runtime rlib");

    assert!(rlib.exists());
    assert!(rlib.ends_with("libfol_runtime.rlib"));
    assert!(rlib
        .to_string_lossy()
        .contains(&format!("/fol-backend/runtime/{}/release/", host.as_str())));

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn rustc_generated_crate_builder_produces_runnable_release_binary() {
    let session = BackendSession::new(sample_lowered_workspace());
    let artifact = emit_generated_crate_skeleton(&session).expect("artifact");
    let temp_root = temp_root("rustc_generated_release");
    let paths = prepare_backend_build_paths(&temp_root).expect("prepare paths");
    let crate_root =
        write_generated_crate(Path::new(&paths.build_root), &artifact).expect("write crate");
    let host = ResolvedTarget::host().unwrap();

    let binary = build_generated_crate_with_rustc(
        &crate_root,
        &paths,
        &host,
        BackendBuildProfile::Release,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .expect("rustc build");
    let output = Command::new(&binary).output().expect("run rustc binary");

    assert!(binary.exists());
    // The output directory is keyed by product kind as well as target and
    // profile, so a static and a shared library built from one source for one
    // target cannot overwrite each other's intermediate output.
    assert!(binary
        .to_string_lossy()
        .contains(&format!("/target/executable/{}/release/", host.as_str())));
    assert!(output.status.code().is_some());

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn rustc_generated_crate_builder_sanitizes_hyphenated_crate_dir_names() {
    let session = BackendSession::new(sample_lowered_workspace());
    let artifact = emit_generated_crate_skeleton(&session).expect("artifact");
    let temp_root = temp_root("rustc_hyphenated_release");
    let paths = prepare_backend_build_paths(&temp_root).expect("prepare paths");
    let crate_root =
        write_generated_crate(Path::new(&paths.build_root), &artifact).expect("write crate");
    let renamed_root = crate_root
        .parent()
        .expect("crate parent")
        .join("demo-with-hyphen");
    fs::rename(&crate_root, &renamed_root).expect("rename crate root");

    let binary = build_generated_crate_with_rustc(
        &renamed_root,
        &paths,
        &ResolvedTarget::host().unwrap(),
        BackendBuildProfile::Release,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .expect("rustc build");

    assert!(binary.exists());
    assert!(binary.ends_with("demo-with-hyphen"));

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn rustc_and_cargo_drivers_keep_scalar_program_behavior_in_sync() {
    let source = "fun[] main(): int = {\n    return 7;\n};\n";

    let cargo_output = build_and_run_fixture_with_cargo(source);
    let rustc_output = build_and_run_fixture_with_rustc(source);

    assert_eq!(cargo_output.status.code(), rustc_output.status.code());
    assert_eq!(cargo_output.stdout, rustc_output.stdout);
    assert_eq!(cargo_output.stderr, rustc_output.stderr);
}

#[test]
fn rustc_and_cargo_drivers_keep_recoverable_entry_behavior_in_sync() {
    let source = "fun[] main(): int / str = {\n    report \"broken\";\n    return 0;\n};\n";

    let cargo_output = build_and_run_fixture_with_cargo(source);
    let rustc_output = build_and_run_fixture_with_rustc(source);

    assert_eq!(cargo_output.status.code(), rustc_output.status.code());
    assert_eq!(cargo_output.stdout, rustc_output.stdout);
    assert_eq!(cargo_output.stderr, rustc_output.stderr);
}

#[test]
fn rustc_and_cargo_drivers_keep_runtime_helper_behavior_in_sync() {
    let source = concat!(
        "pro[] main(): int = {\n",
        "    var values: seq[int] = {1, 2, 3};\n",
        "    return .echo(.len(values));\n",
        "};\n",
    );

    let cargo_output = build_and_run_fixture_with_cargo(source);
    let rustc_output = build_and_run_fixture_with_rustc(source);

    assert_eq!(cargo_output.status.code(), rustc_output.status.code());
    assert_eq!(cargo_output.stdout, rustc_output.stdout);
    assert_eq!(cargo_output.stderr, rustc_output.stderr);
}

#[test]
fn rustc_backend_build_mode_runs_runtime_helper_programs() {
    let output = build_and_run_fixture(concat!(
        "pro[] main(): int = {\n",
        "    var values: seq[int] = {1, 2, 3};\n",
        "    return .echo(.len(values));\n",
        "};\n",
    ));

    // `main`'s int return is the process exit status.
    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&output.stdout).contains("3"));
}

#[test]
fn emitted_generated_crate_remains_cargo_buildable_in_release_mode() {
    let session = BackendSession::new(sample_lowered_workspace());
    let artifact = emit_generated_crate_skeleton(&session).expect("artifact");
    let temp_root = temp_root("cargo_build");
    let build_root = prepare_generated_build_dir(&temp_root).expect("build root");
    let crate_root = write_generated_crate(&build_root, &artifact).expect("write crate");

    let binary = cargo_build_generated_crate_for_profile(&crate_root, BackendBuildProfile::Release);

    assert!(binary.exists());
    assert!(binary.ends_with(session.workspace_identity().crate_dir_name.as_str()));

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn emitted_generated_crate_remains_cargo_buildable_in_debug_mode() {
    let session = BackendSession::new(sample_lowered_workspace());
    let artifact = emit_generated_crate_skeleton(&session).expect("artifact");
    let temp_root = temp_root("cargo_debug_driver");
    let build_root = prepare_generated_build_dir(&temp_root).expect("build root");
    let crate_root = write_generated_crate(&build_root, &artifact).expect("write crate");

    let binary = cargo_build_generated_crate_for_profile(&crate_root, BackendBuildProfile::Debug);
    assert!(binary.exists());
    assert!(binary.to_string_lossy().contains("/target/debug/"));

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn target_scoped_runtime_and_binary_outputs_use_resolved_machine_target_dirs() {
    let session = BackendSession::new(sample_lowered_workspace());
    let artifact = emit_generated_crate_skeleton(&session).expect("artifact");
    let temp_root = temp_root("cross_target_layout");
    let paths = prepare_backend_build_paths(&temp_root).expect("prepare paths");
    let crate_root =
        write_generated_crate(Path::new(&paths.build_root), &artifact).expect("write crate");
    let machine_target = ResolvedTarget::resolve("x86_64-linux-gnu").unwrap();

    let runtime_dir =
        backend_runtime_build_dir(&paths, &machine_target, BackendBuildProfile::Release)
            .expect("resolved cross-target runtime dir");
    let binary = build_generated_crate_with_rustc(
        &crate_root,
        &paths,
        &machine_target,
        BackendBuildProfile::Release,
        crate::model::BackendProductKind::Executable,
        &[],
    )
    .expect("rustc build");
    let emitted = emit_backend_artifact(
        &session,
        &BackendConfig {
            machine_target,
            mode: BackendMode::BuildArtifact,
            keep_build_dir: true,
            ..BackendConfig::default()
        },
        &temp_root,
    )
    .expect("build artifact");

    assert!(runtime_dir.ends_with("fol-backend/runtime/x86_64-unknown-linux-gnu/release"));
    assert!(binary
        .to_string_lossy()
        .contains("/target/executable/x86_64-unknown-linux-gnu/release/"));
    let BackendArtifact::CompiledBinary { binary_path, .. } = emitted else {
        panic!("expected compiled binary artifact");
    };
    assert!(binary_path.contains("/bin/x86_64-unknown-linux-gnu/"));
    assert!(Path::new(&binary_path).is_file());
    assert!(
        !binary.exists(),
        "publishing must move rustc's closed output rather than copy it from the parent"
    );

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn emit_backend_artifact_honors_emit_source_and_build_artifact_modes() {
    let session = BackendSession::new(sample_lowered_workspace());
    let temp_root = temp_root("modes");

    let emitted = emit_backend_artifact(
        &session,
        &BackendConfig {
            mode: BackendMode::EmitSource,
            ..BackendConfig::default()
        },
        &temp_root,
    )
    .expect("emit source");
    let built = emit_backend_artifact(
        &session,
        &BackendConfig {
            mode: BackendMode::BuildArtifact,
            keep_build_dir: true,
            ..BackendConfig::default()
        },
        &temp_root,
    )
    .expect("build artifact");

    assert!(matches!(emitted, BackendArtifact::RustSourceCrate { .. }));
    assert!(matches!(built, BackendArtifact::CompiledBinary { .. }));

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn emit_backend_artifact_respects_keep_build_dir_and_summary_output() {
    let session = BackendSession::new(sample_lowered_workspace());
    let temp_root = temp_root("keep");
    let artifact = emit_backend_artifact(
        &session,
        &BackendConfig {
            mode: BackendMode::BuildArtifact,
            keep_build_dir: true,
            ..BackendConfig::default()
        },
        &temp_root,
    )
    .expect("build artifact");

    let summary = summarize_emitted_artifact(&artifact);
    let BackendArtifact::CompiledBinary {
        crate_root,
        binary_path,
    } = &artifact
    else {
        panic!("expected compiled artifact");
    };

    assert!(Path::new(crate_root).exists());
    assert!(Path::new(binary_path).exists());
    assert!(summary.contains("compiled backend artifact"));
    assert!(summary.contains("binary="));

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn full_generated_crate_snapshot_stays_stable_after_backend_materialization() {
    let session = BackendSession::new(sample_lowered_workspace());
    let artifact = emit_generated_crate_skeleton(&session).expect("artifact");

    let summary = summarize_emitted_artifact(&artifact);

    assert!(summary.contains("generated Rust crate root="));
    assert!(summary.contains("Cargo.toml"));
    assert!(summary.contains("src/main.rs"));
    assert!(summary.contains("src/packages/pkg__entry__app/root.rs"));
}

#[test]
fn package_module_emission_adds_nested_mod_files_for_deep_namespaces() {
    let fixture_root = temp_root("deep_namespace_layout");
    let app_root = fixture_root.join("app");
    fs::create_dir_all(app_root.join("api/tools/math")).expect("nested namespace root");
    fs::write(
        app_root.join("main.fol"),
        "fun[] main(): int = {\n    return api::tools::math::leaf();\n};\n",
    )
    .expect("app source");
    fs::write(
        app_root.join("api/tools/math/leaf.fol"),
        "fun[] leaf(): int = {\n    return 7;\n};\n",
    )
    .expect("nested source");

    let lowered = lowered_workspace_from_entry_path(&app_root);
    let session = BackendSession::new(lowered);
    let emitted = emit_package_module_shells(&session);

    assert!(emitted
        .iter()
        .any(|file| file.path.ends_with("pkg__entry__app/api/mod.rs")
            && file.contents.contains("pub mod tools;")));
    assert!(emitted.iter().any(
        |file| file.path.ends_with("pkg__entry__app/api/tools/mod.rs")
            && file.contents.contains("pub mod math;")
    ));

    let _ = fs::remove_dir_all(&fixture_root);
}

#[test]
fn rustc_backend_build_mode_runs_multi_package_workspace_programs() {
    let fixture_root = temp_root("workspace_runtime");
    let app_root = fixture_root.join("app");
    let shared_root = fixture_root.join("shared");
    let pkg_root = fixture_root.join("pkg");
    let pkg_std_root = pkg_root.join("std");
    let pkg_math_root = pkg_root.join("math");

    fs::create_dir_all(&app_root).expect("app root");
    fs::create_dir_all(&shared_root).expect("shared root");
    fs::create_dir_all(pkg_std_root.join("fmt")).expect("pkg std root");
    fs::create_dir_all(pkg_math_root.join("src")).expect("pkg math root");
    fs::write(
        app_root.join("main.fol"),
        concat!(
            "use shared: loc = {\"../shared\"};\n",
            "use std: pkg = {\"std\"};\n",
            "use math: pkg = {\"math\"};\n",
            "fun[] main(): int = {\n",
            "    return loc_answer + std::fmt::answer() + math::pkg_answer;\n",
            "};\n",
        ),
    )
    .expect("app source");
    fs::write(
        shared_root.join("lib.fol"),
        "var[exp] loc_answer: int = 2;\n",
    )
    .expect("shared");
    fs::write(
        pkg_std_root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"std\", version = \"0.1.0\" });\n",
            "};\n",
        ),
    )
    .expect("pkg std build");
    fs::write(
        pkg_std_root.join("fmt").join("lib.fol"),
        "fun[exp] answer(): int = {\n    return 3;\n};\n",
    )
    .expect("pkg std source");
    fs::write(
        pkg_math_root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"math\", version = \"0.1.0\" });\n",
            "};\n",
        ),
    )
    .expect("pkg math build");
    fs::write(
        pkg_math_root.join("src").join("lib.fol"),
        "var[exp] pkg_answer: int = 4;\n",
    )
    .expect("pkg math source");

    let output = build_and_run_workspace(
        &app_root.join("main.fol"),
        PackageConfig {
            package_store_root: Some(pkg_root.display().to_string()),
            ..PackageConfig::default()
        },
        ResolverConfig {
            package_store_root: Some(pkg_root.display().to_string()),
            ..ResolverConfig::default()
        },
    );

    assert_eq!(output.status.code(), Some(9));

    let _ = fs::remove_dir_all(&fixture_root);
}

#[test]
fn generated_crate_artifact_file_order_stays_deterministic() {
    let session = BackendSession::new(sample_lowered_workspace());
    let artifact = emit_generated_crate_skeleton(&session).expect("artifact");

    let BackendArtifact::RustSourceCrate { files, .. } = artifact else {
        panic!("expected RustSourceCrate artifact");
    };

    let mut sorted_paths = files
        .iter()
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();
    let original_paths = sorted_paths.clone();
    sorted_paths.sort();

    assert_eq!(original_paths, sorted_paths);
}

#[test]
fn executable_backend_runs_scalar_entry_routines_successfully() {
    let output = build_and_run_fixture("fun[] main(): int = {\n    return 7;\n};\n");

    assert_eq!(output.status.code(), Some(7));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

#[test]
fn executable_backend_handles_recoverable_entry_failure_through_process_outcome() {
    let output = build_and_run_fixture(
        "fun[] main(): int / str = {\n    report \"broken\";\n    return 0;\n};\n",
    );

    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("broken"));
}

#[test]
fn executable_backend_process_adapter_supports_core_and_memo_entries() {
    let core = build_and_run_fixture_for_model(
        "fun[] main(): int / int = {\n    report 9;\n    return 0;\n};\n",
        BackendFolModel::Core,
    );
    let memo = build_and_run_fixture_for_model(
        "fun[] main(): int / str = {\n    report \"memo-failure\";\n    return 0;\n};\n",
        BackendFolModel::Memo,
    );

    assert_eq!(core.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&core.stderr).contains("9"));
    assert_eq!(memo.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&memo.stderr).contains("memo-failure"));
}

#[test]
fn executable_backend_handles_explicit_recoverable_report_between_zero_arg_routines() {
    let output = build_and_run_fixture(concat!(
        "fun[] load(): int / str = {\n",
        "    report \"bad-input\";\n",
        "    return 0;\n",
        "};\n",
        "fun[] main(): int / str = {\n",
        "    return load() || report \"bad-input\";\n",
        "    return 0;\n",
        "};\n",
    ));

    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("bad-input"));
}

#[test]
fn executable_backend_runs_container_length_programs() {
    let output = build_and_run_fixture(concat!(
        "pro[] main(): int = {\n",
        "    var values: seq[int] = {1, 2, 3};\n",
        "    return .echo(.len(values));\n",
        "};\n",
    ));

    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&output.stdout).contains("3"));
}

#[test]
fn executable_backend_runs_echo_programs() {
    let output = build_and_run_fixture("pro[] main(): int = {\n    return .echo(0);\n};\n");

    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("0"));
}

#[test]
fn bare_generic_forwarding_moves_unknowns_but_clones_copy_safe_callers() {
    let source = concat!(
        "fun forward(T)(value: T): T = { return value; };\n",
        "typ Item: rec = { value: int };\n",
        "pro[] main(): int = {\n",
        "    @var owned: Item = { value = 7 };\n",
        "    @var forwarded_owned: Item = forward([mov]owned);\n",
        "    var seed: int = 11;\n",
        "    var pointer: ptr[int] = [ref]seed;\n",
        "    var forwarded_pointer: ptr[int] = forward([mov]pointer);\n",
        "    var scalar: int = 3;\n",
        "    var forwarded_scalar: int = forward(scalar);\n",
        "    return forwarded_owned.value + [drf]forwarded_pointer + scalar + forwarded_scalar;\n",
        "};\n",
    );
    let fixture_root = temp_root("generic_transfer");
    let fixture = write_fixture(&fixture_root, source);
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let package = lowered.entry_package();
    let type_table = lowered.type_table();
    let forward = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "forward")
        .expect("generic forwarding routine");
    let forward_param = forward.params[0];
    let forward_load = forward
        .instructions
        .iter()
        .find(|instruction| {
            matches!(
                instruction.kind,
                fol_lower::LoweredInstrKind::LoadLocal { local }
                    if local == forward_param
            )
        })
        .expect("forwarding routine should load its parameter");
    let rendered_forward_load = crate::render_core_instruction_in_workspace(
        Some(&lowered),
        &package.identity,
        type_table,
        forward,
        forward_load,
    )
    .expect("render generic forwarding load");
    assert!(
        !rendered_forward_load.contains(".clone()"),
        "an unknown generic local must move rather than deep-clone: {rendered_forward_load}"
    );

    let main = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine");
    for (name, should_move) in [("owned", true), ("pointer", true), ("scalar", false)] {
        let source_local = main
            .locals
            .iter_with_ids()
            .find_map(|(local_id, local)| (local.name.as_deref() == Some(name)).then_some(local_id))
            .unwrap_or_else(|| panic!("caller local '{name}'"));
        let rendered_loads = main
            .instructions
            .iter()
            .filter(|instruction| {
                matches!(
                    instruction.kind,
                    fol_lower::LoweredInstrKind::LoadLocal { local }
                        if local == source_local
                )
            })
            .map(|instruction| {
                crate::render_core_instruction_in_workspace(
                    Some(&lowered),
                    &package.identity,
                    type_table,
                    main,
                    instruction,
                )
                .expect("render caller load")
            })
            .collect::<Vec<_>>();
        assert!(!rendered_loads.is_empty(), "caller should load '{name}'");
        assert!(
            rendered_loads
                .iter()
                .all(|rendered| rendered.contains("std::mem::take") == should_move),
            "caller transfer policy for '{name}' was wrong: {rendered_loads:#?}"
        );
    }

    let output = build_and_run_fixture(source);
    let _ = fs::remove_dir_all(&fixture_root);
    assert_eq!(
        output.status.code(),
        Some(24),
        "owned, pointer, and scalar generic forwarding should build and run: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn executable_backend_preserves_move_only_mux_identity_when_forwarded() {
    let output = build_and_run_fixture(concat!(
        "typ Counter: rec = { marker: ptr[int], value: int };\n",
        "pro[] update(counter: mux[Counter]): int = {\n",
        "    counter.lock();\n",
        "    counter.value = 42;\n",
        "    counter.unlock();\n",
        "    return 0;\n",
        "};\n",
        "pro[] forward(counter: mux[Counter]): int = {\n",
        "    update(counter);\n",
        "    counter.lock();\n",
        "    var value: int = counter.value;\n",
        "    counter.unlock();\n",
        "    return value;\n",
        "};\n",
        "pro[] main(): int = {\n",
        "    var seed: int = 7;\n",
        "    var marker: ptr[int] = [ref]seed;\n",
        "    var counter: Counter = { marker = [mov]marker, value = 1 };\n",
        "    return .echo(forward([mov]counter));\n",
        "};\n",
    ));

    assert_eq!(
        output.status.code(),
        Some(42),
        "forwarding a move-only mux[T] value should build and run: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n");
}

#[test]
fn executable_backend_reinitializes_move_only_aggregates_in_loops() {
    let output = build_and_run_fixture(concat!(
        "typ Holder: rec = { pointer: ptr[int] };\n",
        "pro[] main(): int = {\n",
        "    var[mut] total: int = 0;\n",
        "    for (value in {1, 2}) {\n",
        "        var pointer: ptr[int] = [ref]value;\n",
        "        var holder: Holder = { pointer = [mov]pointer };\n",
        "        total = total + value;\n",
        "    };\n",
        "    return .echo(total);\n",
        "};\n",
    ));

    assert_eq!(
        output.status.code(),
        Some(3),
        "move-only aggregates should reinitialize on every loop iteration: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "3\n");
}

#[test]
fn executable_backend_std_tier_main_runs_hosted_entry_after_runtime_move() {
    let fixture_root = temp_root("std_hosted_entry");
    let fixture = write_fixture(
        &fixture_root,
        concat!(
            "pro[] main(): int = {\n",
            "    var shown: str = .echo(\"std-hosted\");\n",
            "    return 0;\n",
            "};\n",
        ),
    );
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);
    let artifact = emit_backend_artifact(
        &session,
        &BackendConfig {
            mode: BackendMode::BuildArtifact,
            keep_build_dir: true,
            fol_model: BackendFolModel::Std,
            ..BackendConfig::default()
        },
        &fixture_root,
    )
    .expect("backend std-tier artifact");
    let BackendArtifact::CompiledBinary {
        binary_path,
        crate_root: emitted_crate_root,
    } = artifact
    else {
        panic!("expected compiled binary artifact");
    };
    let main_rs = fs::read_to_string(Path::new(&emitted_crate_root).join("src/main.rs"))
        .expect("generated main.rs");
    let output = Command::new(&binary_path)
        .output()
        .expect("run emitted std binary");
    let _ = fs::remove_dir_all(&fixture_root);

    assert!(main_rs.contains("use fol_runtime::std as rt;"));
    assert!(main_rs.contains("use fol_runtime::std as rt_model;"));
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("std-hosted"));
}

#[test]
fn executable_backend_runs_check_programs() {
    let output = build_and_run_fixture(concat!(
        "fun[] load(): int / str = {\n",
        "    report \"broken\";\n",
        "    return 0;\n",
        "};\n",
        "fun[] main(): int = {\n",
        "    when(check(load())) {\n",
        "        case(true) { return 1; }\n",
        "        * { return 0; }\n",
        "    }\n",
        "};\n",
    ));

    // `check` saw the reported failure, so `main` returned 1 — and that IS
    // the process exit status.
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn executable_backend_runs_pipe_or_fallback_programs() {
    let output = build_and_run_fixture(concat!(
        "fun[] load(): int / str = {\n",
        "    report \"broken\";\n",
        "    return 0;\n",
        "};\n",
        "fun[] main(): int = {\n",
        "    return load() || 9;\n",
        "};\n",
    ));

    assert_eq!(output.status.code(), Some(9));
}

#[test]
fn executable_backend_runs_across_loc_std_and_pkg_package_graphs() {
    let fixture_root = temp_root("workspace_graphs");
    let app_root = fixture_root.join("app");
    let shared_root = fixture_root.join("shared");
    let pkg_root = fixture_root.join("pkg");
    let pkg_std_root = pkg_root.join("std");
    let pkg_math_root = pkg_root.join("math");

    fs::create_dir_all(&app_root).expect("app root");
    fs::create_dir_all(&shared_root).expect("shared root");
    fs::create_dir_all(pkg_std_root.join("fmt")).expect("pkg std root");
    fs::create_dir_all(pkg_math_root.join("src")).expect("pkg math root");

    fs::write(
        app_root.join("main.fol"),
        concat!(
            "use shared: loc = {\"../shared\"};\n",
            "use std: pkg = {\"std\"};\n",
            "use math: pkg = {\"math\"};\n",
            "fun[] main(): int = {\n",
            "    return loc_answer + std::fmt::answer() + math::pkg_answer;\n",
            "};\n",
        ),
    )
    .expect("app source");
    fs::write(
        shared_root.join("lib.fol"),
        "var[exp] loc_answer: int = 2;\n",
    )
    .expect("shared");
    fs::write(
        pkg_std_root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"std\", version = \"0.1.0\" });\n",
            "};\n",
        ),
    )
    .expect("pkg std build");
    fs::write(
        pkg_std_root.join("fmt").join("lib.fol"),
        "fun[exp] answer(): int = {\n    return 3;\n};\n",
    )
    .expect("pkg std source");
    fs::write(
        pkg_math_root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"math\", version = \"0.1.0\" });\n",
            "};\n",
        ),
    )
    .expect("pkg math build");
    fs::write(
        pkg_math_root.join("src").join("lib.fol"),
        "var[exp] pkg_answer: int = 4;\n",
    )
    .expect("pkg math source");

    let output = build_and_run_workspace(
        &app_root.join("main.fol"),
        PackageConfig {
            package_store_root: Some(pkg_root.display().to_string()),
            ..PackageConfig::default()
        },
        ResolverConfig {
            package_store_root: Some(pkg_root.display().to_string()),
            ..ResolverConfig::default()
        },
    );

    let _ = fs::remove_dir_all(&fixture_root);

    assert_eq!(output.status.code(), Some(9));
}

#[test]
fn backend_emit_accepts_quoted_loc_imports_through_the_full_workspace_chain() {
    let fixture_root = temp_root("quoted_loc_workspace");
    let app_root = fixture_root.join("app");
    let shared_root = fixture_root.join("shared");

    fs::create_dir_all(&app_root).expect("app root");
    fs::create_dir_all(&shared_root).expect("shared root");
    fs::write(
        app_root.join("main.fol"),
        concat!(
            "use shared: loc = {\"../shared\"};\n",
            "fun[] main(): int = {\n",
            "    return shared::answer;\n",
            "};\n",
        ),
    )
    .expect("app source");
    fs::write(shared_root.join("lib.fol"), "var[exp] answer: int = 7;\n").expect("shared source");

    let output = build_and_run_workspace(
        &app_root.join("main.fol"),
        PackageConfig::default(),
        ResolverConfig::default(),
    );

    let _ = fs::remove_dir_all(&fixture_root);

    assert_eq!(
        output.status.code(),
        Some(7),
        "Quoted loc imports should survive parse, resolve, lower, typecheck, and backend emit"
    );
}

#[test]
fn backend_emit_accepts_quoted_pkg_imports_through_the_full_workspace_chain() {
    let fixture_root = temp_root("quoted_pkg_workspace");
    let app_root = fixture_root.join("app");
    let pkg_root = fixture_root.join("pkg");
    let json_root = pkg_root.join("json");

    fs::create_dir_all(&app_root).expect("app root");
    fs::create_dir_all(json_root.join("src")).expect("pkg root");
    fs::write(
        app_root.join("main.fol"),
        concat!(
            "use json: pkg = {\"json\"};\n",
            "fun[] main(): int = {\n",
            "    return json::answer;\n",
            "};\n",
        ),
    )
    .expect("app source");
    fs::write(
        json_root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"json\", version = \"0.1.0\" });\n",
            "};\n",
        ),
    )
    .expect("pkg build");
    fs::write(json_root.join("src/lib.fol"), "var[exp] answer: int = 9;\n").expect("pkg source");

    let output = build_and_run_workspace(
        &app_root.join("main.fol"),
        PackageConfig {
            package_store_root: Some(pkg_root.display().to_string()),
            ..PackageConfig::default()
        },
        ResolverConfig {
            package_store_root: Some(pkg_root.display().to_string()),
            ..ResolverConfig::default()
        },
    );

    let _ = fs::remove_dir_all(&fixture_root);

    assert_eq!(
        output.status.code(),
        Some(9),
        "Quoted pkg imports should survive parse, resolve, lower, typecheck, and backend emit"
    );
}

#[test]
fn perf2_codegen_avoids_redundant_clones_and_uses_linear_set_walk() {
    let fixture_root = temp_root("perf2_codegen");
    let fixture = write_fixture(
        &fixture_root,
        concat!(
            "typ Tag: ent = { con Text: str; con Num: int };\n",
            "fun[] sum_vec(): int = {\n",
            "    var items: vec[str] = { \"a\", \"bb\", \"ccc\" };\n",
            "    var[mut] total: int = 0;\n",
            "    each (x in items) {\n",
            "        total = total + .len(x);\n",
            "    };\n",
            "    return total;\n",
            "};\n",
            "fun[] sum_set(): int = {\n",
            "    var nums: set[int] = { 1 };\n",
            "    var[mut] total: int = 0;\n",
            "    each (n in nums) {\n",
            "        total = total + n;\n",
            "    };\n",
            "    return total;\n",
            "};\n",
            "fun[] str_ops(a: str, b: str): str = {\n",
            "    if (a == b) {\n",
            "        return a + b;\n",
            "    };\n",
            "    return b + a;\n",
            "};\n",
            "fun[] match_entry(s: str): int = {\n",
            "    var t: Tag = Tag::Text(s);\n",
            "    when (t) {\n",
            "        is(Tag::Text(v)) { return .len(v); }\n",
            "        * { return 0; }\n",
            "    };\n",
            "};\n",
            "fun[] main(): int = {\n",
            "    return sum_vec() + sum_set() + .len(str_ops(\"hi\", \"yo\")) + match_entry(\"abc\");\n",
            "};\n",
        ),
    );
    let lowered = lowered_workspace_from_entry_path(&fixture);
    let session = BackendSession::new(lowered);
    let BackendArtifact::RustSourceCrate { files, .. } =
        emit_generated_crate_skeleton(&session).expect("emit crate")
    else {
        panic!("expected RustSourceCrate");
    };
    let rust_source: String = files
        .iter()
        .map(|f| f.contents.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = fs::remove_dir_all(&fixture_root);

    assert!(
        rust_source.contains("rt::FolSetWalk::new()"),
        "set each loop must emit FolSetWalk instead of O(N^2) index_set:\n{rust_source}"
    );
    let sum_vec_fn = rust_source
        .split("fn r__")
        .find(|part| part.contains("__sum_vec("))
        .expect("sum_vec routine should be emitted");
    assert!(
        !sum_vec_fn.contains("items.clone()"),
        "read-only local vec each loop must not clone items:\n{sum_vec_fn}"
    );
    let str_ops_fn = rust_source
        .split("fn r__")
        .find(|part| part.contains("__str_ops("))
        .expect("str_ops routine should be emitted");
    assert!(
        !str_ops_fn.contains("a.clone() == ") && !str_ops_fn.contains("== b.clone()"),
        "string comparison must not clone operands:\n{str_ops_fn}"
    );
    assert!(
        str_ops_fn.contains("+ &l__"),
        "string concat RHS must borrow &rhs without cloning:\n{str_ops_fn}"
    );
    let match_fn = rust_source
        .split("fn r__")
        .find(|part| part.contains("__match_entry("))
        .expect("match_entry routine should be emitted");
    assert!(
        !match_fn.contains("__fol_payload.clone()"),
        "dead single-block entry match must move payload without cloning:\n{match_fn}"
    );
}

#[test]
fn perf2_mutating_local_vec_in_each_preserves_snapshot_semantics() {
    let output = build_and_run_fixture(concat!(
        "fun[] main(): int = {\n",
        "    var[mut] items: vec[int] = { 1, 2, 3 };\n",
        "    var[mut] count: int = 0;\n",
        "    each (x in items) {\n",
        "        count = count + x;\n",
        "        items.push(10);\n",
        "    };\n",
        "    return count + .len(items);\n",
        "};\n",
    ));
    assert_eq!(output.status.code(), Some(12));
}

#[test]
fn qualified_generic_entry_constructor_and_call_compile_and_run() {
    let fixture_root = temp_root("qualified_generic_entry_ctor");
    let sub_dir = fixture_root.join("sub");
    fs::create_dir_all(&sub_dir).expect("create sub dir");
    fs::write(
        sub_dir.join("opt.fol"),
        concat!(
            "typ[exp] Opt(T): ent = {\n",
            "    con Some: T;\n",
            "    con None;\n",
            "};\n",
            "fun[exp] id(T)(x: T): T = {\n",
            "    return x;\n",
            "};\n",
        ),
    )
    .expect("write sub/opt.fol");
    fs::write(
        fixture_root.join("main.fol"),
        concat!(
            "fun[] main(): int = {\n",
            "    var wrapped: sub::Opt[int] = sub::Opt::Some::[int](41);\n",
            "    when (wrapped) {\n",
            "        is (sub::Opt::Some(v)) { return v + sub::id::[int](1); }\n",
            "        * { return 0; }\n",
            "    };\n",
            "};\n",
        ),
    )
    .expect("write main.fol");
    let lowered = lowered_workspace_from_entry_path(&fixture_root);
    let session = BackendSession::new(lowered);
    let out_root = temp_root("qualified_generic_entry_ctor_out");
    let emitted = emit_backend_artifact(
        &session,
        &BackendConfig {
            mode: BackendMode::BuildArtifact,
            ..BackendConfig::default()
        },
        &out_root,
    )
    .expect("build qualified generic entry constructor binary");
    let BackendArtifact::CompiledBinary { binary_path, .. } = emitted else {
        panic!("expected CompiledBinary");
    };
    let output = std::process::Command::new(&binary_path)
        .output()
        .expect("run compiled binary");
    let _ = fs::remove_dir_all(&fixture_root);
    let _ = fs::remove_dir_all(&out_root);
    assert_eq!(output.status.code(), Some(42));
}

#[test]
fn direct_fin_key_val_map_finalizes_both_keys_and_values() {
    let output = build_and_run_fixture(concat!(
        "typ FinKey()(fin): rec = { id: int };\n",
        "pro (FinKey)finalize(): non = {\n",
        "    .echo(self.id * 100);\n",
        "    return;\n",
        "};\n",
        "typ FinVal()(fin): rec = { id: int };\n",
        "pro (FinVal)finalize(): non = {\n",
        "    .echo(self.id);\n",
        "    return;\n",
        "};\n",
        "pro[] run_direct(): non = {\n",
        "    var m: map[FinKey, FinVal] = {{ { id = 1 }, { id = 2 } }, { { id = 3 }, { id = 4 } }};\n",
        "    return;\n",
        "};\n",
        "pro[] main(): int = {\n",
        "    run_direct();\n",
        "    return 0;\n",
        "};\n",
    ));
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines, vec!["100", "2", "300", "4"]);
}

#[test]
fn record_field_fin_key_val_map_finalizes_both_keys_and_values() {
    let output = build_and_run_fixture(concat!(
        "typ FinKey()(fin): rec = { id: int };\n",
        "pro (FinKey)finalize(): non = {\n",
        "    .echo(self.id * 100);\n",
        "    return;\n",
        "};\n",
        "typ FinVal()(fin): rec = { id: int };\n",
        "pro (FinVal)finalize(): non = {\n",
        "    .echo(self.id);\n",
        "    return;\n",
        "};\n",
        "typ Holder: rec = {\n",
        "    items: map[FinKey, FinVal];\n",
        "};\n",
        "pro[] run_holder(): non = {\n",
        "    var h: Holder = { items = {{ { id = 2 }, { id = 5 } }, { { id = 4 }, { id = 7 } }} };\n",
        "    return;\n",
        "};\n",
        "pro[] main(): int = {\n",
        "    run_holder();\n",
        "    return 0;\n",
        "};\n",
    ));
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines, vec!["200", "5", "400", "7"]);
}
