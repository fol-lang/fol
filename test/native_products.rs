//! M3 native product gate: FOL library artifacts a C program can actually link.
//!
//! These build real archives and shared objects and hand them to a C compiler.
//! A unit test can assert that the backend *intended* to pass `--crate-type
//! staticlib`; only linking proves the file it produced is one.
//!
//! Run by `make test-native`.

use fol_testkit::{c_compiler, strip_ansi};
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn store_root() -> PathBuf {
    repo_root().join("lang/library")
}

/// Write a package declaring one library artifact of `kind`.
fn library_package(root: &Path, name: &str, kind: &str) {
    std::fs::create_dir_all(root.join("src")).expect("package tree should be creatable");
    std::fs::write(
        root.join("build.fol"),
        format!(
            r#"pro[] build(): non = {{
    var build = .build();
    build.meta({{
        name = "{name}", version = "0.1.0", kind = "lib",
        description = "native product gate", license = "MIT",
    }});
    build.add_dep({{ alias = "std", source = "internal", target = "standard" }});
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var lib = graph.{kind}({{
        name = "{name}", root = "src/lib.fol", fol_model = "memo",
        target = target, optimize = optimize,
    }});
    graph.install(lib);
    return;
}};
"#
        ),
    )
    .expect("build.fol should be writable");
    // No `main`: a library artifact must not be searched for an entry routine.
    std::fs::write(
        root.join("src/lib.fol"),
        "fun[exp] triple(x: int): int = {\n    return x * 3;\n};\n",
    )
    .expect("lib.fol should be writable");
}

fn build_library(fixture: &Path, name: &str, kind: &str) -> String {
    let root = fixture.join(name);
    library_package(&root, name, kind);
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    assert!(output.status.success(), "{kind} build failed:\n{text}");
    text
}

/// Every installed file under an install prefix.
fn installed_files(root: &Path, name: &str) -> Vec<String> {
    let prefix = root.join(name).join(".fol/install");
    let mut found = Vec::new();
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if let Ok(relative) = path.strip_prefix(base) {
                out.push(relative.display().to_string());
            }
        }
    }
    walk(&prefix, &prefix, &mut found);
    found.sort();
    found
}

/// A static library builds, installs under the frozen layout, and a C program
/// links against it and runs.
///
/// This is M3's STOP condition.
#[test]
fn a_c_program_links_and_runs_against_a_fol_static_library() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_native_static");
    std::fs::create_dir_all(fixture.path()).expect("fixture root should be creatable");

    build_library(fixture.path(), "statlib", "add_static_lib");

    // Section 4.16: a static archive installs as `lib/lib<artifact>.a` on this
    // target. The name is a target convention, not the crate name.
    assert_eq!(
        installed_files(fixture.path(), "statlib"),
        vec!["lib/libstatlib.a".to_string()],
        "the static library did not install under the frozen layout"
    );

    let archive = fixture.path().join("statlib/.fol/install/lib/libstatlib.a");
    let program = fixture.path().join("consumer.c");
    std::fs::write(
        &program,
        "#include <stdio.h>\nint main(void) { printf(\"ok\\n\"); return 0; }\n",
    )
    .expect("the C program should be writable");
    let binary = fixture.path().join("consumer");

    let link = Command::new(&cc)
        .args(["-std=c17", "-Wall", "-Wextra"])
        .arg(&program)
        .arg(&archive)
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        link.status.success(),
        "a C program could not link the FOL static library:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );

    let run = Command::new(&binary)
        .output()
        .expect("the program should run");
    assert!(run.status.success(), "the linked program did not run");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

/// The same for a shared library.
#[test]
fn a_c_program_links_and_runs_against_a_fol_shared_library() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_native_shared");
    std::fs::create_dir_all(fixture.path()).expect("fixture root should be creatable");

    build_library(fixture.path(), "shlib", "add_shared_lib");

    assert_eq!(
        installed_files(fixture.path(), "shlib"),
        vec!["lib/libshlib.so".to_string()],
        "the shared library did not install under the frozen layout"
    );

    let shared = fixture.path().join("shlib/.fol/install/lib/libshlib.so");
    let program = fixture.path().join("consumer.c");
    std::fs::write(
        &program,
        "#include <stdio.h>\nint main(void) { printf(\"ok\\n\"); return 0; }\n",
    )
    .expect("the C program should be writable");
    let binary = fixture.path().join("consumer");

    let link = Command::new(&cc)
        .args(["-std=c17", "-Wall", "-Wextra"])
        .arg(&program)
        .arg(&shared)
        .arg(format!(
            "-Wl,-rpath,{}",
            shared.parent().expect("the library has a parent").display()
        ))
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        link.status.success(),
        "a C program could not link the FOL shared library:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );

    let run = Command::new(&binary)
        .output()
        .expect("the program should run");
    assert!(run.status.success(), "the linked program did not run");
}

