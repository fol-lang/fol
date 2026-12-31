use crate::{FrontendCommandResult, FrontendResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
}

impl CompletionShell {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
        }
    }
}

// ---------------------------------------------------------------------------
// Static command tree for completions
// ---------------------------------------------------------------------------

/// What can follow a flag, or a command as its operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takes {
    Nothing,
    /// A value that cannot be listed, such as a name or a number.
    Text,
    Files,
    Directories,
    /// One of these words, separated by spaces.
    Words(&'static str),
}

type Flag = (&'static str, Takes);

struct CmdEntry {
    name: &'static str,
    aliases: &'static [&'static str],
    subcommands: &'static [CmdEntry],
    flags: &'static [&'static [Flag]],
    operand: Takes,
}

const HELP: &[Flag] = &[("--help", Takes::Nothing), ("-h", Takes::Nothing)];
const VERSION: &[Flag] = &[("--version", Takes::Nothing), ("-V", Takes::Nothing)];
const OUTPUT: &[Flag] = &[
    ("--output", Takes::Words("human plain json")),
    ("--json", Takes::Nothing),
];
const PROFILE: &[Flag] = &[
    ("--profile", Takes::Words("debug release")),
    ("--debug", Takes::Nothing),
    ("--release", Takes::Nothing),
];
const ROOTS: &[Flag] = &[
    ("--std-root", Takes::Directories),
    ("--package-store-root", Takes::Directories),
];
const GRAPH: &[Flag] = &[
    ("--locked", Takes::Nothing),
    ("--step", Takes::Text),
    ("--target", Takes::Text),
    ("--optimize", Takes::Text),
    ("--sanitize", Takes::Text),
    ("--build-option", Takes::Text),
    ("--recheck", Takes::Nothing),
    ("--deny-admit", Takes::Nothing),
    ("--frozen-abi", Takes::Nothing),
];
const KEEP: &[Flag] = &[("--keep-build-dir", Takes::Nothing)];
const WORK: &[Flag] = &[("--path", Takes::Directories)];
const SCAFFOLD: &[Flag] = &[
    ("--workspace", Takes::Nothing),
    ("--bin", Takes::Nothing),
    ("--lib", Takes::Nothing),
];
const POSITION: &[Flag] = &[("--line", Takes::Text), ("--character", Takes::Text)];

const fn leaf(name: &'static str, flags: &'static [&'static [Flag]], operand: Takes) -> CmdEntry {
    CmdEntry {
        name,
        aliases: &[],
        subcommands: &[],
        flags,
        operand,
    }
}

const fn group(
    name: &'static str,
    flags: &'static [&'static [Flag]],
    subcommands: &'static [CmdEntry],
) -> CmdEntry {
    CmdEntry {
        name,
        aliases: &[],
        subcommands,
        flags,
        operand: Takes::Nothing,
    }
}

impl CmdEntry {
    const fn alias(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }

    fn flags(&self) -> impl Iterator<Item = &'static Flag> {
        self.flags.iter().chain(&[HELP]).copied().flatten()
    }
}

static ROOT: CmdEntry = CmdEntry {
    name: "",
    aliases: &[],
    subcommands: COMMAND_TREE,
    flags: &[
        VERSION,
        OUTPUT,
        PROFILE,
        ROOTS,
        KEEP,
        &[("--dump-lowered", Takes::Nothing)],
    ],
    operand: Takes::Files,
};

