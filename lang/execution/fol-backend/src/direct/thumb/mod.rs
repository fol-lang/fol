//! Thumb-2 code for Cortex-M4 programs without a floating-point unit.

mod compile;
mod decode;
pub(crate) mod encode;
mod graphs;
mod homes;
mod object;
mod postfix;
mod soft;
#[cfg(test)]
pub(in crate::direct) mod tests;

use super::wasm::encode::{Body, Export, Module, Signature, Type};
pub(crate) use compile::CONSTANTS;
pub(crate) use compile::GLOBALS;
use compile::{compile, Environment, Source, ROUTINES};
use decode::operations;
pub(crate) use encode::Assembled;
use encode::{Access, Code, Cond, Op, LR, R0, R1, R12, R2, R3};
use fol_types::tables::HashSet;
#[cfg(test)]
pub(crate) use graphs::wasm_reference;
pub(crate) use graphs::{compile_graphs, compile_library};
pub(crate) use object::write_object;
use std::collections::BTreeMap;

pub(crate) const STACK_LIMIT: &str = "__fol_stack_limit";
pub(crate) const ATOMIC_SWAP: &str = "__fol_atomic_swap";
pub(crate) const ATOMIC_ADD: &str = "__fol_atomic_add";
pub(crate) const TRAP: &str = "__fol_trap";
const COPY: &str = "__fol_copy";
const FILL: &str = "__fol_fill";

/// The functions of a program and the size of its static data.
pub(crate) struct Program {
    pub functions: Vec<Assembled>,
    pub routines: Assembled,
    pub static_bytes: u32,
    /// The data that never changes.
    pub constants: Vec<u8>,
    /// The first bytes of the static data, when they are not zero.
    pub initial: Vec<u8>,
    pub roots: Vec<String>,
}

/// The functions of a module.
struct Parts {
    types: Vec<Signature>,
    /// The name, the type and the code, unless that comes from elsewhere.
    functions: Vec<(String, u32, Option<Body>)>,
    table: Vec<u32>,
    roots: Vec<String>,
}

/// Compiles the functions of a module and the support functions they may need.
pub(crate) fn compile_module(module: Module, checks_stack: bool) -> Result<Program, String> {
    let mut types = module.signatures;
    let mut functions = Vec::new();
    for import in module.imports {
        functions.push((import.name, types.len() as u32, None));
        types.push(import.signature);
    }
    for ((signature, body), name) in module.functions.into_iter().zip(module.names) {
        functions.push((name, types.len() as u32, Some(body)));
        types.push(signature);
    }
    let roots = module
        .exports
        .into_iter()
        .filter_map(|(_, export)| match export {
            Export::Function(index) => Some(functions[index as usize].0.clone()),
            _ => None,
        });
    let parts = Parts {
        roots: roots.collect(),
        types,
        functions,
        table: module.table,
    };
    let (constants_end, end) = module.ends;
    let (mut constants, mut initial) = (Vec::new(), Vec::new());
    for (at, bytes) in module.data {
        let (to, start) = match at < constants_end {
            true => (&mut constants, at),
            false => (&mut initial, at - constants_end),
        };
        to.resize(start as usize, 0);
        to.extend(bytes);
    }
    constants.resize(constants_end as usize, 0);
    Ok(Program {
        static_bytes: (end - constants_end) as u32,
        constants,
        initial,
        ..compile_parts(parts, checks_stack)?
    })
}

