use super::lower_fixture_workspace;
use crate::{LoweredInstrKind, LoweredOperand, LoweredTerminator};
use fol_parser::ast::AstParser;
use fol_resolver::resolve_package_workspace;
use fol_stream::FileStream;
use fol_typecheck::Typechecker;

fn collect_echoed_ints(routine: &crate::LoweredRoutine) -> Vec<i128> {
    let echo_id = fol_intrinsics::intrinsic_by_canonical_name("echo")
        .expect("echo intrinsic should exist")
        .id;
    let mut local_ints = std::collections::BTreeMap::new();
    let mut echoed = Vec::new();

    for instr in &routine.instructions {
        match &instr.kind {
            LoweredInstrKind::Const(LoweredOperand::Int(value)) => {
                if let Some(result) = instr.result {
                    local_ints.insert(result, *value);
                }
            }
            LoweredInstrKind::StoreLocal { local, value } => {
                if let Some(known) = local_ints.get(value).copied() {
                    local_ints.insert(*local, known);
                }
            }
            LoweredInstrKind::LoadLocal { local } => {
                if let (Some(result), Some(known)) = (instr.result, local_ints.get(local).copied())
                {
                    local_ints.insert(result, known);
                }
            }
            LoweredInstrKind::RuntimeHook {
                intrinsic, args, ..
            } if *intrinsic == echo_id => {
                let value = args
                    .first()
                    .and_then(|local| local_ints.get(local))
                    .copied()
                    .expect("echo argument should come from an integer constant in this fixture");
                echoed.push(value);
            }
            _ => {}
        }
    }

    echoed
}

#[test]
fn expression_lowering_keeps_local_and_imported_value_call_parity() {
    use std::fs;

    let root = fol_testkit::TempFixture::new("fol_lower_expr_parity");
    let app_dir = root.join("app");
    let shared_dir = root.join("shared");
    fs::create_dir_all(&app_dir).expect("should create app dir");
    fs::create_dir_all(&shared_dir).expect("should create shared dir");
    fs::write(
        app_dir.join("main.fol"),
        "use shared: loc = {\"../shared\"};\nfun[] local_helper(): int = { return 1; };\nfun[] main(): int = {\n    local_helper();\n    return shared::twice(answer);\n};",
    )
    .expect("should write app entry");
    fs::write(
        shared_dir.join("lib.fol"),
        "var[exp] answer: int = 7;\nfun[exp] twice(value: int): int = { return value; };",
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
        .expect("expression lowering parity should succeed");

    let main_routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");
    let shared_package = lowered
        .packages()
        .find(|package| package.identity.display_name == "shared")
        .expect("shared package should exist");

    assert!(
        main_routine
            .instructions
            .iter()
            .any(|instr| matches!(instr.kind, LoweredInstrKind::LoadGlobal { global } if shared_package.global_decls.contains_key(&global))),
        "entry routine should lower imported value references into foreign global loads"
    );
    assert!(
        main_routine
            .instructions
            .iter()
            .filter(|instr| matches!(instr.kind, LoweredInstrKind::Call { .. }))
            .count()
            >= 2,
        "entry routine should keep both local and imported call sites as direct Call instructions"
    );
}

#[test]
fn return_lowering_emits_explicit_return_terminators_and_skips_trailing_body_nodes() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_return_exprs")
        .with_file("fol_lower_return_exprs.fol");
    std::fs::write(&fixture, "fun[] main(): int = {\n    return 1;\n    2;\n};")
        .expect("should write lowering return fixture");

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
        .expect("return lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");
    let entry_block = routine
        .blocks
        .get(routine.entry_block)
        .expect("entry block should exist");

    assert_eq!(entry_block.instructions.len(), 1);
    assert_eq!(
        entry_block.terminator,
        Some(LoweredTerminator::Return {
            value: Some(crate::LoweredLocalId(0)),
        })
    );
    assert_eq!(
        routine
            .instructions
            .get(crate::LoweredInstrId(0))
            .map(|instr| &instr.kind),
        Some(&LoweredInstrKind::Const(LoweredOperand::Int(1)))
    );
    assert!(
        routine.body_result.is_none(),
        "early returns should not leave a trailing body_result behind"
    );
}

#[test]
fn dfr_lowering_runs_registered_bodies_before_return_in_reverse_order() {
    let lowered = lower_fixture_workspace(concat!(
        "pro[] main(): int = {\n",
        "    dfr { var first: int = .echo(1); };\n",
        "    dfr { var second: int = .echo(2); };\n",
        "    return 7;\n",
        "};\n",
    ));

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");
    let echoed = collect_echoed_ints(routine);

    assert_eq!(
        echoed,
        vec![2, 1],
        "dfr should lower in reverse order before return"
    );
    assert!(
        matches!(
            routine
                .blocks
                .get(routine.entry_block)
                .and_then(|block| block.terminator.as_ref()),
            Some(LoweredTerminator::Return { value: Some(_) })
        ),
        "dfr-bearing routine should still end in an explicit return terminator"
    );
}

