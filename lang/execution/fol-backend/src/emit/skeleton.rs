use crate::{
    mangle_package_module_name, plan_generated_crate_layout, plan_namespace_layouts,
    plan_package_layouts, render_entry_trait_impl, render_global_declaration,
    render_record_trait_impl, render_rust_type_in_workspace, BackendArtifact, BackendConfig,
    BackendError, BackendErrorKind, BackendMainEntryResultObservation, BackendResult,
    BackendRuntimeTier, BackendSession, EmittedRustFile,
};
use fol_lower::{LoweredBuiltinType, LoweredType, LoweredTypeId};
use fol_types::{TargetBoard, TargetExecution};
use std::collections::BTreeMap;
use std::path::PathBuf;

use super::runtime::backend_runtime_source_root;

pub fn emit_cargo_toml(session: &BackendSession) -> EmittedRustFile {
    let layout = plan_generated_crate_layout(session);
    let package_name = session.workspace_identity().crate_dir_name.clone();
    let runtime_path = runtime_dependency_path();

    EmittedRustFile {
        path: layout.cargo_toml_path,
        module_name: "cargo".to_string(),
        contents: format!(
            "[package]\nname = \"{package_name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n\n[dependencies]\nfol-runtime = {{ path = \"{}\" }}\n",
            runtime_path.display()
        ),
    }
}

pub fn emit_main_rs_for_config(
    session: &BackendSession,
    config: &BackendConfig,
) -> BackendResult<EmittedRustFile> {
    if let Some(plan) = &config.auxiliary_rust_plan {
        plan.validate_for_build(&config.machine_target, config.build_profile)?;
    }
    let layout = plan_generated_crate_layout(session);
    let entry_candidate = session.select_buildable_entry_candidate()?;
    if config.machine_target.execution() == TargetExecution::BrowserWasm {
        let entry = resolve_entry_callable(
            session,
            entry_candidate,
            config.runtime_tier(),
            TargetExecution::BrowserWasm,
        )?;
        return Ok(EmittedRustFile {
            path: layout.main_rs_path,
            module_name: "main".to_string(),
            contents: format!(
                "#![no_std]\nmod packages;\nmod browser;\n\n#[no_mangle]\npub extern \"C\" fn fol_abi_version() -> u32 {{ 1 }}\n\n#[no_mangle]\npub extern \"C\" fn fol_dispatch(op: i64, a: i64, b: i64, c: i64) -> i64 {{ {}(op, a, b, c) }}\n",
                entry.rust_path,
            ),
        });
    }
    if config.board().is_some() {
        let entry = resolve_entry_callable(
            session,
            entry_candidate,
            config.runtime_tier(),
            TargetExecution::Freestanding,
        )?;
        return Ok(EmittedRustFile {
            path: layout.main_rs_path,
            module_name: "main".to_string(),
            contents: format!(
                "#![no_std]\n#![no_main]\nmod packages;\nmod board;\ncore::arch::global_asm!(include_str!(\"startup.S\"));\n\n#[no_mangle]\nextern \"C\" fn __fol_board_start() -> ! {{\n    board::init();\n    {}();\n    board::halt()\n}}\n",
                entry.rust_path,
            ),
        });
    }
    let entry_name = &session.entry_identity().display_name;
    let join_tasks = matches!(config.runtime_tier(), BackendRuntimeTier::Std)
        .then_some("\n    rt::join_all_tasks();")
        .unwrap_or("");
    let task_join_guard = matches!(config.runtime_tier(), BackendRuntimeTier::Std)
        .then_some("\n    let _fol_task_join_guard = rt::task_join_guard();")
        .unwrap_or("");
    let auxiliary_entry_call = config
        .auxiliary_rust_plan
        .as_ref()
        .and_then(|plan| plan.entry_call())
        .map(|entry_call| match entry_call.result_observation() {
            BackendMainEntryResultObservation::Discard => format!(
                "\n    let _ = core::hint::black_box({}());",
                entry_call.render_rust_path(),
            ),
            BackendMainEntryResultObservation::StdoutI32 => format!(
                "\n    let __fol_auxiliary_result: i32 = core::hint::black_box({}());\n    println!(\"{{}}\", __fol_auxiliary_result);",
                entry_call.render_rust_path(),
            ),
        })
        .unwrap_or_default();
    // `main`'s `int` return IS the process exit status, on both the plain and
    // the recoverable channel.
    let entry_wrapper = match resolve_entry_callable(
        session, entry_candidate, config.runtime_tier(), TargetExecution::Hosted,
    )? {
        EntryCallable {
            rust_path,
            call_args,
            recoverable: false,
            returns_int: false,
        } => format!("    let _ = {rust_path}({call_args});{join_tasks}"),
        EntryCallable {
            rust_path,
            call_args,
            recoverable: false,
            returns_int: true,
        } => format!(
            "    let __fol_exit_status: rt::FolInt = {rust_path}({call_args});{join_tasks}\n    std::process::exit(__fol_exit_status as i32);"
        ),
        EntryCallable {
            rust_path,
            call_args,
            recoverable: true,
            returns_int,
        } => {
            let adapter = if returns_int {
                "outcome_from_recoverable_exit_status"
            } else {
                "outcome_from_recoverable"
            };
            format!(
                "    let __fol_outcome = fol_runtime::process::{adapter}({rust_path}({call_args}));{join_tasks}\n    if let Some(__fol_message) = fol_runtime::process::printable_outcome_message(&__fol_outcome) {{\n        eprintln!(\"{{}}\", __fol_message);\n    }}\n    std::process::exit(__fol_outcome.exit_code());"
            )
        }
    };
    let runtime_tier = config.runtime_tier();

    Ok(EmittedRustFile {
        path: layout.main_rs_path,
        module_name: "main".to_string(),
        contents: format!(
            "{}\n\nmod packages;\n\nfn main() {{\n    let _runtime = rt::crate_name();\n    let _runtime_tier = rt_model::tier_name();\n    let _entry_package = \"{entry_name}\";\n    let _entry_name = \"{}\";\n    let _ = (&_runtime, &_runtime_tier, &_entry_package, &_entry_name);{task_join_guard}{auxiliary_entry_call}\n{entry_wrapper}\n}}\n",
            runtime_main_use_block(runtime_tier),
            entry_candidate.name
        ),
    })
}

