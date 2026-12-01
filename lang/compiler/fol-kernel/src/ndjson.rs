//! The NDJSON export format of current `lean4export` (format 3.x).
//!
//! Every line is one JSON object. Term objects carry their index under `in`
//! (names), `il` (levels), or `ie` (expressions); indices need not be dense
//! or ordered, but each is defined once, before it is used. Index 0 of names
//! is the anonymous name and index 0 of levels is `zero`.
//!
//! ```text
//! {"in":n,"str":{"pre":n,"str":s}}         {"in":n,"num":{"pre":n,"i":k}}
//! {"il":u,"succ":u}  {"il":u,"max":[u,u]}  {"il":u,"imax":[u,u]}  {"il":u,"param":n}
//! {"ie":e,"bvar":k}  {"ie":e,"sort":u}     {"ie":e,"const":{"name":n,"us":[u*]}}
//! {"ie":e,"app":{"fn":e,"arg":e}}
//! {"ie":e,"lam":{"name":n,"type":e,"body":e,"binderInfo":b}}      (also "forallE")
//! {"ie":e,"letE":{"name":n,"type":e,"value":e,"body":e,"nondep":bool}}
//! {"ie":e,"proj":{"typeName":n,"idx":k,"struct":e}}
//! {"ie":e,"natVal":"digits"}  {"ie":e,"strVal":s}  {"ie":e,"mdata":{"expr":e,"data":{..}}}
//! ```
//!
//! `b` is `default`, `implicit`, `strictImplicit`, or `instImplicit`; `mdata`
//! is its inner expression. Declarations:
//!
//! ```text
//! {"meta":{..}}                                         ignored
//! {"axiom":{"name","levelParams","type","isUnsafe"}}
//! {"def":{"name","levelParams","type","value","hints","safety","all"}}
//!     hints: "opaque" | "abbrev" | {"regular":h}
//!     safety: "safe" | "unsafe" | "partial"
//! {"thm":{"name","levelParams","type","value","all"}}
//! {"opaque":{"name","levelParams","type","value","isUnsafe","all"}}
//! {"quot":{"name","levelParams","type","kind"}}         kind: type | ctor | lift | ind
//! {"inductive":{"types":[..],"ctors":[..],"recs":[..]}}
//!     type:  name levelParams type numParams numIndices all ctors numNested
//!            isRec isReflexive isUnsafe
//!     ctor:  name levelParams type induct cidx numParams numFields isUnsafe
//!     rec:   name levelParams type all numParams numIndices numMotives
//!            numMinors rules:[{ctor,nfields,rhs}] k isUnsafe
//! ```
//!
//! An `inductive` object carries one declaration and a batch of generated claims.
//! The first `quot` object declares the quotient package, and every `quot`
//! object is a claim. Unsafe and partial definitions are unavailable to the
//! safe kernel.

use std::collections::VecDeque;

use crate::env::{Declaration, Hints, InductiveDecl, InductiveType, QuotKind};
use crate::error::KernelError;
use crate::export::{
    export_err, quot_kind, DefinitionSafety, ExportItem, Generated, GeneratedKind, ReaderLimits,
};
use crate::expr::BinderInfo;
use crate::hash::FxMap;
use crate::json::{self, Json};
use crate::nat::Nat;
use crate::store::{ExprId, LevelId, NameId, Store};

pub(crate) struct NdjsonReader {
    names: FxMap<u64, (NameId, u32)>,
    levels: FxMap<u64, (LevelId, u32)>,
    exprs: FxMap<u64, ExprId>,
    quot_declared: bool,
    limits: ReaderLimits,
}

type R<T> = Result<T, KernelError>;

struct At(usize);

impl At {
    fn err(&self, message: impl Into<String>) -> KernelError {
        export_err(self.0, message)
    }

    fn field<'a, 't>(&self, obj: &'a Json<'t>, key: &str) -> R<&'a Json<'t>> {
        obj.get(key)
            .ok_or_else(|| self.err(format!("missing field '{key}'")))
    }

    fn u64(&self, obj: &Json, key: &str) -> R<u64> {
        self.field(obj, key)?
            .as_u64()
            .ok_or_else(|| self.err(format!("field '{key}' is not a natural number")))
    }

    fn u32(&self, obj: &Json, key: &str) -> R<u32> {
        let v = self.u64(obj, key)?;
        u32::try_from(v).map_err(|_| self.err(format!("field '{key}' is out of range")))
    }

