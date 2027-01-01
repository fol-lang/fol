//! The export examples away from Linux on x86-64: for Linux on ARM64 and RISC-V,
//! whose C programs run in QEMU, and for Windows on x86-64, where Wine runs them.
//!
//! Run by `make test-v4-c`.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::{copy_tree, strip_ansi, TempFixture};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The examples with a C program, and the last line that it prints.
const EXAMPLES: [(&str, &str); 8] = [
    ("v4_c_export_buffers", "all buffer checks passed"),
    ("v4_c_export_callback", "all callback checks passed"),
    ("v4_c_export_direct", "all direct checks passed"),
    ("v4_c_export_entry", "all entry checks passed"),
    ("v4_c_export_handle", "all handle checks passed"),
    ("v4_c_export_module", "all module checks passed"),
    ("v4_c_export_scalar", "all scalar exports ok"),
    ("v4_c_export_values", "all value checks passed"),
];

const WINDOWS: &str = "x86_64-windows-gnu";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn text_of(output: &Output) -> String {
    let text = [&output.stdout[..], &output.stderr[..]].concat();
    strip_ansi(&String::from_utf8_lossy(&text))
}

/// Builds an example for a target without a compiler of C, and gives the
/// directory where it is installed.
fn install(root: &Path, example: &str, target: &str, kind: &str) -> Result<PathBuf, String> {
    let folder = if example == "held" {
        "test"
    } else {
        "examples"
    };
    copy_tree(&repo_root().join(folder).join(example), root);
    let build = root.join("build.fol");
    let text = std::fs::read_to_string(&build).unwrap();
    assert!(text.contains("add_static_lib"), "{example}");
    std::fs::write(&build, text.replacen("add_static_lib", kind, 1)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--target", target])
        .arg("--package-store-root")
        .arg(repo_root().join("lang/library"))
        .current_dir(root)
        .env("CC", "false")
        .output()
        .unwrap();
    match output.status.success() {
        true => Ok(root.join(".fol/install")),
        false => Err(text_of(&output)),
    }
}

/// Builds the C program of an example with the installed library.
fn compile(compiler: &str, prefix: &Path, root: &Path, inputs: &[&str], program: &Path) {
    let built = Command::new(compiler)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(prefix.join("include"))
        .arg(root.join("consumer.c"))
        .args(inputs)
        .arg("-o")
        .arg(program)
        .output()
        .unwrap();
    assert!(built.status.success(), "{}", text_of(&built));
}

fn expect(run: Command, last_line: &str) {
    let mut run = run;
    let output = run.output().unwrap();
    let text = text_of(&output);
    assert!(
        output.status.success() && text.contains(last_line),
        "{run:?}: {:?}\n{text}",
        output.status
    );
}

/// Runs a check of every example at the same time.
fn each_example(check: impl Fn(&str, &str) + Sync) {
    std::thread::scope(|scope| {
        for (example, last_line) in EXAMPLES {
            let check = &check;
            scope.spawn(move || check(example, last_line));
        }
    });
}

/// Runs every example as a static library for another processor.
fn static_libraries_work(target: &str, compiler: Option<String>, emulator: &str) {
    let Some(compiler) = compiler else {
        fol_testkit::skip(&format!("no C compiler for {target}"));
        return;
    };
    let fixture = TempFixture::new(&format!("fol_v4_c_{target}"));
    each_example(|example, last_line| {
        let root = fixture.path().join(example);
        let prefix = install(&root, example, target, "add_static_lib").unwrap();
        let library = prefix.join(format!("lib/lib{example}.a"));
        let inputs = [library.to_str().unwrap(), "-lpthread", "-ldl", "-lm"];
        let program = root.join("consumer");
        compile(&compiler, &prefix, &root, &inputs, &program);
        let mut run = Command::new(emulator);
        run.arg(program);
        expect(run, last_line);
    });
}

#[test]
fn c_programs_use_static_libraries_on_linux_arm64() {
    let compiler = fol_testkit::aarch64_c_compiler();
    static_libraries_work("aarch64-linux-gnu", compiler, "qemu-aarch64");
}

#[test]
fn c_programs_use_static_libraries_on_linux_riscv64() {
    let compiler = fol_testkit::riscv64_c_compiler();
    static_libraries_work("riscv64-linux-gnu", compiler, "qemu-riscv64");
}

/// C programs for musl need a system of its own, so they are not run here.
#[test]
fn static_libraries_are_built_for_linux_musl_on_arm64() {
    let fixture = TempFixture::new("fol_v4_c_aarch64_musl");
    each_example(|example, _| {
        let root = fixture.path().join(example);
        let prefix = install(&root, example, "aarch64-linux-musl", "add_static_lib").unwrap();
        assert!(prefix.join(format!("lib/lib{example}.a")).is_file());
    });
}

/// Runs an example with a versioned shared library for another processor.
fn a_shared_library_works(target: &str, compiler: Option<String>, emulator: &str) {
    let Some(compiler) = compiler else {
        fol_testkit::skip(&format!("no C compiler for {target}"));
        return;
    };
    let example = "v4_c_export_module";
    let fixture = TempFixture::new(&format!("fol_v4_c_shared_{target}"));
    let root = fixture.path().join(example);
    let prefix = install(&root, example, target, "add_shared_lib").unwrap();
    let libraries = prefix.join("lib");
    assert!(libraries.join(format!("lib{example}.so.1")).is_symlink());
    let library = libraries.join(format!("lib{example}.so"));
    let search = format!("-Wl,-rpath,{}", libraries.display());
    let inputs = [library.to_str().unwrap(), &search];
    let program = root.join("consumer");
    compile(&compiler, &prefix, &root, &inputs, &program);
    let mut run = Command::new(emulator);
    run.arg(program);
    expect(run, "all module checks passed");
}

#[test]
fn a_c_program_uses_a_shared_library_on_linux_arm64() {
    let compiler = fol_testkit::aarch64_c_compiler();
    a_shared_library_works("aarch64-linux-gnu", compiler, "qemu-aarch64");
}

#[test]
fn a_c_program_uses_a_shared_library_on_linux_riscv64() {
    let compiler = fol_testkit::riscv64_c_compiler();
    a_shared_library_works("riscv64-linux-gnu", compiler, "qemu-riscv64");
}

#[test]
fn c_programs_use_libraries_on_windows_x86_64() {
    let Some(compiler) = fol_testkit::windows_c_compiler() else {
        fol_testkit::skip("no C compiler for Windows, or no Wine");
        return;
    };
    let fixture = TempFixture::new("fol_v4_c_windows");
    let wine = |program: &Path| {
        let mut command = Command::new("wine");
        command.arg(program).env("WINEDEBUG", "-all");
        command.env("WINEPREFIX", fixture.path().join("wine"));
        command
    };
    // The first start makes the folder that the others share.
    std::fs::create_dir_all(fixture.path()).unwrap();
    wine(Path::new("wineboot")).output().unwrap();
    let check = |example: &str, last_line: &str| {
        let root = fixture.path().join(example);
        let prefix = install(&root, example, WINDOWS, "add_shared_lib").unwrap();
        // Windows finds the library beside the program.
        let program = prefix.join("bin/consumer.exe");
        let library = prefix.join(format!("lib/{example}.lib"));
        let inputs = [library.to_str().unwrap(), "-static", "-lpsapi"];
        compile(&compiler, &prefix, &root, &inputs, &program);
        expect(wine(&program), last_line);
    };
    std::thread::scope(|scope| {
        // Faults, locks and tasks inside a library.
        scope.spawn(|| check("held", "all cleanup checks passed"));
        each_example(check);
    });
}

/// The files of a library for Windows are complete and always the same, and
/// nothing but FOL makes them.
#[test]
fn a_library_for_windows_needs_no_compiler_of_c() {
    let example = "v4_c_export_module";
    let fixture = TempFixture::new("fol_v4_c_windows_files");
    let files = ["first", "second"].map(|name| {
        let root = fixture.path().join(name).join(example);
        let prefix = install(&root, example, WINDOWS, "add_shared_lib").unwrap();
        let read = |file: String| std::fs::read(prefix.join(&file)).expect(&file);
        [
            read(format!("bin/{example}.dll")),
            read(format!("lib/{example}.lib")),
            read(format!("include/{example}.h")),
            read(format!("lib/pkgconfig/{example}.pc")),
            read(format!("share/fol/abi/{example}.symbols")),
        ]
    });
    assert!(files[0] == files[1], "two builds differ");
    let [library, imports, header, package, symbols] = &files[0];
    assert!(library.starts_with(b"MZ") && library[64..].starts_with(b"PE\0\0"));
    assert!(imports.starts_with(b"!<arch>\n"));
    let holds = |file: &[u8], text: &str| {
        file.windows(text.len())
            .any(|window| window == text.as_bytes())
    };
    assert!(holds(library, &format!("{example}.dll\0")));
    let symbols = String::from_utf8_lossy(symbols);
    let symbols: Vec<_> = symbols.lines().filter(|line| !line.is_empty()).collect();
    assert!(symbols.len() > 5);
    for symbol in symbols {
        assert!(holds(library, &format!("\0{symbol}\0")), "{symbol}");
        assert!(holds(imports, &format!("__imp_{symbol}\0")), "{symbol}");
    }
    assert!(holds(header, "__declspec(dllimport) fol_status_t "));
    assert!(!holds(package, "-lpthread"));

    let root = fixture.path().join("static").join(example);
    let refusal = install(&root, example, WINDOWS, "add_static_lib").unwrap_err();
    assert!(refusal.contains("add_shared_lib"), "{refusal}");
}

/// A release archive holds the library too, which lies among the programs.
#[test]
fn a_package_for_windows_holds_the_library() {
    let example = "v4_c_export_module";
    let fixture = TempFixture::new("fol_v4_c_windows_package");
    let root = fixture.path().join(example);
    let prefix = install(&root, example, WINDOWS, "add_shared_lib").unwrap();
    std::fs::write(prefix.join("bin/other.exe"), "a program").unwrap();
    let archive = fixture.path().join("package.tar.gz");
    let packed = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["tool", "abi", "package", "--prefix"])
        .arg(&prefix)
        .arg("--out")
        .arg(&archive)
        .output()
        .unwrap();
    assert!(packed.status.success(), "{}", text_of(&packed));
    let list = Command::new("tar").arg("-tzf").arg(&archive).output();
    let list = text_of(&list.unwrap());
    for file in [format!("bin/{example}.dll"), format!("lib/{example}.lib")] {
        assert!(list.contains(&file), "{file}\n{list}");
    }
    assert!(!list.contains("other.exe"), "{list}");
}

/// A package with libraries of both kinds builds the one that Windows can use,
/// also when it sets up globals.
#[test]
fn a_package_with_both_libraries_builds_for_windows() {
    let example = "v4_c_export_direct";
    let fixture = TempFixture::new("fol_v4_c_windows_both");
    let root = fixture.path().join(example);
    let both = "add_static_lib({ name = \"inside\", root = \"abi/lib.fol\" });\n    var lib = graph.add_shared_lib";
    let prefix = install(&root, example, WINDOWS, both).unwrap();
    assert!(prefix.join(format!("bin/{example}.dll")).is_file());
    assert!(!prefix.join("lib/libinside.a").exists());
}
