//! The bundled standard library as its source declares it, for the modules
//! that the open package does not use yet and so were never analyzed.

use std::path::{Path, PathBuf};

use fol_parser::ast::{AstNode, ParsedDeclVisibility, SyntaxIndex};

use super::semantic::{signature_help_from_detail, SemanticSnapshot};
use super::types::{EditorCompletionItem, LspSignatureHelp};

/// One exported declaration of a library module.
struct Declared {
    name: String,
    kind: u8,
    /// The head as written: `pad_int(value: int, width: int): str`.
    head: String,
}

impl SemanticSnapshot {
    /// The folder of the module `qualifier`, such as `std::io`, when its first
    /// part is an alias of the bundled library.
    fn library_folder(&self, qualifier: &str) -> Option<PathBuf> {
        let (alias, module) = qualifier.split_once("::")?;
        let aliases = &self.active_internal_standard_aliases;
        if !aliases.iter().any(|known| known == alias) {
            return None;
        }
        let root = match &self.std_root {
            Some(root) => root.clone(),
            None => fol_package::available_bundled_std_root()?,
        };
        let folder = module.split("::").fold(root, |at, part| at.join(part));
        folder.is_dir().then_some(folder)
    }

    pub(super) fn library_completion_items(
        &self,
        qualifier: &str,
    ) -> Option<Vec<EditorCompletionItem>> {
        let folder = self.library_folder(qualifier)?;
        let items = declarations_in(&folder)
            .into_iter()
            .map(|declared| EditorCompletionItem {
                label: declared.name,
                kind: declared.kind,
                detail: Some(declared.head),
                insert_text: None,
            });
        Some(items.collect())
    }

    pub(super) fn library_signature_help(
        &self,
        qualifier: &str,
        name: &str,
        active_parameter: usize,
    ) -> Option<LspSignatureHelp> {
        let folder = self.library_folder(qualifier)?;
        let key = fol_types::canonical_identifier_key(name);
        let mut declared = declarations_in(&folder).into_iter();
        let routine = declared.find(|declared| {
            declared.kind == 3 && fol_types::canonical_identifier_key(&declared.name) == key
        })?;
        signature_help_from_detail(&routine.name, &routine.head, active_parameter)
    }
}

fn declarations_in(folder: &Path) -> Vec<Declared> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut files: Vec<PathBuf> = entries
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "fol"))
        .collect();
    files.sort();
    let mut found = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let parsed = super::analysis::parse_single_file_package(&file, &text);
        let Ok(Ok(package)) = parsed else {
            continue;
        };
        let masked = crate::source_scan::mask_non_code(&text);
        for item in package.source_units.iter().flat_map(|unit| &unit.items) {
            if item.declaration_visibility() == Some(ParsedDeclVisibility::Exported) {
                found.extend(declared(&item.node, &package.syntax_index, &text, &masked));
            }
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

fn declared(node: &AstNode, syntax: &SyntaxIndex, text: &str, masked: &str) -> Option<Declared> {
    let (name, kind) = match node {
        AstNode::Commented { node, .. } => return declared(node, syntax, text, masked),
        AstNode::FunDecl {
            name,
            receiver_type: None,
            ..
        }
        | AstNode::ProDecl {
            name,
            receiver_type: None,
            ..
        }
        | AstNode::LogDecl { name, .. }
        | AstNode::AsmDecl { name, .. } => (name, 3),
        AstNode::TypeDecl { name, .. } | AstNode::AliasDecl { name, .. } => (name, 22),
        AstNode::StdDecl { name, .. } => (name, 12),
        AstNode::VarDecl { name, .. } | AstNode::LabDecl { name, .. } => (name, 6),
        _ => return None,
    };
    let origin = syntax.origin(node.syntax_id()?)?;
    let start = super::semantic::offset_for_origin(text, origin)?;
    let end = head_end(masked, start);
    let head = text[start..end].split_whitespace().collect::<Vec<_>>();
    Some(Declared {
        name: name.clone(),
        kind,
        head: head.join(" "),
    })
}

/// Where the head of the declaration at `start` ends: before its body or value.
fn head_end(masked: &str, start: usize) -> usize {
    let mut depth = 0usize;
    for (at, c) in masked[start..].char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            '=' | '{' | ';' if depth == 0 => return start + at,
            _ => {}
        }
    }
    masked.len()
}
