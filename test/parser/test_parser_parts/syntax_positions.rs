use super::*;

const NEUTRAL: &str = "zz";

const EXPRESSIONS: &[&str] = &[
    "-99",
    "-a",
    "+a",
    "+5",
    "not a",
    "not not a",
    "- -a",
    "-1.5",
    "a + 1",
    "a - 1",
    "a -1",
    "a - -1",
    "a * -b",
    "a / b",
    "a % b",
    "a ^ b ^ c",
    "-a ^ 2",
    "-a + b",
    "-a.b",
    "-a.b(1)",
    "-f(1)",
    "-f(1) + 2",
    "a + b * c - d",
    "(a + b) * c",
    "(a) - 1",
    "(-a)",
    "(a) (1)",
    "(a).b(1) + 1",
    "a == b",
    "a != -b",
    "a < b",
    "a <= b",
    "a > b",
    "a >= b",
    "a + 1 == b - 1",
    "a and b or c",
    "a xor b",
    "a nand b",
    "a nor b",
    "not a and b",
    "a is b",
    "a in b",
    "a has b",
    "1 .. 5",
    "a ... b",
    "-1 .. -5",
    "f()",
    "f(1, -2)",
    "f(x = -1)",
    "f(1) + 2",
    "f(1) - 2",
    "f(1) == 2",
    "f(1).g(2)",
    "f(1).g(2) * 3",
    "f(1)[2]",
    "f(1)[2] - 1",
    "f(1)(2)",
    "f(1) and g(2)",
    "a.b",
    "a.b - 1",
    "a.b(1)",
    "a.b(1) - 1",
    "a.b(1).c",
    "a.b(1).c == 1",
    "a.b.c(1)",
    "a[1]",
    "a[1] + 1",
    "a[b == c]",
    "a[-1]",
    "a[1][2] - a[0]",
    "a[1].b(2) - 1",
    "a[1:2]",
    "a[1](2) + 1",
    "p::q",
    "p::q(1)",
    "p::q(1) - 1",
    "p::q::r(1).s",
    "f::[int](1)",
    "f::[int](1) - 1",
    ".len(a)",
    ".len(a) - 1",
    ".len(a) == 1",
    "[bor]a",
    "[mut, bor]a",
    "[mov]a.b",
    "[mov]a.b(1)",
    "[mov]a[1]",
    "[cpy]a + 1",
    "[cln]f(1)",
    "[uwp]a",
    "[uwp]a - 1",
    "[uwp]f(1) + 2",
    "[drf]a",
    "[drf]a + 1",
    "[drf]a == b",
    "[drf]a.b(1) - 1",
    "[ref]a",
    "[end]a",
    "-[drf]a",
    "not [uwp]a",
    "[>]f(1)",
    "a[rx]",
    "a | await",
    "f(1) || 5",
    "f(1) || -5",
    "f(1) || a + 1",
    "f(1) || g(2)",
    "f(1) || g(2) + 1",
    "f(1) || g(2) - 1 || 3",
    "f(1) || a.b(2) * 2",
    "f(1) || .len(a) + 1",
    "f(1) || (a)(1) + 1",
    "f(1) || [drf]a",
    "f(1) || a[1]",
    "f(1) || a == b",
    "f(1) || report 4",
    "f(1) || report -4",
    "f(1) || report",
    "f(1) || panic \"x\"",
    "f(1) + 1 || 2",
    "-f(1) || 2",
    "a.b(1) || 2",
    "a.b(1) + 1 || 2",
    ".len(a) || 2",
    "p::q(1) || 2",
    "f(1) || on(e) { e; }",
    "f(1) || on(e) { -1 }",
    "f(1) | g(2)",
    "f(1) | g(2) + 1",
    "\"x\"",
    "'x'",
    "true",
    "nil",
    "true and not false",
    "fun(x: int): int = { return -x; }",
    "fun(x: int): int => -x",
    "(x: int): int { return -x; }",
    "|x| -x",
    "|x| x + 1",
    "if (a) { is 1 -> -2; * -> 3; } + 1",
    "when (a) { is 1 -> -2; * -> 3; }.b(1)",
    "\"f\"(1) + 1",
    "a$ + 1",
    "0x1F - 1",
    "0b101 - 1",
    "this.b - 1",
    "self.b(1) - 1",
    "f(1)\n    .g(2)\n    .h(3)",
    "a\n    - 1",
    "a\n    and b",
    "a /* mid */ - 1",
    "a - /* mid */ 1",
    "- /* mid */ 1",
    "f(/* mid */)",
    "f(1 /* mid */, /* mid */ 2)",
    "f(1) /* mid */ || 2",
    "f(1) || /* mid */ -2",
];

