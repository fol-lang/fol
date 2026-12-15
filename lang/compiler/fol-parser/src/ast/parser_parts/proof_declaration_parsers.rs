use super::*;

impl AstParser {
    /// `thm[opts] (T)?name(generics)?(params)?: proposition (= prf { ... })?`
    pub(super) fn parse_thm_decl(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        self.parse_thm_like(tokens, false)
    }

    /// A law inside a `std` body: `thm[lim = N]? name(params)?: proposition
    /// (= prf { ... })?`, where the proof is the default for conformers.
    pub(super) fn parse_standard_law(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        self.parse_thm_like(tokens, true)
    }

    fn parse_thm_like(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
        law: bool,
    ) -> Result<AstNode, ParseError> {
        let thm_token = tokens.curr(false)?;
        if !matches!(thm_token.key(), KEYWORD::Keyword(BUILDIN::Thm)) {
            return Err(ParseError::from_token(
                &thm_token,
                "Expected 'thm' declaration".to_string(),
            ));
        }
        let decl_line = thm_token.loc().row();
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;
        let options_token = tokens.curr(false)?;
        let options = self.parse_thm_options(tokens)?;
        if law && options.iter().any(|o| !matches!(o, ThmOption::Limit(_))) {
            return Err(ParseError::from_token(
                &options_token,
                "A law takes only the 'lim' option; each conforming type proves it".to_string(),
            ));
        }
        self.skip_ignorable(tokens)?;
        self.guard_decl_boundary(
            &thm_token,
            tokens,
            decl_line,
            "Incomplete theorem declaration",
        )?;

        let receiver_anchor = tokens.curr(false)?;
        let (receiver_type, mut name, mut name_token) = self
            .parse_routine_name_with_optional_receiver(
                tokens,
                "Expected theorem name after 'thm'",
            )?;
        if law && receiver_type.is_some() {
            return Err(ParseError::from_token(
                &receiver_anchor,
                "A law cannot declare a receiver; it is stated for the conforming type".to_string(),
            ));
        }
        self.skip_ignorable(tokens)?;
        let mut standard = None;
        if receiver_type.is_some()
            && matches!(tokens.curr(false)?.key(), KEYWORD::Operator(OPERATOR::Path))
        {
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let law_token = tokens.curr(false)?;
            let law_name =
                Self::expect_named_label(&law_token, "Expected the law's name after 'thm (T)S::'")?;
            let _ = tokens.bump();
            standard = Some(std::mem::replace(&mut name, law_name));
            name_token = law_token;
            self.skip_ignorable(tokens)?;
        }

        let (generics, params) =
            if matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
                self.parse_routine_generics_and_params(tokens, "Expected '(' after theorem name")?
            } else {
                (Vec::new(), Vec::new())
            };

        self.skip_ignorable(tokens)?;
        let colon = tokens.curr(false)?;
        if !matches!(colon.key(), KEYWORD::Symbol(SYMBOL::Colon)) {
            return Err(ParseError::from_token(
                &colon,
                "Expected ':' before theorem statement".to_string(),
            ));
        }
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;
        let statement = self.parse_proposition(tokens)?;

