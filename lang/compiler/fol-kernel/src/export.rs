//! Export text: a reader for three formats and a writer for one.
//!
//! The reader detects the format from the first non-blank line:
//!
//! - `{...}`: the NDJSON format of current `lean4export` (format 3.x), read by
//!   [`crate::ndjson`].
//! - a bare version such as `2.0.0`: the line format of `lean4export` before
//!   NDJSON (format 2.0.0).
//! - anything else: the reconstructed line format this crate writes.
//!
//! Both line formats share their term lines; the first token of a term line
//! is its index.
//!
//! ```text
//! <n> #NS <n'> <string>     name: n' . string   (string runs to end of line)
//! <n> #NI <n'> <nat>        name: n' . nat
//! <u> #US <u'>              level: succ
//! <u> #UM <u1> <u2>         level: max
//! <u> #UIM <u1> <u2>        level: imax
//! <u> #UP <n>               level: parameter
//! <e> #EV <nat>             bound variable (de Bruijn index)
//! <e> #ES <u>               sort
//! <e> #EC <n> <u>*          constant with universe arguments
//! <e> #EA <e1> <e2>         application
//! <e> #EL <info> <n> <e1> <e2>   lambda: binder info, name, domain, body
//! <e> #EP <info> <n> <e1> <e2>   pi
//! <e> #EZ <n> <e1> <e2> <e3>     let: name, type, value, body
//! <e> #EJ <n> <nat> <e>     projection: structure name, field index, struct
//! <e> #ELN <nat>            natural-number literal
//! <e> #ELS <hex>*           string literal, UTF-8 bytes as two hex digits each
//! ```
//!
//! Name index 0 is the anonymous name and level index 0 is `zero`; indices
//! are dense and in order. `<info>` is `#BD`, `#BI`, `#BS`, or `#BC`.
//! Declarations of both line formats, with universe parameters last:
//!
//! ```text
//! #AX <n> <type> <n>*
//! #DEF <n> <type> <value> <hint> <n>*      hint: O | A | R <height>
//! #THM <n> <type> <value> <n>*
//! #OPAQ <n> <type> <value> <n>*
//! ```
//!
//! The reconstructed format declares the quotient package and whole
//! inductive blocks in one line each; the kernel generates the recursors:
//!
//! ```text
//! #QUOT
//! #IND <nparams> <ntypes> (<n> <type> <nctors> (<n> <type>)*)* <n>*
//! ```
//!
//! The `lean4export` 2.0.0 format lists every constant, generated ones
//! included, in dependency order; booleans are `0` or `1`:
//!
//! ```text
//! #QUOT <n> <type> <n>*
//! #IND <n> <type> <isReflexive> <isRec> <numNested> <numParams> <numIndices>
//!      <numAll> <n>* <numCtors> <n>* <n>*
//! #CTOR <n> <type> <induct> <cidx> <numParams> <numFields> <n>*
//! <r> #RR <ctor> <nfields> <rhs>            recursor rule, its own index space
//! #REC <n> <type> <numAll> <n>* <numParams> <numIndices> <numMotives>
//!      <numMinors> <numRules> <r>* <k> <n>*
//! ```
//!
//! The reader groups the `#IND` and `#CTOR` lines of one block into one
//! [`Declaration::Inductive`], however other declarations interleave them.
//! Each `#IND`, `#CTOR`, `#REC`, and `#QUOT` line also yields a [`Generated`]
//! item: the export's claim about a constant the kernel generates, which
//! [`crate::Kernel::check_generated`] compares with the kernel's own. Name
//! components must not contain line breaks.

use std::collections::VecDeque;

use crate::env::{Declaration, Hints, InductiveDecl, InductiveType, QuotKind};
use crate::error::KernelError;
use crate::expr::{BinderInfo, ExprKind};
use crate::hash::FxMap;
use crate::level::LevelKind;
use crate::name::NameKind;
use crate::nat::Nat;
use crate::ndjson::NdjsonReader;
use crate::store::{ExprId, LevelId, NameId, Store};

/// Bounds the reader enforces so that malformed input stays cheap.
#[derive(Copy, Clone, Debug)]
pub struct ReaderLimits {
    pub max_expr_depth: u32,
    pub max_level_depth: u32,
    pub max_name_depth: u32,
    pub max_literal_digits: usize,
    pub max_block_items: usize,
}

impl Default for ReaderLimits {
    fn default() -> ReaderLimits {
        ReaderLimits {
            max_expr_depth: 4_000,
            max_level_depth: 1_000,
            max_name_depth: 1_000,
            max_literal_digits: 20_000,
            max_block_items: 100_000,
        }
    }
}

/// One item of an export.
#[derive(Clone, Debug)]
pub enum ExportItem {
    Declaration(Declaration),
    Generated(Generated),
    InductiveBlock {
        declaration: InductiveDecl,
        claims: Vec<Generated>,
    },
    UnavailableDefinition {
        name: NameId,
        safety: DefinitionSafety,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DefinitionSafety {
    Unsafe,
    Partial,
}

impl DefinitionSafety {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unsafe => "unsafe",
            Self::Partial => "partial",
        }
    }
}

