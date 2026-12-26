//! Native x86_64 code generation for FOL `log` / Datalog relations, strata, and clauses.

use super::emit::{
    mem_base, mem_rbp, mem_rsp, reg32, reg64, reg8, FnBuilder, R10, R11, R12, R8, R9, RAX, RBP,
    RBX, RCX, RDI, RDX, RSI, RSP, SYSV_GPR_ARGS,
};
use super::{make_asma_function, ModuleContext};
use crate::direct::layout::{
    align_up, checked_align_up, column_row_layout, column_type_layout, ParamLoc, ReturnLoc,
    RoutineAbi, RowLayout, ValueClass,
};
use crate::{BackendError, BackendErrorKind, BackendResult};
use asma::ir::{DataItem, Function, Operand};
use fol_logic::plan::{full_mask, ClausePlan, Mask, Op, Version};
use fol_logic::{
    ArithOp, CheckedProgram, Clause, CmpOp, ColumnType, Compare, Expr, Goal, IntType, Literal,
    RelId, RelationKind, Term, Value,
};
use fol_lower::{LoweredLogic, LoweredLogicStratum, LoweredRoutineId, LoweredType};
use fol_resolver::PackageIdentity;
use std::collections::BTreeMap;

pub fn logic_row_cmp_symbol(columns: &[ColumnType]) -> String {
    if columns.is_empty() {
        return "__fol_logic_cmp_empty".to_string();
    }
    let mut name = String::from("__fol_logic_cmp");
    for col in columns {
        name.push('_');
        name.push_str(match col {
            ColumnType::Int(IntType::I8) => "i8",
            ColumnType::Int(IntType::I16) => "i16",
            ColumnType::Int(IntType::I32) => "i32",
            ColumnType::Int(IntType::I64) => "i64",
            ColumnType::Int(IntType::I128) => "i128",
            ColumnType::Int(IntType::U8) => "u8",
            ColumnType::Int(IntType::U16) => "u16",
            ColumnType::Int(IntType::U32) => "u32",
            ColumnType::Int(IntType::U64) => "u64",
            ColumnType::Bol => "bol",
            ColumnType::Chr => "chr",
            ColumnType::Str => "str",
        });
    }
    name
}

pub fn logic_facts_symbol(pkg_id: usize, rel_id: RelId) -> String {
    format!("__fol_logic_facts_{}_{}", pkg_id, rel_id.0)
}

pub fn logic_comp_symbol(pkg_id: usize, component: usize) -> String {
    format!("__fol_logic_comp_{}_{}", pkg_id, component)
}

pub fn logic_relation_symbol(pkg_id: usize, rel_id: RelId) -> String {
    format!("__fol_logic_rel_{}_{}", pkg_id, rel_id.0)
}

pub fn logic_call_thunk_symbol(routine_id: LoweredRoutineId) -> String {
    format!("__fol_logic_call_thunk_{}", routine_id.0)
}

fn is_i64_pair_columns(columns: &[ColumnType]) -> bool {
    matches!(
        columns,
        [ColumnType::Int(IntType::I64), ColumnType::Int(IntType::I64)]
    )
}

fn is_i64_key_columns(columns: &[ColumnType]) -> bool {
    matches!(columns, [ColumnType::Int(IntType::I64)])
}

pub fn emit_rel_new(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    columns: &[ColumnType],
    row_layout: &RowLayout,
) {
    if is_i64_pair_columns(columns) {
        b.call_sym("fol_rt_rel_new_i64_pair");
    } else {
        let cmp_sym = ctx.queue_logic_row_cmp(columns);
        b.mov_ri(RDI, row_layout.size as i64);
        b.mov_ri(RSI, row_layout.align.max(1) as i64);
        b.lea_sym(RDX, cmp_sym);
        b.call_sym("fol_rt_rel_new");
    }
}

fn emit_rec_new(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    columns: &[ColumnType],
    row_layout: &RowLayout,
) {
    if is_i64_pair_columns(columns) {
        b.call_sym("fol_rt_rec_new_i64_pair");
    } else {
        let cmp_sym = ctx.queue_logic_row_cmp(columns);
        b.mov_ri(RDI, row_layout.size as i64);
        b.mov_ri(RSI, row_layout.align.max(1) as i64);
        b.lea_sym(RDX, cmp_sym);
        b.call_sym("fol_rt_rec_new");
    }
}

fn emit_rel_index_new(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    key_cols: &[ColumnType],
    key_layout: &RowLayout,
    row_layout: &RowLayout,
) {
    if is_i64_key_columns(key_cols) {
        b.mov_ri(RDI, row_layout.size as i64);
        b.mov_ri(RSI, row_layout.align.max(1) as i64);
        b.call_sym("fol_rt_rel_index_new_i64_key");
    } else {
        let key_cmp = ctx.queue_logic_row_cmp(key_cols);
        b.mov_ri(RDI, key_layout.size as i64);
        b.mov_ri(RSI, key_layout.align.max(1) as i64);
        b.lea_sym(RDX, key_cmp);
        b.mov_ri(RCX, row_layout.size as i64);
        b.mov_ri(R8, row_layout.align.max(1) as i64);
        b.call_sym("fol_rt_rel_index_new");
    }
}

fn emit_once_slot(ctx: &mut ModuleContext<'_>, sym: &str) {
    ctx.bss.data.push(DataItem::Align(8));
    ctx.bss.data.push(DataItem::Label {
        name: sym.to_string(),
        export: false,
    });
    ctx.bss.data.push(DataItem::Zero(16));
}

pub fn emit_all_logic(ctx: &mut ModuleContext<'_>) -> BackendResult<()> {
    let facts: Vec<(PackageIdentity, RelId)> =
        ctx.plan.reachable_logic_facts.iter().cloned().collect();
    for (pkg_id, rel_id) in facts {
        emit_facts_fn(ctx, &pkg_id, rel_id)?;
    }

    let components: Vec<(PackageIdentity, usize)> = ctx
        .plan
        .reachable_logic_components
        .iter()
        .cloned()
        .collect();
    for (pkg_id, comp_idx) in components {
        emit_component_and_relations(ctx, &pkg_id, comp_idx)?;
    }

    drain_logic_helpers(ctx)?;
    Ok(())
}

pub fn drain_logic_helpers(ctx: &mut ModuleContext<'_>) -> BackendResult<()> {
    loop {
        let mut did_work = false;
        let thunks: Vec<LoweredRoutineId> = ctx.pending_logic_call_thunks.drain(..).collect();
        for rid in thunks {
            did_work = true;
            let func = emit_logic_call_thunk(ctx, rid)?;
            ctx.text.functions.push(func);
        }
        let cmps: Vec<Vec<ColumnType>> = ctx.pending_logic_row_cmps.drain(..).collect();
        for cols in cmps {
            did_work = true;
            let func = emit_logic_row_cmp_fn(&cols)?;
            ctx.text.functions.push(func);
        }
        if !did_work {
            break;
        }
    }
    Ok(())
}

pub fn emit_logic_row_cmp_fn(columns: &[ColumnType]) -> BackendResult<Function> {
    let sym = logic_row_cmp_symbol(columns);
    let row_layout = column_row_layout(columns)?;
    let mut b = FnBuilder::new(sym.clone());
    b.emit_prologue(0);
    if columns.is_empty() {
        b.mov_ri(RAX, 0);
        b.emit_epilogue(0);
        return Ok(make_asma_function(sym, false, b.items));
    }

    b.mov_rr(RBX, RDI);
    b.mov_rr(R12, RSI);
    let epi = b.epilogue_label.clone();
    let lt_lbl = b.fresh_label("rcmp_lt");
    let gt_lbl = b.fresh_label("rcmp_gt");
    let mut used_lt_gt = false;

    for (idx, &col) in columns.iter().enumerate() {
        let off = row_layout.offsets[idx] as i64;
        let col_layout = row_layout.col_layouts[idx];
        match col {
            ColumnType::Str => {
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_base(RBX, off, Some(64))),
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RSI)),
                    Operand::Mem(mem_base(RBX, off + 8, Some(64))),
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDX)),
                    Operand::Mem(mem_base(R12, off, Some(64))),
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Mem(mem_base(R12, off + 8, Some(64))),
                );
                b.call_sym("fol_rt_str_cmp");
                b.emit2("test", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
                b.jcc_label("jnz", epi.clone());
            }
            ColumnType::Int(IntType::I128) => {
                used_lt_gt = true;
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(RBX, off + 8, Some(64))),
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Mem(mem_base(R12, off + 8, Some(64))),
                );
                b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.jcc_label("jl", lt_lbl.clone());
                b.jcc_label("jg", gt_lbl.clone());
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(RBX, off, Some(64))),
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Mem(mem_base(R12, off, Some(64))),
                );
                b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.jcc_label("jb", lt_lbl.clone());
                b.jcc_label("ja", gt_lbl.clone());
            }
            ColumnType::Int(int_ty) => {
                used_lt_gt = true;
                let signed = matches!(
                    int_ty,
                    IntType::I8 | IntType::I16 | IntType::I32 | IntType::I64
                );
                b.load_from_mem(RAX, RBX, off, col_layout);
                b.load_from_mem(RCX, R12, off, col_layout);
                b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.jcc_label(if signed { "jl" } else { "jb" }, lt_lbl.clone());
                b.jcc_label(if signed { "jg" } else { "ja" }, gt_lbl.clone());
            }
            ColumnType::Bol | ColumnType::Chr => {
                used_lt_gt = true;
                b.load_from_mem(RAX, RBX, off, col_layout);
                b.load_from_mem(RCX, R12, off, col_layout);
                b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                b.jcc_label("jb", lt_lbl.clone());
                b.jcc_label("ja", gt_lbl.clone());
            }
        }
    }

    b.mov_ri(RAX, 0);
    if used_lt_gt {
        b.jmp_label(epi.clone());
        b.label(lt_lbl);
        b.mov_ri(RAX, -1);
        b.jmp_label(epi);
        b.label(gt_lbl);
        b.mov_ri(RAX, 1);
    }
    b.emit_epilogue(0);
    Ok(make_asma_function(sym, false, b.items))
}

