//! Programs for WebAssembly. They have to print what programs for Linux print, in
//! every engine that is at hand, with addresses of either width.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The engines with how they run a script, and whether they know wide addresses.
const ENGINES: [(&str, &[&str], bool); 3] = [
    ("node", &[], true),
    ("deno", &["run", "--allow-all", "--quiet"], true),
    ("bun", &["run"], false),
];

fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Builds a program that exports routines, and returns the place of its script.
fn build(package: &Path, source: &Path, arguments: &[&str], routines: &[(&str, &str)]) -> PathBuf {
    let exports: String = routines
        .iter()
        .map(|(name, more)| {
            format!(
                "    app.add_abi_export({{ routine = \"{name}\", symbol = \"{name}\"{more} }});\n"
            )
        })
        .collect();
    let build = format!(
        r#"pro[] build(): non = {{
    var build = .build();
    build.meta({{ name = "program", version = "0.1.0" }});
    build.add_dep({{ alias = "std", source = "internal", target = "standard" }});
    var graph = build.graph();
    var app = graph.add_exe({{ name = "program", root = "src/main.fol" }});
{exports}    graph.install(app);
    return;
}};
"#
    );
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::write(package.join("build.fol"), build).unwrap();
    std::fs::copy(source, package.join("src/main.fol")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--std-root"])
        .arg(repository().join("lang/library"))
        .args(arguments)
        .current_dir(package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", package.join("cache"))
        .env("CC", "false")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{arguments:?}: {error}");
    let checked = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "check", "--std-root"])
        .arg(repository().join("lang/library"))
        .current_dir(package)
        .env("FOL_CACHE_DIR", package.join("cache"))
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&checked.stderr);
    assert!(checked.status.success(), "check: {error}");
    package.join(".fol/install/bin")
}

