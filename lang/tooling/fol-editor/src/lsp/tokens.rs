//! Semantic tokens of `.fol` documents.

use std::collections::BTreeMap;

use fol_parser::ast::{AstNode, SyntaxOrigin, TypeDefinition};
use fol_resolver::{ReferenceKind, ResolvedProgram, ResolvedSymbol, SymbolKind};

use super::semantic::SemanticSnapshot;

const SEMANTIC_TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "function",
    "parameter",
    "variable",
    "method",
    "interface",
    "typeParameter",
    "label",
    "property",
    "enumMember",
    "macro",
];
const SEMANTIC_TOKEN_MODIFIERS: &[&str] =
    &["mutable", "async", "moved", "borrowed", "foreign", "erased"];

const TOK_TYPE: u32 = 1;
const TOK_METHOD: u32 = 5;
const TOK_ENUM_MEMBER: u32 = 10;

const MOD_MUTABLE: u32 = 1 << 0;
const MOD_MOVED: u32 = 1 << 2;
const MOD_BORROWED: u32 = 1 << 3;
const MOD_FOREIGN: u32 = 1 << 4;
const MOD_ERASED: u32 = 1 << 5;

pub(super) fn semantic_token_types() -> &'static [&'static str] {
    SEMANTIC_TOKEN_TYPES
}

pub(super) fn semantic_token_modifiers() -> &'static [&'static str] {
    SEMANTIC_TOKEN_MODIFIERS
}

/// Tokens by position, each with its length, type and modifiers.
#[derive(Default)]
pub(super) struct Tokens(BTreeMap<(u32, u32), (u32, u32, u32)>);

impl Tokens {
    pub(super) fn add(
        &mut self,
        line: u32,
        start: u32,
        length: u32,
        token_type: u32,
        modifiers: u32,
    ) {
        if length > 0 {
            self.0
                .entry((line, start))
                .or_insert((length, token_type, modifiers));
        }
    }

    fn add_origin(&mut self, origin: &SyntaxOrigin, token_type: u32, modifiers: u32) {
        self.add(
            origin.line.saturating_sub(1) as u32,
            origin.column.saturating_sub(1) as u32,
            origin.length as u32,
            token_type,
            modifiers,
        );
    }

    /// The encoding of the protocol: positions relative to the token before.
    pub(super) fn encode(self) -> Vec<u32> {
        let mut data = Vec::with_capacity(self.0.len() * 5);
        let (mut last_line, mut last_start) = (0, 0);
        for ((line, start), (length, token_type, modifiers)) in self.0 {
            let delta_start = if line == last_line {
                start - last_start
            } else {
                start
            };
            data.extend([line - last_line, delta_start, length, token_type, modifiers]);
            (last_line, last_start) = (line, start);
        }
        data
    }
}

