use fol_frontend::{
    generate_bash_completion_script, generate_fish_completion_script,
    generate_zsh_completion_script, internal_complete_matches, run_command_from_args,
};

#[test]
fn completion_scripts_are_generated_through_public_api() {
    let bash = generate_bash_completion_script().expect("bash completion should generate");
    let zsh = generate_zsh_completion_script().expect("zsh completion should generate");
    let fish = generate_fish_completion_script().expect("fish completion should generate");

    assert!(bash.contains("_fol()"));
    assert!(zsh.contains("#compdef fol"));
    assert!(fish.contains("complete -c fol"));
}

#[test]
fn internal_completion_matches_follow_command_context_through_public_api() {
    let emit =
        internal_complete_matches(&["code".to_string(), "emit".to_string(), "l".to_string()]);
    let work = internal_complete_matches(&["work".to_string(), "l".to_string()]);

    assert!(emit.contains(&"lowered".to_string()));
    assert!(work.contains(&"list".to_string()));
}

#[test]
fn completion_commands_dispatch_through_public_frontend_entrypoints() {
    let (_, completion) = run_command_from_args(["fol", "tool", "completion", "bash"])
        .expect("completion command should run");
    let (_, complete) = run_command_from_args(["fol", "_complete", "code", "emit", "lo"])
        .expect("_complete should run");

    assert_eq!(completion.command, "completion");
    assert!(completion.summary.contains("bash"));
    assert_eq!(complete.command, "_complete");
    assert!(complete.summary.contains("lowered"));
}

#[test]
fn tool_completion_prints_a_real_script_for_every_supported_shell() {
    for shell in ["bash", "zsh", "fish"] {
        let (output, result) = run_command_from_args(["fol", "tool", "completion", shell])
            .expect("completion command should run");
        let rendered = output
            .render_command_summary(&result)
            .expect("completion output should render");

        assert!(
            rendered.lines().count() > 5,
            "`tool completion {shell}` printed no script: {rendered:?}"
        );
        assert!(
            !rendered.contains("Done:"),
            "`tool completion {shell}` wrapped the script in a status envelope: {rendered}"
        );
        for subcommand in ["work", "pack", "code", "tool", "emit", "explain", "clean"] {
            assert!(
                rendered.contains(subcommand),
                "`tool completion {shell}` never mentions '{subcommand}': {rendered}"
            );
        }
    }
}

#[test]
fn tool_completion_json_envelope_carries_the_script() {
    let (output, result) =
        run_command_from_args(["fol", "--output", "json", "tool", "completion", "zsh"])
            .expect("completion command should run");
    let rendered = output
        .render_command_summary(&result)
        .expect("completion output should render");

    assert!(rendered.contains("\"payload\""), "rendered: {rendered}");
    assert!(rendered.contains("#compdef fol"), "rendered: {rendered}");
}

#[test]
fn phase7_completions_include_self_aliases_and_strip_leading_overrides() {
    let top = internal_complete_matches(&["s".to_string()]);
    assert!(top.contains(&"self".to_string()));
    let self_subs = internal_complete_matches(&["self".to_string(), "".to_string()]);
    for sub in [
        "install", "link", "default", "list", "remove", "which", "update",
    ] {
        assert!(
            self_subs.contains(&sub.to_string()),
            "missing self sub {sub}"
        );
    }
    let editors = internal_complete_matches(&[
        "+dev".to_string(),
        "--output".to_string(),
        "json".to_string(),
        "tool".to_string(),
        "editor-setup".to_string(),
        "".to_string(),
    ]);
    for name in ["nvim", "neovim", "helix", "hx", "zed", "vscode", "code"] {
        assert!(editors.contains(&name.to_string()), "missing {name}");
    }
    let shells =
        internal_complete_matches(&["tool".to_string(), "completion".to_string(), "".to_string()]);
    for sh in ["bash", "zsh", "fish"] {
        assert!(shells.contains(&sh.to_string()), "missing shell {sh}");
    }
}

struct Shell {
    name: &'static str,
    program: std::path::PathBuf,
    script: std::path::PathBuf,
    home: fol_testkit::TempFixture,
}

/// The first program of this name that can complete. Some builds of bash that
/// only run scripts have no `compgen`.
fn installed(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    let probe = if name == "bash" { "type compgen" } else { ":" };
    std::env::split_paths(&path)
        .map(|directory| directory.join(name))
        .find(|program| {
            std::process::Command::new(program)
                .args(["-c", probe])
                .output()
                .is_ok_and(|output| output.status.success())
        })
}

fn installed_shells() -> Vec<Shell> {
    let mut shells = Vec::new();
    for (name, script) in [
        ("bash", generate_bash_completion_script().unwrap()),
        ("zsh", generate_zsh_completion_script().unwrap()),
        ("fish", generate_fish_completion_script().unwrap()),
    ] {
        let Some(program) = installed(name) else {
            continue;
        };
        let home = fol_testkit::TempFixture::new(&format!("completion_{name}"));
        std::fs::create_dir_all(home.path().join("sub dir")).unwrap();
        std::fs::write(home.path().join("a file.fol"), "").unwrap();
        let path = home.path().join("script");
        std::fs::write(&path, script).unwrap();
        shells.push(Shell {
            name,
            program,
            script: path,
            home,
        });
    }
    shells
}

