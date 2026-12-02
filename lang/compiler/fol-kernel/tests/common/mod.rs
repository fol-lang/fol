//! Test support: an s-expression authoring syntax compiled to export text.
//!
//! The checked-in `.export` corpus files are generated from `.sexp` sources
//! by this module; the kernel itself only ever reads the `.export` files.
//!
//! Terms: `123` literal, `"s"` string, `Prop`, `Type`, `Name`, `Name.{u,1,u+1}`,
//! `(@ Name level...)`, `(Sort l)`, `(Type l)`, `(fun ((x T)...) b)`,
//! `(pi ((x T)...) b)`, `(-> A B C)`, `(let x T v b)`, `(proj S i e)`,
//! `(bvar i)`, `(f a b...)`. Levels: `3`, `u`, `u+1`, `(succ l)`, `(max a b)`,
//! `(imax a b)`. Declarations: `(axiom n (us) T)`, `(def n (us) T v [:abbrev |
//! :opaque | :height k])`, `(theorem n (us) T v)`, `(opaque n (us) T v)`,
//! `(quot)`, `(inductive (us) nparams (I T (c T)...)...)`.

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use fol_kernel::{
    write_export, BinderInfo, Declaration, ExprId, ExprKind, Hints, InductiveDecl, InductiveType,
    LevelId, NameId, Nat, Store,
};

#[derive(Clone, Debug)]
pub enum Sx {
    Atom(String),
    Str(String),
    List(Vec<Sx>),
}

impl Sx {
    pub fn atom(&self) -> Option<&str> {
        match self {
            Sx::Atom(a) => Some(a),
            _ => None,
        }
    }

    pub fn list(&self) -> Option<&[Sx]> {
        match self {
            Sx::List(items) => Some(items),
            _ => None,
        }
    }
}

pub fn parse(text: &str) -> Result<Vec<Sx>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut pos = 0;
    let mut stack: Vec<Vec<Sx>> = vec![Vec::new()];
    while pos < chars.len() {
        let c = chars[pos];
        if c == ';' {
            while pos < chars.len() && chars[pos] != '\n' {
                pos += 1;
            }
        } else if c.is_whitespace() {
            pos += 1;
        } else if c == '(' {
            stack.push(Vec::new());
            pos += 1;
        } else if c == ')' {
            let done = stack.pop().ok_or("unbalanced ')'")?;
            stack
                .last_mut()
                .ok_or("unbalanced ')'")?
                .push(Sx::List(done));
            pos += 1;
        } else if c == '"' {
            pos += 1;
            let mut s = String::new();
            while pos < chars.len() && chars[pos] != '"' {
                s.push(chars[pos]);
                pos += 1;
            }
            pos += 1;
            stack.last_mut().ok_or("bad string")?.push(Sx::Str(s));
        } else {
            let start = pos;
            while pos < chars.len()
                && !chars[pos].is_whitespace()
                && chars[pos] != '('
                && chars[pos] != ')'
            {
                pos += 1;
            }
            let atom: String = chars[start..pos].iter().collect();
            stack.last_mut().ok_or("bad atom")?.push(Sx::Atom(atom));
        }
    }
    if stack.len() != 1 {
        return Err("unbalanced '('".to_string());
    }
    Ok(stack.pop().unwrap_or_default())
}

pub struct Elab<'s> {
    pub store: &'s mut Store,
    heights: HashMap<NameId, u32>,
}

