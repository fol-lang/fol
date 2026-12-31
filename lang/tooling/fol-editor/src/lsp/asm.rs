use crate::{
    diagnostic_to_lsp, EditorDocument, EditorError, EditorErrorKind, EditorResult,
    EditorWorkspaceMapping, LspLocation, LspPosition, LspRange, LspTextEdit,
};
use asma::analyze::{AnalysisReport, FunctionAnalysis};
use asma::diag::{AsmaDiag, AsmaError, DiagSeverity};
use asma::ir::{
    AbiLocation, AbiParam, AbiSignature, AbiType, Function, FunctionItem, Instruction, Module,
};
use asma::syntax::BodyParseContext;
use asma::target::{Arch, CallingConv};
use fol_diagnostics::{Diagnostic, DiagnosticLocation};
use fol_parser::ast::{AsmOption, AstNode, FolType};
use std::collections::BTreeMap;
use std::path::Path;

use super::asm_data;
use super::semantic::SemanticSnapshot;
use super::tokens::Tokens;
use super::types::{
    EditorCompletionItem, LspCodeAction, LspCodeLens, LspCommand, LspDocumentHighlight,
    LspDocumentSymbol, LspFoldingRange, LspHover, LspInlayHint, LspParameterInformation,
    LspPrepareRenameResult, LspSignatureHelp, LspSignatureInformation, LspWorkspaceEdit,
};

#[derive(Debug)]
pub(super) struct AsmSnapshot {
    pub(super) module: Module,
    pub(super) report: AnalysisReport,
    pub(super) assembled_sizes: BTreeMap<String, usize>,
}

pub(super) fn is_asm_path(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("asm")
}

pub(super) fn analyze_asm_document(
    document: &EditorDocument,
    mapping: &EditorWorkspaceMapping,
) -> SemanticSnapshot {
    let file_str = mapping.document_path.to_string_lossy().to_string();
    let mut compiler_diagnostics = Vec::new();
    let mut asm_snapshot = None;

    match asma::syntax::parse_module(&document.text) {
        Ok(module) => {
            let report = asma::analyze::analyze_module(&module);
            for diag in &report.diagnostics {
                compiler_diagnostics.push(asma_diag_to_fol(diag, &file_str));
            }
            let mut assembled_sizes = BTreeMap::new();
            for func in module.functions() {
                if let Ok(assembled) = asma::arch::assemble_function(func) {
                    assembled_sizes.insert(func.name.clone(), assembled.bytes.len());
                }
            }
            if !report.has_errors() {
                if let Err(err) = asma::assemble_module(&module) {
                    push_asma_error(&err, &file_str, &mut compiler_diagnostics);
                }
            }
            asm_snapshot = Some(AsmSnapshot {
                module,
                report,
                assembled_sizes,
            });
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
        proof_outcome: std::sync::Arc::new(super::proofs::ProofOutcomeCache::new()),
        span_index: std::sync::OnceLock::new(),
        asm_snapshot,
    }
}

pub(super) fn hover_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
    position: LspPosition,
) -> Option<LspHover> {
    let owned_module;
    let owned_report;
    let (module, report, assembled_sizes) = match cached {
        Some(snap) => (&snap.module, &snap.report, Some(&snap.assembled_sizes)),
        None => {
            owned_module = asma::syntax::parse_module(&document.text).ok()?;
            owned_report = asma::analyze::analyze_module(&owned_module);
            (&owned_module, &owned_report, None)
        }
    };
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
            let size_note = assembled_sizes
                .and_then(|map| map.get(&func.name).copied())
                .or_else(|| {
                    asma::arch::assemble_function(func)
                        .ok()
                        .map(|a| a.bytes.len())
                })
                .map(|b| format!(", {b}B"))
                .unwrap_or_default();
            let mut md = format!(
                "```asm\nfn {} [{} / {}]\n```\n",
                func.name, func.arch, func.sig.calling_conv
            );
            if !params_str.is_empty() {
                md.push_str(&format!("- **Params:** {}\n", params_str.join(", ")));
            }
            md.push_str(&format!("- **Return:** {ret_str}\n"));
            md.push_str(&format!(
                "- **Analysis:** {} insts{}, {} blocks, calls={}, stack_delta={}, abi_ok={}",
                analysis.instruction_count,
                size_note,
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

    if let Some(about) = asm_data::directive_hover(code_line, tok_start, &token) {
        return Some(LspHover {
            contents: about.to_string(),
            range: hover_range,
        });
    }
    let in_function = enclosing_function_with_analysis(module, report, target_line).and_then(
        |(func, analysis)| {
            hover_in_function_line(
                func,
                analysis,
                code_line,
                tok_start,
                &token,
                target_line,
                hover_range,
            )
        },
    );
    in_function.or_else(|| {
        let labels = asm_data::data_labels(module);
        let label = labels.iter().find(|label| label.name == token)?;
        Some(LspHover {
            contents: label.hover(),
            range: hover_range,
        })
    })
}

fn hover_in_function_line(
    func: &Function,
    analysis: Option<&FunctionAnalysis>,
    code_line: &str,
    tok_start: usize,
    token: &str,
    target_line: u32,
    hover_range: Option<LspRange>,
) -> Option<LspHover> {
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
                    if let Some(bytes) = encode_single_instruction(func.arch, inst) {
                        parts.push(format!(
                            "`{}` ({}B)",
                            format_hex_bytes(&bytes, 8),
                            bytes.len()
                        ));
                    }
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

    if let Some(reg) = asma::arch::parse_register(func.arch, token) {
        let role = register_abi_role(func.arch, func.sig.calling_conv, &reg.name);
        let mut parts = vec![
            format!("`{}` [{} / {}]", reg.name, func.arch, func.sig.calling_conv),
            role.to_string(),
        ];
        if let Some(analysis) = analysis {
            let lower = reg.name.to_ascii_lowercase();
            let clobbered = analysis
                .callee_saved_clobbered
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&lower));
            if clobbered {
                parts.push("⚠ clobbered (unsaved callee-saved)".to_string());
            } else {
                let is_read = analysis
                    .registers_read
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(&lower));
                let is_written = analysis
                    .registers_written
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(&lower));
                match (is_read, is_written) {
                    (true, true) => parts.push("read & written in fn".to_string()),
                    (true, false) => parts.push("read in fn".to_string()),
                    (false, true) => parts.push("written in fn".to_string()),
                    (false, false) => {}
                }
            }
        }
        return Some(LspHover {
            contents: parts.join(" · "),
            range: hover_range,
        });
    }

    None
}

pub(super) fn inlay_hints_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
    range: LspRange,
) -> Vec<LspInlayHint> {
    let owned_module;
    let owned_report;
    let (module, report, assembled_sizes) = match cached {
        Some(snap) => (&snap.module, &snap.report, Some(&snap.assembled_sizes)),
        None => {
            let Ok(m) = asma::syntax::parse_module(&document.text) else {
                return Vec::new();
            };
            owned_module = m;
            owned_report = asma::analyze::analyze_module(&owned_module);
            (&owned_module, &owned_report, None)
        }
    };
    let lines: Vec<&str> = document.text.split('\n').collect();
    let mut hints = Vec::new();

    for (func, analysis) in module.functions().zip(report.functions.iter()) {
        if let Some(span) = func.span {
            let header_line = span.line.saturating_sub(1);
            if header_line >= range.start.line && header_line <= range.end.line {
                let total_bytes = assembled_sizes
                    .and_then(|map| map.get(&func.name).copied())
                    .or_else(|| {
                        asma::arch::assemble_function(func)
                            .ok()
                            .map(|a| a.bytes.len())
                    });
                let summary = format_function_summary_inlay(total_bytes, analysis);
                let line_len = lines
                    .get(header_line as usize)
                    .map(|l| l.strip_suffix('\r').unwrap_or(l).chars().count() as u32)
                    .unwrap_or(0);
                hints.push(LspInlayHint {
                    position: LspPosition {
                        line: header_line,
                        character: line_len,
                    },
                    label: summary,
                    kind: None,
                    tooltip: Some(format!(
                        "{} instructions, {} basic blocks, stack_delta={:+}",
                        analysis.instruction_count,
                        analysis.basic_block_count,
                        analysis.net_stack_delta
                    )),
                    text_edits: Vec::new(),
                    padding_left: true,
                    padding_right: false,
                });
            }
        }
        collect_function_inst_inlay_hints(func, analysis, &lines, 0, range, &mut hints);
    }

    hints.sort_by(|a, b| {
        a.position
            .line
            .cmp(&b.position.line)
            .then(a.position.character.cmp(&b.position.character))
    });
    hints
}

