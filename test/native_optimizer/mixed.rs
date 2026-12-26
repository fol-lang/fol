//! Writes programs out of values of every kind: numbers of all widths, floats,
//! texts, records, entries, shells, vectors, closures and finalized values.

use super::random::Random;
use std::fmt::Write;

const WIDTHS: [(&str, i128, i128); 10] = [
    ("int", i64::MIN as i128, i64::MAX as i128),
    ("u8", 0, 255),
    ("i8", -128, 127),
    ("u16", 0, 65535),
    ("i16", -32768, 32767),
    ("u32", 0, u32::MAX as i128),
    ("i32", i32::MIN as i128, i32::MAX as i128),
    ("u64", 0, u64::MAX as i128),
    ("i128", i128::MIN, i128::MAX),
    ("u128", 0, i128::MAX),
];
const ROUTINES: usize = 4;
const DEEPEST: usize = 4;
/// How many statements a routine may run, about.
const MOST_WORK: usize = 6000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Type {
    Number(usize),
    Float,
    Short,
    Truth,
    Text,
    Record(usize),
    Entry(usize),
    /// The number is a place in `Program::rows`.
    Vector(usize),
    Array(usize),
    Step,
}

const INT: Type = Type::Number(0);
const SCALARS: [Type; 13] = [
    INT,
    Type::Number(1),
    Type::Number(2),
    Type::Number(3),
    Type::Number(4),
    Type::Number(5),
    Type::Number(6),
    Type::Number(7),
    Type::Number(8),
    Type::Number(9),
    Type::Float,
    Type::Short,
    Type::Truth,
];

#[derive(Clone)]
struct Name {
    text: String,
    kind: Type,
    open: bool,
    /// Whether the value is always a place in a row.
    place: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Plain,
    Shell,
    Fails(Type),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Passing {
    Value,
    Loan,
    Change,
}

#[derive(Clone)]
struct Signature {
    params: Vec<(Type, Passing)>,
    result: Type,
    outcome: Outcome,
    pure: bool,
    recursive: bool,
    work: usize,
}

struct Program {
    random: Random,
    records: Vec<Vec<Type>>,
    entries: Vec<Vec<Option<Type>>>,
    /// The elements of the vectors and arrays.
    rows: Vec<Type>,
    routines: Vec<Signature>,
    /// Whether a routine may fault.
    risky: bool,
    text: String,
}

/// The statements of one routine.
struct Body<'a> {
    program: &'a mut Program,
    text: String,
    made: usize,
    pure: bool,
    result: Type,
    outcome: Outcome,
    /// How often the statement that is written runs, and the sum of all.
    times: usize,
    work: usize,
}

impl Program {
    fn below(&mut self, end: usize) -> usize {
        self.random.below(end)
    }

    fn one_in(&mut self, count: usize) -> bool {
        self.below(count) == 0
    }

    fn scalar(&mut self) -> Type {
        match self.below(3) {
            0 => INT,
            _ => SCALARS[self.random.below(SCALARS.len())],
        }
    }

    fn kind(&mut self) -> Type {
        match self.below(12) {
            0 | 1 => Type::Record(self.random.below(self.records.len())),
            2 => Type::Entry(self.random.below(self.entries.len())),
            3 => Type::Text,
            4 => Type::Vector(self.random.below(self.rows.len())),
            5 => Type::Array(self.random.below(self.rows.len())),
            _ => self.scalar(),
        }
    }

    fn name_of(&self, kind: Type) -> String {
        match kind {
            Type::Number(at) => WIDTHS[at].0.into(),
            Type::Float => "flt".into(),
            Type::Short => "f32".into(),
            Type::Truth => "bol".into(),
            Type::Text => "str".into(),
            Type::Record(at) => format!("R{at}"),
            Type::Entry(at) => format!("E{at}"),
            Type::Vector(at) => format!("vec[{}]", self.name_of(self.rows[at])),
            Type::Array(at) => format!("arr[{}, 8]", self.name_of(self.rows[at])),
            Type::Step => "{fun (x: int): int}".into(),
        }
    }

