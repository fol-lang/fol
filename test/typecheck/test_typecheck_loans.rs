use super::*;

const PRELUDE: &str = "\
typ Item: rec = { value: int };
typ View: rec = { item: Item[bor], tag: int };
typ Nested: rec = { view: View };
typ Bag: rec = { items: vec[Item[bor]] };
typ Writer: rec = { item: Item[mut, bor] };
typ Holder(T): rec = { value: T };
typ Slot: ent = { con Full: Item[bor]; con Empty: int; };
fun[] eat(item: Item): int = { return item.value; };
fun[] make(): Item = { return { value = 1 }; };
fun[] wrap(item: Item[bor]): View = { return { item = item, tag = 1 }; };
fun[] fetch(item: Item[bor]): View / int = {
    when(item.value > 0) { case(true) { report 1; } * {} };
    return { item = item, tag = 1 };
};
pro[] touch(item: Item[mut, bor]): non = { item.value = 2; };
pro[] add(bag: Bag[mut, bor], item: Item[bor]): non = { bag.items.push(item); };
";

/// Check `declarations` and a `main` that owns `a` and `b` and runs `body`.
fn check(declarations: &str, body: &str) -> Vec<TypecheckError> {
    let source = format!(
        "{PRELUDE}{declarations}\n\
         pro[] main(): int = {{\n\
             var[mut] a: Item = {{ value = 1 }};\n\
             var[mut] b: Item = {{ value = 2 }};\n\
             {body}\n\
             return 0;\n\
         }};\n"
    );
    let root = unique_temp_dir("loans");
    write_fixture_files(root.path(), &[("app/main.fol", source.as_str())]);
    typecheck_fixture_entry_with_config(root.path(), "app", ResolverConfig::default())
        .err()
        .unwrap_or_default()
}

fn assert_refused(cases: &[(&str, &str)], kind: TypecheckErrorKind, message: &str) {
    for (declarations, body) in cases {
        let errors = check(declarations, body);
        assert!(
            errors
                .iter()
                .any(|error| error.kind() == kind && error.message().contains(message)),
            "expected '{message}' for:\n{declarations}\n{body}\ngot: {errors:#?}"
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
fn values_holding_loans_of_a_local_cannot_be_returned() {
    for (result, body) in [
        ("View", "return { item = [bor]own, tag = 1 };"),
        ("View", "return { item = own, tag = 1 };"),
        ("View", "var view: View = { item = [bor]own, tag = 1 }; return view;"),
        ("View", "var full: Nested = { view = { item = [bor]own, tag = 1 } }; return full.view;"),
        ("View", "return wrap([bor]own);"),
        ("View", "return fetch([bor]own) || wrap([bor]own);"),
        ("Nested", "var view: View = wrap([bor]own); return { view = view };"),
        ("Holder[Item[bor]]", "var held: Holder[Item[bor]] = { value = [bor]own }; return held;"),
        ("Slot", "return Slot::Full([bor]own);"),
        ("Item[bor]", "return own;"),
        ("Item[bor]", "var lent: Item[bor] = [bor]own; return lent;"),
        ("opt[Item[bor]]", "var lent: opt[Item[bor]] = [bor]own; return lent;"),
        ("err[Item[bor]]", "var lent: err[Item[bor]] = [bor]own; return lent;"),
        ("arr[Item[bor], 1]", "var lent: arr[Item[bor], 1] = { [bor]own }; return lent;"),
        ("vec[Item[bor]]", "var lent: vec[Item[bor]] = { [bor]own }; return lent;"),
        ("seq[Item[bor]]", "var lent: seq[Item[bor]] = { [bor]own }; return lent;"),
        ("vec[Item[bor]]", "var[mut] lent: vec[Item[bor]] = {}; lent.push([bor]own); return lent;"),
        ("map[int, Item[bor]]", "var lent: map[int, Item[bor]] = {{1, [bor]own}}; return lent;"),
        (
            "map[int, Item[bor]]",
            "var[mut] lent: map[int, Item[bor]] = {}; lent.insert(1, [bor]own); return lent;",
        ),
        (
            "{fun(): int}",
            "var lent: Item[bor] = [bor]own; return fun()[lent[cln]]: int = { return lent.value; };",
        ),
    ] {
        let declaration =
            format!("fun[] leak(): {result} = {{ var own: Item = {{ value = 3 }}; {body} }};");
        assert_refused(
            &[(declaration.as_str(), "")],
            TypecheckErrorKind::Ownership,
            "cannot return a borrow of the owned local 'own'; the borrow would dangle",
        );
    }
}

#[test]
fn loans_picked_up_in_branches_and_loops_cannot_be_returned() {
    let branch = "fun[] leak(pick: bol, item: Item[bor]): View = {
        var own: Item = { value = 3 };
        var[mut] view: View = wrap(item);
        when(pick) { case(true) { view = wrap([bor]own); } * {} };
        return view;
    };";
    let repeat = "fun[] leak(item: Item[bor]): View = {
        var own: Item = { value = 3 };
        var[mut] view: View = wrap(item);
        var[mut] turn: int = 0;
        loop(turn < 2) { view.item = [bor]own; turn = turn + 1; };
        return view;
    };";
    assert_refused(
        &[(branch, ""), (repeat, "")],
        TypecheckErrorKind::Ownership,
        "cannot return a borrow of the owned local 'own'",
    );
}

#[test]
fn loans_cannot_leave_through_reports_parameters_or_channels() {
    assert_refused(
        &[(
            "fun[] leak(fail: bol): int / View = {
                var own: Item = { value = 3 };
                when(fail) { case(true) { report wrap([bor]own); } * {} };
                return 1;
            };",
            "",
        )],
        TypecheckErrorKind::Ownership,
        "cannot report a borrow of the owned local 'own'",
    );
    for (parameter, store) in [
        ("out: Bag[mut, bor]", "out.items.push([bor]own);"),
        ("out: Bag[mut, bor]", "add(out, [bor]own);"),
        ("out: View[mut, bor]", "out.item = [bor]own;"),
        ("out: View[mut, bor]", "out = wrap([bor]own);"),
        (
            "out: chn[tx, View]",
            "var view: View = wrap([bor]own); var sent: err[View] = view | out;",
        ),
    ] {
        let declaration = format!(
            "pro[] leak({parameter}): non = {{ var own: Item = {{ value = 3 }}; {store} }};"
        );
        assert_refused(
            &[(declaration.as_str(), "")],
            TypecheckErrorKind::Ownership,
            "cannot store a borrow of the owned local 'own' in 'out'",
        );
    }
}

