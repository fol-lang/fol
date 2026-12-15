use crate::{
    FrontendArtifactKind, FrontendArtifactSummary, FrontendCommandResult, FrontendConfig,
    FrontendError, FrontendErrorKind, FrontendResult, OutputMode,
};
use fol_backend::{
    emit_backend_artifact, summarize_emitted_artifact, BackendConfig, BackendMode, BackendSession,
};
use fol_diagnostics::{DiagnosticLocation, DiagnosticReport, OutputFormat};
use fol_lower::{render_lowered_workspace, LoweredWorkspace, Lowerer};
use fol_package::{PackageConfig, PackageSession};
use fol_parser::ast::AstParser;
use fol_resolver::ResolverConfig;
use fol_stream::FileStream;
use fol_typecheck::Typechecker;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectCompileConfig {
    pub input: String,
    pub std_root: Option<String>,
    pub package_store_root: Option<String>,
    pub mode: DirectCompileMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectCompileMode {
    Auto {
        dump_lowered: bool,
        emit_rust: bool,
        keep_build_dir: bool,
    },
    Check,
    Build {
        keep_build_dir: bool,
    },
    Run {
        keep_build_dir: bool,
        args: Vec<String>,
    },
    EmitRust {
        keep_build_dir: bool,
    },
    EmitLowered,
}

fn backend_profile_for_direct_compile(
    frontend_config: &FrontendConfig,
) -> fol_backend::BackendBuildProfile {
    match frontend_config
        .profile_override
        .unwrap_or(crate::FrontendProfile::Release)
    {
        crate::FrontendProfile::Debug => fol_backend::BackendBuildProfile::Debug,
        crate::FrontendProfile::Release => fol_backend::BackendBuildProfile::Release,
    }
}

fn ensure_direct_target_runs_on_host(
    machine_target: &fol_backend::ResolvedTarget,
) -> FrontendResult<()> {
    if machine_target
        .runs_on_host()
        .map_err(|error| FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string()))?
    {
        return Ok(());
    }

    let selected = machine_target.rust_target_directory_name();
    let host = FrontendConfig::host_rust_target_triple().unwrap_or("unknown-host");
    Err(FrontendError::new(
        FrontendErrorKind::InvalidInput,
        format!("run command cannot execute target '{selected}' on host '{host}'"),
    ))
}

fn resolved_backend_target(
    frontend_config: &FrontendConfig,
) -> FrontendResult<fol_backend::ResolvedTarget> {
    frontend_config
        .backend_machine_target()
        .map_err(|error| FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string()))
}