pub fn emit_main_rs(session: &BackendSession) -> BackendResult<EmittedRustFile> {
    emit_main_rs_for_config(session, &BackendConfig::default())
}

/// The crate root for a library or object product.
///
/// A library has no `main`, and -- the point of this function -- no entry
/// routine is looked for. `emit_main_rs_for_config` calls
/// `select_buildable_entry_candidate`, which fails when nothing is a valid
/// entry; for a library that absence is correct, not an error.
///
/// The shell is deliberately bare. What makes a library useful from C is its
/// `extern "C"` exports, and those arrive with the ABI export surface in M5.
/// Until then this links and exports nothing, which is exactly what M3's STOP
/// asks a C program to link against.
pub fn emit_lib_rs_for_config(
    session: &BackendSession,
    config: &BackendConfig,
) -> BackendResult<EmittedRustFile> {
    if config.machine_target.supports_freestanding_c_archive() {
        return Ok(EmittedRustFile {
            path: "src/lib.rs".to_string(),
            module_name: "lib".to_string(),
            contents: super::c_archive::CRATE_ROOT.to_string(),
        });
    }
    if let Some(plan) = &config.auxiliary_rust_plan {
        plan.validate_for_build(&config.machine_target, config.build_profile)?;
    }
    let layout = plan_generated_crate_layout(session);
    let entry_name = &session.entry_identity().display_name;
    Ok(EmittedRustFile {
        path: layout
            .main_rs_path
            .replace("src/main.rs", "src/lib.rs"),
        module_name: "lib".to_string(),
        contents: format!(
            "{}\n\nmod packages;\n{}\n\n// A library product has no entry routine. The package modules above\n// carry the compiled FOL code; `abi_exports` carries the C surface, when\n// the artifact declares one.\npub fn __fol_library_identity() -> &'static str {{\n    \"{entry_name}\"\n}}\n",
            runtime_main_use_block(config.runtime_tier()),
            if config.abi_exports.is_some() {
                "pub mod abi_exports;"
            } else {
                ""
            },
        ),
    })
}

