//! Real `lean4export` output checked offline.
//!
//! `corpus/lean/fixture.ndjson` (NDJSON, format 3.1.0) and
//! `corpus/lean/fixture.export` (line format 2.0.0) are what `lean4export`
//! writes, unedited, for Lean 4.29.1's `Init` and `corpus/lean/FolFixture.lean`:
//!
//! ```text
//! lean -o FolFixture.olean FolFixture.lean
//! lean4export FolFixture -- String.ofList Char.ofNat Nat.gcd Nat.land Nat.lor \
//!   Nat.xor Nat.log2 Nat.shiftLeft Nat.shiftRight Nat.pow Quot.sound \
//!   Nat.add_comm Nat.mod_lt FolFixture.even_two FolFixture.Rose.label \
//!   FolFixture.swap_swap FolFixture.gcd_val FolFixture.div_val \
//!   FolFixture.mod_val FolFixture.land_val FolFixture.xor_val \
//!   FolFixture.shift_val FolFixture.str_val FolFixture.quot_val
//! ```
//!
//! with `lean4export` at `caccfbe` (NDJSON) and `9847384` (2.0.0), both
//! built against Lean 4.29.1. Both files hold the same 441 declarations of
//! Lean's own prelude and library (the four `quot` records are one), with
//! its real `Nat.div`, `Nat.mod`, `Nat.gcd`, `Nat.bitwise`, `String`, and
//! `Char`.

mod common;

use common::{read_corpus, term, with_big_stack};
use fol_kernel::{
    check_export, ConstantKind, Declaration, ExportItem, ExportReader, ExprId, GeneratedKind,
    Kernel, KernelError, Limits, Nat, Store,
};

const FORMATS: [&str; 2] = ["lean/fixture.ndjson", "lean/fixture.export"];

fn limits() -> Limits {
    Limits {
        fuel: 20_000_000,
        max_depth: 4_000,
        ..Limits::default()
    }
}

fn load(file: &str) -> Kernel {
    let text = read_corpus(file);
    let (kernel, result) = check_export(&text, limits());
    if let Err(r) = result {
        panic!("{file} rejected: {r}");
    }
    kernel
}

fn has(k: &Kernel, name: &str) -> bool {
    k.env
        .names()
        .iter()
        .any(|&n| k.store.render_name(n) == name)
}

#[test]
fn real_lean_export_is_accepted_in_both_formats() {
    with_big_stack(|| {
        let mut names = Vec::new();
        for file in FORMATS {
            let text = read_corpus(file);
            let (k, result) = check_export(&text, limits());
            let report = result.unwrap_or_else(|r| panic!("{file} rejected: {r}"));
            assert_eq!(report.declarations, 441, "{file}: {report:?}");
            assert!(report.generated >= 130, "{file}: {report:?}");
            for name in [
                "Nat.div.go",
                "Nat.gcd._unary",
                "Nat.bitwise",
                "String.ofList",
                "Quot.lift",
                "FolFixture.Even.rec",
                "FolFixture.Odd.rec",
                "FolFixture.Rose.rec_1",
                "FolFixture.swap_swap",
                "FolFixture.gcd_val",
                "FolFixture.div_val",
                "FolFixture.mod_val",
                "FolFixture.land_val",
                "FolFixture.shift_val",
                "FolFixture.str_val",
                "FolFixture.quot_val",
            ] {
                assert!(has(&k, name), "{file}: {name} missing");
            }
            let even = k.store.clone().name("FolFixture.Even.rec");
            match k.env.find(even).map(|c| &c.kind) {
                Some(ConstantKind::Recursor(r)) => {
                    assert_eq!((r.num_motives, r.num_minors), (2, 3))
                }
                other => panic!("{file}: Even.rec is {other:?}"),
            }
            let mut set: Vec<String> = k
                .env
                .names()
                .iter()
                .map(|&n| k.store.render_name(n))
                .collect();
            set.sort();
            names.push(set);
        }
        assert_eq!(
            names[0], names[1],
            "both formats declare the same constants"
        );
    });
}

