//! Validation of the declarations that literals and acceleration depend on.
//!
//! A declaration named `Nat`, `Bool`, `List`, `Char.ofNat`, `String.ofList`,
//! or one of the accelerated `Nat` operations must have its primitive shape,
//! or it is rejected; literals and acceleration apply only once it is
//! accepted. Structural operations are checked through their defining
//! equations on free variables. `div`, `mod`, `gcd`, `log2`, `land`, `lor`,
//! and `xor` must be definitionally equal to a fuel-bounded reference
//! definition here, or (all but `log2`) be Lean core's own definition as
//! [`crate::lean_prims`] recognizes it.
//!
//! Three names are primitive only when they match: a `String` that is not
//! `String.mk : List Char → String`, a `Nat.bitwise` that is not Lean's, and
//! a `Nat.log2` that is no reference definition are ordinary declarations,
//! which literals and acceleration never use.

use crate::builder::Builder;
use crate::env::{Declaration, Environment, InductiveDecl};
use crate::error::KernelError;
use crate::lean_prims::Lean;
use crate::store::{ExprId, NameId, Store};
use crate::tc::{Result, TypeChecker};

/// A flag to set once the declaration is in the environment.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum PrimFlag {
    NatOp(NameId),
    CharOfNat,
    StringOfList,
    NatBitwise,
}

fn mismatch(store: &Store, name: NameId, reason: &str) -> KernelError {
    KernelError::PrimitiveMismatch {
        name: store.render_name(name),
        reason: reason.to_string(),
    }
}

pub(crate) fn apply_flag(env: &mut Environment, flag: PrimFlag) {
    match flag {
        PrimFlag::NatOp(n) => {
            env.prims.nat_ops.insert(n);
        }
        PrimFlag::CharOfNat => env.prims.char_of_nat = true,
        PrimFlag::StringOfList => env.prims.string_of_list = true,
        PrimFlag::NatBitwise => env.prims.nat_bitwise = true,
    }
    env.bump_prims_epoch();
}

struct Shapes {
    nat: ExprId,
    bool_: ExprId,
    zero: ExprId,
    succ: ExprId,
    tt: ExprId,
    ff: ExprId,
}

fn shapes(store: &Store) -> Shapes {
    let wk = &store.wk;
    Shapes {
        nat: wk.nat_ty,
        bool_: wk.bool_ty,
        zero: wk.nat_zero_c,
        succ: wk.nat_succ_c,
        tt: wk.bool_true_c,
        ff: wk.bool_false_c,
    }
}

fn expect_def_eq(
    tc: &mut TypeChecker,
    name: NameId,
    a: ExprId,
    b: ExprId,
    what: &str,
) -> Result<()> {
    if tc.is_def_eq(a, b)? {
        Ok(())
    } else {
        Err(mismatch(tc.store, name, what))
    }
}

/// `String : Type` with the single constructor `String.mk : List Char → String`.
fn is_list_char_string(tc: &mut TypeChecker, decl: &InductiveDecl) -> Result<bool> {
    let wk = tc.store.wk.clone();
    let [it] = decl.types.as_slice() else {
        return Ok(false);
    };
    let names: Vec<NameId> = it.ctors.iter().map(|&(c, _)| c).collect();
    if !tc.env().prims.list || !decl.level_params.is_empty() || names != [wk.string_mk] {
        return Ok(false);
    }
    let ty0 = {
        let one = tc.store.wk.one;
        tc.store.mk_sort(one)
    };
    let mk = {
        let zero = tc.store.level_zero();
        let char_c = tc.store.mk_const(wk.char_, &[]);
        let list_c = tc.store.mk_const(wk.list, &[zero]);
        let list_char = tc.store.mk_app(list_c, char_c);
        let string = tc.store.wk.string_ty;
        tc.store.mk_arrow(list_char, string)
    };
    Ok(tc.is_def_eq(it.ty, ty0)? && tc.is_def_eq(it.ctors[0].1, mk)?)
}

