//! Broken variants of the FOL sources in the repository, run through the lexer,
//! the parser and the resolver. Every case ends quickly in a package or in
//! diagnostics that point inside the file.

use fol_diagnostics::{Diagnostic, DiagnosticReport, OutputFormat, ToDiagnostic};
use fol_lexer::lexer::stage3::Elements;
use fol_parser::ast::AstParser;
use fol_stream::{FileStream, Source};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WORKERS: usize = 8;
const STACK: usize = 8 << 20;
const LIMIT: Duration = Duration::from_secs(20);

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit.max(1) as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const PIECES: &[&str] = &[
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    ";",
    ",",
    ":",
    "::",
    ".",
    "..",
    "...",
    "=",
    "==",
    "=>",
    "|",
    "||",
    "|>",
    "&&",
    "!",
    "?",
    "<",
    ">",
    "<<",
    ">>",
    "->",
    "<-",
    "@",
    "#",
    "$",
    "%",
    "^",
    "&",
    "~",
    "\\",
    "\"",
    "'",
    "`",
    "/*",
    "*/",
    "//",
    "+",
    "++",
    "-",
    "--",
    "*",
    "**",
    "/",
    "+=",
    "\0",
    "\u{feff}",
    "\r\n",
    "\r",
    "\t",
    "\u{a0}",
    "\u{200b}",
    "é",
    "漢",
    "🙂",
    "0x",
    "0b2",
    "0o9",
    "1e999",
    "1.",
    ".5",
    "1_000__0",
    "99999999999999999999999999999999999999999999",
    "1.2.3",
    "_",
    "__",
    "fun",
    "fun[]",
    "pro[]",
    "log[]",
    "thm",
    "prf",
    "var",
    "var[mut]",
    "con",
    "lab",
    "let",
    "fn",
    "typ",
    "ali",
    "std",
    "seg",
    "def",
    "use",
    "if",
    "else",
    "when",
    "case",
    "of",
    "is",
    "in",
    "has",
    "on",
    "loop",
    "for",
    "each",
    "while",
    "break",
    "return",
    "yield",
    "report",
    "check",
    "panic",
    "assert",
    "dfr",
    "edf",
    "select",
    "as",
    "where",
    "all",
    "exi",
    "self",
    "this",
    "nil",
    "true",
    "false",
    "and",
    "or",
    "not",
    "xor",
    "rec",
    "ent",
    "vec[",
    "opt[",
    "int",
    "str",
    "[mov]",
    "[bor]",
    "[mut, bor]",
    "[drf]",
    "[end]",
    "[fin]",
    "[>]",
    "async",
    "await",
    "asm",
];

fn sources(root: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            let hidden = path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with('.'));
            if !hidden {
                sources(&path, found);
            }
        } else if path.extension().is_some_and(|extension| extension == "fol") {
            found.push(path);
        }
    }
}

fn corpus() -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for directory in ["examples", "test", "lang/library"] {
        sources(&root.join(directory), &mut found);
    }
    let texts: Vec<String> = found
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter(|text| !text.is_empty() && text.len() < 40_000)
        .collect();
    assert!(texts.len() > 500, "found {} sources", texts.len());
    texts
}

/// Splits into runs of word characters, runs of blanks and single others.
fn pieces(text: &str) -> Vec<&str> {
    let class = |letter: char| match letter {
        letter if letter.is_alphanumeric() || letter == '_' => 0,
        letter if letter.is_whitespace() => 1,
        _ => 2,
    };
    let mut result = Vec::new();
    let mut start = 0;
    let mut previous = None;
    for (at, letter) in text.char_indices() {
        let kind = class(letter);
        if previous.is_some_and(|last| last != kind || kind == 2) {
            result.push(&text[start..at]);
            start = at;
        }
        previous = Some(kind);
    }
    if start < text.len() {
        result.push(&text[start..]);
    }
    result
}

fn mutate(random: &mut Random, texts: &[String]) -> String {
    let base = random.pick(texts);
    let other = random.pick(texts);
    let mut tokens: Vec<String> = pieces(base).into_iter().map(str::to_string).collect();
    for _ in 0..=random.below(4) {
        if tokens.is_empty() {
            tokens.push(random.pick(PIECES).to_string());
        }
        let at = random.below(tokens.len());
        let span = (1 + random.below(6)).min(tokens.len() - at);
        match random.below(10) {
            0 | 1 => {
                tokens.drain(at..at + span);
            }
            2 => {
                let copy = tokens[at..at + span].to_vec();
                tokens.splice(at..at, copy);
            }
            3 => {
                let to = random.below(tokens.len());
                tokens.swap(at, to);
            }
            4 => tokens.truncate(at),
            5 | 6 => tokens.insert(at, random.pick(PIECES).to_string()),
            7 => tokens[at] = random.pick(PIECES).to_string(),
            8 => {
                let donor = pieces(other);
                let from = random.below(donor.len());
                let until = (from + 1 + random.below(40)).min(donor.len());
                let copy: Vec<String> = donor[from..until].iter().map(|x| x.to_string()).collect();
                tokens.splice(at..at, copy);
            }
            _ => {
                let mut letters: Vec<char> = tokens[at].chars().collect();
                if letters.is_empty() {
                    continue;
                }
                let position = random.below(letters.len());
                match random.below(3) {
                    0 => {
                        letters.remove(position);
                    }
                    1 => letters[position] = (random.below(128) as u8) as char,
                    _ => letters.insert(position, (random.below(128) as u8) as char),
                }
                tokens[at] = letters.into_iter().collect();
            }
        }
    }
    tokens.concat()
}

