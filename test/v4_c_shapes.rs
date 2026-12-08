//! Every C construct the boundary meets, and what it does with each.
//!
//! `V4_CONTINUE.md` closed 35 of 35 tasks with every lane green, and the
//! boundary still could not bind Lua, SQLite, or zlib. Nothing was measuring
//! the *shape* of what crosses -- only that the shapes already chosen kept
//! working. This is that measurement.
//!
//! Each row is a minimal header, a definition that compiles, and an overlay,
//! run through `fol tool bind c`. Three verdicts, and they are not the same
//! thing:
//!
//! - `Binds` -- the manifest is written. **Not** the same as usable: a raw
//!   pointer parameter binds and is then refused at mount, so an accepted row
//!   is only evidence once a FOL program calls it.
//! - `Refused` -- declined by name, with the phrase that must appear.
//! - `Blocker` -- declined today and *should not be*. Closing one fails this
//!   test until its row moves, because a gap that quietly starts working is a
//!   gap nobody wrote down.
//!
//! Run by `make test-v4-c-shapes`. Tracked in `plan/FINISHED/V4_GAPS.md`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn store_root() -> PathBuf {
    repo_root().join("lang/library")
}

fn strip_ansi(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && matches!(chars.peek(), Some('[')) {
            chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn interop_environment() -> Option<(String, PathBuf)> {
    let compiler = std::env::var_os("FOL_INTEROP_GCC")
        .and_then(|value| value.to_str().map(str::to_string))
        .or_else(|| {
            ["gcc", "cc"].into_iter().find_map(|candidate| {
                Command::new(candidate)
                    .arg("--version")
                    .output()
                    .is_ok_and(|out| out.status.success())
                    .then(|| which(candidate))
                    .flatten()
            })
        })?;
    let temp = std::env::var_os("FOL_INTEROP_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let temp = temp.canonicalize().ok()?;
    Some((compiler, temp))
}

fn which(program: &str) -> Option<String> {
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {program}"))
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|path| !path.is_empty())
}

fn require_or_skip() -> Option<(String, PathBuf)> {
    match interop_environment() {
        Some(environment) => Some(environment),
        None if std::env::var_os("FOL_H7_REQUIRED").is_some() => {
            panic!("FOL_H7_REQUIRED is set but no C toolchain or probe directory is available")
        }
        None => None,
    }
}

fn folc() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_folc"))
}

/// What `fol tool bind c` should do with a construct.
#[derive(PartialEq)]
enum Verdict {
    /// Accepted. The phrase is unused.
    Binds,
    /// Refused deliberately; the phrase must appear in the diagnostic.
    Refused(&'static str),
    /// Refused at bind, and that is the defect. `plan/FINISHED/V4_GAPS.md` carries the
    /// reason.
    ///
    /// Unconstructed while the corpus has none. It stays as the vocabulary for
    /// the next shape found refused, which is what
    /// `the_blocker_count_is_what_the_gap_plan_records` counts; deleting it
    /// would leave the next finding nowhere to go.
    #[allow(dead_code)]
    Blocker(&'static str),
    /// Binds, writes a manifest, and is then refused when a FOL package
    /// mounts it. The gate holds one stage late, and a manifest is written as
    /// evidence for a surface no program can use.
    ///
    /// The first phrase says why it matters; the second must appear in the
    /// mount failure, so a row cannot start failing for an unrelated reason
    /// and still look accounted for.
    BindsButUnusable(&'static str, &'static str),
}

struct Shape {
    name: &'static str,
    /// Header body, inserted between the guard and `#endif`.
    header: &'static str,
    /// Definitions, so the symbols resolve and the construct is what is judged
    /// rather than a missing provider symbol.
    defs: &'static str,
    /// Overlay body after `version = 1`.
    overlay: &'static str,
    verdict: Verdict,
}

const INFALLIBLE: &str = "[routine.probe]\nerror = \"infallible\"\n";

const HANDLE: &str = "[handle.T]\ndestroy = \"probe_free\"\n\n\
     [routine.probe]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"produces\"\n\n[routine.probe_free]\nerror = \"infallible\"\n\
     handle = \"T\"\nhandle_role = \"consumes\"\n";

const CALLBACK: &str = "[routine.probe]\nerror = \"infallible\"\n\
     callback = \"f\"\ncallback_context = \"c\"\n";

const HANDLE_MAKER: &str = "[handle.T]\ndestroy = \"probe_free\"\n\n\
     [routine.probe]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"produces\"\ncallback = \"m\"\ncallback_context = \"none\"\n\n\
     [routine.probe_free]\nerror = \"infallible\"\n\
     handle = \"T\"\nhandle_role = \"consumes\"\n";

// Two domains in one routine, which is how every real library that hands out
// more than one kind of resource is spelled: `sqlite3_prepare_v2` is given a
// connection and produces a statement, and libgit2 does it everywhere. The
// overlay names only the borrowed *parameters* -- which domain each belongs to
// is read off that domain's own destroy.
const TWO_DOMAINS: &str = "[handle.T]\ndestroy = \"probe_free\"\n\n\
     [handle.U]\ndestroy = \"other_free\"\n\n\
     [routine.probe]\nerror = \"status\"\nstatus_ok = [0]\nstatus_error = [1]\n\
     out = \"out\"\n\
     handle = \"U\"\nhandle_role = \"produces\"\nhandle_borrows = [\"t\"]\n\n\
     [routine.make]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"produces\"\n\n[routine.probe_free]\nerror = \"infallible\"\n\
     handle = \"T\"\nhandle_role = \"consumes\"\n\n\
     [routine.other_free]\nerror = \"infallible\"\n\
     handle = \"U\"\nhandle_role = \"consumes\"\n";

// A routine handed two live handles and owning neither, and a destroy that is
// itself handed another domain's handle -- the shape that makes "exactly one
// pointer parameter" the wrong rule to resolve a handle by.
const BORROW_ONLY: &str = "[handle.T]\ndestroy = \"probe_free\"\n\n\
     [handle.U]\ndestroy = \"other_free\"\n\n\
     [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\", \"u\"]\n\n\
     [routine.make]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"produces\"\n\n[routine.other]\nerror = \"infallible\"\n\
     handle = \"U\"\nhandle_role = \"produces\"\n\n\
     [routine.probe_free]\nerror = \"infallible\"\n\
     handle = \"T\"\nhandle_role = \"consumes\"\n\n\
     [routine.other_free]\nerror = \"infallible\"\n\
     handle = \"U\"\nhandle_role = \"consumes\"\nhandle_borrows = [\"t\"]\n";

// A slot the provider's own documentation says to leave null. Nothing else
// makes a `const char **` parameter reachable: FOL has no type for one, and
// `sqlite3_prepare_v2` cannot be called without deciding what goes there.
const PASS_NULL: &str = "[routine.probe]\nerror = \"infallible\"\n\
     pass_null = [\"tail\"]\n";
const STRING_RESULT: &str = "[routine.probe]\nerror = \"infallible\"\n\
     string_result = true\n";
// A handle beside pointers the overlay has already named. `lua_pushstring`
// takes the state and a string; `lua_tolstring` takes the state and a length
// slot Lua's manual says to leave null. Both were refused as "2 pointer
// parameters" until the handle search learned to skip what was declared.
const HANDLE_BESIDE_STRING: &str = "[handle.T]\ndestroy = \"probe_free\"\n\n\
     [routine.make]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"produces\"\n\n\
     [routine.probe]\nerror = \"infallible\"\nstring = [\"s\"]\n\
     string_result = true\nhandle = \"T\"\nhandle_role = \"borrows\"\n\n\
     [routine.probe_free]\nerror = \"infallible\"\n\
     handle = \"T\"\nhandle_role = \"consumes\"\n";
const HANDLE_BESIDE_NULL: &str = "[handle.T]\ndestroy = \"probe_free\"\n\n\
     [routine.make]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"produces\"\n\n\
     [routine.probe]\nerror = \"infallible\"\npass_null = [\"len\"]\n\
     handle = \"T\"\nhandle_role = \"borrows\"\n\n\
     [routine.probe_free]\nerror = \"infallible\"\n\
     handle = \"T\"\nhandle_role = \"consumes\"\n";
// A struct the provider writes into, reported through the status convention.
// `stat(path, &st)` is the shape, and `gettimeofday`, and half of libgit2.
const STATUS_RECORD_OUT: &str = "[routine.probe]\nerror = \"status\"\n\
     status_ok = [0]\nstatus_error = [1]\nout = \"out\"\n";
// The other way round from SQLite's: `XML_Parser` is already
// `struct XML_ParserStruct *`, a typedef *to* a pointer rather than a name for
// the record. Resolving a handle by "is this a pointer" has to look through
// the alias, or every library spelled this way has no pointer parameters at
// all.
// A domain the caller never releases. `sqlite3_context` and `sqlite3_value`
// are the shape -- SQLite hands them to a user function and reclaims them --
// and between them they carry a fifth of SQLite's API. With no destroy to read
// the record off, the domain says which type it is.
const NO_DESTROY_DOMAIN: &str = "[handle.T]\nrecord = \"T\"\n\n\
     [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n";
// A domain with no release, whose producer returns a borrow rather than an
// owned handle -- the static-singleton getter (`EVP_sha256`). FOL owes nothing
// for what it is handed back.
const BORROW_ONLY_OWNED: &str = "[handle.T]\nrecord = \"T\"\n\n\
     [routine.probe]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"produces\"\n";
const HANDLE_TYPEDEF_POINTER: &str = "[handle.T]\ndestroy = \"probe_free\"\n\n\
     [routine.make]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"produces\"\n\n\
     [routine.probe]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"borrows\"\n\n\
     [routine.probe_free]\nerror = \"infallible\"\n\
     handle = \"T\"\nhandle_role = \"consumes\"\n";
const BUFFER: &str = "[routine.probe]\nerror = \"infallible\"\n\
     buffer = \"b\"\nbuffer_length = \"n\"\n";
// A handle parameter the caller always leaves null -- `EVP_DigestInit_ex`'s
// ENGINE slot. The pointee is a declared domain's record, so the slot is that
// domain's handle even though nothing is passed through it.
const PASS_NULL_HANDLE: &str = "[handle.T]\ndestroy = \"probe_free\"\n\n\
     [handle.E]\nrecord = \"E\"\n\n\
     [routine.make]\nerror = \"infallible\"\nhandle = \"T\"\n\
     handle_role = \"produces\"\n\n\
     [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"ctx\"]\n\
     pass_null = [\"impl\"]\n\n\
     [routine.probe_free]\nerror = \"infallible\"\n\
     handle = \"T\"\nhandle_role = \"consumes\"\n";

/// The corpus. Every row was run, none was reasoned about.
const SHAPES: &[Shape] = &[
    // ---- scalars and the ordinary surface -------------------------------
    Shape { name: "scalar_widths", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "uint64_t probe(uint8_t a, uint16_t b, uint32_t c);",
        defs: "uint64_t probe(uint8_t a,uint16_t b,uint32_t c){ return a+b+c; }" },
    Shape { name: "size_t_param", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "size_t probe(size_t n);", defs: "size_t probe(size_t n){ return n; }" },
    Shape { name: "many_params", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "int32_t probe(int32_t a,int32_t b,int32_t c,int32_t d,int32_t e,int32_t f,int32_t g,int32_t h);",
        defs: "int32_t probe(int32_t a,int32_t b,int32_t c,int32_t d,int32_t e,int32_t f,int32_t g,int32_t h){ return a+h; }" },
    Shape { name: "void_result", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "void probe(int32_t v);", defs: "void probe(int32_t v){ (void)v; }" },
    Shape { name: "enum_explicit_values", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "enum E { A = 5, B = 9 }; enum E probe(int32_t v);",
        defs: "enum E probe(int32_t v){ (void)v; return A; }" },
    // An enumerator defined as an alias of a sibling -- Vulkan's `VK_ERROR_FOO_EXT
    // = VK_ERROR_FOO` idiom, shared by GL, X11 and every extension-versioned API.
    // The reference resolves to the sibling's value, keeping its exact signedness.
    Shape { name: "enum_aliased_to_sibling", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "enum E { A = 5, B = A, C = -3, D = C }; enum E probe(int32_t v);",
        defs: "enum E probe(int32_t v){ (void)v; return B; }" },
    Shape { name: "pointer_to_pointer", verdict: Verdict::BindsButUnusable("argv, and every out-pointer-to-pointer", "uses a pointer type"), overlay: INFALLIBLE,
        header: "int32_t probe(char **argv);", defs: "int32_t probe(char **argv){ (void)argv; return 0; }" },

    // ---- typedefs: complete shapes resolve, opaque ones do not ----------
    Shape { name: "typedef_scalar", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "typedef int32_t myint; myint probe(myint v);", defs: "myint probe(myint v){ return v; }" },
    Shape { name: "typedef_named_struct", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct S { int32_t a; }; typedef struct S S_t; int32_t probe(S_t s);",
        defs: "int32_t probe(S_t s){ return s.a; }" },
    Shape { name: "typedef_anon_struct", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "typedef struct { int32_t a; } S_t; int32_t probe(S_t s);",
        defs: "int32_t probe(S_t s){ return s.a; }" },
    Shape { name: "typedef_enum", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "typedef enum { A, B } E; int32_t probe(E e);", defs: "int32_t probe(E e){ return (int32_t)e; }" },

    // ---- strings and buffers --------------------------------------------
    Shape { name: "const_char_star", verdict: Verdict::BindsButUnusable("passing a string to a C routine, which every C library takes", "uses a pointer type"), overlay: INFALLIBLE,
        header: "int32_t probe(const char *s);", defs: "int32_t probe(const char *s){ return s[0]; }" },
    Shape { name: "returned_c_string", verdict: Verdict::BindsButUnusable("returning a string, equally universal", "uses a pointer type"), overlay: INFALLIBLE,
        header: "const char *probe(int32_t v);", defs: "const char *probe(int32_t v){ (void)v; return 0; }" },
    // The same declaration read as text. `sqlite3_errmsg`, `lua_tostring`,
    // `curl_easy_strerror`, `git_error_last` -- every C library reports what
    // went wrong this way, and none of them could be asked before.
    Shape { name: "declared_string_result", verdict: Verdict::Binds, overlay: STRING_RESULT,
        header: "const char *probe(int32_t v);",
        defs: "const char *probe(int32_t v){ (void)v; return \"ok\"; }" },
    // The two Lua shapes. Resolving a handle as "the one pointer parameter" is
    // only sound over the pointers nothing else claims.
    Shape { name: "handle_beside_declared_string", verdict: Verdict::Binds,
        overlay: HANDLE_BESIDE_STRING,
        header: "typedef struct T T; T *make(void); const char *probe(T *t, const char *s); \
                 void probe_free(T *t);",
        defs: "struct T { int32_t v; }; T *make(void){ return 0; } \
               const char *probe(T *t, const char *s){ (void)t; return s; } \
               void probe_free(T *t){ (void)t; }" },
    Shape { name: "handle_beside_nulled_slot", verdict: Verdict::Binds,
        overlay: HANDLE_BESIDE_NULL,
        header: "typedef struct T T; T *make(void); int32_t probe(T *t, size_t *len); \
                 void probe_free(T *t);",
        defs: "struct T { int32_t v; }; T *make(void){ return 0; } \
               int32_t probe(T *t, size_t *len){ (void)t; if (len) *len = 0; return 0; } \
               void probe_free(T *t){ (void)t; }" },
    // expat's spelling, and libxml2's, and X11's. `typedef struct S *H;` makes
    // the handle an alias to a pointer rather than a pointer to an alias.
    // No destroy anywhere: the provider owns it and reclaims it itself.
    Shape { name: "handle_borrow_only_domain", verdict: Verdict::Binds,
        overlay: NO_DESTROY_DOMAIN,
        header: "typedef struct T T; int32_t probe(T *t);",
        defs: "struct T { int32_t v; }; int32_t probe(T *t){ (void)t; return 0; }" },
    // A routine whose result is a borrow-only handle -- the static-singleton
    // getter. `EVP_sha256` hands back a `const EVP_MD *` the caller never frees,
    // and OpenSSL has hundreds. A no-destroy domain owes no release, so
    // producing one returns a borrow, not an owned handle.
    Shape { name: "singleton_getter_returns_borrow_handle",
        verdict: Verdict::Binds, overlay: BORROW_ONLY_OWNED,
        header: "typedef struct T T; T *probe(int32_t v);",
        defs: "struct T { int32_t v; }; T *probe(int32_t v){ (void)v; return 0; }" },
    Shape { name: "handle_typedef_to_pointer", verdict: Verdict::Binds,
        overlay: HANDLE_TYPEDEF_POINTER,
        header: "typedef struct S *T; T make(void); int32_t probe(T t); void probe_free(T t);",
        defs: "struct S { int32_t v; }; T make(void){ return 0; } \
               int32_t probe(T t){ (void)t; return 0; } void probe_free(T t){ (void)t; }" },
    // A signed buffer length. `XML_Parse` takes `int`, and so does most of C;
    // the count is narrowed at the boundary rather than refused there.
    Shape { name: "buffer_pair_signed_length", verdict: Verdict::Binds, overlay: BUFFER,
        header: "uint32_t probe(const uint8_t *b, int n);",
        defs: "uint32_t probe(const uint8_t *b, int n){ (void)b; return (uint32_t)n; }" },
    Shape { name: "result_with_out_length", verdict: Verdict::BindsButUnusable("the pointer+out-length result convention", "uses a pointer type"), overlay: INFALLIBLE,
        header: "const char *probe(int32_t v, size_t *len);",
        defs: "const char *probe(int32_t v, size_t *len){ (void)v; *len=0; return 0; }" },
    Shape { name: "buffer_pair_const", verdict: Verdict::Binds, overlay: BUFFER,
        header: "uint32_t probe(const uint8_t *b, size_t n);",
        defs: "uint32_t probe(const uint8_t *b, size_t n){ (void)b; return (uint32_t)n; }" },
    Shape { name: "buffer_pair_mutable", verdict: Verdict::Binds, overlay: BUFFER,
        header: "void probe(uint8_t *b, size_t n);", defs: "void probe(uint8_t *b, size_t n){ (void)b;(void)n; }" },

    // ---- opaque handles --------------------------------------------------
    Shape { name: "handle_bare_struct", verdict: Verdict::Binds, overlay: HANDLE,
        header: "struct T; struct T *probe(int32_t s); void probe_free(struct T *t);",
        defs: "struct T { int32_t v; }; struct T *probe(int32_t s){ (void)s; return 0; } void probe_free(struct T *t){ (void)t; }" },
    // Closed in GERC: the target of a typedef is a name for the record, not a
    // use of one, so an opaque record may stand there.
    Shape { name: "handle_typedef_same_name", verdict: Verdict::Binds, overlay: HANDLE,
        header: "typedef struct T T; T *probe(int32_t s); void probe_free(T *t);",
        defs: "struct T { int32_t v; }; T *probe(int32_t s){ (void)s; return 0; } void probe_free(T *t){ (void)t; }" },
    Shape { name: "handle_typedef_other_name", verdict: Verdict::Binds, overlay: HANDLE,
        header: "typedef struct T_s T; T *probe(int32_t s); void probe_free(T *t);",
        defs: "struct T_s { int32_t v; }; T *probe(int32_t s){ (void)s; return 0; } void probe_free(T *t){ (void)t; }" },
    // A complete struct the overlay declares a handle stays opaque: the library
    // uses it as an address the caller never reads, so FOL never projects its
    // fields -- even a `volatile` one FOL could not model. jansson's ref-counted
    // `json_t` is the shape.
    Shape { name: "handle_complete_struct_with_volatile_field", verdict: Verdict::Binds, overlay: HANDLE,
        header: "struct T { volatile int32_t refcount; }; struct T *probe(int32_t s); void probe_free(struct T *t);",
        defs: "struct T *probe(int32_t s){ (void)s; return 0; } void probe_free(struct T *t){ (void)t; }" },
    // `typedef void T;` is curl's spelling for its `CURL` handle: an opaque type
    // reachable only behind a pointer. It projects as `type T = c_void`, so void
    // in an alias target is not the void-by-value the rest of the surface refuses.
    Shape { name: "handle_typedef_void", verdict: Verdict::Binds, overlay: HANDLE,
        header: "typedef void T; T *probe(int32_t s); void probe_free(T *t);",
        defs: "T *probe(int32_t s){ (void)s; return 0; } void probe_free(T *t){ (void)t; }" },
    // ffmpeg's `avcodec_free_context(AVCodecContext **)`: a destroy that takes
    // the handle's address, frees it, and nulls the slot. FOL hands over the
    // handle; the adapter passes C the address of a copy.
    Shape { name: "handle_consumed_through_its_address", verdict: Verdict::Binds, overlay: HANDLE,
        header: "typedef struct T T; T *probe(int32_t s); void probe_free(T **t);",
        defs: "struct T { int32_t v; }; T *probe(int32_t s){ (void)s; return 0; } \
               void probe_free(T **t){ *t = 0; }" },
    // A borrower taking `T **` could replace the handle behind FOL's back.
    Shape { name: "handle_borrowed_through_its_address",
        verdict: Verdict::Refused("only a routine that consumes the handle may take its address"),
        overlay: HANDLE_TYPEDEF_POINTER,
        header: "typedef struct T T; T *make(void); int32_t probe(T **t); void probe_free(T *t);",
        defs: "struct T { int32_t v; }; T *make(void){ return 0; } \
               int32_t probe(T **t){ (void)t; return 0; } void probe_free(T *t){ (void)t; }" },
    // A `deprecated` attribute is diagnostic metadata with no ABI effect, so it
    // is preserved rather than treated as an unmodeled blocker. curl annotates
    // both enumerators (`CURLOPTDEPRECATED`) and whole functions this way.
    Shape { name: "deprecated_attribute_is_inert", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "enum E { A = 1, B __attribute__((deprecated(\"since 1.0\"))) = 2 }; \
                 int32_t probe(enum E e) __attribute__((deprecated(\"gone\")));",
        defs: "int32_t probe(enum E e){ return (int32_t)e; }" },
    // The GCC optimization/diagnostic attributes that glibc, gmp and most real
    // C libraries stamp on nearly every function. None change the calling
    // convention or signature, so they are inert for a binding.
    Shape { name: "abi_neutral_function_attributes_are_inert", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "int32_t probe(int32_t v) __attribute__((__const__)) __attribute__((__nothrow__));",
        defs: "int32_t probe(int32_t v){ return v; }" },
    // gmp's `extern __inline__ __gnu_inline__` idiom: the header carries an inline
    // body while the real symbol lives in the library. `inline` is ABI-transparent
    // and the symbol is verified separately at link.
    Shape { name: "extern_gnu_inline_function", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "extern __inline__ __attribute__((__gnu_inline__)) int32_t probe(int32_t v) { return v; }",
        defs: "int32_t probe(int32_t v){ return v; }" },
    // OpenSSL's `EVP_DigestInit_ex(ctx, md, NULL)`: an opaque handle parameter
    // the caller always leaves null. The slot is a declared domain's handle,
    // passed null, not an unmodellable read-through.
    Shape { name: "pass_null_opaque_handle_parameter", verdict: Verdict::Binds, overlay: PASS_NULL_HANDLE,
        header: "typedef struct T T; typedef struct E E; \
                 T *make(void); int32_t probe(T *ctx, E *impl); void probe_free(T *t);",
        defs: "struct T { int32_t v; }; struct E { int32_t w; }; \
               T *make(void){ return 0; } \
               int32_t probe(T *ctx, E *impl){ (void)impl; return ctx->v; } \
               void probe_free(T *t){ (void)t; }" },
    // OpenSSL's `EVP_DigestUpdate(ctx, const void *d, size_t n)`: `void *` is C's
    // untyped byte buffer, read as bytes since a length in bytes counts nothing
    // else. memcpy, write(2) and every hash update share the shape.
    Shape { name: "void_pointer_byte_buffer", verdict: Verdict::Binds, overlay: BUFFER,
        header: "int32_t probe(const void *b, size_t n);",
        defs: "int32_t probe(const void *b, size_t n){ (void)b; return (int32_t)n; }" },
    // libyaml's `yaml_event_t`: a record with a discriminant field beside a
    // union of per-event payloads. C carries no discriminant inside the union,
    // so it crosses as an opaque, layout-correct blob (alignment-width cells)
    // FOL passes by address; the `tag` field beside it is read normally.
    Shape { name: "record_with_discriminated_union", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "enum K { KA, KB }; \
                 struct T { enum K tag; union { int32_t i; double d; void *p; } data; }; \
                 int32_t probe(const struct T *t);",
        defs: "int32_t probe(const struct T *t){ return (int32_t)t->tag; }" },
    // SDL_Event's padding and glibc FILE's `_unused2`: a `sizeof` array bound,
    // both in the record itself and in one reached only through a pointer.
    Shape { name: "sizeof_array_bound", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct F { char u[15 * sizeof(int) - 5 * sizeof(void *)]; }; \
                 struct T { uint8_t pad[sizeof(void *) <= 8 ? 56 : 3 * sizeof(void *)]; \
                 struct F *f; }; int32_t probe(const struct T *t);",
        defs: "int32_t probe(const struct T *t){ return (int32_t)t->pad[0]; }" },
    // libyaml's `yaml_read_handler_t *`: a field pointing at a function
    // typedef, not at a function-pointer typedef.
    Shape { name: "pointer_to_function_typedef_field", verdict: Verdict::Binds,
        overlay: INFALLIBLE,
        header: "typedef int32_t H(void *d, int32_t n); \
                 struct R { H *handler; void *data; }; int32_t probe(const struct R *r);",
        defs: "int32_t probe(const struct R *r){ return r->handler ? 1 : 0; }" },
    // libgit2's flag enums: `(1u << n)` and `LOCAL | REMOTE` enumerators.
    Shape { name: "shift_and_bitwise_enumerators", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "enum F { F_A = (1u << 0), F_B = (1 << 3), F_AB = F_A | F_B }; \
                 int32_t probe(enum F f);",
        defs: "int32_t probe(enum F f){ return (int32_t)f; }" },
    // libuv's `uv_timer_start`: the callback is kept by a record the caller
    // owns, and handed that record back as its only argument.
    Shape { name: "callback_kept_by_a_caller_owned_record", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"cb\"\n\
                  callback_context = \"keeper\"\ncallback_kept_by = \"h\"\n",
        header: "typedef struct T T; typedef void (*cb_t)(T *self); \
                 struct T { cb_t cb; int32_t n; }; int32_t probe(T *h, cb_t cb);",
        defs: "int32_t probe(T *h, cb_t cb){ h->cb = cb; return h->n; }" },
    // Its release: a routine after which the provider no longer fires what the
    // record keeps (`uv_timer_stop`). Only a record can be released this way.
    Shape { name: "release_of_what_a_record_keeps", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\nreleases_kept = \"h\"\n",
        header: "struct T { int32_t n; }; void probe(struct T *h);",
        defs: "void probe(struct T *h){ h->n = 0; }" },
    Shape { name: "release_of_what_a_scalar_keeps",
        verdict: Verdict::Refused("not a record or handle parameter this routine receives"),
        overlay: "[routine.probe]\nerror = \"infallible\"\nreleases_kept = \"h\"\n",
        header: "void probe(int32_t h);",
        defs: "void probe(int32_t h){ (void)h; }" },
    // libsodium packs its hash states: a routine that reaches no packed record
    // is not refused over one elsewhere in the header. One that reaches a
    // record packing actually narrows is refused by FOL, whose fields must be
    // addressable; a pack changing inside a definition is refused by PARC.
    Shape { name: "pragma_pack_elsewhere_in_the_header", verdict: Verdict::Binds,
        overlay: INFALLIBLE,
        header: "#pragma pack(push, 1)\nstruct P { char a; int32_t b; };\n#pragma pack(pop)\n\
                 int32_t probe(int32_t v);",
        defs: "int32_t probe(int32_t v){ return v; }" },
    Shape { name: "pragma_packed_record_parameter",
        verdict: Verdict::Refused("has a packed layout"), overlay: INFALLIBLE,
        header: "#pragma pack(push, 1)\nstruct P { char a; int32_t b; };\n#pragma pack(pop)\n\
                 int32_t probe(const struct P *p);",
        defs: "int32_t probe(const struct P *p){ return p->b; }" },
    Shape { name: "pragma_pack_inside_a_record",
        verdict: Verdict::Refused("pragma pack changes inside"), overlay: INFALLIBLE,
        header: "struct P { char a;\n#pragma pack(push, 2)\nint32_t b; };\n#pragma pack(pop)\n\
                 int32_t probe(const struct P *p);",
        defs: "int32_t probe(const struct P *p){ return p->b; }" },
    // libsodium's `crypto_generichash_state`: packed, and aligned past its
    // bytes. Packing narrows nothing in a byte array, so it binds, aligned.
    Shape { name: "aligned_record_under_pack", verdict: Verdict::Binds,
        overlay: INFALLIBLE,
        header: "#pragma pack(push, 1)\n\
                 typedef struct __attribute__((aligned(64))) S { uint8_t o[96]; } S;\n\
                 #pragma pack(pop)\nint32_t probe(S *s);",
        defs: "int32_t probe(S *s){ return s->o[0]; }" },
    // libsodium's `crypto_generichash(out, outlen, in, inlen, ...)`: two
    // pointer/length pairs in one routine, each its own FOL value.
    Shape { name: "two_buffer_pairs", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\nbuffer = [\"out\", \"in\"]\n\
                  buffer_length = [\"out_len\", \"in_len\"]\nwrites = [\"out\"]\nreads = [\"in\"]\n",
        header: "int32_t probe(uint8_t *out, size_t out_len, const uint8_t *in, size_t in_len);",
        defs: "int32_t probe(uint8_t *out, size_t out_len, const uint8_t *in, size_t in_len){ \
               (void)out; (void)in; return (int32_t)(out_len + in_len); }" },
    // FreeType's `#include FT_FREETYPE_H`: the include operand is a macro that
    // expands to the header name.
    Shape { name: "computed_include", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "#define SIZES_H <stddef.h>\n#include SIZES_H\nint32_t probe(size_t n);",
        defs: "int32_t probe(size_t n){ return (int32_t)n; }" },
    // FreeType's `FT_ENC_TAG`: character constants cast through a typedef and
    // shifted into one tag.
    Shape { name: "character_tag_enumerators", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "typedef uint32_t T32;\n\
                 enum E { E_A = ((T32)'a' << 24) | ((T32)'b' << 16), E_B = (T32)'z' };\n\
                 int32_t probe(enum E e);",
        defs: "int32_t probe(enum E e){ return (int32_t)e; }" },
    // FreeType's `FT_CharMap`: a borrow-only domain whose public name is the
    // pointer typedef, not the struct tag.
    Shape { name: "borrow_only_domain_named_by_its_pointer_typedef", verdict: Verdict::Binds,
        overlay: NO_DESTROY_DOMAIN,
        header: "typedef struct S *T; int32_t probe(T t);",
        defs: "struct S { int32_t v; }; int32_t probe(T t){ return t ? t->v : 0; }" },
    // FreeType's `face->num_glyphs`, `face->glyph`, and `slot->outline`: a
    // domain's `fields` become getters through a borrowed handle -- a scalar
    // copied out, a pointer to a borrow-only domain's record, and an embedded
    // record handed back by address.
    Shape { name: "handle_scalar_field", verdict: Verdict::Binds,
        overlay: "[handle.T]\nrecord = \"T\"\nfields = [\"v\", \"w\"]\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n",
        header: "struct S { int32_t v; double w; }; typedef struct S *T; int32_t probe(T t);",
        defs: "int32_t probe(T t){ return t->v; }" },
    Shape { name: "handle_field_to_a_borrow_only_domain", verdict: Verdict::Binds,
        overlay: "[handle.T]\nrecord = \"S\"\nfields = [\"part\", \"inner\"]\n\n\
                  [handle.P]\nrecord = \"P\"\n\n[handle.I]\nrecord = \"I\"\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n",
        header: "struct P { int32_t n; }; struct I { int32_t m; }; \
                 struct S { struct P *part; struct I inner; }; int32_t probe(struct S *t);",
        defs: "int32_t probe(struct S *t){ return t->inner.m; }" },
    Shape { name: "handle_field_to_an_owned_domain", verdict: Verdict::Refused("has a destroy"),
        overlay: "[handle.T]\nrecord = \"S\"\nfields = [\"part\"]\n\n\
                  [handle.P]\ndestroy = \"part_free\"\n\n\
                  [routine.part_free]\nerror = \"infallible\"\nhandle = \"P\"\n\
                  handle_role = \"consumes\"\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n",
        header: "struct P { int32_t n; }; struct S { struct P *part; }; \
                 void part_free(struct P *p); int32_t probe(struct S *t);",
        defs: "void part_free(struct P *p){ (void)p; } int32_t probe(struct S *t){ return !t; }" },
    Shape { name: "handle_field_that_does_not_exist", verdict: Verdict::Refused("has no field"),
        overlay: "[handle.T]\nrecord = \"S\"\nfields = [\"missing\"]\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n",
        header: "struct S { int32_t v; }; int32_t probe(struct S *t);",
        defs: "int32_t probe(struct S *t){ return t->v; }" },
    Shape { name: "handle_field_with_no_value_to_copy", verdict: Verdict::Refused("not a scalar"),
        overlay: "[handle.T]\nrecord = \"S\"\nfields = [\"items\"]\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n",
        header: "struct S { int32_t *items; }; int32_t probe(struct S *t);",
        defs: "int32_t probe(struct S *t){ return !t->items; }" },
    // libuv's `uv_close(uv_handle_t *)` handed a timer: a derived record whose
    // fields begin with the base's is accepted in its place, and one that
    // does not is refused rather than reinterpreted.
    Shape { name: "derived_record_for_its_base", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\nupcast = [\"b\"]\n\
                  upcast_from = [\"D\"]\n",
        header: "struct B { int32_t k; }; typedef struct D { int32_t k; int32_t extra; } D; \
                 int32_t probe(struct B *b);",
        defs: "int32_t probe(struct B *b){ return b->k; }" },
    Shape { name: "derived_record_not_prefixed_by_its_base",
        verdict: Verdict::Refused("does not begin with every field"),
        overlay: "[routine.probe]\nerror = \"infallible\"\nupcast = [\"b\"]\n\
                  upcast_from = [\"D\"]\n",
        header: "struct B { int32_t k; }; typedef struct D { double k; } D; \
                 int32_t probe(struct B *b);",
        defs: "int32_t probe(struct B *b){ return b->k; }" },
    Shape { name: "upcast_without_its_record", verdict: Verdict::Refused("upcast_from record(s)"),
        overlay: "[routine.probe]\nerror = \"infallible\"\nupcast = [\"b\"]\n",
        header: "struct B { int32_t k; }; int32_t probe(struct B *b);",
        defs: "int32_t probe(struct B *b){ return b->k; }" },
    // OpenSSL's `EVP_DigestFinal_ex(ctx, md, &s)`: a written buffer, and one
    // whose count pointer is not a writable integer.
    Shape { name: "written_buffer_with_count_pointer", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\nwritten_buffer = \"out\"\n\
                  written_length = \"n\"\nwritten_capacity = 8\n",
        header: "int32_t probe(uint8_t *out, unsigned int *n);",
        defs: "int32_t probe(uint8_t *out, unsigned int *n){ out[0] = 1; *n = 1; return 0; }" },
    Shape { name: "written_buffer_count_not_a_pointer",
        verdict: Verdict::Refused("a writable pointer to an integer"),
        overlay: "[routine.probe]\nerror = \"infallible\"\nwritten_buffer = \"out\"\n\
                  written_length = \"n\"\nwritten_capacity = 8\n",
        header: "int32_t probe(uint8_t *out, unsigned int n);",
        defs: "int32_t probe(uint8_t *out, unsigned int n){ out[0] = (uint8_t)n; return 0; }" },
    Shape { name: "written_buffer_without_capacity",
        verdict: Verdict::Refused("missing required key 'written_capacity'"),
        overlay: "[routine.probe]\nerror = \"infallible\"\nwritten_buffer = \"out\"\n\
                  written_length = \"n\"\n",
        header: "int32_t probe(uint8_t *out, unsigned int *n);",
        defs: "int32_t probe(uint8_t *out, unsigned int *n){ *n = 0; return out[0]; }" },
    // libgit2's `git_commit_create` parents: a list of handles with its count.
    Shape { name: "handle_list_with_count", verdict: Verdict::Binds,
        overlay: "[handle.T]\ndestroy = \"probe_free\"\n\n\
                  [routine.probe_free]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"consumes\"\n\n\
                  [routine.probe]\nerror = \"infallible\"\nbuffer = [\"items\"]\n\
                  buffer_length = [\"count\"]\n",
        header: "struct S; void probe_free(struct S *t); \
                 int32_t probe(size_t count, const struct S *items[]);",
        defs: "void probe_free(struct S *t){ (void)t; } \
               int32_t probe(size_t count, const struct S *items[]){ (void)items; return (int32_t)count; }" },
    // FreeType's `FT_Outline_Funcs`: a struct of callbacks the caller fills.
    // Its other fields must be scalars the adapter can zero.
    Shape { name: "callback_table_parameter", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback_table = \"t\"\n\
                  callback = [\"f\", \"g\"]\ncallback_context = \"c\"\n",
        header: "typedef int32_t (*F)(int32_t v, void *c); \
                 struct T { F f; int32_t shift; F g; }; \
                 int32_t probe(const struct T *t, void *c);",
        defs: "int32_t probe(const struct T *t, void *c){ return t->f(1, c) + t->g(2, c); }" },
    Shape { name: "callback_table_with_an_unfillable_field",
        verdict: Verdict::Refused("neither a named callback nor a scalar"),
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback_table = \"t\"\n\
                  callback = [\"f\"]\ncallback_context = \"c\"\n",
        header: "typedef int32_t (*F)(int32_t v, void *c); \
                 struct T { F f; const char *name; }; \
                 int32_t probe(const struct T *t, void *c);",
        defs: "int32_t probe(const struct T *t, void *c){ return t->f(1, c); }" },
    Shape { name: "callback_table_without_callbacks",
        verdict: Verdict::Refused("missing required key 'callback'"),
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback_table = \"t\"\n",
        header: "typedef int32_t (*F)(int32_t v, void *c); struct T { F f; }; \
                 int32_t probe(const struct T *t, void *c);",
        defs: "int32_t probe(const struct T *t, void *c){ return t->f(1, c); }" },
    Shape { name: "handle_fields_without_a_record", verdict: Verdict::Binds,
        overlay: "[handle.T]\ndestroy = \"probe_free\"\nfields = [\"v\"]\n\n\
                  [routine.probe_free]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"consumes\"\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n",
        header: "struct S { int32_t v; }; void probe_free(struct S *t); int32_t probe(struct S *t);",
        defs: "void probe_free(struct S *t){ (void)t; } int32_t probe(struct S *t){ return t->v; }" },
    // `git_rebase_options.commit_create_cb`: a callback field whose own
    // parameter is an array, which C adjusts to a pointer.
    Shape { name: "callback_field_with_array_parameter", verdict: Verdict::Binds,
        overlay: INFALLIBLE,
        header: "typedef int32_t (*V)(size_t n, const int32_t *items[], void *p); \
                 struct O { V visit; int32_t n; }; int32_t probe(const struct O *o);",
        defs: "int32_t probe(const struct O *o){ return o->n; }" },
    // A callback that hands the handle back -- `lua_CFunction`, and
    // `sqlite3_exec`'s row callback. Two halves had to meet. The domain cannot
    // be named per position inside a callback, so the record it points at is
    // learned from the domain's own destroy; and the handle is one address with
    // three Rust spellings, which only matters inside a function pointer, where
    // the signatures must be the same type rather than merely the same ABI.
    Shape { name: "handle_callback_returns_handle", verdict: Verdict::Binds,
        overlay: HANDLE_MAKER,
        header: "typedef struct T T; typedef T *(*maker)(int32_t); \
                 T *probe(maker m); void probe_free(T *t);",
        defs: "struct T { int32_t v; }; T *probe(maker m){ (void)m; return 0; } void probe_free(T *t){ (void)t; }" },

    // A producer handed another domain's handle. Refused until the overlay
    // could say which parameters are handles it is only *lent*: the second one
    // was an incomplete record nothing may read through, and before that the
    // borrow-ness of a handle parameter was a property of the whole routine,
    // so the lent one was consumed and the caller was left holding null.
    Shape { name: "handle_borrowed_second_domain", verdict: Verdict::Binds,
        overlay: TWO_DOMAINS,
        header: "typedef struct T T; typedef struct U U; T *make(void); \
                 int32_t probe(T *t, U **out); void probe_free(T *t); void other_free(U *u);",
        defs: "struct T { int32_t v; }; struct U { int32_t v; }; T *make(void){ return 0; } \
               int32_t probe(T *t, U **out){ (void)t; *out = 0; return 0; } \
               void probe_free(T *t){ (void)t; } void other_free(U *u){ (void)u; }" },
    Shape { name: "handle_two_borrows", verdict: Verdict::Binds,
        overlay: BORROW_ONLY,
        header: "typedef struct T T; typedef struct U U; T *make(void); U *other(void); \
                 int32_t probe(T *t, U *u); void probe_free(T *t); void other_free(T *t, U *u);",
        defs: "struct T { int32_t v; }; struct U { int32_t v; }; T *make(void){ return 0; } \
               U *other(void){ return 0; } int32_t probe(T *t, U *u){ (void)t;(void)u; return 0; } \
               void probe_free(T *t){ (void)t; } void other_free(T *t, U *u){ (void)t;(void)u; }" },
    // The same `const char **` the `pointer_to_pointer` row above binds but
    // cannot use, declared as a slot FOL is not given. That is what makes
    // `sqlite3_prepare_v2` reachable at all.
    Shape { name: "pass_null_pointer_to_pointer", verdict: Verdict::Binds,
        overlay: PASS_NULL,
        header: "int32_t probe(int32_t v, const char **tail);",
        defs: "int32_t probe(int32_t v, const char **tail){ if (tail) *tail = 0; return v; }" },

    // ---- structs ---------------------------------------------------------
    Shape { name: "struct_by_value", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct S { int32_t a; int32_t b; }; int32_t probe(struct S s);",
        defs: "int32_t probe(struct S s){ return s.a; }" },
    // Closed by naming complete records in the selection PARC is given, so it
    // stops minimising them to an opaque view, plus a FOL mapping that lends a
    // rebuilt struct for the call.
    Shape { name: "struct_by_const_pointer", verdict: Verdict::Binds,
        overlay: INFALLIBLE,
        header: "struct S { int32_t a; int32_t b; }; int32_t probe(const struct S *s);",
        defs: "int32_t probe(const struct S *s){ return s->a; }" },
    // A mutable pointer is an out-parameter the provider writes through. The
    // record crosses by address, so FOL passes `[mut, bor]` of its own value
    // and the writes land in it -- no status convention needed to carry them.
    Shape { name: "struct_by_mut_pointer", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct S { int32_t a; int32_t b; }; void probe(struct S *s);",
        defs: "void probe(struct S *s){ s->a = 1; }" },
    // The writes do reach FOL when the routine says how it reports success:
    // the adapter owns the provider's own struct, hands over its address, and
    // returns the fields only on a status the overlay called success.
    Shape { name: "status_record_out_parameter", verdict: Verdict::Binds,
        overlay: STATUS_RECORD_OUT,
        header: "struct S { int32_t a; int32_t b; }; int32_t probe(int32_t v, struct S *out);",
        defs: "int32_t probe(int32_t v, struct S *out){ out->a = v; out->b = v + 1; return 0; }" },
    // Declaration order that is not already alphabetical, which is what hid a
    // transposition in the argument direction for a whole milestone.
    Shape { name: "status_record_out_unsorted", verdict: Verdict::Binds,
        overlay: STATUS_RECORD_OUT,
        header: "struct S { int32_t zebra; int32_t alpha; }; \
                 int32_t probe(int32_t v, struct S *out);",
        defs: "int32_t probe(int32_t v, struct S *out){ out->zebra = v; out->alpha = v + 1; return 0; }" },
    // The same parameter as `struct_by_const_pointer`, accepted -- because an
    // unrelated by-value use elsewhere makes GERC materialise the definition.
    // Neither the declaration nor the overlay differs.
    Shape { name: "struct_by_pointer_beside_by_value", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\n\n[routine.probe_byval]\nerror = \"infallible\"\n",
        header: "struct S { int32_t a; }; int32_t probe(const struct S *s); int32_t probe_byval(struct S s);",
        defs: "int32_t probe(const struct S *s){ return s->a; } int32_t probe_byval(struct S s){ return s.a; }" },
    Shape { name: "struct_returned_by_value", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct P { int32_t x, y; }; struct P probe(int32_t v);",
        defs: "struct P probe(int32_t v){ struct P p={v,v}; return p; }" },
    // Returned by value, nested, and non-alphabetical at both levels: the
    // result flattens by the same walk the argument direction uses.
    Shape { name: "struct_returned_nested_unsorted", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct I { int32_t zulu; int32_t bravo; }; \
                 struct O { struct I nested; int32_t yankee; int32_t alpha; }; \
                 struct O probe(int32_t v);",
        defs: "struct O probe(int32_t v){ struct O o; o.nested.zulu=v; o.nested.bravo=v+1; \
               o.yankee=v+2; o.alpha=v+3; return o; }" },
    Shape { name: "struct_nested_field", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct I { int32_t a; }; struct O { struct I i; }; int32_t probe(struct O o);",
        defs: "int32_t probe(struct O o){ return o.i.a; }" },
    // Non-alphabetical at both levels, which is the only arrangement that can
    // catch a flattening that disagrees with the call site by one position.
    Shape { name: "struct_nested_unsorted", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct I { int32_t zulu; int32_t bravo; }; \
                 struct O { struct I nested; int32_t yankee; int32_t alpha; }; \
                 int32_t probe(struct O o);",
        defs: "int32_t probe(struct O o){ return o.nested.zulu * 1000 + o.nested.bravo * 100 \
               + o.yankee * 10 + o.alpha; }" },
    Shape { name: "struct_anonymous_member",
        verdict: Verdict::Refused("anonymous struct member"), overlay: INFALLIBLE,
        header: "struct O { struct { int32_t x; }; int32_t z; }; int32_t probe(struct O o);",
        defs: "int32_t probe(struct O o){ return o.x + o.z; }" },
    // A fixed array inside a record. It could not flatten -- `char name[256]`
    // would have been 256 parameters -- and it does not need to: the record
    // crosses by address, and `[T; N]` is the same inline layout on both sides.
    Shape { name: "struct_array_field", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct S { int32_t a[4]; }; int32_t probe(struct S s);",
        defs: "int32_t probe(struct S s){ return s.a[0] + s.a[3]; }" },
    // The array in the middle of a non-alphabetical struct, which is the one
    // arrangement where a reordering would move every offset after it. The
    // emitted struct is asserted field by field against the provider's, so
    // this binds *and* would fail to compile if the layout ever drifted.
    Shape { name: "struct_array_field_unsorted", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct S { int32_t zulu; int8_t name[8]; int32_t alpha; }; \
                 int32_t probe(struct S s);",
        defs: "int32_t probe(struct S s){ return s.zulu * 100 + s.name[0] + s.name[7] + s.alpha; }" },
    Shape { name: "struct_enum_field", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "enum E { A }; struct S { enum E e; }; int32_t probe(struct S s);",
        defs: "int32_t probe(struct S s){ return (int32_t)s.e; }" },
    // A struct field that is a function pointer -- `sqlite3_vfs`'s methods --
    // is an address the record carries and FOL never calls.
    Shape { name: "struct_function_pointer_field", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct V { int32_t a; int32_t (*f)(void *); int32_t b; }; int32_t probe(const struct V *v);",
        defs: "int32_t probe(const struct V *v){ return v->a + v->b; }" },
    // A self-referential struct crosses now that its back-pointer is an address
    // token: `next` is a raw pointer FOL carries and never follows, so the
    // cycle has no infinite shape to project.
    Shape { name: "struct_self_referential", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct N { struct N *next; int32_t v; }; int32_t probe(const struct N *n);",
        defs: "int32_t probe(const struct N *n){ return n->v; }" },
    Shape { name: "union_parameter",
        verdict: Verdict::Refused("is a union"), overlay: INFALLIBLE,
        header: "union U { int32_t i; float f; }; int32_t probe(union U v);",
        defs: "int32_t probe(union U v){ return v.i; }" },
    Shape { name: "union_field",
        verdict: Verdict::Refused("is a union"), overlay: INFALLIBLE,
        header: "union U { int32_t i; }; struct S { union U u; }; int32_t probe(struct S s);",
        defs: "int32_t probe(struct S s){ return s.u.i; }" },
    // SDL's `SDL_Event`: a top-level union whose tag is its own lone scalar
    // member. Behind a pointer it crosses as a record FOL can own and lend --
    // the tag named, the rest opaque cells at the union's size and alignment.
    Shape { name: "top_level_union_by_pointer", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "union E { uint32_t type; struct { uint32_t type; int32_t x, y; } motion; \
                 struct { uint32_t type; void *win; } window; }; int32_t probe(union E *e);",
        defs: "int32_t probe(union E *e){ return (int32_t)e->type; }" },
    // Two scalar members overlap at offset 0 and neither is the tag, so there
    // is no field FOL could read without choosing an arm.
    Shape { name: "top_level_union_by_pointer_without_a_tag",
        verdict: Verdict::Refused("without a single scalar member for its tag"),
        overlay: INFALLIBLE,
        header: "union N { int32_t i; float f; }; int32_t probe(union N *n);",
        defs: "int32_t probe(union N *n){ return n->i; }" },
    Shape { name: "bitfield",
        verdict: Verdict::Refused("bitfield"), overlay: INFALLIBLE,
        header: "struct B { unsigned a : 3; unsigned c : 5; }; int32_t probe(struct B v);",
        defs: "int32_t probe(struct B v){ return (int32_t)v.a; }" },
    Shape { name: "packed_struct",
        verdict: Verdict::Refused(""), overlay: INFALLIBLE,
        header: "struct __attribute__((packed)) P { char a; int32_t b; }; int32_t probe(struct P v);",
        defs: "int32_t probe(struct P v){ return v.b; }" },
    // Refused earlier now, by the probe profile rather than by FOL: naming the
    // record in the selection asks PARC for a definition it will not give.
    Shape { name: "flexible_array_member",
        verdict: Verdict::Refused("only nonzero fixed-size arra"), overlay: INFALLIBLE,
        header: "struct F { int32_t n; int32_t rest[]; }; int32_t probe(struct F *v);",
        defs: "int32_t probe(struct F *v){ return v->n; }" },

    // ---- callbacks -------------------------------------------------------
    Shape { name: "callback_inline_context_first", verdict: Verdict::Binds, overlay: CALLBACK,
        header: "int32_t probe(int32_t (*f)(void *, int32_t), void *c);",
        defs: "int32_t probe(int32_t (*f)(void*,int32_t), void *c){ return f(c,1); }" },
    // Closed by resolving the alias before asking whether the parameter is a
    // function pointer -- which is what a real header always needs.
    Shape { name: "callback_typedef", verdict: Verdict::Binds,
        overlay: CALLBACK,
        header: "typedef int32_t (*F)(void *, int32_t); int32_t probe(F f, void *c);",
        defs: "int32_t probe(F f, void *c){ return f(c,1); }" },
    Shape { name: "callback_typedef_context", verdict: Verdict::Binds, overlay: CALLBACK,
        header: "typedef void *Ctx; int32_t probe(int32_t (*f)(void *, int32_t), Ctx c);",
        defs: "int32_t probe(int32_t (*f)(void*,int32_t), void *c){ return f(c,1); }" },
    // libgit2's `payload` and curl's `userdata`: the context comes last, and a
    // leading pointer that is not the context's type is a closure argument.
    Shape { name: "callback_context_last", verdict: Verdict::Binds, overlay: CALLBACK,
        header: "int32_t probe(int32_t (*f)(int32_t, void *), void *c);",
        defs: "int32_t probe(int32_t (*f)(int32_t,void*), void *c){ return f(1,c); }" },
    Shape { name: "callback_context_last_after_a_pointer", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"f\"\n\
                  callback_context = \"c\"\ncallback_strings = [0]\n",
        header: "int32_t probe(int32_t (*f)(const char *, void *), void *c);",
        defs: "int32_t probe(int32_t (*f)(const char*,void*), void *c){ return f(\"a\",c); }" },
    Shape { name: "callback_context_middle",
        verdict: Verdict::Refused("neither first nor last"), overlay: CALLBACK,
        header: "int32_t probe(int32_t (*f)(int32_t, void *, int32_t), void *c);",
        defs: "int32_t probe(int32_t (*f)(int32_t,void*,int32_t), void *c){ return f(1,c,2); }" },
    // Closed: `callback_context = "none"`. The trampoline never found the
    // closure through the context, so there was no mechanism to add.
    Shape { name: "callback_no_context", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"f\"\n\
                  callback_context = \"none\"\n",
        header: "int32_t probe(int32_t (*f)(int32_t));",
        defs: "int32_t probe(int32_t (*f)(int32_t)){ return f(1); }" },
    // Undeclared, a function pointer PARAMETER is still refused: the adapter
    // could hand the provider an address only by reinterpreting it, and this
    // tree has no transmute. Only a result or a field is an address token.
    Shape { name: "callback_no_context_undeclared",
        verdict: Verdict::Refused("function pointer"), overlay: INFALLIBLE,
        header: "int32_t probe(int32_t (*f)(int32_t));",
        defs: "int32_t probe(int32_t (*f)(int32_t)){ return f(1); }" },

    // A C parameter with no name is `argN` to the overlay, for the callback
    // keys exactly as for every other key.
    Shape { name: "callback_unnamed_parameters", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"arg0\"\n\
                  callback_context = \"arg1\"\n",
        header: "int32_t probe(int32_t (*)(void *, int32_t), void *);",
        defs: "int32_t probe(int32_t (*f)(void*,int32_t), void *c){ return f(c,1); }" },

    // ---- kept callbacks ---------------------------------------------------
    // The keeper is a handle this routine borrows; the closure is moved into
    // storage that lives as long as it, and found through the context.
    Shape { name: "callback_kept_by_handle", verdict: Verdict::Binds,
        overlay: "[handle.T]\ndestroy = \"probe_free\"\n\n\
                  [routine.probe_make]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"produces\"\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n\
                  callback = \"f\"\ncallback_context = \"c\"\ncallback_kept_by = \"t\"\n\n\
                  [routine.probe_free]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"consumes\"\n",
        header: "typedef struct T T; T *probe_make(void); int32_t probe(T *t, int32_t (*f)(void *, int32_t), void *c); void probe_free(T *t);",
        defs: "struct T { int x; }; T *probe_make(void){ static struct T t; return &t; } int32_t probe(T *t, int32_t (*f)(void*,int32_t), void *c){ return f(c,1); } void probe_free(T *t){ (void)t; }" },
    // Without a context there is nothing the provider hands back to find the
    // closure by, and a kept callback has no call window to fall back on.
    Shape { name: "callback_kept_without_context",
        verdict: Verdict::Refused("kept callback needs a context"),
        overlay: "[handle.T]\ndestroy = \"probe_free\"\n\n\
                  [routine.probe_make]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"produces\"\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n\
                  callback = \"f\"\ncallback_context = \"none\"\ncallback_kept_by = \"t\"\n\n\
                  [routine.probe_free]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"consumes\"\n",
        header: "typedef struct T T; T *probe_make(void); int32_t probe(T *t, int32_t (*f)(int32_t)); void probe_free(T *t);",
        defs: "struct T { int x; }; T *probe_make(void){ static struct T t; return &t; } int32_t probe(T *t, int32_t (*f)(int32_t)){ return f(1); } void probe_free(T *t){ (void)t; }" },
    // The keeper must be a handle this routine is lent: a scalar has no
    // release to tie the closure's life to.
    Shape { name: "callback_kept_by_non_handle",
        verdict: Verdict::Refused("is not a handle this routine borrows"),
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"f\"\n\
                  callback_context = \"c\"\ncallback_kept_by = \"n\"\n",
        header: "int32_t probe(int32_t n, int32_t (*f)(void *, int32_t), void *c);",
        defs: "int32_t probe(int32_t n, int32_t (*f)(void*,int32_t), void *c){ return f(c,n); }" },

    // Found by its keeper: the callback's first parameter is the keeper's
    // own handle, as `lua_CFunction` receives its state. Nothing is hidden
    // from the closure; the handle is the key and an argument.
    Shape { name: "callback_context_keeper", verdict: Verdict::Binds,
        overlay: "[handle.T]\ndestroy = \"probe_free\"\n\n\
                  [routine.probe_make]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"produces\"\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n\
                  callback = \"f\"\ncallback_context = \"keeper\"\ncallback_kept_by = \"t\"\n\n\
                  [routine.probe_free]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"consumes\"\n",
        header: "typedef struct T T; T *probe_make(void); int32_t probe(T *t, int32_t (*f)(T *, int32_t)); void probe_free(T *t);",
        defs: "struct T { int x; }; T *probe_make(void){ static struct T t; return &t; } int32_t probe(T *t, int32_t (*f)(T*,int32_t)){ return f(t,1); } void probe_free(T *t){ (void)t; }" },
    // A keeper-found callback whose first parameter is not that handle has
    // nothing to be found by.
    Shape { name: "callback_context_keeper_not_first",
        verdict: Verdict::Refused("must be a handle of the keeper"),
        overlay: "[handle.T]\ndestroy = \"probe_free\"\n\n\
                  [routine.probe_make]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"produces\"\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n\
                  callback = \"f\"\ncallback_context = \"keeper\"\ncallback_kept_by = \"t\"\n\n\
                  [routine.probe_free]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"consumes\"\n",
        header: "typedef struct T T; T *probe_make(void); int32_t probe(T *t, int32_t (*f)(int32_t)); void probe_free(T *t);",
        defs: "struct T { int x; }; T *probe_make(void){ static struct T t; return &t; } int32_t probe(T *t, int32_t (*f)(int32_t)){ return f(1); } void probe_free(T *t){ (void)t; }" },
    // A nulled function pointer: the provider's null for the slot is `None`.
    Shape { name: "pass_null_function_pointer", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\npass_null = [\"f\"]\n",
        header: "int32_t probe(int32_t v, int32_t (*f)(int32_t));",
        defs: "int32_t probe(int32_t v, int32_t (*f)(int32_t)){ return f ? f(v) : v; }" },

    // Found through the keeper's user data: the callback's first parameter is
    // a `void *` the provider fills from a slot another routine installs, and
    // the keeper's domain names that routine. FOL owns the slot.
    Shape { name: "callback_context_via_setter", verdict: Verdict::Binds,
        overlay: "[handle.T]\ndestroy = \"probe_free\"\ncontext_setter = \"probe_set_user\"\n\n\
                  [routine.probe_make]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"produces\"\n\n\
                  [routine.probe_set_user]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n\
                  callback = \"f\"\ncallback_context = \"keeper\"\ncallback_kept_by = \"t\"\n\n\
                  [routine.probe_free]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"consumes\"\n",
        header: "typedef struct T T; T *probe_make(void); void probe_set_user(T *t, void *u); int32_t probe(T *t, int32_t (*f)(void *, int32_t)); void probe_free(T *t);",
        defs: "struct T { void *u; }; T *probe_make(void){ static struct T t; return &t; } void probe_set_user(T *t, void *u){ t->u = u; } int32_t probe(T *t, int32_t (*f)(void*,int32_t)){ return f(t->u,1); } void probe_free(T *t){ (void)t; }" },
    // The same callback with no setter declared has nothing to be found by.
    Shape { name: "callback_context_via_setter_undeclared",
        verdict: Verdict::Refused("must be a handle of the keeper"),
        overlay: "[handle.T]\ndestroy = \"probe_free\"\n\n\
                  [routine.probe_make]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"produces\"\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n\
                  callback = \"f\"\ncallback_context = \"keeper\"\ncallback_kept_by = \"t\"\n\n\
                  [routine.probe_free]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"consumes\"\n",
        header: "typedef struct T T; T *probe_make(void); int32_t probe(T *t, int32_t (*f)(void *, int32_t)); void probe_free(T *t);",
        defs: "struct T { void *u; }; T *probe_make(void){ static struct T t; return &t; } int32_t probe(T *t, int32_t (*f)(void*,int32_t)){ return f(t->u,1); } void probe_free(T *t){ (void)t; }" },
    // A setter that takes anything but the handle and a `void *` cannot be
    // handed the keeper's address.
    Shape { name: "context_setter_wrong_shape",
        verdict: Verdict::Refused("context setter of handle domain"),
        overlay: "[handle.T]\ndestroy = \"probe_free\"\ncontext_setter = \"probe_set_user\"\n\n\
                  [routine.probe_make]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"produces\"\n\n\
                  [routine.probe_set_user]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n\n\
                  [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n\n\
                  [routine.probe_free]\nerror = \"infallible\"\nhandle = \"T\"\n\
                  handle_role = \"consumes\"\n",
        header: "typedef struct T T; T *probe_make(void); void probe_set_user(T *t, int32_t u); int32_t probe(T *t); void probe_free(T *t);",
        defs: "struct T { int u; }; T *probe_make(void){ static struct T t; return &t; } void probe_set_user(T *t, int32_t u){ t->u = u; } int32_t probe(T *t){ return t->u; } void probe_free(T *t){ (void)t; }" },

    // ---- text inside callback signatures --------------------------------
    // A `const char *` position of the callback, named by position because a
    // function pointer's parameters have no names, reaches the closure as a
    // copy: the provider's bytes may not outlive the invocation.
    Shape { name: "callback_string_param", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"f\"\n\
                  callback_context = \"c\"\ncallback_strings = [1]\n",
        header: "int32_t probe(int32_t (*f)(void *, const char *), void *c);",
        defs: "int32_t probe(int32_t (*f)(void*,const char*), void *c){ return f(c,\"x\"); }" },
    // A position that is not text has no copy to hand over.
    Shape { name: "callback_string_not_text",
        verdict: Verdict::Refused("is not a `const char *`"),
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"f\"\n\
                  callback_context = \"c\"\ncallback_strings = [1]\n",
        header: "int32_t probe(int32_t (*f)(void *, int32_t), void *c);",
        defs: "int32_t probe(int32_t (*f)(void*,int32_t), void *c){ return f(c,1); }" },
    // The hidden context is not the closure's to receive, as text or as
    // anything else.
    Shape { name: "callback_string_context",
        verdict: Verdict::Refused("is not a `const char *`"),
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"f\"\n\
                  callback_context = \"c\"\ncallback_strings = [0]\n",
        header: "int32_t probe(int32_t (*f)(const char *, int32_t), const char *c);",
        defs: "int32_t probe(int32_t (*f)(const char*,int32_t), const char *c){ return f(c,1); }" },

    // A NULL-terminated list of text -- a parser's attribute pairs -- reaches
    // the closure as a vector of its own strings.
    Shape { name: "callback_string_list_param", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"f\"\n\
                  callback_context = \"c\"\ncallback_string_lists = [1]\n",
        header: "int32_t probe(int32_t (*f)(void *, const char **), void *c);",
        defs: "int32_t probe(int32_t (*f)(void*,const char**), void *c){ const char *l[] = {\"x\", 0}; return f(c,l); }" },
    // A single string is not a list of them.
    Shape { name: "callback_string_list_not_list",
        verdict: Verdict::Refused("a list of text"),
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = \"f\"\n\
                  callback_context = \"c\"\ncallback_string_lists = [1]\n",
        header: "int32_t probe(int32_t (*f)(void *, const char *), void *c);",
        defs: "int32_t probe(int32_t (*f)(void*,const char*), void *c){ return f(c,\"x\"); }" },

    // ---- several callbacks in one routine --------------------------------
    // Two function pointers sharing one context, as expat's paired element
    // handlers do. Each gets its own trampoline; the context is one slot.
    Shape { name: "callback_pair", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = [\"f\", \"g\"]\n\
                  callback_context = \"c\"\n",
        header: "int32_t probe(int32_t (*f)(void *, int32_t), int32_t (*g)(void *, int32_t), void *c);",
        defs: "int32_t probe(int32_t (*f)(void*,int32_t), int32_t (*g)(void*,int32_t), void *c){ return f(c,1) + g(c,2); }" },
    // A text position one of the pair lacks is not that one's to refuse.
    Shape { name: "callback_pair_uneven_text", verdict: Verdict::Binds,
        overlay: "[routine.probe]\nerror = \"infallible\"\ncallback = [\"f\", \"g\"]\n\
                  callback_context = \"c\"\ncallback_strings = [1]\n",
        header: "int32_t probe(int32_t (*f)(void *, const char *), int32_t (*g)(void *), void *c);",
        defs: "int32_t probe(int32_t (*f)(void*,const char*), int32_t (*g)(void*), void *c){ return f(c,\"x\") + g(c); }" },

    // ---- opaque address tokens -------------------------------------------
    // A record's private pointer -- `lua_Debug`'s `struct CallInfo *` -- is a
    // field with an address and a size FOL never reads through.
    Shape { name: "record_opaque_pointer_field", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "struct Priv; struct R { int32_t a; struct Priv *p; int32_t b; }; int32_t probe(const struct R *r);",
        defs: "int32_t probe(const struct R *r){ return r->a + r->b; }" },

    // ---- refused for stated reasons --------------------------------------
    Shape { name: "variadic",
        verdict: Verdict::Refused("variadic"), overlay: INFALLIBLE,
        header: "int32_t probe(int32_t count, ...);", defs: "int32_t probe(int32_t count, ...){ return count; }" },
    Shape { name: "long_double",
        verdict: Verdict::Refused("long double"), overlay: INFALLIBLE,
        header: "long double probe(long double v);", defs: "long double probe(long double v){ return v; }" },
    Shape { name: "volatile_parameter",
        verdict: Verdict::Refused(""), overlay: INFALLIBLE,
        header: "int32_t probe(volatile int32_t v);", defs: "int32_t probe(volatile int32_t v){ return v; }" },
    // A function pointer handed back -- `lua_atpanic` returns the previous
    // handler -- is an address token: `Option<fn>` in the raw crate, cast to a
    // raw pointer without transmute. FOL holds it and hands it on, never calls.
    Shape { name: "function_pointer_result", verdict: Verdict::Binds, overlay: INFALLIBLE,
        header: "typedef int32_t (*fp)(int32_t); fp probe(int32_t v);",
        defs: "static int32_t helper(int32_t v){ return v; } fp probe(int32_t v){ (void)v; return helper; }" },
    Shape { name: "array_parameter",
        verdict: Verdict::BindsButUnusable("an array decays before FOL sees it", "uses a pointer type"), overlay: INFALLIBLE,
        header: "int32_t probe(int32_t values[10]);", defs: "int32_t probe(int32_t values[10]){ return values[0]; }" },
];

/// Every `Binds` row, grouped by what a caller does with it.
///
/// Each family has at least one row in [`CALLS`] that a FOL program calls and
/// whose C-computed answer it prints.
const FAMILIES: &[(&str, &[&str])] = &[
    (
        "scalars",
        &[
            "scalar_widths",
            "size_t_param",
            "many_params",
            "void_result",
            "typedef_scalar",
            "abi_neutral_function_attributes_are_inert",
            "extern_gnu_inline_function",
            "pragma_pack_elsewhere_in_the_header",
            "computed_include",
        ],
    ),
    (
        "enums",
        &[
            "enum_explicit_values",
            "enum_aliased_to_sibling",
            "typedef_enum",
            "deprecated_attribute_is_inert",
            "shift_and_bitwise_enumerators",
            "character_tag_enumerators",
        ],
    ),
    (
        "records by value",
        &[
            "typedef_named_struct",
            "typedef_anon_struct",
            "struct_by_value",
            "struct_by_pointer_beside_by_value",
            "struct_nested_field",
            "struct_nested_unsorted",
            "struct_array_field",
            "struct_array_field_unsorted",
            "struct_enum_field",
        ],
    ),
    (
        "records returned by value",
        &[
            "struct_returned_by_value",
            "struct_returned_nested_unsorted",
        ],
    ),
    (
        "records by address",
        &[
            "struct_by_const_pointer",
            "struct_by_mut_pointer",
            "struct_function_pointer_field",
            "struct_self_referential",
            "record_opaque_pointer_field",
            "record_with_discriminated_union",
            "sizeof_array_bound",
            "pointer_to_function_typedef_field",
            "aligned_record_under_pack",
            "derived_record_for_its_base",
            "top_level_union_by_pointer",
            "callback_field_with_array_parameter",
        ],
    ),
    (
        "records written under a status",
        &["status_record_out_parameter", "status_record_out_unsorted"],
    ),
    (
        "text",
        &["declared_string_result", "handle_beside_declared_string"],
    ),
    (
        "buffers",
        &[
            "buffer_pair_signed_length",
            "buffer_pair_const",
            "buffer_pair_mutable",
            "void_pointer_byte_buffer",
            "two_buffer_pairs",
            "written_buffer_with_count_pointer",
            "handle_list_with_count",
        ],
    ),
    (
        "owned handles",
        &[
            "handle_bare_struct",
            "handle_typedef_same_name",
            "handle_typedef_other_name",
            "handle_complete_struct_with_volatile_field",
            "handle_typedef_void",
            "handle_consumed_through_its_address",
            "handle_typedef_to_pointer",
            "handle_beside_nulled_slot",
            "handle_borrowed_second_domain",
            "handle_two_borrows",
            "handle_callback_returns_handle",
            "handle_fields_without_a_record",
        ],
    ),
    (
        "borrow-only handles",
        &[
            "handle_borrow_only_domain",
            "singleton_getter_returns_borrow_handle",
            "borrow_only_domain_named_by_its_pointer_typedef",
            "handle_scalar_field",
            "handle_field_to_a_borrow_only_domain",
        ],
    ),
    (
        "null slots",
        &[
            "pass_null_pointer_to_pointer",
            "pass_null_function_pointer",
            "pass_null_opaque_handle_parameter",
        ],
    ),
    (
        "call-scoped callbacks",
        &[
            "callback_inline_context_first",
            "callback_typedef",
            "callback_typedef_context",
            "callback_context_last",
            "callback_context_last_after_a_pointer",
            "callback_no_context",
            "callback_unnamed_parameters",
            "callback_pair",
            "callback_pair_uneven_text",
            "callback_string_param",
            "callback_string_list_param",
            "callback_table_parameter",
        ],
    ),
    (
        "kept callbacks",
        &[
            "callback_kept_by_handle",
            "callback_context_keeper",
            "callback_context_via_setter",
            "callback_kept_by_a_caller_owned_record",
            "release_of_what_a_record_keeps",
        ],
    ),
    ("address tokens", &["function_pointer_result"]),
];

/// A row that calls what it binds and checks the answer C computed.
struct Call {
    /// The `Binds` row whose header and overlay the call uses.
    shape: &'static str,
    /// Declarations replacing the row's, when the row alone has no routine
    /// that hands back something to check.
    header: Option<&'static str>,
    overlay: Option<&'static str>,
    /// A provider that computes, replacing the row's placeholder bodies.
    defs: Option<&'static str>,
    /// The body of `main`.
    main: &'static str,
    /// Every line `main` prints, in order.
    prints: &'static [&'static str],
}

/// The calls. Each answer is one only C's arithmetic produces, so a value that
/// crossed in the wrong field, width, or order prints something else.
const CALLS: &[Call] = &[
    // ---- scalars ----------------------------------------------------------
    Call { shape: "many_params", header: None, overlay: None,
        defs: Some("int32_t probe(int32_t a,int32_t b,int32_t c,int32_t d,int32_t e,int32_t f,int32_t g,int32_t h){ \
                    return a*10000000+b*1000000+c*100000+d*10000+e*1000+f*100+g*10+h; }"),
        main: "    .echo(prb::probe(1, 2, 3, 4, 5, 6, 7, 8));\n",
        prints: &["12345678"] },
    Call { shape: "scalar_widths", header: None, overlay: None, defs: None,
        main: "    .echo(prb::probe(200, 60000, 4000000000));\n",
        prints: &["4000060200"] },
    // ---- enums ------------------------------------------------------------
    Call { shape: "enum_aliased_to_sibling", header: None, overlay: None,
        defs: Some("enum E probe(int32_t v){ return v > 0 ? B : D; }"),
        main: "    .echo(prb::probe(1));\n    .echo(prb::probe(0));\n",
        prints: &["5", "-3"] },
    // ---- records by value -------------------------------------------------
    Call { shape: "struct_nested_unsorted", header: None, overlay: None, defs: None,
        main: "    var inner: prb::I = { zulu = 1, bravo = 2 };\n\
               \x20   var outer: prb::O = { nested = inner, yankee = 3, alpha = 4 };\n\
               \x20   .echo(prb::probe(outer));\n",
        prints: &["1234"] },
    Call { shape: "typedef_anon_struct", header: None, overlay: None,
        defs: Some("int32_t probe(S_t s){ return s.a + 1; }"),
        main: "    var s: prb::S_t = { a = 41 };\n    .echo(prb::probe(s));\n",
        prints: &["42"] },
    // An inline array between two fields declared out of order.
    Call { shape: "struct_array_field_unsorted", header: None, overlay: None, defs: None,
        main: "    var s: prb::S = { zulu = 5, name = {1, 0, 0, 0, 0, 0, 0, 2}, alpha = 4 };\n\
               \x20   .echo(prb::probe(s));\n",
        prints: &["507"] },
    // ---- records returned by value -----------------------------------------
    // Declared out of alphabetical order at both levels, where FOL lowers
    // record fields alphabetically.
    Call { shape: "struct_returned_nested_unsorted", header: None, overlay: None, defs: None,
        main: "    var o: prb::O = prb::probe(10);\n\
               \x20   .echo(o.nested.zulu);\n    .echo(o.nested.bravo);\n\
               \x20   .echo(o.yankee);\n    .echo(o.alpha);\n",
        prints: &["10", "11", "12", "13"] },
    Call { shape: "struct_returned_by_value", header: None, overlay: None,
        defs: Some("struct P probe(int32_t v){ struct P p = { v, v * 2 }; return p; }"),
        main: "    var p: prb::P = prb::probe(21);\n    .echo(p.x);\n    .echo(p.y);\n",
        prints: &["21", "42"] },
    // ---- records by address -----------------------------------------------
    Call { shape: "struct_by_const_pointer", header: None, overlay: None,
        defs: Some("int32_t probe(const struct S *s){ return s->a * 10 + s->b; }"),
        main: "    var s: prb::S = { a = 4, b = 2 };\n    .echo(prb::probe([bor]s));\n",
        prints: &["42"] },
    Call { shape: "struct_by_mut_pointer", header: None, overlay: None,
        defs: Some("void probe(struct S *s){ s->a = s->b * 2; }"),
        main: "    var s: prb::S = { a = 0, b = 21 };\n    prb::probe([mut, bor]s);\n\
               \x20   .echo(s.a);\n    .echo(s.b);\n",
        prints: &["42", "21"] },
    Call { shape: "top_level_union_by_pointer", header: None, overlay: None,
        defs: Some("int32_t probe(union E *e){ return (int32_t)e->type * 6; }"),
        main: "    var e: prb::E = { type = 7 };\n    .echo(prb::probe([mut, bor]e));\n",
        prints: &["42"] },
    Call { shape: "derived_record_for_its_base", header: None, overlay: None,
        defs: Some("int32_t probe(struct B *b){ return b->k * 2; }"),
        main: "    var d: prb::D = { k = 21, extra = 5 };\n    .echo(prb::probe([mut, bor]d));\n",
        prints: &["42"] },
    // ---- records written under a status -----------------------------------
    // The failing status writes the out-record too, and FOL must not read it.
    Call { shape: "status_record_out_unsorted", header: None, overlay: None,
        defs: Some("int32_t probe(int32_t v, struct S *out){ out->zebra = v; out->alpha = v + 1; \
                    return v < 0 ? 1 : 0; }"),
        main: "    var fallback: prb::S = { zebra = 0, alpha = 0 };\n\
               \x20   var s: prb::S = prb::probe(5) || fallback;\n\
               \x20   .echo(s.zebra);\n    .echo(s.alpha);\n\
               \x20   var refused: prb::S = prb::probe(-9) || fallback;\n\
               \x20   .echo(refused.zebra);\n",
        prints: &["5", "6", "0"] },
    // ---- text ---------------------------------------------------------------
    Call { shape: "declared_string_result", header: None, overlay: None,
        defs: Some("const char *probe(int32_t v){ return v ? \"yes\" : \"no\"; }"),
        main: "    .echo(prb::probe(1));\n    .echo(prb::probe(0));\n",
        prints: &["yes", "no"] },
    Call { shape: "handle_beside_declared_string", header: None, overlay: None,
        defs: Some("#include <stdlib.h>\nstruct T { int32_t v; }; \
                    T *make(void){ T *t = malloc(sizeof *t); t->v = 2; return t; } \
                    const char *probe(T *t, const char *s){ return s + t->v; } \
                    void probe_free(T *t){ free(t); }"),
        main: "    var t: prb::T = prb::make();\n    var word: str = \"hello\";\n\
               \x20   .echo(prb::probe([bor]t, [bor]word));\n    prb::probe_free([mov]t);\n",
        prints: &["llo"] },
    // ---- buffers ------------------------------------------------------------
    Call { shape: "buffer_pair_signed_length", header: None, overlay: None,
        defs: Some("uint32_t probe(const uint8_t *b, int n){ uint32_t s = 0; \
                    for (int i = 0; i < n; i++) s = s * 10 + b[i]; return s; }"),
        main: "    var bytes: vec[u8] = {1, 2, 3};\n    .echo(prb::probe([bor]bytes));\n",
        prints: &["123"] },
    Call { shape: "buffer_pair_mutable", header: None, overlay: None,
        defs: Some("void probe(uint8_t *b, size_t n){ for (size_t i = 0; i < n; i++) b[i] = (uint8_t)(i * 3); }"),
        main: "    var b: vec[u8] = {9, 9, 9};\n    prb::probe([mut, bor]b);\n\
               \x20   .echo(b[1]);\n    .echo(b[2]);\n",
        prints: &["3", "6"] },
    Call { shape: "two_buffer_pairs", header: None, overlay: None,
        defs: Some("int32_t probe(uint8_t *out, size_t out_len, const uint8_t *in, size_t in_len){ \
                    for (size_t i = 0; i < out_len && i < in_len; i++) out[i] = in[in_len - 1 - i]; \
                    return (int32_t)(out_len * 10 + in_len); }"),
        main: "    var out: vec[u8] = {0, 0};\n    var src: vec[u8] = {7, 8, 9};\n\
               \x20   .echo(prb::probe([mut, bor]out, [bor]src));\n\
               \x20   .echo(out[0]);\n    .echo(out[1]);\n",
        prints: &["23", "9", "8"] },
    Call { shape: "written_buffer_with_count_pointer", header: None, overlay: None,
        defs: Some("int32_t probe(uint8_t *out, unsigned int *n){ \
                    out[0] = 9; out[1] = 8; out[2] = 7; *n = 3; return 0; }"),
        main: "    var out: vec[u8] = {0, 0, 0, 0, 0, 0, 0, 0};\n\
               \x20   var status: i32 = prb::probe([mut, bor]out);\n\
               \x20   .echo(.len(out));\n    .echo(out[2]);\n",
        prints: &["3", "7"] },
    // ---- owned handles ------------------------------------------------------
    Call { shape: "handle_typedef_to_pointer", header: None, overlay: None,
        defs: Some("#include <stdlib.h>\nstruct S { int32_t v; }; \
                    T make(void){ T t = malloc(sizeof *t); t->v = 42; return t; } \
                    int32_t probe(T t){ return t->v; } void probe_free(T t){ free(t); }"),
        main: "    var t: prb::T = prb::make();\n\
               \x20   var got: int[32] = prb::probe([bor]t);\n\
               \x20   prb::probe_free([mov]t);\n    .echo(got);\n",
        prints: &["42"] },
    // ffmpeg's destroy through the handle's address; a count the row adds
    // shows the release really ran.
    Call { shape: "handle_consumed_through_its_address",
        header: Some("typedef struct T T; T *probe(int32_t s); void probe_free(T **t); \
                      int32_t live(void);"),
        overlay: Some("[handle.T]\ndestroy = \"probe_free\"\n\n\
                       [routine.probe]\nerror = \"infallible\"\nhandle = \"T\"\n\
                       handle_role = \"produces\"\n\n[routine.probe_free]\nerror = \"infallible\"\n\
                       handle = \"T\"\nhandle_role = \"consumes\"\n\n\
                       [routine.live]\nerror = \"infallible\"\n"),
        defs: Some("#include <stdlib.h>\nstruct T { int32_t v; }; static int32_t count; \
                    T *probe(int32_t s){ T *t = malloc(sizeof *t); t->v = s; count++; return t; } \
                    void probe_free(T **t){ free(*t); *t = 0; count--; } \
                    int32_t live(void){ return count; }"),
        main: "    var t: prb::T = prb::probe(3);\n    .echo(prb::live());\n\
               \x20   prb::probe_free([mov]t);\n    .echo(prb::live());\n",
        prints: &["1", "0"] },
    // ---- borrow-only handles ----------------------------------------------
    // The row declares the getter and the domain's field; a producer is added
    // so there is something to borrow.
    Call { shape: "handle_scalar_field",
        header: Some("struct S { int32_t v; double w; }; typedef struct S *T; \
                      T get(int32_t v); int32_t probe(T t);"),
        overlay: Some("[handle.T]\nrecord = \"T\"\nfields = [\"v\", \"w\"]\n\n\
                       [routine.get]\nerror = \"infallible\"\nhandle = \"T\"\n\
                       handle_role = \"produces\"\n\n\
                       [routine.probe]\nerror = \"infallible\"\nhandle_borrows = [\"t\"]\n"),
        defs: Some("static struct S one; T get(int32_t v){ one.v = v; one.w = 0.5; return &one; } \
                    int32_t probe(T t){ return t->v * 2; }"),
        main: "    var t: prb::T = prb::get(21);\n\
               \x20   .echo(prb::probe([bor]t));\n    .echo(prb::T_v([bor]t));\n",
        prints: &["42", "21"] },
    // ---- null slots ---------------------------------------------------------
    Call { shape: "pass_null_pointer_to_pointer", header: None, overlay: None,
        defs: Some("int32_t probe(int32_t v, const char **tail){ return tail ? -1 : v * 2; }"),
        main: "    .echo(prb::probe(21));\n",
        prints: &["42"] },
    Call { shape: "pass_null_function_pointer", header: None, overlay: None,
        defs: Some("int32_t probe(int32_t v, int32_t (*f)(int32_t)){ return f ? -1 : v + 1; }"),
        main: "    .echo(prb::probe(41));\n",
        prints: &["42"] },
    Call { shape: "pass_null_opaque_handle_parameter", header: None, overlay: None,
        defs: Some("#include <stdlib.h>\nstruct T { int32_t v; }; struct E { int32_t w; }; \
                    T *make(void){ T *t = malloc(sizeof *t); t->v = 42; return t; } \
                    int32_t probe(T *ctx, E *impl){ return impl ? -1 : ctx->v; } \
                    void probe_free(T *t){ free(t); }"),
        main: "    var t: prb::T = prb::make();\n    .echo(prb::probe([bor]t));\n\
               \x20   prb::probe_free([mov]t);\n",
        prints: &["42"] },
    // ---- call-scoped callbacks --------------------------------------------
    Call { shape: "callback_context_last", header: None, overlay: None,
        defs: Some("int32_t probe(int32_t (*f)(int32_t, void *), void *c){ \
                    return f(1, c) + f(2, c) * 10; }"),
        main: "    .echo(prb::probe(fun(v: int[32]): int[32] = { return v * 2; }));\n",
        prints: &["42"] },
    Call { shape: "callback_pair", header: None, overlay: None, defs: None,
        main: "    .echo(prb::probe(fun(v: int[32]): int[32] = { return v + 10; }, \
               fun(v: int[32]): int[32] = { return v * 100; }));\n",
        prints: &["211"] },
    Call { shape: "callback_string_param", header: None, overlay: None,
        defs: Some("int32_t probe(int32_t (*f)(void*,const char*), void *c){ \
                    return f(c, \"abc\") * 10 + f(c, \"de\"); }"),
        main: "    .echo(prb::probe(pro(s: str): int[32] = {\n\
               \x20       .echo(s);\n        return 4;\n    }));\n",
        prints: &["abc", "de", "44"] },
    Call { shape: "callback_string_list_param", header: None, overlay: None,
        defs: Some("int32_t probe(int32_t (*f)(void*,const char**), void *c){ \
                    const char *l[] = {\"x\", \"yz\", 0}; return f(c, l) * 10; }"),
        main: "    .echo(prb::probe(pro(items: vec[str]): int[32] = {\n\
               \x20       .echo(.len(items));\n        .echo(items[1]);\n        return 5;\n    }));\n",
        prints: &["2", "yz", "50"] },
    Call { shape: "callback_no_context", header: None, overlay: None,
        defs: Some("int32_t probe(int32_t (*f)(int32_t)){ return f(20) + f(1); }"),
        main: "    .echo(prb::probe(fun(v: int[32]): int[32] = { return v * 2; }));\n",
        prints: &["42"] },
    // ---- kept callbacks -----------------------------------------------------
    Call { shape: "callback_context_keeper", header: None, overlay: None,
        defs: Some("struct T { int x; }; T *probe_make(void){ static struct T t; t.x = 40; return &t; } \
                    int32_t probe(T *t, int32_t (*f)(T*,int32_t)){ return f(t, 2); } \
                    void probe_free(T *t){ (void)t; }"),
        main: "    var t: prb::T = prb::probe_make();\n\
               \x20   var got: int[32] = prb::probe([bor]t, fun(h: prb::T[bor], v: int[32]): int[32] = {\n\
               \x20       return v + 40;\n    });\n\
               \x20   prb::probe_free([mov]t);\n    .echo(got);\n",
        prints: &["42"] },
    Call { shape: "callback_context_via_setter", header: None, overlay: None,
        defs: Some("struct T { void *u; }; T *probe_make(void){ static struct T t; return &t; } \
                    void probe_set_user(T *t, void *u){ t->u = u; } \
                    int32_t probe(T *t, int32_t (*f)(void*,int32_t)){ return f(t->u, 1) + f(t->u, 20); } \
                    void probe_free(T *t){ t->u = 0; }"),
        main: "    var t: prb::T = prb::probe_make();\n\
               \x20   .echo(prb::probe([bor]t, fun(v: int[32]): int[32] = { return v * 2; }));\n\
               \x20   prb::probe_free([mov]t);\n",
        prints: &["42"] },
    // ---- address tokens -----------------------------------------------------
    // A function pointer handed back is a token FOL holds and hands on. The
    // record carries it back to C, which calls it.
    Call { shape: "function_pointer_result",
        header: Some("typedef int32_t (*fp)(int32_t); struct H { fp f; int32_t v; }; \
                      fp probe(int32_t v); int32_t run(const struct H *h);"),
        overlay: Some("[routine.probe]\nerror = \"infallible\"\n\n\
                       [routine.run]\nerror = \"infallible\"\n"),
        defs: Some("static int32_t twice(int32_t v){ return v * 2; } \
                    fp probe(int32_t v){ (void)v; return twice; } \
                    int32_t run(const struct H *h){ return h->f ? h->f(h->v) : -1; }"),
        main: "    var h: prb::H = { f = prb::probe(0), v = 21 };\n\
               \x20   .echo(prb::run([bor]h));\n",
        prints: &["42"] },
];

fn overlay_spec_to_build_fields(spec: &str) -> String {
    enum Section {
        Handle,
        Buffer,
        Routine,
    }
    let mut handles: Vec<(String, Vec<String>)> = Vec::new();
    let mut buffers: Vec<(String, Vec<String>)> = Vec::new();
    let mut routines: Vec<(String, Vec<String>)> = Vec::new();
    let mut current: Option<Section> = None;

    for raw in spec.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("[handle.")
            .and_then(|s| s.strip_suffix(']'))
        {
            handles.push((rest.to_string(), Vec::new()));
            current = Some(Section::Handle);
        } else if let Some(rest) = line
            .strip_prefix("[buffer.")
            .and_then(|s| s.strip_suffix(']'))
        {
            buffers.push((rest.to_string(), Vec::new()));
            current = Some(Section::Buffer);
        } else if let Some(rest) = line
            .strip_prefix("[routine.")
            .and_then(|s| s.strip_suffix(']'))
        {
            routines.push((rest.to_string(), Vec::new()));
            current = Some(Section::Routine);
        } else if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            let value = value.trim().replace('[', "{ ").replace(']', " }");
            let entry = format!("{key} = {value}");
            match &current {
                Some(Section::Handle) => handles.last_mut().expect("handle").1.push(entry),
                Some(Section::Buffer) => buffers.last_mut().expect("buffer").1.push(entry),
                Some(Section::Routine) => routines.last_mut().expect("routine").1.push(entry),
                None => panic!("overlay field outside section: {line}"),
            }
        }
    }

    let format_map = |label: &str, items: &[(String, Vec<String>)]| -> String {
        if items.is_empty() {
            return String::new();
        }
        let entries = items
            .iter()
            .map(|(name, fields)| format!("            {name} = {{ {} }},", fields.join(", ")))
            .collect::<Vec<_>>()
            .join("\n");
        format!("        {label} = {{\n{entries}\n        }},\n")
    };

    format!(
        "{}{}{}",
        format_map("handles", &handles),
        format_map("buffers", &buffers),
        format_map("routines", &routines),
    )
}

fn write_shape_build_fol(root: &Path, overlay_spec: &str) {
    let fields = overlay_spec_to_build_fields(overlay_spec);
    std::fs::write(
        root.join("build.fol"),
        format!(
            r#"pro[] build(): non = {{
    var build = .build();
    build.meta({{
        name = "shape_app", version = "0.1.0",
        description = "one construct, mounted", license = "MIT",
    }});
    build.add_dep({{ alias = "std", source = "internal", target = "standard" }});
    var graph = build.graph();
    var app = graph.add_exe({{
        name = "shape_app", root = "src/main.fol", fol_model = "memo",
    }});
    var header = graph.file_from_root("native/probe.h");
    var provider = graph.file_from_root("native/libprobe.a");
    app.add_c_import({{
        alias = "probe",
        header = header,
        provider = provider,
        provider_kind = "static",
{fields}    }});
    graph.install(app);
    return;
}};
"#
        ),
    )
    .expect("build.fol writable");
}

/// Bind one shape and report what happened.
fn bind_shape(root: &Path, shape: &Shape, compiler: &str, temp: &Path) -> (bool, String) {
    let native = root.join("native");
    let src = root.join("src");
    std::fs::create_dir_all(&native).expect("native directory");
    std::fs::create_dir_all(&src).expect("src directory");
    if !src.join("main.fol").exists() {
        std::fs::write(src.join("main.fol"), "pro[] main(): int = { return 0; };\n")
            .expect("stub main.fol writable");
    }
    write_shape_build_fol(root, shape.overlay);
    std::fs::write(
        native.join("probe.h"),
        format!(
            "#ifndef P_H\n#define P_H\n#include <stdint.h>\n#include <stddef.h>\n{}\n#endif\n",
            shape.header
        ),
    )
    .expect("header writable");
    std::fs::write(
        native.join("probe.c"),
        format!("#include \"probe.h\"\n{}\n", shape.defs),
    )
    .expect("source writable");

    let object = native.join("probe.o");
    let compiled = Command::new(compiler)
        .arg("-c")
        .arg("-o")
        .arg(&object)
        .arg(native.join("probe.c"))
        .output()
        .expect("the C compiler should run");
    assert!(
        compiled.status.success(),
        "{}: the construct must be valid C, or the row tests nothing:\n{}",
        shape.name,
        String::from_utf8_lossy(&compiled.stderr)
    );
    assert!(
        Command::new("ar")
            .arg("rcs")
            .arg(native.join("libprobe.a"))
            .arg(&object)
            .status()
            .expect("ar should run")
            .success(),
        "{}: the provider should archive",
        shape.name
    );

    let output = Command::new(folc())
        .args([
            "tool",
            "bind",
            "c",
            "--alias",
            "probe",
            "--target",
            "x86_64-unknown-linux-gnu",
        ])
        .current_dir(root)
        .env("FOL_INTEROP_GCC", compiler)
        .env("FOL_INTEROP_TEMP", temp)
        .output()
        .expect("folc should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    (output.status.success(), text)
}

/// Whether a FOL package can mount what the bind produced.
fn mounts(root: &Path, compiler: &str, temp: &Path) -> (bool, String) {
    build_package(
        root,
        compiler,
        temp,
        "    var shown: int = std::io::echo_int(0);\n",
    )
}

/// Build a package that mounts the bound alias, with `body` as `main`'s body.
fn build_package(root: &Path, compiler: &str, temp: &Path, body: &str) -> (bool, String) {
    write_package(
        root,
        &format!(
            "use std: pkg = {{\"std\"}};\nuse prb: pkg = {{\"probe\"}};\n\n\
             pro[] main(): int = {{\n{body}    return 0;\n}};\n"
        ),
    );
    folc_in(root, compiler, temp, "build")
}

/// Write `main` as the package's entry source, preserving the `build.fol` that
/// `bind_shape` wrote.
fn write_package(root: &Path, main: &str) {
    let src = root.join("src");
    std::fs::create_dir_all(&src).expect("src directory");
    std::fs::write(src.join("main.fol"), main).expect("main.fol writable");
}

/// Run `fol code <verb>` in the package and report its success and output.
fn folc_in(root: &Path, compiler: &str, temp: &Path, verb: &str) -> (bool, String) {
    let output = Command::new(folc())
        .args(["code", verb, "--package-store-root"])
        .arg(store_root())
        .current_dir(root)
        .env("FOL_INTEROP_GCC", compiler)
        .env("FOL_INTEROP_TEMP", temp)
        .output()
        .expect("folc should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    (output.status.success(), text)
}

/// The whole corpus, against what each construct should do.
#[test]
fn every_c_construct_lands_where_the_gap_plan_says() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the shape corpus");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_shapes");
    let mut wrong = Vec::new();

    for shape in SHAPES {
        let root = fixture.path().join(shape.name);
        let (ok, output) = bind_shape(&root, shape, &compiler, &temp);

        assert!(
            !output.contains("panicked") && !output.contains("RUST_BACKTRACE"),
            "{} panicked instead of reporting:\n{output}",
            shape.name
        );

        match &shape.verdict {
            Verdict::Binds | Verdict::BindsButUnusable(..) if !ok => wrong.push(format!(
                "{}: expected to bind, was refused:\n{output}",
                shape.name
            )),
            Verdict::Refused(phrase) | Verdict::Blocker(phrase) if ok => wrong.push(format!(
                "{}: expected refusal ({phrase}) but it bound. If this gap \
                 closed, move its row in this file and in plan/FINISHED/V4_GAPS.md.",
                shape.name
            )),
            Verdict::Refused(phrase) if !phrase.is_empty() && !output.contains(phrase) => wrong
                .push(format!(
                    "{}: refused, but not for {phrase:?}:\n{output}",
                    shape.name
                )),
            _ => {}
        }

        // Binding is not the gate a caller meets. Only a package proves it.
        match &shape.verdict {
            Verdict::Binds => {
                let (mounted, report) = mounts(&root, &compiler, &temp);
                if !mounted {
                    wrong.push(format!(
                        "{}: bound, then could not be mounted:\n{report}",
                        shape.name
                    ));
                }
            }
            Verdict::BindsButUnusable(why, at_mount) => {
                let (mounted, report) = mounts(&root, &compiler, &temp);
                if mounted {
                    wrong.push(format!(
                        "{}: now mounts ({why}). If this gap closed, move its row \
                         here and in plan/FINISHED/V4_GAPS.md.",
                        shape.name
                    ));
                } else if !report.contains(at_mount) {
                    wrong.push(format!(
                        "{}: refused at mount, but not for {at_mount:?}:\n{report}",
                        shape.name
                    ));
                }
            }
            _ => {}
        }
    }

    assert!(
        wrong.is_empty(),
        "the C boundary's shape moved:\n\n{}",
        wrong.join("\n\n")
    );
}

/// Every family that binds is called, and C's answer comes back.
///
/// Mounting proves a package can name the routine. This proves the call: the
/// arguments reach C where the header put them, and the result reaches FOL
/// where FOL reads it.
#[test]
fn every_shape_family_that_binds_is_called() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the shape calls");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_shape_calls");
    let wrong: Vec<String> = CALLS
        .iter()
        .enumerate()
        .filter_map(|(index, call)| {
            let root = fixture.path().join(format!("call_{index}_{}", call.shape));
            run_call(&root, call, &compiler, &temp)
                .err()
                .map(|why| format!("call {index} ({}): {why}", call.shape))
        })
        .collect();

    assert!(
        wrong.is_empty(),
        "a bound shape did not call through:\n\n{}",
        wrong.join("\n\n")
    );
}

