//! Mounting a checked program: `con` relations as definitions with a
//! `Decidable` instance, components as (mutual) inductive blocks.

use std::collections::BTreeMap;
use std::sync::Arc;

use fol_kernel::{
    BinderInfo, Declaration, ExprId, ExprKind, Hints, InductiveDecl, InductiveType, KernelError,
    NameId,
};
use fol_logic::{
    CheckedProgram, ColumnType, Component, Literal, Program, RelId, RelationKind, Term, VarId,
};

use super::model::Ctx;
use super::{FinList, LogicFunctions, Mount, MountData, MountReport, RelNames};
use crate::engine::{kernel_limits, Engine, GlobalKind, DEFAULT_FUEL};
use crate::error::{ProofError, ProofErrorKind};
use crate::names::kernel_path;
use crate::pre::Span;

fn failure(decl: &str, kind: ProofErrorKind) -> ProofError {
    ProofError {
        decl: decl.to_string(),
        span: Span::default(),
        kind,
    }
}

fn message(decl: &str, text: impl Into<String>) -> ProofError {
    failure(
        decl,
        ProofErrorKind::Elaboration {
            message: text.into(),
        },
    )
}

fn kernel_failure(decl: &str, e: KernelError) -> ProofError {
    let positivity = matches!(
        e,
        KernelError::NonPositive { .. }
            | KernelError::CtorUniverseTooBig { .. }
            | KernelError::InvalidOccurrence { .. }
            | KernelError::MutualUniverseMismatch { .. }
    );
    let message = e.to_string();
    if positivity {
        failure(decl, ProofErrorKind::Positivity { message })
    } else {
        failure(decl, ProofErrorKind::KernelRejected { message })
    }
}

/// How many leading columns of a component's members are inductive
/// parameters: all of them without recursion, else the prefix every
/// recursive goal passes through unchanged.
pub(crate) fn column_params(program: &Program, comp: &Component) -> usize {
    let first = program.relation(comp.relations[0]);
    if !comp.recursive {
        return first.arity();
    }
    let mut k = comp
        .relations
        .iter()
        .map(|m| program.relation(*m).arity())
        .min()
        .unwrap_or(0);
    for j in 0..k {
        let differs = comp
            .relations
            .iter()
            .any(|m| program.relation(*m).columns[j].ty != first.columns[j].ty);
        if differs {
            k = j;
            break;
        }
    }
    for m in &comp.relations {
        let Some(rules) = program.relation(*m).rules() else {
            continue;
        };
        for lit in rules.clauses.iter().flat_map(|c| &c.body) {
            let Literal::Goal(goal) = lit else {
                continue;
            };
            if !comp.relations.contains(&goal.relation) {
                continue;
            }
            let kept = (0..k)
                .take_while(|j| goal.args.get(*j) == Some(&Term::Var(VarId(*j as u32))))
                .count();
            k = k.min(kept);
        }
    }
    k
}

/// The components in an order that declares every rule set a clause
/// mentions before the clause where it can. The checker's order covers
/// goals and the arguments a callee reads; an argument passed to a
/// parameter the callee never reads can point the other way, and on a cycle
/// of those the earliest component goes first (see `goal_rel_args`).
fn declaration_order(checked: &CheckedProgram) -> Vec<usize> {
    let program = checked.program();
    let comps = checked.components();
    let mut needs: Vec<Vec<usize>> = vec![Vec::new(); comps.len()];
    for (ci, comp) in comps.iter().enumerate() {
        for m in &comp.relations {
            let Some(rules) = program.relation(*m).rules() else {
                continue;
            };
            for goal in rules
                .clauses
                .iter()
                .flat_map(|c| &c.body)
                .filter_map(Literal::goal)
            {
                for rel in std::iter::once(&goal.relation).chain(&goal.rel_args) {
                    if let Some(other) = checked.component_index(*rel) {
                        if other != ci && !needs[ci].contains(&other) {
                            needs[ci].push(other);
                        }
                    }
                }
            }
        }
    }
    let mut placed = vec![false; comps.len()];
    let mut order = Vec::new();
    while order.len() < comps.len() {
        let ready = (0..comps.len()).find(|c| !placed[*c] && needs[*c].iter().all(|n| placed[*n]));
        let first = (0..comps.len()).find(|c| !placed[*c]);
        let Some(c) = ready.or(first) else {
            break;
        };
        placed[c] = true;
        order.push(c);
    }
    order
}

