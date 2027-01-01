//! Reflection of exec routines (plan section 5.9): the one trusted translator
//! from lowered IR into kernel definitions.
//!
//! A routine `f(x1..xn): R / E` becomes `f : x1 -> .. -> xn -> out R E`, whose
//! value is the routine's CFG read as functions: each block is translated as a
//! function of the locals' values at it; a join outside every loop is bound
//! once at its nearest dominator as `(fun j => rest) (fun params => body)` and
//! a jump to it is `j args`, while a block inside a loop is instantiated at
//! every jump that reaches it; `var[mut]` locals are
//! SSA values; a branch is `Decidable.rec` (with the condition as a
//! hypothesis) or `Bool.rec`; every arithmetic instruction is its checked
//! model (`Int64.chk`, `Int64.nz`, `Int64.nov`), so overflow, division by
//! zero, out-of-bounds, `assert`, and `panic` are `out.brk`, and `report` is
//! `out.rpt`. A loop becomes a top-level definition `f::loop_<variable>` by
//! well-founded recursion on its state under a `[dec = m]` measure, whose
//! decrease obligation `lia` discharges when the definition is built.
//!
//! A generic record `ns::Box(T)` is one structure `ns.Box` over its generics,
//! and a generic receiver routine `fun (Box[T])m(T)` is reflected once at
//! `ns::Box::m`, its generics leading implicit type binders. Each
//! monomorphized instance is reflected from its own lowered code at
//! `ns::Box[int]::m`, and `ns::Box[int]::m.generic` states by `rfl` that it is
//! `ns::Box::m` at `int`; a call of the instance then reads as that routine.

pub mod cfg;
pub mod eval;
pub mod props;
pub mod show;
mod translate;
mod types;

use std::collections::{BTreeMap, BTreeSet};

use fol_kernel::hash::FxMap;
use fol_kernel::NameId;
use fol_lower::{
    LoweredInstrKind, LoweredRoutine, LoweredRoutineId, LoweredTypeId, LoweredWorkspace,
};

use crate::error::{ProofError, ProofErrorKind};
use crate::pre::{Span, Term};
use crate::session::Session;

pub use translate::model_constants;

/// Loop measures supplied from the theorem side, until the parser accepts
/// `loop[dec = m]`: routine path, loop ordinal, and a `nat` term over the
/// loop's state locals.
#[derive(Clone, Debug, Default)]
pub struct ReflectOptions {
    pub measures: BTreeMap<String, BTreeMap<usize, Term>>,
    pub fn_measures: BTreeMap<String, Term>,
}

impl ReflectOptions {
    pub fn measure(mut self, routine: &str, ordinal: usize, term: Term) -> ReflectOptions {
        self.measures
            .entry(routine.to_string())
            .or_default()
            .insert(ordinal, term);
        self
    }

    pub fn fn_measure(mut self, routine: &str, term: Term) -> ReflectOptions {
        self.fn_measures.insert(routine.to_string(), term);
        self
    }

    /// Reads `(dec ROUTINE ORDINAL TERM)` forms.
    pub fn read(text: &str) -> Result<ReflectOptions, String> {
        let forms = crate::text::parse_sexps(text).map_err(|e| e.to_string())?;
        let mut o = ReflectOptions::default();
        for f in &forms {
            match f.list() {
                Some([h, r, k, t]) if h.atom() == Some("dec") => {
                    let routine = r.atom().ok_or("routine path expected")?;
                    let ordinal = k
                        .atom()
                        .and_then(|a| a.parse().ok())
                        .ok_or("loop ordinal expected")?;
                    let term = crate::text::term(t).map_err(|e| e.to_string())?;
                    o = o.measure(routine, ordinal, term);
                }
                _ => {
                    return Err(format!(
                        "`(dec routine ordinal measure)` expected at {:?}",
                        f.span()
                    ))
                }
            }
        }
        Ok(o)
    }
}

/// A reflected loop: `f::loop_<variable>(captures.., state..)`.
#[derive(Clone, Debug)]
pub struct ReflectedLoop {
    pub fol_name: String,
    pub kernel: NameId,
    pub ordinal: usize,
    pub params: Vec<String>,
}

