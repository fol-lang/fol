use super::args::{
    BuildCommand, BuildOptionArgs, BuildStepArgs, CheckCommand, CodeCommand, CodeSubcommand,
    CompileRootArgs, CompleteCommand, CompletionCommand, CompletionShellArg, DirectTargetArg,
    EditorFormatCommand, EditorPathCommand, EditorReferenceCommand, EditorRenameCommand,
    EmitCommand, EmitLoweredCommand, EmitSubcommand, ExplainCommand, FetchCommand, FrontendCommand,
    FrontendOutputArgs, FrontendProfile, FrontendProfileArgs, InitCommand, NewCommand, PackCommand,
    PackSubcommand, ProofSubcommand, RunCommand, TestCommand, ToolCommand, ToolSubcommand,
    TreeCommand, TreeGenerateCommand, TreeSubcommand, UnitCommand, UpdateCommand, WorkCommand,
    WorkSubcommand,
};
use super::parser::{FrontendCli, ParseErrorKind};
use crate::test_env::EnvironmentGuard;
use crate::OutputMode;

fn parse_clean(args: &[&str]) -> FrontendCli {
    let _env = EnvironmentGuard::removed(&["FOL_OUTPUT", "FOL_PROFILE"]);
    FrontendCli::parse_from(args.iter().map(|s| s.to_string()))
}

fn try_parse_clean(args: &[&str]) -> Result<FrontendCli, super::parser::ParseError> {
    let _env = EnvironmentGuard::removed(&["FOL_OUTPUT", "FOL_PROFILE"]);
    FrontendCli::try_parse_from(args.iter().map(|s| s.to_string()))
}

fn expect_rejected(args: &[&str]) -> super::parser::ParseError {
    match try_parse_clean(args) {
        Err(error) => error,
        Ok(cli) => panic!("{args:?} should not have parsed into a command: {cli:?}"),
    }
}

fn default_output_args() -> FrontendOutputArgs {
    FrontendOutputArgs::default()
}

fn default_profile_args() -> FrontendProfileArgs {
    FrontendProfileArgs::default()
}

#[test]
fn derive_root_parser_accepts_empty_invocation() {
    let cli = parse_clean(&["fol"]);

    assert_eq!(cli.output, OutputMode::Human);
    assert_eq!(cli.selected_profile(), FrontendProfile::Debug);
    assert_eq!(cli.command, None);
}

#[test]
fn root_command_families_parse_through_derive_tree() {
    let cli = parse_clean(&["fol", "code", "build"]);

    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand::default()),
        }))
    );
}

#[test]
fn run_command_preserves_passthrough_args() {
    // Everything after `--` is the program's, first token included; a direct
    // target is named before the separator instead.
    let cli = parse_clean(&["fol", "code", "run", "--", "--flag", "value"]);

    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Run(RunCommand {
                output: default_output_args(),
                profile: default_profile_args(),
                target: DirectTargetArg::default(),
                roots: CompileRootArgs::default(),
                options: BuildOptionArgs::default(),
                step: BuildStepArgs::default(),
                locked: false,
                keep_build_dir: false,
                recheck: false,
                deny_admit: false,
                frozen_abi: false,
                args: vec!["--flag".to_string(), "value".to_string()],
            }),
        }))
    );
}

#[test]
fn emit_subcommands_parse_through_derive_tree() {
    let lowered = parse_clean(&["fol", "code", "emit", "lowered"]);

    assert_eq!(
        lowered.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Emit(EmitCommand {
                command: EmitSubcommand::Lowered(EmitLoweredCommand::default()),
            }),
        }))
    );
}

#[test]
fn editor_subcommands_parse_through_derive_tree() {
    let lsp = parse_clean(&["fol", "tool", "lsp"]);
    let format = parse_clean(&["fol", "tool", "format", "demo/main.fol"]);
    let parse = parse_clean(&["fol", "tool", "parse", "demo/main.fol"]);
    let highlight = parse_clean(&["fol", "tool", "highlight", "demo/main.fol"]);
    let symbols = parse_clean(&["fol", "tool", "symbols", "demo/main.fol"]);
    let references = parse_clean(&[
        "fol",
        "tool",
        "references",
        "demo/main.fol",
        "--line",
        "5",
        "--character",
        "11",
    ]);
    let rename = parse_clean(&[
        "fol",
        "tool",
        "rename",
        "demo/main.fol",
        "--line",
        "5",
        "--character",
        "11",
        "count",
    ]);
    let semantic_tokens = parse_clean(&["fol", "tool", "semantic-tokens", "demo/main.fol"]);
    let tree = parse_clean(&["fol", "tool", "tree", "generate", "/tmp/fol-tree"]);

    assert_eq!(
        lsp.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Lsp(UnitCommand),
        }))
    );
    assert_eq!(
        format.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Format(EditorFormatCommand {
                path: Some("demo/main.fol".to_string()),
                check: false,
                diff: false,
                stdin: false,
            }),
        }))
    );
    assert_eq!(
        parse.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Parse(EditorPathCommand {
                path: "demo/main.fol".to_string(),
            }),
        }))
    );
    assert_eq!(
        highlight.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Highlight(EditorPathCommand {
                path: "demo/main.fol".to_string(),
            }),
        }))
    );
    assert_eq!(
        symbols.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Symbols(EditorPathCommand {
                path: "demo/main.fol".to_string(),
            }),
        }))
    );
    assert_eq!(
        references.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::References(EditorReferenceCommand {
                path: "demo/main.fol".to_string(),
                line: 5,
                character: 11,
                exclude_declaration: false,
            }),
        }))
    );
    assert_eq!(
        rename.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Rename(EditorRenameCommand {
                path: "demo/main.fol".to_string(),
                line: 5,
                character: 11,
                new_name: "count".to_string(),
                apply: false,
            }),
        }))
    );
    assert_eq!(
        semantic_tokens.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::SemanticTokens(EditorPathCommand {
                path: "demo/main.fol".to_string(),
            }),
        }))
    );
    assert_eq!(
        tree.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Tree(TreeCommand {
                command: TreeSubcommand::Generate(TreeGenerateCommand {
                    path: "/tmp/fol-tree".to_string(),
                }),
            }),
        }))
    );
}

