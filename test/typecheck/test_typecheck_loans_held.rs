use super::*;

const PRELUDE: &str = "\
typ Item: rec = { name: str, value: int };
typ View: rec = { item: Item[bor], tag: int };
typ Bag: rec = { items: vec[Item[bor]] };
typ Pool: rec = { rows: vec[Item], count: int };
typ Writer: rec = { item: Item[mut, bor] };
typ Carrier: rec = { bag: Bag[mut, bor], spare: vec[int] };
typ ViewCarrier: rec = { view: View[mut, bor] };
typ PoolCarrier: rec = { pool: Pool[mut, bor] };
fun[] make(): Item = { return { name = \"item\", value = 1 }; };
fun[] wrap(item: Item[bor]): View = { return { item = item, tag = 1 }; };
pro[] touch(item: Item[mut, bor]): non = { item.value = 2; };
pro[] add(bag: Bag[mut, bor], item: Item[bor]): non = { bag.items.push(item); };
pro (Bag[mut, bor])put(item: Item[bor]): non = { self.items.push(item); return; };
pro[] fill(carrier: Carrier, item: Item[bor]): non = {
    var[mut] own: Carrier = [mov]carrier;
    own.bag.items.push(item);
};
";

/// Check `declarations` and a `main` that owns `a`, `b` and `bag`.
fn check(declarations: &str, body: &str) -> Vec<TypecheckError> {
    let source = format!(
        "{PRELUDE}{declarations}\n\
         pro[] main(): int = {{\n\
             var[mut] a: Item = make();\n\
             var[mut] b: Item = make();\n\
             var[mut] bag: Bag = {{ items = {{}} }};\n\
             {body}\n\
             return 0;\n\
         }};\n"
    );
    let root = unique_temp_dir("loans_held");
    write_fixture_files(root.path(), &[("app/main.fol", source.as_str())]);
    typecheck_fixture_entry_with_config(root.path(), "app", ResolverConfig::default())
        .err()
        .unwrap_or_default()
}

/// Every program has to be refused with this error and no other one.
fn assert_refused(cases: &[(&str, &str)], kind: TypecheckErrorKind, message: &str) {
    for (declarations, body) in cases {
        let errors = check(declarations, body);
        assert!(
            matches!(errors.as_slice(), [error]
                if error.kind() == kind && error.message().contains(message)),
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
fn stores_through_a_held_mutable_borrow_reach_its_owner() {
    assert_refused(
        &[
            ("", "{ var own: Item = make(); var[mut] c: Carrier = { bag = [mut, bor]bag, spare = {} }; c.bag.items.push([bor]own); }; var n: int = .len(bag.items);"),
            ("", "{ var own: Item = make(); fill({ bag = [mut, bor]bag, spare = {} }, [bor]own); }; var n: int = .len(bag.items);"),
            ("", "{ var own: Item = make(); var c: Carrier = { bag = [mut, bor]bag, spare = {} }; add([mut, bor]c.bag, [bor]own); }; var n: int = .len(bag.items);"),
            ("", "{ var own: Item = make(); var[mut] list: vec[Bag[mut, bor]] = { [mut, bor]bag }; list[0].items.push([bor]own); }; var n: int = .len(bag.items);"),
            ("pro (Carrier)give(item: Item[bor]): non = { var[mut] c: Carrier = self; c.bag.items.push(item); return; };",
             "{ var own: Item = make(); var c: Carrier = { bag = [mut, bor]bag, spare = {} }; c.give([bor]own); }; var n: int = .len(bag.items);"),
        ],
        TypecheckErrorKind::Ownership,
        "cannot store a borrow of the owned local 'own' in 'bag'",
    );
    assert_refused(
        &[("", "var[mut] view: View = wrap([bor]a); { var own: Item = make(); var[mut] c: ViewCarrier = { view = [mut, bor]view }; c.view.item = [bor]own; }; var n: int = view.item.value;")],
        TypecheckErrorKind::Ownership,
        "cannot store a borrow of the owned local 'own' in 'view'",
    );
}

#[test]
fn parameters_that_carry_a_mutable_borrow_outlive_the_routine() {
    assert_refused(
        &[
            ("pro[] leak(c: Carrier): non = { var own: Item = make(); var[mut] d: Carrier = [mov]c; d.bag.items.push([bor]own); };", ""),
            ("pro[] leak(c: Carrier): non = { var own: Item = make(); fill([mov]c, [bor]own); };", ""),
        ],
        TypecheckErrorKind::Ownership,
        "cannot store a borrow of the owned local 'own' in 'c'",
    );
    assert_refused(
        &[("pro pass(L: lif)(bag: Bag[mut, bor=L]): Bag[mut, bor=L] = { return bag; };
            pro[] leak(out: Bag[mut, bor]): non = { var own: Item = make(); pass(out).put([bor]own); };", "")],
        TypecheckErrorKind::Ownership,
        "cannot store a borrow of the owned local 'own' in 'out'",
    );
}

#[test]
fn a_copied_mutable_borrow_excludes_the_original() {
    assert_refused(
        &[("", "var w: Writer = { item = [mut, bor]a }; var z: Writer = w; w.item.value = 2; z.item.value = 3;")],
        TypecheckErrorKind::OwnerBorrowed,
        "owner 'w' is inaccessible while borrowed; 'z' holds a copy of the mutable borrow in it",
    );
    assert_refused(
        &[("", "var[mut] pool: Pool = { rows = { make() }, count = 1 }; var[mut] w: PoolCarrier = { pool = [mut, bor]pool }; var[mut] z: PoolCarrier = w; var row: Item[bor] = [bor]w.pool.rows[0]; z.pool.rows = {}; var n: int = row.value;")],
        TypecheckErrorKind::BorrowConflict,
        "'z' holds a copy of the mutable borrow in it",
    );
    assert_refused(
        &[(
            "pro[] both(x: Writer, y: Writer): non = { return; };",
            "var w: Writer = { item = [mut, bor]a }; both(w, w);",
        )],
        TypecheckErrorKind::BorrowConflict,
        "this statement takes the mutable borrow in 'w' twice",
    );
    assert_accepted(&[
        ("", "var w: Writer = { item = [mut, bor]a }; var z: Writer = w; z.item.value = 3; w.item.value = 2;"),
        ("", "var c: Carrier = { bag = [mut, bor]bag, spare = {} }; fill(c, [bor]a); fill(c, [bor]b); var n: int = .len(c.bag.items);"),
        ("", "var c: Carrier = { bag = [mut, bor]bag, spare = {} }; fill(c, [bor]a); var n: int = .len(bag.items);"),
        ("typ Two: rec = { left: Item, right: Item };", "var[mut] two: Two = { left = make(), right = make() }; var x: Writer = { item = [mut, bor]two.left }; var y: Writer = { item = [mut, bor]two.right }; x.item.value = 5; y.item.value = 6;"),
    ]);
}

#[test]
fn a_held_read_only_borrow_cannot_be_written_through() {
    assert_refused(
        &[
            (
                "",
                "var[mut] view: View = wrap([bor]a); view.item.value = 5;",
            ),
            (
                "",
                "var[mut] list: vec[Item[bor]] = { [bor]a }; list[0].value = 5;",
            ),
            (
                "",
                "var[mut] view: View = wrap([bor]a); touch([mut, bor]view.item);",
            ),
            (
                "",
                "var[mut] list: vec[Item[bor]] = { [bor]a }; touch([mut, bor]list[0]);",
            ),
            (
                "",
                "var[mut] lent: opt[Item[bor]] = [bor]a; touch([mut, bor]lent[]);",
            ),
            (
                "typ Shelf: rec = { bag: Bag[bor] };",
                "var[mut] shelf: Shelf = { bag = [bor]bag }; shelf.bag.items.push([bor]a);",
            ),
        ],
        TypecheckErrorKind::BorrowMutability,
        "through the read-only borrow",
    );
    assert_refused(
        &[
            ("", "var view: View = wrap([bor]a); var[mut, bor] item: Item = view.item; item.value = 5;"),
            ("pro[] sneak(c: Carrier[bor], item: Item[bor]): non = { var[mut] d: Carrier = c; d.bag.items.push(item); };", ""),
            ("", "var c: Carrier = { bag = [mut, bor]bag, spare = {} }; var seen: Carrier[bor] = [bor]c; var[mut, bor] d: Bag = seen.bag; d.items = {};"),
            ("", "var c: Carrier = { bag = [mut, bor]bag, spare = {} }; var f: {pro(item: Item[bor]): int} = pro(item: Item[bor])[c[bor]]: int = { var[mut] d: Carrier = c; d.bag.items.push(item); return 0; }; var n: int = f([bor]a);"),
        ],
        TypecheckErrorKind::BorrowMutability,
        "out of the read-only borrow",
    );
    assert_accepted(&[
        ("", "var[mut] view: View = wrap([bor]a); view.item = [bor]b; view.tag = view.item.value;"),
        ("", "var c: Carrier = { bag = [mut, bor]bag, spare = {} }; var seen: Carrier[bor] = [bor]c; var n: int = .len(seen.bag.items);"),
    ]);
}

#[test]
fn routine_values_cannot_capture_a_mutable_borrow_by_value() {
    assert_refused(
        &[("", "var c: Carrier = { bag = [mut, bor]bag, spare = {} }; var f: {pro(item: Item[bor]): int} = pro(item: Item[bor])[c[mov]]: int = { var[mut] d: Carrier = c; d.bag.items.push(item); return 0; }; var n: int = f([bor]a);")],
        TypecheckErrorKind::Ownership,
        "a routine value cannot capture 'c', which holds a mutable borrow",
    );
}

#[test]
fn a_mutable_borrow_that_a_binding_shares_rests_meanwhile() {
    assert_refused(
        &[
            ("", "var[mut, bor] x: Item = a; var[mut] w: Writer = { item = x }; var name: str[bor] = [bor]x.name; w.item.name = \"new\"; var n: str = [cln]name;"),
            ("", "var[mut, bor] x: Item = a; var[mut] list: vec[Item[mut, bor]] = {}; list.push(x); var name: str[bor] = [bor]x.name; list[0].name = \"new\"; var n: str = [cln]name;"),
            ("", "var[mut] pool: Pool = { rows = { make() }, count = 1 }; var[mut, bor] x: Pool = pool; var clear: {pro(): int} = pro()[x[cln]]: int = { var[mut, bor] y: Pool = x; y.rows = {}; return 1; }; var row: Item[bor] = [bor]x.rows[0]; var n: int = clear(); n = row.value;"),
        ],
        TypecheckErrorKind::BorrowConflict,
        "holds a copy of the mutable borrow in it and is used later",
    );
    assert_accepted(&[("", "var[mut, bor] x: Item = a; var[mut] w: Writer = { item = x }; w.item.value = 8; var n: int = x.value;")]);
}

#[test]
fn deferred_blocks_run_on_every_way_out() {
    assert_refused(
        &[("", "var[mut] view: View = wrap([bor]a); loop(true) { var own: Item = make(); dfr[view[mut, bor], own[bor]] { view.item = [bor]own; }; break; }; var n: int = view.item.value;")],
        TypecheckErrorKind::Ownership,
        "cannot store a borrow of the owned local 'own' in 'view'",
    );
    assert_refused(
        &[("pro[] take(pool: Pool[mut, bor]): Item[bor] = { dfr[pool[mut, bor]] { pool.rows = {}; }; return [bor]pool.rows[0]; };", "")],
        TypecheckErrorKind::OwnerBorrowed,
        "the value that leaves the routine still holds a borrow of it",
    );
    assert_accepted(&[
        ("pro[] take(pool: Pool[mut, bor]): Item[bor] = { dfr[pool[mut, bor]] { pool.count = pool.count + 1; }; return [bor]pool.rows[0]; };", ""),
        ("", "var[mut] view: View = wrap([bor]a); { var own: Item = make(); dfr[view[mut, bor], a[bor]] { view.item = [bor]a; }; view.item = [bor]own; }; var n: int = view.item.value;"),
    ]);
}

#[test]
fn channels_and_mutexes_are_followed_through_routines() {
    assert_refused(
        &[
            ("pro[] send(out: chn[tx, View], item: Item[bor]): non = { var sent: err[View] = wrap(item) | out; };",
             "var line: chn[View]; { var own: Item = make(); send(line[tx], [bor]own); }; var got: opt[View] = line[rx];"),
            ("", "var line: chn[View]; { var own: Item = make(); var out: chn[tx, View] = line[tx]; var also: chn[tx, View] = out; var sent: err[View] = wrap([bor]own) | also; }; var got: opt[View] = line[rx];"),
        ],
        TypecheckErrorKind::Ownership,
        "cannot store a borrow of the owned local 'own' in 'line'",
    );
    assert_refused(
        &[
            ("pro[] leak(state: mux[View]): non = { var own: Item = make(); var[mut, bor] guard: View = ([bor]state).lock(); guard.item = [bor]own; };", ""),
            ("pro[] place(state: mux[View], item: Item[bor]): non = { state.lock(); state.item = item; state.unlock(); };
              pro[] leak(state: mux[View]): non = { var own: Item = make(); place(state, [bor]own); };", ""),
        ],
        TypecheckErrorKind::Ownership,
        "cannot store a borrow of the owned local 'own' in 'state'",
    );
}

#[test]
fn generic_routines_do_not_lend_locals_to_a_carried_borrow() {
    let sink = "std sink: pro = { pro take(item: Item[bor]): non; };
        typ Keep()(sink): rec = { bag: Bag[mut, bor] };
        pro (Keep)take(item: Item[bor]): non = { var[mut] c: Keep = self; c.bag.items.push(item); return; };
        typ Eye()(sink): rec = { count: int };
        pro (Eye)take(item: Item[bor]): non = { return; };
        pro[] use_it(T: sink)(target: T): non = { var own: Item = make(); target.take([bor]own); };
        pro[] use_on(T: sink)(target: T): non = { use_it(target); };";
    for call in ["use_it(keep);", "use_on(keep);"] {
        let body = format!("var keep: Keep = {{ bag = [mut, bor]bag }}; {call}");
        assert_refused(
            &[(sink, body.as_str())],
            TypecheckErrorKind::Ownership,
            "the generic routine lends values of its own to it",
        );
    }
    assert_accepted(&[(
        sink,
        "var eye: Eye = { count = 0 }; use_it(eye); use_on(eye);",
    )]);
}

#[test]
fn a_borrow_copied_out_of_a_parameter_does_not_lend_the_parameter() {
    assert_accepted(&[
        ("pro[] retag(view: View[mut, bor]): non = { var item: Item[bor] = view.item; view.tag = item.value; view.item = item; };", ""),
        ("pro[] swap(x: View[mut, bor], y: View[mut, bor]): non = { var item: Item[bor] = x.item; x.item = y.item; y.item = item; };", ""),
    ]);
    assert_refused(
        &[("typ Self_ref: rec = { own: Item, lent: opt[Item[bor]] };
            pro[] renew(it: Self_ref[mut, bor]): non = { it.own = make(); };",
           "var[mut] it: Self_ref = { own = make(), lent = nil }; it.lent = [bor]it.own; renew([mut, bor]it);")],
        TypecheckErrorKind::BorrowConflict,
        "one part of 'it' holds a borrow of another part",
    );
}

#[test]
fn a_borrow_read_out_of_a_holder_only_lends_what_is_behind_it() {
    assert_accepted(&[
        ("fun[] inner(view: View): Item[bor] = { return view.item; };", "var[mut] item: Item[bor] = [bor]b; { var view: View = wrap([bor]a); item = inner(view); }; var n: int = item.value;"),
        ("typ Walk: rec = { pool: Pool[bor], pos: int };
          pro (Walk[mut, bor])step(): Item[bor] = { self.pos = self.pos + 1; return [bor]self.pool.rows[self.pos - 1]; };",
         "var pool: Pool = { rows = { make(), make() }, count = 2 }; var[mut] walk: Walk = { pool = [bor]pool, pos = 0 }; var x: Item[bor] = walk.step(); var y: Item[bor] = walk.step(); var n: int = x.value + y.value;"),
        ("pro[] shift(from: Bag[mut, bor], into: Bag[mut, bor]): non = { loop(item in from.items) { into.items.push(item); }; from.items = {}; };",
         "var[mut] more: Bag = { items = { [bor]a } }; shift([mut, bor]more, [mut, bor]bag); var n: int = .len(more.items) + bag.items[0].value;"),
    ]);
    assert_refused(
        &[("fun[] inner(): Item[bor] = { var own: Item = make(); var view: View = wrap([bor]own); return view.item; };", "")],
        TypecheckErrorKind::Ownership,
        "cannot return a borrow of the owned local 'own'",
    );
}

#[test]
fn errors_name_the_holder_and_point_at_the_borrow_and_its_use() {
    let errors = check(
        "",
        "var view: View = wrap([bor]a); a = make(); var n: int = view.item.value;",
    );
    let [error] = errors.as_slice() else {
        panic!("expected one error, got {errors:#?}");
    };
    assert_eq!(
        error.message(),
        "owner 'a' is inaccessible while borrowed; 'view' holds a borrow of it and is used later; finish with 'view' first, or let it hold a copy"
    );
    let labels: Vec<_> = error
        .to_diagnostic()
        .labels
        .iter()
        .filter_map(|label| label.message.clone())
        .collect();
    assert_eq!(labels, ["borrow created here", "'view' is still used here"]);
}
