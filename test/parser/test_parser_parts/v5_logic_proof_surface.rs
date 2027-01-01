use super::*;
use fol_parser::ast::{
    BinaryOperator, Connective, FunOption, LogClause, Pattern, Quantifier, Tactic, TacticArg,
    ThmOption, TypeOption, UnaryOperator, WhenCase,
};

fn fixture_declarations(path: &str) -> Vec<AstNode> {
    let mut file_stream = FileStream::from_file(path).expect("Should read V5 surface fixture");
    let mut lexer = Elements::init(&mut file_stream);
    let mut parser = AstParser::new();
    match parser
        .parse(&mut lexer)
        .unwrap_or_else(|errors| panic!("{path} should parse: {errors:?}"))
    {
        AstNode::Program { declarations } => declarations,
        other => panic!("Expected program node, got {other:?}"),
    }
}

fn fixture_error(path: &str) -> String {
    let mut file_stream = FileStream::from_file(path).expect("Should read removed-form fixture");
    let mut lexer = Elements::init(&mut file_stream);
    let mut parser = AstParser::new();
    let errors = parser
        .parse(&mut lexer)
        .expect_err("a removed form should not parse");
    errors
        .first()
        .map(|error| error.message.clone())
        .expect("a rejected fixture should report an error")
}

fn inline_declarations(src: &str) -> Vec<AstNode> {
    match parse_inline_program(src) {
        AstNode::Program { declarations } => declarations,
        other => panic!("Expected program node, got {other:?}"),
    }
}

fn inline_error(src: &str) -> String {
    let source = fol_stream::Source {
        call: "inline.fol".to_string(),
        path: "inline.fol".to_string(),
        data: src.to_string(),
        namespace: String::new(),
        package: "inline".to_string(),
    };
    let mut file_stream =
        FileStream::from_preloaded(vec![source]).expect("preloaded inline stream");
    let mut lexer = Elements::init(&mut file_stream);
    let mut parser = AstParser::new();
    let errors = parser
        .parse(&mut lexer)
        .expect_err("inline snippet should be rejected");
    errors
        .first()
        .map(|error| error.message.clone())
        .expect("a rejected snippet should report an error")
}

fn named<'a>(declarations: &'a [AstNode], wanted: &str) -> &'a AstNode {
    declarations
        .iter()
        .find(|node| match node {
            AstNode::LogDecl { name, .. }
            | AstNode::ThmDecl { name, .. }
            | AstNode::FunDecl { name, .. }
            | AstNode::ProDecl { name, .. }
            | AstNode::TypeDecl { name, .. }
            | AstNode::VarDecl { name, .. } => name == wanted,
            _ => false,
        })
        .unwrap_or_else(|| panic!("declaration '{wanted}' should be present"))
}

fn clauses_of(node: &AstNode) -> &[LogClause] {
    match node {
        AstNode::LogDecl { clauses, .. } => clauses,
        other => panic!("Expected logical declaration, got {other:?}"),
    }
}

fn statement_of(node: &AstNode) -> &AstNode {
    match node {
        AstNode::ThmDecl { statement, .. } => statement,
        other => panic!("Expected theorem, got {other:?}"),
    }
}

fn tactics_of(node: &AstNode) -> &[Tactic] {
    match node {
        AstNode::ThmDecl {
            proof: Some(proof), ..
        } => &proof.tactics,
        other => panic!("Expected proved theorem, got {other:?}"),
    }
}

fn term_arg(arg: &TacticArg) -> &AstNode {
    match arg {
        TacticArg::Term(node) => node,
        other => panic!("Expected a term argument, got {other:?}"),
    }
}

fn is_identifier(node: &AstNode, wanted: &str) -> bool {
    matches!(node, AstNode::Identifier { name, .. } if name == wanted)
}

fn implication(node: &AstNode) -> Option<(&AstNode, &AstNode)> {
    match node {
        AstNode::Connective {
            op: Connective::Implies,
            left,
            right,
        } => Some((left, right)),
        _ => None,
    }
}

