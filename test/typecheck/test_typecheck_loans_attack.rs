use super::*;

#[path = "random_borrows.rs"]
mod random_borrows;

const PRELUDE: &str = "\
typ Item: rec = { name: str, value: int };
typ View: rec = { item: Item[bor], tag: int };
typ Bag: rec = { items: vec[Item[bor]] };
typ Pool: rec = { rows: vec[Item], main: Item };
typ Writer: rec = { item: Item[mut, bor] };
typ Shelf: rec = { bag: Bag[mut, bor], n: int };
typ Desk: rec = { pool: Pool[mut, bor], n: int };
typ Nest: rec = { view: View, own: Item };
typ Lent: rec = { pool: Pool[bor], pos: int };
typ Host: rec = { hook: {pro(): int}, n: int };
typ Slot: ent = { con Full: Item[bor]; con Empty: int; };
fun[] make(): Item = { return { name = \"item\", value = 1 }; };
fun[] fill(): Pool = { return { rows = { make(), make() }, main = make() }; };
fun[] wrap(item: Item[bor]): View = { return { item = item, tag = 1 }; };
fun[] odd(item: Item[bor]): bol = { return item.value % 2 == 1; };
pro[] show(item: Item[bor]): non = { var n: int = item.value; };
pro[] touch(item: Item[mut, bor]): non = { item.value = 2; };
pro[] add(bag: Bag[mut, bor], item: Item[bor]): non = { bag.items.push(item); };
pro[] aim(view: View[mut, bor], item: Item[bor]): non = { view.item = item; };
pro[] drain(pool: Pool[mut, bor]): non = { pool.rows = {}; };
pro[] knot(nest: Nest[mut, bor]): non = { nest.view.item = [bor]nest.own; };
fun[] open(slot: Slot, other: Item[bor]): Item[bor] = { when(slot) { is(Slot::Full(x)) { return x; } * {} }; return other; };
";

fn typecheck_text(source: &str) -> Vec<TypecheckError> {
    let root = unique_temp_dir("loans_attack");
    write_fixture_files(root.path(), &[("app/main.fol", source)]);
    typecheck_fixture_entry_with_config(root.path(), "app", ResolverConfig::default())
        .err()
        .unwrap_or_default()
}

/// Check `declarations` and a routine that owns the items `a` and `b` and the
/// pool `p`.
fn check(declarations: &str, body: &str) -> Vec<TypecheckError> {
    typecheck_text(&format!(
        "{PRELUDE}{declarations}\n\
         pro[] main(): int = {{\n\
             var[mut] a: Item = make();\n\
             var[mut] b: Item = make();\n\
             var[mut] p: Pool = fill();\n\
             {body}\n\
             return 0;\n\
         }};\n"
    ))
}

/// Every program has to be refused with this error and no other one.
fn assert_refused(cases: &[(&str, &str)], message: &str) {
    for (declarations, body) in cases {
        let errors = check(declarations, body);
        assert!(
            matches!(errors.as_slice(), [error] if error.message().contains(message)),
            "expected only '{message}' for:\n{declarations}\n{body}\ngot: {errors:#?}"
        );
    }
}

fn assert_accepted(cases: &[(&str, &str)]) {
    for (declarations, body) in cases {
        let errors = check(declarations, body);
        assert!(
            errors.is_empty(),
            "expected no errors for:\n{declarations}\n{body}\ngot: {errors:#?}"
        );
    }
}

#[test]
fn borrows_taken_through_a_mutable_borrow_block_its_other_uses() {
    assert_refused(
        &[
            ("pro[] f(q: Pool[mut, bor]): non = { var x: Item[bor] = [bor]q.rows[0]; drain(q); show(x); };", ""),
            ("", "var[mut] d: Desk = { pool = [mut, bor]p, n = 1 }; var x: Item[bor] = [bor]d.pool.rows[0]; d.pool.rows = {}; show(x);"),
            ("", "var[mut] d: Desk = { pool = [mut, bor]p, n = 1 }; var x: Item[bor] = [bor]d.pool.rows[0]; drain([mut, bor]d.pool); show(x);"),
        ],
        "and is used later",
    );
}

#[test]
fn records_given_to_a_routine_lend_only_what_it_stores() {
    let look = "pro[] f(g: Bag[mut, bor], v: View): non = { show([bor]v.item); };";
    let body = "var[mut] g: Bag = { items = {} }; f([mut, bor]g, wrap([bor]a)); a = make(); var n: int = .len(g.items);";
    assert_accepted(&[(look, body)]);
    assert_refused(
        &[
            ("pro[] f(g: Bag[mut, bor], v: View): non = { g.items.push([bor]v.item); };", body),
            ("pro[] f(g: Bag[mut, bor], v: View): non = { var w: View = v; add(g, [bor]w.item); };", body),
            ("pro[] f(g: Bag[mut, bor], v: View): non = { h(g, v); }; pro[] h(g: Bag[mut, bor], v: View): non = { g.items = { v.item }; };", body),
            ("pro[] f(g: Bag[mut, bor], v: Lent): non = { g.items.push([bor]v.pool.main); };",
             "var[mut] g: Bag = { items = {} }; f([mut, bor]g, { pool = [bor]p, pos = 0 }); p = fill(); var n: int = .len(g.items);"),
        ],
        "'g' holds a borrow of it and is used later",
    );
}

#[test]
fn receivers_keep_only_what_their_method_stores() {
    let body =
        "var[mut] g: Bag = { items = {} }; g.f([bor]a); a = make(); var n: int = .len(g.items);";
    assert_accepted(&[(
        "pro (Bag[mut, bor])f(x: Item[bor]): non = { show(x); return; };",
        body,
    )]);
    let sink = "std Sink: pro = { pro take_in(g: Bag[mut, bor], x: Item[bor]): int; };
typ Pusher()(Sink): rec = { n: int };
pro (Pusher)take_in(g: Bag[mut, bor], x: Item[bor]): int = { g.items.push(x); return 1; };
pro[] via(T: Sink)(u: T, g: Bag[mut, bor], x: Item[bor]): int = { return u.take_in(g, x); };";
    assert_refused(
        &[
            ("pro (Bag[mut, bor])f(x: Item[bor]): non = { self.items.push(x); return; };", body),
            ("pro (Bag[mut, bor])f(x: Item[bor]): non = { add(self, x); return; };", body),
            (sink, "var[mut] g: Bag = { items = {} }; var u: Pusher = { n = 1 }; var k: int = via(u, [mut, bor]g, [bor]a); a = make(); var n: int = .len(g.items);"),
        ],
        "'g' holds a borrow of it and is used later",
    );
}

#[test]
fn a_borrow_kept_in_a_parameter_blocks_its_owner_until_the_return() {
    assert_refused(
        &[
            ("pro[] f(v: View[mut, bor], q: Pool[mut, bor]): non = { v.item = [bor]q.main; q.main = make(); };", ""),
            ("pro[] f(g: Bag[mut, bor], q: Pool[mut, bor]): non = { add(g, [bor]q.rows[0]); q.rows = {}; };", ""),
        ],
        "the caller of the routine gets it back",
    );
}

#[test]
fn a_loop_that_may_end_early_keeps_the_loan() {
    assert_refused(
        &[
            ("", "var[mut] x: Item[bor] = [bor]a; loop(true) { a = make(); if (odd([bor]b)) { break; } else {}; x = [bor]b; }; show(x);"),
            ("", "var[mut] x: Item[bor] = [bor]a; loop(true) { a = make(); break; x = [bor]b; }; show(x);"),
        ],
        "'x' holds a borrow of it and is used later",
    );
    assert_refused(
        &[
            ("", "var[mut] v: View = wrap([bor]a); loop(true) { a = make(); break; v = wrap([bor]b); }; show([bor]v.item);"),
            ("", "var[mut] v: View = wrap([bor]a); loop(true) { a = make(); if (odd([bor]b)) { break; } else {}; v = wrap([bor]b); }; show([bor]v.item);"),
        ],
        "'v' holds a borrow of it and is used later",
    );
}

#[test]
fn writing_through_a_mutable_borrow_uses_it() {
    assert_refused(
        &[(
            "",
            "var[mut] x: Item[mut, bor] = [mut, bor]p.rows[0]; p.rows = {}; x = make();",
        )],
        "'x' holds a mutable borrow of it and is used later",
    );
}

#[test]
fn resetting_a_borrow_ends_its_loan() {
    assert_accepted(&[
        (
            "",
            "var[mut] x: Item[bor] = [bor]a; a = make(); x = [bor]a; show(x);",
        ),
        (
            "",
            "var[mut] x: Item[bor] = [bor]a; touch([mut, bor]a); x = [bor]a; show(x);",
        ),
        (
            "",
            "var[mut] x: Item[bor] = [bor]a; var c: Item = [mov]a; x = [bor]b; show(x);",
        ),
        (
            "",
            "var[mut] x: Item[bor] = [bor]a; a = make(); { x = [bor]b; }; show(x);",
        ),
    ]);
    assert_refused(
        &[
            (
                "fun[] pick(x: Item[bor], y: Item[bor]): Item[bor] = { return x; };",
                "var[mut] x: Item[bor] = [bor]a; a = make(); x = pick(x, [bor]b); show(x);",
            ),
            (
                "",
                "var[mut] x: Item[bor] = [bor]a; dfr[x[bor]] { show(x); }; a = make(); x = [bor]b;",
            ),
        ],
        "is inaccessible while borrowed",
    );
}

#[test]
fn a_reset_counts_on_every_way_through_later_statements() {
    assert_accepted(&[
        ("", "var[mut] x: Item[bor] = [bor]a; a = make(); if (odd([bor]b)) { x = [bor]a; show(x); } else {};"),
        ("", "var[mut] x: Item[bor] = [bor]a; a = make(); if (odd([bor]b)) { x = [bor]a; } else { x = [bor]b; }; show(x);"),
        ("", "var[mut] x: Item[bor] = [bor]a; a = make(); when(b.value) { is(1) { x = [bor]a; } * { x = [bor]b; } }; show(x);"),
        ("", "var[mut] x: Item[bor] = [bor]a; a = make(); var[mut] i: int = 0; loop(i < 2) { i = i + 1; x = [bor]a; show(x); };"),
    ]);
    assert_refused(
        &[
            ("", "var[mut] x: Item[bor] = [bor]a; a = make(); if (odd([bor]b)) { x = [bor]a; } else {}; show(x);"),
            ("", "var[mut] x: Item[bor] = [bor]a; a = make(); if (odd(x)) { x = [bor]b; } else { x = [bor]b; };"),
            ("", "var[mut] x: Item[bor] = [bor]a; a = make(); if (odd([bor]b)) { show(x); x = [bor]b; } else { x = [bor]b; };"),
            ("", "var[mut] x: Item[bor] = [bor]a; a = make(); var[mut] i: int = 0; loop(i < 2) { i = i + 1; x = [bor]b; }; show(x);"),
            ("", "var[mut] x: Item[bor] = [bor]a; a = make(); loop(true) { if (odd([bor]b)) { break; } else { x = [bor]b; }; }; show(x);"),
        ],
        "'x' holds a borrow of it and is used later",
    );
}

#[test]
fn helpers_that_tie_a_record_to_itself_are_seen() {
    assert_refused(
        &[
            ("", "var[mut] n: Nest = { view = wrap([bor]b), own = make() }; knot([mut, bor]n); n.own = make(); show([bor]n.view.item);"),
            ("", "var[mut] n: Nest = { view = wrap([bor]b), own = make() }; n.view.item = [bor]n.own; n.own = make(); show([bor]n.view.item);"),
        ],
        "one part of 'n' holds a borrow of another part",
    );
    assert_refused(
        &[(
            "fun[] f(other: Item[bor]): Item[bor] = { var[mut] n: Nest = { view = wrap(other), own = make() }; var y: Item[bor] = [bor]n.own; aim([mut, bor]n.view, y); return n.view.item; };",
            "",
        )],
        "the borrow would dangle after the routine returns",
    );
}

#[test]
fn borrows_reached_through_a_held_borrow_keep_their_owner() {
    assert_refused(
        &[
            ("fun[] f(): Item[bor] = { var q: Pool = fill(); var l: Lent = { pool = [bor]q, pos = 0 }; return [bor]l.pool.main; };", ""),
        ],
        "the borrow would dangle after the routine returns",
    );
    assert_refused(
        &[
            ("pro[] f(g: Bag[mut, bor]): non = { var q: Pool = fill(); var l: Lent = { pool = [bor]q, pos = 0 }; g.items.push([bor]l.pool.main); };", ""),
        ],
        "the borrow would dangle after",
    );
}

#[test]
fn an_assignment_cannot_borrow_what_it_replaces() {
    let typ = "typ Own: rec = { rows: vec[Item], it: Item[bor] };";
    assert_refused(
        &[
            (typ, "var[mut] o: Own = { rows = { make() }, it = [bor]a }; o = { rows = {}, it = [bor]o.rows[0] };"),
            ("typ Own: rec = { rows: vec[Item], it: Item[bor] }; fun[] re(o: Own[bor]): Own = { return { rows = {}, it = [bor]o.rows[0] }; };",
             "var[mut] o: Own = { rows = { make() }, it = [bor]a }; o = re([bor]o);"),
        ],
        "cannot assign to 'o' a value that borrows from 'o'; the assignment replaces what it borrows",
    );
    assert_accepted(&[(
        typ,
        "var[mut] o: Own = { rows = { make() }, it = [bor]a }; o = { rows = {}, it = o.it }; show([bor]o.it);",
    )]);
}

#[test]
fn tasks_capture_nothing_that_holds_a_borrow() {
    assert_refused(
        &[
            (
                "",
                "var v: View = wrap([bor]a); [>]pro()[v[mov]] = { show([bor]v.item); };",
            ),
            (
                "",
                "var x: Item[bor] = [bor]a; [>]pro()[x[cln]] = { show(x); };",
            ),
        ],
        "borrowed values cannot cross a spawn or async thread boundary",
    );
    assert_refused(
        &[(
            "",
            "var x: Item[bor] = [bor]a; var h: Host = { hook = pro()[x[cln]]: int = { show(x); return 1; }, n = 1 }; [>]pro()[h[mov]] = { var n: int = h.n; };",
        )],
        "a routine value cannot cross a spawn or async thread boundary",
    );
}

#[test]
fn captures_name_the_binding_in_scope() {
    assert_accepted(&[
        ("", "var g: Bag = { items = { [bor]a } }; loop(x in g.items) { var f: {pro(): int} = pro()[x[cln]]: int = { show(x); return 1; }; var n: int = f(); };"),
        ("", "var x: Item[bor] = [bor]a; { var f: {pro(): int} = pro()[x[cln]]: int = { show(x); return 1; }; var n: int = f(); var x: int = 1; };"),
    ]);
    assert_refused(
        &[
            ("", "var myItem: Item[bor] = [bor]a; var f: {pro(): int} = pro()[my_item[cln]]: int = { show(my_item); return 1; }; a = make(); var n: int = f();"),
        ],
        "'f' holds a borrow of it and is used later",
    );
}

#[test]
fn borrows_of_parts_and_loops_that_run_once_are_accepted() {
    assert_accepted(&[
        ("", "var x: Item[bor] = open(Slot::Full([bor]a), [bor]a); show(x);"),
        ("fun[] f(v: View[bor]): Item[bor] = { return [bor]v.item; };", "var v: View = wrap([bor]a); var x: Item[bor] = f([bor]v); show(x);"),
        ("", "var g: Bag = { items = {} }; loop(true) { var own: Item = make(); show([bor]own); break; };"),
    ]);
}

#[test]
fn routines_in_other_files_pass_their_loans_on() {
    let ping = "pro[] ping(v: View[mut, bor], x: Item[bor], n: int): non = { if (n > 0) { pong(v, x, n - 1); } else {}; };\n";
    let pong = "pro[] pong(v: View[mut, bor], x: Item[bor], n: int): non = { v.item = x; ping(v, x, n); };\n";
    let main = |tail: &str| {
        format!("{PRELUDE}pro[] main(): int = {{ var[mut] a: Item = make(); var b: Item = make(); var[mut] v: View = wrap([bor]b); ping([mut, bor]v, [bor]a, 3); {tail} return 0; }};\n")
    };
    for (tail, count) in [
        ("show([bor]v.item);", 0),
        ("a = make(); show([bor]v.item);", 1),
    ] {
        let root = unique_temp_dir("loans_files");
        write_fixture_files(
            root.path(),
            &[
                ("app/alpha.fol", ping),
                ("app/main.fol", main(tail).as_str()),
                ("app/omega.fol", pong),
            ],
        );
        let errors =
            typecheck_fixture_entry_with_config(root.path(), "app", ResolverConfig::default())
                .err()
                .unwrap_or_default();
        assert_eq!(errors.len(), count, "{tail}: {errors:#?}");
    }
}

/// The routines of these seeds that the checker accepts. It has to refuse every
/// one that reads a changed owner.
fn accepted_samples(seeds: std::ops::Range<u64>) -> Vec<random_borrows::Sample> {
    let declarations = random_borrows::declarations(false);
    let mut accepted = Vec::new();
    for seed in seeds {
        let sample = random_borrows::sample(seed);
        let errors = typecheck_text(&format!("{declarations}{}", sample.source));
        assert!(
            errors
                .iter()
                .all(|error| error.kind().diagnostic_code().as_str().starts_with('O')),
            "{}\n{errors:#?}",
            sample.source
        );
        assert!(
            !sample.stale || !errors.is_empty(),
            "accepted a read of a changed owner:\n{}",
            sample.source
        );
        if errors.is_empty() {
            accepted.push(sample);
        }
    }
    accepted
}

#[test]
fn random_routines_never_read_a_changed_owner() {
    let count = accepted_samples(200..2000).len();
    assert!((300..1500).contains(&count), "{count} accepted");
}

/// Build the program, run it and give its output.
fn run(source: &str, arguments: &[&str]) -> String {
    const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "borrows", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "borrows", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;
    let root = unique_temp_dir("loans_run");
    write_fixture_files(
        root.path(),
        &[("app/build.fol", BUILD), ("app/src/main.fol", source)],
    );
    let package = root.path().join("app");
    let build = std::process::Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .args(arguments)
        .arg("--std-root")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/library"))
        .current_dir(&package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", root.path().join("cache"))
        .output()
        .expect("run folc");
    let errors = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "{source}\n{errors}");
    let output = std::process::Command::new(package.join(".fol/install/bin/borrows"))
        .output()
        .expect("run the program");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn accepted_random_routines_print_what_their_borrows_name() {
    let samples = accepted_samples(0..200);
    assert!(samples.len() > 40, "{} accepted", samples.len());
    let mut source = random_borrows::declarations(true);
    let mut calls = String::new();
    let mut text = String::new();
    for sample in &samples {
        source += &sample.source;
        calls += &sample.call;
        text += &sample.text;
    }
    source += &format!(
        "pro[] main(): int = {{\nvar flag: int = .arg_count() + 3;\n{calls}return 0;\n}};\n"
    );
    assert_eq!(run(&source, &[]), text);
    assert_eq!(run(&source, &["--release"]), text);
}

#[test]
fn borrow_programs_with_nested_arms_are_built() {
    let source = random_borrows::declarations(true)
        + "fun[] open(o: opt[Item[bor]], other: Item[bor]): Item[bor] = {
    when(o) {
        on(x) { { var n: int = x.value; if (n > 9) { return x; } else {}; }; }
        * {}
    };
    return other;
};
pro[] main(): int = {
    var a: Item = make(10);
    var b: Item = make(3);
    var seen: Item[bor] = open([bor]a, [bor]b);
    show(seen);
    loop(true) {
        when(b.value) {
            is(3) { show([bor]b); break; }
            * { break; }
        };
    };
    return 0;
};
";
    let text = "<item number 10>\n<item number 3>\n";
    assert_eq!(run(&source, &[]), text);
    assert_eq!(run(&source, &["--release"]), text);
}

/// An owner lives as long as a routine value in a record borrows it.
#[test]
fn routine_values_in_records_keep_what_they_borrow() {
    let source = random_borrows::declarations(true)
        + "pro[] main(): int = {
    var a: Item = make(4);
    var b: Item = make(5);
    var[mut] host: Host = { hook = pro()[b[cln]]: int = { show([bor]b); return 1; }, n = 1 };
    hang([mut, bor]host, [bor]a);
    var other: Item = make(6);
    call([bor]host);
    show([bor]other);
    return 0;
};
";
    let text = "<item number 4>\n<item number 6>\n";
    assert_eq!(run(&source, &[]), text);
    assert_eq!(run(&source, &["--release"]), text);
}