/// Makes the leading `n` Pi binders of `e` implicit.
fn implicit_prefix(store: &mut fol_kernel::Store, e: ExprId, n: usize) -> ExprId {
    if n == 0 {
        return e;
    }
    match store.kind(e) {
        ExprKind::Pi(name, _, d, b) => {
            let b2 = implicit_prefix(store, b, n - 1);
            store.mk_pi(name, BinderInfo::Implicit, d, b2)
        }
        _ => e,
    }
}

fn hyp_name(j: usize) -> String {
    if j == 0 {
        "h".to_string()
    } else {
        format!("h_{j}")
    }
}

impl Engine {
    fn model_const(&mut self, path: &str) -> Option<ExprId> {
        let segs: Vec<String> = path.split("::").map(str::to_string).collect();
        let n = self.k.store.name(&kernel_path(&segs));
        self.find(n)?;
        Some(self.cnst(n, &[]))
    }

    fn rel_add(&mut self, decl: Declaration, what: &str) -> Result<(), ProofError> {
        self.add_decl(decl, kernel_limits(DEFAULT_FUEL))
            .map_err(|e| kernel_failure(what, e))
    }

    fn rel_define(
        &mut self,
        name: NameId,
        ty: ExprId,
        value: ExprId,
        what: &str,
    ) -> Result<(), ProofError> {
        let h = self.height_of(value);
        self.rel_add(
            Declaration::Definition {
                name,
                level_params: Vec::new(),
                ty,
                value,
                hints: Hints::Regular(h),
            },
            what,
        )
    }

    /// Mounts `checked`; `namespaces[i]` is the namespace of relation `i`.
    pub(crate) fn mount_logic(
        &mut self,
        namespaces: &[Vec<String>],
        checked: &CheckedProgram,
        functions: &LogicFunctions,
    ) -> Result<MountReport, ProofError> {
        let program = checked.program();
        let start = self.emitted.len();
        let path = |i: usize, name: &str| {
            let mut segs = namespaces.get(i).cloned().unwrap_or_default();
            segs.push(name.to_string());
            kernel_path(&segs)
        };
        let mut column_k = vec![0; program.relations.len()];
        for comp in checked.components() {
            let k = column_params(program, comp);
            for m in &comp.relations {
                column_k[m.index()] = k;
            }
        }
        let mut rels = Vec::new();
        for (i, rel) in program.relations.iter().enumerate() {
            let pred = self.k.store.name(&path(i, &rel.name));
            if !matches!(rel.kind, RelationKind::Param { .. } | RelationKind::Import)
                && self.k.env.contains(pred)
            {
                return Err(message(
                    &rel.name,
                    format!("`{}` is already declared", rel.name),
                ));
            }
            rels.push(match &rel.kind {
                RelationKind::Param { .. } => RelNames::Param,
                RelationKind::Import => {
                    let shown = crate::names::fol_path(&self.render_name(pred));
                    let &(mount, dep) = self.logic.by_const.get(&pred).ok_or_else(|| {
                        message(
                            &rel.name,
                            format!("the imported relation `{shown}` is not mounted"),
                        )
                    })?;
                    let mounted = self.logic.mounts[mount].data.checked.program();
                    if !mounted.relation(dep).params().is_empty() {
                        return Err(message(
                            &rel.name,
                            format!("the imported relation `{shown}` takes relation parameters"),
                        ));
                    }
                    RelNames::Import {
                        pred,
                        mount,
                        rel: dep,
                    }
                }
                RelationKind::Facts(tuples) => {
                    let facts = self.k.store.name_append(pred, "facts");
                    let dec = self.k.store.name_append(pred, "dec");
                    let list = self.cnst(facts, &[]);
                    let fin = self.fin_list(&rel.column_types(), tuples.clone(), list);
                    RelNames::Facts {
                        pred,
                        dec,
                        fin: Arc::new(fin),
                    }
                }
                RelationKind::Rules(rules) => {
                    let mut used: Vec<String> = Vec::new();
                    let mut ctors = Vec::new();
                    for (c, clause) in rules.clauses.iter().enumerate() {
                        let mut label = clause.label.clone().unwrap_or_else(|| format!("c{c}"));
                        while used.contains(&label) || label == "rec" {
                            label.push('_');
                        }
                        ctors.push(self.k.store.name_append(pred, &label));
                        used.push(label);
                    }
                    RelNames::Rules {
                        pred,
                        ctors,
                        column_params: column_k[i],
                    }
                }
            });
        }
        let mut funs = Vec::new();
        for (i, f) in program.functions.iter().enumerate() {
            let Some(m) = functions.models.get(i) else {
                funs.push(None);
                continue;
            };
            let value = self
                .model_const(&m.value)
                .ok_or_else(|| message(&f.name, format!("unknown model `{}`", m.value)))?;
            let defined = match &m.defined {
                Some(d) => Some(
                    self.model_const(d)
                        .ok_or_else(|| message(&f.name, format!("unknown domain `{d}`")))?,
                ),
                None => None,
            };
            funs.push(Some((value, defined)));
        }
        let order = declaration_order(checked);
        let mut position = vec![0; order.len()];
        for (at, c) in order.iter().enumerate() {
            position[*c] = at;
        }
        let data = MountData {
            checked: checked.clone(),
            rels,
            funs,
            engine: functions.engine.clone(),
            position,
        };
        for (i, rel) in program.relations.iter().enumerate() {
            if let RelNames::Facts { pred, dec, fin } = &data.rels[i] {
                self.declare_facts(&rel.name, *pred, *dec, fin)?;
            }
        }
        let mut blocks = 0;
        for index in order {
            self.declare_component(&data, &checked.components()[index])?;
            blocks += 1;
        }
        let index = self.logic.mounts.len();
        let mut fp = crate::cache::fnv(fol_logic::render::program(program).as_bytes());
        for m in &functions.models {
            fp = crate::cache::fnv1a(format!("{m:?}").as_bytes(), fp);
            if let Some(model) = self.globals.fingerprints.get(&m.value) {
                fp = crate::cache::fnv1a(&model.to_le_bytes(), fp);
            }
        }
        for r in &data.rels {
            if let RelNames::Import { pred, .. } = r {
                let fol = crate::names::fol_path(&self.render_name(*pred));
                if let Some(dep) = self.globals.fingerprints.get(&fol) {
                    fp = crate::cache::fnv1a(&dep.to_le_bytes(), fp);
                }
            }
        }
        for (i, r) in data.rels.iter().enumerate() {
            let Some(p) = r.pred() else {
                continue;
            };
            if matches!(r, RelNames::Import { .. }) {
                continue;
            }
            self.logic.by_const.insert(p, (index, RelId(i as u32)));
            let fol = crate::names::fol_path(&self.render_name(p));
            self.globals.fingerprints.insert(fol.clone(), fp);
            if let RelNames::Rules { ctors, .. } = r {
                for c in ctors {
                    let short = self.k.store.name_last_str(*c).unwrap_or("").to_string();
                    self.globals
                        .fingerprints
                        .insert(format!("{fol}::{short}"), fp);
                }
            }
        }
        self.logic.mounts.push(Mount {
            data: Arc::new(data),
            worlds: BTreeMap::new(),
            extensions: BTreeMap::new(),
        });
        let declarations = self.emitted[start..]
            .iter()
            .filter_map(Declaration::name)
            .map(|n| self.render_name(n))
            .collect();
        Ok(MountReport {
            declarations,
            blocks,
        })
    }

