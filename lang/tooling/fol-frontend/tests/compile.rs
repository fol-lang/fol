use fol_frontend::{
    build_workspace_with_config, check_workspace, check_workspace_with_config, emit_lowered,
    run_command_from_args_in_dir, run_from_args_with_io, run_workspace, run_workspace_with_config,
    test_workspace, test_workspace_with_config, FrontendArtifactKind, FrontendConfig,
    FrontendWorkspace, PackageRoot, WorkspaceRoot,
};
use std::fs;
use std::path::Path;
use std::process::Command;

fn semantic_bin_build() -> String {
    [
        "pro[] build(): non = {\n",
        "    var build = .build();\n",
        "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
        "    var graph = build.graph();\n",
        "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
        "    graph.install(app);\n",
        "    graph.add_run(app);\n",
        "    graph.add_test({ name = \"app_test\", root = \"src/main.fol\" });\n",
        "};\n",
    ]
    .concat()
}

fn semantic_lib_build(name: &str) -> String {
    format!(
        concat!(
            "pro[] build(): non = {{\n",
            "    var build = .build();\n",
            "    build.meta({{ name = \"{name}\", version = \"0.1.0\" }});\n",
            "    var graph = build.graph();\n",
            "    var lib = graph.add_static_lib({{ name = \"{name}\", root = \"src/lib.fol\" }});\n",
            "    graph.install(lib);\n",
            "}};\n",
        ),
        name = name
    )
}

fn temp_root(label: &str) -> fol_testkit::TempFixture {
    fol_testkit::TempFixture::new(&format!("fol_frontend_compile_{label}"))
}

fn host_machine_target() -> String {
    FrontendConfig::host_rust_target_triple()
        .expect("host target triple should be known")
        .to_string()
}

fn non_host_machine_target() -> String {
    if FrontendConfig::host_rust_target_triple() == Some("aarch64-apple-darwin") {
        "x86_64-unknown-linux-gnu".to_string()
    } else {
        "aarch64-apple-darwin".to_string()
    }
}

fn sample_workspace(root: &Path) -> FrontendWorkspace {
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).expect("should create source tree");
    fs::write(app.join("build.fol"), semantic_bin_build()).expect("should write build file");
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .expect("should write main");

    FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    }
}

#[test]
fn check_command_round_trips_workspace_members_through_public_api() {
    let root = temp_root("check");
    let workspace = sample_workspace(&root);

    let result = check_workspace(&workspace).expect("check should succeed");

    assert_eq!(result.command, "check");
    assert_eq!(result.artifacts.len(), 1);
    assert_eq!(result.artifacts[0].kind, FrontendArtifactKind::PackageRoot);

    fs::remove_dir_all(root).ok();
}

#[test]
fn locked_check_build_run_and_test_use_existing_lockfile() {
    let root = temp_root("locked_workflow");
    let app = root.join("app");
    let remote = root.join("remote-logtiny");
    create_git_package_repo(&remote, "logtiny", "0.1.0");
    create_app_with_git_dep(&app, &remote);
    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: Some(root.join(".fol/pkg")),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    fol_frontend::fetch_workspace(&workspace).expect("initial fetch should succeed");
    assert!(root.join(".fol/pkg/logtiny/build.fol").is_file());
    let locked = FrontendConfig {
        locked_fetch: true,
        ..FrontendConfig::default()
    };

    assert!(check_workspace_with_config(&workspace, &locked).is_ok());
    assert!(build_workspace_with_config(&workspace, &locked).is_ok());
    assert!(run_workspace_with_config(&workspace, &locked).is_ok());
    assert!(test_workspace_with_config(&workspace, &locked).is_ok());

    fs::remove_dir_all(root).ok();
}

fn create_app_with_git_dep(app: &Path, remote: &Path) {
    fs::create_dir_all(app.join("src")).expect("should create app package");
    fs::write(
        app.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"app\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"logtiny\", source = \"git\", target = \"git+file://{}\" }});\n",
                "    var graph = build.graph();\n",
                "    var app = graph.add_exe({{ name = \"app\", root = \"src/main.fol\" }});\n",
                "    graph.install(app);\n",
                "    graph.add_run(app);\n",
                "    graph.add_test({{ name = \"app_test\", root = \"src/main.fol\" }});\n",
                "}};\n",
            ),
            remote.display()
        ),
    )
    .expect("should write app build");
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .expect("should write app source");
}

