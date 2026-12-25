use super::*;
use fol_diagnostics::foreign_word_advice;
use fol_lexer::lexer::stage3::{element::Element, Elements};
use fol_lexer::Con;

/// Errors after which the rest of the package is left out.
const ERROR_LIMIT: usize = 100;

/// A place in the token stream, as the lexer numbers it.
pub(super) type Place = (usize, usize);

/// Where the statements of a body stand.
pub(super) enum BodyKind<'a> {
    Block,
    /// The body of a routine, with the list for its inquiry clauses.
    Routine(&'a mut Vec<AstNode>),
    Inquiry,
}

/// What an error tells the recovery besides its text.
#[derive(Debug, Clone, Default)]
pub(super) struct ErrorDetail {
    pub(super) label: Option<String>,
    pub(super) related: Vec<(DiagnosticLocation, String)>,
    pub(super) helps: Vec<String>,
    /// The error is about the end of a file.
    pub(super) at_end: bool,
    /// The next token starts a statement of its own.
    pub(super) resumes: bool,
    /// No enclosing block can go on.
    pub(super) fatal: bool,
    /// Another error of the same block is the reason for this one.
    pub(super) quiet: bool,
    pub(super) restart: Option<Place>,
    /// A member name after a '.' is not written yet.
    pub(super) unfinished: bool,
    /// The keyword that the error is about.
    pub(super) keyword: Option<String>,
    /// The keyword stands where a name belongs.
    pub(super) misnamed: bool,
}

/// An error that has been reported already, and the token it was found at.
#[derive(Debug, Clone)]
pub(super) struct RecordedError {
    pub(super) error: ParseError,
    position: usize,
}

/// The open brace of a block that ends at a brace further out.
#[derive(Debug, Clone)]
pub(super) struct SuspectBrace {
    cursor: usize,
    brace: Element,
}

fn significant(token: &Con<Element>) -> Option<&Element> {
    token
        .as_ref()
        .ok()
        .filter(|token| !AstParser::key_is_soft_ignorable(&token.key()))
}

/// Whether a statement with blocks ends one of them in a value without effect.
fn ends_in_value(node: &AstNode) -> bool {
    let body_ends = |body: &[AstNode]| {
        body.iter()
            .rfind(|node| !matches!(node, AstNode::Comment { .. }))
            .is_some_and(ends_in_value)
    };
    match node {
        AstNode::Commented { node, .. } => ends_in_value(node),
        AstNode::Block { statements, .. } => body_ends(statements),
        AstNode::When { cases, default, .. } => {
            cases.iter().any(|case| body_ends(case.body()))
                || default.as_deref().is_some_and(body_ends)
        }
        AstNode::Literal(_)
        | AstNode::Identifier { .. }
        | AstNode::QualifiedIdentifier { .. }
        | AstNode::FieldAccess { .. }
        | AstNode::BinaryOp { .. } => true,
        AstNode::UnaryOp { op, .. } => matches!(op, UnaryOperator::Neg | UnaryOperator::Not),
        _ => false,
    }
}

/// The row and the column after the last character of a token.
fn token_end(token: &Element) -> (usize, usize) {
    let text = token.con().trim_end();
    let (row, col) = (token.loc().row(), token.loc().col());
    match text.rsplit_once('\n') {
        Some((before, last)) => (
            row + 1 + before.matches('\n').count(),
            last.chars().count() + 1,
        ),
        None => (row, col + text.chars().count().max(1)),
    }
}

/// The place of a token in a report.
fn token_location(token: &Element) -> DiagnosticLocation {
    DiagnosticLocation {
        file: token.loc().source().map(|source| source.path(true)),
        line: token.loc().row(),
        column: token.loc().col(),
        length: Some(token.con().trim().chars().count()),
    }
}

fn is_declaration_key(key: &KEYWORD) -> bool {
    key.is_assign()
        || matches!(
            key,
            KEYWORD::Keyword(BUILDIN::Std | BUILDIN::Log | BUILDIN::Thm)
        )
}

fn is_statement_key(key: &KEYWORD) -> bool {
    is_declaration_key(key)
        || matches!(
            key,
            KEYWORD::Keyword(
                BUILDIN::Return
                    | BUILDIN::Break
                    | BUILDIN::Yield
                    | BUILDIN::Report
                    | BUILDIN::Panic
                    | BUILDIN::Assert
                    | BUILDIN::Dfr
                    | BUILDIN::Edf
                    | BUILDIN::If
                    | BUILDIN::When
                    | BUILDIN::Select
                    | BUILDIN::While
                    | BUILDIN::Loop
                    | BUILDIN::For
                    | BUILDIN::Each
            )
        )
}