static COMMAND_TREE: &[CmdEntry] = &[
    group(
        "work",
        &[OUTPUT, WORK],
        &[
            leaf("init", &[SCAFFOLD, OUTPUT, WORK], Takes::Nothing),
            leaf("new", &[SCAFFOLD, OUTPUT, WORK], Takes::Text),
            leaf("info", &[OUTPUT, WORK], Takes::Nothing),
            leaf("list", &[OUTPUT, WORK], Takes::Nothing),
            leaf("deps", &[OUTPUT, WORK], Takes::Nothing),
            leaf("status", &[OUTPUT, WORK], Takes::Nothing),
        ],
    )
    .alias(&["w"]),
    group(
        "pack",
        &[OUTPUT],
        &[
            leaf(
                "fetch",
                &[
                    OUTPUT,
                    ROOTS,
                    &[
                        ("--locked", Takes::Nothing),
                        ("--offline", Takes::Nothing),
                        ("--refresh", Takes::Nothing),
                    ],
                ],
                Takes::Nothing,
            )
            .alias(&["f", "sync"]),
            leaf("update", &[OUTPUT, ROOTS], Takes::Nothing).alias(&["u", "upgrade"]),
        ],
    )
    .alias(&["p"]),
    group(
        "code",
        &[OUTPUT, PROFILE],
        &[
            leaf(
                "build",
                &[OUTPUT, PROFILE, ROOTS, GRAPH, KEEP],
                Takes::Files,
            )
            .alias(&["b", "make"]),
            leaf("run", &[OUTPUT, PROFILE, ROOTS, GRAPH, KEEP], Takes::Files).alias(&["r"]),
            leaf(
                "test",
                &[
                    OUTPUT,
                    PROFILE,
                    ROOTS,
                    GRAPH,
                    &[
                        ("--path", Takes::Directories),
                        ("--proof-only", Takes::Nothing),
                        ("--fuzz", Takes::Nothing),
                    ],
                ],
                Takes::Nothing,
            )
            .alias(&["t"]),
            leaf("check", &[OUTPUT, PROFILE, ROOTS, GRAPH], Takes::Files).alias(&["c", "verify"]),
            group(
                "emit",
                &[],
                &[leaf("lowered", &[OUTPUT, PROFILE, ROOTS], Takes::Files)],
            )
            .alias(&["e", "gen"]),
            leaf("explain", &[OUTPUT], Takes::Text),
        ],
    )
    .alias(&["c"]),
    group(
        "tool",
        &[OUTPUT],
        &[
            leaf("lsp", &[OUTPUT], Takes::Nothing),
            leaf(
                "format",
                &[
                    OUTPUT,
                    &[
                        ("--check", Takes::Nothing),
                        ("--diff", Takes::Nothing),
                        ("--stdin", Takes::Nothing),
                    ],
                ],
                Takes::Files,
            ),
            leaf(
                "editor-setup",
                &[
                    OUTPUT,
                    &[
                        ("--out", Takes::Directories),
                        ("--force", Takes::Nothing),
                        ("-f", Takes::Nothing),
                    ],
                ],
                Takes::Words("nvim neovim helix hx zed vscode code"),
            ),
            leaf("parse", &[OUTPUT], Takes::Files),
            leaf("highlight", &[OUTPUT], Takes::Files),
            leaf("symbols", &[OUTPUT], Takes::Files),
            leaf(
                "references",
                &[
                    OUTPUT,
                    POSITION,
                    &[("--exclude-declaration", Takes::Nothing)],
                ],
                Takes::Files,
            ),
            leaf(
                "rename",
                &[OUTPUT, POSITION, &[("--apply", Takes::Nothing)]],
                Takes::Files,
            ),
            leaf("complete", &[OUTPUT, POSITION], Takes::Files),
            leaf("semantic-tokens", &[OUTPUT], Takes::Files),
            group(
                "tree",
                &[],
                &[leaf("generate", &[OUTPUT], Takes::Directories)],
            ),
            group(
                "bind",
                &[],
                &[leaf(
                    "c",
                    &[
                        OUTPUT,
                        &[("--alias", Takes::Text), ("--target", Takes::Text)],
                    ],
                    Takes::Nothing,
                )],
            ),
            group(
                "abi",
                &[],
                &[
                    leaf("inspect", &[OUTPUT], Takes::Files),
                    leaf(
                        "check",
                        &[
                            OUTPUT,
                            &[
                                ("--baseline", Takes::Files),
                                ("--candidate", Takes::Files),
                                ("--allow-breaking", Takes::Nothing),
                            ],
                        ],
                        Takes::Nothing,
                    ),
                    leaf(
                        "package",
                        &[
                            OUTPUT,
                            &[
                                ("--prefix", Takes::Directories),
                                ("--out", Takes::Files),
                                ("--license", Takes::Files),
                            ],
                        ],
                        Takes::Nothing,
                    ),
                ],
            ),
            group(
                "proof",
                &[],
                &[
                    leaf("axioms", &[OUTPUT], Takes::Text),
                    leaf("show", &[OUTPUT], Takes::Text),
                    leaf("goals", &[OUTPUT], Takes::Files),
                    leaf("fuzz", &[OUTPUT], Takes::Text),
                    leaf(
                        "audit",
                        &[OUTPUT, &[("--strict", Takes::Nothing)]],
                        Takes::Directories,
                    ),
                ],
            ),
            group(
                "asm",
                &[],
                &[
                    leaf(
                        "disasm",
                        &[
                            OUTPUT,
                            &[
                                ("--symbol", Takes::Text),
                                ("-s", Takes::Text),
                                ("--arch", Takes::Words("x86_64 aarch64 riscv64")),
                                ("-a", Takes::Words("x86_64 aarch64 riscv64")),
                                ("--annotated", Takes::Nothing),
                            ],
                        ],
                        Takes::Files,
                    ),
                    leaf(
                        "inspect",
                        &[OUTPUT, &[("--symbol", Takes::Text), ("-s", Takes::Text)]],
                        Takes::Files,
                    ),
                    leaf("check", &[OUTPUT], Takes::Files),
                    leaf(
                        "verify",
                        &[
                            OUTPUT,
                            &[
                                ("--routine", Takes::Text),
                                ("-r", Takes::Text),
                                ("--samples", Takes::Text),
                                ("--seed", Takes::Text),
                            ],
                        ],
                        Takes::Files,
                    ),
                    leaf(
                        "asm",
                        &[
                            OUTPUT,
                            &[
                                ("--out", Takes::Files),
                                ("-o", Takes::Files),
                                ("--target", Takes::Text),
                            ],
                        ],
                        Takes::Files,
                    )
                    .alias(&["assemble"]),
                ],
            ),
            leaf("clean", &[OUTPUT], Takes::Nothing).alias(&["cl", "purge"]),
            leaf("completion", &[OUTPUT], Takes::Words("bash zsh fish"))
                .alias(&["completions", "comp"]),
        ],
    )
    .alias(&["t"]),
    group(
        "self",
        &[],
        &[
            leaf("install", &[&[("--from", Takes::Directories)]], Takes::Text),
            leaf(
                "link",
                &[&[("--bin", Takes::Files), ("--std", Takes::Directories)]],
                Takes::Directories,
            ),
            leaf("default", &[&[("--unset", Takes::Nothing)]], Takes::Text),
            leaf("list", &[], Takes::Nothing),
            leaf("remove", &[], Takes::Text),
            leaf("which", &[], Takes::Nothing),
            leaf("update", &[], Takes::Text),
            leaf("version", &[], Takes::Nothing),
        ],
    )
    .alias(&["s"]),
];

