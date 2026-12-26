//! Kernel evaluation of reflected routines on concrete inputs, for the
//! differential harness: the outcome the reflected definition predicts.

use fol_kernel::{ExprId, ExprKind, Nat};

use super::ReflectedFn;
use crate::engine::{with_big_stack, Engine};

/// A concrete exec value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Int(i128),
    Bool(bool),
    Chr(char),
    Str(String),
    Unit,
    Record(Vec<Value>),
    Entry(String, Option<Box<Value>>),
    List(Vec<Value>),
    Opt(Option<Box<Value>>),
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Int(v) => write!(f, "{v}"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Chr(c) => write!(f, "{c}"),
            Value::Str(s) => write!(f, "{s}"),
            Value::Unit => write!(f, "()"),
            Value::Record(vs) | Value::List(vs) => {
                let parts: Vec<String> = vs.iter().map(|v| v.to_string()).collect();
                write!(f, "{{{}}}", parts.join(", "))
            }
            Value::Entry(v, None) => write!(f, "{v}"),
            Value::Entry(v, Some(p)) => write!(f, "{v}({p})"),
            Value::Opt(None) => write!(f, "nil"),
            Value::Opt(Some(v)) => write!(f, "{v}"),
        }
    }
}

/// The three outcomes of a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ret(Value),
    Rpt(Value),
    Brk,
}

impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Outcome::Ret(v) => write!(f, "returns {v}"),
            Outcome::Rpt(v) => write!(f, "reports {v}"),
            Outcome::Brk => write!(f, "breaks"),
        }
    }
}

impl Engine {
    fn name_is(&self, e: ExprId, n: &str) -> bool {
        match self.k.store.const_name(e) {
            Some(c) => self.k.store.render_name(c) == n,
            None => false,
        }
    }

    /// The kernel term of an input value.
    pub fn value_term(&mut self, v: &Value) -> Result<ExprId, String> {
        match v {
            Value::Int(i) => {
                let int64 = self.n.int64;
                self.width_literal(int64, *i < 0, i.unsigned_abs())
                    .ok_or_else(|| format!("{i} does not fit `int`"))
            }
            Value::Bool(b) => Ok(self.cnst(
                if *b {
                    self.n.bool_true
                } else {
                    self.n.bool_false
                },
                &[],
            )),
            Value::Chr(c) => {
                let n = self.k.store.mk_nat_lit(Nat::from_u64(*c as u64));
                let mk = self.k.store.name("Char.mk");
                let mk = self.k.store.mk_const(mk, &[]);
                Ok(self.app(mk, &[n]))
            }
            Value::Str(s) => Ok(self.k.store.mk_str_lit(s)),
            Value::Unit => {
                let mk = self.k.store.name("unt.mk");
                Ok(self.k.store.mk_const(mk, &[]))
            }
            other => Err(format!("inputs of the shape {other} are not supported")),
        }
    }

    pub(crate) fn eval_nat_value(&mut self, e: ExprId) -> Result<u128, String> {
        let w = self.whnf(e).map_err(|f| f.text())?;
        match self.k.store.kind(w) {
            ExprKind::NatLit(n) => self
                .k
                .store
                .nat(n)
                .to_string()
                .parse::<u128>()
                .map_err(|_| "a natural does not fit 128 bits".to_string()),
            _ if self.k.store.is_const_named(w, self.n.nat_zero) => Ok(0),
            _ => {
                let (f, args) = self.k.store.app_args(w);
                if self.k.store.is_const_named(f, self.n.nat_succ) && args.len() == 1 {
                    return self
                        .eval_nat_value(args[0])?
                        .checked_add(1)
                        .ok_or_else(|| "a natural does not fit 128 bits".to_string());
                }
                Err(format!("`{}` is not a numeral", self.show(w)))
            }
        }
    }