#[test]
fn lean_core_definitions_are_validated_as_primitives() {
    with_big_stack(|| {
        let k = load(FORMATS[0]);
        let p = k.env.primitives();
        assert!(p.nat && p.bool_ && p.list && p.char_of_nat && p.string_of_list && p.nat_bitwise);
        assert!(
            !p.string,
            "Lean's String is not `String.mk : List Char → String`"
        );
        let mut store = k.store.clone();
        for op in [
            "Nat.add",
            "Nat.sub",
            "Nat.mul",
            "Nat.pow",
            "Nat.pred",
            "Nat.beq",
            "Nat.ble",
            "Nat.div",
            "Nat.mod",
            "Nat.gcd",
            "Nat.land",
            "Nat.lor",
            "Nat.xor",
            "Nat.shiftLeft",
            "Nat.shiftRight",
            "Nat.log2",
        ] {
            let n = store.name(op);
            assert!(p.nat_ops.contains(&n), "{op} is not accelerated");
        }
    });
}

fn op_term(store: &mut Store, op: &str, args: &[u64]) -> ExprId {
    let n = store.name(op);
    let c = store.mk_const(n, &[]);
    let args: Vec<ExprId> = args
        .iter()
        .map(|&a| store.mk_nat_lit(Nat::from_u64(a)))
        .collect();
    store.mk_apps(c, &args)
}

fn reference(op: &str, x: u64, y: u64) -> u64 {
    match op {
        "Nat.div" => x.checked_div(y).unwrap_or(0),
        "Nat.mod" => x.checked_rem(y).unwrap_or(x),
        "Nat.gcd" => {
            let (mut a, mut b) = (x, y);
            while a != 0 {
                (a, b) = (b % a, a);
            }
            b
        }
        "Nat.land" => x & y,
        "Nat.lor" => x | y,
        "Nat.xor" => x ^ y,
        "Nat.shiftLeft" => x << y,
        "Nat.shiftRight" => x >> y,
        "Nat.pow" => x.pow(y as u32),
        "Nat.sub" => x.saturating_sub(y),
        "Nat.log2" => {
            if x == 0 {
                0
            } else {
                63 - u64::from(x.leading_zeros())
            }
        }
        other => panic!("{other}"),
    }
}

/// Acceleration on literals agrees with unfolding Lean's own definitions.
#[test]
fn acceleration_agrees_with_lean_definitions() {
    with_big_stack(|| {
        let mut k = load(FORMATS[0]);
        let ops = [
            ("Nat.div", 11),
            ("Nat.mod", 11),
            ("Nat.gcd", 11),
            ("Nat.land", 11),
            ("Nat.lor", 11),
            ("Nat.xor", 11),
            ("Nat.shiftRight", 6),
            ("Nat.shiftLeft", 3),
            ("Nat.pow", 3),
            ("Nat.sub", 11),
            ("Nat.log2", 40),
        ];
        for (op, bound) in ops {
            let unary = op == "Nat.log2";
            for x in 0..=bound {
                for y in 0..=if unary { 0 } else { bound } {
                    let args: &[u64] = if unary { &[x] } else { &[x, y] };
                    let e = op_term(&mut k.store, op, args);
                    let expected = reference(op, x, y);
                    let lit = k.store.mk_nat_lit(Nat::from_u64(expected));
                    let mut tc = k.checker();
                    assert_eq!(tc.whnf(e).expect("whnf"), lit, "{op} {args:?} accelerated");
                    let mut tc = k.checker();
                    tc.set_nat_acceleration(false);
                    let unfolded = tc.is_def_eq(e, lit).expect("defeq");
                    assert!(unfolded, "{op} {args:?} by unfolding is not {expected}");
                }
            }
        }
    });
}

#[test]
fn string_literals_expand_through_string_of_list() {
    with_big_stack(|| {
        let mut k = load(FORMATS[0]);
        let ab = k.store.mk_str_lit("ab");
        let ba = k.store.mk_str_lit("ba");
        let expanded = term(
            &mut k.store,
            "(String.ofList (List.cons.{0} Char (Char.ofNat 97) \
             (List.cons.{0} Char (Char.ofNat 98) (List.nil.{0} Char))))",
        );
        let string = term(&mut k.store, "String");
        let mut tc = k.checker();
        assert_eq!(tc.check(ab).expect("typed"), string);
        assert!(tc.is_def_eq(ab, expanded).expect("defeq"));
        assert!(!tc.is_def_eq(ba, expanded).expect("defeq"));
    });
}

