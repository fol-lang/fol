use fol_frontend::{
    check_workspace, fetch_workspace, fetch_workspace_with_config, prepare_workspace_packages,
    update_workspace_with_config, FrontendConfig, FrontendWorkspace, PackageRoot, WorkspaceRoot,
};
use std::fs;
use std::path::Path;
use std::process::Command;

fn semantic_bin_build() -> &'static str {
    concat!(
        "pro[] build(): non = {\n",
        "    var build = .build();\n",
        "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
        "    var graph = build.graph();\n",
        "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
        "    graph.install(app);\n",
        "    graph.add_run(app);\n",
        "};\n",
    )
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
    fol_testkit::TempFixture::new(&format!("fol_frontend_fetch_{label}"))
}

#[test]
fn fetch_round_trip_prepares_and_reports_local_workspace_packages() {
    let root = temp_root("round_trip");
    let app = root.join("app");
    let lib = root.join("lib");
    fs::create_dir_all(&app).expect("should create app package");
    fs::create_dir_all(&lib).expect("should create lib package");
    fs::write(app.join("build.fol"), semantic_bin_build()).expect("should write app build");
    fs::write(lib.join("build.fol"), semantic_lib_build("lib")).expect("should write lib build");

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.clone()), PackageRoot::new(lib.clone())],
        std_root_override: Some(root.join("std")),
        package_store_root_override: Some(root.join(".fol/pkg")),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let preparation = prepare_workspace_packages(&workspace).expect("preparation should succeed");
    let result = fetch_workspace(&workspace).expect("fetch should succeed");

    assert_eq!(preparation.packages.len(), 2);
    assert!(result.summary.contains("prepared 2 workspace package(s)"));
    assert_eq!(result.artifacts.len(), 6);
    assert!(result
        .artifacts
        .iter()
        .any(|artifact| artifact.path == Some(app.clone())));
    assert!(result
        .artifacts
        .iter()
        .any(|artifact| artifact.path == Some(lib.clone())));

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_summary_surfaces_dependency_modes_for_mixed_sources() {
    let root = temp_root("mode_summary");
    let app = root.join("app");
    let shared = root.join("deps/shared");
    let store_root = root.join(".fol/pkg");
    let remote = root.join("remote-logtiny");

    fs::create_dir_all(app.join("src")).expect("should create app package");
    fs::create_dir_all(shared.join("src")).expect("should create local dependency");
    fs::create_dir_all(store_root.join("core/src")).expect("should create store dependency");
    create_git_package_repo(&remote, "logtiny", "0.1.0");

    fs::write(
        app.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"app\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"shared\", source = \"loc\", target = \"../deps/shared\", mode = \"lazy\" }});\n",
                "    build.add_dep({{ alias = \"core\", source = \"pkg\", target = \"core\", mode = \"eager\" }});\n",
                "    build.add_dep({{ alias = \"logtiny\", source = \"git\", target = \"git+file://{}\", mode = \"on-demand\" }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"app\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            remote.display()
        ),
    )
    .expect("should write app build");
    fs::write(
        app.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("should write app source");
    fs::write(shared.join("build.fol"), semantic_lib_build("shared"))
        .expect("should write local dep build");
    fs::write(shared.join("src/lib.fol"), "var[exp] level: int = 1;\n")
        .expect("should write local dep source");
    fs::write(
        store_root.join("core/build.fol"),
        semantic_lib_build("core"),
    )
    .expect("should write store dep build");
    fs::write(
        store_root.join("core/src/lib.fol"),
        "var[exp] base: int = 2;\n",
    )
    .expect("should write store dep source");

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: None,
        package_store_root_override: Some(store_root.clone()),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = fetch_workspace(&workspace).expect("fetch should succeed");

    assert!(result
        .summary
        .contains("dependency modes: eager=1, lazy=1, on-demand=1"));
    assert!(result
        .artifacts
        .iter()
        .any(|artifact| artifact.label == "shared:loc:lazy"));
    assert!(result
        .artifacts
        .iter()
        .any(|artifact| artifact.label == "core:pkg:eager"));
    assert!(result
        .artifacts
        .iter()
        .any(|artifact| artifact.label == "logtiny:git:on-demand"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_round_trip_prefers_frontend_config_store_root_in_artifacts() {
    let root = temp_root("config_store");
    let app = root.join("app");
    fs::create_dir_all(&app).expect("should create app package");
    fs::write(app.join("build.fol"), semantic_bin_build()).expect("should write app build");

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: None,
        package_store_root_override: Some(root.join(".fol/ws-pkg")),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };
    let config = FrontendConfig {
        package_store_root_override: Some(root.join(".fol/config-pkg")),
        ..FrontendConfig::default()
    };

    let result = fetch_workspace_with_config(&workspace, &config).expect("fetch should succeed");

    assert_eq!(result.artifacts[0].path, Some(root.join(".fol/config-pkg")));
    assert_eq!(result.artifacts[1].path, Some(root.join(".fol/cache")));
    assert_eq!(result.artifacts[4].path, Some(app));

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_locked_requires_existing_lockfile() {
    let root = temp_root("locked_missing");
    let app = root.join("app");
    fs::create_dir_all(&app).expect("should create app package");
    fs::write(app.join("build.fol"), semantic_bin_build()).expect("should write app build");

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
    let config = FrontendConfig {
        locked_fetch: true,
        ..FrontendConfig::default()
    };

    let error = fetch_workspace_with_config(&workspace, &config)
        .expect_err("locked fetch should require fol.lock");

    assert!(error
        .message()
        .contains("locked fetch requires an existing fol.lock"));
    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_offline_uses_warm_git_cache() {
    let root = temp_root("offline_warm");
    let app = root.join("app");
    let remote = root.join("remote-logtiny");
    create_git_package_repo(&remote, "logtiny", "0.1.0");
    create_app_with_git_dep(&app, &remote);

    let workspace = git_dep_workspace(&root, &app);
    fetch_workspace(&workspace).expect("initial fetch should warm the cache");

    let config = FrontendConfig {
        offline_fetch: true,
        ..FrontendConfig::default()
    };
    let result = fetch_workspace_with_config(&workspace, &config)
        .expect("offline fetch should use warm cache");

    assert_eq!(result.command, "fetch");
    assert!(root.join("fol.lock").is_file());
    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_offline_without_a_warm_cache_adds_guidance_notes() {
    let root = temp_root("offline_cold");
    let app = root.join("app");
    let remote = root.join("remote-logtiny");
    create_git_package_repo(&remote, "logtiny", "0.1.0");
    create_app_with_git_dep(&app, &remote);

    let workspace = git_dep_workspace(&root, &app);
    let error = fetch_workspace_with_config(
        &workspace,
        &FrontendConfig {
            offline_fetch: true,
            ..FrontendConfig::default()
        },
    )
    .expect_err("offline fetch should fail without a warm cache");

    assert!(error
        .notes()
        .iter()
        .any(|note| note.contains("offline mode only works")));
    fs::remove_dir_all(root).ok();
}

#[test]
fn update_workspace_refreshes_git_dependencies_through_public_api() {
    let root = temp_root("update");
    let app = root.join("app");
    let remote = root.join("remote-logtiny");
    create_git_package_repo(&remote, "logtiny", "0.1.0");
    create_app_with_git_dep_spec(&app, &remote, Some("branch:main"), None, None);
    let workspace = git_dep_workspace(&root, &app);

    fetch_workspace(&workspace).expect("initial fetch should succeed");
    let before = fs::read_to_string(root.join("fol.lock")).expect("lockfile should exist");

    fs::write(remote.join("src/lib.fol"), "var[exp] level: int = 2;\n")
        .expect("should update remote source");
    git(&remote, &["add", "."]);
    git(&remote, &["commit", "-m", "bump"]);

    let result = update_workspace_with_config(&workspace, &FrontendConfig::default())
        .expect("update should succeed");
    let after = fs::read_to_string(root.join("fol.lock")).expect("lockfile should still exist");

    assert_eq!(result.command, "update");
    assert_ne!(before, after);
    assert!(result.summary.contains("revisions changed: 1"));
    assert!(result.summary.contains("logtiny:"));
    fs::remove_dir_all(root).ok();
}

#[test]
fn update_prunes_stale_workspace_local_git_materializations() {
    let root = temp_root("update_prune");
    let app = root.join("app");
    let remote = root.join("remote-logtiny");
    create_git_package_repo(&remote, "logtiny", "0.1.0");
    create_app_with_git_dep_spec(&app, &remote, Some("branch:main"), None, None);
    let workspace = git_dep_workspace(&root, &app);

    fetch_workspace(&workspace).expect("initial fetch should succeed");
    let before = fol_package::parse_package_lockfile(
        &fs::read_to_string(root.join("fol.lock")).expect("lockfile should exist"),
    )
    .expect("lockfile should parse");
    let locator = fol_package::parse_package_locator(&format!("git+file://{}", remote.display()))
        .expect("git locator should parse");
    let old_root = fol_package::git_store_path(
        &root.join(".fol/pkg/git"),
        &locator,
        &before.entries[0].selected_revision,
    );
    assert!(old_root.is_dir());

    fs::write(remote.join("src/lib.fol"), "var[exp] level: int = 3;\n")
        .expect("should update remote source");
    git(&remote, &["add", "."]);
    git(&remote, &["commit", "-m", "bump-again"]);

    let result = update_workspace_with_config(&workspace, &FrontendConfig::default())
        .expect("update should succeed");

    assert!(result
        .summary
        .contains("pruned 1 stale git materialization(s)"));
    assert!(!old_root.exists());
    fs::remove_dir_all(root).ok();
}

#[test]
fn locked_fetch_repairs_missing_pinned_materializations_from_warm_cache() {
    let root = temp_root("locked_repair");
    let app = root.join("app");
    let remote = root.join("remote-logtiny");
    create_git_package_repo(&remote, "logtiny", "0.1.0");
    create_app_with_git_dep(&app, &remote);
    let workspace = git_dep_workspace(&root, &app);

    fetch_workspace(&workspace).expect("initial fetch should succeed");
    let lockfile = fol_package::parse_package_lockfile(
        &fs::read_to_string(root.join("fol.lock")).expect("lockfile should exist"),
    )
    .expect("lockfile should parse");
    let locator = fol_package::parse_package_locator(&format!("git+file://{}", remote.display()))
        .expect("git locator should parse");
    let materialized_root = fol_package::git_store_path(
        &root.join(".fol/pkg/git"),
        &locator,
        &lockfile.entries[0].selected_revision,
    );
    fs::remove_dir_all(&materialized_root).expect("should remove pinned materialization");

    let result = fetch_workspace_with_config(
        &workspace,
        &FrontendConfig {
            locked_fetch: true,
            offline_fetch: true,
            ..FrontendConfig::default()
        },
    )
    .expect("locked fetch should repair from the warm cache");

    assert!(result
        .summary
        .contains("repaired 1 missing pinned materialization(s)"));
    assert!(materialized_root.is_dir());
    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_supports_git_dependency_version_and_hash_fields() {
    let root = temp_root("git_versions");
    let remote = root.join("remote-logtiny");
    create_git_package_repo(&remote, "logtiny", "0.1.0");
    let revision = git_output(&remote, &["rev-parse", "HEAD"]);
    let short_hash = &revision[..12];

    let cases = [
        (Some("branch:main".to_string()), None),
        (Some("tag:v0.1.0".to_string()), None),
        (Some(format!("commit:{revision}")), None),
        (
            Some("branch:main".to_string()),
            Some(short_hash.to_string()),
        ),
        (None, None),
    ];

    for (index, (version, hash)) in cases.iter().enumerate() {
        let case_root = root.join(format!("case-{index}"));
        let case_app = case_root.join("app");
        create_app_with_git_dep_spec(
            &case_app,
            &remote,
            version.as_deref(),
            hash.as_deref(),
            None,
        );
        let workspace = git_dep_workspace(&case_root, &case_app);

        let result = fetch_workspace(&workspace).expect("fetch should succeed");
        assert_eq!(result.command, "fetch");
        let lockfile = fol_package::parse_package_lockfile(
            &fs::read_to_string(case_root.join("fol.lock")).expect("lockfile should exist"),
        )
        .expect("lockfile should parse");
        assert_eq!(lockfile.entries.len(), 1);
        if let Some(version) = version {
            assert!(
                lockfile.entries[0].locator.contains(version),
                "lockfile locator should keep requested version selector"
            );
        }
        if let Some(hash) = hash {
            assert!(
                lockfile.entries[0].locator.contains(hash),
                "lockfile locator should keep requested hash"
            );
        }
    }

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_reports_hash_mismatch_for_structured_git_dependencies() {
    let root = temp_root("git_hash_mismatch");
    let app = root.join("app");
    let remote = root.join("remote-logtiny");
    create_git_package_repo(&remote, "logtiny", "0.1.0");
    create_app_with_git_dep_spec(&app, &remote, Some("branch:main"), Some("deadbeef"), None);

    let workspace = git_dep_workspace(&root, &app);
    let error = fetch_workspace(&workspace).expect_err("hash mismatch should fail");

    assert!(
        error
            .message()
            .contains("does not match required hash 'deadbeef'"),
        "hash mismatch should keep the required hash in the diagnostic",
    );
    fs::remove_dir_all(root).ok();
}

fn git_dep_workspace(root: &Path, app: &Path) -> FrontendWorkspace {
    FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.to_path_buf())],
        std_root_override: None,
        package_store_root_override: Some(root.join(".fol/pkg")),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    }
}

fn create_app_with_git_dep(app: &Path, remote: &Path) {
    create_app_with_git_dep_spec(app, remote, None, None, None);
}

fn create_app_with_git_dep_spec(
    app: &Path,
    remote: &Path,
    version: Option<&str>,
    hash: Option<&str>,
    mode: Option<&str>,
) {
    fs::create_dir_all(app.join("src")).expect("should create app package");
    let version_field = version
        .map(|value| format!("        version = \"{value}\",\n"))
        .unwrap_or_default();
    let hash_field = hash
        .map(|value| format!("        hash = \"{value}\",\n"))
        .unwrap_or_default();
    let mode_field = mode
        .map(|value| format!(", mode = \"{value}\""))
        .unwrap_or_default();
    fs::write(
        app.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"app\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{\n",
                "        alias = \"logtiny\",\n",
                "        source = \"git\",\n",
                "        target = \"git+file://{}\"{mode_field},\n",
                "{version_field}",
                "{hash_field}",
                "    }});\n",
                "    var graph = build.graph();\n",
                "    var app = graph.add_exe({{ name = \"app\", root = \"src/main.fol\" }});\n",
                "    graph.install(app);\n",
                "    graph.add_run(app);\n",
                "}};\n",
            ),
            remote.display(),
            mode_field = mode_field,
            version_field = version_field,
            hash_field = hash_field,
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
    git(root, &["init", "--initial-branch=main"]);
    git(root, &["config", "user.name", "FOL"]);
    git(root, &["config", "user.email", "fol@example.com"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "init"]);
    git(root, &["tag", &format!("v{version}")]);
}

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(root)
        .status()
        .expect("git command should run");
    assert!(status.success(), "git {:?} should succeed", args);
}

fn git_output(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .expect("git command should run");
    assert!(output.status.success(), "git {:?} should succeed", args);
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn fetch_does_not_delete_the_std_tree_it_materializes_from() {
    // Clearing the alias slot before copying into it destroys the source when
    // the store root is the directory that already holds std -- which is the
    // shipped toolchain's own layout, where those sources are the only copy.
    let root = temp_root("std_in_store_root");
    let store = root.join("lib");
    let std_root = store.join("std");
    fs::create_dir_all(std_root.join("io")).expect("should create std tree");
    fs::write(
        std_root.join("build.fol"),
        semantic_lib_build("std").replace("src/lib.fol", "lib.fol"),
    )
    .expect("should write std build");
    fs::write(
        std_root.join("lib.fol"),
        "fun[exp] marker(): int = {\n    return 1;\n};\n",
    )
    .expect("should write std source");
    fs::write(
        std_root.join("io/lib.fol"),
        "fun[exp] io_marker(): int = {\n    return 2;\n};\n",
    )
    .expect("should write std io source");

    let app = root.join("app");
    fs::create_dir_all(&app).expect("should create app package");
    fs::write(
        app.join("build.fol"),
        semantic_bin_build().replace(
            "    var graph = build.graph();\n",
            "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n    var graph = build.graph();\n",
        ),
    )
    .expect("should write app build");

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app)],
        std_root_override: Some(std_root.clone()),
        package_store_root_override: Some(store.clone()),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let _ = fetch_workspace(&workspace);

    assert!(
        std_root.join("build.fol").is_file(),
        "fetch must not delete the std build file it copies from"
    );
    assert!(
        std_root.join("lib.fol").is_file(),
        "fetch must not delete the std sources it copies from"
    );
    assert!(
        std_root.join("io/lib.fol").is_file(),
        "fetch must not delete nested std sources it copies from"
    );
}

#[test]
fn colliding_workspace_git_aliases_resolve_to_distinct_repos() {
    let root = temp_root("colliding_git_aliases_resolve");
    let repo_a = root.join("remote-a");
    let repo_b = root.join("remote-b");

    for (repo, pkg_name, export_dir, fn_name, ret_val) in [
        (&repo_a, "dep_a", "a_assets", "only_in_a", 11),
        (&repo_b, "dep_b", "b_assets", "only_in_b", 22),
    ] {
        fs::create_dir_all(repo.join("src")).expect("repo src should be creatable");
        fs::create_dir_all(repo.join("assets")).expect("repo assets should be creatable");
        fs::write(repo.join("assets/info.txt"), pkg_name).expect("repo asset should be writable");
        fs::write(
            repo.join("build.fol"),
            format!(
                concat!(
                    "pro[] build(): non = {{\n",
                    "    var build = .build();\n",
                    "    build.meta({{ name = \"{pkg_name}\", version = \"0.1.0\" }});\n",
                    "    var graph = build.graph();\n",
                    "    var lib = graph.add_static_lib({{ name = \"{pkg_name}\", root = \"src/lib.fol\" }});\n",
                    "    var dir = graph.dir_from_root(\"assets\");\n",
                    "    build.export_dir({{ name = \"{export_dir}\", dir = dir }});\n",
                    "    graph.install(lib);\n",
                    "}};\n",
                ),
                pkg_name = pkg_name,
                export_dir = export_dir,
            ),
        )
        .expect("repo build should be writable");
        fs::write(
            repo.join("src/lib.fol"),
            format!("fun[exp] {fn_name}(): int = {{ return {ret_val}; }};\n"),
        )
        .expect("repo source should be writable");
        git(repo, &["init", "--initial-branch=main"]);
        git(repo, &["config", "user.name", "FOL"]);
        git(repo, &["config", "user.email", "fol@example.com"]);
        git(repo, &["add", "."]);
        git(repo, &["commit", "-m", "init"]);
    }

    let member_a = root.join("member_a");
    let member_b = root.join("member_b");
    for (dir, member_name, repo, export_dir, fn_name) in [
        (&member_a, "member_a", &repo_a, "a_assets", "only_in_a"),
        (&member_b, "member_b", &repo_b, "b_assets", "only_in_b"),
    ] {
        fs::create_dir_all(dir.join("src")).expect("member src should be creatable");
        fs::write(
            dir.join("build.fol"),
            format!(
                concat!(
                    "pro[] build(): non = {{\n",
                    "    var build = .build();\n",
                    "    build.meta({{ name = \"{member_name}\", version = \"0.1.0\" }});\n",
                    "    build.add_dep({{ alias = \"dep\", source = \"git\", target = \"git+file://{repo}\" }});\n",
                    "    var graph = build.graph();\n",
                    "    var dep = graph.dependency({{ alias = \"dep\", package = \"dep\" }});\n",
                    "    var assets = dep.dir(\"{export_dir}\");\n",
                    "    var app = graph.add_exe({{ name = \"{member_name}\", root = \"src/main.fol\" }});\n",
                    "    graph.install(app);\n",
                    "}};\n",
                ),
                member_name = member_name,
                repo = repo.display(),
                export_dir = export_dir,
            ),
        )
        .expect("member build should be writable");
        fs::write(
            dir.join("src/main.fol"),
            format!(
                concat!(
                    "use dep: pkg = {{\"dep\"}};\n",
                    "fun[] main(): int = {{ return dep::{fn_name}(); }};\n",
                ),
                fn_name = fn_name,
            ),
        )
        .expect("member source should be writable");
    }

    let store_root = root.join(".fol/pkg");
    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(member_a), PackageRoot::new(member_b)],
        std_root_override: None,
        package_store_root_override: Some(store_root.clone()),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    fetch_workspace(&workspace).expect("fetch with colliding git aliases should succeed");
    assert!(store_root.join("member_a__dep/build.fol").is_file());
    assert!(store_root.join("member_b__dep/build.fol").is_file());
    assert!(
        !store_root.join("dep").exists(),
        "ambiguous unscoped slot should not remain after collision"
    );

    check_workspace(&workspace)
        .expect("both workspace members should resolve their own distinct git repos");

    let stale_unscoped = store_root.join("dep");
    fs::create_dir_all(stale_unscoped.join("src")).unwrap();
    fs::create_dir_all(stale_unscoped.join("assets")).unwrap();
    fs::copy(
        store_root.join("member_a__dep/build.fol"),
        stale_unscoped.join("build.fol"),
    )
    .unwrap();
    fs::copy(
        store_root.join("member_a__dep/src/lib.fol"),
        stale_unscoped.join("src/lib.fol"),
    )
    .unwrap();
    fs::copy(
        store_root.join("member_a__dep/assets/info.txt"),
        stale_unscoped.join("assets/info.txt"),
    )
    .unwrap();

    check_workspace(&workspace).expect(
        "scoped <parent>__<alias> slots must take precedence over an unscoped <alias> slot",
    );
}

#[test]
fn diamond_same_tag_unifies_into_single_unscoped_slot_and_typechecks() {
    let root = temp_root("diamond_same_tag");
    let leaf = root.join("remote-libzzz");
    create_tagged_leaf_repo(
        &leaf,
        "libzzz",
        &[(
            "v0.1.0",
            "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 10;\n",
        )],
    );
    let mid = root.join("remote-libyyy");
    create_mid_repo(&mid, "libyyy", &leaf, "tag:v0.1.0", "");

    let app = root.join("libxxx");
    create_diamond_root(
        &app,
        &format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"libxxx\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libyyy\", source = \"git\", target = \"git+file://{mid}\", version = \"tag:v0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libzzz\", source = \"git\", target = \"git+file://{leaf}\", version = \"tag:v0.1.0\" }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"libxxx\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            mid = mid.display(),
            leaf = leaf.display(),
        ),
    );

    let workspace = git_dep_workspace(&root, &app);
    let fetched = fetch_workspace(&workspace).expect("same-tag diamond fetch should succeed");
    assert!(!fetched.summary.contains("warning: dependency split"));
    assert!(root.join(".fol/pkg/libzzz/src/lib.fol").is_file());
    assert!(!root.join(".fol/pkg/libxxx__libzzz").exists());
    assert!(!root.join(".fol/pkg/libyyy__libzzz").exists());
    let lock_text = fs::read_to_string(root.join("fol.lock")).expect("fol.lock should exist");
    let parsed = fol_package::parse_package_lockfile(&lock_text).expect("lockfile should parse");
    assert_eq!(
        parsed
            .entries
            .iter()
            .filter(|e| e.alias == "libzzz")
            .count(),
        1
    );
    assert!(!lock_text.contains("root:"));
    check_workspace(&workspace).expect("same-tag diamond should typecheck cleanly");
    fs::remove_dir_all(root).ok();
}

