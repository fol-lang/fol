# C Libraries from FOL

A FOL package can build a shared or static library that C or any language
with a C interface uses. The build writes the library, a header, a list of its
symbols and a manifest of its interface.

## The `abi` folder

The routines for C live in a folder of their own, next to the library that FOL
programs use:

```text
libfoo/
├── build.fol
├── src/lib.fol    the library as FOL programs use it
├── abi/lib.fol    the routines that C calls
└── test/main.fol
```

`abi/lib.fol` imports the library and offers what makes sense in C. A shared
library is built from it:

```fol
var lib = graph.add_shared_lib({
    name = "foo", root = "abi/lib.fol", fol_model = "memo",
});
lib.set_abi_version({ major = 1, minor = 0 });
lib.add_abi_handles({
    Counter = { type = "Counter", destroy = "counter_free" },
});
lib.export_abi_module({ prefix = "foo_" });
graph.install(lib);
```

`export_abi_module` offers every `[exp]` routine of the folder. The symbol is the
prefix, the folders below `abi`, and the name of the routine: `counter_new` in
`abi/lib.fol` becomes `foo_counter_new`, and `length` in `abi/text/lib.fol`
becomes `foo_text_length`. What the folder imports stays out.

| Field | Meaning |
|---|---|
| `prefix` | what every symbol starts with |
| `module` | a folder below the root to offer instead of the whole |
| `exclude` | routines to leave out, by name or path |

A single `add_abi_export({ routine = "...", symbol = "..." })` gives one routine
another symbol, and works without `export_abi_module` as well.

Every `[exp]` routine there must have a C form. `fol code check` and the editor
mark one that has none, as well as generic routines and methods.

## Handles

`add_abi_handles` names the FOL types that C holds without seeing what is in
them: a whole module offered to C, with a `fol_<domain>_t *` for each type. The
signature of a routine says what happens to the handle:

| In FOL | For C |
|---|---|
| returns `Counter` | makes a handle, which the caller releases |
| takes `Counter[bor]` | borrows it for the call |
| takes `Counter[mut, bor]` | borrows it alone, to change it |
| takes `Counter` | releases it |

One routine can take several handles, of one or of several types, and release
one while it changes another. `destroy` names the routine that releases a handle.
A null handle, a released one, one of another type and one that a running call
still borrows are refused with `FOL_STATUS_INVALID_ARGUMENT`, and a refused call
releases nothing.

## Values

| In FOL | In C |
|---|---|
| `i8` to `u64`, `flt`, `f32`, `bol`, `chr` | the number of the same width |
| a record | a `struct` with the fields in the same order |
| `arr[T, N]` in a record | `T name[N]` |
| an `ent` with written tags | a tag and a `union` |
| `name: str` | `fol_str_view_t`: an address and a length, or `const char *` |
| `data[bor]: vec[T]` | `fol_slice_T_t`: a borrowed list, read in C's own memory |
| `data[mut, bor]: vec[T]` | `fol_slice_mut_T_t`: the same, changed when the call succeeds |
| `value[bor]: T` | `const T *`: a borrowed value, by address |
| `value[mut, bor]: T` | `T *`: the same, and C sees what the routine changed |
| `opt[T]` | `fol_opt_T_t`: a flag `has_value` and a `value` |
| returns `str` or `vec[T]` | `fol_owned_str_t` or `fol_owned_T_t`, which the caller gives back |

The elements of a list are numbers, flags, characters, or records of those.
Addresses that are null or not aligned, lengths that cannot be, flags other than
0 and 1 and text that is not UTF-8 are refused with
`FOL_STATUS_INVALID_ARGUMENT` before the routine runs. A routine must leave a
list that it borrows with `[mut, bor]` as long as it was; one that does not ends
with `FOL_STATUS_PANIC`, and C's elements stay as they were.

### Values by address

A record, an `ent` or a number that a routine borrows is an address in C. One that
the routine may change holds only numbers, flags, characters, or records of those:

<!-- fol: fragment -->
```fol
fun[exp] distance(from[bor]: Body, to[bor]: Body): f64 = { ... };
pro[exp] advance(body[mut, bor]: Body, time: f64): non = { ... };
```