impl SemanticSnapshot {
    /// The tokens of the analyzed file, in columns of `text`.
    pub(super) fn semantic_tokens(&self, text: &str) -> Vec<u32> {
        let (Some((package, program)), Some(path)) =
            (self.current_resolved_package(), self.analyzed_path.as_ref())
        else {
            return Vec::new();
        };
        let typed = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
            .map(|package| &package.program);
        let path_text = path.to_string_lossy();
        let in_file = |origin: &&SyntaxOrigin| origin.file.as_deref() == Some(path_text.as_ref());
        let erased = erased_origins(program);
        let modifiers_at = |symbol: &ResolvedSymbol, origin: &SyntaxOrigin| {
            let moved = typed.is_some_and(|typed| {
                typed
                    .moved_binding_origin_at(
                        symbol.id,
                        path_text.as_ref(),
                        origin.line,
                        origin.column,
                    )
                    .is_some_and(|moved| (moved.line, moved.column) < (origin.line, origin.column))
            });
            symbol_modifiers(program, typed, &erased, symbol) | if moved { MOD_MOVED } else { 0 }
        };
        // Columns that the compiler reports do not count a byte order mark.
        let mark = usize::from(text.starts_with('\u{feff}'));
        let mut tokens = Tokens::default();

        for symbol in program.all_symbols() {
            let Some(origin) = symbol.origin.as_ref().filter(in_file) else {
                continue;
            };
            if symbol.kind == SymbolKind::Parameter && symbol.name == "self" {
                continue;
            }
            if let Some(token_type) = token_type(symbol.kind) {
                tokens.add_origin(origin, token_type, modifiers_at(symbol, origin));
            }
        }

        for reference in program.all_references() {
            let symbol = reference.resolved.and_then(|id| program.symbol(id));
            let origin = reference
                .anchor()
                .and_then(|anchor| program.syntax_index().origin(anchor))
                .filter(in_file);
            let (Some(symbol), Some(origin)) = (symbol, origin) else {
                continue;
            };
            let Some(token_type) = token_type(symbol.kind) else {
                continue;
            };
            let modifiers = modifiers_at(symbol, origin);
            // A value path that resolves to a type names one of its variants.
            let is_variant = token_type == TOK_TYPE
                && matches!(
                    reference.kind,
                    ReferenceKind::QualifiedIdentifier | ReferenceKind::QualifiedFunctionCall
                );
            if !is_variant {
                tokens.add_origin(origin, token_type, modifiers);
                continue;
            }
            tokens.add_origin(origin, TOK_ENUM_MEMBER, modifiers);
            let shift = if origin.line == 1 { mark } else { 0 };
            if let Some((start, length)) = segment_before(text, origin, shift) {
                let line = origin.line.saturating_sub(1) as u32;
                tokens.add(line, start as u32, length as u32, TOK_TYPE, modifiers);
            }
        }

        if let Some(typed) = typed {
            for (syntax_id, symbol_id) in typed.method_call_targets() {
                let origin = program.syntax_index().origin(syntax_id).filter(in_file);
                if let Some(origin) = origin {
                    let modifiers = program.symbol(symbol_id).map_or(0, |symbol| {
                        symbol_modifiers(program, Some(typed), &erased, symbol)
                    });
                    tokens.add_origin(origin, TOK_METHOD, modifiers);
                }
            }
        }

        let masked = crate::source_scan::mask_non_code(text);
        for unit in &program.syntax().source_units {
            if unit.path != path_text {
                continue;
            }
            for item in &unit.items {
                let origin = program.syntax_index().origin(item.node_id);
                if let (Some(origin), true) = (origin, declares_variants(&item.node)) {
                    for (line, start, length) in variant_names(&masked, origin) {
                        tokens.add(line, start, length, TOK_ENUM_MEMBER, 0);
                    }
                }
            }
        }
        for (line, start, length, token_type) in super::asm::inline_asm_tokens(text, program, path)
        {
            tokens.add(line, start, length, token_type, 0);
        }

        if mark > 0 {
            let shifted = tokens.0.into_iter().map(|((line, start), token)| {
                let shift = if line == 0 { mark as u32 } else { 0 };
                ((line, start + shift), token)
            });
            tokens = Tokens(shifted.collect());
        }
        tokens.encode()
    }
}

fn token_type(kind: SymbolKind) -> Option<u32> {
    match kind {
        SymbolKind::ImportAlias => Some(0),
        SymbolKind::Type | SymbolKind::Alias => Some(TOK_TYPE),
        SymbolKind::Routine | SymbolKind::Theorem => Some(2),
        SymbolKind::Parameter => Some(3),
        SymbolKind::GenericParameter => Some(7),
        SymbolKind::ValueBinding
        | SymbolKind::LabelBinding
        | SymbolKind::DestructureBinding
        | SymbolKind::Capture
        | SymbolKind::LoopBinder
        | SymbolKind::RollingBinder
        | SymbolKind::Definition => Some(4),
        SymbolKind::Standard => Some(6),
        SymbolKind::ClauseLabel => Some(8),
        SymbolKind::Segment => None,
    }
}

/// Where the ghost and proof declarations of a program are named.
fn erased_origins(program: &ResolvedProgram) -> Vec<&SyntaxOrigin> {
    program
        .syntax()
        .source_units
        .iter()
        .flat_map(|unit| &unit.items)
        .filter(|item| item.node.is_erased_declaration())
        .filter_map(|item| program.syntax_index().origin(item.node_id))
        .collect()
}

