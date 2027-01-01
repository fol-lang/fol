//! `no_panic`, `no_alloc` and `no_io`: what keeps them, what breaks them, and
//! the message that names the way there.

use fol_testkit::TempFixture;
use std::path::Path;
use std::process::Command;

const BUILD: &str = r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "app", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "app",
        root = "src/main.fol",
        fol_model = "MODEL",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
"#;

const MAIN: &str = "fun[] main(): int = { return 0; };\n";

/// A package with `files` under `src`.
fn package(name: &str, model: &str, files: &[(&str, &str)]) -> TempFixture {
    let root = TempFixture::new(name);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("build.fol"), BUILD.replace("MODEL", model)).unwrap();
    for (file, text) in files {
        std::fs::write(root.join("src").join(file), text).unwrap();
    }
    root
}

/// Runs `folc` in `root`: whether it worked, and all that it said.
fn folc(root: &Path, args: &[&str]) -> (bool, String) {
    let std_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/library/std");
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .current_dir(root)
        .arg("--std-root")
        .arg(std_root)
        .args(args)
        .output()
        .expect("folc runs");
    let out = String::from_utf8_lossy(&output.stdout);
    let err = String::from_utf8_lossy(&output.stderr);
    (output.status.success(), format!("{out}\n{err}"))
}

fn check(model: &str, source: &str) -> (bool, String) {
    let root = package("fol-promises", model, &[("main.fol", source)]);
    folc(&root, &["code", "check"])
}

/// Checks a program that can use the standard library.
fn check_hosted(source: &str) -> (bool, String) {
    let build = BUILD.replace("MODEL", "memo").replace(
        "    var graph",
        "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n    \
         var graph",
    );
    let root = package("fol-promises-hosted", "memo", &[("main.fol", source)]);
    std::fs::write(root.join("build.fol"), build).unwrap();
    folc(&root, &["code", "check"])
}

#[track_caller]
fn keeps(source: &str) {
    let (ok, text) = check("memo", &format!("{source}\n{MAIN}"));
    assert!(ok, "{source}\n{text}");
}

#[track_caller]
fn breaks(source: &str, message: &str) {
    let source = format!("{source}\n{MAIN}");
    is_broken(&source, check("memo", &source), message);
}

#[track_caller]
fn is_broken(source: &str, (ok, text): (bool, String), message: &str) {
    assert!(!ok, "{source}\n{text}");
    assert!(text.contains("L1003"), "{source}\n{text}");
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains(message), "{source}\n{text}");
}

#[test]
fn routines_that_only_compare_and_choose_keep_every_promise() {
    keeps(
        "fun[exp, no_panic, no_alloc, no_io] clamp(x, low, high: int): int = {
    if (x < low) { return low; } else { };
    if (x > high) { return high; } else { };
    return x;
};",
    );
    keeps("fun[no_panic] half(x: int): int = { return x / 2; };");
    keeps("fun[no_panic] day(): int = { return 24 * 60 * 60; };");
    keeps("fun[no_panic] low(x: flt): flt = { return x * 2.0 + 1.0; };");
}

#[test]
fn every_fault_breaks_no_panic() {
    for (body, what) in [
        ("return x + 1;", "it can overflow in an addition"),
        ("return x - 1;", "it can overflow in a subtraction"),
        ("return x * 2;", "it can overflow in a multiplication"),
        ("return -x;", "it can overflow in a negation"),
        ("return 7 / x;", "it can divide by zero"),
        ("return 7 % x;", "it can divide by zero"),
        ("return x / -1;", "it can overflow in a division"),
        ("panic \"no\";", "it panics"),
    ] {
        breaks(
            &format!("fun[no_panic] step(x: int): int = {{ {body} }};"),
            &format!("`step` promises `no_panic`, but {what}"),
        );
    }
    breaks(
        "fun[no_panic] pick(xs[bor]: vec[int], i: int): int = { return xs[i]; };",
        "`pick` promises `no_panic`, but it can use an index out of range",
    );
    breaks(
        "fun[no_panic] open(x: opt[int]): int = { return [uwp]x; };",
        "`open` promises `no_panic`, but it can unwrap an empty shell",
    );
    for (body, name) in [("return .abs(x);", "abs"), ("return .shl(1, x);", "shl")] {
        let source = format!("fun[no_panic] step(x: int): int = {{ {body} }};\n{MAIN}");
        is_broken(
            &source,
            check_hosted(&source),
            &format!("`step` promises `no_panic`, but it uses `.{name}`, which can fault"),
        );
    }
}