pub fn run_direct_compile(
    config: &DirectCompileConfig,
    frontend_config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    let machine_target = resolved_backend_target(frontend_config)?;
    if matches!(config.mode, DirectCompileMode::Run { .. }) {
        ensure_direct_target_runs_on_host(&machine_target)?;
    }
    let fol_model =
        crate::compile::runtime_model_for_direct_input(Path::new(&config.input), frontend_config)?;
    let stem = Path::new(&config.input)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&config.input)
        .to_string();
    let total_steps = match config.mode {
        DirectCompileMode::Check | DirectCompileMode::EmitLowered => 5,
        DirectCompileMode::EmitRust { .. } => 6,
        _ => 8,
    };
    let progress = crate::progress::BuildProgress::start(
        frontend_config.output.mode,
        total_steps,
        stem.clone(),
    );
    let mut diagnostics = DiagnosticReport::new();
    let mut axiom_lines = Vec::new();
    let lowered = crate::progress::with_active_progress(progress.handle(), || {
        compile_file_with_axioms(
            &config.input,
            &crate::roots::direct_resolver_config(frontend_config, Path::new(&config.input)),
            fol_model,
            machine_target.pointer_width(),
            &mut diagnostics,
            &mut axiom_lines,
        )
    });
    let lowered = match lowered {
        Ok(lowered) => lowered,
        Err(()) => {
            let _ = progress.finish();
            return Err(FrontendError::from_errors(diagnostics.diagnostics));
        }
    };

    if diagnostics.has_errors() {
        let _ = progress.finish();
        return Err(FrontendError::from_errors(diagnostics.diagnostics));
    }

    match &config.mode {
        DirectCompileMode::Auto {
            dump_lowered,
            emit_rust,
            keep_build_dir,
        } => {
            let mut result =
                FrontendCommandResult::new("compile", format!("compiled {}", config.input));
            if *dump_lowered {
                let lowered_root = frontend_config
                    .working_directory
                    .join("target")
                    .join("lowered");
                std::fs::create_dir_all(&lowered_root).map_err(|error| {
                    FrontendError::new(
                        FrontendErrorKind::CommandFailed,
                        format!(
                            "failed to create lowered output root '{}': {error}",
                            lowered_root.display()
                        ),
                    )
                })?;
                let stem = Path::new(&config.input)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("input");
                let snapshot_path = lowered_root.join(format!("{stem}.lowered.txt"));
                std::fs::write(&snapshot_path, render_lowered_workspace(&lowered)).map_err(
                    |error| {
                        FrontendError::new(
                            FrontendErrorKind::CommandFailed,
                            format!(
                                "failed to write lowered snapshot '{}': {error}",
                                snapshot_path.display()
                            ),
                        )
                    },
                )?;
                result.artifacts.push(FrontendArtifactSummary::new(
                    FrontendArtifactKind::LoweredSnapshot,
                    "lowered-snapshot",
                    Some(snapshot_path),
                ));
                result.summary = format!("emitted lowered snapshot for {}", config.input);
                return Ok(result);
            }

            if lowered.entry_candidates().is_empty() {
                result.summary = format!("compiled {} without runnable entrypoint", config.input);
                return Ok(result);
            }

            let backend_session = BackendSession::new(lowered);
            let output_root = frontend_config.working_directory.join("target");
            let artifact = crate::progress::with_active_progress(progress.handle(), || {
                crate::progress::with_backend_progress(&stem, || {
                    emit_backend_artifact(
                        &backend_session,
                        &BackendConfig {
                            machine_target: machine_target.clone(),
                            build_profile: backend_profile_for_direct_compile(frontend_config),
                            mode: if *emit_rust {
                                BackendMode::EmitSource
                            } else {
                                BackendMode::BuildArtifact
                            },
                            fol_model,
                            keep_build_dir: *keep_build_dir,
                            ..BackendConfig::default()
                        },
                        &output_root,
                    )
                })
            })
            .map_err(|error| {
                FrontendError::new(FrontendErrorKind::CommandFailed, error.to_string())
            })?;
            let timing = progress.finish();

            result.summary = summarize_emitted_artifact(&artifact);
            result = result.with_timing(timing);
            match artifact {
                fol_backend::BackendArtifact::FirmwareImage { .. }
                | fol_backend::BackendArtifact::BrowserModule { .. } => {
                    return Err(FrontendError::new(
                        FrontendErrorKind::Internal,
                        "direct compilation cannot select a board or browser product",
                    ));
                }
                fol_backend::BackendArtifact::RustSourceCrate { root, .. } => {
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::EmittedRust,
                        "emitted-rust",
                        Some(PathBuf::from(root)),
                    ));
                }
                fol_backend::BackendArtifact::CompiledBinary {
                    crate_root,
                    binary_path,
                } => {
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::EmittedRust,
                        "backend-crate",
                        Some(PathBuf::from(crate_root)),
                    ));
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::Binary,
                        "binary",
                        Some(PathBuf::from(binary_path)),
                    ));
                }
            }
            Ok(result)
        }
        DirectCompileMode::Check => {
            let timing = progress.finish();
            let mut result =
                FrontendCommandResult::new("check", format!("checked {}", config.input))
                    .with_timing(timing);
            if lowered.entry_candidates().is_empty() {
                result.summary = format!("checked {} without runnable entrypoint", config.input);
            }
            for line in &axiom_lines {
                result.summary.push_str(&format!("\naxiom: {line}"));
            }
            Ok(result)
        }
        DirectCompileMode::EmitLowered => {
            let lowered_root = frontend_config
                .working_directory
                .join("target")
                .join("lowered");
            std::fs::create_dir_all(&lowered_root).map_err(|error| {
                FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    format!(
                        "failed to create lowered output root '{}': {error}",
                        lowered_root.display()
                    ),
                )
            })?;
            let stem = Path::new(&config.input)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("input");
            let snapshot_path = lowered_root.join(format!("{stem}.lowered.txt"));
            std::fs::write(&snapshot_path, render_lowered_workspace(&lowered)).map_err(
                |error| {
                    FrontendError::new(
                        FrontendErrorKind::CommandFailed,
                        format!(
                            "failed to write lowered snapshot '{}': {error}",
                            snapshot_path.display()
                        ),
                    )
                },
            )?;
            let mut result = FrontendCommandResult::new(
                "emit lowered",
                format!("emitted lowered snapshot for {}", config.input),
            );
            result.artifacts.push(FrontendArtifactSummary::new(
                FrontendArtifactKind::LoweredSnapshot,
                "lowered-snapshot",
                Some(snapshot_path),
            ));
            Ok(result)
        }
        DirectCompileMode::Build { keep_build_dir }
        | DirectCompileMode::Run { keep_build_dir, .. }
        | DirectCompileMode::EmitRust { keep_build_dir } => {
            if lowered.entry_candidates().is_empty() {
                return Err(FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!("{} does not contain a runnable entrypoint", config.input),
                ));
            }

            let backend_session = BackendSession::new(lowered);
            let output_root = frontend_config.working_directory.join("target");
            let backend_mode = match config.mode {
                DirectCompileMode::EmitRust { .. } => BackendMode::EmitSource,
                _ => BackendMode::BuildArtifact,
            };
            let artifact = crate::progress::with_active_progress(progress.handle(), || {
                crate::progress::with_backend_progress(&stem, || {
                    emit_backend_artifact(
                        &backend_session,
                        &BackendConfig {
                            machine_target: machine_target.clone(),
                            build_profile: backend_profile_for_direct_compile(frontend_config),
                            mode: backend_mode,
                            fol_model,
                            keep_build_dir: *keep_build_dir,
                            ..BackendConfig::default()
                        },
                        &output_root,
                    )
                })
            })
            .map_err(|error| {
                FrontendError::new(FrontendErrorKind::CommandFailed, error.to_string())
            })?;
            let timing = progress.finish();

            match (&config.mode, artifact) {
                (
                    DirectCompileMode::EmitRust { .. },
                    fol_backend::BackendArtifact::RustSourceCrate { root, .. },
                ) => {
                    let mut result = FrontendCommandResult::new(
                        "emit rust",
                        format!("emitted Rust backend for {}", config.input),
                    )
                    .with_timing(timing);
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::EmittedRust,
                        "emitted-rust",
                        Some(PathBuf::from(root)),
                    ));
                    Ok(result)
                }
                (
                    DirectCompileMode::Build { .. },
                    fol_backend::BackendArtifact::CompiledBinary {
                        crate_root,
                        binary_path,
                    },
                ) => {
                    let mut result = FrontendCommandResult::new(
                        "build",
                        summarize_emitted_artifact(&fol_backend::BackendArtifact::CompiledBinary {
                            crate_root: crate_root.clone(),
                            binary_path: binary_path.clone(),
                        }),
                    )
                    .with_timing(timing);
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::EmittedRust,
                        "backend-crate",
                        Some(PathBuf::from(crate_root)),
                    ));
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::Binary,
                        "binary",
                        Some(PathBuf::from(binary_path)),
                    ));
                    Ok(result)
                }
                (
                    DirectCompileMode::Run { args, .. },
                    fol_backend::BackendArtifact::CompiledBinary {
                        crate_root,
                        binary_path,
                    },
                ) => {
                    crate::process::run_child(
                        Path::new(&binary_path),
                        args,
                        frontend_config.output.mode == OutputMode::Json,
                    )?;
                    let mut result =
                        FrontendCommandResult::new("run", format!("ran {}", binary_path))
                            .with_timing(timing);
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::EmittedRust,
                        "backend-crate",
                        Some(PathBuf::from(crate_root)),
                    ));
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::Binary,
                        "binary",
                        Some(PathBuf::from(binary_path)),
                    ));
                    Ok(result)
                }
                _ => Err(FrontendError::new(
                    FrontendErrorKind::Internal,
                    "direct compile mode received an unexpected backend artifact",
                )),
            }
        }
    }
}

