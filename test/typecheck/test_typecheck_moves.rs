use super::*;

const PRELUDE: &str = "\
std Doubled: pro = { fun sum(other: Item): int; fun twice(): int = { return 2; }; };
typ Item()(Doubled): rec = { n: int, t: ptr[int] };
typ Two: rec = { l: Item, r: Item, k: int };
typ View: rec = { item: Item[bor] };
typ Edit: rec = { item: Item[mut, bor] };
typ Hold: rec = { m: opt[Item] };
typ Kept()(fin): rec = { m: opt[Item] };
typ Box: ent = { con NONE; con FULL: Item; };
typ File()(fin): rec = { id: int };
typ Plain: rec = { id: int };
pro (File)finalize(): non = { return; };
pro (Kept)finalize(): non = { return; };
pro[] make(n: int): Item = { return { n = n, t = [ref]n }; };
fun (Item[bor])sum(other: Item): int = { return self.n + other.n; };
pro[] eat(v: Item): non = { return; };
pro[] read(v[bor]: Item): int = { return v.n; };
pro[] bump(v[mut, bor]: Item): non = { v.n = v.n + 1; return; };
pro[] both(a[mut, bor]: Item, b[mut, bor]: Item): non = { a.n = b.n; return; };
";

fn check(body: &str) -> Vec<TypecheckError> {
    let source = format!(
        "{PRELUDE}\n\
         pro[] main(): int = {{\n\
             var[mut] t: Two = {{ l = make(1), r = make(2), k = 0 }};\n\
             var[mut] a: Item = make(3);\n\
             var k: int = 1;\n\
             {body}\n\
             return 0;\n\
         }};\n"
    );
    let root = unique_temp_dir("moves");
    write_fixture_files(root.path(), &[("app/main.fol", source.as_str())]);
    typecheck_fixture_entry_with_config(root.path(), "app", ResolverConfig::default())
        .err()
        .unwrap_or_default()
}

fn assert_accepted(bodies: &[&str]) {
    for body in bodies {
        let errors = check(body);
        assert!(
            errors.is_empty(),
            "expected no errors for:\n{body}\ngot: {errors:#?}"
        );
    }
}

/// Checks that each body gets one error, with the given text in it.
fn assert_refused(cases: &[(&str, &str)]) {
    for (body, message) in cases {
        let errors = check(body);
        assert!(
            matches!(errors.as_slice(), [error] if error.message().contains(message)),
            "expected only '{message}' for:\n{body}\ngot: {errors:#?}"
        );
    }
}

#[test]
fn different_fields_can_be_lent_at_once() {
    assert_accepted(&[
        "var[mut, bor] x: Item = t.l; var[mut, bor] y: Item = t.r; x.n = 1; y.n = 2;",
        "var[mut, bor] x: Item = [mut, bor]t.l; var[bor] y: Item = [bor]t.r; x.n = y.n;",
        "var[mut, bor] x: Item = t.l; bump([mut, bor]t.r); x.n = 1;",
        "both([mut, bor]t.l, [mut, bor]t.r);",
        "var[mut, bor] w: Two = t; var[mut, bor] x: Item = w.l; var[mut, bor] y: Item = w.r; x.n = 1; y.n = 2;",
    ]);
}

#[test]
fn a_lent_field_keeps_the_rest_of_its_owner_closed() {
    let lent = "owner 't' is inaccessible while borrowed";
    assert_refused(&[
        (
            "var[mut, bor] x: Item = t.l; var[mut, bor] y: Item = t.l; x.n = 1;",
            lent,
        ),
        (
            "var[mut, bor] x: Item = t.l; var[bor] y: Two = t; x.n = 1;",
            "same owner 't'",
        ),
        (
            "var[bor] w: Two = t; var[mut, bor] x: Item = t.l; var n: int = w.k;",
            lent,
        ),
        (
            "var[mut, bor] x: Item = t.l; var n: int = t.k; x.n = 1;",
            lent,
        ),
        ("var[mut, bor] x: Item = t.l; t.r = make(4); x.n = 1;", lent),
        ("var[mut, bor] x: Item = t.l; eat([mov]t.r); x.n = 1;", lent),
        (
            "var[mut, bor] x: Item = t.l; var u: Two = [mov]t; x.n = 1;",
            lent,
        ),
        (
            "both([mut, bor]t.l, [mut, bor]t.l);",
            "aliases the same owner 't'",
        ),
        (
            "both([mut, bor]t, [mut, bor]t.l);",
            "aliases the same owner 't'",
        ),
    ]);
}

