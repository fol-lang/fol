//! Native ELF object writing, archiving, and fast `cc` linking for the direct dev backend.

use super::eligibility::DirectEligibilityPlan;
use super::runtime_archive::cached_runtime_archive;
use crate::{
    BackendArtifact, BackendConfig, BackendError, BackendErrorKind, BackendProductKind,
    BackendResult, BackendSession, ResolvedTarget,
};
use asma::target::TargetSpec;
use fol_build::link_plan::{LinkAtomOrigin, NativeLinkPlan};
use fol_build::native::NativeLinkMode;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static LINK_STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn native_link_plan_to_cc_args(
    plan: &NativeLinkPlan,
    product_kind: BackendProductKind,
) -> Vec<OsString> {
    let mut args = Vec::new();
    if product_kind == BackendProductKind::SharedLibrary {
        if let Some(soname) = &plan.soname {
            args.push(OsString::from("-Wl,-soname"));
            args.push(OsString::from(format!("-Wl,{soname}")));
        }
    }
    for path in &plan.search_paths {
        args.push(OsString::from("-L"));
        args.push(OsString::from(path));
    }
    for atom in &plan.atoms {
        match (&atom.origin, &atom.path) {
            (LinkAtomOrigin::SystemLibrary, _) => match atom.mode {
                NativeLinkMode::Dynamic => {
                    args.push(OsString::from(format!("-l{}", atom.name)));
                }
                NativeLinkMode::Static => {
                    args.push(OsString::from("-Wl,-Bstatic"));
                    args.push(OsString::from(format!("-l{}", atom.name)));
                    args.push(OsString::from("-Wl,-Bdynamic"));
                }
            },
            (_, Some(exact_path)) => {
                args.push(OsString::from(exact_path));
            }
            (_, None) => {
                args.push(OsString::from(format!("-l{}", atom.name)));
            }
        }
    }
    args
}

/// The archives a static library carries for its statically linked system libraries.
///
/// Dynamic libraries and exact link inputs stay with the program that links the
/// archive.
fn static_system_archives(
    plan: &NativeLinkPlan,
    target: &ResolvedTarget,
) -> BackendResult<Vec<PathBuf>> {
    let mut archives = Vec::new();
    for atom in plan.atoms.iter().filter(|atom| {
        atom.origin == LinkAtomOrigin::SystemLibrary && atom.mode == NativeLinkMode::Static
    }) {
        let file_name = format!("lib{}.a", atom.name);
        let members = plan
            .search_paths
            .iter()
            .map(|dir| Path::new(dir).join(&file_name))
            .find(|path| path.is_file())
            .or_else(|| compiler_library_path(&file_name, target))
            .and_then(|path| archive_files(&path))
            .ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::BuildFailure,
                    format!("could not find static system library '{}'", atom.name),
                )
            })?;
        archives.extend(members);
    }
    Ok(archives)
}

/// The provider files of its C imports that a static library carries: archives
/// and objects. A shared library stays with the program that links the archive.
fn bundled_providers(config: &BackendConfig) -> BackendResult<(Vec<PathBuf>, Vec<PathBuf>)> {
    let (mut archives, mut objects) = (Vec::new(), Vec::new());
    let inputs = config.linked_imports.iter();
    for path in inputs.flat_map(|linked| linked.link_inputs()) {
        let kept = match carried_input(path)? {
            Some(CarriedInput::Archive) => &mut archives,
            Some(CarriedInput::Object) => &mut objects,
            None => continue,
        };
        if !kept.contains(path) {
            kept.push(path.clone());
        }
    }
    Ok((archives, objects))
}

enum CarriedInput {
    Archive,
    Object,
}

/// What a provider file adds to an archive, by its first bytes. The type field
/// of an ELF header tells an object from a shared library.
fn carried_input(path: &Path) -> BackendResult<Option<CarriedInput>> {
    use std::io::Read as _;

    const OBJECT_TYPE: [u8; 2] = 1u16.to_le_bytes();
    let mut head = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(18).read_to_end(&mut head))
        .map_err(|error| {
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!("failed to read C provider '{}': {error}", path.display()),
            )
        })?;
    Ok(if head.starts_with(b"!<arch>\n") {
        Some(CarriedInput::Archive)
    } else if head.starts_with(b"\x7fELF") && head.get(16..18) == Some(&OBJECT_TYPE) {
        Some(CarriedInput::Object)
    } else {
        None
    })
}

/// The files among `inputs` that a static library leaves to whoever links it.
pub fn inputs_left_to_the_linker<'a>(
    inputs: impl Iterator<Item = &'a PathBuf>,
) -> BackendResult<Vec<PathBuf>> {
    let mut left = Vec::new();
    for path in inputs {
        if carried_input(path)?.is_none() && !left.contains(path) {
            left.push(path.clone());
        }
    }
    Ok(left)
}

/// The archives a `lib<name>.a` file stands for: itself, or the ones named by a
/// linker script installed in its place.
fn archive_files(path: &Path) -> Option<Vec<PathBuf>> {
    let bytes = fs::read(path).ok()?;
    if bytes.starts_with(b"!<arch>\n") || bytes.starts_with(b"!<thin>\n") {
        return Some(vec![path.to_path_buf()]);
    }
    let script = String::from_utf8(bytes).ok()?;
    let base = path.parent()?;
    let members: Vec<PathBuf> = script
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ','))
        .filter(|word| word.ends_with(".a"))
        .map(|word| base.join(word))
        .collect();
    (!members.is_empty() && members.iter().all(|member| member.is_file())).then_some(members)
}

