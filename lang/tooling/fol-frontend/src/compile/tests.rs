use super::{
    backend_build_profile_for_optimize, backend_config, build_evaluation_inputs, build_workspace,
    build_workspace_for_profile_with_config, build_workspace_with_config, check_workspace,
    compile_member_workspace_targeted, declared_capability_model_for_package, emit_lowered,
    emit_rust, profile_build_root, run_workspace, run_workspace_with_args_and_config,
    runtime_model_for_direct_input, test_package, test_workspace, test_workspace_with_config,
    typecheck_capability_model,
};
use crate::{
    FrontendArtifactKind, FrontendConfig, FrontendProfile, FrontendWorkspace, PackageRoot,
    WorkspaceRoot,
};
use fol_backend::{BackendFolModel, ResolvedTarget};
use std::{fs, path::PathBuf};

fn semantic_bin_build() -> &'static str {
    concat!(
        "pro[] build(): non = {\n",
        "    var graph = .graph();\n",
        "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
        "    graph.install(app);\n",
        "    graph.add_run(app);\n",
        "    graph.add_test({ name = \"app_test\", root = \"src/main.fol\" });\n",
        "};\n",
    )
}

fn semantic_hosted_bin_build() -> &'static str {
    concat!(
        "pro[] build(): non = {\n",
        "    var build = .build();\n",
        "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n",
        "    var graph = build.graph();\n",
        "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
        "    graph.install(app);\n",
        "    graph.add_run(app);\n",
        "    graph.add_test({ name = \"app_test\", root = \"src/main.fol\" });\n",
        "};\n",
    )
}

fn non_host_machine_target() -> String {
    if FrontendConfig::host_rust_target_triple() == Some("aarch64-apple-darwin") {
        "x86_64-unknown-linux-gnu".to_string()
    } else {
        "aarch64-apple-darwin".to_string()
    }
}

fn targeted_test_source(
    workspace: &FrontendWorkspace,
    app: &std::path::Path,
    root_module: &str,
    model: BackendFolModel,
    capabilities: Vec<super::DeclaredArtifactCapability>,
) -> crate::FrontendResult<fol_lower::LoweredWorkspace> {
    compile_member_workspace_targeted(
        workspace,
        &FrontendConfig::default(),
        &super::FrontendArtifactExecutionSelection {
            package_root: app.to_path_buf(),
            label: "app".into(),
            root_module: Some(root_module.into()),
            artifact_capabilities: capabilities,
            capability_model: model,
            fol_model: model,
            has_bundled_std: false,
            target: ResolvedTarget::host().unwrap(),
            optimize: fol_package::BuildOptimizeMode::Debug,
            c_imports: vec![],
            graph_binding: None,
            linked: Vec::new(),
        },
    )
}

#[test]
fn check_workspace_runs_the_real_pipeline_for_workspace_members() {
    let root = fol_testkit::TempFixture::new("fol_frontend_check");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = check_workspace(&workspace).unwrap();

    assert_eq!(result.command, "check");
    assert_eq!(result.summary, "checked 1 workspace package(s)");
    assert_eq!(result.artifacts[0].path, Some(app));

    fs::remove_dir_all(root).ok();
}

#[test]
fn build_workspace_runs_the_backend_for_runnable_members() {
    let root = fol_testkit::TempFixture::new("fol_frontend_build");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = build_workspace(&workspace).unwrap();

    assert_eq!(result.command, "build");
    assert!(result
        .summary
        .contains("built 1 workspace package(s) into "));
    assert!(result.summary.contains("capability_mode=memo"));
    assert!(result.summary.contains("bundled_std=0/1"));
    assert_eq!(result.artifacts.len(), 2);
    assert_eq!(result.artifacts[0].kind, FrontendArtifactKind::BuildRoot);
    assert_eq!(result.artifacts[1].kind, FrontendArtifactKind::Binary);
    assert!(result.artifacts[1]
        .path
        .as_ref()
        .expect("binary path")
        .is_file());

    fs::remove_dir_all(root).ok();
}

