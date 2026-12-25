use crate::DiagnosticLocation;

/// Columns of a source line that a snippet shows.
const LINE_WIDTH: usize = 160;
/// Columns in front of the marked place that a cut line keeps.
const LEAD: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceSnippetError {
    MissingFilePath,
    ReadFailed,
    MissingLine,
}

/// The line of a location and the carets that belong under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    pub line: String,
    pub underline: String,
}

pub fn load_snippet(location: &DiagnosticLocation) -> Result<Snippet, SourceSnippetError> {
    if location.line == 0 {
        return Err(SourceSnippetError::MissingLine);
    }
    let file = location
        .file
        .as_ref()
        .ok_or(SourceSnippetError::MissingFilePath)?;
    let bytes = std::fs::read(file).map_err(|_| SourceSnippetError::ReadFailed)?;
    let contents = String::from_utf8_lossy(&bytes);
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(&contents);
    let line = contents
        .split('\n')
        .nth(location.line - 1)
        .ok_or(SourceSnippetError::MissingLine)?;
    Ok(snippet(line.strip_suffix('\r').unwrap_or(line), location))
}

/// Terminal columns of a character.
fn display_width(ch: char) -> usize {
    match u32::from(ch) {
        0x0300..=0x036F
        | 0x0483..=0x0489
        | 0x0591..=0x05BD
        | 0x0610..=0x061A
        | 0x064B..=0x065F
        | 0x0E31
        | 0x0E34..=0x0E3A
        | 0x0E47..=0x0E4E
        | 0x1AB0..=0x1AFF
        | 0x1DC0..=0x1DFF
        | 0x200B..=0x200F
        | 0x202A..=0x202E
        | 0x2060..=0x2064
        | 0x20D0..=0x20FF
        | 0xFE00..=0xFE0F
        | 0xFE20..=0xFE2F
        | 0xFEFF
        | 0x1F3FB..=0x1F3FF
        | 0xE0100..=0xE01EF => 0,
        0x1100..=0x115F
        | 0x231A..=0x231B
        | 0x23E9..=0x23EC
        | 0x25FD..=0x25FE
        | 0x2614..=0x2615
        | 0x2648..=0x2653
        | 0x26A1
        | 0x26BD..=0x26BE
        | 0x2705
        | 0x270A..=0x270B
        | 0x2728
        | 0x274C
        | 0x2753..=0x2755
        | 0x2795..=0x2797
        | 0x2B1B..=0x2B1C
        | 0x2B50
        | 0x2E80..=0x303E
        | 0x3041..=0xA4CF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F680..=0x1F6FF
        | 0x1F900..=0x1F9FF
        | 0x1FA70..=0x1FAFF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// Shows a control character or a mark of the writing direction as a
/// replacement character.
fn visible(ch: char) -> char {
    match ch {
        '\t' => ch,
        '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '\u{fffd}',
        _ if ch.is_control() => '\u{fffd}',
        _ => ch,
    }
}

fn snippet(source_line: &str, location: &DiagnosticLocation) -> Snippet {
    let line: Vec<char> = source_line.chars().map(visible).collect();
    let start = location.column.saturating_sub(1).min(line.len());
    let end = (start + location.length.unwrap_or(1).max(1)).min(line.len());

    let (mut from, mut to) = (0, line.len());
    if line.len() > LINE_WIDTH {
        from = start
            .saturating_sub(LEAD)
            .min(line.len().saturating_sub(LINE_WIDTH));
        to = from + LINE_WIDTH;
    }
    let mut text = String::new();
    let mut underline = String::new();
    if from > 0 {
        text.push('…');
        underline.push(' ');
    }
    for ch in &line[from..start] {
        match ch {
            '\t' => underline.push('\t'),
            _ => underline.push_str(&" ".repeat(display_width(*ch))),
        }
    }
    text.extend(&line[from..to]);
    if to < line.len() {
        text.push('…');
    }
    let marked = line[start..end.min(to).max(start)]
        .iter()
        .map(|ch| display_width(*ch))
        .sum::<usize>();
    underline.push_str(&"^".repeat(marked.max(1)));
    Snippet {
        line: text,
        underline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(column: usize, length: usize) -> DiagnosticLocation {
        DiagnosticLocation {
            file: None,
            line: 1,
            column,
            length: Some(length),
        }
    }

    #[test]
    fn underline_mirrors_tabs_and_stays_inside_the_line() {
        assert_eq!(snippet("\t var x = 1;", &at(3, 3)).underline, "\t ^^^");
        assert_eq!(snippet("abc", &at(999, 5)).underline, "   ^");
        assert_eq!(snippet("abc", &at(2, 50)).underline, " ^^");
        assert_eq!(snippet("", &at(1, 1)).underline, "^");
    }

    #[test]
    fn underline_counts_terminal_columns() {
        assert_eq!(snippet("\"né\" x", &at(6, 1)).underline, "     ^");
        assert_eq!(snippet("\"日本\" x", &at(6, 1)).underline, "       ^");
        assert_eq!(snippet("日本 x", &at(1, 2)).underline, "^^^^");
        assert_eq!(snippet("e\u{301} x", &at(4, 1)).underline, "  ^");
        assert_eq!(snippet("\"🙂\" x", &at(5, 1)).underline, "     ^");
    }

    #[test]
    fn a_long_line_is_cut_around_the_marked_place() {
        let line = format!("{}wrong{}", "a".repeat(5000), "b".repeat(5000));
        let shown = snippet(&line, &at(5001, 5));
        assert!(shown.line.chars().count() <= LINE_WIDTH + 2);
        assert!(shown.line.starts_with('…') && shown.line.ends_with('…'));
        let column = shown.underline.find('^').expect("carets");
        let marked: String = shown.line.chars().skip(column).take(5).collect();
        assert_eq!(marked, "wrong");
        assert!(shown.underline.ends_with("^^^^^"));
    }

    #[test]
    fn control_characters_do_not_reach_the_terminal() {
        let shown = snippet("a\u{1b}[31m\u{0}b", &at(8, 1));
        assert!(!shown.line.contains(char::is_control), "{shown:?}");
    }

    #[test]
    fn a_line_of_the_file_is_found_up_to_its_end() {
        let path = std::env::temp_dir().join(format!("fol_diag_lines_{}.fol", std::process::id()));
        std::fs::write(&path, b"\xef\xbb\xbffirst\r\nse\xffcond\n").expect("write temp source");
        let line = |line: usize| {
            load_snippet(&DiagnosticLocation {
                file: Some(path.to_string_lossy().into_owned()),
                line,
                column: 1,
                length: Some(1),
            })
            .map(|snippet| snippet.line)
        };
        assert_eq!(line(0), Err(SourceSnippetError::MissingLine));
        assert_eq!(line(1).as_deref(), Ok("first"));
        assert_eq!(line(2).as_deref(), Ok("se\u{fffd}cond"));
        assert_eq!(line(3).as_deref(), Ok(""));
        assert_eq!(line(4), Err(SourceSnippetError::MissingLine));
        let _ = std::fs::remove_file(&path);
    }
}
