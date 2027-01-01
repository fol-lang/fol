//! Each kind of edit once, one after the other in the same program.

use super::Way::{Changed, Fails, Whole};
use super::{Package, Way};

const MAIN: &str = r#"use std: pkg = {"std"};

pro[] main(): int = {
    .echo(sum({ 1, 2, 3 }));
    .echo(greet("world"));
    .echo(small(4));
    .echo(half(9) || 0);
    .echo(owner(3));
    .echo(play(5));
    .echo(careful(7));
    .echo(pick({ 10, 20, 30 }, 1));
    return 0;
};
"#;

const TOOLS: &str = r#"
var seed: int = 11;
con SIGN: str = "!?";
con NAME: str = "ann";

fun[] small(x: int): int = { return x + 1; };

fun[] sum(values: vec[int]): int = {
    var[mut] total: int = 0;
    for (value in values) { total = total + value; };
    return total;
};

fun[] greet(name: str): str = {
    return "hello " + name;
};

fun[] deep(x: int): int = { return x * seed; };
fun[] spare(x: int): int = {
    var[mut] found: int = 0;
    while (found < x) { found = found + deep(2); };
    return found;
};

fun[] half(x: int): int / str = {
    if (x % 2 == 1) { report "odd"; };
    return x / 2;
};

fun[] pick(values: vec[int], place: int): int = {
    return values[place];
};

fun[] same(T: clone)(value: T): T = { return value; };
"#;

const THINGS: &str = r#"
typ Handle()(fin): rec = { id: int };
typ Point: rec = { x: int, name: str };
typ Shape: ent = { con Dot; con Line: int; con Named: Point; };

pro (Handle)finalize(): non = {
    .echo(self.id);
    return;
};

fun (Point)shown(): str = { return self.name + "!"; };

fun[] owner(id: int): int = {
    return id;
};

fun[] size(shape: Shape): int = {
    when (shape) {
        is (Shape::Dot) { return 0; }
        is (Shape::Line(length)) { return length; }
        is (Shape::Named(point)) { return point.x; }
    };
};

pro[] feed(out: chn[int], value: int): int = {
    var sent: err[int] = value | out[tx];
    return value;
};

pro[] play(x: int): int = {
    return x;
};

fun[] below(x: int): int = { return x; };
fun[no_panic] careful(x: int): int = { return below(x); };
"#;

pub(super) const SOURCES: [(&str, &str); 3] = [
    ("main.fol", MAIN),
    ("tools.fol", TOOLS),
    ("things.fol", THINGS),
];

/// What an edit is about, its source, what it replaces and by what, and how the
/// program is built after it.
type Step = (&'static str, &'static str, &'static str, &'static str, Way);

