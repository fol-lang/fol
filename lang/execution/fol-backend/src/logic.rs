//! Typed Rust for a package's relation table, emitted as
//! `crate::packages::<pkg>::fol_logic`.
//!
//! - `facts_<R>()`: a `con` relation's tuples, built once in the cell of the
//!   `con` global, which every load of the global reads too.
//! - `component_<C>(params)`: one function per component of rule sets. It
//!   evaluates every clause plan of the component as nested loops over
//!   `fol_runtime::logic` (scan, indexed join, filter, assignment, antijoin)
//!   and, for a recursive component, a semi-naive loop over `Recursive`
//!   relations. A component without relation parameters is cached in a
//!   `OnceLock`; one with parameters runs per call. A clause call of a `fun`
//!   runs under `fol_runtime::logic::attempt`, so a call that breaks is
//!   undefined, like overflowing clause arithmetic, and so is a `nil` of a
//!   `fun` returning `opt[T]`.
//! - `relation_<R>(params)`: one rule set's answers, what a query reads.
//!
//! A relation of a dependency reads the dependency's `facts_<R>()` or
//! `relation_<R>()`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use fol_logic::plan::{full_mask, ClausePlan, Mask, Op, Version};
use fol_logic::{
    ArithOp, CheckedProgram, Clause, CmpOp, ColumnType, Compare, Expr, Goal, IntType, Literal,
    RelId, RelationKind, Term, Value,
};
use fol_lower::{
    LoweredGlobal, LoweredGlobalInit, LoweredLogic, LoweredLogicStratum, LoweredWorkspace,
};
use fol_resolver::PackageIdentity;

use crate::{mangle_package_module_name, BackendError, BackendErrorKind, BackendResult};

/// The module name the relation table is emitted under.
pub const LOGIC_MODULE: &str = "fol_logic";

const STR: &str = "fol_runtime::memo::FolStr";
const REL: &str = "fol_runtime::logic::Relation";
/// Runs a clause call; `None` when the call breaks.
const ATTEMPT: &str = "fol_runtime::logic::attempt";
/// The `opt[T]` an `opt`-returning clause call returns.
const OPTION: &str = "fol_runtime::shell::FolOption";

fn invalid(message: impl Into<String>) -> BackendError {
    BackendError::new(BackendErrorKind::InvalidInput, message)
}

/// The path of the module holding a package's relation table.
pub fn logic_module_path(package: &PackageIdentity) -> String {
    format!(
        "crate::packages::{}::{LOGIC_MODULE}",
        mangle_package_module_name(package)
    )
}

/// The `con` global a fact base is declared as: the immutable relation global
/// with the fact base's name, in its namespace.
pub(crate) fn facts_global<'w>(
    workspace: &'w LoweredWorkspace,
    package: &PackageIdentity,
    logic: &LoweredLogic,
    relation: RelId,
) -> Option<&'w LoweredGlobal> {
    let lowered = workspace.package(package)?;
    let name = &logic.program.program().relation(relation).name;
    let namespace = logic.namespaces.get(relation.index())?;
    lowered.global_decls.values().find(|global| {
        !global.mutable
            && global.name == *name
            && matches!(global.initializer, Some(LoweredGlobalInit::Relation { .. }))
            && lowered.source_units.iter().any(|unit| {
                unit.source_unit_id == global.source_unit_id && unit.namespace == *namespace
            })
    })
}

/// The fact base of its package's relation table that a `con` global holds,
/// whose `facts_<R>()` is then the global's one copy.
pub fn global_facts(
    workspace: &LoweredWorkspace,
    package: &PackageIdentity,
    global: &LoweredGlobal,
) -> Option<RelId> {
    let logic = workspace.package(package)?.logic.as_ref()?;
    let program = logic.program.program();
    program.ids().find(|relation| {
        matches!(program.relation(*relation).kind, RelationKind::Facts(_))
            && facts_global(workspace, package, logic, *relation)
                .is_some_and(|found| found.id == global.id)
    })
}

/// The stratum computing `relation`.
pub fn stratum_of(logic: &LoweredLogic, relation: RelId) -> Option<&LoweredLogicStratum> {
    logic
        .strata
        .iter()
        .find(|stratum| stratum.relations.contains(&relation))
}

pub fn int_type(ty: IntType) -> &'static str {
    match ty {
        IntType::I8 => "i8",
        IntType::I16 => "i16",
        IntType::I32 => "i32",
        IntType::I64 => "i64",
        IntType::I128 => "i128",
        IntType::U8 => "u8",
        IntType::U16 => "u16",
        IntType::U32 => "u32",
        IntType::U64 => "u64",
    }
}

pub fn column_type(ty: ColumnType) -> &'static str {
    match ty {
        ColumnType::Int(int) => int_type(int),
        ColumnType::Bol => "bool",
        ColumnType::Chr => "char",
        ColumnType::Str => STR,
    }
}