#[test]
fn heap_memory_breaks_no_alloc() {
    for (source, what) in [
        (
            "pro[no_alloc] step(xs[mut, bor]: vec[int]): non = { xs.push(1); };",
            "it pushes to a vector",
        ),
        (
            "fun[no_alloc] step(a, b: str): str = { return a + b; };",
            "it joins texts",
        ),
        (
            "fun[no_alloc] step(): vec[int] = { return { 1, 2 }; };",
            "it builds a vector",
        ),
        (
            "fun[no_alloc] step(xs[bor]: vec[int]): vec[int] = { return [cln]xs; };",
            "it can copy a `vec[int]`",
        ),
    ] {
        breaks(source, &format!("`step` promises `no_alloc`, but {what}"));
    }
    keeps("fun[no_alloc] first(xs[bor]: vec[int]): int = { return xs[0]; };");
    keeps("fun[no_alloc] size(xs[bor]: vec[int]): int = { return .len(xs); };");
    keeps("fun[no_alloc] sum(a, b: int): int = { return a + b; };");
    keeps("pro[no_alloc] set(xs[mut, bor]: vec[int]): non = { xs[0] = 1; };");
}

#[test]
fn the_outside_breaks_no_io() {
    let (ok, text) = check_hosted(
        "pro[] log(x: int): int = { return .echo(x); };
pro[no_io] step(x: int): int = { return log(x); };
pro[] main(): int = { return step(0); };",
    );
    assert!(!ok && text.contains("L1003"), "{text}");
    assert!(
        text.contains("it calls `log`, which uses `.echo`"),
        "{text}"
    );
}

#[test]
fn a_broken_promise_names_the_way_and_the_place() {
    breaks(
        "pro[] grow(xs[mut, bor]: vec[int]): non = {
    xs.push(1);
};
pro[] more(xs[mut, bor]: vec[int]): non = { grow([mut, bor]xs); };
pro[no_alloc] step(xs[mut, bor]: vec[int]): non = { more([mut, bor]xs); };",
        "`step` promises `no_alloc`, but it calls `more`, which calls `grow`, which pushes to a \
         vector (src/main.fol:2)",
    );
}

#[test]
fn a_promise_is_checked_where_it_is_made() {
    let (ok, text) = check(
        "memo",
        &format!(
            "fun[no_panic] low(x: int): int = {{ return x + 1; }};
fun[no_panic] high(x: int): int = {{ return low(x); }};
{MAIN}"
        ),
    );
    assert!(!ok && text.contains("`low` promises"), "{text}");
    assert!(!text.contains("`high` promises"), "{text}");
}

#[test]
fn proofs_make_operations_safe() {
    const BUMP: &str =
        "fun[no_panic, req = 0 <= x and x <= 1000, ens = res == x + 1] bump(x: int): int = {
    return x + 1;
};";
    keeps(BUMP);
    keeps(&format!(
        "{BUMP}\nfun[no_panic] use_it(): int = {{ return bump(7); }};"
    ));
    breaks(
        &BUMP.replace("no_panic, req", "req").replace(
            "};",
            "};\nfun[no_panic] apart(x: int): int = { return x + 2; };",
        ),
        "`apart` promises `no_panic`",
    );
}

#[test]
fn a_call_that_cannot_be_followed_breaks_every_promise() {
    for promise in ["no_panic", "no_alloc", "no_io"] {
        breaks(
            &format!(
                "fun[{promise}] step(f: {{fun (x: int): int}}, x: int): int = {{ return f(x); }};"
            ),
            &format!("`step` promises `{promise}`, but it calls a routine value"),
        );
    }
}

#[test]
fn results_that_are_tested_can_be_opened() {
    keeps(
        "fun[no_panic] find(x: int): int / int = {
    if (x < 0) { report 1; } else { };
    return x;
};
fun[no_panic] or_zero(x: int): int = { return find(x) || 0; };",
    );
}

#[test]
fn asm_is_believed_and_listed() {
    const ASM: &str = "asm[PROMISES] copy64(a: int[64]): int[64] = {
    x86_64 = { mov $ret, $a; ret; };
    aarch64 = { mov $ret, $a; ret; };
    riscv64 = { mv $ret, $a; ret; };
};
fun[no_panic, no_alloc] step(x: int[64]): int[64] = { return copy64(x); };";
    keeps(&ASM.replace("PROMISES", "no_panic, no_alloc"));
    breaks(
        &ASM.replace("PROMISES", "no_panic"),
        "`step` promises `no_alloc`, but it calls `copy64`, which is an `asm` routine that does \
         not promise `no_alloc`",
    );
    let source = format!("{}\n{MAIN}", ASM.replace("PROMISES", "no_panic, no_alloc"));
    let root = package("fol-promises-audit", "core", &[("main.fol", &source)]);
    let (_, text) = folc(&root, &["tool", "proof", "audit"]);
    for listed in ["asm-promise", "copy64 no_panic", "copy64 no_alloc"] {
        assert!(text.contains(listed), "{listed}\n{text}");
    }
}

