// FOL Parser - Clean AST-only implementation

pub mod ast;
pub mod outline;

// Re-export the AST parser
pub use ast::*;
use fol_stream::{FileStream, Source};

// Keep the public parser API's concrete diagnostic type; boxing it would be a
// source-breaking signature change for callers.
#[allow(clippy::result_large_err)]
pub fn parse_type_reference_text(
    source: &str,
) -> Result<ast::FolType, fol_diagnostics::Diagnostic> {
    let wrapped = format!("ali Tmp: {source};\n");
    let stream = FileStream::from_preloaded(vec![Source {
        call: "<inline-type>".to_string(),
        path: "<inline-type>".to_string(),
        data: wrapped,
        namespace: "inline".to_string(),
        package: "inline".to_string(),
    }])
    .map_err(|error| fol_diagnostics::Diagnostic::error("P1001", error.to_string()))?;
    let mut stream = stream;
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = ast::AstParser::new();
    let package = parser.parse_package(&mut lexer).map_err(|errors| {
        errors.into_iter().next().unwrap_or_else(|| {
            fol_diagnostics::Diagnostic::error("P1001", "inline type parse failed")
        })
    })?;
    let item = package
        .source_units
        .first()
        .and_then(|unit| unit.items.first())
        .ok_or_else(|| {
            fol_diagnostics::Diagnostic::error(
                "P1001",
                "inline type parse did not produce a declaration",
            )
        })?;
    let ast::AstNode::AliasDecl { target, .. } = &item.node else {
        return Err(fol_diagnostics::Diagnostic::error(
            "P1001",
            "inline type parse did not produce an alias target",
        ));
    };
    Ok(strip_type_syntax_ids(target.clone()))
}

fn strip_type_syntax_ids(typ: ast::FolType) -> ast::FolType {
    match typ {
        ast::FolType::Array { element_type, size } => ast::FolType::Array {
            element_type: Box::new(strip_type_syntax_ids(*element_type)),
            size,
        },
        ast::FolType::Vector { element_type } => ast::FolType::Vector {
            element_type: Box::new(strip_type_syntax_ids(*element_type)),
        },
        ast::FolType::Sequence { element_type } => ast::FolType::Sequence {
            element_type: Box::new(strip_type_syntax_ids(*element_type)),
        },
        ast::FolType::Matrix {
            element_type,
            dimensions,
        } => ast::FolType::Matrix {
            element_type: Box::new(strip_type_syntax_ids(*element_type)),
            dimensions,
        },
        ast::FolType::Set { types } => ast::FolType::Set {
            types: types.into_iter().map(strip_type_syntax_ids).collect(),
        },
        ast::FolType::Map {
            key_type,
            value_type,
        } => ast::FolType::Map {
            key_type: Box::new(strip_type_syntax_ids(*key_type)),
            value_type: Box::new(strip_type_syntax_ids(*value_type)),
        },
        ast::FolType::Channel { element_type } => ast::FolType::Channel {
            element_type: Box::new(strip_type_syntax_ids(*element_type)),
        },
        ast::FolType::ChannelSender { element_type } => ast::FolType::ChannelSender {
            element_type: Box::new(strip_type_syntax_ids(*element_type)),
        },
        ast::FolType::ChannelReceiver { element_type } => ast::FolType::ChannelReceiver {
            element_type: Box::new(strip_type_syntax_ids(*element_type)),
        },
        ast::FolType::Mutex { inner } => ast::FolType::Mutex {
            inner: Box::new(strip_type_syntax_ids(*inner)),
        },
        ast::FolType::Relation { columns } => ast::FolType::Relation {
            columns: columns.into_iter().map(strip_type_syntax_ids).collect(),
        },
        ast::FolType::Record { fields } => ast::FolType::Record {
            fields: fields
                .into_iter()
                .map(|(name, typ)| (name, strip_type_syntax_ids(typ)))
                .collect(),
        },
        ast::FolType::Entry { variants } => ast::FolType::Entry {
            variants: variants
                .into_iter()
                .map(|(name, typ)| (name, typ.map(strip_type_syntax_ids)))
                .collect(),
        },
        ast::FolType::Optional { inner } => ast::FolType::Optional {
            inner: Box::new(strip_type_syntax_ids(*inner)),
        },
        ast::FolType::Owned { inner } => ast::FolType::Owned {
            inner: Box::new(strip_type_syntax_ids(*inner)),
        },
        ast::FolType::Borrowed {
            inner,
            lifetime,
            mutable,
        } => ast::FolType::Borrowed {
            inner: Box::new(strip_type_syntax_ids(*inner)),
            lifetime,
            mutable,
        },
        ast::FolType::Multiple { types } => ast::FolType::Multiple {
            types: types.into_iter().map(strip_type_syntax_ids).collect(),
        },
        ast::FolType::Union { types } => ast::FolType::Union {
            types: types.into_iter().map(strip_type_syntax_ids).collect(),
        },
        ast::FolType::Pointer { qualifier, target } => ast::FolType::Pointer {
            qualifier,
            target: Box::new(strip_type_syntax_ids(*target)),
        },
        ast::FolType::Error { inner } => ast::FolType::Error {
            inner: inner.map(|inner| Box::new(strip_type_syntax_ids(*inner))),
        },
        ast::FolType::Eventual {
            value_type,
            error_type,
            lifetime,
        } => ast::FolType::Eventual {
            value_type: Box::new(strip_type_syntax_ids(*value_type)),
            error_type: error_type.map(|error_type| Box::new(strip_type_syntax_ids(*error_type))),
            lifetime,
        },
        ast::FolType::Limited { base, limits } => ast::FolType::Limited {
            base: Box::new(strip_type_syntax_ids(*base)),
            limits,
        },
        ast::FolType::Function {
            params,
            return_type,
            error_type,
            env_lifetime,
            procedure,
        } => ast::FolType::Function {
            params: params.into_iter().map(strip_type_syntax_ids).collect(),
            return_type: Box::new(strip_type_syntax_ids(*return_type)),
            error_type: error_type.map(|err| Box::new(strip_type_syntax_ids(*err))),
            env_lifetime,
            procedure,
        },
        ast::FolType::Generic { name, constraints } => ast::FolType::Generic {
            name,
            constraints: constraints.into_iter().map(strip_type_syntax_ids).collect(),
        },
        ast::FolType::Named { name, .. } => ast::FolType::Named {
            syntax_id: None,
            name,
        },
        ast::FolType::QualifiedNamed { path } => ast::FolType::QualifiedNamed {
            path: ast::QualifiedPath::new(path.segments),
        },
        other => other,
    }
}

