//! `folc tool asm verify` as people run it.

#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use fol_testkit::{strip_ansi, TempFixture};
use std::path::{Path, PathBuf};
use std::process::Command;

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "demo", version = "0.1.0" });
    build.add_dep({ alias = "kernels", source = "loc", target = "deps/kernels" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "demo", root = "src/main.fol", fol_model = "memo" });
    graph.install(app);
    return;
};
"#;

const MAIN: &str = r#"use kernels: pkg = {"kernels"};

var[] step: int = 5;

asm[] twice(x: int): int = {
    x86_64 = { lea rax, [$x + $x]; ret; };
    aarch64 = { add $ret, $x, $x; ret; };
    fallback = { return x + x; };
};

asm[] advance(x: int): int = {
    x86_64 = { lea rax, [$x + 5]; ret; };
    aarch64 = { add $ret, $x, #5; ret; };
    fallback = { return x + step; };
};

asm[] elsewhere(x: int): int = {
    riscv64 = { mv $ret, $x; ret; };
    fallback = { return x; };
};

fun[] first(T)(x: T, y: T): T = {
    return x;
};

fun[] main(): int = {
    return twice(kernels::shift(first(1, 2)));
};
"#;

const DEP_BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "kernels", version = "0.1.0" });
    var graph = build.graph();
    var root = graph.add_module({ name = "root_mod", root = "src/root.fol" });
    build.export_module({ name = "root", module = root });
    return;
};
"#;

const KERNELS: &str = r#"fun[] offset(): int = {
    return 3;
};

asm[exp] shift(x: int): int = {
    x86_64 = { lea rax, [$x + 3]; ret; };
    aarch64 = { add $ret, $x, #3; ret; };
    fallback = { return x + offset(); };
};
"#;

/// A package with assembly routines, some of them in one that it imports.
fn package(kernels: &str) -> TempFixture {
    let fixture = TempFixture::new("fol_asm_verify_cli");
    for (path, text) in [
        ("build.fol", BUILD),
        ("src/main.fol", MAIN),
        ("deps/kernels/build.fol", DEP_BUILD),
        ("deps/kernels/src/root.fol", kernels),
    ] {
        let path = fixture.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    fixture
}

fn verify(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command.current_dir(directory).args([
        "tool",
        "asm",
        "verify",
        "--samples",
        "64",
        "--seed",
        "42",
    ]);
    command
}

fn run(command: &mut Command) -> (bool, String) {
    let output = command.output().expect("folc should run");
    let text = [output.stdout, output.stderr].concat();
    let text = strip_ansi(&String::from_utf8_lossy(&text));
    (output.status.success(), text)
}

#[test]
fn a_package_and_its_imports_are_verified_without_rust() {
    let fixture = package(KERNELS);
    let tools = fixture.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    for tool in ["rustc", "cargo"] {
        use std::os::unix::fs::PermissionsExt;
        let path = tools.join(tool);
        std::fs::write(&path, "#!/bin/sh\necho used > \"$0.used\"\nexit 1\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path: Vec<PathBuf> = std::iter::once(tools.clone())
        .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))
        .collect();

    let mut command = verify(fixture.path());
    command
        .env("PATH", std::env::join_paths(path).unwrap())
        .env("RUSTC", tools.join("rustc"))
        .env("CARGO", tools.join("cargo"));
    let (ok, text) = run(&mut command);
    assert!(ok, "{text}");
    for line in [
        "PASS twice: 43 sample(s) matched (21 out-of-domain skipped)",
        "PASS advance: 62 sample(s) matched (2 out-of-domain skipped)",
        "PASS shift: 62 sample(s) matched (2 out-of-domain skipped)",
        "SKIP elsewhere: no native asm arm for host arch ",
    ] {
        assert!(text.contains(line), "'{line}' is missing:\n{text}");
    }
    assert!(!tools.join("rustc.used").exists());
    assert!(!tools.join("cargo.used").exists());
}

#[test]
fn a_mismatch_in_an_imported_package_fails() {
    let wrong = KERNELS.replace("return 3", "return 4");
    let fixture = package(&wrong);
    let (ok, text) = run(&mut verify(fixture.path()));
    assert!(!ok, "{text}");
    let line = "FAIL shift at sample #0 (p0=0): asm=3 != fallback=4";
    assert!(text.contains(line), "{text}");

    let (ok, text) = run(verify(fixture.path()).args(["--routine", "twice"]));
    assert!(ok, "{text}");
    assert!(!text.contains("shift"), "{text}");
}

#[test]
fn a_single_file_is_verified() {
    let fixture = package(KERNELS);
    let file = fixture.path().join("deps/kernels/src/root.fol");
    let source = format!("{KERNELS}\nfun[] main(): int = {{ return 0; }};\n");
    std::fs::write(&file, source).unwrap();
    let (ok, text) = run(verify(fixture.path()).args([file.to_str().unwrap(), "--json"]));
    assert!(ok, "{text}");
    for part in [
        r#""routine": "shift""#,
        r#""status": "pass""#,
        r#""tested": 62"#,
        r#""skipped": 2"#,
        r#""seed": 42"#,
        r#""samples": 64"#,
    ] {
        assert!(text.contains(part), "'{part}' is missing:\n{text}");
    }
}

#[test]
fn a_missing_c_compiler_is_named() {
    let fixture = package(KERNELS);
    let variable = format!("CC_{}_unknown_linux_gnu", std::env::consts::ARCH);
    let mut command = verify(fixture.path());
    command
        .env_remove(&variable)
        .env("CC", fixture.path().join("no-such-cc"));
    let (ok, text) = run(&mut command);
    assert!(!ok, "{text}");
    assert!(text.contains("no C compiler for"), "{text}");
    assert!(text.contains("no-such-cc"), "{text}");
    assert!(text.contains(&variable), "{text}");
}