#[test]
fn borrows_held_in_fields_are_passed_as_they_are() {
    assert_accepted(&[
        "var v: View = { item = [bor]a }; var n: int = read(v.item) + read([bor]v.item);",
        "var e: Edit = { item = [mut, bor]a }; bump(e.item); var n: int = read(e.item);",
    ]);
    assert_refused(&[
        (
            "var v: View = { item = [bor]a }; bump(v.item);",
            "must pass '[mut, bor]owner'",
        ),
        (
            "var e: Edit = { item = [mut, bor]a }; both(e.item, e.item);",
            "aliases the same owner 'e'",
        ),
        ("var n: int = read(t.l);", "must pass '[bor]owner'"),
    ]);
}

#[test]
fn moved_fields_can_be_filled_again() {
    assert_accepted(&[
        "eat([mov]t.l); t.l = make(5); var u: Two = [mov]t;",
        "eat([mov]a); a = make(5); eat([mov]a);",
        "var[mut] p: ptr[Item] = [ref]a; [drf]p = make(5); [drf]p = make(6);",
    ]);
    assert_refused(&[
        (
            "eat([mov]t.l); var u: Two = [mov]t;",
            "field '.l' was moved",
        ),
        (
            "eat([mov]t.l); t.r = make(5); eat([mov]t.l);",
            "use of moved field 't.l'",
        ),
    ]);
}

#[test]
fn a_receiver_is_not_an_argument_of_its_own_call() {
    assert_accepted(&[
        "var n: int = a.sum([mov]t.l);",
        "var n: int = a.twice(); var m: int = a.twice(); eat([mov]a);",
    ]);
    assert_refused(&[
        ("var n: int = a.sum([mov]a);", "use of moved binding 'a'"),
        (
            "eat([mov]a); var n: int = a.twice();",
            "use of moved binding 'a'",
        ),
    ]);
}

#[test]
fn payloads_move_only_out_of_a_holder_that_is_given_up() {
    assert_accepted(&[
        "var o: opt[Item] = [mov]a; when(o) { on(i) { eat([mov]i); } * {} };",
        "var h: Hold = { m = [mov]a }; when([mov]h.m) { on(i) { eat([mov]i); } * {} };",
        "var h: Hold = { m = [mov]a }; when(h.m) { on(i) { eat([mov]i); } * {} };",
        "var h: Hold = { m = [mov]a }; when(h.m) { on(i) { var n: int = i.n; } * {} }; when(h.m) { on(i) { var n: int = i.n; } * {} };",
    ]);
    assert_refused(&[
        ("var o: opt[Item] = [mov]a; when(o) { on(i) { eat([mov]i); } * {} }; when(o) { on(i) { var n: int = i.n; } * {} };", "use of moved binding 'o'"),
        ("var h: Hold = { m = [mov]a }; when(h.m) { on(i) { eat([mov]i); } * {} }; when(h.m) { on(i) { var n: int = i.n; } * {} };", "use of moved field 'h.m'"),
        ("var o: opt[Item] = [mov]a; var x: Item = o[]; var y: Item = o[];", "'o'"),
    ]);
}

