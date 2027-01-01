use crate::type_facts::{Fact, TypeFacts};
use crate::{
    ids::{LoweredGlobalId, LoweredPackageId, LoweredRoutineId, LoweredTypeId},
    types::LoweredTypeTable,
};
use fol_parser::ast::StandardKind;
use fol_parser::ast::SyntaxOrigin;
use fol_resolver::{MountedSymbolProvenance, PackageIdentity, SourceUnitId, SymbolId};
use fol_typecheck::CheckedTypeId;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LoweredSourceSymbol {
    Package(LoweredPackageId),
    Global(LoweredGlobalId),
    Routine(LoweredRoutineId),
    Type(LoweredTypeId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredSourceMapEntry {
    pub symbol: LoweredSourceSymbol,
    pub origin: SyntaxOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredEntryCandidate {
    pub package_identity: PackageIdentity,
    pub routine_id: LoweredRoutineId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredRecoverableAbi {
    TaggedResultObject {
        tag_type: LoweredTypeId,
        success_tag: String,
        error_tag: String,
        success_slot: String,
        error_slot: String,
    },
}

impl LoweredRecoverableAbi {
    pub fn v1(tag_type: LoweredTypeId) -> Self {
        Self::TaggedResultObject {
            tag_type,
            success_tag: "ok".to_string(),
            error_tag: "err".to_string(),
            success_slot: "value".to_string(),
            error_slot: "error".to_string(),
        }
    }

    pub fn success_runtime_meaning(&self) -> String {
        match self {
            Self::TaggedResultObject {
                success_tag,
                success_slot,
                ..
            } => format!(
                "success => tag='{success_tag}' and the recoverable payload lives in slot '{success_slot}'"
            ),
        }
    }

    pub fn failure_runtime_meaning(&self) -> String {
        match self {
            Self::TaggedResultObject {
                error_tag,
                error_slot,
                ..
            } => format!(
                "failure => tag='{error_tag}' and the reported payload lives in slot '{error_slot}'"
            ),
        }
    }

    pub fn propagation_runtime_meaning(&self) -> String {
        match self {
            Self::TaggedResultObject {
                error_tag,
                error_slot,
                ..
            } => format!(
                "propagation => forward tag='{error_tag}' and slot '{error_slot}' into the caller result object"
            ),
        }
    }

    pub fn panic_runtime_meaning(&self) -> &'static str {
        "panic => abort control flow without constructing a recoverable result object"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredExportMount {
    pub source_namespace: String,
    pub mounted_namespace_suffix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredFieldLayout {
    pub name: String,
    pub type_id: LoweredTypeId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredVariantLayout {
    pub name: String,
    pub payload_type: Option<LoweredTypeId>,
    /// The stable tag this variant carries.
    ///
    /// Explicit rather than positional: inserting a variant would otherwise
    /// renumber every variant after it, silently changing the meaning of a
    /// value already written to a file or sent over a wire.
    pub discriminant: i64,
    /// Whether the tag was written down rather than taken from the position.
    pub explicit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredTypeDeclKind {
    Alias { target_type: LoweredTypeId },
    Record { fields: Vec<LoweredFieldLayout> },
    Entry { variants: Vec<LoweredVariantLayout> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredTypeDecl {
    pub symbol_id: SymbolId,
    pub source_unit_id: SourceUnitId,
    pub name: String,
    pub runtime_type: LoweredTypeId,
    pub kind: LoweredTypeDeclKind,
}

/// A generic record declaration, `typ Box(T): rec`, over its generic
/// parameters. Only its instances reach the backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredGenericType {
    pub decl: LoweredTypeDecl,
    pub generics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredStandardRoutine {
    pub symbol_id: SymbolId,
    pub name: String,
    pub params: Vec<LoweredTypeId>,
    pub return_type: Option<LoweredTypeId>,
    pub error_type: Option<LoweredTypeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredStandard {
    pub symbol_id: SymbolId,
    pub name: String,
    pub source_unit_id: SourceUnitId,
    pub scope_id: fol_resolver::ScopeId,
    pub kind: StandardKind,
    pub required_routines: Vec<LoweredStandardRoutine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredConformance {
    pub type_symbol_id: SymbolId,
    pub standard_symbol_ids: Vec<SymbolId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredGlobal {
    pub id: LoweredGlobalId,
    pub symbol_id: SymbolId,
    pub source_unit_id: SourceUnitId,
    pub name: String,
    pub type_id: LoweredTypeId,
    pub mutable: bool,
    /// The declared literal initializer. Global reads materialize through it,
    /// so a `con LIMIT: int = 9` reads 9 rather than the type default.
    pub initializer: Option<LoweredGlobalInit>,
}

/// A global's compile-time initializer: a scalar literal, or a record or entry
/// of literals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredGlobalInit {
    Operand(crate::control::LoweredOperand),
    Record {
        fields: Vec<(String, LoweredGlobalInit)>,
    },
    Entry {
        variant: String,
        payload: Option<Box<LoweredGlobalInit>>,
    },
    /// The value inside an `opt` or `err`.
    Shell(Box<LoweredGlobalInit>),
    /// Initialized from another global constant (possibly cross-package).
    /// Rendering chains the referenced global's lazy load; constant cycles
    /// are pathological and deadlock the OnceLock at startup.
    GlobalRef {
        package: fol_resolver::PackageIdentity,
        symbol: SymbolId,
    },
    /// A relation literal of scalar literals, one operand per column.
    Relation {
        tuples: Vec<Vec<crate::control::LoweredOperand>>,
    },
}

/// A package's relation table: the checked rule IR, its components in
/// evaluation order, and the clause plans the backend emits Rust for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredLogic {
    pub program: fol_logic::CheckedProgram,
    pub strata: Vec<LoweredLogicStratum>,
    /// The routine each clause-callable function (`FunId`) lowers to.
    pub functions: Vec<LoweredRoutineId>,
    /// The namespace each relation (`RelId`) is declared in, `::`-separated.
    pub namespaces: Vec<String>,
    /// The dependency relation each imported relation reads.
    pub imports: BTreeMap<fol_logic::RelId, LoweredLogicImport>,
}

/// A relation of a dependency that a rule reads: the dependency, and the
/// relation in its table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredLogicImport {
    pub package: PackageIdentity,
    pub relation: fol_logic::RelId,
    /// The relation is a rule set, not a fact base.
    pub rules: bool,
}

/// One component of rule sets, evaluated to a fixpoint as a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredLogicStratum {
    /// Index into `CheckedProgram::components`.
    pub component: usize,
    pub stratum: usize,
    pub relations: Vec<fol_logic::RelId>,
    pub recursive: bool,
    /// No member takes relation parameters, so the component is computed once
    /// per process.
    pub cached: bool,
    /// The full plan of every clause without a recursive goal, then one delta
    /// plan per recursive goal of every other clause.
    pub plans: Vec<fol_logic::plan::ClausePlan>,
}

impl LoweredLogicStratum {
    pub fn new(checked: &fol_logic::CheckedProgram, component: usize) -> Self {
        let members = &checked.components()[component];
        let mut plans = Vec::new();
        for relation in &members.relations {
            let clauses = checked
                .program()
                .relation(*relation)
                .rules()
                .map_or(0, |rules| rules.clauses.len());
            for clause in 0..clauses {
                let recursive = checked.recursive_goals(*relation, clause);
                if recursive.is_empty() {
                    plans.push(checked.plan(*relation, clause, None));
                } else {
                    for delta in recursive {
                        plans.push(checked.plan(*relation, clause, Some(delta)));
                    }
                }
            }
        }
        let cached = members
            .relations
            .iter()
            .all(|relation| checked.program().relation(*relation).params().is_empty());
        Self {
            component,
            stratum: members.stratum,
            relations: members.relations.clone(),
            recursive: members.recursive,
            cached,
            plans,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredSourceUnit {
    pub source_unit_id: SourceUnitId,
    pub path: String,
    pub package: String,
    pub namespace: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredSymbolOwnership {
    pub symbol_id: SymbolId,
    pub source_unit_id: SourceUnitId,
    pub owning_package: PackageIdentity,
    pub mounted_from: Option<MountedSymbolProvenance>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoweredSourceMap {
    entries: Vec<LoweredSourceMapEntry>,
}

impl LoweredSourceMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[LoweredSourceMapEntry] {
        &self.entries
    }

    pub fn push(&mut self, entry: LoweredSourceMapEntry) {
        self.entries.push(entry);
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredPackage {
    pub id: LoweredPackageId,
    pub identity: PackageIdentity,
    pub globals: Vec<LoweredGlobalId>,
    pub routines: Vec<LoweredRoutineId>,
    pub types: Vec<LoweredTypeId>,
    pub exports: Vec<LoweredExportMount>,
    pub source_units: Vec<LoweredSourceUnit>,
    pub symbol_ownership: BTreeMap<SymbolId, LoweredSymbolOwnership>,
    pub checked_type_map: BTreeMap<CheckedTypeId, LoweredTypeId>,
    pub routine_signatures: BTreeMap<SymbolId, LoweredTypeId>,
    pub standards: BTreeMap<SymbolId, LoweredStandard>,
    pub conformances: BTreeMap<SymbolId, LoweredConformance>,
    pub type_decls: BTreeMap<SymbolId, LoweredTypeDecl>,
    pub global_decls: BTreeMap<LoweredGlobalId, LoweredGlobal>,
    pub routine_decls: BTreeMap<LoweredRoutineId, crate::LoweredRoutine>,
    /// The relation table, when the package declares an exec `log`.
    pub logic: Option<LoweredLogic>,
    /// Generic record declarations, by type symbol.
    pub generic_types: BTreeMap<SymbolId, LoweredGenericType>,
    /// The generic routines that monomorphization replaced by their instances
    /// in `routine_decls`; each instance keeps its template's symbol.
    pub generic_routines: BTreeMap<LoweredRoutineId, crate::LoweredRoutine>,
}

impl LoweredPackage {
    fn copied(&self) -> Self {
        const LEAST_INSTRUCTIONS: usize = 4_000;
        let routine_decls = fol_stack::map_weighed(
            self.routine_decls.iter().collect(),
            LEAST_INSTRUCTIONS,
            |(_, routine)| 1 + routine.instructions.len(),
            |(id, routine)| (*id, routine.clone()),
        );
        Self {
            id: self.id,
            identity: self.identity.clone(),
            globals: self.globals.clone(),
            routines: self.routines.clone(),
            types: self.types.clone(),
            exports: self.exports.clone(),
            source_units: self.source_units.clone(),
            symbol_ownership: self.symbol_ownership.clone(),
            checked_type_map: self.checked_type_map.clone(),
            routine_signatures: self.routine_signatures.clone(),
            standards: self.standards.clone(),
            conformances: self.conformances.clone(),
            type_decls: self.type_decls.clone(),
            global_decls: self.global_decls.clone(),
            routine_decls: routine_decls.into_iter().collect(),
            logic: self.logic.clone(),
            generic_types: self.generic_types.clone(),
            generic_routines: self.generic_routines.clone(),
        }
    }

    pub fn new(id: LoweredPackageId, identity: PackageIdentity) -> Self {
        Self {
            id,
            identity,
            globals: Vec::new(),
            routines: Vec::new(),
            types: Vec::new(),
            exports: Vec::new(),
            source_units: Vec::new(),
            symbol_ownership: BTreeMap::new(),
            checked_type_map: BTreeMap::new(),
            routine_signatures: BTreeMap::new(),
            standards: BTreeMap::new(),
            conformances: BTreeMap::new(),
            type_decls: BTreeMap::new(),
            global_decls: BTreeMap::new(),
            routine_decls: BTreeMap::new(),
            logic: None,
            generic_types: BTreeMap::new(),
            generic_routines: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredWorkspace {
    entry_identity: PackageIdentity,
    packages: BTreeMap<PackageIdentity, LoweredPackage>,
    entry_candidates: Vec<LoweredEntryCandidate>,
    type_table: LoweredTypeTable,
    source_map: LoweredSourceMap,
    recoverable_abi: LoweredRecoverableAbi,
    pointer_width: u16,
    foreign_record_decls: BTreeMap<LoweredTypeId, (PackageIdentity, SymbolId)>,
    copy_cache: TypeFacts,
}

impl LoweredWorkspace {
    pub fn new(
        entry_identity: PackageIdentity,
        packages: BTreeMap<PackageIdentity, LoweredPackage>,
        entry_candidates: Vec<LoweredEntryCandidate>,
        type_table: LoweredTypeTable,
        source_map: LoweredSourceMap,
        recoverable_abi: LoweredRecoverableAbi,
    ) -> Self {
        let copy_cache = TypeFacts::for_types(type_table.len());
        let mut foreign_record_decls = BTreeMap::new();
        for (pkg_id, pkg) in &packages {
            for (&sym_id, decl) in &pkg.type_decls {
                if matches!(
                    type_table.get(decl.runtime_type),
                    Some(crate::LoweredType::ForeignRecord { .. })
                ) {
                    foreign_record_decls
                        .entry(decl.runtime_type)
                        .or_insert_with(|| (pkg_id.clone(), sym_id));
                }
            }
        }
        Self {
            entry_identity,
            packages,
            entry_candidates,
            type_table,
            source_map,
            recoverable_abi,
            pointer_width: fol_types::IntWidth::DEFAULT_POINTER_WIDTH,
            foreign_record_decls,
            copy_cache,
        }
    }

    pub fn foreign_record_decl(&self, type_id: LoweredTypeId) -> Option<&LoweredTypeDecl> {
        let (pkg_id, sym_id) = self.foreign_record_decls.get(&type_id)?;
        self.packages.get(pkg_id)?.type_decls.get(sym_id)
    }

    pub fn cached_type_is_copy(&self, type_id: LoweredTypeId) -> Option<bool> {
        self.copy_cache.known(type_id, Fact::Copies)
    }

    pub fn cache_type_is_copy(&self, type_id: LoweredTypeId, value: bool) {
        self.copy_cache.note(type_id, Fact::Copies, value);
    }

    pub fn pointer_width(&self) -> u16 {
        self.pointer_width
    }

    pub fn with_pointer_width(mut self, pointer_width: u16) -> Self {
        self.pointer_width = pointer_width;
        self
    }

    pub fn entry_identity(&self) -> &PackageIdentity {
        &self.entry_identity
    }

    pub fn entry_package(&self) -> &LoweredPackage {
        self.packages
            .get(&self.entry_identity)
            .expect("lowered workspace should retain its entry package")
    }

    pub fn package(&self, identity: &PackageIdentity) -> Option<&LoweredPackage> {
        self.packages.get(identity)
    }

    pub fn packages(&self) -> impl Iterator<Item = &LoweredPackage> {
        self.packages.values()
    }

    pub fn packages_mut(&mut self) -> impl Iterator<Item = &mut LoweredPackage> {
        self.packages.values_mut()
    }

    pub fn package_count(&self) -> usize {
        self.packages.len()
    }

    pub fn entry_candidates(&self) -> &[LoweredEntryCandidate] {
        &self.entry_candidates
    }

    pub fn with_entry_candidates(mut self, entry_candidates: Vec<LoweredEntryCandidate>) -> Self {
        self.entry_candidates = entry_candidates;
        self
    }

    /// A copy whose routines are copied on several threads.
    pub fn copied(&self) -> Self {
        Self {
            entry_identity: self.entry_identity.clone(),
            packages: self
                .packages
                .iter()
                .map(|(identity, package)| (identity.clone(), package.copied()))
                .collect(),
            entry_candidates: self.entry_candidates.clone(),
            type_table: self.type_table.clone(),
            source_map: self.source_map.clone(),
            recoverable_abi: self.recoverable_abi.clone(),
            pointer_width: self.pointer_width,
            foreign_record_decls: self.foreign_record_decls.clone(),
            copy_cache: TypeFacts::for_types(self.type_table.len()),
        }
    }

    pub fn type_table(&self) -> &LoweredTypeTable {
        &self.type_table
    }

    pub fn type_table_mut(&mut self) -> &mut LoweredTypeTable {
        &mut self.type_table
    }

    pub fn source_map(&self) -> &LoweredSourceMap {
        &self.source_map
    }

    pub fn recoverable_abi(&self) -> &LoweredRecoverableAbi {
        &self.recoverable_abi
    }

    /// The name of a source that messages show: its path from the root of the
    /// package, after the name of a package that is not the program's own.
    pub fn shown_file(&self, file: &str) -> String {
        let path = std::path::Path::new(file);
        let inside = self.packages().filter_map(|package| {
            let root = &package.identity.canonical_root;
            let rest = path.strip_prefix(root).ok()?;
            Some((root.len(), &package.identity, rest.display().to_string()))
        });
        match inside.max_by_key(|(length, _, _)| *length) {
            Some((_, package, rest)) if *package == self.entry_package().identity => rest,
            Some((_, package, rest)) => format!("{}/{rest}", package.display_name),
            None => path.file_name().map_or_else(
                || file.to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
        }
    }

    /// What the types mean that stand only for a declaration.
    pub(crate) fn named_targets(&self) -> BTreeMap<LoweredTypeId, LoweredTypeId> {
        crate::finalize::named_targets(&self.packages, &self.type_table)
    }

    /// Monomorphizes every remaining generic routine into concrete clones and
    /// moves uninstantiated generic templates into `package.generic_routines`.
    pub fn monomorphize_all_generics(&self) -> crate::LoweringResult<Self> {
        let mut packages = self.packages.clone();
        let mut type_table = self.type_table.clone();
        let finished: std::collections::BTreeSet<_> = packages
            .values()
            .flat_map(|package| package.routine_decls.keys().copied())
            .collect();
        crate::mono::monomorphize_all_generic_routines(&mut packages, &mut type_table)?;
        crate::mono::refuse_losing_routines(&packages, &type_table, &finished)?;
        let mut next_routine_index = packages
            .values()
            .flat_map(|package| {
                package
                    .routine_decls
                    .keys()
                    .chain(package.generic_routines.keys())
            })
            .map(|id| id.0 + 1)
            .max()
            .unwrap_or(0);
        crate::finalize::insert_finalizers(
            &mut packages,
            &mut type_table,
            &mut next_routine_index,
            &finished,
            &|_| None,
        )?;
        crate::session::prune_unused_synthetic_type_decls(&mut packages, &type_table);
        let result = Self::new(
            self.entry_identity.clone(),
            packages,
            self.entry_candidates.clone(),
            type_table,
            self.source_map.clone(),
            self.recoverable_abi.clone(),
        )
        .with_pointer_width(self.pointer_width);
        crate::verify::verify_workspace(&result)?;
        Ok(result)
    }

    /// Marks arithmetic, division, and indexed access instructions as proven
    /// fault-free inside routines that are total, each by the theorem named
    /// beside it.
    pub fn mark_proven_safe_routines(
        &mut self,
        verified_total: &std::collections::BTreeMap<String, String>,
    ) {
        if verified_total.is_empty() {
            return;
        }
        let mut matched: Vec<(PackageIdentity, LoweredRoutineId, &str)> = Vec::new();
        for (pkg_id, pkg) in &self.packages {
            for (&routine_id, routine) in &pkg.routine_decls {
                if routine.asm_spec.is_some() {
                    continue;
                }
                let Some(path) = self.routine_fol_path(pkg, routine) else {
                    continue;
                };
                if let Some(theorem) = verified_total.get(&path) {
                    matched.push((pkg_id.clone(), routine_id, theorem));
                }
            }
        }
        for (pkg_id, routine_id, theorem) in matched {
            if let Some(routine) = self
                .packages
                .get_mut(&pkg_id)
                .and_then(|pkg| pkg.routine_decls.get_mut(&routine_id))
            {
                Self::populate_proven_safe_instrs(routine, theorem);
            }
        }
    }

    /// The theorems that instructions name as the reason to have no check, each
    /// with a routine that relies on it.
    pub fn theorems_relied_on(&self) -> std::collections::BTreeMap<&str, &str> {
        let routines = self.packages.values().flat_map(|pkg| &pkg.routine_decls);
        let mut found = std::collections::BTreeMap::new();
        for (_, routine) in routines {
            for witness in routine.proven_safe_instrs.values() {
                if let crate::Witness::Theorem(path) = witness {
                    found.entry(&**path).or_insert(routine.name.as_str());
                }
            }
        }
        found
    }

    /// Marks unconditionally total routines as proven safe AND clones guarded
    /// (`req`-preconditioned) verified routines into unchecked `__fol_verified`
    /// entry points invoked strictly from kernel-verified call sites.
    pub fn mark_proven_safe_workspace(
        &mut self,
        verified_total: &std::collections::BTreeMap<String, String>,
        verified_guarded: &std::collections::BTreeMap<String, String>,
        verified_call_sites: &std::collections::BTreeMap<
            String,
            std::collections::BTreeSet<crate::LoweredInstrId>,
        >,
    ) {
        self.mark_proven_safe_routines(verified_total);
        if verified_guarded.is_empty() || verified_call_sites.is_empty() {
            return;
        }

        let mut path_to_loc: std::collections::BTreeMap<
            String,
            (PackageIdentity, LoweredRoutineId),
        > = std::collections::BTreeMap::new();
        let mut guarded_ids: std::collections::BTreeMap<
            LoweredRoutineId,
            (PackageIdentity, String),
        > = std::collections::BTreeMap::new();
        let mut next_id = 0usize;
        for (pkg_id, pkg) in &self.packages {
            for (&rid, routine) in &pkg.routine_decls {
                next_id = next_id.max(rid.0 + 1);
                if routine.asm_spec.is_some() {
                    continue;
                }
                if let Some(path) = self.routine_fol_path(pkg, routine) {
                    if verified_guarded.contains_key(&path) {
                        guarded_ids.insert(rid, (pkg_id.clone(), path.clone()));
                    }
                    path_to_loc.insert(path, (pkg_id.clone(), rid));
                }
            }
        }

        // Only clone guarded routines actually reached by at least one verified call site.
        let mut needed_callees: std::collections::BTreeSet<LoweredRoutineId> =
            std::collections::BTreeSet::new();
        for (caller_path, instr_ids) in verified_call_sites {
            let Some((pkg_id, caller_id)) = path_to_loc.get(caller_path) else {
                continue;
            };
            let Some(caller) = self
                .packages
                .get(pkg_id)
                .and_then(|p| p.routine_decls.get(caller_id))
            else {
                continue;
            };
            for instr in caller.instructions.iter() {
                if !instr_ids.contains(&instr.id) {
                    continue;
                }
                if let crate::control::LoweredInstrKind::Call { callee, .. } = &instr.kind {
                    if guarded_ids.contains_key(callee) {
                        needed_callees.insert(*callee);
                    }
                }
            }
        }
        if needed_callees.is_empty() {
            return;
        }

        let mut verified_clones: std::collections::BTreeMap<
            LoweredRoutineId,
            (PackageIdentity, LoweredRoutineId),
        > = std::collections::BTreeMap::new();
        for orig_id in needed_callees {
            let Some((pkg_id, path)) = guarded_ids.get(&orig_id) else {
                continue;
            };
            let Some(mut clone) = self
                .packages
                .get(pkg_id)
                .and_then(|p| p.routine_decls.get(&orig_id))
                .cloned()
            else {
                continue;
            };
            let clone_id = LoweredRoutineId(next_id);
            next_id += 1;
            clone.id = clone_id;
            clone.name = format!("{}__fol_verified", clone.name);
            clone.symbol_id = None;
            clone.key = None;
            Self::populate_proven_safe_instrs(&mut clone, &verified_guarded[path]);
            if let Some(pkg) = self.packages.get_mut(pkg_id) {
                pkg.routine_decls.insert(clone_id, clone);
                verified_clones.insert(orig_id, (pkg_id.clone(), clone_id));
            }
        }

        for (caller_path, instr_ids) in verified_call_sites {
            let Some((caller_pkg_id, orig_caller_id)) = path_to_loc.get(caller_path).cloned()
            else {
                continue;
            };
            // Guarded callers only dispatch to unchecked callees inside their own
            // `__fol_verified` clone so unverified callers remain fully checked.
            let target_caller_id = if verified_guarded.contains_key(caller_path) {
                match verified_clones.get(&orig_caller_id) {
                    Some((_, clone_id)) => *clone_id,
                    None => continue,
                }
            } else {
                orig_caller_id
            };
            let Some(routine) = self
                .packages
                .get_mut(&caller_pkg_id)
                .and_then(|p| p.routine_decls.get_mut(&target_caller_id))
            else {
                continue;
            };
            for instr in routine.instructions.iter_mut() {
                if !instr_ids.contains(&instr.id) {
                    continue;
                }
                if let crate::control::LoweredInstrKind::Call { callee, .. } = &mut instr.kind {
                    if let Some((_, clone_id)) = verified_clones.get(callee) {
                        *callee = *clone_id;
                    }
                }
            }
        }
    }

    fn populate_proven_safe_instrs(routine: &mut crate::LoweredRoutine, theorem: &str) {
        let theorem: std::sync::Arc<str> = theorem.into();
        for instr in routine.instructions.iter() {
            let is_safe_target = match &instr.kind {
                crate::control::LoweredInstrKind::BinaryOp {
                    op:
                        crate::control::LoweredBinaryOp::Add
                        | crate::control::LoweredBinaryOp::Sub
                        | crate::control::LoweredBinaryOp::Mul
                        | crate::control::LoweredBinaryOp::Div
                        | crate::control::LoweredBinaryOp::Mod,
                    ..
                }
                | crate::control::LoweredInstrKind::IndexAccess { .. }
                | crate::control::LoweredInstrKind::StoreIndex { .. } => true,
                crate::control::LoweredInstrKind::ReadPlace { path, .. }
                | crate::control::LoweredInstrKind::StoreField { path, .. }
                | crate::control::LoweredInstrKind::LengthOfPlace { path, .. } => path
                    .iter()
                    .any(|step| matches!(step, crate::control::LoweredPlaceProj::Index(_))),
                _ => false,
            };
            if is_safe_target {
                let witness = crate::Witness::Theorem(theorem.clone());
                routine.proven_safe_instrs.insert(instr.id, witness);
            }
        }
    }

    /// Clones every `asm` routine that has a `fallback` body into a sibling
    /// pure-FOL routine (`asm_spec = None`) so differential verifiers can call
    /// both implementations in one program. The clones' ids are new to every
    /// package.
    pub fn clone_asm_fallbacks_for_verification(
        &mut self,
    ) -> Vec<(PackageIdentity, LoweredRoutineId, LoweredRoutineId)> {
        let mut pairs = Vec::new();
        let mut next_idx = self
            .packages
            .values()
            .flat_map(|pkg| pkg.routine_decls.keys().chain(pkg.generic_routines.keys()))
            .map(|id| id.0 + 1)
            .max()
            .unwrap_or(0);
        for (pkg_id, pkg) in &mut self.packages {
            let candidates: Vec<(LoweredRoutineId, crate::LoweredRoutine)> = pkg
                .routine_decls
                .iter()
                .filter(|(_, r)| r.asm_spec.as_ref().is_some_and(|s| s.has_fallback))
                .map(|(&id, r)| (id, r.clone()))
                .collect();
            for (asm_id, mut fb) in candidates {
                let fb_id = LoweredRoutineId(next_idx);
                next_idx += 1;
                fb.id = fb_id;
                fb.name = format!("{}__fol_verify_fallback", fb.name);
                fb.symbol_id = None;
                fb.key = None;
                fb.asm_spec = None;
                pkg.routine_decls.insert(fb_id, fb);
                pairs.push((pkg_id.clone(), asm_id, fb_id));
            }
        }
        pairs
    }

    /// The paths that routines at different places share, such as hidden ones of
    /// two files. Such a path says nothing of any of them.
    pub fn shared_routine_paths(&self) -> std::collections::BTreeSet<String> {
        let mut places = std::collections::BTreeMap::new();
        let mut shared = std::collections::BTreeSet::new();
        for package in self.packages.values() {
            let generic = package.generic_routines.values();
            for routine in generic.chain(package.routine_decls.values()) {
                let Some(path) = self.routine_fol_path(package, routine) else {
                    continue;
                };
                let at = routine.declared_at.as_ref();
                let at = at.map(|at| (&at.file, at.line, at.column));
                match places.entry(path) {
                    std::collections::btree_map::Entry::Vacant(free) => {
                        free.insert(at);
                    }
                    std::collections::btree_map::Entry::Occupied(taken) if *taken.get() != at => {
                        shared.insert(taken.key().clone());
                    }
                    std::collections::btree_map::Entry::Occupied(_) => {}
                }
            }
        }
        shared
    }

    pub fn routine_fol_path(
        &self,
        pkg: &LoweredPackage,
        routine: &crate::LoweredRoutine,
    ) -> Option<String> {
        match routine.receiver_type {
            Some(ty) => Some(format!("{}::{}", self.type_fol_path(ty)?, routine.name)),
            None => {
                if let Some(sym) = routine.symbol_id {
                    if let Some(std_decl) = pkg
                        .standards
                        .values()
                        .find(|s| s.required_routines.iter().any(|q| q.symbol_id == sym))
                    {
                        let unit = pkg
                            .source_units
                            .iter()
                            .find(|u| u.source_unit_id == std_decl.source_unit_id)?;
                        let mut segs: Vec<&str> = unit
                            .namespace
                            .split("::")
                            .filter(|x| !x.is_empty())
                            .collect();
                        segs.extend([std_decl.name.as_str(), "default", routine.name.as_str()]);
                        return Some(segs.join("::"));
                    }
                }
                let su = routine.source_unit_id?;
                let unit = pkg.source_units.iter().find(|u| u.source_unit_id == su)?;
                if unit.namespace.is_empty() {
                    Some(routine.name.clone())
                } else {
                    Some(format!("{}::{}", unit.namespace, routine.name))
                }
            }
        }
    }

    fn decl_fol_path(pkg: &LoweredPackage, decl: &crate::LoweredTypeDecl) -> Option<String> {
        let unit = pkg
            .source_units
            .iter()
            .find(|u| u.source_unit_id == decl.source_unit_id)?;
        if unit.namespace.is_empty() {
            Some(decl.name.clone())
        } else {
            Some(format!("{}::{}", unit.namespace, decl.name))
        }
    }

    fn generic_record_decl(
        &self,
        ty: LoweredTypeId,
    ) -> Option<(&LoweredPackage, &crate::LoweredGenericType)> {
        let own: Vec<_> = self
            .packages()
            .flat_map(|p| {
                p.generic_types
                    .values()
                    .filter(|g| g.decl.runtime_type == ty)
                    .map(move |g| (p, g))
            })
            .collect();
        if let [one] = own.as_slice() {
            return Some(*one);
        }
        let crate::types::LoweredType::Record {
            nominal: Some(n),
            fields,
            ..
        } = self.type_table.get(ty)?
        else {
            return None;
        };
        let (root, declaration, short) = crate::split_nominal(n)?;
        let p = self
            .packages()
            .find(|p| p.identity.canonical_root.as_str() == root)?;
        let g = p.generic_types.values().find(|g| {
            g.decl.name == short
                && declaration.is_none_or(|symbol| g.decl.symbol_id == symbol)
                && match &g.decl.kind {
                    crate::LoweredTypeDeclKind::Record { fields: fs } => {
                        fs.len() == fields.len() && fs.iter().all(|f| fields.contains_key(&f.name))
                    }
                    _ => false,
                }
        })?;
        Some((p, g))
    }

    fn type_has_generic(table: &LoweredTypeTable, ty: LoweredTypeId) -> bool {
        fn walk(
            table: &LoweredTypeTable,
            ty: LoweredTypeId,
            seen: &mut std::collections::BTreeSet<LoweredTypeId>,
        ) -> bool {
            if !seen.insert(ty) {
                return false;
            }
            let Some(kind) = table.get(ty).cloned() else {
                return false;
            };
            match kind {
                crate::types::LoweredType::GenericParameter { .. } => true,
                crate::types::LoweredType::Optional { inner }
                | crate::types::LoweredType::Owned { inner }
                | crate::types::LoweredType::Borrowed { inner, .. } => walk(table, inner, seen),
                crate::types::LoweredType::Vector { element_type }
                | crate::types::LoweredType::Sequence { element_type }
                | crate::types::LoweredType::Array { element_type, .. } => {
                    walk(table, element_type, seen)
                }
                crate::types::LoweredType::Error { inner } => {
                    inner.is_some_and(|i| walk(table, i, seen))
                }
                crate::types::LoweredType::Record { fields, .. } => {
                    let args = table.record_instance_args(ty).unwrap_or(&[]).to_vec();
                    fields
                        .values()
                        .chain(args.iter())
                        .any(|&f| walk(table, f, seen))
                }
                crate::types::LoweredType::Entry { variants, .. } => {
                    variants.values().flatten().any(|&v| walk(table, v, seen))
                }
                crate::types::LoweredType::Routine(r) => r
                    .params
                    .iter()
                    .copied()
                    .chain(r.return_type)
                    .chain(r.error_type)
                    .any(|x| walk(table, x, seen)),
                _ => false,
            }
        }
        walk(table, ty, &mut std::collections::BTreeSet::new())
    }

    fn type_fol_path(&self, ty: LoweredTypeId) -> Option<String> {
        if let Some((p, g)) = self.generic_record_decl(ty) {
            let base = Self::decl_fol_path(p, &g.decl)?;
            return match self.type_table.record_instance_args(ty) {
                Some(args)
                    if !args
                        .iter()
                        .any(|a| Self::type_has_generic(&self.type_table, *a)) =>
                {
                    let shown: Vec<String> = args
                        .iter()
                        .map(|a| self.type_table.render_type(*a))
                        .collect();
                    Some(format!("{base}[{}]", shown.join(", ")))
                }
                _ => Some(base),
            };
        }
        let (root, target) = match self.type_table.get(ty)? {
            crate::types::LoweredType::Owned { inner }
            | crate::types::LoweredType::Borrowed { inner, .. } => {
                return self.type_fol_path(*inner)
            }
            crate::types::LoweredType::Named {
                package, symbol, ..
            } => {
                let p = self.package(package)?;
                return Self::decl_fol_path(p, p.type_decls.get(symbol)?);
            }
            crate::types::LoweredType::Record {
                nominal: Some(n), ..
            }
            | crate::types::LoweredType::Entry {
                nominal: Some(n), ..
            } => (crate::split_nominal(n).map(|(r, ..)| r.to_string()), ty),
            crate::types::LoweredType::Entry { .. } => (None, ty),
            _ => return None,
        };
        let mut fallback = None;
        for p in self.packages() {
            for d in p.type_decls.values().filter(|d| d.runtime_type == target) {
                if root.as_deref() == Some(p.identity.canonical_root.as_str()) {
                    return Self::decl_fol_path(p, d);
                }
                fallback = fallback.or_else(|| Self::decl_fol_path(p, d));
            }
        }
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LoweredEntryCandidate, LoweredPackage, LoweredRecoverableAbi, LoweredSourceMap,
        LoweredSourceUnit, LoweredWorkspace,
    };
    use crate::ids::{LoweredPackageId, LoweredRoutineId};
    use crate::types::{LoweredBuiltinType, LoweredTypeTable};
    use fol_resolver::{PackageIdentity, PackageSourceKind, SourceUnitId};
    use std::collections::BTreeMap;

    fn identity(name: &str, kind: PackageSourceKind) -> PackageIdentity {
        PackageIdentity {
            source_kind: kind,
            canonical_root: format!("/workspace/{name}"),
            display_name: name.to_string(),
        }
    }

    #[test]
    fn lowered_workspace_shell_keeps_entry_package_and_count() {
        let entry_identity = identity("app", PackageSourceKind::Entry);
        let shared_identity = identity("shared", PackageSourceKind::Local);

        let mut entry_package = LoweredPackage::new(LoweredPackageId(0), entry_identity.clone());
        entry_package.source_units.push(LoweredSourceUnit {
            source_unit_id: SourceUnitId(0),
            path: "app/main.fol".to_string(),
            package: "app".to_string(),
            namespace: "app".to_string(),
        });
        let mut packages = BTreeMap::new();
        packages.insert(entry_identity.clone(), entry_package);
        packages.insert(
            shared_identity.clone(),
            LoweredPackage::new(LoweredPackageId(1), shared_identity),
        );

        let mut type_table = LoweredTypeTable::new();
        let recoverable_abi =
            LoweredRecoverableAbi::v1(type_table.intern_builtin(LoweredBuiltinType::Bool));
        let workspace = LoweredWorkspace::new(
            entry_identity.clone(),
            packages,
            vec![LoweredEntryCandidate {
                package_identity: entry_identity.clone(),
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            type_table,
            LoweredSourceMap::default(),
            recoverable_abi,
        );

        assert_eq!(workspace.entry_identity(), &entry_identity);
        assert_eq!(workspace.entry_package().id, LoweredPackageId(0));
        assert_eq!(workspace.package_count(), 2);
        assert_eq!(workspace.entry_package().source_units.len(), 1);
        assert_eq!(workspace.entry_candidates().len(), 1);
        assert!(matches!(
            workspace.recoverable_abi(),
            LoweredRecoverableAbi::TaggedResultObject {
                success_tag,
                error_tag,
                success_slot,
                error_slot,
                ..
            } if success_tag == "ok"
                && error_tag == "err"
                && success_slot == "value"
                && error_slot == "error"
        ));
        assert_eq!(
            workspace.recoverable_abi().success_runtime_meaning(),
            "success => tag='ok' and the recoverable payload lives in slot 'value'"
        );
        assert_eq!(
            workspace.recoverable_abi().failure_runtime_meaning(),
            "failure => tag='err' and the reported payload lives in slot 'error'"
        );
    }

    #[test]
    fn lowered_source_map_shell_starts_empty() {
        let source_map = LoweredSourceMap::new();

        assert!(source_map.is_empty());
        assert!(source_map.entries().is_empty());
    }
}