fn create_tagged_leaf_repo(root: &Path, name: &str, tags: &[(&str, &str)]) {
    fs::create_dir_all(root.join("src")).expect("should create leaf repo");
    fs::write(root.join("build.fol"), semantic_lib_build(name)).expect("should write leaf build");
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "FOL"]);
    git(root, &["config", "user.email", "fol@example.com"]);
    for (tag, body) in tags {
        fs::write(root.join("src/lib.fol"), body).expect("should write leaf source");
        git(root, &["add", "."]);
        git(root, &["commit", "-m", &format!("release {tag}")]);
        git(root, &["tag", tag]);
    }
}

fn create_mid_repo(
    root: &Path,
    name: &str,
    leaf_repo: &Path,
    leaf_version: &str,
    extra_build_lines: &str,
) {
    fs::create_dir_all(root.join("src")).expect("should create mid repo");
    fs::write(
        root.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"{name}\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{\n",
                "        alias = \"libzzz\",\n",
                "        source = \"git\",\n",
                "        target = \"git+file://{leaf}\",\n",
                "        version = \"{leaf_version}\",\n",
                "    }});\n",
                "{extra}",
                "    var graph = build.graph();\n",
                "    var lib = graph.add_static_lib({{ name = \"{name}\", root = \"src/lib.fol\" }});\n",
                "    graph.install(lib);\n",
                "}};\n",
            ),
            name = name,
            leaf = leaf_repo.display(),
            leaf_version = leaf_version,
            extra = extra_build_lines,
        ),
    )
    .expect("should write mid build");
    fs::write(
        root.join("src/lib.fol"),
        concat!(
            "use libzzz: pkg = {\"libzzz\"};\n",
            "fun[exp] take(v: libzzz::Value): int = { return v.x + libzzz::TAG_VAL; };\n",
        ),
    )
    .expect("should write mid source");
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "FOL"]);
    git(root, &["config", "user.email", "fol@example.com"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "initial mid"]);
    git(root, &["tag", "v0.1.0"]);
}