/// Reads `file` into a store and its items, without checking them.
fn items(file: &str) -> (Kernel, Vec<(usize, ExportItem)>) {
    let text = read_corpus(file);
    let mut k = Kernel::with_limits(limits());
    let mut reader = ExportReader::new(&text);
    let mut out = Vec::new();
    while let Some(item) = reader.next_item(&mut k.store) {
        out.push(item.expect("reads"));
    }
    (k, out)
}

/// Checks `items` in order; the first rejection's constant name and rule.
fn first_rejection(
    k: &mut Kernel,
    items: &[(usize, ExportItem)],
) -> Option<(String, &'static str)> {
    for (_, item) in items {
        let (name, r) = match item {
            ExportItem::Declaration(d) => (d.name(), k.add(d)),
            ExportItem::Generated(g) => (Some(g.name), k.check_generated(g)),
            ExportItem::InductiveBlock {
                declaration,
                claims,
            } => match k.check_inductive_export(declaration, claims) {
                Ok(()) => continue,
                Err((name, error)) => (name, Err(error)),
            },
            ExportItem::UnavailableDefinition { name, safety } => (
                Some(*name),
                Err(KernelError::UnavailableDefinition {
                    name: k.store.render_name(*name),
                    safety: safety.as_str(),
                }),
            ),
        };
        if let Err(e) = r {
            let name = name.map(|n| k.store.render_name(n)).unwrap_or_default();
            return Some((name, e.rule()));
        }
    }
    None
}

fn decl_index(k: &Kernel, items: &[(usize, ExportItem)], name: &str) -> usize {
    items
        .iter()
        .position(|(_, i)| match i {
            ExportItem::Declaration(d) => d.name().is_some_and(|n| k.store.render_name(n) == name),
            _ => false,
        })
        .unwrap_or_else(|| panic!("{name} not declared"))
}

fn value_of(k: &Kernel, items: &[(usize, ExportItem)], name: &str) -> ExprId {
    match &items[decl_index(k, items, name)].1 {
        ExportItem::Declaration(Declaration::Definition { value, .. }) => *value,
        other => panic!("{name} is {other:?}"),
    }
}

fn with_value(items: &mut [(usize, ExportItem)], at: usize, new: ExprId) {
    if let ExportItem::Declaration(Declaration::Definition { value, .. }) = &mut items[at].1 {
        *value = new;
    }
}

type Edit = Box<dyn Fn(&mut Kernel, &mut Vec<(usize, ExportItem)>)>;

/// A wrong definition behind an accelerated operation is rejected, also
/// when only a helper it unfolds to is wrong.
#[test]
fn wrong_lean_definitions_are_rejected() {
    with_big_stack(|| {
        let cases: Vec<(&str, Edit, &str)> = vec![
            (
                "Nat.div.go computes the remainder",
                Box::new(|k, it| {
                    let rem = value_of(k, it, "Nat.modCore.go");
                    let at = decl_index(k, it, "Nat.div.go");
                    with_value(it, at, rem);
                }),
                "Nat.div",
            ),
            (
                "Nat.mod is truncated subtraction, which agrees at 0 % y",
                Box::new(|k, it| {
                    let sub = term(&mut k.store, "(fun ((x Nat) (y Nat)) (Nat.sub x y))");
                    let at = decl_index(k, it, "Nat.mod");
                    with_value(it, at, sub);
                }),
                "Nat.mod",
            ),
            (
                "Nat.gcd is subtraction",
                Box::new(|k, it| {
                    let sub = term(&mut k.store, "Nat.sub");
                    let at = decl_index(k, it, "Nat.gcd");
                    with_value(it, at, sub);
                }),
                "Nat.gcd",
            ),
            (
                "Nat.land is Nat.bitwise of the first argument",
                Box::new(|k, it| {
                    let first = term(&mut k.store, "(Nat.bitwise (fun ((a Bool) (b Bool)) a))");
                    let at = decl_index(k, it, "Nat.land");
                    with_value(it, at, first);
                }),
                "Nat.land",
            ),
            (
                "Nat.bitwise ignores its function",
                Box::new(|k, it| {
                    let first = term(
                        &mut k.store,
                        "(fun ((f (-> Bool Bool Bool)) (n Nat) (m Nat)) n)",
                    );
                    let at = decl_index(k, it, "Nat.bitwise");
                    with_value(it, at, first);
                }),
                "Nat.land",
            ),
        ];
        for (what, mutate, rejected_at) in cases {
            let (mut k, mut it) = items(FORMATS[0]);
            mutate(&mut k, &mut it);
            assert_eq!(
                first_rejection(&mut k, &it),
                Some((rejected_at.to_string(), "primitive")),
                "{what}"
            );
        }
    });
}