fn compile_parts(parts: Parts, checks_stack: bool) -> Result<Program, String> {
    let mut types = parts.types;
    let mut names: Vec<(String, u32)> = Vec::new();
    let mut bodies = Vec::new();
    for (name, kind, body) in parts.functions {
        names.push((name, kind));
        bodies.push(body);
    }
    let first = names.len() as u32;
    let numbers: BTreeMap<&str, u32> = soft::names().zip(first..).collect();
    for function in soft::functions(|name| numbers.get(name).copied())? {
        names.push((function.name.to_string(), types.len() as u32));
        types.push(function.signature);
        bodies.push(Some(function.body));
    }
    for name in [COPY, FILL] {
        names.push((name.to_string(), types.len() as u32));
        types.push(Signature {
            params: vec![Type::I32; 3],
            results: Vec::new(),
        });
        bodies.push(None);
    }
    let index = |name: &str| names.iter().position(|(known, _)| known == name);
    let index = |name: &str| index(name).map_or(u32::MAX, |index| index as u32);
    let environment = Environment {
        types: &types,
        functions: &names,
        copy: index(COPY),
        fill: index(FILL),
        stack_limit: checks_stack.then_some(STACK_LIMIT),
    };
    let mut functions = Vec::new();
    for ((name, kind), body) in names.iter().zip(bodies) {
        let Some(body) = body else {
            continue;
        };
        let source = Source {
            name,
            signature: &types[*kind as usize],
            body: &body,
            operations: operations(&body.code.0).map_err(|error| format!("{name}: {error}"))?,
        };
        let code = compile(&environment, &source);
        functions.push(code.map_err(|error| format!("cannot compile '{name}': {error}"))?);
    }
    let mut trap = Code::default();
    trap.trap();
    functions.push(trap.assemble(TRAP)?);
    functions.push(atomic(false).assemble(ATOMIC_SWAP)?);
    functions.push(atomic(true).assemble(ATOMIC_ADD)?);
    functions.push(move_bytes().assemble(COPY)?);
    functions.push(fill_bytes().assemble(FILL)?);

    let mut routines = Code::default();
    routines.word(TRAP);
    for &function in &parts.table {
        routines.word(names[function as usize].0.clone());
    }
    Ok(Program {
        functions,
        routines: routines.assemble(ROUTINES)?,
        static_bytes: 0,
        constants: Vec::new(),
        initial: Vec::new(),
        roots: parts.roots,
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

/// Moves `r2` bytes from `r1` to `r0`, which may overlap.
fn move_bytes() -> Code {
    let mut code = Code::default();
    let (words, rest, bytes, done) = (code.fresh(), code.fresh(), code.fresh(), code.fresh());
    let (down, end) = (code.fresh(), code.fresh());
    code.op_wide(Op::Sub, R3, R0, R1);
    code.compare(R3, R2);
    code.branch_if(Cond::Lo, down);
    code.place(words);
    code.op_constant(Op::Sub, true, R2, R2, 4);
    code.branch_if(Cond::Lo, rest);
    code.load(Access::Word, R3, R1, 0);
    code.op_constant(Op::Add, false, R1, R1, 4);
    code.store(Access::Word, R3, R0, 0);
    code.op_constant(Op::Add, false, R0, R0, 4);
    code.branch(words);
    code.place(rest);
    code.op_constant(Op::Add, false, R2, R2, 4);
    code.place(bytes);
    code.compare_constant(R2, 0);
    code.branch_if(Cond::Eq, done);
    code.load(Access::Byte, R3, R1, 0);
    code.op_constant(Op::Add, false, R1, R1, 1);
    code.store(Access::Byte, R3, R0, 0);
    code.op_constant(Op::Add, false, R0, R0, 1);
    code.op_constant(Op::Sub, false, R2, R2, 1);
    code.branch(bytes);
    code.place(done);
    code.return_to(LR);

    code.place(down);
    code.op_wide(Op::Add, R0, R0, R2);
    code.op_wide(Op::Add, R1, R1, R2);
    let next = code.fresh();
    code.place(next);
    code.compare_constant(R2, 0);
    code.branch_if(Cond::Eq, end);
    code.op_constant(Op::Sub, false, R1, R1, 1);
    code.load(Access::Byte, R3, R1, 0);
    code.op_constant(Op::Sub, false, R0, R0, 1);
    code.store(Access::Byte, R3, R0, 0);
    code.op_constant(Op::Sub, false, R2, R2, 1);
    code.branch(next);
    code.place(end);
    code.return_to(LR);
    code
}

/// Fills `r2` bytes from `r0` on with the lowest byte of `r1`.
fn fill_bytes() -> Code {
    let mut code = Code::default();
    let (words, rest, bytes, done) = (code.fresh(), code.fresh(), code.fresh(), code.fresh());
    code.op_constant(Op::And, false, R1, R1, 255);
    code.constant(R3, 0x0101_0101);
    code.multiply(R1, R1, R3);
    code.place(words);
    code.op_constant(Op::Sub, true, R2, R2, 4);
    code.branch_if(Cond::Lo, rest);
    code.store(Access::Word, R1, R0, 0);
    code.op_constant(Op::Add, false, R0, R0, 4);
    code.branch(words);
    code.place(rest);
    code.op_constant(Op::Add, false, R2, R2, 4);
    code.place(bytes);
    code.compare_constant(R2, 0);
    code.branch_if(Cond::Eq, done);
    code.store(Access::Byte, R1, R0, 0);
    code.op_constant(Op::Add, false, R0, R0, 1);
    code.op_constant(Op::Sub, false, R2, R2, 1);
    code.branch(bytes);
    code.place(done);
    code.return_to(LR);
    code
}

impl Program {
    /// Drops the functions that nothing reaches from `roots`.
    pub fn keep_reachable(&mut self, roots: &[&str]) {
        let mut reached: HashSet<String> = HashSet::default();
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
