# V4 C Boundary — Gap Scan and Closure Plan

The C boundary passes every lane in `make verify` and cannot bind Lua, SQLite,
or zlib. This plan is about that distance.

`V4_CONTINUE.md` closed 35 of its 36 tasks, with the limits it records. What it
never asked was whether the shapes it supports are the shapes real headers
contain. They are not. A scan of 40 constructs drawn from ordinary C found
**four blockers that stop most real libraries at the door**, one of which
accepts or refuses the same declaration depending on what its neighbours are.

All four are now closed, and a fifth (B6) was found while closing them.
`sqlite3.h` binds — 4 routines including the `sqlite3` handle — which is what
this plan set as the bar. Closing B2 took four defects in the sibling crates,
not one; §5 records them.

**Nothing here merges to `develop` until a real third-party header binds.**

---

# 1. How this was measured

Each construct is a minimal header, a definition that compiles, and an overlay;
each is run through `fol tool bind c` and the verdict recorded. The harness is
`/home/bresilla/foltmp/abiscan/run.sh` during the scan and becomes a test in
M17. A construct is only listed below if it was **run**, never if it was read.

Three verdicts matter and are not the same:

- **ok** — binds. Not the same as usable: M16 found a raw pointer that binds
  and is then refused at mount, so a shape is only proven when a FOL program
  calls it.
- **REFUSED (FOL)** — FOL's own projection declined it. FOL can change this.
- **REFUSED (GERC)** — failed in `raw binding generation`, before FOL's
  projection ran. FOL cannot fix these alone, and §5 is about that.

---

# 2. What the scan found

## 2.1 Blockers — these stop real libraries