fn collect_function_inst_inlay_hints(
    func: &Function,
    analysis: &FunctionAnalysis,
    doc_lines: &[&str],
    line_offset: u32,
    range: LspRange,
    out: &mut Vec<LspInlayHint>,
) {
    for item in &func.items {
        let FunctionItem::Inst(inst) = item else {
            continue;
        };
        let Some(span) = inst.span else {
            continue;
        };
        let doc_line = line_offset + span.line.saturating_sub(1);
        if doc_line < range.start.line || doc_line > range.end.line {
            continue;
        }
        let fx = asma::arch::inst_effects(inst);
        let clobbered: Vec<String> = fx
            .writes
            .iter()
            .filter(|r| {
                analysis
                    .callee_saved_clobbered
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&r.name))
            })
            .map(|r| r.name.clone())
            .collect();

        let mut parts = Vec::new();
        if let Some(bytes) = encode_single_instruction(func.arch, inst) {
            parts.push(format!(
                "{} · {}B",
                format_hex_bytes(&bytes, 6),
                bytes.len()
            ));
        } else if matches!(func.arch, Arch::Aarch64 | Arch::Riscv64) {
            parts.push("4B".to_string());
        }
        if !clobbered.is_empty() {
            parts.push(format!("⚠ clobbers {}", clobbered.join(", ")));
        }
        if parts.is_empty() {
            continue;
        }
        let line_len = doc_lines
            .get(doc_line as usize)
            .map(|l| l.strip_suffix('\r').unwrap_or(l).chars().count() as u32)
            .unwrap_or(0);
        out.push(LspInlayHint {
            position: LspPosition {
                line: doc_line,
                character: line_len,
            },
            label: parts.join(" · "),
            kind: None,
            tooltip: None,
            text_edits: Vec::new(),
            padding_left: true,
            padding_right: false,
        });
    }
}

pub(super) fn hover_inline_asm_in_fol(
    document: &EditorDocument,
    program: &fol_resolver::ResolvedProgram,
    analyzed_path: &Path,
    position: LspPosition,
) -> Option<LspHover> {
    let path_str = analyzed_path.to_string_lossy();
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
    let doc_line_1 = position.line as usize + 1;

    for unit in &program.syntax().source_units {
        if unit.path != path_str {
            continue;
        }
        for item in &unit.items {
            let Some(decl) = extract_asm_decl(&item.node) else {
                continue;
            };
            for arm in decl.arms {
                let arm_lines = arm.body.split('\n').count().max(1);
                let arm_start = arm.body_line;
                let arm_end = arm_start + arm_lines.saturating_sub(1);
                if doc_line_1 < arm_start || doc_line_1 > arm_end {
                    continue;
                }
                let Some(func) = parse_inline_asm_arm(
                    decl.name,
                    decl.options,
                    decl.params,
                    decl.return_type,
                    arm,
                ) else {
                    continue;
                };
                let analysis = asma::analyze::analyze_function(&func);
                let rel_line = (doc_line_1 - arm_start + 1) as u32;
                let (effective_line, trimmed_col) = if doc_line_1 == arm_start {
                    if let Some(open_byte) = code_line.find('{') {
                        let body_slice = &code_line[open_byte + 1..];
                        let body_slice = body_slice.split('}').next().unwrap_or(body_slice);
                        let prefix_chars = code_line[..open_byte + 1].chars().count();
                        (body_slice, tok_start.saturating_sub(prefix_chars))
                    } else {
                        let prefix_chars = arm.body_col.saturating_sub(1);
                        let byte_offset = code_line
                            .char_indices()
                            .nth(prefix_chars)
                            .map(|(i, _)| i)
                            .unwrap_or(code_line.len());
                        (
                            &code_line[byte_offset..],
                            tok_start.saturating_sub(prefix_chars),
                        )
                    }
                } else {
                    (code_line, tok_start)
                };
                if let Some(hit) = hover_in_function_line(
                    &func,
                    Some(&analysis),
                    effective_line,
                    trimmed_col,
                    &token,
                    rel_line,
                    hover_range,
                ) {
                    return Some(hit);
                }
            }
        }
    }

    if let Some(opt_hover) = hover_inline_asm_option(line_text, &token, hover_range) {
        return Some(opt_hover);
    }

    None
}

fn hover_inline_asm_option(
    line_text: &str,
    token: &str,
    hover_range: Option<LspRange>,
) -> Option<LspHover> {
    let trimmed = line_text.trim();
    let is_asm_header = trimmed.starts_with("asm[")
        || trimmed.contains("x86_64")
        || trimmed.contains("aarch64")
        || trimmed.contains("riscv64");
    if !is_asm_header {
        return None;
    }
    let desc = match token {
        "allow_unsaved" => {
            "`allow_unsaved` — suppress callee-saved register clobber diagnostics for this `asm[]` routine"
        }
        "abi" => {
            "`abi` — calling convention override (`sysv64`, `win64`, `aapcs64`, `lp64d`)"
        }
        "x86_64" => "`x86_64` — 64-bit x86 target arm (default ABI: SysV AMD64)",
        "aarch64" => "`aarch64` — 64-bit ARM target arm (default ABI: AAPCS64)",
        "riscv64" => "`riscv64` — 64-bit RISC-V target arm (default ABI: LP64D)",
        "avx2" => "`avx2` — x86_64 AVX2 256-bit SIMD target feature (runtime CPUID gated)",
        "sse2" => "`sse2` — x86_64 baseline 128-bit SIMD target feature",
        "bmi2" => "`bmi2` — x86_64 bit manipulation extension (`pext`, `pdep`, `bzhi`)",
        "neon" => "`neon` — AArch64 Advanced SIMD 128-bit vector extension",
        "rvv" => "`rvv` — RISC-V Vector extension 1.0",
        _ => return None,
    };
    Some(LspHover {
        contents: desc.to_string(),
        range: hover_range,
    })
}

pub(super) fn completion_inline_asm_in_fol(
    document: &EditorDocument,
    program: &fol_resolver::ResolvedProgram,
    analyzed_path: &Path,
    position: LspPosition,
) -> Option<Vec<EditorCompletionItem>> {
    let path_str = analyzed_path.to_string_lossy();
    let doc_line_1 = position.line as usize + 1;
    for unit in &program.syntax().source_units {
        if unit.path != path_str {
            continue;
        }
        for item in &unit.items {
            let Some(decl) = extract_asm_decl(&item.node) else {
                continue;
            };
            for arm in decl.arms {
                let arm_lines = arm.body.split('\n').count().max(1);
                let arm_start = arm.body_line;
                let arm_end = arm_start + arm_lines.saturating_sub(1);
                if doc_line_1 < arm_start || doc_line_1 > arm_end {
                    continue;
                }
                let arch = Arch::parse(&arm.arch)?;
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
                if let Some(func) = parse_inline_asm_arm(
                    decl.name,
                    decl.options,
                    decl.params,
                    decl.return_type,
                    arm,
                ) {
                    if let Some(ret_loc) = func.sig.return_location(arch) {
                        push(
                            "$ret".to_string(),
                            6,
                            format!("{} -> {}", func.sig.ret, format_abi_loc(&ret_loc)),
                        );
                    }
                    for (name, ty, loc) in func.sig.param_locations(arch) {
                        push(
                            format!("${name}"),
                            6,
                            format!("{ty} -> {}", format_abi_loc(&loc)),
                        );
                    }
                } else {
                    push("$ret".to_string(), 6, "return value".to_string());
                    for p in decl.params {
                        push(format!("${}", p.name), 6, "asm parameter".to_string());
                    }
                }
                let arm_start_0 = arm_start.saturating_sub(1) as u32;
                let arm_end_0 = arm_end as u32;
                for label in collect_label_names(&document.text, arm_start_0, arm_end_0) {
                    push(label, 20, "asm label".to_string());
                }
                for &(reg, role) in arch_registers(arch) {
                    push(reg.to_string(), 6, format!("{arch} {role}"));
                }
                for mnemonic in arch_mnemonics(arch) {
                    push((*mnemonic).to_string(), 14, format!("{arch} instruction"));
                }
                return Some(items);
            }
        }
    }
    None
}

