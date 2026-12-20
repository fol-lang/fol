use crate::{
    diagnostic_to_lsp, EditorDocument, EditorWorkspaceMapping, LspLocation, LspPosition, LspRange,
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

use super::semantic::SemanticSnapshot;
use super::types::{
    EditorCompletionItem, LspCodeLens, LspCommand, LspDocumentSymbol, LspHover, LspInlayHint,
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

    let (func, analysis) = enclosing_function_with_analysis(module, report, target_line)?;
    hover_in_function_line(
        func,
        analysis,
        code_line,
        tok_start,
        &token,
        target_line,
        hover_range,
    )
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
    let func = enclosing_function(module, target_line)?;

    if let Some(param_name) = token.strip_prefix('$') {
        if param_name != "ret" {
            let range = find_param_decl_range(&document.text, func, param_name)?;
            return Some(LspLocation { uri, range });
        }
    }

    let (start_line, end_line) = function_line_bounds(&document.text, module, func);
    if let Some(range) = find_label_decl_range(&document.text, start_line, end_line, &token) {
        return Some(LspLocation { uri, range });
    }

    None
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
