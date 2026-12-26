/// What a writer of another language finds in FOL for a word that starts a line.
pub fn foreign_word_advice(word: &str) -> Option<&'static str> {
    Some(match word {
        "let" | "mut" | "auto" | "val" => "declare a variable with 'var name: type = value;'",
        "const" | "final" => "declare a constant with 'con name: type = value;'",
        "fn" | "func" | "function" | "proc" | "sub" => {
            "declare a function with 'fun[] name(parameter: type): type = { ... };'"
        }
        "struct" | "class" | "record" => "declare a record with 'typ Name: rec = { field: type };'",
        "enum" | "union" => {
            "declare an entry type with 'typ Name: ent = { var Case: type = value; };'"
        }
        "interface" | "trait" | "protocol" => "declare a standard with 'std Name: pro = { ... };'",
        "type" | "typedef" => {
            "declare a type with 'typ Name: type;' or an alias with 'ali Name: type;'"
        }
        "import" | "include" | "require" | "from" | "using" => {
            "import a package with 'use name: pkg = {\"package\"};'"
        }
        "pub" | "public" | "export" => {
            "make a declaration visible with the option 'exp', as in 'fun[exp]'"
        }
        "private" | "static" => "hide a declaration with the option 'hid', as in 'fun[hid]'",
        "elif" | "elsif" | "elseif" => "write 'else if (...) { ... }'",
        "switch" | "match" => {
            "choose between values with 'when (value) { case (1) { ... } * { ... } }'"
        }
        "foreach" | "until" => {
            "repeat with 'loop (condition) { ... }' or 'for (item in items) { ... }'"
        }
        "continue" => "FOL has no 'continue'; put the rest of the loop body under an 'if'",
        "throw" | "raise" => "leave a routine with an error with 'report value;'",
        "try" | "catch" => "handle the error of a call with 'call() || fallback'",
        "defer" => "run code at the end of a routine with 'dfr { ... };'",
        "delete" | "free" => "give a value back early with '[fin]name;'",
        "print" | "println" | "printf" | "echo" => "print a value with '.echo(value);'",
        _ => return None,
    })
}

/// What a writer of another language finds in FOL for the name of a type or a
/// value.
pub fn foreign_name_advice(name: &str) -> Option<&'static str> {
    Some(match name {
        "string" | "String" => "the type for text is 'str'",
        "bool" | "boolean" => "the type for true and false is 'bol'",
        "char" | "rune" => "the type for a character is 'chr'",
        "float" | "double" | "f32" | "f64" => "the type for a number with a fraction is 'flt'",
        "void" | "unit" => "a routine without a result returns 'non'",
        "integer" | "long" | "short" | "byte" | "usize" | "isize" | "i8" | "i16" | "i32"
        | "i64" | "u8" | "u16" | "u32" | "u64" => {
            "integers have the type 'int', or a width as in 'int[32]' and 'int[u8]'"
        }
        "null" | "None" | "none" | "nullptr" | "undefined" | "NULL" => "no value is written 'nil'",
        "True" => "write 'true'",
        "False" => "write 'false'",
        _ => return None,
    })
}
