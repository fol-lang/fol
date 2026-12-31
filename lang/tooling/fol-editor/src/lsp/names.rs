//! What every name in a package stands for: definition, references, and
//! rename all ask the same index, so they agree on what they touch.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use fol_parser::ast::{AstNode, SyntaxNodeId, SyntaxOrigin};
use fol_resolver::{ReferenceKind, ResolvedProgram, SymbolId, SymbolKind};
use fol_types::canonical_identifier_key as key_of;

use super::analysis::SyntaxSpanIndex;
use super::semantic::SemanticSnapshot;
use crate::{EditorDocumentUri, LspLocation, LspPosition, LspRange};

/// The start of a name: its file as it was analyzed, and the 0-based line and
/// character.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Site {
    pub(super) file: String,
    pub(super) line: u32,
    pub(super) column: u32,
}

impl Site {
    fn of(origin: &SyntaxOrigin) -> Option<Self> {
        Some(Self {
            file: origin.file.as_deref()?.to_string(),
            line: origin.line.checked_sub(1)? as u32,
            column: origin.column.checked_sub(1)? as u32,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Meaning {
    Symbol(SymbolId),
    /// A parameter that is named at a call, by its declaration.
    Parameter(Site),
    /// A field or a variant of the type `owner`, by its canonical name.
    Member {
        owner: SymbolId,
        name: String,
    },
    /// A folder of the package or of an import, `sub` in `sub::make`.
    Namespace(String),
}

/// The names of the packages' own files, by where they start.
#[derive(Debug, Default)]
pub(super) struct NameIndex {
    entries: BTreeMap<Site, Meaning>,
    texts: BTreeMap<String, SourceFile>,
    /// Where the fields and variants of a type are declared.
    members: BTreeMap<(SymbolId, String), Site>,
    parameters: HashMap<Site, Vec<(String, Site)>>,
}

#[derive(Debug)]
struct SourceFile {
    text: Arc<str>,
    masked: String,
    starts: Vec<usize>,
}

impl SourceFile {
    fn new(text: Arc<str>) -> Self {
        let masked = crate::source_scan::mask_non_code(&text);
        let breaks = text.match_indices('\n').map(|(at, _)| at + 1);
        let starts = std::iter::once(0).chain(breaks).collect();
        Self {
            text,
            masked,
            starts,
        }
    }

    fn offset(&self, line: u32, column: u32) -> Option<usize> {
        let start = *self.starts.get(line as usize)?;
        let rest = &self.text[start..];
        let mut chars = rest.char_indices().map(|(at, _)| at);
        Some(start + chars.nth(column as usize).unwrap_or(rest.len()))
    }

    fn position(&self, offset: usize) -> (u32, u32) {
        let line = self.starts.partition_point(|&start| start <= offset) - 1;
        let column = self.text[self.starts[line]..offset].chars().count();
        (line as u32, column as u32)
    }
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The names in `masked`, as byte ranges.
fn words(masked: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + masked[at..].find(is_name_char)?;
        let rest = &masked[start..];
        let end = start + rest.find(|c| !is_name_char(c)).unwrap_or(rest.len());
        at = end;
        Some((start, end))
    })
    .filter(|&(start, _)| !masked[start..].starts_with(|c: char| c.is_ascii_digit()))
}

/// The meaning of a name in terms that hold in every package of a workspace:
/// where the symbols, or the owner of the member, are declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    /// Declaration sites, with the files of the user's workspace.
    declared: BTreeSet<Site>,
    member: Option<String>,
    /// The canonical name.
    pub(super) name: String,
    /// Whether no other package can name it.
    pub(super) is_local: bool,
}

impl Target {
    /// The source files that declare the target.
    pub(super) fn files(&self) -> impl Iterator<Item = &str> {
        self.declared.iter().map(|site| site.file.as_str())
    }
}

struct Builder<'a> {
    snapshot: &'a SemanticSnapshot,
    program: &'a ResolvedProgram,
    typed: Option<&'a fol_typecheck::TypedProgram>,
    index: NameIndex,
    declarations: HashMap<Site, SymbolId>,
    targets: HashMap<SyntaxNodeId, SymbolId>,
}

impl Builder<'_> {
    fn add(&mut self, site: Option<Site>, meaning: Meaning) {
        if let Some(site) = site {
            self.index.entries.entry(site).or_insert(meaning);
        }
    }