/// The element type a relation stores: the column for one, a tuple otherwise.
fn tuple_type(columns: &[ColumnType]) -> String {
    match columns {
        [single] => column_type(*single).to_string(),
        _ => format!(
            "({})",
            columns
                .iter()
                .map(|column| format!("{},", column_type(*column)))
                .collect::<String>()
        ),
    }
}

fn relation_type(columns: &[ColumnType]) -> String {
    format!("{REL}<{}>", tuple_type(columns))
}

/// A Rust tuple expression of `values`, matching [`tuple_type`].
fn tuple_expr(values: &[String]) -> String {
    match values {
        [single] => single.clone(),
        _ => format!(
            "({})",
            values
                .iter()
                .map(|value| format!("{value},"))
                .collect::<String>()
        ),
    }
}

/// An owned Rust value for an IR constant.
fn value_expr(value: &Value, ty: Option<ColumnType>) -> String {
    match value {
        Value::Bol(value) => value.to_string(),
        Value::Chr(value) => format!("{value:?}"),
        Value::Str(text) => format!("{STR}::from({:?})", &**text),
        Value::Int(number) => match ty {
            Some(ColumnType::Int(int)) => format!("({number}_{})", int_type(int)),
            _ => format!("({number})"),
        },
    }
}

/// A component's relation parameters, shared positionally by its members.
fn component_params(checked: &CheckedProgram, stratum: &LoweredLogicStratum) -> Vec<RelId> {
    stratum
        .relations
        .first()
        .map(|first| checked.program().relation(*first).params().to_vec())
        .unwrap_or_default()
}

