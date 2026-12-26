//! The one lowering of checked `log` clauses into the rule IR, followed by
//! `fol_logic::check` and the mapping of its findings back to source spans.
//!
//! Lowering normalizes the surface the IR does not carry: `or` becomes one
//! clause per disjunct, `not` is pushed through `and`/`or` onto goals and
//! comparisons, `not` of a comparison becomes the complementary comparison,
//! an expression goal argument becomes a fresh variable plus `==`, and `con`
//! relations become fact bases evaluated here, at compile time. The
//! alternatives of a labelled clause that `or` splits are labelled
//! `<label>_1`, `<label>_2`, ... in source order.

use std::collections::{BTreeMap, BTreeSet};

use fol_logic::error::{InventionSite, UnsafeSite};
use fol_logic::{
    ArithOp, CheckError, Clause, CmpOp, Column, ColumnType, Compare, Expr, FunId, FunctionSig,
    Goal, IntType, Literal, Program, RelId, Relation, RelationKind, Rules, Term, Tuple, Value, Var,
    VarId,
};
use fol_parser::ast::{
    AstNode, BinaryOperator, CallSurface, Literal as AstLiteral, ParsedSourceUnitKind, Quantifier,
    SyntaxOrigin, UnaryOperator,
};
use fol_resolver::{ReferenceKind, ResolvedProgram, SourceUnitId, SymbolId, SymbolKind};

use crate::exprs::helpers::{apparent_type_id, node_origin, strip_comments};
use crate::exprs::logic::{call_origin, located, relation_call, relation_name};
use crate::logic::{
    column_type, ImportedRelation, LogParam, LogSignature, LogicTarget, TypedLogic,
};
use crate::{CheckedType, TypecheckError, TypecheckErrorKind, TypedProgram};

/// The most alternatives one surface clause may expand into.
const MAX_ALTERNATIVES: usize = 1024;

/// Lowers every exec `log` and file-scope relation constant of the program,
/// checks the rule IR, and stores it.
pub(crate) fn check_logicals(typed: &mut TypedProgram) -> Vec<TypecheckError> {
    let resolved = typed.shared_resolved();
    let logs = collect_logs(typed, &resolved);
    let mut lowering = Lowering::new(typed, &resolved);
    if logs.is_empty() && lowering.unread_relation_constants().is_empty() {
        return Vec::new();
    }
    let mut errors = Vec::new();
    for log in &logs {
        lowering.declare(log);
    }
    for log in &logs {
        lowering.declare_params(log);
    }
    for log in &logs {
        if let Err(error) = lowering.lower_log(log) {
            errors.push(error);
        }
    }
    if !errors.is_empty() {
        return errors;
    }
    lowering.declare_fact_bases();
    let Lowering {
        program,
        relation_symbols,
        functions,
        sources,
        imports,
        ..
    } = lowering;
    if program.relations.is_empty() {
        return Vec::new();
    }
    match fol_logic::check(&program) {
        Ok(checked) => {
            typed.set_logic(TypedLogic::new(
                checked,
                relation_symbols,
                functions,
                imports,
            ));
            Vec::new()
        }
        Err(found) => found
            .errors()
            .iter()
            .map(|error| check_error(error, &sources))
            .collect(),
    }
}

struct LogItem<'a> {
    symbol: SymbolId,
    signature: LogSignature,
    source_unit: SourceUnitId,
    clauses: &'a [fol_parser::ast::LogClause],
}

fn collect_logs<'a>(typed: &TypedProgram, resolved: &'a ResolvedProgram) -> Vec<LogItem<'a>> {
    let mut logs = Vec::new();
    for (index, unit) in resolved.syntax().source_units.iter().enumerate() {
        if unit.kind == ParsedSourceUnitKind::Build {
            continue;
        }
        for item in &unit.items {
            let node = strip_comments(&item.node);
            if node.is_erased_declaration() {
                continue;
            }
            let AstNode::LogDecl {
                name,
                syntax_id,
                params,
                clauses,
                ..
            } = node
            else {
                continue;
            };
            let source_unit = SourceUnitId(index);
            let Ok(symbol) = crate::decls::find_routine_symbol_id(
                resolved,
                source_unit,
                name,
                *syntax_id,
                None,
                params,
            ) else {
                continue;
            };
            let Some(signature) = typed.log_signature(symbol).cloned() else {
                continue;
            };
            logs.push(LogItem {
                symbol,
                signature,
                source_unit,
                clauses,
            });
        }
    }
    logs
}

/// Where each part of one IR clause came from.
#[derive(Default)]
struct ClauseSource {
    clause: Option<SyntaxOrigin>,
    vars: Vec<Option<SyntaxOrigin>>,
    literals: Vec<Option<SyntaxOrigin>>,
}

struct Lowering<'a> {
    typed: &'a TypedProgram,
    resolved: &'a ResolvedProgram,
    program: Program,
    relation_symbols: Vec<SymbolId>,
    relation_of: BTreeMap<SymbolId, RelId>,
    functions: Vec<SymbolId>,
    function_of: BTreeMap<SymbolId, FunId>,
    globals: BTreeMap<SymbolId, &'a AstNode>,
    sources: BTreeMap<(RelId, usize), ClauseSource>,
    imports: BTreeMap<RelId, ImportedRelation>,
}

/// One alternative of a clause after `or` is distributed: its `exi` binders
/// and its goals and comparisons, each possibly negated.
#[derive(Clone, Default)]
struct Conjunction<'a> {
    binders: Vec<(SymbolId, String, Option<SyntaxOrigin>)>,
    atoms: Vec<(&'a AstNode, bool)>,
}