    fn symbols(&mut self) {
        for symbol in self.program.all_symbols() {
            let Some(origin) = symbol.origin.as_ref() else {
                continue;
            };
            let Some(site) = Site::of(origin) else {
                continue;
            };
            self.declarations.entry(site.clone()).or_insert(symbol.id);
            if symbol.mounted_from.is_none() {
                self.add(Some(site), Meaning::Symbol(symbol.id));
            }
        }
    }

    fn references(&mut self) {
        let syntax = self.program.syntax_index();
        for reference in self.program.all_references() {
            if let (Some(syntax_id), Some(target)) = (reference.syntax_id, reference.resolved) {
                self.targets.entry(syntax_id).or_insert(target);
            }
            let Some(last) = reference.anchor().and_then(|id| syntax.origin(id)) else {
                continue;
            };
            let is_path = matches!(
                reference.kind,
                ReferenceKind::QualifiedIdentifier
                    | ReferenceKind::QualifiedFunctionCall
                    | ReferenceKind::QualifiedTypeName
            );
            let root = reference.syntax_id.and_then(|id| syntax.origin(id));
            if let (true, Some(root)) = (is_path, root) {
                self.path(reference, root);
            } else if let Some(target) = reference.resolved {
                self.add(Site::of(last), Meaning::Symbol(target));
            }
        }
        let typed = self.typed;
        for (syntax_id, target) in typed.into_iter().flat_map(|t| t.method_call_targets()) {
            self.targets.entry(syntax_id).or_insert(target);
            if let Some(origin) = syntax.origin(syntax_id) {
                self.add(Site::of(origin), Meaning::Symbol(target));
            }
        }
    }

    /// Adds every segment of a `::` path that starts at `root`.
    fn path(&mut self, reference: &fol_resolver::ResolvedReference, root: &SyntaxOrigin) {
        let Some(start) = Site::of(root) else {
            return;
        };
        let Some(source) = self.index.texts.get(&start.file) else {
            return;
        };
        let Some(from) = source.offset(start.line, start.column) else {
            return;
        };
        let segments = path_from(&source.masked, from);
        let places: Vec<(Site, String)> = segments
            .iter()
            .map(|&(at, end)| {
                let (line, column) = source.position(at);
                let file = start.file.clone();
                let site = Site { file, line, column };
                (site, source.text[at..end].to_string())
            })
            .collect();
        let count = reference.name.split("::").count();
        if places.len() < count || count < 2 {
            return;
        }
        let target = reference
            .resolved
            .and_then(|id| self.program.symbol(id))
            .filter(|symbol| symbol.kind != SymbolKind::ImportAlias);
        let names_member = target.is_some_and(|symbol| {
            symbol.canonical_name == key_of(&places[count - 2].1)
                && symbol.canonical_name != key_of(&places[count - 1].1)
        });
        let mut prefix = String::new();
        for (at, (site, text)) in places.into_iter().take(count).enumerate() {
            let is_last = at + 1 == count;
            let meaning = match target {
                Some(symbol) if is_last && names_member => Meaning::Member {
                    owner: symbol.id,
                    name: key_of(&text),
                },
                Some(symbol) if is_last || (at + 2 == count && names_member) => {
                    Meaning::Symbol(symbol.id)
                }
                None if is_last => return,
                _ => {
                    if !prefix.is_empty() {
                        prefix.push_str("::");
                    }
                    prefix.push_str(&text);
                    let alias = (at == 0)
                        .then(|| lookup(self.program, reference.scope, &key_of(&text), is_alias))
                        .flatten();
                    match alias {
                        Some(alias) => Meaning::Symbol(alias),
                        None => Meaning::Namespace(prefix.clone()),
                    }
                }
            };
            self.add(Some(site), meaning);
        }
    }

