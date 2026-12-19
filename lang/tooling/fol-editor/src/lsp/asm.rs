use crate::{
    diagnostic_to_lsp, EditorDocument, EditorWorkspaceMapping, LspLocation, LspPosition, LspRange,
};
use asma::diag::{AsmaDiag, AsmaError, DiagSeverity};
use asma::ir::{AbiLocation, Function, FunctionItem, Module};
use asma::target::Arch;
use fol_diagnostics::{Diagnostic, DiagnosticLocation};
use std::path::Path;

use super::semantic::SemanticSnapshot;
use super::types::{EditorCompletionItem, LspDocumentSymbol, LspHover};

pub(super) fn is_asm_path(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("asm")
}

pub(super) fn analyze_asm_document(
    document: &EditorDocument,
    mapping: &EditorWorkspaceMapping,
) -> SemanticSnapshot {
    let file_str = mapping.document_path.to_string_lossy().to_string();
    let mut compiler_diagnostics = Vec::new();

    match asma::syntax::parse_module(&document.text) {
        Ok(module) => {
            let report = asma::analyze::analyze_module(&module);
            for diag in &report.diagnostics {
                compiler_diagnostics.push(asma_diag_to_fol(diag, &file_str));
            }
            if !report.has_errors() {
                if let Err(err) = asma::assemble_module(&module) {
                    push_asma_error(&err, &file_str, &mut compiler_diagnostics);
                }
            }
        }
        Err(err) => {
            push_asma_error(&err, &file_str, &mut compiler_diagnostics);
        }
    }

    let diagnostics = compiler_diagnostics.iter().map(diagnostic_to_lsp).collect();
    SemanticSnapshot {
        source_analysis_root: mapping.analysis_root.clone(),
        analyzed_analysis_root: mapping.analysis_root.clone(),
        analyzed_path: Some(mapping.document_path.clone()),
        analyzed_package_root: mapping.package_root.clone(),
        source_document_path: mapping.document_path.clone(),
        source_package_root: mapping.package_root.clone(),
        active_fol_model: mapping.active_fol_model,
        active_internal_standard_aliases: mapping.active_internal_standard_aliases.clone(),
        fol_model_scope_unresolved: false,
        compiler_diagnostics,
        diagnostics,
        resolved_workspace: None,
        typed_workspace: None,
        c_imports: Vec::new(),
        proof_input: None,
        proof_outcome: super::proofs::ProofOutcomeCache::new(),
        span_index: std::sync::OnceLock::new(),
    }
}