#[test]
fn editor_subcommands_parse_edge_flags_and_output_modes() {
    let references = parse_clean(&[
        "fol",
        "tool",
        "--output",
        "plain",
        "references",
        "demo/main.fol",
        "--line",
        "5",
        "--character",
        "11",
        "--exclude-declaration",
    ]);
    let rename = parse_clean(&[
        "fol",
        "tool",
        "--output",
        "json",
        "rename",
        "demo/main.fol",
        "--line",
        "5",
        "--character",
        "11",
        "count",
    ]);

    assert_eq!(
        references.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: FrontendOutputArgs {
                output: Some(OutputMode::Plain),
            },
            command: ToolSubcommand::References(EditorReferenceCommand {
                path: "demo/main.fol".to_string(),
                line: 5,
                character: 11,
                exclude_declaration: true,
            }),
        }))
    );
    assert_eq!(
        rename.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: FrontendOutputArgs {
                output: Some(OutputMode::Json),
            },
            command: ToolSubcommand::Rename(EditorRenameCommand {
                path: "demo/main.fol".to_string(),
                line: 5,
                character: 11,
                new_name: "count".to_string(),
                apply: false,
            }),
        }))
    );
}

#[test]
fn unsupported_future_editor_commands_stay_rejected_by_cli() {
    for args in [
        vec!["fol", "tool", "workspace-symbols", "needle"],
        vec!["fol", "tool", "range-format", "demo/main.fol"],
        vec!["fol", "tool", "semanticTokens", "demo/main.fol"],
    ] {
        let error = try_parse_clean(&args).expect_err("future editor command should stay rejected");
        assert!(matches!(error.kind, ParseErrorKind::InvalidSubcommand(_)));
    }
}

#[test]
fn completion_command_parses_requested_shell() {
    let cli = parse_clean(&["fol", "tool", "completion", "bash"]);

    assert_eq!(
        cli.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Completion(CompletionCommand {
                shell: CompletionShellArg::Bash,
            }),
        }))
    );
}

#[test]
fn explain_command_parses_under_the_code_group() {
    let plain = parse_clean(&["fol", "code", "explain", "T1003"]);
    let cmd_json = parse_clean(&["fol", "code", "explain", "R1003", "--output", "json"]);
    let cmd_json_short = parse_clean(&["fol", "code", "explain", "--json", "P1001"]);

    assert_eq!(
        plain.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Explain(ExplainCommand {
                code: "T1003".to_string(),
                output: None,
            }),
        }))
    );
    assert_eq!(
        cmd_json.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Explain(ExplainCommand {
                code: "R1003".to_string(),
                output: Some(OutputMode::Json),
            }),
        }))
    );
    assert_eq!(
        cmd_json_short.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Explain(ExplainCommand {
                code: "P1001".to_string(),
                output: Some(OutputMode::Json),
            }),
        }))
    );
}

#[test]
fn explain_command_requires_a_code() {
    let error = try_parse_clean(&["fol", "code", "explain"]).expect_err("explain needs a code");
    assert!(matches!(error.kind, ParseErrorKind::MissingValue(_)));
}

#[test]
fn top_level_explain_command_is_removed() {
    // `fol explain` no longer exists (it lives under `fol code explain`). The
    // first token becomes a direct input target and the diagnostic code is a
    // stray second positional, which is now rejected rather than dropped: the
    // old behavior quietly tried to compile a file named "explain".
    let error = FrontendCli::try_parse_from(["fol", "explain", "T1003"])
        .expect_err("top-level explain must not resolve to a command");
    match error.kind {
        ParseErrorKind::InvalidInput(message) => {
            assert!(
                message.contains("T1003"),
                "the error should name the stray argument: {message}"
            );
        }
        other => panic!("expected an invalid-input error, got {other:?}"),
    }

    // A lone `fol explain` is still just a direct input target.
    let cli = parse_clean(&["fol", "explain"]);
    assert!(cli.command.is_none());
    assert_eq!(cli.input.as_deref(), Some("explain"));
}

#[test]
fn internal_complete_command_parses_optional_current_token() {
    let cli = parse_clean(&["fol", "_complete", "code", "emit", "lo"]);

    assert_eq!(
        cli.command,
        Some(FrontendCommand::Complete(CompleteCommand {
            tokens: vec!["code".to_string(), "emit".to_string(), "lo".to_string()],
        }))
    );
}