/// Validates a block that declares `Nat`, `Bool`, `List`, or `String`, and
/// answers whether it is primitive.
pub(crate) fn check_inductive(tc: &mut TypeChecker, decl: &InductiveDecl) -> Result<bool> {
    let wk = tc.store.wk.clone();
    if decl.types.iter().any(|t| t.name == wk.string) {
        return is_list_char_string(tc, decl);
    }
    let prims = [wk.nat, wk.bool_, wk.list];
    let named = match decl.types.iter().find(|t| prims.contains(&t.name)) {
        Some(t) => t.name,
        None => return Ok(false),
    };
    if decl.types.len() != 1 {
        return Err(mismatch(tc.store, named, "must be declared alone"));
    }
    let it = &decl.types[0];
    let names: Vec<NameId> = it.ctors.iter().map(|&(c, _)| c).collect();
    let s = shapes(tc.store);
    let ty0 = {
        let one = tc.store.wk.one;
        tc.store.mk_sort(one)
    };
    if named == wk.nat {
        if !decl.level_params.is_empty() || names != [wk.nat_zero, wk.nat_succ] {
            return Err(mismatch(
                tc.store,
                named,
                "expected `Nat.zero` and `Nat.succ`",
            ));
        }
        expect_def_eq(tc, named, it.ty, ty0, "expected `Nat : Type`")?;
        expect_def_eq(tc, named, it.ctors[0].1, s.nat, "expected `Nat.zero : Nat`")?;
        let succ_ty = tc.store.mk_arrow(s.nat, s.nat);
        expect_def_eq(
            tc,
            named,
            it.ctors[1].1,
            succ_ty,
            "expected `Nat.succ : Nat → Nat`",
        )?;
    } else if named == wk.bool_ {
        if !decl.level_params.is_empty() || names != [wk.bool_false, wk.bool_true] {
            return Err(mismatch(
                tc.store,
                named,
                "expected `Bool.false` and `Bool.true`",
            ));
        }
        expect_def_eq(tc, named, it.ty, ty0, "expected `Bool : Type`")?;
        expect_def_eq(
            tc,
            named,
            it.ctors[0].1,
            s.bool_,
            "expected `Bool.false : Bool`",
        )?;
        expect_def_eq(
            tc,
            named,
            it.ctors[1].1,
            s.bool_,
            "expected `Bool.true : Bool`",
        )?;
    } else if named == wk.list {
        if decl.level_params.len() != 1
            || decl.num_params != 1
            || names != [wk.list_nil, wk.list_cons]
        {
            return Err(mismatch(
                tc.store,
                named,
                "expected `List.{u} (α : Type u)` with nil and cons",
            ));
        }
        let u = decl.level_params[0];
        let (ty, nil, cons) = {
            let mut b = Builder::new(tc.store);
            let lu = b.store.level_param(u);
            let su = b.store.level_succ(lu);
            let type_u = b.sort(su);
            let ty = b.arrow(type_u, type_u);
            let alpha = b.implicit("α", type_u);
            let list_c = b.store.mk_const(wk.list, &[lu]);
            let list_a = b.app(list_c, &[alpha]);
            let nil = b.pi(&[alpha], list_a);
            let tail = b.arrow(list_a, list_a);
            let body = b.arrow(alpha, tail);
            let cons = b.pi(&[alpha], body);
            (ty, nil, cons)
        };
        expect_def_eq(tc, named, it.ty, ty, "expected `List : Type u → Type u`")?;
        expect_def_eq(tc, named, it.ctors[0].1, nil, "unexpected `List.nil` type")?;
        expect_def_eq(
            tc,
            named,
            it.ctors[1].1,
            cons,
            "unexpected `List.cons` type",
        )?;
    }
    Ok(true)
}