/// The crate root for whatever `config` is producing.
pub fn emit_crate_root_for_config(
    session: &BackendSession,
    config: &BackendConfig,
) -> BackendResult<EmittedRustFile> {
    if config.product_kind().has_entry_point() {
        emit_main_rs_for_config(session, config)
    } else {
        emit_lib_rs_for_config(session, config)
    }
}

pub fn emit_package_module_shells(session: &BackendSession) -> Vec<EmittedRustFile> {
    let package_plans = plan_package_layouts(session);
    let namespace_plans = plan_namespace_layouts(session);
    let mut direct_modules_by_path: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for namespace_plan in &namespace_plans {
        let package_module = mangle_package_module_name(&namespace_plan.package_identity);
        let relative_parts = namespace_plan
            .relative_file
            .split('/')
            .map(str::to_string)
            .collect::<Vec<_>>();
        if relative_parts.is_empty() {
            continue;
        }
        let root_child = module_name_from_relative_part(&relative_parts[0]);
        // `mod.rs` IS its parent directory's module — never declare it as a
        // child.
        if root_child != "mod" {
            direct_modules_by_path
                .entry(format!("src/packages/{package_module}/mod.rs"))
                .or_default()
                .push(root_child);
        }

        if relative_parts.len() <= 1 {
            continue;
        }

        for index in 0..(relative_parts.len() - 1) {
            let parent_dir = if index == 0 {
                format!("src/packages/{package_module}/{}", relative_parts[0])
            } else {
                format!(
                    "src/packages/{package_module}/{}",
                    relative_parts[..=index].join("/")
                )
            };
            let child = module_name_from_relative_part(&relative_parts[index + 1]);
            if child != "mod" {
                direct_modules_by_path
                    .entry(format!("{parent_dir}/mod.rs"))
                    .or_default()
                    .push(child);
            }
        }
    }

    let mut files = vec![EmittedRustFile {
        path: "src/packages/mod.rs".to_string(),
        module_name: "packages".to_string(),
        contents: package_plans
            .iter()
            .map(|plan| format!("pub mod {};", plan.module_name))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    }];

    for package_plan in package_plans {
        let mut namespace_modules = direct_modules_by_path
            .remove(&format!("{}/mod.rs", package_plan.relative_dir))
            .unwrap_or_default();
        namespace_modules.sort();
        namespace_modules.dedup();

        files.push(EmittedRustFile {
            path: format!("{}/mod.rs", package_plan.relative_dir),
            module_name: package_plan.module_name.clone(),
            contents: namespace_modules
                .iter()
                .map(|module_name| format!("pub mod {module_name};"))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        });
    }

    let mut nested_mod_paths = direct_modules_by_path.into_iter().collect::<Vec<_>>();
    nested_mod_paths.sort_by(|left, right| left.0.cmp(&right.0));
    for (path, mut module_names) in nested_mod_paths {
        module_names.sort();
        module_names.dedup();
        files.push(EmittedRustFile {
            module_name: "mod".to_string(),
            path,
            contents: module_names
                .iter()
                .map(|module_name| format!("pub mod {module_name};"))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        });
    }

    files.sort_by(|left, right| left.path.cmp(&right.path));

    files
}