#[test]
fn visible_aliases_parse_to_the_same_root_commands() {
    let build = parse_clean(&["fol", "code", "make"]);
    let check = parse_clean(&["fol", "code", "verify"]);
    let work = parse_clean(&["fol", "w", "info"]);
    let pack = parse_clean(&["fol", "p", "fetch"]);
    let code = parse_clean(&["fol", "c", "build"]);
    let editor = parse_clean(&["fol", "t", "lsp"]);
    let tool = parse_clean(&["fol", "t", "clean"]);
    let fetch = parse_clean(&["fol", "pack", "sync"]);
    let update = parse_clean(&["fol", "pack", "upgrade"]);
    let emit = parse_clean(&["fol", "code", "gen", "lowered"]);
    let clean = parse_clean(&["fol", "tool", "purge"]);

    assert_eq!(
        build.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand::default()),
        }))
    );
    assert_eq!(
        check.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Check(CheckCommand::default()),
        }))
    );
    assert_eq!(
        fetch.command,
        Some(FrontendCommand::Pack(PackCommand {
            output: default_output_args(),
            command: PackSubcommand::Fetch(FetchCommand::default()),
        }))
    );
    assert_eq!(
        update.command,
        Some(FrontendCommand::Pack(PackCommand {
            output: default_output_args(),
            command: PackSubcommand::Update(UpdateCommand::default()),
        }))
    );
    assert_eq!(
        emit.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Emit(EmitCommand {
                command: EmitSubcommand::Lowered(EmitLoweredCommand::default()),
            }),
        }))
    );
    assert_eq!(
        clean.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Clean(UnitCommand),
        }))
    );
    assert_eq!(
        work.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::Info(UnitCommand),
        }))
    );
    assert_eq!(
        pack.command,
        Some(FrontendCommand::Pack(PackCommand {
            output: default_output_args(),
            command: PackSubcommand::Fetch(FetchCommand::default()),
        }))
    );
    assert_eq!(
        code.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand::default()),
        }))
    );
    assert_eq!(
        editor.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Lsp(UnitCommand),
        }))
    );
    assert_eq!(
        tool.command,
        Some(FrontendCommand::Tool(ToolCommand {
            output: default_output_args(),
            command: ToolSubcommand::Clean(UnitCommand),
        }))
    );
}

#[test]
fn output_flag_parses_global_output_mode() {
    let cli = parse_clean(&["fol", "code", "--output", "json", "build"]);

    assert_eq!(cli.output, OutputMode::Human);
    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: FrontendOutputArgs {
                output: Some(OutputMode::Json)
            },
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand::default()),
        }))
    );
}

#[test]
fn root_output_override_is_not_copied_into_command_defaults() {
    let cli = parse_clean(&["fol", "--output", "json", "code", "check"]);

    assert_eq!(cli.output, OutputMode::Json);
    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Check(CheckCommand::default()),
        }))
    );
}

#[test]
fn command_local_output_overrides_are_retained_explicitly() {
    let cli = parse_clean(&[
        "fol", "--output", "json", "code", "--output", "plain", "check", "--output", "human",
    ]);

    assert_eq!(cli.output, OutputMode::Json);
    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: FrontendOutputArgs {
                output: Some(OutputMode::Plain),
            },
            profile: default_profile_args(),
            command: CodeSubcommand::Check(CheckCommand {
                output: FrontendOutputArgs {
                    output: Some(OutputMode::Human),
                },
                ..CheckCommand::default()
            }),
        }))
    );
}

#[test]
fn profile_flags_normalize_to_frontend_profile_selection() {
    let profile = parse_clean(&["fol", "code", "--profile", "release", "build"]);
    let release = parse_clean(&["fol", "code", "--release", "build"]);

    assert_eq!(
        profile.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: FrontendProfileArgs {
                profile: Some(FrontendProfile::Release),
                debug: false,
                release: false,
            },
            command: CodeSubcommand::Build(BuildCommand::default()),
        }))
    );
    assert_eq!(
        release.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: FrontendProfileArgs {
                profile: None,
                debug: false,
                release: true,
            },
            command: CodeSubcommand::Build(BuildCommand::default()),
        }))
    );
}

#[test]
fn subcommand_position_profile_flags_land_on_the_subcommand_args() {
    let cli = parse_clean(&["fol", "code", "build", "--release"]);

    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand {
                profile: FrontendProfileArgs {
                    profile: None,
                    debug: false,
                    release: true,
                },
                ..BuildCommand::default()
            }),
        }))
    );
}

#[test]
fn conflicting_profile_flags_are_rejected_in_every_position() {
    let cases: [&[&str]; 8] = [
        &["fol", "--debug", "--release", "code", "build"],
        &["fol", "--release", "--profile", "debug", "code", "build"],
        &["fol", "code", "--debug", "--release", "build"],
        &["fol", "code", "build", "--debug", "--release"],
        &["fol", "code", "run", "--debug", "--release"],
        &["fol", "code", "check", "--debug", "--release"],
        &["fol", "code", "test", "--debug", "--release"],
        &["fol", "code", "emit", "lowered", "--debug", "--release"],
    ];

    for args in cases {
        let error = try_parse_clean(args).expect_err(&format!("{args:?} should be rejected"));
        match error.kind {
            ParseErrorKind::Conflict(message) => assert!(
                message.contains("mutually exclusive"),
                "{args:?} should report the profile conflict, got: {message}"
            ),
            other => panic!("{args:?} should be a conflict error, got {other:?}"),
        }
    }
}

