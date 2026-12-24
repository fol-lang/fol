//! Writes programs that pass values of many kinds through generic routines and
//! through the routines that a standard asks for.

use super::random::Random;
use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Int,
    Byte,
    Half,
    Float,
    Truth,
    Text,
    Item,
    Few,
    Row,
}

use Kind::{Byte, Few, Float, Half, Int, Item, Row, Text, Truth};

const KINDS: [Kind; 9] = [Int, Byte, Half, Float, Truth, Text, Item, Few, Row];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Passing {
    Value,
    Loan,
    Change,
}

struct Asked {
    params: Vec<(Kind, Passing)>,
    result: Kind,
    fails: bool,
}

const START: &str = "typ Item: rec = { name: str, value: int };
typ Few: rec = { a: i8, b: u16, c: flt };
fun[] mix(sum: int, more: int): int = { return .wrapping_add(.wrapping_mul(sum, 1000003), more); };
fun[] of_int(x: int): int = { return x; };
fun[] of_u8(x: u8): int = { return .widen(x); };
fun[] of_i16(x: i16): int = { return .widen(x); };
fun[] of_flt(x: flt): int = { return .flt_bits(x); };
fun[] of_bol(x: bol): int = { if (x) { return 1; }; return 0; };
fun[] of_str(x[bor]: str): int = { return .len(x); };
fun[] of_Item(x[bor]: Item): int = { return mix(x.value, .len(x.name)); };
fun[] of_Few(x[bor]: Few): int = { var a: int = .widen(x.a); var b: int = .widen(x.b); return mix(mix(a, b), .flt_bits(x.c)); };
fun[] of_row(x[bor]: vec[int]): int = { var[mut] sum: int = .len(x); var[mut] i: int = 0; loop (i < .len(x)) { sum = mix(sum, x[i]); i = i + 1; }; return sum; };
pro[] keep(T)(x: T): T = { return x; };
pro[] either(T)(one: T, two: T, first: bol): T = { if (first) { return one; }; return two; };
pro[] size(T)(row[bor]: vec[T]): int = { return .len(row); };
pro[] grow(T)(row[mut, bor]: vec[T], x: T): int = { row.push(x); return size(row); };
pro[] apply(T, U)(x: T, f: {fun (x: T): U}): U = { return f(x); };
pro[] peek(T)(x[bor]: T, more: int): int = { return more + 1; };
";

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Int => "int",
            Byte => "u8",
            Half => "i16",
            Float => "flt",
            Truth => "bol",
            Text => "str",
            Item => "Item",
            Few => "Few",
            Row => "vec[int]",
        }
    }

    fn is_plain(self) -> bool {
        matches!(self, Int | Byte | Half | Float | Truth)
    }

    /// The number that stands for a value, or for one that is lent.
    fn number(self, value: &str, lent: bool) -> String {
        let name = if self == Row { "row" } else { self.name() };
        let lend = if self.is_plain() || lent { "" } else { "[bor]" };
        format!("of_{name}({lend}{value})")
    }
}

struct Writer {
    random: Random,
    made: usize,
}

impl Writer {
    fn below(&mut self, end: usize) -> usize {
        self.random.below(end)
    }

    fn fresh(&mut self) -> String {
        self.made += 1;
        format!("v{}", self.made)
    }

    fn kind(&mut self) -> Kind {
        KINDS[self.below(KINDS.len())]
    }

    fn literal(&mut self, kind: Kind) -> String {
        let number = self.below(120);
        match kind {
            Int => ["7", "-3", "9223372036854775807", "0", "4294967296"][number % 5].into(),
            Byte | Half => number.to_string(),
            Float => format!("{number}.25"),
            Truth => (number % 2 == 0).to_string(),
            Text => format!("\"{}{number:02}\"", "long".repeat(number % 9)),
            Item => {
                let (name, value) = (self.literal(Text), self.literal(Int));
                format!("{{ name = {name}, value = {value} }}")
            }
            Few => format!("{{ a = {number}, b = {}, c = {number}.5 }}", number * 500),
            Row => format!("{{ {number}, 2, {} }}", number * 3),
        }
    }

    /// Writes how a routine changes what it was lent.
    fn change(&mut self, kind: Kind, name: &str) -> String {
        let value = self.literal(kind);
        match (kind, self.below(2)) {
            (Item, 0) => format!("{name}.value = {name}.value / 3 + 1;"),
            (Few, 0) => format!("{name}.b = 65000; {name}.c = {name}.c * 2.0;"),
            (Row, _) => format!("{name}.push(5); {name}[0] = {name}[1];"),
            _ => format!("{name} = {value};"),
        }
    }

