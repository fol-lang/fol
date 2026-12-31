//! Clause labels of `log` declarations, written as `relation::label`.

use fol_parser::ast::SyntaxOrigin;
use fol_resolver::SymbolKind;

use super::semantic::SemanticSnapshot;
use crate::{location_to_range, EditorDocumentUri, LspLocation, LspPosition};

impl SemanticSnapshot {
    /// Where the clause is declared that the last segment of the path at
    /// `position` names, such as `zero` in `app even::zero;`.
    pub(super) fn clause_definition_at(
        &self,
        text: &str,
        position: LspPosition,
    ) -> Option<LspLocation> {
        let masked = crate::source_scan::mask_non_code(text);
        let line = masked.split('\n').nth(position.line as usize)?;
        let (start, _, label) = super::word_span_at_position(line, position.character)?;
        let before: String = line.chars().take(start).collect();
        let path = before.strip_suffix("::")?;
        let relation = path
            .rsplit(|ch: char| !ch.is_alphanumeric() && ch != '_')
            .next()
            .filter(|name| !name.is_empty())?;
        let relation_position = LspPosition {
            line: position.line,
            character: path.chars().count().checked_sub(1)? as u32,
        };

        let program = self.current_program()?;
        let relation_origin = self
            .reference_at(relation_position)
            .and_then(|reference| program.symbol(reference.resolved?))
            .or_else(|| {
                program
                    .all_symbols()
                    .find(|symbol| symbol.kind == SymbolKind::Routine && symbol.name == relation)
            })?
            .origin
            .clone()?;
        let place = |origin: &SyntaxOrigin| (origin.line, origin.column);
        let origin = self
            .resolved_workspace
            .as_ref()?
            .packages()
            .find_map(|package| {
                let in_file = || {
                    package.program.all_symbols().filter_map(|symbol| {
                        let origin = symbol.origin.as_ref()?;
                        (origin.file == relation_origin.file).then_some((symbol.kind, origin))
                    })
                };
                let labels = package.program.all_symbols().filter(|symbol| {
                    symbol.kind == SymbolKind::ClauseLabel && symbol.name == label
                });
                labels
                    .filter_map(|symbol| symbol.origin.as_ref())
                    .find(|origin| {
                        let owner = in_file()
                            .filter(|(kind, _)| {
                                matches!(
                                    kind,
                                    SymbolKind::Routine | SymbolKind::Theorem | SymbolKind::Type
                                )
                            })
                            .map(|(_, declared)| place(declared))
                            .filter(|declared| *declared < place(origin))
                            .max();
                        origin.file == relation_origin.file
                            && owner == Some(place(&relation_origin))
                    })
            })?;

        let file = self.map_analyzed_file_to_source(origin.file.as_deref()?);
        let uri = EditorDocumentUri::from_file_path(std::path::PathBuf::from(&file)).ok()?;
        Some(LspLocation {
            uri: uri.as_str().to_string(),
            range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                file: Some(file),
                line: origin.line,
                column: origin.column,
                length: Some(origin.length),
            }),
        })
    }
}
