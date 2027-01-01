use crate::lexer::stage0;
use crate::point;
use crate::{LexerError, Vod};
use std::fmt;

use crate::token::{
    buildin::BUILDIN, comment::COMMENT, literal::LITERAL, symbol::SYMBOL, void::VOID,
};
use crate::token::{help::*, KEYWORD, KEYWORD::*};

// Stage 1 owns first-pass token classification only.
// It converts raw characters into the initial token families before later
// folding and numeric disambiguation refine the stream.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Element {
    key: KEYWORD,
    loc: point::Location,
    con: String,
}

impl std::default::Default for Element {
    fn default() -> Self {
        Self {
            key: KEYWORD::Void(VOID::EndFile),
            loc: point::Location::default(),
            con: String::new(),
        }
    }
}

impl fmt::Display for Element {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}\t{}  {}", self.loc, self.key, self.con)
    }
}

/// The message for a character that starts no token.
fn unknown_character(character: char) -> String {
    match character {
        '“' | '”' | '„' | '«' | '»' => {
            format!("'{character}' is not a recognized character: text stands between '\"' quotes")
        }
        '‘' | '’' | '‚' => {
            format!("'{character}' is not a recognized character: raw text stands between ''' quotes")
        }
        _ if character.is_alphabetic() => format!(
            "'{character}' is not a recognized character: names consist of ASCII letters, digits and '_'"
        ),
        '\u{a0}' | '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202f}' | '\u{feff}' => {
            invisible(character)
        }
        _ if character.is_control() || character.is_whitespace() => invisible(character),
        _ => format!("'{character}' is not a recognized character"),
    }
}

fn invisible(character: char) -> String {
    format!(
        "the invisible character U+{:04X} is not a recognized character",
        u32::from(character)
    )
}

impl Element {
    pub fn init(key: KEYWORD, loc: point::Location, con: String) -> Self {
        Self { key, loc, con }
    }
    pub fn key(&self) -> &KEYWORD {
        &self.key
    }
    pub fn set_key(&mut self, k: KEYWORD) {
        self.key = k;
    }
    pub fn loc(&self) -> &point::Location {
        &self.loc
    }
    pub fn set_loc(&mut self, l: point::Location) {
        self.loc = l;
    }
    pub fn con(&self) -> &String {
        &self.con
    }
    pub fn set_con(&mut self, c: String) {
        self.con = c;
    }

    pub fn into_parts(self) -> (KEYWORD, point::Location, String) {
        (self.key, self.loc, self.con)
    }

    pub fn append(&mut self, other: &Element) {
        self.con.push_str(&other.con);
        self.loc.longer(&other.loc.len())
    }

    pub fn analyze(&mut self, code: &mut stage0::Elements) -> Vod {
        let ch = code.curr_char()?;
        if ch == '/' && matches!(code.peek_char(0)?, '/' | '*') {
            self.slash_comment(code)?;
        } else if ch == stage0::SOURCE_BOUNDARY_CHAR {
            self.boundary(code)?;
        } else if ch == '`' {
            self.backtick_comment(code)?;
        } else if is_eof(&ch) {
            self.endfile(code)?;
        } else if is_eol(&ch) {
            self.endline(code)?;
        } else if is_space(&ch) {
            self.space(code)?;
        } else if ch == '"' || ch == '\'' {
            self.encap(code)?;
        } else if is_digit(&ch) {
            self.digit(code)?;
        } else if is_symbol(&ch) {
            self.symbol(code)?;
        } else if is_alpha(&ch) {
            self.alpha(code)?;
        } else {
            let (character, location) = code.curr()?;
            return Err(LexerError::new(
                unknown_character(stage0::source_char(character)),
                Some(location),
            ));
        }
        Ok(())
    }

    //checking
    pub fn slash_comment(&mut self, code: &mut stage0::Elements) -> Vod {
        self.con.push(code.curr_char()?);
        self.bump(code)?;
        let ch = code.curr_char()?;
        if ch == '/' {
            while !is_eol(&code.peek_char(0)?) {
                let next = code.peek_char(0)?;
                if is_eof(&next) || next == stage0::SOURCE_BOUNDARY_CHAR {
                    break;
                };
                self.bump(code)?;
            }
            self.set_key(Comment(COMMENT::SlashLine));
            return Ok(());
        }
        if ch == '*' {
            let first = code.peek_char(0)?;
            if is_eof(&first) {
                return Err(LexerError::new(
                    "unterminated block comment: '/*' has no matching '*/'",
                    Some(self.loc.clone()),
                ));
            }
            if first == stage0::SOURCE_BOUNDARY_CHAR {
                self.set_key(Illegal);
                return Ok(());
            }
            self.bump(code)?;
            while !(code.curr_char()? == '*' && code.peek_char(0)? == '/') {
                let next = code.peek_char(0)?;
                if is_eof(&next) {
                    return Err(LexerError::new(
                        "unterminated block comment: '/*' has no matching '*/'",
                        Some(self.loc.clone()),
                    ));
                };
                if next == stage0::SOURCE_BOUNDARY_CHAR {
                    self.set_key(Illegal);
                    return Ok(());
                };
                self.bump(code)?;
            }
            self.bump(code)?;
            self.set_key(Comment(COMMENT::SlashBlock));
            return Ok(());
        }
        self.set_key(Void(VOID::Space));
        self.set_con(" ".to_string());
        Ok(())
    }

