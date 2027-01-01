use super::{hash, sources, Kept, Standing};
use crate::proof::ProofSummary;
use crate::run_command_from_args_in_dir;
use crate::test_env::{EnvironmentGuard, FRONTEND_ENV_KEYS};
use fol_testkit::TempFixture;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const BUILD: &str = "\
pro[] build(): non = {
    var build = .build();
    build.meta({ name = \"app\", version = \"0.1.0\" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = \"app\",
        root = \"src/main.fol\",
        target = graph.standard_target(),
        optimize = graph.standard_optimize(),
    });
    graph.install(app);
};
";
const MAIN: &str = "pro[] main(): int = { return size(); };\n";

/// A program of two sources.
struct Program {
    root: TempFixture,
    _environment: EnvironmentGuard,
}

impl Program {
    fn new(name: &str) -> Self {
        let environment = EnvironmentGuard::removed(FRONTEND_ENV_KEYS);
        let root = TempFixture::new(name);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("build.fol"), BUILD).unwrap();
        fs::write(root.join("src/main.fol"), MAIN).unwrap();
        fs::write(root.join("src/size.fol"), size(1)).unwrap();
        fs::create_dir(root.join(".fol")).unwrap();
        settle();
        Self {
            root,
            _environment: environment,
        }
    }

    /// Runs a command and tells whether all its results were kept ones.
    fn run(&self, command: &[&str]) -> Result<bool, String> {
        let words = ["fol", "code"].iter().chain(command).copied();
        let (_, result) = run_command_from_args_in_dir(words, self.root.to_path_buf())
            .map_err(|error| format!("{error:?}"))?;
        let stages = result.timing.expect("the command has stages").stages;
        let work = ["parse", "check", "codegen", "link"];
        let mut work = stages
            .iter()
            .filter(|stage| work.contains(&&*stage.label))
            .peekable();
        assert!(work.peek().is_some(), "{stages:?}");
        Ok(work.all(|stage| stage.cached))
    }

    /// Runs the newest program that was built.
    fn answer(&self) -> i32 {
        let program = self.root.join(".fol/install/bin/app");
        let status = std::process::Command::new(program).status().unwrap();
        status.code().expect("the program ends by itself")
    }

    fn built(&self) -> PathBuf {
        let (_, result) =
            run_command_from_args_in_dir(["fol", "code", "build"], self.root.to_path_buf())
                .unwrap();
        let mut paths = result.artifacts.into_iter().filter_map(|one| one.path);
        paths.find(|path| path.is_file()).expect("a product")
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.root.join(name), text).unwrap();
        settle();
    }
}

fn size(answer: u32) -> String {
    format!("fun[] size(): int = {{ return {answer}; }};\n")
}

