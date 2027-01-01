use crate::{EditorDocument, LspCompletionContext, LspPosition};

use super::types::EditorCompletionItem;
use fol_parser::ast::Promise;

pub(super) const FALLBACK_ROUTINE_PREFIXES: &[&str] = &[
    "fun[] ", "fun[", "fun ", "log[] ", "log[", "log ", "pro[] ", "pro[", "pro ",
];
pub(super) const FALLBACK_TYPE_PREFIXES: &[&str] = &["typ[] ", "typ[", "typ "];
pub(super) const FALLBACK_ALIAS_PREFIXES: &[&str] = &["ali[] ", "ali[", "ali "];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompletionContext {
    Plain,
    PipeStage,
    TypePosition,
    ParameterOption {
        allow_borrow: bool,
        allow_mut: bool,
    },
    /// Between the option brackets of a routine, with the words that fit there.
    RoutineOption {
        words: Vec<&'static str>,
    },
    PointerTypePosition {
        allow_shared: bool,
    },
    ChannelElementTypePosition,
    NestedTypePosition {
        forbid_channel: bool,
    },
    OwnedTypePosition {
        forbid_channel: bool,
    },
    BracketAccess {
        receiver: String,
    },
    HeapBinding,
    QualifiedPath {
        qualifier: String,
    },
    DotTrigger {
        receiver: Option<String>,
    },
    /// Inside a `prf { }` block: a tactic name, or a tactic's arguments.
    ProofTactic {
        name_position: bool,
    },
}

pub(crate) fn completion_context(
    document: &EditorDocument,
    position: LspPosition,
) -> CompletionContext {
    let Some(offset) = position_to_offset(&document.text, position) else {
        return CompletionContext::Plain;
    };
    let source_scan = crate::source_scan::scan_source(&document.text[..offset]);
    if source_scan.terminal_protected {
        return CompletionContext::Plain;
    }
    let prefix = source_scan.masked_code.as_str();
    let line_prefix = prefix
        .rsplit_once('\n')
        .map(|(_, tail)| tail)
        .unwrap_or(prefix);
    let trimmed = line_prefix.trim_end();

    if trimmed.ends_with('@') {
        let at_offset = prefix.trim_end().len().saturating_sub(1);
        if at_sign_starts_owned_type(prefix, at_offset) {
            return CompletionContext::OwnedTypePosition {
                forbid_channel: true,
            };
        }
        return CompletionContext::HeapBinding;
    }

    if trimmed.rsplit_once('|').is_some_and(|(left, stage)| {
        !left.ends_with('|')
            && stage
                .trim_start()
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    }) {
        return CompletionContext::PipeStage;
    }

    if trimmed.ends_with('.') {
        return CompletionContext::DotTrigger {
            receiver: trailing_dot_receiver(trimmed),
        };
    }

    if let Some(receiver) = partial_dot_member_receiver(trimmed) {
        return CompletionContext::DotTrigger {
            receiver: Some(receiver),
        };
    }

    if is_partial_dot_intrinsic(trimmed) {
        return CompletionContext::DotTrigger { receiver: None };
    }

    if let Some((qualifier, tail)) = trimmed.rsplit_once("::") {
        if tail
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            let qualifier = qualifier
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
                .next()
                .unwrap_or("")
                .trim_matches(':')
                .to_string();
            if !qualifier.is_empty() {
                return CompletionContext::QualifiedPath { qualifier };
            }
        }
    }

    if let Some(words) = open_routine_options(prefix) {
        return CompletionContext::RoutineOption { words };
    }

    if let Some((receiver, receiver_start, open, type_ancestor_forbids_channel)) =
        trailing_bracket_receiver(prefix)
    {
        if is_routine_parameter_bracket(prefix, receiver_start) {
            let options = &prefix[open + 1..];
            let has_borrow = options
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|option| option == "bor");
            let has_mut = options
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|option| option == "mut");
            return CompletionContext::ParameterOption {
                allow_borrow: !has_borrow,
                allow_mut: !has_mut,
            };
        }
        match receiver.as_str() {
            "ptr" => {
                let tail = &prefix[open + 1..];
                return CompletionContext::PointerTypePosition {
                    allow_shared: !tail.contains(',')
                        && !tail
                            .split(|ch: char| !ch.is_ascii_alphanumeric())
                            .any(|part| part == "shared"),
                };
            }
            "chn" => return CompletionContext::ChannelElementTypePosition,
            _ if type_ancestor_forbids_channel => {
                return CompletionContext::NestedTypePosition {
                    forbid_channel: true,
                };
            }
            _ if bracket_receiver_is_in_type_position(prefix, receiver_start) => {
                return CompletionContext::NestedTypePosition {
                    forbid_channel: false,
                };
            }
            _ => return CompletionContext::BracketAccess { receiver },
        }
    }

    if let Some(name_position) = proof_tactic_position(prefix) {
        return CompletionContext::ProofTactic { name_position };
    }

    if !is_inside_log_clause_body(prefix)
        && line_prefix
            .rsplit_once(':')
            .map(|(head, tail)| (head.trim(), tail.trim()))
            .is_some_and(|(head, tail)| {
                !head.ends_with(':')
                    && tail
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == ':')
            })
    {
        return CompletionContext::TypePosition;
    }

    CompletionContext::Plain
}

/// For a masked code prefix that ends inside a `prf { }` block (or a tactic
/// arm block nested in one): `Some(true)` when the cursor is on a tactic
/// name, `Some(false)` when it is in a tactic's arguments.
fn proof_tactic_position(prefix: &str) -> Option<bool> {
    let mut braces: Vec<bool> = Vec::new();
    let mut tactic_start = 0;
    for (index, ch) in prefix.char_indices() {
        match ch {
            '{' => {
                let before = prefix[..index].trim_end();
                let opens_proof = before.strip_suffix("prf").is_some_and(|head| {
                    !head
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                });
                braces.push(opens_proof || braces.last().copied().unwrap_or(false));
                tactic_start = index + 1;
            }
            '}' => {
                braces.pop();
                tactic_start = index + 1;
            }
            ';' => tactic_start = index + 1,
            _ => {}
        }
    }
    if !braces.last().copied().unwrap_or(false) {
        return None;
    }
    let mut current = prefix[tactic_start..].trim_start();
    if current.starts_with("is ") {
        match current.split_once("->") {
            Some((_, body)) => current = body.trim_start(),
            None => return Some(false),
        }
    }
    Some(
        current
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_'),
    )
}