    pub fn boundary(&mut self, code: &mut stage0::Elements) -> Vod {
        self.push(code)?;
        self.set_key(Void(VOID::Boundary));
        self.set_con(String::new());
        Ok(())
    }

    pub fn backtick_comment(&mut self, code: &mut stage0::Elements) -> Vod {
        self.push(code)?;
        loop {
            let next = code.peek_char(0)?;
            if next == '`' {
                break;
            }
            if next == '\0' || next == stage0::SOURCE_BOUNDARY_CHAR {
                self.set_key(Illegal);
                return Ok(());
            }
            self.bump(code)?;
        }
        self.bump(code)?;
        self.set_key(self.classify_backtick_comment());
        Ok(())
    }

    fn classify_backtick_comment(&self) -> KEYWORD {
        if self.con.starts_with("`[doc]") {
            Comment(COMMENT::Doc)
        } else {
            Comment(COMMENT::Backtick)
        }
    }

    pub fn endfile(&mut self, _code: &mut stage0::Elements) -> Vod {
        self.key = Void(VOID::EndFile);
        self.con = '\0'.to_string();
        Ok(())
    }

    pub fn endline(&mut self, code: &mut stage0::Elements) -> Vod {
        self.push(code)?;
        self.key = Void(VOID::EndLine);
        loop {
            let next = code.peek_char(0)?;
            if !is_eol(&next) && !is_space(&next) {
                break;
            }
            self.bump(code)?;
        }
        self.con = " ".to_string();
        Ok(())
    }

    pub fn space(&mut self, code: &mut stage0::Elements) -> Vod {
        self.push(code)?;
        while is_space(&code.peek_char(0)?) {
            self.bump(code)?;
        }
        if is_eol(&code.peek_char(0)?) {
            self.bump(code)?;
            self.endline(code)?;
            return Ok(());
        }
        self.key = Void(VOID::Space);
        self.con = " ".to_string();
        Ok(())
    }

    pub fn digit(&mut self, code: &mut stage0::Elements) -> Vod {
        if code.curr_char()? == '0'
            && matches!(code.peek_char(0)?, 'x' | 'X' | 'o' | 'O' | 'b' | 'B')
        {
            self.push(code)?;
            match code.peek_char(0)? {
                'x' | 'X' => {
                    self.bump(code)?;
                    self.scan_prefixed_numeric(code, LITERAL::Hexadecimal, |ch| {
                        ch.is_ascii_digit() || matches!(ch, 'a'..='f' | 'A'..='F')
                    })?;
                }
                'o' | 'O' => {
                    self.bump(code)?;
                    self.scan_prefixed_numeric(code, LITERAL::Octal, |ch| matches!(ch, '0'..='7'))?;
                }
                'b' | 'B' => {
                    self.bump(code)?;
                    self.scan_prefixed_numeric(code, LITERAL::Binary, |ch| {
                        matches!(ch, '0' | '1')
                    })?;
                }
                _ => {}
            }
        } else {
            self.push(code)?;
            self.key = Literal(LITERAL::Decimal);
            self.scan_decimal_digits(code)?;
        }
        Ok(())
    }

    fn scan_decimal_digits(&mut self, code: &mut stage0::Elements) -> Vod {
        let mut prev_underscore = false;
        let mut invalid = false;

        loop {
            let next = code.peek_char(0)?;
            if !is_digit(&next) && next != '_' {
                break;
            }
            self.bump(code)?;
            if next == '_' {
                if prev_underscore {
                    invalid = true;
                }
                prev_underscore = true;
            } else {
                prev_underscore = false;
            }
        }

        if prev_underscore {
            invalid = true;
        }

        if invalid {
            self.key = Illegal;
        }

        Ok(())
    }

