# C Libraries from FOL

A FOL package can build a shared or static library that C, C++ or any language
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

<!-- fol: fragment -->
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
