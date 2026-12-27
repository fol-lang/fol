//! The command line, build files, caches, links and asm errors as a user meets
//! them: each test drives `folc` in a package of its own.

use std::path::Path;
use std::process::{Command, Output};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "demo", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "demo", root = "src/main.fol", fol_model = "memo" });
    graph.install(app);
    graph.add_run(app);
    return;
};
"#;
const MAIN: &str = "use std: pkg = {\"std\"};\npro[] main(): int = {\n    std::io::echo_str(\"hi\");\n    return 0;\n};\n";

struct Ran {
    code: Option<i32>,
    text: String,
}

impl Ran {
    fn new(output: Output) -> Self {
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        Self {
            code: output.status.code(),
            text,
        }
    }

    /// Asserts a refusal that says each of the given things.
    fn refuses(&self, needles: &[&str]) {
        assert_eq!(self.code, Some(1), "{}", self.text);
        for needle in needles {
            assert!(
                self.text.contains(needle),
                "no '{needle}' in:\n{}",
                self.text
            );
        }
    }

    fn succeeds(&self) {
        assert_eq!(self.code, Some(0), "{}", self.text);
    }
}

fn folc(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command
        .current_dir(directory)
        .env("NO_COLOR", "1")
        .env_remove("FOL_STD_ROOT");
    command
}

fn run(directory: &Path, args: &[&str]) -> Ran {
    Ran::new(folc(directory).args(args).output().unwrap())
}

fn package(build: &str, main: &str) -> fol_testkit::TempFixture {
    let root = fol_testkit::TempFixture::new("fol_frontend_hardening");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("build.fol"), build).unwrap();
    std::fs::write(root.join("src/main.fol"), main).unwrap();
    root
}

fn build_of(build: &str, main: &str) -> Ran {
    run(&package(build, main), &["code", "build"])
}

#[test]
fn output_to_a_file_or_pipe_has_no_colors() {
    let broken = MAIN.replace("return 0", "return missing");
    for (main, code) in [(MAIN, 0), (broken.as_str(), 1)] {
        let root = package(BUILD, main);
        let coloured = |forced: bool| {
            let mut command = folc(&root);
            command
                .args(["code", "build"])
                .env_remove("NO_COLOR")
                .env_remove("FORCE_COLOR")
                .env_remove("CLICOLOR_FORCE");
            if forced {
                command.env("CLICOLOR_FORCE", "1");
            }
            let ran = Ran::new(command.output().unwrap());
            assert_eq!(ran.code, Some(code), "{}", ran.text);
            ran.text.contains('\u{1b}')
        };
        assert!(!coloured(false));
        assert!(coloured(true));
    }
}

#[test]
fn misspelt_words_get_the_nearest_one_and_the_right_help() {
    let root = package(BUILD, MAIN);
    for (args, near, help) in [
        (
            &["code", "build", "--releaes"][..],
            "did you mean `--release`?",
            "`fol code build --help`",
        ),
        (
            &["code", "biuld"],
            "did you mean `build`?",
            "`fol code --help`",
        ),
        (
            &["tool", "formt"],
            "did you mean `format`?",
            "`fol tool --help`",
        ),
        (
            &["pack", "fetch", "--ofline"],
            "did you mean `--offline`?",
            "`fol pack fetch --help`",
        ),
        (&["build"], "did you mean `fol code build`?", ""),
        (&["bogus"], "run `fol --help` to see the commands", ""),
    ] {
        run(&root, args).refuses(&[near, help]);
    }
}

#[test]
fn command_help_lists_the_options_a_command_takes() {
    let root = package(BUILD, MAIN);
    for (command, flags) in [
        (
            &["code", "build"][..],
            &[
                "--release",
                "--std-root",
                "--target",
                "--keep-build-dir",
                "-D",
            ][..],
        ),
        (&["code", "test"], &["--fuzz", "--proof-only", "--path"]),
        (&["code", "check"], &["--locked", "--frozen-abi"]),
        (&["code", "emit", "lowered"], &["--std-root", "--output"]),
        (&["pack", "fetch"], &["--locked", "--offline", "--refresh"]),
        (&["work", "init"], &["--workspace", "--bin", "--lib"]),
    ] {
        let help = run(&root, &[command, &["--help"]].concat());
        help.succeeds();
        for flag in flags {
            assert!(help.text.contains(flag), "no {flag} in:\n{}", help.text);
        }
    }
    let check = run(&root, &["code", "check", "--help"]);
    assert!(!check.text.contains("--keep-build-dir"), "{}", check.text);
}