/// Writes `output` from the members of `archives`, then `objects` and `providers`.
///
/// An `ar` script cannot quote a path, so the inputs are linked into
/// `bundle_dir` and named relative to it.
fn bundle_archives(
    ar_bin: &str,
    bundle_dir: &Path,
    archives: &[PathBuf],
    objects: &[&Path],
    providers: &[PathBuf],
    output: &Path,
) -> std::io::Result<std::process::Output> {
    let _ = fs::remove_dir_all(bundle_dir);
    fs::create_dir_all(bundle_dir)?;
    let mut script = String::from("CREATE bundle.a\n");
    for (index, archive) in archives.iter().enumerate() {
        let name = format!("input{index}.a");
        link_or_copy(archive, &bundle_dir.join(&name))?;
        script.push_str(&format!("ADDLIB {name}\n"));
    }
    for object in objects {
        let name = object.file_name().unwrap_or_default();
        link_or_copy(object, &bundle_dir.join(name))?;
        script.push_str(&format!("ADDMOD {}\n", name.to_string_lossy()));
    }
    for (index, provider) in providers.iter().enumerate() {
        let name = format!("provider{index}.o");
        link_or_copy(provider, &bundle_dir.join(&name))?;
        script.push_str(&format!("ADDMOD {name}\n"));
    }
    script.push_str("SAVE\nEND\n");

    let mut child = Command::new(ar_bin)
        .arg("-M")
        .current_dir(bundle_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(script.as_bytes())?;
    }
    let result = child.wait_with_output()?;
    if result.status.success() {
        fs::copy(bundle_dir.join("bundle.a"), output)?;
    }
    Ok(result)
}

fn link_or_copy(from: &Path, to: &Path) -> std::io::Result<()> {
    let from = fs::canonicalize(from)?;
    #[cfg(unix)]
    return std::os::unix::fs::symlink(from, to);
    #[cfg(not(unix))]
    return fs::copy(from, to).map(|_| ());
}

/// Where the C driver finds a library file on its own search path.
fn compiler_library_path(file_name: &str, target: &ResolvedTarget) -> Option<PathBuf> {
    let output = driver_command(&c_driver(target).ok()?)
        .arg(format!("-print-file-name={file_name}"))
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    (path.is_absolute() && path.is_file()).then_some(path)
}

fn env_tool(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// A command for a C compiler named by its path, or by a program and arguments.
fn driver_command(driver: &str) -> Command {
    let mut words = driver.split_whitespace();
    match words.next() {
        Some(program) if !Path::new(driver).is_file() => {
            let mut command = Command::new(program);
            command.args(words);
            command
        }
        _ => Command::new(driver),
    }
}

/// The C compiler that links for a target.
///
/// `CC_<target>` names it for any target, with arguments if it needs some. The host's own is `CC` or `cc`, and
/// another target's is found on the path by its customary names.
fn c_driver(target: &ResolvedTarget) -> BackendResult<String> {
    let triple = target.rust_target_triple();
    let key = format!("CC_{}", triple.replace('-', "_"));
    if let Some(driver) = env_tool(&key) {
        return Ok(driver);
    }
    if target.runs_on_host().unwrap_or(false) {
        return Ok(env_tool("CC").unwrap_or_else(|| "cc".to_string()));
    }
    // Compilers leave the extensions out of the name of RISC-V.
    let long = triple.replacen("riscv64gc", "riscv64", 1);
    let short = long.replacen("-unknown", "", 1);
    let wrapper = "musl-gcc".to_string();
    if short == format!("{}-linux-musl", std::env::consts::ARCH) && program_on_path(&wrapper) {
        return Ok(wrapper);
    }
    [
        format!("{short}-gcc"),
        format!("{long}-gcc"),
        format!("{short}-cc"),
        format!("{long}-cc"),
    ]
    .into_iter()
    .find(|name| program_on_path(name))
    .ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "no C compiler for '{triple}' was found; install '{short}-gcc' or set {key} to one"
            ),
        )
    })
}

/// What a reader needs when the C compiler that links for a reason could not be
/// started.
fn missing_c_driver(
    target: &ResolvedTarget,
    cc: &str,
    reason: &str,
    error: &std::io::Error,
) -> String {
    let triple = target.rust_target_triple();
    let own = format!("CC_{}", triple.replace('-', "_"));
    let way_out = if target.runs_on_host().unwrap_or(false) {
        format!("install 'cc', or set CC to one, or {own} for this target alone")
    } else {
        format!("set {own} to one")
    };
    format!(
        "no C compiler for '{triple}' was found: '{cc}' did not start ({error}); \
         the program is linked with one because {reason}, so {way_out}"
    )
}

pub fn link_direct_dev_binary(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
    plan: &DirectEligibilityPlan,
    object_bytes: &[u8],
) -> BackendResult<BackendArtifact> {
    let paths = crate::BackendBuildPaths::prepare(output_root)?;
    let direct_dir = PathBuf::from(&paths.build_root).join("direct");
    let seq = LINK_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = direct_dir.join(format!("stage_{}.{seq}", std::process::id()));
    let mut created = false;
    let mut last_err = None;
    for _ in 0..4 {
        match fs::create_dir_all(&stage_dir) {
            Ok(()) => {
                created = true;
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                last_err = Some(error);
            }
            Err(error) => {
                last_err = Some(error);
                break;
            }
        }
    }
    if !created {
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to create direct stage dir '{}': {}",
                stage_dir.display(),
                last_err.expect("creation error")
            ),
        ));
    }
    let obj_path = stage_dir.join("fol_direct.o");
    let result = link_direct_dev_binary_inner(
        session,
        config,
        &paths,
        &direct_dir,
        &obj_path,
        seq,
        plan,
        object_bytes,
    );

    if !config.keep_build_dir {
        let _ = fs::remove_file(&obj_path);
        let _ = fs::remove_dir(&stage_dir);
        let _ = fs::remove_dir(&direct_dir);
    }

    result
}