pub(super) fn definition_inline_asm_in_fol(
    document: &EditorDocument,
    program: &fol_resolver::ResolvedProgram,
    analyzed_path: &Path,
    position: LspPosition,
) -> Option<LspLocation> {
    let path_str = analyzed_path.to_string_lossy();
    let line_text = asm_line(&document.text, position.line)?;
    let code_line = strip_asm_comment(line_text);
    let (_, _, token) = asm_token_at_position(code_line, position.character)?;
    let doc_line_1 = position.line as usize + 1;
    let uri = document.uri.as_str().to_string();

    for unit in &program.syntax().source_units {
        if unit.path != path_str {
            continue;
        }
        for item in &unit.items {
            let Some(decl) = extract_asm_decl(&item.node) else {
                continue;
            };
            for arm in decl.arms {
                let arm_lines = arm.body.split('\n').count().max(1);
                let arm_start = arm.body_line;
                let arm_end = arm_start + arm_lines.saturating_sub(1);
                if doc_line_1 < arm_start || doc_line_1 > arm_end {
                    continue;
                }
                if let Some(param_name) = token.strip_prefix('$') {
                    if param_name != "ret" && decl.params.iter().any(|p| p.name == param_name) {
                        if let Some(range) =
                            find_inline_asm_param_range(&document.text, decl.name, param_name)
                        {
                            return Some(LspLocation { uri, range });
                        }
                    }
                }
                let arm_start_0 = arm_start.saturating_sub(1) as u32;
                let arm_end_0 = arm_end as u32;
                if let Some(range) =
                    find_label_decl_range(&document.text, arm_start_0, arm_end_0, &token)
                {
                    return Some(LspLocation { uri, range });
                }
            }
        }
    }
    None
}

pub(super) fn references_inline_asm_in_fol(
    document: &EditorDocument,
    program: &fol_resolver::ResolvedProgram,
    analyzed_path: &Path,
    position: LspPosition,
    include_declaration: bool,
) -> Option<Vec<LspLocation>> {
    let path_str = analyzed_path.to_string_lossy();
    let line_text = asm_line(&document.text, position.line)?;
    let code_line = strip_asm_comment(line_text);
    let (_, _, token) = asm_token_at_position(code_line, position.character)?;
    let doc_line_1 = position.line as usize + 1;
    let uri = document.uri.as_str().to_string();

    for unit in &program.syntax().source_units {
        if unit.path != path_str {
            continue;
        }
        for item in &unit.items {
            let Some(decl) = extract_asm_decl(&item.node) else {
                continue;
            };
            for arm in decl.arms {
                let arm_lines = arm.body.split('\n').count().max(1);
                let arm_start = arm.body_line;
                let arm_end = arm_start + arm_lines.saturating_sub(1);
                if doc_line_1 < arm_start || doc_line_1 > arm_end {
                    continue;
                }
                let arm_start_0 = arm_start.saturating_sub(1) as u32;
                let arm_end_0 = arm_end as u32;
                if let Some(param_name) = token.strip_prefix('$') {
                    if param_name != "ret" && decl.params.iter().any(|p| p.name == param_name) {
                        let mut locs = Vec::new();
                        if include_declaration {
                            if let Some(r) =
                                find_inline_asm_param_range(&document.text, decl.name, param_name)
                            {
                                locs.push(LspLocation {
                                    uri: uri.clone(),
                                    range: r,
                                });
                            }
                        }
                        let needle = format!("${param_name}");
                        for r in collect_token_occurrences(
                            &document.text,
                            arm_start_0,
                            arm_end_0,
                            &needle,
                        ) {
                            locs.push(LspLocation {
                                uri: uri.clone(),
                                range: r,
                            });
                        }
                        return Some(locs);
                    }
                }
                if let Some(decl_range) =
                    find_label_decl_range(&document.text, arm_start_0, arm_end_0, &token)
                {
                    let locs =
                        collect_token_occurrences(&document.text, arm_start_0, arm_end_0, &token)
                            .into_iter()
                            .filter(|r| include_declaration || *r != decl_range)
                            .map(|range| LspLocation {
                                uri: uri.clone(),
                                range,
                            })
                            .collect();
                    return Some(locs);
                }
            }
        }
    }
    None
}

fn find_inline_asm_param_range(text: &str, fn_name: &str, param_name: &str) -> Option<LspRange> {
    for (idx, raw) in text.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start();
        if !trimmed.starts_with("asm") || !line.contains(fn_name) {
            continue;
        }
        let open = line.find('(')?;
        let close = line[open + 1..].find(')')? + open + 1;
        let params_slice = &line[open + 1..close];
        let prefix_chars = line[..open + 1].chars().count();
        if let Some((start, end)) = find_token_on_line(params_slice, param_name) {
            return Some(LspRange {
                start: LspPosition {
                    line: idx as u32,
                    character: (prefix_chars + start) as u32,
                },
                end: LspPosition {
                    line: idx as u32,
                    character: (prefix_chars + end) as u32,
                },
            });
        }
    }
    None
}

pub(super) fn inlay_hints_inline_asm_in_fol(
    document: &EditorDocument,
    program: &fol_resolver::ResolvedProgram,
    analyzed_path: &Path,
    range: LspRange,
) -> Vec<LspInlayHint> {
    let path_str = analyzed_path.to_string_lossy();
    let doc_lines: Vec<&str> = document.text.split('\n').collect();
    let mut hints = Vec::new();

    for unit in &program.syntax().source_units {
        if unit.path != path_str {
            continue;
        }
        for item in &unit.items {
            let Some(decl) = extract_asm_decl(&item.node) else {
                continue;
            };
            for arm in decl.arms {
                let arm_start_0 = arm.body_line.saturating_sub(1) as u32;
                let arm_lines = arm.body.split('\n').count().max(1) as u32;
                if arm_start_0 + arm_lines < range.start.line || arm_start_0 > range.end.line {
                    continue;
                }
                let Some(func) = parse_inline_asm_arm(
                    decl.name,
                    decl.options,
                    decl.params,
                    decl.return_type,
                    arm,
                ) else {
                    continue;
                };
                let analysis = asma::analyze::analyze_function(&func);
                collect_function_inst_inlay_hints(
                    &func,
                    &analysis,
                    &doc_lines,
                    arm_start_0,
                    range,
                    &mut hints,
                );
            }
        }
    }
    hints
}

pub(super) fn code_lenses_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
) -> Vec<LspCodeLens> {
    let owned_module;
    let owned_report;
    let (module, report, assembled_sizes) = match cached {
        Some(snap) => (&snap.module, &snap.report, Some(&snap.assembled_sizes)),
        None => {
            let Ok(m) = asma::syntax::parse_module(&document.text) else {
                return Vec::new();
            };
            owned_module = m;
            owned_report = asma::analyze::analyze_module(&owned_module);
            (&owned_module, &owned_report, None)
        }
    };
    let mut lenses = Vec::new();
    for (func, analysis) in module.functions().zip(report.functions.iter()) {
        let Some(range) = function_name_range(&document.text, func) else {
            continue;
        };
        let total_bytes = assembled_sizes
            .and_then(|map| map.get(&func.name).copied())
            .or_else(|| {
                asma::arch::assemble_function(func)
                    .ok()
                    .map(|a| a.bytes.len())
            });
        let summary = format_function_summary_inlay(total_bytes, analysis);
        lenses.push(LspCodeLens {
            range,
            command: Some(LspCommand {
                title: format!("⚙ {}: {summary}", func.arch),
                command: "fol.asm.inspect".to_string(),
                arguments: vec![
                    fol_json::Value::String(document.uri.as_str().to_string()),
                    fol_json::Value::String(func.name.clone()),
                ],
            }),
        });
    }
    lenses
}

pub(super) fn asm_decl_summary_for_lens(node: &AstNode) -> Option<String> {
    let decl = extract_asm_decl(node)?;
    if decl.arms.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for arm in decl.arms {
        let label = if arm.features.is_empty() {
            arm.arch.clone()
        } else {
            format!("{}+{}", arm.arch, arm.features.join("+"))
        };
        if let Some(func) =
            parse_inline_asm_arm(decl.name, decl.options, decl.params, decl.return_type, arm)
        {
            let analysis = asma::analyze::analyze_function(&func);
            let bytes = asma::arch::assemble_function(&func)
                .ok()
                .map(|a| a.bytes.len());
            let status = if !analysis.callee_saved_clobbered.is_empty() {
                format!("⚠ clobbers {}", analysis.callee_saved_clobbered.join(","))
            } else if analysis.abi_compliant {
                "ABI OK".to_string()
            } else {
                "⚠ ABI".to_string()
            };
            match bytes {
                Some(b) => parts.push(format!("{label}: {b}B · {status}")),
                None => parts.push(format!("{label}: {status}")),
            }
        } else {
            parts.push(label);
        }
    }
    Some(format!("⚙ {}", parts.join(" | ")))
}

