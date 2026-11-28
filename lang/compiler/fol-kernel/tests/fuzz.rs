//! Deterministic fuzzing: mutated export text must never make the reader or
//! the checker panic. Each case derives its own xorshift seed from its index,
//! so the verdicts do not depend on how cases are spread across threads.

mod common;

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

use common::read_corpus;
use fol_kernel::{check_export, Limits};

const SEED: u64 = 0x5EED_F01C_0DE5_1A7E;
const CASES: usize = 6000;

struct Rng(u64);

impl Rng {
    fn for_case(i: usize) -> Rng {
        let mut r = Rng(SEED ^ (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        r.next();
        r
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

const TAGS: &[&str] = &[
    "#NS", "#NI", "#US", "#UM", "#UIM", "#UP", "#EV", "#ES", "#EC", "#EA", "#EL", "#EP", "#EZ",
    "#EJ", "#ELN", "#ELS", "#AX", "#DEF", "#THM", "#OPAQ", "#QUOT", "#IND", "#BD", "#BI", "O", "A",
    "R",
];

fn mutate_tokens(rng: &mut Rng, line: &str, f: impl FnOnce(&mut Rng, &mut Vec<String>)) -> String {
    let mut toks: Vec<String> = line.split(' ').map(str::to_string).collect();
    f(rng, &mut toks);
    toks.join(" ")
}

/// Which token positions of a line refer to names, levels, and expressions.
fn reference_slots(toks: &[&str]) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let (offset, tag) = match toks.first() {
        Some(t) if t.starts_with('#') => (0, *t),
        _ => (1, toks.get(1).copied().unwrap_or("")),
    };
    let at = |v: &[usize]| {
        v.iter()
            .map(|p| p + offset)
            .filter(|&p| p < toks.len())
            .collect::<Vec<_>>()
    };
    let rest = |from: usize| {
        (from + offset..toks.len())
            .map(|p| p - offset)
            .collect::<Vec<_>>()
    };
    match tag {
        "#US" => (vec![], at(&[1]), vec![]),
        "#UM" | "#UIM" => (vec![], at(&[1, 2]), vec![]),
        "#UP" => (at(&[1]), vec![], vec![]),
        "#ES" => (vec![], at(&[1]), vec![]),
        "#EC" => (at(&[1]), at(&rest(2)), vec![]),
        "#EA" => (vec![], vec![], at(&[1, 2])),
        "#EL" | "#EP" => (at(&[2]), vec![], at(&[3, 4])),
        "#EZ" => (at(&[1]), vec![], at(&[2, 3, 4])),
        "#EJ" => (at(&[1]), vec![], at(&[3])),
        "#AX" => (at(&[1]), vec![], at(&[2])),
        "#DEF" | "#THM" | "#OPAQ" => (at(&[1]), vec![], at(&[2, 3])),
        _ => (vec![], vec![], vec![]),
    }
}

/// Counts of names, levels, and expressions defined before line `i`.
fn defined_before(lines: &[String], i: usize) -> (usize, usize, usize) {
    let (mut n, mut l, mut e) = (1, 1, 0);
    for line in &lines[..i] {
        match line.split(' ').nth(1).unwrap_or("") {
            t if t.starts_with("#N") => n += 1,
            t if t.starts_with("#U") => l += 1,
            t if t.starts_with("#E") => e += 1,
            _ => {}
        }
    }
    (n, l, e)
}

/// A mutation that keeps the text well-formed, so the checker sees it.
fn mutate_semantic(rng: &mut Rng, lines: &mut Vec<String>) {
    let decls: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].starts_with('#'))
        .collect();
    if decls.is_empty() {
        return;
    }
    match rng.below(4) {
        0 => {
            let a = decls[rng.below(decls.len())];
            let b = decls[rng.below(decls.len())];
            lines.swap(a, b);
        }
        1 => {
            lines.remove(decls[rng.below(decls.len())]);
        }
        _ => {
            let i = rng.below(lines.len());
            let (n, l, e) = defined_before(lines, i);
            let mut toks: Vec<String> = lines[i].split(' ').map(str::to_string).collect();
            let refs: Vec<&str> = toks.iter().map(String::as_str).collect();
            let (names, levels, exprs) = reference_slots(&refs);
            let mut choices: Vec<(usize, usize)> = Vec::new();
            choices.extend(names.iter().map(|&p| (p, n)));
            choices.extend(levels.iter().map(|&p| (p, l)));
            choices.extend(exprs.iter().map(|&p| (p, e)));
            if choices.is_empty() {
                return;
            }
            let (pos, bound) = choices[rng.below(choices.len())];
            if bound > 0 {
                toks[pos] = rng.below(bound).to_string();
                lines[i] = toks.join(" ");
            }
        }
    }
}

fn mutate(rng: &mut Rng, lines: &mut Vec<String>) {
    if lines.is_empty() {
        lines.push(String::new());
    }
    if rng.below(3) != 0 {
        mutate_semantic(rng, lines);
        return;
    }
    let i = rng.below(lines.len());
    match rng.below(10) {
        0 => {
            lines.remove(i);
        }
        1 => {
            let copy = lines[i].clone();
            let j = rng.below(lines.len() + 1);
            lines.insert(j, copy);
        }
        2 => {
            let j = rng.below(lines.len());
            lines.swap(i, j);
        }
        3 => {
            let n = rng.below(300).to_string();
            lines[i] = mutate_tokens(rng, &lines[i], |rng, t| {
                let k = rng.below(t.len());
                t[k] = n;
            });
        }
        4 => {
            let tag = TAGS[rng.below(TAGS.len())].to_string();
            lines[i] = mutate_tokens(rng, &lines[i], |rng, t| {
                let k = rng.below(t.len());
                t[k] = tag;
            });
        }
        5 => {
            let keep = rng.below(lines.len() + 1);
            lines.truncate(keep);
        }
        6 => {
            let garbage: String = (0..1 + rng.below(6))
                .map(|_| (b' ' + rng.below(95) as u8) as char)
                .collect();
            let line = &mut lines[i];
            let at = rng.below(line.len() + 1);
            if line.is_char_boundary(at) {
                line.insert_str(at, &garbage);
            }
        }
        7 => {
            let delta = if rng.below(2) == 0 { 1i64 } else { -1 };
            lines[i] = mutate_tokens(rng, &lines[i], |rng, t| {
                let k = rng.below(t.len());
                if let Ok(v) = t[k].parse::<i64>() {
                    t[k] = (v + delta).max(0).to_string();
                }
            });
        }
        8 => {
            lines[i] = mutate_tokens(rng, &lines[i], |rng, t| {
                let a = rng.below(t.len());
                let b = rng.below(t.len());
                t.swap(a, b);
            });
        }
        _ => {
            lines[i] = mutate_tokens(rng, &lines[i], |rng, t| {
                if t.len() > 1 {
                    let k = rng.below(t.len());
                    t.remove(k);
                }
            });
        }
    }
}

#[derive(Default)]
struct Stats {
    accepted: usize,
    rules: BTreeMap<&'static str, usize>,
    panics: Vec<usize>,
}

fn run_case(base: &[String], i: usize, stats: &mut Stats) {
    let mut rng = Rng::for_case(i);
    let mut lines = base.to_vec();
    for _ in 0..1 + rng.below(3) {
        mutate(&mut rng, &mut lines);
    }
    let text = lines.join("\n");
    let limits = Limits {
        fuel: 200_000,
        ..Limits::default()
    };
    match catch_unwind(AssertUnwindSafe(|| check_export(&text, limits).1)) {
        Ok(Ok(_)) => stats.accepted += 1,
        Ok(Err(rejection)) => *stats.rules.entry(rejection.error.rule()).or_default() += 1,
        Err(_) => stats.panics.push(i),
    }
}

/// Replaces one run of digits in `line` with a nearby or random number.
fn mutate_number(rng: &mut Rng, line: &str) -> String {
    let runs: Vec<(usize, usize)> = {
        let b = line.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i].is_ascii_digit() {
                let s = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                out.push((s, i));
            } else {
                i += 1;
            }
        }
        out
    };
    if runs.is_empty() {
        return line.to_string();
    }
    let (s, e) = runs[rng.below(runs.len())];
    let old: u64 = line[s..e].parse().unwrap_or(0);
    let new = match rng.below(3) {
        0 => old.saturating_add(1),
        1 => old.saturating_sub(1),
        _ => rng.below(4000) as u64,
    };
    format!("{}{new}{}", &line[..s], &line[e..])
}