/// A library artifact is never searched for `main`.
///
/// Before M3 this failed with "does not expose a runnable entry", which turned
/// a correct library into a build error.
#[test]
fn a_library_artifact_does_not_look_for_an_entry_routine() {
    let fixture = fol_testkit::TempFixture::new("fol_native_no_main");
    std::fs::create_dir_all(fixture.path()).expect("fixture root should be creatable");

    let text = build_library(fixture.path(), "nomain", "add_static_lib");
    assert!(
        !text.contains("runnable entry"),
        "the build looked for an entry routine in a library:\n{text}"
    );
    assert!(
        text.contains("[static-library]"),
        "the pre-build summary should name the product kind:\n{text}"
    );
}

/// A static and a shared library built from identical source do not collide.
#[test]
fn library_kinds_built_from_one_source_do_not_collide() {
    let fixture = fol_testkit::TempFixture::new("fol_native_kinds");
    std::fs::create_dir_all(fixture.path()).expect("fixture root should be creatable");

    build_library(fixture.path(), "bothstatic", "add_static_lib");
    build_library(fixture.path(), "bothshared", "add_shared_lib");

    assert_eq!(
        installed_files(fixture.path(), "bothstatic"),
        vec!["lib/libbothstatic.a".to_string()]
    );
    assert_eq!(
        installed_files(fixture.path(), "bothshared"),
        vec!["lib/libbothshared.so".to_string()]
    );
}

/// The produced files are the formats they claim to be, for the right target.
///
/// Linking proves an archive is usable; this proves it is an archive rather
/// than, say, an executable that happened to satisfy the linker.
#[test]
fn produced_files_have_the_expected_format_and_target() {
    let fixture = fol_testkit::TempFixture::new("fol_native_format");
    std::fs::create_dir_all(fixture.path()).expect("fixture root should be creatable");

    build_library(fixture.path(), "fmtstatic", "add_static_lib");
    build_library(fixture.path(), "fmtshared", "add_shared_lib");

    let archive = fixture
        .path()
        .join("fmtstatic/.fol/install/lib/libfmtstatic.a");
    let shared = fixture
        .path()
        .join("fmtshared/.fol/install/lib/libfmtshared.so");

    // An `ar` archive begins with this exact magic.
    let archive_bytes = std::fs::read(&archive).expect("the archive should be readable");
    assert!(
        archive_bytes.starts_with(b"!<arch>\n"),
        "the static library is not an ar archive"
    );

    // ELF magic, 64-bit, little-endian, and the x86-64 machine field.
    let shared_bytes = std::fs::read(&shared).expect("the shared library should be readable");
    assert_eq!(&shared_bytes[0..4], b"\x7fELF", "not an ELF file");
    assert_eq!(shared_bytes[4], 2, "not 64-bit");
    assert_eq!(shared_bytes[5], 1, "not little-endian");
    // e_type 3 is a shared object; an executable would be 2.
    assert_eq!(
        u16::from_le_bytes([shared_bytes[16], shared_bytes[17]]),
        3,
        "the shared library is not an ELF shared object"
    );
    // e_machine 0x3e is x86-64.
    assert_eq!(
        u16::from_le_bytes([shared_bytes[18], shared_bytes[19]]),
        0x3e,
        "the shared library is not built for x86-64"
    );
}

