use super::*;

impl AstParser {
    /// `log[opts] name(generics)?(params) = { clause; ... }`
    pub(super) fn parse_log_decl(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let log_token = tokens.curr(false)?;
        if !matches!(log_token.key(), KEYWORD::Keyword(BUILDIN::Log)) {
            return Err(ParseError::from_token(
                &log_token,
                "Expected 'log' declaration".to_string(),
            ));
        }
        if self.is_inside_routine() {
            return Err(ParseError::from_token(
                &log_token,
                "Logical declarations are only allowed at file scope".to_string(),
            ));
        }
        let decl_line = log_token.loc().row();

        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;
        let options = self.parse_routine_options_for(tokens, RoutineOptionSurface::Logical)?;
        self.skip_ignorable(tokens)?;
        self.guard_decl_boundary(
            &log_token,
            tokens,
            decl_line,
            "Incomplete logical declaration",
        )?;

        let name_token = tokens.curr(false)?;
        let name = Self::expect_named_label(&name_token, "Expected logical name after 'log'")?;
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;
        self.guard_decl_boundary(
            &log_token,
            tokens,
            decl_line,
            "Incomplete logical declaration",
        )?;

        let (generics, params) =
            self.parse_routine_generics_and_params(tokens, "Expected '(' after logical name")?;

        self.skip_ignorable(tokens)?;
        let assign = tokens.curr(false)?;
        if !matches!(assign.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
            return Err(ParseError::from_token(
                &assign,
                "Expected '=' before logical clauses".to_string(),
            ));
        }
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;
        let clauses = self.parse_log_clauses(tokens)?;

        Ok(AstNode::LogDecl {
            syntax_id: self.record_syntax_origin(&name_token),
            options,
            generics,
            name,
            params,
            clauses,
        })
    }

