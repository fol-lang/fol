//! Programs for other processors under Linux, built without a compiler of C and
//! run in an emulator where one is installed.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::path::{Path, PathBuf};
use std::process::Command;

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "places", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "places", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

const PROGRAM: &str = r#"use std: pkg = {"std"};

pro[] pick(values: vec[int], place: int): int = {
    return values[place];
};

pro[] main(): int = {
    var values: vec[int] = {3, 5, 8};
    std::io::write(.int_to_str(pick(values, 2)) + "\n");
    return pick(values, 3);
};
"#;

fn build(package: &Path, target: &str) -> PathBuf {
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::write(package.join("build.fol"), BUILD).unwrap();
    std::fs::write(package.join("src/main.fol"), PROGRAM).unwrap();
    let nothing = package.join("nothing");
    std::fs::create_dir_all(&nothing).unwrap();
    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/library");
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--release", "--target", target])
        .arg("--std-root")
        .arg(library)
        .current_dir(package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", package.join("cache"))
        .env("PATH", &nothing)
        .env_remove("CC_aarch64_unknown_linux_gnu")
        .env_remove("CC_riscv64gc_unknown_linux_gnu")
        .env_remove("FOL_LINKER")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "{target}: {error}");
    let mut open = vec![package.join(".fol/install")];
    while let Some(place) = open.pop() {
        for entry in std::fs::read_dir(place).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else if path.file_name().is_some_and(|name| name == "places") {
                return path;
            }
        }
    }
    panic!("{target}: no program was installed");
}

/// The folder in which the C library of another processor lies, by asking its
/// compiler.
fn system_of(compiler: &str) -> Option<PathBuf> {
    let loader = Command::new(compiler)
        .arg("-print-file-name=libc.so.6")
        .output()
        .ok()?;
    let file = PathBuf::from(String::from_utf8_lossy(&loader.stdout).trim());
    Some(file.parent()?.parent()?.to_path_buf())
}

#[test]
fn programs_for_other_processors_need_no_compiler_of_c() {
    let targets = [
        (
            "aarch64-linux-gnu",
            "qemu-aarch64",
            fol_testkit::aarch64_c_compiler(),
        ),
        (
            "riscv64-linux-gnu",
            "qemu-riscv64",
            fol_testkit::riscv64_c_compiler(),
        ),
    ];
    let fixture = TempFixture::new("native_linux_targets");
    for (target, emulator, compiler) in targets {
        let program = build(&fixture.path().join(target), target);
        let Some(system) = compiler.as_deref().and_then(system_of) else {
            fol_testkit::skip(&format!("no system for {target} to run on"));
            continue;
        };
        let run = Command::new(emulator)
            .arg("-L")
            .arg(system)
            .arg(program)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.stdout, b"8\n", "{target}: {error}");
        assert_eq!(run.status.code(), Some(101), "{target}: {error}");
        assert!(error.contains("index out of bounds"), "{target}: {error}");
        assert!(error.contains("at src/main.fol:4"), "{target}: {error}");
    }
}
