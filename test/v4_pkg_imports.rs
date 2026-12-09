//! End-to-end tests for first-class FOL library & package imports (IMPORTS M1-M6).

use std::path::{Path, PathBuf};
use std::process::Command;

fn store_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lang/library")
}

fn which(program: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
        .map(|candidate| candidate.to_string_lossy().into_owned())
}

fn require_toolchain() -> Option<(String, PathBuf)> {
    let cc = std::env::var_os("FOL_INTEROP_GCC")
        .and_then(|value| value.to_str().map(str::to_string))
        .or_else(|| which("gcc"))
        .or_else(|| which("cc"))?;
    let temp = std::env::var_os("FOL_INTEROP_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .canonicalize()
        .ok()?;
    Some((cc, temp))
}

fn build_shared_lib(cc: &str, dir: &Path, name: &str, soname: &str, source: &str) -> PathBuf {
    let c_path = dir.join(format!("{name}.c"));
    let so_path = dir.join(soname);
    std::fs::write(&c_path, source).expect("write C source");
    let output = Command::new(cc)
        .args(["-shared", "-fPIC", "-O2", &format!("-Wl,-soname,{soname}")])
        .arg(&c_path)
        .arg("-o")
        .arg(&so_path)
        .output()
        .expect("compile shared library");
    assert!(
        output.status.success(),
        "compiling {soname} failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    so_path
}

fn run_folc(root: &Path, args: &[&str]) -> (bool, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command
        .current_dir(root)
        .env("FOL_STD_ROOT", store_root().join("std"))
        .args(args);
    let output = command.output().expect("folc should run");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn run_folc_c(
    root: &Path,
    compiler: &str,
    temp: &Path,
    ld_library_path: Option<&Path>,
    args: &[&str],
) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command
        .current_dir(root)
        .env("FOL_STD_ROOT", store_root().join("std"))
        .env("FOL_INTEROP_GCC", compiler)
        .env("FOL_INTEROP_TEMP", temp)
        .args(args);
    if let Some(lib_dir) = ld_library_path {
        let mut combined = lib_dir.as_os_str().to_os_string();
        if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
            if !existing.is_empty() {
                combined.push(":");
                combined.push(existing);
            }
        }
        command.env("LD_LIBRARY_PATH", combined);
    }
    let output = command.output().expect("folc should run");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.success(), text)
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dir");
    }
    std::fs::write(path, content).expect("write file");
}