    fn bool(&self, obj: &Json, key: &str) -> R<bool> {
        self.field(obj, key)?
            .as_bool()
            .ok_or_else(|| self.err(format!("field '{key}' is not a boolean")))
    }

    fn str<'a>(&self, obj: &'a Json, key: &str) -> R<&'a str> {
        self.field(obj, key)?
            .as_str()
            .ok_or_else(|| self.err(format!("field '{key}' is not a string")))
    }

    fn array<'a, 't>(&self, obj: &'a Json<'t>, key: &str) -> R<&'a [Json<'t>]> {
        self.field(obj, key)?
            .as_array()
            .ok_or_else(|| self.err(format!("field '{key}' is not an array")))
    }

    fn safe(&self, obj: &Json) -> R<()> {
        if obj.get("isUnsafe").and_then(Json::as_bool) == Some(true) {
            return Err(self.err("unsafe declarations are not supported"));
        }
        Ok(())
    }
}

impl NdjsonReader {
    pub(crate) fn new(store: &Store, limits: ReaderLimits) -> NdjsonReader {
        let mut names = FxMap::default();
        names.insert(0, (store.anonymous(), 0));
        let mut levels = FxMap::default();
        levels.insert(0, (store.level_zero(), 1));
        NdjsonReader {
            names,
            levels,
            exprs: FxMap::default(),
            quot_declared: false,
            limits,
        }
    }

    pub(crate) fn finish(&mut self, _line: usize) -> R<()> {
        Ok(())
    }

    fn name(&self, at: &At, i: u64) -> R<NameId> {
        self.names
            .get(&i)
            .map(|&(n, _)| n)
            .ok_or_else(|| at.err(format!("undefined name index {i}")))
    }

    fn level(&self, at: &At, i: u64) -> R<(LevelId, u32)> {
        self.levels
            .get(&i)
            .copied()
            .ok_or_else(|| at.err(format!("undefined level index {i}")))
    }

    fn expr(&self, at: &At, i: u64) -> R<ExprId> {
        self.exprs
            .get(&i)
            .copied()
            .ok_or_else(|| at.err(format!("undefined expression index {i}")))
    }

    fn name_field(&self, at: &At, obj: &Json, key: &str) -> R<NameId> {
        self.name(at, at.u64(obj, key)?)
    }

    fn expr_field(&self, at: &At, obj: &Json, key: &str) -> R<ExprId> {
        self.expr(at, at.u64(obj, key)?)
    }

    fn names_field(&self, at: &At, obj: &Json, key: &str) -> R<Vec<NameId>> {
        let items = at.array(obj, key)?;
        if items.len() > self.limits.max_block_items {
            return Err(at.err(format!("field '{key}' is too long")));
        }
        items
            .iter()
            .map(|v| {
                let i = v
                    .as_u64()
                    .ok_or_else(|| at.err(format!("field '{key}' holds a non-index")))?;
                self.name(at, i)
            })
            .collect()
    }

    pub(crate) fn line(
        &mut self,
        store: &mut Store,
        line: usize,
        text: &str,
        out: &mut VecDeque<(usize, ExportItem)>,
    ) -> R<()> {
        let at = At(line);
        let obj = json::parse(text).map_err(|m| at.err(m))?;
        let fields = obj
            .as_object()
            .ok_or_else(|| at.err("a line is not a JSON object"))?;
        if obj.get("in").is_some() {
            return self.name_line(store, &at, &obj);
        }
        if obj.get("il").is_some() {
            return self.level_line(store, &at, &obj);
        }
        if obj.get("ie").is_some() {
            return self.expr_line(store, &at, &obj);
        }
        let [(key, body)] = fields else {
            return Err(at.err("a declaration line must hold exactly one key"));
        };
        let decl = match key.as_ref() {
            "meta" => return Ok(()),
            "axiom" => {
                at.safe(body)?;
                Declaration::Axiom {
                    name: self.name_field(&at, body, "name")?,
                    level_params: self.names_field(&at, body, "levelParams")?,
                    ty: self.expr_field(&at, body, "type")?,
                }
            }
            "def" => {
                let safety = match at.str(body, "safety")? {
                    "safe" => None,
                    "unsafe" => Some(DefinitionSafety::Unsafe),
                    "partial" => Some(DefinitionSafety::Partial),
                    _ => return Err(at.err("unknown definition safety")),
                };
                let hints = match at.field(body, "hints")? {
                    Json::Str(s) if s == "opaque" => Hints::Opaque,
                    Json::Str(s) if s == "abbrev" => Hints::Abbrev,
                    h => {
                        let height = h
                            .get("regular")
                            .and_then(Json::as_u64)
                            .ok_or_else(|| at.err("unknown reducibility hint"))?;
                        Hints::Regular(height.min(u32::MAX as u64) as u32)
                    }
                };
                let name = self.name_field(&at, body, "name")?;
                let level_params = self.names_field(&at, body, "levelParams")?;
                let ty = self.expr_field(&at, body, "type")?;
                let value = self.expr_field(&at, body, "value")?;
                if let Some(safety) = safety {
                    out.push_back((line, ExportItem::UnavailableDefinition { name, safety }));
                    return Ok(());
                }
                Declaration::Definition {
                    name,
                    level_params,
                    ty,
                    value,
                    hints,
                }
            }
            "thm" => Declaration::Theorem {
                name: self.name_field(&at, body, "name")?,
                level_params: self.names_field(&at, body, "levelParams")?,
                ty: self.expr_field(&at, body, "type")?,
                value: self.expr_field(&at, body, "value")?,
            },
            "opaque" => {
                at.safe(body)?;
                Declaration::Opaque {
                    name: self.name_field(&at, body, "name")?,
                    level_params: self.names_field(&at, body, "levelParams")?,
                    ty: self.expr_field(&at, body, "type")?,
                    value: self.expr_field(&at, body, "value")?,
                }
            }
            "quot" => return self.quot(store, &at, body, out),
            "inductive" => return self.inductive(&at, body, out),
            other => return Err(at.err(format!("unknown declaration kind '{other}'"))),
        };
        out.push_back((line, ExportItem::Declaration(decl)));
        Ok(())
    }

