use super::parser::{FrontendCli, ParseError, ParseErrorKind};

/// What to try after a command line that did not parse.
pub fn parse_error_note(args: &[String], error: &ParseError) -> String {
    let (command, help) = closest_help(args);
    let message = error.to_string();
    let wrong = message
        .starts_with("unknown ")
        .then(|| message.split_once(": "))
        .flatten()
        .map(|(_, wrong)| wrong);
    let near = match (&error.kind, wrong) {
        (ParseErrorKind::InvalidInput(_), Some(wrong)) => nearest(wrong, flags(&help)),
        (ParseErrorKind::InvalidSubcommand(_), Some(wrong)) => nearest(wrong, commands(&help)),
        _ => None,
    };
    let pointer = format!("run `{command} --help` to see what it accepts");
    match near {
        Some(near) => format!("did you mean `{near}`? {pointer}"),
        None => pointer,
    }
}

/// What to try after a first word that is neither a command nor a file.
pub fn unknown_command_note(word: &str) -> String {
    for group in ["work", "pack", "code", "tool"] {
        if commands(&help_of(&[group]).unwrap_or_default()).any(|name| name == word) {
            return format!("did you mean `fol {group} {word}`?");
        }
    }
    let root = help_of(&[]).unwrap_or_default();
    match nearest(word, commands(&root)) {
        Some(near) => format!("did you mean `fol {near}`? run `fol --help` to see the commands"),
        None => "run `fol --help` to see the commands".to_string(),
    }
}

/// The help of the longest run of leading command words, and that command.
fn closest_help(args: &[String]) -> (String, String) {
    let words = args
        .iter()
        .skip(1)
        .map(String::as_str)
        .filter(|word| !word.starts_with('-'))
        .take(3)
        .collect::<Vec<_>>();
    let mut command = "fol".to_string();
    let mut help = help_of(&[]).unwrap_or_default();
    for count in 1..=words.len() {
        match help_of(&words[..count]) {
            Some(longer) if longer != help => {
                command = format!("fol {}", words[..count].join(" "));
                help = longer;
            }
            _ => break,
        }
    }
    (command, help)
}

fn help_of(words: &[&str]) -> Option<String> {
    let args = ["fol"].iter().chain(words).chain(&["--help"]);
    let colored = crate::ansi::enabled();
    crate::ansi::set_enabled(false);
    let parsed = FrontendCli::try_parse_from(args.copied());
    crate::ansi::set_enabled(colored);
    match parsed {
        Err(ParseError {
            kind: ParseErrorKind::Help(text),
        }) => Some(text),
        _ => None,
    }
}

fn flags(help: &str) -> impl Iterator<Item = String> + '_ {
    help.split(|c: char| c.is_whitespace() || "[]|,()".contains(c))
        .filter(|word| word.starts_with("--") && word.len() > 2)
        .map(str::to_string)
}

fn commands(help: &str) -> impl Iterator<Item = String> + '_ {
    help.lines()
        .skip_while(|line| line.trim() != "Commands:")
        .skip(1)
        .take_while(|line| line.trim() != "Options:")
        .flat_map(|line| {
            let name = line.split_whitespace().next();
            let aliases = line
                .split_once("[aliases: ")
                .and_then(|(_, rest)| rest.split_once(']'))
                .map(|(aliases, _)| aliases.split(", "))
                .into_iter()
                .flatten();
            name.into_iter().chain(aliases).collect::<Vec<_>>()
        })
        .map(str::to_string)
}

/// The closest name when it is only a slip away from the word.
fn nearest(word: &str, names: impl Iterator<Item = String>) -> Option<String> {
    let allowed = if word.trim_start_matches('-').len() > 4 {
        2
    } else {
        1
    };
    names
        .map(|name| (distance(word, &name), name))
        .filter(|(distance, name)| *distance <= allowed && name.len() > 2)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, name)| name)
}

fn distance(left: &str, right: &str) -> usize {
    let right = right.chars().collect::<Vec<_>>();
    let mut row = (0..=right.len()).collect::<Vec<_>>();
    for (i, a) in left.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, b) in right.iter().enumerate() {
            let step = (diagonal + usize::from(a != *b))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            diagonal = std::mem::replace(&mut row[j + 1], step);
        }
    }
    row[right.len()]
}
