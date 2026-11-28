//! Recognizers for Lean 4 core's definitions of `Nat.div`, `Nat.mod`,
//! `Nat.gcd`, `Nat.bitwise`, and `Nat.land`/`lor`/`xor`, through
//! definitional equalities on free variables:
//!
//! - `Nat.decLe n m` must be `toDec (n ≤ m) (Nat.ble n m) pf` and
//!   `Nat.decEq n m` must be `toDec' (n = m) (Nat.beq n m) pf'`, for fixed
//!   terms `toDec`/`toDec'` over a Boolean `b` and evidence `pf` built from
//!   Lean's lemmas; `dite` and `ite` on `toDec p b H` must reduce to the
//!   first branch at `b = true` and to the second at `b = false`, for free
//!   `p` and `H`.
//! - `Nat.div` and `Nat.mod`: the top equation, and the fuel step of
//!   `Nat.div.go` or `Nat.modCore.go`.
//! - `Nat.gcd` and `Nat.bitwise`: the value unfolds to
//!   `WellFounded.Nat.fix α motive meas F (pack args)` with
//!   `meas (pack args)` the first argument; the fixpoint unfolds to
//!   `WellFounded.Nat.fix.go` at fuel `eager (meas a + 1)` with `eager x`
//!   equal to `ite (Nat.beq x x = true) x x`; `go`'s successor case is
//!   `F x (fun y hy => go t y _)`; and `F (pack args) (fun y _ => G y)`
//!   equals the expected body for a free `G`.
//! - `Nat.land`, `Nat.lor`, `Nat.xor`: `Nat.bitwise g` with `g`'s truth table.
//!
//! A recognizer answers `Ok(false)` when the definition does not have the
//! shape; only resource exhaustion is an error.

use crate::error::KernelError;
use crate::expr::{BinderInfo, ExprKind};
use crate::store::{ExprId, LevelId, NameId};
use crate::tc::{Result, TypeChecker};

/// Turns a typing or conversion failure into `None`, keeping resource errors.
fn soft<T>(r: Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e @ (KernelError::FuelExhausted | KernelError::DepthExceeded)) => Err(e),
        Err(_) => Ok(None),
    }
}

macro_rules! need {
    ($e:expr) => {
        match $e {
            Some(v) => v,
            None => return Ok(false),
        }
    };
}

macro_rules! ensure {
    ($e:expr) => {
        if !$e {
            return Ok(false);
        }
    };
}

/// The two ways Lean's prelude decides a `Nat` relation through a Boolean.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Reflect {
    /// `Nat.decLe`: `dite (b = true)` with evidence for `b = true` and `¬b = true`.
    NotTrue,
    /// `Nat.decEq`: a match on `b` with evidence for `b = true` and `b = false`.
    IsFalse,
}

pub(crate) struct Lean<'t, 'a> {
    tc: &'t mut TypeChecker<'a>,
    one: LevelId,
    nat: ExprId,
    bool_: ExprId,
    tt: ExprId,
    ff: ExprId,
    zero: ExprId,
    succ: ExprId,
    prop: ExprId,
}

impl<'t, 'a> Lean<'t, 'a> {
    pub(crate) fn new(tc: &'t mut TypeChecker<'a>) -> Lean<'t, 'a> {
        let wk = tc.store.wk.clone();
        Lean {
            tc,
            one: wk.one,
            nat: wk.nat_ty,
            bool_: wk.bool_ty,
            tt: wk.bool_true_c,
            ff: wk.bool_false_c,
            zero: wk.nat_zero_c,
            succ: wk.nat_succ_c,
            prop: wk.prop,
        }
    }

    fn c(&mut self, name: &str, levels: &[LevelId]) -> ExprId {
        let n = self.tc.store.name(name);
        self.tc.store.mk_const(n, levels)
    }

    fn c1(&mut self, name: &str) -> ExprId {
        let one = self.one;
        self.c(name, &[one])
    }

    fn c0(&mut self, name: &str) -> ExprId {
        self.c(name, &[])
    }

    fn app(&mut self, f: ExprId, args: &[ExprId]) -> ExprId {
        self.tc.store.mk_apps(f, args)
    }

    fn local(&mut self, name: &str, ty: ExprId) -> ExprId {
        let n = self.tc.store.name(name);
        self.tc.store.mk_local(n, ty, BinderInfo::Default)
    }

    fn implicit(&mut self, name: &str, ty: ExprId) -> ExprId {
        let n = self.tc.store.name(name);
        self.tc.store.mk_local(n, ty, BinderInfo::Implicit)
    }

    fn lam(&mut self, fvs: &[ExprId], body: ExprId) -> ExprId {
        self.tc.store.mk_lambda_fvars(fvs, body)
    }