        self.skip_ignorable(tokens)?;
        let axiom = options.contains(&ThmOption::Axiom);
        let next = tokens.curr(false)?;
        let proof = if matches!(next.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
            if axiom {
                return Err(ParseError::from_token(
                    &next,
                    "A 'thm[axm]' declaration has no proof".to_string(),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            Some(self.parse_proof_block(tokens)?)
        } else if axiom || law {
            None
        } else {
            return Err(ParseError::from_token(
                &next,
                "Expected '= prf { ... }' after theorem statement".to_string(),
            ));
        };

        Ok(AstNode::ThmDecl {
            syntax_id: self.record_syntax_origin(&name_token),
            options,
            receiver_type,
            standard,
            generics,
            name,
            params,
            statement: Box::new(statement),
            proof,
        })
    }

    fn parse_thm_options(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<ThmOption>, ParseError> {
        let open = tokens.curr(false)?;
        if !matches!(open.key(), KEYWORD::Symbol(SYMBOL::SquarO)) {
            return Ok(Vec::new());
        }
        let _ = tokens.bump();

        let mut options = Vec::new();
        for _ in 0..16 {
            self.skip_ignorable(tokens)?;
            let token = tokens.curr(false)?;
            Self::reject_illegal_token(&token)?;
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::SquarC)) {
                let _ = tokens.bump();
                return Ok(options);
            }
            let option = match token.con().trim() {
                "+" | "exp" => ThmOption::Export,
                "-" | "hid" => ThmOption::Hidden,
                "axm" => ThmOption::Axiom,
                "smp" => ThmOption::Simp,
                "lim" => {
                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;
                    let equal = tokens.curr(false)?;
                    if !matches!(equal.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
                        return Err(ParseError::from_token(
                            &equal,
                            "Expected '=' after theorem option 'lim'".to_string(),
                        ));
                    }
                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;
                    let value = tokens.curr(false)?;
                    let limit =
                        value
                            .con()
                            .trim()
                            .replace('_', "")
                            .parse::<u64>()
                            .map_err(|_| {
                                ParseError::from_token(
                                    &value,
                                    "Expected an integer fuel limit after 'lim ='".to_string(),
                                )
                            })?;
                    ThmOption::Limit(limit)
                }
                _ => {
                    return Err(ParseError::from_token(
                        &token,
                        "Unknown theorem option".to_string(),
                    ))
                }
            };
            if options.contains(&option) {
                return Err(ParseError::from_token(
                    &token,
                    "Duplicate theorem option".to_string(),
                ));
            }
            options.push(option);
            let _ = tokens.bump();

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
                return Ok(options);
            }
            return Err(ParseError::from_token(
                &sep,
                "Expected ',', ';', or ']' in theorem options".to_string(),
            ));
        }

        Err(ParseError::from_token(
            &tokens.curr(false)?,
            "Theorem options exceeded parser limit".to_string(),
        ))
    }

