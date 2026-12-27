use super::*;
use crate::{ParsedPackage, ParsedTopLevel, SyntaxIndex};
use fol_lexer::lexer::stage3::{element::Element, Elements};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RootSurface {
    MixedProgram,
    DeclarationOnly,
}

impl AstParser {
    pub fn new() -> Self {
        Self {
            routine_depth: Cell::new(0),
            loop_depth: Cell::new(0),
            else_if_depth: Cell::new(0),
            nesting_depth: Cell::new(0),
            ghost_depth: Cell::new(0),
            syntax_index: RefCell::new(None),
            recorded: RefCell::new(Vec::new()),
            suspect: RefCell::new(None),
        }
    }

    pub fn parse_package(
        &mut self,
        tokens: &mut Elements,
    ) -> Result<ParsedPackage, Vec<fol_diagnostics::Diagnostic>> {
        let (package, errors) =
            self.parse_package_with_surface(tokens, RootSurface::DeclarationOnly, 0);
        if errors.is_empty() {
            Ok(package)
        } else {
            Err(Self::glitch_vec_to_diagnostics(errors))
        }
    }

    /// Parses the source with the number `unit` of a package.
    pub(crate) fn parse_unit(
        &mut self,
        unit: usize,
        tokens: &mut Elements,
    ) -> (ParsedPackage, Vec<ParseError>) {
        self.parse_package_with_surface(tokens, RootSurface::DeclarationOnly, unit)
    }

    /// Parses a package and leaves out statements that end in a '.' without a
    /// member name. Gives no package when it has any other error.
    pub fn parse_incomplete_package(
        &mut self,
        tokens: &mut Elements,
    ) -> (Option<ParsedPackage>, Vec<fol_diagnostics::Diagnostic>) {
        let (package, errors) =
            self.parse_package_with_surface(tokens, RootSurface::DeclarationOnly, 0);
        let usable = errors.iter().all(ParseError::is_unfinished_member);
        (
            usable.then_some(package),
            Self::glitch_vec_to_diagnostics(errors),
        )
    }

    pub fn parse_script_package(
        &mut self,
        tokens: &mut Elements,
    ) -> Result<ParsedPackage, Vec<fol_diagnostics::Diagnostic>> {
        let (package, errors) =
            self.parse_package_with_surface(tokens, RootSurface::MixedProgram, 0);
        if errors.is_empty() {
            Ok(package)
        } else {
            Err(Self::glitch_vec_to_diagnostics(errors))
        }
    }

    fn parse_package_with_surface(
        &mut self,
        tokens: &mut Elements,
        surface: RootSurface,
        unit: usize,
    ) -> (ParsedPackage, Vec<ParseError>) {
        let sources = tokens.sources().to_vec();
        let (entries, syntax_index) =
            self.parse_top_level_entries_with_surface(tokens, surface, unit);
        let errors = self.take_errors();
        let package = ParsedPackage::from_sources_and_entries(&sources, entries, syntax_index);
        (package, errors)
    }

    fn glitch_vec_to_diagnostics(errors: Vec<ParseError>) -> Vec<fol_diagnostics::Diagnostic> {
        errors
            .into_iter()
            .map(|e| {
                use fol_diagnostics::ToDiagnostic;
                e.to_diagnostic()
            })
            .collect()
    }

    fn push_top_level_entry(
        &self,
        entries: &mut Vec<ParsedTopLevel>,
        token: &Element,
        node: AstNode,
    ) {
        // Prefer the node's own syntax anchor (declaration parsers record it
        // at the declared name) so symbols and editor tokens point at names
        // instead of leading keywords.
        let node_id = node
            .syntax_id()
            .or_else(|| self.record_syntax_origin(token))
            .expect("top-level parsing should have active syntax tracking");
        entries.push(ParsedTopLevel {
            node_id,
            node,
            meta: crate::ParsedTopLevelMeta::default(),
        });
    }

