//! The pinned Lean Init and Kernel Arena corpus. Run with `make test-kernel-corpus`.

#[path = "support/corpus_inputs.rs"]
mod inputs;

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use fol_kernel::{check_export_into, CheckReport, Kernel, KernelError, Limits, ReaderLimits};

fn check(path: &Path) -> Outcome {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => return Outcome::Io(error),
    };
    let limits = Limits {
        fuel: 50_000_000,
        max_depth: 20_000,
        max_expr_depth: 200_000,
        ..Limits::default()
    };
    let reader = ReaderLimits {
        max_expr_depth: 200_000,
        ..ReaderLimits::default()
    };
    let mut kernel = Kernel::with_limits(limits);
    match check_export_into(&mut kernel, &text, reader) {
        Ok(report) => Outcome::Accepted(report),
        Err(rejection) => Outcome::Refused {
            class: rejection_class(&rejection.error),
            diagnostic: rejection.to_string(),
            constants: kernel.env.len(),
        },
    }
}

enum Outcome {
    Accepted(CheckReport),
    Refused {
        class: &'static str,
        diagnostic: String,
        constants: usize,
    },
    Io(std::io::Error),
}

impl Outcome {
    fn class(&self) -> &'static str {
        match self {
            Self::Accepted(_) => "accepted",
            Self::Refused { class, .. } => class,
            Self::Io(_) => "io",
        }
    }
}

impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Accepted(r) => write!(
                f,
                "declarations={} generated_claims={} constants={}",
                r.declarations, r.generated, r.constants
            ),
            Self::Refused {
                diagnostic,
                constants,
                ..
            } => write!(f, "constants_before={constants} {diagnostic}"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

fn rejection_class(error: &KernelError) -> &'static str {
    match error {
        KernelError::FuelExhausted | KernelError::DepthExceeded => "limit",
        KernelError::Export { .. } => "format",
        KernelError::UnavailableDefinition { .. } => "unsupported",
        _ => "semantic",
    }
}

fn on_big_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(f)
        .expect("spawn checker thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

fn ndjson_files(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    use std::io::{Error, ErrorKind};

    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(Error::new(
            ErrorKind::InvalidData,
            root.display().to_string(),
        ));
    }
    let mut files = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "ndjson") {
                files.push(path);
            } else {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    path.display().to_string(),
                ));
            }
        }
    }
    files.sort();
    Ok(files)
}

#[test]
#[ignore = "the parent Arena gate launches this worker for one export"]
fn arena_case_worker() {
    let path = PathBuf::from(std::env::var_os("FOL_KERNEL_ARENA_CASE").expect("worker input"));
    let receipt =
        PathBuf::from(std::env::var_os("FOL_KERNEL_ARENA_RECEIPT").expect("worker receipt"));
    on_big_stack(move || {
        let outcome = check(&path);
        let detail = outcome
            .to_string()
            .replace('\r', "\\r")
            .replace('\n', "\\n");
        fs::write(receipt, format!("{}\n{detail}", outcome.class())).expect("write worker receipt");
    });
}

fn run_arena_case(path: &Path, receipt: &Path) -> io::Result<(String, String)> {
    const TIMEOUT: Duration = Duration::from_secs(120);
    const RECEIPT_LIMIT: u64 = 64 << 10;
    fs::File::create(receipt)?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--ignored", "--exact", "arena_case_worker", "--nocapture"])
        .env("FOL_KERNEL_ARENA_CASE", path)
        .env("FOL_KERNEL_ARENA_RECEIPT", receipt)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(10)),
            state => {
                let _ = child.kill();
                child.wait()?;
                let _ = state?;
                return Ok(("timeout".to_owned(), format!("wall_limit={TIMEOUT:?}")));
            }
        }
    };
    if !status.success() {
        return Ok(("worker-exit".to_owned(), format!("{status}")));
    }
    let mut result = String::new();
    fs::File::open(receipt)?
        .take(RECEIPT_LIMIT + 1)
        .read_to_string(&mut result)?;
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid Arena worker receipt");
    if result.len() as u64 > RECEIPT_LIMIT {
        return Err(invalid());
    }
    let (class, detail) = result.split_once('\n').ok_or_else(invalid)?;
    if !matches!(
        class,
        "accepted" | "semantic" | "format" | "limit" | "unsupported" | "io"
    ) || detail.is_empty()
        || detail.contains(['\r', '\n'])
    {
        return Err(invalid());
    }
    Ok((class.to_owned(), detail.to_owned()))
}

