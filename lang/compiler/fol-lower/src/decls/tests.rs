#![cfg(test)]
use super::{
    lower_alias_declarations, lower_entry_declarations, lower_global_declarations,
    lower_record_declarations, lower_routine_decl, lower_routine_declarations,
    lower_routine_signatures, synthesize_structural_runtime_type_declarations,
};
use crate::{
    types::LoweredType, LoweredBuiltinType, LoweredFieldLayout, LoweredPackage,
    LoweredTypeDeclKind, LoweredVariantLayout,
};
use fol_parser::ast::{AstNode, AstParser, FolType, Parameter};
use fol_resolver::resolve_package_workspace;
use fol_stream::FileStream;
use fol_typecheck::Typechecker;

/// The key of the type declared as `name` in the package.
fn nominal_of(package: &fol_typecheck::TypedPackage, name: &str) -> String {
    let program = &package.program;
    let symbol = program
        .all_typed_symbols()
        .map(|symbol| symbol.symbol_id)
        .find(|symbol| {
            program
                .resolved()
                .symbol(*symbol)
                .is_some_and(|symbol| symbol.name == name)
        })
        .expect("the type should be declared");
    format!("{}#{}::{name}", package.identity.canonical_root, symbol.0)
}

#[test]
fn declaration_lowering_maps_top_level_routine_signatures_to_lowered_types() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_routine_sig")
        .with_file("fol_lower_routine_sig.fol");
    std::fs::write(
        &fixture,
        "fun[] greet(count: int): str = { return \"ok\"; };",
    )
    .expect("should write lowering signature fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");
    let lowered_workspace = crate::LoweringSession::new(typed.clone())
        .lower_workspace()
        .expect("workspace lowering should succeed");
    let typed_package = typed.entry_package();
    let mut lowered_package =
        LoweredPackage::new(crate::LoweredPackageId(0), typed_package.identity.clone());
    lowered_package.checked_type_map = lowered_workspace.entry_package().checked_type_map.clone();

    lower_routine_signatures(typed_package, &mut lowered_package)
        .expect("top-level routine signatures should lower cleanly");

    let lowered_signature = lowered_package
        .routine_signatures
        .values()
        .next()
        .expect("routine signature should be recorded");
    let signature = lowered_workspace
        .type_table()
        .get(*lowered_signature)
        .expect("lowered signature type should exist");

    match signature {
        LoweredType::Routine(signature) => {
            assert_eq!(
                lowered_workspace.type_table().get(signature.params[0]),
                Some(&LoweredType::Builtin(LoweredBuiltinType::Int(
                    fol_types::IntWidth::DEFAULT
                )))
            );
            assert_eq!(
                signature
                    .return_type
                    .and_then(|type_id| lowered_workspace.type_table().get(type_id)),
                Some(&LoweredType::Builtin(LoweredBuiltinType::Str))
            );
        }
        other => panic!("expected lowered routine type, got {other:?}"),
    }
}

#[test]
fn declaration_lowering_supports_generic_routines_in_the_lowered_workspace() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_generic_routine_m1")
        .with_file("fol_lower_generic_routine_m1.fol");
    std::fs::write(
        &fixture,
        "fun pick(T)(value: T): T = { return value; };\nfun[] main(): int = { return pick(7); };",
    )
    .expect("should write generic routine lowering fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");

    let lowered = crate::LoweringSession::new(typed)
        .lower_workspace()
        .expect("generic routine lowering should succeed");
    assert!((0..lowered.type_table().len()).any(|index| matches!(
        lowered.type_table().get(crate::LoweredTypeId(index)),
        Some(LoweredType::GenericParameter { name }) if name == "T"
    )));
}

