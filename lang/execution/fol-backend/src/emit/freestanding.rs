use crate::{
    instructions::portable_callback, BackendArtifact, BackendConfig, BackendError,
    BackendErrorKind, BackendResult, BackendSession,
};
use fol_build::{
    artifact::BuildArtifactFolModel, option::BuildOptimizeMode, plan::ResolvedArtifactKind,
};
use fol_intrinsics::{intrinsic_by_id, is_rv64_user_device, IntrinsicId};
use fol_lower::{
    control::{LoweredBinaryOp, LoweredLinearKind, LoweredOperand},
    LoweredBuiltinType, LoweredGlobal, LoweredInstrKind, LoweredRoutine, LoweredTerminator,
    LoweredType, LoweredTypeId, LoweredWorkspace,
};
use fol_types::TargetBoard;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn validate_config(config: &BackendConfig, board: TargetBoard) -> BackendResult<()> {
    let plan = config
        .artifact_plan
        .as_ref()
        .ok_or_else(|| reject("requires a build graph"))?;
    if plan.kind != ResolvedArtifactKind::Executable
        || plan.fol_model != BuildArtifactFolModel::Core
        || config.fol_model != crate::BackendFolModel::Core
        || plan.target != config.machine_target
        || plan.target.as_str() != board.rust_target_triple()
        || !matches!(
            plan.optimize,
            BuildOptimizeMode::Debug | BuildOptimizeMode::ReleaseSafe
        )
        || (plan.optimize == BuildOptimizeMode::Debug)
            != (config.build_profile == crate::BackendBuildProfile::Debug)
    {
        return Err(reject(
            "requires an executable with matching board target, core model and checked profile",
        ));
    }
    if config.auxiliary_rust_plan.is_some()
        || config.abi_exports.is_some()
        || !config.sanitizers.is_empty()
        || !plan.installs.is_empty()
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
        return Err(reject(
            "does not support host install, foreign ABI, native linking or sanitizers",
        ));
    }
    Ok(())
}