#[test]
#[ignore = "checks the pinned full Lean Init export"]
fn lean_core_export_is_accepted() {
    let path = inputs::init_export().unwrap_or_else(|e| panic!("{e}"));
    on_big_stack(move || {
        let start = Instant::now();
        let outcome = check(&path);
        eprintln!(
            "INIT {} {:.3}s {outcome}",
            outcome.class(),
            start.elapsed().as_secs_f64()
        );
        match outcome {
            Outcome::Accepted(report) => assert_eq!(
                (report.declarations, report.generated, report.constants),
                (53_090, 1_974, 54_475),
                "pinned Init coverage changed"
            ),
            _ => panic!("pinned Init was not accepted: {outcome}"),
        }
    });
}

#[test]
#[ignore = "checks every export from the pinned Kernel Arena archive"]
fn lean_kernel_arena_matches_archived_expectations() {
    check_arena(ArenaCases::All);
}

#[test]
#[ignore = "checks the single long-running pinned Arena export in the campaign"]
fn lean_kernel_arena_deep_export_matches_archived_expectation() {
    check_arena(ArenaCases::Deep);
}

#[test]
#[ignore = "checks the complementary pinned Arena exports in the campaign"]
fn lean_kernel_arena_remaining_exports_match_archived_expectations() {
    check_arena(ArenaCases::Rest);
}

const ARENA_DEEP: &str = "good/perf/magma-list-deep-n36.ndjson";

#[derive(Clone, Copy)]
enum ArenaCases {
    All,
    Deep,
    Rest,
}

impl ArenaCases {
    fn selects(self, name: &Path) -> bool {
        let deep = name == Path::new(ARENA_DEEP);
        match self {
            Self::All => true,
            Self::Deep => deep,
            Self::Rest => !deep,
        }
    }

    fn counts(self) -> (usize, usize) {
        match self {
            Self::All => (122, 71),
            Self::Deep => (1, 0),
            Self::Rest => (121, 71),
        }
    }
}

fn check_arena(cases: ArenaCases) {
    let dir = inputs::arena().unwrap_or_else(|e| panic!("{e}"));
    let groups =
        [("good", "accepted", 122), ("bad", "semantic", 71)].map(|(label, expected, count)| {
            let root = dir.path().join(label);
            let files = ndjson_files(&root)
                .unwrap_or_else(|err| panic!("enumerating {}: {err}", root.display()));
            assert_eq!(files.len(), count, "incorrect number of {label} exports");
            (label, expected, files)
        });
    let receipt = dir.path().join("worker.receipt");
    let mut failures = 0;
    let (good, bad) = cases.counts();
    for ((label, expected, files), total) in groups.into_iter().zip([good, bad]) {
        let mut selected = 0;
        let mut matched = 0;
        for path in files {
            let name = path.strip_prefix(dir.path()).unwrap();
            if !cases.selects(name) {
                continue;
            }
            selected += 1;
            let start = Instant::now();
            eprintln!("ARENA start {}", name.display());
            let (class, detail) = run_arena_case(&path, &receipt)
                .unwrap_or_else(|error| ("worker-io".to_owned(), error.to_string()));
            eprintln!(
                "ARENA {} {class} {:.3}s {detail}",
                name.display(),
                start.elapsed().as_secs_f64()
            );
            let diagnostic_matches = repaired_negative_matches(name, &detail);
            if class == expected && diagnostic_matches {
                matched += 1;
            } else if !diagnostic_matches {
                eprintln!("ARENA intended diagnostic not observed: {}", name.display());
            }
        }
        assert_eq!(selected, total, "incorrect {label} shard inventory");
        failures += total - matched;
        eprintln!("ARENA {label}: {matched}/{total} {expected}");
    }
    assert_eq!(failures, 0, "pinned Arena expectations not met");
}