struct AsmDeclParts<'a> {
    name: &'a str,
    options: &'a [AsmOption],
    params: &'a [fol_parser::ast::Parameter],
    return_type: Option<&'a FolType>,
    arms: &'a [fol_parser::ast::AsmTargetArm],
}

fn extract_asm_decl(node: &AstNode) -> Option<AsmDeclParts<'_>> {
    match node {
        AstNode::Commented { node, .. } => extract_asm_decl(node),
        AstNode::AsmDecl {
            name,
            options,
            params,
            return_type,
            arms,
            ..
        } => Some(AsmDeclParts {
            name: name.as_str(),
            options: options.as_slice(),
            params: params.as_slice(),
            return_type: return_type.as_ref(),
            arms: arms.as_slice(),
        }),
        _ => None,
    }
}

fn parse_inline_asm_arm(
    name: &str,
    options: &[AsmOption],
    params: &[fol_parser::ast::Parameter],
    return_type: Option<&FolType>,
    arm: &fol_parser::ast::AsmTargetArm,
) -> Option<Function> {
    let arch = Arch::parse(&arm.arch)?;
    let explicit_abi = options.iter().find_map(|o| match o {
        AsmOption::Abi(abi) => Some(abi.as_str()),
        _ => None,
    });
    let cc = match explicit_abi {
        Some(raw) => CallingConv::parse_for_arch(raw, arch)
            .filter(|cc| cc.is_compatible_with(arch))
            .unwrap_or_else(|| arch.default_calling_conv()),
        None => arch.default_calling_conv(),
    };
    let abi_params: Vec<AbiParam> = params
        .iter()
        .map(|p| AbiParam {
            name: p.name.clone(),
            ty: fol_type_to_approx_abi(&p.param_type),
        })
        .collect();
    let abi_ret = return_type
        .map(fol_type_to_approx_abi)
        .unwrap_or(AbiType::Void);
    let sig = AbiSignature::new(abi_params, abi_ret, cc);
    let mut func =
        asma::syntax::parse_function_body(name, arch, sig, &arm.body, &BodyParseContext::default())
            .ok()?;
    func.allow_unsaved = options.iter().any(|o| matches!(o, AsmOption::AllowUnsaved));
    Some(func)
}

fn fol_type_to_approx_abi(ty: &FolType) -> AbiType {
    match ty {
        FolType::None => AbiType::Void,
        FolType::Bool => AbiType::Bool,
        FolType::Int { size, signed } => match (size, signed) {
            (Some(fol_parser::ast::IntSize::I8), true) => AbiType::I8,
            (Some(fol_parser::ast::IntSize::I8), false) => AbiType::U8,
            (Some(fol_parser::ast::IntSize::I16), true) => AbiType::I16,
            (Some(fol_parser::ast::IntSize::I16), false) => AbiType::U16,
            (Some(fol_parser::ast::IntSize::I32), true) => AbiType::I32,
            (Some(fol_parser::ast::IntSize::I32), false) => AbiType::U32,
            (_, false) => AbiType::U64,
            (_, true) => AbiType::I64,
        },
        FolType::Float { size } => match size {
            Some(fol_parser::ast::FloatSize::F32) => AbiType::F32,
            _ => AbiType::F64,
        },
        FolType::Named { name, .. } => match name.as_str() {
            "non" => AbiType::Void,
            "bol" => AbiType::Bool,
            "i8" => AbiType::I8,
            "u8" => AbiType::U8,
            "i16" => AbiType::I16,
            "u16" => AbiType::U16,
            "i32" => AbiType::I32,
            "u32" => AbiType::U32,
            "int" | "i64" | "arch" => AbiType::I64,
            "u64" | "uarch" => AbiType::U64,
            "f32" => AbiType::F32,
            "flt" | "f64" => AbiType::F64,
            _ => AbiType::Ptr,
        },
        FolType::Pointer { .. }
        | FolType::Vector { .. }
        | FolType::Sequence { .. }
        | FolType::Array { .. } => AbiType::Ptr,
        _ => AbiType::I64,
    }
}

fn encode_single_instruction(arch: Arch, inst: &Instruction) -> Option<Vec<u8>> {
    let mut func = Function::new(
        "__single",
        arch,
        AbiSignature::new(Vec::new(), AbiType::Void, arch.default_calling_conv()),
    );
    func.items.push(FunctionItem::Inst(inst.clone()));
    asma::arch::assemble_function(&func).ok().map(|a| a.bytes)
}

fn format_hex_bytes(bytes: &[u8], max_shown: usize) -> String {
    let shown: Vec<String> = bytes
        .iter()
        .take(max_shown)
        .map(|b| format!("{b:02x}"))
        .collect();
    if bytes.len() > max_shown {
        format!("{} …", shown.join(" "))
    } else {
        shown.join(" ")
    }
}

fn format_function_summary_inlay(
    total_bytes: Option<usize>,
    analysis: &FunctionAnalysis,
) -> String {
    let mut parts = Vec::new();
    if let Some(bytes) = total_bytes {
        parts.push(format!("{bytes}B"));
    }
    if !analysis.callee_saved_clobbered.is_empty() {
        parts.push(format!(
            "⚠ clobbers {}",
            analysis.callee_saved_clobbered.join(", ")
        ));
    } else if analysis.net_stack_delta != 0 {
        parts.push(format!("⚠ stack {:+}", analysis.net_stack_delta));
    } else if analysis.abi_compliant {
        parts.push("ABI OK".to_string());
    } else {
        parts.push("⚠ ABI".to_string());
    }
    parts.join(" · ")
}

fn enclosing_function_with_analysis<'a>(
    module: &'a Module,
    report: &'a AnalysisReport,
    target_line: u32,
) -> Option<(&'a Function, Option<&'a FunctionAnalysis>)> {
    module
        .functions()
        .enumerate()
        .filter(|(_, f)| f.span.is_some_and(|s| s.line <= target_line))
        .max_by_key(|(_, f)| f.span.map(|s| s.line).unwrap_or(0))
        .map(|(idx, f)| (f, report.functions.get(idx)))
}

fn register_abi_role(arch: Arch, cc: CallingConv, name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    match arch {
        Arch::X86_64 => match lower.as_str() {
            "rsp" | "esp" | "sp" | "spl" => "stack pointer (callee-saved)",
            "rbp" | "ebp" | "bp" | "bpl" => "frame pointer (callee-saved)",
            "rax" | "eax" | "ax" | "al" | "ah" => "return / scratch (caller-saved)",
            "rbx" | "ebx" | "bx" | "bl" | "bh" | "r12" | "r12d" | "r12w" | "r12b" | "r13"
            | "r13d" | "r13w" | "r13b" | "r14" | "r14d" | "r14w" | "r14b" | "r15" | "r15d"
            | "r15w" | "r15b" => "callee-saved GPR",
            "rdi" | "edi" | "di" | "dil" => match cc {
                CallingConv::Win64 => "callee-saved GPR (win64)",
                _ => "arg 1 (caller-saved)",
            },
            "rsi" | "esi" | "si" | "sil" => match cc {
                CallingConv::Win64 => "callee-saved GPR (win64)",
                _ => "arg 2 (caller-saved)",
            },
            "rdx" | "edx" | "dx" | "dl" | "dh" => "arg / return hi (caller-saved)",
            "rcx" | "ecx" | "cx" | "cl" | "ch" => "arg / shift count (caller-saved)",
            "r8" | "r8d" | "r8w" | "r8b" | "r9" | "r9d" | "r9w" | "r9b" => "arg (caller-saved)",
            "r10" | "r10d" | "r10w" | "r10b" | "r11" | "r11d" | "r11w" | "r11b" => {
                "scratch (caller-saved)"
            }
            s if s.starts_with("xmm") || s.starts_with("ymm") => "SIMD vector register",
            _ => "x86_64 register",
        },
        Arch::Aarch64 => match lower.as_str() {
            "sp" => "stack pointer (callee-saved)",
            "x29" | "fp" => "frame pointer (callee-saved)",
            "x30" | "lr" => "link register",
            "x0" | "w0" => "arg 1 / return (caller-saved)",
            "x1" | "w1" | "x2" | "w2" | "x3" | "w3" | "x4" | "w4" | "x5" | "w5" | "x6" | "w6"
            | "x7" | "w7" => "arg (caller-saved)",
            "x19" | "w19" | "x20" | "w20" | "x21" | "w21" | "x22" | "w22" | "x23" | "w23"
            | "x24" | "w24" | "x25" | "w25" | "x26" | "w26" | "x27" | "w27" | "x28" | "w28" => {
                "callee-saved GPR"
            }
            "xzr" | "wzr" => "zero register (read-only)",
            s if s.starts_with('v')
                || s.starts_with('q')
                || s.starts_with('d')
                || s.starts_with('s') =>
            {
                "NEON / FP register"
            }
            _ => "scratch (caller-saved)",
        },
        Arch::Riscv64 => match lower.as_str() {
            "zero" | "x0" => "hardwired zero",
            "ra" | "x1" => "return address (caller-saved)",
            "sp" | "x2" => "stack pointer (callee-saved)",
            "gp" | "x3" => "global pointer",
            "tp" | "x4" => "thread pointer",
            "a0" | "x10" | "a1" | "x11" => "arg / return (caller-saved)",
            "a2" | "x12" | "a3" | "x13" | "a4" | "x14" | "a5" | "x15" | "a6" | "x16" | "a7"
            | "x17" => "arg (caller-saved)",
            "s0" | "fp" | "x8" => "frame pointer (callee-saved)",
            "s1" | "x9" | "s2" | "x18" | "s3" | "x19" | "s4" | "x20" | "s5" | "x21" | "s6"
            | "x22" | "s7" | "x23" | "s8" | "x24" | "s9" | "x25" | "s10" | "x26" | "s11"
            | "x27" => "callee-saved GPR",
            s if s.starts_with("ft") || s.starts_with("fa") || s.starts_with("fs") => {
                "floating-point register"
            }
            s if s.starts_with('v') => "RVV vector register",
            _ => "temporary (caller-saved)",
        },
    }
}

