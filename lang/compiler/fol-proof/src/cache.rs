//! Declaration fingerprints and the verdict cache (P-D8).
//!
//! A fingerprint is FNV-1a over the declaration's pre-term with spans erased,
//! mixed with the fingerprints of every name it mentions (and the prelude's
//! for prelude names). A cached verdict holds the accepted theorem's export
//! text; replay binds a single declaration's kind and type to the elaborated
//! source statement, skips tactics, and kernel-checks the term. Entries with
//! auxiliary declarations fall back to ordinary proof elaboration.

use std::collections::{BTreeMap, BTreeSet};

use fol_kernel::NameId;

use crate::engine::Engine;
use crate::pre::*;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

pub fn fnv1a(bytes: &[u8], seed: u64) -> u64 {
    let mut h = seed;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

pub fn fnv(bytes: &[u8]) -> u64 {
    fnv1a(bytes, FNV_OFFSET)
}

fn compute_prelude_fingerprint(pointer_width: u16) -> u64 {
    let mut h = fnv1a(&pointer_width.to_le_bytes(), FNV_OFFSET);
    for src in crate::prelude::sources_for(pointer_width) {
        h = fnv1a(src.file.as_bytes(), h);
        h = fnv1a(src.text.as_bytes(), h);
    }
    h
}

/// The prelude's identity for `pointer_width` bits: a hash of its source texts.
pub fn prelude_fingerprint_for(pointer_width: u16) -> u64 {
    static FP_64: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    static FP_32: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    match pointer_width {
        64 => *FP_64.get_or_init(|| compute_prelude_fingerprint(64)),
        32 => *FP_32.get_or_init(|| compute_prelude_fingerprint(32)),
        other => compute_prelude_fingerprint(other),
    }
}

/// The prelude's identity at the default 64-bit pointer width.
pub fn prelude_fingerprint() -> u64 {
    prelude_fingerprint_for(fol_types::IntWidth::DEFAULT_POINTER_WIDTH)
}

struct SpanFilterFnv {
    hash: u64,
    skipping: bool,
    pending: [u8; 14],
    pending_len: usize,
}

impl SpanFilterFnv {
    const PAT: &'static [u8; 14] = b"Span { start: ";

    fn new(seed: u64) -> Self {
        Self {
            hash: seed,
            skipping: false,
            pending: [0; 14],
            pending_len: 0,
        }
    }

    #[inline]
    fn push_hash(&mut self, b: u8) {
        self.hash ^= b as u64;
        self.hash = self.hash.wrapping_mul(FNV_PRIME);
    }

    fn finish(mut self) -> u64 {
        for i in 0..self.pending_len {
            let b = self.pending[i];
            self.push_hash(b);
        }
        self.hash
    }
}

impl std::fmt::Write for SpanFilterFnv {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for &b in s.as_bytes() {
            if self.skipping {
                if b == b'}' {
                    self.skipping = false;
                }
                continue;
            }
            if self.pending_len == 0 {
                if b == b'S' {
                    self.pending[0] = b;
                    self.pending_len = 1;
                } else {
                    self.push_hash(b);
                }
                continue;
            }
            if b == Self::PAT[self.pending_len] {
                self.pending[self.pending_len] = b;
                self.pending_len += 1;
                if self.pending_len == Self::PAT.len() {
                    self.pending_len = 0;
                    self.skipping = true;
                }
            } else {
                for i in 0..self.pending_len {
                    let p = self.pending[i];
                    self.push_hash(p);
                }
                self.pending_len = 0;
                if b == b'S' {
                    self.pending[0] = b;
                    self.pending_len = 1;
                } else {
                    self.push_hash(b);
                }
            }
        }
        Ok(())
    }
}

fn fnv1a_debug_without_spans(value: &impl std::fmt::Debug, seed: u64) -> u64 {
    use std::fmt::Write;
    let mut hasher = SpanFilterFnv::new(seed);
    let _ = write!(&mut hasher, "{value:?}");
    hasher.finish()
}

pub(crate) fn collect_paths(t: &Term, out: &mut Vec<String>) {
    let mut rec = |x: &Term| collect_paths(x, out);
    match &t.kind {
        TermKind::Name(p) => out.push(p.joined()),
        TermKind::App { func, args } | TermKind::Inst { func, args } => {
            rec(func);
            for a in args {
                rec(a);
            }
        }
        TermKind::Binary { lhs, rhs, .. } => {
            rec(lhs);
            rec(rhs);
        }
        TermKind::Unary { operand, .. } => rec(operand),
        TermKind::Quant { binders, body, .. } | TermKind::Lambda { binders, body } => {
            for b in binders {
                rec(&b.ty);
            }
            rec(body);
        }
        TermKind::When { scrutinee, arms } => {
            rec(scrutinee);
            for a in arms {
                rec(&a.body);
            }
        }
        TermKind::If { cond, then_, else_ } => {
            rec(cond);
            rec(then_);
            rec(else_);
        }
        TermKind::Seq(items) => {
            for i in items {
                rec(i);
            }
        }
        TermKind::Field { base, .. } => rec(base),
        TermKind::Ascribe { term, ty } => {
            rec(term);
            rec(ty);
        }
        _ => {}
    }
}

