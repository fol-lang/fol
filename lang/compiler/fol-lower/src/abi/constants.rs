//! The constants that a header defines for C.

use super::expand::AbiProblem;
use super::surface::find_by_path;
use crate::control::LoweredOperand;
use crate::types::{LoweredBuiltinType, LoweredType};
use crate::{LoweredGlobal, LoweredGlobalInit, LoweredWorkspace};
use fol_abi::{
    AbiConstant, AbiMutability, AbiType, AbiTypeId, AbiTypeTable, ConstantDeclaration,
    ForeignInterfaceTemplate,
};

/// The value that a constant has at build time, also through others.
fn value_of<'a>(
    workspace: &'a LoweredWorkspace,
    global: &'a LoweredGlobal,
) -> Option<&'a LoweredOperand> {
    let mut init = global.initializer.as_ref()?;
    for _ in 0..64 {
        let (package, symbol) = match init {
            LoweredGlobalInit::Operand(operand) => return Some(operand),
            LoweredGlobalInit::GlobalRef { package, symbol } => (package, symbol),
            _ => return None,
        };
        let mut packages = workspace.packages();
        let owner = packages.find(|one| one.identity == *package)?;
        let mut globals = owner.global_decls.values();
        let next = globals.find(|one| one.symbol_id == *symbol)?;
        init = next.initializer.as_ref()?;
    }
    None
}

/// The type and the text of a constant, or why C cannot have it.
fn projected(
    workspace: &LoweredWorkspace,
    global: &LoweredGlobal,
    types: &mut AbiTypeTable,
) -> Result<(AbiTypeId, String), String> {
    let Some(value) = value_of(workspace, global) else {
        return Err("its value is not one number, flag, character or text".to_string());
    };
    let table = workspace.type_table();
    let scalar = |interned: &mut AbiTypeTable| {
        let records = super::AbiRecordMap::new();
        let described = super::describe(table, &records, global.type_id);
        let position = fol_abi::AbiPosition::Parameter;
        match fol_abi::verify_type_at("value", &described, position).first() {
            Some(found) => Err(found.rejection.to_string()),
            None => super::intern(interned, table, &records, global.type_id)
                .ok_or_else(|| "its type has no C form".to_string()),
        }
    };
    let Some(LoweredType::Builtin(ty)) = table.get(global.type_id) else {
        return Err("its type is not a number, a flag, a character or text".to_string());
    };
    let written = match value {
        LoweredOperand::Str(value) if value.contains('\0') => {
            return Err("its text has a zero inside, where C ends it".to_string());
        }
        LoweredOperand::Str(value) => {
            let mutability = AbiMutability::Const;
            return Ok((types.intern(AbiType::CString { mutability }), value.clone()));
        }
        LoweredOperand::Int(value) => value.to_string(),
        LoweredOperand::UInt(value) => value.to_string(),
        LoweredOperand::Bool(value) => value.to_string(),
        LoweredOperand::Char(value) => u32::from(*value).to_string(),
        LoweredOperand::Float(bits) => {
            let value = f64::from_bits(*bits);
            if !value.is_finite() {
                return Err("its value is not a finite number".to_string());
            }
            match ty {
                LoweredBuiltinType::Float(fol_types::FloatWidth::F32) => {
                    format!("{:?}", value as f32)
                }
                _ => format!("{value:?}"),
            }
        }
        LoweredOperand::Nil | LoweredOperand::Local(_) | LoweredOperand::Global(_) => {
            return Err("its value is not known at build time".to_string());
        }
    };
    Ok((scalar(types)?, written))
}

/// Adds the declared constants to the surface.
pub(super) fn add_constants(
    workspace: &LoweredWorkspace,
    declared: &[ConstantDeclaration],
    template: &mut ForeignInterfaceTemplate,
) -> Vec<AbiProblem> {
    let mut problems = Vec::new();
    let mut taken: std::collections::BTreeSet<String> = template
        .routines
        .iter()
        .map(|one| one.symbol.clone())
        .chain(template.releases.iter().map(|one| one.symbol.clone()))
        .collect();
    for request in declared {
        let ConstantDeclaration { constant, symbol } = request;
        let mut refuse = |why: String| {
            let text = format!("constant '{constant}' cannot be '{symbol}' in C: {why}");
            problems.push(AbiProblem::new(text));
        };
        if let Some(reason) = fol_abi::classify_external_symbol(symbol) {
            refuse(reason.to_string());
            continue;
        }
        if !taken.insert(symbol.clone()) {
            refuse("the library uses this name already".to_string());
            continue;
        }
        let found = find_by_path(workspace, constant, |package| {
            let globals = package.global_decls.values();
            globals
                .map(|global| (global.name.as_str(), Some(global.source_unit_id), global))
                .collect()
        });
        let Some((_, global)) = found.filter(|(_, global)| !global.mutable) else {
            refuse("no constant has this name".to_string());
            continue;
        };
        match projected(workspace, global, &mut template.types) {
            Ok((type_id, value)) => template.constants.push(AbiConstant {
                name: symbol.clone(),
                type_id,
                value,
            }),
            Err(why) => refuse(why),
        }
    }
    problems
}
