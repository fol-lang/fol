(fun_decl declaration: (plain_fun_decl name: (identifier) @name)) @definition.function
(pro_decl declaration: (plain_pro_decl name: (identifier) @name)) @definition.function
(log_decl declaration: (plain_log_decl name: (identifier) @name)) @definition.function
(thm_decl name: (identifier) @name) @definition.function
(asm_decl name: (identifier) @name) @definition.function
(fun_decl declaration: (method_decl name: (identifier) @name)) @definition.method
(pro_decl declaration: (method_decl name: (identifier) @name)) @definition.method
(typ_decl name: (identifier) @name) @definition.class
(ali_decl name: (identifier) @name) @definition.class
(std_decl name: (identifier) @name) @definition.interface
(call_expr callee: (identifier) @name) @reference.call
(call_expr callee: (field_access field: (identifier) @name)) @reference.call