pub(crate) fn mark_inductive(store: &Store, env: &mut Environment, decl: &InductiveDecl) {
    let wk = &store.wk;
    for t in &decl.types {
        if t.name == wk.nat {
            env.prims.nat = true;
        } else if t.name == wk.bool_ {
            env.prims.bool_ = true;
        } else if t.name == wk.list {
            env.prims.list = true;
        } else if t.name == wk.string {
            env.prims.string = true;
        }
    }
    env.bump_prims_epoch();
}

fn nat_op_names(store: &Store) -> [NameId; 16] {
    let wk = &store.wk;
    [
        wk.nat_pred,
        wk.nat_add,
        wk.nat_sub,
        wk.nat_mul,
        wk.nat_div,
        wk.nat_mod,
        wk.nat_gcd,
        wk.nat_beq,
        wk.nat_ble,
        wk.nat_pow,
        wk.nat_land,
        wk.nat_lor,
        wk.nat_xor,
        wk.nat_shift_left,
        wk.nat_shift_right,
        wk.nat_log2,
    ]
}

/// Validates a non-inductive declaration with a primitive name.
pub(crate) fn check_constant(tc: &mut TypeChecker, decl: &Declaration) -> Result<Option<PrimFlag>> {
    let wk = tc.store.wk.clone();
    let name = match decl.name() {
        Some(n) => n,
        None => return Ok(None),
    };
    let s = shapes(tc.store);
    if name == wk.char_of_nat {
        if !tc.env().prims.nat {
            return Err(mismatch(tc.store, name, "requires a validated `Nat`"));
        }
        let (ty, lps) = match decl {
            Declaration::Axiom {
                ty, level_params, ..
            }
            | Declaration::Definition {
                ty, level_params, ..
            }
            | Declaration::Opaque {
                ty, level_params, ..
            } => (*ty, level_params),
            _ => {
                return Err(mismatch(
                    tc.store,
                    name,
                    "must be a definition, opaque, or axiom",
                ))
            }
        };
        if !lps.is_empty() {
            return Err(mismatch(tc.store, name, "takes no universe parameters"));
        }
        let char_c = tc.store.mk_const(wk.char_, &[]);
        let expected = tc.store.mk_arrow(s.nat, char_c);
        expect_def_eq(tc, name, ty, expected, "expected `Char.ofNat : Nat → Char`")?;
        return Ok(Some(PrimFlag::CharOfNat));
    }
    if name == wk.string_of_list {
        return check_string_of_list(tc, decl).map(Some);
    }
    let is_bitwise = name == wk.nat_bitwise;
    if !is_bitwise && !nat_op_names(tc.store).contains(&name) {
        return Ok(None);
    }
    let ordinary_on_mismatch = name == wk.nat_log2 || is_bitwise;
    let reject = |tc: &TypeChecker, reason: &str| {
        if ordinary_on_mismatch {
            Ok(None)
        } else {
            Err(mismatch(tc.store, name, reason))
        }
    };
    let (ty, value) = match decl {
        Declaration::Definition {
            ty,
            value,
            level_params,
            ..
        } if level_params.is_empty() => (*ty, *value),
        _ => return reject(tc, "must be a definition without universe parameters"),
    };
    let structural = [
        wk.nat_pred,
        wk.nat_add,
        wk.nat_sub,
        wk.nat_mul,
        wk.nat_pow,
        wk.nat_shift_left,
        wk.nat_shift_right,
    ]
    .contains(&name);
    if !tc.env().prims.nat || (!structural && !tc.env().prims.bool_) {
        return reject(tc, "requires validated `Nat` and `Bool`");
    }
    let unary = name == wk.nat_pred || name == wk.nat_log2;
    let boolean = name == wk.nat_beq || name == wk.nat_ble;
    let result = if boolean { s.bool_ } else { s.nat };
    let expected_ty = if is_bitwise {
        let b2b = tc.store.mk_arrow(s.bool_, s.bool_);
        let f = tc.store.mk_arrow(s.bool_, b2b);
        let tail = tc.store.mk_arrow(s.nat, s.nat);
        let tail = tc.store.mk_arrow(s.nat, tail);
        tc.store.mk_arrow(f, tail)
    } else if unary {
        tc.store.mk_arrow(s.nat, result)
    } else {
        let tail = tc.store.mk_arrow(s.nat, result);
        tc.store.mk_arrow(s.nat, tail)
    };
    if !tc.is_def_eq(ty, expected_ty)? {
        return reject(tc, "unexpected type");
    }
    let validated =
        |tc: &TypeChecker, deps: &[NameId]| deps.iter().all(|d| tc.env().prims.nat_ops.contains(d));
    if structural || boolean {
        let deps: &[NameId] = if name == wk.nat_sub {
            &[wk.nat_pred]
        } else if name == wk.nat_mul {
            &[wk.nat_add]
        } else if name == wk.nat_pow || name == wk.nat_shift_left {
            &[wk.nat_mul]
        } else if name == wk.nat_shift_right {
            &[wk.nat_div]
        } else {
            &[]
        };
        if !validated(tc, deps) {
            return reject(tc, "a primitive it depends on is not validated yet");
        }
        check_equations(tc, name, value, &s)?;
        return Ok(Some(PrimFlag::NatOp(name)));
    }
    let (reference_deps, lean_deps): (&[NameId], &[NameId]) =
        if name == wk.nat_div || name == wk.nat_mod {
            (
                &[wk.nat_beq, wk.nat_ble, wk.nat_sub],
                &[wk.nat_ble, wk.nat_sub],
            )
        } else if name == wk.nat_gcd {
            (&[wk.nat_beq, wk.nat_mod], &[wk.nat_beq, wk.nat_mod])
        } else if name == wk.nat_log2 {
            (&[wk.nat_ble, wk.nat_div], &[])
        } else if is_bitwise {
            (&[], &[wk.nat_beq, wk.nat_add, wk.nat_div, wk.nat_mod])
        } else {
            (&[wk.nat_beq, wk.nat_add, wk.nat_div, wk.nat_mod], &[])
        };
    let bitwise_op = name == wk.nat_land || name == wk.nat_lor || name == wk.nat_xor;
    let by_reference = !reference_deps.is_empty() && validated(tc, reference_deps);
    let by_lean = (!lean_deps.is_empty() && validated(tc, lean_deps))
        || (bitwise_op && tc.env().prims.nat_bitwise);
    if !by_reference && !by_lean {
        return reject(tc, "a primitive it depends on is not validated yet");
    }
    if by_reference {
        for reference in reference_definitions(tc.store, name) {
            if tc.is_def_eq(value, reference)? {
                return Ok(Some(PrimFlag::NatOp(name)));
            }
        }
    }
    if by_lean {
        let mut lean = Lean::new(tc);
        let recognized = if name == wk.nat_div {
            lean.div(value)?
        } else if name == wk.nat_mod {
            lean.modulo(value)?
        } else if name == wk.nat_gcd {
            lean.gcd(value)?
        } else if is_bitwise {
            lean.bitwise(value)?
        } else {
            lean.bitwise_op(name, value)?
        };
        if recognized {
            let flag = if is_bitwise {
                PrimFlag::NatBitwise
            } else {
                PrimFlag::NatOp(name)
            };
            return Ok(Some(flag));
        }
    }
    reject(
        tc,
        "neither a reference definition nor Lean core's definition",
    )
}