#[allow(clippy::too_many_arguments)]
fn link_direct_dev_binary_inner(
    session: &BackendSession,
    config: &BackendConfig,
    paths: &crate::BackendBuildPaths,
    direct_dir: &Path,
    obj_path: &Path,
    seq: u64,
    plan: &DirectEligibilityPlan,
    object_bytes: &[u8],
) -> BackendResult<BackendArtifact> {
    let product_kind = config.product_kind();
    let package_name = &crate::identity::product_name(session.workspace(), object_bytes);
    let output_name = product_kind.output_file_name(package_name, &config.machine_target);
    let target_dir = config.machine_target.rust_target_directory_name();
    let final_binary_dir = PathBuf::from(&paths.bin_root).join(target_dir);
    fs::create_dir_all(&final_binary_dir).map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to create target-scoped binary dir '{}': {error}",
                final_binary_dir.display()
            ),
        )
    })?;
    let final_binary = final_binary_dir.join(&output_name);
    let staged_binary =
        final_binary_dir.join(format!(".{output_name}.stage.{}.{seq}", std::process::id()));

    fs::write(obj_path, object_bytes).map_err(|error| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!(
                "failed to write direct object '{}': {error}",
                obj_path.display()
            ),
        )
    })?;

    let asm_objects = assemble_standalone_asm_objects(session, config, paths, plan, seq)?;
    let sanitizer_flag = crate::config::sanitizer_driver_flag(config)?;
    // Libraries share the allocator of the C programs that link them.
    let is_windows = config.machine_target.os() == fol_types::TargetOs::Windows;
    let c_heap = sanitizer_flag.is_some()
        || !is_windows
            && matches!(
                product_kind,
                BackendProductKind::StaticLibrary
                    | BackendProductKind::SharedLibrary
                    | BackendProductKind::Object
            );

    if product_kind == BackendProductKind::Object {
        crate::progress::notify(crate::BackendProgressEvent::CompileAndLink {
            product: "object",
            target: config.machine_target.rust_target_triple().to_string(),
        });
        let runtime = if plan.needs_runtime_archive {
            Some(cached_runtime_archive(
                paths,
                &config.machine_target,
                c_heap,
            )?)
        } else {
            None
        };
        let published = merge_object(
            &config.machine_target,
            obj_path,
            &asm_objects,
            runtime.as_deref(),
            &staged_binary,
        )
        .and_then(|()| {
            fs::rename(&staged_binary, &final_binary).map_err(|error| {
                BackendError::new(
                    BackendErrorKind::BuildFailure,
                    format!(
                        "failed to publish direct object '{}': {error}",
                        final_binary.display()
                    ),
                )
            })
        });
        if let Err(error) = published {
            let _ = fs::remove_file(&staged_binary);
            return Err(error);
        }
        return Ok(BackendArtifact::CompiledBinary {
            build_dir: config
                .keep_build_dir
                .then(|| direct_dir.display().to_string()),
            binary_path: final_binary.display().to_string(),
        });
    }

    if product_kind == BackendProductKind::StaticLibrary {
        let runtime_static_archive = if plan.needs_runtime_archive {
            Some(cached_runtime_archive(
                paths,
                &config.machine_target,
                c_heap,
            )?)
        } else {
            None
        };
        crate::progress::notify(crate::BackendProgressEvent::CompileAndLink {
            product: "staticlib",
            target: config.machine_target.rust_target_triple().to_string(),
        });
        let _ = fs::remove_file(&staged_binary);
        let ar_bin = resolve_archiver(&config.machine_target);
        let mut bundled_archives: Vec<PathBuf> = runtime_static_archive.into_iter().collect();
        if let Some(link_plan) = &config.native_link_plan {
            bundled_archives.extend(static_system_archives(link_plan, &config.machine_target)?);
        }
        let (provider_archives, provider_objects) = bundled_providers(config)?;
        bundled_archives.extend(provider_archives);
        let output = if !bundled_archives.is_empty() || !provider_objects.is_empty() {
            let objects: Vec<&Path> = std::iter::once(obj_path)
                .chain(asm_objects.iter().map(PathBuf::as_path))
                .collect();
            let bundle_dir =
                obj_path.with_file_name(format!("bundle.{}.{seq}", std::process::id()));
            let bundled = bundle_archives(
                &ar_bin,
                &bundle_dir,
                &bundled_archives,
                &objects,
                &provider_objects,
                &staged_binary,
            );
            let _ = fs::remove_dir_all(&bundle_dir);
            bundled.map_err(|error| {
                let _ = fs::remove_file(&staged_binary);
                BackendError::new(
                    BackendErrorKind::BuildFailure,
                    format!("failed to run '{ar_bin} -M' for direct static archive: {error}"),
                )
            })?
        } else {
            let mut cmd = Command::new(&ar_bin);
            cmd.arg("rcs").arg(&staged_binary).arg(obj_path);
            for asm_obj in asm_objects {
                cmd.arg(asm_obj);
            }
            cmd.output().map_err(|error| {
                let _ = fs::remove_file(&staged_binary);
                BackendError::new(
                    BackendErrorKind::BuildFailure,
                    format!("failed to launch '{ar_bin}' for direct static archive: {error}"),
                )
            })?
        };
        if !output.status.success() {
            let _ = fs::remove_file(&staged_binary);
            return Err(BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "archiving with '{ar_bin}' failed:\nstdout:\n{}\nstderr:\n{}",
                    String::from_utf8_lossy(&output.stdout).trim(),
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            ));
        }
        if let Err(error) = normalize_ar_archive_determinism(&staged_binary) {
            let _ = fs::remove_file(&staged_binary);
            return Err(error);
        }
        fs::rename(&staged_binary, &final_binary).map_err(|error| {
            let _ = fs::remove_file(&staged_binary);
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "failed to publish direct static library '{}' as '{}': {error}",
                    staged_binary.display(),
                    final_binary.display()
                ),
            )
        })?;
        return Ok(BackendArtifact::CompiledBinary {
            build_dir: config
                .keep_build_dir
                .then(|| direct_dir.display().to_string()),
            binary_path: final_binary.display().to_string(),
        });
    }

    let runtime_archive = if plan.needs_runtime_archive || is_windows {
        Some(cached_runtime_archive(
            paths,
            &config.machine_target,
            c_heap,
        )?)
    } else {
        None
    };

    let product_label = match product_kind {
        BackendProductKind::SharedLibrary => "sharedlib",
        _ => "executable",
    };
    crate::progress::notify(crate::BackendProgressEvent::CompileAndLink {
        product: product_label,
        target: config.machine_target.rust_target_triple().to_string(),
    });

    let linked = match needs_driver(config) {
        Some(reason) if is_windows => {
            let message = format!("a Windows program cannot be linked: {reason}");
            return Err(BackendError::new(BackendErrorKind::Unsupported, message));
        }
        Some(reason) => Err(reason.to_string()),
        None if is_windows => link_for_windows(
            config,
            obj_path,
            &asm_objects,
            runtime_archive.as_deref(),
            &staged_binary,
            &import_library_of(&final_binary),
        ),
        None => link_program(
            obj_path,
            &asm_objects,
            runtime_archive.as_deref(),
            &staged_binary,
            &config.machine_target,
        ),
    };
    if let Err(reason) = linked {
        if is_windows {
            let message = format!("a Windows program cannot be linked: {reason}");
            return Err(BackendError::new(BackendErrorKind::BuildFailure, message));
        }
        link_with_driver(
            config,
            direct_dir,
            obj_path,
            &asm_objects,
            runtime_archive.as_deref(),
            &staged_binary,
            &reason,
        )?;
    }

    fs::rename(&staged_binary, &final_binary).map_err(|error| {
        let _ = fs::remove_file(&staged_binary);
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to publish direct artifact '{}' as '{}': {error}",
                staged_binary.display(),
                final_binary.display()
            ),
        )
    })?;

    Ok(BackendArtifact::CompiledBinary {
        build_dir: config
            .keep_build_dir
            .then(|| direct_dir.display().to_string()),
        binary_path: final_binary.display().to_string(),
    })
}