fn symbol_modifiers(
    program: &ResolvedProgram,
    typed: Option<&fol_typecheck::TypedProgram>,
    erased: &[&SyntaxOrigin],
    symbol: &ResolvedSymbol,
) -> u32 {
    let mut bits = 0_u32;
    let is_declaration = matches!(
        symbol.kind,
        SymbolKind::Routine | SymbolKind::Type | SymbolKind::Theorem
    );
    if symbol.kind == SymbolKind::Theorem
        || typed.is_some_and(|typed| typed.is_erased_symbol(symbol.id))
        || is_declaration
            && symbol
                .origin
                .as_ref()
                .is_some_and(|origin| erased.contains(&origin))
    {
        bits |= MOD_ERASED;
    }
    if program.foreign_routine(symbol.id).is_some()
        || program.foreign_handle(symbol.id).is_some()
        || program.foreign_record(symbol.id).is_some()
        || program.foreign_constant(symbol.id).is_some()
    {
        bits |= MOD_FOREIGN;
    }
    let Some(typed) = typed else {
        return bits | if symbol.is_mutable { MOD_MUTABLE } else { 0 };
    };
    if let Some(typed_symbol) = typed.typed_symbol(symbol.id) {
        if typed_symbol.is_mutable {
            bits |= MOD_MUTABLE;
        }
        let declared = typed_symbol
            .declared_type
            .and_then(|type_id| typed.type_table().get(type_id));
        if matches!(declared, Some(fol_typecheck::CheckedType::Borrowed { .. })) {
            bits |= MOD_BORROWED;
        }
    }
    bits
}

/// The name in front of the `::` that stands before `origin`, as a column and
/// a length without the `mark` columns that the compiler does not count.
fn segment_before(text: &str, origin: &SyntaxOrigin, mark: usize) -> Option<(usize, usize)> {
    let line = text.split('\n').nth(origin.line.checked_sub(1)?)?;
    let before: Vec<char> = line
        .chars()
        .skip(mark)
        .take(origin.column.saturating_sub(1))
        .collect();
    let path = before.strip_suffix(&[':', ':'])?;
    let length = path
        .iter()
        .rev()
        .take_while(|ch| ch.is_alphanumeric() || **ch == '_')
        .count();
    (length > 0).then(|| (path.len() - length, length))
}

fn declares_variants(node: &AstNode) -> bool {
    match node {
        AstNode::Commented { node, .. } => declares_variants(node),
        AstNode::TypeDecl { type_def, .. } => matches!(type_def, TypeDefinition::Entry { .. }),
        _ => false,
    }
}

/// The names behind each `con` of the type that is declared at `origin`.
fn variant_names(masked: &str, origin: &SyntaxOrigin) -> Vec<(u32, u32, u32)> {
    let mut names = Vec::new();
    let mut depth = 0usize;
    let mut after_con = false;
    let first_line = origin.line.saturating_sub(1);
    for (line, code) in masked.split('\n').enumerate().skip(first_line) {
        let chars: Vec<char> = code.trim_start_matches('\u{feff}').chars().collect();
        let mut at = if line == first_line {
            origin.column.saturating_sub(1) + origin.length
        } else {
            0
        };
        while at < chars.len() {
            match chars[at] {
                '{' | '[' | '(' => depth += 1,
                '}' | ']' | ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && chars[at] == '}' {
                        return names;
                    }
                }
                ch if ch.is_alphanumeric() || ch == '_' => {
                    let start = at;
                    while at < chars.len() && (chars[at].is_alphanumeric() || chars[at] == '_') {
                        at += 1;
                    }
                    if depth == 1 && after_con {
                        names.push((line as u32, start as u32, (at - start) as u32));
                    }
                    if depth == 1 {
                        after_con = !after_con && chars[start..at] == ['c', 'o', 'n'];
                    }
                    continue;
                }
                _ => {}
            }
            at += 1;
        }
    }
    names
}