pub fn emit_namespace_module_shells_for_config(
    session: &BackendSession,
    config: &BackendConfig,
) -> BackendResult<Vec<EmittedRustFile>> {
    let mut files = Vec::new();
    let runtime_tier = config.runtime_tier();
    let mut type_cache = crate::types::TypeRenderCache::new(session.workspace());
    for namespace_plan in plan_namespace_layouts(session) {
        let execution = config.machine_target.execution();
        let target_arch = config.machine_target.arch();
        let emitted_items = render_namespace_items(
            session,
            &namespace_plan,
            execution,
            target_arch,
            &mut type_cache,
        )?;
        let mut contents = if execution.is_portable() {
            "use fol_runtime::core as rt;\nuse fol_runtime::core as rt_model;\n".to_string()
        } else {
            format!(
                "{}\n\npub(crate) const NAMESPACE_NAME: &str = \"{}\";\npub(crate) const SOURCE_UNIT_IDS: &[usize] = &[{}];\n\npub(crate) fn namespace_runtime_marker() -> &'static str {{\n    let _ = rt::crate_name();\n    let _ = rt_model::tier_name();\n    NAMESPACE_NAME\n}}\n",
                runtime_use_block(runtime_tier),
                namespace_plan.full_namespace,
                namespace_plan
                    .source_unit_ids
                    .iter()
                    .map(|source_unit_id| source_unit_id.0.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        if !emitted_items.is_empty() {
            contents.push('\n');
            contents.push_str(&emitted_items);
        }
        files.push(EmittedRustFile {
            path: format!(
                "src/packages/{}/{}",
                mangle_package_module_name(&namespace_plan.package_identity),
                namespace_plan.relative_file
            ),
            module_name: namespace_plan.module_name.clone(),
            contents,
        });
    }
    Ok(files)
}

pub fn emit_namespace_module_shells(
    session: &BackendSession,
) -> BackendResult<Vec<EmittedRustFile>> {
    emit_namespace_module_shells_for_config(session, &BackendConfig::default())
}

pub fn emit_generated_crate_skeleton_for_config(
    session: &BackendSession,
    config: &BackendConfig,
) -> BackendResult<BackendArtifact> {
    use crate::direct::portable::{validate_workspace, PortableEnvironment};

    let layout = plan_generated_crate_layout(session);
    let mut files = Vec::new();
    match config.board() {
        Some(board) => {
            crate::direct::portable::validate_config(config, board)?;
            validate_workspace(session, PortableEnvironment::Board(board))?;
            let assets: &[(&str, &str)] = match board {
                TargetBoard::Mps2An386 => &[
                    ("src/board.rs", include_str!("boards/mps2_an386.rs")),
                    ("src/startup.S", include_str!("boards/mps2_an386.S")),
                    ("memory.ld", include_str!("boards/mps2_an386.ld")),
                ],
                TargetBoard::QemuVirtRv64 => &[
                    ("src/board.rs", include_str!("boards/qemu_virt_rv64.rs")),
                    (
                        "src/board_fdt.rs",
                        include_str!("boards/qemu_virt_rv64_fdt.rs"),
                    ),
                    (
                        "src/board_paging.rs",
                        include_str!("boards/qemu_virt_rv64_paging.rs"),
                    ),
                    (
                        "src/board_user.rs",
                        include_str!("boards/qemu_virt_rv64_user.rs"),
                    ),
                    ("src/startup.S", include_str!("boards/qemu_virt_rv64.S")),
                    ("memory.ld", include_str!("boards/qemu_virt_rv64.ld")),
                ],
            };
            for &(path, contents) in assets {
                files.push(EmittedRustFile {
                    path: path.to_string(),
                    module_name: "board".to_string(),
                    contents: contents.to_string(),
                });
            }
        }
        None if config.machine_target.supports_freestanding_c_archive() => {
            super::c_archive::validate_config(config)?;
            validate_workspace(
                session,
                PortableEnvironment::CArchive {
                    certified_import: config.auxiliary_rust_plan.is_some(),
                },
            )?;
        }
        None if config.machine_target.execution() == TargetExecution::Freestanding => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                "freestanding target requires an explicit board on the resolved build artifact",
            ));
        }
        None if config.machine_target.execution() == TargetExecution::BrowserWasm => {
            super::wasm::validate_config(config)?;
            validate_workspace(session, PortableEnvironment::Browser)?;
            files.push(EmittedRustFile {
                path: "src/browser.rs".to_string(),
                module_name: "browser".to_string(),
                contents: format!(
                    "const ARENA_LIMIT: usize = {};\n{}",
                    super::wasm::ARENA_WORDS,
                    include_str!("wasm_runtime.rs")
                ),
            });
        }
        None => files.push(emit_cargo_toml(session)),
    }
    files.push(emit_crate_root_for_config(session, config)?);
    // The C surface, when the artifact declares one. Emitted before the
    // package shells so a reader sees the whole boundary in one file.
    if let Some(request) = &config.abi_exports {
        let surface = crate::abi::surface::resolve_surface(
            session,
            &config
                .artifact_plan
                .as_ref()
                .map(|plan| plan.name.clone())
                .unwrap_or_else(|| "artifact".to_string()),
            request.major,
            request.minor,
            &request.exports,
            config.machine_target.clone(),
        )?;
        files.push(crate::abi::surface::emit_wrapper_module(session, &surface)?);
    }
    files.extend(emit_package_module_shells(session));
    files.extend(emit_namespace_module_shells_for_config(session, config)?);
    if !config.machine_target.execution().is_portable() {
        files.extend(crate::logic::emit_logic_modules(session.workspace())?);
    }
    // A namespace that owns child namespaces emits its own code at
    // `<dir>/mod.rs` while the shell pass emits child `pub mod ...;`
    // declarations at the same path — merge them (declarations first)
    // instead of letting one overwrite the other.
    let mut merged: Vec<EmittedRustFile> = Vec::new();
    for file in files {
        if let Some(existing) = merged
            .iter_mut()
            .find(|existing| existing.path == file.path)
        {
            let (decls, body) = if file
                .contents
                .lines()
                .all(|line| line.trim().is_empty() || line.trim_start().starts_with("pub mod "))
            {
                (file.contents.clone(), existing.contents.clone())
            } else {
                (existing.contents.clone(), file.contents.clone())
            };
            existing.contents = format!(
                "{}
{}",
                decls.trim_end(),
                body
            );
        } else {
            merged.push(file);
        }
    }
    let mut files = merged;
    files.sort_by(|left, right| left.path.cmp(&right.path));

    Ok(BackendArtifact::RustSourceCrate {
        root: layout.crate_dir_name,
        files,
    })
}

