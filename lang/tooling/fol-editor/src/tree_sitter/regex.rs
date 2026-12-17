//! A small backtracking regex engine for tree-sitter `#match?` predicates.
//!
//! Supported syntax: literals, escapes, `.`, bracket classes with ranges and
//! negation, `(...)` and `(?:...)` groups, alternation, `^`, `$`, and the
//! quantifiers `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}` (greedy or lazy).
//! `is_match` follows `regex::bytes::Regex::is_match` with default flags.

use std::cell::RefCell;

const MAX_PROGRAM: usize = 1 << 20;
const MAX_LITERALS: usize = 1 << 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RegexError {
    Invalid(String),
    Unsupported(String),
}

#[derive(Debug)]
pub(crate) struct Regex {
    program: Vec<Inst>,
    classes: Vec<Class>,
    alternations: Vec<Dispatch>,
    join_slots: Vec<u32>,
    join_count: usize,
    anchored: bool,
    exact: Option<LiteralSet>,
    first: Option<Box<[bool; 256]>>,
}

#[derive(Default)]
struct Scratch {
    visited: Vec<u64>,
    stack: Vec<(u32, usize)>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

#[derive(Debug)]
struct LiteralSet {
    by_len: Vec<Vec<Box<[u8]>>>,
}

impl LiteralSet {
    fn new(literals: Vec<Vec<u8>>) -> Self {
        let longest = literals.iter().map(Vec::len).max().unwrap_or(0);
        let mut by_len: Vec<Vec<Box<[u8]>>> = vec![Vec::new(); longest + 1];
        for literal in literals {
            by_len[literal.len()].push(literal.into_boxed_slice());
        }
        for bucket in &mut by_len {
            bucket.sort_unstable();
            bucket.dedup();
        }
        Self { by_len }
    }