#[test]
fn cli_env_values_feed_output_and_profile_defaults() {
    let _env = EnvironmentGuard::set(&[("FOL_OUTPUT", "plain"), ("FOL_PROFILE", "release")]);

    let cli = FrontendCli::parse_from(["fol", "code", "build"].iter().map(|s| s.to_string()));

    assert_eq!(cli.output, OutputMode::Plain);
    // The environment seeds the root only; group and subcommand stay sparse so
    // an explicit flag in either position still outranks it.
    assert_eq!(cli.profile, Some(FrontendProfile::Release));
    assert_eq!(cli.selected_profile(), FrontendProfile::Release);
    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand::default()),
        }))
    );
}

#[test]
fn explicit_flags_override_env_values() {
    let _env = EnvironmentGuard::set(&[("FOL_OUTPUT", "plain"), ("FOL_PROFILE", "release")]);

    let cli = FrontendCli::parse_from(
        [
            "fol",
            "code",
            "--output",
            "json",
            "--profile",
            "debug",
            "build",
        ]
        .iter()
        .map(|s| s.to_string()),
    );

    assert_eq!(cli.output, OutputMode::Plain);
    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: FrontendOutputArgs {
                output: Some(OutputMode::Json)
            },
            profile: FrontendProfileArgs {
                profile: Some(FrontendProfile::Debug),
                debug: false,
                release: false,
            },
            command: CodeSubcommand::Build(BuildCommand::default()),
        }))
    );
}

#[test]
fn build_commands_parse_build_option_overrides() {
    let cli = parse_clean(&[
        "fol",
        "code",
        "build",
        "--target",
        "aarch64-macos-gnu",
        "--optimize",
        "release-fast",
        "--build-option",
        "jobs=16",
        "--build-option",
        "strip=true",
    ]);

    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand {
                output: default_output_args(),
                profile: default_profile_args(),
                target: DirectTargetArg::default(),
                roots: CompileRootArgs::default(),
                options: BuildOptionArgs {
                    build_target: Some("aarch64-macos-gnu".to_string()),
                    build_optimize: Some("release-fast".to_string()),
                    build_options: vec!["jobs=16".to_string(), "strip=true".to_string()],
                    define: Vec::new(),
                    sanitize: None,
                },
                step: BuildStepArgs::default(),
                locked: false,
                keep_build_dir: false,
                recheck: false,
                deny_admit: false,
                frozen_abi: false,
            }),
        }))
    );
}

#[test]
fn workspace_code_commands_parse_explicit_step_selection() {
    let build = parse_clean(&["fol", "code", "build", "--step", "docs"]);
    let run = parse_clean(&["fol", "code", "run", "--step", "bench"]);
    let test = parse_clean(&["fol", "code", "test", "--step", "unit"]);
    let check = parse_clean(&["fol", "code", "check", "--step", "lint"]);

    assert_eq!(
        build.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand {
                step: BuildStepArgs {
                    step: Some("docs".to_string()),
                },
                ..BuildCommand::default()
            }),
        }))
    );
    assert_eq!(
        run.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Run(RunCommand {
                step: BuildStepArgs {
                    step: Some("bench".to_string()),
                },
                ..RunCommand::default()
            }),
        }))
    );
    assert_eq!(
        test.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Test(TestCommand {
                step: BuildStepArgs {
                    step: Some("unit".to_string()),
                },
                ..TestCommand::default()
            }),
        }))
    );
    assert_eq!(
        check.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Check(CheckCommand {
                step: BuildStepArgs {
                    step: Some("lint".to_string()),
                },
                ..CheckCommand::default()
            }),
        }))
    );
}

#[test]
fn help_output_points_users_to_subcommand_help() {
    let help = FrontendCli::root_help_text();

    assert!(help.contains("Run `fol <group> <command> --help` for command-specific usage."));
}

#[test]
fn help_output_keeps_global_mode_flags_hidden() {
    let help = FrontendCli::root_help_text();

    // Root help should not show internal flags
    assert!(!help.contains("--dump-lowered"));
    assert!(!help.contains("--build-option"));
    assert!(!help.contains("FILE_OR_FOLDER"));
}

#[test]
fn help_output_mentions_visible_aliases() {
    let help = FrontendCli::root_help_text();

    assert!(help.contains("work"));
    assert!(help.contains("[aliases: w]"));
    assert!(help.contains("pack"));
    assert!(help.contains("[aliases: p]"));
    assert!(help.contains("code"));
    assert!(help.contains("[aliases: c]"));
    assert!(help.contains("tool"));
    assert!(help.contains("[aliases: t]"));
}