/// Wraps an expression in every position that takes one.
const POSITIONS: &[&str] = &[
    "fun[] t(): int = { @ };",
    "fun[] t(): int = { @; };",
    "fun[] t(): int = {\n    @\n};",
    "fun[] t(): int = { a = 1; @ };",
    "fun[] t(): int = { a = 1;@};",
    "fun[] t(): int = { ;@;};",
    "fun[] t(): int = { f(1); @; a = 1; };",
    "fun[] t(): int = { if (a) { a = 1; } @ };",
    "fun[] t(): int = { { a = 1; }; @ };",
    "fun[] t(): int = => @;",
    "fun[] t(): int = { return @; };",
    "fun[] t(): int = { return @ };",
    "fun[] t(): int = { return\n    @\n    ; };",
    "fun[] t(): int = { return (@); };",
    "fun[] t(): int = { return ( @ ) + 1; };",
    "fun[] t(): int = { yield @; };",
    "fun[] t(): int = { report @; };",
    "fun[] t(): int = { report @ };",
    "fun[] t(): int = { check(@); };",
    "fun[] t(): int = { var v: int = @; };",
    "fun[] t(): int = { var v = @ };",
    "fun[] t(): int = { var v: int = @, w: int = 1; };",
    "fun[] t(): int = { lab v = @; };",
    "fun[] t(): int = { v = @; };",
    "fun[] t(): int = { v = @ };",
    "fun[] t(): int = { v += @; };",
    "fun[] t(): int = { v.w = @; };",
    "fun[] t(): int = { v[@] = 1; };",
    "fun[] t(): int = { [drf]v = @; };",
    "fun[] t(): int = { g(@); };",
    "fun[] t(): int = { g(@, 1); };",
    "fun[] t(): int = { g(1, @); };",
    "fun[] t(): int = { g(1; @;); };",
    "fun[] t(): int = { g(x = @); };",
    "fun[] t(): int = { g(... @); };",
    "fun[] t(): int = { g.h(@); };",
    "fun[] t(): int = { .echo(@); };",
    "fun[] t(): int = { v = { @, 1 }; };",
    "fun[] t(): int = { v = { 1, @ }; };",
    "fun[] t(): int = { v = { 1; @; }; };",
    "fun[] t(): int = { v = { x = @, y = 2 }; };",
    "fun[] t(): int = { v = { x = @; y = 2; }; };",
    "fun[] t(): int = { v = { x = 1, y = @ }; };",
    "fun[] t(): int = { v = w[@]; };",
    "fun[] t(): int = { if (@) { a = 1; } };",
    "fun[] t(): int = { if (a) { @ } else { 1 } };",
    "fun[] t(): int = { if (a) { 1 } else { @ } };",
    "fun[] t(): int = { if (a) => @ };",
    "fun[] t(): int = { v = if (a) { is 1 -> @; * -> 2; }; };",
    "fun[] t(): int = { v = if (a) { is 1 -> 2; * -> @; }; };",
    "fun[] t(): int = { v = when (a) { is 1 -> @; * -> 2; }; };",
    "fun[] t(): int = { v = if (a) { in @ -> 1; * -> 2; }; };",
    "fun[] t(): int = { when (@) { case (1) { a = 1; } * { a = 2; } } };",
    "fun[] t(): int = { when (a) { case (@) { a = 1; } * { a = 2; } } };",
    "fun[] t(): int = { when (a) { case (1) { @ } * { 2 } } };",
    "fun[] t(): int = { when (a) { case (1) => @ * { 2 } } };",
    "fun[] t(): int = { when (a) { case (1) { 1 } * { @ } } };",
    "fun[] t(): int = { when (a) { is (@) { 1 } } };",
    "fun[] t(): int = { when (a) { in (@) { 1 } } };",
    "fun[] t(): int = { while (@) { a = 1; } };",
    "fun[] t(): int = { loop (true) { @; } };",
    "fun[] t(): int = { for (i in @) { a = 1; } };",
    "fun[] t(): int = { for (i in a when @) { a = 1; } };",
    "fun[] t(): int = { dfr { @; } };",
    "fun[] t(): int = { v = g() || (@); };",
    "fun[] t(): int = { v = |x| (@); };",
    "fun[] t(): int = { v = fun(x: int): int = { return @; }; };",
    "fun[] t(): int = { v = [>](@); };",
    "fun[] t(p: int = @): int = { return 1; };",
    "typ T: rec = { x: int = @; };",
    "var[exp] v: int = @;",
    "con v: int = @;",
    "fun[] t(): int = { // note\n @ };",
    "fun[] t(): int = { /* note */ @ };",
    "fun[] t(): int = { a = 1; /* note */ @ };",
    "fun[] t(): int = { return /* note */ @; };",
    "fun[] t(): int = { return @ /* note */; };",
    "fun[] t(): int = { @ /* note */ };",
    "fun[] t(): int = { @ // note\n };",
    "fun[] t(): int = { g(/* note */ @ /* note */, 1); };",
    "fun[] t(): int = { v = { /* note */ @ /* note */ }; };",
];