fn trailing_dot_receiver(line_prefix: &str) -> Option<String> {
    let before_dot = line_prefix.strip_suffix('.')?;
    if before_dot
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace)
    {
        return None;
    }
    let bytes = before_dot.as_bytes();
    let mut i = bytes.len();
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    while i > 0 {
        let ch = before_dot[..i].chars().next_back()?;
        let ch_len = ch.len_utf8();
        match ch {
            ')' => {
                paren_depth += 1;
                i -= ch_len;
            }
            '(' => {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
                i -= ch_len;
            }
            ']' => {
                bracket_depth += 1;
                i -= ch_len;
            }
            '[' => {
                if bracket_depth == 0 {
                    break;
                }
                bracket_depth -= 1;
                i -= ch_len;
            }
            _ if paren_depth > 0 || bracket_depth > 0 => {
                i -= ch_len;
            }
            _ if ch.is_alphanumeric() || ch == '_' || ch == '.' || ch == ':' => {
                i -= ch_len;
            }
            _ => break,
        }
    }
    if paren_depth != 0 || bracket_depth != 0 {
        return None;
    }
    let receiver = before_dot[i..].trim_matches('.');
    if receiver.is_empty() || receiver.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(receiver.to_string())
}

fn partial_dot_member_receiver(line_prefix: &str) -> Option<String> {
    let last_char = line_prefix.chars().next_back()?;
    if !(last_char.is_ascii_alphanumeric() || last_char == '_') {
        return None;
    }
    let partial_start = line_prefix
        .char_indices()
        .rev()
        .find(|(_, ch)| !(ch.is_ascii_alphanumeric() || *ch == '_'))
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    let prefix_before_partial = &line_prefix[..partial_start];
    if !prefix_before_partial.ends_with('.') {
        return None;
    }
    trailing_dot_receiver(prefix_before_partial)
}

fn is_partial_dot_intrinsic(line_prefix: &str) -> bool {
    let Some(last_char) = line_prefix.chars().next_back() else {
        return false;
    };
    if !(last_char.is_ascii_alphanumeric() || last_char == '_') {
        return false;
    }
    let partial_start = line_prefix
        .char_indices()
        .rev()
        .find(|(_, ch)| !(ch.is_ascii_alphanumeric() || *ch == '_'))
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    let Some(before_dot) = line_prefix[..partial_start].strip_suffix('.') else {
        return false;
    };
    before_dot.chars().next_back().is_none_or(|ch| {
        ch.is_whitespace()
            || matches!(
                ch,
                '(' | '['
                    | '{'
                    | ','
                    | ';'
                    | '='
                    | ':'
                    | '+'
                    | '-'
                    | '*'
                    | '/'
                    | '!'
                    | '?'
                    | '|'
                    | '&'
            )
    })
}

fn is_inside_log_clause_body(prefix: &str) -> bool {
    let mut stack: Vec<bool> = Vec::new();
    let mut last_decl_is_log = false;
    let mut ident = String::new();
    for ch in prefix.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            ident.push(ch);
            continue;
        }
        if !ident.is_empty() {
            match ident.as_str() {
                "log" => last_decl_is_log = true,
                "fun" | "pro" | "typ" | "ali" | "std" | "seg" | "thm" => last_decl_is_log = false,
                _ => {}
            }
            ident.clear();
        }
        match ch {
            '{' => {
                let inherited = stack.last().copied().unwrap_or(false);
                stack.push(inherited || last_decl_is_log);
                last_decl_is_log = false;
            }
            '}' => {
                stack.pop();
            }
            ';' => last_decl_is_log = false,
            _ => {}
        }
    }
    stack.last().copied().unwrap_or(false)
}

/// The words that the option brackets of a `fun`, `pro` or `asm` still take,
/// when `prefix` ends inside of them at the start of an option.
pub(super) fn open_routine_options(prefix: &str) -> Option<Vec<&'static str>> {
    let mut opens = Vec::new();
    for (index, ch) in prefix.char_indices() {
        match ch {
            '[' | '(' | '{' => opens.push(index),
            ']' | ')' | '}' => {
                let _ = opens.pop();
            }
            _ => {}
        }
    }
    let open = *opens.last()?;
    let head = prefix[..open].trim_end();
    let is_name = |ch: char| ch.is_alphanumeric() || ch == '_';
    let words: &[&str] = match head.rsplit(|ch| !is_name(ch)).next()? {
        _ if !prefix[open..].starts_with('[') => return None,
        "fun" => &["exp", "hid", "mut", "itr", "gho", "dec", "req", "ens"],
        "pro" => &["exp", "hid", "mut", "itr", "req", "ens"],
        "asm" => &[
            "exp",
            "hid",
            "inline",
            "allow_unsaved",
            "abi",
            "req",
            "ens",
            "x86_64",
            "aarch64",
            "riscv64",
        ],
        _ => return None,
    };

    // The options before this one, without what is nested in their values.
    let mut depth = 0i32;
    let options: Vec<&str> = prefix[open + 1..]
        .split(|ch: char| {
            depth += i32::from(matches!(ch, '[' | '(' | '{'));
            depth -= i32::from(matches!(ch, ']' | ')' | '}'));
            depth == 0 && matches!(ch, ',' | ';')
        })
        .map(str::trim)
        .collect();
    let (current, before) = options.split_last()?;
    if !current.chars().all(is_name) {
        return None;
    }
    let taken: Vec<&str> = before
        .iter()
        .filter_map(|option| option.split('=').next())
        .map(str::trim)
        .collect();
    let is_promise = |word: &str| Promise::of_word(word).is_some();
    let is_ghost = taken.contains(&"gho");
    let promises = taken.iter().any(|word| is_promise(word));
    Some(
        words
            .iter()
            .copied()
            .chain(Promise::ALL.map(Promise::word))
            .filter(|word| !taken.contains(word))
            .filter(|word| !(is_ghost && is_promise(word) || promises && *word == "gho"))
            .collect(),
    )
}

