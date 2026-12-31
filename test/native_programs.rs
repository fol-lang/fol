//! Ordinary programs that are built every way and print what they should, and
//! the messages that ordinary mistakes get.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "program", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "program", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

const USE_STD: &str = "use std: pkg = {\"std\"};\n";

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The source and the expected output of each program.
fn programs() -> BTreeMap<String, (String, String)> {
    let folder = repository().join("test/programs");
    std::fs::read_dir(&folder)
        .expect("test/programs")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "fol"))
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let source = std::fs::read_to_string(&path).expect("program");
            let expected = std::fs::read_to_string(path.with_extension("txt")).expect("output");
            (name, (source, expected))
        })
        .collect()
}

fn write_package(package: &Path, files: &[(String, String)]) {
    for (path, text) in files {
        let path = package.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).expect("package folder");
        std::fs::write(path, text).expect("package file");
    }
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
}

fn folc(package: &Path, cache: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .args(arguments)
        .arg("--std-root")
        .arg(repository().join("lang/library"))
        .current_dir(package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", cache)
        .output()
        .expect("run folc")
}

/// What the program prints, followed by its exit code.
fn output(name: &str, files: &[(String, String)], arguments: &[&str]) -> String {
    let fixture = TempFixture::new("programs");
    let package = fixture.path().join("program");
    write_package(&package, files);
    let build = folc(&package, &fixture.path().join("cache"), arguments);
    assert!(
        build.status.success(),
        "{name} {arguments:?}: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(package.join(".fol/install/bin/program"))
        .current_dir(fixture.path())
        .env("TMPDIR", fixture.path())
        .output()
        .expect("run the program");
    let code = run.status.code().unwrap_or(-1);
    format!("{}exit {code}\n", String::from_utf8_lossy(&run.stdout))
}

/// Does the jobs on a few threads and collects what went wrong.
fn assert_all<T: Sync>(jobs: &[T], check: impl Fn(&T) -> Option<String> + Sync) {
    let next = AtomicUsize::new(0);
    let failures: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let mut failures = Vec::new();
                    while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                        failures.extend(check(job));
                    }
                    failures
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("no worker panics"))
            .collect()
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn main_file(source: &str) -> Vec<(String, String)> {
    vec![("src/main.fol".to_string(), source.to_string())]
}

/// The top-level declarations of a program without its import.
fn declarations(source: &str) -> Vec<String> {
    let mut declarations = vec![String::new()];
    for line in source.lines().filter(|line| !line.starts_with("use ")) {
        let last = declarations.last_mut().unwrap();
        last.push_str(line);
        last.push('\n');
        let inside = line.starts_with(char::is_whitespace);
        if !inside && line.ends_with(';') {
            declarations.push(String::new());
        }
    }
    declarations
}

fn assert_prints(changed: impl Fn(&str) -> Vec<(String, String)> + Sync, arguments: &[&str]) {
    let programs: Vec<_> = programs().into_iter().collect();
    assert_all(&programs, |(name, (source, expected))| {
        let printed = output(name, &changed(source), arguments);
        (printed != *expected)
            .then(|| format!("{name} {arguments:?} printed\n{printed}instead of\n{expected}"))
    });
}

#[test]
fn programs_print_what_they_should() {
    assert_prints(main_file, &[]);
}

#[test]
fn release_programs_print_the_same() {
    assert_prints(main_file, &["--release"]);
}

#[test]
fn declarations_work_in_any_order() {
    assert_prints(
        |source| {
            let mut declarations = declarations(source);
            declarations.reverse();
            main_file(&format!("{USE_STD}{}", declarations.concat()))
        },
        &[],
    );
}

#[test]
fn declarations_work_in_any_file() {
    assert_prints(
        |source| {
            let mut files = vec![String::new(); 3];
            files[0].push_str(USE_STD);
            for (index, declaration) in declarations(source).into_iter().enumerate() {
                let main = declaration.contains("pro[] main()");
                files[if main { 0 } else { index % 3 }].push_str(&declaration);
            }
            let names = ["src/main.fol", "src/alpha.fol", "src/zeta.fol"];
            names.map(str::to_string).into_iter().zip(files).collect()
        },
        &[],
    );
}

#[test]
fn programs_work_as_namespaces_of_one_package() {
    let mut files = Vec::new();
    let (mut imports, mut calls, mut expected) =
        (USE_STD.to_string(), String::new(), String::new());
    for (name, (source, printed)) in programs() {
        let name = format!("part{}", name.replace('_', ""));
        let body = declarations(&source)
            .concat()
            .replace("pro[] main(): int", "pro[exp] whole_run(): int");
        files.push((format!("src/{name}/lib.fol"), body));
        imports += &format!("use {name}: loc = {{\"{name}\"}};\n");
        calls += &format!(
            "    std::io::echo_str(\"exit \" + std::fmt::int_to_str({name}::whole_run()));\n"
        );
        expected += &printed;
    }
    let main = format!("{imports}pro[] main(): int = {{\n{calls}    return 0;\n}};\n");
    files.push(("src/main.fol".to_string(), main));
    assert_eq!(output("all", &files, &[]), expected + "exit 0\n");
}

/// The body of main, or a whole program, and what the refusal has to say.
const REFUSED: &[(&str, &str)] = &[
    (
        "var o: opt[int] = 3; var q: int = o || 4; return q;",
        "take the optional apart with 'when (value) { on (held) { ... } * { ... } }'",
    ),
    (
        "var o: opt[int] = 3; return o!;",
        "'value[]' to take what an optional holds",
    ),
    ("var a, b: int = { 1, \"x\" }; return a;", "main.fol:2:27"),
    (
        "var a: int = 0o; return a;",
        "'0o' needs at least one octal digit after it",
    ),
    (
        "var case: int = 3; return case;",
        "'case' is a keyword, so it cannot name a binding; rename it",
    ),
    (
        "var userName: int = 3; var user_name: int = 4; return userName;",
        "'userName' and 'user_name' are one name, because case and underscores do not count",
    ),
    (
        "var[mut] m: map[str, int] = {}; m[\"a\"] = 2; return 0;",
        "'.insert(key, value)' adds a key or replaces its value",
    ),
    (
        "typ B: rec = { marks: vec[int] };
pro[] main(): int = {
    var bs: vec[B] = { { marks = { 1 } } };
    for (b in bs) { b.marks.push(2); };
    return 0;
};",
        "cannot '.push' through 'b', which holds a copy of each element",
    ),
    (
        "var[mut] rows: vec[vec[int]] = { { 1 } };
for (row in rows) { row[0] = 2; };
return 0;",
        "cannot assign into an element through 'row', which holds a copy of each element",
    ),
    (
        "typ B: rec = { size: int };
pro[] main(): int = {
    var bs: vec[B] = { { size = 1 } };
    for (b in bs) { b.size = 2; };
    return 0;
};",
        "change the container by index, or a 'var[mut]' copy",
    ),
    (
        "pro[] f(n: int): non / str = { if (n > 0) { report \"no\"; }; return; };
pro[] main(): int = { f(1) || 5; return 0; };",
        "the call before '||' gives no value when it succeeds, so its fallback cannot give one",
    ),
    (
        "pro[] f(n: int): non / str = { if (n > 0) { report \"no\"; }; return; };
pro[] main(): int = { f(1) || on (e) { e; }; return 0; };",
        "the call before '||' gives no value when it succeeds, so its fallback cannot give one",
    ),
    (
        "pro[] f(n: int): non / str = { if (n > 0) { report \"no\"; }; return; };
pro[] main(): int = { f(1); return 0; };",
        "handle them immediately with '||' or check(...)",
    ),
    (
        "pro[] f(n: int): non / str = { if (n > 0) { report \"no\"; }; return; };
pro[] main(): int = { var x = f(1) || panic \"no\"; return 0; };",
        "it gives no value, as a call of a routine without a result",
    ),
    (
        "fun[] f(n: int): int = { loop (true) { if (n > 3) { break; }; return 2; }; };
pro[] main(): int = { return f(1); };",
        "routine 'f' declares a return type but not all code paths use 'return'",
    ),
    (
        "fun[] f(n: int): int = {
    loop (true) { when (n) { is (1) { { break; }; } * { return 3; } }; };
};
pro[] main(): int = { return f(1); };",
        "routine 'f' declares a return type but not all code paths use 'return'",
    ),
    (
        "fun[] f(n: int): int = { loop (n > 0) { return 1; }; };
pro[] main(): int = { return f(1); };",
        "routine 'f' declares a return type but not all code paths use 'return'",
    ),
    (
        "fun[] f(n: int): int = {
    var x: int = when (n) { is (1) { 5; } * { loop (true) { if (n > 2) { break; }; }; } };
    return x;
};
pro[] main(): int = { return f(1); };",
        "initializer for 'x' does not have a type",
    ),
    (
        "typ Handle()(lin): rec = { id: int };
pro[] make(id: int): Handle / str = { if (id > 5) { report \"big\"; } else {}; return { id = id }; };
pro[] main(): int = { .echo(check(make(1))); return 0; };",
        "the linear resource that it gives on success would be lost",
    ),
];

#[test]
fn mistakes_get_one_message_that_helps() {
    assert_all(REFUSED, |(source, message)| {
        let source = if source.contains("main()") {
            format!("{USE_STD}{source}\n")
        } else {
            format!("{USE_STD}pro[] main(): int = {{ {source} }};\n")
        };
        let fixture = TempFixture::new("programs_refused");
        let package = fixture.path().join("program");
        write_package(&package, &main_file(&source));
        let build = folc(&package, &fixture.path().join("cache"), &[]);
        let printed =
            String::from_utf8_lossy(&build.stdout) + String::from_utf8_lossy(&build.stderr);
        let good = !build.status.success()
            && printed.contains(message)
            && printed.contains("found 1 error");
        (!good).then(|| format!("{source}printed\n{printed}instead of\n{message}"))
    });
}

/// A program that only prints has none of the code for files, lists and sockets.
#[test]
fn a_small_program_holds_only_what_it_uses() {
    let fixture = TempFixture::new("small_program");
    let package = fixture.path().join("program");
    let source =
        format!("{USE_STD}pro[] main(): int = {{ std::io::echo_str(\"hello\"); return 0; }};\n");
    write_package(&package, &[("src/main.fol".to_string(), source)]);
    let build = folc(&package, &fixture.path().join("cache"), &["--release"]);
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let program = package.join(".fol/install/bin/program");
    let bytes = std::fs::read(program).expect("read the program");
    let has = |name: &str| {
        bytes
            .windows(name.len())
            .any(|part| part == name.as_bytes())
    };
    assert!(has("fol_rt_echo_str"), "the program names its routines");
    for unused in [
        "__fol_rt_fd_insert",
        "__fol_rt_list_push",
        "fol_rt_udp_last_peer",
        "fol_rt_bytes_zero",
    ] {
        assert!(!has(unused), "{unused}");
    }
}
