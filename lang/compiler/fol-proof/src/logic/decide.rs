//! `evl` on ground queries of mounted rule sets: the engine answers, and the
//! answer comes back as a `Decidable` instance whose proof the kernel checks.
//! A relation literal passed to a relation parameter reaches the engine as
//! the input relation of its table's index, and a relation of a dependency
//! as an imported relation, its extension evaluated in the dependency's
//! mount.

use std::collections::BTreeSet;
use std::sync::Arc;

use fol_kernel::ExprId;
use fol_logic::{
    ColumnType, EvalOptions, Evaluation, Inputs, RelId, RelationKind, Target, Tuple, Value,
};

use super::proof::Prover;
use super::{MountData, RelNames, Table};
use crate::engine::{Engine, Fail, FR};

/// The most tuples one `evl` call lets the engine derive.
const ENGINE_FUEL: u64 = 1_000_000;

struct RelationInputs {
    tables: Vec<Table>,
    reads: Vec<Option<Vec<ColumnType>>>,
}

impl RelationInputs {
    fn new(tables: Vec<Table>) -> Self {
        let reads = vec![None; tables.len()];
        Self { tables, reads }
    }

    fn read(&mut self, index: usize, cols: &[ColumnType]) -> FR<Target> {
        let slot = self
            .reads
            .get_mut(index)
            .ok_or_else(|| Fail::msg("unregistered relation table"))?;
        if slot.as_ref().is_some_and(|previous| previous != cols) {
            return Err(Fail::msg(
                "one relation table is passed to relation parameters of different column types",
            ));
        }
        *slot = Some(cols.to_vec());
        Ok(Target::Input(index))
    }

    fn register(&mut self, table: Table, cols: &[ColumnType]) -> FR<Target> {
        if table.fin.cols.as_slice() != cols {
            return Err(Fail::msg("foreign fact table has different column types"));
        }
        let index = self
            .tables
            .iter()
            .position(|existing| existing.pred == table.pred)
            .unwrap_or_else(|| {
                let index = self.tables.len();
                self.tables.push(table);
                self.reads.push(None);
                index
            });
        self.read(index, cols)
    }

    fn for_evaluation(&self) -> Inputs {
        let mut inputs = Inputs::new();
        for (table, cols) in self.tables.iter().zip(&self.reads) {
            match cols {
                Some(cols) => inputs.add(cols.clone(), table.fin.tuples.iter().cloned()),
                None => inputs.add(table.fin.cols.clone(), std::iter::empty()),
            };
        }
        inputs
    }
}

impl Engine {
    /// The relation instance a closed predicate term names.
    fn rel_target_of(
        &mut self,
        data: &MountData,
        mount: usize,
        e: ExprId,
        cols: &[ColumnType],
        inputs: &mut RelationInputs,
    ) -> FR<Option<Target>> {
        let e = self.instantiate(e);
        let (f, args) = self.k.store.app_args(e);
        let Some(c) = self.k.store.const_name(f) else {
            return Ok(None);
        };
        if let Some(&i) = self.logic.table_by_const.get(&c) {
            if !args.is_empty() {
                return Ok(None);
            }
            return inputs.read(i, cols).map(Some);
        }
        let Some(&(m, rel)) = self.logic.by_const.get(&c) else {
            return Ok(None);
        };
        if m != mount {
            if !args.is_empty() {
                return Ok(None);
            }
            if let Some((index, _)) = data.rels.iter().enumerate().find(|(_, names)| {
                matches!(names, RelNames::Import { mount, rel: source, .. } if *mount == m && *source == rel)
            }) {
                let imported = RelId(index as u32);
                if data.checked.program().relation(imported).column_types().as_slice() != cols {
                    return Err(Fail::msg("imported relation has different column types"));
                }
                return Ok(Some(Target::rel(imported)));
            }
            return match &self.logic.mounts[m].data.rels[rel.index()] {
                RelNames::Facts { pred, fin, .. } => inputs
                    .register(
                        Table {
                            pred: *pred,
                            fin: fin.clone(),
                        },
                        cols,
                    )
                    .map(Some),
                _ => Ok(None),
            };
        }
        let program = data.checked.program();
        let relation = program.relation(rel);
        if args.len() != relation.params().len() {
            return Ok(None);
        }
        let mut params = Vec::new();
        for (a, p) in args.into_iter().zip(relation.params()) {
            let pcols = program.relation(*p).column_types();
            match self.rel_target_of(data, mount, a, &pcols, inputs)? {
                Some(t) => params.push(t),
                None => return Ok(None),
            }
        }
        Ok(Some(Target::with(rel, params)))
    }