/// The export's description of a constant the kernel generates itself.
#[derive(Clone, Debug)]
pub struct Generated {
    pub name: NameId,
    pub level_params: Vec<NameId>,
    pub ty: ExprId,
    pub kind: GeneratedKind,
}

#[derive(Clone, Debug)]
pub enum GeneratedKind {
    Inductive {
        num_params: u32,
        num_indices: u32,
        all: Vec<NameId>,
        ctors: Vec<NameId>,
        num_nested: u32,
        is_rec: bool,
        is_reflexive: bool,
    },
    Constructor {
        induct: NameId,
        cidx: u32,
        num_params: u32,
        num_fields: u32,
    },
    Recursor {
        all: Vec<NameId>,
        num_params: u32,
        num_indices: u32,
        num_motives: u32,
        num_minors: u32,
        /// Constructor, field count, and right-hand side of each rule.
        rules: Vec<(NameId, u32, ExprId)>,
        k: bool,
    },
    Quot(QuotKind),
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum LineFormat {
    Reconstructed,
    Lean4Export,
}

enum Format {
    Undetected,
    Lines(Box<LineReader>),
    Ndjson(Box<NdjsonReader>),
    Done,
}

/// Reads declarations (and generated-constant claims) from export text.
pub struct ExportReader<'t> {
    lines: std::iter::Enumerate<std::str::Lines<'t>>,
    format: Format,
    limits: ReaderLimits,
    queue: VecDeque<(usize, ExportItem)>,
    last_line: usize,
}

impl<'t> ExportReader<'t> {
    pub fn new(text: &'t str) -> ExportReader<'t> {
        ExportReader::with_limits(text, ReaderLimits::default())
    }

    pub fn with_limits(text: &'t str, limits: ReaderLimits) -> ExportReader<'t> {
        ExportReader {
            lines: text.lines().enumerate(),
            format: Format::Undetected,
            limits,
            queue: VecDeque::new(),
            last_line: 0,
        }
    }

    /// The next declaration and its 1-based line, skipping generated-constant
    /// claims, or `None` at the end of the text.
    pub fn next_declaration(
        &mut self,
        store: &mut Store,
    ) -> Option<Result<(usize, Declaration), KernelError>> {
        loop {
            match self.next_item(store)? {
                Ok((line, ExportItem::Declaration(d))) => return Some(Ok((line, d))),
                Ok((_, ExportItem::Generated(_))) => {}
                Ok((line, ExportItem::InductiveBlock { declaration, .. })) => {
                    return Some(Ok((line, Declaration::Inductive(declaration))));
                }
                Ok((_, ExportItem::UnavailableDefinition { name, safety })) => {
                    self.format = Format::Done;
                    self.queue.clear();
                    return Some(Err(KernelError::UnavailableDefinition {
                        name: store.render_name(name),
                        safety: safety.as_str(),
                    }));
                }
                Err(e) => return Some(Err(e)),
            }
        }
    }

    /// The next item and its 1-based line, or `None` at the end of the text.
    pub fn next_item(
        &mut self,
        store: &mut Store,
    ) -> Option<Result<(usize, ExportItem), KernelError>> {
        loop {
            if let Some(item) = self.queue.pop_front() {
                return Some(Ok(item));
            }
            if matches!(self.format, Format::Done) {
                return None;
            }
            let Some((index, raw)) = self.lines.next() else {
                let r = self.finish();
                self.format = Format::Done;
                match r {
                    Ok(()) => continue,
                    Err(e) => return Some(Err(e)),
                }
            };
            let line = index + 1;
            self.last_line = line;
            let text = raw.strip_suffix('\r').unwrap_or(raw);
            if text.trim().is_empty() {
                continue;
            }
            if let Err(e) = self.line(store, line, text) {
                self.format = Format::Done;
                self.queue.clear();
                return Some(Err(e));
            }
        }
    }

    fn line(&mut self, store: &mut Store, line: usize, text: &str) -> Result<(), KernelError> {
        if matches!(self.format, Format::Undetected) {
            let head = text.trim();
            let (format, header) = if head.starts_with('{') {
                (
                    Format::Ndjson(Box::new(NdjsonReader::new(store, self.limits))),
                    false,
                )
            } else if is_version(head) {
                let r = LineReader::new(store, LineFormat::Lean4Export, self.limits);
                (Format::Lines(Box::new(r)), true)
            } else {
                let r = LineReader::new(store, LineFormat::Reconstructed, self.limits);
                (Format::Lines(Box::new(r)), false)
            };
            self.format = format;
            if header {
                return Ok(());
            }
        }
        match &mut self.format {
            Format::Lines(r) => r.line(store, line, text, &mut self.queue),
            Format::Ndjson(r) => r.line(store, line, text, &mut self.queue),
            _ => Ok(()),
        }
    }

    fn finish(&mut self) -> Result<(), KernelError> {
        let line = self.last_line;
        match &mut self.format {
            Format::Lines(r) => r.finish(line),
            Format::Ndjson(r) => r.finish(line),
            _ => Ok(()),
        }
    }
}

/// `2.0.0` and the like: digits separated by single dots.
fn is_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn export_err(line: usize, message: impl Into<String>) -> KernelError {
    KernelError::Export {
        line,
        message: message.into(),
    }
}

struct Tokens<'t> {
    items: Vec<&'t str>,
    pos: usize,
    line: usize,
}

impl<'t> Tokens<'t> {
    fn err(&self, message: impl Into<String>) -> KernelError {
        export_err(self.line, message)
    }