/// Why a program cannot be linked here, if a C compiler has to link it.
///
/// `CC_<target>` or `FOL_LINKER` asks for that compiler.
pub fn needs_driver(config: &BackendConfig) -> Option<&'static str> {
    let target = &config.machine_target;
    let key = format!("CC_{}", target.rust_target_triple().replace('-', "_"));
    let has_libraries = config
        .native_link_plan
        .as_ref()
        .is_some_and(|plan| !plan.atoms.is_empty());
    // Programs for the glibc of another processor need nothing of that system here.
    let triple = target.rust_target_triple();
    let is_own = target.os() == fol_types::TargetOs::Windows
        || match triple {
            "x86_64-unknown-linux-gnu" => target.runs_on_host().unwrap_or(false),
            "aarch64-unknown-linux-gnu" | "riscv64gc-unknown-linux-gnu" => true,
            _ => false,
        };
    let is_shared = config.product_kind() == BackendProductKind::SharedLibrary;
    if is_shared && target.os() != fol_types::TargetOs::Windows {
        Some("it is a shared library")
    } else if has_libraries || config.linked_imports.is_some() {
        Some("it uses C libraries")
    } else if !is_own {
        Some("it is for another system")
    } else if !matches!(crate::config::sanitizer_driver_flag(config), Ok(None)) {
        Some("it has a sanitizer")
    } else {
        let asked = env_tool(&key).or_else(|| env_tool("FOL_LINKER"));
        asked.map(|_| "the environment asks for one")
    }
}

/// What the linker knows about the processor of a target.
fn machine_of(
    target: &fol_types::ResolvedTarget,
) -> Result<&'static super::hosted::machine::Machine, String> {
    use super::hosted::machine::{AARCH64, RISCV64, X86_64};
    match target.arch() {
        fol_types::TargetArch::X86_64 => Ok(&X86_64),
        fol_types::TargetArch::Aarch64 => Ok(&AARCH64),
        fol_types::TargetArch::Riscv64Gc => Ok(&RISCV64),
        other => Err(format!("{other:?} programs need another linker")),
    }
}

/// Where the library lies that programs for Windows are linked with to use a
/// shared one.
pub fn import_library_of(library: &Path) -> PathBuf {
    library.with_extension("lib")
}

/// Links a program or a shared library for Windows.
fn link_for_windows(
    config: &BackendConfig,
    object: &Path,
    assembly: &[PathBuf],
    runtime: Option<&Path>,
    output: &Path,
    import_library: &Path,
) -> Result<(), String> {
    let assembly = assembly.iter().map(PathBuf::as_path);
    let objects = std::iter::once(object).chain(assembly).map(read_input);
    let objects = objects.collect::<Result<Vec<_>, _>>()?;
    let runtime = runtime.ok_or("the runtime is missing")?;
    let runtime = read_input(runtime)?;
    let write = |path: &Path, bytes: &[u8]| {
        super::hosted::write_program(path, bytes)
            .map_err(|error| format!("'{}' cannot be written: {error}", path.display()))
    };
    let plan = config.artifact_plan.as_ref();
    match plan.filter(|_| config.product_kind() == BackendProductKind::SharedLibrary) {
        Some(plan) => {
            let name = plan.primary_output_file_name();
            let (library, imports) =
                super::hosted::link_library_for_windows(&objects, &runtime, &name)?;
            write(import_library, &imports)?;
            write(output, &library)
        }
        None => write(
            output,
            &super::hosted::link_for_windows(&objects, &runtime)?,
        ),
    }
}

fn read_input(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|error| format!("'{}' cannot be read: {error}", path.display()))
}

/// Links a program here. The reason of a failure is one for a full linker.
fn link_program(
    object: &Path,
    assembly: &[PathBuf],
    runtime: Option<&Path>,
    output: &Path,
    target: &fol_types::ResolvedTarget,
) -> Result<(), String> {
    let assembly = assembly.iter().map(PathBuf::as_path);
    let objects = std::iter::once(object).chain(assembly).map(read_input);
    let runtime = runtime.map(read_input).transpose()?;
    let objects = objects.collect::<Result<Vec<_>, _>>()?;
    let program = super::hosted::link(&objects, runtime.as_deref(), machine_of(target)?)?;
    super::hosted::write_program(output, &program)
        .map_err(|error| format!("'{}' cannot be written: {error}", output.display()))
}

