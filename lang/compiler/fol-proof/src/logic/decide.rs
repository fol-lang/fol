//! `evl` on ground queries of mounted rule sets: the engine answers, and the
//! answer comes back as a `Decidable` instance whose proof the kernel checks.

use fol_kernel::ExprId;
use fol_logic::{EvalOptions, Evaluation, Inputs, Target, Value};

use super::proof::Prover;
use super::MountData;
use crate::engine::{Engine, Fail, FR};

/// The most tuples one `evl` call lets the engine derive.
const ENGINE_FUEL: u64 = 1_000_000;

impl Engine {
    /// The relation instance a closed predicate term names, if it is one.
    fn rel_target_of(&mut self, data: &MountData, mount: usize, e: ExprId) -> FR<Option<Target>> {
        let e = self.instantiate(e);
        let (f, args) = self.k.store.app_args(e);
        let Some(c) = self.k.store.const_name(f) else {
            return Ok(None);
        };
        let Some(&(m, rel)) = self.logic.by_const.get(&c) else {
            return Ok(None);
        };
        let relation = data.checked.program().relation(rel);
        if m != mount || args.len() != relation.params().len() {
            return Ok(None);
        }
        let mut params = Vec::new();
        for a in args {
            match self.rel_target_of(data, mount, a)? {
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
        let relation = data.checked.program().relation(rel);
        let Some(rules) = relation.rules() else {
            return Ok(None);
        };
        let np = rules.params.len();
        if args.len() != np + relation.arity() {
            return Ok(None);
        }
        let mut params = Vec::new();
        for a in &args[..np] {
            match self.rel_target_of(&data, mount, *a)? {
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
        let inputs = Inputs::new();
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
}
