//! Writes programs out of random statements that always end and never fault.

use std::fmt::Write;

const ROUTINES: usize = 10;
const DEEPEST: usize = 4;
/// Keeps products of two values and a constant within 64 bits.
const LIMIT: &str = "1000003";

pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % end
    }

    pub fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// The names that can be used at some place.
#[derive(Clone, Default)]
struct Names {
    /// Numbers that can be read, and those that can be set as well.
    numbers: Vec<String>,
    open: Vec<String>,
    truths: Vec<String>,
}

struct Routine<'a> {
    random: &'a mut Random,
    text: String,
    made: usize,
    /// How many arguments each routine before this one takes.
    before: &'a [usize],
}

impl Routine<'_> {
    fn name(&mut self, start: &str) -> String {
        self.made += 1;
        format!("{start}{}", self.made)
    }

    fn one_of(&mut self, names: &[String]) -> String {
        names[self.random.below(names.len())].clone()
    }

    fn place(&mut self, names: &Names) -> String {
        match self.random.below(3) {
            0 => self.random.below(16).to_string(),
            _ => format!(".bit_and({}, 15)", self.one_of(&names.numbers)),
        }
    }

    fn atom(&mut self, names: &Names) -> String {
        const NUMBERS: [&str; 12] = [
            "0", "1", "2", "3", "7", "8", "10", "48", "57", "255", "1000", "4096",
        ];
        match self.random.below(10) {
            0..=5 => self.one_of(&names.numbers),
            6 | 7 => self.random.pick(&NUMBERS).into(),
            8 => format!("cells[{}]", self.place(names)),
            _ => self.random.pick(&["one.a", "one.b", "one.c"]).into(),
        }
    }

    fn sum(&mut self, names: &Names) -> String {
        let mut text = String::new();
        for at in 0..=self.random.below(3) {
            if at > 0 {
                text += self.random.pick(&[" + ", " - "]);
            }
            let (one, two) = (self.atom(names), self.atom(names));
            let by = self.random.pick(&["2", "3", "5", "8", "9", "10", "100"]);
            text += &match self.random.below(12) {
                0..=3 => one,
                4 | 5 => format!("{one} * {two}"),
                6 => format!("{one} / {by}"),
                7 => format!("{one} % {by}"),
                8 => format!("({one} - {two}) * {by}"),
                9 => format!("({one} + {two}) / {by}"),
                10 => format!(".bit_xor({one}, {two})"),
                _ => format!("slim({one}, {two})"),
            };
        }
        format!("({text}) % {LIMIT}")
    }

    fn truth(&mut self, names: &Names, depth: usize) -> String {
        match self.random.below(8) {
            0..=2 if depth < 2 => {
                let (one, two) = (self.truth(names, depth + 1), self.truth(names, depth + 1));
                format!("({one}) {} ({two})", self.random.pick(&["and", "or"]))
            }
            3 | 4 if !names.truths.is_empty() => {
                let name = self.one_of(&names.truths);
                format!("{}{name}", self.random.pick(&["", "not "]))
            }
            5 => "one.lit".into(),
            _ => {
                let (one, two) = (self.atom(names), self.atom(names));
                let test = self.random.pick(&["<", "<=", ">", ">=", "==", "!="]);
                format!("{one} {test} {two}")
            }
        }
    }

    fn block(&mut self, names: &Names, depth: usize, loops: usize) {
        let mut names = names.clone();
        for _ in 0..=self.random.below(4) {
            self.statement(&mut names, depth, loops);
        }
    }

    fn statement(&mut self, names: &mut Names, depth: usize, loops: usize) {
        let text = match self.random.below(24) {
            0 | 1 => {
                let (name, sum) = (self.name("v"), self.sum(names));
                names.numbers.push(name.clone());
                names.open.push(name.clone());
                format!("var[mut] {name}: int = {sum};")
            }
            2 => {
                let (name, truth) = (self.name("t"), self.truth(names, 0));
                names.truths.push(name.clone());
                format!("var[mut] {name}: bol = {truth};")
            }
            3 | 4 if !names.truths.is_empty() => {
                let name = self.one_of(&names.truths);
                format!("{name} = {};", self.truth(names, 0))
            }
            5 | 6 => format!("cells[{}] = {};", self.place(names), self.sum(names)),
            7 => {
                let field = self.random.pick(&["a", "b", "c"]);
                format!("one.{field} = {};", self.sum(names))
            }
            8 => format!("one.lit = {};", self.truth(names, 0)),
            9..=13 if depth < DEEPEST => {
                let truth = self.truth(names, 0);
                let _ = writeln!(self.text, "if ({truth}) {{");
                self.block(names, depth + 1, loops);
                if self.random.below(2) == 0 {
                    self.text += "} else {\n";
                    self.block(names, depth + 1, loops);
                }
                "};".into()
            }
            14..=16 if depth < DEEPEST && loops < 3 => {
                let (count, most) = (self.name("n"), 1 + self.random.below(12));
                let truth = match self.random.below(3) {
                    0 => format!(" and ({})", self.truth(names, 0)),
                    _ => String::new(),
                };
                names.numbers.push(count.clone());
                let _ = write!(
                    self.text,
                    "var[mut] {count}: int = 0;\nloop ({count} < {most}{truth}) {{\n{count} = {count} + 1;\n"
                );
                self.block(names, depth + 1, loops + 1);
                "};".into()
            }
            17 if loops > 0 => format!("if ({}) {{ break; }};", self.truth(names, 0)),
            18 if loops < 2 && !self.before.is_empty() => {
                let routine = self.random.below(self.before.len());
                let values: Vec<String> = (0..self.before[routine])
                    .map(|_| self.one_of(&names.numbers))
                    .collect();
                format!("one.a = f{routine}({});", values.join(", "))
            }
            _ => format!("{} = {};", self.one_of(&names.open), self.sum(names)),
        };
        self.text += &text;
        self.text.push('\n');
    }
}

