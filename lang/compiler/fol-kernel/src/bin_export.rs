//! Compact binary serialization for kernel declarations (safe Rust, LEB128).

use crate::env::{Declaration, Hints, InductiveDecl, InductiveType};
use crate::expr::{BinderInfo, ExprKind};
use crate::hash::FxMap;
use crate::level::LevelKind;
use crate::name::NameKind;
use crate::nat::Nat;
use crate::store::{ExprId, LevelId, NameId, Store};

const MAGIC: &[u8; 4] = b"FKBN";
const VERSION: u8 = 1;

fn put_u64(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    put_u64(out, v as u64);
}

fn put_usize(out: &mut Vec<u8>, v: usize) {
    put_u64(out, v as u64);
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_usize(out, b.len());
    out.extend_from_slice(b);
}

fn put_nat(out: &mut Vec<u8>, nat: &Nat) {
    if let Some(v) = nat.to_u64() {
        out.push(0);
        put_u64(out, v);
    } else {
        out.push(1);
        let limbs = nat.as_limbs_for_bin();
        put_usize(out, limbs.len());
        for limb in limbs {
            out.extend_from_slice(&limb.to_le_bytes());
        }
    }
}

struct BinWriter<'a> {
    store: &'a Store,
    names: FxMap<NameId, u32>,
    levels: FxMap<LevelId, u32>,
    exprs: FxMap<ExprId, u32>,
    name_buf: Vec<u8>,
    level_buf: Vec<u8>,
    expr_buf: Vec<u8>,
    decl_buf: Vec<u8>,
}

impl<'a> BinWriter<'a> {
    fn new(store: &'a Store) -> Self {
        let mut names = FxMap::default();
        names.insert(store.anonymous(), 0);
        let mut levels = FxMap::default();
        levels.insert(store.level_zero(), 0);
        Self {
            store,
            names,
            levels,
            exprs: FxMap::default(),
            name_buf: Vec::new(),
            level_buf: Vec::new(),
            expr_buf: Vec::new(),
            decl_buf: Vec::new(),
        }
    }

    fn name(&mut self, n: NameId) -> u32 {
        if let Some(&i) = self.names.get(&n) {
            return i;
        }
        let mut chain = Vec::new();
        let mut cur = n;
        while !self.names.contains_key(&cur) {
            chain.push(cur);
            match self.store.name_kind(cur) {
                NameKind::Anonymous => break,
                NameKind::Str(p, _) | NameKind::Num(p, _) => cur = p,
            }
        }
        for id in chain.into_iter().rev() {
            if self.names.contains_key(&id) {
                continue;
            }
            match self.store.name_kind(id) {
                NameKind::Anonymous => {}
                NameKind::Str(p, s) => {
                    let pi = self.names[&p];
                    self.name_buf.push(1);
                    put_u32(&mut self.name_buf, pi);
                    put_bytes(&mut self.name_buf, self.store.str(s).as_bytes());
                }
                NameKind::Num(p, k) => {
                    let pi = self.names[&p];
                    self.name_buf.push(2);
                    put_u32(&mut self.name_buf, pi);
                    put_u64(&mut self.name_buf, k);
                }
            }
            let idx = self.names.len() as u32;
            self.names.insert(id, idx);
        }
        self.names[&n]
    }