    fn pi(&mut self, fvs: &[ExprId], body: ExprId) -> ExprId {
        self.tc.store.mk_pi_fvars(fvs, body)
    }

    fn arrow(&mut self, a: ExprId, b: ExprId) -> ExprId {
        self.tc.store.mk_arrow(a, b)
    }

    fn lit(&mut self, n: u64) -> ExprId {
        self.tc.store.mk_nat_lit(crate::nat::Nat::from_u64(n))
    }

    fn succ_of(&mut self, e: ExprId) -> ExprId {
        let s = self.succ;
        self.tc.store.mk_app(s, e)
    }

    /// `e` is well typed.
    fn typed(&mut self, e: ExprId) -> Result<bool> {
        Ok(soft(self.tc.check(e))?.is_some())
    }

    /// `rhs` is well typed and definitionally equal to `lhs`.
    fn eqv(&mut self, lhs: ExprId, rhs: ExprId) -> Result<bool> {
        if !self.typed(rhs)? {
            return Ok(false);
        }
        Ok(soft(self.tc.is_def_eq(lhs, rhs))?.unwrap_or(false))
    }

    fn eq(&mut self, ty: ExprId, a: ExprId, b: ExprId) -> ExprId {
        let eq = self.c1("Eq");
        self.app(eq, &[ty, a, b])
    }

    fn is_true(&mut self, b: ExprId) -> ExprId {
        let (bool_, tt) = (self.bool_, self.tt);
        self.eq(bool_, b, tt)
    }

    fn not(&mut self, p: ExprId) -> ExprId {
        let not = self.c0("Not");
        self.app(not, &[p])
    }

    fn le(&mut self, a: ExprId, b: ExprId) -> ExprId {
        let zero = self.tc.store.level_zero();
        let le = self.c("LE.le", &[zero]);
        let (nat, inst) = (self.nat, self.c0("instLENat"));
        self.app(le, &[nat, inst, a, b])
    }

    /// `∀ {q : Prop}, ((b = true → p) → (<no> → ¬p) → q) → q`.
    fn reflect_ty(&mut self, kind: Reflect, p: ExprId, b: ExprId) -> ExprId {
        let prop = self.prop;
        let q = self.implicit("q", prop);
        let bt = self.is_true(b);
        let yes = self.arrow(bt, p);
        let no_cond = match kind {
            Reflect::NotTrue => self.not(bt),
            Reflect::IsFalse => {
                let (bool_, ff) = (self.bool_, self.ff);
                self.eq(bool_, b, ff)
            }
        };
        let np = self.not(p);
        let no = self.arrow(no_cond, np);
        let tail = self.arrow(no, q);
        let k = self.arrow(yes, tail);
        let body = self.arrow(k, q);
        self.pi(&[q], body)
    }

    /// `h : b = true` (or the `false` side) turned into evidence by `H`.
    fn evidence(
        &mut self,
        kind: Reflect,
        p: ExprId,
        b: ExprId,
        big_h: ExprId,
        yes: bool,
        h: ExprId,
    ) -> ExprId {
        let bt = self.is_true(b);
        let yes_ty = self.arrow(bt, p);
        let no_cond = match kind {
            Reflect::NotTrue => self.not(bt),
            Reflect::IsFalse => {
                let (bool_, ff) = (self.bool_, self.ff);
                self.eq(bool_, b, ff)
            }
        };
        let np = self.not(p);
        let no_ty = self.arrow(no_cond, np);
        let h1 = self.local("h1", yes_ty);
        let h2 = self.local("h2", no_ty);
        let pick = if yes { h1 } else { h2 };
        let body = self.app(pick, &[h]);
        let k = self.lam(&[h1, h2], body);
        let goal = if yes { p } else { np };
        self.app(big_h, &[goal, k])
    }

    /// The decision procedure `toDec p b H : Decidable p`.
    fn decision(&mut self, kind: Reflect, p: ExprId, b: ExprId, big_h: ExprId) -> ExprId {
        let dec_p = {
            let d = self.c0("Decidable");
            self.app(d, &[p])
        };
        let is_true = self.c0("Decidable.isTrue");
        let is_false = self.c0("Decidable.isFalse");
        let bt = self.is_true(b);
        let h = self.local("h", bt);
        let ev = self.evidence(kind, p, b, big_h, true, h);
        let then_body = self.app(is_true, &[p, ev]);
        let then_ = self.lam(&[h], then_body);
        let no_cond = match kind {
            Reflect::NotTrue => self.not(bt),
            Reflect::IsFalse => {
                let (bool_, ff) = (self.bool_, self.ff);
                self.eq(bool_, b, ff)
            }
        };
        let hn = self.local("h", no_cond);
        let ev = self.evidence(kind, p, b, big_h, false, hn);
        let else_body = self.app(is_false, &[p, ev]);
        let else_ = self.lam(&[hn], else_body);
        match kind {
            Reflect::NotTrue => {
                let dite = self.c1("dite");
                let inst = {
                    let i = self.c0("instDecidableEqBool");
                    let tt = self.tt;
                    self.app(i, &[b, tt])
                };
                self.app(dite, &[dec_p, bt, inst, then_, else_])
            }
            Reflect::IsFalse => {
                let bool_ = self.bool_;
                let b2 = self.local("b'", bool_);
                let eqb = self.eq(bool_, b, b2);
                let mbody = self.arrow(eqb, dec_p);
                let motive = self.lam(&[b2], mbody);
                let rec = self.c1("Bool.rec");
                let refl = {
                    let r = self.c1("Eq.refl");
                    self.app(r, &[bool_, b])
                };
                self.app(rec, &[motive, else_, then_, b, refl])
            }
        }
    }

