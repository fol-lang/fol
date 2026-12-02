//! Rendering kernel terms and goals back into FOL's ASCII proposition syntax.

use fol_kernel::{BinderInfo, ExprId, ExprKind, LevelKind, NameId};

use crate::engine::{Engine, GlobalKind};
use crate::names::fol_path;

const P_BINDER: u8 = 0;
const P_IFF: u8 = 1;
const P_IMP: u8 = 2;
const P_OR: u8 = 3;
const P_AND: u8 = 4;
const P_NOT: u8 = 5;
const P_REL: u8 = 6;
const P_ADD: u8 = 7;
const P_MUL: u8 = 8;
const P_NEG: u8 = 9;
const P_ATOM: u8 = 10;

struct Render<'e> {
    e: &'e Engine,
    budget: usize,
}

fn paren(s: String, prec: u8, ctx: u8) -> String {
    if prec < ctx {
        format!("({s})")
    } else {
        s
    }
}

impl Render<'_> {
    fn name(&self, n: NameId) -> String {
        fol_path(&self.e.k.store.render_name(n))
    }

    fn bvar_name(names: &[String], i: u32) -> String {
        let k = names.len() as i64 - 1 - i as i64;
        if k >= 0 {
            names[k as usize].clone()
        } else {
            format!("#{i}")
        }
    }

    fn fresh_binder(&self, n: NameId, names: &[String]) -> String {
        let base = self
            .e
            .k
            .store
            .name_last_str(n)
            .filter(|s| !s.is_empty() && *s != "[anonymous]")
            .unwrap_or("x")
            .to_string();
        let mut cand = base.clone();
        let mut i = 1;
        while names.contains(&cand) {
            cand = format!("{base}_{i}");
            i += 1;
        }
        cand
    }

    fn explicit_args(&self, head: ExprId, args: &[ExprId]) -> Vec<ExprId> {
        let s = &self.e.k.store;
        let mut ty = match s.kind(head) {
            ExprKind::Const(n, _) => match self.e.k.env.find(n) {
                Some(info) => info.ty,
                None => return args.to_vec(),
            },
            ExprKind::FVar(id) => match s.local(id) {
                Some(d) => d.ty,
                None => return args.to_vec(),
            },
            _ => return args.to_vec(),
        };
        let mut out = Vec::new();
        for &a in args {
            match s.kind(ty) {
                ExprKind::Pi(_, bi, _, b) => {
                    if bi == BinderInfo::Default {
                        out.push(a);
                    }
                    ty = b;
                }
                _ => out.push(a),
            }
        }
        out
    }

    fn render(&mut self, e: ExprId, names: &mut Vec<String>, ctx: u8) -> String {
        if self.budget == 0 {
            return "..".to_string();
        }
        self.budget -= 1;
        let s = &self.e.k.store;
        match s.kind(e) {
            ExprKind::BVar(i) => Self::bvar_name(names, i),
            ExprKind::FVar(id) => {
                if let Some(m) = self.e.meta.mvar_of_fvar(id) {
                    return format!("?m{m}");
                }
                s.local(id)
                    .map(|d| s.render_name(d.name))
                    .unwrap_or_else(|| "?".to_string())
            }
            ExprKind::Sort(l) => match s.level_kind(l) {
                LevelKind::Zero => "prp".to_string(),
                LevelKind::Succ(_) => "typ".to_string(),
                _ => format!("Sort({})", s.render_level(l)),
            },
            ExprKind::Const(n, _) => {
                if n == self.e.n.nat_zero {
                    return "0".to_string();
                }
                if n == self.e.n.true_ || n == self.e.n.bool_true {
                    return "true".to_string();
                }
                if n == self.e.n.false_ || n == self.e.n.bool_false {
                    return "false".to_string();
                }
                self.name(n)
            }
            ExprKind::NatLit(n) => s.nat(n).to_string(),
            ExprKind::StrLit(x) => format!("{:?}", s.str(x)),
            ExprKind::Proj(sn, i, x) => {
                if self.e.n.width(sn).is_some() && i == 0 {
                    return self.render(x, names, ctx);
                }
                let field = match self.e.globals.info.get(&sn) {
                    Some(GlobalKind::Type { fields, .. }) => fields
                        .first()
                        .and_then(|f| f.get(i as usize))
                        .cloned()
                        .unwrap_or_else(|| i.to_string()),
                    _ => i.to_string(),
                };
                let b = self.render(x, names, P_ATOM);
                format!("{b}.{field}")
            }
            ExprKind::Lam(..) => {
                let mut parts = Vec::new();
                let mut cur = e;
                let start = names.len();
                while let ExprKind::Lam(n, _, d, b) = self.e.k.store.kind(cur) {
                    let dn = self.render(d, names, P_BINDER + 1);
                    let x = self.fresh_binder(n, names);
                    parts.push(format!("{x}: {dn}"));
                    names.push(x);
                    cur = b;
                }
                let body = self.render(cur, names, P_BINDER);
                names.truncate(start);
                paren(
                    format!("fun({}) => {body}", parts.join(", ")),
                    P_BINDER,
                    ctx,
                )
            }
            ExprKind::Pi(_, _, d, b) => {
                if !has_bvar(&self.e.k.store, b, 0) {
                    let a = self.render(d, names, P_IMP + 1);
                    names.push("_".to_string());
                    let r = self.render(b, names, P_IMP);
                    names.pop();
                    return paren(format!("{a} -> {r}"), P_IMP, ctx);
                }
                let mut groups: Vec<(Vec<String>, String)> = Vec::new();
                let mut cur = e;
                let start = names.len();
                while let ExprKind::Pi(n, _, d, b) = self.e.k.store.kind(cur) {
                    if !has_bvar(&self.e.k.store, b, 0) {
                        break;
                    }
                    let dn = self.render(d, names, P_BINDER + 1);
                    let x = self.fresh_binder(n, names);
                    let same = groups.last().is_some_and(|g| g.1 == dn) && !dn.contains(&x);
                    if same {
                        if let Some(g) = groups.last_mut() {
                            g.0.push(x.clone());
                        }
                    } else {
                        groups.push((vec![x.clone()], dn));
                    }
                    names.push(x);
                    cur = b;
                }
                let body = self.render(cur, names, P_BINDER);
                names.truncate(start);
                let bs: Vec<String> = groups
                    .iter()
                    .map(|(xs, t)| format!("{}: {t}", xs.join(", ")))
                    .collect();
                paren(format!("all {}, {body}", bs.join(", ")), P_BINDER, ctx)
            }
            ExprKind::Let(n, _, v, b) => {
                let vs = self.render(v, names, P_BINDER);
                let x = self.fresh_binder(n, names);
                names.push(x.clone());
                let bs = self.render(b, names, P_BINDER);
                names.pop();
                paren(format!("let {x} = {vs}; {bs}"), P_BINDER, ctx)
            }
            ExprKind::App(..) => self.render_app(e, names, ctx),
        }
    }

    fn render_app(&mut self, e: ExprId, names: &mut Vec<String>, ctx: u8) -> String {
        let (f, args) = self.e.k.store.app_args(e);
        let nm = &self.e.n;
        if let ExprKind::FVar(id) = self.e.k.store.kind(f) {
            if let Some(m) = self.e.meta.mvar_of_fvar(id) {
                let ctx_len = self.e.meta.decls[m].ctx_len;
                if args.len() <= ctx_len {
                    return format!("?m{m}");
                }
            }
        }
        let head = self.e.k.store.const_name(f);
        let bin = |r: &mut Self,
                   names: &mut Vec<String>,
                   op: &str,
                   p: u8,
                   l: ExprId,
                   rr: ExprId,
                   assoc_left: bool| {
            let (lp, rp) = if assoc_left { (p, p + 1) } else { (p + 1, p) };
            let a = r.render(l, names, lp);
            let b = r.render(rr, names, rp);
            paren(format!("{a} {op} {b}"), p, ctx)
        };
        if let Some(h) = head {
            match args.len() {
                3 if h == nm.eq => return bin(self, names, "==", P_REL, args[1], args[2], false),
                1 if h == nm.not => {
                    let inner = args[0];
                    let (g, ga) = self.e.k.store.app_args(inner);
                    if self.e.k.store.is_const_named(g, nm.eq) && ga.len() == 3 {
                        return bin(self, names, "!=", P_REL, ga[1], ga[2], false);
                    }
                    let a = self.render(inner, names, P_NOT);
                    return paren(format!("not {a}"), P_NOT, ctx);
                }
                2 if h == nm.and => return bin(self, names, "and", P_AND, args[0], args[1], false),
                2 if h == nm.or => return bin(self, names, "or", P_OR, args[0], args[1], false),
                2 if h == nm.iff => return bin(self, names, "<->", P_IFF, args[0], args[1], false),
                2 if h == nm.exists => {
                    if let ExprKind::Lam(n, _, d, b) = self.e.k.store.kind(args[1]) {
                        let dn = self.render(d, names, P_BINDER + 1);
                        let x = self.fresh_binder(n, names);
                        names.push(x.clone());
                        let body = self.render(b, names, P_BINDER);
                        names.pop();
                        return paren(format!("exi {x}: {dn}, {body}"), P_BINDER, ctx);
                    }
                }
                2 if h == nm.nat_add || h == nm.int_add => {
                    return bin(self, names, "+", P_ADD, args[0], args[1], true)
                }
                2 if h == nm.nat_sub || h == nm.int_sub => {
                    return bin(self, names, "-", P_ADD, args[0], args[1], true)
                }
                2 if h == nm.nat_mul || h == nm.int_mul => {
                    return bin(self, names, "*", P_MUL, args[0], args[1], true)
                }
                2 if h == nm.nat_div => {
                    return bin(self, names, "/", P_MUL, args[0], args[1], true)
                }
                2 if h == nm.nat_mod => {
                    return bin(self, names, "%", P_MUL, args[0], args[1], true)
                }
                2 if h == nm.nat_le || h == nm.int_le => {
                    return bin(self, names, "<=", P_REL, args[0], args[1], false)
                }
                2 if h == nm.nat_lt || h == nm.int_lt => {
                    return bin(self, names, "<", P_REL, args[0], args[1], false)
                }
                4 if h == nm.ord_le => {
                    return bin(self, names, "<=", P_REL, args[2], args[3], false)
                }
                4 if h == nm.ord_lt => {
                    return bin(self, names, "<", P_REL, args[2], args[3], false)
                }
                1 if h == nm.int_neg => {
                    let a = self.render(args[0], names, P_NEG);
                    return paren(format!("-{a}"), P_NEG, ctx);
                }
                1 if h == nm.int_of_nat => {
                    if matches!(self.e.k.store.kind(args[0]), ExprKind::NatLit(_)) {
                        return self.render(args[0], names, ctx);
                    }
                    let a = self.render(args[0], names, P_BINDER);
                    return format!("big({a})");
                }
                2 if h == nm.bool_and => {
                    return bin(self, names, "and", P_AND, args[0], args[1], false)
                }
                2 if h == nm.bool_or => {
                    return bin(self, names, "or", P_OR, args[0], args[1], false)
                }
                1 if h == nm.bool_not => {
                    let a = self.render(args[0], names, P_NOT);
                    return paren(format!("not {a}"), P_NOT, ctx);
                }
                1 if h == nm.list_nil => return "{}".to_string(),
                3 if h == nm.list_cons => {
                    if let Some(items) = self.literal_list(e) {
                        let parts: Vec<String> = items
                            .iter()
                            .map(|&x| self.render(x, names, P_BINDER))
                            .collect();
                        return format!("{{{}}}", parts.join(", "));
                    }
                }
                _ => {}
            }
        }
        let shown = self.explicit_args(f, &args);
        let fs = self.render(f, names, P_ATOM);
        if shown.is_empty() {
            return fs;
        }
        let parts: Vec<String> = shown
            .iter()
            .map(|&a| self.render(a, names, P_BINDER))
            .collect();
        if self.is_type_former(f) {
            return format!("{fs}[{}]", parts.join(", "));
        }
        format!("{fs}({})", parts.join(", "))
    }

    /// An inductive type whose instances are types (`lst[T]`), not a predicate (`even(n)`).
    fn is_type_former(&self, f: ExprId) -> bool {
        let s = &self.e.k.store;
        let info = match s.const_name(f).and_then(|n| self.e.k.env.find(n)) {
            Some(i) if i.as_inductive().is_some() => i,
            _ => return false,
        };
        let mut t = info.ty;
        while let ExprKind::Pi(_, _, _, b) = s.kind(t) {
            t = b;
        }
        matches!(s.kind(t), ExprKind::Sort(l) if !s.level_is_zero(l))
    }

    fn literal_list(&self, e: ExprId) -> Option<Vec<ExprId>> {
        let s = &self.e.k.store;
        let mut out = Vec::new();
        let mut cur = e;
        loop {
            let (f, args) = s.app_args(cur);
            if s.is_const_named(f, self.e.n.list_nil) {
                return Some(out);
            }
            if s.is_const_named(f, self.e.n.list_cons) && args.len() == 3 {
                out.push(args[1]);
                cur = args[2];
            } else {
                return None;
            }
        }
    }
}

