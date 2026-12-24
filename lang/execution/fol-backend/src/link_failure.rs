//! Turns a native linker's output into the one fact a reader needs.

use std::path::Path;

/// Writes the linker's whole output to `log` and returns a note naming it.
pub(crate) fn record_output(log: &Path, stdout: &str, stderr: &str) -> String {
    let full = format!("stdout:\n{}\nstderr:\n{}\n", stdout.trim(), stderr.trim());
    match std::fs::write(log, &full) {
        Ok(()) => format!("\n  = note: the full output is at {}", log.display()),
        Err(_) => format!("\n  = note: the full output could not be written:\n{full}"),
    }
}

/// Names the unopened inputs, or the repeated or undefined symbols, behind a
/// failed link.
///
/// Unopened inputs are reported first: everything such an input defines is
/// undefined too, as a consequence.
pub(crate) fn summarize(stderr: &str) -> Option<String> {
    let unopened = unopened_inputs(stderr);
    if !unopened.is_empty() {
        return Some(format!(
            "the native link failed: {} linked input(s) could not be opened\n  = missing: {}",
            unopened.len(),
            unopened.join(", "),
        ));
    }

    let repeated = repeated_symbols(stderr);
    if !repeated.is_empty() {
        let program_entry = if repeated.iter().any(|symbol| symbol == "main") {
            "\n  = note: a FOL program defines `main` itself, so no linked C input may define it"
        } else {
            ""
        };
        return Some(format!(
            "the native link failed: {} symbol(s) defined by more than one input\n  = \
             repeated: {}{program_entry}",
            repeated.len(),
            repeated.join(", "),
        ));
    }

    let undefined = undefined_symbols(stderr);
    if undefined.is_empty() {
        return None;
    }
    let sources = referencing_inputs(stderr);
    let referenced = if sources.is_empty() {
        String::new()
    } else {
        format!("\n  = referenced by: {}", sources.join(", "))
    };
    Some(format!(
        "the native link failed: {} symbol(s) referenced but defined by no linked provider\n  = \
         missing: {}{referenced}",
        undefined.len(),
        undefined.join(", "),
    ))
}

/// The first line that states an error, for a failure of no known shape.
pub(crate) fn first_error(stderr: &str) -> Option<&str> {
    let mut lines = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.clone().next();
    lines
        .find(|line| {
            ["error", "fatal", "cannot"]
                .iter()
                .any(|word| line.contains(word))
        })
        .or(first)
}

/// The symbols a linker reported as defined twice, deduplicated and in order.
fn repeated_symbols(stderr: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in stderr.lines() {
        // GNU ld: `multiple definition of \`sym'`. lld: `duplicate symbol: sym`.
        // mold puts both inputs before the symbol: `duplicate symbol: a.o: b.o: sym`.
        let symbol = if let Some((_, rest)) = line.split_once("multiple definition of `") {
            rest.split('\'').next()
        } else {
            line.split_once("duplicate symbol: ")
                .and_then(|(_, rest)| rest.rsplit(": ").next())
        };
        if let Some(symbol) = symbol.map(str::trim).filter(|symbol| !symbol.is_empty()) {
            if !found.iter().any(|seen| seen == symbol) {
                found.push(symbol.to_string());
            }
        }
    }
    found
}

/// The inputs a linker was given and could not open.
///
/// A path that does not exist is a different failure from a symbol that is not
/// defined, and reporting it as the latter sends a reader looking for the
/// wrong thing.
fn unopened_inputs(stderr: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in stderr.lines() {
        // GNU ld: `cannot find -lfoo`. Apple's: `library not found for -lfoo`.
        // lld: `unable to find library -lfoo`. mold: `library not found: foo`.
        // Both of the last two say `cannot open /path/lib.a`.
        let after = |marker: &str| line.split(marker).nth(1);
        let input = after("cannot find ")
            .or_else(|| after("cannot open "))
            .and_then(|rest| rest.split(':').next())
            .or_else(|| after("library not found for "))
            .or_else(|| after("unable to find library "))
            .or_else(|| after("library not found: "))
            .map(str::trim);
        if let Some(input) = input {
            let input = input.trim_end_matches(['\'', '"']);
            if !input.is_empty() && !found.iter().any(|seen| seen == input) {
                found.push(input.to_string());
            }
        }
    }
    found
}

/// The symbols a linker reported as undefined, deduplicated and in order.
///
/// GNU ld says ``undefined reference to `sym'``, Apple's says
/// ``"_sym", referenced from:``, and lld and mold say `undefined symbol: sym`.
fn undefined_symbols(stderr: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in stderr.lines() {
        let symbol = if let Some(rest) = line.split("undefined reference to `").nth(1) {
            rest.split('\'').next().map(str::to_string)
        } else if let Some(rest) = line.split("undefined symbol: ").nth(1) {
            Some(rest.trim().to_string())
        } else if line.trim_start().starts_with('"') && line.contains("\", referenced from:") {
            line.trim_start()
                .trim_start_matches('"')
                .split('"')
                .next()
                .map(|symbol| symbol.trim_start_matches('_').to_string())
        } else {
            None
        };
        if let Some(symbol) = symbol {
            if !symbol.is_empty() && !found.contains(&symbol) {
                found.push(symbol);
            }
        }
    }
    found
}

