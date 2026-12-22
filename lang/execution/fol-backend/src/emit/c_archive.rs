use super::build::{
    build_auxiliary_rust_plan, rustc_extern_assignment, rustc_search_path_assignment,
};
use super::freestanding::{io_failure, run_rustc, write_portable_runtime, Staging};
use crate::{
    BackendArtifact, BackendBuildProfile, BackendConfig, BackendError, BackendErrorKind,
    BackendFolModel, BackendResult,
};
use fol_build::{
    artifact::BuildArtifactFolModel,
    option::BuildOptimizeMode,
    plan::{OutputRole, ResolvedArtifactKind, ResolvedArtifactPlan},
};
use std::{fs, path::Path, process::Command};

pub(super) const CRATE_ROOT: &str = r#"#![no_std]
mod packages;
mod abi_exports;

#[panic_handler]
fn fault(_: &core::panic::PanicInfo<'_>) -> ! {
    #[cfg(target_arch = "x86_64")]
    unsafe { core::arch::asm!("ud2", options(noreturn, nomem, nostack)) }
    #[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
    unsafe { core::arch::asm!("udf #0", options(noreturn, nomem, nostack)) }
    #[cfg(any(target_arch = "riscv64", target_arch = "riscv32"))]
    unsafe { core::arch::asm!("ebreak", options(noreturn, nomem, nostack)) }
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "riscv32"
    )))]
    loop {}
}
"#;

fn refuse(message: &str) -> BackendError {
    BackendError::new(
        BackendErrorKind::Unsupported,
        format!("freestanding C archive {message}"),
    )
}

pub(super) fn validate_config(config: &BackendConfig) -> BackendResult<&ResolvedArtifactPlan> {
    let plan = config
        .artifact_plan
        .as_ref()
        .ok_or_else(|| refuse("requires a resolved build artifact"))?;
    if !config.machine_target.supports_freestanding_c_archive()
        || plan.target != config.machine_target
        || plan.board.is_some()
        || plan.kind != ResolvedArtifactKind::StaticLibrary
        || plan.fol_model != BuildArtifactFolModel::Core
        || config.fol_model != BackendFolModel::Core
        || !matches!(
            plan.optimize,
            BuildOptimizeMode::Debug | BuildOptimizeMode::ReleaseSafe
        )
        || (plan.optimize == BuildOptimizeMode::Debug)
            != (config.build_profile == BackendBuildProfile::Debug)
    {
        return Err(refuse(
            "requires a board-independent core static library with debug or release-safe",
        ));
    }
    if config
        .abi_exports
        .as_ref()
        .is_none_or(|request| request.exports.is_empty())
    {
        return Err(refuse("requires an explicit C export allowlist"));
    }
    if let Some(auxiliary) = &config.auxiliary_rust_plan {
        auxiliary.validate_for_build(&plan.target, config.build_profile)?;
        if auxiliary.bundled_static_archive().is_none()
            || auxiliary.entry_call().is_some()
            || auxiliary.has_late_native_objects()
            || !auxiliary.final_rustc_argv().is_empty()
        {
            return Err(refuse(
                "requires a checked bundled static provider for auxiliary Rust",
            ));
        }
    }
    if !config.sanitizers.is_empty()
        || !plan.link_plan.linked_artifacts.is_empty()
        || !plan.link_plan.directives.is_empty()
        || !plan.link_plan.propagated_interface.is_empty()
        || !plan.native_attachments.include_paths.is_empty()
        || !plan.native_attachments.library_paths.is_empty()
        || !plan.native_attachments.link_inputs.is_empty()
        || !plan.native_attachments.asm_sources.is_empty()
        || config.native_link_plan.as_ref().is_some_and(|plan| {
            !plan.atoms.is_empty() || !plan.search_paths.is_empty() || plan.soname.is_some()
        })
    {
        return Err(refuse(
            "does not support unmanaged native inputs or sanitizers",
        ));
    }
    Ok(plan)
}