    /// `{ (label =>)? proposition; ... }`
    fn parse_log_clauses(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<LogClause>, ParseError> {
        let open = tokens.curr(false)?;
        if !matches!(open.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
            return Err(ParseError::from_token(
                &open,
                "Expected '{' to start logical clauses".to_string(),
            ));
        }
        let _ = tokens.bump();

        let mut clauses = Vec::new();
        for _ in 0..4096 {
            self.skip_ignorable(tokens)?;
            let token = tokens.curr(false)?;
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::CurlyC)) {
                let _ = tokens.bump();
                return Ok(clauses);
            }
            if token.key().is_eof() {
                return Err(ParseError::from_token(
                    &token,
                    "Expected '}' to close logical clauses".to_string(),
                ));
            }

            let labelled = token.key().is_ident()
                && matches!(
                    self.next_significant_key_from_window(tokens),
                    Some(KEYWORD::Operator(OPERATOR::Flow))
                );
            let syntax_id = self.record_syntax_origin(&token);
            let label = if labelled {
                let label = token.con().trim().to_string();
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                Some(label)
            } else {
                None
            };

            let body = self.parse_proposition(tokens)?;
            clauses.push(LogClause {
                label,
                syntax_id,
                body,
            });

            self.skip_ignorable(tokens)?;
            let sep = tokens.curr(false)?;
            if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::Semi)) {
                let _ = tokens.bump();
                continue;
            }
            if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::CurlyC)) {
                let _ = tokens.bump();
                return Ok(clauses);
            }
            return Err(ParseError::from_token(
                &sep,
                "Expected ';' or '}' after logical clause".to_string(),
            ));
        }

        Err(ParseError::from_token(
            &tokens.curr(false)?,
            "Logical clauses exceeded parser limit".to_string(),
        ))
    }

    /// The loosest expression level: `P <-> Q`, non-associative.
    pub(super) fn parse_proposition(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let left = self.parse_implication(tokens)?;
        if !self.next_is_operator(tokens, OPERATOR::Iff)? {
            return Ok(left);
        }
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;
        let right = self.parse_implication(tokens)?;
        if self.next_is_operator(tokens, OPERATOR::Iff)? {
            return Err(ParseError::from_token(
                &tokens.curr(false)?,
                "'<->' does not chain; parenthesize one side".to_string(),
            ));
        }
        Ok(AstNode::Connective {
            op: Connective::Iff,
            left: Box::new(left),
            right: Box::new(right),
        })
    }

    /// `P -> Q`, right-associative, above the expression ladder.
    fn parse_implication(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let mut operands = vec![self.parse_logical_expression(tokens)?];
        while self.next_is_operator(tokens, OPERATOR::Flow2)? {
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            operands.push(self.parse_logical_expression(tokens)?);
        }
        // Fold from the right: `p -> q -> r` is `p -> (q -> r)`.
        let mut conclusion = operands.pop().expect("one operand was parsed");
        while let Some(premise) = operands.pop() {
            conclusion = AstNode::Connective {
                op: Connective::Implies,
                left: Box::new(premise),
                right: Box::new(conclusion),
            };
        }
        Ok(conclusion)
    }

    fn next_is_operator(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
        operator: OPERATOR,
    ) -> Result<bool, ParseError> {
        self.skip_layout(tokens)?;
        Ok(matches!(
            tokens.curr(false).map(|token| token.key()),
            Ok(KEYWORD::Operator(found)) if found == operator
        ))
    }

    /// `all x, y: T, z: U, P` / `exi x: T, P`. The body extends as far right
    /// as a proposition does.
    pub(super) fn parse_quantified(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let keyword = tokens.curr(false)?;
        let quantifier = match keyword.key() {
            KEYWORD::Keyword(BUILDIN::All) => Quantifier::All,
            KEYWORD::Keyword(BUILDIN::Exi) => Quantifier::Exi,
            _ => {
                return Err(ParseError::from_token(
                    &keyword,
                    "Expected 'all' or 'exi'".to_string(),
                ))
            }
        };
        let syntax_id = self.record_syntax_origin(&keyword);
        let _ = tokens.bump();

        let mut binders = Vec::new();
        for _ in 0..64 {
            let mut names = Vec::new();
            for _ in 0..64 {
                self.skip_ignorable(tokens)?;
                let name_token = tokens.curr(false)?;
                if !name_token.key().is_ident() {
                    return Err(ParseError::from_token(
                        &name_token,
                        format!("Expected binder name after '{}'", quantifier.keyword()),
                    )
                    .about_keyword(quantifier.keyword()));
                }
                names.push((
                    name_token.con().trim().to_string(),
                    self.record_syntax_origin(&name_token),
                ));
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                let sep = tokens.curr(false)?;
                if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::Comma)) {
                    let _ = tokens.bump();
                    continue;
                }
                if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::Colon)) {
                    let _ = tokens.bump();
                    break;
                }
                return Err(ParseError::from_token(
                    &sep,
                    "Expected ',' or ':' after binder name".to_string(),
                ));
            }

            let binder_type = self.parse_type_reference_tokens(tokens)?;
            for (name, name_syntax_id) in names {
                binders.push(Parameter {
                    name,
                    param_type: binder_type.clone(),
                    is_borrowable: false,
                    is_mutable_borrow: false,
                    is_mutex: false,
                    is_variadic: false,
                    default: None,
                    syntax_id: name_syntax_id,
                });
            }

            self.skip_ignorable(tokens)?;
            let comma = tokens.curr(false)?;
            if !matches!(comma.key(), KEYWORD::Symbol(SYMBOL::Comma)) {
                return Err(ParseError::from_token(
                    &comma,
                    format!("Expected ',' before the body of '{}'", quantifier.keyword()),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            if !self.lookahead_starts_binder_group(tokens) {
                break;
            }
        }

        let body = self.parse_proposition(tokens)?;
        Ok(AstNode::Quantified {
            syntax_id,
            quantifier,
            binders,
            body: Box::new(body),
        })
    }

    /// Whether the tokens ahead read `name (, name)* :`, another binder group.
    fn lookahead_starts_binder_group(&self, tokens: &fol_lexer::lexer::stage3::Elements) -> bool {
        if !tokens.curr(false).is_ok_and(|token| token.key().is_ident()) {
            return false;
        }
        let mut expect_name = false;
        for candidate in tokens.next_slice() {
            let Ok(token) = candidate else {
                continue;
            };
            let key = token.key();
            if Self::key_is_soft_ignorable(&key) {
                continue;
            }
            if expect_name {
                if !key.is_ident() {
                    return false;
                }
                expect_name = false;
                continue;
            }
            match key {
                KEYWORD::Symbol(SYMBOL::Colon) => return true,
                KEYWORD::Symbol(SYMBOL::Comma) => expect_name = true,
                _ => return false,
            }
        }
        false
    }
}
