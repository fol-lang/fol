use crate::{
    require_discovered_root, FrontendCommandResult, FrontendConfig, FrontendError,
    FrontendErrorKind, FrontendResult,
};
use std::path::Path;

fn lower_editor_error(error: fol_editor::EditorError) -> FrontendError {
    let mut frontend = FrontendError::new(FrontendErrorKind::CommandFailed, error.message);
    for note in error.notes {
        frontend = frontend.with_note(note);
    }
    frontend
}

fn editor_summary_to_result(summary: fol_editor::EditorCommandSummary) -> FrontendCommandResult {
    let mut details = summary.details;
    details.sort();
    let rendered = if details.is_empty() {
        summary.summary
    } else {
        format!("{} ({})", summary.summary, details.join(", "))
    };
    let mut result = FrontendCommandResult::new(summary.command, rendered);
    if let Some(json_payload) = summary.json_payload {
        result = result.with_json_payload(json_payload);
    }
    result
}

pub fn editor_lsp_command(config: &FrontendConfig) -> FrontendResult<FrontendCommandResult> {
    require_discovered_root(&config.working_directory).map_err(|error| {
        if error.kind() == FrontendErrorKind::WorkspaceNotFound {
            error
                .with_note("start the editor inside a FOL package or workspace root")
                .with_note("or open a package directory before launching `fol tool lsp`")
        } else {
            error
        }
    })?;
    fol_editor::editor_lsp_entrypoint()
        .map(editor_summary_to_result)
        .map_err(lower_editor_error)
}

pub fn editor_lsp_stdio(_config: &FrontendConfig) -> FrontendResult<()> {
    fol_editor::run_lsp_stdio(fol_editor::EditorConfig::default()).map_err(lower_editor_error)
}

pub fn editor_completion_command(
    path: &str,
    line: u32,
    character: u32,
) -> FrontendResult<FrontendCommandResult> {
    fol_editor::editor_completion_file(Path::new(path), fol_editor::LspPosition { line, character })
        .map(editor_summary_to_result)
        .map_err(lower_editor_error)
}

pub fn editor_format_command(path: &str) -> FrontendResult<FrontendCommandResult> {
    editor_format_command_with_options(Some(path), false, false, false)
}

pub fn editor_format_command_with_options(
    path: Option<&str>,
    check: bool,
    diff: bool,
    stdin: bool,
) -> FrontendResult<FrontendCommandResult> {
    if stdin {
        use std::io::Read;
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input).map_err(|e| {
            FrontendError::new(
                FrontendErrorKind::CommandFailed,
                format!("failed to read stdin: {e}"),
            )
        })?;
        if path.is_some_and(|p| Path::new(p).extension().and_then(|e| e.to_str()) == Some("asm")) {
            return Ok(
                FrontendCommandResult::new("format", "unchanged asm stdin").with_payload(input)
            );
        }
        let formatted = fol_editor::format_document(&input);
        if check && formatted != input {
            let message = if diff {
                let d = fol_editor::format_unified_diff(Path::new("<stdin>"), &input, &formatted);
                format!("stdin is not formatted\n{d}")
            } else {
                "stdin is not formatted".to_string()
            };
            return Err(FrontendError::new(
                FrontendErrorKind::CommandFailed,
                message,
            ));
        }
        if check {
            return Ok(
                FrontendCommandResult::new("format", "stdin is already formatted")
                    .with_payload(String::new()),
            );
        }
        if diff {
            let d = fol_editor::format_unified_diff(Path::new("<stdin>"), &input, &formatted);
            return Ok(FrontendCommandResult::new("format", "formatted stdin diff").with_payload(d));
        }
        return Ok(FrontendCommandResult::new("format", "formatted stdin").with_payload(formatted));
    }
    let path = path.ok_or_else(|| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            "expected a file or directory path for `fol tool format`",
        )
    })?;
    let target = Path::new(path);
    if target.is_dir() {
        return editor_format_directory_with_options(target, check, diff);
    }
    let extension = target.extension().and_then(|extension| extension.to_str());
    if target.is_file() && !matches!(extension, Some("fol" | "asm")) {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!("'{path}' is not a `.fol` or `.asm` source; it was left as it is"),
        ));
    }
    if check || diff {
        let result = fol_editor::format_document_check(target).map_err(lower_editor_error)?;
        let path = result.canonical_path.display();
        let rendered = if diff {
            fol_editor::format_unified_diff(
                &diff_path(&result.canonical_path),
                &result.original,
                &result.formatted,
            )
        } else {
            String::new()
        };
        if check && result.changed {
            let mut message = format!("{path} is not formatted");
            if diff {
                message.push('\n');
                message.push_str(&rendered);
            }
            return Err(FrontendError::new(
                FrontendErrorKind::CommandFailed,
                message,
            ));
        }
        let changed: Vec<String> = result
            .changed
            .then(|| path.to_string())
            .into_iter()
            .collect();
        let payload = format_payload(1, &changed, &rendered);
        let summary = if result.changed {
            "formatted diff".to_string()
        } else {
            format!("already formatted {path}")
        };
        let command = FrontendCommandResult::new("format", summary).with_json_payload(payload);
        return Ok(if diff {
            command.with_payload(rendered)
        } else {
            command
        });
    }
    let summary = fol_editor::editor_format_file(target).map_err(lower_editor_error)?;
    let changed = summary
        .details
        .iter()
        .any(|detail| detail == "changed=true");
    let path = target
        .canonicalize()
        .unwrap_or_else(|_| target.to_path_buf());
    let changed: Vec<String> = changed
        .then(|| path.display().to_string())
        .into_iter()
        .collect();
    let payload = format_payload(1, &changed, "");
    Ok(editor_summary_to_result(summary).with_json_payload(payload))
}

