# Matching

Current boundary:

- `is(...)`, `case(...)`, `on(...)`, and `*` default arms are the current
  compiler surface
- `when(v)` over an `ent` sum type supports payload destructuring with
  `is(Type::Variant(binding))`, wildcard `is(Type::Variant(_))`, and unit
  `is(Type::Unit)`. Covering every variant makes `*` optional; omitting a
  variant without `*` is a compile error listing the missing variants. A
  binding looks at a payload that must be moved, and the entry keeps it until
  the arm takes it with `[mov]`. Matching
  `[bor]v` or a `[bor]` parameter avoids cloning the scrutinee. Multi-arm `ent`
  and integer-constant `when` blocks compile to a single jump-table `match`.
- `in` (range/set matching) and `has` (membership) arms are declared syntax
  whose semantics are later-milestone work; the compiler rejects them with
  explicit boundary diagnostics

## Entry destructuring

```fol
when(v) {
    is(Value::Nil) { return "nil"; }
    is(Value::Bool(b)) { return std::fmt::bol_to_str(b); }
    is(Value::Int(n)) { return std::fmt::int_to_str(n); }
    is(Value::Float(f)) { return .flt_to_str_exact(f); }
    is(Value::Table(id)) { return "table#" + std::fmt::int_to_str(id); }
};
```

## Variable
As variable assignment:
```
var checker: str = if(variable) { 
    in {..10} -> "in range of 1-10"; 
    in {11..20} -> "in range of 11-20";
    * -> "out of range";
}

var is_it: int = if(variable) { 
    is "one" -> 1; 
    is "two" -> 2; 
    * -> 0;
}

var has_it: bol = if(variable) { 
    has "o", "k" -> true; 
    * -> false;
}
```


## Function
As function return:
```
fun someValue(variable: int): str = when(variable) { 
    in {..10} -> "1-10"; 
    in {11..20} -> "11-20"; 
    * -> "0";
}
```
