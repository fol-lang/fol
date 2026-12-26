//! Writes programs out of the shapes that passes look for, with random numbers
//! in them: rows of comparisons, divisions, moved bytes, counted loops, pairs of
//! floats, walks over vectors that change, loops without an end and texts that
//! are shared.

use super::random::Random;
use std::fmt::Write;

const WIDTHS: [(&str, i128, i128); 8] = [
    ("int", i64::MIN as i128, i64::MAX as i128),
    ("u8", 0, 255),
    ("i8", -128, 127),
    ("u16", 0, 65535),
    ("i16", -32768, 32767),
    ("u32", 0, u32::MAX as i128),
    ("i32", i32::MIN as i128, i32::MAX as i128),
    ("u64", 0, u64::MAX as i128),
];

const START: &str = r#"use std: pkg = {"std"};

typ Two: rec = { one: flt, two: flt, three: flt, four: flt };
typ Few: rec = { a: int, b: i32, c: u8, d: bol, e: i32, name: str };
fun[] mix(sum: int, more: int): int = { return .wrapping_add(.wrapping_mul(sum, 1000003), more); };
fun[] bits(x: flt): int = { if (.is_nan(x)) { return 99; }; return .flt_bits(x); };
"#;

struct Writer {
    random: Random,
    text: String,
    main: String,
    made: usize,
}

impl Writer {
    fn below(&mut self, end: usize) -> usize {
        self.random.below(end)
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        self.random.pick(items)
    }

    /// A number of a width, near a border or near zero.
    fn number(&mut self, width: usize) -> i128 {
        let (_, low, high) = WIDTHS[width];
        let near = self.below(5) as i128 - 2;
        let number = match self.below(8) {
            0 => low + near,
            1 => high + near,
            2 => (1i128 << self.below(64)) + near,
            3 => -(1i128 << self.below(64)) + near,
            4 => self.below(1_000_000) as i128 * 7919,
            _ => self.below(70) as i128 + near,
        };
        number.clamp(low, high)
    }

    /// Calls the routine for many numbers of its width and prints a sum.
    fn over(&mut self, name: &str, width: usize, borders: &[i128]) {
        let (kind, low, high) = WIDTHS[width];
        let mut numbers: Vec<i128> = vec![low, low + 1, high - 1, high];
        for &border in borders {
            numbers.extend([border - 1, border, border + 1, border * 3]);
        }
        for _ in 0..24 {
            numbers.push(self.number(width));
        }
        let numbers: Vec<String> = numbers
            .iter()
            .filter(|number| (low..=high).contains(*number))
            .map(i128::to_string)
            .collect();
        let _ = writeln!(
            self.main,
            "var in_{name}: vec[{kind}] = {{ {} }};\nnow = 0;\nloop (now < .len(in_{name})) {{ sum = mix(sum, {name}(in_{name}[now])); now = now + 1; }};\n.echo(sum);",
            numbers.join(", ")
        );
        let least = if low < 0 { 128 } else { 0 };
        let near = match width {
            0 => String::new(),
            _ => format!("var near: {kind} = .narrow(now - {least}) || 0;"),
        };
        let value = if width == 0 { "now - 128" } else { "near" };
        let _ = writeln!(
            self.main,
            "now = 0;\nloop (now < 256) {{ {near} sum = mix(sum, {name}({value})); now = now + 1; }};\n.echo(sum);"
        );
    }

    /// The number as it can stand beside a value of its width.
    fn said(&mut self, width: usize, number: i128, body: &mut String) -> String {
        if number >= 0 || width == 0 {
            return number.to_string();
        }
        self.made += 1;
        let _ = writeln!(body, "var k{}: {} = {number};", self.made, WIDTHS[width].0);
        format!("k{}", self.made)
    }