pub(super) fn hover_asm_document(
    document: &EditorDocument,
    position: LspPosition,
) -> Option<LspHover> {
    let module = asma::syntax::parse_module(&document.text).ok()?;
    let report = asma::analyze::analyze_module(&module);
    let line_text = asm_line(&document.text, position.line)?;
    let code_line = strip_asm_comment(line_text);
    let (tok_start, tok_end, token) = asm_token_at_position(code_line, position.character)?;
    let hover_range = Some(LspRange {
        start: LspPosition {
            line: position.line,
            character: tok_start as u32,
        },
        end: LspPosition {
            line: position.line,
            character: tok_end as u32,
        },
    });
    let target_line = position.line + 1;

    for (func, analysis) in module.functions().zip(report.functions.iter()) {
        if token == func.name {
            let params_str = func
                .sig
                .param_locations(func.arch)
                .into_iter()
                .map(|(name, ty, loc)| format!("`${name}`: `{ty}` -> `{}`", format_abi_loc(&loc)))
                .collect::<Vec<_>>();
            let ret_str = match func.sig.return_location(func.arch) {
                Some(loc) => format!("`{}` -> `{}`", func.sig.ret, format_abi_loc(&loc)),
                None => format!("`{}`", func.sig.ret),
            };
            let mut md = format!(
                "```asm\nfn {} [{} / {}]\n```\n",
                func.name, func.arch, func.sig.calling_conv
            );
            if !params_str.is_empty() {
                md.push_str(&format!("- **Params:** {}\n", params_str.join(", ")));
            }
            md.push_str(&format!("- **Return:** {ret_str}\n"));
            md.push_str(&format!(
                "- **Analysis:** {} insts, {} blocks, calls={}, stack_delta={}, abi_ok={}",
                analysis.instruction_count,
                analysis.basic_block_count,
                analysis.has_calls,
                analysis.net_stack_delta,
                analysis.abi_compliant
            ));
            return Some(LspHover {
                contents: md,
                range: hover_range,
            });
        }
    }

    let enclosing = enclosing_function(&module, target_line);

    if let Some(func) = enclosing {
        if let Some(param_name) = token.strip_prefix('$') {
            if param_name == "ret" {
                let loc = func
                    .sig
                    .return_location(func.arch)
                    .map(|l| format_abi_loc(&l))
                    .unwrap_or_else(|| "void".to_string());
                return Some(LspHover {
                    contents: format!(
                        "`$ret` (`{}`) -> `{loc}` [{} / {}]",
                        func.sig.ret, func.arch, func.sig.calling_conv
                    ),
                    range: hover_range,
                });
            }
            for (name, ty, loc) in func.sig.param_locations(func.arch) {
                if name == param_name {
                    return Some(LspHover {
                        contents: format!(
                            "`${name}` (`{ty}`) -> `{}` [{} / {}]",
                            format_abi_loc(&loc),
                            func.arch,
                            func.sig.calling_conv
                        ),
                        range: hover_range,
                    });
                }
            }
        }

        if is_mnemonic_column(code_line, tok_start) {
            for item in &func.items {
                if let FunctionItem::Inst(inst) = item {
                    let span_matches = inst.span.is_some_and(|s| {
                        let start_col = s.column.saturating_sub(1);
                        let end_col = start_col + s.len.max(inst.mnemonic.chars().count()) as u32;
                        s.line == target_line
                            && (tok_start as u32) >= start_col
                            && (tok_start as u32) < end_col
                    });
                    if span_matches && inst.mnemonic == token {
                        let fx = asma::arch::inst_effects(inst);
                        let reads = join_regs(&fx.reads);
                        let writes = join_regs(&fx.writes);
                        let mut parts = vec![format!("`{}` [{}]", inst.mnemonic, func.arch)];
                        if !reads.is_empty() {
                            parts.push(format!("reads: `{reads}`"));
                        }
                        if !writes.is_empty() {
                            parts.push(format!("writes: `{writes}`"));
                        }
                        if fx.clobbers_flags {
                            parts.push("clobbers flags".to_string());
                        }
                        if let Some(delta) = fx.stack_delta {
                            parts.push(format!("stack_delta: `{delta:+}`"));
                        }
                        return Some(LspHover {
                            contents: parts.join(" · "),
                            range: hover_range,
                        });
                    }
                }
            }
        }
    }

    None
}

pub(super) fn definition_asm_document(
    document: &EditorDocument,
    position: LspPosition,
) -> Option<LspLocation> {
    let module = asma::syntax::parse_module(&document.text).ok()?;
    let line_text = asm_line(&document.text, position.line)?;
    let code_line = strip_asm_comment(line_text);
    let (_, _, token) = asm_token_at_position(code_line, position.character)?;
    let uri = document.uri.as_str().to_string();

    if let Some(func) = module.functions().find(|func| func.name == token) {
        let range = function_name_range(&document.text, func)?;
        return Some(LspLocation { uri, range });
    }

    let target_line = position.line + 1;
    let func = enclosing_function(&module, target_line)?;

    if let Some(param_name) = token.strip_prefix('$') {
        if param_name != "ret" {
            let range = find_param_decl_range(&document.text, func, param_name)?;
            return Some(LspLocation { uri, range });
        }
    }

    let (start_line, end_line) = function_line_bounds(&document.text, &module, func);
    if let Some(range) = find_label_decl_range(&document.text, start_line, end_line, &token) {
        return Some(LspLocation { uri, range });
    }

    None
}