fn trailing_bracket_receiver(prefix: &str) -> Option<(String, usize, usize, bool)> {
    let mut opens = Vec::new();
    for (index, ch) in prefix.char_indices() {
        match ch {
            '[' => opens.push(index),
            ']' => {
                let _ = opens.pop();
            }
            _ => {}
        }
    }
    let open = *opens.last()?;
    let tail = &prefix[open + 1..];
    if !tail.chars().all(|ch| {
        ch.is_ascii_alphanumeric()
            || matches!(ch, '_' | ',' | ':' | '@' | '?' | '[' | ']')
            || ch.is_whitespace()
    }) {
        return None;
    }

    let before_open = &prefix[..open];
    let receiver_end = before_open.trim_end().len();
    let receiver_start = before_open[..receiver_end]
        .char_indices()
        .rev()
        .find(|(_, ch)| !(ch.is_ascii_alphanumeric() || *ch == '_'))
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    let receiver = before_open[receiver_start..receiver_end].to_string();
    if receiver.is_empty() {
        return None;
    }
    let type_ancestor_forbids_channel = opens[..opens.len().saturating_sub(1)]
        .iter()
        .filter_map(|open| bracket_receiver_before(prefix, *open).map(|(name, _)| name))
        .any(|name| matches!(name.as_str(), "ptr" | "chn"));
    Some((
        receiver,
        receiver_start,
        open,
        type_ancestor_forbids_channel,
    ))
}

fn bracket_receiver_before(prefix: &str, open: usize) -> Option<(String, usize)> {
    let before_open = &prefix[..open];
    let receiver_end = before_open.trim_end().len();
    let receiver_start = before_open[..receiver_end]
        .char_indices()
        .rev()
        .find(|(_, ch)| !(ch.is_ascii_alphanumeric() || *ch == '_'))
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    let receiver = before_open[receiver_start..receiver_end].to_string();
    (!receiver.is_empty()).then_some((receiver, receiver_start))
}

fn bracket_receiver_is_in_type_position(prefix: &str, receiver_start: usize) -> bool {
    let before_receiver = prefix[..receiver_start].trim_end();
    if before_receiver
        .chars()
        .next_back()
        .is_some_and(|ch| matches!(ch, ':' | '@' | '?' | '[' | ','))
    {
        return true;
    }
    before_receiver
        .rsplit_once('=')
        .is_some_and(|(head, tail)| {
            tail.trim().is_empty()
                && head
                    .split(|ch: char| !ch.is_ascii_alphanumeric())
                    .any(|word| matches!(word, "ali" | "typ"))
        })
}

fn at_sign_starts_owned_type(prefix: &str, at_offset: usize) -> bool {
    let before = prefix[..at_offset].trim_end();
    if before
        .chars()
        .next_back()
        .is_some_and(|ch| matches!(ch, ':' | '[' | ',' | '?' | '@'))
    {
        return true;
    }
    if before
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .next_back()
        .is_some_and(|word| word == "opt")
    {
        return true;
    }
    before.rsplit_once('=').is_some_and(|(head, tail)| {
        tail.trim().is_empty()
            && head
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|word| matches!(word, "ali" | "typ"))
    })
}

fn is_routine_parameter_bracket(prefix: &str, receiver_start: usize) -> bool {
    let before_receiver = &prefix[..receiver_start];
    let Some(parameter_open) = last_unclosed_round_bracket(before_receiver) else {
        return false;
    };
    let parameter_prefix = &before_receiver[parameter_open + 1..];
    let current_parameter = parameter_prefix
        .rsplit([',', ';'])
        .next()
        .unwrap_or(parameter_prefix);
    if current_parameter.contains(':') || current_parameter.contains('=') {
        return false;
    }
    let header_prefix = &before_receiver[..parameter_open];
    let header_start = header_prefix
        .rfind([';', '{', '}'])
        .map_or(0, |index| index + 1);
    header_prefix[header_start..]
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .any(|token| matches!(token, "fun" | "pro" | "log"))
}

fn last_unclosed_round_bracket(text: &str) -> Option<usize> {
    let mut closed = 0usize;
    for (index, ch) in text.char_indices().rev() {
        match ch {
            ')' => closed += 1,
            '(' if closed == 0 => return Some(index),
            '(' => closed -= 1,
            _ => {}
        }
    }
    None
}

pub(crate) fn completion_context_with_lsp(
    document: &EditorDocument,
    position: LspPosition,
    context: Option<&LspCompletionContext>,
) -> CompletionContext {
    if completion_cursor_is_protected(document, position) {
        return CompletionContext::Plain;
    }
    if let Some(context) = context {
        if context.trigger_character.as_deref() == Some(".") {
            return match completion_context(document, position) {
                context @ CompletionContext::DotTrigger { .. } => context,
                _ => CompletionContext::DotTrigger { receiver: None },
            };
        }
        if context.trigger_character.as_deref() == Some(":") {
            let Some(offset) = position_to_offset(&document.text, position) else {
                return CompletionContext::Plain;
            };
            let masked_prefix = crate::source_scan::mask_non_code(&document.text[..offset]);
            let prefix = masked_prefix.as_str();
            let line_prefix = prefix
                .rsplit_once('\n')
                .map(|(_, tail)| tail)
                .unwrap_or(prefix);
            let trimmed = line_prefix.trim_end();
            if let Some((qualifier, tail)) = trimmed.rsplit_once("::") {
                if tail
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                {
                    let qualifier = qualifier
                        .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
                        .next()
                        .unwrap_or("")
                        .trim_matches(':')
                        .to_string();
                    if !qualifier.is_empty() {
                        return CompletionContext::QualifiedPath { qualifier };
                    }
                }
            }
        }
    }
    completion_context(document, position)
}