#[test]
fn scaffolding_never_replaces_a_file() {
    let root = package(BUILD, MAIN);
    run(&root, &["work", "init"]).refuses(&["src/main.fol' already exists; nothing was written"]);
    assert_eq!(
        std::fs::read_to_string(root.join("src/main.fol")).unwrap(),
        MAIN
    );
    assert_eq!(
        std::fs::read_to_string(root.join("build.fol")).unwrap(),
        BUILD
    );

    run(&root, &["work", "init", "--lib"]).refuses(&["build.fol' already exists"]);
    assert!(!root.join("src/lib.fol").exists(), "all files or none");

    std::fs::write(root.join("fol.work.yaml"), "members: [app]\n").unwrap();
    run(&root, &["work", "init", "--workspace"]).refuses(&["fol.work.yaml' already exists"]);

    for name in ["", ".", "..", "../other", "a/b", "/tmp"] {
        run(&root, &["work", "new", name]).refuses(&["is not a project name"]);
    }
}

#[test]
fn a_missing_standard_library_directory_is_an_error() {
    let root = package(BUILD, MAIN);
    let wanted = "standard library directory '/no/such/std' does not exist";
    run(&root, &["code", "build", "--std-root", "/no/such/std"]).refuses(&[wanted]);
    run(&root, &["--std-root", "/no/such/std", "src/main.fol"]).refuses(&[wanted]);
    let output = folc(&root)
        .args(["code", "check"])
        .env("FOL_STD_ROOT", "/no/such/std")
        .output()
        .unwrap();
    Ran::new(output).refuses(&[wanted, "`FOL_STD_ROOT`"]);

    let empty = root.join("empty");
    std::fs::create_dir(&empty).unwrap();
    for option in [
        ["code", "build", "--std-root", "empty"],
        ["code", "check", "--std-root", "src"],
    ] {
        run(&root, &option).refuses(&[option[3], "holds no standard library"]);
    }

    std::fs::write(
        root.join("fol.work.yaml"),
        "members:\n  - .\nstd_root: empty\n",
    )
    .unwrap();
    run(&root, &["code", "build"]).refuses(&["empty", "holds no standard library"]);
}

#[test]
fn a_chosen_standard_library_is_the_one_that_is_used() {
    let main = "use std: pkg = {\"std\"};\nfun[] main(): int = { return std::marker::value(); };\n";
    let root = package(BUILD, main);
    let library = |name: &str, value: u8| {
        let package = root.join(name).join("std");
        std::fs::create_dir_all(package.join("marker")).unwrap();
        let build = "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"std\", version = \"0.1.0\" });\n};\n";
        std::fs::write(package.join("build.fol"), build).unwrap();
        std::fs::write(
            package.join("marker/lib.fol"),
            format!("fun[exp] value(): int = {{ return {value}; }};\n"),
        )
        .unwrap();
    };
    library("one", 11);
    library("two", 12);
    for (chosen, value) in [("one", 11), ("one/std", 11), ("two", 12), ("one", 11)] {
        let ran = run(&root, &["code", "run", "--std-root", chosen]);
        assert_eq!(ran.code, Some(value), "{chosen}: {}", ran.text);
    }
}

#[test]
fn a_local_package_and_the_standard_library_are_found_together() {
    let build = BUILD.replace(
        "    var graph",
        "    build.add_dep({ alias = \"part\", source = \"loc\", target = \"part\" });\n    var graph",
    );
    let main = "use std: pkg = {\"std\"};\nuse part: pkg = {\"part\"};\npro[] main(): int = {\n    std::io::echo_int(part::value());\n    return 0;\n};\n";
    let root = package(&build, main);
    std::fs::create_dir_all(root.join("part")).unwrap();
    std::fs::write(
        root.join("part/build.fol"),
        "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"part\", version = \"0.1.0\" });\n};\n",
    )
    .unwrap();
    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/library");
    for (value, args) in [
        (3, &["code", "run"][..]),
        (4, &["code", "run", "--std-root", library.to_str().unwrap()]),
        (5, &["code", "run"]),
    ] {
        std::fs::write(
            root.join("part/lib.fol"),
            format!("fun[exp] value(): int = {{ return {value}; }};\n"),
        )
        .unwrap();
        let ran = run(&root, args);
        ran.succeeds();
        assert!(ran.text.contains(&value.to_string()), "{}", ran.text);
    }
}