    /// A closed proof of `¬(false = true)`.
    fn false_ne_true(&mut self) -> ExprId {
        let (bool_, tt, ff, prop) = (self.bool_, self.tt, self.ff, self.prop);
        let ft = self.eq(bool_, ff, tt);
        let h = self.local("h", ft);
        let bb = self.local("b", bool_);
        let fb = self.eq(bool_, ff, bb);
        let hh = self.local("e", fb);
        let w = self.local("_", bool_);
        let to_prop = self.lam(&[w], prop);
        let ff_eq = self.eq(bool_, ff, ff);
        let falsity = self.c0("False");
        let rec = self.c1("Bool.rec");
        let pick = self.app(rec, &[to_prop, ff_eq, falsity, bb]);
        let motive = self.lam(&[bb, hh], pick);
        let refl = {
            let r = self.c1("Eq.refl");
            self.app(r, &[bool_, ff])
        };
        let eq_rec = {
            let zero = self.tc.store.level_zero();
            let one = self.one;
            self.c("Eq.rec", &[zero, one])
        };
        let body = self.app(eq_rec, &[bool_, ff, motive, refl, tt, h]);
        self.lam(&[h], body)
    }

    /// `dite` and `ite` on `toDec p b H` take the branch `b` selects.
    fn pin_branches(&mut self, kind: Reflect) -> Result<bool> {
        let (nat, prop, bool_) = (self.nat, self.prop, self.bool_);
        let p = self.local("p", prop);
        let np = self.not(p);
        let dite = self.c1("dite");
        let ite = self.c1("ite");
        for yes in [true, false] {
            let b = if yes { self.tt } else { self.ff };
            let rty = self.reflect_ty(kind, p, b);
            let big_h = self.local("H", rty);
            let dec = self.decision(kind, p, b, big_h);
            let at = self.arrow(p, nat);
            let a = self.local("a", at);
            let et = self.arrow(np, nat);
            let e = self.local("e", et);
            let lhs = self.app(dite, &[nat, p, dec, a, e]);
            ensure!(self.typed(lhs)?);
            let proof_arg = if yes {
                let refl = {
                    let r = self.c1("Eq.refl");
                    let tt = self.tt;
                    self.app(r, &[bool_, tt])
                };
                self.evidence(kind, p, b, big_h, true, refl)
            } else {
                let arg = match kind {
                    Reflect::NotTrue => self.false_ne_true(),
                    Reflect::IsFalse => {
                        let r = self.c1("Eq.refl");
                        let ff = self.ff;
                        self.app(r, &[bool_, ff])
                    }
                };
                self.evidence(kind, p, b, big_h, false, arg)
            };
            let rhs = self.app(if yes { a } else { e }, &[proof_arg]);
            ensure!(self.eqv(lhs, rhs)?);
            let ty = {
                let one = self.one;
                self.tc.store.mk_sort(one)
            };
            let alpha = self.local("α", ty);
            let t = self.local("t", alpha);
            let f = self.local("f", alpha);
            let lhs = self.app(ite, &[alpha, p, dec, t, f]);
            ensure!(self.typed(lhs)?);
            ensure!(self.eqv(lhs, if yes { t } else { f })?);
        }
        Ok(true)
    }