/// Waits until the time of the last change is a time before.
fn settle() {
    std::thread::sleep(Duration::from_millis(60));
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn a_program_is_built_again_only_after_a_change() {
    let program = Program::new("fol_standing_build");
    assert_eq!(program.run(&["build"]), Ok(false));
    assert_eq!(program.run(&["build"]), Ok(true), "nothing changed");
    assert_eq!(program.answer(), 1);

    program.write("src/size.fol", &size(2));
    assert_eq!(program.run(&["build"]), Ok(false), "a source changed");
    assert_eq!(program.answer(), 2);
    assert_eq!(program.run(&["build"]), Ok(true));

    program.write("src/size.fol", &size(1));
    assert_eq!(program.run(&["build"]), Ok(false), "a source changed back");
    assert_eq!(program.answer(), 1);

    program.write("src/more.fol", &size(3));
    program
        .run(&["build"])
        .expect_err("two routines share a name");
    fs::rename(
        program.root.join("src/more.fol"),
        program.root.join("src/size.fol"),
    )
    .unwrap();
    settle();
    assert_eq!(program.run(&["build"]), Ok(false), "a source was replaced");
    assert_eq!(program.answer(), 3);

    fs::remove_file(program.root.join("src/size.fol")).unwrap();
    program.run(&["build"]).expect_err("a source is gone");
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn a_product_that_is_gone_or_changed_is_built_again() {
    let program = Program::new("fol_standing_product");
    let product = program.built();
    assert_eq!(program.run(&["build"]), Ok(true));
    let whole = fs::read(&product).unwrap();

    fs::write(&product, "no program").unwrap();
    assert_eq!(program.run(&["build"]), Ok(false));
    assert!(fs::read(&product).unwrap() == whole);

    fs::remove_file(&product).unwrap();
    assert_eq!(program.run(&["build"]), Ok(false));
    assert!(fs::read(&product).unwrap() == whole);

    fs::remove_file(program.root.join(".fol/install/bin/app")).unwrap();
    assert_eq!(program.run(&["build"]), Ok(true));
    assert_eq!(program.answer(), 1, "a kept product is installed again");
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn settings_have_results_of_their_own() {
    let program = Program::new("fol_standing_settings");
    assert_eq!(program.run(&["build"]), Ok(false));
    assert_eq!(program.run(&["build", "--release"]), Ok(false));
    assert_eq!(program.run(&["build"]), Ok(true));
    assert_eq!(program.run(&["build", "--release"]), Ok(true));

    let release = BUILD.replace("graph.standard_optimize()", "\"release-fast\"");
    program.write("build.fol", &release);
    assert_eq!(program.run(&["build"]), Ok(false), "build.fol changed");
}

#[test]
fn a_check_is_repeated_only_after_a_change() {
    let program = Program::new("fol_standing_check");
    assert_eq!(program.run(&["check"]), Ok(false));
    assert_eq!(program.run(&["check"]), Ok(true));
    program.write("src/size.fol", "fun[] size(): int = { return \"one\"; };\n");
    for _ in 0..2 {
        program.run(&["check"]).expect_err("a text is no number");
    }
    program.write("src/size.fol", &size(1));
    assert_eq!(program.run(&["check"]), Ok(true), "the first result stands");
}

#[test]
fn a_result_holds_all_that_was_proven() {
    let root = TempFixture::new("fol_standing_kept");
    let folder = root.join("sources");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.fol"), "").unwrap();
    settle();
    let proofs = ProofSummary {
        theorems: 7,
        cached: 7,
        axioms: vec!["one: two".to_string()],
        has_proofs: true,
        fuzz_samples: 0,
    };
    let standing = Standing::of(&root, "it", "");
    assert_eq!(standing.read(), None);
    standing.keep(
        std::slice::from_ref(&folder),
        &[folder.join("a.fol")],
        &proofs,
    );
    let kept = Kept {
        products: vec![folder.join("a.fol")],
        proofs,
    };
    assert_eq!(standing.read(), Some(kept));
    assert_eq!(Standing::of(&root, "it", "other").read(), None);

    let text = fs::read_to_string(&standing.file).unwrap();
    for cut in [0, 1, text.len() / 2, text.len() - 1] {
        fs::write(&standing.file, &text[..cut]).unwrap();
        assert_eq!(standing.read(), None, "a result without its end");
    }
}

#[test]
fn a_source_that_changes_during_the_work_leaves_no_result() {
    let root = TempFixture::new("fol_standing_race");
    let folder = root.join("sources");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.fol"), "").unwrap();
    settle();
    type Change = fn(&Path);
    let changes: [Change; 4] = [
        |folder| fs::write(folder.join("a.fol"), "").unwrap(),
        |folder| fs::write(folder.join("b.fol"), "").unwrap(),
        |folder| fs::rename(folder.join("b.fol"), folder.join("c.fol")).unwrap(),
        |folder| fs::remove_file(folder.join("c.fol")).unwrap(),
    ];
    for (number, change) in changes.into_iter().enumerate() {
        let standing = Standing::of(&root, &format!("{number}"), "");
        change(&folder);
        standing.keep(std::slice::from_ref(&folder), &[], &ProofSummary::default());
        assert_eq!(standing.read(), None, "change {number}");
        settle();
    }
}

#[test]
fn the_sum_of_sources_sees_names_and_texts_only_of_sources() {
    let root = TempFixture::new("fol_standing_sum");
    fs::create_dir_all(root.join("a/b")).unwrap();
    fs::create_dir_all(root.join(".fol")).unwrap();
    fs::write(root.join("a/b/one.fol"), "1").unwrap();
    let sum = || sources(&root).unwrap().0;
    let first = sum();
    fs::write(root.join("a/notes.txt"), "1").unwrap();
    fs::write(root.join(".fol/two.fol"), "1").unwrap();
    assert_eq!(sum(), first);
    fs::write(root.join("a/two.asm"), "1").unwrap();
    let second = sum();
    fs::rename(root.join("a/two.asm"), root.join("a/b/two.asm")).unwrap();
    let third = sum();
    fs::write(root.join("a/b/two.asm"), "2").unwrap();
    let all = [first, second, third, sum()];
    for (place, one) in all.iter().enumerate() {
        assert!(!all[..place].contains(one), "{all:x?}");
    }
}

#[test]
fn hashes_tell_lengths_and_places_apart() {
    let texts: [&[u8]; 7] = [
        b"",
        b"\0",
        b"\0\0",
        b"\0\0\0\0\0\0\0\0",
        b"\0\0\0\0\0\0\0\0\0",
        b"aaaaaaaabbbbbbbb",
        b"bbbbbbbbaaaaaaaa",
    ];
    let sums = texts.map(hash);
    for (place, one) in sums.iter().enumerate() {
        assert!(!sums[..place].contains(one), "{sums:x?}");
    }
}
