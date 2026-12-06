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

#[test]
fn unix_systems_intrinsics_enforce_std_tier_types_and_purity() {
    let valid_cases = [
        ("temp_file_in", "str", "return .temp_file_in(\"/tmp\", \"x-\");"),
        ("fd_poll", "vec[int]", "var fds: vec[int] = { 0 }; var ev: vec[int] = { 1 }; return .fd_poll(fds, ev, 0);"),
        ("epoll_open", "int", "return .epoll_open();"),
        ("epoll_wait", "vec[int]", "return .epoll_wait(100, 4, 0);"),
        ("signalfd_open", "int", "var sigs: vec[int] = { 10 }; return .signalfd_open(sigs);"),
        ("timerfd_open", "int", "return .timerfd_open(true);"),
        ("eventfd_open", "int", "return .eventfd_open(0);"),
        ("unix_connect", "int", "return .unix_connect(\"/tmp/s\", 1);"),
        ("unix_send_fds", "int", "var b: vec[int] = { 1 }; var f: vec[int] = { 0 }; return .unix_send_fds(100, b, f);"),
        ("unix_recv_fds", "vec[int]", "return .unix_recv_fds(100, 64, 4);"),
        ("memfd_create", "int", "return .memfd_create(\"fb\", 4096);"),
        ("mmap_open", "int", "return .mmap_open(100, 0, 4096, 3, true);"),
        ("mmap_blit_alpha", "int", "var a: vec[int] = { 255 }; return .mmap_blit_alpha(1, 10, 0, 0, 1, 1, a, 0, 0);"),
        ("pty_open", "vec[int]", "return .pty_open(80, 24, 0, 0);"),
        ("pty_spawn", "int", "var a: vec[str] = {}; var e: vec[str] = {}; return .pty_spawn(100, \"/bin/sh\", a, \"\", e);"),
        ("pty_resize", "int", "return .pty_resize(100, 80, 24, 0, 0);"),
        ("tty_isatty", "bol", "return .tty_isatty(0);"),
        ("file_stat", "vec[int]", "return .file_stat(\"/tmp\", true);"),
        ("inotify_open", "int", "return .inotify_open();"),
        ("inotify_read", "vec[str]", "return .inotify_read(100);"),
        ("process_ids", "vec[int]", "return .process_ids();"),
        ("child_spawn_ex", "int", "var a: vec[str] = {}; var e: vec[str] = {}; var io: vec[int] = { -1, -1, -1 }; return .child_spawn_ex(\"/bin/true\", a, \"\", e, io, 0);"),
        ("child_wait_info", "vec[int]", "return .child_wait_info(1, false);"),
        ("sock_set_opt", "int", "return .sock_set_opt(100, 1, 1);"),
        ("sys_uname", "vec[str]", "return .sys_uname();"),
        ("process_set_name", "int", "return .process_set_name(\"fol\");"),
    ];
    for (name, ret, body) in valid_cases {
        let pro_src = format!("pro[] main(): {ret} = {{ {body} }};");
        let fun_src = format!("fun[] main(): {ret} = {{ {body} }};");
        check(TypecheckCapabilityModel::Std, &pro_src)
            .unwrap_or_else(|e| panic!("'{name}' failed in std pro: {e:?}"));
        let fun_errs = check(TypecheckCapabilityModel::Std, &fun_src).unwrap_err();
        assert!(
            fun_errs
                .iter()
                .any(|e| e.message().contains(name) && e.message().contains("a 'fun' is pure")),
            "expected purity error for '{name}', got {fun_errs:?}"
        );
        for model in [
            TypecheckCapabilityModel::Core,
            TypecheckCapabilityModel::Memo,
        ] {
            let errs = check(model, &pro_src).unwrap_err();
            assert!(
                errs.iter()
                    .any(|e| e.kind() == TypecheckErrorKind::Unsupported),
                "expected Unsupported for '{name}' in {model:?}, got {errs:?}"
            );
        }
    }
    for bad in [
        "pro[] main(): int = { return .epoll_open(1); };",
        "pro[] main(): int = { return .fd_set_nonblock(1, 1); };",
        "pro[] main(): int = { return .unix_connect(1, 1); };",
        "pro[] main(): int = { return .mmap_blit_alpha(1, 2, 3, 4, 5, 6, 7, 8, 9); };",
        "pro[] main(): vec[int] = { return .file_stat(\"/tmp\", 1); };",
    ] {
        assert!(check(TypecheckCapabilityModel::Std, bad).is_err(), "{bad}");
    }
}