/// What reflection produced for one routine.
#[derive(Clone, Debug)]
pub struct ReflectedFn {
    pub fol_name: String,
    pub kernel: NameId,
    pub routine: LoweredRoutineId,
    pub params: Vec<(String, LoweredTypeId)>,
    pub ret: Option<LoweredTypeId>,
    pub error: Option<LoweredTypeId>,
    pub loops: Vec<ReflectedLoop>,
    /// The conforming type a standard's default body is reflected for, under
    /// that type's name and with its value as the first parameter.
    pub supplied_for: Option<LoweredTypeId>,
    /// The generic parameters a generic receiver routine is reflected over,
    /// its leading implicit type binders.
    pub type_params: Vec<String>,
    /// For a monomorphized instance `Box[int]::m`: the generic `Box::m` and
    /// its type arguments, once the kernel has checked that the instance is
    /// that routine at those arguments.
    pub instance_of: Option<(NameId, Vec<fol_kernel::ExprId>)>,
    /// Parameter indices whose lowered type is `[bor, mut]T`; their final
    /// values are packed alongside the return value in `Prod`.
    pub mut_borrow_params: Vec<usize>,
}

/// V1003: the routine cannot be reflected; `construct` is the first offender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflectError {
    pub routine: String,
    pub construct: String,
    pub message: String,
}

impl ReflectError {
    pub fn new(
        routine: &str,
        construct: impl Into<String>,
        message: impl Into<String>,
    ) -> ReflectError {
        ReflectError {
            routine: routine.to_string(),
            construct: construct.into(),
            message: message.into(),
        }
    }

    pub fn to_proof_error(&self) -> ProofError {
        ProofError {
            decl: self.routine.clone(),
            span: Span::default(),
            kind: ProofErrorKind::NotReflectable {
                construct: self.construct.clone(),
                message: self.message.clone(),
            },
        }
    }
}

impl std::fmt::Display for ReflectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_proof_error())
    }
}

/// An instance of a generic record the workspace uses: its name segment
/// `Box[int]`, its kernel type arguments, the paths of the instance's own
/// routines by name, and those of them reflected.
#[derive(Clone, Debug)]
pub struct GenericInstance {
    pub name: String,
    pub args: Vec<fol_kernel::ExprId>,
    pub paths: BTreeMap<String, String>,
    pub routines: BTreeMap<String, NameId>,
}

/// A record type's kernel model; `params` are the type arguments of
/// a generic record's instance.
#[derive(Clone, Debug)]
pub(crate) struct RecordModel {
    pub ind: NameId,
    pub ctor: NameId,
    pub fields: Vec<String>,
    pub params: Vec<fol_kernel::ExprId>,
}

/// An entry (tagged union) type's kernel model.
#[derive(Clone, Debug)]
pub(crate) struct EntryModel {
    pub ind: NameId,
    pub variants: Vec<(String, NameId, Option<LoweredTypeId>)>,
    pub params: Vec<fol_kernel::ExprId>,
}

/// State shared by every routine reflected from one workspace.
#[derive(Default)]
pub(crate) struct ReflectState {
    pub fns: BTreeMap<String, ReflectedFn>,
    pub types: BTreeMap<LoweredTypeId, fol_kernel::ExprId>,
    pub records: BTreeMap<LoweredTypeId, RecordModel>,
    pub entries: BTreeMap<LoweredTypeId, EntryModel>,
    /// The records and entries whose members are being modelled.
    pub open_types: BTreeSet<LoweredTypeId>,
    /// The generic parameters in scope, innermost last, with their kernel
    /// type variables.
    pub generic_env: Vec<(String, fol_kernel::ExprId)>,
    /// Each generic record's structure, by FOL path.
    pub generic_records: BTreeMap<String, RecordModel>,
    pub in_progress: BTreeSet<String>,
    /// The routines each reflected routine calls, by FOL path, in call order.
    pub callees: BTreeMap<String, Vec<String>>,
    pub fingerprints: BTreeMap<String, u64>,
    /// The paths that stand for more than one routine.
    pub shared_paths: BTreeSet<String>,
}

