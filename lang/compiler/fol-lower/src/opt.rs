//! Lightweight backend-side IR optimizations (scalar constant folding and
//! constant branch folding). Runs after proof reflection so proof models see
//! un-altered user locals and CFGs.

use crate::{
    LoweredBinaryOp, LoweredBuiltinType, LoweredInstrKind, LoweredLocalId, LoweredOperand,
    LoweredPlaceProj, LoweredRoutine, LoweredTerminator, LoweredType, LoweredTypeTable,
    LoweredUnaryOp, LoweredWorkspace,
};
use fol_types::IntWidth;

/// Runs lightweight scalar constant folding across every routine in `workspace`.
pub fn optimize_workspace(workspace: &mut LoweredWorkspace) {
    let type_table = workspace.type_table().clone();
    let pointer_width = workspace.pointer_width();
    for package in workspace.packages_mut() {
        for routine in package.routine_decls.values_mut() {
            optimize_routine(routine, &type_table, pointer_width);
        }
    }
}

pub fn optimize_routine(
    routine: &mut LoweredRoutine,
    type_table: &LoweredTypeTable,
    pointer_width: u16,
) {
    let local_count = routine.locals.len();
    if local_count == 0 || routine.instructions.is_empty() {
        return;
    }

    // Track locals written more than once or mutated/borrowed in place.
    let mut def_count = vec![0u32; local_count];
    for &param in &routine.params {
        if param.0 < local_count {
            def_count[param.0] = def_count[param.0].saturating_add(2);
        }
    }
    for instr in routine.instructions.iter() {
        if let Some(res) = instr.result {
            if res.0 < local_count {
                def_count[res.0] = def_count[res.0].saturating_add(1);
            }
        }
        match &instr.kind {
            LoweredInstrKind::StoreLocal { local, .. }
            | LoweredInstrKind::StoreField { base: local, .. }
            | LoweredInstrKind::StoreIndex { base: local, .. }
            | LoweredInstrKind::ContainerMutate { base: local, .. }
            | LoweredInstrKind::RelationOp { base: local, .. }
            | LoweredInstrKind::StoreMutexValue { mutex: local, .. }
            | LoweredInstrKind::ConstructBorrow { owner: local, .. } => {
                if local.0 < local_count {
                    def_count[local.0] = def_count[local.0].saturating_add(2);
                }
            }
            _ => {}
        }
    }

    let mut const_vals: Vec<Option<LoweredOperand>> = vec![None; local_count];
    for instr in routine.instructions.iter() {
        if let (Some(res), LoweredInstrKind::Const(op)) = (instr.result, &instr.kind) {
            if res.0 < local_count && def_count[res.0] == 1 {
                const_vals[res.0] = Some(op.clone());
            }
        }
    }

    // Iteratively fold scalar unary/binary operations over single-def constants.
    let mut changed = true;
    while changed {
        changed = false;
        for instr in routine.instructions.iter_mut() {
            let Some(res) = instr.result else {
                continue;
            };
            if res.0 >= local_count || def_count[res.0] != 1 {
                continue;
            }
            let res_type = routine
                .locals
                .get(res)
                .and_then(|l| l.type_id)
                .and_then(|id| type_table.get(id));
            let folded = match &instr.kind {
                LoweredInstrKind::UnaryOp { op, operand } => const_vals
                    .get(operand.0)
                    .and_then(|v| v.as_ref())
                    .and_then(|v| fold_unary(*op, v, res_type, pointer_width)),
                LoweredInstrKind::BinaryOp { op, left, right } => {
                    match (
                        const_vals.get(left.0).and_then(|v| v.as_ref()),
                        const_vals.get(right.0).and_then(|v| v.as_ref()),
                    ) {
                        (Some(lhs), Some(rhs)) => {
                            let op_type = routine
                                .locals
                                .get(*left)
                                .and_then(|l| l.type_id)
                                .and_then(|id| type_table.get(id));
                            fold_binary(*op, lhs, rhs, op_type, res_type, pointer_width)
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some(val) = folded {
                instr.kind = LoweredInstrKind::Const(val.clone());
                const_vals[res.0] = Some(val);
                changed = true;
            }
        }
    }

    // Fold branches whose condition is a known single-def boolean constant.
    for block in routine.blocks.iter_mut() {
        if let Some(LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        }) = block.terminator
        {
            if let Some(Some(LoweredOperand::Bool(flag))) = const_vals.get(condition.0) {
                block.terminator = Some(LoweredTerminator::Jump {
                    target: if *flag { then_block } else { else_block },
                });
            }
        }
    }

    // Remove dead pure unnamed constant definitions folded away above.
    let mut used = vec![false; local_count];
    for instr in routine.instructions.iter() {
        mark_instr_reads(&instr.kind, &mut used);
    }
    for block in routine.blocks.iter() {
        if let Some(term) = &block.terminator {
            mark_term_reads(term, &mut used);
        }
    }
    for block in routine.blocks.iter_mut() {
        block.instructions.retain(|instr_id| {
            let Some(instr) = routine.instructions.get(*instr_id) else {
                return true;
            };
            let LoweredInstrKind::Const(_) = &instr.kind else {
                return true;
            };
            let Some(res) = instr.result else {
                return false;
            };
            let is_unnamed = routine
                .locals
                .get(res)
                .is_some_and(|local| local.name.is_none());
            if res.0 < local_count && is_unnamed && !used[res.0] && def_count[res.0] == 1 {
                return false;
            }
            true
        });
    }
}

fn int_bounds(width: IntWidth, pointer_width: u16) -> Option<(i128, i128)> {
    match width {
        IntWidth::I8 => Some((i8::MIN as i128, i8::MAX as i128)),
        IntWidth::I16 => Some((i16::MIN as i128, i16::MAX as i128)),
        IntWidth::I32 => Some((i32::MIN as i128, i32::MAX as i128)),
        IntWidth::I64 => Some((i64::MIN as i128, i64::MAX as i128)),
        IntWidth::I128 => Some((i128::MIN, i128::MAX)),
        IntWidth::Arch => {
            if pointer_width == 32 {
                Some((i32::MIN as i128, i32::MAX as i128))
            } else {
                Some((i64::MIN as i128, i64::MAX as i128))
            }
        }
        IntWidth::U8 => Some((0, u8::MAX as i128)),
        IntWidth::U16 => Some((0, u16::MAX as i128)),
        IntWidth::U32 => Some((0, u32::MAX as i128)),
        IntWidth::U64 => Some((0, u64::MAX as i128)),
        IntWidth::UArch => {
            if pointer_width == 32 {
                Some((0, u32::MAX as i128))
            } else {
                Some((0, u64::MAX as i128))
            }
        }
        IntWidth::U128 => None,
    }
}

fn fits_int(val: i128, ty: Option<&LoweredType>, pointer_width: u16) -> bool {
    let Some(LoweredType::Builtin(LoweredBuiltinType::Int(width))) = ty else {
        return false;
    };
    int_bounds(*width, pointer_width).is_some_and(|(lo, hi)| val >= lo && val <= hi)
}

fn fold_unary(
    op: LoweredUnaryOp,
    operand: &LoweredOperand,
    res_type: Option<&LoweredType>,
    pointer_width: u16,
) -> Option<LoweredOperand> {
    match (op, operand) {
        (LoweredUnaryOp::Not, LoweredOperand::Bool(b)) => Some(LoweredOperand::Bool(!b)),
        (LoweredUnaryOp::Neg, LoweredOperand::Int(v)) => {
            let neg = v.checked_neg()?;
            fits_int(neg, res_type, pointer_width).then_some(LoweredOperand::Int(neg))
        }
        _ => None,
    }
}

fn fold_binary(
    op: LoweredBinaryOp,
    lhs: &LoweredOperand,
    rhs: &LoweredOperand,
    op_type: Option<&LoweredType>,
    res_type: Option<&LoweredType>,
    pointer_width: u16,
) -> Option<LoweredOperand> {
    match (lhs, rhs) {
        (LoweredOperand::Bool(a), LoweredOperand::Bool(b)) => match op {
            LoweredBinaryOp::And => Some(LoweredOperand::Bool(*a && *b)),
            LoweredBinaryOp::Or => Some(LoweredOperand::Bool(*a || *b)),
            LoweredBinaryOp::Xor => Some(LoweredOperand::Bool(*a ^ *b)),
            LoweredBinaryOp::Eq => Some(LoweredOperand::Bool(*a == *b)),
            LoweredBinaryOp::Ne => Some(LoweredOperand::Bool(*a != *b)),
            _ => None,
        },
        (LoweredOperand::Int(a), LoweredOperand::Int(b)) => {
            if !fits_int(*a, op_type, pointer_width) || !fits_int(*b, op_type, pointer_width) {
                return None;
            }
            match op {
                LoweredBinaryOp::Add => {
                    let v = a.checked_add(*b)?;
                    fits_int(v, res_type, pointer_width).then_some(LoweredOperand::Int(v))
                }
                LoweredBinaryOp::Sub => {
                    let v = a.checked_sub(*b)?;
                    fits_int(v, res_type, pointer_width).then_some(LoweredOperand::Int(v))
                }
                LoweredBinaryOp::Mul => {
                    let v = a.checked_mul(*b)?;
                    fits_int(v, res_type, pointer_width).then_some(LoweredOperand::Int(v))
                }
                LoweredBinaryOp::Eq => Some(LoweredOperand::Bool(a == b)),
                LoweredBinaryOp::Ne => Some(LoweredOperand::Bool(a != b)),
                LoweredBinaryOp::Lt => Some(LoweredOperand::Bool(a < b)),
                LoweredBinaryOp::Le => Some(LoweredOperand::Bool(a <= b)),
                LoweredBinaryOp::Gt => Some(LoweredOperand::Bool(a > b)),
                LoweredBinaryOp::Ge => Some(LoweredOperand::Bool(a >= b)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn mark(local: LoweredLocalId, used: &mut [bool]) {
    if local.0 < used.len() {
        used[local.0] = true;
    }
}

fn mark_place(path: &[LoweredPlaceProj], used: &mut [bool]) {
    for proj in path {
        if let LoweredPlaceProj::Index(idx) = proj {
            mark(*idx, used);
        }
    }
}

fn mark_instr_reads(kind: &LoweredInstrKind, used: &mut [bool]) {
    match kind {
        LoweredInstrKind::Const(_)
        | LoweredInstrKind::LoadGlobal { .. }
        | LoweredInstrKind::ProcessorYield
        | LoweredInstrKind::RoutineRef { .. } => {}
        LoweredInstrKind::LoadLocal { local }
        | LoweredInstrKind::DropLocal { local }
        | LoweredInstrKind::CheckRecoverable { operand: local }
        | LoweredInstrKind::UnwrapRecoverable { operand: local }
        | LoweredInstrKind::ExtractRecoverableError { operand: local }
        | LoweredInstrKind::StoreGlobal { value: local, .. }
        | LoweredInstrKind::AwaitEventual {
            eventual: local, ..
        }
        | LoweredInstrKind::InitChannel { channel: local }
        | LoweredInstrKind::ChannelSender { channel: local }
        | LoweredInstrKind::ChannelReceiver { channel: local }
        | LoweredInstrKind::ChannelReceiveOptional { channel: local }
        | LoweredInstrKind::ChannelTryReceive { channel: local }
        | LoweredInstrKind::ChannelIsClosed { channel: local }
        | LoweredInstrKind::MutexLock { mutex: local }
        | LoweredInstrKind::MutexUnlock { mutex: local }
        | LoweredInstrKind::OptionalHasValue { operand: local }
        | LoweredInstrKind::LengthOf { operand: local }
        | LoweredInstrKind::TypeNameOf { operand: local }
        | LoweredInstrKind::SizeOfValue { operand: local }
        | LoweredInstrKind::ConstructOwned { value: local, .. }
        | LoweredInstrKind::ConsumeOwned { value: local }
        | LoweredInstrKind::ReadBorrow { borrow: local }
        | LoweredInstrKind::ConstructPointer { value: local, .. }
        | LoweredInstrKind::WeakDowngrade { pointer: local, .. }
        | LoweredInstrKind::WeakUpgrade { pointer: local, .. }
        | LoweredInstrKind::DerefPointer { pointer: local, .. }
        | LoweredInstrKind::GiveBackBorrow { borrow: local }
        | LoweredInstrKind::FieldAccess { base: local, .. }
        | LoweredInstrKind::FinalizeEach {
            container: local, ..
        }
        | LoweredInstrKind::Cast { operand: local, .. }
        | LoweredInstrKind::UnwrapShell { operand: local }
        | LoweredInstrKind::UnaryOp { operand: local, .. } => mark(*local, used),
        LoweredInstrKind::StoreLocal { value, .. } => mark(*value, used),
        LoweredInstrKind::StoreField {
            base, path, value, ..
        } => {
            mark(*base, used);
            mark_place(path, used);
            mark(*value, used);
        }
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            mark(*base, used);
            mark_place(path, used);
            mark(*index, used);
            mark(*value, used);
        }
        LoweredInstrKind::ContainerMutate {
            base, path, args, ..
        } => {
            mark(*base, used);
            mark_place(path, used);
            for &a in args {
                mark(a, used);
            }
        }
        LoweredInstrKind::ReadPlace { base, path }
        | LoweredInstrKind::LengthOfPlace { base, path }
        | LoweredInstrKind::ConstructBorrow {
            owner: base, path, ..
        } => {
            mark(*base, used);
            mark_place(path, used);
        }
        LoweredInstrKind::Call { args, .. }
        | LoweredInstrKind::SpawnCall { args, .. }
        | LoweredInstrKind::AsyncCall { args, .. }
        | LoweredInstrKind::IntrinsicCall { args, .. }
        | LoweredInstrKind::RuntimeHook { args, .. }
        | LoweredInstrKind::ConstructLinear { elements: args, .. }
        | LoweredInstrKind::ConstructSet { members: args, .. }
        | LoweredInstrKind::ClosureRef { env: args, .. }
        | LoweredInstrKind::ConstraintCall { args, .. } => {
            for &a in args {
                mark(a, used);
            }
        }
        LoweredInstrKind::ForeignCall(fc) => {
            for &a in &fc.args {
                mark(a, used);
            }
        }
        LoweredInstrKind::CallIndirect { callee, args, .. } => {
            mark(*callee, used);
            for &a in args {
                mark(a, used);
            }
        }
        LoweredInstrKind::ChannelSend { channel, value }
        | LoweredInstrKind::StoreMutexValue {
            mutex: channel,
            value,
        }
        | LoweredInstrKind::StoreDeref {
            pointer: channel,
            value,
        }
        | LoweredInstrKind::IndexAccess {
            container: channel,
            index: value,
        }
        | LoweredInstrKind::BinaryOp {
            left: channel,
            right: value,
            ..
        } => {
            mark(*channel, used);
            mark(*value, used);
        }
        LoweredInstrKind::SliceAccess {
            container,
            start,
            end,
        } => {
            mark(*container, used);
            mark(*start, used);
            mark(*end, used);
        }
        LoweredInstrKind::ConstructRecord { fields, .. } => {
            for &(_, local) in fields {
                mark(local, used);
            }
        }
        LoweredInstrKind::ConstructEntry { payload, .. }
        | LoweredInstrKind::ConstructOptional { value: payload, .. }
        | LoweredInstrKind::ConstructError { value: payload, .. } => {
            if let Some(local) = payload {
                mark(*local, used);
            }
        }
        LoweredInstrKind::ConstructMap { entries, .. } => {
            for &(k, v) in entries {
                mark(k, used);
                mark(v, used);
            }
        }
        LoweredInstrKind::ConstructRelation { tuples, .. } => {
            for tuple in tuples {
                for &v in tuple {
                    mark(v, used);
                }
            }
        }
        LoweredInstrKind::RelationOp { base, values, .. } => {
            mark(*base, used);
            for &v in values {
                mark(v, used);
            }
        }
        LoweredInstrKind::Query(q) => {
            if let crate::LoweredQueryRelation::Value(local) = q.relation {
                mark(local, used);
            }
            for &a in q.rel_args.iter().chain(q.args.iter()) {
                mark(a, used);
            }
        }
    }
}

fn mark_term_reads(term: &LoweredTerminator, used: &mut [bool]) {
    match term {
        LoweredTerminator::Jump { .. } | LoweredTerminator::Unreachable => {}
        LoweredTerminator::Branch { condition, .. } => mark(*condition, used),
        LoweredTerminator::Switch { scrutinee, .. } => mark(*scrutinee, used),
        LoweredTerminator::Return { value }
        | LoweredTerminator::Report { value }
        | LoweredTerminator::Panic { value } => {
            if let Some(local) = value {
                mark(*local, used);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::optimize_routine;
    use crate::{
        LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredInstr,
        LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredOperand,
        LoweredRoutine, LoweredRoutineId, LoweredTerminator, LoweredTypeTable,
    };
    use fol_types::IntWidth;

    #[test]
    fn lowered_instr_kind_stays_compact() {
        assert!(
            std::mem::size_of::<LoweredInstrKind>() <= 80,
            "LoweredInstrKind grew to {} bytes",
            std::mem::size_of::<LoweredInstrKind>()
        );
    }

    #[test]
    fn folds_scalar_constants_and_constant_branches() {
        let mut table = LoweredTypeTable::new();
        let int_ty = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let bool_ty = table.intern_builtin(LoweredBuiltinType::Bool);
        let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "fold", LoweredBlockId(0));
        let l0 = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(int_ty),
            name: None,
        });
        let l1 = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(int_ty),
            name: None,
        });
        let l2 = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(int_ty),
            name: None,
        });
        let l3 = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(bool_ty),
            name: None,
        });
        let i0 = routine.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(l0),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(20)),
        });
        let i1 = routine.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(l1),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(22)),
        });
        let i2 = routine.instructions.push(LoweredInstr {
            id: LoweredInstrId(2),
            result: Some(l2),
            kind: LoweredInstrKind::BinaryOp {
                op: LoweredBinaryOp::Add,
                left: l0,
                right: l1,
            },
        });
        let i3 = routine.instructions.push(LoweredInstr {
            id: LoweredInstrId(3),
            result: Some(l3),
            kind: LoweredInstrKind::BinaryOp {
                op: LoweredBinaryOp::Eq,
                left: l2,
                right: l2,
            },
        });
        let b0 = LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![i0, i1, i2, i3],
            terminator: Some(LoweredTerminator::Branch {
                condition: l3,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(2),
            }),
        };
        let b1 = LoweredBlock {
            id: LoweredBlockId(1),
            instructions: Vec::new(),
            terminator: Some(LoweredTerminator::Return { value: Some(l2) }),
        };
        let b2 = LoweredBlock {
            id: LoweredBlockId(2),
            instructions: Vec::new(),
            terminator: Some(LoweredTerminator::Return { value: Some(l2) }),
        };
        routine.blocks.push(b0);
        routine.blocks.push(b1);
        routine.blocks.push(b2);

        optimize_routine(&mut routine, &table, 64);

        assert_eq!(
            routine.instructions.get(i2).unwrap().kind,
            LoweredInstrKind::Const(LoweredOperand::Int(42))
        );
        assert_eq!(
            routine.blocks.get(LoweredBlockId(0)).unwrap().terminator,
            Some(LoweredTerminator::Jump {
                target: LoweredBlockId(1)
            })
        );
        assert_eq!(
            routine.blocks.get(LoweredBlockId(0)).unwrap().instructions,
            vec![i2]
        );
    }
}