/// True when bound variable `idx` occurs loose in `e`.
pub fn has_bvar(s: &fol_kernel::Store, e: ExprId, idx: u32) -> bool {
    if s.loose_bvar_range(e) <= idx {
        return false;
    }
    match s.kind(e) {
        ExprKind::BVar(i) => i == idx,
        ExprKind::App(f, a) => has_bvar(s, f, idx) || has_bvar(s, a, idx),
        ExprKind::Lam(_, _, d, b) | ExprKind::Pi(_, _, d, b) => {
            has_bvar(s, d, idx) || has_bvar(s, b, idx + 1)
        }
        ExprKind::Let(_, t, v, b) => {
            has_bvar(s, t, idx) || has_bvar(s, v, idx) || has_bvar(s, b, idx + 1)
        }
        ExprKind::Proj(_, _, x) => has_bvar(s, x, idx),
        _ => false,
    }
}

impl Engine {
    /// `e` in FOL syntax, after instantiating metavariables.
    pub fn show(&mut self, e: ExprId) -> String {
        let e = self.instantiate(e);
        self.show_raw(e)
    }

    pub fn show_raw(&self, e: ExprId) -> String {
        let mut r = Render {
            e: self,
            budget: 4000,
        };
        r.render(e, &mut Vec::new(), P_BINDER)
    }
}
