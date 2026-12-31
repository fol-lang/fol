use super::header;
use fol_abi::*;

fn target() -> fol_types::ResolvedTarget {
    fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap()
}

fn scalar_routine(
    table: &mut AbiTypeTable,
    symbol: &str,
    param: AbiScalar,
    result: Option<AbiScalar>,
    error: Option<AbiScalar>,
) -> ForeignRoutine {
    let param_id = table.intern(AbiType::Scalar(param));
    let result_id = match result {
        Some(scalar) => table.intern(AbiType::Scalar(scalar)),
        None => table.intern(AbiType::Void),
    };
    let error_contract = match error {
        Some(scalar) => AbiErrorContract::Recoverable {
            error_type: table.intern(AbiType::Scalar(scalar)),
        },
        None => AbiErrorContract::Infallible,
    };
    ForeignRoutine {
        handle: None,
        fol_path: format!("api::{symbol}"),
        symbol: symbol.to_string(),
        facing: AbiFacing::Export,
        convention: AbiCallingConvention::C,
        parameters: vec![AbiParameter {
            name: "value".to_string(),
            type_id: param_id,
            direction: AbiDirection::In,
        }],
        result: result_id,
        result_place: Default::default(),
        error: error_contract,
        selection: ExportSelection {
            package_visible: true,
            abi_selected: true,
        },
        effects: AbiEffects::default(),
        origin: AbiSourceOrigin::default(),
    }
}

fn surface(routines: Vec<ForeignRoutine>, types: AbiTypeTable) -> ResolvedAbiSurface {
    ResolvedAbiSurface {
        artifact: "demo".to_string(),
        major: 1,
        minor: 0,
        interface: ForeignInterfaceTemplate {
            types,
            routines,
            releases: Vec::new(),
        }
        .resolve(target()),
    }
}

#[test]
fn arch_entry_tag_and_cpp_keyword_fields_render_valid_c() {
    let mut table = AbiTypeTable::new();
    let i32_id = table.intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::I32)));
    let entry_id = table.intern(AbiType::Entry {
        name: "Kind".to_string(),
        tag: fol_types::IntWidth::Arch,
        variants: vec![
            AbiVariant {
                name: "default".to_string(),
                discriminant: 0,
                payload: Some(i32_id),
            },
            AbiVariant {
                name: "class".to_string(),
                discriminant: 1,
                payload: None,
            },
        ],
    });
    let record_id = table.intern(AbiType::Record {
        name: "Item".to_string(),
        fields: vec![
            AbiField {
                name: "class".to_string(),
                type_id: i32_id,
            },
            AbiField {
                name: "default".to_string(),
                type_id: i32_id,
            },
        ],
        align: None,
    });
    let _ = (entry_id, record_id);

    let hdr = header::render_header(&surface(Vec::new(), table));
    assert!(hdr.contains("sizeof(((fol_kind_t *)0)->tag) == 8"));
    assert!(hdr.contains("int32_t default_;"));
    assert!(hdr.contains("int32_t class_;"));
    assert!(hdr.contains("offsetof(fol_item_t, class_)"));
    assert!(hdr.contains("offsetof(fol_item_t, default_)"));
}

