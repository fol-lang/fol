use crate::direct::portable::{io_failure, reject, validate_an386_elf, validate_virt_elf, Staging};
use crate::{BackendArtifact, BackendConfig, BackendError, BackendErrorKind, BackendResult};
use fol_build::option::BuildOptimizeMode;
use fol_types::TargetBoard;
use std::fs;
use std::path::Path;
use std::process::Command;

pub(super) fn run_rustc(command: &mut Command, step: &str) -> BackendResult<Vec<u8>> {
    let output = command.output().map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!("cannot run Rust compiler ({step}): {error}"),
        )
    })?;
    if !output.status.success() {
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "portable {step} failed ({}):\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ),
        ));
    }
    Ok(output.stdout)
}

pub(super) fn write_portable_runtime(
    crate_root: &Path,
    identity: &mut Vec<u8>,
) -> BackendResult<()> {
    let runtime_root = super::runtime::backend_runtime_source_root().join("src");
    let runtime_dir = crate_root.join("runtime");
    fs::create_dir(&runtime_dir).map_err(|error| io_failure("create", &runtime_dir, error))?;
    for filename in [
        "freestanding.rs",
        "portable_bits.rs",
        "portable_callback.rs",
        "portable_index.rs",
        "portable_int.rs",
        "portable_recover.rs",
        "value.rs",
    ] {
        let src = runtime_root.join(filename);
        let contents = fs::read(&src).map_err(|error| io_failure("read", &src, error))?;
        identity.extend(fol_abi::sha256(&contents));
        let destination = runtime_dir.join(filename);
        fs::write(&destination, contents)
            .map_err(|error| io_failure("write", &destination, error))?;
    }
    Ok(())
}

pub(super) fn build_image(
    source: &BackendArtifact,
    config: &BackendConfig,
    board: TargetBoard,
    output_root: &Path,
) -> BackendResult<BackendArtifact> {
    use fol_build::plan::OutputRole::{FirmwareImage, LinkMap};
    let plan = config
        .artifact_plan
        .as_ref()
        .ok_or_else(|| reject("requires a resolved artifact"))?;
    let image_name = &plan
        .output_for(FirmwareImage)
        .ok_or_else(|| reject("is missing the ELF output role"))?
        .relative_path;
    let map_name = &plan
        .output_for(LinkMap)
        .ok_or_else(|| reject("is missing the link map output role"))?
        .relative_path;
    if image_name != &format!("{}.elf", plan.name)
        || map_name != &format!("{}.map", plan.name)
        || !plan.name.bytes().all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, b'-' | b'_' | b'.')
        })
        || matches!(plan.name.as_str(), "" | "." | "..")
    {
        return Err(reject("requires safe, artifact-scoped ELF and map names"));
    }
    crate::preflight::ensure_rust_target_toolchain_available(&plan.target)
        .map_err(|error| BackendError::new(BackendErrorKind::BuildFailure, error.to_string()))?;
    let compiler = crate::preflight::freestanding_rustc();
    let mut identity = run_rustc(Command::new(&compiler).arg("-vV"), "toolchain probe")?;
    identity.extend(
        fol_build::plan::identity::canonical_rendering(plan, &Default::default()).as_bytes(),
    );

    let stage = Staging::new(&output_root.join("fol-backend"), config.keep_build_dir)?;
    let crate_root = super::build::write_generated_crate(&stage.path, source)?;
    let crate_root = crate_root
        .canonicalize()
        .map_err(|error| io_failure("resolve", &crate_root, error))?;
    let BackendArtifact::RustSourceCrate { files, .. } = source else {
        return Err(reject("did not receive the generated source tree"));
    };
    for file in files {
        identity.extend(fol_abi::sha256(file.path.as_bytes()));
        identity.extend(fol_abi::sha256(file.contents.as_bytes()));
    }
    write_portable_runtime(&crate_root, &mut identity)?;

    let rustc = || {
        let mut command = Command::new(&compiler);
        command.current_dir(&crate_root).args([
            "--edition=2021",
            "--cap-lints",
            "allow",
            "--target",
            board.rust_target_triple(),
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
        if board == TargetBoard::QemuVirtRv64 {
            command.args(["-C", "relocation-model=static", "-C", "code-model=medium"]);
        }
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
        "runtime compilation",
    )?;
    let product_dir = crate_root.join("image");
    fs::create_dir(&product_dir).map_err(|error| io_failure("create", &product_dir, error))?;
    run_rustc(
        rustc().args([
            "--crate-name",
            "fol_board_image",
            "--crate-type",
            "bin",
            "--extern",
            "fol_runtime=runtime/libfol_runtime.rlib",
            "-C",
            "link-arg=-Tmemory.ld",
            "-C",
            &format!("link-arg=-Map=image/{map_name}"),
            "src/main.rs",
            "-o",
            &format!("image/{image_name}"),
        ]),
        "link",
    )?;

    let read_product = |parent: &Path, name: &str| {
        let path = parent.join(name);
        fs::read(&path).map_err(|error| io_failure("read", &path, error))
    };
    let image = read_product(&product_dir, image_name)?;
    let map = read_product(&product_dir, map_name)?;
    let entry_symbol = match board {
        TargetBoard::Mps2An386 => {
            validate_an386_elf(&image)?;
            "__fol_reset"
        }
        TargetBoard::QemuVirtRv64 => {
            validate_virt_elf(&image)?;
            "__fol_virt_start"
        }
    };
    if !map
        .windows(entry_symbol.len())
        .any(|word| word == entry_symbol.as_bytes())
    {
        return Err(reject(format!("link map does not contain {entry_symbol}")));
    }
    identity.extend(fol_abi::sha256(&image));
    identity.extend(fol_abi::sha256(&map));
    let public_root = output_root
        .join("firmware")
        .join(board.as_str())
        .join(plan.target.as_str())
        .join(plan.optimize.as_str())
        .join(&plan.name);
    fs::create_dir_all(&public_root).map_err(|error| io_failure("create", &public_root, error))?;
    let published = public_root.join(fol_abi::sha256_hex(&identity));
    if let Err(error) = fs::rename(&product_dir, &published) {
        if !published.is_dir()
            || read_product(&published, image_name)? != image
            || read_product(&published, map_name)? != map
        {
            return Err(io_failure("publish", &published, error));
        }
    }
    Ok(BackendArtifact::FirmwareImage {
        crate_root: crate_root.display().to_string(),
        image_path: published.join(image_name).display().to_string(),
        link_map_path: published.join(map_name).display().to_string(),
        board,
    })
}
