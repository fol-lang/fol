//! Programs over random types that hold more of themselves in containers: what
//! they print is compared with a model of their values.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "program", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "program", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % end
    }

    fn one_in(&mut self, count: usize) -> bool {
        self.below(count) == 0
    }
}

#[derive(Clone, PartialEq)]
enum Shape {
    Int,
    Text,
    Truth,
    /// The parameter of the generic types.
    Param,
    Type(usize),
    Vector(Box<Shape>),
    Sequence(Box<Shape>),
    Array(Box<Shape>),
    Set(Box<Shape>),
    Map(Box<Shape>, Box<Shape>),
    Optional(Box<Shape>),
}

enum Declaration {
    Record(Vec<Shape>),
    Entry(Vec<Option<Shape>>),
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Value {
    Int(i64),
    Text(String),
    Truth(bool),
    Record(usize, Vec<Value>),
    Entry(usize, usize, Option<Box<Value>>),
    Row(&'static str, Vec<Value>),
    Set(BTreeSet<Value>),
    Map(BTreeMap<Value, Value>),
    /// The value in an optional, which comes before `nil` in order.
    Held(Box<Value>),
    Nil,
}

impl Value {
    fn shown(&self) -> String {
        let list = |values: &mut dyn Iterator<Item = &Value>| {
            values.map(Value::shown).collect::<Vec<_>>().join(", ")
        };
        match self {
            Value::Int(value) => value.to_string(),
            Value::Text(value) => value.clone(),
            Value::Truth(value) => value.to_string(),
            Value::Record(kind, fields) => {
                let fields: Vec<_> = fields
                    .iter()
                    .enumerate()
                    .map(|(at, field)| format!("f{at}: {}", field.shown()))
                    .collect();
                format!("T{kind} {{ {} }}", fields.join(", "))
            }
            Value::Entry(kind, tag, None) => format!("T{kind}.V{tag}"),
            Value::Entry(kind, tag, Some(held)) => {
                format!("T{kind}.V{tag} {{ payload: {} }}", held.shown())
            }
            Value::Row(name, values) => format!("{name}[{}]", list(&mut values.iter())),
            Value::Set(values) => format!("set{{{}}}", list(&mut values.iter())),
            Value::Map(pairs) => {
                let pairs: Vec<_> = pairs
                    .iter()
                    .map(|(key, value)| format!("{}: {}", key.shown(), value.shown()))
                    .collect();
                format!("map{{{}}}", pairs.join(", "))
            }
            Value::Nil => "nil".to_string(),
            Value::Held(held) => format!("some({})", held.shown()),
        }
    }

    /// What the `size` routines of the program count.
    fn size(&self) -> i64 {
        match self {
            Value::Int(value) => *value,
            Value::Text(value) => value.len() as i64,
            Value::Truth(value) => i64::from(*value),
            Value::Record(_, values) | Value::Row(_, values) => {
                values.iter().map(Value::size).sum()
            }
            Value::Entry(_, _, held) => held.as_ref().map_or(0, |held| held.size()),
            Value::Set(values) => values.len() as i64,
            Value::Map(pairs) => pairs.len() as i64,
            Value::Held(held) => held.size(),
            Value::Nil => 1,
        }
    }
}

struct Program {
    random: Random,
    types: Vec<Declaration>,
    /// What the parameter of the types stands for, when they are generic.
    param: Option<Shape>,
    /// What stands before the name of a type in the main file.
    prefix: &'static str,
    body: String,
    printed: Vec<String>,
    made: usize,
    /// How many more containers may have elements.
    budget: usize,
    /// Whether values go through channels.
    tasks: bool,
}

impl Program {
    fn scalar(&mut self) -> Shape {
        match self.random.below(if self.param.is_some() { 5 } else { 4 }) {
            0 | 1 => Shape::Int,
            2 => Shape::Text,
            3 => Shape::Truth,
            _ => Shape::Param,
        }
    }

    /// A shape for a member of the type `owner`. Behind a container it may
    /// name every type, otherwise only later ones.
    fn shape(&mut self, owner: usize, count: usize, outside: bool, depth: usize) -> Shape {
        let first = if outside { 0 } else { owner + 1 };
        if first < count && self.random.below(3) > 0 {
            if depth == 0 || self.random.one_in(3) {
                return Shape::Type(first + self.random.below(count - first));
            }
        } else if depth == 0 || self.random.one_in(4) {
            return self.scalar();
        }
        let depth = depth - 1;
        match self.random.below(9) {
            0..=2 => Shape::Vector(Box::new(self.shape(owner, count, true, depth))),
            3 => Shape::Sequence(Box::new(self.shape(owner, count, true, depth))),
            4 => Shape::Array(Box::new(self.shape(owner, count, outside, depth))),
            5 => Shape::Set(Box::new(self.shape(owner, count, true, 0))),
            6 | 7 => {
                let key = match self.random.below(5) {
                    0 => Shape::Type(self.random.below(count)),
                    1 | 2 => Shape::Int,
                    _ => Shape::Text,
                };
                let value = self.shape(owner, count, true, depth);
                Shape::Map(Box::new(key), Box::new(value))
            }
            _ => match self.shape(owner, count, outside, depth) {
                inner @ Shape::Optional(_) => inner,
                inner => Shape::Optional(Box::new(inner)),
            },
        }
    }

    fn declare(&mut self) {
        let count = 1 + self.random.below(4);
        for owner in 0..count {
            let members = 1 + self.random.below(4);
            let declaration = if self.random.one_in(2) {
                Declaration::Record(
                    (0..members)
                        .map(|_| self.shape(owner, count, false, 2))
                        .collect(),
                )
            } else {
                let base = self.random.one_in(2).then(|| self.scalar());
                let mut variants = vec![base];
                for _ in 0..members {
                    variants.push(Some(self.shape(owner, count, false, 2)));
                }
                Declaration::Entry(variants)
            };
            self.types.push(declaration);
        }
    }

    /// How `shape` is written with `prefix` before the names of types.
    fn spelled(&self, shape: &Shape, prefix: &str, argument: &str) -> String {
        let inner = |shape: &Shape| self.spelled(shape, prefix, argument);
        match shape {
            Shape::Int => "int".to_string(),
            Shape::Text => "str".to_string(),
            Shape::Truth => "bol".to_string(),
            Shape::Param => argument.to_string(),
            Shape::Type(kind) if self.param.is_some() => format!("{prefix}T{kind}[{argument}]"),
            Shape::Type(kind) => format!("{prefix}T{kind}"),
            Shape::Vector(element) => format!("vec[{}]", inner(element)),
            Shape::Sequence(element) => format!("seq[{}]", inner(element)),
            Shape::Array(element) => format!("arr[{}, 2]", inner(element)),
            Shape::Set(element) => format!("set[{}]", inner(element)),
            Shape::Map(key, value) => format!("map[{}, {}]", inner(key), inner(value)),
            Shape::Optional(held) => format!("opt[{}]", inner(held)),
        }
    }

    /// The spelling of `shape` in the main file.
    fn used(&self, shape: &Shape) -> String {
        let argument = match self.param {
            Some(Shape::Text) => "str",
            _ => "int",
        };
        self.spelled(shape, self.prefix, argument)
    }

    /// The declarations of the types, in a random order.
    fn type_text(&mut self) -> String {
        let generics = if self.param.is_some() { "(P: ord)" } else { "" };
        let mut texts = Vec::new();
        for (kind, declaration) in self.types.iter().enumerate() {
            let mut text = format!("typ[exp] T{kind}{generics}: ");
            match declaration {
                Declaration::Record(fields) => {
                    text.push_str("rec = { ");
                    for (at, field) in fields.iter().enumerate() {
                        let _ = write!(text, "f{at}: {}, ", self.spelled(field, "", "P"));
                    }
                }
                Declaration::Entry(variants) => {
                    text.push_str("ent = { ");
                    for (tag, payload) in variants.iter().enumerate() {
                        let _ = match payload {
                            Some(payload) => {
                                write!(text, "con V{tag}: {}; ", self.spelled(payload, "", "P"))
                            }
                            None => write!(text, "con V{tag}; "),
                        };
                    }
                }
            }
            text.push_str("};\n");
            texts.push(text);
        }
        for at in (1..texts.len()).rev() {
            texts.swap(at, self.random.below(at + 1));
        }
        texts.concat()
    }

    /// Statements that add the size of the value `place` to `s`.
    fn count(shape: &Shape, place: &str, level: usize, out: &mut String) {
        let _ = match shape {
            Shape::Int => write!(out, "s = s + {place}; "),
            Shape::Text | Shape::Set(_) | Shape::Map(..) => {
                write!(out, "s = s + .len({place}); ")
            }
            Shape::Truth => write!(out, "if ({place}) {{ s = s + 1; }}; "),
            Shape::Param => unreachable!("the shapes of the main file have no parameter"),
            Shape::Type(kind) => write!(out, "s = s + size{kind}({place}); "),
            Shape::Vector(element) | Shape::Sequence(element) | Shape::Array(element) => {
                let _ = write!(out, "for (k{level} in {place}) {{ ");
                Self::count(element, &format!("k{level}"), level + 1, out);
                write!(out, "}}; ")
            }
            Shape::Optional(held) => {
                let _ = write!(out, "when ({place}) {{ on (k{level}) {{ ");
                Self::count(held, &format!("k{level}"), level + 1, out);
                write!(out, "}} * {{ s = s + 1; }} }}; ")
            }
        };
    }

    /// `shape` with the argument in the place of the parameter.
    fn concrete(&self, shape: &Shape) -> Shape {
        let inner = |shape: &Shape| Box::new(self.concrete(shape));
        match shape {
            Shape::Param => self.param.clone().unwrap_or(Shape::Int),
            Shape::Vector(element) => Shape::Vector(inner(element)),
            Shape::Sequence(element) => Shape::Sequence(inner(element)),
            Shape::Array(element) => Shape::Array(inner(element)),
            Shape::Set(element) => Shape::Set(inner(element)),
            Shape::Map(key, value) => Shape::Map(inner(key), inner(value)),
            Shape::Optional(held) => Shape::Optional(inner(held)),
            other => other.clone(),
        }
    }

    /// The routines of the main file.
    fn routine_text(&self) -> String {
        let mut text = String::new();
        for (kind, declaration) in self.types.iter().enumerate() {
            let name = self.used(&Shape::Type(kind));
            let _ = write!(
                text,
                "fun size{kind}(x: {name}): int = {{ var[mut] s: int = 0; "
            );
            match declaration {
                Declaration::Record(fields) => {
                    for (at, field) in fields.iter().enumerate() {
                        Self::count(&self.concrete(field), &format!("x.f{at}"), 0, &mut text);
                    }
                }
                Declaration::Entry(variants) => {
                    text.push_str("when (x) { ");
                    for (tag, payload) in variants.iter().enumerate() {
                        let Some(payload) = payload else { continue };
                        let _ = write!(text, "is ({}T{kind}::V{tag}(y)) {{ ", self.prefix);
                        Self::count(&self.concrete(payload), "y", 0, &mut text);
                        text.push_str("} ");
                    }
                    text.push_str("* { } }; ");
                }
            }
            text.push_str("return s; };\n");
            let _ = writeln!(
                text,
                "fun pass{kind}(x: {name}): {name} = {{ return [mov]x; }};\n\
                 fun lent{kind}(x[bor]: {name}): {name} = {{ return [cln]x; }};\n\
                 pro send{kind}(o: chn[tx, {name}], x: {name}): non = {{ [mov]x | o; return; }};"
            );
        }
        text
    }

    fn value(&mut self, shape: &Shape, depth: usize) -> Value {
        let room = depth > 0 && self.budget > 0;
        let mut count = if room { self.random.below(4).min(2) } else { 0 };
        if count > 0 {
            self.budget -= 1;
        }
        let depth = depth.saturating_sub(1);
        match shape {
            Shape::Int => Value::Int(self.random.below(6) as i64),
            Shape::Text => Value::Text(["", "a", "hi", "zz"][self.random.below(4)].to_string()),
            Shape::Truth => Value::Truth(self.random.one_in(2)),
            Shape::Param => {
                let argument = self.concrete(shape);
                self.value(&argument, depth)
            }
            Shape::Type(kind) => self.of_type(*kind, depth),
            Shape::Vector(element) | Shape::Sequence(element) | Shape::Array(element) => {
                let name = match shape {
                    Shape::Vector(_) => "vec",
                    Shape::Sequence(_) => "seq",
                    _ => {
                        count = 2;
                        "arr"
                    }
                };
                Value::Row(
                    name,
                    (0..count).map(|_| self.value(element, depth)).collect(),
                )
            }
            Shape::Set(element) => Value::Set(
                (0..count.min(1))
                    .map(|_| self.value(element, depth))
                    .collect(),
            ),
            Shape::Map(key, value) => Value::Map(
                (0..count)
                    .map(|_| (self.value(key, depth), self.value(value, depth)))
                    .collect(),
            ),
            Shape::Optional(held) if count > 0 => Value::Held(Box::new(self.value(held, depth))),
            Shape::Optional(_) => Value::Nil,
        }
    }

    fn of_type(&mut self, kind: usize, depth: usize) -> Value {
        match &self.types[kind] {
            Declaration::Record(fields) => {
                let fields = fields.clone();
                Value::Record(
                    kind,
                    fields
                        .iter()
                        .map(|field| self.value(field, depth))
                        .collect(),
                )
            }
            Declaration::Entry(variants) => {
                let variants = variants.clone();
                let tag = if depth == 0 {
                    0
                } else {
                    self.random.below(variants.len())
                };
                let held = variants[tag].as_ref().map(|held| self.value(held, depth));
                Value::Entry(kind, tag, held.map(Box::new))
            }
        }
    }

    /// Writes an expression that makes `value`, with the variables it needs.
    fn made(&mut self, value: &Value, shape: &Shape) -> String {
        let text = match (value, shape) {
            (Value::Int(value), _) => return value.to_string(),
            (Value::Text(value), _) => return format!("\"{value}\""),
            (Value::Truth(value), _) => return value.to_string(),
            (Value::Record(kind, values), _) => {
                let Declaration::Record(fields) = &self.types[*kind] else {
                    unreachable!("a record value has a record type");
                };
                let fields: Vec<_> = fields.iter().map(|field| self.concrete(field)).collect();
                let mut parts = Vec::new();
                for (at, (value, field)) in values.iter().zip(&fields).enumerate() {
                    parts.push(format!("f{at} = {}", self.made(value, field)));
                }
                format!("{{ {} }}", parts.join(", "))
            }
            (Value::Entry(kind, tag, held), _) => {
                let Declaration::Entry(variants) = &self.types[*kind] else {
                    unreachable!("an entry value has an entry type");
                };
                let payload = variants[*tag].as_ref().map(|held| self.concrete(held));
                match held.as_ref().zip(payload) {
                    Some((held, payload)) => {
                        let held = self.made(held, &payload);
                        format!("{}T{kind}::V{tag}({held})", self.prefix)
                    }
                    None => format!("{}T{kind}::V{tag}", self.prefix),
                }
            }
            (
                Value::Row(_, values),
                Shape::Vector(element) | Shape::Sequence(element) | Shape::Array(element),
            ) => {
                let parts: Vec<_> = values.iter().map(|part| self.made(part, element)).collect();
                format!("{{ {} }}", parts.join(", "))
            }
            (Value::Set(values), Shape::Set(element)) => {
                let parts: Vec<_> = values.iter().map(|part| self.made(part, element)).collect();
                format!("{{ {} }}", parts.join(", "))
            }
            (Value::Map(pairs), Shape::Map(key_shape, value_shape)) => {
                let mut parts = Vec::new();
                for (key, value) in pairs.iter().rev() {
                    let key = self.made(key, key_shape);
                    let value = self.made(value, value_shape);
                    parts.push(format!("{{ {key}, {value} }}"));
                }
                format!("{{ {} }}", parts.join(", "))
            }
            (Value::Held(held), Shape::Optional(inner)) => self.made(held, inner),
            (Value::Nil, _) => "nil".to_string(),
            _ => unreachable!("a value fits its shape"),
        };
        if !matches!(value, Value::Held(_) | Value::Nil) && self.random.one_in(2) {
            return text;
        }
        let name = self.variable(&self.used(shape), &text);
        format!("[mov]{name}")
    }

    fn variable(&mut self, kind: &str, value: &str) -> String {
        self.made += 1;
        let name = format!("v{}", self.made);
        let _ = writeln!(self.body, "var[mut] {name}: {kind} = {value};");
        name
    }

    fn print(&mut self, text: &str, shown: String) {
        let _ = writeln!(self.body, ".echo({text});");
        self.printed.push(shown);
    }

    fn act(&mut self, held: &mut Vec<(String, usize, Value)>) {
        let at = self.random.below(held.len());
        let (name, kind, value) = held[at].clone();
        let spelled = self.used(&Shape::Type(kind));
        match self.random.below(9) {
            0 => {
                let copy = self.variable(&spelled, &format!("[cln]{name}"));
                held.push((copy, kind, value));
            }
            1 => {
                held[at].0 = self.variable(&spelled, &format!("[mov]{name}"));
            }
            2 => {
                held[at].0 = self.variable(&spelled, &format!("pass{kind}([mov]{name})"));
            }
            3 => {
                let copy = self.variable(&spelled, &format!("lent{kind}([bor]{name})"));
                held.push((copy, kind, value));
            }
            4 => {
                let text = format!("size{kind}([cln]{name})");
                self.print(&text, value.size().to_string());
            }
            5 => {
                let mut values: Vec<Value> = (0..3).map(|_| self.of_type(kind, 2)).collect();
                values.push(value);
                let shape = Shape::Type(kind);
                let mut parts = Vec::new();
                for value in &values[..3] {
                    parts.push(self.made(value, &shape));
                }
                parts.push(format!("[cln]{name}"));
                let list = format!("{{ {} }}", parts.join(", "));
                let row = self.variable(&format!("vec[{spelled}]"), &list);
                let _ = writeln!(self.body, "{row}.sort();");
                values.sort();
                self.print(&row, Value::Row("vec", values).shown());
            }
            6 if self.tasks => {
                let channel = format!("c{}", self.made);
                let _ = writeln!(
                    self.body,
                    "var {channel}: chn[{spelled}];\n[>]send{kind}({channel}[tx], [cln]{name});"
                );
                let got = self.variable(&format!("opt[{spelled}]"), &format!("{channel}[rx]"));
                self.print(&got, Value::Held(Box::new(value)).shown());
            }
            7 if matches!(value, Value::Entry(..)) => {
                let other = self.of_type(kind, 2);
                let text = self.made(&other, &Shape::Type(kind));
                let other_name = self.variable(&spelled, &text);
                let same = format!("{name} == {other_name}");
                self.print(&same, (value == other).to_string());
                let copy = self.variable(&spelled, &format!("[cln]{name}"));
                self.print(&format!("{name} == {copy}"), "true".to_string());
            }
            _ => self.change(&mut held[at]),
        }
    }

    /// Gives a variable, one of its fields or the end of a vector a new value.
    fn change(&mut self, held: &mut (String, usize, Value)) {
        let (name, kind, value) = held;
        let Value::Record(_, values) = value else {
            let new = self.of_type(*kind, 3);
            let text = self.made(&new, &Shape::Type(*kind));
            let _ = writeln!(self.body, "{name} = {text};");
            *value = new;
            return;
        };
        let Declaration::Record(fields) = &self.types[*kind] else {
            unreachable!("a record value has a record type");
        };
        let at = self.random.below(values.len());
        let shape = self.concrete(&fields[at]);
        if let (Value::Row("vec", row), Shape::Vector(element)) = (&mut values[at], &shape) {
            let new = self.value(element, 2);
            let text = self.made(&new, element);
            let _ = writeln!(self.body, "{name}.f{at}.push({text});");
            row.push(new);
        } else {
            let new = self.value(&shape, 2);
            let text = self.made(&new, &shape);
            let _ = writeln!(self.body, "{name}.f{at} = {text};");
            values[at] = new;
        }
    }
}

/// The files of the program of a seed, and what it prints.
fn program(seed: u64, tasks: bool) -> (Vec<(&'static str, String)>, String) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    for _ in 0..4 {
        random.below(2);
    }
    let param = match random.below(4) {
        0 => Some(Shape::Int),
        1 => Some(Shape::Text),
        _ => None,
    };
    let place = random.below(3);
    let mut program = Program {
        random,
        types: Vec::new(),
        param,
        prefix: if place == 2 { "sub::" } else { "" },
        body: String::new(),
        printed: Vec::new(),
        made: 0,
        budget: 60,
        tasks,
    };
    program.declare();
    let types = program.type_text();
    let routines = program.routine_text();

    let mut held = Vec::new();
    for kind in 0..program.types.len() {
        let value = program.of_type(kind, 4);
        let shape = Shape::Type(kind);
        let text = program.made(&value, &shape);
        let name = program.variable(&program.used(&shape), &text);
        program.print(&name, value.shown());
        held.push((name, kind, value));
    }
    for _ in 0..10 {
        program.budget = program.budget.max(6);
        program.act(&mut held);
    }
    for (name, _, value) in &held {
        program.print(name, value.shown());
    }

    let mut files = Vec::new();
    let mut main = String::new();
    match place {
        0 => main.push_str(&types),
        1 => files.push(("src/types.fol", types)),
        _ => {
            main.push_str("use sub: loc = {\"../sub\"};\n");
            files.push(("sub/types.fol", types));
        }
    }
    let _ = write!(
        main,
        "{routines}pro[] main(): int = {{\n{}return 0;\n}};\n",
        program.body
    );
    files.push(("src/main.fol", main));
    let mut printed = program.printed.join("\n");
    printed.push('\n');
    (files, printed)
}

/// Builds and runs a program. Gives what went wrong.
fn check(name: &str, files: &[(&str, String)], printed: &str, ways: &[&[&str]]) -> Option<String> {
    let fixture = TempFixture::new("recursive_types");
    let package = fixture.path().join("program");
    for (path, text) in files {
        let path = package.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).expect("package folder");
        std::fs::write(path, text).expect("package file");
    }
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
    let shown = || {
        files
            .iter()
            .map(|(path, text)| format!("// {path}\n{text}"))
            .collect::<String>()
    };
    for way in ways {
        let build = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build", "--output", "plain"])
            .args(*way)
            .arg("--std-root")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/library"))
            .current_dir(&package)
            .env("FOL_CACHE_DIR", fixture.path().join("cache"))
            .output()
            .expect("run folc");
        if !build.status.success() {
            let message = String::from_utf8_lossy(&build.stderr).into_owned();
            return Some(format!(
                "{name} {way:?} is refused:\n{message}\n{}",
                shown()
            ));
        }
        let run = Command::new(package.join(".fol/install/bin/program"))
            .output()
            .expect("run the program");
        let got = String::from_utf8_lossy(&run.stdout);
        if got != printed || !run.status.success() {
            return Some(format!(
                "{name} {way:?} ends with {:?} and prints\n{got}{}\ninstead of\n{printed}\n{}",
                run.status.code(),
                String::from_utf8_lossy(&run.stderr),
                shown()
            ));
        }
    }
    None
}

fn check_seeds(seeds: std::ops::Range<u64>) {
    let next = AtomicUsize::new(seeds.start as usize);
    let failures: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let mut failures = Vec::new();
                    loop {
                        let seed = next.fetch_add(1, Ordering::Relaxed) as u64;
                        if seed >= seeds.end {
                            return failures;
                        }
                        let name = format!("seed {seed}");
                        let (files, printed) = program(seed, true);
                        let ways: [&[&str]; 2] = [&[], &["--release"]];
                        failures.extend(check(&name, &files, &printed, &ways));
                        let (files, printed) = program(seed, false);
                        let ways: [&[&str]; 1] = [&["--sanitize", "address"]];
                        failures.extend(check(&name, &files, &printed, &ways));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("no worker panics"))
            .collect()
    });
    let count = failures.len();
    let first: Vec<_> = failures.into_iter().take(4).collect();
    assert!(count == 0, "{count} programs fail\n{}", first.join("\n"));
}

