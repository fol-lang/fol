//! V5 logicals end to end: generated FOL rule sets compiled by `folc`, run,
//! and answered against `fol_logic::reference`, plus the transitive-closure
//! and `each` performance budgets.
//!
//! Each generated program is a random stratified rule set over random fact
//! bases, built as rule IR first. The IR is rendered to FOL source, so the
//! compiler's own front end re-derives it: the binary's answers are compared
//! with the naive reference evaluator run on the generated IR, and a program
//! the checker rejects must be rejected by the compiler with the same Q-codes.
//!
//! Fixed seeds. `FOL_LOGIC_E2E_CASES` sets the number of programs.
//!
//! Run by `make test-logic`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fol_logic::{
    check, evaluate, reference, ArithOp, CmpOp, ColumnType, EvalOptions, Expr, Functions, Inputs,
    Literal, Program, ProgramBuilder, RelId, RelationKind, Target, Term, Value,
};

const INT: ColumnType = ColumnType::INT;
const STR: ColumnType = ColumnType::Str;
const STRINGS: [&str; 3] = ["ab", "cd", "ef"];
const DOMAIN: i64 = 5;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// `mix(n) = (n * 3 + 1) % 5`, the clause-callable function every program
/// declares, in FOL and for the reference.
fn mix(value: i128) -> i128 {
    (value * 3 + 1) % 5
}

/// `2^62`, the factor `big` overflows by.
const BIG: i128 = 1 << 62;

/// The FOL source of every program's clause-callable functions. `brk` breaks
/// on `2` (division by zero), `big` on every `n` outside `-2..=1`
/// (overflow), and `hlf` returns `nil` on every odd `n`.
const FUNCTIONS_FOL: &str = "fun[] mix(n: int): int = {\n    return (n * 3 + 1) % 5;\n};\n\nfun[] brk(n: int): int = {\n    return 4 / (n - 2);\n};\n\nfun[] big(n: int): int = {\n    return (n * 4611686018427387904) / 4611686018427387904;\n};\n\nfun[] hlf(n: int): opt[int] = {\n    if (n % 2 == 0) {\n        return n / 2;\n    };\n    return nil;\n};\n\n";

/// Calls of `brk` and `big` the reference evaluated that broke.
static BROKEN: AtomicUsize = AtomicUsize::new(0);

/// Calls of `hlf` the reference evaluated that returned `nil`.
static NILS: AtomicUsize = AtomicUsize::new(0);

/// `hlf(n) = n / 2` on even `n`; `None` for the `nil` it returns on odd `n`.
fn hlf(value: i128) -> Option<i128> {
    let half = (value % 2 == 0).then_some(value / 2);
    if half.is_none() {
        NILS.fetch_add(1, Ordering::Relaxed);
    }
    half
}

fn broke<T>(result: Option<T>) -> Option<T> {
    if result.is_none() {
        BROKEN.fetch_add(1, Ordering::Relaxed);
    }
    result
}

/// `brk(n) = 4 / (n - 2)`; `None` where it breaks.
fn brk(value: i128) -> Option<i128> {
    broke((value != 2).then(|| 4 / (value - 2)))
}

/// `big(n) = (n * 2^62) / 2^62`; `None` where `n * 2^62` overflows `int`.
fn big(value: i128) -> Option<i128> {
    broke(
        i64::try_from(value * BIG)
            .ok()
            .map(|product| i128::from(product) / BIG),
    )
}

fn value(rng: &mut Rng, ty: ColumnType) -> Value {
    match ty {
        ColumnType::Str => Value::str(STRINGS[rng.below(STRINGS.len())]),
        _ => Value::int(rng.below(DOMAIN as usize) as i64),
    }
}