pub(super) fn definition_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
    position: LspPosition,
) -> Option<LspLocation> {
    let owned_module;
    let module = match cached {
        Some(snap) => &snap.module,
        None => {
            owned_module = asma::syntax::parse_module(&document.text).ok()?;
            &owned_module
        }
    };
    let line_text = asm_line(&document.text, position.line)?;
    let code_line = strip_asm_comment(line_text);
    let (_, _, token) = asm_token_at_position(code_line, position.character)?;
    let uri = document.uri.as_str().to_string();

    if let Some(func) = module.functions().find(|func| func.name == token) {
        let range = function_name_range(&document.text, func)?;
        return Some(LspLocation { uri, range });
    }

    let target_line = position.line + 1;
    let in_function = enclosing_function(module, target_line).and_then(|func| {
        if let Some(param_name) = token.strip_prefix('$') {
            return find_param_decl_range(&document.text, func, param_name);
        }
        let (start_line, end_line) = function_line_bounds(&document.text, module, func);
        find_label_decl_range(&document.text, start_line, end_line, &token)
    });
    let range = in_function.or_else(|| {
        asm_data::data_labels(module)
            .iter()
            .find(|label| label.name == token)?
            .range(&document.text)
    })?;
    Some(LspLocation { uri, range })
}

pub(super) fn references_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
    position: LspPosition,
    include_declaration: bool,
) -> Vec<LspLocation> {
    let owned_module;
    let module = match cached {
        Some(snap) => &snap.module,
        None => {
            let Ok(m) = asma::syntax::parse_module(&document.text) else {
                return Vec::new();
            };
            owned_module = m;
            &owned_module
        }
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

    if let Some(label) = asm_data::data_labels(module)
        .iter()
        .find(|label| label.name == token)
    {
        let declared = label.range(&document.text);
        let total_lines = document.text.split('\n').count() as u32;
        return collect_token_occurrences(&document.text, 0, total_lines, &token)
            .into_iter()
            .filter(|range| include_declaration || Some(*range) != declared)
            .map(|range| LspLocation {
                uri: uri.clone(),
                range,
            })
            .collect();
    }

    let target_line = position.line + 1;
    let Some(func) = enclosing_function(module, target_line) else {
        return Vec::new();
    };
    let (start_line, end_line) = function_line_bounds(&document.text, module, func);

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
    cached: Option<&AsmSnapshot>,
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

    let owned_module = cached
        .is_none()
        .then(|| asma::syntax::parse_module(&document.text).ok())
        .flatten();
    if let Some(module) = cached.map(|s| &s.module).or(owned_module.as_ref()) {
        for func in module.functions() {
            push(
                func.name.clone(),
                3,
                format!("fn [{} / {}]", func.arch, func.sig.calling_conv),
            );
        }

        let target_line = position.line + 1;
        if let Some(func) = enclosing_function(module, target_line) {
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
            let (start_line, end_line) = function_line_bounds(&document.text, module, func);
            for label in collect_label_names(&document.text, start_line, end_line) {
                push(label, 20, "asm label".to_string());
            }
            for &(reg, role) in arch_registers(func.arch) {
                push(reg.to_string(), 6, format!("{} {role}", func.arch));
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

    for directive in asm_data::directive_names() {
        push(directive.to_string(), 14, "asm directive".to_string());
    }

    items
}

pub(super) fn semantic_tokens_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
) -> Vec<u32> {
    let owned_module = cached
        .is_none()
        .then(|| asma::syntax::parse_module(&document.text).ok())
        .flatten();
    let module = cached.map(|s| &s.module).or(owned_module.as_ref());
    let mut current_arch = module
        .and_then(|m| m.functions().next().map(|f| f.arch))
        .unwrap_or(Arch::X86_64);

    let mut tokens = Tokens::default();
    for (line, raw) in document.text.split('\n').enumerate() {
        let line = line as u32;
        if let Some(func) = module.and_then(|module| enclosing_function(module, line + 1)) {
            current_arch = func.arch;
        }
        for (start, length, token_type) in line_tokens(raw, current_arch, module) {
            tokens.add(line, start, length, token_type, 0);
        }
    }
    tokens.encode()
}

/// The tokens inside the `asm[]` arms of a `.fol` file: line, column, length
/// and type.
pub(super) fn inline_asm_tokens(
    text: &str,
    program: &fol_resolver::ResolvedProgram,
    path: &Path,
) -> Vec<(u32, u32, u32, u32)> {
    let path = path.to_string_lossy();
    let units = &program.syntax().source_units;
    let items = units
        .iter()
        .filter(|unit| unit.path == path)
        .flat_map(|unit| &unit.items);
    let mut tokens = Vec::new();
    for arm in items
        .filter_map(|item| extract_asm_decl(&item.node))
        .flat_map(|decl| decl.arms)
    {
        let Some(arch) = Arch::parse(&arm.arch) else {
            continue;
        };
        let first = arm.body_line.saturating_sub(1);
        let count = arm.body.split('\n').count();
        for (line, raw) in text.split('\n').enumerate().skip(first).take(count) {
            let open = if line == first {
                raw.find('{').map_or(raw.len(), |open| open + 1)
            } else {
                0
            };
            let body = strip_asm_comment(&raw[open..]);
            let body = body.split('}').next().unwrap_or(body);
            let shift = raw[..open].chars().count() as u32;
            for (start, length, token_type) in line_tokens(body, arch, None) {
                tokens.push((line as u32, shift + start, length, token_type));
            }
        }
    }
    tokens
}

/// The tokens of one line of assembly: column, length and type.
fn line_tokens(raw: &str, arch: Arch, module: Option<&Module>) -> Vec<(u32, u32, u32)> {
    const TOK_TYPE: u32 = 1;
    const TOK_FUNCTION: u32 = 2;
    const TOK_PARAMETER: u32 = 3;
    const TOK_METHOD: u32 = 5;
    const TOK_LABEL: u32 = 8;
    const TOK_PROPERTY: u32 = 9;
    const TOK_MACRO: u32 = 11;

    let code = strip_asm_comment(raw);
    let chars: Vec<char> = code.chars().collect();
    let mut words: Vec<(usize, usize, String)> = Vec::new();
    let mut in_quote = false;
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '"' {
            in_quote = !in_quote;
        } else if in_quote && chars[i] == '\\' {
            i += 1;
        } else if !in_quote && is_asm_token_char(chars[i]) {
            let start = i;
            while i < chars.len() && is_asm_token_char(chars[i]) {
                i += 1;
            }
            words.push((start, i, chars[start..i].iter().collect()));
            continue;
        }
        i += 1;
    }
    let Some((_, first_end, first)) = words.first() else {
        return Vec::new();
    };
    let has_leading_label = chars[*first_end..].iter().find(|ch| !ch.is_whitespace()) == Some(&':');
    let fn_idx = words.iter().position(|(_, _, word)| word == "fn");
    let is_directive = fn_idx.is_none() && !has_leading_label && asm_data::is_directive(first);
    let is_type = |word: &str| {
        matches!(
            word,
            "i8" | "u8"
                | "i16"
                | "u16"
                | "i32"
                | "u32"
                | "i64"
                | "u64"
                | "f32"
                | "f64"
                | "bool"
                | "ptr"
                | "void"
        )
    };

    let mut tokens = Vec::new();
    for (idx, (start, end, word)) in words.iter().enumerate() {
        let in_options = || {
            let bracket = chars[..*start]
                .iter()
                .rev()
                .find(|c| matches!(c, '[' | ']'));
            bracket == Some(&'[')
        };
        let token_type = if let Some(fn_idx) = fn_idx {
            match idx {
                _ if idx <= fn_idx => TOK_MACRO,
                _ if idx == fn_idx + 1 => TOK_FUNCTION,
                _ if in_options() || is_type(word) => TOK_TYPE,
                _ => TOK_PARAMETER,
            }
        } else if is_directive {
            match idx {
                0 => TOK_MACRO,
                _ if asm_data::is_directive(word) => TOK_MACRO,
                _ if first == ".sym" || first == ".export" => TOK_LABEL,
                _ => continue,
            }
        } else if has_leading_label && idx == 0 {
            TOK_LABEL
        } else if idx == usize::from(has_leading_label) {
            if asm_data::is_directive(word) {
                TOK_MACRO
            } else {
                TOK_METHOD
            }
        } else if word.starts_with('$') {
            TOK_PARAMETER
        } else if word.starts_with('.') {
            TOK_LABEL
        } else if asma::arch::parse_register(arch, word).is_some() {
            TOK_PROPERTY
        } else if module.is_some_and(|m| m.functions().any(|f| f.name == *word)) {
            TOK_FUNCTION
        } else if module.is_some_and(|module| asm_data::is_data_label(module, word)) {
            TOK_LABEL
        } else {
            continue;
        };
        tokens.push((*start as u32, (*end - *start) as u32, token_type));
    }
    tokens
}

pub(super) fn document_highlights_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
    position: LspPosition,
) -> Vec<LspDocumentHighlight> {
    let owned_module = cached
        .is_none()
        .then(|| asma::syntax::parse_module(&document.text).ok())
        .flatten();
    let Some(module) = cached.map(|s| &s.module).or(owned_module.as_ref()) else {
        return Vec::new();
    };
    let Some(line_text) = asm_line(&document.text, position.line) else {
        return Vec::new();
    };
    let code_line = strip_asm_comment(line_text);
    let Some((_, _, token)) = asm_token_at_position(code_line, position.character) else {
        return Vec::new();
    };

    let locs = references_asm_document(document, cached, position, true);
    if !locs.is_empty() {
        return locs
            .into_iter()
            .map(|loc| {
                let kind = asm_occurrence_highlight_kind(&document.text, loc.range);
                LspDocumentHighlight {
                    range: loc.range,
                    kind: Some(kind),
                }
            })
            .collect();
    }

    let target_line = position.line + 1;
    let Some(func) = enclosing_function(module, target_line) else {
        return Vec::new();
    };
    if asma::arch::parse_register(func.arch, &token).is_some() || token == "$ret" {
        let (start_line, end_line) = function_line_bounds(&document.text, module, func);
        return collect_token_occurrences(&document.text, start_line, end_line, &token)
            .into_iter()
            .map(|range| {
                let kind = asm_occurrence_highlight_kind(&document.text, range);
                LspDocumentHighlight {
                    range,
                    kind: Some(kind),
                }
            })
            .collect();
    }

    Vec::new()
}

fn asm_occurrence_highlight_kind(text: &str, range: LspRange) -> u8 {
    let Some(raw) = asm_line(text, range.start.line) else {
        return 2;
    };
    let code = strip_asm_comment(raw);
    let trimmed = code.trim();
    if trimmed.starts_with("fn ") || trimmed.starts_with(".export fn ") || trimmed.ends_with(':') {
        return 3;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let mnemonic = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("");
    if matches!(
        mnemonic,
        "mov"
            | "mv"
            | "add"
            | "sub"
            | "imul"
            | "mul"
            | "xor"
            | "and"
            | "or"
            | "lea"
            | "ldr"
            | "ld"
            | "pop"
            | "vmovdqu"
            | "vpxor"
            | "vpaddd"
            | "vpcmpeqb"
            | "vpcmpgtb"
            | "vpmovmskb"
            | "vpbroadcastb"
            | "vpshufb"
            | "addi"
            | "li"
    ) {
        if let Some(first_op) = rest.split(',').next() {
            let prefix_chars = code.chars().count().saturating_sub(rest.chars().count());
            let first_end = prefix_chars + first_op.chars().count();
            if (range.start.character as usize) >= prefix_chars
                && (range.end.character as usize) <= first_end
            {
                return 3;
            }
        }
    }
    2
}

pub(super) fn folding_ranges_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
) -> Vec<LspFoldingRange> {
    let mut folds = Vec::new();
    let owned_module = cached
        .is_none()
        .then(|| asma::syntax::parse_module(&document.text).ok())
        .flatten();
    if let Some(module) = cached.map(|s| &s.module).or(owned_module.as_ref()) {
        for func in module.functions() {
            let (start_line, end_line) = function_line_bounds(&document.text, module, func);
            let mut last_non_empty = start_line;
            for line_idx in start_line..end_line {
                if asm_line(&document.text, line_idx).is_some_and(|l| !l.trim().is_empty()) {
                    last_non_empty = line_idx;
                }
            }
            if last_non_empty > start_line {
                folds.push(LspFoldingRange {
                    start_line,
                    start_character: None,
                    end_line: last_non_empty,
                    end_character: None,
                    kind: Some("region".to_string()),
                });
            }
        }
    }

    let mut run_start: Option<u32> = None;
    let mut run_end = 0u32;
    for (idx, raw) in document.text.split('\n').enumerate() {
        let trimmed = raw.trim();
        if trimmed.starts_with(';') || trimmed.starts_with("//") {
            if run_start.is_none() {
                run_start = Some(idx as u32);
            }
            run_end = idx as u32;
        } else if let Some(s) = run_start.take() {
            if run_end > s {
                folds.push(LspFoldingRange {
                    start_line: s,
                    start_character: None,
                    end_line: run_end,
                    end_character: None,
                    kind: Some("comment".to_string()),
                });
            }
        }
    }
    if let Some(s) = run_start {
        if run_end > s {
            folds.push(LspFoldingRange {
                start_line: s,
                start_character: None,
                end_line: run_end,
                end_character: None,
                kind: Some("comment".to_string()),
            });
        }
    }
    folds
}

pub(super) fn prepare_rename_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
    position: LspPosition,
) -> Option<LspPrepareRenameResult> {
    let owned_module = cached
        .is_none()
        .then(|| asma::syntax::parse_module(&document.text).ok())
        .flatten();
    let module = cached.map(|s| &s.module).or(owned_module.as_ref())?;
    let line_text = asm_line(&document.text, position.line)?;
    let code_line = strip_asm_comment(line_text);
    let (tok_start, tok_end, token) = asm_token_at_position(code_line, position.character)?;
    let range = LspRange {
        start: LspPosition {
            line: position.line,
            character: tok_start as u32,
        },
        end: LspPosition {
            line: position.line,
            character: tok_end as u32,
        },
    };

    if token == "$ret"
        || matches!(
            token.as_str(),
            ".arch" | ".abi" | ".export" | ".section" | ".data" | ".rodata" | "fn"
        )
    {
        return None;
    }

    if module.functions().any(|f| f.name == token) || asm_data::is_data_label(module, &token) {
        return Some(LspPrepareRenameResult {
            range,
            placeholder: token,
        });
    }

    let func = enclosing_function(module, position.line + 1)?;
    let (start_line, end_line) = function_line_bounds(&document.text, module, func);
    if let Some(param_name) = token.strip_prefix('$') {
        if func
            .sig
            .param_locations(func.arch)
            .iter()
            .any(|(n, _, _)| n == param_name)
        {
            return Some(LspPrepareRenameResult {
                range,
                placeholder: param_name.to_string(),
            });
        }
    } else if (func
        .sig
        .param_locations(func.arch)
        .iter()
        .any(|(n, _, _)| n == &token)
        && func
            .span
            .is_some_and(|s| s.line.saturating_sub(1) == position.line))
        || find_label_decl_range(&document.text, start_line, end_line, &token).is_some()
    {
        return Some(LspPrepareRenameResult {
            range,
            placeholder: token,
        });
    }

    None
}