#[test]
fn an_undeclared_standard_library_is_reported_once_at_its_import() {
    let build = BUILD
        .lines()
        .filter(|line| !line.contains("add_dep"))
        .collect::<Vec<_>>()
        .join("\n");
    let ran = build_of(&build, MAIN);
    ran.refuses(&[
        "'std' requires hosted std support, which the build file does not declare",
        "declare build.add_dep(",
        "src/main.fol:1:",
    ]);
    assert_eq!(ran.text.matches("T1002").count(), 2, "{}", ran.text);
}

#[test]
fn the_formatter_leaves_other_files_alone() {
    let root = package(BUILD, MAIN);
    let text = "a   note ;\n";
    std::fs::write(root.join("README.md"), text).unwrap();
    run(&root, &["tool", "format", "README.md"]).refuses(&["is not a `.fol` or `.asm` source"]);
    assert_eq!(
        std::fs::read_to_string(root.join("README.md")).unwrap(),
        text
    );
}

#[test]
fn build_file_errors_name_their_place() {
    let with = |line: &str| BUILD.replace("    graph.install(app);", line);
    for (build, needles) in [
        (
            with("    graph.instal(app);"),
            &["unsupported build API call", "build.fol:7:"][..],
        ),
        (
            with("    var app2 = graph.add_exe({ name = \"demo\", root = \"src/main.fol\" });"),
            &["executable 'demo' is declared twice", "build.fol:7:"],
        ),
        (
            with("    var other == build.graph();"),
            &["Expected ';'", "build.fol:7:"],
        ),
        (
            with(
                "    var lib = graph.add_static_lib({ name = \"a b\", root = \"src/main.fol\" });",
            ),
            &["build.fol:7:"],
        ),
        (
            BUILD.replace("src/main.fol", "src/nope.fol"),
            &["artifact 'demo' declares root 'src/nope.fol'"],
        ),
    ] {
        build_of(&build, MAIN).refuses(needles);
    }
}

#[test]
fn an_error_in_a_build_helper_names_the_line_of_the_helper() {
    let build = "fun[] pick(name: str): str = {\n    loop(true) { };\n    return name;\n};\n"
        .to_string()
        + &BUILD.replace("    graph.install(app);", "    var x = pick(\"a\");");
    build_of(&build, MAIN).refuses(&["build.fol:2:"]);
}

#[test]
fn a_build_file_without_artifacts_says_so() {
    let build = "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"demo\", version = \"0.1.0\" });\n};\n";
    build_of(build, MAIN).refuses(&["declares nothing to build", "graph.add_exe("]);
    build_of(BUILD, "fun[] helper(): int = { return 1; };\n").refuses(&[
        "does not expose a runnable entry",
        "declare `fun[] main(): int",
    ]);
}

/// The failing and the fixed example of an explanation, as source text.
fn examples(root: &Path, code: &str) -> (String, String) {
    let explained = run(root, &["code", "explain", code]);
    explained.succeeds();
    let (_, rest) = explained.text.split_once("Failing:").unwrap();
    let (failing, rest) = rest.split_once("Fixed:").unwrap();
    let fixed = rest
        .split_once("How to fix:")
        .map_or(rest, |(fixed, _)| fixed);
    (failing.trim().to_string(), fixed.trim().to_string())
}

/// Asserts that the source examples of `code` do what they claim.
fn check_example(root: &Path, code: &str) {
    let check = |source: &str| {
        let mut source = source.to_string();
        if !source.contains(" main(") {
            source.push_str("\nfun[] main(): int = { return 0; };\n");
        }
        run(&package(BUILD, &source), &["code", "check"])
    };
    let (failing, fixed) = examples(root, code);
    check(&failing).refuses(&[&format!("   {code}\n")]);
    let ran = check(&fixed);
    assert_eq!(ran.code, Some(0), "{code}: {fixed}\n{}", ran.text);
}