    fn level(&mut self, root: LevelId) -> u32 {
        if let Some(&i) = self.levels.get(&root) {
            return i;
        }
        let mut stack = vec![(root, false)];
        while let Some((u, ready)) = stack.pop() {
            if self.levels.contains_key(&u) {
                continue;
            }
            if !ready {
                stack.push((u, true));
                match self.store.level_kind(u) {
                    LevelKind::Zero | LevelKind::Param(_) => {}
                    LevelKind::Succ(x) => stack.push((x, false)),
                    LevelKind::Max(a, b) | LevelKind::IMax(a, b) => {
                        stack.push((b, false));
                        stack.push((a, false));
                    }
                }
                continue;
            }
            match self.store.level_kind(u) {
                LevelKind::Zero => continue,
                LevelKind::Succ(x) => {
                    let xi = self.levels[&x];
                    self.level_buf.push(1);
                    put_u32(&mut self.level_buf, xi);
                }
                LevelKind::Max(a, b) => {
                    let (ai, bi) = (self.levels[&a], self.levels[&b]);
                    self.level_buf.push(2);
                    put_u32(&mut self.level_buf, ai);
                    put_u32(&mut self.level_buf, bi);
                }
                LevelKind::IMax(a, b) => {
                    let (ai, bi) = (self.levels[&a], self.levels[&b]);
                    self.level_buf.push(3);
                    put_u32(&mut self.level_buf, ai);
                    put_u32(&mut self.level_buf, bi);
                }
                LevelKind::Param(p) => {
                    let pi = self.name(p);
                    self.level_buf.push(4);
                    put_u32(&mut self.level_buf, pi);
                }
            }
            let idx = self.levels.len() as u32;
            self.levels.insert(u, idx);
        }
        self.levels[&root]
    }

    fn expr(&mut self, root: ExprId) -> u32 {
        if let Some(&i) = self.exprs.get(&root) {
            return i;
        }
        let mut stack = vec![(root, false)];
        while let Some((e, ready)) = stack.pop() {
            if self.exprs.contains_key(&e) {
                continue;
            }
            if !ready {
                stack.push((e, true));
                match self.store.kind(e) {
                    ExprKind::BVar(_)
                    | ExprKind::FVar(_)
                    | ExprKind::Sort(_)
                    | ExprKind::Const(_, _)
                    | ExprKind::NatLit(_)
                    | ExprKind::StrLit(_) => {}
                    ExprKind::App(f, a) => {
                        stack.push((a, false));
                        stack.push((f, false));
                    }
                    ExprKind::Lam(_, _, d, b) | ExprKind::Pi(_, _, d, b) => {
                        stack.push((b, false));
                        stack.push((d, false));
                    }
                    ExprKind::Let(_, t, v, b) => {
                        stack.push((b, false));
                        stack.push((v, false));
                        stack.push((t, false));
                    }
                    ExprKind::Proj(_, _, x) => stack.push((x, false)),
                }
                continue;
            }
            match self.store.kind(e) {
                ExprKind::BVar(i) => {
                    self.expr_buf.push(0);
                    put_u32(&mut self.expr_buf, i);
                }
                ExprKind::Sort(u) => {
                    let ui = self.level(u);
                    self.expr_buf.push(1);
                    put_u32(&mut self.expr_buf, ui);
                }
                ExprKind::Const(n, us) => {
                    let ni = self.name(n);
                    let ls: Vec<u32> = self
                        .store
                        .levels(us)
                        .iter()
                        .map(|&u| self.level(u))
                        .collect();
                    self.expr_buf.push(2);
                    put_u32(&mut self.expr_buf, ni);
                    put_usize(&mut self.expr_buf, ls.len());
                    for l in ls {
                        put_u32(&mut self.expr_buf, l);
                    }
                }
                ExprKind::App(f, a) => {
                    let (fi, ai) = (self.exprs[&f], self.exprs[&a]);
                    self.expr_buf.push(3);
                    put_u32(&mut self.expr_buf, fi);
                    put_u32(&mut self.expr_buf, ai);
                }
                ExprKind::Lam(n, bi, d, b) => {
                    let ni = self.name(n);
                    let (di, bbi) = (self.exprs[&d], self.exprs[&b]);
                    self.expr_buf.push(4);
                    self.expr_buf.push(encode_bi(bi));
                    put_u32(&mut self.expr_buf, ni);
                    put_u32(&mut self.expr_buf, di);
                    put_u32(&mut self.expr_buf, bbi);
                }
                ExprKind::Pi(n, bi, d, b) => {
                    let ni = self.name(n);
                    let (di, bbi) = (self.exprs[&d], self.exprs[&b]);
                    self.expr_buf.push(5);
                    self.expr_buf.push(encode_bi(bi));
                    put_u32(&mut self.expr_buf, ni);
                    put_u32(&mut self.expr_buf, di);
                    put_u32(&mut self.expr_buf, bbi);
                }
                ExprKind::Let(n, t, v, b) => {
                    let ni = self.name(n);
                    let (ti, vi, bbi) = (self.exprs[&t], self.exprs[&v], self.exprs[&b]);
                    self.expr_buf.push(6);
                    put_u32(&mut self.expr_buf, ni);
                    put_u32(&mut self.expr_buf, ti);
                    put_u32(&mut self.expr_buf, vi);
                    put_u32(&mut self.expr_buf, bbi);
                }
                ExprKind::NatLit(nid) => {
                    self.expr_buf.push(7);
                    put_nat(&mut self.expr_buf, self.store.nat(nid));
                }
                ExprKind::StrLit(sid) => {
                    self.expr_buf.push(8);
                    put_bytes(&mut self.expr_buf, self.store.str(sid).as_bytes());
                }
                ExprKind::Proj(s, i, x) => {
                    let si = self.name(s);
                    let xi = self.exprs[&x];
                    self.expr_buf.push(9);
                    put_u32(&mut self.expr_buf, si);
                    put_u32(&mut self.expr_buf, i);
                    put_u32(&mut self.expr_buf, xi);
                }
                ExprKind::FVar(f) => {
                    self.expr_buf.push(10);
                    put_u32(&mut self.expr_buf, f.0);
                }
            }
            let idx = self.exprs.len() as u32;
            self.exprs.insert(e, idx);
        }
        self.exprs[&root]
    }

