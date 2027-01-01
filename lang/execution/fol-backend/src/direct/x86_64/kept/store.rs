//! How kept code lies in a file, with the name of each symbol once.

use super::super::constants::{Constant, Constants};
use super::super::places::{Call, SourceFile};
use super::{Function, KeptCode, Role};
use asma::ir::{AssembledFunction, CfiOp, RelocKind, Relocation};
use asma::target::Arch;
use fol_lower::{LoweredGlobalId, LoweredRoutineId};
use fol_types::bytes::{Reader, Writer};
use fol_types::tables::HashMap;

const RELOCATIONS: [RelocKind; 3] = [RelocKind::X86Pc32, RelocKind::X86Plt32, RelocKind::Abs64];
const ROLES: [Role; 3] = [Role::Body, Role::Inner, Role::Helper];

impl KeptCode {
    pub fn write(&self, out: &mut Writer) {
        out.data(&self.declarations);
        out.size(self.entry.0);
        out.flag(self.needs_runtime);
        out.flag(self.uses_tasks);
        out.number(u64::from(self.edits));
        out.list(&self.globals, |out, id| out.size(id.0));
        out.list(&self.files, |out, file| {
            out.data(file.path.as_bytes());
            out.data(&file.shown);
        });
        out.list(self.constants.list(), |out, constant| match constant {
            Constant::Text(text) => {
                out.byte(0);
                out.data(text);
            }
            Constant::Number(number) => {
                out.byte(1);
                out.number(*number);
            }
        });
        let mut symbols = Vec::new();
        let mut known = HashMap::default();
        for found in self.functions.iter().flat_map(|one| &one.code.relocations) {
            known.entry(found.symbol.as_str()).or_insert_with(|| {
                symbols.push(found.symbol.as_str());
                symbols.len() - 1
            });
        }
        out.list(symbols, Writer::data);
        out.list(&self.functions, |out, one| write_function(out, one, &known));
    }

    /// Reads the code that `write` gave, or nothing for other bytes.
    pub fn read(from: &mut Reader<'_>) -> Option<Self> {
        let mut code = Self {
            declarations: from.text()?,
            entry: routine(from)?,
            needs_runtime: from.flag()?,
            uses_tasks: from.flag()?,
            edits: from.number()?.try_into().ok()?,
            globals: from.list(|from| Some(LoweredGlobalId(from.size()?)))?,
            files: from.list(|from| {
                Some(SourceFile {
                    path: from.text()?.into(),
                    shown: from.text()?,
                })
            })?,
            constants: Constants::default(),
            functions: Vec::new(),
        };
        let constants: Vec<Constant> = from.list(|from| {
            Some(match from.byte()? {
                0 => Constant::Text(from.data()?.to_vec()),
                1 => Constant::Number(from.number()?),
                _ => return None,
            })
        })?;
        for constant in constants {
            code.constants.name(constant);
        }
        let symbols: Vec<String> = from.list(Reader::text)?;
        code.functions = from.list(|from| read_function(from, &symbols))?;
        Some(code)
    }
}

fn routine(from: &mut Reader<'_>) -> Option<LoweredRoutineId> {
    Some(LoweredRoutineId(from.size()?))
}

fn write_function(out: &mut Writer, function: &Function, symbols: &HashMap<&str, usize>) {
    let code = &function.code;
    out.data(&code.name);
    let role = ROLES.iter().position(|role| *role == function.role);
    out.size(role.expect("every role is listed"));
    out.size(function.owner.map_or(0, |owner| owner.0 + 1));
    out.list(&function.inlined, |out, id| out.size(id.0));
    out.data(&code.bytes);
    out.list(&code.relocations, |out, found| {
        let kind = RELOCATIONS.iter().position(|kind| *kind == found.kind);
        out.size(kind.expect("every kind of x86-64 is listed"));
        out.number(found.offset);
        out.size(symbols[found.symbol.as_str()]);
        out.signed(found.addend);
    });
    out.list(&code.cfi_ops, write_step);
    out.list(&function.calls, |out, call| {
        out.flag(call.direct);
        out.number(u64::from(call.place));
    });
}

fn read_function(from: &mut Reader<'_>, symbols: &[String]) -> Option<Function> {
    let name = from.text()?;
    let role = *ROLES.get(from.size()?)?;
    let owner = from.size()?.checked_sub(1).map(LoweredRoutineId);
    let inlined = from.list(routine)?;
    let bytes = from.data()?.to_vec();
    let relocations = from.list(|from| {
        Some(Relocation {
            kind: *RELOCATIONS.get(from.size()?)?,
            offset: from.number()?,
            symbol: symbols.get(from.size()?)?.clone(),
            addend: from.signed()?,
        })
    })?;
    let code = AssembledFunction {
        export: name == super::ENTRY,
        name,
        arch: Arch::X86_64,
        bytes,
        relocations,
        cfi_ops: from.list(read_step)?,
    };
    let calls = from.list(|from| {
        Some(Call {
            direct: from.flag()?,
            place: from.number()?.try_into().ok()?,
        })
    })?;
    Some(Function {
        code,
        role,
        owner,
        inlined,
        calls,
    })
}

/// Writes a step of the unwind rows as its kind, its register, its place and a
/// number.
fn write_step(out: &mut Writer, step: &CfiOp) {
    let (kind, reg, offset, value) = match *step {
        CfiOp::DefCfaOffset { offset, cfa_offset } => (0, 0, offset, cfa_offset as i64),
        CfiOp::DefCfa {
            offset,
            reg,
            cfa_offset,
        } => (1, reg, offset, cfa_offset as i64),
        CfiOp::RegOffset {
            offset,
            reg,
            cfa_rel,
        } => (2, reg, offset, cfa_rel),
        CfiOp::Restore { offset, reg } => (3, reg, offset, 0),
        CfiOp::RememberState { offset } => (4, 0, offset, 0),
        CfiOp::RestoreState { offset } => (5, 0, offset, 0),
    };
    out.byte(kind);
    out.byte(reg);
    out.number(u64::from(offset));
    out.signed(value);
}

fn read_step(from: &mut Reader<'_>) -> Option<CfiOp> {
    let (kind, reg) = (from.byte()?, from.byte()?);
    let offset = from.number()?.try_into().ok()?;
    let value = from.signed()?;
    let cfa_offset = value as u64;
    Some(match kind {
        0 => CfiOp::DefCfaOffset { offset, cfa_offset },
        1 => CfiOp::DefCfa {
            offset,
            reg,
            cfa_offset,
        },
        2 => CfiOp::RegOffset {
            offset,
            reg,
            cfa_rel: value,
        },
        3 => CfiOp::Restore { offset, reg },
        4 => CfiOp::RememberState { offset },
        5 => CfiOp::RestoreState { offset },
        _ => return None,
    })
}
