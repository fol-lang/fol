//! Lowered types as kernel types: `int` is `Int64` and every other width its
//! own model (`Int8`, `UInt64`, ...), `bol` is `Bool`, a record is a
//! generated structure, `opt[T]` is `opt T`, `vec`/`arr`/`seq` are `List`.
//! A generic record `Box(T)` is one structure `Box : Type -> Type`, an
//! instance `Box[int]` is `Box Int64`, and a generic parameter in scope is
//! its type variable.

use fol_kernel::{BinderInfo, Declaration, ExprId, InductiveDecl, InductiveType};
use fol_lower::{
    LoweredBuiltinType, LoweredType, LoweredTypeDeclKind, LoweredTypeId, LoweredTypeTable,
    LoweredWorkspace,
};

use super::{EntryModel, RecordModel, ReflectError, ReflectState};
use crate::engine::{kernel_limits, Engine, GlobalKind, DEFAULT_FUEL};

pub(crate) fn kernel_type(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    st: &mut ReflectState,
    routine: &str,
    t: LoweredTypeId,
) -> Result<ExprId, ReflectError> {
    if let Some(&k) = st.types.get(&t) {
        return Ok(k);
    }
    let table = ws.type_table();
    let ty = table
        .get(t)
        .ok_or_else(|| ReflectError::new(routine, "type", "a lowered type is missing"))?
        .clone();
    let unsupported = |what: String| {
        ReflectError::new(
            routine,
            what.clone(),
            format!("`{what}` values are not reflectable yet"),
        )
    };
    let k = match ty {
        LoweredType::Builtin(LoweredBuiltinType::Int(w)) => {
            named(e, crate::widths::width(w).kernel)
        }
        LoweredType::Builtin(LoweredBuiltinType::Bool) => named(e, "Bool"),
        LoweredType::Builtin(LoweredBuiltinType::Never) => named(e, "nvr"),
        LoweredType::Builtin(LoweredBuiltinType::Float(_)) => {
            return Err(unsupported("flt".into()))
        }
        LoweredType::Builtin(LoweredBuiltinType::Char(_)) => named(e, "Char"),
        LoweredType::Builtin(LoweredBuiltinType::Str) => named(e, "String"),
        LoweredType::GenericParameter { name } => match generic_var(st, &name) {
            Some(x) => x,
            None => return Err(unsupported("generic parameter".into())),
        },
        LoweredType::Optional { inner } => {
            let i = kernel_type(e, ws, st, routine, inner)?;
            let c = named(e, "opt");
            e.app(c, &[i])
        }
        LoweredType::Vector { element_type }
        | LoweredType::Sequence { element_type }
        | LoweredType::Array { element_type, .. } => {
            let i = kernel_type(e, ws, st, routine, element_type)?;
            let z = e.k.store.level_zero();
            let list = e.n.list;
            let c = e.k.store.mk_const(list, &[z]);
            e.app(c, &[i])
        }
        LoweredType::Record {
            fields, nominal, ..
        } => {
            open_type(ws, st, routine, t)?;
            let model = match super::generic_record(ws, t) {
                Some(_) => instance_model(e, ws, st, routine, t),
                None => record_model(e, ws, st, routine, t, &fields, nominal.as_deref()),
            };
            st.open_types.remove(&t);
            let model = model?;
            let c = e.k.store.mk_const(model.ind, &[]);
            e.app(c, &model.params)
        }
        LoweredType::Entry { variants, .. } => {
            open_type(ws, st, routine, t)?;
            let model = entry_model(e, ws, st, routine, t, &variants);
            st.open_types.remove(&t);
            let model = model?;
            let c = e.k.store.mk_const(model.ind, &[]);
            e.app(c, &model.params)
        }
        LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. } => {
            kernel_type(e, ws, st, routine, inner)?
        }
        LoweredType::Error { inner } => match inner {
            Some(i) => kernel_type(e, ws, st, routine, i)?,
            None => named(e, "unt"),
        },
        LoweredType::Named {
            package, symbol, ..
        } => {
            let decl = ws
                .package(&package)
                .and_then(|p| p.type_decls.get(&symbol))
                .ok_or_else(|| {
                    ReflectError::new(routine, "type", "a named type has no declaration")
                })?;
            kernel_type(e, ws, st, routine, decl.runtime_type)?
        }
        LoweredType::Routine(sig) if sig.error_type.is_none() => {
            let ret = match sig.return_type {
                Some(rt) => kernel_type(e, ws, st, routine, rt)?,
                None => named(e, "unt"),
            };
            let nvr = named(e, "nvr");
            let out_ty = named(e, "out");
            let mut acc = e.app(out_ty, &[ret, nvr]);
            for &pt in sig.params.iter().rev() {
                let kpt = kernel_type(e, ws, st, routine, pt)?;
                let x = e.mk_local("_", kpt, BinderInfo::Default);
                acc = e.k.store.mk_pi_fvars(&[x], acc);
            }
            acc
        }
        other => return Err(unsupported(shape_name(&other).to_string())),
    };
    st.types.insert(t, k);
    Ok(k)
}

