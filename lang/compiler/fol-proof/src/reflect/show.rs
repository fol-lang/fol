//! `fol tool proof show`: a reflected definition printed in FOL-like syntax.
//! The printer reads the kernel terms back through the model's combinators,
//! so what it prints is the definition the kernel checks.

use fol_kernel::{ExprId, ExprKind};

use super::ReflectedFn;
use crate::engine::Engine;
use crate::names::fol_path;

struct Printer<'e> {
    e: &'e Engine,
    names: Vec<String>,
}

const INDENT: &str = "    ";

impl Printer<'_> {
    fn head(&self, x: ExprId) -> (Option<String>, Vec<ExprId>) {
        let (f, args) = self.e.k.store.app_args(x);
        let n = self
            .e
            .k
            .store
            .const_name(f)
            .map(|c| self.e.k.store.render_name(c));
        (n, args)
    }

    /// The width and member of a head `K.member` of an integer width `K`.
    fn width_head(&self, h: Option<&str>) -> Option<(crate::widths::Width, String)> {
        let (k, member) = h?.split_once('.')?;
        Some((
            crate::widths::by_kernel_for(k, self.e.pointer_width)?,
            member.to_string(),
        ))
    }

    fn fresh(&self, base: &str) -> String {
        let base = if base.is_empty() || base == "[anonymous]" {
            "x"
        } else {
            base
        };
        let mut n = base.to_string();
        let mut k = 1;
        while self.names.contains(&n) && !base.starts_with('_') {
            n = format!("{base}{k}");
            k += 1;
        }
        n
    }

    /// Opens `fun x.. => body` (up to `n` binders); returns the names.
    fn open(&mut self, mut x: ExprId, n: usize) -> (Vec<String>, ExprId) {
        let mut out = Vec::new();
        for _ in 0..n {
            match self.e.k.store.kind(x) {
                ExprKind::Lam(bn, _, _, b) => {
                    let base = self.e.k.store.name_last_str(bn).unwrap_or("x").to_string();
                    let nm = self.fresh(&base);
                    self.names.push(nm.clone());
                    out.push(nm);
                    x = b;
                }
                _ => break,
            }
        }
        (out, x)
    }

    fn close(&mut self, k: usize) {
        let n = self.names.len().saturating_sub(k);
        self.names.truncate(n);
    }

    /// `(fun j => rest) value` from the translator's joins: the join's name,
    /// its arity, its value, and the term it scopes over.
    fn join_parts(&self, x: ExprId) -> Option<(String, usize, ExprId, ExprId)> {
        let ExprKind::App(f, value) = self.e.k.store.kind(x) else {
            return None;
        };
        let ExprKind::Lam(n, _, ty, rest) = self.e.k.store.kind(f) else {
            return None;
        };
        let base = self.e.k.store.name_last_str(n)?;
        if !base.starts_with("join") {
            return None;
        }
        let mut arity = 0;
        let mut t = ty;
        while let ExprKind::Pi(_, _, _, b) = self.e.k.store.kind(t) {
            arity += 1;
            t = b;
        }
        Some((base.to_string(), arity, value, rest))
    }

    /// The code point of a character: `c.val`.
    fn is_code_point(&self, x: ExprId) -> bool {
        match self.e.k.store.kind(x) {
            ExprKind::Proj(s, 0, _) => self.e.k.store.render_name(s) == "Char",
            _ => false,
        }
    }

    /// A jump to a join: a bound variable applied to the join's arguments.
    fn is_jump(&self, x: ExprId) -> bool {
        let f = self.e.k.store.app_fn(x);
        matches!(self.e.k.store.kind(f), ExprKind::BVar(_))
    }

    fn stmt(&mut self, x: ExprId, ind: usize, out: &mut String) {
        let pad = INDENT.repeat(ind);
        if let Some((base, arity, value, rest)) = self.join_parts(x) {
            let (ps, body) = self.open(value, arity);
            let mut inner = String::new();
            self.stmt(body, ind + 1, &mut inner);
            self.close(ps.len());
            let name = self.fresh(&base);
            out.push_str(&format!("{pad}join {name}({}) {{\n", ps.join(", ")));
            out.push_str(&inner);
            out.push_str(&format!("{pad}}};\n"));
            self.names.push(name);
            self.stmt(rest, ind, out);
            self.close(1);
            return;
        }
        let (h, a) = self.head(x);
        if let Some((w, member)) = self.width_head(h.as_deref()) {
            match (member.as_str(), a.len()) {
                ("chk", 4) => {
                    let v = self.expr(a[2]);
                    out.push_str(&format!("{pad}check {v} fits {};\n", w.fol));
                    self.cont(a[3], 2, ind, out);
                    return;
                }
                ("nz", 4) => {
                    let b = self.expr(a[2]);
                    out.push_str(&format!("{pad}check {b} != 0;\n"));
                    self.cont(a[3], 1, ind, out);
                    return;
                }
                ("nov", 5) => {
                    let (p, q) = (self.expr(a[2]), self.expr(a[3]));
                    out.push_str(&format!(
                        "{pad}check not ({p} == {} and {q} == -1);\n",
                        w.lo
                    ));
                    self.stmt(a[4], ind, out);
                    return;
                }
                _ => {}
            }
        }
        match (h.as_deref(), a.len()) {
            (Some("out.then"), 6)
            | (Some("out.catch"), 6)
            | (Some("res.bind"), 6)
            | (Some("res.bind_err"), 6) => {
                let what = match h.as_deref() {
                    Some("out.catch") => "recover ",
                    Some("res.bind") => "unwrap ",
                    Some("res.bind_err") => "error of ",
                    _ => "",
                };
                let o = self.expr(a[4]);
                self.bind(&format!("{what}{o}"), a[5], ind, out);
            }
            (Some("opt.bind"), 5) => {
                let o = self.expr(a[3]);
                self.bind(&format!("{o}!"), a[4], ind, out);
            }
            (Some("Decidable.rec"), 5) => {
                let p = self.prop(a[0]);
                self.ite(&p, a[3], a[2], 1, ind, out);
            }
            (Some("Bool.rec"), 4) => {
                let c = self.expr(a[3]);
                self.ite(&c, a[2], a[1], 0, ind, out);
            }
            (Some("out.ret"), 3) => {
                let v = self.expr(a[2]);
                out.push_str(&format!("{pad}return {v};\n"));
            }
            (Some("out.rpt"), 3) => {
                let v = self.expr(a[2]);
                out.push_str(&format!("{pad}report {v};\n"));
            }
            (Some("out.brk"), 2) => out.push_str(&format!("{pad}break!;\n")),
            (None, _) if self.is_jump(x) => {
                let f = self.e.k.store.app_fn(x);
                let j = self.expr(f);
                let shown: Vec<String> = a.iter().map(|&y| self.expr(y)).collect();
                out.push_str(&format!("{pad}goto {j}({});\n", shown.join(", ")));
            }
            _ => {
                let v = self.expr(x);
                out.push_str(&format!("{pad}tail {v};\n"));
            }
        }
    }

    fn bind(&mut self, what: &str, k: ExprId, ind: usize, out: &mut String) {
        let pad = INDENT.repeat(ind);
        let (ns, body) = self.open(k, 1);
        let n = ns.first().cloned().unwrap_or_else(|| "_".to_string());
        out.push_str(&format!("{pad}var {n} = {what};\n"));
        self.stmt(body, ind, out);
        self.close(ns.len());
    }

    fn cont(&mut self, k: ExprId, n: usize, ind: usize, out: &mut String) {
        let (ns, body) = self.open(k, n);
        self.stmt(body, ind, out);
        self.close(ns.len());
    }

    fn ite(&mut self, c: &str, t: ExprId, f: ExprId, binders: usize, ind: usize, out: &mut String) {
        let pad = INDENT.repeat(ind);
        out.push_str(&format!("{pad}if ({c}) {{\n"));
        self.cont(t, binders, ind + 1, out);
        out.push_str(&format!("{pad}}} else {{\n"));
        self.cont(f, binders, ind + 1, out);
        out.push_str(&format!("{pad}}};\n"));
    }

    fn bin(&mut self, op: &str, a: ExprId, b: ExprId) -> String {
        format!("({} {op} {})", self.expr(a), self.expr(b))
    }

    fn prop(&mut self, p: ExprId) -> String {
        let (h, a) = self.head(p);
        match (h.as_deref(), a.len()) {
            (Some("Int.lt"), 2) => format!("{} < {}", self.expr(a[0]), self.expr(a[1])),
            (Some("Int.le"), 2) => format!("{} <= {}", self.expr(a[0]), self.expr(a[1])),
            (Some("Nat.lt"), 2) => format!("{} < {}", self.expr(a[0]), self.expr(a[1])),
            (Some("Nat.le"), 2) => format!("{} <= {}", self.expr(a[0]), self.expr(a[1])),
            (Some("Eq"), 3) => format!("{} == {}", self.expr(a[1]), self.expr(a[2])),
            (Some("Not"), 1) => match self.head(a[0]) {
                (Some(n), b) if n == "Eq" && b.len() == 3 => {
                    format!("{} != {}", self.expr(b[1]), self.expr(b[2]))
                }
                _ => format!("not ({})", self.prop(a[0])),
            },
            (Some("And"), 2) => format!("({}) and ({})", self.prop(a[0]), self.prop(a[1])),
            (Some("Or"), 2) => format!("({}) or ({})", self.prop(a[0]), self.prop(a[1])),
            _ => self.expr(p),
        }
    }

    fn expr(&mut self, x: ExprId) -> String {
        match self.e.k.store.kind(x) {
            ExprKind::BVar(i) => {
                let i = i as usize;
                if i < self.names.len() {
                    return self.names[self.names.len() - 1 - i].clone();
                }
                return format!("#{i}");
            }
            ExprKind::FVar(_) => return self.e.local_name(x),
            ExprKind::NatLit(n) => return self.e.k.store.nat(n).to_string(),
            ExprKind::Proj(s, i, b) => {
                let sn = self.e.k.store.render_name(s);
                if crate::widths::by_kernel(&sn).is_some() && i == 0 {
                    return self.expr(b);
                }
                if let Some(crate::engine::GlobalKind::Type {
                    fields,
                    structure: true,
                    ..
                }) = self.e.globals.info.get(&s)
                {
                    if let Some(f) = fields.first().and_then(|fs| fs.get(i as usize)) {
                        return format!("{}.{f}", self.expr(b));
                    }
                }
                return format!("{}.{i}", self.expr(b));
            }
            ExprKind::Lam(..) => {
                let (ns, body) = self.open(x, usize::MAX);
                let b = self.expr(body);
                self.close(ns.len());
                return format!("fun({}) => {b}", ns.join(", "));
            }
            _ => {}
        }
        let (h, a) = self.head(x);
        if let Some((_, member)) = self.width_head(h.as_deref()) {
            match (member.as_str(), a.len()) {
                ("mk", 3) => return self.expr(a[0]),
                ("min" | "max", 2) => {
                    return format!(".{member}({}, {})", self.expr(a[0]), self.expr(a[1]))
                }
                ("fit", 1) => return format!(".narrow({})", self.expr(a[0])),
                _ => {}
            }
        }
        match (h.as_deref(), a.len()) {
            (Some("Int.add"), 2) => self.bin("+", a[0], a[1]),
            (Some("Int.sub"), 2) => self.bin("-", a[0], a[1]),
            (Some("Int.mul"), 2) => self.bin("*", a[0], a[1]),
            (Some("Int.tdiv"), 2) => self.bin("/", a[0], a[1]),
            (Some("Int.tmod"), 2) => self.bin("%", a[0], a[1]),
            (Some("Int.neg"), 1) => format!("-{}", self.expr(a[0])),
            (Some("Int.ofNat"), 1) => match self.head(a[0]) {
                (Some(n), b) if n == "Int.nat_abs" && b.len() == 1 => {
                    format!(".abs({})", self.expr(b[0]))
                }
                (Some(n), b) if n == "List.len" && b.len() == 2 => {
                    format!(".len({})", self.expr(b[1]))
                }
                (Some(n), b) if n == "String.utf8_len" && b.len() == 1 => {
                    format!(".len({})", self.expr(b[0]))
                }
                (None, _) if self.is_code_point(a[0]) => {
                    let ExprKind::Proj(_, _, c) = self.e.k.store.kind(a[0]) else {
                        return self.expr(a[0]);
                    };
                    format!(".chr_to_int({})", self.expr(c))
                }
                _ => self.expr(a[0]),
            },
            (Some("Int.nat_abs"), 1) => format!(".nat_abs({})", self.expr(a[0])),
            (Some("Decidable.decide"), 2) => self.prop(a[0]),
            (Some("Bool.true"), 0) => "true".into(),
            (Some("Bool.false"), 0) => "false".into(),
            (Some("Bool.and"), 2) => self.bin("and", a[0], a[1]),
            (Some("Bool.or"), 2) => self.bin("or", a[0], a[1]),
            (Some("Bool.xor"), 2) => self.bin("xor", a[0], a[1]),
            (Some("Bool.not"), 1) => format!("not {}", self.expr(a[0])),
            (Some("Prod.mk"), 4) => format!("({}, {})", self.expr(a[2]), self.expr(a[3])),
            (Some("opt.som"), 2) => self.expr(a[1]),
            (Some("opt.non"), 1) => "nil".into(),
            (Some("opt.is_som"), 2) => format!(".has({})", self.expr(a[1])),
            (Some("res.is_err"), 3) => format!("check({})", self.expr(a[2])),
            (Some("List.nil"), 1) => "{}".into(),
            (Some("List.cons"), 3) => {
                let mut items = vec![self.expr(a[1])];
                let mut rest = a[2];
                loop {
                    let (hh, aa) = self.head(rest);
                    match (hh.as_deref(), aa.len()) {
                        (Some("List.cons"), 3) => {
                            items.push(self.expr(aa[1]));
                            rest = aa[2];
                        }
                        (Some("List.nil"), 1) => break,
                        _ => {
                            items.push(format!("..{}", self.expr(rest)));
                            break;
                        }
                    }
                }
                format!("{{{}}}", items.join(", "))
            }
            (Some(n), _) => {
                let shown: Vec<String> = a.iter().map(|&y| self.expr(y)).collect();
                let path = fol_path(n);
                if shown.is_empty() {
                    path
                } else {
                    format!("{path}({})", shown.join(", "))
                }
            }
            (None, _) => self.e.show_raw(x),
        }
    }
}