    fn cases(&mut self, name: &str) {
        let width = self.below(WIDTHS.len());
        let (kind, low, high) = WIDTHS[width];
        let base = self.number(width);
        let spread = [4, 12, 40, 70, 300][self.below(5)];
        let mut borders = Vec::new();
        let (mut body, returns) = (String::new(), self.below(3) > 0);
        let moved = match (width, self.below(3)) {
            (0, 0) => format!(".wrapping_sub(x, {})", self.below(100)),
            _ => "x".into(),
        };
        for _ in 0..2 + self.below(14) {
            let mut near = || {
                let number = (base + self.random.below(spread) as i128 - spread as i128 / 2)
                    .clamp(low, high);
                borders.push(number);
                number
            };
            let (one, two, three) = (near(), near(), near());
            let (low, high) = (one.min(two), one.max(two));
            let low = self.said(width, low, &mut body);
            let high = self.said(width, high, &mut body);
            let one = self.said(width, one, &mut body);
            let two = self.said(width, two, &mut body);
            let three = self.said(width, three, &mut body);
            let test = match self.below(9) {
                0 => format!("y < {one}"),
                1 => format!("y > {one}"),
                2 => format!("y >= {low} and y <= {high}"),
                3 => format!("y < {low} or y > {high}"),
                4 => format!("y == {one} or y == {two} or y == {three}"),
                5 => format!("y != {one}{}", if returns { " and y < 3" } else { "" }),
                6 => format!("y <= {one} and y != {two}"),
                _ => format!("y == {one}"),
            };
            let value = self.below(5) * 11 + self.below(3);
            body += &match (returns, self.below(4)) {
                (true, 0) => format!("if ({test}) {{ return {value} + found; }};\n"),
                (true, _) => format!("if ({test}) {{ return {value}; }};\n"),
                (false, 0) => format!("if ({test}) {{ found = {value}; }};\n"),
                (false, 1) => format!(
                    "if ({test}) {{ found = {value}; }} else {{ found = found * 3 % 1009; }};\n"
                ),
                _ => format!("if ({test}) {{ found = found + {value}; }};\n"),
            };
        }
        let _ = writeln!(
            self.text,
            "fun[] {name}(x: {kind}): int = {{\nvar y: {kind} = {moved};\nvar[mut] found: int = 5;\n{body}return found;\n}};"
        );
        self.over(name, width, &borders);
    }

    fn divisions(&mut self, name: &str) {
        let width = self.below(WIDTHS.len());
        let (kind, low, _) = WIDTHS[width];
        let mut borders = Vec::new();
        let mut body = String::new();
        for at in 0..2 + self.below(7) {
            let by = match self.number(width) {
                0 | -1 => 3,
                number => number,
            };
            let more = self.number(width);
            borders.extend([by, by.saturating_mul(2), more]);
            let act = self.pick(&["/", "%", "%", "/"]);
            let most = by.max(2);
            let two = by.unsigned_abs().next_power_of_two().min(1 << 62) as i128;
            let two = if two > WIDTHS[width].2 { 4 } else { two };
            let by = self.said(width, by, &mut body);
            let _ = writeln!(body, "var q{at}: {kind} = x {act} {by};");
            let test = self.pick(&["==", "!=", "<", ">="]);
            let small = match self.below(3) {
                0 => 0,
                1 => more % most,
                _ => more,
            };
            let small = self.said(width, small, &mut body);
            body += &match self.below(4) {
                0 => format!(
                    "if (q{at} {test} {small}) {{ sum = .wrapping_add(sum, {}); }};\n",
                    at + 1
                ),
                1 => format!("if (x % {two} == 0) {{ sum = mix(sum, of_{kind}(x / {two})); }};\n"),
                2 if low < 0 => {
                    format!("if (q{at} < 0) {{ sum = .wrapping_mul(sum, 3) % 65537; }};\n")
                }
                _ => format!("sum = mix(sum, of_{kind}(q{at}));\n"),
            };
        }
        let _ = writeln!(
            self.text,
            "fun[] {name}(x: {kind}): int = {{\nvar[mut] sum: int = 1;\n{body}return sum;\n}};"
        );
        self.over(name, width, &borders);
    }

    fn moved_bytes(&mut self, name: &str) {
        let wide = self.below(3);
        let count = [8, 4, 2][wide];
        let mut parts = Vec::new();
        for to in 0..count {
            let from = match self.below(12) {
                0 => self.below(8),
                _ => count - 1 - to,
            };
            let mask = match self.below(10) {
                0 => "127",
                _ => "255",
            };
            parts.push(match self.below(3) {
                0 => format!(".shl(.bit_and(.ushr(x, {}), {mask}), {})", from * 8, to * 8),
                1 if mask == "255" && from < 7 => format!(
                    ".shl(.ushr(.bit_and(x, {}), {}), {})",
                    255i64 << (from * 8),
                    from * 8,
                    to * 8
                ),
                _ => format!(".shl(.bit_and(.shr(x, {}), {mask}), {})", from * 8, to * 8),
            });
        }
        let mut whole = parts.remove(0);
        for part in parts {
            let act = self.pick(&["bit_or", "bit_or", "bit_or", "bit_xor", "wrapping_add"]);
            whole = format!(".{act}({whole}, {part})");
        }
        let turned = self.below(64);
        let _ = writeln!(
            self.text,
            "fun[] {name}(x: int): int = {{\nvar y: int = {whole};\nreturn .bit_xor(y, .bit_or(.shl(x, {turned}), .ushr(x, {})));\n}};",
            (64 - turned) % 64
        );
        self.over(name, 0, &[]);
    }