#[test]
fn m1_m2_standard_src_and_test_library_imports_cleanly_without_fetch() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_pkg_imports_m1_m2");
    let lib_root = fixture.path().join("mylib");
    let app_root = fixture.path().join("app");

    write_file(
        &lib_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"mylib\", version = \"0.1.0\" });\n\
             var graph = build.graph();\n\
             var target = graph.standard_target();\n\
             var optimize = graph.standard_optimize();\n\
             var cli = graph.add_exe({\n\
                 name = \"mylib\",\n\
                 root = \"src/main.fol\",\n\
                 target = target,\n\
                 optimize = optimize,\n\
                 fol_model = \"memo\",\n\
             });\n\
             graph.install(cli);\n\
         };\n",
    );
    write_file(
        &lib_root.join("src/main.fol"),
        "fun[] main(): int = {\n\
             return 999;\n\
         };\n",
    );
    write_file(
        &lib_root.join("src/value/lib.fol"),
        "typ[exp] Val: int;\n\
         fun[exp] make(x: int): Val = {\n\
             return x;\n\
         };\n",
    );
    write_file(
        &lib_root.join("src/heap/lib.fol"),
        "fun[exp] wrap(x: int): value::Val = {\n\
             return value::make(x);\n\
         };\n",
    );
    write_file(
        &lib_root.join("src/stdlib/lib.fol"),
        "fun[exp] eval(): int = {\n\
             var v: value::Val = heap::wrap(40);\n\
             return v + 2;\n\
         };\n",
    );
    write_file(
        &lib_root.join("test/main.fol"),
        "fun[] main(): int = {\n\
             return broken_test_only_symbol();\n\
         };\n",
    );

    write_file(
        &app_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"app\", version = \"0.1.0\" });\n\
             build.add_dep({ alias = \"mylib\", source = \"loc\", target = \"../mylib\" });\n\
             var graph = build.graph();\n\
             var target = graph.standard_target();\n\
             var optimize = graph.standard_optimize();\n\
             var app = graph.add_exe({\n\
                 name = \"app\",\n\
                 root = \"src/main.fol\",\n\
                 target = target,\n\
                 optimize = optimize,\n\
                 fol_model = \"memo\",\n\
             });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
         };\n",
    );
    write_file(
        &app_root.join("src/main.fol"),
        "use mylib: pkg = { \"mylib\" };\n\
         use mstd: pkg = { \"mylib/stdlib\" };\n\
         fun[] main(): int = {\n\
             var a: int = mylib::stdlib::eval();\n\
             var b: int = mstd::eval();\n\
             when(a == 42) {\n\
                 case(true) {\n\
                     when(b == 42) {\n\
                         case(true) { return 0; }\n\
                         * { return 2; }\n\
                     }\n\
                 }\n\
                 * { return 1; }\n\
             }\n\
         };\n",
    );

    let (ok, stdout, stderr) = run_folc(&app_root, &["code", "check"]);
    assert!(
        ok,
        "code check should succeed without fetch:\n{stdout}{stderr}"
    );

    let (ok, stdout, stderr) = run_folc(&app_root, &["code", "run"]);
    assert!(
        ok,
        "code run should succeed without fetch:\n{stdout}{stderr}"
    );

    // Verify missing submodule produces a clear R1003 diagnostic listing available submodules.
    write_file(
        &app_root.join("src/main.fol"),
        "use nope: pkg = { \"mylib/nonexistent\" };\n\
         fun[] main(): int = { return 0; };\n",
    );
    let (ok, stdout, stderr) = run_folc(&app_root, &["code", "check"]);
    assert!(!ok, "missing submodule import should fail");
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("R1003")
            && combined.contains("nonexistent")
            && combined.contains("stdlib"),
        "missing submodule error should report R1003 and available submodules, got:\n{combined}"
    );
}

#[test]
fn m3_live_loc_edits_are_picked_up_without_fetch() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_pkg_imports_m3_live");
    let lib_root = fixture.path().join("live_lib");
    let app_root = fixture.path().join("app");

    write_file(
        &lib_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"live_lib\", version = \"0.1.0\" });\n\
         };\n",
    );
    write_file(
        &lib_root.join("src/lib.fol"),
        "fun[exp] value(): int = { return 11; };\n",
    );

    write_file(
        &app_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"app\", version = \"0.1.0\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             build.add_dep({ alias = \"live_lib\", source = \"loc\", target = \"../live_lib\" });\n\
             var graph = build.graph();\n\
             var target = graph.standard_target();\n\
             var optimize = graph.standard_optimize();\n\
             var app = graph.add_exe({\n\
                 name = \"app\",\n\
                 root = \"src/main.fol\",\n\
                 target = target,\n\
                 optimize = optimize,\n\
                 fol_model = \"memo\",\n\
             });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
         };\n",
    );
    write_file(
        &app_root.join("src/main.fol"),
        "use live_lib: pkg = { \"live_lib\" };\n\
         pro[] main(): int = {\n\
             .echo(live_lib::value());\n\
             return 0;\n\
         };\n",
    );

    let (ok, stdout, stderr) = run_folc(&app_root, &["code", "run"]);
    assert!(ok, "first run should succeed:\n{stdout}{stderr}");
    assert!(
        stdout.contains("11"),
        "expected initial live value 11 in stdout, got:\n{stdout}"
    );

    #[cfg(unix)]
    {
        let slot = app_root.join(".fol/pkg/live_lib");
        let meta = std::fs::symlink_metadata(&slot).expect("loc store slot should exist");
        assert!(
            meta.file_type().is_symlink(),
            "loc dependency slot '{}' should be a live symlink",
            slot.display()
        );
    }

    write_file(
        &lib_root.join("src/lib.fol"),
        "fun[exp] value(): int = { return 77; };\n",
    );

    let (ok, stdout, stderr) = run_folc(&app_root, &["code", "run"]);
    assert!(
        ok,
        "second run after live edit should succeed:\n{stdout}{stderr}"
    );
    assert!(
        stdout.contains("77"),
        "expected updated live value 77 without fetch, got:\n{stdout}"
    );
}