/// Links with a C compiler, for a reason that a message about a missing one
/// tells.
fn link_with_driver(
    config: &BackendConfig,
    direct_dir: &Path,
    obj_path: &Path,
    asm_objects: &[PathBuf],
    runtime_archive: Option<&Path>,
    staged_binary: &Path,
    reason: &str,
) -> BackendResult<()> {
    let product_kind = config.product_kind();
    let sanitizer_flag = crate::config::sanitizer_driver_flag(config)?;
    let cc = c_driver(&config.machine_target)?;
    let mut cmd = driver_command(&cc);
    if config.machine_target.runs_on_host().unwrap_or(false) {
        if let Some(flag) = preferred_cc_fast_linker_flag() {
            cmd.arg(flag);
        }
    }
    if product_kind == BackendProductKind::SharedLibrary {
        cmd.arg("-shared");
    }
    if let Some(flag) = sanitizer_flag {
        cmd.arg(flag);
    }
    cmd.arg("-o").arg(staged_binary).arg(obj_path);
    for asm_obj in asm_objects {
        cmd.arg(asm_obj);
    }
    // A shared library the product never calls does not become a load dependency.
    // The linker searches the group until no library in it adds a new reference.
    cmd.args(["-Wl,--as-needed", "-Wl,--start-group"]);
    if let Some(link_plan) = &config.native_link_plan {
        cmd.args(native_link_plan_to_cc_args(link_plan, product_kind));
    }
    if let Some(linked) = &config.linked_imports {
        let mut inputs = linked.link_inputs().peekable();
        if inputs.peek().is_some() {
            // Providers follow every input that may reference them. The toolchain's
            // own libc precedes them, so a libc among their recorded dependencies
            // is linked only when something still needs it.
            cmd.args(["-Wl,--push-state,--as-needed", "-lc"]);
            cmd.args(inputs);
            cmd.arg("-Wl,--pop-state");
        }
    }
    cmd.arg("-Wl,--end-group");
    if let Some(archive) = &runtime_archive {
        cmd.arg(archive);
        if product_kind == BackendProductKind::SharedLibrary {
            // Exiting threads call into the runtime, so the library stays loaded.
            cmd.args(["-Wl,--exclude-libs,ALL", "-Wl,-z,nodelete"]);
        }
        cmd.args(["-lpthread", "-ldl", "-lm"]);
    } else if product_kind == BackendProductKind::SharedLibrary {
        cmd.arg("-lpthread");
    }

    let output = cmd.output().map_err(|error| {
        let _ = fs::remove_file(staged_binary);
        BackendError::new(
            BackendErrorKind::BuildFailure,
            missing_c_driver(&config.machine_target, &cc, reason, &error),
        )
    })?;

    if !output.status.success() {
        let _ = fs::remove_file(staged_binary);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let summary = crate::link_failure::summarize(&stderr).unwrap_or_else(|| {
            let reason = crate::link_failure::first_error(&stderr)
                .map_or_else(|| output.status.to_string(), str::to_string);
            format!("linking with '{cc}' failed: {reason}")
        });
        let recorded = crate::link_failure::record_output(
            &direct_dir.join("link-error.log"),
            &stdout,
            &stderr,
        );
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            format!("{summary}{recorded}"),
        ));
    }
    Ok(())
}

/// Compiles a C11 driver and links it with an object and the runtime into a
/// program inside `directory`.
pub(super) fn link_c_driver(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
    object_bytes: &[u8],
    driver: &str,
    directory: &Path,
) -> BackendResult<PathBuf> {
    let failure = |detail: String| BackendError::new(BackendErrorKind::BuildFailure, detail);
    let target = &config.machine_target;
    let cc = c_driver(target)?;
    let missing = |error| failure(missing_c_driver(target, &cc, "it contains C code", &error));
    driver_command(&cc)
        .arg("--version")
        .output()
        .map_err(missing)?;

    let [object, source, program] = ["routines.o", "driver.c", "driver"].map(|n| directory.join(n));
    for (path, bytes) in [(&object, object_bytes), (&source, driver.as_bytes())] {
        fs::write(path, bytes)
            .map_err(|error| failure(format!("failed to write '{}': {error}", path.display())))?;
    }
    let below = |name: &str| directory.join(name).display().to_string();
    let paths = crate::BackendBuildPaths {
        output_root: directory.display().to_string(),
        build_root: below("build"),
        bin_root: below("bin"),
        runtime_root: below("runtime"),
    };
    let assembly = assemble_standalone_asm_objects(session, config, &paths, plan, 0)?;
    let runtime = cached_runtime_archive(&paths, target, false)?;

    let mut command = driver_command(&cc);
    if target.runs_on_host().unwrap_or(false) {
        command.args(preferred_cc_fast_linker_flag());
    }
    let output = command
        .args(["-std=c11", "-ffreestanding", "-O1", "-o"])
        .args([&program, &source, &object])
        .args(assembly)
        .arg(runtime)
        .args(["-lpthread", "-ldl", "-lm"])
        .output()
        .map_err(missing)?;
    if !output.status.success() {
        return Err(failure(format!(
            "compiling the driver via '{cc}' failed:\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(program)
}

pub(super) fn normalize_ar_archive_determinism(path: &Path) -> BackendResult<()> {
    let mut bytes = fs::read(path).map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to read static archive '{}': {error}",
                path.display()
            ),
        )
    })?;
    if !normalize_ar_bytes_in_place(&mut bytes) {
        return Ok(());
    }
    fs::write(path, &bytes).map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to write deterministic archive '{}': {error}",
                path.display()
            ),
        )
    })
}