    /// The fields and variants that the types of the package declare.
    fn members(&mut self) {
        let Some(typed) = self.typed else {
            return;
        };
        for symbol in self.program.all_symbols() {
            if symbol.kind != SymbolKind::Type {
                continue;
            }
            let names = self.snapshot.member_names(typed, symbol.id);
            let site = symbol.origin.as_ref().and_then(Site::of);
            let (Some(site), false) = (site, names.is_empty()) else {
                continue;
            };
            let foreign;
            let source = match self.index.texts.get(&site.file) {
                Some(source) => source,
                None => match self.snapshot.text_of(&site.file) {
                    Some(text) => {
                        foreign = SourceFile::new(text);
                        &foreign
                    }
                    None => continue,
                },
            };
            let mut found = Vec::new();
            for (at, end) in member_declarations(source, &site, symbol.origin.as_ref()) {
                let name = key_of(&source.text[at..end]);
                if names.contains(&name) {
                    let (line, column) = source.position(at);
                    let file = site.file.clone();
                    found.push((name, Site { file, line, column }));
                }
            }
            for (name, site) in found {
                let owner = symbol.id;
                if symbol.mounted_from.is_none() {
                    let name = name.clone();
                    self.add(Some(site.clone()), Meaning::Member { owner, name });
                }
                self.index.members.entry((owner, name)).or_insert(site);
            }
        }
    }

    /// Where each routine declares its parameters, by where it is declared.
    fn parameters(&mut self, program: &ResolvedProgram) {
        for unit in &program.syntax().source_units {
            for item in &unit.items {
                self.parameters_in(program, &item.node);
            }
        }
    }

    fn parameters_in(&mut self, program: &ResolvedProgram, node: &AstNode) {
        if let AstNode::FunDecl {
            syntax_id, params, ..
        }
        | AstNode::ProDecl {
            syntax_id, params, ..
        }
        | AstNode::AsmDecl {
            syntax_id, params, ..
        } = node
        {
            let site_of = |id: Option<SyntaxNodeId>| {
                Site::of(id.and_then(|id| program.syntax_index().origin(id))?)
            };
            if let Some(routine) = site_of(*syntax_id) {
                let named = params
                    .iter()
                    .filter_map(|p| Some((key_of(&p.name), site_of(p.syntax_id)?)));
                self.index.parameters.insert(routine, named.collect());
            }
        }
        node.for_each_child(&mut |child| self.parameters_in(program, child));
        if let AstNode::StdDecl { body, .. } = node {
            for member in body {
                self.parameters_in(program, member);
            }
        }
    }

    /// The names that stand before a `=` in calls and record literals.
    fn assigned_names(&mut self, node: &AstNode) {
        let syntax = self.program.syntax_index();
        match node {
            AstNode::RecordInit { syntax_id, fields } => {
                let owner = syntax_id
                    .and_then(|id| self.typed?.typed_node(id)?.inferred_type)
                    .and_then(|ty| self.snapshot.owner_of(self.typed?, ty));
                if let Some(owner) = owner {
                    for field in fields {
                        let origin = field.syntax_id.and_then(|id| syntax.origin(id));
                        if let Some(origin) = origin {
                            let name = key_of(&field.name);
                            let meaning = Meaning::Member { owner, name };
                            self.add(Site::of(origin), meaning);
                        }
                    }
                }
            }
            AstNode::FunctionCall {
                syntax_id, args, ..
            }
            | AstNode::MethodCall {
                syntax_id, args, ..
            } => self.named_arguments(*syntax_id, *syntax_id, args),
            AstNode::QualifiedFunctionCall { path, args, .. } => {
                let last = path.final_syntax_id.or(path.syntax_id);
                self.named_arguments(path.syntax_id, last, args);
            }
            _ => {}
        }
        node.for_each_child(&mut |child| self.assigned_names(child));
        if let AstNode::StdDecl { body, .. } = node {
            for member in body {
                self.assigned_names(member);
            }
        }
    }