/// The routine and each of its loops, read back from their equation lemmas.
pub fn show_reflected(e: &mut Engine, f: &ReflectedFn) -> String {
    let eq_def = e.k.store.name_append(f.kernel, "eq_def");
    let eq_loops: Vec<fol_kernel::NameId> = f
        .loops
        .iter()
        .map(|l| e.k.store.name_append(l.kernel, "eq_unfold"))
        .collect();
    let mut names = f.type_params.clone();
    names.extend(f.params.iter().map(|p| p.0.clone()));
    let (parts, rest) = signature(e, f.kernel, &names);
    let loop_sigs: Vec<Vec<String>> = f
        .loops
        .iter()
        .map(|l| signature(e, l.kernel, &l.params).0)
        .collect();
    let e: &Engine = e;
    let ret = rest.map(|t| result_of(e, t)).unwrap_or_default();
    let (generics, values) = parts.split_at(f.type_params.len().min(parts.len()));
    let generics = if generics.is_empty() {
        String::new()
    } else {
        format!("({})", f.type_params.join(", "))
    };
    let mut out = String::new();
    out.push_str(&format!(
        "fun {}{generics}({}): {ret} = {{\n",
        f.fol_name,
        values.join(", ")
    ));
    out.push_str(&body_of(e, eq_def, names.len()));
    out.push_str("};\n");
    for ((l, &eq), sig) in f.loops.iter().zip(eq_loops.iter()).zip(&loop_sigs) {
        out.push_str(&format!(
            "\nfun {}({}): {ret} = {{\n",
            l.fol_name,
            sig.join(", ")
        ));
        out.push_str(&body_of(e, eq, l.params.len()));
        out.push_str("};\n");
    }
    out
}

