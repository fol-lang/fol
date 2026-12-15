//! The differential harness (plan section 5.9): every reflected routine is
//! evaluated in the kernel and run as the compiled binary on the same
//! generated inputs; the outcomes (returns, reports, breaks) and the values
//! returned or reported must be equal.

mod rsupport;

use std::path::{Path, PathBuf};
use std::process::Command;

use fol_proof::reflect::eval::{eval, Outcome, Value};
use fol_proof::reflect::{ReflectOptions, Reflector};

const MAX: i128 = i64::MAX as i128;
const MIN: i128 = i64::MIN as i128;
const EDGES: &[i128] = &[
    0,
    1,
    -1,
    2,
    -2,
    3,
    -3,
    7,
    -7,
    100,
    -100,
    MAX,
    MIN,
    MAX - 1,
    MIN + 1,
];
const SMALL_EDGES: &[i128] = &[0, 1, -1, 7, MAX, MIN];

/// Code points of one to four UTF-8 bytes, with the digits and hex letters.
const CODE_POINTS: &[i128] = &[
    0, 47, 48, 53, 57, 58, 64, 65, 70, 71, 96, 97, 102, 103, 127, 128, 233, 0x3b1, 0x660, 0x7ff,
    0x800, 0x65e5, 0xffff, 0x1_0000, 0x1_f600, 0x10_ffff,
];
const SOME_CODE_POINTS: &[i128] = &[0, 48, 65, 97, 127, 128, 233, 0x7ff, 0x800, 0xffff, 0x1_f600];

/// A fixed-seed xorshift generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Full-range, small, and edge values in turn.
    fn int(&mut self) -> i128 {
        match self.next() % 4 {
            0 => self.next() as i64 as i128,
            1 => (self.next() % 2001) as i128 - 1000,
            2 => EDGES[(self.next() % EDGES.len() as u64) as usize],
            _ => (self.next() as i64 >> (self.next() % 60)) as i128,
        }
    }

    fn range(&mut self, lo: i128, hi: i128) -> i128 {
        lo + (self.next() % ((hi - lo + 1) as u64)) as i128
    }
}

/// How the binary prints a routine's value.
#[derive(Clone, Copy, Debug)]
enum Shape {
    Int,
    Bool,
    Pair,
    Opt,
    List,
    Chr,
    Str,
}

/// The compiled fixture a case runs in: the dispatching `main` of `diff`, or
/// `report`, whose entry is the routine and whose report the process prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bin {
    Diff,
    Report,
}

struct Case {
    sel: i32,
    path: &'static str,
    bin: Bin,
    shape: Shape,
    inputs: Vec<Vec<i128>>,
}

fn pairs(rng: &mut Rng, random: usize) -> Vec<Vec<i128>> {
    let mut out = Vec::new();
    for &a in EDGES {
        for &b in EDGES {
            out.push(vec![a, b]);
        }
    }
    for _ in 0..random {
        out.push(vec![rng.int(), rng.int()]);
    }
    out
}

fn singles(rng: &mut Rng, random: usize) -> Vec<Vec<i128>> {
    let mut out: Vec<Vec<i128>> = EDGES.iter().map(|&a| vec![a]).collect();
    for _ in 0..random {
        out.push(vec![rng.int()]);
    }
    out
}

fn diff(sel: i32, path: &'static str, shape: Shape, inputs: Vec<Vec<i128>>) -> Case {
    Case {
        sel,
        path,
        bin: Bin::Diff,
        shape,
        inputs,
    }
}

