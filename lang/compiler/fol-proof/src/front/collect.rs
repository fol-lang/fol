//! Collecting the proof input of a resolved workspace: every erased
//! declaration as a pre module, the `loop[dec = m]` measures of exec routines,
//! and the paths of the exec logicals, so the pass mounts them only when a
//! theorem names one.

use std::collections::{BTreeMap, BTreeSet};

use fol_parser::ast::{AstNode, FolType, ParsedSourceUnitKind, SyntaxNodeId, WhenCase};
use fol_resolver::{ResolvedProgram, ResolvedWorkspace, SymbolKind};

use super::convert::{CanonMap, ConvertError, Converter};
use super::source::SourceText;
use crate::pre::{Module, Term};

/// A `loop[dec = m]` measure of an exec routine.
#[derive(Clone, Debug)]
pub struct LoopMeasure {
    /// The routine's FOL path, as reflection names it.
    pub routine: String,
    pub loop_syntax: SyntaxNodeId,
    pub term: Term,
}

/// One erased declaration, ready for the elaborator.
#[derive(Clone, Debug)]
pub struct ProofDecl {
    pub module: Module,
    pub package: String,
    /// The declaration's full FOL path.
    pub path: String,
}

/// Everything the prover needs from the front end of one workspace.
#[derive(Clone, Debug, Default)]
pub struct ProofInput {
    pub sources: BTreeMap<String, SourceText>,
    /// Erased declarations, dependencies first and in dependency order.
    pub decls: Vec<ProofDecl>,
    pub measures: Vec<LoopMeasure>,
    /// Full paths of exec `log` declarations and `con` relations.
    pub exec_logic: BTreeSet<String>,
    /// Declarations that could not be converted, by file.
    pub errors: Vec<(String, String, ConvertError)>,
    pub entry_package: String,
    /// Standards that declare laws, and the types that claim them.
    pub standards: Vec<super::laws::LawfulStandard>,
    pub conformances: Vec<super::laws::Conformance>,
}

impl ProofInput {
    pub fn is_empty(&self) -> bool {
        self.decls.is_empty() && self.errors.is_empty() && self.conformances.is_empty()
    }

    /// The entry package's theorems, by full path.
    pub fn entry_theorems(&self) -> Vec<&ProofDecl> {
        self.decls
            .iter()
            .filter(|d| d.package == self.entry_package)
            .filter(|d| matches!(d.module.decls[0].kind, crate::pre::DeclKind::Thm(_)))
            .collect()
    }
}

