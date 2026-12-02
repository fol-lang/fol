//! Raw kernel declarations in an s-expression syntax, for the prelude's base.
//!
//! Terms: `123`, `"s"`, `Prop`, `Type`, `Name`, `Name.{u,1,u+1}`,
//! `(@ Name level...)`, `(Sort l)`, `(Type l)`, `(fun (B...) b)`, `(pi (B...) b)`,
//! `(-> A B C)`, `(let x T v b)`, `(proj S i e)`, `(f a b...)`, where a binder
//! `B` is `(x T)`, `(x T :i)` implicit, `(x T :s)` strict, or `(x T :c)` instance.
//! Declarations: `(axiom n (us) T)`, `(def n (us) T v [:abbrev|:opaque])`,
//! `(theorem n (us) T v)`, `(inductive (us) nparams (I T (c T)...)...)`.

use fol_kernel::{BinderInfo, Declaration, ExprId, Hints, InductiveDecl, InductiveType};
use fol_kernel::{LevelId, NameId, Nat, Store};

use crate::text::{parse_sexps, Sx};

pub struct RawReader<'s> {
    pub store: &'s mut Store,
    heights: &'s dyn Fn(NameId) -> u32,
}

fn bad<T>(what: &str, sx: &Sx) -> Result<T, String> {
    Err(format!("raw prelude: {what} at {:?}", sx.span()))
}