    fn next(&mut self) -> Result<&'t str, KernelError> {
        let t = self
            .items
            .get(self.pos)
            .copied()
            .ok_or_else(|| self.err("unexpected end of line"))?;
        self.pos += 1;
        Ok(t)
    }

    fn remaining(&self) -> usize {
        self.items.len() - self.pos
    }

    fn usize(&mut self) -> Result<usize, KernelError> {
        let t = self.next()?;
        if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
            return Err(self.err(format!("expected a number, found '{t}'")));
        }
        t.parse::<usize>()
            .map_err(|_| self.err(format!("number out of range: '{t}'")))
    }

    fn u64(&mut self) -> Result<u64, KernelError> {
        let t = self.next()?;
        if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
            return Err(self.err(format!("expected a number, found '{t}'")));
        }
        t.parse::<u64>()
            .map_err(|_| self.err(format!("number out of range: '{t}'")))
    }

    fn u32(&mut self) -> Result<u32, KernelError> {
        let v = self.u64()?;
        u32::try_from(v).map_err(|_| self.err(format!("number out of range: '{v}'")))
    }

    fn flag(&mut self) -> Result<bool, KernelError> {
        match self.next()? {
            "0" => Ok(false),
            "1" => Ok(true),
            other => Err(self.err(format!("expected 0 or 1, found '{other}'"))),
        }
    }

    fn end(&self) -> Result<(), KernelError> {
        if self.pos == self.items.len() {
            Ok(())
        } else {
            Err(self.err("unexpected trailing tokens"))
        }
    }
}

/// One type of a `lean4export` 2.0.0 inductive block.
struct PendingType {
    ty: ExprId,
    ctors: Vec<NameId>,
    claim: Generated,
}

/// A `lean4export` 2.0.0 inductive block whose lines have not all arrived.
struct PendingBlock {
    all: Vec<NameId>,
    level_params: Vec<NameId>,
    num_params: u32,
    types: Vec<Option<PendingType>>,
    ctors: FxMap<NameId, (ExprId, Generated)>,
}

impl PendingBlock {
    fn complete(&self) -> bool {
        self.types.iter().all(|t| match t {
            Some(t) => t.ctors.iter().all(|c| self.ctors.contains_key(c)),
            None => false,
        })
    }
}

struct LineReader {
    format: LineFormat,
    names: Vec<NameId>,
    name_depth: Vec<u32>,
    levels: Vec<LevelId>,
    level_depth: Vec<u32>,
    exprs: Vec<ExprId>,
    rules: Vec<(NameId, u32, ExprId)>,
    pending: Vec<PendingBlock>,
    quot_declared: bool,
    limits: ReaderLimits,
}

impl LineReader {
    fn new(store: &Store, format: LineFormat, limits: ReaderLimits) -> LineReader {
        LineReader {
            format,
            names: vec![store.anonymous()],
            name_depth: vec![0],
            levels: vec![store.level_zero()],
            level_depth: vec![1],
            exprs: Vec::new(),
            rules: Vec::new(),
            pending: Vec::new(),
            quot_declared: false,
            limits,
        }
    }

    fn finish(&mut self, line: usize) -> Result<(), KernelError> {
        match self.pending.first() {
            Some(block) => Err(export_err(
                line,
                format!(
                    "an inductive block of {} type(s) never received all its lines",
                    block.all.len()
                ),
            )),
            None => Ok(()),
        }
    }

    fn name_at(&self, t: &Tokens, i: usize) -> Result<NameId, KernelError> {
        self.names
            .get(i)
            .copied()
            .ok_or_else(|| t.err(format!("undefined name index {i}")))
    }

    fn level_at(&self, t: &Tokens, i: usize) -> Result<LevelId, KernelError> {
        self.levels
            .get(i)
            .copied()
            .ok_or_else(|| t.err(format!("undefined level index {i}")))
    }

    fn expr_at(&self, t: &Tokens, i: usize) -> Result<ExprId, KernelError> {
        self.exprs
            .get(i)
            .copied()
            .ok_or_else(|| t.err(format!("undefined expression index {i}")))
    }

    fn name_tok(&self, t: &mut Tokens) -> Result<NameId, KernelError> {
        let i = t.usize()?;
        self.name_at(t, i)
    }

    fn level_tok(&self, t: &mut Tokens) -> Result<LevelId, KernelError> {
        let i = t.usize()?;
        self.level_at(t, i)
    }

