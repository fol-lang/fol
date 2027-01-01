//! The runtime for WebAssembly, of which a program takes the modules that it needs.

use super::link::qualify;
use crate::direct::runtime_archive::wasm_modules;
use asma::ir::{FunctionItem, Module, Operand, SymbolRef};
use fol_types::tables::{HashMap, HashSet};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::OnceLock;

/// The start of the names of the functions that answer the calls of the runtime to
/// the system.
pub const SYSTEM_CALL: &str = "__fol_wasm_call_";
pub const NO_CALL: &str = "__fol_wasm_no_call";

/// Functions of the runtime for Linux that those of WebAssembly stand in for.
const REPLACED: [&str; 4] = [
    "__fol_rt_attempt_resume",
    "__fol_rt_abort",
    "entropy_read",
    RETRY,
];

/// The number that a register holds at an instruction, by the last one that sets it.
fn number_before(items: &[FunctionItem], id: u8) -> Option<i64> {
    let is_it = |operand: &Operand| match operand {
        Operand::Reg(reg) => reg.id == id && reg.class == asma::ir::RegClass::Gpr,
        _ => false,
    };
    items.iter().rev().find_map(|item| match item {
        FunctionItem::Inst(inst) if inst.operands.first().is_some_and(is_it) => {
            match (inst.mnemonic.as_str(), inst.operands.get(1)) {
                ("cmp" | "test" | "push", _) => None,
                ("mov", Some(Operand::Imm(number))) => Some(Some(*number)),
                ("xor", Some(other)) if is_it(other) => Some(Some(0)),
                _ => Some(None),
            }
        }
        _ => None,
    })?
}

/// Makes a call of the runtime to the system, which may be interrupted elsewhere,
/// from arguments one register further on.
const RETRY: &str = "__fol_rt_retry";
const RETRIED: &str = "__fol_wasm_retry_";

fn retried(number: &str) -> String {
    format!(
        ".export fn {RETRIED}{number}() -> i64 {{
    sub rsp, 8
    mov rax, rdi
    mov rdi, rsi
    mov rsi, rdx
    mov rdx, rcx
    xor r10d, r10d
    call @{SYSTEM_CALL}{number}
    add rsp, 8
    ret
}}
"
    )
}

/// A function that makes the call whose number it finds in rax.
fn any_call(numbers: &BTreeSet<i64>) -> String {
    let mut text = format!(".export fn[naked] {SYSTEM_CALL}any() -> i64 {{\n");
    for number in numbers {
        let _ = writeln!(text, "    cmp eax, {number}\n    je @{SYSTEM_CALL}{number}");
    }
    let _ = write!(text, "    jmp @{NO_CALL}\n}}\n");
    text
}

/// Turns the system calls of a module of the runtime into calls of the functions
/// that answer them.
fn answer_calls(module: &mut Module, known: &HashSet<String>) {
    for function in module
        .sections
        .iter_mut()
        .flat_map(|one| &mut one.functions)
    {
        for index in 0..function.items.len() {
            let (before, rest) = function.items.split_at_mut(index);
            let FunctionItem::Inst(inst) = &mut rest[0] else {
                continue;
            };
            let is_retry = matches!(inst.operands.first(), Some(Operand::Symbol(symbol)) if symbol.name == RETRY);
            if inst.mnemonic != "syscall" && !is_retry {
                continue;
            }
            let number = number_before(before, if is_retry { 7 } else { 0 });
            let name = match number {
                Some(number) if known.contains(&format!("{SYSTEM_CALL}{number}")) => {
                    if is_retry {
                        format!("{RETRIED}{number}")
                    } else {
                        format!("{SYSTEM_CALL}{number}")
                    }
                }
                Some(_) => NO_CALL.to_string(),
                None if is_retry => format!("{RETRIED}any"),

                None => format!("{SYSTEM_CALL}any"),
            };
            if !is_retry {
                inst.mnemonic = "call".to_string();
            }
            inst.operands = vec![Operand::Symbol(SymbolRef::plain(name))];
        }
    }
}

struct Part {
    name: String,
    source: String,
    module: OnceLock<Result<Module, String>>,
}

/// The modules of the runtime, which are read when a program first needs them.
pub struct Library {
    parts: Vec<Part>,
    /// The part that defines each name.
    places: HashMap<String, usize>,
    known: HashSet<String>,
}

/// The name that a line of a source makes known to other modules.
fn defined(line: &str) -> Option<&str> {
    let line = line.strip_prefix(".export ")?;
    let name = match line.strip_prefix(".sym ") {
        Some(name) => name,
        None => {
            let line = line.strip_prefix("fn")?;
            line.strip_prefix("[naked]").unwrap_or(line)
        }
    };
    name.trim().split('(').next()
}

impl Library {
    pub fn get() -> &'static Self {
        static LIBRARY: OnceLock<Library> = OnceLock::new();
        LIBRARY.get_or_init(Self::new)
    }

    fn new() -> Self {
        let mut library = Self {
            parts: Vec::new(),
            places: HashMap::default(),
            known: HashSet::default(),
        };
        for (name, source) in wasm_modules() {
            library.add(name, source.to_string());
        }
        let names = library.places.keys();
        let calls = names.filter(|name| name.starts_with(SYSTEM_CALL));
        library.known = calls.cloned().collect();
        let known = library.known.iter();
        let numbers = known.filter_map(|name| name.strip_prefix(SYSTEM_CALL)?.parse().ok());
        let numbers: BTreeSet<i64> = numbers.collect();
        let mut text = String::from(".arch x86_64\n.abi sysv64\n.section .text, align=16\n");
        text.push_str(&any_call(&numbers));
        text.push_str(&retried("any"));
        text.extend(numbers.iter().map(|number| retried(&number.to_string())));
        library.add("wasm/calls", text);
        library
    }

    fn add(&mut self, name: &str, source: String) {
        let number = self.parts.len();
        let is_own = name.starts_with("wasm/");
        for symbol in source.lines().filter_map(defined) {
            if is_own || !REPLACED.contains(&symbol) {
                self.places.insert(symbol.to_string(), number);
            }
        }
        self.parts.push(Part {
            name: name.to_string(),
            source,
            module: OnceLock::new(),
        });
    }

    /// The number of the part that defines a name.
    pub fn part_with(&self, name: &str) -> Option<usize> {
        self.places.get(name).copied()
    }

    /// All parts with their names.
    #[cfg(test)]
    pub fn all(&self) -> impl Iterator<Item = (&str, Result<&Module, String>)> {
        (0..self.parts.len()).map(|number| (self.parts[number].name.as_str(), self.load(number)))
    }

    pub fn load(&self, number: usize) -> Result<&Module, String> {
        let part = &self.parts[number];
        let module = part.module.get_or_init(|| {
            let mut module =
                asma::syntax::parse_module(&part.source).map_err(|error| error.to_string())?;
            if !part.name.starts_with("wasm/") {
                for section in &mut module.sections {
                    section
                        .functions
                        .retain(|function| !REPLACED.contains(&function.name.as_str()));
                }
            }
            answer_calls(&mut module, &self.known);
            qualify(&part.name, &mut module);
            Ok(module)
        });
        module.as_ref().map_err(Clone::clone)
    }
}