    fn named_arguments(
        &mut self,
        call: Option<SyntaxNodeId>,
        callee: Option<SyntaxNodeId>,
        args: &[AstNode],
    ) {
        if !args
            .iter()
            .any(|arg| matches!(arg, AstNode::NamedArgument { .. }))
        {
            return;
        }
        let routine = call
            .and_then(|id| self.targets.get(&id))
            .and_then(|id| self.program.symbol(*id))
            .and_then(|symbol| Site::of(symbol.origin.as_ref()?));
        let origin = callee.and_then(|id| self.program.syntax_index().origin(id));
        let (Some(routine), Some(origin)) = (routine, origin) else {
            return;
        };
        let Some(site) = Site::of(origin) else {
            return;
        };
        let starts = self.index.texts.get(&site.file).and_then(|source| {
            super::semantic::call_argument_start_positions(&source.text, &source.masked, origin)
        });
        for (arg, start) in args.iter().zip(starts.unwrap_or_default()) {
            let AstNode::NamedArgument { name, .. } = arg else {
                continue;
            };
            let known = self.index.parameters.get(&routine);
            let declared = known
                .into_iter()
                .flatten()
                .find(|(parameter, _)| *parameter == key_of(name));
            if let Some((_, declared)) = declared {
                let meaning = Meaning::Parameter(declared.clone());
                let site = Site {
                    file: site.file.clone(),
                    line: start.line,
                    column: start.character,
                };
                self.add(Some(site), meaning);
            }
        }
    }
}

/// The byte ranges of the segments of the path at `from`: `a`, `b`, and `c`
/// of `a::b::c`.
fn path_from(masked: &str, from: usize) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut at = from;
    loop {
        let rest = &masked[at..];
        let length = rest.find(|c| !is_name_char(c)).unwrap_or(rest.len());
        if length == 0 {
            return found;
        }
        found.push((at, at + length));
        let after = &rest[length..];
        let next = after.trim_start();
        let Some(tail) = next.strip_prefix("::") else {
            return found;
        };
        at = masked.len() - tail.trim_start().len();
    }
}

/// The byte ranges of the names a type's body declares, one level deep.
fn member_declarations(
    source: &SourceFile,
    site: &Site,
    origin: Option<&SyntaxOrigin>,
) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let masked = source.masked.as_str();
    let from = source.offset(site.line, site.column).unwrap_or(0);
    let from = from + origin.map_or(0, |origin| origin.length);
    let Some(open) = masked.get(from..).and_then(|rest| rest.find('{')) else {
        return found;
    };
    let body = from + open + 1;
    let mut depth = 0usize;
    let mut before = '{';
    let mut at = body;
    while let Some(c) = masked[at..].chars().next() {
        let mut next = at + c.len_utf8();
        match c {
            '{' | '(' | '[' => depth += 1,
            '}' if depth == 0 => break,
            '}' | ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 && is_name_char(c) => {
                let rest = &masked[at..];
                next = at + rest.find(|c| !is_name_char(c)).unwrap_or(rest.len());
                let after = masked[next..].trim_start();
                let ends = after.starts_with([',', ';', '=', '}', ')'])
                    || (after.starts_with(':') && !after.starts_with("::"));
                if ends && (matches!(before, '{' | ';' | ',' | ']' | '}') || is_name_char(before)) {
                    found.push((at, next));
                }
            }
            _ => {}
        }
        if !c.is_whitespace() {
            before = c;
        }
        at = next;
    }
    found
}

fn is_alias(kind: SymbolKind) -> bool {
    kind == SymbolKind::ImportAlias
}

fn is_type_like(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Type | SymbolKind::Alias | SymbolKind::Standard | SymbolKind::GenericParameter
    )
}

fn lookup(
    program: &ResolvedProgram,
    scope: fol_resolver::ScopeId,
    name: &str,
    wanted: impl Fn(SymbolKind) -> bool,
) -> Option<SymbolId> {
    let mut scope = Some(scope);
    while let Some(id) = scope {
        let named = program.symbols_named_in_scope(id, name);
        if let Some(symbol) = named.into_iter().find(|symbol| wanted(symbol.kind)) {
            return Some(symbol.id);
        }
        scope = program.scope(id)?.parent;
    }
    None
}

/// A name of the document, where it stands, and what it means.
pub(super) struct NameAt {
    pub(super) range: LspRange,
    pub(super) meaning: Meaning,
}