#[test]
fn explanations_show_programs_that_fail_and_programs_that_work() {
    let root = package(BUILD, MAIN);
    for code in [
        "L1001", "O1001", "O2001", "O2002", "O2003", "O2004", "O2005", "P1001", "P1002", "P1004",
        "R1001", "R1002", "R1003", "R1004", "T1001", "T1002", "T1003",
    ] {
        check_example(&root, code);
    }
}

#[test]
fn explanations_show_build_files_that_fail_and_ones_that_work() {
    let root = package(BUILD, MAIN);
    for code in ["K1001", "K1101", "K1102", "F2001", "F2002", "F2003"] {
        let (failing, fixed) = examples(&root, code);
        let build = |example: &str| {
            let old = if code == "K1001" {
                "build.meta({ name = \"demo\", version = \"0.1.0\" });"
            } else {
                "graph.install(app);"
            };
            build_of(&BUILD.replace(old, example), MAIN)
        };
        build(&failing).refuses(&[&format!("   {code}\n")]);
        let ran = build(&fixed);
        assert_eq!(ran.code, Some(0), "{code}: {fixed}\n{}", ran.text);
    }
}

#[test]
fn a_c_import_error_names_the_routine() {
    let import = r#"app.add_c_import({
        alias = "prov",
        header = graph.file_from_root("prov.h"),
        provider = graph.file_from_root("libprov.a"),
        provider_kind = "static",
        routines = { prov_tripel = { error = "infallible" } },
    });
    graph.install(app);"#;
    let root = package(&BUILD.replace("graph.install(app);", import), MAIN);
    std::fs::write(root.join("prov.h"), "int prov_triple(int v);\n").unwrap();
    std::fs::write(root.join("libprov.a"), "!<arch>\n").unwrap();
    let ran = run(&root, &["tool", "bind", "c", "--alias", "prov"]);
    if !ran.text.contains("could not certify the C toolchain") {
        ran.refuses(&["declares none of the routines the import selects: 'prov_tripel'"]);
    }
}

#[test]
fn unsupported_targets_list_the_supported_ones() {
    let root = package(BUILD, MAIN);
    for target in ["mips", "x86_64-pc-windows-msvc"] {
        run(&root, &["code", "build", "--target", target]).refuses(&[
            target,
            "programs c",
            "built for",
            "x86_64-unknown-linux-gnu",
        ]);
    }
}

#[cfg(target_os = "linux")]
mod linking {
    use super::*;