#[test]
fn dfr_lowering_keeps_local_bindings_inside_deferred_blocks() {
    let lowered = lower_fixture_workspace(concat!(
        "pro[] main(): int = {\n",
        "    dfr {\n",
        "        var done: int = 1;\n",
        "        var shown: int = .echo(done);\n",
        "    };\n",
        "    return 7;\n",
        "};\n",
    ));

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");

    assert_eq!(
        collect_echoed_ints(routine),
        vec![1],
        "deferred blocks should lower using their own typed scope so local bindings remain available"
    );
}

#[test]
fn dfr_lowering_runs_inner_scope_cleanup_before_outer_scope_cleanup() {
    let lowered = lower_fixture_workspace(concat!(
        "pro[] main(): int = {\n",
        "    dfr { var outer: int = .echo(1); };\n",
        "    {\n",
        "        dfr { var inner: int = .echo(2); };\n",
        "        var body: int = .echo(3);\n",
        "    }\n",
        "    return .echo(7);\n",
        "};\n",
    ));

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");

    assert_eq!(
        collect_echoed_ints(routine),
        vec![3, 2, 7, 1],
        "nested block cleanup should run when the inner scope exits, then outer cleanup should wait for the return path"
    );
}

#[test]
fn dfr_lowering_runs_loop_cleanup_before_break_and_outer_cleanup_before_return() {
    let lowered = lower_fixture_workspace(concat!(
        "pro[] main(): int = {\n",
        "    dfr { var outer: int = .echo(1); };\n",
        "    loop(true) {\n",
        "        dfr { var inner: int = .echo(2); };\n",
        "        var body: int = .echo(3);\n",
        "        break;\n",
        "    }\n",
        "    return .echo(7);\n",
        "};\n",
    ));

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");

    assert_eq!(
        collect_echoed_ints(routine),
        vec![3, 2, 7, 1],
        "break should drain only loop-local deferred bodies, then outer deferred bodies should remain active until the return path"
    );
}

#[test]
fn dfr_lowering_runs_cleanup_before_report_terminators() {
    let lowered = lower_fixture_workspace(concat!(
        "pro[] main(): int / str = {\n",
        "    dfr { var cleanup: int = .echo(1); };\n",
        "    report \"bad\";\n",
        "    return 7;\n",
        "};\n",
    ));

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");
    let entry_block = routine
        .blocks
        .get(routine.entry_block)
        .expect("entry block should exist");

    assert_eq!(
        collect_echoed_ints(routine),
        vec![1],
        "report paths should drain deferred bodies before terminating"
    );
    assert!(
        matches!(
            entry_block.terminator,
            Some(LoweredTerminator::Report { .. })
        ),
        "dfr-bearing report routine should still terminate with an explicit Report"
    );
}

#[test]
fn dfr_lowering_runs_cleanup_before_panic_terminators() {
    let lowered = lower_fixture_workspace(concat!(
        "pro[] main(): int = {\n",
        "    dfr { var cleanup: int = .echo(1); };\n",
        "    panic \"boom\";\n",
        "};\n",
    ));

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");
    let entry_block = routine
        .blocks
        .get(routine.entry_block)
        .expect("entry block should exist");

    assert_eq!(
        collect_echoed_ints(routine),
        vec![1],
        "panic paths should drain deferred bodies before terminating"
    );
    assert!(
        matches!(
            entry_block.terminator,
            Some(LoweredTerminator::Panic { .. })
        ),
        "dfr-bearing panic routine should still terminate with an explicit Panic"
    );
}

#[test]
fn report_lowering_emits_explicit_report_terminators_and_skips_trailing_body_nodes() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_report_exprs")
        .with_file("fol_lower_report_exprs.fol");
    std::fs::write(
        &fixture,
        "fun[] main(flag: bol): int / bol = {\n    report flag;\n    return 1;\n};",
    )
    .expect("should write lowering report fixture");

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
        .expect("report lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");
    let entry_block = routine
        .blocks
        .get(routine.entry_block)
        .expect("entry block should exist");

    assert_eq!(entry_block.instructions.len(), 1);
    assert_eq!(
        routine
            .instructions
            .get(crate::LoweredInstrId(0))
            .map(|instr| &instr.kind),
        Some(&LoweredInstrKind::LoadLocal {
            local: routine.params[0],
        })
    );
    assert_eq!(
        entry_block.terminator,
        Some(LoweredTerminator::Report {
            value: Some(crate::LoweredLocalId(1)),
        })
    );
    assert!(
        routine.body_result.is_none(),
        "early reports should not leave a trailing body_result behind"
    );
}

