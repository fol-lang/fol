use crate::ids::{IdTable, ImportId, ReferenceId, ScopeId, SourceUnitId, SymbolId};
use crate::session::{LoadedPackage, PackageIdentity};
use crate::{ResolverError, ResolverErrorKind};
use fol_package::PreparedPackage;
use fol_parser::ast::{
    AstNode, FolType, ParsedDeclScope, ParsedDeclVisibility, ParsedPackage, ParsedSourceUnitKind,
    SyntaxIndex, SyntaxNodeId, SyntaxOrigin, UsePathSegment,
};
use fol_types::tables::HashMap;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeKind {
    ProgramRoot {
        package: String,
    },
    NamespaceRoot {
        namespace: String,
    },
    SourceUnitRoot {
        path: String,
    },
    /// Virtual scope injected as the parent of every `build.fol` source-unit scope.
    /// It holds synthetic handle symbols for the build stdlib (ArtifactHandle, …)
    /// and has no parent, providing file-bound isolation for `build.fol`.
    BuildStdlib,
    StandardDeclaration,
    Routine,
    TypeDeclaration,
    Block,
    LoopBinder,
    RollingBinder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSourceUnit {
    pub id: SourceUnitId,
    pub path: String,
    pub package: String,
    pub namespace: String,
    pub kind: ParsedSourceUnitKind,
    pub scope_id: ScopeId,
    pub top_level_nodes: Vec<SyntaxNodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedScope {
    pub id: ScopeId,
    pub kind: ScopeKind,
    pub parent: Option<ScopeId>,
    pub source_unit: Option<SourceUnitId>,
    pub symbols: Vec<SymbolId>,
    pub symbol_keys: BTreeMap<String, Vec<SymbolId>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    ValueBinding,
    LabelBinding,
    DestructureBinding,
    Routine,
    Type,
    Alias,
    Definition,
    Segment,
    Standard,
    ImportAlias,
    GenericParameter,
    Parameter,
    Capture,
    LoopBinder,
    RollingBinder,
    Theorem,
    /// `label =>` naming one clause of a `log`.
    ClauseLabel,
}

impl SymbolKind {
    /// Human-readable display name for editor tooling.
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Alias => "alias",
            Self::Routine => "routine",
            Self::Definition => "definition",
            Self::ValueBinding | Self::LabelBinding | Self::DestructureBinding => "binding",
            Self::Parameter => "parameter",
            Self::Capture => "capture",
            Self::ImportAlias => "namespace",
            Self::Segment => "segment",
            Self::Standard => "standard",
            Self::GenericParameter => "parameter",
            Self::LoopBinder | Self::RollingBinder => "binding",
            Self::Theorem => "theorem",
            Self::ClauseLabel => "clause",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceKind {
    Identifier,
    FunctionCall,
    QualifiedIdentifier,
    QualifiedFunctionCall,
    TypeName,
    QualifiedTypeName,
    InquiryTarget,
}

/// What a foreign routine symbol resolves to on the C side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignRoutineBinding {
    /// The import's namespace alias, which names the generated adapter module.
    pub alias: String,
    /// The exact provider symbol.
    pub symbol: String,
    /// The name FOL calls it, which is also the adapter function's name.
    pub fol_name: String,
    /// Whether the provider's callback, if it has one, takes a context.
    ///
    /// Carried from the manifest because nothing in the checked signature
    /// shows it: a context is never a FOL parameter, so a callback with one
    /// and a callback without one look identical from FOL's side.
    pub callback_has_context: bool,
    /// Whether that context is the callback's *last* parameter -- libgit2's
    /// `f(..., void *payload)` -- rather than its first.
    pub callback_context_last: bool,
    /// The record a kept callback's keeper is, when the keeper is storage the
    /// caller owns rather than a handle -- the context the trampoline takes is
    /// a pointer to it, and the key the closure is kept under.
    pub callback_keeper_record: Option<String>,
    /// Whether the callback's closure is found by its keeper: its first
    /// argument is a handle of the keeper's domain, forwarded to the closure
    /// and used as the key. Only meaningful with `callback_kept_by`.
    pub callback_keeper_context: bool,
    /// The adapter function that installs the keeper's user data, when the
    /// kept closure is found through that rather than through a parameter
    /// of this routine. The call site installs the keeper's own address.
    pub callback_context_setter: Option<String>,
    /// The FOL-visible argument position of the handle that keeps the
    /// callback past the call, or `None` when the closure is lent only for
    /// the call's duration.
    pub callback_kept_by: Option<usize>,
    pub callback_kept_by_return: bool,
    pub callback_table_kept: bool,
    /// The FOL-visible argument position of the record whose kept callbacks
    /// this routine releases, when the overlay declared one.
    pub releases_kept: Option<usize>,
    /// The FOL-visible argument position of the output buffer whose written
    /// count comes back through a pointer (`written_buffer`).
    pub written_arg: Option<usize>,
    pub raw_bytes_args: Vec<usize>,
    pub string_list_args: Vec<(usize, bool)>,
}

/// What a foreign type symbol names on the C side.
///
/// Only the alias and the domain, because that pair *is* the identity: the C
/// pointee has no definition to describe, and two providers may both call
/// their resource `Connection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignHandleBinding {
    pub alias: String,
    pub domain: String,
    /// Whether a handle of this domain owes a release. A domain nothing
    /// consumes -- a static object a getter hands back -- is not linear.
    pub released: bool,
}

/// A C record mounted as a FOL type.
///
/// Unlike a handle domain this one has a definition to describe -- its fields
/// -- but those live in the import manifest, so this carries only the identity
/// needed to find them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignRecordBinding {
    pub alias: String,
    pub name: String,
    /// The C declaration order of this record's fields.
    ///
    /// Carried because the checked type loses it: `CheckedType::Record` keys
    /// its fields by name, and the offsets a C struct has are decided by the
    /// order they were written in. A record mounted from a header is emitted
    /// with C's layout, so that order has to survive to the backend.
    pub field_order: Vec<String>,
    /// The alignment in bytes the C declaration raises the record to, which
    /// FOL's struct for it must match.
    pub align: Option<u64>,
}