    /// A value that needs no names.
    fn literal(&mut self, kind: Type) -> String {
        match kind {
            Type::Number(at) => {
                let (_, low, high) = WIDTHS[at];
                let number = match self.below(12) {
                    0 => low,
                    1 => high,
                    2 => high / 2 + 1,
                    3 => 1i128 << self.below(100),
                    4 => (1i128 << self.below(100)) - 1,
                    5 => -(1i128 << self.below(100)),
                    6 => -(self.below(20) as i128),
                    _ => self.below(20) as i128,
                };
                match number.clamp(low, high) {
                    i128::MIN => "-170141183460469231731687303715884105728".into(),
                    number => number.to_string(),
                }
            }
            Type::Float => {
                const FLOATS: [&str; 14] = [
                    "0.0",
                    "-0.0",
                    "1.0",
                    "-1.0",
                    "0.5",
                    "2.0",
                    "3.25",
                    "-7.75",
                    "100.0",
                    "0.1",
                    "1000000007.0",
                    "123456789.125",
                    "-0.001",
                    "9007199254740993.0",
                ];
                self.random.pick(&FLOATS).into()
            }
            Type::Short => self
                .random
                .pick(&["0.0", "-0.0", "1.0", "0.5", "-2.25", "0.1", "1000.0"])
                .into(),
            Type::Truth => self.random.pick(&["true", "false"]).into(),
            Type::Text => self
                .random
                .pick(&[
                    "\"\"",
                    "\"a\"",
                    "\"word\"",
                    "\"1\"",
                    "\"some longer text to hold\"",
                ])
                .into(),
            Type::Record(at) => {
                let fields = self.records[at].clone();
                let values: Vec<String> = fields
                    .iter()
                    .enumerate()
                    .map(|(at, &field)| format!("f{at} = {}", self.literal(field)))
                    .collect();
                format!("{{ {} }}", values.join(", "))
            }
            Type::Entry(at) => {
                let variant = self.random.below(self.entries[at].len());
                match self.entries[at][variant] {
                    Some(kind) => format!("E{at}::V{variant}({})", self.literal(kind)),
                    None => format!("E{at}::V{variant}"),
                }
            }
            Type::Vector(at) | Type::Array(at) => {
                let kind = self.rows[at];
                let values: Vec<String> = (0..8).map(|_| self.literal(kind)).collect();
                format!("{{ {} }}", values.join(", "))
            }
            Type::Step => {
                let by = self.below(9);
                format!("fun(x: int)[]: int = {{ return .wrapping_mul(x, {by}); }}")
            }
        }
    }

    /// What of a name can be read or set as a value of the kind.
    fn parts(&mut self, name: &Name, wanted: Type, index: &str, found: &mut Vec<String>) {
        let mut open = vec![(name.text.clone(), name.kind, 0)];
        while let Some((text, kind, depth)) = open.pop() {
            if kind == wanted {
                found.push(text.clone());
            }
            if depth == 3 {
                continue;
            }
            match kind {
                Type::Record(at) => {
                    for (field, &kind) in self.records[at].iter().enumerate() {
                        open.push((format!("{text}.f{field}"), kind, depth + 1));
                    }
                }
                Type::Vector(at) | Type::Array(at) => {
                    open.push((format!("{text}[{index}]"), self.rows[at], depth + 1));
                }
                _ => {}
            }
        }
    }
}

