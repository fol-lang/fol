//! Results recorded in text files under `test/runtime_expected`.
//!
//! A file holds entries: a `[key]` line followed by the lines of its text. With
//! `FOL_EXPECTED_UPDATE=1` the running tests write their results instead of
//! comparing them.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

fn path(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("test/runtime_expected")
        .join(format!("{file}.txt"))
}

/// The entries of a file; a leading backslash protects a line that looks like
/// a key.
fn read(file: &str) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(path(file)).unwrap_or_default();
    let mut entries = BTreeMap::<String, String>::new();
    let mut key = String::new();
    for line in text.lines() {
        let named = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'));
        if let Some(name) = named {
            key = name.to_string();
            assert!(!entries.contains_key(&key), "{file}: [{key}] appears twice");
        } else {
            let line = line.strip_prefix('\\').unwrap_or(line);
            match entries.get_mut(&key) {
                Some(entry) => {
                    entry.push('\n');
                    entry.push_str(line);
                }
                None => {
                    entries.insert(key.clone(), line.to_string());
                }
            }
        }
    }
    entries
}

fn write(file: &str, entries: &BTreeMap<String, String>) {
    let mut text = String::new();
    for (key, entry) in entries {
        text.push_str(&format!("[{key}]\n"));
        for line in entry.split('\n') {
            let guard = if line.starts_with(['[', '\\']) {
                "\\"
            } else {
                ""
            };
            text.push_str(&format!("{guard}{line}\n"));
        }
    }
    std::fs::create_dir_all(path(file).parent().unwrap()).unwrap();
    std::fs::write(path(file), text).unwrap();
}

/// The text with its control characters escaped, line ends excepted.
fn printable(text: &str) -> String {
    let mut printable = String::new();
    for letter in text.chars() {
        if letter.is_control() && letter != '\n' {
            printable.extend(letter.escape_default());
        } else {
            printable.push(letter);
        }
    }
    printable
}

/// Whether this run writes the recorded results.
pub fn updating() -> bool {
    std::env::var_os("FOL_EXPECTED_UPDATE").is_some_and(|value| value == "1")
}

/// Requires a text to equal the entry recorded for its key.
#[track_caller]
pub fn expect(file: &str, key: &str, actual: &str) {
    expect_described(file, key, actual, String::new);
}

/// Like `expect`, with a longer account of the actual result on failure.
#[track_caller]
fn expect_described(file: &str, key: &str, actual: &str, account: impl Fn() -> String) {
    static WRITING: Mutex<()> = Mutex::new(());
    assert!(!key.contains(['\n', '\r']), "{key:?} is not a key");
    let actual = &printable(actual);
    if updating() {
        let _guard = WRITING.lock().unwrap_or_else(|error| error.into_inner());
        let mut entries = read(file);
        entries.insert(key.to_string(), actual.to_string());
        return write(file, &entries);
    }
    let entries = read(file);
    let Some(expected) = entries.get(key) else {
        panic!("{file}.txt has no entry [{key}]; the result is:\n{actual}");
    };
    if expected == actual {
        return;
    }
    let differing = expected
        .lines()
        .zip(actual.lines())
        .position(|(expected, actual)| expected != actual);
    panic!(
        "{file}.txt [{key}] differs from line {}\n--- recorded\n{expected}\n--- actual\n{actual}\n{}",
        differing.map_or("the end".to_string(), |line| (line + 1).to_string()),
        account()
    );
}

/// Requires lines to equal those recorded for a key. Long texts are recorded as
/// a digest per group of lines, each with the group's first line.
#[track_caller]
pub fn expect_lines(file: &str, key: &str, lines: &[String]) {
    const WHOLE: usize = 60;
    const GROUP: usize = 50;
    const SHOWN: usize = 100;
    if lines.len() <= WHOLE && lines.iter().map(String::len).sum::<usize>() < 6000 {
        return expect(file, key, &lines.join("\n"));
    }
    let summaries: Vec<String> = lines
        .chunks(GROUP)
        .enumerate()
        .map(|(number, group)| {
            let start = group[0].chars().take(SHOWN).collect::<String>();
            let digest = Digest::of(group.iter().map(String::as_bytes));
            format!("{} {digest} {start}", number * GROUP + 1)
        })
        .collect();
    let actual = format!("{} lines\n{}", lines.len(), summaries.join("\n"));
    expect_described(file, key, &actual, || {
        let entries = read(file);
        let recorded: Vec<&str> = entries[key].lines().skip(1).collect();
        let differs = |number: &usize| recorded.get(*number) != Some(&summaries[*number].as_str());
        let group = (0..summaries.len()).find(differs).unwrap_or(0);
        let shown = lines.chunks(GROUP).nth(group).unwrap_or(&[]);
        format!("--- first differing group\n{}", shown.join("\n"))
    });
}

/// A 64-bit FNV-1a digest over byte strings and their lengths.
pub struct Digest(u64);

impl Digest {
    pub const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    pub fn add(&mut self, bytes: &[u8]) {
        for &byte in (bytes.len() as u64).to_le_bytes().iter().chain(bytes) {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub fn of<'a>(pieces: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let mut digest = Self::new();
        pieces.into_iter().for_each(|piece| digest.add(piece));
        digest
    }
}

impl std::fmt::Display for Digest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "{:016x}", self.0)
    }
}
