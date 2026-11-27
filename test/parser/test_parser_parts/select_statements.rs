use super::*;

#[test]
fn test_select_statement_parsing() {
    let mut file_stream = FileStream::from_file("test/parser/simple_fun_select_stmt.fol")
        .expect("Should read select statement fixture");

    let mut lexer = Elements::init(&mut file_stream);
    let mut parser = AstParser::new();
    let ast = parser
        .parse(&mut lexer)
        .expect("Parser should parse select statements");

    match ast {
        AstNode::Program { declarations } => {
            assert!(declarations.iter().any(|node| {
                matches!(
                    node,
                    AstNode::ProDecl { body, .. }
                        if body.iter().any(|stmt| matches!(
                            stmt,
                            AstNode::Select { arms, default, .. }
                                if arms.len() == 2
                                    && arms[0].binding == "left"
                                    && arms[1].binding == "right"
                                    && default.is_none()
                        ))
                )
            }));
        }
        _ => panic!("Expected program node"),
    }
}