#[test]
fn work_subcommands_parse_for_info_and_list() {
    let info = parse_clean(&["fol", "work", "info"]);
    let list = parse_clean(&["fol", "work", "list"]);
    let deps = parse_clean(&["fol", "work", "deps"]);
    let status = parse_clean(&["fol", "work", "status"]);

    assert_eq!(
        info.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::Info(UnitCommand),
        }))
    );
    assert_eq!(
        list.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::List(UnitCommand),
        }))
    );
    assert_eq!(
        deps.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::Deps(UnitCommand),
        }))
    );
    assert_eq!(
        status.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::Status(UnitCommand),
        }))
    );
}

#[test]
fn workspace_flags_parse_for_init_and_new_commands() {
    let init = parse_clean(&["fol", "work", "init", "--workspace"]);
    let new = parse_clean(&["fol", "work", "new", "demo", "--workspace"]);

    assert_eq!(
        init.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::Init(InitCommand {
                workspace: true,
                bin: false,
                lib: false
            }),
        }))
    );
    assert_eq!(
        new.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::New(NewCommand {
                name: "demo".to_string(),
                workspace: true,
                bin: false,
                lib: false,
            }),
        }))
    );
}

#[test]
fn bin_flags_parse_for_init_and_new_commands() {
    let init = parse_clean(&["fol", "work", "init", "--bin"]);
    let new = parse_clean(&["fol", "work", "new", "demo", "--bin"]);

    assert_eq!(
        init.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::Init(InitCommand {
                workspace: false,
                bin: true,
                lib: false
            }),
        }))
    );
    assert_eq!(
        new.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::New(NewCommand {
                name: "demo".to_string(),
                workspace: false,
                bin: true,
                lib: false,
            }),
        }))
    );
}

#[test]
fn lib_flags_parse_for_init_and_new_commands() {
    let init = parse_clean(&["fol", "work", "init", "--lib"]);
    let new = parse_clean(&["fol", "work", "new", "demo", "--lib"]);

    assert_eq!(
        init.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::Init(InitCommand {
                workspace: false,
                bin: false,
                lib: true
            }),
        }))
    );
    assert_eq!(
        new.command,
        Some(FrontendCommand::Work(WorkCommand {
            output: default_output_args(),
            path: None,
            command: WorkSubcommand::New(NewCommand {
                name: "demo".to_string(),
                workspace: false,
                bin: false,
                lib: true,
            }),
        }))
    );
}

#[test]
fn build_command_owns_direct_compile_flags() {
    let cli = parse_clean(&[
        "fol",
        "code",
        "build",
        "--std-root",
        "/tmp/std",
        "--package-store-root",
        "/tmp/pkg",
        "--keep-build-dir",
        "demo",
    ]);

    assert_eq!(
        cli.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand {
                output: default_output_args(),
                profile: default_profile_args(),
                target: DirectTargetArg {
                    input: Some("demo".to_string()),
                },
                roots: CompileRootArgs {
                    std_root: Some("/tmp/std".to_string()),
                    package_store_root: Some("/tmp/pkg".to_string()),
                },
                options: BuildOptionArgs::default(),
                step: BuildStepArgs::default(),
                locked: false,
                keep_build_dir: true,
                recheck: false,
                deny_admit: false,
                frozen_abi: false,
            }),
        }))
    );
}

#[test]
fn fetch_and_locked_workflow_flags_parse_on_commands() {
    let fetch = parse_clean(&["fol", "pack", "fetch", "--locked", "--offline", "--refresh"]);
    let build = parse_clean(&["fol", "code", "build", "--locked"]);
    let run = parse_clean(&["fol", "code", "run", "--locked"]);
    let test = parse_clean(&["fol", "code", "test", "--locked"]);
    let check = parse_clean(&["fol", "code", "check", "--locked"]);

    assert_eq!(
        fetch.command,
        Some(FrontendCommand::Pack(PackCommand {
            output: default_output_args(),
            command: PackSubcommand::Fetch(FetchCommand {
                output: default_output_args(),
                roots: CompileRootArgs::default(),
                locked: true,
                offline: true,
                refresh: true,
            }),
        }))
    );
    assert_eq!(
        build.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Build(BuildCommand {
                output: default_output_args(),
                profile: default_profile_args(),
                target: DirectTargetArg::default(),
                roots: CompileRootArgs::default(),
                options: BuildOptionArgs::default(),
                step: BuildStepArgs::default(),
                locked: true,
                keep_build_dir: false,
                recheck: false,
                deny_admit: false,
                frozen_abi: false,
            }),
        }))
    );
    assert_eq!(
        run.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Run(RunCommand {
                output: default_output_args(),
                profile: default_profile_args(),
                target: DirectTargetArg::default(),
                roots: CompileRootArgs::default(),
                options: BuildOptionArgs::default(),
                step: BuildStepArgs::default(),
                locked: true,
                keep_build_dir: false,
                recheck: false,
                deny_admit: false,
                frozen_abi: false,
                args: Vec::new(),
            }),
        }))
    );
    assert_eq!(
        test.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Test(TestCommand {
                output: default_output_args(),
                profile: default_profile_args(),
                roots: CompileRootArgs::default(),
                options: BuildOptionArgs::default(),
                step: BuildStepArgs::default(),
                path: None,
                locked: true,
                recheck: false,
                deny_admit: false,
                proof_only: false,
                fuzz: None,
                frozen_abi: false,
            }),
        }))
    );
    assert_eq!(
        check.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Check(CheckCommand {
                output: default_output_args(),
                profile: default_profile_args(),
                target: DirectTargetArg::default(),
                roots: CompileRootArgs::default(),
                options: BuildOptionArgs::default(),
                step: BuildStepArgs::default(),
                locked: true,
                recheck: false,
                deny_admit: false,
                frozen_abi: false,
            }),
        }))
    );
}