impl ReflectState {
    /// Forgets every cached model of a type that mentions a generic
    /// parameter, whose kernel type depends on the generics in scope.
    pub(crate) fn forget_generic(&mut self, table: &fol_lower::LoweredTypeTable) {
        self.types.retain(|t, _| !types::has_generic(table, *t));
        self.records.retain(|t, _| !types::has_generic(table, *t));
        self.entries.retain(|t, _| !types::has_generic(table, *t));
    }
}

type RoutineRef<'w> = (&'w fol_lower::LoweredPackage, &'w LoweredRoutine);
type TypeDeclRef<'w> = (
    &'w fol_lower::LoweredPackage,
    &'w fol_lower::LoweredTypeDecl,
);
type GenericTypeRef<'w> = (
    &'w fol_lower::LoweredPackage,
    &'w fol_lower::LoweredGenericType,
);

/// Reflects routines of one lowered workspace into a session.
pub struct Reflector<'w> {
    pub ws: &'w LoweredWorkspace,
    pub opts: ReflectOptions,
    pub(crate) st: ReflectState,
    routine_by_path: FxMap<String, RoutineRef<'w>>,
    routine_by_id: FxMap<LoweredRoutineId, RoutineRef<'w>>,
    type_by_path: FxMap<String, Vec<TypeDeclRef<'w>>>,
    generic_type_by_path: FxMap<String, GenericTypeRef<'w>>,
}