fn emit_facts_fn(
    ctx: &mut ModuleContext<'_>,
    package_id: &PackageIdentity,
    rel_id: RelId,
) -> BackendResult<()> {
    let pkg = ctx.workspace.package(package_id).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("missing logic package '{}'", package_id.display_name),
        )
    })?;
    let pkg_num = pkg.id.0;
    let logic = pkg.logic.as_ref().ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("package '{}' missing logic table", package_id.display_name),
        )
    })?;
    let rel = logic.program.program().relation(rel_id);
    let RelationKind::Facts(tuples) = &rel.kind else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("relation '{}' is not a fact base", rel.name),
        ));
    };
    let fn_sym = logic_facts_symbol(pkg_num, rel_id);

    if let Some(global) =
        crate::direct::relations::facts_global(ctx.workspace, package_id, logic, rel_id)
    {
        let glob_sym = ModuleContext::global_symbol(global.id);
        let mut b = FnBuilder::new(fn_sym.clone());
        b.emit_prologue(0);
        b.lea_sym(RAX, glob_sym);
        b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_base(RAX, 0, Some(64))),
        );
        b.emit_epilogue(0);
        ctx.text
            .functions
            .push(make_asma_function(fn_sym, false, b.items));
        return Ok(());
    }

    let columns = rel.column_types();
    let row_layout = column_row_layout(&columns)?;
    let slot_sym = format!("__fol_logic_facts_once_{}_{}", pkg_num, rel_id.0);
    let init_sym = format!("__fol_logic_facts_init_{}_{}", pkg_num, rel_id.0);
    emit_once_slot(ctx, &slot_sym);

    let tmp_bytes = align_up(row_layout.size.max(1), 16);
    let frame_size = if tuples.is_empty() { 0 } else { tmp_bytes };
    let row_off = -(16 + tmp_bytes as i64);

    let mut ib = FnBuilder::new(init_sym.clone());
    ib.emit_prologue(frame_size);
    emit_rel_new(ctx, &mut ib, &columns, &row_layout);
    ib.mov_rr(RBX, RAX);

    for tuple in tuples {
        if row_layout.size > 0 {
            ib.lea_rbp(R10, row_off);
            ib.emit_zero_bytes(R10, row_layout.size);
        }
        for (col_idx, (val, &col_ty)) in tuple.iter().zip(columns.iter()).enumerate() {
            emit_store_logic_value(
                ctx,
                &mut ib,
                val,
                col_ty,
                RBP,
                row_off + row_layout.offsets[col_idx] as i64,
            );
        }
        ib.mov_rr(RDI, RBX);
        ib.lea_rbp(RSI, row_off);
        ib.call_sym("fol_rt_rel_add");
    }

    ib.mov_rr(RAX, RBX);
    ib.emit_epilogue(frame_size);
    ctx.text
        .functions
        .push(make_asma_function(init_sym.clone(), false, ib.items));

    let mut gb = FnBuilder::new(fn_sym.clone());
    gb.emit_prologue(0);
    gb.lea_sym(RDI, slot_sym);
    gb.lea_sym(RSI, init_sym);
    gb.call_sym("fol_rt_logic_once_get_or_init");
    gb.emit_epilogue(0);
    ctx.text
        .functions
        .push(make_asma_function(fn_sym, false, gb.items));
    Ok(())
}

fn emit_component_and_relations(
    ctx: &mut ModuleContext<'_>,
    package_id: &PackageIdentity,
    comp_idx: usize,
) -> BackendResult<()> {
    let pkg = ctx.workspace.package(package_id).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("missing logic package '{}'", package_id.display_name),
        )
    })?;
    let pkg_num = pkg.id.0;
    let logic = pkg.logic.as_ref().ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("package '{}' missing logic table", package_id.display_name),
        )
    })?;
    let stratum = logic
        .strata
        .iter()
        .find(|s| s.component == comp_idx)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("missing logic component {comp_idx}"),
            )
        })?;

    let checked = &logic.program;
    let params = component_params(checked, stratum);
    let members = &stratum.relations;
    let comp_sym = logic_comp_symbol(pkg_num, comp_idx);

    if stratum.cached {
        let slot_sym = format!("__fol_logic_comp_once_{}_{}", pkg_num, comp_idx);
        let init_sym = format!("__fol_logic_comp_init_{}_{}", pkg_num, comp_idx);
        emit_once_slot(ctx, &slot_sym);

        let init_fn = emit_component_body(
            ctx,
            pkg_num,
            logic,
            stratum,
            &params,
            init_sym.clone(),
            true,
        )?;
        ctx.text.functions.push(init_fn);

        let mut gb = FnBuilder::new(comp_sym.clone());
        gb.emit_prologue(0);
        gb.lea_sym(RDI, slot_sym);
        gb.lea_sym(RSI, init_sym);
        gb.call_sym("fol_rt_logic_once_get_or_init");
        gb.emit_epilogue(0);
        ctx.text
            .functions
            .push(make_asma_function(comp_sym.clone(), false, gb.items));

        for (pos, &member) in members.iter().enumerate() {
            let rel_sym = logic_relation_symbol(pkg_num, member);
            let mut rb = FnBuilder::new(rel_sym.clone());
            rb.emit_prologue(0);
            rb.call_sym(comp_sym.clone());
            rb.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_base(RAX, (pos * 8) as i64, Some(64))),
            );
            rb.emit_epilogue(0);
            ctx.text
                .functions
                .push(make_asma_function(rel_sym, false, rb.items));
        }
    } else {
        let comp_fn = emit_component_body(
            ctx,
            pkg_num,
            logic,
            stratum,
            &params,
            comp_sym.clone(),
            false,
        )?;
        ctx.text.functions.push(comp_fn);

        for (pos, &member) in members.iter().enumerate() {
            let rel_sym = logic_relation_symbol(pkg_num, member);
            let func = emit_param_relation_wrapper(
                rel_sym,
                comp_sym.clone(),
                params.len(),
                members.len(),
                pos,
            );
            ctx.text.functions.push(func);
        }
    }

    Ok(())
}

fn emit_param_relation_wrapper(
    rel_sym: String,
    comp_sym: String,
    param_count: usize,
    member_count: usize,
    pos: usize,
) -> Function {
    let mut cursor = 16u64;
    let mut param_offs = Vec::with_capacity(param_count);
    for _ in 0..param_count {
        cursor = align_up(cursor + 8, 8);
        param_offs.push(-(cursor as i64));
    }
    let arr_bytes = (member_count.max(1) as u64) * 8;
    cursor = align_up(cursor + arr_bytes, 8);
    let arr_off = -(cursor as i64);
    let frame_size = align_up(cursor - 16, 16);

    let mut b = FnBuilder::new(rel_sym.clone());
    b.emit_prologue(frame_size);

    for (slot, &off) in param_offs.iter().enumerate() {
        if slot < 6 {
            b.store_gpr_to_mem(RBP, off, SYSV_GPR_ARGS[slot], 8);
        } else {
            let in_off = 16 + ((slot - 6) as i64) * 8;
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(in_off, Some(64))),
            );
            b.store_gpr_to_mem(RBP, off, RAX, 8);
        }
    }

    let total_out = 1 + param_count;
    let out_stack = align_up((total_out.saturating_sub(6) as u64) * 8, 16);
    if out_stack > 0 {
        b.emit_sub_rsp(out_stack);
    }
    for (slot, &off) in param_offs.iter().enumerate() {
        let out_idx = slot + 1;
        if out_idx >= 6 {
            let rsp_off = ((out_idx - 6) as i64) * 8;
            b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(off, Some(64))),
            );
            b.store_gpr_to_mem(RSP, rsp_off, RAX, 8);
        }
    }
    for (slot, &off) in param_offs.iter().enumerate() {
        let out_idx = slot + 1;
        if out_idx < 6 {
            b.emit2(
                "mov",
                Operand::Reg(reg64(SYSV_GPR_ARGS[out_idx])),
                Operand::Mem(mem_rbp(off, Some(64))),
            );
        }
    }
    b.lea_rbp(RDI, arr_off);
    b.call_sym(comp_sym);
    if out_stack > 0 {
        b.emit_add_rsp(out_stack);
    }

    for i in 0..member_count {
        if i == pos {
            continue;
        }
        b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rbp(arr_off + (i as i64) * 8, Some(64))),
        );
        b.call_sym("fol_rt_rel_drop");
    }

    b.emit2(
        "mov",
        Operand::Reg(reg64(RAX)),
        Operand::Mem(mem_rbp(arr_off + (pos as i64) * 8, Some(64))),
    );
    b.emit_epilogue(frame_size);
    make_asma_function(rel_sym, false, b.items)
}

fn component_params(checked: &CheckedProgram, stratum: &LoweredLogicStratum) -> Vec<RelId> {
    stratum
        .relations
        .first()
        .map(|first| checked.program().relation(*first).params().to_vec())
        .unwrap_or_default()
}

fn key_columns(arity: usize, mask: Mask) -> Vec<usize> {
    (0..arity)
        .filter(|column| mask & (1 << column) != 0)
        .collect()
}

fn key_column_types(columns: &[ColumnType], mask: Mask) -> Vec<ColumnType> {
    key_columns(columns.len(), mask)
        .into_iter()
        .map(|c| columns[c])
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Param(usize),
    Facts(RelId),
    Import(RelId),
    Cached(RelId),
    Instance(RelId, Vec<Source>),
    Member(RelId),
}

struct FrameCursor {
    cursor: u64,
}

impl FrameCursor {
    fn new() -> Self {
        Self { cursor: 16 }
    }

    fn alloc(&mut self, size: u64, align: u64) -> BackendResult<i64> {
        let align = align.max(1);
        let raw_end = self.cursor.checked_add(size.max(1)).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "logic frame overflow")
        })?;
        let end = checked_align_up(raw_end, align).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "logic frame overflow")
        })?;
        self.cursor = end;
        Ok(-(end as i64))
    }

    fn frame_size(&self) -> u64 {
        align_up(self.cursor - 16, 16)
    }
}

struct CompGen<'a, 'm> {
    ctx: &'a mut ModuleContext<'m>,
    pkg_num: usize,
    logic: &'m LoweredLogic,
    stratum: &'m LoweredLogicStratum,
    frame: FrameCursor,
    b: FnBuilder,
    param_slots: Vec<i64>,
    sources: BTreeMap<Source, i64>,
    instances: BTreeMap<(usize, Vec<i64>), (i64, usize)>,
    indexes: BTreeMap<(i64, Mask), i64>,
    rec_indexes: BTreeMap<(RelId, Mask), (i64, i64)>,
    member_slots: BTreeMap<RelId, i64>,
    owned_indexes: Vec<i64>,
    owned_inst_arrays: Vec<(i64, usize)>,
}