#[test]
fn build_output_roots_are_profile_scoped() {
    let workspace = FrontendWorkspace::new(WorkspaceRoot::new(PathBuf::from("/tmp/demo")));

    assert_eq!(
        profile_build_root(&workspace, FrontendProfile::Debug),
        PathBuf::from("/tmp/demo/.fol/build/debug")
    );
    assert_eq!(
        profile_build_root(&workspace, FrontendProfile::Release),
        PathBuf::from("/tmp/demo/.fol/build/release")
    );
}

#[test]
fn build_output_roots_follow_the_profile_flag_from_every_cli_position() {
    let _env = crate::test_env::EnvironmentGuard::removed(crate::test_env::FRONTEND_ENV_KEYS);
    let workspace = FrontendWorkspace::new(WorkspaceRoot::new(PathBuf::from("/tmp/demo")));
    let cases = [
        (vec!["fol", "code", "build"], "/tmp/demo/.fol/build/debug"),
        (
            vec!["fol", "code", "build", "--release"],
            "/tmp/demo/.fol/build/release",
        ),
        (
            vec!["fol", "code", "build", "--profile", "release"],
            "/tmp/demo/.fol/build/release",
        ),
        (
            vec!["fol", "code", "--release", "build"],
            "/tmp/demo/.fol/build/release",
        ),
        (
            vec!["fol", "--release", "code", "build"],
            "/tmp/demo/.fol/build/release",
        ),
        (
            vec!["fol", "code", "run", "--release"],
            "/tmp/demo/.fol/build/release",
        ),
    ];

    for (args, expected) in cases {
        let rendered = args.join(" ");
        let cli = crate::cli::FrontendCli::try_parse_from(args).expect("profile fixture parses");
        let config = crate::frontend_config_from_cli(&cli, None);
        let profile = config
            .profile_override
            .expect("the CLI always resolves a profile");
        assert_eq!(
            profile_build_root(&workspace, profile),
            PathBuf::from(expected),
            "`{rendered}` must emit its artifacts under {expected}"
        );
    }
}

#[test]
fn backend_config_threads_frontend_machine_target_selection() {
    let default_config = FrontendConfig::default();
    let cross_config = FrontendConfig {
        build_target_override: Some("aarch64-macos-gnu".to_string()),
        ..FrontendConfig::default()
    };

    assert_eq!(
        backend_config(
            &default_config,
            fol_backend::BackendFolModel::Std,
            ResolvedTarget::host().unwrap(),
            fol_package::BuildOptimizeMode::Debug,
        )
        .machine_target,
        ResolvedTarget::host().unwrap()
    );
    assert_eq!(
        backend_config(
            &cross_config,
            fol_backend::BackendFolModel::Core,
            ResolvedTarget::resolve("aarch64-macos-gnu").unwrap(),
            fol_package::BuildOptimizeMode::ReleaseSafe,
        )
        .machine_target,
        ResolvedTarget::resolve("aarch64-macos-gnu").unwrap()
    );
    assert_eq!(
        backend_config(
            &cross_config,
            fol_backend::BackendFolModel::Core,
            ResolvedTarget::resolve("aarch64-macos-gnu").unwrap(),
            fol_package::BuildOptimizeMode::ReleaseSafe,
        )
        .fol_model,
        fol_backend::BackendFolModel::Core
    );
    assert_eq!(
        backend_config(
            &default_config,
            fol_backend::BackendFolModel::Std,
            ResolvedTarget::host().unwrap(),
            fol_package::BuildOptimizeMode::Debug,
        )
        .build_profile,
        fol_backend::BackendBuildProfile::Debug
    );
    for (optimize, expected) in [
        (
            fol_package::BuildOptimizeMode::ReleaseSafe,
            fol_backend::BackendBuildProfile::Release,
        ),
        (
            fol_package::BuildOptimizeMode::ReleaseFast,
            fol_backend::BackendBuildProfile::ReleaseFast,
        ),
        (
            fol_package::BuildOptimizeMode::ReleaseSmall,
            fol_backend::BackendBuildProfile::ReleaseSmall,
        ),
    ] {
        assert_eq!(
            backend_build_profile_for_optimize(optimize),
            expected,
            "{optimize:?} must select its matching rustc release profile"
        );
    }
}