#[test]
fn emit_subcommands_own_their_specific_flags() {
    let lowered = parse_clean(&[
        "fol",
        "code",
        "emit",
        "lowered",
        "--std-root",
        "/tmp/std",
        "demo",
    ]);

    assert_eq!(
        lowered.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Emit(EmitCommand {
                command: EmitSubcommand::Lowered(EmitLoweredCommand {
                    output: default_output_args(),
                    profile: default_profile_args(),
                    target: DirectTargetArg {
                        input: Some("demo".to_string()),
                    },
                    roots: CompileRootArgs {
                        std_root: Some("/tmp/std".to_string()),
                        package_store_root: None,
                    },
                }),
            }),
        }))
    );
}

#[test]
fn a_second_positional_after_direct_input_is_rejected() {
    // Dropping it silently meant compiling a different file than the one the
    // user named on the command line.
    let error = FrontendCli::try_parse_from(["fol", "first.fol", "second.fol"])
        .expect_err("a second positional should be rejected");
    match error.kind {
        ParseErrorKind::InvalidInput(message) => {
            assert!(
                message.contains("second.fol") && message.contains("first.fol"),
                "the error should name both arguments: {message}"
            );
        }
        other => panic!("expected an invalid-input error, got {other:?}"),
    }
}

#[test]
fn a_stray_positional_is_rejected_by_every_subcommand() {
    // Dropping it reported success for a target that was never looked at:
    // `code check good.fol broken.fol` checked only good.fol and exited 0.
    for (args, stray) in [
        (
            vec!["fol", "code", "check", "good.fol", "broken.fol"],
            "broken.fol",
        ),
        (
            vec!["fol", "code", "build", "good.fol", "broken.fol"],
            "broken.fol",
        ),
        (vec!["fol", "code", "test", "stray"], "stray"),
        (vec!["fol", "code", "explain", "T1003", "R1003"], "R1003"),
        (
            vec!["fol", "code", "emit", "lowered", "good.fol", "stray"],
            "stray",
        ),
        (vec!["fol", "work", "info", "stray"], "stray"),
        (vec!["fol", "work", "list", "stray"], "stray"),
        (vec!["fol", "work", "deps", "stray"], "stray"),
        (vec!["fol", "work", "status", "stray"], "stray"),
        (vec!["fol", "work", "new", "demo", "extra"], "extra"),
        (vec!["fol", "pack", "fetch", "stray"], "stray"),
        (vec!["fol", "tool", "clean", "stray"], "stray"),
        (vec!["fol", "tool", "lsp", "stray"], "stray"),
        (vec!["fol", "tool", "format", "good.fol", "stray"], "stray"),
        (vec!["fol", "tool", "symbols", "good.fol", "stray"], "stray"),
        (
            vec!["fol", "tool", "tree", "generate", "/tmp/fol-tree", "stray"],
            "stray",
        ),
    ] {
        let error = expect_rejected(&args);
        match error.kind {
            ParseErrorKind::InvalidInput(message) => assert!(
                message.contains(stray),
                "{args:?}: the error should name '{stray}': {message}"
            ),
            other => panic!("{args:?}: expected an invalid-input error, got {other:?}"),
        }
    }
}

#[test]
fn the_program_argument_separator_belongs_to_code_run_alone() {
    // `code build` used to swallow `--` and its tail while `code check`
    // rejected them; only the command that starts a program can forward args.
    for args in [
        vec!["fol", "code", "build", "ex.fol", "--", "ignored"],
        vec!["fol", "code", "check", "ex.fol", "--", "ignored"],
    ] {
        let error = expect_rejected(&args);
        match error.kind {
            ParseErrorKind::InvalidInput(message) => assert!(
                message.contains("fol code run"),
                "{args:?}: the error should point at the command that forwards args: {message}"
            ),
            other => panic!("{args:?}: expected an invalid-input error, got {other:?}"),
        }
    }

    let run = parse_clean(&["fol", "code", "run", "ex.fol", "--", "ignored"]);
    assert_eq!(
        run.command,
        Some(FrontendCommand::Code(CodeCommand {
            output: default_output_args(),
            profile: default_profile_args(),
            command: CodeSubcommand::Run(RunCommand {
                target: DirectTargetArg {
                    input: Some("ex.fol".to_string()),
                },
                args: vec!["ignored".to_string()],
                ..RunCommand::default()
            }),
        }))
    );
}