#[test]
fn m1_m3_vcs_and_build_directories_are_excluded_from_imports() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_pkg_imports_vcs_exclude");
    let lib_root = fixture.path().join("dirty_lib");
    let app_root = fixture.path().join("app");

    write_file(
        &lib_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"dirty_lib\", version = \"0.1.0\" });\n\
         };\n",
    );
    write_file(
        &lib_root.join("lib.fol"),
        "fun[exp] ok_val(): int = { return 42; };\n",
    );
    // Junk `.fol` files inside VCS/build dirs that must never be parsed or copied.
    write_file(&lib_root.join(".git/bad.fol"), "this is not valid fol @@@");
    write_file(&lib_root.join(".fol/junk.fol"), "broken syntax {{{{");
    write_file(&lib_root.join(".direnv/bad.fol"), "broken syntax {{{{");
    write_file(&lib_root.join("target/bad.fol"), "broken syntax {{{{");

    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(
            "/nonexistent/path/that/must/be/skipped",
            lib_root.join("dangling.link"),
        );
    }

    write_file(
        &app_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"app\", version = \"0.1.0\" });\n\
             build.add_dep({ alias = \"dirty_lib\", source = \"loc\", target = \"../dirty_lib\" });\n\
             var graph = build.graph();\n\
             var target = graph.standard_target();\n\
             var optimize = graph.standard_optimize();\n\
             var app = graph.add_exe({\n\
                 name = \"app\",\n\
                 root = \"src/main.fol\",\n\
                 target = target,\n\
                 optimize = optimize,\n\
                 fol_model = \"memo\",\n\
             });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
         };\n",
    );
    write_file(
        &app_root.join("src/main.fol"),
        "use dirty_lib: pkg = { \"dirty_lib\" };\n\
         fun[] main(): int = {\n\
             when(dirty_lib::ok_val() == 42) {\n\
                 case(true) { return 0; }\n\
                 * { return 1; }\n\
             }\n\
         };\n",
    );

    let (ok, stdout, stderr) = run_folc(&app_root, &["pack", "fetch"]);
    assert!(
        ok,
        "pack fetch should ignore VCS/build dirs:\n{stdout}{stderr}"
    );

    let (ok, stdout, stderr) = run_folc(&app_root, &["code", "run"]);
    assert!(
        ok,
        "code run should ignore VCS/build dirs:\n{stdout}{stderr}"
    );
}