fn read(text: &str) -> Result<String, String> {
    let mut stream = FileStream::from_preloaded(vec![fol_stream::Source {
        call: "place.fol".into(),
        path: "place.fol".into(),
        data: text.into(),
        namespace: String::new(),
        package: "place".into(),
    }])
    .unwrap();
    let mut lexer = Elements::init(&mut stream);
    AstParser::new()
        .parse(&mut lexer)
        .map(|node| plain(&format!("{node:?}")))
        .map_err(|errors| {
            let messages = errors.iter().map(|error| error.message.clone());
            messages.collect::<Vec<_>>().join("; ")
        })
}

/// Leaves out the numbers of syntax nodes and the comments.
fn plain(tree: &str) -> String {
    let mut text = String::new();
    let mut parts = tree.split("SyntaxNodeId(");
    text.push_str(parts.next().unwrap());
    for part in parts {
        let rest = part.trim_start_matches(|digit: char| digit.is_ascii_digit());
        text.push_str(rest.strip_prefix(')').unwrap());
    }
    while let Some(start) = text.find("Commented { leading_comments: ") {
        let node = start + text[start..].find("node: ").unwrap() + "node: ".len();
        let mut depth = 0usize;
        let mut end = node;
        for (at, sign) in text[node..].char_indices() {
            match sign {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    end = node + at;
                    break;
                }
                _ => {}
            }
        }
        let close = end + text[end..].find("] }").unwrap() + "] }".len();
        text = format!("{}{}{}", &text[..start], &text[node..end], &text[close..]);
    }
    while let Some(start) = text.find("Comment { kind: ") {
        let end = start + text[start..].find("\" }").unwrap() + "\" }".len();
        let before = text[..start].strip_suffix(", ");
        let after = &text[end..];
        text = match before {
            Some(before) => format!("{before}{after}"),
            None => format!(
                "{}{}",
                &text[..start],
                after.strip_prefix(", ").unwrap_or(after)
            ),
        };
    }
    text
}

/// The tree of an expression that stands in brackets behind 'return'.
fn alone(expression: &str) -> String {
    let around = read("fun[] t(): int = { return (zz); };").unwrap();
    let (front, back) = around.split_once(&neutral()).unwrap();
    let tree = read(&format!("fun[] t(): int = {{ return ({expression}); }};"))
        .unwrap_or_else(|error| panic!("{expression}: {error}"));
    let tree = tree.strip_prefix(front).unwrap();
    tree.strip_suffix(back).unwrap().to_string()
}

fn neutral() -> String {
    let tree = read("fun[] t(): int = { return zz; };").unwrap();
    let start = tree.find("Identifier {").unwrap();
    let end = start + tree[start..].find('}').unwrap() + 1;
    tree[start..end].to_string()
}

