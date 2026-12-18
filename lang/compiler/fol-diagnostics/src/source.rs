use crate::DiagnosticLocation;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceSnippetError {
    MissingFilePath,
    ReadFailed,
    MissingLine,
}

pub fn load_source_line(location: &DiagnosticLocation) -> Result<String, SourceSnippetError> {
    if location.line == 0 {
        return Err(SourceSnippetError::MissingLine);
    }
    let file = location
        .file
        .as_ref()
        .ok_or(SourceSnippetError::MissingFilePath)?;
    let contents = std::fs::read_to_string(file).map_err(|_| SourceSnippetError::ReadFailed)?;
    contents
        .lines()
        .nth(location.line - 1)
        .map(|line| line.to_string())
        .ok_or(SourceSnippetError::MissingLine)
}

/// Caret run under `source_line` for the location's span.
pub fn primary_underline(location: &DiagnosticLocation, source_line: &str) -> String {
    let line_width = source_line.chars().count();
    let start = location.column.saturating_sub(1).min(line_width);
    let available = line_width.saturating_sub(start).max(1);
    let width = location.length.unwrap_or(1).max(1).min(available);
    let prefix: String = source_line
        .chars()
        .take(start)
        .map(|ch| if ch == '\t' { '\t' } else { ' ' })
        .collect();
    format!("{}{}", prefix, "^".repeat(width))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_underline_mirrors_tabs_and_clamps_column() {
        let tab_loc = DiagnosticLocation {
            file: None,
            line: 1,
            column: 3,
            length: Some(3),
        };
        assert_eq!(primary_underline(&tab_loc, "\t var x = 1;"), "\t ^^^");

        let oob_loc = DiagnosticLocation {
            file: None,
            line: 1,
            column: 999,
            length: Some(5),
        };
        assert_eq!(primary_underline(&oob_loc, "abc"), "   ^");
    }

    #[test]
    fn load_source_line_rejects_line_zero() {
        let path = std::env::temp_dir().join("fol_diag_line_zero_test.fol");
        std::fs::write(&path, "first line\n").expect("write temp source");
        let loc = DiagnosticLocation {
            file: Some(path.to_string_lossy().into_owned()),
            line: 0,
            column: 1,
            length: Some(1),
        };
        assert_eq!(load_source_line(&loc), Err(SourceSnippetError::MissingLine));
        let _ = std::fs::remove_file(&path);
    }
}