fn tactic_paths(ts: &[Tactic], out: &mut Vec<String>) {
    for t in ts {
        for a in &t.args {
            match &a.kind {
                TacArgKind::Term(x) => collect_paths(x, out),
                TacArgKind::Decl { ty, value, .. } => {
                    if let Some(x) = ty {
                        collect_paths(x, out);
                    }
                    if let Some(x) = value {
                        collect_paths(x, out);
                    }
                }
                TacArgKind::Step { rel, proof } => {
                    collect_paths(rel, out);
                    tactic_paths(proof, out);
                }
            }
        }
        for arm in &t.arms {
            tactic_paths(&arm.body, out);
        }
    }
}

/// The names a declaration mentions (unresolved paths, deduplicated, sorted).
pub fn mentioned_paths(d: &Decl) -> Vec<String> {
    let mut out = Vec::new();
    let params = |ps: &[Param], out: &mut Vec<String>| {
        for p in ps {
            collect_paths(&p.ty, out);
        }
    };
    match &d.kind {
        DeclKind::Type(t) => match &t.body {
            TypeBody::Ent(cs) => {
                for c in cs {
                    params(&c.fields, &mut out);
                }
            }
            TypeBody::Rec(fs) => params(fs, &mut out),
        },
        DeclKind::Fun(f) => {
            params(&f.params, &mut out);
            collect_paths(&f.ret, &mut out);
            collect_paths(&f.body, &mut out);
        }
        DeclKind::Log(l) => {
            params(&l.params, &mut out);
            for c in &l.clauses {
                collect_paths(&c.prop, &mut out);
            }
        }
        DeclKind::Thm(t) => {
            params(&t.params, &mut out);
            collect_paths(&t.prop, &mut out);
            if let Some(p) = &t.proof {
                tactic_paths(&p.tactics, &mut out);
            }
            if t.opts.smp {
                out.push("#smp".to_string());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn collect_unfolded_tactics(ts: &[Tactic], out: &mut BTreeSet<String>) {
    for t in ts {
        if t.name.text == "unf" {
            for a in &t.args {
                if let TacArgKind::Term(x) = &a.kind {
                    let mut paths = Vec::new();
                    collect_paths(x, &mut paths);
                    out.extend(paths);
                }
            }
        }
        for a in &t.args {
            if let TacArgKind::Step { proof, .. } = &a.kind {
                collect_unfolded_tactics(proof, out);
            }
        }
        for arm in &t.arms {
            collect_unfolded_tactics(&arm.body, out);
        }
    }
}

fn unfolded_paths(d: &Decl) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let DeclKind::Thm(t) = &d.kind {
        if let Some(p) = &t.proof {
            collect_unfolded_tactics(&p.tactics, &mut out);
        }
    }
    out
}

/// Body-independent fingerprint of a routine's verified contract (`sig + req + ens`).
pub fn fingerprint_contract_spec(
    e: &mut Engine,
    routine: &str,
    routine_kname: NameId,
    reqs: &[Term],
    ens: &[Term],
) -> u64 {
    let mut h = fnv(b"#contract_spec");
    h = fnv1a(routine.as_bytes(), h);
    if let Some(ty) = e.find(routine_kname).map(|i| i.ty) {
        let sig = e.show(ty);
        h = fnv1a(sig.as_bytes(), h);
    }
    h = fnv1a_debug_without_spans(&reqs, h);
    h = fnv1a_debug_without_spans(&ens, h);
    h = fnv1a(&e.pointer_width.to_le_bytes(), h);
    h = fnv1a(&prelude_fingerprint_for(e.pointer_width).to_le_bytes(), h);
    h
}

/// Body-independent fingerprint of the function or theorem `name`.
pub fn fingerprint_surface(e: &mut Engine, name: &str, kernel: NameId) -> u64 {
    let h = fnv1a(name.as_bytes(), fnv(b"#surface"));
    match e.find(kernel).map(|info| info.ty) {
        Some(ty) => fnv1a(e.show(ty).as_bytes(), h),
        None => h,
    }
}

/// The fingerprint of `d` in namespace `ns`, given what the engine has declared.
pub fn fingerprint_decl(e: &Engine, ns: &[String], d: &Decl) -> u64 {
    let mut h = fnv1a_debug_without_spans(&d.kind, FNV_OFFSET);
    h = fnv1a(ns.join("::").as_bytes(), h);
    h = fnv1a(&e.pointer_width.to_le_bytes(), h);
    h = fnv1a(&prelude_fingerprint_for(e.pointer_width).to_le_bytes(), h);
    let unfolded = unfolded_paths(d);
    for p in mentioned_paths(d) {
        let qualified = crate::session::qualified(ns, &p);
        let explicitly_unfolded = unfolded.contains(&p) || unfolded.contains(&qualified);
        let dep = if !explicitly_unfolded {
            e.globals
                .spec_fingerprints
                .get(&qualified)
                .or_else(|| e.globals.spec_fingerprints.get(&p))
                .or_else(|| e.globals.surfaces.get(&qualified))
                .or_else(|| e.globals.surfaces.get(&p))
                .or_else(|| e.globals.fingerprints.get(&qualified))
                .or_else(|| e.globals.fingerprints.get(&p))
                .copied()
                .unwrap_or(0)
        } else {
            e.globals
                .fingerprints
                .get(&qualified)
                .or_else(|| e.globals.fingerprints.get(&p))
                .copied()
                .unwrap_or(0)
        };
        h = fnv1a(p.as_bytes(), h);
        h = fnv1a(&dep.to_le_bytes(), h);
    }
    h = fnv1a(b"#smp_set", h);
    let mut active_smp: Vec<(String, u64)> = e
        .globals
        .smp
        .iter()
        .map(|&name_id| {
            let rendered = e.k.store.render_name(name_id);
            let fol_path = crate::names::fol_path(&rendered);
            let fp = e
                .globals
                .surfaces
                .get(&fol_path)
                .or_else(|| e.globals.surfaces.get(&rendered))
                .or_else(|| e.globals.fingerprints.get(&fol_path))
                .or_else(|| e.globals.fingerprints.get(&rendered))
                .copied()
                .unwrap_or(0);
            (fol_path, fp)
        })
        .collect();
    active_smp.sort();
    active_smp.dedup();
    for (name, fp) in active_smp {
        h = fnv1a(name.as_bytes(), h);
        h = fnv1a(&fp.to_le_bytes(), h);
    }
    h
}

/// Accepted theorems by name: their fingerprint and exported declarations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerdictCache {
    entries: BTreeMap<String, (u64, String)>,
}

impl VerdictCache {
    pub fn new() -> VerdictCache {
        VerdictCache::default()
    }

    pub fn lookup(&self, name: &str, fingerprint: u64) -> Option<String> {
        match self.entries.get(name) {
            Some((fp, text)) if *fp == fingerprint => Some(text.clone()),
            _ => None,
        }
    }

    pub fn store(&mut self, name: &str, fingerprint: u64, export: String) {
        self.entries.insert(name.to_string(), (fingerprint, export));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `entry <name> <fingerprint> <bytes>` followed by the export text.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (name, (fp, text)) in &self.entries {
            out.push_str(&format!("entry {name} {fp:016x} {}\n", text.len()));
            out.push_str(text);
        }
        out
    }

    pub fn from_text(text: &str) -> Option<VerdictCache> {
        let mut c = VerdictCache::new();
        let mut rest = text;
        while !rest.is_empty() {
            let nl = rest.find('\n')?;
            let header: Vec<&str> = rest[..nl].split(' ').collect();
            if header.len() != 4 || header[0] != "entry" {
                return None;
            }
            let fp = u64::from_str_radix(header[2], 16).ok()?;
            let len: usize = header[3].parse().ok()?;
            let body_start = nl + 1;
            let body_end = body_start.checked_add(len)?;
            let body = rest.get(body_start..body_end)?;
            c.entries
                .insert(header[1].to_string(), (fp, body.to_string()));
            rest = &rest[body_end..];
        }
        Some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;

    #[test]
    fn fingerprint_decl_changes_when_active_smp_lemmas_change() {
        let mut session = Session::new().expect("session");
        let decl = Decl {
            span: Span::default(),
            kind: DeclKind::Thm(ThmDecl {
                name: Ident::new("t", Span::default()),
                generics: Vec::new(),
                params: Vec::new(),
                prop: Term::new(
                    TermKind::Name(Path::single("True", Span::default())),
                    Span::default(),
                ),
                proof: None,
                opts: ThmOptions::default(),
            }),
        };
        let fp_before = fingerprint_decl(&session.engine, &[], &decl);

        let lemma = session.engine.k.store.name("custom.smp_rule");
        session.engine.globals.smp.push(lemma);
        let fp_with_smp = fingerprint_decl(&session.engine, &[], &decl);
        assert_ne!(
            fp_before, fp_with_smp,
            "adding an ambient [smp] lemma must change fingerprint_decl"
        );

        session
            .engine
            .globals
            .fingerprints
            .insert("custom::smp_rule".to_string(), 0x1234_5678);
        let fp_modified = fingerprint_decl(&session.engine, &[], &decl);
        assert_ne!(
            fp_with_smp, fp_modified,
            "modifying an active [smp] lemma must change fingerprint_decl"
        );

        session.engine.globals.smp.pop();
        let fp_removed = fingerprint_decl(&session.engine, &[], &decl);
        assert_eq!(
            fp_before, fp_removed,
            "removing the ambient [smp] lemma must restore the prior fingerprint"
        );
    }
}