#[test]
fn arena_shards_partition_the_full_gate() {
    for name in [
        ARENA_DEEP,
        "good/perf/magma-list-pair-n21.ndjson",
        "bad/example.ndjson",
    ] {
        let path = Path::new(name);
        assert!(ArenaCases::All.selects(path));
        assert_ne!(
            ArenaCases::Deep.selects(path),
            ArenaCases::Rest.selects(path)
        );
    }
    let (deep_good, deep_bad) = ArenaCases::Deep.counts();
    let (rest_good, rest_bad) = ArenaCases::Rest.counts();
    assert_eq!(
        ArenaCases::All.counts(),
        (deep_good + rest_good, deep_bad + rest_bad)
    );
}

fn repaired_negative_matches(path: &Path, detail: &str) -> bool {
    let expected = match path.to_str() {
        Some("bad/other/orphan-ctor.ndjson") => {
            "line 19: 'rogue' rejected [generated-mismatch]: the export's 'rogue' is not what the kernel generated: not a fresh generated constant of this inductive block"
        }
        Some("bad/tutorial/053_inductInIndex.ndjson") => {
            "line 14: 'inductInIndex' rejected [ctor-result]: invalid return type for constructor 'inductInIndex.mk'"
        }
        Some("bad/tutorial/139_DupConCon.ndjson") => {
            "line 34: 'DupConCon' rejected [duplicate-constructor]: duplicate constructor 'dup_ind_con_con.mk'"
        }
        Some("bad/tutorial/140_falseFromUnsafe.ndjson") => {
            "line 22: 'falseFromUnsafe' rejected [unknown-constant]: unknown constant 'unsafeLoop'"
        }
        Some("bad/tutorial/141_falseFromPartial.ndjson") => {
            "line 22: 'falseFromPartial' rejected [unknown-constant]: unknown constant 'partialLoop'"
        }
        _ => return true,
    };
    detail.contains(expected)
}

#[test]
fn refuses_to_count_a_format_or_limit_failure_as_a_semantic_rejection() {
    assert_eq!(rejection_class(&KernelError::FuelExhausted), "limit");
    assert_eq!(rejection_class(&KernelError::DepthExceeded), "limit");
    assert_eq!(
        rejection_class(&KernelError::Export {
            line: 1,
            message: "invalid record".to_owned(),
        }),
        "format"
    );
    assert_eq!(rejection_class(&KernelError::LooseBVar), "semantic");
    assert_eq!(
        rejection_class(&KernelError::UnavailableDefinition {
            name: "excluded".to_owned(),
            safety: "unsafe",
        }),
        "unsupported"
    );
}

#[test]
fn repaired_cases_require_the_specific_semantic_diagnostic() {
    let path = Path::new("bad/tutorial/140_falseFromUnsafe.ndjson");
    assert!(!repaired_negative_matches(
        path,
        "line 20: 'unsafeLoop' rejected [unavailable-definition]"
    ));
    assert!(!repaired_negative_matches(
        path,
        "line 22: 'falseFromUnsafe' rejected [unknown-constant]: unknown constant 'unrelated'"
    ));
    assert!(repaired_negative_matches(
        path,
        "line 22: 'falseFromUnsafe' rejected [unknown-constant]: unknown constant 'unsafeLoop'"
    ));
}

#[test]
fn absent_arena_paths_are_not_empty_successful_inputs() {
    let cache = inputs::scratch_for_test().unwrap();
    let missing = cache.path().join("missing");
    assert_eq!(
        ndjson_files(&missing).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    assert_eq!(check(&missing).class(), "io");
    fs::write(&missing, "{broken").unwrap();
    assert_eq!(check(&missing).class(), "format");
}

#[test]
fn isolated_arena_worker_replaces_previous_verdict() {
    let cache = inputs::scratch_for_test().unwrap();
    let source = cache.path().join("case.ndjson");
    let receipt = cache.path().join("worker.receipt");
    fs::write(&receipt, "accepted\nstale").unwrap();
    fs::write(&source, "{broken").unwrap();
    let (class, detail) = run_arena_case(&source, &receipt).unwrap();
    assert_eq!(class, "format");
    assert!(detail.contains("[export-format]"));
    fs::remove_file(&source).unwrap();
    assert_eq!(run_arena_case(&source, &receipt).unwrap().0, "io");
}
