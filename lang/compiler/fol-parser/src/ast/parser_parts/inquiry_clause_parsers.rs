use super::recovery_parsers::BodyKind;
use super::*;

impl AstParser {
    pub(super) fn parse_routine_body_with_inquiries(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
        missing_close_message: &str,
    ) -> Result<(Vec<AstNode>, Vec<AstNode>), ParseError> {
        let mut inquiries = Vec::new();
        let body = self.parse_statements(
            tokens,
            missing_close_message,
            BodyKind::Routine(&mut inquiries),
        )?;
        Ok((body, inquiries))
    }

    pub(super) fn parse_optional_inquiry_clause(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<AstNode>, ParseError> {
        self.skip_ignorable(tokens)?;
        let where_token = match tokens.curr(false) {
            Ok(token) => token,
            Err(_) => return Ok(Vec::new()),
        };

        if !matches!(where_token.key(), KEYWORD::Keyword(BUILDIN::Where)) {
            return Ok(Vec::new());
        }
        let _ = tokens.bump();

        self.skip_ignorable(tokens)?;
        let open = tokens.curr(false)?;
        if !matches!(open.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
            return Err(ParseError::from_token(
                &open,
                "Expected '(' after 'where'".to_string(),
            ));
        }
        let _ = tokens.bump();

        let mut targets = Vec::new();
        let mut seen_targets = HashSet::new();
        loop {
            self.skip_ignorable(tokens)?;
            let target_token = tokens.curr(false)?;
            let target = self.parse_inquiry_target(tokens)?;
            let duplicate_key = target.duplicate_key();
            if !seen_targets.insert(canonical_identifier_key(&duplicate_key)) {
                return Err(ParseError::from_token(
                    &target_token,
                    format!("Duplicate inquiry clause for '{}'", duplicate_key),
                ));
            }
            targets.push(target);

            self.skip_ignorable(tokens)?;

            self.skip_ignorable(tokens)?;
            let close = tokens.curr(false)?;
            if matches!(
                close.key(),
                KEYWORD::Symbol(SYMBOL::Comma) | KEYWORD::Symbol(SYMBOL::Semi)
            ) {
                let _ = tokens.bump();
                continue;
            }
            if !matches!(close.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                return Err(ParseError::from_token(
                    &close,
                    "Expected ',', ';', or ')' after inquiry target".to_string(),
                ));
            }
            let _ = tokens.bump();
            break;
        }

        self.skip_ignorable(tokens)?;
        let open_body = tokens.curr(false)?;
        if matches!(open_body.key(), KEYWORD::Operator(OPERATOR::Flow)) {
            let expr = self.flow_nodes_to_expr(self.parse_flow_body_nodes(tokens)?);
            return Ok(targets
                .into_iter()
                .map(|target| AstNode::Inquiry {
                    target,
                    body: vec![expr.clone()],
                })
                .collect());
        }

        if !matches!(open_body.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
            return Err(ParseError::from_token(
                &open_body,
                "Expected '{' or '=>' to start inquiry body".to_string(),
            ));
        }
        let _ = tokens.bump();

        let body = self.parse_inquiry_body(tokens)?;
        Ok(targets
            .into_iter()
            .map(|target| AstNode::Inquiry {
                target,
                body: body.clone(),
            })
            .collect())
    }

    pub(super) fn parse_inquiry_target(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<InquiryTarget, ParseError> {
        self.skip_ignorable(tokens)?;
        let token = tokens.curr(false)?;

        if token.key().is_textual_literal() {
            let target = Self::exact_unquote_text(token.con());
            let _ = tokens.bump();
            return Ok(InquiryTarget::Quoted(target));
        }

        let first = Self::expect_named_label(&token, "Expected inquiry target name")?;
        let _ = tokens.bump();

        let mut segments = vec![first];
        for _ in 0..64 {
            self.skip_ignorable(tokens)?;
            let separator = match tokens.curr(false) {
                Ok(token) => token,
                Err(_) => break,
            };

            let is_path = matches!(separator.key(), KEYWORD::Operator(OPERATOR::Path))
                || matches!(separator.key(), KEYWORD::Symbol(SYMBOL::Colon))
                    && matches!(
                        self.next_significant_key_from_window(tokens),
                        Some(KEYWORD::Symbol(SYMBOL::Colon))
                    );

            if !is_path {
                break;
            }

            if matches!(separator.key(), KEYWORD::Operator(OPERATOR::Path)) {
                let _ = tokens.bump();
            } else {
                self.consume_significant_token(tokens);
                self.consume_significant_token(tokens);
            }

            self.skip_ignorable(tokens)?;
            let segment = tokens.curr(false)?;
            let segment_name =
                Self::expect_named_label(&segment, "Expected name after '::' in inquiry target")?;
            segments.push(segment_name);
            let _ = tokens.bump();
        }

        Ok(match segments.as_slice() {
            [single] if single == "self" => InquiryTarget::SelfValue,
            [single] if single == "this" => InquiryTarget::ThisValue,
            [single] => InquiryTarget::Named(single.clone()),
            _ => InquiryTarget::Qualified(QualifiedPath::with_syntax_id(
                segments,
                self.record_syntax_origin(&token),
            )),
        })
    }

    fn parse_inquiry_body(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<AstNode>, ParseError> {
        let mut body = self.parse_statements(
            tokens,
            "Expected '}' to close inquiry body",
            BodyKind::Inquiry,
        )?;
        body.retain(|node| !matches!(node, AstNode::Comment { .. }));
        Ok(body)
    }
}