/// How an error message names a token. Blanks have no name.
pub(super) fn token_name(token: &Element) -> Option<String> {
    let key = token.key();
    if key.is_eof() || key.is_boundary() {
        return Some("the end of the file".to_string());
    }
    if key.is_void() {
        return None;
    }
    let text = token.con().trim();
    let quoted = excerpt(text);
    Some(match key {
        KEYWORD::Keyword(_) => format!("the keyword '{quoted}'"),
        KEYWORD::Literal(LITERAL::CookedQuoted | LITERAL::RawQuoted) => {
            format!("the text {quoted}")
        }
        _ => format!("'{quoted}'"),
    })
}

/// What a writer of another language finds in FOL for this token.
fn token_advice(token: &Element) -> Option<&'static str> {
    Some(match token.key() {
        KEYWORD::Symbol(SYMBOL::And) => "write 'and' for a logical and, and '[bor]x' for a borrow",
        KEYWORD::Symbol(SYMBOL::Bang) => {
            "write 'not' to negate a condition, and 'value[]' to take what an optional holds"
        }
        KEYWORD::Symbol(SYMBOL::Query) => {
            "FOL has no '?:'; choose with 'if (...) { ... } else { ... }'"
        }
        KEYWORD::Operator(OPERATOR::Flow2) => {
            "a routine names its return type after ':', as in 'fun[] name(): int = { ... };'"
        }
        KEYWORD::Operator(OPERATOR::Assign) => {
            "write 'var name: type = value;' for a new variable and 'name = value;' to assign"
        }
        _ => return None,
    })
}

fn excerpt(text: &str) -> String {
    illegal_token_excerpt(text).replace(char::is_control, "\u{fffd}")
}

impl ParseError {
    /// An error at a place that the recovery fills in.
    pub(super) fn at_end(message: String) -> Self {
        let mut error = Self {
            kind: ParseErrorKind::Syntax,
            message,
            file: None,
            line: 0,
            column: 0,
            length: 0,
            detail: None,
        };
        error.detail_mut().at_end = true;
        error
    }

    pub(super) fn detail_mut(&mut self) -> &mut ErrorDetail {
        self.detail.get_or_insert_with(Box::default)
    }

    fn detail(&self) -> ErrorDetail {
        self.detail.as_deref().cloned().unwrap_or_default()
    }

    pub(super) fn unfinished_member(mut self) -> Self {
        self.detail_mut().unfinished = true;
        self
    }

    pub(super) fn is_unfinished_member(&self) -> bool {
        self.detail().unfinished
    }

    pub(super) fn with_help(mut self, help: impl Into<String>) -> Self {
        self.detail_mut().helps.push(help.into());
        self
    }

    /// Says that the error follows from reading a word as the keyword it is.
    pub(super) fn about_keyword(mut self, word: &str) -> Self {
        let detail = self.detail_mut();
        detail.keyword = Some(word.to_string());
        detail.helps = vec![format!(
            "'{word}' is a keyword; a variable needs another name"
        )];
        self
    }

    /// Shows the first of two things that exclude each other.
    pub(super) fn with_first(mut self, first: &Element, label: &str) -> Self {
        let place = (token_location(first), label.to_string());
        self.detail_mut().related.push(place);
        self
    }

    /// Says after an expectation what is there instead.
    pub(super) fn name_found(mut self, token: &Element) -> Self {
        let expects =
            self.message.starts_with("Expected ") || self.message.starts_with("expected ");
        let closes = self.message.starts_with("Expected '}' to close");
        let ends = token.key().is_eof() || token.key().is_boundary();
        if expects && (!closes || ends) && !self.message.contains("found") {
            if let Some(name) = token_name(token) {
                self.message.push_str(", found ");
                self.message.push_str(&name);
            }
        }
        if matches!(token.key(), KEYWORD::Symbol(SYMBOL::Equal))
            && self.message.contains("condition")
        {
            self.detail_mut()
                .helps
                .push("compare two values with '=='".to_string());
        }
        if matches!(token.key(), KEYWORD::Keyword(_)) {
            let word = token.con().trim().to_string();
            let wants_name = expects && self.message.contains(" name");
            if wants_name {
                self.detail_mut()
                    .helps
                    .push(format!("'{word}' is a keyword; choose another name"));
            }
            self.detail_mut().misnamed = wants_name || self.message.contains("cannot name");
            self.detail_mut().keyword = Some(word);
        }
        let behind_type = self.message.starts_with("Expected ';' to terminate")
            || self.message.contains("after parameter");
        let advice = match token.key() {
            KEYWORD::Symbol(SYMBOL::AngleO) if behind_type => {
                Some("type arguments stand in square brackets, as in 'vec[int]'")
            }
            KEYWORD::Symbol(SYMBOL::Star) if behind_type => {
                Some("a pointer type is 'ptr[int]', and a raw one 'ptr[raw, int]'")
            }
            _ => token_advice(token),
        };
        if let Some(advice) = advice {
            self.detail_mut().helps.push(advice.to_string());
        }
        self
    }
}

impl AstParser {
    pub(super) fn starts_statement(token: &Element) -> bool {
        is_statement_key(&token.key())
    }

