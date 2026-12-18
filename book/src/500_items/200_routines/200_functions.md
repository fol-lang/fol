# Functions

Functions compared to procedure are pure. A pure function is a function that has the following properties:

- Its return value is the same for the same arguments (no variation with local static variables, non-local variables, mutable reference arguments or input streams from I/O devices).
- Its evaluation has no side effects (no mutation of local static variables, non-local variables, mutable reference arguments or I/O streams).

Thus a pure function is a computational analogue of a mathematical function. Pure functions are declared with `fun[]`
```
fun[] add(el1, el2: int[64]): int[64] = { result = el1 + el2 }
```

Current boundary:

- the current compiler requires an explicit `return` and a declared return
  type; the `result = ...` spelling, short-form return-type omission, and
  last-expression return shown here are earlier design, not current behavior
- the closures, currying, and generator material at the end of this chapter is
  later design work, not part of the current compiler surface
- nested and anonymous routine bodies cannot implicitly capture an outer local
  in the shipped compiler; pass the value through a declared parameter instead

## Purity is checked

The compiler enforces purity: a `fun` (named or anonymous) whose body performs
an effect is error `T1008`, which names the effect and asks for `pro`. The
effects are:

- hosted intrinsics that touch the terminal, the clock, the environment, child
  processes, signals, the filesystem, the network, randomness, atomics, the last
  host error, or the call stack: `.echo`, `.write`, `.read_file`, `.now_ms`,
  `.random_int`, and the rest of that family. Pure hooks such as `.len`,
  `.str_find`, `.parse_int`, and the arithmetic and conversion intrinsics are
  not effects, and neither are `panic`, `assert`, and `report`;
- a call to a `pro` or to a C import, directly, through a namespace, or as a
  method. Hosted `std` routines built on effectful intrinsics, such as
  `std::io::echo_int` and `std::fs::read_file`, are `pro`;
- spawning (`[>]`, `[spn]`), `| async`, and `| await`;
- channels: `c[tx]`, `c[rx]`, a send through a sender value, and `select`;
- `.lock()` and `.unlock()` on a mutex;
- pointers: `[ref]`, `[weak]`, `[upg]`, and writing through `[drf]p = v`;
- writes to a global binding: assignment, a mutating container method such as
  `.push`, or a `[mut, bor]` loan of it. Reading a global is not an effect.

```fol
fun[] add(a, b: int): int = {
    return a + b;
};

pro[] main(): int = {
    return .echo(add(2, 3));
};
```

Declaring `main` as `fun` here is rejected, because `.echo` is terminal output.
A `log` is checked the same way.

Routine values carry the same split. A `{fun (...): T}` value is pure, so a
`fun` may call one. A `{pro (...): T}` value may perform effects, so calling it
is itself an effect. A `fun` value fits a `{pro ...}` slot, and a `pro` value
never fits a `{fun ...}` slot:

```fol
pro[] run(step: {pro (n: int): int}): int = {
    return step(1);
};

pro[] main(): int = {
    var loud: {pro (n: int): int} = pro(n: int): int = { return .echo(n); };
    return run(loud);
};
```

A C import's callback parameter is a `{pro ...}` slot, so either kind of
closure may be handed to C.

When a function has a custom recoverable error type, use `/` after the result type:

```
fun[] read(path: str): str / io_err = {
    report "file not found";
}
```

The first `:` declares the result type, and `/` declares the routine error type.

Current `V1` note:

- a function declared as `fun[] read(...): T / E` does not return an `err[E]`
  shell value
- it returns through a recoverable routine error path
- handle that path immediately with `check(...)` or `expr || fallback`
- plain assignment, return, and ordinary expression use are rejected
- postfix `!` stays reserved for `opt[...]` and `err[...]` shell values
> **Warning**
>
>
> Functions in FOL are lazy-initialized. 
>

So it is an evaluation strategy which delays the evaluation of the function until its value is needed. You call a function passing it some arguments that were expensive to calculate and then the function don’t need all of them due to some other arguments.

Consider a function that logs a message:
```
log.debug("Called foo() passing it " + .to_string(argument_a) + " and " + .to_string(argument_b));
```
The log library has various log levels like “debug”, “warning”, “error” etc. This allows you to control how much is actually logged; the above message will only be visible if the log level is set to the “debug” level. However, even when it is not shown the string will still be constructed and then discarded, which is wasteful.


> **Tip**
>
>
> Since Fol supports first class functions, it allows functions to be assigned to variables, passed as arguments to other functions and returned from other functions.
>

