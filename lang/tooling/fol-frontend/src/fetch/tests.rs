use super::{
    fetch_workspace, fetch_workspace_with_config, prepare_workspace_packages,
    select_package_store_root,
};
use crate::{FrontendConfig, FrontendWorkspace, PackageRoot, WorkspaceRoot};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn semantic_bin_build() -> &'static str {
    concat!(
        "pro[] build(): non = {\n",
        "    var build = .build();\n",
        "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
        "    var graph = .graph();\n",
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
            "    var graph = .graph();\n",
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
fn package_preparation_reads_formal_workspace_members() {
    let root = fol_testkit::TempFixture::new("fol_frontend_prepare");
    let app = root.join("app");
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: Some(root.join("std")),
        package_store_root_override: Some(root.join(".fol/pkg")),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let preparation = prepare_workspace_packages(&workspace).unwrap();

    assert_eq!(preparation.packages.len(), 1);
    assert_eq!(preparation.packages[0].root, app);
    assert_eq!(preparation.packages[0].name, "app");
    assert_eq!(
        preparation.package_config.package_store_root,
        Some(root.join(".fol/pkg").to_string_lossy().to_string())
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn package_preparation_rejects_members_without_formal_build_files() {
    let root = fol_testkit::TempFixture::new("fol_frontend_prepare_missing");
    let app = root.join("app");
    fs::create_dir_all(&app).unwrap();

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

    let error = prepare_workspace_packages(&workspace).unwrap_err();

    assert_eq!(error.kind(), crate::FrontendErrorKind::PackageFailed);
    assert!(error.message().contains("build file"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_workspace_returns_a_command_result_for_prepared_members() {
    let root = fol_testkit::TempFixture::new("fol_frontend_fetch");
    let app = root.join("app");
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();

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

    let result = fetch_workspace(&workspace).unwrap();

    assert_eq!(result.command, "fetch");
    assert!(result
        .summary
        .contains("prepared 1 workspace package(s) and resolved 1 package root(s) into"));
    assert_eq!(result.artifacts.len(), 5);
    assert_eq!(result.artifacts[4].path, Some(app));

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_local_dependency_aliases_materialize_and_refresh() {
    let root = temp_root("local_aliases");
    let app = root.join("app");
    let shared = app.join("shared");
    fs::create_dir_all(shared.join("src")).unwrap();
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(shared.join("build.fol"), semantic_lib_build("shared")).unwrap();
    fs::write(shared.join("src/lib.fol"), "var[exp] answer: int = 7;\n").unwrap();
    fs::write(shared.join("src/obsolete.fol"), "var[exp] old: int = 1;\n").unwrap();
    fs::write(
        app.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "var build = .build();\n",
            "build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "build.add_dep({ alias = \"first\", source = \"loc\", target = \"shared\" });\n",
            "build.add_dep({ alias = \"second\", source = \"loc\", target = \"shared\" });\n",
            "var graph = build.graph();\n",
            "graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "};\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.fol"),
        concat!(
            "use first: pkg = {\"first\"};\n",
            "fun[] main(): int = { return first::answer; };\n",
        ),
    )
    .unwrap();
    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(app.clone()),
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: None,
        package_store_root_override: Some(app.join(".fol/pkg")),
        build_root: app.join(".fol/build"),
        cache_root: app.join(".fol/cache"),
        git_cache_root: app.join(".fol/cache/git"),
        install_prefix: app.join(".fol/install"),
    };
    fetch_workspace(&workspace).unwrap();
    for alias in ["first", "second"] {
        let path = app.join(".fol/pkg").join(alias);
        assert!(path.join("build.fol").is_file(), "missing alias {alias}");
        assert_eq!(
            fs::read_to_string(path.join("src/lib.fol")).unwrap(),
            "var[exp] answer: int = 7;\n"
        );
    }
    fs::write(shared.join("src/lib.fol"), "var[exp] answer: int = 9;\n").unwrap();
    fs::remove_file(shared.join("src/obsolete.fol")).unwrap();
    fetch_workspace(&workspace).unwrap();
    for alias in ["first", "second"] {
        let path = app.join(".fol/pkg").join(alias);
        assert_eq!(
            fs::read_to_string(path.join("src/lib.fol")).unwrap(),
            "var[exp] answer: int = 9;\n"
        );
        assert!(!path.join("src/obsolete.fol").exists());
    }
    assert!(shared.join("build.fol").is_file());
}

#[test]
fn fetch_workspace_materializes_internal_standard_dependencies_under_alias() {
    let root = temp_root("internal_standard");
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
            "    graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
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
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: None,
        package_store_root_override: Some(root.join(".fol/pkg")),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = fetch_workspace(&workspace).unwrap();
    let std_alias_root = root.join(".fol/pkg/std");

    assert!(result
        .artifacts
        .iter()
        .any(|artifact| artifact.label == "std:internal:eager"));
    assert!(std_alias_root.join("build.fol").is_file());
    assert!(std_alias_root.join("fmt/root.fol").is_file());

    fs::remove_dir_all(root).ok();
}

#[test]
fn package_store_root_selection_prefers_frontend_config_then_workspace_then_default() {
    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(PathBuf::from("/tmp/demo")),
        members: Vec::new(),
        std_root_override: None,
        package_store_root_override: Some(PathBuf::from("/tmp/demo/ws-pkg")),
        build_root: PathBuf::from("/tmp/demo/.fol/build"),
        cache_root: PathBuf::from("/tmp/demo/.fol/cache"),
        git_cache_root: PathBuf::from("/tmp/demo/.fol/cache/git"),
        install_prefix: PathBuf::from("/tmp/demo/.fol/install"),
    };
    let config = FrontendConfig {
        package_store_root_override: Some(PathBuf::from("/tmp/demo/config-pkg")),
        ..FrontendConfig::default()
    };

    assert_eq!(
        select_package_store_root(&config, &workspace),
        PathBuf::from("/tmp/demo/config-pkg")
    );
    assert_eq!(
        select_package_store_root(&FrontendConfig::default(), &workspace),
        PathBuf::from("/tmp/demo/ws-pkg")
    );
    assert_eq!(
        select_package_store_root(
            &FrontendConfig::default(),
            &FrontendWorkspace {
                package_store_root_override: None,
                git_cache_root: PathBuf::from("/tmp/demo/.fol/cache/git"),
                ..workspace
            }
        ),
        PathBuf::from("/tmp/demo/.fol/pkg")
    );
}

#[test]
fn fetch_summary_prefers_configured_store_root_in_reported_artifacts() {
    let root = fol_testkit::TempFixture::new("fol_frontend_fetch_summary");
    let app = root.join("app");
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();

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

    let result = fetch_workspace_with_config(&workspace, &config).unwrap();

    assert_eq!(result.artifacts[0].path, Some(root.join(".fol/config-pkg")));
    assert_eq!(result.artifacts[1].path, Some(root.join(".fol/cache")));
    assert_eq!(result.artifacts[2].path, Some(root.join(".fol/cache/git")));
    assert_eq!(result.artifacts[4].path, Some(app));

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_workspace_materializes_git_manifest_dependencies_and_writes_lockfile() {
    let root = temp_root("git_dep");
    let app = root.join("app");
    let remote = root.join("remote-logtiny");
    create_package_repo(&remote, "logtiny", "0.1.0");
    fs::create_dir_all(app.join("src")).expect("should create app package");
    fs::write(
        app.join("build.fol"),
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"app\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"logtiny\", source = \"git\", target = \"git+file://{}\" }});\n",
                "    build.add_dep({{ alias = \"logtiny_alt\", source = \"git\", target = \"git+file://{}\" }});\n",
                "    var graph = build.graph();\n",
                "    var app = graph.add_exe({{ name = \"app\", root = \"src/main.fol\" }});\n",
                "    graph.install(app);\n",
                "    graph.add_run(app);\n",
                "}};\n",
            ),
            remote.display(),
            remote.display()
        ),
    )
    .expect("should write app build");
    fs::write(app.join("src/main.fol"), "var[exp] answer: int = 1;\n")
        .expect("should write app source");

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(app.clone())],
        std_root_override: None,
        package_store_root_override: Some(root.join(".fol/pkg")),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    let result = fetch_workspace(&workspace).expect("fetch should succeed");

    assert!(root.join("fol.lock").is_file());
    let lockfile = fs::read_to_string(root.join("fol.lock")).expect("lockfile should be readable");
    let parsed = fol_package::parse_package_lockfile(&lockfile).unwrap();
    let [entry] = parsed.entries.as_slice() else {
        panic!("two aliases of one package need one pin: {lockfile}");
    };
    assert_eq!(entry.package, "logtiny");
    for alias in ["logtiny", "logtiny_alt"] {
        assert!(root
            .join(".fol/pkg")
            .join(alias)
            .join("src/lib.fol")
            .is_file());
    }
    fs::rename(&remote, root.join("offline-remote")).unwrap();
    fetch_workspace_with_config(
        &workspace,
        &FrontendConfig {
            locked_fetch: true,
            offline_fetch: true,
            ..FrontendConfig::default()
        },
    )
    .expect("locked offline fetch must resolve every alias with the upstream absent");
    assert_eq!(fs::read_to_string(root.join("fol.lock")).unwrap(), lockfile);
    assert!(result.artifacts.iter().any(|artifact| {
        artifact.label == "lockfile" && artifact.path == Some(root.join("fol.lock"))
    }));
    assert!(result.artifacts.iter().any(|artifact| {
        artifact
            .path
            .as_ref()
            .map(|path| path.to_string_lossy().contains("rev_"))
            .unwrap_or(false)
    }));

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_workspace_honors_std_root_override_and_syncs_std_only_aliases() {
    let root = temp_root("std_only_override");
    let custom_std = root.join("custom-std");
    fs::create_dir_all(custom_std.join("src")).unwrap();
    fs::write(custom_std.join("build.fol"), semantic_lib_build("std")).unwrap();
    fs::write(custom_std.join("src/lib.fol"), "var[exp] ok: int = 1;\n").unwrap();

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
            "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
            "    graph.install(app);\n",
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
    let config = FrontendConfig {
        std_root_override: Some(custom_std.clone()),
        ..FrontendConfig::default()
    };

    super::sync_local_dependencies_with_config(&workspace, &config)
        .expect("sync should link std-only internal aliases");
    assert!(root.join(".fol/pkg/std/build.fol").is_file());

    fetch_workspace_with_config(&workspace, &config)
        .expect("fetch should honor FrontendConfig --std-root");
    assert!(root.join(".fol/pkg/std/src/lib.fol").is_file());

    fs::remove_dir_all(root).ok();
}

#[test]
fn fetch_workspace_scopes_colliding_aliases_across_members_under_locked_fetch() {
    let root = temp_root("colliding_alias_lock");
    let repo_a = root.join("remote-a");
    let repo_b = root.join("remote-b");
    create_package_repo(&repo_a, "dep_a", "0.1.0");
    create_package_repo(&repo_b, "dep_b", "0.1.0");

    let member_a = root.join("member_a");
    let member_b = root.join("member_b");
    for (dir, name, repo) in [
        (&member_a, "member_a", &repo_a),
        (&member_b, "member_b", &repo_b),
    ] {
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("build.fol"),
            format!(
                concat!(
                    "pro[] build(): non = {{\n",
                    "    var build = .build();\n",
                    "    build.meta({{ name = \"{name}\", version = \"0.1.0\" }});\n",
                    "    build.add_dep({{ alias = \"dep\", source = \"git\", target = \"git+file://{repo}\" }});\n",
                    "    var graph = build.graph();\n",
                    "    var app = graph.add_exe({{ name = \"{name}\", root = \"src/main.fol\" }});\n",
                    "    graph.install(app);\n",
                    "}};\n",
                ),
                name = name,
                repo = repo.display(),
            ),
        )
        .unwrap();
        fs::write(
            dir.join("src/main.fol"),
            "fun[] main(): int = { return 0; };\n",
        )
        .unwrap();
    }

    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(root.to_path_buf()),
        members: vec![PackageRoot::new(member_a), PackageRoot::new(member_b)],
        std_root_override: None,
        package_store_root_override: Some(root.join(".fol/pkg")),
        build_root: root.join(".fol/build"),
        cache_root: root.join(".fol/cache"),
        git_cache_root: root.join(".fol/cache/git"),
        install_prefix: root.join(".fol/install"),
    };

    fetch_workspace(&workspace).expect("initial fetch with colliding aliases should succeed");
    let lockfile_text = fs::read_to_string(root.join("fol.lock")).unwrap();
    let parsed = fol_package::parse_package_lockfile(&lockfile_text).unwrap();
    assert_eq!(parsed.entries.len(), 2);
    let packages: Vec<&str> = parsed
        .entries
        .iter()
        .map(|entry| entry.package.as_str())
        .collect();
    assert_eq!(packages, ["dep_a", "dep_b"]);
    assert!(!root.join(".fol/pkg/dep").exists());
    let links = fol_package::StoreLinks::read(&root.join(".fol/pkg")).unwrap();
    for (member, package) in [("member_a", "dep_a"), ("member_b", "dep_b")] {
        let found = links.lookup(&root.join(member), None, "dep");
        let fol_package::LinkLookup::Package(found) = found else {
            panic!("{member} has no dep: {found:?}");
        };
        let build = fs::read_to_string(found.join("build.fol")).unwrap();
        assert!(build.contains(package), "{member}: {build}");
    }

    fetch_workspace_with_config(
        &workspace,
        &FrontendConfig {
            locked_fetch: true,
            ..FrontendConfig::default()
        },
    )
    .expect("locked fetch with colliding aliases should succeed");

    fs::remove_dir_all(root).ok();
}

fn create_package_repo(root: &Path, name: &str, version: &str) {
    fs::create_dir_all(root.join("src")).expect("package repo should be creatable");
    fs::write(
        root.join("build.fol"),
        format!("name: {name}\nversion: {version}\n"),
    )
    .expect("package metadata should be writable");
    fs::write(root.join("build.fol"), semantic_lib_build(name))
        .expect("package build should be writable");
    fs::write(root.join("src/lib.fol"), "var[exp] level: int = 1;\n")
        .expect("package source should be writable");
    git(root, &["init"]);
    git(root, &["config", "user.name", "FOL"]);
    git(root, &["config", "user.email", "fol@example.com"]);
    git(root, &["add", "."]);
    git(
        root,
        &["commit", "--no-gpg-sign", "-m", "test: seed fixture"],
    );
}

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(root)
        .status()
        .expect("git command should run");
    assert!(status.success(), "git {:?} should succeed", args);
}
