//! Whole-program name resolution for parsed FOL packages.
//!
//! Current scope:
//! - build a resolver-owned scope graph from `fol-parser` package output
//! - collect top-level declarations across package, namespace, and file scopes
//! - resolve plain and qualified value, call, type, and inquiry references
//! - expose imported exported names through plain lookup after supported imports
//! - resolve `use loc` imports against the loaded source set
//! - resolve dependency-rooted `use pkg` imports, including bundled std aliases
//! - permit explicit std-root overrides for development/testing
//! - resolve `use pkg` imports against installed `build.fol` package roots
//! - mount only `build.fol`-declared export roots for consumer-visible `pkg` imports
//! - keep file-private `hid` visibility inside the owning source unit only
//! - treat built-in `str` as a builtin instead of a user-defined type lookup
//! - report unresolved, duplicate, ambiguous, and unsupported-resolution errors
//! - preserve exact syntax origins for supported resolver diagnostics
//!
//! Non-goals for this crate:
//! - type checking or inference
//! - type-directed overload or member selection
//! - ownership/borrowing analysis
//! - runtime lowering or code generation

pub mod asm_import;
pub mod c_import;
pub mod collect;
pub mod errors;
pub mod ids;
pub mod imports;
pub mod inject;
mod loop_names;
pub mod model;
pub mod session;
pub mod traverse;

pub use c_import::{inject_c_import_namespaces, synthetic_source_path};
pub use errors::{ResolverError, ResolverErrorKind};
pub use fol_package::PreparedPackage;
pub use fol_parser::ast::ParsedSourceUnitKind;
pub use ids::{IdTable, ImportId, ReferenceId, ScopeId, SourceUnitId, SymbolId};
pub use inject::inject_build_stdlib_types;
pub use loop_names::{is_loop_segment, loop_segment};
pub use model::{
    ForeignConstantBinding, ForeignHandleBinding, ForeignRoutineBinding, MountedSymbolProvenance,
    ReferenceKind, ResolvedImport, ResolvedPackage, ResolvedProgram, ResolvedReference,
    ResolvedScope, ResolvedSourceUnit, ResolvedSymbol, ResolvedWorkspace, ScopeKind, SymbolKind,
};
pub use session::{PackageIdentity, PackageSourceKind, ResolverConfig, ResolverSession};
pub use traverse::closest_name;

pub type ResolverResult<T> = Result<T, Vec<ResolverError>>;

#[derive(Debug, Default)]
pub struct Resolver;

impl Resolver {
    /// Create a resolver instance for one package-resolution run.
    pub fn new() -> Self {
        Self
    }

    /// Resolve one parsed package into scopes, symbols, references, and imports.
    ///
    /// Single-package surface: it returns the entry package's `ResolvedProgram`
    /// directly. Consumers that need the dependency graph resolve a workspace
    /// instead and read the entry package out of `ResolvedWorkspace`.
    pub fn resolve_package(
        &mut self,
        syntax: fol_parser::ast::ParsedPackage,
    ) -> ResolverResult<ResolvedProgram> {
        ResolverSession::new().resolve_package(syntax)
    }

    /// Resolve one parsed package with an explicit resolver configuration.
    ///
    /// Single-package surface; see [`Resolver::resolve_package`].
    pub fn resolve_package_with_config(
        &mut self,
        syntax: fol_parser::ast::ParsedPackage,
        config: ResolverConfig,
    ) -> ResolverResult<ResolvedProgram> {
        ResolverSession::with_config(config).resolve_package(syntax)
    }

    /// Resolve one parsed package into a graph-aware semantic workspace.
    pub fn resolve_package_workspace(
        &mut self,
        syntax: fol_parser::ast::ParsedPackage,
    ) -> ResolverResult<ResolvedWorkspace> {
        ResolverSession::new().resolve_package_workspace(syntax)
    }