impl<'w> Reflector<'w> {
    pub fn new(ws: &'w LoweredWorkspace, opts: ReflectOptions) -> Reflector<'w> {
        let mut routine_by_path = FxMap::default();
        let mut routine_by_id = FxMap::default();
        let mut type_by_path: FxMap<String, Vec<TypeDeclRef<'w>>> = FxMap::default();
        let mut generic_type_by_path = FxMap::default();
        for p in ws.packages() {
            for (&id, r) in p.generic_routines.iter().chain(p.routine_decls.iter()) {
                routine_by_id.entry(id).or_insert((p, r));
                if let Some(path) = full_routine_path(ws, p, r) {
                    routine_by_path.entry(path).or_insert((p, r));
                }
            }
            for d in p.type_decls.values() {
                if let Some(path) = decl_path(p, d) {
                    type_by_path.entry(path).or_default().push((p, d));
                }
            }
            for g in p.generic_types.values() {
                if let Some(path) = decl_path(p, &g.decl) {
                    type_by_path
                        .entry(path.clone())
                        .or_default()
                        .push((p, &g.decl));
                    generic_type_by_path.entry(path).or_insert((p, g));
                }
            }
        }
        Reflector {
            ws,
            opts,
            st: ReflectState {
                shared_paths: ws.shared_routine_paths(),
                ..ReflectState::default()
            },
            routine_by_path,
            routine_by_id,
            type_by_path,
            generic_type_by_path,
        }
    }

    /// Every routine of the workspace by FOL path, generic routines included.
    pub fn routines(&self) -> Vec<(String, LoweredRoutineId)> {
        let mut out = Vec::new();
        for p in self.ws.packages() {
            for (id, r) in p.generic_routines.iter().chain(p.routine_decls.iter()) {
                if let Some(path) = full_routine_path(self.ws, p, r) {
                    out.push((path, *id));
                }
            }
        }
        out
    }

    /// The routine at `path`: an ordinary routine, a monomorphized instance
    /// `Box[int]::m`, or a generic routine `Box::m`.
    pub fn find(&self, path: &str) -> Option<(&'w fol_lower::LoweredPackage, &'w LoweredRoutine)> {
        self.routine_by_path.get(path).copied()
    }

    /// True when `path` names a routine, or a required routine a type takes
    /// from a standard's default body.
    pub fn has_routine(&self, path: &str) -> bool {
        self.find(path).is_some() || self.supplied(path).is_some()
    }

    /// `T::m` when the type `T` writes no `m` and a standard it claims
    /// supplies `m` by its default body: the type and the default body.
    pub fn supplied(
        &self,
        path: &str,
    ) -> Option<(
        LoweredTypeId,
        &'w fol_lower::LoweredPackage,
        &'w LoweredRoutine,
    )> {
        let (ty_path, name) = path.rsplit_once("::")?;
        let decls = self.type_by_path.get(ty_path)?;
        for &(p, d) in decls {
            let Some(claims) = p.conformances.get(&d.symbol_id) else {
                continue;
            };
            for std_sym in &claims.standard_symbol_ids {
                let local = p.standards.get(std_sym).map(|s| (p, s));
                let standards = local.into_iter().chain(
                    self.ws
                        .packages()
                        .filter(|q| q.identity != p.identity)
                        .filter_map(|q| Some((q, q.standards.get(std_sym)?))),
                );
                for (q, s) in standards {
                    let Some(req) = s.required_routines.iter().find(|r| r.name == name) else {
                        continue;
                    };
                    let body = q
                        .routine_decls
                        .values()
                        .find(|r| r.receiver_type.is_none() && r.symbol_id == Some(req.symbol_id));
                    if let Some(body) = body {
                        return Some((d.runtime_type, q, body));
                    }
                }
            }
        }
        None
    }

    /// The declared type at FOL path `path`, a generic record's included.
    pub fn find_type(&self, path: &str) -> Option<LoweredTypeId> {
        self.type_by_path
            .get(path)
            .and_then(|v| v.first())
            .map(|(_, d)| d.runtime_type)
    }

    /// Declares the kernel model of the type at `path`: a record structure,
    /// parameterized by its generics for a generic record.
    pub fn reflect_type(&mut self, s: &mut Session, path: &str) -> Result<(), ReflectError> {
        let t = self.find_type(path).ok_or_else(|| {
            ReflectError::new(path, "type", format!("no type `{path}` in the workspace"))
        })?;
        let ws = self.ws;
        if let Some((p, g)) = self.find_generic_type(path) {
            let st = &mut self.st;
            return types::generic_model(&mut s.engine, ws, st, path, p, g).map(|_| ());
        }
        let st = &mut self.st;
        types::kernel_type(&mut s.engine, ws, st, path, t).map(|_| ())
    }

    /// The paths of the monomorphized instances of the generic routine
    /// `template`, `Box[int]::m` for `Box::m`.
    pub fn instances_of(&self, template: &LoweredRoutine) -> Vec<String> {
        let mut out = Vec::new();
        for p in self.ws.packages() {
            if !p.generic_routines.contains_key(&template.id) {
                continue;
            }
            for r in p.routine_decls.values() {
                let same = template_of(self.ws, r).is_some_and(|(_, g)| g.id == template.id);
                if let Some(path) = full_routine_path(self.ws, p, r).filter(|_| same) {
                    out.push(path);
                }
            }
        }
        out
    }

    /// Every instance `Box[int]` of the generic record at `path` the workspace
    /// monomorphized, with its kernel type arguments and the path of each
    /// routine in `routines` the instance has its own code for.
    pub fn generic_instances(
        &mut self,
        s: &mut Session,
        path: &str,
        routines: &[String],
    ) -> Vec<GenericInstance> {
        let Some((_, g)) = self.find_generic_type(path) else {
            return Vec::new();
        };
        let ws = self.ws;
        let table = ws.type_table();
        let mut out: Vec<GenericInstance> = Vec::new();
        for i in 0..table.len() {
            let t = LoweredTypeId(i);
            let same =
                generic_record(ws, t).is_some_and(|(_, h)| h.decl.symbol_id == g.decl.symbol_id);
            let Some(args) = table.record_instance_args(t).filter(|_| same) else {
                continue;
            };
            if args.iter().any(|a| types::has_generic(table, *a)) {
                continue;
            }
            let shown: Vec<String> = args.iter().map(|a| table.render_type(*a)).collect();
            let name = format!("{}[{}]", g.decl.name, shown.join(", "));
            if out.iter().any(|x| x.name == name) {
                continue;
            }
            let Ok(kargs) = types::instance_args(&mut s.engine, ws, &mut self.st, path, t) else {
                continue;
            };
            let Some(ipath) = type_path(ws, t) else {
                continue;
            };
            let own = routines
                .iter()
                .map(|m| (m.clone(), format!("{ipath}::{m}")))
                .filter(|(_, rp)| self.find(rp).is_some())
                .collect();
            out.push(GenericInstance {
                name,
                args: kargs,
                paths: own,
                routines: BTreeMap::new(),
            });
        }
        out
    }

    /// The generic record declaration at FOL path `path`.
    pub fn find_generic_type(
        &self,
        path: &str,
    ) -> Option<(
        &'w fol_lower::LoweredPackage,
        &'w fol_lower::LoweredGenericType,
    )> {
        self.generic_type_by_path.get(path).copied()
    }

    pub fn find_id(
        &self,
        id: LoweredRoutineId,
    ) -> Option<(&'w fol_lower::LoweredPackage, &'w LoweredRoutine)> {
        self.routine_by_id.get(&id).copied()
    }

    pub fn reflected(&self, path: &str) -> Option<&ReflectedFn> {
        self.st.fns.get(path)
    }

    pub fn all_reflected(&self) -> impl Iterator<Item = &ReflectedFn> {
        self.st.fns.values()
    }

    /// Reflects the routine at `path` (and the routines it calls) into `s`.
    pub fn reflect(&mut self, s: &mut Session, path: &str) -> Result<ReflectedFn, ReflectError> {
        if let Some(f) = self.st.fns.get(path) {
            return Ok(f.clone());
        }
        let ws = self.ws;
        let opts = self.opts.clone();
        if let Some((pkg, routine)) = self.find(path) {
            let st = &mut self.st;
            return crate::engine::with_big_stack(|| {
                reflect_routine(&mut s.engine, ws, &opts, st, pkg, routine, path, None)
            });
        }
        let (ty, pkg, routine) = self.supplied(path).ok_or_else(|| {
            ReflectError::new(
                path,
                "routine",
                format!("no routine `{path}` in the workspace"),
            )
        })?;
        let st = &mut self.st;
        crate::engine::with_big_stack(|| {
            reflect_routine(&mut s.engine, ws, &opts, st, pkg, routine, path, Some(ty))
        })
    }

    /// Reflects every routine it can; returns the V1003 errors of the rest.
    pub fn reflect_all(&mut self, s: &mut Session) -> Vec<ReflectError> {
        let mut errs = Vec::new();
        for (path, _) in self.routines() {
            if let Err(e) = self.reflect(s, &path) {
                errs.push(e);
            }
        }
        errs
    }

    /// The reflected definition of `path` in FOL-like syntax (`fol tool proof show`).
    pub fn show(&self, s: &mut Session, path: &str) -> Option<String> {
        let f = self.st.fns.get(path)?;
        Some(show::show_reflected(&mut s.engine, f))
    }

    /// The routines the reflected routine at `path` calls, in call order.
    pub fn callees(&self, path: &str) -> &[String] {
        self.st.callees.get(path).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn clear_fingerprint_cache(&mut self) {
        self.st.fingerprints.clear();
    }

    /// The verdict-cache fingerprint of the reflected routine at `path`: its
    /// shown definition folded with what its callees state.
    pub fn fingerprint(&mut self, s: &mut Session, path: &str) -> Option<u64> {
        if let Some(&fp) = self.st.fingerprints.get(path) {
            return Some(fp);
        }
        let shown = self.show(s, path)?;
        let mut h = crate::cache::fnv(shown.as_bytes());
        h = crate::cache::fnv1a(&s.pointer_width().to_le_bytes(), h);
        for c in self.callees(path).to_vec() {
            let spec = s.engine.globals.spec_fingerprints.get(&c).copied();
            let fc = spec.unwrap_or_else(|| {
                let kernel = self.reflected(&c).map(|callee| callee.kernel);
                kernel.map_or(0, |kernel| {
                    crate::cache::fingerprint_surface(&mut s.engine, &c, kernel)
                })
            });
            h = crate::cache::fnv1a(c.as_bytes(), h);
            h = crate::cache::fnv1a(&fc.to_le_bytes(), h);
        }
        self.st.fingerprints.insert(path.to_string(), h);
        Some(h)
    }
}

/// `namespace::name` of a routine, from its source unit.
pub fn routine_path(p: &fol_lower::LoweredPackage, r: &LoweredRoutine) -> Option<String> {
    let su = r.source_unit_id?;
    let unit = p.source_units.iter().find(|u| u.source_unit_id == su)?;
    if unit.namespace.is_empty() {
        Some(r.name.clone())
    } else {
        Some(format!("{}::{}", unit.namespace, r.name))
    }
}

/// A routine's FOL path: `Type::name` under the receiver type's path for a
/// receiver routine, `Std::default::name` under the standard's path for a
/// standard's default body (`Std::name` is the standard's projection),
/// [`routine_path`] otherwise.
pub fn full_routine_path(
    ws: &LoweredWorkspace,
    p: &fol_lower::LoweredPackage,
    r: &LoweredRoutine,
) -> Option<String> {
    match r.receiver_type {
        Some(t) => Some(format!("{}::{}", type_path(ws, t)?, r.name)),
        None => match default_standard(p, r) {
            Some(s) => {
                let unit = p
                    .source_units
                    .iter()
                    .find(|u| u.source_unit_id == s.source_unit_id)?;
                let mut segs: Vec<&str> = unit
                    .namespace
                    .split("::")
                    .filter(|x| !x.is_empty())
                    .collect();
                segs.extend([s.name.as_str(), "default", r.name.as_str()]);
                Some(segs.join("::"))
            }
            None => routine_path(p, r),
        },
    }
}

/// The standard whose default body `r` is.
fn default_standard<'p>(
    p: &'p fol_lower::LoweredPackage,
    r: &LoweredRoutine,
) -> Option<&'p fol_lower::LoweredStandard> {
    let sym = r.symbol_id?;
    p.standards
        .values()
        .find(|s| s.required_routines.iter().any(|q| q.symbol_id == sym))
}