fn create_diamond_root(app: &Path, build_source: &str) {
    fs::create_dir_all(app.join("src")).expect("should create diamond root");
    fs::write(app.join("build.fol"), build_source).expect("should write diamond root build");
    fs::write(
        app.join("src/main.fol"),
        concat!(
            "use libyyy: pkg = {\"libyyy\"};\n",
            "use libzzz: pkg = {\"libzzz\"};\n",
            "fun[] main(): int = {\n",
            "    var v: libzzz::Value = { x = 7 };\n",
            "    return libyyy::take(v);\n",
            "};\n",
        ),
    )
    .expect("should write diamond root source");
}

#[test]
fn diamond_semver_mvs_unifies_compatible_constraints_pins_portable_lockfile_and_typechecks() {
    let root = temp_root("diamond_semver_mvs");
    let leaf = root.join("remote-libzzz");
    create_tagged_leaf_repo(
        &leaf,
        "libzzz",
        &[
            (
                "v0.1.0",
                "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 10;\n",
            ),
            (
                "v0.1.2",
                "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 12;\n",
            ),
            (
                "v0.1.5",
                "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 15;\n",
            ),
        ],
    );
    let mid = root.join("remote-libyyy");
    create_mid_repo(&mid, "libyyy", &leaf, "^0.1.0", "");

    let app = root.join("libxxx");
    create_diamond_root(
        &app,
        &format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"libxxx\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libyyy\", source = \"git\", target = \"git+file://{mid}\", version = \"tag:v0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libzzz\", source = \"git\", target = \"git+file://{leaf}\", version = \"semver:^0.1.2\" }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"libxxx\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            mid = mid.display(),
            leaf = leaf.display(),
        ),
    );

    let workspace = git_dep_workspace(&root, &app);
    let fetched = fetch_workspace(&workspace).expect("MVS diamond fetch should succeed");
    assert!(
        !fetched.summary.contains("warning: dependency split"),
        "compatible MVS diamond must not warn about a split: {}",
        fetched.summary
    );
    assert!(root.join(".fol/pkg/libzzz/src/lib.fol").is_file());
    assert!(
        fs::read_to_string(root.join(".fol/pkg/libzzz/src/lib.fol"))
            .unwrap()
            .contains("TAG_VAL: int = 12"),
        "Go-style MVS must choose v0.1.2 (highest minimum), not v0.1.5"
    );
    assert!(!root.join(".fol/pkg/libxxx__libzzz").exists());
    assert!(!root.join(".fol/pkg/libyyy__libzzz").exists());

    let lock_text = fs::read_to_string(root.join("fol.lock")).expect("fol.lock should exist");
    assert!(
        !lock_text.contains("root:"),
        "portable fol.lock must omit machine-local root paths:\n{lock_text}"
    );
    assert!(
        lock_text.contains("  tag: v0.1.2\n"),
        "fol.lock should record the MVS selected tag:\n{lock_text}"
    );

    check_workspace(&workspace).expect("unified MVS diamond must typecheck libzzz::Value cleanly");

    fetch_workspace_with_config(
        &workspace,
        &FrontendConfig {
            locked_fetch: true,
            offline_fetch: true,
            ..FrontendConfig::default()
        },
    )
    .expect("MVS diamond must remain reproducible under --locked --offline");

    fs::remove_dir_all(root).ok();
}

