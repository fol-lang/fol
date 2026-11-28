//! Lowered types as kernel types: `int` is `Int64`, `bol` is `Bool`, a record
//! is a generated structure, `opt[T]` is `opt T`, `vec`/`arr`/`seq` are `List`.

use fol_kernel::{BinderInfo, Declaration, ExprId, InductiveDecl, InductiveType};
use fol_lower::{
    LoweredBuiltinType, LoweredType, LoweredTypeDeclKind, LoweredTypeId, LoweredWorkspace,
};
use fol_types::IntWidth;

use super::{RecordModel, ReflectError, ReflectState};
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
        LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)) => named(e, "Int64"),
        LoweredType::Builtin(LoweredBuiltinType::Int(w)) => {
            return Err(unsupported(format!("int width {w:?}")))
        }
        LoweredType::Builtin(LoweredBuiltinType::Bool) => named(e, "Bool"),
        LoweredType::Builtin(LoweredBuiltinType::Never) => named(e, "nvr"),
        LoweredType::Builtin(LoweredBuiltinType::Float(_)) => {
            return Err(unsupported("flt".into()))
        }
        LoweredType::Builtin(LoweredBuiltinType::Char(_)) => named(e, "Char"),
        LoweredType::Builtin(LoweredBuiltinType::Str) => named(e, "String"),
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
            let model = record_model(e, ws, st, routine, t, &fields, nominal.as_deref())?;
            e.k.store.mk_const(model.ind, &[])
        }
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
        other => return Err(unsupported(shape_name(&other).to_string())),
    };
    st.types.insert(t, k);
    Ok(k)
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
        for p in ws.packages() {
            for d in p.type_decls.values() {
                if d.runtime_type == t || d.name == short {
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
    };
    st.records.insert(t, m.clone());
    Ok(m)
}

fn named(e: &mut Engine, s: &str) -> ExprId {
    let n = e.k.store.name(s);
    e.k.store.mk_const(n, &[])
}