/// `namespace::Name` of a type declaration, from its source unit.
pub fn decl_path(p: &fol_lower::LoweredPackage, d: &fol_lower::LoweredTypeDecl) -> Option<String> {
    let unit = p
        .source_units
        .iter()
        .find(|u| u.source_unit_id == d.source_unit_id)?;
    if unit.namespace.is_empty() {
        Some(d.name.clone())
    } else {
        Some(format!("{}::{}", unit.namespace, d.name))
    }
}

/// The generic record declaration `t` is an instance of, or the declaration's
/// own record over its generics.
pub(crate) fn generic_record(
    ws: &LoweredWorkspace,
    t: LoweredTypeId,
) -> Option<(&fol_lower::LoweredPackage, &fol_lower::LoweredGenericType)> {
    let own: Vec<_> = ws
        .packages()
        .flat_map(|p| {
            p.generic_types
                .values()
                .filter(|g| g.decl.runtime_type == t)
                .map(move |g| (p, g))
        })
        .collect();
    if let [one] = own.as_slice() {
        return Some(*one);
    }
    let fol_lower::LoweredType::Record {
        nominal: Some(n),
        fields,
        ..
    } = ws.type_table().get(t)?
    else {
        return None;
    };
    let (root, declaration, short) = fol_lower::split_nominal(n)?;
    let p = ws
        .packages()
        .find(|p| p.identity.canonical_root.as_str() == root)?;
    let g = p.generic_types.values().find(|g| {
        g.decl.name == short
            && declaration.is_none_or(|symbol| g.decl.symbol_id == symbol)
            && match &g.decl.kind {
                fol_lower::LoweredTypeDeclKind::Record { fields: fs } => {
                    fs.len() == fields.len() && fs.iter().all(|f| fields.contains_key(&f.name))
                }
                _ => false,
            }
    })?;
    Some((p, g))
}

