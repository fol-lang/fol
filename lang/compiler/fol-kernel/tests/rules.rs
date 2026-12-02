//! Kernel rules changed to read Lean core: each test is a declaration the
//! previous rule accepted and must reject, or rejected and must accept.

mod common;

use common::{core_kernel, export_of_text, read_corpus, term, with_big_stack};
use fol_kernel::{check_export, check_export_into, Kernel, Limits, ReaderLimits, Store};

fn check(text: &str) -> Result<usize, (String, &'static str)> {
    let export = export_of_text(text).expect("compiles");
    let (_, r) = check_export(&export, Limits::default());
    r.map(|rep| rep.declarations)
        .map_err(|rej| (rej.declaration.unwrap_or_default(), rej.error.rule()))
}

fn check_on_core(text: &str, fuel: u64) -> Result<usize, (String, &'static str)> {
    let mut k = core_kernel();
    k.limits.fuel = fuel;
    let export = export_of_text(text).expect("compiles");
    check_export_into(&mut k, &export, ReaderLimits::default())
        .map(|rep| rep.declarations)
        .map_err(|rej| (rej.declaration.unwrap_or_default(), rej.error.rule()))
}

const NAT_BOOL: &str = "
    (inductive () 0 (Nat Type (Nat.zero Nat) (Nat.succ (-> Nat Nat))))
    (inductive () 0 (Bool Type (Bool.false Bool) (Bool.true Bool)))
    (inductive (u) 2
      (Eq (pi ((α (Sort u)) (a α)) (-> α Prop))
        (Eq.refl (pi ((α (Sort u)) (a α)) (Eq.{u} α a a)))))";

/// Lean declares `Nat.add` before `Bool`; only `beq`, `ble`, and the
/// operations defined through them need a validated `Bool`.
#[test]
fn nat_add_needs_no_bool() {
    let text = "
        (inductive () 0 (Nat Type (Nat.zero Nat) (Nat.succ (-> Nat Nat))))
        (def Nat.add () (-> Nat Nat Nat)
          (fun ((x Nat) (y Nat))
            (Nat.rec.{1} (fun ((_ Nat)) Nat) x (fun ((_ Nat) (ih Nat)) (Nat.succ ih)) y)))
        (inductive () 0 (Bool Type (Bool.false Bool) (Bool.true Bool)))";
    assert_eq!(check(text), Ok(3));
}

/// Lean's `Nat.log2` is an ordinary definition: one that is no reference
/// definition is accepted and reduces by unfolding, never by acceleration.
#[test]
fn a_non_reference_log2_is_ordinary() {
    let base = format!("{NAT_BOOL} (def Nat.log2 () (-> Nat Nat) (fun ((n Nat)) n))");
    let unfolds =
        format!("{base} (theorem t () (Eq.{{1}} Nat (Nat.log2 8) 8) (Eq.refl.{{1}} Nat 8))");
    assert_eq!(check(&unfolds), Ok(5));
    let accelerated =
        format!("{base} (theorem t () (Eq.{{1}} Nat (Nat.log2 8) 3) (Eq.refl.{{1}} Nat 3))");
    assert_eq!(
        check(&accelerated),
        Err(("t".to_string(), "decl-type-mismatch"))
    );
}