    fn arithmetic(&mut self, name: &str) {
        let mut body = String::new();
        let mut known = vec!["x".to_string(), ".bit_not(x)".into()];
        for at in 0..4 + self.below(12) {
            let one = known[self.below(known.len())].clone();
            let two = match self.below(2) {
                0 => known[self.below(known.len())].clone(),
                _ => self.number(0).to_string(),
            };
            let shift = self.below(64);
            let value = match self.below(12) {
                0..=2 => format!(
                    ".wrapping_{}({one}, {two})",
                    self.pick(&["add", "sub", "mul"])
                ),
                3 => format!(
                    ".saturating_{}({one}, {two})",
                    self.pick(&["add", "sub", "mul"])
                ),
                4 | 5 => format!(
                    ".{}({one}, {two})",
                    self.pick(&["bit_and", "bit_or", "bit_xor"])
                ),
                6 => format!(
                    ".{}({one}, {shift})",
                    self.pick(&["shl", "shr", "ushr", "rotl"])
                ),
                7 => format!(
                    ".{}({one}, .bit_and({two}, 63))",
                    self.pick(&["shl", "shr", "ushr", "rotr"])
                ),
                8 => format!(".{}({one}, {two})", self.pick(&["min", "max"])),
                9 => format!(".{}({one})", self.pick(&["pop_count", "clz", "ctz"])),
                10 => {
                    let test = self.pick(&["<", "<=", "==", "!=", ">", ">="]);
                    let _ = writeln!(
                        body,
                        "var[mut] v{at}: int = {one};\nif ({one} {test} {two}) {{ v{at} = {two}; }};"
                    );
                    known.push(format!("v{at}"));
                    continue;
                }
                _ => {
                    let _ = writeln!(
                        body,
                        "var[mut] v{at}: int = {one};\nif (.ult({one}, {two})) {{ v{at} = .wrapping_add(v{at}, 1); }};"
                    );
                    known.push(format!("v{at}"));
                    continue;
                }
            };
            let _ = writeln!(body, "var v{at}: int = {value};");
            known.push(format!("v{at}"));
        }
        let all: String = known
            .iter()
            .map(|name| format!("sum = mix(sum, {name});\n"))
            .collect();
        let _ = writeln!(
            self.text,
            "fun[] {name}(x: int): int = {{\nvar[mut] sum: int = 0;\n{body}{all}return sum;\n}};"
        );
        self.over(name, 0, &[]);
    }