    fn scan_prefixed_numeric<F>(
        &mut self,
        code: &mut stage0::Elements,
        kind: LITERAL,
        valid_digit: F,
    ) -> Vod
    where
        F: Fn(char) -> bool,
    {
        self.key = Literal(kind);

        let mut saw_digit = false;
        let mut prev_underscore = false;
        let mut invalid = false;

        loop {
            let next = code.peek_char(0)?;
            if is_eof(&next)
                || is_eol(&next)
                || is_space(&next)
                || next == stage0::SOURCE_BOUNDARY_CHAR
                || is_symbol(&next)
            {
                break;
            }

            if !(next.is_ascii_alphanumeric() || next == '_') {
                break;
            }

            self.bump(code)?;
            let current = next;

            if current == '_' {
                if !saw_digit || prev_underscore {
                    invalid = true;
                }
                prev_underscore = true;
                continue;
            }

            if valid_digit(current) {
                saw_digit = true;
                prev_underscore = false;
            } else {
                invalid = true;
                prev_underscore = false;
            }
        }

        if !saw_digit || prev_underscore {
            invalid = true;
        }

        if invalid {
            self.key = Illegal;
        }

        Ok(())
    }

    pub fn encap(&mut self, code: &mut stage0::Elements) -> Vod {
        let litsym = code.curr_char()?;
        if litsym == '\'' {
            self.key = Literal(LITERAL::RawQuoted);
            self.scan_raw_quoted(code)?;
        } else {
            self.key = Literal(LITERAL::CookedQuoted);
            self.scan_cooked_quoted(code)?;
        }
        Ok(())
    }

    fn scan_raw_quoted(&mut self, code: &mut stage0::Elements) -> Vod {
        self.push(code)?;

        loop {
            let next = code.peek_char(0)?;
            if next == '\0' || next == stage0::SOURCE_BOUNDARY_CHAR {
                self.key = Illegal;
                return Ok(());
            }

            self.bump(code)?;
            if next == '\'' {
                return Ok(());
            }
        }
    }

    fn scan_cooked_quoted(&mut self, code: &mut stage0::Elements) -> Vod {
        self.push(code)?;

        loop {
            let next = code.peek_char(0)?;
            if next == '\0' || next == stage0::SOURCE_BOUNDARY_CHAR {
                self.key = Illegal;
                return Ok(());
            }

            self.bump(code)?;
            if next == '\\' {
                let escaped = code.peek_char(0)?;
                if escaped == '\0' || escaped == stage0::SOURCE_BOUNDARY_CHAR {
                    self.key = Illegal;
                    return Ok(());
                }
                self.bump(code)?;
                continue;
            }

            if next == '"' {
                return Ok(());
            }
        }
    }

    pub fn symbol(&mut self, code: &mut stage0::Elements) -> Vod {
        self.push(code)?;
        self.key = match code.curr_char()? {
            '{' => Symbol(SYMBOL::CurlyO),
            '}' => Symbol(SYMBOL::CurlyC),
            '[' => Symbol(SYMBOL::SquarO),
            ']' => Symbol(SYMBOL::SquarC),
            '(' => Symbol(SYMBOL::RoundO),
            ')' => Symbol(SYMBOL::RoundC),
            '<' => Symbol(SYMBOL::AngleO),
            '>' => Symbol(SYMBOL::AngleC),
            ';' => Symbol(SYMBOL::Semi),
            '\\' => Symbol(SYMBOL::Escape),
            '.' => Symbol(SYMBOL::Dot),
            ',' => Symbol(SYMBOL::Comma),
            ':' => Symbol(SYMBOL::Colon),
            '|' => Symbol(SYMBOL::Pipe),
            '=' => Symbol(SYMBOL::Equal),
            '+' => Symbol(SYMBOL::Plus),
            '-' => Symbol(SYMBOL::Minus),
            '*' => Symbol(SYMBOL::Star),
            '~' => Symbol(SYMBOL::Home),
            '/' => Symbol(SYMBOL::Root),
            '%' => Symbol(SYMBOL::Percent),
            '^' => Symbol(SYMBOL::Carret),
            '?' => Symbol(SYMBOL::Query),
            '!' => Symbol(SYMBOL::Bang),
            '&' => Symbol(SYMBOL::And),
            '@' => Symbol(SYMBOL::At),
            '$' => Symbol(SYMBOL::Dollar),
            _ => Illegal,
        };
        Ok(())
    }

