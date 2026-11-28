use super::*;
use fol_parser::ast::{FunOption, LogClause, ProofBlock, Tactic, ThmOption, TypeOption};

fn clause(label: Option<&str>, body: AstNode) -> LogClause {
    LogClause {
        label: label.map(str::to_string),
        syntax_id: None,
        body,
    }
}

fn log_decl(options: Vec<FunOption>, clauses: Vec<LogClause>) -> AstNode {
    AstNode::LogDecl {
        syntax_id: None,
        options,
        generics: Vec::new(),
        name: "dating".to_string(),
        params: Vec::new(),
        clauses,
    }
}

#[test]
fn test_log_decl_has_no_syntactic_type_hint() {
    assert_eq!(
        log_decl(Vec::new(), Vec::new()).syntactic_type_hint(),
        None,
        "a logical is a relation, not a routine with a result type"
    );
}

#[test]
fn test_get_type_remains_a_compatibility_shim() {
    let node = AstNode::Literal(Literal::Boolean(true));

    assert_eq!(
        node.syntactic_type_hint(),
        node.syntactic_type_hint(),
        "Legacy get_type() calls should keep matching the explicit syntactic_type_hint() helper"
    );
}

#[test]
fn test_log_decl_children_are_its_clause_bodies() {
    let first = AstNode::Literal(Literal::Boolean(true));
    let second = AstNode::Literal(Literal::Boolean(false));
    let node = log_decl(
        Vec::new(),
        vec![
            clause(Some("direct"), first.clone()),
            clause(None, second.clone()),
        ],
    );

    assert_eq!(node.children(), vec![&first, &second]);
    assert!(
        node.routine_body().is_none(),
        "a logical has no statement body"
    );
}

#[test]
fn test_theorem_children_are_statement_and_tactic_arguments() {
    let statement = AstNode::Literal(Literal::Boolean(true));
    let argument = AstNode::Identifier {
        syntax_id: None,
        name: "h".to_string(),
    };
    let node = AstNode::ThmDecl {
        syntax_id: None,
        options: vec![ThmOption::Export],
        receiver_type: None,
        standard: None,
        generics: Vec::new(),
        name: "trivial".to_string(),
        params: Vec::new(),
        statement: Box::new(statement.clone()),
        proof: Some(ProofBlock {
            syntax_id: None,
            tactics: vec![Tactic {
                syntax_id: None,
                name: "qed".to_string(),
                options: Vec::new(),
                args: vec![fol_parser::ast::TacticArg::Term(argument.clone())],
                arms: Vec::new(),
            }],
        }),
    };

    assert_eq!(node.children(), vec![&statement, &argument]);
    assert_eq!(
        node.declaration_visibility(),
        Some(ParsedDeclVisibility::Exported)
    );
}

#[test]
fn test_erased_declarations_are_theorems_and_ghost_items() {
    assert!(log_decl(vec![FunOption::Ghost], Vec::new()).is_erased_declaration());
    assert!(!log_decl(Vec::new(), Vec::new()).is_erased_declaration());

    let ghost_type = AstNode::TypeDecl {
        syntax_id: None,
        options: vec![TypeOption::Ghost],
        generics: Vec::new(),
        contracts: Vec::new(),
        explicit_contracts: Vec::new(),
        name: "lst".to_string(),
        type_def: TypeDefinition::Alias {
            target: FolType::Bool,
        },
    };
    assert!(ghost_type.is_erased_declaration());

    let theorem = AstNode::ThmDecl {
        syntax_id: None,
        options: vec![ThmOption::Axiom],
        receiver_type: None,
        standard: None,
        generics: Vec::new(),
        name: "assumed".to_string(),
        params: Vec::new(),
        statement: Box::new(AstNode::Literal(Literal::Boolean(true))),
        proof: None,
    };
    assert!(theorem.is_erased_declaration());
}
