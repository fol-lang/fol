//! `when` with constructor patterns, compiled column by column to recursors.

use fol_kernel::{BinderInfo, ExprId, ExprKind, NameId, Nat};

use crate::engine::Engine;
use crate::meta::MVarKind;
use crate::pre::*;
use crate::scope::{fail_at, At, LocalKind, Located, Scope, ER};

#[derive(Clone)]
pub struct Clause<'t> {
    pub pats: Vec<Pattern>,
    pub body: &'t Term,
    /// Pattern variables bound so far: name to value.
    pub binds: Vec<(String, ExprId)>,
}

fn is_catch_all(p: &Pattern) -> bool {
    matches!(
        p.kind,
        PatternKind::Wild | PatternKind::Default | PatternKind::Name(_)
    )
}

fn wild(span: Span) -> Pattern {
    Pattern {
        kind: PatternKind::Wild,
        span,
    }
}

impl Engine {
    pub fn elab_when(
        &mut self,
        sc: &mut Scope,
        scrutinee: &Term,
        arms: &[WhenArm],
        expected: Option<ExprId>,
        span: Span,
    ) -> ER<(ExprId, ExprId)> {
        let (s, sty) = self.elab(sc, scrutinee, None)?;
        let s = self.instantiate(s);
        let result_ty = match expected {
            Some(x) => x,
            None => {
                let l = self.fresh_level();
                let srt = self.k.store.mk_sort(l);
                let ctx = sc.fvars();
                self.fresh_mvar(&ctx, srt, MVarKind::Natural).0
            }
        };
        let is_local = matches!(self.k.store.kind(s), ExprKind::FVar(_))
            && self.meta.head_mvar(&self.k.store, s).is_none();
        let marks = sc.marks();
        let x = if is_local {
            s
        } else {
            let x = self.mk_local("_s", sty, BinderInfo::Default);
            sc.push(x, "", sty, LocalKind::Hidden);
            x
        };
        let clauses: Vec<Clause> = arms
            .iter()
            .map(|a| Clause {
                pats: vec![a.pat.clone()],
                body: &a.body,
                binds: Vec::new(),
            })
            .collect();
        let r = self.compile_match(sc, &[x], clauses, result_ty, span);
        sc.truncate(marks.0, marks.1);
        let body = r?;
        let term = if is_local {
            body
        } else {
            let lam = self.k.store.mk_lambda_fvars(&[x], body);
            self.app(lam, &[s])
        };
        let ty = self.instantiate(result_ty);
        Ok((term, ty))
    }

    /// Turns literal and bare-constructor-name patterns into constructor patterns.
    fn normalize_pattern(&mut self, p: &Pattern, induct: NameId) -> Pattern {
        match &p.kind {
            PatternKind::Num(s) if induct == self.n.nat => {
                let v = Nat::parse_decimal(s).unwrap_or_else(Nat::zero);
                if v.is_zero() {
                    Pattern {
                        kind: PatternKind::Ctor {
                            path: Path::single("zero", p.span),
                            args: Vec::new(),
                        },
                        span: p.span,
                    }
                } else {
                    let pred = Pattern {
                        kind: PatternKind::Num(v.pred().to_string()),
                        span: p.span,
                    };
                    Pattern {
                        kind: PatternKind::Ctor {
                            path: Path::single("succ", p.span),
                            args: vec![pred],
                        },
                        span: p.span,
                    }
                }
            }
            PatternKind::Name(id) => {
                let c = self.k.store.name_append(induct, &id.text);
                if self
                    .k
                    .env
                    .find(c)
                    .and_then(|i| i.as_constructor())
                    .is_some()
                {
                    Pattern {
                        kind: PatternKind::Ctor {
                            path: Path::single(&id.text, id.span),
                            args: Vec::new(),
                        },
                        span: p.span,
                    }
                } else {
                    p.clone()
                }
            }
            _ => p.clone(),
        }
    }

    /// True for constructor and literal patterns, and for bare names of a
    /// constructor of `col`'s type.
    fn is_ctor_pattern(&mut self, p: &Pattern, col: ExprId) -> bool {
        if !is_catch_all(p) {
            return true;
        }
        let id = match &p.kind {
            PatternKind::Name(id) => id,
            _ => return false,
        };
        let ty = match self.infer(col) {
            Ok(t) => t,
            Err(_) => return false,
        };
        match self.inductive_head(ty) {
            Ok(Some((ind, _, _))) => {
                let c = self.k.store.name_append(ind, &id.text);
                self.k
                    .env
                    .find(c)
                    .and_then(|i| i.as_constructor())
                    .is_some()
            }
            _ => false,
        }
    }

    /// The constructor a pattern path names, relative to `induct`.
    pub fn pattern_ctor(&mut self, path: &Path, induct: NameId) -> Option<NameId> {
        let c = self.k.store.name_append(induct, path.last());
        self.k.env.find(c).and_then(|i| i.as_constructor())?;
        Some(c)
    }

