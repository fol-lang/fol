use crate::cli::{AsmToolCommand, AsmToolSubcommand};
use crate::{
    FrontendCommandResult, FrontendConfig, FrontendError, FrontendErrorKind, FrontendResult,
};
use asma::analyze::analyze_module;
use asma::arch::disassemble_bytes;
use asma::ir::{AbiSignature, AbiType, Function, FunctionItem, Module, Section};
use asma::object::disassemble_object;
use asma::syntax::{format_function, format_module, parse_module};
use asma::target::{Arch, CallingConv, ObjectFormat, TargetSpec};
use asma::{assemble_module, assemble_source_to_object};
use std::fs;
use std::path::Path;

const _: () = assert!(
    asma::contract::ASMA_SCHEMA_VERSION == 1,
    "fol-frontend expects asma contract schema version 1"
);

/// Pretty JSON of an asma module or analysis report.
macro_rules! asma_json {
    ($value:expr) => {
        asma::json::to_string_pretty($value)
            .map_err(|e| FrontendError::new(FrontendErrorKind::Internal, e.to_string()))
    };
}

fn resolve_path(config: &FrontendConfig, raw: &str) -> std::path::PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        config.working_directory.join(p)
    }
}

pub fn run_asm_tool(
    command: &AsmToolCommand,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    let json = matches!(command.output.output, Some(crate::OutputMode::Json))
        || matches!(config.output.mode, crate::OutputMode::Json);

    match &command.command {
        AsmToolSubcommand::Disasm {
            path,
            symbol,
            arch,
            annotated,
        } => {
            let full = resolve_path(config, path);
            let bytes = fs::read(&full).map_err(|e| {
                FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    format!("failed to read '{}': {e}", full.display()),
                )
            })?;
            let module = if let Some(arch_name) = arch {
                let parsed_arch = Arch::parse(arch_name).ok_or_else(|| {
                    FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!("unknown arch '{arch_name}'"),
                    )
                })?;
                let insts = disassemble_bytes(parsed_arch, &bytes).map_err(|e| {
                    FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string())
                })?;
                let mut func = Function::new(
                    "raw",
                    parsed_arch,
                    AbiSignature::new(Vec::new(), AbiType::Void, CallingConv::Naked),
                );
                func.items = insts.into_iter().map(FunctionItem::Inst).collect();
                let mut sec = Section::text(parsed_arch);
                sec.functions.push(func);
                let mut m = Module::new(parsed_arch, CallingConv::Naked);
                m.sections.push(sec);
                m
            } else {
                disassemble_object(&bytes, symbol.as_deref()).map_err(|e| {
                    FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string())
                })?
            };
            let payload = if json {
                asma_json!(&module)?
            } else if *annotated {
                let mut out = format!(".arch {}\n.abi {}\n\n", module.arch, module.calling_conv);
                for func in module.functions() {
                    format_function(&mut out, func, true);
                    out.push('\n');
                }
                out
            } else {
                format_module(&module)
            };
            let mut res = FrontendCommandResult::new(
                "asm disasm",
                format!(
                    "disassembled {} ({} function(s))",
                    path,
                    module.functions().count()
                ),
            );
            res.payload = Some(payload);
            Ok(res)
        }
        AsmToolSubcommand::Inspect { path, symbol } => {
            let full = resolve_path(config, path);
            let bytes = fs::read(&full).map_err(|e| {
                FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    format!("failed to read '{}': {e}", full.display()),
                )
            })?;
            let module = disassemble_object(&bytes, symbol.as_deref())
                .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
            let report = analyze_module(&module);
            let payload = if json {
                asma_json!(&report)?
            } else {
                render_analysis_human(&report)
            };
            let mut res = FrontendCommandResult::new(
                "asm inspect",
                format!(
                    "inspected {} ({} function(s))",
                    path,
                    report.functions.len()
                ),
            );
            res.payload = Some(payload);
            Ok(res)
        }
        AsmToolSubcommand::Check { path } => {
            let full = resolve_path(config, path);
            let src = fs::read_to_string(&full).map_err(|e| {
                FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    format!("failed to read '{}': {e}", full.display()),
                )
            })?;
            let module = parse_module(&src)
                .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
            let report = analyze_module(&module);
            if report.has_errors() {
                let msg = if json {
                    asma_json!(&report)?
                } else {
                    report
                        .diagnostics
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                return Err(FrontendError::new(FrontendErrorKind::CommandFailed, msg));
            }
            assemble_module(&module)
                .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
            let payload = if json {
                asma_json!(&report)?
            } else {
                render_analysis_human(&report)
            };
            let mut res = FrontendCommandResult::new(
                "asm check",
                format!("checked {} ({} function(s))", path, report.functions.len()),
            );
            res.payload = Some(payload);
            Ok(res)
        }
        AsmToolSubcommand::Assemble {
            path,
            output_path,
            target,
        } => {
            let full = resolve_path(config, path);
            let out_full = resolve_path(config, output_path);
            let src = fs::read_to_string(&full).map_err(|e| {
                FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    format!("failed to read '{}': {e}", full.display()),
                )
            })?;
            let module = parse_module(&src)
                .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
            let target_spec = match target {
                Some(t) => TargetSpec::from_triple(t).ok_or_else(|| {
                    FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!("unknown target '{t}'"),
                    )
                })?,
                None => TargetSpec {
                    arch: module.arch,
                    format: ObjectFormat::Elf,
                    calling_conv: module.calling_conv,
                },
            };
            let obj = assemble_source_to_object(&src, target_spec)
                .map_err(|e| FrontendError::new(FrontendErrorKind::CommandFailed, e.to_string()))?;
            fs::write(&out_full, &obj).map_err(|e| {
                FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    format!("failed to write '{}': {e}", out_full.display()),
                )
            })?;
            let mut res = FrontendCommandResult::new(
                "asm assemble",
                format!(
                    "assembled {} -> {} ({} bytes)",
                    path,
                    output_path,
                    obj.len()
                ),
            );
            if json {
                let target_label = target
                    .clone()
                    .unwrap_or_else(|| format!("{}", target_spec.arch));
                let payload = fol_json::json!({
                    "input": path,
                    "output": output_path,
                    "target": target_label,
                    "bytes": obj.len(),
                });
                res.payload =
                    Some(fol_json::to_string_pretty(&payload).map_err(|e| {
                        FrontendError::new(FrontendErrorKind::Internal, e.to_string())
                    })?);
            }
            Ok(res)
        }
        AsmToolSubcommand::Verify {
            path,
            routine,
            samples,
            seed,
        } => crate::asm_verify::run_asm_verify(
            path.as_deref(),
            routine.as_deref(),
            *samples,
            *seed,
            json,
            config,
        ),
    }
}