    fn expr_tok(&self, t: &mut Tokens) -> Result<ExprId, KernelError> {
        let i = t.usize()?;
        self.expr_at(t, i)
    }

    /// A count followed by that many name indices.
    fn names_tok(&self, t: &mut Tokens) -> Result<Vec<NameId>, KernelError> {
        let n = t.usize()?;
        if n > t.remaining() || n > self.limits.max_block_items {
            return Err(t.err("name list is larger than its line"));
        }
        (0..n).map(|_| self.name_tok(t)).collect()
    }

    fn binder(t: &mut Tokens) -> Result<BinderInfo, KernelError> {
        match t.next()? {
            "#BD" => Ok(BinderInfo::Default),
            "#BI" => Ok(BinderInfo::Implicit),
            "#BS" => Ok(BinderInfo::StrictImplicit),
            "#BC" => Ok(BinderInfo::InstImplicit),
            other => Err(t.err(format!("unknown binder info '{other}'"))),
        }
    }

    fn rest_level_params(&self, t: &mut Tokens) -> Result<Vec<NameId>, KernelError> {
        let mut out = Vec::new();
        while t.remaining() > 0 {
            out.push(self.name_tok(t)?);
        }
        Ok(out)
    }

    fn line(
        &mut self,
        store: &mut Store,
        line: usize,
        text: &str,
        out: &mut VecDeque<(usize, ExportItem)>,
    ) -> Result<(), KernelError> {
        let items: Vec<&str> = text.split_ascii_whitespace().collect();
        let mut t = Tokens {
            items,
            pos: 0,
            line,
        };
        let first = t.next()?;
        if first.starts_with('#') {
            return self.declaration(store, line, first, &mut t, out);
        }
        let index = {
            t.pos = 0;
            t.usize()?
        };
        let tag = t.next()?;
        match tag {
            "#NS" | "#NI" => {
                if index != self.names.len() {
                    return Err(t.err(format!("name index {index} out of order")));
                }
                let parent_i = t.usize()?;
                let parent = self.name_at(&t, parent_i)?;
                let depth = self.name_depth[parent_i] + 1;
                if depth > self.limits.max_name_depth {
                    return Err(t.err("name too deep"));
                }
                let n = if tag == "#NS" {
                    let component =
                        name_component(text).ok_or_else(|| t.err("missing name component"))?;
                    store.name_str(parent, component)
                } else {
                    let k = t.u64()?;
                    t.end()?;
                    store.name_num(parent, k)
                };
                self.names.push(n);
                self.name_depth.push(depth);
            }
            "#US" | "#UM" | "#UIM" | "#UP" => {
                if index != self.levels.len() {
                    return Err(t.err(format!("level index {index} out of order")));
                }
                let (l, depth) = match tag {
                    "#US" => {
                        let i = t.usize()?;
                        let a = self.level_at(&t, i)?;
                        (store.level_succ(a), self.level_depth[i] + 1)
                    }
                    "#UP" => (store.level_param(self.name_tok(&mut t)?), 1),
                    _ => {
                        let i = t.usize()?;
                        let a = self.level_at(&t, i)?;
                        let j = t.usize()?;
                        let b = self.level_at(&t, j)?;
                        let depth = self.level_depth[i].max(self.level_depth[j]) + 1;
                        let l = if tag == "#UM" {
                            store.level_max_core(a, b)
                        } else {
                            store.level_imax_core(a, b)
                        };
                        (l, depth)
                    }
                };
                t.end()?;
                if depth > self.limits.max_level_depth {
                    return Err(t.err("level too deep"));
                }
                self.levels.push(l);
                self.level_depth.push(depth);
            }
            "#RR" if self.format == LineFormat::Lean4Export => {
                if index != self.rules.len() {
                    return Err(t.err(format!("recursor rule index {index} out of order")));
                }
                let ctor = self.name_tok(&mut t)?;
                let nfields = t.u32()?;
                let rhs = self.expr_tok(&mut t)?;
                t.end()?;
                self.rules.push((ctor, nfields, rhs));
            }
            _ if tag.starts_with("#E") => {
                if index != self.exprs.len() {
                    return Err(t.err(format!("expression index {index} out of order")));
                }
                let e = self.expression(store, tag, &mut t)?;
                if store.depth(e) > self.limits.max_expr_depth {
                    return Err(t.err("expression too deep"));
                }
                self.exprs.push(e);
            }
            other => return Err(t.err(format!("unknown tag '{other}'"))),
        }
        Ok(())
    }