#[test]
fn test_logicals_parse_as_clause_lists_with_labels_binders_and_wildcards() {
    let declarations = fixture_declarations("test/parser/simple_log_clauses.fol");

    let grandparent = clauses_of(named(&declarations, "grandparent"));
    assert_eq!(grandparent.len(), 1);
    assert!(grandparent[0].label.is_none());
    let AstNode::Quantified {
        quantifier: Quantifier::Exi,
        binders,
        body,
        ..
    } = &grandparent[0].body
    else {
        panic!(
            "an exi clause should parse as a binder: {:?}",
            grandparent[0]
        );
    };
    assert_eq!(binders.len(), 1);
    assert_eq!(binders[0].name, "p");
    assert!(matches!(
        body.as_ref(),
        AstNode::BinaryOp {
            op: BinaryOperator::And,
            ..
        }
    ));

    let ancestor = clauses_of(named(&declarations, "ancestor"));
    let labels = ancestor
        .iter()
        .map(|clause| clause.label.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(labels, vec![Some("direct"), Some("step")]);

    let AstNode::LogDecl { params, .. } = named(&declarations, "lonely") else {
        unreachable!();
    };
    assert_eq!(
        params
            .iter()
            .map(|param| param.name.as_str())
            .collect::<Vec<_>>(),
        vec!["people", "likes", "a"]
    );
    assert!(matches!(&params[1].param_type, FolType::Relation { columns } if columns.len() == 2));
    let lonely = clauses_of(named(&declarations, "lonely"));
    let AstNode::BinaryOp { right, .. } = &lonely[0].body else {
        panic!("lonely should be a conjunction");
    };
    let AstNode::UnaryOp {
        op: UnaryOperator::Not,
        operand,
    } = right.as_ref()
    else {
        panic!("the right conjunct should be a negation");
    };
    assert!(matches!(
        operand.as_ref(),
        AstNode::FunctionCall { name, args, .. }
            if name == "likes" && matches!(args.as_slice(), [_, AstNode::Wildcard { .. }])
    ));

    assert_eq!(clauses_of(named(&declarations, "reach")).len(), 2);
    assert!(clauses_of(named(&declarations, "empty")).is_empty());

    assert!(matches!(
        named(&declarations, "parent"),
        AstNode::VarDecl {
            type_hint: Some(FolType::Relation { columns }),
            value: Some(value),
            ..
        } if columns.len() == 2
            && matches!(value.as_ref(), AstNode::ContainerLiteral { elements, .. }
                if elements.len() == 3
                    && elements.iter().all(|row| matches!(row, AstNode::ContainerLiteral { elements, .. } if elements.len() == 2)))
    ));
    assert!(matches!(
        named(&declarations, "edges"),
        AstNode::VarDecl {
            type_hint: Some(FolType::Relation { .. }),
            value: Some(_),
            ..
        }
    ));

    let AstNode::ProDecl { body, .. } = named(&declarations, "main") else {
        unreachable!();
    };
    let wildcard_queries = body
        .iter()
        .filter(|stmt| {
            matches!(stmt, AstNode::VarDecl { value: Some(value), .. }
                if matches!(value.as_ref(), AstNode::FunctionCall { args, .. }
                    if args.iter().any(|arg| matches!(arg, AstNode::Wildcard { .. }))))
        })
        .count();
    assert_eq!(
        wildcard_queries, 2,
        "both '_' queries should keep wildcards"
    );
}

#[test]
fn test_ghost_logical_keeps_the_ghost_option_and_labels() {
    let declarations = fixture_declarations("test/parser/simple_log_ghost.fol");
    let even = named(&declarations, "even");
    assert!(matches!(even, AstNode::LogDecl { options, .. } if options == &vec![FunOption::Ghost]));
    assert!(even.is_erased_declaration());
    let labels = clauses_of(even)
        .iter()
        .map(|clause| clause.label.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        labels,
        vec![Some("zero".to_string()), Some("step".to_string())]
    );
}

#[test]
fn test_theorems_parse_statements_options_and_tactics() {
    let declarations = fixture_declarations("test/parser/simple_thm_proofs.fol");

    let zero_add = named(&declarations, "zero_add");
    assert!(matches!(
        statement_of(zero_add),
        AstNode::BinaryOp {
            op: BinaryOperator::Eq,
            ..
        }
    ));
    let induction = &tactics_of(zero_add)[0];
    assert_eq!(induction.name, "ind");
    assert!(is_identifier(term_arg(&induction.args[0]), "n"));
    assert_eq!(induction.arms.len(), 2);
    assert!(matches!(&induction.arms[0].pattern, Pattern::Name { name, .. } if name == "zero"));
    assert_eq!(induction.arms[0].body[0].name, "rfl");
    assert!(matches!(
        &induction.arms[1].pattern,
        Pattern::Constructor { path, fields }
            if path.joined() == "succ" && fields.len() == 2
    ));
    let rewrite = &induction.arms[1].body[0];
    assert_eq!(rewrite.name, "rew");
    assert!(
        matches!(term_arg(&rewrite.args[0]), AstNode::QualifiedIdentifier { path } if path.joined() == "nat::add_succ")
    );
    assert!(is_identifier(term_arg(&rewrite.args[1]), "ih"));

    let and_swap = named(&declarations, "and_swap");
    let (premise, conclusion) =
        implication(statement_of(and_swap)).expect("and_swap is an implication");
    assert!(matches!(
        premise,
        AstNode::BinaryOp {
            op: BinaryOperator::And,
            ..
        }
    ));
    assert!(matches!(
        conclusion,
        AstNode::BinaryOp {
            op: BinaryOperator::And,
            ..
        }
    ));
    let case_split = &tactics_of(and_swap)[1];
    assert_eq!(case_split.arms[0].body.len(), 3);

    let excluded = named(&declarations, "excluded_middle");
    assert!(matches!(
        excluded,
        AstNode::ThmDecl { options, proof: None, .. } if options == &vec![ThmOption::Axiom]
    ));
    assert!(matches!(
        statement_of(excluded),
        AstNode::Quantified {
            quantifier: Quantifier::All,
            ..
        }
    ));

    let iff_refl = named(&declarations, "iff_refl");
    assert!(matches!(
        iff_refl,
        AstNode::ThmDecl { options, .. }
            if options == &vec![ThmOption::Simp, ThmOption::Limit(5000)]
    ));
    assert!(matches!(
        statement_of(iff_refl),
        AstNode::Connective {
            op: Connective::Iff,
            ..
        }
    ));

    let chain = named(&declarations, "chain");
    let (first, rest) = implication(statement_of(chain)).expect("chain is an implication");
    assert!(is_identifier(first, "p"));
    let (second, last) = implication(rest).expect("'->' associates to the right");
    assert!(is_identifier(second, "q") && is_identifier(last, "r"));
    let options = &tactics_of(chain)[0].options;
    assert!(options.len() == 1 && options[0].name == "rev" && options[0].value.is_none());
    assert_eq!(tactics_of(chain)[1].args.len(), 2);
    assert!(tactics_of(chain)[2].args.is_empty());

    let AstNode::Quantified {
        quantifier: Quantifier::All,
        binders,
        body,
        ..
    } = statement_of(named(&declarations, "two_binders"))
    else {
        panic!("two_binders should be universally quantified");
    };
    assert_eq!(
        binders
            .iter()
            .map(|binder| binder.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    assert!(matches!(
        body.as_ref(),
        AstNode::Quantified {
            quantifier: Quantifier::Exi,
            ..
        }
    ));

    assert!(matches!(
        term_arg(&tactics_of(named(&declarations, "even_four"))[0].args[0]),
        AstNode::QualifiedIdentifier { path } if path.joined() == "even::step"
    ));
    assert!(implication(statement_of(named(&declarations, "dating_sym"))).is_some());
    assert!(matches!(
        named(&declarations, "length_self"),
        AstNode::ThmDecl { generics, params, .. } if generics.len() == 1 && params.len() == 1
    ));
}

#[test]
fn test_ghost_declarations_parse_constructor_fields_patterns_and_measures() {
    let declarations = fixture_declarations("test/parser/simple_ghost_declarations.fol");

    let lst = named(&declarations, "lst");
    let AstNode::TypeDecl {
        options,
        type_def:
            TypeDefinition::Entry {
                variant_meta,
                variant_order,
                ..
            },
        ..
    } = lst
    else {
        panic!("lst should be an entry type");
    };
    assert!(options.contains(&TypeOption::Ghost));
    assert_eq!(variant_order, &vec!["nil".to_string(), "cons".to_string()]);
    assert!(variant_meta["nil"].fields.is_empty());
    assert_eq!(
        variant_meta["cons"]
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        vec!["head", "tail"]
    );

    let AstNode::FunDecl { options, body, .. } = named(&declarations, "len") else {
        unreachable!();
    };
    assert!(options.contains(&FunOption::Ghost));
    let [AstNode::When { cases, .. }] = body.as_slice() else {
        panic!("a ghost function body is one expression: {body:?}");
    };
    assert!(matches!(
        &cases[0],
        WhenCase::Is { value: AstNode::Pattern(Pattern::Name { name, .. }), .. } if name == "nil"
    ));
    assert!(matches!(
        &cases[1],
        WhenCase::Is {
            value: AstNode::Pattern(Pattern::Constructor { path, fields }),
            ..
        } if path.joined() == "cons"
            && matches!(fields.as_slice(), [Pattern::Wildcard, Pattern::Name { name, .. }] if name == "tail")
    ));

    assert!(matches!(
        named(&declarations, "down"),
        AstNode::FunDecl { options, .. }
            if options.iter().any(|option| matches!(option, FunOption::Decreases(_)))
    ));

    assert!(matches!(
        statement_of(named(&declarations, "half_sum_breaks")),
        AstNode::FunctionCall { name, .. } if name == "brk"
    ));
    assert!(implication(statement_of(named(&declarations, "half_sum_le"))).is_some());

    let AstNode::ProDecl { body, .. } = named(&declarations, "count") else {
        unreachable!();
    };
    assert!(body.iter().any(|stmt| matches!(
        stmt,
        AstNode::Loop { decreases: Some(measure), .. }
            if matches!(measure.as_ref(), AstNode::BinaryOp { op: BinaryOperator::Sub, .. })
    )));
}

#[test]
fn test_proposition_levels_sit_above_the_expression_ladder() {
    let declarations = inline_declarations(concat!(
        "thm a(p, q, r: prp): not p -> q = prf { trv; };\n",
        "thm b(p, q, r: prp): p and exi x: int, q or r = prf { trv; };\n",
        "thm c(p, q: prp): (p -> q) and p = prf { trv; };\n",
        "thm d(p, q: prp): p -> q <-> q = prf { trv; };\n",
    ));

    let (premise, _) = implication(statement_of(named(&declarations, "a"))).unwrap();
    assert!(matches!(
        premise,
        AstNode::UnaryOp {
            op: UnaryOperator::Not,
            ..
        }
    ));

    let AstNode::BinaryOp {
        op: BinaryOperator::And,
        right,
        ..
    } = statement_of(named(&declarations, "b"))
    else {
        panic!("the binder is the right conjunct");
    };
    assert!(matches!(
        right.as_ref(),
        AstNode::Quantified { body, .. }
            if matches!(body.as_ref(), AstNode::BinaryOp { op: BinaryOperator::Or, .. })
    ));

    assert!(matches!(
        statement_of(named(&declarations, "c")),
        AstNode::BinaryOp { op: BinaryOperator::And, left, .. }
            if implication(left).is_some()
    ));
    assert!(matches!(
        statement_of(named(&declarations, "d")),
        AstNode::Connective { op: Connective::Iff, left, .. } if implication(left).is_some()
    ));
}

#[test]
fn test_exec_when_arms_keep_the_first_arrow_as_the_separator() {
    let declarations = inline_declarations(
        "fun[] pick(x: int): int = { return when(x) { is 1 -> 10; * -> 0; }; };",
    );
    let AstNode::FunDecl { body, .. } = &declarations[0] else {
        panic!("expected a function");
    };
    assert!(matches!(
        &body[0],
        AstNode::Return { value: Some(value), .. }
            if matches!(value.as_ref(), AstNode::When { cases, .. }
                if matches!(&cases[0], WhenCase::Is { value: AstNode::Literal(_), body } if matches!(body.as_slice(), [AstNode::Literal(_)])))
    ));
}

#[test]
fn test_removed_logical_forms_fail_with_ordinary_syntax_errors() {
    for (path, expected) in [
        (
            "test/parser/simple_removed_log_statement_body.fol",
            "Expected '=' before logical clauses",
        ),
        (
            "test/parser/simple_removed_log_receiver.fol",
            "Expected logical name after 'log'",
        ),
        (
            "test/parser/simple_removed_log_nested.fol",
            "Logical declarations are only allowed at file scope",
        ),
    ] {
        let message = fixture_error(path);
        assert!(
            message.contains(expected),
            "{path} should fail with '{expected}', got: {message}"
        );
    }
    for path in [
        "test/parser/simple_removed_log_anonymous.fol",
        "test/parser/simple_removed_std_default_log.fol",
        "test/parser/simple_removed_pattern_capture.fol",
        "test/parser/simple_removed_pattern_wildcard.fol",
    ] {
        let message = fixture_error(path);
        assert!(
            !message.is_empty(),
            "{path} should be rejected by the parser"
        );
    }
}

#[test]
fn test_proof_and_ghost_option_rules_are_enforced_by_the_parser() {
    for (src, expected) in [
        ("thm[axm] t: true = prf { rfl; };", "has no proof"),
        ("thm t: true;", "Expected '= prf"),
        (
            "pro[dec = 1] p(): int = { return 1; };",
            "Unknown routine option",
        ),
        (
            "pro[gho] p(): int = { return 1; };",
            "Unknown routine option",
        ),
        (
            "log[mut] r(a: int) = { a == 1; };",
            "Unknown routine option",
        ),
        (
            "thm t(p: prp): p <-> p <-> p = prf { trv; };",
            "does not chain",
        ),
        (
            "fun[] f(): int = { fun[gho] g(n: nat): nat = n; return 1; };",
            "Ghost declarations are only allowed at file scope",
        ),
        ("fun[gho] g(n: nat): nat = { return n; };", ""),
    ] {
        if expected.is_empty() {
            let _ = inline_error(src);
            continue;
        }
        let message = inline_error(src);
        assert!(
            message.contains(expected),
            "'{src}' should fail with '{expected}', got: {message}"
        );
    }
}

/// Every method call in a node tree, as `(method, argument count)`.
fn method_calls(node: &AstNode, out: &mut Vec<(String, usize)>) {
    if let AstNode::MethodCall { method, args, .. } = node {
        out.push((method.clone(), args.len()));
    }
    for child in node.children() {
        method_calls(child, out);
    }
}

#[test]
fn test_relation_methods_parse_including_the_has_keyword() {
    let declarations = fixture_declarations("test/parser/simple_rel_methods.fol");
    let mut calls = Vec::new();
    method_calls(named(&declarations, "main"), &mut calls);
    assert_eq!(
        calls,
        vec![
            ("add".to_string(), 2),
            ("remove".to_string(), 2),
            ("has".to_string(), 2),
            ("len".to_string(), 0),
        ]
    );
}

#[test]
fn test_tactic_arguments_bind_names_with_statements_and_values() {
    let declarations = fixture_declarations("test/parser/simple_thm_proofs.fol");
    let tactics = tactics_of(named(&declarations, "have_step"));
    let binding = |arg: &TacticArg| match arg {
        TacticArg::Binding {
            name,
            statement,
            value,
            ..
        } => (name.clone(), statement.is_some(), value.is_some()),
        other => panic!("Expected a binding argument, got {other:?}"),
    };
    assert_eq!(tactics[1].name, "hav");
    assert_eq!(binding(&tactics[1].args[0]), ("hq".to_string(), true, true));
    assert_eq!(
        binding(&tactics[2].args[0]),
        ("goal".to_string(), true, false)
    );
    assert_eq!(tactics[3].name, "gen");
    assert_eq!(binding(&tactics[3].args[0]), ("n".to_string(), false, true));
    assert!(is_identifier(term_arg(&tactics[4].args[0]), "hq"));
}

#[test]
fn test_calc_steps_are_arguments_and_numbered_arms_justify_them() {
    let declarations = inline_declarations(
        "thm chain(a, b, c: nat): a <= b -> b <= c -> a <= c = prf {\n\
         \x20   fix hab, hbc;\n\
         \x20   clc a <= b, b <= c { is 1 -> qed hab; is 2 -> { qed hbc; }; };\n\
         };\n",
    );
    let tactics = tactics_of(named(&declarations, "chain"));
    let clc = &tactics[1];
    assert_eq!(clc.name, "clc");
    assert_eq!(clc.args.len(), 2);
    assert!(matches!(
        term_arg(&clc.args[0]),
        AstNode::BinaryOp {
            op: BinaryOperator::Le,
            ..
        }
    ));
    let numbers: Vec<&str> = clc
        .arms
        .iter()
        .map(|arm| match &arm.pattern {
            Pattern::Number { value, .. } => value.as_str(),
            other => panic!("Expected a step number, got {other:?}"),
        })
        .collect();
    assert_eq!(numbers, ["1", "2"]);
    assert!(clc.arms.iter().all(|arm| arm.body.len() == 1));
}

#[test]
fn routines_take_promises() {
    use fol_parser::ast::Promise;

    let all = "no_panic, no_alloc, no_io";
    for source in [
        format!("fun[{all}] f(x: int): int = {{ return x; }};"),
        format!("pro[exp; no_panic; no_alloc; no_io] f(): non = {{ return; }};"),
        format!("fun[{all}, req = x > 0, ens = res > 0] f(x: int): int = {{ return x; }};"),
        format!("pro[{all}] (Box[mut, bor])f(): non = {{ return; }};"),
        format!("asm[x86_64, {all}] f(): non = {{\n    ret\n}};"),
    ] {
        let declarations = inline_declarations(&source);
        let promises = declarations[0].promises();
        assert!(promises.into_iter().eq(Promise::ALL), "{source}");
    }

    let source = "fun[no_io] f(x: int): int = { return x; };";
    let declarations = inline_declarations(source);
    assert!(declarations[0].promises().into_iter().eq([Promise::NoIo]));
    let plain = inline_declarations("fun[] f(x: int): int = { return x; };");
    assert!(plain[0].promises().is_empty());
}

#[test]
fn anonymous_routines_take_promises() {
    use fol_parser::ast::Promise;

    for kind in ["fun", "pro"] {
        let source = format!(
            "fun[] f(): int = {{ var g = {kind}[no_alloc] (x: int): int = {{ return x; }}; return 0; }};"
        );
        let declarations = inline_declarations(&source);
        let AstNode::FunDecl { body, .. } = &declarations[0] else {
            panic!("expected the routine");
        };
        let inner = body.iter().find_map(|node| match node {
            AstNode::VarDecl { value, .. } => value.as_ref().map(|value| value.promises()),
            _ => None,
        });
        let promises = inner.expect("expected the binding");
        assert!(promises.into_iter().eq([Promise::NoAlloc]), "{source}");
    }
}

#[test]
fn a_promise_needs_a_routine_that_runs() {
    for word in ["no_panic", "no_alloc", "no_io"] {
        for (source, message) in [
            (
                format!("log[{word}] even(n: nat) = {{ zero => n == 0; }};"),
                "Unknown routine option",
            ),
            (
                format!("fun[gho, {word}] twice(n: nat): nat = n + n;"),
                "A ghost routine never runs, so it cannot promise anything",
            ),
            (
                format!("fun[{word}, gho] twice(n: nat): nat = n + n;"),
                "A ghost routine never runs, so it cannot promise anything",
            ),
            (
                format!("std shape: pro = {{ fun[{word}] area(): int; }};"),
                "A required routine has no body, so it cannot promise anything",
            ),
            (
                format!("fun[{word}, {word}] f(): int = {{ return 0; }};"),
                "Duplicate",
            ),
        ] {
            let error = inline_error(&source);
            assert!(error.contains(message), "{source}: {error}");
        }
    }
    let with_body = "std shape: pro = { fun[no_io] area(): int = { return 7; }; };";
    assert_eq!(inline_declarations(with_body).len(), 1);
}

#[test]
fn promises_stay_ordinary_names() {
    for word in ["no_panic", "no_alloc", "no_io"] {
        let source = format!(
            "typ Box: rec = {{ {word}: int }};
fun[] {word}({word}: int): int = {{
    var[mut] other: int = {word};
    {{ var {word}: Box = {{ {word} = other }}; other = {word}.{word}; }};
    return {word};
}};"
        );
        let declarations = inline_declarations(&source);
        assert!(
            declarations
                .iter()
                .any(|node| matches!(node, AstNode::FunDecl { name, .. } if name == word)),
            "{source}"
        );
    }
}
