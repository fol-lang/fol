# Ownership

FOL's V3 memory model uses compile-time ownership. It does not add a garbage
collector, runtime ownership tags, or user-defined destructors.

V3 ships unique heap ownership, move checking, lexical borrowing, and typed
unique/shared pointers. Transfer behavior follows the value type, not merely
the binding's location: clone-safe values are copied by cloning, while unique
ownership and aggregates containing unique ownership move.

## Stack and heap bindings

Bindings live on the stack unless heap allocation is explicit:

```fol
var stack_value: int = 64;
var[new] heap_value: int = 64;
@var other_heap_value: int = 64;
```

`@var` is sugar for a binding with `[new]`. Heap allocation requires the
`memo` capability model. A `memo` artifact with bundled `std` remains
heap-capable, but allocation does not itself require hosted APIs. Ownership
checking is a compile-time rule and is also active in `core`.

There is no `[@]` binding option and no manual `.free()`. A `.de_alloc()`
placeholder once stood here and was deleted: it named no allocator and no
destructor provenance.
A unique heap value is one heap block with one owner, freed implicitly when its
owning scope ends.

## Assignment and ownership transfer

Assignment and rebinding use the value's ownership class:

- clone-safe values clone, so the source and destination remain usable
- heap-owned values and unique pointers move, so the source becomes
  inaccessible
- an aggregate is move-only when it contains a move-only value
- a shared pointer clones its reference count instead of moving its source

```fol
fun[] main(): int = {
    var stack_a: int = 2;
    var stack_b: int = stack_a;

    @var heap_a: int = 3;
    @var heap_b: int = [mov]heap_a;

    return stack_a + stack_b;
};
```

The transfer itself must state its operation. Writing `@var heap_b: int =
heap_a;` is rejected with `O1001`, because a move-only value never transfers
implicitly: `[mov]` moves it, `[cpy]` and `[cln]` produce an independent value.

Adding a later read of `heap_a` to that body — say `return heap_a;` after the
`[mov]` — is a compile error in the `O####` OWNERSHIP diagnostic family. The
diagnostic points at both the invalid use and the transfer site.
A clone-safe transfer copies the value; a unique transfer hands over the same
heap block and leaves the source unusable. No runtime tag decides which
operation occurs.

Evaluating a move-only value as a standalone expression is also a transfer even
when its result is discarded. Lowering still evaluates that expression, so the
source cannot be used afterward. Clone-safe scalar expression statements remain
usable because their values clone.

A whole mutable binding can be reinitialized after its old value moves:

```fol
var[mut] pointer: ptr[int] = [ref]first;
consume(pointer);
pointer = [ref]second;
return [drf]pointer;
```

The assignment target is a storage place, not a read of the missing old value.
The right-hand side is checked and transferred first, then a successful store
makes the binding usable again. Ordinary mutability and active-borrow rules
still apply. Self-assignment of a live mutable owner transfers the value through
the assignment and leaves the same binding initialized. Assignment is a
statement and does not yield a second copy of the stored value.

Transferring a move-only record field consumes the whole source binding. V3
does not leave a partially moved record available through its other fields.
Any indexed read whose element or map value is move-only remains unsupported,
including selecting a clone-safe field from that element afterward. Index access
materializes the whole element, so these containers need an explicit removal
operation rather than a clone-based read.

Container queries are observations, not transfers. `.len(local)` and indexed
lookup through direct locals preserve the receiver and map key, including when
their types contain unique pointers. A move-only receiver or key reached
through a field projection is not yet observable because V3 has no place-aware
projection IR; such a lookup is rejected instead of partially moving its
source. The same boundary rejects nested field access through a move-only
intermediate.

Dereferencing is a by-value operation whose ownership effect depends on the
pointee. `[drf]pointer` clones a clone-safe pointee and leaves the pointer usable.
If the pointee is move-only, dereferencing a direct unique `ptr[T]` transfers
the pointee and consumes that pointer. A shared or borrowed pointer cannot
surrender a move-only pointee, so those dereferences are rejected; their
read-only dereference is available only when the pointee is clone-safe.