/// The archives and objects a linker named as referencing something undefined.
fn referencing_inputs(stderr: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in stderr.lines() {
        // GNU ld names itself and then the input: `ld: /path/lib.a(member.o)`.
        // lld and mold name the object before its section: `>>> a.o:(.text)`.
        let input = if let Some((prefix, _)) = line.split_once(": in function") {
            prefix.rsplit(": ").next().unwrap_or(prefix)
        } else if let Some((input, _)) = line
            .strip_prefix(">>>")
            .and_then(|rest| rest.split_once(":("))
        {
            input
        } else {
            continue;
        };
        let input = input.trim();
        if !input.is_empty() && !found.contains(&input.to_string()) {
            found.push(input.to_string());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both linkers' spellings of an undefined symbol, read the same way.
    #[test]
    fn undefined_symbols_are_read_from_either_linker() {
        let gnu = "ld: lib.a(o.o): in function `f':\n\
                   c.c:(.text+0x8): undefined reference to `helper'\n\
                   collect2: error: ld returned 1 exit status";
        assert_eq!(undefined_symbols(gnu), vec!["helper".to_string()]);

        let apple = "Undefined symbols for architecture arm64:\n  \
                     \"_helper\", referenced from:\n      _f in lib.a(o.o)";
        assert_eq!(undefined_symbols(apple), vec!["helper".to_string()]);
    }

    #[test]
    fn repeated_symbols_are_read_from_each_linker() {
        for stderr in [
            "ld: b.o: in function `main':\nb.c:(.text+0x0): multiple definition of `main'; \
             a.o:(.text+0x0): first defined here",
            "ld.lld: error: duplicate symbol: main\n>>> defined at a.c\n>>> defined at b.c",
            "mold: error: duplicate symbol: a.o: b.o: main",
        ] {
            assert_eq!(repeated_symbols(stderr), vec!["main".to_string()]);
            assert!(summarize(stderr).unwrap().contains("a FOL program defines"));
        }
    }

    #[test]
    fn an_unknown_failure_keeps_the_line_that_states_it() {
        let stderr = "note: something\nld: final link failed: fatal No space left on device\n";
        assert_eq!(
            first_error(stderr),
            Some("ld: final link failed: fatal No space left on device")
        );
        assert_eq!(first_error("\n plain \n"), Some("plain"));
        assert_eq!(first_error(" \n"), None);
    }

    /// lld and mold share one wording for symbols and differ on libraries.
    #[test]
    fn lld_and_mold_failures_are_read() {
        let lld = "ld.lld: error: undefined symbol: helper\n\
                   >>> referenced by c.c\n\
                   >>>               c.o:(sum) in archive /pkg/libdigest.a\n\
                   ld.lld: error: unable to find library -lnosuch\n\
                   ld.lld: error: cannot open /store/lib.a: No such file or directory";
        assert_eq!(undefined_symbols(lld), vec!["helper".to_string()]);
        assert_eq!(referencing_inputs(lld), vec!["c.o".to_string()]);
        assert_eq!(
            unopened_inputs(lld),
            vec!["-lnosuch".to_string(), "/store/lib.a".to_string()]
        );

        let mold = "mold: error: undefined symbol: helper\n\
                    >>> referenced by c.o\n\
                    >>>               c.o:(.text)\n\
                    mold: fatal: library not found: nosuch";
        assert_eq!(undefined_symbols(mold), vec!["helper".to_string()]);
        assert_eq!(unopened_inputs(mold), vec!["nosuch".to_string()]);
    }

    /// A symbol reported at several call sites is one missing symbol.
    #[test]
    fn a_repeated_symbol_is_reported_once() {
        let stderr = "c.c:(.text+0x8): undefined reference to `helper'\n\
                      c.c:(.text+0x20): undefined reference to `helper'";
        assert_eq!(undefined_symbols(stderr), vec!["helper".to_string()]);
    }

    /// An input that could not be opened is a different failure.
    #[test]
    fn an_unopened_input_is_not_read_as_a_missing_symbol() {
        let stderr = "ld: cannot find -lnosuch\nld: cannot find /store/lib.a";
        assert_eq!(
            unopened_inputs(stderr),
            vec!["-lnosuch".to_string(), "/store/lib.a".to_string()]
        );
        assert!(undefined_symbols(stderr).is_empty());
    }

    /// The archive a linker blamed, so the report names where to look.
    #[test]
    fn the_referencing_input_is_recovered() {
        let stderr = "/nix/store/bin/ld: /pkg/native/libdigest.a(digest.o): in function `sum':\n\
                      digest.c:(.text+0x28): undefined reference to `helper'";
        assert_eq!(
            referencing_inputs(stderr),
            vec!["/pkg/native/libdigest.a(digest.o)".to_string()]
        );
    }
}
