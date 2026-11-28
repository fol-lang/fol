//! Lawful user standards as kernel structures, so a standard can bound a
//! theorem's generic parameter: `thm t(T: S)(x: T): ...` takes an instance
//! of `S` at `T`, whose fields are `S`'s required routines and its laws, so
//! the laws are hypotheses about `T` and `x.m(..)` is `S::m` of the instance.
//!
//! A standard `S` with generics `G..` becomes `S : Type -> G.. -> Type` with
//! the one constructor `S.mk`, each required routine `m` a field
//! `Self -> P.. -> out R E` and each law a field over the routines before it.
//! Every field has its projection `S.m`, a definition for a routine and a
//! theorem for a law. A conforming type whose laws are all certified gets the
//! instance `T.S.inst`, built from its routines and the certificates.

use fol_kernel::{BinderInfo, Declaration, ExprId, Hints, InductiveDecl, InductiveType, NameId};

use super::laws::{Conformance, LawfulStandard};
use crate::engine::{kernel_limits, ClassInfo, Engine, GlobalKind, DEFAULT_FUEL};
use crate::pre::*;
use crate::scope::{LocalKind, Method, Scope};
use crate::session::Session;

/// The kernel name of `path`.
fn kernel_name(e: &mut Engine, path: &str) -> NameId {
    let segs: Vec<String> = path.split("::").map(str::to_string).collect();
    e.k.store.name(&crate::names::kernel_path(&segs))
}

fn type0(e: &mut Engine) -> ExprId {
    let one = e.k.store.wk.one;
    e.k.store.mk_sort(one)
}

fn const_of(e: &mut Engine, n: NameId) -> ExprId {
    e.k.store.mk_const(n, &[])
}

/// Declares the structure of `std` and its projections, over the conforming
/// type and the standard's generics, or, when the laws only state something
/// with the generics at the conforming type (`self.le(self)` with
/// `le(other: T)`), over the conforming type alone. A standard whose
/// routines or laws have no model at an abstract type gets none, and then
/// cannot bound a theorem.
pub fn declare(s: &mut Session, std: &LawfulStandard) -> Result<(), String> {
    let class = kernel_name(&mut s.engine, &std.path);
    if s.engine.k.env.contains(class) {
        return Ok(());
    }
    match build(s, std, false) {
        Ok(()) => Ok(()),
        Err(first) if !std.generics.is_empty() => build(s, std, true).map_err(|_| first),
        Err(first) => Err(first),
    }
}

