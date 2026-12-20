(fun_decl) @function.outer
(pro_decl) @function.outer
(log_decl) @function.outer
(thm_decl) @function.outer
(asm_decl) @function.outer
(fun_decl (plain_fun_decl (block) @function.inner))
(fun_decl (method_decl (block) @function.inner))
(pro_decl (plain_pro_decl (block) @function.inner))
(pro_decl (method_decl (block) @function.inner))

(typ_decl) @class.outer
(std_decl) @class.outer
(typ_decl (type_block) @class.inner)

(param) @parameter.outer
(call_arg) @parameter.outer

(if_stmt) @conditional.outer
(if_expr) @conditional.outer
(when_expr) @conditional.outer
(select_stmt) @conditional.outer

(loop_expr) @loop.outer
(while_stmt) @loop.outer
(for_stmt) @loop.outer
(each_stmt) @loop.outer

(block) @block.outer
(comment) @comment.outer
(doc_comment) @comment.outer