    /// Resolve one parsed package into a graph-aware semantic workspace with explicit config.
    pub fn resolve_package_workspace_with_config(
        &mut self,
        syntax: fol_parser::ast::ParsedPackage,
        config: ResolverConfig,
    ) -> ResolverResult<ResolvedWorkspace> {
        ResolverSession::with_config(config).resolve_package_workspace(syntax)
    }

    /// Resolve one fol-package prepared package with a fresh resolver session.
    ///
    /// Single-package surface; see [`Resolver::resolve_package`].
    pub fn resolve_prepared_package(
        &mut self,
        prepared: PreparedPackage,
    ) -> ResolverResult<ResolvedProgram> {
        ResolverSession::new().resolve_prepared_package(prepared)
    }

    /// Resolve one fol-package prepared package with an explicit resolver configuration.
    ///
    /// Single-package surface; see [`Resolver::resolve_package`].
    pub fn resolve_prepared_package_with_config(
        &mut self,
        prepared: PreparedPackage,
        config: ResolverConfig,
    ) -> ResolverResult<ResolvedProgram> {
        ResolverSession::with_config(config).resolve_prepared_package(prepared)
    }

    /// Resolve one fol-package prepared package into a graph-aware semantic workspace.
    pub fn resolve_prepared_workspace(
        &mut self,
        prepared: PreparedPackage,
    ) -> ResolverResult<ResolvedWorkspace> {
        ResolverSession::new().resolve_prepared_workspace(prepared)
    }

    /// Resolve one fol-package prepared package into a graph-aware semantic workspace with explicit config.
    pub fn resolve_prepared_workspace_with_config(
        &mut self,
        prepared: PreparedPackage,
        config: ResolverConfig,
    ) -> ResolverResult<ResolvedWorkspace> {
        ResolverSession::with_config(config).resolve_prepared_workspace(prepared)
    }
}

/// Resolve one parsed package with a fresh resolver instance.
pub fn resolve_package(syntax: fol_parser::ast::ParsedPackage) -> ResolverResult<ResolvedProgram> {
    Resolver::new().resolve_package(syntax)
}

/// Resolve one parsed package with an explicit resolver configuration.
pub fn resolve_package_with_config(
    syntax: fol_parser::ast::ParsedPackage,
    config: ResolverConfig,
) -> ResolverResult<ResolvedProgram> {
    Resolver::new().resolve_package_with_config(syntax, config)
}

/// Resolve one parsed package into a graph-aware semantic workspace with a fresh resolver instance.
pub fn resolve_package_workspace(
    syntax: fol_parser::ast::ParsedPackage,
) -> ResolverResult<ResolvedWorkspace> {
    Resolver::new().resolve_package_workspace(syntax)
}

/// Resolve one parsed package into a graph-aware semantic workspace with explicit config.
pub fn resolve_package_workspace_with_config(
    syntax: fol_parser::ast::ParsedPackage,
    config: ResolverConfig,
) -> ResolverResult<ResolvedWorkspace> {
    Resolver::new().resolve_package_workspace_with_config(syntax, config)
}

/// Resolve one fol-package prepared package with a fresh resolver instance.
pub fn resolve_prepared_package(prepared: PreparedPackage) -> ResolverResult<ResolvedProgram> {
    Resolver::new().resolve_prepared_package(prepared)
}

/// Resolve one fol-package prepared package with an explicit resolver configuration.
pub fn resolve_prepared_package_with_config(
    prepared: PreparedPackage,
    config: ResolverConfig,
) -> ResolverResult<ResolvedProgram> {
    Resolver::new().resolve_prepared_package_with_config(prepared, config)
}

/// Resolve one fol-package prepared package into a graph-aware semantic workspace with a fresh resolver instance.
pub fn resolve_prepared_workspace(prepared: PreparedPackage) -> ResolverResult<ResolvedWorkspace> {
    Resolver::new().resolve_prepared_workspace(prepared)
}

/// Resolve one fol-package prepared package into a graph-aware semantic workspace with explicit config.
pub fn resolve_prepared_workspace_with_config(
    prepared: PreparedPackage,
    config: ResolverConfig,
) -> ResolverResult<ResolvedWorkspace> {
    Resolver::new().resolve_prepared_workspace_with_config(prepared, config)
}