#[test]
fn m4_transitive_loc_dependencies_and_per_package_alias_isolation() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_pkg_imports_m4_transitive");
    let leaf_a = fixture.path().join("leaf_a");
    let leaf_b = fixture.path().join("leaf_b");
    let mid = fixture.path().join("mid");
    let app = fixture.path().join("app");

    write_file(
        &leaf_a.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"leaf_a\", version = \"0.1.0\" });\n\
         };\n",
    );
    write_file(
        &leaf_a.join("src/lib.fol"),
        "fun[exp] val(): int = { return 10; };\n",
    );

    write_file(
        &leaf_b.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"leaf_b\", version = \"0.1.0\" });\n\
         };\n",
    );
    write_file(
        &leaf_b.join("src/lib.fol"),
        "fun[exp] val(): int = { return 32; };\n",
    );

    write_file(
        &mid.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"mid\", version = \"0.1.0\" });\n\
             build.add_dep({ alias = \"util\", source = \"loc\", target = \"../leaf_a\" });\n\
         };\n",
    );
    write_file(
        &mid.join("src/lib.fol"),
        "use util: pkg = { \"util\" };\n\
         fun[exp] mid_val(): int = { return util::val(); };\n",
    );

    write_file(
        &app.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"app\", version = \"0.1.0\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             build.add_dep({ alias = \"mid\", source = \"loc\", target = \"../mid\" });\n\
             build.add_dep({ alias = \"util\", source = \"loc\", target = \"../leaf_b\" });\n\
             var graph = build.graph();\n\
             var target = graph.standard_target();\n\
             var optimize = graph.standard_optimize();\n\
             var exe = graph.add_exe({\n\
                 name = \"app\",\n\
                 root = \"src/main.fol\",\n\
                 target = target,\n\
                 optimize = optimize,\n\
                 fol_model = \"memo\",\n\
             });\n\
             graph.install(exe);\n\
             graph.add_run(exe);\n\
         };\n",
    );
    write_file(
        &app.join("src/main.fol"),
        "use mid: pkg = { \"mid\" };\n\
         use util: pkg = { \"util\" };\n\
         pro[] main(): int = {\n\
             .echo(mid::mid_val() + util::val());\n\
             return 0;\n\
         };\n",
    );

    let (ok, stdout, stderr) = run_folc(&app, &["code", "run"]);
    assert!(
        ok,
        "transitive loc deps with isolated 'util' aliases should run:\n{stdout}{stderr}"
    );
    assert!(
        stdout.contains("42"),
        "expected mid(10) + app util(32) == 42 in stdout, got:\n{stdout}"
    );
}

#[test]
fn m5_imported_package_error_reports_dependency_file_and_consumer_import() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_pkg_imports_m5_diag");
    let lib_root = fixture.path().join("broken_lib");
    let app_root = fixture.path().join("app");

    write_file(
        &lib_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"broken_lib\", version = \"0.1.0\" });\n\
         };\n",
    );
    write_file(
        &lib_root.join("src/lib.fol"),
        "// line 1\n\
         fun[exp] broken(): int = {\n\
             return missing_dep_symbol;\n\
         };\n",
    );

    write_file(
        &app_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"app\", version = \"0.1.0\" });\n\
             build.add_dep({ alias = \"broken_lib\", source = \"loc\", target = \"../broken_lib\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             graph.install(app);\n\
         };\n",
    );
    write_file(
        &app_root.join("src/main.fol"),
        "use broken_lib: pkg = { \"broken_lib\" };\n\
         fun[] main(): int = { return broken_lib::broken(); };\n",
    );

    let (ok, stdout, stderr) = run_folc(&app_root, &["code", "check"]);
    assert!(!ok, "broken imported package must fail check");
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("broken_lib/src/lib.fol") && combined.contains(":3:"),
        "diagnostic should point to exact dependency file and line 3, got:\n{combined}"
    );
    assert!(
        combined.contains("imported here") && combined.contains("app/src/main.fol"),
        "diagnostic should include secondary 'imported here' note at consumer use, got:\n{combined}"
    );
}