pub(super) fn references_asm_document(
    document: &EditorDocument,
    position: LspPosition,
    include_declaration: bool,
) -> Vec<LspLocation> {
    let Ok(module) = asma::syntax::parse_module(&document.text) else {
        return Vec::new();
    };
    let Some(line_text) = asm_line(&document.text, position.line) else {
        return Vec::new();
    };
    let code_line = strip_asm_comment(line_text);
    let Some((_, _, token)) = asm_token_at_position(code_line, position.character) else {
        return Vec::new();
    };
    let uri = document.uri.as_str().to_string();

    if let Some(func) = module.functions().find(|func| func.name == token) {
        let decl_range = function_name_range(&document.text, func);
        let total_lines = document.text.split('\n').count() as u32;
        return collect_token_occurrences(&document.text, 0, total_lines, &token)
            .into_iter()
            .filter(|range| include_declaration || Some(*range) != decl_range)
            .map(|range| LspLocation {
                uri: uri.clone(),
                range,
            })
            .collect();
    }

    let target_line = position.line + 1;
    let Some(func) = enclosing_function(&module, target_line) else {
        return Vec::new();
    };
    let (start_line, end_line) = function_line_bounds(&document.text, &module, func);

    let param_name = token.strip_prefix('$').or_else(|| {
        let is_param = func
            .sig
            .param_locations(func.arch)
            .iter()
            .any(|(name, _, _)| name == &token);
        let header_line = func.span.map(|s| s.line.saturating_sub(1)).unwrap_or(0);
        (is_param && position.line == header_line).then_some(token.as_str())
    });
    if let Some(param_name) = param_name {
        if param_name != "ret" {
            let mut locations = Vec::new();
            if include_declaration {
                if let Some(decl_range) = find_param_decl_range(&document.text, func, param_name) {
                    locations.push(LspLocation {
                        uri: uri.clone(),
                        range: decl_range,
                    });
                }
            }
            let use_token = format!("${param_name}");
            for range in collect_token_occurrences(&document.text, start_line, end_line, &use_token)
            {
                locations.push(LspLocation {
                    uri: uri.clone(),
                    range,
                });
            }
            return locations;
        }
    }

    if let Some(decl_range) = find_label_decl_range(&document.text, start_line, end_line, &token) {
        return collect_token_occurrences(&document.text, start_line, end_line, &token)
            .into_iter()
            .filter(|range| include_declaration || *range != decl_range)
            .map(|range| LspLocation {
                uri: uri.clone(),
                range,
            })
            .collect();
    }

    Vec::new()
}

pub(super) fn completion_asm_document(
    document: &EditorDocument,
    position: LspPosition,
) -> Vec<EditorCompletionItem> {
    let mut items = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut push = |label: String, kind: u8, detail: String| {
        if seen.insert(label.clone()) {
            items.push(EditorCompletionItem {
                label,
                kind,
                detail: Some(detail),
                insert_text: None,
            });
        }
    };

    if let Ok(module) = asma::syntax::parse_module(&document.text) {
        for func in module.functions() {
            push(
                func.name.clone(),
                3,
                format!("fn [{} / {}]", func.arch, func.sig.calling_conv),
            );
        }

        let target_line = position.line + 1;
        if let Some(func) = enclosing_function(&module, target_line) {
            if let Some(ret_loc) = func.sig.return_location(func.arch) {
                push(
                    "$ret".to_string(),
                    6,
                    format!("{} -> {}", func.sig.ret, format_abi_loc(&ret_loc)),
                );
            }
            for (name, ty, loc) in func.sig.param_locations(func.arch) {
                push(
                    format!("${name}"),
                    6,
                    format!("{ty} -> {}", format_abi_loc(&loc)),
                );
            }
            let (start_line, end_line) = function_line_bounds(&document.text, &module, func);
            for label in collect_label_names(&document.text, start_line, end_line) {
                push(label, 20, "asm label".to_string());
            }
            for mnemonic in arch_mnemonics(func.arch) {
                push(
                    (*mnemonic).to_string(),
                    14,
                    format!("{} instruction", func.arch),
                );
            }
        }
    }

    for directive in [".arch", ".abi", ".export", ".section", ".data", ".rodata"] {
        push(directive.to_string(), 14, "asm directive".to_string());
    }

    items
}

pub(super) fn document_symbols_asm_document(document: &EditorDocument) -> Vec<LspDocumentSymbol> {
    let Ok(module) = asma::syntax::parse_module(&document.text) else {
        return Vec::new();
    };
    module
        .functions()
        .map(|func| {
            let range = function_name_range(&document.text, func).unwrap_or_else(|| {
                let line = func.span.map(|s| s.line.saturating_sub(1)).unwrap_or(0);
                let col = func.span.map(|s| s.column.saturating_sub(1)).unwrap_or(0);
                LspRange {
                    start: LspPosition {
                        line,
                        character: col,
                    },
                    end: LspPosition {
                        line,
                        character: col + func.name.chars().count() as u32,
                    },
                }
            });
            LspDocumentSymbol {
                name: func.name.clone(),
                kind: 12,
                range,
                selection_range: range,
                children: Vec::new(),
            }
        })
        .collect()
}