pub(crate) fn completion_cursor_is_protected(
    document: &EditorDocument,
    position: LspPosition,
) -> bool {
    position_to_offset(&document.text, position).is_some_and(|offset| {
        crate::source_scan::scan_source(&document.text[..offset]).terminal_protected
    })
}

pub(super) fn position_to_offset(text: &str, position: LspPosition) -> Option<usize> {
    crate::positions::scalar_position_to_offset(text, position)
}

pub(super) fn fallback_decl_name(line: &str, prefixes: &[&str]) -> Option<String> {
    for prefix in prefixes {
        if let Some(rest) = line.strip_prefix(prefix) {
            let rest = if prefix.ends_with('[') {
                rest.split_once(']')
                    .map(|(_, tail)| tail.trim_start())
                    .unwrap_or(rest)
            } else {
                rest
            };
            let name = rest
                .split(|ch: char| ch == ':' || ch == '=' || ch == '(' || ch.is_whitespace())
                .next()
                .unwrap_or("")
                .trim_matches(|ch: char| ch == '[' || ch == ']');
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// The prover's tactic names, for the tactic-name position of a proof.
pub(super) fn tactic_name_completion_items() -> Vec<EditorCompletionItem> {
    fol_proof::REGISTRY
        .iter()
        .map(|(name, _)| EditorCompletionItem {
            label: (*name).to_string(),
            kind: 14,
            detail: Some("tactic".to_string()),
            insert_text: None,
        })
        .collect()
}

fn fallback_theorem_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix("thm")?;
    let rest = if let Some(after_open) = rest.strip_prefix('[') {
        let (_, tail) = after_open.split_once(']')?;
        tail.trim_start()
    } else if rest.starts_with(char::is_whitespace) {
        rest.trim_start()
    } else {
        return None;
    };
    let rest = if let Some(after_paren) = rest.strip_prefix('(') {
        let mut depth = 1usize;
        let mut end = None;
        for (idx, ch) in after_paren.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        after_paren[end? + 1..].trim_start()
    } else {
        rest
    };
    let head = rest
        .split(|ch: char| ch == '=' || ch == '(' || ch.is_whitespace())
        .next()
        .unwrap_or("");
    let head = head.split_once("::").map_or(head, |(_, name)| name);
    let name = head.split(':').next().unwrap_or("");
    (!name.is_empty()).then(|| name.to_string())
}

/// Theorems declared in `text`, found by scanning lines that start with `thm`.
pub(super) fn fallback_theorem_items(text: &str) -> Vec<EditorCompletionItem> {
    crate::source_scan::mask_non_code(text)
        .lines()
        .filter_map(|line| fallback_theorem_name(line.trim()))
        .map(|name| EditorCompletionItem {
            label: name,
            kind: completion_symbol_kind(fol_resolver::SymbolKind::Theorem),
            detail: Some(completion_symbol_detail(fol_resolver::SymbolKind::Theorem).to_string()),
            insert_text: None,
        })
        .collect()
}

pub(super) fn last_routine_header(before_cursor: &str) -> Option<(&'static str, &str)> {
    let bytes = before_cursor.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut best: Option<(usize, &'static str)> = None;
    for keyword in ["fun", "pro", "log"] {
        for (index, _) in before_cursor.rmatch_indices(keyword) {
            let before_ok = index == 0 || !is_word(bytes[index - 1]);
            let after_idx = index + keyword.len();
            let after_ok = after_idx == bytes.len() || !is_word(bytes[after_idx]);
            if before_ok && after_ok {
                if best.is_none_or(|(best_idx, _)| index > best_idx) {
                    best = Some((index, keyword));
                }
                break;
            }
        }
    }
    best.map(|(index, keyword)| (keyword, &before_cursor[index..]))
}

pub(super) fn strip_routine_head_prefix<'a>(header: &'a str, keyword: &str) -> &'a str {
    let mut rest = header.strip_prefix(keyword).unwrap_or(header).trim_start();
    if let Some(after_bracket) = rest.strip_prefix('[') {
        if let Some(close) = after_bracket.find(']') {
            rest = after_bracket[close + 1..].trim_start();
        }
    }
    if let Some(after_paren) = rest.strip_prefix('(') {
        let mut depth = 1usize;
        let mut close_idx = None;
        for (idx, ch) in after_paren.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close_idx = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(close) = close_idx {
            rest = after_paren[close + 1..].trim_start();
        }
    }
    rest
}

pub(super) fn current_routine_name(text: &str, position: LspPosition) -> Option<String> {
    let offset = position_to_offset(text, position).unwrap_or(text.len());
    let masked = crate::source_scan::mask_non_code(&text[..offset]);
    let (keyword, header) = last_routine_header(masked.as_str())?;
    let rest = strip_routine_head_prefix(header, keyword);
    let end = rest
        .find(|ch: char| ch == '(' || ch == ':' || ch == '=' || ch.is_whitespace())
        .unwrap_or(rest.len());
    let name = rest[..end].trim();
    (!name.is_empty()).then(|| name.to_string())
}

pub(super) fn fallback_items_from_package_dir(
    root: &std::path::Path,
    open_documents: Option<&crate::EditorDocumentStore>,
) -> Vec<EditorCompletionItem> {
    let mut items = Vec::new();
    let mut visited = std::collections::BTreeSet::new();
    collect_fallback_items_from_dir(root, open_documents, &mut visited, &mut items);
    if let Some(store) = open_documents {
        let canonical_root = root.canonicalize().ok();
        for (_, doc) in store.iter() {
            let path = doc.path.as_path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("fol") {
                continue;
            }
            let in_root = path.starts_with(root)
                || canonical_root.as_deref().is_some_and(|canon| {
                    crate::workspace::overlay_source_path(path, canon).is_some()
                });
            if !in_root {
                continue;
            }
            let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            if visited.insert(key) {
                collect_fallback_items_from_source(&doc.text, &mut items);
            }
        }
    }
    items
}

pub(super) fn collect_fallback_items_from_dir(
    root: &std::path::Path,
    open_documents: Option<&crate::EditorDocumentStore>,
    visited: &mut std::collections::BTreeSet<std::path::PathBuf>,
    items: &mut Vec<EditorCompletionItem>,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let Some(name_str) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if file_type.is_dir() {
            if name_str.starts_with('.') || matches!(name_str, "target" | "tests" | "test") {
                continue;
            }
            if dir_contains_fol_file(&path) {
                items.push(completion_namespace_item(name_str.to_string()));
            }
            continue;
        }
        if !file_type.is_file()
            || path.extension().and_then(|ext| ext.to_str()) != Some("fol")
            || name_str == "build.fol"
        {
            continue;
        }
        let key = path.canonicalize().unwrap_or_else(|_| path.clone());
        visited.insert(key.clone());
        let open_text = open_documents.and_then(|store| {
            store.iter().find_map(|(_, doc)| {
                let doc_key = doc
                    .path
                    .as_path()
                    .canonicalize()
                    .unwrap_or_else(|_| doc.path.as_path().to_path_buf());
                (doc_key == key || doc.path.as_path() == path).then_some(doc.text.as_str())
            })
        });
        if let Some(text) = open_text {
            collect_fallback_items_from_source(text, items);
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            collect_fallback_items_from_source(&text, items);
        }
    }
}