#[allow(clippy::too_many_arguments)]
fn emit_component_body<'m>(
    ctx: &mut ModuleContext<'m>,
    pkg_num: usize,
    logic: &'m LoweredLogic,
    stratum: &'m LoweredLogicStratum,
    params: &[RelId],
    fn_name: String,
    cached: bool,
) -> BackendResult<Function> {
    let mut g = CompGen {
        ctx,
        pkg_num,
        logic,
        stratum,
        frame: FrameCursor::new(),
        b: FnBuilder::new(fn_name.clone()),
        param_slots: Vec::with_capacity(params.len()),
        sources: BTreeMap::new(),
        instances: BTreeMap::new(),
        indexes: BTreeMap::new(),
        rec_indexes: BTreeMap::new(),
        member_slots: BTreeMap::new(),
        owned_indexes: Vec::new(),
        owned_inst_arrays: Vec::new(),
    };

    let out_arr_slot = g.frame.alloc(8, 8)?;
    if cached {
        let arr_bytes = (stratum.relations.len().max(1) as u64) * 8;
        g.b.mov_ri(RDI, arr_bytes as i64);
        g.b.mov_ri(RSI, 8);
        g.b.call_sym("fol_rt_alloc");
        g.b.store_gpr_to_mem(RBP, out_arr_slot, RAX, 8);
    } else {
        g.b.store_gpr_to_mem(RBP, out_arr_slot, RDI, 8);
        for slot in 0..params.len() {
            let p_off = g.frame.alloc(8, 8)?;
            g.param_slots.push(p_off);
            let arg_idx = slot + 1;
            if arg_idx < 6 {
                g.b.store_gpr_to_mem(RBP, p_off, SYSV_GPR_ARGS[arg_idx], 8);
            } else {
                let in_off = 16 + ((arg_idx - 6) as i64) * 8;
                g.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(in_off, Some(64))),
                );
                g.b.store_gpr_to_mem(RBP, p_off, RAX, 8);
            }
        }
    }

    // Pre-materialize all finished sources, indexes, and recursive indexes required by plans.
    g.prepare_plans()?;

    // Initialize member output / recursive relations.
    let program = g.logic.program.program();
    for &member in &stratum.relations {
        let cols = program.relation(member).column_types();
        let row_layout = column_row_layout(&cols)?;
        let slot = g.frame.alloc(8, 8)?;
        g.member_slots.insert(member, slot);
        if stratum.recursive {
            emit_rec_new(g.ctx, &mut g.b, &cols, &row_layout);
        } else {
            emit_rel_new(g.ctx, &mut g.b, &cols, &row_layout);
        }
        g.b.store_gpr_to_mem(RBP, slot, RAX, 8);
    }

    // Run non-delta initial clauses.
    for plan in &stratum.plans {
        if plan.delta.is_none() {
            g.emit_clause(plan)?;
        }
    }

    if stratum.recursive {
        let adv_slot = g.frame.alloc(1, 1)?;
        let loop_hdr = g.b.fresh_label("rec_lp");
        let loop_done = g.b.fresh_label("rec_dn");
        g.b.label(loop_hdr.clone());

        // Fold current recent rows into each recursive index's old_ix before advancing.
        let rec_idx_keys: Vec<(RelId, Mask, i64, i64)> = g
            .rec_indexes
            .iter()
            .map(|(&(m, mask), &(old_ix, delta_ix))| (m, mask, old_ix, delta_ix))
            .collect();
        for &(member, mask, old_ix, _) in &rec_idx_keys {
            g.emit_index_from_rec_recent(member, mask, old_ix)?;
        }

        // Advance every recursive member without short-circuiting.
        g.b.mov_ri(RAX, 0);
        g.b.store_gpr_to_mem(RBP, adv_slot, RAX, 1);
        for &member in &stratum.relations {
            let rec_slot = g.member_slots[&member];
            g.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(rec_slot, Some(64))),
            );
            g.b.call_sym("fol_rt_rec_advance");
            g.b.emit2(
                "or",
                Operand::Mem(mem_rbp(adv_slot, Some(8))),
                Operand::Reg(reg8(RAX)),
            );
        }
        g.b.emit2(
            "cmp",
            Operand::Mem(mem_rbp(adv_slot, Some(8))),
            Operand::Imm(0),
        );
        g.b.jcc_label("je", loop_done.clone());

        // Refresh each recursive index's delta_ix from the new recent rows.
        for &(member, mask, _, delta_ix) in &rec_idx_keys {
            g.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(delta_ix, Some(64))),
            );
            g.b.call_sym("fol_rt_rel_index_clear");
            g.emit_index_from_rec_recent(member, mask, delta_ix)?;
        }

        // Run semi-naive delta clauses.
        for plan in &stratum.plans {
            if plan.delta.is_some() {
                g.emit_clause(plan)?;
            }
        }

        g.b.jmp_label(loop_hdr);
        g.b.label(loop_done);

        // Complete every recursive relation into out_arr[pos].
        for (pos, &member) in stratum.relations.iter().enumerate() {
            let rec_slot = g.member_slots[&member];
            g.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(rec_slot, Some(64))),
            );
            g.b.call_sym("fol_rt_rec_complete");
            g.b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rbp(out_arr_slot, Some(64))),
            );
            g.b.store_gpr_to_mem(R10, (pos * 8) as i64, RAX, 8);
        }
    } else {
        for (pos, &member) in stratum.relations.iter().enumerate() {
            let out_slot = g.member_slots[&member];
            g.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(out_slot, Some(64))),
            );
            g.b.emit2(
                "mov",
                Operand::Reg(reg64(R10)),
                Operand::Mem(mem_rbp(out_arr_slot, Some(64))),
            );
            g.b.store_gpr_to_mem(R10, (pos * 8) as i64, RAX, 8);
        }
    }

    // Drop temporary indexes and instantiated sub-component outputs.
    for &ix_slot in &g.owned_indexes {
        g.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rbp(ix_slot, Some(64))),
        );
        g.b.call_sym("fol_rt_rel_index_drop");
    }
    for &(arr_slot, count) in &g.owned_inst_arrays {
        for i in 0..count {
            g.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(arr_slot + (i as i64) * 8, Some(64))),
            );
            g.b.call_sym("fol_rt_rel_drop");
        }
    }

    if cached {
        g.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rbp(out_arr_slot, Some(64))),
        );
    }

    let frame_size = g.frame.frame_size();
    let mut full = FnBuilder::new(fn_name.clone());
    full.emit_prologue(frame_size);
    full.items.extend(g.b.items);
    full.emit_epilogue(frame_size);
    Ok(make_asma_function(fn_name, false, full.items))
}