impl Body<'_> {
    fn below(&mut self, end: usize) -> usize {
        self.program.random.below(end)
    }

    fn one_in(&mut self, count: usize) -> bool {
        self.below(count) == 0
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        self.program.random.pick(items)
    }

    fn fresh(&mut self, start: &str) -> String {
        self.made += 1;
        format!("{start}{}", self.made)
    }

    fn line(&mut self, text: &str) {
        self.text += text;
        self.text.push('\n');
        self.work += self.times;
    }

    /// A place in a row of eight.
    fn index(&mut self, names: &[Name]) -> String {
        let places: Vec<&Name> = names.iter().filter(|name| name.place).collect();
        if !places.is_empty() && !self.one_in(4) {
            return places[self.program.random.below(places.len())].text.clone();
        }
        let numbers: Vec<&Name> = names.iter().filter(|name| name.kind == INT).collect();
        if numbers.is_empty() || self.one_in(3) {
            return self.below(8).to_string();
        }
        let name = &numbers[self.program.random.below(numbers.len())].text;
        match self.program.risky && self.program.one_in(30) {
            true => name.clone(),
            false => format!(".bit_and({name}, 7)"),
        }
    }

    fn part(&mut self, names: &[Name], kind: Type, open: bool) -> Option<String> {
        let index = self.index(names);
        let mut found = Vec::new();
        for name in names.iter().filter(|name| name.open || !open) {
            self.program.parts(name, kind, &index, &mut found);
        }
        (!found.is_empty()).then(|| found[self.program.random.below(found.len())].clone())
    }

    /// A literal that has its type wherever it stands.
    fn constant(&mut self, kind: Type, depth: usize) -> String {
        let value = self.program.literal(kind);
        match kind {
            Type::Text => format!("at_str({value})"),
            Type::Number(1..) | Type::Short if depth > 0 => {
                format!("at_{}({value})", self.program.name_of(kind))
            }
            _ => value,
        }
    }

    fn value(&mut self, names: &[Name], kind: Type, depth: usize) -> String {
        if depth >= 3 || self.one_in(3) {
            if !self.one_in(4) {
                if let Some(part) = self.part(names, kind, false) {
                    return part;
                }
            }
            return self.constant(kind, depth);
        }
        match kind {
            INT => self.number(names, depth + 1),
            Type::Number(at) => self.narrow(names, at, depth + 1),
            Type::Float => self.float(names, depth + 1),
            Type::Truth => self.truth(names, depth + 1),
            Type::Short => {
                let (one, two) = (
                    self.value(names, kind, depth + 1),
                    self.value(names, kind, depth + 1),
                );
                format!("({one} {} {two})", self.pick(&["+", "-", "*", "/"]))
            }
            Type::Text => self.words(names, depth + 1),
            Type::Record(at) => {
                let fields = self.program.records[at].clone();
                let values: Vec<String> = fields
                    .iter()
                    .enumerate()
                    .map(|(at, &field)| format!("f{at} = {}", self.value(names, field, depth + 1)))
                    .collect();
                format!("{{ {} }}", values.join(", "))
            }
            Type::Entry(at) => {
                let variant = self.program.random.below(self.program.entries[at].len());
                match self.program.entries[at][variant] {
                    Some(kind) => {
                        let value = self.value(names, kind, depth + 1);
                        format!("E{at}::V{variant}({value})")
                    }
                    None => format!("E{at}::V{variant}"),
                }
            }
            Type::Vector(_) | Type::Array(_) | Type::Step => self
                .part(names, kind, false)
                .unwrap_or_else(|| self.program.literal(kind)),
        }
    }

    fn number(&mut self, names: &[Name], depth: usize) -> String {
        let (one, two) = (self.value(names, INT, depth), self.value(names, INT, depth));
        const BY: [&str; 16] = [
            "2", "3", "4", "5", "7", "8", "9", "10", "16", "60", "100", "255", "1000", "4096",
            "-3", "-8",
        ];
        let by = self.pick(&BY);
        match self.below(24) {
            0..=3 => {
                let mode = self.pick(&["wrapping", "wrapping", "saturating"]);
                let act = self.pick(&["add", "sub", "mul"]);
                format!(".{mode}_{act}({one}, {two})")
            }
            4 | 5 => {
                let act = self.pick(&["bit_and", "bit_or", "bit_xor", "min", "max"]);
                format!(".{act}({one}, {two})")
            }
            6 => {
                let act = self.pick(&["shl", "shr", "ushr"]);
                match self.one_in(2) {
                    true => format!(".{act}({one}, {})", self.below(64)),
                    false => format!(".{act}({one}, .bit_and({two}, 63))"),
                }
            }
            7 => format!(".{}({one}, {two})", self.pick(&["rotl", "rotr"])),
            8 => format!(
                ".{}({one})",
                self.pick(&["pop_count", "clz", "ctz", "bit_not"])
            ),
            9 | 10 => format!("({one} / {by})"),
            11 | 12 => format!("({one} % {by})"),
            13 => {
                let act = self.pick(&["/", "%"]);
                format!("({one} {act} .bit_or(.bit_and({two}, 255), 1))")
            }
            14 => format!(
                "({one} % 100003 {} {two} % 1009)",
                self.pick(&["+", "-", "*"])
            ),
            15 => format!("of_flt({})", self.value(names, Type::Float, depth)),
            16 => format!(".flt_to_int({})", self.value(names, Type::Float, depth)),
            17 => format!(".len({})", self.value(names, Type::Text, depth)),
            18 if self.program.risky => {
                format!("({one} {} {two})", self.pick(&["+", "-", "*", "/", "%"]))
            }
            19 => {
                let truth = self.truth(names, depth);
                format!("pick_int({truth}, {one}, {two})")
            }
            20 => match names.iter().find(|name| name.kind == Type::Step) {
                Some(step) => format!("{}({one})", step.text),
                None => one,
            },
            _ => {
                let at = 1 + self.below(WIDTHS.len() - 1);
                let value = self.value(names, Type::Number(at), depth);
                format!("of_{}({value})", WIDTHS[at].0)
            }
        }
    }

    fn narrow(&mut self, names: &[Name], at: usize, depth: usize) -> String {
        let (width, low, _) = WIDTHS[at];
        let kind = Type::Number(at);
        let one = self.value(names, kind, depth);
        let two = match self.part(names, kind, false) {
            Some(part) => part,
            None => return format!("to_{width}({})", self.value(names, INT, depth)),
        };
        let by = 2 + self.below(99);
        match self.below(9) {
            0 => format!("({one} / {by})"),
            1 => format!("({one} % {by})"),
            2 => format!("({one} / 2 + {two} / 2)"),
            3 if low < 0 => format!("({one} / 2 - {two} / 2)"),
            4 => format!("({one} % 12) * ({two} % 11)"),
            5 if self.program.risky => {
                format!("({one} {} {two})", self.pick(&["+", "-", "*", "/", "%"]))
            }
            6 => {
                let truth = self.truth(names, depth);
                format!("pick_{width}({truth}, {one}, {two})")
            }
            _ => format!("to_{width}({})", self.value(names, INT, depth)),
        }
    }

    fn float(&mut self, names: &[Name], depth: usize) -> String {
        let kind = Type::Float;
        let (one, two) = (
            self.value(names, kind, depth),
            self.value(names, kind, depth),
        );
        match self.below(12) {
            0..=5 => format!("({one} {} {two})", self.pick(&["+", "-", "*", "/"])),
            6 => {
                let act = self.pick(&[
                    "sqrt",
                    "flt_abs",
                    "flt_floor_f",
                    "flt_ceil_f",
                    "flt_trunc_f",
                ]);
                format!(".{act}({one})")
            }
            7 => format!(".flt_copysign({one}, {two})"),
            8 => {
                let truth = self.truth(names, depth);
                format!("pick_flt({truth}, {one}, {two})")
            }
            9 => format!(".flt_from_bits({})", self.value(names, INT, depth)),
            _ => format!(".int_to_flt({})", self.value(names, INT, depth)),
        }
    }

    fn words(&mut self, names: &[Name], depth: usize) -> String {
        let one = self.value(names, Type::Text, depth);
        match self.below(4) {
            0 => format!(".int_to_str({})", self.value(names, INT, depth)),
            1 => format!(
                ".str_sub({one}, {}, {})",
                self.below(6),
                self.program.random.below(9)
            ),
            _ => {
                let two = self.value(names, Type::Text, depth);
                format!("clip({one} + {two})")
            }
        }
    }

    fn truth(&mut self, names: &[Name], depth: usize) -> String {
        if depth < 3 && self.one_in(4) {
            let (one, two) = (self.truth(names, depth + 1), self.truth(names, depth + 1));
            return format!("(({one}) {} ({two}))", self.pick(&["and", "or"]));
        }
        match self.below(9) {
            0 => match self.part(names, Type::Truth, false) {
                Some(part) => format!("{}{part}", self.pick(&["", "not "])),
                None => "true".into(),
            },
            1 => format!(
                ".{}({})",
                self.pick(&["is_nan", "is_inf", "flt_is_finite"]),
                self.value(names, Type::Float, depth)
            ),
            2 => format!(
                ".ult({}, {})",
                self.value(names, INT, depth),
                self.value(names, INT, depth)
            ),
            _ => {
                let kind = match self.below(8) {
                    0 => Type::Text,
                    1 | 2 => Type::Float,
                    _ => match self.program.scalar() {
                        Type::Truth => INT,
                        kind => kind,
                    },
                };
                let one = self
                    .part(names, kind, false)
                    .unwrap_or_else(|| self.value(names, INT, depth));
                let test = self.pick(&["<", "<=", ">", ">=", "==", "!="]);
                match self.part(names, kind, false) {
                    Some(two) if two != one && self.one_in(2) => format!("{one} {test} {two}"),
                    Some(_) => format!("{one} {test} {}", self.constant(kind, 1)),
                    None => format!("{one} {test} {}", self.program.literal(INT)),
                }
            }
        }
    }

    /// Leaves the routine with a value.
    fn leave(&mut self, names: &[Name]) {
        let (kind, outcome, other) = (self.result, self.outcome, self.one_in(2));
        match outcome {
            Outcome::Fails(kind) if other => {
                let value = self.value(names, kind, 1);
                self.line(&format!("report {value};"));
            }
            Outcome::Shell if other => self.line("return nil;"),
            _ => {
                let value = self.value(names, kind, 1);
                let name = self.fresh("r");
                let kind = self.program.name_of(kind);
                self.line(&format!("var {name}: {kind} = {value};\nreturn {name};"));
            }
        }
    }

    fn block(&mut self, names: &[Name], depth: usize, loops: usize) {
        let mut names = names.to_vec();
        for _ in 0..=self.below(5) {
            self.statement(&mut names, depth, loops);
        }
        let end = self.fresh("e");
        self.line(&format!("var {end}: int = 0;"));
    }

    fn declare(&mut self, names: &mut Vec<Name>, kind: Type) {
        let (name, value) = (self.fresh("v"), self.value(names, kind, 0));
        let spelled = self.program.name_of(kind);
        self.line(&format!("var[mut] {name}: {spelled} = {value};"));
        names.push(Name {
            text: name,
            kind,
            open: true,
            place: false,
        });
    }

    fn assign(&mut self, names: &[Name]) {
        let kind = match self.below(3) {
            0 => self.program.kind(),
            _ => self.program.scalar(),
        };
        if let Some(part) = self.part(names, kind, true) {
            let value = self.value(names, kind, 0);
            self.line(&format!("{part} = {value};"));
        }
    }

    /// Calls a routine from before and does something with its outcome.
    fn call(&mut self, names: &mut Vec<Name>) {
        let known = self.program.routines.len();
        if known == 0 {
            return;
        }
        let at = self.below(known);
        let routine = self.program.routines[at].clone();
        if self.pure && !routine.pure || self.work + self.times * routine.work > MOST_WORK {
            return;
        }
        let Some(arguments) = self.arguments(names, &routine) else {
            return;
        };
        let call = format!("f{at}({arguments})");
        self.work += self.times * routine.work;
        let (name, kind) = (self.fresh("c"), self.program.name_of(routine.result));
        match routine.outcome {
            Outcome::Plain => self.line(&format!("var[mut] {name}: {kind} = {call};")),
            Outcome::Fails(_) => {
                let other = self.program.literal(routine.result);
                let other = match (self.outcome, routine.outcome) {
                    (Outcome::Fails(one), Outcome::Fails(two)) if one == two => "report".into(),
                    _ => other,
                };
                match routine.result {
                    Type::Record(_) | Type::Entry(_) | Type::Vector(_) | Type::Array(_) => {
                        self.line(&format!(
                            "if (check({call})) {{ sum = .wrapping_add(sum, 77); }};"
                        ));
                        return;
                    }
                    _ => self.line(&format!("var[mut] {name}: {kind} = {call} || {other};")),
                }
            }
            Outcome::Shell => {
                let start = self.program.literal(routine.result);
                self.line(&format!(
                    "var[mut] {name}: {kind} = {start};\nwhen({call}) {{ on(held) {{ {name} = held; }} * {{ sum = .wrapping_mul(sum, 5); }} }};"
                ));
            }
        }
        names.push(Name {
            text: name,
            kind: routine.result,
            open: true,
            place: false,
        });
    }

    fn arguments(&mut self, names: &[Name], routine: &Signature) -> Option<String> {
        let mut rest = names.to_vec();
        let mut loans = Vec::new();
        for &(kind, passing) in &routine.params {
            if passing == Passing::Value {
                loans.push(None);
                continue;
            }
            let open = passing == Passing::Change;
            let at = rest
                .iter()
                .rposition(|name| name.kind == kind && (name.open || !open))?;
            loans.push(Some(rest.remove(at).text));
        }
        let mut values = Vec::new();
        for (&(kind, passing), loan) in routine.params.iter().zip(loans) {
            values.push(match (passing, loan) {
                (Passing::Change, Some(name)) => format!("[mut, bor]{name}"),
                (Passing::Loan, Some(name)) => format!("[bor]{name}"),
                _ => self.value(&rest, kind, 1),
            });
        }
        if routine.recursive {
            values.insert(0, self.below(5).to_string());
        }
        Some(values.join(", "))
    }

    fn repeat(&mut self, names: &[Name], depth: usize, loops: usize) {
        let mut names = names.to_vec();
        let (count, most) = (self.fresh("n"), 1 + self.below(13));
        let at = match self.below(3) {
            0 => self.below(WIDTHS.len()),
            _ => 0,
        };
        let (kind, form) = (Type::Number(at), self.below(8));
        let truth = match self.one_in(4) {
            true => format!(" and ({})", self.truth(&names, 1)),
            false => String::new(),
        };
        let bound = match (at, self.one_in(3)) {
            (0, true) => format!(".bit_and({}, 15)", self.value(&names, INT, 1)),
            _ => most.to_string(),
        };
        if form == 6 {
            let rows: Vec<Name> = names
                .iter()
                .filter(|name| matches!(name.kind, Type::Vector(_)))
                .cloned()
                .collect();
            if let Some(row) = rows.first() {
                let Type::Vector(at) = row.kind else { return };
                self.line(&format!("loop ({count} in {}) {{", row.text));
                names.retain(|name| name.text != row.text);
                names.push(Name {
                    text: count,
                    kind: self.program.rows[at],
                    open: false,
                    place: false,
                });
                self.inside(&names, depth, loops, 8);
                self.line("};");
                return;
            }
        }
        let width = WIDTHS[at].0;
        let step = 1 + self.below(3) * self.below(2);
        names.push(Name {
            text: count.clone(),
            kind,
            open: false,
            place: at == 0 && form < 3 && most <= 8 && bound == most.to_string(),
        });
        match form {
            0..=2 => {
                self.line(&format!(
                    "var[mut] {count}: {width} = 0;\nloop ({count} < {bound}{truth}) {{"
                ));
                self.inside(&names, depth, loops, most);
                self.line(&format!("{count} = {count} + {step};\n}};"));
            }
            3 | 7 => {
                self.line(&format!(
                    "var[mut] {count}: {width} = {most};\nloop ({count} > 0{truth}) {{\n{count} = {count} - 1;"
                ));
                self.inside(&names, depth, loops, most);
                self.line("};");
            }
            4 => {
                self.line(&format!(
                    "var[mut] {count}: {width} = 0;\nloop (true) {{\n{count} = {count} + {step};\nif ({count} >= {most}) {{ break; }};"
                ));
                self.inside(&names, depth, loops, most);
                self.line("};");
            }
            _ => {
                self.line(&format!(
                    "var[mut] {count}: {width} = 1;\nloop ({count} != {most} and {count} < 14{truth}) {{\n{count} = {count} + 1;"
                ));
                self.inside(&names, depth, loops, 13);
                self.line("};");
            }
        }
    }

    fn inside(&mut self, names: &[Name], depth: usize, loops: usize, times: usize) {
        let before = self.times;
        self.times *= times;
        self.block(names, depth + 1, loops + 1);
        self.times = before;
    }

    fn choose(&mut self, names: &[Name], depth: usize, loops: usize) {
        let entry = names
            .iter()
            .rev()
            .find(|name| matches!(name.kind, Type::Entry(_)));
        if let (Some(name), true) = (entry.cloned(), self.one_in(2)) {
            let Type::Entry(at) = name.kind else { return };
            self.line(&format!("when({}) {{", name.text));
            let variants = self.program.entries[at].clone();
            for (variant, payload) in variants.iter().enumerate() {
                let mut names = names.to_vec();
                names.retain(|other| other.text != name.text);
                match payload {
                    Some(kind) => {
                        let held = self.fresh("h");
                        self.line(&format!("is(E{at}::V{variant}({held})) {{"));
                        names.push(Name {
                            text: held,
                            kind: *kind,
                            open: false,
                            place: false,
                        });
                    }
                    None => self.line(&format!("is(E{at}::V{variant}) {{")),
                }
                self.block(&names, depth + 1, loops);
                self.line("}");
            }
            self.line("};");
            return;
        }
        let at = self.below(8);
        let value = self.part(names, Type::Number(at), false);
        let Some(value) = value else { return };
        let value = match value.starts_with('p') {
            true => format!("at_{}({value})", WIDTHS[at].0),
            false => value,
        };
        self.line(&format!("when({value}) {{"));
        let mut from = self.below(4);
        for _ in 0..=self.below(6) {
            self.line(&format!("is({from}) {{"));
            self.block(names, depth + 1, loops);
            self.line("}");
            from += 1 + self.below(3) * self.below(2);
        }
        self.line("* {");
        self.block(names, depth + 1, loops);
        self.line("}\n};");
    }

    fn statement(&mut self, names: &mut Vec<Name>, depth: usize, loops: usize) {
        if self.work > MOST_WORK {
            return;
        }
        match self.below(26) {
            0..=2 => {
                let kind = self.program.kind();
                self.declare(names, kind);
            }
            3 => {
                let (name, by) = (self.fresh("v"), self.fresh("k"));
                let value = self.value(names, INT, 1);
                self.line(&format!(
                    "var {by}: int = {value};\nvar[mut] {name}: {{fun (x: int): int}} = fun(x: int)[{by}[cpy]]: int = {{ return .wrapping_add(.wrapping_mul(x, 3), {by}); }};"
                ));
                names.push(Name {
                    text: name,
                    kind: Type::Step,
                    open: false,
                    place: false,
                });
            }
            4..=7 if depth < DEEPEST => {
                let truth = self.truth(names, 0);
                self.line(&format!("if ({truth}) {{"));
                self.block(names, depth + 1, loops);
                if self.one_in(2) {
                    self.line("} else {");
                    self.block(names, depth + 1, loops);
                }
                self.line("};");
            }
            8..=10 if depth < DEEPEST && loops < 3 => self.repeat(names, depth, loops),
            11 if depth < DEEPEST => self.choose(names, depth, loops),
            12 if loops > 0 => {
                let truth = self.truth(names, 1);
                self.line(&format!("if ({truth}) {{ break; }};"));
            }
            13 if depth > 0 && self.one_in(3) => {
                let truth = self.truth(names, 1);
                self.line(&format!("if ({truth}) {{"));
                self.leave(names);
                self.line("};");
            }
            14 | 15 => self.call(names),
            16 if !self.pure && self.times < 20 => {
                let kind = match self.program.kind() {
                    Type::Step => INT,
                    kind => kind,
                };
                if let Some(part) = self.part(names, kind, false) {
                    let (name, kind) = (self.fresh("s"), self.program.name_of(kind));
                    self.line(&format!("var {name}: {kind} = .echo({part});"));
                }
            }
            17 if !self.pure && self.times < 20 => {
                let (name, value) = (self.fresh("d"), self.value(names, INT, 1));
                self.line(&format!("var {name}: Ended = {{ mark = {value} }};"));
            }
            18 => {
                let rows: Vec<Name> = names
                    .iter()
                    .filter(|name| name.open && matches!(name.kind, Type::Vector(_)))
                    .cloned()
                    .collect();
                if let Some(row) = rows.last() {
                    let Type::Vector(at) = row.kind else { return };
                    let rest: Vec<Name> = names
                        .iter()
                        .filter(|name| name.text != row.text)
                        .cloned()
                        .collect();
                    let value = self.value(&rest, self.program.rows[at], 1);
                    let kind = self.program.name_of(self.program.rows[at]);
                    let name = self.fresh("q");
                    self.line(&format!(
                        "var {name}: {kind} = {value};\n{}.push({name});",
                        row.text
                    ));
                }
            }
            19 | 20 => {
                let value = self.value(names, INT, 0);
                self.line(&format!(
                    "sum = .wrapping_add(.wrapping_mul(sum, 31), {value});"
                ));
            }
            _ => self.assign(names),
        }
    }
}

