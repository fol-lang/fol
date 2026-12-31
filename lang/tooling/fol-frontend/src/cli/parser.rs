use crate::ansi::Colored;
use crate::OutputMode;

use super::args::*;
use super::options;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const AFTER_HELP: &str = "Run `fol <group> <command> --help` for command-specific usage.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendCli {
    pub input: Option<String>,
    pub output: OutputMode,
    pub json: bool,
    pub profile: Option<FrontendProfile>,
    pub debug: bool,
    pub release: bool,
    pub std_root: Option<String>,
    pub package_store_root: Option<String>,
    pub dump_lowered: bool,
    pub keep_build_dir: bool,
    pub command: Option<FrontendCommand>,
}

impl FrontendCli {
    pub fn selected_profile(&self) -> FrontendProfile {
        if self.release {
            FrontendProfile::Release
        } else if self.debug {
            FrontendProfile::Debug
        } else {
            self.profile.unwrap_or(FrontendProfile::Debug)
        }
    }
}

// ---------------------------------------------------------------------------
// Parse error
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseErrorKind {
    Help(String),
    Version,
    InvalidInput(String),
    InvalidSubcommand(String),
    Conflict(String),
    MissingValue(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub kind: ParseErrorKind,
}

impl ParseError {
    fn help(text: String) -> Self {
        Self {
            kind: ParseErrorKind::Help(text),
        }
    }
    fn version() -> Self {
        Self {
            kind: ParseErrorKind::Version,
        }
    }
    fn invalid(msg: impl Into<String>) -> Self {
        Self {
            kind: ParseErrorKind::InvalidInput(msg.into()),
        }
    }
    fn invalid_subcommand(msg: impl Into<String>) -> Self {
        Self {
            kind: ParseErrorKind::InvalidSubcommand(msg.into()),
        }
    }
    fn conflict(msg: impl Into<String>) -> Self {
        Self {
            kind: ParseErrorKind::Conflict(msg.into()),
        }
    }
    fn missing(msg: impl Into<String>) -> Self {
        Self {
            kind: ParseErrorKind::MissingValue(msg.into()),
        }
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            ParseErrorKind::Help(text) => write!(f, "{text}"),
            ParseErrorKind::Version => write!(f, "fol {VERSION}"),
            ParseErrorKind::InvalidInput(msg)
            | ParseErrorKind::InvalidSubcommand(msg)
            | ParseErrorKind::Conflict(msg)
            | ParseErrorKind::MissingValue(msg) => write!(f, "{msg}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Arg cursor helper
// ---------------------------------------------------------------------------

struct ArgCursor {
    args: Vec<String>,
    pos: usize,
}

impl ArgCursor {
    fn new(args: Vec<String>) -> Self {
        Self { args, pos: 0 }
    }

    fn peek(&self) -> Option<&str> {
        self.args.get(self.pos).map(|s| s.as_str())
    }

    fn advance(&mut self) -> Option<&str> {
        let val = self.args.get(self.pos).map(|s| s.as_str());
        if val.is_some() {
            self.pos += 1;
        }
        val
    }

    fn remaining_as_vec(&self) -> Vec<String> {
        self.args[self.pos..].to_vec()
    }

    fn is_done(&self) -> bool {
        self.pos >= self.args.len()
    }

    /// Take the value for a --flag. Handles both `--flag value` and `--flag=value`.
    /// The `current` is the already-consumed token. If it contains '=', return the part after '='.
    /// Otherwise consume the next token.
    fn take_value(&mut self, current: &str, flag_name: &str) -> Result<String, ParseError> {
        if let Some(eq_pos) = current.find('=') {
            Ok(current[eq_pos + 1..].to_string())
        } else {
            self.advance()
                .map(|s| s.to_string())
                .ok_or_else(|| ParseError::missing(format!("--{flag_name} requires a value")))
        }
    }
}

// ---------------------------------------------------------------------------
// Public parse interface
// ---------------------------------------------------------------------------

impl FrontendCli {
    pub fn parse_from<I, T>(args: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        match Self::try_parse_from(args) {
            Ok(cli) => cli,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(match e.kind {
                    ParseErrorKind::Help(_) | ParseErrorKind::Version => 0,
                    _ => 1,
                });
            }
        }
    }

    pub fn try_parse_from<I, T>(args: I) -> Result<Self, ParseError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let args: Vec<String> = args.into_iter().map(|a| a.into()).collect();
        // Skip argv[0] (the binary name)
        let args = if !args.is_empty() {
            args[1..].to_vec()
        } else {
            vec![]
        };
        parse_root(args)
    }
}

// ---------------------------------------------------------------------------
// Help text
// ---------------------------------------------------------------------------

/// Style a name and pad it to `width` visible characters (padding outside ANSI codes).
fn cmd(name: &str, width: usize) -> String {
    let spaces = width.saturating_sub(name.len());
    format!("{}{}", name.bold(), " ".repeat(spaces))
}

/// Style an alias string with dim.
fn alias(s: &str) -> String {
    format!("{}", s.dim())
}

/// Style an option flag and pad to `width` visible characters.
pub(super) fn opt(flag: &str, width: usize) -> String {
    let spaces = width.saturating_sub(flag.len());
    format!("{}{}", flag.bold(), " ".repeat(spaces))
}

pub(super) fn section(s: &str) -> String {
    format!("{}", s.yellow().bold())
}

fn root_help() -> String {
    let s = section;
    format!(
        "\
User-facing frontend for the FOL toolchain

{usage} fol [COMMAND]

{cmds}
  {work}  {aw}  Workspace management
  {pack}  {ap}  Package management
  {code}  {ac}  Build, run, test, check
  {tool}  {at}  Editor tools, LSP, completion
  {selfc}  {as_}  Toolchain management (install, link, default)

{opts}
  {h}, {hh}     Print help
  {v}, {vv}  Print version

{after}",
        usage = s("Usage:"),
        cmds = s("Commands:"),
        opts = s("Options:"),
        work = cmd("work", 4),
        pack = cmd("pack", 4),
        code = cmd("code", 4),
        tool = cmd("tool", 4),
        selfc = cmd("self", 4),
        aw = alias("[aliases: w]"),
        ap = alias("[aliases: p]"),
        ac = alias("[aliases: c]"),
        at = alias("[aliases: t]"),
        as_ = alias("[aliases: s]"),
        h = opt("-h", 2),
        hh = opt("--help", 6),
        v = opt("-V", 2),
        vv = opt("--version", 9),
        after = AFTER_HELP.dim(),
    )
}

fn work_help() -> String {
    let s = section;
    format!(
        "\
{usage} fol work [OPTIONS] <COMMAND>

{cmds}
  {c0}  Initialize a new package or workspace
  {c1}  Create a new project
  {c2}  Show workspace info
  {c3}  List workspace members
  {c4}  Show dependency tree
  {c5}  Show workspace status

{opts}
  {o0}  Select output mode [human|plain|json]
  {o1}  Override the workspace or package root
  {o2}, {o3}  Print help",
        usage = s("Usage:"),
        cmds = s("Commands:"),
        opts = s("Options:"),
        c0 = cmd("init", 6),
        c1 = cmd("new", 6),
        c2 = cmd("info", 6),
        c3 = cmd("list", 6),
        c4 = cmd("deps", 6),
        c5 = cmd("status", 6),
        o0 = opt("--output <MODE>", 15),
        o1 = opt("--path <PATH>", 15),
        o2 = opt("-h", 2),
        o3 = opt("--help", 6),
    )
}

fn pack_help() -> String {
    let s = section;
    format!(
        "\
{usage} fol pack [OPTIONS] <COMMAND>

{cmds}
  {c0}  {a0}  Fetch dependencies
  {c1}  {a1}  Update dependencies

{opts}
  {o0}  Select output mode [human|plain|json]
  {o1}, {o2}  Print help",
        usage = s("Usage:"),
        cmds = s("Commands:"),
        opts = s("Options:"),
        c0 = cmd("fetch", 6),
        c1 = cmd("update", 6),
        a0 = alias("[aliases: f, sync]   "),
        a1 = alias("[aliases: u, upgrade]"),
        o0 = opt("--output <MODE>", 15),
        o1 = opt("-h", 2),
        o2 = opt("--help", 6),
    )
}

fn code_help() -> String {
    let s = section;
    format!(
        "\
{usage} fol code [OPTIONS] <COMMAND>

{cmds}
  {c0}  {a0}  Build the project
  {c1}  {a1}  Build and run the project
  {c2}  {a2}  Run tests
  {c3}  {a3}  Check without building
  {c4}  {a4}  Emit intermediate representations
  {c5}          Explain a diagnostic code

{opts}
  {o0}  Select output mode [human|plain|json]
  {o1}  Select build profile [debug|release]
  {o2}  Force the debug profile
  {o3}  Force the release profile
  {o4}, {o5}  Print help",
        usage = s("Usage:"),
        cmds = s("Commands:"),
        opts = s("Options:"),
        c0 = cmd("build", 5),
        c1 = cmd("run", 5),
        c2 = cmd("test", 5),
        c3 = cmd("check", 5),
        c4 = cmd("emit", 5),
        c5 = cmd("explain", 5),
        a0 = alias("[aliases: b, make]  "),
        a1 = alias("[aliases: r]        "),
        a2 = alias("[aliases: t]        "),
        a3 = alias("[aliases: c, verify]"),
        a4 = alias("[aliases: e, gen]   "),
        o0 = opt("--output <MODE>", 16),
        o1 = opt("--profile <PROF>", 16),
        o2 = opt("--debug", 16),
        o3 = opt("--release", 16),
        o4 = opt("-h", 2),
        o5 = opt("--help", 6),
    )
}

fn tool_help() -> String {
    let s = section;
    format!(
        "\
{usage} fol tool [OPTIONS] <COMMAND>

{cmds}
  {c0}  Start the LSP server
  {c1}  Format a source file or directory
  {ce0}  Generate editor integration config (nvim|helix|zed|vscode)
  {c2}  Parse and dump a source file
  {c3}  Highlight a source file
  {c4}  List symbols in a source file
  {c5}  Find references to a symbol
  {c6}  Rename a symbol
  {c7}  Get completions at a position
  {c8}  Get semantic tokens for a file
  {c9}  Tree-sitter commands
  {cc}  Bind foreign C interfaces
  {cd}  Inspect, check, and package C ABI surfaces
  {ce}  Inspect proof axioms, goals, and fuzz contracts
  {cf}  Disassemble, inspect, check, and assemble .asm files
  {ca}  {aa}  Clean build artifacts
  {cb}  {ab}  Generate shell completion

{opts}
  {o0}  Select output mode [human|plain|json]
  {o1}, {o2}  Print help",
        usage = s("Usage:"),
        cmds = s("Commands:"),
        opts = s("Options:"),
        c0 = cmd("lsp", 15),
        c1 = cmd("format", 15),
        ce0 = cmd("editor-setup", 15),
        c2 = cmd("parse", 15),
        c3 = cmd("highlight", 15),
        c4 = cmd("symbols", 15),
        c5 = cmd("references", 15),
        c6 = cmd("rename", 15),
        c7 = cmd("complete", 15),
        c8 = cmd("semantic-tokens", 15),
        c9 = cmd("tree", 15),
        cc = cmd("bind", 15),
        cd = cmd("abi", 15),
        ce = cmd("proof", 15),
        cf = cmd("asm", 15),
        ca = cmd("clean", 15),
        cb = cmd("completion", 15),
        aa = alias("[aliases: cl, purge]        "),
        ab = alias("[aliases: completions, comp]"),
        o0 = opt("--output <MODE>", 15),
        o1 = opt("-h", 2),
        o2 = opt("--help", 6),
    )
}

fn emit_help() -> String {
    let s = section;
    format!(
        "\
{usage} fol code emit <COMMAND>

{cmds}
  {c0}  Emit lowered IR

{opts}
  {o0}, {o1}  Print help",
        usage = s("Usage:"),
        cmds = s("Commands:"),
        opts = s("Options:"),
        c0 = cmd("lowered", 7),
        o0 = opt("-h", 2),
        o1 = opt("--help", 6),
    )
}

fn tree_help() -> String {
    let s = section;
    format!(
        "\
{usage} fol tool tree <COMMAND>

{cmds}
  {c0}  Generate tree-sitter grammar

{opts}
  {o0}, {o1}  Print help",
        usage = s("Usage:"),
        cmds = s("Commands:"),
        opts = s("Options:"),
        c0 = cmd("generate", 8),
        o0 = opt("-h", 2),
        o1 = opt("--help", 6),
    )
}

fn work_subcommand_usage(sub: &str) -> String {
    match sub {
        "init" => "Usage: fol work init [--workspace] [--bin|--lib]".to_string(),
        "new" => "Usage: fol work new <NAME> [--workspace] [--bin|--lib]".to_string(),
        _ => format!("Usage: fol work {sub} [--output <MODE>|--json] [--path <PATH>]"),
    }
}

fn pack_subcommand_usage(sub: &str) -> String {
    match sub {
        "fetch" | "f" | "sync" => {
            "Usage: fol pack fetch [--locked] [--offline] [--refresh]".to_string()
        }
        "update" | "u" | "upgrade" => "Usage: fol pack update [PACKAGE...]".to_string(),
        _ => "Usage: fol pack <COMMAND> [OPTIONS]".to_string(),
    }
}

fn code_subcommand_usage(sub: &str) -> String {
    match sub {
        "build" | "b" | "make" => "Usage: fol code build [OPTIONS] [PATH]",
        "run" | "r" => "Usage: fol code run [OPTIONS] [PATH] [-- PROGRAM_ARGS...]",
        "test" | "t" => "Usage: fol code test [OPTIONS]",
        "check" | "c" | "verify" => "Usage: fol code check [OPTIONS] [PATH]",
        "emit" | "e" | "gen" => "Usage: fol code emit lowered [OPTIONS] [PATH]",
        "explain" => "Usage: fol code explain <CODE>",
        _ => "Usage: fol code <COMMAND> [OPTIONS]",
    }
    .to_string()
}

fn tool_subcommand_usage(sub: &str) -> String {
    match sub {
        "lsp" => "Usage: fol tool lsp".to_string(),
        "references" => {
            "Usage: fol tool references <PATH> --line <N> --character <N> [--exclude-declaration]"
                .to_string()
        }
        "rename" => {
            "Usage: fol tool rename <PATH> --line <N> --character <N> <NEW_NAME> [--apply] [--output <MODE>|--json]".to_string()
        }
        "complete" => "Usage: fol tool complete <PATH> --line <N> --character <N>".to_string(),
        "tree" => "Usage: fol tool tree <COMMAND>".to_string(),
        "bind" => "Usage: fol tool bind c [OPTIONS]".to_string(),
        "abi" => abi_usage(),
        "proof" => proof_usage(),
        "asm" => asm_tool_usage(),
        "clean" | "cl" | "purge" => "Usage: fol tool clean".to_string(),
        "completion" | "completions" | "comp" => {
            "Usage: fol tool completion <bash|zsh|fish>".to_string()
        }
        _ => format!("Usage: fol tool {sub} <PATH>"),
    }
}

fn explain_help() -> String {
    let s = section;
    format!(
        "\
Explain a diagnostic code in plain language

{usage} fol code explain <CODE>

{args}
  {a0}  A diagnostic code, e.g. T1003 (case-insensitive)

{opts}
  {o0}  Select output mode [human|plain|json]
  {o1}  Shorthand for --output json
  {o2}, {o3}  Print help

{ex}
  fol code explain T1003
  fol code explain t1003
  fol code explain --output json R1003",
        usage = s("Usage:"),
        args = s("Arguments:"),
        opts = s("Options:"),
        ex = s("Examples:"),
        a0 = cmd("<CODE>", 15),
        o0 = opt("--output <MODE>", 15),
        o1 = opt("--json", 15),
        o2 = opt("-h", 2),
        o3 = opt("--help", 6),
    )
}

// ---------------------------------------------------------------------------
// Root parser
// ---------------------------------------------------------------------------

fn parse_root(args: Vec<String>) -> Result<FrontendCli, ParseError> {
    let mut cursor = ArgCursor::new(args);

    let mut cli = FrontendCli {
        input: None,
        output: env_output_mode(),
        json: false,
        profile: None,
        debug: false,
        release: false,
        std_root: None,
        package_store_root: None,
        dump_lowered: false,
        keep_build_dir: false,
        command: None,
    };

    // Consume root-level flags and find the command
    while let Some(token) = cursor.peek() {
        if token == "--help" || token == "-h" {
            return Err(ParseError::help(root_help()));
        }
        if token == "--version" || token == "-V" {
            return Err(ParseError::version());
        }
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            parse_root_flag(&mut cli, &token, &mut cursor)?;
            continue;
        }
        // Not a flag — must be a command or direct input
        break;
    }

    if cursor.is_done() {
        return finish_root(cli);
    }

    let token = cursor.peek().unwrap().to_string();
    if token == "self" || token == "s" {
        return Err(ParseError::invalid_subcommand(
            "toolchain management lives in the `fol` manager binary\nrun: fol self <command>",
        ));
    }
    match resolve_command_group(&token) {
        Some(group) => {
            cursor.advance();
            cli.command = Some(parse_command_group(group, &mut cursor)?);
        }
        None if token == "_complete" => {
            cursor.advance();
            cli.command = Some(FrontendCommand::Complete(CompleteCommand {
                tokens: cursor.remaining_as_vec(),
            }));
        }
        None => {
            // Treat as direct file/folder input
            cli.input = Some(cursor.advance().unwrap().to_string());
            // Consume any remaining root flags after input. A second positional
            // is an error rather than something to drop on the floor: silently
            // ignoring it compiles a different file than the one asked for.
            while let Some(token) = cursor.peek() {
                if token == "--help" || token == "-h" {
                    return Err(ParseError::help(root_help()));
                }
                if token == "--version" || token == "-V" {
                    return Err(ParseError::version());
                }
                if is_flag(token) {
                    let token = cursor.advance().unwrap().to_string();
                    parse_root_flag(&mut cli, &token, &mut cursor)?;
                } else {
                    return Err(ParseError::invalid(format!(
                        "unexpected argument '{token}' after input '{}'",
                        cli.input.unwrap_or_default()
                    )));
                }
            }
        }
    }

    finish_root(cli)
}

// The environment is the weakest layer: it only fills in when no root flag
// spoke, so `--debug` still wins over `FOL_PROFILE=release`.
fn finish_root(mut cli: FrontendCli) -> Result<FrontendCli, ParseError> {
    let args = FrontendProfileArgs {
        profile: cli.profile,
        debug: cli.debug,
        release: cli.release,
    };
    check_profile_conflicts(&args)?;
    if args.explicit_profile().is_none() {
        cli.profile = env_profile();
    }
    Ok(cli)
}

fn parse_root_flag(
    cli: &mut FrontendCli,
    token: &str,
    cursor: &mut ArgCursor,
) -> Result<(), ParseError> {
    let (key, _) = split_eq(token);
    match key {
        "--output" => cli.output = parse_output_mode(&cursor.take_value(token, "output")?)?,
        "--json" => cli.json = true,
        "--profile" => cli.profile = Some(parse_profile(&cursor.take_value(token, "profile")?)?),
        "--debug" => cli.debug = true,
        "--release" => cli.release = true,
        "--std-root" => cli.std_root = Some(cursor.take_value(token, "std-root")?),
        "--package-store-root" => {
            cli.package_store_root = Some(cursor.take_value(token, "package-store-root")?)
        }
        "--dump-lowered" => cli.dump_lowered = true,
        "--keep-build-dir" => cli.keep_build_dir = true,
        _ => return Err(ParseError::invalid(format!("unknown flag: {key}"))),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Command group parsing
// ---------------------------------------------------------------------------

enum CommandGroup {
    Work,
    Pack,
    Code,
    Tool,
}

fn resolve_command_group(token: &str) -> Option<CommandGroup> {
    match token {
        "work" | "w" => Some(CommandGroup::Work),
        "pack" | "p" => Some(CommandGroup::Pack),
        "code" | "c" => Some(CommandGroup::Code),
        "tool" | "t" => Some(CommandGroup::Tool),
        _ => None,
    }
}

fn parse_command_group(
    group: CommandGroup,
    cursor: &mut ArgCursor,
) -> Result<FrontendCommand, ParseError> {
    match group {
        CommandGroup::Work => parse_work_command(cursor),
        CommandGroup::Pack => parse_pack_command(cursor),
        CommandGroup::Code => parse_code_command(cursor),
        CommandGroup::Tool => parse_tool_command(cursor),
    }
}

// ---------------------------------------------------------------------------
// work
// ---------------------------------------------------------------------------

fn parse_work_command(cursor: &mut ArgCursor) -> Result<FrontendCommand, ParseError> {
    let mut output = FrontendOutputArgs::default();
    let mut path: Option<String> = None;

    while cursor.peek().is_some_and(is_flag) {
        if matches!(cursor.peek(), Some("--help" | "-h")) {
            return Err(ParseError::help(work_help()));
        }
        take_work_flag(cursor, "work", &mut output, &mut path)?;
    }

    let sub = cursor
        .advance()
        .ok_or_else(|| ParseError::help(work_help()))?
        .to_string();
    if !matches!(
        sub.as_str(),
        "init" | "new" | "info" | "list" | "deps" | "status"
    ) {
        return Err(ParseError::invalid_subcommand(format!(
            "unknown work subcommand: {sub}"
        )));
    }
    let mut positional = Vec::new();
    let (mut workspace, mut bin, mut lib) = (false, false, false);
    let scaffolds = matches!(sub.as_str(), "init" | "new");
    while let Some(token) = cursor.peek() {
        match token {
            "-h" | "--help" => {
                let usage = work_subcommand_usage(&sub);
                return Err(ParseError::help(if scaffolds {
                    options::work_options(&usage)
                } else {
                    usage
                }));
            }
            "--workspace" if scaffolds => workspace = true,
            "--bin" if scaffolds => bin = true,
            "--lib" if scaffolds => lib = true,
            flag if is_flag(flag) => {
                take_work_flag(cursor, &sub, &mut output, &mut path)?;
                continue;
            }
            _ if sub == "new" && positional.is_empty() => positional.push(token.to_string()),
            _ => break,
        }
        cursor.advance();
    }
    if bin && lib {
        return Err(ParseError::conflict(
            "--bin and --lib cannot be used together",
        ));
    }
    let subcommand = match sub.as_str() {
        "init" => WorkSubcommand::Init(InitCommand {
            workspace,
            bin,
            lib,
        }),
        "new" => WorkSubcommand::New(NewCommand {
            name: positional
                .pop()
                .ok_or_else(|| ParseError::missing("work new requires a project name"))?,
            workspace,
            bin,
            lib,
        }),
        "info" => WorkSubcommand::Info(UnitCommand),
        "list" => WorkSubcommand::List(UnitCommand),
        "deps" => WorkSubcommand::Deps(UnitCommand),
        _ => WorkSubcommand::Status(UnitCommand),
    };
    reject_trailing(cursor, &format!("work {sub}"), &work_subcommand_usage(&sub))?;

    Ok(FrontendCommand::Work(WorkCommand {
        output,
        path,
        command: subcommand,
    }))
}

/// Take one of the flags that every `fol work` command accepts.
fn take_work_flag(
    cursor: &mut ArgCursor,
    command: &str,
    output: &mut FrontendOutputArgs,
    path: &mut Option<String>,
) -> Result<(), ParseError> {
    let token = cursor.advance().unwrap_or_default().to_string();
    match split_eq(&token).0 {
        "--json" => output.output = Some(OutputMode::Json),
        "--output" => {
            output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
        }
        "--path" => *path = Some(cursor.take_value(&token, "path")?),
        key => {
            return Err(ParseError::invalid(format!(
                "unknown flag for {command}: {key}"
            )))
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// pack
// ---------------------------------------------------------------------------

fn parse_pack_command(cursor: &mut ArgCursor) -> Result<FrontendCommand, ParseError> {
    let mut output = FrontendOutputArgs::default();

    while let Some(token) = cursor.peek() {
        if token == "--help" || token == "-h" {
            return Err(ParseError::help(pack_help()));
        }
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--json" => output.output = Some(OutputMode::Json),
                "--output" => {
                    output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                _ => return Err(ParseError::invalid(format!("unknown flag for pack: {key}"))),
            }
            continue;
        }
        break;
    }

    let sub = cursor
        .advance()
        .ok_or_else(|| ParseError::help(pack_help()))?
        .to_string();
    let sub_output = FrontendOutputArgs::default();
    let subcommand = match sub.as_str() {
        "fetch" | "f" | "sync" => PackSubcommand::Fetch(parse_fetch_command(cursor, sub_output)?),
        "update" | "u" | "upgrade" => {
            PackSubcommand::Update(parse_update_command(cursor, sub_output)?)
        }
        _ => {
            return Err(ParseError::invalid_subcommand(format!(
                "unknown pack subcommand: {sub}"
            )))
        }
    };
    reject_trailing(cursor, &format!("pack {sub}"), &pack_subcommand_usage(&sub))?;

    Ok(FrontendCommand::Pack(PackCommand {
        output,
        command: subcommand,
    }))
}

fn parse_fetch_command(
    cursor: &mut ArgCursor,
    output: FrontendOutputArgs,
) -> Result<FetchCommand, ParseError> {
    let mut cmd = FetchCommand {
        output,
        ..FetchCommand::default()
    };
    while let Some(token) = cursor.peek() {
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--json" => cmd.output.output = Some(OutputMode::Json),
                "--output" => {
                    cmd.output.output =
                        Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--std-root" => cmd.roots.std_root = Some(cursor.take_value(&token, "std-root")?),
                "--package-store-root" => {
                    cmd.roots.package_store_root =
                        Some(cursor.take_value(&token, "package-store-root")?)
                }
                "--locked" => cmd.locked = true,
                "--offline" => cmd.offline = true,
                "--refresh" => cmd.refresh = true,
                "-h" | "--help" => {
                    return Err(ParseError::help(options::fetch_options(
                        &pack_subcommand_usage("fetch"),
                    )))
                }
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown flag for fetch: {key}"
                    )))
                }
            }
        } else {
            break;
        }
    }
    Ok(cmd)
}

