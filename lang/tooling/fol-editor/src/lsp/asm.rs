use crate::{diagnostic_to_lsp, EditorDocument, EditorWorkspaceMapping, LspPosition, LspRange};
use asma::diag::{AsmaDiag, AsmaError, DiagSeverity};
use asma::ir::{AbiLocation, FunctionItem};
use fol_diagnostics::{Diagnostic, DiagnosticLocation};
use std::path::Path;

use super::semantic::SemanticSnapshot;
use super::types::{LspDocumentSymbol, LspHover};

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
    }
}

pub(super) fn hover_asm_document(
    document: &EditorDocument,
    position: LspPosition,
) -> Option<LspHover> {
    let module = asma::syntax::parse_module(&document.text).ok()?;
    let report = asma::analyze::analyze_module(&module);
    let line_text = document
        .text
        .split('\n')
        .nth(position.line as usize)
        .map(|line| line.strip_suffix('\r').unwrap_or(line))?;
    let (tok_start, tok_end, token) = asm_token_at_position(line_text, position.character)?;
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

    // 1. Hover on a function name (header or call reference)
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

    // 2. Locate enclosing function for `$param` / `$ret` or instruction hover
    let enclosing = module
        .functions()
        .filter(|f| f.span.is_some_and(|s| s.line <= target_line))
        .max_by_key(|f| f.span.map(|s| s.line).unwrap_or(0));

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

        for item in &func.items {
            if let FunctionItem::Inst(inst) = item {
                if inst.span.is_some_and(|s| s.line == target_line) && inst.mnemonic == token {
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

    None
}

pub(super) fn document_symbols_asm_document(document: &EditorDocument) -> Vec<LspDocumentSymbol> {
    let Ok(module) = asma::syntax::parse_module(&document.text) else {
        return Vec::new();
    };
    module
        .functions()
        .map(|func| {
            let line = func.span.map(|s| s.line.saturating_sub(1)).unwrap_or(0);
            let col = func.span.map(|s| s.column.saturating_sub(1)).unwrap_or(0);
            let range = LspRange {
                start: LspPosition {
                    line,
                    character: col,
                },
                end: LspPosition {
                    line,
                    character: col + func.name.chars().count() as u32,
                },
            };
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

fn asm_token_at_position(line: &str, character: u32) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = line.chars().collect();
    let cursor = (character as usize).min(chars.len());
    let is_tok = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$');
    let mut start = cursor;
    while start > 0 && is_tok(chars[start - 1]) {
        start -= 1;
    }
    let mut end = cursor;
    while end < chars.len() && is_tok(chars[end]) {
        end += 1;
    }
    (start < end).then(|| (start, end, chars[start..end].iter().collect()))
}