    fn expression(
        &mut self,
        store: &mut Store,
        tag: &str,
        t: &mut Tokens,
    ) -> Result<ExprId, KernelError> {
        let e = match tag {
            "#EV" => {
                let i = t.u64()?;
                if i >= u32::MAX as u64 {
                    return Err(t.err("bound variable index out of range"));
                }
                store.mk_bvar(i as u32)
            }
            "#ES" => {
                let l = self.level_tok(t)?;
                store.mk_sort(l)
            }
            "#EC" => {
                let n = self.name_tok(t)?;
                let mut ls = Vec::new();
                while t.remaining() > 0 {
                    ls.push(self.level_tok(t)?);
                }
                store.mk_const(n, &ls)
            }
            "#EA" => {
                let f = self.expr_tok(t)?;
                let a = self.expr_tok(t)?;
                store.mk_app(f, a)
            }
            "#EL" | "#EP" => {
                let bi = Self::binder(t)?;
                let n = self.name_tok(t)?;
                let d = self.expr_tok(t)?;
                let b = self.expr_tok(t)?;
                if tag == "#EL" {
                    store.mk_lambda(n, bi, d, b)
                } else {
                    store.mk_pi(n, bi, d, b)
                }
            }
            "#EZ" => {
                let n = self.name_tok(t)?;
                let ty = self.expr_tok(t)?;
                let v = self.expr_tok(t)?;
                let b = self.expr_tok(t)?;
                store.mk_let(n, ty, v, b)
            }
            "#EJ" => {
                let n = self.name_tok(t)?;
                let i = t.u32()?;
                let e = self.expr_tok(t)?;
                store.mk_proj(n, i, e)
            }
            "#ELN" => {
                let digits = t.next()?;
                if digits.len() > self.limits.max_literal_digits {
                    return Err(t.err("literal too long"));
                }
                let n = Nat::parse_decimal(digits).ok_or_else(|| t.err("malformed literal"))?;
                store.mk_nat_lit(n)
            }
            "#ELS" => {
                let mut bytes = Vec::new();
                while t.remaining() > 0 {
                    let h = t.next()?;
                    let b = (h.len() == 2)
                        .then(|| u8::from_str_radix(h, 16).ok())
                        .flatten()
                        .ok_or_else(|| t.err(format!("malformed string byte '{h}'")))?;
                    bytes.push(b);
                }
                let s =
                    String::from_utf8(bytes).map_err(|_| t.err("string literal is not UTF-8"))?;
                store.mk_str_lit(&s)
            }
            other => return Err(t.err(format!("unknown expression tag '{other}'"))),
        };
        t.end()?;
        Ok(e)
    }

    fn declaration(
        &mut self,
        store: &mut Store,
        line: usize,
        tag: &str,
        t: &mut Tokens,
        out: &mut VecDeque<(usize, ExportItem)>,
    ) -> Result<(), KernelError> {
        let lean = self.format == LineFormat::Lean4Export;
        let decl = match tag {
            "#AX" => {
                let name = self.name_tok(t)?;
                let ty = self.expr_tok(t)?;
                Declaration::Axiom {
                    name,
                    ty,
                    level_params: self.rest_level_params(t)?,
                }
            }
            "#DEF" => {
                let name = self.name_tok(t)?;
                let ty = self.expr_tok(t)?;
                let value = self.expr_tok(t)?;
                let hints = match t.next()? {
                    "O" => Hints::Opaque,
                    "A" => Hints::Abbrev,
                    "R" => {
                        let h = t.u64()?;
                        Hints::Regular(h.min(u32::MAX as u64) as u32)
                    }
                    other => return Err(t.err(format!("unknown reducibility hint '{other}'"))),
                };
                Declaration::Definition {
                    name,
                    ty,
                    value,
                    hints,
                    level_params: self.rest_level_params(t)?,
                }
            }
            "#THM" | "#OPAQ" => {
                let name = self.name_tok(t)?;
                let ty = self.expr_tok(t)?;
                let value = self.expr_tok(t)?;
                let level_params = self.rest_level_params(t)?;
                if tag == "#THM" {
                    Declaration::Theorem {
                        name,
                        ty,
                        value,
                        level_params,
                    }
                } else {
                    Declaration::Opaque {
                        name,
                        ty,
                        value,
                        level_params,
                    }
                }
            }
            "#QUOT" if lean => return self.quot_line(store, line, t, out),
            "#IND" if lean => return self.ind_line(line, t, out),
            "#CTOR" if lean => return self.ctor_line(line, t, out),
            "#REC" if lean => return self.rec_line(line, t, out),
            "#QUOT" => {
                t.end()?;
                Declaration::Quot
            }
            "#IND" => self.reconstructed_inductive(t)?,
            other => return Err(t.err(format!("unknown declaration tag '{other}'"))),
        };
        out.push_back((line, ExportItem::Declaration(decl)));
        Ok(())
    }

    fn reconstructed_inductive(&self, t: &mut Tokens) -> Result<Declaration, KernelError> {
        let num_params = t.u32()?;
        let ntypes = t.usize()?;
        if ntypes > t.remaining() || ntypes > self.limits.max_block_items {
            return Err(t.err("inductive block is larger than its line"));
        }
        let mut types = Vec::new();
        for _ in 0..ntypes {
            let name = self.name_tok(t)?;
            let ty = self.expr_tok(t)?;
            let nctors = t.usize()?;
            if nctors > t.remaining() || nctors > self.limits.max_block_items {
                return Err(t.err("constructor list is larger than its line"));
            }
            let mut ctors = Vec::new();
            for _ in 0..nctors {
                let c = self.name_tok(t)?;
                let ct = self.expr_tok(t)?;
                ctors.push((c, ct));
            }
            types.push(InductiveType { name, ty, ctors });
        }
        Ok(Declaration::Inductive(InductiveDecl {
            num_params,
            types,
            level_params: self.rest_level_params(t)?,
        }))
    }