/// Source kind names used by import declarations and tree-sitter.
pub const SOURCE_KIND_NAMES: &[&str] = &["loc", "pkg", "asm"];

/// Container type names used by syntax and tree-sitter.
pub const CONTAINER_TYPE_NAMES: &[&str] = &["arr", "vec", "seq", "set", "map", "rel"];

/// Shell type names used by syntax and tree-sitter.
pub const SHELL_TYPE_NAMES: &[&str] = &["opt", "err"];

#[cfg(test)]
mod tests {
    use super::*;
    use ast::FolType;

    #[test]
    fn borrow_type_options_parse_to_borrowed_types() {
        assert!(matches!(
            parse_type_reference_text("int[bor]"),
            Ok(FolType::Borrowed {
                mutable: false,
                lifetime: None,
                ..
            })
        ));
        assert!(matches!(
            parse_type_reference_text("int[mut, bor]"),
            Ok(FolType::Borrowed { mutable: true, .. })
        ));
        match parse_type_reference_text("int[bor=L]") {
            Ok(FolType::Borrowed { lifetime, .. }) => {
                assert_eq!(lifetime.as_deref(), Some("L"));
            }
            other => panic!("expected a borrowed type with a lifetime, got {other:?}"),
        }
    }

    #[test]
    fn eventual_types_parse_with_and_without_an_error_channel() {
        match parse_type_reference_text("evt[int]") {
            Ok(FolType::Eventual {
                value_type,
                error_type,
                ..
            }) => {
                assert!(matches!(*value_type, FolType::Int { .. }));
                assert!(error_type.is_none());
            }
            other => panic!("expected an infallible eventual type, got {other:?}"),
        }
        match parse_type_reference_text("evt[int / str]") {
            Ok(FolType::Eventual {
                value_type,
                error_type,
                ..
            }) => {
                assert!(matches!(*value_type, FolType::Int { .. }));
                assert!(error_type.is_some_and(|error| error.is_builtin_str()));
            }
            other => panic!("expected a recoverable eventual type, got {other:?}"),
        }
        // Public spelling with a named parent-scope lifetime (V3_MEM §8.1).
        match parse_type_reference_text("evt[L, int]") {
            Ok(FolType::Eventual {
                value_type,
                error_type,
                lifetime,
            }) => {
                assert_eq!(lifetime.as_deref(), Some("L"));
                assert!(matches!(*value_type, FolType::Int { .. }));
                assert!(error_type.is_none());
            }
            other => panic!("expected a lifetime-carrying eventual type, got {other:?}"),
        }
        match parse_type_reference_text("evt[L, int / str]") {
            Ok(FolType::Eventual {
                value_type,
                error_type,
                lifetime,
            }) => {
                assert_eq!(lifetime.as_deref(), Some("L"));
                assert!(matches!(*value_type, FolType::Int { .. }));
                assert!(error_type.is_some_and(|error| error.is_builtin_str()));
            }
            other => panic!("expected a recoverable lifetime-carrying eventual, got {other:?}"),
        }
    }