    fn col_deq(&mut self, ty: ColumnType) -> ExprId {
        match ty {
            ColumnType::Int(_) => self.rconst("Int.decEq"),
            ColumnType::Bol => self.rconst("Bool.decEq"),
            ColumnType::Chr => self.rconst("Char.decEq"),
            ColumnType::Str => self.rconst("String.decEq"),
        }
    }

    /// Decidable equality of the tuple type of `cols`.
    fn tuple_deq(&mut self, cols: &[ColumnType]) -> ExprId {
        match cols {
            [] => self.rconst("rel.Unit.decEq"),
            [one] => self.col_deq(*one),
            [first, rest @ ..] => {
                let a = self.col_model(*first);
                let b = self.tuple_model(rest);
                let da = self.col_deq(*first);
                let db = self.tuple_deq(rest);
                let f = self.rconst("rel.Prod.decEq");
                self.app(f, &[a, b, da, db])
            }
        }
    }

    /// `F.facts`, `F`, and `F.dec` for a `con` relation.
    pub(crate) fn declare_facts(
        &mut self,
        name: &str,
        pred: NameId,
        dec: NameId,
        fin: &FinList,
    ) -> Result<(), ProofError> {
        let facts = self
            .k
            .store
            .const_name(fin.list)
            .ok_or_else(|| message(name, "facts list is not a constant"))?;
        let list = self.rconst0("List");
        let list_ty = self.app(list, &[fin.ty]);
        self.rel_define(facts, list_ty, fin.suffixes[0], name)?;
        let mut xs = Vec::new();
        for (j, c) in fin.cols.iter().enumerate() {
            let ty = self.col_model(*c);
            xs.push(self.mk_local(&format!("x{j}"), ty, BinderInfo::Default));
        }
        let tuple = self.tuple_value(&fin.cols, &xs);
        let body = self.mem_prop(fin, tuple);
        let value = self.k.store.mk_lambda_fvars(&xs, body);
        let ty = self.pred_model(&fin.cols);
        self.rel_define(pred, ty, value, name)?;
        let deq = self.tuple_deq(&fin.cols);
        let mem_dec = self.rconst0("rel.Mem.dec");
        let body = self.app(mem_dec, &[fin.ty, deq, tuple, fin.list]);
        let value = self.k.store.mk_lambda_fvars(&xs, body);
        let p = self.cnst(pred, &[]);
        let applied = self.app(p, &xs);
        let d = self.cnst(self.n.decidable, &[]);
        let dty = self.app(d, &[applied]);
        let ty = self.k.store.mk_pi_fvars(&xs, dty);
        self.rel_define(dec, ty, value, name)?;
        self.globals.decidable.push((pred, dec));
        Ok(())
    }

