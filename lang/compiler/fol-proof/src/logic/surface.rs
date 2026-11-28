//! Elaboration of the surface the bridge adds: `rel[C1, .., Cn]` and string
//! literals.

use fol_kernel::ExprId;

use crate::engine::Engine;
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
}