/// `String.ofList : List Char → String`, the head of string-literal expansion.
fn check_string_of_list(tc: &mut TypeChecker, decl: &Declaration) -> Result<PrimFlag> {
    let wk = tc.store.wk.clone();
    let name = wk.string_of_list;
    if !tc.env().prims.list {
        return Err(mismatch(tc.store, name, "requires a validated `List`"));
    }
    let ty = match decl {
        Declaration::Axiom {
            ty, level_params, ..
        }
        | Declaration::Definition {
            ty, level_params, ..
        }
        | Declaration::Opaque {
            ty, level_params, ..
        } if level_params.is_empty() => *ty,
        _ => {
            return Err(mismatch(
                tc.store,
                name,
                "must be a definition, opaque, or axiom without universe parameters",
            ))
        }
    };
    let expected = {
        let zero = tc.store.level_zero();
        let char_c = tc.store.mk_const(wk.char_, &[]);
        let list_c = tc.store.mk_const(wk.list, &[zero]);
        let list_char = tc.store.mk_app(list_c, char_c);
        let string = tc.store.wk.string_ty;
        tc.store.mk_arrow(list_char, string)
    };
    expect_def_eq(
        tc,
        name,
        ty,
        expected,
        "expected `String.ofList : List Char → String`",
    )?;
    Ok(PrimFlag::StringOfList)
}

