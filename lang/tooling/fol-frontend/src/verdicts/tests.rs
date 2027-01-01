use super::{Imports, Names};
use crate::{check_workspace, FrontendWorkspace, PackageRoot, WorkspaceRoot};
use fol_parser::outline::{hash_of, outline, SeenSource, SourceKey};
use std::fs;
use std::sync::Arc;

fn source(package: &str, name: &str, text: &str) -> SeenSource {
    let characters: Vec<char> = text.chars().collect();
    SeenSource {
        key: SourceKey {
            path: format!("/{package}/{name}.fol"),
            package: package.to_string(),
            namespace: package.to_string(),
        },
        text: hash_of(text.as_bytes()),
        outline: outline(&characters).map(Arc::new),
    }
}

/// The sources of the routines that need another check after `after` took the
/// place of `before`.
fn stale(before: &[SeenSource], after: &[SeenSource], imports: &Imports) -> Vec<String> {
    let standing = |sources: &[SeenSource]| Names::new(sources, imports).unwrap().stand_for(7);
    let known: Vec<u128> = standing(before).into_iter().map(|(_, sum)| sum).collect();
    let stale = standing(after)
        .into_iter()
        .filter(|(_, sum)| !known.contains(sum));
    stale
        .map(|((source, _), _)| after[source].key.path.clone())
        .collect()
}

const SHAPE: &str = "typ Shape: rec = { side: Length };";
const LENGTH: &str = "ali Length: int;";
const AREA: &str = "fun[exp] area(shape: Shape): int = { return shape.side * scale(1); };";
const SCALE: &str = "fun[] scale(x: int): int = { return x * 2; };";
const MAIN: &str = "fun[] main(): int = { var it: Shape = { side = 2 }; return area(it); };";
const OTHER: &str = "fun[] other(): int = { return 1; };";

fn shapes(texts: [&str; 6]) -> Vec<SeenSource> {
    let names = ["shape", "length", "area", "scale", "main", "other"];
    let sources = names.iter().zip(texts);
    sources
        .map(|(name, text)| source("app", name, text))
        .collect()
}

#[test]
fn an_edit_in_a_body_reaches_no_other_routine() {
    let before = shapes([SHAPE, LENGTH, AREA, SCALE, MAIN, OTHER]);
    let scale = "fun[] scale(x: int): int = { var y: int = x + x; return y; };";
    let after = shapes([SHAPE, LENGTH, AREA, scale, MAIN, OTHER]);
    assert_eq!(
        stale(&before, &after, &Imports::new()),
        ["/app/scale.fol"],
        "only the edited routine is checked again"
    );

    let joined = |scale: &str| {
        [source(
            "app",
            "all",
            &format!("{SHAPE}{LENGTH}{scale}{MAIN}{AREA}"),
        )]
    };
    let stale = stale(&joined(SCALE), &joined(scale), &Imports::new());
    assert_eq!(stale, ["/app/all.fol"], "the same holds inside of a source");
}

#[test]
fn an_edit_of_a_surface_reaches_all_who_can_see_it() {
    let before = shapes([SHAPE, LENGTH, AREA, SCALE, MAIN, OTHER]);
    let wider = shapes([SHAPE, "ali Length: i32;", AREA, SCALE, MAIN, OTHER]);
    assert_eq!(
        stale(&before, &wider, &Imports::new()),
        ["/app/area.fol", "/app/main.fol"],
        "a type is reached through the types that name it"
    );
    let scale = "fun[] scale(x: str): int = { return 2; };";
    let changed = shapes([SHAPE, LENGTH, AREA, scale, MAIN, OTHER]);
    assert_eq!(
        stale(&before, &changed, &Imports::new()),
        ["/app/area.fol", "/app/scale.fol"],
        "the callers of a caller know its header only"
    );
}

#[test]
fn a_generic_body_belongs_to_the_surface() {
    let twice = "fun[] twice(T: clone)(x: T): vec[T] = { return { x, x }; };";
    let once = "fun[] twice(T: clone)(x: T): vec[T] = { return { x }; };";
    let user = "fun[] user(): int = { return .len(twice(1)); };";
    let before = [source("app", "twice", twice), source("app", "user", user)];
    let after = [source("app", "twice", once), source("app", "user", user)];
    let stale = stale(&before, &after, &Imports::new());
    assert_eq!(stale, ["/app/user.fol"]);
}

#[test]
fn names_do_not_reach_packages_that_are_not_imported() {
    let run = |text: &str, imports: &Imports| {
        let library = source("lib", "a", "fun[] use_it(): int = { return size(); };");
        let before = [
            source("app", "b", "fun[] size(): int = { return 1; };"),
            library.clone(),
        ];
        stale(&before, &[source("app", "b", text), library], imports)
    };
    let changed = "fun[] size(): str = { return \"one\"; };";
    let apart: Imports = [("app".to_string(), ["lib".to_string()].into())].into();
    assert_eq!(run(changed, &apart), ["/app/b.fol"]);
    let joined: Imports = [("lib".to_string(), ["app".to_string()].into())].into();
    assert_eq!(run(changed, &joined), ["/app/b.fol", "/lib/a.fol"]);
}

/// A package of two sources that is checked again and again.
struct Package {
    root: fol_testkit::TempFixture,
    workspace: FrontendWorkspace,
}

