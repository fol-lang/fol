//! Whole-workspace type checking for the shipped FOL V1, V2, and V3 language
//! surfaces.
//!
//! This crate owns semantic types, capability-model legality, ownership and
//! processor checks, typed results, and compiler diagnostics.

pub mod asm_check;
pub mod builtins;
mod c_import;
mod channel_analysis;
pub mod config;
pub mod decls;
pub mod editor;
mod effect_analysis;
pub mod errors;
pub mod exprs;
mod layered;
mod leaving;
mod linear_analysis;
mod loan_analysis;
pub mod logic;
mod logic_analysis;
pub mod model;
#[cfg(test)]
mod mutex_scope_tests;
pub mod session;
mod shares;
mod type_shapes;
pub mod types;

pub use builtins::BuiltinTypeIds;
pub use config::{TypecheckCapabilityModel, TypecheckConfig};
pub use editor::{
    editor_builtin_type_names, editor_container_builtin_methods, editor_container_type_names,
    editor_declaration_keywords, editor_implemented_intrinsics,
    editor_intrinsic_available_for_board, editor_intrinsic_available_in_model,
    editor_model_capability, editor_processor_keyword_available_in_model,
    editor_processor_keyword_infos, editor_shell_type_names, editor_source_kind_names,
    editor_structured_type_infos, editor_type_family_available_in_model, EditorBuiltinMethodSpec,
    EditorIntrinsicInfo, EditorModelCapability, EditorProcessorKeywordContext,
    EditorProcessorKeywordInfo, EditorStructuredTypeInfo, EditorTypeFamily,
};
pub use errors::{TypecheckError, TypecheckErrorKind};
pub use exprs::controlflow::bool_arms_cover;
pub use exprs::globals::{
    check_global_initializers, constant_value, declared_defaults, ConstantValue,
};
pub use exprs::helpers::{float_width_of, int_width_of, is_constant_operand, only_reads};
pub use fol_parser::ast::ParsedSourceUnitKind;
pub use leaving::{arms_always_leave, never_returns};
pub use logic::{
    ImportedRelation, LogParam, LogSignature, LogicTarget, QueryArg, TypedLogic, TypedLogicQuery,
};
pub use model::{
    ActiveMutexGuard, EntryVariantLayout, PayloadHolder, PayloadView, RecordFieldLayout,
    RecoverableCallEffect, TypedConformance, TypedConformanceClaim, TypedExportMount, TypedNode,
    TypedPackage, TypedProgram, TypedReference, TypedSourceUnit, TypedStandard, TypedStandardField,
    TypedStandardRoutine, TypedSymbol, TypedWorkspace,
};
pub use types::{
    BuiltinType, CheckedType, CheckedTypeId, DeclaredTypeKind, GenericConstraint, RoutineType,
    TypeTable,
};

pub type TypecheckResult<T> = Result<T, Vec<TypecheckError>>;

#[derive(Debug)]
pub struct Typechecker {
    config: TypecheckConfig,
    c_imports: Vec<fol_abi::ImportedInterface>,
    target_board: Option<fol_types::TargetBoard>,
    pointer_width: u16,
}

impl Default for Typechecker {
    fn default() -> Self {
        Self::new()
    }
}

impl Typechecker {
    pub fn new() -> Self {
        Self::with_config(TypecheckConfig::default())
    }

    pub fn with_config(config: TypecheckConfig) -> Self {
        Self {
            config,
            c_imports: Vec::new(),
            target_board: None,
            pointer_width: fol_types::IntWidth::DEFAULT_POINTER_WIDTH,
        }
    }

    /// Supply the checked C imports the resolver mounted for this program.
    pub fn with_c_imports(mut self, c_imports: Vec<fol_abi::ImportedInterface>) -> Self {
        self.c_imports = c_imports;
        self
    }

    pub fn config(&self) -> TypecheckConfig {
        self.config
    }

    pub fn with_target_board(mut self, board: Option<fol_types::TargetBoard>) -> Self {
        self.target_board = board;
        self
    }

    pub fn with_pointer_width(mut self, pointer_width: u16) -> Self {
        self.pointer_width = pointer_width;
        self
    }

    pub fn check_resolved_program(
        &mut self,
        resolved: fol_resolver::ResolvedProgram,
    ) -> TypecheckResult<TypedProgram> {
        self.session().check_resolved_program(resolved)
    }

    pub fn check_resolved_workspace(
        &mut self,
        resolved: fol_resolver::ResolvedWorkspace,
    ) -> TypecheckResult<TypedWorkspace> {
        self.session().check_resolved_workspace(resolved)
    }

    /// Checks `resolved` for tooling: everything that could be typed, and the
    /// errors that were found on the way.
    pub fn check_resolved_workspace_partially(
        &mut self,
        resolved: fol_resolver::ResolvedWorkspace,
    ) -> (TypedWorkspace, Vec<TypecheckError>) {
        self.session().check_resolved_workspace_partially(resolved)
    }

    fn session(&self) -> session::TypecheckSession {
        session::TypecheckSession::with_config(self.config)
            .with_c_imports(self.c_imports.clone())
            .with_target_board(self.target_board)
            .with_pointer_width(self.pointer_width)
    }
}

#[cfg(test)]
mod core_intrinsic_tests;

#[cfg(test)]
mod tests {
    use super::{
        ParsedSourceUnitKind, TypecheckCapabilityModel, TypecheckConfig, TypecheckError,
        TypecheckErrorKind, Typechecker,
    };
    use fol_parser::ast::AstParser;
    use fol_parser::ast::SyntaxOrigin;
    use fol_resolver::resolve_package;
    use fol_stream::FileStream;
    use std::fs;

    /// The returned value is the fixture *file*, but it owns the directory
    /// around it, so callers keep it alive for as long as they read the file.
    fn write_typecheck_fixture(contents: &str) -> fol_testkit::TempFixture {
        let dir = fol_testkit::TempFixture::new("fol_typecheck_lib");
        fs::create_dir_all(&dir).expect("should create typecheck fixture dir");
        let fixture = dir.child("main.fol");
        fs::write(&fixture, contents).expect("should write typecheck fixture");
        fixture
    }