fn reject(message: impl std::fmt::Display) -> BackendError {
    BackendError::new(
        BackendErrorKind::Unsupported,
        format!("freestanding board image {message}"),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PortableEnvironment {
    Board(TargetBoard),
    Browser,
    CArchive { certified_import: bool },
}

pub(super) fn validate_workspace(
    session: &BackendSession,
    environment: PortableEnvironment,
) -> BackendResult<()> {
    let mut seen = BTreeSet::new();
    let workspace = session.workspace();
    for package in workspace.packages() {
        if package.logic.is_some() {
            return Err(reject("does not support executable relations"));
        }
        for global in package.global_decls.values() {
            validate_global(workspace, global)?;
            validate_type(workspace, environment, global.type_id, &mut seen)?;
        }
        for decl in package.type_decls.values() {
            validate_type(workspace, environment, decl.runtime_type, &mut seen)?;
        }
        for routine in package
            .routine_decls
            .values()
            .filter(|routine| routine.source_unit_id.is_some())
        {
            validate_routine(workspace, environment, routine, &mut seen)?;
        }
    }
    Ok(())
}

fn validate_global(workspace: &LoweredWorkspace, global: &LoweredGlobal) -> BackendResult<()> {
    use fol_lower::LoweredGlobalInit::Operand;
    if global.mutable
        || !matches!(
            workspace.type_table().get(global.type_id),
            Some(LoweredType::Builtin(
                LoweredBuiltinType::Int(_)
                    | LoweredBuiltinType::Float(_)
                    | LoweredBuiltinType::Bool
                    | LoweredBuiltinType::Char(_)
            ))
        )
        || !matches!(
            &global.initializer,
            Some(Operand(
                LoweredOperand::Int(_)
                    | LoweredOperand::UInt(_)
                    | LoweredOperand::Float(_)
                    | LoweredOperand::Bool(_)
                    | LoweredOperand::Char(_)
            ))
        )
    {
        return Err(reject(format!(
            "requires global '{}' to be an immutable scalar literal",
            global.name
        )));
    }
    Ok(())
}

fn validate_type(
    workspace: &LoweredWorkspace,
    environment: PortableEnvironment,
    id: LoweredTypeId,
    seen: &mut BTreeSet<LoweredTypeId>,
) -> BackendResult<()> {
    if !seen.insert(id) {
        return Ok(());
    }
    match workspace.type_table().get(id) {
        Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => {
            Err(reject("does not support str values"))
        }
        Some(LoweredType::Builtin(LoweredBuiltinType::Float(_)))
            if environment == PortableEnvironment::Board(TargetBoard::QemuVirtRv64) =>
        {
            Err(reject(
                "does not support floating-point context on qemu-virt-rv64",
            ))
        }
        Some(LoweredType::Builtin(_)) => Ok(()),
        Some(LoweredType::ForeignHandle { .. }) if managed_archive(environment) => Ok(()),
        Some(LoweredType::Borrowed { inner, .. })
            if managed_archive(environment)
                && matches!(
                    workspace.type_table().get(*inner),
                    Some(LoweredType::ForeignHandle { .. })
                ) =>
        {
            validate_type(workspace, environment, *inner, seen)
        }
        Some(LoweredType::Array {
            element_type,
            size: Some(_),
        }) => validate_type(workspace, environment, *element_type, seen),
        Some(LoweredType::Record {
            fields,
            finalized: false,
            ..
        }) => fields
            .values()
            .try_for_each(|field| validate_type(workspace, environment, *field, seen)),
        Some(LoweredType::Entry { variants }) => variants
            .values()
            .flatten()
            .try_for_each(|field| validate_type(workspace, environment, *field, seen)),
        Some(LoweredType::Named {
            package,
            symbol,
            name,
        }) => {
            let decl = workspace
                .package(package)
                .and_then(|owner| owner.type_decls.get(symbol))
                .filter(|decl| decl.runtime_type != id)
                .ok_or_else(|| reject(format!("cannot resolve type '{name}'")))?;
            validate_type(workspace, environment, decl.runtime_type, seen)
        }
        other => Err(reject(format!("does not support value type {other:?}"))),
    }
}

#[cfg(test)]
pub(super) fn validate_routine_for_test(
    workspace: &LoweredWorkspace,
    environment: PortableEnvironment,
    routine: &LoweredRoutine,
    seen: &mut BTreeSet<LoweredTypeId>,
) -> BackendResult<()> {
    validate_routine(workspace, environment, routine, seen)
}

fn validate_routine(
    workspace: &LoweredWorkspace,
    environment: PortableEnvironment,
    routine: &LoweredRoutine,
    seen: &mut BTreeSet<LoweredTypeId>,
) -> BackendResult<()> {
    if !routine.mutex_params.is_empty() {
        return Err(reject(format!(
            "does not support mutexes in '{}'",
            routine.name
        )));
    }
    let Some(LoweredType::Routine(signature)) = routine
        .signature
        .and_then(|id| workspace.type_table().get(id))
    else {
        return Err(reject(format!(
            "cannot resolve the signature of '{}'",
            routine.name
        )));
    };
    if let Some(spec) = &routine.asm_spec {
        if spec.external_file.is_some() {
            return Err(reject(format!(
                "does not support external assembly modules in '{}'",
                routine.name
            )));
        }
        let target_arch = match environment {
            PortableEnvironment::Board(TargetBoard::Mps2An386)
            | PortableEnvironment::CArchive { .. } => fol_types::TargetArch::ThumbV7em,
            PortableEnvironment::Board(TargetBoard::QemuVirtRv64) => {
                fol_types::TargetArch::Riscv64Gc
            }
            PortableEnvironment::Browser => fol_types::TargetArch::Wasm32,
        };
        let (feature_arms, baseline_arm) = super::asm_object::matching_asm_arms(spec, target_arch);
        if !feature_arms.is_empty() {
            return Err(reject(format!(
                "does not support out-of-line feature-dispatched asm in '{}'",
                routine.name
            )));
        }
        if let Some(arm) = baseline_arm {
            let full_params: Vec<LoweredTypeId> = routine
                .receiver_type
                .into_iter()
                .chain(signature.params.iter().copied())
                .collect();
            let inlinable = spec.inline_hint
                && signature.error_type.is_none()
                && super::asm_object::can_inline_asm_body(
                    spec,
                    arm,
                    &full_params,
                    signature.return_type,
                    workspace.type_table(),
                    target_arch,
                )
                .is_some();
            if !inlinable {
                return Err(reject(format!(
                    "does not support out-of-line asm routine '{}'",
                    routine.name
                )));
            }
        } else if !spec.has_fallback {
            return Err(reject(format!(
                "does not support asm routine '{}' without a compatible fallback",
                routine.name
            )));
        }
    }
    for id in signature
        .params
        .iter()
        .copied()
        .chain(signature.return_type)
        .chain(signature.error_type)
        .chain(routine.receiver_type)
        .chain(
            routine
                .locals
                .iter()
                .filter_map(|local| routine.recoverable_error_type(local.id)),
        )
    {
        validate_type(workspace, environment, id, seen)?;
    }
    for local in routine.locals.iter() {
        let Some(id) = local.type_id else { continue };
        if managed_archive(environment) && routine.recoverable_error_type(local.id).is_none() {
            if let Some(LoweredType::Routine(signature)) = workspace.type_table().get(id) {
                if portable_callback::scalar_signature(workspace.type_table(), signature) {
                    continue;
                }
            }
        }
        validate_type(workspace, environment, id, seen)?;
    }

    for inst in routine.instructions.iter() {
        if !portable_operation(&inst.kind, environment) {
            return Err(reject(format!(
                "does not support {:?} in '{}'",
                inst.kind, routine.name
            )));
        }
    }
    for block in routine.blocks.iter() {
        if matches!(
            block.terminator,
            Some(LoweredTerminator::Panic { value: Some(_) })
        ) {
            return Err(reject(format!(
                "does not support a formatted panic in '{}'",
                routine.name
            )));
        }
    }
    Ok(())
}

fn intrinsic_named(id: IntrinsicId, names: &[&str]) -> bool {
    intrinsic_by_id(id).is_some_and(|intrinsic| names.contains(&intrinsic.name))
}

fn managed_archive(environment: PortableEnvironment) -> bool {
    matches!(
        environment,
        PortableEnvironment::CArchive {
            certified_import: true
        }
    )
}

fn portable_operation(kind: &LoweredInstrKind, environment: PortableEnvironment) -> bool {
    use LoweredInstrKind::*;
    match kind {
        Const(
            LoweredOperand::Int(_)
            | LoweredOperand::UInt(_)
            | LoweredOperand::Float(_)
            | LoweredOperand::Bool(_)
            | LoweredOperand::Char(_),
        )
        | LoadGlobal { .. }
        | LoadLocal { .. }
        | CheckRecoverable { .. }
        | UnwrapRecoverable { .. }
        | ExtractRecoverableError { .. }
        | StoreLocal { .. }
        | StoreField { .. }
        | StoreIndex { .. }
        | ReadPlace { .. }
        | LengthOfPlace { .. }
        | Call { .. }
        | LengthOf { .. }
        | SizeOfValue { .. }
        | ConstructRecord { .. }
        | ConstructEntry { .. }
        | ConstructLinear {
            kind: LoweredLinearKind::Array,
            ..
        }
        | FieldAccess { .. }
        | IndexAccess { .. }
        | Cast { .. }
        | UnaryOp { .. } => true,
        RoutineRef { .. } | ClosureRef { .. } | CallIndirect { .. } => managed_archive(environment),
        ConstructBorrow { .. } | GiveBackBorrow { .. } | DropLocal { .. } => {
            managed_archive(environment)
        }
        ForeignCall(fc) => {
            let fol_lower::LoweredForeignCall {
                callbacks,
                buffer_args,
                string_args,
                ..
            } = fc.as_ref();
            managed_archive(environment)
                && (callbacks.as_ref() == &Default::default()
                    || portable_callback::scoped_context(callbacks)
                    || portable_callback::retained_context(callbacks))
                && buffer_args.is_empty()
                && string_args.is_empty()
                && callbacks.raw_bytes_args.is_empty()
                && callbacks.string_list_args.is_empty()
                && callbacks.written_arg.is_none()
        }
        BinaryOp { op, .. } => *op != LoweredBinaryOp::Pow,
        IntrinsicCall { intrinsic, .. } => {
            intrinsic_named(*intrinsic, &["eq", "nq", "lt", "gt", "ge", "le", "not"])
        }
        RuntimeHook {
            intrinsic, args, ..
        } => {
            intrinsic_named(
                *intrinsic,
                &[
                    "widen",
                    "narrow",
                    "bit_and",
                    "bit_or",
                    "bit_xor",
                    "bit_not",
                    "shl",
                    "shr",
                    "ushr",
                    "ult",
                    "rotl",
                    "rotr",
                    "pop_count",
                    "clz",
                    "ctz",
                ],
            ) || (args.len() == 1 && intrinsic_named(*intrinsic, &["assert"]))
                || (matches!(environment, PortableEnvironment::Board(_))
                    && intrinsic_named(
                        *intrinsic,
                        &[
                            "board_ticks",
                            "board_idle",
                            "board_stack_ok",
                            "board_uart_try_read",
                            "board_uart_try_write",
                        ],
                    ))
                || (environment == PortableEnvironment::Board(TargetBoard::QemuVirtRv64)
                    && intrinsic_by_id(*intrinsic).is_some_and(is_rv64_user_device))
                || (environment == PortableEnvironment::Browser
                    && intrinsic_by_id(*intrinsic).is_some_and(fol_intrinsics::is_browser_device))
        }
        _ => false,
    }
}

#[derive(Debug)]
pub(super) struct Staging {
    pub(super) path: PathBuf,
    keep: bool,
}

impl Staging {
    pub(super) fn new(root: &Path, keep: bool) -> BackendResult<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(root).map_err(|error| io_failure("create", root, error))?;
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!("firmware-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path, keep }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_failure("create", &path, error)),
            }
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub(super) fn io_failure(operation: &str, path: &Path, error: std::io::Error) -> BackendError {
    BackendError::new(
        BackendErrorKind::BuildFailure,
        format!("cannot {operation} '{}': {error}", path.display()),
    )
}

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

fn validate_an386_elf(image: &[u8]) -> BackendResult<()> {
    let word = |offset: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            image.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    let half = |offset: usize| -> Option<u16> {
        Some(u16::from_le_bytes(
            image.get(offset..offset + 2)?.try_into().ok()?,
        ))
    };
    let invalid = || {
        reject(
            "is not a static AN386 ELF32 ARM EABI5 soft-float executable with a valid reset vector",
        )
    };
    if image.get(..7) != Some(b"\x7fELF\x01\x01\x01")
        || half(16) != Some(2)
        || half(18) != Some(40)
        || word(36).is_none_or(|flags| flags & 0xff00_0600 != 0x0500_0200)
        || half(42) != Some(32)
    {
        return Err(invalid());
    }
    let entry = word(24)
        .filter(|addr| *addr % 2 == 1 && *addr < 0x40000)
        .ok_or_else(invalid)?;
    let table = word(28).ok_or_else(invalid)? as usize;
    let count = half(44).ok_or_else(invalid)? as usize;
    let mut vectors = false;
    for index in 0..count {
        let at = table
            .checked_add(index * 32)
            .filter(|at| at.checked_add(32).is_some_and(|end| end <= image.len()))
            .ok_or_else(invalid)?;
        match word(at) {
            Some(2 | 3) => return Err(invalid()),
            Some(1) if word(at + 8) == Some(0) && word(at + 12) == Some(0) => {
                let data = word(at + 4).ok_or_else(invalid)? as usize;
                if word(at + 16).is_some_and(|size| size >= 192)
                    && data.checked_add(192).is_some_and(|end| end <= image.len())
                    && word(data) == Some(0x2001_0000)
                    && word(data + 4) == Some(entry)
                {
                    vectors = true;
                }
            }
            _ => {}
        }
    }
    if vectors {
        Ok(())
    } else {
        Err(invalid())
    }
}

fn validate_virt_elf(image: &[u8]) -> BackendResult<()> {
    const ENTRY: u64 = 0x8020_0000;
    const LIMIT: u64 = 0x8028_0000;
    let field = |offset: usize, size: usize| image.get(offset..offset.checked_add(size)?);
    let half = |offset| Some(u16::from_le_bytes(field(offset, 2)?.try_into().ok()?));
    let word = |offset| Some(u32::from_le_bytes(field(offset, 4)?.try_into().ok()?));
    let wide = |offset| Some(u64::from_le_bytes(field(offset, 8)?.try_into().ok()?));
    let invalid = || reject("is not a static RV64 ELF with LP64D and a bounded supervisor entry");
    if image.get(..7) != Some(b"\x7fELF\x02\x01\x01")
        || half(16) != Some(2)
        || half(18) != Some(243)
        || wide(24) != Some(ENTRY)
        || word(48).is_none_or(|flags| flags & !1 != 4)
        || half(52) != Some(64)
        || half(54) != Some(56)
    {
        return Err(invalid());
    }
    let table = usize::try_from(wide(32).ok_or_else(invalid)?).map_err(|_| invalid())?;
    let count = usize::from(half(56).ok_or_else(invalid)?);
    let headers = field(table, count * 56).ok_or_else(invalid)?;
    let mut ranges = Vec::new();
    let mut entry_segment = false;
    let mut writable = false;
    for (index, _) in headers.chunks_exact(56).enumerate() {
        let at = table + index * 56;
        match word(at) {
            Some(2 | 3 | 7) => return Err(invalid()),
            Some(1) => {
                let flags = word(at + 4).ok_or_else(invalid)?;
                let vaddr = wide(at + 16).ok_or_else(invalid)?;
                let len = wide(at + 40).ok_or_else(invalid)?;
                let filesz = wide(at + 32).ok_or_else(invalid)?;
                let end = vaddr.checked_add(len).ok_or_else(invalid)?;
                let off = wide(at + 8).ok_or_else(invalid)?;
                if !matches!(flags, 4..=6)
                    || vaddr < ENTRY
                    || end > LIMIT
                    || wide(at + 24) != Some(vaddr)
                    || filesz > len
                    || off
                        .checked_add(filesz)
                        .is_none_or(|end| end > image.len() as u64)
                    || ranges
                        .iter()
                        .any(|&(start, limit)| vaddr < limit && end > start)
                {
                    return Err(invalid());
                }
                ranges.push((vaddr, end));
                entry_segment |= vaddr == ENTRY && flags == 5 && filesz >= 4;
                writable |= flags == 6 && len >= 128 * 1024;
            }
            _ => {}
        }
    }
    if !entry_segment || !writable {
        return Err(invalid());
    }
    Ok(())
}