impl SemanticSnapshot {
    /// The text of an analyzed file as it was analyzed, or as it is on disk.
    pub(super) fn text_of(&self, file: &str) -> Option<Arc<str>> {
        if self.analyzed_path.as_deref() == Some(Path::new(file)) {
            return Some(Arc::clone(&self.document_text));
        }
        if let Some(text) = self.open_sources.get(Path::new(file)) {
            return Some(Arc::clone(text));
        }
        let mut known = self.disk_texts.lock().unwrap_or_else(|e| e.into_inner());
        let text = known.entry(file.to_string()).or_insert_with(|| {
            std::fs::read_to_string(file)
                .or_else(|_| std::fs::read_to_string(self.map_analyzed_file_to_source(file)))
                .ok()
                .map(Arc::from)
        });
        text.clone()
    }

    pub(super) fn name_index(&self) -> Option<&NameIndex> {
        let (package, program) = self.current_resolved_package()?;
        Some(self.names.get_or_init(|| {
            let typed = self.typed_workspace.as_ref();
            let typed = typed.and_then(|typed| typed.package(&package.identity));
            let mut builder = Builder {
                snapshot: self,
                program,
                typed: typed.map(|typed| &typed.program),
                index: NameIndex::default(),
                declarations: HashMap::new(),
                targets: HashMap::new(),
            };
            for unit in program.source_units.iter() {
                if let Some(text) = self.text_of(&unit.path) {
                    let source = SourceFile::new(text);
                    builder.index.texts.insert(unit.path.clone(), source);
                }
            }
            builder.references();
            builder.symbols();
            builder.members();
            let workspace = self.resolved_workspace.as_ref();
            for package in workspace.into_iter().flat_map(|w| w.packages()) {
                builder.parameters(&package.program);
            }
            for unit in &program.syntax().source_units {
                for item in &unit.items {
                    builder.assigned_names(&item.node);
                }
            }
            builder.index
        }))
    }

    /// The type that declares the fields or variants of `ty`.
    pub(super) fn owner_of(
        &self,
        typed: &fol_typecheck::TypedProgram,
        ty: fol_typecheck::CheckedTypeId,
    ) -> Option<SymbolId> {
        super::semantic::declared_symbol_of_type(typed, ty)
    }

    /// The canonical names of the fields or variants of the type `symbol`.
    fn member_names(
        &self,
        typed: &fol_typecheck::TypedProgram,
        symbol: SymbolId,
    ) -> BTreeSet<String> {
        let shape = typed
            .typed_symbol(symbol)
            .and_then(|symbol| symbol.declared_type)
            .map(|ty| super::semantic::peel_ownership_type(typed, ty))
            .and_then(|ty| typed.type_table().get(ty));
        match shape {
            Some(fol_typecheck::CheckedType::Record { fields }) => {
                fields.keys().map(|name| key_of(name)).collect()
            }
            Some(fol_typecheck::CheckedType::Entry { variants }) => {
                variants.keys().map(|name| key_of(name)).collect()
            }
            _ => BTreeSet::new(),
        }
    }

    /// The name at `position` of the document and what it stands for.
    pub(super) fn name_at(&self, position: LspPosition) -> Option<NameAt> {
        let file = self.analyzed_path.as_ref()?.to_string_lossy().to_string();
        let index = self.name_index()?;
        let source = index.texts.get(&file)?;
        let at = source.offset(position.line, position.character)?;
        let (start, end) = word_around(&source.masked, at)?;
        let meaning = self.meaning_of(index, source, &file, start, end)?;
        let place = |offset| {
            let (line, character) = source.position(offset);
            LspPosition { line, character }
        };
        Some(NameAt {
            range: LspRange {
                start: place(start),
                end: place(end),
            },
            meaning,
        })
    }

