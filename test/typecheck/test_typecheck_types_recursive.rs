//! Types that hold more of themselves.

use super::typecheck_types_programs::{assert_prints, assert_refused, build_and_run_with};

#[test]
fn a_record_holds_itself_in_every_container() {
    assert_prints(
        "typ Tree: rec = {
            value: int,
            below: vec[Tree],
            named: map[str, Tree],
            maybe: opt[seq[Tree]],
            pairs: vec[arr[Tree, 2]],
        };",
        "var leaf: Tree = { value = 1, below = {}, named = {}, maybe = nil, pairs = {} };
         var[mut] top: Tree = {
             value = 2,
             below = { [cln]leaf },
             named = { { \"a\", [cln]leaf } },
             maybe = nil,
             pairs = {},
         };
         top.below.push([cln]top);
         .echo(.len(top.below));
         .echo(top.below[1].named[\"a\"].value);
         .echo(top.below[1].below[0]);",
        &[
            "2",
            "1",
            "Tree { value: 1, below: vec[], named: map{}, maybe: nil, pairs: vec[] }",
        ],
    );
}

#[test]
fn an_entry_holds_itself_in_containers() {
    assert_prints(
        "typ Json: ent = {
            con Null;
            con Num: int;
            con Arr: vec[Json];
            con Obj: map[str, Json];
        };
        fun total(j: Json): int = {
            var[mut] sum: int = 0;
            when (j) {
                is (Json::Num(n)) { sum = n; }
                is (Json::Arr(items)) { for (item in items) { sum = sum + total(item); }; }
                is (Json::Obj(fields)) {
                    for (item in fields.values()) { sum = sum + total(item); };
                }
                * { }
            };
            return sum;
        };",
        "var list: Json = Json::Arr({ Json::Num(1), Json::Null, Json::Num(5) });
         var whole: Json = Json::Obj({ { \"b\", [cln]list }, { \"a\", Json::Num(4) } });
         .echo(whole);
         .echo(whole == [cln]whole);
         .echo(whole == list);
         .echo(total([cln]whole));",
        &[
            "Json.Obj { payload: map{a: Json.Num { payload: 4 }, b: Json.Arr { payload: vec[Json.Num { payload: 1 }, Json.Null, Json.Num { payload: 5 }] }} }",
            "true",
            "false",
            "10",
        ],
    );
}

#[test]
fn a_type_with_an_order_is_its_own_key_and_member() {
    assert_prints(
        "typ Part: rec = { id: int, within: set[Part], costs: map[Part, int] };",
        "var a: Part = { id = 1, within = {}, costs = {} };
         var b: Part = { id = 2, within = { [cln]a }, costs = { { [cln]a, 9 } } };
         .echo(b.costs[a]);
         .echo(b);",
        &[
            "9",
            "Part { id: 2, within: set{Part { id: 1, within: set{}, costs: map{} }}, costs: map{Part { id: 1, within: set{}, costs: map{} }: 9} }",
        ],
    );
}

#[test]
fn types_hold_each_other_in_any_order_and_over_files() {
    let files = [("b.fol", "typ[exp] B: rec = { cs: map[int, C], n: int };\n")];
    let printed = build_and_run_with(
        &files,
        "typ C: ent = { con None; con Many: As };
         typ A: rec = { b: opt[vec[B]] };
         ali As: vec[A];",
        "var b: B = { cs = { { 1, C::Many({ { b = nil } }) } }, n = 3 };
         var a: A = { b = { [mov]b } };
         .echo(a);",
    )
    .expect("the program should be accepted");
    assert_eq!(
        printed,
        ["A { b: some(vec[B { cs: map{1: C.Many { payload: vec[A { b: nil }] }}, n: 3 }]) }"]
    );
}

#[test]
fn a_generic_type_holds_itself_in_containers() {
    assert_prints(
        "typ Tree(T): rec = { value: T, below: vec[Tree[T]] };
         typ Bag(T: ord): rec = { seen: set[T], bags: vec[Bag[T]] };
         fun deep(T: clone)(tree: Tree[T]): int = {
             var[mut] most: int = 0;
             for (one in tree.below) {
                 var here: int = deep(one);
                 if (here > most) { most = here; };
             };
             return most + 1;
         };",
        "var leaf: Tree[str] = { value = \"x\", below = {} };
         var top: Tree[str] = { value = \"y\", below = { { value = \"z\", below = { [mov]leaf } } } };
         .echo(deep([cln]top));
         .echo(top.below[0].below[0].value);
         var bag: Bag[int] = { seen = { 4 }, bags = { { seen = {}, bags = {} } } };
         .echo(bag);",
        &[
            "3",
            "x",
            "Bag { seen: set{4}, bags: vec[Bag { seen: set{}, bags: vec[] }] }",
        ],
    );
}

#[test]
fn each_part_of_a_tree_is_finalized_once() {
    assert_prints(
        "typ Tree()(fin): rec = { id: int, below: vec[Tree] };
         pro (Tree)finalize(): non = { .echo(self.id); return; };",
        "{
             var tree: Tree = { id = 1, below = {
                 { id = 2, below = { { id = 3, below = {} } } },
                 { id = 4, below = {} },
             } };
             .echo(0);
         };
         .echo(9);",
        &["0", "1", "2", "3", "4", "9"],
    );
}

#[test]
fn a_cycle_without_a_container_is_refused_by_name() {
    assert_refused(
        "typ One: rec = { a: Two };
         typ Two: rec = { b: opt[arr[One, 2]] };",
        "",
        "recursive value type 'One' has no finite runtime shape, because 'One.a' holds 'Two' and 'Two.b' holds 'One'; hold the next 'One' in a container such as 'vec[One]', or guard the recursive edge with owned heap indirection such as 'opt @One'",
    );
    for shape in ["Me", "opt[Me]", "arr[Me, 3]"] {
        assert_refused(
            &format!("typ Me: rec = {{ x: {shape} }};"),
            "",
            "recursive value type 'Me' has no finite runtime shape",
        );
    }
}

#[test]
fn a_generic_cycle_and_endless_instances_are_refused() {
    assert_refused(
        "typ Tree(T): rec = { value: T, kids: arr[Tree[T], 2] };",
        "",
        "recursive value type 'Tree' has no finite runtime shape",
    );
    assert_refused(
        "typ Grow(T): rec = { value: T, next: vec[Grow[vec[T]]] };",
        "",
        "generic type 'Grow' needs an endless number of instances",
    );
}

#[test]
fn an_entry_without_a_base_and_a_bad_order_are_refused() {
    assert_refused(
        "typ Loop: ent = { con Again: arr[Loop, 1]; };",
        "",
        "'Loop'",
    );
    assert_refused(
        "typ Node: rec = { weight: flt, near: set[Node] };",
        "",
        "a set member must be orderable",
    );
    assert_refused(
        "typ Node(T): rec = { v: T, near: map[Node[T], int] };",
        "",
        "the generic parameter 'T' promises no ordering; declare it as '(T: ord)'",
    );
}
