//! Package graphs from real git repositories, judged by what the built
//! program prints.

use fol_frontend::{run_command_from_args_in_dir, FrontendArtifactKind};
use std::cell::Cell;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A dependency: alias, where it is, and the rest of the record.
type Needs<'a> = &'a [(&'a str, &'a str, &'a str)];

struct Site {
    root: fol_testkit::TempFixture,
    clock: Cell<u32>,
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=FOL", "-c", "user.email=fol@example.com"])
        .args(args)
        .current_dir(root)
        .output()
        .expect("git should run");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn version(raw: &str) -> String {
    format!("version = \"{raw}\"")
}

/// Writes a package whose `val` is its own value and those of its
/// dependencies, and which passes the `Value` of each of them around.
fn write_package(root: &Path, name: &str, value: i64, needs: Needs<'_>, extra: &str) {
    let mut build = String::new();
    let mut source = String::new();
    let mut sum = value.to_string();
    for (alias, target, rest) in needs {
        let kind = if target.starts_with("git+") {
            "git"
        } else {
            "loc"
        };
        let rest = if rest.is_empty() {
            String::new()
        } else {
            format!(", {rest}")
        };
        writeln!(
            build,
            "    build.add_dep({{ alias = \"{alias}\", source = \"{kind}\", target = \"{target}\"{rest} }});"
        )
        .unwrap();
        writeln!(
            source,
            "use {alias}: pkg = {{\"{alias}\"}};\n\
             fun[exp] take_{alias}(v: {alias}::Value): int = {{ return v.x; }};\n\
             fun[exp] make_{alias}(): {alias}::Value = {{ return {alias}::make(); }};"
        )
        .unwrap();
        write!(sum, " + {alias}::val()").unwrap();
    }
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("build.fol"),
        format!(
            "pro[] build(): non = {{\n    var build = .build();\n    \
             build.meta({{ name = \"{name}\", version = \"0.1.0\" }});\n{build}{extra}    \
             var graph = build.graph();\n    \
             var lib = graph.add_static_lib({{ name = \"{name}\", root = \"src/lib.fol\" }});\n    \
             graph.install(lib);\n}};\n"
        ),
    )
    .unwrap();
    fs::write(
        root.join("src/lib.fol"),
        format!(
            "{source}typ[exp] Value: rec = {{ x: int }};\n\
             fun[exp] val(): int = {{ return {sum}; }};\n\
             fun[exp] make(): Value = {{ var v: Value = {{ x = {value} }}; return v; }};\n"
        ),
    )
    .unwrap();
}

impl Site {
    fn new(label: &str) -> Self {
        let root = fol_testkit::TempFixture::new(&format!("fol_package_graph_{label}"));
        fs::create_dir_all(root.path()).unwrap();
        Self {
            root,
            clock: Cell::new(0),
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }

    fn url(&self, repository: &str) -> String {
        format!(
            "git+file://{}",
            self.at("remotes").join(repository).display()
        )
    }

    /// Commits a package to its repository and tags it.
    fn release(&self, repository: &str, tag: &str, value: i64, needs: Needs<'_>) {
        let root = self.at("remotes").join(repository);
        if !root.join(".git").exists() {
            fs::create_dir_all(&root).unwrap();
            git(&root, &["init", "-q", "-b", "main"]);
        }
        write_package(&root, repository, value, needs, "");
        self.commit(repository, tag);
    }

    fn commit(&self, repository: &str, tag: &str) {
        let root = self.at("remotes").join(repository);
        self.clock.set(self.clock.get() + 1);
        git(&root, &["add", "-A"]);
        git(
            &root,
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                &format!("{}", self.clock.get()),
            ],
        );
        git(&root, &["tag", tag]);
    }

    /// Writes a program that prints each expression.
    fn app(&self, name: &str, needs: Needs<'_>, extra: &str, prints: &[&str]) {
        let root = self.at(name);
        let extra = format!(
            "    build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n{extra}"
        );
        write_package(&root, name.rsplit('/').next().unwrap(), 0, needs, &extra);
        let build = fs::read_to_string(root.join("build.fol")).unwrap();
        let build = build
            .replace("add_static_lib", "add_exe")
            .replace("src/lib.fol", "src/main.fol");
        fs::write(root.join("build.fol"), build).unwrap();
        fs::remove_file(root.join("src/lib.fol")).unwrap();
        let mut source = String::from("use std: pkg = {\"std\"};\n");
        for (alias, _, _) in needs {
            writeln!(source, "use {alias}: pkg = {{\"{alias}\"}};").unwrap();
        }
        source.push_str("pro[] main(): int = {\n");
        for print in prints {
            writeln!(source, "    std::io::echo_int({print});").unwrap();
        }
        source.push_str("    return 0;\n};\n");
        fs::write(root.join("src/main.fol"), source).unwrap();
    }

    fn call(
        &self,
        app: &str,
        args: &[&str],
    ) -> Result<fol_frontend::FrontendCommandResult, String> {
        let args = ["fol"].iter().chain(args).copied();
        run_command_from_args_in_dir(args, self.at(app))
            .map(|(_, result)| result)
            .map_err(|error| {
                let found = error
                    .diagnostics()
                    .iter()
                    .flat_map(|found| std::iter::once(&found.message).chain(&found.notes).cloned());
                let notes = error.notes().iter().cloned();
                [error.message().to_string()]
                    .into_iter()
                    .chain(found)
                    .chain(notes)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
    }

    fn fetch(&self, app: &str, args: &[&str]) -> Result<String, String> {
        let args: Vec<&str> = ["pack", "fetch"].iter().chain(args).copied().collect();
        self.call(app, &args).map(|result| result.summary)
    }

    /// Builds the program and returns the numbers that it prints.
    fn run(&self, app: &str, args: &[&str]) -> Result<Vec<i64>, String> {
        let args: Vec<&str> = ["code", "build"].iter().chain(args).copied().collect();
        let built = self.call(app, &args)?;
        let binary = built
            .artifacts
            .into_iter()
            .find(|artifact| artifact.kind == FrontendArtifactKind::Binary)
            .and_then(|artifact| artifact.path)
            .expect("a build makes a program");
        let output = Command::new(binary).output().expect("the program runs");
        assert!(output.status.success(), "{output:?}");
        Ok(String::from_utf8(output.stdout)
            .unwrap()
            .split_whitespace()
            .map(|number| number.parse().unwrap())
            .collect())
    }

    fn lock(&self, app: &str) -> String {
        fs::read_to_string(self.at(app).join("fol.lock")).unwrap()
    }

    fn edit(&self, path: &str, from: &str, to: &str) {
        let path = self.at(path);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{text}");
        fs::write(path, text.replace(from, to)).unwrap();
    }

    /// Lets a package ask for a minimum version of FOL.
    fn require_fol(&self, package: &str, minimum: &str) {
        let call = format!("    build.require_fol({{ minimum = \"{minimum}\" }});\n");
        let meta = "    build.meta(";
        self.edit(
            &format!("{package}/build.fol"),
            meta,
            &format!("{call}{meta}"),
        );
    }

    /// `leaf` in two incompatible versions.
    fn with_leaves(label: &str) -> Self {
        let site = Self::new(label);
        site.release("leaf", "v0.1.0", 1, &[]);
        site.release("leaf", "v0.2.0", 2, &[]);
        site
    }

    fn override_leaf(&self, path: &str) -> String {
        format!("overrides:\n  {}: {path}\n", self.url("leaf"))
    }
}

fn override_dep(target: &str, rest: &str) -> String {
    format!("    build.override_dep({{ match_target = \"{target}\", {rest} }});\n")
}

#[test]
fn two_versions_of_a_parent_keep_their_own_dependencies_in_any_order() {
    let site = Site::with_leaves("same_name_parents");
    let leaf = site.url("leaf");
    site.release("mid", "v1.0.0", 10, &[("leaf", &leaf, &version("^0.1.0"))]);
    site.release("mid", "v2.0.0", 20, &[("leaf", &leaf, &version("^0.2.0"))]);
    let mid = site.url("mid");
    let (old, new) = (version("^1.0.0"), version("^2.0.0"));
    let mut needs = [("m1", mid.as_str(), old.as_str()), ("m2", &mid, &new)];
    let mut locks = Vec::new();
    for app in ["app", "swapped"] {
        site.app(app, &needs, "", &["m1::val()", "m2::val()"]);
        let summary = site.fetch(app, &[]).unwrap();
        assert!(
            summary.contains("leaf split: mid v1.0.0 -> v0.1.0, mid v2.0.0 -> v0.2.0"),
            "{summary}"
        );
        assert_eq!(site.run(app, &[]).unwrap(), [11, 22]);
        assert_eq!(site.run(app, &["--locked"]).unwrap(), [11, 22]);
        locks.push(site.lock(app));
        needs.reverse();
    }
    assert_eq!(locks[0], locks[1]);
}

#[test]
fn parents_that_agree_share_types_next_to_a_third_that_does_not() {
    let site = Site::with_leaves("three_parents");
    let leaf = site.url("leaf");
    for (name, value, wanted) in [
        ("a", 10, "^0.1.0"),
        ("b", 20, "^0.1.0"),
        ("c", 40, "^0.2.0"),
    ] {
        site.release(name, "v0.1.0", value, &[("leaf", &leaf, &version(wanted))]);
    }
    let (a, b, c, any) = (
        site.url("a"),
        site.url("b"),
        site.url("c"),
        version("^0.1.0"),
    );
    let mut needs = [
        ("a", a.as_str(), any.as_str()),
        ("b", &b, &any),
        ("c", &c, &any),
    ];
    for app in ["app", "swapped"] {
        site.app(
            app,
            &needs,
            "",
            &["b::take_leaf(a::make_leaf())", "c::val()"],
        );
        site.fetch(app, &[]).unwrap();
        assert_eq!(site.run(app, &[]).unwrap(), [1, 42]);
        needs.reverse();
    }
    site.app("wrong", &needs, "", &["c::take_leaf(a::make_leaf())"]);
    site.fetch("wrong", &[]).unwrap();
    let error = site.run("wrong", &[]).unwrap_err();
    assert!(
        error.contains("leaf-v0.1.0-") && error.contains("leaf-v0.2.0-"),
        "{error}"
    );
}

#[test]
fn two_aliases_of_one_version_are_one_package() {
    let site = Site::with_leaves("two_aliases");
    let (leaf, mid, any) = (site.url("leaf"), site.url("mid"), version("^0.1.0"));
    site.release("mid", "v0.1.0", 10, &[("leaf", &leaf, &any)]);
    let needs = [("colr", leaf.as_str(), any.as_str()), ("mid", &mid, &any)];
    site.app("app", &needs, "", &["mid::take_leaf(colr::make())"]);
    site.fetch("app", &[]).unwrap();
    assert_eq!(site.run("app", &[]).unwrap(), [1]);
}

#[test]
fn follows_changes_a_package_only_below_the_dependency_that_has_it() {
    let site = Site::with_leaves("follows");
    let (leaf, mid, any) = (site.url("leaf"), site.url("mid"), version("^0.1.0"));
    site.release("mid", "v0.1.0", 10, &[("leaf", &leaf, &any)]);
    site.release("top", "v0.1.0", 100, &[("mid", &mid, &any)]);
    site.release("top2", "v0.1.0", 200, &[("mid", &mid, &any)]);
    let (top, top2) = (site.url("top"), site.url("top2"));
    let newer = version("^0.2.0");
    let follows = format!("{any}, follows = {{ leaf = \"leaf\" }}");
    let mut needs = [
        ("leaf", leaf.as_str(), newer.as_str()),
        ("top", &top, &follows),
        ("top2", &top2, &any),
    ];
    for app in ["app", "swapped"] {
        site.app(app, &needs, "", &["top::val()", "top2::val()"]);
        site.fetch(app, &[]).unwrap();
        assert_eq!(site.run(app, &[]).unwrap(), [112, 211]);
        assert_eq!(site.run(app, &["--locked"]).unwrap(), [112, 211]);
        needs.reverse();
    }

    let typo = format!("{any}, follows = {{ laef = \"leaf\" }}");
    let extra = override_dep(
        "git+file:///nowhere/x",
        "source = \"loc\", target = \"../x\"",
    );
    let needs = [
        ("leaf", leaf.as_str(), newer.as_str()),
        ("top", &top, &typo),
    ];
    site.app("typo", &needs, &extra, &["top::val()"]);
    fs::write(
        site.at("typo/fol.work.local.yaml"),
        "overrides:\n  https://example.com/a/typo.git: ../x\n",
    )
    .unwrap();
    let summary = site.fetch("typo", &[]).unwrap();
    for expected in [
        "follows 'laef' on 'top' in 'typo' matches no dependency below it",
        "override_dep for 'git+file:///nowhere/x' in 'typo' matches no dependency",
        "workspace override for 'https://example.com/a/typo.git' matches no dependency",
    ] {
        assert!(summary.contains(expected), "{summary}");
    }
}

#[test]
fn a_local_override_stays_out_of_the_lockfile_and_ends_with_its_line() {
    for config in ["fol.work.local.yaml", "fol.work.yaml"] {
        let site = Site::with_leaves("local_override");
        let (leaf, mid, any) = (site.url("leaf"), site.url("mid"), version("^0.1.0"));
        site.release("mid", "v0.1.0", 10, &[("leaf", &leaf, &any)]);
        let needs = [("mid", mid.as_str(), any.as_str()), ("leaf", &leaf, &any)];
        site.app("app", &needs, "", &["mid::val()", "leaf::val()"]);
        write_package(&site.at("leaf_here"), "leaf", 7, &[], "");
        site.fetch("app", &[]).unwrap();
        let committed = site.lock("app");
        assert_eq!(site.run("app", &[]).unwrap(), [11, 1]);

        let members = if config == "fol.work.yaml" {
            "members:\n  - .\n"
        } else {
            ""
        };
        let rules = site.override_leaf("../leaf_here");
        let config = site.at("app").join(config);
        fs::write(&config, format!("{members}{rules}")).unwrap();
        assert_eq!(site.run("app", &[]).unwrap(), [17, 7]);
        site.fetch("app", &[]).unwrap();
        assert_eq!(site.lock("app"), committed);
        assert_eq!(site.run("app", &[]).unwrap(), [17, 7]);
        assert_eq!(site.run("app", &["--locked"]).unwrap(), [11, 1]);
        write_package(&site.at("leaf_here"), "leaf", 8, &[], "");
        assert_eq!(site.run("app", &[]).unwrap(), [18, 8]);

        fs::remove_file(&config).unwrap();
        assert_eq!(site.run("app", &[]).unwrap(), [11, 1]);
        site.fetch("app", &["--locked"]).unwrap();
        assert_eq!(site.run("app", &[]).unwrap(), [11, 1]);
    }
}

#[test]
fn an_override_may_need_packages_that_the_lockfile_does_not_have() {
    let site = Site::with_leaves("override_needs");
    let (leaf, any) = (site.url("leaf"), version("^0.1.0"));
    site.release("extra", "v1.0.0", 100, &[]);
    site.release("extra", "v1.1.0", 200, &[]);
    let extra = site.url("extra");
    let needs = [
        ("leaf", leaf.as_str(), any.as_str()),
        ("extra", &extra, &version("^1.0.0")),
    ];
    site.app("app", &needs, "", &["leaf::val()", "extra::val()"]);
    site.fetch("app", &[]).unwrap();
    let committed = site.lock("app");
    let raised = version("^1.1.0");
    write_package(
        &site.at("leaf_here"),
        "leaf",
        7,
        &[("extra", &extra, &raised)],
        "",
    );
    fs::write(
        site.at("app/fol.work.local.yaml"),
        site.override_leaf("../leaf_here"),
    )
    .unwrap();
    let error = site.run("app", &[]).unwrap_err();
    assert!(
        error.contains("^1.1.0") && error.contains("fol pack fetch"),
        "{error}"
    );
    site.fetch("app", &[]).unwrap();
    assert_eq!(site.run("app", &[]).unwrap(), [207, 200]);
    assert_eq!(site.lock("app"), committed);
    assert_eq!(site.run("app", &["--locked"]).unwrap(), [1, 100]);
}

#[test]
fn a_package_can_be_overridden_before_its_version_exists() {
    let site = Site::new("override_unreleased");
    let (leaf, soon) = (site.url("leaf"), version("^0.3.0"));
    site.app("app", &[("leaf", &leaf, &soon)], "", &["leaf::val()"]);
    write_package(&site.at("leaf_here"), "leaf", 7, &[], "");
    fs::write(
        site.at("app/fol.work.local.yaml"),
        site.override_leaf("../leaf_here"),
    )
    .unwrap();
    let summary = site.fetch("app", &[]).unwrap();
    assert!(summary.contains("has no pin in fol.lock"), "{summary}");
    assert_eq!(site.run("app", &[]).unwrap(), [7]);
    assert!(site.fetch("app", &["--locked"]).is_err());
    site.release("leaf", "v0.3.0", 3, &[]);
    site.fetch("app", &[]).unwrap();
    assert_eq!(site.run("app", &["--locked"]).unwrap(), [3]);
}

#[test]
fn a_change_of_the_build_file_is_never_built_with_the_old_package() {
    let site = Site::with_leaves("changed_build_file");
    let leaf = site.url("leaf");
    site.app(
        "app",
        &[("leaf", &leaf, &version("^0.1.0"))],
        "",
        &["leaf::val()"],
    );
    let error = site.run("app", &[]).unwrap_err();
    assert!(error.contains("/.fol/pkg/leaf' does not exist"), "{error}");
    site.fetch("app", &[]).unwrap();
    assert_eq!(site.run("app", &[]).unwrap(), [1]);

    let refused = |site: &Site| {
        for args in [&[][..], &["--locked"]] {
            let error = site.run("app", args).unwrap_err();
            assert!(error.contains("fol pack fetch"), "{error}");
        }
        site.fetch("app", &[]).unwrap();
    };
    let file = site.at("app/src/main.fol");
    let direct = ["code", "build", file.to_str().unwrap()];
    site.call("app", &direct).unwrap();
    let error = |site: &Site| site.call("app", &direct).unwrap_err();
    site.edit("app/build.fol", "^0.1.0", "^0.2.0");
    assert!(error(&site).contains("fol pack fetch"));
    refused(&site);
    assert_eq!(site.run("app", &[]).unwrap(), [2]);

    write_package(&site.at("leaf_here"), "leaf", 7, &[], "");
    let graph = "    var graph";
    let local = override_dep(&leaf, "source = \"loc\", target = \"../leaf_here\"");
    site.edit("app/build.fol", graph, &format!("{local}{graph}"));
    assert_eq!(site.run("app", &[]).unwrap(), [7]);
    site.fetch("app", &[]).unwrap();
    assert_eq!(site.run("app", &["--locked"]).unwrap(), [7]);
    let old = override_dep(
        &leaf,
        &format!("source = \"git\", target = \"{leaf}\", version = \"tag:v0.1.0\""),
    );
    site.edit("app/build.fol", &local, &old);
    refused(&site);
    assert_eq!(site.run("app", &[]).unwrap(), [1]);
    site.edit("app/build.fol", &old, "");
    refused(&site);
    assert_eq!(site.run("app", &[]).unwrap(), [2]);
}

#[test]
fn update_moves_requirements_to_the_newest_version_and_a_fetch_keeps_it() {
    let site = Site::with_leaves("update");
    site.release("other", "v1.0.0", 100, &[]);
    let (leaf, other) = (site.url("leaf"), site.url("other"));
    let (small, big) = (version("^0.1.0"), version("^1.0.0"));
    let needs = [
        ("leaf", leaf.as_str(), small.as_str()),
        ("aliased", &other, &big),
    ];
    site.app("app", &needs, "", &["leaf::val()", "aliased::val()"]);
    site.fetch("app", &[]).unwrap();
    site.release("leaf", "v0.1.9", 9, &[]);
    site.release("other", "v1.4.0", 400, &[]);
    site.release("other", "v2.0.0", 900, &[]);
    site.fetch("app", &[]).unwrap();
    assert_eq!(site.run("app", &[]).unwrap(), [1, 100]);

    let updated = site.call("app", &["pack", "update", "leaf"]).unwrap();
    assert!(
        updated
            .summary
            .contains("revisions changed: 1\nleaf: v0.1.0 ("),
        "{}",
        updated.summary
    );
    assert!(
        updated.summary.contains(") -> v0.1.9 ("),
        "{}",
        updated.summary
    );
    assert_eq!(site.run("app", &[]).unwrap(), [9, 100]);
    site.call("app", &["pack", "update", "aliased"]).unwrap();
    assert_eq!(site.run("app", &[]).unwrap(), [9, 400]);
    let error = site.call("app", &["pack", "update", "nobody"]).unwrap_err();
    assert!(
        error.contains("'nobody'") && error.contains("leaf, other"),
        "{error}"
    );

    site.release("leaf", "v0.1.10", 10, &[]);
    for args in [&[][..], &["--refresh"], &["--locked"]] {
        site.fetch("app", args).unwrap();
        assert_eq!(site.run("app", &["--locked"]).unwrap(), [9, 400]);
    }
    let all = site.call("app", &["pack", "update"]).unwrap();
    assert!(
        all.summary.contains("revisions changed: 1\n"),
        "{}",
        all.summary
    );
    assert_eq!(site.run("app", &[]).unwrap(), [10, 400]);
    let again = site.call("app", &["pack", "update"]).unwrap();
    assert!(again.summary.contains("pinned revisions unchanged"));
}

#[test]
fn replaced_versions_neither_block_a_graph_nor_make_a_circle() {
    let site = Site::new("replaced_versions");
    let one = version("^1.0.0");
    let gone = site.url("gone");
    site.release("a", "v1.0.0", 1, &[("gone", &gone, &one)]);
    site.release("a", "v1.2.0", 2, &[]);
    let (a, b, x, y) = (site.url("a"), site.url("b"), site.url("x"), site.url("y"));
    site.release("b", "v1.0.0", 10, &[("a", &a, &version("^1.2.0"))]);
    let next = version("^1.1.0");
    site.release("x", "v1.0.0", 1, &[("y", &y, &next)]);
    site.release("x", "v1.1.0", 11, &[]);
    site.release("y", "v1.0.0", 1, &[]);
    site.release("y", "v1.1.0", 2, &[("x", &x, &next)]);
    for (app, first, second, printed) in [
        ("dead", ("a", &a), ("b", &b), 14),
        ("circle", ("x", &x), ("y", &y), 24),
    ] {
        let mut needs = [
            (first.0, first.1.as_str(), one.as_str()),
            (second.0, second.1, &one),
        ];
        let print = format!("{}::val() + {}::val()", first.0, second.0);
        for order in ["one", "two"] {
            let app = format!("{app}_{order}");
            site.app(&app, &needs, "", &[&print]);
            site.fetch(&app, &[]).unwrap();
            assert_eq!(site.run(&app, &[]).unwrap(), [printed]);
            needs.reverse();
        }
        assert_eq!(
            site.lock(&format!("{app}_one")),
            site.lock(&format!("{app}_two"))
        );
    }
}

#[test]
fn a_chosen_store_follows_the_declared_local_path() {
    let site = Site::new("chosen_store");
    write_package(&site.at("l1"), "leaf", 1, &[], "");
    write_package(&site.at("l2"), "leaf", 2, &[], "");
    site.app("app", &[("leaf", "../l1", "")], "", &["leaf::val()"]);
    let store = site.at("store");
    let args = ["--package-store-root", store.to_str().unwrap()];
    site.fetch("app", &args).unwrap();
    assert_eq!(site.run("app", &args).unwrap(), [1]);
    site.edit("app/build.fol", "../l1", "../l2");
    assert_eq!(site.run("app", &args).unwrap(), [2]);

    let other = site.at("other");
    write_package(&other.join("leaf"), "mine", 9, &[], "");
    let args = ["--package-store-root", other.to_str().unwrap()];
    let error = site.fetch("app", &args).unwrap_err();
    assert!(error.contains("has its own package 'leaf'"), "{error}");
    assert!(other.join("leaf/src/lib.fol").is_file());
}

#[test]
fn moved_and_deleted_tags_do_not_change_or_break_a_pinned_package() {
    let site = Site::with_leaves("moved_tags");
    let leaf = site.url("leaf");
    site.app(
        "app",
        &[("leaf", &leaf, &version("^0.1.0"))],
        "",
        &["leaf::val()"],
    );
    site.fetch("app", &[]).unwrap();
    let remote = site.at("remotes/leaf");
    git(&remote, &["tag", "-f", "v0.1.0", "v0.2.0"]);
    site.fetch("app", &[]).unwrap();
    assert_eq!(site.run("app", &["--locked"]).unwrap(), [1]);
    let refreshed = site.fetch("app", &["--refresh"]).unwrap();
    assert!(!refreshed.contains("pins 'leaf'"), "{refreshed}");
    assert_eq!(site.run("app", &[]).unwrap(), [2]);

    let good = site.lock("app");
    let pinned = git(&remote, &["rev-parse", "v0.2.0^{commit}"]);
    let first = git(&remote, &["rev-list", "--max-parents=0", "main"]);
    fs::write(site.at("app/fol.lock"), good.replace(&pinned, &first)).unwrap();
    let edited = site.fetch("app", &["--locked"]).unwrap();
    assert!(
        edited.contains("fol.lock pins 'leaf' v0.1.0 at"),
        "{edited}"
    );

    git(&remote, &["tag", "-d", "v0.1.0"]);
    git(&remote, &["tag", "v0.1.1", &first]);
    fs::remove_file(site.at("app/fol.lock")).unwrap();
    site.fetch("app", &[]).unwrap();
    assert!(site.lock("app").contains("tag: v0.1.1\n"));
}

#[test]
fn a_locked_build_needs_no_remote_and_a_moved_project_none_of_its_paths() {
    let site = Site::with_leaves("offline");
    let (leaf, mid, any) = (site.url("leaf"), site.url("mid"), version("^0.1.0"));
    site.release("mid", "v0.1.0", 10, &[("leaf", &leaf, &any)]);
    let needs = [("mid", mid.as_str(), any.as_str())];
    site.app("first/app", &needs, "", &["mid::val()"]);
    site.fetch("first/app", &[]).unwrap();
    fs::rename(site.at("remotes"), site.at("remotes-away")).unwrap();
    assert_eq!(site.run("first/app", &["--locked"]).unwrap(), [11]);
    fs::rename(site.at("first"), site.at("second")).unwrap();
    fs::remove_dir_all(site.at("second/app/.fol/cache")).unwrap();
    assert_eq!(site.run("second/app", &["--locked"]).unwrap(), [11]);
    fs::remove_dir_all(site.at("second/app/.fol/pkg/git")).unwrap();
    assert_eq!(site.run("second/app", &["--locked"]).unwrap(), [11]);
    assert_eq!(site.run("second/app", &[]).unwrap(), [11]);

    fs::remove_dir_all(site.at("second/app/.fol")).unwrap();
    let error = site.run("second/app", &[]).unwrap_err();
    assert!(error.contains("not on this machine"), "{error}");
    fs::rename(site.at("remotes-away"), site.at("remotes")).unwrap();
    assert_eq!(site.run("second/app", &["--locked"]).unwrap(), [11]);
}

#[test]
fn an_edited_store_is_put_right_by_a_fetch() {
    let site = Site::with_leaves("edited_store");
    let leaf = site.url("leaf");
    site.app(
        "app",
        &[("leaf", &leaf, &version("^0.1.0"))],
        "",
        &["leaf::val()"],
    );
    site.fetch("app", &[]).unwrap();
    site.edit("app/.fol/pkg/leaf/src/lib.fol", "return 1;", "return 5;");
    assert_eq!(site.run("app", &[]).unwrap(), [5]);
    site.fetch("app", &["--locked"]).unwrap();
    assert_eq!(site.run("app", &[]).unwrap(), [1]);
    fs::remove_file(site.at("app/.fol/pkg/.links")).unwrap();
    assert_eq!(site.run("app", &[]).unwrap(), [1]);
}

#[test]
fn lockfiles_of_other_versions_say_what_to_do() {
    let site = Site::with_leaves("lock_versions");
    let leaf = site.url("leaf");
    site.app(
        "app",
        &[("leaf", &leaf, &version("^0.1.0"))],
        "",
        &["leaf::val()"],
    );
    let lock = site.at("app/fol.lock");
    fs::write(&lock, "version: 1\n- alias: leaf\n  source: git\n").unwrap();
    for args in [&[][..], &["--locked"]] {
        let error = site.run("app", args).unwrap_err();
        assert!(error.contains("fol pack fetch"), "{error}");
    }
    let summary = site.fetch("app", &[]).unwrap();
    assert!(
        summary.contains("replaced the lockfile of version 1"),
        "{summary}"
    );
    assert_eq!(site.run("app", &["--locked"]).unwrap(), [1]);

    fs::write(&lock, "version: 3\n").unwrap();
    for args in [&[][..], &["--locked"]] {
        let error = site.run("app", args).unwrap_err();
        assert!(error.contains("written by a newer FOL"), "{error}");
    }
    assert!(site
        .fetch("app", &[])
        .unwrap_err()
        .contains("written by a newer FOL"));
    assert_eq!(fs::read_to_string(&lock).unwrap(), "version: 3\n");
}

#[test]
fn an_override_of_one_workspace_member_leaves_the_others_alone() {
    let site = Site::with_leaves("members");
    let (leaf, mid, any) = (site.url("leaf"), site.url("mid"), version("^0.1.0"));
    site.release("mid", "v0.1.0", 10, &[("leaf", &leaf, &any)]);
    write_package(&site.at("ws/leaf_here"), "leaf", 7, &[], "");
    let needs = [("mid", mid.as_str(), any.as_str()), ("leaf", &leaf, &any)];
    let local = override_dep(&leaf, "source = \"loc\", target = \"../leaf_here\"");
    site.app("ws/m1", &needs, &local, &["mid::val()", "leaf::val()"]);
    site.app("ws/m2", &needs, "", &["mid::val()", "leaf::val()"]);
    fs::write(site.at("ws/fol.work.yaml"), "members:\n  - m1\n  - m2\n").unwrap();
    site.fetch("ws", &[]).unwrap();
    for args in [&[][..], &["--locked"]] {
        let args: Vec<&str> = ["code", "build"].iter().chain(args).copied().collect();
        let built = site.call("ws", &args).unwrap();
        let mut printed = Vec::new();
        for artifact in built.artifacts {
            if artifact.kind == FrontendArtifactKind::Binary {
                let output = Command::new(artifact.path.unwrap()).output().unwrap();
                printed.push(String::from_utf8(output.stdout).unwrap().replace('\n', " "));
            }
        }
        printed.sort();
        printed.dedup();
        assert_eq!(printed, ["11 1 ", "17 7 "]);
    }
    let links = fs::read_to_string(site.at("ws/.fol/pkg/.links")).unwrap();
    assert_eq!(links.matches("\n  name: mid\n").count(), 2, "{links}");
}

#[test]
fn a_fetched_package_may_be_split_into_directories_but_not_lead_out() {
    let site = Site::new("inner_packages");
    let root = site.at("remotes/kit");
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    write_package(&root.join("parts/base"), "base", 1, &[], "");
    write_package(
        &root.join("parts/upper"),
        "upper",
        10,
        &[("base", "../base", "")],
        "",
    );
    write_package(&root, "kit", 100, &[("upper", "parts/upper", "")], "");
    site.commit("kit", "v0.1.0");
    let (kit, any) = (site.url("kit"), version("^0.1.0"));
    site.app("app", &[("kit", &kit, &any)], "", &["kit::val()"]);
    site.fetch("app", &[]).unwrap();
    assert_eq!(site.run("app", &[]).unwrap(), [111]);

    write_package(&site.at("secret"), "secret", 5, &[], "");
    let out = "../".repeat(40) + site.at("secret").to_str().unwrap().trim_start_matches('/');
    write_package(
        &root.join("parts/upper"),
        "upper",
        10,
        &[("base", &out, "")],
        "",
    );
    site.commit("kit", "v0.1.1");
    site.edit("app/build.fol", "^0.1.0", "^0.1.1");
    let error = site.fetch("app", &[]).unwrap_err();
    assert!(error.contains("escapes package root"), "{error}");
}

#[test]
fn a_package_may_have_any_alias() {
    let site = Site::with_leaves("odd_alias");
    let leaf = site.url("leaf");
    let any = version("^0.1.0");
    let newer = version("^0.2.0");
    let needs = [
        ("git", leaf.as_str(), any.as_str()),
        ("cache", &leaf, &newer),
    ];
    site.app("app", &needs, "", &["git::val()", "cache::val()"]);
    for _ in 0..2 {
        site.fetch("app", &[]).unwrap();
        assert_eq!(site.run("app", &[]).unwrap(), [1, 2]);
    }
}

/// Opens the program in the language server and returns its diagnostics.
fn editor_diagnostics(path: &Path) -> Vec<String> {
    let path = path.canonicalize().unwrap();
    let text = fs::read_to_string(&path).unwrap();
    let uri = fol_editor::EditorDocumentUri::from_file_path(path).unwrap();
    let mut server = fol_editor::EditorLspServer::new(fol_editor::EditorConfig::default());
    server
        .handle_notification(fol_editor::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didOpen".to_string(),
            params: Some(
                fol_json::to_value(fol_editor::LspDidOpenTextDocumentParams {
                    text_document: fol_editor::LspTextDocumentItem {
                        uri: uri.as_str().to_string(),
                        language_id: "fol".to_string(),
                        version: 1,
                        text,
                    },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .into_iter()
        .flat_map(|published| published.diagnostics)
        .map(|found| found.message)
        .collect()
}

#[test]
fn the_editor_sees_the_packages_that_the_build_uses() {
    let site = Site::with_leaves("editor");
    let (leaf, any) = (site.url("leaf"), version("^0.1.0"));
    site.release("mid", "v1.0.0", 10, &[("leaf", &leaf, &any)]);
    site.release("mid", "v2.0.0", 20, &[("leaf", &leaf, &version("^0.2.0"))]);
    write_package(&site.at("here"), "here", 5, &[("leaf", &leaf, &any)], "");
    let mid = site.url("mid");
    let (old, new) = (version("^1.0.0"), version("^2.0.0"));
    let needs = [
        ("m1", mid.as_str(), old.as_str()),
        ("m2", &mid, &new),
        ("here", "../here", ""),
    ];
    site.app(
        "app",
        &needs,
        "",
        &["here::take_leaf(m1::make_leaf())", "m2::val()"],
    );
    site.app(
        "ws/app",
        &[("m1", &mid, &old), ("m2", &mid, &new)],
        "",
        &["m1::val()", "m2::val()"],
    );
    site.app("ws/two", &[("m1", &mid, &new)], "", &["m1::val()"]);
    fs::write(site.at("ws/fol.work.yaml"), "members:\n  - app\n  - two\n").unwrap();
    for (app, main) in [("app", "app"), ("ws", "ws/app"), ("ws", "ws/two")] {
        site.fetch(app, &[]).unwrap();
        let main = site.at(main).join("src/main.fol");
        assert_eq!(editor_diagnostics(&main), Vec::<String>::new());
    }
    assert_eq!(site.run("app", &[]).unwrap(), [1, 22]);
    site.edit(
        "app/src/main.fol",
        "here::take_leaf(m1",
        "here::take_leaf(m2",
    );
    let found = editor_diagnostics(&site.at("app/src/main.fol"));
    assert!(
        found.iter().any(|message| message.contains("leaf-v0.2.0-")),
        "{found:?}"
    );
}

#[test]
fn a_package_for_a_newer_fol_says_so() {
    let needs_newer = |message: &str| message.contains("'leaf' needs FOL 99.1 or newer");
    let site = Site::with_leaves("newer_fol");
    let leaf = site.url("leaf");
    let needs = [("leaf", leaf.as_str(), "version = \"^0.1.0\"")];
    site.app("app", &needs, "", &["leaf::val()"]);
    site.require_fol("app", "0.1");
    site.fetch("app", &[]).unwrap();
    assert_eq!(site.run("app", &[]).unwrap(), [1]);

    site.require_fol("remotes/leaf", "99.1");
    site.commit("leaf", "v0.1.5");
    let lock = site.lock("app");
    let error = site.call("app", &["pack", "update"]).unwrap_err();
    assert!(needs_newer(&error), "{error}");
    assert_eq!(site.lock("app"), lock);
    assert_eq!(site.run("app", &[]).unwrap(), [1]);

    site.edit("app/build.fol", "^0.1.0", "^0.1.5");
    let error = site.fetch("app", &[]).unwrap_err();
    assert!(needs_newer(&error), "{error}");

    site.app(
        "near",
        &[("leaf", "../remotes/leaf", "")],
        "",
        &["leaf::val()"],
    );
    let error = site.run("near", &[]).unwrap_err();
    assert!(needs_newer(&error), "{error}");
}

#[test]
fn a_program_for_a_newer_fol_is_not_built() {
    let site = Site::new("newer_program");
    site.app("app", &[], "", &["1"]);
    site.require_fol("app", "99");
    for command in [["code", "build"], ["code", "check"], ["pack", "fetch"]] {
        let error = site.call("app", &command).unwrap_err();
        assert!(error.contains("'app' needs FOL 99 or newer"), "{error}");
    }
    site.edit("app/build.fol", "minimum", "exact");
    let error = site.run("app", &[]).unwrap_err();
    assert!(error.contains("is not a version for `exact`"), "{error}");
}