    fn meaning_of(
        &self,
        index: &NameIndex,
        source: &SourceFile,
        file: &str,
        start: usize,
        end: usize,
    ) -> Option<Meaning> {
        let (line, column) = source.position(start);
        let site = Site {
            file: file.to_string(),
            line,
            column,
        };
        if let Some(meaning) = index.entries.get(&site) {
            return Some(meaning.clone());
        }
        let name = key_of(&source.text[start..end]);
        let before = source.masked[..start].trim_end();
        let after = source.masked[end..].trim_start();
        let (_, program) = self.current_resolved_package()?;
        let position = LspPosition {
            line,
            character: column,
        };
        let scope = self.scope_in(program, file, &source.text, position)?;
        if before.ends_with('.') && !before.ends_with("..") {
            let receiver = receiver_before(&source.masked, before.len() - 1)?;
            let (typed, ty) = self.receiver_type(receiver, scope)?;
            let owner = self.owner_of(typed, ty)?;
            let is_member = self.member_names(typed, owner).contains(&name);
            return is_member.then_some(Meaning::Member { owner, name });
        }
        // The arguments of a generic type have no syntax of their own.
        let is_argument = before.ends_with(['[', ',', '@']) || before.ends_with("::");
        let is_argument = is_argument && after.starts_with([']', ',', '[']);
        if is_argument || before.ends_with(':') {
            return lookup(program, scope, &name, is_type_like).map(Meaning::Symbol);
        }
        None
    }

    fn scope_in(
        &self,
        program: &ResolvedProgram,
        file: &str,
        text: &str,
        position: LspPosition,
    ) -> Option<fol_resolver::ScopeId> {
        if self.analyzed_path.as_deref() == Some(Path::new(file)) {
            return self.scope_at_position(position).map(|(_, scope)| scope);
        }
        let mut cache = self.other_scopes.lock().unwrap_or_else(|e| e.into_inner());
        let index = cache
            .entry(file.to_string())
            .or_insert_with(|| SyntaxSpanIndex::build(program, Some((Path::new(file), text))));
        index
            .nearest_scope_before_position(Path::new(file), position)
            .or_else(|| {
                let mut units = program.source_units.iter();
                units.find(|unit| unit.path == file).map(|u| u.scope_id)
            })
    }

    /// `meaning` in terms that other packages understand, or why it has none.
    pub(super) fn target_of(&self, meaning: &Meaning) -> Result<Target, String> {
        let gone = || "the name is not resolved".to_string();
        let (_, program) = self.current_resolved_package().ok_or_else(gone)?;
        let site_of = |id: SymbolId| {
            let symbol = program.symbol(id).ok_or_else(gone)?;
            let origin = symbol.origin.as_ref().and_then(Site::of).ok_or_else(|| {
                let kind = super::completion_helpers::render_symbol_kind(symbol.kind);
                let header = self.foreign_definition(program, id);
                let header = header.and_then(|at| EditorDocumentUri::parse(&at.uri).ok());
                let header = header.and_then(|uri| uri.to_file_path().ok());
                let place = match header {
                    Some(path) => format!("declared in C, in {}", path.display()),
                    None => "not declared in FOL source".to_string(),
                };
                format!("{kind} `{}` is {place}", symbol.name)
            })?;
            Ok::<_, String>((self.in_source(origin), symbol))
        };
        match meaning {
            Meaning::Symbol(id) => {
                let (_, symbol) = site_of(*id)?;
                let linked = self.linked_symbols(program, *id);
                let declared = linked
                    .into_iter()
                    .filter_map(|id| Some(site_of(id).ok()?.0));
                let scope = program.scope(symbol.scope).map(|scope| &scope.kind);
                let is_inside = !matches!(
                    scope,
                    Some(
                        fol_resolver::ScopeKind::ProgramRoot { .. }
                            | fol_resolver::ScopeKind::NamespaceRoot { .. }
                            | fol_resolver::ScopeKind::SourceUnitRoot { .. }
                            | fol_resolver::ScopeKind::StandardDeclaration
                    )
                );
                Ok(Target {
                    declared: declared.collect(),
                    member: None,
                    name: symbol.canonical_name.clone(),
                    // Calls from other packages can name parameters.
                    is_local: is_inside && symbol.kind != SymbolKind::Parameter,
                })
            }
            Meaning::Parameter(site) => {
                let source = self.text_of(&site.file).map(SourceFile::new);
                let name = source.and_then(|source| {
                    let at = source.offset(site.line, site.column)?;
                    let (start, end) = word_around(&source.masked, at)?;
                    Some(key_of(&source.text[start..end]))
                });
                Ok(Target {
                    declared: BTreeSet::from([self.in_source(site.clone())]),
                    member: None,
                    name: name.ok_or_else(gone)?,
                    is_local: false,
                })
            }
            Meaning::Member { owner, name } => Ok(Target {
                declared: BTreeSet::from([site_of(*owner)?.0]),
                member: Some(name.clone()),
                name: name.clone(),
                is_local: false,
            }),
            Meaning::Namespace(path) => Err(format!("`{path}` is a folder, not a declaration")),
        }
    }