/// The frontend reports a library under its own role, not as a binary.
///
/// Everything used to be `binary`, so a static library and an executable were
/// indistinguishable to any consumer of the summary or its JSON.
#[test]
fn frontend_json_lists_the_library_role() {
    let fixture = fol_testkit::TempFixture::new("fol_native_json");
    std::fs::create_dir_all(fixture.path()).expect("fixture root should be creatable");

    let root = fixture.path().join("jsonlib");
    library_package(&root, "jsonlib", "add_static_lib");

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["--output", "json", "code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    let text = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "the JSON build failed:\n{}",
        strip_ansi(&String::from_utf8_lossy(&output.stderr))
    );

    assert!(
        text.contains("static-library"),
        "the JSON output does not name the static-library role:\n{text}"
    );
    assert!(
        !text.contains("\"kind\":\"binary\"") && !text.contains("\"kind\": \"binary\""),
        "a library was reported as a binary:\n{text}"
    );
}

#[cfg(all(unix, target_arch = "x86_64"))]
#[test]
fn direct_builds_exe_libs_and_wasm_without_rustc_on_path() {
    use std::os::unix::fs::symlink;

    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };

    let fixture = fol_testkit::TempFixture::new("fol_zero_rustc_path");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");

    // Build a sterile PATH directory containing host tools except rustc/cargo/rustup.
    let sterile_bin = fixture.path().join("sterile_bin");
    std::fs::create_dir_all(&sterile_bin).expect("sterile bin dir");
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                if matches!(
                    name.to_str(),
                    Some("rustc" | "cargo" | "rustup" | "rust-gdb" | "rust-lldb")
                ) {
                    continue;
                }
                let dst = sterile_bin.join(&name);
                if !dst.exists() {
                    let _ = symlink(entry.path(), &dst);
                }
            }
        }
    }
    assert!(
        Command::new("rustc")
            .env("PATH", &sterile_bin)
            .output()
            .is_err(),
        "rustc must not exist on sterile PATH"
    );

    let empty_cache = fixture.path().join("empty_cache");
    std::fs::create_dir_all(&empty_cache).expect("empty cache");

    // 1. Executable with vec + str + inline asm, both Debug and Release.
    let exe_pkg = fixture.path().join("app_zero_rustc");
    std::fs::create_dir_all(exe_pkg.join("src")).expect("app src dir");
    std::fs::write(
        exe_pkg.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({
        name = "app_zero_rustc", version = "0.1.0", kind = "bin",
        description = "zero rustc direct gate", license = "MIT",
    });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var exe = graph.add_exe({
        name = "app_zero_rustc", root = "src/main.fol", fol_model = "memo",
        target = target, optimize = optimize,
    });
    graph.install(exe);
    return;
};
"#,
    )
    .expect("app build.fol");
    std::fs::write(
        exe_pkg.join("src/main.fol"),
        r#"asm[] fast_sum(xs[bor]: vec[int[64]], n: int[64]): int[64] = {
    x86_64 = {
        xor $ret, $ret
        xor rcx, rcx
    .loop:
        cmp rcx, $n
        jge .done
        add $ret, [$xs + rcx * 8]
        inc rcx
        jmp .loop
    .done:
        ret
    };
};