    fn name_line(&mut self, store: &mut Store, at: &At, obj: &Json) -> R<()> {
        let index = at.u64(obj, "in")?;
        let (n, depth) = if let Some(s) = obj.get("str") {
            let (parent, d) = self.parent(at, s)?;
            let component = at.str(s, "str")?;
            (store.name_str(parent, component), d + 1)
        } else if let Some(k) = obj.get("num") {
            let (parent, d) = self.parent(at, k)?;
            (store.name_num(parent, at.u64(k, "i")?), d + 1)
        } else {
            return Err(at.err("a name is neither 'str' nor 'num'"));
        };
        if depth > self.limits.max_name_depth {
            return Err(at.err("name too deep"));
        }
        if self.names.insert(index, (n, depth)).is_some() {
            return Err(at.err(format!("name index {index} defined twice")));
        }
        Ok(())
    }

    fn parent(&self, at: &At, obj: &Json) -> R<(NameId, u32)> {
        let i = at.u64(obj, "pre")?;
        self.names
            .get(&i)
            .copied()
            .ok_or_else(|| at.err(format!("undefined name index {i}")))
    }

    fn level_line(&mut self, store: &mut Store, at: &At, obj: &Json) -> R<()> {
        let index = at.u64(obj, "il")?;
        let pair = |v: &Json| -> R<(u64, u64)> {
            match v.as_array() {
                Some([a, b]) => match (a.as_u64(), b.as_u64()) {
                    (Some(a), Some(b)) => Ok((a, b)),
                    _ => Err(at.err("a level pair holds a non-index")),
                },
                _ => Err(at.err("expected a pair of level indices")),
            }
        };
        let (l, depth) = if obj.get("succ").is_some() {
            let (a, d) = self.level(at, at.u64(obj, "succ")?)?;
            (store.level_succ(a), d + 1)
        } else if let Some(v) = obj.get("max").or_else(|| obj.get("imax")) {
            let (i, j) = pair(v)?;
            let ((a, da), (b, db)) = (self.level(at, i)?, self.level(at, j)?);
            let l = if obj.get("max").is_some() {
                store.level_max_core(a, b)
            } else {
                store.level_imax_core(a, b)
            };
            (l, da.max(db) + 1)
        } else if obj.get("param").is_some() {
            let n = self.name_field(at, obj, "param")?;
            (store.level_param(n), 1)
        } else {
            return Err(at.err("unknown level kind"));
        };
        if depth > self.limits.max_level_depth {
            return Err(at.err("level too deep"));
        }
        if self.levels.insert(index, (l, depth)).is_some() {
            return Err(at.err(format!("level index {index} defined twice")));
        }
        Ok(())
    }

    fn binder(at: &At, obj: &Json) -> R<BinderInfo> {
        match at.str(obj, "binderInfo")? {
            "default" => Ok(BinderInfo::Default),
            "implicit" => Ok(BinderInfo::Implicit),
            "strictImplicit" => Ok(BinderInfo::StrictImplicit),
            "instImplicit" => Ok(BinderInfo::InstImplicit),
            other => Err(at.err(format!("unknown binder info '{other}'"))),
        }
    }

