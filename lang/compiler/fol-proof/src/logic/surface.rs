//! Elaboration of the surface the bridge adds: `rel[C1, .., Cn]`, string
//! literals, and relation literals passed where a relation is expected.

use std::sync::Arc;

use fol_kernel::{ExprId, ExprKind, NameId};
use fol_logic::{ColumnType, Tuple};

use super::Table;
use crate::engine::{Engine, Fail, FR};
use crate::pre::{Span, Term, TermKind};
use crate::scope::{fail_at, At, Scope, ER};

impl Engine {
    /// `"..."` as a kernel string literal; one character where `chr` is expected.
    pub(crate) fn elab_str_lit(
        &mut self,
        s: &str,
        span: Span,
        expected: Option<ExprId>,
    ) -> ER<(ExprId, ExprId)> {
        let string = self.k.store.name("String");
        if self.find(string).is_none() {
            return fail_at(span, "string literals need the prelude's `str`");
        }
        let mut chars = s.chars();
        if let (Some(c), None, Some(want)) = (chars.next(), chars.next(), expected) {
            let char_ty = self.k.store.name("Char");
            let w = self.whnf(want).at(span)?;
            if self.k.store.is_const_named(w, char_ty) {
                let lit = self.nat_lit(c as u64);
                let of_nat = self.rconst("Char.ofNat");
                return Ok((self.app(of_nat, &[lit]), w));
            }
        }
        let lit = self.k.store.mk_str_lit(s);
        Ok((lit, self.cnst(string, &[])))
    }

    /// `rel[C1, .., Cn]` (or `rel(C1, .., Cn)`) as the predicate type
    /// `C1 -> .. -> Cn -> prp` over the column models, where `int` is `big`.
    /// `None` when `rel` names something else in scope.
    pub(crate) fn try_rel_type(
        &mut self,
        sc: &mut Scope,
        func: &Term,
        args: &[Term],
    ) -> ER<Option<(ExprId, ExprId)>> {
        let TermKind::Name(path) = &func.kind else {
            return Ok(None);
        };
        if !path.is_single()
            || path.last() != "rel"
            || sc.lookup("rel").is_some()
            || self.resolve_global(sc, path).is_some()
        {
            return Ok(None);
        }
        let mut cols = Vec::new();
        for a in args {
            let t = self.elab_type(sc, a)?;
            let w = self.whnf(t).at(a.span)?;
            if self.k.store.is_const_named(w, self.n.int64) {
                cols.push(self.int_ty());
            } else {
                cols.push(t);
            }
        }
        let mut ty = self.prop();
        for c in cols.into_iter().rev() {
            ty = self.k.store.mk_arrow(c, ty);
        }
        let sort = self.infer(ty).at(func.span)?;
        Ok(Some((ty, sort)))
    }

    /// The columns of a predicate type `C1 -> .. -> Cn -> prp` over column
    /// models; `None` for any other type.
    fn pred_columns(&mut self, ty: ExprId) -> FR<Option<Vec<ColumnType>>> {
        let char_ty = self.k.store.name("Char");
        let string = self.k.store.name("String");
        let mut t = self.instantiate(ty);
        let mut cols = Vec::new();
        while let ExprKind::Pi(_, _, d, b) = self.k.store.kind(t) {
            if self.k.store.has_loose_bvars(b) {
                return Ok(None);
            }
            let w = self.whnf(d)?;
            let s = &self.k.store;
            let col = if s.is_const_named(w, self.n.int) {
                ColumnType::INT
            } else if s.is_const_named(w, self.n.bool_) {
                ColumnType::Bol
            } else if s.is_const_named(w, char_ty) {
                ColumnType::Chr
            } else if s.is_const_named(w, string) {
                ColumnType::Str
            } else {
                return Ok(None);
            };
            cols.push(col);
            t = b;
        }
        Ok((!cols.is_empty() && t == self.prop()).then_some(cols))
    }

    /// A relation literal `{ {a, b}, .. }` where a predicate over column
    /// models is expected, as an anonymous fact table; `None` when `expected`
    /// is not such a predicate.
    pub(crate) fn try_fact_table(
        &mut self,
        sc: &mut Scope,
        items: &[Term],
        expected: Option<ExprId>,
        span: Span,
    ) -> ER<Option<(ExprId, ExprId)>> {
        let Some(exp) = expected else {
            return Ok(None);
        };
        let Some(cols) = self.pred_columns(exp).at(span)? else {
            return Ok(None);
        };
        let mut tuples: Vec<Tuple> = Vec::new();
        for it in items {
            let parts: Vec<&Term> = match &it.kind {
                TermKind::Seq(xs) if xs.len() == cols.len() => xs.iter().collect(),
                _ if cols.len() == 1 && !matches!(it.kind, TermKind::Seq(_)) => vec![it],
                _ => {
                    return fail_at(
                        it.span,
                        format!(
                            "a tuple of this relation is `{{..}}` with {} columns",
                            cols.len()
                        ),
                    )
                }
            };
            let mut tuple = Vec::new();
            for (p, c) in parts.into_iter().zip(&cols) {
                let ty = self.col_model(*c);
                let e = self.elab_against(sc, p, ty)?;
                match self.value_of_model(e, *c).at(p.span)? {
                    Some(v) => tuple.push(v),
                    None => return fail_at(p.span, "a relation literal holds constants only"),
                }
            }
            if !tuples.contains(&tuple) {
                tuples.push(tuple);
            }
        }
        tuples.sort();
        let pred = self.fact_table(&cols, tuples).at(span)?;
        let c = self.cnst(pred, &[]);
        Ok(Some((c, self.pred_model(&cols))))
    }

    /// The anonymous fact table holding `tuples`, declared once per content.
    fn fact_table(&mut self, cols: &[ColumnType], tuples: Vec<Tuple>) -> FR<NameId> {
        let key = crate::cache::fnv(format!("{cols:?}{tuples:?}").as_bytes());
        let pred = self.k.store.name(&format!("rel.lit_{key:016x}"));
        if self.logic.table_by_const.contains_key(&pred) {
            return Ok(pred);
        }
        let facts = self.k.store.name_append(pred, "facts");
        let dec = self.k.store.name_append(pred, "dec");
        let list = self.cnst(facts, &[]);
        let fin = self.fin_list(cols, tuples, list);
        if self.k.env.contains(pred) {
            self.globals.decidable.push((pred, dec));
        } else {
            self.declare_facts("a relation literal", pred, dec, &fin)
                .map_err(|e| Fail::msg(e.to_string()))?;
        }
        self.logic
            .table_by_const
            .insert(pred, self.logic.tables.len());
        self.logic.tables.push(Table {
            pred,
            fin: Arc::new(fin),
        });
        Ok(pred)
    }
}