/// The variables of one clause under construction.
struct ClauseVars {
    vars: Vec<Var>,
    origins: Vec<Option<SyntaxOrigin>>,
    of_symbol: BTreeMap<SymbolId, VarId>,
    /// `exi` binders of this alternative that are not allocated yet.
    pending: BTreeMap<SymbolId, (String, Option<SyntaxOrigin>)>,
}

impl ClauseVars {
    fn push(
        &mut self,
        name: Option<String>,
        ty: ColumnType,
        origin: Option<SyntaxOrigin>,
    ) -> VarId {
        let id = VarId(self.vars.len() as u32);
        self.vars.push(Var { name, ty });
        self.origins.push(origin);
        id
    }
}

impl<'a> Lowering<'a> {
    fn new(typed: &'a TypedProgram, resolved: &'a ResolvedProgram) -> Self {
        // A file-scope binding's symbol carries the origin of its name token.
        let mut by_origin = BTreeMap::new();
        for unit in &resolved.syntax().source_units {
            for item in &unit.items {
                let AstNode::VarDecl {
                    value: Some(value),
                    syntax_id: Some(syntax_id),
                    ..
                } = strip_comments(&item.node)
                else {
                    continue;
                };
                if let Some(origin) = resolved.syntax_index().origin(*syntax_id) {
                    by_origin.insert(
                        (origin.file.clone(), origin.line, origin.column),
                        value.as_ref(),
                    );
                }
            }
        }
        let mut globals = BTreeMap::new();
        for (symbol_id, symbol) in resolved.symbols.iter_with_ids() {
            if symbol.kind != SymbolKind::ValueBinding || symbol.mounted_from.is_some() {
                continue;
            }
            let Some(origin) = &symbol.origin else {
                continue;
            };
            if let Some(value) = by_origin.get(&(origin.file.clone(), origin.line, origin.column)) {
                globals.insert(symbol_id, *value);
            }
        }
        Self {
            typed,
            resolved,
            program: Program::default(),
            relation_symbols: Vec::new(),
            relation_of: BTreeMap::new(),
            functions: Vec::new(),
            function_of: BTreeMap::new(),
            globals,
            sources: BTreeMap::new(),
            imports: BTreeMap::new(),
        }
    }

    /// Every file-scope relation no clause reads yet.
    fn unread_relation_constants(&self) -> Vec<(SymbolId, &'a AstNode)> {
        self.globals
            .iter()
            .filter(|(symbol, _)| !self.relation_of.contains_key(symbol))
            .filter(|(symbol, _)| {
                self.typed
                    .typed_symbol(**symbol)
                    .and_then(|symbol| symbol.declared_type)
                    .and_then(|type_id| crate::exprs::logic::relation_columns(self.typed, type_id))
                    .is_some()
            })
            .map(|(symbol, value)| (*symbol, *value))
            .collect()
    }

    /// Every file-scope relation of constants no clause reads, as a fact base
    /// the table holds for queries, theorems, and dependent packages.
    fn declare_fact_bases(&mut self) {
        for (symbol, value) in self.unread_relation_constants() {
            let _ = self.facts(symbol, value);
        }
    }

    fn push_relation(&mut self, symbol: SymbolId, relation: Relation) -> RelId {
        let id = RelId(self.program.relations.len() as u32);
        self.program.relations.push(relation);
        self.relation_symbols.push(symbol);
        self.relation_of.insert(symbol, id);
        id
    }

    fn column_of(&self, type_id: crate::CheckedTypeId) -> ColumnType {
        apparent_type_id(self.typed, type_id)
            .ok()
            .and_then(|apparent| column_type(self.typed.type_table(), apparent))
            .unwrap_or(ColumnType::INT)
    }

    fn positional_columns(&self, columns: &[crate::CheckedTypeId]) -> Vec<Column> {
        columns
            .iter()
            .enumerate()
            .map(|(index, column)| Column {
                name: format!("c{index}"),
                ty: self.column_of(*column),
            })
            .collect()
    }

    fn declare(&mut self, log: &LogItem) {
        let columns = log
            .signature
            .columns()
            .map(|param| Column {
                name: param.name().to_string(),
                ty: self.column_of(param.type_id()),
            })
            .collect();
        self.push_relation(
            log.symbol,
            Relation {
                name: log.signature.name.clone(),
                columns,
                kind: RelationKind::Rules(Rules::default()),
            },
        );
    }

    fn declare_params(&mut self, log: &LogItem) {
        let owner = self.relation_of[&log.symbol];
        for param in log.signature.relation_params() {
            let columns = crate::exprs::logic::relation_columns(self.typed, param.type_id())
                .unwrap_or_default();
            let columns = self.positional_columns(&columns);
            let id = self.push_relation(
                param.symbol(),
                Relation {
                    name: param.name().to_string(),
                    columns,
                    kind: RelationKind::Param { owner },
                },
            );
            if let RelationKind::Rules(rules) = &mut self.program.relations[owner.index()].kind {
                rules.params.push(id);
            }
        }
    }