/// The JSON payload of a format run: how many files it looked at, which of
/// them it changed or would change, and the diff when one was asked for.
fn format_payload(files: usize, changed: &[String], diff: &str) -> String {
    let mut payload = fol_json::json!({ "files": files, "changed": changed });
    if !diff.is_empty() {
        payload["diff"] = fol_json::json!(diff);
    }
    payload.to_string()
}

/// Format every `.fol` file under a directory, skipping build/VCS artifacts.
fn editor_format_directory_with_options(
    root: &Path,
    check: bool,
    diff: bool,
) -> FrontendResult<FrontendCommandResult> {
    let mut sources = Vec::new();
    let canonical_root = std::fs::canonicalize(root).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!("failed to resolve '{}': {error}", root.display()),
        )
    })?;
    collect_fol_sources(&canonical_root, &mut sources)?;
    sources.sort();
    let mut changed = Vec::new();
    let mut rendered = String::new();
    for source in &sources {
        let result = if check || diff {
            fol_editor::format_document_check(source)
        } else {
            fol_editor::format_document_in_place(source)
        }
        .map_err(lower_editor_error)?;
        if result.changed {
            changed.push(result.canonical_path.display().to_string());
            if diff {
                rendered.push_str(&fol_editor::format_unified_diff(
                    &diff_path(&result.canonical_path),
                    &result.original,
                    &result.formatted,
                ));
            }
        }
    }
    let (files, under) = (sources.len(), root.display());
    if check && !changed.is_empty() {
        let mut message = format!(
            "{} of {files} file(s) under {under} are not formatted:\n{}",
            changed.len(),
            changed.join("\n")
        );
        if diff {
            message.push('\n');
            message.push_str(&rendered);
        }
        return Err(FrontendError::new(
            FrontendErrorKind::CommandFailed,
            message,
        ));
    }
    let payload = format_payload(files, &changed, &rendered);
    if diff {
        let summary = if changed.is_empty() {
            format!("all {files} file(s) under {under} are formatted")
        } else {
            "formatted directory diff".to_string()
        };
        return Ok(FrontendCommandResult::new("format", summary)
            .with_payload(rendered)
            .with_json_payload(payload));
    }
    Ok(FrontendCommandResult::new(
        "tool format",
        format!(
            "formatted {files} file(s) under {under} ({} changed)",
            changed.len()
        ),
    )
    .with_json_payload(payload))
}

/// Collect the `.fol` files below a directory. Symlinks are never followed: a
/// link either names a file this walk already visits or one outside the tree.
fn collect_fol_sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> FrontendResult<()> {
    let unreadable = |error: std::io::Error| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!("failed to read '{}': {error}", dir.display()),
        )
    };
    for entry in std::fs::read_dir(dir).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(unreadable)?;
        if file_type.is_dir() {
            let name = entry.file_name();
            let skipped = [".fol", ".git", ".direnv", "target", "node_modules", ".tmp"];
            if !skipped.iter().any(|skip| name == *skip) {
                collect_fol_sources(&path, out)?;
            }
        } else if file_type.is_file()
            && path.extension().is_some_and(|extension| extension == "fol")
        {
            out.push(path);
        }
    }
    Ok(())
}