pub(super) fn build_library(
    source: &BackendArtifact,
    config: &BackendConfig,
    output_root: &Path,
) -> BackendResult<BackendArtifact> {
    let plan = validate_config(config)?;
    let archive_name = plan.target.archive_file_name(&plan.name);
    if plan
        .output_for(OutputRole::StaticArchive)
        .map(|output| &output.relative_path)
        != Some(&archive_name)
        || !plan
            .name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.'))
        || matches!(plan.name.as_str(), "" | "." | "..")
    {
        return Err(refuse("requires a safe artifact-scoped archive name"));
    }
    crate::preflight::ensure_rust_target_toolchain_available(&plan.target)
        .map_err(|error| BackendError::new(BackendErrorKind::BuildFailure, error.to_string()))?;
    let compiler = crate::preflight::freestanding_rustc();
    let stage = Staging::new(&output_root.join("fol-backend"), config.keep_build_dir)?;
    let crate_root = super::build::write_generated_crate(&stage.path, source)?;
    let crate_root = crate_root
        .canonicalize()
        .map_err(|error| io_failure("resolve", &crate_root, error))?;
    let mut identity = run_rustc(
        Command::new(&compiler).arg("-vV"),
        "C archive toolchain probe",
    )?;
    identity.extend(
        fol_build::plan::identity::canonical_rendering(plan, &Default::default()).as_bytes(),
    );
    let BackendArtifact::RustSourceCrate { files, .. } = source else {
        return Err(refuse("requires generated source"));
    };
    for file in files {
        identity.extend(fol_abi::sha256(file.path.as_bytes()));
        identity.extend(fol_abi::sha256(file.contents.as_bytes()));
    }
    let bundled = if let Some((provider, expected)) = config
        .auxiliary_rust_plan
        .as_ref()
        .and_then(|plan| plan.bundled_static_archive())
    {
        let bytes = fs::read(provider).map_err(|error| io_failure("read", provider, error))?;
        if fol_abi::sha256(&bytes) != expected {
            return Err(refuse("provider bytes changed after ABI certification"));
        }
        let native = crate_root.join("bundled-provider");
        fs::create_dir(&native).map_err(|error| io_failure("create", &native, error))?;
        let staged = native.join("libfol_certified_provider.a");
        fs::write(&staged, bytes).map_err(|error| io_failure("write", &staged, error))?;
        identity.extend(expected);
        Some(native)
    } else {
        None
    };
    write_portable_runtime(&crate_root, &mut identity)?;

    let rustc = || {
        let mut command = Command::new(&compiler);
        command.current_dir(&crate_root).args([
            "--edition=2021",
            "--cap-lints",
            "allow",
            "--target",
            plan.target.rust_target_triple(),
            "-C",
            "panic=abort",
            "-C",
            "overflow-checks=yes",
            "-C",
            if plan.optimize == BuildOptimizeMode::Debug {
                "opt-level=0"
            } else {
                "opt-level=2"
            },
        ]);
        command
    };
    run_rustc(
        rustc().args([
            "--crate-name",
            "fol_runtime",
            "--crate-type",
            "rlib",
            "runtime/freestanding.rs",
            "-o",
            "runtime/libfol_runtime.rlib",
        ]),
        "C archive runtime compilation",
    )?;
    let product = crate_root.join("archive");
    fs::create_dir(&product).map_err(|error| io_failure("create", &product, error))?;
    let archive = product.join(&archive_name);
    let mut compile = rustc();
    compile
        .args([
            "--crate-name",
            "fol_c_archive",
            "--crate-type",
            "staticlib",
            "--extern",
            "fol_runtime=runtime/libfol_runtime.rlib",
            "src/lib.rs",
            "-o",
        ])
        .arg(&archive);
    if let Some(auxiliary) = &config.auxiliary_rust_plan {
        let built =
            build_auxiliary_rust_plan(&crate_root, &plan.target, config.build_profile, auxiliary)?;
        compile
            .arg("--extern")
            .arg(rustc_extern_assignment(
                &built.entry_crate_name,
                &built.entry_rlib,
            ))
            .arg("-L")
            .arg(rustc_search_path_assignment("dependency", &built.build_dir));
    }
    if let Some(native) = bundled {
        compile
            .arg("-L")
            .arg(rustc_search_path_assignment("native", &native))
            .arg("-lstatic:+bundle=fol_certified_provider");
    }
    run_rustc(&mut compile, "C archive compilation")?;
    let bytes = fs::read(&archive).map_err(|error| io_failure("read", &archive, error))?;
    identity.extend(fol_abi::sha256(&bytes));
    let root = output_root
        .join("c-archive")
        .join(plan.target.rust_target_triple())
        .join(plan.optimize.as_str())
        .join(&plan.name);
    fs::create_dir_all(&root).map_err(|error| io_failure("create", &root, error))?;
    let published = root.join(fol_abi::sha256_hex(&identity));
    let binary = published.join(archive_name);
    if let Err(error) = fs::rename(&product, &published) {
        if fs::read(&binary).ok().as_deref() != Some(bytes.as_slice()) {
            return Err(io_failure("publish", &published, error));
        }
    }
    Ok(BackendArtifact::CompiledBinary {
        crate_root: crate_root.display().to_string(),
        binary_path: binary.display().to_string(),
    })
}