    fn lower_log(&mut self, log: &LogItem<'a>) -> Result<(), TypecheckError> {
        let owner = self.relation_of[&log.symbol];
        let mut labels = BTreeMap::new();
        for clause in log.clauses {
            let clause_origin = clause
                .syntax_id
                .and_then(|id| self.resolved.syntax_index().origin(id).cloned());
            let alternatives = self.disjuncts(log, &clause.body, true)?;
            let split = alternatives.len() > 1;
            let mentioned = alternatives
                .iter()
                .flat_map(|alternative| {
                    alternative
                        .atoms
                        .iter()
                        .flat_map(|(node, _)| self.mentioned_symbols(node))
                })
                .collect::<BTreeSet<_>>();
            for (index, alternative) in alternatives.iter().enumerate() {
                let keep_unused = index == 0;
                let label = clause.label.as_ref().map(|label| {
                    if split {
                        format!("{label}_{}", index + 1)
                    } else {
                        label.clone()
                    }
                });
                if let Some(label) = &label {
                    if let Some(first) = labels.insert(label.clone(), clause.label.clone()) {
                        return Err(label_clash(
                            label,
                            first.as_deref(),
                            clause.label.as_deref(),
                            clause_origin.clone(),
                        ));
                    }
                }
                let (lowered, source) = self.lower_alternative(
                    log,
                    alternative,
                    &mentioned,
                    keep_unused,
                    label,
                    clause_origin.clone(),
                )?;
                let RelationKind::Rules(rules) = &mut self.program.relations[owner.index()].kind
                else {
                    continue;
                };
                self.sources.insert((owner, rules.clauses.len()), source);
                rules.clauses.push(lowered);
            }
        }
        Ok(())
    }

    /// Every symbol an atom's identifiers name.
    fn mentioned_symbols(&self, node: &AstNode) -> Vec<SymbolId> {
        let mut out = Vec::new();
        collect_identifier_symbols(self.resolved, node, &mut out);
        out
    }