// ---------------------------------------------------------------------------
// Shell completion script generation
// ---------------------------------------------------------------------------

pub fn generate_completion_script(shell: CompletionShell) -> FrontendResult<String> {
    let nodes = nodes();
    Ok(match shell {
        CompletionShell::Bash => generate_bash_script(&nodes),
        CompletionShell::Zsh => generate_zsh_script(&nodes),
        CompletionShell::Fish => generate_fish_script(&nodes),
    })
}

/// Every command with its path, such as `tool/asm/check`. The root is empty.
fn nodes() -> Vec<(String, &'static CmdEntry)> {
    fn walk(path: &str, entry: &'static CmdEntry, out: &mut Vec<(String, &'static CmdEntry)>) {
        out.push((path.to_string(), entry));
        for child in entry.subcommands {
            let separator = if path.is_empty() { "" } else { "/" };
            walk(&format!("{path}{separator}{}", child.name), child, out);
        }
    }
    let mut out = Vec::new();
    walk("", &ROOT, &mut out);
    out
}

/// Every name and alias of the commands, separated by spaces.
fn word_list(entries: &[CmdEntry]) -> String {
    entries
        .iter()
        .flat_map(|entry| std::iter::once(entry.name).chain(entry.aliases.iter().copied()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn group_description(name: &str) -> &'static str {
    match name {
        "work" => "Workspace management",
        "pack" => "Package management",
        "code" => "Build, run, test, check",
        "tool" => "Editor tools, LSP, completion",
        "self" => "Toolchain management",
        _ => "",
    }
}

/// How the scripts spell what a flag or an operand takes.
fn takes_word(takes: Takes) -> String {
    match takes {
        Takes::Nothing => String::new(),
        Takes::Text => ":text".to_string(),
        Takes::Files => ":files".to_string(),
        Takes::Directories => ":dirs".to_string(),
        Takes::Words(words) => words.to_string(),
    }
}

/// The rows of the lookup tables that all three scripts share.
struct Tables {
    /// Typed path and word, and the command they lead to.
    steps: Vec<(Vec<String>, String)>,
    /// Command, its subcommands, its flags, and what its operand is.
    commands: Vec<(String, String, String, String)>,
    /// `command:flag` keys and what the flag takes.
    values: Vec<(String, Vec<String>)>,
}

fn tables(nodes: &[(String, &'static CmdEntry)]) -> Tables {
    let mut tables = Tables {
        steps: Vec::new(),
        commands: Vec::new(),
        values: Vec::new(),
    };
    for (path, entry) in nodes {
        if let Some((parent, _)) = path
            .rsplit_once('/')
            .or_else(|| (!path.is_empty()).then_some(("", path)))
        {
            let names = std::iter::once(&entry.name).chain(entry.aliases);
            let keys = names.map(|name| format!("{parent}:{name}")).collect();
            tables.steps.push((keys, path.clone()));
        }
        tables.commands.push((
            path.clone(),
            word_list(entry.subcommands),
            entry
                .flags()
                .map(|(flag, _)| *flag)
                .collect::<Vec<_>>()
                .join(" "),
            takes_word(entry.operand),
        ));
        for (flag, takes) in entry.flags().filter(|(_, takes)| *takes != Takes::Nothing) {
            let word = takes_word(*takes);
            let key = format!("{path}:{flag}");
            match tables.values.iter_mut().find(|(known, _)| *known == word) {
                Some((_, keys)) => keys.push(key),
                None => tables.values.push((word, vec![key])),
            }
        }
    }
    tables
}

/// The lookup functions of the bash and zsh scripts.
fn posix_tables(nodes: &[(String, &'static CmdEntry)]) -> String {
    let tables = tables(nodes);
    let quoted = |keys: &[String]| {
        keys.iter()
            .map(|key| format!("'{key}'"))
            .collect::<Vec<_>>()
            .join("|")
    };
    let mut out = String::from("_fol_step() {\n    case \"$1:$2\" in\n");
    for (keys, path) in &tables.steps {
        out.push_str(&format!("        {}) node='{path}' ;;\n", quoted(keys)));
    }
    out.push_str("        *) return 1 ;;\n    esac\n}\n\n");
    out.push_str("_fol_command() {\n    case \"$1\" in\n");
    for (path, children, flags, operand) in &tables.commands {
        out.push_str(&format!(
            "        '{path}') children='{children}' operand='{operand}'\n            flags='{flags}' ;;\n"
        ));
    }
    out.push_str("    esac\n}\n\n");
    out.push_str("_fol_value() {\n    case \"$1:$2\" in\n");
    for (word, keys) in &tables.values {
        out.push_str(&format!("        {}) takes='{word}' ;;\n", quoted(keys)));
    }
    out.push_str("        *) return 1 ;;\n    esac\n}\n\n");
    out
}

/// Binaries that share this CLI surface: the toolchain manager and the compiler.
const COMPLETED_BINARIES: &[&str] = &["fol", "folc"];

const BASH_BODY: &str = r#"_fol_offer() {
    case "$1" in
        ''|:text) ;;
        :files|:dirs)
            compopt -o filenames 2>/dev/null
            local IFS=$'\n' action=-f
            [ "$1" = :dirs ] && action=-d
            COMPREPLY=($(compgen "$action" -- "$cur")) ;;
        *) COMPREPLY=($(compgen -W "$1" -P "$prefix" -- "$cur")) ;;
    esac
}

_fol() {
    local cur="${COMP_WORDS[COMP_CWORD]}" prefix=''
    local node='' takes='' children='' flags='' operand='' word i operands=0
    COMPREPLY=()
    for ((i = 1; i < COMP_CWORD; i++)); do
        word="${COMP_WORDS[i]}"
        if [ "$word" = = ]; then
            continue
        elif [ -n "$takes" ]; then
            takes=''
            continue
        fi
        case "$word" in
            --) _fol_offer :files; return ;;
            +*|-*=*) ;;
            -*) _fol_value "$node" "$word" || takes='' ;;
            *) [ "$operands" -eq 0 ] && _fol_step "$node" "$word" || operands=$((operands + 1)) ;;
        esac
    done
    [ "$cur" = = ] && cur=''
    if [ -z "$takes" ] && [[ "$cur" == -*=* ]] && _fol_value "$node" "${cur%%=*}"; then
        prefix="${cur%%=*}="
        cur="${cur#*=}"
    fi
    if [ -n "$takes" ]; then
        _fol_offer "$takes"
        return
    fi
    _fol_command "$node"
    case "$cur" in
        -*) _fol_offer "$flags" ;;
        *)
            if [ "$operands" -eq 0 ]; then
                _fol_offer "$children"
            fi
            if [ ${#COMPREPLY[@]} -eq 0 ]; then
                _fol_offer "$operand"
            fi ;;
    esac
}

"#;

fn generate_bash_script(nodes: &[(String, &'static CmdEntry)]) -> String {
    let mut out = String::from("# bash completions for the FOL toolchain\n");
    out.push_str(&posix_tables(nodes));
    out.push_str(BASH_BODY);
    for binary in COMPLETED_BINARIES {
        out.push_str(&format!("complete -F _fol {binary}\n"));
    }
    out
}

const ZSH_BODY: &str = r#"_fol_offer() {
    case "$1" in
        ''|:text) ;;
        :files) _files ;;
        :dirs) _files -/ ;;
        *) compadd -- ${=1} ;;
    esac
}

