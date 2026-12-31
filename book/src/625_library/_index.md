# The Standard Library

`std` is a FOL package that ships with the compiler. It is ordinary FOL source —
you can read every line of it — layered over the intrinsics described in the
[intrinsics chapter](../300_meta/100_buildin.md).

That split is the thing to hold onto. An intrinsic exists because the compiler
must understand it: it crosses an OS boundary, it is the only way to observe a
builtin, or it is something FOL would get subtly wrong (Unicode tables, float
bit layout, calendar arithmetic). Everything else belongs here, in FOL, where
you can read it and fix it. SHA-256, base64, CSV, JSON, sorting, path handling
and the rest are all FOL routines, not compiler surface.

## Depending on it

`std` is not implicit. Declare it in `build.fol`:

```fol
build.add_dep({ alias = "std", source = "internal", target = "standard" });
```

and import it in any source file that uses it:

```fol
use std: pkg = {"std"};
```

Then reach routines through their module:

```fol
pro[] main(): int = {
    std::io::write("total " + std::fmt::int_to_str(6 * 7) + "\n");
    return 0;
};
```

The artifact must be `fol_model = "memo"`. `std` layers on the heap-backed tier;
a `core` artifact has no heap and cannot use it.

## Three conventions that explain most of the API

Reading a few signatures raises the same three questions every time. All three
follow from language rules rather than from taste.

### Routines are pure, so updates return a new value

Pure `fun` routines cannot take a `[mut, bor]` parameter — only `pro` routines
and `[mut, bor]` receivers can. Because the pure library helpers are `fun`, a
routine that "modifies" a container takes it and returns the new one:

```fol
var raw: vec[int] = std::vecs::range_int(0, 5);
var members: std::sets::Set[int] = std::sets::from_vec([bor]raw);
var larger: std::sets::Set[int] = std::sets::insert([bor]members, 9);
```

`members` is unchanged; `larger` is the result. Where a routine has to carry
state across calls — the random generator is the clearest case — it returns a
record pairing the new state with the value.

### Container routines are generic, and two bounds carry them

`std::vecs`, `std::sets`, `std::iter`, `std::heap`, `std::grid`, and `std::maps`
are generic over the types they hold:

```fol
var numbers: vec[int] = std::vecs::sort([bor]measurements);
var names: vec[str] = std::vecs::sort([bor]labels);
var places: vec[Point] = std::vecs::sort([bor]waypoints);
```

Two capability bounds do most of the work:

- **`clone`**, because a pure routine has to copy elements out of its argument
  rather than move them — so the argument is still usable afterwards
- **`ord`**, wherever elements are compared. It promises a *total* order, and a
  total order also decides equality, so `contains` and `dedup_sorted` need
  nothing more

A bound is checked against the actual type at every call, including across a
package boundary. Passing a type that cannot satisfy one is an ordinary type
error, not a failure further down the pipeline.

### A remaining `_int` or `_flt` suffix means a real restriction

A few names keep a type in them, and each has a reason that will not go away
soon:

- `vecs::sum_int` and `iter::zip_add_int` add elements together, and FOL has no
  **numeric** capability bound, so `+` is unavailable on a `T`. For any other
  element type, use `iter::fold` and supply the combining step yourself
- `vecs::range_int` generates integers rather than copying them out of an
  argument, so there is nothing to be generic over
- `vecs::sort_flt` exists because `ord` promises a *total* order and `flt` has
  none — NaN compares equal to nothing. The container method behind it needs
  only a partial order, which `flt` does have

So the suffix now marks a genuine restriction. It is not a placeholder for work
still to be done.

### Passing a literal to a generic routine

A literal is shaped by the type it is being passed *to*, so a one-character
`"a"` becomes a `str` where a `str` is wanted and `{1, 2}` becomes a `vec` where
a `vec` is wanted. That works for every concrete parameter, in `std` and in the
intrinsics:

```fol
var loud: str = std::strn::to_upper("a");
var text: str = .str_from_bytes({104, 105});
```

**A generic parameter is the exception.** There is no concrete type to shape the
literal from yet, so it falls back to its own reading — a container literal is an
array, not a vector — and the call is rejected:

```fol
// rejected: nothing has told the literal it is a `vec[int]`
var sorted: vec[int] = std::vecs::sort({3, 1, 2});

// bind it first, and the binding's type does the shaping
var values: vec[int] = {3, 1, 2};
var sorted: vec[int] = std::vecs::sort([bor]values);
```

### A "set" here is a typed sorted vector

`std::sets` wraps a sorted unique `vec[T]` inside `Set[T]`, distinct from the
builtin `set[...]` type. Membership is a binary search, and the operations are
single merges.

## The modules

```text
  text        strn      strings: search, split, pad, wrap, case, normalization
              chars     character classification, width, and conversion
              fmt       numbers to text, radix, alignment, padding

  containers  vecs      sort, search, slice, chunk, window over vec
              sets      typed growable sets over sorted vectors
              maps      iteration, filtering, and updates over map[K, V]
              iter      map/filter/fold/zip/partition/group_by with closures
              heap      stack, ring-buffer Queue, Deque, and PriorityQueue
              grid      2D addressing over one flat vector

  numbers     math      constants, float/trig/bit math, stats, verified bits/rat/geom
              rand      seeded xorshift64* PRNG, distributions, and OS randomness

  data        json      recursive Value tree, parser, path queries, stringify/pretty
              csv       RFC 4180 2D tables, rows, fields, custom separators
              codec     hex, base64 (text and bytes), CRC-32
              hash      SHA-256, FNV-1a, SipHash, constant-time compare, secure_zero

  system      io        console reads/writes, BufReader, BufWriter
              fs        RAII File, typed Error, streaming, walk, metadata, inotify
              net       RAII TcpListener/TcpStream/UdpSocket, multicast, DNS, interfaces
              os        unified Error, Command builder, RAII Child, env, signals, host info
              path      path surgery and relative paths
              term      RAII RawMode, terminal size, and PTYs
              time      Duration, Instant, DateTime, RFC 3339, clocks, and sleep
              sync      counters, Atomics, Once, WaitGroup, Semaphore, JobCounter
              unix      descriptors, epoll, AF_UNIX, RAII Mmap, IoBuf, IoUring
              proof     reusable ghost proof lemmas and lawful standards
```

Each group has its own page.
