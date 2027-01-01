//! Collecting the proof input of a resolved workspace: every erased
//! declaration as a pre module, the `loop[dec = m]` measures of exec routines,
//! and the paths of the exec logicals, so the pass mounts them only when a
//! theorem names one.

use std::collections::{BTreeMap, BTreeSet};

use fol_parser::ast::{
    AsmOption, AstNode, FolType, FunOption, ParsedSourceUnitKind, SyntaxNodeId, TypeOption,
    WhenCase,
};
use fol_resolver::{
    PackageSourceKind, ResolvedPackage, ResolvedProgram, ResolvedWorkspace, SymbolKind,
};

use super::convert::{CanonMap, ConvertError, Converter};
use super::source::SourceText;
use crate::pre::{Module, Span, Term};

/// A `loop[dec = m]` measure of an exec routine.
#[derive(Clone, Debug)]
pub struct LoopMeasure {
    /// The routine's FOL path, as reflection names it.
    pub routine: String,
    pub loop_syntax: SyntaxNodeId,
    pub term: Term,
}

/// A `loop[inv = P]` invariant of an exec routine.
#[derive(Clone, Debug)]
pub struct LoopInvariant {
    pub package: String,
    pub file: String,
    pub namespace: Vec<String>,
    pub routine: String,
    pub loop_syntax: SyntaxNodeId,
    pub span: Span,
    pub term: Term,
}

/// A `fun[req = P, ens = Q]` contract on an exec routine.
#[derive(Clone, Debug)]
pub struct FunContract {
    pub package: String,
    pub file: String,
    pub namespace: Vec<String>,
    pub routine: String,
    pub span: Span,
    pub requires: Vec<Term>,
    pub ensures: Vec<Term>,
    /// Whether only calls ask for it, which take it as it is stated.
    pub is_taken: bool,
}

/// An explicit trusted contract attached to an `asm` routine via `req` / `ens`.
#[derive(Clone, Debug)]
pub struct TrustedAsmContract {
    pub package: String,
    pub file: String,
    pub routine: String,
    pub span: Span,
    pub requires: Vec<Term>,
    pub ensures: Vec<Term>,
}

/// The declaration of an `asm` routine, with or without a contract.
#[derive(Clone, Debug)]
pub struct AsmRoutine {
    pub file: String,
    pub routine: String,
    pub span: Span,
}

/// A `typ[inv = P]` invariant on an exec type.
#[derive(Clone, Debug)]
pub struct TypeInvariant {
    pub package: String,
    pub file: String,
    pub namespace: Vec<String>,
    pub ty: String,
    pub span: Span,
    pub invariants: Vec<Term>,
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
    pub fn_measures: BTreeMap<String, Term>,
    pub loop_invariants: Vec<LoopInvariant>,
    pub contracts: Vec<FunContract>,
    pub trusted_asm_contracts: Vec<TrustedAsmContract>,
    pub asm_routines: Vec<AsmRoutine>,
    pub type_invariants: Vec<TypeInvariant>,
    /// Full paths of exec `log` declarations and `con` relations.
    pub exec_logic: BTreeSet<String>,
    /// Declarations that could not be converted, by file.
    pub errors: Vec<(String, String, ConvertError)>,
    /// Clauses of contracts that rest on a proof.
    pub refusals: Vec<super::Refusal>,
    /// The ghost definitions that contracts are stated with, by full path.
    pub definitions: BTreeSet<String>,
    pub entry_package: String,
    /// Standards that declare laws, and the types that claim them.
    pub standards: Vec<super::laws::LawfulStandard>,
    pub conformances: Vec<super::laws::Conformance>,
}