fn normalize_ar_bytes_in_place(bytes: &mut [u8]) -> bool {
    if bytes.len() < 8 || &bytes[..8] != b"!<arch>\n" {
        return false;
    }
    let mut pos = 8usize;
    while let Some(header_end) = pos.checked_add(60) {
        if header_end > bytes.len() || &bytes[pos + 58..header_end] != b"`\n" {
            break;
        }
        let size_str = std::str::from_utf8(&bytes[pos + 48..pos + 58])
            .ok()
            .map(str::trim)
            .unwrap_or("");
        let Ok(member_size) = size_str.parse::<usize>() else {
            break;
        };
        let Some(payload_end) = header_end.checked_add(member_size) else {
            break;
        };
        if payload_end > bytes.len() {
            break;
        }
        let name = &bytes[pos..pos + 16];
        if name == b"//              " {
            // Preserve GNU extended-filename table header spaces untouched.
        } else if name == b"/               " || name == b"/SYM64/         " {
            bytes[pos + 16..pos + 28].copy_from_slice(b"0           ");
            bytes[pos + 28..pos + 34].copy_from_slice(b"0     ");
            bytes[pos + 34..pos + 40].copy_from_slice(b"0     ");
        } else {
            bytes[pos + 16..pos + 28].copy_from_slice(b"0           ");
            bytes[pos + 28..pos + 34].copy_from_slice(b"0     ");
            bytes[pos + 34..pos + 40].copy_from_slice(b"0     ");
            bytes[pos + 40..pos + 48].copy_from_slice(b"644     ");
        }
        let Some(next) = payload_end.checked_add(member_size & 1) else {
            break;
        };
        pos = next;
    }
    true
}

fn assemble_standalone_asm_objects(
    session: &BackendSession,
    config: &BackendConfig,
    paths: &crate::BackendBuildPaths,
    plan: &DirectEligibilityPlan,
    seq: u64,
) -> BackendResult<Vec<PathBuf>> {
    let workspace = plan
        .monomorphized_workspace
        .as_ref()
        .unwrap_or_else(|| session.workspace());
    let mut external_files = BTreeSet::new();

    if let Some(artifact_plan) = &config.artifact_plan {
        let pkg_root = Path::new(&workspace.entry_package().identity.canonical_root);
        for rel in &artifact_plan.native_attachments.asm_sources {
            let p = Path::new(rel);
            let full = if p.is_absolute() {
                p.to_path_buf()
            } else {
                pkg_root.join(p)
            };
            external_files.insert(fs::canonicalize(&full).unwrap_or(full));
        }
    }

    for pkg in workspace.packages() {
        for (rid, routine) in &pkg.routine_decls {
            if !plan.reachable_routines.contains(rid) {
                continue;
            }
            if let Some(ext_path) = routine
                .asm_spec
                .as_ref()
                .and_then(|spec| spec.external_file.as_deref())
            {
                let full = PathBuf::from(ext_path);
                external_files.insert(fs::canonicalize(&full).unwrap_or(full));
            }
        }
    }

    if external_files.is_empty() {
        return Ok(Vec::new());
    }

    let asm_dir = PathBuf::from(&paths.build_root).join("asm");
    fs::create_dir_all(&asm_dir).map_err(|error| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!(
                "failed to create direct asm dir '{}': {error}",
                asm_dir.display()
            ),
        )
    })?;

    let mut emitted = Vec::with_capacity(external_files.len());
    for (idx, asm_path) in external_files.into_iter().enumerate() {
        let src = fs::read_to_string(&asm_path).map_err(|error| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!(
                    "failed to read .asm module '{}': {error}",
                    asm_path.display()
                ),
            )
        })?;
        let calls_linux = |line: &str| line.split("//").next().unwrap_or(line).trim() == "syscall";
        if config.machine_target.os() == fol_types::TargetOs::Windows
            && src.lines().any(calls_linux)
        {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!(
                    "'{}' calls the Linux kernel, which a Windows program cannot",
                    asm_path.display()
                ),
            ));
        }
        let target_spec = match config.machine_target.arch() {
            fol_types::TargetArch::X86_64 => TargetSpec::X86_64_LINUX_ELF,
            fol_types::TargetArch::Aarch64 => TargetSpec::AARCH64_LINUX_ELF,
            fol_types::TargetArch::Riscv64Gc => TargetSpec::RISCV64_ELF,
            other => {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    format!("standalone .asm assembly is unsupported for {:?}", other),
                ));
            }
        };
        let object = match target_spec {
            TargetSpec::X86_64_LINUX_ELF => super::x86_64::assemble_file(&src),
            _ => asma::assemble_source_to_object(&src, target_spec),
        };
        let obj_bytes = object.map_err(|e| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!("failed to assemble '{}': {e}", asm_path.display()),
            )
        })?;
        let digest = asma::content_digest_hex(&obj_bytes);
        let obj_path = asm_dir.join(format!("fol_asm_mod_{}.o", &digest[..16]));
        if !obj_path.exists() {
            let tmp = asm_dir.join(format!(
                ".fol_asm_mod_{}.tmp.{}.{seq}.{idx}",
                &digest[..16],
                std::process::id()
            ));
            fs::write(&tmp, &obj_bytes).map_err(|error| {
                let _ = fs::remove_file(&tmp);
                BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    format!(
                        "failed to write direct asm object '{}': {error}",
                        obj_path.display()
                    ),
                )
            })?;
            if let Err(error) = fs::rename(&tmp, &obj_path) {
                let _ = fs::remove_file(&tmp);
                if !obj_path.is_file() {
                    return Err(BackendError::new(
                        BackendErrorKind::EmissionFailure,
                        format!(
                            "failed to publish direct asm object '{}': {error}",
                            obj_path.display()
                        ),
                    ));
                }
            }
        }
        emitted.push(obj_path);
    }

    Ok(emitted)
}