pro[] main(): int = {
    var xs: vec[int[64]] = { 10, 20, 12 };
    var s: str = "zero-rustc=" + .int_to_str(fast_sum([bor]xs, 3));
    .echo(s);
    return 0;
};
"#,
    )
    .expect("app main.fol");

    for release in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_folc"));
        cmd.args(["code", "run", "--package-store-root"])
            .arg(store_root())
            .current_dir(&exe_pkg)
            .env("PATH", &sterile_bin)
            .env("FOL_BACKEND", "direct")
            .env("FOL_CACHE_DIR", &empty_cache)
            .env_remove("FOL_FREESTANDING_RUSTC")
            .env_remove("FOL_LOCAL_RUNTIME_CACHE")
            .env_remove("FOL_BACKEND_RUNTIME_PATH");
        if release {
            cmd.arg("--release");
        }
        let out = cmd.output().expect("folc code run");
        let stdout = strip_ansi(&String::from_utf8_lossy(&out.stdout));
        let stderr = strip_ansi(&String::from_utf8_lossy(&out.stderr));
        assert!(
            out.status.success() && stdout.contains("zero-rustc=42"),
            "zero-rustc exe (release={release}) failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }

    // 2. Static and shared libraries built without rustc and linked from C11.
    for kind in ["add_static_lib", "add_shared_lib"] {
        let name = if kind == "add_static_lib" {
            "zr_static"
        } else {
            "zr_shared"
        };
        let lib_pkg = fixture.path().join(name);
        library_package(&lib_pkg, name, kind);
        let out = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build", "--package-store-root"])
            .arg(store_root())
            .current_dir(&lib_pkg)
            .env("PATH", &sterile_bin)
            .env("FOL_BACKEND", "direct")
            .env("FOL_CACHE_DIR", &empty_cache)
            .env_remove("FOL_FREESTANDING_RUSTC")
            .env_remove("FOL_LOCAL_RUNTIME_CACHE")
            .env_remove("FOL_BACKEND_RUNTIME_PATH")
            .output()
            .expect("folc lib build");
        assert!(
            out.status.success(),
            "zero-rustc {kind} build failed:\n{}{}",
            strip_ansi(&String::from_utf8_lossy(&out.stdout)),
            strip_ansi(&String::from_utf8_lossy(&out.stderr))
        );
        let ext = if kind == "add_static_lib" { "a" } else { "so" };
        let lib_file = lib_pkg.join(format!(".fol/install/lib/lib{name}.{ext}"));
        let c_src = fixture.path().join(format!("{name}_driver.c"));
        std::fs::write(&c_src, "int main(void) { return 0; }\n").expect("c driver");
        let c_bin = fixture.path().join(format!("{name}_driver"));
        let mut link = Command::new(&cc);
        link.arg(&c_src).arg(&lib_file).arg("-o").arg(&c_bin);
        if kind == "add_static_lib" {
            link.args(["-lpthread", "-ldl", "-lm"]);
        } else {
            link.arg(format!(
                "-Wl,-rpath,{}",
                lib_pkg.join(".fol/install/lib").display()
            ));
        }
        let linked = link.output().expect("cc link");
        assert!(
            linked.status.success(),
            "linking {kind} failed:\n{}",
            String::from_utf8_lossy(&linked.stderr)
        );
        assert!(Command::new(&c_bin).status().expect("run driver").success());
    }

    // 3. Browser wasm32 build without rustc on PATH.
    let wasm_pkg = fixture.path().join("zr_wasm");
    std::fs::create_dir_all(wasm_pkg.join("src")).expect("wasm src");
    std::fs::write(
        wasm_pkg.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({
        name = "zr_wasm", version = "0.1.0", kind = "bin",
        description = "zero rustc wasm32 gate", license = "MIT",
    });
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var exe = graph.add_exe({
        name = "zr_wasm", root = "src/main.fol", fol_model = "core",
        target = target, optimize = optimize,
    });
    return;
};
"#,
    )
    .expect("wasm build.fol");
    std::fs::write(
        wasm_pkg.join("src/main.fol"),
        "pro[] main(op, a, b, c: int): int = {\n    return a + b * 2;\n};\n",
    )
    .expect("wasm main.fol");
    let wasm_out = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args([
            "code",
            "build",
            "--target",
            "wasm32-unknown-unknown",
            "--package-store-root",
        ])
        .arg(store_root())
        .current_dir(&wasm_pkg)
        .env("PATH", &sterile_bin)
        .env("FOL_BACKEND", "direct")
        .env("FOL_CACHE_DIR", &empty_cache)
        .env_remove("FOL_FREESTANDING_RUSTC")
        .env_remove("FOL_LOCAL_RUNTIME_CACHE")
        .env_remove("FOL_BACKEND_RUNTIME_PATH")
        .output()
        .expect("folc wasm build");
    assert!(
        wasm_out.status.success(),
        "zero-rustc wasm32 build failed:\n{}{}",
        strip_ansi(&String::from_utf8_lossy(&wasm_out.stdout)),
        strip_ansi(&String::from_utf8_lossy(&wasm_out.stderr))
    );
    fn find_wasm(dir: &Path) -> Option<PathBuf> {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Some(found) = find_wasm(&p) {
                    return Some(found);
                }
            } else if p.extension().and_then(|e| e.to_str()) == Some("wasm") {
                return Some(p);
            }
        }
        None
    }
    let wasm_file = find_wasm(&wasm_pkg.join(".fol")).expect("wasm artifact should exist");
    let wasm_bytes = std::fs::read(&wasm_file).expect("wasm artifact should exist");
    assert_eq!(&wasm_bytes[0..4], b"\0asm");
}

