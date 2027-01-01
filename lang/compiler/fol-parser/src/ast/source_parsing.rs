//! Parsing the source files of a package apart from each other.

use super::{AstNode, AstParser, ParseError, ParsedPackage, SyntaxIndex, SyntaxNodeId};
use crate::outline::{hash_of, outline, BodyFacts, BodyPlan, SeenSource, SourceKey, SourceOutline};
use fol_diagnostics::{Diagnostic, ToDiagnostic};
use fol_lexer::lexer::stage3::Elements;
use fol_stream::{FileStream, Gap, Source};
use std::collections::HashMap;
use std::sync::Arc;

/// Parses loaded sources into one package, sharing them among threads.
/// The ids of a file's nodes depend on its place in `sources` and on its own
/// text only.
pub fn parse_sources(sources: Vec<Source>) -> Result<ParsedPackage, Vec<Diagnostic>> {
    parse_planned_sources(sources, None)
}

/// Parses sources as `parse_sources` does, without the bodies that `plan`
/// leaves out, and notes each source there.
pub fn parse_planned_sources(
    sources: Vec<Source>,
    plan: Option<&BodyPlan>,
) -> Result<ParsedPackage, Vec<Diagnostic>> {
    let numbered = sources.into_iter().enumerate().collect();
    let parsed = fol_stack::map_parallel(numbered, |(unit, source)| match plan {
        Some(plan) => parse_planned_source(unit, source, plan),
        None => parse_source(unit, source),
    });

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

fn parse_planned_source(
    unit: usize,
    source: Source,
    plan: &BodyPlan,
) -> (ParsedPackage, Vec<ParseError>) {
    let key = SourceKey::of(&source);
    let text = hash_of(source.data.as_bytes());
    let planned = plan.source(&key, text);
    let seen = planned.map_or_else(
        || SeenSource {
            outline: outline(&source.characters()).map(Arc::new),
            key: key.clone(),
            text,
        },
        |plan| plan.source.clone(),
    );
    let left_out = planned
        .zip(seen.outline.as_ref())
        .map(|(plan, outline)| Shortened::new(outline, &plan.left_out));
    plan.note(seen);
    if let Some(short) = left_out.filter(|short| !short.gaps.is_empty()) {
        let mut stream =
            FileStream::with_gaps(source.clone(), source.characters(), short.gaps.clone());
        let mut tokens = Elements::init(&mut stream);
        let (mut package, errors) = AstParser::new().parse_unit(unit, &mut tokens);
        if errors.is_empty() && short.mark(&mut package) {
            return (package, errors);
        }
    }
    parse_source(unit, source)
}

/// The bodies that a source is parsed without.
struct Shortened {
    gaps: Vec<Gap>,
    /// What to note for the routine whose name stands in a row and a column.
    facts: HashMap<(usize, usize), BodyFacts>,
}

impl Shortened {
    fn new(outline: &SourceOutline, left_out: &HashMap<usize, BodyFacts>) -> Self {
        let mut short = Self {
            gaps: Vec::with_capacity(left_out.len()),
            facts: HashMap::with_capacity(left_out.len()),
        };
        for (at, decl) in outline.decls.iter().enumerate() {
            let (Some(body), Some(name), Some(facts)) =
                (decl.body, decl.name_place, left_out.get(&at))
            else {
                continue;
            };
            short.gaps.push(Gap {
                start: body.start.at,
                end: body.end.at,
                row: body.end.row,
                col: body.end.col,
            });
            short.facts.insert((name.row, name.col), facts.clone());
        }
        short
    }

    /// Notes in `package` which routines lack their bodies. False when some of
    /// them were not found.
    fn mark(mut self, package: &mut ParsedPackage) -> bool {
        let ids: Vec<SyntaxNodeId> = package
            .source_units
            .iter()
            .flat_map(|unit| &unit.items)
            .filter(|item| is_empty_routine(&item.node))
            .map(|item| item.node_id)
            .collect();
        for id in ids {
            let origin = package.syntax_index.origin(id);
            let place = origin.map(|origin| (origin.line, origin.column));
            if let Some(facts) = place.and_then(|place| self.facts.remove(&place)) {
                package.syntax_index.leave_out(id, facts);
            }
        }
        self.facts.is_empty()
    }
}

fn is_empty_routine(node: &AstNode) -> bool {
    match node {
        AstNode::Commented { node, .. } => is_empty_routine(node),
        AstNode::FunDecl { body, .. } | AstNode::ProDecl { body, .. } => body.is_empty(),
        _ => false,
    }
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
