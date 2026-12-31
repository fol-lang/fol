//! The outline of a document and how far each declaration and statement in it
//! reaches, read off the text around the names the compiler found.

use fol_resolver::SymbolKind;

use super::names::{member_sites, Meaning};
use super::semantic::{nest_document_symbols, SemanticSnapshot};
use super::types::LspDocumentSymbol;
use crate::{LspPosition, LspRange};

const CLASS: u8 = 5;
const METHOD: u8 = 6;
const FIELD: u8 = 8;
const ENUM: u8 = 10;
const FUNCTION: u8 = 12;
const CONSTANT: u8 = 14;
const ENUM_MEMBER: u8 = 22;
const STRUCT: u8 = 23;

/// The declaration or statement around the byte `at` of `masked`: from the
/// last `;`, `,`, or open bracket before it to the end of its text.
pub(super) fn statement_around(masked: &str, at: usize) -> (usize, usize) {
    let mut depth = 0usize;
    let mut start = 0;
    for (found, c) in masked[..at].char_indices().rev() {
        match c {
            ')' | ']' => depth += 1,
            '(' | '[' if depth > 0 => depth -= 1,
            ';' | ',' | '(' | '[' | '{' | '}' if depth == 0 => {
                start = found + c.len_utf8();
                break;
            }
            _ => {}
        }
    }
    let start = start + masked[start..at].len() - masked[start..at].trim_start().len();
    let mut depth = 0usize;
    let mut end = masked.len();
    for (found, c) in masked[at..].char_indices() {
        let found = at + found;
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 0 => {
                end = found;
                break;
            }
            ')' | ']' => depth -= 1,
            '}' => {
                depth -= 1;
                // A block can end its statement without a `;`.
                let next = masked[found + 1..].trim_start();
                let goes_on = next.starts_with([';', ',', ')', ']', '}', '.', '|', '=']);
                if depth == 0 && !goes_on {
                    end = found + 1;
                    break;
                }
            }
            ';' if depth == 0 => {
                end = found + 1;
                break;
            }
            ',' if depth == 0 => {
                end = found;
                break;
            }
            _ => {}
        }
    }
    let end = at.max(start + masked[start..end].trim_end().len());
    (start, end)
}