    pub(crate) fn int_value(&mut self, e: ExprId) -> Result<i128, String> {
        let w = self.whnf(e).map_err(|f| f.text())?;
        let (f, args) = self.k.store.app_args(w);
        if self.k.store.is_const_named(f, self.n.int_of_nat) && args.len() == 1 {
            let n = self.eval_nat_value(args[0])?;
            return i128::try_from(n)
                .map_err(|_| "an integer does not fit signed 128 bits".to_string());
        }
        if self.k.store.is_const_named(f, self.n.int_neg_succ) && args.len() == 1 {
            let n = self.eval_nat_value(args[0])?;
            let signed = i128::try_from(n)
                .map_err(|_| "an integer does not fit signed 128 bits".to_string())?;
            return signed
                .checked_neg()
                .and_then(|v| v.checked_sub(1))
                .ok_or_else(|| "an integer does not fit signed 128 bits".to_string());
        }
        Err(format!("`{}` is not an integer", self.show(w)))
    }

    /// Reads a kernel value back.
    pub fn read_value(&mut self, e: ExprId) -> Result<Value, String> {
        let w = self.whnf(e).map_err(|f| f.text())?;
        let (f, args) = self.k.store.app_args(w);
        let width_mk = self
            .k
            .store
            .const_name(f)
            .and_then(|c| self.find(c))
            .and_then(|c| c.as_constructor())
            .is_some_and(|c| self.n.width(c.induct).is_some());
        if width_mk && args.len() == 3 {
            return Ok(Value::Int(self.int_value(args[0])?));
        }
        if let ExprKind::StrLit(s) = self.k.store.kind(w) {
            return Ok(Value::Str(self.k.store.str(s).to_string()));
        }
        if self.name_is(f, "Char.mk") && args.len() == 1 {
            let n = self.eval_nat_value(args[0])?;
            return u32::try_from(n)
                .ok()
                .and_then(char::from_u32)
                .map(Value::Chr)
                .ok_or_else(|| "not a character".to_string());
        }
        if self.name_is(f, "String.mk") && args.len() == 1 {
            if let Value::List(cs) = self.read_value(args[0])? {
                let s: String = cs
                    .into_iter()
                    .filter_map(|c| match c {
                        Value::Chr(c) => Some(c),
                        _ => None,
                    })
                    .collect();
                return Ok(Value::Str(s));
            }
        }
        if self.k.store.is_const_named(w, self.n.bool_true) {
            return Ok(Value::Bool(true));
        }
        if self.k.store.is_const_named(w, self.n.bool_false) {
            return Ok(Value::Bool(false));
        }
        if self.name_is(w, "unt.mk") || self.name_is(w, "rel.Unit.unit") {
            return Ok(Value::Unit);
        }
        if self.name_is(f, "opt.non") {
            return Ok(Value::Opt(None));
        }
        if self.name_is(f, "opt.som") && args.len() == 2 {
            return Ok(Value::Opt(Some(Box::new(self.read_value(args[1])?))));
        }
        if self.k.store.is_const_named(f, self.n.list_nil) {
            return Ok(Value::List(Vec::new()));
        }
        if self.k.store.is_const_named(f, self.n.list_cons) && args.len() == 3 {
            let h = self.read_value(args[1])?;
            let t = self.read_value(args[2])?;
            let mut out = vec![h];
            if let Value::List(rest) = t {
                out.extend(rest);
            }
            return Ok(Value::List(out));
        }
        if let Some(c) = self.k.store.const_name(f) {
            if let Some(info) = self.find(c).and_then(|i| i.as_constructor()) {
                let is_struct = matches!(
                    self.globals.info.get(&info.induct),
                    Some(crate::engine::GlobalKind::Type {
                        structure: true,
                        ..
                    })
                );
                let np = info.num_params as usize;
                let mut vs = Vec::new();
                for &a in &args[np.min(args.len())..] {
                    vs.push(self.read_value(a)?);
                }
                if !is_struct {
                    let full = self.k.store.render_name(c);
                    let variant = full.rsplit('.').next().unwrap_or(&full).to_string();
                    let payload = vs.into_iter().next().map(Box::new);
                    return Ok(Value::Entry(variant, payload));
                }
                return Ok(Value::Record(vs));
            }
        }
        Err(format!("`{}` is not a value", self.show(w)))
    }

    /// The element type `T` of `ty` when it is `C T`.
    fn element_type(&mut self, ty: ExprId) -> Result<ExprId, String> {
        let w = self.whnf(ty).map_err(|f| f.text())?;
        let (_, args) = self.k.store.app_args(w);
        args.first()
            .copied()
            .ok_or_else(|| format!("`{}` has no element type", self.show(w)))
    }