pub fn emit_generated_crate_skeleton(session: &BackendSession) -> BackendResult<BackendArtifact> {
    emit_generated_crate_skeleton_for_config(session, &BackendConfig::default())
}

fn module_name_from_relative_part(relative_part: &str) -> String {
    relative_part
        .strip_suffix(".rs")
        .map(str::to_string)
        .unwrap_or_else(|| relative_part.to_string())
}

pub(super) fn runtime_dependency_path() -> PathBuf {
    backend_runtime_source_root()
}

fn runtime_use_block(runtime_tier: BackendRuntimeTier) -> String {
    format!(
        "use {} as rt;\nuse {} as rt_model;",
        runtime_tier.runtime_module_path(),
        runtime_tier.runtime_module_path()
    )
}

/// Exit status a generated binary uses when its own command line does not
/// satisfy the entry signature. Distinct from any status the program itself
/// can return so a caller can tell a usage error from a program failure.
pub const ENTRY_ARG_USAGE_EXIT_STATUS: i32 = 2;

const ENTRY_ARG_PRELUDE: &str = r#"
fn __fol_cli_arg(index: usize) -> Option<String> {
    std::env::args().nth(index + 1)
}

fn __fol_entry_arg_raw(index: usize, expected: &str) -> String {
    match __fol_cli_arg(index) {
        Some(raw) => raw,
        None => {
            eprintln!(
                "fol: missing command-line argument #{} for entry parameter of type `{}`",
                index + 1,
                expected
            );
            std::process::exit(__FOL_ENTRY_ARG_USAGE_EXIT);
        }
    }
}

fn __fol_entry_arg_invalid(index: usize, expected: &str, raw: &str) -> ! {
    eprintln!(
        "fol: command-line argument #{} is not a valid `{}`: `{}`",
        index + 1,
        expected,
        raw
    );
    std::process::exit(__FOL_ENTRY_ARG_USAGE_EXIT);
}