/// The call check can fail: a provider that transposes two fields of the
/// returned record is reported, not passed.
#[test]
fn a_call_that_prints_a_transposed_record_is_reported() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the shape calls");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_shape_call_control");
    let honest = CALLS
        .iter()
        .find(|call| call.shape == "struct_returned_nested_unsorted")
        .expect("the unsorted returned record is called");
    let transposed = Call {
        defs: Some(
            "struct O probe(int32_t v){ struct O o; o.nested.zulu=v+1; o.nested.bravo=v; \
             o.yankee=v+2; o.alpha=v+3; return o; }",
        ),
        ..*honest
    };

    let why = run_call(fixture.path(), &transposed, &compiler, &temp)
        .expect_err("a transposed record must not pass the call check");
    assert!(
        why.contains("printed [\"11\", \"10\", \"12\", \"13\"]"),
        "the check should report what was printed: {why}"
    );
}

/// Bind one call's shape, build a program that calls it, run it, and compare
/// what it printed with what C must have computed.
fn run_call(root: &Path, call: &Call, compiler: &str, temp: &Path) -> Result<(), String> {
    let shape = SHAPES
        .iter()
        .find(|shape| shape.name == call.shape)
        .ok_or_else(|| format!("names no row '{}'", call.shape))?;
    let probe = Shape {
        name: shape.name,
        header: call.header.unwrap_or(shape.header),
        defs: call.defs.unwrap_or(shape.defs),
        overlay: call.overlay.unwrap_or(shape.overlay),
        verdict: Verdict::Binds,
    };

    let (ok, output) = bind_shape(root, &probe, compiler, temp);
    if !ok {
        return Err(format!("did not bind:\n{output}"));
    }
    let (built, report) = build_package(root, compiler, temp, call.main);
    if !built {
        return Err(format!(
            "did not build:\n{report}\n--- probe.h\n{}\n--- main.fol\n{}",
            std::fs::read_to_string(root.join("native/probe.h")).unwrap_or_default(),
            std::fs::read_to_string(root.join("src/main.fol")).unwrap_or_default()
        ));
    }
    let run = Command::new(root.join(".fol/install/bin/shape_app"))
        .output()
        .expect("the built program should run");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let printed: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if !run.status.success() || printed != call.prints {
        return Err(format!(
            "expected {:?}, printed {printed:?} ({}):\n{}",
            call.prints,
            run.status,
            String::from_utf8_lossy(&run.stderr)
        ));
    }
    Ok(())
}