impl ProofInput {
    pub fn is_empty(&self) -> bool {
        self.decls.is_empty()
            && self.errors.is_empty()
            && self.refusals.is_empty()
            && self.conformances.is_empty()
            && self.contracts.is_empty()
            && self.trusted_asm_contracts.is_empty()
            && self.type_invariants.is_empty()
            && self.loop_invariants.is_empty()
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
                (&*pkg.program, foreign)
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
    let std = imported_std(ws);
    let std_name = std.map(|std| name_of_std(ws, std));
    let mut packages: Vec<_> = ws.packages().collect();
    packages.sort_by_key(|p| p.identity == *ws.entry_identity());
    let lawful = super::laws::lawful_names(ws);
    let entry_has_proofs = ws.package(ws.entry_identity()).is_some_and(|entry| {
        entry.program.syntax().source_units.iter().any(|u| {
            u.kind == ParsedSourceUnitKind::Ordinary
                && u.items.iter().any(|i| {
                    i.node.is_erased_declaration()
                        || node_has_contract_or_inv(&i.node)
                        || super::laws::wants(&i.node, &lawful)
                })
        })
    });
    let mut statements = super::isolation::Statements::default();
    let mut called_of_std = BTreeSet::new();
    for pkg in packages {
        let is_imported_std = std.is_some_and(|std| std.identity == pkg.identity);
        if is_imported_std {
            called_of_std = contracts_called(ws, pkg);
        }
        if is_imported_std && !entry_has_proofs && called_of_std.is_empty() {
            continue;
        }
        let package = match &std_name {
            Some(name) if is_imported_std => name,
            _ => &pkg.identity.display_name,
        };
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
                    || node_has_contract_or_inv(&i.node)
                    || is_exec_logic(&i.node)
                    || super::laws::wants(&i.node, &lawful)
                    || super::isolation::has_clauses(&i.node)
            });
            if !wants {
                continue;
            }
            let canon = canon.get_or_insert_with(|| canonical_names(ws, program));
            let text = match read_file(&unit.path) {
                Ok(t) => t,
                Err(e) => {
                    input.errors.push((
                        package.clone(),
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
                        if !matches!(d.kind, crate::pre::DeclKind::Thm(_)) {
                            statements.add_definition(&conv, node, &path);
                        }
                        decls.push(ProofDecl {
                            module: Module {
                                namespace: owner,
                                file: unit.path.clone(),
                                decls: vec![d],
                            },
                            package: package.clone(),
                            path,
                        });
                    }
                    continue;
                }
                statements.add_clauses(&conv, node, package, &unit.path);
                super::laws::collect_item(
                    &mut conv, &mut input, package, &unit.path, node, &lawful,
                );
                match node {
                    AstNode::AsmDecl {
                        syntax_id,
                        options,
                        name,
                        ..
                    } => {
                        let owner = super::laws::owner_namespace(&conv, node, &ns);
                        let routine = full_path(&owner, name);
                        let span = conv.span_of(*syntax_id).unwrap_or_default();
                        input.asm_routines.push(AsmRoutine {
                            file: unit.path.clone(),
                            routine: routine.clone(),
                            span,
                        });
                        let mut requires = Vec::new();
                        let mut ensures = Vec::new();
                        for opt in options {
                            match opt {
                                AsmOption::Requires(r) => match conv.term(r, span) {
                                    Ok(term) => requires.push(term),
                                    Err(e) => conv.errors.push(e),
                                },
                                AsmOption::Ensures(e_node) => match conv.term(e_node, span) {
                                    Ok(term) => ensures.push(term),
                                    Err(e) => conv.errors.push(e),
                                },
                                _ => {}
                            }
                        }
                        if !requires.is_empty() || !ensures.is_empty() {
                            input.trusted_asm_contracts.push(TrustedAsmContract {
                                package: package.clone(),
                                file: unit.path.clone(),
                                routine,
                                span,
                                requires,
                                ensures,
                            });
                        }
                    }
                    AstNode::FunDecl {
                        syntax_id,
                        options,
                        name,
                        body,
                        ..
                    }
                    | AstNode::ProDecl {
                        syntax_id,
                        options,
                        name,
                        body,
                        ..
                    } => {
                        let owner = super::laws::owner_namespace(&conv, node, &ns);
                        let routine = full_path(&owner, name);
                        let span = conv.span_of(*syntax_id).unwrap_or_default();
                        let mut requires = Vec::new();
                        let mut ensures = Vec::new();
                        for opt in options {
                            match opt {
                                FunOption::Decreases(m) => match conv.term(m, span) {
                                    Ok(term) => {
                                        input.fn_measures.insert(routine.clone(), term);
                                    }
                                    Err(e) => conv.errors.push(e),
                                },
                                FunOption::Requires(r) => match conv.term(r, span) {
                                    Ok(term) => requires.push(term),
                                    Err(e) => conv.errors.push(e),
                                },
                                FunOption::Ensures(e_node) => match conv.term(e_node, span) {
                                    Ok(term) => ensures.push(term),
                                    Err(e) => conv.errors.push(e),
                                },
                                _ => {}
                            }
                        }
                        if !requires.is_empty() || !ensures.is_empty() {
                            input.contracts.push(FunContract {
                                is_taken: false,
                                package: package.clone(),
                                file: unit.path.clone(),
                                namespace: owner.clone(),
                                routine: routine.clone(),
                                span,
                                requires,
                                ensures,
                            });
                        }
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
                        let mut linvs = Vec::new();
                        loop_invariants(body, &mut linvs);
                        for (id, inv_node) in linvs {
                            let lspan = conv.span_of(Some(id)).unwrap_or_default();
                            match conv.term(inv_node, lspan) {
                                Ok(term) => input.loop_invariants.push(LoopInvariant {
                                    package: package.clone(),
                                    file: unit.path.clone(),
                                    namespace: owner.clone(),
                                    routine: routine.clone(),
                                    loop_syntax: id,
                                    span: lspan,
                                    term,
                                }),
                                Err(e) => conv.errors.push(e),
                            }
                        }
                    }
                    AstNode::TypeDecl {
                        syntax_id,
                        options,
                        name,
                        ..
                    } => {
                        let span = conv.span_of(*syntax_id).unwrap_or_default();
                        let mut invs = Vec::new();
                        for opt in options {
                            if let TypeOption::Invariant(expr) = opt {
                                match conv.term(expr, span) {
                                    Ok(term) => invs.push(term),
                                    Err(e) => conv.errors.push(e),
                                }
                            }
                        }
                        if !invs.is_empty() {
                            input.type_invariants.push(TypeInvariant {
                                package: package.clone(),
                                file: unit.path.clone(),
                                namespace: ns.clone(),
                                ty: full_path(&ns, name),
                                span,
                                invariants: invs,
                            });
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
                input.errors.push((package.clone(), unit.path.clone(), e));
            }
            input.sources.insert(unit.path.clone(), src);
        }
        input.decls.extend(order_by_dependency(decls));
    }
    statements.judge(&mut input);
    if let Some(std) = &std_name {
        let named = statements.named_outside(std);
        prune_unreachable_std(&mut input, std, named, &called_of_std);
    }
    input
}

fn node_has_contract_or_inv(node: &AstNode) -> bool {
    match strip_comments(node) {
        AstNode::FunDecl { options, body, .. } | AstNode::ProDecl { options, body, .. } => {
            options
                .iter()
                .any(|o| matches!(o, FunOption::Requires(_) | FunOption::Ensures(_)))
                || body.iter().any(node_contains_loop_inv)
        }
        AstNode::AsmDecl { options, .. } => options
            .iter()
            .any(|o| matches!(o, AsmOption::Requires(_) | AsmOption::Ensures(_))),
        AstNode::TypeDecl { options, .. } => options
            .iter()
            .any(|o| matches!(o, TypeOption::Invariant(_))),
        _ => false,
    }
}

fn node_contains_loop_inv(node: &AstNode) -> bool {
    match strip_comments(node) {
        AstNode::Loop {
            invariants, body, ..
        } => !invariants.is_empty() || body.iter().any(node_contains_loop_inv),
        AstNode::FunDecl { .. }
        | AstNode::ProDecl { .. }
        | AstNode::LogDecl { .. }
        | AstNode::AnonymousFun { .. }
        | AstNode::AnonymousPro { .. } => false,
        other => {
            let mut found = false;
            other.for_each_child(&mut |child| {
                if !found && node_contains_loop_inv(child) {
                    found = true;
                }
            });
            found
        }
    }
}

/// The built-in standard library, where the program imports it.
fn imported_std(ws: &ResolvedWorkspace) -> Option<&ResolvedPackage> {
    let mut packages = ws.packages();
    packages.find(|pkg| {
        pkg.identity.source_kind == PackageSourceKind::Standard
            && pkg.identity != *ws.entry_identity()
    })
}

/// How its proofs name the standard library: by its own name, unless another
/// package has that too.
fn name_of_std(ws: &ResolvedWorkspace, std: &ResolvedPackage) -> String {
    let name = &std.identity.display_name;
    let mut others = ws.packages().filter(|pkg| pkg.identity != std.identity);
    match others.any(|pkg| pkg.identity.display_name == *name) {
        true => format!("{name} (built in)"),
        false => name.clone(),
    }
}

/// The routines of `std` with a contract that the entry package names.
fn contracts_called(ws: &ResolvedWorkspace, std: &ResolvedPackage) -> BTreeSet<String> {
    let Some(entry) = ws.package(ws.entry_identity()) else {
        return BTreeSet::new();
    };
    let references = entry.program.all_references();
    let symbols = references.filter_map(|one| entry.program.symbol(one.resolved?));
    let origins = symbols.filter_map(|symbol| symbol.mounted_from.as_ref());
    let foreign = origins.filter(|origin| origin.package_identity == std.identity);
    let foreign: BTreeSet<_> = foreign.map(|origin| origin.foreign_symbol).collect();
    let syntax = std.program.syntax();
    let in_use = foreign.into_iter().filter_map(|id| {
        let symbol = std.program.symbol(id)?;
        let unit = std.program.source_unit(symbol.source_unit)?;
        let mut files = syntax.source_units.iter();
        let items = &files.find(|file| file.path == unit.path)?.items;
        let mut nodes = items.iter().map(|item| strip_comments(&item.node));
        let node = nodes.find(|node| super::isolation::name_of(node) == symbol.name)?;
        let namespace = namespace_segments(&unit.namespace);
        has_contract(node).then(|| full_path(&namespace, &symbol.name))
    });
    in_use.collect()
}

fn has_contract(node: &AstNode) -> bool {
    let (AstNode::FunDecl { options, .. } | AstNode::ProDecl { options, .. }) = node else {
        return false;
    };
    let mut options = options.iter();
    options.any(|option| matches!(option, FunOption::Requires(_) | FunOption::Ensures(_)))
}

/// Drops imported `std` theorems/contracts that are not transitively referenced
/// by `seeds` or any non-`std` proof, contract, invariant, or conformance in
/// `input`.
fn prune_unreachable_std(
    input: &mut ProofInput,
    std: &str,
    mut seeds: BTreeSet<String>,
    called: &BTreeSet<String>,
) {
    let add_with_ns = |ns: &[String], raw: &str, out: &mut BTreeSet<String>| {
        let mut insert_chain = |path: &str| {
            out.insert(path.to_string());
            if let Some((parent, _)) = path.rsplit_once("::") {
                out.insert(parent.to_string());
            }
        };
        insert_chain(raw);
        for len in (1..=ns.len()).rev() {
            let full = full_path(&ns[..len], raw);
            insert_chain(&full);
        }
    };
    for d in &input.decls {
        if d.package != std {
            for m in crate::cache::mentioned_paths(&d.module.decls[0]) {
                add_with_ns(&d.module.namespace, &m, &mut seeds);
            }
        }
    }
    for c in &input.contracts {
        if c.package != std {
            let mut tmp = Vec::new();
            for t in c.requires.iter().chain(c.ensures.iter()) {
                crate::cache::collect_paths(t, &mut tmp);
            }
            for m in tmp {
                add_with_ns(&c.namespace, &m, &mut seeds);
            }
        }
    }
    for li in &input.loop_invariants {
        if li.package != std {
            let mut tmp = Vec::new();
            crate::cache::collect_paths(&li.term, &mut tmp);
            for m in tmp {
                add_with_ns(&li.namespace, &m, &mut seeds);
            }
        }
    }
    for ti in &input.type_invariants {
        if ti.package != std {
            let mut tmp = Vec::new();
            for t in &ti.invariants {
                crate::cache::collect_paths(t, &mut tmp);
            }
            for m in tmp {
                add_with_ns(&ti.namespace, &m, &mut seeds);
            }
        }
    }
    for conf in &input.conformances {
        if conf.package != std {
            seeds.insert(conf.standard.segments.join("::"));
        }
    }
    for c in &input.contracts {
        if c.package == std && called.contains(&c.routine) {
            let mut tmp = Vec::new();
            for t in c.requires.iter().chain(c.ensures.iter()) {
                crate::cache::collect_paths(t, &mut tmp);
            }
            for m in tmp {
                add_with_ns(&c.namespace, &m, &mut seeds);
            }
        }
    }
    let has_non_std_surface = !called.is_empty()
        || input.decls.iter().any(|d| d.package != std)
        || input.contracts.iter().any(|c| c.package != std)
        || input.loop_invariants.iter().any(|li| li.package != std)
        || input.type_invariants.iter().any(|ti| ti.package != std)
        || input.conformances.iter().any(|conf| conf.package != std);
    if seeds.is_empty() && called.is_empty() {
        input.decls.retain(|d| d.package != std);
        input.contracts.retain(|c| c.package != std);
        input.loop_invariants.retain(|li| li.package != std);
        if !has_non_std_surface {
            input.type_invariants.retain(|ti| ti.package != std);
        }
        return;
    }
    let mut reachable = seeds;
    let mut changed = true;
    let insert_with_ns = |ns: &[String], raw: &str, out: &mut BTreeSet<String>| -> bool {
        let mut any = false;
        let mut insert_chain = |path: &str| {
            if out.insert(path.to_string()) {
                any = true;
            }
            if let Some((parent, _)) = path.rsplit_once("::") {
                if out.insert(parent.to_string()) {
                    any = true;
                }
            }
        };
        insert_chain(raw);
        for len in (1..=ns.len()).rev() {
            let full = full_path(&ns[..len], raw);
            insert_chain(&full);
        }
        any
    };
    while changed {
        changed = false;
        for d in &input.decls {
            if d.package == std && !reachable.contains(&d.path) {
                if let Some(stem) = d.path.strip_suffix("::inv") {
                    if let Some((routine, tail)) = stem.rsplit_once("::") {
                        if crate::names::is_loop_segment(tail) && reachable.contains(routine) {
                            reachable.insert(d.path.clone());
                            changed = true;
                        }
                    }
                }
            }
            if d.package == std && reachable.contains(&d.path) {
                for m in crate::cache::mentioned_paths(&d.module.decls[0]) {
                    if insert_with_ns(&d.module.namespace, &m, &mut reachable) {
                        changed = true;
                    }
                }
            }
        }
        for c in &input.contracts {
            let spec_path = format!("{}::spec", c.routine);
            if c.package == std
                && (reachable.contains(&c.routine) || reachable.contains(&spec_path))
            {
                if reachable.insert(c.routine.clone()) {
                    changed = true;
                }
                if reachable.insert(spec_path) {
                    changed = true;
                }
                let mut tmp = Vec::new();
                for t in c.requires.iter().chain(c.ensures.iter()) {
                    crate::cache::collect_paths(t, &mut tmp);
                }
                for m in tmp {
                    if insert_with_ns(&c.namespace, &m, &mut reachable) {
                        changed = true;
                    }
                }
            }
        }
        for li in &input.loop_invariants {
            if li.package == std && reachable.contains(&li.routine) {
                let mut tmp = Vec::new();
                crate::cache::collect_paths(&li.term, &mut tmp);
                for m in tmp {
                    if insert_with_ns(&li.namespace, &m, &mut reachable) {
                        changed = true;
                    }
                }
            }
        }
        for ti in &input.type_invariants {
            if ti.package == std
                && (reachable.contains(&ti.ty) || reachable.contains(&format!("{}::inv", ti.ty)))
            {
                if reachable.insert(ti.ty.clone()) {
                    changed = true;
                }
                let mut tmp = Vec::new();
                for t in &ti.invariants {
                    crate::cache::collect_paths(t, &mut tmp);
                }
                for m in tmp {
                    if insert_with_ns(&ti.namespace, &m, &mut reachable) {
                        changed = true;
                    }
                }
            }
        }
    }
    input
        .decls
        .retain(|d| d.package != std || reachable.contains(&d.path));
    input.contracts.retain_mut(|c| {
        let is_used = c.package != std
            || reachable.contains(&c.routine)
            || reachable.contains(&format!("{}::spec", c.routine));
        c.is_taken = !is_used && called.contains(&c.routine);
        is_used || c.is_taken
    });
    input
        .loop_invariants
        .retain(|li| li.package != std || reachable.contains(&li.routine));
    if !has_non_std_surface {
        input
            .type_invariants
            .retain(|ti| ti.package != std || reachable.contains(&ti.ty));
    }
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
        AstNode::FunDecl { options, body, .. } | AstNode::ProDecl { options, body, .. } => {
            options.iter().any(|o| {
                matches!(
                    o,
                    FunOption::Decreases(_) | FunOption::Requires(_) | FunOption::Ensures(_)
                )
            }) || body.iter().any(node_contains_loop_measure)
        }
        AstNode::AsmDecl { options, .. } => options
            .iter()
            .any(|o| matches!(o, AsmOption::Requires(_) | AsmOption::Ensures(_))),
        AstNode::TypeDecl { options, .. } => options
            .iter()
            .any(|o| matches!(o, TypeOption::Invariant(_))),
        _ => false,
    }
}

fn node_contains_loop_measure(node: &AstNode) -> bool {
    match node {
        AstNode::Loop {
            syntax_id: Some(_),
            decreases,
            invariants,
            ..
        } if decreases.is_some() || !invariants.is_empty() => true,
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

/// Every `loop[inv = P]` in `body`, outer loops first.
pub fn loop_invariants<'a>(body: &'a [AstNode], out: &mut Vec<(SyntaxNodeId, &'a AstNode)>) {
    for node in body {
        walk_loop_invs(node, out);
    }
}

fn walk_loop_invs<'a>(node: &'a AstNode, out: &mut Vec<(SyntaxNodeId, &'a AstNode)>) {
    match node {
        AstNode::Loop {
            syntax_id,
            body,
            invariants,
            ..
        } => {
            if let Some(id) = syntax_id {
                for inv in invariants {
                    out.push((*id, inv));
                }
            }
            loop_invariants(body, out);
        }
        AstNode::FunDecl { .. }
        | AstNode::ProDecl { .. }
        | AstNode::LogDecl { .. }
        | AstNode::AnonymousFun { .. }
        | AstNode::AnonymousPro { .. } => {}
        other => other.for_each_child(&mut |child| walk_loop_invs(child, out)),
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

#[cfg(test)]
mod tests {
    use super::*;
    use fol_parser::ast::{Literal, LoopCondition, SelectArm, VarOption};

    fn dummy_loop_with_inv() -> AstNode {
        AstNode::Loop {
            syntax_id: Some(SyntaxNodeId(1)),
            condition: Box::new(LoopCondition::Condition(Box::new(AstNode::Literal(
                Literal::Boolean(true),
            )))),
            decreases: None,
            invariants: vec![AstNode::Literal(Literal::Boolean(true))],
            body: Vec::new(),
        }
    }

    #[test]
    fn pro_decl_contracts_and_nested_loop_invs_are_detected() {
        let pro_with_req = AstNode::ProDecl {
            syntax_id: Some(SyntaxNodeId(2)),
            options: vec![FunOption::Requires(Box::new(AstNode::Literal(
                Literal::Boolean(true),
            )))],
            generics: Vec::new(),
            name: "p".to_string(),
            receiver_type: None,
            captures: Vec::new(),
            params: Vec::new(),
            return_type: None,
            error_type: None,
            body: Vec::new(),
            inquiries: Vec::new(),
        };
        assert!(node_has_contract_or_inv(&pro_with_req));
        assert!(node_has_measure(&pro_with_req));

        let lp = dummy_loop_with_inv();
        let containers = vec![
            AstNode::Select {
                syntax_id: None,
                arms: vec![SelectArm {
                    channel: AstNode::Literal(Literal::Integer(0)),
                    binding: "v".to_string(),
                    binding_syntax_id: None,
                    body: vec![lp.clone()],
                }],
                default: None,
            },
            AstNode::Dfr {
                syntax_id: None,
                captures: Vec::new(),
                body: vec![lp.clone()],
            },
            AstNode::Edf {
                syntax_id: None,
                captures: Vec::new(),
                body: vec![lp.clone()],
            },
            AstNode::PipeOrHandler {
                syntax_id: None,
                binding: "e".to_string(),
                binding_syntax_id: None,
                body: vec![lp.clone()],
            },
            AstNode::VarDecl {
                syntax_id: None,
                options: vec![VarOption::Mutable],
                name: "x".to_string(),
                type_hint: None,
                value: Some(Box::new(lp.clone())),
            },
            AstNode::Spawn {
                detached: false,
                task: Box::new(lp),
            },
        ];
        for container in &containers {
            assert!(
                node_contains_loop_inv(container),
                "expected loop[inv] to be found inside {container:?}"
            );
            let pro_with_body = AstNode::ProDecl {
                syntax_id: Some(SyntaxNodeId(3)),
                options: Vec::new(),
                generics: Vec::new(),
                name: "q".to_string(),
                receiver_type: None,
                captures: Vec::new(),
                params: Vec::new(),
                return_type: None,
                error_type: None,
                body: vec![container.clone()],
                inquiries: Vec::new(),
            };
            assert!(node_has_contract_or_inv(&pro_with_body));
            assert!(node_has_measure(&pro_with_body));
        }
    }
}