/// Notes that the members of `t` are being modelled, and refuses a type that
/// is one of its own members.
fn open_type(
    ws: &LoweredWorkspace,
    st: &mut ReflectState,
    routine: &str,
    t: LoweredTypeId,
) -> Result<(), ReflectError> {
    if st.open_types.insert(t) {
        return Ok(());
    }
    let name = ws.type_table().render_type(t);
    Err(ReflectError::new(
        routine,
        "recursive type",
        format!("`{name}` holds more of itself, and such types are not reflectable yet"),
    ))
}

fn shape_name(t: &LoweredType) -> &'static str {
    match t {
        LoweredType::GenericParameter { .. } => "generic parameter",
        LoweredType::Owned { .. } => "owned value",
        LoweredType::Borrowed { .. } => "borrow",
        LoweredType::Pointer { .. } => "pointer",
        LoweredType::ForeignHandle { .. } | LoweredType::ForeignRecord { .. } => "foreign value",
        LoweredType::Channel { .. }
        | LoweredType::ChannelSender { .. }
        | LoweredType::ChannelReceiver { .. } => "channel",
        LoweredType::Eventual { .. } => "eventual",
        LoweredType::Set { .. } => "set",
        LoweredType::Map { .. } => "map",
        LoweredType::Error { .. } => "err",
        LoweredType::Entry { .. } => "entry",
        LoweredType::Routine(_) => "routine value",
        _ => "type",
    }
}

/// True when the lowered type `t` mentions a generic parameter.
pub(crate) fn has_generic(table: &LoweredTypeTable, t: LoweredTypeId) -> bool {
    fn walk(
        table: &LoweredTypeTable,
        t: LoweredTypeId,
        seen: &mut std::collections::BTreeSet<LoweredTypeId>,
    ) -> bool {
        if !seen.insert(t) {
            return false;
        }
        let ty = match table.get(t) {
            Some(ty) => ty.clone(),
            None => return false,
        };
        match ty {
            LoweredType::GenericParameter { .. } => true,
            LoweredType::Optional { inner }
            | LoweredType::Owned { inner }
            | LoweredType::Borrowed { inner, .. } => walk(table, inner, seen),
            LoweredType::Vector { element_type }
            | LoweredType::Sequence { element_type }
            | LoweredType::Array { element_type, .. } => walk(table, element_type, seen),
            LoweredType::Error { inner } => inner.is_some_and(|i| walk(table, i, seen)),
            LoweredType::Record { fields, .. } => {
                let args = table.record_instance_args(t).unwrap_or(&[]).to_vec();
                fields
                    .values()
                    .chain(args.iter())
                    .any(|&f| walk(table, f, seen))
            }
            LoweredType::Entry { variants, .. } => {
                variants.values().flatten().any(|&v| walk(table, v, seen))
            }
            LoweredType::Routine(r) => r
                .params
                .iter()
                .copied()
                .chain(r.return_type)
                .chain(r.error_type)
                .any(|x| walk(table, x, seen)),
            _ => false,
        }
    }
    walk(table, t, &mut std::collections::BTreeSet::new())
}

/// The kernel type variable of the generic parameter `name` in scope.
fn generic_var(st: &ReflectState, name: &str) -> Option<ExprId> {
    st.generic_env
        .iter()
        .rev()
        .find(|(n, _)| n == name)
        .map(|(_, x)| *x)
}