/// Each `Binds` row is in exactly one family, and each family is called.
///
/// A row added without a family, or a family left without a call, is a
/// surface nothing has run.
#[test]
fn every_binding_family_is_called() {
    let mut wrong = Vec::new();
    for shape in SHAPES
        .iter()
        .filter(|shape| shape.verdict == Verdict::Binds)
    {
        let families: Vec<&str> = FAMILIES
            .iter()
            .filter(|(_, members)| members.contains(&shape.name))
            .map(|(family, _)| *family)
            .collect();
        if families.len() != 1 {
            wrong.push(format!("{} is in families {families:?}", shape.name));
        }
    }
    for (family, members) in FAMILIES {
        for member in *members {
            if !SHAPES
                .iter()
                .any(|shape| shape.name == *member && shape.verdict == Verdict::Binds)
            {
                wrong.push(format!("{family}: '{member}' is not a binding row"));
            }
        }
        if !CALLS.iter().any(|call| members.contains(&call.shape)) {
            wrong.push(format!("{family}: no row in CALLS calls it"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The blockers, listed on their own so the count is visible.
///
/// These are not "unsupported constructs" -- those are `Refused`, decided and
/// documented. Each of these is a shape a real C library uses and the boundary
/// should accept. The number going down is the only progress that matters.
#[test]
fn the_blocker_count_is_what_the_gap_plan_records() {
    let blockers: Vec<&str> = SHAPES
        .iter()
        .filter(|shape| matches!(shape.verdict, Verdict::Blocker(_)))
        .map(|shape| shape.name)
        .collect();
    assert_eq!(
        blockers,
        Vec::<&str>::new(),
        "plan/FINISHED/V4_GAPS.md names these blockers; this list and that one move together"
    );
}

/// The enumerators of an enum the bound surface reaches, mounted as constants.
const ENUM_HEADER: &str = "enum color { RED, GREEN = 4, BLUE = 9 };\n\
     typedef enum { DOWN = -2, FLAT = 0, UP = 2 } delta;\n\
     enum color favourite(void);\n\
     int32_t paint(enum color c);\n\
     enum color echo(enum color c);\n\
     enum color stray(void);\n\
     int32_t step(delta d);";

const ENUM_DEFS: &str = "enum color favourite(void){ return BLUE; }\n\
     int32_t paint(enum color c){ return 100 + (int32_t)c; }\n\
     enum color echo(enum color c){ return c; }\n\
     enum color stray(void){ return (enum color)77; }\n\
     int32_t step(delta d){ return (int32_t)d * 10; }";

const ENUM_OVERLAY: &str = "[routine.favourite]\nerror = \"infallible\"\n\n\
     [routine.paint]\nerror = \"infallible\"\n\n\
     [routine.echo]\nerror = \"infallible\"\n\n\
     [routine.stray]\nerror = \"infallible\"\n\n\
     [routine.step]\nerror = \"infallible\"\n";

const ENUM_MAIN: &str = r#"use std: pkg = {"std"};
use prb: pkg = {"probe"};

var chosen: u32 = prb::GREEN;

pro[] say(ok: bol, label: str): non = {
    when(ok) {
        case(true) { std::io::echo_str(label); }
        * { std::io::echo_str("WRONG"); }
    };
    return;
};

pro[] main(): non = {
    var nine: u32 = 9;
    var minus_two: i32 = -2;
    say(.eq(prb::BLUE, nine), "BLUE is 9");
    say(.eq(prb::DOWN, minus_two), "DOWN is -2");
    say(.eq(prb::favourite(), prb::BLUE), "favourite is BLUE");

    var painted: i32 = 104;
    var stepped: i32 = -20;
    say(.eq(prb::paint(prb::GREEN), painted), "paint(GREEN) is 104");
    say(.eq(prb::paint(chosen), painted), "paint(chosen) is 104");
    say(.eq(prb::step(prb::DOWN), stepped), "step(DOWN) is -20");

    var seventy_seven: u32 = 77;
    var unnamed: u32 = 42;
    var painted_unnamed: i32 = 142;
    say(.eq(prb::stray(), seventy_seven), "stray is 77");
    say(.eq(prb::echo(unnamed), unnamed), "echo(42) is 42");
    say(.eq(prb::paint(unnamed), painted_unnamed), "paint(42) is 142");
    return;
};
"#;

/// A C enum's enumerators are constants of the alias, at the values C gave
/// them, and a value naming no enumerator crosses unchanged in both directions.
#[test]
fn c_enumerators_mount_as_constants_and_other_values_cross_unchanged() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the enum constants");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_enum_constants");
    let root = fixture.path().join("enum_constants");
    let shape = Shape {
        name: "enum_constants",
        header: ENUM_HEADER,
        defs: ENUM_DEFS,
        overlay: ENUM_OVERLAY,
        verdict: Verdict::Binds,
    };
    let (bound, output) = bind_shape(&root, &shape, &compiler, &temp);
    assert!(bound, "the enum header should bind:\n{output}");

    write_package(&root, ENUM_MAIN);
    let (ran, output) = folc_in(&root, &compiler, &temp, "run");
    assert!(ran, "the enum program should run:\n{output}");
    let lines: Vec<&str> = output.lines().map(str::trim).collect();
    for expected in [
        "BLUE is 9",
        "DOWN is -2",
        "favourite is BLUE",
        "paint(GREEN) is 104",
        "paint(chosen) is 104",
        "step(DOWN) is -20",
        "stray is 77",
        "echo(42) is 42",
        "paint(42) is 142",
    ] {
        assert!(lines.contains(&expected), "missing {expected:?}:\n{output}");
    }
    assert!(!lines.contains(&"WRONG"), "a check failed:\n{output}");
}
