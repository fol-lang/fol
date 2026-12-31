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
        if diff && result.changed {
            let rendered = fol_editor::format_unified_diff(
                &result.canonical_path,
                &result.original,
                &result.formatted,
            );
            if check {
                return Err(FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    format!(
                        "{} is not formatted\n{rendered}",
                        result.canonical_path.display()
                    ),
                ));
            }
            return Ok(
                FrontendCommandResult::new("format", "formatted diff").with_payload(rendered)
            );
        }
        if check && result.changed {
            return Err(FrontendError::new(
                FrontendErrorKind::CommandFailed,
                format!("{} is not formatted", result.canonical_path.display()),
            ));
        }
        if diff {
            return Ok(FrontendCommandResult::new("format", "already formatted")
                .with_payload(String::new()));
        }
        return Ok(FrontendCommandResult::new(
            "format",
            format!("already formatted {}", result.canonical_path.display()),
        ));
    }
    fol_editor::editor_format_file(target)
        .map(editor_summary_to_result)
        .map_err(lower_editor_error)
}

/// Format every `.fol` file under a directory, skipping build/VCS artifacts.
fn editor_format_directory_with_options(
    root: &Path,
    check: bool,
    diff: bool,
) -> FrontendResult<FrontendCommandResult> {
    let mut sources = Vec::new();
    collect_fol_sources(root, &mut sources)?;
    sources.sort();
    let mut changed = 0usize;
    let mut unformatted_paths = Vec::new();
    let mut combined_diff = String::new();
    for source in &sources {
        if check || diff {
            let result = fol_editor::format_document_check(source).map_err(lower_editor_error)?;
            if result.changed {
                changed += 1;
                unformatted_paths.push(result.canonical_path.display().to_string());
                if diff {
                    combined_diff.push_str(&fol_editor::format_unified_diff(
                        &result.canonical_path,
                        &result.original,
                        &result.formatted,
                    ));
                }
            }
        } else {
            let summary = fol_editor::editor_format_file(source).map_err(lower_editor_error)?;
            if summary
                .details
                .iter()
                .any(|detail| detail == "changed=true")
            {
                changed += 1;
            }
        }
    }
    if check && changed > 0 {
        let mut msg = format!(
            "{changed} of {} file(s) under {} are not formatted:\n{}",
            sources.len(),
            root.display(),
            unformatted_paths.join("\n")
        );
        if !combined_diff.is_empty() {
            msg.push('\n');
            msg.push_str(&combined_diff);
        }
        return Err(FrontendError::new(FrontendErrorKind::CommandFailed, msg));
    }
    if diff {
        return Ok(if combined_diff.is_empty() {
            FrontendCommandResult::new(
                "format",
                format!(
                    "all {} file(s) under {} are formatted",
                    sources.len(),
                    root.display()
                ),
            )
            .with_payload(String::new())
        } else {
            FrontendCommandResult::new("format", "formatted directory diff")
                .with_payload(combined_diff)
        });
    }
    Ok(FrontendCommandResult::new(
        "tool format",
        format!(
            "formatted {} file(s) under {} ({} changed)",
            sources.len(),
            root.display(),
            changed
        ),
    ))
}

#[cfg(unix)]
type DirVisitKey = (u64, u64);
#[cfg(not(unix))]
type DirVisitKey = std::path::PathBuf;

fn dir_visit_key(path: &Path) -> FrontendResult<DirVisitKey> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).map_err(|error| {
            FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!("failed to inspect '{}': {error}", path.display()),
            )
        })?;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        std::fs::canonicalize(path).map_err(|error| {
            FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!("failed to canonicalize '{}': {error}", path.display()),
            )
        })
    }
}

fn collect_fol_sources(root: &Path, out: &mut Vec<std::path::PathBuf>) -> FrontendResult<()> {
    let canonical_root = std::fs::canonicalize(root).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!("failed to resolve '{}': {error}", root.display()),
        )
    })?;
    let mut visited = std::collections::BTreeSet::new();
    collect_fol_sources_inner(&canonical_root, &canonical_root, out, &mut visited)
}

fn collect_fol_sources_inner(
    source_root: &Path,
    dir: &Path,
    out: &mut Vec<std::path::PathBuf>,
    visited: &mut std::collections::BTreeSet<DirVisitKey>,
) -> FrontendResult<()> {
    let visit_key = dir_visit_key(dir)?;
    if !visited.insert(visit_key) {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "refusing to traverse '{}': directory cycle detected at '{}'",
                source_root.display(),
                dir.display()
            ),
        ));
    }
    let entries = std::fs::read_dir(dir).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!("failed to read '{}': {error}", dir.display()),
        )
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            let Ok(resolved) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !resolved.starts_with(source_root) {
                return Err(FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "symlink '{}' escapes source root '{}'",
                        path.display(),
                        source_root.display()
                    ),
                ));
            }
            if resolved.is_dir() {
                collect_fol_sources_inner(source_root, &resolved, out, visited)?;
            } else if resolved.is_file()
                && path.extension().is_some_and(|extension| extension == "fol")
            {
                out.push(path);
            }
        } else if file_type.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if matches!(
                    name,
                    ".fol" | ".git" | ".direnv" | "target" | "result" | "node_modules" | ".tmp"
                ) {
                    continue;
                }
            }
            collect_fol_sources_inner(source_root, &path, out, visited)?;
        } else if file_type.is_file()
            && path.extension().is_some_and(|extension| extension == "fol")
        {
            out.push(path);
        }
    }
    Ok(())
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
    fn collect_fol_sources_rejects_symlink_loops_and_escapes() {
        let root = temp_root("symlink_guard");
        let outside = root.join("outside");
        let tree = root.join("tree");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(
            outside.join("secret.fol"),
            "fun[] main(): int = { return 0; };\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.join("secret.fol"), tree.join("escape.fol")).unwrap();

        let mut out = Vec::new();
        let err = super::collect_fol_sources(&tree, &mut out)
            .expect_err("escaping symlink must be rejected");
        assert!(err.message().contains("escapes"));

        let loop_tree = root.join("loop_tree");
        std::fs::create_dir_all(&loop_tree).unwrap();
        std::os::unix::fs::symlink(&loop_tree, loop_tree.join("self_loop")).unwrap();
        let mut out = Vec::new();
        let err = super::collect_fol_sources(&loop_tree, &mut out)
            .expect_err("symlink directory loop must be rejected");
        assert!(err.message().contains("cycle"));

        std::fs::remove_dir_all(root).ok();
    }
}
