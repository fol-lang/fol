//! Lawful standards: `thm` laws inside `std` declarations, and the proof
//! obligations they put on every conforming type.
//!
//! A law is stated for the conforming type, which it calls `self`, like the
//! standard's required routines. A type `T` that claims the standard proves
//! each law with `thm (T)law: ... = prf { ... };`, or takes the law's default
//! proof when it writes none. Either way the obligation ends as the kernel
//! declaration `T.std.law`, whose type is the law instantiated at `T` and
//! whose value is the proof, so the kernel checks that the proof states
//! exactly the law. A law with neither proof is V1008.

use std::collections::{BTreeMap, BTreeSet};

use fol_parser::ast::{AstNode, FolType};
use fol_resolver::ResolvedWorkspace;

use super::collect::{ProofDecl, ProofInput};
use super::convert::Converter;
use super::run::{locate, reflect_mentions, ProofOutcome, Verdict};
use crate::engine::{kernel_limits, DEFAULT_FUEL};
use crate::error::{LawFault, LawUnproven, ProofError, ProofErrorKind};
use crate::pre::*;
use crate::reflect::Reflector;
use crate::session::{qualified, Session};

/// A `std` declaration with at least one law.
#[derive(Clone, Debug)]
pub struct LawfulStandard {
    pub path: String,
    pub file: String,
    pub generics: Vec<String>,
    pub laws: Vec<Law>,
    /// The required routines' signatures, or `None` when one of them has no
    /// proof model (a `pro`, or a type the prover cannot express).
    pub routines: Option<Vec<Required>>,
}

/// A required `fun` of a standard: its parameters after the implicit
/// receiver, its result, and its error.
#[derive(Clone, Debug)]
pub struct Required {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Option<Term>,
    pub err: Option<Term>,
}

/// One `thm` member of a standard, converted with every global name it uses
/// spelled by its full path.
#[derive(Clone, Debug)]
pub struct Law {
    pub decl: ThmDecl,
    pub span: Span,
}

/// A type's claim `typ T()(S[args])` on a standard that has laws.
#[derive(Clone, Debug)]
pub struct Conformance {
    pub package: String,
    pub file: String,
    /// The namespace the type is declared in.
    pub namespace: Vec<String>,
    pub ty: String,
    /// The standard as written in the claim.
    pub standard: Path,
    pub args: Vec<Term>,
    pub span: Span,
    /// The type's generic parameters; its laws are proved for every
    /// instantiation of them.
    pub generics: Vec<String>,
}

fn strip(node: &AstNode) -> &AstNode {
    match node {
        AstNode::Commented { node, .. } => strip(node),
        other => other,
    }
}

fn is_law(node: &AstNode) -> bool {
    matches!(strip(node), AstNode::ThmDecl { .. })
}

/// The namespace a declaration's name lives in: a receiver theorem or a
/// receiver routine lives under its receiver type, `ns::T::name`, and a
/// qualified receiver theorem under the standard, `ns::T::S::law`.
pub fn owner_namespace(conv: &Converter<'_>, node: &AstNode, ns: &[String]) -> Vec<String> {
    let (receiver, standard) = match strip(node) {
        AstNode::ThmDecl {
            receiver_type,
            standard,
            ..
        } => (receiver_type.as_ref(), standard.as_ref()),
        AstNode::FunDecl { receiver_type, .. } | AstNode::ProDecl { receiver_type, .. } => {
            (receiver_type.as_ref(), None)
        }
        _ => (None, None),
    };
    let (id, written) = match receiver {
        Some(FolType::Named { syntax_id, name }) => (
            *syntax_id,
            vec![name.split('[').next().unwrap_or(name).trim().to_string()],
        ),
        Some(FolType::QualifiedNamed { path }) => (path.final_syntax_id, path.segments.clone()),
        _ => return ns.to_vec(),
    };
    let mut out = match id.and_then(|i| conv.canon.get(&i)) {
        Some(full) => full.clone(),
        None => {
            let mut out = ns.to_vec();
            out.extend(written);
            out
        }
    };
    out.extend(standard.cloned());
    out
}