/// The FOL path of a declared (nominal record or named) type. An instance of
/// a generic record is `ns::Box[int]`, its arguments spelled as FOL types; the
/// record over generic parameters is the declaration's own path, `ns::Box`.
pub fn type_path(ws: &LoweredWorkspace, t: LoweredTypeId) -> Option<String> {
    if let Some((p, g)) = generic_record(ws, t) {
        let base = decl_path(p, &g.decl)?;
        let table = ws.type_table();
        return match table.record_instance_args(t) {
            Some(args) if !args.iter().any(|a| types::has_generic(table, *a)) => {
                let shown: Vec<String> = args.iter().map(|a| table.render_type(*a)).collect();
                Some(format!("{base}[{}]", shown.join(", ")))
            }
            _ => Some(base),
        };
    }
    let (root, target) = match ws.type_table().get(t)? {
        fol_lower::LoweredType::Owned { inner }
        | fol_lower::LoweredType::Borrowed { inner, .. } => return type_path(ws, *inner),
        fol_lower::LoweredType::Named {
            package, symbol, ..
        } => {
            let p = ws.package(package)?;
            return decl_path(p, p.type_decls.get(symbol)?);
        }
        fol_lower::LoweredType::Record {
            nominal: Some(n), ..
        } => (fol_lower::split_nominal(n).map(|(r, ..)| r.to_string()), t),
        fol_lower::LoweredType::Entry { nominal, .. } => (
            nominal
                .as_deref()
                .and_then(fol_lower::split_nominal)
                .map(|(r, ..)| r.to_string()),
            t,
        ),
        _ => return None,
    };
    let table = ws.type_table();
    let args = table
        .record_instance_args(target)
        .filter(|args| !args.iter().any(|a| types::has_generic(table, *a)))
        .map(|args| {
            let shown: Vec<String> = args.iter().map(|a| table.render_type(*a)).collect();
            format!("[{}]", shown.join(", "))
        })
        .unwrap_or_default();
    let mut fallback = None;
    for p in ws.packages() {
        for d in p.type_decls.values().filter(|d| d.runtime_type == target) {
            if root.as_deref() == Some(p.identity.canonical_root.as_str()) {
                return decl_path(p, d).map(|path| path + &args);
            }
            fallback = fallback.or_else(|| decl_path(p, d));
        }
    }
    fallback.map(|path| path + &args)
}