    fn put_level_params(&mut self, params: &[NameId]) {
        put_usize(&mut self.decl_buf, params.len());
        for &p in params {
            let pi = self.name(p);
            put_u32(&mut self.decl_buf, pi);
        }
    }

    fn declaration(&mut self, decl: &Declaration) {
        match decl {
            Declaration::Axiom {
                name,
                level_params,
                ty,
            } => {
                let (n, t) = (self.name(*name), self.expr(*ty));
                self.decl_buf.push(0);
                put_u32(&mut self.decl_buf, n);
                put_u32(&mut self.decl_buf, t);
                self.put_level_params(level_params);
            }
            Declaration::Definition {
                name,
                level_params,
                ty,
                value,
                hints,
            } => {
                let (n, t, v) = (self.name(*name), self.expr(*ty), self.expr(*value));
                self.decl_buf.push(1);
                put_u32(&mut self.decl_buf, n);
                put_u32(&mut self.decl_buf, t);
                put_u32(&mut self.decl_buf, v);
                match hints {
                    Hints::Opaque => self.decl_buf.push(0),
                    Hints::Abbrev => self.decl_buf.push(1),
                    Hints::Regular(h) => {
                        self.decl_buf.push(2);
                        put_u32(&mut self.decl_buf, *h);
                    }
                }
                self.put_level_params(level_params);
            }
            Declaration::Theorem {
                name,
                level_params,
                ty,
                value,
            } => {
                let (n, t, v) = (self.name(*name), self.expr(*ty), self.expr(*value));
                self.decl_buf.push(2);
                put_u32(&mut self.decl_buf, n);
                put_u32(&mut self.decl_buf, t);
                put_u32(&mut self.decl_buf, v);
                self.put_level_params(level_params);
            }
            Declaration::Opaque {
                name,
                level_params,
                ty,
                value,
            } => {
                let (n, t, v) = (self.name(*name), self.expr(*ty), self.expr(*value));
                self.decl_buf.push(3);
                put_u32(&mut self.decl_buf, n);
                put_u32(&mut self.decl_buf, t);
                put_u32(&mut self.decl_buf, v);
                self.put_level_params(level_params);
            }
            Declaration::Quot => {
                self.decl_buf.push(4);
            }
            Declaration::Inductive(ind) => {
                self.decl_buf.push(5);
                put_u32(&mut self.decl_buf, ind.num_params);
                put_usize(&mut self.decl_buf, ind.types.len());
                for it in &ind.types {
                    let (n, t) = (self.name(it.name), self.expr(it.ty));
                    put_u32(&mut self.decl_buf, n);
                    put_u32(&mut self.decl_buf, t);
                    put_usize(&mut self.decl_buf, it.ctors.len());
                    for &(c, ct) in &it.ctors {
                        let (cn, cti) = (self.name(c), self.expr(ct));
                        put_u32(&mut self.decl_buf, cn);
                        put_u32(&mut self.decl_buf, cti);
                    }
                }
                self.put_level_params(&ind.level_params);
            }
        }
    }