Dereferencing a unique-pointer field is also a place observation, not a whole
field transfer. Until V3 has place-aware projection IR, `[drf]record.pointer` is
rejected even when its pointee is clone-safe; otherwise backend lowering would
partially move the pointer just to observe its target. Direct pointer bindings
remain available. A field containing `ptr[shared, T]` can be dereferenced when
`T` is clone-safe.

Forward slices currently create a new `vec[...]` or `seq[...]` by cloning the
selected elements. Their element type must therefore be clone-safe. Fixed-size
array slices need a distinct runtime-sized result contract and remain
unsupported. Ordinary collection iteration is also index-based and clone-based,
so a collection containing move-only elements cannot use it yet. Channel
receiver iteration is different: it consumes each payload and may carry
move-only values.

Top-level storage is limited to clone-safe, non-borrowed values that are safe in
the backend's shared static cells. Move-only values, borrowed values, full
channels, and values containing `ptr[shared, T]` must be declared inside a
routine. This prevents global loads from duplicating unique ownership, extending
a lexical borrow to static lifetime, or reaching a non-atomic reference count
from several threads.

A `when` result transfers the final value of the selected branch into its join
value. Branches are checked from the same incoming ownership state, so the same
owner may be transferred by mutually exclusive alternatives. After the `when`,
every owner that could have been transferred by a continuing branch is treated
as moved.

Value-matching `when` arms use the same equality contract as `==`: selector and
case values must have the same equality-safe scalar type. Pointer, record, and
other move-only selectors are rejected rather than being moved by an implicit
comparison. A `when` without value arms is instead a boolean control gate, so it
also rejects move-only selectors rather than evaluating and silently moving an
unused owner.

Loop bodies are lexical scopes that execute once per iteration. The body and
the repeated condition may transfer a move-only binding declared outside the
loop when the binding has a value again on every way back to the start:

```fol
loop (left > 0) {
    left = left - 1;
    send([mov]packet);
    packet = make_packet(left);
};
```

Without the last assignment, or with that assignment in only one arm of a
`when`, the next iteration could find `packet` empty, and the transfer is
rejected. A transfer that is followed by `break`, `return`, `report` or
`panic` never reaches another iteration and needs no new value. After the loop
the binding is treated as moved when the condition or any `break` can leave the
loop with the value gone. The same holds for single fields and for eventuals.

Deferred bodies also participate in ownership checking. When a `dfr` or `edf`
body references a move-only binding from an enclosing scope, that binding is
reserved until the registration scope exits and the selected deferred work has
run. A later transfer in the same scope is rejected with both the transfer and
deferred-use locations. If the deferred block belongs to a nested scope, the
reservation ends with that nested scope.

Reinitializing an already-moved binding inside `dfr` or `edf` is rejected in
V3. The assignment runs only at scope exit, so applying its ownership effect
when the deferred body is registered would unsafely expose the binding before
the new value exists.

## Looking into a shell or an entry

`on(name)` and `is(Type::Variant(name))` give an arm a name for a payload. When
the payload must be moved, the name only looks at it. The owner keeps the
payload, can be matched again, and finalizes it at the end of its own scope:

```fol
var found: opt[File] = open(1);
when(found) { on(file) { observe([bor]file); } * { } };
when(found) { on(file) { observe([bor]file); } * { } };
// `found` is finalized where its scope ends
```

This is the same for a local, a parameter, a field and a borrowed place. While
the name is still used, the owner cannot be moved, reset or changed (`O2001`).

The arm takes the payload when it moves the name:

```fol
when(found) {
    on(file) {
        if(wanted) { keep([mov]file); } else { observe([bor]file); };
    }
    * { }
};
```

Only the way that takes the payload moves it out of the owner. After the arms
join, `found` counts as moved, as after any other move in a branch, and needs a
new value before its next use. Moving a single part, as in `[mov]file.tag`,
takes the whole payload out of the owner, and the arm finalizes the rest.

