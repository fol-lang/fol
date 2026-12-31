(fun_decl) @function.outer
(pro_decl) @function.outer
(log_decl) @function.outer
(thm_decl) @function.outer
(asm_decl) @function.outer
(pipe_lambda_expr) @function.outer
(standard_requirement) @function.outer
(fun_decl (plain_fun_decl (block) @function.inner))
(fun_decl (method_decl (block) @function.inner))
(pro_decl (plain_pro_decl (block) @function.inner))
(pro_decl (method_decl (block) @function.inner))
(log_decl (plain_log_decl (log_body) @function.inner))
(thm_decl (proof_block) @function.inner)
(asm_decl (asm_dispatch_block) @function.inner)
(asm_decl (asm_raw_block) @function.inner)

(typ_decl) @class.outer
(std_decl) @class.outer
(def_decl) @class.outer
(seg_decl) @class.outer
(typ_decl (type_block) @class.inner)
(std_decl (standard_block) @class.inner)

(param) @parameter.outer
(pipe_lambda_param) @parameter.outer
(call_arg) @parameter.outer
(record_field) @parameter.outer
(field_decl) @parameter.outer
(standard_field_requirement) @parameter.outer

(if_stmt) @conditional.outer
(if_expr) @conditional.outer
(when_expr) @conditional.outer
(select_stmt) @conditional.outer
(is_clause) @conditional.inner
(case_clause) @conditional.inner
(default_clause) @conditional.inner
(select_arm) @conditional.inner
(tactic_arm) @conditional.inner

(loop_expr) @loop.outer
(while_stmt) @loop.outer
(for_stmt) @loop.outer
(each_stmt) @loop.outer

(block) @block.outer
(comment) @comment.outer
(doc_comment) @comment.outer