/// What an arm may do with the payload of a `when`, for each kind of holder.
#[test]
fn an_arm_looks_at_a_payload_until_it_takes_it() {
    const LOOK: &str = "{ on(i) { var n: int = i.n; } * {} };";
    const TAKE: &str = "{ on(i) { eat([mov]i); } * {} };";
    let holders = [
        ("var[mut] o: opt[Item] = make(1);", "o"),
        ("var[mut] h: Hold = { m = make(1) };", "h.m"),
    ];
    for (owner, place) in holders {
        let when = format!("{owner} when({place})");
        assert_accepted(&[
            &format!("{when} {LOOK} when({place}) {LOOK} when({place}) {TAKE}"),
            &format!("{when} {TAKE} {place} = make(2); when({place}) {LOOK}"),
            &format!("{when} {{ on(i) {{ if(i.n == 2) {{ eat([mov]i); }} else {{}}; }} * {{}} }}; {place} = nil;"),
            &format!("{when} {{ on(i) {{ if(i.n == 2) {{ eat([mov]i); return 1; }} else {{}}; }} * {{}} }}; when({place}) {LOOK}"),
            &format!("{when} {{ on(i) {{ var n: int = i.n; {place} = nil; }} * {{}} }};"),
            &format!("{when} {{ on(i) {{ when({place}) {TAKE} }} * {{}} }};"),
            &format!("{when} {{ on(i) {{ loop(k < 3) {{ var n: int = i.n; {place} = nil; if(n == 2) {{ return 1; }} else {{ break; }}; }}; }} * {{}} }};"),
        ]);
        assert_refused(&[
            (&format!("{when} {TAKE} when({place}) {LOOK}"), "to keep it, pass '[cln]i' on in the arm"),
            (&format!("{when} {{ on(i) {{ if(i.n == 2) {{ eat([mov]i); }} else {{}}; }} * {{}} }}; when({place}) {LOOK}"), "use of moved"),
            (&format!("{when} {{ on(i) {{ {place} = nil; var n: int = i.n; }} * {{}} }};"), "is inaccessible while borrowed; 'i' holds a borrow of it"),
            (&format!("{when} {{ on(i) {{ loop(k < 3) {{ var n: int = i.n; {place} = nil; }}; }} * {{}} }};"), "is inaccessible while borrowed; 'i' holds a borrow of it"),
            (&format!("{when} {{ on(i) {{ eat([mov]i); eat([mov]i); }} * {{}} }};"), "use of moved binding 'i'"),
            (&format!("{when} {{ on(i) {{ eat(i); }} * {{}} }};"), "must state its operation"),
        ]);
    }
}

#[test]
fn a_change_of_the_owner_counts_only_where_its_path_leads() {
    let start = "var[mut] o: opt[Item] = make(1);";
    let look = "var n: int = i.n;";
    let arm = |body: &str| format!("{start} when(o) {{ on(i) {{ {body} }} * {{}} }};");
    let round = |body: &str| {
        format!("{start} for(x in {{1, 2}}) {{ when(o) {{ on(i) {{ {body} }} * {{}} }}; }};")
    };
    let accepted = [
        round(&format!("if(k == 1) {{ o = nil; break; }} else {{}}; {look}")),
        round(&format!("if(k == 1) {{ o = nil; return 1; }} else {{}}; {look}")),
        round(&format!("if(k == 1) {{ o = nil; panic(\"x\"); }} else {{}}; {look}")),
        round(&format!("if(k == 1) {{ o = nil; if(k == 2) {{ break; }} else {{ return 1; }}; }} else {{}}; {look}")),
        round(&format!("when(k) {{ is(1) {{ o = nil; break; }} is(2) {{ {look} }} * {{ {{ o = nil; }}; return 1; }} }}; {look}")),
        arm(&format!("if(k == 1) {{ o = nil; return 1; }} else {{}}; {look}")),
        arm(&format!("for(y in {{1, 2}}) {{ {look} o = nil; break; }};")),
        arm(&format!("for(y in {{1, 2}}) {{ {look} if(y == k) {{ o = nil; break; }} else {{}}; }};")),
        arm(&format!("loop(true) {{ {look} if(n == k) {{ o = nil; return 1; }} else {{}}; }};")),
        arm(&format!("for(y in {{1, 2}}) {{ if(y == k) {{ o = nil; return 1; }} else {{}}; }}; {look}")),
    ];
    assert_accepted(&accepted.each_ref().map(String::as_str));
    let refused = [
        round(&format!("if(k == 1) {{ o = nil; }} else {{}}; {look}")),
        round(&format!(
            "if(k == 1) {{ o = nil; if(k == 2) {{ break; }} else {{}}; }} else {{}}; {look}"
        )),
        round(&format!(
            "when(k) {{ is(1) {{ o = nil; }} * {{ break; }} }}; {look}"
        )),
        arm(&format!(
            "for(y in {{1, 2}}) {{ if(y == k) {{ o = nil; break; }} else {{}}; }}; {look}"
        )),
        arm(&format!("for(y in {{1, 2}}) {{ {look} o = nil; }};")),
        arm(&format!(
            "for(y in {{1, 2}}) {{ {look} if(y == k) {{ o = nil; }} else {{ break; }}; }};"
        )),
        arm(&format!(
            "loop(true) {{ if(k == 1) {{ o = nil; break; }} else {{}}; }}; {look}"
        )),
        arm("loop(i.n < 3) { o = nil; };"),
        arm("dfr [i[bor]] { var n: int = i.n; }; if(k == 1) { o = nil; return 1; } else {};"),
    ];
    let held = "is inaccessible while borrowed; 'i' holds a borrow of it";
    assert_refused(&refused.each_ref().map(|body| (body.as_str(), held)));
}

