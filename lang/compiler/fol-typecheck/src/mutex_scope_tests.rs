use super::{TypecheckConfig, TypecheckError, Typechecker};

fn check(body: &str) -> Result<(), Vec<TypecheckError>> {
    let fixture = fol_testkit::TempFixture::new("mutex_scope");
    std::fs::create_dir_all(&fixture).unwrap();
    let path = fixture.join("main.fol");
    std::fs::write(&path, format!("typ State: rec = {{ value: int; }}; pro[] work(state: mux[State], flag: bol): int = {{ {body} return 0; }};")).unwrap();
    let mut stream = fol_stream::FileStream::from_file(path.to_str().unwrap()).unwrap();
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let parsed = fol_parser::ast::AstParser::new()
        .parse_package(&mut lexer)
        .unwrap();
    let resolved = fol_resolver::resolve_package(parsed).unwrap();
    Typechecker::with_config(TypecheckConfig::default())
        .check_resolved_program(resolved)
        .map(|_| ())
}

#[test]
fn outer_mutex_lock_survives_nested_branch_scopes() {
    for branch in [
        "if (flag) { state.value = 1; };",
        "if (flag) { state.value = 1; } else { state.value = 2; };",
        "if (flag) { };",
        "when(flag) { case(true) { state.value = 1; } * { state.value = 2; } };",
        "when(flag) { case(true) { } * { } };",
        "var n: int = when(flag) { is true -> 1; * -> 2; };",
        "if (flag) { if (flag) { state.value = 1; }; };",
        "if (flag) { var n: int = 1; state.value = n; } else { var n: int = 2; state.value = n; };",
    ] {
        let body = format!("state.lock(); {branch} state.value = state.value + 1; state.unlock();");
        check(&body).unwrap_or_else(|errors| panic!("{branch}: {errors:?}"));
    }
}

#[test]
fn branch_mutex_lock_is_local_and_outer_unlock_is_rejected() {
    check("if (flag) { state.lock(); state.value = 1; } else { state.lock(); state.value = 2; }; state.lock(); state.value = 3; state.unlock();").unwrap();
    for body in [
        "state.lock(); if (flag) { state.unlock(); };",
        "state.lock(); when(flag) { case(true) { state.unlock(); } * { } };",
        "if (flag) { state.lock(); }; state.value = 1;",
        "if (flag) { state.lock(); }; state.unlock();",
        "if (flag) { state.lock(); state.lock(); };",
    ] {
        let errors = check(body).unwrap_err();
        assert!(
            errors.iter().any(|error| error.message().contains("mutex")),
            "{body}: {errors:?}"
        );
    }
}

#[test]
fn named_guard_survives_reference_free_and_field_only_branches() {
    for branch in [
        "if (flag) { };",
        "if (flag) { guard.value = 1; };",
        "var n: int = when(flag) { is true -> 1; * -> 2; };",
    ] {
        let body = format!("var[mut,bor] guard: State = ([bor]state).lock(); {branch} guard.value = guard.value + 1; [end]guard;");
        check(&body).unwrap_or_else(|errors| panic!("{branch}: {errors:?}"));
    }
}