/// Writes one object with the code of the program, of its assembly files and of
/// the runtime members they use, exporting the names of the program alone.
fn merge_object(
    target: &ResolvedTarget,
    object: &Path,
    assembly: &[PathBuf],
    runtime: Option<&Path>,
    output: &Path,
) -> BackendResult<()> {
    let failure = |detail: String| BackendError::new(BackendErrorKind::BuildFailure, detail);
    if assembly.is_empty() && runtime.is_none() {
        return fs::copy(object, output)
            .map(|_| ())
            .map_err(|error| failure(format!("failed to write direct object: {error}")));
    }
    let run = |command: &mut Command| {
        let shown = command.get_program().to_string_lossy().into_owned();
        let output = command
            .output()
            .map_err(|error| failure(format!("failed to launch '{shown}': {error}")))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(failure(format!(
            "merging the object via '{shown}' failed:\n{}",
            stderr.trim()
        )))
    };
    run(driver_command(&c_driver(target)?)
        .args(["-r", "-nostdlib", "-o"])
        .arg(output)
        .arg(object)
        .args(assembly)
        .args(runtime))?;

    let mut localize = Command::new(resolve_binary_tool(target, "objcopy"));
    for input in std::iter::once(object).chain(assembly.iter().map(PathBuf::as_path)) {
        let bytes = fs::read(input)
            .map_err(|error| failure(format!("failed to read '{}': {error}", input.display())))?;
        let decoded = asma::object::read_object(&bytes)
            .map_err(|error| failure(format!("failed to read '{}': {error}", input.display())))?;
        for symbol in decoded.symbols.iter().filter(|symbol| symbol.is_global) {
            localize.arg(format!("--keep-global-symbol={}", symbol.name));
        }
    }
    run(localize.arg(output))
}

/// The archiver for a target's objects.
pub(super) fn resolve_archiver(target: &ResolvedTarget) -> String {
    resolve_binary_tool(target, "ar")
}

/// A tool of the binutils for a target, such as `ar`: `AR_<target>`, then `AR`
/// for the host, then the one beside the C compiler, then the usual names.
fn resolve_binary_tool(target: &ResolvedTarget, tool: &str) -> String {
    let upper = tool.to_uppercase();
    let triple = target.rust_target_triple().replace('-', "_");
    if let Some(named) = env_tool(&format!("{upper}_{triple}")) {
        return named;
    }
    let llvm = format!("llvm-{tool}");
    if target.runs_on_host().unwrap_or(false) {
        if let Some(named) = env_tool(&upper) {
            return named;
        }
    } else {
        let beside = c_driver(target).ok().and_then(|driver| {
            let program = driver_command(&driver).get_program().to_str()?.to_string();
            let prefix = program
                .strip_suffix("gcc")
                .or_else(|| program.strip_suffix("cc"))?;
            Some(format!("{prefix}{tool}"))
        });
        if let Some(named) =
            beside.filter(|name| Path::new(name).is_file() || program_on_path(name))
        {
            return named;
        }
        if program_on_path(&llvm) {
            return llvm;
        }
    }
    if program_on_path(tool) {
        tool.to_string()
    } else {
        llvm
    }
}

fn program_on_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(name).is_file())
}

fn preferred_cc_fast_linker_flag() -> Option<String> {
    if let Ok(explicit) = std::env::var("FOL_LINKER") {
        let trimmed = explicit.trim();
        if trimmed.is_empty() || trimmed == "default" {
            return None;
        }
        return Some(format!("-fuse-ld={trimmed}"));
    }
    static DETECTED: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    let detected = *DETECTED.get_or_init(|| {
        if program_on_path("mold") {
            Some("mold")
        } else if program_on_path("ld.lld") {
            Some("lld")
        } else {
            None
        }
    });
    detected.map(|linker| format!("-fuse-ld={linker}"))
}