    fn extend_top_level_entries(
        &self,
        entries: &mut Vec<ParsedTopLevel>,
        token: &Element,
        nodes: Vec<AstNode>,
    ) {
        for node in nodes {
            self.push_top_level_entry(entries, token, node);
        }
    }

    fn parse_top_level_entries_with_surface(
        &mut self,
        tokens: &mut Elements,
        surface: RootSurface,
        unit: usize,
    ) -> (Vec<ParsedTopLevel>, SyntaxIndex) {
        self.start_syntax_tracking(unit);
        let mut entries = Vec::new();

        loop {
            let start = tokens.snapshot();
            let failure = match self.parse_root_item(tokens, surface, &mut entries) {
                Ok(true) => None,
                Ok(false) => break,
                Err(error) => Some(error),
            };
            if let Some(error) = failure {
                let foreign =
                    error.kind == ParseErrorKind::FileRoot && tokens.token_position() == start.1;
                if self.recover(tokens, start, error, true).is_err() {
                    break;
                }
                if foreign {
                    tokens.restore(start);
                    self.skip_to_declaration(tokens);
                }
            }
            if tokens.token_position() == start.1 && tokens.bump().is_none() {
                break;
            }
        }

        (entries, self.finish_syntax_tracking())
    }

    /// Parses one item of a file. Returns false at the end of the sources.
    fn parse_root_item(
        &self,
        tokens: &mut Elements,
        surface: RootSurface,
        entries: &mut Vec<ParsedTopLevel>,
    ) -> Result<bool, ParseError> {
        let token = tokens.curr(false)?;
        let key = token.key();
        if key.is_eof() {
            return Ok(false);
        }
        if Self::key_is_layout_ignorable(&key) || key.is_boundary() {
            let _ = tokens.bump();
            return Ok(true);
        }
        if key.is_comment() {
            let node = self.parse_comment_token(&token)?;
            self.push_top_level_entry(entries, &token, node);
            let _ = tokens.bump();
            return Ok(true);
        }
        Self::reject_illegal_token(&token)?;

        let nodes = if matches!(key, KEYWORD::Keyword(BUILDIN::Thm)) {
            Some(vec![self.parse_thm_decl(tokens)?])
        } else if self.lookahead_asm_decl(tokens) {
            Some(vec![self.parse_asm_decl(tokens)?])
        } else {
            self.parse_declaration(tokens, &key)?
        };
        if let Some(nodes) = nodes {
            self.consume_required_semicolon(tokens)?;
            self.extend_top_level_entries(entries, &token, nodes);
            return Ok(true);
        }
        match surface {
            RootSurface::MixedProgram => self.parse_script_item(tokens, &token, entries)?,
            RootSurface::DeclarationOnly => self.reject_root_statement(tokens, &token)?,
        }
        Ok(true)
    }