    fn quot_line(
        &mut self,
        store: &Store,
        line: usize,
        t: &mut Tokens,
        out: &mut VecDeque<(usize, ExportItem)>,
    ) -> Result<(), KernelError> {
        let name = self.name_tok(t)?;
        let ty = self.expr_tok(t)?;
        let level_params = self.rest_level_params(t)?;
        let kind = quot_kind(store, name).ok_or_else(|| t.err("not a quotient constant"))?;
        if !self.quot_declared {
            self.quot_declared = true;
            out.push_back((line, ExportItem::Declaration(Declaration::Quot)));
        }
        let claim = Generated {
            name,
            level_params,
            ty,
            kind: GeneratedKind::Quot(kind),
        };
        out.push_back((line, ExportItem::Generated(claim)));
        Ok(())
    }

    fn ind_line(
        &mut self,
        line: usize,
        t: &mut Tokens,
        out: &mut VecDeque<(usize, ExportItem)>,
    ) -> Result<(), KernelError> {
        let name = self.name_tok(t)?;
        let ty = self.expr_tok(t)?;
        let is_reflexive = t.flag()?;
        let is_rec = t.flag()?;
        let num_nested = t.u32()?;
        let num_params = t.u32()?;
        let num_indices = t.u32()?;
        let all = self.names_tok(t)?;
        let ctors = self.names_tok(t)?;
        let level_params = self.rest_level_params(t)?;
        let pos = all
            .iter()
            .position(|&n| n == name)
            .ok_or_else(|| t.err("an inductive type is missing from its own block"))?;
        let claim = Generated {
            name,
            level_params: level_params.clone(),
            ty,
            kind: GeneratedKind::Inductive {
                num_params,
                num_indices,
                all: all.clone(),
                ctors: ctors.clone(),
                num_nested,
                is_rec,
                is_reflexive,
            },
        };
        let idx = match self.pending.iter().position(|b| b.all.contains(&name)) {
            Some(i) => i,
            None => {
                self.pending.push(PendingBlock {
                    all: all.clone(),
                    level_params: level_params.clone(),
                    num_params,
                    types: all.iter().map(|_| None).collect(),
                    ctors: FxMap::default(),
                });
                self.pending.len() - 1
            }
        };
        let block = &mut self.pending[idx];
        if block.all != all || block.level_params != level_params || block.num_params != num_params
        {
            return Err(t.err("the types of one inductive block disagree on the block"));
        }
        if block.types[pos].is_some() {
            return Err(t.err("inductive type listed twice"));
        }
        block.types[pos] = Some(PendingType { ty, ctors, claim });
        self.flush_block(idx, line, out);
        Ok(())
    }

    fn ctor_line(
        &mut self,
        line: usize,
        t: &mut Tokens,
        out: &mut VecDeque<(usize, ExportItem)>,
    ) -> Result<(), KernelError> {
        let name = self.name_tok(t)?;
        let ty = self.expr_tok(t)?;
        let induct = self.name_tok(t)?;
        let cidx = t.u32()?;
        let num_params = t.u32()?;
        let num_fields = t.u32()?;
        let level_params = self.rest_level_params(t)?;
        let idx = self
            .pending
            .iter()
            .position(|b| {
                b.types
                    .iter()
                    .flatten()
                    .any(|ty| ty.claim.name == induct && ty.ctors.contains(&name))
            })
            .ok_or_else(|| t.err("constructor of no pending inductive type"))?;
        let block = &mut self.pending[idx];
        if block.level_params != level_params {
            return Err(t.err("constructor universe parameters differ from its block's"));
        }
        let claim = Generated {
            name,
            level_params,
            ty,
            kind: GeneratedKind::Constructor {
                induct,
                cidx,
                num_params,
                num_fields,
            },
        };
        if block.ctors.insert(name, (ty, claim)).is_some() {
            return Err(t.err("constructor listed twice"));
        }
        self.flush_block(idx, line, out);
        Ok(())
    }

    /// Emits the block at `idx` once every type and constructor line has arrived.
    fn flush_block(&mut self, idx: usize, line: usize, out: &mut VecDeque<(usize, ExportItem)>) {
        if !self.pending[idx].complete() {
            return;
        }
        let mut block = self.pending.remove(idx);
        let mut types = Vec::new();
        let mut claims = Vec::new();
        for pt in block.types.into_iter().flatten() {
            let name = pt.claim.name;
            claims.push(pt.claim);
            let mut ctors = Vec::new();
            for c in &pt.ctors {
                if let Some((cty, claim)) = block.ctors.remove(c) {
                    ctors.push((*c, cty));
                    claims.push(claim);
                }
            }
            types.push(InductiveType {
                name,
                ty: pt.ty,
                ctors,
            });
        }
        let decl = Declaration::Inductive(InductiveDecl {
            level_params: block.level_params,
            num_params: block.num_params,
            types,
        });
        out.push_back((line, ExportItem::Declaration(decl)));
        for c in claims {
            out.push_back((line, ExportItem::Generated(c)));
        }
    }