    #[test]
    fn channel_endpoint_types_parse_the_tx_marker() {
        match parse_type_reference_text("chn[int]") {
            Ok(FolType::Channel { element_type }) => {
                assert!(matches!(*element_type, FolType::Int { .. }));
            }
            other => panic!("expected a full channel type, got {other:?}"),
        }
        match parse_type_reference_text("chn[tx, int]") {
            Ok(FolType::ChannelSender { element_type }) => {
                assert!(matches!(*element_type, FolType::Int { .. }));
            }
            other => panic!("expected a sender endpoint type, got {other:?}"),
        }
        match parse_type_reference_text("chn[rx, int]") {
            Ok(FolType::ChannelReceiver { element_type }) => {
                assert!(matches!(*element_type, FolType::Int { .. }));
            }
            other => panic!("expected a receiver endpoint type, got {other:?}"),
        }
    }

    #[test]
    fn non_borrow_type_options_are_unaffected() {
        // A sized integer option must still parse as an integer, not a borrow.
        assert!(matches!(
            parse_type_reference_text("int[64]"),
            Ok(FolType::Int { .. })
        ));
    }
}

#[cfg(test)]
mod empty_line_comment_tests {
    use fol_stream::{FileStream, Source};

    /// Parse a snippet and count the `use` declarations that survived.
    ///
    /// Comments are themselves items, so a raw item count would move with the
    /// comment under test rather than with what it damaged.
    fn use_declarations(source: &str) -> usize {
        let stream = FileStream::from_preloaded(vec![Source {
            call: "<test>".to_string(),
            path: "<test>".to_string(),
            data: source.to_string(),
            namespace: "test".to_string(),
            package: "test".to_string(),
        }])
        .expect("the stream should build");
        let mut stream = stream;
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = crate::ast::AstParser::new();
        let package = parser
            .parse_package(&mut lexer)
            .expect("the snippet should parse");
        package
            .source_units
            .first()
            .map(|unit| {
                unit.items
                    .iter()
                    .filter(|item| matches!(item.node, crate::ast::AstNode::UseDecl { .. }))
                    .count()
            })
            .unwrap_or_default()
    }

    /// An empty `//` used to swallow the line after it.
    ///
    /// The line-comment scanner bumped once past the second slash and then ran
    /// a loop testing the character *after* the cursor. With any comment text
    /// that bump consumed comment text, which is right; with an empty `//` it
    /// consumed the newline, and the loop then ate the whole following line.
    ///
    /// The visible damage was a silently dropped declaration: a file whose
    /// first `use` sat directly under a `//` line lost that import and failed
    /// later with an unresolved-name error pointing at the use site, with
    /// nothing wrong there.
    #[test]
    fn an_empty_line_comment_does_not_swallow_the_next_line() {
        let expected = use_declarations("use std: pkg = {\"std\"};\n");
        assert_eq!(expected, 1, "the baseline should have one use declaration");

        for source in [
            "//\nuse std: pkg = {\"std\"};\n",
            "// note\n//\nuse std: pkg = {\"std\"};\n",
            "//\n//\nuse std: pkg = {\"std\"};\n",
        ] {
            assert_eq!(
                use_declarations(source),
                1,
                "an empty // swallowed the declaration in {source:?}"
            );
        }
    }