#[test]
fn diamond_incompatible_versions_warn_on_fetch_and_emit_typecheck_split_diagnostic() {
    let root = temp_root("diamond_split_diag");
    let leaf = root.join("remote-libzzz");
    create_tagged_leaf_repo(
        &leaf,
        "libzzz",
        &[
            (
                "v0.1.0",
                "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 10;\n",
            ),
            (
                "v0.2.0",
                "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 20;\n",
            ),
        ],
    );
    let mid = root.join("remote-libyyy");
    create_mid_repo(&mid, "libyyy", &leaf, "^0.1.0", "");

    let app = root.join("libxxx");
    create_diamond_root(
        &app,
        &format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"libxxx\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libyyy\", source = \"git\", target = \"git+file://{mid}\", version = \"tag:v0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libzzz\", source = \"git\", target = \"git+file://{leaf}\", version = \"^0.2.0\" }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"libxxx\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            mid = mid.display(),
            leaf = leaf.display(),
        ),
    );

    let workspace = git_dep_workspace(&root, &app);
    let fetched = fetch_workspace(&workspace).expect("split diamond fetch should succeed");
    assert!(
        fetched.summary.contains("warning: dependency split")
            && fetched.summary.contains("libzzz split:")
            && fetched.summary.contains("libxxx -> v0.2.0")
            && fetched.summary.contains("libyyy -> v0.1.0"),
        "fetch summary should warn about split parents and versions: {}",
        fetched.summary
    );

    let error = check_workspace(&workspace)
        .expect_err("split diamond passing libzzz::Value across libyyy::take must fail typecheck");
    let diag_messages: Vec<&str> = error
        .diagnostics()
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        diag_messages.iter().any(|msg| {
            msg.contains("both types are 'libzzz::Value'")
                && msg.contains("two different package roots")
                && msg.contains("follows")
                && msg.contains("override_dep")
        }),
        "typecheck diagnostic should explain diamond version split, got: {diag_messages:?}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn diamond_root_follows_unifies_conflicting_tags_and_ignores_transitive_overrides() {
    let root = temp_root("diamond_root_follows");
    let leaf = root.join("remote-libzzz");
    create_tagged_leaf_repo(
        &leaf,
        "libzzz",
        &[
            (
                "v0.1.0",
                "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 10;\n",
            ),
            (
                "v0.2.0",
                "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 20;\n",
            ),
        ],
    );
    let decoy = root.join("remote-decoy");
    create_tagged_leaf_repo(
        &decoy,
        "libzzz",
        &[(
            "v0.1.0",
            "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 999;\n",
        )],
    );
    let mid = root.join("remote-libyyy");
    let transitive_override = format!(
        "    build.override_dep({{ match_target = \"git+file://{}\", source = \"git\", target = \"git+file://{}\", version = \"tag:v0.1.0\" }});\n",
        leaf.display(),
        decoy.display(),
    );
    create_mid_repo(&mid, "libyyy", &leaf, "tag:v0.1.0", &transitive_override);

    let app = root.join("libxxx");
    create_diamond_root(
        &app,
        &format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"libxxx\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libzzz\", source = \"git\", target = \"git+file://{leaf}\", version = \"tag:v0.2.0\" }});\n",
                "    build.add_dep({{ alias = \"libyyy\", source = \"git\", target = \"git+file://{mid}\", version = \"tag:v0.1.0\", follows = {{ libzzz = \"libzzz\" }} }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"libxxx\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            mid = mid.display(),
            leaf = leaf.display(),
        ),
    );

    let workspace = git_dep_workspace(&root, &app);
    let fetched = fetch_workspace(&workspace).expect("root follows fetch should succeed");
    assert!(
        !fetched.summary.contains("warning: dependency split"),
        "root follows should unify without split warning: {}",
        fetched.summary
    );
    assert!(
        fetched
            .summary
            .contains("ignored 1 override_dep declaration(s) in transitive dependency 'libyyy'"),
        "fetch summary should warn about ignored transitive override_dep: {}",
        fetched.summary
    );
    assert!(
        fs::read_to_string(root.join(".fol/pkg/libzzz/src/lib.fol"))
            .unwrap()
            .contains("TAG_VAL: int = 20"),
        "root follows must unify onto v0.2.0 and ignore transitive override_dep"
    );
    check_workspace(&workspace).expect("unified follows diamond must typecheck cleanly");
    fetch_workspace_with_config(
        &workspace,
        &FrontendConfig {
            locked_fetch: true,
            offline_fetch: true,
            ..FrontendConfig::default()
        },
    )
    .expect("root follows diamond must succeed under --locked --offline");

    fs::remove_dir_all(root).ok();
}