#[test]
fn an_arm_cannot_take_what_its_holder_only_borrows() {
    assert_refused(&[
        ("var h: Hold = { m = make(1) }; var[bor] o: opt[Item] = h.m; when(o) { on(i) { eat([mov]i); } * {} };", "cannot move 'i' out of 'o', which is only borrowed here"),
        ("var h: Hold = { m = make(1) }; when([bor]h.m) { on(i) { eat([mov]i); } * {} };", "cannot move 'i' out of 'h.m', which is only borrowed here"),
        ("var[mut] h: Kept = { m = make(1) }; when(h.m) { on(i) { eat([mov]i); } * {} };", "cannot partially move field '.m' out of the 'fin' value 'h'"),
    ]);
}

#[test]
fn an_arm_can_take_a_payload_in_parts() {
    let part = "var o: opt[Two] = [mov]t;";
    let start = format!("{part} when(o) {{ on(i)");
    assert_accepted(&[
        &format!("{start} {{ eat([mov]i.l); var n: int = read([bor]i.r) + i.k; eat([mov]i.r); }} * {{}} }};"),
        &format!("{start} {{ if(i.k == 1) {{ eat([mov]i.l); }} else {{ eat([mov]i.r); }}; var n: int = i.k; }} * {{}} }};"),
    ]);
    assert_refused(&[
        (&format!("{start} {{ eat([mov]i.l); }} * {{}} }}; when(o) {{ on(i) {{ var n: int = i.k; }} * {{}} }};"), "use of moved binding 'o'"),
        (&format!("{start} {{ eat([mov]i.l); var n: int = i.l.n; }} * {{}} }};"), "use of moved field 'i.l'"),
        (&format!("{start} {{ if(i.k == 1) {{ eat([mov]i.l); }} else {{}}; eat([mov]i.r); }} * {{}} }};"), "'i' has lost a part on only some of the ways"),
    ]);
}

#[test]
fn an_entry_arm_looks_at_a_payload_until_it_takes_it() {
    let start = "var[mut] b: Box = Box::FULL([mov]a); when(b) { is(Box::FULL(i))";
    let look = "when(b) { is(Box::FULL(i)) { var n: int = i.n; } * {} };";
    assert_accepted(&[
        &format!("{start} {{ var n: int = i.n; }} * {{}} }}; {look}"),
        &format!("{start} {{ eat([mov]i); }} * {{}} }}; b = Box::NONE; {look}"),
        &format!("{start} {{ var n: int = i.n; b = Box::NONE; }} * {{}} }};"),
        "var b: Box = Box::FULL([mov]a); var i: Item = when(b) { is(Box::FULL(i)) { [mov]i } * { make(2) } };",
    ]);
    assert_refused(&[
        (&format!("{start} {{ eat([mov]i); }} * {{}} }}; {look}"), "use of moved binding 'b'"),
        (&format!("{start} {{ b = Box::NONE; var n: int = i.n; }} * {{}} }};"), "is inaccessible while borrowed; 'i' holds a borrow of it"),
        ("var b: Box = Box::FULL([mov]a); when([bor]b) { is(Box::FULL(i)) { eat([mov]i); } * {} };", "cannot move 'i' out of 'b', which is only borrowed here"),
    ]);
}