/// The kernel type arguments of the generic record instance `t`: `[Int64]`
/// for `Box[int]`, the type variables in scope for `Box[T]`.
pub(crate) fn instance_args(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    st: &mut ReflectState,
    routine: &str,
    t: LoweredTypeId,
) -> Result<Vec<ExprId>, ReflectError> {
    let (_, g) = super::generic_record(ws, t)
        .ok_or_else(|| ReflectError::new(routine, "type", "not a generic record instance"))?;
    if let Some(args) = ws.type_table().record_instance_args(t) {
        let args = args.to_vec();
        if args.len() == g.generics.len() {
            return args
                .into_iter()
                .map(|a| kernel_type(e, ws, st, routine, a))
                .collect();
        }
    }
    if t == g.decl.runtime_type {
        return g
            .generics
            .iter()
            .map(|n| {
                generic_var(st, n).ok_or_else(|| {
                    ReflectError::new(
                        routine,
                        format!("generic parameter `{n}`"),
                        "the generic parameter is not in scope",
                    )
                })
            })
            .collect();
    }
    Err(ReflectError::new(
        routine,
        format!("instance of `{}`", g.decl.name),
        "the instance does not determine its type arguments",
    ))
}

/// The generic parameter names of the generic record instance `t` when every
/// argument is one, `[T]` for `Box[T]`.
pub(crate) fn instance_generics(ws: &LoweredWorkspace, t: LoweredTypeId) -> Option<Vec<String>> {
    let (_, g) = super::generic_record(ws, t)?;
    let table = ws.type_table();
    let args = match table.record_instance_args(t) {
        Some(args) => args.to_vec(),
        None if t == g.decl.runtime_type => return Some(g.generics.clone()),
        None => return None,
    };
    let mut out = Vec::new();
    for a in args {
        match table.get(a) {
            Some(LoweredType::GenericParameter { name }) if !out.contains(name) => {
                out.push(name.clone())
            }
            _ => return None,
        }
    }
    Some(out)
}

/// The model of a generic record instance: its declaration's structure with
/// the instance's type arguments as parameters.
fn instance_model(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    st: &mut ReflectState,
    routine: &str,
    t: LoweredTypeId,
) -> Result<RecordModel, ReflectError> {
    if let Some(m) = st.records.get(&t) {
        return Ok(m.clone());
    }
    let (p, g) = super::generic_record(ws, t)
        .ok_or_else(|| ReflectError::new(routine, "type", "not a generic record instance"))?;
    let base = generic_model(e, ws, st, routine, p, g)?;
    let params = instance_args(e, ws, st, routine, t)?;
    let m = RecordModel { params, ..base };
    st.records.insert(t, m.clone());
    Ok(m)
}

/// Declares the structure of a generic record, `ns.Box : Type -> Type` with
/// `ns.Box.mk : {T} -> fields -> ns.Box T`, its fields in declaration order.
pub(crate) fn generic_model(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    st: &mut ReflectState,
    routine: &str,
    p: &fol_lower::LoweredPackage,
    g: &fol_lower::LoweredGenericType,
) -> Result<RecordModel, ReflectError> {
    let path = super::decl_path(p, &g.decl)
        .ok_or_else(|| ReflectError::new(routine, "type", "a generic record has no path"))?;
    if let Some(m) = st.generic_records.get(&path) {
        return Ok(m.clone());
    }
    let LoweredTypeDeclKind::Record { fields } = &g.decl.kind else {
        return Err(ReflectError::new(routine, "type", "not a record"));
    };
    let ty1 = {
        let one = e.k.store.wk.one;
        e.k.store.mk_sort(one)
    };
    let params: Vec<ExprId> = g
        .generics
        .iter()
        .map(|n| e.mk_local(n, ty1, BinderInfo::Implicit))
        .collect();
    st.forget_generic(ws.type_table());
    let mark = st.generic_env.len();
    st.generic_env
        .extend(g.generics.iter().cloned().zip(params.iter().copied()));
    let ftys: Result<Vec<ExprId>, ReflectError> = fields
        .iter()
        .map(|f| kernel_type(e, ws, st, routine, f.type_id))
        .collect();
    st.generic_env.truncate(mark);
    st.forget_generic(ws.type_table());
    let ftys = ftys?;
    let segs: Vec<String> = path.split("::").map(str::to_string).collect();
    let ind = e.k.store.name(&crate::names::kernel_path(&segs));
    let head = {
        let c = e.k.store.mk_const(ind, &[]);
        e.app(c, &params)
    };
    let mut binders = params.clone();
    for (f, &fty) in fields.iter().zip(ftys.iter()) {
        let n = e.k.store.name(&f.name);
        binders.push(e.k.store.mk_local(n, fty, BinderInfo::Default));
    }
    let ctor = e.k.store.name_append(ind, "mk");
    let explicit: Vec<ExprId> = g
        .generics
        .iter()
        .map(|n| e.mk_local(n, ty1, BinderInfo::Default))
        .collect();
    let decl = Declaration::Inductive(InductiveDecl {
        level_params: Vec::new(),
        num_params: params.len() as u32,
        types: vec![InductiveType {
            name: ind,
            ty: e.k.store.mk_pi_fvars(&explicit, ty1),
            ctors: vec![(ctor, e.k.store.mk_pi_fvars(&binders, head))],
        }],
    });
    e.add_decl(decl, kernel_limits(DEFAULT_FUEL)).map_err(|k| {
        ReflectError::new(
            routine,
            "record type",
            format!("the kernel rejected the generic record model: {k}"),
        )
    })?;
    let names: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
    e.globals.info.insert(
        ind,
        GlobalKind::Type {
            ctors: vec![ctor],
            fields: vec![names.clone()],
            structure: true,
        },
    );
    e.add_no_confusion(ind)
        .map_err(|k| ReflectError::new(routine, "record type", format!("noConfusion: {k}")))?;
    let m = RecordModel {
        ind,
        ctor,
        fields: names,
        params: Vec::new(),
    };
    st.generic_records.insert(path, m.clone());
    Ok(m)
}

