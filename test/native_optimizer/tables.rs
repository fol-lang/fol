//! Writes loops that choose one of many cases in each round. Each loop has code
//! of another length in front of the choice, so its jump lands elsewhere.

use super::random::Random;
use std::fmt::Write;

const LOOPS: usize = 24;
const CASES: usize = 12;

/// A case with a number of its own.
fn case(random: &mut Random, number: usize) -> String {
    let by = random.below(90) + 1;
    let change = random.pick(&[".wrapping_add", ".bit_xor", ".wrapping_sub"]);
    format!("            case({number}) {{ sum = {change}(sum, {by}); }}\n")
}

pub fn program(seed: u64) -> String {
    let mut random = Random::new(seed + 1);
    let mut text = String::new();
    for at in 0..LOOPS {
        let _ = write!(
            text,
            "fun[] pick_{at}(rounds: int, first: int): int = {{\n    \
             var[mut] sum: int = first;\n    \
             var[mut] i: int = 0;\n    loop (i < rounds) {{\n"
        );
        for _ in 0..random.below(5) {
            let by = [3, 90, 300, 70_000][random.below(4)];
            let _ = writeln!(text, "        sum = .wrapping_add(.bit_xor(sum, i), {by});");
        }
        text += "        when(.bit_and(.shr(sum, 3), 15)) {\n";
        for number in 0..CASES {
            text += &case(&mut random, number);
        }
        text +=
            "            * { sum = .wrapping_add(sum, 11); }\n        };\n        i = i + 1;\n    };\n";
        text += "    return sum;\n};\n";
    }
    text += "pro[] main(): int = {\n";
    for at in 0..LOOPS {
        let _ = writeln!(text, "    .echo(pick_{at}(500, {}));", random.below(CASES));
    }
    text + "    return 0;\n};\n"
}