#[test]
fn when_statement_lowering_emits_branch_blocks_and_falls_through_afterward() {
    let fixture =
        fol_testkit::TempFixture::new("fol_lower_when_stmt").with_file("fol_lower_when_stmt.fol");
    std::fs::write(
        &fixture,
        "fun[] main(flag: bol): int = {\n    when(flag) {\n        case(true) { 1 }\n        * { 2 }\n    }\n    return 2;\n};",
    )
    .expect("should write lowering when fixture");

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
        .expect("statement-style when lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");

    assert!(
        routine
            .blocks
            .iter()
            .any(|block| matches!(block.terminator, Some(LoweredTerminator::Branch { .. }))),
        "statement-style when should lower into an explicit branch terminator"
    );
    assert!(
        routine
            .blocks
            .iter()
            .any(|block| matches!(block.terminator, Some(LoweredTerminator::Jump { .. }))),
        "when bodies should jump into a shared continuation block"
    );
    assert!(
        routine
            .blocks
            .iter()
            .any(|block| matches!(block.terminator, Some(LoweredTerminator::Return { .. }))),
        "control should fall through after the when into the trailing return"
    );
}

#[test]
fn when_statement_lowering_accepts_void_call_arms() {
    let lowered = lower_fixture_workspace(concat!(
        "pro[] touch(): non = { return; };\n",
        "pro[] main(flag: bol): int = {\n",
        "    when(flag) {\n",
        "        case(true) { touch(); }\n",
        "        * { touch(); }\n",
        "    }\n",
        "    return 0;\n",
        "};\n",
    ));

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");
    assert_eq!(
        routine
            .instructions
            .iter()
            .filter(|instruction| matches!(instruction.kind, LoweredInstrKind::Call { .. }))
            .count(),
        2,
        "both void call arms should lower as statement control flow"
    );
    assert!(routine
        .blocks
        .iter()
        .any(|block| matches!(block.terminator, Some(LoweredTerminator::Return { .. }))));
}

#[test]
fn sibling_case_less_when_bodies_lower_same_named_locals_by_syntax() {
    let lowered = lower_fixture_workspace(concat!(
        "fun[] main(): int = {\n",
        "    var[mut] total: int = 0;\n",
        "    when(true) {\n",
        "        * {\n",
        "            var x: int = 1;\n",
        "            total = total + x;\n",
        "        }\n",
        "    }\n",
        "    when(true) {\n",
        "        * {\n",
        "            var x: int = 2;\n",
        "            total = total + x;\n",
        "        }\n",
        "    }\n",
        "    return total - 3;\n",
        "};\n",
    ));

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should lower");
    assert_eq!(
        routine
            .locals
            .iter()
            .filter(|local| local.name.as_deref() == Some("x"))
            .count(),
        2,
        "each sibling gate must retain its own syntax-anchored local"
    );
}

#[test]
fn when_expression_lowering_stores_branch_values_into_one_join_local() {
    let fixture =
        fol_testkit::TempFixture::new("fol_lower_when_expr").with_file("fol_lower_when_expr.fol");
    std::fs::write(
        &fixture,
        "var yes: int = 1;\nvar no: int = 2;\nfun[] main(flag: bol): int = {\n    return when(flag) {\n        is (true) { yes }\n        * { no }\n    };\n};",
    )
    .expect("should write lowering when-expression fixture");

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
        .expect("value-producing when lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");

    let mut stored_join_locals = routine
        .instructions
        .iter()
        .filter_map(|instr| match instr.kind {
            LoweredInstrKind::StoreLocal { local, .. } => Some(local),
            _ => None,
        })
        .collect::<Vec<_>>();
    stored_join_locals.sort_by_key(|local| local.0);
    stored_join_locals.dedup_by_key(|local| local.0);

    assert_eq!(stored_join_locals.len(), 1);
    assert!(
        routine.blocks.iter().any(|block| {
            block.terminator
                == Some(LoweredTerminator::Return {
                    value: Some(stored_join_locals[0]),
                })
        }),
        "the join local should be the returned value"
    );
    assert!(
        routine
            .blocks
            .iter()
            .any(|block| matches!(block.terminator, Some(LoweredTerminator::Branch { .. }))),
        "value-producing when should branch explicitly"
    );
    assert!(
        routine
            .blocks
            .iter()
            .filter(|block| matches!(block.terminator, Some(LoweredTerminator::Jump { .. })))
            .count()
            >= 2,
        "value-producing when branches should jump into a shared join block"
    );
}

#[test]
fn when_statement_lowering_keeps_a_four_block_shape_for_case_default_fallthrough() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_when_stmt_shape")
        .with_file("fol_lower_when_stmt_shape.fol");
    std::fs::write(
        &fixture,
        "fun[] main(flag: bol): int = {\n    when(flag) {\n        case(true) { 1 }\n        * { 2 }\n    }\n    return 2;\n};",
    )
    .expect("should write lowering when shape fixture");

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
        .expect("statement-style when lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");

    assert_eq!(routine.blocks.len(), 4);
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(0))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Branch {
            condition: crate::LoweredLocalId(1),
            then_block: crate::LoweredBlockId(1),
            else_block: crate::LoweredBlockId(2),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(1))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Jump {
            target: crate::LoweredBlockId(3),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(2))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Jump {
            target: crate::LoweredBlockId(3),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(3))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Return {
            value: Some(crate::LoweredLocalId(4)),
        })
    );
}

