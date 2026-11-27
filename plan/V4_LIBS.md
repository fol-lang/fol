# Binding real C libraries

## What this plan is for

`V4_GAPS.md` measured the boundary against 46 constructs drawn from ordinary C.
This one measures it against *libraries*, because a library is a cohort of
constructs that must all work at once: zlib needed six things and got them, and
SQLite needed nine and now has seven.

The ordering rule is **not** "famous first". It is: close the gap that unlocks
the most libraries, then bind the library that proves it. A library is only
listed once something in it is reachable.

## Where the boundary is now

Proven end to end against the system's own library, and regression-tested by a
lane in `make verify` (status as of the V4 close-out, 2026-11-26):

| Library | Lane | What runs |
|---|---|---|
| zlib | `make test-v4-c-zlib` | CRC-32 and Adler-32 of `"hello"` against published constants |
| SQLite | `make test-v4-c-sqlite` | open, prepare, `SELECT 6*7` read back as 42, close; the failure path |
| Lua | `make test-v4-c-lua` | a FOL routine registered and called from Lua (`twice(21)`) |
| expat | `make test-v4-c-expat` | a parser handle with start and end handlers over a document |
| jansson | `make test-v4-c-jansson` | a dynamically linked provider |
| glibc libm | `make test-v4-c-math` | `<math.h>` through the dynamic provider |

The ten further libraries in `V4_GAPS.md`'s campaign each ran once, through
harnesses outside the repository, and are **not** regression-tested
(`V4_CLOSE.md` CL-D2).