A payload cannot be taken out of a `[bor]` or `[mut, bor]` place, nor out of a
field of a value with a finalizer (`O1001`). A value without an owner, such as
the result of a call, belongs to the arm. So does the payload of
`when([mov]found)`. A `lin` payload still has to be released in the arm.

## Recursive owned data

Owned heap indirection gives recursive types a finite runtime shape:

```fol
typ Node: rec = {
    value: int,
    next: opt @Node,
};
```

In type position, `@Node` means an owned heap `Node`. The example above lowers
to one fixed-size layout whose recursive field is an optional pointer to another
heap `Node`.

A container whose elements live on the heap does the same, so
`below: vec[Node]` is a finite recursive field too. See
[Recursive types](../400_type/200_container.md#recursive-types).

A recursive edge by value is invalid:

```fol
typ Bad: rec = {
    next: Bad,
};
```

Such a type has no finite value layout. The compiler recommends a container
such as `vec[Bad]` or an owned edge such as `opt @Bad` instead.

## Borrowing

A borrow is an alias that does not take ownership:

```fol
var owner: Node = { value = 7, next = nil };
var[bor] view: Node = owner;
var value: int = view.value;
```

`[bor]owner` borrows from an owner as an expression:

```fol
var[bor] view: Node = [bor]owner;
```

Borrowing is non-lexical. A borrow stays active only until its last use, not
until the end of the lexical scope where its binding was created. Once a loan's
final read has passed, the owner becomes usable again in the same scope with no
explicit give-back. Each way through the code counts on its own, so the owner is
usable in an arm that leaves the routine or the loop before any later use:

```fol
var[bor] view: Node = owner;
if (done) {
    owner = other;
    return;
} else {};
inspect(view);
```

An `[end]view` on only some of the ways is the exception: the loan then stays in
place on the others until the scope ends.

While a borrow is active:

- the owner cannot be read, written, moved, or borrowed incompatibly
- an immutable borrower is read-only
- a borrowed value cannot transfer move-only data out of its owner; clone-safe
  observations remain available
- any mutable borrower excludes every other borrower of that owner, except one
  that borrows another field of it

Leaving the scope returns access to the owner automatically:

```fol
var owner: Node = { value = 7, next = nil };
{
    var[bor] view: Node = owner;
    var value: int = view.value;
};
return owner.value;
```

`[end]view` gives a borrow back before scope exit. A returned borrow cannot be used
again; attempting to read `view` afterward reports `O2004` with the give-back
site as related information:

```fol
var[bor] view: Node = owner;
var value: int = view.value;
[end]view;
return view.value;
```

The `!` prefix is give-back only. It is not deletion or manual memory free.

A borrow binding may be reborrowed: `[bor]view` creates a nested loan from an
existing borrow, released like any other loan by its last use or an explicit
`[end]`. A reborrow cannot outlive the loan it derives from.

## Mutable borrowing

A mutable borrow requires both an explicitly mutable owner and an explicitly
mutable borrow binding:

```fol
var[mut] owner: Node = { value = 7, next = nil };
var[mut, bor] view: Node = owner;
view.value = 9;
[end]view;
return owner.value;
```

`var[bor]` is immutable unless `mut` is also present. A `var[mut, bor]` binding
may update the original owner, but it still does not own the value and cannot
move unique data out of it. Attempting a mutable borrow from `var[imu]`, or
creating another borrow while a mutable borrow is active, is an `O####`
ownership diagnostic.

## Lending a part of a value

A loan can point at any place inside an owner: a field, an element of an array
or a vector, the value of a map key, what a pointer holds, the payload of an
`opt` or `err` shell, and every nesting of them:

```fol
var node: Node = { value = 7, next = nil };
var held: ptr[Node] = [ref][mov]node;
inspect([bor]held[]);
update([mut, bor]held[]);
var[bor] view: Node = held[];
```

The loan is the place itself. Nothing is copied or moved, a write through a
`[mut, bor]` loan changes the owner, and the owner finalizes the value once, at
its own end. This holds for a move-only value too, so an element that cannot be
read out of its container can still be lent. The whole owner is lent while the
loan is used.

A loan out of `nil`, a missing map key, or an index past the end is a runtime
fault, like a read of the same place. A place cannot be lent as `[mut, bor]`
(`O2003`) when it is reached through a `[bor]` loan or a `ptr[shared, T]`, when
it is an element of a `seq` or a `set`, or when it belongs to a module-level
binding. A `[bor]` loan of these is allowed.

## Borrows inside other values

A record field, an entry payload, a container element, an `opt` or `err` shell,
and a closure capture can all hold a borrow:

```fol
typ View: rec = { node: Node[bor] };

var owner: Node = { value = 7, next = nil };
var view: View = { node = [bor]owner };
var[mut] lent: vec[Node[bor]] = {};
lent.push([bor]owner);
```

A value that holds a borrow follows the same rules as the borrow itself. Copying
the value, storing it in another one, passing it through a call, or reading a
field out of it carries the borrow along.

While such a value is still used:

- its owner cannot be moved, reassigned, written, finalized, or mutably
  borrowed (`O2001`, `O2002`); it can still be read, unless the held borrow is
  mutable
- its owner must stay in scope, so the value cannot be stored in a binding that
  outlives the owner (`O1001`)

What the value may do with its owner depends on the borrow it holds:

- a held `[bor]` borrow is read-only at any depth: `view.node.value = 9` is
  refused, also when `view` itself is `var[mut]` (`O2003`)
- a held `[mut, bor]` borrow writes to the owner, so a borrow that is stored
  through it is stored in the owner and has to live as long
- copying a value that holds a `[mut, bor]` borrow leaves the original at rest
  until the last use of the copy (`O2001`, `O2002`), and such a value cannot be
  copied out of a read-only borrow (`O2003`) or captured by value in a routine
  value (`O1001`)

A deferred block counts as a use on every way out of its scope, so it cannot
release the owner of a borrow that the routine returns.

A value that holds a borrow of a local cannot leave the routine at all. It cannot
be returned, reported, sent into a channel parameter, or stored through a
`[mut, bor]` parameter (`O1001`):

```fol
fun[] views(): vec[Node[bor]] = {
    var owner: Node = { value = 7, next = nil };
    var lent: vec[Node[bor]] = { [bor]owner };
    return lent;                              // rejected: `owner` ends here
};
```

A borrow that came in through a borrowed parameter may leave again, because its
owner belongs to the caller. A temporary value has no owner to outlive, so a
borrow of one cannot be stored: bind the value to a name first.

## Borrow parameters

Routine parameters use the same explicit option position:

```fol
fun[] inspect(item[bor]: Node): int = {
    return item.value;
};
```

The routine receives a reference, not a copy. Passing an owner requires an
explicit `[bor]owner`; an existing compatible borrow binding can be passed directly
and reused by later `[bor]` calls. The call borrow ends when the call returns,
while an existing borrow binding keeps its surrounding lexical lifetime.
Parameter spelling or casing never changes ownership semantics;
`name[bor]: T` is the only borrow-parameter form. A borrowed parameter can
observe clone-safe data, but it cannot return or forward a move-only value as
an owned argument.

A literal can be lent as well. It is built as the type that the parameter looks
at, and it lives until the call is over:

```fol
fun[] total(items[bor]: vec[int]): int = {
    var[mut] sum: int = 0;
    for (item in items) { sum = sum + item; };
    return sum;
};

fun[] main(): int = {
    var first: int = 4;
    return total([bor]{ first, 5 }) + total([bor]{});
};
```

Borrowing is compile-time-only and legal in `core`. It does not allocate or add
runtime reference bookkeeping.

## Named lifetimes

When a routine returns a borrow, the compiler must know which input the result
may alias. A lifetime parameter `L: lif` names a single region and ties the
borrowed inputs and the borrowed result together:

```fol
fun pick(L: lif, M: lif)(left: Item[bor=L], right: Item[bor=M]): Item[bor=L] = {
    return left;
};
```

`Item[bor=L]` is a borrow bound to region `L`. The typechecker tracks named
lifetime labels across returns and reborrows:

- Returning a borrow rooted in a different lifetime (`right: Item[bor=M]`) from
  a routine promising `Item[bor=L]` is rejected at compile time (`O1001`).
- At the call site `var[bor] r: Item = pick([bor]a, [bor]b)`, the active loan on
  `r` tracks only the parameter(s) matching the returned lifetime `L` (`a`),
  leaving unrelated borrowed arguments (`b`, bound to `M`) free to mutate while
  `r` is live.
- A routine that borrows a single input and returns a borrow may leave the
  region implicit; naming it is required when several borrows need distinct or
  shared result regions.

## Receiver ownership

A method states how it takes its receiver with the same option position; the
receiver binds to `self`:

```fol
fun (Node[bor])inspect(): int = { return self.value; };
pro (Node[mut, bor])update(): non = { self.value = 9; return; };
fun (Node)consume(): int = { return self.value; };
```

A `fun` may take a shared `[bor]` receiver or move its receiver by value; only a
`pro` may take a mutable `[mut, bor]` receiver or mutable `[mut, bor]` parameters
(`pro step(vm[mut, bor]: Vm, argc: int): int / LuaErr` and first-class routine
values `{pro (vm[mut, bor]: Vm, argc: int): int / LuaErr}`). At the call site the
ownership operation binds the receiver directly, with no surrounding parentheses:

```fol
[bor]node.inspect();
[mut, bor]node.update();
[mov]node.consume();
```

Place paths rooted in a mutable binding or `[mut, bor]` parameter — such as
`vm.tables[id].metatable = mt`, `vm.tables[id].items[k] = val`,
`vm.tables[id].items.push(v)`, `.len(vm.tables[id].items)`, and
`[mut, bor]vm.tables[id].update()` — operate directly on the place in a single
statement without cloning intermediate records or containers. Passing two
`[mut, bor]` arguments rooted in the same binding is rejected for aliasing.

`[op]receiver.method()` groups as `([op]receiver).method()`: the operation
describes how the receiver crosses the call boundary, not the call's result, and
a `[mut, bor]` receiver's field updates persist to the original binding. The
rule is scoped to a trailing method call — a plain place chain keeps the
operation over the place, so `[mov]bundle.held` still moves the `held` subfield
rather than `bundle`. The same grouping applies to the bracket unary operations,
so `[drf]pointer.method()` dereferences `pointer` and then calls the method.

## Closure captures

An anonymous routine used as a first-class value declares how outer locals
enter its environment with the same capture list delayed blocks use. The
routine value's type is its visible call signature; the environment re-supplies
the captured values on every invocation:

```fol
var base: int = 30;
var adder: {fun (n: int): int} = fun(n: int)[base[cpy]]: int = { return n + base; };
var first: int = adder(12);
```

`[cpy]` and `[cln]` duplicate the outer value into the environment, leaving the
source live. `[mov]` transfers a clone-safe value and invalidates the outer
binding; moving a move-only value into a routine value is rejected because the
closure may run more than once — spawn the routine directly when the value
should transfer into exactly one execution.

A local, nonescaping closure may also borrow: `[bor]` captures infer their
lifetime as the enclosing scope. The owner stays readable but is frozen — no
mutation, no transfer — while the closure can still run, and the closure value
itself cannot escape that scope: returning it, passing it to a call, storing
it, or rebinding it is rejected. The one sanctioned crossing is a parameter
whose routine type names its environment lifetime — `{fun (): int}[bor=L]`
with a declared `L: lif` — which receives the closure and obeys the same
nonescaping rules inside the callee
(`examples/mem_closure_env_lifetime_m2` and
`examples/fail_mem_closure_env_leak_m2` pin that boundary). Channel-endpoint captures never enter routine
values (`examples/mem_closure_capture_m2`, `examples/mem_closure_borrow_m2`,
`examples/fail_mem_closure_move_only_m2`, and
`examples/fail_mem_closure_escape_m2` pin the contract).