fn parse_update_command(
    cursor: &mut ArgCursor,
    output: FrontendOutputArgs,
) -> Result<UpdateCommand, ParseError> {
    let mut cmd = UpdateCommand {
        output,
        ..UpdateCommand::default()
    };
    while let Some(token) = cursor.peek() {
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--json" => cmd.output.output = Some(OutputMode::Json),
                "--output" => {
                    cmd.output.output =
                        Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--std-root" => cmd.roots.std_root = Some(cursor.take_value(&token, "std-root")?),
                "--package-store-root" => {
                    cmd.roots.package_store_root =
                        Some(cursor.take_value(&token, "package-store-root")?)
                }
                "-h" | "--help" => {
                    return Err(ParseError::help(options::update_options(
                        &pack_subcommand_usage("update"),
                    )))
                }
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown flag for update: {key}"
                    )))
                }
            }
        } else {
            cmd.packages.push(cursor.advance().unwrap().to_string());
        }
    }
    Ok(cmd)
}

// ---------------------------------------------------------------------------
// code
// ---------------------------------------------------------------------------

fn parse_code_command(cursor: &mut ArgCursor) -> Result<FrontendCommand, ParseError> {
    let mut output = FrontendOutputArgs::default();
    let mut profile_args = FrontendProfileArgs::default();

    while let Some(token) = cursor.peek() {
        if token == "--help" || token == "-h" {
            return Err(ParseError::help(code_help()));
        }
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--json" => output.output = Some(OutputMode::Json),
                "--output" => {
                    output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--profile" => {
                    profile_args.profile =
                        Some(parse_profile(&cursor.take_value(&token, "profile")?)?)
                }
                "--debug" => profile_args.debug = true,
                "--release" => profile_args.release = true,
                _ => return Err(ParseError::invalid(format!("unknown flag for code: {key}"))),
            }
            continue;
        }
        break;
    }

    check_profile_conflicts(&profile_args)?;

    let sub = cursor
        .advance()
        .ok_or_else(|| ParseError::help(code_help()))?
        .to_string();
    // Command-local overrides stay sparse so dispatch can resolve
    // subcommand > group > root/environment precedence exactly once.
    let sub_output = FrontendOutputArgs::default();
    let sub_profile = FrontendProfileArgs::default();
    let subcommand = match sub.as_str() {
        "build" | "b" | "make" => {
            CodeSubcommand::Build(parse_build_command(cursor, sub_output, sub_profile)?)
        }
        "run" | "r" => CodeSubcommand::Run(parse_run_command(cursor, sub_output, sub_profile)?),
        "test" | "t" => CodeSubcommand::Test(parse_test_command(cursor, sub_output, sub_profile)?),
        "check" | "c" | "verify" => {
            CodeSubcommand::Check(parse_check_command(cursor, sub_output, sub_profile)?)
        }
        "emit" | "e" | "gen" => CodeSubcommand::Emit(parse_emit_command(cursor)?),
        "explain" => CodeSubcommand::Explain(parse_explain_command(cursor)?),
        _ => {
            return Err(ParseError::invalid_subcommand(format!(
                "unknown code subcommand: {sub}"
            )))
        }
    };
    reject_trailing(cursor, &format!("code {sub}"), &code_subcommand_usage(&sub))?;

    Ok(FrontendCommand::Code(CodeCommand {
        output,
        profile: profile_args,
        command: subcommand,
    }))
}

