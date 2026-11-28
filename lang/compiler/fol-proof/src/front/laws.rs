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
/// receiver routine lives under its receiver type, `ns::T::name`.
pub fn owner_namespace(conv: &Converter<'_>, node: &AstNode, ns: &[String]) -> Vec<String> {
    let receiver = match strip(node) {
        AstNode::ThmDecl { receiver_type, .. }
        | AstNode::FunDecl { receiver_type, .. }
        | AstNode::ProDecl { receiver_type, .. } => receiver_type.as_ref(),
        _ => None,
    };
    let (id, written) = match receiver {
        Some(FolType::Named { syntax_id, name }) => (
            *syntax_id,
            vec![name.split('[').next().unwrap_or(name).trim().to_string()],
        ),
        Some(FolType::QualifiedNamed { path }) => (path.final_syntax_id, path.segments.clone()),
        _ => return ns.to_vec(),
    };
    match id.and_then(|i| conv.canon.get(&i)) {
        Some(full) => full.clone(),
        None => {
            let mut out = ns.to_vec();
            out.extend(written);
            out
        }
    }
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
            });
        }
        AstNode::TypeDecl {
            syntax_id,
            name,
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
                });
            }
        }
        _ => {}
    }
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
fn instantiate(std: &LawfulStandard, law: &Law, c: &Conformance) -> ThmDecl {
    let map: BTreeMap<String, Term> = std
        .generics
        .iter()
        .cloned()
        .zip(c.args.iter().cloned())
        .collect();
    let mut params = vec![Param {
        name: Ident::new("self", law.decl.name.span),
        ty: Term::new(
            TermKind::Name(Path::single(&c.ty, law.decl.name.span)),
            law.decl.name.span,
        ),
    }];
    params.extend(law.decl.params.iter().map(|p| Param {
        name: p.name.clone(),
        ty: subst(&p.ty, &map),
    }));
    ThmDecl {
        name: law.decl.name.clone(),
        opts: law.decl.opts.clone(),
        generics: Vec::new(),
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

/// Checks every law obligation of `input`'s conformances, after the
/// declarations themselves: a written proof is matched against the law by the
/// kernel, a default proof is checked at the conforming type, and a law with
/// neither is V1008.
pub fn check(
    s: &mut Session,
    mut reflector: Option<&mut Reflector<'_>>,
    input: &ProofInput,
    out: &mut ProofOutcome,
) {
    let written: BTreeSet<&str> = input.decls.iter().map(|d| d.path.as_str()).collect();
    for c in &input.conformances {
        let Some(std) = find_standard(input, c) else {
            continue;
        };
        let std_name = std
            .path
            .rsplit("::")
            .next()
            .unwrap_or(&std.path)
            .to_string();
        let mut owner = c.namespace.clone();
        owner.push(c.ty.clone());
        for law in &std.laws {
            let inst = instantiate(std, law, c);
            let proof_path = qualified(&owner, &law.decl.name.text);
            let cert_path = qualified(&owner, &format!("{std_name}::{}", law.decl.name.text));
            let own = written.contains(proof_path.as_str());
            let probe = ProofDecl {
                module: Module {
                    namespace: owner.clone(),
                    file: c.file.clone(),
                    decls: vec![Decl {
                        kind: DeclKind::Thm(ThmDecl {
                            proof: if own { None } else { inst.proof.clone() },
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
            if own {
                if !s.record(&proof_path).is_some_and(|r| r.accepted) {
                    continue;
                }
            } else if let Some(p) = &inst.proof {
                let m = Module {
                    namespace: owner.clone(),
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
                    e.decl = proof_path.clone();
                    out.diagnostics.push(locate(input, &std.file, e));
                }
                if !ok {
                    out.verdicts.push(verdict);
                    continue;
                }
            } else {
                let shown = input
                    .sources
                    .get(&std.file)
                    .and_then(|src| src.text.get(law.span.start as usize..law.span.end as usize))
                    .map(|t| t.trim_end_matches(';').trim().to_string())
                    .unwrap_or_else(|| format!("thm {}", law.decl.name.text));
                let fault = LawFault::Missing {
                    law_text: shown,
                    generics: std
                        .generics
                        .iter()
                        .zip(c.args.iter())
                        .map(|(g, a)| (g.clone(), show_term(a)))
                        .collect(),
                };
                let e = law_error(c, &std_name, &law.decl.name.text, fault);
                out.diagnostics.push(locate(input, &c.file, e));
                out.verdicts.push(verdict);
                continue;
            }
            match certify(s, &owner, &std_name, &inst) {
                Ok(cert) => {
                    verdict.accepted = true;
                    verdict.axioms = s.axioms_of_kernel(cert);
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
    }
}

/// Declares `T.std.law : <law at T> := T.law` for the kernel to check.
fn certify(
    s: &mut Session,
    owner: &[String],
    std_name: &str,
    inst: &ThmDecl,
) -> Result<fol_kernel::NameId, CertFault> {
    let e = &mut s.engine;
    e.fuel = crate::engine::Fuel::new(inst.opts.lim.unwrap_or(DEFAULT_FUEL));
    let law = &inst.name.text;
    let header = e
        .elab_header(owner, &[], &inst.params)
        .map_err(|l| CertFault::Error(Box::new(e.elab_err(law, l))))?;
    let mut sc = header.scope;
    let prop = e
        .elab_prop(&mut sc, &inst.prop)
        .and_then(|p| e.finish_term(p, "statement", inst.prop.span))
        .map_err(|l| CertFault::Error(Box::new(e.elab_err(law, l))))?;
    let ty = e.k.store.mk_pi_fvars(&header.binders, prop);
    let mut lps = Vec::new();
    let ty = e.generalize_levels(ty, &mut lps, true);
    let proof = e.decl_name(owner, law);
    let mut cert_ns = owner.to_vec();
    cert_ns.push(std_name.to_string());
    let cert = e.decl_name(&cert_ns, law);
    let (found_ty, found_lps) = match e.find(proof) {
        Some(info) => (info.ty, info.level_params.len()),
        None => {
            let missing = internal(law, "the law's proof is not declared");
            return Err(CertFault::Error(Box::new(missing)));
        }
    };
    let mismatch = |e: &mut crate::engine::Engine| {
        CertFault::Mismatch(LawFault::Mismatch {
            law_statement: e.show(ty),
            proof_statement: e.show(found_ty),
        })
    };
    if found_lps != lps.len() {
        return Err(mismatch(e));
    }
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
        Err(_) => Err(mismatch(e)),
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