/// A path for diff headers: relative to the working directory where possible,
/// so that `patch -p1` and `git apply` find the file.
fn diff_path(path: &Path) -> std::path::PathBuf {
    let relative = std::env::current_dir()
        .and_then(|directory| directory.canonicalize())
        .ok()
        .and_then(|directory| path.strip_prefix(directory).ok().map(Path::to_path_buf));
    relative.unwrap_or_else(|| {
        path.components()
            .filter(|part| matches!(part, std::path::Component::Normal(_)))
            .collect()
    })
}

pub fn editor_parse_command(path: &str) -> FrontendResult<FrontendCommandResult> {
    fol_editor::editor_parse_file(Path::new(path))
        .map(editor_summary_to_result)
        .map_err(lower_editor_error)
}

pub fn editor_highlight_command(path: &str) -> FrontendResult<FrontendCommandResult> {
    fol_editor::editor_highlight_file(Path::new(path))
        .map(editor_summary_to_result)
        .map_err(lower_editor_error)
}

pub fn editor_symbols_command(path: &str) -> FrontendResult<FrontendCommandResult> {
    fol_editor::editor_symbols_file(Path::new(path))
        .map(editor_summary_to_result)
        .map_err(lower_editor_error)
}

pub fn editor_references_command(
    path: &str,
    line: u32,
    character: u32,
    include_declaration: bool,
) -> FrontendResult<FrontendCommandResult> {
    fol_editor::editor_references_file(
        Path::new(path),
        fol_editor::LspPosition { line, character },
        include_declaration,
    )
    .map(editor_summary_to_result)
    .map_err(lower_editor_error)
}

pub fn editor_rename_command(
    path: &str,
    line: u32,
    character: u32,
    new_name: &str,
) -> FrontendResult<FrontendCommandResult> {
    editor_rename_command_with_options(path, line, character, new_name, false)
}

pub fn editor_rename_command_with_options(
    path: &str,
    line: u32,
    character: u32,
    new_name: &str,
    apply: bool,
) -> FrontendResult<FrontendCommandResult> {
    fol_editor::editor_rename_file_with_options(
        Path::new(path),
        fol_editor::LspPosition { line, character },
        new_name,
        apply,
    )
    .map(editor_summary_to_result)
    .map_err(lower_editor_error)
}

pub fn editor_semantic_tokens_command(path: &str) -> FrontendResult<FrontendCommandResult> {
    fol_editor::editor_semantic_tokens_file(Path::new(path))
        .map(editor_summary_to_result)
        .map_err(lower_editor_error)
}

pub fn editor_tree_generate_command(path: &str) -> FrontendResult<FrontendCommandResult> {
    fol_editor::editor_tree_generate_bundle(Path::new(path))
        .map(editor_summary_to_result)
        .map_err(lower_editor_error)
}

pub fn editor_setup_command(
    editor: &str,
    out_dir: Option<&str>,
) -> FrontendResult<FrontendCommandResult> {
    editor_setup_command_with_options(editor, out_dir, false)
}

pub fn editor_setup_command_with_options(
    editor: &str,
    out_dir: Option<&str>,
    force: bool,
) -> FrontendResult<FrontendCommandResult> {
    let summary =
        fol_editor::editor_setup_command_with_options(editor, out_dir.map(Path::new), force)
            .map_err(lower_editor_error)?;
    if out_dir.is_none() {
        return Ok(FrontendCommandResult::new(
            "editor-setup",
            format!("generated {editor} config"),
        )
        .with_payload(summary.summary));
    }
    Ok(editor_summary_to_result(summary))
}

#[cfg(test)]
mod tests {
    use super::{
        editor_format_command, editor_highlight_command, editor_lsp_command, editor_parse_command,
        editor_references_command, editor_rename_command, editor_semantic_tokens_command,
        editor_symbols_command, editor_tree_generate_command,
    };
    use crate::{FrontendConfig, FrontendErrorKind};
    use std::path::Path;

    fn temp_root(label: &str) -> fol_testkit::TempFixture {
        fol_testkit::TempFixture::new(&format!("fol_frontend_editor_{label}"))
    }

