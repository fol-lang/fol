//! Proof terms from engine evidence. A derivation becomes a constructor
//! term; an absent tuple is refuted through `R.sound`; `R.sound` itself is
//! an induction over the block whose every case is a closed-world case
//! split. The engine only proposes these terms: the kernel checks them.
//!
//! The case split eliminates one membership hypothesis `rel::Mem(a, L)` at a
//! time with `rel::Forall::mem`, at a motive `Q(t)` that rebuilds the
//! remaining goal with `a`'s unbound variables replaced by columns of `t`.
//! Each element of `L` either contradicts a bound column (refuted by
//! boolean equality) or continues the split with those columns fixed.
//! Comparisons and negated goals are dropped once they hold, and refuted
//! (by evaluation, or by a derivation of the negated goal) once they fail.
//!
//! A rule-set instance is an engine `Target` (which tuples) together with
//! the kernel predicates passed for its relation parameters (which
//! proposition); they differ only where `goal_rel_args` passes the empty
//! relation to a parameter that is never read. An input target is a
//! relation literal's table, read like a `con` relation. A relation of a
//! dependency takes its proofs and its closed world from the dependency's
//! mount, evaluated by a prover of its own.

use std::collections::BTreeMap;
use std::sync::Arc;

use fol_kernel::{BinderInfo, Declaration, ExprId};
use fol_logic::check::{assignable, Side};
use fol_logic::eval::matches;
use fol_logic::{
    eval_expr, Clause, ColumnType, Compare, Derivation, Evaluation, Functions, Goal, Justification,
    Literal, Premise, Program, RelId, RelationKind, Rules, Target, Term, Tuple, Value,
};

use super::model::Ctx;
use super::{FinList, MountData, RelNames, Table, World};
use crate::engine::{kernel_limits, Engine, Fail, DEFAULT_FUEL, FR};

/// The evidence one `evl` call works from.
pub(crate) struct Prover<'p, 'e> {
    pub mount: usize,
    pub data: &'p MountData,
    pub eval: &'p Evaluation<'e>,
    pub functions: &'p Functions,
    /// The relation literals, by input index.
    pub tables: &'p [Table],
}

/// The clause a closed-world case is about.
struct CloseCx<'c> {
    owner: RelId,
    clause: &'c Clause,
    rules: &'c Rules,
    /// Kernel predicates of the instance's relation parameters.
    params: Vec<ExprId>,
    targets: &'c [Target],
    arity: usize,
    /// The extension the clause's head must land in.
    goal: Arc<FinList>,
}

/// A hypothesis still to use: a membership in a finite list, or the proof
/// of a negated goal or comparison.
#[derive(Clone)]
struct Pend {
    lit: usize,
    proof: ExprId,
    fin: Option<Arc<FinList>>,
}

enum Check {
    /// Column `j` must hold this value.
    Value(usize, Value),
    /// Column `j` must equal column `i`.
    Same(usize, usize),
}

fn engine_fail(e: impl std::fmt::Display) -> Fail {
    Fail::msg(format!("the logic engine failed: {e}"))
}

fn target_rel(target: &Target) -> FR<RelId> {
    match target {
        Target::Rel { relation, .. } => Ok(*relation),
        Target::Input(_) => Err(Fail::msg("a relation literal is not a rule set")),
    }
}

/// The table of an input target.
fn input_table<'p>(pv: &Prover<'p, '_>, target: &Target) -> FR<Option<&'p Table>> {
    match target {
        Target::Input(i) => pv
            .tables
            .get(*i)
            .map(Some)
            .ok_or_else(|| Fail::msg("an input relation that is no relation literal")),
        Target::Rel { .. } => Ok(None),
    }
}

/// The index of `tuple` in a table's list.
fn table_index(t: &Table, tuple: &Tuple) -> FR<usize> {
    t.fin
        .tuples
        .iter()
        .position(|x| x == tuple)
        .ok_or_else(|| Fail::msg("a tuple is not in its relation literal"))
}

/// The relation a goal reads inside an instance whose parameters are
/// `targets`.
pub(crate) fn goal_target(
    program: &Program,
    rules: &Rules,
    targets: &[Target],
    goal: &Goal,
) -> Target {
    let resolve = |rel: RelId| match program.relation(rel).kind {
        RelationKind::Param { .. } => rules
            .params
            .iter()
            .position(|p| *p == rel)
            .and_then(|slot| targets.get(slot).cloned())
            .unwrap_or(Target::rel(rel)),
        _ => Target::rel(rel),
    };
    match program.relation(goal.relation).kind {
        RelationKind::Rules(_) => Target::with(
            goal.relation,
            goal.rel_args.iter().map(|a| resolve(*a)).collect(),
        ),
        _ => resolve(goal.relation),
    }
}

type Memo = BTreeMap<(usize, Vec<ExprId>), ExprId>;

impl Engine {
    fn cw_ctx<'a>(&self, pv: &'a Prover, cc: &'a CloseCx) -> Ctx<'a> {
        Ctx {
            data: pv.data,
            owner: cc.owner,
            rules: cc.rules,
            params: &cc.params,
            clause: cc.clause,
        }
    }

    /// `R kparams..`: the kernel predicate of a relation instance.
    fn kpred(&mut self, pv: &Prover, rel: RelId, kparams: &[ExprId]) -> FR<ExprId> {
        let pred = pv.data.rels[rel.index()]
            .pred()
            .ok_or_else(|| Fail::msg("a relation parameter is not a relation"))?;
        let c = self.cnst(pred, &[]);
        Ok(self.app(c, kparams))
    }

    /// The column types and kernel predicate of a target instance.
    fn target_pred(
        &mut self,
        pv: &Prover,
        target: &Target,
        kparams: &[ExprId],
    ) -> FR<(Vec<ColumnType>, ExprId)> {
        if let Some(t) = input_table(pv, target)? {
            return Ok((t.fin.cols.clone(), self.cnst(t.pred, &[])));
        }
        let rel = target_rel(target)?;
        let cols = pv.data.checked.program().relation(rel).column_types();
        Ok((cols, self.kpred(pv, rel, kparams)?))
    }