/// Reflects `routine` at `path`; with `supplied_for`, as the required routine
/// of that type which the routine, a standard's default body, supplies: the
/// definition takes the type's value first.
#[allow(clippy::too_many_arguments)]
fn reflect_routine(
    e: &mut crate::engine::Engine,
    ws: &LoweredWorkspace,
    opts: &ReflectOptions,
    st: &mut ReflectState,
    pkg: &fol_lower::LoweredPackage,
    routine: &LoweredRoutine,
    path: &str,
    supplied_for: Option<LoweredTypeId>,
) -> Result<ReflectedFn, ReflectError> {
    if let Some(f) = st.fns.get(path) {
        return Ok(f.clone());
    }
    if st.shared_paths.contains(path) {
        return Err(ReflectError::new(
            path,
            "name",
            "another file of the package has a routine of this name, and a proof cannot tell them apart; rename one",
        ));
    }
    if !st.in_progress.insert(path.to_string()) {
        return Err(ReflectError::new(
            path,
            "recursive call",
            "a recursive routine is not reflectable; write the recursion as a `loop`",
        ));
    }
    let mut callees = Vec::new();
    let self_measured = opts.fn_measures.contains_key(path);
    for ins in routine.instructions.iter() {
        let maybe_callee = match &ins.kind {
            LoweredInstrKind::Call { callee, .. } => Some(*callee),
            LoweredInstrKind::RoutineRef { routine: callee }
            | LoweredInstrKind::ClosureRef {
                routine: callee, ..
            } => Some(*callee),
            _ => None,
        };
        if let Some(callee) = maybe_callee {
            if callee == routine.id && self_measured {
                continue;
            }
            if !callees.contains(&callee) {
                callees.push(callee);
            }
        }
    }
    let mut result = Ok(());
    let mut cpaths = Vec::new();
    for c in callees {
        let (cp, cr) = match find_routine(ws, c) {
            Some(x) => x,
            None => {
                result = Err(ReflectError::new(
                    path,
                    "call",
                    "the callee is not in the workspace",
                ));
                break;
            }
        };
        let cpath = match full_routine_path(ws, cp, cr) {
            Some(p) => p,
            None => {
                result = Err(ReflectError::new(
                    path,
                    "call",
                    format!("the callee `{}` has no source path", cr.name),
                ));
                break;
            }
        };
        if let Err(err) = reflect_routine(e, ws, opts, st, cp, cr, &cpath, None) {
            result = Err(ReflectError::new(
                path,
                format!("call of `{cpath}`"),
                format!("the callee is not reflectable: {}", err.message),
            ));
            break;
        }
        cpaths.push(cpath);
    }
    let out = result
        .and_then(|_| translate::translate(e, ws, opts, st, pkg, routine, path, supplied_for));
    st.in_progress.remove(path);
    let mut f = out?;
    if supplied_for.is_none() {
        f.instance_of = link_instance(e, ws, opts, st, routine, &f);
    }
    st.fns.insert(path.to_string(), f.clone());
    st.callees.insert(path.to_string(), cpaths);
    Ok(f)
}