impl Shell {
    /// What the shell offers for the last word of a command line.
    fn complete(&self, line: &[&str]) -> Vec<String> {
        let script = self.script.display();
        let quoted = line
            .iter()
            .map(|word| format!("'{word}'"))
            .collect::<Vec<_>>()
            .join(" ");
        let last = line.len() - 1;
        let program = match self.name {
            "bash" => format!(
                "source '{script}'; COMP_WORDS=({quoted}); COMP_CWORD={last}; _fol; \
                 printf '%s\\n' \"${{COMPREPLY[@]}}\""
            ),
            "zsh" => format!(
                "compdef() {{ :; }}; compset() {{ :; }}\n\
                 compadd() {{ shift; print -l -- \"$@\"; }}\n\
                 _files() {{ print -l -- \"$1\" *(N); }}\n\
                 _describe() {{ print -l -- ${{(P)2}}; }}\n\
                 source '{script}'; words=({quoted}); CURRENT={}; _fol",
                last + 1
            ),
            _ => format!("source '{script}'; complete -C '{}'", line.join(" ")),
        };
        let output = std::process::Command::new(&self.program)
            .args(match self.name {
                "bash" => &["--norc", "--noprofile"][..],
                "zsh" => &["-f"],
                _ => &["--no-config"],
            })
            .args(["-c", &program])
            .current_dir(self.home.path())
            .env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path())
            .env("XDG_DATA_HOME", self.home.path())
            .env("TERM", "dumb")
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(errors.is_empty(), "{} {line:?}: {errors}", self.name);
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| line.split('\t').next().unwrap_or("").to_string())
            .filter(|line| !line.is_empty())
            .collect()
    }

    fn assert_offers(&self, line: &[&str], wanted: &[&str], unwanted: &[&str]) {
        let offered = self.complete(line);
        let has = |word: &str| {
            offered
                .iter()
                .any(|offer| offer == word || offer.starts_with(&format!("{word}:")))
        };
        for word in wanted {
            assert!(
                has(word),
                "{} {line:?}: no {word} in {offered:?}",
                self.name
            );
        }
        for word in unwanted {
            assert!(!has(word), "{} {line:?}: {word} in {offered:?}", self.name);
        }
    }
}

#[test]
fn shells_offer_the_commands_and_flags_of_the_command_line() {
    for shell in installed_shells() {
        shell.assert_offers(
            &["fol", ""],
            &["work", "tool", "self"],
            &["format", "--json"],
        );
        for before in [
            &["fol", "tool"][..],
            &["fol", "t"],
            &["fol", "+0.9.3", "tool"],
            &["fol", "--output", "json", "--release", "tool"],
        ] {
            let mut line = before.to_vec();
            line.push("");
            shell.assert_offers(&line, &["format", "editor-setup"], &["work", "build"]);
        }
        shell.assert_offers(
            &["fol", "tool", "format", "--"],
            &["--check", "--diff", "--stdin", "--json", "--help"],
            &["--release", "--locked", "--apply"],
        );
        shell.assert_offers(
            &["folc", "code", "b", "--"],
            &["--locked", "--sanitize", "--keep-build-dir", "--release"],
            &["--check", "--stdin", "--proof-only"],
        );
        shell.assert_offers(
            &["fol", "tool", "asm", "assemble", "-"],
            &["--out", "-o", "--target"],
            &["--routine", "--check"],
        );
        shell.assert_offers(
            &["fol", "--"],
            &["--version", "--dump-lowered"],
            &["--check"],
        );
        shell.assert_offers(
            &["fol", "tool", "abi", ""],
            &["inspect", "check", "package"],
            &["disasm"],
        );
    }
}

#[test]
fn shells_offer_the_values_of_a_flag_and_the_files_of_an_operand() {
    for shell in installed_shells() {
        shell.assert_offers(
            &["fol", "tool", "format", "--output", ""],
            &["human", "plain", "json"],
            &["a file.fol", "--check"],
        );
        shell.assert_offers(
            &["fol", "code", "build", "--profile", "re"],
            &["release"],
            &["json"],
        );
        shell.assert_offers(
            &["fol", "tool", "completion", ""],
            &["bash", "zsh", "fish"],
            &["a file.fol"],
        );
        assert_eq!(
            shell.complete(&["fol", "code", "build", "--target", ""]),
            Vec::<String>::new(),
            "{} offers something for free text",
            shell.name
        );
        let files = shell.complete(&["fol", "tool", "format", "--check", "a"]);
        let files = files
            .iter()
            .any(|file| file.replace('\\', "") == "a file.fol");
        assert!(files, "{} offers no files", shell.name);
    }
}

#[test]
fn bash_and_fish_complete_a_value_behind_an_equals_sign() {
    for shell in installed_shells() {
        match shell.name {
            "bash" => {
                shell.assert_offers(
                    &["fol", "tool", "--output", "=", "js"],
                    &["json"],
                    &["plain"],
                );
                shell.assert_offers(&["fol", "tool", "--output", "="], &["json", "plain"], &[]);
                shell.assert_offers(&["fol", "tool", "--output=js"], &["--output=json"], &[]);
            }
            "fish" => {
                shell.assert_offers(&["fol", "tool", "--output=js"], &["--output=json"], &[]);
            }
            _ => {}
        }
    }
}