/// The last-segment names of every standard in `ws` that declares a law.
pub fn lawful_names(ws: &ResolvedWorkspace) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for pkg in ws.packages() {
        for unit in &pkg.program.syntax().source_units {
            for item in &unit.items {
                if let AstNode::StdDecl { name, body, .. } = strip(&item.node) {
                    if body.iter().any(is_law) {
                        out.insert(name.clone());
                    }
                }
            }
        }
    }
    out
}

fn contract_base(t: &FolType) -> Option<String> {
    let text = match t {
        FolType::Named { name, .. } => name.clone(),
        FolType::QualifiedNamed { path } => path.segments.join("::"),
        _ => return None,
    };
    let base = text.split('[').next().unwrap_or("").trim().to_string();
    Some(base.rsplit("::").next().unwrap_or(&base).to_string())
}

/// True when the item declares a lawful standard or claims one.
pub fn wants(node: &AstNode, lawful: &BTreeSet<String>) -> bool {
    match strip(node) {
        AstNode::StdDecl { body, .. } => body.iter().any(is_law),
        AstNode::TypeDecl {
            explicit_contracts, ..
        } => explicit_contracts
            .iter()
            .filter_map(contract_base)
            .any(|b| lawful.contains(&b)),
        _ => false,
    }
}

/// Records the laws of a standard, or the lawful claims of a type.
pub fn collect_item(
    conv: &mut Converter<'_>,
    input: &mut ProofInput,
    package: &str,
    file: &str,
    node: &AstNode,
    lawful: &BTreeSet<String>,
) {
    match strip(node) {
        AstNode::StdDecl {
            name,
            generics,
            body,
            ..
        } => {
            if !body.iter().any(is_law) {
                return;
            }
            let ns = conv.namespace.clone();
            // A namespace no declaration has, so every resolved global keeps
            // its full path and the law elaborates in any conformer's namespace.
            conv.namespace = vec![String::from("\0")];
            let mut laws = Vec::new();
            for member in body.iter().filter(|m| is_law(m)) {
                if let Some(Decl {
                    kind: DeclKind::Thm(decl),
                    span,
                }) = conv.decl(strip(member))
                {
                    laws.push(Law { decl, span });
                }
            }
            let required = required_routines(conv, body);
            conv.namespace = ns.clone();
            let routines: BTreeSet<&str> = body
                .iter()
                .filter_map(|m| match strip(m) {
                    AstNode::FunDecl { name, .. } | AstNode::ProDecl { name, .. } => {
                        Some(name.as_str())
                    }
                    _ => None,
                })
                .collect();
            for l in &laws {
                if routines.contains(l.decl.name.text.as_str()) {
                    conv.errors.push(super::ConvertError {
                        span: l.decl.name.span,
                        message: format!(
                            "the law `{}` has the name of a required routine of `{name}`",
                            l.decl.name.text
                        ),
                    });
                }
            }
            if laws.is_empty() {
                return;
            }
            input.standards.push(LawfulStandard {
                path: qualified(&ns, name),
                file: file.to_string(),
                generics: generics.iter().map(|g| g.name.clone()).collect(),
                laws,
                routines: required,
            });
        }
        AstNode::TypeDecl {
            syntax_id,
            name,
            generics,
            explicit_contracts,
            ..
        } => {
            let span = conv.span_of(*syntax_id).unwrap_or_default();
            for c in explicit_contracts {
                if !contract_base(c).is_some_and(|b| lawful.contains(&b)) {
                    continue;
                }
                let term = match conv.ty(c, span) {
                    Ok(t) => t,
                    Err(e) => {
                        conv.errors.push(e);
                        continue;
                    }
                };
                let (standard, args) = match term.kind {
                    TermKind::Name(p) => (p, Vec::new()),
                    TermKind::Inst { func, args } => match func.kind {
                        TermKind::Name(p) => (p, args),
                        _ => continue,
                    },
                    _ => continue,
                };
                input.conformances.push(Conformance {
                    package: package.to_string(),
                    file: file.to_string(),
                    namespace: conv.namespace.clone(),
                    ty: name.clone(),
                    standard,
                    args,
                    span,
                    generics: generics.iter().map(|g| g.name.clone()).collect(),
                });
            }
        }
        _ => {}
    }
}