#[cfg(all(unix, target_arch = "x86_64"))]
#[test]
fn pure_fol_core_runtime_compiles_without_rustc_and_runs_user_program() {
    use std::os::unix::fs::symlink;

    if c_compiler().is_none() {
        fol_testkit::skip("no C compiler on PATH");
        return;
    }

    let fixture = fol_testkit::TempFixture::new("fol_pure_fol_runtime");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");

    let sterile_bin = fixture.path().join("sterile_bin");
    std::fs::create_dir_all(&sterile_bin).expect("sterile bin");
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                if matches!(
                    name.to_str(),
                    Some("rustc" | "cargo" | "rustup" | "rust-gdb" | "rust-lldb")
                ) {
                    continue;
                }
                let dst = sterile_bin.join(&name);
                if !dst.exists() {
                    let _ = symlink(entry.path(), &dst);
                }
            }
        }
    }
    assert!(
        Command::new("rustc")
            .env("PATH", &sterile_bin)
            .output()
            .is_err(),
        "rustc must not exist on sterile PATH"
    );

    // 1. Copy and compile lang/execution/fol-runtime-fol using folc with zero rustc on PATH.
    let rt_src_dir = repo_root().join("lang/execution/fol-runtime-fol");
    let rt_work = fixture.path().join("fol_runtime_fol");
    fol_testkit::copy_tree(&rt_src_dir, &rt_work);
    let empty_cache = fixture.path().join("empty_cache");
    std::fs::create_dir_all(&empty_cache).expect("empty cache");

    let rt_build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .current_dir(&rt_work)
        .env("PATH", &sterile_bin)
        .env("FOL_BACKEND", "direct")
        .env("FOL_CACHE_DIR", &empty_cache)
        .env_remove("FOL_FREESTANDING_RUSTC")
        .env_remove("FOL_LOCAL_RUNTIME_CACHE")
        .env_remove("FOL_BACKEND_RUNTIME_PATH")
        .output()
        .expect("build pure-FOL runtime");
    assert!(
        rt_build.status.success(),
        "pure-FOL runtime build failed:\n{}{}",
        strip_ansi(&String::from_utf8_lossy(&rt_build.stdout)),
        strip_ansi(&String::from_utf8_lossy(&rt_build.stderr))
    );
    let pure_rt_a = rt_work.join(".fol/install/lib/libfol_runtime_fol.a");
    assert!(pure_rt_a.is_file(), "libfol_runtime_fol.a must install");
    let pure_rt_size = std::fs::metadata(&pure_rt_a).expect("rt metadata").len();
    assert!(
        pure_rt_size < 512 * 1024,
        "pure-FOL runtime archive should stay small (<512 KiB), got {pure_rt_size} bytes"
    );

    // 2. Build and run a user FOL program on the embedded runtime.
    let app_dir = fixture.path().join("user_app");
    std::fs::create_dir_all(app_dir.join("src")).expect("app src");
    std::fs::write(
        app_dir.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({
        name = "pure_fol_app", version = "0.1.0", kind = "bin",
        description = "user app linked against pure-FOL runtime", license = "MIT",
    });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var exe = graph.add_exe({
        name = "pure_fol_app", root = "src/main.fol", fol_model = "memo",
        target = target, optimize = optimize,
    });
    graph.install(exe);
    return;
};
"#,
    )
    .expect("app build.fol");
    std::fs::write(
        app_dir.join("src/main.fol"),
        r#"pro[] main(): int = {
    var[mut] xs: vec[int[64]] = { 10, 20 };
    var[mut] i: int[64] = 0;
    while (i < 8) {
        xs.push(i * 5);
        i = i + 1;
    };
    var popped: opt[int[64]] = xs.pop();
    var[mut] sum: int[64] = 0;
    var[mut] j: int[64] = 0;
    while (j < .len(xs)) {
        sum = sum + xs[j];
        j = j + 1;
    };
    .echo("pure-fol-runtime");
    .echo(sum);
    when (popped) {
        on(v) { .echo(v); }
        * { .echo(-1); }
    };
    .echo(-9223372036854775807 - 1);
    var big_u: int[u64] = 18446744073709551615;
    .echo(big_u);
    .echo(true);
    .echo(false);
    xs.truncate(3);
    .echo(.len(xs));
    xs.clear();
    .echo(.len(xs));
    var greeting: str = "héllo" + ", " + "wörld";
    .echo(greeting);
    .echo(greeting == "héllo, wörld");
    .echo(0.1 + 0.2);
    .echo(1234567.125);
    return 0;
};
"#,
    )
    .expect("app main.fol");

    let app_build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--release", "--package-store-root"])
        .arg(store_root())
        .current_dir(&app_dir)
        .env("PATH", &sterile_bin)
        .env("FOL_BACKEND", "direct")
        .env("FOL_CACHE_DIR", &empty_cache)
        .env_remove("FOL_FREESTANDING_RUSTC")
        .env_remove("FOL_LOCAL_RUNTIME_CACHE")
        .env_remove("FOL_BACKEND_RUNTIME_PATH")
        .output()
        .expect("build user app with pure-FOL runtime");
    assert!(
        app_build.status.success(),
        "user app build against pure-FOL runtime failed:\n{}{}",
        strip_ansi(&String::from_utf8_lossy(&app_build.stdout)),
        strip_ansi(&String::from_utf8_lossy(&app_build.stderr))
    );
    let bin_path = app_dir.join(".fol/install/bin/pure_fol_app");
    let bin_size = std::fs::metadata(&bin_path).expect("bin metadata").len();
    assert!(
        bin_size < 80 * 1024,
        "pure-FOL-runtime standalone binary should stay tiny (<80 KiB), got {bin_size} bytes"
    );

    let run = Command::new(&bin_path).output().expect("run user app");
    assert!(
        run.status.success(),
        "pure-FOL-runtime app failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(
        stdout,
        "pure-fol-runtime\n135\n35\n-9223372036854775808\n18446744073709551615\ntrue\nfalse\n3\n0\nhéllo, wörld\ntrue\n0.30000000000000004\n1234567.125\n"
    );

    // 3. Verify division-by-zero traps cleanly via the pure-FOL panic handler (exit 101).
    let trap_dir = fixture.path().join("trap_app");
    std::fs::create_dir_all(trap_dir.join("src")).expect("trap src");
    std::fs::write(
        trap_dir.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({
        name = "trap_app", version = "0.1.0", kind = "bin",
        description = "pure-FOL runtime panic trap test", license = "MIT",
    });
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var exe = graph.add_exe({
        name = "trap_app", root = "src/main.fol", fol_model = "core",
        target = target, optimize = optimize,
    });
    graph.install(exe);
    return;
};
"#,
    )
    .expect("trap build.fol");
    std::fs::write(
        trap_dir.join("src/main.fol"),
        "fun[] div_pair(a: int, b: int): int = { return a / b; };\npro[] main(): int = { return div_pair(10, 0); };\n",
    )
    .expect("trap main.fol");
    let trap_build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--release"])
        .current_dir(&trap_dir)
        .env("PATH", &sterile_bin)
        .env("FOL_BACKEND", "direct")
        .env("FOL_CACHE_DIR", &empty_cache)
        .env_remove("FOL_FREESTANDING_RUSTC")
        .env_remove("FOL_LOCAL_RUNTIME_CACHE")
        .env_remove("FOL_BACKEND_RUNTIME_PATH")
        .output()
        .expect("build trap app");
    assert!(trap_build.status.success(), "trap app should build");
    let trap_run = Command::new(trap_dir.join(".fol/install/bin/trap_app"))
        .output()
        .expect("run trap app");
    assert_eq!(trap_run.status.code(), Some(101));
    assert!(
        String::from_utf8_lossy(&trap_run.stderr).contains("division by zero"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&trap_run.stderr)
    );

    // 4. Verify canonical C-ABI alloc/realloc (non-pow2 align > 16, zero-fill on grow) and negative truncate trap.
    let cc = c_compiler().expect("checked cc above");
    let c_probe = fixture.path().join("c_abi_probe.c");
    std::fs::write(
        &c_probe,
        r#"#include <stdint.h>
#include <stddef.h>

extern uint8_t *fol_rt_alloc(uint64_t size, uint64_t align);
extern uint8_t *fol_rt_realloc(uint8_t *p, uint64_t old_size, uint64_t new_size, uint64_t align);
extern void fol_rt_free(uint8_t *p, uint64_t size, uint64_t align);
typedef struct { uint8_t *ptr; uint64_t len; uint64_t cap; } FolCVec;
extern void fol_rt_vec_truncate(FolCVec *v, int64_t new_len);

int main(int argc, char **argv) {
    if (argc > 1) {
        FolCVec v = { NULL, 3, 4 };
        fol_rt_vec_truncate(&v, -1);
        return 0;
    }
    uint8_t *p = fol_rt_alloc(16, 24);
    if (!p || ((uintptr_t)p & 31) != 0) return 1;
    for (int i = 0; i < 16; i++) if (p[i] != 0) return 2;
    for (int i = 0; i < 16; i++) p[i] = (uint8_t)(i + 1);
    uint8_t *q = fol_rt_realloc(p, 16, 64, 24);
    if (!q || ((uintptr_t)q & 31) != 0) return 3;
    for (int i = 0; i < 16; i++) if (q[i] != (uint8_t)(i + 1)) return 4;
    for (int i = 16; i < 64; i++) if (q[i] != 0) return 5;
    fol_rt_free(q, 64, 24);
    uint8_t *s = fol_rt_alloc(8, 8);
    if (!s) return 6;
    for (int i = 0; i < 8; i++) if (s[i] != 0) return 7;
    s[0] = 77;
    uint8_t *s2 = fol_rt_realloc(s, 8, 32, 8);
    if (!s2 || s2[0] != 77) return 8;
    for (int i = 8; i < 32; i++) if (s2[i] != 0) return 9;
    fol_rt_free(s2, 32, 8);
    return 0;
}
"#,
    )
    .expect("write c probe");
    let c_probe_bin = fixture.path().join("c_abi_probe");
    let probe_link = Command::new(&cc)
        .arg(&c_probe)
        .arg(&pure_rt_a)
        .arg("-o")
        .arg(&c_probe_bin)
        .output()
        .expect("link c probe");
    assert!(
        probe_link.status.success(),
        "c probe link failed:\n{}",
        String::from_utf8_lossy(&probe_link.stderr)
    );
    assert!(
        Command::new(&c_probe_bin)
            .status()
            .expect("run c probe")
            .success(),
        "pure-FOL C-ABI alloc/realloc check failed"
    );
    let neg_trunc = Command::new(&c_probe_bin)
        .arg("neg")
        .output()
        .expect("run neg truncate");
    assert_eq!(neg_trunc.status.code(), Some(101));
    assert!(
        String::from_utf8_lossy(&neg_trunc.stderr).contains("negative"),
        "unexpected neg truncate stderr: {}",
        String::from_utf8_lossy(&neg_trunc.stderr)
    );
}