    /// A `Decidable p` instance for a ground query `p = R(rels.., values..)`
    /// of a mounted rule set; `None` when `p` is not one.
    pub(crate) fn logic_decide(&mut self, p: ExprId) -> FR<Option<ExprId>> {
        let (f, args) = self.k.store.app_args(p);
        let Some(c) = self.k.store.const_name(f) else {
            return Ok(None);
        };
        let Some(&(mount, rel)) = self.logic.by_const.get(&c) else {
            return Ok(None);
        };
        let data = self.logic.mounts[mount].data.clone();
        let program = data.checked.program();
        let relation = program.relation(rel);
        let Some(rules) = relation.rules() else {
            return Ok(None);
        };
        let np = rules.params.len();
        if args.len() != np + relation.arity() {
            return Ok(None);
        }
        let mut relation_inputs = RelationInputs::new(self.logic.tables.clone());
        let mut params = Vec::new();
        for (a, slot) in args[..np].iter().zip(&rules.params) {
            let cols = program.relation(*slot).column_types();
            match self.rel_target_of(&data, mount, *a, &cols, &mut relation_inputs)? {
                Some(t) => params.push(t),
                None => return Ok(None),
            }
        }
        let mut tuple: Vec<Value> = Vec::new();
        for (a, col) in args[np..].iter().zip(&relation.columns) {
            match self.value_of_model(*a, col.ty)? {
                Some(v) => tuple.push(v),
                None => return Ok(None),
            }
        }
        let target = Target::with(rel, params);
        let functions = (data.engine)();
        let mut inputs = relation_inputs.for_evaluation();
        self.supply_imports(&data, &mut inputs)?;
        let options = EvalOptions {
            provenance: true,
            fuel: Some(self.fuel.left.min(ENGINE_FUEL)),
        };
        let eval = Evaluation::run(
            &data.checked,
            &inputs,
            &functions,
            std::slice::from_ref(&target),
            options,
        )
        .map_err(|e| Fail::msg(format!("the logic engine failed: {e}")))?;
        let pv = Prover {
            mount,
            data: &data,
            eval: &eval,
            functions: &functions,
            tables: &relation_inputs.tables,
        };
        let admitted = tuple
            .iter()
            .zip(&relation.columns)
            .all(|(v, c)| c.ty.admits(v));
        let holds = admitted
            && eval
                .extension(&target)
                .map_err(|e| Fail::msg(e.to_string()))?
                .contains(&tuple);
        let decidable = self.k.store.name("Decidable");
        if holds {
            let d = eval
                .derive(&target, &tuple)
                .map_err(|e| Fail::msg(e.to_string()))?
                .ok_or_else(|| Fail::msg("the engine holds a tuple it cannot derive"))?;
            let proof = self.prove_derivation(&pv, &d, &args[..np])?;
            let n = self.k.store.name_append(decidable, "isTrue");
            let c = self.cnst(n, &[]);
            return Ok(Some(self.app(c, &[p, proof])));
        }
        let pattern: Vec<Option<Value>> = tuple.into_iter().map(Some).collect();
        let proof = self.absent_proof(&pv, &target, &args[..np], &pattern)?;
        let n = self.k.store.name_append(decidable, "isFalse");
        let c = self.cnst(n, &[]);
        Ok(Some(self.app(c, &[p, proof])))
    }

    /// Supplies the extension of every relation of a dependency that `data`
    /// imports.
    fn supply_imports(&mut self, data: &MountData, inputs: &mut Inputs) -> FR<()> {
        for (i, names) in data.rels.iter().enumerate() {
            if let RelNames::Import { mount, rel, .. } = names {
                let tuples = self.import_extension(*mount, *rel)?;
                inputs.import(RelId(i as u32), tuples.iter().cloned());
            }
        }
        Ok(())
    }

    /// The extension of relation `rel` of mount `mount`.
    fn import_extension(&mut self, mount: usize, rel: RelId) -> FR<Arc<BTreeSet<Tuple>>> {
        if let Some(known) = self.logic.mounts[mount].extensions.get(&rel) {
            return Ok(known.clone());
        }
        let data = self.logic.mounts[mount].data.clone();
        let tuples = match (
            &data.rels[rel.index()],
            &data.checked.program().relation(rel).kind,
        ) {
            (_, RelationKind::Facts(tuples)) => tuples.iter().cloned().collect(),
            (RelNames::Import { mount, rel, .. }, _) => {
                (*self.import_extension(*mount, *rel)?).clone()
            }
            _ => {
                let target = Target::rel(rel);
                self.with_prover(mount, std::slice::from_ref(&target), |_, pv| {
                    pv.eval
                        .extension(&target)
                        .cloned()
                        .map_err(|e| Fail::msg(format!("the logic engine failed: {e}")))
                })?
            }
        };
        let tuples = Arc::new(tuples);
        self.logic.mounts[mount]
            .extensions
            .insert(rel, tuples.clone());
        Ok(tuples)
    }

    /// Runs `f` with a prover over the evaluation of `roots` in mount `mount`.
    pub(crate) fn with_prover<T>(
        &mut self,
        mount: usize,
        roots: &[Target],
        f: impl FnOnce(&mut Engine, &Prover) -> FR<T>,
    ) -> FR<T> {
        let data = self.logic.mounts[mount].data.clone();
        let functions = (data.engine)();
        let mut inputs = Inputs::new();
        self.supply_imports(&data, &mut inputs)?;
        let options = EvalOptions {
            provenance: true,
            fuel: Some(self.fuel.left.min(ENGINE_FUEL)),
        };
        let eval = Evaluation::run(&data.checked, &inputs, &functions, roots, options)
            .map_err(|e| Fail::msg(format!("the logic engine failed: {e}")))?;
        let pv = Prover {
            mount,
            data: &data,
            eval: &eval,
            functions: &functions,
            tables: &[],
        };
        f(self, &pv)
    }
}