#[test]
fn methods_generic_routines_and_closures_promise_too() {
    breaks(
        "typ Box: rec = { value: int };
fun[no_panic] (Box)next(): int = { return self.value + 1; };",
        "`Box.next` promises `no_panic`, but it can overflow",
    );
    let same = "fun[no_alloc] same(T: clone)(x: T[bor]): T = { return [cln]x; };";
    keeps(&format!(
        "{same}\nfun[] use_it(): int = {{ var n: int = 1; return same([bor]n); }};"
    ));
    breaks(
        "fun[] outer(): int = {
    var f = fun[no_panic] (x: int): int = { return x + 1; };
    return f(1);
};",
        "an anonymous routine promises `no_panic`",
    );
}

#[test]
fn finalizers_are_followed() {
    breaks(
        "typ Guard()(fin): rec = { value: int };
pro (Guard)finalize(): non = { var next: int = self.value + 1; return; };
pro[no_panic] step(): non = { var it: Guard = { value = 1 }; };",
        "`step` promises `no_panic`, but it calls `Guard.finalize`, which can overflow",
    );
}

#[test]
fn every_command_and_profile_says_the_same() {
    let source = "fun[no_panic] main(): int = { var x: int = 1; return x + 1; };\n";
    let root = package("fol-promises-commands", "core", &[("main.fol", source)]);
    let tested = BUILD.replace("MODEL", "core").replace(
        "    return;",
        "    graph.add_test({ name = \"checks\", root = \"src/main.fol\", fol_model = \"core\" });\n    \
         return;",
    );
    std::fs::write(root.join("build.fol"), tested).unwrap();
    for args in [
        &["code", "check"][..],
        &["code", "build"],
        &["code", "build", "--release"],
        &["code", "run"],
        &["code", "test"],
        &["code", "check", "src/main.fol"],
        &["code", "run", "src/main.fol"],
    ] {
        let (ok, text) = folc(&root, args);
        assert!(!ok && text.contains("L1003"), "{args:?}\n{text}");
        assert!(
            text.contains("`main` promises `no_panic`"),
            "{args:?}\n{text}"
        );
    }
}

#[test]
fn the_words_stay_ordinary_names() {
    keeps(
        "fun[] no_alloc(no_panic: int): int = { var no_io: int = no_panic; return no_io; };
fun[no_alloc] step(x: int): int = { return no_alloc(x); };",
    );
}

#[test]
fn a_count_that_can_be_negative_breaks_no_panic() {
    breaks(
        "pro[no_panic] cut(xs[mut, bor]: vec[int], n: int): non = { xs.truncate(n); };",
        "`cut` promises `no_panic`, but it can cut a vector to a negative length",
    );
    keeps("pro[no_panic] wipe(xs[mut, bor]: vec[int]): non = { xs.truncate(0); };");
}

#[test]
fn a_proof_sees_the_fault_of_a_negative_count() {
    const CUT: &str = "fun[no_panic, REQens = res == 0] cut(n: int): int = {
    var[mut] xs: vec[int] = {1, 2};
    xs.truncate(n);
    return 0;
};";
    keeps(&CUT.replace("REQ", "req = 0 <= n, "));
    let source = format!("{}\n{MAIN}", CUT.replace("REQ", ""));
    let (ok, text) = check("memo", &source);
    assert!(!ok && text.contains("V1008"), "{text}");
}

#[test]
fn values_that_leave_their_container_are_copied() {
    breaks(
        "typ Big: rec = { a: int, b: int, c: int, d: int, e: int, f: int, g: int, h: int, i: int };
pro[no_alloc] cut(m[mut, bor]: map[int, Big], k: int): bol = {
    var x = m.remove(k);
    return true;
};",
        "`cut` promises `no_alloc`, but it takes a value out of a map",
    );
    const ROW: &str = "typ Row: rec = { xs: vec[int], n: int };";
    breaks(
        &format!(
            "{ROW}
typ Many: ent = {{ con Full: Row; con One: int; }};
pro[no_alloc] size(s[mut, bor]: Many): int = {{
    when(s) {{ is(Many::Full(r)) {{ return r.n; }} is(Many::One(n)) {{ return n; }} }}
}};"
        ),
        "`size` promises `no_alloc`, but it can copy a `Row`",
    );
    breaks(
        &format!(
            "{ROW}
typ Many: ent = {{ con Full: ptr[Row]; con One: int; }};
fun[no_alloc] size(s[bor]: Many): int = {{
    when(s) {{ is(Many::Full(r)) {{ return 7; }} is(Many::One(n)) {{ return n; }} }}
}};"
        ),
        "`size` promises `no_alloc`, but it can copy a `ptr[Row]`",
    );
}

