//! The outline of a source: what its declarations are called, which names they
//! use, and where the bodies are that can be left out.
//!
//! An outline is found without parsing. Where it is unsure it takes a
//! declaration as a whole, so that any change to it counts.

mod plan;
mod scan;

use scan::{tokens, Kind, Token};

pub use plan::{BodyFacts, BodyPlan, SeenSource, SourceKey, SourcePlan};
pub use scan::Place;

/// A name as the resolver compares it, by its hash.
pub type NameKey = u64;

/// A part of a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: Place,
    pub end: Place,
}

/// One declaration at the root of a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclOutline {
    /// From its first to its last character.
    pub span: Span,
    /// A hash of all characters in between.
    pub text: u64,
    /// The names under which others can reach the declaration.
    pub names: Vec<NameKey>,
    /// Where the name of a routine with a separate body stands.
    pub name_place: Option<Place>,
    /// The names that the declaration uses, without those in a separate body.
    pub uses: Vec<NameKey>,
    /// A hash of the declaration without a separate body.
    pub surface: u64,
    /// The body, for a routine that others know by its header alone.
    pub body: Option<Span>,
    /// The names that a separate body uses.
    pub body_uses: Vec<NameKey>,
    /// A hash of a separate body.
    pub body_text: u64,
    /// Whether the declaration states, promises or proves something.
    pub proves: bool,
    /// Whether it names a promise such as `no_alloc`.
    pub promises: bool,
    /// Whether callers owe the declaration a proof.
    pub requires: bool,
    /// Whether it is a standard, whose laws its types have to prove.
    pub standard: bool,
}

/// The declarations of one source in order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceOutline {
    pub decls: Vec<DeclOutline>,
}

const HASH_START: u64 = 0xcbf2_9ce4_8422_2325;