fn check_equations(tc: &mut TypeChecker, name: NameId, v: ExprId, s: &Shapes) -> Result<()> {
    let wk = tc.store.wk.clone();
    let (x, y) = {
        let mut b = Builder::new(tc.store);
        (b.local("x", s.nat), b.local("y", s.nat))
    };
    let st = &mut *tc.store;
    let sx = st.mk_app(s.succ, x);
    let sy = st.mk_app(s.succ, y);
    let two = st.mk_nat_lit(crate::nat::Nat::from_u64(2));
    let c = |st: &mut Store, n: NameId| st.mk_const(n, &[]);
    let pred = c(st, wk.nat_pred);
    let add = c(st, wk.nat_add);
    let mul = c(st, wk.nat_mul);
    let div = c(st, wk.nat_div);
    let mut eqs: Vec<(ExprId, ExprId)> = Vec::new();
    let v1 = |st: &mut Store, a: ExprId| st.mk_app(v, a);
    let v2 = |st: &mut Store, a: ExprId, b: ExprId| st.mk_apps(v, &[a, b]);
    if name == wk.nat_pred {
        eqs.push((v1(st, s.zero), s.zero));
        eqs.push((v1(st, sx), x));
    } else if name == wk.nat_add {
        eqs.push((v2(st, x, s.zero), x));
        let inner = v2(st, x, y);
        eqs.push((v2(st, x, sy), st.mk_app(s.succ, inner)));
    } else if name == wk.nat_sub {
        eqs.push((v2(st, x, s.zero), x));
        let inner = v2(st, x, y);
        eqs.push((v2(st, x, sy), st.mk_app(pred, inner)));
    } else if name == wk.nat_mul {
        eqs.push((v2(st, x, s.zero), s.zero));
        let inner = v2(st, x, y);
        eqs.push((v2(st, x, sy), st.mk_apps(add, &[inner, x])));
    } else if name == wk.nat_pow {
        let one = st.mk_app(s.succ, s.zero);
        eqs.push((v2(st, x, s.zero), one));
        let inner = v2(st, x, y);
        eqs.push((v2(st, x, sy), st.mk_apps(mul, &[inner, x])));
    } else if name == wk.nat_beq || name == wk.nat_ble {
        let ble = name == wk.nat_ble;
        eqs.push((v2(st, s.zero, s.zero), s.tt));
        eqs.push((v2(st, s.zero, sy), if ble { s.tt } else { s.ff }));
        eqs.push((v2(st, sx, s.zero), s.ff));
        let inner = v2(st, x, y);
        eqs.push((v2(st, sx, sy), inner));
    } else if name == wk.nat_shift_left {
        eqs.push((v2(st, x, s.zero), x));
        let twice = st.mk_apps(mul, &[two, x]);
        let rhs = v2(st, twice, y);
        eqs.push((v2(st, x, sy), rhs));
    } else if name == wk.nat_shift_right {
        eqs.push((v2(st, x, s.zero), x));
        let inner = v2(st, x, y);
        eqs.push((v2(st, x, sy), st.mk_apps(div, &[inner, two])));
    }
    for (lhs, rhs) in eqs {
        expect_def_eq(tc, name, lhs, rhs, "a defining equation does not hold")?;
    }
    Ok(())
}

