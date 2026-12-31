use crate::{
    EditorDocumentPath, EditorDocumentUri, EditorError, EditorErrorKind, EditorResult, LspPosition,
    LspRange,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorDocument {
    pub uri: EditorDocumentUri,
    pub path: EditorDocumentPath,
    pub version: i32,
    pub text: String,
    line_starts: Vec<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditorDocumentStore {
    documents: BTreeMap<String, EditorDocument>,
}

fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, &byte) in text.as_bytes().iter().enumerate() {
        if byte == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

impl EditorDocument {
    pub fn new(uri: EditorDocumentUri, version: i32, text: String) -> EditorResult<Self> {
        let path = EditorDocumentPath::new(uri.to_file_path()?);
        let line_starts = compute_line_starts(&text);
        Ok(Self {
            uri,
            path,
            version,
            text,
            line_starts,
        })
    }

    pub(crate) fn line_slice(&self, line: u32) -> Option<(usize, &str)> {
        let idx = line as usize;
        let &start = self.line_starts.get(idx)?;
        let raw_end = self
            .line_starts
            .get(idx + 1)
            .map(|&next| next.saturating_sub(1))
            .unwrap_or(self.text.len());
        let slice = self.text.get(start..raw_end)?;
        let trimmed = slice.strip_suffix('\r').unwrap_or(slice);
        Some((start, trimmed))
    }

    pub(crate) fn utf16_position_to_offset_clamped(&self, position: LspPosition) -> Option<usize> {
        let (line_start, line_text) = self.line_slice(position.line)?;
        let byte_in_line =
            crate::positions::utf16_character_to_byte_clamped(line_text, position.character)?;
        Some(line_start + byte_in_line)
    }

    pub(crate) fn rebuild_line_index(&mut self) {
        self.line_starts = compute_line_starts(&self.text);
    }
}

impl EditorDocumentStore {
    pub fn open(&mut self, document: EditorDocument) {
        self.documents
            .insert(document.uri.as_str().to_string(), document);
    }

    pub fn apply_full_change(
        &mut self,
        uri: &EditorDocumentUri,
        version: i32,
        text: String,
    ) -> EditorResult<()> {
        let document = self.documents.get_mut(uri.as_str()).ok_or_else(|| {
            EditorError::new(
                EditorErrorKind::DocumentNotOpen,
                format!("document '{}' is not open", uri.as_str()),
            )
        })?;
        document.version = version;
        document.text = text;
        document.rebuild_line_index();
        Ok(())
    }

    pub fn apply_incremental_change(
        &mut self,
        uri: &EditorDocumentUri,
        version: i32,
        range: LspRange,
        text: String,
    ) -> EditorResult<()> {
        let document = self.documents.get_mut(uri.as_str()).ok_or_else(|| {
            EditorError::new(
                EditorErrorKind::DocumentNotOpen,
                format!("document '{}' is not open", uri.as_str()),
            )
        })?;
        let start = document
            .utf16_position_to_offset_clamped(range.start)
            .ok_or_else(|| {
                EditorError::new(
                    EditorErrorKind::InvalidInput,
                    format!(
                        "invalid incremental change start {}:{} for '{}'",
                        range.start.line,
                        range.start.character,
                        uri.as_str()
                    ),
                )
            })?;
        let end = document
            .utf16_position_to_offset_clamped(range.end)
            .ok_or_else(|| {
                EditorError::new(
                    EditorErrorKind::InvalidInput,
                    format!(
                        "invalid incremental change end {}:{} for '{}'",
                        range.end.line,
                        range.end.character,
                        uri.as_str()
                    ),
                )
            })?;
        if end < start {
            return Err(EditorError::new(
                EditorErrorKind::InvalidInput,
                format!(
                    "incremental change end precedes start for '{}'",
                    uri.as_str()
                ),
            ));
        }

        document.text.replace_range(start..end, &text);
        document.version = version;
        document.rebuild_line_index();
        Ok(())
    }

    pub fn close(&mut self, uri: &EditorDocumentUri) -> Option<EditorDocument> {
        self.documents.remove(uri.as_str())
    }

    pub fn get(&self, uri: &EditorDocumentUri) -> Option<&EditorDocument> {
        self.documents.get(uri.as_str())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &EditorDocument)> {
        self.documents
            .iter()
            .map(|(uri, document)| (uri.as_str(), document))
    }

    pub fn len(&self) -> usize {
        self.documents.len()
    }

    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::{EditorDocument, EditorDocumentStore};
    use crate::{EditorDocumentUri, EditorErrorKind, LspPosition, LspRange};
    use std::path::PathBuf;

    #[test]
    fn document_store_tracks_open_change_and_close() {
        let uri = EditorDocumentUri::from_file_path(PathBuf::from("/tmp/demo.fol")).unwrap();
        let document = EditorDocument::new(uri.clone(), 1, "old".to_string()).unwrap();
        let mut store = EditorDocumentStore::default();

        store.open(document);
        store
            .apply_full_change(&uri, 2, "new".to_string())
            .expect("open documents should update");

        let current = store.get(&uri).unwrap();
        assert_eq!(current.version, 2);
        assert_eq!(current.text, "new");
        assert!(store.close(&uri).is_some());
        assert!(store.is_empty());
    }

    #[test]
    fn document_store_reports_missing_documents_explicitly() {
        let uri = EditorDocumentUri::from_file_path(PathBuf::from("/tmp/demo.fol")).unwrap();
        let mut store = EditorDocumentStore::default();

        let error = store
            .apply_full_change(&uri, 1, "text".to_string())
            .unwrap_err();
        assert_eq!(error.kind, EditorErrorKind::DocumentNotOpen);
    }

    #[test]
    fn document_store_applies_incremental_insertions() {
        let uri = EditorDocumentUri::from_file_path(PathBuf::from("/tmp/demo.fol")).unwrap();
        let document = EditorDocument::new(
            uri.clone(),
            1,
            "fun[] main(): int = {\n    return 0;\n};\n".to_string(),
        )
        .unwrap();
        let mut store = EditorDocumentStore::default();

        store.open(document);
        store
            .apply_incremental_change(
                &uri,
                2,
                LspRange {
                    start: LspPosition {
                        line: 1,
                        character: 11,
                    },
                    end: LspPosition {
                        line: 1,
                        character: 11,
                    },
                },
                "value + ".to_string(),
            )
            .unwrap();

        let current = store.get(&uri).unwrap();
        assert_eq!(current.version, 2);
        assert_eq!(
            current.text,
            "fun[] main(): int = {\n    return value + 0;\n};\n"
        );
    }

    #[test]
    fn document_store_applies_incremental_changes_at_utf16_positions() {
        let uri = EditorDocumentUri::from_file_path(PathBuf::from("/tmp/astral.fol")).unwrap();
        let document = EditorDocument::new(uri.clone(), 1, "a😀b".to_string()).unwrap();
        let mut store = EditorDocumentStore::default();
        store.open(document);

        store
            .apply_incremental_change(
                &uri,
                2,
                LspRange {
                    start: LspPosition {
                        line: 0,
                        character: 3,
                    },
                    end: LspPosition {
                        line: 0,
                        character: 4,
                    },
                },
                "c".to_string(),
            )
            .unwrap();

        assert_eq!(store.get(&uri).unwrap().text, "a😀c");
    }

    #[test]
    fn document_store_rejects_positions_inside_surrogate_pairs() {
        let uri = EditorDocumentUri::from_file_path(PathBuf::from("/tmp/astral.fol")).unwrap();
        let document = EditorDocument::new(uri.clone(), 1, "😀".to_string()).unwrap();
        let mut store = EditorDocumentStore::default();
        store.open(document);

        let error = store
            .apply_incremental_change(
                &uri,
                2,
                LspRange {
                    start: LspPosition {
                        line: 0,
                        character: 1,
                    },
                    end: LspPosition {
                        line: 0,
                        character: 1,
                    },
                },
                "x".to_string(),
            )
            .unwrap_err();

        assert_eq!(error.kind, EditorErrorKind::InvalidInput);
    }

    #[test]
    fn document_store_applies_incremental_replacements_across_lines() {
        let uri = EditorDocumentUri::from_file_path(PathBuf::from("/tmp/demo.fol")).unwrap();
        let document = EditorDocument::new(
            uri.clone(),
            1,
            "fun[] main(): int = {\n    var value: int = 7;\n    return value;\n};\n".to_string(),
        )
        .unwrap();
        let mut store = EditorDocumentStore::default();

        store.open(document);
        store
            .apply_incremental_change(
                &uri,
                2,
                LspRange {
                    start: LspPosition {
                        line: 1,
                        character: 4,
                    },
                    end: LspPosition {
                        line: 2,
                        character: 16,
                    },
                },
                "return 9".to_string(),
            )
            .unwrap();

        assert_eq!(
            store.get(&uri).unwrap().text,
            "fun[] main(): int = {\n    return 9;\n};\n"
        );
    }

    #[test]
    fn document_store_rejects_invalid_incremental_ranges() {
        let uri = EditorDocumentUri::from_file_path(PathBuf::from("/tmp/demo.fol")).unwrap();
        let document =
            EditorDocument::new(uri.clone(), 1, "fun[] main(): int = 0\n".to_string()).unwrap();
        let mut store = EditorDocumentStore::default();

        store.open(document);
        let error = store
            .apply_incremental_change(
                &uri,
                2,
                LspRange {
                    start: LspPosition {
                        line: 10,
                        character: 0,
                    },
                    end: LspPosition {
                        line: 10,
                        character: 1,
                    },
                },
                "x".to_string(),
            )
            .unwrap_err();

        assert_eq!(error.kind, EditorErrorKind::InvalidInput);
    }
}