#[test]
fn when_expression_lowering_keeps_branch_default_and_join_block_shape() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_when_expr_shape")
        .with_file("fol_lower_when_expr_shape.fol");
    std::fs::write(
        &fixture,
        "var yes: int = 1;\nvar no: int = 2;\nfun[] main(flag: bol): int = {\n    return when(flag) {\n        is (true) { yes }\n        * { no }\n    };\n};",
    )
    .expect("should write lowering when-expression shape fixture");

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
        .expect("value-producing when lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");

    assert_eq!(routine.blocks.len(), 4);
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(0))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Branch {
            condition: crate::LoweredLocalId(1),
            then_block: crate::LoweredBlockId(2),
            else_block: crate::LoweredBlockId(3),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(2))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Jump {
            target: crate::LoweredBlockId(1),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(3))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Jump {
            target: crate::LoweredBlockId(1),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(1))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Return {
            value: Some(crate::LoweredLocalId(3))
        })
    );
}

#[test]
fn loop_condition_lowering_keeps_header_body_and_exit_blocks() {
    let fixture =
        fol_testkit::TempFixture::new("fol_lower_loop_shape").with_file("fol_lower_loop_shape.fol");
    std::fs::write(
        &fixture,
        "fun[] main(flag: bol, limit: int): int = {\n    loop(flag) {\n        var current: int = limit;\n    }\n    return limit;\n};",
    )
    .expect("should write lowering loop shape fixture");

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
        .expect("condition loop lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");

    assert_eq!(routine.blocks.len(), 4);
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(0))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Jump {
            target: crate::LoweredBlockId(1),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(1))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Branch {
            condition: crate::LoweredLocalId(2),
            then_block: crate::LoweredBlockId(2),
            else_block: crate::LoweredBlockId(3),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(2))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Jump {
            target: crate::LoweredBlockId(1),
        })
    );
    assert!(matches!(
        routine
            .blocks
            .get(crate::LoweredBlockId(3))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Return { .. })
    ));
}

#[test]
fn unit_procedure_fallthrough_terminates_the_loop_exit_after_defers() {
    let lowered = lower_fixture_workspace(
        "pro[] observe(): non = { return; };\n\
         pro[] run(flag: bol): non = {\n\
             dfr { observe(); };\n\
             loop(flag) { break; };\n\
         };",
    );
    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "run")
        .expect("named unit procedure");
    let exit = routine
        .blocks
        .get(crate::LoweredBlockId(3))
        .expect("loop exit");
    assert_eq!(
        exit.terminator,
        Some(LoweredTerminator::Return { value: None })
    );
    assert!(exit.instructions.iter().any(|id| matches!(
        &routine
            .instructions
            .get(*id)
            .expect("exit instruction")
            .kind,
        LoweredInstrKind::Call { .. }
    )));
}

#[test]
fn break_lowering_jumps_directly_to_the_loop_exit_block() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_break_shape")
        .with_file("fol_lower_break_shape.fol");
    std::fs::write(
        &fixture,
        "fun[] main(flag: bol, limit: int): int = {\n    loop(flag) {\n        break;\n    }\n    return limit;\n};",
    )
    .expect("should write lowering break shape fixture");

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
        .expect("break lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");

    assert_eq!(routine.blocks.len(), 4);
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(0))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Jump {
            target: crate::LoweredBlockId(1),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(1))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Branch {
            condition: crate::LoweredLocalId(2),
            then_block: crate::LoweredBlockId(2),
            else_block: crate::LoweredBlockId(3),
        })
    );
    assert_eq!(
        routine
            .blocks
            .get(crate::LoweredBlockId(2))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Jump {
            target: crate::LoweredBlockId(3),
        })
    );
    assert!(matches!(
        routine
            .blocks
            .get(crate::LoweredBlockId(3))
            .and_then(|block| block.terminator.clone()),
        Some(LoweredTerminator::Return { .. })
    ));
}