#[test]
fn a_use_after_a_move_names_a_way_that_the_type_allows() {
    assert_accepted(&[
        "var o: opt[Item] = [mov]a; when([bor]o) { on(i) { var n: int = i.n; } * {} }; when(o) { on(i) { eat([mov]i); } * {} };",
        "var s: str = \"x\"; var u: str = [cln]s; var v: str = s;",
        "var u: int = [cpy]k; var v: int = k;",
        "eat([cln]a); eat([mov]a);",
    ]);
    assert_refused(&[
        ("var o: opt[Item] = [mov]a; when(o) { on(i) { eat([mov]i); } * {} }; when(o) { on(i) { var n: int = i.n; } * {} };", "use of moved binding 'o'; to keep it, pass '[cln]i' on in the arm"),
        ("var o: opt[File] = { id = 1 }; when(o) { on(f) { [fin]f; } * {} }; when(o) { on(f) { k; } * {} };", "use of moved binding 'o'; to keep it, only look at 'f' in the arm"),
        ("var o: opt[Item] = [mov]a; loop(k < 3) { when(o) { on(i) { eat([mov]i); } * {} }; };", "pass '[cln]i' on in the arm, or declare it"),
        ("var j: int = 1; var u: int = [mov]j; var v: int = j;", "use of moved binding 'j'; to keep it, pass '[cpy]j' instead of '[mov]j'"),
        ("eat([mov]a); eat([mov]a);", "to keep it, pass '[cln]a' instead of '[mov]a'"),
        ("var j: int = 1; loop(k < 3) { var u: int = [mov]j; };", "pass '[cpy]j' instead of '[mov]j', or declare it"),
    ]);
    let kept = check("var f: File = { id = 1 }; var g: File = [mov]f; var h: File = [mov]f;");
    assert!(
        kept.iter()
            .any(|error| error.message() == "use of moved binding 'f'"),
        "{kept:#?}"
    );
}

#[test]
fn values_with_finalizers_stay_where_the_finalizer_runs() {
    let shared = check("var f: File = { id = 1 }; var p: ptr[shared, File] = [ref]f;");
    assert!(
        shared.iter().any(|error| error.message().contains("fin")),
        "{shared:#?}"
    );
    let mutex = check("var m: mux[File] = { id = 1 };");
    assert!(
        mutex.iter().any(|error| error.message().contains("fin")),
        "{mutex:#?}"
    );
}

#[test]
fn records_with_the_fields_of_a_claiming_type_claim_nothing() {
    assert_accepted(&["var p: Plain = { id = 1 }; var q: Plain = p; var n: int = p.id + q.id;"]);
    assert_refused(&[(
        "var f: File = { id = 1 }; var g: File = f;",
        "transferred into 'g' must state its operation",
    )]);
}

#[test]
fn deferred_blocks_in_arms_of_arms_find_their_scope() {
    assert_accepted(&[
        "when(k) { is(1) { when(k) { is(1) { dfr[k[cpy]] { var n: int = k; }; } * { edf { var n: int = 1; }; } }; } * {} };",
    ]);
}

#[test]
fn borrows_of_moved_owners_name_the_owner() {
    let moved = "cannot borrow from 'a', whose value was already moved";
    assert_refused(&[
        ("eat([mov]a); var n: int = read([bor]a);", moved),
        ("eat([mov]a); var[bor] x: Item = a;", moved),
    ]);
}

#[test]
fn refused_captures_say_what_works() {
    assert_refused(&[(
        "var f: {fun (n: int): int} = fun(n: int)[a[bor]]: int = { return n + a.n; };",
        "pass 'a' to the routine value as a '[bor]' parameter instead",
    )]);
}

const LOOPED: &str = "is moved in a loop, and the next round would find it empty";

#[test]
fn loops_can_move_what_they_fill_again() {
    assert_accepted(&[
        "loop(t.k < 3) { eat([mov]a); a = make(1); }; eat([mov]a);",
        "loop(t.k < 3) { a = make(1); eat([mov]a); }; a = make(2); eat([mov]a);",
        "loop(true) { eat([mov]t.l); t.l = make(1); if(k == 2) { break; } else {}; }; eat([mov]t.l);",
        "loop(t.k < 3) { eat([mov]t.l); eat([mov]t.r); t = { l = make(1), r = make(2), k = 0 }; };",
        "loop(t.k < 3) { eat([mov]a); when(k) { is(1) { a = make(1); } * { a = make(2); } }; };",
        "loop(t.k < 3) { loop(true) { eat([mov]a); break; }; a = make(1); };",
        "loop(t.k < 3) { loop(t.k < 2) { eat([mov]a); a = make(1); }; eat([mov]a); a = make(2); };",
        "var v: vec[int] = {1, 2}; for(x in v) { eat([mov]a); a = make(x); };",
        "var[mut] o: opt[Item] = make(1); loop(t.k < 3) { var[mut] p: opt[Item] = nil; \
         when(o) { on(e) { p = make(read([bor]e)); } * {} }; o = [mov]p; };",
        "loop(t.k < 3) { dfr[a[mov]] { var n: int = a.n; }; a = make(1); };",
        "var o: opt[Item] = make(1); loop(t.k < 3) { when([bor]o) { on(e) { k; } * {} }; };",
        "var o: opt[Item] = make(1); loop(t.k < 3) { when(o) { on(e) { k; } * {} }; };",
    ]);
}

