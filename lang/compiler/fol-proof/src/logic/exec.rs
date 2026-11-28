//! Exec `fun`s called from clauses, modelled for the bridge from their
//! reflected definitions (plan section 5.9).
//!
//! For a reflected `f : P1 -> .. -> Pn -> out R E`:
//!
//! - `f::col : C1 -> .. -> Cn -> C` is the value `f` returns on column
//!   values, read out of the `opt` when `R` is `opt T`, and a default where
//!   it does not return; each `int` argument reaches `f` through `Int64.chk`,
//!   so an out-of-range input breaks;
//! - `f::dom : C1 -> .. -> Cn -> prp` holds exactly where `f` returns, and
//!   returns a value rather than `nil` when `R` is `opt T`.
//!
//! The engine's implementation evaluates the same reflected definition in a
//! snapshot of the session; its answers are only proposals the kernel checks.

use std::sync::{Arc, Mutex};

use fol_kernel::{BinderInfo, ExprId, ExprKind};
use fol_logic::{ColumnType, FunctionSig, Functions, IntType, Value};

use super::FunctionModel;
use crate::engine::{with_big_stack, Engine, Fail, Fuel, FR};
use crate::error::{ProofError, ProofErrorKind};
use crate::reflect::eval::Value as ExecValue;
use crate::reflect::ReflectedFn;
use crate::session::Session;

/// `|i64::MIN|` and `i64::MAX`, the bounds `Int64.chk` checks against.
const INT64_MIN_ABS: u128 = 9_223_372_036_854_775_808;
const INT64_MAX: u128 = 9_223_372_036_854_775_807;

/// The reduction steps the engine's evaluation of one call may take.
const ENGINE_CALL_FUEL: u64 = 1 << 28;

impl Engine {
    fn int_bound(&mut self, magnitude: u128, negative: bool) -> ExprId {
        let n = fol_kernel::Nat::parse_decimal(&magnitude.to_string())
            .unwrap_or_else(fol_kernel::Nat::zero);
        let lit = self.k.store.mk_nat_lit(n);
        let of_nat = self.rconst("Int.ofNat");
        let v = self.app(of_nat, &[lit]);
        if negative {
            let neg = self.rconst("Int.neg");
            self.app(neg, &[v])
        } else {
            v
        }
    }

    /// The kernel type a reflected parameter or result has for a column.
    fn exec_col_type(&mut self, col: ColumnType) -> Option<ExprId> {
        Some(match col {
            ColumnType::Int(IntType::I64) => self.rconst("Int64"),
            ColumnType::Int(_) => return None,
            other => self.col_model(other),
        })
    }

    /// `f(xs..)` as an outcome, every `int` argument checked by `Int64.chk`.
    fn exec_outcome(
        &mut self,
        f: &ReflectedFn,
        sig: &FunctionSig,
        xs: &[ExprId],
    ) -> FR<(ExprId, ExprId, ExprId)> {
        let c = self.cnst(f.kernel, &[]);
        let mut ty = self.infer(c)?;
        let mut args = Vec::new();
        let mut checks = Vec::new();
        for (i, col) in sig.params.iter().enumerate() {
            let ExprKind::Pi(_, _, d, b) = self.k.store.kind(ty) else {
                return Err(Fail::msg(format!(
                    "`{}` takes {i} parameters, a clause passes {}",
                    f.fol_name,
                    sig.params.len()
                )));
            };
            let want = self.exec_col_type(*col).ok_or_else(|| {
                Fail::msg(format!(
                    "parameter {} of `{}` is a {col} column, which reflection has no model for",
                    i + 1,
                    f.fol_name
                ))
            })?;
            if !self.unify(d, want)? {
                return Err(Fail::msg(format!(
                    "parameter {} of `{}` is `{}`, a clause passes a {col} column",
                    i + 1,
                    f.fol_name,
                    self.show(d)
                )));
            }
            let arg = if matches!(col, ColumnType::Int(_)) {
                let le = self.cnst(self.n.int_le, &[]);
                let lo = self.int_bound(INT64_MIN_ABS, true);
                let hi = self.int_bound(INT64_MAX, false);
                let lo_ty = self.app(le, &[lo, xs[i]]);
                let hi_ty = self.app(le, &[xs[i], hi]);
                let h1 = self.mk_local("h1", lo_ty, BinderInfo::Default);
                let h2 = self.mk_local("h2", hi_ty, BinderInfo::Default);
                checks.push((xs[i], h1, h2));
                let mk = self.rconst("Int64.mk");
                self.app(mk, &[xs[i], h1, h2])
            } else {
                xs[i]
            };
            ty = self.k.store.instantiate1(b, arg);
            args.push(arg);
        }
        let (r, e) = self
            .peel_out(ty)
            .ok_or_else(|| Fail::msg(format!("`{}` is not a reflected routine", f.fol_name)))?;
        let mut o = self.app(c, &args);
        for (x, h1, h2) in checks.into_iter().rev() {
            let k = self.k.store.mk_lambda_fvars(&[h1, h2], o);
            let chk = self.rconst("Int64.chk");
            o = self.app(chk, &[r, e, x, k]);
        }
        Ok((o, r, e))
    }