    /// `dec n m` is `toDec (rel n m) (test n m) pf` for Lean's evidence lemmas.
    fn pin_decision(&mut self, kind: Reflect) -> Result<bool> {
        let nat = self.nat;
        let n = self.local("n", nat);
        let m = self.local("m", nat);
        let (dec, test, rel, yes, no) = match kind {
            Reflect::NotTrue => (
                "Nat.decLe",
                "Nat.ble",
                self.le(n, m),
                "Nat.le_of_ble_eq_true",
                "Nat.not_le_of_not_ble_eq_true",
            ),
            Reflect::IsFalse => (
                "Nat.decEq",
                "Nat.beq",
                self.eq(nat, n, m),
                "Nat.eq_of_beq_eq_true",
                "Nat.ne_of_beq_eq_false",
            ),
        };
        let b = {
            let t = self.c0(test);
            self.app(t, &[n, m])
        };
        let prop = self.prop;
        let q = self.implicit("q", prop);
        let bt = self.is_true(b);
        let yes_ty = self.arrow(bt, rel);
        let no_cond = match kind {
            Reflect::NotTrue => self.not(bt),
            Reflect::IsFalse => {
                let (bool_, ff) = (self.bool_, self.ff);
                self.eq(bool_, b, ff)
            }
        };
        let nrel = self.not(rel);
        let no_ty = self.arrow(no_cond, nrel);
        let tail = self.arrow(no_ty, q);
        let kty = self.arrow(yes_ty, tail);
        let k = self.local("k", kty);
        let yes_pf = {
            let c = self.c0(yes);
            self.app(c, &[n, m])
        };
        let no_pf = {
            let c = self.c0(no);
            self.app(c, &[n, m])
        };
        let body = self.app(k, &[yes_pf, no_pf]);
        let pf = self.lam(&[q, k], body);
        let rhs = self.decision(kind, rel, b, pf);
        let lhs = {
            let d = self.c0(dec);
            self.app(d, &[n, m])
        };
        self.eqv(lhs, rhs)
    }

    fn pin(&mut self, kind: Reflect) -> Result<bool> {
        Ok(self.pin_decision(kind)? && self.pin_branches(kind)?)
    }

    /// `dite`/`ite` on `instDecidableEqBool c true` select by `c` itself.
    fn pin_bool(&mut self) -> Result<bool> {
        let (nat, bool_) = (self.nat, self.bool_);
        let dite = self.c1("dite");
        let ite = self.c1("ite");
        let inst = self.c0("instDecidableEqBool");
        for yes in [true, false] {
            let c = if yes { self.tt } else { self.ff };
            let ct = self.is_true(c);
            let nct = self.not(ct);
            let at = self.arrow(ct, nat);
            let a = self.local("a", at);
            let et = self.arrow(nct, nat);
            let e = self.local("e", et);
            let tt = self.tt;
            let dec = self.app(inst, &[c, tt]);
            let lhs = self.app(dite, &[nat, ct, dec, a, e]);
            ensure!(self.typed(lhs)?);
            let rhs = if yes {
                let r = self.c1("Eq.refl");
                let refl = self.app(r, &[bool_, tt]);
                self.app(a, &[refl])
            } else {
                let ne = self.false_ne_true();
                self.app(e, &[ne])
            };
            ensure!(self.eqv(lhs, rhs)?);
            let ty = {
                let one = self.one;
                self.tc.store.mk_sort(one)
            };
            let alpha = self.local("α", ty);
            let t = self.local("t", alpha);
            let f = self.local("f", alpha);
            let lhs = self.app(ite, &[alpha, ct, dec, t, f]);
            ensure!(self.typed(lhs)?);
            ensure!(self.eqv(lhs, if yes { t } else { f })?);
        }
        Ok(true)
    }

    /// `@dite Nat (rel x y) (dec x y) (fun _ => a) (fun _ => e)`, with `a`
    /// and `e` built under a binder for the evidence.
    fn nat_dite(
        &mut self,
        kind: Reflect,
        x: ExprId,
        y: ExprId,
        then_: &mut dyn FnMut(&mut Self, ExprId) -> ExprId,
        else_: &mut dyn FnMut(&mut Self, ExprId) -> ExprId,
    ) -> ExprId {
        let nat = self.nat;
        let (rel, dec) = match kind {
            Reflect::NotTrue => (self.le(x, y), self.c0("Nat.decLe")),
            Reflect::IsFalse => (self.eq(nat, x, y), self.c0("Nat.decEq")),
        };
        let dec = self.app(dec, &[x, y]);
        let h = self.local("h", rel);
        let a = then_(self, h);
        let a = self.lam(&[h], a);
        let nrel = self.not(rel);
        let hn = self.local("h", nrel);
        let e = else_(self, hn);
        let e = self.lam(&[hn], e);
        let dite = self.c1("dite");
        self.app(dite, &[nat, rel, dec, a, e])
    }

    fn nat_ite(
        &mut self,
        kind: Reflect,
        ty: ExprId,
        x: ExprId,
        y: ExprId,
        t: ExprId,
        e: ExprId,
    ) -> ExprId {
        let nat = self.nat;
        let (rel, dec) = match kind {
            Reflect::NotTrue => (self.le(x, y), self.c0("Nat.decLe")),
            Reflect::IsFalse => (self.eq(nat, x, y), self.c0("Nat.decEq")),
        };
        let dec = self.app(dec, &[x, y]);
        let ite = self.c1("ite");
        self.app(ite, &[ty, rel, dec, t, e])
    }