fn cases() -> Vec<Case> {
    use Shape::*;
    let mut rng = Rng(0x5eed_f01d_c0de_0001);
    let mut cs = Vec::new();
    for (sel, path) in [
        (0, "diff::half_sum"),
        (1, "diff::quot"),
        (2, "diff::rem"),
        (3, "diff::mul"),
    ] {
        let inputs = pairs(&mut rng, 40);
        cs.push(diff(sel, path, Int, inputs));
    }
    cs.push(diff(4, "diff::negate", Int, singles(&mut rng, 40)));
    cs.push(diff(6, "diff::in_window", Bool, pairs(&mut rng, 40)));
    let mut sums: Vec<Vec<i128>> = (-3..=40).map(|n| vec![n]).collect();
    sums.extend([vec![MIN], vec![-1000], vec![150]]);
    cs.push(diff(7, "diff::sum_to", Int, sums));
    let mut triples = Vec::new();
    for _ in 0..160 {
        triples.push(vec![rng.int(), rng.int(), rng.int()]);
    }
    for &a in &[MIN, -1, 0, 1, MAX] {
        triples.push(vec![a, -5, 5]);
        triples.push(vec![a, 5, -5]);
    }
    cs.push(diff(8, "std::nums::clamp_int", Int, triples));
    cs.push(diff(9, "std::nums::sign_int", Int, singles(&mut rng, 40)));
    cs.push(diff(10, "std::nums::is_even", Bool, singles(&mut rng, 40)));
    cs.push(diff(11, "std::nums::is_odd", Bool, singles(&mut rng, 40)));
    cs.push(diff(12, "std::nums::gcd", Int, pairs(&mut rng, 40)));
    let mut pows = Vec::new();
    for &b in &[0, 1, -1, 2, -2, 3, 10, -10, MAX, MIN] {
        for e in [-2, -1, 0, 1, 2, 5, 31, 62, 63, 64, 70] {
            pows.push(vec![b, e]);
        }
    }
    for _ in 0..30 {
        pows.push(vec![rng.range(-12, 12), rng.range(-3, 66)]);
    }
    cs.push(diff(13, "std::nums::pow_int", Int, pows));
    cs.push(diff(14, "std::nums::lcm", Int, pairs(&mut rng, 40)));
    cs.push(diff(15, "diff::safe_div_or", Int, pairs(&mut rng, 40)));
    let mut points = Vec::new();
    for &a in &[0, 1, -1, 7, MAX, MIN] {
        for &b in &[0, 1, -1, 7, MAX, MIN] {
            points.push(vec![a, b, a]);
            points.push(vec![a, b, -2]);
        }
    }
    for _ in 0..40 {
        points.push(vec![rng.int(), rng.int(), rng.int()]);
        points.push(vec![rng.range(-9, 9), rng.range(-9, 9), rng.range(-9, 9)]);
    }
    for (sel, path, shape) in [
        (16, "diff::Pt::sum", Int),
        (17, "diff::Pt::le", Bool),
        (18, "diff::Pt::scaled", Pair),
        (19, "diff::dot", Int),
    ] {
        cs.push(diff(sel, path, shape, points.clone()));
    }
    cs.push(diff(20, "diff::pick", Opt, pairs(&mut rng, 40)));
    let mut wrapped = Vec::new();
    for &a in EDGES {
        for &d in SMALL_EDGES {
            wrapped.push(vec![a, d, 0]);
            wrapped.push(vec![a, d, 1]);
        }
    }
    cs.push(diff(21, "diff::or_else", Int, wrapped));
    let mut indexed = Vec::new();
    for &a in SMALL_EDGES {
        for &b in SMALL_EDGES {
            for i in [-1, 0, 1, 2, MAX, MIN] {
                indexed.push(vec![a, b, i]);
            }
        }
    }
    for _ in 0..40 {
        indexed.push(vec![rng.int(), rng.int(), rng.range(-2, 3)]);
    }
    cs.push(diff(22, "diff::item", Int, indexed));
    cs.push(diff(23, "diff::spread", List, pairs(&mut rng, 40)));
    let mut arrays = Vec::new();
    for a in [-1, 0, 1, 2, 3, MAX, MIN] {
        for &b in SMALL_EDGES {
            for &c in SMALL_EDGES {
                arrays.push(vec![a, b, c]);
            }
        }
    }
    cs.push(diff(24, "diff::arr_pick", Int, arrays));
    let mut scores = singles(&mut rng, 40);
    scores.extend([49, 50, 89, 90, 91].map(|s| vec![s]));
    cs.push(diff(25, "diff::grade", Chr, scores));
    let digits = CODE_POINTS.iter().map(|&c| vec![c]).collect();
    cs.push(diff(26, "std::chars::digit_value", Int, digits));
    let mut orders = Vec::new();
    for &a in SOME_CODE_POINTS {
        for &b in SOME_CODE_POINTS {
            orders.push(vec![a, b]);
        }
    }
    cs.push(diff(27, "diff::chr_order", Int, orders));
    cs.push(diff(28, "diff::greet", Str, singles(&mut rng, 40)));
    let mut texts = Vec::new();
    for &a in SOME_CODE_POINTS {
        for b in [65, 233, 0x1_f600] {
            for &c in SOME_CODE_POINTS {
                texts.push(vec![a, b, c]);
            }
        }
    }
    cs.push(diff(29, "diff::measure", Int, texts));
    let in_range = |rng: &mut Rng, edges: &[i128], lo: i128, hi: i128| {
        let mut out = Vec::new();
        for &a in edges {
            for &b in edges {
                out.push(vec![a, b]);
            }
        }
        for _ in 0..40 {
            out.push(vec![rng.range(lo, hi), rng.range(lo, hi)]);
        }
        out
    };
    let bytes = [
        0, 1, -1, 2, -2, 63, 64, -64, 100, -100, 126, 127, -127, -128,
    ];
    let small = in_range(&mut rng, &bytes, -128, 127);
    cs.push(diff(30, "diff::add8", Int, small.clone()));
    cs.push(diff(31, "diff::mix8", Int, small));
    let third = (u64::MAX / 3) as i128;
    let words = [
        0,
        1,
        2,
        3,
        7,
        100,
        third - 1,
        third,
        third + 1,
        MAX - 1,
        MAX,
    ];
    cs.push(diff(
        32,
        "diff::gap",
        Int,
        in_range(&mut rng, &words, 0, MAX),
    ));
    let halves = [0, 1, 2, 3, 7, 255, 256, 1000, 32767, 32768, 65534, 65535];
    cs.push(diff(
        33,
        "diff::spread16",
        Int,
        in_range(&mut rng, &halves, 0, 65535),
    ));
    let mut cubes = singles(&mut rng, 40);
    for k in [
        2_097_151,
        2_097_152,
        5_000_000_000_000,
        5_541_000_000_000,
        5_542_000_000_000,
    ] {
        cubes.extend([vec![k], vec![-k]]);
    }
    cs.push(diff(34, "diff::cube", Int, cubes));
    let mut lifted = Vec::new();
    for a in [0, 1, 7, 128, 254, 255] {
        for &b in &bytes {
            lifted.push(vec![a, b]);
        }
    }
    cs.push(diff(35, "diff::lift", Int, lifted));
    let mut squeezed = Vec::new();
    for a in [0, 1, 200, 255, 256, 1000, 65535] {
        for &b in &bytes {
            squeezed.push(vec![a, b]);
        }
    }
    cs.push(diff(36, "diff::squeeze", Int, squeezed));
    let mut tallies = Vec::new();
    for &a in EDGES {
        for &b in SMALL_EDGES {
            tallies.push(vec![a, b, b]);
        }
    }
    for _ in 0..40 {
        tallies.push(vec![rng.int(), rng.int(), rng.int()]);
    }
    cs.push(diff(37, "diff::Tally[int]::score", Int, tallies));
    cs.push(Case {
        sel: 0,
        path: "report::main",
        bin: Bin::Report,
        shape: Int,
        inputs: pairs(&mut rng, 40),
    });
    cs
}

