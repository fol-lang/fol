//! A FOL library for Cortex-M, linked into C firmware and run under QEMU.
//!
//! `test/cortex_m` holds a C device driver, a FOL library over it and the
//! firmware. The firmware checks every result itself, then causes one fault.

use fol_testkit::{copy_tree, interop_temp, strip_ansi, TempFixture};
use std::path::{Path, PathBuf};
use std::process::Command;

const TARGET: &str = "thumbv7em-none-eabi";
const CPU: [&str; 3] = ["-mcpu=cortex-m4", "-mthumb", "-mfloat-abi=soft"];

fn run(command: &mut Command) -> String {
    let output = command.output().expect("the tool should start");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    assert!(output.status.success(), "{command:?}: {text}");
    text
}

fn folc(root: &Path, compiler: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command
        .current_dir(root)
        .env("PATH", "")
        .env("FOL_INTEROP_GCC", compiler)
        .env(
            "FOL_INTEROP_TEMP",
            interop_temp().expect("a scratch directory"),
        );
    command
}

/// Builds the C driver and the FOL library over it.
fn build_library(fixture: &Path, compiler: &str, optimize: &str) -> PathBuf {
    let root = fixture.join(optimize);
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("test/cortex_m"),
        &root,
    );
    let build = std::fs::read_to_string(root.join("build.fol")).unwrap();
    std::fs::write(
        root.join("build.fol"),
        build.replace("@OPTIMIZE@", optimize),
    )
    .unwrap();
    let native = root.join("native");
    run(Command::new(compiler)
        .current_dir(&native)
        .args(CPU)
        .args(["-O1", "-Wall", "-Werror", "-c", "device.c"]));
    let archiver = compiler
        .strip_suffix("gcc")
        .map(|prefix| format!("{prefix}ar"))
        .expect("the compiler is a GCC");
    run(Command::new(archiver)
        .current_dir(&native)
        .args(["rcs", "libdevice.a", "device.o"]));
    run(folc(&root, compiler).args(["tool", "bind", "c", "--target", TARGET]));
    run(folc(&root, compiler).args(["code", "build"]));
    root
}

/// A callback cannot be kept by a handle whose end the library never sees.
fn refuses_an_unreleased_keeper(root: &Path, compiler: &str) {
    let source = root.join("src/main.fol");
    let program = std::fs::read_to_string(&source).unwrap();
    let keeping = "pro[exp] late_signal(v: i32): i32 = {
        var h: dev::hub = dev::hub_get();
        dev::hub_on([bor]h, fun(w: i32)[v[cpy]]: i32 = { return v + w; });
        return v; }; pro unused(v: i32): i32 = {";
    let changed = program.replace("pro[exp] late_signal(v: i32): i32 = {", keeping);
    assert_ne!(program, changed);
    std::fs::write(&source, changed).unwrap();
    let output = folc(root, compiler)
        .args(["code", "build"])
        .output()
        .expect("folc should start");
    let text = strip_ansi(&String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success());
    assert!(text.contains("a handle that nothing releases"), "{text}");
}

/// Links the firmware and gives what it prints.
fn run_firmware(root: &Path, compiler: &str, options: &[&str]) -> Option<String> {
    let image = root.join("firmware.elf");
    let include = root.join(".fol/install/include");
    let warnings = run(Command::new(compiler)
        .current_dir(root)
        .args(CPU)
        .args(["-Wall", "-Werror", "-nostdlib", "-Wl,--fatal-warnings"])
        .args(["-Wl,-z,noexecstack", "-T", "firmware.ld"])
        .args(options)
        .arg("-I")
        .arg(include)
        .args(["firmware.c", ".fol/install/lib/libsteps.a", "-o"])
        .arg(&image));
    assert_eq!(warnings, "");
    fol_testkit::boot(&fol_testkit::CORTEX_M_MACHINE, &image, "FAULT\n")
}

#[test]
fn c_firmware_calls_a_fol_library_over_a_c_driver() {
    let Some(compiler) = fol_testkit::cortex_m_c_compiler() else {
        fol_testkit::skip("no Cortex-M C compiler or qemu-system-arm");
        return;
    };
    let fixture = TempFixture::new("fol_cortex_m");
    for optimize in ["debug", "release-safe"] {
        let root = build_library(fixture.path(), &compiler, optimize);
        for options in [
            &["-O0", "-DOVERFLOW"][..],
            &["-O1", "-DFAR_SAMPLE"],
            &["-O2", "-fno-builtin", "-Wl,--gc-sections"],
        ] {
            let output = run_firmware(&root, &compiler, options).expect("QEMU is installed");
            assert_eq!(output, "checks passed\nFAULT\n", "{optimize} {options:?}");
        }
        refuses_an_unreleased_keeper(&root, &compiler);
    }
}