fn parse_build_command(
    cursor: &mut ArgCursor,
    output: FrontendOutputArgs,
    profile: FrontendProfileArgs,
) -> Result<BuildCommand, ParseError> {
    let mut cmd = BuildCommand {
        output,
        profile,
        ..BuildCommand::default()
    };
    while let Some(token) = cursor.peek() {
        if token == "-h" || token == "--help" {
            return Err(ParseError::help(options::build_options(
                &code_subcommand_usage("build"),
            )));
        }
        // `--` is not swallowed here: `code build` runs nothing, so there is no
        // program to forward the tail to. It reaches parse_build_flag and is
        // rejected there, exactly as `code check` already rejects it.
        if token == "--recheck" {
            cursor.advance();
            cmd.recheck = true;
        } else if token == "--deny-admit" {
            cursor.advance();
            cmd.deny_admit = true;
        } else if token == "--frozen-abi" {
            cursor.advance();
            cmd.frozen_abi = true;
        } else if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            parse_build_flag(
                &mut cmd.output,
                &mut cmd.profile,
                &mut cmd.roots,
                &mut cmd.options,
                &mut cmd.step,
                &mut cmd.locked,
                Some(&mut cmd.keep_build_dir),
                &token,
                cursor,
            )?;
        } else if cmd.target.input.is_none() {
            cmd.target.input = Some(cursor.advance().unwrap().to_string());
        } else {
            break;
        }
    }
    check_profile_conflicts(&cmd.profile)?;
    Ok(cmd)
}