```c
fol_status_t foo_distance(const fol_body_t *from, const fol_body_t *to, double *out_result);
fol_status_t foo_advance(fol_body_t *body, double time);
```

The routine works on a copy. C's own value changes when the call ends with
`FOL_STATUS_OK` or `FOL_STATUS_REPORT`, and stays as it was after a panic.

### Values that may be missing

`opt[T]` is a `struct` with the flag `has_value` and the `value`, which counts
only when the flag is 1. It crosses both ways, and a returned `opt[str]` or
`opt[vec[T]]` gives its `value` back like any other. A routine that returns an
optional handle, such as `opt[Reader]`, gives C a null address when there is none.

### What the library allocates

Text and lists that a routine returns lie in a block of the library's. The header
declares one routine for each kind that gives it back, such as `foo_free_str` and
`foo_free_u8`. Text has a zero behind it, so `ptr` works as a C string when the
text has no zero inside. A second release, and an address that is not the
library's, are refused.

### Buffers of the caller

With `buffer_mode = "caller"` a routine writes into memory that C brings:

```fol
lib.add_abi_export({
    routine = "to_hex", symbol = "foo_to_hex", buffer_mode = "caller",
});
```

```c
fol_status_t foo_to_hex(fol_slice_u8_t data,
    uint8_t *out_buffer, size_t out_capacity, size_t *out_length);
```

`out_length` always tells how many elements there are. When they do not fit, the
status is `FOL_STATUS_BUFFER_TOO_SMALL` and nothing is written, so a capacity of 0
asks for the length. The routine itself still makes its text or list first.

### Plain C strings

`c_string` names the text parameters that are a `const char *` with a zero at the
end. A null address and text that is not UTF-8 are refused.

```fol
lib.add_abi_export({ routine = "greet", symbol = "foo_greet", c_string = { "name" } });
```

```c
fol_status_t foo_greet(const char *name, fol_owned_str_t *out_result);
```

### Constants

`add_abi_const` puts a constant into the header as a `#define`, which C can also
use in an `#if`:

```fol
lib.add_abi_const({ constant = "LIMIT", symbol = "FOO_LIMIT" });
```

```c
#define FOO_LIMIT INT32_C(40)
```

It takes a number, a flag, a character or text. The ABI description records the
value. A new value is a compatible change; another type or a missing constant
breaks the ABI.

## Fixed C signatures

A plugin host, or any other C program that calls into a library, may have fixed
the signature already. With `style = "direct"` the C function returns the result
itself: a C function that returns its result, for a host that fixed the signature.

```fol
lib.add_abi_export({
    routine = "init", symbol = "host_plugin_init", style = "direct",
});
```

```c
int32_t host_plugin_init(const fol_config_t *config);
```

`export_abi_module` takes `style` too, for all its routines. A direct export has
no status, which sets three limits:

- The routine cannot report an error, and `buffer_mode = "caller"` is not for it.
- A panic, and an argument that the routine cannot take, end the process with a
  message. Neither unwinds through the C code of the host.
- Changing the style of a routine breaks the ABI.

## What is installed

| File | For |
|---|---|
| `include/<name>.h` | the C compiler |
| `lib/lib<name>.a` or `lib/lib<name>.so` | the linker |
| `lib/pkgconfig/<name>.pc` | `pkg-config`, and every build tool that asks it |
| `share/fol/abi/<name>.folabi.json` | the tools that compare interfaces |
| `share/fol/abi/<name>.symbols` | the list of exported symbols |

FOL can build these libraries for C:

| OS | Architecture | Static | Shared |
|---|---|---|---|
| Linux | x86-64 | `.a` | `.so` |
| Linux | ARM64 | `.a` | `.so` |
| Linux | RISC-V 64 | `.a` | `.so` |
| Windows | x86-64 | no | [`.dll` and `.lib`](#libraries-for-windows-x86-64) |
| WASI, or a web page | WebAssembly (`wasm32`, `wasm64`) | no | no |

A `.so` is linked with a C compiler for its architecture and libc. The other
files need none. There are no libraries for macOS, nor for Windows on ARM64. For
a board without an OS, see
[static libraries for Cortex-M](../055_build/200_graph_api.md#graphadd_static_lib).

WebAssembly has no libraries for C. A program for it offers routines
[to JavaScript](../055_build/700_cross_compilation.md#calling-routines-from-javascript)
instead.

On Linux a shared library with an ABI version is installed as
`lib<name>.so.<major>.<minor>`. The names `lib<name>.so.<major>`, which programs
load, and `lib<name>.so`, which the linker looks for, lead to it. A program that
was built against version 1.0 so runs with 1.4 and never loads 2.0 by mistake.

The paths in the `.pc` file follow the file, so the directory can move:

```sh
export PKG_CONFIG_PATH=$PWD/.fol/install/lib/pkgconfig
cc main.c $(pkg-config --cflags --libs foo) -o main
```

A FOL program finds the library the same way, with `graph.pkg_config("foo")`.
One C program can include the headers of several FOL libraries. Their exported
records need different names, since each becomes a C type `fol_<name>_t`.

### Libraries for Windows (x86-64)

```bash
fol code build --target x86_64-windows-gnu
```

On x86-64, the one architecture of Windows that FOL builds for, `add_shared_lib`
makes these files in place of the `.so`, without a C compiler:

| File | For |
|---|---|
| `bin/<name>.dll` | the program, which finds it in its own directory |
| `lib/<name>.lib` | the linker |

The C side stays the same, and one source runs on both systems:

```sh
x86_64-w64-mingw32-gcc main.c -I include lib/foo.lib -o bin/main.exe
```

- Only shared libraries are built for Windows. A static one is refused. If a
  package has both and installs neither, the shared one is built.
- A program that has loaded the library keeps it until it ends.
- The first call from a thread takes all the memory of its stack but the last
  64 KiB, since FOL routines may need any of it. That is 1 MiB by default.
- The libraries are tested with MinGW and Wine, and not yet on Windows.

## ABI versioning

A library that other people link needs to say when its surface changed, and to
distinguish that from having been rebuilt. An exporting artifact declares a
version beside its exports:

```fol
lib.set_abi_version({ major = 1, minor = 0 });
lib.add_abi_export({ routine = "add_i32", symbol = "fol_slice_add_i32" });
```

The installed manifest carries **two** fingerprints, and the split is the whole
point. The *interface* fingerprint covers what a caller can see: symbols,
types, layouts, error contracts, ownership. The *build* fingerprint covers how
the surface was produced — compiler, component revisions, link inputs. A new
compiler moves the build fingerprint and leaves the interface fingerprint
alone, so a toolchain upgrade does not read as an ABI event.

`fol tool abi check --baseline <MANIFEST> --candidate <MANIFEST>` compares a
checked-in baseline against a freshly built manifest and reports one of four
verdicts:

| Verdict | Meaning |
|---|---|
| unchanged | the interface is identical; if the build fingerprint moved, it says so |
| compatible | symbols were added and nothing existing changed |
| breaking | an existing symbol, type, layout, or contract changed |
| target mismatch | the two manifests describe different targets |

A break is accepted only with `--allow-breaking`, which says *this break is
intended* and belongs in the command that ran rather than in a file someone
edited. A target mismatch is never accepted by that flag: nothing about the
source changed, so treating it as an intended break would send a reader looking
for a change that is not there.

Both commands read written manifests and nothing else — no package root, no
compilation — because an installed prefix and an extracted release archive are
exactly where a consumer needs to ask what a library's C surface is, and
neither has a source tree. Reading recomputes both recorded fingerprints, so a
hand-edited manifest is refused rather than compared.

`fol tool abi package --prefix <DIR> --out <ARCHIVE>` turns an installed prefix
into a release archive carrying the headers, libraries, manifests, a
`CHECKSUMS.sha256` any consumer can verify with `sha256sum -c`, a `PROVENANCE`
record, and an `SBOM` naming the pinned components that measured the layouts.
It refuses a prefix containing assembly or object files, the intermediate files
of a build, rather than leaving them out.
