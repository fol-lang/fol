//! Loops over numbers that the optimizer runs two rounds at a time.

use super::compare_random;

/// What the loops do with `ys` and `xs`: the first index, what has to hold for
/// a round, and the round.
const LOOPS: &[(&str, &str, &str)] = &[
    ("0", "i < .len(ys)", "ys[i] = ys[i] * ys[i] / 1.0001;"),
    (
        "0",
        "i < .len(xs) and i < .len(ys)",
        "ys[i] = ys[i] + 0.25 * xs[i];",
    ),
    ("0", "i < size", "ys[i] = xs[i] - ys[i] * xs[i];"),
    (
        "0",
        "i <= size - 1",
        "ys[i] = ys[i] + 1.5; xs[i] = xs[i] * ys[i];",
    ),
    // Each round needs what the one before it stored.
    ("1", "i < .len(ys)", "ys[i] = ys[i - 1] * 0.5 + ys[i];"),
    ("1", "i < size", "ys[i] = ys[i - 1] / 3.0;"),
    // Each round needs what the next one overwrites.
    ("0", "i < size - 1", "ys[i] = ys[i + 1] * 2.0;"),
    ("0", "i < size - 2", "ys[i + 2] = ys[i] - 1.0;"),
    ("0", "i < .len(ys)", "ys[i] = ys[0] + ys[i] * 2.0;"),
    ("0", "i < .len(ys)", "sum = sum + ys[i]; ys[i] = sum * 0.5;"),
    ("0", "i < size - 1", "ys[i] = xs[i] + xs[i + 1];"),
    ("1", "i < size", "ys[i] = xs[i] - xs[i - 1] * 0.5;"),
    ("0", "i < size - 1", "ys[i + 1] = ys[i] * xs[i];"),
    ("0", "i < size", "xs[i] = xs[i] * 2.0; ys[i] = xs[i] + 1.0;"),
    ("0", "i < size", "ys[i] = xs[0] * ys[i];"),
];

fn program() -> String {
    let mut routines = String::new();
    let mut calls = String::new();
    for (at, (first, holds, round)) in LOOPS.iter().enumerate() {
        routines.push_str(&format!(
            "pro[] work{at}(ys[mut, bor]: vec[flt[64]], xs[mut, bor]: vec[flt[64]], size: int): flt[64] = {{
    var[mut] sum: flt[64] = 0.0;
    var[mut] i: int = {first};
    loop ({holds}) {{ {round} i = i + 1; }};
    return sum + .int_to_flt(i);
}};
"
        ));
        calls.push_str(&format!(
            "    {{
        var[mut] xs: vec[flt[64]] = row_of(size, 0.75);
        var[mut] ys: vec[flt[64]] = row_of(size, 1.25);
        .echo(work{at}([mut, bor]ys, [mut, bor]xs, size));
        show([bor]ys);
        show([bor]xs);
    }};
"
        ));
    }
    format!(
        "{routines}
fun[] row_of(size: int, step: flt[64]): vec[flt[64]] = {{
    var[mut] made: vec[flt[64]] = {{}};
    var[mut] i: int = 0;
    loop (i < size) {{ made.push(step * .int_to_flt(i + 1)); i = i + 1; }};
    return made;
}};
pro[] show(row[bor]: vec[flt[64]]): non = {{
    var[mut] i: int = 0;
    loop (i < .len(row)) {{ .echo(row[i]); i = i + 1; }};
    return;
}};
pro[] round_of(size: int): non = {{
{calls}    return;
}};
pro[] main(): int = {{
    var[mut] size: int = 0;
    loop (size < 10) {{ round_of(size); size = size + 1; }};
    round_of(33);
    return 0;
}};
"
    )
}

#[test]
fn loops_of_every_length_give_the_same_numbers() {
    compare_random("rounds", 1, &[0], |_| program());
}