fn parse_run_command(
    cursor: &mut ArgCursor,
    output: FrontendOutputArgs,
    profile: FrontendProfileArgs,
) -> Result<RunCommand, ParseError> {
    let mut cmd = RunCommand {
        output,
        profile,
        ..RunCommand::default()
    };
    let mut hit_separator = false;
    while let Some(token) = cursor.peek() {
        if token == "--" {
            cursor.advance();
            hit_separator = true;
            break;
        }
        if token == "-h" || token == "--help" {
            return Err(ParseError::help(options::build_options(
                &code_subcommand_usage("run"),
            )));
        }
        if token == "--recheck" {
            cursor.advance();
            cmd.recheck = true;
        } else if token == "--deny-admit" {
            cursor.advance();
            cmd.deny_admit = true;
        } else if token == "--frozen-abi" {
            cursor.advance();
            cmd.frozen_abi = true;
        } else if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            parse_build_flag(
                &mut cmd.output,
                &mut cmd.profile,
                &mut cmd.roots,
                &mut cmd.options,
                &mut cmd.step,
                &mut cmd.locked,
                Some(&mut cmd.keep_build_dir),
                &token,
                cursor,
            )?;
        } else if cmd.target.input.is_none() {
            cmd.target.input = Some(cursor.advance().unwrap().to_string());
        } else {
            // Additional positional before -- goes to args
            cmd.args.push(cursor.advance().unwrap().to_string());
        }
    }
    // Everything after `--` belongs to the program, including the first token.
    // Claiming that one for the target instead left a package program unable to
    // receive its first argument at all: `fol code run -- 42` tried to compile
    // a file named `42`. Name a direct target before the separator
    // (`fol code run main.fol -- arg`), which the loop above already accepts.
    if hit_separator {
        while let Some(token) = cursor.advance() {
            cmd.args.push(token.to_string());
        }
    }
    check_profile_conflicts(&cmd.profile)?;
    Ok(cmd)
}

fn parse_test_command(
    cursor: &mut ArgCursor,
    output: FrontendOutputArgs,
    profile: FrontendProfileArgs,
) -> Result<TestCommand, ParseError> {
    let mut cmd = TestCommand {
        output,
        profile,
        ..TestCommand::default()
    };
    while let Some(token) = cursor.peek() {
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--json" => cmd.output.output = Some(OutputMode::Json),
                "--output" => {
                    cmd.output.output =
                        Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--profile" => {
                    cmd.profile.profile =
                        Some(parse_profile(&cursor.take_value(&token, "profile")?)?)
                }
                "--debug" => cmd.profile.debug = true,
                "--release" => cmd.profile.release = true,
                "--std-root" => cmd.roots.std_root = Some(cursor.take_value(&token, "std-root")?),
                "--package-store-root" => {
                    cmd.roots.package_store_root =
                        Some(cursor.take_value(&token, "package-store-root")?)
                }
                "--path" => cmd.path = Some(cursor.take_value(&token, "path")?),
                "--locked" => cmd.locked = true,
                "--recheck" => cmd.recheck = true,
                "--deny-admit" => cmd.deny_admit = true,
                "--proof-only" => cmd.proof_only = true,
                "--fuzz" => {
                    let (_, inline) = split_eq(&token);
                    let samples = if let Some(raw) = inline {
                        raw.parse::<usize>().map_err(|_| {
                            ParseError::invalid(format!("invalid --fuzz sample count: {raw}"))
                        })?
                    } else if let Some(next) = cursor.peek() {
                        if let Ok(n) = next.parse::<usize>() {
                            cursor.advance();
                            n
                        } else {
                            fol_proof::fuzz::DEFAULT_FUZZ_SAMPLES
                        }
                    } else {
                        fol_proof::fuzz::DEFAULT_FUZZ_SAMPLES
                    };
                    cmd.fuzz = Some(samples);
                }
                "--frozen-abi" => cmd.frozen_abi = true,
                "--step" => cmd.step.step = Some(cursor.take_value(&token, "step")?),
                "--target" => cmd.options.build_target = Some(cursor.take_value(&token, "target")?),
                "--optimize" => {
                    cmd.options.build_optimize = Some(cursor.take_value(&token, "optimize")?)
                }
                "--sanitize" => cmd.options.sanitize = Some(cursor.take_value(&token, "sanitize")?),
                "--build-option" => cmd
                    .options
                    .build_options
                    .push(cursor.take_value(&token, "build-option")?),
                _ if token.starts_with("-D") => {
                    let val = if token.len() > 2 {
                        token[2..].to_string()
                    } else {
                        cursor.take_value(&token, "D")?
                    };
                    cmd.options.define.push(val);
                }
                "-h" | "--help" => {
                    return Err(ParseError::help(options::test_options(
                        &code_subcommand_usage("test"),
                    )))
                }
                _ => return Err(ParseError::invalid(format!("unknown flag for test: {key}"))),
            }
        } else {
            break;
        }
    }
    check_profile_conflicts(&cmd.profile)?;
    Ok(cmd)
}

fn parse_check_command(
    cursor: &mut ArgCursor,
    output: FrontendOutputArgs,
    profile: FrontendProfileArgs,
) -> Result<CheckCommand, ParseError> {
    let mut cmd = CheckCommand {
        output,
        profile,
        ..CheckCommand::default()
    };
    while let Some(token) = cursor.peek() {
        if token == "-h" || token == "--help" {
            return Err(ParseError::help(options::check_options(
                &code_subcommand_usage("check"),
            )));
        }
        if token == "--recheck" {
            cursor.advance();
            cmd.recheck = true;
        } else if token == "--deny-admit" {
            cursor.advance();
            cmd.deny_admit = true;
        } else if token == "--frozen-abi" {
            cursor.advance();
            cmd.frozen_abi = true;
        } else if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            parse_build_flag(
                &mut cmd.output,
                &mut cmd.profile,
                &mut cmd.roots,
                &mut cmd.options,
                &mut cmd.step,
                &mut cmd.locked,
                None,
                &token,
                cursor,
            )?;
        } else if cmd.target.input.is_none() {
            cmd.target.input = Some(cursor.advance().unwrap().to_string());
        } else {
            break;
        }
    }
    check_profile_conflicts(&cmd.profile)?;
    Ok(cmd)
}

