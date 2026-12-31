//! Programs that move, replace, lend and drop values, built every way.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "moves", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "moves", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

/// Builds the program and returns where it is.
fn build(name: &str, arguments: &[&str]) -> (TempFixture, PathBuf) {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = TempFixture::new("native_moves");
    let package = fixture.path().join("moves");
    std::fs::create_dir_all(package.join("src")).expect("package");
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
    std::fs::copy(
        repository.join("test/moves").join(name),
        package.join("src/main.fol"),
    )
    .expect("program");
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .args(arguments)
        .arg("--std-root")
        .arg(repository.join("lang/library"))
        .current_dir(&package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", fixture.path().join("cache"))
        .output()
        .expect("run folc");
    assert!(
        build.status.success(),
        "{name} {arguments:?}: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let program = package.join(".fol/install/bin/moves");
    (fixture, program)
}

/// What the program prints, one number or text per line.
fn run(name: &str, arguments: &[&str]) -> Vec<String> {
    let (_fixture, program) = build(name, arguments);
    let output = Command::new(program).output().expect("run the program");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{name} {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

/// What `folc code <command>` says about a program that it refuses.
fn refusal(source: &str, command: &str) -> String {
    let fixture = TempFixture::new("native_moves");
    std::fs::create_dir_all(fixture.path().join("src")).expect("package");
    std::fs::write(fixture.path().join("build.fol"), BUILD).expect("build file");
    std::fs::write(fixture.path().join("src/main.fol"), source).expect("program");
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", command, "--std-root"])
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lang/library"))
        .current_dir(fixture.path())
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", fixture.path().join("cache"))
        .output()
        .expect("run folc");
    assert!(!output.status.success(), "accepted: {source}");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Checks that every build prints the same and returns the lines.
fn run_every_way(name: &str) -> Vec<String> {
    let plain = run(name, &[]);
    assert_eq!(run(name, &["--release"]), plain, "{name} with --release");
    assert_eq!(
        run(name, &["--sanitize", "address"]),
        plain,
        "{name} with --sanitize address"
    );
    plain
}

/// Checks that the program makes `count` values and drops each of them once.
fn assert_dropped_once(lines: &[String], count: usize) {
    let mut events: BTreeMap<u64, String> = BTreeMap::new();
    for number in lines.iter().filter_map(|line| line.parse::<u64>().ok()) {
        let event = match number / 100_000 {
            1 => "made ",
            2 => "dropped ",
            _ => continue,
        };
        events.entry(number % 100_000).or_default().push_str(event);
    }
    assert_eq!(events.len(), count, "{lines:?}");
    for (value, events) in events {
        assert_eq!(events, "made dropped ", "value {value}: {lines:?}");
    }
}

#[test]
fn every_value_is_finalized_exactly_once() {
    assert_dropped_once(&run_every_way("drops.fol"), 68);
}

#[test]
fn growing_containers_finalize_what_they_lose() {
    assert_dropped_once(&run_every_way("growing.fol"), 79);
}

#[test]
fn loops_move_and_fill_outer_bindings() {
    let lines = run_every_way("loops.fol");
    assert_dropped_once(&lines, 30);
    let rest: Vec<&str> = lines
        .iter()
        .filter(|line| line.len() < 6)
        .map(String::as_str)
        .collect();
    assert_eq!(rest.join(" "), "6 24 4 96 44 51 52 53 75 243");
}

#[test]
fn values_that_only_move_are_never_copied() {
    assert_eq!(run_every_way("shelved.fol").join(" "), "-1 3000 5 2 7");
    let (_fixture, program) = build("shelved.fol", &["--release"]);
    let bytes = std::fs::read(program).expect("read the program");
    let has = |name: &[u8]| bytes.windows(name.len()).any(|part| part == name);
    assert!(has(b"__fol_drop_ty_"), "the program names its helpers");
    assert!(!has(b"__fol_clone_ty_"), "a value is copied");
}

/// Reading a payload of a borrowed entry takes no copy of it.
#[test]
fn arms_read_borrowed_payloads_in_place() {
    let printed = run_every_way("peeks.fol").join(" ");
    assert_eq!(printed, "3 2 102 0 4 -2 15 6 20 15 -1 -2 15 -3");
    let (_fixture, program) = build("peeks.fol", &["--release"]);
    let bytes = std::fs::read(program).expect("read the program");
    let has = |name: &[u8]| bytes.windows(name.len()).any(|part| part == name);
    assert!(has(b"__fol_drop_ty_"), "the program names its helpers");
    assert!(!has(b"__fol_clone_ty_"), "a payload is copied");
}

#[test]
fn arms_that_keep_a_borrowed_payload_have_their_own() {
    let printed = run_every_way("keeps.fol").join(" ");
    assert_eq!(
        printed,
        "a1,b2,new, a1,b2,new, text3, text3, 2 5 2 a1 other x9, gone"
    );
}

#[test]
fn queued_and_selected_messages_are_finalized_once() {
    assert_eq!(
        run_every_way("channels.fol").join(" "),
        "returned 2 3 11 12 11 22 selected 21 31 32 left 33 refused 41 51 55 blocks 56 54 52 1"
    );
}

#[test]
fn types_with_the_same_fields_keep_their_own_claims() {
    let printed = run_every_way("claims.fol").join(" ");
    assert_eq!(printed, "6 302 201 6 205 204 1 9 403 1 5 406 207 9");
}

#[test]
fn entries_are_finalized_like_records() {
    let printed = run_every_way("entries.fol").join(" ");
    assert_eq!(
        printed,
        "1001 2002 1002 1018 1004 2005 1005 1007 places \
         1017 1015 1014 1013 1012 1010 1011 1009 1008 1006 1000 1003 \
         21 1022 2023 1023 opened deferred 1024 1021 \
         31 32 apart apart 31 31 2031 1031 32 33 next looked 1033 1032 \
         state state states state state state state \
         generic held held 41 handle"
    );
}

#[test]
fn a_missing_finalizer_names_the_type() {
    for (declaration, value) in [
        ("typ Lost()(fin): rec = { id: int };", "Lost = { id = 1 }"),
        ("typ Lost()(fin): ent = { con NONE; };", "Lost = Lost::NONE"),
        (
            "typ Lost(T)(fin): ent = { con NONE; con SOME: T; };",
            "Lost[int] = Lost::SOME(1)",
        ),
    ] {
        let source =
            format!("{declaration}\npro[] main(): int = {{ var lost: {value}; return 0; }};\n");
        let message = refusal(&source, "build");
        assert!(message.contains("L1001"), "{message}");
        assert!(message.contains("src/main.fol:1:5"), "{message}");
    }
}

#[test]
fn arms_look_at_payloads_and_leave_them_in_place() {
    let printed = run_every_way("looks.fol").join(" ");
    assert_eq!(
        printed,
        "1 1 2 2 3 3 looked 1003 1002 1001 \
         3011 1011 3021 1021 refill 1031 2031 taken \
         kept kept refill 1012 1022 1032 2032 taken \
         41 42 later 4041 1041 42 155 1051 1052 107 parts 1054 1053 \
         55 55 1055 2055 pointed \
         61 61 3061 1061 63 rounds 1063 71 3071 72 3072 72 \
         some 5 some 1082 end 1081 1042"
    );
}

#[test]
fn constraint_calls_lend_or_take_their_receiver() {
    let printed = run_every_way("constraints.fol").join(" ");
    assert_eq!(
        printed,
        "1 1 1001 2 2 3 1003 2004 4 5 6 7 7 8 8 8 8 8 1008 \
         2009 9 after kept after 2010 2011 11 2012 12 13 1013 14 1014 \
         fields 30 15 1 1015 2016 16 2 17 shell 1017 2018 18 shell \
         1019 19 choice 20 choice first 21 1021 first 2022 22 1023 23 2024 24 50 50 \
         defaults twice twice 5 27 1027 twice 28 31 32 33 3033 1002 42 1004 1028"
    );
}

/// A generic body is refused for the types whose routine takes the receiver.
#[test]
fn an_instance_cannot_use_a_receiver_that_a_call_took() {
    let used = "it is used again afterwards";
    let held = "what held it is used again afterwards";
    let lent = "it is only borrowed here";
    for (body, reason) in [
        ("(x: T): non = { x.use(); x.use(); return; };", used),
        ("(x: T): non = { for (i in {1, 2}) { x.use(); }; return; };", used),
        ("(x: T): non = { if (true) { x.use(); } else {}; x.use(); return; };", used),
        ("(x: T): T = { x.use(); return [mov]x; };", used),
        ("(x: T): non = { look([bor]x); return; };\npro look(T: Used)(x[bor]: T): non = { x.use(); return; };", lent),
        ("(x: T): non = { var o: opt[T] = [mov]x; when(o) { on(y) { y.use(); y.use(); } * {} }; return; };", used),
        ("(x: T): non = { var o: opt[T] = [mov]x; when(o) { on(y) { y.use(); } * {} }; when(o) { on(y) {} * {} }; return; };", held),
        ("(x: T): non = { var o: Slot[T] = Slot::FULL([mov]x); when(o) { is(Slot::FULL(y)) { y.use(); y.use(); } * {} }; return; };", used),
        ("(x: T): non = { var o: Slot[T] = Slot::FULL([mov]x); when(o) { is(Slot::FULL(y)) { y.use(); } * {} }; when(o) { is(Slot::FULL(y)) {} * {} }; return; };", held),
        ("(x: T): non = { var h: Hold[T] = { item = [mov]x }; h.item.use(); return; };", "it is a field of a value with a finalizer"),
    ] {
        let source = format!(
            "std Used: pro = {{ pro use(): non; }};\n\
             typ File()(fin): rec = {{ id: int }};\n\
             pro (File)finalize(): non = {{ return; }};\n\
             typ Desk()(Used): rec = {{ file: ptr[File] }};\n\
             pro (Desk)use(): non = {{ return; }};\n\
             typ Slot(T): ent = {{ con FREE; con FULL: T; }};\n\
             typ Hold(T)(fin): rec = {{ item: T }};\n\
             pro (Hold[T])finalize(T)(): non = {{ return; }};\n\
             pro[] main(): int = {{\n\
                 var file: File = {{ id = 1 }};\n\
                 var desk: Desk = {{ file = [ref]file }};\n\
                 go([mov]desk);\n\
                 return 0;\n\
             }};\n\
             pro go(T: Used){body}\n"
        );
        let message = refusal(&source, "check");
        assert!(message.contains("O1001"), "{body}: {message}");
        assert!(
            message.contains("with 'Desk' for 'T', 'use' takes") && message.contains(reason),
            "{body}: {message}"
        );
        assert!(message.contains("src/main.fol:1"), "{body}: {message}");
    }
}

/// A generic body is refused for the types whose values it would lose.
#[test]
fn an_instance_cannot_lose_a_linear_value() {
    let ends = |place: &str| {
        format!("the scope ends while still holding the linear resource '{place}'; release it with a consuming call or pass it on")
    };
    let may_end = |place: &str| {
        format!("the scope may end while still holding the linear resource '{place}'; every path must release it or pass it on")
    };
    let replaced = |place: &str| {
        format!("assigning over '{place}' would drop a linear resource without releasing it")
    };
    let emptied = |place: &str| {
        format!("emptying '{place}' would drop a linear resource without releasing it")
    };
    let shell = "var o: opt[T] = [mov]x;";
    let entry = "var o: Slot[T] = Slot::FULL([mov]x);";
    let hold = "var h: Hold[T] = { item = [mov]x };";
    for (body, reason) in [
        ("return;".to_string(), ends("x")),
        ("if (k == 1) { x.end(); } else {}; return;".to_string(), may_end("x")),
        ("if (k == 1) { return; } else {}; x.end(); return;".to_string(), ends("x")),
        ("when(k) { is(1) { x.end(); } is(2) { eat([mov]x); } * {} }; return;".to_string(), may_end("x")),
        ("for (i in {1, 2}) { var y: T = [mov]x; break; }; return;".to_string(), ends("y")),
        ("var y: T = [mov]x; return;".to_string(), ends("y")),
        ("same([mov]x); return;".to_string(), "'go' discards a linear resource".to_string()),
        (format!("{shell} return;"), ends("o")),
        (format!("{shell} when(o) {{ on(y) {{ .echo(k); }} * {{}} }}; return;"), may_end("o")),
        (format!("{shell} when(o) {{ on(y) {{ if (k == 1) {{ y.end(); }} else {{}}; }} * {{}} }}; return;"), may_end("o")),
        ("var[mut] o: opt[T] = [mov]x; o = nil; return;".to_string(), replaced("o")),
        (format!("{entry} return;"), ends("o")),
        (format!("{entry} when(o) {{ is(Slot::FULL(y)) {{ if (k == 1) {{ y.end(); }} else {{}}; }} * {{}} }}; return;"), may_end("o")),
        (format!("{hold} return;"), ends("h.item")),
        (format!("{hold} if (k == 1) {{ eat([mov]h.item); }} else {{}}; return;"), may_end("h.item")),
        ("var v: vec[T] = {[mov]x}; return;".to_string(), ends("v")),
        ("var[mut] v: vec[T] = {[mov]x}; v.clear(); return;".to_string(), emptied("v")),
        ("var[mut] v: vec[T] = {[mov]x}; v.truncate(k); return;".to_string(), emptied("v")),
        ("var v: vec[T] = {[mov]x}; empty([mov]v); return;\n};\npro empty(T)(xs: vec[T]): non = { var[mut] v: vec[T] = [mov]xs; v.clear(); return;".to_string(), emptied("v")),
        ("var p: ptr[T] = [ref]x; return;".to_string(), ends("p")),
        ("dfr [x[mov]] { .echo(1); }; return;".to_string(), ends("x")),
        (format!("{hold} h.drop(); return;\n}};\npro (Hold[T])drop(T)(): non = {{ return;"), ends("self.item")),
        ("lend([mov]x); return;\n};\npro lend(T)(x: T): non = { return;".to_string(), ends("x")),
    ] {
        let source = linear_program(&format!("var t: Tok = {{ id = 1 }}; go([mov]t, 1);\n    return 0;\n}};\npro go(T: Ends)(x: T, k: int): non = {{ {body}"));
        let message = refusal(&source, "check");
        assert!(message.contains("O1001"), "{body}: {message}");
        assert!(
            message.contains(&format!("with 'Tok' for 'T', {reason}")),
            "{body}: {message}"
        );
        assert!(message.contains("src/main.fol:"), "{body}: {message}");
    }
    for (body, reason) in [
        ("go([mov]t);\n    return 0;\n};\npro go(T: lin)(x: T): non = { return;", "with 'Tok' for 'T', the scope ends"),
        ("var o: opt[Tok] = [mov]t; go([mov]o);\n    return 0;\n};\npro go(T)(x: T): non = { return;", "with 'opt[Tok]' for 'T', the scope ends"),
        ("var[mut] u: Tok = { id = 2 }; go([mut, bor]u, [mov]t); [mov]u.end();\n    return 0;\n};\npro go(T)(place[mut, bor]: T, x: T): non = { place = [mov]x; return;", "with 'Tok' for 'T', assigning over 'place'"),
        ("go([mov]t, 1);\n    return 0;\n};\npro go(T, U)(x: T, y: U): U = { return [mov]y;", "with 'Tok' for 'T', the scope ends"),
        ("var s: Seal[Tok] = { item = [mov]t };\n    return 0;\n};\ntyp Seal(T)(fin): rec = { item: T };\npro (Seal[T])finalize(T)(): non = { return;", "with 'Tok' for 'T', the scope ends while still holding the linear resource 'self.item'"),
    ] {
        let source = linear_program(&format!("var t: Tok = {{ id = 1 }}; {body}"));
        for command in ["check", "build"] {
            let message = refusal(&source, command);
            assert!(message.contains(reason), "{body}: {message}");
        }
    }
}

#[test]
fn holders_of_linear_values_give_them_away() {
    let printed = run_every_way("holders.fol").join(" ");
    assert_eq!(printed, "1 1 1 7 11 12 2 8 3 4 106 7 8 9 9 1001");
    assert_eq!(run("awaited.fol", &[]), ["5"]);
    assert_eq!(run("awaited.fol", &["--release"]), ["5"]);
}

#[test]
fn a_routine_cannot_lose_a_linear_value_in_a_holder() {
    let ends = |place: &str| {
        format!("the scope ends while still holding the linear resource '{place}'; release it with a consuming call or pass it on")
    };
    let may_end = |place: &str| {
        format!("the scope may end while still holding the linear resource '{place}'; every path must release it or pass it on")
    };
    let queued = |channel: &str, message: &str| {
        format!("the channel '{channel}' cannot carry '{message}', a linear resource: a message that nobody receives would be dropped without a release")
    };
    let discards = "'main' discards a linear resource; bind it so it can be released";
    let states = "must state its operation: use '[mov]', '[cpy]', or '[cln]'";
    let hold = "var h: Hold[Tok] = { item = [mov]t };";
    let work = "[mov]t.end(); var e: evt[Tok] = tok() | async;";
    for (body, reason) in [
        (format!("{hold} return 0;"), ends("h.item")),
        (format!("{hold} if (h.count == 1) {{ [mov]h.item.end(); }} else {{}}; return 0;"), may_end("h.item")),
        (format!("{hold} h.item = tok(); [mov]h.item.end(); return 0;").replace("var h", "var[mut] h"), "assigning over 'h.item' would drop a linear resource".to_string()),
        ("var h: Hold[Hold[Tok]] = { item = { item = [mov]t } }; return 0;".to_string(), ends("h.item.item")),
        ("var s: Slot[Tok] = Slot::FULL([mov]t); return 0;".to_string(), ends("s")),
        ("var s: err[Tok] = [mov]t; return 0;".to_string(), ends("s")),
        ("var s: vec[Hold[Tok]] = {{ item = [mov]t }}; return 0;".to_string(), ends("s")),
        ("[mov]t.end(); hold(); return 0;".to_string(), discards.to_string()),
        ("[mov]t.end(); tok() | async; return 0;".to_string(), discards.to_string()),
        (format!("{work} return 0;"), ends("e")),
        (format!("{work} if (1 == 1) {{ var d: Tok = e | await; [mov]d.end(); }} else {{}}; return 0;"), may_end("e")),
        ("[mov]t.end(); var c: chn[Tok]; return 0;".to_string(), queued("c", "Tok")),
        ("[mov]t.end(); var c: chn[Hold[Tok]]; return 0;".to_string(), queued("c", "Hold[Tok]")),
        ("var u: Tok = t; [mov]t.end(); [mov]u.end(); return 0;".to_string(), states.to_string()),
        ("eat(t); [mov]t.end(); return 0;".to_string(), states.to_string()),
        (format!("{hold} drop([mov]h); return 0;\n}};\npro[] drop(d: Hold[Tok]): non = {{ return;"), ends("d.item")),
        ("take([bor]t); [mov]t.end(); return 0;\n};\npro[] take(d[bor]: Tok): non = { var u: Tok = d; [mov]u.end(); return;".to_string(), "cannot be transferred out of borrow binding 'd'".to_string()),
    ] {
        let source = linear_program(&format!("var t: Tok = {{ id = 1 }}; {body}"))
            .replace("item: T }", "item: T, count: int }")
            .replace("[mov]t }", "[mov]t, count = 1 }")
            .replace("{ item = [mov]t, count = 1 } }", "{ item = [mov]t, count = 1 }, count = 1 }")
            + "pro[] tok(): Tok = { return { id = 2 }; };\n\
               pro[] hold(): Hold[Tok] = { return { item = tok(), count = 1 }; };\n";
        for command in ["check", "build"] {
            let message = refusal(&source, command);
            assert!(message.contains(&reason), "{body}: {message}");
            assert!(message.contains("O1001"), "{body}: {message}");
        }
    }
}

/// A program with a linear type, whose `main` starts with `body`.
fn linear_program(body: &str) -> String {
    format!(
        "std Ends: pro = {{ pro end(): non; }};\n\
         typ Tok()(lin, Ends): rec = {{ id: int }};\n\
         pro (Tok)end(): non = {{ return; }};\n\
         typ Slot(T): ent = {{ con FREE; con FULL: T; }};\n\
         typ Hold(T): rec = {{ item: T }};\n\
         pro eat(T: Ends)(x: T): non = {{ x.end(); return; }};\n\
         pro same(T)(x: T): T = {{ return [mov]x; }};\n\
         pro[] main(): int = {{\n    {body}\n}};\n"
    )
}

#[test]
fn instances_release_or_pass_on_linear_values() {
    let printed = run_every_way("linears.fol").join(" ");
    assert_eq!(
        printed,
        "1 103 2 101 3 110 4 103 5 6 7 8 empty 9 10 11 12 13 14 first 15 1016 any any"
    );
}

#[test]
fn a_change_that_leaves_the_arm_ends_its_look() {
    let printed = run_every_way("leaves.fol").join(" ");
    assert_eq!(
        printed,
        "1 1001 gone 1 1 1 kept 1001 1002 11 1002 1003 22 2 2 1002 14 4 4 1004 end 1005"
    );
}

#[test]
fn a_loan_of_a_part_is_the_part_itself() {
    let printed = run_every_way("lends.fol").join(" ");
    assert_eq!(
        printed,
        "1 1 3 3 5 6 6 end 2006 1001 11 12 22 end 2022 1021 2012 1011 \
         33 41 41 end 2041 1041 2033 1031 \
         text new text 1 7 new text new text 13 15 3 13 51 2051 1051 24 1"
    );
}

#[test]
fn a_loan_of_a_part_follows_the_rules_of_its_owner() {
    let shared = "'held' is a shared pointer, whose value is read-only";
    let read_only = "cannot change 'view.page' through the read-only borrow";
    let element = "an element of 'held', a 'seq[int]', cannot be changed in place";
    let module = "module-level binding 'total' is immutable";
    let taken = "lend the element, as in 'var[bor] part: T = held[i];'";
    let used = "owner 'held' is inaccessible while borrowed";
    for (body, code, reason) in [
        ("var[imu] held: ptr[Page] = [ref][mov]made; add([mut, bor]held[]);", "O2003", "var[mut]"),
        ("var held: ptr[shared, Page] = [ref][mov]made; add([mut, bor]held[]);", "O2003", shared),
        ("var view: View = { page = [bor]made }; add([mut, bor]view.page);", "O2003", read_only),
        ("var held: seq[int] = {1, 2}; step([mut, bor]held[0]);", "O2003", element),
        ("step([mut, bor]total);", "O2003", module),
        ("var held: ptr[Page] = [ref][mov]made; both([mut, bor]held[], [bor]held[]);", "O2002", "aliases the same owner 'held'"),
        ("var held: ptr[Page] = [ref][mov]made; var[bor] seen: Page = held[]; eat([mov]held); look(seen);", "O2001", used),
        ("var held: vec[Page] = {[mov]made}; var[bor] seen: Page = held[0]; held.push(page()); look(seen);", "O2001", used),
        ("var held: opt[Page] = [mov]made; var[bor] seen: Page = held[]; held = nil; look(seen);", "O2001", used),
        ("var held: vec[Page] = {[mov]made}; var out: Page = held[0];", "O1001", taken),
        ("return 0;\n};\nfun[] first(p: Page): Page[bor] = { var held: ptr[Page] = [ref][mov]p; return [bor]held[];", "O1001", "cannot return a borrow of the owned local 'held'"),
    ] {
        let end = if body.contains("fun[] first") { "" } else { " return 0;" };
        let source = format!(
            "typ File()(fin): rec = {{ id: int }};\n\
             pro (File)finalize(): non = {{ return; }};\n\
             typ Page: rec = {{ n: int, file: ptr[File] }};\n\
             typ View: rec = {{ page: Page[bor] }};\n\
             var total: int = 1;\n\
             pro[] page(): Page = {{ var file: File = {{ id = 1 }}; return {{ n = 1, file = [ref]file }}; }};\n\
             pro[] look(p[bor]: Page): non = {{ return; }};\n\
             pro[] add(p[mut, bor]: Page): non = {{ p.n = p.n + 1; return; }};\n\
             pro[] both(p[mut, bor]: Page, q[bor]: Page): non = {{ return; }};\n\
             pro[] eat(p: ptr[Page]): non = {{ return; }};\n\
             pro[] step(n[mut, bor]: int): non = {{ n = n + 1; return; }};\n\
             pro[] main(): int = {{ var made: Page = page(); {body}{end} }};\n"
        );
        let message = refusal(&source, "check");
        assert!(message.contains(code), "{body}: {message}");
        assert!(message.contains(reason), "{body}: {message}");
    }
}

#[test]
fn a_loan_is_over_where_no_way_uses_it() {
    let printed = run_every_way("borrows.fol").join(" ");
    assert_eq!(printed, "1 2 5 8 109 12 1 6 7 7 9 10 13");
    let owner = "owner 'q' is inaccessible while borrowed";
    for body in [
        "if (c) { q = b(2); } else {}; look(r);",
        "if (c) { q = b(2); look(r); return; } else {}; look(r);",
        "if (c) { q = b(2); if (c) { return; } else {}; } else {}; look(r);",
        "if (c) { q = b(2); } else { return; }; look(r);",
        "for (i in {1, 2}) { look(r); q = b(2); };",
        "for (i in {1, 2}) { if (i == 2) { look(r); } else { q = b(2); }; };",
        "loop (true) { if (c) { q = b(2); break; } else {}; look(r); return; }; look(r);",
        "dfr[r[bor]] { look(r); }; if (c) { q = b(2); return; } else {}; look(r);",
        "if (c) { dfr[r[bor]] { look(r); }; q = b(2); return; } else {}; look(r);",
        "var[bor] s: Box = r; if (c) { q = b(2); look(s); return; } else {}; look(r);",
        "var v: View = { seen = r }; if (c) { q = b(2); look(v.seen); return; } else {}; look(r);",
    ] {
        let source = format!(
            "typ Box: rec = {{ n: int, s: str }};\n\
             typ View: rec = {{ seen: Box[bor] }};\n\
             pro[] look(b[bor]: Box): non = {{ return; }};\n\
             fun[] b(n: int): Box = {{ return {{ n = n, s = \"t\" }}; }};\n\
             pro[] run(c: bol): non = {{\n\
                 var[mut] q: Box = b(1); var[bor] r: Box = q; {body} return;\n\
             }};\n\
             pro[] main(): int = {{ run(true); return 0; }};\n"
        );
        let message = refusal(&source, "check");
        assert!(message.contains("O2001"), "{body}: {message}");
        assert!(message.contains(owner), "{body}: {message}");
    }
}

#[test]
fn a_task_calls_through_a_constraint() {
    assert_eq!(run("tasks.fol", &[]), ["26"]);
    assert_eq!(run("tasks.fol", &["--release"]), ["26"]);
}

#[test]
fn entries_finalize_what_their_pointers_own() {
    let printed = run_every_way("pointers.fol").join(" ");
    assert_eq!(
        printed,
        "held 1017 open 1016 1015 1014 1012 1013 1010 1011 1009 1008 1006 1005 1003 1004 1002 1001 \
         moved 1021 22 22 eat 1022 1023 arm split 1024 1025 1026 inner 27 1027 1028 0 1029 \
         kept 1021 22 22 eat 1022 arm split 1024 1025 1026 inner 27 1027 1028 29 1023 \
         cell 1030 cell chain 1032 1031"
    );
}

#[test]
fn fields_are_lent_and_moved_apart() {
    assert_eq!(
        run_every_way("fields.fol"),
        ["35", "35", "8", "8", "8", "1008", "9", "tag", "2001", "3", "12", "9", "tag"]
    );
}
