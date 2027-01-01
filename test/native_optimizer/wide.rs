//! Writes loops over rows of numbers that the optimizer runs many rounds at a
//! time: sums, counts, least and greatest numbers, searches, maps, fills and
//! copies.

use super::random::Random;
use std::fmt::Write;

struct Kind {
    name: &'static str,
    low: &'static str,
    high: &'static str,
    is_signed: bool,
    is_float: bool,
    bits: u32,
}

const fn whole(name: &'static str, low: &'static str, high: &'static str, bits: u32) -> Kind {
    let is_signed = low.as_bytes()[0] != b'0';
    Kind {
        name,
        low,
        high,
        is_signed,
        is_float: false,
        bits,
    }
}

const KINDS: [Kind; 10] = [
    whole("int", "-9223372036854775807", "9223372036854775807", 64),
    whole("i32", "-2147483647", "2147483647", 32),
    whole("u8", "0", "255", 8),
    whole("i8", "-127", "127", 8),
    whole("u32", "0", "4294967295", 32),
    whole("u64", "0", "9223372036854775807", 64),
    whole("i16", "-32767", "32767", 16),
    whole("u16", "0", "65535", 16),
    Kind {
        name: "flt",
        low: "-100000000000000000000000.0",
        high: "100000000000000000000000.0",
        is_signed: true,
        is_float: true,
        bits: 64,
    },
    Kind {
        name: "f32",
        low: "-1000000000000000000000.0",
        high: "1000000000000000000000.0",
        is_signed: true,
        is_float: true,
        bits: 32,
    },
];

/// The longest distance between the places that one round uses.
const FARTHEST: usize = 40;

struct Writer {
    random: Random,
    kind: &'static Kind,
    /// Whether numbers may be as large as their type allows.
    risky: bool,
}

impl Writer {
    fn below(&mut self, end: usize) -> usize {
        self.random.below(end)
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        self.random.pick(items)
    }

    fn number(&mut self) -> String {
        let (low, high) = (self.kind.low, self.kind.high);
        let whole = match self.below(8) {
            0 if self.risky => return low.into(),
            1 if self.risky => return high.into(),
            2 if self.kind.is_signed => -(self.below(50) as i64),
            _ => self.below(50) as i64,
        };
        match self.kind.is_float {
            true => format!("{whole}.{}", self.pick(&["0", "5", "25"])),
            false => whole.to_string(),
        }
    }

    /// A place near the one of the round.
    fn place(&mut self) -> String {
        match self.below(6) {
            0 => "i + 1".into(),
            1 => format!("i + {}", self.below(FARTHEST)),
            _ => "i".into(),
        }
    }

    fn atom(&mut self) -> String {
        let place = self.place();
        match self.below(7) {
            0..=2 => format!("xs[{place}]"),
            3 | 4 => format!("zs[{place}]"),
            5 => format!("ys[{place}]"),
            _ => "by".into(),
        }
    }

    fn value(&mut self) -> String {
        let (one, two) = (self.atom(), self.atom());
        let whole = self.kind.name == "int";
        match self.below(8) {
            0..=2 => one,
            3 if self.kind.is_signed => format!("{one} - {two}"),
            4 if self.kind.is_float => format!("{one} * {two}"),
            4 if whole => format!(".wrapping_mul({one}, {two})"),
            5 if whole => format!(".wrapping_sub({one}, {two})"),
            6 if whole => {
                let name = self.pick(&["bit_and", "bit_or", "bit_xor", "min", "max"]);
                format!(".{name}({one}, {two})")
            }
            _ => format!("{one} + {two}"),
        }
    }

    fn test(&mut self) -> String {
        let (one, two) = (self.atom(), self.atom());
        let compare = self.pick(&["==", "!=", "<", "<=", ">", ">="]);
        let first = format!("{one} {compare} {two}");
        match self.below(5) {
            0 => {
                let (three, four) = (self.atom(), self.atom());
                let compare = self.pick(&["==", "<", ">="]);
                let join = self.pick(&["and", "or"]);
                format!("({first}) {join} ({three} {compare} {four})")
            }
            _ => first,
        }
    }

    /// Adds to the sum of the same type, which has to be wide enough, or to a
    /// wide one.
    fn add(&mut self) -> String {
        let from = self.atom();
        let is_wide = self.kind.bits == 64 || self.kind.is_float;
        match self.below(3) {
            0 if !is_wide => format!("var x: int = .widen({from}); total = total + x;"),
            1 if !is_wide && self.kind.is_signed => {
                format!("var x: int = .widen({from}); total = total - x;")
            }
            2 if self.kind.name == "int" => format!("total = .wrapping_add(total, {from});"),
            _ if self.kind.bits >= 32 => format!("sum = sum + {from};"),
            _ => "total = total + 3;".into(),
        }
    }