fn parse_emit_command(cursor: &mut ArgCursor) -> Result<EmitCommand, ParseError> {
    if matches!(cursor.peek(), Some("--help" | "-h")) {
        return Err(ParseError::help(emit_help()));
    }

    let sub = cursor
        .advance()
        .ok_or_else(|| ParseError::help(emit_help()))?;
    let subcommand = match sub {
        "lowered" => EmitSubcommand::Lowered(parse_emit_lowered_command(cursor)?),
        _ => {
            return Err(ParseError::invalid_subcommand(format!(
                "unknown emit subcommand: {sub}"
            )))
        }
    };
    Ok(EmitCommand {
        command: subcommand,
    })
}

fn parse_emit_lowered_command(cursor: &mut ArgCursor) -> Result<EmitLoweredCommand, ParseError> {
    let mut cmd = EmitLoweredCommand::default();
    while let Some(token) = cursor.peek() {
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--json" => cmd.output.output = Some(OutputMode::Json),
                "--output" => {
                    cmd.output.output =
                        Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--profile" => {
                    cmd.profile.profile =
                        Some(parse_profile(&cursor.take_value(&token, "profile")?)?)
                }
                "--debug" => cmd.profile.debug = true,
                "--release" => cmd.profile.release = true,
                "--std-root" => cmd.roots.std_root = Some(cursor.take_value(&token, "std-root")?),
                "--package-store-root" => {
                    cmd.roots.package_store_root =
                        Some(cursor.take_value(&token, "package-store-root")?)
                }
                "-h" | "--help" => {
                    return Err(ParseError::help(options::emit_options(
                        "Usage: fol code emit lowered [OPTIONS] [PATH]",
                    )))
                }
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown flag for emit lowered: {key}"
                    )))
                }
            }
        } else if cmd.target.input.is_none() {
            cmd.target.input = Some(cursor.advance().unwrap().to_string());
        } else {
            break;
        }
    }
    check_profile_conflicts(&cmd.profile)?;
    Ok(cmd)
}

// ---------------------------------------------------------------------------
// tool
// ---------------------------------------------------------------------------

fn parse_tool_command(cursor: &mut ArgCursor) -> Result<FrontendCommand, ParseError> {
    let mut output = FrontendOutputArgs::default();

    while let Some(token) = cursor.peek() {
        if token == "--help" || token == "-h" {
            return Err(ParseError::help(tool_help()));
        }
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--output" => {
                    output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--json" => output.output = Some(OutputMode::Json),
                _ => return Err(ParseError::invalid(format!("unknown flag for tool: {key}"))),
            }
            continue;
        }
        break;
    }

    let sub = cursor
        .advance()
        .ok_or_else(|| ParseError::help(tool_help()))?
        .to_string();
    let subcommand = match sub.as_str() {
        "lsp" => {
            consume_tool_output_flags(cursor, &mut output, "lsp")?;
            ToolSubcommand::Lsp(UnitCommand)
        }
        "format" => ToolSubcommand::Format(parse_editor_format_command(cursor, &mut output)?),
        "editor-setup" => {
            ToolSubcommand::EditorSetup(parse_editor_setup_command(cursor, &mut output)?)
        }
        "parse" => ToolSubcommand::Parse(parse_editor_path_command(cursor, &sub, &mut output)?),
        "highlight" => {
            ToolSubcommand::Highlight(parse_editor_path_command(cursor, &sub, &mut output)?)
        }
        "symbols" => ToolSubcommand::Symbols(parse_editor_path_command(cursor, &sub, &mut output)?),
        "references" => {
            ToolSubcommand::References(parse_editor_reference_command(cursor, &mut output)?)
        }
        "rename" => ToolSubcommand::Rename(parse_editor_rename_command(cursor, &mut output)?),
        "complete" => {
            ToolSubcommand::Complete(parse_editor_completion_command(cursor, &mut output)?)
        }
        "semantic-tokens" => {
            ToolSubcommand::SemanticTokens(parse_editor_path_command(cursor, &sub, &mut output)?)
        }
        "tree" => ToolSubcommand::Tree(parse_tree_command(cursor, &mut output)?),
        "bind" => ToolSubcommand::Bind(Box::new(parse_bind_command(cursor, &mut output)?)),
        "abi" => ToolSubcommand::Abi(parse_abi_command(cursor, &mut output)?),
        "proof" => ToolSubcommand::Proof(parse_proof_command(cursor, output.clone())?),
        "asm" => ToolSubcommand::Asm(parse_asm_tool_command(cursor, output.clone())?),
        "clean" | "cl" | "purge" => {
            consume_tool_output_flags(cursor, &mut output, "clean")?;
            ToolSubcommand::Clean(UnitCommand)
        }
        "completion" | "completions" | "comp" => {
            ToolSubcommand::Completion(parse_completion_command(cursor, &mut output)?)
        }
        _ => {
            return Err(ParseError::invalid_subcommand(format!(
                "unknown tool subcommand: {sub}"
            )))
        }
    };
    reject_trailing(cursor, &format!("tool {sub}"), &tool_subcommand_usage(&sub))?;

    Ok(FrontendCommand::Tool(ToolCommand {
        output,
        command: subcommand,
    }))
}

fn consume_tool_output_flags(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
    sub: &str,
) -> Result<(), ParseError> {
    while let Some(token) = cursor.peek() {
        if token == "-h" || token == "--help" {
            return Err(ParseError::help(tool_subcommand_usage(sub)));
        }
        if !is_flag(token) {
            break;
        }
        let token = cursor.advance().unwrap().to_string();
        let (key, _) = split_eq(&token);
        match key {
            "--output" => {
                output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
            }
            "--json" => output.output = Some(OutputMode::Json),
            _ => {
                return Err(ParseError::invalid(format!(
                    "unknown flag for tool {sub}: {key}"
                )))
            }
        }
    }
    Ok(())
}

fn parse_bind_command(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
) -> Result<BindCommand, ParseError> {
    let language = cursor
        .advance()
        .ok_or_else(|| ParseError::help(bind_usage()))?
        .to_string();
    if matches!(language.as_str(), "-h" | "--help") {
        return Err(ParseError::help(bind_usage()));
    }
    if language != "c" {
        return Err(ParseError::invalid_subcommand(format!(
            "unknown bind language: {language}; V4 exposes exactly one foreign contract, C"
        )));
    }

    let mut command = BindCCommand::default();
    while let Some(token) = cursor.peek() {
        if token == "--help" || token == "-h" {
            return Err(ParseError::help(bind_usage()));
        }
        if !is_flag(token) {
            break;
        }
        let token = cursor.advance().unwrap().to_string();
        let (key, _) = split_eq(&token);
        match key {
            "--json" => output.output = Some(OutputMode::Json),
            "--output" => {
                output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
            }
            "--alias" => command.alias = Some(cursor.take_value(&token, "alias")?),
            "--target" => command.target = Some(cursor.take_value(&token, "target")?),
            _ => {
                return Err(ParseError::invalid(format!(
                    "unknown flag for tool bind c: {key}"
                )))
            }
        }
    }

    Ok(BindCommand {
        output: output.clone(),
        command: BindSubcommand::C(command),
    })
}

fn bind_usage() -> String {
    "Usage: fol tool bind c [--alias <NAME>] [--target <TRIPLE>] [--output <MODE>|--json]"
        .to_string()
}

fn parse_abi_command(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
) -> Result<AbiCommand, ParseError> {
    let sub = cursor
        .advance()
        .ok_or_else(|| ParseError::help(abi_usage()))?
        .to_string();
    if matches!(sub.as_str(), "-h" | "--help") {
        return Err(ParseError::help(abi_usage()));
    }

    let mut positional = Vec::new();
    let mut baseline = String::new();
    let mut candidate = String::new();
    let mut allow_breaking = false;
    let mut prefix = String::new();
    let mut out = String::new();
    let mut license = None;
    while let Some(token) = cursor.peek() {
        if token == "--help" || token == "-h" {
            return Err(ParseError::help(abi_usage()));
        }
        if !is_flag(token) {
            positional.push(cursor.advance().unwrap().to_string());
            continue;
        }
        let token = cursor.advance().unwrap().to_string();
        let (key, _) = split_eq(&token);
        if key == "--allow-breaking" {
            allow_breaking = true;
            continue;
        }
        if key == "--json" {
            output.output = Some(OutputMode::Json);
            continue;
        }
        if key == "--output" {
            output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?);
            continue;
        }
        let value = cursor.take_value(&token, key.trim_start_matches("--"))?;
        match key {
            "--baseline" => baseline = value,
            "--candidate" => candidate = value,
            "--prefix" => prefix = value,
            "--out" => out = value,
            "--license" => license = Some(value),
            _ => {
                return Err(ParseError::invalid(format!(
                    "unknown flag for tool abi {sub}: {key}"
                )))
            }
        }
    }

    let command = match sub.as_str() {
        "inspect" => {
            if positional.len() > 1 {
                return Err(ParseError::invalid(format!(
                    "unexpected argument '{}' for `fol tool abi inspect`",
                    positional[1]
                )));
            }
            let manifest = positional.into_iter().next().unwrap_or_default();
            if manifest.is_empty() {
                return Err(ParseError::missing(
                    "tool abi inspect requires the path to a manifest".to_string(),
                ));
            }
            AbiSubcommand::Inspect(AbiInspectCommand { manifest })
        }
        "check" => {
            if let Some(extra) = positional.first() {
                return Err(ParseError::invalid(format!(
                    "unexpected argument '{extra}' for `fol tool abi check`"
                )));
            }
            for (value, flag) in [(&baseline, "--baseline"), (&candidate, "--candidate")] {
                if value.is_empty() {
                    return Err(ParseError::missing(format!(
                        "tool abi check requires {flag}"
                    )));
                }
            }
            AbiSubcommand::Check(AbiCheckCommand {
                baseline,
                candidate,
                allow_breaking,
            })
        }
        "package" => {
            if let Some(extra) = positional.first() {
                return Err(ParseError::invalid(format!(
                    "unexpected argument '{extra}' for `fol tool abi package`"
                )));
            }
            for (value, flag) in [(&prefix, "--prefix"), (&out, "--out")] {
                if value.is_empty() {
                    return Err(ParseError::missing(format!(
                        "tool abi package requires {flag}"
                    )));
                }
            }
            AbiSubcommand::Package(AbiPackageCommand {
                prefix,
                out,
                license,
            })
        }
        other => {
            return Err(ParseError::invalid_subcommand(format!(
                "unknown abi subcommand: {other}"
            )))
        }
    };
    Ok(AbiCommand {
        output: output.clone(),
        command,
    })
}