fn asm_line(text: &str, line: u32) -> Option<&str> {
    text.split('\n')
        .nth(line as usize)
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

fn strip_asm_comment(line: &str) -> &str {
    let semi = line.find(';');
    let slash = line.find("//");
    match (semi, slash) {
        (Some(a), Some(b)) => &line[..a.min(b)],
        (Some(a), None) => &line[..a],
        (None, Some(b)) => &line[..b],
        (None, None) => line,
    }
}

fn is_mnemonic_column(code_line: &str, tok_start_char: usize) -> bool {
    let prefix_bytes = code_line
        .char_indices()
        .nth(tok_start_char)
        .map(|(idx, _)| idx)
        .unwrap_or(code_line.len());
    let before = code_line[..prefix_bytes].trim();
    if before.is_empty() {
        return true;
    }
    let after_label = before
        .rsplit_once(':')
        .map(|(_, rest)| rest.trim())
        .unwrap_or(before);
    after_label.is_empty()
        || matches!(
            after_label,
            "lock" | "rep" | "repe" | "repz" | "repne" | "repnz"
        )
}

fn enclosing_function(module: &Module, target_line: u32) -> Option<&Function> {
    module
        .functions()
        .filter(|f| f.span.is_some_and(|s| s.line <= target_line))
        .max_by_key(|f| f.span.map(|s| s.line).unwrap_or(0))
}

fn function_line_bounds(text: &str, module: &Module, func: &Function) -> (u32, u32) {
    let start_line = func.span.map(|s| s.line.saturating_sub(1)).unwrap_or(0);
    let total_lines = text.split('\n').count() as u32;
    let next_start = module
        .functions()
        .filter_map(|other| other.span.map(|s| s.line.saturating_sub(1)))
        .filter(|&line| line > start_line)
        .min()
        .unwrap_or(total_lines);
    (start_line, next_start)
}

fn function_name_range(text: &str, func: &Function) -> Option<LspRange> {
    let line = func.span?.line.saturating_sub(1);
    let code_line = strip_asm_comment(asm_line(text, line)?);
    if let Some((start, end)) = find_token_on_line(code_line, &func.name) {
        return Some(LspRange {
            start: LspPosition {
                line,
                character: start as u32,
            },
            end: LspPosition {
                line,
                character: end as u32,
            },
        });
    }
    let col = func.span?.column.saturating_sub(1);
    Some(LspRange {
        start: LspPosition {
            line,
            character: col,
        },
        end: LspPosition {
            line,
            character: col + func.name.chars().count() as u32,
        },
    })
}

fn find_param_decl_range(text: &str, func: &Function, param_name: &str) -> Option<LspRange> {
    let line = func.span?.line.saturating_sub(1);
    let code_line = strip_asm_comment(asm_line(text, line)?);
    let open = code_line.find('(')?;
    let close = code_line[open + 1..].find(')')? + open + 1;
    let params_slice = &code_line[open + 1..close];
    let prefix_chars = code_line[..open + 1].chars().count();
    let (start, end) = find_token_on_line(params_slice, param_name)?;
    Some(LspRange {
        start: LspPosition {
            line,
            character: (prefix_chars + start) as u32,
        },
        end: LspPosition {
            line,
            character: (prefix_chars + end) as u32,
        },
    })
}

fn find_label_decl_range(
    text: &str,
    start_line: u32,
    end_line: u32,
    label: &str,
) -> Option<LspRange> {
    for line_idx in start_line..end_line {
        let Some(raw) = asm_line(text, line_idx) else {
            break;
        };
        let code = strip_asm_comment(raw);
        let trimmed = code.trim_start();
        let leading = code.chars().count() - trimmed.chars().count();
        if let Some(name) = trimmed.strip_suffix(':') {
            if name.trim() == label {
                let len = label.chars().count();
                return Some(LspRange {
                    start: LspPosition {
                        line: line_idx,
                        character: leading as u32,
                    },
                    end: LspPosition {
                        line: line_idx,
                        character: (leading + len) as u32,
                    },
                });
            }
        }
    }
    None
}

fn collect_label_names(text: &str, start_line: u32, end_line: u32) -> Vec<String> {
    let mut labels = Vec::new();
    for line_idx in start_line..end_line {
        let Some(raw) = asm_line(text, line_idx) else {
            break;
        };
        let code = strip_asm_comment(raw).trim();
        if let Some(name) = code.strip_suffix(':') {
            let name = name.trim();
            if !name.is_empty() && name.chars().all(is_asm_token_char) {
                labels.push(name.to_string());
            }
        }
    }
    labels
}

fn collect_token_occurrences(
    text: &str,
    start_line: u32,
    end_line: u32,
    target: &str,
) -> Vec<LspRange> {
    let mut ranges = Vec::new();
    for line_idx in start_line..end_line {
        let Some(raw) = asm_line(text, line_idx) else {
            break;
        };
        let code = strip_asm_comment(raw);
        let chars: Vec<char> = code.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            if is_asm_token_char(chars[i]) {
                let start = i;
                while i < chars.len() && is_asm_token_char(chars[i]) {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                if word == target {
                    ranges.push(LspRange {
                        start: LspPosition {
                            line: line_idx,
                            character: start as u32,
                        },
                        end: LspPosition {
                            line: line_idx,
                            character: i as u32,
                        },
                    });
                }
            } else {
                i += 1;
            }
        }
    }
    ranges
}

fn find_token_on_line(code_line: &str, target: &str) -> Option<(usize, usize)> {
    let chars: Vec<char> = code_line.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if is_asm_token_char(chars[i]) {
            let start = i;
            while i < chars.len() && is_asm_token_char(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if word == target {
                return Some((start, i));
            }
        } else {
            i += 1;
        }
    }
    None
}

fn arch_mnemonics(arch: Arch) -> &'static [&'static str] {
    match arch {
        Arch::X86_64 => &[
            "mov", "add", "sub", "imul", "xor", "and", "or", "cmp", "test", "lea", "jmp", "je",
            "jne", "jl", "jle", "jg", "jge", "call", "ret", "push", "pop",
        ],
        Arch::Aarch64 => &[
            "mov", "add", "sub", "mul", "cmp", "b", "bl", "beq", "bne", "ldr", "str", "stp", "ldp",
            "ret",
        ],
        Arch::Riscv64 => &[
            "mv", "add", "sub", "mul", "and", "or", "xor", "ld", "sd", "j", "jal", "beq", "bne",
            "ret",
        ],
    }
}