    fn signature(&mut self, asked: &Asked) -> String {
        let params = asked
            .params
            .iter()
            .enumerate()
            .map(|(at, (kind, passing))| {
                let how = match passing {
                    Passing::Value => "",
                    Passing::Loan => "[bor]",
                    Passing::Change => "[mut, bor]",
                };
                format!("p{at}{how}: {}", kind.name())
            });
        let params = params.collect::<Vec<_>>().join(", ");
        let fails = if asked.fails { " / str" } else { "" };
        format!("({params}): {}{fails}", asked.result.name())
    }

    /// Writes how a type does what the standard asks for.
    fn answer(&mut self, owner: &str, at: usize, asked: &Asked, text: &mut String) {
        let signature = self.signature(asked);
        let _ = writeln!(text, "pro ({owner})m{at}{signature} = {{");
        let _ = writeln!(text, "var[mut] sum: int = of_int(self.n);");
        for (at, &(kind, passing)) in asked.params.iter().enumerate() {
            let lent = passing != Passing::Value;
            let number = kind.number(&format!("p{at}"), lent);
            let _ = writeln!(text, "sum = mix(sum, {number});");
            if passing == Passing::Change {
                let change = self.change(kind, &format!("p{at}"));
                let _ = writeln!(text, "{change}\nsum = mix(sum, {number});");
            }
        }
        let _ = writeln!(text, ".echo(sum);");
        if asked.fails {
            let _ = writeln!(text, "if (sum % 3 == 0) {{ report \"no {at}\"; }};");
        }
        let given = asked.params.iter().position(|&(kind, passing)| {
            kind == asked.result && (passing == Passing::Value || kind.is_plain())
        });
        let result = match given {
            Some(at) if self.below(3) > 0 => format!("p{at}"),
            _ if asked.result == Int => "sum".into(),
            _ => self.literal(asked.result),
        };
        let _ = writeln!(text, "return {result};\n}};");
    }

    /// Writes one call of what the standard asks for, with values made here or
    /// handed in as `own`, `lent` and `open`.
    fn ask(&mut self, at: usize, asked: &Asked, text: &mut String) {
        let mut changed = Vec::new();
        let mut args = Vec::new();
        let mut is_open_used = false;
        for &(kind, passing) in &asked.params {
            let value = self.literal(kind);
            let name = self.fresh();
            let made = self.below(3) > 0;
            args.push(match passing {
                Passing::Value if made => value,
                Passing::Loan if kind == Item && made => ["[bor]own", "lent"][self.below(2)].into(),
                Passing::Change if kind == Item && made && !is_open_used => {
                    is_open_used = true;
                    "open".into()
                }
                _ => {
                    let _ = writeln!(text, "var[mut] {name}: {} = {value};", kind.name());
                    changed.push((kind, name.clone()));
                    match passing {
                        Passing::Value => {
                            changed.pop();
                            name
                        }
                        Passing::Loan => format!("[bor]{name}"),
                        Passing::Change => format!("[mut, bor]{name}"),
                    }
                }
            });
        }
        let (result, args) = (self.fresh(), args.join(", "));
        let kind = asked.result;
        let mut other = String::new();
        if asked.fails {
            let (name, value) = (self.fresh(), self.literal(kind));
            let _ = writeln!(text, "var {name}: {} = {value};", kind.name());
            other = format!(" || {name}");
        }
        let _ = writeln!(
            text,
            "var {result}: {} = k.m{at}({args}){other};",
            kind.name()
        );
        changed.push((kind, result));
        for (kind, name) in changed {
            let _ = writeln!(text, "sum = mix(sum, {});", kind.number(&name, false));
        }
    }

    /// Writes some calls of the generic routines.
    fn generic(&mut self, text: &mut String) {
        let kind = self.kind();
        let (one, two, three) = (self.literal(kind), self.literal(kind), self.literal(kind));
        let (a, b, name) = (self.fresh(), self.fresh(), kind.name());
        let _ = writeln!(text, "var {a}: {name} = {one};\nvar {b}: {name} = {two};");
        let c = self.fresh();
        match self.below(4) {
            0 => {
                let first = ["true", "false", "sum > 4"][self.below(3)];
                let _ = writeln!(text, "var {c}: {name} = either({a}, keep({b}), {first});");
                let _ = writeln!(text, "sum = mix(sum, {});", kind.number(&c, false));
            }
            1 => {
                let d = self.fresh();
                let _ = writeln!(text, "var[mut] {c}: vec[{name}] = {{ {a} }};");
                let _ = writeln!(text, "sum = mix(sum, grow([mut, bor]{c}, {b}));");
                let _ = writeln!(text, "sum = mix(sum, size([bor]{c}));");
                let _ = writeln!(
                    text,
                    "var {d}: {name} = {three};\nsum = mix(sum, grow([mut, bor]{c}, {d}));"
                );
                let _ = writeln!(text, "loop (item in {c}) {{ sum = mix(sum, 1); }};");
                if kind.is_plain() {
                    let last = kind.number(&format!("{c}[1]"), false);
                    let _ = writeln!(text, "sum = mix(sum, {last});");
                }
            }
            2 => {
                let number = kind.number("x", false);
                let by = self.fresh();
                let _ = writeln!(text, "var {by}: int = {};", self.below(90));
                let made =
                    format!("fun (x: {name})[{by}[cpy]]: int = {{ return mix({by}, {number}); }}");
                let _ = writeln!(text, "sum = mix(sum, apply({a}, {made}));");
                let _ = writeln!(text, "sum = mix(sum, {});", kind.number(&b, false));
            }
            _ => {
                let _ = writeln!(text, "sum = peek([bor]{a}, sum) + peek([bor]{b}, 3);");
                let _ = writeln!(text, "sum = mix(sum, {});", kind.number(&a, false));
            }
        }
    }
}