    fn counted(&mut self, name: &str) {
        let width = self.below(WIDTHS.len());
        let (kind, low, high) = WIDTHS[width];
        let edge = self.below(4) == 0;
        let most = [4, 20, 90][self.below(3)];
        let rounds = 1 + self.below(most) as i128;
        let step = [1, 1, 1, 2, 3, 7][self.below(6)];
        let up = self.below(3) > 0;
        let start = match (edge, up) {
            (true, true) => high - rounds * step - self.below(2) as i128,
            (true, false) => low + rounds * step + self.below(2) as i128,
            (false, true) => (self.below(9) as i128 - 4).max(low),
            (false, false) => rounds * step + self.below(3) as i128,
        }
        .clamp(low, high);
        let end = if up {
            start + rounds * step
        } else {
            start - rounds * step
        };
        let end = end.clamp(low, high);
        let (test, sign) = match (up, self.below(3)) {
            (true, 0) => ("<=", "+"),
            (true, 1) if step == 1 => ("!=", "+"),
            (true, _) => ("<", "+"),
            (false, 0) => (">=", "-"),
            (false, 1) if step == 1 => ("!=", "-"),
            (false, _) => (">", "-"),
        };
        let mut body = String::new();
        let bound = match self.below(3) {
            0 => "end".to_string(),
            _ => self.said(width, end, &mut body),
        };
        let kinds = self.below(7);
        let known = body;
        let body = match kinds {
            0 => "sum = mix(sum, of(i));",
            1 => "row[place] = row[place] * 3 % 1009 + place; sum = .wrapping_add(sum, row[(place + 3) % 16]);",
            2 => "sum = .wrapping_add(sum, row[place]); if (sum % 97 == x % 50) { break; };",
            3 => "row[place] = sum; sum = .wrapping_mul(row[(place + 1) % 16], 7) + 1;",
            4 => "few.a = few.a % 10007 * 5 + place; few.d = few.a % 3 == 0; if (few.d) { sum = sum + few.a; };",
            5 => "var held: int = sum; sum = other; other = .wrapping_add(held, other);",
            _ => "if (row[place] > place) { sum = sum + 1; } else { sum = sum - row[place]; if (sum < -500) { break; }; };",
        }
        .replace("of(i)", &format!("of_{kind}(i)"));
        let last = self.below(2) == 0;
        let next = format!("i = i {sign} {step};");
        let (first, second) = if last { (body, next) } else { (next, body) };
        let _ = writeln!(
            self.text,
            "pro[] {name}(x: int, end: {kind}): int = {{
var[mut] row: {row} = {{ 5, 3, 9, 1, 0, 7, 2, 8, 6, 4, 11, 15, 12, 14, 13, 10 }};
var[mut] few: Few = {{ a = x, b = 1, c = 2, d = false, e = 3, name = \"n\" }};
var[mut] sum: int = x;
var[mut] other: int = 1;
var[mut] place: int = 0;
var[mut] i: {kind} = {start};
{known}loop (i {test} {bound}) {{
{first}
place = (place + 1) % 16;
{second}
}};
sum = mix(sum, other + few.a + place);
place = 0;
loop (place < 16) {{ sum = mix(sum, row[place]); place = place + 1; }};
return mix(sum, of_{kind}(i));
}};",
            row = self.random.pick(&["vec[int]", "arr[int, 16]"]),
        );
        let _ = writeln!(
            self.main,
            "now = 0;\nloop (now < 5) {{ .echo({name}(now * 13, {end})); now = now + 1; }};"
        );
    }

