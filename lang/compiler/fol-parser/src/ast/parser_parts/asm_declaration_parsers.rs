use super::*;

impl AstParser {
    /// Returns true when the current token starts a contextual `asm[opts]? name(...)` declaration.
    pub(super) fn lookahead_asm_decl(&self, tokens: &fol_lexer::lexer::stage3::Elements) -> bool {
        let Ok(first) = tokens.curr(false) else {
            return false;
        };
        if !matches!(first.key(), KEYWORD::Identifier) || first.con() != "asm" {
            return false;
        }
        let mut iter = tokens
            .next_slice()
            .iter()
            .filter_map(|t| t.as_ref().ok())
            .filter(|t| !Self::key_is_soft_ignorable(&t.key()));

        let Some(second) = iter.next() else {
            return false;
        };
        match second.key() {
            // `asm[...]` followed by a routine name
            KEYWORD::Symbol(SYMBOL::SquarO) => true,
            // `asm name(...)`
            KEYWORD::Identifier => iter
                .next()
                .is_some_and(|t| matches!(t.key(), KEYWORD::Symbol(SYMBOL::RoundO))),
            _ => false,
        }
    }

    /// Parses `asm[opts]? name(params): return_type = { ... }`.
    pub(super) fn parse_asm_decl(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<AstNode, ParseError> {
        let asm_token = tokens.curr(false)?;
        if !matches!(asm_token.key(), KEYWORD::Identifier) || asm_token.con() != "asm" {
            return Err(ParseError::from_token(
                &asm_token,
                "Expected 'asm' declaration".to_string(),
            ));
        }
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let options = self.parse_asm_options(tokens)?;
        self.skip_ignorable(tokens)?;

        let name_token = tokens.curr(false)?;
        let name = Self::expect_named_label(&name_token, "Expected routine name after 'asm'")?;
        let syntax_id = self.record_syntax_origin(&name_token);
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let (_generics, params) =
            self.parse_routine_generics_and_params(tokens, "Expected '(' after asm routine name")?;
        self.skip_ignorable(tokens)?;

        let return_type = if matches!(
            tokens.curr(false).map(|t| t.key().clone()),
            Ok(KEYWORD::Symbol(SYMBOL::Colon))
        ) {
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;
            Some(self.parse_type_reference_tokens(tokens)?)
        } else {
            None
        };

        self.skip_ignorable(tokens)?;
        let eq = tokens.curr(false)?;
        if !matches!(eq.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
            return Err(ParseError::from_token(
                &eq,
                "Expected '=' before asm body".to_string(),
            ));
        }
        let _ = tokens.bump();
        self.skip_ignorable(tokens)?;

        let mut arms = Vec::new();
        let mut fallback = None;

        if let Some(single_arch) = asm_options_single_arch(&options) {
            let (body, body_line, body_col) = self.capture_raw_braced_asm_block(tokens)?;
            arms.push(AsmTargetArm {
                arch: single_arch.to_string(),
                features: Vec::new(),
                body,
                body_line,
                body_col,
            });
        } else {
            let open = tokens.curr(false)?;
            if !matches!(open.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
                return Err(ParseError::from_token(
                    &open,
                    "Expected '{' to open asm target dispatch block".to_string(),
                ));
            }
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;

            while let Ok(cur) = tokens.curr(false) {
                if matches!(cur.key(), KEYWORD::Symbol(SYMBOL::CurlyC)) {
                    let _ = tokens.bump();
                    break;
                }
                if cur.key().is_eof() {
                    return Err(ParseError::from_token(
                        &open,
                        "Unclosed asm dispatch block: expected '}'".to_string(),
                    ));
                }
                let arm_name = Self::expect_named_label(
                    &cur,
                    "Expected target arch ('x86_64', 'aarch64', 'riscv64') or 'fallback'",
                )?;
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                let mut features = Vec::new();
                while matches!(
                    tokens.curr(false).map(|t| t.key().clone()),
                    Ok(KEYWORD::Symbol(SYMBOL::Plus))
                ) {
                    if arm_name == "fallback" {
                        return Err(ParseError::from_token(
                            &cur,
                            "CPU feature gates are not allowed on 'fallback' arm".to_string(),
                        ));
                    }
                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;
                    let feat_tok = tokens.curr(false)?;
                    let mut feat =
                        Self::expect_named_label(&feat_tok, "Expected CPU feature name after '+'")?;
                    let _ = tokens.bump();
                    if matches!(
                        tokens.curr(false).map(|t| t.key().clone()),
                        Ok(KEYWORD::Symbol(SYMBOL::Dot))
                    ) {
                        let _ = tokens.bump();
                        let minor_tok = tokens.curr(false)?;
                        feat.push('.');
                        feat.push_str(minor_tok.con());
                        let _ = tokens.bump();
                    }
                    let normalized_feat = match feat.to_ascii_lowercase().as_str() {
                        "sse4_1" => "sse4.1".to_string(),
                        "sse4_2" => "sse4.2".to_string(),
                        other => other.to_string(),
                    };
                    features.push(normalized_feat);
                    self.skip_ignorable(tokens)?;
                }

                let arm_eq = tokens.curr(false)?;
                if !matches!(arm_eq.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
                    return Err(ParseError::from_token(
                        &arm_eq,
                        format!("Expected '=' after asm arm '{arm_name}'"),
                    ));
                }
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;

                if arm_name == "fallback" {
                    let body = self.parse_asm_fallback_block(tokens)?;
                    fallback = Some(body);
                } else {
                    let normalized = match arm_name.as_str() {
                        "x86_64" | "x64" | "amd64" => "x86_64",
                        "aarch64" | "arm64" => "aarch64",
                        "riscv64" | "rv64" | "riscv64gc" => "riscv64",
                        _ => {
                            return Err(ParseError::from_token(
                                &cur,
                                format!(
                                    "Unknown asm target arm '{arm_name}'; expected x86_64, aarch64, riscv64, or fallback"
                                ),
                            ));
                        }
                    };
                    let (body, body_line, body_col) = self.capture_raw_braced_asm_block(tokens)?;
                    arms.push(AsmTargetArm {
                        arch: normalized.to_string(),
                        features,
                        body,
                        body_line,
                        body_col,
                    });
                }

                self.skip_ignorable(tokens)?;
                if matches!(
                    tokens.curr(false).map(|t| t.key().clone()),
                    Ok(KEYWORD::Symbol(SYMBOL::Semi))
                ) {
                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;
                }
            }
        }

        Ok(AstNode::AsmDecl {
            syntax_id,
            options,
            name,
            params,
            return_type,
            arms,
            fallback,
            external_file: None,
            external_symbol: None,
        })
    }

    fn parse_asm_options(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<AsmOption>, ParseError> {
        let Ok(open) = tokens.curr(false) else {
            return Ok(Vec::new());
        };
        if !matches!(open.key(), KEYWORD::Symbol(SYMBOL::SquarO)) {
            return Ok(Vec::new());
        }
        let _ = tokens.bump();
        let mut opts = Vec::new();
        self.skip_ignorable(tokens)?;

        while let Ok(tok) = tokens.curr(false) {
            if matches!(tok.key(), KEYWORD::Symbol(SYMBOL::SquarC)) {
                let _ = tokens.bump();
                return Ok(opts);
            }
            let key = tok.con().to_string();
            let _ = tokens.bump();
            self.skip_ignorable(tokens)?;

            match key.as_str() {
                "exp" | "+" => opts.push(AsmOption::Export),
                "hid" | "-" => opts.push(AsmOption::Hidden),
                "allow_unsaved" => opts.push(AsmOption::AllowUnsaved),
                "inline" => opts.push(AsmOption::Inline),
                "x86_64" | "x64" | "amd64" => opts.push(AsmOption::SingleArch("x86_64".into())),
                "aarch64" | "arm64" => opts.push(AsmOption::SingleArch("aarch64".into())),
                "riscv64" | "rv64" | "riscv64gc" => {
                    opts.push(AsmOption::SingleArch("riscv64".into()))
                }
                "abi" => {
                    let eq = tokens.curr(false)?;
                    if !matches!(eq.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
                        return Err(ParseError::from_token(
                            &eq,
                            "Expected '=' after 'abi' option".to_string(),
                        ));
                    }
                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;
                    let val_tok = tokens.curr(false)?;
                    let raw = val_tok.con().trim_matches('"').to_string();
                    let _ = tokens.bump();
                    opts.push(AsmOption::Abi(raw));
                }
                "req" | "ens" => {
                    let eq = tokens.curr(false)?;
                    if !matches!(eq.key(), KEYWORD::Symbol(SYMBOL::Equal)) {
                        return Err(ParseError::from_token(
                            &eq,
                            format!("Expected '=' after '{key}' option"),
                        ));
                    }
                    let _ = tokens.bump();
                    self.skip_ignorable(tokens)?;
                    let expr = self.parse_logical_expression(tokens)?;
                    if key == "req" {
                        opts.push(AsmOption::Requires(Box::new(expr)));
                    } else {
                        opts.push(AsmOption::Ensures(Box::new(expr)));
                    }
                }
                _ => match Promise::of_word(&key) {
                    Some(promise) => opts.push(AsmOption::Promise(promise)),
                    None => {
                        return Err(ParseError::from_token(
                            &tok,
                            format!("Unknown asm option '{key}'"),
                        ));
                    }
                },
            }

            self.skip_ignorable(tokens)?;
            if matches!(
                tokens.curr(false).map(|t| t.key().clone()),
                Ok(KEYWORD::Symbol(SYMBOL::Comma))
            ) {
                let _ = tokens.bump();
                self.skip_ignorable(tokens)?;
            }
        }

        Err(ParseError::from_token(
            &open,
            "Unclosed asm option list: expected ']'".to_string(),
        ))
    }

    fn parse_asm_fallback_block(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<Vec<AstNode>, ParseError> {
        let (body, _) = self.parse_named_routine_body(
            tokens,
            "Expected '{' before fallback body",
            "Unclosed fallback body: expected '}'",
        )?;
        Ok(body)
    }

    /// Consumes tokens between `{` and its matching `}` and extracts the exact verbatim
    /// source text so assembly syntax (`#`, `$`, `@`, `[...]`, `.label:`) passes through untouched.
    fn capture_raw_braced_asm_block(
        &self,
        tokens: &mut fol_lexer::lexer::stage3::Elements,
    ) -> Result<(String, usize, usize), ParseError> {
        let open = tokens.curr(false)?;
        if !matches!(open.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
            return Err(ParseError::from_token(
                &open,
                "Expected '{' to start assembly body".to_string(),
            ));
        }
        let open_row = open.loc().row();
        let open_col = open.loc().col();
        let open_source = open.loc().source();
        let _ = tokens.bump();

        let mut depth = 1usize;
        let mut close_loc = None;
        while let Ok(tok) = tokens.curr(false) {
            if tok.key().is_eof() {
                break;
            }
            match tok.key() {
                KEYWORD::Symbol(SYMBOL::CurlyO) => depth += 1,
                KEYWORD::Symbol(SYMBOL::CurlyC) => {
                    depth -= 1;
                    if depth == 0 {
                        close_loc = Some((tok.loc().row(), tok.loc().col()));
                        let _ = tokens.bump();
                        break;
                    }
                }
                _ => {}
            }
            if tokens.bump().is_none() {
                break;
            }
        }

        let Some((close_row, close_col)) = close_loc else {
            return Err(ParseError::from_token(
                &open,
                "Unclosed assembly body: expected '}'".to_string(),
            ));
        };

        let open_path = open_source.map(|s| s.path(true));
        let raw = tokens
            .sources()
            .iter()
            .find(|s| open_path.as_deref().is_some_and(|p| s.path == p))
            .or_else(|| tokens.sources().first())
            .and_then(|src| {
                slice_between_positions(&src.data, open_row, open_col, close_row, close_col)
            })
            .unwrap_or_default();
        Ok((raw, open_row, open_col))
    }
}

fn slice_between_positions(
    src: &str,
    open_row: usize,
    open_col: usize,
    close_row: usize,
    close_col: usize,
) -> Option<String> {
    let start = row_col_to_byte(src, open_row, open_col)?;
    let end = row_col_to_byte(src, close_row, close_col)?;
    if start + 1 > end || end > src.len() {
        return None;
    }
    Some(src[start + 1..end].to_string())
}

fn row_col_to_byte(src: &str, target_row: usize, target_col: usize) -> Option<usize> {
    let mut row = 1usize;
    let mut col = 1usize;
    for (byte_idx, ch) in src.char_indices() {
        if row == target_row && col == target_col {
            return Some(byte_idx);
        }
        if ch == '\n' {
            row += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    if row == target_row && col == target_col {
        Some(src.len())
    } else {
        None
    }
}
