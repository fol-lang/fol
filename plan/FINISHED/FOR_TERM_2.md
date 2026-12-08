# FOR_TERM_2 — Hierarchical `build.fol`, Concise C-Import Contracts & Term Follow-Ups

> **Status: draft plan (starting from `fol v0.3.11`, motivated by `/home/bresilla/data/code/tools/term/build.fol` reaching 825 LOC across 13 `add_c_import` declarations).**

---

## 1. Motivation

Real-world native FOL applications (such as `term`, which binds `zlib`, `libturbojpeg`, `xkbcommon`, `freetype2`, `fontconfig`, `harfbuzz`, `libdrm`, `libseat`, `libudev`, `gbm`, `egl`, and `glesv2`) quickly outgrow a single flat `build.fol`:

- Out of 825 lines in `term/build.fol`, **~805 lines** are inline `app.add_c_import({ ... })` binding declarations and only ~20 lines are actual project build logic (`meta`, `add_dep`, `add_exe`, `install`, `add_test`).
- Currently `BuildBodyExecutor::from_file` (`lang/execution/fol-build/src/executor/core.rs:68-148`) parses only the single root `build.fol` file:
  - It ignores `use ...: loc` imports, so build logic cannot be split into a `build/` module hierarchy (e.g. `build/codecs.fol`, `build/fonts.fol`, `build/drm.fol`, `build/gl.fol`).
  - `reject_unresolved_type` (`lang/execution/fol-build/src/executor/core.rs:29-46`) rejects every named type annotation other than `str`, so helper routines cannot spell build handle parameter types (`Build`, `Graph`, `Artifact`, `PkgConfig`, etc.).
- Inside `resolve_c_import_overlay` (`lang/execution/fol-build/src/executor/handle_methods.rs:326-708`), every routine bound to a handle domain repeats `{ handle = "...", handle_role = "borrows" }` or `{ handle = "...", handle_role = "produces", nullable_result = true }` line by line.
- Every project needing common system libraries (`zlib`, `freetype2`, `harfbuzz`, `fontconfig`, `xkbcommon`, `libdrm`, `gbm`, `egl`, `glesv2`) currently has to copy-paste those binding blocks instead of importing a reusable binding package.

---

## 2. Milestones

### M1 (P0) — Hierarchical `build.fol` Modules (`use ...: loc` + Build Handle Parameter Types)

#### Goal
Let a package organize its build program into a clean directory hierarchy under `build/` (or any local path relative to `build.fol`), shrinking `term/build.fol` from 825 lines to ~30 lines:

```fol
use codecs: loc = { "build/codecs" };
use fonts:  loc = { "build/fonts" };
use input:  loc = { "build/input" };
use drm:    loc = { "build/drm" };
use gl:     loc = { "build/gl" };

pro[] build(): non = {
    var build = .build();
    build.meta({ name = "term", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "term",
        root = "src/main.fol",
        fol_model = "memo",
    });
    codecs::attach(graph, app);
    fonts::attach(graph, app);
    input::attach(graph, app);
    drm::attach(graph, app);
    gl::attach(graph, app);
    graph.install(app);
    graph.add_run(app);
    return;
};
```

#### Design
1. **Local module loading in `BuildBodyExecutor` (`lang/execution/fol-build/src/executor/core.rs`):**
   - Inspect `AstNode::UseDecl` items with `UsePathKind::Local` (`loc`) in `build.fol` (and recursively in imported build modules, with cycle detection and canonical path confinement inside `package_root`).
   - Support both single-file targets (`"build/gl"` -> `build/gl.fol` or `build/gl/lib.fol`) and directory modules (`"build/c"` loading `*.fol` under `build/c/`), matching standard FOL `loc` resolution rules.
   - Register imported routines under qualified names (`<alias>::<routine>`) in `BuildBodyExecutor` alongside top-level helpers, and dispatch `AstNode::QualifiedFunctionCall` in `exec_stmt` / `eval_expr` (`lang/execution/fol-build/src/executor/eval_expr.rs`).
   - Ensure helper modules can also declare `con` / `var` constants and call sibling helpers cleanly.
