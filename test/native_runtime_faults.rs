//! Faults of FOL programs: the message, the exit status and the output printed
//! before, in debug and release builds.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "faults", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "faults", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

fn build(fixture: &TempFixture, source: &str, arguments: &[&str]) -> PathBuf {
    let package = fixture.path().join("faults");
    std::fs::create_dir_all(package.join("src")).expect("package");
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
    std::fs::write(package.join("src/main.fol"), source).expect("program");
    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/library");
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .args(arguments)
        .arg("--std-root")
        .arg(library)
        .current_dir(&package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", fixture.path().join("cache"))
        .output()
        .expect("run folc");
    let errors = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "{errors}\n{source}");
    package.join(".fol/install/bin/faults")
}

fn run(source: &str, arguments: &[&str]) -> Output {
    let fixture = TempFixture::new("native_runtime_faults");
    let program = build(&fixture, source, arguments);
    Command::new(program).output().expect("run the program")
}

/// Runs both builds, which have to print the texts and end with status 101. The
/// message names the line that `@` marks in the source.
fn faults(source: &str, printed: &str, message: &str) {
    let line = source.split('@').next().expect("text").lines().count();
    let message = format!("fol runtime fault: {message}\n  at src/main.fol:{line}\n");
    let source = &source.replace('@', "");
    for arguments in [&[][..], &["--release"]] {
        let output = run(source, arguments);
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        assert_eq!(text(&output.stderr), message, "{arguments:?}\n{source}");
        assert_eq!(text(&output.stdout), printed, "{arguments:?}\n{source}");
        assert_eq!(output.status.code(), Some(101), "{arguments:?}\n{source}");
    }
}

const OVERFLOW: &str = "stack overflow";

const DEEP: &str = r#"
fun[] deep(n: int): int = {
    if (n == 0) { return 0; };
    return 1 + @deep(n - 1) * 3 % 7;
};
"#;

#[test]
fn a_stack_overflow_is_reported() {
    let main = r#"
pro[] main(): int = {
    .echo("line");
    .write("part");
    return deep(1000000000);
};
"#;
    faults(&format!("{DEEP}{main}"), "line\npart", OVERFLOW);
}

#[test]
fn a_stack_overflow_inside_the_runtime_is_reported() {
    let source = r#"
fun[] deep(n: int, text: str): int = {
    return 1 + deep(n + 1, @"x" + .int_to_str(n)) % 7;
};
pro[] main(): int = {
    .write("part");
    return deep(1, "");
};
"#;
    faults(source, "part", OVERFLOW);
}

#[test]
fn a_stack_overflow_in_a_task_is_reported() {
    let awaited = r#"
pro[] main(): int = {
    .write("part");
    var task: evt[int] = deep(1000000000) | async;
    return task | await;
};
"#;
    faults(&format!("{DEEP}{awaited}"), "part", OVERFLOW);
    let spawned = r#"
pro[] work(): non = { .echo(deep(1000000000)); };
pro[] main(): int = {
    .write("part");
    [>]work();
    return 0;
};
"#;
    faults(&format!("{DEEP}{spawned}"), "part", OVERFLOW);
}

#[test]
fn a_task_has_two_megabytes_of_stack() {
    let main = r#"
pro[] main(): int = {
    var task: evt[int] = deep(30000) | async;
    .echo(task | await);
    return 0;
};
"#;
    let source = format!("{DEEP}{main}").replace('@', "");
    for arguments in [&[][..], &["--release"]] {
        let output = run(&source, arguments);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
    }
}