const START: &str = r#"use std: pkg = {"std"};

typ Ended()(fin): rec = { mark: int };
pro (Ended)finalize(): non = { .echo(self.mark); return; };
fun[] clip(text: str): str = { return .str_sub(text, 0, 40); };
fun[] of_int(x: int): int = { return x; };
fun[] of_flt(x: flt): int = { if (.is_nan(x)) { return 99; }; return .flt_bits(x); };
fun[] of_f32(x: f32): int = {
    if (x != x) { return 98; };
    if (x > 100.0) { return 5; };
    if (x > 1.0) { return 4; };
    if (x > 0.0) { return 3; };
    if (x + 1.0 < 0.0) { return 2; };
    return 1;
};
fun[] of_bol(x: bol): int = { if (x) { return 1; }; return 0; };
fun[] of_str(x: str): int = { return .len(x) * 7 + .str_find(x, "1"); };
fun[] of_u64(x: u64): int = { return .narrow(x) || -7; };
fun[] of_i128(x: i128): int = { return .narrow(x % 1000000000000000003) || -7; };
fun[] of_u128(x: u128): int = { return .narrow(x % 1000000000000000003) || -7; };
fun[] to_u8(x: int): u8 = { return .narrow(.bit_and(x, 255)) || 0; };
fun[] to_u16(x: int): u16 = { return .narrow(.bit_and(x, 65535)) || 0; };
fun[] to_u32(x: int): u32 = { return .narrow(.bit_and(x, 4294967295)) || 0; };
fun[] to_i8(x: int): i8 = { return .narrow(.shr(.shl(x, 56), 56)) || 0; };
fun[] to_i16(x: int): i16 = { return .narrow(.shr(.shl(x, 48), 48)) || 0; };
fun[] to_i32(x: int): i32 = { return .narrow(x) || 77; };
fun[] to_u64(x: int): u64 = {
    var low: u64 = .narrow(.bit_and(x, 9223372036854775807)) || 0;
    if (x < 0) { return low + 9223372036854775808; };
    return low;
};
fun[] to_i128(x: int): i128 = { var wide: i128 = .widen(x); return wide * wide / 3 - wide * 5; };
fun[] to_u128(x: int): u128 = {
    var low: u128 = .narrow(.bit_and(x, 9223372036854775807)) || 0;
    return low * low + 5;
};
"#;