/// Emit a rendered report, machine-readable output included, on stdout.
///
/// Stdout is where this command's product goes: `--output json` consumers parse
/// it, and 50-odd tests pin that. The grouped `code check|build|run` forms send
/// theirs to stderr instead, which is a real inconsistency -- but the fix
/// belongs on that side, not here.
fn emit_report(stdout: &mut impl std::io::Write, rendered: &str, _has_errors: bool) {
    if rendered.trim().is_empty() {
        return;
    }
    let _ = writeln!(stdout, "{rendered}");
}

pub fn run_direct_compile_with_io(
    config: &DirectCompileConfig,
    frontend_config: &FrontendConfig,
    stdout: &mut impl std::io::Write,
) -> i32 {
    let resolver_config =
        crate::roots::direct_resolver_config(frontend_config, Path::new(&config.input));
    let mut diagnostics = DiagnosticReport::new();
    let machine_target = match resolved_backend_target(frontend_config).and_then(|target| {
        if matches!(config.mode, DirectCompileMode::Run { .. }) {
            ensure_direct_target_runs_on_host(&target)?;
        }
        Ok(target)
    }) {
        Ok(target) => target,
        Err(error) => {
            diagnostics.add_coded_error("F1001", error.to_string(), None);
            let rendered = match frontend_config.output.mode {
                OutputMode::Human => crate::pretty::render_report_pretty(&diagnostics),
                OutputMode::Plain => diagnostics.output(OutputFormat::Human),
                OutputMode::Json => diagnostics.output(OutputFormat::Json),
            };
            emit_report(stdout, &rendered, diagnostics.has_errors());
            return 1;
        }
    };

    use crate::ansi::Colored;
    let stem = Path::new(&config.input)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&config.input)
        .to_string();
    let total_steps = match config.mode {
        DirectCompileMode::Check | DirectCompileMode::EmitLowered => 5,
        DirectCompileMode::EmitRust { .. }
        | DirectCompileMode::Auto {
            emit_rust: true, ..
        } => 6,
        _ => 8,
    };
    let progress = crate::progress::BuildProgress::start(
        frontend_config.output.mode,
        total_steps,
        stem.clone(),
    );

    if frontend_config.output.mode == OutputMode::Human {
        let _ = writeln!(
            stdout,
            "{} {} {} {}",
            " FOL ".black().on_cyan().bold(),
            "compiling".dim(),
            config.input.as_str().cyan().bold(),
            format!("[{}]", machine_target.as_str()).bright_black(),
        );
    } else if frontend_config.output.mode == OutputMode::Plain {
        let _ = writeln!(stdout, "Compiling: {}", config.input);
    }

    let fol_model = match crate::compile::runtime_model_for_direct_input(
        Path::new(&config.input),
        frontend_config,
    ) {
        Ok(model) => model,
        Err(error) => {
            let _ = progress.finish();
            diagnostics.add_from(&error);
            let rendered = match frontend_config.output.mode {
                OutputMode::Human => crate::pretty::render_report_pretty(&diagnostics),
                OutputMode::Plain => diagnostics.output(OutputFormat::Human),
                OutputMode::Json => diagnostics.output(OutputFormat::Json),
            };
            if !rendered.trim().is_empty() {
                let _ = writeln!(stdout, "{rendered}");
            }
            return 1;
        }
    };
    let compiled = crate::progress::with_active_progress(progress.handle(), || {
        compile_file(
            &config.input,
            &resolver_config,
            fol_model,
            machine_target.pointer_width(),
            &mut diagnostics,
        )
    });
    if let Ok(lowered) = compiled {
        if matches!(
            config.mode,
            DirectCompileMode::EmitLowered
                | DirectCompileMode::Auto {
                    dump_lowered: true,
                    ..
                }
        ) && frontend_config.output.mode != OutputMode::Json
            && !diagnostics.has_errors()
        {
            let _ = writeln!(stdout, "{}", render_lowered_workspace(&lowered));
        }
        if !diagnostics.has_errors() {
            if lowered.entry_candidates().is_empty()
                && !matches!(
                    config.mode,
                    DirectCompileMode::Check | DirectCompileMode::EmitLowered
                )
            {
                if matches!(config.mode, DirectCompileMode::Auto { .. }) {
                    let timing = progress.finish();
                    if frontend_config.output.mode == OutputMode::Human {
                        let _ = writeln!(
                            stdout,
                            "{} {} {}",
                            " OK ".black().on_green().bold(),
                            "Compilation successful".green().bold(),
                            crate::progress::format_duration(timing.total_elapsed).bright_black(),
                        );
                    } else if frontend_config.output.mode == OutputMode::Plain {
                        let _ = writeln!(stdout, "Compilation successful");
                    }
                } else {
                    let _ = progress.finish();
                    diagnostics.add_coded_error(
                        "F1001",
                        format!("{} does not contain a runnable entrypoint", config.input),
                        None,
                    );
                }
            } else if matches!(
                config.mode,
                DirectCompileMode::Auto {
                    dump_lowered: true,
                    ..
                }
            ) {
                let timing = progress.finish();
                if frontend_config.output.mode == OutputMode::Human {
                    let _ = writeln!(
                        stdout,
                        "{} {} {}",
                        " OK ".black().on_green().bold(),
                        "Emitted lowered snapshot".green().bold(),
                        crate::progress::format_duration(timing.total_elapsed).bright_black(),
                    );
                } else if frontend_config.output.mode == OutputMode::Plain {
                    let _ = writeln!(stdout, "Emitted lowered snapshot");
                }
            } else if !matches!(
                config.mode,
                DirectCompileMode::Check | DirectCompileMode::EmitLowered
            ) {
                let backend_session = BackendSession::new(lowered);
                let output_root = frontend_config.working_directory.join("target");
                let emitted = crate::progress::with_active_progress(progress.handle(), || {
                    crate::progress::with_backend_progress(&stem, || {
                        emit_backend_artifact(
                            &backend_session,
                            &BackendConfig {
                                machine_target: machine_target.clone(),
                                build_profile: backend_profile_for_direct_compile(frontend_config),
                                mode: match config.mode {
                                    DirectCompileMode::Auto {
                                        emit_rust: true, ..
                                    }
                                    | DirectCompileMode::EmitRust { .. } => BackendMode::EmitSource,
                                    _ => BackendMode::BuildArtifact,
                                },
                                fol_model,
                                keep_build_dir: match &config.mode {
                                    DirectCompileMode::Auto { keep_build_dir, .. }
                                    | DirectCompileMode::Build { keep_build_dir }
                                    | DirectCompileMode::Run { keep_build_dir, .. }
                                    | DirectCompileMode::EmitRust { keep_build_dir } => {
                                        *keep_build_dir
                                    }
                                    _ => false,
                                },
                                ..BackendConfig::default()
                            },
                            &output_root,
                        )
                    })
                });
                let timing = progress.finish();
                match emitted {
                    Ok(artifact) => {
                        if frontend_config.output.mode == OutputMode::Human {
                            let summary = summarize_emitted_artifact(&artifact);
                            if !timing.stages.is_empty() {
                                let _ = writeln!(
                                    stdout,
                                    "  {} {} {}",
                                    "├─".bright_black(),
                                    "stages".bright_black(),
                                    crate::progress::render_stage_timeline(&timing.stages),
                                );
                            }
                            let _ =
                                writeln!(stdout, "  {} {}", "├─".bright_black(), summary.cyan(),);
                            let _ = writeln!(
                                stdout,
                                "  {} {} {} {}",
                                "└─".bright_black(),
                                " OK ".black().on_green().bold(),
                                "Compilation successful".green().bold(),
                                crate::progress::format_duration(timing.total_elapsed)
                                    .bright_black(),
                            );
                        } else if frontend_config.output.mode == OutputMode::Plain {
                            let _ = writeln!(stdout, "{}", summarize_emitted_artifact(&artifact));
                            let _ = writeln!(stdout, "Compilation successful");
                        }
                    }
                    Err(error) => {
                        diagnostics.add_coded_error("F1004", error.to_string(), None);
                    }
                }
            } else {
                let _ = progress.finish();
            }
        } else {
            let _ = progress.finish();
        }
    } else {
        let _ = progress.finish();
    }

    let rendered = match frontend_config.output.mode {
        OutputMode::Human => crate::pretty::render_report_pretty(&diagnostics),
        OutputMode::Plain => diagnostics.output(OutputFormat::Human),
        OutputMode::Json => diagnostics.output(OutputFormat::Json),
    };
    emit_report(stdout, &rendered, diagnostics.has_errors());

    if diagnostics.has_errors() {
        1
    } else {
        0
    }
}