/// The routine's arguments for the binary's inputs `a, b, c`.
fn values(sel: i32, bin: Bin, args: &[i128]) -> Vec<Value> {
    let int = Value::Int;
    let chr = |x: i128| char::from_u32(x as u32).expect("a code point");
    let pt = |x: i128, y: i128| Value::Record(vec![int(x), int(y)]);
    let text = |x: i128, y: i128| Value::Str(format!("{}{}", chr(x), chr(y)));
    if bin == Bin::Report {
        return args.iter().map(|&a| int(a)).collect();
    }
    match sel {
        16 | 17 | 19 => vec![pt(args[0], args[1]), pt(args[1], args[2])],
        18 => vec![pt(args[0], args[1]), int(args[2])],
        37 => vec![Value::Record(vec![
            int(args[2]),
            int(args[0]),
            int(args[1]),
        ])],
        21 => vec![
            Value::Opt((args[2] != 0).then(|| Box::new(int(args[0])))),
            int(args[1]),
        ],
        22 => vec![Value::List(vec![int(args[0]), int(args[1])]), int(args[2])],
        24 => vec![Value::List(args.iter().map(|&a| int(a)).collect())],
        26 => vec![Value::Chr(chr(args[0]))],
        27 => vec![Value::Chr(chr(args[0])), Value::Chr(chr(args[1]))],
        29 => vec![text(args[0], args[1]), text(args[2], args[1])],
        _ => args.iter().map(|&a| int(a)).collect(),
    }
}

/// A printed value read back at its shape.
fn parse(shape: Shape, s: &str) -> Result<Value, String> {
    let bad = || format!("unreadable {shape:?} output {s:?}");
    let int = |l: &str| l.trim().parse::<i128>().map(Value::Int).map_err(|_| bad());
    match shape {
        Shape::Int => int(s),
        Shape::Bool => match s {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(bad()),
        },
        Shape::Pair => s
            .lines()
            .map(int)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Record),
        Shape::Opt if s == "nil" => Ok(Value::Opt(None)),
        Shape::Opt => int(s).map(|v| Value::Opt(Some(Box::new(v)))),
        Shape::List => {
            let mut lines = s.lines();
            let n: usize = lines
                .next()
                .and_then(|l| l.trim().parse().ok())
                .ok_or_else(bad)?;
            let items = lines.map(int).collect::<Result<Vec<_>, _>>()?;
            if items.len() != n {
                return Err(bad());
            }
            Ok(Value::List(items))
        }
        Shape::Chr => {
            let mut cs = s.chars();
            match (cs.next(), cs.next()) {
                (Some(c), None) => Ok(Value::Chr(c)),
                _ => Err(bad()),
            }
        }
        Shape::Str => Ok(Value::Str(s.to_string())),
    }
}