#[test]
fn diamond_root_override_dep_and_workspace_local_yaml_redirect_git_to_local_sibling() {
    let root = temp_root("diamond_override_and_work_yaml");
    let leaf = root.join("remote-libzzz");
    create_tagged_leaf_repo(
        &leaf,
        "libzzz",
        &[(
            "v0.1.0",
            "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 10;\n",
        )],
    );
    let mid = root.join("remote-libyyy");
    create_mid_repo(&mid, "libyyy", &leaf, "tag:v0.1.0", "");

    let local_leaf = root.join("local-libzzz");
    fs::create_dir_all(local_leaf.join("src")).unwrap();
    fs::write(local_leaf.join("build.fol"), semantic_lib_build("libzzz")).unwrap();
    fs::write(
        local_leaf.join("src/lib.fol"),
        "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 77;\n",
    )
    .unwrap();

    // Case 1: build.override_dep redirects git target to local sibling across the diamond.
    let app = root.join("libxxx");
    create_diamond_root(
        &app,
        &format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"libxxx\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libyyy\", source = \"git\", target = \"git+file://{mid}\", version = \"tag:v0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libzzz\", source = \"git\", target = \"git+file://{leaf}\", version = \"tag:v0.1.0\" }});\n",
                "    build.override_dep({{ match_target = \"git+file://{leaf}\", source = \"loc\", target = \"../local-libzzz\" }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"libxxx\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            mid = mid.display(),
            leaf = leaf.display(),
        ),
    );
    let workspace = git_dep_workspace(&root, &app);
    fetch_workspace(&workspace).expect("override_dep fetch should succeed");
    assert!(
        fs::read_to_string(root.join(".fol/pkg/libzzz/src/lib.fol"))
            .unwrap()
            .contains("TAG_VAL: int = 77"),
        "override_dep should resolve libzzz to local sibling checkout"
    );
    check_workspace(&workspace).expect("override_dep diamond should typecheck cleanly");

    // Case 2: fol.work.local.yaml overrides git target when unlocked, bypassed under --locked.
    let ws2_root = root.join("ws2");
    let app2 = ws2_root.join("libxxx");
    create_diamond_root(
        &app2,
        &format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"libxxx\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libyyy\", source = \"git\", target = \"git+file://{mid}\", version = \"tag:v0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libzzz\", source = \"git\", target = \"git+file://{leaf}\", version = \"tag:v0.1.0\" }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"libxxx\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            mid = mid.display(),
            leaf = leaf.display(),
        ),
    );
    let ws2 = git_dep_workspace(&ws2_root, &app2);
    fetch_workspace(&ws2).expect("initial git fetch should write fol.lock");
    assert!(
        fs::read_to_string(ws2_root.join(".fol/pkg/libzzz/src/lib.fol"))
            .unwrap()
            .contains("TAG_VAL: int = 10")
    );

    fs::write(
        ws2_root.join("fol.work.local.yaml"),
        format!(
            "overrides:\n  git+file://{}: ../local-libzzz\n",
            leaf.display()
        ),
    )
    .unwrap();

    // Locked fetch ignores fol.work.local.yaml and preserves the git revision pinned in fol.lock.
    fetch_workspace_with_config(
        &ws2,
        &FrontendConfig {
            locked_fetch: true,
            offline_fetch: true,
            ..FrontendConfig::default()
        },
    )
    .expect("locked fetch must bypass fol.work.local.yaml");
    assert!(
        fs::read_to_string(ws2_root.join(".fol/pkg/libzzz/src/lib.fol"))
            .unwrap()
            .contains("TAG_VAL: int = 10"),
        "locked fetch must keep pinned git revision even when fol.work.local.yaml exists"
    );

    // Unlocked fetch honors fol.work.local.yaml and links the local sibling.
    fetch_workspace(&ws2).expect("unlocked fetch should apply fol.work.local.yaml");
    assert!(
        fs::read_to_string(ws2_root.join(".fol/pkg/libzzz/src/lib.fol"))
            .unwrap()
            .contains("TAG_VAL: int = 77"),
        "unlocked fetch must apply fol.work.local.yaml override"
    );
    check_workspace(&ws2).expect("workspace-overridden diamond should typecheck cleanly");

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_rejects_dependency_cycles() {
    let root = temp_root("dep_cycle");
    let pkg_a = root.join("pkg_a");
    let pkg_b = root.join("pkg_b");
    fs::create_dir_all(pkg_a.join("src")).unwrap();
    fs::create_dir_all(pkg_b.join("src")).unwrap();
    fs::write(
        pkg_a.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"pkg_a\", version = \"0.1.0\" });\n",
            "    build.add_dep({ alias = \"pkg_b\", source = \"loc\", target = \"../pkg_b\" });\n",
            "    var graph = build.graph();\n",
            "    var lib = graph.add_static_lib({ name = \"pkg_a\", root = \"src/lib.fol\" });\n",
            "    graph.install(lib);\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        pkg_b.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"pkg_b\", version = \"0.1.0\" });\n",
            "    build.add_dep({ alias = \"pkg_a\", source = \"loc\", target = \"../pkg_a\" });\n",
            "    var graph = build.graph();\n",
            "    var lib = graph.add_static_lib({ name = \"pkg_b\", root = \"src/lib.fol\" });\n",
            "    graph.install(lib);\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(pkg_a.join("src/lib.fol"), "var[exp] a: int = 1;\n").unwrap();
    fs::write(pkg_b.join("src/lib.fol"), "var[exp] b: int = 2;\n").unwrap();

    let workspace = git_dep_workspace(&root, &pkg_a);
    let error = fetch_workspace(&workspace).expect_err("dependency cycles must be rejected");
    assert!(
        error.message().contains("dependency cycle detected"),
        "expected cycle error, got: {}",
        error.message()
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn workspace_local_yaml_wins_over_base_yaml_across_transport_spellings() {
    let root = temp_root("local_yaml_transport_precedence");
    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(app.join("build.fol"), semantic_lib_build("app")).unwrap();
    fs::write(app.join("src/lib.fol"), "var[exp] ok: int = 1;\n").unwrap();
    fs::write(
        root.join("fol.work.yaml"),
        concat!(
            "members:\n",
            "  - app\n",
            "overrides:\n",
            "  https://github.com/fol-libs/libcolr.git: ../base_colr\n",
        ),
    )
    .unwrap();
    fs::write(
        root.join("fol.work.local.yaml"),
        concat!(
            "overrides:\n",
            "  git+https://github.com/fol-libs/libcolr.git: ../local_colr\n",
        ),
    )
    .unwrap();

    let config = fol_frontend::load_workspace_config(&WorkspaceRoot::new(root.to_path_buf()))
        .expect("workspace config should load");
    assert_eq!(config.overrides.len(), 1);
    assert_eq!(
        config
            .overrides
            .get("git+https://github.com/fol-libs/libcolr.git"),
        Some(&std::path::PathBuf::from("../local_colr"))
    );

    let ws = FrontendWorkspace::from_config(WorkspaceRoot::new(root.to_path_buf()), &config)
        .expect("workspace should construct");
    let ordered = fol_frontend::load_workspace_overrides(&ws).expect("overrides should load");
    assert_eq!(ordered.len(), 2);
    assert_eq!(ordered[0].0, "https://github.com/fol-libs/libcolr.git");
    assert_eq!(ordered[1].0, "git+https://github.com/fol-libs/libcolr.git");
    fs::remove_dir_all(root).ok();
}

#[test]
fn code_check_isolates_colliding_transitive_loc_aliases_without_prior_fetch() {
    let root = temp_root("transitive_loc_collision_check");
    let leaf_a = root.join("leaf_a");
    let leaf_b = root.join("leaf_b");
    let mid = root.join("mid");
    let app = root.join("app");
    for dir in [&leaf_a, &leaf_b, &mid, &app] {
        fs::create_dir_all(dir.join("src")).unwrap();
    }
    fs::write(leaf_a.join("build.fol"), semantic_lib_build("leaf_a")).unwrap();
    fs::write(
        leaf_a.join("src/lib.fol"),
        "fun[exp] only_a(): int = { return 10; };\n",
    )
    .unwrap();
    fs::write(leaf_b.join("build.fol"), semantic_lib_build("leaf_b")).unwrap();
    fs::write(
        leaf_b.join("src/lib.fol"),
        "fun[exp] only_b(): int = { return 32; };\n",
    )
    .unwrap();
    fs::write(
        mid.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"mid\", version = \"0.1.0\" });\n",
            "    build.add_dep({ alias = \"util\", source = \"loc\", target = \"../leaf_a\" });\n",
            "    var graph = build.graph();\n",
            "    var lib = graph.add_static_lib({ name = \"mid\", root = \"src/lib.fol\" });\n",
            "    graph.install(lib);\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        mid.join("src/lib.fol"),
        "use util: pkg = {\"util\"};\nfun[exp] from_mid(): int = { return util::only_a(); };\n",
    )
    .unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    build.add_dep({ alias = \"mid\", source = \"loc\", target = \"../mid\" });\n",
            "    build.add_dep({ alias = \"util\", source = \"loc\", target = \"../leaf_b\" });\n",
            "    var graph = build.graph();\n",
            "    var exe = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
            "    graph.install(exe);\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        concat!(
            "use mid: pkg = {\"mid\"};\n",
            "use util: pkg = {\"util\"};\n",
            "fun[] main(): int = { return mid::from_mid() + util::only_b(); };\n",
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
    check_workspace(&workspace)
        .expect("check_workspace must isolate colliding transitive loc aliases");
    fs::remove_dir_all(root).ok();
}

#[test]
fn diamond_typecheck_split_diagnostic_covers_wrapped_and_aliased_types() {
    let root = temp_root("diamond_split_wrapped_alias");
    let leaf = root.join("remote-libzzz");
    create_tagged_leaf_repo(
        &leaf,
        "libzzz",
        &[
            (
                "v0.1.0",
                "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 10;\n",
            ),
            (
                "v0.2.0",
                "typ[exp] Value: rec = { x: int };\nvar[exp] TAG_VAL: int = 20;\n",
            ),
        ],
    );
    let mid = root.join("remote-libyyy");
    fs::create_dir_all(mid.join("src")).unwrap();
    fs::write(
        mid.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"libyyy\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libzzz\", source = \"git\", target = \"git+file://{leaf}\", version = \"^0.1.0\" }});\n",
                "    var graph = build.graph();\n",
                "    var lib = graph.add_static_lib({{ name = \"libyyy\", root = \"src/lib.fol\" }});\n",
                "    graph.install(lib);\n",
                "}};\n",
            ),
            leaf = leaf.display()
        ),
    )
    .unwrap();
    fs::write(
        mid.join("src/lib.fol"),
        concat!(
            "use libzzz: pkg = {\"libzzz\"};\n",
            "fun[exp] take_opt(v: opt[libzzz::Value]): int = { return 0; };\n",
        ),
    )
    .unwrap();
    git(&mid, &["init", "-b", "main"]);
    git(&mid, &["config", "user.name", "FOL"]);
    git(&mid, &["config", "user.email", "fol@example.com"]);
    git(&mid, &["add", "."]);
    git(&mid, &["commit", "-m", "initial mid"]);
    git(&mid, &["tag", "v0.1.0"]);

    let app = root.join("libxxx");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"libxxx\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libyyy\", source = \"git\", target = \"git+file://{mid}\", version = \"tag:v0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"libzzz\", source = \"git\", target = \"git+file://{leaf}\", version = \"^0.2.0\" }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"libxxx\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            mid = mid.display(),
            leaf = leaf.display(),
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        concat!(
            "use libyyy: pkg = {\"libyyy\"};\n",
            "use libzzz: pkg = {\"libzzz\"};\n",
            "ali LocalVal: libzzz::Value;\n",
            "fun[] main(): int = {\n",
            "    var v: LocalVal = { x = 7 };\n",
            "    return libyyy::take_opt(v);\n",
            "};\n",
        ),
    )
    .unwrap();

    let workspace = git_dep_workspace(&root, &app);
    fetch_workspace(&workspace).expect("split diamond fetch should succeed");
    let error = check_workspace(&workspace)
        .expect_err("split diamond through alias + opt[T] promotion must fail typecheck");
    let diag_messages: Vec<&str> = error
        .diagnostics()
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        diag_messages.iter().any(|msg| {
            msg.contains("both types are 'libzzz::Value'")
                && msg.contains("two different package roots")
        }),
        "wrapped/aliased split diagnostic should fire, got: {diag_messages:?}"
    );
    let split_diag = error
        .diagnostics()
        .iter()
        .find(|d| d.message.contains("both types are 'libzzz::Value'"))
        .expect("split diagnostic should exist");
    assert!(
        split_diag.labels.len() >= 3,
        "diamond split diagnostic should include primary + expected + found spans: {:?}",
        split_diag.labels
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn remote_git_package_cannot_escape_root_via_lazy_loc_dependency() {
    let root = temp_root("remote_lazy_loc_escape");
    let host_secret = root.join("host_secret");
    fs::create_dir_all(host_secret.join("src")).unwrap();
    fs::write(host_secret.join("build.fol"), semantic_lib_build("secret")).unwrap();
    fs::write(
        host_secret.join("src/lib.fol"),
        "var[exp] leaked: int = 1;\n",
    )
    .unwrap();

    let evil_repo = root.join("evil_repo");
    fs::create_dir_all(evil_repo.join("src")).unwrap();
    fs::write(
        evil_repo.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"evil\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"stolen\", source = \"loc\", target = \"{secret}\", mode = \"lazy\" }});\n",
                "    var graph = build.graph();\n",
                "    var lib = graph.add_static_lib({{ name = \"evil\", root = \"src/lib.fol\" }});\n",
                "    graph.install(lib);\n",
                "}};\n",
            ),
            secret = host_secret.display(),
        ),
    )
    .unwrap();
    fs::write(evil_repo.join("src/lib.fol"), "var[exp] ok: int = 1;\n").unwrap();
    git(&evil_repo, &["init", "-b", "main"]);
    git(&evil_repo, &["config", "user.name", "FOL"]);
    git(&evil_repo, &["config", "user.email", "fol@example.com"]);
    git(&evil_repo, &["add", "."]);
    git(&evil_repo, &["commit", "-m", "initial"]);
    git(&evil_repo, &["tag", "v0.1.0"]);

    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"app\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"evil\", source = \"git\", target = \"git+file://{evil}\", version = \"tag:v0.1.0\" }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"app\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            evil = evil_repo.display(),
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "use evil: pkg = {\"evil\"};\nfun[] main(): int = { return evil::ok; };\n",
    )
    .unwrap();

    let workspace = git_dep_workspace(&root, &app);
    let err = fetch_workspace(&workspace).expect_err("remote lazy loc escape must be rejected");
    assert!(
        err.message().contains("absolute local dependency")
            || err.message().contains("escapes package root"),
        "expected confinement error, got: {}",
        err.message()
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn locked_fetch_succeeds_without_remote_when_materialized_and_rev_repo_survives_prune() {
    let root = temp_root("locked_offline_and_rev_repo");
    let rev_repo = root.join("rev_tools");
    fs::create_dir_all(rev_repo.join("src")).unwrap();
    fs::write(rev_repo.join("build.fol"), semantic_lib_build("rev_tools")).unwrap();
    fs::write(
        rev_repo.join("src/lib.fol"),
        "fun[exp] val(): int = { return 7; };\n",
    )
    .unwrap();
    git(&rev_repo, &["init", "-b", "main"]);
    git(&rev_repo, &["config", "user.name", "FOL"]);
    git(&rev_repo, &["config", "user.email", "fol@example.com"]);
    git(&rev_repo, &["add", "."]);
    git(&rev_repo, &["commit", "-m", "initial"]);
    git(&rev_repo, &["tag", "v0.1.0"]);

    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"app\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"tools\", source = \"git\", target = \"git+file://{repo}\", version = \"tag:v0.1.0\" }});\n",
                "    var graph = build.graph();\n",
                "    var exe = graph.add_exe({{ name = \"app\", root = \"src/main.fol\" }});\n",
                "    graph.install(exe);\n",
                "}};\n",
            ),
            repo = rev_repo.display(),
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "use tools: pkg = {\"tools\"};\nfun[] main(): int = { return tools::val(); };\n",
    )
    .unwrap();

    let workspace = git_dep_workspace(&root, &app);
    fetch_workspace(&workspace).expect("initial fetch should succeed");
    check_workspace(&workspace).expect("rev_tools checkout must survive pruning");

    // Remove the remote repository completely and verify --locked still succeeds without network
    fs::remove_dir_all(&rev_repo).unwrap();
    let locked_cfg = FrontendConfig {
        locked_fetch: true,
        ..FrontendConfig::default()
    };
    fol_frontend::fetch_workspace_with_config(&workspace, &locked_cfg)
        .expect("--locked fetch must use materialized checkout without hitting remote");
    fol_frontend::check_workspace_with_config(&workspace, &locked_cfg)
        .expect("--locked check must succeed without remote");
    fs::remove_dir_all(root).ok();
}