| # | Construct | Verdict | Layer |
|---|---|---|---|
| B1 | `const struct S *s` with `S` defined | ~~REFUSED~~ **closed (const)** | FOL selection |
| B2 | `typedef struct T T;` (opaque handle idiom) | ~~REFUSED~~ **closed (GERC)** | GERC |
| B3 | `typedef int32_t (*F)(void*, int32_t);` as a callback | ~~REFUSED~~ **closed** | FOL |
| B4 | callback with no context (`int (*)(lua_State*)`) | ~~REFUSED~~ **closed** | FOL |
| B5 | `const char *s` as a parameter | ~~unmountable~~ **closed** | FOL |
| B6 | an opaque handle inside a callback signature | ~~REFUSED~~ **closed** | FOL |
| B7 | a handle produced through a `T **` out-parameter | ~~unusable~~ **closed** | FOL |
| B8 | a routine touching two handle domains at once | ~~REFUSED~~ **closed** | FOL |
| B9 | a `T **` slot the provider says to leave null | ~~unusable~~ **closed** | FOL |
| B10 | a returned `const char *` | ~~unusable~~ **closed** | FOL |
| B11 | unsigned `#if` arithmetic (`PARC-E2113`) | ~~REFUSED~~ **closed (PARC)** | PARC |
| B12 | `#pragma GCC diagnostic` (`PARC-P2103`) | ~~REFUSED~~ **closed (PARC)** | PARC |
| B13 | a shared provider with dependencies of its own | ~~REFUSED~~ **closed** | FOL |
| B14 | a handle spelled `typedef struct S *H;` | ~~REFUSED~~ **closed** | FOL |
| B15 | a signed buffer length (`int`, not `size_t`) | ~~REFUSED~~ **closed** | FOL |
| B16 | a struct the provider writes through an out-parameter | ~~unusable~~ **closed** | FOL |
| B17 | a struct field that is itself a struct | ~~REFUSED~~ **closed** | FOL |
| B18 | a struct returned by value | ~~REFUSED~~ **closed** | FOL |
| B19 | an opaque type the caller never frees | ~~REFUSED~~ **closed** | FOL |
| B20 | a struct field that is a fixed array | ~~REFUSED~~ **closed** | FOL |
| B21 | a callback the provider keeps past the call | ~~unusable~~ **closed** | FOL |
| B22 | a kept callback with no context, only its keeper | ~~unusable~~ **closed** | FOL |
| B23 | a kept callback found through user data a setter installs | ~~unusable~~ **closed** | FOL |
| B24 | text inside a callback signature | ~~REFUSED~~ **closed** | FOL |
| B25 | a NULL-terminated list of text inside a callback signature | ~~REFUSED~~ **closed** | FOL |
| B26 | several callbacks installed by one routine | ~~REFUSED~~ **closed** | FOL |
| B27 | a struct field that is an opaque or function pointer | ~~REFUSED~~ **closed** | FOL |
| B28 | a function pointer returned as a result | ~~REFUSED~~ **closed** | FOL |
| B29 | a record named by a `typedef struct X X;` self-alias | ~~unusable~~ **closed (GERC)** | GERC |
| B30 | a shared library whose symbols are version-tagged | ~~REFUSED~~ **closed (LINC)** | LINC |
| B31 | a complete struct the library uses as an opaque handle | ~~REFUSED~~ **closed** | FOL |
| B32 | a handle spelled `typedef void X;` (curl's `CURL`) | ~~REFUSED~~ **closed (GERC)** | GERC |
| B33 | a `deprecated` attribute on an enumerator or function | ~~REFUSED~~ **closed (PARC)** | PARC |
| B34 | ABI-inert attrs (`pure`/`const`/`nonnull`/...) and `inline` | ~~REFUSED~~ **closed (PARC)** | PARC |
| B35 | a routine that returns a borrow-only handle (`EVP_sha256`) | ~~REFUSED~~ **closed** | FOL |
| B36 | an opaque handle parameter the caller always nulls (ENGINE) | ~~REFUSED~~ **closed** | FOL |
| B37 | a `void *` byte buffer (`EVP_DigestUpdate`) | ~~REFUSED~~ **closed** | FOL |
| B38 | an output buffer whose length returns through an out-pointer | ~~REFUSED~~ **closed** | FOL |
| B39 | an enumerator defined as an alias of a sibling (`FOO_EXT = FOO`) | ~~REFUSED~~ **closed (PARC)** | PARC |
| B40 | a union crossing behind a pointer (`yaml_event_t`, `SDL_Event`) | ~~REFUSED~~ **closed** | FOL |
| B41 | a `sizeof` array bound (`SDL_Event` padding, glibc `FILE`) | ~~REFUSED~~ **closed (PARC)** | PARC |
| B42 | glibc `<math.h>`/fortify macro machinery (`__MATHCALLX`, `__REDIRECT`) | ~~REFUSED~~ **closed (PARC)** | PARC |
| B43 | a dependency needed through a symlink name (`libvulkan.so`) | ~~REFUSED~~ **closed** | FOL |
| B44 | a Debian/Ubuntu host gcc whose multiarch root nests in `/usr/include` | ~~REFUSED~~ **closed** | FOL |
| B45 | a borrow-only handle held by a program (it was typed linear) | ~~REFUSED~~ **closed** | FOL |
| B46 | a destroy that takes the handle's address (`T **`) | ~~miscompiled~~ **closed** | FOL |
| B47 | a pointer to a function typedef in a measured record (certify probe) | ~~REFUSED~~ **closed (LINC)** | LINC |
| B48 | a function-type typedef (`yaml_read_handler_t`) | ~~REFUSED~~ **closed (GERC)** | GERC |
| B49 | a record whose typedef name differs from its tag (`yaml_parser_t`) | ~~REFUSED~~ **closed** | FOL |
| B50 | a callback handing its context back last (`git_status_cb(..., void *payload)`); a leading pointer was taken for the context | ~~misread~~ **closed** | FOL |
| B51 | an enumerator written as a shift or bitwise expression (`(1u << 3)`, `LOCAL \| REMOTE`) | ~~REFUSED~~ **closed (PARC)** | PARC |
| B52 | an array parameter (`const git_commit *parents[]`), in a routine or a callback type | ~~REFUSED~~ **closed (LINC)** | LINC |
| B53 | a tagged union behind a pointer (`SDL_PollEvent(SDL_Event *)`) | ~~unusable~~ **closed** | FOL |
| B54 | `#pragma GCC push_options`/`pop_options` in the x86 intrinsics headers `SDL.h` reaches | ~~REFUSED~~ **closed (PARC)** | PARC |
| B55 | a computed include (`#include FT_FREETYPE_H`) | ~~REFUSED~~ **closed (PARC)** | PARC |
| B56 | an enum whose body `#include`s its enumerators (FreeType's error list) | ~~contract violation~~ **closed (PARC)** | PARC |
| B57 | enumerators from character constants cast through a typedef (`FT_ENC_TAG`) | ~~REFUSED~~ **closed (PARC)** | PARC |
| B58 | a borrow-only domain whose `record` is named by its pointer typedef (`FT_CharMap`) | ~~REFUSED~~ **closed** | FOL |
| B59 | reading a public field of a handle's record (`face->num_glyphs`) | ~~REFUSED~~ **closed** | FOL |
| B60 | a caller-filled struct of callbacks (`FT_Outline_Funcs`) | ~~binds, callbacks not installable~~ **closed** | FOL |
| B61 | several pointer/length pairs in one routine (`crypto_generichash`) | ~~REFUSED~~ **closed** | FOL |
| B62 | `#pragma pack` anywhere in a header rejected the whole package | ~~REFUSED~~ **closed (PARC)** | PARC |
| B63 | an aligned struct (`struct __attribute__((aligned(64))) tag {...}`, libsodium's hash states) | ~~REFUSED~~ **closed (PARC, LINC, GERC, FOL)** | PARC, LINC, GERC, FOL |
| B64 | a callback kept by a record the caller owns (`uv_timer_start(uv_timer_t *, cb)`) | ~~REFUSED~~ **closed** | FOL |
| B65 | a record whose callback field takes a pointer to its own alias, held by value (`uv_signal_t` in `uv_loop_t`) | ~~false alias cycle~~ **closed (LINC, GERC)** | LINC, GERC |
| B66 | releasing a closure kept by a caller-owned record (it has no destroy) | ~~leaked~~ **closed** | FOL |
| B67 | a list of handles with its count (`git_commit_create`'s `const git_commit *parents[]`) | ~~REFUSED~~ **closed** | FOL |
| B68 | a derived struct where C declares its base (`uv_close(uv_handle_t *)` handed a timer) | ~~REFUSED~~ **closed** | FOL |
| B69 | a linear handle moved into a container, then dropped | ~~leaked silently~~ **closed** | FOL |
| B70 | a closure taking two loans (`fun(a: T[bor], b: T[bor])`) | ~~rustc refused~~ **closed** | FOL |
| B71 | a C handle type named in a closure's parameter under a `use` alias unlike the import's | ~~lowering refused~~ **closed** | FOL |
| B72 | a C import aliased like a std module (`path`) | ~~std's namespace collided~~ **closed** | FOL |

**B7 is closed**, and it is what turned SQLite from a header FOL can read into
a library FOL can use. `sqlite3_open` returns a status and writes its handle
through `sqlite3 **`; the status convention already has to name its out
parameter, so that is where the handle is taken from rather than adding a
second key that could disagree with the first. It took four layers -- the
projection, the adapter's `addr_of_mut!` bridge, adopting the handle inside the
`Ok` arm rather than around the carrier, and the recoverable local's
placeholder. `examples/v4_c_sqlite` opens `:memory:`, borrows the handle, and
closes it; `test/v4_c_sqlite.rs` also checks that a path SQLite refuses reaches
FOL as a failure, because a lane that only ever succeeds proves nothing about
the status mapping.

Still out of reach for a non-handle pointee: `char **` and `struct foo **`
(the `pointer_to_pointer` row) have no domain to say what the pointee is.

**B8 is closed**, and it is what turned SQLite from a database FOL can open
into one FOL can query. `sqlite3_prepare_v2` is handed a connection and
produces a statement; libgit2 spells nearly its whole API that way. Two things
were wrong. The second handle was an incomplete record nothing may read
through, which `handle_borrows` now declares -- naming only the *parameters*,
because which domain each belongs to is measured from that domain's own
destroy. And borrow-ness was a property of the whole *routine*: the lent handle
was passed by value, so `st_make([bor]db)` consumed `db`, left the caller
holding null, and the next call through it segfaulted. It is decided per
parameter now -- a routine consumes at most one handle, the one its
`handle_role = "consumes"` names, and everything else it is handed is a loan.
Resolving a handle by "exactly one pointer parameter" had to learn about the
declared ones too, in both places that rule appears.

**B9 is closed.** `sqlite3_prepare_v2` also takes `const char **pzTail`, a slot
SQLite's own documentation says to leave null. That is `pass_null`: the
parameter leaves FOL's signature entirely and the adapter passes a null typed
by the provider's own declaration. Only a pointer may be declared this way, and
it is interface rather than provenance -- adding or removing one invalidates
every caller. It is not a way to skip a parameter FOL cannot spell; it says the
provider is being given nothing.

`examples/v4_c_sqlite` now runs `SELECT 6*7` and reads 42 back: open, prepare
across two domains, step, read the column, finalize, close -- with both handles
proved released exactly once on every path.

Two language holes surfaced on the way, neither of them about C. SQLite's
`nByte` is `-1` for "read to the NUL", and **no negative sized-int literal was
writable at all**: `-1` is unary minus over a bare `1`, the expected width never
reached the operand, and both typecheck and lowering had to carry it. Separately
the backend rendered every float constant as `f64::from_bits(..)`, so **no
`flt[32]` literal compiled**, positive or negative. Both are guarded by runtime
proofs rather than by checks, because in each case the first half of the fix
type-checked and still would not build.

**B10 is closed.** A returned `const char *` is how every C library reports
what went wrong -- `sqlite3_errmsg`, `lua_tostring`, `curl_easy_strerror`,
`git_error_last` -- and none of them could be asked before. `string_result =
true` declares it, for the same reason a string parameter is declared: nothing
measured tells text from any other `char *`.

What is new is the *ownership*, and it is why the result gets its own ABI type
rather than the parameter's read by position. A parameter is lent to the
provider for one call; a result points into memory the provider owns and may
reuse on its next call, which SQLite documents outright. FOL is handed a copy
made before the call returns, so nothing FOL holds points into the provider,
and `sqlite3_libversion`'s static string needs no second rule -- copying makes
the two lifetimes indistinguishable. A NULL result is the empty string, the
reading a produced buffer already gives it, and the bytes are decoded lossily
because C guarantees no encoding and one bad byte in a message is not a reason
to end a process.

The example now prints SQLite's own `near "FROM": syntax error`.

**B12 through B15 are one library's worth of findings.** expat was picked
because its shapes are unlike SQLite's and Lua's, and every one of these turned
up before a single symbol bound.

**B12, in PARC.** glibc's `bits/stdlib-bsearch.h` wraps a function in
`#pragma GCC diagnostic push` / `ignored "-Wcast-qual"` / `pop`, and all three
forced the package partial — which refused every header reaching `stdlib.h`.
A diagnostic pragma selects which messages the *compiler* prints; it cannot
reach a declaration, a type or a layout. The family is recorded as
informational now (`PARC-P2105`) and no longer decides completeness. An unknown
pragma still does: a vendor pragma may mean anything, and `#pragma pack` is
ABI-relevant.

**B13.** `libexpat.so` needs `libm.so.6`, and a shared provider carrying its
own dependencies could not be imported at all. The resolver satisfies each
`DT_NEEDED` from the artifacts it was handed, so `provider_dependencies` hands
them over by **exact path** — which is what the certified profile resolves, and
the reason `library_paths` stays refused: a search path asks it to go looking.
Each dependency is digested into the manifest beside the provider.

**B14.** expat spells its handle `typedef struct XML_ParserStruct *XML_Parser;`
-- an alias *to* a pointer rather than a pointer to an alias, which is also
libxml2's spelling and X11's. Resolving a handle by "is this a pointer" looked
at the unresolved type, so every routine in the library reported *zero* pointer
parameters. The three pointer tests look through aliases now.

**B15.** `XML_Parse` takes its length as `int`, and the buffer pairing required
an unsigned one. The refusal was guarding something real -- a `vec` past
`INT_MAX` cast to `int` arrives as a negative count -- so the check moved
rather than disappearing: both signednesses bind, and the length is *narrowed*
at the boundary by `rt::require_buffer_length`, which faults with the symbol
named rather than wrapping.

With those, expat runs: its version string, a parser handle created with a
nulled parameter, a document parsed through a signed-length buffer pair, and
`mismatched tag` -- expat's own words -- read back through `XML_ErrorString`.


**B16 is closed.** `stat(path, &st)` is the shape -- a struct the provider
fills in -- and it is how `gettimeofday`, `git_oid` and a great deal of libgit2
report their results. The projection already accepted it; the *adapter*
refused, because a record has no scalar spelling.

It needed the mirror of a rule the argument direction already follows. FOL's
struct has FOL's layout, so a record argument crosses as its fields and the
adapter rebuilds the provider's struct to lend it. Out-parameters are the same
fact read backwards: the adapter owns the provider's own struct, hands over its
address, and hands the fields back as a tuple that the call site rebuilds FOL's
record from -- with the fields sorted by name on both sides, which is what a
declaration order neither side can guess at requires.

An infallible out-parameter is even simpler now that records cross by address
(B20): a routine taking `struct T *` gets a `[mut, bor]` of a FOL value, and
the provider writes straight into it -- no status channel is needed to carry
the writes back, because they were never anywhere else. `examples/v4_c_out_record`
is that shape; `struct_by_mut_pointer` pins it in the corpus.

The status convention carries the fallible case, so the writes are only read on
a code the overlay called success; on any other code the storage is never
touched. `status_record_out_unsorted` pins the ordering with a struct declared
`{zebra, alpha}`, because an alphabetical fixture is exactly what hid a
transposition in the argument direction for a whole milestone.

**B17 is closed.** A record crosses as its *fields* -- FOL's struct has FOL's
layout, so the address C receives has to be one the adapter made -- and that
flattening stopped at one level, which refused any struct containing a struct.
It recurses now, in all four places that walk it: the adapter's parameter list,
its rebuild of the provider's struct, the call site's argument list, and the
out-parameter read-back.

The ordering is the whole risk. The two sides line up **positionally** and
nothing checks it at runtime, so a walk that disagreed by one position would
transpose values silently -- which is exactly what happened once before, when
the adapter took declaration order and the call site took FOL's sorted order.
Both walks now sort by name at every level, in one function each, for that
reason.

`struct_nested_unsorted` pins it with `{zulu, bravo}` inside
`{nested, yankee, alpha}` -- non-alphabetical at both levels, which is the only
arrangement that can catch an off-by-one. An alphabetical fixture is what hid
the original bug for a whole milestone.

There is no explicit depth bound on the flattening, and this was measured
rather than assumed: 400 levels of nesting bind and run; 3000 are refused by
name, by LINC's probe source limit, with a diagnostic and no panic. Self
reference cannot recurse at all -- the projection's cycle guard refuses it
before the walk starts. The bound is incidental rather than declared, which is
worth knowing but not worth pinning to a test: it would fix a limit nobody
chose.

**B18 is closed, and it cost almost nothing** -- which is the point worth
recording. A record *result* was refused because "the adapter would have to
return the provider's own struct, and nothing on FOL's side can name that
type". True, and beside the point once the answer existed: the fields cross and
the call site rebuilds, exactly as B16's out-parameter and B17's nesting do.
Removing the refusal and reusing both walks was the whole change.

`div()` is the shape, and `git_time`, and every small point or pair type C
returns directly. `struct_returned_nested_unsorted` runs it nested and
non-alphabetical at both levels, because that is the arrangement an off-by-one
in the flattening cannot survive.

**B19 came from measuring rather than guessing, and it moved the plan.** Every
one of SQLite's 278 linkable routines was bound individually, with an overlay
generated the way a user would write one: **157 bound, 121 did not**. Of the
failures, roughly seventeen were the generator's own artifacts and another
thirty-odd were it being naive about callbacks and producers -- so the true
ceiling with a hand-written overlay is materially higher than 56%, and this
document does not claim a number for it, because none was measured.

What the breakdown did settle is which gap is largest, and it was not the one
this file had been pointing at. **61 routines -- 22% of the API -- were blocked
by one thing**: `sqlite3_context` and `sqlite3_value` are opaque types SQLite
owns and the caller never frees. A handle domain had to name a `destroy`, so
they could not be declared at all, and every user-defined-function API was out
of reach. Array fields, the previously-named next target, block far less.

A domain may now omit `destroy` and name its `record` instead. Such a handle is
**borrow-only**: it owes no release, so it can only ever be lent, and
`handle_role = "produces"` or `"consumes"` for one is refused by name. It
reaches FOL the way SQLite's does -- as a callback parameter -- is read through,
and is never released.

Two things this uncovered on the way, both of which had been passing:

- **A callback receiving a handle had only ever been *bound*, never run.** The
  domain has no FOL declaration behind it, so the symbol carries no declared
  type and lowering could not map `alias::Domain` at all. The corpus row that
  covers B6 checks a bind, which is why nothing said so.
- **Mounting a domain by `handle_role` was too narrow.** A borrow-only domain
  names no role anywhere, so its type was unresolvable at exactly the places it
  is used. Every domain appearing in a *signature* is mounted now.

And one that is not about C, since fixed: **a `var` type annotation inside a
closure body was ignored** -- `var want: int[32] = 3` typed as `int`,
reproduced in pure FOL with no import involved. The nested-declaration walk has
an explicit arm for `var` that shadowed the generic child walk below it, so a
closure in an initializer was never descended into; and the arm for an
anonymous routine walked only its signature, never its body. Both halves were
needed. It surfaced here, but it belongs to the language rather than the
boundary, and it was silent: the annotation was dropped, not rejected, and only
showed up where the width later met something that had one.

Anonymous members are still refused, and not for the flattening's sake: C makes
their fields part of the outer struct, and the projection puts them behind a
GERC-generated name that is a content hash, so FOL's view of the struct would
not be C's.

**B20 is closed, and it retired the flattening that B16 through B18 were built
on.** `char name[256]` could never flatten -- it would have been 256 parameters
-- so the answer was the one this file named: stop flattening. An imported
record is now emitted `#[repr(C)]` in the header's declaration order, and it
crosses **by address** in every direction: an argument is the address of FOL's
value, an out-parameter is written through it, and a by-value return is written
into storage the call site owns. Nested records and array fields come for free,
since both are inline at their offsets.

Three things made that safe rather than hopeful.

Declaration order is not something FOL's type system keeps -- a checked record
keys its fields by name -- so the resolver now carries it down from the header,
for imported records only. FOL's own records stay Rust's to lay out.

The layout is **asserted, not reasoned about**. The adapter re-exports each
provider struct, and the generated crate compares its twin against it at
compile time: size, alignment, and `offset_of!` for every field. The first
version checked only size and alignment, and that was shown to be inadequate
before it shipped -- two structs whose fields are merely reordered agree on
both, which is exactly the silent transposition this boundary produced once.
The per-field check was then proven to *fire*: forcing the field order back to
alphabetical failed the build with `error[E0080]` naming the field.

And crossing by address means someone dereferences a raw pointer, which the
adapter's `#[deny(clippy::not_unsafe_ptr_arg_deref)]` exists to catch. Using
GERC's struct as FOL's own would have dissolved that, but those carry no
derives and FOL's records need them. So the twin stays, the denial is lifted on
exactly the adapters that take a record, and the contract is stated where it is
relied on: the pointer is to a live FOL local whose layout was asserted, and the
generated call site is the only caller and takes that address itself.

`struct_array_field_unsorted` -- `{zulu, name[8], alpha}` -- runs by value, by
return and through a status out-parameter, and prints the values C computed.
An array *parameter* is still refused: it decays to a pointer whose length C
does not carry, which is a different shape from an array inside a record.

**B11 is closed, in PARC.** `luaconf.h` decides whether `int` is 32 bits with
`((UINT_MAX >> 30) >= 3)`, and PARC refused every `#if` containing an unsigned
operand -- which also refused zlib's `zconf.h` and glibc's `bits/wchar.h`, all
of them package-scoped. This was not something PARC could not know: C evaluates
`#if` operands at `intmax_t`/`uintmax_t` and specifies each operator there
exactly, and PARC already had the target width. The evaluator now carries
signedness per value and applies the usual arithmetic conversions.

The neighbouring refusals stayed, because they are boundaries rather than gaps:
signed overflow is undefined, and `~` or a shift on a *signed* negative operand
turns on a representation this dialect does not fix. `~` on an unsigned operand
is now allowed, since at a known width no representation question is left.

Two consequences worth recording. The two `PARC-P0002` recovery errors in
`lauxlib.h` were *downstream* of this one and disappeared with it. And with
`--host-system-headers`, Lua now binds through real glibc: `lua.h`, `lauxlib.h`
and everything `stdio.h` drags in. The remaining friction is that the
`linux-headers` root has to be named with `--system-include-root`, because it
is a separate store path the compiler does not report.

Widening this also exposed a FOL-side bug of my own making. Resolving a handle
as "the one pointer parameter" skipped the pointers named in `handle_borrows`
but not the ones named by every *other* key, so `lua_pushstring(lua_State *,
const char *)` and `lua_tolstring(lua_State *, int, size_t *)` were both
refused as ambiguous about a fact the overlay had already stated. The rule is
now "the handle is the one pointer nothing else claims", over strings, nulled
slots, buffers, callbacks, out-parameters and borrowed handles alike.

**B2 is closed.** GERC refused the *declaration* `typedef struct T T;` as an
opaque record in a by-value Rust position. The target of a typedef is a name
for the record, not a use of one, so `TypePosition::AliasTarget` is exempt at
both alias walks; a by-value *use* of the alias is still refused, because the
alias walk recurses at the caller's position. `sqlite3.h` now binds, including
`sqlite3` as a consumed/borrowed handle.

**B6 is closed.** The projection was the first half: a `[handle.X]` table
names a domain and a destroy, never a C type, so nothing said which record `X`
is. The destroy answers it -- a consumer's handle *is* its single pointer
parameter, the rule the overlay already resolves consumers by -- and learning
that once makes the record recognisable where no overlay key can reach, which
is inside a callback signature.

The second half was the adapter, and it was not what it looked like. A handle
is one address with three Rust spellings -- `rt::FolHandle` in the generated
crate, `*mut c_void` in the adapter, `*mut T` in GERC's -- and `FolHandle` is
`repr(transparent)` over exactly that address, so the ABI always agreed. Only
Rust's nominal typing did not, and only inside a function pointer, where the
signatures must be the same *type* rather than merely the same layout. There
were two such mismatches, not one; the second was invisible because the anchor
crate compiles first.

No cast crosses it: `as` does not convert function pointers, and this tree
contains no `transmute`. So the adapter -- the only crate that can name GERC's
type -- re-exports it, and the generated crate spells the same name. Neither
needs new data to do so: both derive it from the domain through
`fol_abi::handle_pointee_alias`, which exists so the two cannot disagree.

B6 was found by the row that was meant to cover B2's declarator half: a
callback returning `T *` was refused with `[A1006] 'T' is incomplete` even where
`[handle.T]` was declared. A callback returning `int32_t` beside it bound, which
is how it was isolated. `sqlite3_exec` and `lua_pushcfunction` need it.

**B1 is the worst.** `const struct S *s` is refused with *"S is incomplete"*
when `S` is defined in the same header. GERC only materialises a complete
record when something takes it by value, so the pointee arrives classified
`Opaque` and FOL reports "incomplete" — accurate about what FOL received, false
about the header, and it sends a reader looking for a definition that is right
there.

It is also **incoherent at the bind stage**: add an unrelated by-value use of
`S` elsewhere in the header and the same declaration binds. That is not a
workaround, and an earlier draft of this plan wrongly implied it was — the
corpus's mount check corrected it. The by-value neighbour gets the declaration
past `bind` and it is *still* refused when a package mounts it, with `T1099`.
Struct-by-pointer does not work by any route.

Passing a struct by pointer is how most C libraries pass structs at all.

*Closed, for `const`.* The cause was **FOL's**, not a sibling's. PARC minimises
its closure deliberately: `visit_type` demotes a `RecordRef` reached through a
pointer to `Need::OpaqueSufficient`, because holding an address does not need a
layout. `Selection::Only` grants `Need::Definition` to whatever it names, and
FOL named only the routines. Naming every complete supported record too asks
for what FOL actually needs, and the opaque view stops arriving.

The FOL side then maps a `const` pointer-to-record to that record: C uses a
pointer to avoid a copy, not to say anything about ownership, and FOL's struct
has FOL's layout — so the adapter rebuilds the provider's struct from the
fields and lends *that*, the same rebuild a by-value record already does.

A **mutable** pointer still does not mount. It is an out-parameter whose writes
have to come back, and nothing copies them back; its corpus row says so.

Two things fell out of the fix. `struct N { struct N *next; }` is now refused
as *"refers to itself, so it has no finite FOL shape"* rather than the false
*"is incomplete"* — FOL receives the definition and its own cycle guard gives
the real reason. And a flexible-array member is refused earlier, by the probe
profile, because naming the record asks PARC for a definition it will not give.

**B2** is the dominant spelling of an opaque handle: `typedef struct lua_State
lua_State`, `typedef struct sqlite3 sqlite3`. The bare `struct T;` form works,
which is why `v4_c_opaque_handle` passes and nothing noticed.

**Diagnosed, and FOL cannot fix it.** GERC's `verify.rs:497` walks a *type
alias declaration's* target with a position that is not `BehindPointer`, so a
`RecordRef` there demands `ClosureRequirement::Definition`. An opaque handle
has no definition — that is the point of it — so the alias is refused as
*"opaque record is used by value"*. The alias is a name, not a use; where
by-value-ness is decided is at the alias's *uses*, and every use here is a
pointer.

FOL's own lever does not reach it. The selection widening that closed B1 adds
*complete* records; an opaque handle's record has no definition to ask for.
Verified: the pins are still at upstream HEAD (parc `0f52aee`, gerc `df0479a`,
checked 2026-08-27), so there is no newer revision to move to.

**Reproduction**, minimal and self-contained:

```c
typedef struct T T;
T *probe(int32_t s);
void probe_free(T *t);
```

with a `[handle.T]` domain. `fol tool bind c` fails in raw binding generation.
Replacing the typedef with a bare `struct T;` and using `struct T *` binds,
mounts, and runs — the corpus holds both rows.

**What GERC changed** (done): neither of the two guesses above. `verify_rust_type`
*already* verified an alias's target at the position the alias is used at — it
recurses through `RustItem::TypeAlias` carrying the caller's position. What was
wrong was the alias *declaration*, walked at `ByValue` as though naming the
record were a use of it. A third `TypePosition::AliasTarget` is exempt from the
opaque-record check at both alias walks, and a by-value use is still refused by
the recursion that was always correct.

**B3** means a callback only binds when its type is written inline in the
parameter list. Real headers typedef callback types. FOL is not resolving the
alias before asking "is this a function pointer" — the same `resolve_alias` the
scalar path already uses.

**B5 was invisible until M17 checked mounting.** `const char *s` binds, writes
a manifest, and is then refused when a package mounts it: *"imported routine
uses a pointer type, which the C import path does not surface to FOL"*. So does
a returned `const char *`, `char **argv`, and the pointer+out-length result
convention. **There is no way to pass a string to an imported C routine** —
`fol_str_view_t` is the export direction, and the `buffer`/`buffer_length`
pairing needs a length parameter a `const char *` does not have.
`sqlite3_open(const char *filename, ...)` cannot cross.

This is the shape of defect this plan exists for: four green lanes, a written
manifest, and nothing a program can call. Every `ok` in a bind-only scan is
suspect until a package mounts it.

*Closed.* The overlay declares which parameters are text --
`string = ["filename"]` -- because `const char *` is equally how C spells a
pointer to one byte, and inferring it would be the guess the buffer pairing
already exists to avoid. A declared parameter projects as `AbiType::CString`
and reaches FOL as borrowed `str`. FOL's strings carry no NUL, so the call site
builds one that lives exactly as long as the call. Text containing a NUL is a
fault rather than a truncation: a C string ends at its first NUL, so the
provider would read something shorter than FOL holds.
`examples/v4_c_string_arg` passes `"hello"` and C returns 5 and `h`.

An *undeclared* `char *` still binds and still cannot be mounted, and a test
holds that: the declaration is the mechanism, not a formality.

**B4** was a shape decision, not a bug: V4 required a `void *` context as the
callback's own first parameter, and `lua_CFunction` and `qsort`'s comparator
have none.

*Closed.* The evidence settled it: the trampoline never found the closure
through the context. It reads a thread-local slot filled for the duration of
the call, so the context was only ever a signal that the call was live. Without
one, the empty-slot check carries that alone -- and still refuses an invocation
after the call returns *or* from another thread, because the slot is
thread-local.

The spelling is `callback_context = "none"`, a word rather than an omission: a
missing key is exactly how a typo in `callback_context` would read, and that
would import a different shape than the provider has. An undeclared function
pointer is still refused; the corpus holds both rows.
`examples/v4_c_callback_no_context` has C loop 1..4 and call back with no
context, returning 20.

**B21 was found by measuring, and the measurement had been lying.** With the
per-routine harness extended to declare every domain, producer, and callback a
header implies, SQLite binds 258 of its 272 real routines, Lua 87 of 98, and
expat 57 of 65. But 34, 7, and 21 of those respectively install a callback the
provider invokes *after* the installing call returns -- SQLite's hooks and busy
handler, every `XML_Set*Handler`, Lua's C functions -- and the synchronous
model refuses exactly that replay at runtime, by design. A bind that ends the
process on first use is worse than a refusal, and it was the largest gap by
count in all three headers.

The overlay now says who keeps it: `callback_kept_by` names a handle the
routine borrows. The closure is boxed into runtime storage keyed by that
handle's address, the box's address is the context the provider is handed, and
the trampoline reads the closure through it rather than through the per-call
slot. The `consumes` call on that domain drops everything the handle kept,
after the provider's own destroy has run. Two refusals hold the shape: a kept
callback with `callback_context = "none"` has nothing to be found by, and a
keeper that is not a borrowed handle has no release to bound the closure's
life. The closure must also be able to leave the frame -- which surfaced a
language hole: `[mov]` on a closure holding `[bor]` captures bypassed every
§5.3 egress check, so such a closure could be moved into a record, returned
past the owner it borrowed from, and called. The operation is now refused with
the same words every other egress uses.

What this does not cover, in order of how often the headers ask for it:
several callbacks installed by one routine (SQLite's `create_function`
family, expat's paired start/end handlers); a context set by a *different*
routine on the same handle (expat's `XML_SetUserData`); and callbacks whose
own signature carries an array of handles (`sqlite3_value **`).


**B22 is the half of B21 that Lua needed.** A Lua C function receives no
`void *` at all, only the `lua_State *` that keeps it, so B21's rule -- a kept
callback needs a context -- refused every one of them. The context *is* the
keeper: `callback_context = "keeper"` says the callback's first parameter is a
handle of the keeper's domain, and the registry, now keyed by keeper and
installing site rather than by a box address, finds the closure by it. A
lookup that finds nothing is the same out-of-scope refusal as before, which
also retired the raw dereference B21's trampoline did through its context.

Three smaller things had to give way, each found by the real header rather
than the corpus. A handle handed to a callback was typed as an *owned* linear
resource, so a closure receiving one owed a release it could not perform; it
is a loan now, in every callback. An anonymous routine could not declare a
borrowed parameter at all -- both the typecheck gate and the lowering gate
listed only scalars and names -- and a qualified type name written inside a
loan was recorded by the resolver under one reference kind and looked up by
lowering under another. And a nulled function pointer (`lua_pcallk`'s
continuation) rendered as a null address where GERC's projection wants
`None`. `examples/v4_c_lua` runs `return twice(21)` in a real Lua 5.4 against
a FOL closure and reads 42 back off the stack.

Still open on this front: several callbacks installed by one routine, and a
context set by a *different* routine on the same handle (expat's
`XML_SetUserData`), which also needs string views inside callback signatures
before an expat handler is worth having.


**B23 is expat's shape, and it is the last of the three ways a provider
hands a kept callback its context.** A handler receives `void *userData`, no
handler setter takes one, and `XML_SetUserData` installs it once for the whole
parser. `context_setter` on the handle domain declares the slot FOL's: the
setter must take exactly the handle and a `void *`, it is rendered but not
mounted, and installing a kept handler installs the keeper's own address
through it before the installing call -- so every handler on that parser is
found by the same key the other two shapes use. `examples/v4_c_callback_user_data`
is the fixture; every one of expat's 21 handler setters now binds kept.

What stops an expat handler from being *worth* binding is the next gap, and
the probe found it at the typecheck: `XML_StartElementHandler` receives
`const XML_Char *name` and `const XML_Char **atts`, and a pointer inside a
callback signature is refused as a type the import path does not surface.
String views inside callback signatures -- the closure receiving `name` as a
borrowed `str`, and `atts` as a borrowed vector of them -- are what the
handler API needs; nothing in expat is callable without them.

Two smaller things this slice corrected. The symlink-target mapping rules from
the Lua slice collided with an explicit root that already contained the
target -- PARC refuses overlapping rules -- so a target under any configured
root is skipped. And the adapter refused the setter's own `void *` parameter
as "a pointer type", which is right for every parameter a program passes and
wrong for the one slot only the installing call site fills.


**B24 is what makes an expat handler worth having.** A handler receives
`const XML_Char *name`, and a pointer inside a callback signature was refused
outright. `callback_strings` names such positions -- by index in the C
signature, because a function pointer's parameters have no names -- and the
closure receives each as a `str` of its own, copied inside the trampoline
before the closure runs. Copied is the only honest choice: the fixture's
provider overwrites the first name before its second call, which is what a
real parser does with its buffer, and a loan would have read the scribble.
A position that is not `const char *`, or that is the hidden context, is
refused; a NULL where text was declared ends the process, naming the routine.
`test/v4_c_expat.rs` runs the three keys together against the system's own
`libexpat.so`: a comment handler installed by one call, its context by
`XML_SetUserData`, and the comment's text arriving as a FOL string. The lane
writes its package at test time because a shared provider's dependencies are
exact paths only the running machine can name.

**B25 closes the last of it**: `callback_string_lists` names a `const char **`
position, NULL-terminated by the overlay's word rather than by anything the
type shows, and the closure receives a `vec[str]` of its own, each element
copied; a null list is an empty one, which is what expat hands a start handler
for an element without attributes. The outer pointer must be mutable, because
that is what GERC projects and what the trampoline has to spell. The expat
lane's start-element handler now prints each element's name and its
attribute count from a real parse.


**B26 is the paired setter**, the largest remaining group in the measurement
above: `XML_SetElementHandler(parser, start, end)` and its three siblings,
SQLite's `create_function` family. `callback` now takes a list. Every callback
gets a trampoline, a slot, and a site of its own -- the generated names are
indexed -- while the context, the keeper, the setter, and the text positions
are declared once and shared, because that is how C declares them: one
`void *` for all of them. A text position that one callback of the pair lacks
is skipped for that one rather than refused, since `end` has no attribute
list. The expat lane now installs its start and end handlers with the one call
and both fire from a real parse.


**B27 is the pointer a record carries without reading.** `lua_Debug` ends with
a private `struct CallInfo *`, and `sqlite3_vfs` is mostly method pointers --
five Lua routines and SQLite's VFS were refused because one field pointed at
something FOL could never project. Such a field now crosses as an address
token: a raw pointer FOL carries at the field's offset, hands back, compares,
and never dereferences. It is `*mut c_void` in the emitted struct, the layout
assertion still checks the offset, and its echo is `<foreign pointer>` rather
than an address that varies between runs. A function pointer as a struct field
is the same token, since FOL cannot call it either.

Two things stay refused, and for one reason: a function pointer as a
*parameter* or a *result*. The adapter would have to hand the provider an
address by reinterpreting it, and this tree has no `transmute`; GERC also wraps
a function-pointer result in `Option`, which does not cast to an address. So
`lua_atpanic`, which returns the previous handler, is still out, while
`lua_getstack` and `lua_getinfo`, which take a `lua_Debug` out-parameter, now
bind.


**B28 is the other half of B27's symmetry.** A function pointer as a struct
field became an address token; as a *result* it now does too. GERC projects a
function-pointer return as `Option<fn>`, which the adapter casts to a raw
pointer with `map_or(null, |f| f as *mut c_void)` -- no `transmute`, the one
tool this boundary refuses itself. FOL holds the address and hands it on, never
calls it, because it cannot: a function pointer as a *parameter* stays refused,
since handing the provider an address back would need the reverse cast, which
`as` will not make. `lua_tocfunction` binds now; `lua_atpanic`, which takes a
handler as well as returning one, stays out on the parameter.


**B29 is the GERC-side piece that made `lua_Debug` nameable.** A struct declared
`typedef struct X X;` gives its name to both the completed struct and a
redundant self-alias; GERC named the alias `X` and left the struct
`X_<content-hash>`, which no FOL author could spell -- so the whole Lua debug
API bound but could not be used. The fix is in GERC (pushed, repinned here): a
complete self-typedef defers, so the struct keeps the clean name and the
redundant alias takes the hash. It is scoped to exactly that shape -- an opaque
struct or a pointer typedef is untouched, so SQLite's handles and expat's
parser typedef keep their names, and no interface fingerprint moved.

Two FOL-side changes rode along, both widening what a record can carry: every
pointer field is now an address token (not only opaque or `void` pointees), so
`lua_Debug`'s `const char *` names and its private `CallInfo *` cross as raw
addresses FOL holds and never follows; and a self-referential struct binds for
the same reason -- its back-pointer is a token, so there is no infinite shape.
With the partial initializer (2.1b), FOL now builds a `lua_Debug`, lends it to
`lua_getstack`, and reads it back: `examples/v4_c_lua` does exactly that. That
was the last real-library construct the three headers asked for.


**B30 was found by binding a fourth real library (jansson) and is a LINC fix.**
Most production shared objects export *versioned* symbols -- `json_delete@@JANSSON_4`
rather than `json_delete` -- because they were built with a version script;
glibc and everything that uses one do this. LINC matched a declaration's
requested decoration against the provider symbol's decoration *exactly*, so an
undecorated reference (what an ordinary C import asks for) never matched a
default-versioned symbol, and jansson's every routine was rejected as a missing
provider symbol. The fix (pushed to LINC, repinned here through GERC): a
`SymbolDecoration::None` request is satisfied by a `Versioned { is_default:
true }` symbol -- exactly how the dynamic linker binds an unversioned reference
to a symbol's default version. It touches three comparison sites (the strict
validator and two contract cross-checks) and a non-default version still does
not satisfy an unversioned reference. `test/v4_c_versioned.rs` builds a
version-scripted `.so` at test time and runs a program through it.

Binding jansson surfaced a second gap, closed with it (B31): `json_t` is a
*complete* struct the library uses as an opaque ref-counted handle, and its
`volatile refcount` field made GERC refuse to project it. A record the overlay
declares a handle domain now stays opaque even where the header defines it --
FOL never grants its definition into the selection, so its fields, `volatile`
or otherwise, are never projected. `test/v4_c_jansson.rs` makes a `json_t`,
reads it, and frees it against the system library.


Binding a fifth library (curl) surfaced two more, both in the sibling crates.
**B32 is a GERC fix.** curl spells its `CURL` handle `typedef void CURL;` -- an
opaque type reachable only behind a pointer -- and GERC refused `void` in a
type-alias target as if it were void-by-value. It now projects such an alias as
`type CURL = c_void`, the same way a `typedef struct X X;` names an opaque
record without granting its definition. Uses still carry their own position, so
`void f(T)` stays refused while `T *` does not.

**B33 is a PARC fix.** curl annotates deprecated enumerators
(`CURLOPTDEPRECATED`) and whole functions with `__attribute__((deprecated))`,
and PARC treated any unmodeled attribute as an ABI blocker -- so the whole
`CURLoption` enum, and every deprecated function, failed to model. A
`deprecated` attribute is diagnostic metadata with no ABI effect, so it is now
*preserved* rather than blocking, like an availability attribute. The enumerator
still crosses as the integer C gave it. Both are guarded hermetically by
`handle_typedef_void` and `deprecated_attribute_is_inert` in `v4_c_shapes.rs`.

curl's 26-library dependency closure also has to be passed in a valid
topological order (each provider before the libraries it needs); `ldd`'s flat
output is not one, so a reverse-postorder walk of the `DT_NEEDED` graph is
required. This is a recorded ergonomic boundary, not a fixed gap.

Binding a sixth library (gmp) surfaced **B34, a PARC fix that is the widest of
the round.** glibc, gmp and most real C libraries stamp nearly every function
with GCC optimization/diagnostic attributes -- `__pure__`, `__const__`,
`__nothrow__`, `__nonnull__`, `__warn_unused_result__`, `__malloc__` and more --
and gmp additionally exports small functions through the gnu89 `extern
__inline__ __attribute__((__gnu_inline__))` idiom, whose `inline` specifier PARC
rejected as unmodeled (`E1217`). None of these change a symbol's calling
convention, signature, size or alignment, so they are now *preserved* (the
attribute family joins `is_preserved_attribute`) or inert (the `inline` /
`_Noreturn` function specifiers no longer force a rejection); the symbol is
still verified to exist at link. ABI-relevant attributes (`packed`, `aligned`,
`_Alignas`, `mode`, `vector_size`) deliberately keep blocking. gmp's `mpz_t` --
`typedef __mpz_struct mpz_t[1]`, initialized in place through a pointer by
`mpz_init` -- then binds with no handle domain at all: `__mpz_struct` crosses by
address as an ordinary record and the `mpz_ptr` parameter is a `[mut, bor]` of
it, which the record-by-address (2.1a) and partial-initializer (2.1b) models
already cover. Guarded by `abi_neutral_function_attributes_are_inert` and
`extern_gnu_inline_function` in `v4_c_shapes.rs`.


> **Regression status of the campaign (`V4_CLOSE.md` CL-D2).** The ten
> campaign libraries below (OpenSSL, Vulkan, libyaml, SDL2, ffmpeg, libgit2,
> curl/gmp, FreeType, libsodium, libuv) each ran once, through harnesses kept
> outside the repository (`/var/tmp/fol-probe`, a gitignored `PLAN.md`) that
> no longer exist. They are **not regression-tested**: nothing in `make verify`
> re-runs them, and a "runs" below is a dated observation, not a guarantee.
> What *is* regression-tested is each fix the campaign produced, through its
> hermetic shape row in `test/v4_c_shapes.rs` and the sibling pins, plus the
> system-library lanes for zlib, SQLite, Lua, expat, jansson, and glibc's libm.

Binding a seventh library (OpenSSL libcrypto, the first of the ten-library
campaign in `PLAN.md`) surfaced four gaps, three closed and one recorded. All
three fixes are FOL-side. The library's whole EVP surface is default-versioned
`OPENSSL_3.0.0@@`, so B30 was exercised at scale and held.

**B35 -- a routine whose result is a borrow-only handle.** `EVP_sha256` hands
back a `const EVP_MD *` naming a static algorithm object the caller never frees,
and OpenSSL has hundreds of these getters. A no-destroy domain owes no release,
so *producing* one now means returning a borrow, not owning a handle;
`annotation.rs` refuses only a *consumer* of such a domain. The result was
already typed as the domain's handle, so no downstream change was needed.

**B36 -- an opaque handle parameter the caller always nulls.** `EVP_DigestInit_ex`'s
ENGINE slot is a pointer to an incomplete `engine_st` that every caller leaves
null. A `pass_null` parameter whose pointee is a declared domain's record now
projects as that domain's handle (and is passed null), instead of being refused
as an unmodellable read-through. `pass_null` previously covered only function
pointers.

**B37 -- a `void *` byte buffer.** `EVP_DigestUpdate(ctx, const void *d, size_t n)`
is the universal C spelling for a byte buffer, and the buffer model refused it
because `void` has no element size. It is now read as bytes (`u8`), and the
adapter casts the byte pointer to the pointee GERC declared (`*const c_void`),
an identity cast for a genuine byte pointer. `memcpy`, `write(2)` and every hash
update share the shape.

**B38 (recorded, not fixed) -- an output buffer with an out-pointer length.**
`EVP_DigestFinal_ex(ctx, unsigned char *md, unsigned int *s)` writes the digest
into a caller-allocated `md` and reports how many bytes through `*s`. The buffer
model pairs one address with one *input* length; an output buffer whose written
length returns through a separate pointer is a distinct shape. Until it lands,
the final digest cannot be read out, so the OpenSSL probe binds the handle
lifecycle, the algorithm getter and the streaming input, but not the one-shot
result. Guards: `singleton_getter_returns_borrow_handle`,
`pass_null_opaque_handle_parameter`, `void_pointer_byte_buffer` in
`v4_c_shapes.rs`.


Binding the second campaign library (Vulkan) found a single blocker, closed in
PARC. **B39 -- an enumerator defined as an alias of a sibling.** `VkResult` (and
most Vulkan enums) spell their extension codes `VK_ERROR_FOO_EXT = VK_ERROR_FOO`,
an enumerator whose initializer is another enumerator's name. PARC's exact
integer evaluator read constants and unary signs but not identifier references,
so every alias came back "could not be evaluated" and the whole enum forced the
selection incomplete. It now resolves a bare identifier against the values of the
enumerators already seen in the same enum, keeping each one's exact signedness --
no `i128` narrowing. This idiom is everywhere extensions are versioned: Vulkan,
OpenGL, X11. With it, `VkResult` evaluates and Vulkan's instance lifecycle binds:
`vkEnumerateInstanceVersion`, `vkCreateInstance` (a `VkInstanceCreateInfo` built
with its pointer fields as B27 tokens, passed by const address, the `VkInstance`
produced through the `T **` out-parameter) and `vkDestroyInstance` (the handle
consumed, the allocator nulled). Guard: `enum_aliased_to_sibling` in
`v4_c_shapes.rs`.


The third campaign library (libyaml) is the union test, and its central
construct now crosses. **B40 -- a union behind a pointer.** `yaml_event_t` is a
struct with a `type` discriminant beside an anonymous union of per-event
payloads (`SDL_Event` is the same shape). C carries no discriminant inside the
union, so FOL cannot read its members -- but a union crossing *by address* needs
no member read: it is bytes at an offset. It now projects as an opaque,
layout-correct blob of alignment-width cells (`[u64; N]` for an 8-aligned
union), sized and aligned to the union, which the provider fills and FOL passes
back; the sibling discriminant is read as an ordinary field beside it. The blob
is admitted **only behind a pointer**: passed by value, the SysV call classifies
a union's eightbytes SSE or INTEGER member by member, and an integer blob cannot
reproduce that, so a by-value union (or a union in a by-value struct) is still
refused. A `by_address` flag threads through the projection to enforce it.
`yaml_event_t` binds; the discriminant read-through (naming which member a tag
selects) is the next union slice. Guard: `record_with_discriminated_union` in
`v4_c_shapes.rs`; the by-value refusal stays pinned by `union_parameter` and
`union_field`.

**B41 (recorded, not fixed) -- a struct embedding a system struct with a
`sizeof` array.** `yaml_parser_t` holds a `FILE *`, and LINC's certified probe
follows the pointer to measure `_IO_FILE`, whose `_unused2[15 * sizeof(int) - 5
* sizeof(void *)]` bound PARC leaves unevaluated -- so the profile refuses it as
a non-fixed array. A pointer's pointee is never laid out, so measuring `FILE`
here is unnecessary; the fix is either to stop pulling a pointer-only-reachable
record into the measured closure or to evaluate `sizeof` in an array bound. Until
then libyaml's parser (which owns a `yaml_parser_t`) does not bind, though its
`yaml_event_t` -- the union -- does.


The fourth campaign library (SDL2) is the hard union case -- `SDL_Event` is a
*top-level* union whose discriminant `type` is its own first member, shared by
layout across every arm. Its bytes cross by the B40 blob, confirmed hermetically
by `top_level_union_by_pointer` in `v4_c_shapes.rs`. Two boundaries remain, and
both are recorded rather than closed this pass:

**A bare union-pointer parameter is unusable** for the same reason a `const char
*` parameter is: the union projects to an opaque blob, and a pointer to a blob
is a raw pointer FOL does not surface (a pointer to a *record* is, which is why
`yaml_event_t *` works). So `SDL_Event` crosses as a record field but not yet as
a standalone `SDL_Event *` argument; the fix is either to surface a
pointer-to-blob as a mutable reference or to project a union as a one-field
record. Reading the discriminant *inside* the union (`event.type` at offset 0)
is the next union slice on top of that.

**B42 -- glibc-2.40 fortify headers do not parse.** `SDL_stdinc.h` pulls
`<stdlib.h>`/`<wchar.h>`, whose glibc-2.40 fortify variants declare their
checked entry points through `__REDIRECT`/`__REDIRECT_FORTIFY_NTH` asm-label
macros (`bits/stdlib.h`, `bits/wchar2-decl.h`), and PARC's C parser recovers
past them (`PARC-P0002`), leaving the source closure incomplete. A bare
`__asm__("name")` redirect parses on its own, so the blocker is in the specific
glibc macro expansion, not asm labels as such -- its own investigation. Until it
lands, SDL2's real headers do not bind, though `SDL_Event`'s union shape is
covered. (`SDL.h` in full is also very large and times out the probe; bind a
single sub-header.)


The fifth campaign library (ffmpeg) hits the same wall as SDL, which sharpened
**B42** into its real root and marked it the campaign's critical path.
`avcodec.h` pulls `libavutil`, which includes `<math.h>`, and PARC's C
front end cannot get through glibc's math-declaration machinery: `__MATHCALLX`
and `__MATHCALL_NARROW_*` build every `acos`/`sinf`/... prototype through
chained `##` pastes and `__CONCAT`, and the expansion comes out as an invalid
declarator (`PARC-E1201`) with the paste macros themselves flagged
(`PARC-E2111`), leaving the closure incomplete. The paste engine is not the
gap on its own: isolated reproductions -- indirect paste, a leading-`__` four-token
paste chain, `#` stringification, and the `_Mdouble_` re-include-with-redefinition
pattern -- all expand and bind. It is a specific deep interaction in glibc's real
chain that resists a minimal reproduction, so it is its own focused
investigation, not a quick fix. It blocks any library that pulls `<math.h>`
(ffmpeg, SDL, raylib), so those wait on it; the math-free remainder
(libgit2, libuv, FreeType, libsodium) does not. ffmpeg's own overlay is ready --
`avcodec_find_decoder` is a B35 singleton getter, `avcodec_alloc_context3`
produces the context, `avcodec_free_context` consumes it through a `T **` -- so
it binds the moment B42 lands.

**B42 is closed, in PARC, and the "resists a minimal reproduction" above was
wrong.** The reproductions missed glibc's actual chain, which lives in
`bits/mathcalls-macros.h`: `__MATHCALL_VEC(f,s,a)` expands to
`__SIMD_DECL(__MATH_PRECNAME(f,s))`, and `__SIMD_DECL(fn)` to `__CONCAT
(__DECL_SIMD_, fn)` -- an argument that is itself a macro call, reaching `##`
one level down. C prescans every argument not used as a `#`/`##` operand
(C11 6.10.3.1), so `__CONCAT` receives `acos`; PARC substituted it raw, so the
paste glued `__DECL_SIMD_` onto the unexpanded `__MATH_PRECNAME ( acos , )`,
and `__MATHDECL`'s `__CONCAT(__,f)` argument was blue-painted during rescan and
surfaced as a declaration named `__CONCAT`. With prescan in place a second gap
surfaced: glibc's `#define __extension__ /* Ignore */` carried its comment into
the generated source, and the C parser stopped at it; a comment in a
replacement list is whitespace (phase 3). The paste itself was also tightened:
it joins the last token on its left with the first on its right, an empty
argument is a placemarker, and GNU `, ## __VA_ARGS__` drops the comma. PARC
tests pin each rule (`macro_arguments_are_prescanned_before_substitution`,
`a_comment_in_a_macro_body_is_whitespace`,
`token_pasting_follows_placemarker_and_comma_elision_rules`); the
`test/v4_c_math.rs` lane binds a header that includes `<math.h>`, links libm,
and runs `cos`. ffmpeg's `avcodec.h` now binds its three decoder-context
routines. SDL's headers also scan; `SDL_Event` then stops at B41, whose
padding array is `sizeof`-computed.

**B43 -- a dependency needed through a symlink name.** Reaching ffmpeg's link
step showed `libavcodec` needing `libvulkan.so` -- the unversioned development
name -- while the library's SONAME is `libvulkan.so.1`. Only the symlink
carries the needed name, and FOL canonicalized every `--provider-dependency`
before handing it to LINC, which records the name it is given precisely so a
symlink can satisfy a `DT_NEEDED`. Dependencies are now validated as files but
passed as spelled; LINC canonicalizes for identity itself. Guard:
`fol_binds_a_provider_whose_dependency_is_needed_through_a_symlink` in
`test/v4_c_versioned.rs`.

**B44 (FOL) -- a host gcc with a nested multiarch root.** On a
Debian/Ubuntu host outside the dev shell, `gcc` searches
`/usr/include/x86_64-linux-gnu` and `/usr/include`, one inside the other, and
`--host-system-headers` turned each into its own PARC mapping rule, which PARC
refuses as ambiguous ("path mapping rules overlap"). The Nix toolchain never
nests its roots, so the gate did not see it; a bind run with the distribution
compiler did. A root inside another (or repeated) now keeps its place in the
search order but takes no mapping rule of its own: its files are named through
the outer root (`system3/x86_64-linux-gnu/bits/...`). libsodium binds and runs
with Ubuntu's gcc 15 outside the dev shell, recording all four of its roots.
Guard: `accepts_a_system_root_nested_inside_another` in `fol-interop`'s
`source.rs`, which fails with PARC's duplicate/overlap refusal without it.

**B54 (PARC) -- GCC code-generation pragmas.** The x86 intrinsics headers
`SDL.h` reaches wrap their inline definitions in `#pragma GCC push_options` /
`target("avx2")` / `pop_options`, which PARC treated as an unknown pragma and
used to force the package partial. They choose the instruction set and
optimisation level of the code compiled after them; no record layout depends on
them, and the one calling convention `target` can move -- a vector-typed
parameter -- is refused by its own type. They are now recorded as informational
(`PARC-P2105`), like the diagnostic family. Binding `SDL.h` without SDL's
`SDL_DISABLE_*INTRIN_H` opt-out then worked but took 2m49s (release) against 5s,
and a stack sample put every moment in `map_generated_range`: remapping each
declaration scanned every trace segment, quadratic in the preprocessed size. The
segments are written in output order, so the first candidate is now found by
bisection; the same SDL bind takes 9s and produces the byte-identical manifest.
The SDL probe runs without the defines. Guards: PARC's
`diagnostic_only_pragmas_are_recorded_without_forcing_partial` (the intrinsics
shape, and a vector-typed routine under `target` still refused at completion).

Running the B42-gated libraries -- not only binding them -- found two more
defects that bind-and-mount could not.

**B45 -- a borrow-only handle held by a program.** B35 let a getter return a
handle of a domain with no release (`avcodec_find_decoder`, `EVP_sha256`), and
the shapes row bound and mounted it. But every foreign handle was *linear*
structurally, so a program holding one was refused for "abandoning the linear
resource" it had no way to release. `CheckedType::ForeignHandle` now carries
`released`, read off the resolver's binding, which records whether any imported
routine consumes the domain; only a released handle is linear.

**B46 -- a destroy that takes the handle's address.** `avcodec_free_context(
AVCodecContext **)` frees the context and nulls the caller's slot. The consumer
was resolved as "the single pointer parameter" with no check on its depth, so
FOL passed the handle where C wanted its address, and the adapter's `as *mut _`
cast hid it: the program segfaulted inside libavcodec. A consumer taking `T **`
now crosses as a pointer to the handle (`Pointer { OpaqueHandle, Transferred }`
in the manifest, the handle itself in FOL), and the adapter hands C the address
of a copy; the domain's record is read one pointer level further down its
destroy. A *borrower* taking `T **` is refused, because it could replace the
handle behind FOL's back. Guards: `handle_consumed_through_its_address` and
`handle_borrowed_through_its_address` in `v4_c_shapes.rs`, and
`a_getter_handle_needs_no_release_and_a_destroy_can_take_the_address` in
`test/v4_c_handle.rs`, whose destroy checks a magic number and aborts on a wrong
address.

With both, **ffmpeg runs**: `avcodec_find_decoder(AV_CODEC_ID_H264)`,
`avcodec_alloc_context3`, and `avcodec_free_context` through its address, with
49 shared libraries resolved. **raylib runs** with no new fix: `Color` (4 bytes)
and `Rectangle` (16 bytes) pass and return by value through `ColorToInt`,
`ColorFromHSV`, `CheckCollisionRecs`, and `Fade`, each value checked. raylib was
never gated by B42 -- `raylib.h` does not include `<math.h>`; only the
header-only `raymath.h` does. **SDL2** now scans and stops at B41 alone:
`SDL_Event`'s `Uint8 padding[sizeof(void *) <= 8 ? 56 : ...]` is the same
`sizeof`-in-an-array-bound shape as `FILE`'s `_unused2`, which also keeps
libyaml's parser out.

**B41 is closed, in PARC.** An array bound's constant evaluator now folds
`sizeof(type-name)` for arithmetic types and any pointer, from the *target's*
certified data model (`SizeOfTable`, threaded through extraction), never the
host's. `sizeof` of a record, typedef name, array, or function stays symbolic:
an unevaluated bound is refused, while a wrong one would be an ABI error.
`SDL_Event`'s padding folds to 56 on x86-64 and `FILE`'s `_unused2` to 20. Guard:
PARC's `sizeof_scalars_and_pointers_fold_in_array_bounds`, and
`sizeof_array_bound` in `v4_c_shapes.rs`.

Closing it let LINC measure `yaml_parser_t`, which found two more defects on the
same path. **B47 (LINC)** -- the certify probe rendered a field pointing at a
*function typedef* (`yaml_read_handler_t *read_handler`, where the typedef is a
function type, not a pointer) as `int *f(...)`, a function declaration, because
its parenthesization looked only at the pointee's own kind; it now resolves the
pointee through its aliases first. **B48 (GERC)** -- the same typedef was refused
as a "bare function type" at the alias declaration, and `F *` lowered to a
pointer *to* the alias. A function typedef now projects as the function-pointer
type (bindgen's spelling) and `F *` as that same function pointer. Guards:
LINC's aggregate-closure fixture (`linc_handler *`, `linc_row *`), GERC's h5
pipeline, whose C provider calls back through an `h5_handler *` field, and
`pointer_to_function_typedef_field` in `v4_c_shapes.rs`.

With all three, **libyaml's parser runs**: `yaml_parser_initialize` fills a
caller-owned `yaml_parser_t` through `[mut, bor]` and returns 1, and
`yaml_parser_delete` releases it. **SDL2's events header binds**
(`SDL_PollEvent`); calling it still waits on the bare union-pointer boundary
above. **B49** -- a record declared `typedef struct yaml_parser_s
{...} yaml_parser_t` mounted under its tag, `yaml_parser_s`, and the typedef name
did not resolve (`R1003`). Libraries whose typedef and tag agree (`Color`,
`sqlite3`) never showed it.

**B49 is closed.** Two halves. The selection now takes in every supported,
unqualified typedef (and typedef chain) naming a selected record, whether or not
a routine spells it -- a routine taking `struct Point *` left `geom_point` out of
the closure entirely. The import manifest carries those names in an optional
`type_aliases` table, written only when non-empty, so an import naming no typedef
keeps its bytes and fingerprint. The resolver mounts each alias as a second key
for the record's *own* symbol, not a second symbol: types are nominal by symbol,
so a value declared `yaml_parser_t` is the type a routine taking `yaml_parser_s *`
expects. A name already taken keeps its owner. The libyaml program now writes
`yaml_parser_t`. Guards: `examples/v4_c_out_record` declares one value by the tag
and one by the typedef and fills both through the same `scale`, and
`a_record_typedef_round_trips_and_is_absent_when_unused` in `fol-abi`.


The sixth campaign library (libgit2, 1.9.0) **ran on the first try**:
`git_libgit2_init`, `git_repository_open` (status plus a `git_repository **` out
handle), `is_bare`, `is_empty`, `git_repository_path` (a copied string), the free,
and `git_libgit2_shutdown`, against a real repository. The per-routine sweep of
its 842 public routines bound **726 (86%)** and found three gaps behind the rest.

**B51 (PARC) -- enumerators written as expressions.** libgit2's flag enums are
`(1u << n)` and `GIT_BRANCH_ALL = LOCAL | REMOTE`, and PARC's exact enumerator
evaluator took only constants, sibling names, and unary `+`/`-`, so every such
enumerator stayed unevaluated and every routine whose closure reached the enum
was refused (81 routines). It now folds `<<`, `>>`, `|`, `&`, `^`, `+`, `-`, and
`*`, accepting a result only inside the target's `int` (signed) or `unsigned
int` (unsigned) -- operands promote to at least `int`, so there the mathematical
value is C's at every width -- and leaving an overflow (`1 << 31`), an oversized
shift (`1u << 32`), a wrap (`0u - 1`), or a negative mixed with unsigned
unevaluated. Guards: PARC's `binary_enumerators_fold_only_when_exact` and
`shift_and_bitwise_enumerators` in `v4_c_shapes.rs`.

**B50 (FOL) -- a callback that hands its context back last**, and a misread
underneath it. Every libgit2 callback, and curl's, ends `..., void *payload)`.
FOL imported only a context handed back first, and decided that by asking
whether the first parameter was *a pointer*: so `git_reference_foreach_cb(
git_reference *, void *payload)` bound with the reference taken for the context
and the payload delivered to the closure in its place, and `git_status_cb(const
char *path, ...)` was refused because the path looked like the context. The
context is now the parameter whose type is the context argument's own type,
first or last (first wins when both match); anywhere else is refused.
`AbiType::Callback` carries a `CallbackContextSlot` (`"context_last"` is written
only when it is last, so existing manifests keep their bytes), and the adapter's
function-pointer type and the backend trampoline put `__fol_context` at that end.
`git_reference_foreach_name` now hands a FOL closure `refs/heads/main`. Guards:
`examples/v4_c_callback_context_last` (a leading `const char *` label, the
context last, a sum of squares that needs every argument in its own position),
`fail_v4_c_callback_shape` (now a middle context, still refused), the
`callback_context_*` rows in `v4_c_shapes.rs`, and the slot round trip in
`fol-abi`.

**B52 (LINC) -- an array parameter.** `const git_oid input_array[]` and
`git_commit_create_cb`'s `const git_commit *parents[]` (inside
`git_rebase_options`) were refused by the certified probe profile as non-fixed
arrays. A parameter declared as an array is a pointer to its element (C17
6.7.6.3p7), so its bound never reaches the call; LINC now validates and renders
it that way, directly or through an alias, in routines and in function types.
Guards: LINC's aggregate-closure fixture (`linc_sum(int, const int values[])`
and a `linc_visit` callback field) and `callback_field_with_array_parameter` in
`v4_c_shapes.rs`.

With all three the sweep binds **817 of 842 (97%)**. The 25 left are
dispositioned: 13 are handle domains the generated overlay did not declare --
handles handed to a callback, `const git_tree_entry *` borrowed results, a
hash-named `git_refspec` -- which a hand overlay declares, except
`git_commit_create`'s `parents[]`, an *array of handles* FOL cannot pass (recorded,
not fixed); 4 are libssh2 callbacks that hand back `void **abstract` rather than
the `void *` they were given, correctly refused; 4 are multi-callback `git_diff_*`
routines (the recorded boundary); 2 variadics and 1 bitfield options struct are
refused by design; 1 is a harness artifact (`git_commit_graph_free` is not in the
public headers).


**SDL2 runs.** It was the last library left short of that, on the boundary
recorded above: `SDL_PollEvent(SDL_Event *)` bound, but a union behind a pointer
projected as an opaque blob, and a pointer to a blob is a raw pointer FOL does
not surface, so no program could call it.

**B53 -- a tagged union behind a pointer.** C carries no discriminant, but the
idiom that makes such a union usable does: a lone scalar member at offset 0
(`Uint32 type`) that every arm's own first field shares. A union a routine takes
directly by pointer now projects as a record whose one named field is that tag,
followed by opaque cells -- the widest each offset allows, up to the union's
alignment -- so the record has the union's exact size and alignment and the
provider reads and writes it in place. `SDL_Event` is `type: u32`, `[u32; 1]`,
`[u64; 6]`: 56 bytes, 8-aligned. The cells are named with the reserved
`__fol_opaque_` prefix; the backend skips the per-field `offset_of!` check for
them (they have no provider field) and keeps the whole-record size and alignment
checks. A union with no single scalar member (`union { int i; float f; }`), or
several, is refused, because there is no field FOL could read without choosing an
arm; a union *inside* a record still crosses as the B40 blob, by value still not
at all. Guards: `examples/v4_c_union_event` (FOL pushes a union it built, the
provider queues a motion event, FOL polls both, reads each tag, and hands the
motion event back unread for the provider to read its `x` from the opaque cells)
in the out-record lane, and `top_level_union_by_pointer` /
`top_level_union_by_pointer_without_a_tag` in `v4_c_shapes.rs`.

`SDL.h` itself now binds in 12 seconds, where it used to time out, with SDL's own
`SDL_DISABLE_{IMM,MM,XMM,EMM,PMM}INTRIN_H` defined: without them `SDL_cpuinfo.h`
pulls in the x86 intrinsics headers, whose `#pragma GCC push_options` /
`pop_options` PARC does not model (**B54**, recorded; the defines are SDL's
documented opt-out, not a workaround of FOL's). The probe calls
`SDL_Init(SDL_INIT_EVENTS)`, pushes an `SDL_USEREVENT` it built, polls it back
into a second event, reads `type == 0x8000`, and calls `SDL_Quit`.


The eighth campaign library (FreeType) **runs**: `FT_Init_FreeType` and
`FT_New_Face` (status plus pointer-typedef handle out-parameters), the face loaded
from a real TrueType file, `FT_Get_Char_Index(face, 'A')` nonzero, then
`FT_Done_Face` and `FT_Done_FreeType`. Getting there took four PARC fixes, each
found only after the one before it let the scan go further.

**B55 (PARC) -- a computed include.** FreeType's documented way in is
`#include <ft2build.h>` then `#include FT_FREETYPE_H`, a macro that expands to
`<freetype/freetype.h>`. PARC took the operand as a literal header name and found
no file called `FT_FREETYPE_H`. An operand that is not a `<...>` or `"..."` name
is now a `Directive::IncludeComputed`, macro-expanded (C17 6.10.2p4) through the
same machinery `#if` uses and re-read as a header name; one that spells none is
`PARC-P2106`. Guards: PARC's `computed_includes_expand_to_the_header_they_name`
and `computed_include` in `v4_c_shapes.rs`.

**B56 (PARC) -- an enum whose body `#include`s its enumerators.** FreeType's error
list is `FT_ERROR_START_LIST` (a macro for `enum {`), then `#include
FT_ERROR_DEFINITIONS_H`, then `FT_ERROR_END_LIST`. The enum spans two files, so
its occurrence has no single source range and stays in the generated text, while
each enumerator mapped cleanly into `fterrdef.h` -- outside its owner, which broke
the package contract (96 violations, the whole scan refused). A child is now
remapped only into an occurrence of its owner; otherwise it keeps its generated
range. And the provenance gap is scoped to the declaration it came from -- marked
partial, the diagnostic naming it -- where it had named none and so blocked every
selection. A caller who never reaches the error enum is not refused over it.
Guard: PARC's `an_enum_whose_body_includes_its_enumerators_stays_within_contract`
(a neighbour completes, the enum itself cannot).

**B57 (PARC) -- character tags.** `FT_ENC_TAG` and `FT_IMAGE_TAG` build
enumerators as `((FT_UInt32)('u') << 24) | ...`. The exact evaluator (B51) now
takes a plain one-character constant as its code (an `int`) and a cast to an
integer type the value already fits, resolving the target through typedefs
lowered above the enum to the data model's width; a narrowing cast or an escaped
character stays unevaluated. Guards: PARC's
`character_tags_cast_through_typedefs_fold_exactly` and
`character_tag_enumerators` in `v4_c_shapes.rs`.

The FreeType build first tried was linked against glibc 2.42 and failed at load
(`GLIBC_ABI_DT_X86_64_PLT`) under FOL's glibc 2.40 toolchain -- an environment
mismatch, not a FOL gap; the 2.13.3 build on glibc 2.40 runs.

The per-routine sweep over FreeType's main API headers (134 declared routines)
bound 123. **B58 (FOL)** was the rest but one: a borrow-only domain says which
record it is with `record = "..."`, and that was matched only against the struct
tag, while FreeType's public name for `struct FT_CharMapRec_` is `FT_CharMap`, a
pointer typedef. `record` now also accepts a typedef naming the record or a
pointer to it. Guard: `borrow_only_domain_named_by_its_pointer_typedef`. The
sweep then binds **133 of 134**; the last (`FT_Get_Module`) returns a borrowed
`FT_Module` the generated overlay did not declare, a harness artifact.

Two boundaries are recorded, not fixed. **B59** -- the plan's probe reads
`face->num_glyphs`, a public field of the record behind a handle, and FOL has no
field access through a handle; a borrowed handle whose record is complete could
expose its scalar fields read-only. **B60** -- `FT_Outline_Decompose` binds, but
`FT_Outline_Funcs` is a struct the *caller* fills with callbacks, and its
function-pointer fields cross only as address tokens, so no FOL closure can be
installed in them. It is the inverse of a kept callback: a vtable of closures
sharing the routine's `user` context.

**B59 (FOL) -- a handle's public fields.** A `[handle.X]` table may list
`fields` (and must then name its `record`, which the scan asks for by name --
the tag or a typedef of it, through one pointer). Each becomes a routine
`X_<field>` that borrows the handle and has no provider symbol behind it: the
adapter reads the field (`ImportedRoutine.field_read`, manifest `"field_read"`
only when set). A scalar is copied out; a pointer to another domain's record is
handed back as that domain's handle, and an embedded record as a handle to its
address -- for a **borrow-only** domain only, because what a record points at
is the provider's to free. A domain whose fields are read is no longer kept
opaque by the selection, so its record projects in full. The FreeType probe now
reads `num_glyphs` (3506), `units_per_EM` (2048), `face->glyph`, and
`slot->outline`'s `n_contours`/`n_points` (2, 19) for `A` -- each matching a C
program reading the same fields. Guards: `examples/v4_c_handle_fields` in the
handle lane (`a_handles_public_fields_are_read_through_a_borrowed_handle`) and
six `handle_*field*` rows in `v4_c_shapes.rs` (a domain with a destroy, a
missing field, a pointer to a scalar, and `fields` without `record` refused).

**B60 (FOL) -- a struct of callbacks the caller fills.** `callback_table`
names the struct parameter and `callback` its fields: each named field becomes
a callback parameter of its own, in the table's position, sharing the routine's
context (`ImportedRoutine.callback_table`, manifest `"callback_table"` only when
set). Every other field must be a scalar, which the adapter zeroes; anything
else is refused. The adapter fills its own `repr(C)` mirror of the record --
FOL spells a callback's `const T *` argument as `*mut`, and Rust casts no
function pointer to another -- asserted field by field (size, alignment, every
`offset_of!`) against GERC's struct, and hands C its address. A point handed to
a callback is a borrowed handle of a declared domain, read through B59 getters.
FreeType's `FT_Outline_Decompose` on `A` now prints the same sequence of move,
line, and coordinate events as a C program walking the same outline. Guards:
`examples/v4_c_callback_table` (`a_struct_of_callbacks_is_built_from_fol_closures`,
whose provider refuses a nonzero scalar field) and three `callback_table*` rows
in `v4_c_shapes.rs`.

**B38 (FOL) -- a written buffer.** `written_buffer` / `written_length` /
`written_capacity` name an output buffer with no input length, the pointer its
written count comes back through, and the room the provider needs
(`EVP_MAX_MD_SIZE` for `EVP_DigestFinal_ex`). The caller lends a mutable
vector; the adapter refuses one shorter than the capacity before the call,
owns the count, refuses a report larger than the vector, and the call site
shortens the vector to exactly what was written. OpenSSL's probe now runs the
whole digest and gets SHA-256("abc") in 32 bytes. Guards:
`examples/v4_c_written_buffer` and `examples/fail_v4_c_written_buffer_capacity`
in the buffer lane, and three `written_buffer*` rows in `v4_c_shapes.rs`.

**B67 (FOL) -- a list of handles.** A `buffer` whose elements point at a
declared domain's record (`const git_commit *parents[]`) is a list of that
domain's handles: on FOL's side a borrowed `vec[D[bor]]` of loans, so every
handle stays with its owner. The call site collects their addresses into an
array for the call. libgit2's probe now creates a commit on top of HEAD with one
parent, which `git cat-file` confirms. Guards: `examples/v4_c_handle_array`
(`a_list_of_lent_handles_crosses_as_an_array_of_addresses`) and
`handle_list_with_count` in `v4_c_shapes.rs`.

**B68 (FOL) -- a derived struct where C declares its base.** `upcast` /
`upcast_from` pair a parameter with the record it accepts instead; the bind
checks the derived record begins with every field of the base by name, offset,
and size (libuv's `UV_HANDLE_FIELDS`), the parameter takes the derived record,
and the adapter casts the address. The derived record joins the selection by
name. libuv's probe now closes its timer through `uv_close(uv_handle_t *)`,
sees `uv_is_closing`, and drains the loop until `uv_loop_alive` is 0. Guards:
`examples/v4_c_record_upcast` (`a_derived_record_is_accepted_where_its_base_is_declared`)
and three `*derived*`/`upcast*` rows in `v4_c_shapes.rs`.

Four defects surfaced while these were built, each fixed:

- **B69 -- a linear handle hidden in a container.** Moving a `lin` handle into a
  `vec` counted as its release, so dropping the vector leaked it with nothing
  refusing it. An owning container (`arr`, `vec`, `seq`, `set`, `map`, `opt`,
  an owning `ptr`) of a linear value is now linear itself; a loan is not.
  Guard: `examples/fail_v4_linear_container` in the linear lane.
- **B70 -- a closure taking two loans.** Every borrowed parameter shared one
  signature lifetime, so `fun(a: T[bor], b: T[bor])` was no `dyn Fn(&T, &T)`
  and rustc refused it. The unified lifetime is now kept only where a borrow
  comes back or a parameter nests one; B60's two- and three-point callbacks are
  the guard.
- **B71 -- a handle type under another `use` name.** A closure parameter typed
  `pt::path_point` failed to lower when the program's `use` name differed from
  the import's alias: the lookup compared the spelled path. It now goes through
  the symbol's own handle binding.
- **B72 -- a C import named like a std module.** C import namespaces were
  injected into every package the resolver loaded, so std gained a `path`
  namespace colliding with its own `std::path`. They now reach only the package
  that declares them; `examples/v4_c_callback_table` is aliased `path`.


The ninth campaign library (libsodium) was planned as the baseline that would
find nothing. It found two gaps, and **runs**: `sodium_init`, then
`crypto_generichash(out, outlen, in, inlen, NULL, 0)` fills a FOL-owned 32-byte
digest from a FOL-owned message, and the digest matches BLAKE2b-256("abc")
(`bddd813c...d52319`).

**B62 (PARC) -- `#pragma pack` rejected the whole package.** libsodium wraps its
hash-state structs in `#pragma pack(push, 1)` ... `#pragma pack(pop)`, and PARC
refused any `pack` pragma package-wide, so a header that packs one struct refused
every routine in it -- including the one-shot hash, whose signature names no
struct. Packing changes nothing but the layout of the records defined while it
is active. The traced preprocessor now keeps the pack state (`push[, N]`, `pop`,
`N`, `()`), leaves an empty marker in its output where packing turns on or off,
and reports the generated ranges written while it was on; each record whose
definition falls in one is refused (`PARC-E2104`, attributed to it), the record
after the `pop` is not, and the pragma itself is recorded without refusing
anything. A `pack` form it does not recognise still refuses the package, because
its reach is unknown. Guards: PARC's `a_pack_pragma_refuses_only_the_records_it_spans`,
`pragma_pack_elsewhere_in_the_header` and `pragma_packed_record_parameter` in
`v4_c_shapes.rs`.

**B61 (FOL) -- several pointer/length pairs in one routine.** Every libsodium hash
and cipher takes an output and an input buffer, each with its own length, and the
overlay paired exactly one. `buffer` and `buffer_length` now each take a list,
paired in order (`buffer = ["out", "in"]`, `buffer_length = ["outlen", "inlen"]`);
a count mismatch is refused by name. The manifest keeps `"buffer"` as `null`,
one object, or a list only when there are several, so every existing manifest is
byte-identical; `ImportedRoutine.buffers`, the projection, the adapter's
parameter list, and the call site's `buffer_args` each carry all of them. Guards:
`examples/v4_c_buffer`'s new `digest_copy(out, out_count, in, in_count)` -- six
written from four read, summing to 19, and to 107 when the control test grows the
input -- plus `two_buffer_pairs` in `v4_c_shapes.rs` and the pairing and manifest
tests in `fol-abi`.

**B63 (PARC, LINC, GERC, FOL) -- an aligned struct.** libsodium's streaming API
(`crypto_generichash_init`/`update`/`final`) takes a
`crypto_generichash_state`, declared `typedef struct CRYPTO_ALIGN(64) ... { unsigned
char opaque[384]; }` under `#pragma pack(push, 1)`, where `CRYPTO_ALIGN(64)` is
`__attribute__((aligned(64)))` between `struct` and the tag. It now runs: the
probe feeds `"a"` then `"bc"` through a FOL-owned state and gets BLAKE2b-256
of `"abc"`. Five layers:

- **PARC** accepts attributes between the keyword and the tag, and models
  `aligned(N)` (a power-of-two constant, `sizeof` folded) as
  `SourceRecord.alignment_bytes`; any other attribute there is recorded as
  written, so an unmodeled one still refuses at completion. `#pragma pack(N)`
  is no longer a refusal (B62's E2104): the traced preprocessor keeps the
  width, and a record whose definition lies inside one packed range carries it
  as `packing_bytes`. A record the packing changes *inside of* is still refused.
- **LINC** renders both into its probe -- `struct __attribute__((aligned(N)))`
  and a `#pragma pack(push, N)`/`pop` around the definition -- so what it
  measures is the record the header declares. By value, an over-aligned
  record stays refused by the SysV classifier (alignment past an eightbyte);
  libsodium passes its state by pointer.
- **GERC** infers `repr(C, align(N))` from the measured layout when the
  measured alignment exceeds every field's (`forced_alignment_bits`, never
  with packing), the same way it already inferred `packed(N)`.
- **FOL** carries the alignment as `AbiType::Record.align` (manifest `"align"`,
  written only when set), through the resolver's binding and the lowered
  `ForeignRecord`, to `#[repr(C, align(N))]` on FOL's own struct; the existing
  size/alignment/offset assertions against GERC's struct check it. A record
  packing actually narrows is refused by FOL (`has a packed layout`). An empty
  `{}` initializer for an imported record defaults every field -- the state's
  one field is 384 bytes FOL has no reason to spell.

Guards: PARC's `an_aligned_struct_attribute_is_the_records_alignment` and
`a_pack_pragma_sets_the_width_of_the_records_it_spans`; LINC's aggregate-closure
fixture (`linc_hash_state`, `linc_packed`); GERC's `infer_representation` unit
cases and h5 `certify_over_aligned_record`; FOL's
`a_declared_alignment_raises_the_alignment_and_pads_the_size`, the manifest
round-trip, `aligned_record_under_pack` / `pragma_packed_record_parameter` /
`pragma_pack_inside_a_record` in `v4_c_shapes.rs`, and `examples/v4_c_aligned_state`,
whose provider refuses any state not 64-byte aligned -- it fails to build
without the backend's `repr(align)` (the size and alignment assertions fire).


The tenth and last campaign library (libuv, 1.51.0) **runs**: `uv_default_loop`
(a borrow-only getter), `uv_timer_init` on a `uv_timer_t` FOL allocates,
`uv_timer_start` with a FOL closure, and `uv_run` -- which fires the closure once,
from inside the loop, long after `uv_timer_start` returned.

**B65 (LINC, GERC) -- a false alias cycle.** Binding stopped in GERC with "type-alias
cycle detected", and a narrower fixture stopped LINC's SysV classifier the same
way. `uv_loop_t` holds a `uv_signal_t` by value, and `uv_signal_t`'s record has a
`uv_signal_cb` field taking a `uv_signal_t *`: the alias meets itself again one
record down. Both walks kept one alias stack across record boundaries, so
recursion *through a record* -- ordinary C -- looked like a typedef cycle, which
can never pass through one. Each record now starts a fresh alias context
(by-value record recursion keeps its own guard). Guards: LINC's aggregate-closure
fixture (`linc_loop` holding `linc_signal` by value) and GERC's h5 pipeline
(`h5_loop_count(h5_loop)`), each failing with the original message without the
fix.

**B64 (FOL) -- a callback kept by a record the caller owns.** libuv's timer is not
a library-owned handle: the caller allocates `uv_timer_t`, `uv_timer_start` stores
the callback in it, and libuv fires it later with that timer as the callback's
only argument (`void (*)(uv_timer_t *)`). Kept callbacks were keyed on a borrowed
handle domain. `callback_kept_by` may now name a pointer to a struct record the
caller lends; when the callback's first parameter points at the same record, it
becomes a hidden first-position context -- the closure already holds whatever it
captured -- and `AbiType::Callback.keeper_record` names the record
(`"keeper_record"` is written only when set). The adapter and the trampoline both
spell that context as the provider's own record pointer, so the function-pointer
type is GERC's exactly with no transmute, and the trampoline finds the closure
by the address the call site kept it under -- the same address libuv hands back.
Guards: `examples/v4_c_callback_record_keeper` (a timer whose callback fires
twice from a later `tick_run`, counting into FOL's record),
`callback_kept_by_a_caller_owned_record` in `v4_c_shapes.rs`, and the
`keeper_record` round trip in `fol-abi`.

**B66 -- releasing it.** A handle's kept closures are dropped by its destroy; a
record has none, so a closure kept by one lived until the process exited. The
overlay now names the release: `releases_kept = "handle"` on a routine after
which the provider no longer fires what that record keeps -- libuv's
`uv_timer_stop(uv_timer_t *)`. The call site takes the record's address before
the call and drops every closure kept there after it, exactly as a consumed
handle's are; the named parameter must be a record the routine is lent by
address (a handle's kept closures already go with its destroy). A provider that
fires the stored pointer anyway -- as `uv_timer_again` would -- finds nothing and
is refused, naming the routine that installed it. `"releases_kept"` is written
into the manifest only when declared. `uv_close(uv_handle_t *, close_cb)`, the
fuller libuv release through the *base* record, still cannot take a `uv_timer_t`;
the timer's own stop is the release until a derived record can be passed as its
base. Guards: `examples/v4_c_callback_record_keeper` (now stopping its timer),
`fail_v4_c_callback_record_released` (a fire after the release ends the run with
the refusal; with `releases_kept` removed the same program fires twice and
succeeds), `release_of_what_a_record_keeps` / `release_of_what_a_scalar_keeps` in
`v4_c_shapes.rs`, and the manifest round trip in `fol-abi`. The libuv probe
stops its timer with it.


## 2.1a Measured again, after the callback slices

`tools/c-coverage/bind-each.sh` binds one routine at a time with an overlay
generated from its declaration -- domains, producers, borrows, callbacks with
their context or keeper or setter, and the text positions inside each
callback's signature -- so the count is what the boundary accepts, not what
one hand-written overlay happened to ask for.

| header | binds | of real routines | of which kept callbacks | with text |
|---|---|---|---|---|
| `sqlite3.h` | 258 | 272 | 38 | 6 |
| `lua.h` | 86 | 98 | 6 | 0 |
| `expat.h` | 57 | 65 | 26 | 22 |

What remains refused, across all three: several callbacks installed by one
routine (10: expat's paired start/end setters, SQLite's `create_function`
family); a function pointer returned or held in a struct (Lua's `atpanic`,
`gethook`, `getallocf`, `tocfunction`; SQLite's `sqlite3_vfs`; expat's
`XML_Memory_Handling_Suite`); a struct holding a pointer to an incomplete type
(`lua_Debug`, five routines); a self-referential struct (`XML_Content`);
variadics and `va_list` (three, refused by design); and one callback whose
context is not its first parameter (`sqlite3_trace_v2`).


## 2.1b A partial initializer for imported records

Records cross by address and a mutable pointer is an out-parameter (2.1a), but
a record with a field FOL has no literal for -- an opaque pointer, a char array
wider than any spelling -- could not be *built* to pass. FOL now lets an
imported record be constructed naming only the fields it can, defaulting the
rest: the value exists to be filled by the provider, so what FOL wrote first
does not matter. The relaxation is imported-record-only, detected by the type's
declaring symbol living in a mounted C-import scope; FOL's own records still
require every field. The backend fills the gap with `..Default::default()`,
which every emitted record impls.

This is the piece the out-parameter shape needed to be usable rather than only
bindable. One real target it does *not* yet reach is `lua_Debug`: GERC
content-hashes its Rust name because of the `typedef struct lua_Debug lua_Debug;`
self-reference, so the type is not nameable in source -- a projection gap on
GERC's side, not a FOL one. `examples/v4_c_out_record` proves the feature with a
clean-named struct whose private `tag` pointer FOL cannot spell.


## 2.2 Refusals that are correct and documented

As first measured: unions anywhere, bitfields, packed layouts, flexible-array
members, variadics, `long double`, self-referential structs by value, a struct
returned by value, nested and anonymous struct members, arrays as parameters or
fields, a function pointer inside a struct, and a callback whose context is
last. Several of these were later closed and now cross: a struct returned by
value (B18), arrays as fields (B20), a function pointer as an address token
inside a struct (B17), a callback whose context is last (B27), a tagged union
behind a pointer (B40), nested struct members, and aligned or non-narrowing
packed records (B62, B63). What is still refused is in the interop chapter's
"still refused" list.

## 2.3 What already works

Every integer and float width both directions and at both range edges,
`size_t`, `bool`, `char`, enums including explicit values, pointer-to-pointer,
`const char *`, a returned C string, pointer/length pairs, provider-allocated
buffers, structs **by value**, typedefs of complete structs and of scalars,
opaque handles through the bare-struct spelling, inline context-first
callbacks, status/out-parameter error mapping, and contained panics.

That is a real boundary. It is not the boundary a real header needs.

## 2.4 One more, found by the scan

`volatile int32_t` as a parameter fails in raw binding generation. FOL already
refuses volatile in its own projection with a clear reason; the GERC failure
arrives first and says less.

---

# 3. M17 — Lock the scan

Goal: the corpus becomes a test, so the boundary's shape is measured on every
run rather than assumed.

- [x] Move the 40-construct corpus into `test/v4_c_shapes.rs`, each with its
  verdict and, for a refusal, the phrase that must appear.
- [x] Assert **no panics** across the corpus.
- [x] Mark each blocker's row `Blocker`, so closing one fails the test
  until its row is updated. A gap that quietly starts working is a gap nobody
  documented. `the_blocker_count_is_what_the_gap_plan_records` pins the list.
- [x] For every `ok` row, prove it **mounts**, not just binds. This is what
  found B5, and it corrected B1: the by-value neighbour that made
  struct-by-pointer bind does *not* make it mount.
- [x] Prove the mounting rows are **callable**, not only mountable. Every
  `Binds` row belongs to exactly one of 14 families (`FAMILIES` in
  `test/v4_c_shapes.rs`); `every_binding_family_is_called` fails when a row has
  no family or a family has no call. `every_shape_family_that_binds_is_called`
  runs 33 rows (`CALLS`): each binds a row's header and overlay, builds a FOL
  program that calls it, and asserts the exact lines C computed. That includes
  `struct_returned_nested_unsorted`, a record returned by value whose fields
  are declared out of alphabetical order at both levels, and a status
  out-record whose failing call must not leak its writes. The control
  `a_call_that_prints_a_transposed_record_is_reported` shows the check fails on
  a transposed result. No call returned a wrong answer.

**STOP:** an `ok` row that no FOL program calls is not evidence.

---

# 4. M18 — The two FOL-side blockers

Goal: B3 and B4 close without touching a sibling.

- [x] **B3**: resolve type aliases before classifying a callback parameter.
  `resolve_alias` already exists and the scalar path already uses it;
  `callback_positions` did not. Both halves are resolved now -- a typedef'd
  function pointer *and* a typedef'd context -- and both have corpus rows.
- [x] **B4**: decide whether a **context-free callback** is supportable. It is,
  and the mechanism already supported it. It is not a small question: FOL's trampoline recovers the
  closure from a thread-local slot keyed by the call, and the context pointer
  is currently how a provider identifies the closure. A context-free callback
  can still use the thread-local slot — the context was never load-bearing for
  recovery, only for identity — so the mechanism may already support it.
  - If yes: a `callback_context = "none"` spelling, and the null-context check
    becomes a slot check alone.
  - If no: record why, and that `lua_CFunction`-shaped APIs need a C shim.
- [x] Refuse a typedef'd function pointer used as an **ordinary parameter**
  with the same message the inline form gets, so B3's fix does not turn one
  confusing refusal into two. Held by the corpus's `function_pointer_result`
  row, which is a typedef and still refused by name.
- [x] **B5**: declare text in the overlay and carry it as `AbiType::CString`.
  Found by M17's mount check, not by the gap scan, which only bound.

**STOP:** do not widen the callback contract to context-last. That was
measured, refused deliberately, and guessing a provider's context position is
the mistake the pairing exists to prevent.

---

# 5. M19 — The GERC-side blockers

Goal: B1 and B2 close, or FOL states exactly what it needs and from whom.

B1 and B2 fail before FOL's projection runs. §3.5 of `V4_CONTINUE.md` records
the last time a sibling limit blocked V4 and the pin was already at HEAD — the
same check is the first task here.

- [x] Re-measure the pin. Still at upstream HEAD on 2026-08-27; nothing to
  raise to. `V4_CONTINUE.md` §M15 found all three siblings at
  upstream HEAD on 2026-08-25; confirm that is still true before assuming a fix
  must be written.
- [x] Establish, in GERC's own source, **why** a pointee arrives `Opaque`.
  It is PARC, not GERC, and it is deliberate: `complete.rs:412` demotes a
  `RecordRef` behind a pointer to `OpaqueSufficient`. It is a closure-scope
  decision, so FOL can widen what it asks for -- which closed B1.
  Whether it is a projection-scope decision (only by-value uses materialise a
  definition) or a contract limit decides everything downstream.
- [x] If it is scope: find whether FOL can widen what it asks GERC to project.
  It can, and does: every complete supported record joins the selection.
  FOL controls the selection it hands the pipeline, and B1's own workaround —
  an unrelated by-value use — suggests the definition is reachable and simply
  not requested.
- [x] If it is a contract limit: write the sibling-side issue with the
  reproduction, and record B1/B2 as blocked in this plan the way §3.5 is.
  B1 was FOL's and is closed. B2 was GERC's and **is now fixed there**, along
  with three more defects it was hiding. Each was found by running, and each
  carries a test with a negative control:
  - **GERC `verify.rs`** — `TypePosition::AliasTarget`, applied at both the
    source-side and post-lowering alias walks. Fixing one leaves B2 live.
  - **PARC `contract/complete.rs`** — a `Partial` package refused every
    selection. Only reasons that reach the package block it now: one naming a
    declaration scopes to it, a `Recovery`-stage one scopes to what it
    destroyed, one a macro's own `support` carries scopes to that macro.
    `PARC-P0001` still blocks, which GERC's `certify_parc_rejections` asserts.
  - **PARC `preprocess/directive.rs`** — `collect_text` kept comment text, so
    `#include <stdarg.h> /* why */` asked for a file by that whole name. This
    alone blocked `sqlite3.h`, whose line 35 is spelled exactly that way.
  - **PARC `extract/types.rs`** — `apply_derived` applied a declarator's
    pointers *after* wrapping in `Function`, so `T *(*f)(int)` modelled as a
    pointer to a function returning `T`. Plain function declarations go
    through `function_parts`, which was always right, so only function
    pointers were affected and nothing caught it.
  - **PARC `scan/traced.rs`** — a macro using `#`/`##` was `ForcesRejected`.
    It now carries `SupportStatus::Unsupported`, as a redefined macro already
    carried `Partial`. This is what unblocked `lua.h`.

  FOL-side, two of its own: the selection named *every* complete record in the
  package rather than the ones `retain` proves reachable (which refused
  `sqlite3.h` over a `volatile void **` in `sqlite3_vfs` for a caller wanting
  a version number), and blocker reporting rendered only `PackageIncomplete`,
  so a precise blocker printed "2 blocker(s)" and named none.
- [x] Fix FOL's message either way. *"'S' is incomplete"* is false when the
  header defines `S`. It no longer arises for a defined struct; the one case
  that still reports it is a genuinely incomplete one. It should say FOL received an opaque view and name the
  by-value workaround, so a reader is not hunting a definition that exists.

**STOP:** do not add a by-value decoy declaration to make B1 pass. It works,
and shipping a workaround as a fix would put a lie in the examples.

---

# 5b. Found while proving B1: inbound records were transposed

Proving B1 meant *calling* the routine, not mounting it — and the call returned
the wrong answer. `struct Point { int32_t zulu; int32_t alpha; }` passed from
FOL to C arrived with its fields **swapped**. Silently: no diagnostic, a wrong
number, and a program that runs.

The adapter's parameter list was built in the provider's declaration order
while the call site emitted from FOL's own lowered record, whose fields are
sorted by name. The two disagreed for every struct whose declaration order was
not already alphabetical.

**This was not new.** It shipped with M10's inbound records and had been live
ever since. The test that covers that feature used `struct point { int x; int
y; }` and multiplied the fields — alphabetical already, and a product that
cannot see a swap. It could not have caught this.

Fixed by sorting the adapter's parameter list by field name, so both sides
agree; the provider's own field order is untouched, because the struct is
rebuilt by name. The fixture is now `zulu, alpha` computing `zulu * 100 +
alpha`, which fails if either the order or the arithmetic is wrong.

---

# 6. M20 — Bind something real

Goal: the boundary is proven by a header FOL did not write.

Nothing above is evidence until a third-party header binds. Each candidate is
chosen for what it exercises, in increasing order of demand:

- [x] **zlib** — *done, with its own header and the system's `libz.a`.*
  `crc32` and `adler32` of `"hello"` come back 907060870 and 103547413, the
  published constants, through the pointer/length pairing. Two findings:

  **A real header needs a define, and the failure was a count.** PARC refuses
  `#if (UINT_MAX == 0xffffffffUL)` in `zconf.h` — unsigned semantics in a
  preprocessor conditional are outside its certified subset — and it cascades:
  `Z_U4` never gets defined, later declarations lose a typedef, and three
  misparse as K&R declarators *hundreds of lines away*. All of that arrived as
  **"selected source closure has 1 blocker(s)"**, against 96,000 lines. FOL had
  `blockers()` and discarded it. Each diagnostic is now printed with the header
  line it came from, which is the only reason this milestone made progress.
  `defines = {"Z_SOLO"}` used to skip the block; PARC evaluates the conditional
  now (B11), so zlib binds as it ships.

  **`compress`/`uncompress` still cannot cross.** Their `uLongf *destLen` is an
  in/out length pointer — capacity in, actual out — and the buffer pairing
  names a length *parameter*, not a pointer to one. A new shape, recorded here
  rather than guessed at.
- [x] **SQLite** — *attempted with the real header and `libsqlite3.a`, and
  **blocked before B2 is even reached**.* `sqlite3.h` declares three `va_list`
  routines (`sqlite3_vmprintf`, `sqlite3_vsnprintf`, `sqlite3_str_vappendf`).
  FOL selects none of them, and the header is refused anyway:

  - Without a system include root, `<stdarg.h>` is not found, `va_list` is
    undefined, and those three misparse as K&R declarators.
  - With one, `stdarg.h` is read -- `system0/stdarg.h` -- and PARC refuses
    `__builtin_va_list` as an unresolved typedef, a compiler builtin it does
    not model.

  There is no define that removes those declarations, so **a header is refused
  for declarations FOL never selects**. B2 sits behind this and was never
  reached.

  Getting this far needed a FOL bug fixed. `--system-include-root` was offered
  by the CLI and could not work: the scan built exactly one path-mapping rule,
  for the package, so any file PARC opened outside it had no logical identity
  and the scan died with *"path is outside every configured mapping root"*.
  Every real header that includes a system header hit it. One rule per declared
  root now, held by `a_system_include_root_is_reachable`.

  The unit test that should have caught this was green *because of* the bug.
  `accepts_system_include_root_outside_the_package` asserted the scan
  **failed** -- with any error other than `IncludeRootOutsidePackage` -- and the
  failure it was observing was the missing mapping rule. Its own name said
  "accepts". It now asserts the scan succeeds.
- [x] **Lua** — *blocked by the same two things, checked rather than assumed.*
  `lua.h:212` declares `lua_pushvfstring(..., va_list)`, so it fails exactly as
  SQLite does, and `lua.h:54` is `typedef struct lua_State lua_State`, which is
  B2. B4 being closed means `lua_CFunction`'s shape is no longer the obstacle --
  worth saying, because it was the original reason to doubt Lua was reachable.
- [x] Each candidate lands as an example that **builds, links, and runs**, with
  the library vendored or its absence a skip that `FOL_H7_REQUIRED=1` makes
  fatal. zlib does: `examples/v4_c_zlib`, the system's own `libz.a` located
  rather than checked in, `make test-v4-c-zlib` inside `make verify`.

**STOP:** this milestone does not close on a header that binds. It closes on a
program that calls the library and produces a result C agrees with. *zlib
met that first; SQLite and Lua were blocked at the time and met it later, in
their own lanes (`make test-v4-c-sqlite`, `make test-v4-c-lua`).*

## What M20 established

**One real library works.** zlib's own header, the system's own archive, and
answers matching the published constants — 907060870 and 103547413 for
`"hello"`. The completion rule, met once.

**Two do not, and for one reason rather than many.** PARC rejects a *whole
header* for constructs in declarations FOL never selects. zlib escaped through
`Z_SOLO`, and no longer needs even that; SQLite and Lua have no equivalent,
because what they use is `va_list`, which nearly every non-trivial C library
has somewhere.

Three sibling-side limits blocked real headers, and they compounded — any one
refused a header entirely:

| Limit | Seen in | State |
|---|---|---|
| `__builtin_va_list` unmodelled | SQLite, Lua | moot — recovery scopes to the declaration it destroyed; `sqlite3.h` binds |
| conditional outside the exact subset (`PARC-E2113`) | zlib's `zconf.h`, glibc's `bits/wchar.h`, Lua's `luaconf.h` | **closed** in PARC (B11) |
| alias to an opaque record (B2) | SQLite, Lua | fixed in GERC |

**The highest-value change is not in FOL.** It is for a declaration PARC cannot
model to poison only itself. FOL already treats an *unselected unsupported
declaration* that way and has a test for it
(`an_unselected_unsupported_declaration_does_not_break_the_build`); what does
not extend that far is a construct the scan rejects at parse time.

This prediction held, and it was the change that mattered most: `into_complete`
now scopes a `Partial` package's reasons by how far each reaches, and a macro
using `#`/`##` marks the *macro* unsupported instead of rejecting the package.
`va_list` never had to be modelled — FOL never selects those routines, so the
recovery that destroys them is scoped to exactly them, and `sqlite3.h` binds.

**E2113 was closed later, in PARC, as B11** (unsigned `#if` arithmetic; see the
B11 row and its section). At the time this paragraph was first written it was
still a package-scoped `Preprocess` diagnostic.

---

# 7. Order, and what "done" means

M17 first — it costs little and every later claim leans on it. Then M18, which
needs no one else. M19 in parallel, because its first task is a question to
another repository and the answer sets the schedule. M20 last, and it is the
only milestone whose completion means anything to a user.

**The C ABI is done when a program written against a real C library's real
header compiles, runs, and agrees with a C program doing the same thing.** Not
when the lanes are green — they already are.
