//! Parsing the source files of a package apart from each other.

use super::{AstParser, ParseError, ParsedPackage, SyntaxIndex};
use fol_diagnostics::{Diagnostic, ToDiagnostic};
use fol_lexer::lexer::stage3::Elements;
use fol_stream::{FileStream, Source};

/// Parses loaded sources into one package, sharing them among threads.
/// The ids of a file's nodes depend on its place in `sources` and on its own
/// text only.
pub fn parse_sources(sources: Vec<Source>) -> Result<ParsedPackage, Vec<Diagnostic>> {
    let numbered = sources.into_iter().enumerate().collect();
    let parsed = fol_stack::map_parallel(numbered, |(unit, source)| parse_source(unit, source));

    let mut package = String::new();
    let mut source_units = Vec::with_capacity(parsed.len());
    let mut indexes = Vec::with_capacity(parsed.len());
    let mut errors = Vec::new();
    for (at, (part, found)) in parsed.into_iter().enumerate() {
        if at == 0 {
            package = part.package;
        }
        source_units.extend(part.source_units);
        indexes.push(part.syntax_index);
        errors.extend(found.iter().map(ParseError::to_diagnostic));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(ParsedPackage {
        package,
        source_units,
        syntax_index: SyntaxIndex::from_units(indexes),
    })
}

fn parse_source(unit: usize, source: Source) -> (ParsedPackage, Vec<ParseError>) {
    let mut stream =
        FileStream::from_preloaded(vec![source]).expect("a stream of one source is not empty");
    let mut tokens = Elements::init(&mut stream);
    AstParser::new().parse_unit(unit, &mut tokens)
}

#[cfg(test)]
mod tests {
    use super::parse_sources;
    use fol_stream::Source;

    fn source(name: &str, data: &str) -> Source {
        Source {
            call: name.to_string(),
            path: format!("/pkg/{name}.fol"),
            data: data.to_string(),
            namespace: "pkg".to_string(),
            package: "pkg".to_string(),
        }
    }

    #[test]
    fn an_edit_moves_no_id_of_another_file() {
        let last = source("c", "fun[] last(x: int): int = { return x + 1; };");
        let before = parse_sources(vec![
            source("a", "fun[] one(): int = { return 1; };"),
            last.clone(),
        ])
        .expect("both files parse");
        let after = parse_sources(vec![
            source("a", "var x: int = 4;\nfun[] one(): int = { return x; };"),
            last,
        ])
        .expect("both files parse");
        assert_eq!(before.source_units[1], after.source_units[1]);

        let entry = &after.source_units[1].items[0];
        let origin = after.syntax_index.origin(entry.node_id).unwrap();
        assert_eq!(origin.file.as_deref(), Some("/pkg/c.fol"));
        assert_eq!(after.syntax_index.iter().count(), after.syntax_index.len());
        for (id, origin) in after.syntax_index.iter() {
            assert_eq!(after.syntax_index.origin(id), Some(origin));
        }
    }

    #[test]
    fn errors_come_in_file_order() {
        let errors = parse_sources(vec![
            source("a", "fun[] one(: int = { return 1; };"),
            source("b", "fun[] two(): int = { return 2; };"),
            source("c", "return 3;"),
        ])
        .expect_err("two files are wrong");
        let files: Vec<_> = errors
            .iter()
            .filter_map(|error| error.primary_location()?.file.clone())
            .collect();
        assert!(files.starts_with(&["/pkg/a.fol".to_string()]));
        assert_eq!(files.last().unwrap(), "/pkg/c.fol");
    }
}
