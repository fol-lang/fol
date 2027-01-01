use crate::{
    FrontendArtifactKind, FrontendArtifactSummary, FrontendCommandResult, FrontendError,
    FrontendErrorKind, FrontendResult, WORKSPACE_FILE_NAME,
};
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageTargetKind {
    Bin,
    Lib,
}

pub fn package_target_kind(bin: bool, lib: bool) -> PackageTargetKind {
    if lib && !bin {
        PackageTargetKind::Lib
    } else {
        PackageTargetKind::Bin
    }
}

pub fn init_current_dir(root: &Path) -> FrontendResult<FrontendCommandResult> {
    init_package_root(root, PackageTargetKind::Bin)
}

pub fn init_package_root(
    root: &Path,
    target: PackageTargetKind,
) -> FrontendResult<FrontendCommandResult> {
    let source_file = match target {
        PackageTargetKind::Bin => "main.fol",
        PackageTargetKind::Lib => "lib.fol",
    };
    write_starter_files(&[
        (
            root.join("src").join(source_file),
            starter_source_template(target).to_string(),
        ),
        (root.join("build.fol"), starter_build_file(root, target)),
    ])?;

    Ok(
        FrontendCommandResult::new("init", "initialized current directory").with_artifact(
            FrontendArtifactSummary::new(
                FrontendArtifactKind::PackageRoot,
                "current-directory",
                Some(root.to_path_buf()),
            ),
        ),
    )
}

pub fn init_workspace_root(root: &Path) -> FrontendResult<FrontendCommandResult> {
    write_starter_files(&[(root.join(WORKSPACE_FILE_NAME), String::new())])?;

    Ok(
        FrontendCommandResult::new("init", "initialized workspace root").with_artifact(
            FrontendArtifactSummary::new(
                FrontendArtifactKind::WorkspaceRoot,
                "workspace-root",
                Some(root.to_path_buf()),
            ),
        ),
    )
}

/// Writes the starter files, or none of them when one would replace other text.
fn write_starter_files(files: &[(PathBuf, String)]) -> FrontendResult<()> {
    for (path, text) in files {
        let taken = match fs::read(path) {
            Ok(present) => present != text.as_bytes(),
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        };
        if taken {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!("'{}' already exists; nothing was written", path.display()),
            )
            .with_note("choose an empty directory, or move the file away first"));
        }
    }
    for (path, text) in files {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
    }
    Ok(())
}

pub fn init_root(
    root: &Path,
    workspace: bool,
    target: PackageTargetKind,
) -> FrontendResult<FrontendCommandResult> {
    if workspace {
        init_workspace_root(root)
    } else {
        init_package_root(root, target)
    }
}

pub fn new_project(parent: &Path, name: &str) -> FrontendResult<FrontendCommandResult> {
    new_project_with_mode(parent, name, false, PackageTargetKind::Bin)
}

pub fn new_project_with_mode(
    parent: &Path,
    name: &str,
    workspace: bool,
    target: PackageTargetKind,
) -> FrontendResult<FrontendCommandResult> {
    let mut parts = Path::new(name).components();
    if !matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!("'{name}' is not a project name; give the name of one new directory"),
        ));
    }
    let root = parent.join(name);
    init_root(&root, workspace, target).map(|result| FrontendCommandResult {
        command: "new".to_string(),
        summary: format!("created project '{}'", name),
        artifacts: result.artifacts,
        payload: None,
        json_payload: None,
        timing: None,
        diagnostics: Vec::new(),
    })
}

fn starter_source_template(target: PackageTargetKind) -> &'static str {
    match target {
        // The binary scaffold's build.fol declares bundled `std` and the `memo`
        // model, so its source has to actually use a hosted API.
        PackageTargetKind::Bin => concat!(
            "use std: pkg = {\"std\"};\n",
            "\n",
            "pro[] main(): int = {\n",
            "    std::io::echo_str(\"hello from fol\");\n",
            "    return 0;\n",
            "};\n",
        ),
        PackageTargetKind::Lib => "fun[exp] demo(): int = {\n    return 0\n};\n",
    }
}

/// The manifest name has to be the identifier the package loader derives from
/// the same directory, so both sides go through one sanitizer.
fn starter_package_name(root: &Path) -> String {
    root.file_name()
        .and_then(|name| name.to_str())
        .and_then(fol_stream::sanitize_package_name)
        .unwrap_or_else(|| "app".to_string())
}

