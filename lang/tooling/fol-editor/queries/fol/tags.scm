(fun_decl declaration: (plain_fun_decl name: (identifier) @name)) @definition.function
(pro_decl declaration: (plain_pro_decl name: (identifier) @name)) @definition.function
(log_decl declaration: (plain_log_decl name: (identifier) @name)) @definition.function
(thm_decl name: (identifier) @name) @definition.function
(thm_decl (receiver) name: (identifier) @name) @definition.method
(asm_decl name: (identifier) @name) @definition.function
(fun_decl declaration: (method_decl name: (identifier) @name)) @definition.method
(pro_decl declaration: (method_decl name: (identifier) @name)) @definition.method
(typ_decl name: (identifier) @name) @definition.class
(ali_decl name: (identifier) @name) @definition.class
(def_decl name: (identifier) @name) @definition.class
(seg_decl name: (identifier) @name) @definition.module
(std_decl name: (identifier) @name) @definition.interface
(call_expr callee: (identifier) @name) @reference.call
(call_expr callee: (field_access field: [(identifier) (keyword_name)] @name)) @reference.call
(call_expr callee: (qualified_path segment: (identifier) @name .)) @reference.call