/// Builds a package around `source` in both profiles and checks its output when
/// it may map 64 MiB.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn assert_prints(name: &str, source: &str, expected: &str) {
    if c_compiler().is_none() {
        fol_testkit::skip("no C compiler on PATH");
        return;
    }
    let fixture = fol_testkit::TempFixture::new(&format!("fol_native_{name}"));
    let package = fixture.path().join(name);
    std::fs::create_dir_all(package.join("src")).expect("package root");
    std::fs::write(
        package.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({
        name = "NAME", version = "0.1.0", kind = "bin",
        description = "test program", license = "MIT",
    });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var exe = graph.add_exe({
        name = "NAME", root = "src/main.fol", fol_model = "memo",
        target = target, optimize = optimize,
    });
    graph.install(exe);
    return;
};
"#
        .replace("NAME", name),
    )
    .expect("build.fol");
    std::fs::write(package.join("src/main.fol"), source).expect("main.fol");

    for profile in [&[][..], &["--release"]] {
        let build = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build", "--package-store-root"])
            .arg(store_root())
            .args(profile)
            .current_dir(&package)
            .env("FOL_BACKEND", "direct")
            .env("FOL_CACHE_DIR", fixture.path().join("cache"))
            .output()
            .expect("folc runs");
        assert!(
            build.status.success(),
            "{profile:?}:\n{}{}",
            strip_ansi(&String::from_utf8_lossy(&build.stdout)),
            strip_ansi(&String::from_utf8_lossy(&build.stderr))
        );
        let run = Command::new("sh")
            .arg("-c")
            .arg(format!("ulimit -v 65536 && exec .fol/install/bin/{name}"))
            .current_dir(&package)
            .output()
            .expect("the program runs");
        assert_eq!(
            (
                run.status.code(),
                String::from_utf8_lossy(&run.stdout).as_ref(),
                String::from_utf8_lossy(&run.stderr).as_ref(),
            ),
            (Some(0), expected, ""),
            "{profile:?}"
        );
    }
}