/// A program that builds a tree of so many levels and runs `body` on it.
fn deep_program(levels: usize, body: &str) -> Vec<(&'static str, String)> {
    let text = format!(
        "typ Tree: rec = {{ value: int, below: vec[Tree] }};
fun chain(levels: int): Tree = {{
    var[mut] top: Tree = {{ value = 0, below = {{}} }};
    var[mut] level: int = 1;
    while (level < levels) {{
        var[mut] row: vec[Tree] = {{}};
        row.push([mov]top);
        top = {{ value = level, below = [mov]row }};
        level = level + 1;
    }};
    return [mov]top;
}};
pro[] main(): int = {{
    var[mut] deep: Tree = chain({levels});
{body}    return 0;
}};
"
    );
    vec![("src/main.fol", text)]
}

#[test]
fn a_tree_of_many_levels_is_copied_ordered_and_released() {
    let copied = "    var copy: Tree = [cln]deep;
    .echo(copy.value == deep.value);
";
    let ordered = "    var[mut] both: vec[Tree] = { [cln]deep, [mov]deep };
    both.sort();
    .echo(both[0].value == both[1].value);
";
    for body in [copied, ordered] {
        let files = deep_program(50_000, body);
        let failure = check("deep", &files, "true\n", &[&[], &["--release"]]);
        assert!(failure.is_none(), "{}", failure.unwrap_or_default());
    }
}

#[test]
fn a_tree_of_any_depth_is_copied_and_released() {
    let copied = "    var copy: Tree = [cln]deep;
    deep = { value = 1, below = {} };
    .echo(copy.value);
";
    let files = deep_program(1_000_000, copied);
    let failure = check("deep", &files, "999999\n", &[&[], &["--release"]]);
    assert!(failure.is_none(), "{}", failure.unwrap_or_default());
}

#[test]
fn a_tree_of_too_many_levels_ends_with_a_report() {
    let ordered = "    var[mut] both: vec[Tree] = { [cln]deep, [mov]deep };
    both.sort();
";
    let files = deep_program(1_000_000, ordered);
    for way in [&[][..], &["--release"]] {
        let report = check("deep", &files, "", &[way]).expect("the stack is too small");
        assert!(report.contains("ends with Some(101)"), "{report}");
        assert!(
            report.contains("fol runtime fault: stack overflow"),
            "{report}"
        );
    }
}

#[test]
fn random_recursive_types_do_what_the_model_does() {
    check_seeds(0..40);
}

/// The long form of the test above.
#[test]
#[ignore = "builds 1800 programs"]
fn many_random_recursive_types_do_what_the_model_does() {
    check_seeds(40..640);
}