#[test]
fn loops_cannot_find_a_moved_value_in_the_next_round() {
    assert_refused(&[
        ("loop(t.k < 3) { eat([mov]a); };", LOOPED),
        ("loop(t.k < 3) { eat([mov]t.l); };", "'t.l' is moved in a loop"),
        ("loop(t.k < 3) { var n: int = read([bor]a); eat([mov]a); };", LOOPED),
        ("loop(t.k < 3) { eat([mov]a); if(k == 1) { a = make(1); } else {}; };", LOOPED),
        ("loop(t.k < 3) { loop(true) { eat([mov]a); break; }; };", LOOPED),
        ("loop(t.k < 3) { loop(t.k < 2) { eat([mov]a); }; a = make(1); };", LOOPED),
        ("var v: vec[int] = {1, 2}; for(x in v) { eat([mov]a); };", LOOPED),
        ("var v: vec[int] = {1, 2}; for(x in v when read([bor]a) > 0) { eat([mov]a); };", LOOPED),
        ("var o: opt[Item] = make(1); loop(t.k < 3) { when(o) { on(e) { eat([mov]e); } * {} }; };", LOOPED),
        ("loop(t.k < 3) { dfr[a[mov]] { var n: int = a.n; }; };", LOOPED),
    ]);
}

#[test]
fn a_move_before_leaving_a_loop_counts_only_after_it() {
    assert_accepted(&[
        "loop(true) { eat([mov]a); break; };",
        "loop(true) { eat([mov]a); break; }; a = make(1); eat([mov]a);",
        "loop(t.k < 3) { if(k == 2) { eat([mov]a); return 1; } else {}; }; eat([mov]a);",
        "loop(t.k < 3) { if(k == 2) { eat([mov]a); panic(\"x\"); } else {}; }; eat([mov]a);",
        "loop(true) { eat([mov]t.l); break; }; eat([mov]t.r);",
        "loop(true) { if(k == 2) { a = make(1); break; } else {}; eat([mov]a); a = make(3); }; eat([mov]a);",
    ]);
    assert_refused(&[
        (
            "loop(true) { eat([mov]a); break; }; eat([mov]a);",
            "use of moved",
        ),
        (
            "loop(true) { eat([mov]t.l); break; }; eat([mov]t.l);",
            "use of moved field 't.l'",
        ),
        (
            "loop(true) { eat([mov]a); if(k == 2) { break; } else {}; a = make(1); }; eat([mov]a);",
            "use of moved",
        ),
        (
            "loop(t.k < 3) { a = make(1); eat([mov]a); }; eat([mov]a);",
            "use of moved",
        ),
    ]);
}

#[test]
fn moves_in_failure_handlers_are_remembered() {
    let source = |after: &str| {
        format!(
            "typ Item: rec = {{ n: int, t: ptr[int] }};
             pro[] eat(v: Item): non = {{ return; }};
             pro[] make(n: int): Item / int = {{
                 if(n == 0) {{ report 1; }} else {{}};
                 return {{ n = n, t = [ref]n }};
             }};
             pro[] main(a: Item): int = {{
                 var b: Item = make(1) || on(e) {{ [mov]a }};
                 {after}
                 return 0;
             }};"
        )
    };
    for (after, refused) in [("", false), ("eat([mov]b);", false), ("eat([mov]a);", true)] {
        let root = unique_temp_dir("moves");
        write_fixture_files(root.path(), &[("app/main.fol", source(after).as_str())]);
        let errors =
            typecheck_fixture_entry_with_config(root.path(), "app", ResolverConfig::default())
                .err()
                .unwrap_or_default();
        assert_eq!(!errors.is_empty(), refused, "{after}: {errors:#?}");
    }
}

#[test]
fn moved_bindings_cannot_be_captured() {
    assert_refused(&[
        (
            "eat([mov]a); dfr[a[mov]] { k; };",
            "'a' cannot be captured, because its value was already moved",
        ),
        (
            "eat([mov]t.l); dfr[t[mov]] { k; };",
            "'t' cannot be captured, because its field '.l' was already moved",
        ),
    ]);
}