#[test]
fn nested_namespace_abi_export_names_one_routine() {
    let fixture = fol_testkit::TempFixture::new("fol_backend_nested_abi_export");
    let app_root = fixture.path().join("app");
    std::fs::create_dir_all(app_root.join("fmt/math")).expect("nested dir");
    std::fs::write(
        app_root.join("main.fol"),
        "fun[] main(): int = {\n    return fmt::math::answer();\n};\n",
    )
    .expect("main");
    std::fs::write(
        app_root.join("fmt/root.fol"),
        "fun[] answer(): int = {\n    return 1;\n};\n",
    )
    .expect("fmt root");
    std::fs::write(
        app_root.join("fmt/math/lib.fol"),
        "fun[] answer(): int = {\n    return 9;\n};\n",
    )
    .expect("fmt math");

    let lowered = crate::testing::lowered_workspace_from_entry_path(&app_root);
    let session = crate::BackendSession::new(lowered);
    let export = fol_abi::ExportRequest {
        routine: "fmt::math::answer".to_string(),
        symbol: "fol_fmt_math_answer".to_string(),
        ..Default::default()
    };
    let set = fol_lower::abi::ExportSet {
        major: 1,
        exports: vec![export],
        ..Default::default()
    };
    super::surface::resolve_surface(&session, "nested", &set, target())
        .expect("nested namespace export resolves");
    let (package, routine) =
        fol_lower::abi::find_exported_routine(session.workspace(), "fmt::math::answer")
            .expect("the routine is found");
    let unit = package
        .source_units
        .iter()
        .find(|unit| Some(unit.source_unit_id) == routine.source_unit_id)
        .expect("the routine has a source unit");
    assert!(unit.namespace.ends_with("fmt::math"), "{}", unit.namespace);
}

/// The header defines every status value.
#[test]
fn the_header_defines_every_status() {
    let rendered = header::render_header(&surface(Vec::new(), AbiTypeTable::new()));
    for (name, value, _) in fol_abi::STATUS_VALUES {
        let spelled = if *value < 0 {
            format!("({value})")
        } else {
            value.to_string()
        };
        assert!(
            rendered.contains(&format!("#define {name} {spelled}")),
            "{name}"
        );
    }
}

/// The header matches the frozen section 4.16 shape.
#[test]
fn the_header_matches_the_frozen_shape() {
    let mut table = AbiTypeTable::new();
    let routine = scalar_routine(
        &mut table,
        "fol_demo_add",
        AbiScalar::Int(fol_types::IntWidth::I64),
        Some(AbiScalar::Int(fol_types::IntWidth::I64)),
        None,
    );
    let rendered = header::render_header(&surface(vec![routine], table));

    assert_eq!(header::include_guard("demo"), "FOL_DEMO_H");
    assert!(rendered.contains("#ifndef FOL_DEMO_H"));
    assert!(rendered.contains("typedef int32_t fol_status_t;"));
    assert!(rendered.contains("typedef uint8_t fol_bool_t;"));
    assert!(rendered.contains("typedef uint32_t fol_char_t;"));
    assert!(rendered.contains("#define FOL_STATUS_OK 0"));
    assert!(rendered.contains("#define FOL_STATUS_INVALID_ARGUMENT (-1)"));
    assert!(rendered.contains("extern \"C\" {"));
    assert!(rendered.contains("fol_status_t fol_demo_add(int64_t value, int64_t *out_result);"));
    assert!(rendered.ends_with("#endif /* FOL_DEMO_H */\n"));
}

/// A guard cannot collide across artifacts, and non-identifier characters are
/// replaced.
#[test]
fn include_guards_are_derived_safely() {
    assert_eq!(header::include_guard("my-lib"), "FOL_MY_LIB_H");
    assert_eq!(header::include_guard("a.b"), "FOL_A_B_H");
    assert_ne!(
        header::include_guard("demo"),
        header::include_guard("demo2")
    );
}

/// Two clean renders are byte-identical, and routine declaration order does not
/// change the header.
#[test]
fn the_header_is_deterministic_and_order_independent() {
    let build = |reversed: bool| {
        let mut table = AbiTypeTable::new();
        let add = scalar_routine(
            &mut table,
            "fol_demo_add",
            AbiScalar::Int(fol_types::IntWidth::I64),
            Some(AbiScalar::Int(fol_types::IntWidth::I64)),
            None,
        );
        let sub = scalar_routine(
            &mut table,
            "fol_demo_sub",
            AbiScalar::Int(fol_types::IntWidth::I64),
            Some(AbiScalar::Int(fol_types::IntWidth::I64)),
            None,
        );
        let routines = if reversed {
            vec![sub, add]
        } else {
            vec![add, sub]
        };
        header::render_header(&surface(routines, table))
    };
    assert_eq!(build(false), build(false));
    assert_eq!(build(false), build(true));
}

