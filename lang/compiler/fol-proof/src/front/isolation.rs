//! What the contracts of a program are stated with.
//!
//! A clause (`req`, `ens`, `inv`, `dec`) says something about a program. It may
//! use ghost definitions, which mean what they say, and nothing that rests on a
//! theorem, so that no edit of a proof changes what a program promises.

use std::collections::{BTreeMap, BTreeSet};

use fol_parser::ast::{
    AsmOption, AstNode, CallSurface, FunOption, QualifiedPath, SyntaxNodeId, TypeOption,
};

use super::collect::{ProofDecl, ProofInput};
use super::convert::{ConvertError, Converter};
use super::run::candidates;
use crate::pre::{DeclKind, Span};

/// A name in a clause or a definition.
#[derive(Clone, Debug)]
struct Named {
    /// The full paths it can mean, the nearest first.
    paths: Vec<String>,
    span: Span,
}

/// One clause of a contract.
#[derive(Clone, Debug)]
struct Clause {
    package: String,
    file: String,
    /// The declaration that the clause belongs to.
    owner: String,
    /// The word that introduces it.
    word: &'static str,
    /// Whether it is the invariant of a type.
    of_type: bool,
    names: Vec<Named>,
}

/// The clauses and ghost definitions of a workspace with the names in them.
#[derive(Default)]
pub(super) struct Statements {
    clauses: Vec<Clause>,
    definitions: BTreeMap<String, Vec<Named>>,
}

/// A clause that rests on a proof.
#[derive(Clone, Debug)]
pub struct Refusal {
    pub owner: String,
    pub file: String,
    pub error: ConvertError,
}

/// What a name in a clause leads to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Meaning {
    Theorem,
    Definition,
}

impl Statements {
    /// Notes the clauses of `node`, a declaration that programs keep.
    pub(super) fn add_clauses(
        &mut self,
        conv: &Converter<'_>,
        node: &AstNode,
        package: &str,
        file: &str,
    ) {
        let mut found = Vec::new();
        clauses_in(node, &mut found);
        for (word, clause) in found {
            let mut names = Vec::new();
            names_in(conv, clause, &mut names);
            self.clauses.push(Clause {
                package: package.to_string(),
                file: file.to_string(),
                owner: name_of(node).to_string(),
                word,
                of_type: matches!(node, AstNode::TypeDecl { .. }),
                names,
            });
        }
    }

    /// Notes what the ghost definition `node` at `path` is stated with.
    pub(super) fn add_definition(&mut self, conv: &Converter<'_>, node: &AstNode, path: &str) {
        let mut names = Vec::new();
        names_in(conv, node, &mut names);
        self.definitions.insert(path.to_string(), names);
    }

    /// The paths that the clauses of other packages than `std` name.
    pub(super) fn named_outside(&self, std: &str) -> BTreeSet<String> {
        let clauses = self.clauses.iter().filter(|one| one.package != std);
        let names = clauses.flat_map(|one| &one.names);
        names.flat_map(|name| name.paths.iter().cloned()).collect()
    }

    /// Notes in `input` which clauses are refused, and which definitions have
    /// to be known before the contracts are checked.
    pub(super) fn judge(&self, input: &mut ProofInput) {
        let meanings = meanings(input);
        let mut needed = BTreeSet::new();
        for clause in &self.clauses {
            for name in &clause.names {
                let Some((path, meaning)) = meant(&meanings, name) else {
                    continue;
                };
                let message = match self.theorem_under(&meanings, path, meaning) {
                    Some(theorem) if theorem == path => format!(
                        "`{}` uses the theorem `{path}`, and a contract cannot rest on a proof; \
                         state what it needs as a proposition",
                        clause.word
                    ),
                    Some(theorem) => format!(
                        "`{}` uses `{path}`, which rests on the theorem `{theorem}`, and a \
                         contract cannot rest on a proof",
                        clause.word
                    ),
                    None if clause.of_type => format!(
                        "the invariant of a type is known before the ghost definition `{path}`; \
                         write out what it says"
                    ),
                    None => {
                        needed.insert(path.to_string());
                        continue;
                    }
                };
                input.refusals.push(Refusal {
                    owner: clause.owner.clone(),
                    file: clause.file.clone(),
                    error: ConvertError {
                        span: name.span,
                        message,
                    },
                });
            }
        }
        input.definitions = with_their_parts(&input.decls, needed);
    }

    /// The first theorem that `path` is, or is stated with.
    fn theorem_under(
        &self,
        meanings: &BTreeMap<String, Meaning>,
        path: &str,
        meaning: Meaning,
    ) -> Option<String> {
        let mut seen = BTreeSet::new();
        let mut open = vec![(path, meaning)];
        while let Some((path, meaning)) = open.pop() {
            if meaning == Meaning::Theorem {
                return Some(path.to_string());
            }
            if seen.insert(path) {
                let names = self.definitions.get(path).into_iter().flatten();
                open.extend(names.filter_map(|name| meant(meanings, name)));
            }
        }
        None
    }
}

/// Whether `node` holds a clause of a contract.
pub(super) fn has_clauses(node: &AstNode) -> bool {
    let mut found = Vec::new();
    clauses_in(node, &mut found);
    !found.is_empty()
}