/// The signatures of a standard's required routines, converted with every
/// global name spelled by its full path.
fn required_routines(conv: &Converter<'_>, body: &[AstNode]) -> Option<Vec<Required>> {
    let mut out = Vec::new();
    for member in body {
        match strip(member) {
            AstNode::FunDecl {
                syntax_id,
                name,
                params,
                return_type,
                error_type,
                ..
            } => {
                let span = conv.span_of(*syntax_id).unwrap_or_default();
                let mut ps = Vec::new();
                for p in params {
                    ps.push(Param {
                        name: Ident::new(&p.name, span),
                        ty: conv.ty(&p.param_type, span).ok()?,
                    });
                }
                let ret = match return_type {
                    Some(t) => Some(conv.ty(t, span).ok()?),
                    None => None,
                };
                let err = match error_type {
                    Some(t) => Some(conv.ty(t, span).ok()?),
                    None => None,
                };
                out.push(Required {
                    name: name.clone(),
                    params: ps,
                    ret,
                    err,
                });
            }
            AstNode::ProDecl { .. } => return None,
            _ => {}
        }
    }
    Some(out)
}

/// `t` with each free single-segment name in `map` replaced.
fn subst(t: &Term, map: &BTreeMap<String, Term>) -> Term {
    let kind = match &t.kind {
        TermKind::Name(p) if p.is_single() => match map.get(p.last()) {
            Some(r) => return r.clone(),
            None => t.kind.clone(),
        },
        TermKind::App { func, args } => TermKind::App {
            func: Box::new(subst(func, map)),
            args: args.iter().map(|a| subst(a, map)).collect(),
        },
        TermKind::Inst { func, args } => TermKind::Inst {
            func: Box::new(subst(func, map)),
            args: args.iter().map(|a| subst(a, map)).collect(),
        },
        TermKind::Binary { op, lhs, rhs } => TermKind::Binary {
            op: *op,
            lhs: Box::new(subst(lhs, map)),
            rhs: Box::new(subst(rhs, map)),
        },
        TermKind::Unary { op, operand } => TermKind::Unary {
            op: *op,
            operand: Box::new(subst(operand, map)),
        },
        TermKind::Quant {
            quant,
            binders,
            body,
        } => {
            let (binders, inner) = subst_binders(binders, map);
            TermKind::Quant {
                quant: *quant,
                binders,
                body: Box::new(subst(body, &inner)),
            }
        }
        TermKind::Lambda { binders, body } => {
            let (binders, inner) = subst_binders(binders, map);
            TermKind::Lambda {
                binders,
                body: Box::new(subst(body, &inner)),
            }
        }
        TermKind::When { scrutinee, arms } => TermKind::When {
            scrutinee: Box::new(subst(scrutinee, map)),
            arms: arms
                .iter()
                .map(|a| WhenArm {
                    pat: a.pat.clone(),
                    body: subst(&a.body, map),
                    span: a.span,
                })
                .collect(),
        },
        TermKind::If { cond, then_, else_ } => TermKind::If {
            cond: Box::new(subst(cond, map)),
            then_: Box::new(subst(then_, map)),
            else_: Box::new(subst(else_, map)),
        },
        TermKind::Seq(items) => TermKind::Seq(items.iter().map(|i| subst(i, map)).collect()),
        TermKind::Field { base, field } => TermKind::Field {
            base: Box::new(subst(base, map)),
            field: field.clone(),
        },
        TermKind::Ascribe { term, ty } => TermKind::Ascribe {
            term: Box::new(subst(term, map)),
            ty: Box::new(subst(ty, map)),
        },
        other => other.clone(),
    };
    Term::new(kind, t.span)
}

fn subst_binders(
    binders: &[Binder],
    map: &BTreeMap<String, Term>,
) -> (Vec<Binder>, BTreeMap<String, Term>) {
    let mut inner = map.clone();
    let mut out = Vec::new();
    for b in binders {
        out.push(Binder {
            name: b.name.clone(),
            ty: subst(&b.ty, &inner),
        });
        inner.remove(&b.name.text);
    }
    (out, inner)
}