#[test]
fn iteration_loop_lowering_produces_index_driven_control_flow() {
    let fixture =
        fol_testkit::TempFixture::new("fol_lower_iter_loop").with_file("fol_lower_iter_loop.fol");
    std::fs::write(
        &fixture,
        "fun[] sum(items: seq[int]): int = {\n    var total: int = 0;\n    loop(item in items) {\n        total = total + item;\n    }\n    return total;\n};",
    )
    .expect("should write iteration loop fixture");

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
        .expect("iteration loop lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "sum")
        .expect("sum routine should exist");

    assert!(
        routine.blocks.len() >= 4,
        "iteration loop should produce at least 4 blocks, got {}",
        routine.blocks.len()
    );

    assert!(
        routine
            .instructions
            .iter()
            .any(|instr| matches!(instr.kind, LoweredInstrKind::IndexAccess { .. })),
        "iteration loop should use IndexAccess to extract elements"
    );

    assert!(
        routine
            .instructions
            .iter()
            .any(|instr| matches!(instr.kind, LoweredInstrKind::LengthOf { .. })),
        "iteration loop should use LengthOf to get container length"
    );
}

#[test]
fn int_when_statement_lowers_to_switch_with_const_refs() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_int_switch_const_refs")
        .with_file("fol_lower_int_switch_const_refs.fol");
    std::fs::write(
        &fixture,
        "con A: int = 10;\ncon B: int = A;\ncon C: int = 20;\nfun[] dispatch(x: int): int = {\n    var out: int = 0;\n    when(x) {\n        case(B) { out = 1; }\n        case(C) { out = 2; }\n        * {}\n    }\n    return out;\n};\n",
    )
    .expect("should write switch fixture");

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
        .expect("int switch lowering should succeed");

    let routine = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "dispatch")
        .expect("dispatch routine should exist");

    let switch_term = routine
        .blocks
        .iter()
        .find_map(|block| match &block.terminator {
            Some(LoweredTerminator::Switch { cases, default, .. }) => Some((cases, default)),
            _ => None,
        })
        .expect("defaultless int when should lower to Switch");

    assert_eq!(switch_term.0.len(), 2);
    assert!(matches!(
        switch_term.0[0].0,
        crate::LoweredSwitchCase::Int(10)
    ));
    assert!(matches!(
        switch_term.0[1].0,
        crate::LoweredSwitchCase::Int(20)
    ));
    assert!(
        switch_term.1.is_some(),
        "defaultless int switch must target an after block"
    );
}

#[test]
fn fin_early_return_runs_finalizer_before_later_move() {
    let lowered = lower_fixture_workspace(
        "typ Handle()(fin): rec = { id: int };\n\
         pro (Handle)finalize(): non = { return; };\n\
         pro[] take(h: Handle): non = { return; };\n\
         pro[] run(early: bol): int = {\n\
             var h: Handle = { id = 1 };\n\
             when(early) {\n\
                 case(true) { return 1; }\n\
                 * { }\n\
             }\n\
             take([mov]h);\n\
             return 2;\n\
         };\n\
         pro[] main(): int = { return run(true); };\n",
    );
    let package = lowered.entry_package();
    let finalize_id = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "finalize")
        .expect("finalize routine should exist")
        .id;
    let run = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "run")
        .expect("run routine should exist");
    let finalize_calls = run
        .instructions
        .iter()
        .filter(|instr| matches!(instr.kind, LoweredInstrKind::Call { callee, .. } if callee == finalize_id))
        .count();
    assert_eq!(
        finalize_calls, 1,
        "early return must finalize h while post-move return skips finalize"
    );
}

#[test]
fn fin_branch_move_still_finalizes_unmoved_sibling_arm() {
    let lowered = lower_fixture_workspace(
        "typ Handle()(fin): rec = { id: int };\n\
         pro (Handle)finalize(): non = { return; };\n\
         pro[] take(h: Handle): non = { return; };\n\
         pro[] run(flag: bol): int = {\n\
             var h: Handle = { id = 1 };\n\
             when(flag) {\n\
                 case(true) { take([mov]h); return 1; }\n\
                 * { return 2; }\n\
             }\n\
         };\n\
         pro[] main(): int = { return run(false); };\n",
    );
    let package = lowered.entry_package();
    let finalize_id = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "finalize")
        .expect("finalize routine should exist")
        .id;
    let run = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "run")
        .expect("run routine should exist");
    let finalize_calls = run
        .instructions
        .iter()
        .filter(|instr| matches!(instr.kind, LoweredInstrKind::Call { callee, .. } if callee == finalize_id))
        .count();
    assert_eq!(
        finalize_calls, 1,
        "unmoved sibling arm must still finalize h while moved arm skips it"
    );
}