/// The routine with id `id`, an ordinary one or a generic one.
fn find_routine(
    ws: &LoweredWorkspace,
    id: LoweredRoutineId,
) -> Option<(&fol_lower::LoweredPackage, &LoweredRoutine)> {
    ws.packages().find_map(|p| {
        p.routine_decls
            .get(&id)
            .or_else(|| p.generic_routines.get(&id))
            .map(|r| (p, r))
    })
}

/// The generic routine the monomorphized instance `r` was made from.
fn template_of<'w>(
    ws: &'w LoweredWorkspace,
    r: &LoweredRoutine,
) -> Option<(&'w fol_lower::LoweredPackage, &'w LoweredRoutine)> {
    let sym = r.symbol_id?;
    ws.packages().find_map(|p| {
        p.generic_routines
            .values()
            .find(|g| g.symbol_id == Some(sym) && g.name == r.name && g.id != r.id)
            .map(|g| (p, g))
    })
}

/// For the instance `f` of a generic receiver routine, `Box[int]::m`: reflects
/// the generic `Box::m` and declares `Box[int]::m.generic`, that the instance
/// is the generic routine at the instance's type arguments, which the kernel
/// checks by definitional equality. `None` when either side is missing.
fn link_instance(
    e: &mut crate::engine::Engine,
    ws: &LoweredWorkspace,
    opts: &ReflectOptions,
    st: &mut ReflectState,
    routine: &LoweredRoutine,
    f: &ReflectedFn,
) -> Option<(NameId, Vec<fol_kernel::ExprId>)> {
    let receiver = routine.receiver_type?;
    if !f.type_params.is_empty() || generic_record(ws, receiver).is_none() {
        return None;
    }
    let (tp, tr) = template_of(ws, routine)?;
    let tpath = full_routine_path(ws, tp, tr)?;
    let g = reflect_routine(e, ws, opts, st, tp, tr, &tpath, None).ok()?;
    let args = types::instance_args(e, ws, st, &f.fol_name, receiver).ok()?;
    if args.len() != g.type_params.len() {
        return None;
    }
    let ty = e.find(f.kernel)?.ty;
    let (xs, out) = e.open_pis(ty, f.params.len(), &[]).ok()?;
    let lhs = {
        let c = e.cnst(f.kernel, &[]);
        e.app(c, &xs)
    };
    let rhs = {
        let c = e.cnst(g.kernel, &[]);
        let c = e.app(c, &args);
        e.app(c, &xs)
    };
    let one = e.k.store.level_of_u64(1);
    let eq = {
        let n = e.k.store.name("Eq");
        let c = e.k.store.mk_const(n, &[one]);
        e.app(c, &[out, lhs, rhs])
    };
    let refl = {
        let n = e.k.store.name("Eq.refl");
        let c = e.k.store.mk_const(n, &[one]);
        e.app(c, &[out, lhs])
    };
    let decl = fol_kernel::Declaration::Theorem {
        name: e.k.store.name_append(f.kernel, "generic"),
        level_params: Vec::new(),
        ty: e.k.store.mk_pi_fvars(&xs, eq),
        value: e.k.store.mk_lambda_fvars(&xs, refl),
    };
    e.add_decl(
        decl,
        crate::engine::kernel_limits(crate::engine::DEFAULT_FUEL),
    )
    .ok()?;
    Some((g.kernel, args))
}