/// Adds `bytes` to a running hash.
pub fn hash_bytes(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The hash of `bytes` alone.
pub fn hash_of(bytes: &[u8]) -> u64 {
    hash_bytes(HASH_START, bytes)
}

/// The hash of characters, each at once.
fn hash_chars(chars: &[char]) -> u64 {
    chars.iter().fold(HASH_START, |hash, &one| {
        (hash ^ u64::from(one)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The key of a name.
pub fn name_key(name: &str) -> NameKey {
    hash_of(fol_types::canonical_identifier_key(name).as_bytes())
}

/// Options that state something about a declaration or a loop, as `req = x`.
const STATED: [&str; 4] = ["req", "ens", "inv", "dec"];

/// Words of headers whose routines are told apart by what their bodies do.
const BODY_WORDS: [&str; 5] = ["chn", "mux", "evt", "rel", "any"];

/// Finds the outline of `chars`, or nothing when the text is not well formed.
pub fn outline(chars: &[char]) -> Option<SourceOutline> {
    let tokens = tokens(chars)?;
    let mut decls = Vec::new();
    let mut rest = tokens.as_slice();
    while !rest.is_empty() {
        let end = decl_end(rest)?;
        let (decl, tail) = rest.split_at(end);
        if !matches!(decl, [only] if only.kind == Kind::Symbol(';')) {
            decls.push(
                Outliner {
                    chars,
                    tokens: decl,
                }
                .outline(),
            );
        }
        rest = tail;
    }
    Some(SourceOutline { decls })
}

/// How many tokens the first declaration has, with its semicolon.
fn decl_end(tokens: &[Token]) -> Option<usize> {
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        match token.kind {
            Kind::Symbol('(' | '[' | '{') => depth += 1,
            Kind::Symbol(')' | ']' | '}') => depth = depth.checked_sub(1)?,
            Kind::Symbol(';') if depth == 0 => return Some(at + 1),
            _ => {}
        }
    }
    None
}

struct Outliner<'a> {
    chars: &'a [char],
    tokens: &'a [Token],
}

/// The parts of a routine whose body stands apart.
struct Routine {
    name: usize,
    /// The names of the receiver's type.
    receiver: Vec<NameKey>,
    /// The tokens of the body with its braces.
    body: std::ops::Range<usize>,
}

impl Outliner<'_> {
    fn text(&self, token: &Token) -> String {
        self.chars[token.start.at..token.end.at].iter().collect()
    }

    fn is_word(&self, at: usize, words: &[&str]) -> bool {
        let token = self.tokens.get(at);
        token.is_some_and(|token| {
            token.kind == Kind::Word && words.contains(&self.text(token).as_str())
        })
    }

    /// Whether one of `options` is given a value in a list of options.
    fn states(&self, options: &[&str]) -> bool {
        let mut open = Vec::new();
        for at in 0..self.tokens.len() {
            match self.symbol(at) {
                Some(symbol @ ('(' | '[' | '{')) => open.push(symbol),
                Some(')' | ']' | '}') => _ = open.pop(),
                None if open.last() == Some(&'[')
                    && self.symbol(at + 1) == Some('=')
                    && self.is_word(at, options) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn has_word(&self, words: &[&str]) -> bool {
        (0..self.tokens.len()).any(|at| self.is_word(at, words))
    }

    fn proves(&self) -> bool {
        let ghost = self.symbol(1) == Some('[')
            && (2..self.after_group(1)).any(|at| self.is_word(at, &["gho"]));
        ghost || self.states(&STATED) || self.has_word(&["thm"])
    }

    fn symbol(&self, at: usize) -> Option<char> {
        match self.tokens.get(at)?.kind {
            Kind::Symbol(symbol) => Some(symbol),
            _ => None,
        }
    }

    /// The token behind the group that `at` opens, or `at` for another token.
    fn after_group(&self, at: usize) -> usize {
        let mut depth = 0usize;
        for next in at..self.tokens.len() {
            match self.symbol(next) {
                Some('(' | '[' | '{') => depth += 1,
                Some(')' | ']' | '}') => {
                    depth -= 1;
                    if depth == 0 {
                        return next + 1;
                    }
                }
                _ if depth == 0 => return next,
                _ => {}
            }
        }
        self.tokens.len()
    }

    fn uses(&self, tokens: &[Token]) -> Vec<NameKey> {
        let words = tokens.iter().filter(|token| token.kind == Kind::Word);
        let mut uses: Vec<_> = words.map(|word| name_key(&self.text(word))).collect();
        uses.sort_unstable();
        uses.dedup();
        uses
    }

    fn hash(&self, hash: u64, tokens: &[Token]) -> u64 {
        tokens.iter().fold(hash, |hash, token| {
            hash_bytes(hash_bytes(hash, self.text(token).as_bytes()), b"\n")
        })
    }

    fn outline(&self) -> DeclOutline {
        let promises = self.has_word(&crate::ast::Promise::ALL.map(crate::ast::Promise::word));
        let proves = promises || self.proves();
        let requires = self.states(&["req"]);
        let (first, last) = (self.tokens[0], self.tokens[self.tokens.len() - 1]);
        let span = Span {
            start: first.start,
            end: last.end,
        };
        let text = hash_chars(&self.chars[first.start.at..last.end.at]);
        if let Some(routine) = self.routine().filter(|_| !proves) {
            let (header, rest) = self.tokens.split_at(routine.body.start);
            let (body, tail) = rest.split_at(routine.body.len());
            let mut names = routine.receiver;
            names.push(name_key(&self.text(&self.tokens[routine.name])));
            return DeclOutline {
                span,
                text,
                names,
                name_place: Some(self.tokens[routine.name].start),
                uses: self.uses(header),
                surface: self.hash(self.hash(HASH_START, header), tail),
                body: Some(Span {
                    start: body[0].end,
                    end: body[body.len() - 1].start,
                }),
                body_uses: self.uses(body),
                body_text: self.hash(HASH_START, body),
                proves,
                promises,
                requires,
                standard: false,
            };
        }
        let uses = self.uses(self.tokens);
        DeclOutline {
            span,
            text,
            names: self.declared_names().unwrap_or_else(|| uses.clone()),
            name_place: None,
            surface: self.hash(HASH_START, self.tokens),
            uses,
            body: None,
            body_uses: Vec::new(),
            body_text: 0,
            proves,
            promises,
            requires,
            standard: self.is_word(0, &["std"]),
        }
    }

    /// Reads `kind[options] Name` at the start of a declaration.
    fn declared_names(&self) -> Option<Vec<NameKey>> {
        const KINDS: [&str; 9] = [
            "typ", "ali", "var", "con", "lab", "use", "fun", "pro", "std",
        ];
        if !self.is_word(0, &KINDS) {
            return None;
        }
        let mut at = match self.symbol(1) {
            Some('[') => self.after_group(1),
            _ => 1,
        };
        let mut names = Vec::new();
        if self.symbol(at) == Some('(') {
            if !self.is_word(0, &["fun", "pro"]) {
                return None;
            }
            let behind = self.after_group(at);
            names = self.uses(&self.tokens[at..behind]);
            at = behind;
        }
        let name = self.tokens.get(at).filter(|name| name.kind == Kind::Word)?;
        matches!(self.symbol(at + 1), Some(':' | '=' | '(')).then(|| {
            names.push(name_key(&self.text(name)));
            names
        })
    }

    /// The parts of a plain `fun` or `pro`, whose callers need its header only.
    fn routine(&self) -> Option<Routine> {
        if !self.is_word(0, &["fun", "pro"]) {
            return None;
        }
        let mut at = match self.symbol(1) {
            Some('[') => self.after_group(1),
            _ => 1,
        };
        let mut receiver = Vec::new();
        if self.symbol(at) == Some('(') {
            let behind = self.after_group(at);
            let of_instance = (at..behind).any(|inner| {
                self.symbol(inner) == Some('[')
                    && (inner + 1..self.after_group(inner)).any(|word| {
                        self.tokens[word].kind == Kind::Word && !self.is_word(word, &["mut", "bor"])
                    })
            });
            if of_instance {
                return None;
            }
            receiver = self.uses(&self.tokens[at..behind]);
            at = behind;
        }
        let name = at;
        if self.tokens.get(name)?.kind != Kind::Word || self.symbol(name + 1) != Some('(') {
            return None;
        }
        at = self.after_group(name + 1);
        if self.symbol(at) != Some(':') {
            return None;
        }
        while self.symbol(at) != Some('=') {
            if at >= self.tokens.len() {
                return None;
            }
            at = self.after_group(at).max(at + 1);
        }
        let open = at + 1;
        if self.symbol(open) != Some('{') {
            return None;
        }
        let close = self.after_group(open);
        let ends = close + 1 == self.tokens.len();
        let told_by_body = (0..open).any(|word| self.is_word(word, &BODY_WORDS));
        let inquires = (open..close).any(|word| self.is_word(word, &["where"]));
        (ends && !told_by_body && !inquires).then_some(Routine {
            name,
            receiver,
            body: open..close,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{name_key, outline, SourceOutline};

    fn of(text: &str) -> SourceOutline {
        outline(&text.chars().collect::<Vec<_>>()).expect("the text is well formed")
    }

    #[test]
    fn a_body_stands_apart_from_its_header() {
        let before =
            of("fun[exp] twice(x: int): int = {\n    return dbl(x); // }\n};\nvar y: int = 3;");
        let after = of("fun[exp] twice(x: int): int = { return \"}\" ; };\nvar y: int = 3;");
        assert_eq!(before.decls.len(), 2);
        let (one, two) = (&before.decls[0], &after.decls[0]);
        assert_eq!(one.surface, two.surface);
        assert_ne!(one.body_text, two.body_text);
        assert_eq!(one.names, [name_key("Twice")]);
        assert!(one.body_uses.contains(&name_key("dbl")));
        assert!(!one.uses.contains(&name_key("dbl")));
        let place = one.name_place.unwrap();
        assert_eq!((place.row, place.col), (1, 10));
        let body = one.body.unwrap();
        assert_eq!((body.start.row, body.end.row), (1, 3));
        let (one, two) = (&before.decls[1], &after.decls[1]);
        assert_eq!((one.surface, one.text), (two.surface, two.text));
        assert_eq!((one.span.start.row, two.span.start.row), (4, 2));
    }

    #[test]
    fn what_a_header_does_not_tell_counts_as_a_whole() {
        for text in [
            "fun[] same(T: copy)(x: T): T = { return x; };",
            "fun (Box[T])get(): T = { return self.value; };",
            "fun[req = x > 0] half(x: int): int = { return x / 2; };",
            "fun[] low(x: int): int = { loop[inv = x > 0](x > 0) { break; }; return x; };",
            "pro[] pull(c: chn[int]): int = { return 1; };",
            "fun[] add(x: int): int => x + 1;",
            "typ[exp] Pair: rec = { x: int, y: int };",
        ] {
            assert!(of(text).decls[0].body.is_none(), "{text}");
        }
        for text in [
            "pro (Screen[mut, bor])mark(row: int): non = { self.dirty = row; };",
            "fun apply(step: {fun (x: int): int}): {fun (x: int): int} = { return step; };",
        ] {
            assert!(of(text).decls[0].body.is_some(), "{text}");
        }
    }

    #[test]
    fn a_value_named_like_an_option_proves_nothing() {
        for text in [
            "fun f(req: int): Ask = { var dec: int = 1; return { id = dec, req = req }; };",
            "fun g(all: int): int = { return all; };",
        ] {
            let decl = &of(text).decls[0];
            assert!(
                !decl.proves && !decl.requires && decl.body.is_some(),
                "{text}"
            );
        }
        let decl = &of("fun[exp, req = x > 0] h(x: int): int = { return x; };").decls[0];
        assert!(decl.proves && decl.requires);
    }

    #[test]
    fn a_promise_covers_the_body() {
        for text in [
            "fun[no_panic] h(x: int): int = { return x; };",
            "pro[exp, no_alloc] (Box)clear(): non = { return; };",
            "fun h(): int = { var f = fun[no_io] (): int = { return 1; }; return f(); };",
        ] {
            let decl = &of(text).decls[0];
            assert!(decl.proves && decl.body.is_none(), "{text}");
        }
    }

    #[test]
    fn broken_text_has_no_outline() {
        for text in [
            "fun f(): int = { return 1; ",
            "var x: str = \"open;",
            "}",
            "var x",
        ] {
            let chars: Vec<char> = text.chars().collect();
            assert!(outline(&chars).is_none(), "{text}");
        }
    }
}