impl<'s> Elab<'s> {
    pub fn new(store: &'s mut Store) -> Elab<'s> {
        Elab {
            store,
            heights: HashMap::new(),
        }
    }

    fn level_atom(&mut self, text: &str) -> Result<LevelId, String> {
        if let Ok(k) = text.parse::<u64>() {
            return Ok(self.store.level_of_u64(k));
        }
        let (base, k) = match text.split_once('+') {
            Some((b, k)) => (
                b,
                k.parse::<u64>()
                    .map_err(|_| format!("bad level '{text}'"))?,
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
            Sx::Atom(a) => self.level_atom(a),
            Sx::List(items) => match items.first().and_then(Sx::atom) {
                Some("succ") if items.len() == 2 => {
                    let l = self.level(&items[1])?;
                    Ok(self.store.level_succ(l))
                }
                Some("max") if items.len() == 3 => {
                    let a = self.level(&items[1])?;
                    let b = self.level(&items[2])?;
                    Ok(self.store.level_max_core(a, b))
                }
                Some("imax") if items.len() == 3 => {
                    let a = self.level(&items[1])?;
                    let b = self.level(&items[2])?;
                    Ok(self.store.level_imax_core(a, b))
                }
                _ => Err(format!("bad level {sx:?}")),
            },
            Sx::Str(_) => Err("string as level".to_string()),
        }
    }

    fn binders(&self, sx: &Sx) -> Result<Vec<(String, Sx)>, String> {
        let items = sx.list().ok_or("binder list expected")?;
        items
            .iter()
            .map(|b| match b.list() {
                Some([Sx::Atom(n), t]) => Ok((n.clone(), t.clone())),
                _ => Err(format!("bad binder {b:?}")),
            })
            .collect()
    }

    pub fn term(&mut self, sx: &Sx, scope: &mut Vec<String>) -> Result<ExprId, String> {
        match sx {
            Sx::Str(s) => Ok(self.store.mk_str_lit(s)),
            Sx::Atom(a) => self.atom_term(a, scope),
            Sx::List(items) => {
                let head = items.first().ok_or("empty application")?;
                match head.atom() {
                    Some("fun") | Some("pi") if items.len() == 3 => {
                        let is_pi = head.atom() == Some("pi");
                        let bs = self.binders(&items[1])?;
                        let mut doms = Vec::new();
                        for (n, t) in &bs {
                            doms.push((n.clone(), self.term(t, scope)?));
                            scope.push(n.clone());
                        }
                        let body = self.term(&items[2], scope);
                        scope.truncate(scope.len() - bs.len());
                        let mut r = body?;
                        for (n, d) in doms.into_iter().rev() {
                            let name = self.store.name(&n);
                            r = if is_pi {
                                self.store.mk_pi(name, BinderInfo::Default, d, r)
                            } else {
                                self.store.mk_lambda(name, BinderInfo::Default, d, r)
                            };
                        }
                        Ok(r)
                    }
                    Some("->") if items.len() >= 3 => {
                        let mut doms = Vec::new();
                        for t in &items[1..items.len() - 1] {
                            doms.push(self.term(t, scope)?);
                            scope.push(String::new());
                        }
                        let body = self.term(&items[items.len() - 1], scope);
                        scope.truncate(scope.len() - doms.len());
                        let mut r = body?;
                        let anon = self.store.anonymous();
                        for d in doms.into_iter().rev() {
                            r = self.store.mk_pi(anon, BinderInfo::Default, d, r);
                        }
                        Ok(r)
                    }
                    Some("Sort") if items.len() == 2 => {
                        let l = self.level(&items[1])?;
                        Ok(self.store.mk_sort(l))
                    }
                    Some("Type") if items.len() == 2 => {
                        let l = self.level(&items[1])?;
                        let s = self.store.level_succ(l);
                        Ok(self.store.mk_sort(s))
                    }
                    Some("let") if items.len() == 5 => {
                        let n = items[1].atom().ok_or("let name")?.to_string();
                        let t = self.term(&items[2], scope)?;
                        let v = self.term(&items[3], scope)?;
                        scope.push(n.clone());
                        let b = self.term(&items[4], scope);
                        scope.pop();
                        let name = self.store.name(&n);
                        Ok(self.store.mk_let(name, t, v, b?))
                    }
                    Some("proj") if items.len() == 4 => {
                        let s = self.store.name(items[1].atom().ok_or("proj struct")?);
                        let i: u32 = items[2]
                            .atom()
                            .and_then(|a| a.parse().ok())
                            .ok_or("proj index")?;
                        let e = self.term(&items[3], scope)?;
                        Ok(self.store.mk_proj(s, i, e))
                    }
                    Some("@") if items.len() >= 2 => {
                        let n = self.store.name(items[1].atom().ok_or("@ name")?);
                        let mut ls = Vec::new();
                        for l in &items[2..] {
                            ls.push(self.level(l)?);
                        }
                        Ok(self.store.mk_const(n, &ls))
                    }
                    Some("bvar") if items.len() == 2 => {
                        let i: u32 = items[1]
                            .atom()
                            .and_then(|a| a.parse().ok())
                            .ok_or("bvar index")?;
                        Ok(self.store.mk_bvar(i))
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

    fn atom_term(&mut self, a: &str, scope: &[String]) -> Result<ExprId, String> {
        if !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit()) {
            let n = Nat::parse_decimal(a).ok_or("bad literal")?;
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
                .ok_or_else(|| format!("bad constant '{a}'"))?;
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
        let items = sx.list().ok_or("universe parameter list expected")?;
        items
            .iter()
            .map(|p| {
                p.atom()
                    .map(|a| self.store.name(a))
                    .ok_or_else(|| "bad parameter".to_string())
            })
            .collect()
    }

    fn height_of(&self, e: ExprId) -> u32 {
        let mut seen = HashSet::new();
        let mut stack = vec![e];
        let mut h = 0;
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur) {
                continue;
            }
            match self.store.kind(cur) {
                ExprKind::Const(n, _) => h = h.max(*self.heights.get(&n).unwrap_or(&0)),
                ExprKind::App(f, a) => stack.extend([f, a]),
                ExprKind::Lam(_, _, t, b) | ExprKind::Pi(_, _, t, b) => stack.extend([t, b]),
                ExprKind::Let(_, t, v, b) => stack.extend([t, v, b]),
                ExprKind::Proj(_, _, x) => stack.push(x),
                _ => {}
            }
        }
        h + 1
    }

    pub fn decl(&mut self, sx: &Sx) -> Result<Declaration, String> {
        let items = sx.list().ok_or("declaration expected")?;
        let head = items
            .first()
            .and_then(Sx::atom)
            .ok_or("declaration keyword expected")?;
        let name_of = |me: &mut Self, i: usize| -> Result<NameId, String> {
            Ok(me
                .store
                .name(items.get(i).and_then(Sx::atom).ok_or("declaration name")?))
        };
        match head {
            "quot" => Ok(Declaration::Quot),
            "axiom" if items.len() == 4 => {
                let name = name_of(self, 1)?;
                let level_params = self.params(&items[2])?;
                let ty = self.closed(&items[3])?;
                Ok(Declaration::Axiom {
                    name,
                    level_params,
                    ty,
                })
            }
            "def" if items.len() >= 5 => {
                let name = name_of(self, 1)?;
                let level_params = self.params(&items[2])?;
                let ty = self.closed(&items[3])?;
                let value = self.closed(&items[4])?;
                let hints = match items.get(5).and_then(Sx::atom) {
                    Some(":abbrev") => Hints::Abbrev,
                    Some(":opaque") => Hints::Opaque,
                    Some(":height") => Hints::Regular(
                        items
                            .get(6)
                            .and_then(Sx::atom)
                            .and_then(|a| a.parse().ok())
                            .ok_or("height")?,
                    ),
                    _ => Hints::Regular(self.height_of(value)),
                };
                if let Hints::Regular(h) = hints {
                    self.heights.insert(name, h);
                }
                Ok(Declaration::Definition {
                    name,
                    level_params,
                    ty,
                    value,
                    hints,
                })
            }
            "theorem" | "opaque" if items.len() == 5 => {
                let name = name_of(self, 1)?;
                let level_params = self.params(&items[2])?;
                let ty = self.closed(&items[3])?;
                let value = self.closed(&items[4])?;
                Ok(if head == "theorem" {
                    Declaration::Theorem {
                        name,
                        level_params,
                        ty,
                        value,
                    }
                } else {
                    Declaration::Opaque {
                        name,
                        level_params,
                        ty,
                        value,
                    }
                })
            }
            "inductive" if items.len() >= 4 => {
                let level_params = self.params(&items[1])?;
                let num_params: u32 = items[2]
                    .atom()
                    .and_then(|a| a.parse().ok())
                    .ok_or("parameter count")?;
                let mut types = Vec::new();
                for group in &items[3..] {
                    let g = group.list().ok_or("inductive type group")?;
                    let tname = self
                        .store
                        .name(g.first().and_then(Sx::atom).ok_or("type name")?);
                    let ty = self.closed(g.get(1).ok_or("type")?)?;
                    let mut ctors = Vec::new();
                    for c in &g[2..] {
                        match c.list() {
                            Some([Sx::Atom(cn), ct]) => {
                                let cname = self.store.name(cn);
                                ctors.push((cname, self.closed(ct)?));
                            }
                            _ => return Err(format!("bad constructor {c:?}")),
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
            _ => Err(format!("unknown declaration form '{head}'")),
        }
    }
}

/// Elaborates one closed term written in the authoring syntax.
pub fn term(store: &mut Store, text: &str) -> ExprId {
    let forms = parse(text).expect("term parses");
    assert_eq!(forms.len(), 1, "exactly one term");
    Elab::new(store).closed(&forms[0]).expect("term elaborates")
}

/// The core corpus, checked.
pub fn core_kernel() -> fol_kernel::Kernel {
    let text = read_corpus("core.export");
    let (kernel, result) = fol_kernel::check_export(&text, fol_kernel::Limits::default());
    if let Err(r) = result {
        panic!("core.export rejected: {r}");
    }
    kernel
}

/// Compiles declaration forms to export text.
pub fn export_of(forms: &[Sx]) -> Result<String, String> {
    let mut store = Store::new();
    let mut elab = Elab::new(&mut store);
    let mut decls = Vec::new();
    for f in forms {
        decls.push(elab.decl(f)?);
    }
    Ok(write_export(&store, &decls))
}

pub fn export_of_text(text: &str) -> Result<String, String> {
    export_of(&parse(text)?)
}

pub fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
}

pub fn read_corpus(name: &str) -> String {
    let path = corpus_dir().join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// A negative case: its name, the rule it must violate, and its options.
pub struct NegativeCase {
    pub name: String,
    pub rule: String,
    pub empty_base: bool,
    pub fuel: Option<u64>,
    pub decls: Vec<Sx>,
}

pub fn negative_cases() -> Vec<NegativeCase> {
    let forms = parse(&read_corpus("negative.sexp")).expect("negative.sexp parses");
    forms
        .into_iter()
        .map(|f| {
            let items = f.list().expect("case form").to_vec();
            assert_eq!(
                items[0].atom(),
                Some("case"),
                "negative.sexp holds only (case ...) forms"
            );
            let name = items[1].atom().expect("case name").to_string();
            let rule = items[2].atom().expect("case rule").to_string();
            let mut empty_base = false;
            let mut fuel = None;
            let mut i = 3;
            while let Some(opt) = items.get(i).and_then(Sx::atom) {
                match opt {
                    ":base-empty" => {
                        empty_base = true;
                        i += 1;
                    }
                    ":fuel" => {
                        fuel = items
                            .get(i + 1)
                            .and_then(Sx::atom)
                            .and_then(|a| a.parse().ok());
                        i += 2;
                    }
                    other => panic!("unknown case option {other}"),
                }
            }
            NegativeCase {
                name,
                rule,
                empty_base,
                fuel,
                decls: items[i..].to_vec(),
            }
        })
        .collect()
}

/// Runs `f` on a thread with a large stack, so deep reductions in debug builds fit.
pub fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(f)
        .expect("spawn test thread")
        .join()
        .expect("test thread panicked")
}