fn dir_contains_fol_file(dir: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|entry| {
        let path = entry.path();
        path.is_file()
            && path.extension().and_then(|ext| ext.to_str()) == Some("fol")
            && path.file_name().and_then(|n| n.to_str()) != Some("build.fol")
    })
}

fn collect_fallback_items_from_source(text: &str, items: &mut Vec<EditorCompletionItem>) {
    let masked = crate::source_scan::mask_non_code(text);
    for line in masked.lines() {
        let trimmed = line.trim();
        let is_exported = trimmed.contains("[exp]")
            || trimmed.contains("[exp,")
            || trimmed.contains(", exp]")
            || trimmed.contains(",exp]");
        if !is_exported {
            continue;
        }
        if let Some(name) = fallback_decl_name(
            trimmed,
            &[
                "fun[exp] ",
                "fun[",
                "log[exp] ",
                "log[",
                "pro[exp] ",
                "pro[",
            ],
        ) {
            items.push(EditorCompletionItem {
                label: name,
                kind: 3,
                detail: Some("routine".to_string()),
                insert_text: None,
            });
        } else if let Some(name) = fallback_decl_name(trimmed, &["typ[exp] ", "typ["]) {
            items.push(EditorCompletionItem {
                label: name,
                kind: 22,
                detail: Some("type".to_string()),
                insert_text: None,
            });
        } else if let Some(name) = fallback_decl_name(trimmed, &["ali[exp] ", "ali["]) {
            items.push(EditorCompletionItem {
                label: name,
                kind: 22,
                detail: Some("type alias".to_string()),
                insert_text: None,
            });
        } else if let Some(name) = fallback_decl_name(trimmed, &["std[exp] ", "std["]) {
            items.push(EditorCompletionItem {
                label: name,
                kind: 8,
                detail: Some("standard".to_string()),
                insert_text: None,
            });
        } else if let Some(name) = fallback_decl_name(trimmed, &["con[exp] ", "con["]) {
            items.push(EditorCompletionItem {
                label: name,
                kind: 21,
                detail: Some("constant".to_string()),
                insert_text: None,
            });
        } else if let Some(name) = fallback_decl_name(trimmed, &["var[exp] ", "var["]) {
            items.push(EditorCompletionItem {
                label: name,
                kind: 6,
                detail: Some("binding".to_string()),
                insert_text: None,
            });
        }
    }
}

pub(super) fn render_symbol_kind(kind: fol_resolver::SymbolKind) -> &'static str {
    kind.display_name()
}

pub(super) fn symbol_kind_code(kind: fol_resolver::SymbolKind) -> u8 {
    match kind {
        fol_resolver::SymbolKind::Routine
        | fol_resolver::SymbolKind::Definition
        | fol_resolver::SymbolKind::Theorem => 12,
        fol_resolver::SymbolKind::Type | fol_resolver::SymbolKind::Alias => 5,
        fol_resolver::SymbolKind::ImportAlias => 3,
        fol_resolver::SymbolKind::GenericParameter => 26,
        fol_resolver::SymbolKind::ValueBinding
        | fol_resolver::SymbolKind::LabelBinding
        | fol_resolver::SymbolKind::DestructureBinding
        | fol_resolver::SymbolKind::Parameter
        | fol_resolver::SymbolKind::Capture
        | fol_resolver::SymbolKind::LoopBinder
        | fol_resolver::SymbolKind::RollingBinder => 13,
        fol_resolver::SymbolKind::Segment => 2,
        fol_resolver::SymbolKind::Standard => 11,
        fol_resolver::SymbolKind::ClauseLabel => 8,
    }
}

pub(super) fn render_checked_type(
    table: &fol_typecheck::TypeTable,
    type_id: fol_typecheck::CheckedTypeId,
) -> String {
    table.render_type(type_id)
}

pub(super) fn dedupe_completion_items(
    items: Vec<EditorCompletionItem>,
) -> Vec<EditorCompletionItem> {
    let mut best_by_label = std::collections::BTreeMap::new();
    for item in items {
        if item.label.is_empty() {
            continue;
        }
        let label = item.label.clone();
        match best_by_label.get(&label) {
            Some(current) if completion_item_cmp(&item, current).is_lt() => {
                best_by_label.insert(label, item);
            }
            None => {
                best_by_label.insert(label, item);
            }
            _ => {}
        }
    }
    let mut filtered = best_by_label.into_values().collect::<Vec<_>>();
    filtered.sort_by(completion_item_cmp);
    filtered
}

pub(super) fn mark_fallback_completion_items(
    items: Vec<EditorCompletionItem>,
) -> Vec<EditorCompletionItem> {
    items
        .into_iter()
        .map(|mut item| {
            item.detail = Some(match item.detail {
                Some(detail) => format!("{detail} (fallback)"),
                None => "fallback".to_string(),
            });
            item
        })
        .collect()
}