    fn bool_dite(&mut self, c: ExprId, t: ExprId, e: ExprId) -> ExprId {
        let nat = self.nat;
        let ct = self.is_true(c);
        let h = self.local("h", ct);
        let a = self.lam(&[h], t);
        let nct = self.not(ct);
        let hn = self.local("h", nct);
        let b = self.lam(&[hn], e);
        let dec = {
            let i = self.c0("instDecidableEqBool");
            let tt = self.tt;
            self.app(i, &[c, tt])
        };
        let dite = self.c1("dite");
        self.app(dite, &[nat, ct, dec, a, b])
    }

    /// The type `∀ (y : Nat), 1 ≤ y → ∀ (fuel x : Nat), x + 1 ≤ fuel → Nat`.
    fn fuel_go_type(&mut self) -> ExprId {
        let nat = self.nat;
        let y = self.local("y", nat);
        let one = {
            let z = self.zero;
            self.succ_of(z)
        };
        let hy_ty = self.le(one, y);
        let hy = self.local("hy", hy_ty);
        let fuel = self.local("fuel", nat);
        let x = self.local("x", nat);
        let sx = self.succ_of(x);
        let h_ty = self.le(sx, fuel);
        let h = self.local("h", h_ty);
        self.pi(&[y, hy, fuel, x, h], nat)
    }

    /// `go y hy (fuel + 1) x h` is `if y ≤ x then step (go y hy fuel (x - y) _) else stop x`.
    fn fuel_step(
        &mut self,
        go: ExprId,
        step: &mut dyn FnMut(&mut Self, ExprId) -> ExprId,
        stop: &mut dyn FnMut(&mut Self, ExprId) -> ExprId,
    ) -> Result<bool> {
        let nat = self.nat;
        let ty = self.fuel_go_type();
        let go_ty = need!(soft(self.tc.infer(go))?);
        ensure!(self.typed(ty)?);
        ensure!(soft(self.tc.is_def_eq(go_ty, ty))?.unwrap_or(false));
        let x = self.local("x", nat);
        let y = self.local("y", nat);
        let one = {
            let z = self.zero;
            self.succ_of(z)
        };
        let hy_ty = self.le(one, y);
        let hy = self.local("hy", hy_ty);
        let fuel = self.local("fuel", nat);
        let sx = self.succ_of(x);
        let sfuel = self.succ_of(fuel);
        let h_ty = self.le(sx, sfuel);
        let h = self.local("h", h_ty);
        let lemma = self.c0("Nat.div_rec_fuel_lemma");
        let sub = self.c0("Nat.sub");
        let rhs = self.nat_dite(
            Reflect::NotTrue,
            y,
            x,
            &mut |s: &mut Self, hle| {
                let rest = s.app(sub, &[x, y]);
                let pf = s.app(lemma, &[x, y, fuel, hy, hle, h]);
                let call = s.app(go, &[y, hy, fuel, rest, pf]);
                step(s, call)
            },
            &mut |s: &mut Self, _| stop(s, x),
        );
        let lhs = self.app(go, &[y, hy, sfuel, x, h]);
        self.eqv(lhs, rhs)
    }

    /// Lean's `Nat.div`: `if 0 < y then Nat.div.go y _ (x + 1) x _ else 0`.
    pub(crate) fn div(&mut self, v: ExprId) -> Result<bool> {
        ensure!(self.pin(Reflect::NotTrue)?);
        let nat = self.nat;
        let go = self.c0("Nat.div.go");
        let x = self.local("x", nat);
        let y = self.local("y", nat);
        let one = {
            let z = self.zero;
            self.succ_of(z)
        };
        let lt_succ = self.c0("Nat.lt_succ_self");
        let zero = self.zero;
        let rhs = self.nat_dite(
            Reflect::NotTrue,
            one,
            y,
            &mut |s: &mut Self, hy| {
                let sx = s.succ_of(x);
                let pf = s.app(lt_succ, &[x]);
                s.app(go, &[y, hy, sx, x, pf])
            },
            &mut |_, _| zero,
        );
        let lhs = self.app(v, &[x, y]);
        ensure!(self.eqv(lhs, rhs)?);
        self.fuel_step(
            go,
            &mut |s: &mut Self, call| s.succ_of(call),
            &mut |_, _| zero,
        )
    }