The gaps below are the plan as first written. G1 through G4 have since closed
(`V4_GAPS.md` B10 and the two-domain prepare, the callback rounds, and the
`T **` out-parameters); `system_headers = "host"` now gives the build graph the
switch the "no equivalent" note below asked for (`fol-interop/src/pipeline.rs`).
G5 (the pointer + out-length result convention, libarchive or libxml2) and G6
(variadics, including curl's `curl_easy_setopt`) were never done, and remain
open beyond V4.

## Two traps that are not gaps

Both were hit while measuring, and both will be hit again on every library.

**A macro is not a declaration.** FOL binds what the header *declares*, and a
great deal of a C API is spelled as macros: `luaL_dostring`, `lua_tostring`,
`lua_pcall` are all `#define`s over `luaL_loadstring`, `lua_tolstring`, and
`lua_pcallk`. Binding a library means finding the function under the macro, and
the overlay must name that. This is not something to fix -- it is something to
know before estimating any library.

**A header's includes decide whether it can be read at all.** `lua.h` includes
only `<stdarg.h>` and `<stddef.h>` and binds today; `lauxlib.h` includes
`<stdio.h>` and cannot be read at all, so `luaL_newstate` is out of reach while
`lua_close` beside it is fine.

## The gaps, ordered by how many libraries each unlocks

Each row is measured, not guessed: the corpus row that fails is named.

### G0 — the target compiler's predefined macros (PARC, sibling-side)

**The symptom** is that a header including `<stdio.h>` cannot be read at all,
whatever it declares. That is the whole of `lauxlib.h`, and every library that
hands around a `FILE *`: libpng, libtiff, bzip2, krb5, libarchive, and zlib's
`gz*` half.

**The wrong fix**, considered and rejected: ship a builtin `stdio.h`. PARC
already intercepts `stdint.h`, `stddef.h`, `stdbool.h`, `limits.h`, and
`stdarg.h`, so one more looks like the same move. It is not, and the C standard
draws the line for us.

Those five are *freestanding* headers -- the set a conforming compiler provides
itself. GCC ships exactly them (`float.h iso646.h limits.h stdalign.h stdarg.h
stdbool.h stddef.h stdint.h stdnoreturn.h`) and ships **no** `stdio.h`; that
belongs to glibc. So PARC intercepting them is not a libc fork, it is PARC
acting as the compiler, which is what it is. `stdio.h` is *hosted* -- the C
library's, not the compiler's -- and PARC is not a libc.

(`sys/types.h` and `unistd.h` are already over that line. Pre-existing drift,
not a licence for more.)

Nobody in this space hand-writes minimal libc headers, and the two who solved
it went opposite ways: **bindgen** ships none and leans entirely on libclang
finding the real ones; **Zig** went hermetic properly, vendoring ~130 MiB of
*real* headers across 97 libcs. A hand-written fake is a third option because
it is a fork of libc's interface with no upstream, no version, and nothing
testing it against the real thing -- inside a tool whose whole value is being
exact about the ABI.

The slippery slope is concrete rather than theoretical. An opaque `FILE` is
exact only while every use is `FILE *` (measured: it is, across every sampled
header -- the one apparent by-value use in `pngconf.h` is a comment). The day
someone wants `fopen` the real signature is needed, then `fread`'s `size_t`,
then `stdlib.h` for `malloc`. Each step defensible; the sum unversioned.

**Status: done, and it revealed the next gap.** `--host-system-headers` asks
the compiler for its roots and predefines and expands them into explicit inputs;
a header including the host's real `<stdio.h>` binds, where before it reported
as declaring nothing. It needed one PARC change beyond the predefines: an
unsupported *declaration* rejected the whole package, so `stdarg.h`'s
`__gnuc_va_list` alone made every header reaching it unreadable. A diagnostic
that names a declaration now scopes to it -- enforced centrally so a new
emission site cannot reopen it.

Modelling `va_list` as `void *` was considered and refused: it would silently
accept `vfprintf` and let FOL call it with a bogus argument. Refusing the
declaration is correct; rejecting the file was the bug.

**`#include_next` is done too, and `lauxlib.h` binds.** PARC resolves it by
resuming the search after the root the including file came from, which is how
GCC's `stdint.h` reaches glibc's instead of itself. A builtin never satisfies
one -- resuming must not land back on the header PARC supplies -- and a file
that came from no configured root falls back to an ordinary include, as GCC
does. `luaL_newstate` now binds, so a `lua_State` can be *created* rather than
only described.

Two frictions found while proving it, neither a compiler limit:

- **Nix symlinks headers across store paths.** glibc's `include/linux` resolves
  into a separate `linux-headers` output, and PARC canonicalizes before mapping
  (deliberately: a link escaping every root is refused rather than recorded by
  its lexical spelling). The scan names the exact path to declare, and adding
  it as one more `--system-include-root` is the whole fix.
- **The build graph has no equivalent switch.** `BuildCImportRequest` already
  carries `system_include_roots` and `defines`, but a `build.fol` would have to
  spell out nine roots and four hundred defines by hand. `tool bind c` has
  `--host-system-headers`; the graph needs the same, and until it does Lua
  binds from the CLI but cannot be a landed example.

`FILE *` specifically now reaches a *deeper* wall, in LINC's layout probe on
glibc's `_IO_FILE`. That is progress: the failures are about layout rather than
parsing.

**The original diagnosis, kept because it is what made the fix findable.** Real
system roots fail for a reason that has nothing to do
with which headers are missing: gcc's `stdint-gcc.h` is written against GCC's
*predefined macros* -- `__INT8_TYPE__`, `__SIZE_TYPE__`, `__INTPTR_TYPE__` --
and PARC's preprocessor defines none of them, so every typedef in it fails and
the declarations that depend on them vanish. `gcc -dM -E - </dev/null` prints
all 400 of them, machine-readable, in one call. Seeding a scan with the target
compiler's predefines is what clang does implicitly and what every real binding
tool therefore gets for free.

That fixes the whole class -- `stdio.h`, `stdlib.h`, `string.h`, `time.h`,
`errno.h` -- rather than one header at a time, and it needs no invented
declarations at all.

It costs hermeticity, which is why PARC has builtins in the first place. That
cost is already modelled: PARC has an external-preprocessor mode and records
`PARC-P0001` when provenance is not exact, and `into_complete` now scopes that
reason correctly. The decision to take is whether reading the host's real
headers is acceptable for an import, or whether hermeticity must be preserved
-- in which case the only honest route is Zig's, vendoring real headers per
target, which is a far larger decision than "add a typedef".

**A local escape hatch already exists** and needs no PARC change: a package can
put a shim in its own `--include-root`. That keeps the fake explicit, local,
and owned by whoever knows the library.

### G1 — a returned `const char *` (`returned_c_string`)

**Unlocks the most.** Nearly every C library reports its errors this way.

- SQLite: `sqlite3_errmsg`, `sqlite3_column_text`, `sqlite3_libversion`
- Lua: `lua_tostring`, `luaL_checkstring`
- libgit2: `git_error_last`->message
- libcurl: `curl_easy_strerror`, `curl_version`
- libxml2, ncurses, libarchive: all of them

The inbound direction already exists (`string = [...]` makes a parameter a
borrowed `str`). What is missing is the result direction, and the reason it is
harder is ownership: a returned `char *` may be static (`sqlite3_libversion`),
owned by the callee and valid until the next call (`sqlite3_errmsg`), or
owned by the caller (`curl_easy_escape`, which needs `curl_free`). Those are
three different contracts and C spells them identically.

The overlay already has the vocabulary for the third — an owned-buffer domain
with a destroy. G1 is the first two, which need a declared lifetime rather than
a declared destroy.

### G2 — more than one handle domain per routine

Today `handle` is a single `HandleUse`. A routine that borrows one handle and
produces another cannot be spelled.

- SQLite: `sqlite3_prepare_v2` (borrows `sqlite3`, produces `sqlite3_stmt`) —
  this is the whole query path; without it SQLite opens but does not run SQL
- libgit2: `git_commit_lookup(&out, repo, id)` — the shape of the entire API
- OpenSSL: `EVP_DigestInit_ex(ctx, md, engine)`

This is the difference between "opens a database" and "uses a database".

### G3 — an opaque handle inside a callback signature (B6, the corpus blocker)

- Lua: `lua_pushcfunction`, whose callback takes `lua_State *` — the entire
  extension model
- SQLite: `sqlite3_exec`'s row callback
- libuv: every callback takes its handle back

### G4 — `T **` for something that is not a handle

`sqlite3 **` now works because the domain says what the pointee is. `char **`
and `struct foo **` do not.

- SQLite: `sqlite3_exec`'s `char **errmsg`
- libgit2: `git_strarray`
- POSIX: `getline`, and `argv` itself

### G5 — the pointer + out-length result convention

- libarchive, libxml2's `xmlDocDumpMemory`, OpenSSL's `i2d_*`

### G6 — variadics

`curl_easy_setopt` is variadic, and it is how every option on an easy handle is
set. Variadics are **deliberately refused** and that is not being reconsidered;
libcurl needs a different answer (a generated per-option shim in C, compiled as
part of the package) rather than a change to the boundary.

## The order, and the library that proves each step

0. **G0** → **Lua** reaches `luaL_newstate`, so a `lua_State` is created rather
   than only described -- which is what makes Lua a live library instead of a
   bound header. The proof is not "stdio parses": it is that a scan seeded with
   the target compiler's predefines reads `<stdio.h>`, `<stdlib.h>`, and
   `<string.h>` from the *host's own* glibc, and that the layouts it measures
   match a C control program compiled by that same compiler. Anything less and
   the hermeticity was traded for nothing.
1. **G1** → **Lua** runs an expression: `luaL_loadstring` + `lua_pcallk` +
   `lua_tolstring`, so a FOL program evaluates Lua and reads the answer as
   `str`. (Not `luaL_dostring`/`lua_tostring` -- those are macros.)
2. **G2** → finish **SQLite**: create a table, insert a row, read it back.
   This is the headline: a real database, driven from FOL.
3. **G3** → **Lua** again, registering a FOL routine as a Lua function.
4. **G4** → **libgit2**, whose whole API is `(&out, ...)`.
5. **G5** → **libarchive** or **libxml2**.

Each step lands as an example plus a test in the shape of `test/v4_c_zlib.rs`:
the header vendored, the archive located, and an answer that is published or
otherwise independent of FOL's opinion of itself.

## Rules carried over

- A library counts as bound when a FOL program **runs** and agrees with an
  independent answer. Binding a manifest is not the bar; `BindsButUnusable`
  exists in the corpus precisely because it looked like the bar once.
- Every claim here is measured. A row moves only when the corpus row moves.
- No library gets a special case in the compiler. If SQLite needs something,
  the boundary gains it in general terms or SQLite waits.