impl<'a, 'm> CompGen<'a, 'm> {
    fn checked(&self) -> &'m CheckedProgram {
        &self.logic.program
    }

    fn is_member(&self, relation: RelId) -> bool {
        self.stratum.recursive && self.stratum.relations.contains(&relation)
    }

    fn source_of(
        &self,
        owner: RelId,
        relation: RelId,
        rel_args: &[RelId],
    ) -> BackendResult<Source> {
        let program = self.checked().program();
        if self.is_member(relation) {
            return Ok(Source::Member(relation));
        }
        match &program.relation(relation).kind {
            RelationKind::Facts(_) => Ok(Source::Facts(relation)),
            RelationKind::Import => Ok(Source::Import(relation)),
            RelationKind::Param { .. } => program
                .relation(owner)
                .params()
                .iter()
                .position(|param| *param == relation)
                .map(Source::Param)
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "goal reads relation parameter of another rule set",
                    )
                }),
            RelationKind::Rules(rules) if rules.params.is_empty() => Ok(Source::Cached(relation)),
            RelationKind::Rules(_) => {
                let args = rel_args
                    .iter()
                    .map(|arg| self.source_of(owner, *arg, &[]))
                    .collect::<BackendResult<Vec<_>>>()?;
                Ok(Source::Instance(relation, args))
            }
        }
    }

    fn prepare_plans(&mut self) -> BackendResult<()> {
        let program = self.checked().program();
        for plan in &self.stratum.plans {
            let rules = program.relation(plan.relation).rules().ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "clause plan names a non-rule relation",
                )
            })?;
            let clause = &rules.clauses[plan.clause];
            for op in &plan.ops {
                match *op {
                    Op::Join {
                        literal,
                        bound: mask,
                        ..
                    } => {
                        let Literal::Goal(goal) = &clause.body[literal] else {
                            continue;
                        };
                        let cols = program.relation(goal.relation).column_types();
                        let source =
                            self.source_of(plan.relation, goal.relation, &goal.rel_args)?;
                        match &source {
                            Source::Member(member) => {
                                if mask != 0 && mask != full_mask(cols.len()) {
                                    self.ensure_rec_index(*member, &cols, mask)?;
                                }
                            }
                            finished => {
                                let src_slot = self.ensure_source(finished)?;
                                if mask != 0 && mask != full_mask(cols.len()) {
                                    self.ensure_finished_index(src_slot, &cols, mask)?;
                                }
                            }
                        }
                    }
                    Op::Anti {
                        literal,
                        bound: mask,
                    } => {
                        let Literal::Not(goal) = &clause.body[literal] else {
                            continue;
                        };
                        let cols = program.relation(goal.relation).column_types();
                        let source =
                            self.source_of(plan.relation, goal.relation, &goal.rel_args)?;
                        let src_slot = self.ensure_source(&source)?;
                        if mask != 0 && mask != full_mask(cols.len()) {
                            self.ensure_finished_index(src_slot, &cols, mask)?;
                        }
                    }
                    Op::Filter { .. } | Op::Assign { .. } => {}
                }
            }
        }
        Ok(())
    }

    fn ensure_source(&mut self, source: &Source) -> BackendResult<i64> {
        if let Some(&slot) = self.sources.get(source) {
            return Ok(slot);
        }
        let slot = self.frame.alloc(8, 8)?;
        match source {
            Source::Param(p_idx) => {
                let p_off = self.param_slots[*p_idx];
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(p_off, Some(64))),
                );
                self.b.store_gpr_to_mem(RBP, slot, RAX, 8);
            }
            Source::Facts(rel_id) => {
                let sym = logic_facts_symbol(self.pkg_num, *rel_id);
                self.b.call_sym(sym);
                self.b.store_gpr_to_mem(RBP, slot, RAX, 8);
            }
            Source::Import(rel_id) => {
                let import = self.logic.imports.get(rel_id).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "imported relation missing dependency mapping",
                    )
                })?;
                let dep_pkg = self.ctx.workspace.package(&import.package).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!(
                            "missing dependency package '{}'",
                            import.package.display_name
                        ),
                    )
                })?;
                let sym = if import.rules {
                    logic_relation_symbol(dep_pkg.id.0, import.relation)
                } else {
                    logic_facts_symbol(dep_pkg.id.0, import.relation)
                };
                self.b.call_sym(sym);
                self.b.store_gpr_to_mem(RBP, slot, RAX, 8);
            }
            Source::Cached(rel_id) => {
                let sym = logic_relation_symbol(self.pkg_num, *rel_id);
                self.b.call_sym(sym);
                self.b.store_gpr_to_mem(RBP, slot, RAX, 8);
            }
            Source::Instance(rel_id, args) => {
                let comp = self.checked().component_index(*rel_id).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "instantiated rule set has no component",
                    )
                })?;
                let mut arg_slots = Vec::with_capacity(args.len());
                for arg in args {
                    arg_slots.push(self.ensure_source(arg)?);
                }
                let key = (comp, arg_slots.clone());
                let (inst_arr_slot, _) = if let Some(&existing) = self.instances.get(&key) {
                    existing
                } else {
                    let member_count = self.checked().components()[comp].relations.len();
                    let arr_bytes = (member_count.max(1) as u64) * 8;
                    let arr_slot = self.frame.alloc(arr_bytes, 8)?;
                    let comp_sym = logic_comp_symbol(self.pkg_num, comp);
                    let total_out = 1 + arg_slots.len();
                    let out_stack = align_up((total_out.saturating_sub(6) as u64) * 8, 16);
                    if out_stack > 0 {
                        self.b.emit_sub_rsp(out_stack);
                    }
                    for (idx, &a_slot) in arg_slots.iter().enumerate() {
                        let out_idx = idx + 1;
                        if out_idx >= 6 {
                            let rsp_off = ((out_idx - 6) as i64) * 8;
                            self.b.emit2(
                                "mov",
                                Operand::Reg(reg64(RAX)),
                                Operand::Mem(mem_rbp(a_slot, Some(64))),
                            );
                            self.b.store_gpr_to_mem(RSP, rsp_off, RAX, 8);
                        }
                    }
                    for (idx, &a_slot) in arg_slots.iter().enumerate() {
                        let out_idx = idx + 1;
                        if out_idx < 6 {
                            self.b.emit2(
                                "mov",
                                Operand::Reg(reg64(SYSV_GPR_ARGS[out_idx])),
                                Operand::Mem(mem_rbp(a_slot, Some(64))),
                            );
                        }
                    }
                    self.b.lea_rbp(RDI, arr_slot);
                    self.b.call_sym(comp_sym);
                    if out_stack > 0 {
                        self.b.emit_add_rsp(out_stack);
                    }
                    self.instances.insert(key, (arr_slot, member_count));
                    self.owned_inst_arrays.push((arr_slot, member_count));
                    (arr_slot, member_count)
                };
                let pos = self.checked().components()[comp]
                    .relations
                    .iter()
                    .position(|m| m == rel_id)
                    .ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            "instantiated rule set missing from component",
                        )
                    })?;
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(inst_arr_slot + (pos as i64) * 8, Some(64))),
                );
                self.b.store_gpr_to_mem(RBP, slot, RAX, 8);
            }
            Source::Member(_) => {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "recursive member is not a finished source",
                ));
            }
        }
        self.sources.insert(source.clone(), slot);
        Ok(slot)
    }

    fn ensure_finished_index(
        &mut self,
        src_slot: i64,
        columns: &[ColumnType],
        mask: Mask,
    ) -> BackendResult<i64> {
        let key = (src_slot, mask);
        if let Some(&ix_slot) = self.indexes.get(&key) {
            return Ok(ix_slot);
        }
        let key_cols = key_column_types(columns, mask);
        let key_layout = column_row_layout(&key_cols)?;
        let row_layout = column_row_layout(columns)?;

        let ix_slot = self.frame.alloc(8, 8)?;
        emit_rel_index_new(self.ctx, &mut self.b, &key_cols, &key_layout, &row_layout);
        self.b.store_gpr_to_mem(RBP, ix_slot, RAX, 8);

        self.emit_populate_index(
            src_slot,
            ix_slot,
            "fol_rt_rel_len",
            "fol_rt_rel_get_at",
            columns,
            mask,
            &row_layout,
            &key_layout,
        )?;

        self.indexes.insert(key, ix_slot);
        self.owned_indexes.push(ix_slot);
        Ok(ix_slot)
    }

    fn ensure_rec_index(
        &mut self,
        member: RelId,
        columns: &[ColumnType],
        mask: Mask,
    ) -> BackendResult<(i64, i64)> {
        let key = (member, mask);
        if let Some(&pair) = self.rec_indexes.get(&key) {
            return Ok(pair);
        }
        let key_cols = key_column_types(columns, mask);
        let key_layout = column_row_layout(&key_cols)?;
        let row_layout = column_row_layout(columns)?;

        let old_slot = self.frame.alloc(8, 8)?;
        let delta_slot = self.frame.alloc(8, 8)?;
        for &slot in &[old_slot, delta_slot] {
            emit_rel_index_new(self.ctx, &mut self.b, &key_cols, &key_layout, &row_layout);
            self.b.store_gpr_to_mem(RBP, slot, RAX, 8);
            self.owned_indexes.push(slot);
        }
        self.rec_indexes.insert(key, (old_slot, delta_slot));
        Ok((old_slot, delta_slot))
    }

    fn emit_index_from_rec_recent(
        &mut self,
        member: RelId,
        mask: Mask,
        target_ix_slot: i64,
    ) -> BackendResult<()> {
        let columns = self.checked().program().relation(member).column_types();
        let key_cols = key_column_types(&columns, mask);
        let row_layout = column_row_layout(&columns)?;
        let key_layout = column_row_layout(&key_cols)?;
        let rec_slot = self.member_slots[&member];
        self.emit_populate_index(
            rec_slot,
            target_ix_slot,
            "fol_rt_rec_recent_len",
            "fol_rt_rec_recent_get_at",
            &columns,
            mask,
            &row_layout,
            &key_layout,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_populate_index(
        &mut self,
        src_slot: i64,
        ix_slot: i64,
        len_sym: &str,
        get_sym: &str,
        columns: &[ColumnType],
        mask: Mask,
        row_layout: &RowLayout,
        key_layout: &RowLayout,
    ) -> BackendResult<()> {
        let idx_slot = self.frame.alloc(8, 8)?;
        let len_slot = self.frame.alloc(8, 8)?;
        let row_buf = self.frame.alloc(row_layout.size, row_layout.align)?;
        let key_buf = self.frame.alloc(key_layout.size, key_layout.align)?;
        let key_cols = key_columns(columns.len(), mask);

        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rbp(src_slot, Some(64))),
        );
        self.b.call_sym(len_sym);
        self.b.store_gpr_to_mem(RBP, len_slot, RAX, 8);
        self.b.mov_ri(RAX, 0);
        self.b.store_gpr_to_mem(RBP, idx_slot, RAX, 8);

        let lp = self.b.fresh_label("ixp_lp");
        let dn = self.b.fresh_label("ixp_dn");
        self.b.label(lp.clone());
        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rbp(idx_slot, Some(64))),
        );
        self.b.emit2(
            "cmp",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rbp(len_slot, Some(64))),
        );
        self.b.jcc_label("jae", dn.clone());

        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rbp(src_slot, Some(64))),
        );
        self.b.mov_rr(RSI, RAX);
        self.b.lea_rbp(RDX, row_buf);
        self.b.call_sym(get_sym);

        if key_layout.size > 0 {
            self.b.lea_rbp(R10, key_buf);
            self.b.emit_zero_bytes(R10, key_layout.size);
        }
        for (k_pos, &col_idx) in key_cols.iter().enumerate() {
            self.b
                .lea_rbp(R10, key_buf + key_layout.offsets[k_pos] as i64);
            self.b
                .lea_rbp(R11, row_buf + row_layout.offsets[col_idx] as i64);
            self.b
                .emit_copy_bytes(R10, R11, key_layout.col_layouts[k_pos].size);
        }

        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rbp(ix_slot, Some(64))),
        );
        self.b.lea_rbp(RSI, key_buf);
        self.b.lea_rbp(RDX, row_buf);
        self.b.call_sym("fol_rt_rel_index_insert");

        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rbp(idx_slot, Some(64))),
        );
        self.b
            .emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
        self.b.store_gpr_to_mem(RBP, idx_slot, RAX, 8);
        self.b.jmp_label(lp);
        self.b.label(dn);
        Ok(())
    }

    fn emit_clause(&mut self, plan: &ClausePlan) -> BackendResult<()> {
        let program = self.checked().program();
        let rules = program.relation(plan.relation).rules().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "clause plan names non-rule relation",
            )
        })?;
        let clause = &rules.clauses[plan.clause];
        let mut var_slots = Vec::with_capacity(clause.vars.len());
        for var in &clause.vars {
            let layout = column_type_layout(var.ty);
            var_slots.push(self.frame.alloc(layout.size, layout.align)?);
        }
        let mut bound = vec![false; clause.vars.len()];
        let clause_done = self.b.fresh_label("cl_dn");
        self.emit_clause_ops(plan, clause, 0, &var_slots, &mut bound, &clause_done)?;
        self.b.label(clause_done);
        Ok(())
    }

    fn emit_clause_ops(
        &mut self,
        plan: &ClausePlan,
        clause: &Clause,
        op_idx: usize,
        var_slots: &[i64],
        bound: &mut [bool],
        skip_lbl: &str,
    ) -> BackendResult<()> {
        if op_idx == plan.ops.len() {
            let head_cols = self
                .checked()
                .program()
                .relation(plan.relation)
                .column_types();
            let head_layout = column_row_layout(&head_cols)?;
            let head_buf = self.frame.alloc(head_layout.size, head_layout.align)?;
            if head_layout.size > 0 {
                self.b.lea_rbp(R10, head_buf);
                self.b.emit_zero_bytes(R10, head_layout.size);
            }
            for (c_idx, &col_layout) in head_layout.col_layouts.iter().enumerate() {
                self.b
                    .lea_rbp(R10, head_buf + head_layout.offsets[c_idx] as i64);
                self.b.lea_rbp(R11, var_slots[c_idx]);
                self.b.emit_copy_bytes(R10, R11, col_layout.size);
            }
            let target_slot = self.member_slots[&plan.relation];
            self.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(target_slot, Some(64))),
            );
            self.b.lea_rbp(RSI, head_buf);
            self.b.call_sym(if self.stratum.recursive {
                "fol_rt_rec_insert"
            } else {
                "fol_rt_rel_add"
            });
            return Ok(());
        }

        match plan.ops[op_idx] {
            Op::Filter { literal } => {
                let Literal::Compare(compare) = &clause.body[literal] else {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "filter op targets non-comparison literal",
                    ));
                };
                self.emit_compare_jump_if_false(clause, compare, var_slots, skip_lbl)?;
                self.emit_clause_ops(plan, clause, op_idx + 1, var_slots, bound, skip_lbl)
            }
            Op::Assign { literal, var, side } => {
                let Literal::Compare(compare) = &clause.body[literal] else {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "assign op targets non-comparison literal",
                    ));
                };
                let ty = clause.var(var).ty;
                self.emit_expr(
                    side.source(compare),
                    Some(ty),
                    var_slots,
                    var_slots[var.index()],
                    skip_lbl,
                )?;
                bound[var.index()] = true;
                self.emit_clause_ops(plan, clause, op_idx + 1, var_slots, bound, skip_lbl)
            }
            Op::Anti {
                literal,
                bound: mask,
            } => {
                let Literal::Not(goal) = &clause.body[literal] else {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "anti op targets non-negated literal",
                    ));
                };
                self.emit_anti_jump_if_matched(plan.relation, goal, mask, var_slots, skip_lbl)?;
                self.emit_clause_ops(plan, clause, op_idx + 1, var_slots, bound, skip_lbl)
            }
            Op::Join {
                literal,
                version,
                bound: mask,
            } => {
                let Literal::Goal(goal) = &clause.body[literal] else {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "join op targets non-goal literal",
                    ));
                };
                self.emit_join(
                    plan, clause, op_idx, goal, version, mask, var_slots, bound, skip_lbl,
                )
            }
        }
    }

    fn build_goal_key(
        &mut self,
        goal: &Goal,
        columns: &[ColumnType],
        mask: Mask,
        var_slots: &[i64],
    ) -> BackendResult<(i64, RowLayout)> {
        let k_cols = key_columns(columns.len(), mask);
        let k_types: Vec<ColumnType> = k_cols.iter().map(|&c| columns[c]).collect();
        let k_layout = column_row_layout(&k_types)?;
        let k_buf = self.frame.alloc(k_layout.size, k_layout.align)?;
        if k_layout.size > 0 {
            self.b.lea_rbp(R10, k_buf);
            self.b.emit_zero_bytes(R10, k_layout.size);
        }
        for (k_pos, &col_idx) in k_cols.iter().enumerate() {
            let dst = k_buf + k_layout.offsets[k_pos] as i64;
            match &goal.args[col_idx] {
                Term::Var(var) => {
                    self.b.lea_rbp(R10, dst);
                    self.b.lea_rbp(R11, var_slots[var.index()]);
                    self.b
                        .emit_copy_bytes(R10, R11, k_layout.col_layouts[k_pos].size);
                }
                Term::Const(val) => {
                    emit_store_logic_value(self.ctx, &mut self.b, val, columns[col_idx], RBP, dst);
                }
                Term::Wildcard => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "wildcard cannot appear in bound mask",
                    ));
                }
            }
        }
        Ok((k_buf, k_layout))
    }

    fn emit_anti_jump_if_matched(
        &mut self,
        owner: RelId,
        goal: &Goal,
        mask: Mask,
        var_slots: &[i64],
        skip_lbl: &str,
    ) -> BackendResult<()> {
        let cols = self
            .checked()
            .program()
            .relation(goal.relation)
            .column_types();
        let source = self.source_of(owner, goal.relation, &goal.rel_args)?;
        let src_slot = self.sources[&source];
        if mask == 0 {
            self.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(src_slot, Some(64))),
            );
            self.b.call_sym("fol_rt_rel_is_empty");
            self.b
                .emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
            self.b.jcc_label("jz", skip_lbl);
            return Ok(());
        }
        let (k_buf, _) = self.build_goal_key(goal, &cols, mask, var_slots)?;
        if mask == full_mask(cols.len()) {
            self.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(src_slot, Some(64))),
            );
            self.b.lea_rbp(RSI, k_buf);
            self.b.call_sym("fol_rt_rel_has");
        } else {
            let ix_slot = self.indexes[&(src_slot, mask)];
            self.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(ix_slot, Some(64))),
            );
            self.b.lea_rbp(RSI, k_buf);
            self.b.call_sym("fol_rt_rel_index_contains");
        }
        self.b
            .emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
        self.b.jcc_label("jnz", skip_lbl);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_join(
        &mut self,
        plan: &ClausePlan,
        clause: &Clause,
        op_idx: usize,
        goal: &Goal,
        version: Version,
        mask: Mask,
        var_slots: &[i64],
        bound: &mut [bool],
        skip_lbl: &str,
    ) -> BackendResult<()> {
        let cols = self
            .checked()
            .program()
            .relation(goal.relation)
            .column_types();
        let row_layout = column_row_layout(&cols)?;
        let source = self.source_of(plan.relation, goal.relation, &goal.rel_args)?;

        // Full-mask point membership test.
        if mask == full_mask(cols.len()) {
            let (probe_buf, _) = self.build_goal_key(goal, &cols, mask, var_slots)?;
            let (target_slot, has_sym) = match &source {
                Source::Member(m) => {
                    let sym = match version {
                        Version::Full => "fol_rt_rec_contains",
                        Version::Old => "fol_rt_rec_stable_has",
                        Version::Delta => "fol_rt_rec_recent_has",
                    };
                    (self.member_slots[m], sym)
                }
                finished => (self.sources[finished], "fol_rt_rel_has"),
            };
            self.b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_rbp(target_slot, Some(64))),
            );
            self.b.lea_rbp(RSI, probe_buf);
            self.b.call_sym(has_sym);
            self.b
                .emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
            self.b.jcc_label("jz", skip_lbl);
            return self.emit_clause_ops(plan, clause, op_idx + 1, var_slots, bound, skip_lbl);
        }

        let row_buf = self.frame.alloc(row_layout.size, row_layout.align)?;
        let idx_slot = self.frame.alloc(8, 8)?;
        let len_slot = self.frame.alloc(8, 8)?;

        if mask == 0 {
            let two_pass = matches!((&source, version), (Source::Member(_), Version::Full));
            let pass_slot = if two_pass {
                Some(self.frame.alloc(8, 8)?)
            } else {
                None
            };
            let outer_lp = self.b.fresh_label("jn_op");
            let outer_dn = self.b.fresh_label("jn_od");
            if let Some(ps) = pass_slot {
                self.b.mov_ri(RAX, 0);
                self.b.store_gpr_to_mem(RBP, ps, RAX, 8);
                self.b.label(outer_lp.clone());
                self.b
                    .emit2("cmp", Operand::Mem(mem_rbp(ps, Some(64))), Operand::Imm(2));
                self.b.jcc_label("jae", outer_dn.clone());
            }

            // Compute len for this scan pass.
            match &source {
                Source::Member(m) => {
                    let rec_slot = self.member_slots[m];
                    if let Some(ps) = pass_slot {
                        let p1_lbl = self.b.fresh_label("jn_l1");
                        let l_dn = self.b.fresh_label("jn_ld");
                        self.b.emit2(
                            "mov",
                            Operand::Reg(reg64(RDI)),
                            Operand::Mem(mem_rbp(rec_slot, Some(64))),
                        );
                        self.b
                            .emit2("cmp", Operand::Mem(mem_rbp(ps, Some(64))), Operand::Imm(0));
                        self.b.jcc_label("jne", p1_lbl.clone());
                        self.b.call_sym("fol_rt_rec_stable_len");
                        self.b.jmp_label(l_dn.clone());
                        self.b.label(p1_lbl);
                        self.b.call_sym("fol_rt_rec_recent_len");
                        self.b.label(l_dn);
                    } else {
                        self.b.emit2(
                            "mov",
                            Operand::Reg(reg64(RDI)),
                            Operand::Mem(mem_rbp(rec_slot, Some(64))),
                        );
                        self.b.call_sym(match version {
                            Version::Old => "fol_rt_rec_stable_len",
                            Version::Delta => "fol_rt_rec_recent_len",
                            Version::Full => unreachable!(),
                        });
                    }
                }
                finished => {
                    let src_slot = self.sources[finished];
                    self.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(src_slot, Some(64))),
                    );
                    self.b.call_sym("fol_rt_rel_len");
                }
            }
            self.b.store_gpr_to_mem(RBP, len_slot, RAX, 8);
            self.b.mov_ri(RAX, 0);
            self.b.store_gpr_to_mem(RBP, idx_slot, RAX, 8);

            let lp = self.b.fresh_label("jn_lp");
            let cont = self.b.fresh_label("jn_ct");
            let dn = self.b.fresh_label("jn_dn");
            self.b.label(lp.clone());
            self.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(idx_slot, Some(64))),
            );
            self.b.emit2(
                "cmp",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(len_slot, Some(64))),
            );
            self.b.jcc_label("jae", dn.clone());

            match &source {
                Source::Member(m) => {
                    let rec_slot = self.member_slots[m];
                    if let Some(ps) = pass_slot {
                        let p1_lbl = self.b.fresh_label("jn_g1");
                        let g_dn = self.b.fresh_label("jn_gd");
                        self.b.emit2(
                            "mov",
                            Operand::Reg(reg64(RDI)),
                            Operand::Mem(mem_rbp(rec_slot, Some(64))),
                        );
                        self.b.mov_rr(RSI, RAX);
                        self.b.lea_rbp(RDX, row_buf);
                        self.b
                            .emit2("cmp", Operand::Mem(mem_rbp(ps, Some(64))), Operand::Imm(0));
                        self.b.jcc_label("jne", p1_lbl.clone());
                        self.b.call_sym("fol_rt_rec_stable_get_at");
                        self.b.jmp_label(g_dn.clone());
                        self.b.label(p1_lbl);
                        self.b.call_sym("fol_rt_rec_recent_get_at");
                        self.b.label(g_dn);
                    } else {
                        self.b.emit2(
                            "mov",
                            Operand::Reg(reg64(RDI)),
                            Operand::Mem(mem_rbp(rec_slot, Some(64))),
                        );
                        self.b.mov_rr(RSI, RAX);
                        self.b.lea_rbp(RDX, row_buf);
                        self.b.call_sym(match version {
                            Version::Old => "fol_rt_rec_stable_get_at",
                            Version::Delta => "fol_rt_rec_recent_get_at",
                            Version::Full => unreachable!(),
                        });
                    }
                }
                finished => {
                    let src_slot = self.sources[finished];
                    self.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(src_slot, Some(64))),
                    );
                    self.b.mov_rr(RSI, RAX);
                    self.b.lea_rbp(RDX, row_buf);
                    self.b.call_sym("fol_rt_rel_get_at");
                }
            }

            self.bind_row_and_recurse(
                plan,
                clause,
                op_idx,
                goal,
                &cols,
                &row_layout,
                mask,
                row_buf,
                var_slots,
                bound,
                &cont,
            )?;

            self.b.label(cont);
            self.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(idx_slot, Some(64))),
            );
            self.b
                .emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            self.b.store_gpr_to_mem(RBP, idx_slot, RAX, 8);
            self.b.jmp_label(lp);
            self.b.label(dn);

            if let Some(ps) = pass_slot {
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(ps, Some(64))),
                );
                self.b
                    .emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                self.b.store_gpr_to_mem(RBP, ps, RAX, 8);
                self.b.jmp_label(outer_lp);
                self.b.label(outer_dn);
            }
            return Ok(());
        }

        // Indexed join (0 < mask < full_mask).
        let (key_buf, _) = self.build_goal_key(goal, &cols, mask, var_slots)?;
        let bucket_slot = self.frame.alloc(8, 8)?;
        let two_pass = matches!((&source, version), (Source::Member(_), Version::Full));
        let pass_slot = if two_pass {
            Some(self.frame.alloc(8, 8)?)
        } else {
            None
        };
        let outer_lp = self.b.fresh_label("jix_op");
        let outer_dn = self.b.fresh_label("jix_od");
        if let Some(ps) = pass_slot {
            self.b.mov_ri(RAX, 0);
            self.b.store_gpr_to_mem(RBP, ps, RAX, 8);
            self.b.label(outer_lp.clone());
            self.b
                .emit2("cmp", Operand::Mem(mem_rbp(ps, Some(64))), Operand::Imm(2));
            self.b.jcc_label("jae", outer_dn.clone());
        }

        match &source {
            Source::Member(m) => {
                let (old_ix, delta_ix) = self.rec_indexes[&(*m, mask)];
                if let Some(ps) = pass_slot {
                    let p1_lbl = self.b.fresh_label("jix_p1");
                    let p_dn = self.b.fresh_label("jix_pd");
                    self.b
                        .emit2("cmp", Operand::Mem(mem_rbp(ps, Some(64))), Operand::Imm(0));
                    self.b.jcc_label("jne", p1_lbl.clone());
                    self.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(old_ix, Some(64))),
                    );
                    self.b.jmp_label(p_dn.clone());
                    self.b.label(p1_lbl);
                    self.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(delta_ix, Some(64))),
                    );
                    self.b.label(p_dn);
                } else {
                    let ix_slot = match version {
                        Version::Old => old_ix,
                        Version::Delta => delta_ix,
                        Version::Full => unreachable!(),
                    };
                    self.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDI)),
                        Operand::Mem(mem_rbp(ix_slot, Some(64))),
                    );
                }
            }
            finished => {
                let src_slot = self.sources[finished];
                let ix_slot = self.indexes[&(src_slot, mask)];
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rbp(ix_slot, Some(64))),
                );
            }
        }
        self.b.lea_rbp(RSI, key_buf);
        self.b.lea_rbp(RDX, len_slot);
        self.b.call_sym("fol_rt_rel_index_lookup");
        self.b.store_gpr_to_mem(RBP, bucket_slot, RAX, 8);

        let dn = self.b.fresh_label("jix_dn");
        self.b
            .emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
        self.b.jcc_label("jz", dn.clone());

        self.b.mov_ri(RAX, 0);
        self.b.store_gpr_to_mem(RBP, idx_slot, RAX, 8);

        let lp = self.b.fresh_label("jix_lp");
        let cont = self.b.fresh_label("jix_ct");
        self.b.label(lp.clone());
        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rbp(idx_slot, Some(64))),
        );
        self.b.emit2(
            "cmp",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rbp(len_slot, Some(64))),
        );
        self.b.jcc_label("jae", dn.clone());

        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RDI)),
            Operand::Mem(mem_rbp(bucket_slot, Some(64))),
        );
        self.b.mov_rr(RSI, RAX);
        self.b.mov_ri(RDX, row_layout.size as i64);
        self.b.lea_rbp(RCX, row_buf);
        self.b.call_sym("fol_rt_rel_bucket_get_at");

        self.bind_row_and_recurse(
            plan,
            clause,
            op_idx,
            goal,
            &cols,
            &row_layout,
            mask,
            row_buf,
            var_slots,
            bound,
            &cont,
        )?;

        self.b.label(cont);
        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_rbp(idx_slot, Some(64))),
        );
        self.b
            .emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
        self.b.store_gpr_to_mem(RBP, idx_slot, RAX, 8);
        self.b.jmp_label(lp);
        self.b.label(dn);

        if let Some(ps) = pass_slot {
            self.b.emit2(
                "mov",
                Operand::Reg(reg64(RAX)),
                Operand::Mem(mem_rbp(ps, Some(64))),
            );
            self.b
                .emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
            self.b.store_gpr_to_mem(RBP, ps, RAX, 8);
            self.b.jmp_label(outer_lp);
            self.b.label(outer_dn);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_row_and_recurse(
        &mut self,
        plan: &ClausePlan,
        clause: &Clause,
        op_idx: usize,
        goal: &Goal,
        cols: &[ColumnType],
        row_layout: &RowLayout,
        mask: Mask,
        row_buf: i64,
        var_slots: &[i64],
        bound: &mut [bool],
        cont_lbl: &str,
    ) -> BackendResult<()> {
        for (col_idx, arg) in goal.args.iter().enumerate() {
            let Term::Var(var) = arg else {
                continue;
            };
            if mask & (1 << col_idx) != 0 {
                continue;
            }
            let src_off = row_buf + row_layout.offsets[col_idx] as i64;
            let dst_off = var_slots[var.index()];
            if bound[var.index()] {
                emit_logic_col_cmp_jump_if_false(
                    self.ctx,
                    &mut self.b,
                    cols[col_idx],
                    CmpOp::Eq,
                    RBP,
                    src_off,
                    RBP,
                    dst_off,
                    cont_lbl,
                );
            } else {
                self.b.lea_rbp(R10, dst_off);
                self.b.lea_rbp(R11, src_off);
                self.b
                    .emit_copy_bytes(R10, R11, row_layout.col_layouts[col_idx].size);
                bound[var.index()] = true;
            }
        }
        self.emit_clause_ops(plan, clause, op_idx + 1, var_slots, bound, cont_lbl)
    }

    fn emit_compare_jump_if_false(
        &mut self,
        clause: &Clause,
        compare: &Compare,
        var_slots: &[i64],
        skip_lbl: &str,
    ) -> BackendResult<()> {
        let ty = expr_type(self.checked(), clause, &compare.lhs)
            .or_else(|| expr_type(self.checked(), clause, &compare.rhs))
            .unwrap_or(ColumnType::INT);
        let layout = column_type_layout(ty);
        let lhs_off = self.frame.alloc(layout.size, layout.align)?;
        let rhs_off = self.frame.alloc(layout.size, layout.align)?;
        self.emit_expr(&compare.lhs, Some(ty), var_slots, lhs_off, skip_lbl)?;
        self.emit_expr(&compare.rhs, Some(ty), var_slots, rhs_off, skip_lbl)?;
        emit_logic_col_cmp_jump_if_false(
            self.ctx,
            &mut self.b,
            ty,
            compare.op,
            RBP,
            lhs_off,
            RBP,
            rhs_off,
            skip_lbl,
        );
        Ok(())
    }

    fn emit_expr(
        &mut self,
        expr: &Expr,
        hint: Option<ColumnType>,
        var_slots: &[i64],
        dst_off: i64,
        undef_lbl: &str,
    ) -> BackendResult<()> {
        match expr {
            Expr::Var(var) => {
                let ty = hint.unwrap_or(ColumnType::INT);
                let layout = column_type_layout(ty);
                self.b.lea_rbp(R10, dst_off);
                self.b.lea_rbp(R11, var_slots[var.index()]);
                self.b.emit_copy_bytes(R10, R11, layout.size);
                Ok(())
            }
            Expr::Const(val) => {
                let ty = match val {
                    Value::Bol(_) => ColumnType::Bol,
                    Value::Chr(_) => ColumnType::Chr,
                    Value::Str(_) => ColumnType::Str,
                    Value::Int(_) => hint.unwrap_or(ColumnType::INT),
                };
                emit_store_logic_value(self.ctx, &mut self.b, val, ty, RBP, dst_off);
                Ok(())
            }
            Expr::Neg { ty, operand } => {
                let col_ty = ColumnType::Int(*ty);
                let layout = column_type_layout(col_ty);
                let op_off = self.frame.alloc(layout.size, layout.align)?;
                self.emit_expr(operand, Some(col_ty), var_slots, op_off, undef_lbl)?;
                self.emit_checked_neg(*ty, op_off, dst_off, undef_lbl);
                Ok(())
            }
            Expr::Arith { op, ty, lhs, rhs } => {
                let col_ty = ColumnType::Int(*ty);
                let layout = column_type_layout(col_ty);
                let lhs_off = self.frame.alloc(layout.size, layout.align)?;
                let rhs_off = self.frame.alloc(layout.size, layout.align)?;
                self.emit_expr(lhs, Some(col_ty), var_slots, lhs_off, undef_lbl)?;
                self.emit_expr(rhs, Some(col_ty), var_slots, rhs_off, undef_lbl)?;
                self.emit_checked_arith(*op, *ty, lhs_off, rhs_off, dst_off, undef_lbl)?;
                Ok(())
            }
            Expr::Call { function, args } => {
                let sig = self.checked().program().function(*function).clone();
                let &rid = self.logic.functions.get(function.index()).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "clause call references missing routine",
                    )
                })?;
                let routine = self.ctx.routine(rid)?;
                let callee_abi = self.ctx.layout.routine_abi(routine)?;
                let (ctx_size, arg_offsets, ret_offset) = logic_call_ctx_layout(&callee_abi)?;
                let ctx_off = self.frame.alloc(ctx_size.max(16), 16)?;

                for (idx, (arg_expr, &param_ty)) in args.iter().zip(sig.params.iter()).enumerate() {
                    self.emit_expr(
                        arg_expr,
                        Some(param_ty),
                        var_slots,
                        ctx_off + arg_offsets[idx] as i64,
                        undef_lbl,
                    )?;
                }

                let thunk_sym = self.ctx.queue_logic_call_thunk(rid);
                self.b.lea_sym(RDI, thunk_sym);
                self.b.lea_rbp(RSI, ctx_off);
                self.b.call_sym("fol_rt_logic_attempt");
                self.b
                    .emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
                self.b.jcc_label("jz", undef_lbl);

                let res_layout = column_type_layout(sig.result);
                if sig.optional {
                    let sig_id = routine.signature.ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            "clause callee missing signature",
                        )
                    })?;
                    let resolved_sig = self.ctx.layout.resolve_type_id(sig_id)?;
                    let ret_ty_id = match self.ctx.workspace.type_table().get(resolved_sig) {
                        Some(LoweredType::Routine(r)) => r.return_type.ok_or_else(|| {
                            BackendError::new(
                                BackendErrorKind::InvalidInput,
                                "optional clause callee missing return type",
                            )
                        })?,
                        _ => {
                            return Err(BackendError::new(
                                BackendErrorKind::InvalidInput,
                                "clause callee signature is not a routine",
                            ));
                        }
                    };
                    let shell = self.ctx.layout.shell_layout(ret_ty_id)?;
                    self.b.emit2(
                        "cmp",
                        Operand::Mem(mem_rbp(ctx_off + ret_offset as i64, Some(8))),
                        Operand::Imm(0),
                    );
                    self.b.jcc_label("je", undef_lbl);
                    self.b.lea_rbp(R10, dst_off);
                    self.b.lea_rbp(
                        R11,
                        ctx_off + ret_offset as i64 + shell.payload_offset as i64,
                    );
                    self.b.emit_copy_bytes(R10, R11, res_layout.size);
                } else {
                    self.b.lea_rbp(R10, dst_off);
                    self.b.lea_rbp(R11, ctx_off + ret_offset as i64);
                    self.b.emit_copy_bytes(R10, R11, res_layout.size);
                }
                Ok(())
            }
        }
    }

    fn emit_checked_neg(&mut self, ty: IntType, src_off: i64, dst_off: i64, undef_lbl: &str) {
        let layout = column_type_layout(ColumnType::Int(ty));
        match ty {
            IntType::U8 | IntType::U16 | IntType::U32 | IntType::U64 => {
                self.b.load_from_mem(RAX, RBP, src_off, layout);
                self.b
                    .emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
                self.b.jcc_label("jnz", undef_lbl);
                self.b.store_gpr_to_mem(RBP, dst_off, RAX, layout.size);
            }
            IntType::I8 | IntType::I16 | IntType::I32 => {
                self.b.load_from_mem(RAX, RBP, src_off, layout);
                self.b.emit1("neg", Operand::Reg(reg64(RAX)));
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Imm(ty.max() as i64),
                );
                self.b
                    .emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                self.b.jcc_label("jg", undef_lbl);
                self.b.store_gpr_to_mem(RBP, dst_off, RAX, layout.size);
            }
            IntType::I64 => {
                self.b.load_from_mem(RAX, RBP, src_off, layout);
                self.b.emit1("neg", Operand::Reg(reg64(RAX)));
                self.b.jcc_label("jo", undef_lbl);
                self.b.store_gpr_to_mem(RBP, dst_off, RAX, 8);
            }
            IntType::I128 => {
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(src_off, Some(64))),
                );
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDX)),
                    Operand::Mem(mem_rbp(src_off + 8, Some(64))),
                );
                let ok_lbl = self.b.fresh_label("neg128_ok");
                self.b
                    .emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
                self.b.jcc_label("jnz", ok_lbl.clone());
                self.b
                    .emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(i64::MIN));
                self.b
                    .emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
                self.b.jcc_label("je", undef_lbl);
                self.b.label(ok_lbl);
                self.b.emit1("not", Operand::Reg(reg64(RAX)));
                self.b.emit1("not", Operand::Reg(reg64(RDX)));
                self.b
                    .emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                self.b
                    .emit2("adc", Operand::Reg(reg64(RDX)), Operand::Imm(0));
                self.b.store_gpr_to_mem(RBP, dst_off, RAX, 8);
                self.b.store_gpr_to_mem(RBP, dst_off + 8, RDX, 8);
            }
        }
    }

    fn emit_checked_arith(
        &mut self,
        op: ArithOp,
        ty: IntType,
        lhs_off: i64,
        rhs_off: i64,
        dst_off: i64,
        undef_lbl: &str,
    ) -> BackendResult<()> {
        if ty == IntType::I128 {
            return self.emit_checked_i128_arith(op, lhs_off, rhs_off, dst_off, undef_lbl);
        }
        let layout = column_type_layout(ColumnType::Int(ty));
        let signed = matches!(ty, IntType::I8 | IntType::I16 | IntType::I32 | IntType::I64);
        self.b.load_from_mem(RAX, RBP, lhs_off, layout);
        self.b.load_from_mem(RCX, RBP, rhs_off, layout);

        match op {
            ArithOp::Add => {
                self.b
                    .emit2("add", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                match ty {
                    IntType::I64 => self.b.jcc_label("jo", undef_lbl),
                    IntType::U64 => self.b.jcc_label("jc", undef_lbl),
                    IntType::I8 | IntType::I16 | IntType::I32 => {
                        self.emit_signed_narrow_range_check(ty, undef_lbl);
                    }
                    IntType::U8 | IntType::U16 | IntType::U32 => {
                        self.emit_unsigned_narrow_range_check(ty, undef_lbl);
                    }
                    IntType::I128 => unreachable!(),
                }
                self.b.store_gpr_to_mem(RBP, dst_off, RAX, layout.size);
            }
            ArithOp::Sub => {
                self.b
                    .emit2("sub", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                match ty {
                    IntType::I64 => self.b.jcc_label("jo", undef_lbl),
                    IntType::U8 | IntType::U16 | IntType::U32 | IntType::U64 => {
                        self.b.jcc_label("jc", undef_lbl);
                    }
                    IntType::I8 | IntType::I16 | IntType::I32 => {
                        self.emit_signed_narrow_range_check(ty, undef_lbl);
                    }
                    IntType::I128 => unreachable!(),
                }
                self.b.store_gpr_to_mem(RBP, dst_off, RAX, layout.size);
            }
            ArithOp::Mul => {
                match ty {
                    IntType::I64 => {
                        self.b
                            .emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                        self.b.jcc_label("jo", undef_lbl);
                    }
                    IntType::U64 => {
                        self.b.emit1("mul", Operand::Reg(reg64(RCX)));
                        self.b.jcc_label("jc", undef_lbl);
                    }
                    IntType::I8 | IntType::I16 | IntType::I32 => {
                        self.b
                            .emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                        self.emit_signed_narrow_range_check(ty, undef_lbl);
                    }
                    IntType::U8 | IntType::U16 | IntType::U32 => {
                        self.b
                            .emit2("imul", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                        self.emit_unsigned_narrow_range_check(ty, undef_lbl);
                    }
                    IntType::I128 => unreachable!(),
                }
                self.b.store_gpr_to_mem(RBP, dst_off, RAX, layout.size);
            }
            ArithOp::Div | ArithOp::Rem => {
                self.b
                    .emit2("test", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RCX)));
                self.b.jcc_label("jz", undef_lbl);
                if signed {
                    let do_div = self.b.fresh_label("adiv_go");
                    let done_lbl = self.b.fresh_label("adiv_dn");
                    self.b
                        .emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Imm(-1));
                    self.b.jcc_label("jne", do_div.clone());
                    self.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDX)),
                        Operand::Imm(ty.min() as i64),
                    );
                    self.b
                        .emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
                    self.b.jcc_label("jne", do_div.clone());
                    if op == ArithOp::Div {
                        self.b.jmp_label(undef_lbl);
                    } else {
                        // Remainder of MIN by -1 is 0 for widths narrower than i128.
                        self.b.mov_ri(RAX, 0);
                        self.b.store_gpr_to_mem(RBP, dst_off, RAX, layout.size);
                        self.b.jmp_label(done_lbl.clone());
                    }
                    self.b.label(do_div);
                    self.b.emit0("cqo");
                    self.b.emit1("idiv", Operand::Reg(reg64(RCX)));
                    let res_reg = if op == ArithOp::Div { RAX } else { RDX };
                    self.b.store_gpr_to_mem(RBP, dst_off, res_reg, layout.size);
                    self.b.label(done_lbl);
                } else {
                    self.b.mov_ri(RDX, 0);
                    self.b.emit1("div", Operand::Reg(reg64(RCX)));
                    let res_reg = if op == ArithOp::Div { RAX } else { RDX };
                    self.b.store_gpr_to_mem(RBP, dst_off, res_reg, layout.size);
                }
            }
        }
        Ok(())
    }

    fn emit_signed_narrow_range_check(&mut self, ty: IntType, undef_lbl: &str) {
        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RDX)),
            Operand::Imm(ty.min() as i64),
        );
        self.b
            .emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
        self.b.jcc_label("jl", undef_lbl);
        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RDX)),
            Operand::Imm(ty.max() as i64),
        );
        self.b
            .emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
        self.b.jcc_label("jg", undef_lbl);
    }

    fn emit_unsigned_narrow_range_check(&mut self, ty: IntType, undef_lbl: &str) {
        self.b.emit2(
            "mov",
            Operand::Reg(reg64(RDX)),
            Operand::Imm(ty.max() as i64),
        );
        self.b
            .emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RDX)));
        self.b.jcc_label("ja", undef_lbl);
    }

    fn emit_checked_i128_arith(
        &mut self,
        op: ArithOp,
        lhs_off: i64,
        rhs_off: i64,
        dst_off: i64,
        undef_lbl: &str,
    ) -> BackendResult<()> {
        match op {
            ArithOp::Add | ArithOp::Sub => {
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(lhs_off, Some(64))),
                );
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDX)),
                    Operand::Mem(mem_rbp(lhs_off + 8, Some(64))),
                );
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Mem(mem_rbp(rhs_off, Some(64))),
                );
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(R8)),
                    Operand::Mem(mem_rbp(rhs_off + 8, Some(64))),
                );
                if op == ArithOp::Add {
                    self.b
                        .emit2("add", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                    self.b
                        .emit2("adc", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
                } else {
                    self.b
                        .emit2("sub", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                    self.b
                        .emit2("sbb", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
                }
                self.b.jcc_label("jo", undef_lbl);
                self.b.store_gpr_to_mem(RBP, dst_off, RAX, 8);
                self.b.store_gpr_to_mem(RBP, dst_off + 8, RDX, 8);
            }
            ArithOp::Div | ArithOp::Rem => {
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDI)),
                    Operand::Mem(mem_rbp(lhs_off, Some(64))),
                );
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RSI)),
                    Operand::Mem(mem_rbp(lhs_off + 8, Some(64))),
                );
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDX)),
                    Operand::Mem(mem_rbp(rhs_off, Some(64))),
                );
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Mem(mem_rbp(rhs_off + 8, Some(64))),
                );
                // Reject division by zero.
                self.b.mov_rr(RAX, RDX);
                self.b
                    .emit2("or", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
                self.b.jcc_label("jz", undef_lbl);
                // Reject i128::MIN / -1 and i128::MIN % -1.
                let go_lbl = self.b.fresh_label("d128_go");
                self.b
                    .emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Imm(-1));
                self.b.jcc_label("jne", go_lbl.clone());
                self.b
                    .emit2("cmp", Operand::Reg(reg64(RCX)), Operand::Imm(-1));
                self.b.jcc_label("jne", go_lbl.clone());
                self.b
                    .emit2("test", Operand::Reg(reg64(RDI)), Operand::Reg(reg64(RDI)));
                self.b.jcc_label("jnz", go_lbl.clone());
                self.b
                    .emit2("mov", Operand::Reg(reg64(RAX)), Operand::Imm(i64::MIN));
                self.b
                    .emit2("cmp", Operand::Reg(reg64(RSI)), Operand::Reg(reg64(RAX)));
                self.b.jcc_label("je", undef_lbl);
                self.b.label(go_lbl);
                self.b.mov_ri(R8, 0);
                self.b.lea_rbp(R9, dst_off);
                self.b.call_sym(if op == ArithOp::Div {
                    "fol_rt_i128_div"
                } else {
                    "fol_rt_i128_mod"
                });
            }
            ArithOp::Mul => {
                let a_lo = self.frame.alloc(8, 8)?;
                let a_hi = self.frame.alloc(8, 8)?;
                let b_lo = self.frame.alloc(8, 8)?;
                let b_hi = self.frame.alloc(8, 8)?;
                let sign_slot = self.frame.alloc(8, 8)?;

                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(lhs_off, Some(64))),
                );
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RDX)),
                    Operand::Mem(mem_rbp(lhs_off + 8, Some(64))),
                );
                self.b.store_gpr_to_mem(RBP, a_lo, RAX, 8);
                self.b.store_gpr_to_mem(RBP, a_hi, RDX, 8);

                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(rhs_off, Some(64))),
                );
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Mem(mem_rbp(rhs_off + 8, Some(64))),
                );
                self.b.store_gpr_to_mem(RBP, b_lo, RAX, 8);
                self.b.store_gpr_to_mem(RBP, b_hi, RCX, 8);

                self.b
                    .emit2("xor", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
                self.b.store_gpr_to_mem(RBP, sign_slot, RDX, 8);

                for (lo_s, hi_s) in [(a_lo, a_hi), (b_lo, b_hi)] {
                    let pos_lbl = self.b.fresh_label("lm128_p");
                    self.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RDX)),
                        Operand::Mem(mem_rbp(hi_s, Some(64))),
                    );
                    self.b
                        .emit2("test", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RDX)));
                    self.b.jcc_label("jns", pos_lbl.clone());
                    self.b.emit2(
                        "mov",
                        Operand::Reg(reg64(RAX)),
                        Operand::Mem(mem_rbp(lo_s, Some(64))),
                    );
                    self.b.emit1("not", Operand::Reg(reg64(RAX)));
                    self.b.emit1("not", Operand::Reg(reg64(RDX)));
                    self.b
                        .emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                    self.b
                        .emit2("adc", Operand::Reg(reg64(RDX)), Operand::Imm(0));
                    self.b.store_gpr_to_mem(RBP, lo_s, RAX, 8);
                    self.b.store_gpr_to_mem(RBP, hi_s, RDX, 8);
                    self.b.label(pos_lbl);
                }

                // Overflow if both upper 64-bit halves are non-zero.
                let hi_ok = self.b.fresh_label("lm128_ho");
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(a_hi, Some(64))),
                );
                self.b
                    .emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
                self.b.jcc_label("jz", hi_ok.clone());
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Mem(mem_rbp(b_hi, Some(64))),
                );
                self.b
                    .emit2("test", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RCX)));
                self.b.jcc_label("jnz", undef_lbl);
                self.b.label(hi_ok);

                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(a_hi, Some(64))),
                );
                self.b.emit1("mul", Operand::Mem(mem_rbp(b_lo, Some(64))));
                self.b.jcc_label("jc", undef_lbl);
                self.b.mov_rr(R8, RAX);

                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(a_lo, Some(64))),
                );
                self.b.emit1("mul", Operand::Mem(mem_rbp(b_hi, Some(64))));
                self.b.jcc_label("jc", undef_lbl);
                self.b.mov_rr(R9, RAX);

                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_rbp(a_lo, Some(64))),
                );
                self.b.emit1("mul", Operand::Mem(mem_rbp(b_lo, Some(64))));
                self.b
                    .emit2("add", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R8)));
                self.b.jcc_label("jc", undef_lbl);
                self.b
                    .emit2("add", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(R9)));
                self.b.jcc_label("jc", undef_lbl);

                // Validate magnitude against signed i128 bounds and apply sign.
                let neg_lbl = self.b.fresh_label("lm128_ng");
                let store_lbl = self.b.fresh_label("lm128_st");
                self.b.emit2(
                    "mov",
                    Operand::Reg(reg64(RCX)),
                    Operand::Mem(mem_rbp(sign_slot, Some(64))),
                );
                self.b
                    .emit2("test", Operand::Reg(reg64(RCX)), Operand::Reg(reg64(RCX)));
                self.b.jcc_label("js", neg_lbl.clone());
                self.b
                    .emit2("test", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RDX)));
                self.b.jcc_label("js", undef_lbl);
                self.b.jmp_label(store_lbl.clone());

                self.b.label(neg_lbl);
                let neg_ok = self.b.fresh_label("lm128_nk");
                self.b
                    .emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(i64::MIN));
                self.b
                    .emit2("cmp", Operand::Reg(reg64(RDX)), Operand::Reg(reg64(RCX)));
                self.b.jcc_label("jb", neg_ok.clone());
                self.b.jcc_label("ja", undef_lbl);
                self.b
                    .emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
                self.b.jcc_label("jnz", undef_lbl);
                self.b.label(neg_ok);
                self.b.emit1("not", Operand::Reg(reg64(RAX)));
                self.b.emit1("not", Operand::Reg(reg64(RDX)));
                self.b
                    .emit2("add", Operand::Reg(reg64(RAX)), Operand::Imm(1));
                self.b
                    .emit2("adc", Operand::Reg(reg64(RDX)), Operand::Imm(0));

                self.b.label(store_lbl);
                self.b.store_gpr_to_mem(RBP, dst_off, RAX, 8);
                self.b.store_gpr_to_mem(RBP, dst_off + 8, RDX, 8);
            }
        }
        Ok(())
    }
}