    pub fn alpha(&mut self, code: &mut stage0::Elements) -> Vod {
        self.push(code)?;
        loop {
            let next = code.peek_char(0)?;
            if !is_alpha(&next) && !is_digit(&next) {
                break;
            }
            self.bump(code)?;
        }
        if self.con().contains("__") {
            self.set_key(Illegal);
            return Ok(());
        }
        match self.con().as_str() {
            "use" => self.set_key(Keyword(BUILDIN::Use)),
            "def" => self.set_key(Keyword(BUILDIN::Def)),
            "seg" => self.set_key(Keyword(BUILDIN::Seg)),
            "var" => self.set_key(Keyword(BUILDIN::Var)),
            "log" => self.set_key(Keyword(BUILDIN::Log)),
            "thm" => self.set_key(Keyword(BUILDIN::Thm)),
            "prf" => self.set_key(Keyword(BUILDIN::Prf)),
            "all" => self.set_key(Keyword(BUILDIN::All)),
            "exi" => self.set_key(Keyword(BUILDIN::Exi)),
            "con" => self.set_key(Keyword(BUILDIN::Con)),
            "fun" => self.set_key(Keyword(BUILDIN::Fun)),
            "pro" => self.set_key(Keyword(BUILDIN::Pro)),
            "typ" => self.set_key(Keyword(BUILDIN::Typ)),
            "std" => self.set_key(Keyword(BUILDIN::Std)),
            "ali" => self.set_key(Keyword(BUILDIN::Ali)),
            "lab" => self.set_key(Keyword(BUILDIN::Lab)),
            "not" => self.set_key(Keyword(BUILDIN::Not)),
            "or" => self.set_key(Keyword(BUILDIN::Or)),
            "xor" => self.set_key(Keyword(BUILDIN::Xor)),
            "and" => self.set_key(Keyword(BUILDIN::And)),
            "nand" => self.set_key(Keyword(BUILDIN::Nand)),
            "as" => self.set_key(Keyword(BUILDIN::As)),
            "if" => self.set_key(Keyword(BUILDIN::If)),
            "else" => self.set_key(Keyword(BUILDIN::Else)),
            "while" => self.set_key(Keyword(BUILDIN::While)),
            "when" => self.set_key(Keyword(BUILDIN::When)),
            "loop" => self.set_key(Keyword(BUILDIN::Loop)),
            "is" => self.set_key(Keyword(BUILDIN::Is)),
            "has" => self.set_key(Keyword(BUILDIN::Has)),
            "in" => self.set_key(Keyword(BUILDIN::In)),
            "on" => self.set_key(Keyword(BUILDIN::On)),
            "of" => self.set_key(Keyword(BUILDIN::Of)),
            "case" => self.set_key(Keyword(BUILDIN::Case)),
            "this" => self.set_key(Keyword(BUILDIN::This)),
            "self" => self.set_key(Keyword(BUILDIN::Selfi)),
            "break" => self.set_key(Keyword(BUILDIN::Break)),
            "return" => self.set_key(Keyword(BUILDIN::Return)),
            "yield" => self.set_key(Keyword(BUILDIN::Yield)),
            "dfr" => self.set_key(Keyword(BUILDIN::Dfr)),
            "edf" => self.set_key(Keyword(BUILDIN::Edf)),
            "panic" => self.set_key(Keyword(BUILDIN::Panic)),
            "report" => self.set_key(Keyword(BUILDIN::Report)),
            "check" => self.set_key(Keyword(BUILDIN::Check)),
            "assert" => self.set_key(Keyword(BUILDIN::Assert)),
            "where" => self.set_key(Keyword(BUILDIN::Where)),
            "true" => self.set_key(Keyword(BUILDIN::True)),
            "false" => self.set_key(Keyword(BUILDIN::False)),
            "each" => self.set_key(Keyword(BUILDIN::Each)),
            "for" => self.set_key(Keyword(BUILDIN::For)),
            "do" => self.set_key(Keyword(BUILDIN::Do)),
            "async" => self.set_key(Keyword(BUILDIN::Async)),
            "await" => self.set_key(Keyword(BUILDIN::Await)),
            "select" => self.set_key(Keyword(BUILDIN::Select)),
            "get" => self.set_key(Keyword(BUILDIN::Get)),
            "nor" => self.set_key(Keyword(BUILDIN::Nor)),
            "at" => self.set_key(Keyword(BUILDIN::At)),
            _ => self.set_key(Identifier),
        }
        Ok(())
    }

    pub fn push(&mut self, code: &mut stage0::Elements) -> Vod {
        self.con.push(stage0::source_char(code.curr_char()?));
        Ok(())
    }

    pub fn bump(&mut self, code: &mut stage0::Elements) -> Vod {
        code.bump_void();
        self.loc.set_len(self.loc.len() + 1);
        self.con.push(stage0::source_char(code.curr_char()?));
        Ok(())
    }
}