    fn contains(&self, haystack: &[u8]) -> bool {
        self.by_len.get(haystack.len()).is_some_and(|bucket| {
            bucket
                .binary_search_by(|item| (**item).cmp(haystack))
                .is_ok()
        })
    }
}

fn concat_strings(items: &[Node]) -> Option<Vec<Vec<u8>>> {
    items.iter().try_fold(vec![Vec::new()], |prefixes, item| {
        let suffixes = literal_strings(item)?;
        if prefixes.len().saturating_mul(suffixes.len()) > MAX_LITERALS {
            return None;
        }
        Some(
            prefixes
                .iter()
                .flat_map(|prefix: &Vec<u8>| {
                    suffixes
                        .iter()
                        .map(move |suffix| [&prefix[..], suffix].concat())
                })
                .collect(),
        )
    })
}

fn literal_strings(node: &Node) -> Option<Vec<Vec<u8>>> {
    match node {
        Node::Empty => Some(vec![Vec::new()]),
        Node::Literal(c) => Some(vec![c.to_string().into_bytes()]),
        Node::Concat(items) => concat_strings(items),
        Node::Alternate(branches) => {
            let mut all = Vec::new();
            for branch in branches {
                all.extend(literal_strings(branch)?);
                if all.len() > MAX_LITERALS {
                    return None;
                }
            }
            Some(all)
        }
        _ => None,
    }
}

fn exact_literals(node: &Node) -> Option<LiteralSet> {
    let Node::Concat(items) = node else {
        return None;
    };
    let (Some(Node::Start), Some(Node::End)) = (items.first(), items.last()) else {
        return None;
    };
    if items.len() < 2 {
        return None;
    }
    concat_strings(&items[1..items.len() - 1]).map(LiteralSet::new)
}

#[derive(Debug, Clone, Copy)]
enum Inst {
    Byte(u8),
    Any,
    Class(u32),
    Start,
    End,
    Split(u32, u32),
    Jump(u32),
    Alternate(u32),
    Match,
}

#[derive(Debug)]
struct Class {
    ranges: Vec<(char, char)>,
    negated: bool,
}

impl Class {
    fn matches(&self, c: char) -> bool {
        let found = self
            .ranges
            .binary_search_by(|&(low, high)| {
                if high < c {
                    std::cmp::Ordering::Less
                } else if low > c {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok();
        found != self.negated
    }
}

#[derive(Debug)]
struct Dispatch {
    offsets: Vec<u32>,
    by_byte: Vec<u32>,
    at_end: Vec<u32>,
}

impl Dispatch {
    fn viable(&self, next: Option<u8>) -> &[u32] {
        match next {
            Some(byte) => {
                let start = self.offsets[byte as usize] as usize;
                let end = self.offsets[byte as usize + 1] as usize;
                &self.by_byte[start..end]
            }
            None => &self.at_end,
        }
    }
}

#[derive(Debug)]
enum Node {
    Empty,
    Literal(char),
    Any,
    Class(Vec<(char, char)>, bool),
    Start,
    End,
    Concat(Vec<Node>),
    Alternate(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>),
}

impl Regex {
    pub(crate) fn new(pattern: &str) -> Result<Self, RegexError> {
        let node = Parser::new(pattern).parse()?;
        let mut compiler = Compiler::default();
        compiler.node(&node)?;
        compiler.push(Inst::Match)?;
        let mut regex = compiler.finish();
        regex.exact = exact_literals(&node);
        Ok(regex)
    }

    pub(crate) fn is_match(&self, haystack: &[u8]) -> bool {
        if let Some(literals) = &self.exact {
            return literals.contains(haystack);
        }
        SCRATCH.with(|scratch| match scratch.try_borrow_mut() {
            Ok(mut scratch) => self.search(haystack, &mut scratch),
            Err(_) => self.search(haystack, &mut Scratch::default()),
        })
    }

    fn search(&self, haystack: &[u8], scratch: &mut Scratch) -> bool {
        let width = haystack.len() + 1;
        let Scratch { visited, stack } = scratch;
        visited.clear();
        visited.resize((self.join_count * width).div_ceil(64), 0);
        stack.clear();
        let last_start = if self.anchored { 0 } else { haystack.len() };
        for start in 0..=last_start {
            if let Some(first) = &self.first {
                if start != 0 && start != haystack.len() && !first[haystack[start] as usize] {
                    continue;
                }
            }
            stack.push((0, start));
            while let Some((pc, pos)) = stack.pop() {
                if self.run(pc, pos, haystack, width, visited, stack) {
                    return true;
                }
            }
        }
        false
    }

    fn run(
        &self,
        mut pc: u32,
        mut pos: usize,
        haystack: &[u8],
        width: usize,
        visited: &mut [u64],
        stack: &mut Vec<(u32, usize)>,
    ) -> bool {
        loop {
            let slot = self.join_slots[pc as usize];
            if slot != u32::MAX {
                let bit = slot as usize * width + pos;
                let (word, mask) = (bit / 64, 1u64 << (bit % 64));
                if visited[word] & mask != 0 {
                    return false;
                }
                visited[word] |= mask;
            }
            match self.program[pc as usize] {
                Inst::Byte(byte) => {
                    if haystack.get(pos) != Some(&byte) {
                        return false;
                    }
                    pos += 1;
                    pc += 1;
                }
                Inst::Any => match decode(haystack, pos) {
                    Some((c, len)) if c != '\n' => {
                        pos += len;
                        pc += 1;
                    }
                    _ => return false,
                },
                Inst::Class(index) => match decode(haystack, pos) {
                    Some((c, len)) if self.classes[index as usize].matches(c) => {
                        pos += len;
                        pc += 1;
                    }
                    _ => return false,
                },
                Inst::Start => {
                    if pos != 0 {
                        return false;
                    }
                    pc += 1;
                }
                Inst::End => {
                    if pos != haystack.len() {
                        return false;
                    }
                    pc += 1;
                }
                Inst::Split(first, second) => {
                    stack.push((second, pos));
                    pc = first;
                }
                Inst::Jump(target) => pc = target,
                Inst::Alternate(index) => {
                    let viable =
                        self.alternations[index as usize].viable(haystack.get(pos).copied());
                    let Some((&first, rest)) = viable.split_first() else {
                        return false;
                    };
                    stack.extend(rest.iter().rev().map(|&target| (target, pos)));
                    pc = first;
                }
                Inst::Match => return true,
            }
        }
    }
}

fn decode(haystack: &[u8], pos: usize) -> Option<(char, usize)> {
    let width = match *haystack.get(pos)? {
        byte @ 0x00..=0x7F => return Some((byte as char, 1)),
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => return None,
    };
    let bytes = haystack.get(pos..pos + width)?;
    let c = std::str::from_utf8(bytes).ok()?.chars().next()?;
    Some((c, width))
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn new(pattern: &str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn invalid<T>(&self, message: &str) -> Result<T, RegexError> {
        Err(RegexError::Invalid(format!("{message} at {}", self.pos)))
    }

    fn unsupported<T>(&self, message: &str) -> Result<T, RegexError> {
        Err(RegexError::Unsupported(format!(
            "{message} at {}",
            self.pos
        )))
    }

    fn parse(mut self) -> Result<Node, RegexError> {
        let node = self.alternation()?;
        if self.pos < self.chars.len() {
            return self.invalid("unopened group");
        }
        Ok(node)
    }

    fn alternation(&mut self) -> Result<Node, RegexError> {
        let mut branches = vec![self.concat()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.concat()?);
        }
        Ok(if branches.len() == 1 {
            branches.pop().unwrap_or(Node::Empty)
        } else {
            Node::Alternate(branches)
        })
    }

    fn concat(&mut self) -> Result<Node, RegexError> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            match c {
                '|' => break,
                ')' if self.depth > 0 => break,
                ')' => return self.invalid("unopened group"),
                '*' | '+' | '?' | '{' => {
                    let Some(item) = items.pop() else {
                        return self.invalid("repetition operator missing expression");
                    };
                    items.push(self.repetition(item)?);
                }
                _ => items.push(self.atom()?),
            }
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap_or(Node::Empty),
            _ => Node::Concat(items),
        })
    }

