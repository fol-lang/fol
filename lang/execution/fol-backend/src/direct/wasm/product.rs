//! Programs for WebAssembly from workspaces.

use super::graph::{Var, RAX, RCX, RDI, RDX, RSI, RSP};
use super::link::{link, Input, Public};
use super::{Fixed, Kind, Width, Work};
use crate::direct::x86_64::{emission_failure, emit_wasm_module};
use crate::direct::DirectEligibilityPlan;
use crate::identity::product_name;
use crate::{
    BackendArtifact, BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession,
};
use asma::ir::Module;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The memory of the stack.
const STACK: u64 = 1 << 20;
/// The most memory that 32 bits address, and as much as engines allow otherwise.
const PAGES: u64 = 65536;
const WIDE_PAGES: u64 = 262_144;

/// Runs programs where JavaScript runs.
const HOST_SCRIPT: &str = include_str!("../../../../fol-runtime/src/wasm/host.js");

const HOST: &str = "wasi_snapshot_preview1";

/// The registers of the arguments of host functions, in order.
const ARGUMENTS: [Var; 9] = [RDI, RSI, RDX, RCX, 8, 9, 10, 11, RAX];

macro_rules! host {
    ($($name:literal: $($kind:ident)*;)*) => {
        &[$((concat!("__wasi_", $name), $name, &[$(Kind::$kind),*])),*]
    };
}

type HostFunction = (&'static str, &'static str, &'static [Kind]);

/// What programs may ask of the host. All but the end of the program give an error
/// number.
const HOST_FUNCTIONS: &[HostFunction] = host! {
    "args_sizes_get": Address Address;
    "args_get": Address Address;
    "environ_sizes_get": Address Address;
    "environ_get": Address Address;
    "clock_time_get": Narrow Wide Address;
    "fd_close": Narrow;
    "fd_datasync": Narrow;
    "fd_fdstat_get": Narrow Address;
    "fd_fdstat_set_flags": Narrow Narrow;
    "fd_filestat_get": Narrow Address;
    "fd_filestat_set_size": Narrow Wide;
    "fd_filestat_set_times": Narrow Wide Wide Narrow;
    "fd_pread": Narrow Address Address Wide Address;
    "fd_prestat_get": Narrow Address;
    "fd_prestat_dir_name": Narrow Address Address;
    "fd_pwrite": Narrow Address Address Wide Address;
    "fd_read": Narrow Address Address Address;
    "fd_readdir": Narrow Address Address Wide Address;
    "fd_renumber": Narrow Narrow;
    "fd_seek": Narrow Wide Narrow Address;
    "fd_sync": Narrow;
    "fd_write": Narrow Address Address Address;
    "path_create_directory": Narrow Address Address;
    "path_filestat_get": Narrow Narrow Address Address Address;
    "path_filestat_set_times": Narrow Narrow Address Address Wide Wide Narrow;
    "path_link": Narrow Narrow Address Address Narrow Address Address;
    "path_open": Narrow Narrow Address Address Narrow Wide Wide Narrow Address;
    "path_readlink": Narrow Address Address Address Address Address;
    "path_remove_directory": Narrow Address Address;
    "path_rename": Narrow Address Address Narrow Address Address;
    "path_symlink": Address Address Narrow Address Address;
    "path_unlink_file": Narrow Address Address;
    "poll_oneoff": Address Address Address Address;
    "random_get": Address Address;
    "sched_yield": ;
};

/// The functions that are not translated.
fn fixed() -> Vec<Fixed> {
    let one = |name: &'static str, work, takes: Vec<(Var, Kind)>, gives| Fixed {
        name: name.into(),
        work,
        takes,
        gives,
        calls_addresses: work == Work::Attempt,
        shape: None,
    };
    let host = HOST_FUNCTIONS.iter().map(|(name, plain, kinds)| {
        let takes = ARGUMENTS.into_iter().zip(kinds.iter().copied()).collect();
        one(name, Work::Import(HOST, plain), takes, Some(Kind::Narrow))
    });
    let mut all: Vec<Fixed> = host.collect();
    all.extend([
        one(
            "__wasi_proc_exit",
            Work::Import(HOST, "proc_exit"),
            vec![(RDI, Kind::Narrow)],
            None,
        ),
        one(
            "__fol_wasm_attempt",
            Work::Attempt,
            vec![(RDI, Kind::Narrow), (RSI, Kind::Wide), (RSP, Kind::Address)],
            Some(Kind::Narrow),
        ),
        one("__fol_wasm_leave", Work::Leave, Vec::new(), None),
        one(
            "__fol_wasm_memory_size",
            Work::MemorySize,
            Vec::new(),
            Some(Kind::Wide),
        ),
        one(
            "__fol_wasm_memory_grow",
            Work::MemoryGrow,
            vec![(RDI, Kind::Address)],
            Some(Kind::Wide),
        ),
    ]);
    all
}

