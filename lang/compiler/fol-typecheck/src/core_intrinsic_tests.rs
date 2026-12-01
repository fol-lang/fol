use super::{
    TypecheckCapabilityModel, TypecheckConfig, TypecheckError, TypecheckErrorKind, Typechecker,
};
use fol_intrinsics::{IntrinsicArity, IntrinsicCategory};

fn check(model: TypecheckCapabilityModel, source: &str) -> Result<(), Vec<TypecheckError>> {
    let fixture = fol_testkit::TempFixture::new("core_bitwise");
    std::fs::create_dir_all(&fixture).unwrap();
    let path = fixture.join("main.fol");
    std::fs::write(&path, source).unwrap();
    let mut stream = fol_stream::FileStream::from_file(path.to_str().unwrap()).unwrap();
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let parsed = fol_parser::ast::AstParser::new()
        .parse_package(&mut lexer)
        .unwrap();
    let resolved = fol_resolver::resolve_package(parsed).unwrap();
    Typechecker::with_config(TypecheckConfig {
        capability_model: model,
    })
    .check_resolved_program(resolved)
    .map(|_| ())
}

#[test]
fn core_bitwise_family_typechecks_in_every_capability_tier() {
    let entries: Vec<_> = fol_intrinsics::intrinsic_registry()
        .iter()
        .filter(|e| e.category == IntrinsicCategory::Bitwise)
        .collect();
    assert_eq!(entries.len(), 11);
    for model in [
        TypecheckCapabilityModel::Core,
        TypecheckCapabilityModel::Memo,
        TypecheckCapabilityModel::Std,
    ] {
        for entry in &entries {
            let args = match entry.arity {
                IntrinsicArity::Exactly(1) => "1",
                IntrinsicArity::Exactly(2) => "1, 1",
                _ => panic!("unexpected bitwise arity"),
            };
            let source = format!("fun[] main(): int = {{ return .{}({args}); }};", entry.name);
            check(model, &source)
                .unwrap_or_else(|errors| panic!("{} in {model:?}: {errors:?}", entry.name));
            assert!(crate::editor_intrinsic_available_in_model(
                model,
                crate::EditorIntrinsicInfo {
                    name: entry.name,
                    surface: entry.surface
                }
            ));
        }
    }
}

#[test]
fn core_bitwise_permission_keeps_operand_and_host_boundaries() {
    for model in [
        TypecheckCapabilityModel::Core,
        TypecheckCapabilityModel::Memo,
    ] {
        let errors =
            check(model, "fun[] main(): int = { return .bit_xor(true, 1); };").unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.kind() == TypecheckErrorKind::IncompatibleType),
            "{errors:?}"
        );
        for name in ["read_key", "now_ms"] {
            let errors = check(
                model,
                &format!("pro[] main(): int = {{ return .{name}(); }};"),
            )
            .unwrap_err();
            assert!(
                errors
                    .iter()
                    .any(|e| e.kind() == TypecheckErrorKind::Unsupported
                        && e.message().contains("requires hosted std support")),
                "{errors:?}"
            );
        }
    }
}

#[test]
fn process_pipe_intrinsics_enforce_host_and_argument_contracts() {
    let valid = "pro[] main(): int = { var pipe: vec[int] = .pipe_open(); var args: vec[str] = {}; return .child_spawn_io(\"cat\", args, pipe); };";
    let poll = "pro[] main(): vec[int] = { var handles: vec[int] = { 1, 2 }; return .file_poll_read(handles, 1); };";
    let sync = "pro[] main(): int = { return .file_sync(1); };";
    check(TypecheckCapabilityModel::Std, valid).unwrap();
    check(TypecheckCapabilityModel::Std, poll).unwrap();
    check(TypecheckCapabilityModel::Std, sync).unwrap();
    for model in [
        TypecheckCapabilityModel::Core,
        TypecheckCapabilityModel::Memo,
    ] {
        for source in [valid, poll, sync] {
            let errors = check(model, source).unwrap_err();
            assert!(errors
                .iter()
                .any(|error| error.kind() == TypecheckErrorKind::Unsupported));
        }
    }
    for invalid in [
        "pro[] main(): int = { var pipe: vec[int] = .pipe_open(1); return 0; };",
        "pro[] main(): int = { var args: vec[str] = {}; return .child_spawn_io(\"cat\", args, 3); };",
        "pro[] main(): int = { var args: vec[int] = {}; return .child_spawn_io(\"cat\", args, args); };",
        "pro[] main(): vec[int] = { var handles: vec[str] = {}; return .file_poll_read(handles, 1); };",
        "pro[] main(): int = { return .file_sync(\"bad\"); };",
    ] {
        assert!(check(TypecheckCapabilityModel::Std, invalid).is_err());
    }
}

#[test]
fn process_pipe_intrinsics_are_procedural_not_pure() {
    for (name, result, body) in [
        ("pipe_open", "vec[int]", "return .pipe_open();"),
        ("child_spawn_io", "int", "var args: vec[str] = {}; var streams: vec[int] = { -1, -1, -1 }; return .child_spawn_io(\"cat\", args, streams);"),
        ("file_poll_read", "vec[int]", "var handles: vec[int] = { 1, 2 }; return .file_poll_read(handles, 1);"),
        ("file_sync", "int", "return .file_sync(1);"),
    ] {
        check(TypecheckCapabilityModel::Std, &format!("pro[] main(): {result} = {{ {body} }};")).unwrap();
        let errors = check(TypecheckCapabilityModel::Std, &format!("fun[] main(): {result} = {{ {body} }};")).unwrap_err();
        assert!(errors.iter().any(|error| error.message().contains(name) && error.message().contains("a 'fun' is pure")), "{errors:?}");
    }
}