/// Adds the values of a name to `sum`.
fn summed(program: &Program, text: &str, kind: Type, out: &mut String) {
    let value = match kind {
        Type::Record(at) => {
            for (field, &kind) in program.records[at].iter().enumerate() {
                summed(program, &format!("{text}.f{field}"), kind, out);
            }
            return;
        }
        Type::Vector(at) | Type::Array(at) => {
            for place in 0..8 {
                let part = format!("{text}[{place}]");
                summed(program, &part, program.rows[at], out);
            }
            return;
        }
        Type::Step => format!("{text}(sum)"),
        Type::Entry(at) => format!("of_E{at}({text})"),
        kind => format!("of_{}({text})", program.name_of(kind)),
    };
    let _ = writeln!(out, "sum = .wrapping_add(.wrapping_mul(sum, 31), {value});");
}

fn declare_types(program: &mut Program) {
    for at in 0..4 {
        let count = 1 + program.below(7);
        let fields: Vec<Type> = (0..count)
            .map(|_| match program.below(10) {
                0 if at > 0 => Type::Record(program.random.below(at)),
                1 => Type::Text,
                _ => program.scalar(),
            })
            .collect();
        let spelled: Vec<String> = fields
            .iter()
            .enumerate()
            .map(|(at, &kind)| format!("f{at}: {}", program.name_of(kind)))
            .collect();
        let _ = writeln!(
            program.text,
            "typ R{at}: rec = {{ {} }};",
            spelled.join(", ")
        );
        program.records.push(fields);
    }
    for at in 0..2 {
        let count = 2 + program.below(4);
        let (mut spelled, mut hashed) = (String::new(), String::new());
        let mut variants = Vec::new();
        for variant in 0..count {
            let payload = match program.below(6) {
                0 => None,
                1 | 2 => Some(Type::Record(program.random.below(program.records.len()))),
                3 => Some(Type::Text),
                _ => Some(program.scalar()),
            };
            variants.push(payload);
            let Some(kind) = payload else {
                let _ = write!(spelled, " var V{variant};");
                let _ = writeln!(hashed, "is(E{at}::V{variant}) {{ sum = {variant}; }}");
                continue;
            };
            let (name, value) = (program.name_of(kind), program.literal(kind));
            let _ = write!(spelled, " var V{variant}: {name} = {value};");
            let mut inner = String::new();
            summed(program, "held", kind, &mut inner);
            let _ = writeln!(
                hashed,
                "is(E{at}::V{variant}(held)) {{ sum = {variant};\n{inner}}}"
            );
        }
        program.entries.push(variants);
        let _ = write!(
            program.text,
            "typ E{at}: ent = {{{spelled} }};\nfun[] of_E{at}(x: E{at}): int = {{\nvar[mut] sum: int = 0;\nwhen(x) {{\n{hashed}}};\nreturn sum;\n}};\n"
        );
    }
    for _ in 0..4 {
        let kind = match program.below(4) {
            0 => Type::Record(program.random.below(program.records.len())),
            1 => Type::Text,
            _ => program.scalar(),
        };
        program.rows.push(kind);
    }
}