fn completion_item_cmp(
    left: &EditorCompletionItem,
    right: &EditorCompletionItem,
) -> std::cmp::Ordering {
    completion_item_priority(left)
        .cmp(&completion_item_priority(right))
        .then(completion_item_detail_priority(left).cmp(&completion_item_detail_priority(right)))
        .then(left.label.cmp(&right.label))
        .then(left.detail.cmp(&right.detail))
        .then(left.insert_text.cmp(&right.insert_text))
}

fn completion_item_priority(item: &EditorCompletionItem) -> u8 {
    match item.kind {
        6 => 0,
        3 | 12 => 1,
        22 => 2,
        9 => 3,
        2 => 4,
        _ => 5,
    }
}

fn completion_item_detail_priority(item: &EditorCompletionItem) -> u8 {
    match item.detail.as_deref() {
        Some("parameter") => 0,
        Some("builtin type") => 0,
        Some("binding") | Some("capture") => 1,
        Some("type") | Some("type alias") => 1,
        _ => 3,
    }
}

pub(super) fn completion_intrinsic_item(label: &str) -> EditorCompletionItem {
    EditorCompletionItem {
        label: label.to_string(),
        kind: 2,
        detail: Some("intrinsic".to_string()),
        insert_text: Some(label.to_string()),
    }
}

pub(super) fn completion_item_from_symbol(
    symbol: &fol_resolver::ResolvedSymbol,
) -> EditorCompletionItem {
    EditorCompletionItem {
        label: symbol.name.clone(),
        kind: completion_symbol_kind(symbol.kind),
        detail: Some(completion_symbol_detail(symbol.kind).to_string()),
        insert_text: None,
    }
}

pub(super) fn completion_symbol_detail(kind: fol_resolver::SymbolKind) -> &'static str {
    match kind {
        fol_resolver::SymbolKind::Type => "type",
        fol_resolver::SymbolKind::Alias => "type alias",
        fol_resolver::SymbolKind::Routine => "routine",
        fol_resolver::SymbolKind::Theorem => "theorem",
        fol_resolver::SymbolKind::Definition => "definition",
        fol_resolver::SymbolKind::ValueBinding
        | fol_resolver::SymbolKind::LabelBinding
        | fol_resolver::SymbolKind::DestructureBinding
        | fol_resolver::SymbolKind::LoopBinder
        | fol_resolver::SymbolKind::RollingBinder => "binding",
        fol_resolver::SymbolKind::Parameter | fol_resolver::SymbolKind::GenericParameter => {
            "parameter"
        }
        fol_resolver::SymbolKind::Capture => "capture",
        fol_resolver::SymbolKind::ImportAlias => "namespace",
        fol_resolver::SymbolKind::Segment => "namespace segment",
        fol_resolver::SymbolKind::Standard => "standard",
        fol_resolver::SymbolKind::ClauseLabel => "clause",
    }
}

pub(super) fn completion_symbol_kind(kind: fol_resolver::SymbolKind) -> u8 {
    match kind {
        fol_resolver::SymbolKind::Routine | fol_resolver::SymbolKind::Theorem => 3,
        fol_resolver::SymbolKind::Definition => 12,
        fol_resolver::SymbolKind::Type | fol_resolver::SymbolKind::Alias => 22,
        fol_resolver::SymbolKind::ImportAlias | fol_resolver::SymbolKind::Segment => 9,
        fol_resolver::SymbolKind::Standard => 12,
        fol_resolver::SymbolKind::ClauseLabel => 4,
        fol_resolver::SymbolKind::ValueBinding
        | fol_resolver::SymbolKind::LabelBinding
        | fol_resolver::SymbolKind::DestructureBinding
        | fol_resolver::SymbolKind::Parameter
        | fol_resolver::SymbolKind::Capture
        | fol_resolver::SymbolKind::GenericParameter
        | fol_resolver::SymbolKind::LoopBinder
        | fol_resolver::SymbolKind::RollingBinder => 6,
    }
}

pub(super) fn completion_symbol_is_root_visible(
    program: &fol_resolver::ResolvedProgram,
    symbol: &fol_resolver::ResolvedSymbol,
) -> bool {
    matches!(
        program.scope(symbol.scope).map(|scope| &scope.kind),
        Some(
            fol_resolver::ScopeKind::ProgramRoot { .. }
                | fol_resolver::ScopeKind::NamespaceRoot { .. }
                | fol_resolver::ScopeKind::SourceUnitRoot { .. }
        )
    )
}

pub(super) fn completion_symbol_is_plain_top_level_candidate(
    program: &fol_resolver::ResolvedProgram,
    symbol: &fol_resolver::ResolvedSymbol,
) -> bool {
    completion_symbol_is_root_visible(program, symbol)
        && matches!(
            symbol.kind,
            fol_resolver::SymbolKind::Routine
                | fol_resolver::SymbolKind::Type
                | fol_resolver::SymbolKind::Alias
                | fol_resolver::SymbolKind::Standard
                | fol_resolver::SymbolKind::Definition
                | fol_resolver::SymbolKind::ValueBinding
        )
}

pub(super) fn symbol_visibility_matches_namespace_root(
    symbol: &fol_resolver::ResolvedSymbol,
    imported_root: bool,
) -> bool {
    if matches!(
        symbol.visibility,
        Some(fol_parser::ast::ParsedDeclVisibility::Hidden)
    ) {
        return false;
    }
    if imported_root {
        symbol.mounted_from.is_some()
            && matches!(
                symbol.visibility,
                Some(fol_parser::ast::ParsedDeclVisibility::Exported) | None
            )
    } else {
        symbol.mounted_from.is_none()
    }
}

pub(super) fn completion_builtin_type_item(label: &str) -> EditorCompletionItem {
    EditorCompletionItem {
        label: label.to_string(),
        kind: 22,
        detail: Some("builtin type".to_string()),
        insert_text: None,
    }
}