#[test]
fn a_shell_that_changes_after_its_test_can_be_empty() {
    const OPENS: &str = "ROUTINE(PARAMS): int = {
    when(x) { on(v) { CHANGE return [uwp]x; } * { return 0; } }
};";
    let open = |routine: &str, params: &str, change: &str| {
        let source = OPENS.replace("ROUTINE", routine).replace("PARAMS", params);
        source.replace("CHANGE", change)
    };
    keeps(&open("fun[no_panic] f", "x: opt[int]", ""));
    keeps(&open("fun[no_panic] f", "x[bor]: opt[int]", ""));
    let what = "`f` promises `no_panic`, but it can unwrap an empty shell";
    for (routine, params, change) in [
        ("fun[no_panic] f", "x, y: opt[int]", "x = y;"),
        ("pro[no_panic] f", "x[mut, bor]: opt[int]", "x = nil;"),
    ] {
        breaks(&open(routine, params, change), what);
    }
    breaks(
        &format!(
            "pro[] wipe(x[mut, bor]: opt[int]): non = {{ x = nil; }};\n{}",
            open(
                "pro[no_panic] f",
                "x[mut, bor]: opt[int]",
                "wipe([mut, bor]x);"
            )
        ),
        what,
    );
}

#[test]
fn a_loop_over_what_its_body_changes_can_miss() {
    const LOOP: &str = "pro[no_panic] last(xs[LOAN]: vec[int], ys[bor]: vec[int]): int = {
    var[mut] last: int = 0;
    for (x in xs) { CHANGE last = x; };
    return last;
};";
    let change = |loan: &str, change: &str| LOOP.replace("LOAN", loan).replace("CHANGE", change);
    keeps(&change("bor", ""));
    keeps(&change("bor", "last = .len(xs);"));
    keeps(&change("mut, bor", ""));
    for (loan, body) in [
        ("mut, bor", "xs.clear();"),
        ("mut, bor", "xs = {};"),
        ("bor", "xs = ys;"),
        ("bor", "if (x == 2) { X_S = ys; } else { };"),
    ] {
        breaks(
            &change(loan, body),
            "`last` promises `no_panic`, but it can use an index out of range",
        );
    }
    breaks(
        "fun[no_panic] last(): int = {
    var[mut] ys: vec[int] = {1, 2, 3};
    var[mut] last: int = 0;
    var[bor] z: vec[int] = [bor]ys;
    for (x in z) { ys = {}; last = x; };
    return last;
};",
        "`last` promises `no_panic`, but it can use an index out of range",
    );
}

#[test]
fn what_a_container_drops_is_released() {
    const NODE: &str = "typ Node: rec = { value: int, next: opt @Node };";
    for (ty, change, what) in [
        (
            "vec[Node]",
            "clear()",
            "can take memory to release a deep `Node`",
        ),
        (
            "vec[Node]",
            "truncate(0)",
            "can take memory to release a deep `Node`",
        ),
        (
            "map[int, Node]",
            "clear()",
            "can take memory to release a deep `Node`",
        ),
        (
            "vec[{fun (): int}]",
            "clear()",
            "can release what a routine value keeps",
        ),
    ] {
        breaks(
            &format!("{NODE}\npro[no_alloc] wipe(xs[mut, bor]: {ty}): non = {{ xs.{change}; }};"),
            &format!("`wipe` promises `no_alloc`, but it {what}"),
        );
    }
    keeps("pro[no_alloc, no_panic] wipe(xs[mut, bor]: vec[vec[int]]): non = { xs.clear(); };");
}