fn parse_proof_command(
    cursor: &mut ArgCursor,
    mut output: FrontendOutputArgs,
) -> Result<ProofCommand, ParseError> {
    let sub = cursor
        .advance()
        .ok_or_else(|| ParseError::help(proof_usage()))?
        .to_string();
    if matches!(sub.as_str(), "-h" | "--help") || matches!(cursor.peek(), Some("-h" | "--help")) {
        return Err(ParseError::help(proof_usage()));
    }
    if sub == "fuzz" {
        let mut samples = fol_proof::fuzz::DEFAULT_FUZZ_SAMPLES;
        let mut saw_samples = false;
        while let Some(tok) = cursor.advance().map(str::to_string) {
            let (key, _) = split_eq(&tok);
            match key {
                "-h" | "--help" => return Err(ParseError::help(proof_usage())),
                "--output" => {
                    output.output = Some(parse_output_mode(&cursor.take_value(&tok, "output")?)?);
                }
                "--json" => output.output = Some(OutputMode::Json),
                _ if !saw_samples && tok.parse::<usize>().is_ok() => {
                    samples = tok.parse::<usize>().unwrap();
                    saw_samples = true;
                }
                _ => {
                    return Err(ParseError::invalid(format!(
                        "invalid argument for `fol tool proof fuzz`: {tok}"
                    )))
                }
            }
        }
        return Ok(ProofCommand {
            output,
            command: ProofSubcommand::Fuzz { samples },
        });
    }
    let mut arg: Option<String> = None;
    let mut strict = false;
    while let Some(tok) = cursor.advance().map(str::to_string) {
        let (key, _) = split_eq(&tok);
        match key {
            "-h" | "--help" => return Err(ParseError::help(proof_usage())),
            "--output" => {
                output.output = Some(parse_output_mode(&cursor.take_value(&tok, "output")?)?);
            }
            "--json" => output.output = Some(OutputMode::Json),
            "--strict" if sub == "audit" => strict = true,
            _ if !tok.starts_with('-') && arg.is_none() => arg = Some(tok),
            other => {
                return Err(ParseError::invalid(format!(
                    "unexpected argument '{other}' after `tool proof`"
                )));
            }
        }
    }
    if sub == "audit" {
        return Ok(ProofCommand {
            output,
            command: ProofSubcommand::Audit { path: arg, strict },
        });
    }
    let arg = arg
        .ok_or_else(|| ParseError::missing(format!("`fol tool proof {sub}` takes one argument")))?;
    let command = match sub.as_str() {
        "axioms" => ProofSubcommand::Axioms { path: arg },
        "show" => ProofSubcommand::Show { path: arg },
        "goals" => {
            let mut parts = arg.rsplitn(3, ':');
            let column = parts.next().and_then(|c| c.parse().ok());
            let line = parts.next().and_then(|l| l.parse().ok());
            let file = parts.next().map(str::to_string);
            match (file, line, column) {
                (Some(file), Some(line), Some(column)) => {
                    ProofSubcommand::Goals { file, line, column }
                }
                _ => {
                    return Err(ParseError::missing(
                        "`fol tool proof goals` takes <FILE>:<LINE>:<COLUMN>",
                    ))
                }
            }
        }
        _ => {
            return Err(ParseError::invalid_subcommand(format!(
                "unknown proof subcommand: {sub}"
            )))
        }
    };
    Ok(ProofCommand { output, command })
}

fn proof_usage() -> String {
    "Usage: fol tool proof axioms <THEOREM>\n\
     \x20      fol tool proof show <ROUTINE>\n\
     \x20      fol tool proof goals <FILE>:<LINE>:<COLUMN>\n\
     \x20      fol tool proof fuzz [SAMPLES]\n\
     \x20      fol tool proof audit [PATH] [--strict]"
        .to_string()
}

fn asm_tool_usage() -> String {
    "Usage: fol tool asm disasm <PATH> [--symbol <NAME>] [--arch <ARCH>] [--annotated] [--output <MODE>|--json]\n\
     \x20      fol tool asm inspect <PATH> [--symbol <NAME>] [--output <MODE>|--json]\n\
     \x20      fol tool asm check <PATH> [--output <MODE>|--json]\n\
     \x20      fol tool asm asm <PATH> -o|--out <OUTPUT.o> [--target <TRIPLE>] [--output <MODE>|--json]\n\
     \x20      fol tool asm verify [PATH] [--routine <NAME>] [--samples <N>] [--seed <U64>] [--output <MODE>|--json]"
        .to_string()
}

fn parse_asm_tool_command(
    cursor: &mut ArgCursor,
    mut output: FrontendOutputArgs,
) -> Result<AsmToolCommand, ParseError> {
    let sub = cursor
        .advance()
        .ok_or_else(|| ParseError::help(asm_tool_usage()))?
        .to_string();
    if matches!(sub.as_str(), "-h" | "--help") {
        return Err(ParseError::help(asm_tool_usage()));
    }
    let mut path: Option<String> = None;
    let mut symbol: Option<String> = None;
    let mut arch: Option<String> = None;
    let mut annotated = false;
    let mut output_path: Option<String> = None;
    let mut target: Option<String> = None;
    let mut routine: Option<String> = None;
    let mut samples: usize = 256;
    let mut seed: u64 = 0x5EED_A540_0001;

    while let Some(tok) = cursor.advance().map(str::to_string) {
        let (key, _) = split_eq(&tok);
        match key {
            "-h" | "--help" => return Err(ParseError::help(asm_tool_usage())),
            "--symbol" | "-s" => {
                symbol = Some(cursor.take_value(&tok, "symbol")?);
            }
            "--arch" | "-a" => {
                arch = Some(cursor.take_value(&tok, "arch")?);
            }
            "--annotated" => annotated = true,
            "-o" | "--out" => {
                output_path = Some(cursor.take_value(&tok, "out")?);
            }
            "--output" => {
                output.output = Some(parse_output_mode(&cursor.take_value(&tok, "output")?)?);
            }
            "--target" => {
                target = Some(cursor.take_value(&tok, "target")?);
            }
            "--routine" | "-r" => {
                routine = Some(cursor.take_value(&tok, "routine")?);
            }
            "--samples" => {
                let raw = cursor.take_value(&tok, "samples")?;
                samples = raw
                    .parse::<usize>()
                    .map_err(|_| ParseError::invalid(format!("invalid --samples value: {raw}")))?;
            }
            "--seed" => {
                let raw = cursor.take_value(&tok, "seed")?;
                seed = raw
                    .parse::<u64>()
                    .map_err(|_| ParseError::invalid(format!("invalid --seed value: {raw}")))?;
            }
            "--json" => output.output = Some(OutputMode::Json),
            val if !val.starts_with('-') && path.is_none() => path = Some(tok),
            other => {
                return Err(ParseError::invalid(format!(
                    "unexpected argument for `fol tool asm {sub}`: {other}"
                )));
            }
        }
    }

    if sub == "verify" {
        return Ok(AsmToolCommand {
            output,
            command: AsmToolSubcommand::Verify {
                path,
                routine,
                samples,
                seed,
            },
        });
    }

    let path = path.ok_or_else(|| {
        ParseError::missing(format!("`fol tool asm {sub}` requires an input file path"))
    })?;
    let command = match sub.as_str() {
        "disasm" => AsmToolSubcommand::Disasm {
            path,
            symbol,
            arch,
            annotated,
        },
        "inspect" => AsmToolSubcommand::Inspect { path, symbol },
        "check" => AsmToolSubcommand::Check { path },
        "asm" | "assemble" => AsmToolSubcommand::Assemble {
            path,
            output_path: output_path
                .ok_or_else(|| ParseError::missing("`fol tool asm asm` requires -o <OUTPUT.o>"))?,
            target,
        },
        _ => {
            return Err(ParseError::invalid_subcommand(format!(
                "unknown asm subcommand '{sub}' (expected disasm, inspect, check, asm, or verify)"
            )));
        }
    };
    Ok(AsmToolCommand { output, command })
}