    fn runtime_archives(directory: &Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                runtime_archives(&path, found);
            } else if path.ends_with("libfol_runtime.a") {
                found.push(path);
            }
        }
    }

    #[test]
    fn a_damaged_runtime_cache_is_built_again() {
        let root = package(BUILD, MAIN);
        let cache = root.join("cache");
        let build = || {
            let output = folc(&root)
                .args(["code", "run"])
                .env("FOL_CACHE_DIR", &cache)
                .output()
                .unwrap();
            let ran = Ran::new(output);
            ran.succeeds();
            assert!(ran.text.contains("hi"), "{}", ran.text);
        };
        build();
        let mut archives = Vec::new();
        runtime_archives(&cache, &mut archives);
        let [archive] = archives.as_slice() else {
            panic!("one archive expected: {archives:?}");
        };
        let good = std::fs::read(archive).unwrap();
        let half = good[..good.len() / 2].to_vec();
        for damaged in [
            half,
            Vec::new(),
            vec![0; good.len()],
            b"not an archive".to_vec(),
        ] {
            std::fs::write(archive, damaged).unwrap();
            build();
            assert!(
                std::fs::read(archive).unwrap() == good,
                "the archive is whole again"
            );
        }
    }

    #[test]
    fn builds_of_one_package_wait_for_each_other() {
        let root = package(BUILD, MAIN);
        let builds = (0..12)
            .map(|_| {
                folc(&root)
                    .args(["code", "build"])
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        for build in builds {
            Ran::new(build.wait_with_output().unwrap()).succeeds();
        }
        let program = Command::new(root.join(".fol/install/bin/demo"))
            .output()
            .unwrap();
        assert_eq!(program.stdout, b"hi\n");
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", target_env = "gnu"))]
    fn a_program_is_built_without_outside_tools() {
        let root = package(BUILD, MAIN);
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        for arguments in [&["code", "build"][..], &["code", "build", "--release"]] {
            let output = folc(&root)
                .args(arguments)
                .env("PATH", &empty)
                .env("CC", "/no/such/cc")
                .env("AR", "/no/such/ar")
                .env("FOL_CACHE_DIR", root.join("cache"))
                .env_remove("CC_x86_64_unknown_linux_gnu")
                .env_remove("AR_x86_64_unknown_linux_gnu")
                .output()
                .unwrap();
            Ran::new(output).succeeds();
            let program = Command::new(root.join(".fol/install/bin/demo"))
                .output()
                .unwrap();
            assert_eq!(program.stdout, b"hi\n");
            assert_eq!(program.status.code(), Some(0));
        }
    }

    #[test]
    fn a_link_that_cannot_run_says_why() {
        let root = package(BUILD, MAIN);
        let variable = format!("CC_{}_unknown_linux_gnu", std::env::consts::ARCH);
        for (compiler, needles) in [
            (
                "/no/such/cc",
                &["'/no/such/cc' did not start", "set CC to one"][..],
            ),
            ("false", &["linking with 'false' failed: exit status: 1"]),
        ] {
            let output = folc(&root)
                .args(["code", "build"])
                .env(&variable, compiler)
                .output()
                .unwrap();
            let ran = Ran::new(output);
            ran.refuses(needles);
            for internal in ["BackendBuildFailure", "action 'compile"] {
                assert!(!ran.text.contains(internal), "{}", ran.text);
            }
            assert!(!root.join(".fol/install/bin/demo").exists());
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod asm {
    use super::*;

    fn asm_program(body: &str) -> String {
        format!(
            "asm[x86_64] f(x: int[64]): int[64] = {{{body}}};\nfun[] main(): int = {{ return f(1); }};\n"
        )
    }

    #[test]
    fn asm_bodies_that_cannot_mean_what_they_say_are_refused() {
        for (body, needles) in [
            (" ", &["has no instructions", "M2010", "main.fol:1:"][..]),
            (
                "\n.a: mov rax, 1;\n.a: ret;\n",
                &["label '.a' is defined twice", "main.fol:3:"],
            ),
            (
                "\n mov rax, 0;\n mov al, 99999;\n ret;\n",
                &["cannot hold 99999 in its 8-bit destination", "main.fol:3:"],
            ),
            (
                "\n mov rax 1;\n ret;\n",
                &["unexpected token in assembly body: `1`", "main.fol:2:"],
            ),
        ] {
            build_of(BUILD, &asm_program(body)).refuses(needles);
        }
        build_of(
            BUILD,
            &asm_program(" mov eax, 4294967295; mov cl, -128; mov cl, 255; ret; "),
        )
        .succeeds();
    }

    #[test]
    fn a_missing_processor_arm_names_the_routine_and_its_file() {
        let source = asm_program(" ret; ").replace("asm[x86_64]", "asm[aarch64]");
        build_of(BUILD, &source).refuses(&[
            "asm routine 'f' has no baseline x86_64 arm",
            "add `x86_64 = { ... }` or `fallback = { ... }`",
            "main.fol:1",
        ]);
    }

    #[test]
    fn asm_tool_errors_name_the_file() {
        let root = package(BUILD, MAIN);
        run(&root, &["tool", "asm", "check", "src/main.fol"]).refuses(&[
            "unexpected top-level token `use`",
            "M1003",
            "main.fol:1:1",
        ]);
        run(&root, &["tool", "asm", "inspect", "src/main.fol"]).refuses(&["src/main.fol'"]);
    }

    #[test]
    fn asm_explanations_show_code_that_fails_and_code_that_works() {
        let root = package(BUILD, MAIN);
        for code in [
            "M1001", "M1002", "M1003", "M1005", "M1006", "M1007", "M1008", "M1009", "M1010",
            "M1011", "M1012", "M1013", "M1014", "M1015", "M2001", "M2003", "M2004", "M2005",
            "M2006", "M2007", "M2008", "M2010",
        ] {
            check_example(&root, code);
        }
    }
}