/// Resolves a workspace whose packages are parsed without the bodies that
/// `plan` leaves out.
pub fn resolve_planned_workspace(
    prepared: PreparedPackage,
    config: ResolverConfig,
    plan: std::sync::Arc<fol_parser::outline::BodyPlan>,
) -> ResolverResult<ResolvedWorkspace> {
    let mut session = ResolverSession::with_config(config);
    session.set_body_plan(plan);
    session.resolve_prepared_workspace(prepared)
}

#[cfg(test)]
mod tests {
    use super::{
        resolve_package, resolve_package_workspace, resolve_prepared_package,
        resolve_prepared_workspace,
    };
    use fol_package::PackageSession;
    use fol_parser::ast::{AstParser, ParsedPackage};
    use fol_stream::FileStream;

    fn parse_package(path: &str) -> ParsedPackage {
        let mut stream = FileStream::from_file(path).expect("Should open resolver smoke fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        parser
            .parse_package(&mut lexer)
            .expect("Resolver smoke fixture should parse as a package")
    }

    #[test]
    fn resolver_smoke_can_lower_a_parsed_package() {
        let resolved = resolve_package(parse_package("../../../test/parser/simple_var.fol"))
            .expect("Resolver foundation should lower parsed packages");

        assert_eq!(resolved.package_name(), "parser");
        assert_eq!(resolved.source_units.len(), 1);
        assert_eq!(resolved.syntax().source_units.len(), 1);
    }

    #[test]
    fn resolver_smoke_can_lower_a_prepared_package() {
        let session = PackageSession::new();
        let prepared = session
            .prepare_entry_package(parse_package("../../../test/parser/simple_var.fol"))
            .expect("Prepared-package smoke fixture should prepare");

        let resolved = resolve_prepared_package(prepared)
            .expect("Resolver foundation should lower prepared packages");

        assert_eq!(resolved.package_name(), "parser");
        assert_eq!(resolved.source_units.len(), 1);
    }

    #[test]
    fn resolver_smoke_can_lower_a_workspace_from_a_parsed_package() {
        let workspace =
            resolve_package_workspace(parse_package("../../../test/parser/simple_var.fol"))
                .expect("Resolver workspace should lower parsed packages");

        assert_eq!(workspace.package_count(), 1);
        assert_eq!(workspace.entry_program().package_name(), "parser");
        assert_eq!(workspace.entry_package().prepared.syntax.package, "parser");
    }

    #[test]
    fn resolver_smoke_can_lower_a_workspace_from_a_prepared_package() {
        let session = PackageSession::new();
        let prepared = session
            .prepare_entry_package(parse_package("../../../test/parser/simple_var.fol"))
            .expect("Prepared-package smoke fixture should prepare");

        let workspace = resolve_prepared_workspace(prepared)
            .expect("Resolver workspace should lower prepared packages");

        assert_eq!(workspace.package_count(), 1);
        assert_eq!(workspace.entry_program().package_name(), "parser");
    }

    fn parse_inline(pkg: &str, code: &str) -> ParsedPackage {
        let mut stream = FileStream::from_preloaded(vec![fol_stream::Source {
            call: "main.fol".to_string(),
            path: "main.fol".to_string(),
            data: code.to_string(),
            namespace: pkg.to_string(),
            package: pkg.to_string(),
        }])
        .expect("stream should build");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        parser.parse_package(&mut lexer).expect("code should parse")
    }

    #[test]
    fn duplicate_local_symbol_points_primary_at_second_decl_and_related_at_first() {
        let parsed = parse_inline(
            "demo",
            "fun[] f(): int = {\n    var x: int = 1;\n    var x: int = 2;\n    return x;\n};\n",
        );
        let errors = resolve_package(parsed).expect_err("duplicate local should fail");
        assert_eq!(errors[0].kind(), crate::ResolverErrorKind::DuplicateSymbol);
        let diagnostic = fol_diagnostics::ToDiagnostic::to_diagnostic(&errors[0]);
        let primary = diagnostic.primary_location().expect("primary location");
        assert_eq!(primary.line, 3);
        let secondary = diagnostic
            .labels
            .iter()
            .find(|l| l.kind == fol_diagnostics::DiagnosticLabelKind::Secondary)
            .expect("secondary first declaration label");
        assert_eq!(secondary.location.line, 2);
    }

    #[test]
    fn function_call_type_args_are_resolved() {
        let parsed = parse_inline(
            "demo",
            "fun[] id(T)(x: T): T = { return x; };\nfun[] main(): int = { return id::[Missing](1); };\n",
        );
        let errors = resolve_package(parsed).expect_err("unresolved type arg must fail");
        assert!(errors
            .iter()
            .any(|e| e.kind() == crate::ResolverErrorKind::UnresolvedName));
    }

    #[test]
    fn routine_contract_resolves_parameters_in_routine_scope() {
        let parsed = parse_inline("demo", "fun[req = n > 0] f(n: int): int = { return n; };\n");
        let resolved = resolve_package(parsed).expect("contract referencing parameter should pass");
        let param_refs: Vec<_> = resolved
            .all_references()
            .filter(|r| r.name == "n")
            .filter_map(|r| r.resolved.and_then(|id| resolved.symbol(id)))
            .filter(|s| s.kind == crate::SymbolKind::Parameter)
            .collect();
        assert!(
            param_refs.len() >= 2,
            "expected parameter references in both req contract and body, got {}",
            param_refs.len()
        );
    }

    #[test]
    fn record_field_defaults_are_resolved() {
        let parsed = parse_inline("demo", "typ R: rec = { x: int = missing() };\n");
        let errors = resolve_package(parsed).expect_err("missing() in record default must fail");
        assert!(errors
            .iter()
            .any(|e| e.kind() == crate::ResolverErrorKind::UnresolvedName));
    }

    #[test]
    fn qualified_root_folds_case_consistently_with_symbols() {
        let parsed = parse_inline(
            "foo",
            "var[exp] bar: int = 1;\nfun[] main(): int = { return Foo::bar; };\n",
        );
        resolve_package(parsed).expect("Foo::bar should fold case to package foo");
    }

    #[test]
    fn destructure_bindings_keep_distinct_symbol_origins() {
        let parsed = parse_inline(
            "demo",
            "fun[] f(p: seq[int]): int = {\n    var ((alpha, beta) = p);\n    return alpha + beta;\n};\n",
        );
        let resolved = resolve_package(parsed).expect("destructure should resolve");
        let alpha = resolved
            .symbols
            .iter()
            .find(|s| s.name == "alpha" && s.kind == crate::SymbolKind::DestructureBinding)
            .expect("alpha binding");
        let beta = resolved
            .symbols
            .iter()
            .find(|s| s.name == "beta" && s.kind == crate::SymbolKind::DestructureBinding)
            .expect("beta binding");
        let alpha_origin = alpha.origin.as_ref().expect("alpha origin");
        let beta_origin = beta.origin.as_ref().expect("beta origin");
        assert_ne!(alpha_origin.column, beta_origin.column);
    }

    #[test]
    fn single_file_package_importing_dot_resolves_intra_package_scope() {
        let temp_root = fol_testkit::TempFixture::new("fol_resolver_dot_self_import");
        std::fs::create_dir_all(&temp_root).expect("create temp root");
        let file = temp_root.join("main.fol");
        std::fs::write(
            &file,
            "use self_pkg: loc = {\".\"};\nvar[exp] answer: int = 7;\nfun[] main(): int = { return self_pkg::answer; };\n",
        )
        .expect("write main.fol");
        let parsed = parse_package(file.to_str().expect("utf8 path"));
        let resolved = resolve_package(parsed).expect("single-file dot import should resolve");
        assert_eq!(resolved.source_units.len(), 1);
        std::fs::remove_dir_all(&temp_root).ok();
    }
}
