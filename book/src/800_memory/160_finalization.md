# Finalization

A type that claims the `fin` capability runs custom cleanup when its owner is
released. The cleanup is a compiler-owned receiver contract: a `pro` named
`finalize` that takes the value by value and returns `non`.

```fol
typ File()(fin): rec = { descriptor: int };

pro (File)finalize(): non = {
    close(self.descriptor);
    return;
};
```

An entry claims `fin` in the same way, and its finalizer runs whichever variant
the value is:

```fol
typ Slot()(fin): ent = { con FREE; con TAKEN: int; };

pro (Slot)finalize(): non = {
    when(self) { is(Slot::TAKEN(id)) { release(id); } * {} };
    return;
};
```

The finalizer is a `pro` because releasing a foreign resource is an effect. A
`fin` type cannot also claim `copy`: a value with cleanup is not trivially
duplicable.

## Scope-exit cleanup

The finalizer runs automatically when the owning scope exits, exactly once per
value:

```fol
fun[] main(): int = {
    var handle: File = { descriptor = 3 };
    return handle.descriptor;
    // handle.finalize() runs here, as the scope exits
};
```

When a value is moved, responsibility for finalization moves with it: the new
owner finalizes it, and the original binding does not.

A `[mov]` capture into a `dfr` or `edf` block is the one move that stays in the
frame. The delayed block replays at scope exit, so the value is finalized right
after the block body runs:

```fol
fun[] main(): int = {
    var handle: File = { descriptor = 3 };
    dfr[handle[mov]] {
        observe(handle.descriptor);
    };
    return 0;
    // the deferred body runs, then handle.finalize()
};
```

## What can own a `fin` value

A finalizer runs for a value that a binding, a parameter or a `dfr`/`edf`
capture owns — directly, or through a record field. A record names what it
holds, so at scope exit its owner walks the field path and runs each contained
finalizer, deepest field first:

```fol
typ Pair: rec = { left: File, right: File };

var pair: Pair = { left = { descriptor = 1 }, right = { descriptor = 2 } };
// at scope exit: right is finalized, then left
```

Ownership still decides who finalizes. Moving the holder moves the duty with it,
so the receiving routine releases the fields at *its* scope exit and the
original owner does not.

A container finalizes what it holds too. It has no field name for each value,
so at scope exit it hands out its elements one by one instead:

```fol
var pool: vec[File] = { { descriptor = 1 }, { descriptor = 2 } };
// at scope exit: every element is finalized, in order
```

That covers `vec`/`arr`/`seq` elements, `set` members, `map` keys and values,
and `opt`/`err` payloads — including a container reached through a record field.

A `vec` and the values of a `map` may grow and shrink, so a server can keep a list of
its open connections. What the container gives up is finalized at once, and what it
hands out belongs to the one who takes it:

```fol
var[mut] pool: vec[File] = {};
pool.push({ descriptor = 1 });          // the pool owns it now
pool.push({ descriptor = 2 });
pool.push({ descriptor = 3 });
pool[0] = { descriptor = 4 };           // finalizes 1
var last: opt[File] = pool.pop();       // 3 belongs to `last`
pool.truncate(1);                       // finalizes 2
pool.clear();                           // finalizes 4
```

`insert` into a `map` hands the displaced value back, and it is finalized when nobody
takes it. `get` and `values` would copy, so they are refused: lend a value with
`[bor]`, or take it out with `remove`. A map with `fin` keys cannot change.

What is still refused is a `fin` value buried *below* one of those positions:
inside a container's element, an entry variant, or a generic argument. Reaching
those would need a field walk per element at scope exit, which the compiler
cannot emit, so the program is rejected rather than skipping the cleanup:

```fol
typ Holder: rec = { file: File };

var many: vec[Holder] = { { file = { descriptor = 3 } } };
// rejected: the 'fin' value sits below the element, out of reach
```

Hold such a value directly, or give it its own binding and transfer it with
`[mov]`.

A `fin` value behind a `ptr[shared, T]`, a `ptr[weak, T]` or a mutex is refused
for the same reason: no single scope owns it, so nothing would run its
finalizer. A unique `ptr[T]` and a heap `@T` own their value and finalize it.

A pointer does so wherever it lies: in a binding, a record field, a shell, a
container, or the variant that an entry holds when it is released:

```fol
typ Slot: ent = { con FREE; con TAKEN: ptr[File]; };

var handle: File = { descriptor = 4 };
var slot: Slot = Slot::TAKEN([ref]handle);
// at scope exit: the File behind the pointer is finalized
```

An arm that takes the pointer out with `[mov]` takes over the duty as well.

## Early finalization

`[fin]value` runs the finalizer immediately and invalidates the source. The
value is finalized exactly once, so scope-exit cleanup does not run a second
time:

```fol
var handle: File = { descriptor = 3 };
observe(handle.descriptor);
[fin]handle;
// handle is now consumed; no second finalize at scope exit
```

## Panics and faults

A `panic` leaves the routine that it stands in: the `dfr` blocks and the finalizers
of that routine run first. It does not go back through the routines that called this
one, so what they own is not finalized and their `dfr` blocks do not run. A failed
`assert` and a fault that the runtime raises, such as an index out of bounds, run no
finalizer at all, not even in their own routine.

In a program this ends the process, and the operating system takes back its files
and sockets. In a library it does not: a fault inside a routine exported to C comes
back as `FOL_STATUS_PANIC`, and the process goes on. The memory, the channel ends and
the locks of the routines that were left are released then, but their finalizers do
not run, so a `std::fs::File` or a socket that one of them held stays open. An
exported routine that holds such a value while something may fail should `report` the
failure, which runs every finalizer on its way.