#[test]
fn fin_map_and_set_containers_finalize_in_single_pass() {
    let lowered = lower_fixture_workspace(
        "typ FinKey()(fin): rec = { id: int };\n\
         pro (FinKey)finalize(): non = { return; };\n\
         typ FinVal()(fin): rec = { id: int };\n\
         pro (FinVal)finalize(): non = { return; };\n\
         pro[] main(): int = {\n\
             var pairs: map[FinKey, FinVal] = {{ { id = 1 }, { id = 2 } }};\n\
             var items: set[FinKey] = { { id = 3 } };\n\
             return 0;\n\
         };\n",
    );
    let main = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");
    let finalize_each: Vec<_> = main
        .instructions
        .iter()
        .filter_map(|instr| match instr.kind {
            LoweredInstrKind::FinalizeEach {
                callee,
                secondary_callee,
                form,
                ..
            } => Some((form, callee, secondary_callee)),
            _ => None,
        })
        .collect();
    let map_passes: Vec<_> = finalize_each
        .iter()
        .filter(|(form, _, _)| *form == crate::FinalizeEachForm::MapKeyValue)
        .collect();
    assert_eq!(
        map_passes.len(),
        1,
        "map[FinKey, FinVal] must emit a single MapKeyValue FinalizeEach pass"
    );
    assert!(
        map_passes[0].2.is_some(),
        "MapKeyValue FinalizeEach must retain secondary value finalizer"
    );
    assert_ne!(
        map_passes[0].1,
        map_passes[0].2.unwrap(),
        "key and value finalizers should be distinct routines"
    );
    assert_eq!(
        finalize_each
            .iter()
            .filter(|(form, _, _)| *form == crate::FinalizeEachForm::Set)
            .count(),
        1,
        "set[FinKey] must emit a single Set FinalizeEach pass"
    );
}

#[test]
fn heterogeneous_fin_set_is_rejected_instead_of_double_consuming() {
    let fixture = fol_testkit::TempFixture::new("fol_lower_het_fin_set")
        .with_file("fol_lower_het_fin_set.fol");
    std::fs::write(
        &fixture,
        "typ FinKey()(fin): rec = { id: int };\n\
         pro (FinKey)finalize(): non = { return; };\n\
         typ FinVal()(fin): rec = { id: int };\n\
         pro (FinVal)finalize(): non = { return; };\n\
         pro[] main(): int = {\n\
             var items: set[FinKey, FinVal] = { { id = 3 }, { id = 4 } };\n\
             return 0;\n\
         };\n",
    )
    .expect("write fixture");
    let mut stream =
        fol_stream::FileStream::from_file(fixture.to_str().expect("utf8")).expect("read fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let parsed = fol_parser::ast::AstParser::new()
        .parse_package(&mut lexer)
        .expect("parse fixture");
    let resolved = fol_resolver::resolve_package_workspace(parsed).expect("resolve fixture");
    let typed = fol_typecheck::Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("typecheck fixture");
    let errors = crate::Lowerer::new()
        .lower_typed_workspace(typed)
        .expect_err("heterogeneous fin set must fail lowering");
    assert!(
        errors.iter().any(|err| err
            .message()
            .contains("heterogeneous sets with 'fin' members")),
        "unexpected errors: {errors:?}"
    );
}

#[test]
fn all_terminating_when_without_default_switches_into_after_block() {
    let lowered = lower_fixture_workspace(
        "typ Mode: ent = { var A; var B; };\n\
         fun[] run(m: Mode, target: Mode): int = {\n\
             when(m) {\n\
                 case(target) { return 0; }\n\
                 case(Mode.A) { return 1; }\n\
                 case(Mode.B) { return 2; }\n\
             }\n\
             return 3;\n\
         };\n\
         fun[] main(): int = { return run(Mode.A, Mode.B); };\n",
    );
    let run = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "run")
        .expect("run routine should exist");
    for block in run.blocks.iter() {
        assert!(
            block.terminator.is_some(),
            "reachable block {:?} must have a terminator",
            block.id
        );
    }
}

#[test]
fn when_expression_and_default_bodies_resolve_inner_dfr_scopes() {
    let lowered = lower_fixture_workspace(
        "pro[] note(v: int): non = { return; };\n\
         pro[] pick_bool(flag: bol): int = {\n\
             var out: int = when(flag) {\n\
                 is true {\n\
                     dfr { note(1); };\n\
                     10\n\
                 }\n\
                 * {\n\
                     dfr { note(2); };\n\
                     20\n\
                 }\n\
             };\n\
             return out;\n\
         };\n\
         pro[] pick_int(code: int): int = {\n\
             var out: int = when(code) {\n\
                 is 1 {\n\
                     dfr { note(3); };\n\
                     30\n\
                 }\n\
                 * {\n\
                     dfr { note(4); };\n\
                     40\n\
                 }\n\
             };\n\
             return out;\n\
         };\n\
         pro[] main(): int = { return pick_bool(true) + pick_int(1); };\n",
    );
    assert!(lowered
        .entry_package()
        .routine_decls
        .values()
        .any(|r| r.name == "pick_bool"));
    assert!(lowered
        .entry_package()
        .routine_decls
        .values()
        .any(|r| r.name == "pick_int"));
}