    /// Lean's `Nat.mod`: `0 % y = 0`, and `(x + 1) % y` through `Nat.modCore.go`.
    pub(crate) fn modulo(&mut self, v: ExprId) -> Result<bool> {
        ensure!(self.pin(Reflect::NotTrue)?);
        let nat = self.nat;
        let go = self.c0("Nat.modCore.go");
        let x = self.local("x", nat);
        let y = self.local("y", nat);
        let zero = self.zero;
        let base = self.app(v, &[zero, x]);
        ensure!(self.eqv(base, zero)?);
        let one = self.succ_of(zero);
        let sx = self.succ_of(x);
        let lt_succ = self.c0("Nat.lt_succ_self");
        let inner = self.nat_dite(
            Reflect::NotTrue,
            one,
            y,
            &mut |s: &mut Self, hy| {
                let ssx = s.succ_of(sx);
                let pf = s.app(lt_succ, &[sx]);
                s.app(go, &[y, hy, ssx, sx, pf])
            },
            &mut |_, _| sx,
        );
        let rhs = self.nat_ite(Reflect::NotTrue, nat, y, sx, inner, sx);
        let lhs = self.app(v, &[sx, y]);
        ensure!(self.eqv(lhs, rhs)?);
        self.fuel_step(go, &mut |_, call| call, &mut |_, x| x)
    }

    fn contains(&self, e: ExprId, fv: ExprId) -> bool {
        self.tc.store.find_expr(e, &mut |_, x| x == fv)
    }

    /// `n` fresh locals for the leading lambdas of `e`, and the body.
    fn open_lams(&mut self, mut e: ExprId, n: usize) -> Option<(Vec<ExprId>, ExprId)> {
        let mut fvs = Vec::new();
        for _ in 0..n {
            match self.tc.store.kind(e) {
                ExprKind::Lam(name, bi, d, b) => {
                    let fv = self.tc.store.mk_local(name, d, bi);
                    e = self.tc.store.instantiate1(b, fv);
                    fvs.push(fv);
                }
                _ => return None,
            }
        }
        Some((fvs, e))
    }

    /// Recognizes `body` (a definition applied to the locals `fvs`) as
    /// `WellFounded.Nat.fix α motive meas F (pack fvs)` with `meas (pack
    /// fvs) ≡ measure`; returns `pack` (over `fvs`) and `F`.
    fn nat_fix(
        &mut self,
        body: ExprId,
        fvs: &[ExprId],
        measure: ExprId,
    ) -> Result<Option<(ExprId, ExprId)>> {
        let e1 = match soft(self.tc.whnf_core(body))? {
            Some(e) => e,
            None => return Ok(None),
        };
        let Some(e2) = self.tc.unfold_head(e1) else {
            return Ok(None);
        };
        let Some(e3) = soft(self.tc.whnf_core(e2))? else {
            return Ok(None);
        };
        let (fix, args) = self.tc.store.app_args(e3);
        let fix_name = self.tc.store.name("WellFounded.Nat.fix");
        if !self.tc.store.is_const_named(fix, fix_name) || args.len() != 5 {
            return Ok(None);
        }
        let (alpha, motive, meas, functional, a0) = (args[0], args[1], args[2], args[3], args[4]);
        for &part in &[alpha, motive, meas, functional] {
            if fvs.iter().any(|&fv| self.contains(part, fv)) {
                return Ok(None);
            }
        }
        let at_a0 = self.app(meas, &[a0]);
        if !soft(self.tc.is_def_eq(at_a0, measure))?.unwrap_or(false) {
            return Ok(None);
        }
        let nat = self.nat;
        let a = self.local("a", alpha);
        let meas_a = self.app(meas, &[a]);
        let Some(meas_ty) = soft(self.tc.check(meas_a))? else {
            return Ok(None);
        };
        if !soft(self.tc.is_def_eq(meas_ty, nat))?.unwrap_or(false) {
            return Ok(None);
        }
        let fix_fn = self.app(fix, &[alpha, motive, meas, functional]);
        let fix_a = self.app(fix_fn, &[a]);
        let Some(u) = self.tc.unfold_head(fix_a) else {
            return Ok(None);
        };
        let Some(u) = soft(self.tc.whnf_core(u))? else {
            return Ok(None);
        };
        let (go, gargs) = self.tc.store.app_args(u);
        let go_name = self.tc.store.name("WellFounded.Nat.fix.go");
        if !self.tc.store.is_const_named(go, go_name)
            || gargs.len() != 7
            || gargs[..4] != [alpha, motive, meas, functional]
            || gargs[5] != a
        {
            return Ok(None);
        }
        let (eager, fuel) = match self.tc.store.kind(gargs[4]) {
            ExprKind::App(eager, fuel) => (eager, fuel),
            _ => return Ok(None),
        };
        if self.tc.store.has_fvar(eager) || self.tc.store.has_loose_bvars(eager) {
            return Ok(None);
        }
        let start = self.succ_of(meas_a);
        if !soft(self.tc.is_def_eq(fuel, start))?.unwrap_or(false) {
            return Ok(None);
        }
        let x = self.local("x", nat);
        let beq = self.c0("Nat.beq");
        let xx = self.app(beq, &[x, x]);
        let ident = self.nat_bool_ite(xx, x, x);
        let eager_x = self.app(eager, &[x]);
        if !self.eqv(eager_x, ident)? {
            return Ok(None);
        }
        if !self.go_steps(go)? {
            return Ok(None);
        }
        let pack = self.lam(fvs, a0);
        Ok(Some((pack, functional)))
    }