fn create_git_package_repo(root: &Path, name: &str, version: &str) {
    fs::create_dir_all(root.join("src")).expect("package repo should be creatable");
    fs::write(
        root.join("build.fol"),
        semantic_lib_build(name).replace("0.1.0", version),
    )
    .expect("package build should be writable");
    fs::write(root.join("src/lib.fol"), "var[exp] level: int = 1;\n")
        .expect("package source should be writable");
    git(root, &["init"]);
    git(root, &["config", "user.name", "FOL"]);
    git(root, &["config", "user.email", "fol@example.com"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "init"]);
}

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(root)
        .status()
        .expect("git command should run");
    assert!(status.success(), "git {:?} should succeed", args);
}

#[test]
fn build_command_reports_build_directory_and_binary_through_public_api() {
    let root = temp_root("build");
    let workspace = sample_workspace(&root);

    let result = build_workspace_with_config(
        &workspace,
        &FrontendConfig {
            keep_build_dir: true,
            ..FrontendConfig::default()
        },
    )
    .expect("build should succeed");

    assert_eq!(result.command, "build");
    assert_eq!(result.artifacts.len(), 3);
    assert_eq!(result.artifacts[0].kind, FrontendArtifactKind::BuildRoot);
    assert_eq!(
        result.artifacts[1].kind,
        FrontendArtifactKind::BuildDirectory
    );
    assert_eq!(result.artifacts[2].kind, FrontendArtifactKind::Binary);
    assert!(result.summary.contains("install_prefix="));
    assert!(result.summary.contains("outputs=2"));
    assert!(result.artifacts[2]
        .path
        .as_ref()
        .expect("binary path should exist")
        .is_file());

    fs::remove_dir_all(root).ok();
}

