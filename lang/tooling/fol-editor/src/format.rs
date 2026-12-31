use crate::source_scan::{mask_comments, scan_source};
use crate::{EditorError, EditorErrorKind, EditorResult, LspPosition, LspRange};

const INDENT_WIDTH: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatOptions {
    pub tab_size: usize,
    pub insert_spaces: bool,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            tab_size: INDENT_WIDTH,
            insert_spaces: true,
        }
    }
}

impl FormatOptions {
    fn indent_unit(&self, depth: usize) -> String {
        if self.insert_spaces {
            " ".repeat(depth * self.tab_size.max(1))
        } else {
            "\t".repeat(depth)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndentDelim {
    Brace { indented: bool },
    Paren { indented: bool },
    Bracket { indented: bool },
}

fn is_asm_arm_open(masked_line: &str) -> bool {
    let trimmed = masked_line.trim();
    let Some(before_eq) = trimmed
        .strip_suffix('{')
        .and_then(|s| s.trim_end().strip_suffix('='))
    else {
        return false;
    };
    let lhs = before_eq.trim();
    lhs == "x86_64"
        || lhs == "aarch64"
        || lhs == "riscv64"
        || lhs.starts_with("x86_64+")
        || lhs.starts_with("aarch64+")
        || lhs.starts_with("riscv64+")
}

fn is_asm_decl_open(masked_line: &str) -> bool {
    let trimmed = masked_line.trim_start();
    (trimmed.starts_with("asm[") || trimmed.starts_with("asm "))
        && trimmed.trim_end().ends_with('{')
}

fn is_asm_arm_close(masked_line: &str) -> bool {
    let trimmed = masked_line.trim();
    trimmed == "};" || trimmed == "}"
}

fn line_starts_with_continuation_op(masked_line: &str) -> bool {
    let trimmed = masked_line.trim_start();
    if trimmed.starts_with("+ ")
        || trimmed.starts_with("&& ")
        || trimmed.starts_with("|| ")
        || trimmed.starts_with("-> ")
        || trimmed.starts_with("<-> ")
    {
        return true;
    }
    let first_word = trimmed
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("");
    matches!(first_word, "and" | "or")
        && trimmed
            .as_bytes()
            .get(first_word.len())
            .is_some_and(|b| b.is_ascii_whitespace())
}

fn line_is_quantifier_header(masked_line: &str) -> bool {
    let trimmed = masked_line.trim();
    (trimmed.starts_with("all ") || trimmed.starts_with("exi ")) && trimmed.ends_with(',')
}

fn line_ends_with_comparison_op(masked_line: &str) -> bool {
    let trimmed = masked_line.trim_end();
    trimmed.ends_with("==")
        || trimmed.ends_with("!=")
        || trimmed.ends_with("<=")
        || trimmed.ends_with(">=")
}

fn line_ends_with_continuation(masked_line: &str) -> bool {
    let trimmed = masked_line.trim_end();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.ends_with('{')
        || trimmed.ends_with('}')
        || trimmed.ends_with(';')
        || trimmed.ends_with(')')
        || trimmed.ends_with(']')
    {
        return false;
    }
    if trimmed.ends_with("<->")
        || trimmed.ends_with("->")
        || trimmed.ends_with("==")
        || trimmed.ends_with("!=")
        || trimmed.ends_with("<=")
        || trimmed.ends_with(">=")
        || trimmed.ends_with("&&")
        || trimmed.ends_with("||")
        || trimmed.ends_with(':')
        || trimmed.ends_with('=')
        || trimmed.ends_with('+')
        || trimmed.ends_with('-')
        || trimmed.ends_with('*')
        || trimmed.ends_with('/')
        || trimmed.ends_with('|')
    {
        return true;
    }
    let last_word = trimmed
        .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("");
    matches!(last_word, "and" | "or")
}

fn line_ends_statement_or_block(masked_line: &str) -> bool {
    let trimmed = masked_line.trim_end();
    trimmed.ends_with(';') || trimmed.ends_with('{') || trimmed.ends_with('}')
}

fn update_continuation_state(masked_line: &str, cont_depth: &mut usize, rhs_cont: &mut bool) {
    let trimmed = masked_line.trim();
    if trimmed.is_empty() {
        return;
    }
    *rhs_cont = false;
    if line_ends_statement_or_block(trimmed) {
        *cont_depth = 0;
        return;
    }
    if line_is_quantifier_header(trimmed) {
        *cont_depth = (*cont_depth).max(1) + 1;
        return;
    }
    if *cont_depth > 0 && line_ends_with_comparison_op(trimmed) {
        *rhs_cont = true;
        return;
    }
    if line_ends_with_continuation(trimmed) {
        *cont_depth = (*cont_depth).max(1);
    }
}

fn line_starts_with_closing_brace(masked_line: &str) -> bool {
    masked_line.trim_start().starts_with('}')
}

pub fn format_document(text: &str) -> String {
    format_document_with_options(text, FormatOptions::default())
}

pub fn format_document_with_options(text: &str, options: FormatOptions) -> String {
    if text.is_empty() {
        return String::new();
    }

    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let source_scan = scan_source(&normalized);
    let masked_lines = source_scan
        .masked_code
        .split('\n')
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut stack: Vec<(IndentDelim, usize)> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut asm_block_depth: Option<usize> = None;
    let mut in_asm_arm = false;
    let mut cont_depth = 0usize;
    let mut rhs_cont = false;

    for (line_index, raw_line) in normalized.split('\n').enumerate() {
        let protection = source_scan.lines[line_index];
        let trimmed = raw_line.trim();
        let masked_line = masked_lines
            .get(line_index)
            .map(String::as_str)
            .unwrap_or("");

        if in_asm_arm {
            if is_asm_arm_close(masked_line) {
                in_asm_arm = false;
                let indent_depth = indent_depth_for_line(&stack, masked_line);
                let indent = options.indent_unit(indent_depth);
                lines.push(format!("{indent}{trimmed}"));
                update_delim_stack(&mut stack, masked_line, line_index);
                if asm_block_depth.is_some_and(|d| stack.len() < d) {
                    asm_block_depth = None;
                }
                cont_depth = 0;
                rhs_cont = false;
            } else {
                lines.push(raw_line.trim_end().to_string());
            }
            continue;
        }

        if trimmed.is_empty() {
            if protection.starts_protected || protection.ends_protected {
                lines.push(raw_line.to_string());
                continue;
            }
            if matches!(lines.last(), Some(previous) if !previous.is_empty()) {
                lines.push(String::new());
            }
            cont_depth = 0;
            rhs_cont = false;
            continue;
        }

        let base_depth = indent_depth_for_line(&stack, masked_line);
        let extra_cont = if line_starts_with_closing_brace(masked_line) {
            0
        } else if cont_depth == 0 && line_starts_with_continuation_op(masked_line) {
            1
        } else {
            cont_depth + usize::from(rhs_cont)
        };
        let indent_depth = base_depth + extra_cont;
        if protection.starts_protected {
            lines.push(raw_line.to_string());
        } else {
            let indent = options.indent_unit(indent_depth);
            let content = if protection.ends_protected {
                raw_line.trim_start()
            } else {
                trimmed
            };
            lines.push(format!("{indent}{content}"));
        }
        let opens_asm = is_asm_decl_open(masked_line);
        update_delim_stack(&mut stack, masked_line, line_index);
        if opens_asm && asm_block_depth.is_none() {
            asm_block_depth = Some(stack.len());
        } else if asm_block_depth.is_some_and(|d| stack.len() < d) {
            asm_block_depth = None;
        }
        if asm_block_depth.is_some() && is_asm_arm_open(masked_line) {
            in_asm_arm = true;
            cont_depth = 0;
            rhs_cont = false;
        } else {
            update_continuation_state(masked_line, &mut cont_depth, &mut rhs_cont);
        }
    }

    let has_unclosed = !stack.is_empty();
    let ends_in_protected_content = source_scan.terminal_unclosed;
    if !ends_in_protected_content {
        while matches!(lines.last(), Some(line) if line.is_empty()) {
            lines.pop();
        }
    }

    if lines.is_empty() {
        String::new()
    } else if has_unclosed || ends_in_protected_content {
        let joined = lines.join("\n");
        if joined.ends_with('\n') {
            joined
        } else {
            format!("{joined}\n")
        }
    } else {
        let mut joined = lines.join("\n");
        let comment_masked = mask_comments(&joined);
        if let Some((index, last_code)) = comment_masked
            .char_indices()
            .rev()
            .find(|(_, ch)| !ch.is_whitespace())
        {
            let incomplete_tail = matches!(
                last_code,
                ';' | '='
                    | ':'
                    | ','
                    | '('
                    | '['
                    | '{'
                    | '+'
                    | '-'
                    | '*'
                    | '/'
                    | '.'
                    | '>'
                    | '<'
                    | '|'
                    | '&'
            );
            if !incomplete_tail {
                joined.insert(index + last_code.len_utf8(), ';');
            }
        }
        if joined.ends_with('\n') {
            joined
        } else {
            format!("{joined}\n")
        }
    }
}

pub fn formatting_edit(text: &str) -> Option<crate::LspTextEdit> {
    formatting_edit_with_options(text, FormatOptions::default())
}

pub fn formatting_edit_with_options(
    text: &str,
    options: FormatOptions,
) -> Option<crate::LspTextEdit> {
    let formatted = format_document_with_options(text, options);
    if formatted == text {
        None
    } else {
        Some(crate::LspTextEdit {
            range: whole_document_range(text),
            new_text: formatted,
        })
    }
}

pub fn range_formatting_edits(
    text: &str,
    range: LspRange,
    options: FormatOptions,
) -> Vec<crate::LspTextEdit> {
    if text.is_empty() {
        return Vec::new();
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let source_scan = scan_source(&normalized);
    let raw_lines: Vec<&str> = normalized.split('\n').collect();
    let masked_lines: Vec<&str> = source_scan.masked_code.split('\n').collect();
    let mut stack: Vec<(IndentDelim, usize)> = Vec::new();
    let mut edits = Vec::new();
    let effective_end_line = if range.end.character == 0 && range.end.line > range.start.line {
        range.end.line - 1
    } else {
        range.end.line
    };

    let mut asm_block_depth: Option<usize> = None;
    let mut in_asm_arm = false;
    let mut cont_depth = 0usize;
    let mut rhs_cont = false;
    for (line_index, raw_line) in raw_lines.iter().enumerate() {
        let protection = source_scan.lines[line_index];
        let masked_line = masked_lines.get(line_index).copied().unwrap_or("");
        let line_num = line_index as u32;

        if in_asm_arm {
            if is_asm_arm_close(masked_line) {
                in_asm_arm = false;
                if line_num >= range.start.line && line_num <= effective_end_line {
                    let indent_depth = indent_depth_for_line(&stack, masked_line);
                    let formatted_line =
                        format!("{}{}", options.indent_unit(indent_depth), raw_line.trim());
                    if formatted_line != *raw_line {
                        let line_utf16_len = raw_line.encode_utf16().count() as u32;
                        edits.push(crate::LspTextEdit {
                            range: LspRange {
                                start: LspPosition {
                                    line: line_num,
                                    character: 0,
                                },
                                end: LspPosition {
                                    line: line_num,
                                    character: line_utf16_len,
                                },
                            },
                            new_text: formatted_line,
                        });
                    }
                }
                update_delim_stack(&mut stack, masked_line, line_index);
                if asm_block_depth.is_some_and(|d| stack.len() < d) {
                    asm_block_depth = None;
                }
                cont_depth = 0;
                rhs_cont = false;
            }
            continue;
        }

        if line_num >= range.start.line
            && line_num <= effective_end_line
            && !protection.starts_protected
        {
            let trimmed = raw_line.trim();
            let formatted_line = if trimmed.is_empty() {
                String::new()
            } else {
                let base_depth = indent_depth_for_line(&stack, masked_line);
                let extra_cont = if line_starts_with_closing_brace(masked_line) {
                    0
                } else if cont_depth == 0 && line_starts_with_continuation_op(masked_line) {
                    1
                } else {
                    cont_depth + usize::from(rhs_cont)
                };
                let indent_depth = base_depth + extra_cont;
                let indent = options.indent_unit(indent_depth);
                let content = if protection.ends_protected {
                    raw_line.trim_start()
                } else {
                    trimmed
                };
                format!("{indent}{content}")
            };
            if formatted_line != *raw_line {
                let line_utf16_len = raw_line.encode_utf16().count() as u32;
                edits.push(crate::LspTextEdit {
                    range: LspRange {
                        start: LspPosition {
                            line: line_num,
                            character: 0,
                        },
                        end: LspPosition {
                            line: line_num,
                            character: line_utf16_len,
                        },
                    },
                    new_text: formatted_line,
                });
            }
        }
        let opens_asm = is_asm_decl_open(masked_line);
        update_delim_stack(&mut stack, masked_line, line_index);
        if opens_asm && asm_block_depth.is_none() {
            asm_block_depth = Some(stack.len());
        } else if asm_block_depth.is_some_and(|d| stack.len() < d) {
            asm_block_depth = None;
        }
        if asm_block_depth.is_some() && is_asm_arm_open(masked_line) {
            in_asm_arm = true;
            cont_depth = 0;
            rhs_cont = false;
        } else if raw_line.trim().is_empty() {
            cont_depth = 0;
            rhs_cont = false;
        } else {
            update_continuation_state(masked_line, &mut cont_depth, &mut rhs_cont);
        }
    }
    edits
}

pub fn on_type_newline_edits(
    text: &str,
    target_line: u32,
    options: FormatOptions,
) -> Vec<crate::LspTextEdit> {
    if text.is_empty() {
        return Vec::new();
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let source_scan = scan_source(&normalized);
    let raw_lines: Vec<&str> = normalized.split('\n').collect();
    let masked_lines: Vec<&str> = source_scan.masked_code.split('\n').collect();
    let target_idx = target_line as usize;
    if target_idx >= raw_lines.len() {
        return Vec::new();
    }
    let mut stack: Vec<(IndentDelim, usize)> = Vec::new();
    let mut asm_block_depth: Option<usize> = None;
    let mut in_asm_arm = false;
    let mut cont_depth: usize = 0;
    let mut rhs_cont = false;
    for (line_index, raw_line) in raw_lines.iter().enumerate() {
        let protection = source_scan.lines[line_index];
        let masked_line = masked_lines.get(line_index).copied().unwrap_or("");
        if line_index == target_idx {
            if in_asm_arm || protection.starts_protected {
                return Vec::new();
            }
            let trimmed = raw_line.trim();
            let base_depth =
                indent_depth_for_line(&stack, if trimmed.is_empty() { "" } else { masked_line });
            let extra_cont = if !trimmed.is_empty() && line_starts_with_closing_brace(masked_line) {
                0
            } else if cont_depth == 0
                && !trimmed.is_empty()
                && line_starts_with_continuation_op(masked_line)
            {
                1
            } else {
                cont_depth + usize::from(rhs_cont)
            };
            let indent = options.indent_unit(base_depth + extra_cont);
            let desired = if trimmed.is_empty() {
                indent
            } else {
                let content = if protection.ends_protected {
                    raw_line.trim_start()
                } else {
                    trimmed
                };
                format!("{indent}{content}")
            };
            if desired == *raw_line {
                return Vec::new();
            }
            let line_utf16_len = raw_line.encode_utf16().count() as u32;
            return vec![crate::LspTextEdit {
                range: LspRange {
                    start: LspPosition {
                        line: target_line,
                        character: 0,
                    },
                    end: LspPosition {
                        line: target_line,
                        character: line_utf16_len,
                    },
                },
                new_text: desired,
            }];
        }
        if in_asm_arm {
            if is_asm_arm_close(masked_line) {
                in_asm_arm = false;
                update_delim_stack(&mut stack, masked_line, line_index);
                if asm_block_depth.is_some_and(|d| stack.len() < d) {
                    asm_block_depth = None;
                }
                cont_depth = 0;
                rhs_cont = false;
            }
            continue;
        }
        let opens_asm = is_asm_decl_open(masked_line);
        update_delim_stack(&mut stack, masked_line, line_index);
        if opens_asm && asm_block_depth.is_none() {
            asm_block_depth = Some(stack.len());
        } else if asm_block_depth.is_some_and(|d| stack.len() < d) {
            asm_block_depth = None;
        }
        if asm_block_depth.is_some() && is_asm_arm_open(masked_line) {
            in_asm_arm = true;
            cont_depth = 0;
            rhs_cont = false;
        } else if raw_line.trim().is_empty() {
            cont_depth = 0;
            rhs_cont = false;
        } else {
            update_continuation_state(masked_line, &mut cont_depth, &mut rhs_cont);
        }
    }
    Vec::new()
}

pub fn format_document_check(path: &std::path::Path) -> EditorResult<FormatResult> {
    let canonical = path.canonicalize().map_err(|error| {
        EditorError::new(
            EditorErrorKind::InvalidDocumentPath,
            format!("failed to resolve '{}': {error}", path.display()),
        )
    })?;
    let source = std::fs::read_to_string(&canonical).map_err(|error| {
        EditorError::new(
            EditorErrorKind::InvalidDocumentPath,
            format!("failed to read '{}': {error}", canonical.display()),
        )
    })?;
    if canonical.extension().and_then(|e| e.to_str()) == Some("asm") {
        return Ok(FormatResult {
            canonical_path: canonical,
            formatted: source.clone(),
            original: source,
            changed: false,
        });
    }
    let formatted = format_document(&source);
    let changed = formatted != source;
    Ok(FormatResult {
        canonical_path: canonical,
        original: source,
        formatted,
        changed,
    })
}

pub fn format_unified_diff(path: &std::path::Path, original: &str, formatted: &str) -> String {
    if original == formatted {
        return String::new();
    }
    let a: Vec<&str> = original.lines().collect();
    let b: Vec<&str> = formatted.lines().collect();
    let n = a.len();
    let m = b.len();

    // Trim common prefix and suffix to bound LCS table size on large files.
    let mut prefix = 0usize;
    while prefix < n && prefix < m && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (n - prefix) && suffix < (m - prefix) && a[n - 1 - suffix] == b[m - 1 - suffix] {
        suffix += 1;
    }

    let a_mid = &a[prefix..n - suffix];
    let b_mid = &b[prefix..m - suffix];
    let mut ops: Vec<(char, &str)> = Vec::new();
    for &line in &a[..prefix] {
        ops.push((' ', line));
    }

    if a_mid.len().saturating_mul(b_mid.len()) <= 250_000 {
        let rows = a_mid.len() + 1;
        let cols = b_mid.len() + 1;
        let mut dp = vec![0u32; rows * cols];
        for i in (0..a_mid.len()).rev() {
            for j in (0..b_mid.len()).rev() {
                dp[i * cols + j] = if a_mid[i] == b_mid[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < a_mid.len() && j < b_mid.len() {
            if a_mid[i] == b_mid[j] {
                ops.push((' ', a_mid[i]));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push(('-', a_mid[i]));
                i += 1;
            } else {
                ops.push(('+', b_mid[j]));
                j += 1;
            }
        }
        while i < a_mid.len() {
            ops.push(('-', a_mid[i]));
            i += 1;
        }
        while j < b_mid.len() {
            ops.push(('+', b_mid[j]));
            j += 1;
        }
    } else {
        for &line in a_mid {
            ops.push(('-', line));
        }
        for &line in b_mid {
            ops.push(('+', line));
        }
    }

    for &line in &a[n - suffix..] {
        ops.push((' ', line));
    }

    let context = 3usize;
    let changed_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, (tag, _))| (*tag != ' ').then_some(idx))
        .collect();
    if changed_indices.is_empty() {
        // Line text matches under `.lines()`, so only line endings (`\r\n`) or trailing newline differ.
        let mut out = format!("--- a/{}\n+++ b/{}\n", path.display(), path.display());
        if let Some(last) = a.last() {
            let line_no = a.len();
            out.push_str(&format!("@@ -{line_no},1 +{line_no},1 @@\n"));
            out.push_str(&format!("-{last}\n"));
            if !original.ends_with('\n') {
                out.push_str("\\ No newline at end of file\n");
            } else if original.contains("\r\n") {
                out.push_str("\\ CRLF line endings normalized to LF\n");
            }
            out.push_str(&format!("+{last}\n"));
        }
        return out;
    }

    let mut out = format!("--- a/{}\n+++ b/{}\n", path.display(), path.display());
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for idx in changed_indices {
        let start = idx.saturating_sub(context);
        let end = (idx + context + 1).min(ops.len());
        if let Some(last) = hunks.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        hunks.push((start, end));
    }

    for (hunk_start, hunk_end) in hunks {
        let old_start = ops[..hunk_start].iter().filter(|(t, _)| *t != '+').count() + 1;
        let new_start = ops[..hunk_start].iter().filter(|(t, _)| *t != '-').count() + 1;
        let old_count = ops[hunk_start..hunk_end]
            .iter()
            .filter(|(t, _)| *t != '+')
            .count();
        let new_count = ops[hunk_start..hunk_end]
            .iter()
            .filter(|(t, _)| *t != '-')
            .count();
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for &(tag, line) in &ops[hunk_start..hunk_end] {
            out.push(tag);
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

pub fn format_document_in_place(path: &std::path::Path) -> EditorResult<FormatResult> {
    let result = format_document_check(path)?;
    if result.changed {
        std::fs::write(&result.canonical_path, &result.formatted).map_err(|error| {
            EditorError::new(
                EditorErrorKind::Internal,
                format!(
                    "failed to write '{}': {error}",
                    result.canonical_path.display()
                ),
            )
        })?;
    }
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatResult {
    pub canonical_path: std::path::PathBuf,
    pub original: String,
    pub formatted: String,
    pub changed: bool,
}

impl FormatResult {
    pub fn line_count(&self) -> usize {
        self.formatted.lines().count()
    }

    pub fn changed_line_count(&self) -> usize {
        if self.original == self.formatted {
            return 0;
        }
        let original = self.original.split('\n').collect::<Vec<_>>();
        let formatted = self.formatted.split('\n').collect::<Vec<_>>();
        let shared = original.len().min(formatted.len());
        let mut changed = 0usize;
        for index in 0..shared {
            if original[index] != formatted[index] {
                changed += 1;
            }
        }
        (changed + original.len().abs_diff(formatted.len())).max(1)
    }
}

fn indent_depth_for_line(stack: &[(IndentDelim, usize)], masked_line: &str) -> usize {
    let mut depth = stack
        .iter()
        .filter(|(delim, _)| {
            matches!(
                delim,
                IndentDelim::Brace { indented: true }
                    | IndentDelim::Paren { indented: true }
                    | IndentDelim::Bracket { indented: true }
            )
        })
        .count();
    let mut preview: Vec<IndentDelim> = stack.iter().map(|(delim, _)| *delim).collect();
    for ch in masked_line.trim_start().chars() {
        match ch {
            '}' => {
                if let Some(pos) = preview
                    .iter()
                    .rposition(|d| matches!(d, IndentDelim::Brace { .. }))
                {
                    if matches!(preview.remove(pos), IndentDelim::Brace { indented: true }) {
                        depth = depth.saturating_sub(1);
                    }
                }
            }
            ')' => {
                if let Some(pos) = preview
                    .iter()
                    .rposition(|d| matches!(d, IndentDelim::Paren { .. }))
                {
                    if matches!(preview.remove(pos), IndentDelim::Paren { indented: true }) {
                        depth = depth.saturating_sub(1);
                    }
                }
            }
            ']' => {
                if let Some(pos) = preview
                    .iter()
                    .rposition(|d| matches!(d, IndentDelim::Bracket { .. }))
                {
                    if matches!(preview.remove(pos), IndentDelim::Bracket { indented: true }) {
                        depth = depth.saturating_sub(1);
                    }
                }
            }
            _ => break,
        }
    }
    depth
}

fn update_delim_stack(stack: &mut Vec<(IndentDelim, usize)>, masked_line: &str, line_index: usize) {
    for ch in masked_line.chars() {
        match ch {
            '{' => stack.push((IndentDelim::Brace { indented: true }, line_index)),
            '(' => stack.push((IndentDelim::Paren { indented: true }, line_index)),
            '[' => stack.push((IndentDelim::Bracket { indented: true }, line_index)),
            '}' => {
                if let Some(pos) = stack
                    .iter()
                    .rposition(|(d, _)| matches!(d, IndentDelim::Brace { .. }))
                {
                    stack.remove(pos);
                }
            }
            ')' => {
                if let Some(pos) = stack
                    .iter()
                    .rposition(|(d, _)| matches!(d, IndentDelim::Paren { .. }))
                {
                    stack.remove(pos);
                }
            }
            ']' => {
                if let Some(pos) = stack
                    .iter()
                    .rposition(|(d, _)| matches!(d, IndentDelim::Bracket { .. }))
                {
                    stack.remove(pos);
                }
            }
            _ => {}
        }
    }
    let mut saw_indent_on_line = false;
    for (delim, opened_line) in stack.iter_mut().rev() {
        if *opened_line == line_index {
            match delim {
                IndentDelim::Brace { indented }
                | IndentDelim::Paren { indented }
                | IndentDelim::Bracket { indented } => {
                    if saw_indent_on_line {
                        *indented = false;
                    } else {
                        saw_indent_on_line = true;
                    }
                }
            }
        }
    }
}

fn whole_document_range(text: &str) -> LspRange {
    let mut line = 0u32;
    let mut character = 0u32;
    for ch in text.chars() {
        if ch == '\n' {
            line += 1;
            character = 0;
        } else if ch != '\r' {
            character += ch.len_utf16() as u32;
        }
    }
    LspRange {
        start: LspPosition {
            line: 0,
            character: 0,
        },
        end: LspPosition { line, character },
    }
}

#[cfg(test)]
mod tests {
    use super::{format_document, formatting_edit};
    use std::path::PathBuf;

    fn fixture(name: &str) -> String {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formatter");
        std::fs::read_to_string(root.join(name)).expect("formatter fixture should load")
    }

    #[test]
    fn formatter_matches_record_fixture_snapshot() {
        let source = fixture("record.misformatted.fol");
        let expected = fixture("record.formatted.fol");

        assert_eq!(format_document(&source), expected);
    }

    #[test]
    fn formatting_edits_end_at_utf16_document_positions() {
        let edit = formatting_edit("😀").expect("unterminated source should be formatted");
        assert_eq!(edit.range.end.line, 0);
        assert_eq!(edit.range.end.character, 2);
    }

    #[test]
    fn formatter_matches_proof_fixture_snapshot() {
        let source = fixture("proof.misformatted.fol");
        let expected = fixture("proof.formatted.fol");

        assert_eq!(format_document(&source), expected);
    }

    #[test]
    fn formatter_matches_when_fixture_snapshot() {
        let source = fixture("when.misformatted.fol");
        let expected = fixture("when.formatted.fol");

        assert_eq!(format_document(&source), expected);
    }

    #[test]
    fn formatter_matches_build_fixture_snapshot() {
        let source = fixture("build.misformatted.fol");
        let expected = fixture("build.formatted.fol");

        assert_eq!(format_document(&source), expected);
    }

    #[test]
    fn formatter_matches_import_fixture_snapshot() {
        let source = fixture("imports.misformatted.fol");
        let expected = fixture("imports.formatted.fol");

        assert_eq!(format_document(&source), expected);
    }

    #[test]
    fn formatter_matches_alias_fixture_snapshot() {
        let source = fixture("alias.misformatted.fol");
        let expected = fixture("alias.formatted.fol");

        assert_eq!(format_document(&source), expected);
    }

    #[test]
    fn formatter_matches_nested_fixture_snapshot() {
        let source = fixture("nested.misformatted.fol");
        let expected = fixture("nested.formatted.fol");

        assert_eq!(format_document(&source), expected);
    }

    #[test]
    fn formatter_matches_broken_fixture_snapshot() {
        let source = fixture("broken.misformatted.fol");
        let expected = fixture("broken.formatted.fol");

        assert_eq!(format_document(&source), expected);
    }

    #[test]
    fn formatter_preserves_v3_memory_and_processor_surfaces() {
        let source = "fun[] coordinate(counter: mux[Counter]): int / int = {\n\
        @var owner: Node = { value = 1 };\n\
        var[bor] view: Node = [bor]owner;\n\
        var pointer: ptr[shared, Node] = &view;\n\
        var inner: ptr[int] = &seed;\n\
        var outer: ptr[ptr[int]] = &inner;\n\
        var extracted: ptr[int] = *outer;\n\
        var[bor] pointer_view: ptr[int] = extracted;\n\
        inspect(pointer_view);\n\
        inspect(pointer_view);\n\
        !pointer_view;\n\
        dfr {\n\
        [end]view;\n\
        };\n\
        edf {\n\
        var ignored: int = 0;\n\
        };\n\
        var channel: chn[int];\n\
        [>]std::io::echo_int(worker(channel[tx]));\n\
        var pending = std::fmt::digit_count(work(1)) | async;\n\
        select {};\n\
        return pending | await;\n\
        };\n";
        let expected = concat!(
            "fun[] coordinate(counter: mux[Counter]): int / int = {\n",
            "    @var owner: Node = { value = 1 };\n",
            "    var[bor] view: Node = [bor]owner;\n",
            "    var pointer: ptr[shared, Node] = &view;\n",
            "    var inner: ptr[int] = &seed;\n",
            "    var outer: ptr[ptr[int]] = &inner;\n",
            "    var extracted: ptr[int] = *outer;\n",
            "    var[bor] pointer_view: ptr[int] = extracted;\n",
            "    inspect(pointer_view);\n",
            "    inspect(pointer_view);\n",
            "    !pointer_view;\n",
            "    dfr {\n",
            "        [end]view;\n",
            "    };\n",
            "    edf {\n",
            "        var ignored: int = 0;\n",
            "    };\n",
            "    var channel: chn[int];\n",
            "    [>]std::io::echo_int(worker(channel[tx]));\n",
            "    var pending = std::fmt::digit_count(work(1)) | async;\n",
            "    select {};\n",
            "    return pending | await;\n",
            "};\n",
        );

        assert_eq!(format_document(source), expected);
        assert_eq!(format_document(expected), expected);
    }

    #[test]
    fn formatter_ignores_braces_inside_comments_and_multiline_quotes() {
        let source = concat!(
            "fun[] main(): int = {\n",
            "` comment {\n",
            "  } still comment `\n",
            "/* compatibility {\n",
            "   } comment */\n",
            "// { } line comment\n",
            "var cooked = \"text {\n",
            " one } text\";\n",
            "var raw = 'text {\n",
            "  two } text';\n",
            "return 0;\n",
            "};\n",
        );
        let expected = concat!(
            "fun[] main(): int = {\n",
            "    ` comment {\n",
            "  } still comment `\n",
            "    /* compatibility {\n",
            "   } comment */\n",
            "    // { } line comment\n",
            "    var cooked = \"text {\n",
            " one } text\";\n",
            "    var raw = 'text {\n",
            "  two } text';\n",
            "    return 0;\n",
            "};\n",
        );

        assert_eq!(format_document(source), expected);
        assert_eq!(format_document(expected), expected);
    }

    #[test]
    fn formatter_preserves_unclosed_multiline_payload_tail() {
        let source = "fun[] main(): int = {\nvar text = \"one {\n\n";
        let expected = "fun[] main(): int = {\n    var text = \"one {\n\n";

        assert_eq!(format_document(source), expected);
        assert!(!format_document(source).ends_with(";\n"));
    }

    #[test]
    fn formatter_terminates_a_closed_multiline_quote_on_the_final_line() {
        let source = "var text: str = \"first\nsecond\"";
        let expected = "var text: str = \"first\nsecond\";\n";

        assert_eq!(format_document(source), expected);
        assert_eq!(format_document(expected), expected);
    }

    #[test]
    fn formatter_places_the_final_terminator_before_trailing_comments() {
        let cases = [
            (
                "var value: int = 1 // keep me",
                "var value: int = 1; // keep me\n",
            ),
            (
                "var value: int = 1 /* keep me */",
                "var value: int = 1; /* keep me */\n",
            ),
            (
                "var value: int = 1 ` keep me `",
                "var value: int = 1; ` keep me `\n",
            ),
            (
                "var value: int = 1; // keep me",
                "var value: int = 1; // keep me\n",
            ),
        ];

        for (source, expected) in cases {
            assert_eq!(format_document(source), expected, "{source:?}");
            assert_eq!(format_document(expected), expected, "{source:?}");
        }
    }

    #[test]
    fn formatter_is_idempotent_on_formatted_output() {
        let fixtures = [
            "record.formatted.fol",
            "when.formatted.fol",
            "build.formatted.fol",
            "imports.formatted.fol",
            "alias.formatted.fol",
            "nested.formatted.fol",
            "broken.formatted.fol",
            "proof.formatted.fol",
        ];

        for fixture_name in fixtures {
            let expected = fixture(fixture_name);

            assert_eq!(format_document(&expected), expected);
        }
    }

    #[test]
    fn formatting_edit_returns_full_document_edit_only_when_needed() {
        let source = fixture("when.misformatted.fol");
        let expected = fixture("when.formatted.fol");

        let edit = formatting_edit(&source).expect("misformatted source should need an edit");
        assert_eq!(edit.new_text, expected);
        assert_eq!(formatting_edit(&expected), None);
    }

    #[test]
    fn formatter_normalizes_crlf_trailing_space_and_final_newline() {
        let source = "fun[] main(): int = {\r\n    return 7;   \r\n};";

        assert_eq!(
            format_document(source),
            "fun[] main(): int = {\n    return 7;\n};\n"
        );
    }

    #[test]
    fn formatter_collapses_blank_line_runs_and_leading_blank_lines() {
        let source = "\n\nfun[] helper(): int = {\n    return 7;\n};

\nfun[] main(): int = {\n    return helper();\n};\n";

        assert_eq!(
            format_document(source),
            "fun[] helper(): int = {\n    return 7;\n};

fun[] main(): int = {\n    return helper();\n};\n"
        );
    }

    #[test]
    fn formatting_edit_range_covers_the_original_whole_document() {
        let source = "fun[] main(): int = {\r\nreturn 7;\r\n};";
        let edit = formatting_edit(source).expect("source should need formatting");

        assert_eq!(edit.range.start.line, 0);
        assert_eq!(edit.range.start.character, 0);
        assert_eq!(edit.range.end.line, 2);
        assert_eq!(edit.range.end.character, 2);
    }

    #[test]
    fn formatter_indents_nested_call_with_brace_records_cleanly() {
        let source = concat!(
            "pro[] build(): non = {\n",
            "outer(\n",
            "inner({\n",
            "x = 1,\n",
            "}),\n",
            "second,\n",
            ");\n",
            "foo({ x = 1 },\n",
            "y,\n",
            ");\n",
            "};\n",
        );
        let expected = concat!(
            "pro[] build(): non = {\n",
            "    outer(\n",
            "        inner({\n",
            "            x = 1,\n",
            "        }),\n",
            "        second,\n",
            "    );\n",
            "    foo({ x = 1 },\n",
            "        y,\n",
            "    );\n",
            "};\n",
        );

        assert_eq!(format_document(source), expected);
        assert_eq!(format_document(expected), expected);
    }

    #[test]
    fn formatter_preserves_unclosed_parens_honors_options_and_supports_range_formatting() {
        use super::{format_document_with_options, range_formatting_edits, FormatOptions};
        use crate::{LspPosition, LspRange};
        let incomplete = "fun[] main(a: int\n";
        assert_eq!(format_document(incomplete), "fun[] main(a: int\n");

        let source = "fun[] main(): int = {\nreturn 1;\n};\n";
        let two_spaces = format_document_with_options(
            source,
            FormatOptions {
                tab_size: 2,
                insert_spaces: true,
            },
        );
        assert_eq!(two_spaces, "fun[] main(): int = {\n  return 1;\n};\n");

        let tabbed = format_document_with_options(
            source,
            FormatOptions {
                tab_size: 4,
                insert_spaces: false,
            },
        );
        assert_eq!(tabbed, "fun[] main(): int = {\n\treturn 1;\n};\n");

        let edits = range_formatting_edits(
            "fun[] main(): int = {\nreturn 1;\nvar x = 2;\n};\n",
            LspRange {
                start: LspPosition {
                    line: 1,
                    character: 0,
                },
                end: LspPosition {
                    line: 1,
                    character: 9,
                },
            },
            FormatOptions::default(),
        );
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].range.start.line, 1);
        assert_eq!(edits[0].new_text, "    return 1;");

        // Inline asm[] raw blocks preserve labels and `;` comments with braces intact
        let asm_fol = concat!(
            "asm[] fast(x: int[64]): int[64] = {\n",
            "    x86_64 = {\n",
            ".loop:\n",
            "        mov $ret, $x ; comment with { brace }\n",
            "        ret\n",
            "    };\n",
            "};\n",
            "fun[] main(): int = {\n",
            "return 0;\n",
            "};\n",
        );
        let formatted_asm = format_document(asm_fol);
        assert!(formatted_asm.contains("\n.loop:\n"), "{formatted_asm}");
        assert!(
            formatted_asm.contains("    return 0;\n"),
            "asm comment brace must not break following FOL indent: {formatted_asm}"
        );

        // Unified diff emits standard @@ -a,b +c,d @@ hunks
        let diff = super::format_unified_diff(
            std::path::Path::new("main.fol"),
            "fun[] main(): int = {\nreturn 0;\n};\n",
            "fun[] main(): int = {\n    return 0;\n};\n",
        );
        assert!(
            diff.contains("--- a/main.fol") && diff.contains("@@ -1,3 +1,3 @@"),
            "{diff}"
        );
    }

    #[test]
    fn formatter_preserves_std_library_and_fixes_phase6_edge_cases() {
        let thm = concat!(
            "thm[exp] clamp_int_in_range(v, lo, hi: int):\n",
            "    lo <= hi -> lo <= clamp_int(v, lo, hi) and clamp_int(v, lo, hi) <= hi = prf {\n",
            "    fix h;\n",
            "    lia;\n",
            "};\n",
        );
        assert_eq!(format_document(thm), thm);

        assert_eq!(
            format_document("fun[] main(): int = {\n    var x: int = \n"),
            "fun[] main(): int = {\n    var x: int =\n"
        );
        assert_eq!(format_document("var x: int = "), "var x: int =\n");

        let crlf_diff = super::format_unified_diff(
            std::path::Path::new("demo.fol"),
            "fun[] main(): int = { return 0; };\r\n",
            "fun[] main(): int = { return 0; };\n",
        );
        assert!(!crlf_diff.is_empty(), "CRLF diff must not be empty");
        let no_nl = super::FormatResult {
            canonical_path: std::path::PathBuf::from("demo.fol"),
            original: "fun[] main(): int = { return 0; };".to_string(),
            formatted: "fun[] main(): int = { return 0; };\n".to_string(),
            changed: true,
        };
        assert_eq!(no_nl.changed_line_count(), 1);

        let range_src = "fun[] main(): int = {\nreturn 1;\nreturn 2;\n};\n";
        let edits = super::range_formatting_edits(
            range_src,
            crate::LspRange {
                start: crate::LspPosition {
                    line: 1,
                    character: 0,
                },
                end: crate::LspPosition {
                    line: 2,
                    character: 0,
                },
            },
            super::FormatOptions::default(),
        );
        assert_eq!(edits.len(), 1, "line 2 must be excluded: {edits:?}");
        assert_eq!(edits[0].range.start.line, 1);

        let scan =
            crate::source_scan::scan_source("/*/ still comment { */ fun[] main(): int = {};\n");
        assert_eq!(
            scan.braces.len(),
            2,
            "brace inside /*/ comment must be ignored"
        );

        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .unwrap();
        let std_root = repo_root.join("lang/library/std");
        fn check_dir(dir: &std::path::Path, diffs: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    check_dir(&path, diffs);
                } else if path.extension().and_then(|e| e.to_str()) == Some("fol") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let once = format_document(&text);
                    let twice = format_document(&once);
                    assert_eq!(once, twice, "not idempotent: {}", path.display());
                    if once != text {
                        diffs.push(path.display().to_string());
                    }
                }
            }
        }
        let mut diffs = Vec::new();
        check_dir(&std_root, &mut diffs);
        assert!(
            diffs.is_empty(),
            "std/ files had formatter diffs ({}):\n{}",
            diffs.len(),
            diffs.join("\n")
        );
    }
}