fn expr_type(checked: &CheckedProgram, clause: &Clause, expr: &Expr) -> Option<ColumnType> {
    match expr {
        Expr::Var(var) => Some(clause.var(*var).ty),
        Expr::Const(Value::Str(_)) => Some(ColumnType::Str),
        Expr::Const(Value::Bol(_)) => Some(ColumnType::Bol),
        Expr::Const(Value::Chr(_)) => Some(ColumnType::Chr),
        Expr::Const(Value::Int(_)) => None,
        Expr::Neg { ty, .. } | Expr::Arith { ty, .. } => Some(ColumnType::Int(*ty)),
        Expr::Call { function, .. } => Some(checked.program().function(*function).result),
    }
}

pub fn emit_store_logic_value(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    value: &Value,
    col_ty: ColumnType,
    base: u8,
    disp: i64,
) {
    match value {
        Value::Bol(flag) => {
            b.mov_ri(RAX, i64::from(*flag));
            b.store_gpr_to_mem(base, disp, RAX, 1);
        }
        Value::Chr(ch) => {
            b.mov_ri(RAX, i64::from(*ch as u32));
            b.store_gpr_to_mem(base, disp, RAX, 4);
        }
        Value::Str(text) => {
            let sym = ctx.intern_str(text.as_bytes());
            b.lea_sym(RAX, sym);
            b.store_gpr_to_mem(base, disp, RAX, 8);
            b.mov_ri(RAX, text.len() as i64);
            b.store_gpr_to_mem(base, disp + 8, RAX, 8);
        }
        Value::Int(num) => {
            if col_ty == ColumnType::Int(IntType::I128) {
                let bits = *num as u128;
                b.mov_ri(RAX, bits as u64 as i64);
                b.store_gpr_to_mem(base, disp, RAX, 8);
                b.mov_ri(RAX, (bits >> 64) as u64 as i64);
                b.store_gpr_to_mem(base, disp + 8, RAX, 8);
            } else {
                let size = column_type_layout(col_ty).size;
                b.mov_ri(RAX, *num as i64);
                b.store_gpr_to_mem(base, disp, RAX, size);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn emit_logic_col_cmp_jump_if_false(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    col_ty: ColumnType,
    op: CmpOp,
    lhs_base: u8,
    lhs_disp: i64,
    rhs_base: u8,
    rhs_disp: i64,
    fail_lbl: &str,
) {
    match col_ty {
        ColumnType::Str => {
            b.lea_base(R10, lhs_base, lhs_disp);
            b.lea_base(R11, rhs_base, rhs_disp);
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDI)),
                Operand::Mem(mem_base(R10, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RSI)),
                Operand::Mem(mem_base(R10, 8, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RDX)),
                Operand::Mem(mem_base(R11, 0, Some(64))),
            );
            b.emit2(
                "mov",
                Operand::Reg(reg64(RCX)),
                Operand::Mem(mem_base(R11, 8, Some(64))),
            );
            match op {
                CmpOp::Eq => {
                    b.call_sym("fol_rt_str_eq");
                    b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
                    b.jcc_label("jz", fail_lbl);
                }
                CmpOp::Ne => {
                    b.call_sym("fol_rt_str_eq");
                    b.emit2("test", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RAX)));
                    b.jcc_label("jnz", fail_lbl);
                }
                _ => {
                    b.call_sym("fol_rt_str_cmp");
                    b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Imm(0));
                    b.jcc_label(inverted_jcc(op, true), fail_lbl);
                }
            }
        }
        ColumnType::Int(IntType::I128) => {
            let cmp_sym = ctx.queue_logic_row_cmp(&[ColumnType::Int(IntType::I128)]);
            b.lea_base(R10, lhs_base, lhs_disp);
            b.lea_base(R11, rhs_base, rhs_disp);
            b.mov_rr(RDI, R10);
            b.mov_rr(RSI, R11);
            b.call_sym(cmp_sym);
            b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(0));
            b.jcc_label(inverted_jcc(op, true), fail_lbl);
        }
        ColumnType::Int(int_ty) => {
            let layout = column_type_layout(col_ty);
            let signed = matches!(
                int_ty,
                IntType::I8 | IntType::I16 | IntType::I32 | IntType::I64
            );
            b.load_from_mem(RAX, lhs_base, lhs_disp, layout);
            b.load_from_mem(RCX, rhs_base, rhs_disp, layout);
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.jcc_label(inverted_jcc(op, signed), fail_lbl);
        }
        ColumnType::Bol | ColumnType::Chr => {
            let layout = column_type_layout(col_ty);
            b.load_from_mem(RAX, lhs_base, lhs_disp, layout);
            b.load_from_mem(RCX, rhs_base, rhs_disp, layout);
            b.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
            b.jcc_label(inverted_jcc(op, false), fail_lbl);
        }
    }
}