    /// The finite list an instance's tuples lie in, and the soundness
    /// theorem that turns a proof of `R(args)` into membership in it.
    fn fin_of(
        &mut self,
        pv: &Prover,
        target: &Target,
        kparams: &[ExprId],
    ) -> FR<(Arc<FinList>, Option<ExprId>)> {
        if let Some(t) = input_table(pv, target)? {
            return Ok((t.fin.clone(), None));
        }
        let rel = target_rel(target)?;
        match &pv.data.rels[rel.index()] {
            RelNames::Facts { fin, .. } => Ok((fin.clone(), None)),
            RelNames::Rules { .. } => {
                let w = self.ensure_world(pv, target, kparams)?;
                let sound = self.cnst(w.sound, &[]);
                Ok((w.fin, Some(sound)))
            }
            RelNames::Import { mount, rel, .. } => self.import_fin(*mount, *rel),
            RelNames::Param => Err(Fail::msg("a relation parameter is not a relation")),
        }
    }

    /// [`Self::fin_of`] for relation `rel` of mount `mount`, a dependency.
    fn import_fin(&mut self, mount: usize, rel: RelId) -> FR<(Arc<FinList>, Option<ExprId>)> {
        let data = self.logic.mounts[mount].data.clone();
        match &data.rels[rel.index()] {
            RelNames::Facts { fin, .. } => Ok((fin.clone(), None)),
            RelNames::Rules { .. } => {
                let target = Target::rel(rel);
                self.with_prover(mount, std::slice::from_ref(&target), |me, pv| {
                    me.fin_of(pv, &target, &[])
                })
            }
            RelNames::Import { mount, rel, .. } => self.import_fin(*mount, *rel),
            RelNames::Param => Err(Fail::msg("a relation parameter is not a relation")),
        }
    }

    /// A proof of `R(tuple..)` for relation `rel` of mount `mount`, a
    /// dependency.
    fn import_proof(&mut self, mount: usize, rel: RelId, tuple: &Tuple) -> FR<ExprId> {
        let target = Target::rel(rel);
        self.with_prover(mount, std::slice::from_ref(&target), |me, pv| {
            me.positive_proof(pv, &target, &[], tuple)
        })
    }