fn __fol_parse_bool(raw: &str) -> Option<rt::FolBool> {
    match raw {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn __fol_parse_char(raw: &str) -> Option<rt::FolChar> {
    let mut chars = raw.chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        None
    } else {
        Some(first)
    }
}
"#;

fn runtime_main_use_block(runtime_tier: BackendRuntimeTier) -> String {
    let usage_exit_status =
        format!("\nconst __FOL_ENTRY_ARG_USAGE_EXIT: i32 = {ENTRY_ARG_USAGE_EXIT_STATUS};\n");
    format!(
        "use {} as rt;\nuse {} as rt_model;\n{usage_exit_status}{ENTRY_ARG_PRELUDE}",
        runtime_tier.runtime_module_path(),
        runtime_tier.runtime_module_path()
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EntryCallable {
    rust_path: String,
    call_args: String,
    recoverable: bool,
    returns_int: bool,
}

fn resolve_entry_callable(
    session: &BackendSession,
    entry_candidate: &fol_lower::LoweredEntryCandidate,
    runtime_tier: BackendRuntimeTier,
    execution: TargetExecution,
) -> BackendResult<EntryCallable> {
    let package = session
        .workspace()
        .package(&entry_candidate.package_identity)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "entry candidate '{}' points at missing package '{}'",
                    entry_candidate.name, entry_candidate.package_identity.display_name
                ),
            )
        })?;
    let routine = package
        .routine_decls
        .get(&entry_candidate.routine_id)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "entry candidate '{}' points at missing routine {:?}",
                    entry_candidate.name, entry_candidate.routine_id
                ),
            )
        })?;
    if routine.receiver_type.is_some() {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "entry routine '{}' must be a plain free routine",
                entry_candidate.name
            ),
        ));
    }
    let signature_id = routine.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "entry routine '{}' is missing a lowered signature",
                entry_candidate.name
            ),
        )
    })?;
    let signature = match session.workspace().type_table().get(signature_id) {
        Some(LoweredType::Routine(signature)) => signature,
        _ => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "entry routine '{}' signature does not resolve to a lowered routine type",
                    entry_candidate.name
                ),
            ))
        }
    };
    if execution == TargetExecution::Freestanding
        && (!signature.params.is_empty()
            || signature.return_type.is_some()
            || signature.error_type.is_some())
    {
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "board image entry must take no parameters, return non and not report errors",
        ));
    }
    if execution == TargetExecution::BrowserWasm {
        let is_int = |id| {
            matches!(
                session.workspace().type_table().get(id),
                Some(LoweredType::Builtin(LoweredBuiltinType::Int(
                    fol_types::IntWidth::I64
                )))
            )
        };
        if signature.params.len() != 4
            || !signature.params.iter().copied().all(is_int)
            || !signature.return_type.is_some_and(is_int)
            || signature.error_type.is_some()
        {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                "browser entry must take four int parameters, return int, and not report errors",
            ));
        }
    }
    let source_unit_id = routine.source_unit_id.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "entry routine '{}' is missing a source unit",
                entry_candidate.name
            ),
        )
    })?;
    let namespace_plan = plan_namespace_layouts(session)
        .into_iter()
        .find(|plan| {
            plan.package_identity == entry_candidate.package_identity
                && plan.source_unit_ids.contains(&source_unit_id)
        })
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "entry routine '{}' does not map to a namespace layout",
                    entry_candidate.name
                ),
            )
        })?;
    crate::signatures::render_routine_definition_for_execution(
        session.workspace(),
        &entry_candidate.package_identity,
        routine,
        session.workspace().type_table(),
        execution,
    )
    .map_err(|error| {
        BackendError::new(
            error.kind(),
            format!(
                "entry routine '{}' cannot be rendered for backend emission: {}",
                entry_candidate.name,
                error.message()
            ),
        )
    })?;
    // A namespace that owns child namespaces emits as `<dir>/mod.rs`, which
    // in Rust IS the `<dir>` module — the `mod` file stem must not become a
    // path segment.
    let namespace_path = namespace_plan
        .relative_file
        .trim_end_matches(".rs")
        .trim_end_matches("/mod")
        .replace('/', "::");
    Ok(EntryCallable {
        rust_path: format!(
            "packages::{}::{}::{}",
            mangle_package_module_name(&entry_candidate.package_identity),
            namespace_path,
            crate::mangle_routine_name(
                &entry_candidate.package_identity,
                entry_candidate.routine_id,
                &entry_candidate.name
            )
        ),
        call_args: if execution == TargetExecution::BrowserWasm {
            String::new()
        } else {
            render_entry_call_args(session, &signature.params, runtime_tier)?
        },
        recoverable: signature.error_type.is_some(),
        returns_int: signature.return_type.is_some_and(|return_type| {
            matches!(
                session.workspace().type_table().get(return_type),
                Some(LoweredType::Builtin(LoweredBuiltinType::Int(_)))
            )
        }),
    })
}