fn param_list(checked: &CheckedProgram, params: &[RelId]) -> String {
    params
        .iter()
        .enumerate()
        .map(|(slot, param)| {
            format!(
                "p{slot}: &{}",
                relation_type(&checked.program().relation(*param).column_types())
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// One `fol_logic.rs` per package with a relation table, plus the `pub mod`
/// line its package module merges in.
pub fn emit_logic_modules(
    workspace: &LoweredWorkspace,
) -> BackendResult<Vec<crate::EmittedRustFile>> {
    let mut files = Vec::new();
    for package in workspace.packages() {
        let Some(logic) = &package.logic else {
            continue;
        };
        let module = mangle_package_module_name(&package.identity);
        files.push(crate::EmittedRustFile {
            path: format!("src/packages/{module}/{LOGIC_MODULE}.rs"),
            module_name: LOGIC_MODULE.to_string(),
            contents: render_logic_module(workspace, &package.identity, logic)?,
        });
        files.push(crate::EmittedRustFile {
            path: format!("src/packages/{module}/mod.rs"),
            module_name: module,
            contents: format!("pub mod {LOGIC_MODULE};\n"),
        });
    }
    Ok(files)
}

/// The relation table of one package.
pub fn render_logic_module(
    workspace: &LoweredWorkspace,
    package: &PackageIdentity,
    logic: &LoweredLogic,
) -> BackendResult<String> {
    let checked = &logic.program;
    let program = checked.program();
    let mut out = String::from(
        "#![allow(unused, non_snake_case, clippy::all)]\n\
         //! The package's `log` rule sets, evaluated by typed clause plans.\n\n\
         use fol_runtime::logic::{arith, Index, Recursive, RecursiveIndex, Relation};\n\n",
    );
    for (index, relation) in program.relations.iter().enumerate() {
        let RelationKind::Facts(tuples) = &relation.kind else {
            continue;
        };
        let columns = relation.column_types();
        let ty = relation_type(&columns);
        let (cell, declaration) = match facts_global(workspace, package, logic, RelId(index as u32))
        {
            Some(global) => (
                crate::instructions::render_global_path(Some(workspace), package, global)?,
                String::new(),
            ),
            None => (
                "CELL".to_string(),
                format!(
                    "    static CELL: std::sync::OnceLock<{ty}> = std::sync::OnceLock::new();\n"
                ),
            ),
        };
        let rendered = tuples
            .iter()
            .map(|tuple| {
                tuple_expr(
                    &tuple
                        .iter()
                        .zip(&columns)
                        .map(|(value, column)| value_expr(value, Some(*column)))
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            out,
            "/// `{}`, a fact base.\npub(crate) fn facts_{index}() -> &'static {ty} {{\n{declaration}    {cell}.get_or_init(|| Relation::from_iter([{rendered}]))\n}}\n",
            relation.name
        );
    }
    for stratum in &logic.strata {
        out.push_str(&render_component(workspace, package, logic, stratum)?);
    }
    Ok(out)
}

fn render_component(
    workspace: &LoweredWorkspace,
    package: &PackageIdentity,
    logic: &LoweredLogic,
    stratum: &LoweredLogicStratum,
) -> BackendResult<String> {
    let checked = &logic.program;
    let program = checked.program();
    let params = component_params(checked, stratum);
    let index = stratum.component;
    let members = &stratum.relations;
    let output = format!(
        "({})",
        members
            .iter()
            .map(|member| format!(
                "{},",
                relation_type(&program.relation(*member).column_types())
            ))
            .collect::<String>()
    );
    let names = members
        .iter()
        .map(|member| program.relation(*member).name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let mut emitter = ComponentEmitter {
        workspace,
        package,
        logic,
        stratum,
        prologue: String::new(),
        sources: BTreeMap::new(),
        indexes: BTreeMap::new(),
        recursive_indexes: BTreeMap::new(),
        instances: BTreeMap::new(),
        strings: BTreeMap::new(),
    };
    let mut initial = String::new();
    let mut rounds = String::new();
    for plan in &stratum.plans {
        let code = emitter.clause(plan, if plan.delta.is_some() { 2 } else { 1 })?;
        if plan.delta.is_some() {
            rounds.push_str(&code);
        } else {
            initial.push_str(&code);
        }
    }
    let mut body = emitter.prologue.clone();
    for member in members {
        let ty = program.relation(*member).column_types();
        if stratum.recursive {
            let _ = writeln!(
                body,
                "    let mut rec_{}: Recursive<{}> = Recursive::new();",
                member.0,
                tuple_type(&ty)
            );
        } else {
            let _ = writeln!(
                body,
                "    let mut out_{}: {} = Relation::new();",
                member.0,
                relation_type(&ty)
            );
        }
    }
    for ((member, mask), name) in &emitter.recursive_indexes {
        let columns = program.relation(*member).column_types();
        let _ = writeln!(
            body,
            "    let mut {name}: RecursiveIndex<{}, {}> = RecursiveIndex::new({});",
            key_type(&columns, *mask),
            tuple_type(&columns),
            key_fn(&columns, *mask)
        );
    }
    body.push_str(&initial);
    let result = if stratum.recursive {
        let advance = members
            .iter()
            .map(|member| format!("rec_{}.advance()", member.0))
            .collect::<Vec<_>>()
            .join(" | ");
        let _ = writeln!(body, "    while {advance} {{");
        for ((member, _), name) in &emitter.recursive_indexes {
            let _ = writeln!(body, "        {name}.track(&rec_{});", member.0);
        }
        body.push_str(&rounds);
        body.push_str("    }\n");
        members
            .iter()
            .map(|member| format!("rec_{}.complete(),", member.0))
            .collect::<String>()
    } else {
        members
            .iter()
            .map(|member| format!("out_{},", member.0))
            .collect::<String>()
    };
    let _ = writeln!(body, "    ({result})");

    let mut out = String::new();
    let signature = param_list(checked, &params);
    if stratum.cached {
        let _ = writeln!(
            out,
            "/// Component {index} (stratum {}): {names}. Computed once per process.\nfn component_{index}() -> &'static {output} {{\n    static CELL: std::sync::OnceLock<{output}> = std::sync::OnceLock::new();\n    CELL.get_or_init(compute_component_{index})\n}}\n\nfn compute_component_{index}() -> {output} {{\n{body}}}\n",
            stratum.stratum
        );
    } else {
        let _ = writeln!(
            out,
            "/// Component {index} (stratum {}): {names}. Computed per call.\nfn component_{index}({signature}) -> {output} {{\n{body}}}\n",
            stratum.stratum
        );
    }
    let args = (0..params.len())
        .map(|slot| format!("p{slot}"))
        .collect::<Vec<_>>()
        .join(", ");
    for (position, member) in members.iter().enumerate() {
        let relation = program.relation(*member);
        let ty = relation_type(&relation.column_types());
        if stratum.cached {
            let _ = writeln!(
                out,
                "/// The answers of `{}`.\npub(crate) fn relation_{}() -> &'static {ty} {{\n    &component_{index}().{position}\n}}\n",
                relation.name, member.0
            );
        } else {
            let _ = writeln!(
                out,
                "/// The answers of `{}` for these relation arguments.\npub(crate) fn relation_{}({signature}) -> {ty} {{\n    component_{index}({args}).{position}\n}}\n",
                relation.name, member.0
            );
        }
    }
    Ok(out)
}

fn key_columns(arity: usize, mask: Mask) -> Vec<usize> {
    (0..arity)
        .filter(|column| mask & (1 << column) != 0)
        .collect()
}

fn key_type(columns: &[ColumnType], mask: Mask) -> String {
    let keyed = key_columns(columns.len(), mask)
        .into_iter()
        .map(|column| columns[column])
        .collect::<Vec<_>>();
    tuple_type(&keyed)
}

/// A non-capturing closure projecting a tuple onto the masked columns.
fn key_fn(columns: &[ColumnType], mask: Mask) -> String {
    let fields = key_columns(columns.len(), mask)
        .into_iter()
        .map(|column| {
            if columns.len() == 1 {
                "Clone::clone(t)".to_string()
            } else {
                format!("Clone::clone(&t.{column})")
            }
        })
        .collect::<Vec<_>>();
    format!("|t: &{}| {}", tuple_type(columns), tuple_expr(&fields))
}

/// Where a goal reads its tuples from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    /// Relation parameter `slot` of the component.
    Param(usize),
    Facts(RelId),
    /// A relation of a dependency, from the dependency's table.
    Import(RelId),
    /// A rule set without relation parameters, from its cached component.
    Cached(RelId),
    /// A rule set in another component, instantiated with these sources.
    Instance(RelId, Vec<Source>),
    /// A member of this (recursive) component.
    Member(RelId),
}

struct ComponentEmitter<'a> {
    workspace: &'a LoweredWorkspace,
    package: &'a PackageIdentity,
    logic: &'a LoweredLogic,
    stratum: &'a LoweredLogicStratum,
    prologue: String,
    /// Finished sources, bound to `src_<n>: &Relation<T>`.
    sources: BTreeMap<Source, String>,
    /// `Index` over a finished source, by source name and mask.
    indexes: BTreeMap<(String, Mask), String>,
    /// `RecursiveIndex` over a member, by member and mask.
    recursive_indexes: BTreeMap<(RelId, Mask), String>,
    /// Component calls of instantiated rule sets, by component and arguments.
    instances: BTreeMap<(usize, Vec<String>), String>,
    /// Hoisted string constants.
    strings: BTreeMap<String, String>,
}

/// A rendered clause expression: a reference `&T`, or an `Option<T>` that is
/// `None` when the expression is undefined.
enum Emitted {
    Ref(String),
    Opt(String),
}

impl Emitted {
    fn is_opt(&self) -> bool {
        matches!(self, Self::Opt(_))
    }

    fn owned(&self) -> String {
        match self {
            Self::Ref(text) => format!("Clone::clone({text})"),
            Self::Opt(text) => text.clone(),
        }
    }

    fn reference(&self) -> String {
        match self {
            Self::Ref(text) => text.clone(),
            Self::Opt(text) => format!("&({text})"),
        }
    }

    fn optional(&self) -> String {
        match self {
            Self::Ref(text) => format!("Some(Clone::clone({text}))"),
            Self::Opt(text) => text.clone(),
        }
    }
}

impl<'a> ComponentEmitter<'a> {
    fn checked(&self) -> &'a CheckedProgram {
        &self.logic.program
    }

    fn is_member(&self, relation: RelId) -> bool {
        self.stratum.recursive && self.stratum.relations.contains(&relation)
    }

    /// The source a relation (as a goal, or as a relation argument) reads.
    fn source_of(
        &self,
        owner: RelId,
        relation: RelId,
        rel_args: &[RelId],
    ) -> BackendResult<Source> {
        let program = self.checked().program();
        if self.is_member(relation) {
            return Ok(Source::Member(relation));
        }
        match &program.relation(relation).kind {
            RelationKind::Facts(_) => Ok(Source::Facts(relation)),
            RelationKind::Import => Ok(Source::Import(relation)),
            RelationKind::Param { .. } => program
                .relation(owner)
                .params()
                .iter()
                .position(|param| *param == relation)
                .map(Source::Param)
                .ok_or_else(|| invalid("a goal reads a relation parameter of another rule set")),
            RelationKind::Rules(rules) if rules.params.is_empty() => Ok(Source::Cached(relation)),
            RelationKind::Rules(_) => {
                let args = rel_args
                    .iter()
                    .map(|arg| self.source_of(owner, *arg, &[]))
                    .collect::<BackendResult<Vec<_>>>()?;
                Ok(Source::Instance(relation, args))
            }
        }
    }

    /// The name of a finished source's `&Relation<T>` binding.
    fn source_name(&mut self, source: &Source) -> BackendResult<String> {
        if let Some(name) = self.sources.get(source) {
            return Ok(name.clone());
        }
        let expr = match source {
            Source::Param(slot) => format!("p{slot}"),
            Source::Facts(relation) => format!("facts_{}()", relation.0),
            Source::Import(relation) => {
                let import =
                    self.logic.imports.get(relation).ok_or_else(|| {
                        invalid("an imported relation names no dependency relation")
                    })?;
                format!(
                    "{}::{}_{}()",
                    logic_module_path(&import.package),
                    if import.rules { "relation" } else { "facts" },
                    import.relation.0
                )
            }
            Source::Cached(relation) => format!("relation_{}()", relation.0),
            Source::Instance(relation, args) => {
                let component = self
                    .checked()
                    .component_index(*relation)
                    .ok_or_else(|| invalid("an instantiated rule set has no component"))?;
                let mut names = Vec::with_capacity(args.len());
                for arg in args {
                    names.push(self.source_name(arg)?);
                }
                let key = (component, names.clone());
                let instance = match self.instances.get(&key) {
                    Some(instance) => instance.clone(),
                    None => {
                        let instance = format!("inst_{}", self.instances.len());
                        let _ = writeln!(
                            self.prologue,
                            "    let {instance} = component_{component}({});",
                            names.join(", ")
                        );
                        self.instances.insert(key, instance.clone());
                        instance
                    }
                };
                let position = self.checked().components()[component]
                    .relations
                    .iter()
                    .position(|member| member == relation)
                    .ok_or_else(|| invalid("an instantiated rule set left its component"))?;
                format!("&{instance}.{position}")
            }
            Source::Member(_) => return Err(invalid("a recursive member has no finished source")),
        };
        let name = format!("src_{}", self.sources.len());
        let _ = writeln!(self.prologue, "    let {name} = {expr};");
        self.sources.insert(source.clone(), name.clone());
        Ok(name)
    }

    fn index_name(&mut self, source: &str, columns: &[ColumnType], mask: Mask) -> String {
        let key = (source.to_string(), mask);
        if let Some(name) = self.indexes.get(&key) {
            return name.clone();
        }
        let name = format!("ix_{}", self.indexes.len());
        let _ = writeln!(
            self.prologue,
            "    let {name}: Index<{}, {}> = Index::of({source}, {});",
            key_type(columns, mask),
            tuple_type(columns),
            key_fn(columns, mask)
        );
        self.indexes.insert(key, name.clone());
        name
    }

    fn recursive_index_name(&mut self, member: RelId, mask: Mask) -> String {
        let next = self.recursive_indexes.len();
        self.recursive_indexes
            .entry((member, mask))
            .or_insert_with(|| format!("rx_{next}"))
            .clone()
    }

    fn string_constant(&mut self, text: &str) -> String {
        if let Some(name) = self.strings.get(text) {
            return name.clone();
        }
        let name = format!("s_{}", self.strings.len());
        let _ = writeln!(
            self.prologue,
            "    let {name}: {STR} = {STR}::from({text:?});"
        );
        self.strings.insert(text.to_string(), name.clone());
        name
    }

    /// A reference to a constant of column type `ty`.
    fn constant(&mut self, value: &Value, ty: Option<ColumnType>) -> String {
        match value {
            Value::Str(text) => format!("&{}", self.string_constant(text)),
            other => format!("&{}", value_expr(other, ty)),
        }
    }

    /// One clause plan as nested blocks ending in the head insertion.
    fn clause(&mut self, plan: &ClausePlan, depth: usize) -> BackendResult<String> {
        let program = self.checked().program();
        let rules = program
            .relation(plan.relation)
            .rules()
            .ok_or_else(|| invalid("a clause plan names a relation that is not a rule set"))?;
        let clause: &Clause = &rules.clauses[plan.clause];
        let mut code = String::new();
        let mut depth = depth;
        let mut bound = vec![false; clause.vars.len()];
        let mut rows = 0usize;
        let indent = |depth: usize| "    ".repeat(depth);
        let _ = writeln!(
            code,
            "{}// `{}` clause {}{}",
            indent(depth),
            program.relation(plan.relation).name,
            plan.clause,
            plan.delta
                .map(|delta| format!(", delta at literal {delta}"))
                .unwrap_or_default()
        );
        let _ = writeln!(code, "{}{{", indent(depth));
        depth += 1;
        let opened_at = depth;
        for op in &plan.ops {
            match *op {
                Op::Join {
                    literal,
                    version,
                    bound: mask,
                } => {
                    let Literal::Goal(goal) = &clause.body[literal] else {
                        return Err(invalid("a join plans a literal that is not a goal"));
                    };
                    let row = format!("t{rows}");
                    rows += 1;
                    let opens = self.join(plan.relation, goal, version, mask, &row, &mut bound)?;
                    for open in opens {
                        let _ = writeln!(code, "{}{open}", indent(depth));
                        depth += 1;
                    }
                }
                Op::Filter { literal } => {
                    let Literal::Compare(compare) = &clause.body[literal] else {
                        return Err(invalid("a filter plans a literal that is not a comparison"));
                    };
                    let test = self.compare(clause, compare)?;
                    let _ = writeln!(code, "{}if {test} {{", indent(depth));
                    depth += 1;
                }
                Op::Assign { literal, var, side } => {
                    let Literal::Compare(compare) = &clause.body[literal] else {
                        return Err(invalid(
                            "an assignment plans a literal that is not a comparison",
                        ));
                    };
                    let ty = clause.var(var).ty;
                    let value = self.expr(side.source(compare), Some(ty))?;
                    let name = format!("v{}", var.0);
                    match value {
                        Emitted::Ref(text) => {
                            let _ = writeln!(code, "{}let {name} = {text};", indent(depth));
                        }
                        Emitted::Opt(text) => {
                            let _ = writeln!(
                                code,
                                "{}if let Some({name}_own) = {text} {{",
                                indent(depth)
                            );
                            depth += 1;
                            let _ = writeln!(
                                code,
                                "{}let {name}: &{} = &{name}_own;",
                                indent(depth),
                                column_type(ty)
                            );
                        }
                    }
                    bound[var.index()] = true;
                }
                Op::Anti {
                    literal,
                    bound: mask,
                } => {
                    let Literal::Not(goal) = &clause.body[literal] else {
                        return Err(invalid(
                            "an antijoin plans a literal that is not a negation",
                        ));
                    };
                    let test = self.antijoin(plan.relation, goal, mask)?;
                    let _ = writeln!(code, "{}if {test} {{", indent(depth));
                    depth += 1;
                }
            }
        }
        let arity = program.relation(plan.relation).arity();
        let head = tuple_expr(
            &(0..arity)
                .map(|column| format!("Clone::clone(v{column})"))
                .collect::<Vec<_>>(),
        );
        let head = if arity == 0 { "()".to_string() } else { head };
        if self.stratum.recursive {
            let _ = writeln!(
                code,
                "{}rec_{}.insert({head});",
                indent(depth),
                plan.relation.0
            );
        } else {
            let _ = writeln!(
                code,
                "{}out_{}.add({head});",
                indent(depth),
                plan.relation.0
            );
        }
        while depth >= opened_at {
            depth -= 1;
            let _ = writeln!(code, "{}}}", indent(depth));
        }
        Ok(code)
    }

    /// The key or tuple a goal's masked columns form, as an owned value.
    fn goal_key(
        &mut self,
        goal: &Goal,
        columns: &[ColumnType],
        mask: Mask,
    ) -> BackendResult<String> {
        let mut values = Vec::new();
        for column in key_columns(columns.len(), mask) {
            values.push(match &goal.args[column] {
                Term::Var(var) => format!("Clone::clone(v{})", var.0),
                Term::Const(value) => value_expr(value, Some(columns[column])),
                Term::Wildcard => return Err(invalid("a wildcard column is never bound")),
            });
        }
        Ok(tuple_expr(&values))
    }

    /// The loops and tests a join opens, binding the goal's new variables.
    #[allow(clippy::too_many_arguments)]
    fn join(
        &mut self,
        owner: RelId,
        goal: &Goal,
        version: Version,
        mask: Mask,
        row: &str,
        bound: &mut [bool],
    ) -> BackendResult<Vec<String>> {
        let program = self.checked().program();
        let columns = program.relation(goal.relation).column_types();
        let arity = columns.len();
        let source = self.source_of(owner, goal.relation, &goal.rel_args)?;
        let mut opens = Vec::new();
        if mask == full_mask(arity) {
            let key = self.goal_key(goal, &columns, mask)?;
            let test = match &source {
                Source::Member(member) => match version {
                    Version::Full => format!("rec_{}.contains(&{key})", member.0),
                    Version::Old => format!("rec_{}.stable().has(&{key})", member.0),
                    Version::Delta => format!("rec_{}.recent().has(&{key})", member.0),
                },
                finished => format!("{}.has(&{key})", self.source_name(finished)?),
            };
            opens.push(format!("if {test} {{"));
            return Ok(opens);
        }
        let iter = if mask == 0 {
            match &source {
                Source::Member(member) => match version {
                    Version::Full => format!("rec_{}.full()", member.0),
                    Version::Old => format!("rec_{}.stable().iter()", member.0),
                    Version::Delta => format!("rec_{}.recent().iter()", member.0),
                },
                finished => format!("{}.iter()", self.source_name(finished)?),
            }
        } else {
            let key = self.goal_key(goal, &columns, mask)?;
            match &source {
                Source::Member(member) => {
                    let index = self.recursive_index_name(*member, mask);
                    match version {
                        Version::Full => format!("{index}.full(&{key})"),
                        Version::Old => format!("{index}.old(&{key}).iter()"),
                        Version::Delta => format!("{index}.delta(&{key}).iter()"),
                    }
                }
                finished => {
                    let name = self.source_name(finished)?;
                    let index = self.index_name(&name, &columns, mask);
                    format!("{index}.get(&{key}).iter()")
                }
            }
        };
        opens.push(format!("for {row} in {iter} {{"));
        let mut checks = Vec::new();
        for (column, arg) in goal.args.iter().enumerate() {
            let Term::Var(var) = arg else {
                continue;
            };
            if mask & (1 << column) != 0 {
                continue;
            }
            let access = if arity == 1 {
                row.to_string()
            } else {
                format!("&{row}.{column}")
            };
            if bound[var.index()] {
                checks.push(format!("{access} == v{}", var.0));
            } else {
                opens.push(format!("let v{} = {access}; {{", var.0));
                bound[var.index()] = true;
            }
        }
        if !checks.is_empty() {
            opens.push(format!("if {} {{", checks.join(" && ")));
        }
        Ok(opens)
    }

    /// The test an antijoin passes: no tuple of the finished relation
    /// matches the bound columns.
    fn antijoin(&mut self, owner: RelId, goal: &Goal, mask: Mask) -> BackendResult<String> {
        let program = self.checked().program();
        let columns = program.relation(goal.relation).column_types();
        let source = self.source_of(owner, goal.relation, &goal.rel_args)?;
        if matches!(source, Source::Member(_)) {
            return Err(invalid("negation reads a relation of its own component"));
        }
        let name = self.source_name(&source)?;
        if mask == 0 {
            return Ok(format!("{name}.is_empty()"));
        }
        let key = self.goal_key(goal, &columns, mask)?;
        if mask == full_mask(columns.len()) {
            return Ok(format!("!{name}.has(&{key})"));
        }
        let index = self.index_name(&name, &columns, mask);
        Ok(format!("!{index}.contains_key(&{key})"))
    }

    fn compare(&mut self, clause: &Clause, compare: &Compare) -> BackendResult<String> {
        let hint = expr_type(self.checked(), clause, &compare.lhs)
            .or_else(|| expr_type(self.checked(), clause, &compare.rhs));
        let lhs = self.expr(&compare.lhs, hint)?;
        let rhs = self.expr(&compare.rhs, hint)?;
        let op = cmp_symbol(compare.op);
        Ok(if lhs.is_opt() || rhs.is_opt() {
            format!(
                "(match ({}, {}) {{ (Some(l), Some(r)) => l {op} r, _ => false }})",
                lhs.optional(),
                rhs.optional()
            )
        } else {
            format!("({} {op} {})", lhs.reference(), rhs.reference())
        })
    }

    fn expr(&mut self, expr: &Expr, hint: Option<ColumnType>) -> BackendResult<Emitted> {
        Ok(match expr {
            Expr::Var(var) => Emitted::Ref(format!("v{}", var.0)),
            Expr::Const(value) => Emitted::Ref(self.constant(value, hint)),
            Expr::Neg { ty, operand } => {
                let operand = self.expr(operand, Some(ColumnType::Int(*ty)))?;
                let ty = int_type(*ty);
                Emitted::Opt(if operand.is_opt() {
                    format!("{}.and_then(arith::neg::<{ty}>)", operand.optional())
                } else {
                    format!("arith::neg::<{ty}>({})", operand.owned())
                })
            }
            Expr::Arith { op, ty, lhs, rhs } => {
                let lhs = self.expr(lhs, Some(ColumnType::Int(*ty)))?;
                let rhs = self.expr(rhs, Some(ColumnType::Int(*ty)))?;
                let function = format!("arith::{}::<{}>", arith_name(*op), int_type(*ty));
                Emitted::Opt(if lhs.is_opt() || rhs.is_opt() {
                    format!(
                        "(match ({}, {}) {{ (Some(l), Some(r)) => {function}(l, r), _ => None }})",
                        lhs.optional(),
                        rhs.optional()
                    )
                } else {
                    format!("{function}({}, {})", lhs.owned(), rhs.owned())
                })
            }
            Expr::Call { function, args } => {
                let sig = self.checked().program().function(*function).clone();
                let path = self.function_path(function.index())?;
                let nil = if sig.optional {
                    format!(".and_then({OPTION}::into_option)")
                } else {
                    String::new()
                };
                let mut emitted = Vec::with_capacity(args.len());
                for (arg, param) in args.iter().zip(&sig.params) {
                    emitted.push(self.expr(arg, Some(*param))?);
                }
                if emitted.iter().any(Emitted::is_opt) {
                    let names = (0..emitted.len())
                        .map(|index| format!("a{index}"))
                        .collect::<Vec<_>>();
                    Emitted::Opt(format!(
                        "(match ({}) {{ ({}) => {ATTEMPT}(|| {path}({})){nil}, _ => None }})",
                        emitted
                            .iter()
                            .map(|arg| format!("{},", arg.optional()))
                            .collect::<String>(),
                        names
                            .iter()
                            .map(|name| format!("Some({name}),"))
                            .collect::<String>(),
                        names.join(", ")
                    ))
                } else {
                    Emitted::Opt(format!(
                        "{ATTEMPT}(|| {path}({})){nil}",
                        emitted
                            .iter()
                            .map(Emitted::owned)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                }
            }
        })
    }

    fn function_path(&self, function: usize) -> BackendResult<String> {
        let routine = *self
            .logic
            .functions
            .get(function)
            .ok_or_else(|| invalid("a clause calls a function the table does not list"))?;
        let (package, routine) =
            crate::instructions::resolve_routine_decl(Some(self.workspace), routine)?;
        let _ = self.package;
        crate::instructions::render_routine_path(Some(self.workspace), package, routine)
    }
}

/// The column type an expression has, when its variables or calls fix it.
fn expr_type(checked: &CheckedProgram, clause: &Clause, expr: &Expr) -> Option<ColumnType> {
    match expr {
        Expr::Var(var) => Some(clause.var(*var).ty),
        Expr::Const(Value::Str(_)) => Some(ColumnType::Str),
        Expr::Const(Value::Bol(_)) => Some(ColumnType::Bol),
        Expr::Const(Value::Chr(_)) => Some(ColumnType::Chr),
        Expr::Const(Value::Int(_)) => None,
        Expr::Neg { ty, .. } | Expr::Arith { ty, .. } => Some(ColumnType::Int(*ty)),
        Expr::Call { function, .. } => Some(checked.program().function(*function).result),
    }
}

fn cmp_symbol(op: CmpOp) -> &'static str {
    op.symbol()
}

fn arith_name(op: ArithOp) -> &'static str {
    match op {
        ArithOp::Add => "add",
        ArithOp::Sub => "sub",
        ArithOp::Mul => "mul",
        ArithOp::Div => "div",
        ArithOp::Rem => "rem",
    }
}

/// The Rust expression answering a query on a rule set: the relation, then
/// `has` for a fully bound query or `select` over the free columns.
pub fn render_query(relation: &str, arity: usize, bound: &[String], free_mask: u64) -> String {
    if free_mask == 0 {
        return format!("({relation}).has(&{})", tuple_expr(bound));
    }
    let access = |column: usize| {
        if arity == 1 {
            "t".to_string()
        } else {
            format!("&t.{column}")
        }
    };
    let mut lets = String::new();
    let mut tests = Vec::new();
    let mut free = Vec::new();
    let mut next = 0usize;
    for column in 0..arity {
        if free_mask & (1 << column) != 0 {
            free.push(format!("Clone::clone({})", access(column)));
        } else {
            let _ = write!(lets, "let q{next} = {}; ", bound[next]);
            tests.push(format!("{} == &q{next}", access(column)));
            next += 1;
        }
    }
    let test = if tests.is_empty() {
        "true".to_string()
    } else {
        tests.join(" && ")
    };
    let select = format!(
        "{{ {lets}({relation}).select(|t| if {test} {{ Some({}) }} else {{ None }}) }}",
        tuple_expr(&free)
    );
    if free.len() == 1 {
        format!("{select}.into_set()")
    } else {
        select
    }
}

#[cfg(test)]
mod tests {
    use super::{render_query, tuple_type};
    use fol_logic::ColumnType;
    use std::collections::BTreeMap;

    #[test]
    fn tuples_match_the_relation_element_shape() {
        assert_eq!(tuple_type(&[ColumnType::INT]), "i64");
        assert_eq!(
            tuple_type(&[ColumnType::INT, ColumnType::Bol]),
            "(i64,bool,)"
        );
        assert_eq!(tuple_type(&[]), "()");
    }

    #[test]
    fn queries_test_bound_columns_and_project_free_ones() {
        assert_eq!(
            render_query("r", 2, &["a".into(), "b".into()], 0),
            "(r).has(&(a,b,))"
        );
        assert_eq!(
            render_query("r", 2, &["a".into()], 0b10),
            "{ let q0 = a; (r).select(|t| if &t.0 == &q0 { Some(Clone::clone(&t.1)) } else { None }) }.into_set()"
        );
        assert_eq!(
            render_query("r", 1, &[], 0b1),
            "{ (r).select(|t| if true { Some(Clone::clone(t)) } else { None }) }.into_set()"
        );
    }

    /// `reach(a, b) :- edges(a, b).` and
    /// `reach(a, b) :- edges(a, m), reach(m, b).`, with `lonely(a) :-
    /// edges(a, _), not reach(a, a).` over it.
    fn closure_logic() -> fol_lower::LoweredLogic {
        use fol_logic::{check, ProgramBuilder, Term, Value};
        let int = ColumnType::INT;
        let mut b = ProgramBuilder::new();
        let edges = b.facts(
            "edges",
            &[("a", int), ("b", int)],
            [vec![Value::int(1), Value::int(2)]],
        );
        let reach = b.rules("reach", &[("a", int), ("b", int)]);
        let mut c = b.clause(reach);
        let [x, y] = c.heads();
        c.goal(edges, [x, y]);
        b.add(c);
        let mut c = b.clause(reach);
        let [x, y] = c.heads();
        let m = c.exi("m", int);
        c.goal(edges, [x, m]);
        c.goal(reach, [m, y]);
        b.add(c);
        let lonely = b.rules("lonely", &[("a", int)]);
        let mut c = b.clause(lonely);
        let [x] = c.heads();
        c.goal(edges, [Term::Var(x), Term::Wildcard]);
        c.absent(reach, [x, x]);
        b.add(c);
        let checked = check(&b.finish()).expect("the closure checks");
        fol_lower::LoweredLogic {
            strata: (0..checked.components().len())
                .map(|component| fol_lower::LoweredLogicStratum::new(&checked, component))
                .collect(),
            namespaces: vec![String::new(); checked.program().relations.len()],
            program: checked,
            functions: Vec::new(),
            imports: BTreeMap::new(),
        }
    }

    #[test]
    fn components_emit_cached_semi_naive_loops_over_indexed_joins() {
        let workspace = crate::testing::sample_lowered_workspace();
        let identity = workspace.entry_identity().clone();
        let module = super::render_logic_module(&workspace, &identity, &closure_logic())
            .expect("the closure renders");
        for expected in [
            "pub(crate) fn facts_0() -> &'static fol_runtime::logic::Relation<(i64,i64,)>",
            "let mut rec_1: Recursive<(i64,i64,)> = Recursive::new();",
            "Index::of(src_0, |t: &(i64,i64,)| Clone::clone(&t.1))",
            "while rec_1.advance() {",
            "for t0 in rec_1.recent().iter() {",
            "for t1 in ix_0.get(&Clone::clone(v2)).iter() {",
            "rec_1.insert((Clone::clone(v0),Clone::clone(v1),));",
            "static CELL: std::sync::OnceLock",
            "pub(crate) fn relation_1() -> &'static",
            "if !src_1.has(&(Clone::clone(v0),Clone::clone(v0),)) {",
        ] {
            assert!(
                module.contains(expected),
                "missing `{expected}` in:\n{module}"
            );
        }
    }
}