#[test]
fn shadowed_closure_capture_resolves_inner_local_by_symbol_id() {
    let lowered = lower_fixture_workspace(
        "fun[] main(): int = {\n\
             var x: int = 1;\n\
             var[mut] out: int = 0;\n\
             {\n\
                 var x: int = 2;\n\
                 var f: {fun (): int} = fun()[x[cpy]]: int = { return x; };\n\
                 out = f();\n\
             };\n\
             return x + out;\n\
         };\n",
    );
    let main = lowered
        .entry_package()
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main routine should exist");
    let x_locals: Vec<crate::LoweredLocalId> = main
        .locals
        .iter_with_ids()
        .filter_map(|(id, local)| (local.name.as_deref() == Some("x")).then_some(id))
        .collect();
    assert_eq!(
        x_locals.len(),
        2,
        "expected outer and inner shadowed x locals"
    );
    let inner_x = x_locals[1];
    let env_local = main
        .instructions
        .iter()
        .find_map(|instr| match &instr.kind {
            LoweredInstrKind::ClosureRef { env, .. } => env.first().copied(),
            _ => None,
        })
        .expect("closure should capture env local");
    let loaded_from = main
        .instructions
        .iter()
        .find_map(|instr| match (&instr.result, &instr.kind) {
            (Some(res), LoweredInstrKind::LoadLocal { local }) if *res == env_local => Some(*local),
            _ => None,
        })
        .expect("env local should be loaded from captured outer local");
    assert_eq!(
        loaded_from, inner_x,
        "closure must capture inner shadowed x, not outer x"
    );
}

#[test]
fn destructure_and_iteration_register_cleanup_and_dfr_unwinds_cleanly() {
    let lowered = lower_fixture_workspace(
        "typ Handle()(fin): rec = { id: int };\n\
         pro (Handle)finalize(): non = { return; };\n\
         pro[] note(): non = { return; };\n\
         pro[] test_iter_channel(ch: chn[Handle]): int = {\n\
             loop(item in ch[rx]) {\n\
                 var seen: int = item.id;\n\
             }\n\
             return 0;\n\
         };\n\
         pro[] test_dfr_outer_fin(): int = {\n\
             var outer: Handle = { id = 9 };\n\
             {\n\
                 dfr { note(); };\n\
                 return 2;\n\
             };\n\
         };\n\
         pro[] main(): int = {\n\
             var ch: chn[Handle];\n\
             var pair: vec[int] = { 1, 2 };\n\
             var a, b = pair;\n\
             return a + b + test_iter_channel([mov]ch) + test_dfr_outer_fin();\n\
         };\n",
    );
    let package = lowered.entry_package();
    let finalize_id = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "finalize")
        .expect("finalize routine should exist")
        .id;

    let iter_fn = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "test_iter_channel")
        .expect("test_iter_channel should exist");
    let iter_fin_calls = iter_fn
        .instructions
        .iter()
        .filter(|instr| matches!(instr.kind, LoweredInstrKind::Call { callee, .. } if callee == finalize_id))
        .count();
    assert!(
        iter_fin_calls >= 1,
        "iteration loop fin binder must be finalized"
    );

    let dfr_fn = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "test_dfr_outer_fin")
        .expect("test_dfr_outer_fin should exist");
    let dfr_fin_calls = dfr_fn
        .instructions
        .iter()
        .filter(|instr| matches!(instr.kind, LoweredInstrKind::Call { callee, .. } if callee == finalize_id))
        .count();
    assert_eq!(
        dfr_fin_calls, 1,
        "dfr returning early must still finalize outer fin local without double termination"
    );
}

#[test]
fn diverging_dfr_body_does_not_double_terminate_enclosing_return() {
    let fixture =
        fol_testkit::TempFixture::new("fol_lower_div_dfr").with_file("fol_lower_div_dfr.fol");
    std::fs::write(&fixture, "pro[] main(): non = {\n    return;\n};\n").expect("write fixture");
    let mut stream =
        FileStream::from_file(fixture.to_str().expect("utf8 path")).expect("open fixture");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    let syntax = parser.parse_package(&mut lexer).expect("parse");
    let resolved = resolve_package_workspace(syntax).expect("resolve");
    let typed_ws = Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("typecheck");
    let typed_pkg = typed_ws.entry_package();
    let source_unit_id = fol_resolver::SourceUnitId(0);
    let scope_id = fol_resolver::ScopeId(0);

    let type_table = crate::LoweredTypeTable::new();
    let checked_type_map = std::collections::BTreeMap::new();
    let decl_index = crate::exprs::cursor::WorkspaceDeclIndex::default();
    let mut routine =
        crate::LoweredRoutine::new(crate::LoweredRoutineId(0), "test", crate::LoweredBlockId(0));
    let entry = routine.blocks.push(crate::LoweredBlock {
        id: crate::LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: None,
    });
    routine.entry_block = entry;
    let mut cursor = crate::exprs::cursor::RoutineCursor::new(&mut routine, entry);
    cursor.push_defer_scope(crate::exprs::cursor::DeferScopeKind::Ordinary);
    let outer_local = cursor.allocate_local(crate::LoweredTypeId(0), Some("outer".to_string()));
    cursor
        .register_lexical_drop(outer_local)
        .expect("register outer drop");
    cursor.push_defer_scope(crate::exprs::cursor::DeferScopeKind::Ordinary);
    cursor
        .register_defer(
            source_unit_id,
            scope_id,
            &[fol_parser::ast::AstNode::Return {
                syntax_id: None,
                value: None,
            }],
            false,
            Vec::new(),
        )
        .expect("register diverging defer");

    crate::exprs::body::lower_panic_terminator(
        typed_pkg,
        &type_table,
        &checked_type_map,
        &typed_pkg.identity,
        &decl_index,
        &mut cursor,
        None,
    )
    .expect("diverging defer inside panic terminator must not double-terminate or recurse");

    assert!(
        matches!(
            routine
                .blocks
                .get(entry)
                .and_then(|b| b.terminator.as_ref()),
            Some(LoweredTerminator::Return { value: None })
        ),
        "diverging dfr Return terminator should stand without being overwritten"
    );
    assert!(
        routine.instructions.iter().any(|instr| matches!(
            instr.kind,
            LoweredInstrKind::DropLocal { local } if local == outer_local
        )),
        "outer scope lexical drop must still run when inner dfr returns"
    );
}