#[test]
fn declaration_lowering_supports_multi_param_generic_routines_in_the_lowered_workspace() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_generic_routine_pair_m1")
        .with_file("fol_lower_generic_routine_pair_m1.fol");
    std::fs::write(
        &fixture,
        "fun pair(T)(left: T, right: T): T = { return right; };\nfun[] main(): int = { return pair(1, 2); };",
    )
    .expect("should write generic pair lowering fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");

    let lowered = crate::LoweringSession::new(typed)
        .lower_workspace()
        .expect("generic pair lowering should succeed");
    assert!(
        (0..lowered.type_table().len())
            .filter(|index| matches!(
                lowered.type_table().get(crate::LoweredTypeId(*index)),
                Some(LoweredType::GenericParameter { .. })
            ))
            .count()
            >= 1
    );
}

#[test]
fn declaration_lowering_supports_return_only_generic_routines_in_the_lowered_workspace() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_generic_return_only_m1")
        .with_file("fol_lower_generic_return_only_m1.fol");
    std::fs::write(
        &fixture,
        "fun make(T)(): T = { panic(\"boom\"); };\nfun[] main(): int = { return 0; };",
    )
    .expect("should write generic return-only lowering fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");

    crate::LoweringSession::new(typed)
        .lower_workspace()
        .expect("generic return-only lowering should succeed");
}

#[test]
fn declaration_lowering_supports_generic_routines_with_default_params_in_the_lowered_workspace() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_generic_defaults_m1")
        .with_file("fol_lower_generic_defaults_m1.fol");
    std::fs::write(
        &fixture,
        "fun pick(T)(value: T, fallback: int = 1): T = { return value; };\nfun[] main(): int = { return pick(7); };",
    )
    .expect("should write generic default-params lowering fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");

    crate::LoweringSession::new(typed)
        .lower_workspace()
        .expect("generic default-params lowering should succeed");
}

#[test]
fn declaration_lowering_records_protocol_standards_and_conformances() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_standard_protocol_m2")
        .with_file("fol_lower_standard_protocol_m2.fol");
    std::fs::write(
        &fixture,
        concat!(
            "std geo: pro = {\n",
            "    fun area(): int;\n",
            "};\n",
            "typ Rect()(geo): rec = {\n",
            "    var width: int;\n",
            "};\n",
            "fun (Rect)area(): int = {\n",
            "    return 1;\n",
            "};\n",
            "fun[] main(): int = {\n",
            "    return 0;\n",
            "};\n",
        ),
    )
    .expect("should write standard lowering fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");

    let lowered = crate::LoweringSession::new(typed)
        .lower_workspace()
        .expect("protocol standard lowering should now succeed");
    let entry_package = lowered.entry_package();

    assert_eq!(entry_package.standards.len(), 1);
    assert_eq!(entry_package.conformances.len(), 1);
    let standard = entry_package
        .standards
        .values()
        .next()
        .expect("lowered package should retain the protocol standard");
    assert_eq!(standard.name, "geo");
    assert_eq!(standard.required_routines.len(), 1);
    assert_eq!(standard.required_routines[0].name, "area");
}