    fn expr_line(&mut self, store: &mut Store, at: &At, obj: &Json) -> R<()> {
        let index = at.u64(obj, "ie")?;
        let e = if obj.get("bvar").is_some() {
            let i = at.u64(obj, "bvar")?;
            if i >= u32::MAX as u64 {
                return Err(at.err("bound variable index out of range"));
            }
            store.mk_bvar(i as u32)
        } else if obj.get("sort").is_some() {
            let (l, _) = self.level(at, at.u64(obj, "sort")?)?;
            store.mk_sort(l)
        } else if let Some(c) = obj.get("const") {
            let n = self.name_field(at, c, "name")?;
            let us = at.array(c, "us")?;
            let mut ls = Vec::with_capacity(us.len());
            for u in us {
                let i = u.as_u64().ok_or_else(|| at.err("'us' holds a non-index"))?;
                ls.push(self.level(at, i)?.0);
            }
            store.mk_const(n, &ls)
        } else if let Some(a) = obj.get("app") {
            let f = self.expr_field(at, a, "fn")?;
            let x = self.expr_field(at, a, "arg")?;
            store.mk_app(f, x)
        } else if let Some(b) = obj.get("lam").or_else(|| obj.get("forallE")) {
            let n = self.name_field(at, b, "name")?;
            let d = self.expr_field(at, b, "type")?;
            let body = self.expr_field(at, b, "body")?;
            let bi = Self::binder(at, b)?;
            if obj.get("lam").is_some() {
                store.mk_lambda(n, bi, d, body)
            } else {
                store.mk_pi(n, bi, d, body)
            }
        } else if let Some(l) = obj.get("letE") {
            let n = self.name_field(at, l, "name")?;
            let ty = self.expr_field(at, l, "type")?;
            let v = self.expr_field(at, l, "value")?;
            let body = self.expr_field(at, l, "body")?;
            store.mk_let(n, ty, v, body)
        } else if let Some(p) = obj.get("proj") {
            let s = self.name_field(at, p, "typeName")?;
            let i = at.u32(p, "idx")?;
            let x = self.expr_field(at, p, "struct")?;
            store.mk_proj(s, i, x)
        } else if obj.get("natVal").is_some() {
            let digits = at.str(obj, "natVal")?;
            if digits.len() > self.limits.max_literal_digits {
                return Err(at.err("literal too long"));
            }
            let n = Nat::parse_decimal(digits).ok_or_else(|| at.err("malformed literal"))?;
            store.mk_nat_lit(n)
        } else if obj.get("strVal").is_some() {
            let s = at.str(obj, "strVal")?;
            if s.len() > self.limits.max_literal_digits {
                return Err(at.err("literal too long"));
            }
            store.mk_str_lit(s)
        } else if let Some(m) = obj.get("mdata") {
            self.expr_field(at, m, "expr")?
        } else {
            return Err(at.err("unknown expression kind"));
        };
        if store.depth(e) > self.limits.max_expr_depth {
            return Err(at.err("expression too deep"));
        }
        if self.exprs.insert(index, e).is_some() {
            return Err(at.err(format!("expression index {index} defined twice")));
        }
        Ok(())
    }

    fn quot(
        &mut self,
        store: &Store,
        at: &At,
        body: &Json,
        out: &mut VecDeque<(usize, ExportItem)>,
    ) -> R<()> {
        let name = self.name_field(at, body, "name")?;
        let kind = match at.str(body, "kind")? {
            "type" => QuotKind::Type,
            "ctor" => QuotKind::Mk,
            "lift" => QuotKind::Lift,
            "ind" => QuotKind::Ind,
            other => return Err(at.err(format!("unknown quotient kind '{other}'"))),
        };
        if quot_kind(store, name) != Some(kind) {
            return Err(at.err("the quotient kind does not match the constant's name"));
        }
        if !self.quot_declared {
            self.quot_declared = true;
            out.push_back((at.0, ExportItem::Declaration(Declaration::Quot)));
        }
        let claim = Generated {
            name,
            level_params: self.names_field(at, body, "levelParams")?,
            ty: self.expr_field(at, body, "type")?,
            kind: GeneratedKind::Quot(kind),
        };
        out.push_back((at.0, ExportItem::Generated(claim)));
        Ok(())
    }