pub(super) fn completion_namespace_item(label: String) -> EditorCompletionItem {
    EditorCompletionItem {
        label,
        kind: 9,
        detail: Some("namespace".to_string()),
        insert_text: None,
    }
}

/// `text` with the statement on the line of `position` blanked out, from the
/// last `{`, `}`, or `;` before the cursor to the next `;` or `}` after it.
/// `None` when there is nothing to blank.
pub(super) fn without_statement_at(text: &str, position: LspPosition) -> Option<String> {
    let masked = crate::source_scan::mask_non_code(text);
    let at = position_to_offset(text, position)?;
    let line = text[..at].rfind('\n').map_or(0, |found| found + 1);
    let end = text[at..].find('\n').map_or(text.len(), |found| at + found);
    let start = masked[line..at]
        .rfind(['{', '}', ';'])
        .map_or(line, |found| line + found + 1);
    let rest = &masked[at..end];
    let end = match rest.find([';', '}']) {
        Some(found) if rest[found..].starts_with(';') => at + found + 1,
        Some(found) => at + found,
        None => end,
    };
    let statement = text[start..end].trim_end_matches('\r');
    if statement.trim().is_empty() {
        return None;
    }
    let blank = " ".repeat(statement.chars().count());
    let end = start + statement.len();
    Some(format!("{}{blank}{}", &text[..start], &text[end..]))
}

#[cfg(test)]
mod tests {
    use super::{
        completion_context, completion_context_with_lsp, dedupe_completion_items,
        fallback_decl_name, mark_fallback_completion_items, proof_tactic_position,
        CompletionContext, EditorCompletionItem, FALLBACK_ALIAS_PREFIXES,
        FALLBACK_ROUTINE_PREFIXES, FALLBACK_TYPE_PREFIXES,
    };
    use crate::{EditorDocument, EditorDocumentUri, LspCompletionContext, LspPosition};
    use std::path::PathBuf;

    #[test]
    fn proof_tactic_position_tells_tactic_names_from_arguments() {
        let head = "thm t(p: prp): p -> p = prf {\n    ";
        assert_eq!(proof_tactic_position(head), Some(true));
        assert_eq!(proof_tactic_position(&format!("{head}fi")), Some(true));
        assert_eq!(proof_tactic_position(&format!("{head}qed le")), Some(false));
        assert_eq!(
            proof_tactic_position(&format!("{head}hav h: p")),
            Some(false)
        );
        assert_eq!(
            proof_tactic_position(&format!("{head}ind n {{ is zero -> rf")),
            Some(true)
        );
        assert_eq!(
            proof_tactic_position(&format!("{head}ind n {{ is succ(k, ih) -> {{ rew ih, ")),
            Some(false)
        );
        assert_eq!(proof_tactic_position(&format!("{head}fix h; }};\n")), None);
        assert_eq!(
            proof_tactic_position("fun[] main(): int = {\n    ret"),
            None
        );
        assert_eq!(
            proof_tactic_position("fun[] main(): int = {\n    reprf {"),
            None
        );
    }