#[test]
fn declaration_lowering_records_aliases_as_erased_runtime_shapes() {
    let fixture =
        fol_testkit::TempFixture::new("fol_lower_alias_decl").with_file("fol_lower_alias_decl.fol");
    std::fs::write(
        &fixture,
        "ali Counter: int;\nfun[] main(value: Counter): Counter = { return value; };",
    )
    .expect("should write lowering alias fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");
    let lowered_workspace = crate::LoweringSession::new(typed.clone())
        .lower_workspace()
        .expect("workspace lowering should succeed");
    let typed_package = typed.entry_package();
    let mut lowered_package =
        LoweredPackage::new(crate::LoweredPackageId(0), typed_package.identity.clone());
    lowered_package.checked_type_map = lowered_workspace.entry_package().checked_type_map.clone();

    lower_alias_declarations(typed_package, &mut lowered_package)
        .expect("aliases should lower as erased runtime declarations");

    let alias_decl = lowered_package
        .type_decls
        .values()
        .next()
        .expect("alias declaration should be recorded");
    assert_eq!(alias_decl.name, "Counter");
    assert_eq!(
        lowered_workspace.type_table().get(alias_decl.runtime_type),
        Some(&LoweredType::Builtin(LoweredBuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
    assert_eq!(
        alias_decl.kind,
        LoweredTypeDeclKind::Alias {
            target_type: alias_decl.runtime_type
        }
    );
}

#[test]
fn declaration_lowering_records_explicit_record_field_layouts() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_record_decl")
        .with_file("fol_lower_record_decl.fol");
    std::fs::write(
        &fixture,
        "typ Point: rec = { x: int, y: str };\nfun[] main(): int = { return 0; };",
    )
    .expect("should write lowering record fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");
    let lowered_workspace = crate::LoweringSession::new(typed.clone())
        .lower_workspace()
        .expect("workspace lowering should succeed");
    let typed_package = typed.entry_package();
    let mut lowered_package =
        LoweredPackage::new(crate::LoweredPackageId(0), typed_package.identity.clone());
    lowered_package.checked_type_map = lowered_workspace.entry_package().checked_type_map.clone();

    lower_record_declarations(typed_package, &mut lowered_package)
        .expect("record declarations should lower cleanly");

    let record_decl = lowered_package
        .type_decls
        .values()
        .next()
        .expect("record declaration should be recorded");

    assert_eq!(record_decl.name, "Point");
    assert_eq!(
        record_decl.kind,
        LoweredTypeDeclKind::Record {
            fields: vec![
                LoweredFieldLayout {
                    name: "x".to_string(),
                    type_id: lowered_workspace.entry_package().checked_type_map
                        [&typed_package.program.builtin_types().int],
                },
                LoweredFieldLayout {
                    name: "y".to_string(),
                    type_id: lowered_workspace.entry_package().checked_type_map
                        [&typed_package.program.builtin_types().str_],
                },
            ],
        }
    );
    assert_eq!(
        lowered_workspace.type_table().get(record_decl.runtime_type),
        Some(&LoweredType::Record {
            fields: std::collections::BTreeMap::from([
                (
                    "x".to_string(),
                    lowered_workspace.entry_package().checked_type_map
                        [&typed_package.program.builtin_types().int],
                ),
                (
                    "y".to_string(),
                    lowered_workspace.entry_package().checked_type_map
                        [&typed_package.program.builtin_types().str_],
                ),
            ]),
            finalized: false,
            nominal: Some(nominal_of(typed_package, &record_decl.name)),
        })
    );
}

#[test]
fn declaration_lowering_records_explicit_entry_variant_layouts() {
    let fixture =
        fol_testkit::TempFixture::new("fol_lower_entry_decl").with_file("fol_lower_entry_decl.fol");
    std::fs::write(
        &fixture,
        "typ Outcome: ent = { var Ok: int = 1; var Err: str = \"broken\" };\nfun[] main(): int = { return 0; };",
    )
    .expect("should write lowering entry fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");
    let lowered_workspace = crate::LoweringSession::new(typed.clone())
        .lower_workspace()
        .expect("workspace lowering should succeed");
    let typed_package = typed.entry_package();
    let mut lowered_package =
        LoweredPackage::new(crate::LoweredPackageId(0), typed_package.identity.clone());
    lowered_package.checked_type_map = lowered_workspace.entry_package().checked_type_map.clone();

    lower_entry_declarations(typed_package, &mut lowered_package)
        .expect("entry declarations should lower cleanly");

    let entry_decl = lowered_package
        .type_decls
        .values()
        .next()
        .expect("entry declaration should be recorded");

    assert_eq!(
        entry_decl.kind,
        LoweredTypeDeclKind::Entry {
            // Declared `{ Ok, Err }`, and that is the lowered order: M4 made
            // variant order and tags follow the source, because a discriminant
            // is a value written to files and sent over wires.
            variants: vec![
                LoweredVariantLayout {
                    name: "Ok".to_string(),
                    payload_type: Some(
                        lowered_workspace.entry_package().checked_type_map
                            [&typed_package.program.builtin_types().int],
                    ),
                    discriminant: 0,
                    explicit: false,
                },
                LoweredVariantLayout {
                    name: "Err".to_string(),
                    payload_type: Some(
                        lowered_workspace.entry_package().checked_type_map
                            [&typed_package.program.builtin_types().str_],
                    ),
                    discriminant: 1,
                    explicit: false,
                },
            ],
        }
    );
    assert_eq!(
        lowered_workspace.type_table().get(entry_decl.runtime_type),
        Some(&LoweredType::Entry {
            finalized: false,
            nominal: Some(nominal_of(typed_package, "Outcome")),
            variants: std::collections::BTreeMap::from([
                (
                    "Err".to_string(),
                    Some(
                        lowered_workspace.entry_package().checked_type_map
                            [&typed_package.program.builtin_types().str_],
                    ),
                ),
                (
                    "Ok".to_string(),
                    Some(
                        lowered_workspace.entry_package().checked_type_map
                            [&typed_package.program.builtin_types().int],
                    ),
                ),
            ]),
        })
    );
}

#[test]
fn declaration_lowering_synthesizes_runtime_decls_for_instantiated_generic_records() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_generic_type_record")
        .with_file("fol_lower_generic_type_record.fol");
    std::fs::write(
        &fixture,
        "typ Box(T): rec = {\n    value: T\n};\nfun[] read(value: Box[int]): int = { return value.value; };\nfun[] main(): int = { return 0; };",
    )
    .expect("should write generic type lowering fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");
    let lowered_workspace = crate::LoweringSession::new(typed.clone())
        .lower_workspace()
        .expect("workspace lowering should succeed");
    let typed_package = typed.entry_package();
    let mut lowered_package =
        LoweredPackage::new(crate::LoweredPackageId(0), typed_package.identity.clone());
    lowered_package.checked_type_map = lowered_workspace.entry_package().checked_type_map.clone();

    lower_record_declarations(typed_package, &mut lowered_package)
        .expect("record declarations should lower cleanly");
    synthesize_structural_runtime_type_declarations(typed_package, &mut lowered_package)
        .expect("instantiated generic runtime declarations should synthesize cleanly");

    let read_signature = lowered_workspace
        .entry_package()
        .routine_signatures
        .values()
        .find_map(
            |signature_id| match lowered_workspace.type_table().get(*signature_id) {
                Some(LoweredType::Routine(signature)) if signature.params.len() == 1 => {
                    Some(signature.params[0])
                }
                _ => None,
            },
        )
        .expect("read routine signature should retain its parameter type");

    let synthesized = lowered_package
        .type_decls
        .values()
        .find(|type_decl| type_decl.runtime_type == read_signature)
        .expect("instantiated generic record runtime type should get a lowered declaration");

    assert_eq!(synthesized.name, "Box");
    let int = lowered_workspace.entry_package().checked_type_map
        [&typed_package.program.builtin_types().int];
    assert_eq!(
        lowered_workspace.type_table().get(synthesized.runtime_type),
        Some(&LoweredType::Record {
            fields: std::collections::BTreeMap::from([("value".to_string(), int)]),
            finalized: false,
            nominal: Some(nominal_of(typed_package, "Box")),
        })
    );
    assert_eq!(
        lowered_workspace
            .type_table()
            .record_instance_args(synthesized.runtime_type),
        Some(&[int][..])
    );
    assert_eq!(
        lowered_workspace
            .type_table()
            .render_type(synthesized.runtime_type),
        "Box[int]"
    );
}

#[test]
fn generic_owned_and_pointer_fields_only_emit_concrete_runtime_decls() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_generic_memory_fields")
        .with_file("fol_lower_generic_memory_fields.fol");
    std::fs::write(
        &fixture,
        "typ OwnedBox(T): rec = { value: @T };\n\
         typ PointerBox(T): rec = { value: ptr[T] };\n\
         fun[] read_owned(value: OwnedBox[int]): int = { return 0; };\n\
         fun[] read_pointer(value: PointerBox[int]): int = { return 0; };\n\
         fun[] main(): int = { return 0; };\n",
    )
    .expect("should write generic memory-field lowering fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");
    let lowered = crate::LoweringSession::new(typed)
        .lower_workspace()
        .expect("generic memory-field lowering should succeed");
    let package = lowered.entry_package();

    for routine_name in ["read_owned", "read_pointer"] {
        let routine = package
            .routine_decls
            .values()
            .find(|routine| routine.name == routine_name)
            .expect("generic memory-field reader should lower");
        let signature = routine
            .signature
            .and_then(|signature| lowered.type_table().get(signature))
            .and_then(|signature| match signature {
                LoweredType::Routine(signature) => Some(signature),
                _ => None,
            })
            .expect("reader should retain a lowered routine signature");
        let parameter_type = signature.params[0];

        assert!(
            package
                .type_decls
                .values()
                .any(|decl| decl.runtime_type == parameter_type),
            "{routine_name} parameter type must retain a concrete runtime declaration"
        );
    }
}

