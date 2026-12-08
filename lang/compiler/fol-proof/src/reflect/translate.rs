//! The CFG-to-term translation: symbolic execution of the lowered routine in
//! continuation-passing style, one kernel term per path suffix, with each join
//! outside every loop translated once and shared.

use std::collections::{BTreeMap, BTreeSet};

use fol_intrinsics::intrinsic_by_id;
use fol_kernel::{BinderInfo, Declaration, ExprId, ExprKind, Hints, NameId, Nat};
use fol_lower::{
    LoweredBinaryOp, LoweredBlockId, LoweredInstrKind, LoweredLocalId, LoweredOperand,
    LoweredRoutine, LoweredTerminator, LoweredType, LoweredTypeId, LoweredUnaryOp,
    LoweredWorkspace,
};

use super::cfg::{analyse, Cfg};
use super::types::kernel_type;
use super::{ReflectError, ReflectOptions, ReflectState, ReflectedFn, ReflectedLoop};
use crate::engine::{kernel_limits, Engine, GlobalKind, DEFAULT_FUEL};
use crate::pre::Span;
use crate::scope::{Alias, LocalKind, Scope};
use crate::widths::Width;

/// The model definitions `lia` unfolds when it splits a goal about reflected
/// code: the outcome and carrier combinators, and every width's checked forms.
pub fn model_constants() -> &'static [String] {
    static NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut out: Vec<String> = [
            "out.then",
            "out.catch",
            "out.holds",
            "out.reports",
            "out.is_ret",
            "out.is_brk",
            "opt.bind",
            "opt.is_som",
            "res.bind",
            "res.bind_err",
            "res.is_err",
            "List.get_opt",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for w in crate::widths::all() {
            for m in ["chk", "nz", "nov", "min", "max", "fit"] {
                out.push(w.name(m));
            }
        }
        out
    })
}

type Env = BTreeMap<LoweredLocalId, ExprId>;
type R<T> = Result<T, ReflectError>;

struct CtxEntry {
    fvar: ExprId,
    name: String,
    kind: LocalKind,
}

/// A loop whose body is being translated.
struct Active {
    header: LoweredBlockId,
    blocks: BTreeSet<LoweredBlockId>,
    state: Vec<LoweredLocalId>,
    comps: Vec<ExprId>,
    rec: ExprId,
    measure: ExprId,
    ordinal: usize,
    /// Context length at the loop's entry: its obligations see only what follows.
    mark: usize,
}

struct Tx<'a> {
    e: &'a mut Engine,
    ws: &'a LoweredWorkspace,
    st: &'a mut ReflectState,
    opts: &'a ReflectOptions,
    routine: &'a LoweredRoutine,
    path: String,
    kname: NameId,
    cfg: Cfg,
    r_ty: ExprId,
    e_ty: ExprId,
    ctx: Vec<CtxEntry>,
    active: Vec<Active>,
    loops: Vec<ReflectedLoop>,
    /// Joins in scope: the bound local and the locals passed to it.
    joins: BTreeMap<LoweredBlockId, (ExprId, Vec<LoweredLocalId>)>,
    join_names: BTreeSet<NameId>,
}

/// `String.utf8_len`: the UTF-8 byte length of a string, `.len` on `str`.
const UTF8_LEN: &str = "String.utf8_len";

