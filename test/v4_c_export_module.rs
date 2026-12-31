//! A whole folder of FOL routines offered to C: `export_abi_module` names the
//! symbols, `add_abi_handles` the types that C holds without seeing them.
//!
//! Run by `make test-v4-c`.

use fol_testkit::{c_compiler, copy_tree, strip_ansi, TempFixture};
use std::path::{Path, PathBuf};
use std::process::Command;

const EXAMPLE: &str = "v4_c_export_module";

/// The same surface, one export at a time.
const BY_HAND: &str = r#"
    lib.add_abi_export({ routine = "ledger_new", symbol = "fol_mod_ledger_new",
        handle = "Ledger", handle_role = "produces", destroy = "fol_mod_ledger_free" });
    lib.add_abi_export({ routine = "ledger_book", symbol = "fol_mod_ledger_book" });
    lib.add_abi_export({ routine = "ledger_close", symbol = "fol_mod_ledger_close" });
    lib.add_abi_export({ routine = "ledger_free", symbol = "fol_mod_ledger_free",
        handle = "Ledger", handle_role = "consumes" });
    lib.add_abi_export({ routine = "tally_new", symbol = "fol_mod_tally_new",
        handle = "Tally", handle_role = "produces", destroy = "fol_mod_tally_free" });
    lib.add_abi_export({ routine = "tally_add", symbol = "fol_mod_tally_add",
        handle = "Tally", handle_role = "borrows" });
    lib.add_abi_export({ routine = "tally_total", symbol = "fol_mod_tally_total",
        handle = "Tally", handle_role = "borrows" });
    lib.add_abi_export({ routine = "tally_free", symbol = "fol_mod_tally_free",
        handle = "Tally", handle_role = "consumes" });
    lib.add_abi_export({ routine = "text::length", symbol = "fol_mod_text_length" });
"#;

/// A file of a package, a text in it, and what replaces that text.
type Change = (&'static str, &'static str, &'static str);

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn copied(fixture: &TempFixture, name: &str) -> PathBuf {
    let root = fixture.path().join(name).join(EXAMPLE);
    copy_tree(&repo_root().join("examples").join(EXAMPLE), &root);
    root
}

fn folc(root: &Path, command: &str) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", command, "--package-store-root"])
        .arg(repo_root().join("lang/library"))
        .current_dir(root)
        .output()
        .expect("folc should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    (output.status.success(), text)
}

fn change(path: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains(from), "{} has no '{from}'", path.display());
    std::fs::write(path, text.replacen(from, to, 1)).unwrap();
}

fn append(path: &Path, more: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    std::fs::write(path, text + more).unwrap();
}