fn abi_usage() -> String {
    "Usage: fol tool abi inspect <MANIFEST>\n\
     \x20      fol tool abi check --baseline <MANIFEST> --candidate <MANIFEST> \
     [--allow-breaking]\n\
     \x20      fol tool abi package --prefix <DIR> --out <ARCHIVE> [--license <PATH>]"
        .to_string()
}

fn parse_editor_setup_command(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
) -> Result<EditorSetupCommand, ParseError> {
    if matches!(cursor.peek(), Some("-h" | "--help")) {
        return Err(ParseError::help(
            "Usage: fol tool editor-setup <nvim|helix|zed|vscode> [--out DIR] [--force] [--output <MODE>|--json]"
                .to_string(),
        ));
    }
    let mut editor = None;
    let mut out_dir = None;
    let mut force = false;
    while let Some(arg) = cursor.advance().map(str::to_string) {
        let (key, _) = split_eq(&arg);
        match key {
            "-h" | "--help" => {
                return Err(ParseError::help(
                    "Usage: fol tool editor-setup <nvim|helix|zed|vscode> [--out DIR] [--force] [--output <MODE>|--json]"
                        .to_string(),
                ));
            }
            "--force" | "-f" => {
                force = true;
            }
            "--json" => output.output = Some(OutputMode::Json),
            "--output" => {
                output.output = Some(parse_output_mode(&cursor.take_value(&arg, "output")?)?);
            }
            "--out" => {
                let dir = cursor.take_value(&arg, "out")?;
                if dir.is_empty() {
                    return Err(ParseError::missing("expected directory path after --out"));
                }
                out_dir = Some(dir);
            }
            flag if flag.starts_with('-') => {
                return Err(ParseError::invalid(format!(
                    "unexpected flag '{flag}' for `fol tool editor-setup`"
                )));
            }
            _ => {
                if editor.is_some() {
                    return Err(ParseError::invalid(format!(
                        "unexpected extra argument '{arg}' for `fol tool editor-setup`"
                    )));
                }
                editor = Some(arg);
            }
        }
    }
    let editor = editor
        .ok_or_else(|| ParseError::missing("expected an editor name (nvim, helix, zed, vscode)"))?;
    Ok(EditorSetupCommand {
        editor,
        out_dir,
        force,
    })
}

fn parse_editor_format_command(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
) -> Result<EditorFormatCommand, ParseError> {
    if matches!(cursor.peek(), Some("-h" | "--help")) {
        return Err(ParseError::help(
            "Usage: fol tool format [--check] [--diff] [--stdin] [--output <MODE>|--json] [PATH]\n\nOptions:\n  --check  Exit non-zero if any file would change without writing\n  --diff   Print unified diff for files that would change without writing\n  --stdin  Read source from stdin and print formatted source to stdout"
                .to_string(),
        ));
    }
    let mut path = None;
    let mut check = false;
    let mut diff = false;
    let mut stdin = false;
    while let Some(arg) = cursor.advance().map(str::to_string) {
        let (key, _) = split_eq(&arg);
        match key {
            "-h" | "--help" => {
                return Err(ParseError::help(
                    "Usage: fol tool format [--check] [--diff] [--stdin] [--output <MODE>|--json] [PATH]".to_string(),
                ));
            }
            "--check" => check = true,
            "--diff" => diff = true,
            "--stdin" => stdin = true,
            "--json" => output.output = Some(OutputMode::Json),
            "--output" => {
                output.output = Some(parse_output_mode(&cursor.take_value(&arg, "output")?)?);
            }
            flag if flag.starts_with('-') => {
                return Err(ParseError::invalid(format!(
                    "unexpected flag '{flag}' for `fol tool format`"
                )));
            }
            _ => {
                if path.is_some() {
                    return Err(ParseError::invalid(format!(
                        "unexpected extra path '{arg}' for `fol tool format`"
                    )));
                }
                path = Some(arg);
            }
        }
    }
    if !stdin && path.is_none() {
        return Err(ParseError::missing("expected a file path or --stdin"));
    }
    Ok(EditorFormatCommand {
        path,
        check,
        diff,
        stdin,
    })
}

fn parse_editor_path_command(
    cursor: &mut ArgCursor,
    sub: &str,
    output: &mut FrontendOutputArgs,
) -> Result<EditorPathCommand, ParseError> {
    let mut path: Option<String> = None;
    while let Some(token) = cursor.peek() {
        if token == "-h" || token == "--help" {
            return Err(ParseError::help(tool_subcommand_usage(sub)));
        }
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--output" => {
                    output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--json" => output.output = Some(OutputMode::Json),
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown flag for {sub}: {key}"
                    )))
                }
            }
        } else if path.is_none() {
            path = Some(cursor.advance().unwrap().to_string());
        } else {
            break;
        }
    }
    let path = path.ok_or_else(|| ParseError::missing("expected a file path"))?;
    Ok(EditorPathCommand { path })
}

fn parse_editor_reference_command(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
) -> Result<EditorReferenceCommand, ParseError> {
    let mut path: Option<String> = None;
    let mut line: Option<u32> = None;
    let mut character: Option<u32> = None;
    let mut exclude_declaration = false;

    while let Some(token) = cursor.peek() {
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--line" => line = Some(parse_u32(&cursor.take_value(&token, "line")?, "line")?),
                "--character" => {
                    character = Some(parse_u32(
                        &cursor.take_value(&token, "character")?,
                        "character",
                    )?)
                }
                "--exclude-declaration" => exclude_declaration = true,
                "--output" => {
                    output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--json" => output.output = Some(OutputMode::Json),
                "-h" | "--help" => {
                    return Err(ParseError::help(tool_subcommand_usage("references")))
                }
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown flag for references: {key}"
                    )))
                }
            }
        } else if path.is_none() {
            path = Some(cursor.advance().unwrap().to_string());
        } else {
            break;
        }
    }

    Ok(EditorReferenceCommand {
        path: path.ok_or_else(|| ParseError::missing("references requires a file path"))?,
        line: line.ok_or_else(|| ParseError::missing("references requires --line"))?,
        character: character
            .ok_or_else(|| ParseError::missing("references requires --character"))?,
        exclude_declaration,
    })
}

fn parse_editor_completion_command(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
) -> Result<EditorCompletionCommand, ParseError> {
    let mut path: Option<String> = None;
    let mut line: Option<u32> = None;
    let mut character: Option<u32> = None;

    while let Some(token) = cursor.peek() {
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--line" => line = Some(parse_u32(&cursor.take_value(&token, "line")?, "line")?),
                "--character" => {
                    character = Some(parse_u32(
                        &cursor.take_value(&token, "character")?,
                        "character",
                    )?)
                }
                "--output" => {
                    output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--json" => output.output = Some(OutputMode::Json),
                "-h" | "--help" => return Err(ParseError::help(tool_subcommand_usage("complete"))),
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown flag for complete: {key}"
                    )))
                }
            }
        } else if path.is_none() {
            path = Some(cursor.advance().unwrap().to_string());
        } else {
            break;
        }
    }

    Ok(EditorCompletionCommand {
        path: path.ok_or_else(|| ParseError::missing("complete requires a file path"))?,
        line: line.ok_or_else(|| ParseError::missing("complete requires --line"))?,
        character: character.ok_or_else(|| ParseError::missing("complete requires --character"))?,
    })
}

fn parse_editor_rename_command(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
) -> Result<EditorRenameCommand, ParseError> {
    let mut path: Option<String> = None;
    let mut line: Option<u32> = None;
    let mut character: Option<u32> = None;
    let mut new_name: Option<String> = None;
    let mut apply = false;

    while let Some(token) = cursor.peek() {
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--line" => line = Some(parse_u32(&cursor.take_value(&token, "line")?, "line")?),
                "--character" => {
                    character = Some(parse_u32(
                        &cursor.take_value(&token, "character")?,
                        "character",
                    )?)
                }
                "--apply" => apply = true,
                "--output" => {
                    output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--json" => output.output = Some(OutputMode::Json),
                "-h" | "--help" => return Err(ParseError::help(tool_subcommand_usage("rename"))),
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown flag for rename: {key}"
                    )))
                }
            }
        } else if path.is_none() {
            path = Some(cursor.advance().unwrap().to_string());
        } else if new_name.is_none() {
            new_name = Some(cursor.advance().unwrap().to_string());
        } else {
            break;
        }
    }

    Ok(EditorRenameCommand {
        path: path.ok_or_else(|| ParseError::missing("rename requires a file path"))?,
        line: line.ok_or_else(|| ParseError::missing("rename requires --line"))?,
        character: character.ok_or_else(|| ParseError::missing("rename requires --character"))?,
        new_name: new_name.ok_or_else(|| ParseError::missing("rename requires a new name"))?,
        apply,
    })
}