fn subst_tactics(ts: &[Tactic], map: &BTreeMap<String, Term>) -> Vec<Tactic> {
    ts.iter()
        .map(|t| Tactic {
            args: t
                .args
                .iter()
                .map(|a| TacArg {
                    span: a.span,
                    kind: match &a.kind {
                        TacArgKind::Term(x) => TacArgKind::Term(subst(x, map)),
                        TacArgKind::Decl { name, ty, value } => TacArgKind::Decl {
                            name: name.clone(),
                            ty: ty.as_ref().map(|x| subst(x, map)),
                            value: value.as_ref().map(|x| subst(x, map)),
                        },
                        TacArgKind::Step { rel, proof } => TacArgKind::Step {
                            rel: subst(rel, map),
                            proof: subst_tactics(proof, map),
                        },
                    },
                })
                .collect(),
            arms: t
                .arms
                .iter()
                .map(|a| TacArm {
                    pat: a.pat.clone(),
                    body: subst_tactics(&a.body, map),
                    span: a.span,
                })
                .collect(),
            ..t.clone()
        })
        .collect()
}

/// The method names `x.m` a term uses.
fn methods_of(t: &Term, out: &mut BTreeSet<String>) {
    if let TermKind::Field { field, .. } = &t.kind {
        out.insert(field.text.clone());
    }
    let mut rec = |x: &Term| methods_of(x, out);
    match &t.kind {
        TermKind::Field { base, .. } => rec(base),
        TermKind::App { func, args } | TermKind::Inst { func, args } => {
            rec(func);
            args.iter().for_each(rec);
        }
        TermKind::Binary { lhs, rhs, .. } => {
            rec(lhs);
            rec(rhs);
        }
        TermKind::Unary { operand, .. } => rec(operand),
        TermKind::Quant { binders, body, .. } | TermKind::Lambda { binders, body } => {
            binders.iter().for_each(|b| rec(&b.ty));
            rec(body);
        }
        TermKind::When { scrutinee, arms } => {
            rec(scrutinee);
            arms.iter().for_each(|a| rec(&a.body));
        }
        TermKind::If { cond, then_, else_ } => {
            rec(cond);
            rec(then_);
            rec(else_);
        }
        TermKind::Seq(items) => items.iter().for_each(rec),
        TermKind::Ascribe { term, ty } => {
            rec(term);
            rec(ty);
        }
        _ => {}
    }
}

fn tactic_methods(ts: &[Tactic], out: &mut BTreeSet<String>) {
    for t in ts {
        for a in &t.args {
            match &a.kind {
                TacArgKind::Term(x) => methods_of(x, out),
                TacArgKind::Decl { ty, value, .. } => ty
                    .iter()
                    .chain(value.iter())
                    .for_each(|x| methods_of(x, out)),
                TacArgKind::Step { rel, proof } => {
                    methods_of(rel, out);
                    tactic_methods(proof, out);
                }
            }
        }
        for arm in &t.arms {
            tactic_methods(&arm.body, out);
        }
    }
}

/// The method names a theorem's statement, parameters, and proof use.
pub fn method_names(d: &Decl) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let DeclKind::Thm(t) = &d.kind {
        t.params.iter().for_each(|p| methods_of(&p.ty, &mut out));
        methods_of(&t.prop, &mut out);
        if let Some(p) = &t.proof {
            tactic_methods(&p.tactics, &mut out);
        }
    }
    out
}

fn find_standard<'a>(input: &'a ProofInput, c: &Conformance) -> Option<&'a LawfulStandard> {
    let written = c.standard.joined();
    (0..=c.namespace.len())
        .rev()
        .map(|i| qualified(&c.namespace[..i], &written))
        .find_map(|p| input.standards.iter().find(|s| s.path == p))
}