#[allow(clippy::too_many_arguments)]
fn record_model(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    st: &mut ReflectState,
    routine: &str,
    t: LoweredTypeId,
    fields: &std::collections::BTreeMap<String, LoweredTypeId>,
    nominal: Option<&str>,
) -> Result<RecordModel, ReflectError> {
    if let Some(m) = st.records.get(&t) {
        return Ok(m.clone());
    }
    let mut order: Vec<(String, LoweredTypeId)> =
        fields.iter().map(|(k, v)| (k.clone(), *v)).collect();
    if let Some(nm) = nominal {
        let short = nm.rsplit("::").next().unwrap_or(nm);
        let declared = ws
            .packages()
            .any(|p| p.type_decls.values().any(|d| d.runtime_type == t));
        for p in ws.packages() {
            for d in p.type_decls.values() {
                if d.runtime_type == t || (!declared && d.name == short) {
                    if let LoweredTypeDeclKind::Record { fields: fs } = &d.kind {
                        if fs.len() == order.len()
                            && fs.iter().all(|f| fields.contains_key(&f.name))
                        {
                            order = fs.iter().map(|f| (f.name.clone(), f.type_id)).collect();
                        }
                    }
                }
            }
        }
    }
    let base = match (super::type_path(ws, t), nominal) {
        (Some(p), _) => {
            crate::names::kernel_path(&p.split("::").map(str::to_string).collect::<Vec<_>>())
        }
        (None, Some(n)) => {
            crate::names::kernel_path(&n.split("::").map(str::to_string).collect::<Vec<_>>())
        }
        (None, None) => format!("rec_{}", t.0),
    };
    let ind = e.k.store.name(&base);
    let mut ftys = Vec::new();
    for (_, ft) in &order {
        ftys.push(kernel_type(e, ws, st, routine, *ft)?);
    }
    let self_ty = e.k.store.mk_const(ind, &[]);
    let mut ctor_ty = self_ty;
    for ((fname, _), &fty) in order.iter().zip(ftys.iter()).rev() {
        let n = e.k.store.name(fname);
        let x = e.k.store.mk_local(n, fty, BinderInfo::Default);
        ctor_ty = e.k.store.mk_pi_fvars(&[x], ctor_ty);
    }
    let ctor = e.k.store.name_append(ind, "mk");
    let ty1 = {
        let one = e.k.store.wk.one;
        e.k.store.mk_sort(one)
    };
    let decl = Declaration::Inductive(InductiveDecl {
        level_params: Vec::new(),
        num_params: 0,
        types: vec![InductiveType {
            name: ind,
            ty: ty1,
            ctors: vec![(ctor, ctor_ty)],
        }],
    });
    e.add_decl(decl, kernel_limits(DEFAULT_FUEL)).map_err(|k| {
        ReflectError::new(
            routine,
            "record type",
            format!("the kernel rejected the record model: {k}"),
        )
    })?;
    let names: Vec<String> = order.iter().map(|o| o.0.clone()).collect();
    e.globals.info.insert(
        ind,
        GlobalKind::Type {
            ctors: vec![ctor],
            fields: vec![names.clone()],
            structure: true,
        },
    );
    e.add_no_confusion(ind)
        .map_err(|k| ReflectError::new(routine, "record type", format!("noConfusion: {k}")))?;
    let m = RecordModel {
        ind,
        ctor,
        fields: names,
        params: Vec::new(),
    };
    st.records.insert(t, m.clone());
    Ok(m)
}