/// Every claim about a generated constant is compared with the kernel's.
#[test]
fn generated_constant_claims_must_match() {
    with_big_stack(|| {
        for file in FORMATS {
            let (mut k, it) = items(file);
            assert_eq!(first_rejection(&mut k, &it), None, "{file} unmodified");
        }
        type Mutate =
            Box<dyn Fn(&mut Store, &mut GeneratedKind, &mut fol_kernel::Generated) -> bool>;
        let cases: Vec<(&str, &str, Mutate)> = vec![
            (
                "Nat.rec",
                "rules swapped",
                Box::new(|_, kind, _| match kind {
                    GeneratedKind::Recursor { rules, .. } if rules.len() == 2 => {
                        let (a, b) = (rules[0].2, rules[1].2);
                        rules[0].2 = b;
                        rules[1].2 = a;
                        true
                    }
                    _ => false,
                }),
            ),
            (
                "Nat.rec",
                "K flipped",
                Box::new(|_, kind, _| match kind {
                    GeneratedKind::Recursor { k, .. } => {
                        *k = !*k;
                        true
                    }
                    _ => false,
                }),
            ),
            (
                "FolFixture.Point.mk",
                "unit-like constructor",
                Box::new(|_, kind, _| match kind {
                    GeneratedKind::Constructor { num_fields, .. } => {
                        *num_fields = 0;
                        true
                    }
                    _ => false,
                }),
            ),
            (
                "Nat",
                "not recursive",
                Box::new(|_, kind, _| match kind {
                    GeneratedKind::Inductive { is_rec, .. } => {
                        *is_rec = false;
                        true
                    }
                    _ => false,
                }),
            ),
            (
                "Nat.rec",
                "a recursor the kernel never generated",
                Box::new(|store, _, g| {
                    g.name = store.name("rogue");
                    true
                }),
            ),
            (
                "Quot",
                "forged type",
                Box::new(|store, _, g| {
                    g.ty = store.mk_prop();
                    true
                }),
            ),
        ];
        for (target, what, mutate) in cases {
            let (mut k, mut it) = items(FORMATS[0]);
            let mut hit = false;
            for (_, item) in it.iter_mut() {
                let claims = match item {
                    ExportItem::Generated(g) => std::slice::from_mut(g),
                    ExportItem::InductiveBlock { claims, .. } => claims.as_mut_slice(),
                    _ => continue,
                };
                for g in claims {
                    if !hit && k.store.render_name(g.name) == target {
                        let mut kind = g.kind.clone();
                        hit = mutate(&mut k.store, &mut kind, g);
                        g.kind = kind;
                    }
                }
            }
            assert!(hit, "{target}: no claim to mutate");
            let r = first_rejection(&mut k, &it);
            assert_eq!(
                r.map(|(_, rule)| rule),
                Some("generated-mismatch"),
                "{target}: {what}"
            );
        }
    });
}

fn check_text(text: &str) -> Result<usize, (usize, &'static str)> {
    let (_, r) = check_export(text, Limits::default());
    r.map(|rep| rep.declarations)
        .map_err(|rej| (rej.line, rej.error.rule()))
}

#[test]
fn ndjson_indices_may_be_sparse_and_out_of_order() {
    let text = "{\"meta\":{}}\n\
        {\"in\":7,\"str\":{\"pre\":0,\"str\":\"foo\"}}\n\
        {\"il\":2,\"succ\":0}\n\
        {\"il\":1,\"succ\":2}\n\
        {\"ie\":9,\"sort\":1}\n\
        {\"axiom\":{\"isUnsafe\":false,\"levelParams\":[],\"name\":7,\"type\":9}}\n";
    assert_eq!(check_text(text), Ok(1));
}