/// The law `law` of `std` instantiated at the claim `c`: `self` is the
/// conforming type and the standard's generics are the claim's arguments.
/// For a generic type `Box(T)`, `self` is a `Box[T]` and the law is stated
/// for every `T`: the type's generics come first, and a law generic of the
/// same name is renamed.
fn instantiate(std: &LawfulStandard, law: &Law, c: &Conformance) -> ThmDecl {
    let span = law.decl.name.span;
    let name = |s: &str| Term::new(TermKind::Name(Path::single(s, span)), span);
    let own: BTreeSet<&str> = law
        .decl
        .generics
        .iter()
        .map(|g| g.name.text.as_str())
        .collect();
    let mut map: BTreeMap<String, Term> = std
        .generics
        .iter()
        .cloned()
        .zip(c.args.iter().cloned())
        .filter(|(g, _)| !own.contains(g.as_str()))
        .collect();
    for g in &own {
        if c.generics.iter().any(|t| t == g) {
            map.insert(g.to_string(), name(&format!("{g}_law")));
        }
    }
    let ty = if c.generics.is_empty() {
        name(&c.ty)
    } else {
        Term::new(
            TermKind::Inst {
                func: Box::new(name(&c.ty)),
                args: c.generics.iter().map(|g| name(g)).collect(),
            },
            span,
        )
    };
    let mut params = vec![Param {
        name: Ident::new("self", span),
        ty,
    }];
    params.extend(law.decl.params.iter().map(|p| Param {
        name: p.name.clone(),
        ty: subst(&p.ty, &map),
    }));
    let mut generics: Vec<Generic> = c
        .generics
        .iter()
        .map(|g| Generic {
            name: Ident::new(g, span),
            bounds: Vec::new(),
        })
        .collect();
    generics.extend(law.decl.generics.iter().map(|g| {
        let renamed = match map.get(&g.name.text) {
            Some(Term {
                kind: TermKind::Name(p),
                ..
            }) if own.contains(g.name.text.as_str()) => Ident::new(p.last(), g.name.span),
            _ => g.name.clone(),
        };
        Generic {
            name: renamed,
            bounds: g.bounds.iter().map(|b| subst(b, &map)).collect(),
        }
    }));
    ThmDecl {
        name: law.decl.name.clone(),
        opts: law.decl.opts.clone(),
        generics,
        params,
        prop: subst(&law.decl.prop, &map),
        proof: law.decl.proof.as_ref().map(|p| Proof {
            tactics: subst_tactics(&p.tactics, &map),
            span: p.span,
        }),
    }
}

fn law_error(c: &Conformance, std: &str, law: &str, kind: LawFault) -> ProofError {
    ProofError {
        decl: qualified(&c.namespace, &c.ty),
        span: c.span,
        kind: ProofErrorKind::LawUnproven(Box::new(LawUnproven {
            standard: std.to_string(),
            law: law.to_string(),
            ty: c.ty.clone(),
            generics: c.generics.clone(),
            fault: kind,
        })),
    }
}

/// Why a certificate was not declared: the proof states another statement,
/// or the law itself did not elaborate.
enum CertFault {
    Mismatch(LawFault),
    Error(Box<ProofError>),
}

/// The receiver theorems `c`'s laws are proved by, by full path.
fn written_proofs(input: &ProofInput, c: &Conformance) -> Vec<String> {
    let Some(std) = find_standard(input, c) else {
        return Vec::new();
    };
    let mut owner = c.namespace.clone();
    owner.push(c.ty.clone());
    let mut cert_ns = owner.clone();
    cert_ns.push(last_segment(&std.path));
    let mut out = Vec::new();
    for law in &std.laws {
        for ns in [&cert_ns, &owner] {
            let p = qualified(ns, &law.decl.name.text);
            if input.decls.iter().any(|d| d.path == p) {
                out.push(p);
                break;
            }
        }
    }
    out
}

/// True when every receiver theorem `c`'s laws are proved by has been
/// checked, so its obligations can be certified.
pub fn ready(s: &Session, input: &ProofInput, c: &Conformance) -> bool {
    written_proofs(input, c)
        .iter()
        .all(|p| s.record(p).is_some())
}

