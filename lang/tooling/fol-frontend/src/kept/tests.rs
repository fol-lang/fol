//! Edits programs step by step. After each step the program that was changed has
//! to do what one does that was built from nothing.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod random;
mod steps;

use super::{undamaged, Known, Lines, Program};
use crate::run_command_from_args_in_dir;
use crate::test_env::{EnvironmentGuard, FRONTEND_ENV_KEYS};
use fol_testkit::TempFixture;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BUILD: &str = "\
pro[] build(): non = {
    var build = .build();
    build.meta({ name = \"app\", version = \"0.1.0\" });
    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });
    var graph = build.graph();
    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });
    graph.install(app);
};
";

/// How a build came to its program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// Only the routines that changed were built.
    Changed,
    /// All of it was built.
    Whole,
    /// Not at all, as the sources have an error.
    Fails,
}

/// The program in a file, unless the file is damaged.
fn read(file: &Path) -> Option<Program> {
    let bytes = fs::read(file).ok()?;
    let mut from = undamaged(&bytes)?;
    let known = Known::read(&mut from)?;
    Program::read(known, from)
}

/// A package, and a copy of it that is always built from nothing.
struct Package {
    root: TempFixture,
    sources: HashMap<String, String>,
    /// How often the program was changed since all of it was built.
    edits: u32,
    _environment: EnvironmentGuard,
}

impl Package {
    fn new(name: &str, sources: &[(&str, &str)]) -> Self {
        let environment = EnvironmentGuard::removed(FRONTEND_ENV_KEYS);
        let sources = sources
            .iter()
            .map(|(name, text)| (name.to_string(), text.to_string()));
        let package = Self {
            root: TempFixture::new(name),
            sources: sources.collect(),
            edits: 0,
            _environment: environment,
        };
        package.write("edited");
        package
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.root.join(name).join("app")
    }

    fn write(&self, name: &str) {
        let folder = self.folder(name);
        fs::remove_dir_all(folder.join("src")).ok();
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::write(folder.join("build.fol"), BUILD).unwrap();
        for (source, text) in &self.sources {
            fs::write(folder.join("src").join(source), text).unwrap();
        }
    }

    fn replace(&mut self, source: &str, from: &str, to: &str) {
        let text = self.sources.get_mut(source).expect("the source exists");
        assert_eq!(text.matches(from).count(), 1, "{from}");
        *text = text.replacen(from, to, 1);
    }

    /// Builds the program in a folder, or returns the errors without its path.
    fn build(&self, name: &str) -> Result<(), String> {
        let std_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../library");
        let std_root = std_root.to_str().expect("a plain path");
        let words = ["fol", "code", "build", "--std-root", std_root];
        let built = run_command_from_args_in_dir(words, self.folder(name));
        let folder = self.folder(name).display().to_string();
        built
            .map(|_| ())
            .map_err(|error| format!("{error:?}").replace(&folder, ""))
    }

    /// The program that was linked, which is installed as a copy.
    fn linked(&self, name: &str) -> PathBuf {
        let folder = self
            .folder(name)
            .join(".fol/build/debug/bin/x86_64-unknown-linux-gnu");
        let mut files = fs::read_dir(folder).unwrap();
        files.next().unwrap().unwrap().path()
    }

    fn run(&self, name: &str) -> Output {
        let mut program = Command::new(self.folder(name).join(".fol/install/bin/app"));
        program.current_dir(self.root.path());
        program.output().expect("the program runs")
    }

    fn kept_file(&self) -> Option<PathBuf> {
        let folder = self.folder("edited").join(".fol/build/checked");
        let files = fs::read_dir(folder)
            .ok()?
            .map(|entry| entry.unwrap().path());
        let mut kept = files.filter(|file| file.extension().is_some_and(|name| name == "code"));
        let file = kept.next();
        assert!(kept.next().is_none(), "one program is kept");
        file
    }

    /// How the last build came to the program that is kept now.
    fn way(&mut self) -> Way {
        let file = self.kept_file().expect("the program is kept");
        let edits = read(&file).expect("the file is whole").code.edits();
        let before = std::mem::replace(&mut self.edits, edits);
        match edits {
            0 => Way::Whole,
            _ if edits == before + 1 => Way::Changed,
            _ => panic!("{before} edits became {edits}"),
        }
    }

