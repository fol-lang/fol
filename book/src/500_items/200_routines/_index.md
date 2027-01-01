# Routines

Routines are callable declarations.

FOL has four routine families:
- `pro`:
  procedures, the only routines that may perform effects
- `fun`:
  functions: pure value-producing computation, checked by the compiler (see
  [Functions](./200_functions.md#purity-is-checked))
- `log`:
  logicals: relations, pure like `fun` (see [Logicals](./400_logicals.md))
- `asm`:
  assembly routines: target-specific native assembly blocks with optional
  `fallback` arms or inline lowering

Routine declarations support a shared structural pattern:

<!-- fol: fragment -->
```fol
fun[options] name(params): return_type = { body }
pro[options] name(params): return_type = { body }
log[options] name(params): return_type = { body }
asm[options] name(params): return_type = { ... }
```

FOL also allows an alternate header style:

<!-- fol: fragment -->
```fol
fun[options] name: return_type = (params) { body }
```

This chapter family covers parameters, calls, defaults, variadics, return values, and routine-specific semantics.

Current `V1` routine model:

- values are returned with an explicit `return`; there is no implicit `result`
  variable in the current compiler
- the short form that omits the return type is not current; the return type
  must be declared
- last-expression / implicit-tail return is not current
- routine overloading is not supported; duplicate routine names are rejected
- a routine that declares a recoverable error type (`: T / E`) must have both a
  return path and a `report` path

## Promises

A `fun`, a `pro`, an `asm`, or a method may promise in its options what it never
does:

| Option | What the routine promises |
|---|---|
| `no_panic` | nothing it reaches can stop the program with a fault: no overflow, no division by zero, no index out of range, no empty shell that is unwrapped, no `panic` |
| `no_alloc` | nothing it reaches takes heap memory |
| `no_io` | nothing it reaches talks to the world outside of the program: files, the terminal, the clock, randomness, the network, other programs, C functions |

```fol
fun[exp, no_panic, no_alloc, no_io] clamp(x, low, high: int): int = {
    if (x < low) {
        return low;
    } else {
    };
    if (x > high) {
        return high;
    } else {
    };
    return x;
};
```

The compiler follows every call and refuses a routine that breaks its promise
with error L1003. The message names the way to the instruction:

```text
`step` promises `no_alloc`, but it calls `grow`, which pushes to a vector (src/main.fol:4)
```

`fol code check`, `build`, `run`, and `test` all check the promises, and the
answer is the same in a debug and in a release build. `report` is an ordinary
result, so it breaks no promise.

An operation that a proof has shown to be safe cannot fault. With a contract, a
routine may compute and still promise `no_panic`:

```fol
fun[no_panic, req = 0 <= x and x <= 1000, ens = res == x + 1] bump(x: int): int = {
    return x + 1;
};
```

The promise then holds for callers that keep `req`. A caller that makes the same
promise has to have that proved of its call.

Some calls cannot be followed: a routine that is a value or an argument, and a C
function. They break every promise. A call of an `asm` routine breaks each
promise that the `asm` routine does not make itself. What an `asm` routine
promises is taken on trust, and `fol tool proof audit` lists it. A generic routine is
checked for each of the types that the program uses it with.

The compiler keeps to what it can show and refuses the rest. A value such as a
`vec[int]` that is passed or returned as a whole counts as a copy on the heap,
so a `no_alloc` routine takes it as a borrow (`xs[bor]: vec[int]`). The arm of a
`when` that names such a payload counts as a copy too.

The promises do not cover a stack that runs out, a loop that does not end, or
the globals of a library, which are set when C calls it for the first time. They
do not cover what a fault does on its way out either: it prints its message, and
a `panic` with a value other than a text takes memory to write it.

`no_panic`, `no_alloc`, and `no_io` are ordinary names everywhere else.

## Types
There are two main types of routines in fol:

- Procedures

    A procedure is a piece of code that is called by name. It can be passed data to operate on (i.e. the parameters) and can optionally return data (the return value). All data that is passed to a procedure is explicitly passed.

- Functions

    A function is called pure function if it always returns the same result for same argument values and it has no side effects like modifying an argument (or global variable) or outputting to I/O. The only result of calling a pure function is the return value.

## Parameters
### Formal parameters

Routines typically describe computations. There are two ways that a routine can gain access to the data that it is to process: through direct access to nonlocal variables (declared elsewhere but visible in the routine) or through parameter passing. Data passed through parameters are accessed using names that are local to the routine. Routine create their own unnamed namespace. Every routine has its own Workspace. This means that every variable inside the routine is only usable during the execution of the routine (and then the variables go away). 

Parameter passing is more flexible than direct access to nonlocal variables. Parameters are special variables that are part of a routine’s signature. When a routine has parameters, you can provide it with concrete values for those parameters. The parameters in the routine header are called formal parameters. They are sometimes thought of as dummy variables because they are not variables in the usual sense: In most cases, they are bound to storage only when the routine is called, and that binding is often through some other program variables.

Parameters are declared as a list of identifiers separated by semicolon (or by a colon, but for code cleanness, the semicolon is preferred). A parameter is given a type by : typename. If after the parameter the `:` is not declared, but `,` colon to identfy another paremeter, of which both parameters are of the same type if after the second one the `:` and the type is placed. Then the same type parameters continue to grow with `,` until `:` is reached.
```
fun[] calc(el1, el2, el3: int[64]; changed: bol = true): int[64] = { return el1 + el2 - el3; }
```

In routine signatures, you must declare the type of each parameter. Requiring type annotations in routine definitions is obligatory, which means the compiler almost never needs you to use them elsewhere in the code to figure out what you mean.

Routine names are unique: declaring two routines with the same name in one
scope is rejected, so there is no overload-resolution step. Give the variants
distinct names, or take a generic parameter when the bodies are the same shape:

```fol
fun[] twice_int(value: int): int = {
    return value + value;
};

fun[] twice_str(value: str): str = {
    return value + value;
};
```

### Actual parameters
routine call statements must include the name of the routine and a list of parameters to be bound to the formal parameters of the routine. These parameters are called actual parameters. They must be distinguished from formal parameters, because the two usually have different restrictions on their forms.

#### Positional parameters

The correspondence between actual and formal parameters, or the binding of actual parameters to formal parameters - is done by position: The first actual parameter is bound to the first formal parameter and so forth. Such parameters are called positional parameters. This is an effective and safe method of relating actual parameters to their corresponding formal parameters, as long as the parameter lists are relatively short. 

```
fun[] calc(el1, el2, el3: int): int = { return el1 + el2 - el3; }

pro[] main(): int = {
    calc(3,4,5);                                            // calling routine with positional arguments
}
```

#### Keyword parameters

When parameter lists are long, however, it is easy to make mistakes in the order of actual parameters in the list. One solution to this problem is with keyword parameters, in which the name of the formal parameter to which an actual parameter is to be bound is specified with the actual parameter in a call. The advantage of keyword parameters is that they can appear in any order in the actual parameter list. 

```
fun[] calc(el1, el2, el3: int): int = { return el1 + el2 - el3; }

pro[] main(): int = {
    calc(el3 = 5, el2 = 4, el1 = 3);                        // calling routine with keywords arguments
}
```
#### Mixed parameters
Keyword and positional arguments can be used at the same time too. In `V1`,
ordinary positional arguments must come before named arguments. After a named
argument appears, later ordinary arguments are rejected because position is no
longer well defined.

The one supported exception is call-site unpack for the final variadic
parameter. `...items` may appear after named arguments when it is feeding that
final variadic input.

```
fun[] calc(el1, el2, el3: int, el4, el5: flt): int = { result[0] = ((el1 + el2) * el4 ) - (el3 ^ el5);  }

pro[] main(): int = {
    calc(3, 4, el5 = 2, el4 = 5, el3 = 6);                  // element $el3 needs to be keyworded at the end because 
                                                            // its positional place is taken by keyword argument $el5
}
```

This remains invalid:

<!-- fol: fragment -->
```fol
calc(el3 = 5, 4, el1 = 3)
```

But this is valid in `V1` when the last parameter is variadic:

```fol
fun[] score(base: int, step: int = 2, extras: ... int): int = {
    return base;
};

fun[] run(): int = {
    var extras: seq[int] = {4, 5};
    return score(base = 3, ...extras);
};
```

### Default arguments
Formal parameters can have default values too. A default value is used if no
actual parameter is passed to the formal parameter.

In `V1`:

- omitted parameters use their declared default
- named arguments may skip over defaulted parameters
- defaults can coexist with a final variadic parameter

```
fun[] calc(el1, el2, el3: int, rise: bol = true): int = { result[0] = el1 + el2 * el3 | this | el1 + el2;  }

pro[] main(): int = {
    calc(3,3,2);                                            // this returns 6, last positional parameter is not passed but 
                                                            // the default `true` is used from the routine declaration
    calc(3,3,2,false)                                       // this returns 12
    calc(el1 = 3, el2 = 3, el3 = 2)                         // named arguments may also rely on the default
}
```

### Variadic routine
The use of `...` as the type of argument at the end of the argument list
declares the routine as variadic. This must appear as the last argument of the
routine.

In `V1`, the final variadic parameter is bound as a `seq[...]` value. Extra
trailing call arguments are collected into that sequence.

```
fun[] calc(rise: bol; ints: ... int): int = { result[0] = ints[0] + ints[1] + ints[2] * ints[3] | this | ints[0] + ints[1];  }

pro[] main(): int = {
    calc(true,3,3,3,2);                                     // this returns 81, four parmeters are passed as variadic arguments
    calc(true,3,3,2)                                        // this returns 0, as the routine multiplies with the forth varadic parameter
                                                            // and we have given only three (thus the forth is initialized as zero)
}
```

Call-site unpack is the companion feature to variadics. It forwards an existing
sequence into the final variadic parameter:

```fol
fun[] calc(rise: bol; ints: ... int): int = {
    return ints[0];
};

fun[] run(values: seq[int]): int = {
    return calc(true, ...values);
};
```

This also works after named arguments:

```fol
fun[] score(base: int, step: int = 2, extras: ... int): int = {
    return base;
};

fun[] run(values: seq[int]): int = {
    return score(base = 3, ...values);
};
```

`V1` intentionally does not support pseudo-arguments such as
`extras[0] = 1` at call sites. Variadic inputs are still just routine
parameters, so call binding stays limited to:

- ordinary positional arguments
- named arguments by declared parameter name
- one final `...sequence` unpack for the variadic tail

> **Warning**
>
>
> Nested procedures don't have access to the outer scope, while nested function have but can't change the state of it.
>

## Return

A routine always declares its return type after the formal parameters, and a
value leaves the routine through an explicit `return`:

```
fun[] add(el1, el2: int[64]): int[64] = {
    return el1 + el2;
};
```

There is no short form that omits the return type, no implicitly declared
`result` variable, and no last-expression return: a routine body that falls off
the end without `return` does not produce a value. Every path has to end in
`return`, `report`, `panic`, a call of a `nev` routine, or an
[endless loop](../../200_expressions/200_sta/100_control.md#endless-loops).

> **Info**
>
>
> Routine summary:
>
> - routines declare a success type after `:`
> - routines may also declare a recoverable error type after `/`
> - `report expr` exits through that declared error path
> - routine call results declared with `/ ErrorType` are not `err[...]` shell
>   values
> - use `check(...)` or `expr || fallback` for those calls
> - ordinary plain-value use of `/ ErrorType` calls is rejected
> - keep postfix `[uwp]` for `opt[...]` and `err[...]` shell values
>

Recoverable error-aware routines use the current signature form:

```
fun[] read(path: str): int / str = {
    report "missing path";
};
```

and are handled at the call site with `check(...)` or `||` rather than shell
unwrap or plain propagation.

Intrinsic note:

- `.echo(...)` is a dot-root diagnostic intrinsic
- `check(...)` is a keyword intrinsic for recoverable-call inspection
- `panic(...)` is a keyword intrinsic for immediate abort

Model reminder:

- any routine example that calls `.echo(...)` assumes a `memo` artifact with
  bundled `std` support available
- routine examples without hosted behavior should stay valid in `core` or
  `memo` where the surrounding chapter claims they are model-neutral

`return` and `report` can also exit a routine early from within control flow.
See the recoverable-error chapter for the full contract and the
shell-vs-routine distinction.