    fn rec_line(
        &mut self,
        line: usize,
        t: &mut Tokens,
        out: &mut VecDeque<(usize, ExportItem)>,
    ) -> Result<(), KernelError> {
        let name = self.name_tok(t)?;
        let ty = self.expr_tok(t)?;
        let all = self.names_tok(t)?;
        let num_params = t.u32()?;
        let num_indices = t.u32()?;
        let num_motives = t.u32()?;
        let num_minors = t.u32()?;
        let nrules = t.usize()?;
        if nrules > t.remaining() || nrules > self.limits.max_block_items {
            return Err(t.err("rule list is larger than its line"));
        }
        let mut rules = Vec::new();
        for _ in 0..nrules {
            let i = t.usize()?;
            let r = self
                .rules
                .get(i)
                .copied()
                .ok_or_else(|| t.err(format!("undefined recursor rule index {i}")))?;
            rules.push(r);
        }
        let k = t.flag()?;
        let level_params = self.rest_level_params(t)?;
        let claim = Generated {
            name,
            level_params,
            ty,
            kind: GeneratedKind::Recursor {
                all,
                num_params,
                num_indices,
                num_motives,
                num_minors,
                rules,
                k,
            },
        };
        out.push_back((line, ExportItem::Generated(claim)));
        Ok(())
    }
}

/// The quotient constant `name` denotes, if any.
pub(crate) fn quot_kind(store: &Store, name: NameId) -> Option<QuotKind> {
    let wk = &store.wk;
    if name == wk.quot {
        Some(QuotKind::Type)
    } else if name == wk.quot_mk {
        Some(QuotKind::Mk)
    } else if name == wk.quot_lift {
        Some(QuotKind::Lift)
    } else if name == wk.quot_ind {
        Some(QuotKind::Ind)
    } else {
        None
    }
}

/// The text after `<index> #NS <parent> `.
fn name_component(text: &str) -> Option<&str> {
    let mut rest = text;
    for _ in 0..3 {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let end = rest.find(|c: char| c.is_ascii_whitespace())?;
        rest = &rest[end..];
    }
    let mut chars = rest.chars();
    chars.next()?;
    Some(chars.as_str())
}

/// Writes declarations in the reconstructed format [`ExportReader`] reads.
pub struct ExportWriter<'s> {
    store: &'s Store,
    out: String,
    names: FxMap<NameId, usize>,
    levels: FxMap<LevelId, usize>,
    exprs: FxMap<ExprId, usize>,
}