/// The generic parameters a routine is reflected over: those of its generic
/// receiver `Box[T]`, or of the generic type a default body is supplied for.
fn routine_generics(
    ws: &LoweredWorkspace,
    routine: &LoweredRoutine,
    supplied_for: Option<LoweredTypeId>,
    path: &str,
) -> R<Vec<String>> {
    let Some(receiver) = supplied_for.or(routine.receiver_type) else {
        return Ok(Vec::new());
    };
    if super::generic_record(ws, receiver).is_none()
        || !super::types::has_generic(ws.type_table(), receiver)
    {
        return Ok(Vec::new());
    }
    super::types::instance_generics(ws, receiver).ok_or_else(|| {
        ReflectError::new(
            path,
            "generic receiver",
            "a generic receiver is reflectable when its type arguments are its generic parameters",
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn translate(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    opts: &ReflectOptions,
    st: &mut ReflectState,
    _pkg: &fol_lower::LoweredPackage,
    routine: &LoweredRoutine,
    path: &str,
    supplied_for: Option<LoweredTypeId>,
) -> R<ReflectedFn> {
    let generics = routine_generics(ws, routine, supplied_for, path)?;
    let ty1 = {
        let one = e.k.store.wk.one;
        e.k.store.mk_sort(one)
    };
    let vars: Vec<ExprId> = generics
        .iter()
        .map(|n| e.mk_local(n, ty1, BinderInfo::Implicit))
        .collect();
    st.forget_generic(ws.type_table());
    let mark = st.generic_env.len();
    st.generic_env
        .extend(generics.iter().cloned().zip(vars.iter().copied()));
    let r = translate_over(
        e,
        ws,
        opts,
        st,
        routine,
        path,
        supplied_for,
        &generics,
        &vars,
    );
    st.generic_env.truncate(mark);
    st.forget_generic(ws.type_table());
    r
}

/// [`translate`] with the routine's generic parameters bound to `vars`.
#[allow(clippy::too_many_arguments)]
fn translate_over(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    opts: &ReflectOptions,
    st: &mut ReflectState,
    routine: &LoweredRoutine,
    path: &str,
    supplied_for: Option<LoweredTypeId>,
    generics: &[String],
    vars: &[ExprId],
) -> R<ReflectedFn> {
    let sig = routine
        .signature
        .and_then(|s| ws.type_table().get(s).cloned())
        .and_then(|t| match t {
            LoweredType::Routine(r) => Some(r),
            _ => None,
        })
        .ok_or_else(|| {
            ReflectError::new(path, "signature", "the routine has no lowered signature")
        })?;
    if let Some(t) = routine.receiver_type {
        if super::type_path(ws, t).is_none() {
            return Err(ReflectError::new(
                path,
                "receiver",
                "only a receiver of a declared type is reflectable",
            ));
        }
    }
    let segs: Vec<String> = path.split("::").map(str::to_string).collect();
    let kname = e.k.store.name(&crate::names::kernel_path(&segs));
    if e.k.env.contains(kname) {
        return Err(ReflectError::new(
            path,
            "name",
            format!("`{path}` is already declared"),
        ));
    }
    let r_ty = match sig.return_type {
        Some(t) => kernel_type(e, ws, st, path, t)?,
        None => named(e, "unt"),
    };
    let e_ty = match sig.error_type {
        Some(t) => kernel_type(e, ws, st, path, t)?,
        None => named(e, "nvr"),
    };
    let mut tx = Tx {
        e,
        ws,
        st,
        opts,
        routine,
        path: path.to_string(),
        kname,
        cfg: analyse(routine),
        r_ty,
        e_ty,
        ctx: Vec::new(),
        active: Vec::new(),
        loops: Vec::new(),
        joins: BTreeMap::new(),
        join_names: BTreeSet::new(),
    };
    let mut env = Env::new();
    let mut params = Vec::new();
    let mut fvars = Vec::new();
    for (name, &x) in generics.iter().zip(vars) {
        tx.ctx.push(CtxEntry {
            fvar: x,
            name: name.clone(),
            kind: LocalKind::Generic,
        });
        fvars.push(x);
    }
    if let Some(t) = supplied_for {
        let ty = tx.kty(t)?;
        let x = tx.e.mk_local("self", ty, BinderInfo::Default);
        tx.ctx.push(CtxEntry {
            fvar: x,
            name: "self".to_string(),
            kind: LocalKind::Param,
        });
        fvars.push(x);
        params.push(("self".to_string(), t));
    }
    for (i, &p) in routine.params.iter().enumerate() {
        let lt = tx.local_type(p)?;
        let ty = tx.kty(lt)?;
        let name = tx.local_name(p).unwrap_or_else(|| format!("x{i}"));
        let x = tx.e.mk_local(&name, ty, BinderInfo::Default);
        tx.ctx.push(CtxEntry {
            fvar: x,
            name: name.clone(),
            kind: LocalKind::Param,
        });
        env.insert(p, x);
        fvars.push(x);
        params.push((name, lt));
    }
    let body = tx.run(routine.entry_block, 0, &mut env, 0)?;
    let out_ty = tx.out_ty();
    let ty = tx.e.k.store.mk_pi_fvars(&fvars, out_ty);
    let value = tx.e.k.store.mk_lambda_fvars(&fvars, body);
    tx.define(kname, ty, value)?;
    let lhs = {
        let c = tx.e.cnst(kname, &[]);
        tx.e.app(c, &fvars)
    };
    tx.equation(kname, "eq_def", &fvars, out_ty, lhs, body)?;
    let eqn = tx.e.k.store.name_append(kname, "eq_def");
    tx.e.globals.info.insert(
        kname,
        GlobalKind::Fun {
            eqns: vec![eqn],
            recursive: false,
        },
    );
    Ok(ReflectedFn {
        fol_name: path.to_string(),
        kernel: kname,
        routine: routine.id,
        params,
        ret: sig.return_type,
        error: sig.error_type,
        loops: std::mem::take(&mut tx.loops),
        supplied_for,
        type_params: generics.to_vec(),
        instance_of: None,
    })
}

fn named(e: &mut Engine, s: &str) -> ExprId {
    let n = e.k.store.name(s);
    e.k.store.mk_const(n, &[])
}

impl Tx<'_> {
    fn err(&self, construct: impl Into<String>, message: impl Into<String>) -> ReflectError {
        ReflectError::new(&self.path, construct, message)
    }

    fn c(&mut self, s: &str) -> ExprId {
        named(self.e, s)
    }

    fn cl(&mut self, s: &str, levels: &[u64]) -> ExprId {
        let n = self.e.k.store.name(s);
        let ls: Vec<_> = levels
            .iter()
            .map(|&l| self.e.k.store.level_of_u64(l))
            .collect();
        self.e.k.store.mk_const(n, &ls)
    }

    fn app(&mut self, f: ExprId, args: &[ExprId]) -> ExprId {
        self.e.app(f, args)
    }

    fn capp(&mut self, s: &str, args: &[ExprId]) -> ExprId {
        let f = self.c(s);
        self.app(f, args)
    }

    fn out_ty(&mut self) -> ExprId {
        let (r, e) = (self.r_ty, self.e_ty);
        self.capp("out", &[r, e])
    }

    fn brk(&mut self) -> ExprId {
        let (r, e) = (self.r_ty, self.e_ty);
        self.capp("out.brk", &[r, e])
    }

    fn local_type(&self, l: LoweredLocalId) -> R<LoweredTypeId> {
        self.routine
            .locals
            .get(l)
            .and_then(|x| x.type_id)
            .ok_or_else(|| self.err("local", "a local has no lowered type"))
    }

    fn local_name(&self, l: LoweredLocalId) -> Option<String> {
        self.routine
            .locals
            .get(l)
            .and_then(|x| x.name.clone())
            .filter(|n| n != "_" && !n.is_empty())
    }

    fn kty(&mut self, t: LoweredTypeId) -> R<ExprId> {
        kernel_type(self.e, self.ws, self.st, &self.path, t)
    }

    /// The width of an integer type.
    fn width_of(&self, t: LoweredTypeId) -> Option<Width> {
        match self.ws.type_table().get(t) {
            Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Int(w))) => {
                Some(crate::widths::width_for(*w, self.e.pointer_width))
            }
            _ => None,
        }
    }

    /// The width of a local's integer type.
    fn local_width(&self, l: LoweredLocalId) -> R<Width> {
        let t = self.local_type(l)?;
        self.width_of(t)
            .ok_or_else(|| self.err("integer", "the local is not an integer"))
    }

    /// `Char` or `String` when `t` is `chr` or `str`: values compared with `==` only.
    fn eq_only(&self, t: LoweredTypeId) -> Option<&'static str> {
        match self.ws.type_table().get(t) {
            Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Char(_))) => Some("Char"),
            Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Str)) => Some("String"),
            _ => None,
        }
    }

    /// `decide (a == b)` (or its negation) on `chr` or `str`.
    fn eq_decide(&mut self, ty: &str, a: ExprId, b: ExprId, negate: bool) -> ExprId {
        let t = self.c(ty);
        let eq = self.cl("Eq", &[1]);
        let p = self.app(eq, &[t, a, b]);
        let i = self.capp(&format!("{ty}.decEq"), &[a, b]);
        if negate {
            let np = self.capp("Not", &[p]);
            let ni = self.capp("instDecidableNot", &[p, i]);
            self.decide(np, ni)
        } else {
            self.decide(p, i)
        }
    }

    /// The code point of a `chr` term; `Char.mk n` gives `n` directly.
    fn code_point(&mut self, c: ExprId) -> ExprId {
        let (f, args) = self.e.k.store.app_args(c);
        let mk = self.e.k.store.name("Char.mk");
        if self.e.k.store.is_const_named(f, mk) && args.len() == 1 {
            return args[0];
        }
        let ch = self.e.k.store.name("Char");
        self.e.k.store.mk_proj(ch, 0, c)
    }

    /// `decide` of an order comparison of two `chr` values, by code point.
    fn chr_cmp(
        &mut self,
        t: LoweredTypeId,
        op: LoweredBinaryOp,
        a: ExprId,
        b: ExprId,
    ) -> Option<ExprId> {
        if self.eq_only(t) != Some("Char") {
            return None;
        }
        let (rel, x, y) = match op {
            LoweredBinaryOp::Lt => ("lt", a, b),
            LoweredBinaryOp::Le => ("le", a, b),
            LoweredBinaryOp::Gt => ("lt", b, a),
            LoweredBinaryOp::Ge => ("le", b, a),
            _ => return None,
        };
        let (vx, vy) = (self.code_point(x), self.code_point(y));
        let p = self.capp(&format!("Nat.{rel}"), &[vx, vy]);
        let inst = if rel == "lt" {
            self.capp("Nat.decLt", &[vx, vy])
        } else {
            self.capp("Nat.decLe", &[vx, vy])
        };
        Some(self.decide(p, inst))
    }

    /// `String.utf8_len`, declared the first time a routine measures a `str`.
    fn utf8_len(&mut self) -> R<ExprId> {
        let n = self.e.k.store.name(UTF8_LEN);
        if !self.e.k.env.contains(n) {
            let nat = self.c("Nat");
            let chr = self.c("Char");
            let string = self.c("String");
            let boolean = self.c("Bool");
            let c = self.e.mk_local("c", chr, BinderInfo::Default);
            let v = self.code_point(c);
            let bmotive = {
                let w = self.e.mk_local("_", boolean, BinderInfo::Default);
                self.e.k.store.mk_lambda_fvars(&[w], nat)
            };
            let mut width = self.nat_lit(4);
            for (bound, below) in [(65536u128, 3u128), (2048, 2), (128, 1)] {
                let lim = self.nat_lit(bound);
                let at_least = self.capp("Nat.ble", &[lim, v]);
                let small = self.nat_lit(below);
                let rec = self.cl("Bool.rec", &[1]);
                width = self.app(rec, &[bmotive, small, width, at_least]);
            }
            let list = {
                let l = self.cl("List", &[0]);
                self.app(l, &[chr])
            };
            let lmotive = {
                let w = self.e.mk_local("_", list, BinderInfo::Default);
                self.e.k.store.mk_lambda_fvars(&[w], nat)
            };
            let t = self.e.mk_local("t", list, BinderInfo::Default);
            let ih = self.e.mk_local("ih", nat, BinderInfo::Default);
            let step = {
                let sum = self.capp("Nat.add", &[width, ih]);
                self.e.k.store.mk_lambda_fvars(&[c, t, ih], sum)
            };
            let s = self.e.mk_local("s", string, BinderInfo::Default);
            let data = {
                let sn = self.e.k.store.name("String");
                self.e.k.store.mk_proj(sn, 0, s)
            };
            let zero = self.nat_lit(0);
            let rec = self.cl("List.rec", &[1, 0]);
            let body = self.app(rec, &[chr, lmotive, zero, step, data]);
            let value = self.e.k.store.mk_lambda_fvars(&[s], body);
            let ty = self.e.k.store.mk_pi_fvars(&[s], nat);
            self.define(n, ty, value)?;
        }
        Ok(self.e.cnst(n, &[]))
    }

    fn is_bool(&self, t: LoweredTypeId) -> bool {
        matches!(
            self.ws.type_table().get(t),
            Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Bool))
        )
    }

    fn get(&self, env: &Env, l: LoweredLocalId) -> R<ExprId> {
        env.get(&l).copied().ok_or_else(|| {
            self.err(
                "local read",
                format!("local l{} is read before it is assigned", l.0),
            )
        })
    }

    fn define(&mut self, name: NameId, ty: ExprId, value: ExprId) -> R<()> {
        let h = self.e.height_of(value);
        let decl = Declaration::Definition {
            name,
            level_params: Vec::new(),
            ty,
            value,
            hints: Hints::Regular(h),
        };
        self.e
            .add_decl(decl, kernel_limits(DEFAULT_FUEL))
            .map_err(|k| {
                self.err(
                    "definition",
                    format!("the kernel rejected the reflected definition: {k}"),
                )
            })
    }

    /// `name.suffix : all binders, lhs == rhs`, proved by `rfl`.
    fn equation(
        &mut self,
        name: NameId,
        suffix: &str,
        binders: &[ExprId],
        ty: ExprId,
        lhs: ExprId,
        rhs: ExprId,
    ) -> R<()> {
        let refl = self.cl("Eq.refl", &[1]);
        let proof = self.app(refl, &[ty, lhs]);
        self.equation_by(name, suffix, binders, ty, lhs, rhs, proof)
    }

    /// `name.suffix : all binders, lhs == rhs` with the given proof.
    #[allow(clippy::too_many_arguments)]
    fn equation_by(
        &mut self,
        name: NameId,
        suffix: &str,
        binders: &[ExprId],
        ty: ExprId,
        lhs: ExprId,
        rhs: ExprId,
        proof: ExprId,
    ) -> R<()> {
        let eq = self.cl("Eq", &[1]);
        let stmt = self.app(eq, &[ty, lhs, rhs]);
        let t = self.e.k.store.mk_pi_fvars(binders, stmt);
        let v = self.e.k.store.mk_lambda_fvars(binders, proof);
        let n = self.e.k.store.name_append(name, suffix);
        let decl = Declaration::Theorem {
            name: n,
            level_params: Vec::new(),
            ty: t,
            value: v,
        };
        self.e
            .add_decl(decl, kernel_limits(DEFAULT_FUEL))
            .map_err(|k| {
                self.err(
                    "equation",
                    format!("the kernel rejected the equation lemma: {k}"),
                )
            })?;
        self.e
            .globals
            .info
            .insert(n, GlobalKind::Thm { axm: false });
        Ok(())
    }

    // ------------------------------------------------------------------ values

    fn nat_lit(&mut self, v: u128) -> ExprId {
        let n = Nat::parse_decimal(&v.to_string()).unwrap_or_else(Nat::zero);
        self.e.k.store.mk_nat_lit(n)
    }

    fn int_lit(&mut self, v: i128) -> ExprId {
        let m = self.nat_lit(v.unsigned_abs());
        let o = self.capp("Int.ofNat", &[m]);
        if v < 0 {
            self.capp("Int.neg", &[o])
        } else {
            o
        }
    }

    /// The literal `-magnitude` (when `negative`) or `magnitude` at width `w`.
    fn width_lit(&mut self, w: &Width, negative: bool, magnitude: u128) -> R<ExprId> {
        let k = self.e.k.store.name(w.kernel);
        self.e.width_literal(k, negative, magnitude).ok_or_else(|| {
            let sign = if negative { "-" } else { "" };
            self.err(
                "integer literal",
                format!("{sign}{magnitude} does not fit `{}`", w.fol),
            )
        })
    }

    /// The `Int` value of a term at width `w`; `K.mk v _ _` gives `v` directly.
    fn val(&mut self, w: &Width, x: ExprId) -> ExprId {
        let (f, args) = self.e.k.store.app_args(x);
        let k = self.e.k.store.name(w.kernel);
        let mk = self.e.k.store.name_append(k, "mk");
        if self.e.k.store.is_const_named(f, mk) && args.len() == 3 {
            return args[0];
        }
        self.e.k.store.mk_proj(k, 0, x)
    }

    fn decide(&mut self, p: ExprId, inst: ExprId) -> ExprId {
        self.capp("Decidable.decide", &[p, inst])
    }

    fn int_cmp(&mut self, w: &Width, op: LoweredBinaryOp, a: ExprId, b: ExprId) -> Option<ExprId> {
        let (va, vb) = (self.val(w, a), self.val(w, b));
        let (p, i) = match op {
            LoweredBinaryOp::Lt => (
                self.capp("Int.lt", &[va, vb]),
                self.capp("Int.decLt", &[va, vb]),
            ),
            LoweredBinaryOp::Le => (
                self.capp("Int.le", &[va, vb]),
                self.capp("Int.decLe", &[va, vb]),
            ),
            LoweredBinaryOp::Gt => (
                self.capp("Int.lt", &[vb, va]),
                self.capp("Int.decLt", &[vb, va]),
            ),
            LoweredBinaryOp::Ge => (
                self.capp("Int.le", &[vb, va]),
                self.capp("Int.decLe", &[vb, va]),
            ),
            LoweredBinaryOp::Eq | LoweredBinaryOp::Ne => {
                let it = self.c("Int");
                let eq = self.cl("Eq", &[1]);
                let p = self.app(eq, &[it, va, vb]);
                let i = self.capp("Int.decEq", &[va, vb]);
                if op == LoweredBinaryOp::Eq {
                    (p, i)
                } else {
                    let np = self.capp("Not", &[p]);
                    let ni = self.capp("instDecidableNot", &[p, i]);
                    (np, ni)
                }
            }
            _ => return None,
        };
        Some(self.decide(p, i))
    }

    fn bool_eq(&mut self, a: ExprId, b: ExprId, negate: bool) -> ExprId {
        let t = self.c("Bool.true");
        let f = self.c("Bool.false");
        let simple = |x: ExprId| x == t || x == f;
        if !negate && b == t && !simple(a) {
            return a;
        }
        if !negate && a == t && !simple(b) {
            return b;
        }
        let bt = self.c("Bool");
        let eq = self.cl("Eq", &[1]);
        let p = self.app(eq, &[bt, a, b]);
        let i = self.capp("Bool.decEq", &[a, b]);
        if negate {
            let np = self.capp("Not", &[p]);
            let ni = self.capp("instDecidableNot", &[p, i]);
            self.decide(np, ni)
        } else {
            self.decide(p, i)
        }
    }

    fn operand(&mut self, op: &LoweredOperand, ty: LoweredTypeId) -> R<ExprId> {
        match op {
            LoweredOperand::Int(v) if self.width_of(ty).is_some() => {
                let w = self
                    .width_of(ty)
                    .ok_or_else(|| self.err("constant", "no width"))?;
                self.width_lit(&w, *v < 0, v.unsigned_abs())
            }
            LoweredOperand::UInt(v) if self.width_of(ty).is_some() => {
                let w = self
                    .width_of(ty)
                    .ok_or_else(|| self.err("constant", "no width"))?;
                self.width_lit(&w, false, *v)
            }
            LoweredOperand::Bool(b) => Ok(self.c(if *b { "Bool.true" } else { "Bool.false" })),
            LoweredOperand::Char(ch) => {
                let n = self.nat_lit(*ch as u128);
                Ok(self.capp("Char.mk", &[n]))
            }
            LoweredOperand::Str(s) => Ok(self.e.k.store.mk_str_lit(s)),
            other => Err(self.err(
                format!("constant {other:?}"),
                "this constant is not reflectable yet",
            )),
        }
    }

    // ------------------------------------------------------------------ context

    fn push(&mut self, fvar: ExprId, name: &str, kind: LocalKind) {
        self.ctx.push(CtxEntry {
            fvar,
            name: name.to_string(),
            kind,
        });
    }

    fn hyp(&mut self, name: &str, ty: ExprId) -> ExprId {
        let x = self.e.mk_local(name, ty, BinderInfo::Default);
        self.push(x, name, LocalKind::Hyp);
        x
    }

    fn scope(&mut self) -> Scope {
        let mut sc = Scope::new(&[]);
        for c in &self.ctx {
            let ty = self.e.local_type(c.fvar).unwrap_or(c.fvar);
            sc.push(c.fvar, &c.name, ty, c.kind);
        }
        sc
    }

    // ------------------------------------------------------------------ blocks

    fn run(&mut self, b: LoweredBlockId, start: usize, env: &mut Env, depth: usize) -> R<ExprId> {
        let block = self
            .routine
            .blocks
            .get(b)
            .ok_or_else(|| self.err("block", "a block is missing"))?;
        let instrs = block.instructions.clone();
        for (i, &iid) in instrs.iter().enumerate().skip(start) {
            let ins = self
                .routine
                .instructions
                .get(iid)
                .ok_or_else(|| self.err("instruction", "an instruction is missing"))?
                .clone();
            use LoweredInstrKind as K;
            let result = ins.result;
            let rty = match result {
                Some(r) => Some(self.local_type(r)?),
                None => None,
            };
            let value: Option<ExprId> = match &ins.kind {
                K::Const(op) => {
                    let t = rty.ok_or_else(|| self.err("constant", "a constant has no result"))?;
                    Some(self.operand(op, t)?)
                }
                K::LoadLocal { local } => Some(self.get(env, *local)?),
                K::StoreLocal { local, value } => {
                    let v = self.get(env, *value)?;
                    env.insert(*local, v);
                    None
                }
                K::DropLocal { .. } => None,
                K::LoadGlobal { global } => Some(self.global(*global, rty)?),
                K::BinaryOp { op, left, right } => {
                    let lt = self.local_type(*left)?;
                    let a = self.get(env, *left)?;
                    let bv = self.get(env, *right)?;
                    if let Some(w) = self.width_of(lt) {
                        match op {
                            LoweredBinaryOp::Add | LoweredBinaryOp::Sub | LoweredBinaryOp::Mul => {
                                let (va, vb) = (self.val(&w, a), self.val(&w, bv));
                                let f = match op {
                                    LoweredBinaryOp::Add => "Int.add",
                                    LoweredBinaryOp::Sub => "Int.sub",
                                    _ => "Int.mul",
                                };
                                let v = self.capp(f, &[va, vb]);
                                return self.chk(&w, v, result, b, i, env, depth);
                            }
                            LoweredBinaryOp::Div | LoweredBinaryOp::Mod => {
                                return self.divmod(
                                    &w,
                                    *op == LoweredBinaryOp::Mod,
                                    a,
                                    bv,
                                    result,
                                    b,
                                    i,
                                    env,
                                    depth,
                                )
                            }
                            LoweredBinaryOp::Pow => {
                                return Err(self.err(
                                    format!("`**` on {}", w.fol),
                                    "integer power is not reflectable yet",
                                ))
                            }
                            _ => match self.int_cmp(&w, *op, a, bv) {
                                Some(v) => Some(v),
                                None => {
                                    return Err(
                                        self.err(format!("`{op:?}` on int"), "not reflectable")
                                    )
                                }
                            },
                        }
                    } else if let (Some(ty), LoweredBinaryOp::Eq | LoweredBinaryOp::Ne) =
                        (self.eq_only(lt), op)
                    {
                        Some(self.eq_decide(ty, a, bv, *op == LoweredBinaryOp::Ne))
                    } else if let Some(v) = self.chr_cmp(lt, *op, a, bv) {
                        Some(v)
                    } else if self.is_bool(lt) {
                        Some(match op {
                            LoweredBinaryOp::And => self.capp("Bool.and", &[a, bv]),
                            LoweredBinaryOp::Or => self.capp("Bool.or", &[a, bv]),
                            LoweredBinaryOp::Xor => self.capp("Bool.xor", &[a, bv]),
                            LoweredBinaryOp::Eq => self.bool_eq(a, bv, false),
                            LoweredBinaryOp::Ne => self.bool_eq(a, bv, true),
                            other => {
                                return Err(
                                    self.err(format!("`{other:?}` on bol"), "not reflectable")
                                )
                            }
                        })
                    } else {
                        return Err(self.err(
                            format!("`{op:?}` on a {}", self.ws.type_table().render_type(lt)),
                            "not reflectable yet",
                        ));
                    }
                }
                K::UnaryOp { op, operand } => {
                    let a = self.get(env, *operand)?;
                    let t = self.local_type(*operand)?;
                    match op {
                        LoweredUnaryOp::Neg if self.width_of(t).is_some() => {
                            let w = self.local_width(*operand)?;
                            let va = self.val(&w, a);
                            let v = self.capp("Int.neg", &[va]);
                            return self.chk(&w, v, result, b, i, env, depth);
                        }
                        LoweredUnaryOp::Not if self.is_bool(t) => Some(self.capp("Bool.not", &[a])),
                        other => {
                            return Err(self.err(format!("unary `{other:?}`"), "not reflectable"))
                        }
                    }
                }
                K::IntrinsicCall { intrinsic, args } => {
                    let name = intrinsic_by_id(*intrinsic).map(|x| x.name).unwrap_or("?");
                    let vals: Vec<ExprId> =
                        args.iter().map(|a| self.get(env, *a)).collect::<R<_>>()?;
                    let t0 = match args.first() {
                        Some(a) => Some(self.local_type(*a)?),
                        None => None,
                    };
                    let int = t0.and_then(|t| self.width_of(t));
                    let bol = t0.is_some_and(|t| self.is_bool(t));
                    let chr = t0.is_some_and(|t| self.eq_only(t) == Some("Char"));
                    let op = match name {
                        "eq" => Some(LoweredBinaryOp::Eq),
                        "nq" => Some(LoweredBinaryOp::Ne),
                        "lt" => Some(LoweredBinaryOp::Lt),
                        "le" => Some(LoweredBinaryOp::Le),
                        "gt" => Some(LoweredBinaryOp::Gt),
                        "ge" => Some(LoweredBinaryOp::Ge),
                        _ => None,
                    };
                    match (name, op, vals.as_slice()) {
                        ("not", _, [a]) if bol => Some(self.capp("Bool.not", &[*a])),
                        (_, Some(op), [a, c]) if int.is_some() => {
                            let w = int.ok_or_else(|| self.err("comparison", "no width"))?;
                            self.int_cmp(&w, op, *a, *c)
                        }
                        (
                            _,
                            Some(
                                op @ (LoweredBinaryOp::Lt
                                | LoweredBinaryOp::Le
                                | LoweredBinaryOp::Gt
                                | LoweredBinaryOp::Ge),
                            ),
                            [a, c],
                        ) if chr => t0.and_then(|t| self.chr_cmp(t, op, *a, *c)),
                        (_, Some(LoweredBinaryOp::Eq), [a, c]) if bol => {
                            Some(self.bool_eq(*a, *c, false))
                        }
                        (_, Some(LoweredBinaryOp::Ne), [a, c]) if bol => {
                            Some(self.bool_eq(*a, *c, true))
                        }
                        (_, Some(op @ (LoweredBinaryOp::Eq | LoweredBinaryOp::Ne)), [a, c])
                            if t0.and_then(|t| self.eq_only(t)).is_some() =>
                        {
                            let ty = t0.and_then(|t| self.eq_only(t)).unwrap_or("Char");
                            Some(self.eq_decide(ty, *a, *c, op == LoweredBinaryOp::Ne))
                        }
                        _ => {
                            return Err(
                                self.err(format!("`.{name}`"), "this intrinsic is not reflectable")
                            )
                        }
                    }
                }
                K::RuntimeHook {
                    intrinsic,
                    args,
                    error_type,
                } => {
                    let name = intrinsic_by_id(*intrinsic).map(|x| x.name).unwrap_or("?");
                    let vals: Vec<ExprId> =
                        args.iter().map(|a| self.get(env, *a)).collect::<R<_>>()?;
                    let widths = args
                        .iter()
                        .map(|a| self.local_type(*a))
                        .collect::<R<Vec<_>>>()?
                        .iter()
                        .map(|t| self.width_of(*t))
                        .collect::<Option<Vec<Width>>>();
                    let w0 = widths.as_ref().and_then(|ws| ws.first().copied());
                    match (name, vals.as_slice(), w0) {
                        ("min" | "max", [a, c], Some(w)) => {
                            Some(self.capp(&w.name(name), &[*a, *c]))
                        }
                        ("abs", [a], Some(w)) => {
                            let va = self.val(&w, *a);
                            let n = self.capp("Int.nat_abs", &[va]);
                            let v = self.capp("Int.ofNat", &[n]);
                            let rw = self.result_width(result)?;
                            return self.chk(&rw, v, result, b, i, env, depth);
                        }
                        ("widen", [a], Some(w)) => {
                            let v = self.val(&w, *a);
                            let rw = self.result_width(result)?;
                            return self.chk(&rw, v, result, b, i, env, depth);
                        }
                        ("narrow", [a], Some(w)) => {
                            let et = error_type
                                .ok_or_else(|| self.err("`.narrow`", "it reports no error"))?;
                            Some(self.narrow(&w, *a, result, et)?)
                        }
                        ("chr_to_int", [c], _) => {
                            let n = self.code_point(*c);
                            let v = self.capp("Int.ofNat", &[n]);
                            let rw = self.result_width(result)?;
                            return self.chk(&rw, v, result, b, i, env, depth);
                        }
                        ("assert", [c, ..], _) => {
                            let c = *c;
                            return self.assert(c, b, i, env, depth);
                        }
                        _ => {
                            return Err(self.err(
                                format!("`.{name}`"),
                                "this runtime hook is not pure or not reflectable",
                            ))
                        }
                    }
                }
                K::Call {
                    callee,
                    args,
                    error_type,
                } => {
                    let vals: Vec<ExprId> =
                        args.iter().map(|a| self.get(env, *a)).collect::<R<_>>()?;
                    let receiver = match args.first() {
                        Some(a) => Some(self.local_type(*a)?),
                        None => None,
                    };
                    return self.call(
                        *callee,
                        receiver,
                        &vals,
                        error_type.is_some(),
                        result,
                        b,
                        i,
                        env,
                        depth,
                    );
                }
                K::CheckRecoverable { operand } => {
                    let r = self.get(env, *operand)?;
                    let (t, f) = self.res_args(r)?;
                    Some(self.capp("res.is_err", &[t, f, r]))
                }
                K::UnwrapRecoverable { operand } => {
                    let r = self.get(env, *operand)?;
                    let (t, f) = self.res_args(r)?;
                    return self.bind_cps("res.bind", &[t, f], t, r, result, b, i, env, depth);
                }
                K::ExtractRecoverableError { operand } => {
                    let r = self.get(env, *operand)?;
                    let (t, f) = self.res_args(r)?;
                    return self.bind_cps("res.bind_err", &[t, f], f, r, result, b, i, env, depth);
                }
                K::ConstructRecord { type_id, fields } => {
                    self.kty(*type_id)?;
                    let model = self
                        .st
                        .records
                        .get(type_id)
                        .cloned()
                        .ok_or_else(|| self.err("record", "the record type has no model"))?;
                    let mut vals = Vec::new();
                    for f in &model.fields {
                        let l = fields.iter().find(|x| &x.0 == f).ok_or_else(|| {
                            self.err("record literal", format!("field `{f}` is missing"))
                        })?;
                        vals.push(self.get(env, l.1)?);
                    }
                    let c = self.e.cnst(model.ctor, &[]);
                    let c = self.app(c, &model.params);
                    Some(self.app(c, &vals))
                }
                K::FieldAccess { base, field } => {
                    let bt = self.local_type(*base)?;
                    self.kty(bt)?;
                    let model = self.record_of(bt)?;
                    let idx = model
                        .fields
                        .iter()
                        .position(|f| f == field)
                        .ok_or_else(|| self.err("field access", format!("no field `{field}`")))?;
                    let x = self.get(env, *base)?;
                    Some(self.e.k.store.mk_proj(model.ind, idx as u32, x))
                }
                K::ConstructOptional { type_id, value } => {
                    let ot = self.kty(*type_id)?;
                    let inner = self.type_arg(ot)?;
                    Some(match value {
                        Some(v) => {
                            let x = self.get(env, *v)?;
                            self.capp("opt.som", &[inner, x])
                        }
                        None => self.capp("opt.non", &[inner]),
                    })
                }
                K::OptionalHasValue { operand } => {
                    let o = self.get(env, *operand)?;
                    let ot = self.infer(o)?;
                    let inner = self.type_arg(ot)?;
                    Some(self.capp("opt.is_som", &[inner, o]))
                }
                K::UnwrapShell { operand } => {
                    let o = self.get(env, *operand)?;
                    let ot = self.infer(o)?;
                    let inner = self.type_arg(ot)?;
                    return self.bind_cps("opt.bind", &[inner], inner, o, result, b, i, env, depth);
                }
                K::ConstructLinear {
                    type_id, elements, ..
                } => {
                    let lt = self.kty(*type_id)?;
                    let elem = self.type_arg(lt)?;
                    let mut acc = {
                        let nil = self.cl("List.nil", &[0]);
                        self.app(nil, &[elem])
                    };
                    for el in elements.iter().rev() {
                        let x = self.get(env, *el)?;
                        let cons = self.cl("List.cons", &[0]);
                        acc = self.app(cons, &[elem, x, acc]);
                    }
                    Some(acc)
                }
                K::LengthOf { operand } => {
                    let l = self.get(env, *operand)?;
                    let ot = self.local_type(*operand)?;
                    let rw = self.result_width(result)?;
                    if self.eq_only(ot) == Some("String") {
                        let len = self.utf8_len()?;
                        let n = self.app(len, &[l]);
                        let v = self.capp("Int.ofNat", &[n]);
                        return self.chk(&rw, v, result, b, i, env, depth);
                    }
                    let lt = self.infer(l)?;
                    let elem = self.type_arg(lt)?;
                    let len = self.cl("List.len", &[0]);
                    let n = self.app(len, &[elem, l]);
                    let v = self.capp("Int.ofNat", &[n]);
                    return self.chk(&rw, v, result, b, i, env, depth);
                }
                K::IndexAccess { container, index } => {
                    let l = self.get(env, *container)?;
                    let ix = self.get(env, *index)?;
                    let w = self.local_width(*index)?;
                    let vi = self.val(&w, ix);
                    return self.index(l, vi, result, b, i, env, depth);
                }
                other => {
                    return Err(self.err(
                        kind_name(other),
                        "this instruction is not pure or not reflectable",
                    ))
                }
            };
            if let (Some(r), Some(v)) = (result, value) {
                env.insert(r, v);
            }
        }
        self.terminator(b, env, depth)
    }

    fn infer(&mut self, x: ExprId) -> R<ExprId> {
        let t = self.e.infer(x).map_err(|f| self.err("type", f.text()))?;
        self.e.whnf(t).map_err(|f| self.err("type", f.text()))
    }

    /// `T` of `C T` (or `C T F`'s first argument).
    fn type_arg(&mut self, t: ExprId) -> R<ExprId> {
        let (_, args) = self.e.k.store.app_args(t);
        args.first()
            .copied()
            .ok_or_else(|| self.err("type", "a container type has no element type"))
    }

    fn res_args(&mut self, r: ExprId) -> R<(ExprId, ExprId)> {
        let t = self.infer(r)?;
        let (_, args) = self.e.k.store.app_args(t);
        match args.as_slice() {
            [a, b] => Ok((*a, *b)),
            _ => Err(self.err("recoverable value", "expected a recoverable carrier")),
        }
    }

    fn record_of(&mut self, t: LoweredTypeId) -> R<super::RecordModel> {
        let mut cur = t;
        for _ in 0..8 {
            if let Some(m) = self.st.records.get(&cur) {
                return Ok(m.clone());
            }
            match self.ws.type_table().get(cur) {
                Some(LoweredType::Named {
                    package, symbol, ..
                }) => {
                    match self
                        .ws
                        .package(package)
                        .and_then(|p| p.type_decls.get(symbol))
                    {
                        Some(d) => cur = d.runtime_type,
                        None => break,
                    }
                }
                _ => break,
            }
        }
        Err(self.err("field access", "the base is not a reflected record"))
    }

    fn global(&mut self, g: fol_lower::LoweredGlobalId, rty: Option<LoweredTypeId>) -> R<ExprId> {
        for p in self.ws.packages() {
            if let Some(d) = p.global_decls.get(&g) {
                if d.mutable {
                    return Err(self.err(
                        format!("global `{}`", d.name),
                        "a mutable global is not pure",
                    ));
                }
                let ty = rty.unwrap_or(d.type_id);
                return match &d.initializer {
                    Some(fol_lower::LoweredGlobalInit::Operand(op)) => {
                        let op = op.clone();
                        self.operand(&op, ty)
                    }
                    _ => Err(self.err(
                        format!("global `{}`", d.name),
                        "only literal constants are reflectable",
                    )),
                };
            }
        }
        Err(self.err("global", "the global is not in the workspace"))
    }

    // ------------------------------------------------------------------ checked forms

    /// The width of an arithmetic instruction's result local.
    fn result_width(&self, result: Option<LoweredLocalId>) -> R<Width> {
        match result {
            Some(r) => self.local_width(r),
            None => Ok(crate::widths::width(fol_types::IntWidth::I64)),
        }
    }

    /// `K.chk v (fun h1 h2 => rest)` at width `w`, with the result bound to
    /// `K.mk v h1 h2`.
    #[allow(clippy::too_many_arguments)]
    fn chk(
        &mut self,
        w: &Width,
        v: ExprId,
        result: Option<LoweredLocalId>,
        b: LoweredBlockId,
        i: usize,
        env: &mut Env,
        depth: usize,
    ) -> R<ExprId> {
        let mark = self.ctx.len();
        let (lo, hi) = self.e.width_bounds(w);
        let t1 = self.capp("Int.le", &[lo, v]);
        let t2 = self.capp("Int.le", &[v, hi]);
        let h1 = self.hyp("h_lo", t1);
        let h2 = self.hyp("h_hi", t2);
        let x = self.capp(&w.name("mk"), &[v, h1, h2]);
        let mut env2 = env.clone();
        if let Some(r) = result {
            env2.insert(r, x);
        }
        let rest = self.run(b, i + 1, &mut env2, depth);
        self.ctx.truncate(mark);
        let rest = rest?;
        let k = self.e.k.store.mk_lambda_fvars(&[h1, h2], rest);
        let (r, e) = (self.r_ty, self.e_ty);
        Ok(self.capp(&w.name("chk"), &[r, e, v, k]))
    }

    /// `.narrow(a)` from width `from` to the result's width: `res.ok` of the
    /// value when it fits, through `K.fit`, and otherwise `res.err` of the
    /// value as an `int`, which holds every source `int` holds.
    fn narrow(
        &mut self,
        from: &Width,
        a: ExprId,
        result: Option<LoweredLocalId>,
        error_type: LoweredTypeId,
    ) -> R<ExprId> {
        let int = crate::widths::width_for(fol_types::IntWidth::I64, self.e.pointer_width);
        if self.width_of(error_type) != Some(int)
            || !int
                .int
                .contains_range_of_for(from.int, self.e.pointer_width)
        {
            return Err(self.err(
                format!("`.narrow` from `{}`", from.fol),
                "it reports the value wrapped to `int`, which is not reflectable",
            ));
        }
        let to = self.result_width(result)?;
        let t = self.c(to.kernel);
        let et = self.kty(error_type)?;
        let v = self.val(from, a);
        let fit = self.capp(&to.name("fit"), &[v]);
        let res = self.capp("res", &[t, et]);
        let motive = {
            let ot = self.capp("opt", &[t]);
            let w = self.e.mk_local("_", ot, BinderInfo::Default);
            self.e.k.store.mk_lambda_fvars(&[w], res)
        };
        let reported = {
            let (lo, hi) = self.e.width_bounds(&int);
            let (flo, fhi) = self.e.width_bounds(from);
            let k = self.e.k.store.name(from.kernel);
            let below = self.e.k.store.mk_proj(k, 1, a);
            let above = self.e.k.store.mk_proj(k, 2, a);
            let l1 = self.e.decide_le(lo, flo);
            let h1 = self.capp("Int.le_trans", &[lo, flo, v, l1, below]);
            let l2 = self.e.decide_le(fhi, hi);
            let h2 = self.capp("Int.le_trans", &[v, fhi, hi, above, l2]);
            self.capp(&int.name("mk"), &[v, h1, h2])
        };
        let on_non = self.capp("res.err", &[t, et, reported]);
        let on_som = {
            let x = self.e.mk_local("x", t, BinderInfo::Default);
            let ok = self.capp("res.ok", &[t, et, x]);
            self.e.k.store.mk_lambda_fvars(&[x], ok)
        };
        let rec = self.cl("opt.rec", &[1]);
        Ok(self.app(rec, &[t, motive, on_non, on_som, fit]))
    }

    #[allow(clippy::too_many_arguments)]
    fn divmod(
        &mut self,
        w: &Width,
        is_mod: bool,
        a: ExprId,
        bv: ExprId,
        result: Option<LoweredLocalId>,
        b: LoweredBlockId,
        i: usize,
        env: &mut Env,
        depth: usize,
    ) -> R<ExprId> {
        let mark = self.ctx.len();
        let vb = self.val(w, bv);
        let va = self.val(w, a);
        let zero = self.int_lit(0);
        let it = self.c("Int");
        let eq = self.cl("Eq", &[1]);
        let p = self.app(eq, &[it, vb, zero]);
        let np = self.capp("Not", &[p]);
        let hb = self.hyp("h_nz", np);
        let f = if is_mod { "Int.tmod" } else { "Int.tdiv" };
        let v = self.capp(f, &[va, vb]);
        let inner = self.chk(w, v, result, b, i, env, depth);
        self.ctx.truncate(mark);
        let mut inner = inner?;
        let (r, e) = (self.r_ty, self.e_ty);
        if is_mod && w.signed() {
            inner = self.capp(&w.name("nov"), &[r, e, a, bv, inner]);
        }
        let k = self.e.k.store.mk_lambda_fvars(&[hb], inner);
        Ok(self.capp(&w.name("nz"), &[r, e, bv, k]))
    }

    /// `l[vi]` for the `Int` index `vi`.
    #[allow(clippy::too_many_arguments)]
    fn index(
        &mut self,
        l: ExprId,
        vi: ExprId,
        result: Option<LoweredLocalId>,
        b: LoweredBlockId,
        i: usize,
        env: &mut Env,
        depth: usize,
    ) -> R<ExprId> {
        let lt = self.infer(l)?;
        let elem = self.type_arg(lt)?;
        let zero = self.int_lit(0);
        let p = self.capp("Int.le", &[zero, vi]);
        let inst = self.capp("Int.decLe", &[zero, vi]);
        let mark = self.ctx.len();
        let h = self.hyp("h_ix", p);
        let n = self.capp("Int.nat_abs", &[vi]);
        let get = self.capp("List.get_opt", &[elem, l, n]);
        let inner = self.bind_cps("opt.bind", &[elem], elem, get, result, b, i, env, depth);
        self.ctx.truncate(mark);
        let inner = inner?;
        let on_true = self.e.k.store.mk_lambda_fvars(&[h], inner);
        let np = self.capp("Not", &[p]);
        let hn = self.e.mk_local("h_ix", np, BinderInfo::Default);
        let brk = self.brk();
        let on_false = self.e.k.store.mk_lambda_fvars(&[hn], brk);
        Ok(self.dec_rec(p, inst, on_false, on_true))
    }

    /// `C args o (fun x => rest)` for a checked bind combinator.
    #[allow(clippy::too_many_arguments)]
    fn bind_cps(
        &mut self,
        comb: &str,
        targs: &[ExprId],
        xty: ExprId,
        o: ExprId,
        result: Option<LoweredLocalId>,
        b: LoweredBlockId,
        i: usize,
        env: &mut Env,
        depth: usize,
    ) -> R<ExprId> {
        let name = result
            .and_then(|r| self.local_name(r))
            .unwrap_or_else(|| "v".to_string());
        let x = self.e.mk_local(&name, xty, BinderInfo::Default);
        let mark = self.ctx.len();
        self.push(x, &name, LocalKind::Param);
        let mut env2 = env.clone();
        if let Some(r) = result {
            env2.insert(r, x);
        }
        let rest = self.run(b, i + 1, &mut env2, depth);
        self.ctx.truncate(mark);
        let rest = rest?;
        let k = self.e.k.store.mk_lambda_fvars(&[x], rest);
        let (r, e) = (self.r_ty, self.e_ty);
        let mut args = targs.to_vec();
        args.extend([r, e, o, k]);
        Ok(self.capp(comb, &args))
    }

    fn assert(
        &mut self,
        c: ExprId,
        b: LoweredBlockId,
        i: usize,
        env: &mut Env,
        depth: usize,
    ) -> R<ExprId> {
        let brk = self.brk();
        self.split(
            c,
            env,
            depth,
            &mut |me, env, depth| me.run(b, i + 1, env, depth),
            &mut |_, _, _| Ok(brk),
        )
    }

    #[allow(clippy::too_many_arguments)]
    /// A call of `callee`. An instance the kernel has linked to its generic
    /// routine is called as that routine at the instance's type arguments; a
    /// generic routine takes its type arguments from its receiver's type.
    #[allow(clippy::too_many_arguments)]
    fn call(
        &mut self,
        callee: fol_lower::LoweredRoutineId,
        receiver: Option<LoweredTypeId>,
        args: &[ExprId],
        recoverable: bool,
        result: Option<LoweredLocalId>,
        b: LoweredBlockId,
        i: usize,
        env: &mut Env,
        depth: usize,
    ) -> R<ExprId> {
        let f = self
            .st
            .fns
            .values()
            .find(|f| f.routine == callee && f.supplied_for.is_none())
            .cloned()
            .ok_or_else(|| self.err("call", "the callee was not reflected"))?;
        let fc = match &f.instance_of {
            Some((g, targs)) => {
                let c = self.e.cnst(*g, &[]);
                self.app(c, targs)
            }
            None if !f.type_params.is_empty() => {
                let r = receiver.ok_or_else(|| {
                    self.err("call", "a generic routine is called with no receiver")
                })?;
                let targs = super::types::instance_args(self.e, self.ws, self.st, &self.path, r)?;
                let c = self.e.cnst(f.kernel, &[]);
                self.app(c, &targs)
            }
            None => self.e.cnst(f.kernel, &[]),
        };
        let o = self.app(fc, args);
        let ot = self.infer(o)?;
        let (_, oa) = self.e.k.store.app_args(ot);
        let (t, fe) = match oa.as_slice() {
            [t, fe] => (*t, *fe),
            _ => return Err(self.err("call", "the callee's type is not an outcome")),
        };
        if recoverable {
            let res = self.capp("res", &[t, fe]);
            self.bind_cps("out.catch", &[t, fe], res, o, result, b, i, env, depth)
        } else {
            self.bind_cps("out.then", &[t, fe], t, o, result, b, i, env, depth)
        }
    }

    // ------------------------------------------------------------------ control

    fn dec_rec(&mut self, p: ExprId, inst: ExprId, on_false: ExprId, on_true: ExprId) -> ExprId {
        let d = self.capp("Decidable", &[p]);
        let w = self.e.mk_local("_", d, BinderInfo::Default);
        let out = self.out_ty();
        let motive = self.e.k.store.mk_lambda_fvars(&[w], out);
        let rec = self.cl("Decidable.rec", &[1]);
        self.app(rec, &[p, motive, on_false, on_true, inst])
    }

    /// `p` and its instance when `c` is `decide p inst`, and whether `c` negates it.
    fn decide_view(&mut self, c: ExprId) -> Option<(ExprId, ExprId, bool)> {
        let (f, args) = self.e.k.store.app_args(c);
        let dec = self.e.n.decide;
        if self.e.k.store.is_const_named(f, dec) && args.len() == 2 {
            return Some((args[0], args[1], false));
        }
        let not = self.e.n.bool_not;
        if self.e.k.store.is_const_named(f, not) && args.len() == 1 {
            return self.decide_view(args[0]).map(|(p, i, n)| (p, i, !n));
        }
        None
    }

    /// Two continuations under the condition `c`, with its proposition as a hypothesis.
    #[allow(clippy::type_complexity)]
    fn split(
        &mut self,
        c: ExprId,
        env: &Env,
        depth: usize,
        on_true: &mut dyn FnMut(&mut Self, &mut Env, usize) -> R<ExprId>,
        on_false: &mut dyn FnMut(&mut Self, &mut Env, usize) -> R<ExprId>,
    ) -> R<ExprId> {
        let t = self.c("Bool.true");
        let f = self.c("Bool.false");
        if c == t {
            return on_true(self, &mut env.clone(), depth);
        }
        if c == f {
            return on_false(self, &mut env.clone(), depth);
        }
        match self.decide_view(c) {
            Some((p, inst, neg)) => {
                let np = self.capp("Not", &[p]);
                let mark = self.ctx.len();
                let hp = self.hyp("h", p);
                let tp = if neg {
                    on_false(self, &mut env.clone(), depth)
                } else {
                    on_true(self, &mut env.clone(), depth)
                };
                self.ctx.truncate(mark);
                let tp = tp?;
                let hn = self.hyp("h", np);
                let fp = if neg {
                    on_true(self, &mut env.clone(), depth)
                } else {
                    on_false(self, &mut env.clone(), depth)
                };
                self.ctx.truncate(mark);
                let fp = fp?;
                let lt = self.e.k.store.mk_lambda_fvars(&[hp], tp);
                let lf = self.e.k.store.mk_lambda_fvars(&[hn], fp);
                Ok(self.dec_rec(p, inst, lf, lt))
            }
            None => {
                let tp = on_true(self, &mut env.clone(), depth)?;
                let fp = on_false(self, &mut env.clone(), depth)?;
                let bt = self.c("Bool");
                let w = self.e.mk_local("_", bt, BinderInfo::Default);
                let out = self.out_ty();
                let motive = self.e.k.store.mk_lambda_fvars(&[w], out);
                let rec = self.cl("Bool.rec", &[1]);
                Ok(self.app(rec, &[motive, fp, tp, c]))
            }
        }
    }

    /// The terminator of `b`, under the joins bound at `b`: each is
    /// `(fun j => rest) (fun params => body)`, and a jump to it is `j args`.
    fn terminator(&mut self, b: LoweredBlockId, env: &mut Env, depth: usize) -> R<ExprId> {
        let joins = self.cfg.joins_at(b);
        if joins.is_empty() {
            return self.exit(b, env, depth);
        }
        let mut bound = Vec::new();
        let mut result = Ok(());
        for j in &joins {
            match self.join_value(j, env, depth) {
                Ok((x, value)) => {
                    self.joins.insert(j.block, (x, j.params.clone()));
                    bound.push((x, value));
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        let rest = result.and_then(|_| self.exit(b, env, depth));
        for j in &joins {
            self.joins.remove(&j.block);
        }
        let mut rest = rest?;
        for (x, value) in bound.into_iter().rev() {
            let lam = self.e.k.store.mk_lambda_fvars(&[x], rest);
            rest = self.e.k.store.mk_apps(lam, &[value]);
        }
        Ok(rest)
    }

    /// The local standing for join `j` and its value `fun params => body`.
    fn join_value(&mut self, j: &super::cfg::Join, env: &Env, depth: usize) -> R<(ExprId, ExprId)> {
        let name = self
            .e
            .k
            .store
            .name(&format!("join{}", self.join_names.len()));
        self.join_names.insert(name);
        let mut tys = Vec::new();
        for &p in &j.params {
            let lt = self.local_type(p)?;
            tys.push(self.kty(lt)?);
        }
        let mark = self.ctx.len();
        let mut env2 = env.clone();
        let mut xs = Vec::new();
        for (k, (&p, &ty)) in j.params.iter().zip(tys.iter()).enumerate() {
            let name = self.local_name(p).unwrap_or_else(|| format!("v{k}"));
            let x = self.e.mk_local(&name, ty, BinderInfo::Default);
            self.push(x, &name, LocalKind::Param);
            env2.insert(p, x);
            xs.push(x);
        }
        let d = self.depth_for(j.block, depth);
        let body = self.run(j.block, 0, &mut env2, d);
        self.ctx.truncate(mark);
        let body = body?;
        let value = self.e.k.store.mk_lambda_fvars(&xs, body);
        let out = self.out_ty();
        let ty = self.e.k.store.mk_pi_fvars(&xs, out);
        let x = self.e.k.store.mk_local(name, ty, BinderInfo::Default);
        Ok((x, value))
    }

    /// The depth of the innermost active loop that contains `to`.
    fn depth_for(&self, to: LoweredBlockId, depth: usize) -> usize {
        let mut d = depth;
        while d > 0 && !self.active[d - 1].blocks.contains(&to) {
            d -= 1;
        }
        d
    }

    fn exit(&mut self, b: LoweredBlockId, env: &mut Env, depth: usize) -> R<ExprId> {
        let t = self
            .routine
            .blocks
            .get(b)
            .and_then(|x| x.terminator.clone())
            .ok_or_else(|| self.err("block", "a block has no terminator"))?;
        let (r, e) = (self.r_ty, self.e_ty);
        match t {
            LoweredTerminator::Return { value } => {
                let v = match value {
                    Some(v) => self.get(env, v)?,
                    None => self.c("unt.mk"),
                };
                Ok(self.capp("out.ret", &[r, e, v]))
            }
            LoweredTerminator::Report { value } => {
                let v = match value {
                    Some(v) => self.get(env, v)?,
                    None => {
                        return Err(
                            self.err("report", "a report without a value is not reflectable")
                        )
                    }
                };
                Ok(self.capp("out.rpt", &[r, e, v]))
            }
            LoweredTerminator::Panic { .. } | LoweredTerminator::Unreachable => Ok(self.brk()),
            LoweredTerminator::Jump { target } => self.goto(target, env, depth),
            LoweredTerminator::Branch {
                condition,
                then_block,
                else_block,
            } => {
                let c = self.get(env, condition)?;
                self.split(
                    c,
                    env,
                    depth,
                    &mut |me, env, d| me.goto(then_block, env, d),
                    &mut |me, env, d| me.goto(else_block, env, d),
                )
            }
            LoweredTerminator::Switch {
                scrutinee,
                cases,
                default,
            } => self.translate_switch(scrutinee, &cases, default, env, depth),
        }
    }

    fn translate_switch(
        &mut self,
        scrutinee: LoweredLocalId,
        cases: &[(fol_lower::LoweredSwitchCase, LoweredBlockId)],
        default: Option<LoweredBlockId>,
        env: &mut Env,
        depth: usize,
    ) -> R<ExprId> {
        let Some((first, rest)) = cases.split_first() else {
            return match default {
                Some(target) => self.goto(target, env, depth),
                None => Ok(self.brk()),
            };
        };
        let (fol_lower::LoweredSwitchCase::Int(val), target) = first else {
            return Err(self.err("switch", "entry switch reflection is not supported"));
        };
        let scrut_ty = self.local_type(scrutinee)?;
        let width = self
            .width_of(scrut_ty)
            .ok_or_else(|| self.err("switch", "switch scrutinee has no integer width"))?;
        let scrut_val = self.get(env, scrutinee)?;
        let lit = self.width_lit(&width, *val < 0, val.unsigned_abs().into())?;
        let cond = self
            .int_cmp(&width, LoweredBinaryOp::Eq, scrut_val, lit)
            .ok_or_else(|| self.err("switch", "could not compare switch scrutinee"))?;
        let target = *target;
        self.split(
            cond,
            env,
            depth,
            &mut |me, env, d| me.goto(target, env, d),
            &mut |me, env, d| me.translate_switch(scrutinee, rest, default, env, d),
        )
    }

    fn goto(&mut self, to: LoweredBlockId, env: &mut Env, depth: usize) -> R<ExprId> {
        let d = self.depth_for(to, depth);
        if d > 0 && self.active[d - 1].header == to {
            return self.back_edge(d - 1, env);
        }
        if let Some((j, params)) = self.joins.get(&to).cloned() {
            let args = params
                .iter()
                .map(|&p| self.get(env, p))
                .collect::<R<Vec<_>>>()?;
            return Ok(self.e.k.store.mk_apps(j, &args));
        }
        if self.cfg.loop_at(to).is_some() {
            return self.enter_loop(to, env, d);
        }
        self.run(to, 0, env, d)
    }

    // ------------------------------------------------------------------ loops

    fn tuple(&mut self, vals: &[ExprId], tys: &[ExprId]) -> ExprId {
        match vals.len() {
            0 => self.c("unt.mk"),
            1 => vals[0],
            _ => {
                let rest = self.tuple(&vals[1..], &tys[1..]);
                let rty = self.tuple_ty(&tys[1..]);
                let mk = self.cl("Prod.mk", &[0, 0]);
                self.app(mk, &[tys[0], rty, vals[0], rest])
            }
        }
    }

    fn tuple_ty(&mut self, tys: &[ExprId]) -> ExprId {
        match tys.len() {
            0 => self.c("unt"),
            1 => tys[0],
            _ => {
                let rest = self.tuple_ty(&tys[1..]);
                let p = self.cl("Prod", &[0, 0]);
                self.app(p, &[tys[0], rest])
            }
        }
    }

    /// The `k`-th component of a state tuple `s` of `n` components.
    fn component(&mut self, s: ExprId, k: usize, n: usize) -> ExprId {
        if n == 1 {
            return s;
        }
        let prod = self.e.k.store.name("Prod");
        let mut cur = s;
        for _ in 0..k {
            cur = self.e.k.store.mk_proj(prod, 1, cur);
        }
        if k + 1 == n {
            cur
        } else {
            self.e.k.store.mk_proj(prod, 0, cur)
        }
    }

    fn enter_loop(&mut self, header: LoweredBlockId, env: &mut Env, depth: usize) -> R<ExprId> {
        let lp = self
            .cfg
            .loop_at(header)
            .cloned()
            .ok_or_else(|| self.err("loop", "missing loop"))?;
        let state_names: Vec<String> = lp
            .state
            .iter()
            .enumerate()
            .map(|(k, s)| self.local_name(*s).unwrap_or_else(|| format!("s{k}")))
            .collect();
        let measure = self
            .opts
            .measures
            .get(&self.path)
            .and_then(|m| m.get(&lp.ordinal))
            .cloned()
            .ok_or_else(|| {
                self.err(
                    format!("loop {} over ({})", lp.ordinal, state_names.join(", ")),
                    "a loop needs a `[dec = m]` termination measure into `nat` over its state",
                )
            })?;
        let saved = self.ctx.len();
        let mut tys = Vec::new();
        let mut comps = Vec::new();
        for (s, name) in lp.state.iter().zip(state_names.iter()) {
            let lt = self.local_type(*s)?;
            let ty = self.kty(lt)?;
            let x = self.e.mk_local(name, ty, BinderInfo::Default);
            self.push(x, name, LocalKind::Param);
            tys.push(ty);
            comps.push(x);
        }
        let mut env2 = env.clone();
        for (s, &c) in lp.state.iter().zip(comps.iter()) {
            env2.insert(*s, c);
        }
        let m_body = self.elab_measure(&measure, &env2)?;
        let sty = self.tuple_ty(&tys);
        let y = self.e.mk_local("y", sty, BinderInfo::Default);
        let n = comps.len();
        let ycomps: Vec<ExprId> = (0..n).map(|k| self.component(y, k, n)).collect();
        let m_y = self.subst(m_body, &comps, &ycomps);
        let lt = self.capp("Nat.lt", &[m_y, m_body]);
        let out = self.out_ty();
        let arrow = {
            let anon = self.e.k.store.anonymous();
            self.e.k.store.mk_pi(anon, BinderInfo::Default, lt, out)
        };
        let rec_ty = self.e.k.store.mk_pi_fvars(&[y], arrow);
        let rec = self.e.mk_local("rec", rec_ty, BinderInfo::Default);
        self.push(rec, "rec", LocalKind::Hidden);
        let saved_active = self.active.split_off(depth);
        self.active.push(Active {
            header,
            blocks: lp.blocks.clone(),
            state: lp.state.clone(),
            comps: comps.clone(),
            rec,
            measure: m_body,
            ordinal: lp.ordinal,
            mark: saved,
        });
        let body = self.run(header, 0, &mut env2, depth + 1);
        let act = self.active.pop();
        self.active.extend(saved_active);
        let body = body?;
        act.ok_or_else(|| self.err("loop", "loop context lost"))?;
        let captures: Vec<ExprId> = self.ctx[..saved]
            .iter()
            .filter(|c| {
                c.kind == LocalKind::Generic
                    || self.e.mentions(body, c.fvar)
                    || self.e.mentions(m_body, c.fvar)
            })
            .map(|c| c.fvar)
            .collect();
        let capture_names: Vec<String> = self.ctx[..saved]
            .iter()
            .filter(|c| captures.contains(&c.fvar))
            .map(|c| c.name.clone())
            .collect();
        self.ctx.truncate(saved);
        let lname = format!("loop{}", lp.ordinal);
        let kname = self.e.k.store.name_append(self.kname, &lname);
        let s = self.e.mk_local("s", sty, BinderInfo::Default);
        let scomps: Vec<ExprId> = (0..n).map(|k| self.component(s, k, n)).collect();
        let m_s = self.subst(m_body, &comps, &scomps);
        let m_y2 = self.subst(m_y, &comps, &scomps);
        let lt2 = self.capp("Nat.lt", &[m_y2, m_s]);
        let arrow2 = {
            let anon = self.e.k.store.anonymous();
            self.e.k.store.mk_pi(anon, BinderInfo::Default, lt2, out)
        };
        let rec2_ty = self.e.k.store.mk_pi_fvars(&[y], arrow2);
        let rec2 = self.e.mk_local("rec", rec2_ty, BinderInfo::Default);
        let fbody = self.subst(body, &comps, &scomps);
        let fbody = self.e.replace_local_with(fbody, rec, rec2);
        let ff = self.e.k.store.mk_lambda_fvars(&[s, rec2], fbody);
        let x = self.e.mk_local("x", sty, BinderInfo::Default);
        let xcomps: Vec<ExprId> = (0..n).map(|k| self.component(x, k, n)).collect();
        let m_x = self.subst(m_body, &comps, &xcomps);
        let m_fn = self.e.k.store.mk_lambda_fvars(&[x], m_x);
        let a = self.e.mk_local("a", sty, BinderInfo::Default);
        let bb = self.e.mk_local("b", sty, BinderInfo::Default);
        let ma = self.app(m_fn, &[a]);
        let mb = self.app(m_fn, &[bb]);
        let ma = self.e.head_beta(ma);
        let mb = self.e.head_beta(mb);
        let rel_body = self.capp("Nat.lt", &[ma, mb]);
        let rel = self.e.k.store.mk_lambda_fvars(&[a, bb], rel_body);
        let w = self.e.mk_local("_", sty, BinderInfo::Default);
        let motive = self.e.k.store.mk_lambda_fvars(&[w], out);
        let st0 = self.tuple(&comps, &tys);
        let wf = {
            let c = self.cl("wf.measure_wf", &[0]);
            self.app(c, &[sty, m_fn, st0])
        };
        let fix = self.cl("acc_fix", &[1, 1]);
        let value_body = self.app(fix, &[sty, rel, motive, ff, st0, wf]);
        let mut binders = captures.clone();
        binders.extend(comps.iter().copied());
        let ty = self.e.k.store.mk_pi_fvars(&binders, out);
        let value = self.e.k.store.mk_lambda_fvars(&binders, value_body);
        self.define(kname, ty, value)?;
        let lconst = self.e.cnst(kname, &[]);
        let eq_rhs = body;
        let yr = self.e.mk_local("y", sty, BinderInfo::Default);
        let yrc: Vec<ExprId> = (0..n).map(|k| self.component(yr, k, n)).collect();
        let m_yr = self.subst(m_body, &comps, &yrc);
        let hr_ty = self.capp("Nat.lt", &[m_yr, m_body]);
        let hr = self.e.mk_local("h", hr_ty, BinderInfo::Default);
        let mut rargs = captures.clone();
        rargs.extend(yrc);
        let rcall = self.app(lconst, &rargs);
        let rlam = self.e.k.store.mk_lambda_fvars(&[yr, hr], rcall);
        let eq_rhs = self.e.replace_local_with(eq_rhs, rec, rlam);
        let eq_rhs = self.simp(eq_rhs);
        let lhs = self.app(lconst, &binders);
        let inv_y = self.e.mk_local("y", sty, BinderInfo::Default);
        let inv_rel = self.app(rel, &[inv_y, st0]);
        let inv_h = self.e.mk_local("h", inv_rel, BinderInfo::Default);
        let inv = {
            let c = self.cl("Acc.inv", &[1]);
            self.app(c, &[sty, rel, st0, inv_y, wf, inv_h])
        };
        let rec_inv = self.app(fix, &[sty, rel, motive, ff, inv_y, inv]);
        let rec_lam = self.e.k.store.mk_lambda_fvars(&[inv_y, inv_h], rec_inv);
        let mid = self.app(ff, &[st0, rec_lam]);
        let unfold = {
            let c = self.cl("acc_fix_eq", &[1, 1]);
            self.app(c, &[sty, rel, motive, ff, st0, wf])
        };
        let refl = {
            let c = self.cl("Eq.refl", &[1]);
            self.app(c, &[out, mid])
        };
        let proof = {
            let c = self.cl("Eq.trans", &[1]);
            self.app(c, &[out, lhs, mid, eq_rhs, unfold, refl])
        };
        self.equation_by(kname, "eq_unfold", &binders, out, lhs, eq_rhs, proof)?;
        let eqn = self.e.k.store.name_append(kname, "eq_unfold");
        self.e.globals.info.insert(
            kname,
            GlobalKind::Fun {
                eqns: vec![eqn],
                recursive: true,
            },
        );
        let mut params = capture_names;
        params.extend(state_names);
        self.loops.push(ReflectedLoop {
            fol_name: format!("{}::{lname}", self.path),
            kernel: kname,
            ordinal: lp.ordinal,
            params,
        });
        let mut args = captures;
        for s in &lp.state {
            args.push(self.get(env, *s)?);
        }
        Ok(self.app(lconst, &args))
    }

    /// β-reduces and reduces projections of constructors, everywhere in `e`.
    fn simp(&mut self, e: ExprId) -> ExprId {
        let mut memo = BTreeMap::new();
        self.simp_in(e, &mut memo)
    }

    fn simp_in(&mut self, e: ExprId, memo: &mut BTreeMap<ExprId, ExprId>) -> ExprId {
        if let Some(&r) = memo.get(&e) {
            return r;
        }
        let r = self.simp_node(e, memo);
        memo.insert(e, r);
        r
    }

    fn simp_node(&mut self, e: ExprId, memo: &mut BTreeMap<ExprId, ExprId>) -> ExprId {
        match self.e.k.store.kind(e) {
            ExprKind::App(..) => {
                let (f, args) = self.e.k.store.app_args(e);
                let args: Vec<ExprId> = args.iter().map(|&a| self.simp_in(a, memo)).collect();
                if let ExprKind::Lam(n, ..) = self.e.k.store.kind(f) {
                    if self.join_names.contains(&n) {
                        let f2 = self.simp_in(f, memo);
                        return self.e.k.store.mk_apps(f2, &args);
                    }
                    let r = self.app(f, &args);
                    let r = self.e.head_beta(r);
                    return self.simp_in(r, memo);
                }
                let f2 = self.simp_in(f, memo);
                self.app(f2, &args)
            }
            ExprKind::Lam(n, bi, d, b) => {
                let d2 = self.simp_in(d, memo);
                let b2 = self.simp_in(b, memo);
                self.e.k.store.mk_lambda(n, bi, d2, b2)
            }
            ExprKind::Pi(n, bi, d, b) => {
                let d2 = self.simp_in(d, memo);
                let b2 = self.simp_in(b, memo);
                self.e.k.store.mk_pi(n, bi, d2, b2)
            }
            ExprKind::Proj(s, i, x) => {
                let x2 = self.simp_in(x, memo);
                let (f, args) = self.e.k.store.app_args(x2);
                if let Some(c) = self.e.k.store.const_name(f) {
                    if let Some(np) = self
                        .e
                        .find(c)
                        .and_then(|ci| ci.as_constructor())
                        .map(|ci| ci.num_params as usize)
                    {
                        if let Some(&v) = args.get(np + i as usize) {
                            return v;
                        }
                    }
                }
                self.e.k.store.mk_proj(s, i, x2)
            }
            _ => e,
        }
    }

    fn subst(&mut self, e: ExprId, from: &[ExprId], to: &[ExprId]) -> ExprId {
        let mut r = e;
        for (&f, &t) in from.iter().zip(to.iter()) {
            r = self.e.replace_local_with(r, f, t);
        }
        r
    }

    fn elab_measure(&mut self, m: &crate::pre::Term, env: &Env) -> R<ExprId> {
        let mut sc = self.scope();
        for (l, &v) in env {
            if let Some(n) = self.local_name(*l) {
                if sc.lookup(&n).is_none() {
                    sc.aliases.push(Alias { name: n, value: v });
                }
            }
        }
        let nat = self.e.nat_ty();
        let r = self.e.elab_against(&mut sc, m, nat);
        match r {
            Ok(x) => {
                let x = self.e.instantiate(x);
                if self.e.has_unassigned(x) {
                    return Err(self.err("loop measure", "the measure has unsolved parts"));
                }
                Ok(x)
            }
            Err(l) => Err(self.err("loop measure", l.fail.text())),
        }
    }

    fn back_edge(&mut self, idx: usize, env: &mut Env) -> R<ExprId> {
        let (state, comps, rec, measure, ordinal, mark) = {
            let a = &self.active[idx];
            (
                a.state.clone(),
                a.comps.clone(),
                a.rec,
                a.measure,
                a.ordinal,
                a.mark,
            )
        };
        let mut vals = Vec::new();
        let mut tys = Vec::new();
        for s in &state {
            vals.push(self.get(env, *s)?);
            let lt = self.local_type(*s)?;
            tys.push(self.kty(lt)?);
        }
        let next = self.subst(measure, &comps, &vals);
        let next = self.simp(next);
        let goal_ty = self.capp("Nat.lt", &[next, measure]);
        let proof = self.obligation(goal_ty, ordinal, mark)?;
        let st = self.tuple(&vals, &tys);
        let call = self.app(rec, &[st, proof]);

        Ok(call)
    }

    /// Proves a loop's decrease with `lia` in the current path's context.
    fn obligation(&mut self, target: ExprId, ordinal: usize, mark: usize) -> R<ExprId> {
        let mut sc = self.scope();
        let mut k = 0;
        sc.locals.retain(|l| {
            k += 1;
            k > mark || l.kind != LocalKind::Hyp
        });
        let saved_fuel = self.e.fuel;
        self.e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
        let g = self.e.new_goal(sc, target);
        let r = self.e.tac_lia(&g, Span::default());
        self.e.fuel = saved_fuel;
        match r {
            Ok(()) => {
                let p = self.e.instantiate(g.term);
                Ok(self.e.head_beta(p))
            }
            Err(_) => {
                let view = self.e.view_goal(&g);
                Err(self.err(
                    format!("loop {ordinal} measure"),
                    format!(
                        "`lia` could not prove the measure decreases:\n{}",
                        view.render()
                    ),
                ))
            }
        }
    }
}

fn kind_name(k: &LoweredInstrKind) -> String {
    let s = format!("{k:?}");
    s.split([' ', '{', '('])
        .next()
        .unwrap_or("instruction")
        .to_string()
}
