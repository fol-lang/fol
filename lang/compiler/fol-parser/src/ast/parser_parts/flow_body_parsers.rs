use super::*;

impl AstParser {
    pub(super) fn flow_nodes_to_expr(&self, nodes: Vec<AstNode>) -> AstNode {
        if nodes.len() == 1 {
            nodes.into_iter().next().expect("one node")
        } else {
            AstNode::Block {
                syntax_id: None,
                statements: nodes,
            }
        }
    }

    pub(super) fn parse_flow_body_nodes(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<AstNode>, ParseError> {
        let flow = tokens.curr(false)?;
        if !matches!(flow.key(), KEYWORD::Operator(OPERATOR::Flow)) {
            return Err(ParseError::from_token(
                &flow,
                "Expected '=>' to start flow body".to_string(),
            ));
        }
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let (nodes, _) = self.parse_form_or_expression(tokens)?;
        Ok(nodes)
    }
}