    /// The kernel term of an input value at type `ty`: a record is built with
    /// its structure's constructor, field by field, a list with `List.cons`,
    /// and an optional with `opt.som` or `opt.non`.
    pub fn value_term_at(&mut self, v: &Value, ty: ExprId) -> Result<ExprId, String> {
        let fields = match v {
            Value::List(items) => {
                let elem = self.element_type(ty)?;
                let z = self.k.store.level_zero();
                let nil = self.k.store.mk_const(self.n.list_nil, &[z]);
                let cons = self.k.store.mk_const(self.n.list_cons, &[z]);
                let mut acc = self.app(nil, &[elem]);
                for item in items.iter().rev() {
                    let x = self.value_term_at(item, elem)?;
                    acc = self.app(cons, &[elem, x, acc]);
                }
                return Ok(acc);
            }
            Value::Opt(o) => {
                let elem = self.element_type(ty)?;
                return match o {
                    Some(x) => {
                        let x = self.value_term_at(x, elem)?;
                        let som = self.k.store.name("opt.som");
                        let som = self.k.store.mk_const(som, &[]);
                        Ok(self.app(som, &[elem, x]))
                    }
                    None => {
                        let non = self.k.store.name("opt.non");
                        let non = self.k.store.mk_const(non, &[]);
                        Ok(self.app(non, &[elem]))
                    }
                };
            }
            Value::Record(fields) => fields,
            Value::Int(i) => {
                let w = self.whnf(ty).map_err(|f| f.text())?;
                return match self.k.store.const_name(w) {
                    Some(k) if self.n.width(k).is_some() => self
                        .width_literal(k, *i < 0, i.unsigned_abs())
                        .ok_or_else(|| format!("{i} does not fit `{}`", self.show(w))),
                    Some(k) if k == self.n.int => {
                        if *i >= 0 {
                            let nat = Nat::parse_decimal(&(*i as u128).to_string())
                                .unwrap_or_else(Nat::zero);
                            let n = self.k.store.mk_nat_lit(nat);
                            let of_nat = self.cnst(self.n.int_of_nat, &[]);
                            Ok(self.app(of_nat, &[n]))
                        } else {
                            let nat = Nat::parse_decimal(&((-1 - *i) as u128).to_string())
                                .unwrap_or_else(Nat::zero);
                            let n = self.k.store.mk_nat_lit(nat);
                            let neg_succ = self.cnst(self.n.int_neg_succ, &[]);
                            Ok(self.app(neg_succ, &[n]))
                        }
                    }
                    Some(k) if k == self.n.nat => {
                        if *i < 0 {
                            return Err(format!("{i} does not fit `Nat`"));
                        }
                        let nat =
                            Nat::parse_decimal(&(*i as u128).to_string()).unwrap_or_else(Nat::zero);
                        Ok(self.k.store.mk_nat_lit(nat))
                    }
                    _ => self.value_term(v),
                };
            }
            Value::Unit => {
                let w = self.whnf(ty).map_err(|f| f.text())?;
                if self.name_is(w, "rel.Unit") {
                    let mk = self.k.store.name("rel.Unit.unit");
                    return Ok(self.k.store.mk_const(mk, &[]));
                }
                return self.value_term(v);
            }
            _ => return self.value_term(v),
        };
        let w = self.whnf(ty).map_err(|f| f.text())?;
        let (head, params) = self.k.store.app_args(w);
        let ctor = self
            .k
            .store
            .const_name(head)
            .and_then(|ind| self.find(ind))
            .and_then(|i| i.as_inductive())
            .filter(|i| i.ctors.len() == 1)
            .map(|i| i.ctors[0]);
        let Some(ctor) = ctor else {
            return Err(format!("`{}` is not a record type", self.show(w)));
        };
        let c = self.cnst(ctor, &[]);
        let mut c = self.app(c, &params);
        let mut cty = self.infer(c).map_err(|f| f.text())?;
        for fv in fields {
            let t = self.whnf(cty).map_err(|f| f.text())?;
            let (d, b) = match self.k.store.kind(t) {
                ExprKind::Pi(_, _, d, b) => (d, b),
                _ => return Err(format!("too many fields for `{}`", self.show(w))),
            };
            let a = self.value_term_at(fv, d)?;
            c = self.app(c, &[a]);
            cty = self.k.store.instantiate1(b, a);
        }
        Ok(c)
    }