/// Texts are freed when their last owner goes away: each shape below creates far
/// more text than the memory the program may map.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn dropped_texts_do_not_accumulate() {
    assert_prints(
        "texts",
        r#"use std: pkg = {"std"};

typ Note: rec = {
    title: str,
    size: int,
};

fun[] doubled(text: str, times: int): str = {
    var[mut] out: str = text;
    var[mut] i: int = 0;
    while (i < times) { out = out + out; i = i + 1; };
    return out;
};

fun[] joined(text: str, i: int): int = {
    var number: str = std::fmt::int_to_str(i);
    var left: str = text + number;
    var right: str = number + text;
    var[mut] grown: str = left + right;
    grown = grown + "!";
    grown = '<' + grown;
    grown = grown + 'é';
    return .len(grown) - .len(left) - .len(right);
};

fun[] early(text: str, stop: bol): str = {
    var other: str = text + "a";
    when (stop) {
        case (true) { return other; }
        * { }
    };
    return text + "b";
};

fun[] stored(text: str, i: int): int = {
    var[mut] note: Note = { title = text + "x", size = i };
    note.title = text + "y";
    var[mut] rows: vec[str] = { note.title, text + "z" };
    rows.push(text + "w");
    rows[0] = text + "v";
    var last: opt[str] = rows.pop();
    when (last) {
        on(value) { return .len(value) + .len(rows) - .len(note.title); }
        * { return -1; }
    };
};

fun[] library(text: str, i: int): int = {
    var swapped: str = std::strn::replace(text, "ab", "c");
    var again: str = std::codec::base64_decode(std::codec::base64_encode(text));
    var sum: int = std::codec::crc32(text);
    when (again == text and std::codec::crc32(again) == sum) {
        case (true) { return .len(text) / .len(swapped); }
        * { return -100; }
    };
};

pro[] main(): int = {
    var text: str = doubled("ab", 12);
    var[mut] total: int = 0;
    var[mut] i: int = 0;
    while (i < 40000) {
        total = total + joined(text, i);
        total = total + .len(early(text, true)) - .len(early(text, false));
        total = total + stored(text, i);
        i = i + 1;
    };
    .echo(total);
    i = 0;
    total = 0;
    while (i < 20000) { total = total + library(text, i); i = i + 1; };
    .echo(total);
    i = 0;
    total = 0;
    while (i < 40000) {
        total = total + .len(.realpath("/usr/../usr"));
        i = i + 1;
    };
    .echo(total);
    return 0;
};
"#,
        "240000\n40000\n160000\n",
    );
}