#[test]
fn help_flags_print_usage_instead_of_running_the_command() {
    // `tool clean --help` used to perform the clean and exit 0.
    for (args, expected) in [
        (vec!["fol", "code", "build", "--help"], "fol code build"),
        (vec!["fol", "code", "check", "-h"], "fol code check"),
        (vec!["fol", "code", "run", "--help"], "fol code run"),
        (vec!["fol", "code", "test", "--help"], "fol code test"),
        (
            vec!["fol", "code", "emit", "lowered", "-h"],
            "fol code emit lowered",
        ),
        (vec!["fol", "work", "info", "--help"], "fol work info"),
        (vec!["fol", "work", "list", "-h"], "fol work list"),
        (vec!["fol", "work", "init", "--help"], "fol work init"),
        (vec!["fol", "pack", "fetch", "--help"], "fol pack fetch"),
        (vec!["fol", "pack", "update", "-h"], "fol pack update"),
        (vec!["fol", "tool", "clean", "--help"], "fol tool clean"),
        (vec!["fol", "tool", "lsp", "--help"], "fol tool lsp"),
        (vec!["fol", "tool", "format", "--help"], "fol tool format"),
        (vec!["fol", "tool", "parse", "-h"], "fol tool parse"),
        (
            vec!["fol", "tool", "highlight", "--help"],
            "fol tool highlight",
        ),
        (vec!["fol", "tool", "symbols", "--help"], "fol tool symbols"),
        (vec!["fol", "tool", "rename", "--help"], "fol tool rename"),
        (
            vec!["fol", "tool", "complete", "--help"],
            "fol tool complete",
        ),
        (
            vec!["fol", "tool", "references", "--help"],
            "fol tool references",
        ),
        (
            vec!["fol", "tool", "completion", "--help"],
            "fol tool completion",
        ),
        (
            vec!["fol", "tool", "tree", "generate", "--help"],
            "fol tool tree generate",
        ),
    ] {
        let error = expect_rejected(&args);
        match error.kind {
            ParseErrorKind::Help(text) => assert!(
                text.contains(expected),
                "{args:?}: help should describe `{expected}`: {text}"
            ),
            other => panic!("{args:?}: expected help, got {other:?}"),
        }
    }
}

#[test]
fn root_flags_may_still_follow_a_direct_input() {
    let cli = FrontendCli::try_parse_from(["fol", "main.fol", "--release"])
        .expect("flags after the input should still parse");
    assert_eq!(cli.input.as_deref(), Some("main.fol"));
    assert!(cli.release);
}

#[test]
fn recheck_flag_reaches_check_and_build() {
    for command in ["check", "build"] {
        let cli = parse_clean(&["fol", "code", command, "--recheck"]);
        let recheck = match cli.command {
            Some(FrontendCommand::Code(CodeCommand {
                command: CodeSubcommand::Check(c),
                ..
            })) => c.recheck,
            Some(FrontendCommand::Code(CodeCommand {
                command: CodeSubcommand::Build(c),
                ..
            })) => c.recheck,
            other => panic!("unexpected parse: {other:?}"),
        };
        assert!(recheck, "`code {command} --recheck` sets recheck");
    }
}

#[test]
fn deny_admit_and_proof_opt_flags_parse_on_code_commands() {
    for command in ["check", "build"] {
        let cli = parse_clean(&["fol", "code", command, "--deny-admit"]);
        let deny_admit = match cli.command {
            Some(FrontendCommand::Code(CodeCommand {
                command: CodeSubcommand::Check(c),
                ..
            })) => c.deny_admit,
            Some(FrontendCommand::Code(CodeCommand {
                command: CodeSubcommand::Build(c),
                ..
            })) => c.deny_admit,
            other => panic!("unexpected parse: {other:?}"),
        };
        assert!(deny_admit, "`code {command} --deny-admit` sets deny_admit");
    }

    for removed in ["--proof-opt", "--check-reqs", "--trap"] {
        assert!(
            FrontendCli::try_parse_from(["fol", "code", "build", removed]).is_err(),
            "{removed} flag must stay removed"
        );
    }
}

#[test]
fn proof_tool_parses_axioms_show_and_goals() {
    let parse = |args: &[&str]| match parse_clean(args).command {
        Some(FrontendCommand::Tool(ToolCommand {
            command: ToolSubcommand::Proof(p),
            ..
        })) => p.command,
        other => panic!("unexpected parse: {other:?}"),
    };
    assert_eq!(
        parse(&["fol", "tool", "proof", "axioms", "even_four"]),
        ProofSubcommand::Axioms {
            path: "even_four".to_string()
        }
    );
    assert_eq!(
        parse(&["fol", "tool", "proof", "show", "std::math::gcd"]),
        ProofSubcommand::Show {
            path: "std::math::gcd".to_string()
        }
    );
    assert_eq!(
        parse(&["fol", "tool", "proof", "goals", "src/main.fol:12:5"]),
        ProofSubcommand::Goals {
            file: "src/main.fol".to_string(),
            line: 12,
            column: 5
        }
    );
    assert_eq!(
        parse(&["fol", "tool", "proof", "fuzz"]),
        ProofSubcommand::Fuzz {
            samples: fol_proof::fuzz::DEFAULT_FUZZ_SAMPLES,
        }
    );
    assert_eq!(
        parse(&["fol", "tool", "proof", "fuzz", "128"]),
        ProofSubcommand::Fuzz { samples: 128 }
    );
    assert_eq!(
        parse(&["fol", "tool", "proof", "audit"]),
        ProofSubcommand::Audit {
            path: None,
            strict: false,
        }
    );
    assert_eq!(
        parse(&["fol", "tool", "proof", "audit", "app", "--strict"]),
        ProofSubcommand::Audit {
            path: Some("app".to_string()),
            strict: true,
        }
    );

    let cli = parse_clean(&[
        "fol",
        "code",
        "test",
        "--recheck",
        "--deny-admit",
        "--proof-only",
        "--fuzz=32",
    ]);
    match cli.command {
        Some(FrontendCommand::Code(CodeCommand {
            command: CodeSubcommand::Test(t),
            ..
        })) => {
            assert!(t.recheck);
            assert!(t.deny_admit);
            assert!(t.proof_only);
            assert_eq!(t.fuzz, Some(32));
        }
        other => panic!("unexpected parse: {other:?}"),
    }
}