#[test]
fn m6_transitive_c_imports_attach_automatically_and_detect_conflicts() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_pkg_imports_m6_c");
    let wrap_root = fixture.path().join("wrap");
    let wrap_native = wrap_root.join("native");
    let app_root = fixture.path().join("app");
    std::fs::create_dir_all(&wrap_native).expect("create wrap native dir");

    write_file(
        &wrap_native.join("adder.h"),
        "#include <stdint.h>\n\
         int32_t c_add_ten(int32_t x);\n",
    );
    build_shared_lib(
        &cc,
        &wrap_native,
        "adder",
        "libadder.so.1",
        "#include <stdint.h>\n\
         int32_t c_add_ten(int32_t x) { return x + 10; }\n",
    );

    write_file(
        &wrap_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"wrap\", version = \"0.1.0\" });\n\
             var graph = build.graph();\n\
             var target = graph.standard_target();\n\
             var optimize = graph.standard_optimize();\n\
             var lib = graph.add_static_lib({\n\
                 name = \"wrap\",\n\
                 root = \"src/lib.fol\",\n\
                 target = target,\n\
                 optimize = optimize,\n\
                 fol_model = \"memo\",\n\
             });\n\
             lib.add_c_import({\n\
                 alias = \"c_adder\",\n\
                 header = graph.file_from_root(\"native/adder.h\"),\n\
                 provider = graph.file_from_root(\"native/libadder.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 routines = { c_add_ten = {} },\n\
             });\n\
             graph.install(lib);\n\
         };\n",
    );
    write_file(
        &wrap_root.join("src/lib.fol"),
        "use c_adder: pkg = { \"c_adder\" };\n\
         pro[exp] add_ten_plus_two(x: int[32]): int[32] = {\n\
             return c_adder::c_add_ten(x) + 2;\n\
         };\n",
    );

    write_file(
        &app_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"app\", version = \"0.1.0\" });\n\
             build.add_dep({ alias = \"wrap\", source = \"loc\", target = \"../wrap\" });\n\
             var graph = build.graph();\n\
             var target = graph.standard_target();\n\
             var optimize = graph.standard_optimize();\n\
             var app = graph.add_exe({\n\
                 name = \"app\",\n\
                 root = \"src/main.fol\",\n\
                 target = target,\n\
                 optimize = optimize,\n\
                 fol_model = \"memo\",\n\
             });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
         };\n",
    );
    write_file(
        &app_root.join("src/main.fol"),
        "use wrap: pkg = { \"wrap\" };\n\
         pro[] main(): int = {\n\
             var ans: int[32] = wrap::add_ten_plus_two(30);\n\
             when(ans == 42) {\n\
                 case(true) { return 0; }\n\
                 * { return 1; }\n\
             }\n\
         };\n",
    );

    let (ok, output) = run_folc_c(&app_root, &cc, &temp, Some(&wrap_native), &["code", "run"]);
    assert!(
        ok,
        "consumer importing C-wrapping FOL library should compile and run without repeating use_c_import:\n{output}"
    );

    // Conflicting transitive C import alias with different headers must fail cleanly.
    let wrap2_root = fixture.path().join("wrap2");
    let wrap2_native = wrap2_root.join("native");
    std::fs::create_dir_all(&wrap2_native).expect("create wrap2 native dir");
    write_file(
        &wrap2_native.join("other.h"),
        "#include <stdint.h>\nint32_t c_other(int32_t x);\n",
    );
    build_shared_lib(
        &cc,
        &wrap2_native,
        "other",
        "libother.so.1",
        "#include <stdint.h>\nint32_t c_other(int32_t x) { return x; }\n",
    );
    write_file(
        &wrap2_root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"wrap2\", version = \"0.1.0\" });\n\
             var graph = build.graph();\n\
             var target = graph.standard_target();\n\
             var optimize = graph.standard_optimize();\n\
             var lib = graph.add_static_lib({\n\
                 name = \"wrap2\",\n\
                 root = \"src/lib.fol\",\n\
                 target = target,\n\
                 optimize = optimize,\n\
                 fol_model = \"memo\",\n\
             });\n\
             lib.add_c_import({\n\
                 alias = \"c_adder\",\n\
                 header = graph.file_from_root(\"native/other.h\"),\n\
                 provider = graph.file_from_root(\"native/libother.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 routines = { c_other = {} },\n\
             });\n\
             graph.install(lib);\n\
         };\n",
    );
    write_file(
        &wrap2_root.join("src/lib.fol"),
        "fun[exp] noop(): int = { return 0; };\n",
    );

    let conflict_app = fixture.path().join("conflict_app");
    write_file(
        &conflict_app.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"conflict_app\", version = \"0.1.0\" });\n\
             build.add_dep({ alias = \"wrap\", source = \"loc\", target = \"../wrap\" });\n\
             build.add_dep({ alias = \"wrap2\", source = \"loc\", target = \"../wrap2\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"conflict_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             graph.install(app);\n\
         };\n",
    );
    write_file(
        &conflict_app.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    );
    let (ok, output) = run_folc_c(&conflict_app, &cc, &temp, None, &["code", "check"]);
    assert!(!ok, "conflicting transitive C import aliases should fail");
    assert!(
        output.contains("conflicting transitive C import alias 'c_adder'"),
        "expected conflicting transitive C import diagnostic, got:\n{output}"
    );
}