#[test]
fn build_command_scopes_binary_outputs_by_selected_target() {
    let root = temp_root("target_layout");
    let workspace = sample_workspace(&root);
    let config = FrontendConfig {
        build_target_override: Some(host_machine_target()),
        ..FrontendConfig::default()
    };

    let result = build_workspace_with_config(&workspace, &config).expect("build should succeed");
    let binary = result
        .artifacts
        .iter()
        .find(|artifact| artifact.kind == FrontendArtifactKind::Binary)
        .and_then(|artifact| artifact.path.as_ref())
        .expect("binary path should exist");

    assert!(
        binary
            .display()
            .to_string()
            .contains(&format!("/bin/{}/", host_machine_target())),
        "{}",
        binary.display()
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn build_command_summary_surfaces_install_prefix_and_outputs() {
    let root = temp_root("build_summary");
    let workspace = sample_workspace(&root);

    let result = build_workspace_with_config(
        &workspace,
        &FrontendConfig {
            keep_build_dir: true,
            ..FrontendConfig::default()
        },
    )
    .expect("build should succeed");

    assert!(result.summary.contains(&format!(
        "install_prefix={}",
        workspace.install_prefix.display()
    )));
    assert!(result.summary.contains("outputs=2"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn run_command_executes_single_workspace_members_through_public_api() {
    let root = temp_root("run");
    let workspace = sample_workspace(&root);

    let result = run_workspace(&workspace).expect("run should succeed");

    assert_eq!(result.command, "run");
    assert_eq!(result.artifacts.len(), 1);
    assert_eq!(result.artifacts[0].kind, FrontendArtifactKind::Binary);

    fs::remove_dir_all(root).ok();
}

#[test]
fn run_command_rejects_non_host_targets_through_public_api() {
    let root = temp_root("run_cross_target");
    let workspace = sample_workspace(&root);
    let config = FrontendConfig {
        build_target_override: Some(non_host_machine_target()),
        ..FrontendConfig::default()
    };

    let error = run_workspace_with_config(&workspace, &config).unwrap_err();

    assert!(error
        .to_string()
        .contains("run command cannot execute target"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn test_command_traverses_all_runnable_workspace_members_through_public_api() {
    let root = temp_root("test_workspace");
    let app = sample_workspace(&root);
    let tools_root = root.join("tools");
    let tools_src = tools_root.join("src");
    fs::create_dir_all(&tools_src).expect("should create tools source tree");
    fs::write(
        tools_root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"tools\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({ name = \"tools\", root = \"src/main.fol\" });\n",
            "    graph.install(app);\n",
            "    graph.add_run(app);\n",
            "    graph.add_test({ name = \"tools_test\", root = \"src/main.fol\" });\n",
            "};\n",
        ),
    )
    .expect("should write tools build");
    fs::write(
        tools_src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .expect("should write tools main");

    let workspace = FrontendWorkspace {
        members: vec![app.members[0].clone(), PackageRoot::new(tools_root)],
        ..app
    };

    let result = test_workspace(&workspace).expect("workspace test should succeed");

    assert_eq!(result.command, "test");
    assert_eq!(
        result.summary,
        "tested 2 workspace package(s) (capability_mode=memo, bundled_std=0/2)"
    );
    assert_eq!(result.artifacts.len(), 2);
    assert!(result
        .artifacts
        .iter()
        .all(|artifact| artifact.kind == FrontendArtifactKind::Binary));

    fs::remove_dir_all(root).ok();
}

#[test]
fn test_command_rejects_non_host_targets_through_public_api() {
    let root = temp_root("test_cross_target");
    let workspace = sample_workspace(&root);
    let config = FrontendConfig {
        build_target_override: Some(non_host_machine_target()),
        ..FrontendConfig::default()
    };

    let error = test_workspace_with_config(&workspace, &config).unwrap_err();

    assert!(error
        .to_string()
        .contains("test command cannot execute target"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn emit_lowered_command_reports_snapshot_paths_through_public_api() {
    let root = temp_root("emit_lowered");
    let workspace = sample_workspace(&root);

    let result = emit_lowered(&workspace).expect("emit lowered should succeed");

    assert_eq!(result.command, "emit lowered");
    assert_eq!(result.artifacts.len(), 2);
    assert_eq!(result.artifacts[0].kind, FrontendArtifactKind::BuildRoot);
    assert_eq!(
        result.artifacts[1].kind,
        FrontendArtifactKind::LoweredSnapshot
    );
    assert!(result.artifacts[1]
        .path
        .as_ref()
        .expect("snapshot path should exist")
        .is_file());

    fs::remove_dir_all(root).ok();
}

#[test]
fn direct_file_or_folder_compilation_is_code_subcommand_owned() {
    let root = temp_root("direct_compile");
    let workspace = sample_workspace(&root);
    let entry_file = workspace.members[0].root.join("src/main.fol");

    let (_, built) = run_command_from_args_in_dir(
        [
            "fol",
            "code",
            "build",
            entry_file.to_string_lossy().as_ref(),
        ],
        &root,
    )
    .expect("direct package compile should succeed");
    let (_, emitted) = run_command_from_args_in_dir(
        [
            "fol",
            "code",
            "emit",
            "lowered",
            entry_file.to_string_lossy().as_ref(),
        ],
        &root,
    )
    .expect("direct emit lowered should succeed");

    assert_eq!(built.command, "build");
    assert!(built
        .artifacts
        .iter()
        .any(|artifact| artifact.kind == FrontendArtifactKind::Binary));
    assert_eq!(emitted.command, "emit lowered");
    assert!(emitted
        .artifacts
        .iter()
        .any(|artifact| artifact.kind == FrontendArtifactKind::LoweredSnapshot));

    fs::remove_dir_all(root).ok();
}

fn direct_json_check(path: &Path) -> fol_json::Value {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let path = path.to_string_lossy().to_string();

    let code = run_from_args_with_io(
        ["fol", "--json", "code", "check", path.as_str()],
        &mut stdout,
        &mut stderr,
    );

    assert_eq!(code, 1, "invalid direct source should fail");
    assert!(stdout.is_empty(), "JSON errors belong on stderr");
    fol_json::from_slice(&stderr).unwrap_or_else(|error| {
        panic!(
            "direct JSON diagnostic should remain valid JSON: {error}; stderr={} ",
            String::from_utf8_lossy(&stderr)
        )
    })
}

#[test]
fn grouped_direct_json_preserves_ownership_code_and_location() {
    let root = temp_root("direct_json_ownership");
    fs::create_dir_all(&root).expect("should create direct source root");
    let source = root.join("main.fol");
    fs::write(
        &source,
        concat!(
            "fun[] main(): int = {\n",
            "    @var owner: int = 3;\n",
            "    @var moved: int = [mov]owner;\n",
            "    return owner;\n",
            "};\n",
        ),
    )
    .expect("should write ownership failure");

    let json = direct_json_check(&source);
    let diagnostic = &json["diagnostics"][0];

    assert_eq!(diagnostic["code"], "O1001");
    assert_eq!(
        diagnostic["location"]["file"],
        source.to_string_lossy().as_ref()
    );
    assert_eq!(diagnostic["location"]["line"], 4);
    assert!(diagnostic["location"]["column"].as_u64().is_some());
    assert!(json["diagnostics"]
        .as_array()
        .expect("diagnostics should be an array")
        .iter()
        .all(|item| item["code"] != "F1004"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn grouped_direct_json_preserves_type_code_and_location() {
    let root = temp_root("direct_json_type");
    fs::create_dir_all(&root).expect("should create direct source root");
    let source = root.join("main.fol");
    fs::write(
        &source,
        concat!(
            "typ Counter: rec = {\n",
            "    total: int;\n",
            "    flag: bol = 7\n",
            "};\n",
            "fun[] main(): int = {\n",
            "    var c: Counter = { total = 3 };\n",
            "    return c.total;\n",
            "};\n",
        ),
    )
    .expect("should write type failure");

    let json = direct_json_check(&source);
    let diagnostic = &json["diagnostics"][0];

    assert_eq!(diagnostic["code"], "T1003");
    assert_eq!(
        diagnostic["location"]["file"],
        source.to_string_lossy().as_ref()
    );
    assert_eq!(diagnostic["location"]["line"], 1);
    assert!(diagnostic["location"]["column"].as_u64().is_some());
    assert!(json["diagnostics"]
        .as_array()
        .expect("diagnostics should be an array")
        .iter()
        .all(|item| item["code"] != "F1004"));

    fs::remove_dir_all(root).ok();
}

/// A package whose build program is `body` over a library and a program.
fn two_product_package(label: &str, body: &str) -> fol_testkit::TempFixture {
    let root = temp_root(label);
    fs::create_dir_all(root.join("src")).unwrap();
    let build = format!(
        "pro[] build(): non = {{\n\
         \x20   var build = .build();\n\
         \x20   build.meta({{ name = \"same\", version = \"0.1.0\" }});\n\
         \x20   var graph = build.graph();\n\
         {body}\
         \x20   return;\n\
         }};\n"
    );
    fs::write(root.join("build.fol"), build).unwrap();
    fs::write(
        root.join("src/lib.fol"),
        "fun[exp] add(a: int, b: int): int = { return a + b; };\n",
    )
    .unwrap();
    fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();
    root
}

const SAME_LIB: &str =
    "    var lib = graph.add_static_lib({ name = \"same\", root = \"src/lib.fol\" });\n";
const SAME_EXE: &str =
    "    var app = graph.add_exe({ name = \"same\", root = \"src/main.fol\" });\n";

fn installed_files(result: &fol_frontend::FrontendCommandResult, root: &Path) -> Vec<String> {
    let prefix = root.join(".fol/install");
    result
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == FrontendArtifactKind::Installed)
        .map(|artifact| {
            let path = artifact.path.as_ref().expect("installed path");
            assert!(path.is_file(), "{} was not written", path.display());
            path.strip_prefix(&prefix).unwrap().display().to_string()
        })
        .collect()
}

#[test]
fn a_library_and_a_program_of_one_name_are_both_built_and_installed() {
    let install = "    graph.install(lib);\n    graph.install(app);\n    graph.add_run(app);\n";
    for (order, (first, second)) in [(SAME_LIB, SAME_EXE), (SAME_EXE, SAME_LIB)]
        .into_iter()
        .enumerate()
    {
        for step in [None, Some("install")] {
            let root = two_product_package(
                &format!("same_name_{order}_{}", step.unwrap_or("build")),
                &format!("{first}{second}{install}"),
            );
            let mut args = vec!["fol", "code", "build"];
            args.extend(step.into_iter().flat_map(|step| ["--step", step]));
            let (_, built) = run_command_from_args_in_dir(args, &root).expect("both should build");
            let mut installed = installed_files(&built, &root);
            installed.sort();
            assert_eq!(installed, ["bin/same", "lib/libsame.a"]);

            run_command_from_args_in_dir(["fol", "code", "run"], &root)
                .expect("the program should run, not the library");
        }
    }
}

#[test]
fn two_artifacts_installed_as_one_file_are_refused() {
    let root = two_product_package(
        "same_file",
        &format!(
            "{SAME_EXE}    var tests = graph.add_test({{ name = \"same\", root = \"src/main.fol\" }});\n\
             \x20   graph.install(app);\n    graph.install(tests);\n"
        ),
    );
    let error = run_command_from_args_in_dir(["fol", "code", "build"], &root)
        .expect_err("one file cannot hold both")
        .to_string();
    assert!(
        error.contains("executable 'same' and test 'same' are both installed as")
            && error.contains("give one another name"),
        "{error}"
    );
}

#[test]
fn a_bare_name_that_two_artifacts_have_is_refused() {
    let root = two_product_package(
        "bare_name",
        &format!("{SAME_LIB}{SAME_EXE}    graph.install(\"same\");\n"),
    );
    let error = run_command_from_args_in_dir(["fol", "code", "build"], &root)
        .expect_err("the name means two artifacts")
        .to_string();
    assert!(
        error.contains("'same' names a static library and an executable"),
        "{error}"
    );
}

#[test]
fn lowered_snapshots_of_one_name_do_not_overwrite_each_other() {
    let root = two_product_package(
        "same_snapshot",
        &format!("{SAME_LIB}{SAME_EXE}    graph.install(lib);\n"),
    );
    let (_, emitted) =
        run_command_from_args_in_dir(["fol", "code", "emit", "lowered"], &root).expect("emit");
    let snapshots = emitted
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == FrontendArtifactKind::LoweredSnapshot)
        .filter_map(|artifact| artifact.path.clone())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(snapshots.len(), 2, "{snapshots:?}");
}

#[test]
fn a_static_and_a_shared_library_share_a_name_only_with_one_interface() {
    let export = |library: &str, major: u32| {
        format!(
            "    {library}.set_abi_version({{ major = {major}, minor = 0 }});\n    \
             {library}.add_abi_export({{ routine = \"add\", symbol = \"same_add\" }});\n    \
             graph.install({library});\n"
        )
    };
    let shared = SAME_LIB
        .replace("var lib", "var dyn")
        .replace("add_static_lib", "add_shared_lib");
    let package = |label: &str, major: u32| {
        let (first, second) = (export("lib", 1), export("dyn", major));
        two_product_package(label, &format!("{SAME_LIB}{shared}{first}{second}"))
    };

    let root = package("one_interface", 1);
    let (_, built) =
        run_command_from_args_in_dir(["fol", "code", "build"], &root).expect("one interface");
    assert_eq!(
        installed_files(&built, &root),
        ["lib/libsame.a", "lib/libsame.so"]
    );

    let root = package("two_interfaces", 2);
    let error = run_command_from_args_in_dir(["fol", "code", "build"], &root)
        .expect_err("one header cannot describe both")
        .to_string();
    assert!(
        error.contains("two libraries named 'same' both write"),
        "{error}"
    );
}