    /// A comment with text still ends at its own newline.
    #[test]
    fn a_line_comment_still_ends_at_its_newline() {
        for source in [
            "// note\nuse std: pkg = {\"std\"};\n",
            "// \nuse std: pkg = {\"std\"};\n",
            "//x\nuse std: pkg = {\"std\"};\n",
        ] {
            assert_eq!(use_declarations(source), 1, "for {source:?}");
        }
    }
}

#[cfg(test)]
mod hardening_tests {
    use crate::ast::{AstNode, AstParser, FolType, FunOption, UnaryOperator};
    use fol_stream::{FileStream, Source};

    fn parse_pkg(
        source: &str,
    ) -> Result<crate::ast::ParsedPackage, Vec<fol_diagnostics::Diagnostic>> {
        let mut stream = FileStream::from_preloaded(vec![Source {
            call: "<test>".to_string(),
            path: "<test>".to_string(),
            data: source.to_string(),
            namespace: "test".to_string(),
            package: "test".to_string(),
        }])
        .expect("stream should build");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        parser.parse_package(&mut lexer)
    }

    #[test]
    fn pow_chain_is_iterative_and_bounded() {
        let mut expr = String::from("fun[] f(): int = { return 2");
        for _ in 0..2000 {
            expr.push_str(" ^ 2");
        }
        expr.push_str("; };");
        let errs = parse_pkg(&expr).expect_err("2000 chained ^ must fail cleanly");
        assert!(errs
            .iter()
            .any(|e| e.message.contains("Exponentiation chain exceeded")));
    }

    #[test]
    fn parse_literal_handles_single_quote_character_without_panic() {
        let parser = AstParser::new();
        assert!(parser.parse_literal("\"").is_err());
        assert!(parser.parse_literal("'").is_err());
        assert!(parser.parse_literal("\"\"").is_ok());
        assert!(parser.parse_literal("''").is_ok());
    }

    #[test]
    fn pipe_chain_exceeding_cap_returns_error() {
        let mut src = String::from("fun[] f(x: int): int = { return x");
        for _ in 0..35 {
            src.push_str(" | g");
        }
        src.push_str("; };");
        let errs = parse_pkg(&src).expect_err(">32 pipe stages must error");
        assert!(errs
            .iter()
            .any(|e| e.message.contains("Pipe expression exceeded")));
    }

    #[test]
    fn joined_bounds_accept_qualified_standards() {
        let pkg = parse_pkg("fun[] f(T: a + mod::B)(x: T): T = { return x; };")
            .expect("qualified bound after '+' should parse");
        assert_eq!(pkg.source_units[0].items.len(), 1);
    }

    #[test]
    fn skip_ignorable_handles_over_two_hundred_comment_lines() {
        let mut src = String::from("fun[] f(): int = {\n");
        for i in 0..205 {
            src.push_str(&format!("    // comment {i}\n"));
        }
        src.push_str("    return 1;\n};\n");
        let pkg = parse_pkg(&src).expect("205 consecutive comment lines should parse");
        assert_eq!(pkg.source_units[0].items.len(), 1);
    }

    #[test]
    fn pro_accepts_contract_options_req_and_ens() {
        let pkg = parse_pkg("pro[req = x > 0, ens = true] p(x: int): non = {};")
            .expect("pro[req/ens] should parse");
        match &pkg.source_units[0].items[0].node {
            AstNode::ProDecl { options, .. } => {
                assert!(options.iter().any(|o| matches!(o, FunOption::Requires(_))));
                assert!(options.iter().any(|o| matches!(o, FunOption::Ensures(_))));
            }
            other => panic!("expected ProDecl, got {other:?}"),
        }
    }