/// Runs a script in an empty folder with a fixed environment.
fn run(engine: (&str, &[&str]), script: &Path, place: &Path) -> Output {
    let _ = std::fs::remove_dir_all(place);
    std::fs::create_dir_all(place).unwrap();
    Command::new(engine.0)
        .args(engine.1)
        .arg(script)
        .current_dir(place)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", place)
        .env("TMPDIR", place)
        .env("TZ", "UTC")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Calls `action` for each engine and width that fit together, with the arguments
/// that build for it.
fn everywhere(action: impl Fn((&str, &[&str]), &[&str])) {
    let mut widths = [("wasm32", false), ("wasm64", false)];
    for (engine, arguments, is_wide) in ENGINES {
        if fol_testkit::which(engine).is_none() {
            continue;
        }
        for (target, is_done) in &mut widths {
            if *target == "wasm32" || is_wide {
                action((engine, arguments), &["--target", target]);
                *is_done = true;
            }
        }
    }
    for (target, is_done) in widths {
        if !is_done {
            fol_testkit::skip(&format!("no engine for {target}"));
        }
    }
}

/// Runs a program of the library in the engines that `suits` takes. It ends with
/// `code` and prints the recorded text.
fn check(name: &str, code: i32, suits: impl Fn(&str) -> bool) {
    let source = repository().join(format!("test/std/{name}.fol"));
    let expected = std::fs::read(repository().join(format!("test/std/{name}.txt"))).unwrap();
    let fixture = TempFixture::new("native_wasm");
    everywhere(|engine, target| {
        if !suits(engine.0) {
            return;
        }
        // The fast build runs in one engine, and the plain one in the others.
        let mut arguments = target.to_vec();
        if engine.0 == "node" || fol_testkit::which("node").is_none() {
            arguments.push("--release");
        }
        let package = fixture.path().join(arguments.concat());
        let script = build(&package, &source, &arguments, &[]).join("program.js");
        let output = run(engine, &script, &package.join("run"));
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let (found, error) = (text(&output.stdout), text(&output.stderr));
        let label = format!("{name} {} {arguments:?}: {error}", engine.0);
        assert_eq!(found, text(&expected), "{label}");
        assert_eq!(output.status.code(), Some(code), "{label}");
    });
}

macro_rules! programs {
    ($($name:ident: $code:literal,)*) => {
        $(
            #[test]
            fn $name() {
                check(stringify!($name), $code, |_| true);
            }
        )*
    };
}

// The other programs of the library need what no engine has: pipes, terminals,
// sockets, modes of files, and other programs.
programs! {
    arithmetic: 0,
    calendar: 0,
    characters: 101,
    closures: 0,
    counters: 0,
    csv: 0,
    csv_tables: 0,
    decoding: 0,
    digests: 0,
    encodings: 0,
    extremes: 101,
    formatting: 0,
    grids: 0,
    heaps: 0,
    json_flat: 0,
    json_text: 0,
    json_tree: 0,
    json_values: 0,
    lanes: 0,
    maps: 0,
    names: 0,
    numbers: 0,
    paths: 0,
    queues: 0,
    random: 0,
    rationals: 0,
    report: 0,
    sets: 0,
    sync_cells: 0,
    text_building: 0,
    text_edges: 0,
    text_parsing: 0,
    text_search: 0,
    vectors: 0,
}

/// Values with very many levels are copied and released on the stack of the engine.
/// Bun 1.2 now and then crashes when memory grows as much as this needs.
#[test]
fn deep_values() {
    check("deep_values", 0, |engine| engine != "bun");
}

/// Containers that grow and shrink finalize the same values as on Linux.
#[test]
fn growing_containers_finalize_what_they_lose() {
    let source = repository().join("test/moves/growing.fol");
    let fixture = TempFixture::new("native_wasm_growing");
    let native = build(&fixture.path().join("native"), &source, &[], &[]);
    let program = native.join("program");
    let place = fixture.path().join("run");
    let expected = run((program.to_str().unwrap(), &[]), Path::new("one"), &place);
    assert_eq!(expected.status.code(), Some(0));
    everywhere(|engine, target| {
        let package = fixture.path().join(target.concat());
        let script = build(&package, &source, target, &[]).join("program.js");
        let output = run(engine, &script, &place);
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{target:?}: {error}");
        assert_eq!(output.stdout, expected.stdout, "{target:?}: {error}");
    });
}

/// Files, folders, the environment and times do what they do on Linux.
#[test]
fn files_are_those_of_the_computer() {
    let source = repository().join("test/wasm/files.fol");
    let expected = std::fs::read_to_string(repository().join("test/wasm/files.txt")).unwrap();
    let fixture = TempFixture::new("native_wasm_files");
    let native = build(&fixture.path().join("native"), &source, &[], &[]);
    let place = fixture.path().join("run");
    let output = run(
        (native.join("program").to_str().unwrap(), &[]),
        Path::new("one"),
        &place,
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    everywhere(|engine, target| {
        let package = fixture.path().join(target.concat());
        let script = build(&package, &source, target, &[]).join("program.js");
        let mut arguments = engine.1.to_vec();
        let script = script.to_str().unwrap().to_string();
        arguments.push(&script);
        let output = run((engine.0, &arguments), Path::new("one"), &place);
        let error = String::from_utf8_lossy(&output.stderr);
        let label = format!("{} {target:?}: {error}", engine.0);
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{label}");
        assert_eq!(output.status.code(), Some(3), "{label}");
    });
}

/// Values cross to JavaScript and back, and errors and faults become exceptions.
#[test]
fn javascript_calls_routines() {
    let sources = repository().join("test/wasm");
    let expected = std::fs::read_to_string(sources.join("routines.txt")).unwrap();
    let fixture = TempFixture::new("native_wasm_routines");
    let plain = [
        "add", "greet", "total", "words", "pick", "halve", "move", "find", "show", "arms", "pile",
    ];
    let mut routines: Vec<(&str, &str)> = plain.map(|name| (name, "")).to_vec();
    let makes = ", handle = \"Store\", handle_role = \"produces\", destroy = \"drop_store\"";
    let lends = ", handle = \"Store\", handle_role = \"borrows\"";
    let takes = ", handle = \"Store\", handle_role = \"consumes\"";
    routines.extend([
        ("store", makes),
        ("keep", lends),
        ("sum_of", lends),
        ("finish", takes),
        ("drop_store", takes),
    ]);
    everywhere(|engine, target| {
        let package = fixture.path().join(target.concat());
        let source = sources.join("routines.fol");
        let place = build(&package, &source, target, &routines);
        std::fs::rename(place.join("program.js"), place.join("routines.js")).unwrap();
        std::fs::rename(place.join("program.wasm"), place.join("routines.wasm")).unwrap();
        std::fs::copy(sources.join("routines.mjs"), place.join("routines.mjs")).unwrap();
        let output = run(engine, &place.join("routines.mjs"), &package.join("run"));
        let error = String::from_utf8_lossy(&output.stderr);
        let label = format!("{} {target:?}: {error}", engine.0);
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{label}");
    });
}