    /// Whether no value can start at a token because it closes something.
    pub(super) fn ends_value(key: &KEYWORD) -> bool {
        key.is_terminal()
            || matches!(
                key,
                KEYWORD::Symbol(
                    SYMBOL::CurlyC | SYMBOL::RoundC | SYMBOL::SquarC | SYMBOL::Comma | SYMBOL::Star
                ) | KEYWORD::Operator(OPERATOR::Flow | OPERATOR::Flow2)
            )
    }

    /// Whether a token stands on the line that the token before it ends on.
    pub(super) fn continues_line(tokens: &Elements, token: &Element) -> bool {
        tokens
            .before()
            .iter()
            .rev()
            .find_map(significant)
            .is_some_and(|last| token_end(last).0 == token.loc().row())
    }

    /// Keeps an error and gives it a place inside the file.
    fn record(&self, tokens: &Elements, mut error: ParseError) {
        let last = tokens
            .before()
            .iter()
            .rev()
            .filter_map(significant)
            .find(|token| !token.key().is_eof());
        let end = last.map_or((1, 1), token_end);
        let nothing_follows = tokens
            .after(tokens.snapshot())
            .iter()
            .filter_map(significant)
            .take_while(|token| !token.key().is_boundary())
            .all(|token| token.key().is_eof());
        let expects = error.message.starts_with("Expected ");
        if nothing_follows && expects && (error.line, error.column) > end {
            error.detail_mut().at_end = true;
            if !error.message.contains("found") {
                error.message.push_str(", found the end of the file");
            }
        }
        if error.line == 0 || error.column == 0 || error.detail().at_end {
            let source = last
                .or_else(|| tokens.curr_ref(false))
                .and_then(|token| token.loc().source())
                .map(|source| source.path(true))
                .or_else(|| tokens.sources().first().map(|source| source.path.clone()));
            let (line, column) = last
                .filter(|token| !token.key().is_boundary())
                .map_or((1, 1), token_end);
            (error.file, error.line, error.column) = (source, line, column);
            error.length = 1;
        }
        let position = tokens.token_position();
        self.recorded
            .borrow_mut()
            .push(RecordedError { error, position });
    }

    pub(super) fn take_errors(&self) -> Vec<ParseError> {
        self.suspect.take();
        self.recorded
            .take()
            .into_iter()
            .map(|entry| entry.error)
            .collect()
    }

    /// Reports an error and moves on to the next statement or declaration.
    /// Fails when nothing more can be read.
    pub(super) fn recover(
        &self,
        tokens: &mut Elements,
        start: Place,
        mut error: ParseError,
        at_root: bool,
    ) -> Result<(), ParseError> {
        if Self::next_statement_is_to_blame(tokens, start, &error) {
            error.detail_mut().at_end = true;
            error.detail_mut().resumes = true;
        }
        let detail = error.detail();
        if detail.fatal && !at_root {
            return Err(error);
        }
        if let Some(restart) = detail.restart {
            self.recorded
                .borrow_mut()
                .retain(|entry| entry.position < restart.1);
        }
        let repeats = !detail.misnamed
            && self.recorded.borrow().iter().any(|entry| {
                let first = entry.error.detail();
                let word = first.keyword.filter(|_| first.misnamed);
                word.is_some_and(|word| {
                    detail.keyword.as_ref() == Some(&word)
                        || error.message.contains(&format!("'{word}'"))
                })
            });
        if !detail.quiet && !repeats {
            self.record(tokens, error);
        }
        if self.recorded.borrow().len() >= ERROR_LIMIT {
            let mut end = ParseError::at_end(String::new());
            end.detail_mut().fatal = true;
            end.detail_mut().quiet = true;
            return Err(end);
        }
        if let Some(restart) = detail.restart {
            tokens.restore(restart);
        } else if !(detail.resumes && tokens.token_position() > start.1) {
            self.skip_broken(tokens, start, at_root);
        }
        Ok(())
    }

    /// Whether an expectation failed at the keyword of the next statement on a
    /// line below, so that the statement before it is the incomplete one.
    fn next_statement_is_to_blame(tokens: &Elements, start: Place, error: &ParseError) -> bool {
        let detail = error.detail();
        if !error.message.starts_with("Expected ")
            || detail.fatal
            || detail.at_end
            || tokens.token_position() <= start.1
        {
            return false;
        }
        let Some(token) = tokens.curr_ref(false) else {
            return false;
        };
        let last = tokens.before().iter().rev().find_map(significant);
        (is_statement_key(&token.key()) || matches!(token.key(), KEYWORD::Symbol(SYMBOL::CurlyC)))
            && (token.loc().row(), token.loc().col()) == (error.line, error.column)
            && last.is_some_and(|last| token_end(last).0 < error.line)
    }