#[allow(dead_code)]
fn compile_file(
    file_path: &str,
    resolver_config: &ResolverConfig,
    fol_model: fol_backend::BackendFolModel,
    pointer_width: u16,
    diagnostics: &mut DiagnosticReport,
) -> Result<LoweredWorkspace, ()> {
    let mut ignored_axioms = Vec::new();
    compile_file_with_axioms(
        file_path,
        resolver_config,
        fol_model,
        pointer_width,
        diagnostics,
        &mut ignored_axioms,
    )
}

fn compile_file_with_axioms(
    file_path: &str,
    resolver_config: &ResolverConfig,
    fol_model: fol_backend::BackendFolModel,
    pointer_width: u16,
    diagnostics: &mut DiagnosticReport,
    axiom_lines: &mut Vec<String>,
) -> Result<LoweredWorkspace, ()> {
    let path = Path::new(file_path);
    if !path.exists() {
        diagnostics.add_coded_error(
            FrontendErrorKind::CommandFailed.diagnostic_code(),
            format!("File not found: {}", file_path),
            None,
        );
        return Err(());
    }

    let mut file_stream = if path.is_dir() {
        FileStream::from_folder(file_path).map_err(|e| {
            diagnostics.add_coded_error(
                "F1001",
                e.to_string(),
                Some(DiagnosticLocation {
                    file: Some(file_path.to_string()),
                    line: 1,
                    column: 1,
                    length: None,
                }),
            );
        })?
    } else {
        FileStream::from_file(file_path).map_err(|e| {
            diagnostics.add_coded_error(
                "F1001",
                e.to_string(),
                Some(DiagnosticLocation {
                    file: Some(file_path.to_string()),
                    line: 1,
                    column: 1,
                    length: None,
                }),
            );
        })?
    };

    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(file_path);
    crate::progress::report_stage(crate::progress::StageKind::Parse, stem, None, true);
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut file_stream);
    let mut ast_parser = AstParser::new();
    match ast_parser.parse_package(&mut lexer) {
        Ok(package) => {
            let package_session = PackageSession::with_config(PackageConfig {
                std_root: resolver_config.std_root.clone(),
                package_store_root: resolver_config.package_store_root.clone(),
                package_cache_root: None,
                package_git_cache_root: None,
            });
            let prepared = match package_session.prepare_entry_package(package) {
                Ok(prepared) => prepared,
                Err(error) => {
                    diagnostics.add_from(&error);
                    return Err(());
                }
            };
            crate::progress::report_stage(crate::progress::StageKind::Resolve, stem, None, true);
            match fol_resolver::resolve_prepared_workspace_with_config(
                prepared,
                resolver_config.clone(),
            ) {
                Ok(resolved) => {
                    let proofs = fol_proof::front::collect(&resolved);
                    crate::progress::report_stage(
                        crate::progress::StageKind::Check,
                        stem,
                        None,
                        true,
                    );
                    match Typechecker::with_config(fol_typecheck::TypecheckConfig {
                        capability_model: crate::compile::typecheck_capability_model(fol_model),
                    })
                    .with_pointer_width(pointer_width)
                    .check_resolved_workspace(resolved)
                    {
                        Ok(typed) => {
                            crate::progress::report_stage(
                                crate::progress::StageKind::Lower,
                                stem,
                                None,
                                true,
                            );
                            match Lowerer::new().lower_typed_workspace(typed) {
                                Ok(lowered) => {
                                    crate::progress::report_stage(
                                        crate::progress::StageKind::Prove,
                                        stem,
                                        None,
                                        true,
                                    );
                                    let outcome = fol_proof::front::check(
                                        &proofs,
                                        Some(&lowered),
                                        &fol_proof::front::ProofOptions::default(),
                                    );
                                    if outcome.is_ok() {
                                        axiom_lines.extend(outcome.axiom_lines());
                                        Ok(lowered)
                                    } else {
                                        for d in &outcome.diagnostics {
                                            diagnostics.add_from(d);
                                        }
                                        Err(())
                                    }
                                }
                                Err(errors) => {
                                    for error in errors {
                                        diagnostics.add_from(&error);
                                    }
                                    Err(())
                                }
                            }
                        }
                        Err(errors) => {
                            for error in errors {
                                diagnostics.add_from(&error);
                            }
                            Err(())
                        }
                    }
                }
                Err(errors) => {
                    for error in errors {
                        diagnostics.add_from(&error);
                    }
                    Err(())
                }
            }
        }
        Err(parser_diagnostics) => {
            for diagnostic in parser_diagnostics {
                diagnostics.add_diagnostic(diagnostic);
            }
            Err(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        run_direct_compile, run_direct_compile_with_io, DirectCompileConfig, DirectCompileMode,
    };
    use crate::{FrontendArtifactKind, FrontendConfig};
    use std::fs;

    fn non_host_machine_target() -> String {
        if FrontendConfig::host_rust_target_triple() == Some("aarch64-apple-darwin") {
            "x86_64-unknown-linux-gnu".to_string()
        } else {
            "aarch64-apple-darwin".to_string()
        }
    }

    #[test]
    fn run_direct_compile_rejects_non_host_machine_targets() {
        let root = fol_testkit::TempFixture::new("fol_direct_cross_run");
        fs::create_dir_all(&root).unwrap();
        let input = root.join("main.fol");
        fs::write(&input, "fun[] main(): int = {\n    return 0\n};\n").unwrap();

        let config = DirectCompileConfig {
            input: input.display().to_string(),
            std_root: None,
            package_store_root: None,
            mode: DirectCompileMode::Run {
                keep_build_dir: false,
                args: Vec::new(),
            },
        };
        let frontend_config = FrontendConfig {
            build_target_override: Some(non_host_machine_target()),
            ..FrontendConfig::default()
        };

        let error = run_direct_compile(&config, &frontend_config).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("run command cannot execute target"),
            "{}",
            error
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn direct_compile_rejects_unknown_targets_before_creating_build_outputs() {
        let root = fol_testkit::TempFixture::new("fol_direct_unknown_target");
        fs::create_dir_all(&root).unwrap();
        let input = root.join("main.fol");
        fs::write(&input, "fun[] main(): int = {\n    return 0\n};\n").unwrap();
        let config = DirectCompileConfig {
            input: input.display().to_string(),
            std_root: None,
            package_store_root: None,
            mode: DirectCompileMode::Build {
                keep_build_dir: false,
            },
        };
        let frontend_config = FrontendConfig {
            working_directory: root.to_path_buf(),
            build_target_override: Some("mystery-vendor-os".to_string()),
            ..FrontendConfig::default()
        };
        let mut output = Vec::new();

        let exit = run_direct_compile_with_io(&config, &frontend_config, &mut output);
        let output = String::from_utf8(output).unwrap();

        assert_eq!(exit, 1);
        assert!(
            output.contains("unsupported explicit machine target 'mystery-vendor-os'"),
            "{output}"
        );
        assert!(!output.contains("FOL Compiler"), "{output}");
        assert!(!root.join("target").exists());

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn direct_check_uses_exact_artifact_model_in_mixed_package() {
        let root = fol_testkit::TempFixture::new("fol_direct_mixed_artifact_model");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var graph = .graph();\n",
                "    graph.add_static_lib({ name = \"corelib\", root = \"src/core.fol\", fol_model = \"core\" });\n",
                "    graph.add_static_lib({ name = \"heaplib\", root = \"src/heap.fol\", fol_model = \"memo\" });\n",
                "};\n",
            ),
        )
        .unwrap();
        let core = root.join("src/core.fol");
        let heap = root.join("src/heap.fol");
        fs::write(&core, "fun[] illegal_core(): str = { return \"heap\"; };\n").unwrap();
        fs::write(&heap, "fun[] legal_heap(): str = { return \"heap\"; };\n").unwrap();

        let frontend_config = FrontendConfig::default();
        let core_error = run_direct_compile(
            &DirectCompileConfig {
                input: core.display().to_string(),
                std_root: None,
                package_store_root: None,
                mode: DirectCompileMode::Check,
            },
            &frontend_config,
        )
        .expect_err("the exact core artifact root must retain core legality");
        assert!(core_error
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.message.contains("str requires heap support")));

        run_direct_compile(
            &DirectCompileConfig {
                input: heap.display().to_string(),
                std_root: None,
                package_store_root: None,
                mode: DirectCompileMode::Check,
            },
            &frontend_config,
        )
        .expect("the exact memo artifact root should retain memo legality");

        let folder_error = run_direct_compile(
            &DirectCompileConfig {
                input: root.display().to_string(),
                std_root: None,
                package_store_root: None,
                mode: DirectCompileMode::Check,
            },
            &frontend_config,
        )
        .expect_err("a mixed package folder has no single direct capability model");
        assert!(folder_error.message().contains("ambiguous"));
        assert!(folder_error.message().contains("core, memo"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn direct_check_infers_the_model_from_an_artifact_source_scope() {
        let root = fol_testkit::TempFixture::new("fol_direct_artifact_scope_model");
        fs::create_dir_all(root.join("core")).unwrap();
        fs::create_dir_all(root.join("memo")).unwrap();
        fs::write(
            root.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var graph = .graph();\n",
                "    graph.add_static_lib({ name = \"corelib\", root = \"core/main.fol\", fol_model = \"core\" });\n",
                "    graph.add_static_lib({ name = \"heaplib\", root = \"memo/main.fol\", fol_model = \"memo\" });\n",
                "};\n",
            ),
        )
        .unwrap();
        fs::write(
            root.join("core/main.fol"),
            "fun[] core_root(): int = { return 0; };\n",
        )
        .unwrap();
        fs::write(
            root.join("memo/main.fol"),
            "fun[] memo_root(): int = { return 0; };\n",
        )
        .unwrap();
        let core_helper = root.join("core/helper.fol");
        let memo_helper = root.join("memo/helper.fol");
        fs::write(
            &core_helper,
            "fun[] illegal_core_helper(): str = { return \"heap\"; };\n",
        )
        .unwrap();
        fs::write(
            &memo_helper,
            "fun[] legal_memo_helper(): str = { return \"heap\"; };\n",
        )
        .unwrap();

        let core_error = run_direct_compile(
            &DirectCompileConfig {
                input: core_helper.display().to_string(),
                std_root: None,
                package_store_root: None,
                mode: DirectCompileMode::Check,
            },
            &FrontendConfig::default(),
        )
        .expect_err("a helper inside the core artifact scope must retain core legality");
        assert!(core_error
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.message.contains("str requires heap support")));

        run_direct_compile(
            &DirectCompileConfig {
                input: memo_helper.display().to_string(),
                std_root: None,
                package_store_root: None,
                mode: DirectCompileMode::Check,
            },
            &FrontendConfig::default(),
        )
        .expect("a helper inside the memo artifact scope must retain memo legality");

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn direct_run_allows_host_compatible_core_and_memo_inputs_without_std() {
        let root = fol_testkit::TempFixture::new("fol_direct_hosted_run_model");

        for model in ["core", "memo"] {
            let package = root.join(model);
            fs::create_dir_all(package.join("src")).unwrap();
            fs::write(
                package.join("build.fol"),
                format!(
                    "pro[] build(): non = {{\n    var graph = .graph();\n    graph.add_exe({{ name = \"app\", root = \"src/main.fol\", fol_model = \"{model}\" }});\n}};\n"
                ),
            )
            .unwrap();
            let input = package.join("src/main.fol");
            fs::write(&input, "fun[] main(): int = { return 0; };\n").unwrap();
            let config = DirectCompileConfig {
                input: input.display().to_string(),
                std_root: None,
                package_store_root: None,
                mode: DirectCompileMode::Run {
                    keep_build_dir: false,
                    args: Vec::new(),
                },
            };

            let result = run_direct_compile(&config, &FrontendConfig::default())
                .expect("direct host-compatible core/memo inputs should run without std");
            assert_eq!(result.command, "run");
            assert!(result
                .artifacts
                .iter()
                .any(|artifact| artifact.kind == FrontendArtifactKind::Binary));

            let mut output = Vec::new();
            let exit = run_direct_compile_with_io(&config, &FrontendConfig::default(), &mut output);
            let output = String::from_utf8(output).unwrap();
            assert_eq!(exit, 0, "{output}");
            assert!(output.contains("Compilation successful"), "{output}");
        }

        fs::remove_dir_all(root).ok();
    }
}
