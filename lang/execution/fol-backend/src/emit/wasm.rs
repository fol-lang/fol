use super::freestanding::{run_rustc, write_portable_runtime};
use crate::direct::portable::{io_failure, Staging};
use crate::{BackendArtifact, BackendConfig, BackendError, BackendErrorKind, BackendResult};
use fol_build::{
    artifact::BuildArtifactFolModel,
    option::BuildOptimizeMode,
    plan::{OutputRole, ResolvedArtifactKind},
};
use fol_types::TargetExecution;
use std::{fs, path::Path, process::Command};

pub(crate) const PAGE_BYTES: usize = 65536;
pub(crate) const INITIAL_PAGES: u32 = 4;
pub(crate) const MAX_PAGES: u32 = 512;
pub(crate) const STACK_BYTES: usize = 131072;
pub(crate) const ARENA_WORDS: usize = 3 * 1024 * 1024;
const HEADER: &[u8] = b"\0asm\x01\0\0\0";
pub(crate) const ABI_VERSION: &str = "fol_abi_version";
pub(crate) const DISPATCH: &str = "fol_dispatch";

fn reject(message: impl std::fmt::Display) -> BackendError {
    BackendError::new(
        BackendErrorKind::Unsupported,
        format!("browser Wasm {message}"),
    )
}

pub(crate) fn validate_config(config: &BackendConfig) -> BackendResult<()> {
    let plan = config
        .artifact_plan
        .as_ref()
        .ok_or_else(|| reject("requires a build graph"))?;
    if plan.target != config.machine_target
        || plan.target.execution() != TargetExecution::BrowserWasm
        || plan.board.is_some()
        || plan.kind != ResolvedArtifactKind::Executable
        || plan.fol_model != BuildArtifactFolModel::Core
        || config.fol_model != crate::BackendFolModel::Core
        || !matches!(
            plan.optimize,
            BuildOptimizeMode::Debug | BuildOptimizeMode::ReleaseSafe
        )
        || (plan.optimize == BuildOptimizeMode::Debug)
            != (config.build_profile == crate::BackendBuildProfile::Debug)
    {
        return Err(reject(
            "requires a matching executable, core model and checked profile",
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
            "does not accept native linkage, installation, foreign ABI or sanitizers",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> BackendResult<&'a [u8]> {
        let (head, tail) = self
            .0
            .split_at_checked(count)
            .ok_or_else(|| reject("section truncated"))?;
        self.0 = tail;
        Ok(head)
    }

    fn byte(&mut self) -> BackendResult<u8> {
        Ok(self.take(1)?[0])
    }

    fn uint(&mut self) -> BackendResult<u32> {
        let mut value = 0_u32;
        for shift in [0, 7, 14, 21, 28] {
            let byte = self.byte()?;
            if shift == 28 && byte > 0x0f {
                return Err(reject("has an overflowing section integer"));
            }
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(reject("has an unterminated section integer"))
    }

    fn vector(&mut self) -> BackendResult<&'a [u8]> {
        let count = self.uint()? as usize;
        self.take(count)
    }

    fn end(self) -> BackendResult<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(reject("section has trailing bytes"))
        }
    }
}