    #[test]
    fn dedupe_completion_items_keeps_higher_priority_symbol_for_same_label() {
        let items = dedupe_completion_items(vec![
            EditorCompletionItem {
                label: "helper".to_string(),
                kind: 3,
                detail: Some("routine".to_string()),
                insert_text: None,
            },
            EditorCompletionItem {
                label: "helper".to_string(),
                kind: 6,
                detail: Some("binding".to_string()),
                insert_text: None,
            },
        ]);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "helper");
        assert_eq!(items[0].detail.as_deref(), Some("binding"));
    }

    #[test]
    fn completion_context_with_lsp_prefers_explicit_dot_trigger() {
        let uri = EditorDocumentUri::from_file_path(PathBuf::from("/tmp/context.fol")).unwrap();
        let document = EditorDocument::new(
            uri,
            1,
            "fun[] main(): int = {\n    return \n};\n".to_string(),
        )
        .unwrap();

        let context = completion_context_with_lsp(
            &document,
            LspPosition {
                line: 1,
                character: 12,
            },
            Some(&LspCompletionContext {
                trigger_kind: Some(2),
                trigger_character: Some(".".to_string()),
            }),
        );

        assert_eq!(context, CompletionContext::DotTrigger { receiver: None });
    }

    #[test]
    fn completion_context_defaults_to_plain_positions() {
        let uri =
            EditorDocumentUri::from_file_path(PathBuf::from("/tmp/plain_context.fol")).unwrap();
        let document = EditorDocument::new(
            uri,
            1,
            "fun[] helper(): int = {\n    return 7;\n};\n\nfun[] main(): int = {\n    ret\n};\n"
                .to_string(),
        )
        .unwrap();

        let context = completion_context(
            &document,
            LspPosition {
                line: 5,
                character: 7,
            },
        );

        assert_eq!(context, CompletionContext::Plain);
    }

    #[test]
    fn completion_context_detects_pipe_stage_prefixes_without_matching_recovery_pipes() {
        let uri =
            EditorDocumentUri::from_file_path(PathBuf::from("/tmp/pipe_context.fol")).unwrap();
        let document = EditorDocument::new(
            uri,
            1,
            "fun[] main(): int = {\n    var pending = work(1) | aw\n};\n".to_string(),
        )
        .unwrap();
        assert_eq!(
            completion_context(
                &document,
                LspPosition {
                    line: 1,
                    character: 30,
                },
            ),
            CompletionContext::PipeStage
        );

        let uri =
            EditorDocumentUri::from_file_path(PathBuf::from("/tmp/recovery_context.fol")).unwrap();
        let document = EditorDocument::new(
            uri,
            1,
            "fun[] main(): int = {\n    return probe() || fallback\n};\n".to_string(),
        )
        .unwrap();
        assert_eq!(
            completion_context(
                &document,
                LspPosition {
                    line: 1,
                    character: 30,
                },
            ),
            CompletionContext::Plain
        );
    }

    #[test]
    fn completion_context_detects_v3_bracket_and_heap_surfaces() {
        let cases = [
            (
                "fun[] inspect(item[",
                CompletionContext::ParameterOption {
                    allow_borrow: true,
                    allow_mut: true,
                },
            ),
            (
                "fun[] inspect(default: int = make(), item[",
                CompletionContext::ParameterOption {
                    allow_borrow: true,
                    allow_mut: true,
                },
            ),
            (
                "fun[] main(): int = { var value: ptr[",
                CompletionContext::PointerTypePosition { allow_shared: true },
            ),
            (
                "fun[] main(): int = { var value: ptr[shared, ",
                CompletionContext::PointerTypePosition {
                    allow_shared: false,
                },
            ),
            (
                "fun[] main(): int = { var value: ptr[vec[",
                CompletionContext::NestedTypePosition {
                    forbid_channel: true,
                },
            ),
            (
                "fun[] main(): int = { var channel: chn[",
                CompletionContext::ChannelElementTypePosition,
            ),
            (
                "fun[] main(): int = { return channel[",
                CompletionContext::BracketAccess {
                    receiver: "channel".to_string(),
                },
            ),
            ("fun[] main(): int = { @", CompletionContext::HeapBinding),
            (
                "fun[] main(): int = { var value: @",
                CompletionContext::OwnedTypePosition {
                    forbid_channel: true,
                },
            ),
        ];

        for (index, (text, expected)) in cases.into_iter().enumerate() {
            let uri = EditorDocumentUri::from_file_path(PathBuf::from(format!(
                "/tmp/v3_completion_context_{index}.fol"
            )))
            .unwrap();
            let document = EditorDocument::new(uri, 1, text.to_string()).unwrap();
            assert_eq!(
                completion_context(
                    &document,
                    LspPosition {
                        line: 0,
                        character: text.chars().count() as u32,
                    },
                ),
                expected,
                "context drifted for {text:?}"
            );
        }
    }

    #[test]
    fn completion_context_does_not_treat_indexing_as_parameter_options() {
        let text = "fun[] main(): int = { return values[";
        let uri =
            EditorDocumentUri::from_file_path(PathBuf::from("/tmp/index_context.fol")).unwrap();
        let document = EditorDocument::new(uri, 1, text.to_string()).unwrap();

        assert_eq!(
            completion_context(
                &document,
                LspPosition {
                    line: 0,
                    character: text.chars().count() as u32,
                },
            ),
            CompletionContext::BracketAccess {
                receiver: "values".to_string(),
            }
        );
    }

    #[test]
    fn completion_context_ignores_v3_looking_text_in_comments_and_quotes() {
        let cases = [
            "fun[] main(): int = {\n    ` var value: ptr[",
            "fun[] main(): int = {\n    /* channel[",
            "fun[] main(): int = {\n    var text = \"work() | as",
            "fun[] main(): int = {\n    var text = 'counter.",
        ];

        for (index, text) in cases.into_iter().enumerate() {
            let uri = EditorDocumentUri::from_file_path(PathBuf::from(format!(
                "/tmp/v3_masked_completion_context_{index}.fol"
            )))
            .unwrap();
            let document = EditorDocument::new(uri, 1, text.to_string()).unwrap();
            assert_eq!(
                completion_context(
                    &document,
                    LspPosition {
                        line: 1,
                        character: text.lines().nth(1).unwrap().chars().count() as u32,
                    },
                ),
                CompletionContext::Plain,
                "comment/quote content should not create V3 completion context: {text:?}"
            );
        }
    }

    #[test]
    fn fallback_prefix_tables_match_current_v1_declaration_surface() {
        assert_eq!(
            FALLBACK_ROUTINE_PREFIXES,
            &["fun[] ", "fun[", "fun ", "log[] ", "log[", "log ", "pro[] ", "pro[", "pro "]
        );
        assert_eq!(FALLBACK_TYPE_PREFIXES, &["typ[] ", "typ[", "typ "]);
        assert_eq!(FALLBACK_ALIAS_PREFIXES, &["ali[] ", "ali[", "ali "]);
        assert!(fallback_decl_name("def[] old(): int = {", FALLBACK_ROUTINE_PREFIXES).is_none());
        assert_eq!(
            fallback_decl_name("fun[exp] helper(): int = {", FALLBACK_ROUTINE_PREFIXES).as_deref(),
            Some("helper")
        );
        assert_eq!(
            fallback_decl_name("typ[exp] LocalRec: rec = {", FALLBACK_TYPE_PREFIXES).as_deref(),
            Some("LocalRec")
        );
        assert_eq!(
            fallback_decl_name("ali[exp] LocalAlias: int;", FALLBACK_ALIAS_PREFIXES).as_deref(),
            Some("LocalAlias")
        );
    }

    #[test]
    fn mark_fallback_completion_items_preserves_labels_and_marks_details() {
        let items = mark_fallback_completion_items(vec![
            EditorCompletionItem {
                label: "helper".to_string(),
                kind: 3,
                detail: Some("routine".to_string()),
                insert_text: None,
            },
            EditorCompletionItem {
                label: "mystery".to_string(),
                kind: 1,
                detail: None,
                insert_text: None,
            },
        ]);

        assert_eq!(items[0].label, "helper");
        assert_eq!(items[0].detail.as_deref(), Some("routine (fallback)"));
        assert_eq!(items[1].detail.as_deref(), Some("fallback"));
    }

    #[test]
    fn fallback_theorem_items_handles_plain_receiver_and_qualified_law_theorems() {
        let source = concat!(
            "thm plain_a(p: prp): p -> p = prf { fix h; qed h; };\n",
            "thm[exp] exported_b: 1 == 1 = prf { rfl; };\n",
            "thm (Money)total: self.cents >= 0 = prf { lia; };\n",
            "thm (Label)short::fits: self.len() <= 8 = prf { lia; };\n",
            "thm (Box[T])sized::floor(T)(): self.size() >= 0 = prf { lia; };\n",
        );
        let labels: Vec<String> = super::fallback_theorem_items(source)
            .into_iter()
            .map(|item| item.label)
            .collect();
        assert_eq!(
            labels,
            vec!["plain_a", "exported_b", "total", "fits", "floor"]
        );
    }
}