/// `name: type` of each leading binder of `k`'s type, its binders opened as
/// locals of those names, and the type after them.
fn signature(
    e: &mut Engine,
    k: fol_kernel::NameId,
    names: &[String],
) -> (Vec<String>, Option<ExprId>) {
    let mut t = match e.find(k) {
        Some(i) => i.ty,
        None => return (names.to_vec(), None),
    };
    let mut parts = Vec::new();
    for n in names {
        match e.k.store.kind(t) {
            ExprKind::Pi(_, bi, d, b) => {
                parts.push(format!("{n}: {}", type_name(e, d)));
                let x = e.mk_local(n, d, bi);
                t = e.k.store.instantiate1(b, x);
            }
            _ => parts.push(n.clone()),
        }
    }
    (parts, Some(t))
}

fn type_name(e: &Engine, t: ExprId) -> String {
    let (f, args) = e.k.store.app_args(t);
    let n = match e.k.store.const_name(f) {
        Some(c) => e.k.store.render_name(c),
        None => return e.show_raw(t),
    };
    let base = match n.as_str() {
        k if crate::widths::by_kernel(k).is_some() => fol_path(k),
        "Bool" => "bol".to_string(),
        "Int" => "big".to_string(),
        "Nat" => "nat".to_string(),
        "unt" => "non".to_string(),
        "List" => "vec".to_string(),
        "Prod" => "par".to_string(),
        other => fol_path(other),
    };
    if args.is_empty() {
        base
    } else {
        let inner: Vec<String> = args.iter().map(|&a| type_name(e, a)).collect();
        format!("{base}[{}]", inner.join(", "))
    }
}