fn installed(root: &Path, relative: &str) -> String {
    let path = root.join(".fol/install").join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Builds an example, links its C program against the installed library, and
/// runs it until its last line.
fn run_example(example: &str, last_line: &str) {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    for kind in ["add_static_lib", "add_shared_lib"] {
        let fixture = TempFixture::new(example);
        let root = fixture.path().join(example);
        copy_tree(&repo_root().join("examples").join(example), &root);
        if kind != "add_static_lib" {
            change(&root.join("build.fol"), "add_static_lib", kind);
        }
        let (ok, text) = folc(&root, "build");
        assert!(ok, "{text}");

        let libraries = root.join(".fol/install/lib");
        let binary = fixture.path().join("consumer");
        let mut compile = Command::new(&cc);
        compile
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(root.join(".fol/install/include"))
            .arg(root.join("consumer.c"));
        if kind == "add_static_lib" {
            compile.arg(libraries.join(format!("lib{example}.a")));
            compile.args(["-lpthread", "-ldl", "-lm"]);
        } else {
            compile.arg(libraries.join(format!("lib{example}.so")));
            compile.arg(format!("-Wl,-rpath,{}", libraries.display()));
        }
        let built = compile.arg("-o").arg(&binary).output().unwrap();
        let errors = String::from_utf8_lossy(&built.stderr);
        assert!(built.status.success(), "{errors}");
        let run = Command::new(&binary).output().unwrap();
        let text = String::from_utf8_lossy(&run.stdout);
        assert!(run.status.success(), "{kind}: {text}");
        assert!(text.contains(last_line), "{kind}: {text}");
    }
}

#[test]
fn c_uses_a_whole_module_with_handles_of_two_domains() {
    run_example("v4_c_export_module", "all module checks passed");
}

#[test]
fn lists_text_and_buffers_cross_both_ways() {
    run_example("v4_c_export_buffers", "all buffer checks passed");
}

#[test]
fn values_cross_by_address_and_may_be_missing() {
    run_example("v4_c_export_values", "all value checks passed");
}

/// Loans and optional values that have no C form are refused with the reason.
#[test]
fn check_refuses_values_that_c_cannot_hold() {
    let cases = [
        (
            "pro[exp] rename(label[mut, bor]: Label): non = {\n    label.id = 2;\n    return;\n};\n",
            "what a routine changes in C's memory holds only numbers",
        ),
        (
            "fun[exp] twice(value: opt[opt[i32]]): i32 = {\n    return 0;\n};\n",
            "an optional value inside another has no C form",
        ),
        (
            "fun[exp] close(reader: opt[Reader]): i32 = {\n    return 0;\n};\n",
            "takes an optional handle 'Reader' as 'reader'; only a result may be one",
        ),
        (
            "fun[exp] maybe(value: opt[map[int, int]]): i32 = {\n    return 0;\n};\n",
            "maybe.value",
        ),
    ];
    let fixture = TempFixture::new("fol_v4_values_refused");
    for (index, (source, expected)) in cases.into_iter().enumerate() {
        let root = fixture.path().join(index.to_string());
        copy_tree(&repo_root().join("examples/v4_c_export_values"), &root);
        append(&root.join("abi/lib.fol"), source);
        let (ok, text) = folc(&root, "check");
        assert!(!ok && text.contains(expected), "{source}\n{text}");
    }
}

/// Constants and C strings that a build program asks for in vain.
#[test]
fn check_refuses_constants_and_c_strings_that_do_not_exist() {
    let cases = [
        (
            "constant = \"LIMIT\"",
            "constant = \"LOST\"",
            "no constant has this name",
        ),
        (
            "constant = \"LIMIT\"",
            "constant = \"NOTHING\"",
            "not a number, a flag",
        ),
        ("constant = \"LIMIT\"", "constant = \"HUGE\"", "i128"),
        (
            "constant = \"LIMIT\"",
            "constant = \"CUT\"",
            "its text has a zero inside",
        ),
        (
            "\"VAL_SAME\"",
            "\"VAL_LIMIT\"",
            "the library uses this name already",
        ),
        (
            "\"VAL_SAME\"",
            "\"val_free_str\"",
            "the library uses this name already",
        ),
        ("\"VAL_SAME\"", "\"int\"", "it is reserved in C"),
        (
            "{ \"name\", \"mark\" }",
            "{ \"lost\" }",
            "names 'lost', which is no text parameter",
        ),
        (
            "constant = \"LIMIT\",",
            "constant = \"LIMIT\", kind = \"x\",",
            "unknown field 'kind'",
        ),
    ];
    let more = "con[exp] NOTHING: opt[i32] = nil;\ncon[exp] HUGE: i128 = 1;\n\
                con[exp] CUT: str = \"a\\0b\";\n";
    let fixture = TempFixture::new("fol_v4_constants_refused");
    for (index, (from, to, expected)) in cases.into_iter().enumerate() {
        let root = fixture.path().join(index.to_string());
        copy_tree(&repo_root().join("examples/v4_c_export_values"), &root);
        append(&root.join("abi/lib.fol"), more);
        change(&root.join("build.fol"), from, to);
        let (ok, text) = folc(&root, "check");
        assert!(!ok && text.contains(expected), "{to}\n{text}");
    }
}

#[test]
fn a_plugin_has_the_signatures_that_its_host_fixed() {
    run_example("v4_c_export_direct", "all direct checks passed");
    let fixture = TempFixture::new("fol_v4_direct");
    let root = fixture.path().join("plugin");
    copy_tree(&repo_root().join("examples/v4_c_export_direct"), &root);
    let (ok, text) = folc(&root, "build");
    assert!(ok, "{text}");
    let header = installed(&root, "include/v4_c_export_direct.h");
    for signature in [
        "\nint32_t plugin_init(const fol_config_t *config);",
        "\nfol_voice_t *plugin_voice_open(const char *name);",
        "\nvoid plugin_nudge(fol_point_t *point);",
        "\nfol_opt_i32_t plugin_half(int32_t value);",
    ] {
        assert!(header.contains(signature), "{signature}\n{header}");
    }
    let manifest = "share/fol/abi/v4_c_export_direct.folabi.json";
    let direct = root.join("direct.json");
    std::fs::write(&direct, installed(&root, manifest)).unwrap();
    change(
        &root.join("build.fol"),
        "prefix = \"plugin_\", style = \"direct\"",
        "prefix = \"plugin_\"",
    );
    let (ok, text) = folc(&root, "build");
    assert!(ok, "{text}");
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["tool", "abi", "check", "--baseline"])
        .arg(&direct)
        .arg("--candidate")
        .arg(root.join(".fol/install").join(manifest))
        .output()
        .unwrap();
    assert!(!output.status.success(), "another style is another ABI");
}