    fn repetition(&mut self, item: Node) -> Result<Node, RegexError> {
        let c = self.peek().unwrap_or_default();
        self.pos += 1;
        let (min, max) = match c {
            '*' => (0, None),
            '+' => (1, None),
            '?' => (0, Some(1)),
            _ => self.counted()?,
        };
        if self.peek() == Some('?') {
            self.pos += 1;
        }
        Ok(Node::Repeat(Box::new(item), min, max))
    }

    fn counted(&mut self) -> Result<(u32, Option<u32>), RegexError> {
        let min = self.decimal()?;
        let max = match self.peek() {
            Some('}') => Some(min),
            Some(',') => {
                self.pos += 1;
                if self.peek() == Some('}') {
                    None
                } else {
                    Some(self.decimal()?)
                }
            }
            _ => return self.invalid("unclosed counted repetition"),
        };
        if self.peek() != Some('}') {
            return self.invalid("unclosed counted repetition");
        }
        self.pos += 1;
        if max.is_some_and(|max| max < min) {
            return self.invalid("invalid counted repetition range");
        }
        Ok((min, max))
    }

    fn decimal(&mut self) -> Result<u32, RegexError> {
        self.skip_whitespace();
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        let end = self.pos;
        self.skip_whitespace();
        if start == end {
            return self.invalid("invalid counted repetition");
        }
        let digits: String = self.chars[start..end].iter().collect();
        digits
            .parse()
            .or_else(|_| self.invalid("counted repetition too large"))
    }