#[test]
fn build_evaluation_inputs_reject_malformed_overrides() {
    let root = PathBuf::from("/tmp/fol_frontend_build_input_validation");
    for (config, expected) in [
        (
            FrontendConfig {
                build_target_override: Some("not-a-target".to_string()),
                ..FrontendConfig::default()
            },
            "unsupported explicit machine target",
        ),
        (
            FrontendConfig {
                build_optimize_override: Some("turbo".to_string()),
                ..FrontendConfig::default()
            },
            "invalid build optimize mode",
        ),
        (
            FrontendConfig {
                build_option_overrides: vec!["missing_equals".to_string()],
                ..FrontendConfig::default()
            },
            "expected name=value",
        ),
        (
            FrontendConfig {
                build_option_overrides: vec!["=value".to_string()],
                ..FrontendConfig::default()
            },
            "option name must not be empty",
        ),
    ] {
        let error = build_evaluation_inputs(&root, &config)
            .expect_err("malformed frontend build inputs must not silently become defaults");
        assert!(error.message().contains(expected), "{error}");
    }
}

#[test]
fn frontend_maps_backend_fol_models_into_typecheck_models() {
    assert_eq!(
        typecheck_capability_model(BackendFolModel::Core),
        fol_typecheck::TypecheckCapabilityModel::Core
    );
    assert_eq!(
        typecheck_capability_model(BackendFolModel::Memo),
        fol_typecheck::TypecheckCapabilityModel::Memo
    );
    assert_eq!(
        typecheck_capability_model(BackendFolModel::Std),
        fol_typecheck::TypecheckCapabilityModel::Std
    );
}