fn push_asma_error(err: &AsmaError, file: &str, out: &mut Vec<Diagnostic>) {
    let diags = err.diagnostics();
    if diags.is_empty() {
        out.push(
            Diagnostic::error("M1001", err.to_string()).with_primary_label(DiagnosticLocation {
                file: Some(file.to_string()),
                line: 1,
                column: 1,
                length: Some(1),
            }),
        );
    } else {
        for diag in diags {
            out.push(asma_diag_to_fol(diag, file));
        }
    }
}

fn asma_diag_to_fol(diag: &AsmaDiag, file: &str) -> Diagnostic {
    let mut d = match diag.severity {
        DiagSeverity::Error => Diagnostic::error(diag.code.as_str(), diag.message.clone()),
        DiagSeverity::Warning => Diagnostic::warning(diag.code.as_str(), diag.message.clone()),
    };
    let (line, column, length) = match diag.span {
        Some(span) => (
            (span.line as usize).max(1),
            (span.column as usize).max(1),
            span.len.max(1),
        ),
        None => (1, 1, 1),
    };
    d = d.with_primary_label(DiagnosticLocation {
        file: Some(file.to_string()),
        line,
        column,
        length: Some(length),
    });
    if let Some(hint) = &diag.hint {
        d = d.with_help(hint.clone());
    }
    d
}

fn format_abi_loc(loc: &AbiLocation) -> String {
    match loc {
        AbiLocation::Reg { name, .. } => name.clone(),
        AbiLocation::Stack { offset, .. } => format!("[sp + {offset}]"),
    }
}

fn join_regs(regs: &[asma::ir::Reg]) -> String {
    let mut names = Vec::new();
    for r in regs {
        let name = r.name.clone();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

fn is_asm_token_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '$')
}

fn asm_token_at_position(line: &str, character: u32) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = line.chars().collect();
    let cursor = (character as usize).min(chars.len());
    let mut start = cursor;
    while start > 0 && is_asm_token_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = cursor;
    while end < chars.len() && is_asm_token_char(chars[end]) {
        end += 1;
    }
    (start < end).then(|| (start, end, chars[start..end].iter().collect()))
}