const LEAN_CASES: usize = 300;
const LEAN_PREFIX: usize = 2500;

/// The longest prefix of at most `max` lines in which every type and
/// constructor a 2.0.0 `#IND` line lists has its own line.
fn closed_prefix(lines: &[String], max: usize) -> usize {
    let mut want = std::collections::BTreeSet::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut best = 0;
    for (i, line) in lines.iter().take(max).enumerate() {
        let t: Vec<&str> = line.split_ascii_whitespace().collect();
        match t.first() {
            Some(&"#IND") if t.len() > 8 => {
                seen.insert(t[1].to_string());
                let nall: usize = t[8].parse().unwrap_or(0);
                want.extend(t.iter().skip(9).take(nall).map(|s| s.to_string()));
                let nctors: usize = t.get(9 + nall).and_then(|s| s.parse().ok()).unwrap_or(0);
                want.extend(t.iter().skip(10 + nall).take(nctors).map(|s| s.to_string()));
            }
            Some(&"#CTOR") if t.len() > 1 => {
                seen.insert(t[1].to_string());
            }
            _ => {}
        }
        if want.is_subset(&seen) {
            best = i + 1;
        }
    }
    best
}

/// Prefixes of the real `lean4export` fixtures, mutated, never make the
/// NDJSON or 2.0.0 line reader, or the checker, panic.
#[test]
fn mutated_lean_exports_never_panic() {
    for file in ["lean/fixture.ndjson", "lean/fixture.export"] {
        let all: Vec<String> = read_corpus(file).lines().map(str::to_string).collect();
        let cut = closed_prefix(&all, LEAN_PREFIX);
        let base = all[..cut].to_vec();
        let (_, unmutated) = check_export(&base.join("\n"), Limits::default());
        assert!(
            unmutated.is_ok(),
            "{file}: the {cut}-line prefix is rejected"
        );
        let handle = std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(move || {
                let mut stats = Stats::default();
                for i in 0..LEAN_CASES {
                    let mut rng = Rng::for_case(CASES + i);
                    let mut lines = base.clone();
                    for _ in 0..1 + rng.below(3) {
                        if rng.below(2) == 0 {
                            let k = rng.below(lines.len().max(1));
                            if let Some(line) = lines.get_mut(k) {
                                *line = mutate_number(&mut rng, line);
                            }
                        } else {
                            mutate(&mut rng, &mut lines);
                        }
                    }
                    let text = lines.join("\n");
                    let limits = Limits {
                        fuel: 200_000,
                        ..Limits::default()
                    };
                    match catch_unwind(AssertUnwindSafe(|| check_export(&text, limits).1)) {
                        Ok(Ok(_)) => stats.accepted += 1,
                        Ok(Err(r)) => *stats.rules.entry(r.error.rule()).or_default() += 1,
                        Err(_) => stats.panics.push(i),
                    }
                }
                stats
            })
            .expect("spawn fuzz worker");
        let stats = handle.join().expect("fuzz worker survived");
        eprintln!(
            "fuzz {file}: {LEAN_CASES} cases, {} accepted, rejections by rule: {:?}",
            stats.accepted, stats.rules
        );
        assert!(
            stats.panics.is_empty(),
            "{file}: cases that panicked: {:?}",
            stats.panics
        );
        assert!(
            stats.rules.len() >= 3,
            "{file}: mutations reach few rules: {:?}",
            stats.rules
        );
    }
}