#[test]
fn at_03_conditional_fin_consumption_guards_finalizer_with_drop_flag() {
    let lowered = lower_fixture_workspace(
        "typ Handle()(fin): rec = { id: int };\n\
         pro (Handle)finalize(): non = { return; };\n\
         pro[] take(h: Handle): int = { return h.id; };\n\
         pro[] take_bool(h: Handle): bol = { return h.id > 0; };\n\
         fun[] fallible(fail: bol): int / int = {\n\
             if (fail) { report 1; }\n\
             return 7;\n\
         };\n\
         pro[] cond_when_move(flag: bol): int = {\n\
             var h: Handle = { id = 1 };\n\
             when(flag) {\n\
                 case(true) { var _x: int = take([mov]h); }\n\
                 * { }\n\
             }\n\
             return 0;\n\
         };\n\
         pro[] cond_when_fin(flag: bol): int = {\n\
             var h: Handle = { id = 2 };\n\
             when(flag) {\n\
                 case(true) { [fin]h; }\n\
                 * { }\n\
             }\n\
             return 0;\n\
         };\n\
         pro[] cond_pipe_or(fail: bol): int = {\n\
             var h: Handle = { id = 3 };\n\
             var v: int = fallible(fail) || take([mov]h);\n\
             return v;\n\
         };\n\
         pro[] cond_short_circuit_and(flag: bol): bol = {\n\
             var h: Handle = { id = 4 };\n\
             return flag and take_bool([mov]h);\n\
         };\n\
         pro[] both_arms_consumed(flag: bol): int = {\n\
             var h: Handle = { id = 5 };\n\
             when(flag) {\n\
                 case(true) { var _x: int = take([mov]h); }\n\
                 * { [fin]h; }\n\
             }\n\
             return 0;\n\
         };\n\
         pro[] main(): int = { return 0; };\n",
    );
    let package = lowered.entry_package();
    let finalize_id = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "finalize")
        .expect("finalize routine should exist")
        .id;

    let assert_guarded_exit_finalize = |name: &str| {
        let routine = package
            .routine_decls
            .values()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("{name} should exist"));
        let fin_blocks: Vec<_> = routine
            .blocks
            .iter_with_ids()
            .filter(|(_, block)| {
                block.instructions.iter().any(|id| {
                    matches!(
                        routine.instructions.get(*id).map(|i| &i.kind),
                        Some(LoweredInstrKind::Call { callee, .. }) if *callee == finalize_id
                    )
                })
            })
            .map(|(id, _)| id)
            .collect();
        assert!(
            !fin_blocks.is_empty(),
            "{name} must retain an exit finalize call"
        );
        let exit_fin_block = *fin_blocks.last().unwrap();
        let guarded_by_branch = routine.blocks.iter().any(|block| {
            matches!(
                block.terminator,
                Some(LoweredTerminator::Branch { then_block, .. }) if then_block == exit_fin_block
            )
        });
        assert!(
            guarded_by_branch,
            "{name} exit finalizer block {exit_fin_block:?} must be guarded by a runtime drop-flag Branch"
        );
    };

    assert_guarded_exit_finalize("cond_when_move");
    assert_guarded_exit_finalize("cond_when_fin");
    assert_guarded_exit_finalize("cond_pipe_or");
    assert_guarded_exit_finalize("cond_short_circuit_and");

    let both = package
        .routine_decls
        .values()
        .find(|r| r.name == "both_arms_consumed")
        .expect("both_arms_consumed should exist");
    let both_fin_calls = both
        .instructions
        .iter()
        .filter(
            |i| matches!(i.kind, LoweredInstrKind::Call { callee, .. } if callee == finalize_id),
        )
        .count();
    assert_eq!(
        both_fin_calls, 1,
        "when one arm moves and the other [fin]s, only the explicit [fin] call should exist (no scope-exit finalize)"
    );
}