/// Checks the law obligations of the conformance `c`: a written proof is
/// matched against the law by the kernel, a default proof is checked at the
/// conforming type, a law with neither is tried automatically and is V1008
/// when that fails. When every law is certified and the standard has a
/// structure, `c`'s instance is declared, so generic theorems over the
/// standard apply at the type.
pub fn check_one(
    s: &mut Session,
    mut reflector: Option<&mut Reflector<'_>>,
    input: &ProofInput,
    c: &Conformance,
    out: &mut ProofOutcome,
) {
    let written: BTreeSet<&str> = input.decls.iter().map(|d| d.path.as_str()).collect();
    let Some(std) = find_standard(input, c) else {
        return;
    };
    let std_name = last_segment(&std.path);
    let mut owner = c.namespace.clone();
    owner.push(c.ty.clone());
    let mut cert_ns = owner.clone();
    cert_ns.push(std_name.clone());
    let mut certified = 0;
    for law in &std.laws {
        let name = &law.decl.name.text;
        let inst = instantiate(std, law, c);
        let proof_path = qualified(&owner, name);
        let cert_path = qualified(&cert_ns, name);
        let others = sharing(input, c, &std.path, name);
        let by_cert = written.contains(cert_path.as_str());
        let own = !by_cert && written.contains(proof_path.as_str());
        if own && !others.is_empty() {
            let e = law_error(c, &std_name, name, LawFault::Ambiguous { others });
            out.diagnostics.push(locate(input, &c.file, e));
            continue;
        }
        let probe = ProofDecl {
            module: Module {
                namespace: owner.clone(),
                file: c.file.clone(),
                decls: vec![Decl {
                    kind: DeclKind::Thm(ThmDecl {
                        proof: if own || by_cert {
                            None
                        } else {
                            inst.proof.clone()
                        },
                        ..inst.clone()
                    }),
                    span: c.span,
                }],
            },
            package: c.package.clone(),
            path: proof_path.clone(),
        };
        if let Some(mut e) =
            reflect_mentions(s, reflector.as_deref_mut(), &probe, &mut out.reflected)
        {
            e.decl = proof_path.clone();
            e.span = c.span;
            out.diagnostics.push(locate(input, &c.file, e));
            continue;
        }
        let mut verdict = Verdict {
            path: cert_path.clone(),
            package: c.package.clone(),
            theorem: true,
            accepted: false,
            cached: false,
            assumed: false,
            axioms: Vec::new(),
        };
        if own || by_cert {
            let at = if own { &proof_path } else { &cert_path };
            if !s.record(at).is_some_and(|r| r.accepted) {
                continue;
            }
        } else if let Some(p) = &inst.proof {
            let m = Module {
                namespace: cert_ns.clone(),
                file: std.file.clone(),
                decls: vec![Decl {
                    kind: DeclKind::Thm(ThmDecl {
                        proof: Some(p.clone()),
                        ..inst.clone()
                    }),
                    span: law.span,
                }],
            };
            let report = s.check_module(&m);
            let ok = report.is_ok();
            for mut e in report.errors {
                e.decl = cert_path.clone();
                out.diagnostics.push(locate(input, &std.file, e));
            }
            if !ok {
                out.verdicts.push(verdict);
                continue;
            }
        } else if let Err(tried) = automatic(s, &owner, &cert_ns, &c.file, &inst, c.span) {
            let shown = input
                .sources
                .get(&std.file)
                .and_then(|src| src.text.get(law.span.start as usize..law.span.end as usize))
                .map(|t| t.trim_end_matches(';').trim().to_string())
                .unwrap_or_else(|| format!("thm {name}"));
            let fault = LawFault::Missing {
                law_text: shown,
                generics: std
                    .generics
                    .iter()
                    .zip(c.args.iter())
                    .map(|(g, a)| (g.clone(), show_term(a)))
                    .collect(),
                tried,
            };
            let e = law_error(c, &std_name, name, fault);
            out.diagnostics.push(locate(input, &c.file, e));
            out.verdicts.push(verdict);
            continue;
        }
        let result = if own {
            certify(s, &owner, &std_name, &inst)
        } else {
            verify(s, &owner, &std_name, &inst)
        };
        match result {
            Ok(cert) => {
                verdict.accepted = true;
                verdict.axioms = s.axioms_of_kernel(cert);
                certified += 1;
            }
            Err(fault) => {
                let e = match fault {
                    CertFault::Mismatch(f) => law_error(c, &std_name, &law.decl.name.text, f),
                    CertFault::Error(e) => *e,
                };
                out.diagnostics.push(locate(input, &c.file, e));
            }
        }
        out.verdicts.push(verdict);
    }
    if certified < std.laws.len() {
        return;
    }
    let mut instances = Vec::new();
    if let (Some(r), Some(routines)) = (reflector, &std.routines) {
        for m in routines {
            let path = qualified(&owner, &m.name);
            if super::run::reflect_routine(s, r, &path, &mut out.reflected).is_err() {
                return;
            }
        }
        if !c.generics.is_empty() {
            let names: Vec<String> = routines.iter().map(|m| m.name.clone()).collect();
            instances = r.generic_instances(s, &qualified(&c.namespace, &c.ty), &names);
            for inst in &mut instances {
                for (m, path) in inst.paths.clone() {
                    if let Ok(f) = super::run::reflect_routine(s, r, &path, &mut out.reflected) {
                        inst.routines.insert(m, f.kernel);
                    }
                }
            }
        }
    }
    let Ok(declared) = super::classes::declare_instance(s, std, c, &std_name, &instances) else {
        return;
    };
    for (path, cert) in declared.certified {
        out.verdicts.push(Verdict {
            path,
            package: c.package.clone(),
            theorem: true,
            accepted: true,
            cached: false,
            assumed: false,
            axioms: s.axioms_of_kernel(cert),
        });
    }
    for message in declared.refused {
        let e = ProofError {
            decl: qualified(&c.namespace, &c.ty),
            span: c.span,
            kind: ProofErrorKind::KernelRejected { message },
        };
        out.diagnostics.push(locate(input, &c.file, e));
    }
}