#[test]
fn mutated_exports_never_panic() {
    let base: Vec<String> = read_corpus("core.export")
        .lines()
        .map(str::to_string)
        .collect();
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, 8);
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            let base = base.clone();
            std::thread::Builder::new()
                .stack_size(256 << 20)
                .spawn(move || {
                    let mut stats = Stats::default();
                    for i in (t..CASES).step_by(threads) {
                        run_case(&base, i, &mut stats);
                    }
                    stats
                })
                .expect("spawn fuzz worker")
        })
        .collect();
    let mut total = Stats::default();
    for h in handles {
        let s = h.join().expect("fuzz worker survived");
        total.accepted += s.accepted;
        total.panics.extend(s.panics);
        for (rule, n) in s.rules {
            *total.rules.entry(rule).or_default() += n;
        }
    }
    total.panics.sort_unstable();
    eprintln!(
        "fuzz: {CASES} cases, {} accepted, rejections by rule: {:?}",
        total.accepted, total.rules
    );
    assert!(
        total.panics.is_empty(),
        "cases that panicked: {:?}",
        total.panics
    );
    assert_eq!(total.accepted + total.rules.values().sum::<usize>(), CASES);
    assert!(
        total.rules.len() >= 8,
        "mutations reach few rules: {:?}",
        total.rules
    );
}