/// A C enumerator mounted as a FOL value.
///
/// Lowering emits `value` as a literal; its type, the enum's storage scalar,
/// is the symbol's declared type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignConstantBinding {
    pub alias: String,
    /// The enumerator as the header spells it.
    pub name: String,
    pub value: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedSymbolProvenance {
    pub package_identity: PackageIdentity,
    pub foreign_symbol: SymbolId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSymbol {
    pub id: SymbolId,
    pub name: String,
    pub canonical_name: String,
    pub duplicate_key: String,
    pub kind: SymbolKind,
    pub scope: ScopeId,
    pub source_unit: SourceUnitId,
    pub origin: Option<SyntaxOrigin>,
    pub visibility: Option<ParsedDeclVisibility>,
    pub declaration_scope: Option<ParsedDeclScope>,
    pub mounted_from: Option<MountedSymbolProvenance>,
    /// True for `var[mut]`/`lab[mut]` bindings. Bindings are immutable by
    /// default (see the variables chapter), and this drives assignment-target
    /// legality (e.g. field assignment requires a mutable record binding).
    pub is_mutable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedReference {
    pub id: ReferenceId,
    pub kind: ReferenceKind,
    pub syntax_id: Option<SyntaxNodeId>,
    /// Precise use-site anchor when it differs from `syntax_id` (for
    /// qualified references, the final path segment). `syntax_id` stays the
    /// AST linkage key consumed by typecheck/lowering.
    pub anchor_syntax_id: Option<SyntaxNodeId>,
    pub name: String,
    pub scope: ScopeId,
    pub source_unit: SourceUnitId,
    pub resolved: Option<SymbolId>,
}

impl ResolvedReference {
    /// The syntax node an editor should treat as this reference's use site.
    pub fn anchor(&self) -> Option<SyntaxNodeId> {
        self.anchor_syntax_id.or(self.syntax_id)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedImport {
    pub id: ImportId,
    pub alias_symbol: SymbolId,
    pub alias_name: String,
    pub path_type: FolType,
    pub import_target: String,
    pub path_segments: Vec<UsePathSegment>,
    pub scope: ScopeId,
    pub source_unit: SourceUnitId,
    pub target_scope: Option<ScopeId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPackage {
    pub identity: PackageIdentity,
    pub prepared: PreparedPackage,
    pub program: std::sync::Arc<ResolvedProgram>,
}

impl ResolvedPackage {
    pub(crate) fn from_loaded(loaded: LoadedPackage) -> Self {
        Self {
            identity: loaded.identity,
            prepared: loaded.prepared,
            program: loaded.program,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedWorkspace {
    entry_identity: PackageIdentity,
    packages: BTreeMap<PackageIdentity, ResolvedPackage>,
}

impl ResolvedWorkspace {
    pub(crate) fn new(
        entry_identity: PackageIdentity,
        entry_prepared: PreparedPackage,
        entry_program: std::sync::Arc<ResolvedProgram>,
        loaded_packages: impl IntoIterator<Item = LoadedPackage>,
    ) -> Self {
        let mut packages = BTreeMap::new();
        packages.insert(
            entry_identity.clone(),
            ResolvedPackage {
                identity: entry_identity.clone(),
                prepared: entry_prepared,
                program: entry_program,
            },
        );

        for loaded in loaded_packages {
            let package = ResolvedPackage::from_loaded(loaded);
            packages.insert(package.identity.clone(), package);
        }

        Self {
            entry_identity,
            packages,
        }
    }

    pub fn entry_identity(&self) -> &PackageIdentity {
        &self.entry_identity
    }

    pub fn into_parts(self) -> (PackageIdentity, BTreeMap<PackageIdentity, ResolvedPackage>) {
        (self.entry_identity, self.packages)
    }

    pub fn entry_package(&self) -> &ResolvedPackage {
        self.packages
            .get(&self.entry_identity)
            .expect("resolved workspace should always contain the entry package")
    }

    pub fn entry_program(&self) -> &ResolvedProgram {
        &self.entry_package().program
    }

    pub fn package(&self, identity: &PackageIdentity) -> Option<&ResolvedPackage> {
        self.packages.get(identity)
    }

    pub fn packages(&self) -> impl Iterator<Item = &ResolvedPackage> {
        self.packages.values()
    }

    pub fn package_count(&self) -> usize {
        self.packages.len()
    }
}

type UnmountedSymbolMap = std::collections::HashMap<
    (SourceUnitId, SymbolKind),
    std::collections::HashMap<String, Vec<SymbolId>>,
>;

#[derive(Debug, Default)]
struct UnmountedSymbolIndex {
    cache: std::sync::OnceLock<std::sync::Arc<UnmountedSymbolMap>>,
}

impl Clone for UnmountedSymbolIndex {
    fn clone(&self) -> Self {
        Self {
            cache: match self.cache.get() {
                Some(arc) => {
                    let lock = std::sync::OnceLock::new();
                    let _ = lock.set(std::sync::Arc::clone(arc));
                    lock
                }
                None => std::sync::OnceLock::new(),
            },
        }
    }
}

impl PartialEq for UnmountedSymbolIndex {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// A declaration of an imported package that the import does not make visible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WithheldSymbol {
    scope: ScopeId,
    canonical_name: String,
    kind: SymbolKind,
    /// Declared 'hid', so not even its own package sees it.
    pub(crate) hidden: bool,
    pub(crate) origin: Option<SyntaxOrigin>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedProgram {
    syntax: std::sync::Arc<ParsedPackage>,
    pub program_scope: ScopeId,
    /// The virtual scope that is the parent of every `build.fol` source-unit scope,
    /// providing file-bound isolation. `None` for packages that have no Build source units.
    pub build_stdlib_scope: Option<ScopeId>,
    namespace_scopes: BTreeMap<String, ScopeId>,
    /// Namespaces synthesized from C import manifests, kept apart from the
    /// package namespaces above.
    ///
    /// A package is named after its directory, so an import aliased the same
    /// collides with it. One flat map made that a silent loss: whichever wrote
    /// last owned the name, and the package writes first. Two maps let the
    /// import answer `alias::` while the package keeps the scope its own
    /// namespace-scoped declarations are collected into.
    c_import_scopes: BTreeMap<String, ScopeId>,
    syntax_scopes: BTreeMap<SyntaxNodeId, ScopeId>,
    mounted_package_roots: BTreeMap<String, ScopeId>,
    /// Routine symbols that are imported C declarations rather than FOL ones.
    ///
    /// Recorded here rather than inferred later from the synthetic source-unit
    /// path, so lowering asks an authoritative question instead of matching a
    /// string that happens to look distinctive.
    foreign_routines: BTreeMap<SymbolId, ForeignRoutineBinding>,
    /// Type symbols that name an imported opaque handle domain.
    ///
    /// Kept beside the routines for the same reason: a synthetic type has no
    /// declaration to read the answer off, and lowering a type reference must
    /// not have to recognize it by the shape of its source-unit path.
    foreign_handles: BTreeMap<SymbolId, ForeignHandleBinding>,
    foreign_records: BTreeMap<SymbolId, ForeignRecordBinding>,
    foreign_constants: BTreeMap<SymbolId, ForeignConstantBinding>,
    pub source_units: IdTable<SourceUnitId, ResolvedSourceUnit>,
    pub scopes: IdTable<ScopeId, ResolvedScope>,
    pub symbols: IdTable<SymbolId, ResolvedSymbol>,
    references: IdTable<ReferenceId, ResolvedReference>,
    /// Every reference made at a syntax node, so a use site is found without
    /// scanning the whole table.
    references_by_syntax: HashMap<SyntaxNodeId, Vec<ReferenceId>>,
    pub imports: IdTable<ImportId, ResolvedImport>,
    imports_by_scope: BTreeMap<ScopeId, Vec<ImportId>>,
    unmounted_symbol_index: UnmountedSymbolIndex,
    withheld_symbols: Vec<WithheldSymbol>,
    /// The scopes of the bodies without a syntax id of their own, by the first
    /// id inside of them. Bodies that start with each other share an id.
    body_scopes: BTreeMap<SyntaxNodeId, Vec<ScopeId>>,
}

impl WithheldSymbol {
    fn new(scope: ScopeId, symbol: &ResolvedSymbol) -> Self {
        Self {
            scope,
            canonical_name: symbol.canonical_name.clone(),
            kind: symbol.kind,
            hidden: symbol.declaration_scope == Some(ParsedDeclScope::File),
            origin: symbol.origin.clone(),
        }
    }
}

impl ResolvedProgram {
    pub fn new(syntax: impl Into<std::sync::Arc<ParsedPackage>>) -> Self {
        let syntax = syntax.into();
        let mut scopes = IdTable::new();
        let program_scope = scopes.push(ResolvedScope {
            id: ScopeId(0),
            kind: ScopeKind::ProgramRoot {
                package: syntax.package.clone(),
            },
            parent: None,
            source_unit: None,
            symbols: Vec::new(),
            symbol_keys: BTreeMap::new(),
        });
        if let Some(scope) = scopes.get_mut(program_scope) {
            scope.id = program_scope;
        }

        let mut namespace_scopes = BTreeMap::new();
        namespace_scopes.insert(canonical_namespace_key(&syntax.package), program_scope);
        let mut source_units = IdTable::new();

        for source_unit in &syntax.source_units {
            let top_level_nodes = source_unit.items.iter().map(|item| item.node_id).collect();
            let id = source_units.push(ResolvedSourceUnit {
                id: SourceUnitId(0),
                path: source_unit.path.clone(),
                package: source_unit.package.clone(),
                namespace: source_unit.namespace.clone(),
                kind: source_unit.kind,
                scope_id: ScopeId(0),
                top_level_nodes,
            });
            if let Some(slot) = source_units.get_mut(id) {
                slot.id = id;
            }

            ensure_namespace_scope(
                &mut scopes,
                &mut namespace_scopes,
                program_scope,
                &source_unit.package,
                &source_unit.namespace,
            );
        }

        let source_unit_ids = source_units
            .iter_with_ids()
            .map(|(id, _)| id)
            .collect::<Vec<_>>();

        for source_unit_id in source_unit_ids {
            let source_unit = source_units
                .get(source_unit_id)
                .expect("source unit should exist while building source-unit scopes");
            let source_scope = scopes.push(ResolvedScope {
                id: ScopeId(0),
                kind: ScopeKind::SourceUnitRoot {
                    path: source_unit.path.clone(),
                },
                parent: Some(
                    *namespace_scopes
                        .get(&canonical_namespace_key(&source_unit.namespace))
                        .expect("source unit namespace scope should exist"),
                ),
                source_unit: Some(source_unit_id),
                symbols: Vec::new(),
                symbol_keys: BTreeMap::new(),
            });
            if let Some(scope) = scopes.get_mut(source_scope) {
                scope.id = source_scope;
            }
            if let Some(unit) = source_units.get_mut(source_unit_id) {
                unit.scope_id = source_scope;
            }
        }

        Self {
            syntax,
            program_scope,
            build_stdlib_scope: None,
            c_import_scopes: BTreeMap::new(),
            namespace_scopes,
            syntax_scopes: BTreeMap::new(),
            mounted_package_roots: BTreeMap::new(),
            foreign_routines: BTreeMap::new(),
            foreign_handles: BTreeMap::new(),
            foreign_records: BTreeMap::new(),
            foreign_constants: BTreeMap::new(),
            source_units,
            scopes,
            symbols: IdTable::new(),
            references: IdTable::new(),
            references_by_syntax: HashMap::default(),
            imports: IdTable::new(),
            imports_by_scope: BTreeMap::new(),
            unmounted_symbol_index: UnmountedSymbolIndex::default(),
            withheld_symbols: Vec::new(),
            body_scopes: BTreeMap::new(),
        }
    }

    pub(crate) fn record_body_scope(&mut self, body: &[AstNode], scope_id: ScopeId) {
        if let Some(first) = body.iter().find_map(AstNode::first_syntax_id) {
            self.body_scopes.entry(first).or_default().push(scope_id);
        }
    }

    pub fn body_scopes(&self) -> &BTreeMap<SyntaxNodeId, Vec<ScopeId>> {
        &self.body_scopes
    }

    /// The block scope below `parent` that belongs to `body`. A body in which
    /// nothing has a syntax id has none.
    pub fn body_scope(&self, parent: ScopeId, body: &[AstNode]) -> Option<ScopeId> {
        let first = body.iter().find_map(AstNode::first_syntax_id)?;
        self.body_scopes.get(&first)?.iter().find_map(|scope_id| {
            let mut scope_id = *scope_id;
            loop {
                let above = self.scope(scope_id)?.parent?;
                if above == parent {
                    return Some(scope_id);
                }
                scope_id = above;
            }
        })
    }

    /// The declaration that a lookup of `name` in `scope_id` would find if it
    /// were visible there: a 'hid' one, or one that its package does not export.
    pub(crate) fn withheld_symbol(
        &self,
        scope_id: ScopeId,
        name: &str,
        allowed_kinds: &[SymbolKind],
    ) -> Option<WithheldSymbol> {
        let canonical_name = fol_types::canonical_identifier_key(name);
        let wanted = |kind: &SymbolKind| allowed_kinds.is_empty() || allowed_kinds.contains(kind);
        let imported = self.withheld_symbols.iter().find(|symbol| {
            symbol.scope == scope_id
                && symbol.canonical_name == canonical_name
                && wanted(&symbol.kind)
        });
        imported.cloned().or_else(|| {
            self.file_scopes_below(scope_id)
                .flat_map(|scope| self.symbols_named_in_scope(scope, &canonical_name))
                .find(|symbol| {
                    symbol.declaration_scope == Some(ParsedDeclScope::File) && wanted(&symbol.kind)
                })
                .map(|symbol| WithheldSymbol::new(scope_id, symbol))
        })
    }

    /// The scopes of the source files whose namespace has the scope `parent`.
    fn file_scopes_below(&self, parent: ScopeId) -> impl Iterator<Item = ScopeId> + '_ {
        self.source_units
            .iter()
            .map(|unit| unit.scope_id)
            .filter(move |scope| {
                self.scope(*scope)
                    .is_some_and(|scope| scope.parent == Some(parent))
            })
    }

    /// Creates a `BuildStdlib` scope and wires every `Build` source unit's
    /// `SourceUnitRoot` scope to use it as parent, providing file-bound
    /// isolation for `build.fol`. Returns the scope id if any build units exist.
    pub fn init_build_stdlib_scope(&mut self) -> Option<ScopeId> {
        let build_scopes: Vec<(SourceUnitId, ScopeId)> = self
            .source_units
            .iter_with_ids()
            .filter(|(_, unit)| unit.kind == ParsedSourceUnitKind::Build)
            .map(|(id, unit)| (id, unit.scope_id))
            .collect();

        if build_scopes.is_empty() {
            return None;
        }

        let anchor_unit = build_scopes[0].0;
        let stdlib_scope = self.scopes.push(ResolvedScope {
            id: ScopeId(0),
            kind: ScopeKind::BuildStdlib,
            parent: None,
            source_unit: Some(anchor_unit),
            symbols: Vec::new(),
            symbol_keys: BTreeMap::new(),
        });
        if let Some(scope) = self.scopes.get_mut(stdlib_scope) {
            scope.id = stdlib_scope;
        }

        for (_, source_scope_id) in &build_scopes {
            if let Some(scope) = self.scopes.get_mut(*source_scope_id) {
                scope.parent = Some(stdlib_scope);
            }
        }

        self.build_stdlib_scope = Some(stdlib_scope);
        Some(stdlib_scope)
    }

    pub fn syntax(&self) -> &ParsedPackage {
        &self.syntax
    }

    pub(crate) fn syntax_arc(&self) -> std::sync::Arc<ParsedPackage> {
        std::sync::Arc::clone(&self.syntax)
    }

    pub fn unmounted_symbols_for(
        &self,
        source_unit: SourceUnitId,
        kind: SymbolKind,
        name: &str,
    ) -> &[SymbolId] {
        let index = self.unmounted_symbol_index.cache.get_or_init(|| {
            let mut map: UnmountedSymbolMap = std::collections::HashMap::new();
            for (symbol_id, symbol) in self.symbols.iter_with_ids() {
                if symbol.mounted_from.is_none() {
                    map.entry((symbol.source_unit, symbol.kind))
                        .or_default()
                        .entry(symbol.name.clone())
                        .or_default()
                        .push(symbol_id);
                }
            }
            std::sync::Arc::new(map)
        });
        index
            .get(&(source_unit, kind))
            .and_then(|by_name| by_name.get(name))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn syntax_index(&self) -> &SyntaxIndex {
        &self.syntax.syntax_index
    }

    pub fn package_name(&self) -> &str {
        &self.syntax.package
    }

    pub fn scope(&self, id: ScopeId) -> Option<&ResolvedScope> {
        self.scopes.get(id)
    }

    pub fn source_unit(&self, id: SourceUnitId) -> Option<&ResolvedSourceUnit> {
        self.source_units.get(id)
    }

    pub fn ordinary_source_units(&self) -> impl Iterator<Item = &ResolvedSourceUnit> {
        self.source_units
            .iter()
            .filter(|unit| unit.kind == ParsedSourceUnitKind::Ordinary)
    }

    pub fn build_source_units(&self) -> impl Iterator<Item = &ResolvedSourceUnit> {
        self.source_units
            .iter()
            .filter(|unit| unit.kind == ParsedSourceUnitKind::Build)
    }

    pub fn namespace_scope(&self, namespace: &str) -> Option<ScopeId> {
        self.namespace_scopes
            .get(&canonical_namespace_key(namespace))
            .copied()
    }

    /// Register a namespace built without parsing FOL source.
    pub(crate) fn register_namespace_scope(&mut self, namespace: String, scope_id: ScopeId) {
        self.namespace_scopes
            .entry(canonical_namespace_key(&namespace))
            .or_insert(scope_id);
        self.c_import_scopes.insert(namespace, scope_id);
    }

    /// The namespace a C import alias mounts, if one did.
    pub fn c_import_scope(&self, alias: &str) -> Option<ScopeId> {
        self.c_import_scopes.get(alias).copied()
    }

    /// Whether a scope is a mounted C-import namespace. An imported record is
    /// declared in one, and its fields have no FOL literal for a caller to
    /// write -- an opaque pointer, a large char array -- so a partial
    /// initializer defaults the rest rather than requiring them.
    pub fn is_c_import_scope(&self, scope_id: ScopeId) -> bool {
        self.c_import_scopes
            .values()
            .any(|scope| *scope == scope_id)
    }

    pub(crate) fn register_foreign_routine(
        &mut self,
        symbol_id: SymbolId,
        binding: ForeignRoutineBinding,
    ) {
        self.foreign_routines.insert(symbol_id, binding);
    }

    /// What this routine symbol resolves to on the C side, if anything.
    ///
    /// `None` for every ordinary FOL routine, which is what lets lowering ask
    /// the question without knowing whether any import exists.
    pub fn foreign_routine(&self, symbol_id: SymbolId) -> Option<&ForeignRoutineBinding> {
        self.foreign_routines.get(&symbol_id)
    }

    pub(crate) fn register_foreign_handle(
        &mut self,
        symbol_id: SymbolId,
        binding: ForeignHandleBinding,
    ) {
        self.foreign_handles.insert(symbol_id, binding);
    }

    /// The handle domain this type symbol names, if it names one.
    pub fn foreign_handle(&self, symbol_id: SymbolId) -> Option<&ForeignHandleBinding> {
        self.foreign_handles.get(&symbol_id)
    }

    pub(crate) fn register_foreign_record(
        &mut self,
        symbol_id: SymbolId,
        binding: ForeignRecordBinding,
    ) {
        self.foreign_records.insert(symbol_id, binding);
    }

    /// The C record this type symbol names, if it names one.
    pub fn foreign_record(&self, symbol_id: SymbolId) -> Option<&ForeignRecordBinding> {
        self.foreign_records.get(&symbol_id)
    }

    /// Every mounted C record, as (symbol, binding).
    pub fn foreign_records(&self) -> impl Iterator<Item = (SymbolId, &ForeignRecordBinding)> {
        self.foreign_records
            .iter()
            .map(|(id, binding)| (*id, binding))
    }

    pub(crate) fn register_foreign_constant(
        &mut self,
        symbol_id: SymbolId,
        binding: ForeignConstantBinding,
    ) {
        self.foreign_constants.insert(symbol_id, binding);
    }

    /// The C enumerator this value symbol names, if it names one.
    pub fn foreign_constant(&self, symbol_id: SymbolId) -> Option<&ForeignConstantBinding> {
        self.foreign_constants.get(&symbol_id)
    }

    /// Every mounted C enumerator, as (symbol, binding).
    pub fn foreign_constants(&self) -> impl Iterator<Item = (SymbolId, &ForeignConstantBinding)> {
        self.foreign_constants
            .iter()
            .map(|(id, binding)| (*id, binding))
    }

    pub fn scope_for_syntax(&self, syntax_id: SyntaxNodeId) -> Option<ScopeId> {
        self.syntax_scopes.get(&syntax_id).copied()
    }

    pub fn symbol(&self, id: SymbolId) -> Option<&ResolvedSymbol> {
        self.symbols.get(id)
    }

    pub fn reference(&self, id: ReferenceId) -> Option<&ResolvedReference> {
        self.references.get(id)
    }

    /// Records a reference, assigning its id and indexing its syntax node.
    pub fn push_reference(&mut self, reference: ResolvedReference) -> ReferenceId {
        let syntax_id = reference.syntax_id;
        let reference_id = self.references.push(reference);
        if let Some(reference) = self.references.get_mut(reference_id) {
            reference.id = reference_id;
        }
        if let Some(syntax_id) = syntax_id {
            self.references_by_syntax
                .entry(syntax_id)
                .or_default()
                .push(reference_id);
        }
        reference_id
    }

    /// Every reference made at `syntax_id`, in the order they were recorded.
    pub fn references_at(
        &self,
        syntax_id: SyntaxNodeId,
    ) -> impl Iterator<Item = &ResolvedReference> + '_ {
        self.references_by_syntax
            .get(&syntax_id)
            .into_iter()
            .flatten()
            .filter_map(|reference_id| self.references.get(*reference_id))
    }

    /// The first reference of `kind` made at `syntax_id`.
    pub fn reference_at(
        &self,
        syntax_id: SyntaxNodeId,
        kind: ReferenceKind,
    ) -> Option<&ResolvedReference> {
        self.references_at(syntax_id)
            .find(|reference| reference.kind == kind)
    }

    /// The binding of the enclosing scope that `capture` names.
    pub fn captured_symbol(&self, capture: &fol_parser::ast::RoutineCapture) -> Option<SymbolId> {
        self.reference_at(capture.syntax_id?, ReferenceKind::Identifier)?
            .resolved
    }

    pub fn reference_count(&self) -> usize {
        self.references.len()
    }

    pub fn references_with_ids(&self) -> impl Iterator<Item = (ReferenceId, &ResolvedReference)> {
        self.references.iter_with_ids()
    }

    pub fn import(&self, id: ImportId) -> Option<&ResolvedImport> {
        self.imports.get(id)
    }

    pub fn all_symbols(&self) -> impl Iterator<Item = &ResolvedSymbol> {
        self.symbols.iter()
    }

    pub fn all_references(&self) -> impl Iterator<Item = &ResolvedReference> {
        self.references.iter()
    }

    pub fn symbols_in_scope(&self, scope_id: ScopeId) -> Vec<&ResolvedSymbol> {
        self.scope(scope_id)
            .map(|scope| {
                scope
                    .symbols
                    .iter()
                    .filter_map(|symbol_id| self.symbol(*symbol_id))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn symbols_named_in_scope(&self, scope_id: ScopeId, key: &str) -> Vec<&ResolvedSymbol> {
        self.scope(scope_id)
            .and_then(|scope| scope.symbol_keys.get(key))
            .map(|ids| ids.iter().filter_map(|id| self.symbol(*id)).collect())
            .unwrap_or_default()
    }

    pub fn references_in_scope(&self, scope_id: ScopeId) -> Vec<&ResolvedReference> {
        self.references
            .iter()
            .filter(|reference| reference.scope == scope_id)
            .collect()
    }

    pub(crate) fn push_import(&mut self, import: ResolvedImport) -> ImportId {
        let scope_id = import.scope;
        let import_id = self.imports.push(import);
        if let Some(slot) = self.imports.get_mut(import_id) {
            slot.id = import_id;
        }
        self.imports_by_scope
            .entry(scope_id)
            .or_default()
            .push(import_id);
        import_id
    }

    pub fn imports_in_scope(&self, scope_id: ScopeId) -> Vec<&ResolvedImport> {
        let Some(ids) = self.imports_by_scope.get(&scope_id) else {
            return Vec::new();
        };
        ids.iter().filter_map(|id| self.imports.get(*id)).collect()
    }

    pub(crate) fn add_scope(
        &mut self,
        kind: ScopeKind,
        parent: ScopeId,
        source_unit: SourceUnitId,
    ) -> ScopeId {
        let scope_id = self.scopes.push(ResolvedScope {
            id: ScopeId(0),
            kind,
            parent: Some(parent),
            source_unit: Some(source_unit),
            symbols: Vec::new(),
            symbol_keys: BTreeMap::new(),
        });
        if let Some(scope) = self.scopes.get_mut(scope_id) {
            scope.id = scope_id;
        }
        scope_id
    }

    pub(crate) fn record_scope_for_syntax(
        &mut self,
        syntax_id: Option<SyntaxNodeId>,
        scope_id: ScopeId,
    ) {
        if let Some(syntax_id) = syntax_id {
            self.syntax_scopes.insert(syntax_id, scope_id);
        }
    }

    pub(crate) fn mount_loaded_package(
        &mut self,
        loaded: &LoadedPackage,
    ) -> Result<ScopeId, ResolverError> {
        if let Some(scope_id) = self
            .mounted_package_roots
            .get(&loaded.identity.canonical_root)
            .copied()
        {
            return Ok(scope_id);
        }

        let name = &loaded.identity.display_name;
        let root_name = if self
            .namespace_scopes
            .contains_key(&canonical_namespace_key(name))
        {
            format!("$mount{}:{name}", self.scopes.len())
        } else {
            name.clone()
        };

        let source_unit_id = self.source_units.push(ResolvedSourceUnit {
            id: SourceUnitId(0),
            path: loaded.identity.canonical_root.clone(),
            package: root_name.clone(),
            namespace: root_name.clone(),
            kind: ParsedSourceUnitKind::Ordinary,
            scope_id: ScopeId(0),
            top_level_nodes: Vec::new(),
        });
        if let Some(unit) = self.source_units.get_mut(source_unit_id) {
            unit.id = source_unit_id;
        }

        let root_scope = self.scopes.push(ResolvedScope {
            id: ScopeId(0),
            kind: ScopeKind::ProgramRoot {
                package: root_name.clone(),
            },
            parent: None,
            source_unit: Some(source_unit_id),
            symbols: Vec::new(),
            symbol_keys: BTreeMap::new(),
        });
        if let Some(scope) = self.scopes.get_mut(root_scope) {
            scope.id = root_scope;
        }
        if let Some(unit) = self.source_units.get_mut(source_unit_id) {
            unit.scope_id = root_scope;
        }
        self.namespace_scopes
            .insert(canonical_namespace_key(&root_name), root_scope);

        if matches!(
            loaded.identity.source_kind,
            crate::PackageSourceKind::Package | crate::PackageSourceKind::Standard
        ) && !loaded.prepared.exports.is_empty()
        {
            self.mount_declared_package_exports(loaded, source_unit_id, root_scope, &root_name)?;
            self.mounted_package_roots
                .insert(loaded.identity.canonical_root.clone(), root_scope);
            return Ok(root_scope);
        }

        self.mount_all_exported_package_scopes(loaded, source_unit_id, root_scope, &root_name)?;

        self.mounted_package_roots
            .insert(loaded.identity.canonical_root.clone(), root_scope);
        Ok(root_scope)
    }

    pub(crate) fn resolve_mounted_submodule_scope(
        &self,
        root_scope: ScopeId,
        subpath: &str,
    ) -> Result<ScopeId, String> {
        let root_name = match self.scopes.get(root_scope).map(|scope| &scope.kind) {
            Some(ScopeKind::ProgramRoot { package }) => package.as_str(),
            _ => {
                return Err(format!(
                    "could not resolve submodule '{}' because package root scope is missing",
                    subpath
                ));
            }
        };
        let target_ns = format!("{root_name}::{subpath}");
        if let Some(scope_id) = self.namespace_scope(&target_ns) {
            return Ok(scope_id);
        }
        let prefix = format!("{}::", canonical_namespace_key(root_name));
        let available: Vec<&str> = self
            .namespace_scopes
            .keys()
            .filter_map(|ns| ns.strip_prefix(&prefix))
            .collect();
        if available.is_empty() {
            Err(format!(
                "package '{}' does not export submodule '{}' (no submodules available)",
                root_name, subpath
            ))
        } else {
            Err(format!(
                "package '{}' does not export submodule '{}'; available submodules: {}",
                root_name,
                subpath,
                available.join(", ")
            ))
        }
    }

    fn mount_declared_package_exports(
        &mut self,
        loaded: &LoadedPackage,
        source_unit_id: SourceUnitId,
        root_scope: ScopeId,
        root_name: &str,
    ) -> Result<(), ResolverError> {
        for (foreign_scope_id, foreign_namespace, foreign_symbols) in
            exported_symbol_scopes(&loaded.program)
        {
            for export in &loaded.prepared.exports {
                let relative_sub = if foreign_namespace == export.source_namespace {
                    Some(None)
                } else {
                    foreign_namespace
                        .strip_prefix(&format!("{}::", export.source_namespace))
                        .map(Some)
                };
                let Some(relative_sub) = relative_sub else {
                    continue;
                };
                let base_namespace = match export.mounted_namespace_suffix.as_deref() {
                    Some(suffix) => format!("{root_name}::{suffix}"),
                    None => root_name.to_string(),
                };
                let mounted_namespace = match relative_sub {
                    Some(sub) => format!("{base_namespace}::{sub}"),
                    None => base_namespace,
                };
                let mounted_scope = if mounted_namespace == root_name {
                    root_scope
                } else {
                    ensure_namespace_scope(
                        &mut self.scopes,
                        &mut self.namespace_scopes,
                        root_scope,
                        root_name,
                        &mounted_namespace,
                    )
                };
                self.mount_visible_symbols_from_scope(
                    loaded,
                    source_unit_id,
                    foreign_scope_id,
                    foreign_symbols.as_slice(),
                    mounted_scope,
                )?;
            }
        }

        Ok(())
    }

    fn mount_all_exported_package_scopes(
        &mut self,
        loaded: &LoadedPackage,
        source_unit_id: SourceUnitId,
        root_scope: ScopeId,
        root_name: &str,
    ) -> Result<(), ResolverError> {
        let mut mounted_scopes = BTreeMap::new();
        mounted_scopes.insert(loaded.program.program_scope, root_scope);
        let foreign_package_name = loaded.program.package_name().to_string();
        let mut foreign_namespaces = loaded
            .program
            .scopes
            .iter_with_ids()
            .filter_map(|(scope_id, scope)| match &scope.kind {
                ScopeKind::NamespaceRoot { namespace } => Some((scope_id, namespace.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        foreign_namespaces.sort_by_key(|(_, namespace)| namespace.matches("::").count());

        for (foreign_scope_id, foreign_namespace) in foreign_namespaces {
            let mounted_namespace =
                remap_loaded_namespace(&foreign_namespace, &foreign_package_name, root_name);
            let mounted_scope = ensure_namespace_scope(
                &mut self.scopes,
                &mut self.namespace_scopes,
                root_scope,
                root_name,
                &mounted_namespace,
            );
            mounted_scopes.insert(foreign_scope_id, mounted_scope);
        }

        for (foreign_scope_id, _, foreign_symbols) in exported_symbol_scopes(&loaded.program) {
            let Some(mounted_scope) = mounted_scopes.get(&foreign_scope_id).copied() else {
                continue;
            };
            self.mount_visible_symbols_from_scope(
                loaded,
                source_unit_id,
                foreign_scope_id,
                foreign_symbols.as_slice(),
                mounted_scope,
            )?;
        }

        Ok(())
    }

    fn mount_visible_symbols_from_scope(
        &mut self,
        loaded: &LoadedPackage,
        source_unit_id: SourceUnitId,
        foreign_scope_id: ScopeId,
        foreign_symbols: &[SymbolId],
        mounted_scope: ScopeId,
    ) -> Result<(), ResolverError> {
        for file_scope in loaded.program.file_scopes_below(foreign_scope_id) {
            for symbol in loaded.program.symbols_in_scope(file_scope) {
                if symbol.declaration_scope == Some(ParsedDeclScope::File) {
                    self.withheld_symbols
                        .push(WithheldSymbol::new(mounted_scope, symbol));
                }
            }
        }
        for foreign_symbol_id in foreign_symbols {
            let Some(symbol) = loaded.program.symbol(*foreign_symbol_id) else {
                continue;
            };
            // Mount first-party exports only: a symbol that itself arrived
            // through the importee's own imports (`mounted_from` set) must
            // not be re-exported, or any package that imports both the
            // library and the library's dependency collides on the
            // transitive copies.
            if symbol.kind == SymbolKind::ImportAlias || symbol.mounted_from.is_some() {
                continue;
            }
            if symbol.visibility != Some(ParsedDeclVisibility::Exported) {
                self.withheld_symbols
                    .push(WithheldSymbol::new(mounted_scope, symbol));
                continue;
            }
            self.insert_mounted_symbol(
                mounted_scope,
                source_unit_id,
                symbol.clone(),
                &loaded.identity,
            )?;
        }

        Ok(())
    }

    fn insert_mounted_symbol(
        &mut self,
        scope_id: ScopeId,
        source_unit_id: SourceUnitId,
        symbol: ResolvedSymbol,
        package_identity: &PackageIdentity,
    ) -> Result<SymbolId, ResolverError> {
        let foreign_symbol_id = symbol.id;
        let canonical_name = symbol.canonical_name.clone();
        if let Some(existing) = self
            .scope(scope_id)
            .and_then(|scope| scope.symbol_keys.get(&canonical_name))
            .into_iter()
            .flat_map(|ids| ids.iter())
            .filter_map(|id| self.symbol(*id))
            .find(|existing| existing.duplicate_key == symbol.duplicate_key)
        {
            return Err(ResolverError::new(
                ResolverErrorKind::DuplicateSymbol,
                format!(
                    "mounted imported symbol '{}' conflicts with existing symbol '{}'",
                    symbol.name, existing.name
                ),
            ));
        }

        let symbol_id = self.symbols.push(ResolvedSymbol {
            id: SymbolId(0),
            scope: scope_id,
            source_unit: source_unit_id,
            mounted_from: Some(MountedSymbolProvenance {
                package_identity: package_identity.clone(),
                foreign_symbol: foreign_symbol_id,
            }),
            ..symbol
        });
        if let Some(inserted) = self.symbols.get_mut(symbol_id) {
            inserted.id = symbol_id;
        }

        let Some(scope) = self.scopes.get_mut(scope_id) else {
            return Err(ResolverError::new(
                ResolverErrorKind::Internal,
                format!("mounted symbol target scope {:?} does not exist", scope_id),
            ));
        };
        scope.symbols.push(symbol_id);
        scope
            .symbol_keys
            .entry(canonical_name)
            .or_default()
            .push(symbol_id);

        Ok(symbol_id)
    }
}

fn remap_loaded_namespace(
    namespace: &str,
    foreign_package_name: &str,
    mounted_root: &str,
) -> String {
    if namespace == foreign_package_name {
        mounted_root.to_string()
    } else if let Some(suffix) = namespace.strip_prefix(&format!("{foreign_package_name}::")) {
        format!("{mounted_root}::{suffix}")
    } else {
        namespace.to_string()
    }
}

fn exported_symbol_scopes(program: &ResolvedProgram) -> Vec<(ScopeId, String, Vec<SymbolId>)> {
    let mut scopes = program
        .scopes
        .iter_with_ids()
        .filter_map(|(scope_id, scope)| {
            namespace_for_export_scope(&scope.kind)
                .map(|namespace| (scope_id, namespace, scope.symbols.clone()))
        })
        .collect::<Vec<_>>();
    scopes.sort_by_key(|(_, namespace, _)| namespace.matches("::").count());
    scopes
}

fn namespace_for_export_scope(kind: &ScopeKind) -> Option<String> {
    match kind {
        ScopeKind::ProgramRoot { package } => Some(package.clone()),
        ScopeKind::NamespaceRoot { namespace } => Some(namespace.clone()),
        _ => None,
    }
}

pub(crate) fn canonical_namespace_key(namespace: &str) -> String {
    namespace
        .split("::")
        .map(fol_types::canonical_identifier_key)
        .collect::<Vec<_>>()
        .join("::")
}

fn ensure_namespace_scope(
    scopes: &mut IdTable<ScopeId, ResolvedScope>,
    namespace_scopes: &mut BTreeMap<String, ScopeId>,
    program_scope: ScopeId,
    package: &str,
    namespace: &str,
) -> ScopeId {
    let target_key = canonical_namespace_key(namespace);
    if let Some(scope_id) = namespace_scopes.get(&target_key) {
        return *scope_id;
    }

    let mut parent_scope = program_scope;
    let mut current_namespace = package.to_string();

    for segment in namespace.split("::").skip(1) {
        current_namespace.push_str("::");
        current_namespace.push_str(segment);
        let current_key = canonical_namespace_key(&current_namespace);

        if let Some(scope_id) = namespace_scopes.get(&current_key) {
            parent_scope = *scope_id;
            continue;
        }

        let scope_id = scopes.push(ResolvedScope {
            id: ScopeId(0),
            kind: ScopeKind::NamespaceRoot {
                namespace: current_namespace.clone(),
            },
            parent: Some(parent_scope),
            source_unit: None,
            symbols: Vec::new(),
            symbol_keys: BTreeMap::new(),
        });
        if let Some(scope) = scopes.get_mut(scope_id) {
            scope.id = scope_id;
        }
        namespace_scopes.insert(current_key, scope_id);
        parent_scope = scope_id;
    }

    parent_scope
}

#[cfg(test)]
mod tests {
    use super::ResolvedProgram;
    use fol_parser::ast::{ParsedPackage, ParsedSourceUnit, ParsedSourceUnitKind, SyntaxIndex};

    #[test]
    fn resolved_program_keeps_build_source_unit_kinds() {
        let syntax = ParsedPackage {
            package: "demo".to_string(),
            source_units: vec![
                ParsedSourceUnit {
                    path: "build.fol".to_string(),
                    package: "demo".to_string(),
                    namespace: "demo".to_string(),
                    kind: ParsedSourceUnitKind::Build,
                    items: Vec::new(),
                },
                ParsedSourceUnit {
                    path: "src/main.fol".to_string(),
                    package: "demo".to_string(),
                    namespace: "demo::src".to_string(),
                    kind: ParsedSourceUnitKind::Ordinary,
                    items: Vec::new(),
                },
            ],
            syntax_index: SyntaxIndex::default(),
        };

        let resolved = ResolvedProgram::new(syntax);

        assert_eq!(resolved.build_source_units().count(), 1);
        assert_eq!(resolved.ordinary_source_units().count(), 1);
        assert_eq!(
            resolved
                .source_unit(crate::SourceUnitId(0))
                .map(|unit| unit.kind),
            Some(ParsedSourceUnitKind::Build)
        );
        assert_eq!(
            resolved
                .source_unit(crate::SourceUnitId(1))
                .map(|unit| unit.kind),
            Some(ParsedSourceUnitKind::Ordinary)
        );
    }
}