#[test]
fn loans_of_temporaries_cannot_be_kept() {
    assert_refused(
        &[
            (
                "",
                "var view: View = { item = [bor]make(), tag = 1 }; var n: int = view.item.value;",
            ),
            (
                "",
                "var[mut] lent: vec[Item[bor]] = {}; lent.push([bor]make());",
            ),
        ],
        TypecheckErrorKind::Ownership,
        "cannot store a borrow of a temporary value in",
    );
    assert_refused(
        &[(
            "fun[] leak(): View = { return { item = [bor]make(), tag = 1 }; };",
            "",
        )],
        TypecheckErrorKind::Ownership,
        "cannot return a borrow of a temporary value",
    );
}

#[test]
fn loans_cannot_be_stored_in_bindings_that_outlive_the_owner() {
    assert_refused(
        &[
            ("", "var[mut] view: View = wrap([bor]a); { var c: Item = make(); view = wrap([bor]c); }; var n: int = view.item.value;"),
            ("", "var[mut] view: View = wrap([bor]a); { var c: Item = make(); view.item = [bor]c; }; var n: int = view.item.value;"),
            ("", "var[mut] view: View = wrap([bor]a); { var c: Item = make(); dfr[view[mut, bor], c[bor]] { view.item = [bor]c; }; }; var n: int = view.item.value;"),
            ("", "var[mut] lent: vec[Item[bor]] = {}; { var c: Item = make(); lent.push([bor]c); }; var n: int = lent[0].value;"),
            ("", "var[mut] bag: Bag = { items = {} }; { var c: Item = make(); add([mut, bor]bag, [bor]c); }; var n: int = .len(bag.items);"),
            ("", "var[mut] lent: vec[Item[bor]] = { [bor]a }; loop(lent[0].value < 9) { var c: Item = make(); lent[0] = [bor]c; };"),
        ],
        TypecheckErrorKind::Ownership,
        "cannot store a borrow of the owned local 'c' in",
    );
}