/// A random stratified rule set: fact bases, then rule sets that read only
/// fact bases, earlier rule sets, their own relation parameter, and
/// themselves.
fn generate(seed: u64) -> (Program, Vec<RelId>) {
    let mut rng = Rng(seed);
    let mut b = ProgramBuilder::new();
    let dom_int = b.facts(
        "dom_int",
        &[("c0", INT)],
        (0..DOMAIN).map(|v| vec![Value::int(v)]),
    );
    let dom_str = b.facts(
        "dom_str",
        &[("c0", STR)],
        STRINGS.iter().map(|v| vec![Value::str(v)]),
    );
    let mix_fn = b.function("mix", &[INT], INT);
    let brk_fn = b.function("brk", &[INT], INT);
    let big_fn = b.function("big", &[INT], INT);
    let hlf_fn = b.optional_function("hlf", &[INT], INT);
    let mut facts = Vec::new();
    for index in 0..2 + rng.below(2) {
        let arity = 1 + rng.below(2);
        let columns: Vec<ColumnType> = (0..arity)
            .map(|_| if rng.chance(25) { STR } else { INT })
            .collect();
        let named: Vec<(String, ColumnType)> = columns
            .iter()
            .enumerate()
            .map(|(c, ty)| (format!("c{c}"), *ty))
            .collect();
        let named: Vec<(&str, ColumnType)> = named.iter().map(|(n, t)| (n.as_str(), *t)).collect();
        let tuples: Vec<Vec<Value>> = (0..rng.below(7))
            .map(|_| columns.iter().map(|ty| value(&mut rng, *ty)).collect())
            .collect();
        facts.push(b.facts(&format!("f{index}"), &named, tuples));
    }
    let mut rules: Vec<RelId> = Vec::new();
    for index in 0..3 + rng.below(3) {
        let arity = 1 + rng.below(2);
        let columns: Vec<ColumnType> = (0..arity)
            .map(|_| if rng.chance(20) { STR } else { INT })
            .collect();
        let named: Vec<(String, ColumnType)> = columns
            .iter()
            .enumerate()
            .map(|(c, ty)| (format!("c{c}"), *ty))
            .collect();
        let named: Vec<(&str, ColumnType)> = named.iter().map(|(n, t)| (n.as_str(), *t)).collect();
        let rule = b.rules(&format!("r{index}"), &named);
        let param = if rng.chance(30) {
            let source = facts[rng.below(facts.len())];
            let source_columns = b.program().relation(source).column_types();
            let named: Vec<(String, ColumnType)> = source_columns
                .iter()
                .enumerate()
                .map(|(c, ty)| (format!("c{c}"), *ty))
                .collect();
            let named: Vec<(&str, ColumnType)> =
                named.iter().map(|(n, t)| (n.as_str(), *t)).collect();
            Some(b.param(rule, "p", &named))
        } else {
            None
        };
        for _ in 0..1 + rng.below(3) {
            let mut clause = b.clause(rule);
            let mut vars: Vec<(fol_logic::VarId, ColumnType)> = (0..arity)
                .map(|column| (clause.head(column), columns[column]))
                .collect();
            let mut exi = 0usize;
            let mut bound: BTreeSet<u32> = BTreeSet::new();
            let goals = 1 + rng.below(2);
            for _ in 0..goals {
                let mut candidates: Vec<(RelId, Vec<RelId>)> =
                    facts.iter().map(|f| (*f, Vec::new())).collect();
                if let Some(param) = param {
                    candidates.push((param, Vec::new()));
                }
                for earlier in &rules {
                    match b.program().relation(*earlier).params() {
                        [] => candidates.push((*earlier, Vec::new())),
                        [slot] => {
                            let wanted = b.program().relation(*slot).column_types();
                            if let Some(fact) = facts
                                .iter()
                                .find(|f| b.program().relation(**f).column_types() == wanted)
                            {
                                candidates.push((*earlier, vec![*fact]));
                            }
                        }
                        _ => {}
                    }
                }
                if rng.chance(30) {
                    candidates.push((rule, param.into_iter().collect()));
                }
                let (target, rel_args) = candidates[rng.below(candidates.len())].clone();
                let target_columns = b.program().relation(target).column_types();
                let mut args = Vec::new();
                for ty in &target_columns {
                    let roll = rng.below(10);
                    let reuse: Vec<_> = vars.iter().filter(|(_, t)| t == ty).collect();
                    let term = if roll == 0 {
                        Term::Const(value(&mut rng, *ty))
                    } else if roll == 1 {
                        Term::Wildcard
                    } else if roll < 7 && !reuse.is_empty() {
                        Term::Var(reuse[rng.below(reuse.len())].0)
                    } else {
                        let var = clause.exi(&format!("x{exi}"), *ty);
                        exi += 1;
                        vars.push((var, *ty));
                        Term::Var(var)
                    };
                    if let Term::Var(var) = term {
                        bound.insert(var.0);
                    }
                    args.push(term);
                }
                clause.goal_with(target, &rel_args, args);
            }
            for (column, ty) in columns.iter().enumerate() {
                let head = clause.head(column);
                if !bound.contains(&head.0) {
                    let domain = if *ty == STR { dom_str } else { dom_int };
                    clause.goal(domain, [head]);
                    bound.insert(head.0);
                }
            }
            let ints: Vec<_> = vars
                .iter()
                .filter(|(_, t)| *t == INT)
                .map(|(v, _)| *v)
                .collect();
            if rng.chance(25) && !rules.is_empty() {
                let negated = rules[rng.below(rules.len())];
                if b.program().relation(negated).params().is_empty() {
                    let negated_columns = b.program().relation(negated).column_types();
                    let args: Vec<Term> = negated_columns
                        .iter()
                        .map(|ty| {
                            let usable: Vec<_> = vars
                                .iter()
                                .filter(|(v, t)| t == ty && bound.contains(&v.0))
                                .collect();
                            if usable.is_empty() || rng.chance(30) {
                                Term::Wildcard
                            } else {
                                Term::Var(usable[rng.below(usable.len())].0)
                            }
                        })
                        .collect();
                    clause.absent(negated, args);
                }
            }
            if rng.chance(30) && !ints.is_empty() {
                let lhs = ints[rng.below(ints.len())];
                let rhs = ints[rng.below(ints.len())];
                let op = [CmpOp::Lt, CmpOp::Ne, CmpOp::Le][rng.below(3)];
                let rhs = match rng.below(6) {
                    0 => Expr::var(rhs),
                    1 => Expr::call(mix_fn, vec![Expr::var(rhs)]),
                    2 => Expr::call(brk_fn, vec![Expr::var(rhs)]),
                    3 => Expr::call(big_fn, vec![Expr::var(rhs)]),
                    4 => Expr::call(hlf_fn, vec![Expr::var(rhs)]),
                    _ => Expr::arith(
                        ArithOp::Add,
                        fol_logic::IntType::I64,
                        Expr::var(rhs),
                        Expr::int(1),
                    ),
                };
                clause.compare(op, Expr::var(lhs), rhs);
            }
            if rng.chance(15) && !ints.is_empty() {
                let source = ints[rng.below(ints.len())];
                let computed = clause.exi(&format!("x{exi}"), INT);
                exi += 1;
                let value = match rng.below(4) {
                    0 => Expr::arith(
                        ArithOp::Div,
                        fol_logic::IntType::I64,
                        Expr::var(source),
                        Expr::int(2),
                    ),
                    1 => Expr::call(brk_fn, vec![Expr::var(source)]),
                    2 => Expr::call(hlf_fn, vec![Expr::var(source)]),
                    _ => Expr::call(big_fn, vec![Expr::var(source)]),
                };
                clause.compare(CmpOp::Eq, Expr::var(computed), value);
                clause.goal(dom_int, [computed]);
            }
            // Occasional hazards the checker must reject: a variable only a
            // comparison mentions (Q1001), a negated self-goal (Q1002), and a
            // computed recursive argument (Q1003).
            match rng.below(40) {
                0 => {
                    let loose = clause.exi(&format!("x{exi}"), INT);
                    clause.compare(CmpOp::Lt, Expr::var(loose), Expr::int(2));
                }
                1 if arity == 1 && columns[0] == INT && param.is_none() => {
                    clause.absent(rule, [Term::Var(clause.head(0))]);
                }
                2 if arity == 1 && columns[0] == INT && param.is_none() => {
                    let next = clause.exi(&format!("x{exi}"), INT);
                    clause.compare(
                        CmpOp::Eq,
                        Expr::var(next),
                        Expr::arith(
                            ArithOp::Add,
                            fol_logic::IntType::I64,
                            Expr::var(clause.head(0)),
                            Expr::int(1),
                        ),
                    );
                    clause.goal(rule, [next]);
                }
                _ => {}
            }
            b.add(clause);
        }
        rules.push(rule);
    }
    (b.finish(), rules)
}