const STEPS: [Step; 60] = [
    ("a number", "main.fol", "small(4)", "small(5)", Changed),
    ("a body that is written into others", "tools.fol", "x + 1", "x + 2", Changed),
    ("another operator", "tools.fol", "total + value", "total * 2 + value", Changed),
    ("a branch", "tools.fol", "    return total;", "    if (total > 9) { return 9; };\n    return total;", Changed),
    ("a longer body", "tools.fol", "    return \"hello \" + name;",
        "    var[mut] text: str = \"hello \";\n    var[mut] turn: int = 0;\n    while (turn < 3) {\n        text = text + name + \",\";\n        turn = turn + 1;\n    };\n    return text;", Changed),
    ("a shorter body", "tools.fol", "    return values[place];", "    return place;", Changed),
    ("the body as it was", "tools.fol", "    return place;", "    return values[place];", Changed),
    ("a new text", "tools.fol", "\"odd\"", "\"this number is odd\"", Changed),
    ("the error is shown", "main.fol", "half(9) || 0", "half(9) || on (why) { .echo(why); return 3; }", Changed),
    ("the error is replaced", "main.fol", "|| on (why) { .echo(why); return 3; }", "|| 44", Changed),
    ("a routine that nobody called", "main.fol", "small(5)", "spare(50)", Changed),
    ("the same one once more", "tools.fol", "x % 2 == 1", "x % 2 == 1 and spare(x) > 0", Changed),
    ("one that it calls", "tools.fol", "x * seed", "x * seed + 1", Changed),
    ("a routine that nobody calls any more", "main.fol", "spare(50)", "small(50)", Changed),
    ("a constant that nobody used", "tools.fol", "    return text;", "    return text + SIGN;", Changed),
    ("a value of another type", "tools.fol", "SIGN;", "2;", Fails),
    ("the error is gone", "tools.fol", "text + 2;", "text + NAME;", Changed),
    ("a routine value", "things.fol", "return id;", "var add = fun (x: int): int = { return x + 100; }; return add(id);", Changed),
    ("one that keeps a value", "things.fol", "fun (x: int): int = { return x + 100; }", "fun (x: int)[id[cpy]]: int = { return x * id; }", Changed),
    ("a second one before it", "things.fol", "var add =", "var less = fun (x: int): int = { return x - 1; };\n    var add =", Changed),
    ("both are called", "things.fol", "return add(id);", "return add(less(id));", Changed),
    ("the first is gone", "things.fol", "var less = fun (x: int): int = { return x - 1; };\n    ", "", Fails),
    ("so is its call", "things.fol", "add(less(id))", "add(id)", Changed),
    ("a generic routine", "main.fol", "small(50)", "same(51)", Changed),
    ("for another type", "main.fol", "greet(\"world\")", "same(greet(\"you\"))", Changed),
    ("the generic routine itself", "tools.fol", "{ return value; };\n", "{ var kept: T = value; return kept; };\n", Whole),
    ("a list of records", "things.fol", "    return x;\n};\n\nfun[] below",
        "    var[mut] points: vec[Point] = { { x = x, name = \"a\" } };\n    points.push({ x = 2, name = \"b\" });\n    return points[1].x + .len(points);\n};\n\nfun[] below", Changed),
    ("a copy of it", "things.fol", "return points[1].x", "var more: vec[Point] = [cln]points;\n    return more[0].x", Changed),
    ("a method", "things.fol", "var more: vec", ".echo(points[0].shown());\n    var more: vec", Changed),
    ("the method itself", "things.fol", "self.name + \"!\"", "self.name + \"?\"", Changed),
    ("a map", "things.fol", "    var more: vec", "    var ages: map[str, vec[int]] = { { \"ann\", { 1, 2 } } };\n    .echo(.len(ages));\n    var more: vec", Changed),
    ("a value with a finalizer", "things.fol", "    var ages", "    var held: Handle = { id = 77 };\n    var ages", Changed),
    ("the finalizer itself", "things.fol", ".echo(self.id);", ".echo(self.id + 1);", Changed),
    ("an entry", "things.fol", "    var ages", "    .echo(size(Shape::Line(6)));\n    var ages", Changed),
    ("another entry", "things.fol", "Shape::Line(6)", "Shape::Named(points[1])", Changed),
    ("a task and a channel", "things.fol", "    var ages", "    var line: chn[int];\n    [>]feed(line, 8);\n    for (one in line[rx]) { .echo(one); };\n    var ages", Changed),
    ("the task itself, whose header names a channel", "things.fol", "var sent: err[int] = value | out[tx];", "var sent: err[int] = value * 2 | out[tx];", Whole),
    ("a value to wait for", "things.fol", "    var ages", "    var later = small(1) | async;\n    .echo(later | await);\n    var ages", Changed),
    ("a lock", "things.fol", "    var ages", "    var lock: mux[Point] = { x = 5, name = \"c\" };\n    lock.lock();\n    lock.x = lock.x + 1;\n    .echo(lock.x);\n    lock.unlock();\n    var ages", Changed),
    ("a fraction", "main.fol", "play(5)", "1.5 + 2.25", Changed),
    ("all of that again", "main.fol", "1.5 + 2.25", "play(6)", Changed),
    ("a fault", "main.fol", "20, 30 }, 1", "20, 30 }, 7", Changed),
    ("lines above the fault", "tools.fol", "    if (total > 9)", "    // one\n    // two\n\n    if (total > 9)", Changed),
    ("fewer lines above it", "tools.fol", "    // one\n    // two\n\n", "", Changed),
    ("lines above all", "tools.fol", "var seed", "// The tools.\n\nvar seed", Changed),
    ("lines between", "tools.fol", "fun[] pick", "// Picks one.\nfun[] pick", Changed),
    ("lines in front of the fault", "tools.fol", "    return values[place];", "\n    return values[place];", Changed),
    ("no fault", "main.fol", "20, 30 }, 7", "20, 30 }, 2", Changed),
    ("recursion", "tools.fol", "return x + 2;", "if (x < 1) { return 0; }; return small(x - 1) + 2;", Changed),
    ("recursion over two", "tools.fol", "x * seed + 1", "small(x) * seed", Changed),
    ("no end of it", "tools.fol", "if (x < 1) { return 0; }; return small(x - 1)", "return small(x + 1)", Changed),
    ("an end again", "tools.fol", "return small(x + 1)", "return x", Changed),
    ("a promise that no longer holds", "things.fol", "below(x: int): int = { return x; }", "below(x: int): int = { return x + 1; }", Fails),
    ("a promise that holds again", "things.fol", "below(x: int): int = { return x + 1; }", "below(x: int): int = { return 4; }", Changed),
    ("words that are no source", "main.fol", "    return 0;", "    return 0 +;", Fails),
    ("a source again", "main.fol", "0 +;", "0 + 1;", Changed),
    ("another signature", "tools.fol", "deep(x: int): int", "deep(x: int, more: int = 1): int", Whole),
    ("a new routine", "tools.fol", "fun[] pick", "fun[] added(): int = { return 1; };\nfun[] pick", Whole),
    ("a global", "tools.fol", "seed: int = 11", "seed: int = 12", Whole),
    ("a field", "things.fol", "x: int, name: str }", "x: int, name: str, y: int = 2 }", Whole),
];

#[test]
fn every_kind_of_edit_gives_the_right_program() {
    let mut package = Package::new("fol_kept_steps", &SOURCES);
    assert_eq!(package.compare("the first build"), Whole);
    for (what, source, from, to, way) in STEPS {
        package.replace(source, from, to);
        assert_eq!(package.compare(what), way, "{what}");
    }
}

#[test]
fn edits_at_once_and_other_sources() {
    let mut package = Package::new("fol_kept_sources", &SOURCES);
    assert_eq!(package.compare("the first build"), Whole);
    package.replace("tools.fol", "x + 1", "x + 9");
    package.replace("things.fol", "return id;", "return id + 1;");
    package.replace("main.fol", "small(4)", "small(6)");
    assert_eq!(package.compare("three sources at once"), Changed);

    let first = package.sources.clone();
    let more = "fun[] more(): int = { return 5; };\n";
    package
        .sources
        .insert("more.fol".to_string(), more.to_string());
    assert_eq!(package.compare("a new source"), Whole);
    package.replace("main.fol", "small(6)", "more()");
    assert_eq!(package.compare("the new source is used"), Changed);
    package.sources = first;
    assert_eq!(package.compare("the new source is gone"), Whole);

    let main = package.sources["main.fol"].clone();
    let order = main.replacen(
        "pro[] main",
        "fun[] early(): int = { return 1; };\npro[] main",
        1,
    );
    package.sources.insert("main.fol".to_string(), order);
    assert_eq!(package.compare("a declaration in front"), Whole);
}