    fn inductive(
        &mut self,
        at: &At,
        body: &Json,
        out: &mut VecDeque<(usize, ExportItem)>,
    ) -> R<()> {
        let types = at.array(body, "types")?;
        let ctors = at.array(body, "ctors")?;
        let recs = at.array(body, "recs")?;
        let first = types
            .first()
            .ok_or_else(|| at.err("an inductive block declares no types"))?;
        if [types.len(), ctors.len(), recs.len()]
            .into_iter()
            .any(|n| n > self.limits.max_block_items)
        {
            return Err(at.err("an inductive declaration array is too long"));
        }
        let level_params = self.names_field(at, first, "levelParams")?;
        let num_params = at.u32(first, "numParams")?;
        let mut by_ctor: FxMap<NameId, VecDeque<usize>> = FxMap::default();
        let mut ctor_claims = Vec::with_capacity(ctors.len());
        for c in ctors {
            at.safe(c)?;
            let name = self.name_field(at, c, "name")?;
            by_ctor
                .entry(name)
                .or_default()
                .push_back(ctor_claims.len());
            ctor_claims.push(Some(Generated {
                name,
                level_params: self.names_field(at, c, "levelParams")?,
                ty: self.expr_field(at, c, "type")?,
                kind: GeneratedKind::Constructor {
                    induct: self.name_field(at, c, "induct")?,
                    cidx: at.u32(c, "cidx")?,
                    num_params: at.u32(c, "numParams")?,
                    num_fields: at.u32(c, "numFields")?,
                },
            }));
        }
        let mut decl_types = Vec::new();
        let mut claims = Vec::new();
        for t in types {
            at.safe(t)?;
            let name = self.name_field(at, t, "name")?;
            let lps = self.names_field(at, t, "levelParams")?;
            if lps != level_params || at.u32(t, "numParams")? != num_params {
                return Err(at.err("the types of one inductive block disagree on the block"));
            }
            let ty = self.expr_field(at, t, "type")?;
            let ctor_names = self.names_field(at, t, "ctors")?;
            let mut type_ctors = Vec::new();
            let mut type_claims = Vec::new();
            for &cn in &ctor_names {
                let index = by_ctor
                    .get_mut(&cn)
                    .and_then(VecDeque::pop_front)
                    .ok_or_else(|| at.err("a listed constructor has no constructor object"))?;
                let claim = ctor_claims[index]
                    .take()
                    .expect("constructor object used once");
                if !matches!(claim.kind, GeneratedKind::Constructor { induct, .. } if induct == name)
                {
                    return Err(at.err("a constructor names another type as its inductive"));
                }
                if claim.level_params != level_params {
                    return Err(at.err("constructor universe parameters differ from its block's"));
                }
                type_ctors.push((cn, claim.ty));
                type_claims.push(claim);
            }
            claims.push(Generated {
                name,
                level_params: lps,
                ty,
                kind: GeneratedKind::Inductive {
                    num_params,
                    num_indices: at.u32(t, "numIndices")?,
                    all: self.names_field(at, t, "all")?,
                    ctors: ctor_names,
                    num_nested: at.u32(t, "numNested")?,
                    is_rec: at.bool(t, "isRec")?,
                    is_reflexive: at.bool(t, "isReflexive")?,
                },
            });
            claims.extend(type_claims);
            decl_types.push(InductiveType {
                name,
                ty,
                ctors: type_ctors,
            });
        }
        claims.extend(ctor_claims.into_iter().flatten());
        for r in recs {
            at.safe(r)?;
            let mut rules = Vec::new();
            for rule in at.array(r, "rules")? {
                rules.push((
                    self.name_field(at, rule, "ctor")?,
                    at.u32(rule, "nfields")?,
                    self.expr_field(at, rule, "rhs")?,
                ));
            }
            claims.push(Generated {
                name: self.name_field(at, r, "name")?,
                level_params: self.names_field(at, r, "levelParams")?,
                ty: self.expr_field(at, r, "type")?,
                kind: GeneratedKind::Recursor {
                    all: self.names_field(at, r, "all")?,
                    num_params: at.u32(r, "numParams")?,
                    num_indices: at.u32(r, "numIndices")?,
                    num_motives: at.u32(r, "numMotives")?,
                    num_minors: at.u32(r, "numMinors")?,
                    rules,
                    k: at.bool(r, "k")?,
                },
            });
        }
        let declaration = InductiveDecl {
            level_params,
            num_params,
            types: decl_types,
        };
        out.push_back((
            at.0,
            ExportItem::InductiveBlock {
                declaration,
                claims,
            },
        ));
        Ok(())
    }
}