/// A borrowed `str` parameter is declared as a view struct.
#[test]
fn a_borrowed_string_parameter_is_a_view() {
    let mut table = AbiTypeTable::new();
    let view = table.intern(AbiType::BorrowedString);
    let result = table.intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::I64)));
    let routine = ForeignRoutine {
        handle: None,
        fol_path: "api::text_length".to_string(),
        symbol: "fol_demo_text_length".to_string(),
        facing: AbiFacing::Export,
        convention: AbiCallingConvention::C,
        parameters: vec![AbiParameter {
            name: "text".to_string(),
            type_id: view,
            direction: AbiDirection::In,
        }],
        result,
        result_place: Default::default(),
        error: AbiErrorContract::Infallible,
        selection: ExportSelection {
            package_visible: true,
            abi_selected: true,
        },
        effects: AbiEffects::default(),
        origin: AbiSourceOrigin::default(),
    };

    let header = header::render_header(&surface(vec![routine], table));
    assert!(header.contains("} fol_str_view_t;"));
    assert!(header.contains("fol_str_view_t text"));
    assert!(header.contains("never retains `ptr`"));
}

/// A `str` may be lent into a call but not handed back out of one.
///
/// Returning one would give C a pointer into FOL's own storage with no answer
/// to who frees it, which is the owned-buffer contract of section 12.4 rather
/// than a borrow. The rejection names the position so the message is about
/// the return, not about `str` in general.
#[test]
fn a_borrowed_string_cannot_outlive_the_call() {
    use fol_abi::{verify_type_at, AbiPosition, CandidateType};

    let inbound = verify_type_at(
        "text_length",
        &CandidateType::BorrowedString,
        AbiPosition::Parameter,
    );
    assert!(
        inbound.is_empty(),
        "lending text into a call is the supported direction: {inbound:?}"
    );

    for position in [AbiPosition::Result, AbiPosition::Error] {
        let outbound = verify_type_at("text_length", &CandidateType::BorrowedString, position);
        let rejection = outbound
            .first()
            .unwrap_or_else(|| panic!("a borrowed view in {position:?} position must be refused"));
        assert_eq!(rejection.rejection.reason(), "borrowed-view-outlives-call");
        assert!(rejection.to_string().contains(position.as_str()));
    }
}

/// The generated header must compile as C11 and be includable from C++.
///
/// Section 4.16 freezes the shape; this proves a compiler accepts it. The C++
/// side is an `extern "C"` smoke test only -- it is not C++ ABI support.
mod compiles {
    use super::*;
    use std::process::Command;

    fn compiler() -> Option<String> {
        if let Some(clang) = std::env::var_os("FOL_H7_CLANG") {
            return clang.to_str().map(str::to_string);
        }
        for candidate in ["clang", "cc", "gcc"] {
            if Command::new(candidate)
                .arg("--version")
                .output()
                .is_ok_and(|out| out.status.success())
            {
                return Some(candidate.to_string());
            }
        }
        None
    }