    /// One inductive block for a component.
    fn declare_component(&mut self, data: &MountData, comp: &Component) -> Result<(), ProofError> {
        let program = data.checked.program();
        let first = program.relation(comp.relations[0]);
        let what = first.name.clone();
        let k = match data.rels[comp.relations[0].index()] {
            RelNames::Rules { column_params, .. } => column_params,
            _ => return Err(message(&what, "not a rule set")),
        };
        let mut fixed = Vec::new();
        let mut params = Vec::new();
        for p in first.params() {
            let rel = program.relation(*p);
            let ty = self.pred_model(&rel.column_types());
            let x = self.mk_local(&rel.name, ty, BinderInfo::Default);
            params.push(x);
            fixed.push(x);
        }
        let mut heads = Vec::new();
        for col in &first.columns[..k] {
            let ty = self.col_model(col.ty);
            let x = self.mk_local(&col.name, ty, BinderInfo::Default);
            heads.push(x);
            fixed.push(x);
        }
        let prop = self.prop();
        let mut types = Vec::new();
        let mut ctor_lists = Vec::new();
        for member in &comp.relations {
            let rel = program.relation(*member);
            let (pred, ctor_names) = match &data.rels[member.index()] {
                RelNames::Rules { pred, ctors, .. } => (*pred, ctors.clone()),
                _ => return Err(message(&rel.name, "not a rule set")),
            };
            if rel.params().len() != params.len() {
                return Err(message(
                    &rel.name,
                    "members of a component take different relation parameters",
                ));
            }
            let mut index_locals = Vec::new();
            for col in &rel.columns[k..] {
                let ty = self.col_model(col.ty);
                index_locals.push(self.mk_local(&col.name, ty, BinderInfo::Default));
            }
            let mut all = fixed.clone();
            all.extend(index_locals);
            let ity = self.k.store.mk_pi_fvars(&all, prop);
            let rules = rel
                .rules()
                .ok_or_else(|| message(&rel.name, "not a rule set"))?;
            let mut ctors = Vec::new();
            for (ci, clause) in rules.clauses.iter().enumerate() {
                let mut vars = Vec::new();
                let mut fields = Vec::new();
                for (v, var) in clause.vars.iter().enumerate() {
                    if v < k {
                        vars.push(heads[v]);
                        continue;
                    }
                    let ty = self.col_model(var.ty);
                    let name = var.name.clone().unwrap_or_else(|| format!("_x{v}"));
                    let x = self.mk_local(&name, ty, BinderInfo::Default);
                    vars.push(x);
                    fields.push(x);
                }
                let cx = Ctx {
                    data,
                    owner: *member,
                    rules,
                    params: &params,
                    clause,
                };
                for (j, lit) in clause.body.iter().enumerate() {
                    let p = self
                        .literal_prop(&cx, &vars, lit)
                        .map_err(|e| message(&rel.name, e.text()))?;
                    fields.push(self.mk_local(&hyp_name(j), p, BinderInfo::Default));
                }
                let c = self.cnst(pred, &[]);
                let mut args = fixed.clone();
                args.extend_from_slice(&vars[k..rel.arity()]);
                let result = self.app(c, &args);
                let body = self.k.store.mk_pi_fvars(&fields, result);
                let full = self.k.store.mk_pi_fvars(&fixed, body);
                let full = implicit_prefix(&mut self.k.store, full, fixed.len());
                ctors.push((ctor_names[ci], full));
            }
            ctor_lists.push((pred, ctor_names));
            types.push(InductiveType {
                name: pred,
                ty: ity,
                ctors,
            });
        }
        let decl = Declaration::Inductive(InductiveDecl {
            level_params: Vec::new(),
            num_params: fixed.len() as u32,
            types,
        });
        self.rel_add(decl, &what)?;
        for (pred, ctors) in ctor_lists {
            self.globals.info.insert(pred, GlobalKind::Log { ctors });
        }
        Ok(())
    }
}