/// Sets ELF64 `STV_DEFAULT` visibility on global symbols listed in `public_symbols`.
pub fn patch_elf64_symbol_visibility(
    obj_bytes: &mut [u8],
    public_symbols: &BTreeSet<String>,
) -> BackendResult<()> {
    const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
    const ELFCLASS64: u8 = 2;
    const ELFDATA2LSB: u8 = 1;
    const SHT_SYMTAB: u32 = 2;
    const SHT_STRTAB: u32 = 3;
    const STB_GLOBAL: u8 = 1;
    const SYM_ENTSIZE: usize = 24;
    const SHDR_MIN_SIZE: usize = 64;

    if obj_bytes.len() < SHDR_MIN_SIZE
        || obj_bytes[0..4] != ELF_MAGIC
        || obj_bytes[4] != ELFCLASS64
        || obj_bytes[5] != ELFDATA2LSB
    {
        return Err(BackendError::new(
            BackendErrorKind::EmissionFailure,
            "hiding symbols requires a valid little-endian ELF64 object",
        ));
    }

    if public_symbols.is_empty() {
        return Ok(());
    }

    let read_u16 = |buf: &[u8], off: usize| -> u16 { u16::from_le_bytes([buf[off], buf[off + 1]]) };
    let read_u32 = |buf: &[u8], off: usize| -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    };
    let read_u64 = |buf: &[u8], off: usize| -> u64 {
        u64::from_le_bytes([
            buf[off],
            buf[off + 1],
            buf[off + 2],
            buf[off + 3],
            buf[off + 4],
            buf[off + 5],
            buf[off + 6],
            buf[off + 7],
        ])
    };

    let e_shoff = usize::try_from(read_u64(obj_bytes, 40)).map_err(|_| {
        BackendError::new(BackendErrorKind::EmissionFailure, "ELF64 e_shoff overflow")
    })?;
    let e_shentsize = usize::from(read_u16(obj_bytes, 58));
    let e_shnum = usize::from(read_u16(obj_bytes, 60));

    if e_shoff == 0 || e_shnum == 0 || e_shentsize < SHDR_MIN_SIZE {
        return Err(BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 object has no valid section header table",
        ));
    }
    let sh_table_bytes = e_shnum
        .checked_mul(e_shentsize)
        .and_then(|total| e_shoff.checked_add(total))
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                "ELF64 section table size overflow",
            )
        })?;
    if sh_table_bytes > obj_bytes.len() {
        return Err(BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 section header table extends past object end",
        ));
    }

    let mut symtab_info: Option<(usize, usize, usize)> = None;
    for idx in 0..e_shnum {
        let sh_off = e_shoff + idx * e_shentsize;
        let sh_type = read_u32(obj_bytes, sh_off + 4);
        if sh_type == SHT_SYMTAB {
            let offset = usize::try_from(read_u64(obj_bytes, sh_off + 24)).map_err(|_| {
                BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    "ELF64 symtab offset overflow",
                )
            })?;
            let size = usize::try_from(read_u64(obj_bytes, sh_off + 32)).map_err(|_| {
                BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    "ELF64 symtab size overflow",
                )
            })?;
            let link = read_u32(obj_bytes, sh_off + 40) as usize;
            let entsize = usize::try_from(read_u64(obj_bytes, sh_off + 56)).map_err(|_| {
                BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    "ELF64 symtab entsize overflow",
                )
            })?;
            if entsize != SYM_ENTSIZE || !size.is_multiple_of(SYM_ENTSIZE) {
                return Err(BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    "ELF64 symtab has unexpected entry size",
                ));
            }
            symtab_info = Some((offset, size, link));
            break;
        }
    }

    let (sym_off, sym_size, strtab_idx) = symtab_info.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 object has no SHT_SYMTAB section",
        )
    })?;
    let sym_end = sym_off.checked_add(sym_size).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 symtab end overflow",
        )
    })?;
    if sym_end > obj_bytes.len() {
        return Err(BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 symtab extends past object end",
        ));
    }

    if strtab_idx >= e_shnum {
        return Err(BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 symtab sh_link out of range",
        ));
    }
    let str_sh_off = e_shoff + strtab_idx * e_shentsize;
    if read_u32(obj_bytes, str_sh_off + 4) != SHT_STRTAB {
        return Err(BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 symtab linked section is not SHT_STRTAB",
        ));
    }
    let str_off = usize::try_from(read_u64(obj_bytes, str_sh_off + 24)).map_err(|_| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 strtab offset overflow",
        )
    })?;
    let str_size = usize::try_from(read_u64(obj_bytes, str_sh_off + 32)).map_err(|_| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 strtab size overflow",
        )
    })?;
    let str_end = str_off.checked_add(str_size).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 strtab end overflow",
        )
    })?;
    if str_end > obj_bytes.len() {
        return Err(BackendError::new(
            BackendErrorKind::EmissionFailure,
            "ELF64 strtab extends past object end",
        ));
    }

    let mut matched = BTreeSet::new();
    let count = sym_size / SYM_ENTSIZE;
    for idx in 0..count {
        let ent = sym_off + idx * SYM_ENTSIZE;
        let st_info = obj_bytes[ent + 4];
        if (st_info >> 4) != STB_GLOBAL {
            continue;
        }
        if read_u16(obj_bytes, ent + 6) == 0 {
            continue;
        }
        let st_name = read_u32(obj_bytes, ent) as usize;
        if st_name >= str_size {
            continue;
        }
        let name_start = str_off + st_name;
        let Some(rel_nul) = obj_bytes[name_start..str_end].iter().position(|&b| b == 0) else {
            continue;
        };
        let Ok(name) = std::str::from_utf8(&obj_bytes[name_start..name_start + rel_nul]) else {
            continue;
        };
        if public_symbols.contains(name) {
            matched.insert(name.to_string());
            obj_bytes[ent + 5] &= !0x3;
        }
    }

    if matched.len() != public_symbols.len() {
        let missing: Vec<&str> = public_symbols
            .iter()
            .filter(|sym| !matched.contains(sym.as_str()))
            .map(String::as_str)
            .collect();
        return Err(BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!(
                "ELF64 visibility patch missing exported symbol(s): {}",
                missing.join(", ")
            ),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::normalize_ar_bytes_in_place;

    fn make_ar_member(
        name: &str,
        mtime: &str,
        uid: &str,
        gid: &str,
        mode: &str,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(
            format!(
                "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                name,
                mtime,
                uid,
                gid,
                mode,
                payload.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            out.push(b'\n');
        }
        out
    }

    #[test]
    fn normalize_ar_bytes_handles_symtab_strtab_odd_members_and_truncated_input() {
        let mut archive = b"!<arch>\n".to_vec();
        archive.extend_from_slice(&make_ar_member(
            "/",
            "1700000001",
            "1000",
            "1000",
            "0",
            &[0; 4],
        ));
        archive.extend_from_slice(&make_ar_member("//", "", "", "", "", b"long_name.o/\n"));
        archive.extend_from_slice(&make_ar_member(
            "fol_direct.o/",
            "1700000099",
            "1000",
            "100",
            "100664",
            b"abc",
        ));

        assert!(normalize_ar_bytes_in_place(&mut archive));
        assert_eq!(&archive[8 + 16..8 + 28], b"0           ");
        assert_eq!(&archive[8 + 28..8 + 34], b"0     ");
        assert_eq!(&archive[8 + 34..8 + 40], b"0     ");
        let strtab_off = 8 + 60 + 4;
        assert_eq!(&archive[strtab_off + 16..strtab_off + 48], &[b' '; 32]);
        let obj_off = strtab_off + 60 + 14;
        assert_eq!(&archive[obj_off + 16..obj_off + 28], b"0           ");
        assert_eq!(&archive[obj_off + 28..obj_off + 34], b"0     ");
        assert_eq!(&archive[obj_off + 34..obj_off + 40], b"0     ");
        assert_eq!(&archive[obj_off + 40..obj_off + 48], b"644     ");
        assert_eq!(&archive[obj_off + 60..obj_off + 63], b"abc");

        let mut truncated = b"!<arch>\n".to_vec();
        truncated.extend_from_slice(
            format!(
                "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                "a.o/", "999", "1", "1", "600", 500
            )
            .as_bytes(),
        );
        let snap = truncated.clone();
        assert!(normalize_ar_bytes_in_place(&mut truncated));
        assert_eq!(truncated, snap);
    }
}
