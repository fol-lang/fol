use super::*;

impl AstParser {
    pub(super) fn parse_rolling_expression(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
        expr: AstNode,
    ) -> Result<AstNode, ParseError> {
        let for_token = tokens.curr(false)?;
        if !matches!(for_token.key(), KEYWORD::Keyword(BUILDIN::For)) {
            return Err(ParseError::from_token(
                &for_token,
                "Expected 'for' in rolling expression".to_string(),
            ));
        }
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let bindings = self.parse_rolling_bindings(tokens)?;
        self.skip_ignorable(tokens)?;

        let condition = if let Ok(token) = tokens.curr(false) {
            if matches!(
                token.key(),
                KEYWORD::Keyword(BUILDIN::If) | KEYWORD::Keyword(BUILDIN::When)
            ) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                Some(Box::new(self.parse_logical_expression(tokens)?))
            } else {
                None
            }
        } else {
            None
        };

        self.skip_ignorable(tokens)?;
        let close = tokens.curr(false)?;
        if !matches!(close.key(), KEYWORD::Symbol(SYMBOL::CurlyC)) {
            return Err(ParseError::from_token(
                &close,
                "Expected '}' to close rolling expression".to_string(),
            ));
        }
        let _ = tokens.bump();

        Ok(AstNode::Rolling {
            expr: Box::new(expr),
            bindings,
            condition,
        })
    }

    pub(super) fn parse_rolling_bindings(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<RollingBinding>, ParseError> {
        if let Ok(token) = tokens.curr(false) {
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
                let _ = tokens.bump();
                let mut bindings = Vec::new();
                let mut seen_names = HashSet::new();

                for _ in 0..64 {
                    self.skip_ignorable(tokens)?;
                    let token = tokens.curr(false)?;
                    if matches!(token.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                        let _ = tokens.bump();
                        return Ok(bindings);
                    }

                    let binding_token = tokens.curr(false)?;
                    let binding = self.parse_rolling_binding(tokens)?;
                    if !seen_names.insert(canonical_identifier_key(&binding.name)) {
                        return Err(ParseError::from_token(
                            &binding_token,
                            format!("Duplicate rolling binding '{}'", binding.name),
                        ));
                    }
                    bindings.push(binding);
                    self.skip_ignorable(tokens)?;

                    let sep = tokens.curr(false)?;
                    if matches!(
                        sep.key(),
                        KEYWORD::Symbol(SYMBOL::Comma) | KEYWORD::Symbol(SYMBOL::Semi)
                    ) {
                        let _ = tokens.bump();
                        continue;
                    }
                    if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                        let _ = tokens.bump();
                        return Ok(bindings);
                    }

                    return Err(ParseError::from_token(
                        &sep,
                        "Expected ',', ';', or ')' in rolling bindings".to_string(),
                    ));
                }

                let error = if let Ok(token) = tokens.curr(false) {
                    ParseError::from_token(
                        &token,
                        "Rolling binding list exceeded parser limit".to_string(),
                    )
                } else {
                    ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "Rolling binding list exceeded parser limit".to_string(),
                        file: None,
                        line: 0,
                        column: 0,
                        length: 0,
                    }
                };
                return Err(error);
            }
        }

        let mut bindings = Vec::new();
        let mut seen_names = HashSet::new();
        let mut completed = false;
        for _ in 0..64 {
            let binding_token = tokens.curr(false)?;
            let binding = self.parse_rolling_binding(tokens)?;
            if !seen_names.insert(canonical_identifier_key(&binding.name)) {
                return Err(ParseError::from_token(
                    &binding_token,
                    format!("Duplicate rolling binding '{}'", binding.name),
                ));
            }
            bindings.push(binding);
            self.skip_ignorable(tokens)?;

            let Ok(sep) = tokens.curr(false) else {
                completed = true;
                break;
            };
            if matches!(
                sep.key(),
                KEYWORD::Symbol(SYMBOL::Comma) | KEYWORD::Symbol(SYMBOL::Semi)
            ) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                continue;
            }
            completed = true;
            break;
        }

        if !completed {
            let token = tokens.curr(false)?;
            return Err(ParseError::from_token(
                &token,
                "Rolling expression exceeded 64-binding parser limit".to_string(),
            ));
        }

        Ok(bindings)
    }

    pub(super) fn parse_rolling_binding(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<RollingBinding, ParseError> {
        if let Ok(token) = tokens.curr(false) {
            if matches!(token.key(), KEYWORD::Keyword(BUILDIN::Var)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
            }
        }

        let name_token = tokens.curr(false)?;
        let name = Self::expect_named_label(&name_token, "Expected rolling binding name")?;
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let type_hint = if let Ok(token) = tokens.curr(false) {
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::Colon)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                Some(self.parse_type_reference_tokens(tokens)?)
            } else {
                None
            }
        } else {
            None
        };

        self.skip_ignorable(tokens)?;
        let in_token = tokens.curr(false)?;
        if !matches!(in_token.key(), KEYWORD::Keyword(BUILDIN::In)) {
            return Err(ParseError::from_token(
                &in_token,
                "Expected 'in' in rolling binding".to_string(),
            ));
        }
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let iterable = self.parse_logical_expression(tokens)?;
        Ok(RollingBinding {
            name,
            type_hint,
            iterable,
        })
    }
}