    pub fn compile_match(
        &mut self,
        sc: &mut Scope,
        cols: &[ExprId],
        clauses: Vec<Clause>,
        result_ty: ExprId,
        span: Span,
    ) -> ER<ExprId> {
        self.tick().at(span)?;
        if clauses.is_empty() {
            return fail_at(span, "`when` does not cover every constructor");
        }
        let mut first_ctor_col = None;
        for (j, p) in clauses[0].pats.iter().enumerate() {
            if self.is_ctor_pattern(p, cols[j]) {
                first_ctor_col = Some(j);
                break;
            }
        }
        let j = match first_ctor_col {
            None => {
                let c = &clauses[0];
                let marks = sc.marks();
                for (p, &col) in c.pats.iter().zip(cols.iter()) {
                    if let PatternKind::Name(id) = &p.kind {
                        sc.aliases.push(crate::scope::Alias {
                            name: id.text.clone(),
                            value: col,
                        });
                    }
                }
                for (n, v) in &c.binds {
                    sc.aliases.push(crate::scope::Alias {
                        name: n.clone(),
                        value: *v,
                    });
                }
                let r = self.elab_against(sc, c.body, result_ty);
                sc.truncate(marks.0, marks.1);
                return r;
            }
            Some(j) => j,
        };
        let x = cols[j];
        let xty = self.infer(x).at(span)?;
        let (induct, ilevels, iargs) = match self.inductive_head(xty).at(span)? {
            Some(h) => h,
            None => {
                let shown = self.show(xty);
                return fail_at(span, format!("cannot match on a value of type `{shown}`"));
            }
        };
        let ind_info = match self.find(induct).and_then(|c| c.as_inductive()) {
            Some(i) => i.clone(),
            None => return fail_at(span, "not an inductive type"),
        };
        if ind_info.num_indices != 0 {
            return fail_at(
                span,
                "`when` on an indexed family is not supported; use `cas`",
            );
        }
        let np = ind_info.num_params as usize;
        let params = iargs[..np].to_vec();
        self.prune_local(result_ty, x).at(span)?;
        let result_ty = self.instantiate(result_ty);
        let motive = self.k.store.mk_lambda_fvars(&[x], result_ty);
        let level = self.sort_level(result_ty).at(span)?;
        let shape = self
            .rec_shape(induct, &ilevels, &params, motive, level)
            .at(span)?;
        let mut minors = Vec::new();
        for (ctor, nfields, minor_ty) in shape.minors.clone() {
            let field_names = self.field_names_for(&clauses, j, ctor, induct, nfields);
            let nrec = self.ctor_rec_fields(ctor).iter().filter(|r| **r).count();
            let total = nfields + nrec;
            let (locals, branch_ty) = self.open_pis(minor_ty, total, &field_names).at(span)?;
            let fields = locals[..nfields].to_vec();
            let marks = sc.marks();
            for &f in &locals {
                let ty = self.local_type(f).unwrap_or(f);
                sc.push(f, "", ty, LocalKind::Hidden);
            }
            let ctor_c = self.cnst(ctor, &ilevels);
            let ctor_app = {
                let a = self.app(ctor_c, &params);
                self.app(a, &fields)
            };
            let mut sub = Vec::new();
            for c in &clauses {
                let p = self.normalize_pattern(&c.pats[j], induct);
                let mut binds = c.binds.clone();
                let new_pats: Option<Vec<Pattern>> = match &p.kind {
                    PatternKind::Ctor { path, args } => match self.pattern_ctor(path, induct) {
                        Some(c2) if c2 == ctor => {
                            if args.len() != nfields {
                                sc.truncate(marks.0, marks.1);
                                return fail_at(
                                    p.span,
                                    format!(
                                        "constructor `{}` has {} field(s), the pattern gives {}",
                                        path.last(),
                                        nfields,
                                        args.len()
                                    ),
                                );
                            }
                            Some(args.clone())
                        }
                        Some(_) => None,
                        None => {
                            sc.truncate(marks.0, marks.1);
                            let tn = self.render_name(induct);
                            return fail_at(
                                p.span,
                                format!("`{}` is not a constructor of `{tn}`", path.joined()),
                            );
                        }
                    },
                    PatternKind::Name(id) => {
                        binds.push((id.text.clone(), ctor_app));
                        Some((0..nfields).map(|_| wild(p.span)).collect())
                    }
                    _ => Some((0..nfields).map(|_| wild(p.span)).collect()),
                };
                if let Some(np) = new_pats {
                    let mut pats = c.pats[..j].to_vec();
                    pats.extend(np);
                    pats.extend(c.pats[j + 1..].iter().cloned());
                    sub.push(Clause {
                        pats,
                        body: c.body,
                        binds,
                    });
                }
            }
            let mut new_cols = cols[..j].to_vec();
            new_cols.extend(fields.iter().copied());
            new_cols.extend(cols[j + 1..].iter().copied());
            let r = self.compile_match(sc, &new_cols, sub, branch_ty, span);
            sc.truncate(marks.0, marks.1);
            let body = r.map_err(|e| missing_case(e, &self.render_name(ctor)))?;
            minors.push(self.k.store.mk_lambda_fvars(&locals, body));
        }
        let head = self.app(shape.head, &minors);
        Ok(self.app(head, &[x]))
    }

    fn field_names_for(
        &mut self,
        clauses: &[Clause],
        j: usize,
        ctor: NameId,
        induct: NameId,
        nfields: usize,
    ) -> Vec<String> {
        for c in clauses {
            let p = self.normalize_pattern(&c.pats[j], induct);
            if let PatternKind::Ctor { path, args } = &p.kind {
                if self.pattern_ctor(path, induct) == Some(ctor) {
                    return args
                        .iter()
                        .map(|a| match &a.kind {
                            PatternKind::Name(id) => id.text.clone(),
                            _ => "_".to_string(),
                        })
                        .collect();
                }
            }
        }
        vec!["_".to_string(); nfields]
    }
}

fn missing_case(e: Located, ctor: &str) -> Located {
    match &e.fail {
        crate::engine::Fail::Msg(m) if m.contains("does not cover") => Located {
            span: e.span,
            fail: crate::engine::Fail::Msg(format!(
                "`when` does not cover every constructor: missing `{ctor}`"
            )),
        },
        _ => e,
    }
}

pub fn count_pis(store: &fol_kernel::Store, ty: ExprId) -> usize {
    let mut n = 0;
    let mut t = ty;
    while let ExprKind::Pi(_, _, _, b) = store.kind(t) {
        n += 1;
        t = b;
    }
    n
}