fn render_entry_call_args(
    session: &BackendSession,
    params: &[LoweredTypeId],
    runtime_tier: BackendRuntimeTier,
) -> BackendResult<String> {
    let type_table = session.workspace().type_table();
    let rendered = params
        .iter()
        .enumerate()
        .map(|(index, type_id)| {
            render_entry_arg_expr(session, type_table, *type_id, index, runtime_tier)
        })
        .collect::<BackendResult<Vec<_>>>()?;
    Ok(rendered.join(", "))
}

fn render_entry_arg_expr(
    session: &BackendSession,
    type_table: &fol_lower::LoweredTypeTable,
    type_id: LoweredTypeId,
    index: usize,
    runtime_tier: BackendRuntimeTier,
) -> BackendResult<String> {
    let Some(ty) = type_table.get(type_id) else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "entry parameter type {:?} is missing from the lowered type table",
                type_id
            ),
        ));
    };
    // A command line that does not satisfy the entry signature is a usage
    // error, never a silent default.
    let expr = match ty {
        // A CLI argument is parsed at the declared width, so an out-of-range
        // argument is rejected by the parse rather than silently truncated.
        LoweredType::Builtin(LoweredBuiltinType::Int(width)) => render_parsed_entry_arg(
            index,
            width.fol_spelling(),
            &format!("raw.parse::<{}>().ok()", width.rust_primitive()),
        ),
        LoweredType::Builtin(LoweredBuiltinType::Float(width)) => render_parsed_entry_arg(
            index,
            width.fol_spelling(),
            &format!("raw.parse::<{}>().ok()", width.rust_primitive()),
        ),
        LoweredType::Builtin(LoweredBuiltinType::Bool) => {
            render_parsed_entry_arg(index, "bol", "__fol_parse_bool(&raw)")
        }
        LoweredType::Builtin(LoweredBuiltinType::Char(_)) => {
            render_parsed_entry_arg(index, "chr", "__fol_parse_char(&raw)")
        }
        LoweredType::Builtin(LoweredBuiltinType::Str) => {
            format!("rt_model::FolStr::from(__fol_entry_arg_raw({index}, \"str\"))")
        }
        LoweredType::Builtin(LoweredBuiltinType::Never) => "rt::impossible()".to_string(),
        _ => {
            let rendered_type =
                render_rust_type_in_workspace(Some(session.workspace()), type_table, type_id)?;
            let _ = runtime_tier;
            format!("<{rendered_type} as Default>::default()")
        }
    };
    Ok(expr)
}

fn render_parsed_entry_arg(index: usize, spelling: &str, parse_expr: &str) -> String {
    format!(
        "{{ let raw = __fol_entry_arg_raw({index}, \"{spelling}\"); match {parse_expr} {{ Some(value) => value, None => __fol_entry_arg_invalid({index}, \"{spelling}\", &raw) }} }}"
    )
}