fn namespace_segments(ns: &str) -> Vec<String> {
    ns.split("::")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn full_path(ns: &[String], name: &str) -> String {
    crate::session::qualified(ns, name)
}

/// The full FOL path of each global symbol a reference in `program` names.
fn canonical_names(ws: &ResolvedWorkspace, program: &ResolvedProgram) -> CanonMap {
    let mut out = CanonMap::new();
    for r in program.all_references() {
        let Some(sid) = r.resolved else { continue };
        let Some(sym) = program.symbol(sid) else {
            continue;
        };
        if !matches!(
            sym.kind,
            SymbolKind::Routine
                | SymbolKind::Type
                | SymbolKind::Theorem
                | SymbolKind::Alias
                | SymbolKind::ValueBinding
        ) {
            continue;
        }
        let (owner, sym) = match &sym.mounted_from {
            Some(prov) => {
                let Some(pkg) = ws.package(&prov.package_identity) else {
                    continue;
                };
                let Some(foreign) = pkg.program.symbol(prov.foreign_symbol) else {
                    continue;
                };
                (&pkg.program, foreign)
            }
            None => (program, sym),
        };
        let Some(unit) = owner.source_unit(sym.source_unit) else {
            continue;
        };
        if owner.scope(sym.scope).is_some_and(|s| {
            !matches!(
                s.kind,
                fol_resolver::ScopeKind::ProgramRoot { .. }
                    | fol_resolver::ScopeKind::NamespaceRoot { .. }
                    | fol_resolver::ScopeKind::SourceUnitRoot { .. }
            )
        }) {
            continue;
        }
        let mut path = namespace_segments(&unit.namespace);
        path.push(sym.name.clone());
        for id in [r.syntax_id, r.anchor_syntax_id].into_iter().flatten() {
            out.insert(id, path.clone());
        }
    }
    out
}

/// Collects the proof input of `ws`; source files are read from disk.
pub fn collect(ws: &ResolvedWorkspace) -> ProofInput {
    collect_with_reader(ws, |path| std::fs::read_to_string(path))
}

/// Collects the proof input of `ws` using `read_file` to load source text.
pub fn collect_with_reader(
    ws: &ResolvedWorkspace,
    read_file: impl Fn(&str) -> std::io::Result<String>,
) -> ProofInput {
    let mut input = ProofInput {
        entry_package: ws.entry_identity().display_name.clone(),
        ..ProofInput::default()
    };
    let mut packages: Vec<_> = ws.packages().collect();
    packages.sort_by_key(|p| p.identity == *ws.entry_identity());
    let lawful = super::laws::lawful_names(ws);
    for pkg in packages {
        let program = &pkg.program;
        let syntax = program.syntax();
        let mut canon: Option<CanonMap> = None;
        let mut decls = Vec::new();
        for unit in &syntax.source_units {
            if unit.kind != ParsedSourceUnitKind::Ordinary {
                continue;
            }
            let wants = unit.items.iter().any(|i| {
                i.node.is_erased_declaration()
                    || node_has_measure(&i.node)
                    || is_exec_logic(&i.node)
                    || super::laws::wants(&i.node, &lawful)
            });
            if !wants {
                continue;
            }
            let canon = canon.get_or_insert_with(|| canonical_names(ws, program));
            let text = match read_file(&unit.path) {
                Ok(t) => t,
                Err(e) => {
                    input.errors.push((
                        pkg.identity.display_name.clone(),
                        unit.path.clone(),
                        ConvertError {
                            span: crate::pre::Span::default(),
                            message: format!(
                                "cannot read `{}` to check its proofs: {e}",
                                unit.path
                            ),
                        },
                    ));
                    continue;
                }
            };
            let src = SourceText::new(&unit.path, text);
            let ns = namespace_segments(&unit.namespace);
            let mut conv = Converter::new(&src, &syntax.syntax_index, canon);
            conv.namespace = ns.clone();
            for item in &unit.items {
                let node = strip_comments(&item.node);
                if node.is_erased_declaration() {
                    if let Some(d) = conv.decl(node) {
                        let owner = super::laws::owner_namespace(&conv, node, &ns);
                        let path = full_path(&owner, &d.name().text);
                        decls.push(ProofDecl {
                            module: Module {
                                namespace: owner,
                                file: unit.path.clone(),
                                decls: vec![d],
                            },
                            package: pkg.identity.display_name.clone(),
                            path,
                        });
                    }
                    continue;
                }
                super::laws::collect_item(
                    &mut conv,
                    &mut input,
                    &pkg.identity.display_name,
                    &unit.path,
                    node,
                    &lawful,
                );
                match node {
                    AstNode::FunDecl { name, body, .. } => {
                        let owner = super::laws::owner_namespace(&conv, node, &ns);
                        let routine = full_path(&owner, name);
                        let mut loops = Vec::new();
                        loop_measures(body, &mut loops);
                        for (id, m) in loops {
                            match conv.term(m, conv.span_of(Some(id)).unwrap_or_default()) {
                                Ok(term) => input.measures.push(LoopMeasure {
                                    routine: routine.clone(),
                                    loop_syntax: id,
                                    term,
                                }),
                                Err(e) => conv.errors.push(e),
                            }
                        }
                    }
                    AstNode::LogDecl { name, .. } => {
                        input.exec_logic.insert(full_path(&ns, name));
                    }
                    AstNode::VarDecl {
                        name,
                        type_hint: Some(FolType::Relation { .. }),
                        ..
                    } => {
                        input.exec_logic.insert(full_path(&ns, name));
                    }
                    _ => {}
                }
            }
            for e in conv.errors.drain(..) {
                input
                    .errors
                    .push((pkg.identity.display_name.clone(), unit.path.clone(), e));
            }
            input.sources.insert(unit.path.clone(), src);
        }
        input.decls.extend(order_by_dependency(decls));
    }
    input
}

fn strip_comments(node: &AstNode) -> &AstNode {
    match node {
        AstNode::Commented { node, .. } => strip_comments(node),
        other => other,
    }
}

fn is_exec_logic(node: &AstNode) -> bool {
    matches!(
        strip_comments(node),
        AstNode::LogDecl { .. }
            | AstNode::VarDecl {
                type_hint: Some(FolType::Relation { .. }),
                ..
            }
    )
}

fn node_has_measure(node: &AstNode) -> bool {
    match strip_comments(node) {
        AstNode::FunDecl { body, .. } => body.iter().any(node_contains_loop_measure),
        _ => false,
    }
}

fn node_contains_loop_measure(node: &AstNode) -> bool {
    match node {
        AstNode::Loop {
            syntax_id: Some(_),
            decreases: Some(_),
            ..
        } => true,
        AstNode::Loop { body, .. } => body.iter().any(node_contains_loop_measure),
        AstNode::FunDecl { .. }
        | AstNode::ProDecl { .. }
        | AstNode::LogDecl { .. }
        | AstNode::AnonymousFun { .. }
        | AstNode::AnonymousPro { .. } => false,
        other => {
            let mut found = false;
            other.for_each_child(&mut |child| {
                if !found && node_contains_loop_measure(child) {
                    found = true;
                }
            });
            found
        }
    }
}

/// Every `loop[dec = m]` in `body`, outer loops first.
pub fn loop_measures<'a>(body: &'a [AstNode], out: &mut Vec<(SyntaxNodeId, &'a AstNode)>) {
    for node in body {
        walk_loops(node, out);
    }
}

fn walk_loops<'a>(node: &'a AstNode, out: &mut Vec<(SyntaxNodeId, &'a AstNode)>) {
    match node {
        AstNode::Loop {
            syntax_id,
            body,
            decreases,
            ..
        } => {
            if let (Some(id), Some(m)) = (syntax_id, decreases) {
                out.push((*id, m.as_ref()));
            }
            loop_measures(body, out);
        }
        AstNode::When { cases, default, .. } => {
            for c in cases {
                let body = match c {
                    WhenCase::Case { body, .. }
                    | WhenCase::Is { body, .. }
                    | WhenCase::In { body, .. }
                    | WhenCase::Has { body, .. }
                    | WhenCase::Of { body, .. }
                    | WhenCase::On { body, .. } => body,
                };
                loop_measures(body, out);
            }
            if let Some(d) = default {
                loop_measures(d, out);
            }
        }
        AstNode::FunDecl { .. } | AstNode::ProDecl { .. } | AstNode::LogDecl { .. } => {}
        AstNode::AnonymousFun { .. } | AstNode::AnonymousPro { .. } => {}
        other => {
            other.for_each_child(&mut |child| walk_loops(child, out));
        }
    }
}

/// Orders declarations so each comes after the ones it mentions, keeping
/// source order otherwise.
fn order_by_dependency(decls: Vec<ProofDecl>) -> Vec<ProofDecl> {
    let names: BTreeMap<String, usize> = decls
        .iter()
        .enumerate()
        .map(|(i, d)| (d.path.clone(), i))
        .collect();
    let deps: Vec<BTreeSet<usize>> = decls
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let ns = &d.module.namespace;
            let mut out = BTreeSet::new();
            for p in crate::cache::mentioned_paths(&d.module.decls[0]) {
                let segs: Vec<&str> = p.split("::").collect();
                for k in 1..=segs.len() {
                    let prefix = segs[..k].join("::");
                    for cand in [full_path(ns, &prefix), prefix.clone()] {
                        if let Some(&j) = names.get(&cand) {
                            if j != i {
                                out.insert(j);
                            }
                        }
                    }
                }
            }
            out
        })
        .collect();
    let mut done = vec![false; decls.len()];
    let mut order = Vec::new();
    fn visit(
        i: usize,
        deps: &[BTreeSet<usize>],
        done: &mut [bool],
        onstack: &mut BTreeSet<usize>,
        order: &mut Vec<usize>,
    ) {
        if done[i] || !onstack.insert(i) {
            return;
        }
        for &j in &deps[i] {
            visit(j, deps, done, onstack, order);
        }
        onstack.remove(&i);
        if !done[i] {
            done[i] = true;
            order.push(i);
        }
    }
    let mut onstack = BTreeSet::new();
    for i in 0..decls.len() {
        visit(i, &deps, &mut done, &mut onstack, &mut order);
    }
    let mut slots: Vec<Option<ProofDecl>> = decls.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}
