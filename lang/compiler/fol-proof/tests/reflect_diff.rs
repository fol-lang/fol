//! The differential harness (plan section 5.9): every reflected routine is
//! evaluated in the kernel and run as the compiled binary on the same
//! generated inputs; the outcomes (returns, reports, breaks) must agree.

mod rsupport;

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

struct Case {
    sel: i32,
    path: &'static str,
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

fn cases() -> Vec<Case> {
    let mut rng = Rng(0x5eed_f01d_c0de_0001);
    let mut cs = Vec::new();
    let two = |sel, path, rng: &mut Rng| Case {
        sel,
        path,
        inputs: pairs(rng, 40),
    };
    cs.push(two(0, "diff::half_sum", &mut rng));
    cs.push(two(1, "diff::quot", &mut rng));
    cs.push(two(2, "diff::rem", &mut rng));
    cs.push(two(3, "diff::mul", &mut rng));
    cs.push(Case {
        sel: 4,
        path: "diff::negate",
        inputs: singles(&mut rng, 40),
    });
    cs.push(two(5, "diff::safe_div", &mut rng));
    cs.push(two(6, "diff::in_window", &mut rng));
    let mut sums: Vec<Vec<i128>> = (-3..=40).map(|n| vec![n]).collect();
    sums.extend([vec![MIN], vec![-1000], vec![150]]);
    cs.push(Case {
        sel: 7,
        path: "diff::sum_to",
        inputs: sums,
    });
    let mut triples = Vec::new();
    for _ in 0..160 {
        triples.push(vec![rng.int(), rng.int(), rng.int()]);
    }
    for &a in &[MIN, -1, 0, 1, MAX] {
        triples.push(vec![a, -5, 5]);
        triples.push(vec![a, 5, -5]);
    }
    cs.push(Case {
        sel: 8,
        path: "std::nums::clamp_int",
        inputs: triples,
    });
    cs.push(Case {
        sel: 9,
        path: "std::nums::sign_int",
        inputs: singles(&mut rng, 40),
    });
    cs.push(Case {
        sel: 10,
        path: "std::nums::is_even",
        inputs: singles(&mut rng, 40),
    });
    cs.push(Case {
        sel: 11,
        path: "std::nums::is_odd",
        inputs: singles(&mut rng, 40),
    });
    cs.push(two(12, "std::nums::gcd", &mut rng));
    let mut pows = Vec::new();
    for &b in &[0, 1, -1, 2, -2, 3, 10, -10, MAX, MIN] {
        for e in [-2, -1, 0, 1, 2, 5, 31, 62, 63, 64, 70] {
            pows.push(vec![b, e]);
        }
    }
    for _ in 0..30 {
        pows.push(vec![rng.range(-12, 12), rng.range(-3, 66)]);
    }
    cs.push(Case {
        sel: 13,
        path: "std::nums::pow_int",
        inputs: pows,
    });
    cs.push(two(14, "std::nums::lcm", &mut rng));
    cs.push(two(15, "diff::safe_div_or", &mut rng));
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
    for (sel, path) in [
        (16, "diff::Pt::sum"),
        (17, "diff::Pt::le"),
        (18, "diff::Pt::scaled"),
        (19, "diff::dot"),
    ] {
        cs.push(Case {
            sel,
            path,
            inputs: points.clone(),
        });
    }
    cs
}

/// The routine's arguments for the binary's inputs `a, b, c`: the record
/// cases take the points `p = {a, b}` and `q = {b, c}`.
fn values(sel: i32, args: &[i128]) -> Vec<Value> {
    let pt = |x: i128, y: i128| Value::Record(vec![Value::Int(x), Value::Int(y)]);
    match sel {
        16 | 17 | 19 => vec![pt(args[0], args[1]), pt(args[1], args[2])],
        18 => vec![pt(args[0], args[1]), Value::Int(args[2])],
        _ => args.iter().map(|&a| Value::Int(a)).collect(),
    }
}

/// What the binary did, read back as an outcome.
fn run(binary: &std::path::Path, sel: i32, args: &[i128]) -> Result<Outcome, String> {
    let mut cmd = Command::new(binary);
    cmd.arg(sel.to_string());
    for k in 0..3 {
        cmd.arg(args.get(k).copied().unwrap_or(0).to_string());
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr);
    match out.status.code() {
        Some(0) if stdout == "rpt" => Ok(Outcome::Rpt(Value::Unit)),
        Some(0) if stdout == "true" || stdout == "false" => {
            Ok(Outcome::Ret(Value::Bool(stdout == "true")))
        }
        Some(0) if stdout.contains('\n') => stdout
            .lines()
            .map(|l| l.trim().parse::<i128>().map(Value::Int))
            .collect::<Result<Vec<_>, _>>()
            .map(|fields| Outcome::Ret(Value::Record(fields)))
            .map_err(|_| format!("unreadable output {stdout:?}")),
        Some(0) => stdout
            .parse::<i128>()
            .map(|v| Outcome::Ret(Value::Int(v)))
            .map_err(|_| format!("unreadable output {stdout:?}")),
        Some(101) if stderr.contains("panicked") || stderr.contains("fault") => Ok(Outcome::Brk),
        code => Err(format!("exit {code:?}, stderr {stderr}")),
    }
}

fn same(kernel: &Outcome, binary: &Outcome) -> bool {
    match (kernel, binary) {
        (Outcome::Rpt(_), Outcome::Rpt(_)) => true,
        (a, b) => a == b,
    }
}

#[test]
fn reflection_agrees_with_the_compiled_binary() {
    let dir = rsupport::repo_root().join("lang/compiler/fol-proof/tests/reflect_fixtures/diff");
    let ws = rsupport::lower_path(&dir).expect("the fixture lowers");
    let opts = ReflectOptions::read(
        "(dec diff::sum_to 0 (big::nat_abs (- n i)))
         (dec std::nums::gcd 0 (big::nat_abs b))
         (dec std::nums::pow_int 0 (big::nat_abs left))",
    )
    .expect("measures read");
    let mut s = fol_proof::Session::new().expect("prelude");
    let mut r = Reflector::new(&ws, opts);
    let cases = cases();
    let mut expected: Vec<(i32, Vec<i128>, Outcome)> = Vec::new();
    for c in &cases {
        let f = r
            .reflect(&mut s, c.path)
            .unwrap_or_else(|e| panic!("{}: {e}", c.path));
        for args in &c.inputs {
            let vals = values(c.sel, args);
            let o = eval(&mut s.engine, &f, &vals[..f.params.len()])
                .unwrap_or_else(|e| panic!("{}{args:?}: kernel evaluation failed: {e}", c.path));
            expected.push((c.sel, args.clone(), o));
        }
    }
    s.recheck_fresh()
        .expect("every reflected definition re-checks");

    let out = fol_testkit::TempFixture::new("reflect_diff");
    let session = fol_backend::BackendSession::new(ws);
    let config = fol_backend::BackendConfig::default();
    let artifact = fol_backend::emit_backend_artifact(&session, &config, out.path())
        .expect("the fixture builds");
    let binary = match artifact {
        fol_backend::BackendArtifact::CompiledBinary { binary_path, .. } => {
            std::path::PathBuf::from(binary_path)
        }
        other => panic!("expected a binary, got {other:?}"),
    };

    let control = run(&binary, 0, &[4, 6]).expect("the control input runs");
    assert!(
        same(&Outcome::Ret(Value::Int(5)), &control),
        "control: {control}"
    );
    assert!(
        !same(&Outcome::Ret(Value::Int(6)), &control),
        "the comparison distinguishes values"
    );
    assert!(
        !same(&Outcome::Brk, &control),
        "the comparison distinguishes outcomes"
    );

    let chunks: Vec<&[(i32, Vec<i128>, Outcome)]> =
        expected.chunks(expected.len().div_ceil(8)).collect();
    let mismatches: Vec<String> = std::thread::scope(|sc| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                let binary = binary.clone();
                sc.spawn(move || {
                    let mut bad = Vec::new();
                    for (sel, args, want) in chunk.iter() {
                        match run(&binary, *sel, args) {
                            Ok(got) if same(want, &got) => {}
                            Ok(got) => {
                                bad.push(format!("sel {sel} {args:?}: kernel {want}, binary {got}"))
                            }
                            Err(e) => bad.push(format!("sel {sel} {args:?}: {e}")),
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
    for (_, _, o) in &expected {
        match o {
            Outcome::Ret(_) => rets += 1,
            Outcome::Rpt(_) => rpts += 1,
            Outcome::Brk => brks += 1,
        }
    }
    println!(
        "differential: {} routines, {} inputs ({rets} returns, {rpts} reports, {brks} breaks), {} mismatches",
        cases.len(),
        expected.len(),
        mismatches.len()
    );
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    assert!(rpts > 0 && brks > 0, "the inputs cover reports and breaks");
}