const START: &str = "typ Cell: rec = { a: int, b: int, lit: bol, c: int };
typ Slim: rec = { a: u8, b: i16, c: u32 };
fun[] slim(a: int, b: int): int = {
    var[mut] slim: Slim = { a = .narrow(.bit_and(a, 255)) || 0, b = .narrow(b % 32768) || 0, c = .narrow(.bit_and(b, 65535)) || 0 };
    if (b % 3 == 0) { slim.a = .narrow(.bit_and(b, 255)) || 0; };
    var one: int = .widen(slim.a);
    var two: int = .widen(slim.b);
    var three: int = .widen(slim.c);
    return one * 3 + two - three;
};
";

pub fn program(seed: u64) -> String {
    let mut random = Random::new(seed);
    let (mut text, mut calls) = (String::from(START), String::new());
    let mut takes: Vec<usize> = Vec::new();
    for at in 0..ROUTINES {
        let count = 1 + random.below(8);
        let params: Vec<String> = (0..count).map(|at| format!("p{at}")).collect();
        let cells: Vec<String> = (0..16).map(|_| random.below(200).to_string()).collect();
        let mut names = Names {
            numbers: params.clone(),
            open: vec!["v0".into()],
            truths: Vec::new(),
        };
        names.numbers.push("v0".into());
        let mut routine = Routine {
            random: &mut random,
            text: String::new(),
            made: 0,
            before: &takes,
        };
        for _ in 0..6 + routine.random.below(8) {
            routine.statement(&mut names, 0, 0);
        }
        let mut body = routine.text;
        for name in &names.open {
            let _ = writeln!(body, "sum = (sum * 31 + {name}) % {LIMIT};");
        }
        for name in &names.truths {
            let _ = writeln!(body, "if ({name}) {{ sum = sum * 2 + 1; }};");
        }
        let _ = write!(
            text,
            "fun[] f{at}({}: int): int = {{
var[mut] cells: vec[int] = {{ {} }};
var[mut] one: Cell = {{ a = 7, b = p0, lit = false, c = 4 }};
var[mut] v0: int = 55;
var[mut] sum: int = 0;
{body}sum = sum + one.a * 3 + one.b * 5 + one.c;
if (one.lit) {{ sum = sum + 1; }};
var[mut] at_now: int = 0;
loop (at_now < 16) {{ sum = (sum * 31 + cells[at_now]) % {LIMIT}; at_now = at_now + 1; }};
return sum;
}};
",
            params.join(": int, "),
            cells.join(", "),
        );
        let values: Vec<String> = (0..count)
            .map(|at| format!("round * {} + {at}", 1 + random.below(1000)))
            .collect();
        let _ = write!(
            calls,
            "round = -20;\nloop (round < 40) {{ sum = (sum * 31 + f{at}({})) % {LIMIT}; round = round + 1; }};\n.echo(sum);\n",
            values.join(", ")
        );
        takes.push(count);
    }
    text + "pro[] main(): int = {\nvar[mut] round: int = 0;\nvar[mut] sum: int = 0;\n"
        + &calls
        + "return 0;\n};\n"
}
