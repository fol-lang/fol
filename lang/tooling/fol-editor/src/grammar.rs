//! Tree-sitter grammar specification and JSON generator for FOL.

pub const SOURCE_KIND_NAMES: &[&str] = &["loc", "pkg", "asm"];
pub const CONTAINER_TYPE_NAMES: &[&str] = &["arr", "vec", "seq", "set", "map", "rel"];
pub const SHELL_TYPE_NAMES: &[&str] = &["opt", "err"];

const EXTRA_SOURCE_KINDS: &[&str] = &["mod"];
const EXTRA_CONTAINER_TYPES: &[&str] = &["mat"];
const SCHEMA_URL: &str =
    "https://tree-sitter.github.io/tree-sitter/assets/schemas/grammar.schema.json";

#[derive(Clone)]
enum Rule {
    String(&'static str),
    Pattern(&'static str),
    Symbol(&'static str),
    Blank,
    Token(Box<Rule>),
    Repeat(Box<Rule>),
    Repeat1(Box<Rule>),
    Seq(Vec<Rule>),
    Choice(Vec<Rule>),
    Field(&'static str, Box<Rule>),
    Alias {
        content: Box<Rule>,
        value: &'static str,
        named: bool,
    },
    Prec(i32, Box<Rule>),
    PrecLeft(i32, Box<Rule>),
    PrecRight(i32, Box<Rule>),
    PrecDynamic(i32, Box<Rule>),
}

fn s(value: &'static str) -> Rule {
    Rule::String(value)
}

fn pat(value: &'static str) -> Rule {
    Rule::Pattern(value)
}

fn sym(name: &'static str) -> Rule {
    Rule::Symbol(name)
}

fn blank() -> Rule {
    Rule::Blank
}

fn tok(content: Rule) -> Rule {
    Rule::Token(Box::new(content))
}

fn rep(content: Rule) -> Rule {
    Rule::Repeat(Box::new(content))
}

fn rep1(content: Rule) -> Rule {
    Rule::Repeat1(Box::new(content))
}

fn seq(members: impl Into<Vec<Rule>>) -> Rule {
    Rule::Seq(members.into())
}

fn choice(members: impl Into<Vec<Rule>>) -> Rule {
    Rule::Choice(members.into())
}

fn opt(content: Rule) -> Rule {
    choice([content, blank()])
}

fn field(name: &'static str, content: Rule) -> Rule {
    Rule::Field(name, Box::new(content))
}

fn alias(content: Rule, value: &'static str) -> Rule {
    Rule::Alias {
        content: Box::new(content),
        value,
        named: true,
    }
}

fn prec(value: i32, content: Rule) -> Rule {
    Rule::Prec(value, Box::new(content))
}

fn prec_left(value: i32, content: Rule) -> Rule {
    Rule::PrecLeft(value, Box::new(content))
}

fn prec_right(value: i32, content: Rule) -> Rule {
    Rule::PrecRight(value, Box::new(content))
}

fn prec_dyn(value: i32, content: Rule) -> Rule {
    Rule::PrecDynamic(value, Box::new(content))
}

fn sep1(item: Rule, separator: Rule) -> Rule {
    seq([item.clone(), rep(seq([separator, item]))])
}

fn sep1_trail(item: Rule, separator: Rule) -> Rule {
    seq([
        item.clone(),
        rep(seq([separator.clone(), item])),
        opt(separator),
    ])
}

fn routine_keyword(variants: [&'static str; 7]) -> Rule {
    choice(variants.into_iter().map(s).collect::<Vec<_>>())
}

fn lhs_expr() -> Rule {
    choice([sym("expr_atom"), sym("unary_expr"), sym("ownership_op")])
}

/// `seg` or `def` as the name of something that is declared. A parameter takes
/// no other keyword: the next declaration then ends an unclosed list.
fn declared_word() -> Rule {
    alias(sym("declared_word"), "keyword_name")
}

/// A declaration word that is an ordinary name where a value is read.
fn contextual_name() -> Rule {
    alias(sym("contextual_name"), "identifier")
}

struct GrammarSpec {
    rules: Vec<(&'static str, Rule)>,
    extras: Vec<Rule>,
    conflicts: Vec<Vec<&'static str>>,
    inline: Vec<&'static str>,
    supertypes: Vec<&'static str>,
}

impl GrammarSpec {
    fn new() -> Self {
        Self {
            rules: Vec::new(),
            extras: Vec::new(),
            conflicts: Vec::new(),
            inline: Vec::new(),
            supertypes: Vec::new(),
        }
    }

    fn rule(&mut self, name: &'static str, body: Rule) {
        self.rules.push((name, body));
    }

    fn conflict(&mut self, symbols: &[&'static str]) {
        self.conflicts.push(symbols.to_vec());
    }
}

fn build_spec() -> GrammarSpec {
    let mut g = GrammarSpec::new();
    g.extras = vec![pat("\\s"), sym("comment"), sym("doc_comment")];
    g.inline = vec![
        "_comma_or_semi",
        "_container_receiver",
        "_quoted_literal",
        "_ident_or_quoted",
        "_any_name",
        "_param_list",
        "_param_names",
    ];

    add_declaration_rules(&mut g);
    add_logic_and_proof_rules(&mut g);
    add_type_rules(&mut g);
    add_statement_rules(&mut g);
    add_expression_rules(&mut g);
    add_shared_helpers(&mut g);
    add_token_rules(&mut g);
    add_conflicts(&mut g);

    g
}

fn add_shared_helpers(g: &mut GrammarSpec) {
    g.rule("_comma_or_semi", choice([s(","), s(";")]));
    g.rule(
        "_quoted_literal",
        choice([
            sym("string_literal"),
            sym("raw_string_literal"),
            sym("char_literal"),
        ]),
    );
    g.rule(
        "_ident_or_quoted",
        choice([
            sym("identifier"),
            sym("string_literal"),
            sym("raw_string_literal"),
            sym("char_literal"),
        ]),
    );
    g.rule(
        "_any_name",
        choice([
            sym("identifier"),
            sym("string_literal"),
            sym("raw_string_literal"),
            sym("keyword_name"),
            declared_word(),
            sym("char_literal"),
        ]),
    );
    g.rule(
        "_fun_sigil_kw",
        choice([
            s("+fun"),
            s("-fun"),
            s("~fun"),
            s("!fun"),
            s("?fun"),
            s("@fun"),
        ]),
    );
    g.rule(
        "_pro_sigil_kw",
        choice([
            s("+pro"),
            s("-pro"),
            s("~pro"),
            s("!pro"),
            s("?pro"),
            s("@pro"),
        ]),
    );
    g.rule(
        "_log_kw",
        routine_keyword(["log", "+log", "-log", "~log", "!log", "?log", "@log"]),
    );
    g.rule(
        "_return_and_error_type",
        choice([
            seq([sym("return_type"), opt(sym("error_type"))]),
            sym("error_type"),
        ]),
    );
    g.rule(
        "_routine_sig_tail",
        choice([
            seq([
                sym("routine_capture_list"),
                opt(sym("_return_and_error_type")),
            ]),
            sym("_return_and_error_type"),
        ]),
    );
    g.rule(
        "_routine_flow_rhs",
        choice([
            seq([
                s("="),
                opt(seq([sym("params"), opt(sym("routine_capture_list"))])),
                sym("flow_body"),
            ]),
            sym("flow_body"),
        ]),
    );
    g.rule(
        "_plain_routine_body",
        seq([
            field("name", sym("_any_name")),
            opt(field("generics", sym("generic_params"))),
            choice([
                seq([
                    sym("params"),
                    opt(sym("_routine_sig_tail")),
                    s("="),
                    sym("block"),
                ]),
                prec_dyn(
                    -1,
                    seq([
                        opt(sym("_return_and_error_type")),
                        sym("_routine_flow_rhs"),
                        opt(sym("inquiry_block")),
                    ]),
                ),
            ]),
        ]),
    );
    g.rule(
        "_nested_routine_body",
        seq([
            field("name", sym("_any_name")),
            opt(field("generics", sym("generic_params"))),
            choice([
                seq([
                    sym("params"),
                    opt(sym("_routine_sig_tail")),
                    s("="),
                    sym("block"),
                ]),
                prec_dyn(
                    -1,
                    seq([opt(sym("_return_and_error_type")), sym("_routine_flow_rhs")]),
                ),
            ]),
        ]),
    );
    g.rule(
        "_type_body_rhs",
        prec_right(
            0,
            choice([
                seq([
                    choice([sym("record_type"), sym("entry_type"), sym("object_type")]),
                    opt(seq([s("="), sym("type_block")])),
                ]),
                sym("type_block"),
                field("target", sym("type_expr")),
            ]),
        ),
    );
    g.rule(
        "_bin_op",
        choice([
            s("=="),
            s("!="),
            s("<="),
            s(">="),
            s("<"),
            s(">"),
            s("&&"),
            s("+"),
            s("-"),
            s("*"),
            s("/"),
            s("%"),
            s("^"),
            s("or"),
            s("xor"),
            s("nor"),
            s("and"),
            s("nand"),
            s("is"),
            s("has"),
            s("in"),
            s("on"),
            s("of"),
            s("at"),
            s("<->"),
        ]),
    );
    g.rule(
        "_compound_assign_op",
        choice([s("+="), s("-="), s("*="), s("/="), s("%="), s("^=")]),
    );
    g.rule(
        "_container_receiver",
        choice([
            sym("identifier"),
            contextual_name(),
            sym("qualified_path"),
            sym("field_access"),
            sym("channel_access"),
            sym("index_access"),
            sym("call_expr"),
            sym("paren_expr"),
        ]),
    );
    g.rule(
        "_arm_non_expr_body",
        choice([
            sym("pipe_assignment_stage"),
            sym("block"),
            sym("break_stmt"),
            sym("yield_stmt"),
            sym("return_stmt"),
            sym("var_decl"),
            sym("con_decl"),
            sym("lab_decl"),
            sym("if_stmt"),
            sym("each_stmt"),
            sym("while_stmt"),
            sym("typ_decl"),
            sym("std_decl"),
            sym("ali_decl"),
            sym("def_decl"),
            sym("seg_decl"),
            sym("use_decl"),
            alias(sym("nested_fun_decl"), "fun_decl"),
            alias(sym("nested_pro_decl"), "pro_decl"),
        ]),
    );
    g.rule(
        "_arm_arrow_body",
        prec_right(
            0,
            seq([
                choice([s("->"), s("=>")]),
                choice([sym("expr"), sym("_arm_non_expr_body")]),
                opt(s(";")),
            ]),
        ),
    );
    g.rule(
        "_pipe_non_expr_stage",
        choice([
            sym("pipe_assignment_stage"),
            sym("var_decl"),
            sym("con_decl"),
            sym("lab_decl"),
            sym("block"),
            sym("use_decl"),
            sym("ali_decl"),
            sym("def_decl"),
            sym("if_stmt"),
            sym("while_stmt"),
            sym("yield_stmt"),
            sym("break_stmt"),
            alias(sym("report_value"), "report_stmt"),
            sym("return_stmt"),
            sym("panic_stmt"),
            alias(sym("nested_fun_decl"), "fun_decl"),
            alias(sym("nested_pro_decl"), "pro_decl"),
            sym("pipe_test_stage"),
        ]),
    );
    g.rule("_expr_list", sep1_trail(sym("expr"), sym("_comma_or_semi")));
}

fn add_declaration_rules(g: &mut GrammarSpec) {
    g.rule(
        "source_file",
        seq([rep(choice([sym("_top_level_item"), s(";")]))]),
    );
    g.rule(
        "_top_level_item",
        choice([
            sym("use_decl"),
            sym("var_decl"),
            sym("con_decl"),
            sym("lab_decl"),
            sym("fun_decl"),
            sym("pro_decl"),
            sym("log_decl"),
            sym("asm_decl"),
            seq([sym("thm_decl"), s(";")]),
            sym("typ_decl"),
            sym("ali_decl"),
            sym("def_decl"),
            sym("seg_decl"),
            sym("std_decl"),
            sym("comment"),
            sym("doc_comment"),
        ]),
    );

    let use_opt_item = choice([sym("identifier"), s("std"), s("+"), s("-")]);
    g.rule(
        "_use_options",
        seq([
            s("["),
            opt(sep1_trail(use_opt_item, sym("_comma_or_semi"))),
            s("]"),
        ]),
    );
    g.rule("_use_names", sep1(field("name", sym("_any_name")), s(",")));
    g.rule(
        "_use_targets",
        prec_right(
            0,
            sep1(
                seq([s("{"), field("target", sym("_quoted_literal")), s("}")]),
                s(","),
            ),
        ),
    );
    g.rule(
        "use_decl",
        seq([
            s("use"),
            opt(sym("_use_options")),
            sym("_use_names"),
            opt(s(":")),
            field("source_kind", sym("source_kind")),
            s("="),
            sym("_use_targets"),
        ]),
    );

    let sigil = choice([s("+"), s("-"), s("~"), s("!"), s("?"), s("@")]);
    g.rule(
        "_var_sigil_kw",
        choice([
            s("+var"),
            s("~var"),
            s("-var"),
            s("!var"),
            s("?var"),
            s("@var"),
            seq([sigil.clone(), s("var")]),
        ]),
    );
    g.rule(
        "_var_entries",
        prec_right(
            0,
            choice([
                seq([
                    s("("),
                    sep1_trail(sym("_var_entry"), sym("_comma_or_semi")),
                    s(")"),
                ]),
                sep1(sym("_var_entry"), s(",")),
            ]),
        ),
    );
    g.rule(
        "var_decl",
        prec_right(
            0,
            seq([
                choice([s("var"), sym("_var_sigil_kw")]),
                opt(field("modifiers", sym("decl_modifiers"))),
                sym("_var_entries"),
            ]),
        ),
    );
    g.rule("_con_sigil_kw", choice([s("-con"), seq([sigil, s("con")])]));
    g.rule(
        "_con_extra_names",
        rep1(seq([field("name", sym("_any_name")), s(",")])),
    );
    g.rule(
        "con_decl",
        seq([
            choice([s("con"), sym("_con_sigil_kw")]),
            opt(field("modifiers", sym("decl_modifiers"))),
            opt(sym("_con_extra_names")),
            sym("typed_binding"),
            s("="),
            field("value", sym("expr")),
        ]),
    );
    g.rule(
        "lab_decl",
        seq([
            s("lab"),
            opt(field("modifiers", sym("decl_modifiers"))),
            sym("_var_entry"),
        ]),
    );

    g.rule(
        "fun_decl",
        seq([
            choice([s("fun"), sym("_fun_sigil_kw")]),
            choice([
                seq([
                    opt(field("modifiers", sym("decl_modifiers"))),
                    field(
                        "declaration",
                        choice([sym("plain_fun_decl"), sym("method_decl")]),
                    ),
                ]),
                seq([
                    field("modifiers", alias(sym("ghost_modifiers"), "decl_modifiers")),
                    field(
                        "declaration",
                        alias(sym("ghost_fun_decl"), "plain_fun_decl"),
                    ),
                ]),
            ]),
        ]),
    );
    g.rule(
        "ghost_modifiers",
        seq([
            s("["),
            alias(sym("ghost_modifier_list"), "modifier_list"),
            s("]"),
        ]),
    );
    g.rule(
        "ghost_fun_decl",
        seq([
            field("name", sym("identifier")),
            opt(field("generics", sym("generic_params"))),
            sym("params"),
            opt(sym("return_type")),
            s("="),
            field("body", sym("expr")),
        ]),
    );
    g.rule(
        "pro_decl",
        seq([
            choice([s("pro"), sym("_pro_sigil_kw")]),
            opt(field("modifiers", sym("decl_modifiers"))),
            field(
                "declaration",
                choice([sym("plain_pro_decl"), sym("method_decl")]),
            ),
        ]),
    );
    g.rule(
        "log_decl",
        seq([
            sym("_log_kw"),
            opt(field("modifiers", sym("decl_modifiers"))),
            field("declaration", sym("plain_log_decl")),
        ]),
    );
    g.rule(
        "asm_decl",
        seq([
            s("asm"),
            opt(field("modifiers", sym("decl_modifiers"))),
            field("name", sym("_any_name")),
            sym("params"),
            opt(sym("return_type")),
            s("="),
            choice([sym("asm_dispatch_block"), prec(-1, sym("asm_raw_block"))]),
        ]),
    );
    g.rule(
        "asm_dispatch_block",
        seq([
            s("{"),
            rep1(choice([sym("asm_target_arm"), sym("asm_fallback_arm")])),
            s("}"),
        ]),
    );
    g.rule(
        "asm_target_arm",
        seq([
            field("arch", sym("asm_arch_name")),
            rep(seq([s("+"), field("feature", sym("asm_feature_name"))])),
            s("="),
            field("body", sym("asm_raw_block")),
            opt(s(";")),
        ]),
    );
    g.rule(
        "asm_fallback_arm",
        seq([
            s("fallback"),
            s("="),
            field("body", sym("block")),
            opt(s(";")),
        ]),
    );
    g.rule(
        "asm_arch_name",
        choice([
            s("x86_64"),
            s("x64"),
            s("amd64"),
            s("aarch64"),
            s("arm64"),
            s("riscv64"),
            s("rv64"),
            s("riscv64gc"),
        ]),
    );
    g.rule(
        "asm_feature_name",
        tok(pat("[A-Za-z_][A-Za-z0-9_]*(\\.[0-9]+)?")),
    );
    g.rule(
        "asm_raw_block",
        seq([
            s("{"),
            rep(choice([
                sym("asm_param"),
                sym("asm_label"),
                sym("asm_symbol"),
                sym("identifier"),
                sym("asm_raw_token"),
                sym("asm_raw_block"),
            ])),
            s("}"),
        ]),
    );
    g.rule("asm_param", tok(pat("\\$[A-Za-z_][A-Za-z0-9_]*")));
    g.rule("asm_label", tok(pat("\\.[A-Za-z_][A-Za-z0-9_]*:")));
    g.rule("asm_symbol", tok(pat("@[A-Za-z_][A-Za-z0-9_]*")));
    g.rule("asm_raw_token", tok(prec(-1, pat("[^{}/\\s$@]+|[/$@]"))));
    g.rule(
        "_typ_names",
        sep1(field("name", sym("_ident_or_quoted")), s(",")),
    );
    g.rule(
        "_typ_rhs_list",
        prec_right(0, sep1(sym("_type_body_rhs"), s(","))),
    );
    g.rule(
        "_typ_group_entries",
        sep1_trail(sym("typ_group_entry"), sym("_comma_or_semi")),
    );
    g.rule(
        "typ_decl",
        seq([
            s("typ"),
            opt(field("modifiers", sym("decl_modifiers"))),
            choice([
                seq([s("("), sym("_typ_group_entries"), s(")")]),
                seq([
                    sym("_typ_names"),
                    opt(field(
                        "generics",
                        choice([sym("generic_params"), sym("bracket_generic_params")]),
                    )),
                    opt(field("contracts", sym("type_contract_claims"))),
                    s(":"),
                    sym("_typ_rhs_list"),
                ]),
            ]),
        ]),
    );
    g.rule("declaration_name", sym("_ident_or_quoted"));
    g.rule(
        "ali_decl",
        seq([
            s("ali"),
            opt(field("modifiers", sym("decl_modifiers"))),
            field("name", sym("_ident_or_quoted")),
            s(":"),
            field("target", sym("type_expr")),
        ]),
    );
    g.rule(
        "_def_init",
        seq([s("="), choice([sym("module_scope"), sym("expr")])]),
    );
    g.rule(
        "def_decl",
        prec_right(
            0,
            seq([
                s("def"),
                opt(field("modifiers", sym("decl_modifiers"))),
                field("name", sym("_any_name")),
                opt(sym("params")),
                s(":"),
                field("def_type", sym("type_expr")),
                opt(sym("_def_init")),
            ]),
        ),
    );
    g.rule(
        "seg_decl",
        prec_right(
            0,
            seq([
                s("seg"),
                opt(field("modifiers", sym("decl_modifiers"))),
                field("name", sym("_any_name")),
                s(":"),
                field("seg_type", sym("type_expr")),
                opt(seq([s("="), sym("module_scope")])),
            ]),
        ),
    );
    g.rule(
        "_std_kind",
        seq([
            field("kind", choice([s("pro"), s("blu"), s("ext")])),
            opt(sym("decl_modifiers")),
        ]),
    );
    g.rule(
        "std_decl",
        seq([
            s("std"),
            opt(field("modifiers", sym("decl_modifiers"))),
            field("name", sym("_ident_or_quoted")),
            opt(field("generics", sym("generic_params"))),
            s(":"),
            sym("_std_kind"),
            s("="),
            sym("standard_block"),
        ]),
    );

    let source_kind_kw = choice(
        SOURCE_KIND_NAMES
            .iter()
            .chain(EXTRA_SOURCE_KINDS.iter())
            .copied()
            .map(s)
            .collect::<Vec<_>>(),
    );
    let source_kind_arg = choice([s("std"), sym("type_expr")]);
    g.rule(
        "_source_kind_args",
        seq([
            s("["),
            sep1_trail(source_kind_arg, sym("_comma_or_semi")),
            s("]"),
        ]),
    );
    g.rule(
        "source_kind",
        choice([
            seq([source_kind_kw.clone(), opt(sym("_source_kind_args"))]),
            sym("type_expr"),
            seq([
                source_kind_kw,
                rep1(seq([s("::"), sym("_ident_or_quoted")])),
            ]),
        ]),
    );

    g.rule(
        "decl_modifiers",
        seq([
            s("["),
            choice([sym("variant_tag"), sym("modifier_list"), blank()]),
            s("]"),
        ]),
    );
    g.rule(
        "modifier_list",
        sep1_trail(sym("_modifier_item"), sym("_modifier_sep")),
    );
    g.rule(
        "ghost_modifier_list",
        seq([
            rep(seq([sym("_modifier_item"), sym("_modifier_sep")])),
            s("gho"),
            rep(seq([sym("_modifier_sep"), sym("_modifier_item")])),
            opt(sym("_modifier_sep")),
        ]),
    );
    g.rule("_modifier_sep", sym("_comma_or_semi"));
    g.rule(
        "_modifier_item",
        choice([
            sym("modifier_value"),
            sym("identifier"),
            s("+"),
            s("-"),
            sym("keyword_name"),
            declared_word(),
            s("?"),
            s("!"),
        ]),
    );
    g.rule(
        "modifier_value",
        seq([
            field("name", sym("identifier")),
            s("="),
            field("value", sym("expr")),
        ]),
    );
    g.rule(
        "typed_binding",
        seq([
            field("name", sym("_any_name")),
            opt(seq([s(":"), field("type", sym("type_expr"))])),
        ]),
    );

    g.rule("plain_fun_decl", sym("_plain_routine_body"));
    g.rule("plain_pro_decl", sym("_plain_routine_body"));
    g.rule(
        "plain_log_decl",
        seq([
            field("name", sym("_any_name")),
            opt(field("generics", sym("generic_params"))),
            sym("params"),
            s("="),
            field("body", sym("log_body")),
        ]),
    );
    g.rule(
        "method_decl",
        seq([
            sym("receiver"),
            field("name", sym("_any_name")),
            opt(field("generics", sym("generic_params"))),
            sym("params"),
            opt(sym("_routine_sig_tail")),
            s("="),
            sym("block"),
        ]),
    );
    g.rule(
        "receiver",
        seq([
            s("("),
            choice([
                sym("type_expr"),
                seq([
                    field("base", choice([sym("qualified_path"), sym("identifier")])),
                    s("["),
                    opt(sym("_generic_type_args")),
                    s("]"),
                    field("modifiers", sym("decl_modifiers")),
                ]),
            ]),
            s(")"),
        ]),
    );
    g.rule(
        "_generic_param_list",
        sep1_trail(sym("generic_param"), sym("_comma_or_semi")),
    );
    g.rule(
        "generic_params",
        seq([s("("), opt(sym("_generic_param_list")), s(")")]),
    );
    g.rule(
        "_generic_constraints",
        seq([s(":"), sep1(field("constraint", sym("type_expr")), s("+"))]),
    );
    g.rule(
        "generic_param",
        seq([
            field("name", sym("_any_name")),
            opt(sym("_generic_constraints")),
        ]),
    );
    g.rule(
        "_contract_claim_list",
        sep1_trail(sym("type_expr"), sym("_comma_or_semi")),
    );
    g.rule(
        "type_contract_claims",
        seq([s("("), opt(sym("_contract_claim_list")), s(")")]),
    );
    g.rule(
        "_param_list",
        sep1_trail(sym("param"), sym("_comma_or_semi")),
    );
    g.rule("params", seq([s("("), opt(sym("_param_list")), s(")")]));
    g.rule(
        "_param_names",
        sep1(
            field("name", choice([sym("_ident_or_quoted"), declared_word()])),
            s(","),
        ),
    );
    g.rule(
        "_param_default",
        seq([s("="), field("default", sym("expr"))]),
    );
    g.rule(
        "param",
        choice([
            seq([
                sym("_param_names"),
                opt(field("options", sym("parameter_options"))),
                s(":"),
                opt(s("...")),
                field("type", sym("type_expr")),
                opt(sym("_param_default")),
            ]),
            field("type", sym("function_type")),
        ]),
    );
    let param_opt = seq([
        choice([s("bor"), s("mut")]),
        opt(seq([s("="), sym("identifier")])),
    ]);
    g.rule("_param_opt", param_opt);
    g.rule(
        "parameter_options",
        seq([
            s("["),
            sep1(sym("_param_opt"), sym("_comma_or_semi")),
            s("]"),
        ]),
    );
    g.rule("return_type", seq([s(":"), sym("type_expr")]));
    g.rule("error_type", seq([s("/"), sym("type_expr")]));

    g.rule(
        "typ_group_entry",
        seq([
            field("name", sym("_ident_or_quoted")),
            opt(field("generics", sym("generic_params"))),
            opt(field("contracts", sym("type_contract_claims"))),
            s(":"),
            sym("_type_body_rhs"),
        ]),
    );
    g.rule(
        "_standard_member",
        seq([
            opt(choice([s("+"), s("-")])),
            choice([
                sym("standard_requirement"),
                sym("standard_field_requirement"),
                sym("con_decl"),
                sym("ali_decl"),
                sym("typ_decl"),
            ]),
        ]),
    );
    g.rule(
        "standard_block",
        seq([
            s("{"),
            rep(choice([
                sym("_standard_member"),
                seq([sym("thm_decl"), s(";")]),
                s(";"),
                s(","),
                sym("comment"),
                sym("doc_comment"),
            ])),
            s("}"),
        ]),
    );
    g.rule(
        "standard_requirement",
        seq([
            choice([s("fun"), s("pro")]),
            opt(field("modifiers", sym("decl_modifiers"))),
            field("name", sym("identifier")),
            sym("params"),
            opt(sym("_return_and_error_type")),
            choice([seq([s("="), sym("block")]), s(";")]),
        ]),
    );
    g.rule(
        "standard_field_requirement",
        seq([
            s("var"),
            opt(field("modifiers", sym("decl_modifiers"))),
            field("name", sym("identifier")),
            s(":"),
            field("type", sym("type_expr")),
            s(";"),
        ]),
    );
    g.rule(
        "module_scope",
        seq([
            s("{"),
            rep(choice([sym("_top_level_item"), s(";")])),
            s("}"),
        ]),
    );
    g.rule("rest_binding", seq([s("*"), sym("identifier")]));
    g.rule(
        "_group_binding",
        seq([s("("), sep1(sym("_var_target"), s(",")), s(")")]),
    );
    g.rule(
        "_var_target",
        choice([
            sym("typed_binding"),
            sym("rest_binding"),
            sym("_group_binding"),
        ]),
    );
    g.rule(
        "_var_init",
        seq([s("="), sep1(field("value", sym("expr")), s(","))]),
    );
    g.rule(
        "_var_entry",
        seq([sep1(sym("_var_target"), s(",")), opt(sym("_var_init"))]),
    );

    g.rule("nested_plain_fun_decl", sym("_nested_routine_body"));
    g.rule("nested_plain_pro_decl", sym("_nested_routine_body"));
    g.rule(
        "nested_fun_decl",
        seq([
            choice([s("fun"), sym("_fun_sigil_kw")]),
            opt(field("modifiers", sym("decl_modifiers"))),
            field(
                "declaration",
                choice([
                    alias(sym("nested_plain_fun_decl"), "plain_fun_decl"),
                    sym("method_decl"),
                ]),
            ),
        ]),
    );
    g.rule(
        "nested_pro_decl",
        seq([
            choice([s("pro"), sym("_pro_sigil_kw")]),
            opt(field("modifiers", sym("decl_modifiers"))),
            field(
                "declaration",
                choice([
                    alias(sym("nested_plain_pro_decl"), "plain_pro_decl"),
                    sym("method_decl"),
                ]),
            ),
        ]),
    );
    g.rule(
        "bracket_generic_params",
        seq([s("["), sym("_generic_param_list"), s("]")]),
    );
}

fn add_logic_and_proof_rules(g: &mut GrammarSpec) {
    g.rule(
        "_thm_head",
        seq([
            opt(seq([
                sym("receiver"),
                opt(seq([field("standard", sym("identifier")), s("::")])),
            ])),
            field("name", sym("identifier")),
        ]),
    );
    g.rule(
        "_thm_params",
        seq([opt(field("generics", sym("generic_params"))), sym("params")]),
    );
    g.rule(
        "_thm_proof",
        seq([s("="), field("proof", sym("proof_block"))]),
    );
    g.rule(
        "thm_decl",
        seq([
            s("thm"),
            opt(field("modifiers", sym("decl_modifiers"))),
            sym("_thm_head"),
            opt(sym("_thm_params")),
            s(":"),
            field("statement", sym("expr")),
            opt(sym("_thm_proof")),
        ]),
    );
    g.rule(
        "proof_block",
        seq([
            s("prf"),
            s("{"),
            rep(choice([sym("tactic"), sym("comment"), sym("doc_comment")])),
            s("}"),
        ]),
    );
    g.rule(
        "_tactic_args",
        sep1(
            field("argument", sym("_tactic_argument")),
            choice([s(","), s("=")]),
        ),
    );
    g.rule(
        "tactic",
        seq([
            field("name", sym("identifier")),
            opt(field("modifiers", sym("decl_modifiers"))),
            opt(sym("_tactic_args")),
            opt(field("arms", sym("tactic_arms"))),
            s(";"),
        ]),
    );
    g.rule(
        "_tactic_argument",
        choice([sym("expr"), sym("tactic_binding")]),
    );
    g.rule(
        "tactic_binding",
        prec_right(
            1,
            seq([
                field("name", sym("identifier")),
                choice([
                    seq([
                        s(":"),
                        field("statement", sym("expr")),
                        opt(seq([s("="), field("value", sym("expr"))])),
                    ]),
                    seq([s("="), field("value", sym("expr"))]),
                ]),
            ]),
        ),
    );
    g.rule(
        "tactic_arms",
        prec(
            1,
            seq([
                s("{"),
                rep(choice([
                    sym("tactic_arm"),
                    sym("comment"),
                    sym("doc_comment"),
                ])),
                s("}"),
            ]),
        ),
    );
    g.rule(
        "tactic_arm",
        seq([
            s("is"),
            field("pattern", sym("expr")),
            s("->"),
            choice([
                field("body", sym("tactic")),
                seq([field("body", sym("tactic_block")), s(";")]),
            ]),
        ]),
    );
    g.rule(
        "tactic_block",
        seq([
            s("{"),
            rep(choice([sym("tactic"), sym("comment"), sym("doc_comment")])),
            s("}"),
        ]),
    );
    g.rule(
        "log_body",
        seq([
            s("{"),
            rep(choice([
                seq([sym("log_clause"), s(";")]),
                sym("comment"),
                sym("doc_comment"),
            ])),
            s("}"),
        ]),
    );
    g.rule(
        "log_clause",
        seq([
            opt(seq([field("label", sym("identifier")), s("=>")])),
            field("body", sym("expr")),
        ]),
    );
    g.rule(
        "implication_expr",
        prec_right(
            -1,
            seq([
                field("left", lhs_expr()),
                field("operator", s("->")),
                field("right", sym("expr")),
            ]),
        ),
    );
    g.rule(
        "quantified_expr",
        prec_right(
            1,
            seq([
                field("quantifier", choice([s("all"), s("exi")])),
                sep1(sym("binder_group"), s(",")),
                s(","),
                field("body", sym("expr")),
            ]),
        ),
    );
    g.rule(
        "binder_group",
        seq([
            sep1(field("name", sym("identifier")), s(",")),
            s(":"),
            field("type", sym("type_expr")),
        ]),
    );
    g.rule("wildcard", s("_"));
}

fn add_type_rules(g: &mut GrammarSpec) {
    g.rule(
        "record_type",
        prec_right(0, seq([s("rec"), opt(sym("decl_modifiers"))])),
    );
    g.rule(
        "entry_type",
        prec_right(0, seq([s("ent"), opt(sym("decl_modifiers"))])),
    );
    g.rule(
        "object_type",
        prec_right(0, seq([s("obj"), opt(sym("decl_modifiers"))])),
    );
    g.rule(
        "type_expr",
        choice([
            sym("pointer_type"),
            sym("channel_type"),
            sym("eventual_type"),
            sym("mutex_type"),
            sym("function_type"),
            sym("generic_type_expr"),
            sym("qualified_path"),
            sym("identifier"),
            sym("container_type"),
            sym("shell_type"),
            sym("owned_type"),
            sym("string_literal"),
            sym("raw_string_literal"),
            sym("char_literal"),
            sym("optional_type_shorthand"),
            sym("never_type_shorthand"),
            alias(s("std"), "identifier"),
        ]),
    );
    g.rule(
        "_fn_type_env",
        seq([
            s("["),
            s("bor"),
            s("="),
            field("env_lifetime", sym("identifier")),
            s("]"),
        ]),
    );
    g.rule(
        "function_type",
        prec_right(
            0,
            seq([
                s("{"),
                field("kind", choice([s("fun"), s("pro")])),
                opt(field("name", sym("_any_name"))),
                sym("params"),
                opt(sym("_return_and_error_type")),
                s("}"),
                opt(sym("_fn_type_env")),
            ]),
        ),
    );
    let generic_type_arg = choice([
        seq([sym("type_expr"), opt(seq([s("="), sym("identifier")]))]),
        sym("integer_literal"),
    ]);
    g.rule("_generic_type_arg", generic_type_arg);
    g.rule(
        "_generic_type_args",
        sep1_trail(sym("_generic_type_arg"), sym("_comma_or_semi")),
    );
    g.rule("_type_refinements", rep1(sym("type_refinement")));
    g.rule(
        "generic_type_expr",
        prec_right(
            0,
            seq([
                field("base", choice([sym("qualified_path"), sym("identifier")])),
                s("["),
                opt(sym("_generic_type_args")),
                s("]"),
                opt(sym("_type_refinements")),
            ]),
        ),
    );
    let container_names: Vec<Rule> = CONTAINER_TYPE_NAMES
        .iter()
        .chain(EXTRA_CONTAINER_TYPES.iter())
        .copied()
        .map(s)
        .collect();
    g.rule(
        "_container_type_args",
        sep1_trail(
            choice([sym("type_expr"), sym("integer_literal")]),
            sym("_comma_or_semi"),
        ),
    );
    g.rule(
        "container_type",
        prec_right(
            0,
            seq([
                choice(container_names),
                s("["),
                sym("_container_type_args"),
                s("]"),
                opt(sym("_type_refinements")),
            ]),
        ),
    );
    g.rule(
        "channel_type",
        seq([
            s("chn"),
            s("["),
            opt(seq([field("endpoint", choice([s("tx"), s("rx")])), s(",")])),
            field("element", sym("type_expr")),
            s("]"),
        ]),
    );
    g.rule(
        "eventual_type",
        seq([
            s("evt"),
            s("["),
            field("first", sym("type_expr")),
            opt(seq([s(","), field("second", sym("type_expr"))])),
            opt(seq([s("/"), field("error", sym("type_expr"))])),
            s("]"),
        ]),
    );
    g.rule(
        "mutex_type",
        seq([s("mux"), s("["), field("target", sym("type_expr")), s("]")]),
    );
    g.rule(
        "_pointer_inner",
        seq([
            s("["),
            opt(seq([
                field("qualifier", choice([s("shared"), s("weak"), s("raw")])),
                s(","),
            ])),
            opt(seq([field("sync", s("sync")), s(",")])),
            field("target", sym("type_expr")),
            s("]"),
        ]),
    );
    g.rule(
        "pointer_type",
        prec_right(2, seq([s("ptr"), opt(sym("_pointer_inner"))])),
    );
    let shell_names: Vec<Rule> = SHELL_TYPE_NAMES.iter().copied().map(s).collect();
    g.rule(
        "_shell_type_args",
        sep1_trail(sym("type_expr"), sym("_comma_or_semi")),
    );
    g.rule(
        "shell_type",
        choice([
            seq([
                choice(shell_names),
                s("["),
                opt(sym("_shell_type_args")),
                s("]"),
            ]),
            seq([s("opt"), sym("owned_type")]),
            seq([s("opt"), sym("pointer_type")]),
        ]),
    );
    g.rule("owned_type", seq([s("@"), sym("type_expr")]));
    g.rule(
        "type_block",
        seq([
            s("{"),
            rep(choice([
                sym("var_decl"),
                sym("field_decl"),
                sym("record_field"),
                s(";"),
                s(","),
                sym("comment"),
                sym("doc_comment"),
                sym("fun_decl"),
                sym("pro_decl"),
                sym("entry_variant"),
                sym("con_decl"),
                sym("lab_decl"),
                sym("typ_decl"),
                sym("ali_decl"),
            ])),
            s("}"),
        ]),
    );
    g.rule(
        "field_decl",
        prec(
            2,
            seq([
                s("var"),
                opt(field("modifiers", sym("decl_modifiers"))),
                sym("typed_binding"),
            ]),
        ),
    );
    g.rule(
        "_record_field_extra_names",
        rep1(seq([field("name", sym("_any_name")), s(",")])),
    );
    g.rule(
        "record_field",
        prec_right(
            0,
            seq([
                opt(sym("_record_field_extra_names")),
                sym("typed_binding"),
                opt(sym("_param_default")),
            ]),
        ),
    );
    g.rule(
        "optional_type_shorthand",
        prec_right(1, seq([s("?"), sym("type_expr")])),
    );
    g.rule(
        "never_type_shorthand",
        prec_right(1, seq([s("!"), sym("type_expr")])),
    );
    g.rule(
        "type_refinement",
        seq([s("["), s("."), sym("call_expr"), s("]")]),
    );
    g.rule(
        "variant_tag",
        seq([
            s("tag"),
            s("="),
            choice([
                seq([s("-"), sym("integer_literal")]),
                sym("integer_literal"),
            ]),
        ]),
    );
    g.rule(
        "entry_variant",
        seq([
            s("con"),
            opt(field("modifiers", sym("decl_modifiers"))),
            sym("typed_binding"),
            opt(field("fields", sym("params"))),
        ]),
    );
}

fn add_statement_rules(g: &mut GrammarSpec) {
    g.rule(
        "block",
        seq([
            s("{"),
            rep(choice([
                sym("stmt"),
                s(";"),
                sym("case_clause"),
                sym("is_clause"),
                sym("in_clause"),
                sym("has_clause"),
                sym("of_clause"),
                sym("on_clause"),
                sym("default_clause"),
            ])),
            s("}"),
        ]),
    );
    g.rule(
        "stmt",
        choice([
            sym("inquiry_block"),
            sym("var_decl"),
            sym("block"),
            sym("assignment_stmt"),
            sym("return_stmt"),
            sym("yield_stmt"),
            sym("dfr_stmt"),
            sym("edf_stmt"),
            sym("report_stmt"),
            sym("panic_stmt"),
            sym("assert_stmt"),
            sym("unreachable_stmt"),
            sym("break_stmt"),
            sym("if_stmt"),
            sym("select_stmt"),
            sym("while_stmt"),
            sym("for_stmt"),
            sym("each_stmt"),
            sym("when_expr"),
            sym("loop_expr"),
            sym("expr"),
            sym("con_decl"),
            sym("lab_decl"),
            sym("seg_decl"),
            sym("def_decl"),
            sym("std_decl"),
            sym("typ_decl"),
            sym("ali_decl"),
            sym("use_decl"),
            alias(sym("nested_fun_decl"), "fun_decl"),
            alias(sym("nested_pro_decl"), "pro_decl"),
        ]),
    );
    g.rule(
        "assignment_stmt",
        prec(
            1,
            seq([
                field(
                    "target",
                    choice([
                        sym("identifier"),
                        sym("qualified_path"),
                        sym("field_access"),
                        sym("index_access"),
                        sym("deref_target"),
                        sym("slice_access"),
                        sym("string_literal"),
                        sym("raw_string_literal"),
                        sym("char_literal"),
                    ]),
                ),
                choice([s("="), sym("_compound_assign_op")]),
                field("value", sym("expr")),
            ]),
        ),
    );
    g.rule(
        "deref_target",
        prec_right(
            4,
            seq([s("["), s("drf"), s("]"), field("pointer", sym("expr_atom"))]),
        ),
    );
    g.rule(
        "return_stmt",
        prec_right(0, seq([s("return"), opt(sym("expr"))])),
    );
    g.rule(
        "yield_stmt",
        prec_right(0, seq([s("yield"), opt(sym("expr"))])),
    );
    g.rule(
        "dfr_stmt",
        seq([s("dfr"), opt(sym("routine_capture_list")), sym("block")]),
    );
    g.rule(
        "edf_stmt",
        seq([s("edf"), opt(sym("routine_capture_list")), sym("block")]),
    );
    g.rule(
        "report_stmt",
        prec_right(0, seq([s("report"), opt(sep1(sym("expr"), s(",")))])),
    );
    // As a fallback or a pipe stage 'report' has one value: a comma behind it
    // belongs to the list around it.
    g.rule(
        "report_value",
        prec_right(0, seq([s("report"), opt(sym("expr"))])),
    );
    g.rule(
        "panic_stmt",
        prec_right(0, seq([s("panic"), opt(sym("expr"))])),
    );
    g.rule(
        "assert_stmt",
        prec_right(
            0,
            seq([
                s("assert"),
                opt(seq([
                    sym("expr"),
                    opt(seq([s(","), field("message", sym("expr"))])),
                ])),
            ]),
        ),
    );
    g.rule("unreachable_stmt", s("unreachable"));
    g.rule(
        "break_stmt",
        prec_right(0, seq([s("break"), opt(sym("expr"))])),
    );
    g.rule(
        "if_stmt",
        prec_right(
            0,
            seq([
                s("if"),
                s("("),
                sym("expr"),
                s(")"),
                choice([sym("flow_body"), sym("decl_flow_body")]),
                opt(sym("else_clause")),
            ]),
        ),
    );
    g.rule(
        "else_clause",
        seq([
            s("else"),
            choice([sym("flow_body"), sym("decl_flow_body"), sym("if_stmt")]),
        ]),
    );
    g.rule("select_stmt", seq([s("select"), sym("select_block")]));
    g.rule(
        "select_block",
        seq([
            s("{"),
            rep(choice([
                sym("select_arm"),
                sym("select_default_arm"),
                sym("comment"),
                sym("doc_comment"),
            ])),
            s("}"),
        ]),
    );
    g.rule(
        "select_arm",
        seq([
            s("when"),
            field(
                "channel",
                choice([
                    sym("channel_access"),
                    sym("identifier"),
                    contextual_name(),
                    sym("qualified_path"),
                ]),
            ),
            s("as"),
            field("binding", sym("identifier")),
            sym("block"),
        ]),
    );
    g.rule("select_default_arm", seq([s("*"), sym("block")]));
    g.rule(
        "while_stmt",
        seq([s("while"), s("("), sym("expr"), s(")"), sym("flow_body")]),
    );
    g.rule(
        "for_stmt",
        seq([
            s("for"),
            s("("),
            field("header", sym("loop_header")),
            s(")"),
            sym("flow_body"),
        ]),
    );
    g.rule(
        "each_stmt",
        seq([
            s("each"),
            s("("),
            field("header", sym("loop_header")),
            s(")"),
            sym("flow_body"),
        ]),
    );
    g.rule(
        "loop_header",
        choice([sym("iteration_header"), field("condition", sym("expr"))]),
    );
    let binder_name = choice([
        sym("identifier"),
        sym("string_literal"),
        sym("char_literal"),
    ]);
    g.rule(
        "_iteration_filter",
        seq([s("when"), field("condition", sym("expr"))]),
    );
    g.rule(
        "iteration_header",
        prec(
            3,
            seq([
                opt(field("declaration", sym("iteration_binder_declaration"))),
                field("binding", binder_name.clone()),
                s("in"),
                field("iterable", sym("expr")),
                opt(sym("_iteration_filter")),
            ]),
        ),
    );
    g.rule(
        "iteration_binder_declaration",
        seq([
            s("var"),
            field("name", binder_name),
            s(":"),
            field("type", sym("type_expr")),
            s(";"),
        ]),
    );
    g.rule(
        "when_expr",
        seq([s("when"), s("("), sym("expr"), s(")"), sym("when_block")]),
    );
    g.rule(
        "_loop_clause",
        seq([
            s("("),
            opt(choice([sym("iteration_header"), sym("expr")])),
            s(")"),
        ]),
    );
    g.rule(
        "_flow_body_inner",
        choice([
            prec(1, sym("block")),
            prec_right(
                1,
                seq([s("=>"), choice([prec(1, sym("block")), sym("stmt")])]),
            ),
        ]),
    );
    g.rule(
        "loop_expr",
        seq([
            s("loop"),
            opt(field("modifiers", sym("decl_modifiers"))),
            opt(sym("_loop_clause")),
            sym("_flow_body_inner"),
        ]),
    );
    g.rule(
        "when_block",
        seq([
            s("{"),
            rep(choice([
                sym("case_clause"),
                sym("is_clause"),
                sym("in_clause"),
                sym("has_clause"),
                sym("of_clause"),
                sym("on_clause"),
                sym("default_clause"),
                sym("block"),
                sym("comment"),
                sym("doc_comment"),
            ])),
            s("}"),
        ]),
    );
    g.rule("case_clause", seq([s("case"), sym("_arm_tail")]));
    g.rule("is_clause", seq([s("is"), sym("_arm_tail")]));
    g.rule("in_clause", seq([s("in"), sym("_arm_tail")]));
    g.rule("has_clause", seq([s("has"), sym("_arm_tail")]));
    g.rule("of_clause", seq([s("of"), sym("_arm_tail")]));
    g.rule("on_clause", seq([s("on"), sym("_arm_tail")]));
    g.rule(
        "_arm_tail",
        choice([
            seq([
                s("("),
                sym("expr"),
                s(")"),
                choice([sym("block"), sym("_arm_arrow_body")]),
            ]),
            seq([sep1(sym("expr"), s(",")), sym("_arm_arrow_body")]),
        ]),
    );
    g.rule(
        "default_clause",
        seq([
            choice([s("*"), s("$")]),
            choice([
                sym("block"),
                seq([
                    choice([s("->"), s("=>")]),
                    choice([
                        sym("pipe_assignment_stage"),
                        sym("expr"),
                        sym("block"),
                        sym("break_stmt"),
                        sym("yield_stmt"),
                        sym("return_stmt"),
                        sym("var_decl"),
                        sym("con_decl"),
                        sym("lab_decl"),
                    ]),
                    s(";"),
                ]),
            ]),
        ]),
    );
    g.rule("flow_body", sym("_flow_body_inner"));
    g.rule(
        "decl_flow_body",
        prec(
            1,
            seq([s("=>"), choice([sym("ali_decl"), sym("typ_decl")])]),
        ),
    );
    g.rule(
        "inquiry_block",
        seq([
            s("where"),
            s("("),
            sep1(field("target", sym("expr")), sym("_comma_or_semi")),
            s(")"),
            sym("inquiry_body"),
        ]),
    );
    g.rule(
        "inquiry_body",
        choice([
            sym("inquiry_scope"),
            seq([
                s("=>"),
                choice([
                    sym("seg_decl"),
                    sym("std_decl"),
                    sym("use_decl"),
                    sym("ali_decl"),
                    sym("typ_decl"),
                    sym("def_decl"),
                    sym("block"),
                    sym("stmt"),
                ]),
            ]),
        ]),
    );
    g.rule(
        "inquiry_scope",
        seq([
            s("{"),
            rep(choice([
                sym("seg_decl"),
                sym("std_decl"),
                sym("use_decl"),
                sym("ali_decl"),
                sym("typ_decl"),
                sym("def_decl"),
                sym("stmt"),
                s(";"),
            ])),
            s("}"),
        ]),
    );
}

fn add_expression_rules(g: &mut GrammarSpec) {
    g.rule(
        "expr",
        choice([
            sym("pipe_or_expr"),
            sym("pipe_expr"),
            sym("binary_expr"),
            sym("implication_expr"),
            sym("unary_expr"),
            sym("ownership_op"),
            alias(sym("if_stmt"), "if_expr"),
            sym("when_expr"),
            sym("loop_expr"),
            sym("range_expr"),
            sym("spawn_expr"),
            sym("anonymous_fun_expr"),
            sym("anonymous_pro_expr"),
            sym("quantified_expr"),
            sym("expr_atom"),
        ]),
    );
    g.rule(
        "pipe_or_handler",
        seq([
            s("on"),
            s("("),
            field("binding", sym("identifier")),
            s(")"),
            field("body", sym("block")),
        ]),
    );
    g.rule(
        "_pipe_or_rhs",
        choice([
            sym("expr"),
            alias(sym("report_value"), "report_stmt"),
            sym("return_stmt"),
            sym("panic_stmt"),
            sym("pipe_or_handler"),
            sym("block"),
        ]),
    );
    g.rule(
        "pipe_or_expr",
        prec_left(
            1,
            seq([
                field("left", lhs_expr()),
                s("||"),
                field("right", sym("_pipe_or_rhs")),
            ]),
        ),
    );
    g.rule(
        "pipe_expr",
        prec_left(
            1,
            seq([
                field(
                    "left",
                    choice([
                        sym("expr_atom"),
                        sym("unary_expr"),
                        sym("ownership_op"),
                        sym("pipe_expr"),
                        sym("spawn_expr"),
                    ]),
                ),
                s("|"),
                field("right", choice([sym("expr"), sym("_pipe_non_expr_stage")])),
            ]),
        ),
    );
    g.rule(
        "binary_expr",
        prec_left(
            2,
            seq([
                field("left", lhs_expr()),
                field("operator", sym("_bin_op")),
                field("right", sym("expr")),
            ]),
        ),
    );
    g.rule(
        "unary_expr",
        prec_right(
            3,
            seq([
                field("operator", choice([s("not"), s("-"), s("+")])),
                field(
                    "operand",
                    choice([sym("expr_atom"), sym("unary_expr"), sym("quantified_expr")]),
                ),
            ]),
        ),
    );
    g.rule(
        "ownership_op",
        prec_right(
            3,
            seq([
                s("["),
                sep1(
                    field("option", sym("ownership_option")),
                    sym("_comma_or_semi"),
                ),
                s("]"),
                field(
                    "operand",
                    choice([sym("expr_atom"), sym("unary_expr"), sym("ownership_op")]),
                ),
            ]),
        ),
    );
    g.rule(
        "ownership_option",
        choice([
            s("mov"),
            s("cpy"),
            s("cln"),
            s("bor"),
            s("mut"),
            s("new"),
            s("weak"),
            s("upg"),
            s("fin"),
            s("uwp"),
            s("drf"),
            s("ref"),
            s("end"),
        ]),
    );
    g.rule(
        "expr_atom",
        choice([
            sym("pipe_lambda_expr"),
            sym("shorthand_routine_expr"),
            sym("rolling_expr"),
            sym("check_expr"),
            sym("call_expr"),
            sym("dot_intrinsic"),
            sym("field_access"),
            sym("channel_access"),
            sym("slice_access"),
            sym("index_access"),
            sym("qualified_path"),
            sym("identifier"),
            sym("this_expr"),
            sym("self_expr"),
            sym("where_expr"),
            sym("async_expr"),
            sym("await_expr"),
            sym("anonymous_fun_expr"),
            sym("anonymous_pro_expr"),
            sym("paren_expr"),
            sym("record_literal"),
            sym("container_literal"),
            sym("string_literal"),
            sym("raw_string_literal"),
            sym("char_literal"),
            sym("float_literal"),
            sym("integer_literal"),
            sym("boolean_literal"),
            sym("nil_literal"),
            sym("get_expr"),
            sym("do_expr"),
            contextual_name(),
            sym("template_expr"),
            sym("immediate_invoke_expr"),
            sym("while_stmt"),
            sym("each_stmt"),
        ]),
    );
    let range_op = field("operator", choice([s(".."), s("...")]));
    let range_start = field("start", choice([sym("expr_atom"), sym("unary_expr")]));
    g.rule(
        "range_expr",
        choice([
            prec_right(
                0,
                seq([
                    range_start.clone(),
                    range_op.clone(),
                    field("end", sym("expr")),
                ]),
            ),
            prec_right(0, seq([range_op.clone(), field("end", sym("expr"))])),
            prec_right(0, seq([range_start, range_op])),
        ]),
    );
    g.rule(
        "spawn_expr",
        prec_right(
            4,
            seq([
                choice([
                    s("[>]"),
                    seq([s("["), s("spn"), opt(seq([s(","), s("det")])), s("]")]),
                ]),
                field("task", sym("expr_atom")),
            ]),
        ),
    );
    for (rule_name, kw) in [("anonymous_fun_expr", "fun"), ("anonymous_pro_expr", "pro")] {
        g.rule(
            rule_name,
            seq([
                s(kw),
                opt(sym("decl_modifiers")),
                sym("params"),
                opt(sym("_routine_sig_tail")),
                opt(s("=")),
                sym("routine_body_expr"),
            ]),
        );
    }
    g.rule(
        "_routine_captures",
        sep1_trail(sym("routine_capture"), sym("_comma_or_semi")),
    );
    g.rule(
        "routine_capture_list",
        seq([s("["), opt(sym("_routine_captures")), s("]")]),
    );
    g.rule(
        "routine_capture",
        seq([
            field("binding", choice([sym("identifier"), contextual_name()])),
            opt(seq([
                s("["),
                opt(seq([field("mutability", s("mut")), s(",")])),
                field(
                    "endpoint",
                    choice([s("tx"), s("rx"), s("mov"), s("cpy"), s("cln"), s("bor")]),
                ),
                s("]"),
            ])),
        ]),
    );
    g.rule("routine_body_expr", sym("_flow_body_inner"));
    g.rule(
        "_call_args",
        sep1_trail(sym("call_arg"), sym("_comma_or_semi")),
    );
    g.rule(
        "_call_suffix",
        choice([
            seq([field("type_args", sym("turbofish_type_args")), opt(s("$"))]),
            s("$"),
        ]),
    );
    g.rule(
        "_call_tail",
        seq([
            opt(sym("_call_suffix")),
            s("("),
            opt(sym("_call_args")),
            s(")"),
        ]),
    );
    g.rule(
        "call_expr",
        prec_left(
            3,
            seq([
                field(
                    "callee",
                    choice([
                        sym("qualified_path"),
                        sym("identifier"),
                        sym("field_access"),
                        sym("keyword_name"),
                        declared_word(),
                        sym("string_literal"),
                        sym("raw_string_literal"),
                        sym("char_literal"),
                        sym("index_access"),
                        sym("paren_expr"),
                        sym("call_expr"),
                    ]),
                ),
                sym("_call_tail"),
            ]),
        ),
    );
    g.rule(
        "call_arg",
        choice([
            sym("named_call_arg"),
            sym("spread_arg"),
            sym("wildcard"),
            sym("expr"),
        ]),
    );
    g.rule(
        "named_call_arg",
        seq([
            field("name", choice([sym("identifier"), contextual_name()])),
            s("="),
            field("value", sym("expr")),
        ]),
    );
    g.rule("spread_arg", prec(1, seq([s("..."), sym("expr")])));
    g.rule(
        "turbofish_type_args",
        seq([
            tok(s("::[")),
            sep1(sym("type_expr"), sym("_comma_or_semi")),
            s("]"),
        ]),
    );
    g.rule(
        "check_expr",
        prec_right(0, seq([s("check"), opt(sym("expr"))])),
    );
    g.rule(
        "dot_intrinsic",
        seq([
            s("."),
            field("name", sym("identifier")),
            s("("),
            opt(sym("_expr_list")),
            s(")"),
        ]),
    );
    g.rule(
        "field_access",
        prec_left(
            4,
            seq([
                field(
                    "receiver",
                    choice([
                        sym("identifier"),
                        contextual_name(),
                        sym("qualified_path"),
                        sym("field_access"),
                        sym("self_expr"),
                        sym("channel_access"),
                        sym("index_access"),
                        sym("call_expr"),
                        sym("paren_expr"),
                        sym("this_expr"),
                    ]),
                ),
                s("."),
                field("field", sym("_any_name")),
            ]),
        ),
    );
    g.rule(
        "channel_access",
        prec_left(
            5,
            seq([
                field(
                    "channel",
                    choice([
                        sym("identifier"),
                        contextual_name(),
                        sym("qualified_path"),
                        sym("field_access"),
                    ]),
                ),
                s("["),
                field("endpoint", choice([s("tx"), s("rx")])),
                s("]"),
            ]),
        ),
    );
    g.rule(
        "_index_exprs",
        sep1_trail(sym("expr"), sym("_comma_or_semi")),
    );
    g.rule(
        "_index_tail",
        seq([s("["), opt(field("index", sym("_index_exprs"))), s("]")]),
    );
    g.rule(
        "index_access",
        prec_left(
            4,
            seq([
                field("container", sym("_container_receiver")),
                sym("_index_tail"),
            ]),
        ),
    );
    g.rule(
        "_slice_tail",
        seq([
            s("["),
            opt(field("start", sym("expr"))),
            s(":"),
            opt(s(":")),
            opt(field("end", sym("expr"))),
            s("]"),
        ]),
    );
    g.rule(
        "slice_access",
        prec_left(
            4,
            seq([
                field("container", sym("_container_receiver")),
                sym("_slice_tail"),
            ]),
        ),
    );
    g.rule(
        "_field_init_list",
        sep1_trail(sym("field_init"), sym("_comma_or_semi")),
    );
    g.rule(
        "record_literal",
        seq([s("{"), opt(sym("_field_init_list")), s("}")]),
    );
    g.rule(
        "field_init",
        seq([
            field("name", choice([sym("identifier"), contextual_name()])),
            s("="),
            field("value", sym("expr")),
        ]),
    );
    g.rule(
        "container_literal",
        seq([s("{"), opt(sym("_expr_list")), s("}")]),
    );
    g.rule("paren_expr", seq([s("("), sym("expr"), s(")")]));
    g.rule(
        "qualified_path",
        prec_left(
            0,
            seq([
                field(
                    "root",
                    choice([sym("identifier"), alias(s("std"), "identifier")]),
                ),
                rep1(seq([s("::"), field("segment", sym("_ident_or_quoted"))])),
            ]),
        ),
    );
    g.rule(
        "rolling_binding",
        seq([
            opt(choice([s("var"), s("lab")])),
            field("binding", sym("typed_binding")),
            s("in"),
            field("source", sym("expr")),
        ]),
    );
    g.rule(
        "rolling_bindings",
        choice([
            sep1(sym("rolling_binding"), sym("_comma_or_semi")),
            seq([
                s("("),
                sep1(sym("rolling_binding"), sym("_comma_or_semi")),
                s(")"),
            ]),
        ]),
    );
    g.rule(
        "_rolling_filter",
        seq([choice([s("if"), s("when")]), field("filter", sym("expr"))]),
    );
    g.rule(
        "rolling_expr",
        prec(
            2,
            seq([
                s("{"),
                field("projection", sym("expr")),
                s("for"),
                sym("rolling_bindings"),
                opt(sym("_rolling_filter")),
                s("}"),
            ]),
        ),
    );
    g.rule(
        "shorthand_routine_expr",
        prec(
            2,
            seq([
                sym("params"),
                opt(sym("_routine_sig_tail")),
                sym("flow_body"),
            ]),
        ),
    );
    g.rule(
        "pipe_assignment_stage",
        seq([
            field(
                "target",
                choice([
                    sym("identifier"),
                    sym("qualified_path"),
                    sym("field_access"),
                ]),
            ),
            s("="),
            field("value", sym("expr")),
        ]),
    );
    g.rule(
        "pipe_lambda_param",
        seq([
            field("name", sym("identifier")),
            opt(seq([
                s(":"),
                opt(s("...")),
                field("type", sym("type_expr")),
            ])),
            opt(seq([s("="), field("default", sym("expr_atom"))])),
        ]),
    );
    g.rule(
        "_pipe_lambda_params",
        sep1_trail(sym("pipe_lambda_param"), sym("_comma_or_semi")),
    );
    g.rule(
        "_pipe_lambda_tail",
        seq([
            opt(sym("routine_capture_list")),
            opt(sym("_return_and_error_type")),
            choice([sym("flow_body"), sym("expr")]),
        ]),
    );
    g.rule(
        "pipe_lambda_expr",
        prec(
            3,
            seq([
                s("|"),
                opt(sym("_pipe_lambda_params")),
                s("|"),
                sym("_pipe_lambda_tail"),
            ]),
        ),
    );
    g.rule(
        "template_expr",
        prec_left(
            4,
            seq([
                field(
                    "receiver",
                    choice([
                        sym("identifier"),
                        contextual_name(),
                        sym("qualified_path"),
                        sym("field_access"),
                        sym("index_access"),
                        sym("call_expr"),
                        sym("paren_expr"),
                    ]),
                ),
                s("$"),
            ]),
        ),
    );
    g.rule(
        "pipe_test_stage",
        seq([s("if"), s("("), sym("expr"), s(")")]),
    );
    g.rule(
        "immediate_invoke_expr",
        prec(
            5,
            seq([
                choice([
                    sym("anonymous_fun_expr"),
                    sym("anonymous_pro_expr"),
                    sym("shorthand_routine_expr"),
                ]),
                s("("),
                opt(sym("_call_args")),
                s(")"),
            ]),
        ),
    );
}

fn add_token_rules(g: &mut GrammarSpec) {
    g.rule("this_expr", s("this"));
    g.rule("self_expr", s("self"));
    g.rule("where_expr", s("where"));
    g.rule("async_expr", s("async"));
    g.rule("await_expr", s("await"));
    g.rule("get_expr", s("get"));
    g.rule("do_expr", s("do"));
    // At the start of a statement these words always open a declaration.
    g.rule(
        "contextual_name",
        prec(-1, choice([s("seg"), s("def"), s("log"), s("use")])),
    );
    g.rule(
        "keyword_name",
        choice([s("get"), s("do"), s("use"), s("log")]),
    );
    g.rule("declared_word", choice([s("seg"), s("def")]));
    g.rule("identifier", pat("[A-Za-z_][A-Za-z0-9_]*"));
    g.rule("float_literal", pat("[0-9][0-9_]*\\.[0-9][0-9_]*"));
    g.rule(
        "integer_literal",
        pat("0[xX][0-9a-fA-F][0-9a-fA-F_]*|0[bB][01][01_]*|0[oO][0-7][0-7_]*|[0-9][0-9_]*"),
    );
    g.rule("char_literal", pat("'([^'\\\\]|\\\\.)'"));
    g.rule(
        "raw_string_literal",
        tok(choice([pat("''"), pat("'[^'][^']+'")])),
    );
    g.rule("string_literal", pat("\"([^\"\\\\]|\\\\.)*\""));
    g.rule("boolean_literal", choice([s("true"), s("false")]));
    g.rule("nil_literal", s("nil"));
    g.rule(
        "comment",
        tok(choice([
            pat("`[^`]*`"),
            pat("\\/\\/[^\\n]*"),
            pat("\\/\\*[^*]*\\*+([^/*][^*]*\\*+)*\\/"),
        ])),
    );
    g.rule("doc_comment", tok(prec(1, pat("`\\[doc\\][^`]*`"))));
}

fn add_conflicts(g: &mut GrammarSpec) {
    let sets: &[&[&str]] = &[
        &["record_literal", "container_literal"],
        &["block", "record_literal", "container_literal"],
        &["expr", "expr_atom"],
        &["stmt", "expr"],
        &["generic_params", "type_contract_claims"],
        &["generic_param", "param"],
        &["_generic_constraints", "param"],
        &["generic_param", "type_expr"],
        &["expr", "range_expr"],
        &["type_expr", "generic_type_expr"],
        &["typed_binding"],
        &["where_expr", "inquiry_block"],
        &["expr_atom", "pipe_assignment_stage"],
        &["_arm_tail", "paren_expr"],
        &["stmt", "_expr_list"],
        &["get_expr", "keyword_name"],
        &["do_expr", "keyword_name"],
        &["stmt", "inquiry_body"],
        &["generic_params", "params"],
        &["_var_entry"],
        &["_var_init"],
        &["_group_binding", "_var_entry"],
        &["record_literal", "container_literal", "module_scope"],
        &["_con_sigil_kw", "con_decl"],
        &["stmt", "inquiry_scope"],
        &["_source_kind_args", "type_expr"],
        &["param", "type_expr"],
        &["stmt", "expr_atom"],
        &["_arm_non_expr_body", "expr"],
        &["_arm_non_expr_body", "expr_atom"],
        &["_pipe_non_expr_stage", "expr"],
        &["_pipe_non_expr_stage", "expr_atom"],
        &["if_stmt", "pipe_test_stage"],
        &["typed_binding", "record_field"],
        &["con_decl", "typed_binding"],
        &["modifier_list", "ghost_modifier_list"],
        &["binder_group", "expr_atom"],
    ];
    for set in sets {
        g.conflict(set);
    }
}

pub fn render_grammar_json() -> String {
    let spec = build_spec();
    let mut out = String::with_capacity(128 * 1024);
    out.push_str("{\n");
    push_indent(&mut out, 1);
    out.push_str("\"$schema\": ");
    push_json_string(&mut out, SCHEMA_URL);
    out.push_str(",\n");
    push_indent(&mut out, 1);
    out.push_str("\"name\": \"fol\",\n");
    push_indent(&mut out, 1);
    out.push_str("\"word\": \"identifier\",\n");
    push_indent(&mut out, 1);
    out.push_str("\"rules\": {\n");
    for (idx, (name, rule)) in spec.rules.iter().enumerate() {
        push_indent(&mut out, 2);
        push_json_string(&mut out, name);
        out.push_str(": ");
        write_rule(&mut out, rule, 2);
        if idx + 1 < spec.rules.len() {
            out.push(',');
        }
        out.push('\n');
    }
    push_indent(&mut out, 1);
    out.push_str("},\n");

    push_indent(&mut out, 1);
    out.push_str("\"extras\": [\n");
    for (idx, extra) in spec.extras.iter().enumerate() {
        push_indent(&mut out, 2);
        write_rule(&mut out, extra, 2);
        if idx + 1 < spec.extras.len() {
            out.push(',');
        }
        out.push('\n');
    }
    push_indent(&mut out, 1);
    out.push_str("],\n");

    push_indent(&mut out, 1);
    out.push_str("\"conflicts\": ");
    write_string_matrix(&mut out, &spec.conflicts, 1);
    out.push_str(",\n");

    push_indent(&mut out, 1);
    out.push_str("\"precedences\": [],\n");
    push_indent(&mut out, 1);
    out.push_str("\"externals\": [],\n");
    push_indent(&mut out, 1);
    out.push_str("\"inline\": ");
    write_string_list(&mut out, &spec.inline, 1);
    out.push_str(",\n");
    push_indent(&mut out, 1);
    out.push_str("\"supertypes\": ");
    write_string_list(&mut out, &spec.supertypes, 1);
    out.push_str("\n}\n");
    out
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_string_list(out: &mut String, items: &[&str], depth: usize) {
    if items.is_empty() {
        out.push_str("[]");
        return;
    }
    out.push_str("[\n");
    for (idx, item) in items.iter().enumerate() {
        push_indent(out, depth + 1);
        push_json_string(out, item);
        if idx + 1 < items.len() {
            out.push(',');
        }
        out.push('\n');
    }
    push_indent(out, depth);
    out.push(']');
}

fn write_string_matrix(out: &mut String, rows: &[Vec<&str>], depth: usize) {
    if rows.is_empty() {
        out.push_str("[]");
        return;
    }
    out.push_str("[\n");
    for (idx, row) in rows.iter().enumerate() {
        push_indent(out, depth + 1);
        write_string_list(out, row, depth + 1);
        if idx + 1 < rows.len() {
            out.push(',');
        }
        out.push('\n');
    }
    push_indent(out, depth);
    out.push(']');
}

fn write_rule(out: &mut String, rule: &Rule, depth: usize) {
    match rule {
        Rule::String(value) => {
            out.push_str("{\n");
            push_indent(out, depth + 1);
            out.push_str("\"type\": \"STRING\",\n");
            push_indent(out, depth + 1);
            out.push_str("\"value\": ");
            push_json_string(out, value);
            out.push('\n');
            push_indent(out, depth);
            out.push('}');
        }
        Rule::Pattern(value) => {
            out.push_str("{\n");
            push_indent(out, depth + 1);
            out.push_str("\"type\": \"PATTERN\",\n");
            push_indent(out, depth + 1);
            out.push_str("\"value\": ");
            push_json_string(out, value);
            out.push('\n');
            push_indent(out, depth);
            out.push('}');
        }
        Rule::Symbol(name) => {
            out.push_str("{\n");
            push_indent(out, depth + 1);
            out.push_str("\"type\": \"SYMBOL\",\n");
            push_indent(out, depth + 1);
            out.push_str("\"name\": ");
            push_json_string(out, name);
            out.push('\n');
            push_indent(out, depth);
            out.push('}');
        }
        Rule::Blank => {
            out.push_str("{\n");
            push_indent(out, depth + 1);
            out.push_str("\"type\": \"BLANK\"\n");
            push_indent(out, depth);
            out.push('}');
        }
        Rule::Token(content) => write_wrapper(out, "TOKEN", content, depth),
        Rule::Repeat(content) => write_wrapper(out, "REPEAT", content, depth),
        Rule::Repeat1(content) => write_wrapper(out, "REPEAT1", content, depth),
        Rule::Seq(members) => write_members(out, "SEQ", members, depth),
        Rule::Choice(members) => write_members(out, "CHOICE", members, depth),
        Rule::Field(name, content) => {
            out.push_str("{\n");
            push_indent(out, depth + 1);
            out.push_str("\"type\": \"FIELD\",\n");
            push_indent(out, depth + 1);
            out.push_str("\"name\": ");
            push_json_string(out, name);
            out.push_str(",\n");
            push_indent(out, depth + 1);
            out.push_str("\"content\": ");
            write_rule(out, content, depth + 1);
            out.push('\n');
            push_indent(out, depth);
            out.push('}');
        }
        Rule::Alias {
            content,
            value,
            named,
        } => {
            out.push_str("{\n");
            push_indent(out, depth + 1);
            out.push_str("\"type\": \"ALIAS\",\n");
            push_indent(out, depth + 1);
            out.push_str("\"content\": ");
            write_rule(out, content, depth + 1);
            out.push_str(",\n");
            push_indent(out, depth + 1);
            out.push_str("\"named\": ");
            out.push_str(if *named { "true" } else { "false" });
            out.push_str(",\n");
            push_indent(out, depth + 1);
            out.push_str("\"value\": ");
            push_json_string(out, value);
            out.push('\n');
            push_indent(out, depth);
            out.push('}');
        }
        Rule::Prec(value, content) => write_prec(out, "PREC", *value, content, depth),
        Rule::PrecLeft(value, content) => write_prec(out, "PREC_LEFT", *value, content, depth),
        Rule::PrecRight(value, content) => write_prec(out, "PREC_RIGHT", *value, content, depth),
        Rule::PrecDynamic(value, content) => {
            write_prec(out, "PREC_DYNAMIC", *value, content, depth)
        }
    }
}

fn write_wrapper(out: &mut String, kind: &str, content: &Rule, depth: usize) {
    out.push_str("{\n");
    push_indent(out, depth + 1);
    out.push_str("\"type\": ");
    push_json_string(out, kind);
    out.push_str(",\n");
    push_indent(out, depth + 1);
    out.push_str("\"content\": ");
    write_rule(out, content, depth + 1);
    out.push('\n');
    push_indent(out, depth);
    out.push('}');
}

fn write_members(out: &mut String, kind: &str, members: &[Rule], depth: usize) {
    out.push_str("{\n");
    push_indent(out, depth + 1);
    out.push_str("\"type\": ");
    push_json_string(out, kind);
    out.push_str(",\n");
    push_indent(out, depth + 1);
    out.push_str("\"members\": [\n");
    for (idx, member) in members.iter().enumerate() {
        push_indent(out, depth + 2);
        write_rule(out, member, depth + 2);
        if idx + 1 < members.len() {
            out.push(',');
        }
        out.push('\n');
    }
    push_indent(out, depth + 1);
    out.push_str("]\n");
    push_indent(out, depth);
    out.push('}');
}

fn write_prec(out: &mut String, kind: &str, value: i32, content: &Rule, depth: usize) {
    use std::fmt::Write;
    out.push_str("{\n");
    push_indent(out, depth + 1);
    out.push_str("\"type\": ");
    push_json_string(out, kind);
    out.push_str(",\n");
    push_indent(out, depth + 1);
    let _ = writeln!(out, "\"value\": {value},");
    push_indent(out, depth + 1);
    out.push_str("\"content\": ");
    write_rule(out, content, depth + 1);
    out.push('\n');
    push_indent(out, depth);
    out.push('}');
}