    fn finish(self, decl_count: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            32 + self.name_buf.len()
                + self.level_buf.len()
                + self.expr_buf.len()
                + self.decl_buf.len(),
        );
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        put_usize(&mut out, self.names.len() - 1);
        put_usize(&mut out, self.levels.len() - 1);
        put_usize(&mut out, self.exprs.len());
        put_usize(&mut out, decl_count);
        out.extend_from_slice(&self.name_buf);
        out.extend_from_slice(&self.level_buf);
        out.extend_from_slice(&self.expr_buf);
        out.extend_from_slice(&self.decl_buf);
        out
    }
}

fn encode_bi(bi: BinderInfo) -> u8 {
    match bi {
        BinderInfo::Default => 0,
        BinderInfo::Implicit => 1,
        BinderInfo::StrictImplicit => 2,
        BinderInfo::InstImplicit => 3,
    }
}

fn decode_bi(b: u8) -> Option<BinderInfo> {
    match b {
        0 => Some(BinderInfo::Default),
        1 => Some(BinderInfo::Implicit),
        2 => Some(BinderInfo::StrictImplicit),
        3 => Some(BinderInfo::InstImplicit),
        _ => None,
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn slice(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let out = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(out)
    }

    fn u64(&mut self) -> Option<u64> {
        let mut out = 0u64;
        let mut shift = 0u32;
        loop {
            let b = self.byte()?;
            if shift >= 64 {
                return None;
            }
            out |= ((b & 0x7f) as u64) << shift;
            if (b & 0x80) == 0 {
                return Some(out);
            }
            shift += 7;
        }
    }

    fn u32(&mut self) -> Option<u32> {
        u32::try_from(self.u64()?).ok()
    }

    fn usize(&mut self) -> Option<usize> {
        usize::try_from(self.u64()?).ok()
    }

    fn str(&mut self) -> Option<&'a str> {
        let len = self.usize()?;
        std::str::from_utf8(self.slice(len)?).ok()
    }

    fn nat(&mut self) -> Option<Nat> {
        match self.byte()? {
            0 => Some(Nat::from_u64(self.u64()?)),
            1 => {
                let len = self.usize()?;
                let raw = self.slice(len.checked_mul(4)?)?;
                let mut limbs = Vec::with_capacity(len);
                for chunk in raw.chunks_exact(4) {
                    limbs.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                }
                Some(Nat::from_limbs_bin(limbs))
            }
            _ => None,
        }
    }
}

/// Serializes declarations into compact binary form.
pub fn write_binary_export(store: &Store, decls: &[Declaration]) -> Vec<u8> {
    let mut w = BinWriter::new(store);
    for d in decls {
        w.declaration(d);
    }
    w.finish(decls.len())
}