    fn extension_of<'t>(&self, pv: &'t Prover, target: &Target) -> FR<Vec<&'t Tuple>> {
        if let Some(t) = input_table(pv, target)? {
            return Ok(t.fin.tuples.iter().collect());
        }
        let rel = target_rel(target)?;
        match &pv.data.checked.program().relation(rel).kind {
            RelationKind::Facts(tuples) => Ok(tuples.iter().collect()),
            _ => Ok(pv
                .eval
                .extension(target)
                .map_err(engine_fail)?
                .iter()
                .collect()),
        }
    }

    /// A proof of `R kparams.. tuple..` for a tuple the engine holds.
    pub(crate) fn positive_proof(
        &mut self,
        pv: &Prover,
        target: &Target,
        kparams: &[ExprId],
        tuple: &Tuple,
    ) -> FR<ExprId> {
        if let Some(t) = input_table(pv, target)? {
            let i = table_index(t, tuple)?;
            return Ok(self.mem_at(&t.fin, i));
        }
        let rel = target_rel(target)?;
        match &pv.data.rels[rel.index()] {
            RelNames::Facts { fin, .. } => {
                let i = fin
                    .tuples
                    .iter()
                    .position(|t| t == tuple)
                    .ok_or_else(|| Fail::msg("a fact is not in its fact base"))?;
                return Ok(self.mem_at(fin, i));
            }
            RelNames::Import { mount, rel, .. } => return self.import_proof(*mount, *rel, tuple),
            _ => {}
        }
        let d = pv
            .eval
            .derive(target, tuple)
            .map_err(engine_fail)?
            .ok_or_else(|| Fail::msg("the engine holds a tuple it cannot derive"))?;
        self.prove_derivation(pv, &d, kparams)
    }

    /// The constructor term of a derivation's root, at `kparams`.
    pub(crate) fn prove_derivation(
        &mut self,
        pv: &Prover,
        d: &Derivation,
        kparams: &[ExprId],
    ) -> FR<ExprId> {
        let mut memo = Memo::new();
        self.node_proof(pv, d, d.root, kparams, &mut memo)
    }

    fn node_proof(
        &mut self,
        pv: &Prover,
        d: &Derivation,
        index: usize,
        kparams: &[ExprId],
        memo: &mut Memo,
    ) -> FR<ExprId> {
        let key = (index, kparams.to_vec());
        if let Some(p) = memo.get(&key) {
            return Ok(*p);
        }
        self.tick()?;
        let program = pv.data.checked.program();
        let node = d
            .nodes
            .get(index)
            .ok_or_else(|| Fail::msg("a premise is not a node"))?;
        let proof = match &node.justification {
            Justification::Fact { index } => {
                let rel = target_rel(&node.target)?;
                match &pv.data.rels[rel.index()] {
                    RelNames::Facts { fin, .. } => self.mem_at(fin, *index),
                    _ => return Err(Fail::msg("a fact node of a rule set")),
                }
            }
            Justification::Input => {
                let t = input_table(pv, &node.target)?
                    .ok_or_else(|| Fail::msg("an input node of a relation"))?;
                let i = table_index(t, &node.tuple)?;
                self.mem_at(&t.fin, i)
            }
            Justification::Import => {
                let rel = target_rel(&node.target)?;
                match &pv.data.rels[rel.index()] {
                    RelNames::Import { mount, rel, .. } => {
                        self.import_proof(*mount, *rel, &node.tuple)?
                    }
                    _ => return Err(Fail::msg("an import node of a local relation")),
                }
            }
            Justification::Clause {
                clause,
                bindings,
                premises,
            } => {
                let Target::Rel { relation, .. } = &node.target else {
                    return Err(Fail::msg("a clause node of an input"));
                };
                let rules = program
                    .relation(*relation)
                    .rules()
                    .ok_or_else(|| Fail::msg("a clause node of a fact base"))?;
                let ctor = match &pv.data.rels[relation.index()] {
                    RelNames::Rules { ctors, .. } => ctors[*clause],
                    _ => return Err(Fail::msg("a clause node of a fact base")),
                };
                let rule = &rules.clauses[*clause];
                let vals: Vec<ExprId> = bindings.iter().map(|v| self.value_model(v)).collect();
                let mut args = kparams.to_vec();
                args.extend_from_slice(&vals);
                for (lit, premise) in rule.body.iter().zip(premises) {
                    let cx = Ctx {
                        data: pv.data,
                        owner: *relation,
                        rules,
                        params: kparams,
                        clause: rule,
                    };
                    let p = match (lit, premise) {
                        (Literal::Goal(g), Premise::Goal { node }) => {
                            let kp = self.goal_rel_args(&cx, g)?;
                            self.node_proof(pv, d, *node, &kp, memo)?
                        }
                        (Literal::Not(g), Premise::Absent { target, pattern }) => {
                            let kp = self.goal_rel_args(&cx, g)?;
                            self.absent_proof(pv, target, &kp, pattern)?
                        }
                        (Literal::Compare(c), Premise::Compare { .. }) => {
                            let prop = self.compare_prop(&cx, &vals, c)?;
                            self.evl_proof(prop)?.ok_or_else(|| {
                                Fail::msg("a comparison of a derivation is not decidable")
                            })?
                        }
                        _ => return Err(Fail::msg("a premise of the wrong kind")),
                    };
                    args.push(p);
                }
                let c = self.cnst(ctor, &[]);
                self.app(c, &args)
            }
        };
        memo.insert(key, proof);
        Ok(proof)
    }

    /// `exi z.., pred(args)` with the first `fixed.len()` wildcards fixed.
    fn rel_exists(
        &mut self,
        pred: ExprId,
        cols: &[ColumnType],
        pattern: &[Option<Value>],
        fixed: &[ExprId],
    ) -> FR<ExprId> {
        let mut args = Vec::new();
        let mut bound = Vec::new();
        let mut w = 0;
        for (v, c) in pattern.iter().zip(cols) {
            match v {
                Some(v) => args.push(self.value_model(v)),
                None if w < fixed.len() => {
                    args.push(fixed[w]);
                    w += 1;
                }
                None => {
                    let ty = self.col_model(*c);
                    let z = self.mk_local("z", ty, BinderInfo::Default);
                    bound.push((z, ty));
                    args.push(z);
                }
            }
        }
        let mut p = self.app(pred, &args);
        for (z, ty) in bound.into_iter().rev() {
            let lam = self.k.store.mk_lambda_fvars(&[z], p);
            p = self.mk_exists(ty, lam)?;
        }
        Ok(p)
    }

    /// A proof of `not exi z.., R kparams.. pattern..` for a pattern no
    /// tuple of the instance's extension matches.
    pub(crate) fn absent_proof(
        &mut self,
        pv: &Prover,
        target: &Target,
        kparams: &[ExprId],
        pattern: &[Option<Value>],
    ) -> FR<ExprId> {
        let (cols, pred) = self.target_pred(pv, target, kparams)?;
        let (fin, sound) = self.fin_of(pv, target, kparams)?;
        let mut zs = Vec::new();
        let mut args = Vec::new();
        for (v, c) in pattern.iter().zip(&cols) {
            match v {
                Some(v) => args.push((self.value_model(v), Some(v.clone()))),
                None => {
                    let ty = self.col_model(*c);
                    let z = self.mk_local("z", ty, BinderInfo::Default);
                    zs.push((z, ty));
                    args.push((z, None));
                }
            }
        }
        let exprs: Vec<ExprId> = args.iter().map(|a| a.0).collect();
        let g = self.app(pred, &exprs);
        let mut bound_h = self.mk_local("h", g, BinderInfo::Default);
        let mem = match sound {
            Some(s) => {
                let mut sa = exprs.clone();
                sa.push(bound_h);
                self.app(s, &sa)
            }
            None => bound_h,
        };
        let mut body = self.refute_mem(&fin, &args, mem)?;
        let false_ = self.false_prop();
        let one = self.k.store.wk.one;
        let elim_n = self.k.store.name("Exists.elim");
        let elim = self.k.store.mk_const(elim_n, &[one]);
        let fixed: Vec<ExprId> = zs.iter().map(|z| z.0).collect();
        for k in (0..zs.len()).rev() {
            let pk = self.rel_exists(pred, &cols, pattern, &fixed[..k])?;
            let hk = self.mk_local("h", pk, BinderInfo::Default);
            let inner = self.rel_exists(pred, &cols, pattern, &fixed[..k + 1])?;
            let motive = self.k.store.mk_lambda_fvars(&[zs[k].0], inner);
            let kfn = self.k.store.mk_lambda_fvars(&[zs[k].0, bound_h], body);
            body = self.app(elim, &[zs[k].1, motive, false_, hk, kfn]);
            bound_h = hk;
        }
        Ok(self.k.store.mk_lambda_fvars(&[bound_h], body))
    }

    /// `exi z.., R kparams..(..)` from a proof at the witness `tuple`.
    fn rel_exists_intro(
        &mut self,
        pv: &Prover,
        target: &Target,
        kparams: &[ExprId],
        pattern: &[Option<Value>],
        tuple: &Tuple,
        w: ExprId,
    ) -> FR<ExprId> {
        let (cols, pred) = self.target_pred(pv, target, kparams)?;
        let wits: Vec<(ExprId, ColumnType)> = pattern
            .iter()
            .zip(tuple)
            .zip(&cols)
            .filter(|((p, _), _)| p.is_none())
            .map(|((_, v), c)| (self.value_model(v), *c))
            .collect();
        let fixed: Vec<ExprId> = wits.iter().map(|w| w.0).collect();
        let one = self.k.store.wk.one;
        let intro = self.cnst(self.n.exists_intro, &[one]);
        let mut proof = w;
        for k in (0..wits.len()).rev() {
            let ty = self.col_model(wits[k].1);
            let z = self.mk_local("z", ty, BinderInfo::Default);
            let mut f = fixed[..k].to_vec();
            f.push(z);
            let inner = self.rel_exists(pred, &cols, pattern, &f)?;
            let motive = self.k.store.mk_lambda_fvars(&[z], inner);
            proof = self.app(intro, &[ty, motive, fixed[k], proof]);
        }
        Ok(proof)
    }

    /// `False` from `x == y` for distinct values of a column type.
    fn neq_false(&mut self, ty: ColumnType, x: &Value, y: &Value, e: ExprId) -> ExprId {
        let refl_false = {
            let bt = self.bool_ty();
            let f = self.cnst(self.n.bool_false, &[]);
            let r = self.rconst1("Eq.refl");
            self.app(r, &[bt, f])
        };
        let (u, v) = (self.value_model(x), self.value_model(y));
        let lemma = match ty {
            ColumnType::Int(_) => "Int.ne_of_beq_eq_false",
            ColumnType::Str => "rel.str_ne_of_beq",
            ColumnType::Chr => "rel.chr_ne_of_beq",
            ColumnType::Bol => {
                let fnt = self.rconst("Bool.false_ne_true");
                if *x == Value::Bol(false) {
                    return self.app(fnt, &[e]);
                }
                let bt = self.bool_ty();
                let symm = self.rconst1("Eq.symm");
                let flipped = self.app(symm, &[bt, u, v, e]);
                return self.app(fnt, &[flipped]);
            }
        };
        let c = self.rconst(lemma);
        self.app(c, &[u, v, refl_false, e])
    }

    /// `rel::Forall(Q, list)` from one proof per element.
    fn forall_proof(&mut self, fin: &FinList, q: ExprId, branches: &[ExprId]) -> ExprId {
        let and_intro = self.cnst(self.n.and_intro, &[]);
        let forall = self.rconst0("rel.Forall");
        let mut acc = self.cnst(self.n.true_intro, &[]);
        for i in (0..branches.len()).rev() {
            let qa = self.app(q, &[fin.elems[i]]);
            let rest = self.app(forall, &[fin.ty, q, fin.suffixes[i + 1]]);
            acc = self.app(and_intro, &[qa, rest, branches[i], acc]);
        }
        acc
    }

    /// Column equalities `t.j == v` (or `t.j == t.i`), with columns read by
    /// `col`.
    fn rel_checks(
        &mut self,
        fin: &FinList,
        checks: &[Check],
        col: impl Fn(&mut Engine, usize) -> ExprId,
    ) -> FR<Vec<ExprId>> {
        let mut out = Vec::new();
        for ch in checks {
            let (j, rhs) = match ch {
                Check::Value(j, v) => (*j, self.value_model(v)),
                Check::Same(j, i) => (*j, col(self, *i)),
            };
            let ty = self.col_model(fin.cols[j]);
            let lhs = col(self, j);
            out.push(self.mk_eq(ty, lhs, rhs)?);
        }
        Ok(out)
    }

    fn rel_refls(&mut self, fin: &FinList, checks: &[Check], actual: &[ExprId]) -> Vec<ExprId> {
        let refl = self.rconst1("Eq.refl");
        checks
            .iter()
            .map(|ch| {
                let j = match ch {
                    Check::Value(j, _) | Check::Same(j, _) => *j,
                };
                let ty = self.col_model(fin.cols[j]);
                self.app(refl, &[ty, actual[j]])
            })
            .collect()
    }

    /// The first check `s` violates, with the two differing values.
    fn violated(checks: &[Check], s: &Tuple) -> Option<(usize, usize, Value, Value)> {
        checks.iter().enumerate().find_map(|(n, ch)| match ch {
            Check::Value(j, v) if s[*j] != *v => Some((n, *j, s[*j].clone(), v.clone())),
            Check::Same(j, i) if s[*j] != s[*i] => Some((n, *j, s[*j].clone(), s[*i].clone())),
            _ => None,
        })
    }

    /// `False` from `mem : rel::Mem(tuple(args), list)` when no element of
    /// the list agrees with the bound columns of `args`.
    fn refute_mem(
        &mut self,
        fin: &FinList,
        args: &[(ExprId, Option<Value>)],
        mem: ExprId,
    ) -> FR<ExprId> {
        let arity = fin.cols.len();
        let checks: Vec<Check> = args
            .iter()
            .enumerate()
            .filter_map(|(j, a)| a.1.clone().map(|v| Check::Value(j, v)))
            .collect();
        let t = self.mk_local("t", fin.ty, BinderInfo::Default);
        let tys = self.rel_checks(fin, &checks, |me, j| me.tuple_proj(arity, t, j))?;
        let locals: Vec<ExprId> = tys
            .iter()
            .map(|ty| self.mk_local("e", *ty, BinderInfo::Default))
            .collect();
        let false_ = self.false_prop();
        let qbody = self.k.store.mk_pi_fvars(&locals, false_);
        let q = self.k.store.mk_lambda_fvars(&[t], qbody);
        let mut branches = Vec::new();
        for (i, s) in fin.tuples.iter().enumerate() {
            self.tick()?;
            let (n, j, x, y) = Self::violated(&checks, s)
                .ok_or_else(|| Fail::msg("the closed world holds a tuple refuted as absent"))?;
            let elem = fin.elems[i];
            let tys = self.rel_checks(fin, &checks, |me, j| me.tuple_proj(arity, elem, j))?;
            let ls: Vec<ExprId> = tys
                .iter()
                .map(|ty| self.mk_local("e", *ty, BinderInfo::Default))
                .collect();
            let f = self.neq_false(fin.cols[j], &x, &y, ls[n]);
            branches.push(self.k.store.mk_lambda_fvars(&ls, f));
        }
        let forall = self.forall_proof(fin, q, &branches);
        let exprs: Vec<ExprId> = args.iter().map(|a| a.0).collect();
        let actual = self.tuple_value(&fin.cols, &exprs);
        let fm = self.rconst0("rel.Forall.mem");
        let p = self.app(fm, &[fin.ty, q, fin.list, forall, actual, mem]);
        let refls = self.rel_refls(fin, &checks, &exprs);
        Ok(self.app(p, &refls))
    }

    /// The extension of a rule-set instance and its soundness theorem,
    /// declared for every member of the component at once.
    pub(crate) fn ensure_world(
        &mut self,
        pv: &Prover,
        target: &Target,
        kparams: &[ExprId],
    ) -> FR<World> {
        let key = (target.clone(), kparams.to_vec());
        if let Some(w) = self.logic.mounts[pv.mount].worlds.get(&key) {
            return Ok(w.clone());
        }
        let Target::Rel { relation, params } = target else {
            return Err(Fail::msg("a relation literal has no closed world to build"));
        };
        let checked = &pv.data.checked;
        let program = checked.program();
        let comp = checked
            .component(*relation)
            .ok_or_else(|| Fail::msg("a rule set outside every component"))?
            .clone();
        let closed = pv
            .eval
            .closed_world(std::slice::from_ref(target))
            .map_err(engine_fail)?;
        let k = match &pv.data.rels[relation.index()] {
            RelNames::Rules { column_params, .. } => *column_params,
            _ => return Err(Fail::msg("not a rule set")),
        };
        let mut fins = Vec::new();
        let mut sounds = Vec::new();
        for m in &comp.relations {
            let t = Target::with(*m, params.clone());
            let tuples = closed
                .get(&t)
                .ok_or_else(|| Fail::msg("the closed world misses a member of the component"))?
                .to_vec();
            let (ext, sound) = self.world_names(pv, *m, kparams.is_empty());
            let list = self.cnst(ext, &[]);
            let cols = program.relation(*m).column_types();
            let fin = self.fin_list(&cols, tuples, list);
            let l = self.rconst0("List");
            let lty = self.app(l, &[fin.ty]);
            let h = self.height_of(fin.suffixes[0]);
            self.add_decl(
                Declaration::Definition {
                    name: ext,
                    level_params: Vec::new(),
                    ty: lty,
                    value: fin.suffixes[0],
                    hints: fol_kernel::Hints::Regular(h),
                },
                kernel_limits(DEFAULT_FUEL),
            )
            .map_err(Fail::Kernel)?;
            fins.push(Arc::new(fin));
            sounds.push(sound);
        }
        let first = program.relation(comp.relations[0]);
        let mut ys = Vec::new();
        for col in &first.columns[..k] {
            let ty = self.col_model(col.ty);
            ys.push(self.mk_local(&col.name, ty, BinderInfo::Default));
        }
        let mut fixed = kparams.to_vec();
        fixed.extend_from_slice(&ys);
        let mut motives = Vec::new();
        let mut members = Vec::new();
        for (mi, m) in comp.relations.iter().enumerate() {
            let rel = program.relation(*m);
            let mut idx = Vec::new();
            for col in &rel.columns[k..] {
                let ty = self.col_model(col.ty);
                idx.push(self.mk_local(&col.name, ty, BinderInfo::Default));
            }
            let head = self.kpred(pv, *m, &fixed)?;
            let major_ty = self.app(head, &idx);
            let major = self.mk_local("h", major_ty, BinderInfo::Default);
            let mut cols_vals = ys.clone();
            cols_vals.extend_from_slice(&idx);
            let tuple = self.tuple_value(&fins[mi].cols, &cols_vals);
            let body = self.mem_prop(&fins[mi], tuple);
            let mut bs = idx.clone();
            bs.push(major);
            motives.push(self.k.store.mk_lambda_fvars(&bs, body));
            members.push((*m, idx, major, body));
        }
        let pred0 = pv.data.rels[members[0].0.index()]
            .pred()
            .ok_or_else(|| Fail::msg("not a rule set"))?;
        let rec_name = self.k.store.name_append(pred0, "rec");
        let (rec_lps, rec_ty) = match self.find(rec_name) {
            Some(info) => (info.level_params.clone(), info.ty),
            None => return Err(Fail::msg("a block without its recursor")),
        };
        let levels: Vec<_> = rec_lps.iter().map(|_| self.k.store.level_zero()).collect();
        let mut ty = self
            .k
            .store
            .instantiate_level_params(rec_ty, &rec_lps, &levels);
        for a in fixed.iter().chain(motives.iter()) {
            ty = self.pi_body(ty, *a)?;
        }
        let mut minors = Vec::new();
        for (mi, m) in comp.relations.iter().enumerate() {
            let rules = program
                .relation(*m)
                .rules()
                .ok_or_else(|| Fail::msg("not a rule set"))?;
            for clause in &rules.clauses {
                let tyw = self.whnf_pi(ty)?;
                let d = match self.k.store.kind(tyw) {
                    fol_kernel::ExprKind::Pi(_, _, d, _) => d,
                    _ => return Err(Fail::msg("malformed recursor type")),
                };
                let cc = CloseCx {
                    owner: *m,
                    clause,
                    rules,
                    params: kparams.to_vec(),
                    targets: params,
                    arity: program.relation(*m).arity(),
                    goal: fins[mi].clone(),
                };
                let minor = self.closure_minor(pv, &cc, &comp.relations, d, &ys, &fins, k)?;
                ty = self.pi_body(tyw, minor)?;
                minors.push(minor);
            }
        }
        let mut result = None;
        for (mi, (m, idx, major, body)) in members.into_iter().enumerate() {
            let pred = pv.data.rels[m.index()]
                .pred()
                .ok_or_else(|| Fail::msg("not a rule set"))?;
            let rn = self.k.store.name_append(pred, "rec");
            let rec = self.k.store.mk_const(rn, &levels);
            let mut args = fixed.clone();
            args.extend_from_slice(&motives);
            args.extend_from_slice(&minors);
            args.extend_from_slice(&idx);
            args.push(major);
            let value_body = self.app(rec, &args);
            let mut bs = ys.clone();
            bs.extend_from_slice(&idx);
            bs.push(major);
            let value = self.k.store.mk_lambda_fvars(&bs, value_body);
            let ty = self.k.store.mk_pi_fvars(&bs, body);
            self.add_decl(
                Declaration::Theorem {
                    name: sounds[mi],
                    level_params: Vec::new(),
                    ty,
                    value,
                },
                kernel_limits(DEFAULT_FUEL),
            )
            .map_err(Fail::Kernel)?;
            let world = World {
                fin: fins[mi].clone(),
                sound: sounds[mi],
            };
            let t = Target::with(m, params.clone());
            if t == *target {
                result = Some(world.clone());
            }
            self.logic.mounts[pv.mount]
                .worlds
                .insert((t, kparams.to_vec()), world);
        }
        result.ok_or_else(|| Fail::msg("the target is not a member of its component"))
    }

    /// Fresh names for the extension and soundness theorem of an instance.
    fn world_names(
        &mut self,
        pv: &Prover,
        rel: RelId,
        plain: bool,
    ) -> (fol_kernel::NameId, fol_kernel::NameId) {
        let pred = pv.data.rels[rel.index()]
            .pred()
            .unwrap_or_else(|| self.k.store.anonymous());
        let taken = self.logic.mounts[pv.mount]
            .worlds
            .keys()
            .filter(|(t, _)| matches!(t, Target::Rel { relation, .. } if *relation == rel))
            .count();
        let mut suffix = if plain {
            String::new()
        } else {
            format!("_{}", taken + 1)
        };
        loop {
            let ext = self.k.store.name_append(pred, &format!("ext{suffix}"));
            let sound = self.k.store.name_append(pred, &format!("sound{suffix}"));
            if !self.k.env.contains(ext) && !self.k.env.contains(sound) {
                return (ext, sound);
            }
            suffix.push('_');
        }
    }

    /// One minor premise of `R.sound`: the head of every instance of the
    /// clause lands in its member's extension.
    #[allow(clippy::too_many_arguments)]
    fn closure_minor(
        &mut self,
        pv: &Prover,
        cc: &CloseCx,
        members: &[RelId],
        minor_ty: ExprId,
        ys: &[ExprId],
        fins: &[Arc<FinList>],
        k: usize,
    ) -> FR<ExprId> {
        let program = pv.data.checked.program();
        let clause = cc.clause;
        let n_idx = cc.arity - k;
        let n_exi = clause.vars.len() - cc.arity;
        let n_lit = clause.body.len();
        let rec_lits: Vec<usize> = clause
            .body
            .iter()
            .enumerate()
            .filter_map(|(j, l)| match l {
                Literal::Goal(g) if members.contains(&g.relation) => Some(j),
                _ => None,
            })
            .collect();
        let nf = n_idx + n_exi + n_lit;
        let (locals, _) = self.open_pis(minor_ty, nf + rec_lits.len(), &[])?;
        let mut vars = Vec::new();
        for v in 0..clause.vars.len() {
            vars.push(if v < k { ys[v] } else { locals[v - k] });
        }
        let mut pend = Vec::new();
        for (j, lit) in clause.body.iter().enumerate() {
            let h = locals[n_idx + n_exi + j];
            let (proof, fin) = match lit {
                Literal::Goal(g) => {
                    if let Some(r) = rec_lits.iter().position(|x| *x == j) {
                        let m = members
                            .iter()
                            .position(|x| *x == g.relation)
                            .ok_or_else(|| Fail::msg("a recursive goal outside the block"))?;
                        (locals[nf + r], Some(fins[m].clone()))
                    } else {
                        let target = goal_target(program, cc.rules, cc.targets, g);
                        let cx = self.cw_ctx(pv, cc);
                        let kp = self.goal_rel_args(&cx, g)?;
                        let (fin, sound) = self.fin_of(pv, &target, &kp)?;
                        let proof = match sound {
                            Some(s) => {
                                let mut args = Vec::new();
                                for a in &g.args {
                                    args.push(self.rel_term(&vars, a)?);
                                }
                                args.push(h);
                                self.app(s, &args)
                            }
                            None => h,
                        };
                        (proof, Some(fin))
                    }
                }
                _ => (h, None),
            };
            pend.push(Pend { lit: j, proof, fin });
        }
        let known = vec![None; clause.vars.len()];
        let body = self.cw_case(pv, cc, vars, known, pend)?;
        Ok(self.k.store.mk_lambda_fvars(&locals, body))
    }

    fn cw_goal(&mut self, cc: &CloseCx, exprs: &[ExprId]) -> ExprId {
        let t = self.tuple_value(&cc.goal.cols, &exprs[..cc.arity]);
        self.mem_prop(&cc.goal, t)
    }

    fn cw_pend(&mut self, pv: &Prover, cc: &CloseCx, p: &Pend, exprs: &[ExprId]) -> FR<ExprId> {
        let lit = &cc.clause.body[p.lit];
        match (&p.fin, lit) {
            (Some(fin), Literal::Goal(g)) => {
                let mut args = Vec::new();
                for a in &g.args {
                    args.push(self.rel_term(exprs, a)?);
                }
                let t = self.tuple_value(&fin.cols, &args);
                Ok(self.mem_prop(fin, t))
            }
            _ => {
                let cx = self.cw_ctx(pv, cc);
                self.literal_prop(&cx, exprs, lit)
            }
        }
    }

    /// Fresh hypotheses for `pend` at `exprs`.
    fn cw_reintro(
        &mut self,
        pv: &Prover,
        cc: &CloseCx,
        pend: &[Pend],
        exprs: &[ExprId],
    ) -> FR<(Vec<ExprId>, Vec<Pend>)> {
        let mut locals = Vec::new();
        let mut out = Vec::new();
        for p in pend {
            let ty = self.cw_pend(pv, cc, p, exprs)?;
            let h = self.mk_local("h", ty, BinderInfo::Default);
            locals.push(h);
            out.push(Pend {
                lit: p.lit,
                proof: h,
                fin: p.fin.clone(),
            });
        }
        Ok((locals, out))
    }

    fn cw_false(&mut self, cc: &CloseCx, exprs: &[ExprId], f: ExprId) -> FR<ExprId> {
        let g = self.cw_goal(cc, exprs);
        self.mk_false_elim(g, f)
    }

    /// `False` from a proof `h` of a closed proposition that evaluates false.
    fn refute_closed(&mut self, prop: ExprId, h: ExprId) -> FR<ExprId> {
        let np = self.mk_not(prop);
        let proof = self
            .evl_proof(np)?
            .ok_or_else(|| Fail::msg("a comparison is not decidable"))?;
        Ok(self.app(proof, &[h]))
    }

    fn compare_holds(&self, pv: &Prover, c: &Compare, known: &[Option<Value>]) -> FR<bool> {
        let l = eval_expr(&pv.data.checked, pv.functions, &c.lhs, known).map_err(engine_fail)?;
        let r = eval_expr(&pv.data.checked, pv.functions, &c.rhs, known).map_err(engine_fail)?;
        Ok(match (l, r) {
            (Some(l), Some(r)) => c.op.holds(l.cmp(&r)),
            _ => false,
        })
    }

    /// The closed-world case split of one clause from the current bindings.
    fn cw_case(
        &mut self,
        pv: &Prover,
        cc: &CloseCx,
        exprs: Vec<ExprId>,
        known: Vec<Option<Value>>,
        mut pend: Vec<Pend>,
    ) -> FR<ExprId> {
        self.tick()?;
        let program = pv.data.checked.program();
        let mut i = 0;
        while i < pend.len() {
            if pend[i].fin.is_some() {
                i += 1;
                continue;
            }
            match &cc.clause.body[pend[i].lit] {
                Literal::Compare(c) => {
                    let mask: Vec<bool> = known.iter().map(Option::is_some).collect();
                    if let Some((v, side)) = assignable(c, &mask) {
                        let p = pend.remove(i);
                        return self.cw_assign(pv, cc, exprs, known, pend, (p, c, v.index(), side));
                    }
                    let mut vs = c.lhs.vars();
                    vs.extend(c.rhs.vars());
                    if vs.iter().all(|v| known[v.index()].is_some()) {
                        if self.compare_holds(pv, c, &known)? {
                            pend.remove(i);
                            continue;
                        }
                        let cx = self.cw_ctx(pv, cc);
                        let prop = self.compare_prop(&cx, &exprs, c)?;
                        let f = self.refute_closed(prop, pend[i].proof)?;
                        return self.cw_false(cc, &exprs, f);
                    }
                }
                Literal::Not(goal) => {
                    let ready = goal.args.iter().all(|a| match a {
                        Term::Var(v) => known[v.index()].is_some(),
                        _ => true,
                    });
                    if ready {
                        let target = goal_target(program, cc.rules, cc.targets, goal);
                        let pattern: Vec<Option<Value>> = goal
                            .args
                            .iter()
                            .map(|a| match a {
                                Term::Var(v) => known[v.index()].clone(),
                                Term::Const(c) => Some(c.clone()),
                                Term::Wildcard => None,
                            })
                            .collect();
                        let found = self
                            .extension_of(pv, &target)?
                            .into_iter()
                            .find(|t| matches(t, &pattern))
                            .cloned();
                        match found {
                            None => {
                                pend.remove(i);
                                continue;
                            }
                            Some(tuple) => {
                                let cx = self.cw_ctx(pv, cc);
                                let kp = self.goal_rel_args(&cx, goal)?;
                                let w = self.positive_proof(pv, &target, &kp, &tuple)?;
                                let w =
                                    self.rel_exists_intro(pv, &target, &kp, &pattern, &tuple, w)?;
                                let f = self.app(pend[i].proof, &[w]);
                                return self.cw_false(cc, &exprs, f);
                            }
                        }
                    }
                }
                Literal::Goal(_) => {}
            }
            i += 1;
        }
        let pick = pend
            .iter()
            .enumerate()
            .filter(|(_, p)| p.fin.is_some())
            .map(|(n, p)| {
                let bound = match &cc.clause.body[p.lit] {
                    Literal::Goal(g) => g
                        .args
                        .iter()
                        .filter(|a| match a {
                            Term::Var(v) => known[v.index()].is_some(),
                            _ => true,
                        })
                        .count(),
                    _ => 0,
                };
                (bound, std::cmp::Reverse(n))
            })
            .max()
            .map(|(_, n)| n.0);
        match pick {
            Some(n) => self.cw_enum(pv, cc, exprs, known, pend, n),
            None => {
                if !pend.is_empty() {
                    return Err(Fail::msg("a literal never became decidable"));
                }
                let head: Option<Tuple> = known[..cc.arity].iter().cloned().collect();
                let head = head.ok_or_else(|| Fail::msg("a head variable is never bound"))?;
                let pos = cc
                    .goal
                    .tuples
                    .iter()
                    .position(|t| *t == head)
                    .ok_or_else(|| {
                        Fail::msg(format!(
                            "the closed world is not closed: {head:?} escapes it"
                        ))
                    })?;
                Ok(self.mem_at(&cc.goal, pos))
            }
        }
    }

    /// Substitutes the value an equality assigns to variable `v`.
    fn cw_assign(
        &mut self,
        pv: &Prover,
        cc: &CloseCx,
        exprs: Vec<ExprId>,
        known: Vec<Option<Value>>,
        pend: Vec<Pend>,
        (p, c, v, side): (Pend, &Compare, usize, Side),
    ) -> FR<ExprId> {
        let src = side.source(c);
        let value = eval_expr(&pv.data.checked, pv.functions, src, &known).map_err(engine_fail)?;
        let cx = self.cw_ctx(pv, cc);
        let (defs, rel) = self.compare_parts(&cx, &exprs, c)?;
        let d = self.rel_conj(&defs);
        let Some(value) = value else {
            let d =
                d.ok_or_else(|| Fail::msg("the engine and the model disagree on definedness"))?;
            let left = self.rconst("And.left");
            let dp = self.app(left, &[d, rel, p.proof]);
            let f = self.refute_closed(d, dp)?;
            return self.cw_false(cc, &exprs, f);
        };
        let rel_proof = match d {
            Some(d) => {
                let right = self.rconst("And.right");
                self.app(right, &[d, rel, p.proof])
            }
            None => p.proof,
        };
        let ty = self.col_model(cc.clause.var(fol_logic::VarId(v as u32)).ty);
        let mut scratch = Vec::new();
        let model = self.expr_model(&cx, &exprs, src, &mut scratch)?;
        let e = match side {
            Side::Lhs => rel_proof,
            Side::Rhs => {
                let symm = self.rconst1("Eq.symm");
                self.app(symm, &[ty, model, exprs[v], rel_proof])
            }
        };
        let z = self.mk_local("z", ty, BinderInfo::Default);
        let mut exprs_z = exprs.clone();
        exprs_z[v] = z;
        let (zl, _) = self.cw_reintro(pv, cc, &pend, &exprs_z)?;
        let g = self.cw_goal(cc, &exprs_z);
        let body = self.k.store.mk_pi_fvars(&zl, g);
        let motive = self.k.store.mk_lambda_fvars(&[z], body);
        let lit = self.value_model(&value);
        let mut exprs_c = exprs.clone();
        exprs_c[v] = lit;
        let mut known_c = known.clone();
        known_c[v] = Some(value);
        let (cl, pend_c) = self.cw_reintro(pv, cc, &pend, &exprs_c)?;
        let inner = self.cw_case(pv, cc, exprs_c, known_c, pend_c)?;
        let pc = self.k.store.mk_lambda_fvars(&cl, inner);
        let subst = self.rconst1("rel.subst");
        let mut proof = self.app(subst, &[ty, motive, exprs[v], lit, e, pc]);
        let rest: Vec<ExprId> = pend.iter().map(|q| q.proof).collect();
        proof = self.app(proof, &rest);
        Ok(proof)
    }

    /// Eliminates the membership `pend[n]` element by element.
    fn cw_enum(
        &mut self,
        pv: &Prover,
        cc: &CloseCx,
        exprs: Vec<ExprId>,
        known: Vec<Option<Value>>,
        mut pend: Vec<Pend>,
        n: usize,
    ) -> FR<ExprId> {
        let p = pend.remove(n);
        let fin = p.fin.clone().ok_or_else(|| Fail::msg("not a membership"))?;
        let Literal::Goal(goal) = &cc.clause.body[p.lit] else {
            return Err(Fail::msg("a membership of a non-goal"));
        };
        let arity = fin.cols.len();
        let t = self.mk_local("t", fin.ty, BinderInfo::Default);
        let mut exprs_t = exprs.clone();
        let mut checks = Vec::new();
        let mut binds: Vec<(usize, usize)> = Vec::new();
        let mut actual = Vec::new();
        for (j, a) in goal.args.iter().enumerate() {
            actual.push(self.rel_term(&exprs, a)?);
            match a {
                Term::Const(v) => checks.push(Check::Value(j, v.clone())),
                Term::Var(x) => match &known[x.index()] {
                    Some(v) => checks.push(Check::Value(j, v.clone())),
                    None => match binds.iter().find(|(y, _)| *y == x.index()) {
                        Some((_, first)) => checks.push(Check::Same(j, *first)),
                        None => {
                            binds.push((x.index(), j));
                            exprs_t[x.index()] = self.tuple_proj(arity, t, j);
                        }
                    },
                },
                Term::Wildcard => return Err(Fail::msg("`_` in a positive goal")),
            }
        }
        let tys = self.rel_checks(&fin, &checks, |me, j| me.tuple_proj(arity, t, j))?;
        let mut qlocals: Vec<ExprId> = tys
            .iter()
            .map(|ty| self.mk_local("e", *ty, BinderInfo::Default))
            .collect();
        let (ol, _) = self.cw_reintro(pv, cc, &pend, &exprs_t)?;
        qlocals.extend(ol);
        let g = self.cw_goal(cc, &exprs_t);
        let qbody = self.k.store.mk_pi_fvars(&qlocals, g);
        let q = self.k.store.mk_lambda_fvars(&[t], qbody);
        let mut branches = Vec::new();
        for (i, s) in fin.tuples.iter().enumerate() {
            self.tick()?;
            let elem = fin.elems[i];
            let etys = self.rel_checks(&fin, &checks, |me, j| me.tuple_proj(arity, elem, j))?;
            let el: Vec<ExprId> = etys
                .iter()
                .map(|ty| self.mk_local("e", *ty, BinderInfo::Default))
                .collect();
            let mut exprs_s = exprs.clone();
            let mut known_s = known.clone();
            for (x, j) in &binds {
                exprs_s[*x] = self.value_model(&s[*j]);
                known_s[*x] = Some(s[*j].clone());
            }
            let body = match Self::violated(&checks, s) {
                Some((q_idx, j, x, y)) => {
                    let f = self.neq_false(fin.cols[j], &x, &y, el[q_idx]);
                    let (rl, _) = self.cw_reintro(pv, cc, &pend, &exprs_s)?;
                    let g = self.cw_goal(cc, &exprs_s);
                    let rest = self.k.store.mk_pi_fvars(&rl, g);
                    self.mk_false_elim(rest, f)?
                }
                None => {
                    let (ol, pend_s) = self.cw_reintro(pv, cc, &pend, &exprs_s)?;
                    let inner = self.cw_case(pv, cc, exprs_s, known_s, pend_s)?;
                    self.k.store.mk_lambda_fvars(&ol, inner)
                }
            };
            branches.push(self.k.store.mk_lambda_fvars(&el, body));
        }
        let forall = self.forall_proof(&fin, q, &branches);
        let tuple = self.tuple_value(&fin.cols, &actual);
        let fm = self.rconst0("rel.Forall.mem");
        let mut proof = self.app(fm, &[fin.ty, q, fin.list, forall, tuple, p.proof]);
        let refls = self.rel_refls(&fin, &checks, &actual);
        proof = self.app(proof, &refls);
        let rest: Vec<ExprId> = pend.iter().map(|q| q.proof).collect();
        Ok(self.app(proof, &rest))
    }
}