impl<'s> ExportWriter<'s> {
    pub fn new(store: &'s Store) -> ExportWriter<'s> {
        let mut names = FxMap::default();
        names.insert(store.anonymous(), 0);
        let mut levels = FxMap::default();
        levels.insert(store.level_zero(), 0);
        ExportWriter {
            store,
            out: String::new(),
            names,
            levels,
            exprs: FxMap::default(),
        }
    }

    pub fn finish(self) -> String {
        self.out
    }

    fn name(&mut self, n: NameId) -> usize {
        if let Some(&i) = self.names.get(&n) {
            return i;
        }
        let line = match self.store.name_kind(n) {
            NameKind::Anonymous => return 0,
            NameKind::Str(p, s) => {
                let pi = self.name(p);
                format!("#NS {pi} {}", self.store.str(s))
            }
            NameKind::Num(p, k) => {
                let pi = self.name(p);
                format!("#NI {pi} {k}")
            }
        };
        let i = self.names.len();
        self.out.push_str(&format!("{i} {line}\n"));
        self.names.insert(n, i);
        i
    }

    fn level(&mut self, l: LevelId) -> usize {
        if let Some(&i) = self.levels.get(&l) {
            return i;
        }
        let line = match self.store.level_kind(l) {
            LevelKind::Zero => return 0,
            LevelKind::Succ(a) => format!("#US {}", self.level(a)),
            LevelKind::Max(a, b) => {
                let (x, y) = (self.level(a), self.level(b));
                format!("#UM {x} {y}")
            }
            LevelKind::IMax(a, b) => {
                let (x, y) = (self.level(a), self.level(b));
                format!("#UIM {x} {y}")
            }
            LevelKind::Param(n) => format!("#UP {}", self.name(n)),
        };
        let i = self.levels.len();
        self.out.push_str(&format!("{i} {line}\n"));
        self.levels.insert(l, i);
        i
    }

    fn children(&self, e: ExprId) -> Vec<ExprId> {
        match self.store.kind(e) {
            ExprKind::App(f, a) => vec![f, a],
            ExprKind::Lam(_, _, t, b) | ExprKind::Pi(_, _, t, b) => vec![t, b],
            ExprKind::Let(_, t, v, b) => vec![t, v, b],
            ExprKind::Proj(_, _, x) => vec![x],
            _ => Vec::new(),
        }
    }

    fn expr(&mut self, root: ExprId) -> usize {
        let mut stack = vec![(root, false)];
        while let Some((e, expanded)) = stack.pop() {
            if self.exprs.contains_key(&e) {
                continue;
            }
            if !expanded {
                stack.push((e, true));
                for c in self.children(e).into_iter().rev() {
                    if !self.exprs.contains_key(&c) {
                        stack.push((c, false));
                    }
                }
                continue;
            }
            let ix = |w: &Self, x: ExprId| w.exprs[&x];
            let line = match self.store.kind(e) {
                ExprKind::BVar(i) => format!("#EV {i}"),
                ExprKind::FVar(_) => "#EV 4294967295".to_string(),
                ExprKind::Sort(l) => format!("#ES {}", self.level(l)),
                ExprKind::Const(n, ls) => {
                    let mut s = format!("#EC {}", self.name(n));
                    for &l in self.store.levels(ls) {
                        s.push_str(&format!(" {}", self.level(l)));
                    }
                    s
                }
                ExprKind::App(f, a) => format!("#EA {} {}", ix(self, f), ix(self, a)),
                ExprKind::Lam(n, bi, t, b) | ExprKind::Pi(n, bi, t, b) => {
                    let tag = if matches!(self.store.kind(e), ExprKind::Lam(..)) {
                        "#EL"
                    } else {
                        "#EP"
                    };
                    let info = match bi {
                        BinderInfo::Default => "#BD",
                        BinderInfo::Implicit => "#BI",
                        BinderInfo::StrictImplicit => "#BS",
                        BinderInfo::InstImplicit => "#BC",
                    };
                    let ni = self.name(n);
                    format!("{tag} {info} {ni} {} {}", ix(self, t), ix(self, b))
                }
                ExprKind::Let(n, t, v, b) => {
                    let ni = self.name(n);
                    format!("#EZ {ni} {} {} {}", ix(self, t), ix(self, v), ix(self, b))
                }
                ExprKind::NatLit(n) => format!("#ELN {}", self.store.nat(n)),
                ExprKind::StrLit(s) => {
                    let mut line = "#ELS".to_string();
                    for b in self.store.str(s).bytes() {
                        line.push_str(&format!(" {b:02x}"));
                    }
                    line
                }
                ExprKind::Proj(s, i, x) => {
                    let ni = self.name(s);
                    format!("#EJ {ni} {i} {}", ix(self, x))
                }
            };
            let i = self.exprs.len();
            self.out.push_str(&format!("{i} {line}\n"));
            self.exprs.insert(e, i);
        }
        self.exprs[&root]
    }

    fn level_params(&mut self, params: &[NameId]) -> String {
        params
            .iter()
            .map(|&p| format!(" {}", self.name(p)))
            .collect()
    }

    pub fn declaration(&mut self, decl: &Declaration) {
        let line = match decl {
            Declaration::Axiom {
                name,
                level_params,
                ty,
            } => {
                let (n, t) = (self.name(*name), self.expr(*ty));
                format!("#AX {n} {t}{}", self.level_params(level_params))
            }
            Declaration::Definition {
                name,
                level_params,
                ty,
                value,
                hints,
            } => {
                let (n, t, v) = (self.name(*name), self.expr(*ty), self.expr(*value));
                let h = match hints {
                    Hints::Opaque => "O".to_string(),
                    Hints::Abbrev => "A".to_string(),
                    Hints::Regular(h) => format!("R {h}"),
                };
                format!("#DEF {n} {t} {v} {h}{}", self.level_params(level_params))
            }
            Declaration::Theorem {
                name,
                level_params,
                ty,
                value,
            }
            | Declaration::Opaque {
                name,
                level_params,
                ty,
                value,
            } => {
                let tag = if matches!(decl, Declaration::Theorem { .. }) {
                    "#THM"
                } else {
                    "#OPAQ"
                };
                let (n, t, v) = (self.name(*name), self.expr(*ty), self.expr(*value));
                format!("{tag} {n} {t} {v}{}", self.level_params(level_params))
            }
            Declaration::Quot => "#QUOT".to_string(),
            Declaration::Inductive(ind) => {
                let mut s = format!("#IND {} {}", ind.num_params, ind.types.len());
                for it in &ind.types {
                    let (n, t) = (self.name(it.name), self.expr(it.ty));
                    s.push_str(&format!(" {n} {t} {}", it.ctors.len()));
                    for &(c, ct) in &it.ctors {
                        let (cn, cti) = (self.name(c), self.expr(ct));
                        s.push_str(&format!(" {cn} {cti}"));
                    }
                }
                s.push_str(&self.level_params(&ind.level_params));
                s
            }
        };
        self.out.push_str(&line);
        self.out.push('\n');
    }
}

/// Renders declarations as export text.
pub fn write_export(store: &Store, decls: &[Declaration]) -> String {
    let mut w = ExportWriter::new(store);
    for d in decls {
        w.declaration(d);
    }
    w.finish()
}