    /// Declares `f::col` and `f::dom` for a clause-callable `f`.
    pub(crate) fn exec_model(&mut self, f: &ReflectedFn, sig: &FunctionSig) -> FR<FunctionModel> {
        let mut xs = Vec::new();
        for (i, col) in sig.params.iter().enumerate() {
            let ty = self.col_model(*col);
            xs.push(self.mk_local(&format!("x{i}"), ty, BinderInfo::Default));
        }
        let (o, r, e) = self.exec_outcome(f, sig, &xs)?;
        let scalar = self.exec_col_type(sig.result).ok_or_else(|| {
            Fail::msg(format!(
                "`{}` returns a {} column, which reflection has no model for",
                f.fol_name, sig.result
            ))
        })?;
        let want = if sig.optional {
            let opt = self.rconst("opt");
            self.app(opt, &[scalar])
        } else {
            scalar
        };
        if !self.unify(r, want)? {
            return Err(Fail::msg(format!(
                "`{}` returns `{}`, a clause reads {}",
                f.fol_name,
                self.show(r),
                if sig.optional {
                    format!("an `opt` of a {} column", sig.result)
                } else {
                    format!("a {} column", sig.result)
                }
            )));
        }
        let col = self.col_model(sig.result);
        let fallback = self.value_model(&match sig.result {
            ColumnType::Int(_) => Value::Int(0),
            ColumnType::Bol => Value::Bol(false),
            ColumnType::Chr => Value::Chr('\0'),
            ColumnType::Str => Value::str(""),
        });
        let x = self.mk_local("x", scalar, BinderInfo::Default);
        let got = if matches!(sig.result, ColumnType::Int(_)) {
            let int64 = self.k.store.name("Int64");
            self.k.store.mk_proj(int64, 0, x)
        } else {
            x
        };
        let on_value = self.k.store.mk_lambda_fvars(&[x], got);
        let on_ret = if sig.optional {
            self.opt_case(scalar, col, fallback, on_value)
        } else {
            on_value
        };
        let er = self.mk_local("e", e, BinderInfo::Default);
        let on_rpt = self.k.store.mk_lambda_fvars(&[er], fallback);
        let out_ty = self.app_out(r, e);
        let w = self.mk_local("o", out_ty, BinderInfo::Default);
        let motive = self.k.store.mk_lambda_fvars(&[w], col);
        let rec = self.rconst1("out.rec");
        let body = self.app(rec, &[r, e, motive, on_ret, on_rpt, fallback, o]);
        let value = self.k.store.mk_lambda_fvars(&xs, body);
        let mut value_ty = col;
        for x in xs.iter().rev() {
            let d = self.infer(*x)?;
            value_ty = self.k.store.mk_arrow(d, value_ty);
        }
        let col_name = self.k.store.name_append(f.kernel, "col");
        self.exec_define(col_name, value_ty, value, &f.fol_name)?;

        let returns = if sig.optional {
            let bool_ty = self.bool_ty();
            let ff = self.cnst(self.n.bool_false, &[]);
            let is_som = self.rconst("opt.is_som");
            let v = self.mk_local("v", r, BinderInfo::Default);
            let som = self.app(is_som, &[scalar, v]);
            let on_ret = self.k.store.mk_lambda_fvars(&[v], som);
            let er = self.mk_local("e", e, BinderInfo::Default);
            let on_rpt = self.k.store.mk_lambda_fvars(&[er], ff);
            let motive = self.k.store.mk_lambda_fvars(&[w], bool_ty);
            self.app(rec, &[r, e, motive, on_ret, on_rpt, ff, o])
        } else {
            let is_ret = self.rconst("out.is_ret");
            self.app(is_ret, &[r, e, o])
        };
        let held = self.bool_to_prop(returns)?;
        let dom_value = self.k.store.mk_lambda_fvars(&xs, held);
        let cols: Vec<ColumnType> = sig.params.clone();
        let dom_ty = self.pred_model(&cols);
        let dom_name = self.k.store.name_append(f.kernel, "dom");
        self.exec_define(dom_name, dom_ty, dom_value, &f.fol_name)?;
        let model = FunctionModel {
            value: crate::names::fol_path(&self.render_name(col_name)),
            defined: Some(crate::names::fol_path(&self.render_name(dom_name))),
        };
        if let Some(fp) = self.globals.fingerprints.get(&f.fol_name).copied() {
            self.globals.fingerprints.insert(model.value.clone(), fp);
        }
        Ok(model)
    }