    /// Builds both programs and compares what they do, or the errors.
    fn compare(&mut self, what: &str) -> Way {
        self.write("edited");
        self.write("clean");
        fs::remove_dir_all(self.folder("clean").join(".fol")).ok();
        let (edited, clean) = (self.build("edited"), self.build("clean"));
        assert_eq!(edited, clean, "{what}: the errors");
        if let Err(error) = edited {
            println!("{what}: {error}");
            return Way::Fails;
        }
        let (edited, clean) = (self.run("edited"), self.run("clean"));
        assert_eq!(edited, clean, "{what}: the program");
        self.way()
    }
}

#[test]
fn a_damaged_file_gives_no_program() {
    let mut package = Package::new("fol_kept_damage", &steps::SOURCES);
    assert_eq!(package.compare("the first build"), Way::Whole);
    let file = package.kept_file().unwrap();
    let whole = fs::read(&file).unwrap();
    let program = read(&file).expect("the file is whole");
    program.write(&file);
    assert!(fs::read(&file).unwrap() == whole, "it is written as it was");

    for at in (0..whole.len()).step_by(whole.len() / 50) {
        let mut bytes = whole.clone();
        bytes[at] ^= 1;
        fs::write(&file, &bytes).unwrap();
        assert!(read(&file).is_none(), "byte {at}");
        fs::write(&file, &whole[..at]).unwrap();
        assert!(read(&file).is_none(), "{at} bytes");
    }
    package.replace("main.fol", "return 0;", "return 1;");
    assert_eq!(package.compare("a damaged file"), Way::Whole);
    package.replace("main.fol", "return 1;", "return 2;");
    assert_eq!(package.compare("a whole file"), Way::Changed);
}

#[test]
fn a_program_runs_on_while_it_is_changed() {
    const MAIN: &str = "\
use std: pkg = {\"std\"};

fun[] answer(): int = { return 1; };

pro[] main(): int = {
    std::time::sleep_ms(400);
    .echo(answer());
    return answer();
};
";
    let mut package = Package::new("fol_kept_running", &[("main.fol", MAIN)]);
    package.build("edited").unwrap();
    let mut old = Command::new(package.linked("edited"));
    let old = old.stdout(std::process::Stdio::piped()).spawn().unwrap();
    package.replace("main.fol", "return 1;", "return 2;");
    package.write("edited");
    package.build("edited").unwrap();
    assert_eq!(package.way(), Way::Changed);
    let old = old.wait_with_output().unwrap();
    assert_eq!((old.status.code(), &*old.stdout), (Some(1), &b"1\n"[..]));
    let new = package.run("edited");
    assert_eq!((new.status.code(), &*new.stdout), (Some(2), &b"2\n"[..]));
}

#[test]
fn lines_move_with_their_declarations() {
    let decls = vec![
        (1, 3, Some(0)),
        (4, 8, None),
        (9, 9, Some(2)),
        (9, 12, Some(2)),
        (13, 13, Some(1)),
        (13, 15, Some(2)),
    ];
    let lines = Lines {
        files: HashMap::from([("a.fol".to_string(), decls)]),
    };
    let now = |line| lines.now("a.fol", line);
    assert_eq!((now(1), now(3)), (Some(1), Some(3)));
    assert_eq!(now(5), None, "its text changed");
    assert_eq!((now(9), now(12)), (Some(11), Some(14)));
    assert_eq!(now(13), None, "two declarations disagree");
    assert_eq!((now(15), now(16)), (Some(17), None));
    assert_eq!(lines.now("b.fol", 1), None);
}

#[test]
fn unchanged_sources_give_the_same_program_again() {
    let mut package = Package::new("fol_kept_unchanged", &steps::SOURCES);
    assert_eq!(package.compare("the first build"), Way::Whole);
    let product = package.linked("edited");
    let first = fs::read(&product).unwrap();

    let other = package.folder("edited").join("other");
    fs::create_dir(&other).unwrap();
    let text = "fun[] other(): int = { return 1; };\n";
    fs::write(other.join("other.fol"), text).unwrap();
    package.build("edited").unwrap();
    assert!(fs::read(&product).unwrap() == first, "another source");

    fs::remove_file(&product).unwrap();
    package.build("edited").unwrap();
    assert!(fs::read(&product).unwrap() == first, "the product was lost");
    assert_eq!(package.way(), Way::Whole);
}