fn render_namespace_items(
    session: &BackendSession,
    namespace_plan: &crate::NamespaceLayoutPlan,
    execution: TargetExecution,
    target_arch: fol_types::TargetArch,
    type_cache: &mut crate::types::TypeRenderCache,
) -> BackendResult<String> {
    let Some(package) = session
        .workspace()
        .package(&namespace_plan.package_identity)
    else {
        return Ok(String::new());
    };
    let mut items = Vec::new();

    let mut types = package
        .type_decls
        .values()
        .filter(|type_decl| {
            namespace_plan
                .source_unit_ids
                .contains(&type_decl.source_unit_id)
        })
        .cloned()
        .collect::<Vec<_>>();
    types.sort_by_key(|type_decl| type_decl.runtime_type.0);
    for type_decl in &types {
        let rendered = match &type_decl.kind {
            fol_lower::LoweredTypeDeclKind::Record { .. } => {
                crate::types::render_record_definition_with_cache(
                    session.workspace(),
                    &namespace_plan.package_identity,
                    type_decl,
                    session.workspace().type_table(),
                    execution.is_portable(),
                    type_cache,
                )
                .and_then(|definition| {
                    if execution.is_portable() {
                        return Ok(definition);
                    }
                    Ok(format!(
                        "{definition}\n{}",
                        render_record_trait_impl(
                            session.workspace(),
                            &namespace_plan.package_identity,
                            type_decl,
                            session.workspace().type_table()
                        )?
                    ))
                })
            }
            fol_lower::LoweredTypeDeclKind::Entry { .. } => {
                crate::types::render_entry_definition_with_cache(
                    session.workspace(),
                    &namespace_plan.package_identity,
                    type_decl,
                    session.workspace().type_table(),
                    execution.is_portable(),
                    type_cache,
                )
                .and_then(|definition| {
                    if execution.is_portable() {
                        return Ok(definition);
                    }
                    Ok(format!(
                        "{definition}\n{}",
                        render_entry_trait_impl(
                            session.workspace(),
                            &namespace_plan.package_identity,
                            type_decl,
                            session.workspace().type_table()
                        )?
                    ))
                })
            }
            fol_lower::LoweredTypeDeclKind::Alias { .. } => Ok(String::new()),
        };
        let rendered = rendered?;
        if !rendered.is_empty() {
            items.push(rendered);
        }
    }

    let mut globals = package
        .global_decls
        .values()
        .filter(|global| {
            namespace_plan
                .source_unit_ids
                .contains(&global.source_unit_id)
        })
        .cloned()
        .collect::<Vec<_>>();
    globals.sort_by_key(|global| global.id.0);
    for global in &globals {
        let workspace = session.workspace();
        let type_table = workspace.type_table();
        let identity = &namespace_plan.package_identity;
        let rendered = match execution {
            TargetExecution::Hosted => {
                render_global_declaration(workspace, identity, global, type_table)?
            }
            TargetExecution::Freestanding | TargetExecution::BrowserWasm => {
                let name = crate::mangle_global_name(identity, global.id, &global.name);
                let ty =
                    render_rust_type_in_workspace(Some(workspace), type_table, global.type_id)?;
                let value = crate::instructions::render_global_init_expr(
                    Some(workspace),
                    type_table,
                    global,
                )?;
                format!("pub const {name}: {ty} = {value};")
            }
        };
        items.push(rendered);
    }

    let mut routines = package
        .routine_decls
        .values()
        .filter(|routine| {
            routine.source_unit_id.is_some_and(|source_unit_id| {
                namespace_plan.source_unit_ids.contains(&source_unit_id)
            })
        })
        .cloned()
        .collect::<Vec<_>>();
    routines.sort_by_key(|routine| routine.id.0);

    for routine in &routines {
        match super::asm_object::render_asm_routine_if_active(
            session.workspace(),
            &namespace_plan.package_identity,
            routine,
            session.workspace().type_table(),
            target_arch,
            execution,
        )? {
            super::asm_object::AsmRenderOutcome::EmitOnly(asm_stub) => {
                items.push(asm_stub);
                continue;
            }
            super::asm_object::AsmRenderOutcome::EmitWithFallback {
                dispatch,
                rust_fn_name,
                fallback_name,
            } => {
                let rendered =
                    crate::signatures::render_routine_definition_for_execution_with_cache(
                        session.workspace(),
                        &namespace_plan.package_identity,
                        routine,
                        session.workspace().type_table(),
                        execution,
                        type_cache,
                    )?;
                let renamed = rendered.replacen(
                    &format!("pub fn {rust_fn_name}("),
                    &format!("fn {fallback_name}("),
                    1,
                );
                items.push(renamed);
                items.push(dispatch);
                continue;
            }
            super::asm_object::AsmRenderOutcome::UseFallback => {}
        }
        let rendered = crate::signatures::render_routine_definition_for_execution_with_cache(
            session.workspace(),
            &namespace_plan.package_identity,
            routine,
            session.workspace().type_table(),
            execution,
            type_cache,
        )?;
        items.push(rendered);
    }

    Ok(items.join("\n"))
}