    fn in_source(&self, site: Site) -> Site {
        Site {
            file: self.map_analyzed_file_to_source(&site.file),
            ..site
        }
    }

    /// `start` and every symbol that has to carry the same name: the captures
    /// of a binding, and a standard's requirement with what fulfills it.
    fn linked_symbols(&self, program: &ResolvedProgram, start: SymbolId) -> BTreeSet<SymbolId> {
        let mut linked = super::semantic::capture_linked_symbol_ids(program, start);
        let typed = self.current_resolved_package().and_then(|(package, _)| {
            let typed = self.typed_workspace.as_ref()?;
            Some(&typed.package(&package.identity)?.program)
        });
        let (Some(typed), Some(name)) = (typed, program.symbol(start).map(|s| &s.canonical_name))
        else {
            return linked;
        };
        let methods_of = |ty: SymbolId| {
            typed.all_typed_symbols().filter_map(move |symbol| {
                let receiver = symbol.receiver_type?;
                let owner = super::semantic::declared_symbol_of_type(typed, receiver)?;
                let declared = program.symbol(symbol.symbol_id)?;
                (owner == ty && declared.canonical_name == *name).then_some(symbol.symbol_id)
            })
        };
        loop {
            let before = linked.len();
            for claim in typed.all_typed_conformances() {
                let required: Vec<SymbolId> = claim
                    .standard_symbol_ids
                    .iter()
                    .filter_map(|id| typed.typed_standard(*id))
                    .flat_map(|standard| &standard.required_routines)
                    .filter(|routine| key_of(&routine.name) == *name)
                    .map(|routine| routine.symbol_id)
                    .collect();
                let methods: Vec<SymbolId> = methods_of(claim.type_symbol_id).collect();
                let all = || required.iter().chain(&methods).copied();
                if !required.is_empty() && all().any(|id| linked.contains(&id)) {
                    linked.extend(all());
                }
            }
            if linked.len() == before {
                return linked;
            }
        }
    }

    /// Every place in this snapshot's package that names `target`, by source
    /// file, and whether it is the declaration.
    pub(super) fn occurrences(&self, target: &Target) -> Vec<(Site, u32, bool)> {
        let (Some(index), Some((_, program))) =
            (self.name_index(), self.current_resolved_package())
        else {
            return Vec::new();
        };
        let is_declared = |site: Option<Site>| {
            site.is_some_and(|site| target.declared.contains(&self.in_source(site)))
        };
        let declares = |id: SymbolId| {
            let symbol = program.symbol(id);
            is_declared(symbol.and_then(|symbol| Site::of(symbol.origin.as_ref()?)))
        };
        let means = |meaning: &Meaning| match (meaning, &target.member) {
            (Meaning::Symbol(id), None) => declares(*id),
            (Meaning::Parameter(site), None) => is_declared(Some(site.clone())),
            (Meaning::Member { owner, name }, Some(member)) => name == member && declares(*owner),
            _ => false,
        };
        let mut found = Vec::new();
        for (file, source) in &index.texts {
            for (start, end) in words(&source.masked) {
                if key_of(&source.text[start..end]) != target.name {
                    continue;
                }
                let meaning = self.meaning_of(index, source, file, start, end);
                if !meaning.is_some_and(|meaning| means(&meaning)) {
                    continue;
                }
                let (line, column) = source.position(start);
                let site = Site {
                    file: file.clone(),
                    line,
                    column,
                };
                let is_declaration = match &target.member {
                    None => is_declared(Some(site.clone())),
                    Some(_) => index.members.values().any(|member| *member == site),
                };
                let length = source.text[start..end].chars().count() as u32;
                found.push((self.in_source(site), length, is_declaration));
            }
        }
        found
    }