#[test]
fn owners_of_held_loans_cannot_be_moved_or_reassigned() {
    assert_refused(
        &[
            ("", "var view: View = wrap([bor]a); var n: int = eat([mov]a) + view.item.value;"),
            ("", "var view: View = wrap([bor]a); a = make(); var n: int = view.item.value;"),
            ("", "var view: View = wrap([bor]a); a.value = 5; var n: int = view.item.value;"),
            ("", "var view: View = wrap([bor]a); [fin]a; var n: int = view.item.value;"),
            ("", "var lent: vec[Item[bor]] = { [bor]a }; var n: int = eat([mov]a); var m: int = lent[0].value;"),
            ("", "var lent: map[int, Item[bor]] = {{1, [bor]a}}; var got: opt[Item[bor]] = lent.get(1); var n: int = eat([mov]a); var m: int = got[].value;"),
            ("", "var slot: Slot = Slot::Full([bor]a); var n: int = eat([mov]a); when(slot) { is(Slot::Full(x)) { n = x.value; } * {} };"),
            ("", "var view: View = wrap([bor]a); var item: Item[bor] = view.item; var n: int = eat([mov]a); var m: int = item.value;"),
            ("", "var[mut] bag: Bag = { items = {} }; add([mut, bor]bag, [bor]a); var n: int = eat([mov]a); var m: int = .len(bag.items);"),
            ("", "var view: View = wrap([bor]a); dfr[view[bor]] { var n: int = view.item.value; }; var m: int = eat([mov]a);"),
            ("", "var view: View = wrap([bor]a); var read: {fun(): int} = fun()[view[cln]]: int = { return view.item.value; }; var n: int = eat([mov]a); var m: int = read();"),
            ("", "var view: View = wrap([bor]a); var[mut] turn: int = 0; loop(turn < 2) { turn = turn + view.item.value; a = make(); };"),
            ("", "var writer: Writer = { item = [mut, bor]a }; var n: int = a.value; writer.item.value = 4;"),
        ],
        TypecheckErrorKind::OwnerBorrowed,
        "owner 'a' is inaccessible while borrowed",
    );
}

#[test]
fn owners_of_held_loans_cannot_be_mutably_borrowed() {
    assert_refused(
        &[(
            "",
            "var view: View = wrap([bor]a); touch([mut, bor]a); var n: int = view.item.value;",
        )],
        TypecheckErrorKind::BorrowConflict,
        "borrow conflicts with an active borrow of the same owner",
    );
    assert_refused(
        &[("", "var[mut] pool: vec[Item] = { make() }; var view: View = { item = [bor]pool[0], tag = 1 }; pool.push(make()); var n: int = view.item.value;")],
        TypecheckErrorKind::BorrowConflict,
        "receiver for 'push' conflicts with an active borrow",
    );
}

#[test]
fn held_loans_that_stay_within_their_owner_are_accepted() {
    assert_accepted(&[
        ("", "var view: View = wrap([bor]a); var n: int = a.value + view.item.value;"),
        ("", "var view: View = wrap([bor]a); var n: int = view.item.value; var m: int = eat([mov]a);"),
        ("", "var view: View = wrap([bor]a); var n: int = eat([mov]a); var m: int = view.tag;"),
        ("", "var[mut] view: View = wrap([bor]a); view = wrap([bor]b); var n: int = eat([mov]a); var m: int = view.item.value;"),
        ("", "var[mut] view: View = wrap([bor]a); view.item = [bor]b; var n: int = eat([mov]a); var m: int = view.item.value;"),
        ("", "var[mut] turn: int = 0; loop(turn < 2) { a = make(); var view: View = wrap([bor]a); turn = turn + view.item.value; };"),
        ("", "var view: View = wrap([bor]a); when(a.value > 0) { case(true) { return eat([mov]a); } * {} }; var n: int = view.item.value;"),
        ("", "var[mut] lent: vec[Item[bor]] = {}; lent.push([bor]a); lent.push([bor]b); loop(item in lent) { var n: int = item.value; };"),
        ("", "var[mut] bag: Bag = { items = {} }; add([mut, bor]bag, [bor]a); var n: int = bag.items[0].value;"),
        ("", "var writer: Writer = { item = [mut, bor]a }; writer.item.value = 4; var n: int = a.value;"),
        ("", "var view: View = wrap([bor]a); var own: Item = view.item; var n: int = eat([mov]a); var m: int = own.value;"),
        ("", "{ var c: Item = make(); var view: View = wrap([bor]c); var n: int = view.item.value; };"),
        ("fun[] pass(view: View): View = { return view; };", "var view: View = pass(wrap([bor]a)); var n: int = view.item.value;"),
        ("fun[] keep(item: Item[bor]): {fun(): int} = { return fun()[item[cln]]: int = { return item.value; }; };", "var n: int = keep([bor]a)();"),
        ("fun[] pick(left: Item[bor=L], right: Item[bor=M]): Item[bor=L] = { return left; };", "var view: View = { item = pick([bor]a, [bor]b), tag = 1 }; b.value = 3; var n: int = view.item.value;"),
        ("pro[] fill(out: Bag[mut, bor], item: Item[bor]): non = { out.items.push(item); out.items = {}; };", ""),
        ("pro[] reset(text: str[mut, bor]): non = { var next: str = \"new\"; text = next; };", ""),
        ("fun[] first(T: clone)(items: vec[T]): T = { var kept: vec[T] = [cln]items; var[bor] lent: vec[T] = kept; return [cln]lent[0]; };", ""),
    ]);
}

