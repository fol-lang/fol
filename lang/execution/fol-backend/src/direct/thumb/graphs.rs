//! Programs for Cortex-M from the graphs of optimised code.

use super::{compile_module, Program, ATOMIC_ADD, ATOMIC_SWAP, TRAP};
use crate::direct::translate::boundary::CBoundary;
use crate::direct::wasm::crossing::Entry;
use crate::direct::wasm::encode::Module as Output;
use crate::direct::wasm::graph::{RDI, RDX, RSI};
use crate::direct::wasm::link::{build, Input, Public};
use crate::direct::wasm::{Fixed, Kind, Width, Work};
use asma::ir::Module;
use std::collections::BTreeSet;
use std::sync::Arc;

/// What the runtime calls to tell of a fault. It ends the program here.
const FAULTS: [&str; 7] = [
    "__fol_board_fault",
    "__fol_rt_fault",
    "__fol_rt_fault_i128",
    "__fol_rt_fmt_str",
    "__fol_rt_die",
    "fol_rt_foreign_fault",
    "fol_rt_foreign_abort",
];

/// The functions of a board, by what they take and give.
const HOOKS: [(&str, &[Kind], Option<Kind>); 5] = [
    ("__fol_board_ticks", &[], Some(Kind::Narrow)),
    ("__fol_board_idle", &[], Some(Kind::Narrow)),
    ("__fol_board_stack_ok", &[], Some(Kind::Narrow)),
    ("__fol_board_uart_try_read", &[], Some(Kind::Wide)),
    (
        "__fol_board_uart_try_write",
        &[Kind::Wide],
        Some(Kind::Narrow),
    ),
];

const ATOMICS: [&str; 2] = [ATOMIC_SWAP, ATOMIC_ADD];

fn outside() -> Vec<Fixed> {
    let one = |name: &'static str, to, takes: &[Kind], gives| Fixed {
        name: name.into(),
        work: Work::Import("", to),
        takes: [RDI, RSI, RDX]
            .into_iter()
            .zip(takes.iter().copied())
            .collect(),
        gives,
        calls_addresses: false,
        shape: None,
    };
    let faults = FAULTS.iter().map(|name| one(name, TRAP, &[], None));
    let hooks = HOOKS
        .iter()
        .map(|&(name, takes, gives)| one(name, name, takes, gives));
    faults.chain(hooks).collect()
}

/// Takes the functions that `exports` reach out of a program's optimised code.
fn graphs(program: Module, exports: Vec<Public>) -> Result<Output, String> {
    build(Input {
        modules: vec![("program", program)],
        fixed: outside(),
        width: Width { is_wide: false },
        stack: 0,
        pages: 0,
        exports,
        places: Vec::new(),
        entries: Vec::new(),
        public: Default::default(),
        is_native: true,
    })
}

/// Compiles a program that starts at `main`.
pub(crate) fn compile_graphs(program: Module) -> Result<Program, String> {
    let start = Public {
        symbol: "main".to_string(),
        name: "main".to_string(),
        takes: Vec::new(),
        gives: Vec::new(),
    };
    compile_module(graphs(program, vec![start])?, true)
}

/// What keeps captures and callbacks of C libraries in fixed storage.
const SMALL: &str = include_str!("../../../../fol-runtime/boards/cortex_m.asm");
/// The start of the names of the functions that C calls back.
const CALLED_BACK: &str = "__fol_import_";

/// Compiles a library whose functions in `public` C calls.
pub(crate) fn compile_library(
    mut program: Module,
    boundary: &CBoundary,
    public: BTreeSet<String>,
) -> Result<Program, String> {
    // Their names stay as they are.
    let functions = program
        .sections
        .iter_mut()
        .flat_map(|part| &mut part.functions);
    let called_back = functions.filter(|one| one.name.starts_with(CALLED_BACK));
    called_back.for_each(|one| one.export = true);
    // Each place that passes a callback may have four in force.
    const EACH: usize = 4;
    let entries = boundary.entries();
    let sites = entries.keys().filter(|name| name.starts_with(CALLED_BACK));
    let count = sites.count().max(1) * EACH;
    let mut small = SMALL.to_string();
    for size in [48, 20, 12, 4] {
        small = small.replace(&format!("COUNT_OF_{size}"), &(count * size).to_string());
    }
    let small = small.replace("COUNT", &count.to_string());
    let small = asma::syntax::parse_module(&small).map_err(|error| error.to_string())?;
    let mut fixed = outside();
    fixed.extend(ATOMICS.iter().map(|&name| Fixed {
        name: name.into(),
        work: Work::Import("", name),
        takes: vec![(RDI, Kind::Address), (RSI, Kind::Narrow)],
        gives: Some(Kind::Narrow),
        calls_addresses: false,
        shape: None,
    }));
    fixed.extend(boundary.imports().iter().map(|(name, shape)| Fixed {
        name: name.clone().into(),
        work: Work::C,
        takes: Vec::new(),
        gives: None,
        calls_addresses: false,
        shape: Some(Arc::new(shape.clone())),
    }));
    let entries = boundary.entries().iter();
    let entries =
        entries.filter(|(name, _)| public.contains(*name) || name.starts_with(CALLED_BACK));
    let entries = entries.map(|(name, entry)| Entry {
        name: name.clone(),
        shape: entry.shape.clone(),
    });
    let output = build(Input {
        modules: vec![("program", program), ("small", small)],
        fixed,
        width: Width { is_wide: false },
        stack: 0,
        pages: 0,
        exports: Vec::new(),
        places: Vec::new(),
        entries: entries.collect(),
        public,
        is_native: true,
    })?;
    compile_module(output, false)
}

/// How tests call the entry of a program.
#[cfg(test)]
fn dispatch(symbol: &str) -> Public {
    use crate::direct::wasm::encode::Type;
    use crate::direct::wasm::graph::{RAX, RCX};
    Public {
        symbol: symbol.to_string(),
        name: "fol_dispatch".to_string(),
        takes: [RDI, RSI, RDX, RCX].map(|var| (var, Type::I64)).to_vec(),
        gives: vec![(RAX, Type::I64)],
    }
}

/// Compiles a program for tests. Each call of its entry starts it anew.
#[cfg(test)]
pub(crate) fn compile_reference(program: Module) -> Result<Program, String> {
    compile_module(graphs(program, vec![dispatch("fol_dispatch_anew")])?, false)
}

/// The same program for WebAssembly.
#[cfg(test)]
pub(crate) fn wasm_reference(program: Module) -> Result<Vec<u8>, String> {
    let mut fixed = outside();
    fixed.retain(|one| FAULTS.contains(&&*one.name));
    fixed.iter_mut().for_each(|one| one.work = Work::Stop);
    crate::direct::wasm::link::link(Input {
        modules: vec![("program", program)],
        fixed,
        width: Width { is_wide: false },
        stack: 128 << 10,
        pages: 512,
        exports: vec![dispatch("fol_dispatch")],
        places: Vec::new(),
        entries: Vec::new(),
        public: Default::default(),
        is_native: false,
    })
}

/// Compiles code for tests that starts at `fol_run_cases`.
#[cfg(test)]
pub(crate) fn compile_cases(program: Module) -> Result<Program, String> {
    let start = Public {
        symbol: "fol_run_cases".to_string(),
        name: "run".to_string(),
        takes: Vec::new(),
        gives: Vec::new(),
    };
    compile_module(graphs(program, vec![start])?, false)
}