#[test]
fn a_fault_names_its_line() {
    let cases = [
        (
            r#"
pro[] main(): int = {
    var count: int = 64;
    .write("part");
    return @.shl(1, count);
};
"#,
            "shift out of range: the count is 64",
        ),
        (
            r#"
pro[] main(): int = {
    var value: int = 0 - 1;
    .write("part");
    return @.chr_to_int(.int_to_chr(value));
};
"#,
            "invalid Unicode code point: -1",
        ),
        (
            r#"
pro[] main(): int = {
    var items: vec[int] = {1, 2, 3};
    var place: int = 3;
    .write("part");
    return @items[place];
};
"#,
            "index out of bounds: the len is 3 but the index is 3",
        ),
        (
            r#"
pro[] main(): int = {
    var items: vec[int] = {1, 2, 3};
    var place: int = 7;
    .write("part");
    @items.insert_at(place, 4);
    return 0;
};
"#,
            "insert index out of bounds: the len is 3 but the index is 7",
        ),
        (
            r#"
fun[] third(items: vec[int], by: int): int = {
    var kept: int = items[0];
    return kept
        + items[1]
        + @items[2] / by;
};
pro[] main(): int = {
    .write("part");
    return third({1, 2, 3}, 0);
};
"#,
            "division by zero",
        ),
        (
            r#"
fun[] twice(n: int): int = {
    return @n
        + n;
};
pro[] main(): int = {
    .write("part");
    return twice(9223372036854775807);
};
"#,
            "integer arithmetic overflowed",
        ),
        (
            r#"
pro[] main(): int = {
    .write("part");
    @panic "gave up";
};
"#,
            "gave up",
        ),
        (
            r#"
pro[] main(): int = {
    var count: int = 3;
    .write("part");
    @assert count == 2, "not two";
    return 0;
};
"#,
            "assertion failed: not two",
        ),
    ];
    for (source, message) in cases {
        faults(source, "part", message);
    }
}

#[test]
fn a_loop_over_a_loan_misses_what_its_body_removes() {
    for change in [
        "ys = {};",
        "ys.clear();",
        "wipe([mut, bor]ys);",
        "Y_S = {};",
    ] {
        let source = format!(
            r#"
pro[] wipe(xs[mut, bor]: vec[str]): non = {{ xs.clear(); }};
pro[] show(ys[mut, bor]: vec[str]): non = {{
    for (x in @ys) {{
        .write(x);
        {change}
    }};
}};
pro[] main(): int = {{
    var[mut] ys: vec[str] = {{"part", "lost"}};
    show([mut, bor]ys);
    return 0;
}};
"#
        );
        let message = "index out of bounds: the len is 0 but the index is 1";
        faults(&source, "part", message);
    }
}

#[test]
fn a_fault_in_a_task_names_its_line() {
    let source = r#"
fun[] item(items: vec[int], place: int): int = {
    return @items[place];
};
pro[] main(): int = {
    .write("part");
    var items: vec[int] = {1};
    var task: evt[int] = item(items, 4) | async;
    return task | await;
};
"#;
    let message = "index out of bounds: the len is 1 but the index is 4";
    faults(source, "part", message);
}

/// The message names the size asked for.
#[test]
fn exhausted_memory_is_reported() {
    let growing = [
        ("var[mut] items: vec[int] = {};", "items.push(count);"),
        (
            "var[mut] items: vec[str] = {};",
            "items.push(\"a text that needs a block \" + .int_to_str(count));",
        ),
        (
            "var[mut] known: map[int, int] = {};",
            "var old: opt[int] = known.insert(count, count);",
        ),
        (
            "var[mut] text: str = \"0123456789\";",
            "text = text + text;",
        ),
    ];
    for (state, step) in growing {
        let source = format!(
            r#"
pro[] main(): int = {{
    {state}
    .write("part");
    var[mut] count: int = 0;
    loop (count < 1000000000) {{
        {step}
        count = count + 1;
    }};
    return 0;
}};
"#
        );
        for arguments in [&[][..], &["--release"]] {
            let fixture = TempFixture::new("native_runtime_faults");
            let program = build(&fixture, &source, arguments);
            let output = Command::new("sh")
                .args(["-c", "ulimit -v 200000; exec \"$0\""])
                .arg(program)
                .output()
                .expect("run the program");
            let error = String::from_utf8_lossy(&output.stderr).into_owned();
            let (message, place) = error.split_once(": the size is ").expect(&error);
            assert!(message.ends_with("allocation failed"), "{error}{source}");
            assert!(
                place.ends_with("\n  at src/main.fol:7\n"),
                "{error}{source}"
            );
            assert_eq!(output.stdout, b"part", "{source}");
            assert_eq!(output.status.code(), Some(101), "{source}");
        }
    }
}