fn append_uint(mut value: u32, bytes: &mut Vec<u8>) {
    while value > 0x7f {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn exports(
    section: &[u8],
    signatures: &[(&[u8], &[u8])],
    functions: &[u32],
) -> BackendResult<Vec<u8>> {
    let mut payload = Vec::new();
    append_uint(2, &mut payload);
    let mut reader = Reader(section);
    let mut public = [false; 2];
    let mut internal = [false; 3];
    for _ in 0..reader.uint()? {
        let name = reader.vector()?;
        let kind = reader.byte()?;
        let index = reader.uint()?;
        let contract = if name == ABI_VERSION.as_bytes() {
            Some((0, &[][..], &[0x7f][..]))
        } else if name == DISPATCH.as_bytes() {
            Some((1, &[0x7e; 4][..], &[0x7e][..]))
        } else {
            None
        };
        if let Some((slot, params, returns)) = contract {
            let observed = functions
                .get(index as usize)
                .and_then(|id| signatures.get(*id as usize))
                .copied();
            if kind != 0 || public[slot] || observed != Some((params, returns)) {
                return Err(reject("function export does not match the declared ABI"));
            }
            public[slot] = true;
            append_uint(name.len() as u32, &mut payload);
            payload.extend(name);
            payload.push(kind);
            append_uint(index, &mut payload);
        } else {
            let slot = match (name, kind, index) {
                (b"memory", 2, 0) => 0,
                (b"__data_end", 3, _) => 1,
                (b"__heap_base", 3, _) => 2,
                _ => return Err(reject("unexpected export in linker output")),
            };
            if internal[slot] {
                return Err(reject("duplicate internal export"));
            }
            internal[slot] = true;
        }
    }
    reader.end()?;
    if public != [true; 2] {
        return Err(reject("missing a public ABI function"));
    }
    Ok(payload)
}

pub(crate) fn seal_module(bytes: &[u8]) -> BackendResult<Vec<u8>> {
    let tail = bytes
        .strip_prefix(HEADER)
        .ok_or_else(|| reject("invalid header"))?;
    let mut reader = Reader(tail);
    let mut result = HEADER.to_vec();
    let mut seen = 0u16;
    let mut types = Vec::new();
    let mut functions = Vec::new();
    while !reader.0.is_empty() {
        let start = reader.0;
        let id = reader.byte()?;
        let section = reader.vector()?;
        if id > 12 || (id != 0 && seen & (1 << id) != 0) {
            return Err(reject("duplicate or unsupported standard section"));
        }
        seen |= 1 << id;
        let mut fields = Reader(section);
        match id {
            1 => {
                for _ in 0..fields.uint()? {
                    if fields.byte()? != 0x60 {
                        return Err(reject("unsupported function type encoding"));
                    }
                    types.push((fields.vector()?, fields.vector()?));
                }
                fields.end()?;
            }
            2 => {
                if fields.uint()? != 0 {
                    return Err(reject("must have no imports"));
                }
                fields.end()?;
            }
            3 => {
                for _ in 0..fields.uint()? {
                    let sig = fields.uint()?;
                    if sig as usize >= types.len() {
                        return Err(reject("unbound function type"));
                    }
                    functions.push(sig);
                }
                fields.end()?;
            }
            5 => {
                if fields.uint()? != 1
                    || fields.uint()? != 1
                    || fields.uint()? != INITIAL_PAGES
                    || fields.uint()? != MAX_PAGES
                {
                    return Err(reject(
                        "requires one private unshared memory with declared limits",
                    ));
                }
                fields.end()?;
            }
            7 => {
                let payload = exports(section, &types, &functions)?;
                result.push(id);
                append_uint(payload.len() as u32, &mut result);
                result.extend(payload);
                continue;
            }
            8 => return Err(reject("does not accept an implicit start function")),
            _ => (),
        }
        result.extend(&start[..start.len() - reader.0.len()]);
    }
    let required = (1 << 1) | (1 << 3) | (1 << 5) | (1 << 7) | (1 << 10);
    if seen & required != required {
        return Err(reject("module is missing required sections"));
    }
    Ok(result)
}

pub(super) fn build_module(
    source: &BackendArtifact,
    config: &BackendConfig,
    output_root: &Path,
) -> BackendResult<BackendArtifact> {
    let plan = config
        .artifact_plan
        .as_ref()
        .ok_or_else(|| reject("requires a build graph"))?;
    let module_name = &plan
        .output_for(OutputRole::WasmModule)
        .ok_or_else(|| reject("missing module output role"))?
        .relative_path;
    let abi_name = &plan
        .output_for(OutputRole::WasmAbi)
        .ok_or_else(|| reject("missing ABI output role"))?
        .relative_path;
    if module_name != &format!("{}.wasm", plan.name)
        || abi_name != &format!("{}.wasmabi.json", plan.name)
        || !plan.name.bytes().all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, b'-' | b'_' | b'.')
        })
        || matches!(plan.name.as_str(), "" | "." | "..")
    {
        return Err(reject("requires safe artifact-scoped output names"));
    }
    crate::preflight::ensure_rust_target_toolchain_available(&plan.target)
        .map_err(|error| BackendError::new(BackendErrorKind::BuildFailure, error.to_string()))?;
    let compiler = crate::preflight::freestanding_rustc();
    let mut identity = run_rustc(Command::new(&compiler).arg("-vV"), "Wasm toolchain probe")?;
    identity
        .extend(fol_build::plan::identity::canonical_rendering(plan, &Default::default()).bytes());
    let stage = Staging::new(&output_root.join("fol-backend"), config.keep_build_dir)?;
    let crate_root = super::build::write_generated_crate(&stage.path, source)?;
    let crate_root = crate_root
        .canonicalize()
        .map_err(|e| io_failure("resolve", &crate_root, e))?;
    let BackendArtifact::RustSourceCrate { files, .. } = source else {
        return Err(reject("requires a generated source tree"));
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
            plan.target.as_str(),
            "-Cpanic=abort",
            "-Coverflow-checks=yes",
            "-Ccodegen-units=1",
            if plan.optimize == BuildOptimizeMode::Debug {
                "-Copt-level=0"
            } else {
                "-Copt-level=2"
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
        "Wasm runtime compilation",
    )?;
    run_rustc(
        rustc().args([
            "--crate-name",
            "fol_browser_module",
            "--crate-type",
            "cdylib",
            "--extern",
            "fol_runtime=runtime/libfol_runtime.rlib",
            "-Clink-arg=--stack-first",
            "-Clink-arg=-z",
            &format!("-Clink-arg=stack-size={STACK_BYTES}"),
            &format!(
                "-Clink-arg=--initial-memory={}",
                INITIAL_PAGES as usize * PAGE_BYTES
            ),
            &format!(
                "-Clink-arg=--max-memory={}",
                MAX_PAGES as usize * PAGE_BYTES
            ),
            "src/main.rs",
            "-o",
            "linked.wasm",
        ]),
        "Wasm link",
    )?;
    let linked = crate_root.join("linked.wasm");
    let bytes = fs::read(&linked).map_err(|e| io_failure("read", &linked, e))?;
    let module = seal_module(&bytes)?;
    if seal_module(&module)? != module {
        return Err(reject("public ABI sealing is not idempotent"));
    }
    let abi = format!(
        "{{\n  \"schema_version\": 1,\n  \"abi_version\": 1,\n  \"target\": \"{}\",\n  \"module_sha256\": \"{}\",\n  \"imports\": [],\n  \"exports\": {{\"{ABI_VERSION}\": \"()->i32\", \"{DISPATCH}\": \"(i64,i64,i64,i64)->i64\"}},\n  \"memory\": {{\"exported\": false, \"shared\": false, \"initial_pages\": {INITIAL_PAGES}, \"maximum_pages\": {MAX_PAGES}, \"maximum_arena_words\": {ARENA_WORDS}}},\n  \"panic\": \"trap\"\n}}\n",
        plan.target.as_str(), fol_abi::sha256_hex(&module),
    );
    identity.extend(fol_abi::sha256(&module));
    identity.extend(fol_abi::sha256(abi.as_bytes()));
    let product = crate_root.join("module");
    fs::create_dir(&product).map_err(|e| io_failure("create", &product, e))?;
    fs::write(product.join(module_name), &module).map_err(|e| io_failure("write", &product, e))?;
    fs::write(product.join(abi_name), &abi).map_err(|e| io_failure("write", &product, e))?;
    let public = output_root
        .join("browser")
        .join(plan.target.as_str())
        .join(plan.optimize.as_str())
        .join(&plan.name);
    fs::create_dir_all(&public).map_err(|e| io_failure("create", &public, e))?;
    let published = public.join(fol_abi::sha256_hex(&identity));
    if let Err(error) = fs::rename(&product, &published) {
        if fs::read(published.join(module_name)).ok().as_deref() != Some(module.as_slice())
            || fs::read(published.join(abi_name)).ok().as_deref() != Some(abi.as_bytes())
        {
            return Err(io_failure("publish", &published, error));
        }
    }
    Ok(BackendArtifact::BrowserModule {
        crate_root: crate_root.display().to_string(),
        module_path: published.join(module_name).display().to_string(),
        abi_path: published.join(abi_name).display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(module: &mut Vec<u8>, id: u8, bytes: &[u8]) {
        module.push(id);
        append_uint(bytes.len() as u32, module);
        module.extend(bytes);
    }

    fn example(extra: Option<(&[u8], u8)>, abi_type: u8, max: u32) -> Vec<u8> {
        let mut result = HEADER.to_vec();
        section(
            &mut result,
            1,
            &[
                2, 0x60, 0, 1, abi_type, 0x60, 4, 0x7e, 0x7e, 0x7e, 0x7e, 1, 0x7e,
            ],
        );
        section(&mut result, 3, &[2, 0, 1]);
        let mut limits = vec![1, 1, 4];
        append_uint(max, &mut limits);
        section(&mut result, 5, &limits);
        let mut exports = vec![if extra.is_some() { 3 } else { 2 }];
        for (name, kind, index) in [(ABI_VERSION.as_bytes(), 0, 0), (DISPATCH.as_bytes(), 0, 1)]
            .into_iter()
            .chain(extra.map(|(n, k)| (n, k, 0)))
        {
            append_uint(name.len() as u32, &mut exports);
            exports.extend_from_slice(name);
            exports.extend([kind, index]);
        }
        section(&mut result, 7, &exports);
        section(
            &mut result,
            10,
            &[2, 4, 0, 0x41, 1, 0x0b, 4, 0, 0x20, 0, 0x0b],
        );
        result
    }

    #[test]
    fn wasm_sealer_removes_only_toolchain_memory_and_checks_interface() {
        let clear = example(None, 0x7f, 512);
        assert_eq!(seal_module(&clear).unwrap(), clear);
        let linker_export = example(Some((b"memory", 2)), 0x7f, 512);
        assert_eq!(seal_module(&linker_export).unwrap(), clear);
        assert!(seal_module(&example(Some((b"leaked_function", 0)), 0x7f, 512)).is_err());
        assert!(seal_module(&example(None, 0x7e, 512)).is_err());
        assert!(seal_module(&example(None, 0x7f, 513)).is_err());
        assert!(seal_module(&clear[..clear.len() - 1]).is_err());
        let mut imported = clear[0..8].to_vec();
        section(&mut imported, 2, &[1]);
        imported.extend_from_slice(&clear[8..]);
        assert!(seal_module(&imported).is_err());
    }
}