fn build(s: &mut Session, std: &LawfulStandard, self_typed: bool) -> Result<(), String> {
    let Some(routines) = &std.routines else {
        return Err("a required routine has no proof model".to_string());
    };
    let e = &mut s.engine;
    let class = kernel_name(e, &std.path);
    e.fuel = crate::engine::Fuel::new(DEFAULT_FUEL);
    let ty0 = type0(e);
    let self_ty = e.mk_local("Self", ty0, BinderInfo::Implicit);
    let mut sc = Scope::new(&[]);
    sc.push(self_ty, "Self", ty0, LocalKind::Hidden);
    let mut params = vec![self_ty];
    for g in &std.generics {
        if self_typed {
            sc.aliases.push(crate::scope::Alias {
                name: g.clone(),
                value: self_ty,
            });
            continue;
        }
        let x = e.mk_local(g, ty0, BinderInfo::Implicit);
        sc.push(x, g, ty0, LocalKind::Generic);
        params.push(x);
    }
    let mut fields: Vec<(String, ExprId, bool)> = Vec::new();
    for r in routines {
        let ty = routine_type(e, &mut sc, self_ty, r)?;
        let m = e.mk_local(&r.name, ty, BinderInfo::Default);
        sc.push(m, &r.name, ty, LocalKind::Hidden);
        sc.methods.push(Method {
            ty: self_ty,
            name: r.name.clone(),
            func: m,
        });
        fields.push((r.name.clone(), m, true));
    }
    for law in &std.laws {
        let ty = law_type(e, &mut sc, self_ty, &law.decl)?;
        let l = e.mk_local(&law.decl.name.text, ty, BinderInfo::Default);
        fields.push((law.decl.name.text.clone(), l, false));
    }
    let head = {
        let c = const_of(e, class);
        e.app(c, &params)
    };
    let locals: Vec<ExprId> = fields.iter().map(|f| f.1).collect();
    let mut ctor_binders = params.clone();
    ctor_binders.extend(locals.iter().copied());
    let ctor_ty = e.k.store.mk_pi_fvars(&ctor_binders, head);
    let ind_ty = e.k.store.mk_pi_fvars(&params, ty0);
    let ctor = e.k.store.name_append(class, "mk");
    let decl = Declaration::Inductive(InductiveDecl {
        level_params: Vec::new(),
        num_params: params.len() as u32,
        types: vec![InductiveType {
            name: class,
            ty: ind_ty,
            ctors: vec![(ctor, ctor_ty)],
        }],
    });
    e.add_decl(decl, kernel_limits(DEFAULT_FUEL))
        .map_err(|k| format!("the kernel rejected the structure: {k}"))?;
    e.globals.info.insert(
        class,
        GlobalKind::Type {
            ctors: vec![ctor],
            fields: vec![fields.iter().map(|f| f.0.clone()).collect()],
            structure: true,
        },
    );
    let inst_ty = head;
    let inst = e.mk_local("inst", inst_ty, BinderInfo::InstImplicit);
    let mut binders = params.clone();
    binders.push(inst);
    let mut done: Vec<(ExprId, ExprId)> = Vec::new();
    for (i, (name, local, routine)) in fields.iter().enumerate() {
        let mut fty = e
            .local_type(*local)
            .ok_or_else(|| format!("the field `{name}` has no type"))?;
        for &(prev, proj) in &done {
            fty = e.replace_local_with(fty, prev, proj);
        }
        let n = e.k.store.name_append(class, name);
        let value = {
            let p = e.k.store.mk_proj(class, i as u32, inst);
            e.k.store.mk_lambda_fvars(&binders, p)
        };
        let ty = e.k.store.mk_pi_fvars(&binders, fty);
        let decl = if *routine {
            let h = e.height_of(value);
            Declaration::Definition {
                name: n,
                level_params: Vec::new(),
                ty,
                value,
                hints: Hints::Regular(h),
            }
        } else {
            Declaration::Theorem {
                name: n,
                level_params: Vec::new(),
                ty,
                value,
            }
        };
        e.add_decl(decl, kernel_limits(DEFAULT_FUEL))
            .map_err(|k| format!("the kernel rejected the projection `{name}`: {k}"))?;
        if !*routine {
            e.globals.info.insert(n, GlobalKind::Thm { axm: false });
        }
        let proj = {
            let c = const_of(e, n);
            e.app(c, &binders)
        };
        done.push((*local, proj));
    }
    let routines = fields.iter().filter(|f| f.2).map(|f| f.0.clone()).collect();
    e.globals.classes.insert(
        class,
        ClassInfo {
            routines,
            self_typed,
        },
    );
    Ok(())
}

/// `Self -> P.. -> out R E` of a required routine.
fn routine_type(
    e: &mut Engine,
    sc: &mut Scope,
    self_ty: ExprId,
    r: &super::laws::Required,
) -> Result<ExprId, String> {
    let fail = |l: crate::scope::Located| l.fail.text();
    let me = e.mk_local("self", self_ty, BinderInfo::Default);
    let mut xs = vec![me];
    for p in &r.params {
        let ty = e.elab_type(sc, &p.ty).map_err(fail)?;
        xs.push(e.mk_local(&p.name.text, ty, BinderInfo::Default));
    }
    let ret = match &r.ret {
        Some(t) => e.elab_type(sc, t).map_err(fail)?,
        None => {
            let n = e.k.store.name("unt");
            const_of(e, n)
        }
    };
    let err = match &r.err {
        Some(t) => e.elab_type(sc, t).map_err(fail)?,
        None => {
            let n = e.k.store.name("nvr");
            const_of(e, n)
        }
    };
    let out = {
        let n = e.k.store.name("out");
        let c = const_of(e, n);
        e.app(c, &[ret, err])
    };
    Ok(e.k.store.mk_pi_fvars(&xs, out))
}