#[test]
fn declaration_lowering_records_top_level_globals_with_storage_types() {
    let fixture =
        fol_testkit::TempFixture::new("fol_lower_globals").with_file("fol_lower_globals.fol");
    std::fs::write(&fixture, "var count: int = 1;\nlab label: str = \"ok\";")
        .expect("should write lowering global fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");
    let lowered_workspace = crate::LoweringSession::new(typed.clone())
        .lower_workspace()
        .expect("workspace lowering should succeed");
    let typed_package = typed.entry_package();
    let mut lowered_package =
        LoweredPackage::new(crate::LoweredPackageId(0), typed_package.identity.clone());
    lowered_package.checked_type_map = lowered_workspace.entry_package().checked_type_map.clone();
    let mut next_global_index = 0;

    lower_global_declarations(typed_package, &mut lowered_package, &mut next_global_index)
        .expect("top-level globals should lower cleanly");

    assert_eq!(lowered_package.globals.len(), 2);
    let globals = lowered_package
        .globals
        .iter()
        .map(|id| {
            lowered_package
                .global_decls
                .get(id)
                .expect("global id should resolve")
        })
        .collect::<Vec<_>>();
    assert_eq!(globals[0].name, "count");
    assert!(globals[0].mutable);
    assert_eq!(
        lowered_workspace.type_table().get(globals[0].type_id),
        Some(&LoweredType::Builtin(LoweredBuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
    assert_eq!(globals[1].name, "label");
    assert!(!globals[1].mutable);
    assert_eq!(
        lowered_workspace.type_table().get(globals[1].type_id),
        Some(&LoweredType::Builtin(LoweredBuiltinType::Str))
    );
}

#[test]
fn declaration_lowering_records_routine_shells_with_parameter_locals() {
    let fixture =
        fol_testkit::TempFixture::new("fol_lower_routines").with_file("fol_lower_routines.fol");
    std::fs::write(
        &fixture,
        "fun[] add(left: int, right: int): int = { return left; };",
    )
    .expect("should write lowering routine fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");
    let lowered_workspace = crate::LoweringSession::new(typed.clone())
        .lower_workspace()
        .expect("workspace lowering should succeed");
    let typed_package = typed.entry_package();
    let mut lowered_package =
        LoweredPackage::new(crate::LoweredPackageId(0), typed_package.identity.clone());
    lowered_package.checked_type_map = lowered_workspace.entry_package().checked_type_map.clone();
    lower_routine_signatures(typed_package, &mut lowered_package)
        .expect("routine signatures should lower cleanly");
    let mut next_routine_index = 0;

    lower_routine_declarations(typed_package, &mut lowered_package, &mut next_routine_index)
        .expect("top-level routines should lower cleanly");

    assert_eq!(lowered_package.routines.len(), 1);
    let routine = lowered_package
        .routine_decls
        .get(&lowered_package.routines[0])
        .expect("routine id should resolve");
    assert_eq!(routine.name, "add");
    assert_eq!(routine.params.len(), 2);
    assert_eq!(routine.entry_block, crate::LoweredBlockId(0));
    assert_eq!(
        routine
            .params
            .iter()
            .map(|local_id| routine
                .locals
                .get(*local_id)
                .and_then(|local| local.name.clone()))
            .collect::<Vec<_>>(),
        vec![Some("left".to_string()), Some("right".to_string())]
    );
}

#[test]
fn declaration_lowering_reports_missing_parameter_symbol_matches_explicitly() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_missing_param")
        .with_file("fol_lower_missing_param.fol");
    std::fs::write(&fixture, "fun[] add(left: int): int = { return left; };")
        .expect("should write lowering routine fixture");

    let mut stream = FileStream::from_file(fixture.to_str().expect("utf8 temp path"))
        .expect("Should open lowering fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering fixture should parse");
    let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering fixture should typecheck");
    let lowered_workspace = crate::LoweringSession::new(typed.clone())
        .lower_workspace()
        .expect("workspace lowering should succeed");
    let typed_package = typed.entry_package();
    let mut lowered_package =
        LoweredPackage::new(crate::LoweredPackageId(0), typed_package.identity.clone());
    lowered_package.checked_type_map = lowered_workspace.entry_package().checked_type_map.clone();
    lower_routine_signatures(typed_package, &mut lowered_package)
        .expect("routine signatures should lower cleanly");

    let source_unit = typed_package
        .program
        .resolved()
        .syntax()
        .source_units
        .first()
        .expect("fixture source unit should exist");
    let AstNode::FunDecl {
        name, syntax_id, ..
    } = &source_unit.items[0].node
    else {
        panic!("fixture should retain one function declaration");
    };
    let symbol_id = super::find_local_symbol_id(
        &typed_package.program,
        fol_resolver::SourceUnitId(0),
        fol_resolver::SymbolKind::Routine,
        name,
    )
    .expect("routine symbol should exist");
    let mut next_routine_index = 0;
    let error = lower_routine_decl(
        typed_package,
        &lowered_package,
        symbol_id,
        fol_resolver::SourceUnitId(0),
        name,
        *syntax_id,
        &[Parameter {
            name: "missing".to_string(),
            param_type: FolType::Int {
                size: None,
                signed: true,
            },
            is_borrowable: false,
            is_mutable_borrow: false,
            is_mutex: false,
            is_variadic: false,
            default: None,
            syntax_id: None,
        }],
        &mut next_routine_index,
    )
    .expect_err("mismatched parameter names should stay explicit");

    assert_eq!(error.kind(), crate::LoweringErrorKind::InvalidInput);
    assert!(
        error
            .message()
            .contains("routine parameter 'missing' does not map to a resolved symbol in its lowered scope"),
        "missing parameter matches should report the lowered-scope guard explicitly, got: {error:?}",
    );
}

#[test]
fn declaration_lowering_keeps_local_and_imported_packages_separate() {
    use std::fs;

    let root = fol_testkit::TempFixture::new("fol_lower_decl_parity");
    let app_dir = root.join("app");
    let shared_dir = root.join("shared");
    fs::create_dir_all(&app_dir).expect("should create app dir");
    fs::create_dir_all(&shared_dir).expect("should create shared dir");
    fs::write(
        app_dir.join("main.fol"),
        "use shared: loc = {\"../shared\"};\nfun[] main(): int = { return shared::answer(); };",
    )
    .expect("should write app entry");
    fs::write(
        shared_dir.join("lib.fol"),
        "ali Counter: int;\nvar[exp] base: int = 7;\nfun[exp] answer(): int = { return base; };",
    )
    .expect("should write shared library");

    let mut stream = FileStream::from_folder(app_dir.to_str().expect("utf8 temp path"))
        .expect("should open folder fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("Lowering folder fixture should parse");
    let resolved =
        resolve_package_workspace(syntax).expect("Lowering folder fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("Lowering folder fixture should typecheck");

    let lowered = crate::LoweringSession::new(typed)
        .lower_workspace()
        .expect("declaration lowering should succeed across imported packages");

    let app_package = lowered
        .packages()
        .find(|package| package.identity.display_name == "app")
        .expect("entry package should exist");
    let shared_package = lowered
        .packages()
        .find(|package| package.identity.display_name == "shared")
        .expect("imported package should exist");

    assert_eq!(app_package.global_decls.len(), 0);
    assert_eq!(app_package.type_decls.len(), 0);
    assert_eq!(app_package.routine_decls.len(), 1);
    assert_eq!(shared_package.type_decls.len(), 1);
    assert_eq!(shared_package.global_decls.len(), 1);
    assert_eq!(shared_package.routine_decls.len(), 1);
    assert!(
        app_package
            .symbol_ownership
            .values()
            .any(|ownership| ownership.mounted_from.is_some()),
        "entry package should retain mounted imported symbol ownership"
    );
    assert!(
        shared_package
            .symbol_ownership
            .values()
            .all(|ownership| ownership.mounted_from.is_none()),
        "owning package should not lower imported shells as local declarations"
    );
}

#[test]
fn at_04_asm_layout_constants_resolve_per_module_scope() {
    use std::fs;

    let root = fol_testkit::TempFixture::new("fol_lower_at_04_asm_scope");
    let alpha_dir = root.join("alpha");
    let beta_dir = root.join("beta");
    fs::create_dir_all(&alpha_dir).expect("should create alpha dir");
    fs::create_dir_all(&beta_dir).expect("should create beta dir");
    fs::write(
        root.join("main.fol"),
        "fun[] main(): int[64] = { return alpha::alpha_size() + beta::beta_size(); };\n",
    )
    .expect("should write main");
    fs::write(
        alpha_dir.join("header.fol"),
        concat!(
            "typ Header: rec = { a: int[64] };\n",
            "asm[exp, x86_64] alpha_size(): int[64] = {\n",
            "    mov $ret, .sizeof(Header);\n",
            "    ret;\n",
            "};\n",
        ),
    )
    .expect("should write alpha module");
    fs::write(
        beta_dir.join("header.fol"),
        concat!(
            "typ Header: rec = { a: int[64], b: int[64] };\n",
            "asm[exp, x86_64] beta_size(): int[64] = {\n",
            "    mov $ret, .sizeof(Header);\n",
            "    ret;\n",
            "};\n",
        ),
    )
    .expect("should write beta module");

    let mut stream = FileStream::from_folder(root.to_str().expect("utf8 temp path"))
        .expect("should open folder fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .expect("multi-module asm fixture should parse");
    let resolved =
        resolve_package_workspace(syntax).expect("multi-module asm fixture should resolve");
    let typed = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("multi-module asm fixture should typecheck");
    let lowered = crate::LoweringSession::new(typed)
        .lower_workspace()
        .expect("multi-module asm fixture should lower");

    let entry = lowered.entry_package();
    let alpha = entry
        .routine_decls
        .values()
        .find(|r| r.name == "alpha_size")
        .expect("alpha_size routine should exist");
    let beta = entry
        .routine_decls
        .values()
        .find(|r| r.name == "beta_size")
        .expect("beta_size routine should exist");

    assert_eq!(
        alpha
            .asm_spec
            .as_ref()
            .and_then(|s| s.layout_consts.get(".sizeof(Header)"))
            .copied(),
        Some(8)
    );
    assert_eq!(
        beta.asm_spec
            .as_ref()
            .and_then(|s| s.layout_consts.get(".sizeof(Header)"))
            .copied(),
        Some(16)
    );
}