fn diagnose(text: &str) -> Vec<Diagnostic> {
    let stream = FileStream::from_preloaded(vec![Source {
        call: "fuzz.fol".into(),
        path: "fuzz.fol".into(),
        data: text.into(),
        namespace: "fuzz".into(),
        package: "fuzz".into(),
    }]);
    let mut stream = stream.expect("stream");
    let mut lexer = Elements::init(&mut stream);
    match AstParser::new().parse_package(&mut lexer) {
        Err(errors) => {
            assert!(!errors.is_empty(), "refused without an error");
            errors
        }
        Ok(package) => match fol_resolver::resolve_package(package) {
            Ok(_) => Vec::new(),
            Err(errors) => {
                assert!(!errors.is_empty(), "refused without an error");
                errors.iter().map(ToDiagnostic::to_diagnostic).collect()
            }
        },
    }
}

/// Checks that every label is inside the text and that both renderers work.
fn inspect(text: &str) -> Result<usize, String> {
    let diagnostics = diagnose(text);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut report = DiagnosticReport::new();
    for diagnostic in &diagnostics {
        let Some(first) = diagnostic.primary_location() else {
            return Err(format!("no location: {}", diagnostic.message));
        };
        for location in std::iter::once(first).chain(diagnostic.labels.iter().map(|l| &l.location))
        {
            let width = lines
                .get(location.line.wrapping_sub(1))
                .map(|line| line.chars().count());
            if location.column == 0 || width.is_none_or(|width| location.column > width + 1) {
                return Err(format!(
                    "outside of the file at {}:{}: {}",
                    location.line, location.column, diagnostic.message
                ));
            }
        }
        report.add_diagnostic(diagnostic.clone());
    }
    report.output(OutputFormat::Human);
    report.output(OutputFormat::Json);
    Ok(diagnostics.len())
}

/// Runs a case and names what is wrong with it.
fn judge(text: &str) -> Option<String> {
    match catch_unwind(AssertUnwindSafe(|| inspect(text))) {
        Ok(result) => result.err(),
        Err(panic) => Some(
            panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|text| text.to_string()))
                .unwrap_or_else(|| "panic".into()),
        ),
    }
}

fn number(name: &str, otherwise: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(otherwise)
}

#[test]
fn broken_sources_end_in_diagnostics() {
    let cases = number("FOL_FUZZ_CASES", 4_000);
    let seed = number("FOL_FUZZ_SEED", 1);
    let keep = std::env::var_os("FOL_FUZZ_KEEP").map(PathBuf::from);
    let texts = Arc::new(corpus());
    let next = Arc::new(AtomicU64::new(0));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let running = Arc::new(Mutex::new(vec![None::<(Instant, u64)>; WORKERS]));

    let workers: Vec<_> = (0..WORKERS)
        .map(|worker| {
            let (texts, next, failures, running, keep) = (
                texts.clone(),
                next.clone(),
                failures.clone(),
                running.clone(),
                keep.clone(),
            );
            std::thread::Builder::new()
                .stack_size(STACK)
                .spawn(move || loop {
                    let case = next.fetch_add(1, Ordering::Relaxed);
                    if case >= cases {
                        return;
                    }
                    let mut random = Random(seed.wrapping_mul(0x1_0000_0001).wrapping_add(case));
                    let text = mutate(&mut random, &texts);
                    if let Some(keep) = &keep {
                        std::fs::write(keep.join(format!("now{worker}.fol")), &text).expect("keep");
                    }
                    running.lock().expect("lock")[worker] = Some((Instant::now(), case));
                    let problem = judge(&text);
                    running.lock().expect("lock")[worker] = None;
                    if let Some(problem) = problem {
                        if let Some(keep) = &keep {
                            std::fs::write(keep.join(format!("case{case}.fol")), &text)
                                .expect("keep");
                        }
                        failures.lock().expect("lock").push((case, problem));
                    }
                })
                .expect("worker")
        })
        .collect();

    while workers.iter().any(|worker| !worker.is_finished()) {
        std::thread::sleep(Duration::from_millis(20));
        for (worker, entry) in running.lock().expect("lock").iter().enumerate() {
            let Some(entry) = entry else { continue };
            assert!(
                entry.0.elapsed() < LIMIT,
                "case {} of worker {worker} does not end; before it: {:?}",
                entry.1,
                failures
                    .lock()
                    .expect("lock")
                    .iter()
                    .take(60)
                    .collect::<Vec<_>>()
            );
        }
    }
    for worker in workers {
        worker.join().expect("worker");
    }
    let failures = failures.lock().expect("lock");
    assert!(
        failures.is_empty(),
        "{} of {cases} cases with seed {seed}:\n{}",
        failures.len(),
        failures
            .iter()
            .take(40)
            .map(|(case, problem)| format!("{case}: {problem}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}