#[test]
fn a_mutex_breaks_no_panic_and_no_alloc() {
    const PEEK: &str = "typ Counter: rec = { value: int };
pro[PROMISE] peek(counter: mux[Counter]): int = { return 0; };";
    let peek = |promise: &str| format!("{}\n{MAIN}", PEEK.replace("PROMISE", promise));
    for promise in ["no_panic", "no_alloc"] {
        let source = peek(promise);
        is_broken(
            &source,
            check_hosted(&source),
            &format!("`peek` promises `{promise}`, but it uses a mutex"),
        );
    }
    let (ok, text) = check_hosted(&peek("no_io"));
    assert!(ok, "{text}");
}

#[test]
fn an_order_lists_maps_as_an_equality_does() {
    const LOW: &str = "typ Row: rec = { a: int, m: map[int, int] };
fun[no_alloc] low(T: ord)(a[bor], b[bor]: T): bol = { return a < b; };
fun[] use_it(a[bor], b[bor]: TYPE): bol = { return low(a, b); };";
    keeps(&LOW.replace("TYPE", "str"));
    breaks(
        &LOW.replace("TYPE", "Row"),
        "`low` promises `no_alloc`, but it compares values that hold a map",
    );
}

#[test]
fn a_proof_does_not_excuse_a_routine_value() {
    breaks(
        "fun[] big(x: int): int = {
    var[mut] v: vec[int] = {};
    v.reserve(x);
    return 1;
};
fun[] apply(f: {fun (x: int): int}, x: int): int = { return f(x); };
fun[no_panic, ens = res == 1] go(): int = { return apply(big, 9223372036854775807); };",
        "`go` promises `no_panic`, but it calls `apply`, which calls a routine value",
    );
}

#[test]
fn a_proof_is_not_taken_for_a_routine_of_the_same_name() {
    let source = format!("fun[hid, ens = res == x] help(x: int): int = {{ return x; }};\n{MAIN}");
    let other = "fun[hid, no_panic] help(x: int): int = { return x + 1; };\n";
    let files = [("main.fol", source.as_str()), ("other.fol", other)];
    let root = package("fol-promises-names", "memo", &files);
    let (ok, text) = folc(&root, &["code", "check"]);
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let message = "another file of the package has a routine of this name";
    assert!(!ok && flat.contains(message), "{text}");
}

#[test]
fn a_method_on_a_loan_is_named_by_its_type() {
    breaks(
        "typ Box: rec = { value: int };
pro[no_panic] (Box[mut, bor])bump(): non = { self.value = self.value + 1; };",
        "`Box.bump` promises `no_panic`",
    );
}

#[test]
fn a_promise_is_followed_into_an_imported_package() {
    const KIT: &str = r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "kit", version = "0.1.0" });
    var graph = build.graph();
    var lib = graph.add_static_lib({
        name = "kit",
        root = "src/lib.fol",
        fol_model = "memo",
    });
    graph.install(lib);
    return;
};
"#;
    let source = format!(
        "use kit: pkg = {{\"kit\"}};
pro[no_alloc] step(xs[mut, bor]: vec[int]): non = {{ kit::grow([mut, bor]xs); }};
{MAIN}"
    );
    let root = package("fol-promises-import", "memo", &[("main.fol", &source)]);
    let build = BUILD.replace("MODEL", "memo").replace(
        "    var graph",
        "    build.add_dep({ alias = \"kit\", source = \"loc\", target = \"deps/kit\" });\n    \
         var graph",
    );
    std::fs::create_dir_all(root.join("deps/kit/src")).unwrap();
    for (file, text) in [
        ("build.fol", build.as_str()),
        ("deps/kit/build.fol", KIT),
        (
            "deps/kit/src/lib.fol",
            "pro[exp] grow(xs[mut, bor]: vec[int]): non = {\n    xs.push(1);\n};\n",
        ),
    ] {
        std::fs::write(root.join(file), text).unwrap();
    }
    is_broken(
        &source,
        folc(&root, &["code", "check"]),
        "`step` promises `no_alloc`, but it calls `grow`, which pushes to a vector \
         (kit/src/lib.fol:2)",
    );
}

#[test]
fn the_examples_of_the_explanation_are_right() {
    let root = package("fol-promises-explain", "memo", &[("main.fol", MAIN)]);
    let (ok, text) = folc(&root, &["code", "explain", "L1003"]);
    assert!(ok, "{text}");
    let example = |title: &str| {
        let after = text.split(title).nth(1).expect("the example is shown");
        let lines = after.lines().skip_while(|line| line.trim().is_empty());
        let example: Vec<&str> = lines.take_while(|line| !line.trim().is_empty()).collect();
        example.join("\n")
    };
    breaks(
        &example("Failing:"),
        "`next` promises `no_panic`, but it can overflow in an addition",
    );
    keeps(&example("Fixed:"));
}