pub(super) fn rename_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
    position: LspPosition,
    new_name: &str,
) -> EditorResult<LspWorkspaceEdit> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(EditorError::new(
            EditorErrorKind::InvalidInput,
            "rename target name cannot be empty",
        ));
    }
    let Some(prep) = prepare_rename_asm_document(document, cached, position) else {
        return Err(EditorError::new(
            EditorErrorKind::InvalidInput,
            format!(
                "no renameable asm symbol at {}:{}",
                position.line, position.character
            ),
        ));
    };
    let locs = references_asm_document(document, cached, position, true);
    if locs.is_empty() {
        return Err(EditorError::new(
            EditorErrorKind::InvalidInput,
            "no references found for asm rename target",
        ));
    }
    let clean_new = trimmed.strip_prefix('$').unwrap_or(trimmed);
    let is_param = prep.placeholder != trimmed || {
        let line_text = asm_line(&document.text, position.line).unwrap_or("");
        asm_token_at_position(strip_asm_comment(line_text), position.character)
            .is_some_and(|(_, _, tok)| tok.starts_with('$'))
            || locs.iter().any(|loc| {
                asm_line(&document.text, loc.range.start.line)
                    .and_then(|l| l.chars().nth(loc.range.start.character as usize))
                    == Some('$')
            })
    };

    let mut edits = Vec::new();
    for loc in locs {
        let starts_with_dollar = asm_line(&document.text, loc.range.start.line)
            .and_then(|l| l.chars().nth(loc.range.start.character as usize))
            == Some('$');
        let replacement = if is_param && starts_with_dollar {
            format!("${clean_new}")
        } else if is_param {
            clean_new.to_string()
        } else {
            trimmed.to_string()
        };
        edits.push(LspTextEdit {
            range: loc.range,
            new_text: replacement,
        });
    }
    let mut changes = BTreeMap::new();
    changes.insert(document.uri.as_str().to_string(), edits);
    Ok(LspWorkspaceEdit { changes })
}

