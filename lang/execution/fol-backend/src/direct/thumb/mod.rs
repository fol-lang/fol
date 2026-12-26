//! Thumb-2 code for Cortex-M4 programs without a floating-point unit.

mod compile;
mod decode;
pub(crate) mod encode;
mod object;
mod soft;
#[cfg(test)]
pub(in crate::direct) mod tests;

use super::wasm32::NativeModule;
pub(crate) use compile::GLOBALS;
use compile::{compile, Environment, ROUTINES};
pub(crate) use encode::Assembled;
use encode::{Code, Cond, Op, LR, R0, R1, R12, R2, R3};
pub(crate) use object::write_object;
use std::collections::{BTreeMap, HashSet};

pub(crate) const INIT_GLOBALS: &str = "__fol_init_globals";
pub(crate) const STACK_LIMIT: &str = "__fol_stack_limit";
pub(crate) const ATOMIC_SWAP: &str = "__fol_atomic_swap";
pub(crate) const ATOMIC_ADD: &str = "__fol_atomic_add";
const TRAP: &str = "__fol_trap";

/// The functions of a program and the size of its static data.
pub(crate) struct Program {
    pub functions: Vec<Assembled>,
    pub routines: Assembled,
    pub static_bytes: u32,
    /// The first bytes of the static data, when they are not zero.
    pub constants: Vec<u8>,
    pub roots: Vec<String>,
}

/// Compiles the module's functions and the support functions they may need.
pub(crate) fn compile_program(module: NativeModule, checks_stack: bool) -> Result<Program, String> {
    let mut types = module.types;
    let mut names: Vec<(String, u32)> = module
        .functions
        .iter()
        .map(|function| (function.name.clone(), function.kind))
        .collect();
    let first = names.len() as u32;
    let numbers: BTreeMap<&str, u32> = soft::names().zip(first..).collect();
    let support = soft::functions(|name| numbers.get(name).copied())?;
    for function in &support {
        names.push((function.name.to_string(), types.len() as u32));
        types.push(function.signature.clone());
    }
    let index = |name: &str| {
        names
            .iter()
            .position(|(known, _)| known == name)
            .map(|index| index as u32)
            .ok_or_else(|| format!("'{name}' is missing"))
    };
    let environment = Environment {
        types: &types,
        functions: &names,
        copy: index("__fol_copy")?,
        clear: index("__fol_clear")?,
        stack_limit: checks_stack.then_some(STACK_LIMIT),
    };

    let bodies = module
        .functions
        .iter()
        .map(|function| function.body.as_deref())
        .chain(
            support
                .iter()
                .map(|function| Some(function.body.as_slice())),
        );
    let mut functions = Vec::new();
    for ((name, kind), body) in names.iter().zip(bodies) {
        if let Some(body) = body {
            functions.push(
                compile(&environment, name, &types[*kind as usize], body)
                    .map_err(|error| format!("cannot compile '{name}': {error}"))?,
            );
        }
    }
    let mut trap = Code::default();
    trap.trap();
    functions.push(trap.assemble(TRAP)?);
    functions.push(atomic(false).assemble(ATOMIC_SWAP)?);
    functions.push(atomic(true).assemble(ATOMIC_ADD)?);

    let mut routines = Code::default();
    routines.word(TRAP);
    for &function in &module.table {
        routines.word(names[function as usize].0.clone());
    }
    Ok(Program {
        functions,
        routines: routines.assemble(ROUTINES)?,
        static_bytes: module.static_bytes,
        constants: module.constants,
        roots: module
            .roots
            .iter()
            .map(|&root| names[root as usize].0.clone())
            .collect(),
    })
}

/// Replaces the word at `r0` with `r1`, or adds `r1` to it, and gives the old
/// word. Memory accesses do not move across it.
fn atomic(add: bool) -> Code {
    let mut code = Code::default();
    let again = code.fresh();
    code.barrier();
    code.place(again);
    code.load_exclusive(R2, R0);
    if add {
        code.op_wide(Op::Add, R3, R2, R1);
    } else {
        code.mov(R3, R1);
    }
    code.store_exclusive(R12, R3, R0);
    code.compare_constant(R12, 0);
    code.branch_if(Cond::Ne, again);
    code.barrier();
    code.mov(R0, R2);
    code.return_to(LR);
    code
}

impl Program {
    /// Drops the functions that nothing reaches from `roots`.
    pub fn keep_reachable(&mut self, roots: &[&str]) {
        let mut reached: HashSet<String> = HashSet::new();
        let mut pending: Vec<String> = roots.iter().map(|root| root.to_string()).collect();
        while let Some(name) = pending.pop() {
            if !reached.insert(name.clone()) {
                continue;
            }
            let used = self
                .functions
                .iter()
                .chain([&self.routines])
                .find(|function| function.name == name);
            pending.extend(
                used.into_iter()
                    .flat_map(|function| &function.relocations)
                    .map(|relocation| relocation.symbol.clone()),
            );
        }
        self.functions
            .retain(|function| reached.contains(&function.name));
        if !reached.contains(ROUTINES) {
            self.routines.bytes.clear();
            self.routines.relocations.clear();
        }
    }
}