#[test]
fn evaluated_runtime_contract_keeps_std_separate_from_the_public_model() {
    let root = fol_testkit::TempFixture::new("fol_frontend_capability_default");
    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n",
            "    var graph = build.graph();\n",
            "    graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();

    assert_eq!(
        declared_capability_model_for_package(&app),
        BackendFolModel::Memo
    );
    assert_eq!(
        runtime_model_for_direct_input(&app.join("src/main.fol"), &FrontendConfig::default())
            .unwrap(),
        BackendFolModel::Std
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn build_workspace_uses_profile_specific_output_roots() {
    let root = fol_testkit::TempFixture::new("fol_frontend_build_profile");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = build_workspace_for_profile_with_config(
        &workspace,
        &crate::FrontendConfig::default(),
        FrontendProfile::Release,
    )
    .unwrap();

    let binary = result.artifacts[1].path.as_ref().expect("binary path");
    assert!(binary
        .display()
        .to_string()
        .contains("/.fol/build/release/"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn run_workspace_executes_a_single_runnable_member() {
    let root = fol_testkit::TempFixture::new("fol_frontend_run");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_hosted_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = run_workspace(&workspace).unwrap();

    assert_eq!(result.command, "run");
    assert!(result.summary.contains("ran "));
    assert_eq!(result.artifacts.len(), 1);
    assert!(result.artifacts[0]
        .path
        .as_ref()
        .expect("binary path")
        .is_file());

    fs::remove_dir_all(root).ok();
}

#[test]
fn run_workspace_passes_through_binary_arguments() {
    let root = fol_testkit::TempFixture::new("fol_frontend_run_args");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_hosted_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = run_workspace_with_args_and_config(
        &workspace,
        &crate::FrontendConfig::default(),
        &["--demo".to_string(), "123".to_string()],
    )
    .unwrap();

    assert_eq!(result.command, "run");
    assert_eq!(result.artifacts.len(), 1);

    fs::remove_dir_all(root).ok();
}

#[test]
fn public_run_and_test_allow_host_compatible_memo_packages_without_std() {
    let root = fol_testkit::TempFixture::new("fol_frontend_public_hosted_guard");
    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();
    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let run = run_workspace(&workspace)
        .expect("the public run API should execute a host-compatible memo package without std");
    assert_eq!(run.command, "run");
    assert!(run.summary.contains("capability_mode=memo"));
    assert!(run.summary.contains("bundled_std=0/1"));

    let test = test_workspace(&workspace)
        .expect("the public test API should execute a host-compatible memo package without std");
    assert_eq!(test.command, "test");
    assert!(test.summary.contains("capability_mode=memo"));
    assert!(test.summary.contains("bundled_std=0/1"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn direct_model_uses_the_evaluated_std_dependency_set() {
    let root = fol_testkit::TempFixture::new("fol_frontend_conditional_std_contract");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    var graph = build.graph();\n",
            "    var optimize = graph.standard_optimize();\n",
            "    when(optimize == \"release-fast\") {\n",
            "        { build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" }); }\n",
            "    };\n",
            "    graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "};\n",
        ),
    )
    .unwrap();
    let input = root.join("src/main.fol");
    fs::write(&input, "fun[] main(): int = { return 0; };\n").unwrap();

    assert_eq!(
        runtime_model_for_direct_input(&input, &FrontendConfig::default()).unwrap(),
        BackendFolModel::Memo,
        "an unexecuted dependency declaration must not upgrade the runtime tier"
    );
    let release = FrontendConfig {
        build_optimize_override: Some("release-fast".to_string()),
        ..FrontendConfig::default()
    };
    assert_eq!(
        runtime_model_for_direct_input(&input, &release).unwrap(),
        BackendFolModel::Std,
        "the dependency executed by this build configuration must upgrade memo to hosted std"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn run_workspace_rejects_non_host_machine_targets_before_execution() {
    let root = fol_testkit::TempFixture::new("fol_frontend_run_cross");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };
    let config = crate::FrontendConfig {
        build_target_override: Some(non_host_machine_target()),
        ..crate::FrontendConfig::default()
    };

    let error = run_workspace_with_args_and_config(&workspace, &config, &[]).unwrap_err();

    assert!(error
        .to_string()
        .contains("run command cannot execute target"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn build_workspace_keeps_generated_crate_dirs_when_requested() {
    let root = fol_testkit::TempFixture::new("fol_frontend_keep_build_dir");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };
    let config = crate::FrontendConfig {
        keep_build_dir: true,
        ..crate::FrontendConfig::default()
    };

    let result = build_workspace_with_config(&workspace, &config).unwrap();
    let crate_root = result.artifacts[0].path.as_ref().unwrap();

    assert!(crate_root.exists());

    fs::remove_dir_all(root).ok();
}

#[test]
fn test_workspace_runs_single_workspace_members() {
    let root = fol_testkit::TempFixture::new("fol_frontend_test");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_hosted_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = test_workspace(&workspace).unwrap();

    assert_eq!(result.command, "test");
    assert_eq!(
        result.summary,
        "tested 1 workspace package(s) (capability_mode=memo, bundled_std=1/1)"
    );
    assert_eq!(result.artifacts.len(), 1);

    fs::remove_dir_all(root).ok();
}

#[test]
fn test_package_selects_a_single_named_workspace_member() {
    let root = fol_testkit::TempFixture::new("fol_frontend_test_package");
    let app = root.join("app");
    let lib = root.join("lib");
    for package in [&app, &lib] {
        let src = package.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(package.join("build.fol"), "name: pkg\nversion: 0.1.0\n").unwrap();
        fs::write(package.join("build.fol"), semantic_hosted_bin_build()).unwrap();
        fs::write(
            src.join("main.fol"),
            "fun[] main(): int = {\n    return 0\n};\n",
        )
        .unwrap();
    }

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app), PackageRoot::new(lib)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = test_package(&workspace, "lib").unwrap();

    assert_eq!(result.command, "test");
    assert_eq!(
        result.summary,
        "tested 1 workspace package(s) (capability_mode=memo, bundled_std=1/1)"
    );
    assert_eq!(result.artifacts.len(), 1);

    fs::remove_dir_all(root).ok();
}

#[test]
fn test_workspace_rejects_non_host_machine_targets_before_execution() {
    let root = fol_testkit::TempFixture::new("fol_frontend_test_cross");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };
    let config = crate::FrontendConfig {
        build_target_override: Some(non_host_machine_target()),
        ..crate::FrontendConfig::default()
    };

    let error = test_workspace_with_config(&workspace, &config).unwrap_err();

    assert!(error
        .to_string()
        .contains("test command cannot execute target"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn emit_rust_materializes_generated_crates_for_workspace_members() {
    let root = fol_testkit::TempFixture::new("fol_frontend_emit_rust");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = emit_rust(&workspace).unwrap();

    assert_eq!(result.command, "emit rust");
    assert_eq!(
        result.summary,
        format!(
            "emitted 1 Rust crate(s) into {}",
            workspace.build_root.join("emit").join("rust").display()
        )
    );
    assert_eq!(result.artifacts[0].kind, FrontendArtifactKind::BuildRoot);
    assert_eq!(result.artifacts[1].kind, FrontendArtifactKind::EmittedRust);
    assert!(result.artifacts[1].path.as_ref().unwrap().is_dir());

    fs::remove_dir_all(root).ok();
}

#[test]
fn emit_rust_follows_build_fol_artifact_roots_when_tests_exist() {
    let root = fol_testkit::TempFixture::new("fol_frontend_emit_rust_build_fol");
    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::create_dir_all(app.join("test")).unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var exe = graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "    graph.install(exe);\n",
            "    var tests = graph.add_test({ name = \"app-test\", root = \"test/main.fol\", fol_model = \"memo\" });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .unwrap();
    fs::write(
        app.join("test/main.fol"),
        "fun[] main(): int = {\n    return 1;\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result =
        emit_rust(&workspace).expect("emit rust should isolate src/main.fol via build.fol");
    assert_eq!(result.command, "emit rust");
    assert_eq!(result.artifacts.len(), 2);
    assert_eq!(result.artifacts[1].kind, FrontendArtifactKind::EmittedRust);
    assert!(result.artifacts[1].path.as_ref().unwrap().is_dir());

    fs::remove_dir_all(root).ok();
}

#[test]
fn emit_lowered_materializes_rendered_workspace_snapshots() {
    let root = fol_testkit::TempFixture::new("fol_frontend_emit_lowered");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), "name: app\nversion: 0.1.0\n").unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = emit_lowered(&workspace).unwrap();

    assert_eq!(result.command, "emit lowered");
    assert_eq!(
        result.summary,
        format!(
            "emitted 1 lowered snapshot(s) into {}",
            workspace.build_root.join("emit").join("lowered").display()
        )
    );
    assert_eq!(result.artifacts[0].kind, FrontendArtifactKind::BuildRoot);
    assert_eq!(
        result.artifacts[1].kind,
        FrontendArtifactKind::LoweredSnapshot
    );
    assert!(result.artifacts[1].path.as_ref().unwrap().is_file());

    fs::remove_dir_all(root).ok();
}

#[test]
fn emit_commands_enforce_the_declared_processor_model() {
    let root = fol_testkit::TempFixture::new("fol_frontend_emit_processor_model");
    let app = root.join("app");
    let src = app.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();
    fs::write(
        src.join("main.fol"),
        concat!(
            "fun[] worker(): int = { return 1; };\n",
            "fun[] main(): int = {\n",
            "    [>]worker();\n",
            "    return 0;\n",
            "};\n",
        ),
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    for error in [
        emit_rust(&workspace).expect_err("emit rust must preserve memo legality"),
        emit_lowered(&workspace).expect_err("emit lowered must preserve memo legality"),
    ] {
        assert!(
            error.diagnostics().iter().any(|diagnostic| diagnostic
                .message
                .contains("spawn requires hosted std support")),
            "{:#?}",
            error.diagnostics()
        );
    }

    fs::remove_dir_all(root).ok();
}

#[test]
fn package_wide_commands_reject_mixed_artifact_models() {
    let root = fol_testkit::TempFixture::new("fol_frontend_mixed_package_model");
    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var graph = .graph();\n",
            "    graph.add_static_lib({ name = \"corelib\", root = \"src/core.fol\", fol_model = \"core\" });\n",
            "    graph.add_exe({ name = \"heap\", root = \"src/heap.fol\", fol_model = \"memo\" });\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/core.fol"),
        "fun[] illegal_core(): str = { return \"heap\"; };\n",
    )
    .unwrap();
    fs::write(
        app.join("src/heap.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    for error in [
        check_workspace(&workspace).expect_err("check must not collapse core into memo"),
        emit_rust(&workspace).expect_err("emit rust must not collapse core into memo"),
        emit_lowered(&workspace).expect_err("emit lowered must not collapse core into memo"),
        build_workspace(&workspace).expect_err("public build must not collapse core into memo"),
    ] {
        assert_eq!(error.kind(), crate::FrontendErrorKind::InvalidInput);
        assert!(error.message().contains("mixed-artifact package"));
        assert!(error.message().contains("core, memo"));
    }

    fs::remove_dir_all(root).ok();
}

#[test]
fn targeted_mixed_artifacts_compile_only_their_source_directory() {
    let root = fol_testkit::TempFixture::new("fol_frontend_targeted_mixed_model");
    let app = root.join("app");
    fs::create_dir_all(app.join("core")).unwrap();
    fs::create_dir_all(app.join("memo")).unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var graph = .graph();\n",
            "    graph.add_exe({ name = \"core\", root = \"core/main.fol\", fol_model = \"core\" });\n",
            "    graph.add_exe({ name = \"memo\", root = \"memo/main.fol\", fol_model = \"memo\" });\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("core/main.fol"),
        concat!(
            "fun[] illegal_core(): str = { return \"heap\"; };\n",
            "fun[] main(): int = { return 1; };\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("memo/main.fol"),
        concat!(
            "fun[] heap_label(): str = { return \"heap\"; };\n",
            "fun[] main(): int = { return 2; };\n",
        ),
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let memo_lowered = targeted_test_source(
        &workspace,
        &app,
        "memo/main.fol",
        BackendFolModel::Memo,
        super::declared_artifact_capabilities_for_package(&app),
    )
    .expect("memo artifact must not absorb the unrelated illegal core source");
    assert_eq!(
        memo_lowered.entry_identity().canonical_root,
        app.canonicalize().unwrap().display().to_string(),
        "artifact source restriction must preserve the declaring package identity"
    );

    let core_error = targeted_test_source(
        &workspace,
        &app,
        "core/main.fol",
        BackendFolModel::Core,
        super::declared_artifact_capabilities_for_package(&app),
    )
    .expect_err("the selected core artifact must retain core legality");
    assert!(core_error
        .diagnostics()
        .iter()
        .any(|diagnostic| diagnostic.message.contains("str requires heap support")));

    fs::remove_dir_all(root).ok();
}

#[test]
fn targeted_mixed_artifacts_reject_overlapping_source_directories() {
    let root = fol_testkit::TempFixture::new("fol_frontend_overlapping_mixed_model");
    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var graph = .graph();\n",
            "    graph.add_exe({ name = \"core\", root = \"src/core.fol\", fol_model = \"core\" });\n",
            "    graph.add_exe({ name = \"memo\", root = \"src/memo.fol\", fol_model = \"memo\" });\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/core.fol"),
        "fun[] main(): int = { return 1; };\n",
    )
    .unwrap();
    fs::write(
        app.join("src/memo.fol"),
        "fun[] main(): int = { return 2; };\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let error = targeted_test_source(
        &workspace,
        &app,
        "src/memo.fol",
        BackendFolModel::Memo,
        super::declared_artifact_capabilities_for_package(&app),
    )
    .expect_err("different models cannot share one recursively parsed source directory");
    assert!(error.message().contains("overlaps core artifact root"));
    assert!(error
        .notes()
        .iter()
        .any(|note| note.contains("disjoint source directories")));

    fs::remove_dir_all(root).ok();
}

#[test]
fn targeted_entry_filter_uses_the_exact_canonical_root() {
    let root = fol_testkit::TempFixture::new("fol_frontend_exact_artifact_entry");
    let app = root.join("app");
    fs::create_dir_all(app.join("src/src")).unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var graph = .graph();\n",
            "    graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = { return 1; };\n",
    )
    .unwrap();
    fs::write(
        app.join("src/src/main.fol"),
        "fun[] main(): int = { return 2; };\n",
    )
    .unwrap();
    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };
    let capabilities = super::declared_artifact_capabilities_for_package(&app);

    for root_spelling in ["src/main.fol", "./src/main.fol"] {
        let lowered = targeted_test_source(
            &workspace,
            &app,
            root_spelling,
            BackendFolModel::Memo,
            capabilities.clone(),
        )
        .expect("canonical root spelling must select exactly one entry");
        assert_eq!(
            lowered.entry_candidates().len(),
            1,
            "nested duplicate basenames must not match '{root_spelling}'"
        );
    }

    fs::remove_dir_all(root).ok();
}

#[test]
fn artifact_roots_cannot_escape_their_package() {
    let root = fol_testkit::TempFixture::new("fol_frontend_artifact_root_escape");
    let app = root.join("app");
    fs::create_dir_all(&app).unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var graph = .graph();\n",
            "    graph.add_exe({ name = \"escape\", root = \"../outside.fol\", fol_model = \"memo\" });\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        root.join("outside.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let error = check_workspace(&workspace).expect_err("artifact roots must stay contained");
    assert!(error.message().contains("escapes package"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn build_evaluation_cache_invalidates_when_build_subdir_module_changes() {
    let root = fol_testkit::TempFixture::new("fol_frontend_build_subdir_cache");
    let app = root.join("app");
    fs::create_dir_all(app.join("build")).unwrap();
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("build/libs.fol"),
        concat!(
            "pro[] attach(app: Artifact): non = {\n",
            "    var graph = .build().graph();\n",
            "    var lib = graph.add_system_lib({ name = \"alpha\" });\n",
            "    app.link(lib);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "use libs: loc = { \"build/libs\" };\n",
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
            "    libs::attach(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();

    let cfg = FrontendConfig::default();
    let first = super::evaluate_package_build(&app, &cfg).unwrap().unwrap();
    assert_eq!(first.result.graph.artifacts()[0].link_inputs.len(), 1);
    assert!(matches!(
        &first.result.graph.artifacts()[0].link_inputs[0].input,
        fol_package::NativeLinkInput::LibraryName(name) if name == "alpha"
    ));

    fs::write(
        app.join("build/libs.fol"),
        concat!(
            "pro[] attach(app: Artifact): non = {\n",
            "    var graph = .build().graph();\n",
            "    var lib = graph.add_system_lib({ name = \"beta_updated\" });\n",
            "    app.link(lib);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();

    let second = super::evaluate_package_build(&app, &cfg).unwrap().unwrap();
    assert_eq!(second.result.graph.artifacts()[0].link_inputs.len(), 1);
    assert!(matches!(
        &second.result.graph.artifacts()[0].link_inputs[0].input,
        fol_package::NativeLinkInput::LibraryName(name) if name == "beta_updated"
    ));

    fs::remove_dir_all(root).ok();
}

#[test]
fn check_workspace_ignores_build_subdir_modules_as_user_sources() {
    let root = fol_testkit::TempFixture::new("fol_frontend_build_subdir_ignore");
    let app = root.join("app");
    fs::create_dir_all(app.join("build")).unwrap();
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("build/helpers.fol"),
        concat!(
            "pro[] attach(app: Artifact): non = {\n",
            "    var graph = .build().graph();\n",
            "    graph.install(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "use helpers: loc = { \"build/helpers\" };\n",
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "    helpers::attach(app);\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    check_workspace(&workspace)
        .expect("build/ helper modules must not be compiled as ordinary user source files");

    fs::remove_dir_all(root).ok();
}

#[test]
fn build_workspace_materializes_installed_generated_files_under_install_prefix() {
    let root = fol_testkit::TempFixture::new("fol_frontend_install_file");
    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::create_dir_all(app.join("config")).unwrap();
    fs::write(app.join("config/defaults.toml"), "mode = \"ok\"\n").unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var exe = graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "    var cfg = graph.write_file({ name = \"cfg\", path = \"share/generated.txt\", contents = \"hello\" });\n",
            "    var defaults = graph.file_from_root(\"config/defaults.toml\");\n",
            "    graph.install(exe);\n",
            "    graph.install_file({ name = \"install-cfg\", source = cfg });\n",
            "    graph.install_file({ name = \"install-defaults\", source = defaults });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();

    let custom_prefix = root.join("custom-prefix");
    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };
    let config = FrontendConfig {
        install_prefix_override: Some(custom_prefix.clone()),
        ..FrontendConfig::default()
    };

    let result = crate::execute_workspace_build_route(
        &workspace,
        &config,
        &crate::FrontendWorkspaceBuildRequest {
            requested_step: "install".to_string(),
            profile: crate::FrontendProfile::Debug,
            run_args: Vec::new(),
        },
    )
    .expect("install step should materialize binary and generated files");

    assert_eq!(
        fs::read_to_string(custom_prefix.join("share/generated.txt")).unwrap(),
        "hello"
    );
    assert_eq!(
        fs::read_to_string(custom_prefix.join("config/defaults.toml")).unwrap(),
        "mode = \"ok\"\n"
    );
    assert!(result
        .summary
        .contains(&format!("install_prefix={}", custom_prefix.display())));

    fs::remove_dir_all(root).ok();
}

#[test]
fn build_workspace_materializes_installed_dependency_directory() {
    let root = fol_testkit::TempFixture::new("fol_frontend_install_dep_dir");
    let dep = root.join("assets_pkg");
    let app = root.join("app");
    fs::create_dir_all(dep.join("data/assets")).unwrap();
    fs::write(dep.join("data/assets/banner.txt"), "from-dep\n").unwrap();
    fs::write(
        dep.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"assets_pkg\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var dir = graph.dir_from_root(\"data/assets\");\n",
            "    build.export_dir({ name = \"assets\", dir = dir });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();

    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    build.add_dep({ alias = \"assets_pkg\", source = \"loc\", target = \"../assets_pkg\" });\n",
            "    var graph = build.graph();\n",
            "    var dep = graph.dependency({ alias = \"assets_pkg\", package = \"assets_pkg\" });\n",
            "    var exe = graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "    var dep_dir = dep.dir(\"assets\");\n",
            "    graph.install(exe);\n",
            "    graph.install_dir({ name = \"install-dep-assets\", source = dep_dir });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();

    let custom_prefix = root.join("custom-prefix");
    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: None,
        package_store_root_override: None,
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };
    let config = FrontendConfig {
        install_prefix_override: Some(custom_prefix.clone()),
        ..FrontendConfig::default()
    };

    crate::execute_workspace_build_route(
        &workspace,
        &config,
        &crate::FrontendWorkspaceBuildRequest {
            requested_step: "install".to_string(),
            profile: crate::FrontendProfile::Debug,
            run_args: Vec::new(),
        },
    )
    .expect("install step should materialize $dep directory exports");

    assert_eq!(
        fs::read_to_string(custom_prefix.join("$dep/assets_pkg/assets/banner.txt")).unwrap(),
        "from-dep\n"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn run_action_executable_validates_artifact_path_and_honors_compiled_artifact_name() {
    let root = fol_testkit::TempFixture::new("fol_frontend_run_action_artifact");
    let staging = root.join("staging");
    let outside = root.join("outside.bin");
    fs::create_dir_all(staging.join("bin")).unwrap();
    fs::write(&outside, "outside").unwrap();
    let staged_tool = staging.join("bin/other_tool");
    fs::write(&staged_tool, "tool").unwrap();

    let produced = (
        "app".to_string(),
        fol_backend::BackendArtifact::CompiledBinary {
            crate_root: root.join("crate").display().to_string(),
            binary_path: root.join("app_bin").display().to_string(),
        },
    );

    for bad in [
        "",
        ".",
        "/bin/sh",
        "../outside.bin",
        "bin/../../outside.bin",
    ] {
        let err = super::resolve_run_action_executable(bad, &staging, Some(&produced))
            .expect_err("invalid or escaping run action artifact must be rejected");
        assert!(
            err.contains("relative path inside staging"),
            "unexpected error for '{bad}': {err}"
        );
    }

    let matched = super::resolve_run_action_executable("app", &staging, Some(&produced))
        .expect("matching compiled artifact should resolve to produced binary");
    assert_eq!(matched, root.join("app_bin"));

    let missing_other = super::resolve_run_action_executable("other", &staging, Some(&produced))
        .expect_err("mismatched artifact must not silently run the produced binary");
    assert!(
        missing_other.contains("has no compiled executable"),
        "{missing_other}"
    );

    let staged = super::resolve_run_action_executable("bin/other_tool", &staging, Some(&produced))
        .expect("mismatched artifact present inside staging should resolve inside staging");
    assert_eq!(staged, staged_tool.canonicalize().unwrap());

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, staging.join("escape_link")).unwrap();
        let err = super::resolve_run_action_executable("escape_link", &staging, None)
            .expect_err("symlink escaping staging must be rejected");
        assert!(err.contains("escapes staging"), "{err}");
    }

    fs::remove_dir_all(root).ok();
}