pub(super) fn signature_help_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
    position: LspPosition,
) -> Option<LspSignatureHelp> {
    let owned_module = cached
        .is_none()
        .then(|| asma::syntax::parse_module(&document.text).ok())
        .flatten();
    let module = cached.map(|s| &s.module).or(owned_module.as_ref())?;
    let line_text = asm_line(&document.text, position.line)?;
    let code_line = strip_asm_comment(line_text);
    let trimmed = code_line.trim();
    let callee = trimmed
        .strip_prefix("call ")
        .or_else(|| trimmed.strip_prefix("bl "))
        .or_else(|| trimmed.strip_prefix("jal "))
        .map(|rest| {
            let trimmed_rest = rest.trim();
            trimmed_rest
                .strip_prefix('@')
                .unwrap_or(trimmed_rest)
                .chars()
                .take_while(|c| is_asm_token_char(*c))
                .collect::<String>()
        })?;
    let func = module.functions().find(|f| f.name == callee)?;
    let param_locs = func.sig.param_locations(func.arch);
    let params_info: Vec<LspParameterInformation> = param_locs
        .iter()
        .map(|(name, ty, loc)| LspParameterInformation {
            label: format!("{name}: {ty} [{}]", format_abi_loc(loc)),
        })
        .collect();
    let params_str = params_info
        .iter()
        .map(|p| p.label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let ret_loc = func
        .sig
        .return_location(func.arch)
        .map(|l| format!(" -> {}", format_abi_loc(&l)))
        .unwrap_or_default();
    let label = format!(
        "fn {}({params_str}): {}{ret_loc} [{} / {}]",
        func.name, func.sig.ret, func.arch, func.sig.calling_conv
    );
    Some(LspSignatureHelp {
        signatures: vec![LspSignatureInformation {
            label,
            parameters: params_info,
        }],
        active_signature: Some(0),
        active_parameter: Some(0),
    })
}

pub(super) fn code_actions_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
    uri: &str,
    range: LspRange,
) -> Vec<LspCodeAction> {
    let owned_module;
    let owned_report;
    let (module, report) = match cached {
        Some(snap) => (&snap.module, &snap.report),
        None => {
            let Ok(m) = asma::syntax::parse_module(&document.text) else {
                return Vec::new();
            };
            owned_module = m;
            owned_report = asma::analyze::analyze_module(&owned_module);
            (&owned_module, &owned_report)
        }
    };

    let mut actions = Vec::new();
    for (func, analysis) in module.functions().zip(report.functions.iter()) {
        let (start_line, end_line) = function_line_bounds(&document.text, module, func);
        if range.end.line < start_line || (end_line > start_line && range.start.line >= end_line) {
            continue;
        }
        actions.extend(save_restore_actions(
            &document.text,
            func.arch,
            &analysis.callee_saved_clobbered,
            start_line + 1..end_line,
            uri,
        ));
    }
    actions
}

impl SemanticSnapshot {
    /// Quick fixes for the `asm[]` arms of a `.fol` document.
    pub(super) fn inline_asm_code_actions(
        &self,
        document: &EditorDocument,
        uri: &str,
        range: LspRange,
    ) -> Vec<LspCodeAction> {
        let (Some((_, program)), Some(path)) =
            (self.current_resolved_package(), self.analyzed_path.as_ref())
        else {
            return Vec::new();
        };
        let path = path.to_string_lossy();
        let units = &program.syntax().source_units;
        let items = units
            .iter()
            .filter(|unit| unit.path == path)
            .flat_map(|unit| &unit.items);
        let mut actions = Vec::new();
        for item in items {
            let Some(decl) = extract_asm_decl(&item.node) else {
                continue;
            };
            let header = program
                .syntax_index()
                .origin(item.node_id)
                .map_or(u32::MAX, |origin| origin.line.saturating_sub(1) as u32);
            for arm in decl.arms {
                let start_line = arm.body_line.saturating_sub(1) as u32;
                let end_line = start_line + arm.body.split('\n').count() as u32;
                if range.end.line < start_line.min(header) || range.start.line >= end_line {
                    continue;
                }
                let func = parse_inline_asm_arm(
                    decl.name,
                    decl.options,
                    decl.params,
                    decl.return_type,
                    arm,
                );
                let Some(func) = func else {
                    continue;
                };
                actions.extend(save_restore_actions(
                    &document.text,
                    func.arch,
                    &asma::analyze::analyze_function(&func).callee_saved_clobbered,
                    start_line + 1..end_line,
                    uri,
                ));
            }
        }
        actions
    }
}

/// One action per clobbered register: save it on entry and restore it before
/// every `ret` of the body.
fn save_restore_actions(
    text: &str,
    arch: Arch,
    clobbered: &[String],
    body: std::ops::Range<u32>,
    uri: &str,
) -> Vec<LspCodeAction> {
    let code: Vec<&str> = text
        .split('\n')
        .skip(body.start as usize)
        .take(body.len())
        .map(strip_asm_comment)
        .collect();
    let first_return = code.iter().copied().find(|line| line.trim() == "ret");
    let Some(first_return) = first_return else {
        return Vec::new();
    };
    let indent = &first_return[..first_return.len() - first_return.trim_start().len()];
    let insert = |line: u32, instructions: &[String]| {
        let position = LspPosition { line, character: 0 };
        LspTextEdit {
            range: LspRange {
                start: position,
                end: position,
            },
            new_text: instructions
                .iter()
                .map(|instruction| format!("{indent}{instruction}\n"))
                .collect(),
        }
    };
    clobbered
        .iter()
        .map(|reg| {
            let (save, restore) = match arch {
                Arch::X86_64 => (vec![format!("push {reg}")], vec![format!("pop {reg}")]),
                Arch::Aarch64 => (
                    vec![format!("str {reg}, [sp, #-16]!")],
                    vec![format!("ldr {reg}, [sp], #16")],
                ),
                Arch::Riscv64 => (
                    vec!["addi sp, sp, -16".to_string(), format!("sd {reg}, 0(sp)")],
                    vec![format!("ld {reg}, 0(sp)"), "addi sp, sp, 16".to_string()],
                ),
            };
            let mut edits = vec![insert(body.start, &save)];
            for (line, code) in (body.start..).zip(&code) {
                if code.trim() == "ret" {
                    edits.push(insert(line, &restore));
                }
            }
            LspCodeAction {
                title: format!("Save/restore callee-saved register {reg}"),
                kind: "quickfix".to_string(),
                diagnostics: Vec::new(),
                is_preferred: Some(true),
                edit: LspWorkspaceEdit {
                    changes: BTreeMap::from([(uri.to_string(), edits)]),
                },
            }
        })
        .collect()
}