const HOST: &str = "\
typ Host: rec = { hook: {fun(): int}, tag: int };
pro[] look(host: Host[mut, bor], item: Item[bor]): non = { host.tag = item.value; };
pro[] look_on(host: Host[mut, bor], item: Item[bor]): non = { look(host, item); };
pro[] keep(host: Host[mut, bor], item: Item[bor]): non = {
    host.hook = fun()[item[cln]]: int = { return item.value; };
};
pro[] keep_on(item: Item[bor], host: Host[mut, bor], more: int): non = {
    when(more > 0) { case(true) { keep_again(host, item, more - 1); } * { keep(host, item); } };
};
pro[] keep_again(host: Host[mut, bor], item: Item[bor], more: int): non = {
    keep_on(item, host, more);
};
pro[] keep_view(host: Host[mut, bor], view: View[bor]): non = {
    var item: Item[bor] = view.item;
    host.hook = fun()[item[cln]]: int = { return item.value; };
};
pro[] count(host: Host[mut, bor], item: Item[bor]): int = { return item.value; };
pro[] keep_inside(host: Host[mut, bor], item: Item[bor]): non = {
    dfr[host[mut, bor], item[bor]] { keep(host, item); };
};
";

#[test]
fn arguments_that_a_routine_only_reads_are_not_kept() {
    for call in [
        "look(host, [bor]own);",
        "look_on(host, [bor]own);",
        "look(item = [bor]own, host = host);",
        "look(host, [bor]own); look(host, [bor]own);",
    ] {
        let declarations = format!(
            "{HOST}pro[] ask(host: Host[mut, bor]): non = {{ var own: Item = {{ value = 3 }}; {call} }};"
        );
        assert_accepted(&[(declarations.as_str(), "")]);
    }
}

#[test]
fn arguments_that_a_routine_keeps_in_a_closure_are_followed() {
    for call in [
        "keep(host, [bor]own);",
        "keep(item = [bor]own, host = host);",
        "keep_on([bor]own, host, 2);",
        "keep_again(host, [bor]own, 2);",
        "keep_inside(host, [bor]own);",
        "var view: View = wrap([bor]own); keep_view(host, [bor]view);",
        "var step: {pro(host: Host[mut, bor], item: Item[bor]): int} = count; var n: int = step(host, [bor]own);",
    ] {
        let declarations = format!(
            "{HOST}pro[] ask(host: Host[mut, bor]): non = {{ var own: Item = {{ value = 3 }}; {call} }};"
        );
        assert_refused(
            &[(declarations.as_str(), "")],
            TypecheckErrorKind::Ownership,
            "in 'host'; the borrow would dangle",
        );
    }
}

#[test]
fn routine_values_cannot_be_set_members_or_map_keys() {
    assert_refused(
        &[
            ("", "var bad: set[{fun (): int}] = {};"),
            ("", "var bad: map[{fun (): int}, int] = {};"),
            (
                "typ Step: rec = { run: {fun (): int} };",
                "var bad: set[Step] = {};",
            ),
        ],
        TypecheckErrorKind::InvalidInput,
        "or a routine type, which have no ordering",
    );
}