fn last_segment(path: &str) -> String {
    path.rsplit("::").next().unwrap_or(path).to_string()
}

/// The other standards `c`'s type claims that also have a law named `law`.
fn sharing(input: &ProofInput, c: &Conformance, std_path: &str, law: &str) -> Vec<String> {
    let mut out = Vec::new();
    for o in &input.conformances {
        if o.ty != c.ty || o.namespace != c.namespace || o.package != c.package {
            continue;
        }
        let Some(other) = find_standard(input, o) else {
            continue;
        };
        if other.path != std_path && other.laws.iter().any(|l| l.decl.name.text == law) {
            out.push(last_segment(&other.path));
        }
    }
    out
}

/// Proves `inst` at `cert_ns` automatically: `smp` over the conforming
/// type's routines the law names, then `lia` with them unfolded. Returns the
/// scripts that were tried when neither closes it.
fn automatic(
    s: &mut Session,
    owner: &[String],
    cert_ns: &[String],
    file: &str,
    inst: &ThmDecl,
    span: Span,
) -> Result<(), Vec<String>> {
    let decl = Decl {
        kind: DeclKind::Thm(inst.clone()),
        span,
    };
    let routines: Vec<String> = method_names(&decl)
        .into_iter()
        .filter(|m| {
            let n = s.engine.decl_name(owner, m);
            s.engine.k.env.contains(n)
        })
        .collect();
    let tactic = |name: &str, args: &[String]| Tactic {
        name: Ident::new(name, span),
        options: Vec::new(),
        args: args
            .iter()
            .map(|a| TacArg {
                kind: TacArgKind::Term(Term::new(TermKind::Name(Path::single(a, span)), span)),
                span,
            })
            .collect(),
        arms: Vec::new(),
        span,
    };
    let mut scripts = vec![vec![tactic("smp", &routines)]];
    let mut unfolded = Vec::new();
    if !routines.is_empty() {
        unfolded.push(tactic("unf", &routines));
    }
    unfolded.push(tactic("lia", &[]));
    scripts.push(unfolded);
    let mut tried = Vec::new();
    for tactics in scripts {
        let shown: Vec<String> = tactics
            .iter()
            .map(|t| {
                let args: Vec<&str> = t
                    .args
                    .iter()
                    .filter_map(|a| match &a.kind {
                        TacArgKind::Term(x) => match &x.kind {
                            TermKind::Name(p) => Some(p.last()),
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect();
                if args.is_empty() {
                    t.name.text.clone()
                } else {
                    format!("{} {}", t.name.text, args.join(", "))
                }
            })
            .collect();
        tried.push(shown.join("; "));
        let m = Module {
            namespace: cert_ns.to_vec(),
            file: file.to_string(),
            decls: vec![Decl {
                kind: DeclKind::Thm(ThmDecl {
                    proof: Some(Proof { tactics, span }),
                    ..inst.clone()
                }),
                span,
            }],
        };
        if s.check_module(&m).is_ok() {
            return Ok(());
        }
    }
    Err(tried)
}

/// The law `inst` instantiated at `owner`, as a closed kernel type with its
/// level parameters.
fn law_type(
    s: &mut Session,
    owner: &[String],
    inst: &ThmDecl,
) -> Result<(fol_kernel::ExprId, Vec<fol_kernel::NameId>), CertFault> {
    let e = &mut s.engine;
    e.fuel = crate::engine::Fuel::new(inst.opts.lim.unwrap_or(DEFAULT_FUEL));
    let law = &inst.name.text;
    let header = e
        .elab_header(owner, &inst.generics, &inst.params)
        .map_err(|l| CertFault::Error(Box::new(e.elab_err(law, l))))?;
    let mut sc = header.scope;
    let prop = e
        .elab_prop(&mut sc, &inst.prop)
        .and_then(|p| e.finish_term(p, "statement", inst.prop.span))
        .map_err(|l| CertFault::Error(Box::new(e.elab_err(law, l))))?;
    let ty = e.k.store.mk_pi_fvars(&header.binders, prop);
    let mut lps = header.level_params.clone();
    let ty = e.generalize_levels(ty, &mut lps, true);
    Ok((ty, lps))
}

/// The declared type and level-parameter count of the theorem at `ns::law`.
fn declared(
    s: &mut Session,
    ns: &[String],
    law: &str,
) -> Result<(fol_kernel::NameId, fol_kernel::ExprId, usize), CertFault> {
    let n = s.engine.decl_name(ns, law);
    match s.engine.find(n) {
        Some(info) => Ok((n, info.ty, info.level_params.len())),
        None => {
            let missing = internal(law, "the law's proof is not declared");
            Err(CertFault::Error(Box::new(missing)))
        }
    }
}

fn mismatch(
    s: &mut Session,
    written: String,
    law: fol_kernel::ExprId,
    found: fol_kernel::ExprId,
) -> CertFault {
    CertFault::Mismatch(LawFault::Mismatch {
        written,
        law_statement: s.engine.show(law),
        proof_statement: s.engine.show(found),
    })
}

/// Checks that the theorem already declared at `T.std.law` states the law
/// at `T`, by the kernel's definitional equality.
fn verify(
    s: &mut Session,
    owner: &[String],
    std_name: &str,
    inst: &ThmDecl,
) -> Result<fol_kernel::NameId, CertFault> {
    let (ty, lps) = law_type(s, owner, inst)?;
    let mut cert_ns = owner.to_vec();
    cert_ns.push(std_name.to_string());
    let (cert, found_ty, found_lps) = declared(s, &cert_ns, &inst.name.text)?;
    let same = found_lps == lps.len()
        && s.engine
            .with_tc(|tc| tc.is_def_eq(ty, found_ty))
            .unwrap_or(false);
    if same {
        Ok(cert)
    } else {
        let written = format!("{std_name}::{}", inst.name.text);
        Err(mismatch(s, written, ty, found_ty))
    }
}

/// Declares `T.std.law : <law at T> := T.law` for the kernel to check.
fn certify(
    s: &mut Session,
    owner: &[String],
    std_name: &str,
    inst: &ThmDecl,
) -> Result<fol_kernel::NameId, CertFault> {
    let law = inst.name.text.clone();
    let (ty, lps) = law_type(s, owner, inst)?;
    let (proof, found_ty, found_lps) = declared(s, owner, &law)?;
    if found_lps != lps.len() {
        return Err(mismatch(s, law, ty, found_ty));
    }
    let mut cert_ns = owner.to_vec();
    cert_ns.push(std_name.to_string());
    let e = &mut s.engine;
    let cert = e.decl_name(&cert_ns, &law);
    let levels: Vec<_> = lps.iter().map(|&n| e.k.store.level_param(n)).collect();
    let value = e.k.store.mk_const(proof, &levels);
    let decl = fol_kernel::Declaration::Theorem {
        name: cert,
        level_params: lps,
        ty,
        value,
    };
    match e.add_decl(decl, kernel_limits(DEFAULT_FUEL)) {
        Ok(()) => {
            e.globals
                .info
                .insert(cert, crate::engine::GlobalKind::Thm { axm: false });
            Ok(cert)
        }
        Err(_) => Err(mismatch(s, law, ty, found_ty)),
    }
}

fn internal(decl: &str, message: &str) -> ProofError {
    ProofError {
        decl: decl.to_string(),
        span: Span::default(),
        kind: ProofErrorKind::KernelRejected {
            message: message.to_string(),
        },
    }
}

/// A pre-term in source-like syntax, for messages.
fn show_term(t: &Term) -> String {
    match &t.kind {
        TermKind::Name(p) => p.joined(),
        TermKind::Inst { func, args } => format!(
            "{}[{}]",
            show_term(func),
            args.iter().map(show_term).collect::<Vec<_>>().join(", ")
        ),
        TermKind::Prp => "prp".to_string(),
        _ => "_".to_string(),
    }
}