pub(super) fn document_symbols_asm_document(
    document: &EditorDocument,
    cached: Option<&AsmSnapshot>,
) -> Vec<LspDocumentSymbol> {
    let owned_module;
    let module = match cached {
        Some(snap) => &snap.module,
        None => {
            let Ok(m) = asma::syntax::parse_module(&document.text) else {
                return Vec::new();
            };
            owned_module = m;
            &owned_module
        }
    };
    let functions = module.functions().map(|func| {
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
    });
    let labels = asm_data::data_labels(module);
    let labels = labels.iter().filter_map(|label| {
        let range = label.range(&document.text)?;
        Some(LspDocumentSymbol {
            name: label.name.to_string(),
            kind: if label.is_constant() { 14 } else { 13 },
            range,
            selection_range: range,
            children: Vec::new(),
        })
    });
    let mut symbols: Vec<_> = functions.chain(labels).collect();
    symbols.sort_by_key(|symbol| (symbol.range.start.line, symbol.range.start.character));
    symbols
}

fn asm_line(text: &str, line: u32) -> Option<&str> {
    text.split('\n')
        .nth(line as usize)
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

pub(super) fn strip_asm_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_quote = false;
    let mut i = 0usize;
    while i < bytes.len() {
        if in_quote {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_quote = true;
            i += 1;
            continue;
        }
        if bytes[i] == b';' || (bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/')) {
            return &line[..i];
        }
        i += 1;
    }
    line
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
    let lines = text.split('\n').enumerate();
    let lines = lines
        .skip(start_line as usize)
        .take(end_line.saturating_sub(start_line) as usize);
    for (line, raw) in lines {
        let code = strip_asm_comment(raw);
        let trimmed = code.trim_start();
        let start = (code.chars().count() - trimmed.chars().count()) as u32;
        let after = trimmed.strip_prefix(label).map(str::trim_start);
        if after.is_some_and(|after| after.starts_with(':')) {
            return Some(LspRange {
                start: LspPosition {
                    line: line as u32,
                    character: start,
                },
                end: LspPosition {
                    line: line as u32,
                    character: start + label.chars().count() as u32,
                },
            });
        }
    }
    None
}

fn collect_label_names(text: &str, start_line: u32, end_line: u32) -> Vec<String> {
    let lines = text.split('\n').skip(start_line as usize);
    lines
        .take(end_line.saturating_sub(start_line) as usize)
        .filter_map(|raw| {
            let code = strip_asm_comment(raw).trim_start();
            let end = code.find(|ch| !is_asm_token_char(ch))?;
            let is_label = end > 0 && code[end..].trim_start().starts_with(':');
            is_label.then(|| code[..end].to_string())
        })
        .collect()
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
            "mov",
            "movzx",
            "movsx",
            "add",
            "sub",
            "imul",
            "idiv",
            "xor",
            "and",
            "or",
            "not",
            "neg",
            "shl",
            "shr",
            "sar",
            "cmp",
            "test",
            "lea",
            "cmove",
            "cmovne",
            "jmp",
            "je",
            "jne",
            "jl",
            "jle",
            "jg",
            "jge",
            "jb",
            "jae",
            "call",
            "ret",
            "push",
            "pop",
            "nop",
            "cpuid",
            "xchg",
            "tzcnt",
            "lzcnt",
            "popcnt",
            "pext",
            "pdep",
            "vmovdqu",
            "vmovdqa",
            "vpxor",
            "vpaddd",
            "vpcmpeqb",
            "vpcmpgtb",
            "vpmovmskb",
            "vpbroadcastb",
            "vpshufb",
            "vpunpcklbw",
            "vpunpckhbw",
            "vpmullw",
            "vpackuswb",
            "vpsrlw",
            "vaddps",
            "vmulps",
            "vfmadd231ps",
            "pcmpeqb",
            "pcmpgtb",
            "pmovmskb",
            "pshufb",
            "pmullw",
            "packuswb",
            "psrlw",
            "vzeroupper",
        ],
        Arch::Aarch64 => &[
            "mov", "add", "sub", "mul", "madd", "sdiv", "udiv", "and", "orr", "eor", "lsl", "lsr",
            "asr", "cmp", "csel", "b", "bl", "beq", "bne", "blt", "bge", "cbz", "cbnz", "ldr",
            "str", "ldrb", "strb", "stp", "ldp", "ret", "ld1", "st1", "cmeq", "cmgt", "tbl",
            "zip1", "zip2", "addv", "ldxr", "stxr", "dmb",
        ],
        Arch::Riscv64 => &[
            "mv", "li", "add", "addi", "addw", "sub", "subw", "mul", "div", "and", "or", "xor",
            "slli", "srli", "srai", "slt", "sltu", "ld", "sd", "lw", "sw", "lb", "sb", "j", "jal",
            "jalr", "beq", "bne", "blt", "bge", "bltu", "bgeu", "auipc", "lui", "ret", "vsetvli",
            "vle8.v", "vse8.v", "vmseq.vi", "vadd.vv", "vxor.vv", "lr.d", "sc.d", "amoadd.d",
        ],
    }
}

fn arch_registers(arch: Arch) -> &'static [(&'static str, &'static str)] {
    match arch {
        Arch::X86_64 => &[
            ("rax", "return / caller-saved"),
            ("rcx", "arg4 / caller-saved"),
            ("rdx", "arg3 / caller-saved"),
            ("rbx", "callee-saved"),
            ("rsp", "stack pointer"),
            ("rbp", "frame pointer / callee-saved"),
            ("rsi", "arg2 / caller-saved"),
            ("rdi", "arg1 / caller-saved"),
            ("r8", "arg5 / caller-saved"),
            ("r9", "arg6 / caller-saved"),
            ("r10", "caller-saved"),
            ("r11", "caller-saved"),
            ("r12", "callee-saved"),
            ("r13", "callee-saved"),
            ("r14", "callee-saved"),
            ("r15", "callee-saved"),
            ("xmm0", "fp/simd arg1 & return"),
            ("xmm1", "fp/simd arg2"),
            ("xmm2", "fp/simd arg3"),
            ("xmm3", "fp/simd arg4"),
            ("ymm0", "avx2 256-bit vector"),
            ("ymm1", "avx2 256-bit vector"),
            ("ymm2", "avx2 256-bit vector"),
            ("ymm3", "avx2 256-bit vector"),
        ],
        Arch::Aarch64 => &[
            ("x0", "arg1 / return"),
            ("x1", "arg2"),
            ("x2", "arg3"),
            ("x3", "arg4"),
            ("x4", "arg5"),
            ("x5", "arg6"),
            ("x6", "arg7"),
            ("x7", "arg8"),
            ("x9", "caller-saved"),
            ("x10", "caller-saved"),
            ("x19", "callee-saved"),
            ("x20", "callee-saved"),
            ("x29", "frame pointer"),
            ("x30", "link register"),
            ("sp", "stack pointer"),
            ("v0", "neon/fp arg1 & return"),
            ("v1", "neon/fp arg2"),
            ("v2", "neon/fp vector"),
            ("v3", "neon/fp vector"),
        ],
        Arch::Riscv64 => &[
            ("a0", "arg1 / return"),
            ("a1", "arg2 / return"),
            ("a2", "arg3"),
            ("a3", "arg4"),
            ("a4", "arg5"),
            ("a5", "arg6"),
            ("a6", "arg7"),
            ("a7", "arg8"),
            ("t0", "caller-saved temp"),
            ("t1", "caller-saved temp"),
            ("t2", "caller-saved temp"),
            ("s0", "callee-saved / fp"),
            ("s1", "callee-saved"),
            ("sp", "stack pointer"),
            ("ra", "return address"),
            ("v0", "rvv vector"),
            ("v1", "rvv vector"),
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

pub(super) fn is_asm_token_char(c: char) -> bool {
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
