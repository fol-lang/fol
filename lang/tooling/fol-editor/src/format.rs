use crate::source_scan::{scan_source, SourceScan};
use crate::{EditorError, EditorErrorKind, EditorResult, LspPosition, LspRange, LspTextEdit};
use std::collections::HashSet;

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
    fn indent_text(&self, indent: Indent) -> String {
        if self.insert_spaces {
            " ".repeat(self.width(indent))
        } else {
            "\t".repeat(indent.depth) + &" ".repeat(indent.pad)
        }
    }

    fn width(&self, indent: Indent) -> usize {
        indent.depth * self.tab_size.max(1) + indent.pad
    }

    fn written_column(&self, line: &str) -> usize {
        line.chars()
            .take_while(|ch| ch.is_whitespace())
            .map(|ch| if ch == '\t' { self.tab_size.max(1) } else { 1 })
            .sum()
    }
}

/// Nesting depth plus the spaces that line text up inside a delimiter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Indent {
    depth: usize,
    pad: usize,
}

impl Indent {
    fn deeper(self, levels: usize) -> Self {
        Self {
            depth: self.depth + levels,
            ..self
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delim {
    Root,
    Brace,
    Paren,
    Bracket,
}

/// Where one source line belongs in the formatted document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineLayout {
    /// The line starts inside a quote or a block comment.
    Protected,
    /// The line is assembly text inside an `asm[]` declaration.
    Asm,
    /// The line is empty; typed code would go at this indent.
    Blank(Indent),
    /// The line is code or a comment at this indent.
    Code(Indent),
}

struct DocumentLayout {
    lines: Vec<LineLayout>,
    /// The document ends with a finished item that has no `;` yet.
    needs_terminator: bool,
}

/// One open delimiter and the state of the item being written inside it.
struct Frame<'a> {
    delim: Delim,
    open_line: usize,
    /// Indent of the lines inside the delimiter, and of its closing line.
    inner: Indent,
    close: Indent,
    /// Written column and indent of text aligned with the text after the opener.
    aligned: Option<(usize, Indent)>,
    /// Whether `,` ends an item. False in braces that also use `;`.
    comma_ends: bool,
    /// The braces hold the target arms of an `asm[]` declaration.
    asm_arms: bool,
    /// An item has started and has not ended yet.
    open_item: bool,
    item_word: &'a str,
    item_line: usize,
    item_indent: Indent,
    item_column: usize,
    /// Written column and indent of the item's lines, each deeper than the
    /// last. `None` is shallower than any column.
    levels: Vec<(Option<usize>, Indent)>,
    /// The item so far is a declaration word and its `[...]` options.
    options_only: bool,
    /// The last token cannot end an item.
    dangling: bool,
    /// The last token can stand before a body `{`.
    before_body: bool,
    /// The last token was a `}` that may have closed the item.
    after_brace: bool,
}

impl<'a> Frame<'a> {
    fn new(delim: Delim, open_line: usize, close: Indent, inner: Indent, comma_ends: bool) -> Self {
        Self {
            delim,
            open_line,
            inner,
            close,
            aligned: None,
            comma_ends,
            asm_arms: false,
            open_item: false,
            item_word: "",
            item_line: open_line,
            item_indent: inner,
            item_column: 0,
            levels: Vec::new(),
            options_only: false,
            dangling: false,
            before_body: false,
            after_brace: false,
        }
    }

    fn is_block(&self) -> bool {
        matches!(self.delim, Delim::Root | Delim::Brace)
    }

    fn end_item(&mut self) {
        self.open_item = false;
        self.item_word = "";
        self.levels.clear();
        self.options_only = false;
        self.dangling = false;
        self.before_body = false;
        self.after_brace = false;
    }