#[test]
fn check_refuses_what_a_direct_export_cannot_say() {
    let cases = [
        (
            "style = \"direct\", c_string",
            "style = \"plain\", c_string",
            "a style is status or direct, not 'plain'",
        ),
        (
            "routine = \"voice_open\"",
            "routine = \"tuned\"",
            "has no place for what the routine reports",
        ),
        (
            "style = \"direct\", c_string",
            "style = \"direct\", buffer_mode = \"caller\", c_string",
            "needs the status that style",
        ),
    ];
    let more = "fun[exp] tuned(name: str): i32 / str = {\n    if (.len(name) == 0) { report name; }\n    return 1;\n};\n";
    let fixture = TempFixture::new("fol_v4_direct_refused");
    for (index, (from, to, expected)) in cases.into_iter().enumerate() {
        let root = fixture.path().join(index.to_string());
        copy_tree(&repo_root().join("examples/v4_c_export_direct"), &root);
        append(&root.join("abi/lib.fol"), more);
        change(
            &root.join("build.fol"),
            "prefix = \"plugin_\",",
            "prefix = \"plugin_\", exclude = { \"tuned\" },",
        );
        change(&root.join("build.fol"), from, to);
        let (ok, text) = folc(&root, "check");
        assert!(!ok && text.contains(expected), "{to}\n{text}");
    }
}

/// Lists that have no C form are refused with the reason.
#[test]
fn check_refuses_lists_that_c_cannot_read() {
    let cases = [
        (
            "fun[exp] names(texts[bor]: vec[str]): i32 = {\n    return 0;\n};\n",
            "a list crosses only when its elements are numbers",
        ),
        (
            "fun[exp] table(): vec[vec[i32]] = {\n    return {};\n};\n",
            "a list crosses only when its elements are numbers",
        ),
        (
            "fun[exp] fixed(value: arr[i32, 3]): i32 = {\n    return value[0];\n};\n",
            "an array crosses only as the field of a record",
        ),
        (
            "typ[exp] Held: rec = {\n    var list: vec[i32];\n};\nfun[exp] held(value: Held): i32 = \
             {\n    return 0;\n};\n",
            "a borrowed list crosses only as a parameter of its own",
        ),
        (
            "fun[exp] free_str(value: i32): i32 = {\n    return value;\n};\n",
            "buf_free_str",
        ),
    ];
    let fixture = TempFixture::new("fol_v4_buffers_refused");
    for (index, (source, expected)) in cases.into_iter().enumerate() {
        let root = fixture.path().join(index.to_string());
        copy_tree(&repo_root().join("examples/v4_c_export_buffers"), &root);
        append(&root.join("abi/lib.fol"), source);
        let (ok, text) = folc(&root, "check");
        assert!(!ok && text.contains(expected), "{source}\n{text}");
    }
    let root = fixture.path().join("mode");
    copy_tree(&repo_root().join("examples/v4_c_export_buffers"), &root);
    change(
        &root.join("build.fol"),
        "routine = \"hex_into\"",
        "routine = \"sum\"",
    );
    let (ok, text) = folc(&root, "check");
    let expected = "buffer_mode is for a routine that returns text or a list";
    assert!(!ok && text.contains(expected), "{text}");
}

#[test]
fn a_module_offers_its_own_exported_routines_and_nothing_else() {
    let fixture = TempFixture::new("fol_v4_module_names");
    let root = copied(&fixture, "names");
    let (ok, text) = folc(&root, "build");
    assert!(ok, "{text}");
    let symbols = installed(&root, "share/fol/abi/v4_c_export_module.symbols");
    let symbols: Vec<&str> = symbols.lines().collect();
    assert_eq!(
        symbols,
        [
            "fol_mod_ledger_book",
            "fol_mod_ledger_close",
            "fol_mod_ledger_free",
            "fol_mod_ledger_new",
            "fol_mod_tally_add",
            "fol_mod_tally_free",
            "fol_mod_tally_new",
            "fol_mod_tally_total",
            "fol_mod_text_length",
            "fol_module_version",
        ]
    );
}