    fn statement(&mut self) -> String {
        match self.below(12) {
            0..=3 => format!("ys[{}] = {};", self.place(), self.value()),
            4 | 5 => self.add(),
            6 => {
                let by = self.pick(&["1", "1", "1", "2", "-3"]);
                format!("if ({}) {{ found = found + {by}; }};", self.test())
            }
            7 | 8 => {
                let compare = self.pick(&["<", ">", "<=", ">="]);
                let from = self.atom();
                match self.below(2) {
                    0 => format!("if ({from} {compare} best) {{ best = {from}; }};"),
                    _ => format!("if (best {compare} {from}) {{ best = {from}; }};"),
                }
            }
            9 => format!("if ({}) {{ {} }};", self.test(), self.add()),
            10 => {
                let (one, two) = (self.atom(), self.atom());
                let test = self.test();
                format!("if ({test}) {{ ys[i] = {one}; }} else {{ ys[i] = {two}; }};")
            }
            _ => format!("if ({}) {{ break; }};", self.test()),
        }
    }

    fn body(&mut self) -> String {
        let count = [1, 1, 1, 2, 2, 3][self.below(6)];
        let all: Vec<String> = (0..count).map(|_| self.statement()).collect();
        // Each statement has names of its own.
        let all = all.iter().map(|one| match one.contains("var x") {
            true => format!("{{ {one} }};"),
            false => one.clone(),
        });
        all.collect::<Vec<_>>().join(" ")
    }
}

const HELPERS: &str = r#"use std: pkg = {"std"};

fun[] seed_of(k: int): int = { return .bit_and(.wrapping_mul(k + 11, 2654435761), 1073741823) / 977; };
fun[] short_of(steps: int): f32 = {
    var[mut] made: f32 = -10.0;
    var[mut] k: int = 0;
    loop (k < steps) { made = made + 0.5; k = k + 1; };
    return made;
};
"#;

/// A program of loops over rows of one kind that runs each loop for all lengths
/// up to 70.
pub fn program(seed: u64) -> String {
    const LOOPS: usize = 14;
    let kind = &KINDS[seed as usize % KINDS.len()];
    let round = seed as usize / KINDS.len();
    let mut writer = Writer {
        random: Random::new(seed + 77),
        kind,
        risky: round % 4 == 3,
    };
    let name = kind.name;
    let (zero, from) = match (kind.is_float, kind.is_signed) {
        (true, _) => ("0.0", ".int_to_flt(seed_of(k + salt) % 60 - 20) * 0.5"),
        (_, true) => ("0", "seed_of(k + salt) % 60 - 20"),
        _ => ("0", "seed_of(k + salt) % 60"),
    };
    let made = match name {
        "int" | "flt" => format!("made.push({from});"),
        "f32" => "made.push(short_of(seed_of(k + salt) % 60));".into(),
        _ => format!("made.push(.narrow({from}) || 0);"),
    };
    let mut text = HELPERS.to_string();
    let _ = write!(
        text,
        "fun[] row_of(size: int, salt: int): vec[{name}] = {{
    var[mut] made: vec[{name}] = {{}};
    var[mut] k: int = 0;
    loop (k < size) {{ {made} k = k + 1; }};
    return made;
}};
pro[] show(row[bor]: vec[{name}]): non = {{
    var[mut] i: int = 0;
    loop (i < .len(row)) {{ .echo(row[i]); i = i + 1; }};
    return;
}};
"
    );
    let mut calls = String::new();
    for at in 0..LOOPS {
        let first = writer.pick(&["0", "0", "0", "1", "3", "from"]);
        let holds = writer.pick(match first {
            "0" => &["i < size", "i < size", "i <= size - 1", "i != size"],
            _ => &["i < size", "i < size", "i <= size - 1"],
        });
        let body = writer.body();
        let (best, by) = match writer.below(3) {
            0 => ("ys[0]".to_string(), writer.number()),
            _ => (writer.number(), writer.number()),
        };
        let _ = write!(
            text,
            "pro[] work{at}(ys[mut, bor]: vec[{name}], xs[bor]: vec[{name}], zs[bor]: vec[{name}], by: {name}, size: int, from: int): non = {{
    var[mut] sum: {name} = {zero};
    var[mut] best: {name} = {best};
    var[mut] total: int = 7;
    var[mut] found: int = 0;
    var[mut] i: int = {first};
    loop ({holds}) {{ {body} i = i + 1; }};
    .echo(sum); .echo(best); .echo(total); .echo(found); .echo(i);
    return;
}};
"
        );
        let _ = write!(
            calls,
            "    {{
        var[mut] ys: vec[{name}] = row_of(size + {FARTHEST}, 1);
        var xs: vec[{name}] = row_of(size + {FARTHEST}, 2);
        var zs: vec[{name}] = row_of(size + {FARTHEST}, 90);
        work{at}([mut, bor]ys, [bor]xs, [bor]zs, {by}, size, size / 9);
        show([bor]ys);
    }};
"
        );
    }
    let _ = write!(
        text,
        "pro[] round_of(size: int): non = {{
{calls}    return;
}};
pro[] main(): int = {{
    var[mut] size: int = 0;
    loop (size < 71) {{ round_of(size); size = size + 1; }};
    return 0;
}};
"
    );
    text
}