fn column_spelling(ty: ColumnType) -> &'static str {
    match ty {
        ColumnType::Str => "str",
        ColumnType::Bol => "bol",
        ColumnType::Chr => "chr",
        ColumnType::Int(_) => "int",
    }
}

fn render_value(value: &Value) -> String {
    match value {
        Value::Str(text) => format!("{:?}", &**text),
        Value::Int(number) => number.to_string(),
        Value::Bol(flag) => flag.to_string(),
        Value::Chr(ch) => format!("{ch:?}"),
    }
}

fn render_term(clause: &fol_logic::Clause, term: &Term) -> String {
    match term {
        Term::Var(var) => clause.var(*var).name.clone().unwrap_or_default(),
        Term::Const(value) => render_value(value),
        Term::Wildcard => "_".to_string(),
    }
}

fn render_expr(program: &Program, clause: &fol_logic::Clause, expr: &Expr) -> String {
    match expr {
        Expr::Var(var) => clause.var(*var).name.clone().unwrap_or_default(),
        Expr::Const(value) => render_value(value),
        Expr::Neg { operand, .. } => format!("-({})", render_expr(program, clause, operand)),
        Expr::Arith { op, lhs, rhs, .. } => format!(
            "({} {} {})",
            render_expr(program, clause, lhs),
            op.symbol(),
            render_expr(program, clause, rhs)
        ),
        Expr::Call { function, args } => format!(
            "{}({})",
            program.function(*function).name,
            args.iter()
                .map(|arg| render_expr(program, clause, arg))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn render_goal(program: &Program, clause: &fol_logic::Clause, goal: &fol_logic::Goal) -> String {
    let args = goal
        .rel_args
        .iter()
        .map(|arg| program.relation(*arg).name.clone())
        .chain(goal.args.iter().map(|term| render_term(clause, term)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{}({args})", program.relation(goal.relation).name)
}

fn rel_type(columns: &[ColumnType]) -> String {
    format!(
        "rel[{}]",
        columns
            .iter()
            .map(|ty| column_spelling(*ty))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// The FOL source of a generated program, and the queries its `main` echoes:
/// each query's target, and `None` for a free column or a bound value.
type Query = (Target, Vec<Option<Value>>);

fn render_program(program: &Program, rules: &[RelId], rng: &mut Rng) -> (String, Vec<Query>) {
    let mut out = String::from(FUNCTIONS_FOL);
    for relation in &program.relations {
        let RelationKind::Facts(tuples) = &relation.kind else {
            continue;
        };
        let rendered = tuples
            .iter()
            .map(|tuple| {
                let values = tuple.iter().map(render_value).collect::<Vec<_>>();
                if values.len() == 1 {
                    values[0].clone()
                } else {
                    format!("{{ {} }}", values.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "con {}: {} = {{ {rendered} }};\n",
            relation.name,
            rel_type(&relation.column_types())
        ));
    }
    for id in rules {
        let relation = program.relation(*id);
        let rules = relation.rules().expect("a rule set");
        let mut params = rules
            .params
            .iter()
            .map(|param| {
                let p = program.relation(*param);
                format!("{}: {}", p.name, rel_type(&p.column_types()))
            })
            .collect::<Vec<_>>();
        params.extend(
            relation
                .columns
                .iter()
                .map(|column| format!("{}: {}", column.name, column_spelling(column.ty))),
        );
        out.push_str(&format!(
            "\nlog {}({}) = {{\n",
            relation.name,
            params.join("; ")
        ));
        for clause in &rules.clauses {
            let binders = clause.vars[relation.arity()..]
                .iter()
                .map(|var| {
                    format!(
                        "{}: {}, ",
                        var.name.clone().unwrap_or_default(),
                        column_spelling(var.ty)
                    )
                })
                .collect::<String>();
            let body = clause
                .body
                .iter()
                .map(|literal| match literal {
                    Literal::Goal(goal) => render_goal(program, clause, goal),
                    Literal::Not(goal) => format!("not {}", render_goal(program, clause, goal)),
                    Literal::Compare(compare) => format!(
                        "{} {} {}",
                        render_expr(program, clause, &compare.lhs),
                        compare.op.symbol(),
                        render_expr(program, clause, &compare.rhs)
                    ),
                })
                .collect::<Vec<_>>()
                .join(" and ");
            if binders.is_empty() {
                out.push_str(&format!("    {body};\n"));
            } else {
                out.push_str(&format!("    exi {binders}{body};\n"));
            }
        }
        out.push_str("};\n");
    }

    let mut queries = Vec::new();
    let mut main = String::from("\npro[] main(): int = {\n");
    for (index, id) in rules.iter().enumerate() {
        let relation = program.relation(*id);
        let arity = relation.arity();
        let mut rel_args = Vec::new();
        let mut targets = Vec::new();
        for slot in relation.params() {
            let wanted = program.relation(*slot).column_types();
            let fact = program
                .ids()
                .find(|candidate| {
                    matches!(program.relation(*candidate).kind, RelationKind::Facts(_))
                        && program.relation(*candidate).column_types() == wanted
                        && program.relation(*candidate).name.starts_with('f')
                })
                .expect("a generated parameter matches a fact base");
            rel_args.push(program.relation(fact).name.clone());
            targets.push(Target::rel(fact));
        }
        let target = Target::with(*id, targets);
        let prefix = rel_args
            .iter()
            .map(|arg| format!("{arg}, "))
            .collect::<String>();
        let columns = relation.column_types();
        let free = (0..arity).map(|_| "_").collect::<Vec<_>>().join(", ");
        let answer_type = if arity == 1 {
            format!("set[{}]", column_spelling(columns[0]))
        } else {
            rel_type(&columns)
        };
        main.push_str(&format!(
            "    .echo(\"Q{index}\");\n    var a{index}: {answer_type} = {}({prefix}{free});\n",
            relation.name
        ));
        if arity == 1 {
            main.push_str(&format!("    each (t in a{index}) {{ .echo(t); }};\n"));
        } else {
            main.push_str(&format!(
                "    each (t in a{index}) {{ .echo(t.c0); .echo(t.c1); }};\n"
            ));
        }
        queries.push((target.clone(), vec![None; arity]));
        let probe: Vec<Value> = columns.iter().map(|ty| value(rng, *ty)).collect();
        main.push_str(&format!(
            "    .echo(\"B{index}\");\n    if ({}({prefix}{})) {{ .echo(\"yes\"); }} else {{ .echo(\"no\"); }};\n",
            relation.name,
            probe.iter().map(render_value).collect::<Vec<_>>().join(", ")
        ));
        queries.push((target, probe.into_iter().map(Some).collect()));
    }
    main.push_str("    return 0;\n};\n");
    out.push_str(&main);
    (out, queries)
}

const BUILD_FOL: &str = "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"logic_e2e\", version = \"0.1.0\" });\n    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n    var graph = build.graph();\n    var app = graph.add_exe({ name = \"logic_e2e\", root = \"src/main.fol\", fol_model = \"memo\" });\n    graph.install(app);\n    graph.add_run(app);\n    return;\n};\n";

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && matches!(chars.peek(), Some('[')) {
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// Writes `source` as the root of a std-tier package and runs `folc code
/// <subcommand>` there.
fn compile(root: &Path, source: &str, args: &[&str]) -> (bool, String) {
    std::fs::create_dir_all(root.join("src")).expect("package root should be creatable");
    std::fs::create_dir_all(root.join(".git")).expect("workspace marker should be creatable");
    std::fs::write(root.join("build.fol"), BUILD_FOL).expect("build.fol should write");
    std::fs::write(root.join("src/main.fol"), source).expect("program should write");
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .arg("code")
        .args(args)
        .arg("--package-store-root")
        .arg(repo_root().join("lang/library"))
        .current_dir(root)
        .output()
        .expect("the compiler should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    (output.status.success(), text)
}

fn q_codes(text: &str) -> BTreeSet<String> {
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| {
            word.len() == 5
                && word.starts_with('Q')
                && word[1..].chars().all(|c| c.is_ascii_digit())
        })
        .map(str::to_string)
        .collect()
}

fn reference_answers(
    program: &Program,
    queries: &[Query],
) -> Result<Vec<Vec<String>>, fol_logic::CheckErrors> {
    let checked = check(program)?;
    let mut functions = Functions::new();
    functions.push(|args: &[Value]| args[0].as_int().map(|value| Value::Int(mix(value))));
    functions.push(|args: &[Value]| args[0].as_int().and_then(brk).map(Value::Int));
    functions.push(|args: &[Value]| args[0].as_int().and_then(big).map(Value::Int));
    functions.push(|args: &[Value]| args[0].as_int().and_then(hlf).map(Value::Int));
    let roots: Vec<Target> = queries.iter().map(|(target, _)| target.clone()).collect();
    let inputs = Inputs::new();
    let database = reference::evaluate(&checked, &inputs, &functions, &roots)
        .expect("the reference evaluates a checked program");
    let indexed = evaluate(
        &checked,
        &inputs,
        &functions,
        &roots,
        EvalOptions::default(),
    )
    .expect("the indexed evaluator runs the same checked program");
    assert_eq!(
        indexed.database(),
        database,
        "the indexed and naive evaluators disagreed"
    );
    Ok(queries
        .iter()
        .map(|(target, pattern)| {
            let extension = &database[target];
            if pattern.iter().all(Option::is_some) {
                let tuple: Vec<Value> = pattern.iter().flatten().cloned().collect();
                vec![if extension.contains(&tuple) {
                    "yes"
                } else {
                    "no"
                }
                .to_string()]
            } else {
                let mut rows: Vec<String> = extension
                    .iter()
                    .map(|tuple| {
                        tuple
                            .iter()
                            .map(|value| match value {
                                Value::Str(text) => text.to_string(),
                                other => other.to_string(),
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .collect();
                rows.sort();
                rows
            }
        })
        .collect())
}

/// The binary's echoed answers, one list of rows per query, in query order.
fn binary_answers(stdout: &str, queries: &[Query]) -> Vec<Vec<String>> {
    let lines: Vec<&str> = stdout.lines().collect();
    let mut answers = Vec::new();
    let mut position = 0;
    for (index, (_, pattern)) in queries.iter().enumerate() {
        let marker = if index % 2 == 0 {
            format!("Q{}", index / 2)
        } else {
            format!("B{}", index / 2)
        };
        assert_eq!(
            lines.get(position).copied(),
            Some(marker.as_str()),
            "query marker in:\n{stdout}"
        );
        position += 1;
        let mut values = Vec::new();
        while position < lines.len()
            && !lines[position].starts_with('Q')
            && !lines[position].starts_with('B')
        {
            values.push(lines[position].to_string());
            position += 1;
        }
        if pattern.iter().all(Option::is_some) {
            answers.push(values);
        } else {
            assert_eq!(
                values.len() % pattern.len(),
                0,
                "incomplete tuple in {marker}"
            );
            let mut rows: Vec<String> = values
                .chunks(pattern.len())
                .map(|chunk| chunk.join(" "))
                .collect();
            rows.sort();
            answers.push(rows);
        }
    }
    assert_eq!(position, lines.len(), "extra query output in:\n{stdout}");
    answers
}

#[test]
fn compiled_rule_sets_agree_with_the_reference_evaluator() {
    let cases: u64 = std::env::var("FOL_LOGIC_E2E_CASES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(12);
    let fixture = fol_testkit::TempFixture::new("fol_v5_logic_e2e");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let mut accepted = 0;
    let mut rejected = 0;
    let mut tuples = 0usize;
    for seed in 0..cases {
        let (program, rules) = generate(0x5eed_0000 + seed);
        let mut rng = Rng(seed);
        let (source, queries) = render_program(&program, &rules, &mut rng);
        let root = fixture.path().join(format!("case{seed}"));
        match reference_answers(&program, &queries) {
            Err(found) => {
                rejected += 1;
                let (ok, text) = compile(&root, &source, &["check"]);
                assert!(
                    !ok,
                    "seed {seed}: the checker rejects this program, folc accepted it:\n{source}"
                );
                let expected: BTreeSet<String> =
                    found.codes().into_iter().map(str::to_string).collect();
                assert_eq!(
                    q_codes(&text),
                    expected,
                    "seed {seed}: folc and the checker disagree on the Q-codes:\n{source}\n{text}"
                );
            }
            Ok(expected) => {
                accepted += 1;
                let build: &[&str] = if seed % 4 == 3 {
                    &["build", "--release"]
                } else {
                    &["build"]
                };
                let (ok, text) = compile(&root, &source, build);
                assert!(ok, "seed {seed}: should build:\n{source}\n{text}");
                let binary = root.join(".fol/install/bin/logic_e2e");
                let run = Command::new(&binary)
                    .output()
                    .expect("the program should run");
                assert!(
                    run.status.success(),
                    "seed {seed}: the program failed:\n{source}\n{}",
                    String::from_utf8_lossy(&run.stderr)
                );
                assert!(
                    run.stderr.is_empty(),
                    "seed {seed}: a clause call wrote to stderr:\n{source}\n{}",
                    String::from_utf8_lossy(&run.stderr)
                );
                let stdout = String::from_utf8_lossy(&run.stdout);
                let found = binary_answers(&stdout, &queries);
                tuples += expected.iter().map(Vec::len).sum::<usize>();
                assert_eq!(
                    found, expected,
                    "seed {seed}: the compiled program disagrees with the reference:\n{source}"
                );
            }
        }
    }
    let broken = BROKEN.load(Ordering::Relaxed);
    let nils = NILS.load(Ordering::Relaxed);
    eprintln!(
        "logic e2e: {accepted} programs compiled and answered like the reference ({tuples} answer rows, {broken} breaking clause calls, {nils} nil clause calls), {rejected} rejected with the checker's Q-codes"
    );
    assert!(
        accepted >= cases / 2,
        "too few generated programs were accepted to mean anything"
    );
    assert!(
        broken > 0,
        "no generated clause call broke, so breaking calls went untested"
    );
    assert!(
        nils > 0,
        "no generated clause call returned nil, so opt-returning calls went untested"
    );
}

struct ShardConfig {
    start: u64,
    compiled: u64,
    target: String,
    profile: String,
}

impl ShardConfig {
    fn read(path: &Path) -> Self {
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 4);
        Self {
            start: value["start"].as_u64().unwrap(),
            compiled: value["compiled"].as_u64().unwrap(),
            target: value["target"].as_str().unwrap().to_owned(),
            profile: value["profile"].as_str().unwrap().to_owned(),
        }
    }
}

fn shard_command(
    compiler: &Path,
    std_root: &Path,
    root: &Path,
    args: &[&str],
) -> std::process::Output {
    Command::new(compiler)
        .args(args)
        .arg("--std-root")
        .arg(std_root)
        .current_dir(root)
        .output()
        .expect("run the pinned FOL compiler")
}

fn record(case: &Path, kind: &str, output: &std::process::Output) {
    std::fs::write(case.join(format!("{kind}.stdout")), &output.stdout).unwrap();
    std::fs::write(case.join(format!("{kind}.stderr")), &output.stderr).unwrap();
}

#[test]
#[ignore = "the stress runner executes bounded shards with explicit tool selection"]
fn compiled_rule_campaign_shard() {
    let input = PathBuf::from(std::env::var_os("FOL_RULE_SHARD_INPUT").expect("shard input"));
    let compiler = PathBuf::from(std::env::var_os("FOL_RULE_SHARD_COMPILER").expect("compiler"));
    let std_root = PathBuf::from(std::env::var_os("FOL_RULE_SHARD_STD_ROOT").expect("stdlib"));
    let output = PathBuf::from(std::env::var_os("FOL_RULE_SHARD_EVIDENCE").expect("evidence"));
    let config = ShardConfig::read(&input);
    assert!((1..=64).contains(&config.compiled));
    assert!(matches!(
        config.target.as_str(),
        "x86_64-unknown-linux-gnu" | "x86_64-unknown-linux-musl"
    ));
    assert!(matches!(
        config.profile.as_str(),
        "debug" | "release-safe" | "release-fast" | "release-small"
    ));
    let end = config.start.checked_add(4 * config.compiled).unwrap();
    let fixture = fol_testkit::TempFixture::new("fol_v5_rule_shard");
    let root = fixture.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("build.fol"), BUILD_FOL).unwrap();
    std::fs::write(
        root.join("src/main.fol"),
        "pro[] main(): int = { return 0; };\n",
    )
    .unwrap();
    std::fs::create_dir_all(&output).unwrap();
    // Keep this path across candidates so unchanged dependencies stay warm.
    let fetch = shard_command(
        &compiler,
        &std_root,
        root,
        &["pack", "fetch", "--offline", "--output", "json"],
    );
    record(&output, "fetch", &fetch);
    assert!(
        fetch.status.success(),
        "offline fixture fetch failed: {fetch:?}"
    );

    let mut compiled = 0;
    let mut rejected = 0;
    let mut inventory = String::from("seed\tverdict\tanswer_rows\n");
    let began = Instant::now();
    for seed in config.start..end {
        let (program, rules) = generate(0x5eed_0000_u64.wrapping_add(seed));
        let (source, queries) = render_program(&program, &rules, &mut Rng(seed));
        let marker = format!("CASE-SEED {seed}");
        let source = source.replacen(
            "pro[] main(): int = {\n",
            &format!("pro[] main(): int = {{\n    .echo(\"{marker}\");\n"),
            1,
        );
        let case = output.join(format!("case-{seed}"));
        std::fs::create_dir(&case).unwrap();
        std::fs::write(case.join("input.fol"), &source).unwrap();
        std::fs::write(root.join("src/main.fol"), &source).unwrap();
        match reference_answers(&program, &queries) {
            Err(error) => {
                let check = shard_command(
                    &compiler,
                    &std_root,
                    root,
                    &[
                        "code",
                        "check",
                        "--locked",
                        "--recheck",
                        "--target",
                        &config.target,
                        "--output",
                        "json",
                    ],
                );
                record(&case, "check", &check);
                assert_eq!(
                    check.status.code(),
                    Some(1),
                    "seed {seed}: rejected IR must emit diagnostics"
                );
                assert!(check.stdout.is_empty());
                let expected: BTreeSet<String> =
                    error.codes().iter().map(ToString::to_string).collect();
                std::fs::write(
                    case.join("expected-qcodes.json"),
                    serde_json::to_vec(&expected).unwrap(),
                )
                .unwrap();
                let reported: serde_json::Value = serde_json::from_slice(&check.stderr).unwrap();
                let found: BTreeSet<_> = reported["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| row["severity"] == "Error")
                    .filter_map(|row| row["code"].as_str())
                    .map(str::to_owned)
                    .collect();
                assert_eq!(
                    found, expected,
                    "seed {seed}: compiler and rule checker disagreed"
                );
                inventory.push_str(&format!("{seed}\trejected\t0\n"));
                rejected += 1;
            }
            Ok(expected) => {
                let build = shard_command(
                    &compiler,
                    &std_root,
                    root,
                    &[
                        "code",
                        "build",
                        "--locked",
                        "--recheck",
                        "--target",
                        &config.target,
                        "--optimize",
                        &config.profile,
                        "--output",
                        "json",
                        if config.profile == "debug" {
                            "--debug"
                        } else {
                            "--release"
                        },
                    ],
                );
                record(&case, "build", &build);
                assert!(
                    build.status.success(),
                    "seed {seed}: accepted IR must compile: {build:?}"
                );
                let json: serde_json::Value = serde_json::from_slice(&build.stdout).unwrap();
                let binaries = json["artifacts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|item| item["kind"] == "binary")
                    .map(|item| item["path"].as_str().unwrap())
                    .collect::<Vec<_>>();
                let [path] = binaries.as_slice() else {
                    panic!("seed {seed}: exactly one executable required")
                };
                let binary = Path::new(path).canonicalize().unwrap();
                assert!(binary.starts_with(root.canonicalize().unwrap()));
                let digest = Command::new("sha256sum")
                    .arg("--")
                    .arg(&binary)
                    .output()
                    .unwrap();
                assert!(digest.status.success());
                let digest = std::str::from_utf8(&digest.stdout)
                    .unwrap()
                    .split_whitespace()
                    .next()
                    .unwrap();
                assert_eq!(digest.len(), 64);
                std::fs::write(case.join("product.sha256"), format!("{digest}\n")).unwrap();
                if compiled == 0 {
                    std::fs::copy(&binary, case.join("sample-product")).unwrap();
                }
                let invocation = Command::new(&binary).output().unwrap();
                record(&case, "run", &invocation);
                assert!(
                    invocation.status.success() && invocation.stderr.is_empty(),
                    "seed {seed}: compiled program failed: {invocation:?}"
                );
                let actual = std::str::from_utf8(&invocation.stdout)
                    .unwrap()
                    .strip_prefix(&format!("{marker}\n"))
                    .expect("executed product must identify its compiled seed");
                let found = binary_answers(actual, &queries);
                assert_eq!(found, expected, "seed {seed}: compiled execution disagreed");
                std::fs::write(
                    case.join("expected.json"),
                    serde_json::to_vec(&expected).unwrap(),
                )
                .unwrap();
                inventory.push_str(&format!(
                    "{seed}\tcompiled\t{}\n",
                    expected.iter().map(Vec::len).sum::<usize>()
                ));
                compiled += 1;
                if compiled == config.compiled {
                    break;
                }
            }
        }
    }
    assert_eq!(compiled, config.compiled);
    std::fs::write(output.join("inventory.tsv"), inventory).unwrap();
    println!(
        "compiled-rule-shard start={} compiled={compiled} rejected={rejected} elapsed_ms={}",
        config.start,
        began.elapsed().as_millis()
    );
}

const CLOSURE_FOL: &str = "log reach(edges: rel[int, int]; a, b: int) = {\n    edges(a, b);\n    exi m: int, edges(a, m) and reach(edges, m, b);\n};\n\npro[] main(): int = {\n    var[mut] edges: rel[int, int] = {};\n    var[mut] seed: int = 2026;\n    loop (edges.len() < 10000) {\n        seed = (seed * 1103515245 + 12345) % 2147483648;\n        var from: int = (seed / 65536) % 1000;\n        seed = (seed * 1103515245 + 12345) % 2147483648;\n        var to: int = (seed / 65536) % 1000;\n        edges.add(from, to);\n    };\n    var closure: rel[int, int] = reach(edges, _, _);\n    .echo(closure.len());\n    return 0;\n};\n";

/// The same 10,000 edges `CLOSURE_FOL` builds.
fn closure_edges() -> Vec<(i64, i64)> {
    let mut seed: i64 = 2026;
    let mut edges = BTreeSet::new();
    while edges.len() < 10_000 {
        seed = (seed * 1_103_515_245 + 12_345) % 2_147_483_648;
        let from = (seed / 65_536) % 1000;
        seed = (seed * 1_103_515_245 + 12_345) % 2_147_483_648;
        let to = (seed / 65_536) % 1000;
        edges.insert((from, to));
    }
    edges.into_iter().collect()
}

/// The hand-written semi-naive loop of `fol-runtime/tests/logic.rs`.
fn reach_baseline(edges: &[(i64, i64)], nodes: usize) -> usize {
    let mut predecessors: Vec<Vec<i64>> = vec![Vec::new(); nodes];
    for &(a, m) in edges {
        predecessors[m as usize].push(a);
    }
    let mut known: std::collections::HashSet<(i64, i64)> = edges.iter().copied().collect();
    let mut delta: Vec<(i64, i64)> = known.iter().copied().collect();
    while !delta.is_empty() {
        let mut next = Vec::new();
        for &(m, b) in &delta {
            for &a in &predecessors[m as usize] {
                if known.insert((a, b)) {
                    next.push((a, b));
                }
            }
        }
        delta = next;
    }
    known.len()
}

/// The L4 budget: a compiled FOL closure over 10,000 edges against the
/// hand-written loop. Release only: a debug binary measures the debug build.
#[test]
fn transitive_closure_stays_within_its_budget() {
    if cfg!(debug_assertions) {
        eprintln!("transitive closure budget: skipped in a debug build; `make test-logic` runs it in release");
        return;
    }
    let fixture = fol_testkit::TempFixture::new("fol_v5_logic_closure");
    let root = fixture.path().join("closure");
    let (ok, text) = compile(&root, CLOSURE_FOL, &["build", "--release"]);
    assert!(ok, "the closure program should build:\n{text}");
    let binary = root.join(".fol/install/bin/logic_e2e");

    let mut compiled = Duration::MAX;
    let mut printed = String::new();
    for _ in 0..3 {
        let started = Instant::now();
        let run = Command::new(&binary)
            .output()
            .expect("the closure should run");
        compiled = compiled.min(started.elapsed());
        assert!(run.status.success(), "the closure program failed");
        printed = String::from_utf8_lossy(&run.stdout).trim().to_string();
    }
    let edges = closure_edges();
    let mut hand = Duration::MAX;
    let mut expected = 0;
    for _ in 0..3 {
        let started = Instant::now();
        expected = reach_baseline(&edges, 1000);
        hand = hand.min(started.elapsed());
    }
    assert_eq!(
        printed,
        expected.to_string(),
        "the compiled closure has the wrong size"
    );
    let ratio = compiled.as_secs_f64() / hand.as_secs_f64();
    eprintln!(
        "transitive closure: 10000 edges -> {expected} tuples; compiled FOL {compiled:?} (whole process), hand-written loop {hand:?}, ratio {ratio:.2}"
    );
    assert!(
        ratio <= BUDGET_RATIO,
        "the compiled closure is {ratio:.2}x the hand-written loop, over its {BUDGET_RATIO}x budget"
    );
}

/// The compiled closure may take at most this many times the hand-written
/// loop's time.
const BUDGET_RATIO: f64 = 5.0;

/// `tuples` two-column tuples added one at a time, then one `each` over them
/// that checks every tuple it visits.
fn each_fol(tuples: usize) -> String {
    format!(
        "pro[] main(): int = {{\n    var[mut] items: rel[int, int] = {{}};\n    var[mut] i: int = 0;\n    loop (i < {tuples}) {{\n        items.add(i, i + 1);\n        i = i + 1;\n    }};\n    var[mut] total: int = 0;\n    var[mut] seen: int = 0;\n    each (t in items) {{\n        if (t.c0 == seen) {{\n            total = total + t.c1 - t.c0;\n        }};\n        seen = seen + 1;\n    }};\n    if (total == {tuples}) {{\n        return 0;\n    }};\n    return 1;\n}};\n"
    )
}

/// The G2 budget: an `each` loop over 64,000 tuples may cost at most
/// `EACH_GROWTH` times the loop over 16,000, where a linear loop costs 4 times
/// and a quadratic one 16. Release only, like the closure budget.
#[test]
fn each_over_a_relation_stays_linear() {
    if cfg!(debug_assertions) {
        eprintln!("each budget: skipped in a debug build; `make test-logic` runs it in release");
        return;
    }
    let fixture = fol_testkit::TempFixture::new("fol_v5_logic_each");
    let mut timings = Vec::new();
    for tuples in [16_000usize, 64_000] {
        let root = fixture.path().join(format!("each{tuples}"));
        let (ok, text) = compile(&root, &each_fol(tuples), &["build", "--release"]);
        assert!(
            ok,
            "the each program over {tuples} tuples should build:\n{text}"
        );
        let binary = root.join(".fol/install/bin/logic_e2e");
        let mut best = Duration::MAX;
        for _ in 0..9 {
            let started = Instant::now();
            let run = Command::new(&binary)
                .output()
                .expect("the each program should run");
            best = best.min(started.elapsed());
            assert!(
                run.status.success(),
                "the each loop over {tuples} tuples visited the wrong tuples"
            );
        }
        timings.push((tuples, best));
    }
    eprintln!("each over a relation (whole process): {timings:?}");
    let ratio = timings[1].1.as_secs_f64() / timings[0].1.as_secs_f64();
    assert!(
        ratio <= EACH_GROWTH,
        "going from {} to {} tuples cost {ratio:.2}x, over the {EACH_GROWTH}x budget",
        timings[0].0,
        timings[1].0
    );
}

/// How much four times the tuples of an `each` loop may cost.
const EACH_GROWTH: f64 = 10.0;