/// The release of this compiler, without the name of a preview.
fn starter_minimum_version() -> &'static str {
    let version = fol_package::COMPILER_VERSION;
    version
        .split_once('-')
        .map_or(version, |(release, _)| release)
}

fn starter_build_file(root: &Path, target: PackageTargetKind) -> String {
    let package_name = starter_package_name(root);
    let minimum = starter_minimum_version();
    match target {
        PackageTargetKind::Bin => format!(
            concat!(
                "// build.fol is the package build entry file.\n",
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.require_fol({{ minimum = \"{minimum}\" }});\n",
                "    build.meta({{ name = \"{package_name}\", version = \"0.1.0\" }});\n",
                "    build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n",
                "    var graph = build.graph();\n",
                "    var app = graph.add_exe({{ name = \"{package_name}\", root = \"src/main.fol\", fol_model = \"memo\" }});\n",
                "    graph.install(app);\n",
                "    graph.add_run(app);\n",
                "}};\n",
            ),
            package_name = package_name,
            minimum = minimum,
        ),
        PackageTargetKind::Lib => format!(
            concat!(
                "// build.fol is the package build entry file.\n",
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.require_fol({{ minimum = \"{minimum}\" }});\n",
                "    build.meta({{ name = \"{package_name}\", version = \"0.1.0\" }});\n",
                "    var graph = build.graph();\n",
                "    var lib = graph.add_static_lib({{ name = \"{package_name}\", root = \"src/lib.fol\" }});\n",
                "    graph.install(lib);\n",
                "}};\n",
            ),
            package_name = package_name,
            minimum = minimum,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        init_current_dir, init_package_root, init_root, init_workspace_root, new_project,
        new_project_with_mode, package_target_kind, starter_package_name, PackageTargetKind,
    };
    use crate::FrontendArtifactKind;
    use std::fs;

    #[test]
    fn init_shell_returns_current_directory_summary() {
        let root = fol_testkit::TempFixture::new("fol_frontend_init_shell")
            .path()
            .join("demo");
        let result = init_current_dir(&root).unwrap();

        assert_eq!(result.command, "init");
        assert_eq!(result.summary, "initialized current directory");
        assert_eq!(result.artifacts.len(), 1);
        assert_eq!(result.artifacts[0].kind, FrontendArtifactKind::PackageRoot);
        assert_eq!(result.artifacts[0].path.as_ref(), Some(&root));
    }

    #[test]
    fn init_shell_creates_package_scaffold_in_current_directory() {
        let root = fol_testkit::TempFixture::new("fol_frontend_init_pkg");
        fs::create_dir_all(&root).unwrap();

        init_current_dir(&root).unwrap();

        assert!(root.join("src").is_dir());
        assert!(root.join("src/main.fol").is_file());
        assert!(root.join("build.fol").is_file());
        assert_eq!(
            fs::read_to_string(root.join("build.fol")).unwrap(),
            format!(
                concat!(
                    "// build.fol is the package build entry file.\n",
                    "pro[] build(): non = {{\n",
                    "    var build = .build();\n",
                    "    build.require_fol({{ minimum = \"{minimum}\" }});\n",
                    "    build.meta({{ name = \"{package}\", version = \"0.1.0\" }});\n",
                    "    build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n",
                    "    var graph = build.graph();\n",
                    "    var app = graph.add_exe({{ name = \"{package}\", root = \"src/main.fol\", fol_model = \"memo\" }});\n",
                    "    graph.install(app);\n",
                    "    graph.add_run(app);\n",
                    "}};\n",
                ),
                minimum = super::starter_minimum_version(),
                package = root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .expect("fixture directory name should be utf8"),
            )
        );
        assert!(
            !fs::read_to_string(root.join("build.fol"))
                .unwrap()
                .contains("fol_model = \"alloc\""),
            "scaffolded build.fol should not emit the stale alloc model spelling"
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn bin_target_scaffolding_uses_main_entry_file() {
        let root = fol_testkit::TempFixture::new("fol_frontend_bin_target");
        fs::create_dir_all(&root).unwrap();

        init_package_root(&root, PackageTargetKind::Bin).unwrap();

        assert!(root.join("src/main.fol").is_file());
        assert_eq!(
            fs::read_to_string(root.join("src/main.fol")).unwrap(),
            concat!(
                "use std: pkg = {\"std\"};\n",
                "\n",
                "pro[] main(): int = {\n",
                "    std::io::echo_str(\"hello from fol\");\n",
                "    return 0;\n",
                "};\n",
            )
        );

        fs::remove_dir_all(root).ok();
    }

    // The scaffolded build.fol declares bundled `std`; the scaffolded source has
    // to import and use it, or the dependency is unjustified.
    #[test]
    fn bin_scaffold_source_uses_the_declared_std_dependency() {
        let root = fol_testkit::TempFixture::new("fol_frontend_bin_std_use");
        fs::create_dir_all(&root).unwrap();

        init_package_root(&root, PackageTargetKind::Bin).unwrap();

        let build = fs::read_to_string(root.join("build.fol")).unwrap();
        let source = fs::read_to_string(root.join("src/main.fol")).unwrap();

        assert!(
            build.contains(
                "build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });"
            ),
            "scaffolded build.fol should declare bundled std, got: {build}"
        );
        assert!(
            source.contains("use std: pkg = {\"std\"};"),
            "scaffolded main.fol should import the declared std alias, got: {source}"
        );
        assert!(
            source.contains("std::io::"),
            "scaffolded main.fol should call a hosted std API, got: {source}"
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn lib_target_scaffolding_uses_library_entry_file() {
        let root = fol_testkit::TempFixture::new("fol_frontend_lib_target");
        fs::create_dir_all(&root).unwrap();

        init_package_root(&root, PackageTargetKind::Lib).unwrap();

        assert!(root.join("src/lib.fol").is_file());
        assert_eq!(
            fs::read_to_string(root.join("src/lib.fol")).unwrap(),
            "fun[exp] demo(): int = {\n    return 0\n};\n"
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn bin_target_scaffolding_locks_documented_build_file_template() {
        let root = fol_testkit::TempFixture::new("fol_frontend_bin_build_template");
        fs::create_dir_all(&root).unwrap();

        init_package_root(&root, PackageTargetKind::Bin).unwrap();

        assert_eq!(
            fs::read_to_string(root.join("build.fol")).unwrap(),
            format!(
                concat!(
                    "// build.fol is the package build entry file.\n",
                    "pro[] build(): non = {{\n",
                    "    var build = .build();\n",
                    "    build.require_fol({{ minimum = \"{minimum}\" }});\n",
                    "    build.meta({{ name = \"{package}\", version = \"0.1.0\" }});\n",
                    "    build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n",
                    "    var graph = build.graph();\n",
                    "    var app = graph.add_exe({{ name = \"{package}\", root = \"src/main.fol\", fol_model = \"memo\" }});\n",
                    "    graph.install(app);\n",
                    "    graph.add_run(app);\n",
                    "}};\n",
                ),
                minimum = super::starter_minimum_version(),
                package = root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .expect("fixture directory name should be utf8"),
            )
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn lib_target_scaffolding_locks_documented_build_file_template() {
        let root = fol_testkit::TempFixture::new("fol_frontend_lib_build_template");
        fs::create_dir_all(&root).unwrap();

        init_package_root(&root, PackageTargetKind::Lib).unwrap();

        assert_eq!(
            fs::read_to_string(root.join("build.fol")).unwrap(),
            format!(
                concat!(
                    "// build.fol is the package build entry file.\n",
                    "pro[] build(): non = {{\n",
                    "    var build = .build();\n",
                    "    build.require_fol({{ minimum = \"{minimum}\" }});\n",
                    "    build.meta({{ name = \"{package}\", version = \"0.1.0\" }});\n",
                    "    var graph = build.graph();\n",
                    "    var lib = graph.add_static_lib({{ name = \"{package}\", root = \"src/lib.fol\" }});\n",
                    "    graph.install(lib);\n",
                    "}};\n",
                ),
                minimum = super::starter_minimum_version(),
                package = root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .expect("fixture directory name should be utf8"),
            )
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_init_creates_workspace_root_file() {
        let root = fol_testkit::TempFixture::new("fol_frontend_init_ws");
        fs::create_dir_all(&root).unwrap();

        let result = init_workspace_root(&root).unwrap();

        assert_eq!(
            result.artifacts[0].kind,
            FrontendArtifactKind::WorkspaceRoot
        );
        assert!(root.join("fol.work.yaml").is_file());

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn new_project_creates_named_directory_and_package_scaffold() {
        let parent = fol_testkit::TempFixture::new("fol_frontend_new_parent");
        fs::create_dir_all(&parent).unwrap();

        let result = new_project(&parent, "demo").unwrap();
        let root = parent.join("demo");

        assert_eq!(result.command, "new");
        assert!(root.join("src").is_dir());
        assert!(root.join("build.fol").is_file());
        assert_eq!(
            fs::read_to_string(root.join("build.fol")).unwrap(),
            concat!(
                "// build.fol is the package build entry file.\n",
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.require_fol({ minimum = \"",
                env!("CARGO_PKG_VERSION"),
                "\" });\n",
                "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
                "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n",
                "    var graph = build.graph();\n",
                "    var app = graph.add_exe({ name = \"demo\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
                "    graph.install(app);\n",
                "    graph.add_run(app);\n",
                "};\n",
            )
        );

        fs::remove_dir_all(parent).ok();
    }

    #[test]
    fn workspace_mode_switches_init_and_new_into_workspace_roots() {
        let init_root_dir = fol_testkit::TempFixture::new("fol_frontend_init_mode");
        let new_parent = fol_testkit::TempFixture::new("fol_frontend_new_mode");
        fs::create_dir_all(&init_root_dir).unwrap();
        fs::create_dir_all(&new_parent).unwrap();

        let init_result = init_root(&init_root_dir, true, PackageTargetKind::Bin).unwrap();
        let new_result =
            new_project_with_mode(&new_parent, "demo", true, PackageTargetKind::Bin).unwrap();

        assert_eq!(
            init_result.artifacts[0].kind,
            FrontendArtifactKind::WorkspaceRoot
        );
        assert_eq!(
            new_result.artifacts[0].kind,
            FrontendArtifactKind::WorkspaceRoot
        );
        assert!(init_root_dir.join("fol.work.yaml").is_file());
        assert!(new_parent.join("demo").join("fol.work.yaml").is_file());

        fs::remove_dir_all(init_root_dir).ok();
        fs::remove_dir_all(new_parent).ok();
    }

    #[test]
    fn package_target_selection_prefers_library_when_requested() {
        assert_eq!(package_target_kind(false, false), PackageTargetKind::Bin);
        assert_eq!(package_target_kind(true, false), PackageTargetKind::Bin);
        assert_eq!(package_target_kind(false, true), PackageTargetKind::Lib);
    }

    #[test]
    fn package_mode_switches_init_and_new_into_library_roots() {
        let init_root_dir = fol_testkit::TempFixture::new("fol_frontend_init_lib");
        let new_parent = fol_testkit::TempFixture::new("fol_frontend_new_lib");
        fs::create_dir_all(&init_root_dir).unwrap();
        fs::create_dir_all(&new_parent).unwrap();

        init_root(&init_root_dir, false, PackageTargetKind::Lib).unwrap();
        new_project_with_mode(&new_parent, "demo", false, PackageTargetKind::Lib).unwrap();

        assert!(init_root_dir.join("src/lib.fol").is_file());
        assert!(new_parent.join("demo").join("src/lib.fol").is_file());

        fs::remove_dir_all(init_root_dir).ok();
        fs::remove_dir_all(new_parent).ok();
    }

    #[test]
    fn package_manifest_sanitizes_names_from_root_directories() {
        let root = std::env::temp_dir().join("123-invalid-name");
        assert_eq!(starter_package_name(&root), "_123_invalid_name");
    }

    #[test]
    fn scaffolded_manifest_name_matches_the_package_the_loader_derives() {
        let parent = fol_testkit::TempFixture::new("fol_frontend_hyphen_scaffold");
        fs::create_dir_all(&parent).unwrap();

        new_project(&parent, "my-proj").unwrap();
        let root = parent.join("my-proj");
        let manifest = fs::read_to_string(root.join("build.fol")).unwrap();

        let loader_name = fol_stream::Source::init(
            root.join("build.fol").to_str().unwrap(),
            fol_stream::SourceType::File,
        )
        .expect("a hyphenated package root must still load")[0]
            .package
            .clone();

        assert_eq!(loader_name, "my_proj");
        assert!(
            manifest.contains(&format!("name = \"{loader_name}\"")),
            "manifest and loader must agree on the package name: {manifest}"
        );

        fs::remove_dir_all(parent).ok();
    }
}