#[test]
fn ndjson_distinguishes_inductive_rules_from_malformed_input() {
    let head = "{\"in\":1,\"str\":{\"pre\":0,\"str\":\"T\"}}\n\
        {\"in\":2,\"str\":{\"pre\":1,\"str\":\"mk\"}}\n\
        {\"in\":3,\"str\":{\"pre\":1,\"str\":\"other\"}}\n\
        {\"il\":1,\"succ\":0}\n\
        {\"ie\":0,\"sort\":1}\n\
        {\"ie\":1,\"const\":{\"name\":1,\"us\":[]}}\n";
    let ty = |ctors: &str| {
        format!(
            "{{\"all\":[1],\"ctors\":[{ctors}],\"isRec\":false,\"isReflexive\":false,\"isUnsafe\":false,\
             \"levelParams\":[],\"name\":1,\"numIndices\":0,\"numNested\":0,\"numParams\":0,\"type\":0}}"
        )
    };
    let ctor = |name: u32| {
        format!(
            "{{\"cidx\":0,\"induct\":1,\"isUnsafe\":false,\"levelParams\":[],\"name\":{name},\
             \"numFields\":0,\"numParams\":0,\"type\":1}}"
        )
    };
    let block = |types: String, ctors: String| {
        format!("{head}{{\"inductive\":{{\"ctors\":[{ctors}],\"recs\":[],\"types\":[{types}]}}}}\n")
    };
    assert_eq!(check_text(&block(ty("2"), ctor(2))), Ok(1));
    let orphan = block(ty("2"), format!("{},{}", ctor(2), ctor(3)));
    let (k, result) = check_export(&orphan, Limits::default());
    let rejection = result.unwrap_err();
    assert_eq!(rejection.line, 7);
    assert_eq!(rejection.declaration.as_deref(), Some("T.other"));
    assert_eq!(rejection.error.rule(), "generated-mismatch");
    assert!(k.env.is_empty());
    let duplicate = block(ty("2,2"), format!("{0},{0}", ctor(2)));
    assert_eq!(check_text(&duplicate), Err((7, "duplicate-constructor")));
    let extra_copy = block(ty("2"), format!("{0},{0}", ctor(2)));
    assert_eq!(check_text(&extra_copy), Err((7, "generated-mismatch")));
    let missing = block(ty("2,3"), ctor(2));
    assert_eq!(check_text(&missing), Err((7, "export-format")));
    let redefined = format!("{head}{{\"ie\":1,\"sort\":0}}\n");
    assert_eq!(check_text(&redefined), Err((7, "export-format")));
    let unsafe_axiom = format!(
        "{head}{{\"axiom\":{{\"isUnsafe\":true,\"levelParams\":[],\"name\":3,\"type\":0}}}}\n"
    );
    assert_eq!(check_text(&unsafe_axiom), Err((7, "export-format")));
    let partial = format!(
        "{head}{{\"def\":{{\"all\":[3],\"hints\":\"opaque\",\"levelParams\":[],\"name\":3,\
         \"safety\":\"partial\",\"type\":0,\"value\":1}}}}\n"
    );
    assert_eq!(check_text(&partial), Err((7, "unavailable-definition")));
    assert_eq!(
        check_text(&format!("{head}{{\"ie\":5,\"app\":{{\"fn\":1}}}}\n")),
        Err((7, "export-format"))
    );
}