fn routine(program: &mut Program) {
    let at = program.routines.len();
    let count = program.below(9) + program.below(2) * program.below(12);
    let pure = program.one_in(3);
    let params: Vec<(Type, Passing)> = (0..count)
        .map(|_| {
            let kind = program.kind();
            let whole = matches!(
                kind,
                Type::Record(_) | Type::Entry(_) | Type::Vector(_) | Type::Array(_)
            );
            let passing = match program.below(5) {
                0 if whole => Passing::Loan,
                1 if whole && !pure => Passing::Change,
                _ => Passing::Value,
            };
            (kind, passing)
        })
        .collect();
    let mut names: Vec<Name> = params
        .iter()
        .enumerate()
        .map(|(at, &(kind, passing))| Name {
            text: format!("p{at}"),
            kind,
            open: passing == Passing::Change,
            place: false,
        })
        .collect();
    let result = program.kind();
    let outcome = match (program.below(6), result) {
        (0, Type::Record(_) | Type::Entry(_) | Type::Vector(_) | Type::Array(_)) => Outcome::Plain,
        (0, _) => Outcome::Shell,
        (1, _) => Outcome::Fails(match program.kind() {
            Type::Vector(_) | Type::Array(_) => INT,
            kind => kind,
        }),
        _ => Outcome::Plain,
    };
    let recursive = program.one_in(5);
    let mut body = Body {
        program,
        text: String::new(),
        made: 0,
        pure,
        result,
        outcome,
        times: 1,
        work: 1,
    };
    for _ in 0..body.below(12) {
        let kind = body.program.kind();
        body.declare(&mut names, kind);
    }
    for _ in 0..4 + body.below(10) {
        body.statement(&mut names, 0, 0);
    }
    let mut signature = Signature {
        params,
        result,
        outcome,
        pure,
        recursive,
        work: body.work,
    };
    if recursive {
        let arguments = body.arguments(&names, &signature);
        if let (Some(arguments), Outcome::Plain) = (arguments, outcome) {
            let rest = arguments.split_once(',').map_or("", |(_, rest)| rest);
            let comma = if rest.is_empty() { "" } else { "," };
            let kind = body.program.name_of(result);
            body.line(&format!(
                "if (depth > 0) {{\nvar again: {kind} = f{at}(depth - 1{comma}{rest});"
            ));
            let mut inner = String::new();
            summed(body.program, "again", result, &mut inner);
            body.text += &inner;
            body.line("};");
        }
        signature.work *= 6;
    }
    let mut end = String::new();
    for name in &names {
        summed(body.program, &name.text, name.kind, &mut end);
    }
    body.text += &end;
    let loud = !pure;
    if loud {
        body.line(".echo(sum);");
    }
    if result == INT && outcome == Outcome::Plain {
        body.line("return sum;");
    } else {
        body.outcome = match outcome {
            Outcome::Fails(_) => Outcome::Plain,
            other => other,
        };
        body.leave(&names);
        if let Outcome::Fails(kind) = outcome {
            let value = body.program.literal(kind);
            body.text = format!(
                "if (.bit_and(sum, 3) == 9) {{ report {value}; }};\n{}",
                body.text
            );
        }
    }
    let text = body.text;
    let mut spelled: Vec<String> = signature
        .params
        .iter()
        .enumerate()
        .map(|(at, &(kind, passing))| {
            let way = match passing {
                Passing::Value => "",
                Passing::Loan => "[bor]",
                Passing::Change => "[mut, bor]",
            };
            format!("p{at}{way}: {}", program.name_of(kind))
        })
        .collect();
    if recursive {
        spelled.insert(0, "depth: int".into());
    }
    let returned = match outcome {
        Outcome::Plain => program.name_of(result),
        Outcome::Shell => format!("opt[{}]", program.name_of(result)),
        Outcome::Fails(kind) => {
            format!("{} / {}", program.name_of(result), program.name_of(kind))
        }
    };
    let _ = write!(
        program.text,
        "{}[] f{at}({}): {returned} = {{\nvar[mut] sum: int = {at};\n{text}}};\n",
        if pure { "fun" } else { "pro" },
        spelled.join(", ")
    );
    program.routines.push(signature);
}