impl Package {
    fn new(name: &str) -> Self {
        let root = fol_testkit::TempFixture::new(name);
        let app = root.join("app");
        fs::create_dir_all(app.join("src")).unwrap();
        fs::write(
            app.join("build.fol"),
            "pro[] build(): non = {\n    var graph = .graph();\n    \
             graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n};\n",
        )
        .unwrap();
        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(root.to_path_buf()),
            members: vec![PackageRoot::new(app)],
            std_root_override: None,
            package_store_root_override: None,
            build_root: root.join(".fol/build"),
            cache_root: root.join(".fol/cache"),
            git_cache_root: root.join(".fol/cache/git"),
            install_prefix: root.join(".fol/install"),
        };
        Self { root, workspace }
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.root.join("app/src").join(name), text).unwrap();
    }

    /// Checks the package with the verdicts so far, and again without any. Both
    /// have to say the same.
    fn check(&self) -> Result<(), String> {
        let run = || {
            let result = check_workspace(&self.workspace);
            result
                .map(|_| ())
                .map_err(|error| format!("{error:?} {:?}", error.diagnostics()))
        };
        let kept = run();
        fs::remove_dir_all(self.root.join(".fol/build/checked")).ok();
        assert_eq!(kept, run());
        kept
    }
}

const BAG: &str = "\
typ Item: rec = { value: int };
typ View: rec = { item: Item[bor], tag: int };
typ Bag: rec = { items: vec[Item[bor]] };
pro[] show(item: Item[bor]): non = { var n: int = item.value; };
fun[] wrap(item: Item[bor]): View = { return { item = item, tag = 1 }; };
pro[] take(bag: Bag[mut, bor], view: View): non = { BODY };
";

const USER: &str = "\
pro[] main(): int = {
    var[mut] bag: Bag = { items = {} };
    {
        var item: Item = { value = 1 };
        take([mut, bor]bag, wrap([bor]item));
    };
    return .len(bag.items);
};
";

#[test]
fn a_body_that_begins_to_keep_a_loan_is_told_to_its_callers() {
    let package = Package::new("fol_frontend_verdict_loans");
    package.write("main.fol", USER);
    package.write("bag.fol", &BAG.replace("BODY", "show([bor]view.item);"));
    package.check().expect("nothing keeps the item");

    package.write(
        "bag.fol",
        &BAG.replace("BODY", "bag.items.push([bor]view.item);"),
    );
    let error = package.check().expect_err("the bag outlives the item");
    assert!(error.contains("main.fol"), "{error}");

    package.write("bag.fol", &BAG.replace("BODY", "show([bor]view.item);"));
    package.check().expect("nothing keeps the item again");
}

#[test]
fn a_callee_that_breaks_a_promise_is_noticed() {
    let package = Package::new("fol_frontend_verdict_promises");
    let helper = |body: &str| format!("fun[] low(x: int): int = {{ {body} }};\n");
    let guard = |body: &str| {
        format!(
            "typ Guard()(fin): rec = {{ value: int }};\n\
             fun[] make(): Guard = {{ return {{ value = 1 }}; }};\n\
             pro (Guard)finalize(): non = {{ {body} }};\n"
        )
    };
    package.write(
        "main.fol",
        "fun[] between(x: int): int = { return low(x); };\n\
         pro[no_panic] step(x: int): int = { var it = make(); return between(x); };\n\
         pro[] main(): int = { return step(1); };\n",
    );
    package.write("low.fol", &helper("return x;"));
    package.write("guard.fol", &guard("var seen: int = self.value;"));
    package.check().expect("the promise is kept");

    package.write("low.fol", &helper("return x + 1;"));
    let error = package.check().expect_err("a callee can overflow");
    assert!(error.contains("no_panic"), "{error}");
    package.write("low.fol", &helper("return x;"));
    package.check().expect("the promise is kept again");

    package.write("guard.fol", &guard("var seen: int = self.value + 1;"));
    let error = package.check().expect_err("a finalizer can overflow");
    assert!(error.contains("no_panic"), "{error}");
}

#[test]
fn sources_that_come_and_go_are_noticed() {
    let package = Package::new("fol_frontend_verdict_sources");
    package.write("main.fol", "fun[] main(): int = { return size(); };\n");
    package.write("size.fol", "fun[] size(): int = { return 1; };\n");
    package.check().expect("both files are right");

    package.write("again.fol", "fun[] size(): int = { return 2; };\n");
    package.check().expect_err("two routines share a name");

    fs::remove_file(package.root.join("app/src/again.fol")).unwrap();
    package.check().expect("one is left");
    fs::remove_file(package.root.join("app/src/size.fol")).unwrap();
    let error = package.check().expect_err("none is left");
    assert!(error.contains("size"), "{error}");
}

#[test]
fn damaged_verdicts_are_ignored() {
    let package = Package::new("fol_frontend_verdict_damage");
    package.write("main.fol", "fun[] main(): int = { return 0; };\n");
    check_workspace(&package.workspace).expect("the file is right");
    let checked = package.root.join(".fol/build/checked");
    let kept = fs::read_dir(&checked).unwrap();
    let kept = kept.map(|entry| entry.unwrap().path());
    let kept: Vec<_> = kept
        .filter(|path| path.extension().is_some_and(|kind| kind == "checked"))
        .collect();
    assert_eq!(kept.len(), 1);
    let whole = fs::read_to_string(&kept[0]).unwrap();
    for damaged in ["", "source\tx\n", &whole[..whole.len() / 2]] {
        fs::write(&kept[0], damaged).unwrap();
        // A result that stands answers without a look at the verdicts.
        for entry in fs::read_dir(&checked).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|kind| kind == "standing") {
                fs::remove_file(path).unwrap();
            }
        }
        check_workspace(&package.workspace).expect("the file is still right");
        assert_eq!(fs::read_to_string(&kept[0]).unwrap(), whole);
    }
}