    fn editor_fixture_path() -> String {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()
            .expect("workspace root should exist")
            .join("test/apps/fixtures/record_flow/main.fol")
            .to_string_lossy()
            .to_string()
    }

    fn editor_config_with_root() -> (fol_testkit::TempFixture, FrontendConfig) {
        let temp_root = fol_testkit::TempFixture::new("fol_frontend_editor_roundtrip");
        let src = temp_root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            temp_root.join("build.fol"),
            "name: editor_test\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            src.join("main.fol"),
            "fun[] main(): int = {\n    return 0\n};\n",
        )
        .unwrap();
        let working_directory = temp_root.to_path_buf();
        (
            temp_root,
            FrontendConfig {
                working_directory,
                ..FrontendConfig::default()
            },
        )
    }

    #[test]
    fn editor_lsp_command_keeps_public_summary_shape() {
        let (temp_root, config) = editor_config_with_root();
        let lsp = editor_lsp_command(&config).expect("lsp command should succeed");
        assert_eq!(lsp.command, "lsp");
        assert!(lsp.summary.contains("fol tool lsp"));
        assert!(lsp.summary.contains("transport=stdio"));
        assert!(lsp.summary.contains("features="));

        std::fs::remove_dir_all(temp_root).ok();
    }

    #[test]
    fn editor_format_command_keeps_public_summary_shape() {
        let format_root = temp_root("format_summary");
        std::fs::create_dir_all(&format_root).unwrap();
        let format_path = format_root.join("sample.fol");
        std::fs::write(&format_path, "fun[] main(): int = {\nreturn 0;\n};\n").unwrap();
        let format = editor_format_command(format_path.to_str().unwrap())
            .expect("format command should succeed");

        assert_eq!(format.command, "format");
        assert!(format.summary.contains("changed=true"));
        assert!(format.summary.contains("path="));
        assert!(format.summary.contains("changed_lines="));
        assert!(format.summary.contains("style=hybrid-line"));

        std::fs::remove_dir_all(format_root).ok();
    }

    #[test]
    fn editor_parse_command_keeps_public_summary_shape() {
        let path = editor_fixture_path();
        let parse = editor_parse_command(&path).expect("parse command should succeed");

        assert_eq!(parse.command, "parse");
        assert!(parse.summary.contains("record_flow/main.fol"));
        assert!(parse.summary.contains("parse_status=ok"));
        assert!(parse.summary.contains("syntax_tree=(source_file"));
        assert!(parse.summary.contains("error_count=0"));
        assert!(parse.summary.contains("lines="));
    }

    #[test]
    fn editor_highlight_command_keeps_public_summary_shape() {
        let path = editor_fixture_path();
        let highlight = editor_highlight_command(&path).expect("highlight command should succeed");

        assert_eq!(highlight.command, "highlight");
        assert!(highlight.summary.contains("capture_count="));
        assert!(highlight.summary.contains("capture="));
        assert!(highlight.summary.contains("capture_kinds="));
        assert!(highlight.summary.contains("parse_status=ok"));
        assert!(highlight.summary.contains("intrinsic_names="));
    }

    #[test]
    fn editor_symbols_command_keeps_public_summary_shape() {
        let path = editor_fixture_path();
        let symbols = editor_symbols_command(&path).expect("symbols command should succeed");

        assert_eq!(symbols.command, "symbols");
        assert!(symbols.summary.contains("symbol_count="));
        assert!(symbols.summary.contains("scope_count="));
        assert!(symbols.summary.contains("symbol=symbol."));
    }

    #[test]
    fn editor_references_command_keeps_public_summary_shape() {
        let path = editor_fixture_path();
        let references = editor_references_command(&path, 5, 11, true)
            .expect("references command should succeed");

        assert_eq!(references.command, "references");
        assert!(references.summary.contains("reference_count="));
        assert!(references.summary.contains("include_declaration=true"));
        assert!(references.summary.contains("path="));
    }

    #[test]
    fn editor_rename_command_keeps_public_summary_shape() {
        let root = temp_root("rename_summary_shape");
        std::fs::create_dir_all(root.join("src")).expect("should create rename fixture src dir");
        std::fs::write(
            root.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
                "    var graph = build.graph();\n",
                "    var app = graph.add_exe({ name = \"demo\", root = \"src/main.fol\", fol_model = \"core\" });\n",
                "    graph.install(app);\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("should write rename fixture build file");
        std::fs::write(
            root.join("src/main.fol"),
            concat!(
                "fun[] helper(): int = {\n",
                "    return 7;\n",
                "};\n",
                "\n",
                "fun[] main(): int = {\n",
                "    return helper();\n",
                "};\n",
            ),
        )
        .expect("should write rename fixture entry");
        let path = root.join("src/main.fol").to_string_lossy().to_string();
        let rename =
            editor_rename_command(&path, 5, 11, "count").expect("rename command should succeed");

        assert_eq!(rename.command, "rename");
        assert!(rename.summary.contains("edit_count="));
        assert!(rename.summary.contains("new_name=count"));
        assert!(rename.summary.contains("path="));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn editor_semantic_tokens_command_keeps_public_summary_shape() {
        let path = editor_fixture_path();
        let semantic_tokens =
            editor_semantic_tokens_command(&path).expect("semantic-tokens command should succeed");

        assert_eq!(semantic_tokens.command, "semantic-tokens");
        assert!(semantic_tokens.summary.contains("token_count="));
        assert!(semantic_tokens.summary.contains("legend="));
        assert!(semantic_tokens.summary.contains("path="));
    }

    #[test]
    fn editor_tree_generate_command_keeps_public_summary_shape() {
        let tree_root = temp_root("tree_summary");
        let tree = editor_tree_generate_command(tree_root.to_str().unwrap())
            .expect("tree generate command should succeed");

        assert_eq!(tree.command, "tree generate");
        assert!(tree.summary.contains("tree-sitter bundle ready"));
        assert!(tree.summary.contains("query_files="));
        assert!(tree.summary.contains("corpus_files="));

        std::fs::remove_dir_all(tree_root).ok();
    }

    #[test]
    fn editor_file_commands_wrap_missing_path_failures_as_frontend_errors() {
        let error = editor_parse_command("test/apps/fixtures/record_flow/missing.fol")
            .expect_err("missing files should fail");

        assert_eq!(error.kind(), FrontendErrorKind::CommandFailed);
        assert!(error.message().contains("failed to read"));
    }

    #[test]
    fn editor_lsp_command_adds_editor_specific_workspace_guidance() {
        let root = fol_testkit::TempFixture::new("fol_frontend_editor_missing_root");
        let config = FrontendConfig {
            working_directory: root.to_path_buf(),
            ..FrontendConfig::default()
        };
        std::fs::create_dir_all(&config.working_directory).unwrap();

        let error = editor_lsp_command(&config).expect_err("missing roots should fail");

        assert_eq!(error.kind(), FrontendErrorKind::WorkspaceNotFound);
        assert!(error
            .notes()
            .iter()
            .any(|note| note.contains("start the editor inside a FOL package or workspace root")));
        assert!(error
            .notes()
            .iter()
            .any(|note| note.contains("fol tool lsp")));

        std::fs::remove_dir_all(&config.working_directory).ok();
    }

    #[test]
    #[cfg(unix)]
    fn formatting_a_folder_ignores_every_symlink_in_it() {
        let root = temp_root("symlink_guard");
        let outside = root.join("outside");
        let tree = root.join("tree");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(tree.join("a/result")).unwrap();
        let source = "fun[] main(): int = {\nreturn 0;\n};\n";
        std::fs::write(outside.join("other.fol"), source).unwrap();
        std::fs::write(tree.join("a/main.fol"), source).unwrap();
        std::fs::write(tree.join("a/result/lib.fol"), source).unwrap();
        for (target, link) in [
            (outside.join("other.fol"), "file.fol"),
            (outside.clone(), "result"),
            (tree.join("a"), "sibling"),
            (tree.clone(), "self_loop"),
            (tree.join("missing"), "dangling.fol"),
        ] {
            std::os::unix::fs::symlink(target, tree.join(link)).unwrap();
        }

        let result = editor_format_command(tree.to_str().unwrap()).unwrap();
        assert!(
            result.summary.contains("formatted 2 file(s)")
                && result.summary.contains("(2 changed)"),
            "{}",
            result.summary
        );
        let untouched = std::fs::read_to_string(outside.join("other.fol")).unwrap();
        assert_eq!(untouched, source);

        std::fs::remove_dir_all(root).ok();
    }
}