    fn floats(&mut self, name: &str) {
        let mut body = String::new();
        let mut names = vec!["x".to_string(), "y".into()];
        let fields = [
            "t.one", "t.two", "t.three", "t.four", "row[0]", "row[1]", "row[2]", "row[3]",
        ];
        for at in 0..5 + self.below(14) {
            let act = self.pick(&["+", "-", "*", "/", "/"]);
            let (one, two) = (
                names[self.below(names.len())].clone(),
                names[self.below(names.len())].clone(),
            );
            let (first, base) = (self.below(3), self.below(2) * 4);
            let (left, right) = (fields[base + first], fields[base + first + 1]);
            body += &match self.below(9) {
                0 | 1 => format!("{left} = {left} {act} {one};\n{right} = {right} {act} {one};\n"),
                2 => format!("{left} = .sqrt(.flt_abs({one} * {two}));\n{right} = .sqrt(.flt_abs({two}) + 0.5);\n"),
                3 => format!("{left} = {one} {act} {two};\n{right} = {two} {act} {one};\n"),
                4 => {
                    let test = self.pick(&["<", "<=", ">", ">=", "==", "!="]);
                    format!("if ({one} {test} {two}) {{ {left} = {one}; }} else {{ {right} = {two}; }};\n")
                }
                5 => format!("if (not ({one} < {two})) {{ sum = .wrapping_add(sum, {}); }};\n", at + 1),
                6 => {
                    let act = self.pick(&[".flt_abs(", ".flt_floor_f(", ".flt_trunc_f(", ".sqrt(.flt_abs("]);
                    let end = if act.starts_with(".sqrt") { ")" } else { "" };
                    format!("{left} = {act}{one}){end};\n")
                }
                7 => format!("sum = mix(sum, .flt_to_int({one}));\n{left} = .int_to_flt(sum);\n"),
                _ => {
                    names.push(format!("v{at}"));
                    let from = fields[self.below(8)];
                    format!("var v{at}: flt = {from} {act} {one};\n")
                }
            };
        }
        let rounds = 1 + self.below(5);
        let _ = writeln!(
            self.text,
            "fun[] {name}(x: flt, y: flt): int = {{
var[mut] t: Two = {{ one = 1.0, two = x, three = y, four = -2.5 }};
var[mut] row: arr[flt, 4] = {{ y, 0.25, 3.0, x }};
var[mut] sum: int = 0;
var[mut] round: int = 0;
loop (round < {rounds}) {{
{body}round = round + 1;
}};
sum = mix(mix(mix(mix(sum, bits(t.one)), bits(t.two)), bits(t.three)), bits(t.four));
return mix(mix(mix(mix(sum, bits(row[0])), bits(row[1])), bits(row[2])), bits(row[3]));
}};"
        );
        let _ = writeln!(
            self.main,
            "now = 0;\nloop (now < .len(floats)) {{ below = 0; loop (below < .len(floats)) {{ sum = mix(sum, {name}(floats[now], floats[below])); below = below + 1; }}; .echo(sum); now = now + 1; }};"
        );
    }

    /// Walks over a vector up to its length while the vector changes.
    fn walk(&mut self, name: &str) {
        let changes = [
            "row.push(i);",
            "if (i % 3 == 0) { row.pop(); };",
            "if (i == 4) { row.clear(); };",
            "row.truncate(9);",
            "row = other;",
            "row[i] = .wrapping_add(row[i], 1);",
            "grow([mut, bor]row, i);",
            "other[i % 5] = row[i];",
            "row.remove_at(0);",
            "row.swap(0, i);",
            "if (row[i] == 6) { i = i + 2; };",
            "if (row[i] == 2) { i = i - 1; row[i] = 5; };",
            "",
        ];
        let (one, two) = (changes[self.below(13)], changes[self.below(13)]);
        let read = self.pick(&[
            "sum = mix(sum, row[i]);",
            "row[i] = sum % 1009;",
            "sum = .wrapping_add(sum, .wrapping_mul(row[i], row[i]));",
            "if (i > 0) { sum = mix(sum, row[i - 1]); };",
        ]);
        let (length, before) = match self.below(3) {
            0 => ("count", ""),
            1 => (".len(row)", "count = .len(row);"),
            _ => (".len(row)", ""),
        };
        let mut steps = [one, read, two];
        let turn = self.below(3);
        steps.rotate_left(turn);
        let start = self.below(3);
        let _ = writeln!(
            self.text,
            "pro[] {name}(from: vec[int], x: int): int = {{
var[mut] row: vec[int] = from;
var[mut] other: vec[int] = {{ x, 2, 6, 1, 0, 7 }};
var[mut] sum: int = x;
var[mut] count: int = .len(row);
var[mut] rounds: int = 0;
var[mut] i: int = {start};
{before}
loop (i < {length}) {{
{}
i = i + 1;
rounds = rounds + 1;
if (rounds > 40) {{ break; }};
}};
sum = mix(sum, .len(row));
loop (item in row) {{ sum = mix(sum, item); }};
loop (item in other) {{ sum = mix(sum, item); }};
return mix(sum, i);
}};",
            steps.join("\n")
        );
        let _ = writeln!(self.main, "last.push({name});");
    }

    /// Shares texts between variables, records and vectors.
    fn texts(&mut self, name: &str) {
        let mut body = String::new();
        for _ in 0..4 + self.below(9) {
            let step = match self.below(14) {
                0 => "one = two;",
                1 => "two = one + \"x\";",
                2 => "one = one + .int_to_str(i);",
                3 => "few.name = one;",
                4 => "two = few.name;",
                5 => "kept.push(one);",
                6 => "if (.len(kept) > 2) { one = kept[1]; };",
                7 => "kept[0] = two;",
                8 => "if (i % 2 == 0) { var held: Few = few; few.name = held.name + two; };",
                9 => "if (.len(one) > 60) { one = \"s\"; };",
                10 => "two = told(one, i);",
                11 => "if (.len(kept) > 4) { var parts: vec[str] = kept; kept = {\"fresh\"}; sum = sum + .len(parts[2]); };",
                12 => "if (one == two) { sum = sum + 1; } else { if (one < two) { sum = sum + 5; }; };",
                _ => "few.name = \"lit\"; two = \"lit\";",
            };
            body += step;
            body.push('\n');
        }
        let rounds = 1 + self.below(12);
        let _ = writeln!(
            self.text,
            "pro[] {name}(from: str, x: int): str = {{
var[mut] one: str = from;
var[mut] two: str = \"word\";
var[mut] few: Few = {{ a = x, b = 1, c = 2, d = false, e = 3, name = from }};
var[mut] kept: vec[str] = {{ one, \"b\" }};
var[mut] sum: int = 0;
var[mut] i: int = 0;
loop (i < {rounds}) {{
{body}if (.len(one) > 90) {{ one = .str_sub(one, 3, 20); }};
if (.len(two) > 90) {{ two = .str_sub(two, 3, 20); }};
if (.len(few.name) > 90) {{ few.name = two; }};
i = i + 1;
}};
loop (item in kept) {{ sum = mix(sum, .len(item)); }};
return one + \"|\" + two + \"|\" + few.name + \"|\" + .int_to_str(sum);
}};"
        );
        let _ = writeln!(
            self.main,
            ".echo({name}(\"start\", 1));\n.echo({name}(\"\", 2));"
        );
    }

    /// Writes loops that never end where no run gets to, ones that never start
    /// and ones that only a return leaves.
    fn endless(&mut self, name: &str) {
        let mut body = String::new();
        for _ in 0..1 + self.below(4) {
            let guard = self.pick(&[
                "x > 1000",
                "x < -5000",
                "i == 77",
                "sum == 12345 and x > 200",
            ]);
            let forever = self.pick(&[
                "loop (true) {};",
                "loop (true) { i = i + 1; };",
                "loop (true) { loop (true) {}; };",
                "loop (true) { if (x == 0) { loop (true) {}; }; i = i - 1; };",
                "loop (x == x) { sum = mix(sum, i); }; .echo(sum);",
                "loop (true) { loop (i > 2) {}; }; i = 3;",
                "loop (true) { .echo(i); }; return 3;",
                "loop (true) { when(i) { is(4) { return 9; } * {} }; };",
            ]);
            body += &match self.below(6) {
                0 => "loop (false) { sum = sum + 1; };\n".into(),
                1 => format!("loop ({guard}) {{}};\n"),
                2 => "i = 0;\nloop (i < 7) { i = i + 1; };\n".into(),
                _ => format!("if ({guard}) {{ {forever} }};\n"),
            };
            body += "sum = mix(sum, i);\n";
        }
        let end = self.pick(&[
            "return mix(sum, i);",
            "loop (true) { i = i + 1; if (i > x % 9) { return mix(sum, i); }; };\nreturn sum;",
            "loop (true) { if (x > 1000) { loop (true) {}; }; return sum; };\nreturn i;",
        ]);
        let _ = writeln!(
            self.text,
            "pro[] {name}(x: int): int = {{\nvar[mut] sum: int = x;\nvar[mut] i: int = 1;\n{body}{end}\n}};
pro[] {name}_never(x: int): int = {{\nloop (true) {{}};\nreturn {name}(x);\n}};
pro[] {name}_silent(): non = {{\nloop (true) {{}};\nreturn;\n}};"
        );
        let _ = writeln!(
            self.main,
            "now = 0;\nloop (now < 40) {{ sum = mix(sum, {name}(now - 9)); now = now + 1; }};\n.echo(sum);\nif (now == 41) {{ .echo({name}_never(now)); }};"
        );
        if self.below(3) == 0 {
            let _ = writeln!(self.main, "[spn, det]{name}_silent();");
        }
    }

    /// Changes a map and checks it against a row of the same values.
    fn maps(&mut self, name: &str) {
        let (key, spelled) = [
            ("int", "k * 7919 - 9"),
            ("i32", ".narrow(k - 8) || 0"),
            ("u8", ".narrow(k * 16) || 0"),
            ("str", "\"key\" + .int_to_str(k)"),
        ][self.below(4)];
        let (value, made, read) = [
            ("int", "sum", "got"),
            ("i16", ".narrow(sum % 30000) || 0", "of_i16(got)"),
            ("str", "\"v\" + .int_to_str(sum % 77)", ".len(got)"),
            (
                "Two",
                "{ one = 1.5, two = .int_to_flt(i), three = 0.0, four = -1.0 }",
                "bits(got.two)",
            ),
        ][self.below(4)];
        let mut body = String::new();
        for _ in 0..2 + self.below(5) {
            let (part, at) = (2 + self.below(6), self.below(2));
            let (change, set) = self.pick_pair(&[
                ("held.insert(key, fresh)", "row[k] = i;"),
                ("held.insert(key, fresh)", "row[k] = i;"),
                ("held.remove(key)", "row[k] = -1;"),
                ("held.get(key)", ""),
            ]);
            let _ = writeln!(
                body,
                "if (i % {part} == {at}) {{ var before: opt[{value}] = {change}; when(before) {{ on(got) {{ sum = mix(sum, {read}); if (row[k] < 0) {{ wrong = wrong + 1; }}; }} * {{ if (row[k] >= 0) {{ wrong = wrong + 1; }}; }} }}; {set} }};"
            );
        }
        if self.below(3) == 0 {
            body += "if (i == 40) { held.clear(); loop (k in some) { row[k] = -1; }; };\n";
        }
        let some: Vec<String> = (0..16).map(|at| at.to_string()).collect();
        let _ = writeln!(
            self.text,
            "pro[] {name}(x: int): int = {{
var[mut] held: map[{key}, {value}] = {{}};
var some: vec[int] = {{ {some} }};
var[mut] row: vec[int] = {{ {none} }};
var[mut] sum: int = x;
var[mut] wrong: int = 0;
var[mut] i: int = 0;
loop (i < {rounds}) {{
var k: int = .bit_and(mix(sum, i), 15);
var key: {key} = {spelled};
var fresh: {value} = {made};
{body}i = i + 1;
}};
var[mut] count: int = 0;
loop (k in some) {{ var key: {key} = {spelled}; if (row[k] >= 0) {{ count = count + 1; }}; if (held.contains(key) != (row[k] >= 0)) {{ wrong = wrong + 1; }}; }};
if (.len(held) != count or .len(held.keys()) != count or .len(held.values()) != count) {{ wrong = wrong + 1; }};
if (wrong > 0) {{ .echo(\"wrong map\"); }};
.echo(held.keys());
.echo(held);
return sum;
}};",
            some = some.join(", "),
            none = vec!["-1"; 16].join(", "),
            rounds = 20 + self.random.below(100),
        );
        let _ = writeln!(self.main, ".echo({name}(3));\n.echo({name}(-77));");
    }

    fn pick_pair<'a>(&mut self, items: &[(&'a str, &'a str)]) -> (&'a str, &'a str) {
        items[self.below(items.len())]
    }

    /// Writes routines that call each other in a ring, or down a ladder on which
    /// each calls the next one more than once.
    fn rings(&mut self, name: &str) {
        let (count, is_ring) = (2 + self.below(4), self.below(3) > 0);
        let count = if is_ring { count } else { count * 3 };
        for at in 0..count {
            let next = (at + 1) % count;
            let mut body = String::new();
            for _ in 0..[0, 0, 1, 9][self.below(4)] {
                body += self.pick(&[
                    "y = mix(y, x);\n",
                    "if (y % 3 == 0) { y = y / 3 + x; };\n",
                    "y = .bit_xor(y, .shl(x, 5));\n",
                ]);
            }
            let end = match (is_ring, at + 1 == count) {
                (false, true) => "return mix(y, x);".into(),
                (false, false) => {
                    format!("return .wrapping_add({name}r{next}(x + 1), {name}r{next}(y));")
                }
                _ => {
                    let less = 1 + self.below(3);
                    let call = format!("{name}r{next}(x - {less})");
                    match self.below(4) {
                        0 => format!("return mix(y, {call});"),
                        1 => format!("y = {call};\nreturn mix(y, {name}r{at}(x - 4));"),
                        2 => format!(
                            "if (x % 2 == 0) {{ return {name}r0(x - 1); }};\nreturn {call};"
                        ),
                        _ => format!("return {call};"),
                    }
                }
            };
            let _ = writeln!(
                self.text,
                "fun[] {name}r{at}(x: int): int = {{\nif (x < 1) {{ return {at}; }};\nvar[mut] y: int = x;\n{body}{end}\n}};"
            );
        }
        let _ = writeln!(
            self.main,
            "now = 0;\nloop (now < 9) {{ sum = mix(sum, {name}r{}(now)); now = now + 1; }};\n.echo(sum);\n.echo({name}r0(3));",
            self.random.below(count)
        );
    }

    /// Reads and sets places that may be the same.
    fn places(&mut self, name: &str) {
        let mut body = String::new();
        for _ in 0..3 + self.below(9) {
            let places = [
                "row[i]",
                "row[j]",
                "row[0]",
                "few.a",
                "more[i]",
                "sum",
                "row[.bit_and(sum, 7)]",
            ];
            let (one, two) = (places[self.below(7)], places[self.below(7)]);
            let act = self.pick(&["add", "sub", "mul"]);
            body += &match self.below(6) {
                0..=2 => format!("{one} = .wrapping_{act}({one}, {two});\n"),
                3 => format!("if ({one} > {two}) {{ {one} = {two}; }};\n"),
                4 => "few.b = few.e; few.e = few.b / 3 + 1; few.d = not few.d;\n".into(),
                _ => format!("tell([mut, bor]row, i);\n{one} = {two};\n"),
            };
        }
        let _ = writeln!(
            self.text,
            "pro[] {name}(row[mut, bor]: vec[int], more[mut, bor]: vec[int], few[mut, bor]: Few, j: int): int = {{
var[mut] sum: int = 3;
var[mut] i: int = 0;
loop (i < 8) {{
{body}i = i + 1;
}};
return sum;
}};"
        );
        let _ = writeln!(
            self.main,
            "now = 0;\nloop (now < 8) {{ .echo({name}([mut, bor]left, [mut, bor]right, [mut, bor]whole, now)); now = now + 1; }};\n.echo(left);\n.echo(right);\n.echo(whole);"
        );
    }
}