#[test]
fn operators_bind_as_their_brackets_show() {
    let pairs = [
        ("a - b - c", "(a - b) - c"),
        ("a - b + c", "(a - b) + c"),
        ("a / b * c", "(a / b) * c"),
        ("a % b * c", "(a % b) * c"),
        ("a + b * c", "a + (b * c)"),
        ("a * b + c * d", "(a * b) + (c * d)"),
        ("a ^ b ^ c", "a ^ (b ^ c)"),
        ("a * b ^ c", "a * (b ^ c)"),
        ("-a * b", "(-a) * b"),
        ("-a + b", "(-a) + b"),
        ("a - -b", "a - (-b)"),
        ("-a.b", "-(a.b)"),
        ("-a[1]", "-(a[1])"),
        ("-f(1).g(2)", "-(f(1).g(2))"),
        ("a + b < c * d", "(a + b) < (c * d)"),
        ("a == b and c != d", "(a == b) and (c != d)"),
        ("a or b and c", "a or (b and c)"),
        ("a and b or c and d", "(a and b) or (c and d)"),
        ("a or b xor c", "a or (b xor c)"),
        ("a xor b and c", "a xor (b and c)"),
        ("not a and b", "(not a) and b"),
        ("not a or b", "(not a) or b"),
        ("a + 1 .. b * 2", "(a + 1) .. (b * 2)"),
        ("a in b and c", "(a in b) and c"),
        ("f(1) || a + 1", "f(1) || (a + 1)"),
        ("f(1) || a or b", "f(1) || (a or b)"),
        ("a + f(1) || b", "(a + f(1)) || b"),
        ("f(1) || g(2) || c", "(f(1) || g(2)) || c"),
        ("[uwp]a + 1", "([uwp]a) + 1"),
        ("[uwp]a.b", "[uwp](a.b)"),
        ("[drf]a * [drf]b", "([drf]a) * ([drf]b)"),
        ("[cpy]a == b", "([cpy]a) == b"),
        ("[bor]a.b(1)", "([bor]a).b(1)"),
        ("[drf]a.b(1) + c", "(([drf]a).b(1)) + c"),
        ("-[uwp]a", "-([uwp]a)"),
        ("not [uwp]a == b", "(not ([uwp]a)) == b"),
    ];
    for (short, long) in pairs {
        assert_eq!(alone(short), alone(long), "{short}");
    }
}

#[test]
fn comments_add_neither_arguments_nor_elements() {
    let pairs = [
        ("f(/* c */)", "f()"),
        ("f(1, /* c */)", "f(1)"),
        ("f(/* c */ 1 /* d */, /* e */ 2)", "f(1, 2)"),
        (
            "{ /* c */ x = 1 /* d */, /* e */ y = 2 /* f */ }",
            "{ x = 1, y = 2 }",
        ),
    ];
    for (noted, bare) in pairs {
        assert_eq!(alone(noted), alone(bare), "{noted}");
    }
}

#[test]
fn values_end_where_the_next_thing_starts() {
    let text = std::fs::read_to_string("test/parser/syntax_shapes.fol").unwrap();
    assert_eq!(read(&text).err(), None);
}

#[test]
fn a_choice_ends_in_front_of_its_default_arm() {
    for arrow in ["=>", "=> -"] {
        let short = format!("fun[] t(): int = {{ when (a) {{ case (1) {arrow} b * {{ 2 }} }} }};");
        let long = short.replace("b *", "b; *");
        assert_eq!(read(&short), read(&long));
    }
}

#[test]
fn an_expression_has_the_same_tree_in_every_position() {
    let neutral = neutral();
    let mut wrong = Vec::new();
    for position in POSITIONS {
        let frame = match read(&position.replace('@', NEUTRAL)) {
            Ok(frame) => frame,
            Err(error) => {
                wrong.push(format!("{position}\n  {error}"));
                continue;
            }
        };
        for expression in EXPRESSIONS {
            if position.contains("while") && *expression == "a in b" {
                continue;
            }
            let text = position.replace('@', expression);
            let wanted = frame.replace(&neutral, &alone(expression));
            match read(&text) {
                Ok(found) if found == wanted => {}
                Ok(found) => wrong.push(format!("{text}\n  found  {found}\n  wanted {wanted}")),
                Err(error) => wrong.push(format!("{text}\n  {error}")),
            }
        }
    }
    let count = wrong.len();
    assert!(wrong.is_empty(), "{count} differ:\n{}", wrong.join("\n"));
}
