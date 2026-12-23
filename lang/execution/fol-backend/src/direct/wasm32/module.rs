//! The limits and public interface of a browser module.

use crate::{BackendConfig, BackendError, BackendErrorKind, BackendResult};
use fol_build::{
    artifact::BuildArtifactFolModel, option::BuildOptimizeMode, plan::ResolvedArtifactKind,
};
use fol_types::TargetExecution;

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

/// Checks that the build plan asks for nothing a browser module cannot have.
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
    if config.abi_exports.is_some()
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

/// Checks a module and leaves only its two public functions exported.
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