    /// The outcome the kernel computes for `f(inputs)`.
    pub fn eval_reflected(&mut self, f: &ReflectedFn, inputs: &[Value]) -> Result<Outcome, String> {
        self.eval_reflected_with(f, inputs, &mut crate::engine::Fuel::new(u64::MAX / 32))
    }

    /// Evaluates a call and takes the steps of its reduction from `fuel`.
    pub(crate) fn eval_reflected_with(
        &mut self,
        f: &ReflectedFn,
        inputs: &[Value],
        fuel: &mut crate::engine::Fuel,
    ) -> Result<Outcome, String> {
        let c = self.cnst(f.kernel, &[]);
        let mut fty = self.infer(c).map_err(|f| f.text())?;
        let mut args = Vec::new();
        for v in inputs {
            let t = self.whnf(fty).map_err(|f| f.text())?;
            let (d, b) = match self.k.store.kind(t) {
                ExprKind::Pi(_, _, d, b) => (d, b),
                _ => return Err("too many inputs".to_string()),
            };
            let a = self.value_term_at(v, d)?;
            args.push(a);
            fty = self.k.store.instantiate1(b, a);
        }
        let call = self.app(c, &args);
        std::mem::swap(&mut self.fuel, fuel);
        let r = self.read_outcome(call);
        std::mem::swap(&mut self.fuel, fuel);
        r
    }

    pub(crate) fn read_outcome(&mut self, call: ExprId) -> Result<Outcome, String> {
        let w = self.whnf(call).map_err(|f| f.text())?;
        let (f, args) = self.k.store.app_args(w);
        if self.name_is(f, "out.ret") && args.len() == 3 {
            return Ok(Outcome::Ret(self.read_value(args[2])?));
        }
        if self.name_is(f, "out.rpt") && args.len() == 3 {
            return Ok(Outcome::Rpt(self.read_value(args[2])?));
        }
        if self.name_is(f, "out.brk") {
            return Ok(Outcome::Brk);
        }
        Err(format!(
            "the call did not reduce to an outcome: `{}`",
            self.show(w)
        ))
    }
}

/// [`Engine::eval_reflected`] on a big stack.
pub fn eval(e: &mut Engine, f: &ReflectedFn, inputs: &[Value]) -> Result<Outcome, String> {
    with_big_stack(|| e.eval_reflected(f, inputs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;

    #[test]
    fn eval_nat_and_int_reject_128bit_overflows() {
        let mut session = Session::new().expect("session");
        let e = &mut session.engine;

        let u128_max_expr =
            e.k.store
                .mk_nat_lit(Nat::parse_decimal(&u128::MAX.to_string()).unwrap());
        assert_eq!(e.eval_nat_value(u128_max_expr).unwrap(), u128::MAX);

        let succ = e.cnst(e.n.nat_succ, &[]);
        let u128_overflow = e.app(succ, &[u128_max_expr]);
        assert!(e.eval_nat_value(u128_overflow).is_err());

        let two_127 = (i128::MAX as u128) + 1;
        let two_127_expr =
            e.k.store
                .mk_nat_lit(Nat::parse_decimal(&two_127.to_string()).unwrap());
        let of_nat = e.cnst(e.n.int_of_nat, &[]);
        let pos_overflow = e.app(of_nat, &[two_127_expr]);
        assert!(e.int_value(pos_overflow).is_err());

        let neg_succ = e.cnst(e.n.int_neg_succ, &[]);
        let neg_overflow = e.app(neg_succ, &[two_127_expr]);
        assert!(e.int_value(neg_overflow).is_err());

        let i128_max_nat =
            e.k.store
                .mk_nat_lit(Nat::parse_decimal(&(i128::MAX as u128).to_string()).unwrap());
        let i128_min_expr = e.app(neg_succ, &[i128_max_nat]);
        assert_eq!(e.int_value(i128_min_expr).unwrap(), i128::MIN);
    }
}