/// `@Bool.rec.{1} (fun _ => ty) else_ then_ b`.
fn cond(b: &mut Builder, ty: ExprId, c: ExprId, then_: ExprId, else_: ExprId) -> ExprId {
    let one = b.store.wk.one;
    let bool_ty = b.store.wk.bool_ty;
    let rec = b.cnst("Bool.rec", &[one]);
    let w = b.local("_", bool_ty);
    let motive = b.lam(&[w], ty);
    b.app(rec, &[motive, else_, then_, c])
}

/// `@Nat.rec.{1} (fun _ => ty) zero_case succ_case major`.
fn nat_rec(
    b: &mut Builder,
    ty: ExprId,
    zero_case: ExprId,
    succ_case: ExprId,
    major: ExprId,
) -> ExprId {
    let one = b.store.wk.one;
    let nat = b.store.wk.nat_ty;
    let rec = b.cnst("Nat.rec", &[one]);
    let w = b.local("_", nat);
    let motive = b.lam(&[w], ty);
    b.app(rec, &[motive, zero_case, succ_case, major])
}

/// Every reference definition of `op`; `Nat.log2` has one with fuel `x + 1`
/// and one with fuel `x` (Lean core's form).
pub fn reference_definitions(store: &mut Store, op: NameId) -> Vec<ExprId> {
    let mut out = vec![reference_definition(store, op)];
    if op == store.wk.nat_log2 {
        out.push(log2_reference(store, false));
    }
    out
}

/// `Nat.log2` as recursion on fuel `x + 1` (or `x` when `extra` is false).
fn log2_reference(store: &mut Store, extra: bool) -> ExprId {
    let wk = store.wk.clone();
    let mut b = Builder::new(store);
    let nat = wk.nat_ty;
    let n2n = b.arrow(nat, nat);
    let ble = b.store.mk_const(wk.nat_ble, &[]);
    let div = b.store.mk_const(wk.nat_div, &[]);
    let two_l = b.nat_lit(2);
    let x = b.local("x", nat);
    let fuel = b.local("_", nat);
    let n = b.local("n", nat);
    let zero_case = b.lam(&[n], wk.nat_zero_c);
    let ih = b.local("ih", n2n);
    let two_le_n = b.app(ble, &[two_l, n]);
    let half = b.app(div, &[n, two_l]);
    let recur = b.app(ih, &[half]);
    let step = b.app(wk.nat_succ_c, &[recur]);
    let body = cond(&mut b, nat, two_le_n, step, wk.nat_zero_c);
    let succ_case = b.lam(&[fuel, ih, n], body);
    let major = if extra { b.app(wk.nat_succ_c, &[x]) } else { x };
    let r = nat_rec(&mut b, n2n, zero_case, succ_case, major);
    let r = b.app(r, &[x]);
    b.lam(&[x], r)
}