fn meanings(input: &ProofInput) -> BTreeMap<String, Meaning> {
    let mut meanings = BTreeMap::new();
    for decl in &input.decls {
        let meaning = match decl.module.decls[0].kind {
            DeclKind::Thm(_) => Meaning::Theorem,
            _ => Meaning::Definition,
        };
        meanings.insert(decl.path.clone(), meaning);
    }
    for contract in &input.contracts {
        meanings.insert(format!("{}::spec", contract.routine), Meaning::Theorem);
    }
    for standard in &input.standards {
        for law in &standard.laws {
            let path = format!("{}::{}", standard.path, law.decl.name.text);
            meanings.insert(path, Meaning::Theorem);
        }
    }
    meanings
}

fn meant<'a>(meanings: &'a BTreeMap<String, Meaning>, name: &Named) -> Option<(&'a str, Meaning)> {
    let mut paths = name.paths.iter();
    let (path, meaning) = paths.find_map(|path| meanings.get_key_value(path))?;
    Some((path, *meaning))
}

/// The definitions `needed` and all that they mention.
fn with_their_parts(decls: &[ProofDecl], needed: BTreeSet<String>) -> BTreeSet<String> {
    let definitions = decls
        .iter()
        .filter(|decl| !matches!(decl.module.decls[0].kind, DeclKind::Thm(_)));
    let definitions: BTreeMap<&str, &ProofDecl> =
        definitions.map(|decl| (decl.path.as_str(), decl)).collect();
    let mut open: Vec<String> = needed.into_iter().collect();
    let mut found = BTreeSet::new();
    while let Some(path) = open.pop() {
        let Some(decl) = definitions.get(path.as_str()) else {
            continue;
        };
        if !found.insert(path) {
            continue;
        }
        for mention in crate::cache::mentioned_paths(&decl.module.decls[0]) {
            open.extend(paths_of(&decl.module.namespace, &mention));
        }
    }
    found
}

/// The declarations that a written path can mean, or a member of one.
fn paths_of(namespace: &[String], written: &str) -> Vec<String> {
    let mut paths = candidates(namespace, written);
    if let Some((parent, _)) = written.rsplit_once("::") {
        paths.extend(candidates(namespace, parent));
    }
    paths
}

/// Collects every clause in `node` with the word that introduces it.
fn clauses_in<'a>(node: &'a AstNode, out: &mut Vec<(&'static str, &'a AstNode)>) {
    if node.is_erased_declaration() {
        return;
    }
    match node {
        AstNode::FunDecl { options, .. }
        | AstNode::ProDecl { options, .. }
        | AstNode::AnonymousFun { options, .. }
        | AstNode::AnonymousPro { options, .. } => {
            out.extend(options.iter().filter_map(|option| match option {
                FunOption::Requires(clause) => Some(("req", &**clause)),
                FunOption::Ensures(clause) => Some(("ens", &**clause)),
                FunOption::Decreases(clause) => Some(("dec", &**clause)),
                _ => None,
            }));
        }
        AstNode::AsmDecl { options, .. } => {
            out.extend(options.iter().filter_map(|option| match option {
                AsmOption::Requires(clause) => Some(("req", &**clause)),
                AsmOption::Ensures(clause) => Some(("ens", &**clause)),
                _ => None,
            }));
        }
        AstNode::TypeDecl { options, .. } => {
            out.extend(options.iter().filter_map(|option| match option {
                TypeOption::Invariant(clause) => Some(("inv", &**clause)),
                _ => None,
            }));
        }
        AstNode::Loop {
            decreases,
            invariants,
            ..
        } => {
            out.extend(decreases.iter().map(|clause| ("dec", &**clause)));
            out.extend(invariants.iter().map(|clause| ("inv", clause)));
        }
        _ => {}
    }
    node.for_each_child(&mut |child| clauses_in(child, out));
}

/// Collects the names in `node` that can mean a declaration.
fn names_in(conv: &Converter<'_>, node: &AstNode, out: &mut Vec<Named>) {
    match node {
        AstNode::Identifier { syntax_id, .. } => out.extend(declared(conv, *syntax_id)),
        AstNode::FunctionCall {
            syntax_id, surface, ..
        } if *surface != CallSurface::DotIntrinsic => out.extend(declared(conv, *syntax_id)),
        AstNode::QualifiedIdentifier { path } | AstNode::QualifiedFunctionCall { path, .. } => {
            out.push(qualified(conv, path));
        }
        _ => {}
    }
    node.for_each_child(&mut |child| names_in(conv, child, out));
}

/// The declaration that the resolver found for a name.
fn declared(conv: &Converter<'_>, id: Option<SyntaxNodeId>) -> Option<Named> {
    let (name, namespace) = conv.canon.get(&id?)?.split_last()?;
    Some(Named {
        paths: vec![crate::session::qualified(namespace, name)],
        span: conv.span_of(id).unwrap_or_default(),
    })
}

fn qualified(conv: &Converter<'_>, path: &QualifiedPath) -> Named {
    let found = [path.final_syntax_id, path.syntax_id];
    let found = found.into_iter().filter_map(|id| declared(conv, id));
    let mut paths: Vec<String> = found.flat_map(|name| name.paths).collect();
    paths.extend(paths_of(&conv.namespace, &path.segments.join("::")));
    Named {
        paths,
        span: conv.span_of(path.syntax_id).unwrap_or_default(),
    }
}

pub(super) fn name_of(node: &AstNode) -> &str {
    match node {
        AstNode::FunDecl { name, .. }
        | AstNode::ProDecl { name, .. }
        | AstNode::AsmDecl { name, .. }
        | AstNode::LogDecl { name, .. }
        | AstNode::TypeDecl { name, .. }
        | AstNode::StdDecl { name, .. }
        | AstNode::VarDecl { name, .. } => name,
        _ => "",
    }
}