/// What the binary did, read back as an outcome.
fn run(binary: &Path, bin: Bin, shape: Shape, sel: i32, args: &[i128]) -> Result<Outcome, String> {
    let mut cmd = Command::new(binary);
    match bin {
        Bin::Diff => {
            cmd.arg(sel.to_string());
            for k in 0..3 {
                cmd.arg(args.get(k).copied().unwrap_or(0).to_string());
            }
        }
        Bin::Report => {
            cmd.args(args.iter().map(i128::to_string));
        }
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    match (out.status.code(), bin) {
        (Some(101) | None, _) if stderr.contains("panicked") || stderr.contains("fault") => {
            Ok(Outcome::Brk)
        }
        (Some(1), Bin::Report) => stderr
            .trim()
            .parse::<i128>()
            .map(|v| Outcome::Rpt(Value::Int(v)))
            .map_err(|_| format!("unreadable report {stderr:?}")),
        (Some(0), Bin::Report) => Ok(Outcome::Ret(Value::Int(0))),
        (Some(0), Bin::Diff) => parse(shape, &stdout).map(Outcome::Ret),
        (code, _) => Err(format!("exit {code:?}, stderr {stderr}")),
    }
}

/// The compiled binary of a lowered fixture, built under `out`.
fn build(ws: fol_lower::LoweredWorkspace, out: &Path) -> PathBuf {
    let session = fol_backend::BackendSession::new(ws);
    let config = fol_backend::BackendConfig::default();
    let artifact =
        fol_backend::emit_backend_artifact(&session, &config, out).expect("the fixture builds");
    match artifact {
        fol_backend::BackendArtifact::CompiledBinary { binary_path, .. } => {
            PathBuf::from(binary_path)
        }
        other => panic!("expected a binary, got {other:?}"),
    }
}

type Expected = (Bin, Shape, i32, Vec<i128>, Outcome);

/// The kernel's outcome of every case of `bin`, from the fixture at `dir`.
fn expected(dir: &Path, bin: Bin, cases: &[Case], out: &mut Vec<Expected>) -> PathBuf {
    let ws = rsupport::lower_path(dir).expect("the fixture lowers");
    let opts = ReflectOptions::read(
        "(dec diff::sum_to 0 (big::nat_abs (- n i)))
         (dec std::nums::gcd 0 (big::nat_abs b))
         (dec std::nums::pow_int 0 (big::nat_abs left))",
    )
    .expect("measures read");
    let mut s = fol_proof::Session::new().expect("prelude");
    let mut r = Reflector::new(&ws, opts);
    for c in cases.iter().filter(|c| c.bin == bin) {
        let f = r
            .reflect(&mut s, c.path)
            .unwrap_or_else(|e| panic!("{}: {e}", c.path));
        for args in &c.inputs {
            let vals = values(c.sel, bin, args);
            let o = eval(&mut s.engine, &f, &vals[..f.params.len()])
                .unwrap_or_else(|e| panic!("{}{args:?}: kernel evaluation failed: {e}", c.path));
            out.push((bin, c.shape, c.sel, args.clone(), o));
        }
    }
    s.recheck_fresh()
        .expect("every reflected definition re-checks");
    dir.to_path_buf()
}

#[test]
fn reflection_agrees_with_the_compiled_binary() {
    let root = rsupport::repo_root().join("lang/compiler/fol-proof/tests/reflect_fixtures");
    let cases = cases();
    let mut want: Vec<Expected> = Vec::new();
    let diff_dir = expected(&root.join("diff"), Bin::Diff, &cases, &mut want);
    let report_dir = expected(&root.join("report"), Bin::Report, &cases, &mut want);

    let out = fol_testkit::TempFixture::new("reflect_diff");
    let diff_bin = build(
        rsupport::lower_path(&diff_dir).expect("lowers"),
        &out.path().join("diff"),
    );
    let report_bin = build(
        rsupport::lower_path(&report_dir).expect("lowers"),
        &out.path().join("report"),
    );
    let binary = |bin: Bin| match bin {
        Bin::Diff => diff_bin.clone(),
        Bin::Report => report_bin.clone(),
    };

    let control = run(&diff_bin, Bin::Diff, Shape::Int, 0, &[4, 6]).expect("the control runs");
    assert_eq!(control, Outcome::Ret(Value::Int(5)), "control: {control}");
    assert_ne!(
        control,
        Outcome::Brk,
        "the comparison distinguishes outcomes"
    );
    let reported = run(&report_bin, Bin::Report, Shape::Int, 0, &[7, 0]).expect("the report runs");
    assert_eq!(reported, Outcome::Rpt(Value::Int(7)), "control: {reported}");
    assert_ne!(
        reported,
        Outcome::Rpt(Value::Int(8)),
        "the comparison distinguishes reported values"
    );

    let chunks: Vec<&[Expected]> = want.chunks(want.len().div_ceil(8)).collect();
    let mismatches: Vec<String> = std::thread::scope(|sc| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                sc.spawn(|| {
                    let mut bad = Vec::new();
                    for (bin, shape, sel, args, w) in chunk.iter() {
                        match run(&binary(*bin), *bin, *shape, *sel, args) {
                            Ok(got) if *w == got => {}
                            Ok(got) => bad.push(format!(
                                "{bin:?} sel {sel} {args:?}: kernel {w}, binary {got}"
                            )),
                            Err(e) => bad.push(format!("{bin:?} sel {sel} {args:?}: {e}")),
                        }
                    }
                    bad
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    let (mut rets, mut rpts, mut brks) = (0, 0, 0);
    for (_, _, _, _, o) in &want {
        match o {
            Outcome::Ret(_) => rets += 1,
            Outcome::Rpt(_) => rpts += 1,
            Outcome::Brk => brks += 1,
        }
    }
    println!(
        "differential: {} routines, {} calls ({rets} returns, {rpts} reports, {brks} breaks), {} mismatches",
        cases.len(),
        want.len(),
        mismatches.len()
    );
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    assert!(rpts > 0 && brks > 0, "the inputs cover reports and breaks");
}

#[derive(Clone, Copy, Debug)]
enum M2Shape {
    Int,
    Bool,
    Chr,
    Str,
    List,
    Pair,
    OptPair,
    Quad,
    OptQuad,
}

struct M2Call {
    sel: i32,
    path: &'static str,
    shape: M2Shape,
    ints: [i128; 8],
    s1: String,
    s2: String,
    vals: Vec<Value>,
}

fn parse_m2(shape: M2Shape, raw_stdout: &str) -> Result<Value, String> {
    let s = raw_stdout
        .strip_suffix('\n')
        .unwrap_or(raw_stdout)
        .strip_suffix('\r')
        .unwrap_or_else(|| raw_stdout.strip_suffix('\n').unwrap_or(raw_stdout));
    let bad = || format!("unreadable {shape:?} output {raw_stdout:?}");
    let int = |l: &str| l.trim().parse::<i128>().map(Value::Int).map_err(|_| bad());
    match shape {
        M2Shape::Int => int(s),
        M2Shape::Bool => match s.trim() {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(bad()),
        },
        M2Shape::Chr => {
            let mut cs = s.chars();
            match (cs.next(), cs.next()) {
                (Some(c), None) => Ok(Value::Chr(c)),
                _ => Err(bad()),
            }
        }
        M2Shape::Str => Ok(Value::Str(s.to_string())),
        M2Shape::List => {
            let mut lines = s.lines();
            let n: usize = lines
                .next()
                .and_then(|l| l.trim().parse().ok())
                .ok_or_else(bad)?;
            let items = lines.map(int).collect::<Result<Vec<_>, _>>()?;
            if items.len() != n {
                return Err(bad());
            }
            Ok(Value::List(items))
        }
        M2Shape::Pair => {
            let items = s.lines().map(int).collect::<Result<Vec<_>, _>>()?;
            if items.len() != 2 {
                return Err(bad());
            }
            Ok(Value::Record(items))
        }
        M2Shape::OptPair => {
            if s.trim() == "nil" {
                Ok(Value::Opt(None))
            } else {
                let items = s.lines().map(int).collect::<Result<Vec<_>, _>>()?;
                if items.len() != 2 {
                    return Err(bad());
                }
                Ok(Value::Opt(Some(Box::new(Value::Record(items)))))
            }
        }
        M2Shape::Quad => {
            let items = s.lines().map(int).collect::<Result<Vec<_>, _>>()?;
            if items.len() != 4 {
                return Err(bad());
            }
            Ok(Value::Record(items))
        }
        M2Shape::OptQuad => {
            if s.trim() == "nil" {
                Ok(Value::Opt(None))
            } else {
                let items = s.lines().map(int).collect::<Result<Vec<_>, _>>()?;
                if items.len() != 4 {
                    return Err(bad());
                }
                Ok(Value::Opt(Some(Box::new(Value::Record(items)))))
            }
        }
    }
}

fn run_m2(binary: &Path, c: &M2Call) -> Result<Outcome, String> {
    let mut cmd = Command::new(binary);
    cmd.arg(c.sel.to_string());
    for v in c.ints {
        cmd.arg(v.to_string());
    }
    cmd.arg(&c.s1);
    cmd.arg(&c.s2);
    let out = cmd.output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    match out.status.code() {
        Some(101) | None if stderr.contains("panicked") || stderr.contains("fault") => {
            Ok(Outcome::Brk)
        }
        Some(0) => parse_m2(c.shape, &stdout).map(Outcome::Ret),
        code => Err(format!("exit {code:?}, stderr {stderr}")),
    }
}

fn m2_cases() -> Vec<M2Call> {
    let mut rng = Rng(0x5eed_f01d_0002_beef);
    let mut out = Vec::new();
    let mut push = |sel: i32,
                    path: &'static str,
                    shape: M2Shape,
                    ints: [i128; 8],
                    s1: &str,
                    s2: &str,
                    vals: Vec<Value>| {
        out.push(M2Call {
            sel,
            path,
            shape,
            ints,
            s1: s1.to_string(),
            s2: s2.to_string(),
            vals,
        });
    };

    let utf8_samples = ["", "hello", "café", "日本語", "🦀🚀", "aé日🦀z"];
    let needles = ["", "h", "lo", "é", "本", "🦀", "🚀", "z", "nope"];

    // 1. UTF-8 string intrinsics
    for &s in &utf8_samples {
        for idx in [-2, -1, 0, 1, 2, 3, 4, 5, 8, 20] {
            push(
                0,
                "diff_m2::s_byte",
                M2Shape::Int,
                [idx, 0, 0, 0, 0, 0, 0, 0],
                s,
                "",
                vec![Value::Str(s.to_string()), Value::Int(idx)],
            );
        }
        for start in [-1, 0, 1, 2, 3, 4, 5, 7, 15] {
            for count in [-1, 0, 1, 2, 3, 4, 8, 20] {
                push(
                    2,
                    "diff_m2::s_sub",
                    M2Shape::Str,
                    [start, count, 0, 0, 0, 0, 0, 0],
                    s,
                    "",
                    vec![
                        Value::Str(s.to_string()),
                        Value::Int(start),
                        Value::Int(count),
                    ],
                );
            }
        }
        for &n in &needles {
            push(
                3,
                "diff_m2::s_find",
                M2Shape::Int,
                [0; 8],
                s,
                n,
                vec![Value::Str(s.to_string()), Value::Str(n.to_string())],
            );
            for start in [-1, 0, 1, 2, 3, 4, 6, 12] {
                push(
                    4,
                    "diff_m2::s_find_from",
                    M2Shape::Int,
                    [start, 0, 0, 0, 0, 0, 0, 0],
                    s,
                    n,
                    vec![
                        Value::Str(s.to_string()),
                        Value::Str(n.to_string()),
                        Value::Int(start),
                    ],
                );
            }
        }
    }
    for b in [-1, 0, 32, 65, 97, 127, 128, 255, 256] {
        push(
            1,
            "diff_m2::s_from_byte",
            M2Shape::Str,
            [b, 0, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(b)],
        );
    }
    for &a in &utf8_samples {
        for &b in &utf8_samples {
            push(
                5,
                "diff_m2::s_concat_len",
                M2Shape::Int,
                [0; 8],
                a,
                b,
                vec![Value::Str(a.to_string()), Value::Str(b.to_string())],
            );
            push(
                6,
                "diff_m2::s_concat",
                M2Shape::Str,
                [0; 8],
                a,
                b,
                vec![Value::Str(a.to_string()), Value::Str(b.to_string())],
            );
        }
    }

    // 2. Generic T: ord routines
    for &a in SMALL_EDGES {
        for &b in SMALL_EDGES {
            push(
                10,
                "diff_m2::ord_min_int",
                M2Shape::Int,
                [a, b, 0, 0, 0, 0, 0, 0],
                "",
                "",
                vec![Value::Int(a), Value::Int(b)],
            );
        }
    }
    for a in [0, 1, 127, 128, 255] {
        for b in [0, 1, 127, 128, 255] {
            push(
                11,
                "diff_m2::ord_max_u8",
                M2Shape::Int,
                [a, b, 0, 0, 0, 0, 0, 0],
                "",
                "",
                vec![Value::Int(a), Value::Int(b)],
            );
        }
    }
    for &a in &utf8_samples {
        for &b in &utf8_samples {
            push(
                12,
                "diff_m2::ord_min_str",
                M2Shape::Str,
                [0; 8],
                a,
                b,
                vec![Value::Str(a.to_string()), Value::Str(b.to_string())],
            );
        }
    }
    let chrs = [32i128, 48, 65, 97, 233, 0x65e5, 0x1_f980];
    for &a in &chrs {
        for &b in &chrs {
            let ca = char::from_u32(a as u32).unwrap();
            let cb = char::from_u32(b as u32).unwrap();
            push(
                13,
                "diff_m2::ord_max_chr",
                M2Shape::Chr,
                [a, b, 0, 0, 0, 0, 0, 0],
                "",
                "",
                vec![Value::Chr(ca), Value::Chr(cb)],
            );
        }
    }
    let vec_triples = [
        [1, 2, 3],
        [3, 2, 1],
        [1, 1, 2],
        [-5, 0, 5],
        [0, -1, 0],
        [MIN, 0, MAX],
    ];
    for [a, b, c] in vec_triples {
        let xs = Value::List(vec![Value::Int(a), Value::Int(b), Value::Int(c)]);
        push(
            14,
            "diff_m2::ord_is_sorted_int",
            M2Shape::Bool,
            [a, b, c, 0, 0, 0, 0, 0],
            "",
            "",
            vec![xs.clone()],
        );
    }
    for [a, b, c] in [[1, 3, 5], [-10, 0, 10], [2, 2, 2]] {
        let xs = Value::List(vec![Value::Int(a), Value::Int(b), Value::Int(c)]);
        for target in [a - 1, a, b, c, c + 1] {
            push(
                15,
                "diff_m2::ord_bsearch_int",
                M2Shape::Int,
                [a, b, c, target, 0, 0, 0, 0],
                "",
                "",
                vec![xs.clone(), Value::Int(target)],
            );
        }
    }

    // 3. Pure CallIndirect HOFs
    for &a in &[MIN, -5, 0, 1, 41, MAX - 1, MAX] {
        push(
            20,
            "diff_m2::hof_twice_inc",
            M2Shape::Int,
            [a, 0, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(a)],
        );
    }
    let hof_vecs = [
        [-2, 0, 3],
        [1, 2, 3],
        [-5, -1, 0],
        [0, MAX - 1, 5],
        [10, MAX, 1],
    ];
    for [a, b, c] in hof_vecs {
        let xs = Value::List(vec![Value::Int(a), Value::Int(b), Value::Int(c)]);
        push(
            21,
            "diff_m2::hof_map_inc",
            M2Shape::List,
            [a, b, c, 0, 0, 0, 0, 0],
            "",
            "",
            vec![xs.clone()],
        );
        push(
            22,
            "diff_m2::hof_filter_pos",
            M2Shape::List,
            [a, b, c, 0, 0, 0, 0, 0],
            "",
            "",
            vec![xs.clone()],
        );
        push(
            23,
            "diff_m2::hof_count_pos",
            M2Shape::Int,
            [a, b, c, 0, 0, 0, 0, 0],
            "",
            "",
            vec![xs.clone()],
        );
        for init in [0, -10, 100, MAX] {
            push(
                24,
                "diff_m2::hof_fold_sum",
                M2Shape::Int,
                [a, b, c, init, 0, 0, 0, 0],
                "",
                "",
                vec![xs.clone(), Value::Int(init)],
            );
        }
    }

    // 4. std::math::bits
    for a in [-4, -1, 0, 1, 2, 3, 4, 7, 8, 16, 17, 1024, 1 << 30, MAX] {
        push(
            30,
            "std::math::is_pow2",
            M2Shape::Bool,
            [a, 0, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(a)],
        );
    }
    for a in [-8, 0, 1, 7, 8, 9, 15, 16, 100, MAX - 7, MAX] {
        for b in [-4, 0, 1, 4, 8, 16] {
            push(
                31,
                "std::math::align_down",
                M2Shape::Int,
                [a, b, 0, 0, 0, 0, 0, 0],
                "",
                "",
                vec![Value::Int(a), Value::Int(b)],
            );
            push(
                32,
                "std::math::align_up",
                M2Shape::Int,
                [a, b, 0, 0, 0, 0, 0, 0],
                "",
                "",
                vec![Value::Int(a), Value::Int(b)],
            );
            push(
                33,
                "std::math::div_ceil",
                M2Shape::Int,
                [a, b, 0, 0, 0, 0, 0, 0],
                "",
                "",
                vec![Value::Int(a), Value::Int(b)],
            );
        }
    }
    for a in [1, 2, 3, 4, 7, 8, 9, 15, 16, 100, 1024, 65535, 65536] {
        push(
            34,
            "std::math::ilog2",
            M2Shape::Int,
            [a, 0, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(a)],
        );
        push(
            35,
            "std::math::next_pow2",
            M2Shape::Int,
            [a, 0, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(a)],
        );
    }
    for a in [0, 1, 2, 3, 4, 8, 9, 15, 16, 99, 100, 101, 10000, 1_000_000] {
        push(
            36,
            "std::math::isqrt",
            M2Shape::Int,
            [a, 0, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(a)],
        );
    }

    // 5. std::math::rat
    let rats = [(0, 1), (1, 2), (-3, 4), (5, 6), (2, 4), (MAX / 2, 3)];
    for &(n1, d1) in &rats {
        for &(n2, d2) in &rats {
            let ra = Value::Record(vec![Value::Int(n1), Value::Int(d1)]);
            let rb = Value::Record(vec![Value::Int(n2), Value::Int(d2)]);
            for (sel, path, shape) in [
                (40, "diff_m2::m_rat_add", M2Shape::Pair),
                (41, "diff_m2::m_rat_sub", M2Shape::Pair),
                (42, "diff_m2::m_rat_mul", M2Shape::Pair),
                (43, "diff_m2::m_rat_eq", M2Shape::Bool),
                (44, "diff_m2::m_rat_le", M2Shape::Bool),
            ] {
                push(
                    sel,
                    path,
                    shape,
                    [n1, d1, n2, d2, 0, 0, 0, 0],
                    "",
                    "",
                    vec![ra.clone(), rb.clone()],
                );
            }
        }
    }

    // 6. std::math::geom
    for &(lo, hi) in &[(-10, 10), (0, 0), (5, 20)] {
        let r = Value::Record(vec![Value::Int(lo), Value::Int(hi)]);
        for x in [-100, lo - 1, lo, (lo + hi) / 2, hi, hi + 1, 100] {
            push(
                50,
                "diff_m2::m_range_clamp",
                M2Shape::Int,
                [lo, hi, x, 0, 0, 0, 0, 0],
                "",
                "",
                vec![r.clone(), Value::Int(x)],
            );
        }
        for &(lo2, hi2) in &[(-5, 5), (10, 30), (25, 40)] {
            let r2 = Value::Record(vec![Value::Int(lo2), Value::Int(hi2)]);
            push(
                51,
                "diff_m2::m_range_intersect",
                M2Shape::OptPair,
                [lo, hi, lo2, hi2, 0, 0, 0, 0],
                "",
                "",
                vec![r.clone(), r2],
            );
        }
    }
    let rects = [
        (0, 0, 10, 20),
        (5, 5, 10, 10),
        (100, 100, 5, 5),
        (-10, -10, 25, 30),
        (0, 0, 4_000_000_000, 4_000_000_000),
    ];
    for &(x, y, w, h) in &rects {
        let r = Value::Record(vec![
            Value::Int(x),
            Value::Int(y),
            Value::Int(w),
            Value::Int(h),
        ]);
        push(
            52,
            "diff_m2::m_rect_area",
            M2Shape::Int,
            [x, y, w, h, 0, 0, 0, 0],
            "",
            "",
            vec![r.clone()],
        );
        if w < 1000 {
            for (dx, dy) in [(0, 0), (2, 3), (20, 20)] {
                push(
                    53,
                    "diff_m2::m_rect_inset",
                    M2Shape::Quad,
                    [x, y, w, h, dx, dy, 0, 0],
                    "",
                    "",
                    vec![r.clone(), Value::Int(dx), Value::Int(dy)],
                );
            }
            for &(x2, y2, w2, h2) in &rects[..4] {
                let r2 = Value::Record(vec![
                    Value::Int(x2),
                    Value::Int(y2),
                    Value::Int(w2),
                    Value::Int(h2),
                ]);
                push(
                    54,
                    "diff_m2::m_rect_intersect",
                    M2Shape::OptQuad,
                    [x, y, w, h, x2, y2, w2, h2],
                    "",
                    "",
                    vec![r.clone(), r2],
                );
            }
        }
    }

    // Randomized extra std::math::bits + rat checks
    for _ in 0..20 {
        let a = rng.range(0, 5000);
        let b = rng.range(1, 64);
        push(
            31,
            "std::math::align_down",
            M2Shape::Int,
            [a, b, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(a), Value::Int(b)],
        );
        push(
            32,
            "std::math::align_up",
            M2Shape::Int,
            [a, b, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(a), Value::Int(b)],
        );
        push(
            33,
            "std::math::div_ceil",
            M2Shape::Int,
            [a, b, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(a), Value::Int(b)],
        );
        push(
            36,
            "std::math::isqrt",
            M2Shape::Int,
            [a, 0, 0, 0, 0, 0, 0, 0],
            "",
            "",
            vec![Value::Int(a)],
        );
    }

    out
}

#[test]
fn reflection_m2_and_std_math_agree_with_compiled_binary() {
    let dir = rsupport::repo_root().join("lang/compiler/fol-proof/tests/reflect_fixtures/diff_m2");
    let (input, lowered) = rsupport::front_path(&dir).expect("diff_m2 front_path");
    let ws = lowered.expect("diff_m2 lowers");
    let opts = fol_proof::front::run::measures(&input, &ws);
    let mut s = fol_proof::Session::new().expect("prelude");
    let mut r = Reflector::new(&ws, opts);

    let calls = m2_cases();
    let mut want: Vec<(usize, Outcome)> = Vec::with_capacity(calls.len());
    for (idx, c) in calls.iter().enumerate() {
        let f = r
            .reflect(&mut s, c.path)
            .unwrap_or_else(|e| panic!("{}: {e}", c.path));
        let o = eval(&mut s.engine, &f, &c.vals)
            .unwrap_or_else(|e| panic!("{}({:?}): kernel evaluation failed: {e}", c.path, c.vals));
        want.push((idx, o));
    }
    s.recheck_fresh()
        .expect("every reflected M2 / std::math definition re-checks");

    let out = fol_testkit::TempFixture::new("reflect_diff_m2");
    let bin = build(
        rsupport::lower_path(&dir).expect("diff_m2 lowers"),
        &out.path().join("diff_m2"),
    );

    let chunks: Vec<&[(usize, Outcome)]> = want.chunks(want.len().div_ceil(8)).collect();
    let mismatches: Vec<String> = std::thread::scope(|sc| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                sc.spawn(|| {
                    let mut bad = Vec::new();
                    for (idx, w) in chunk.iter() {
                        let c = &calls[*idx];
                        match run_m2(&bin, c) {
                            Ok(got) if *w == got => {}
                            Ok(got) => bad
                                .push(format!("{} {:?}: kernel {w}, binary {got}", c.path, c.vals)),
                            Err(e) => bad.push(format!("{} {:?}: {e}", c.path, c.vals)),
                        }
                    }
                    bad
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });

    let (mut rets, mut brks) = (0, 0);
    for (_, o) in &want {
        match o {
            Outcome::Ret(_) => rets += 1,
            Outcome::Brk => brks += 1,
            Outcome::Rpt(_) => {}
        }
    }
    println!(
        "differential M2 + std::math: {} calls ({rets} returns, {brks} breaks), {} mismatches",
        want.len(),
        mismatches.len()
    );
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    assert!(
        brks > 0,
        "expected M2 differential inputs to exercise breaks"
    );
}