pub fn program(seed: u64) -> String {
    let mut random = Random::new(seed ^ 0x5EED_0000);
    let risky = random.below(3) == 0;
    let mut program = Program {
        random,
        records: Vec::new(),
        entries: Vec::new(),
        rows: Vec::new(),
        routines: Vec::new(),
        risky,
        text: START.into(),
    };
    for (width, _, _) in &WIDTHS[1..7] {
        let _ = writeln!(
            program.text,
            "fun[] of_{width}(x: {width}): int = {{ return .widen(x); }};"
        );
    }
    for kind in SCALARS.iter().chain(&[Type::Text]) {
        let name = program.name_of(*kind);
        let _ = writeln!(
            program.text,
            "fun[] at_{name}(x: {name}): {name} = {{ return x; }};
fun[] pick_{name}(one: bol, a: {name}, b: {name}): {name} = {{ if (one) {{ return a; }}; return b; }};"
        );
    }
    declare_types(&mut program);
    for _ in 0..ROUTINES {
        routine(&mut program);
    }
    let mut main = String::new();
    for (at, called) in program.routines.clone().iter().enumerate() {
        let _ = writeln!(main, "round = 0;\nloop (round < 4) {{");
        let mut values = Vec::new();
        for (param, &(kind, passing)) in called.params.iter().enumerate() {
            let value = match kind {
                Type::Number(width) if program.one_in(2) => {
                    let by = program.below(100_000);
                    format!("to_{}(round * {by} - {param})", WIDTHS[width].0)
                        .replace("to_int", "of_int")
                }
                Type::Float if program.one_in(2) => ".int_to_flt(round) - 1.5".into(),
                _ => program.literal(kind),
            };
            let kind = program.name_of(kind);
            let _ = writeln!(main, "var[mut] a{param}: {kind} = {value};");
            values.push(match passing {
                Passing::Value => format!("a{param}"),
                Passing::Loan => format!("[bor]a{param}"),
                Passing::Change => format!("[mut, bor]a{param}"),
            });
        }
        if called.recursive {
            values.insert(0, "round".into());
        }
        let call = format!("f{at}({})", values.join(", "));
        let kind = program.name_of(called.result);
        let _ = match called.outcome {
            Outcome::Plain => writeln!(main, "var got: {kind} = {call};\n.echo(got);"),
            Outcome::Shell => writeln!(
                main,
                "when({call}) {{ on(held) {{ .echo(held); round = round + 0; }} * {{ round = round + 0; }} }};"
            ),
            Outcome::Fails(_) => writeln!(main, ".echo(check({call}));"),
        };
        for (param, &(_, passing)) in called.params.iter().enumerate() {
            if passing == Passing::Change {
                let _ = writeln!(main, ".echo(a{param});");
            }
        }
        main += "round = round + 1;\n};\n";
    }
    let text = std::mem::take(&mut program.text);
    format!("{text}pro[] main(): int = {{\nvar[mut] round: int = 0;\n{main}return 0;\n}};\n")
}
