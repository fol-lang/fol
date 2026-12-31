(source_file) @local.scope
(plain_fun_decl) @local.scope
(plain_pro_decl) @local.scope
(plain_log_decl) @local.scope
(method_decl) @local.scope
(anonymous_fun_expr) @local.scope
(anonymous_pro_expr) @local.scope
(thm_decl) @local.scope
(asm_decl) @local.scope
(tactic_arm) @local.scope
(tactic_block) @local.scope
(quantified_expr) @local.scope
(select_arm) @local.scope
(pipe_or_handler) @local.scope
(block) @local.scope
(for_stmt) @local.scope
(each_stmt) @local.scope
(while_stmt) @local.scope
(loop_expr) @local.scope
(when_expr) @local.scope
(if_stmt) @local.scope
(if_expr) @local.scope

(fun_decl declaration: (plain_fun_decl name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition.function))
(fun_decl declaration: (method_decl name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition.method))
(pro_decl declaration: (plain_pro_decl name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition.function))
(pro_decl declaration: (method_decl name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition.method))
(log_decl declaration: (plain_log_decl name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition.function))
(thm_decl name: (identifier) @local.definition.function)
(asm_decl name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition.function)
(binder_group name: (identifier) @local.definition)
(typ_decl name: [(identifier) (string_literal) (raw_string_literal) (char_literal)] @local.definition.type)
(ali_decl name: [(identifier) (string_literal) (raw_string_literal) (char_literal)] @local.definition.type)
(param name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition)
(var_decl (typed_binding name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition))
(con_decl (typed_binding name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition))
(lab_decl (typed_binding name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition))
(select_arm binding: (identifier) @local.definition)
(pipe_or_handler binding: (identifier) @local.definition)
(iteration_header binding: (identifier) @local.definition)
(tactic_binding name: (identifier) @local.definition)
(log_clause label: (identifier) @local.definition)
(entry_variant (typed_binding name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition))
(generic_param name: [(identifier) (string_literal) (raw_string_literal) (keyword_name) (char_literal)] @local.definition)

(identifier) @local.reference