    /// Distributes `or` and pushes `not` inward: the clause as alternatives.
    fn disjuncts(
        &self,
        log: &LogItem,
        node: &'a AstNode,
        positive: bool,
    ) -> Result<Vec<Conjunction<'a>>, TypecheckError> {
        let node = strip_comments(node);
        match node {
            AstNode::BinaryOp {
                op: op @ (BinaryOperator::And | BinaryOperator::Or),
                left,
                right,
            } => {
                let left = self.disjuncts(log, left, positive)?;
                let right = self.disjuncts(log, right, positive)?;
                let conjoin = matches!(op, BinaryOperator::And) == positive;
                if conjoin {
                    if left.len().saturating_mul(right.len()) > MAX_ALTERNATIVES {
                        return Err(located(
                            TypecheckErrorKind::LogicOutsideDatalog,
                            format!(
                                "this clause expands into more than {MAX_ALTERNATIVES} alternatives; split it into smaller clauses"
                            ),
                            node_origin(self.resolved, node),
                        ));
                    }
                    let mut out = Vec::with_capacity(left.len() * right.len());
                    for first in &left {
                        for second in &right {
                            let mut both = first.clone();
                            both.binders.extend(second.binders.iter().cloned());
                            both.atoms.extend(second.atoms.iter().copied());
                            out.push(both);
                        }
                    }
                    Ok(out)
                } else {
                    let mut out = left;
                    out.extend(right);
                    Ok(out)
                }
            }
            AstNode::UnaryOp {
                op: UnaryOperator::Not,
                operand,
            } => self.disjuncts(log, operand, !positive),
            AstNode::Quantified {
                quantifier: Quantifier::Exi,
                syntax_id,
                binders,
                body,
            } if positive => {
                let scope = syntax_id
                    .and_then(|id| self.resolved.scope_for_syntax(id))
                    .ok_or_else(|| {
                        located(
                            TypecheckErrorKind::Internal,
                            "'exi' lost its scope",
                            node_origin(self.resolved, node),
                        )
                    })?;
                let mut declared = Vec::new();
                for binder in binders {
                    let symbol = crate::decls::find_symbol_id_in_scope(
                        self.resolved,
                        log.source_unit,
                        scope,
                        &[SymbolKind::Parameter],
                        &binder.name,
                    )?;
                    declared.push((
                        symbol,
                        binder.name.clone(),
                        binder
                            .syntax_id
                            .and_then(|id| self.resolved.syntax_index().origin(id).cloned()),
                    ));
                }
                let mut inner = self.disjuncts(log, body, true)?;
                for alternative in &mut inner {
                    let mut binders = declared.clone();
                    binders.append(&mut alternative.binders);
                    alternative.binders = binders;
                }
                Ok(inner)
            }
            _ => Ok(vec![Conjunction {
                binders: Vec::new(),
                atoms: vec![(node, !positive)],
            }]),
        }
    }

    fn lower_alternative(
        &mut self,
        log: &LogItem,
        alternative: &Conjunction<'a>,
        mentioned: &BTreeSet<SymbolId>,
        keep_unused: bool,
        label: Option<String>,
        clause_origin: Option<SyntaxOrigin>,
    ) -> Result<(Clause, ClauseSource), TypecheckError> {
        let mut vars = ClauseVars {
            vars: Vec::new(),
            origins: Vec::new(),
            of_symbol: BTreeMap::new(),
            pending: BTreeMap::new(),
        };
        for param in log.signature.columns() {
            let origin = self.symbol_origin(param.symbol());
            let id = vars.push(
                Some(param.name().to_string()),
                self.column_of(param.type_id()),
                origin,
            );
            vars.of_symbol.insert(param.symbol(), id);
        }
        for (symbol, name, origin) in &alternative.binders {
            vars.pending.insert(*symbol, (name.clone(), origin.clone()));
        }
        let mut body = Vec::new();
        let mut origins = Vec::new();
        for (node, negated) in &alternative.atoms {
            self.lower_atom(log, node, *negated, &mut vars, &mut body, &mut origins)?;
        }
        // A binder nothing mentions stays declared, so the checker reports it.
        if keep_unused {
            for (symbol, name, origin) in &alternative.binders {
                if !mentioned.contains(symbol) && !vars.of_symbol.contains_key(symbol) {
                    let ty = self.symbol_column(*symbol);
                    let id = vars.push(Some(name.clone()), ty, origin.clone());
                    vars.of_symbol.insert(*symbol, id);
                }
            }
        }
        Ok((
            Clause {
                label,
                vars: vars.vars,
                body,
            },
            ClauseSource {
                clause: clause_origin,
                vars: vars.origins,
                literals: origins,
            },
        ))
    }

    fn symbol_origin(&self, symbol: SymbolId) -> Option<SyntaxOrigin> {
        self.resolved
            .symbol(symbol)
            .and_then(|symbol| symbol.origin.clone())
    }

    fn symbol_column(&self, symbol: SymbolId) -> ColumnType {
        self.typed
            .typed_symbol(symbol)
            .and_then(|symbol| symbol.declared_type)
            .map(|type_id| self.column_of(type_id))
            .unwrap_or(ColumnType::INT)
    }

    /// The clause variable an identifier names, allocating a binder on first
    /// use.
    fn var_for(&self, node: &AstNode, vars: &mut ClauseVars) -> Option<VarId> {
        let AstNode::Identifier {
            syntax_id: Some(syntax_id),
            ..
        } = strip_comments(node)
        else {
            return None;
        };
        let symbol = self
            .resolved
            .reference_at(*syntax_id, ReferenceKind::Identifier)?
            .resolved?;
        if let Some(var) = vars.of_symbol.get(&symbol) {
            return Some(*var);
        }
        let (name, origin) = vars.pending.remove(&symbol)?;
        let ty = self.symbol_column(symbol);
        let var = vars.push(Some(name), ty, origin);
        vars.of_symbol.insert(symbol, var);
        Some(var)
    }

    fn lower_atom(
        &mut self,
        log: &LogItem,
        node: &'a AstNode,
        negated: bool,
        vars: &mut ClauseVars,
        body: &mut Vec<Literal>,
        origins: &mut Vec<Option<SyntaxOrigin>>,
    ) -> Result<(), TypecheckError> {
        let origin = call_origin(self.resolved, node);
        match node {
            AstNode::FunctionCall { .. } | AstNode::QualifiedFunctionCall { .. }
                if relation_call(self.typed, self.resolved, node).is_some() =>
            {
                let (target, _, args) =
                    relation_call(self.typed, self.resolved, node).expect("checked by the guard");
                let (relation, shape) = self.goal_relation(log, target, node)?;
                let mut rel_args = Vec::new();
                let mut terms = Vec::new();
                let mut computed = Vec::new();
                for ((is_relation, ty), arg) in shape.iter().copied().zip(args) {
                    if is_relation {
                        rel_args.push(self.relation_argument(log, arg)?);
                        continue;
                    }
                    terms.push(self.term(arg, ty, vars, &mut computed)?);
                }
                let goal = Goal {
                    relation,
                    rel_args,
                    args: terms,
                };
                body.push(if negated {
                    Literal::Not(goal)
                } else {
                    Literal::Goal(goal)
                });
                origins.push(origin.clone());
                for compare in computed {
                    body.push(Literal::Compare(compare));
                    origins.push(origin.clone());
                }
                Ok(())
            }
            AstNode::BinaryOp {
                op:
                    op @ (BinaryOperator::Eq
                    | BinaryOperator::Ne
                    | BinaryOperator::Lt
                    | BinaryOperator::Le
                    | BinaryOperator::Gt
                    | BinaryOperator::Ge),
                left,
                right,
            } => {
                let hint = self
                    .expr_column(left, vars)
                    .or_else(|| self.expr_column(right, vars));
                let lhs = self.expr(left, hint, vars)?;
                let rhs = self.expr(right, hint, vars)?;
                let op = comparison(op);
                body.push(Literal::Compare(Compare {
                    op: if negated { complement(op) } else { op },
                    lhs,
                    rhs,
                }));
                origins.push(origin);
                Ok(())
            }
            _ => {
                let lhs = self.expr(node, Some(ColumnType::Bol), vars)?;
                body.push(Literal::Compare(Compare {
                    op: CmpOp::Eq,
                    lhs,
                    rhs: Expr::Const(Value::Bol(!negated)),
                }));
                origins.push(origin);
                Ok(())
            }
        }
    }

    /// The relation a goal reads, and per argument whether it is a relation
    /// argument and its column type.
    fn goal_relation(
        &mut self,
        log: &LogItem,
        target: LogicTarget,
        node: &AstNode,
    ) -> Result<(RelId, Vec<(bool, ColumnType)>), TypecheckError> {
        match target {
            LogicTarget::Rules(symbol) => {
                let signature = self.typed.log_signature(symbol).ok_or_else(|| {
                    located(
                        TypecheckErrorKind::Internal,
                        "logical lost its signature",
                        None,
                    )
                })?;
                let shape = signature
                    .params
                    .iter()
                    .map(|param| match param {
                        LogParam::Relation { .. } => (true, ColumnType::INT),
                        LogParam::Column { type_id, .. } => (false, self.column_of(*type_id)),
                    })
                    .collect();
                let relation = match self.relation_of.get(&symbol) {
                    Some(relation) => *relation,
                    None if self.is_mounted(symbol) => self.import(symbol, node)?,
                    None => {
                        return Err(located(
                            TypecheckErrorKind::Internal,
                            "logical has no rule-IR relation",
                            node_origin(self.resolved, node),
                        ))
                    }
                };
                Ok((relation, shape))
            }
            LogicTarget::Value(symbol) => {
                let relation = self.value_relation(log, symbol, node)?;
                let shape = self.program.relations[relation.index()]
                    .columns
                    .iter()
                    .map(|column| (false, column.ty))
                    .collect();
                Ok((relation, shape))
            }
        }
    }

    /// A relation parameter of this `log`, or a global relation as facts.
    fn value_relation(
        &mut self,
        log: &LogItem,
        symbol: SymbolId,
        node: &AstNode,
    ) -> Result<RelId, TypecheckError> {
        if let Some(relation) = self.relation_of.get(&symbol) {
            if log
                .signature
                .params
                .iter()
                .any(|param| param.symbol() == symbol)
                || matches!(
                    self.program.relations[relation.index()].kind,
                    RelationKind::Facts(_) | RelationKind::Import
                )
            {
                return Ok(*relation);
            }
        }
        if self.is_mounted(symbol) {
            return self.import(symbol, node);
        }
        self.facts(symbol, node)
    }

    fn is_mounted(&self, symbol: SymbolId) -> bool {
        self.resolved
            .symbol(symbol)
            .is_some_and(|symbol| symbol.mounted_from.is_some())
    }

    /// A relation of a dependency, read as an input fact base: the
    /// dependency's table holds it, and its tuples come from there.
    fn import(&mut self, symbol: SymbolId, node: &AstNode) -> Result<RelId, TypecheckError> {
        if let Some(relation) = self.relation_of.get(&symbol) {
            return Ok(*relation);
        }
        let name = self
            .resolved
            .symbol(symbol)
            .map(|symbol| symbol.name.clone())
            .unwrap_or_default();
        let origin = call_origin(self.resolved, node);
        let imported = self.typed.imported_relation(symbol).cloned().ok_or_else(|| {
            located(
                TypecheckErrorKind::InvalidInput,
                format!(
                    "a rule reads '{name}' of another package, whose rule program does not hold it; a dependency's relation is a 'log' or a 'con' relation literal of constants"
                ),
                origin.clone(),
            )
        })?;
        if imported.params > 0 {
            return Err(located(
                TypecheckErrorKind::InvalidInput,
                format!(
                    "'{name}' takes relation parameters, so a rule of another package cannot read it; query it from ordinary code instead"
                ),
                origin,
            ));
        }
        let columns = self
            .typed
            .typed_symbol(symbol)
            .and_then(|symbol| symbol.declared_type)
            .and_then(|type_id| crate::exprs::logic::relation_columns(self.typed, type_id))
            .ok_or_else(|| {
                located(
                    TypecheckErrorKind::Internal,
                    format!("'{name}' is not a relation"),
                    origin,
                )
            })?;
        let columns = self.positional_columns(&columns);
        let relation = self.push_relation(
            symbol,
            Relation {
                name,
                columns,
                kind: RelationKind::Import,
            },
        );
        self.imports.insert(relation, imported);
        Ok(relation)
    }

    fn facts(&mut self, symbol: SymbolId, node: &AstNode) -> Result<RelId, TypecheckError> {
        if let Some(relation) = self.relation_of.get(&symbol) {
            return Ok(*relation);
        }
        let name = self
            .resolved
            .symbol(symbol)
            .map(|symbol| symbol.name.clone())
            .unwrap_or_default();
        let columns = self
            .typed
            .typed_symbol(symbol)
            .and_then(|symbol| symbol.declared_type)
            .and_then(|type_id| crate::exprs::logic::relation_columns(self.typed, type_id))
            .ok_or_else(|| {
                located(
                    TypecheckErrorKind::Internal,
                    format!("'{name}' is not a relation"),
                    node_origin(self.resolved, node),
                )
            })?;
        let columns = self.positional_columns(&columns);
        let literal = self.globals.get(&symbol).copied().ok_or_else(|| {
            located(
                TypecheckErrorKind::InvalidInput,
                format!("a rule reads '{name}', which is not a relation declared at file scope"),
                node_origin(self.resolved, node),
            )
        })?;
        let tuples = fact_tuples(
            self.resolved,
            &name,
            &columns,
            literal,
            self.symbol_origin(symbol),
        )?;
        Ok(self.push_relation(
            symbol,
            Relation {
                name,
                columns,
                kind: RelationKind::Facts(tuples),
            },
        ))
    }

    /// A relation argument inside a clause.
    fn relation_argument(&mut self, log: &LogItem, arg: &AstNode) -> Result<RelId, TypecheckError> {
        let symbol = relation_name(arg)
            .and_then(|(syntax_id, _, kind)| self.resolved.reference_at(syntax_id, kind))
            .and_then(|reference| reference.resolved)
            .ok_or_else(|| {
                located(
                    TypecheckErrorKind::LogicOutsideDatalog,
                    "a relation argument inside a clause names a relation",
                    node_origin(self.resolved, arg),
                )
            })?;
        if self.typed.log_signature(symbol).is_some() {
            if !self.relation_of.contains_key(&symbol) && self.is_mounted(symbol) {
                return self.import(symbol, arg);
            }
            return self.relation_of.get(&symbol).copied().ok_or_else(|| {
                located(
                    TypecheckErrorKind::Internal,
                    "logical has no rule-IR relation",
                    node_origin(self.resolved, arg),
                )
            });
        }
        self.value_relation(log, symbol, arg)
    }

    /// A goal's column argument.
    fn term(
        &mut self,
        arg: &AstNode,
        ty: ColumnType,
        vars: &mut ClauseVars,
        computed: &mut Vec<Compare>,
    ) -> Result<Term, TypecheckError> {
        let node = strip_comments(arg);
        if matches!(node, AstNode::Wildcard { .. }) {
            return Ok(Term::Wildcard);
        }
        if let Some(var) = self.var_for(node, vars) {
            return Ok(Term::Var(var));
        }
        if let Some(value) = constant(node, Some(ty)) {
            return Ok(Term::Const(value));
        }
        let value = self.expr(node, Some(ty), vars)?;
        let fresh = vars.push(None, ty, node_origin(self.resolved, node));
        computed.push(Compare {
            op: CmpOp::Eq,
            lhs: Expr::Var(fresh),
            rhs: value,
        });
        Ok(Term::Var(fresh))
    }

    /// The column type an expression has, when it is known without context.
    fn expr_column(&self, node: &AstNode, vars: &ClauseVars) -> Option<ColumnType> {
        match strip_comments(node) {
            AstNode::Identifier {
                syntax_id: Some(syntax_id),
                ..
            } => {
                let symbol = self
                    .resolved
                    .reference_at(*syntax_id, ReferenceKind::Identifier)?
                    .resolved?;
                vars.of_symbol
                    .get(&symbol)
                    .map(|var| vars.vars[var.index()].ty)
                    .or_else(|| {
                        vars.pending
                            .contains_key(&symbol)
                            .then(|| self.symbol_column(symbol))
                    })
            }
            AstNode::Literal(AstLiteral::String(_)) => Some(ColumnType::Str),
            AstNode::Literal(AstLiteral::Character(_)) => Some(ColumnType::Chr),
            AstNode::Literal(AstLiteral::Boolean(_)) => Some(ColumnType::Bol),
            AstNode::UnaryOp {
                op: UnaryOperator::Neg,
                operand,
            } => self.expr_column(operand, vars),
            AstNode::BinaryOp { left, right, .. } => self
                .expr_column(left, vars)
                .or_else(|| self.expr_column(right, vars)),
            AstNode::FunctionCall {
                syntax_id: Some(syntax_id),
                surface: CallSurface::Plain,
                ..
            } => {
                let symbol = self
                    .resolved
                    .reference_at(*syntax_id, ReferenceKind::FunctionCall)?
                    .resolved?;
                let declared = self.typed.typed_symbol(symbol)?.declared_type?;
                match self.typed.type_table().get(declared) {
                    Some(CheckedType::Routine(routine)) => routine
                        .return_type
                        .map(|ty| self.column_of(self.optional_inner(ty).0)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `T` and `true` for `opt[T]`; any other type and `false`.
    fn optional_inner(&self, type_id: crate::CheckedTypeId) -> (crate::CheckedTypeId, bool) {
        let apparent = apparent_type_id(self.typed, type_id).unwrap_or(type_id);
        match self.typed.type_table().get(apparent) {
            Some(CheckedType::Optional { inner }) => (*inner, true),
            _ => (apparent, false),
        }
    }

    fn int_type(&self, hint: Option<ColumnType>) -> IntType {
        match hint {
            Some(ColumnType::Int(int)) => int,
            _ => IntType::I64,
        }
    }

    /// A clause expression over bound values.
    fn expr(
        &mut self,
        node: &AstNode,
        hint: Option<ColumnType>,
        vars: &mut ClauseVars,
    ) -> Result<Expr, TypecheckError> {
        let node = strip_comments(node);
        if let Some(var) = self.var_for(node, vars) {
            return Ok(Expr::Var(var));
        }
        if let Some(value) = constant(node, hint) {
            return Ok(Expr::Const(value));
        }
        let outside = |message: String| {
            located(
                TypecheckErrorKind::LogicOutsideDatalog,
                message,
                node_origin(self.resolved, node),
            )
        };
        match node {
            AstNode::Identifier { name, .. } => Err(outside(format!(
                "a clause expression names its columns, its 'exi' variables, and literals; '{name}' is none of these"
            ))),
            AstNode::UnaryOp {
                op: UnaryOperator::Neg,
                operand,
            } => {
                let ty = self.int_type(self.expr_column(operand, vars).or(hint));
                let operand = self.expr(operand, Some(ColumnType::Int(ty)), vars)?;
                Ok(Expr::Neg {
                    ty,
                    operand: Box::new(operand),
                })
            }
            AstNode::BinaryOp { op, left, right } => {
                let op = match op {
                    BinaryOperator::Add => ArithOp::Add,
                    BinaryOperator::Sub => ArithOp::Sub,
                    BinaryOperator::Mul => ArithOp::Mul,
                    BinaryOperator::Div => ArithOp::Div,
                    BinaryOperator::Mod => ArithOp::Rem,
                    _ => {
                        let op = crate::exprs::helpers::binary_operator_text(op);
                        return Err(outside(format!(
                            "'{op}' has no rule reading; clause arithmetic is '+', '-', '*', '/', and '%' on integers"
                        )))
                    }
                };
                let known = self
                    .expr_column(left, vars)
                    .or_else(|| self.expr_column(right, vars))
                    .or(hint);
                let ty = self.int_type(known);
                let lhs = self.expr(left, Some(ColumnType::Int(ty)), vars)?;
                let rhs = self.expr(right, Some(ColumnType::Int(ty)), vars)?;
                Ok(Expr::arith(op, ty, lhs, rhs))
            }
            AstNode::FunctionCall {
                surface: CallSurface::Plain,
                syntax_id: Some(syntax_id),
                name,
                type_args,
                args,
            } if type_args.is_empty() => {
                let function = self.function(*syntax_id, name, node)?;
                let params = self.program.functions[function.index()].params.clone();
                let mut lowered = Vec::with_capacity(args.len());
                for (arg, param) in args.iter().zip(params) {
                    lowered.push(self.expr(arg, Some(param), vars)?);
                }
                Ok(Expr::Call {
                    function,
                    args: lowered,
                })
            }
            _ => Err(outside(
                "this expression has no rule reading; a clause computes with integer arithmetic and calls to pure 'fun's".to_string(),
            )),
        }
    }

    /// The function id of a pure `fun` a clause calls.
    fn function(
        &mut self,
        syntax_id: fol_parser::ast::SyntaxNodeId,
        name: &str,
        node: &AstNode,
    ) -> Result<FunId, TypecheckError> {
        let outside = |message: String| {
            located(
                TypecheckErrorKind::LogicOutsideDatalog,
                message,
                node_origin(self.resolved, node),
            )
        };
        let symbol = self
            .resolved
            .reference_at(syntax_id, ReferenceKind::FunctionCall)
            .and_then(|reference| reference.resolved)
            .ok_or_else(|| outside(format!("call '{name}' is not resolved")))?;
        if let Some(function) = self.function_of.get(&symbol) {
            return Ok(*function);
        }
        let routine = self
            .typed
            .typed_symbol(symbol)
            .and_then(|symbol| symbol.declared_type)
            .and_then(|type_id| match self.typed.type_table().get(type_id) {
                Some(CheckedType::Routine(routine)) => Some(routine.clone()),
                _ => None,
            });
        let is_routine = self
            .resolved
            .symbol(symbol)
            .is_some_and(|symbol| symbol.kind == SymbolKind::Routine);
        let foreign = self.resolved.foreign_routine(symbol).is_some();
        let receiver = self
            .typed
            .typed_symbol(symbol)
            .is_some_and(|symbol| symbol.receiver_type.is_some());
        let Some(routine) = routine.filter(|routine| {
            is_routine
                && !foreign
                && !receiver
                && !routine.procedure
                && routine.generic_params.is_empty()
                && routine.error_type.is_none()
                && routine.variadic_index.is_none()
                && routine.mutex_params.is_empty()
        }) else {
            return Err(outside(format!(
                "'{name}' cannot be called from a clause: a clause calls named, non-generic 'fun's without an error type"
            )));
        };
        let scalar = |type_id: crate::CheckedTypeId| {
            apparent_type_id(self.typed, type_id)
                .ok()
                .and_then(|apparent| column_type(self.typed.type_table(), apparent))
        };
        let params = routine
            .params
            .iter()
            .map(|param| scalar(*param))
            .collect::<Option<Vec<_>>>();
        let (result, optional) = match routine.return_type.map(|ty| self.optional_inner(ty)) {
            Some((ty, optional)) => (scalar(ty), optional),
            None => (None, false),
        };
        let (Some(params), Some(result)) = (params, result) else {
            return Err(outside(format!(
                "'{name}' cannot be called from a clause: its parameters must be ordered scalars, and its result an ordered scalar or an 'opt' of one"
            )));
        };
        let id = FunId(self.program.functions.len() as u32);
        self.program.functions.push(FunctionSig {
            name: name.to_string(),
            params,
            result,
            optional,
        });
        self.functions.push(symbol);
        self.function_of.insert(symbol, id);
        Ok(id)
    }
}

/// Two clauses of one `log` that end up with the same label once `or`-split
/// alternatives are numbered.
fn label_clash(
    label: &str,
    first: Option<&str>,
    second: Option<&str>,
    origin: Option<SyntaxOrigin>,
) -> TypecheckError {
    let from = |source: Option<&str>| match source {
        Some(source) if source != label => {
            format!("an alternative of the 'or'-split clause '{source}'")
        }
        _ => format!("the clause '{label}'"),
    };
    located(
        TypecheckErrorKind::InvalidInput,
        format!(
            "'{label}' labels both {} and {}; the alternatives of an 'or'-split clause are labelled '<label>_1', '<label>_2', ..., so rename one of them",
            from(first),
            from(second)
        ),
        origin,
    )
}

fn collect_identifier_symbols(resolved: &ResolvedProgram, node: &AstNode, out: &mut Vec<SymbolId>) {
    if let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = node
    {
        if let Some(symbol) = resolved
            .reference_at(*syntax_id, ReferenceKind::Identifier)
            .and_then(|reference| reference.resolved)
        {
            out.push(symbol);
        }
    }
    for child in node.children() {
        collect_identifier_symbols(resolved, child, out);
    }
}

fn comparison(op: &BinaryOperator) -> CmpOp {
    match op {
        BinaryOperator::Eq => CmpOp::Eq,
        BinaryOperator::Ne => CmpOp::Ne,
        BinaryOperator::Lt => CmpOp::Lt,
        BinaryOperator::Le => CmpOp::Le,
        BinaryOperator::Gt => CmpOp::Gt,
        _ => CmpOp::Ge,
    }
}

fn complement(op: CmpOp) -> CmpOp {
    match op {
        CmpOp::Eq => CmpOp::Ne,
        CmpOp::Ne => CmpOp::Eq,
        CmpOp::Lt => CmpOp::Ge,
        CmpOp::Le => CmpOp::Gt,
        CmpOp::Gt => CmpOp::Le,
        CmpOp::Ge => CmpOp::Lt,
    }
}

/// A literal constant, including a negated integer literal. A one-character
/// text literal is a `str` where a `str` is expected.
fn constant(node: &AstNode, expected: Option<ColumnType>) -> Option<Value> {
    match strip_comments(node) {
        AstNode::Literal(AstLiteral::Integer(value)) => i128::try_from(*value).ok().map(Value::Int),
        AstNode::Literal(AstLiteral::String(text)) => Some(Value::str(text)),
        AstNode::Literal(AstLiteral::Character(value)) if expected == Some(ColumnType::Str) => {
            Some(Value::str(&value.to_string()))
        }
        AstNode::Literal(AstLiteral::Character(value)) => Some(Value::Chr(*value)),
        AstNode::Literal(AstLiteral::Boolean(value)) => Some(Value::Bol(*value)),
        AstNode::UnaryOp {
            op: UnaryOperator::Neg,
            operand,
        } => match strip_comments(operand) {
            AstNode::Literal(AstLiteral::Integer(value)) => i128::try_from(*value)
                .ok()
                .and_then(i128::checked_neg)
                .map(Value::Int),
            _ => None,
        },
        _ => None,
    }
}

/// The tuples of a relation literal, evaluated now.
fn fact_tuples(
    resolved: &ResolvedProgram,
    name: &str,
    columns: &[Column],
    literal: &AstNode,
    declared: Option<SyntaxOrigin>,
) -> Result<Vec<Tuple>, TypecheckError> {
    let not_constant = |node: &AstNode| {
        located(
            TypecheckErrorKind::InvalidInput,
            format!(
                "rules read '{name}' as a fact base, so its initializer is a relation literal of constants"
            ),
            node_origin(resolved, node)
                .or_else(|| node_origin(resolved, literal))
                .or_else(|| declared.clone()),
        )
    };
    let AstNode::ContainerLiteral { elements, .. } = strip_comments(literal) else {
        return Err(not_constant(literal));
    };
    let mut tuples = Vec::new();
    for element in elements
        .iter()
        .map(strip_comments)
        .filter(|element| !matches!(element, AstNode::Comment { .. }))
    {
        let values: Vec<&AstNode> = if columns.len() == 1 {
            vec![element]
        } else {
            match element {
                AstNode::ContainerLiteral { elements, .. } => elements
                    .iter()
                    .map(strip_comments)
                    .filter(|value| !matches!(value, AstNode::Comment { .. }))
                    .collect(),
                _ => return Err(not_constant(element)),
            }
        };
        if values.len() != columns.len() {
            return Err(not_constant(element));
        }
        let mut tuple = Vec::with_capacity(columns.len());
        for (value, column) in values.into_iter().zip(columns) {
            match constant(value, Some(column.ty)) {
                Some(constant) if column.ty.admits(&constant) => tuple.push(constant),
                _ => return Err(not_constant(value)),
            }
        }
        tuples.push(tuple);
    }
    Ok(tuples)
}

/// Maps one rule-IR finding to its Q-family diagnostic.
fn check_error(
    error: &CheckError,
    sources: &BTreeMap<(RelId, usize), ClauseSource>,
) -> TypecheckError {
    let source = |relation: RelId, clause: usize| sources.get(&(relation, clause));
    let literal = |relation: RelId, clause: usize, index: usize| {
        source(relation, clause).and_then(|source| source.literals.get(index).cloned().flatten())
    };
    let var = |relation: RelId, clause: usize, var: VarId| {
        source(relation, clause).and_then(|source| source.vars.get(var.index()).cloned().flatten())
    };
    let clause_origin = |relation: RelId, clause: usize| {
        source(relation, clause).and_then(|source| source.clause.clone())
    };
    let message = {
        let text = error.to_string();
        match error.code() {
            Some(code) => text
                .strip_prefix(code)
                .map(|rest| rest.trim_start().to_string())
                .unwrap_or(text),
            None => text,
        }
    };
    let (kind, origin, related) = match error {
        CheckError::Malformed(_) => (TypecheckErrorKind::Internal, None, None),
        CheckError::Unsafe(found) => {
            let declared = var(found.at.relation, found.at.clause, found.variable);
            let at = match found.site {
                UnsafeSite::Head | UnsafeSite::Binder => declared.clone(),
                UnsafeSite::Literal(index) => literal(found.at.relation, found.at.clause, index),
            };
            let related = matches!(found.site, UnsafeSite::Literal(_))
                .then(|| {
                    declared.map(|origin| {
                        (
                            origin,
                            format!("'{}' is declared here", found.variable_name),
                        )
                    })
                })
                .flatten();
            (
                TypecheckErrorKind::LogicUnsafeVariable,
                at.or_else(|| clause_origin(found.at.relation, found.at.clause)),
                related,
            )
        }
        CheckError::NegationCycle(found) => (
            TypecheckErrorKind::LogicNegationCycle,
            literal(
                found.negation.relation,
                found.negation.clause,
                found.negation.literal,
            ),
            None,
        ),
        CheckError::ValueInvention(found) => {
            let reaches = match found.reaches {
                InventionSite::Head => clause_origin(found.at.relation, found.at.clause),
                InventionSite::Goal(index) => literal(found.at.relation, found.at.clause, index),
            };
            (
                TypecheckErrorKind::LogicValueInvention,
                literal(found.at.relation, found.at.clause, found.computed_by),
                reaches
                    .map(|origin| (origin, format!("'{}' reaches it here", found.variable_name))),
            )
        }
        CheckError::ParamChanged(found) => (
            TypecheckErrorKind::LogicParamChanged,
            literal(found.at.relation, found.at.clause, found.at.literal),
            None,
        ),
        CheckError::Arity(found) => (
            TypecheckErrorKind::LogicArity,
            literal(found.at.relation, found.at.clause, found.at.literal),
            None,
        ),
    };
    let mut lowered = located(kind, message, origin);
    if let Some((origin, note)) = related {
        lowered = lowered.with_related_origin(origin, note);
    }
    lowered
}