    fn nat_bool_ite(&mut self, c: ExprId, t: ExprId, e: ExprId) -> ExprId {
        let nat = self.nat;
        let ct = self.is_true(c);
        let dec = {
            let i = self.c0("instDecidableEqBool");
            let tt = self.tt;
            self.app(i, &[c, tt])
        };
        let ite = self.c1("ite");
        self.app(ite, &[nat, ct, dec, t, e])
    }

    /// `go α motive meas F (t + 1) x h` is `F x (fun y hy => go … t y _)`.
    fn go_steps(&mut self, go: ExprId) -> Result<bool> {
        let head = self.tc.store.app_fn(go);
        let value = need!(self.tc.unfold_head(head));
        let (fvs, body) = need!(self.open_lams(value, 5));
        let (functional, t) = (fvs[3], fvs[4]);
        let (nat_rec, t2) = match self.tc.store.kind(body) {
            ExprKind::App(f, a) => (f, a),
            _ => return Ok(false),
        };
        ensure!(t2 == t && !self.contains(nat_rec, t));
        let st = self.succ_of(t);
        let stepped = self.app(nat_rec, &[st]);
        let stepped = need!(soft(self.tc.whnf_core(stepped))?);
        let (xs, call) = need!(self.open_lams(stepped, 2));
        let (fx, ih) = match self.tc.store.kind(call) {
            ExprKind::App(f, a) => (f, a),
            _ => return Ok(false),
        };
        let expected = self.app(functional, &[xs[0]]);
        ensure!(fx == expected);
        let (ys, inner) = need!(self.open_lams(ih, 2));
        let below = match self.tc.store.kind(inner) {
            ExprKind::App(f, _) => f,
            _ => return Ok(false),
        };
        let expected = self.app(nat_rec, &[t, ys[0]]);
        Ok(below == expected)
    }

    /// `F (pack args) (fun y _ => G y)` for a free `G`, and `G` itself.
    fn probe(
        &mut self,
        functional: ExprId,
        pack: ExprId,
        args: &[ExprId],
    ) -> Result<Option<(ExprId, ExprId)>> {
        let x = self.app(pack, args);
        let Some(x) = soft(self.tc.whnf_core(x))? else {
            return Ok(None);
        };
        let Some(fty) = soft(self.tc.infer(functional))? else {
            return Ok(None);
        };
        let Some(fty) = soft(self.tc.whnf(fty))? else {
            return Ok(None);
        };
        let ExprKind::Pi(_, _, alpha, rest) = self.tc.store.kind(fty) else {
            return Ok(None);
        };
        let rest = self.tc.store.instantiate1(rest, x);
        let Some(rest) = soft(self.tc.whnf(rest))? else {
            return Ok(None);
        };
        let ExprKind::Pi(_, _, ih_ty, _) = self.tc.store.kind(rest) else {
            return Ok(None);
        };
        let ExprKind::Pi(yn, _, y_ty, after_y) = self.tc.store.kind(ih_ty) else {
            return Ok(None);
        };
        let y = self.tc.store.mk_local(yn, y_ty, BinderInfo::Default);
        let after_y = self.tc.store.instantiate1(after_y, y);
        let ExprKind::Pi(hn, _, h_ty, _) = self.tc.store.kind(after_y) else {
            return Ok(None);
        };
        let h = self.tc.store.mk_local(hn, h_ty, BinderInfo::Default);
        let nat = self.nat;
        let w = self.local("y", alpha);
        let g_ty = self.pi(&[w], nat);
        let g = self.local("G", g_ty);
        let gy = self.app(g, &[y]);
        let ih = self.lam(&[y, h], gy);
        let lhs = self.app(functional, &[x, ih]);
        if !self.typed(lhs)? {
            return Ok(None);
        }
        Ok(Some((lhs, g)))
    }