### Anonymous functoins

Anonymous function is a function definition that is not bound to an identifier. These are a form of nested function, in allowing access to variables in the scope of the containing function (non-local functions).

Staring by assigning a anonymous function to a vriable:
```
var f = fun (a, b: int): int = {                                        // assigning a variable to function
    return a + b
}
.echo(f(5,6))                                                           // prints 11

var f: int = (a, b: int){                                               // this is an short alternative of same variable assignmet to function
    return a + b
}
```

It is also possible to call a anonymous function without assigning it to a variable.
```
`version 1`
fun[] (a, b: int) = {                                                   `define anonymous function`
    return a + b
}(5, 6)                                                                 `calling anonymous function`


`version 2`
(a, b: int){                                                            `define anonymous function`
    return a + b
}(5, 6)                                                                 `calling anonymous function`
```


### Closures
Functions can appear at the top level in a module as well as inside other scopes, in which case they are called nested functions. A nested function can access local variables from its enclosing scope and if it does so it becomes a closure. Any captured variables are stored in a hidden additional argument to the closure (its environment) and they are accessed by reference by both the closure and its enclosing scope (i.e. any modifications made to them are visible in both places). The closure environment may be allocated on the heap or on the stack if the compiler determines that this would be safe. 

This remains future design. Any eventual heap-allocated closure environment
must require `memo`; an implementation must not hide a source-visible heap
capability inside `core` merely as an optimization.

There are two types of closures:
- anonymous
- named

Anonymus closures automatically capture variables, while named closures need to be specified what to capture. For capture we use the `[]` just before the type declaration.
```
fun[] add(n: int): int = {
    fun added(x: int)[n]: int = {                                       // we make a named closure 
        return x + n                                                    // variable $n can be accesed because we have captured ti
    }    
    return adder()
}

var added = add(1)                                                      // assigning closure to variable
added(5)                                                                // this returns 6
```

```
fun[] add(n: int): int = {
    return fun(x: int): int = {                                         // we make a anonymous closure 
        return x + n                                                    // variable $n can be accesed from within the nested function
    }
}
```

### Currying
Currying is converting a single function of "n" arguments into "n" functions with a "single" argument each. Given the following function:
```
fun f(x,y,z) = { z(x(y));}
```
When curried, becomes:
```
fun f(x) = { fun(y) = { fun(z) = { z(x(y)); } } }
```
 And calling it woud be like:
 ```
f(x)(y)(z)
 ```
However, the more iportant thing is taht, currying is a way of constructing functions that allows partial application of a function’s arguments. What this means is that you can pass all of the arguments a function is expecting and get the result, or pass a subset of those arguments and get a function back that’s waiting for the rest of the arguments. 
 ```
fun calc(x): int = {
    return fun(y): int = {
        return fun (z): int = {
            return x + y + z
        } 
    }
}

var value: int = calc(5)(6)                                             // this is okay, the function is still finished
var another int = value(8)                                              // this completes the function

var allIn: int = calc(5)(6)(8)                                          // or this as alternative
 ```

### Higer-order functions
A higher-order function is a function that takes a function as an argument. This is commonly used to customize the behavior of a generically defined function, often a looping construct or recursion scheme.

They are functions which do at least one of the following:

- takes one or more functions as arguments
- returns a function as its result

```
//function as parameter
fun[] add1({fun adder(x: int): int}): int = {
    return adder(x + n)
}

//function as return
fun[] add2(): {fun (x: int): int} = {
    var f = fun (a, b: int): int = {
        return a + b
    }    
    return f
}
```
### Generators (future design)

Generators and the language `yield` expression are not part of the shipped
`V1`, bounded `V2`, or `V3` contracts. The lexer, parser, and resolver preserve
the syntax, which also lets tree-sitter keep it readable, but the current
typechecker rejects `yield` and lowering retains a defensive unsupported
boundary. Parser or highlighting support must not be read as executable
generator support.

An earlier design sketch proposed a container-returning routine that yielded
one value at a time:

<!-- fol: design -->
```
fun someIter: vec[int] = {
    var curInt = 0;
    loop(){
        yield curInt.inc(1)
    }
}
```

That snippet is a future syntax sketch, not current source. Its eligible return
types, ownership behavior, suspension model, lowering, and runtime contract
remain undecided. Generator `yield` is also unrelated to V3 `| async` and
`| await`, which produce and consume internal eventuals without suspending the
calling routine as a generator.
