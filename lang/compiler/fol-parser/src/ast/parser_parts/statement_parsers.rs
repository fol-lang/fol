use super::*;
use crate::ast::SelectArm;

impl AstParser {
    pub(super) fn parse_select_stmt(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let select_token = tokens.curr(false)?;
        if !matches!(select_token.key(), KEYWORD::Keyword(BUILDIN::Select)) {
            return Err(ParseError::from_token(
                &select_token,
                "Expected 'select' statement".to_string(),
            ));
        }
        let syntax_id = self.record_syntax_origin(&select_token);

        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let open = tokens.curr(false)?;
        if !matches!(open.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
            return Err(ParseError::from_token(
                &open,
                "Expected '{' after 'select'".to_string(),
            ));
        }
        let _ = tokens.bump();
        let mut arms = Vec::new();
        let mut default = None;
        for _ in 0..128 {
            self.skip_ignorable(tokens)?;
            let token = tokens.curr(false)?;
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::CurlyC)) {
                let _ = tokens.bump();
                return Ok(AstNode::Select {
                    syntax_id,
                    arms,
                    default,
                });
            }
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::Star)) {
                if default.is_some() {
                    return Err(ParseError::from_token(
                        &token,
                        "select can declare only one default arm".to_string(),
                    ));
                }
                let _ = tokens.bump();
                default = Some(self.parse_branch_body(tokens)?);
                continue;
            }
            if !matches!(token.key(), KEYWORD::Keyword(BUILDIN::When)) {
                return Err(ParseError::from_token(
                    &token,
                    "Expected 'when channel as binding', '*', or '}' in select".to_string(),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let channel = self.parse_range_expression(tokens)?;
            self.skip_ignorable(tokens)?;
            let as_token = tokens.curr(false)?;
            if !matches!(as_token.key(), KEYWORD::Keyword(BUILDIN::As)) {
                return Err(ParseError::from_token(
                    &as_token,
                    "Expected 'as' after select channel".to_string(),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let binding_token = tokens.curr(false)?;
            let binding = Self::expect_named_label(
                &binding_token,
                "Expected message binding after 'as' in select arm",
            )?;
            let binding_syntax_id = self.record_syntax_origin(&binding_token);
            let _ = tokens.bump();
            let body = self.parse_branch_body(tokens)?;
            arms.push(SelectArm {
                channel,
                binding,
                binding_syntax_id,
                body,
            });
        }
        Err(ParseError::from_token(
            &open,
            "Select arm parsing exceeded safety bound".to_string(),
        ))
    }

    pub(super) fn parse_builtin_call_stmt(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let keyword_token = tokens.curr(false)?;
        let syntax_id = self.record_syntax_origin(&keyword_token);
        let name = match keyword_token.key() {
            KEYWORD::Keyword(BUILDIN::Panic) => "panic",
            KEYWORD::Keyword(BUILDIN::Report) => "report",
            KEYWORD::Keyword(BUILDIN::Check) => "check",
            KEYWORD::Keyword(BUILDIN::Assert) => "assert",
            _ => {
                return Err(ParseError::from_token(
                    &keyword_token,
                    "Expected builtin diagnostic statement".to_string(),
                ));
            }
        }
        .to_string();

        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let mut args = Vec::new();
        if let Ok(token) = tokens.curr(false) {
            if !token.key().is_terminal() {
                let expr = self.parse_logical_expression(tokens)?;
                args.push(expr);

                loop {
                    self.skip_ignorable(tokens)?;
                    let comma = match tokens.curr(false) {
                        Ok(token) => token,
                        Err(_) => break,
                    };

                    if !matches!(comma.key(), KEYWORD::Symbol(SYMBOL::Comma)) {
                        break;
                    }

                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;

                    let next = tokens.curr(false)?;
                    if next.key().is_terminal() {
                        return Err(ParseError::from_token(
                            &next,
                            "Expected expression after ',' in builtin diagnostic statement"
                                .to_string(),
                        ));
                    }

                    let expr = self.parse_logical_expression(tokens)?;
                    args.push(expr);
                }
            }
        }

        Ok(AstNode::FunctionCall {
            syntax_id,
            surface: crate::ast::CallSurface::KeywordIntrinsic,
            name,
            type_args: Vec::new(),
            args,
        })
    }

    pub(super) fn parse_when_stmt(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let when_token = tokens.curr(false)?;
        if !matches!(when_token.key(), KEYWORD::Keyword(BUILDIN::When)) {
            return Err(ParseError::from_token(
                &when_token,
                "Expected 'when' statement".to_string(),
            ));
        }

        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let open_expr = tokens.curr(false)?;
        if !matches!(open_expr.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
            return Err(ParseError::from_token(
                &open_expr,
                "Expected '(' after 'when'".to_string(),
            ));
        }
        let _ = tokens.bump();

        let expr = self.parse_logical_expression(tokens)?;
        self.skip_ignorable(tokens)?;

        let close_expr = tokens.curr(false)?;
        if !matches!(close_expr.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
            return Err(ParseError::from_token(
                &close_expr,
                "Expected ')' after when expression".to_string(),
            ));
        }
        let _ = tokens.bump();

        self.skip_ignorable(tokens)?;
        let open_cases = tokens.curr(false)?;
        if !matches!(open_cases.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
            return Err(ParseError::from_token(
                &open_cases,
                "Expected '{' to start when cases".to_string(),
            ));
        }
        let _ = tokens.bump();

        let mut cases = Vec::new();
        let mut default = None;
        let mut closed = false;
        let mut seen_values = HashMap::new();

        for _ in 0..1024 {
            self.skip_ignorable(tokens)?;
            let token = tokens.curr(false)?;

            if token.key().is_eof() {
                return Err(ParseError::from_token(
                    &token,
                    "Expected '}' to close when statement".to_string(),
                ));
            }

            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::CurlyC)) {
                let _ = tokens.bump();
                closed = true;
                break;
            }

            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::Semi)) {
                let _ = tokens.bump();
                continue;
            }

            if matches!(token.key(), KEYWORD::Keyword(BUILDIN::Case)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                let open_cond = tokens.curr(false)?;
                if !matches!(open_cond.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
                    return Err(ParseError::from_token(
                        &open_cond,
                        "Expected '(' after case".to_string(),
                    ));
                }
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                let value_token = tokens.curr(false)?;

                let condition = self.parse_logical_expression(tokens)?;
                self.note_case(tokens, &mut seen_values, &condition, &value_token);
                self.skip_ignorable(tokens)?;
                let close_cond = tokens.curr(false)?;
                if !matches!(close_cond.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                    return Err(ParseError::from_token(
                        &close_cond,
                        "Expected ')' after case condition".to_string(),
                    ));
                }
                let _ = tokens.bump();

                self.skip_ignorable(tokens)?;
                let body = self.parse_branch_body(tokens)?;
                cases.push(WhenCase::Case { condition, body });
                continue;
            }

            if matches!(token.key(), KEYWORD::Keyword(BUILDIN::Of)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                let open_type = tokens.curr(false)?;
                if !matches!(open_type.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
                    return Err(ParseError::from_token(
                        &open_type,
                        "Expected '(' after of".to_string(),
                    ));
                }
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                let type_match = self.parse_type_reference_tokens(tokens)?;
                self.skip_ignorable(tokens)?;

                let close_type = tokens.curr(false)?;
                if !matches!(close_type.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                    return Err(ParseError::from_token(
                        &close_type,
                        "Expected ')' after of type".to_string(),
                    ));
                }
                let _ = tokens.bump();

                self.skip_ignorable(tokens)?;
                let body = self.parse_branch_body(tokens)?;
                cases.push(WhenCase::Of { type_match, body });
                continue;
            }

            if matches!(token.key(), KEYWORD::Keyword(BUILDIN::Is)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                let open_value = tokens.curr(false)?;
                if !matches!(open_value.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
                    return Err(ParseError::from_token(
                        &open_value,
                        "Expected '(' after is".to_string(),
                    ));
                }
                let _ = tokens.bump();

                self.skip_ignorable(tokens)?;
                let value_token = tokens.curr(false)?;
                let value = self.parse_logical_expression(tokens)?;
                self.note_case(tokens, &mut seen_values, &value, &value_token);
                self.skip_ignorable(tokens)?;
                let close_value = tokens.curr(false)?;
                if !matches!(close_value.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                    return Err(ParseError::from_token(
                        &close_value,
                        "Expected ')' after is value".to_string(),
                    ));
                }
                let _ = tokens.bump();

                self.skip_ignorable(tokens)?;
                let body = self.parse_branch_body(tokens)?;
                cases.push(WhenCase::Is { value, body });
                continue;
            }

            if matches!(token.key(), KEYWORD::Keyword(BUILDIN::In)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                let open_range = tokens.curr(false)?;
                if !matches!(open_range.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
                    return Err(ParseError::from_token(
                        &open_range,
                        "Expected '(' after in".to_string(),
                    ));
                }
                let _ = tokens.bump();

                let range = self.parse_logical_expression(tokens)?;
                self.skip_ignorable(tokens)?;
                let close_range = tokens.curr(false)?;
                if !matches!(close_range.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                    return Err(ParseError::from_token(
                        &close_range,
                        "Expected ')' after in range".to_string(),
                    ));
                }
                let _ = tokens.bump();

                self.skip_ignorable(tokens)?;
                let body = self.parse_branch_body(tokens)?;
                cases.push(WhenCase::In { range, body });
                continue;
            }

            if matches!(token.key(), KEYWORD::Keyword(BUILDIN::Has)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                let open_member = tokens.curr(false)?;
                if !matches!(open_member.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
                    return Err(ParseError::from_token(
                        &open_member,
                        "Expected '(' after has".to_string(),
                    ));
                }
                let _ = tokens.bump();

                let member = self.parse_logical_expression(tokens)?;
                self.skip_ignorable(tokens)?;
                let close_member = tokens.curr(false)?;
                if !matches!(close_member.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                    return Err(ParseError::from_token(
                        &close_member,
                        "Expected ')' after has member".to_string(),
                    ));
                }
                let _ = tokens.bump();

                self.skip_ignorable(tokens)?;
                let body = self.parse_branch_body(tokens)?;
                cases.push(WhenCase::Has { member, body });
                continue;
            }

            if matches!(token.key(), KEYWORD::Keyword(BUILDIN::On)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                let open_channel = tokens.curr(false)?;
                if !matches!(open_channel.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
                    return Err(ParseError::from_token(
                        &open_channel,
                        "Expected '(' after on".to_string(),
                    ));
                }
                let _ = tokens.bump();

                let channel = self.parse_logical_expression(tokens)?;
                self.skip_ignorable(tokens)?;
                let close_channel = tokens.curr(false)?;
                if !matches!(close_channel.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                    return Err(ParseError::from_token(
                        &close_channel,
                        "Expected ')' after on channel".to_string(),
                    ));
                }
                let _ = tokens.bump();

                self.skip_ignorable(tokens)?;
                let body = self.parse_branch_body(tokens)?;
                cases.push(WhenCase::On { channel, body });
                continue;
            }

            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
                if default.is_some() {
                    return Err(ParseError::from_token(
                        &token,
                        "Duplicate default arm in when statement".to_string(),
                    ));
                }
                let body = self.parse_branch_body(tokens)?;
                default = Some(body);
                continue;
            }

            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::Star)) {
                if default.is_some() {
                    return Err(ParseError::from_token(
                        &token,
                        "Duplicate default arm in when statement".to_string(),
                    ));
                }
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                let next = tokens.curr(false)?;
                if !matches!(
                    next.key(),
                    KEYWORD::Symbol(SYMBOL::CurlyO) | KEYWORD::Operator(OPERATOR::Flow)
                ) {
                    return Err(ParseError::from_token(
                        &next,
                        "Expected '{' after when default '*'".to_string(),
                    ));
                }
                let body = self.parse_branch_body(tokens)?;
                default = Some(body);
                continue;
            }

            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::Dollar)) {
                if default.is_some() {
                    return Err(ParseError::from_token(
                        &token,
                        "Duplicate default arm in when statement".to_string(),
                    ));
                }
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                let body = self.parse_branch_body(tokens)?;
                default = Some(body);
                continue;
            }

            return Err(ParseError::from_token(
                &token,
                format!("Unexpected token '{}' in when statement", token.con()),
            ));
        }

        if !closed {
            let token = tokens.curr(false)?;
            return Err(ParseError::from_token(
                &token,
                "When statement exceeded 1024-case parser limit".to_string(),
            ));
        }

        Ok(AstNode::When {
            expr: Box::new(expr),
            cases,
            default,
        })
    }

    pub(super) fn parse_if_stmt(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let if_token = tokens.curr(false)?;
        if !matches!(if_token.key(), KEYWORD::Keyword(BUILDIN::If)) {
            return Err(ParseError::from_token(
                &if_token,
                "Expected 'if' statement".to_string(),
            ));
        }

        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let open_cond = tokens.curr(false)?;
        if !matches!(open_cond.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
            return Err(ParseError::from_token(
                &open_cond,
                "Expected '(' after 'if'".to_string(),
            ));
        }
        let _ = tokens.bump();

        let condition = self.parse_logical_expression(tokens)?;
        self.skip_ignorable(tokens)?;

        let close_cond = tokens.curr(false)?;
        if !matches!(close_cond.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
            return Err(ParseError::from_token(
                &close_cond,
                "Expected ')' after if condition".to_string(),
            ));
        }
        let _ = tokens.bump();

        self.skip_ignorable(tokens)?;
        let then_body = self.parse_branch_body(tokens)?;

        self.skip_ignorable(tokens)?;
        let else_body = if let Ok(token) = tokens.curr(false) {
            if matches!(token.key(), KEYWORD::Keyword(BUILDIN::Else)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                let else_target = tokens.curr(false)?;
                if matches!(else_target.key(), KEYWORD::Keyword(BUILDIN::If)) {
                    let _branch = self.enter_else_if(tokens)?;
                    Some(vec![self.parse_if_stmt(tokens)?])
                } else if matches!(
                    else_target.key(),
                    KEYWORD::Symbol(SYMBOL::CurlyO) | KEYWORD::Operator(OPERATOR::Flow)
                ) {
                    Some(self.parse_branch_body(tokens)?)
                } else {
                    return Err(ParseError::from_token(
                        &else_target,
                        "Expected 'if', '{', or '=>' after else".to_string(),
                    ));
                }
            } else {
                // Without the `else` keyword nothing is absorbed: a following
                // `if`, block, or `=>` body is an independent statement, never
                // a silent else-branch.
                None
            }
        } else {
            None
        };

        // `if (cond) A else B` desugars to `when (cond) { case (true) A * B }`.
        // The case value must be the literal `true`: a when-case matches on
        // subject == value, so repeating the condition would compare it to
        // itself and always take the then-branch. A missing else desugars to
        // an empty default branch so statement-position `if` needs no `else`.
        Ok(AstNode::When {
            expr: Box::new(condition),
            cases: vec![WhenCase::Case {
                condition: AstNode::Literal(Literal::Boolean(true)),
                body: then_body,
            }],
            default: Some(else_body.unwrap_or_default()),
        })
    }

    pub(super) fn parse_branch_body(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<AstNode>, ParseError> {
        self.skip_ignorable(tokens)?;
        let token = tokens.curr(false)?;
        if matches!(token.key(), KEYWORD::Operator(OPERATOR::Flow)) {
            return self.parse_flow_body_nodes(tokens);
        }

        if !matches!(token.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
            return Err(ParseError::from_token(
                &token,
                "Expected '{' or '=>' to start branch body".to_string(),
            ));
        }
        let _ = tokens.bump();
        self.parse_block_body(tokens, "Expected '}' to close case/default body")
    }

    pub(super) fn parse_loop_stmt(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let loop_token = tokens.curr(false)?;
        let keyword_name = match loop_token.key() {
            KEYWORD::Keyword(BUILDIN::While) => "while",
            KEYWORD::Keyword(BUILDIN::Loop) => "loop",
            KEYWORD::Keyword(BUILDIN::For) => "for",
            KEYWORD::Keyword(BUILDIN::Each) => "each",
            _ => "",
        };
        if keyword_name.is_empty() {
            return Err(ParseError::from_token(
                &loop_token,
                "Expected loop-like statement".to_string(),
            ));
        }

        let syntax_id = self.record_syntax_origin(&loop_token);
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let (decreases, invariants) = if matches!(loop_token.key(), KEYWORD::Keyword(BUILDIN::Loop))
            && matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::SquarO))
        {
            self.parse_loop_options(tokens)?
        } else {
            (None, Vec::new())
        };
        self.skip_ignorable(tokens)?;

        let open_cond = tokens.curr(false)?;
        if !matches!(open_cond.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
            return Err(ParseError::from_token(
                &open_cond,
                format!("Expected '(' after '{}'", keyword_name),
            ));
        }
        let _ = tokens.bump();

        let condition = self.parse_loop_condition(tokens)?;
        self.skip_ignorable(tokens)?;

        let close_cond = tokens.curr(false)?;
        if !matches!(close_cond.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
            return Err(ParseError::from_token(
                &close_cond,
                format!("Expected ')' after {} condition", keyword_name),
            ));
        }
        let _ = tokens.bump();

        self.skip_ignorable(tokens)?;
        let _loop_context = self.enter_loop_context(tokens)?;
        let body = if matches!(
            loop_token.key(),
            KEYWORD::Keyword(BUILDIN::While | BUILDIN::Loop | BUILDIN::For | BUILDIN::Each)
        ) {
            self.parse_branch_body(tokens)?
        } else {
            let open_body = tokens.curr(false)?;
            if !matches!(open_body.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
                return Err(ParseError::from_token(
                    &open_body,
                    format!("Expected '{{' to start {} body", keyword_name),
                ));
            }
            let _ = tokens.bump();
            self.parse_block_body(tokens, "Expected '}' to close loop body")?
        };

        Ok(AstNode::Loop {
            syntax_id,
            condition: Box::new(condition),
            body,
            decreases,
            invariants,
        })
    }

    /// `[dec = measure, inv = prop, ...]` after `loop`.
    fn parse_loop_options(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<(Option<Box<AstNode>>, Vec<AstNode>), ParseError> {
        let _ = tokens.bump();
        let mut decreases = None;
        let mut invariants = Vec::new();
        for _ in 0..16 {
            self.skip_ignorable(tokens)?;
            let option = tokens.curr(false)?;
            if matches!(option.key(), KEYWORD::Symbol(SYMBOL::SquarC)) {
                let _ = tokens.bump();
                return Ok((decreases, invariants));
            }
            let name = option.con().trim().to_string();
            if name != "dec" && name != "inv" {
                return Err(ParseError::from_token(
                    &option,
                    "Unknown loop option".to_string(),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let equal = tokens.curr(false)?;
            if !matches!(equal.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
                return Err(ParseError::from_token(
                    &equal,
                    format!("Expected '=' after loop option '{name}'"),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let expr = if name == "inv" {
                self.parse_proposition(tokens)?
            } else {
                self.parse_logical_expression(tokens)?
            };
            if name == "dec" {
                decreases = Some(Box::new(expr));
            } else {
                invariants.push(expr);
            }
            self.skip_ignorable(tokens)?;
            let sep = tokens.curr(false)?;
            if matches!(
                sep.key(),
                KEYWORD::Symbol(SYMBOL::Comma) | KEYWORD::Symbol(SYMBOL::Semi)
            ) {
                let _ = tokens.bump();
                continue;
            }
            if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::SquarC)) {
                let _ = tokens.bump();
                return Ok((decreases, invariants));
            }
            return Err(ParseError::from_token(
                &sep,
                "Expected ',', ';', or ']' after loop option".to_string(),
            ));
        }
        let close = tokens.curr(false)?;
        Err(ParseError::from_token(
            &close,
            "Expected ']' after loop options".to_string(),
        ))
    }

    pub(super) fn parse_loop_condition(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<LoopCondition, ParseError> {
        self.skip_ignorable(tokens)?;

        let current = tokens.curr(false)?;
        if matches!(current.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
            return Ok(LoopCondition::Condition(Box::new(AstNode::Literal(
                Literal::Boolean(true),
            ))));
        }
        let mut type_hint = None;
        let mut current_var_token = current.clone();

        if matches!(current.key(), KEYWORD::Keyword(BUILDIN::Var)) {
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;

            current_var_token = tokens.curr(false)?;
            let declared_var = if matches!(current_var_token.key(), KEYWORD::Symbol(SYMBOL::Under))
            {
                "_".to_string()
            } else {
                Self::expect_named_label(
                    &current_var_token,
                    "Expected iteration binder name after 'var'",
                )?
            };
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;

            let colon = tokens.curr(false)?;
            if !matches!(colon.key(), KEYWORD::Symbol(SYMBOL::Colon)) {
                return Err(ParseError::from_token(
                    &colon,
                    "Expected ':' after typed iteration binder name".to_string(),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;

            type_hint = Some(self.parse_type_reference_tokens(tokens)?);
            self.skip_ignorable(tokens)?;

            let semi = tokens.curr(false)?;
            if !matches!(semi.key(), KEYWORD::Symbol(SYMBOL::Semi)) {
                return Err(ParseError::from_token(
                    &semi,
                    "Expected ';' after typed iteration binder declaration".to_string(),
                )
                .with_help(
                    "repeat with 'for (item in items) { ... }' or 'loop (condition) { ... }'",
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;

            current_var_token = tokens.curr(false)?;
            let iteration_var = if matches!(current_var_token.key(), KEYWORD::Symbol(SYMBOL::Under))
            {
                "_".to_string()
            } else {
                Self::expect_named_label(
                    &current_var_token,
                    "Expected typed iteration binder usage before 'in'",
                )?
            };

            if iteration_var != declared_var {
                return Err(ParseError::from_token(
                    &current_var_token,
                    format!(
                        "Typed iteration binder '{}' must match the iteration variable before 'in'",
                        declared_var
                    ),
                ));
            }
        }

        if (Self::token_to_named_label(&current_var_token).is_some()
            || current_var_token.key().is_illegal()
            || matches!(current_var_token.key(), KEYWORD::Symbol(SYMBOL::Under)))
            && matches!(
                self.next_significant_key_from_window(tokens),
                Some(KEYWORD::Keyword(BUILDIN::In))
            )
        {
            let var = if matches!(current_var_token.key(), KEYWORD::Symbol(SYMBOL::Under)) {
                "_".to_string()
            } else {
                Self::expect_named_label(
                    &current_var_token,
                    "Expected iteration binder before 'in'",
                )?
            };
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;

            let in_token = tokens.curr(false)?;
            if !matches!(in_token.key(), KEYWORD::Keyword(BUILDIN::In)) {
                return Err(ParseError::from_token(
                    &in_token,
                    "Expected 'in' in loop iteration condition".to_string(),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;

            let iterable = self.parse_logical_expression(tokens)?;
            self.skip_ignorable(tokens)?;

            let condition = if let Ok(token) = tokens.curr(false) {
                if matches!(token.key(), KEYWORD::Keyword(BUILDIN::When)) {
                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;
                    Some(Box::new(self.parse_logical_expression(tokens)?))
                } else {
                    None
                }
            } else {
                None
            };

            return Ok(LoopCondition::Iteration {
                var,
                type_hint,
                iterable: Box::new(iterable),
                condition,
            });
        }

        let condition_expr = self.parse_logical_expression(tokens)?;
        Ok(LoopCondition::Condition(Box::new(condition_expr)))
    }

    pub(super) fn parse_assignment_stmt(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let target = self.parse_assignment_target(tokens)?;
        self.skip_ignorable(tokens)?;

        let assign_token = tokens.curr(false)?;
        let mut compound_op = self.compound_assignment_op(&assign_token.key());
        let mut is_simple_assign = matches!(assign_token.key(), KEYWORD::Symbol(SYMBOL::Equal));

        if let Some(symbol_op) = self.compound_assignment_symbol_op(&assign_token.key()) {
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let eq_token = tokens.curr(false)?;
            if matches!(eq_token.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
                compound_op = Some(symbol_op);
                is_simple_assign = false;
            } else {
                return Err(ParseError::from_token(
                    &eq_token,
                    "Expected '=' after operator in compound assignment".to_string(),
                ));
            }
        }

        if !is_simple_assign && compound_op.is_none() {
            return Err(ParseError::from_token(
                &assign_token,
                "Expected assignment operator in assignment statement".to_string(),
            ));
        }

        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;
        let parsed_value = self.parse_logical_expression(tokens)?;
        let value = if let Some(op) = compound_op {
            AstNode::BinaryOp {
                op,
                left: Box::new(target.clone()),
                right: Box::new(parsed_value),
            }
        } else {
            parsed_value
        };

        Ok(AstNode::Assignment {
            target: Box::new(target),
            value: Box::new(value),
        })
    }

    pub(super) fn parse_assignment_target(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let star = tokens
            .curr(false)
            .ok()
            .is_some_and(|token| matches!(token.key(), KEYWORD::Symbol(SYMBOL::Star)));
        let bracket = self.peek_is_deref_bracket(tokens);
        let dereference = star || bracket;
        if star {
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
        } else if bracket {
            // Consume the `[drf]` deref bracket op (`[`, `drf`, `]`).
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
        }
        let path = self.parse_qualified_path(
            tokens,
            "Expected assignment target",
            "Expected name after '::' in assignment target",
        )?;
        let mut target = if path.is_qualified() {
            AstNode::QualifiedIdentifier { path }
        } else {
            AstNode::Identifier {
                syntax_id: path.syntax_id(),
                name: path.joined(),
            }
        };

        let mut completed = false;
        for _ in 0..128 {
            self.skip_ignorable(tokens)?;
            let token = match tokens.curr(false) {
                Ok(token) => token,
                Err(_) => {
                    completed = true;
                    break;
                }
            };

            match token.key() {
                KEYWORD::Symbol(SYMBOL::RoundO) => {
                    return Err(ParseError::from_token(
                        &token,
                        "Function call cannot be used as an assignment target".to_string(),
                    ));
                }
                KEYWORD::Symbol(SYMBOL::Dot) => {
                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;

                    let field_token = tokens.curr(false)?;
                    let field = Self::expect_named_label(
                        &field_token,
                        "Expected field name after '.' in assignment target",
                    )
                    .map_err(ParseError::unfinished_member)?;
                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;

                    if matches!(
                        tokens.curr(false).map(|token| token.key()),
                        Ok(KEYWORD::Symbol(SYMBOL::RoundO))
                    ) {
                        return Err(ParseError::from_token(
                            &field_token,
                            "Method call cannot be used as an assignment target".to_string(),
                        ));
                    }

                    target = AstNode::FieldAccess {
                        object: Box::new(target),
                        field,
                    };
                }
                KEYWORD::Symbol(SYMBOL::SquarO) => {
                    target = self.parse_index_or_slice_assignment_target(tokens, target)?;
                }
                _ => {
                    completed = true;
                    break;
                }
            }
        }

        if !completed {
            let token = tokens.curr(false)?;
            return Err(ParseError::from_token(
                &token,
                "Assignment target chain exceeded 128-segment parser limit".to_string(),
            ));
        }

        Ok(if dereference {
            AstNode::UnaryOp {
                op: UnaryOperator::Deref,
                operand: Box::new(target),
            }
        } else {
            target
        })
    }

    pub(super) fn parse_call_stmt(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let call = if self.lookahead_is_method_call(tokens) {
            self.parse_method_call_expr(tokens)?
        } else {
            self.parse_call_expr(tokens)?
        };

        // A call in statement position keeps its postfix chain: `a.b(x).c(y);`
        // and `f().g();` are single statements, matching expression position.
        self.parse_postfix_expression(tokens, call)
    }

    pub(super) fn parse_invoke_stmt(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let start_token = tokens.curr(false)?;
        let expr = self.parse_logical_expression(tokens)?;
        if !matches!(
            expr,
            AstNode::FunctionCall { .. }
                | AstNode::QualifiedFunctionCall { .. }
                | AstNode::MethodCall { .. }
                | AstNode::Invoke { .. }
        ) {
            return Err(ParseError::from_token(
                &start_token,
                "Expected invocable statement expression".to_string(),
            ));
        }

        Ok(expr)
    }

    pub(super) fn parse_call_expr(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let path = self.parse_qualified_path(
            tokens,
            "Expected identifier for function call",
            "Expected name after '::' in function call",
        )?;
        let args =
            self.parse_open_paren_and_call_args(tokens, "Expected '(' after function name")?;

        Ok(if path.is_qualified() {
            AstNode::QualifiedFunctionCall {
                path,
                type_args: Vec::new(),
                args,
            }
        } else {
            AstNode::FunctionCall {
                syntax_id: path.syntax_id(),
                surface: crate::ast::CallSurface::Plain,
                name: path.joined(),
                type_args: Vec::new(),
                args,
            }
        })
    }

    pub(super) fn parse_method_call_expr(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let path = self.parse_qualified_path(
            tokens,
            "Expected object identifier for method call",
            "Expected name after '::' in method call",
        )?;
        let object = if path.is_qualified() {
            AstNode::QualifiedIdentifier { path }
        } else {
            AstNode::Identifier {
                syntax_id: path.syntax_id(),
                name: path.joined(),
            }
        };
        self.skip_ignorable(tokens)?;

        let dot = tokens.curr(false)?;
        if !matches!(dot.key(), KEYWORD::Symbol(SYMBOL::Dot)) {
            return Err(ParseError::from_token(
                &dot,
                "Expected '.' after object identifier".to_string(),
            ));
        }
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let method_token = tokens.curr(false)?;
        let method = Self::expect_named_label(&method_token, "Expected method name after '.'")
            .map_err(ParseError::unfinished_member)?;
        let _ = tokens.bump();
        let args = self.parse_open_paren_and_call_args(tokens, "Expected '(' after method name")?;

        Ok(AstNode::MethodCall {
            syntax_id: self.record_syntax_origin(&method_token),
            object: Box::new(object),
            method,
            args,
        })
    }

    pub(super) fn parse_open_paren_and_call_args(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
        expected_open_error: &str,
    ) -> Result<Vec<AstNode>, ParseError> {
        self.skip_ignorable(tokens)?;

        let open = tokens.curr(false)?;
        if !matches!(open.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
            return Err(ParseError::from_token(
                &open,
                expected_open_error.to_string(),
            ));
        }

        let _ = tokens.bump();
        self.parse_call_args(tokens)
    }
}