/// Data that follows from the target and the program: the width of addresses, and
/// the names of the source files behind their offsets.
fn facts(width: Width, files: &[String]) -> Result<Module, String> {
    let mut text = String::from(".arch x86_64\n.abi sysv64\n.section .rodata, align=8\n");
    let _ = write!(
        text,
        ".export .sym __fol_wasm_wide\n    .u64 {}\n",
        u64::from(width.is_wide)
    );
    text.push_str(
        ".export .sym __fol_code\n.export .sym __ehdr_start\n.export .sym __fol_places\n",
    );
    let mut offset = files.len() * 4;
    for file in files {
        let _ = writeln!(text, "    .u32 {offset}");
        offset += file.len() + 1;
    }
    for byte in files.iter().flat_map(|file| file.bytes().chain([0])) {
        let _ = writeln!(text, "    .u8 {byte}");
    }
    text.push_str("    .u8 0\n");
    asma::syntax::parse_module(&text).map_err(|error| error.to_string())
}

/// The module of a program with what it needs of the runtime.
pub fn with_runtime(
    program: Module,
    files: &[String],
    width: Width,
    exports: Vec<Public>,
) -> Result<Vec<u8>, String> {
    link(Input {
        modules: vec![("program", program), ("facts", facts(width, files)?)],
        fixed: fixed(),
        width,
        stack: STACK,
        pages: if width.is_wide { WIDE_PAGES } else { PAGES },
        exports,
        places: Vec::new(),
        entries: Vec::new(),
        public: Default::default(),
        is_native: false,
    })
}

/// Compiles a workspace into a module that runs from `_start`.
pub fn emit(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
    plan: &DirectEligibilityPlan,
) -> BackendResult<BackendArtifact> {
    let width = Width {
        is_wide: config.machine_target.has_wide_memory(),
    };
    let failed = |error: String| emission_failure("WebAssembly", &error);
    let (program, files, routines) = emit_wasm_module(session, config, plan)?;
    let mut exports = vec![Public {
        symbol: "__fol_wasm_start".to_string(),
        name: "_start".to_string(),
        takes: Vec::new(),
        gives: Vec::new(),
    }];
    // All take at most three addresses or sizes and give a number or an address.
    exports.extend(routines.functions.iter().map(|(symbol, name)| Public {
        symbol: symbol.clone(),
        name: name.clone(),
        takes: [RDI, RSI, RDX].map(|var| (var, width.address())).to_vec(),
        gives: vec![(RAX, width.address())],
    }));
    let bytes = with_runtime(program, &files, width, exports).map_err(failed)?;
    let script = HOST_SCRIPT
        .replace("@WIDE@", if width.is_wide { "true" } else { "false" })
        .replace(
            "@ROUTINES@",
            if routines.description.is_empty() {
                "[]"
            } else {
                &routines.description
            },
        );
    publish(session, config, output_root, &bytes, &script)
}

fn publish(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
    bytes: &[u8],
    script: &str,
) -> BackendResult<BackendArtifact> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let paths = crate::BackendBuildPaths::prepare(output_root)?;
    let named = config.artifact_plan.as_ref().map(|plan| plan.name.clone());
    let name = named.unwrap_or_else(|| product_name(session.workspace(), bytes));
    let name = config
        .product_kind()
        .output_file_name(&name, &config.machine_target);
    let dir =
        PathBuf::from(&paths.bin_root).join(config.machine_target.rust_target_directory_name());
    let place = dir.join(&name);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let staged = dir.join(format!(".{name}.stage.{}.{number}", std::process::id()));
    let written = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&staged, bytes))
        .and_then(|()| std::fs::write(place.with_extension("js"), script))
        .and_then(|()| std::fs::rename(&staged, &place));
    written.map_err(|error| {
        let _ = std::fs::remove_file(&staged);
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!("failed to write '{}': {error}", place.display()),
        )
    })?;
    Ok(BackendArtifact::CompiledBinary {
        build_dir: None,
        binary_path: place.display().to_string(),
    })
}
