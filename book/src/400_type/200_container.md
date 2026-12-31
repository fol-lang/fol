# Container

Model reminder:

- examples here that call `.echo(...)` assume a `memo` artifact with bundled
  `std` support available
- `arr[...]` is valid in `core`
- `vec[...]`, `seq[...]`, `set[...]`, and `map[...]` require `memo`

Current boundary:

- static `arr[...]`, `vec[...]`, `seq[...]`, and `map[...]` are the current
  compiler surface
- the `axi[...]` axiom container and `.add(...)` mutation shown later are not
  implemented; they are later design work, not current behavior
- element assignment (`c[i] = v`) IS implemented, for `arr[...]` and `vec[...]`
  only, on a mutable binding or on one field of a record reached through a
  `[mut, bor]` receiver. It replaces an element; it never makes one appear.
  `map` (a write would have to add a key), `set[...]` (each position has its own
  type) and `seq[...]` (a persistent linked list) each reject it with their own
  message, as do move-only element types, whose displaced value could not be
  accounted for. A `fin` element is the exception: the displaced value is finalized
- `vec[...]` and `map[...]` DO grow, through the methods in
  [Container methods](#container-methods) below. `arr[...]` carries its length in
  its type and `seq[...]`/`set[...]` have no method surface
- the `set[...]` tuple-member form typechecks, but only single-member sets are
  executable today; those homogeneous runtime sets support `.len(...)`,
  deterministic positional lookup, and ordinary iteration

Containers are of compound types. They contain other primitive or constructed types. To access the types in container those brackets are used: `[]`, so:
```
var container: type = { element, element, element }             // declaring a container
var varable: type = container[2]                                // accessing the last element
```


> **Note**
>
>
> Containers are always zero indexed
>


### Static Arrays
#### Arrays
```
arr[type,size]
```
Arrays are the most simple type of container. They contain homogeneous type, meaning that each element in the array has the same type. Arrays always have a fixed length specified as a constant expression `arr[type, size]`. They can be indexed by any ordinal type to acces its members.

```
pro[] main: int = {
    var anArray: arr[int, 5] = { 0, 1, 2, 3, 4 };             // declare an array of intigers of five elements
    var element = anArray[3];                                 // accessing the element
    .echo(element)                                            // prints: 3
}
```

To give a value unique heap ownership, use `var[new]` in a `memo` artifact. See
[Ownership](../800_memory/100_ownership.md):
```
pro[] main: int = {
    var[new] values: arr[int, 3] = { 1, 2, 3 };   // uniquely owned heap array
}
```

### Dynamic arrays

Dynamic are similar to arrays but of dynamic length which may change during runtime (like strings). A dynamic array `s` is always indexed by integers from `0` to `.len(s)-1` and its bounds are checked.

Current `V1` intrinsic note:

- `.len(...)` is implemented
- `.low(...)`, `.high(...)`, `.cap(...)`, and `.is_empty(...)` are registry-owned
  deferred surfaces, not active `V1` intrinsics

So the safe current query surface for containers is `.len(...)`.

Current `V1` runtime note:

- `arr[...]` remains the fixed-size container family
- `arr[...]` itself is available in `core`, provided its element type is also
  legal there
- `vec[...]`, `seq[...]`, `set[...]`, and `map[...]` are heap-backed `memo`
  families and remain available when bundled `std` layers hosted APIs on top
- runtime-backed `set[...]` and `map[...]` preserve deterministic ordering for
  rendering and backend-visible behavior in the current compiler

> **Tip**
>
>
> Dynamic containers remain heap-backed. FOL does not silently convert a
> `vec[...]` or `seq[...]` into `arr[...]` to make it legal in `core`; choose an
> explicit fixed-size array when the program needs the `core` model.
>


There are two implementations of dynamic arrays:
- vectors `vec[]`
- sequences `seq[]`



#### Vecotors

Vectors are dynamic arrays, that resizes itself up or down depending on the number of content.

Advantage:

- accessing and assignment by index is very fast O(1) process, since internally index access is just [address of first member] + [offset].
- appending object (inserting at the end of array) is relatively fast amortized O(1). Same performance characteristic as removing objects at the end of the array. Note: appending and removing objects near the end of array is also known as push and pop.

Disadvantage:

- inserting or removing objects in a random position in a dynamic array is very slow O(n/2), as it must shift (on average) half of the array every time. Especially poor is insertion and removal near the start of the array, as it must copy the whole array.
- Unpredictable performance when insertion or removal requires resizing
- There is a bit of unused space, since dynamic array implementation usually allocates more memory than necessary (since resize is a very slow operation)

In FOL vectors are represented like this:
```
vec[type]
```
Example:
```
pro[] main: int = {
    var[new] aVector: vec[str] = { "get", "over", "it" };     // declare a vector of three strings
    var element = aVector[2];                                 // accessing the last element
}
```


#### Sequences

Sequences are linked list, that have a general structure of [head, [tail]], head is the data, and tail is another Linked List. There are many versions of linked list: singular, double, circular etc...

Advantage:

- fast O(1) insertion and removal at any position in the list, as insertion in linked list is only breaking the list, inserting, and repairing it back together (no need to copy the tails)
- linked list is a persistent data structure, rather hard to explain in short sentence, see: wiki-link . This advantage allow tail sharing between two linked list. Tail sharing makes it easy to use linked list as copy-on-write data structure.

Disadvantage:

- Slow O(n) index access (random access), since accessing linked list by index means you have to recursively loop over the list.
- poor locality, the memory used for linked list is scattered around in a mess. In contrast with, arrays which uses a contiguous addresses in memory. Arrays (slightly) benefits from processor caching since they are all near each other

In FOL sequneces are represented like this:
```
seq[type]
```
Example:
```
pro[] main: int = {
    var[new] aSequence: seq[str] = { "get", "over", "it" };   // declare an array of intigers of five elements
    var element = aSequence[3];                               // accessing the element
}
```
### Container methods

Element assignment replaces an element; these make one appear or disappear, and
reorder what is already there. They are methods on the container — not
`.dot(...)` intrinsics — so they are written on the binding itself, and every one
that writes needs a binding the call can mutate: a `var[mut]` local, or one field
of a record reached through a `[mut, bor]` receiver.

`vec[T]` owns nine:

```fol
var[mut] xs: vec[int] = {};
xs.push(3);              // append
xs.push(1);
xs.insert_at(0, 2);      // insert before an index -> {2, 3, 1}
xs.sort();               // ascending, in place    -> {1, 2, 3}
xs.swap(0, 2);           // exchange two positions -> {3, 2, 1}
xs.reserve(16);          // room for n more; the length does not change
var last: opt[int] = xs.pop();          // 1, leaving {3, 2}
var head: opt[int] = xs.remove_at(0);   // 3, leaving {2}
xs.truncate(1);          // keep the first n
xs.clear();              // keep none
```

`pop` and `remove_at` answer `opt[T]` because an empty vector has nothing to hand
back. `sort` needs an element type that satisfies `ord`.

`map[K, V]` owns seven:

```fol
var[mut] ages: map[str, int] = {};
var displaced: opt[int] = ages.insert("ada", 36);
var found: opt[int] = ages.get("ada");
var known: bol = ages.contains("ada");
var keys: vec[str] = ages.keys();
var values: vec[int] = ages.values();
var dropped: opt[int] = ages.remove("ada");
ages.clear();
```

`insert` answers the value it displaced, so inserting over an existing key tells
you what was there; on a fresh key the answer is nil. `get`, `contains`, `keys`
and `values` only read, so they do not require a mutable binding.

`arr[T, N]` carries its length in its type, so it has none of these. `seq[T]` and
`set[T]` have no method surface either: `set[...]` is the tuple-member form, where
each position has its own type, and asking it to `.insert(...)` says so.

### Recursive types

The elements of `vec[...]`, `seq[...]`, `set[...]` and `map[...]` live on the
heap, so a type may hold more of itself in them:

```fol
typ Tree: rec = {
    value: int,
    below: vec[Tree],
};

typ Json: ent = {
    con Null;
    con Number: int;
    con List: vec[Json];
    con Fields: map[str, Json];
};
```

This also works when the container is nested (`opt[vec[Tree]]`), when several
types hold each other, in any order and over files, and for generic types
(`typ Tree(T): rec = { value: T, below: vec[Tree[T]] }`). As a set member or a map
key the type needs an order, like every other member and key.

By value, or through `opt[...]`, `arr[...]` or another record alone, the type
would have no finite size. The compiler refuses it and names the way back:

```fol
typ One: rec = { a: Two };        // 'One.a' holds 'Two'
typ Two: rec = { b: opt[One] };   // and 'Two.b' holds 'One'
```

A generic type that holds ever larger instances of itself, such as
`typ Grow(T): rec = { next: vec[Grow[vec[T]]] }`, is refused as well.

Cloning, comparing, printing and releasing a value go down level by level and
use the stack. With a stack of 8 MiB a `Tree` may be 50,000 levels deep, and
fewer when the type has more members or the value belongs to a spawned task. A deeper value ends
the program with `fol runtime fault: stack overflow` and exit code 101.

The `riscv64` and `wasm32` targets have no growing containers, and a recursive
type does not cross the C boundary.

### SIMD
Matrixes are of type SIMD (single instruction, multiple data )

#### Matrix
```
mat[sizex]
mat[sizex,sizey]
mat[sizex,sizey,sizez]
```

### Sets
```
set[type,type,type..]
```
A set is a general way of grouping together a number of values with a variety of types into one compound type. Sets have a fixed length: once declared, they cannot grow or shrink in size. In other programming languages they usually are referenced as tuples.
```
pro[] main: int = {
    var aSet: set[str, flt, arr[int, 2]] = { "go", .3, { 0, 5, 3 } };
    var element = aSet[2][1];                                 // accessing the [1] element of the `arr` in the set
    .echo(element)                                            // prints: 5
}
```
### Maps
```
map[key,value]
```
A map is an unordered group of elements of one type, called the element type, indexed by a set of unique keys of another type, called the key type.
```
pro[] main: int = {
    var aMap: map[str, int] = { {"US",45}, {"DE",82}, {"AL",54} };
    var element = aMap["US"];                                 // accessing the "US" key
    .echo(element)                                            // prints: 45
}
```
The number of map elements is called its length. For a map `aMap`, it can be
discovered using the intrinsic `.len(...)`.

Growing a map is **design work, not current behavior** — the same boundary the
top of this chapter states for `.add(...)`. Neither form below is implemented:
`aMap.add(...)` is rejected as an unavailable method, and `aMap+[...]` parses
but adds nothing. A map is built once from its literal.

```
.echo(.len(aMap))           // prints: 3
aMap.add( {"IT",55} )       // NOT implemented — rejected
aMap+[{"RU",24}]            // NOT implemented — no effect
```

In current `V1`, backend execution should treat `.len(...)` and runtime-visible
container rendering as part of the runtime library's contract rather than
re-deriving container policy per target.
A key type must have a total order, since the map is kept sorted by key. That
admits the scalars and any `rec` or `ent` whose fields are themselves orderable,
and rules out `flt` (NaN compares equal to nothing), routines, and any type
holding a weak pointer. The same rule decides what may be a `set[...]` member.

A record key needs no conformance header for this, since `ord` is structural. An
aggregate compares field by field in declaration order. See the
[capabilities chapter](../800_memory/150_capabilities.md).

> **Tip**
>
>
> Maps are heap-backed `memo` containers. They are not silently converted into a
> static `core` container based on their initializer.
>

### Axiom
```
axi[typ, typ]
```
A axiom is a list of facts. A fact is a predicate expression that makes a declarative statement about the problem domain. And whenever a variable occurs in a expression, it is assumed to be universally quantified as [**silent**](../700_sugar/100_silents.md).
```
var likes: axi[str, str] = { {"bob","alice"} , {"alice","bob"}, {"dan","sally"} };
```

> **Info**
>
>
> Accesing any container always returns the value, but if we put an `:` before the access symbol so `:[]`, then it will return  `true` or `false` if there is data or not on the specified access.
>

```
likes["bob","alice"]                // will return {"bob","alice"}
likes:["bob","alice"]               // will return true
likes["sally","dan"]                // will return {}
likes:["sally","dan"]               // will return false
```

Axioms are a data types that are meant to be used with logic programming. There are containers where facts are stated, and when we want to acces the data, they are always served as containers.

```
var parent: axi[str, str] = { {"albert","bob"}, {"alice","bob"}, {"bob","carl"}, {"bob","tom"} };

parent["bob",*]                     // this gets all elements that "bob" relates to
{"carl", "tom"}
parent[*,"bob"]                     // this gets all elements that "bob" relates from
{"albert", "alice"}
```

Adding new element can be done like in other containers:
```
var parent: axi[str, str] = { {"albert","bob"}, {"alice","bob"}, {"bob","carl"}, {"bob","tom"} };
parent.add({"albert","betty"})
parent.add({"albert","bill"})
parent.add({"alice","betty"})
parent.add({"alice","bill"})
```

And they can be nesetd too:
```
var line: axi[axi[int, int], axi[int, int]] = {{{4,5},{4,8}},{{8,5},{4,5}}}

```

And we can use the simplified form too, just `axi` instead of all the type. We let the compiler fill in the for us:
```
var line: axi = {{{4,5},{4,8}},{{8,5},{4,5}}}

```