/// `pi (generics..) (self : Self) params.., P` of a law, over the routine
/// fields bound in `sc`.
fn law_type(
    e: &mut Engine,
    sc: &mut Scope,
    self_ty: ExprId,
    law: &ThmDecl,
) -> Result<ExprId, String> {
    let fail = |l: crate::scope::Located| l.fail.text();
    let marks = sc.marks();
    let methods = sc.methods.len();
    let r = (|| {
        let ty0 = type0(e);
        let mut xs = Vec::new();
        for g in &law.generics {
            let x = e.mk_local(&g.name.text, ty0, BinderInfo::Implicit);
            sc.push(x, &g.name.text, ty0, LocalKind::Generic);
            xs.push(x);
            for b in &g.bounds {
                let TermKind::Name(p) = &b.kind else {
                    return Err("a law's bound names a standard".to_string());
                };
                let n = if p.is_single() && p.last() == "eq" {
                    Some(e.k.store.name("eqs"))
                } else {
                    e.resolve_global(sc, p)
                };
                let n = n.ok_or_else(|| format!("unknown standard `{}`", p.joined()))?;
                let levels = e.find(n).map(|c| c.level_params.len()).unwrap_or(0);
                let zero = e.k.store.level_zero();
                let c = e.k.store.mk_const(n, &vec![zero; levels]);
                let ity = e.app(c, &[x]);
                let ix = e.mk_local("inst", ity, BinderInfo::InstImplicit);
                sc.push(ix, "inst", ity, LocalKind::Inst);
                xs.push(ix);
            }
        }
        let me = e.mk_local("self", self_ty, BinderInfo::Default);
        sc.push(me, "self", self_ty, LocalKind::Param);
        xs.push(me);
        for p in &law.params {
            let ty = e.elab_type(sc, &p.ty).map_err(fail)?;
            let x = e.mk_local(&p.name.text, ty, BinderInfo::Default);
            sc.push(x, &p.name.text, ty, LocalKind::Param);
            xs.push(x);
        }
        let prop = e
            .elab_prop(sc, &law.prop)
            .and_then(|p| e.finish_term(p, "law", law.prop.span))
            .map_err(fail)?;
        Ok(e.k.store.mk_pi_fvars(&xs, prop))
    })();
    sc.truncate(marks.0, marks.1);
    sc.methods.truncate(methods);
    r
}

/// Declares `T.S.inst : S T args := S.mk T args (T.m..) (T.S.law..)` for a
/// conformance whose every law is certified; the kernel checks that the
/// type's routines and certificates fit the structure.
pub fn declare_instance(
    s: &mut Session,
    std: &LawfulStandard,
    c: &Conformance,
    std_name: &str,
) -> Result<NameId, String> {
    let Some(routines) = &std.routines else {
        return Err("the standard has no structure".to_string());
    };
    let e = &mut s.engine;
    let class = kernel_name(e, &std.path);
    let Some(info) = e.globals.classes.get(&class).cloned() else {
        return Err("the standard has no structure".to_string());
    };
    let mut owner = c.namespace.clone();
    owner.push(c.ty.clone());
    let ty = {
        let n = e.decl_name(&c.namespace, &c.ty);
        if !e.k.env.contains(n) {
            return Err(format!("`{}` has no kernel model", c.ty));
        }
        const_of(e, n)
    };
    let mut sc = Scope::new(&c.namespace);
    let mut args = vec![ty];
    for a in &c.args {
        let t = e.elab_type(&mut sc, a).map_err(|l| l.fail.text())?;
        if !info.self_typed {
            args.push(t);
        } else if !e.unify(t, ty).map_err(|f| f.text())? {
            return Err(format!("`{}` is claimed at another type", std.path));
        }
    }
    let class_ty = {
        let k = const_of(e, class);
        e.app(k, &args)
    };
    let mut fields = args.clone();
    for r in routines {
        let n = e.decl_name(&owner, &r.name);
        if !e.k.env.contains(n) {
            return Err(format!("`{}::{}` is not reflected", c.ty, r.name));
        }
        fields.push(const_of(e, n));
    }
    let mut cert_ns = owner.clone();
    cert_ns.push(std_name.to_string());
    for law in &std.laws {
        let n = e.decl_name(&cert_ns, &law.decl.name.text);
        let levels = match e.find(n) {
            Some(info) => info.level_params.len(),
            None => return Err(format!("`{}` is not certified", law.decl.name.text)),
        };
        let zero = e.k.store.level_zero();
        fields.push(e.k.store.mk_const(n, &vec![zero; levels]));
    }
    let value = {
        let mk = e.k.store.name_append(class, "mk");
        let k = const_of(e, mk);
        e.app(k, &fields)
    };
    let name = e.decl_name(&cert_ns, "inst");
    let h = e.height_of(value);
    let decl = Declaration::Definition {
        name,
        level_params: Vec::new(),
        ty: class_ty,
        value,
        hints: Hints::Regular(h),
    };
    e.add_decl(decl, kernel_limits(DEFAULT_FUEL))
        .map_err(|k| format!("the kernel rejected the instance: {k}"))?;
    e.globals.instances.push(name);
    Ok(name)
}