/// The fuel-bounded reference definitions of the non-structural operations.
pub fn reference_definition(store: &mut Store, op: NameId) -> ExprId {
    if op == store.wk.nat_log2 {
        return log2_reference(store, true);
    }
    let wk = store.wk.clone();
    let mut b = Builder::new(store);
    let nat = wk.nat_ty;
    let boolt = wk.bool_ty;
    let zero = wk.nat_zero_c;
    let succ = wk.nat_succ_c;
    let tt = wk.bool_true_c;
    let ff = wk.bool_false_c;
    let c = |b: &mut Builder, n: NameId| b.store.mk_const(n, &[]);
    let beq = c(&mut b, wk.nat_beq);
    let ble = c(&mut b, wk.nat_ble);
    let sub = c(&mut b, wk.nat_sub);
    let add = c(&mut b, wk.nat_add);
    let div = c(&mut b, wk.nat_div);
    let modc = c(&mut b, wk.nat_mod);
    let one_l = b.nat_lit(1);
    let two_l = b.nat_lit(2);
    let n2n = b.arrow(nat, nat);
    let n2n2n = b.arrow(nat, n2n);
    let x = b.local("x", nat);
    let y = b.local("y", nat);
    let fuel = b.local("_", nat);
    if op == wk.nat_div || op == wk.nat_mod {
        let is_div = op == wk.nat_div;
        let n = b.local("n", nat);
        let base = if is_div { zero } else { n };
        let zero_case = b.lam(&[n], base);
        let ih = b.local("ih", n2n);
        let y_zero = b.app(beq, &[y, zero]);
        let y_le_n = b.app(ble, &[y, n]);
        let n_minus_y = b.app(sub, &[n, y]);
        let recur = b.app(ih, &[n_minus_y]);
        let step = if is_div { b.app(succ, &[recur]) } else { recur };
        let fallback = if is_div { zero } else { n };
        let inner = cond(&mut b, nat, y_le_n, step, fallback);
        let body = cond(&mut b, nat, y_zero, fallback, inner);
        let succ_case = b.lam(&[fuel, ih, n], body);
        let sx = b.app(succ, &[x]);
        let r = nat_rec(&mut b, n2n, zero_case, succ_case, sx);
        let r = b.app(r, &[x]);
        return b.lam(&[x, y], r);
    }
    if op == wk.nat_gcd {
        let a = b.local("a", nat);
        let bb = b.local("b", nat);
        let zero_case = b.lam(&[a, bb], bb);
        let ih = b.local("ih", n2n2n);
        let a_zero = b.app(beq, &[a, zero]);
        let b_mod_a = b.app(modc, &[bb, a]);
        let recur = b.app(ih, &[b_mod_a, a]);
        let body = cond(&mut b, nat, a_zero, bb, recur);
        let succ_case = b.lam(&[fuel, ih, a, bb], body);
        let sx = b.app(succ, &[x]);
        let r = nat_rec(&mut b, n2n2n, zero_case, succ_case, sx);
        let r = b.app(r, &[x, y]);
        return b.lam(&[x, y], r);
    }
    let land = op == wk.nat_land;
    let xor = op == wk.nat_xor;
    let n = b.local("n", nat);
    let m = b.local("m", nat);
    let zero_case = b.lam(&[n, m], zero);
    let ih = b.local("ih", n2n2n);
    let n_zero = b.app(beq, &[n, zero]);
    let m_zero = b.app(beq, &[m, zero]);
    let n_mod = b.app(modc, &[n, two_l]);
    let b1 = b.app(beq, &[n_mod, one_l]);
    let m_mod = b.app(modc, &[m, two_l]);
    let b2 = b.app(beq, &[m_mod, one_l]);
    let f = if land {
        cond(&mut b, boolt, b1, b2, ff)
    } else if xor {
        let not_b2 = cond(&mut b, boolt, b2, ff, tt);
        cond(&mut b, boolt, b1, not_b2, b2)
    } else {
        cond(&mut b, boolt, b1, tt, b2)
    };
    let r = b.local("r", nat);
    let rr = b.app(add, &[r, r]);
    let rr1 = b.app(succ, &[rr]);
    let pick = cond(&mut b, nat, f, rr1, rr);
    let pick = b.lam(&[r], pick);
    let n_half = b.app(div, &[n, two_l]);
    let m_half = b.app(div, &[m, two_l]);
    let recur = b.app(ih, &[n_half, m_half]);
    let combine = b.app(pick, &[recur]);
    let when_n_zero = if land { zero } else { m };
    let when_m_zero = if land { zero } else { n };
    let inner = cond(&mut b, nat, m_zero, when_m_zero, combine);
    let body = cond(&mut b, nat, n_zero, when_n_zero, inner);
    let succ_case = b.lam(&[fuel, ih, n, m], body);
    let x_plus_y = b.app(add, &[x, y]);
    let fuel_major = b.app(succ, &[x_plus_y]);
    let r = nat_rec(&mut b, n2n2n, zero_case, succ_case, fuel_major);
    let r = b.app(r, &[x, y]);
    b.lam(&[x, y], r)
}