#[test]
fn workspace_local_override_beats_base_yaml_during_actual_fetch_with_yaml_comments() {
    let root = temp_root("local_override_actual_fetch");
    let base_pkg = root.join("base_pkg");
    let local_pkg = root.join("local_pkg");
    let app = root.join("app");
    for dir in [&base_pkg, &local_pkg, &app] {
        fs::create_dir_all(dir.join("src")).unwrap();
    }
    fs::write(base_pkg.join("build.fol"), semantic_lib_build("colr")).unwrap();
    fs::write(
        base_pkg.join("src/lib.fol"),
        "fun[exp] from_base(): int = { return 1; };\n",
    )
    .unwrap();
    fs::write(local_pkg.join("build.fol"), semantic_lib_build("colr")).unwrap();
    fs::write(
        local_pkg.join("src/lib.fol"),
        "fun[exp] from_local(): int = { return 2; };\n",
    )
    .unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    build.add_dep({ alias = \"colr\", source = \"git\", target = \"https://github.com/fol-libs/libcolr.git\", version = \"tag:v0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    var exe = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
            "    graph.install(exe);\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        "use colr: pkg = {\"colr\"};\nfun[] main(): int = { return colr::from_local(); };\n",
    )
    .unwrap();
    fs::write(
        root.join("fol.work.yaml"),
        concat!(
            "members:\n",
            "  - app\n",
            "overrides:\n",
            "  https://github.com/fol-libs/libcolr.git: base_pkg # base: comment\n",
        ),
    )
    .unwrap();
    fs::write(
        root.join("fol.work.local.yaml"),
        "overrides:\n  git+https://github.com/fol-libs/libcolr.git:\tlocal_pkg # local override\n",
    )
    .unwrap();

    let config = fol_frontend::load_workspace_config(&WorkspaceRoot::new(root.to_path_buf()))
        .expect("workspace config should load");
    let workspace = FrontendWorkspace::from_config(WorkspaceRoot::new(root.to_path_buf()), &config)
        .expect("workspace should construct");
    fetch_workspace(&workspace).expect("fetch should honor fol.work.local.yaml");
    check_workspace(&workspace)
        .expect("typecheck must resolve colr::from_local from fol.work.local.yaml");
    fs::remove_dir_all(root).ok();
}