#[test]
fn unavailable_definitions_cannot_enter_or_escape_the_safe_prefix() {
    let head = r#"{"in":1,"str":{"pre":0,"str":"P"}}
{"in":2,"str":{"pre":0,"str":"excluded"}}
{"in":3,"str":{"pre":0,"str":"later"}}
{"in":4,"str":{"pre":0,"str":"claim"}}
{"ie":0,"sort":0}
{"ie":1,"const":{"name":1,"us":[]}}
{"ie":2,"const":{"name":2,"us":[]}}
{"axiom":{"isUnsafe":false,"levelParams":[],"name":1,"type":0}}
"#;
    let later = r#"{"axiom":{"isUnsafe":false,"levelParams":[],"name":3,"type":0}}"#;
    let dependent = r#"{"thm":{"all":[4],"levelParams":[],"name":4,"type":1,"value":2}}"#;
    for safety in ["unsafe", "partial"] {
        let excluded = format!(
            r#"{{"def":{{"all":[2],"hints":"opaque","levelParams":[],"name":2,"safety":"{safety}","type":1,"value":2}}}}"#
        );
        let prefix = format!("{head}{excluded}\n{later}\n");
        let text = format!("{prefix}{dependent}\n");
        let (mut k, result) = check_export(&text, Limits::default());
        let r = result.unwrap_err();
        assert_eq!(r.line, 11);
        assert_eq!(r.declaration.as_deref(), Some("claim"));
        assert_eq!(
            r.error,
            KernelError::UnknownConstant {
                name: "excluded".into()
            }
        );
        assert_eq!(k.env.len(), 1);
        let p = k.store.name("P");
        assert!(k.env.contains(p));
        for forbidden in ["excluded", "later", "claim"] {
            let n = k.store.name(forbidden);
            assert!(!k.env.contains(n));
        }

        let (k, result) = check_export(&prefix, Limits::default());
        let r = result.unwrap_err();
        assert_eq!(r.line, 9);
        assert_eq!(r.error.rule(), "unavailable-definition");
        assert_eq!(k.env.len(), 1);
        let invalid = format!(
            "{head}{}\n",
            excluded.replace("\"value\":2", "\"value\":99")
        );
        assert_eq!(check_text(&invalid), Err((9, "export-format")));
        let duplicate = later.replace("\"name\":3", "\"name\":2");
        assert_eq!(
            check_text(&format!("{head}{excluded}\n{duplicate}\n")),
            Err((10, "duplicate-declaration"))
        );

        let mut k = Kernel::new();
        let mut reader = ExportReader::new(&text);
        assert!(reader.next_declaration(&mut k.store).unwrap().is_ok());
        assert_eq!(
            reader
                .next_declaration(&mut k.store)
                .unwrap()
                .unwrap_err()
                .rule(),
            "unavailable-definition"
        );
        assert!(reader.next_declaration(&mut k.store).is_none());
    }
}

#[test]
fn failed_inductive_claims_restore_primitive_flags_and_block_scope() {
    let (mut k, items) = items(FORMATS[0]);
    let (declaration, claims) = items
        .iter()
        .find_map(|(_, item)| match item {
            ExportItem::InductiveBlock {
                declaration,
                claims,
            } if k.store.render_name(declaration.types[0].name) == "Nat" => {
                Some((declaration, claims))
            }
            _ => None,
        })
        .expect("Nat block");
    let mut wrong = claims.clone();
    wrong[0].ty = k.store.mk_prop();
    assert!(k.check_inductive_export(declaration, &wrong).is_err());
    assert!(k.env.is_empty());
    assert!(!k.env.primitives().nat);

    k.check_inductive_export(declaration, claims).unwrap();
    let saved = k.env.names().to_vec();
    let old = claims
        .iter()
        .find(|claim| matches!(claim.kind, GeneratedKind::Constructor { .. }))
        .unwrap();
    let type_name = k.store.name("Fresh");
    let block = fol_kernel::InductiveDecl {
        level_params: Vec::new(),
        num_params: 0,
        types: vec![fol_kernel::InductiveType {
            name: type_name,
            ty: k.store.mk_prop(),
            ctors: Vec::new(),
        }],
    };
    let (name, error) = k
        .check_inductive_export(&block, std::slice::from_ref(old))
        .unwrap_err();
    assert_eq!(name, Some(old.name));
    assert_eq!(error.rule(), "generated-mismatch");
    assert_eq!(k.env.names(), saved);
    assert!(k.env.primitives().nat);
}

#[test]
fn line_format_blocks_must_be_complete() {
    let lines = read_corpus(FORMATS[1]);
    let cut = lines
        .lines()
        .position(|l| l.starts_with("#CTOR"))
        .expect("a constructor line");
    let truncated: String = lines.lines().take(cut).map(|l| format!("{l}\n")).collect();
    match check_text(&truncated) {
        Err((_, "export-format")) => {}
        other => panic!("a block without its constructor lines was {other:?}"),
    }
    let wrong = lines.replacen("#CTOR", "#CTOR 999999", 1);
    assert!(matches!(check_text(&wrong), Err((_, "export-format"))));
}

/// The kernel errors are the ones the rule names promise.
#[test]
fn generated_mismatch_names_the_constant() {
    let e = KernelError::GeneratedMismatch {
        name: "Nat.rec".into(),
        reason: "its type differs".into(),
    };
    assert_eq!(e.rule(), "generated-mismatch");
    assert!(e.to_string().contains("Nat.rec"));
}
