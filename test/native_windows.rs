//! Programs for Windows. Where Wine is installed they run too, and both builds
//! have to print what the program for Linux prints.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "windows", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "windows", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

/// Builds the program and returns its file.
fn build(package: &Path, arguments: &[&str]) -> PathBuf {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::write(package.join("build.fol"), BUILD).unwrap();
    let source = repository.join("test/windows/main.fol");
    std::fs::copy(source, package.join("src/main.fol")).unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--std-root"])
        .arg(repository.join("lang/library"))
        .args(arguments)
        .current_dir(package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", package.join("cache"))
        // A Windows program needs no compiler of C.
        .env("CC", "false")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "{arguments:?}: {error}");
    let installed = package.join(".fol/install");
    let find = |place: PathBuf| {
        let files = std::fs::read_dir(place).ok()?;
        let mut files = files.filter_map(|file| Some(file.ok()?.path()));
        files.find(|file| file.file_stem().is_some_and(|name| name == "windows"))
    };
    let target = std::fs::read_dir(&installed).unwrap();
    let places = target.map(|entry| entry.unwrap().path().join("bin"));
    let mut places = std::iter::once(installed.join("bin")).chain(places);
    places.find_map(find).expect("an installed program")
}

/// The code and all output of a program.
fn run(mut command: Command) -> (Option<i32>, String) {
    let output = command.stdin(Stdio::null()).output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8_lossy(&text).replace("\r\n", "\n");
    (output.status.code(), text)
}

#[test]
fn a_program_does_the_same_on_windows() {
    let fixture = TempFixture::new("native_windows");
    let expected = include_str!("windows/main.txt");
    let linux = build(&fixture.path().join("linux"), &[]);
    let expected = (Some(101), expected.to_string());
    assert_eq!(run(Command::new(linux)), expected);

    let wine = |program: &Path| {
        let mut command = Command::new("wine");
        command.arg(program).env("WINEDEBUG", "-all");
        command.env("WINEPREFIX", fixture.path().join("wine"));
        command
    };
    // The first start tells that it makes its folder.
    let has_wine = wine(Path::new("wineboot")).output().is_ok();
    for profile in [&[][..], &["--release"][..]] {
        let package = fixture.path().join(format!("windows{}", profile.len()));
        let arguments = [&["--target", "x86_64-windows-gnu"], profile].concat();
        let program = build(&package, &arguments);
        assert_eq!(program.extension().unwrap(), "exe");
        let file = std::fs::read(&program).unwrap();
        assert!(file.starts_with(b"MZ") && file[64..].starts_with(b"PE\0\0"));
        if has_wine {
            assert_eq!(run(wine(&program)), expected, "{profile:?}");
        }
    }
}