#[test]
fn cli_supports_test_roots_abi_extra_args_asm_help_and_tool_help() {
    let test_cli = parse_clean(&[
        "fol",
        "code",
        "test",
        "--std-root",
        "/tmp/std",
        "--package-store-root",
        "/tmp/pkg",
    ]);
    match test_cli.command {
        Some(FrontendCommand::Code(CodeCommand {
            command: CodeSubcommand::Test(t),
            ..
        })) => {
            assert_eq!(t.roots.std_root.as_deref(), Some("/tmp/std"));
            assert_eq!(t.roots.package_store_root.as_deref(), Some("/tmp/pkg"));
        }
        other => panic!("unexpected test parse: {other:?}"),
    }

    assert!(
        FrontendCli::try_parse_from(["fol", "tool", "abi", "inspect", "a.json", "extra"]).is_err()
    );
    assert!(FrontendCli::try_parse_from([
        "fol",
        "tool",
        "abi",
        "check",
        "--baseline",
        "a.json",
        "--candidate",
        "b.json",
        "extra",
    ])
    .is_err());

    let asm_help = FrontendCli::try_parse_from(["fol", "tool", "asm", "--help"])
        .expect_err("tool asm --help should return help");
    assert!(matches!(asm_help.kind, crate::cli::ParseErrorKind::Help(_)));

    let asm_cli = parse_clean(&[
        "fol", "tool", "asm", "asm", "in.asm", "--out", "out.o", "--output", "json",
    ]);
    match asm_cli.command {
        Some(FrontendCommand::Tool(ToolCommand {
            command: ToolSubcommand::Asm(asm),
            ..
        })) => {
            assert_eq!(asm.output.output, Some(OutputMode::Json));
            assert!(matches!(
                asm.command,
                crate::cli::AsmToolSubcommand::Assemble { ref output_path, .. } if output_path == "out.o"
            ));
        }
        other => panic!("unexpected asm parse: {other:?}"),
    }

    let tool_help = FrontendCli::try_parse_from(["fol", "tool", "--help"])
        .expect_err("tool --help should return help");
    let help_text = tool_help.to_string();
    for name in ["bind", "abi", "proof", "asm"] {
        assert!(help_text.contains(name), "tool --help missing {name}");
    }

    assert!(
        FrontendCli::try_parse_from(["fol", "code", "check", "--keep-build-dir"]).is_err(),
        "code check must reject --keep-build-dir"
    );
}

#[test]
fn update_takes_the_names_of_packages() {
    let update = parse_clean(&["fol", "pack", "update", "leaf", "--output", "plain", "mid"]);
    let Some(FrontendCommand::Pack(PackCommand {
        command: PackSubcommand::Update(command),
        ..
    })) = update.command
    else {
        panic!("not an update");
    };
    assert_eq!(command.packages, ["leaf", "mid"]);
}

#[test]
fn every_command_accepts_json_behind_its_name() {
    for line in [
        "work init --json",
        "work new demo --json",
        "work info --json",
        "work status --path . --json",
        "pack --json fetch",
        "pack fetch --json",
        "pack update --json",
        "code --json build",
        "code build --json",
        "code run --json",
        "code test --json",
        "code check --json",
        "code emit lowered --json",
        "code explain T1003 --json",
        "tool format . --json",
        "tool proof fuzz --json",
        "tool clean --json",
    ] {
        let args = std::iter::once("fol").chain(line.split(' '));
        let cli = FrontendCli::try_parse_from(args).unwrap_or_else(|error| {
            panic!("`fol {line}` should parse: {error}");
        });
        let config = crate::frontend_config_from_cli(&cli, None);
        assert_eq!(config.output.mode, crate::OutputMode::Json, "fol {line}");
    }
}

#[test]
fn a_rejected_command_line_is_reported_in_the_mode_it_asks_for() {
    for line in [
        "tool format --bogus --json",
        "--json bogus one two",
        "code build --nope --output json",
        "tool complete --output=json x.fol",
        "work new --json",
    ] {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let args = std::iter::once("fol").chain(line.split(' '));
        let code = crate::run_from_args_with_io(args, &mut stdout, &mut stderr);
        assert_eq!(code, 1, "fol {line}");
        let text = String::from_utf8(stderr).unwrap();
        let error: fol_json::Value = fol_json::from_str(&text)
            .unwrap_or_else(|_| panic!("`fol {line}` printed no JSON: {text}"));
        assert_eq!(error["error_count"], fol_json::json!(1), "{text}");
    }
}