    /// `fun v: opt T => opt.rec v` with `fallback` for `nil` and `on_value`
    /// for a value, at result type `col`.
    fn opt_case(&mut self, t: ExprId, col: ExprId, fallback: ExprId, on_value: ExprId) -> ExprId {
        let opt = self.rconst("opt");
        let opt_t = self.app(opt, &[t]);
        let v = self.mk_local("v", opt_t, BinderInfo::Default);
        let any = self.mk_local("_", opt_t, BinderInfo::Default);
        let motive = self.k.store.mk_lambda_fvars(&[any], col);
        let rec = self.rconst1("opt.rec");
        let body = self.app(rec, &[t, motive, fallback, on_value, v]);
        self.k.store.mk_lambda_fvars(&[v], body)
    }

    fn app_out(&mut self, r: ExprId, e: ExprId) -> ExprId {
        let out = self.rconst("out");
        self.app(out, &[r, e])
    }

    fn exec_define(
        &mut self,
        name: fol_kernel::NameId,
        ty: ExprId,
        value: ExprId,
        what: &str,
    ) -> FR<()> {
        if self.k.env.contains(name) {
            return Err(Fail::msg(format!(
                "`{}` is already declared",
                crate::names::fol_path(&self.render_name(name))
            )));
        }
        let h = self.height_of(value);
        self.add_decl(
            fol_kernel::Declaration::Definition {
                name,
                level_params: Vec::new(),
                ty,
                value,
                hints: fol_kernel::Hints::Regular(h),
            },
            crate::engine::kernel_limits(crate::engine::DEFAULT_FUEL),
        )
        .map_err(|e| Fail::msg(format!("the model of `{what}` was refused: {e}")))
    }

    /// The column value `f` returns on `args`, by kernel evaluation.
    fn exec_eval(&mut self, f: &ReflectedFn, args: &[Value]) -> Option<Value> {
        let mut terms = Vec::new();
        for a in args {
            let input = match a {
                Value::Int(i) => ExecValue::Int(*i),
                Value::Bol(b) => ExecValue::Bool(*b),
                Value::Chr(c) => ExecValue::Chr(*c),
                Value::Str(s) => ExecValue::Str(s.to_string()),
            };
            terms.push(self.value_term(&input).ok()?);
        }
        let c = self.cnst(f.kernel, &[]);
        let call = self.app(c, &terms);
        let saved = self.fuel;
        self.fuel = Fuel::new(ENGINE_CALL_FUEL);
        let value = self.exec_returned(call);
        self.fuel = saved;
        let value = match value? {
            ExecValue::Opt(inner) => *inner?,
            other => other,
        };
        match value {
            ExecValue::Int(i) => Some(Value::Int(i)),
            ExecValue::Bool(b) => Some(Value::Bol(b)),
            ExecValue::Chr(c) => Some(Value::Chr(c)),
            ExecValue::Str(s) => Some(Value::str(&s)),
            _ => None,
        }
    }

    /// The value `call` returns, when it reduces to `out.ret`.
    fn exec_returned(&mut self, call: ExprId) -> Option<ExecValue> {
        let w = self.whnf(call).ok()?;
        let (head, args) = self.k.store.app_args(w);
        let ret = self.k.store.name("out.ret");
        if !self.k.store.is_const_named(head, ret) || args.len() != 3 {
            return None;
        }
        self.read_value(args[2]).ok()
    }
}

impl Session {
    /// Declares the kernel model of a reflected exec `fun` a clause calls
    /// with signature `sig`: `f::col` and its domain `f::dom`.
    pub fn model_exec_function(
        &mut self,
        f: &ReflectedFn,
        sig: &FunctionSig,
    ) -> Result<FunctionModel, ProofError> {
        let engine = &mut self.engine;
        with_big_stack(move || engine.exec_model(f, sig)).map_err(|e| ProofError {
            decl: f.fol_name.clone(),
            span: crate::pre::Span::default(),
            kind: ProofErrorKind::NotReflectable {
                construct: format!("clause call of `{}`", f.fol_name),
                message: e.text(),
            },
        })
    }
}

/// The engine's implementation of `funs` (by `FunId`): kernel evaluation of
/// each reflected definition in `snapshot`, a session that holds them.
pub fn exec_engine(
    snapshot: Arc<Mutex<Session>>,
    funs: Vec<ReflectedFn>,
) -> Arc<dyn Fn() -> Functions + Send + Sync> {
    let shared = snapshot;
    let funs = Arc::new(funs);
    Arc::new(move || {
        let mut table = Functions::new();
        for i in 0..funs.len() {
            let shared = shared.clone();
            let funs = funs.clone();
            table.push(move |args: &[Value]| {
                let mut s = shared.lock().ok()?;
                s.engine.exec_eval(&funs[i], args)
            });
        }
        table
    })
}