/// Lean core's `String` is not `String.mk : List Char → String`: it is an
/// ordinary structure, and literals expand through `String.ofList`.
#[test]
fn string_literals_need_string_of_list() {
    let base = format!(
        "{NAT_BOOL}
        (inductive (u) 1
          (List (-> (Type u) (Type u))
            (List.nil (pi ((α (Type u))) (List.{{u}} α)))
            (List.cons (pi ((α (Type u))) (-> α (List.{{u}} α) (List.{{u}} α))))))
        (inductive () 0 (Char Type (Char.mk (-> Nat Char))))
        (def Char.ofNat () (-> Nat Char) (fun ((n Nat)) (Char.mk n)))
        (inductive () 0 (String Type (String.ofBytes (-> (List.{{0}} Nat) String))))"
    );
    assert_eq!(check(&base), Ok(7));
    let early = format!("{base} (def s () String \"a\")");
    assert_eq!(
        check(&early),
        Err(("s".to_string(), "literal-type-missing"))
    );
    let wrong = format!("{base} (axiom String.ofList () (-> (List.{{0}} Nat) String))");
    assert_eq!(
        check(&wrong),
        Err(("String.ofList".to_string(), "primitive"))
    );
    let ok = format!(
        "{base}
        (def String.ofList () (-> (List.{{0}} Char) String)
          (fun ((cs (List.{{0}} Char))) (String.ofBytes (List.nil.{{0}} Nat))))
        (def s () String \"a\")
        (theorem s_expands () (Eq.{{1}} String s
            (String.ofList (List.cons.{{0}} Char (Char.ofNat 97) (List.nil.{{0}} Char))))
          (Eq.refl.{{1}} String s))"
    );
    assert_eq!(check(&ok), Ok(10));
}

/// `imax 1 u` equals `u` for every `u`; normal forms alone miss it, so the
/// kernel rejected Lean core's `List.get.match_1`.
#[test]
fn level_equivalence_is_decided_for_every_assignment() {
    let mut s = Store::new();
    let u = {
        let n = s.name("u");
        s.level_param(n)
    };
    let v = {
        let n = s.name("v");
        s.level_param(n)
    };
    let one = s.level_of_u64(1);
    let su = s.level_succ(u);
    let a = s.level_imax_core(one, u);
    assert!(s.level_is_equivalent(a, u));
    let inner = s.level_imax_core(su, v);
    let mid = s.level_imax_core(su, inner);
    let outer = s.level_imax_core(one, mid);
    assert!(s.level_is_equivalent(outer, mid));
    let m = s.level_max_core(u, v);
    let im = s.level_imax_core(u, v);
    let b = s.level_max_core(im, v);
    assert!(s.level_is_equivalent(b, im), "max (imax u v) v = imax u v");
    assert!(
        !s.level_is_equivalent(m, v),
        "max u v is not v at u = 1, v = 0"
    );
    let c = s.level_imax_core(u, one);
    assert!(!s.level_is_equivalent(c, u), "imax u 1 is 1 at u = 0");
    let d = s.level_imax_core(v, u);
    assert!(
        !s.level_is_equivalent(d, u),
        "imax v u is v at v = 2, u = 1"
    );
}

/// A projection reached by unfolding is reduced before the other side is
/// unfolded, so `Nat.sub x 100000` is never unfolded against it.
#[test]
fn unfolding_reduces_projections_fully() {
    with_big_stack(|| {
        let text = "
            (def inst () (Prod.{0,0} (-> Nat Nat Nat) Nat) (Prod.mk.{0,0} (-> Nat Nat Nat) Nat Nat.sub 0))
            (def op () (-> Nat Nat Nat) (fun ((a Nat) (b Nat)) ((proj Prod 0 inst) a b)) :abbrev)
            (theorem t () (pi ((x Nat)) (Eq.{1} Nat (Nat.sub x 100000) (op x 100000)))
              (fun ((x Nat)) (Eq.refl.{1} Nat (Nat.sub x 100000))))";
        assert_eq!(check_on_core(text, 20_000), Ok(3));
    });
}

/// `Sort (imax 1 0)` is `Prop`: a data projection out of a structure living
/// there is rejected (lean4#14613). The negative corpus has the full case.
#[test]
fn prop_is_recognized_up_to_level_normalization() {
    with_big_stack(|| {
        let mut k: Kernel = core_kernel();
        let text = read_corpus("negative/proj_of_imax_prop.export");
        let r = check_export_into(&mut k, &text, ReaderLimits::default());
        assert_eq!(r.map_err(|e| e.error.rule()), Err("invalid-proj"));
        let prop = term(&mut k.store, "(Sort (imax 1 0))");
        let mut tc = k.checker();
        let p = tc.store.mk_prop();
        assert!(tc.is_def_eq(prop, p).expect("defeq"));
    });
}
