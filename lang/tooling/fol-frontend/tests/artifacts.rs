use fol_frontend::{run_command_from_args_in_dir, FrontendArtifactKind};
use std::fs;

fn semantic_bin_build() -> &'static str {
    concat!(
        "pro[] build(): non = {\n",
        "    var build = .build();\n",
        "    build.meta({ name = \"demo\", version = \"0.1.0\" });\n",
        "    var graph = build.graph();\n",
        "    var app = graph.add_exe({ name = \"demo\", root = \"src/main.fol\" });\n",
        "    graph.install(app);\n",
        "    graph.add_run(app);\n",
        "};\n",
    )
}

fn temp_root(label: &str) -> fol_testkit::TempFixture {
    fol_testkit::TempFixture::new(&format!("fol_frontend_artifacts_{label}"))
}

#[test]
fn build_and_emit_commands_report_explicit_root_artifacts() {
    let root = temp_root("build_emit");
    fs::create_dir_all(root.join("src")).expect("should create source root");
    fs::write(root.join("build.fol"), semantic_bin_build()).expect("should write build");
    fs::write(
        root.join("src/main.fol"),
        "fun[] main(): int = {\n    return 0\n};\n",
    )
    .expect("should write source");

    let (_, build) =
        run_command_from_args_in_dir(["fol", "code", "build"], &root).expect("build should pass");
    let (_, emit) = run_command_from_args_in_dir(["fol", "code", "emit", "lowered"], &root)
        .expect("emit lowered should pass");

    assert!(build
        .artifacts
        .iter()
        .any(|artifact| artifact.kind == FrontendArtifactKind::BuildRoot));
    assert!(emit
        .artifacts
        .iter()
        .any(|artifact| artifact.kind == FrontendArtifactKind::BuildRoot));
    assert!(build.summary.contains(".fol/build/debug"));
    assert!(emit.summary.contains(".fol/build/emit/lowered"));

    fs::remove_dir_all(root).ok();
}
