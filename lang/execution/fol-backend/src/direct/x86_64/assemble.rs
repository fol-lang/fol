//! Assembles the functions of a module, many at the same time.

use super::places::{calls, Call};
use super::rows;
use asma::diag::AsmaError;
use asma::ir::{
    AssembledFunction, AssembledModule, AssembledSection, DefinedSymbol, Function, FunctionUnwind,
    Module,
};
use asma::target::Arch;
use fol_types::tables::HashMap;

/// The items of functions that are worth a thread.
const LEAST_ITEMS: usize = 4_000;

/// A module in machine code with the calls of each function of its first
/// section.
pub struct Assembled {
    pub module: AssembledModule,
    pub calls: Vec<Vec<Call>>,
}

/// A function in machine code with its calls.
pub struct Piece {
    pub section: usize,
    pub function: AssembledFunction,
    pub calls: Vec<Call>,
}

/// A module in machine code whose functions lie apart.
pub struct Pieces {
    pub data: AssembledModule,
    pub functions: Vec<Piece>,
}

/// Assembles a module in which functions know some symbols by other names. The
/// unwind rows of x86-64 functions follow their control flow.
pub fn assemble(module: Module, names: &HashMap<String, String>) -> Result<Assembled, AsmaError> {
    assemble_pieces(module).map(|pieces| pieces.join(names))
}

pub fn assemble_pieces(mut module: Module) -> Result<Pieces, AsmaError> {
    let sections = module.sections.iter_mut().enumerate();
    let functions: Vec<(usize, Function)> = sections
        .flat_map(|(at, section)| section.functions.drain(..).map(move |one| (at, one)))
        .collect();
    let data = asma::assemble_module(&module)?;
    let done = fol_stack::map_weighed(
        functions,
        LEAST_ITEMS,
        |(_, function)| function.items.len(),
        |(section, function)| assemble_function(section, function),
    );
    let functions = done.into_iter().collect::<Result<_, _>>()?;
    Ok(Pieces { data, functions })
}

impl Pieces {
    /// Puts the functions into their sections, with the names that `names` has
    /// for the symbols they use.
    pub fn join(self, names: &HashMap<String, String>) -> Assembled {
        let mut module = self.data;
        let mut calls = Vec::new();
        for mut piece in self.functions {
            for found in &mut piece.function.relocations {
                if let Some(name) = names.get(&found.symbol) {
                    found.symbol.clone_from(name);
                }
            }
            append(&mut module.sections[piece.section], piece.function);
            if piece.section == 0 {
                calls.push(piece.calls);
            }
        }
        Assembled { module, calls }
    }
}

fn assemble_function(section: usize, function: Function) -> Result<Piece, AsmaError> {
    let followed = match function.arch {
        Arch::X86_64 => rows::assemble(&function)?,
        _ => None,
    };
    let done = match followed {
        Some(done) => done,
        None => asma::arch::assemble_function(&function)?,
    };
    Ok(Piece {
        section,
        function: done,
        calls: calls(&function.items),
    })
}

/// Puts a function behind the code of a section.
fn append(text: &mut AssembledSection, function: AssembledFunction) {
    const NOP: u8 = 0x90;
    let align = function.arch.code_alignment() as usize;
    let start = text.bytes.len().next_multiple_of(align);
    let fill = if function.arch == Arch::X86_64 {
        NOP
    } else {
        0
    };
    text.bytes.resize(start, fill);
    let (offset, size) = (start as u64, function.bytes.len() as u64);
    text.bytes.extend_from_slice(&function.bytes);
    text.symbols.push(DefinedSymbol {
        name: function.name,
        offset,
        size,
        export: function.export,
        is_function: true,
    });
    if size > 0 {
        text.unwinds.push(FunctionUnwind {
            func_offset: offset,
            func_size: size,
            ops: function.cfi_ops,
        });
    }
    let relocations = function.relocations.into_iter();
    text.relocations.extend(relocations.map(|mut found| {
        found.offset += offset;
        found
    }));
}

#[cfg(test)]
mod tests {
    use super::assemble;
    use fol_types::tables::HashMap;

    const PLACES: &str = include_str!("../../../../fol-runtime/src/place.asm");
    const TEXTS: &str = include_str!("../../../../fol-runtime/src/str.asm");

    #[test]
    fn functions_lie_where_the_assembler_puts_them() {
        for source in [PLACES, TEXTS] {
            let module = asma::syntax::parse_module(source).expect("the module is valid");
            let mut expected = asma::assemble_module(&module).expect("the module assembles");
            let done = assemble(module, &HashMap::default());
            let mut found = done.expect("the module assembles").module;
            let sections = found.sections.iter_mut().chain(&mut expected.sections);
            let rows = sections.flat_map(|section| &mut section.unwinds);
            rows.for_each(|row| row.ops.clear());
            assert_eq!(found, expected);
        }
    }
}