/// What encloses the byte `at`, the narrowest first: for every pair of
/// brackets the statement in it, what is between the brackets, and the
/// brackets themselves.
fn enclosing(masked: &str, at: usize) -> Vec<(usize, usize)> {
    let mut open: Vec<usize> = Vec::new();
    let mut pairs = Vec::new();
    for (found, c) in masked.char_indices() {
        match c {
            '(' | '[' | '{' => open.push(found),
            ')' | ']' | '}' => {
                if let Some(start) = open.pop() {
                    if start < at && at <= found {
                        pairs.push((start, found));
                    }
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    let mut inner = at;
    for (start, end) in pairs {
        found.push(statement_around(masked, inner));
        let content = &masked[start + 1..end];
        let left = start + 1 + content.len() - content.trim_start().len();
        found.push((
            left.min(end),
            left.max(start + 1 + content.trim_end().len()),
        ));
        found.push((start, end + 1));
        inner = start;
    }
    found.push(statement_around(masked, inner));
    found
}

/// The ranges that expanding a selection at `position` goes through.
pub(super) fn enclosing_ranges(text: &str, position: LspPosition) -> Vec<LspRange> {
    let masked = crate::source_scan::mask_non_code(text);
    let at = super::completion_helpers::position_to_offset(text, position);
    let ranges = at.map(|at| enclosing(&masked, at)).unwrap_or_default();
    ranges
        .into_iter()
        .filter(|(start, end)| start < end)
        .map(|(start, end)| range_of(text, start, end))
        .collect()
}

fn position_at(text: &str, offset: usize) -> LspPosition {
    let line = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    LspPosition {
        line: text[..line].matches('\n').count() as u32,
        character: text[line..offset].chars().count() as u32,
    }
}

fn range_of(text: &str, start: usize, end: usize) -> LspRange {
    LspRange {
        start: position_at(text, start),
        end: position_at(text, end),
    }
}

/// Whether the declaration whose name starts at `at` is written with `con`.
pub(super) fn is_constant(masked: &str, at: usize) -> bool {
    let (start, _) = statement_around(masked, at);
    let head = &masked[start..at];
    let keyword = head.split(|c: char| !c.is_alphanumeric()).next();
    keyword == Some("con")
}

impl SemanticSnapshot {
    /// The declarations of the document, each inside the one that holds it.
    pub(super) fn document_symbols_for_current_path(&self) -> Vec<LspDocumentSymbol> {
        let (Some(program), Some(path)) = (self.current_program(), self.analyzed_path.as_ref())
        else {
            return Vec::new();
        };
        let path = path.to_string_lossy();
        let text: &str = &self.document_text;
        let masked = crate::source_scan::mask_non_code(text);
        let mut symbols = Vec::new();
        let mut add = |name: &str, kind: u8, line: u32, column: u32| {
            let place = LspPosition {
                line,
                character: column,
            };
            let at = super::completion_helpers::position_to_offset(text, place);
            let Some(at) = at else {
                return;
            };
            let (start, end) = statement_around(&masked, at);
            let length = name.chars().count() as u32;
            let selection_range = LspRange {
                start: place,
                end: LspPosition {
                    line,
                    character: column + length,
                },
            };
            symbols.push(LspDocumentSymbol {
                name: name.to_string(),
                kind,
                range: range_of(text, start, end),
                selection_range,
                children: Vec::new(),
            });
        };
        for symbol in program.all_symbols() {
            let Some(origin) = symbol.origin.as_ref().filter(|_| symbol.name != "self") else {
                continue;
            };
            if origin.file.as_deref() != Some(path.as_ref()) || symbol.mounted_from.is_some() {
                continue;
            }
            let (line, column) = (origin.line as u32 - 1, origin.column as u32 - 1);
            let place = LspPosition {
                line,
                character: column,
            };
            let at = super::completion_helpers::position_to_offset(text, place);
            let is_constant = at.is_some_and(|at| is_constant(&masked, at));
            let kind = self.outline_kind(symbol, is_constant);
            add(&symbol.name, kind, line, column);
        }
        for (name, meaning, site) in member_sites(self, &path) {
            let Meaning::Member { owner, .. } = meaning else {
                continue;
            };
            let kind = match self.type_kind(owner) {
                ENUM => ENUM_MEMBER,
                _ => FIELD,
            };
            add(&name, kind, site.line, site.column);
        }
        symbols.sort_by(|left, right| {
            let key = |s: &LspDocumentSymbol| {
                let (start, end) = (s.range.start, s.range.end);
                let end = std::cmp::Reverse((end.line, end.character));
                let name = s.selection_range.start;
                (start.line, start.character, end, name.line, name.character)
            };
            key(left).cmp(&key(right)).then(left.name.cmp(&right.name))
        });
        symbols.dedup_by(|left, right| {
            left.name == right.name && left.selection_range == right.selection_range
        });
        nest_document_symbols(symbols)
    }

    fn outline_kind(&self, symbol: &fol_resolver::ResolvedSymbol, is_constant: bool) -> u8 {
        match symbol.kind {
            SymbolKind::Routine if self.is_method(symbol) => METHOD,
            SymbolKind::Routine => FUNCTION,
            SymbolKind::Type => self.type_kind(symbol.id),
            SymbolKind::ValueBinding | SymbolKind::LabelBinding if is_constant => CONSTANT,
            kind => super::completion_helpers::symbol_kind_code(kind),
        }
    }

    fn is_method(&self, symbol: &fol_resolver::ResolvedSymbol) -> bool {
        let Some((package, program)) = self.current_resolved_package() else {
            return false;
        };
        let typed = self.typed_workspace.as_ref();
        let typed = typed.and_then(|typed| typed.package(&package.identity));
        let typed = typed.and_then(|typed| typed.program.typed_symbol(symbol.id));
        let scope = program.scope(symbol.scope).map(|scope| &scope.kind);
        typed.is_some_and(|typed| typed.receiver_type.is_some())
            || matches!(scope, Some(fol_resolver::ScopeKind::StandardDeclaration))
    }

    /// The outline kind of a declared type: a record, an entry, or another.
    fn type_kind(&self, symbol: fol_resolver::SymbolId) -> u8 {
        let shape = self.current_resolved_package().and_then(|(package, _)| {
            let typed = &self
                .typed_workspace
                .as_ref()?
                .package(&package.identity)?
                .program;
            let ty = typed.typed_symbol(symbol)?.declared_type?;
            let ty = super::semantic::peel_ownership_type(typed, ty);
            typed.type_table().get(ty)
        });
        match shape {
            Some(fol_typecheck::CheckedType::Record { .. }) => STRUCT,
            Some(fol_typecheck::CheckedType::Entry { .. }) => ENUM,
            _ => CLASS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{enclosing, statement_around};

    #[test]
    fn a_statement_reaches_from_its_keyword_to_its_end() {
        let text = "fun (Box)get[T](a, b: int): int = { var x = f(a, 1); return x; };\nvar y = 1;";
        let around = |word: &str| {
            let (start, end) = statement_around(text, text.find(word).unwrap());
            &text[start..end]
        };
        assert!(around("get").starts_with("fun (Box)") && around("get").ends_with("};"));
        assert_eq!(around("b: int"), "b: int");
        assert_eq!(around("x = f"), "var x = f(a, 1);");
        assert_eq!(around("y = 1"), "var y = 1;");
    }

    #[test]
    fn a_selection_grows_through_arguments_calls_and_blocks() {
        let text = "fun f(): int = { return g(a, 1); };";
        let at = text.find("a, 1").unwrap();
        let found: Vec<&str> = enclosing(text, at)
            .into_iter()
            .map(|(start, end)| &text[start..end])
            .collect();
        assert_eq!(
            found,
            [
                "a",
                "a, 1",
                "(a, 1)",
                "return g(a, 1);",
                "return g(a, 1);",
                "{ return g(a, 1); }",
                text
            ]
        );
    }
}