    fn typecheck_fixture_errors(contents: &str) -> Vec<TypecheckError> {
        let path = write_typecheck_fixture(contents);
        let mut stream =
            FileStream::from_file(path.to_str().expect("utf8 temp path")).expect("open fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("fixture should parse");
        let resolved = resolve_package(syntax).expect("fixture should resolve");
        Typechecker::new()
            .check_resolved_program(resolved)
            .expect_err("fixture should be rejected")
    }

    fn typecheck_fixture_ok(contents: &str) {
        let path = write_typecheck_fixture(contents);
        let mut stream =
            FileStream::from_file(path.to_str().expect("utf8 temp path")).expect("open fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("fixture should parse");
        let resolved = resolve_package(syntax).expect("fixture should resolve");
        Typechecker::new()
            .check_resolved_program(resolved)
            .expect("fixture should typecheck");
    }

    #[test]
    fn a_partial_check_keeps_the_types_beside_the_errors() {
        let path = write_typecheck_fixture(
            "fun[] fine(a: int): int = { return a; };\n\
             fun[] main(): int = {\n\
                 var bad: int = \"text\";\n\
                 return fine(1);\n\
             };\n",
        );
        let mut stream = FileStream::from_file(path.to_str().unwrap()).unwrap();
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let syntax = AstParser::new().parse_package(&mut lexer).unwrap();
        let resolved = fol_resolver::resolve_package_workspace(syntax).unwrap();
        let strict = Typechecker::new()
            .check_resolved_workspace(resolved.clone())
            .unwrap_err();
        let (typed, errors) = Typechecker::new().check_resolved_workspace_partially(resolved);
        assert_eq!(errors, strict);
        let program = typed.entry_program();
        let fine = program.resolved().all_symbols().find(|s| s.name == "fine");
        let known = program.typed_symbol(fine.unwrap().id).unwrap();
        let ty = program
            .type_table()
            .render_type(known.declared_type.unwrap());
        assert_eq!(ty, "fun(int): int");
    }

    #[test]
    fn shell_choice_when_on_binds_the_optional_payload() {
        // A `when` over an `opt[T]` scrutinee binds the present payload in the
        // `on(value)` branch and takes `*` on nil (V3_MEM §3.3 safe inner access).
        typecheck_fixture_ok(
            "fun[] first(): opt[int] = { return 7; };\n\
             fun[] main(): int = {\n\
                 var slot: opt[int] = first();\n\
                 when(slot) {\n\
                     on(value) { return value; }\n\
                     * { return 0; }\n\
                 }\n\
             };\n",
        );
    }

    #[test]
    fn shell_choice_when_on_requires_a_shell_scrutinee() {
        // `on` is only valid over a nil-able shell; a plain scrutinee is rejected.
        let errors = typecheck_fixture_errors(
            "fun[] main(): int = {\n\
                 var n: int = 3;\n\
                 when(n) {\n\
                     on(value) { return value; }\n\
                     * { return 0; }\n\
                 }\n\
             };\n",
        );
        assert!(errors.iter().any(|error| error
            .message()
            .contains("requires an 'opt[T]' or 'err[T]' scrutinee")));
    }

    #[test]
    fn shell_choice_when_on_binds_the_error_payload() {
        // `err[T]` is a nil-able shell: `on(code)` binds the stored error
        // payload and `*` takes the nil (no-error) branch (V3_MEM §3.3/§8.2).
        typecheck_fixture_ok(
            "fun[] risky(): err[int] = { return nil; };\n\
             fun[] main(): int = {\n\
                 var slot: err[int] = risky();\n\
                 when(slot) {\n\
                     on(code) { return code; }\n\
                     * { return 0; }\n\
                 }\n\
             };\n",
        );
    }

    #[test]
    fn eventual_type_can_be_named_for_a_local_binding() {
        // V3_MEM §8.1: local declarations may elide the lexical lifetime `L`
        // and spell the eventual produced by `| async` as `evt[T]`.
        typecheck_fixture_ok(
            "fun[] compute(seed: int): int = { return seed; };\n\
             pro[] main(): int = {\n\
                 var work: evt[int] = compute(7) | async;\n\
                 var value: int = work | await;\n\
                 return value;\n\
             };\n",
        );
    }

    #[test]
    fn recoverable_eventual_type_can_be_named_with_its_error_channel() {
        // `evt[T / E]` names a recoverable eventual (V3_MEM §8.1).
        typecheck_fixture_ok(
            "fun[] risky(seed: int): int / str = {\n\
                 when(seed) {\n\
                     is(0) => report \"zero\";\n\
                     * => return seed;\n\
                 }\n\
             };\n\
             pro[] main(): int = {\n\
                 var work: evt[int / str] = risky(7) | async;\n\
                 var value: int = work | await || 0;\n\
                 return value;\n\
             };\n",
        );
    }

    #[test]
    fn a_bare_eventual_type_name_still_needs_a_value_type() {
        let errors = typecheck_fixture_errors(
            "fun[] main(): int = {\n\
                 var work: evt = 0;\n\
                 return 0;\n\
             };\n",
        );
        assert!(errors.iter().any(|error| error
            .message()
            .contains("an eventual type needs a value type")));
    }

    #[test]
    fn capability_standards_are_accepted_in_conformance_lists() {
        // The compiler-owned capability standards do not require a `std`
        // declaration and are recognized directly.
        typecheck_fixture_ok(
            "typ Point()(copy): rec = { x: int, y: int };\n\
             typ Job()(clone, send): rec = { input: int };\n\
             fun[] main(): int = { return 0; };\n",
        );
    }

    #[test]
    fn capability_copy_and_fin_cannot_coexist() {
        let errors = typecheck_fixture_errors("typ Bad()(copy, fin): rec = { value: int };\n");
        assert!(errors.iter().any(|error| error
            .message()
            .contains("cannot claim both 'copy' and 'fin'")));
    }

    #[test]
    fn capability_copy_requires_copy_safe_fields() {
        let errors = typecheck_fixture_errors("typ Bad()(copy): rec = { link: ptr[int] };\n");
        assert!(errors.iter().any(|error| error
            .message()
            .contains("requires every field to be copy-safe")));
    }

    #[test]
    fn returning_a_borrow_of_an_owned_local_is_rejected() {
        let errors = typecheck_fixture_errors(
            "typ Job: rec = { input: int };\n\
             fun dangle(job: Job): Job[bor] = { return [bor]job; };\n",
        );
        assert!(errors.iter().any(|error| error
            .message()
            .contains("would dangle after the routine returns")));
    }

    #[test]
    fn returning_a_borrow_binding_of_a_local_is_rejected_transitively() {
        // The borrow chain roots in the owned local `owner`, so returning the
        // borrow binding `view` still dangles.
        let errors = typecheck_fixture_errors(
            "typ Job: rec = { input: int };\n\
             fun leak(): Job[bor] = {\n\
             var owner: Job = { input = 7 };\n\
             var[bor] view: Job = [bor]owner;\n\
             return view;\n\
             };\n",
        );
        assert!(errors
            .iter()
            .any(|error| error.message().contains("owned local 'owner'")));
    }

    #[test]
    fn named_lifetime_return_and_selective_caller_loan_enforcement() {
        // Positive: `pick` returns `[bor=L]`, so the caller locks `x` (`L`)
        // and remains free to mutate `y` (`M`) while `r` is live.
        typecheck_fixture_ok(
            "fun pick(a: int[bor=L], b: int[bor=M]): int[bor=L] = {\n\
             return a;\n\
             };\n\
             pro[] main(): int = {\n\
             var[mut] x: int = 10;\n\
             var[mut] y: int = 20;\n\
             var[bor] r: int = pick([bor]x, [bor]y);\n\
             y = 99;\n\
             return r + y;\n\
             };\n",
        );

        // Negative 1: returning `b` (`[bor=M]`) where `[bor=L]` is required fails.
        let wrong_return = typecheck_fixture_errors(
            "fun bad_pick(a: int[bor=L], b: int[bor=M]): int[bor=L] = {\n\
             return b;\n\
             };\n",
        );
        assert!(
            !wrong_return.is_empty(),
            "expected lifetime mismatch error when returning [bor=M] as [bor=L]"
        );

        // Negative 2: returning a reborrow of `b` (`[bor=M]`) as `[bor=L]` fails.
        let wrong_reborrow = typecheck_fixture_errors(
            "fun bad_reborrow(a: int[bor=L], b: int[bor=M]): int[bor=L] = {\n\
             var[bor] tmp: int = b;\n\
             return tmp;\n\
             };\n",
        );
        assert!(
            wrong_reborrow
                .iter()
                .any(|e| e.message().contains("lifetime 'M'")
                    && e.message().contains("lifetime 'L'")),
            "expected named lifetime error on reborrow return, got: {wrong_reborrow:?}"
        );

        // Negative 3: mutating `x` (`[bor=L]`) while `r` is live still conflicts.
        let locked_l = typecheck_fixture_errors(
            "fun pick(a: int[bor=L], b: int[bor=M]): int[bor=L] = {\n\
             return a;\n\
             };\n\
             pro[] main(): int = {\n\
             var[mut] x: int = 10;\n\
             var[mut] y: int = 20;\n\
             var[bor] r: int = pick([bor]x, [bor]y);\n\
             x = 99;\n\
             return r;\n\
             };\n",
        );
        assert!(
            locked_l
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::OwnerBorrowed),
            "expected OwnerBorrowed when mutating locked owner `x`, got: {locked_l:?}"
        );
    }

    #[test]
    fn observing_a_borrowed_parameter_typechecks() {
        typecheck_fixture_ok(
            "typ Job: rec = { input: int };\n\
             fun size(job[bor]: Job): int = { return job.input; };\n\
             fun[] main(): int = { return 0; };\n",
        );
    }

    #[test]
    fn compiler_owned_generic_constraint_kinds_are_recognized() {
        // `item` (any type) and `lif` (a lifetime parameter) are recognized
        // directly in generic headers, like the capability standards.
        typecheck_fixture_ok(
            "fun hold(L: lif, T: item)(value: T): T = { return value; };\n\
             fun[] main(): int = { var a: int = hold(5); return a; };\n",
        );
    }

    #[test]
    fn typechecker_foundation_can_be_constructed() {
        let _ = Typechecker::new();
        let configured = Typechecker::with_config(TypecheckConfig {
            capability_model: TypecheckCapabilityModel::Core,
        });

        assert_eq!(
            configured.config().capability_model,
            TypecheckCapabilityModel::Core
        );
    }

    #[test]
    fn typechecker_foundation_exposes_typecheck_error_surface() {
        let error = TypecheckError::with_origin(
            TypecheckErrorKind::Unsupported,
            "generics are not yet supported",
            SyntaxOrigin {
                file: Some("pkg/main.fol".into()),
                line: 3,
                column: 5,
                length: 7,
            },
        );

        assert_eq!(error.kind(), TypecheckErrorKind::Unsupported);
        assert_eq!(
            error
                .diagnostic_location()
                .expect("Typecheck error should expose its syntax origin")
                .line,
            3
        );
    }

    #[test]
    fn typechecker_can_wrap_a_resolved_program_in_a_typed_shell() {
        let fixture_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../test/parser/simple_var.fol"
        );
        let mut stream =
            FileStream::from_file(fixture_path).expect("Should open typecheck fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = fol_parser::ast::AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("Typecheck fixture should parse");
        let resolved = resolve_package(syntax).expect("Typecheck fixture should resolve");

        let typed = Typechecker::new()
            .check_resolved_program(resolved)
            .expect("Typed shell should accept resolved programs");

        assert_eq!(typed.package_name(), "parser");
        // One interned type per width, plus bol/chr/str/never/non.
        assert_eq!(
            typed.type_table().len(),
            fol_types::IntWidth::ALL.len() + fol_types::FloatWidth::ALL.len() + 5
        );
        assert_eq!(typed.resolved().source_units.len(), 1);
    }

    #[test]
    fn typechecker_reexports_parsed_source_unit_kinds() {
        assert_eq!(
            ParsedSourceUnitKind::Build,
            fol_parser::ast::ParsedSourceUnitKind::Build
        );
    }

    #[test]
    fn when_expressions_require_a_default_branch_before_lowering() {
        let errors = typecheck_fixture_errors(
            "fun[] main(): int = {\n    return when(1) {\n        is 1 -> 1\n    };\n};\n",
        );

        assert!(
            errors.iter().any(|error| error
                .message()
                .contains("when expressions require a default branch")),
            "typecheck should reject missing-default when expressions before lowering: {errors:#?}"
        );
    }

    fn effect_errors(source: &str) -> Vec<String> {
        typecheck_fixture_errors(source)
            .into_iter()
            .filter(|error| error.kind() == TypecheckErrorKind::Effect)
            .map(|error| error.message().to_string())
            .collect()
    }

    #[test]
    fn a_fun_that_performs_an_effect_is_rejected_and_names_it() {
        let errors = effect_errors(
            "fun[] shout(value: int): int = { return .echo(value); };\n\
             pro[] main(): int = { return shout(1); };\n",
        );
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].contains("the 'fun' 'shout' calls '.echo', which uses terminal output"));
        assert!(errors[0].contains("declared 'pro'"));
    }

    #[test]
    fn nonblocking_tcp_write_requires_an_effectful_routine() {
        let allowed = "pro[] send(fd: int, bytes: vec[u8]): int = {\n\
            return .tcp_try_write_bytes(fd, bytes, 0);\n\
        };";
        typecheck_fixture_ok(allowed);
        let errors = effect_errors(&allowed.replace("pro[]", "fun[]"));
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].contains("calls '.tcp_try_write_bytes', which uses the network"));
    }

    #[test]
    fn mutable_borrow_params_reject_pure_fun_immutable_owners_and_aliasing() {
        let check_err = |source: &str| -> Vec<TypecheckError> {
            let fixture = fol_testkit::TempFixture::new("m3_mut_bor_neg");
            std::fs::create_dir_all(&fixture).unwrap();
            let path = fixture.join("main.fol");
            std::fs::write(&path, source).unwrap();
            let mut stream = fol_stream::FileStream::from_file(path.to_str().unwrap()).unwrap();
            let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
            let parsed = fol_parser::ast::AstParser::new()
                .parse_package(&mut lexer)
                .unwrap();
            let resolved = fol_resolver::resolve_package(parsed).unwrap();
            Typechecker::new()
                .check_resolved_program(resolved)
                .expect_err("expected typecheck error")
        };

        let fun_errs = check_err(
            "typ Boxed: rec = { v: int };\n\
             fun bad(x[mut, bor]: Boxed): int = { return x.v; };",
        );
        assert!(
            fun_errs.iter().any(|e| e.message().contains("[mut, bor]")),
            "{fun_errs:?}"
        );

        let imm_errs = check_err(
            "typ Boxed: rec = { v: int };\n\
             pro bump(x[mut, bor]: Boxed): non = { x.v = x.v + 1; return; };\n\
             pro[] main(): int = { lab b: Boxed = { v = 1 }; bump([mut, bor]b); return 0; };",
        );
        assert!(
            imm_errs
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::BorrowMutability),
            "{imm_errs:?}"
        );

        let shared_param_errs = check_err(
            "typ Boxed: rec = { v: int };\n\
             pro bump(x[mut, bor]: Boxed): non = { x.v = x.v + 1; return; };\n\
             pro bad(b[bor]: Boxed): non = { bump([mut, bor]b); return; };",
        );
        assert!(
            shared_param_errs
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::BorrowMutability),
            "{shared_param_errs:?}"
        );

        let dup_mut_errs = check_err(
            "typ Boxed: rec = { v: int };\n\
             pro two(a[mut, bor]: Boxed, b[mut, bor]: Boxed): non = { a.v = 1; b.v = 2; return; };\n\
             pro[] main(): int = { var[mut] b: Boxed = { v = 0 }; two([mut, bor]b, [mut, bor]b); return 0; };",
        );
        assert!(
            dup_mut_errs
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::BorrowConflict),
            "{dup_mut_errs:?}"
        );

        let mix_errs = check_err(
            "typ Boxed: rec = { v: int };\n\
             pro mix(a[mut, bor]: Boxed, b[bor]: Boxed): int = { a.v = b.v; return a.v; };\n\
             pro[] main(): int = { var[mut] b: Boxed = { v = 1 }; return mix([mut, bor]b, [bor]b); };",
        );
        assert!(
            mix_errs
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::BorrowConflict),
            "{mix_errs:?}"
        );
    }

    #[test]
    fn pipe_or_report_and_on_handler_reject_invalid_error_contracts() {
        let check_err = |source: &str| -> Vec<TypecheckError> {
            let fixture = fol_testkit::TempFixture::new("m4_pipe_or_neg");
            std::fs::create_dir_all(&fixture).unwrap();
            let path = fixture.join("main.fol");
            std::fs::write(&path, source).unwrap();
            let mut stream = fol_stream::FileStream::from_file(path.to_str().unwrap()).unwrap();
            let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
            let parsed = fol_parser::ast::AstParser::new()
                .parse_package(&mut lexer)
                .unwrap();
            let resolved = fol_resolver::resolve_package(parsed).unwrap();
            Typechecker::new()
                .check_resolved_program(resolved)
                .expect_err("expected typecheck error")
        };

        // `|| report` in a routine with no `/ ErrorType`
        let no_err = check_err(
            "fun f(): int / str = { if (true) { report \"e\"; }; return 1; };\n\
             fun g(): int = { var x: int = f() || report; return x; };",
        );
        assert!(
            no_err.iter().any(|e| e.message().contains("|| report")),
            "{no_err:?}"
        );

        // `|| report` with mismatched error type
        let mismatch = check_err(
            "fun f(): int / str = { if (true) { report \"e\"; }; return 1; };\n\
             fun g(): int / int = { var x: int = f() || report; return x; };",
        );
        assert!(
            mismatch
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::IncompatibleType),
            "{mismatch:?}"
        );

        // `|| on(err)` with wrong fallback tail type
        let bad_tail = check_err(
            "fun f(): int / str = { if (true) { report \"e\"; }; return 1; };\n\
             fun g(): int = { var x: int = f() || on(e) { e }; return x; };",
        );
        assert!(
            bad_tail
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::IncompatibleType),
            "{bad_tail:?}"
        );

        // `|| on(err)` with non-diverging empty body
        let empty_handler = check_err(
            "fun f(): int / str = { if (true) { report \"e\"; }; return 1; };\n\
             fun g(): int = { var x: int = f() || on(e) { var y: str = e; }; return x; };",
        );
        assert!(
            empty_handler
                .iter()
                .any(|e| e.message().contains("|| on(...)")),
            "{empty_handler:?}"
        );
    }

    #[test]
    fn calling_a_pro_is_an_effect_and_each_offender_is_reported() {
        let errors = effect_errors(
            "pro[] tick(): int = { return .now_ms(); };\n\
             fun[] once(): int = { return tick(); };\n\
             fun[] main(): int = { var v: int = once(); var p: ptr[int] = [ref]v; return 0; };\n",
        );
        assert_eq!(errors.len(), 2, "{errors:#?}");
        assert!(errors
            .iter()
            .any(|e| e.contains("'once' calls the 'pro' 'tick'")));
        assert!(errors
            .iter()
            .any(|e| e.contains("'main' constructs a pointer")));
    }

    #[test]
    fn pure_funs_and_effectful_pros_check_clean() {
        typecheck_fixture_ok(
            "fun[] add(a: int, b: int): int = { return a + b; };\n\
             fun[] apply(step: {fun (n: int): int}, n: int): int = { return step(n); };\n\
             pro[] main(): int = {\n\
                 var doubled: int = apply(fun(n: int): int = { return n + n; }, 2);\n\
                 return .echo(add(doubled, 1));\n\
             };\n",
        );
    }

    #[test]
    fn a_pro_value_only_fits_a_pro_routine_type() {
        typecheck_fixture_ok(
            "fun[] twice(n: int): int = { return n + n; };\n\
             pro[] run(step: {pro (n: int): int}): int = { return step(1); };\n\
             pro[] main(): int = {\n\
                 var a: int = run(twice);\n\
                 var b: int = run(pro(n: int): int = { return .echo(n); });\n\
                 return a + b;\n\
             };\n",
        );
        let errors = typecheck_fixture_errors(
            "pro[] loud(n: int): int = { return .echo(n); };\n\
             fun[] apply(step: {fun (n: int): int}): int = { return step(1); };\n\
             pro[] main(): int = { return apply(loud); };\n",
        );
        assert!(
            errors
                .iter()
                .any(|error| error.kind() == TypecheckErrorKind::IncompatibleType),
            "{errors:#?}"
        );
    }

    #[test]
    fn calling_a_pro_routine_value_inside_a_fun_is_an_effect() {
        let errors = effect_errors(
            "fun[] run(step: {pro (n: int): int}): int = { return step(1); };\n\
             pro[] main(): int = { return run(pro(n: int): int = { return n; }); };\n",
        );
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].contains("calls the '{pro ...}' routine value 'step'"));
    }

    #[test]
    fn anonymous_funs_are_pure() {
        let errors = effect_errors(
            "pro[] main(): int = {\n\
                 var f: {fun (n: int): int} = fun(n: int): int = { return .echo(n); };\n\
                 return f(1);\n\
             };\n",
        );
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].starts_with("this anonymous 'fun' calls '.echo'"));
    }

    #[test]
    fn reading_a_global_is_pure() {
        typecheck_fixture_ok(
            "var counter: int = 0;\n\
             fun[] peek(): int = { return counter; };\n\
             pro[] main(): int = { return peek(); };\n",
        );
    }

    #[test]
    fn a_clause_calling_a_pro_is_an_effect() {
        let errors = effect_errors(
            "con nums: rel[int] = { 1, 2 };\n\
             pro[] side(n: int): int = { return n; };\n\
             log bad(a: int) = {\n\
                 nums(a) and side(a) == 1;\n\
             };\n\
             pro[] main(): int = { var known: bol = bad(1); return 0; };\n",
        );
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].contains("the 'log' 'bad' calls the 'pro' 'side'"));
    }

    #[test]
    fn a_clause_calling_an_effectful_intrinsic_is_an_effect() {
        let errors = effect_errors(
            "con nums: rel[int] = { 1, 2 };\n\
             log loud(a: int) = {\n\
                 nums(a) and .echo(a) == 1;\n\
             };\n\
             pro[] main(): int = { var known: bol = loud(1); return 0; };\n",
        );
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].contains("the 'log' 'loud' calls '.echo'"));
    }

    /// The Q-codes a program is rejected with.
    fn logic_codes(source: &str) -> Vec<String> {
        typecheck_fixture_errors(source)
            .into_iter()
            .map(|error| error.kind().diagnostic_code().as_str().to_string())
            .collect()
    }

    #[test]
    fn checked_logicals_reach_the_rule_ir() {
        let path = write_typecheck_fixture(
            "con parent: rel[str, str] = { { \"a\", \"b\" }, { \"b\", \"c\" } };\n\
             log ancestor(x, y: str) = {\n\
                 direct => parent(x, y);\n\
                 step => exi m: str, parent(x, m) and ancestor(m, y);\n\
             };\n\
             log lonely(people: rel[str]; a: str) = {\n\
                 people(a) and not parent(a, _);\n\
             };\n\
             pro[] main(): int = {\n\
                 var known: bol = ancestor(\"a\", \"c\");\n\
                 var line: rel[str, str] = ancestor(_, _);\n\
                 var kids: set[str] = parent(\"a\", _);\n\
                 return 0;\n\
             };\n",
        );
        let mut stream =
            FileStream::from_file(path.to_str().expect("utf8 temp path")).expect("open fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let syntax = AstParser::new()
            .parse_package(&mut lexer)
            .expect("fixture should parse");
        let resolved = resolve_package(syntax).expect("fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_program(resolved)
            .expect("fixture should typecheck");
        let logic = typed.logic().expect("the rule sets lower into the rule IR");
        let program = logic.checked().program();
        let ancestor = program.find("ancestor").expect("ancestor is a relation");
        let lonely = program.find("lonely").expect("lonely is a relation");
        assert!(
            program.find("parent").is_some(),
            "the con relation is a fact base"
        );
        assert_eq!(
            program
                .relation(ancestor)
                .rules()
                .map(|rules| rules.clauses.len()),
            Some(2)
        );
        assert!(logic
            .checked()
            .component(ancestor)
            .is_some_and(|c| c.recursive));
        assert_eq!(program.relation(lonely).params().len(), 1);
        assert_eq!(logic.checked().stratum(lonely), 1);
        let symbol = logic
            .symbol_of(ancestor)
            .expect("ancestor maps back to its symbol");
        assert_eq!(logic.relation_of(symbol), Some(ancestor));
    }

    #[test]
    fn or_and_not_distribute_into_one_clause_per_alternative() {
        let path = write_typecheck_fixture(
            "con nums: rel[int] = { 1, 2, 3 };\n\
             con evens: rel[int] = { 2 };\n\
             log odd_or_big(a: int) = {\n\
                 nums(a) and not (evens(a) and a < 3);\n\
             };\n\
             pro[] main(): int = { var known: bol = odd_or_big(1); return 0; };\n",
        );
        let mut stream =
            FileStream::from_file(path.to_str().expect("utf8 temp path")).expect("open fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let syntax = AstParser::new()
            .parse_package(&mut lexer)
            .expect("fixture should parse");
        let resolved = resolve_package(syntax).expect("fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_program(resolved)
            .expect("fixture should typecheck");
        let checked = typed.logic().expect("rule IR").checked().clone();
        let relation = checked.program().find("odd_or_big").unwrap();
        let clauses = &checked
            .program()
            .relation(relation)
            .rules()
            .unwrap()
            .clauses;
        assert_eq!(clauses.len(), 2, "not (p and q) is not p or not q");
        assert!(matches!(
            clauses[1].body[1],
            fol_logic::Literal::Compare(fol_logic::Compare {
                op: fol_logic::CmpOp::Ge,
                ..
            })
        ));
    }

    #[test]
    fn each_q_code_comes_from_its_analysis() {
        let base = "con nums: rel[int] = { 1, 2 };\n";
        let main = "pro[] main(): int = { return 0; };\n";
        let cases = [
            ("log l(a, b: int) = { nums(a); };\n", "Q1001"),
            (
                "log l(a: int) = { nums(a) and not m(a); };\nlog m(a: int) = { nums(a) and not l(a); };\n",
                "Q1002",
            ),
            (
                "log l(a: int) = { nums(a); exi k: int, l(k) and a == k + 1; };\n",
                "Q1003",
            ),
            (
                "log l(e: rel[int]; f: rel[int]; a: int) = { e(a); f(a) and l(f, e, a); };\n",
                "Q1004",
            ),
            ("log l(a: int) = { nums(a, a); };\n", "Q1005"),
            ("log l(a: flt) = { a == 1.0; };\n", "Q1006"),
            ("log l(a: int) = { nums(a) -> nums(a); };\n", "Q1007"),
            ("log l(a: int) = { nums(a) and .len(\"xy\") == a; };\n", "Q1007"),
        ];
        for (logic, code) in cases {
            let codes = logic_codes(&format!("{base}{logic}{main}"));
            assert!(
                !codes.is_empty() && codes.iter().all(|found| found == code),
                "{logic} should report only {code}, got {codes:?}"
            );
        }
    }

    #[test]
    fn wildcards_outside_queries_and_goals_are_rejected() {
        let errors = typecheck_fixture_errors(
            "fun[] twice(n: int): int = { return n * 2; };\n\
             pro[] main(): int = { return twice(_); };\n",
        );
        assert!(errors.iter().any(|error| error
            .message()
            .contains("'_' marks a column only as a relation query argument or a goal argument")));
    }

    #[test]
    fn relation_capabilities_follow_the_columns() {
        typecheck_fixture_ok(
            "pro[] main(): int = {\n\
                 var ints: rel[int, bol] = { { 1, true } };\n\
                 var copied: rel[int, bol] = [cpy]ints;\n\
                 var texts: rel[str] = { \"xy\" };\n\
                 var cloned: rel[str] = [cln]texts;\n\
                 return 0;\n\
             };\n",
        );
        let errors = typecheck_fixture_errors(
            "pro[] main(): int = {\n\
                 var texts: rel[str] = { \"xy\" };\n\
                 var copied: rel[str] = [cpy]texts;\n\
                 return 0;\n\
             };\n",
        );
        assert!(errors
            .iter()
            .any(|error| error.message().contains("'rel[str]' is not copy-safe")));
    }

    #[test]
    fn relation_methods_type_against_the_columns() {
        typecheck_fixture_ok(
            "pro[] main(): int = {\n\
                 var[mut] edges: rel[int, str] = {};\n\
                 edges.add(1, \"a\");\n\
                 edges.remove(1, \"a\");\n\
                 var known: bol = edges.has(1, \"a\");\n\
                 var size: int = edges.len();\n\
                 each (row in edges) { var first: int = row.c0; var second: str = row.c1; };\n\
                 return size;\n\
             };\n",
        );
        let codes = logic_codes(
            "pro[] main(): int = {\n\
                 var[mut] edges: rel[int, str] = {};\n\
                 edges.add(1);\n\
                 return 0;\n\
             };\n",
        );
        assert_eq!(codes, ["Q1005"]);
        typecheck_fixture_ok(
            "con seen: rel[int] = { 1, 2 };\n\
             pro[] main(): int = { var known: bol = seen.has(2); return seen.len(); };\n",
        );
        let errors = typecheck_fixture_errors(
            "var[mut] seen: rel[int] = { 1 };\n\
             pro[] main(): int = { seen.add(2); return 0; };\n",
        );
        assert!(errors
            .iter()
            .any(|error| error.message().contains("is declared at file scope")));
    }

    #[test]
    fn arch_literals_and_conversions_follow_target_pointer_width() {
        let check_at = |pointer_width: u16, source: &str| {
            let path = write_typecheck_fixture(source);
            let mut stream =
                FileStream::from_file(path.to_str().expect("utf8 temp path")).expect("open");
            let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
            let mut parser = AstParser::new();
            let syntax = parser.parse_package(&mut lexer).expect("parse");
            let resolved = resolve_package(syntax).expect("resolve");
            Typechecker::new()
                .with_pointer_width(pointer_width)
                .check_resolved_program(resolved)
        };

        let boundary = "fun[] f(): int = { var x: arch = 2147483648; return .widen(x); };";
        assert!(check_at(64, boundary).is_ok());
        let err32 = check_at(32, boundary).expect_err("32-bit arch rejects 2^31");
        assert!(
            err32
                .iter()
                .any(|e| e.message().contains("-2147483648 to 2147483647")),
            "{err32:#?}"
        );

        let min32 = "fun[] f(): int = { var x: arch = -2147483648; return .widen(x); };";
        assert!(check_at(32, min32).is_ok());

        let u32_over = "fun[] f(): uarch = { var x: uarch = 4294967296; return x; };";
        assert!(check_at(64, u32_over).is_ok());
        assert!(check_at(32, u32_over).is_err());

        let arch_to_i32 = "fun[] f(x: arch): i32 = { return .widen(x); };";
        assert!(check_at(32, arch_to_i32).is_ok());
        assert!(check_at(64, arch_to_i32).is_err());

        let i64_to_arch = "fun[] f(x: int): arch = { return .widen(x); };";
        assert!(check_at(64, i64_to_arch).is_ok());
        assert!(check_at(32, i64_to_arch).is_err());

        let uarch_to_int = "fun[] f(x: uarch): int = { return .widen(x); };";
        assert!(check_at(32, uarch_to_int).is_ok());
        assert!(check_at(64, uarch_to_int).is_err());
    }

    #[test]
    fn single_statement_place_paths_enforce_mutability_and_aliasing() {
        let base_types =
            "typ Table: rec = { metatable: int, items: vec[int], by_key: map[str, int] };\n\
                          typ Vm: rec = { tables: vec[Table] };\n";

        // Immutable root rejects nested field, element, and container-method mutations.
        for bad_stmt in [
            "vm.tables[0].metatable = 5;",
            "vm.tables[0].items[0] = 5;",
            "vm.tables[0].items.push(5);",
            "vm.tables[0].by_key.insert(\"a\", 1);",
        ] {
            let src = format!(
                "{base_types}\
                 pro[] main(): int = {{\n\
                     lab vm: Vm = {{ tables = {{ {{ metatable = 0, items = {{ 1 }}, by_key = {{}} }} }} }};\n\
                     {bad_stmt}\n\
                     return 0;\n\
                 }};\n"
            );
            let errs = typecheck_fixture_errors(&src);
            assert!(
                !errs.is_empty(),
                "expected immutable root rejection for `{bad_stmt}`"
            );
        }

        // Shared `[bor]` root rejects nested field, element, and container-method mutations.
        for bad_stmt in [
            "vm.tables[0].metatable = 5;",
            "vm.tables[0].items[0] = 5;",
            "vm.tables[0].items.push(5);",
        ] {
            let src = format!(
                "{base_types}\
                 pro bad(vm[bor]: Vm): non = {{\n\
                     {bad_stmt}\n\
                     return;\n\
                 }};\n"
            );
            let errs = typecheck_fixture_errors(&src);
            assert!(
                !errs.is_empty(),
                "expected shared [bor] root rejection for `{bad_stmt}`"
            );
        }

        // Coarse-root aliasing rejects passing two `[mut, bor]` paths rooted in the same `vm`.
        let alias_src = format!(
            "{base_types}\
             pro swap_meta(a[mut, bor]: Table, b[mut, bor]: Table): non = {{\n\
                 var tmp: int = a.metatable;\n\
                 a.metatable = b.metatable;\n\
                 b.metatable = tmp;\n\
                 return;\n\
             }};\n\
             pro[] main(): int = {{\n\
                 var[mut] vm: Vm = {{ tables = {{ {{ metatable = 1, items = {{}}, by_key = {{}} }}, {{ metatable = 2, items = {{}}, by_key = {{}} }} }} }};\n\
                 swap_meta([mut, bor]vm.tables[0], [mut, bor]vm.tables[1]);\n\
                 return 0;\n\
             }};\n"
        );
        let alias_errs = typecheck_fixture_errors(&alias_src);
        assert!(
            alias_errs
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::BorrowConflict),
            "expected coarse-root BorrowConflict, got: {alias_errs:#?}"
        );

        // Map indexing is not an addressable place target for direct field/element mutation.
        let map_place_src = "typ Slot: rec = { v: int };\n\
                             typ Holder: rec = { m: map[str, Slot] };\n\
                             pro[] main(): int = {\n\
                                 var[mut] h: Holder = { m = {} };\n\
                                 h.m[\"k\"].v = 1;\n\
                                 return 0;\n\
                             };\n";
        let map_errs = typecheck_fixture_errors(map_place_src);
        assert!(!map_errs.is_empty(), "expected map place target rejection");
    }

    #[test]
    fn payload_ent_sum_types_enforce_exhaustiveness_payloads_and_recursion_base() {
        let value_decl = "typ Value: ent = {\n\
                              con Nil;\n\
                              con Bool: bol;\n\
                              con Int: int;\n\
                              con Float: flt;\n\
                              con Table: int;\n\
                          };\n";

        // Positive: exhaustive `when` without `*`, partial with `*`, wildcard, and `[bor]` matching.
        let ok_src = format!(
            "{value_decl}\
             fun tag_of(v[bor]: Value): int = {{\n\
                 when(v) {{\n\
                     is(Value::Nil) {{ return 0; }}\n\
                     is(Value::Bool(_)) {{ return 1; }}\n\
                     is(Value::Int(n)) {{ return n; }}\n\
                     is(Value::Float(_)) {{ return 3; }}\n\
                     is(Value::Table(id)) {{ return id; }}\n\
                 }};\n\
             }};\n\
             fun[] main(): int = {{\n\
                 var v: Value = Value::Int(42);\n\
                 var u: Value = Value::Nil;\n\
                 var a: int = tag_of([bor]v);\n\
                 var b: int = when([bor]u) {{\n\
                     is(Value::Nil) {{ 1 }}\n\
                     * {{ 0 }}\n\
                 }};\n\
                 return a + b;\n\
             }};\n"
        );
        typecheck_fixture_ok(&ok_src);

        // Negative 1: missing variants without `*` lists the missing variant names.
        let missing_src = format!(
            "{value_decl}\
             fun bad(v: Value): int = {{\n\
                 when(v) {{\n\
                     is(Value::Nil) {{ return 0; }}\n\
                     is(Value::Bool(_)) {{ return 1; }}\n\
                     is(Value::Int(n)) {{ return n; }}\n\
                 }};\n\
             }};\n"
        );
        let missing_errs = typecheck_fixture_errors(&missing_src);
        assert!(
            missing_errs.iter().any(|e| {
                e.message().contains("non-exhaustive")
                    && e.message().contains("Float")
                    && e.message().contains("Table")
            }),
            "expected missing variants Float, Table in error, got: {missing_errs:#?}"
        );

        // Negative 2: wrong payload type in `Value::Int("hi")`.
        let wrong_payload = format!(
            "{value_decl}\
             fun[] main(): int = {{\n\
                 var v: Value = Value::Int(\"hi\");\n\
                 return 0;\n\
             }};\n"
        );
        assert!(
            !typecheck_fixture_errors(&wrong_payload).is_empty(),
            "expected wrong payload type rejection"
        );

        // Negative 3: binding on unit variant `is(Value::Nil(x))`.
        let unit_bind = format!(
            "{value_decl}\
             fun bad(v: Value): int = {{\n\
                 when(v) {{\n\
                     is(Value::Nil(x)) {{ return 0; }}\n\
                     * {{ return 1; }}\n\
                 }};\n\
             }};\n"
        );
        let unit_errs = typecheck_fixture_errors(&unit_bind);
        assert!(
            unit_errs
                .iter()
                .any(|e| e.message().contains("has no payload to bind")),
            "expected unit variant binding rejection, got: {unit_errs:#?}"
        );

        // Negative 4: unconstructible all-recursive `ent`.
        let all_rec = "typ Bad: ent = {\n\
                           con Wrap: @Bad;\n\
                       };\n\
                       fun[] main(): int = { return 0; };\n";
        let rec_errs = typecheck_fixture_errors(all_rec);
        assert!(
            rec_errs
                .iter()
                .any(|e| e.message().contains("no non-recursive base variant")),
            "expected unconstructible recursive entry rejection, got: {rec_errs:#?}"
        );
    }

    #[test]
    fn diamond_record_dag_typechecks_in_linear_time() {
        let mut src = String::from("typ D0: rec = { x: int };\n");
        for i in 1..=20 {
            src.push_str(&format!(
                "typ D{i}: rec = {{ a: D{}, b: D{} }};\n",
                i - 1,
                i - 1
            ));
        }
        src.push_str(
            "fun[] touch(v: D20): int = { return v.a.a.a.a.a.a.a.a.a.a.a.a.a.a.a.a.a.a.a.a.x; };\n\
             fun[] main(): int = { return 0; };\n",
        );
        let started = std::time::Instant::now();
        typecheck_fixture_ok(&src);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "20-level diamond record DAG took {:?} (expected linear time)",
            started.elapsed()
        );
    }

    #[test]
    fn anonymous_routines_reject_nested_fin_parameter_and_return_types() {
        let base = "typ Res()(fin): rec = { id: int };\n\
                    pro[] (Res)finalize(): non = {};\n\
                    typ Nested: rec = { items: vec[opt[Res]] };\n";
        let bad_return = format!(
            "{base}fun[] main(): int = {{\n\
                 var f = fun (): Nested = {{\n\
                     return {{ items = {{}} }};\n\
                 }};\n\
                 return 0;\n\
             }};\n"
        );
        let errors = typecheck_fixture_errors(&bad_return);
        assert!(
            errors
                .iter()
                .any(|e| e.message().contains("fin") && e.message().contains("return type")),
            "expected nested fin rejection on anonymous return type, got: {errors:?}"
        );

        let bad_param = format!(
            "{base}fun[] main(): int = {{\n\
                 var f = fun (xs: Nested): int = {{\n\
                     return 0;\n\
                 }};\n\
                 return 0;\n\
             }};\n"
        );
        let errors = typecheck_fixture_errors(&bad_param);
        assert!(
            errors
                .iter()
                .any(|e| e.message().contains("fin") && e.message().contains("parameter 'xs'")),
            "expected nested fin rejection on anonymous param type, got: {errors:?}"
        );
    }

    #[test]
    fn core_model_rejects_non_raw_pointer_types() {
        let fixture = fol_testkit::TempFixture::new("core_ptr");
        std::fs::create_dir_all(&fixture).unwrap();
        let path = fixture.join("main.fol");
        std::fs::write(&path, "fun[] take(p: ptr[int]): int = { return 0; };\n").unwrap();
        let mut stream = fol_stream::FileStream::from_file(path.to_str().unwrap()).unwrap();
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let parsed = fol_parser::ast::AstParser::new()
            .parse_package(&mut lexer)
            .unwrap();
        let resolved = fol_resolver::resolve_package(parsed).unwrap();
        let errors = Typechecker::with_config(TypecheckConfig {
            capability_model: TypecheckCapabilityModel::Core,
        })
        .check_resolved_program(resolved)
        .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::Unsupported
                    && e.message().contains("ptr[...]")),
            "expected ptr[...] rejection in core model, got: {errors:?}"
        );
    }

    #[test]
    fn inner_parameter_shadows_outer_mutable_var() {
        let src = "typ Box: rec = { x: int };\n\
                   var[mut] item: Box = { x = 1 };\n\
                   pro[] bad(item: Box): non = {\n\
                       item.x = 2;\n\
                   };\n";
        let errors = typecheck_fixture_errors(src);
        assert!(
            errors
                .iter()
                .any(|e| e.message().contains("immutable binding 'item'")),
            "expected immutable parameter error, got: {errors:?}"
        );
    }

    #[test]
    fn capability_checks_enforce_generic_bounds_entries_containers_and_sort() {
        let unbounded_generic = "fun[] need_send(T: send)(x: T): int = { return 0; };\n\
                                 fun[] outer(U)(val: U): int = { return need_send(val); };\n";
        let errors = typecheck_fixture_errors(unbounded_generic);
        assert!(
            errors.iter().any(|e| e.message().contains("'send'")),
            "expected unbounded generic U to fail T: send, got: {errors:?}"
        );

        let copy_vec = "typ Bad()(copy): rec = { xs: vec[int] };\n";
        let errors = typecheck_fixture_errors(copy_vec);
        assert!(
            errors.iter().any(|e| e.message().contains("copy")),
            "expected vec[int] field to fail copy claim, got: {errors:?}"
        );

        let entry_non_send = "typ Bad()(send): ent = {\n\
                                  con Shared: ptr[shared, int];\n\
                                  con Empty;\n\
                              };\n";
        let errors = typecheck_fixture_errors(entry_non_send);
        assert!(
            errors.iter().any(|e| e.message().contains("send")),
            "expected Entry with ptr[shared, int] to fail send, got: {errors:?}"
        );

        let owned_rc_send = "fun[] need_send(T: send)(x: T): int = { return 0; };\n\
                             pro[] bad(p: @ptr[shared, int]): non = {\n\
                                 var r: int = need_send([mov]p);\n\
                             };\n";
        let errors = typecheck_fixture_errors(owned_rc_send);
        assert!(
            errors.iter().any(|e| e.message().contains("'send'")),
            "expected @ptr[shared, int] to fail T: send, got: {errors:?}"
        );

        let sort_flt = "pro[] ok(): non = {\n\
                            var[mut] xs: vec[flt] = { 1.0, 2.0 };\n\
                            xs.sort();\n\
                        };\n";
        typecheck_fixture_ok(sort_flt);

        let sort_unorderable = "typ Unord: rec = { w: ptr[weak, int] };\n\
                                pro[] bad(): non = {\n\
                                    var[mut] xs: vec[Unord] = {};\n\
                                    xs.sort();\n\
                                };\n";
        let errors = typecheck_fixture_errors(sort_unorderable);
        assert!(
            errors.iter().any(|e| e.message().contains("ord")),
            "expected vec[Unord].sort() to require ord, got: {errors:?}"
        );

        let clone_lin = "typ Tok()(lin): rec = { id: int };\n\
                         fun[] mk(): Tok = { return { id = 1 }; };\n\
                         pro[] consume(t: Tok): non = { [mov]t; };\n\
                         pro[] bad(): non = {\n\
                             var t: Tok = mk();\n\
                             var dup: Tok = [cln]t;\n\
                             consume([mov]t);\n\
                             consume([mov]dup);\n\
                         };\n";
        let errors = typecheck_fixture_errors(clone_lin);
        assert!(
            errors.iter().any(|e| e
                .message()
                .contains("is a linear resource and cannot be duplicated")),
            "expected linear duplication message for [cln] on lin type, got: {errors:?}"
        );
    }

    #[test]
    fn deferred_block_requires_capture_for_called_local_routine_var() {
        let src = "pro[] main(): non = {\n\
                       var cb: {fun (): int} = fun[] (): int = { return 1; };\n\
                       dfr[] {\n\
                           var x: int = cb();\n\
                       };\n\
                   };\n";
        let errors = typecheck_fixture_errors(src);
        assert!(
            errors.iter().any(|e| e
                .message()
                .contains("'cb' is used inside this dfr/edf block")),
            "expected missing capture error for cb(), got: {errors:?}"
        );
    }

    #[test]
    fn container_literal_propagates_recoverable_effect() {
        let src = "fun[] risky(): int / str = { return 1; report \"e\"; };\n\
                   fun[] ok(): vec[int] = {\n\
                       var fallback: vec[int] = {};\n\
                       var xs: vec[int] = { risky(), 2 } || fallback;\n\
                       return xs;\n\
                   };\n";
        typecheck_fixture_ok(src);
    }

    #[test]
    fn generic_routine_inference_variadic_owned_and_symmetric_widening() {
        let bad_pro_cb = "fun[] apply(T)(x: T, f: {fun (v: T): int}): int = { return f(x); };\n\
                          pro[] effectful(n: int): int / str = { return n; report \"e\"; };\n\
                          pro[] bad(): non = {\n\
                              var r: int = apply(1, effectful);\n\
                          };\n";
        let errors = typecheck_fixture_errors(bad_pro_cb);
        assert!(
            !errors.is_empty(),
            "expected pro/fallible callback to fail fun(T): int generic param"
        );

        let bad_variadic_owned = "fun[] take(xs: ... @int): int = { return 0; };\n\
                                  pro[] bad(a: @int): non = {\n\
                                      var r: int = take(a);\n\
                                  };\n";
        let errors = typecheck_fixture_errors(bad_variadic_owned);
        assert!(
            errors
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::Ownership),
            "expected variadic owned arg to require explicit transfer tag, got: {errors:?}"
        );

        let symmetric = "fun[] pair(T)(a: T, b: T): T = { return a; };\n\
                         fun[] ok(o: opt[int]): opt[int] = {\n\
                             var x: opt[int] = pair(o, 42);\n\
                             var y: opt[int] = pair(42, o);\n\
                             return y;\n\
                         };\n";
        typecheck_fixture_ok(symmetric);
    }

    #[test]
    fn standard_fun_pro_conformance_channel_std_and_effect_analysis() {
        let pro_for_fun_std = "std Pure: pro = {\n\
                                   fun[] work(): int;\n\
                               };\n\
                               typ Bad()(Pure): rec = { x: int };\n\
                               pro[] (Bad)work(): int = { return 1; };\n";
        let errors = typecheck_fixture_errors(pro_for_fun_std);
        assert!(
            !errors.is_empty(),
            "expected pro implementation to fail pure fun standard requirement"
        );

        let std_channel = "std Sink: pro = {\n\
                               pro[] take(c: chn[int]): non;\n\
                           };\n\
                           typ Recv()(Sink): rec = { id: int };\n\
                           pro[] (Recv)take(c: chn[int]): non = {\n\
                               var v: opt[int] = c[rx];\n\
                           };\n";
        typecheck_fixture_ok(std_channel);

        let constrained_pro_in_fun = "std Mutator: pro = {\n\
                                          pro[] mutate(): non;\n\
                                      };\n\
                                      fun[] bad(T: Mutator)(x: T): int = {\n\
                                          x.mutate();\n\
                                          return 0;\n\
                                      };\n";
        let errors = typecheck_fixture_errors(constrained_pro_in_fun);
        assert!(
            errors.iter().any(|e| e.message().contains("pro")),
            "expected T: Mutator pro method call to fail inside fun, got: {errors:?}"
        );

        let field_sender_in_fun = "typ Holder: rec = { tx: chn[tx, int] };\n\
                                   fun[] bad(h: Holder): err[int] = {\n\
                                       return 1 | h.tx;\n\
                                   };\n";
        let errors = typecheck_fixture_errors(field_sender_in_fun);
        assert!(
            errors.iter().any(|e| e.message().contains("channel")),
            "expected field channel send 1 | h.tx to fail inside fun, got: {errors:?}"
        );
    }

    #[test]
    fn cross_package_hydration_preserves_lin_layout_mutex_and_avoids_symbol_id_collision() {
        let root = fol_testkit::TempFixture::new("p1_04_hydration");
        let dep_dir = root.join("dep");
        let app_dir = root.join("app");
        std::fs::create_dir_all(&dep_dir).unwrap();
        std::fs::create_dir_all(&app_dir).unwrap();

        std::fs::write(
            dep_dir.join("lib.fol"),
            "std[exp] Boxed(E): pro = {\n\
                 fun[] peek(): E;\n\
             };\n\
             typ[exp] Helper: rec = { v: int };\n\
             typ[exp] Cfg: rec = { port: int = 8080, host: str = \"localhost\" };\n\
             typ[exp] Tok()(lin): rec = { id: int };\n\
             fun[exp] mk_tok(): Tok = { return { id = 1 }; };\n\
             fun[exp] need_ord(T: ord)(x: T): int = { return 0; };\n\
             fun[exp] use_boxed(T: Boxed[Helper])(x: T): Helper = { return x.peek(); };\n",
        )
        .unwrap();

        std::fs::write(
            app_dir.join("main.fol"),
            "use dep: loc = { \"../dep\" };\n\
             fun[] local_id(U)(x: U): U = { return x; };\n\
             fun[] main(): int = {\n\
                 var c: dep::Cfg = {};\n\
                 var n: flt = local_id(1.5);\n\
                 var k: int = dep::need_ord(7);\n\
                 return c.port + k;\n\
             };\n",
        )
        .unwrap();

        let mut stream =
            fol_stream::FileStream::from_file(app_dir.join("main.fol").to_str().unwrap()).unwrap();
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let parsed = fol_parser::ast::AstParser::new()
            .parse_package(&mut lexer)
            .unwrap();
        let resolved = fol_resolver::resolve_package_workspace(parsed).unwrap();
        Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect(
                "imported defaults, non-colliding generic bounds, and dep::need_ord should pass",
            );

        std::fs::write(
            app_dir.join("leak.fol"),
            "use dep: loc = { \"../dep\" };\n\
             fun[] bad(): int = {\n\
                 var t: dep::Tok = dep::mk_tok();\n\
                 return 0;\n\
             };\n",
        )
        .unwrap();
        let mut stream =
            fol_stream::FileStream::from_file(app_dir.join("leak.fol").to_str().unwrap()).unwrap();
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let parsed = fol_parser::ast::AstParser::new()
            .parse_package(&mut lexer)
            .unwrap();
        let resolved = fol_resolver::resolve_package_workspace(parsed).unwrap();
        let errors = Typechecker::new()
            .check_resolved_workspace(resolved)
            .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.message().contains("linear resource")),
            "expected imported lin record leak error, got: {errors:?}"
        );
    }

    #[test]
    fn at_06_nested_generic_parameter_capability_bounds_are_enforced() {
        let check_src = |name: &str, src: &str| {
            let temp = fol_testkit::TempFixture::new(name);
            std::fs::create_dir_all(&temp).unwrap();
            let file = temp.join("main.fol");
            std::fs::write(&file, src).unwrap();
            let mut stream = fol_stream::FileStream::from_file(file.to_str().unwrap()).unwrap();
            let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
            let parsed = fol_parser::ast::AstParser::new()
                .parse_package(&mut lexer)
                .unwrap();
            let resolved = fol_resolver::resolve_package(parsed).unwrap();
            Typechecker::new().check_resolved_program(resolved)
        };

        let header = "typ Wrap(T): rec = { item: T };\n\
                      fun[] need_send(T: send)(x: T): int = { return 0; };\n\
                      fun[] need_share(T: share)(x: T): int = { return 0; };\n\
                      fun[] need_clone(T: clone)(x: T): int = { return 0; };\n\
                      fun[] need_copy(T: copy)(x: T): int = { return 0; };\n";

        assert!(
            check_src(
                "at_06_vec_send_fail",
                &format!("{header}fun[] outer(U)(xs: vec[U]): int = {{ return need_send(xs); }};")
            )
            .is_err(),
            "vec[U] without U: send must fail need_send"
        );
        assert!(
            check_src(
                "at_06_vec_send_ok",
                &format!(
                    "{header}fun[] outer(U: send)(xs: vec[U]): int = {{ return need_send(xs); }};"
                )
            )
            .is_ok(),
            "vec[U] with U: send must pass need_send"
        );
        assert!(
            check_src(
                "at_06_vec_share_cross_fail",
                &format!(
                    "{header}fun[] outer(U: send)(xs: vec[U]): int = {{ return need_share(xs); }};"
                )
            )
            .is_err(),
            "vec[U] with only U: send must fail need_share"
        );
        assert!(
            check_src(
                "at_06_vec_clone_fail",
                &format!("{header}fun[] outer(U)(xs: vec[U]): int = {{ return need_clone(xs); }};")
            )
            .is_err(),
            "vec[U] without U: clone must fail need_clone"
        );
        assert!(
            check_src(
                "at_06_opt_copy_fail",
                &format!("{header}fun[] outer(U)(x: opt[U]): int = {{ return need_copy(x); }};")
            )
            .is_err(),
            "opt[U] without U: copy must fail need_copy"
        );
        assert!(
            check_src(
                "at_06_opt_copy_ok",
                &format!(
                    "{header}fun[] outer(U: copy)(x: opt[U]): int = {{ return need_copy(x); }};"
                )
            )
            .is_ok(),
            "opt[U] with U: copy must pass need_copy"
        );
        assert!(
            check_src(
                "at_06_wrap_send_fail",
                &format!("{header}fun[] outer(U)(w: Wrap[U]): int = {{ return need_send(w); }};")
            )
            .is_err(),
            "Wrap[U] without U: send must fail need_send"
        );
    }

    #[test]
    fn at_07_cross_package_import_preserves_copy_capability_claim() {
        let root = fol_testkit::TempFixture::new("at_07_copy_claim_import");
        let dep_dir = root.join("dep");
        let app_dir = root.join("app");
        std::fs::create_dir_all(&dep_dir).unwrap();
        std::fs::create_dir_all(&app_dir).unwrap();

        std::fs::write(
            dep_dir.join("lib.fol"),
            "typ[exp] Pt()(copy): rec = { x: int, y: int };\n",
        )
        .unwrap();
        std::fs::write(
            app_dir.join("main.fol"),
            "use dep: loc = { \"../dep\" };\n\
             typ Wrap()(copy): rec = { p: dep::Pt };\n\
             fun[] need_copy(T: copy)(v: T): int = { return 0; };\n\
             fun[] main(): int = {\n\
                 var p: dep::Pt = { x = 1, y = 2 };\n\
                 var w: Wrap = { p = [cpy]p };\n\
                 return need_copy(p) + need_copy(w);\n\
             };\n",
        )
        .unwrap();

        let mut stream =
            fol_stream::FileStream::from_file(app_dir.join("main.fol").to_str().unwrap()).unwrap();
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let parsed = fol_parser::ast::AstParser::new()
            .parse_package(&mut lexer)
            .unwrap();
        let resolved = fol_resolver::resolve_package_workspace(parsed).unwrap();
        Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect("imported copy record must preserve its copy claim in downstream packages");
    }

    #[test]
    fn at_08_map_with_fin_key_rejects_mutating_container_methods() {
        let temp = fol_testkit::TempFixture::new("at_08_map_fin_key");
        std::fs::create_dir_all(&temp).unwrap();
        let file = temp.join("main.fol");
        std::fs::write(
            &file,
            "typ FinKey()(fin): rec = { id: int };\n\
             pro (FinKey)finalize(): non = { return; };\n\
             pro[] main(): int = {\n\
                 var[mut] m: map[FinKey, int] = {};\n\
                 m.clear();\n\
                 return 0;\n\
             };\n",
        )
        .unwrap();
        let mut stream = fol_stream::FileStream::from_file(file.to_str().unwrap()).unwrap();
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let parsed = fol_parser::ast::AstParser::new()
            .parse_package(&mut lexer)
            .unwrap();
        let resolved = fol_resolver::resolve_package(parsed).unwrap();
        let errors = Typechecker::new()
            .check_resolved_program(resolved)
            .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.message().contains("container of 'fin' elements")),
            "expected fin-container error for map[FinKey, int].clear(), got: {errors:?}"
        );
    }

    #[test]
    fn at_10_readonly_capture_and_destructure_enforce_mutability() {
        let check_src = |name: &str, src: &str| {
            let temp = fol_testkit::TempFixture::new(name);
            std::fs::create_dir_all(&temp).unwrap();
            let file = temp.join("main.fol");
            std::fs::write(&file, src).unwrap();
            let mut stream = fol_stream::FileStream::from_file(file.to_str().unwrap()).unwrap();
            let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
            let parsed = fol_parser::ast::AstParser::new()
                .parse_package(&mut lexer)
                .unwrap();
            let resolved = fol_resolver::resolve_package(parsed).unwrap();
            Typechecker::new().check_resolved_program(resolved)
        };

        let capture_errors = check_src(
            "at_10_readonly_capture",
            "typ Pair: rec = { left: int, right: int };\n\
             pro[] main(): int = {\n\
                 var[mut] r: Pair = { left = 1, right = 2 };\n\
                 var f = pro()[r[bor]]: int = {\n\
                     r.left = 9;\n\
                     return 0;\n\
                 };\n\
                 return 0;\n\
             };\n",
        )
        .unwrap_err();
        assert!(
            capture_errors.iter().any(|e| {
                e.kind() == TypecheckErrorKind::Ownership
                    || e.kind() == TypecheckErrorKind::BorrowMutability
                    || e.message().contains("immutable binding")
            }),
            "expected immutability/borrow error for mutation through [bor] capture, got: {capture_errors:?}"
        );

        let destructure_errors = check_src(
            "at_10_destructure_immutable",
            "typ Pair: rec = { left: int, right: int };\n\
             fun[] mk(): set[Pair, int] = { return { { left = 1, right = 2 }, 3 }; };\n\
             pro[] main(): int = {\n\
                 var[mut] p: Pair = { left = 0, right = 0 };\n\
                 {\n\
                     var p, _n = mk();\n\
                     p.left = 5;\n\
                 }\n\
                 return 0;\n\
             };\n",
        )
        .unwrap_err();
        assert!(
            destructure_errors
                .iter()
                .any(|e| e.message().contains("immutable binding")),
            "expected immutable binding error for destructure binding shadowing outer var[mut], got: {destructure_errors:?}"
        );
    }
}