    #[test]
    fn deref_assignment_lookahead_supports_chains_and_compound_ops() {
        let src = r#"
pro[] p(): non = {
    [drf]a.b = 1;
    [drf]arr[0] = 2;
    [drf]m::x = 3;
    [drf]x += 4;
};
"#;
        let pkg = parse_pkg(src).expect("deref chain and compound assignments should parse");
        match &pkg.source_units[0].items[0].node {
            AstNode::ProDecl { body, .. } => {
                assert_eq!(body.len(), 4);
                for stmt in body {
                    match stmt {
                        AstNode::Assignment { target, .. } => {
                            assert!(matches!(
                                target.as_ref(),
                                AstNode::UnaryOp {
                                    op: UnaryOperator::Deref,
                                    ..
                                }
                            ));
                        }
                        other => panic!("expected Assignment, got {other:?}"),
                    }
                }
            }
            other => panic!("expected ProDecl, got {other:?}"),
        }
    }

    #[test]
    fn qualified_explicit_generic_call_parses() {
        let pkg = parse_pkg("fun[] f(): int = { return m::id::[int](1); };")
            .expect("qualified explicit generic call should parse");
        match &pkg.source_units[0].items[0].node {
            AstNode::FunDecl { body, .. } => match &body[0] {
                AstNode::Return {
                    value: Some(expr), ..
                } => match expr.as_ref() {
                    AstNode::QualifiedFunctionCall {
                        path,
                        type_args,
                        args,
                    } => {
                        assert_eq!(path.segments, vec!["m", "id"]);
                        assert!(path.syntax_id().is_some());
                        assert!(path.final_syntax_id().is_some());
                        assert_ne!(path.syntax_id(), path.final_syntax_id());
                        assert_eq!(type_args.len(), 1);
                        assert!(matches!(type_args[0], FolType::Int { .. }));
                        assert_eq!(args.len(), 1);
                    }
                    other => panic!("expected QualifiedFunctionCall, got {other:?}"),
                },
                other => panic!("expected Return, got {other:?}"),
            },
            other => panic!("expected FunDecl, got {other:?}"),
        }
    }

    #[test]
    fn qualified_generic_entry_constructor_and_quoted_colon_call_parse() {
        let entry_pkg = parse_pkg("fun[] f(): int = { return mod::Opt::Some::[int](1); };")
            .expect("qualified generic entry constructor should parse");
        match &entry_pkg.source_units[0].items[0].node {
            AstNode::FunDecl { body, .. } => match &body[0] {
                AstNode::Return {
                    value: Some(expr), ..
                } => match expr.as_ref() {
                    AstNode::QualifiedFunctionCall {
                        path,
                        type_args,
                        args,
                    } => {
                        assert_eq!(path.segments, vec!["mod", "Opt", "Some"]);
                        assert!(path.final_syntax_id().is_some());
                        assert_ne!(path.syntax_id(), path.final_syntax_id());
                        assert_eq!(type_args.len(), 1);
                        assert!(matches!(type_args[0], FolType::Int { .. }));
                        assert_eq!(args.len(), 1);
                    }
                    other => panic!("expected QualifiedFunctionCall, got {other:?}"),
                },
                other => panic!("expected Return, got {other:?}"),
            },
            other => panic!("expected FunDecl, got {other:?}"),
        }

        let quoted_pkg =
            parse_pkg("fun[] \"a::b\"(x: int): int = { return x; };\nfun[] main(): int = { return \"a::b\"(1); };")
                .expect("quoted callable containing :: should parse");
        match &quoted_pkg.source_units[0].items[1].node {
            AstNode::FunDecl { body, .. } => match &body[0] {
                AstNode::Return {
                    value: Some(expr), ..
                } => match expr.as_ref() {
                    AstNode::FunctionCall { name, args, .. } => {
                        assert_eq!(name, "a::b");
                        assert_eq!(args.len(), 1);
                    }
                    other => panic!("expected plain FunctionCall, got {other:?}"),
                },
                other => panic!("expected Return, got {other:?}"),
            },
            other => panic!("expected FunDecl, got {other:?}"),
        }
    }

    #[test]
    fn when_rejects_unclosed_and_duplicate_default_arms() {
        assert!(parse_pkg("fun[] f(x: int): non = { when (x) { case (1) { } };").is_err());
        let dup = parse_pkg("fun[] f(x: int): non = { when (x) { * { } * { } }; };")
            .expect_err("duplicate * default arm must fail");
        assert!(dup
            .iter()
            .any(|e| e.message.contains("Duplicate default arm")));
    }