    /// One export of every scalar in the M5 slice.
    fn slice_surface() -> ResolvedAbiSurface {
        let mut table = AbiTypeTable::new();
        let void_id = table.intern(AbiType::Void);
        let mut routines = Vec::new();
        let mut add = |name: &str, param: AbiScalar, result: Option<AbiTypeId>| {
            let param_id = table.intern(AbiType::Scalar(param));
            routines.push(ForeignRoutine {
                handle: None,
                fol_path: format!("api::{name}"),
                symbol: name.to_string(),
                facing: AbiFacing::Export,
                convention: AbiCallingConvention::C,
                parameters: vec![AbiParameter {
                    name: "value".to_string(),
                    type_id: param_id,
                    direction: AbiDirection::In,
                }],
                result: result.unwrap_or(param_id),
                result_place: Default::default(),
                error: AbiErrorContract::Infallible,
                selection: ExportSelection {
                    package_visible: true,
                    abi_selected: true,
                },
                effects: AbiEffects::default(),
                origin: AbiSourceOrigin::default(),
            });
        };
        for width in [
            fol_types::IntWidth::I8,
            fol_types::IntWidth::I16,
            fol_types::IntWidth::I32,
            fol_types::IntWidth::I64,
            fol_types::IntWidth::U8,
            fol_types::IntWidth::U16,
            fol_types::IntWidth::U32,
            fol_types::IntWidth::U64,
        ] {
            add(
                &format!("fol_demo_{}", width.as_str()),
                AbiScalar::Int(width),
                None,
            );
        }
        add(
            "fol_demo_f32",
            AbiScalar::Float(fol_types::FloatWidth::F32),
            None,
        );
        add(
            "fol_demo_f64",
            AbiScalar::Float(fol_types::FloatWidth::F64),
            None,
        );
        add("fol_demo_flag", AbiScalar::Bool, None);
        add("fol_demo_glyph", AbiScalar::Char, None);
        add(
            "fol_demo_ping",
            AbiScalar::Int(fol_types::IntWidth::I64),
            Some(void_id),
        );

        ResolvedAbiSurface {
            artifact: "demo".to_string(),
            major: 1,
            minor: 0,
            interface: ForeignInterfaceTemplate {
                types: table,
                routines,
                releases: Vec::new(),
            }
            .resolve(target()),
        }
    }

    fn compile(cc: &str, dir: &std::path::Path, source: &str, name: &str, std_flag: &str) {
        let path = dir.join(name);
        std::fs::write(&path, source).expect("the probe should be writable");
        let output = Command::new(cc)
            .args([std_flag, "-Wall", "-Wextra", "-Werror", "-c", "-o"])
            .arg(dir.join(format!("{name}.o")))
            .arg("-I")
            .arg(dir)
            .arg(&path)
            .output()
            .expect("the compiler should run");
        assert!(
            output.status.success(),
            "the generated header failed to compile {name}:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write_header(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).expect("fixture root");
        std::fs::write(dir.join("demo.h"), header::render_header(&slice_surface()))
            .expect("the header should be writable");
    }

    #[test]
    fn the_generated_header_compiles_as_c11() {
        let Some(cc) = compiler() else {
            fol_testkit::skip("no C compiler on PATH");
            return;
        };
        let fixture = fol_testkit::TempFixture::new("fol_generated_header_c11");
        write_header(fixture.path());
        compile(
            &cc,
            fixture.path(),
            "#include \"demo.h\"\n\
             int probe(void) {\n\
             \x20   int64_t out = 0;\n\
             \x20   if (fol_demo_i64(21, &out) != FOL_STATUS_OK) { return 1; }\n\
             \x20   fol_bool_t flag = 1;\n\
             \x20   fol_char_t ch = 65;\n\
             \x20   (void)flag; (void)ch;\n\
             \x20   return (int)out;\n\
             }\n",
            "probe.c",
            "-std=c11",
        );
    }

    #[test]
    fn the_generated_header_is_includable_from_cxx() {
        let Some(cc) = compiler() else {
            fol_testkit::skip("no C compiler on PATH");
            return;
        };
        // Only the final name changes: a Nix store path contains `clang` and
        // `gcc` in its directory too, and rewriting those finds nothing.
        let cxx = if let Some(stem) = cc.strip_suffix("clang") {
            format!("{stem}clang++")
        } else if let Some(stem) = cc.strip_suffix("gcc") {
            format!("{stem}g++")
        } else {
            "c++".to_string()
        };
        if Command::new(&cxx).arg("--version").output().is_err() {
            fol_testkit::skip("no C++ compiler on PATH");
            return;
        }
        let fixture = fol_testkit::TempFixture::new("fol_generated_header_cxx");
        write_header(fixture.path());
        compile(
            &cxx,
            fixture.path(),
            "#include \"demo.h\"\n\
             int probe() {\n\
             \x20   int64_t out = 0;\n\
             \x20   return fol_demo_i64(21, &out) == FOL_STATUS_OK ? (int)out : 1;\n\
             }\n",
            "probe.cpp",
            "-std=c++17",
        );
    }
}