    /// Goes from the start of a statement over the token of its error to its
    /// end, counting the brackets on the way.
    fn skip_broken(&self, tokens: &mut Elements, start: Place, at_root: bool) {
        let reached = tokens.token_position();
        tokens.restore(start);
        let margin = tokens.curr_ref(false).map_or(1, |token| token.loc().col());
        let (mut braces, mut others) = (0usize, 0usize);
        let mut last_row = None;
        loop {
            let Some(token) = tokens.curr_ref(false) else {
                if !tokens.advance() {
                    return;
                }
                continue;
            };
            let key = token.key();
            if key.is_eof() || key.is_boundary() {
                return;
            }
            if Self::key_is_soft_ignorable(&key) {
                if !tokens.advance() {
                    return;
                }
                continue;
            }
            let (row, col) = (token.loc().row(), token.loc().col());
            let new_line = last_row.is_some_and(|last| row > last);
            if braces == 0 && last_row.is_some() && tokens.token_position() >= reached {
                let starts = if at_root {
                    is_declaration_key(&key) && col <= margin
                } else {
                    is_statement_key(&key)
                };
                let closes = !at_root && matches!(key, KEYWORD::Symbol(SYMBOL::CurlyC));
                if (new_line && starts) || closes {
                    return;
                }
            }
            last_row = Some(token_end(token).0);
            if !tokens.advance() {
                return;
            }
            let done = tokens.token_position() > reached;
            let next = std::iter::once(tokens.curr_ref(false))
                .flatten()
                .chain(
                    tokens
                        .next_slice()
                        .iter()
                        .filter_map(|next| next.as_ref().ok()),
                )
                .find(|next| !Self::key_is_soft_ignorable(&next.key()))
                .map(|next| (next.key(), next.loc().row()));
            let line_ends = next
                .as_ref()
                .is_none_or(|(_, next_row)| last_row.is_some_and(|last| *next_row > last));
            match key {
                KEYWORD::Symbol(SYMBOL::CurlyO) => braces += 1,
                KEYWORD::Symbol(SYMBOL::CurlyC) => {
                    braces = braces.saturating_sub(1);
                    let goes_on = matches!(
                        next,
                        Some((
                            KEYWORD::Keyword(BUILDIN::Else) | KEYWORD::Symbol(SYMBOL::Semi),
                            _
                        ))
                    );
                    if done && braces == 0 && line_ends && !goes_on {
                        return;
                    }
                }
                KEYWORD::Symbol(SYMBOL::RoundO | SYMBOL::SquarO) => others += 1,
                KEYWORD::Symbol(SYMBOL::RoundC | SYMBOL::SquarC) => {
                    others = others.saturating_sub(1);
                }
                KEYWORD::Symbol(SYMBOL::Semi)
                    if done && braces == 0 && (others == 0 || line_ends) =>
                {
                    return;
                }
                _ => {}
            }
        }
    }

    /// Passes over tokens at the file root that belong to no declaration.
    pub(super) fn skip_to_declaration(&self, tokens: &mut Elements) {
        let mut braces = 0usize;
        let mut first = true;
        let mut separated = false;
        let mut last_row = 0;
        loop {
            let Some(token) = tokens.curr_ref(false) else {
                if !tokens.advance() {
                    return;
                }
                continue;
            };
            let key = token.key();
            if key.is_eof() || key.is_boundary() {
                return;
            }
            if !Self::key_is_soft_ignorable(&key) {
                let new_line = token.loc().row() > last_row;
                if !first && braces == 0 && (separated || new_line) && is_declaration_key(&key) {
                    return;
                }
                match key {
                    KEYWORD::Symbol(SYMBOL::CurlyO) => braces += 1,
                    KEYWORD::Symbol(SYMBOL::CurlyC) => braces = braces.saturating_sub(1),
                    _ => {}
                }
                separated = matches!(key, KEYWORD::Symbol(SYMBOL::Semi | SYMBOL::CurlyC));
                last_row = token_end(token).0;
                first = false;
            }
            if !tokens.advance() {
                return;
            }
        }
    }