    /// Indent of a line that continues the item and was written at `column`:
    /// one deeper than the nearest line above that it was written deeper than.
    fn continue_at(&mut self, column: usize) -> Indent {
        while matches!(self.levels.last(), Some((written, _)) if *written >= Some(column)) {
            self.levels.pop();
        }
        let indent = match self.levels.last() {
            Some((_, above)) => above.deeper(1),
            None => self.inner,
        };
        self.levels.push((Some(column), indent));
        indent
    }

    /// Indent of new text typed below an unfinished item.
    fn typed_continuation(&self) -> Indent {
        match self.levels.last() {
            Some((None, item)) => item.deeper(1),
            Some((_, above)) => *above,
            None => self.inner,
        }
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn is_operator_char(ch: char) -> bool {
    "+-*/%|&=<>!:.".contains(ch)
}

fn leading_run(code: &str, accept: fn(char) -> bool) -> &str {
    &code[..code.find(|ch| !accept(ch)).unwrap_or(code.len())]
}

fn is_dangling_word(word: &str) -> bool {
    matches!(
        word,
        "and" | "or" | "xor" | "nor" | "nand" | "not" | "return" | "report" | "as" | "in" | "prf"
    )
}

/// Words that start a new item when the item above has no terminator.
fn is_item_word(word: &str) -> bool {
    matches!(
        word,
        "fun"
            | "pro"
            | "thm"
            | "log"
            | "typ"
            | "ali"
            | "std"
            | "var"
            | "con"
            | "use"
            | "def"
            | "seg"
            | "asm"
            | "return"
            | "report"
            | "break"
            | "if"
            | "when"
            | "loop"
            | "each"
            | "for"
            | "while"
            | "select"
            | "dfr"
            | "edf"
    )
}

/// Statements and proof tactics whose `{` opens a body, not a value.
fn has_body(word: &str) -> bool {
    matches!(
        word,
        "if" | "when"
            | "loop"
            | "each"
            | "for"
            | "while"
            | "select"
            | "clc"
            | "cas"
            | "ind"
            | "dfr"
            | "edf"
    )
}

/// Whether the line starts with an operator that joins it to the line above
/// and that never starts an item of its own.
fn starts_with_joining_operator(code: &str) -> bool {
    let word = leading_run(code, is_word_char);
    if !word.is_empty() {
        return matches!(word, "and" | "or" | "xor" | "nor" | "nand");
    }
    let operator = leading_run(code, is_operator_char);
    matches!(
        operator,
        "+" | "/"
            | "%"
            | "|"
            | "||"
            | "&&"
            | "="
            | "=="
            | "!="
            | "<"
            | "<="
            | ">"
            | ">="
            | "->"
            | "<->"
            | "=>"
    ) && code[operator.len()..].starts_with(char::is_whitespace)
}

/// Whether the line opens a quantifier such as `all x: int,`, whose `,` does
/// not end the item.
fn is_quantifier_header(code: &str) -> bool {
    (code.starts_with("all ") || code.starts_with("exi ")) && code.ends_with(',')
}

/// Whether the braces that open before `code` hold target arms such as
/// `x86_64+avx2 = {`, not assembly text.
fn holds_asm_arms(code: &str) -> bool {
    let code = code.trim_start();
    let arm = leading_run(code, |ch| {
        is_word_char(ch) || ch.is_whitespace() || ch == '+' || ch == '.'
    });
    code[arm.len()..].starts_with('=')
        && arm.split('+').all(|part| {
            let part = part.trim();
            !part.is_empty() && !part.contains(char::is_whitespace)
        })
}

/// The source with comments blanked out and quoted text replaced by `_`, at
/// the same offsets, so that a quoted value still counts as a token.
fn code_shape(scan: &SourceScan) -> String {
    let masked = scan.masked_code.as_bytes();
    let mut shape = String::with_capacity(masked.len());
    for (offset, ch) in scan.comment_masked_code.char_indices() {
        if masked[offset] == b' ' && !ch.is_whitespace() {
            shape.extend(std::iter::repeat_n('_', ch.len_utf8()));
        } else {
            shape.push(ch);
        }
    }
    shape
}

/// Offsets of the `{` whose own contents use `;`.
fn statement_braces(shape: &str) -> HashSet<usize> {
    let mut open: Vec<(char, usize)> = Vec::new();
    let mut found = HashSet::new();
    for (offset, ch) in shape.char_indices() {
        match ch {
            '{' | '(' | '[' => open.push((ch, offset)),
            '}' => while matches!(open.pop(), Some((delim, _)) if delim != '{') {},
            ')' => {
                open.pop_if(|(delim, _)| *delim == '(');
            }
            ']' => {
                open.pop_if(|(delim, _)| *delim == '[');
            }
            ';' => {
                if let Some(('{', brace)) = open.last() {
                    found.insert(*brace);
                }
            }
            _ => {}
        }
    }
    found
}

/// The open frame that a closing delimiter belongs to. A `)` or `]` never
/// reaches past the innermost brace.
fn matching_frame(stack: &[Frame<'_>], ch: char) -> Option<usize> {
    let delim = match ch {
        '}' => Delim::Brace,
        ')' => Delim::Paren,
        ']' => Delim::Bracket,
        _ => return None,
    };
    let position = stack.iter().rposition(|frame| frame.delim == delim)?;
    let crosses_brace = delim != Delim::Brace
        && stack[position..]
            .iter()
            .any(|frame| frame.delim == Delim::Brace);
    (!crosses_brace).then_some(position)
}

/// Compute where every line belongs. Whole-document, range and on-type
/// formatting all take their indentation from here.
fn layout_document(lines: &[&str], scan: &SourceScan, options: FormatOptions) -> DocumentLayout {
    let shape = code_shape(scan);
    let statement_braces = statement_braces(&shape);
    let root = Frame::new(
        Delim::Root,
        usize::MAX,
        Indent::default(),
        Indent::default(),
        false,
    );
    let mut stack = vec![root];
    let mut layout = Vec::with_capacity(lines.len());
    let mut in_asm = false;
    let mut after_blank = false;
    let mut next_offset = 0usize;

    for (line, line_shape) in shape.split('\n').enumerate() {
        let indent = line_shape.len() - line_shape.trim_start().len();
        let line_offset = next_offset + indent;
        next_offset += line_shape.len() + 1;
        let code = line_shape.trim();

        if in_asm {
            if !matches!(code, "}" | "};") {
                layout.push(LineLayout::Asm);
                continue;
            }
            in_asm = false;
        }

        let level = stack.len() - 1;
        let top = &mut stack[level];
        let starts_protected = scan.lines[line].starts_protected;
        if lines[line].trim().is_empty() && !starts_protected {
            let typed = if top.is_block() && top.open_item && top.dangling {
                top.typed_continuation()
            } else {
                top.inner
            };
            layout.push(LineLayout::Blank(typed));
            after_blank = true;
            continue;
        }

        // Find the indent of this line.
        let column = options.written_column(lines[line]);
        let first = code.chars().next().unwrap_or(' ');
        let mut continues = true;
        let line_indent = if let Some(position) = matching_frame(&stack, first) {
            stack[position].close
        } else {
            let top = &mut stack[level];
            let joins = starts_with_joining_operator(code);
            continues = if top.after_brace {
                joins
            } else if top.open_item {
                let restarts =
                    after_blank || top.is_block() && is_item_word(leading_run(code, is_word_char));
                joins || top.dangling || !restarts
            } else {
                false
            };
            let aligned = top.aligned.filter(|(written, _)| *written == column);
            if let Some((_, indent)) = aligned {
                let regular = top.continue_at(column);
                if options.width(regular) == options.width(indent) {
                    regular
                } else {
                    top.levels.pop();
                    top.levels.push((Some(column), indent));
                    indent
                }
            } else if !continues {
                top.inner
            } else if top.options_only || leading_run(code, is_word_char) == "else" {
                top.item_indent
            } else if top.is_block() && first == '{' {
                let deeper = top.dangling && column > top.item_column;
                top.item_indent.deeper(usize::from(deeper))
            } else if code.is_empty() {
                top.typed_continuation()
            } else {
                top.continue_at(column)
            }
        };
        layout.push(if starts_protected {
            LineLayout::Protected
        } else {
            LineLayout::Code(line_indent)
        });
        if code.is_empty() {
            continue;
        }

        let top = &mut stack[level];
        after_blank = false;
        if !continues {
            top.end_item();
        }

        // Follow the tokens of this line.
        let mut token_end = 0usize;
        for (at, ch) in code.char_indices() {
            if at < token_end || ch.is_whitespace() {
                continue;
            }
            if let Some(position) = matching_frame(&stack, ch) {
                stack.truncate(position);
                let parent = &mut stack[position - 1];
                parent.after_brace = ch == '}' && parent.is_block();
                parent.dangling = false;
                parent.before_body = ch == ')';
                continue;
            }
            let frame = stack.last_mut().expect("the root frame is never closed");
            frame.after_brace = false;
            match ch {
                '}' | ')' | ']' => continue,
                ';' => {
                    frame.end_item();
                    continue;
                }
                ',' if frame.comma_ends && !is_quantifier_header(code) => {
                    frame.end_item();
                    continue;
                }
                _ => {}
            }

            let rest = &code[at..];
            let token = if is_word_char(ch) {
                leading_run(rest, is_word_char)
            } else if is_operator_char(ch) {
                leading_run(rest, is_operator_char)
            } else {
                &rest[..ch.len_utf8()]
            };
            token_end = at + token.len();
            let before_body = frame.before_body;
            if !frame.open_item {
                frame.end_item();
                frame.open_item = true;
                frame.item_word = token;
                frame.item_line = line;
                frame.item_indent = line_indent;
                frame.item_column = column;
                frame.options_only = is_item_word(token) && !is_dangling_word(token);
                if frame.item_line != frame.open_line {
                    let written = (!frame.is_block()).then_some(column);
                    frame.levels.push((written, line_indent));
                }
            } else if ch != '[' {
                frame.options_only = false;
            }
            if !matches!(ch, '{' | '(' | '[') {
                frame.dangling = ch == ',' || is_operator_char(ch) || is_dangling_word(token);
                frame.before_body = matches!(token, "=" | "prf" | "else");
                continue;
            }

            let is_body = ch == '{'
                && at > 0
                && frame.is_block()
                && (before_body || has_body(frame.item_word))
                && frame.item_line != line;
            let close = if is_body {
                frame.item_indent
            } else {
                line_indent
            };
            let in_asm_item = frame.item_word == "asm";
            let in_asm_arm = frame.asm_arms && frame.item_word != "fallback";
            let (delim, comma_ends) = match ch {
                '{' => (
                    Delim::Brace,
                    !statement_braces.contains(&(line_offset + at)),
                ),
                '(' => (Delim::Paren, true),
                _ => (Delim::Bracket, true),
            };
            let mut opened = Frame::new(delim, line, close, close.deeper(1), comma_ends);
            let inside = &code[at + 1..];
            if !inside.trim().is_empty() {
                let text_at = at + 1 + inside.len() - inside.trim_start().len();
                let chars = code[..text_at].chars().count();
                let aligned = Indent {
                    pad: line_indent.pad + chars,
                    ..line_indent
                };
                if options.width(aligned) > options.width(opened.inner) {
                    opened.aligned = Some((column + chars, aligned));
                }
            }
            if ch == '{' && (in_asm_item || in_asm_arm) {
                opened.asm_arms = in_asm_item && holds_asm_arms(&shape[line_offset + at + 1..]);
                in_asm = !opened.asm_arms && token_end == code.len();
            }
            stack.push(opened);
        }
    }

    let root = &stack[0];
    DocumentLayout {
        lines: layout,
        needs_terminator: stack.len() == 1
            && !scan.terminal_unclosed
            && !root.dangling
            && root.open_item,
    }
}

/// Split a document into lines without their line endings. A `\r` before a
/// line feed inside a quote is part of the quoted value and stays.
fn source_lines<'a>(text: &'a str, scan: &SourceScan) -> Vec<&'a str> {
    text.split('\n')
        .zip(&scan.lines)
        .map(|(line, protection)| match line.strip_suffix('\r') {
            Some(rest) if !protection.ends_quoted => rest,
            _ => line,
        })
        .collect()
}

fn format_line(
    line: &str,
    layout: LineLayout,
    ends_protected: bool,
    options: FormatOptions,
) -> String {
    match layout {
        LineLayout::Protected => line.to_string(),
        LineLayout::Asm => line.trim_end().to_string(),
        LineLayout::Blank(_) => String::new(),
        LineLayout::Code(indent) => {
            let content = if ends_protected {
                line.trim_start()
            } else {
                line.trim()
            };
            format!("{}{content}", options.indent_text(indent))
        }
    }
}

pub fn format_document(text: &str) -> String {
    format_document_with_options(text, FormatOptions::default())
}

pub fn format_document_with_options(text: &str, options: FormatOptions) -> String {
    if text.is_empty() {
        return String::new();
    }
    let scan = scan_source(text);
    let source = source_lines(text, &scan);
    let layout = layout_document(&source, &scan, options);
    let terminator_line = layout
        .needs_terminator
        .then(|| {
            scan.comment_masked_code
                .split('\n')
                .enumerate()
                .filter(|(_, line)| !line.trim().is_empty())
                .last()
                .map(|(index, line)| (index, line.trim_end().len()))
        })
        .flatten();

    let mut output = String::with_capacity(text.len() + 1);
    let mut after_blank = true;
    for (index, line) in source.iter().enumerate() {
        let blank = matches!(layout.lines[index], LineLayout::Blank(_));
        if blank && after_blank {
            continue;
        }
        after_blank = blank;
        let ends_protected = scan.lines[index].ends_protected;
        match terminator_line {
            Some((last, end)) if last == index => {
                let terminated = format!("{};{}", &line[..end], &line[end..]);
                output.push_str(&format_line(
                    &terminated,
                    layout.lines[index],
                    ends_protected,
                    options,
                ));
            }
            _ => output.push_str(&format_line(
                line,
                layout.lines[index],
                ends_protected,
                options,
            )),
        }
        output.push('\n');
    }
    if scan.terminal_unclosed {
        if text.ends_with('\n') {
            output.pop();
        }
    } else {
        output.truncate(output.trim_end_matches('\n').len());
        if !output.is_empty() {
            output.push('\n');
        }
    }
    output
}

pub fn formatting_edit(text: &str) -> Option<LspTextEdit> {
    formatting_edit_with_options(text, FormatOptions::default())
}

pub fn formatting_edit_with_options(text: &str, options: FormatOptions) -> Option<LspTextEdit> {
    let formatted = format_document_with_options(text, options);
    if formatted == text {
        None
    } else {
        Some(LspTextEdit {
            range: whole_document_range(text),
            new_text: formatted,
        })
    }
}

fn line_edit(line: usize, original: &str, new_text: String) -> Option<LspTextEdit> {
    (new_text != original).then(|| LspTextEdit {
        range: LspRange {
            start: LspPosition {
                line: line as u32,
                character: 0,
            },
            end: LspPosition {
                line: line as u32,
                character: original.encode_utf16().count() as u32,
            },
        },
        new_text,
    })
}

pub fn range_formatting_edits(
    text: &str,
    range: LspRange,
    options: FormatOptions,
) -> Vec<LspTextEdit> {
    if text.is_empty() {
        return Vec::new();
    }
    let scan = scan_source(text);
    let source = source_lines(text, &scan);
    let layout = layout_document(&source, &scan, options);
    let start = range.start.line as usize;
    let end = if range.end.character == 0 && range.end.line > range.start.line {
        range.end.line as usize
    } else {
        range.end.line as usize + 1
    };
    (start..end.min(source.len()))
        .filter(|index| layout.lines[*index] != LineLayout::Asm)
        .filter_map(|index| {
            let formatted = format_line(
                source[index],
                layout.lines[index],
                scan.lines[index].ends_protected,
                options,
            );
            line_edit(index, source[index], formatted)
        })
        .collect()
}

pub fn on_type_newline_edits(
    text: &str,
    target_line: u32,
    options: FormatOptions,
) -> Vec<LspTextEdit> {
    let scan = scan_source(text);
    let source = source_lines(text, &scan);
    let index = target_line as usize;
    let Some(line) = source.get(index) else {
        return Vec::new();
    };
    let layout = layout_document(&source, &scan, options).lines[index];
    let formatted = match layout {
        LineLayout::Protected | LineLayout::Asm => return Vec::new(),
        LineLayout::Blank(indent) => options.indent_text(indent),
        LineLayout::Code(_) => format_line(line, layout, scan.lines[index].ends_protected, options),
    };
    line_edit(index, line, formatted).into_iter().collect()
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

/// Pair the lines of a source with its formatted lines. The formatter keeps
/// the order of the lines and only drops blank ones, so one pass is enough.
/// Every line keeps its line ending; runs of `-` come before runs of `+`.
fn diff_lines<'a>(original: &'a str, formatted: &'a str) -> Vec<(char, &'a str)> {
    let mut before = original.split_inclusive('\n').peekable();
    let mut after = formatted.split_inclusive('\n').peekable();
    let mut lines = Vec::new();
    let mut added = Vec::new();
    loop {
        match (before.peek().copied(), after.peek().copied()) {
            (Some(old), Some(new)) if old == new => {
                lines.append(&mut added);
                lines.push((' ', old));
                before.next();
                after.next();
            }
            (Some(old), Some(new)) if !old.trim().is_empty() || new.trim().is_empty() => {
                lines.push(('-', old));
                added.push(('+', new));
                before.next();
                after.next();
            }
            (Some(old), _) => {
                lines.push(('-', old));
                before.next();
            }
            (None, Some(new)) => {
                added.push(('+', new));
                after.next();
            }
            (None, None) => break,
        }
    }
    lines.append(&mut added);
    lines
}

pub fn format_unified_diff(path: &std::path::Path, original: &str, formatted: &str) -> String {
    const CONTEXT: usize = 3;
    if original == formatted {
        return String::new();
    }
    let lines = diff_lines(original, formatted);
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for (index, _) in lines.iter().enumerate().filter(|(_, line)| line.0 != ' ') {
        let start = index.saturating_sub(CONTEXT);
        let end = (index + CONTEXT + 1).min(lines.len());
        match hunks.last_mut() {
            Some(last) if start <= last.1 => last.1 = end,
            _ => hunks.push((start, end)),
        }
    }

    let count =
        |lines: &[(char, &str)], other: char| lines.iter().filter(|(tag, _)| *tag != other).count();
    let start_line = |before: usize, length: usize| before + usize::from(length > 0);
    let path = path.display();
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for (start, end) in hunks {
        let hunk = &lines[start..end];
        let (old_length, new_length) = (count(hunk, '+'), count(hunk, '-'));
        out.push_str(&format!(
            "@@ -{},{old_length} +{},{new_length} @@\n",
            start_line(count(&lines[..start], '+'), old_length),
            start_line(count(&lines[..start], '-'), new_length),
        ));
        for (tag, line) in hunk {
            out.push(*tag);
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push_str("\n\\ No newline at end of file\n");
            }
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
        let lines = diff_lines(&self.original, &self.formatted);
        let count = |kind: char| lines.iter().filter(|(tag, _)| *tag == kind).count();
        count('-').max(count('+'))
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
    }
}