2. **Build handle types in helper signatures (`lang/execution/fol-build/src/executor/core.rs` + `semantic.rs`):**
   - Allow the built-in build handle type names (`Build`, `Graph`, `Artifact`, `Step`, `Dep`, `PkgConfig`, `Path`, `Option`) in `reject_unresolved_type` and validate runtime argument values against the declared handle kind on helper calls.
   - Keep rejecting unknown/arbitrary named types so typos in `build.fol` still fail fast.
3. **Staleness / hashing & editor awareness:**
   - Ensure build-file fingerprinting and `fol tool clean` / build-cache invalidation hash every loaded `build/` sub-file (not just root `build.fol`) so editing `build/gl.fol` triggers re-evaluation and C-binding manifest refresh.
   - Ensure `fol code check` / `fol-package` package discovery ignores `build/` helper files as ordinary source units (they belong to the build program, not the target binary's namespace).

#### Verification
- Unit tests in `fol-build` covering: `use ...: loc` single-file and nested module hierarchy, handle-typed helper params, cyclic import rejection, path-escape rejection (`../outside`), and qualified call execution.
- Frontend integration test verifying edits to a sub-file under `build/` refresh the evaluated graph and C-import overlay.
- Refactor `/home/bresilla/data/code/tools/term/build.fol` into `build/*.fol` and verify `fol code check` / `fol code build`.

---

### M2 (P1) — Concise Handle-Grouped C-Import Shorthand in `add_c_import`

#### Goal
Cut per-library C-import declaration boilerplate by ~40–50% without losing explicitness or ABI strictness.

#### Design (`lang/execution/fol-build/src/executor/handle_methods.rs`)
- Allow optional handle-level routine lists inside `handles = { ... }` that desugar cleanly into the existing `fol_abi::AnnotationOverlayBuilder` routine specs:
  - `borrows = { "fn_a", "fn_b", ... }` -> each routine defaults to `{ handle = "<Domain>", handle_role = "borrows" }`.
  - `produces = { "fn_c", ... }` -> `{ handle = "<Domain>", handle_role = "produces" }`.
  - `produces_nullable = { "fn_d", ... }` -> `{ handle = "<Domain>", handle_role = "produces", nullable_result = true }`.
  - `consumes = { "fn_e" }` -> `{ handle = "<Domain>", handle_role = "consumes" }`.
- Any routine also listed in `routines = { ... }` **merges** its extra attributes (`string`, `slice`, `writes`, `handle_borrows`, `pass_null`, `error`, etc.) onto the handle shorthand rather than colliding, while conflicting `handle` / `handle_role` declarations still produce an explicit diagnostic.
- Example (`gbm` goes from 29 lines to 11 lines):
  ```fol
  handles = {
      GbmDev = {
          record = "gbm_device",
          produces_nullable = { "gbm_create_device" },
          borrows = { "gbm_device_destroy" },
      },
      GbmBo = {
          record = "gbm_bo",
          produces_nullable = { "gbm_bo_create" },
          borrows = { "gbm_bo_destroy", "gbm_bo_get_fd", "gbm_bo_get_stride", "gbm_bo_get_modifier" },
      },
  },
  routines = {
      gbm_bo_create = { handle_borrows = { "gbm" } },
  },
  ```

#### Verification
- Unit tests in `fol-build` verifying identical `AnnotationOverlay` output between expanded and shorthand forms, merge behavior with `routines = { ... }`, and conflict diagnostics.

---

### M3 (P2) — Reusable C-Binding Packages (`-sys`-Style Exports)

#### Goal
Allow a FOL package (`loc` or `git`/`pkg`) to own and export a C-import contract (e.g., `fol-freetype`, `fol-glesv2`, `fol-drm`, `fol-xkbcommon`) so downstream apps don't duplicate C binding overlays across repositories.

#### Design
- Let a dependency package's `build.fol` attach/export a named C-import bundle on its build graph (`graph.export_c_import(...)` or re-exporting via `add_dep`), which a consumer links onto an artifact with a single call (e.g. `app.use_c_import(dep, "gl")`).
- Preserve full manifest provenance and `pkg-config` / target resolution on the consumer's target triple.

---

## 3. Additional Items (To Be Filled In)

- *(Space reserved for additional `term` / FOL follow-up items.)*
