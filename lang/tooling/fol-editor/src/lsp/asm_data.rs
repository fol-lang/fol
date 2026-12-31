//! Data labels and directives of standalone `.asm` files.

use asma::ir::{DataItem, Module};

use super::asm::{is_asm_token_char, strip_asm_comment};
use crate::{LspPosition, LspRange};

/// A named piece of data and the items behind it.
pub(super) struct DataLabel<'a> {
    pub(super) name: &'a str,
    export: bool,
    section: &'a str,
    items: &'a [DataItem],
}

pub(super) fn data_labels(module: &Module) -> Vec<DataLabel<'_>> {
    let mut labels = Vec::new();
    for section in &module.sections {
        for (index, item) in section.data.iter().enumerate() {
            if let DataItem::Label { name, export } = item {
                let items = &section.data[index + 1..];
                let end = items
                    .iter()
                    .position(|item| matches!(item, DataItem::Label { .. }))
                    .unwrap_or(items.len());
                labels.push(DataLabel {
                    name,
                    export: *export,
                    section: &section.name,
                    items: &items[..end],
                });
            }
        }
    }
    labels
}

impl DataLabel<'_> {
    pub(super) fn is_constant(&self) -> bool {
        self.section.trim_start_matches('.') == "rodata"
    }

    /// Where the label is written.
    pub(super) fn range(&self, text: &str) -> Option<LspRange> {
        text.split('\n').enumerate().find_map(|(line, raw)| {
            let line = line as u32;
            let code = strip_asm_comment(raw);
            let trimmed = code.trim_start();
            let rest = trimmed
                .strip_prefix(".export")
                .map_or(trimmed, str::trim_start);
            let declared = rest.strip_prefix(".sym").map(str::trim_start);
            let name = declared.unwrap_or(rest);
            let after = name.strip_prefix(self.name)?;
            if after.starts_with(is_asm_token_char)
                || declared.is_none() && !after.trim_start().starts_with(':')
            {
                return None;
            }
            let start = code[..code.len() - name.len()].chars().count() as u32;
            Some(LspRange {
                start: LspPosition {
                    line,
                    character: start,
                },
                end: LspPosition {
                    line,
                    character: start + self.name.chars().count() as u32,
                },
            })
        })
    }

    pub(super) fn hover(&self) -> String {
        let size: usize = self.items.iter().map(item_size).sum();
        let values: Vec<String> = self.items.iter().take(4).filter_map(item_value).collect();
        let more = if self.items.len() > 4 { ", ..." } else { "" };
        let export = if self.export { ".export " } else { "" };
        let mut text = format!(
            "```asm\n{export}{}: {}\n```\n- **Size:** {size} bytes",
            self.name, self.section
        );
        if !values.is_empty() {
            text.push_str(&format!("\n- **Data:** `{}{more}`", values.join(", ")));
        }
        text
    }
}

fn item_size(item: &DataItem) -> usize {
    match item {
        DataItem::Label { .. } | DataItem::Align(_) => 0,
        DataItem::Bytes(bytes) => bytes.len(),
        DataItem::U8(_) => 1,
        DataItem::U16(_) => 2,
        DataItem::U32(_) => 4,
        DataItem::U64(_) => 8,
        DataItem::Zero(count) => *count,
        DataItem::Ascii(text) => text.len(),
    }
}

fn item_value(item: &DataItem) -> Option<String> {
    match item {
        DataItem::Label { .. } | DataItem::Align(_) => None,
        DataItem::Bytes(bytes) => Some(format!("{} raw bytes", bytes.len())),
        DataItem::U8(value) => Some(format!("{value:#04x}")),
        DataItem::U16(value) => Some(format!("{value:#06x}")),
        DataItem::U32(value) => Some(format!("{value:#010x}")),
        DataItem::U64(value) => Some(format!("{value:#018x}")),
        DataItem::Zero(count) => Some(format!("{count} zero bytes")),
        DataItem::Ascii(text) => Some(format!("{:?}", text.chars().take(32).collect::<String>())),
    }
}

/// Every directive that the assembler reads, with what it does.
const DIRECTIVES: &[(&str, &str)] = &[
    (
        ".arch",
        "`.arch NAME`: the machine this file is for: `x86_64`, `aarch64` or `riscv64`",
    ),
    (
        ".abi",
        "`.abi NAME`: the calling convention of the functions below",
    ),
    (
        ".section",
        "`.section NAME, align=N`: put what follows in `.text`, `.rodata`, `.data` or `.bss`",
    ),
    (".text", "`.text`: the section for code"),
    (".rodata", "`.rodata`: the section for constants"),
    (
        ".data",
        "`.data`: the section for data that the program can change",
    ),
    (".bss", "`.bss`: the section for data that starts as zero"),
    (
        ".export",
        "`.export fn` or `.export .sym`: let other files use this function or label",
    ),
    (".sym", "`.sym NAME`: a data label"),
    (
        ".align",
        "`.align N`: pad to the next multiple of `N` bytes",
    ),
    (".u8", "`.u8 N, ...`: 8-bit values"),
    (".byte", "`.byte N, ...`: 8-bit values, like `.u8`"),
    (".u16", "`.u16 N, ...`: 16-bit values"),
    (".word", "`.word N, ...`: 16-bit values, like `.u16`"),
    (".u32", "`.u32 N, ...`: 32-bit values"),
    (".long", "`.long N, ...`: 32-bit values, like `.u32`"),
    (".u64", "`.u64 N, ...`: 64-bit values"),
    (".quad", "`.quad N, ...`: 64-bit values, like `.u64`"),
    (".zero", "`.zero N`: `N` bytes of zero"),
    (
        ".ascii",
        "`.ascii \"TEXT\"`: the bytes of a text, without a zero at the end",
    ),
];

pub(super) fn directive_names() -> impl Iterator<Item = &'static str> {
    DIRECTIVES.iter().map(|(name, _)| *name)
}

pub(super) fn is_directive(word: &str) -> bool {
    directive_names().any(|name| name == word)
}

/// What a directive does, if the word at `start` is one and not a local label.
pub(super) fn directive_hover(code_line: &str, start: usize, word: &str) -> Option<&'static str> {
    let before: String = code_line.chars().take(start).collect();
    if !matches!(before.trim(), "" | ".export" | ".section") || is_label(code_line, start, word) {
        return None;
    }
    DIRECTIVES
        .iter()
        .find(|(name, _)| *name == word)
        .map(|(_, about)| *about)
}

fn is_label(code_line: &str, start: usize, word: &str) -> bool {
    let after: String = code_line
        .chars()
        .skip(start + word.chars().count())
        .collect();
    after.trim_start().starts_with(':')
}

pub(super) fn is_data_label(module: &Module, word: &str) -> bool {
    module
        .sections
        .iter()
        .flat_map(|section| &section.data)
        .any(|item| matches!(item, DataItem::Label { name, .. } if name == word))
}