    fn skip_whitespace(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    fn atom(&mut self) -> Result<Node, RegexError> {
        let c = self.peek().unwrap_or_default();
        self.pos += 1;
        match c {
            '.' => Ok(Node::Any),
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '(' => self.group(),
            '[' => self.class(),
            '\\' => self.escape().map(Node::Literal),
            _ => Ok(Node::Literal(c)),
        }
    }

    fn group(&mut self) -> Result<Node, RegexError> {
        if self.peek() == Some('?') {
            match self.peek_at(1) {
                Some(':') => self.pos += 2,
                Some(')') | None => return self.invalid("empty group flags"),
                Some(_) => return self.unsupported("group flags and named groups"),
            }
        }
        self.depth += 1;
        let node = self.alternation()?;
        self.depth -= 1;
        if self.peek() != Some(')') {
            return self.invalid("unclosed group");
        }
        self.pos += 1;
        Ok(node)
    }

    fn escape(&mut self) -> Result<char, RegexError> {
        let Some(c) = self.peek() else {
            return self.invalid("incomplete escape sequence");
        };
        self.pos += 1;
        match c {
            'a' => Ok('\x07'),
            'f' => Ok('\x0C'),
            't' => Ok('\t'),
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            'v' => Ok('\x0B'),
            'x' | 'u' | 'U' | 'p' | 'P' | 'd' | 'D' | 's' | 'S' | 'w' | 'W' | 'A' | 'z' | 'b'
            | 'B' | '<' | '>' => self.unsupported("escape sequence"),
            '0'..='9' => self.invalid("backreferences are not supported"),
            c if c.is_ascii_alphanumeric() || !c.is_ascii() => {
                self.invalid("unrecognized escape sequence")
            }
            c => Ok(c),
        }
    }

    fn class(&mut self) -> Result<Node, RegexError> {
        let negated = self.peek() == Some('^');
        if negated {
            self.pos += 1;
        }
        let mut ranges = Vec::new();
        let mut first = true;
        loop {
            let Some(c) = self.peek() else {
                return self.invalid("unclosed character class");
            };
            match c {
                ']' if !first => {
                    self.pos += 1;
                    break;
                }
                '[' => return self.unsupported("nested character class"),
                '&' | '~' | '-' if self.peek_at(1) == Some(c) => {
                    return self.unsupported("character class set operation")
                }
                _ => {}
            }
            first = false;
            let low = self.class_char()?;
            if !self.at_range_dash()? {
                ranges.push((low, low));
                continue;
            }
            self.pos += 1;
            if matches!(self.peek(), Some('[')) {
                return self.unsupported("nested character class");
            }
            let high = self.class_char()?;
            if high < low {
                return self.invalid("invalid character class range");
            }
            ranges.push((low, high));
            if self.at_range_dash()? {
                return self.unsupported("'-' after a character class range");
            }
        }
        Ok(Node::Class(normalize(ranges), negated))
    }

    fn at_range_dash(&self) -> Result<bool, RegexError> {
        if self.peek() != Some('-') {
            return Ok(false);
        }
        match self.peek_at(1) {
            Some('-') => self.unsupported("character class set operation"),
            Some(']') | None => Ok(false),
            Some(_) => Ok(true),
        }
    }

    fn class_char(&mut self) -> Result<char, RegexError> {
        let Some(c) = self.peek() else {
            return self.invalid("unclosed character class");
        };
        self.pos += 1;
        if c == '\\' {
            self.escape()
        } else {
            Ok(c)
        }
    }
}

fn normalize(mut ranges: Vec<(char, char)>) -> Vec<(char, char)> {
    ranges.sort_unstable();
    let mut merged: Vec<(char, char)> = Vec::with_capacity(ranges.len());
    for (low, high) in ranges {
        match merged.last_mut() {
            Some(last) if (last.1 as u32).saturating_add(1) >= low as u32 => {
                last.1 = last.1.max(high);
            }
            _ => merged.push((low, high)),
        }
    }
    merged
}

#[derive(Default)]
struct Compiler {
    program: Vec<Inst>,
    classes: Vec<Class>,
    alternations: Vec<Vec<u32>>,
}

impl Compiler {
    fn push(&mut self, inst: Inst) -> Result<u32, RegexError> {
        if self.program.len() >= MAX_PROGRAM {
            return Err(RegexError::Unsupported(
                "compiled pattern too large".to_string(),
            ));
        }
        self.program.push(inst);
        Ok((self.program.len() - 1) as u32)
    }

    fn next(&self) -> u32 {
        self.program.len() as u32
    }

    fn node(&mut self, node: &Node) -> Result<(), RegexError> {
        match node {
            Node::Empty => {}
            Node::Literal(c) => {
                let mut buffer = [0u8; 4];
                for &byte in c.encode_utf8(&mut buffer).as_bytes() {
                    self.push(Inst::Byte(byte))?;
                }
            }
            Node::Any => {
                self.push(Inst::Any)?;
            }
            Node::Class(ranges, negated) => {
                self.classes.push(Class {
                    ranges: ranges.clone(),
                    negated: *negated,
                });
                self.push(Inst::Class((self.classes.len() - 1) as u32))?;
            }
            Node::Start => {
                self.push(Inst::Start)?;
            }
            Node::End => {
                self.push(Inst::End)?;
            }
            Node::Concat(items) => {
                for item in items {
                    self.node(item)?;
                }
            }
            Node::Alternate(branches) => self.alternate(branches)?,
            Node::Repeat(item, min, max) => self.repeat(item, *min, *max)?,
        }
        Ok(())
    }

    fn alternate(&mut self, branches: &[Node]) -> Result<(), RegexError> {
        let index = self.alternations.len();
        self.alternations.push(Vec::new());
        self.push(Inst::Alternate(index as u32))?;
        let mut starts = Vec::with_capacity(branches.len());
        let mut exits = Vec::with_capacity(branches.len());
        for branch in branches {
            starts.push(self.next());
            self.node(branch)?;
            exits.push(self.push(Inst::Jump(0))?);
        }
        let end = self.next();
        for exit in exits {
            self.program[exit as usize] = Inst::Jump(end);
        }
        self.alternations[index] = starts;
        Ok(())
    }