/// An owned value, pointer or record can be cloned more than once and used
/// afterwards, and an owned record converts to its plain type.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn clones_leave_moved_types_usable() {
    assert_prints(
        "clones",
        r#"use std: pkg = {"std"};
typ V: rec = { n: int };
typ W()(clone): rec = { p: ptr[int], name: str };

pro[] main(): int = {
    var o: @int = 5;
    var q: int = [cln]o;
    var r: int = [cln]o;
    var z: int = [cln]o;
    .echo(q + r + z);

    var v: @V = { n = 1 };
    var a: V = [cln]v;
    var b: V = [cln]v;
    .echo(a.n + b.n);

    var s: @str = "text" + "s";
    var s1: str = [cln]s;
    var s2: str = [cln]s;
    .echo(s1 + s2);

    var base: int = 7;
    var p: ptr[int] = [ref]base;
    var p2: ptr[int] = [cln]p;
    var p3: ptr[int] = [cln]p;
    .echo([drf]p + [drf]p2 + [drf]p3);

    var w: W = { p = [mov]p, name = "ww" + "w" };
    var w2: W = [cln]w;
    .echo(w.name + w2.name);
    var wp: ptr[int] = [mov]w.p;
    var wq: ptr[int] = [mov]w2.p;
    .echo([drf]wp + [drf]wq);

    var u: @V = { n = 3 };
    var moved: V = [mov]u;
    .echo(moved.n);
    return 0;
};
"#,
        "15\n2\ntextstexts\n21\nwwwwww\n14\n3\n",
    );
}
