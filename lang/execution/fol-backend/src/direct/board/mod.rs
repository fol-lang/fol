//! Firmware images for boards, linked without a compiler or linker.

pub(in crate::direct) mod elf;
mod mps2_an386;
mod riscv;
mod virt_rv64;

use super::portable::{
    io_failure, reject, validate_config, validate_virt_elf, validate_workspace,
    PortableEnvironment, Staging,
};
use crate::{BackendArtifact, BackendConfig, BackendMode, BackendResult, BackendSession};
use fol_build::plan::OutputRole;
use fol_lower::LoweredType;
use fol_types::TargetBoard;
use std::fs;
use std::path::Path;

/// Compiles the workspace into a firmware image and its link map.
pub(crate) fn emit_board_image(
    session: &BackendSession,
    config: &BackendConfig,
    board: TargetBoard,
    output_root: &Path,
) -> BackendResult<BackendArtifact> {
    if config.mode != BackendMode::BuildArtifact {
        return Err(reject("requires backend build-artifact mode"));
    }
    validate_config(config, board)?;
    validate_workspace(session, PortableEnvironment::Board(board))?;
    validate_entry(session)?;
    let eligible = super::eligibility::check_board_eligibility(session, config, board)
        .map_err(|reason| reject(format!("is not possible: {reason}")))?;
    crate::progress::notify(crate::BackendProgressEvent::FirmwareLink {
        board: board.as_str().to_string(),
    });
    let executable = match board {
        TargetBoard::QemuVirtRv64 => virt_rv64::link(super::riscv64::emit_riscv64_module(
            session, config, &eligible,
        )?)?,
        TargetBoard::Mps2An386 => {
            let module = super::wasm32::emit_native_module(session, config, &eligible)?;
            mps2_an386::link(super::thumb::compile_program(module, true).map_err(reject)?)?
        }
    };
    let image = executable.write();
    match board {
        TargetBoard::QemuVirtRv64 => validate_virt_elf(&image)?,
        TargetBoard::Mps2An386 => super::portable::validate_an386_elf(&image)?,
    }
    publish(config, board, output_root, &image, &executable.map())
}

fn validate_entry(session: &BackendSession) -> BackendResult<()> {
    let workspace = session.workspace();
    let [entry] = workspace.entry_candidates() else {
        return Err(reject("requires one entry routine"));
    };
    let signature = workspace
        .packages()
        .find_map(|package| package.routine_decls.get(&entry.routine_id))
        .and_then(|routine| routine.signature)
        .and_then(|signature| workspace.type_table().get(signature));
    match signature {
        Some(LoweredType::Routine(signature))
            if signature.params.is_empty()
                && signature.return_type.is_none()
                && signature.error_type.is_none() =>
        {
            Ok(())
        }
        _ => Err(reject(
            "entry must take no parameters, return non and not report errors",
        )),
    }
}

/// Moves the image and its map to a directory named after their contents.
fn publish(
    config: &BackendConfig,
    board: TargetBoard,
    output_root: &Path,
    image: &[u8],
    map: &str,
) -> BackendResult<BackendArtifact> {
    let plan = config
        .artifact_plan
        .as_ref()
        .ok_or_else(|| reject("requires a resolved artifact"))?;
    let output = |role| plan.output_for(role).map(|output| &output.relative_path);
    let image_name = format!("{}.elf", plan.name);
    let map_name = format!("{}.map", plan.name);
    if output(OutputRole::FirmwareImage) != Some(&image_name)
        || output(OutputRole::LinkMap) != Some(&map_name)
        || !plan.name.bytes().all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, b'-' | b'_' | b'.')
        })
        || matches!(plan.name.as_str(), "" | "." | "..")
    {
        return Err(reject("requires safe, artifact-scoped ELF and map names"));
    }

    let stage = Staging::new(&output_root.join("fol-backend"), false)?;
    let write = |name: &str, contents: &[u8]| {
        let path = stage.path.join(name);
        fs::write(&path, contents).map_err(|error| io_failure("write", &path, error))
    };
    write(&image_name, image)?;
    write(&map_name, map.as_bytes())?;

    let mut identity =
        fol_build::plan::identity::canonical_rendering(plan, &Default::default()).into_bytes();
    identity.extend(fol_abi::sha256(image));
    identity.extend(fol_abi::sha256(map.as_bytes()));
    let root = output_root
        .join("firmware")
        .join(board.as_str())
        .join(plan.target.as_str())
        .join(plan.optimize.as_str())
        .join(&plan.name);
    fs::create_dir_all(&root).map_err(|error| io_failure("create", &root, error))?;
    let published = root.join(fol_abi::sha256_hex(&identity));
    if let Err(error) = fs::rename(&stage.path, &published) {
        let same = |name: &str, contents: &[u8]| {
            fs::read(published.join(name)).is_ok_and(|existing| existing == contents)
        };
        if !same(&image_name, image) || !same(&map_name, map.as_bytes()) {
            return Err(io_failure("publish", &published, error));
        }
    }
    Ok(BackendArtifact::FirmwareImage {
        crate_root: String::new(),
        image_path: published.join(&image_name).display().to_string(),
        link_map_path: published.join(&map_name).display().to_string(),
        board,
    })
}