impl<'s> RawReader<'s> {
    pub fn new(store: &'s mut Store, heights: &'s dyn Fn(NameId) -> u32) -> RawReader<'s> {
        RawReader { store, heights }
    }

    fn level_atom(&mut self, text: &str) -> Result<LevelId, String> {
        if let Ok(k) = text.parse::<u64>() {
            return Ok(self.store.level_of_u64(k));
        }
        let (base, k) = match text.split_once('+') {
            Some((b, k)) => (
                b,
                k.parse::<u64>().map_err(|_| format!("bad level {text}"))?,
            ),
            None => (text, 0),
        };
        let n = self.store.name(base);
        let mut l = self.store.level_param(n);
        for _ in 0..k {
            l = self.store.level_succ(l);
        }
        Ok(l)
    }

    fn level(&mut self, sx: &Sx) -> Result<LevelId, String> {
        match sx {
            Sx::Atom(a, _) => self.level_atom(a),
            Sx::List(items, _) => match (items.first().and_then(Sx::atom), items.len()) {
                (Some("succ"), 2) => {
                    let l = self.level(&items[1])?;
                    Ok(self.store.level_succ(l))
                }
                (Some("max"), 3) => {
                    let a = self.level(&items[1])?;
                    let b = self.level(&items[2])?;
                    Ok(self.store.level_max(a, b))
                }
                (Some("imax"), 3) => {
                    let a = self.level(&items[1])?;
                    let b = self.level(&items[2])?;
                    Ok(self.store.level_imax(a, b))
                }
                _ => bad("level", sx),
            },
            Sx::Str(..) => bad("level", sx),
        }
    }

    fn binder(&self, sx: &Sx) -> Result<(String, Sx, BinderInfo), String> {
        match sx.list() {
            Some([Sx::Atom(n, _), t]) => Ok((n.clone(), t.clone(), BinderInfo::Default)),
            Some([Sx::Atom(n, _), t, Sx::Atom(i, _)]) => {
                let info = match i.as_str() {
                    ":i" => BinderInfo::Implicit,
                    ":s" => BinderInfo::StrictImplicit,
                    ":c" => BinderInfo::InstImplicit,
                    _ => return bad("binder info", sx),
                };
                Ok((n.clone(), t.clone(), info))
            }
            _ => bad("binder", sx),
        }
    }

    pub fn term(&mut self, sx: &Sx, scope: &mut Vec<String>) -> Result<ExprId, String> {
        match sx {
            Sx::Str(s, _) => Ok(self.store.mk_str_lit(s)),
            Sx::Atom(a, _) => self.atom(a, scope),
            Sx::List(items, _) => {
                let head = items.first().ok_or("raw prelude: empty application")?;
                match (head.atom(), items.len()) {
                    (Some(k @ ("fun" | "pi")), 3) => {
                        let binders: Vec<_> = items[1]
                            .list()
                            .ok_or("raw prelude: binder list")?
                            .iter()
                            .map(|b| self.binder(b))
                            .collect::<Result<_, _>>()?;
                        let mut doms = Vec::new();
                        for (n, t, i) in &binders {
                            doms.push((n.clone(), self.term(t, scope)?, *i));
                            scope.push(n.clone());
                        }
                        let body = self.term(&items[2], scope);
                        scope.truncate(scope.len() - binders.len());
                        let mut r = body?;
                        for (n, d, i) in doms.into_iter().rev() {
                            let name = self.store.name(&n);
                            r = if k == "pi" {
                                self.store.mk_pi(name, i, d, r)
                            } else {
                                self.store.mk_lambda(name, i, d, r)
                            };
                        }
                        Ok(r)
                    }
                    (Some("->"), n) if n >= 3 => {
                        let mut doms = Vec::new();
                        for t in &items[1..n - 1] {
                            doms.push(self.term(t, scope)?);
                            scope.push(String::new());
                        }
                        let body = self.term(&items[n - 1], scope);
                        scope.truncate(scope.len() - doms.len());
                        let mut r = body?;
                        let anon = self.store.anonymous();
                        for d in doms.into_iter().rev() {
                            r = self.store.mk_pi(anon, BinderInfo::Default, d, r);
                        }
                        Ok(r)
                    }
                    (Some("Sort"), 2) => {
                        let l = self.level(&items[1])?;
                        Ok(self.store.mk_sort(l))
                    }
                    (Some("Type"), 2) => {
                        let l = self.level(&items[1])?;
                        let s = self.store.level_succ(l);
                        Ok(self.store.mk_sort(s))
                    }
                    (Some("let"), 5) => {
                        let n = items[1].atom().ok_or("raw prelude: let name")?.to_string();
                        let t = self.term(&items[2], scope)?;
                        let v = self.term(&items[3], scope)?;
                        scope.push(n.clone());
                        let b = self.term(&items[4], scope);
                        scope.pop();
                        let name = self.store.name(&n);
                        Ok(self.store.mk_let(name, t, v, b?))
                    }
                    (Some("proj"), 4) => {
                        let s = self.store.name(items[1].atom().ok_or("raw prelude: proj")?);
                        let i: u32 = items[2]
                            .atom()
                            .and_then(|a| a.parse().ok())
                            .ok_or("raw prelude: proj index")?;
                        let e = self.term(&items[3], scope)?;
                        Ok(self.store.mk_proj(s, i, e))
                    }
                    (Some("@"), n) if n >= 2 => {
                        let c = self
                            .store
                            .name(items[1].atom().ok_or("raw prelude: @ name")?);
                        let mut ls = Vec::new();
                        for l in &items[2..] {
                            ls.push(self.level(l)?);
                        }
                        Ok(self.store.mk_const(c, &ls))
                    }
                    _ => {
                        let f = self.term(head, scope)?;
                        let mut args = Vec::new();
                        for a in &items[1..] {
                            args.push(self.term(a, scope)?);
                        }
                        Ok(self.store.mk_apps(f, &args))
                    }
                }
            }
        }
    }

    fn atom(&mut self, a: &str, scope: &[String]) -> Result<ExprId, String> {
        if !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit()) {
            let n = Nat::parse_decimal(a).ok_or("raw prelude: literal")?;
            return Ok(self.store.mk_nat_lit(n));
        }
        if a == "Prop" {
            return Ok(self.store.mk_prop());
        }
        if a == "Type" {
            let one = self.store.wk.one;
            return Ok(self.store.mk_sort(one));
        }
        if let Some(pos) = scope.iter().rposition(|s| s == a) {
            return Ok(self.store.mk_bvar((scope.len() - 1 - pos) as u32));
        }
        if let Some((name, rest)) = a.split_once(".{") {
            let inner = rest
                .strip_suffix('}')
                .ok_or_else(|| format!("raw prelude: constant {a}"))?;
            let mut ls = Vec::new();
            for part in inner.split(',') {
                ls.push(self.level_atom(part)?);
            }
            let n = self.store.name(name);
            return Ok(self.store.mk_const(n, &ls));
        }
        let n = self.store.name(a);
        Ok(self.store.mk_const(n, &[]))
    }

    fn closed(&mut self, sx: &Sx) -> Result<ExprId, String> {
        self.term(sx, &mut Vec::new())
    }

    fn params(&mut self, sx: &Sx) -> Result<Vec<NameId>, String> {
        sx.list()
            .ok_or("raw prelude: universe parameter list")?
            .iter()
            .map(|p| {
                p.atom()
                    .map(|a| self.store.name(a))
                    .ok_or_else(|| "raw prelude: universe parameter".to_string())
            })
            .collect()
    }

    pub fn decl(&mut self, sx: &Sx) -> Result<Declaration, String> {
        let items = sx.list().ok_or("raw prelude: declaration")?;
        let head = items.first().and_then(Sx::atom).unwrap_or("");
        let name_at = |me: &mut Self, i: usize| -> Result<NameId, String> {
            Ok(me
                .store
                .name(items.get(i).and_then(Sx::atom).ok_or("raw prelude: name")?))
        };
        match (head, items.len()) {
            ("quot", 1) => Ok(Declaration::Quot),
            ("axiom", 4) => {
                let name = name_at(self, 1)?;
                let level_params = self.params(&items[2])?;
                let ty = self.closed(&items[3])?;
                Ok(Declaration::Axiom {
                    name,
                    level_params,
                    ty,
                })
            }
            ("def", n) if n >= 5 => {
                let name = name_at(self, 1)?;
                let level_params = self.params(&items[2])?;
                let ty = self.closed(&items[3])?;
                let value = self.closed(&items[4])?;
                let hints = match items.get(5).and_then(Sx::atom) {
                    Some(":abbrev") => Hints::Abbrev,
                    Some(":opaque") => Hints::Opaque,
                    _ => Hints::Regular(definition_height(self.store, value, self.heights)),
                };
                Ok(Declaration::Definition {
                    name,
                    level_params,
                    ty,
                    value,
                    hints,
                })
            }
            ("theorem", 5) => {
                let name = name_at(self, 1)?;
                let level_params = self.params(&items[2])?;
                let ty = self.closed(&items[3])?;
                let value = self.closed(&items[4])?;
                Ok(Declaration::Theorem {
                    name,
                    level_params,
                    ty,
                    value,
                })
            }
            ("inductive", n) if n >= 4 => {
                let level_params = self.params(&items[1])?;
                let num_params: u32 = items[2]
                    .atom()
                    .and_then(|a| a.parse().ok())
                    .ok_or("raw prelude: parameter count")?;
                let mut types = Vec::new();
                for group in &items[3..] {
                    let g = group.list().ok_or("raw prelude: inductive group")?;
                    let tname = self.store.name(
                        g.first()
                            .and_then(Sx::atom)
                            .ok_or("raw prelude: type name")?,
                    );
                    let ty = self.closed(g.get(1).ok_or("raw prelude: type")?)?;
                    let mut ctors = Vec::new();
                    for c in &g[2..] {
                        match c.list() {
                            Some([Sx::Atom(cn, _), ct]) => {
                                let cname = self.store.name(cn);
                                ctors.push((cname, self.closed(ct)?));
                            }
                            _ => return bad("constructor", c),
                        }
                    }
                    types.push(InductiveType {
                        name: tname,
                        ty,
                        ctors,
                    });
                }
                Ok(Declaration::Inductive(InductiveDecl {
                    level_params,
                    num_params,
                    types,
                }))
            }
            _ => bad("declaration form", sx),
        }
    }
}

/// One more than the greatest height of a definition `value` mentions.
pub fn definition_height(store: &Store, value: ExprId, heights: &dyn Fn(NameId) -> u32) -> u32 {
    let mut h = 0;
    store.find_expr(value, &mut |s, e| {
        if let Some(n) = s.const_name(e) {
            h = h.max(heights(n));
        }
        false
    });
    h + 1
}

/// Reads every declaration form in `text`.
pub fn read_decls(
    store: &mut Store,
    text: &str,
    heights: &dyn Fn(NameId) -> u32,
) -> Result<Vec<Declaration>, String> {
    let forms = parse_sexps(text).map_err(|e| e.to_string())?;
    let mut r = RawReader::new(store, heights);
    forms.iter().map(|f| r.decl(f)).collect()
}