    /// The brace in front of a block body and the column its line starts at.
    fn block_brace<'a>(&self, tokens: &'a Elements, body: Place) -> Option<(&'a Element, usize)> {
        let before = tokens.up_to(body);
        let brace = before.iter().rev().find_map(significant)?;
        let margin = before
            .iter()
            .rev()
            .filter_map(significant)
            .take_while(|token| token.loc().row() == brace.loc().row())
            .last()
            .map_or(1, |token| token.loc().col());
        Some((brace, margin))
    }

    /// Notes a block whose closing brace stands further out than the line of
    /// its opening brace.
    fn check_closing_brace(&self, tokens: &Elements, body: Place, close: &Element) {
        if self.suspect.borrow().is_some() {
            return;
        }
        let Some((brace, margin)) = self.block_brace(tokens, body) else {
            return;
        };
        let first_on_line = tokens
            .before()
            .iter()
            .rev()
            .find_map(significant)
            .is_none_or(|before| token_end(before).0 < close.loc().row());
        if first_on_line && close.loc().row() > brace.loc().row() && close.loc().col() < margin {
            *self.suspect.borrow_mut() = Some(SuspectBrace {
                cursor: body.0,
                brace: brace.clone(),
            });
        }
    }

    /// The error for a block that the file ends in.
    fn unclosed_block(&self, tokens: &Elements, body: Place, message: &str) -> ParseError {
        let Some((brace, margin)) = self.block_brace(tokens, body) else {
            return ParseError::at_end(message.to_string());
        };
        let mut last_row = brace.loc().row();
        let mut outside = None;
        for (index, token) in tokens.after(body).iter().enumerate() {
            let Some(token) = significant(token) else {
                continue;
            };
            let key = token.key();
            if key.is_eof() || key.is_boundary() {
                break;
            }
            if token.loc().row() > last_row
                && token.loc().col() <= margin
                && is_declaration_key(&key)
            {
                outside = Some((token, (body.0 + index, body.1 + index)));
                break;
            }
            last_row = token_end(token).0;
        }
        let until = outside.map_or(usize::MAX, |(_, place)| place.1);
        let suspect = self
            .suspect
            .borrow()
            .as_ref()
            .filter(|suspect| suspect.cursor > body.0)
            .map(|suspect| suspect.brace.clone());
        let explained = self
            .recorded
            .borrow()
            .iter()
            .any(|entry| entry.position >= body.1 && entry.position < until);
        let quiet = explained && suspect.is_none();
        let message = match suspect {
            Some(_) => "Expected '}' to close block",
            None => message,
        };
        let text = match outside {
            Some((token, _)) => format!("{message} before '{}'", token.con().trim()),
            None => format!("{message}, found the end of the file"),
        };
        let mut error = ParseError::from_token(suspect.as_ref().unwrap_or(brace), text);
        let detail = error.detail_mut();
        detail.label = Some("this '{' has no '}' of its own".to_string());
        if let Some((token, _)) = outside {
            detail.related.push((
                token_location(token),
                "this starts a new declaration".to_string(),
            ));
        }
        detail.fatal = true;
        detail.quiet = quiet;
        detail.restart = outside.map(|(_, place)| place);
        error
    }

    /// Parses statements up to the closing brace of their block. Broken
    /// statements are reported and left out.
    pub(super) fn parse_statements(
        &self,
        tokens: &mut Elements,
        missing_close_message: &str,
        mut kind: BodyKind,
    ) -> Result<Vec<AstNode>, ParseError> {
        let _nesting = self.enter_nesting(tokens)?;
        let start_of_body = tokens.snapshot();
        let mut body = Vec::new();
        let mut inquiry_targets = HashSet::new();

        loop {
            self.skip_layout(tokens)?;
            let start = tokens.snapshot();
            let result = match tokens.curr(false) {
                Err(error) => Err(error.into()),
                Ok(token) => {
                    let key = token.key();
                    if key.is_eof() || key.is_boundary() {
                        return Err(self.unclosed_block(
                            tokens,
                            start_of_body,
                            missing_close_message,
                        ));
                    }
                    if key.is_comment() {
                        body.push(self.parse_comment_token(&token)?);
                        let _ = tokens.bump();
                        continue;
                    }
                    if matches!(key, KEYWORD::Symbol(SYMBOL::CurlyC)) {
                        self.check_closing_brace(tokens, start_of_body, &token);
                        let _ = tokens.bump();
                        return Ok(body);
                    }
                    if matches!(key, KEYWORD::Symbol(SYMBOL::Semi)) {
                        let _ = tokens.bump();
                        continue;
                    }
                    let where_clause = matches!(key, KEYWORD::Keyword(BUILDIN::Where));
                    match &mut kind {
                        BodyKind::Routine(inquiries) if where_clause => {
                            self.parse_body_inquiry(tokens, &token, inquiries, &mut inquiry_targets)
                        }
                        BodyKind::Inquiry => self.parse_form_or_expression(tokens),
                        _ => self.parse_statement(tokens),
                    }
                    .and_then(|(nodes, needs_semicolon)| {
                        if !needs_semicolon && nodes.last().is_some_and(ends_in_value) {
                            self.reject_sign_behind_choice(tokens)?;
                        }
                        body.extend(nodes);
                        body.extend(self.collect_comments_before(tokens, |key| {
                            matches!(key, KEYWORD::Symbol(SYMBOL::Semi | SYMBOL::CurlyC))
                        })?);
                        if needs_semicolon {
                            self.consume_required_semicolon(tokens)?;
                        }
                        Ok(())
                    })
                    .map_err(|error| Self::advise_word(error, &token, tokens.after(start)))
                }
            };
            if let Err(error) = result {
                let detail = error.detail();
                if detail.fatal && !detail.quiet && detail.restart.is_none() {
                    let outer = self.unclosed_block(tokens, start_of_body, missing_close_message);
                    if outer.detail().restart.is_some() {
                        return Err(outer);
                    }
                }
                self.recover(tokens, start, error, false)?;
            }
            if tokens.token_position() == start.1 {
                let _ = tokens.bump();
            }
        }
    }

    /// A '-' or '+' behind the closing brace of a choice does not compute with
    /// its value.
    fn reject_sign_behind_choice(&self, tokens: &mut Elements) -> Result<(), ParseError> {
        self.skip_layout(tokens)?;
        if self.lookahead_binding_alternative(tokens).is_some() {
            return Ok(());
        }
        let Ok(sign) = tokens.curr(false) else {
            return Ok(());
        };
        if !matches!(
            sign.key(),
            KEYWORD::Symbol(SYMBOL::Minus | SYMBOL::Plus)
                | KEYWORD::Operator(OPERATOR::Abstract | OPERATOR::Add)
        ) {
            return Ok(());
        }
        let message = format!(
            "The '{}' starts a new statement, so the value in front of it is not used",
            sign.con().trim()
        );
        Err(ParseError::from_token(&sign, message)
            .with_help("write ';' in front of it if that value is not needed"))
    }

    fn parse_body_inquiry(
        &self,
        tokens: &mut Elements,
        token: &Element,
        inquiries: &mut Vec<AstNode>,
        targets: &mut HashSet<String>,
    ) -> Result<(Vec<AstNode>, bool), ParseError> {
        for inquiry in self.parse_optional_inquiry_clause(tokens)? {
            let target = match &inquiry {
                AstNode::Inquiry { target, .. } => target.duplicate_key(),
                _ => String::new(),
            };
            if !targets.insert(canonical_identifier_key(&target)) {
                return Err(ParseError::from_token(
                    token,
                    format!("Duplicate inquiry clause for '{target}'"),
                ));
            }
            inquiries.push(inquiry);
        }
        Ok((Vec::new(), false))
    }

    /// Parses a declaration that may stand at the file root and in a body.
    pub(super) fn parse_declaration(
        &self,
        tokens: &mut Elements,
        key: &KEYWORD,
    ) -> Result<Option<Vec<AstNode>>, ParseError> {
        if self.lookahead_binding_alternative(tokens).is_some() {
            return self.parse_binding_alternative_decl(tokens).map(Some);
        }
        let KEYWORD::Keyword(keyword) = key else {
            return Ok(None);
        };
        let one = |node: AstNode| Some(vec![node]);
        match keyword {
            BUILDIN::Var => self.parse_var_decl(tokens).map(Some),
            BUILDIN::Con => self.parse_con_decl(tokens).map(Some),
            BUILDIN::Lab => self.parse_lab_decl(tokens).map(Some),
            BUILDIN::Use => self.parse_use_decl(tokens).map(Some),
            BUILDIN::Typ => self.parse_type_decl(tokens).map(Some),
            BUILDIN::Seg => self.parse_seg_decl(tokens).map(one),
            BUILDIN::Std if self.lookahead_is_std_decl(tokens) => {
                self.parse_std_decl(tokens).map(one)
            }
            BUILDIN::Ali => self.parse_alias_decl(tokens).map(one),
            BUILDIN::Def => self.parse_def_decl(tokens).map(one),
            BUILDIN::Fun | BUILDIN::Pro if self.lookahead_is_unnamed_routine(tokens) => Ok(None),
            BUILDIN::Fun => self.parse_fun_decl(tokens).map(one),
            BUILDIN::Log => self.parse_log_decl(tokens).map(one),
            BUILDIN::Pro => self.parse_pro_decl(tokens).map(one),
            _ => Ok(None),
        }
    }

    /// Whether 'fun' or 'pro' starts a routine value: its parameters have types
    /// and are followed by a type, captures or a body and not by a name.
    fn lookahead_is_unnamed_routine(&self, tokens: &Elements) -> bool {
        let mut rest = tokens
            .next_slice()
            .iter()
            .filter_map(significant)
            .map(|token| token.key());
        if !matches!(rest.next(), Some(KEYWORD::Symbol(SYMBOL::RoundO))) {
            return false;
        }
        let mut depth = 1usize;
        let mut names = false;
        let mut types = false;
        while depth > 0 {
            match rest.next() {
                Some(KEYWORD::Symbol(SYMBOL::Colon)) => types = true,
                Some(KEYWORD::Identifier) => names = true,
                Some(KEYWORD::Symbol(SYMBOL::RoundO)) => depth += 1,
                Some(KEYWORD::Symbol(SYMBOL::RoundC)) => depth -= 1,
                Some(_) => {}
                None => return false,
            }
        }
        (types || !names)
            && matches!(
                rest.next(),
                Some(
                    KEYWORD::Symbol(SYMBOL::Colon | SYMBOL::SquarO | SYMBOL::CurlyO)
                        | KEYWORD::Operator(OPERATOR::Flow)
                )
            )
    }

    /// Whether 'if' or 'when' chooses between values: its first arm has '->'.
    fn lookahead_is_arrow_choice(&self, tokens: &Elements) -> bool {
        if !self.lookahead_is_match_expression(tokens) {
            return false;
        }
        let mut depth = 0usize;
        let mut arms = false;
        for token in tokens.next_slice().iter().filter_map(significant) {
            match token.key() {
                KEYWORD::Symbol(SYMBOL::CurlyO) if depth == 0 && !arms => arms = true,
                KEYWORD::Operator(OPERATOR::Flow2) if depth == 0 && arms => return true,
                KEYWORD::Symbol(SYMBOL::Semi | SYMBOL::CurlyC) if depth == 0 => return false,
                KEYWORD::Symbol(SYMBOL::RoundO | SYMBOL::SquarO | SYMBOL::CurlyO) => depth += 1,
                KEYWORD::Symbol(SYMBOL::RoundC | SYMBOL::SquarC | SYMBOL::CurlyC) => {
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
        false
    }

    /// Parses one statement without its semicolon, and tells if it needs one.
    pub(super) fn parse_statement(
        &self,
        tokens: &mut Elements,
    ) -> Result<(Vec<AstNode>, bool), ParseError> {
        let token = tokens.curr(false)?;
        Self::reject_illegal_token(&token)?;
        if let Some(parsed) = self.parse_statement_form(tokens, &token)? {
            return Ok(parsed);
        }
        self.parse_action(tokens, &token)
            .map(|node| (vec![node], true))
    }

    /// Parses the statement of an inquiry or behind '=>', where a call may be
    /// the start of a longer expression.
    pub(super) fn parse_form_or_expression(
        &self,
        tokens: &mut Elements,
    ) -> Result<(Vec<AstNode>, bool), ParseError> {
        let token = tokens.curr(false)?;
        if let Some(parsed) = self.parse_statement_form(tokens, &token)? {
            return Ok(parsed);
        }
        let key = token.key();
        if (Self::token_can_be_logical_name(&key)
            || key.is_textual_literal()
            || matches!(key, KEYWORD::Symbol(SYMBOL::Star))
            || self.peek_is_deref_bracket(tokens))
            && self.lookahead_is_assignment(tokens)
        {
            return Ok((vec![self.parse_assignment_stmt(tokens)?], true));
        }
        Ok((vec![self.parse_logical_expression(tokens)?], true))
    }

    /// Parses a declaration, a block or a statement that a keyword starts.
    pub(super) fn parse_statement_form(
        &self,
        tokens: &mut Elements,
        token: &Element,
    ) -> Result<Option<(Vec<AstNode>, bool)>, ParseError> {
        let key = token.key();
        if let Some(nodes) = self.parse_declaration(tokens, &key)? {
            return Ok(Some((nodes, true)));
        }
        if self.lookahead_is_arrow_choice(tokens) {
            return Ok(None);
        }
        if let KEYWORD::Keyword(keyword) = &key {
            let simple = match keyword {
                BUILDIN::Return => Some(self.parse_return_stmt(tokens)?),
                BUILDIN::Break => Some(self.parse_break_stmt(tokens)?),
                BUILDIN::Yield => Some(self.parse_yield_stmt(tokens)?),
                BUILDIN::Dfr => Some(self.parse_dfr_stmt(tokens)?),
                BUILDIN::Edf => Some(self.parse_edf_stmt(tokens)?),
                BUILDIN::Panic | BUILDIN::Report | BUILDIN::Check | BUILDIN::Assert => {
                    Some(self.parse_builtin_call_stmt(tokens, usize::MAX)?)
                }
                _ => None,
            };
            if let Some(node) = simple {
                return Ok(Some((vec![node], true)));
            }
            let block = match keyword {
                BUILDIN::When => Some(self.parse_when_stmt(tokens)?),
                BUILDIN::If => Some(self.parse_if_stmt(tokens)?),
                BUILDIN::Select => Some(self.parse_select_stmt(tokens)?),
                BUILDIN::While | BUILDIN::Loop | BUILDIN::For | BUILDIN::Each => {
                    Some(self.parse_loop_stmt(tokens)?)
                }
                _ => None,
            };
            if let Some(node) = block {
                return Ok(Some((vec![node], false)));
            }
        }
        if matches!(key, KEYWORD::Symbol(SYMBOL::CurlyO)) {
            return Ok(Some((vec![self.parse_block_stmt(tokens)?], false)));
        }
        Ok(None)
    }

    /// Parses an assignment, a call or another expression.
    fn parse_action(&self, tokens: &mut Elements, token: &Element) -> Result<AstNode, ParseError> {
        let key = token.key();
        let place = Self::token_can_be_logical_name(&key)
            || key.is_textual_literal()
            || matches!(key, KEYWORD::Symbol(SYMBOL::Star))
            || self.peek_is_deref_bracket(tokens);
        if place
            && self.lookahead_is_assignment(tokens)
            && !self.lookahead_has_top_level_pipe(tokens)
        {
            return self.parse_assignment_stmt(tokens);
        }
        let value = self.parse_logical_expression(tokens)?;
        self.skip_layout(tokens)?;
        if let Ok(next) = tokens.curr(false) {
            let key = next.key();
            if matches!(key, KEYWORD::Symbol(SYMBOL::Equal))
                || self.compound_assignment_op(&key).is_some()
            {
                return Err(ParseError::from_token(
                    token,
                    "This value is not a place that can be assigned".to_string(),
                )
                .with_help("assign to a variable, a field or an element"));
            }
        }
        Ok(value)
    }

    /// The error for a statement that ends without a semicolon in front of
    /// the given token.
    pub(super) fn missing_semicolon(&self, tokens: &Elements, next: &Element) -> ParseError {
        let message = "Expected ';' to terminate statement".to_string();
        let key = next.key();
        let last_row = tokens
            .before()
            .iter()
            .rev()
            .find_map(significant)
            .map_or(0, |last| token_end(last).0);
        if key.is_void() || key.is_comment() || next.loc().row() > last_row {
            let mut error = ParseError::at_end(message);
            error.detail_mut().resumes = true;
            return error;
        }
        let error = ParseError::from_token(next, message);
        if matches!(key, KEYWORD::Symbol(SYMBOL::Comma)) && Self::follows_field(tokens) {
            return error.with_help(
                "a '{' opens a block here; give the record a name first, as in 'var value: Type = { ... };'",
            );
        }
        error
    }

    /// Whether the block that the tokens before are in starts like a record
    /// literal, with a name and a '='.
    fn follows_field(tokens: &Elements) -> bool {
        let mut inside = Vec::new();
        for token in tokens
            .before()
            .iter()
            .rev()
            .filter_map(significant)
            .take(64)
        {
            if matches!(token.key(), KEYWORD::Symbol(SYMBOL::CurlyO)) {
                break;
            }
            inside.push(token);
        }
        let mut first = inside.iter().rev();
        first.next().is_some_and(|name| name.key().is_ident())
            && first
                .next()
                .is_some_and(|equal| matches!(equal.key(), KEYWORD::Symbol(SYMBOL::Equal)))
    }

    /// Adds advice for a statement that starts with a word of another language.
    /// The rest of the tokens begins with that word.
    pub(super) fn advise_word(
        error: ParseError,
        start: &Element,
        rest: &[Con<Element>],
    ) -> ParseError {
        let Some(advice) = foreign_word_advice(start.con().trim()) else {
            return error;
        };
        let used_as_name = rest
            .iter()
            .skip(1)
            .find_map(significant)
            .is_some_and(|next| {
                next.key().is_operator()
                    || matches!(
                        next.key(),
                        KEYWORD::Symbol(
                            SYMBOL::Equal | SYMBOL::Dot | SYMBOL::Semi | SYMBOL::SquarO
                        )
                    )
            });
        if !start.key().is_ident() || used_as_name {
            return error;
        }
        error.with_help(advice)
    }

    /// Reports a literal that a choice between values lists twice.
    pub(super) fn note_case(
        &self,
        tokens: &Elements,
        seen: &mut HashMap<String, Element>,
        value: &AstNode,
        token: &Element,
    ) {
        let key = match value {
            AstNode::Literal(literal) => format!("{literal:?}"),
            AstNode::UnaryOp {
                op: UnaryOperator::Neg,
                operand,
                ..
            } => match operand.as_ref() {
                AstNode::Literal(literal) => format!("-{literal:?}"),
                _ => return,
            },
            _ => return,
        };
        let Some(first) = seen.insert(key, token.clone()) else {
            return;
        };
        let error = ParseError::from_token(
            token,
            "Duplicate case: an earlier case has the same value".to_string(),
        );
        self.record(
            tokens,
            error.with_first(&first, "the first case with this value"),
        );
    }

    /// Refuses an option that a list names twice or that excludes an earlier
    /// one. Clauses may be repeated.
    pub(super) fn check_option(
        seen: &mut Vec<(String, Element)>,
        token: &Element,
        subject: &str,
    ) -> Result<(), ParseError> {
        let name = match token.con().trim() {
            "+" => "exp",
            "-" => "hid",
            "req" | "ens" | "inv" => return Ok(()),
            other => other,
        }
        .to_string();
        for (other, first) in seen.iter() {
            let message = if *other == name {
                format!("Duplicate {subject} option '{name}'")
            } else if matches!(
                (other.as_str(), name.as_str()),
                ("exp", "hid") | ("hid", "exp")
            ) {
                format!("Conflicting {subject} options '{other}' and '{name}'")
            } else {
                continue;
            };
            return Err(ParseError::from_token(token, message).with_first(first, "the first one"));
        }
        seen.push((name, token.clone()));
        Ok(())
    }
}
