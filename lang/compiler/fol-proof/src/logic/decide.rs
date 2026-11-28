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
use super::{MountData, RelNames};
use crate::engine::{Engine, Fail, FR};

/// The most tuples one `evl` call lets the engine derive.
const ENGINE_FUEL: u64 = 1_000_000;

impl Engine {
    /// The relation instance a closed predicate term names, if it is one,
    /// passed where columns `cols` are expected. `inputs[i]` records the
    /// columns relation literal `i` is read at.
    fn rel_target_of(
        &mut self,
        data: &MountData,
        mount: usize,
        e: ExprId,
        cols: &[ColumnType],
        inputs: &mut [Option<Vec<ColumnType>>],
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
            match &inputs[i] {
                Some(prev) if prev != cols => {
                    return Err(Fail::msg(
                        "one relation literal is passed to relation parameters of different column types",
                    ))
                }
                _ => inputs[i] = Some(cols.to_vec()),
            }
            return Ok(Some(Target::Input(i)));
        }
        let Some(&(m, rel)) = self.logic.by_const.get(&c) else {
            return Ok(None);
        };
        let program = data.checked.program();
        let relation = program.relation(rel);
        if m != mount || args.len() != relation.params().len() {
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
        let tables = self.logic.tables.clone();
        let mut read_at = vec![None; tables.len()];
        let mut params = Vec::new();
        for (a, slot) in args[..np].iter().zip(&rules.params) {
            let cols = program.relation(*slot).column_types();
            match self.rel_target_of(&data, mount, *a, &cols, &mut read_at)? {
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
        let mut inputs = Inputs::new();
        for (t, cols) in tables.iter().zip(read_at) {
            match cols {
                Some(cols) => inputs.add(cols, t.fin.tuples.iter().cloned()),
                None => inputs.add(t.fin.cols.clone(), std::iter::empty()),
            };
        }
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
            tables: &tables,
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