    fn repeat(&mut self, item: &Node, min: u32, max: Option<u32>) -> Result<(), RegexError> {
        for _ in 0..min {
            self.node(item)?;
        }
        match max {
            None => {
                let head = self.push(Inst::Split(0, 0))?;
                self.node(item)?;
                self.push(Inst::Jump(head))?;
                let end = self.next();
                self.program[head as usize] = Inst::Split(head + 1, end);
            }
            Some(max) => {
                let mut splits = Vec::new();
                for _ in min..max {
                    splits.push(self.push(Inst::Split(0, 0))?);
                    self.node(item)?;
                }
                let end = self.next();
                for split in splits {
                    self.program[split as usize] = Inst::Split(split + 1, end);
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> Regex {
        let len = self.program.len();
        let mut predecessors = vec![0u32; len];
        predecessors[0] += 1;
        for (pc, inst) in self.program.iter().enumerate() {
            match *inst {
                Inst::Split(first, second) => {
                    predecessors[first as usize] += 1;
                    predecessors[second as usize] += 1;
                }
                Inst::Jump(target) => predecessors[target as usize] += 1,
                Inst::Alternate(index) => {
                    for &start in &self.alternations[index as usize] {
                        predecessors[start as usize] += 1;
                    }
                }
                Inst::Match => {}
                _ => predecessors[pc + 1] += 1,
            }
        }
        let mut join_count = 0usize;
        let join_slots = predecessors
            .iter()
            .map(|&count| {
                if count > 1 {
                    join_count += 1;
                    (join_count - 1) as u32
                } else {
                    u32::MAX
                }
            })
            .collect();
        let alternations = self
            .alternations
            .iter()
            .map(|starts| dispatch(&self.program, starts))
            .collect();
        Regex {
            anchored: matches!(self.program.first(), Some(Inst::Start)),
            first: first_bytes(&self.program, &self.classes, &self.alternations),
            program: self.program,
            classes: self.classes,
            alternations,
            join_slots,
            join_count,
            exact: None,
        }
    }
}

fn first_bytes(
    program: &[Inst],
    classes: &[Class],
    alternations: &[Vec<u32>],
) -> Option<Box<[bool; 256]>> {
    let mut table = Box::new([false; 256]);
    let mut seen = vec![false; program.len()];
    let mut pending = vec![0u32];
    while let Some(pc) = pending.pop() {
        if std::mem::replace(&mut seen[pc as usize], true) {
            continue;
        }
        match program[pc as usize] {
            Inst::Byte(byte) => table[byte as usize] = true,
            Inst::Any => {
                let newline = table[b'\n' as usize];
                table.fill(true);
                table[b'\n' as usize] = newline;
            }
            Inst::Class(index) => {
                let class = &classes[index as usize];
                for byte in 0..0x80u8 {
                    if class.matches(byte as char) {
                        table[byte as usize] = true;
                    }
                }
                if class.negated || class.ranges.iter().any(|&(_, high)| high as u32 >= 0x80) {
                    table[0xC2..=0xF4].fill(true);
                }
            }
            Inst::Start | Inst::End => {}
            Inst::Split(first, second) => pending.extend([first, second]),
            Inst::Jump(target) => pending.push(target),
            Inst::Alternate(index) => pending.extend(&alternations[index as usize]),
            Inst::Match => return None,
        }
    }
    Some(table)
}

fn dispatch(program: &[Inst], starts: &[u32]) -> Dispatch {
    let leading = |start: u32| match program[start as usize] {
        Inst::Byte(byte) => Some(byte),
        _ => None,
    };
    let mut offsets = Vec::with_capacity(257);
    let mut by_byte = Vec::new();
    for byte in 0..=255u8 {
        offsets.push(by_byte.len() as u32);
        by_byte.extend(
            starts
                .iter()
                .copied()
                .filter(|&start| leading(start).is_none_or(|lead| lead == byte)),
        );
    }
    offsets.push(by_byte.len() as u32);
    let at_end = starts
        .iter()
        .copied()
        .filter(|&start| leading(start).is_none())
        .collect();
    Dispatch {
        offsets,
        by_byte,
        at_end,
    }
}