    /// Where the thing that `meaning` stands for is declared.
    pub(super) fn declaration_of(&self, meaning: &Meaning) -> Option<LspLocation> {
        match meaning {
            Meaning::Symbol(id) => self.definition_for_symbol(*id),
            Meaning::Parameter(site) => self.location_of(site),
            Meaning::Member { owner, name } => {
                let members = &self.name_index()?.members;
                self.location_of(members.get(&(*owner, name.clone()))?)
            }
            Meaning::Namespace(path) => {
                let file = self.first_file_of(path)?;
                let (line, column) = (0, 0);
                let start = LspPosition {
                    line,
                    character: column,
                };
                Some(LspLocation {
                    uri: uri_of(&self.map_analyzed_file_to_source(&file)),
                    range: LspRange { start, end: start },
                })
            }
        }
    }

    fn location_of(&self, site: &Site) -> Option<LspLocation> {
        let source = SourceFile::new(self.text_of(&site.file)?);
        let at = source.offset(site.line, site.column)?;
        let (start, end) = word_around(&source.masked, at)?;
        let length = source.text[start..end].chars().count() as u32;
        Some(LspLocation {
            uri: uri_of(&self.map_analyzed_file_to_source(&site.file)),
            range: name_range(site, length),
        })
    }

    /// The first file, by name, that contributes to the namespace `path`.
    fn first_file_of(&self, path: &str) -> Option<String> {
        let (_, program) = self.current_resolved_package()?;
        let full = format!("{}::{path}", program.package_name());
        let own = program.source_units.iter();
        let own = own.filter(|unit| unit.namespace == path || unit.namespace == full);
        if let Some(file) = own.map(|unit| unit.path.clone()).min() {
            return Some(file);
        }
        let scope = program.namespace_scope(path)?;
        let symbols = program.symbols_in_scope(scope).into_iter();
        let files = symbols.filter_map(|symbol| symbol.origin.as_ref()?.file.as_deref());
        files.min().map(str::to_string)
    }
}

pub(super) fn uri_of(file: &str) -> String {
    EditorDocumentUri::from_file_path(Path::new(file).to_path_buf())
        .map(|uri| uri.as_str().to_string())
        .unwrap_or_else(|_| format!("file://{file}"))
}

pub(super) fn name_range(site: &Site, length: u32) -> LspRange {
    let at = |character| LspPosition {
        line: site.line,
        character,
    };
    LspRange {
        start: at(site.column),
        end: at(site.column + length),
    }
}

fn word_around(masked: &str, at: usize) -> Option<(usize, usize)> {
    let head = masked.get(..at)?;
    let start = head.trim_end_matches(is_name_char).len();
    let rest = &masked[start..];
    let end = start + rest.find(|c| !is_name_char(c)).unwrap_or(rest.len());
    (start < end && !rest.starts_with(|c: char| c.is_ascii_digit())).then_some((start, end))
}

/// The expression that ends at the byte `end`, right before a `.`.
fn receiver_before(masked: &str, end: usize) -> Option<&str> {
    let mut depth = 0usize;
    let mut start = end;
    for (at, c) in masked[..end].char_indices().rev() {
        match c {
            ')' | ']' => depth += 1,
            '(' | '[' if depth == 0 => break,
            '(' | '[' => depth -= 1,
            _ if depth > 0 || is_name_char(c) || matches!(c, '.' | ':') => {}
            _ => break,
        }
        start = at;
    }
    let receiver = masked[start..end].trim_start_matches(':');
    (!receiver.is_empty()).then_some(receiver)
}

/// The fields and variants that `file` declares, as written.
pub(super) fn member_sites(
    snapshot: &SemanticSnapshot,
    file: &str,
) -> Vec<(String, Meaning, Site)> {
    let Some(index) = snapshot.name_index() else {
        return Vec::new();
    };
    let sites = index.members.iter().filter(|(_, site)| site.file == file);
    sites
        .filter_map(|((owner, name), site)| {
            let source = index.texts.get(file)?;
            let at = source.offset(site.line, site.column)?;
            let (start, end) = word_around(&source.masked, at)?;
            let meaning = Meaning::Member {
                owner: *owner,
                name: name.clone(),
            };
            Some((source.text[start..end].to_string(), meaning, site.clone()))
        })
        .collect()
}