#[test]
fn a_module_and_single_exports_give_the_same_files() {
    let fixture = TempFixture::new("fol_v4_module_same");
    let module = copied(&fixture, "module");
    let single = copied(&fixture, "single");
    let build = single.join("build.fol");
    let text = std::fs::read_to_string(&build).unwrap();
    let start = text.find("    lib.add_abi_handles(").unwrap();
    let end = text.find("    lib.add_abi_export(").unwrap();
    std::fs::write(
        &build,
        format!("{}{BY_HAND}{}", &text[..start], &text[end..]),
    )
    .unwrap();
    for root in [&module, &single] {
        let (ok, text) = folc(root, "build");
        assert!(ok, "{text}");
    }
    for file in [
        "include/v4_c_export_module.h",
        "share/fol/abi/v4_c_export_module.folabi.json",
        "share/fol/abi/v4_c_export_module.symbols",
    ] {
        assert_eq!(installed(&module, file), installed(&single, file), "{file}");
    }
}

/// Each change makes the surface impossible, and `check` says so with the place.
#[test]
fn check_refuses_what_c_cannot_have() {
    const LIB: &str = "abi/lib.fol";
    const BUILD: &str = "build.fol";
    let more = |text: &'static str| (LIB, "// Not `[exp]`, so it stays inside.", text);
    let cases: [(&str, Change, &[&str]); 12] = [
        (
            "a map",
            more("fun[exp] table(): map[int, int] = {\n    return {};\n};\n"),
            &["A1001", "table.<result>", "abi/lib.fol:"],
        ),
        (
            "a generic routine",
            more("fun[exp] same(T)(value: T): T = {\n    return value;\n};\n"),
            &["'same' is generic", "abi/lib.fol:"],
        ),
        (
            "a method",
            more("fun[exp] (Ledger)size(): int[64] = {\n    return self.entries;\n};\n"),
            &["'size' is a method", "abi/lib.fol:"],
        ),
        (
            "two released values of one domain",
            more(
                "fun[exp] join(left: Ledger, right: Ledger): int[64] = {\n    \
                 return left.entries + right.entries;\n};\n",
            ),
            &["takes two owned values of handle domain 'Ledger'"],
        ),
        (
            "a symbol that two routines share",
            more("fun[exp] text_length(): int[32] = {\n    return 1;\n};\n"),
            &["fol_mod_text_length"],
        ),
        (
            "a symbol that C reserves",
            (BUILD, "prefix = \"fol_mod_\"", "prefix = \"__fol_\""),
            &["__fol_"],
        ),
        (
            "a name to leave out that is not there",
            (BUILD, "\"internal_total\"", "\"internal_total\", \"lost\""),
            &["excludes 'lost'"],
        ),
        (
            "a module that is not there",
            (
                BUILD,
                "prefix = \"fol_mod_\",",
                "prefix = \"fol_mod_\", module = \"lost\",",
            ),
            &["excludes 'internal_total'"],
        ),
        (
            "a type that is not there",
            (BUILD, "type = \"Ledger\"", "type = \"Lost\""),
            &["names type 'Lost', which is not declared here"],
        ),
        (
            "a release that is not there",
            (BUILD, "destroy = \"ledger_free\"", "destroy = \"lost\""),
            &["released by 'lost', which is not an exported routine"],
        ),
        (
            "a release that releases nothing",
            (BUILD, "destroy = \"ledger_free\"", "destroy = \"version\""),
            &["destroy for handle domain 'Ledger'"],
        ),
        (
            "an unknown field of a handle",
            (
                BUILD,
                "type = \"Ledger\",",
                "type = \"Ledger\", role = \"x\",",
            ),
            &["unknown field 'role' of handle 'Ledger'"],
        ),
    ];
    let fixture = TempFixture::new("fol_v4_module_refused");
    for (index, (what, (file, from, to), expected)) in cases.into_iter().enumerate() {
        let root = copied(&fixture, &index.to_string());
        change(&root.join(file), from, to);
        for command in ["check", "build"] {
            let (ok, text) = folc(&root, command);
            assert!(!ok, "{command} accepts {what}:\n{text}");
            for part in expected {
                assert!(
                    text.contains(part),
                    "{command} of {what} misses '{part}':\n{text}"
                );
            }
        }
    }
}

#[test]
fn a_single_export_replaces_the_one_of_its_module() {
    let fixture = TempFixture::new("fol_v4_module_replaced");
    let root = copied(&fixture, "replaced");
    append(
        &root.join("abi/lib.fol"),
        "\nfun[exp] second(): int[32] = {\n    return 2;\n};\n",
    );
    let more = "    lib.add_abi_export({ routine = \"second\", symbol = \"other_name\" });\n    graph.install(lib);";
    change(&root.join("build.fol"), "    graph.install(lib);", more);
    let (ok, text) = folc(&root, "build");
    assert!(ok, "{text}");
    let symbols = installed(&root, "share/fol/abi/v4_c_export_module.symbols");
    assert!(symbols.contains("other_name"), "{symbols}");
    assert!(!symbols.contains("fol_mod_second"), "{symbols}");
}