_fol() {
    local cur="${words[CURRENT]}" word
    local node='' takes='' children='' flags='' operand=''
    local -i i operands=0
    for ((i = 2; i < CURRENT; i++)); do
        word="${words[i]}"
        if [[ -n "$takes" ]]; then
            takes=''
            continue
        fi
        case "$word" in
            --) _files; return ;;
            +*|-*=*) ;;
            -*) _fol_value "$node" "$word" || takes='' ;;
            *) ((operands == 0)) && _fol_step "$node" "$word" || operands+=1 ;;
        esac
    done
    if [[ -z "$takes" && "$cur" == -*=* ]] && _fol_value "$node" "${cur%%=*}"; then
        compset -P '*='
    fi
    if [[ -n "$takes" ]]; then
        _fol_offer "$takes"
        return
    fi
    _fol_command "$node"
    if [[ "$cur" == -* ]]; then
        _fol_offer "$flags"
        return
    fi
    if ((operands == 0)); then
        if [[ -z "$node" ]]; then
            _describe 'command' _fol_groups
        else
            _fol_offer "$children"
        fi
    fi
    _fol_offer "$operand"
}

if [[ "${funcstack[1]}" == _fol ]]; then
    _fol "$@"
else
"#;

fn generate_zsh_script(nodes: &[(String, &'static CmdEntry)]) -> String {
    let binaries = COMPLETED_BINARIES.join(" ");
    let mut out = format!("#compdef {binaries}\n\ntypeset -ga _fol_groups=(\n");
    for group in COMMAND_TREE {
        let description = group_description(group.name);
        out.push_str(&format!("    '{}:{description}'\n", group.name));
        for alias in group.aliases {
            out.push_str(&format!("    '{alias}:Alias for {}'\n", group.name));
        }
    }
    out.push_str(")\n\n");
    out.push_str(&posix_tables(nodes));
    out.push_str(ZSH_BODY);
    out.push_str(&format!("    compdef _fol {binaries}\nfi\n"));
    out
}

const FISH_BODY: &str = r#"function __fish_fol_offer
    set -l prefix $argv[2]
    set -l cur $argv[3]
    switch "$argv[1]"
        case '' :text
        case :files
            for file in (__fish_complete_path "$cur")
                echo "$prefix$file"
            end
        case :dirs
            for dir in (__fish_complete_directories "$cur")
                echo "$prefix$dir"
            end
        case '*'
            for word in (string split ' ' -- $argv[1])
                echo "$prefix$word"
            end
    end
end

function __fish_fol_complete
    set -l cur (commandline -ct)
    set -l tokens (commandline -opc)
    set -l node ''
    set -l takes ''
    set -l operands 0
    for word in $tokens[2..-1]
        if test -n "$takes"
            set takes ''
            continue
        end
        switch $word
            case --
                __fish_fol_offer :files '' "$cur"
                return
            case '+*' '-*=*'
            case '-*'
                set takes (__fish_fol_value "$node:$word")
            case '*'
                set -l next (__fish_fol_step "$node:$word")
                if test $operands -eq 0; and test -n "$next"
                    set node $next
                else
                    set operands (math $operands + 1)
                end
        end
    end
    if test -n "$takes"
        __fish_fol_offer "$takes" '' "$cur"
        return
    end
    if string match -q -- '-*=*' "$cur"
        set -l parts (string split -m 1 = -- "$cur")
        __fish_fol_offer (__fish_fol_value "$node:$parts[1]" | string collect -a) "$parts[1]=" "$parts[2]"
        return
    end
    set -l command (__fish_fol_command "$node")
    if string match -q -- '-*' "$cur"
        __fish_fol_offer "$command[2]" '' "$cur"
        return
    end
    if test $operands -eq 0
        if test -z "$node"
            __fish_fol_groups
        else
            __fish_fol_offer "$command[1]" '' "$cur"
        end
    end
    __fish_fol_offer "$command[3]" '' "$cur"
end

"#;

fn generate_fish_script(nodes: &[(String, &'static CmdEntry)]) -> String {
    let tables = tables(nodes);
    let quoted = |keys: &[String]| {
        keys.iter()
            .map(|key| format!("'{key}'"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut out = String::from("# fish completions for the FOL toolchain\n");
    out.push_str("function __fish_fol_groups\n");
    for group in COMMAND_TREE {
        let description = group_description(group.name);
        out.push_str(&format!("    echo '{}'\\t'{description}'\n", group.name));
        for alias in group.aliases {
            out.push_str(&format!(
                "    echo '{alias}'\\t'Alias for {}'\n",
                group.name
            ));
        }
    }
    out.push_str("end\n\nfunction __fish_fol_step\n    switch $argv[1]\n");
    for (keys, path) in &tables.steps {
        out.push_str(&format!(
            "        case {}\n            echo '{path}'\n",
            quoted(keys)
        ));
    }
    out.push_str("    end\nend\n\nfunction __fish_fol_command\n    switch $argv[1]\n");
    for (path, children, flags, operand) in &tables.commands {
        out.push_str(&format!(
            "        case '{path}'\n            echo '{children}'\n            echo '{flags}'\n            echo '{operand}'\n"
        ));
    }
    out.push_str("    end\nend\n\nfunction __fish_fol_value\n    switch $argv[1]\n");
    for (word, keys) in &tables.values {
        out.push_str(&format!(
            "        case {}\n            echo '{word}'\n",
            quoted(keys)
        ));
    }
    out.push_str("    end\nend\n\n");
    out.push_str(FISH_BODY);
    for binary in COMPLETED_BINARIES {
        out.push_str(&format!(
            "complete -c {binary} -f -a '(__fish_fol_complete)'\n"
        ));
    }
    out
}

pub fn completion_command(shell: CompletionShell) -> FrontendResult<FrontendCommandResult> {
    let script = generate_completion_script(shell)?;
    Ok(FrontendCommandResult::new(
        "completion",
        format!("generated {} completion script", shell.as_str()),
    )
    .with_payload(script))
}

pub fn generate_bash_completion_script() -> FrontendResult<String> {
    generate_completion_script(CompletionShell::Bash)
}

pub fn generate_zsh_completion_script() -> FrontendResult<String> {
    generate_completion_script(CompletionShell::Zsh)
}

pub fn generate_fish_completion_script() -> FrontendResult<String> {
    generate_completion_script(CompletionShell::Fish)
}

pub fn internal_complete_command() -> FrontendResult<FrontendCommandResult> {
    internal_complete_command_with_tokens(&[])
}

pub fn internal_complete_command_with_tokens(
    tokens: &[String],
) -> FrontendResult<FrontendCommandResult> {
    let matches = internal_complete_matches(tokens);
    Ok(
        FrontendCommandResult::new("_complete", matches.join("\n"))
            .with_payload(matches.join("\n")),
    )
}

/// The words that can stand where the last token is.
pub fn internal_complete_matches(tokens: &[String]) -> Vec<String> {
    let (before, prefix) = match tokens.split_last() {
        Some((last, rest)) => (rest, last.as_str()),
        None => (&[][..], ""),
    };
    let mut entry = &ROOT;
    let mut takes = Takes::Nothing;
    let mut operands = 0usize;
    for token in before {
        let token = token.as_str();
        if takes != Takes::Nothing {
            takes = Takes::Nothing;
        } else if token == "--" {
            return Vec::new();
        } else if token.starts_with('-') {
            takes = entry
                .flags()
                .find(|(flag, _)| *flag == token)
                .map_or(Takes::Nothing, |(_, takes)| *takes);
        } else if !token.starts_with('+') {
            let next = entry
                .subcommands
                .iter()
                .find(|child| child.name == token || child.aliases.contains(&token));
            match next {
                Some(child) if operands == 0 => entry = child,
                _ => operands += 1,
            }
        }
    }

    let words = |takes: Takes| match takes {
        Takes::Words(words) => words.split(' ').map(str::to_string).collect(),
        _ => Vec::new(),
    };
    let mut matches: Vec<String> = if takes != Takes::Nothing {
        words(takes)
    } else if prefix.starts_with('-') {
        entry.flags().map(|(flag, _)| flag.to_string()).collect()
    } else if operands == 0 && !entry.subcommands.is_empty() {
        let names = word_list(entry.subcommands);
        names.split(' ').map(str::to_string).collect()
    } else {
        words(entry.operand)
    };
    matches.retain(|word| word.starts_with(prefix));
    matches.sort();
    matches.dedup();
    matches
}

#[cfg(test)]
mod tests {
    use super::{
        completion_command, generate_bash_completion_script, generate_fish_completion_script,
        generate_zsh_completion_script, internal_complete_command_with_tokens,
        internal_complete_matches, CompletionShell,
    };

    #[test]
    fn completion_command_shell_reports_requested_shell() {
        let result = completion_command(CompletionShell::Bash).unwrap();

        assert_eq!(result.command, "completion");
        assert!(result.summary.contains("bash"));
    }

    #[test]
    fn internal_complete_command_has_a_stable_placeholder_surface() {
        let result = internal_complete_command_with_tokens(&["co".to_string()]).unwrap();

        assert_eq!(result.command, "_complete");
        assert!(result.summary.contains("code"));
    }

    #[test]
    fn completion_command_carries_the_generated_script_as_payload() {
        for (shell, script) in [
            (
                CompletionShell::Bash,
                generate_bash_completion_script().unwrap(),
            ),
            (
                CompletionShell::Zsh,
                generate_zsh_completion_script().unwrap(),
            ),
            (
                CompletionShell::Fish,
                generate_fish_completion_script().unwrap(),
            ),
        ] {
            let result = completion_command(shell).unwrap();
            let payload = result
                .payload
                .unwrap_or_else(|| panic!("{} completion emitted no script", shell.as_str()));

            assert!(!payload.trim().is_empty());
            assert_eq!(payload, script);
        }
    }

    #[test]
    fn internal_complete_carries_matches_as_payload() {
        let result = internal_complete_command_with_tokens(&["co".to_string()]).unwrap();

        let payload = result.payload.expect("_complete emitted no matches");
        assert!(payload.lines().any(|line| line == "code"));
    }

    #[test]
    fn completion_scripts_name_every_command_in_the_tree() {
        let scripts = [
            generate_bash_completion_script().unwrap(),
            generate_zsh_completion_script().unwrap(),
            generate_fish_completion_script().unwrap(),
        ];

        fn collect(entries: &'static [super::CmdEntry], names: &mut Vec<&'static str>) {
            for entry in entries {
                names.push(entry.name);
                collect(entry.subcommands, names);
            }
        }

        let mut names = Vec::new();
        collect(super::COMMAND_TREE, &mut names);
        assert!(names.len() > 20, "the command tree should be non-trivial");

        for name in names {
            for script in &scripts {
                assert!(
                    script.contains(name),
                    "generated script omits '{name}': {script}"
                );
            }
        }
    }

    #[test]
    fn bash_completion_script_contains_bash_completion_shape() {
        let script = generate_bash_completion_script().unwrap();

        assert!(script.contains("_fol()"));
        assert!(script.contains("complete -F"));
    }

    #[test]
    fn bash_completion_script_works_without_the_bash_completion_package() {
        let script = generate_bash_completion_script().unwrap();

        assert!(!script.contains("_init_completion"));
        assert!(script.contains("COMP_WORDS[COMP_CWORD]"));
    }

    #[test]
    fn completion_scripts_register_both_toolchain_binaries() {
        let bash = generate_bash_completion_script().unwrap();
        let zsh = generate_zsh_completion_script().unwrap();
        let fish = generate_fish_completion_script().unwrap();

        assert!(bash.contains("complete -F _fol folc"));
        assert!(zsh.contains("#compdef fol folc"));
        assert!(fish.contains("complete -c folc"));
    }

    #[test]
    fn zsh_completion_script_contains_zsh_completion_shape() {
        let script = generate_zsh_completion_script().unwrap();

        assert!(script.contains("#compdef fol"));
        assert!(script.contains("compadd"));
    }

    #[test]
    fn fish_completion_script_contains_fish_completion_shape() {
        let script = generate_fish_completion_script().unwrap();

        assert!(script.contains("complete -c fol"));
        assert!(script.contains("__fish_fol_complete"));
    }

    #[test]
    fn code_completions_offer_the_explain_subcommand() {
        // `explain` now lives under the `code` group, not at the top level.
        let top_level = internal_complete_matches(&["e".to_string()]);
        assert!(!top_level.contains(&"explain".to_string()));

        let code_context = internal_complete_matches(&["code".to_string(), "e".to_string()]);
        assert!(code_context.contains(&"explain".to_string()));

        let bash = generate_bash_completion_script().unwrap();
        assert!(bash.contains("explain"));
        let zsh = generate_zsh_completion_script().unwrap();
        assert!(zsh.contains("explain"));
        let fish = generate_fish_completion_script().unwrap();
        assert!(fish.contains("explain"));
    }

    #[test]
    fn internal_complete_matches_filter_visible_commands_and_aliases() {
        let matches = internal_complete_matches(&["c".to_string()]);

        assert!(matches.contains(&"code".to_string()));
        assert!(matches.contains(&"c".to_string()));
    }

    #[test]
    fn internal_complete_matches_follow_subcommand_context() {
        let code_emit =
            internal_complete_matches(&["code".to_string(), "emit".to_string(), "l".to_string()]);
        let work = internal_complete_matches(&["work".to_string(), "i".to_string()]);

        assert!(code_emit.contains(&"lowered".to_string()));
        assert!(work.contains(&"info".to_string()));
    }

    #[test]
    fn tool_completions_include_bind_abi_proof_and_asm() {
        let tools = internal_complete_matches(&["tool".to_string(), "".to_string()]);
        for name in ["bind", "abi", "proof", "asm"] {
            assert!(
                tools.contains(&name.to_string()),
                "missing tool completion '{name}' in {tools:?}"
            );
        }
        let asm_subs =
            internal_complete_matches(&["tool".to_string(), "asm".to_string(), "".to_string()]);
        assert!(asm_subs.contains(&"check".to_string()));
        assert!(asm_subs.contains(&"disasm".to_string()));
    }

    /// A flag that a script offers must be one the command accepts.
    #[test]
    fn every_completed_flag_is_accepted_by_its_command() {
        for (path, entry) in super::nodes() {
            if path == "self" || path.starts_with("self/") {
                continue;
            }
            for (flag, takes) in entry.flags() {
                let mut line = vec!["fol"];
                line.extend(path.split('/').filter(|word| !word.is_empty()));
                line.push(flag);
                match takes {
                    super::Takes::Nothing => {}
                    super::Takes::Words(words) => line.push(words.split(' ').next().unwrap()),
                    _ => line.push("1"),
                }
                if let Err(error) = crate::cli::FrontendCli::try_parse_from(line.clone()) {
                    let message = error.to_string();
                    assert!(
                        !message.contains(&format!(": {flag}")) && !message.contains("argument '"),
                        "{line:?}: {message}"
                    );
                }
            }
        }
    }

    /// A flag that the parser reads must be one the scripts offer.
    #[test]
    fn every_parsed_flag_is_completed() {
        let sources = [
            include_str!("cli/parser.rs"),
            include_str!("../../fol-self/src/main.rs"),
        ];
        let flags: Vec<&str> = super::nodes()
            .iter()
            .flat_map(|(_, entry)| entry.flags())
            .map(|(flag, _)| *flag)
            .collect();
        let parsed = |flag: &&str| {
            flag.starts_with("--")
                && flag.len() > 2
                && flag[2..]
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch == '-')
        };
        for flag in sources[0].split('"').filter(parsed) {
            assert!(flags.contains(&flag), "the scripts do not offer {flag}");
        }
        for (_, entry) in super::nodes()
            .iter()
            .filter(|(path, _)| path.starts_with("self/"))
        {
            for (flag, _) in entry.flags() {
                assert!(sources[1].contains(&format!("\"{flag}\"")), "{flag}");
            }
        }
    }

    #[test]
    fn internal_complete_offers_flags_and_their_values() {
        let complete = |line: &str| {
            let tokens: Vec<String> = line.split(' ').map(str::to_string).collect();
            internal_complete_matches(&tokens)
        };
        assert_eq!(complete("tool format --d"), ["--diff"]);
        assert_eq!(complete("+dev tool format --output js"), ["json"]);
        assert!(complete("code run -- --").is_empty());
        assert!(complete("work new demo ").is_empty());
    }
}