fn result_of(e: &Engine, t: ExprId) -> String {
    let (_, args) = e.k.store.app_args(t);
    match args.as_slice() {
        [r, err] => {
            let en = type_name(e, *err);
            if en == "nvr" {
                type_name(e, *r)
            } else {
                format!("{} / {en}", type_name(e, *r))
            }
        }
        _ => type_name(e, t),
    }
}

fn body_of(e: &Engine, eq: fol_kernel::NameId, n: usize) -> String {
    let ty = match e.find(eq) {
        Some(i) => i.ty,
        None => return "    <no equation>\n".to_string(),
    };
    let mut p = Printer {
        e,
        names: Vec::new(),
    };
    let mut t = ty;
    for _ in 0..n {
        match e.k.store.kind(t) {
            ExprKind::Pi(bn, _, _, b) => {
                let base = e.k.store.name_last_str(bn).unwrap_or("x").to_string();
                let nm = p.fresh(&base);
                p.names.push(nm);
                t = b;
            }
            _ => break,
        }
    }
    let (_, args) = e.k.store.app_args(t);
    let mut out = String::new();
    match args.as_slice() {
        [_, _, rhs] => p.stmt(*rhs, 1, &mut out),
        _ => out.push_str("    <malformed equation>\n"),
    }
    out
}