fn inverted_jcc(op: CmpOp, signed: bool) -> &'static str {
    match (op, signed) {
        (CmpOp::Eq, _) => "jne",
        (CmpOp::Ne, _) => "je",
        (CmpOp::Lt, true) => "jge",
        (CmpOp::Le, true) => "jg",
        (CmpOp::Gt, true) => "jle",
        (CmpOp::Ge, true) => "jl",
        (CmpOp::Lt, false) => "jae",
        (CmpOp::Le, false) => "ja",
        (CmpOp::Gt, false) => "jbe",
        (CmpOp::Ge, false) => "jb",
    }
}

fn logic_call_ctx_layout(callee_abi: &RoutineAbi) -> BackendResult<(u64, Vec<u64>, u64)> {
    let mut offset = 0u64;
    let mut arg_offsets = Vec::with_capacity(callee_abi.params.len());
    for param in &callee_abi.params {
        let align = param.layout.align.max(1);
        offset = checked_align_up(offset, align).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "logic call ctx overflow")
        })?;
        arg_offsets.push(offset);
        offset = offset.checked_add(param.layout.size).ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "logic call ctx overflow")
        })?;
    }
    let ret_align = callee_abi.return_layout.align.max(1);
    let ret_offset = checked_align_up(offset, ret_align).ok_or_else(|| {
        BackendError::new(BackendErrorKind::InvalidInput, "logic call ctx overflow")
    })?;
    let total = ret_offset
        .checked_add(callee_abi.return_layout.size)
        .and_then(|v| checked_align_up(v, 16))
        .ok_or_else(|| {
            BackendError::new(BackendErrorKind::InvalidInput, "logic call ctx overflow")
        })?;
    Ok((total, arg_offsets, ret_offset))
}