/// Deserializes compact binary declarations into `store`.
pub fn read_binary_export(store: &mut Store, bytes: &[u8]) -> Option<Vec<Declaration>> {
    let mut cur = Cursor { bytes, pos: 0 };
    if cur.slice(4)? != MAGIC || cur.byte()? != VERSION {
        return None;
    }
    let n_names = cur.usize()?;
    let n_levels = cur.usize()?;
    let n_exprs = cur.usize()?;
    let n_decls = cur.usize()?;

    let mut names = Vec::with_capacity(n_names + 1);
    names.push(store.anonymous());
    for _ in 0..n_names {
        let tag = cur.byte()?;
        let p = *names.get(cur.u32()? as usize)?;
        let id = match tag {
            1 => {
                let s = cur.str()?;
                store.name_str(p, s)
            }
            2 => {
                let k = cur.u64()?;
                store.name_num(p, k)
            }
            _ => return None,
        };
        names.push(id);
    }

    let mut levels = Vec::with_capacity(n_levels + 1);
    levels.push(store.level_zero());
    for _ in 0..n_levels {
        let tag = cur.byte()?;
        let id = match tag {
            1 => {
                let x = *levels.get(cur.u32()? as usize)?;
                store.level_succ(x)
            }
            2 => {
                let a = *levels.get(cur.u32()? as usize)?;
                let b = *levels.get(cur.u32()? as usize)?;
                store.level_max(a, b)
            }
            3 => {
                let a = *levels.get(cur.u32()? as usize)?;
                let b = *levels.get(cur.u32()? as usize)?;
                store.level_imax(a, b)
            }
            4 => {
                let p = *names.get(cur.u32()? as usize)?;
                store.level_param(p)
            }
            _ => return None,
        };
        levels.push(id);
    }

    let mut exprs = Vec::with_capacity(n_exprs);
    let mut tmp_levels = Vec::new();
    for _ in 0..n_exprs {
        let tag = cur.byte()?;
        let id = match tag {
            0 => store.mk_bvar(cur.u32()?),
            1 => {
                let u = *levels.get(cur.u32()? as usize)?;
                store.mk_sort(u)
            }
            2 => {
                let n = *names.get(cur.u32()? as usize)?;
                let cnt = cur.usize()?;
                tmp_levels.clear();
                for _ in 0..cnt {
                    tmp_levels.push(*levels.get(cur.u32()? as usize)?);
                }
                store.mk_const(n, &tmp_levels)
            }
            3 => {
                let f = *exprs.get(cur.u32()? as usize)?;
                let a = *exprs.get(cur.u32()? as usize)?;
                store.mk_app(f, a)
            }
            4 => {
                let bi = decode_bi(cur.byte()?)?;
                let n = *names.get(cur.u32()? as usize)?;
                let d = *exprs.get(cur.u32()? as usize)?;
                let b = *exprs.get(cur.u32()? as usize)?;
                store.mk_lambda(n, bi, d, b)
            }
            5 => {
                let bi = decode_bi(cur.byte()?)?;
                let n = *names.get(cur.u32()? as usize)?;
                let d = *exprs.get(cur.u32()? as usize)?;
                let b = *exprs.get(cur.u32()? as usize)?;
                store.mk_pi(n, bi, d, b)
            }
            6 => {
                let n = *names.get(cur.u32()? as usize)?;
                let t = *exprs.get(cur.u32()? as usize)?;
                let v = *exprs.get(cur.u32()? as usize)?;
                let b = *exprs.get(cur.u32()? as usize)?;
                store.mk_let(n, t, v, b)
            }
            7 => {
                let nat = cur.nat()?;
                store.mk_nat_lit(nat)
            }
            8 => {
                let s = cur.str()?;
                store.mk_str_lit(s)
            }
            9 => {
                let s = *names.get(cur.u32()? as usize)?;
                let i = cur.u32()?;
                let x = *exprs.get(cur.u32()? as usize)?;
                store.mk_proj(s, i, x)
            }
            10 => store.mk_fvar(crate::store::FVarId(cur.u32()?)),
            _ => return None,
        };
        exprs.push(id);
    }

    let read_lps = |cur: &mut Cursor<'_>| -> Option<Vec<NameId>> {
        let cnt = cur.usize()?;
        let mut lps = Vec::with_capacity(cnt);
        for _ in 0..cnt {
            lps.push(*names.get(cur.u32()? as usize)?);
        }
        Some(lps)
    };

    let mut decls = Vec::with_capacity(n_decls);
    for _ in 0..n_decls {
        let tag = cur.byte()?;
        let decl = match tag {
            0 => {
                let name = *names.get(cur.u32()? as usize)?;
                let ty = *exprs.get(cur.u32()? as usize)?;
                let level_params = read_lps(&mut cur)?;
                Declaration::Axiom {
                    name,
                    level_params,
                    ty,
                }
            }
            1 => {
                let name = *names.get(cur.u32()? as usize)?;
                let ty = *exprs.get(cur.u32()? as usize)?;
                let value = *exprs.get(cur.u32()? as usize)?;
                let hints = match cur.byte()? {
                    0 => Hints::Opaque,
                    1 => Hints::Abbrev,
                    2 => Hints::Regular(cur.u32()?),
                    _ => return None,
                };
                let level_params = read_lps(&mut cur)?;
                Declaration::Definition {
                    name,
                    level_params,
                    ty,
                    value,
                    hints,
                }
            }
            2 => {
                let name = *names.get(cur.u32()? as usize)?;
                let ty = *exprs.get(cur.u32()? as usize)?;
                let value = *exprs.get(cur.u32()? as usize)?;
                let level_params = read_lps(&mut cur)?;
                Declaration::Theorem {
                    name,
                    level_params,
                    ty,
                    value,
                }
            }
            3 => {
                let name = *names.get(cur.u32()? as usize)?;
                let ty = *exprs.get(cur.u32()? as usize)?;
                let value = *exprs.get(cur.u32()? as usize)?;
                let level_params = read_lps(&mut cur)?;
                Declaration::Opaque {
                    name,
                    level_params,
                    ty,
                    value,
                }
            }
            4 => Declaration::Quot,
            5 => {
                let num_params = cur.u32()?;
                let ntypes = cur.usize()?;
                let mut types = Vec::with_capacity(ntypes);
                for _ in 0..ntypes {
                    let name = *names.get(cur.u32()? as usize)?;
                    let ty = *exprs.get(cur.u32()? as usize)?;
                    let nctors = cur.usize()?;
                    let mut ctors = Vec::with_capacity(nctors);
                    for _ in 0..nctors {
                        let cn = *names.get(cur.u32()? as usize)?;
                        let ct = *exprs.get(cur.u32()? as usize)?;
                        ctors.push((cn, ct));
                    }
                    types.push(InductiveType { name, ty, ctors });
                }
                let level_params = read_lps(&mut cur)?;
                Declaration::Inductive(InductiveDecl {
                    level_params,
                    num_params,
                    types,
                })
            }
            _ => return None,
        };
        decls.push(decl);
    }
    if cur.pos != bytes.len() {
        return None;
    }
    Some(decls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kernel;

    #[test]
    fn binary_export_round_trips_declarations() {
        let mut store = Store::new();
        let u = store.name("u");
        let lu = store.level_param(u);
        let sort_u = store.mk_sort(lu);
        let a_name = store.name("A");
        let bvar0 = store.mk_bvar(0);
        let arrow = store.mk_arrow(bvar0, bvar0);
        let id_ty = store.mk_pi(a_name, BinderInfo::Implicit, sort_u, arrow);
        let x_name = store.name("x");
        let inner_lam = store.mk_lambda(x_name, BinderInfo::Default, bvar0, bvar0);
        let id_val = store.mk_lambda(a_name, BinderInfo::Implicit, sort_u, inner_lam);
        let decl = Declaration::Definition {
            name: store.name("my_id"),
            level_params: vec![u],
            ty: id_ty,
            value: id_val,
            hints: Hints::Regular(1),
        };
        let bytes = write_binary_export(&store, std::slice::from_ref(&decl));
        let mut k = Kernel::new();
        let decoded = read_binary_export(&mut k.store, &bytes).expect("decode");
        assert_eq!(decoded.len(), 1);
        for d in decoded {
            k.add(&d).expect("kernel accepts binary-decoded decl");
        }
    }
}
