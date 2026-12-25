//! Writes programs that clone records with arrays of containers, change both
//! sides and print them.

use super::random::Random;
use std::fmt::Write;

const RECORDS: usize = 5;
const ROUTINES: usize = 6;

#[derive(Clone)]
enum Kind {
    Number,
    Text,
    /// Whether the keys and the values are texts.
    Map(bool, bool),
    Set(bool),
    Row(bool),
    Array(Box<Kind>, usize),
    Record(usize),
}

struct Program {
    random: Random,
    records: Vec<Vec<Kind>>,
}

impl Program {
    fn half(&mut self) -> bool {
        self.random.below(2) == 0
    }

    fn kind(&mut self, depth: usize) -> Kind {
        match self.random.below(if depth < 2 { 12 } else { 6 }) {
            0 => Kind::Number,
            1 => Kind::Text,
            2 | 3 => Kind::Map(self.random.below(4) == 0, self.half()),
            4 => Kind::Set(self.half()),
            5 => Kind::Row(self.half()),
            6 | 7 if !self.records.is_empty() => {
                Kind::Record(self.random.below(self.records.len()))
            }
            _ => {
                let part = self.kind(depth + 1);
                Kind::Array(Box::new(part), 1 + self.random.below(3))
            }
        }
    }

    fn name_of(kind: &Kind) -> String {
        let part = |text: bool| if text { "str" } else { "int" };
        match kind {
            Kind::Number => "int".into(),
            Kind::Text => "str".into(),
            Kind::Map(key, value) => format!("map[{}, {}]", part(*key), part(*value)),
            Kind::Set(text) => format!("set[{}]", part(*text)),
            Kind::Row(text) => format!("vec[{}]", part(*text)),
            Kind::Array(part, count) => format!("arr[{}, {count}]", Self::name_of(part)),
            Kind::Record(number) => format!("R{number}"),
        }
    }

    fn scalar(&mut self, text: bool) -> String {
        let number = match self.random.below(4) {
            0 => "n".into(),
            1 => format!("n + {}", 1 + self.random.below(9)),
            _ => self.random.below(100).to_string(),
        };
        match self.random.below(3) {
            _ if !text => number,
            0 => format!("\"t{}\"", self.random.below(100)),
            1 => format!("\"some longer text to hold \" + .int_to_str({number})"),
            _ => format!(".int_to_str({number})"),
        }
    }

    fn literal(&mut self, kind: &Kind) -> String {
        let parts: Vec<String> = match kind {
            Kind::Number => return self.scalar(false),
            Kind::Text => return self.scalar(true),
            Kind::Map(key, value) => (0..self.random.below(3))
                .map(|at| {
                    let key = match key {
                        true => format!("\"k{at}\""),
                        false => format!("n + {}", at * 50),
                    };
                    format!("{{{key}, {}}}", self.scalar(*value))
                })
                .collect(),
            Kind::Set(text) => (0..self.random.below(2))
                .map(|_| self.scalar(*text))
                .collect(),
            Kind::Row(text) => (0..self.random.below(4))
                .map(|_| self.scalar(*text))
                .collect(),
            Kind::Array(part, count) => (0..*count).map(|_| self.literal(part)).collect(),
            Kind::Record(number) => {
                let fields = self.records[*number].clone();
                let value = |(at, kind)| format!("f{at} = {}", self.literal(kind));
                fields.iter().enumerate().map(value).collect()
            }
        };
        format!("{{{}}}", parts.join(", "))
    }

    /// Goes from a value to one of its parts.
    fn part(&mut self, kind: &Kind) -> (String, Kind) {
        let (mut path, mut kind) = (String::new(), kind.clone());
        loop {
            kind = match kind {
                Kind::Record(number) => {
                    let field = self.random.below(self.records[number].len());
                    let _ = write!(path, ".f{field}");
                    self.records[number][field].clone()
                }
                Kind::Array(part, count) if self.random.below(6) > 0 => {
                    let place = match self.half() {
                        true => self.random.below(count).to_string(),
                        false => format!("i % {count}"),
                    };
                    let _ = write!(path, "[{place}]");
                    *part
                }
                other => return (path, other),
            };
        }
    }

    /// Changes a part of one side.
    fn change(&mut self, record: usize) -> String {
        let (one, two) = if self.half() { ("a", "b") } else { ("b", "a") };
        let (path, kind) = self.part(&Kind::Record(record));
        let place = format!("{one}{path}");
        match (self.random.below(6), &kind) {
            (0, _) => format!("{place} = {};", self.literal(&kind)),
            (1, _) => format!("{place} = [cln]{two}{path};"),
            (2 | 3, Kind::Map(key, value)) => {
                format!(
                    "{place}.insert({}, {});",
                    self.scalar(*key),
                    self.scalar(*value)
                )
            }
            (_, Kind::Map(true, _)) => format!("{place}.remove(\"k0\");"),
            (_, Kind::Map(false, _)) => format!("{place}.remove(n);"),
            (2..=4, Kind::Row(text)) => format!("{place}.push({});", self.scalar(*text)),
            (_, Kind::Row(text)) => {
                format!(
                    "if (.len({place}) > 1) {{ {place}[1] = {}; }};",
                    self.scalar(*text)
                )
            }
            _ => format!("{place} = {};", self.literal(&kind)),
        }
    }

    fn routine(&mut self, number: usize) -> String {
        let record = self.random.below(self.records.len());
        let value = self.literal(&Kind::Record(record));
        let mut body = String::new();
        for _ in 0..2 + self.random.below(6) {
            let line = match self.random.below(7) {
                0 => ".echo(a);".into(),
                1 => "b = [cln]a;".into(),
                2 => format!(
                    "if (i == {}) {{ {} }};",
                    self.random.below(3),
                    self.change(record)
                ),
                _ => self.change(record),
            };
            let _ = writeln!(body, "{line}");
        }
        format!(
            "pro[] change{number}(a[mut, bor]: R{record}, b[mut, bor]: R{record}, n: int, i: int): non = {{
{body}}};
pro[] f{number}(n: int): non = {{
var[mut] a: R{record} = {value};
var[mut] b: R{record} = [cln]a;
.echo(b);
var[mut] i: int = 0;
loop (i < 3) {{
{body}.echo(b);
i = i + 1;
}};
change{number}([mut, bor]a, [mut, bor]b, n, 1);
.echo(a);
.echo(b);
}};
"
        )
    }
}

pub fn program(seed: u64) -> String {
    let mut program = Program {
        random: Random::new(seed ^ 0xC0_11EC7),
        records: Vec::new(),
    };
    let (mut text, mut calls) = (String::new(), String::new());
    for number in 0..RECORDS {
        let mut fields = Vec::new();
        for _ in 0..=program.random.below(3) {
            fields.push(program.kind(0));
        }
        let part = program.kind(2);
        fields.push(Kind::Array(Box::new(part), 1 + program.random.below(3)));
        let named: Vec<String> = fields
            .iter()
            .enumerate()
            .map(|(at, kind)| format!("f{at}: {}", Program::name_of(kind)))
            .collect();
        let _ = writeln!(text, "typ R{number}: rec = {{ {} }};", named.join(", "));
        program.records.push(fields);
    }
    for number in 0..ROUTINES {
        text += &program.routine(number);
        let _ = writeln!(calls, "f{number}({});", program.random.below(40));
    }
    format!("{text}pro[] main(): int = {{\n{calls}return 0;\n}};\n")
}
