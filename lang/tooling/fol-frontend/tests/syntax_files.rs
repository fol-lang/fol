//! Files of a package that are damaged.

use fol_frontend::run_command_from_args_in_dir;
use std::fs;

const BUILD: &str = "pro[] build(): non = {
    var build = .build();
    build.meta({ name = \"app\", version = \"0.1.0\" });
    var graph = build.graph();
    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });
    graph.install(app);
};
";

fn package(label: &str, build: &str) -> fol_testkit::TempFixture {
    let root = fol_testkit::TempFixture::new(&format!("fol_frontend_syntax_{label}"));
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("build.fol"), build).unwrap();
    fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = { return 0; };\n",
    )
    .unwrap();
    root
}

#[test]
fn a_damaged_lockfile_is_named_with_its_line() {
    let root = package("lock", BUILD);
    let lockfile = root.join("fol.lock");
    let damaged = "version: 2\n- package: tiny\n  sorce: git\n";
    fs::write(&lockfile, damaged).unwrap();

    let error = run_command_from_args_in_dir(["fol", "pack", "fetch", "--locked"], &root)
        .expect_err("a damaged lockfile");
    let place = error.diagnostics()[0].primary_location().expect("a place");
    assert_eq!((place.line, place.column), (3, 1));
    assert!(place.file.as_deref().unwrap().ends_with("fol.lock"));
    assert_eq!(fs::read_to_string(&lockfile).unwrap(), damaged);

    let (_, fetched) = run_command_from_args_in_dir(["fol", "pack", "fetch"], &root).unwrap();
    assert!(
        fetched.summary.contains("replaced the damaged lockfile")
            && fetched.summary.contains("(line 3: "),
        "{}",
        fetched.summary
    );
    let (_, again) = run_command_from_args_in_dir(["fol", "pack", "fetch"], &root).unwrap();
    assert!(!again.summary.contains("replaced"), "{}", again.summary);
}

#[test]
fn every_mistake_in_the_files_of_a_build_is_reported() {
    let broken = "fun[exp] a(): int = { return 1 +; };\nfun[exp] b(): int = { return * 2; };\n";
    let build = format!("use steps: loc = {{\"steps\"}};\n{BUILD}");
    let root = package("build", &build);
    fs::create_dir_all(root.join("steps")).unwrap();
    fs::write(root.join("steps/a.fol"), broken).unwrap();
    let error = run_command_from_args_in_dir(["fol", "code", "check"], &root)
        .expect_err("a module that does not parse");
    let lines: Vec<usize> = error
        .diagnostics()
        .iter()
        .map(|found| found.primary_location().expect("a place").line)
        .collect();
    assert_eq!(lines, [1, 2], "{:#?}", error.diagnostics());
}