    #[test]
    fn top_level_recovery_preserves_prior_errors_on_missing_semicolon() {
        let errs = parse_pkg("var = 1;\nvar ok = 2\n")
            .expect_err("both broken declaration and missing semicolon should report");
        assert!(
            errs.len() >= 2,
            "expected at least 2 errors, got {:?}",
            errs
        );
    }

    #[test]
    fn binding_list_over_256_returns_error() {
        let mut src = String::from("var ");
        for i in 0..260 {
            if i > 0 {
                src.push_str(", ");
            }
            src.push_str(&format!("x{i}"));
        }
        src.push_str(": int = 0;");
        let errs = parse_pkg(&src).expect_err("260 bindings must return parser-limit error");
        assert!(errs
            .iter()
            .any(|e| e.message.contains("256-pattern parser limit")));
    }

    #[test]
    fn long_comment_gap_before_assignment_parses_beyond_thirty_two_tokens() {
        let mut src = String::from("pro[] p(): non = {\n    x");
        for i in 0..45 {
            src.push_str(&format!("\n    // comment {i}"));
        }
        src.push_str("\n    = 1;\n};\n");
        let pkg = parse_pkg(&src).expect("assignment past >40 comment tokens should parse");
        match &pkg.source_units[0].items[0].node {
            AstNode::ProDecl { body, .. } => {
                assert!(body.iter().any(|n| matches!(n, AstNode::Assignment { .. })));
            }
            other => panic!("expected ProDecl, got {other:?}"),
        }
    }

    #[test]
    fn non_type_argument_error_names_non() {
        let errs = parse_pkg("fun[] f(): non[int] = {};").expect_err("non[int] must fail");
        assert!(
            errs.iter().any(|e| e
                .message
                .contains("Expected zero type arguments for non[...]")),
            "unexpected errors: {:?}",
            errs
        );
    }

    #[test]
    fn deep_primary_prefix_chains_hit_nesting_limit() {
        let cases = [
            format!("fun[] f(x: int): int = {{ return {}x; }};", "-".repeat(120)),
            format!(
                "fun[] f(x: int): int = {{ return {}x; }};",
                "[>]".repeat(120)
            ),
            format!(
                "fun[] f(x: int): int = {{ return {}x; }};",
                "[drf]".repeat(120)
            ),
            format!(
                "fun[] f(x: int): int = {{ return {}x; }};",
                "[mov]".repeat(120)
            ),
        ];
        for src in cases {
            let errs = parse_pkg(&src).expect_err("deep prefix chain must return nesting error");
            assert!(
                errs.iter().any(|e| e
                    .message
                    .contains("Nesting exceeds the maximum supported depth")),
                "unexpected errors: {:?}",
                errs
            );
        }
    }

    #[test]
    fn pipe_stage_lookahead_stops_at_statement_terminators_and_handles_long_pipe_gaps() {
        let bare_if = concat!(
            "fun[] f(x: int): non = { x | if; };\n",
            "fun[] g(y: int): non = { if (y > 0) { }; };\n",
        );
        let pkg = parse_pkg(bare_if)
            .expect("lookahead must stop at ';' instead of scanning into subsequent functions");
        assert_eq!(pkg.source_units[0].items.len(), 2);

        let bare_loop = concat!(
            "fun[] f(x: int): non = { x | loop; };\n",
            "fun[] g(y: int): non = { if (y > 0) { }; };\n",
        );
        let errs = parse_pkg(bare_loop).expect_err("bare loop pipe stage must fail cleanly");
        assert!(
            errs.iter().any(|e| e
                .message
                .contains("Expected an expression, found the keyword 'loop'")),
            "lookahead must not treat bare loop as loop(...) statement: {:?}",
            errs
        );

        let mut spaced_or = String::from("fun[] f(a: bol, b: bol): bol = {\n    return a |");
        for i in 0..24 {
            spaced_or.push_str(&format!("\n    // comment {i}"));
        }
        spaced_or.push_str("\n    | b;\n};\n");
        let pkg = parse_pkg(&spaced_or)
            .expect("logical or with >16 ignorable tokens between '|' and '|' should parse");
        assert_eq!(pkg.source_units[0].items.len(), 1);
    }
}