    /// Lean's `Nat.gcd`: `if m = 0 then n else gcd (n % m) m`, by well-founded recursion on `m`.
    pub(crate) fn gcd(&mut self, v: ExprId) -> Result<bool> {
        ensure!(self.pin(Reflect::IsFalse)?);
        ensure!(self.pin_bool()?);
        let nat = self.nat;
        let m = self.local("m", nat);
        let n = self.local("n", nat);
        let body = self.app(v, &[m, n]);
        let (pack, functional) = need!(self.nat_fix(body, &[m, n], m)?);
        let m2 = self.local("m", nat);
        let n2 = self.local("n", nat);
        let (lhs, g) = need!(self.probe(functional, pack, &[m2, n2])?);
        let zero = self.zero;
        let modc = self.c0("Nat.mod");
        let rhs = self.nat_dite(
            Reflect::IsFalse,
            m2,
            zero,
            &mut |_, _| n2,
            &mut |s: &mut Self, _| {
                let r = s.app(modc, &[n2, m2]);
                let next = s.app(pack, &[r, m2]);
                s.app(g, &[next])
            },
        );
        self.eqv(lhs, rhs)
    }

    /// Lean's `Nat.bitwise f`, by well-founded recursion on its first argument.
    pub(crate) fn bitwise(&mut self, v: ExprId) -> Result<bool> {
        ensure!(self.pin(Reflect::IsFalse)?);
        ensure!(self.pin_bool()?);
        let (nat, bool_) = (self.nat, self.bool_);
        let bb = self.arrow(bool_, bool_);
        let fty = self.arrow(bool_, bb);
        let f = self.local("f", fty);
        let n = self.local("n", nat);
        let m = self.local("m", nat);
        let body = self.app(v, &[f, n, m]);
        let (pack, functional) = need!(self.nat_fix(body, &[n, m], n)?);
        let n2 = self.local("n", nat);
        let m2 = self.local("m", nat);
        let (lhs, g) = need!(self.probe(functional, pack, &[n2, m2])?);
        let (zero, tt, ff) = (self.zero, self.tt, self.ff);
        let one = self.lit(1);
        let two = self.lit(2);
        let (divc, modc, addc) = (self.c0("Nat.div"), self.c0("Nat.mod"), self.c0("Nat.add"));
        let bit = |s: &mut Self, x: ExprId| {
            let r = s.app(modc, &[x, two]);
            s.nat_ite(Reflect::IsFalse, bool_, r, one, tt, ff)
        };
        let rhs = self.nat_dite(
            Reflect::IsFalse,
            n2,
            zero,
            &mut |s: &mut Self, _| {
                let c = s.app(f, &[ff, tt]);
                s.bool_dite(c, m2, zero)
            },
            &mut |s: &mut Self, _| {
                s.nat_dite(
                    Reflect::IsFalse,
                    m2,
                    zero,
                    &mut |s: &mut Self, _| {
                        let c = s.app(f, &[tt, ff]);
                        s.bool_dite(c, n2, zero)
                    },
                    &mut |s: &mut Self, _| {
                        let hn = s.app(divc, &[n2, two]);
                        let hm = s.app(divc, &[m2, two]);
                        let next = s.app(pack, &[hn, hm]);
                        let r = s.app(g, &[next]);
                        let rr = s.app(addc, &[r, r]);
                        let rr1 = s.succ_of(rr);
                        let b1 = bit(s, n2);
                        let b2 = bit(s, m2);
                        let c = s.app(f, &[b1, b2]);
                        s.bool_dite(c, rr1, rr)
                    },
                )
            },
        );
        self.eqv(lhs, rhs)
    }

    /// `Nat.land`, `Nat.lor`, or `Nat.xor` as `Nat.bitwise g` for the right `g`.
    pub(crate) fn bitwise_op(&mut self, op: NameId, v: ExprId) -> Result<bool> {
        let wk = self.tc.store.wk.clone();
        let bitwise = self.tc.store.name("Nat.bitwise");
        let ExprKind::App(head, g) = self.tc.store.kind(v) else {
            return Ok(false);
        };
        ensure!(
            self.tc.store.is_const_named(head, bitwise) && self.tc.store.app_num_args(head) == 0
        );
        ensure!(matches!(self.tc.store.kind(head), ExprKind::Const(_, ls) if ls == wk.no_levels));
        let (bool_, tt, ff) = (self.bool_, self.tt, self.ff);
        let b = self.local("b", bool_);
        let cases: Vec<(ExprId, ExprId, ExprId)> = if op == wk.nat_land {
            vec![(ff, b, ff), (tt, b, b)]
        } else if op == wk.nat_lor {
            vec![(ff, b, b), (tt, b, tt)]
        } else {
            vec![(ff, ff, ff), (tt, ff, tt), (ff, tt, tt), (tt, tt, ff)]
        };
        for (x, y, r) in cases {
            let lhs = self.app(g, &[x, y]);
            ensure!(self.typed(lhs)?);
            ensure!(self.eqv(lhs, r)?);
        }
        Ok(true)
    }
}