fn entry_model(
    e: &mut Engine,
    ws: &LoweredWorkspace,
    st: &mut ReflectState,
    routine: &str,
    t: LoweredTypeId,
    variants: &std::collections::BTreeMap<String, Option<LoweredTypeId>>,
) -> Result<EntryModel, ReflectError> {
    if let Some(m) = st.entries.get(&t) {
        return Ok(m.clone());
    }
    let mut order: Vec<(String, Option<LoweredTypeId>)> =
        variants.iter().map(|(k, v)| (k.clone(), *v)).collect();
    for p in ws.packages() {
        for d in p.type_decls.values() {
            if d.runtime_type == t {
                if let LoweredTypeDeclKind::Entry { variants: vs } = &d.kind {
                    if vs.len() == order.len() && vs.iter().all(|v| variants.contains_key(&v.name))
                    {
                        order = vs
                            .iter()
                            .map(|v| (v.name.clone(), v.payload_type))
                            .collect();
                        break;
                    }
                }
            }
        }
    }
    let base = match super::type_path(ws, t) {
        Some(p) => {
            crate::names::kernel_path(&p.split("::").map(str::to_string).collect::<Vec<_>>())
        }
        None => format!("ent_{}", t.0),
    };
    let ind = e.k.store.name(&base);
    let mut variant_entries = Vec::with_capacity(order.len());
    let mut ctors = Vec::with_capacity(order.len());
    let mut ctor_names = Vec::with_capacity(order.len());
    let mut ctor_fields = Vec::with_capacity(order.len());
    let self_ty = e.k.store.mk_const(ind, &[]);
    for (vname, payload_ty) in &order {
        let ctor = e.k.store.name_append(ind, vname);
        let ctor_ty = match payload_ty {
            Some(pt) => {
                let pty = kernel_type(e, ws, st, routine, *pt)?;
                let n = e.k.store.name("v");
                let x = e.k.store.mk_local(n, pty, BinderInfo::Default);
                e.k.store.mk_pi_fvars(&[x], self_ty)
            }
            None => self_ty,
        };
        ctors.push((ctor, ctor_ty));
        ctor_names.push(ctor);
        ctor_fields.push(if payload_ty.is_some() {
            vec!["v".to_string()]
        } else {
            Vec::new()
        });
        variant_entries.push((vname.clone(), ctor, *payload_ty));
    }
    if e.k.env.find(ind).is_none() {
        let ty1 = {
            let one = e.k.store.wk.one;
            e.k.store.mk_sort(one)
        };
        let decl = Declaration::Inductive(InductiveDecl {
            level_params: Vec::new(),
            num_params: 0,
            types: vec![InductiveType {
                name: ind,
                ty: ty1,
                ctors,
            }],
        });
        e.add_decl(decl, kernel_limits(DEFAULT_FUEL)).map_err(|k| {
            ReflectError::new(
                routine,
                "entry type",
                format!("the kernel rejected the entry model: {k}"),
            )
        })?;
        e.globals.info.insert(
            ind,
            GlobalKind::Type {
                ctors: ctor_names,
                fields: ctor_fields,
                structure: false,
            },
        );
        e.add_no_confusion(ind)
            .map_err(|k| ReflectError::new(routine, "entry type", format!("noConfusion: {k}")))?;
    }
    let m = EntryModel {
        ind,
        variants: variant_entries,
        params: Vec::new(),
    };
    st.entries.insert(t, m.clone());
    Ok(m)
}

fn named(e: &mut Engine, s: &str) -> ExprId {
    let n = e.k.store.name(s);
    e.k.store.mk_const(n, &[])
}