pub fn program(seed: u64) -> String {
    let mut writer = Writer {
        random: Random::new(seed ^ 0xA11_5EED),
        text: START.into(),
        main: String::new(),
        made: 0,
    };
    for (kind, _, _) in &WIDTHS {
        let value = match *kind {
            "int" => "x",
            "u64" => ".narrow(x % 9223372036854775783) || -1",
            _ => ".widen(x)",
        };
        let _ = writeln!(
            writer.text,
            "fun[] of_{kind}(x: {kind}): int = {{ return {value}; }};"
        );
    }
    writer.text += r#"pro[] grow(row[mut, bor]: vec[int], i: int): non = { if (i % 2 == 0) { row.push(i * 3); } else { row.pop(); }; };
pro[] tell(row[mut, bor]: vec[int], i: int): non = { row[i] = row[i] / 2 + 1; };
fun[] told(text: str, i: int): str = { if (i % 3 == 1) { return text; }; return .int_to_str(i) + text; };
"#;
    const SHAPES: [fn(&mut Writer, &str); 12] = [
        Writer::cases,
        Writer::divisions,
        Writer::moved_bytes,
        Writer::arithmetic,
        Writer::counted,
        Writer::floats,
        Writer::texts,
        Writer::places,
        Writer::endless,
        Writer::rings,
        Writer::maps,
        Writer::counted,
    ];
    for _ in 0..10 {
        writer.made += 1;
        let name = format!("f{}", writer.made);
        let shape = SHAPES[writer.below(SHAPES.len())];
        shape(&mut writer, &name);
    }
    let (kept, mut ends) = (std::mem::take(&mut writer.main), String::new());
    if writer.below(2) == 0 {
        writer.walk("walk");
        ends = "now = 0;\nloop (now < 6) { .echo(walk({ 4, 6, 2, 9, 6, 1, 8, 2, 5, 3 }, now)); now = now + 1; };\n"
            .into();
    }
    format!(
        "{}pro[] main(): int = {{
var[mut] sum: int = 0;
var[mut] now: int = 0;
var[mut] below: int = 0;
var[mut] left: vec[int] = {{ 4, 6, 2, 9, 6, 1, 8, 2 }};
var[mut] right: vec[int] = {{ 1, 1, 2, 3, 5, 8, 13, 21 }};
var[mut] whole: Few = {{ a = 100, b = -7, c = 2, d = true, e = 90, name = \"whole\" }};
var floats: vec[flt] = {{ 0.0, -0.0, 1.0, -1.5, 0.1, 1000000.25, .flt_from_bits(9218868437227405312), .flt_from_bits(-4503599627370496), .flt_from_bits(9221120237041090560), .flt_from_bits(1), 2.0 }};
{kept}{ends}return 0;
}};
",
        writer.text
    )
}