    /// `prf { tactic* }`
    fn parse_proof_block(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<ProofBlock, ParseError> {
        let prf = tokens.curr(false)?;
        if !matches!(prf.key(), KEYWORD::Keyword(BUILDIN::Prf)) {
            return Err(ParseError::from_token(
                &prf,
                "Expected 'prf' to start a proof".to_string(),
            ));
        }
        let syntax_id = self.record_syntax_origin(&prf);
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;
        let open = tokens.curr(false)?;
        if !matches!(open.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
            return Err(ParseError::from_token(
                &open,
                "Expected '{' after 'prf'".to_string(),
            ));
        }
        let _ = tokens.bump();
        let tactics = self.parse_tactics_until_close(tokens, "Expected '}' to close proof")?;
        Ok(ProofBlock { syntax_id, tactics })
    }

    /// Tactics up to and including the closing `}`.
    fn parse_tactics_until_close(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
        missing_close: &str,
    ) -> Result<Vec<Tactic>, ParseError> {
        let _nesting = self.enter_nesting(tokens)?;
        let mut tactics = Vec::new();
        for _ in 0..4096 {
            self.skip_ignorable(tokens)?;
            let token = tokens.curr(false)?;
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::CurlyC)) {
                let _ = tokens.bump();
                return Ok(tactics);
            }
            if token.key().is_eof() {
                return Err(ParseError::from_token(&token, missing_close.to_string()));
            }
            tactics.push(self.parse_tactic(tokens)?);
        }
        Err(ParseError::from_token(
            &tokens.curr(false)?,
            "Proof exceeded parser limit".to_string(),
        ))
    }

    /// `name options? (arg ("," arg)*)? arms? ";"`
    fn parse_tactic(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Tactic, ParseError> {
        let name_token = tokens.curr(false)?;
        if !name_token.key().is_ident() {
            return Err(ParseError::from_token(
                &name_token,
                "Expected a tactic name".to_string(),
            ));
        }
        let syntax_id = self.record_syntax_origin(&name_token);
        let name = name_token.con().trim().to_string();
        let _ = tokens.bump();
        self.skip_layout(tokens)?;

        let options = if matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::SquarO)) {
            self.parse_tactic_options(tokens)?
        } else {
            Vec::new()
        };

        self.skip_ignorable(tokens)?;
        let mut args = Vec::new();
        if !matches!(
            tokens.curr(false)?.key(),
            KEYWORD::Symbol(SYMBOL::Semi) | KEYWORD::Symbol(SYMBOL::CurlyO)
        ) {
            for _ in 0..256 {
                args.push(self.parse_tactic_arg(tokens)?);
                self.skip_ignorable(tokens)?;
                if !matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::Comma)) {
                    break;
                }
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
            }
        }

        self.skip_ignorable(tokens)?;
        let arms = if matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
            self.parse_tactic_arms(tokens)?
        } else {
            Vec::new()
        };

        self.skip_ignorable(tokens)?;
        let end = tokens.curr(false)?;
        if !matches!(end.key(), KEYWORD::Symbol(SYMBOL::Semi)) {
            return Err(ParseError::from_token(
                &end,
                "Expected ';' after tactic".to_string(),
            ));
        }
        let _ = tokens.bump();

        Ok(Tactic {
            syntax_id,
            name,
            options,
            args,
            arms,
        })
    }

    /// `name: P (= t)?`, `name = t`, or a proposition.
    fn parse_tactic_arg(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<TacticArg, ParseError> {
        let first = tokens.curr(false)?;
        let binding = first.key().is_ident() && {
            let mut next = None;
            for candidate in tokens.next_slice() {
                let Ok(token) = candidate else {
                    continue;
                };
                if Self::key_is_soft_ignorable(&token.key()) {
                    continue;
                }
                next = Some(token.key());
                break;
            }
            matches!(
                next,
                Some(KEYWORD::Symbol(SYMBOL::Colon)) | Some(KEYWORD::Symbol(SYMBOL::Equal))
            )
        };
        if !binding {
            return Ok(TacticArg::Term(self.parse_proposition(tokens)?));
        }
        let syntax_id = self.record_syntax_origin(&first);
        let name = first.con().trim().to_string();
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;
        let statement = if matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::Colon)) {
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            Some(Box::new(self.parse_proposition(tokens)?))
        } else {
            None
        };
        self.skip_ignorable(tokens)?;
        let value = if matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            Some(Box::new(self.parse_proposition(tokens)?))
        } else {
            None
        };
        Ok(TacticArg::Binding {
            name,
            syntax_id,
            statement,
            value,
        })
    }

    /// `[name (= expr)?, ...]`
    fn parse_tactic_options(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<TacticOption>, ParseError> {
        let _ = tokens.bump();
        let mut options = Vec::new();
        for _ in 0..16 {
            self.skip_ignorable(tokens)?;
            let token = tokens.curr(false)?;
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::SquarC)) {
                let _ = tokens.bump();
                return Ok(options);
            }
            if !token.key().is_ident() {
                return Err(ParseError::from_token(
                    &token,
                    "Expected a tactic option name".to_string(),
                ));
            }
            let name = token.con().trim().to_string();
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let value = if matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
                Some(self.parse_logical_expression(tokens)?)
            } else {
                None
            };
            options.push(TacticOption { name, value });

            self.skip_ignorable(tokens)?;
            let sep = tokens.curr(false)?;
            if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::Comma)) {
                let _ = tokens.bump();
                continue;
            }
            if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::SquarC)) {
                let _ = tokens.bump();
                return Ok(options);
            }
            return Err(ParseError::from_token(
                &sep,
                "Expected ',' or ']' in tactic options".to_string(),
            ));
        }
        Err(ParseError::from_token(
            &tokens.curr(false)?,
            "Tactic options exceeded parser limit".to_string(),
        ))
    }

    /// `{ (is pattern -> (tactic | { tactic* };))* }`
    fn parse_tactic_arms(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<TacticArm>, ParseError> {
        let _ = tokens.bump();
        let mut arms = Vec::new();
        for _ in 0..256 {
            self.skip_ignorable(tokens)?;
            let token = tokens.curr(false)?;
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::CurlyC)) {
                let _ = tokens.bump();
                return Ok(arms);
            }
            if !matches!(token.key(), KEYWORD::Keyword(BUILDIN::Is)) {
                return Err(ParseError::from_token(
                    &token,
                    "Expected 'is' to start a tactic arm".to_string(),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            let pattern = self.parse_pattern(tokens)?;
            self.skip_ignorable(tokens)?;
            let arrow = tokens.curr(false)?;
            if !matches!(arrow.key(), KEYWORD::Operator(OPERATOR::Flow2)) {
                return Err(ParseError::from_token(
                    &arrow,
                    "Expected '->' after tactic arm pattern".to_string(),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;

            let body = if matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
                let _ = tokens.bump();
                let body =
                    self.parse_tactics_until_close(tokens, "Expected '}' to close tactic arm")?;
                self.skip_ignorable(tokens)?;
                let end = tokens.curr(false)?;
                if !matches!(end.key(), KEYWORD::Symbol(SYMBOL::Semi)) {
                    return Err(ParseError::from_token(
                        &end,
                        "Expected ';' after tactic arm block".to_string(),
                    ));
                }
                let _ = tokens.bump();
                body
            } else {
                vec![self.parse_tactic(tokens)?]
            };
            arms.push(TacticArm { pattern, body });
        }
        Err(ParseError::from_token(
            &tokens.curr(false)?,
            "Tactic arms exceeded parser limit".to_string(),
        ))
    }

    /// Whether `token` is a lone `_`, which lexes as an identifier.
    pub(super) fn token_is_underscore(token: &fol_lexer::lexer::stage3::element::Element) -> bool {
        matches!(token.key(), KEYWORD::Symbol(SYMBOL::Under))
            || (token.key().is_ident() && token.con().trim() == "_")
    }

    /// `_` | `name` | `path(pattern, ...)` | a decimal literal
    pub(super) fn parse_pattern(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Pattern, ParseError> {
        let _nesting = self.enter_nesting(tokens)?;
        self.skip_ignorable(tokens)?;
        let token = tokens.curr(false)?;
        if Self::token_is_underscore(&token) {
            let _ = tokens.bump();
            return Ok(Pattern::Wildcard);
        }
        if matches!(token.key(), KEYWORD::Literal(LITERAL::Decimal)) {
            let syntax_id = self.record_syntax_origin(&token);
            let value = token.con().trim().replace('_', "");
            let _ = tokens.bump();
            return Ok(Pattern::Number { value, syntax_id });
        }
        if matches!(
            token.key(),
            KEYWORD::Keyword(BUILDIN::True) | KEYWORD::Keyword(BUILDIN::False)
        ) {
            let syntax_id = self.record_syntax_origin(&token);
            let name = token.con().trim().to_string();
            let _ = tokens.bump();
            return Ok(Pattern::Name { name, syntax_id });
        }
        if !token.key().is_ident() {
            return Err(ParseError::from_token(
                &token,
                "Expected a constructor pattern".to_string(),
            ));
        }
        let path = self.parse_qualified_path(
            tokens,
            "Expected a constructor pattern",
            "Expected name after '::' in constructor pattern",
        )?;
        self.skip_layout(tokens)?;
        if !matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::RoundO)) {
            if !path.is_qualified() {
                return Ok(Pattern::Name {
                    name: path.segments[0].clone(),
                    syntax_id: path.syntax_id,
                });
            }
            return Ok(Pattern::Constructor {
                path,
                fields: Vec::new(),
            });
        }
        let _ = tokens.bump();
        let mut fields = Vec::new();
        for _ in 0..64 {
            self.skip_ignorable(tokens)?;
            if matches!(tokens.curr(false)?.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                let _ = tokens.bump();
                return Ok(Pattern::Constructor { path, fields });
            }
            fields.push(self.parse_pattern(tokens)?);
            self.skip_ignorable(tokens)?;
            let sep = tokens.curr(false)?;
            if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::Comma)) {
                let _ = tokens.bump();
                continue;
            }
            if matches!(sep.key(), KEYWORD::Symbol(SYMBOL::RoundC)) {
                let _ = tokens.bump();
                return Ok(Pattern::Constructor { path, fields });
            }
            return Err(ParseError::from_token(
                &sep,
                "Expected ',' or ')' in constructor pattern".to_string(),
            ));
        }
        Err(ParseError::from_token(
            &tokens.curr(false)?,
            "Constructor pattern exceeded parser limit".to_string(),
        ))
    }
}