    /// The reason why a token that starts no declaration cannot stand at the
    /// file root.
    fn reject_root_statement(
        &self,
        tokens: &mut Elements,
        token: &Element,
    ) -> Result<(), ParseError> {
        let key = token.key();
        let grouped = matches!(key, KEYWORD::Symbol(SYMBOL::RoundO));
        let named = Self::token_can_be_logical_name(&key) || key.is_textual_literal();
        let dotted = matches!(key, KEYWORD::Symbol(SYMBOL::Dot));
        let reason = match key {
            KEYWORD::Keyword(
                BUILDIN::Return
                | BUILDIN::Break
                | BUILDIN::Yield
                | BUILDIN::Dfr
                | BUILDIN::Edf
                | BUILDIN::When
                | BUILDIN::If
                | BUILDIN::Select
                | BUILDIN::While
                | BUILDIN::Loop
                | BUILDIN::For
                | BUILDIN::Each,
            ) => Some("Control-flow statements are not allowed at file root"),
            KEYWORD::Keyword(
                BUILDIN::Panic | BUILDIN::Report | BUILDIN::Check | BUILDIN::Assert,
            ) => Some("Executable calls are not allowed at file root"),
            _ if (named && self.lookahead_is_call(tokens))
                || (dotted && self.lookahead_is_dot_builtin_call(tokens))
                || ((named || dotted || grouped)
                    && self.lookahead_is_general_invoke(tokens, grouped)) =>
            {
                Some("Executable calls are not allowed at file root")
            }
            _ if named && self.lookahead_is_assignment(tokens) => {
                Some("Assignments are not allowed at file root")
            }
            _ => None,
        };
        if let Some(reason) = reason {
            let (_, needs_semicolon) = self.parse_statement(tokens)?;
            if needs_semicolon {
                self.consume_required_semicolon(tokens)?;
            }
            let mut error = ParseError::from_token_with_kind(
                token,
                ParseErrorKind::FileRoot,
                reason.to_string(),
            );
            error.detail_mut().resumes = true;
            return Err(Self::advise_word(error, token, &[]));
        }
        let literal = key.is_literal()
            || matches!(key, KEYWORD::Keyword(BUILDIN::True | BUILDIN::False))
            || (key.is_ident() && token.con().trim() == "nil");
        let message = if literal {
            "Literal expressions are not allowed at file root"
        } else {
            "Expected declaration or standalone comment at file root"
        };
        let mut error =
            ParseError::from_token_with_kind(token, ParseErrorKind::FileRoot, message.to_string());
        if literal {
            let row = token.loc().row();
            while tokens.bump().is_some()
                && tokens
                    .curr_ref(false)
                    .is_some_and(|next| next.key().is_literal() && next.loc().row() == row)
            {
            }
            error.detail_mut().resumes = true;
        }
        Err(Self::advise_word(error, token, &[]))
    }

    /// Parses a statement or a lone value of a script.
    fn parse_script_item(
        &self,
        tokens: &mut Elements,
        token: &Element,
        entries: &mut Vec<ParsedTopLevel>,
    ) -> Result<(), ParseError> {
        let key = token.key();
        let grouped = matches!(key, KEYWORD::Symbol(SYMBOL::RoundO));
        let dotted = matches!(key, KEYWORD::Symbol(SYMBOL::Dot));
        let named = Self::token_can_be_logical_name(&key) || key.is_textual_literal();
        if dotted && self.lookahead_is_dot_builtin_call(tokens) {
            let node = self.parse_dot_builtin_call_expr(tokens)?;
            self.consume_required_semicolon(tokens)?;
            self.push_top_level_entry(entries, token, node);
            return Ok(());
        }
        let statement = matches!(
            key,
            KEYWORD::Keyword(
                BUILDIN::Return
                    | BUILDIN::Break
                    | BUILDIN::Yield
                    | BUILDIN::When
                    | BUILDIN::If
                    | BUILDIN::Select
                    | BUILDIN::While
                    | BUILDIN::Loop
                    | BUILDIN::For
                    | BUILDIN::Each
                    | BUILDIN::Panic
                    | BUILDIN::Report
                    | BUILDIN::Check
                    | BUILDIN::Assert
            )
        );
        let action = (named || grouped || dotted)
            && self.can_start_assignment(tokens)
            && (named && (self.lookahead_is_call(tokens) || self.lookahead_is_assignment(tokens))
                || self.lookahead_is_general_invoke(tokens, grouped));
        if statement || action {
            let (nodes, _) = self.parse_statement(tokens)?;
            self.extend_top_level_entries(entries, token, nodes);
            return Ok(());
        }
        let node = match key {
            KEYWORD::Keyword(BUILDIN::True | BUILDIN::False) => Some(self.parse_primary(token)?),
            _ if key.is_literal() || named || Self::is_reserved_keyword(&key) => {
                Some(self.parse_primary(token)?)
            }
            _ => None,
        };
        if let Some(node) = node {
            self.push_top_level_entry(entries, token, node);
        }
        let _ = tokens.bump();
        Ok(())
    }
}