fn emit_logic_call_thunk(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
) -> BackendResult<Function> {
    let routine = ctx.routine(routine_id)?;
    let callee_abi = ctx.layout.routine_abi(routine)?;
    let target_sym = ctx.routine_symbol(routine_id)?;
    let thunk_name = logic_call_thunk_symbol(routine_id);
    let (_, arg_offsets, ret_offset) = logic_call_ctx_layout(&callee_abi)?;

    let mut b = FnBuilder::new(thunk_name.clone());
    b.emit_prologue(0);
    b.mov_rr(RBX, RDI);

    let out_stack = align_up(callee_abi.stack_arg_bytes, 16);
    if out_stack > 0 {
        b.emit_sub_rsp(out_stack);
    }

    for (idx, param) in callee_abi.params.iter().enumerate() {
        let ParamLoc::StackArg(callee_rbp_off) = param.loc else {
            continue;
        };
        let rsp_off = callee_rbp_off - 16;
        let field_off = arg_offsets[idx] as i64;
        if param.by_ptr {
            b.lea_base(RAX, RBX, field_off);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(rsp_off, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        } else if let ValueClass::Float { bits } = param.layout.class {
            b.load_xmm_from_mem(0, RBX, field_off, bits);
            b.store_xmm_to_mem(RSP, rsp_off, 0, bits);
        } else {
            b.load_from_mem(RAX, RBX, field_off, param.layout);
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(rsp_off, Some(64))),
                Operand::Reg(reg64(RAX)),
            );
        }
    }

    for (idx, param) in callee_abi.params.iter().enumerate() {
        let ParamLoc::RegXmm(xmm_idx) = param.loc else {
            continue;
        };
        let field_off = arg_offsets[idx] as i64;
        let bits = match param.layout.class {
            ValueClass::Float { bits } => bits,
            _ => 64,
        };
        b.load_xmm_from_mem(xmm_idx, RBX, field_off, bits);
    }

    for (idx, param) in callee_abi.params.iter().enumerate() {
        let ParamLoc::RegGpr(gpr_idx) = param.loc else {
            continue;
        };
        let reg = SYSV_GPR_ARGS[gpr_idx as usize];
        let field_off = arg_offsets[idx] as i64;
        if param.by_ptr {
            b.lea_base(reg, RBX, field_off);
        } else {
            b.load_from_mem(reg, RBX, field_off, param.layout);
        }
    }

    if callee_abi.has_sret {
        b.lea_base(RDI, RBX, ret_offset as i64);
    }
    b.call_sym(target_sym);
    if out_stack > 0 {
        b.emit_add_rsp(out_stack);
    }

    match callee_abi.return_loc {
        ReturnLoc::Void | ReturnLoc::Sret => {}
        ReturnLoc::GprRax => {
            b.store_gpr_to_mem(RBX, ret_offset as i64, RAX, callee_abi.return_layout.size);
        }
        ReturnLoc::Xmm0 => {
            let bits = match callee_abi.return_layout.class {
                ValueClass::Float { bits } => bits,
                _ => 64,
            };
            b.store_xmm_to_mem(RBX, ret_offset as i64, 0, bits);
        }
    }

    b.emit_epilogue(0);
    Ok(make_asma_function(thunk_name, false, b.items))
}