fn render_analysis_human(report: &asma::analyze::AnalysisReport) -> String {
    let mut out = String::new();
    for f in &report.functions {
        out.push_str(&format!(
            "fn {} [{} / {}]: {} insts, {} blocks, calls={}, stack_delta={}, abi_ok={}\n",
            f.name,
            f.arch,
            f.calling_conv,
            f.instruction_count,
            f.basic_block_count,
            f.has_calls,
            f.net_stack_delta,
            f.abi_compliant
        ));
        if !f.registers_read.is_empty() {
            out.push_str(&format!("  reads:   {}\n", f.registers_read.join(", ")));
        }
        if !f.registers_written.is_empty() {
            out.push_str(&format!("  writes:  {}\n", f.registers_written.join(", ")));
        }
        if !f.callee_saved_clobbered.is_empty() {
            out.push_str(&format!(
                "  clobber: {}\n",
                f.callee_saved_clobbered.join(", ")
            ));
        }
    }
    for d in &report.diagnostics {
        out.push_str(&format!("  {d}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::run_asm_tool;
    use crate::cli::args::FrontendOutputArgs;
    use crate::cli::{AsmToolCommand, AsmToolSubcommand};
    use crate::{FrontendConfig, OutputMode};

    #[test]
    fn asm_tool_emits_json_for_assemble_and_check_errors() {
        let fixture = fol_testkit::TempFixture::new("fol_asm_tool_json");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let valid_asm = fixture.path().join("ok.asm");
        let out_obj = fixture.path().join("ok.o");
        std::fs::write(
            &valid_asm,
            ".arch x86_64\n.abi sysv\n\nfn ok() -> i64 {\n  mov rax, 0\n  ret\n}\n",
        )
        .unwrap();

        let config = FrontendConfig {
            working_directory: fixture.path().to_path_buf(),
            ..FrontendConfig::default()
        };
        let assemble_res = run_asm_tool(
            &AsmToolCommand {
                output: FrontendOutputArgs {
                    output: Some(OutputMode::Json),
                },
                command: AsmToolSubcommand::Assemble {
                    path: valid_asm.display().to_string(),
                    output_path: out_obj.display().to_string(),
                    target: None,
                },
            },
            &config,
        )
        .expect("asm assemble --json should succeed");
        let payload = assemble_res
            .payload
            .expect("asm assemble --json must attach JSON payload");
        let parsed: fol_json::Value =
            fol_json::from_str(&payload).expect("assemble payload should be valid JSON");
        assert!(parsed["bytes"].as_u64().unwrap_or(0) > 0);

        let bad_asm = fixture.path().join("bad.asm");
        std::fs::write(&bad_asm, "not valid asm").unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit = crate::run_from_args_with_io(
            [
                "fol",
                "tool",
                "asm",
                "check",
                bad_asm.to_str().unwrap(),
                "--json",
            ],
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(exit, 1);
        let err_json = String::from_utf8(stderr).unwrap();
        let parsed_err: fol_json::Value =
            fol_json::from_str(err_json.trim()).expect("asm check --json error must be valid JSON");
        let diagnostics = parsed_err["diagnostics"]
            .as_array()
            .expect("asm check --json error must emit a diagnostics array");
        assert!(!diagnostics.is_empty());
    }
}
