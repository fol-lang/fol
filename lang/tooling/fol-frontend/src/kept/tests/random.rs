//! Random edits of random programs.

use super::{Package, Way};
use std::fmt::Write;

const ROUTINES: usize = 9;

const SHARED: &str = r#"
typ Held()(fin): rec = { id: int };
typ Item: rec = { size: int, name: str, tags: vec[str] };
typ Kind: ent = { con None; con Some: int; con Full: Item; };

pro (Held)finalize(): non = { .echo(self.id); return; };
fun[] item(size: int): Item = { return { size = size, name = "item", tags = { "x", "y" } }; };
fun[] weigh(kind: Kind): int = {
    when (kind) {
        is (Kind::None) { return 0; }
        is (Kind::Some(size)) { return size; }
        is (Kind::Full(item)) { return item.size + .len(item.tags); }
    };
};
fun[] even(x: int): int / str = { if (x % 2 != 0) { report "odd"; }; return x / 2; };
fun[] same(T: clone)(value: T): T = { return value; };
pro[] give(out: chn[int], value: int): int = { var sent: err[int] = value | out[tx]; return value; };
"#;

/// Numbers that are the same in each run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % end
    }
}

/// The body of routine `number`, which calls only those before it.
fn body(random: &mut Random, number: usize) -> String {
    let mut text = String::from("    var[mut] x: int = a;\n");
    let mut calls = 0;
    for at in 0..1 + random.below(6) {
        let n = random.below(50);
        let line = match random.below(18) {
            0 => format!("x = x + {n};"),
            1 => format!("x = x * {n} - a;"),
            2 => format!("if (x > {n}) {{ x = x - {n}; }} else {{ x = {n}; }};"),
            3 => format!("var[mut] i{at}: int = 0;\n    while (i{at} < {}) {{ x = x + i{at}; i{at} = i{at} + 1; }};", n % 7),
            4 => format!(".echo(\"text {n}\");"),
            5 => format!("var v{at}: vec[int] = {{ x, {n}, 3 }};\n    x = v{at}[{}];", n % 4),
            6 => format!("x = 100 / (x % {});", n + 1),
            7 => format!("var f{at} = fun (y: int): int = {{ return y + {n}; }};\n    x = f{at}(x);"),
            8 => format!("var k{at}: int = {n};\n    var g{at} = fun (y: int)[k{at}[cpy]]: int = {{ return y - k{at}; }};\n    x = g{at}(x);"),
            9 => "x = even(x) || 1;".to_string(),
            10 => format!(".echo(same(\"{n}\"));\n    x = same(x);"),
            11 => format!("var h{at}: Held = {{ id = {n} }};"),
            12 => format!("var t{at}: Item = item(x);\n    var u{at}: Item = [cln]t{at};\n    x = weigh(Kind::Full(u{at})) + t{at}.size % {};", n + 1),
            13 => format!("var m{at}: map[str, vec[int]] = {{ {{ \"k{n}\", {{ x, 2 }} }} }};\n    x = x + .len(m{at});"),
            14 => format!("var c{at}: chn[int];\n    [>]give(c{at}, {n});\n    for (got in c{at}[rx]) {{ x = x + got; }};"),
            15 => format!("// {n}\n"),
            _ if number > 0 && calls < 2 => {
                calls += 1;
                format!("x = x + r{}(x % {});", random.below(number), n + 1)
            }
            _ => ".echo(x);".to_string(),
        };
        writeln!(text, "    {line}").unwrap();
    }
    text + "    return x;\n"
}

struct Edited {
    bodies: Vec<String>,
    /// The comments above each routine.
    above: Vec<usize>,
}

impl Edited {
    fn new(random: &mut Random) -> Self {
        Self {
            bodies: (0..ROUTINES).map(|number| body(random, number)).collect(),
            above: vec![0; ROUTINES],
        }
    }

    fn change(&mut self, random: &mut Random) {
        for _ in 0..1 + random.below(3) {
            let number = random.below(ROUTINES);
            match random.below(5) {
                0 => self.above[number] = random.below(4),
                _ => self.bodies[number] = body(random, number),
            }
        }
    }

    /// The sources with the routines spread over two.
    fn write(&self, package: &mut Package) {
        let mut texts = [
            SHARED.to_string(),
            "use std: pkg = {\"std\"};\n".to_string(),
        ];
        for (number, body) in self.bodies.iter().enumerate() {
            let text = &mut texts[number % 2];
            text.push_str(&"// A comment.\n".repeat(self.above[number]));
            write!(text, "pro[] r{number}(a: int): int = {{\n{body}}};\n").unwrap();
        }
        let last = ROUTINES - 1;
        let calls = "    .echo(r4(3));\n    .echo(r5(8));\n";
        let main = format!("pro[] main(): int = {{\n{calls}    return r{last}(5) % 100;\n}};\n");
        texts[1].push_str(&main);
        for (name, text) in ["shared.fol", "main.fol"].into_iter().zip(texts) {
            package.sources.insert(name.to_string(), text);
        }
    }
}

/// Edits programs made from `seeds`, each `edits` times.
fn edit(seeds: std::ops::Range<u64>, edits: usize) {
    for seed in seeds {
        let mut random = Random(0x9e37_79b9_7f4a_7c15 ^ (seed + 1));
        let mut edited = Edited::new(&mut random);
        let mut package = Package::new("fol_kept_random", &[]);
        edited.write(&mut package);
        assert_eq!(package.compare("the first build"), Way::Whole);
        for number in 0..edits {
            let before = package.sources.clone();
            edited.change(&mut random);
            edited.write(&mut package);
            if package.sources != before {
                let what = format!("edit {number} of program {seed}");
                assert_eq!(package.compare(&what), Way::Changed, "{what}");
            }
        }
    }
}

#[test]
fn random_edits_give_the_right_program() {
    edit(0..2, 12);
}

#[test]
#[ignore = "takes minutes"]
fn thousands_of_random_edits_give_the_right_program() {
    edit(100..160, 50);
}