fn parse_tree_command(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
) -> Result<TreeCommand, ParseError> {
    if matches!(cursor.peek(), Some("--help" | "-h")) {
        return Err(ParseError::help(tree_help()));
    }
    let sub = cursor
        .advance()
        .ok_or_else(|| ParseError::help(tree_help()))?;
    match sub {
        "generate" => {
            let mut path: Option<String> = None;
            while let Some(token) = cursor.peek() {
                if token == "-h" || token == "--help" {
                    return Err(ParseError::help(
                        "Usage: fol tool tree generate <PATH> [--output <MODE>|--json]".to_string(),
                    ));
                }
                if is_flag(token) {
                    let token = cursor.advance().unwrap().to_string();
                    let (key, _) = split_eq(&token);
                    match key {
                        "--output" => {
                            output.output =
                                Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                        }
                        "--json" => output.output = Some(OutputMode::Json),
                        _ => {
                            return Err(ParseError::invalid(format!(
                                "unknown flag for tree generate: {key}"
                            )))
                        }
                    }
                } else if path.is_none() {
                    path = Some(cursor.advance().unwrap().to_string());
                } else {
                    break;
                }
            }
            let path = path.ok_or_else(|| ParseError::missing("tree generate requires a path"))?;
            Ok(TreeCommand {
                command: TreeSubcommand::Generate(TreeGenerateCommand { path }),
            })
        }
        _ => Err(ParseError::invalid_subcommand(format!(
            "unknown tree subcommand: {sub}"
        ))),
    }
}

fn parse_explain_command(cursor: &mut ArgCursor) -> Result<ExplainCommand, ParseError> {
    let mut code: Option<String> = None;
    let mut output: Option<OutputMode> = None;

    while let Some(token) = cursor.peek() {
        if token == "-h" || token == "--help" {
            return Err(ParseError::help(explain_help()));
        }
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--output" => {
                    output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--json" => output = Some(OutputMode::Json),
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown flag for explain: {key}"
                    )))
                }
            }
        } else if code.is_none() {
            code = Some(cursor.advance().unwrap().to_string());
        } else {
            break;
        }
    }

    let code = code.ok_or_else(|| {
        ParseError::missing("explain requires a diagnostic code, e.g. `fol code explain T1003`")
    })?;
    Ok(ExplainCommand { code, output })
}

fn parse_completion_command(
    cursor: &mut ArgCursor,
    output: &mut FrontendOutputArgs,
) -> Result<CompletionCommand, ParseError> {
    let mut shell: Option<CompletionShellArg> = None;
    while let Some(token) = cursor.peek() {
        if token == "-h" || token == "--help" {
            return Err(ParseError::help(tool_subcommand_usage("completion")));
        }
        if is_flag(token) {
            let token = cursor.advance().unwrap().to_string();
            let (key, _) = split_eq(&token);
            match key {
                "--output" => {
                    output.output = Some(parse_output_mode(&cursor.take_value(&token, "output")?)?)
                }
                "--json" => output.output = Some(OutputMode::Json),
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown flag for completion: {key}"
                    )))
                }
            }
        } else if shell.is_none() {
            let raw = cursor.advance().unwrap();
            shell = Some(match raw {
                "bash" => CompletionShellArg::Bash,
                "zsh" => CompletionShellArg::Zsh,
                "fish" => CompletionShellArg::Fish,
                _ => {
                    return Err(ParseError::invalid(format!(
                        "unknown shell: {raw} (expected bash, zsh, fish)"
                    )))
                }
            });
        } else {
            break;
        }
    }
    let shell = shell
        .ok_or_else(|| ParseError::missing("completion requires a shell (bash, zsh, fish)"))?;
    Ok(CompletionCommand { shell })
}

// ---------------------------------------------------------------------------
// Shared build flag parser
// ---------------------------------------------------------------------------

// Shared build parsing exposes each command's mutable option group explicitly;
// a wrapper would obscure which groups a command intentionally supports.
#[allow(clippy::too_many_arguments)]
fn parse_build_flag(
    output: &mut FrontendOutputArgs,
    profile: &mut FrontendProfileArgs,
    roots: &mut CompileRootArgs,
    options: &mut BuildOptionArgs,
    step: &mut BuildStepArgs,
    locked: &mut bool,
    keep_build_dir: Option<&mut bool>,
    token: &str,
    cursor: &mut ArgCursor,
) -> Result<(), ParseError> {
    let (key, _) = split_eq(token);
    match key {
        "--json" => output.output = Some(OutputMode::Json),
        "--output" => {
            output.output = Some(parse_output_mode(&cursor.take_value(token, "output")?)?)
        }
        "--profile" => {
            profile.profile = Some(parse_profile(&cursor.take_value(token, "profile")?)?)
        }
        "--debug" => profile.debug = true,
        "--release" => profile.release = true,
        "--std-root" => roots.std_root = Some(cursor.take_value(token, "std-root")?),
        "--package-store-root" => {
            roots.package_store_root = Some(cursor.take_value(token, "package-store-root")?)
        }
        "--locked" => *locked = true,
        "--keep-build-dir" => {
            if let Some(k) = keep_build_dir {
                *k = true;
            } else {
                return Err(ParseError::invalid(
                    "--keep-build-dir is not supported for `fol code check`".to_string(),
                ));
            }
        }
        "--step" => step.step = Some(cursor.take_value(token, "step")?),
        "--target" => options.build_target = Some(cursor.take_value(token, "target")?),
        "--optimize" => options.build_optimize = Some(cursor.take_value(token, "optimize")?),
        "--sanitize" => options.sanitize = Some(cursor.take_value(token, "sanitize")?),
        "--build-option" => options
            .build_options
            .push(cursor.take_value(token, "build-option")?),
        _ if token.starts_with("-D") => {
            let val = if token.len() > 2 {
                token[2..].to_string()
            } else {
                cursor.take_value(token, "D")?
            };
            options.define.push(val);
        }
        "-h" | "--help" => {
            return Err(ParseError::help(
                "Usage: fol code <command> [OPTIONS]".to_string(),
            ))
        }
        "--" => {
            return Err(ParseError::invalid(
                "`--` forwards the rest of the line to the program being run, so only `fol code run` accepts it",
            ))
        }
        _ => return Err(ParseError::invalid(format!("unknown flag: {key}"))),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Each command parser stops at the first token it does not own. Whatever is
/// left over was never acted on, so accepting it reports success for work that
/// did not happen; `-h`/`--help` there is a usage request, not an argument.
fn reject_trailing(cursor: &ArgCursor, command: &str, usage: &str) -> Result<(), ParseError> {
    match cursor.peek() {
        None => Ok(()),
        Some("-h" | "--help") => Err(ParseError::help(usage.to_string())),
        Some(token) => Err(ParseError::invalid(format!(
            "unexpected argument '{token}' after `{command}`"
        ))),
    }
}

/// Anything with a leading dash is a flag, so `-h` and typos reach the flag
/// parser instead of being mistaken for a path.
fn is_flag(token: &str) -> bool {
    token.starts_with('-') && token != "-"
}

fn split_eq(token: &str) -> (&str, Option<&str>) {
    if let Some(pos) = token.find('=') {
        (&token[..pos], Some(&token[pos + 1..]))
    } else {
        (token, None)
    }
}

fn parse_output_mode(value: &str) -> Result<OutputMode, ParseError> {
    match value {
        "human" => Ok(OutputMode::Human),
        "plain" => Ok(OutputMode::Plain),
        "json" => Ok(OutputMode::Json),
        _ => Err(ParseError::invalid(format!(
            "unknown output mode: {value} (expected human, plain, json)"
        ))),
    }
}

fn parse_profile(value: &str) -> Result<FrontendProfile, ParseError> {
    match value {
        "debug" => Ok(FrontendProfile::Debug),
        "release" => Ok(FrontendProfile::Release),
        _ => Err(ParseError::invalid(format!(
            "unknown profile: {value} (expected debug, release)"
        ))),
    }
}

fn parse_u32(value: &str, name: &str) -> Result<u32, ParseError> {
    value
        .parse::<u32>()
        .map_err(|_| ParseError::invalid(format!("--{name} must be a number, got: {value}")))
}

fn check_profile_conflicts(profile: &FrontendProfileArgs) -> Result<(), ParseError> {
    let count = [profile.debug, profile.release, profile.profile.is_some()]
        .iter()
        .filter(|&&v| v)
        .count();
    if count > 1 {
        return Err(ParseError::conflict(
            "--debug, --release, and --profile are mutually exclusive",
        ));
    }
    Ok(())
}

/// The output mode that a command line asks for, read without parsing the
/// rest of it, so that a rejected command line is reported in that mode too.
pub fn requested_output_mode(args: &[String]) -> OutputMode {
    let mut mode = env_output_mode();
    let mut args = args.iter().skip(1).take_while(|arg| *arg != "--");
    while let Some(arg) = args.next() {
        let value = match arg.as_str() {
            "--json" => Some("json"),
            "--output" => args.next().map(String::as_str),
            _ => arg.strip_prefix("--output="),
        };
        if let Some(requested) = value.and_then(|value| parse_output_mode(value).ok()) {
            mode = requested;
        }
    }
    mode
}

fn env_output_mode() -> OutputMode {
    match std::env::var("FOL_OUTPUT").ok().as_deref() {
        Some("plain") => OutputMode::Plain,
        Some("json") => OutputMode::Json,
        _ => OutputMode::Human,
    }
}

fn env_profile() -> Option<FrontendProfile> {
    match std::env::var("FOL_PROFILE").ok().as_deref() {
        Some("release") => Some(FrontendProfile::Release),
        Some("debug") => Some(FrontendProfile::Debug),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Help rendering (for compatibility with old FrontendCli::command())
// ---------------------------------------------------------------------------

impl FrontendCli {
    /// Returns the root help text. Used by dispatch for `fol` with no args.
    pub fn root_help_text() -> String {
        root_help()
    }
}