pub fn program(seed: u64) -> String {
    let mut writer = Writer {
        random: Random::new(seed),
        made: 0,
    };
    let mut asks = Vec::new();
    for _ in 0..2 + writer.below(3) {
        let count = 1 + writer.below(7);
        let params = (0..count).map(|_| {
            let kind = match writer.below(3) {
                0 => Item,
                _ => writer.kind(),
            };
            let passing = match writer.below(4) {
                0 => Passing::Value,
                1 => Passing::Change,
                _ => Passing::Loan,
            };
            (kind, passing)
        });
        let params = params.collect();
        asks.push(Asked {
            params,
            result: writer.kind(),
            fails: writer.below(3) == 0,
        });
    }
    let mut text = format!("{START}std seen: pro = {{");
    for (at, asked) in asks.iter().enumerate() {
        let _ = write!(text, " pro m{at}{};", writer.signature(asked));
    }
    text.push_str(" };\n");
    let owners = [("Eye", "s: str, n: int"), ("Ear", "a: u8, n: int, b: flt")];
    for (owner, fields) in owners {
        let _ = writeln!(text, "typ {owner}()(seen): rec = {{ {fields} }};");
        for (at, asked) in asks.iter().enumerate() {
            writer.answer(owner, at, asked, &mut text);
        }
    }
    let params = "k: T, own: Item, lent[bor]: Item, open[mut, bor]: Item, n: int";
    let _ = writeln!(text, "pro[] inner(T: seen)({params}): int = {{");
    let _ = writeln!(text, "var[mut] sum: int = n;");
    for _ in 0..2 + writer.below(4) {
        let at = writer.below(asks.len());
        writer.ask(at, &asks[at], &mut text);
    }
    text.push_str("return mix(sum, of_Item([bor]own));\n};\n");
    let _ = writeln!(text, "pro[] outer(T: seen)({params}): int = {{\nvar[mut] sum: int = n;\nvar[mut] i: int = 0;\nloop (i < 3) {{");
    let at = writer.below(asks.len());
    writer.ask(at, &asks[at], &mut text);
    writer.generic(&mut text);
    text.push_str("i = i + 1;\n};\nreturn inner(k, own, lent, open, sum);\n};\n");
    text.push_str("pro[] main(): int = {\nvar[mut] sum: int = 1;\n");
    for (at, made) in [
        "Eye = { s = \"eye\", n = 5 }",
        "Ear = { a = 200, n = -8, b = 0.5 }",
    ]
    .iter()
    .enumerate()
    {
        let items = [
            writer.literal(Item),
            writer.literal(Item),
            writer.literal(Item),
        ];
        let _ = writeln!(text, "var k{at}: {made};");
        for (name, item) in ["own", "lent", "open"].iter().zip(items) {
            let _ = writeln!(text, "var[mut] {name}{at}: Item = {item};");
        }
        let _ = writeln!(
            text,
            "sum = mix(sum, outer(k{at}, own{at}, [bor]lent{at}, [mut, bor]open{at}, sum));"
        );
        let _ = writeln!(
            text,
            "sum = mix(mix(sum, of_Item([bor]lent{at})), of_Item([bor]open{at}));\n.echo(sum);"
        );
        writer.generic(&mut text);
    }
    text.push_str(".echo(sum);\nreturn 0;\n};\n");
    text
}

/// The same program with a routine for each type instead of the generic ones
/// that ask for the standard.
pub fn without_constraints(text: &str) -> String {
    let parts = text.split_once("pro[] inner(").and_then(|(start, rest)| {
        let (routines, main) = rest.split_once("pro[] main(")?;
        Some((start, routines, main))
    });
    let Some((start, routines, main)) = parts else {
        return text.into();
    };
    let mut plain = String::from(start);
    for owner in ["Eye", "Ear"] {
        let own = format!("pro[] inner({routines}")
            .replace("(T: seen)(k: T,", &format!("{owner}(k: {owner},"))
            .replace("inner(k,", &format!("inner{owner}(k,"));
        plain.push_str(&own);
    }
    let main = main.replace("outer(k0,", "outerEye(k0,");
    plain + "pro[] main(" + &main.replace("outer(k1,", "outerEar(k1,")
}
