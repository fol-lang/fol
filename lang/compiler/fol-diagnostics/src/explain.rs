//! Extended, human-readable explanations for diagnostic codes.
//!
//! This module is the single source of truth for two things the CLI and other
//! tooling reuse:
//!
//! - [`family_for_code`]: the plain-language family (`"TYPES"`, `"NAMES"`, ...)
//!   and one-line "what this means" hint inferred from a code's letter prefix.
//!   The pretty diagnostic renderer reuses this so the family chip and the
//!   `fol code explain <CODE>` output never drift apart.
//! - [`explanation`]: a longer explanation (title + body) for the codes the
//!   compiler actually emits.
//!
//! Honesty rule: only codes that are actually constructed somewhere in the
//! compiler/runtime crates get an entry here. Every registered code is grounded
//! in a real error-construction site. The completeness test in this module
//! keeps the letter prefixes honest, and the frontend/integration tests keep
//! the shipped surface in sync.

/// Plain-language family label and a one-line hint for a diagnostic code,
/// inferred from the code's letter prefix.
///
/// The prefixes map to the compiler stage that owns them:
///
/// - `P` — parser (syntax)
/// - `R` — resolver (names/imports)
/// - `T` — typechecker (types/capabilities)
/// - `O` — ownership and borrowing
/// - `Q` — logicals (rule sets and relations)
/// - `L` — lowering (typed program -> IR)
/// - `K` — package / build-graph model
/// - `F` — frontend / build configuration
/// - `B` — backend (code generation)
/// - `C` — manifests of C imports
/// - `V` — proofs (`fol-proof`, and ghost use in exec code)
pub fn family_for_code(code: &str) -> (&'static str, &'static str) {
    // A launched program's own failing status is not a build problem, so it
    // does not inherit the `F` family line.
    if code.eq_ignore_ascii_case("F1005") {
        return (
            "PROGRAM",
            "the program built and ran, then exited with a failing status",
        );
    }
    match code.as_bytes().first().map(|b| b.to_ascii_uppercase()) {
        Some(b'P') => (
            "PARSER",
            "a syntax slip — the code is shaped in a way FOL cannot parse",
        ),
        Some(b'R') => (
            "NAMES",
            "a name or import problem — a symbol could not be resolved",
        ),
        Some(b'T') => (
            "TYPES",
            "a type or capability mismatch — the values do not fit the expected types",
        ),
        Some(b'O') => (
            "OWNERSHIP",
            "an ownership or borrowing violation — a value is not accessible in this state",
        ),
        Some(b'Q') => (
            "LOGIC",
            "a rule-set problem — a `log` or `rel` would not terminate, is unsafe, or is outside Datalog",
        ),
        Some(b'L') => (
            "LOWERING",
            "a lowering problem — a construct could not be turned into runnable IR",
        ),
        Some(b'K') => (
            "PACKAGE",
            "a package or build-graph problem in the package/build model",
        ),
        Some(b'F') => (
            "BUILD",
            "a build or configuration problem in the frontend/package graph",
        ),
        Some(b'B') => (
            "BACKEND",
            "a code-generation problem while emitting the program",
        ),
        // Reserved for the V4 C ABI boundary. The family exists so producers
        // have somewhere to emit; individual codes are registered only when a
        // real construction site exists.
        Some(b'A') => (
            "ABI",
            "a C ABI boundary problem — a declaration could not be projected to C",
        ),
        Some(b'C') => (
            "C IMPORT",
            "a C import problem — a header and its recorded manifest disagree",
        ),
        Some(b'V') => (
            "PROOF",
            "a proof problem — a theorem or ghost declaration did not check",
        ),
        Some(b'M') => (
            "ASM",
            "an assembly problem — an `asm` routine failed syntax, encoding, or ABI verification",
        ),
        _ => ("ERROR", "a problem the compiler could not accept"),
    }
}

/// A longer, human-readable explanation for a diagnostic code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Explanation {
    /// The canonical (uppercase) code, e.g. `"T1003"`.
    pub code: &'static str,
    /// A short one-line title naming the problem.
    pub title: &'static str,
    /// The multi-line body: what it means, why it happens, and how to fix it.
    pub body: &'static str,
}

/// Look up the extended explanation for a diagnostic code.
///
/// The lookup is case-insensitive, so `explanation("t1003")` and
/// `explanation("T1003")` return the same entry. Returns `None` for codes that
/// are not registered (either not a real emitted code, or one without an
/// extended explanation yet).
pub fn explanation(code: &str) -> Option<&'static Explanation> {
    let normalized = code.trim().to_ascii_uppercase();
    REGISTRY.iter().find(|entry| entry.code == normalized)
}

/// Every code that has a registered explanation, in registry order.
pub fn registered_codes() -> impl Iterator<Item = &'static str> {
    REGISTRY.iter().map(|entry| entry.code)
}

macro_rules! explanation {
    ($code:literal, $title:literal, $body:literal) => {
        Explanation {
            code: $code,
            title: $title,
            body: $body,
        }
    };
}

/// The explanation registry. Each entry is grounded in a real error site:
///
/// - `P*`  — `fol-parser` (`ParseErrorKind`)
/// - `R*`  — `fol-resolver` (`ResolverErrorKind`)
/// - `T*`  — `fol-typecheck` (`TypecheckErrorKind`)
/// - `O*`  — `fol-typecheck` ownership and lexical-borrow checks
/// - `L*`  — `fol-lower` (`LoweringErrorKind`)
/// - `K10*` — `fol-package` (`PackageErrorKind`)
/// - `K11*` — `fol-build` (`BuildEvaluationErrorKind`)
/// - `F*`  — `fol-frontend` (`FrontendErrorKind`)
/// - `A*`  — `fol-abi` (`AbiRejection`), the C ABI boundary
/// - `V*`  — `fol-proof` (`ProofErrorKind`); V1001 is `fol-typecheck`
static REGISTRY: &[Explanation] = &[
    explanation!(
        "A1001",
        "type cannot cross the C boundary",
        "A declaration selected for C export or import uses a type with no canonical C\n\
         projection.\n\n\
         The diagnostic names the exact nested field rather than the declaration alone: for a\n\
         record of a record of a `vec`, `Outer.middle.items` is what has to change, and\n\
         \"this type is not projectable\" is not actionable.\n\n\
         Common causes, each with its own reason in the message:\n\
         - an internal container (`str`, `vec`, `map`, `opt`, `seq`) with no explicit projection\n\
         - a generic declaration or an unsubstituted parameter; wrap it in a non-generic form\n\
         - an anonymous aggregate, which has no name to give the generated C type\n\
         - `i128`/`u128`, which have no portable C counterpart\n\
         - `arch`/`uarch`, which are target-dependent by construction\n\
         - a character encoding other than `utf32`\n\
         - a routine, protocol, closure, channel, eventual, mutex, or task object\n\
         - an aggregate that contains itself by value\n\n\
         The Interop chapter of the book is the full matrix of what does cross.\n\n\
         Failing:\n\
         \x20   lib.add_abi_export({ routine = \"size\", symbol = \"demo_size\" });\n\
         \x20   fun[exp] size(items: vec[int]): int[32] = { return 1; };\n\
         \n\
         Fixed:\n\
         \x20   lib.add_abi_export({ routine = \"size\", symbol = \"demo_size\" });\n\
         \x20   fun[exp] size(items: int[32]): int[32] = { return 1; };"
    ),
    explanation!(
        "A1002",
        "invalid external symbol",
        "An ABI export names an external C symbol that cannot be used.\n\n\
         An external name is exact: it is never mangled and never inferred from the FOL path.\n\
         It must be a nonempty ASCII C identifier, must not be reserved in C, and must be unique\n\
         within the artifact's export set.\n\n\
         C reserves more than its keywords: any identifier containing a double underscore, and\n\
         any identifier beginning with an underscore followed by an uppercase letter, belongs to\n\
         the implementation in every scope. A symbol that collides with one is allowed to break\n\
         in a future toolchain release without that being a bug.\n\n\
         A duplicate is reported rather than resolved by order, because which definition a linker\n\
         picks is not what the author wrote down.\n\n\
         Failing:\n\
         \x20   lib.add_abi_export({ routine = \"size\", symbol = \"demo__size\" });\n\
         \n\
         Fixed:\n\
         \x20   lib.add_abi_export({ routine = \"size\", symbol = \"demo_size\" });"
    ),
    explanation!(
        "A1003",
        "incomplete raw pointer contract",
        "A raw pointer crossing the C boundary is missing a fact a C caller cannot infer.\n\n\
         A raw address token carries four separate contracts, and none has a safe default:\n\
         - mutability: whether the callee may write through it\n\
         - nullability: `ptr[raw, T]` is non-null; `opt ptr[raw, T]` is the nullable form\n\
         - ownership: whether the receiver must release it, or must not\n\
         - escape: whether it may be retained past the call\n\n\
         When ownership transfers, the paired destroy routine is part of the contract too.\n\
         Guessing any of these produces a signature that compiles and leaks, double-frees, or\n\
         reads freed memory at runtime.\n\n\
         The Interop chapter of the book specifies the model."
    ),
    explanation!(
        "A1004",
        "invalid C import annotation overlay",
        "The annotation file attached to a C import could not be read.\n\n\
         C cannot say which of its declarations are callable from FOL, what a return code\n\
         means, or whether a function may unwind. The overlay states those facts explicitly,\n\
         so it is strict: it must open with `version = 1`, every table must be\n\
         `[routine.<symbol>]`, and every key must be one this schema defines.\n\n\
         An unrecognized key is refused rather than ignored. A key nobody reads is a promise\n\
         the author believes was made and the compiler never saw, which is the failure mode\n\
         the strictness exists to prevent.\n\n\
         A routine using the `status` convention must give all three of `status_ok`,\n\
         `status_error`, and `out`: a partial mapping cannot say whether a call succeeded.\n\
         An `infallible` routine must give none of them.\n\n\
         The Interop chapter of the book specifies the overlay."
    ),
    explanation!(
        "A1005",
        "rejected C error convention",
        "A C import declares an error convention V4 refuses to approximate.\n\n\
         The supported vocabulary is exactly two entries:\n\
         - `infallible`: the call cannot fail, and its C result is the FOL result\n\
         - `status`: an integer status plus a typed out-parameter, with enumerated success\n\
           and failure codes\n\n\
         Ambient `errno`, a platform last-error slot, an undocumented sentinel return, a\n\
         foreign exception, and `longjmp` are rejected. None of them can be checked at the\n\
         call boundary: `errno` is only meaningful if the callee promises to set it and the\n\
         caller reads it before anything else runs, a sentinel is indistinguishable from a\n\
         valid value without the provider's documentation, and an unwind or `longjmp` across\n\
         the FOL frame is undefined rather than recoverable.\n\n\
         Guessing any of them produces a program that compiles and silently treats failures\n\
         as successes. M7 may add a null-sentinel mapping, but only together with the\n\
         complete pointer and ownership contract that makes it checkable.\n\n\
         The Interop chapter of the book specifies the supported subset.\n\n\
         Failing:\n\
         \x20   routines = { prov_triple = { error = \"errno\" } }\n\
         \n\
         Fixed:\n\
         \x20   routines = { prov_triple = { error = \"infallible\" } }"
    ),
    explanation!(
        "A1006",
        "C declaration is not importable",
        "A C declaration cannot become a callable FOL routine, because its measured shape has\n\
         no FOL counterpart.\n\n\
         Unlike an export, an import does not get to choose its signature: the provider's\n\
         signature is measured with the provider's own compiler, and FOL either accepts it or\n\
         says so. There is no adapter that can make a 24-bit integer or a `long double` into\n\
         something FOL has.\n\n\
         Common causes:\n\
         - an integer width other than 8, 16, 32, or 64 bits\n\
         - a float width other than 32 or 64 bits, which is what `long double` usually is\n\
         - a packed or over-aligned scalar, whose layout is not its FOL counterpart's\n\
         - a variadic parameter list, which FOL has no checked call form for\n\
         - a calling convention other than C\n\n\
         The declaration may stay in the header. It simply does not become a FOL symbol, and\n\
         removing it from the annotation overlay's selection is the fix.\n\n\
         The Interop chapter of the book lists the supported header subset."
    ),
    explanation!(
        "A1007",
        "C import annotation disagrees with the header",
        "The annotation overlay and the measured C declaration describe different things.\n\n\
         The overlay is written by hand and the signature is measured from the header, so the\n\
         two can drift. This diagnostic is where they are made to agree, before any call is\n\
         eligible.\n\n\
         Causes:\n\
         - the overlay selects a symbol the entry headers do not declare\n\
         - a status mapping names an out-parameter the signature does not have\n\
         - a status mapping is attached to a routine that returns no integer status\n\
         - the named out-parameter is not a pointer FOL may write through\n\n\
         A status mapping whose out-parameter is `const` is the subtle one: FOL supplies the\n\
         storage and reads the result back out of it, which it cannot do through a pointer the\n\
         provider promised not to write.\n\n\
         The Interop chapter of the book specifies the mapping.\n\n\
         Failing:\n\
         \x20   int32_t prov_div(int32_t a, int32_t *out);\n\
         \x20   routines = { prov_div = { error = \"status\", status_ok = { 0 }, status_error = { 1 }, out = \"result\" } }\n\
         \n\
         Fixed:\n\
         \x20   int32_t prov_div(int32_t a, int32_t *out);\n\
         \x20   routines = { prov_div = { error = \"status\", status_ok = { 0 }, status_error = { 1 }, out = \"out\" } }"
    ),
    explanation!(
        "A1008",
        "imported effect exceeds the capability model",
        "An imported C routine declares an effect its artifact's capability model does not\n\
         permit.\n\n\
         The models are not advisory. A `core` artifact has no allocator, and a `memo`\n\
         artifact has no host I/O; a C function that allocates or opens a file does not become\n\
         reachable from one by being foreign. Section 4.13's rule is that an import is checked\n\
         against `core`/`memo`/effective `std` with no implicit upgrade -- the model is not\n\
         widened to fit the declaration.\n\n\
         The effect comes from the annotation overlay's `effects` key, not from inspection:\n\
         FOL cannot see what a provider does, so the header author states it. An effect that\n\
         is understated is a bug in the overlay, and one that is overstated only costs\n\
         reachability.\n\n\
         Either move the call to an artifact with the capability, or -- if the provider really\n\
         does neither -- correct the overlay.\n\n\
         Failing:\n\
         \x20   graph.add_exe({ name = \"demo\", root = \"src/main.fol\", fol_model = \"core\" });\n\
         \x20   routines = { prov_new = { effects = { \"allocates\" } } }\n\
         \n\
         Fixed:\n\
         \x20   graph.add_exe({ name = \"demo\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
         \x20   routines = { prov_new = { effects = { \"allocates\" } } }"
    ),
    explanation!(
        "A1009",
        "unusable C import manifest",
        "The checked import manifest could not be read, or no longer describes the provider.\n\n\
         `fol tool bind c` runs the C pipeline once and writes what it accepted to a\n\
         `.folabi.json` file, so ordinary compilation reads a file instead of invoking a C\n\
         preprocessor. That file is evidence, not a cache: the build re-runs the pipeline and\n\
         compares.\n\n\
         A stale manifest is the common case, and it is a real one -- it means the source was\n\
         type-checked against a surface the provider no longer has. Re-run `fol tool bind c`\n\
         and check the regenerated file in.\n\n\
         The manifest also records a fingerprint of its own contents. Editing the file by hand\n\
         breaks that check by design: the generated document is derived from the header, the\n\
         overlay, and the measurement, and a hand edit is a claim none of those three made.\n\n\
         The Interop chapter of the book specifies the manifest.\n\n\
         Failing:\n\
         \x20   fol code build --frozen-abi\n\
         \n\
         Fixed:\n\
         \x20   fol tool bind c --alias prov\n\
         \x20   fol code build --frozen-abi"
    ),
    explanation!(
        "O1001",
        "ownership violation",
        "A value was used after its ownership moved, or while ownership rules made it inaccessible.\n\n\
         V3 clone-safe values clone when transferred. Heap-owned values, unique pointers, and\n\
         aggregates containing unique ownership move, including when a value-producing expression\n\
         is evaluated and its result is discarded.\n\n\
         This code also covers ownership boundaries that cannot be represented safely yet:\n\
         - dereferencing a unique pointer clones a clone-safe pointee, but transfers a move-only\n\
           pointee and consumes that pointer; shared and borrowed pointer dereferences are\n\
           read-only and therefore require clone-safe pointees\n\
         - dereferencing a unique pointer reached through a field would partially observe a\n\
           move-only place, so it requires place-aware projection IR\n\
         - a moved whole binding may be reinitialized in ordinary control flow, but not inside\n\
           `dfr` or `edf`, where the assignment is delayed until scope exit\n\
         - borrowed values, `ptr[shared, T]` (`Rc`), and unresolved generic values cannot cross\n\
           a spawn or async OS-thread boundary\n\
         - channel endpoint acquisition cannot be delayed inside `dfr` or `edf`, and the receiver\n\
           lifecycle must remain attached to its direct owning binding\n\
         - eventuals are move-only: assignment transfers them, await consumes them once, and V3\n\
           does not carry them through composites or generic parameters\n\n\
         Use the value before moving it, borrow it when borrowing is appropriate, or assign a\n\
         fresh value to a mutable whole binding in ordinary control flow. Restructure task,\n\
         channel, eventual, or deferred code so ownership crosses only a supported boundary.\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       @var first: int = 1;\n\
         \x20       @var second: int = [mov]first;\n\
         \x20       return [mov]first;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       @var first: int = 1;\n\
         \x20       @var second: int = [mov]first;\n\
         \x20       return [mov]second;\n\
         \x20   };"
    ),
    explanation!(
        "O2001",
        "owner accessed while borrowed",
        "A lexical borrow is still active, so the owner is inaccessible. Let the borrow scope end or end the borrower early with `[end]binding`.\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var[mut] owner: int = 1;\n\
         \x20       var[mut, bor] view: int = owner;\n\
         \x20       owner = 2;\n\
         \x20       view = 3;\n\
         \x20       return owner;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var[mut] owner: int = 1;\n\
         \x20       var[mut, bor] view: int = owner;\n\
         \x20       view = 3;\n\
         \x20       [end]view;\n\
         \x20       owner = 2;\n\
         \x20       return owner;\n\
         \x20   };"
    ),
    explanation!(
        "O2002",
        "conflicting borrow",
        "A mutable borrow is exclusive. Return the active borrower or enter a later lexical scope before borrowing the same owner again.\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var[mut] owner: int = 1;\n\
         \x20       var[mut, bor] one: int = owner;\n\
         \x20       var[mut, bor] two: int = owner;\n\
         \x20       one = 2;\n\
         \x20       two = 3;\n\
         \x20       return 0;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var[mut] owner: int = 1;\n\
         \x20       var[mut, bor] one: int = owner;\n\
         \x20       one = 2;\n\
         \x20       [end]one;\n\
         \x20       var[mut, bor] two: int = owner;\n\
         \x20       two = 3;\n\
         \x20       return 0;\n\
         \x20   };"
    ),
    explanation!(
        "O2003",
        "mutable borrow of immutable owner",
        "A mutable borrow requires an owner declared with `var[mut]` and a borrower declared with `var[mut, bor]`.\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var[imu] owner: int = 1;\n\
         \x20       var[mut, bor] view: int = owner;\n\
         \x20       return 0;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var[mut] owner: int = 1;\n\
         \x20       var[mut, bor] view: int = owner;\n\
         \x20       return 0;\n\
         \x20   };"
    ),
    explanation!(
        "O2004",
        "returned borrow reused",
        "The borrow was ended with `[end]binding`; the borrower is no longer accessible after that.\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var owner: int = 1;\n\
         \x20       var[bor] view: int = owner;\n\
         \x20       [end]view;\n\
         \x20       return view;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var owner: int = 1;\n\
         \x20       var[bor] view: int = owner;\n\
         \x20       [end]view;\n\
         \x20       return owner;\n\
         \x20   };"
    ),
    explanation!(
        "O2005",
        "uninitialized ownership binding",
        "A borrowed or heap-allocating declaration must identify its source at the declaration. `var[bor] view: T;` needs an owner to loan from and `@var owned: T;` needs a value to move or clone into the allocation. Only a plain `var[mut] slot: T;` may be declared uninitialized, and its first use is then guarded by definite initialization.\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var owner: int = 1;\n\
         \x20       var[bor] view: int;\n\
         \x20       return owner;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var owner: int = 1;\n\
         \x20       var[bor] view: int = owner;\n\
         \x20       return view + 1;\n\
         \x20   };"
    ),
    // ── Parser (fol-parser :: ParseErrorKind) ──────────────────────────
    explanation!(
        "P1001",
        "syntax error",
        "FOL could not parse the code around the reported span. The tokens are\n\
         shaped in a way the grammar does not accept (this also covers lexer-level\n\
         rejections, which are reported as syntax errors).\n\n\
         Why it happens:\n\
         - a delimiter is missing or unbalanced (`;`, `}`, `)`, `]`)\n\
         - a keyword or operator is used where an expression was expected\n\
         - an expression or statement was left incomplete\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var total: int = 1\n\
         \x20       return total;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var total: int = 1;\n\
         \x20       return total;\n\
         \x20   };\n\
         \n\
         How to fix:\n\
         - look just before the caret; a closing/opening delimiter is often missing\n\
         - compare the construct against a working example of the same shape"
    ),
    explanation!(
        "P1002",
        "invalid top-level item",
        "The top level of a file contains something FOL does not accept there.\n\
         Only items (routines, types, definitions, and imports) may appear at\n\
         file scope; statements and executable calls may not.\n\n\
         Why it happens:\n\
         - an executable call was written at file root (e.g. `run(1, 2);`)\n\
         - a bare statement or expression was placed outside any routine\n\n\
         Failing:\n\
         \x20   fun[] start(): int = { return 0; };\n\
         \x20   start();\n\
         \n\
         Fixed:\n\
         \x20   fun[] start(): int = { return 0; };\n\
         \x20   fun[] main(): int = { return start(); };\n\
         \n\
         How to fix:\n\
         - move the code inside a routine body\n\
         - keep the file top level to declarations and imports"
    ),
    explanation!(
        "P1003",
        "construct in the wrong context",
        "A construct is syntactically valid elsewhere but not in the context\n\
         where it was written.\n\n\
         Why it happens:\n\
         - a declaration appears in an expression position\n\
         - a form is nested somewhere its enclosing block does not allow\n\n\
         How to fix:\n\
         - check what the surrounding block permits\n\
         - relocate the construct to a context that accepts it"
    ),
    explanation!(
        "P1004",
        "malformed literal",
        "A literal value could not be parsed.\n\n\
         Why it happens:\n\
         - a numeric literal is malformed or out of the accepted form\n\
         - a string/char literal is unterminated or badly escaped\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var big: int = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF;\n\
         \x20       return 0;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var big: int = 0xFFFF;\n\
         \x20       return 0;\n\
         \x20   };\n\
         \n\
         How to fix:\n\
         - correct the literal's spelling and delimiters\n\
         - ensure strings are closed and escapes are valid"
    ),
    explanation!(
        "P1005",
        "unsupported syntax",
        "The syntax is recognized by the grammar but is not supported by the\n\
         current language milestone.\n\n\
         Why it happens:\n\
         - a form exists in the design but is not implemented yet\n\n\
         How to fix:\n\
         - use a currently supported construct instead\n\
         - check the book for the current supported surface"
    ),
    // ── Resolver (fol-resolver :: ResolverErrorKind) ───────────────────
    explanation!(
        "R1001",
        "invalid resolver input",
        "The resolver received input it cannot accept. This is most often an\n\
         import-target problem discovered while binding names.\n\n\
         Why it happens:\n\
         - a `pkg` import target or declared bundled-std package does not exist on disk\n\
         - a formal package root was imported with `loc` instead of `pkg`\n\
         - a required std or package-store root was not provided\n\n\
         Failing:\n\
         \x20   use tools: loc = {\"tools\"};\n\
         \x20   fun[] main(): int = { return tools::size(); };\n\
         \n\
         Fixed:\n\
         \x20   fun[] size(): int = { return 1; };\n\
         \x20   fun[] main(): int = { return size(); };\n\
         \n\
         How to fix:\n\
         - check the import source and target path\n\
         - import formal packages with `pkg`, plain folders with `loc`\n\
         - declare bundled std through `build.add_dep(...)`; use `--std-root <DIR>` only\n\
           for an explicit development override\n\
         - pass `--package-store-root <DIR>` when required, or run `fol pack fetch`\n\
           to materialize declared external dependencies"
    ),
    explanation!(
        "R1002",
        "unsupported import or construct",
        "The resolver hit an import source kind or construct it does not support.\n\n\
         Why it happens:\n\
         - an import uses a source kind other than `loc` or `pkg`\n\n\
         Failing:\n\
         \x20   use tools: url = {\"tools\"};\n\
         \x20   fun[] main(): int = { return 0; };\n\
         \n\
         Fixed:\n\
         \x20   use std: pkg = {\"std\"};\n\
         \x20   fun[] main(): int = { return 0; };\n\
         \n\
         How to fix:\n\
         - use one of the supported import source kinds: `loc`, `pkg`\n\
         - reach bundled std through a declared internal dependency and a quoted `pkg` import"
    ),
    explanation!(
        "R1003",
        "unresolved name",
        "A name was used but never declared or imported in a reachable scope.\n\n\
         Why it happens:\n\
         - the name is misspelled\n\
         - the declaration lives in another scope or module and was not imported\n\
         - the symbol is not exported by the module it comes from\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var total: int = 1;\n\
         \x20       return totl;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var total: int = 1;\n\
         \x20       return total;\n\
         \x20   };\n\
         \n\
         How to fix:\n\
         - fix the spelling, or declare the binding before using it\n\
         - import the symbol (and make sure it is exported)"
    ),
    explanation!(
        "R1004",
        "duplicate symbol",
        "The same name is declared more than once in a scope where names must be\n\
         unique.\n\n\
         Why it happens:\n\
         - two declarations share a name in the same scope or module\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var total: int = 1;\n\
         \x20       var total: int = 2;\n\
         \x20       return total;\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var total: int = 1;\n\
         \x20       var other: int = 2;\n\
         \x20       return total + other;\n\
         \x20   };\n\
         \n\
         How to fix:\n\
         - rename one of the declarations, or remove the redundant one\n\
         - the secondary label points at the first declaration"
    ),
    explanation!(
        "R1005",
        "ambiguous reference",
        "A name matches more than one visible declaration, so the resolver cannot\n\
         pick a single meaning.\n\n\
         Why it happens:\n\
         - two imported modules both export the same name\n\
         - or two declarations in ONE file differ only by case or underscores:\n\
           name lookup folds both, so 'unitScale' and 'unit_scale' are one name\n\n\
         How to fix:\n\
         - qualify the reference to select the intended declaration\n\
         - or rename/remove one of the conflicting imports\n\
         - or rename one declaration so the two differ by more than case\n\
           and underscores"
    ),
    explanation!(
        "R1006",
        "import cycle",
        "Imports form a cycle: modules depend on each other in a loop that cannot\n\
         be ordered.\n\n\
         Why it happens:\n\
         - module A imports B which (directly or transitively) imports A\n\n\
         How to fix:\n\
         - break the cycle by moving shared declarations into a third module\n\
         - restructure dependencies so imports form a tree"
    ),
    explanation!(
        "R1099",
        "internal resolver error",
        "The resolver hit an internal invariant it did not expect. This indicates\n\
         a compiler bug rather than a problem in your code.\n\n\
         How to fix:\n\
         - please report it with a minimal program that reproduces the error"
    ),
    // ── Typecheck (fol-typecheck :: TypecheckErrorKind) ────────────────
    explanation!(
        "T1001",
        "invalid typecheck input",
        "The typechecker received input it cannot accept while checking an\n\
         expression or declaration.\n\n\
         Why it happens:\n\
         - an expression is malformed for the position it appears in\n\
         - an operand or argument shape does not match what the checker expects\n\
         - `report` appears inside `dfr` or `edf`, where deferred replay cannot initiate a\n\
           recoverable error exit\n\
         - a `/ ErrorType` call or awaited result is discarded instead of handled with\n\
           `check(...)` or `||`\n\
         - a recoverable eventual is discarded, left live at lexical fallthrough, `break`,\n\
           `return`, or `report`, or overwritten before its error is handled\n\
         - a blocking `select {}` has no channel arm and no default arm\n\n\
         Failing:\n\
         \x20   fun[] half(x: int): int = { return x / 2; };\n\
         \x20   fun[] main(): int = { return half(1, 2); };\n\
         \n\
         Fixed:\n\
         \x20   fun[] half(x: int): int = { return x / 2; };\n\
         \x20   fun[] main(): int = { return half(1); };\n\
         \n\
         How to fix:\n\
         - re-read the reported span and adjust the expression to a valid form\n\
         - move `report` into ordinary control flow and keep deferred bodies non-terminating\n\
         - bind recoverable async work; transferring it carries the obligation to the destination\n\
         - await it exactly once and handle the result immediately with `check(...)` or `||`\n\
           before final discard, overwrite, lexical fallthrough, `break`, `return`, or `report`\n\
         - add at least one `when channel as binding` arm, or add a default `*` arm, to `select`"
    ),
    explanation!(
        "T1002",
        "unsupported construct or capability",
        "A construct is not supported under the current capability model, or is\n\
         outside an implemented language boundary.\n\n\
         Why it happens:\n\
         - a heap-backed value (`str`, `vec[...]`, `seq[...]`, `set[...]`,\n\
           `map[...]`) is used under `fol_model = core`\n\
         - `.echo(...)` or any processor surface (spawn, channels, `select`, `mux[T]`,\n\
           async, or await) is used without the bundled hosted `std` dependency\n\
         - spawn or async is given a stored routine value or routine parameter instead of a\n\
           direct named routine call, or a bare spawn could discard a recoverable error\n\
         - an inner routine implicitly captures an outer local instead of receiving it through\n\
           an explicit parameter or supported explicit capture surface\n\
         - `edf` tries to access or await eventual state even though error-only cleanup does not\n\
           run on successful exits and therefore cannot discharge a normal-path obligation\n\
         - a channel is placed in an unsupported composite/projected/top-level shape instead\n\
           of a direct routine-owned binding with one receiver lifecycle\n\
         - a `dfr` or `edf` body accesses a mutex field, calls `.lock()` / `.unlock()`, or\n\
           forwards the handle to another `mux[T]` routine; V3 guard effects are immediate\n\
         - a feature is outside the current release boundary (for example raw\n\
           pointers or explicit deallocation at the V4/FFI boundary)\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var one: int = 1;\n\
         \x20       var add = fun(x: int): int = { return x + one; };\n\
         \x20       return add(1);\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       var one: int = 1;\n\
         \x20       var add = fun(x: int)[one[cpy]]: int = { return x + one; };\n\
         \x20       return add(1);\n\
         \x20   };\n\
         \n\
         How to fix:\n\
         - move to `fol_model = memo` for heap-backed values; for hosted facilities and\n\
           the processor surface, also declare bundled `std` on that memo artifact\n\
         - call a named routine directly for spawn/async, keep channels in direct routine-local\n\
           bindings, pass outer values to nested routines explicitly, and perform mutex guard or\n\
           eventual work in ordinary control flow; explicit channel sender-endpoint captures may\n\
           instead use the zero-parameter anonymous spawn form\n\
         - otherwise use a construct inside the currently shipped V1/V2/V3 boundary"
    ),
    explanation!(
        "T1003",
        "incompatible types",
        "Two types were required to match but do not.\n\n\
         Why it happens:\n\
         - a returned value does not match the routine's declared return type\n\
         - an argument does not match the parameter type\n\
         - branches of an expression produce different types\n\
         - a binding's value does not match its declared type\n\n\
         Failing:\n\
         \x20   fun[] main(): int = {\n\
         \x20       return \"one\";\n\
         \x20   };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = {\n\
         \x20       return 1;\n\
         \x20   };\n\
         \n\
         How to fix:\n\
         - make the value's type match what is expected at that position\n\
         - adjust the declared type, or convert the value explicitly"
    ),
    explanation!(
        "T1004",
        "scope resolution failed",
        "The typechecker could not resolve a scope it needed while checking an\n\
         expression.\n\n\
         Why it happens:\n\
         - a reference points into a scope that could not be reconstructed\n\n\
         How to fix:\n\
         - ensure the referenced binding is declared and in scope\n\
         - fix any earlier resolver errors first, since they can cascade here"
    ),
    explanation!(
        "T1005",
        "type import failed",
        "A type referenced across a module boundary could not be imported or\n\
         loaded during typechecking.\n\n\
         Why it happens:\n\
         - the type's module is missing, not exported, or failed to load\n\n\
         How to fix:\n\
         - make sure the type is exported and its module resolves\n\
         - fix earlier import/resolver errors, then re-check"
    ),
    explanation!(
        "T1006",
        "symbol table corrupted",
        "The typechecker found the symbol table in an inconsistent state. This is\n\
         an internal invariant failure, not a problem in your code.\n\n\
         How to fix:\n\
         - please report it with a minimal reproduction"
    ),
    explanation!(
        "T1007",
        "unsupported syntax in typecheck",
        "The typechecker reached a syntax form it does not handle.\n\n\
         Why it happens:\n\
         - a syntactic form is accepted by the parser but not yet supported by\n\
           type checking\n\n\
         How to fix:\n\
         - use a currently supported construct\n\
         - check the book for the current supported surface"
    ),
    explanation!(
        "T1008",
        "effect inside a pure routine",
        "A `fun` or a `log` performs an effect. Both are pure: the result depends only\n\
         on the arguments, and nothing outside the routine changes. Only a `pro` may\n\
         perform effects.\n\n\
         The effects are:\n\
         - hosted intrinsics that touch the terminal, clock, environment, processes,\n\
           signals, filesystem, network, randomness, atomics, the last host error, or\n\
           the call stack (`.echo`, `.read_file`, `.now_ms`, ...)\n\
         - a call to a `pro` or to a C import, including every hosted `std` routine\n\
           built on those intrinsics (`std::io::echo_int`, `std::fs::read_file`, ...),\n\
           and a call through a `{pro (...): T}` routine value\n\
         - spawn (`[>]`, `[spn]`), `| async`, and `| await`\n\
         - channel endpoints (`c[tx]`, `c[rx]`), a send through a sender, `select`\n\
         - `.lock()` and `.unlock()` on a mutex\n\
         - pointer construction (`[ref]`), `[weak]`, `[upg]`, and `[drf]p = v`\n\
         - a write to a global: assignment, a mutating container method, or a\n\
           `[mut, bor]` loan of it\n\n\
         Reading a global is not an effect. A `{fun (...): T}` routine value is pure,\n\
         so calling one is not an effect either; a `pro` value only fits a\n\
         `{pro (...): T}` slot.\n\n\
         Failing:\n\
         \x20   fun[] shout(value: int): int = { return .echo(value); };\n\n\
         Fixed:\n\
         \x20   pro[] shout(value: int): int = { return .echo(value); };\n\n\
         How to fix:\n\
         - declare the routine `pro`, and every `fun` that calls it, up to `main`\n\
         - or move the effect out and pass its result in as an argument"
    ),
    explanation!(
        "T1099",
        "internal typecheck error",
        "The typechecker hit an internal invariant it did not expect. This\n\
         indicates a compiler bug rather than a problem in your code.\n\n\
         How to fix:\n\
         - please report it with a minimal program that reproduces the error"
    ),
    // ── Logicals (fol-typecheck :: logic_analysis) ─────────────────────
    explanation!(
        "Q1001",
        "unsafe variable in a clause",
        "A variable of a `log` clause is not bound by any positive relation goal\n\
         in that clause. Every head column, every `exi` variable, and every\n\
         variable inside a `not` goal, a comparison, or a `fun` call must be\n\
         drawn from a fact base, so that the answers stay finite. An equality\n\
         `x == expr` also binds `x` once everything in `expr` is bound.\n\n\
         Failing:\n\
         \x20   log child_of(p, c: str) = {\n\
         \x20       parent(p, _);\n\
         \x20   };\n\n\
         Fixed:\n\
         \x20   log child_of(p, c: str) = {\n\
         \x20       parent(p, c);\n\
         \x20   };\n\n\
         How to fix:\n\
         - add a positive goal that mentions the variable\n\
         - or drop the variable: use `_` for a column whose value does not matter"
    ),
    explanation!(
        "Q1002",
        "negation inside a recursive component",
        "A `not` goal reads a relation that depends, directly or through other\n\
         rules, on the relation being defined. Such rules have no stratification:\n\
         whether a tuple holds would depend on whether it holds. The diagnostic\n\
         prints the cycle.\n\n\
         Failing:\n\
         \x20   log odd(a: str) = { people(a) and not even(a); };\n\
         \x20   log even(a: str) = { people(a) and not odd(a); };\n\n\
         Fixed:\n\
         \x20   log odd(a: str) = { people(a) and not marked(a); };\n\
         \x20   log even(a: str) = { people(a) and marked(a); };\n\n\
         How to fix:\n\
         - negate only relations computed strictly before this one\n\
         - split the rule set so the negated relation no longer depends on it"
    ),
    explanation!(
        "Q1003",
        "computed value reaches a recursive head or goal",
        "Inside a recursive component, a value computed by arithmetic or a `fun`\n\
         call flows into the head or into an argument of a recursive goal. Each\n\
         round could then derive a new value, and the fixpoint would never arrive.\n\
         Non-recursive clauses may compute freely.\n\n\
         Failing:\n\
         \x20   log count(n: int) = {\n\
         \x20       start(n);\n\
         \x20       exi k: int, count(k) and n == k + 1;\n\
         \x20   };\n\n\
         Fixed:\n\
         \x20   log count(n: int) = {\n\
         \x20       start(n);\n\
         \x20       exi k: int, count(k) and nums(n) and n == k + 1;\n\
         \x20   };\n\n\
         How to fix:\n\
         - bind the computed value by a positive goal on a finite relation too\n\
         - or move the computation into a non-recursive rule"
    ),
    explanation!(
        "Q1004",
        "relation parameter changed inside a recursive component",
        "A recursive goal passes a relation argument other than the caller's own\n\
         relation parameter at the same position. Relation parameters are fixed\n\
         through a recursive component, so the engine evaluates the component once\n\
         per distinct argument and a proof reads it as an inductive parameter.\n\n\
         Failing:\n\
         \x20   log walk(edges: rel[int, int]; flipped: rel[int, int]; a, b: int) = {\n\
         \x20       edges(a, b);\n\
         \x20       exi m: int, edges(a, m) and walk(flipped, edges, m, b);\n\
         \x20   };\n\n\
         Fixed:\n\
         \x20   log walk(edges: rel[int, int]; flipped: rel[int, int]; a, b: int) = {\n\
         \x20       edges(a, b);\n\
         \x20       exi m: int, edges(a, m) and walk(edges, flipped, m, b);\n\
         \x20   };\n\n\
         How to fix:\n\
         - pass every relation parameter through unchanged, in the same position\n\
         - query a separate rule set when a different fact base is needed"
    ),
    explanation!(
        "Q1005",
        "goal arity mismatch",
        "A relation goal or query passes a different number of arguments than the\n\
         relation has columns (plus relation parameters, for a `log` that takes\n\
         them).\n\n\
         Failing:\n\
         \x20   con parent: rel[str, str] = { { \"albert\", \"bob\" } };\n\
         \x20   log has_child(a: str) = { parent(a); };\n\n\
         Fixed:\n\
         \x20   con parent: rel[str, str] = { { \"albert\", \"bob\" } };\n\
         \x20   log has_child(a: str) = { parent(a, _); };\n\n\
         How to fix:\n\
         - pass one argument per column, `_` for a column that does not matter"
    ),
    explanation!(
        "Q1006",
        "relation column type is not ordered",
        "A `rel[...]` column, a `log` column, or an `exi` variable has a type the\n\
         engine cannot order. Joins and indexes need a total order, so columns are\n\
         ordered scalars: the `int` family up to 64 bits and `i128`, `bol`,\n\
         `chr`, and `str`. `flt` has no total order.\n\n\
         Failing:\n\
         \x20   con readings: rel[flt] = { 1.5, 2.5 };\n\n\
         Fixed:\n\
         \x20   con readings: rel[int] = { 15, 25 };\n\n\
         How to fix:\n\
         - store an ordered representation, such as a scaled integer or a string"
    ),
    explanation!(
        "Q1007",
        "construct outside the Datalog subset",
        "An executable `log` is Datalog: goals, `and`, `or`, `not` over a goal or a\n\
         comparison, `exi` binders, `_`, comparisons, integer arithmetic, and calls\n\
         to pure `fun`s on scalars. `all`, `->`, and `<->` belong to `log[gho]` and\n\
         theorems, `not` cannot wrap an `exi`, and other expressions (method\n\
         calls, intrinsics, fields, containers) have no rule reading.\n\n\
         Failing:\n\
         \x20   log parent_of_everyone(a: str) = {\n\
         \x20       all c: str, parent(a, c);\n\
         \x20   };\n\n\
         Fixed:\n\
         \x20   log[gho] parent_of_everyone(a: str) = {\n\
         \x20       all c: str, parent(a, c);\n\
         \x20   };\n\n\
         How to fix:\n\
         - mark rules only proofs read `log[gho]`\n\
         - write `not r(x, _)` instead of `not exi y: T, r(x, y)`\n\
         - compute other values in a `fun` and call it from the clause"
    ),
    // ── Lowering (fol-lower :: LoweringErrorKind) ──────────────────────
    explanation!(
        "L1001",
        "unsupported lowering",
        "A construct passed earlier stages but cannot be lowered to backend IR in\n\
         the current milestone.\n\n\
         Why it happens:\n\
         - a feature is accepted by parsing/typecheck but lowering for it does not\n\
           exist yet\n\n\
         Failing:\n\
         \x20   var size: int = 1 + 1;\n\
         \x20   fun[] main(): int = { return size; };\n\
         \n\
         Fixed:\n\
         \x20   var size: int = 2;\n\
         \x20   fun[] main(): int = { return size; };\n\
         \n\
         How to fix:\n\
         - use a construct that is supported end-to-end\n\
         - check the book for the current executable surface"
    ),
    explanation!(
        "L1002",
        "invalid lowering input",
        "Lowering received typed input that was incomplete or inconsistent.\n\n\
         Why it happens:\n\
         - a typed node was missing information lowering needs\n\
         - usually a symptom of an earlier-stage inconsistency\n\n\
         How to fix:\n\
         - fix any earlier parser/resolver/typecheck errors first\n\
         - if none exist, please report it with a minimal reproduction"
    ),
    explanation!(
        "L1003",
        "broken promise",
        "A routine does something that its options promise never to do.\n\n\
         The promises hold for the routine and for everything it calls:\n\
         - `no_panic`: no fault, so no overflow, no division by zero, no index out of\n\
           range, no empty shell that is unwrapped, and no `panic`\n\
         - `no_alloc`: no heap memory, also not for text that is joined or for a copy\n\
         - `no_io`: no files, terminal, clock, randomness, network, or C functions\n\n\
         The message names the way to the instruction that breaks the promise. A call\n\
         that cannot be followed, such as one of a routine value, breaks it too.\n\n\
         Failing:\n\
         \x20   fun[no_panic] next(x: int): int = { return x + 1; };\n\
         \n\
         Fixed:\n\
         \x20   fun[no_panic, req = x < 100, ens = res == x + 1] next(x: int): int = { return x + 1; };\n\
         \n\
         How to fix:\n\
         - leave out the instruction or the call that the message names\n\
         - prove with `req` and `ens` that an operation cannot fault\n\
         - take the promise away from the routine"
    ),
    explanation!(
        "L1099",
        "internal lowering error",
        "Lowering hit an internal invariant it did not expect. This indicates a\n\
         compiler bug rather than a problem in your code.\n\n\
         How to fix:\n\
         - please report it with a minimal program that reproduces the error"
    ),
    // ── Package (fol-package :: PackageErrorKind) ──────────────────────
    explanation!(
        "K1001",
        "invalid package input",
        "The package layer rejected package metadata or an import target while\n\
         loading the package graph.\n\n\
         Why it happens:\n\
         - a package metadata field is invalid or declared more than once\n\
         - a formal package root was imported with `loc` instead of `pkg`\n\n\
         Failing:\n\
         \x20   build.meta({ name = \"my app\", version = \"0.1.0\" });\n\
         \n\
         Fixed:\n\
         \x20   build.meta({ name = \"my_app\", version = \"0.1.0\" });\n\
         \n\
         How to fix:\n\
         - correct the package metadata in `build.fol`\n\
         - import formal package roots with `pkg`"
    ),
    explanation!(
        "K1002",
        "unsupported package operation",
        "The package layer hit an operation or import source kind it does not\n\
         support.\n\n\
         Why it happens:\n\
         - an import uses an unsupported source kind\n\
         - a package operation is not implemented\n\n\
         How to fix:\n\
         - use a supported import source kind and package operation"
    ),
    explanation!(
        "K1003",
        "package import cycle",
        "Packages depend on each other in a cycle that cannot be ordered.\n\n\
         Why it happens:\n\
         - package A depends on B which (directly or transitively) depends on A\n\n\
         How to fix:\n\
         - break the dependency cycle by restructuring the packages"
    ),
    explanation!(
        "K1099",
        "internal package error",
        "The package layer hit an internal invariant it did not expect. This\n\
         indicates a compiler bug rather than a problem in your code.\n\n\
         How to fix:\n\
         - please report it with a minimal reproduction"
    ),
    // ── Build evaluation (fol-build :: BuildEvaluationErrorKind) ────────
    explanation!(
        "K1101",
        "invalid build input",
        "Evaluating `build.fol` received invalid input.\n\n\
         Why it happens:\n\
         - a build API was called with arguments it cannot accept\n\
         - a build graph value is malformed\n\n\
         Failing:\n\
         \x20   graph.add_exe({ name = \"tool\" });\n\
         \n\
         Fixed:\n\
         \x20   graph.add_exe({ name = \"tool\", root = \"src/main.fol\" });\n\
         \n\
         How to fix:\n\
         - re-read the reported `build.fol` span and correct the call\n\
         - compare against a working `build.fol` for the same target kind"
    ),
    explanation!(
        "K1102",
        "unknown or forbidden build operation",
        "`build.fol` calls an operation that the build API does not have, or one\n\
         that build-time code may not perform. Build evaluation is sandboxed and\n\
         deterministic.\n\n\
         Forbidden operations include:\n\
         - arbitrary filesystem reads or writes\n\
         - arbitrary network access\n\
         - wall-clock access\n\
         - ambient environment access outside declared inputs\n\
         - uncontrolled process execution\n\n\
         Failing:\n\
         \x20   graph.instal(app);\n\
         \n\
         Fixed:\n\
         \x20   graph.install(app);\n\
         \n\
         How to fix:\n\
         - check the spelling of the call against the Build chapter of the book\n\
         - remove a forbidden operation from `build.fol`\n\
         - declare the inputs you need explicitly instead of reaching outside"
    ),
    explanation!(
        "K1103",
        "build validation failed",
        "A `build.fol` evaluation validation check failed.\n\n\
         Why it happens:\n\
         - the build graph violated a required invariant (e.g. determinism or a\n\
           structural constraint)\n\n\
         How to fix:\n\
         - re-read the reported message; it names the failed constraint\n\
         - adjust the build graph so the check passes"
    ),
    explanation!(
        "K1199",
        "internal build error",
        "`build.fol` evaluation hit an internal invariant it did not expect. This\n\
         indicates a compiler bug rather than a problem in your code.\n\n\
         How to fix:\n\
         - please report it with a minimal reproduction"
    ),
    // ── Frontend (fol-frontend :: FrontendErrorKind) ───────────────────
    explanation!(
        "F1001",
        "invalid frontend input",
        "The CLI received invalid input or arguments.\n\n\
         Why it happens:\n\
         - a command was given arguments it does not accept\n\
         - no command was provided where one was required\n\n\
         Failing:\n\
         \x20   fol code build --releaes\n\
         \n\
         Fixed:\n\
         \x20   fol code build --release\n\
         \n\
         How to fix:\n\
         - run `fol --help`, or `fol <group> <command> --help`, to check usage"
    ),
    explanation!(
        "F1002",
        "workspace not found",
        "No FOL package or workspace root was found for the command.\n\n\
         Why it happens:\n\
         - the command was run outside a package/workspace directory\n\n\
         Failing:\n\
         \x20   cd /tmp\n\
         \x20   fol code build\n\
         \n\
         Fixed:\n\
         \x20   fol work new demo\n\
         \x20   cd demo\n\
         \x20   fol code build\n\
         \n\
         How to fix:\n\
         - run the command inside a package or workspace root\n\
         - or create one with `fol work init --bin` / `fol work init --workspace`"
    ),
    explanation!(
        "F1003",
        "package operation failed",
        "A package operation (such as fetching or loading dependencies) failed.\n\n\
         Why it happens:\n\
         - a declared dependency could not be materialized or resolved\n\n\
         How to fix:\n\
         - run `fol pack fetch` to materialize declared dependencies\n\
         - check the dependency source and network/offline settings"
    ),
    explanation!(
        "F1004",
        "command failed",
        "A frontend command failed to complete.\n\n\
         Why it happens:\n\
         - compilation reported errors (see the diagnostics above this summary)\n\
         - an underlying step or subprocess returned a failure\n\n\
         How to fix:\n\
         - fix the reported diagnostics, then re-run the command"
    ),
    explanation!(
        "F1005",
        "launched program failed",
        "A program the toolchain built and launched ran, then exited with a\n\
         failing status. The build itself succeeded.\n\n\
         Why it happens:\n\
         - `main` returned a nonzero `int` (that value is the exit status)\n\
         - a recoverable `main` reported through its error channel\n\
         - the program panicked, or was killed by a signal\n\n\
         Failing:\n\
         \x20   fun[] main(): int = { return 3; };\n\
         \n\
         Fixed:\n\
         \x20   fun[] main(): int = { return 0; };\n\
         \n\
         How to fix:\n\
         - read the program's own output above this summary; the status is\n\
           the program's answer, not a toolchain error\n\n\
         `fol code run` and `fol code test` exit with the program's own status."
    ),
    // ── Native link plan (fol-build :: LinkPlanErrorKind) ──────────────
    explanation!(
        "F2001",
        "artifact links itself",
        "An artifact names itself as one of its own link inputs.\n\n\
         Failing:\n\
         \x20   app.link(app);\n\
         \n\
         Fixed:\n\
         \x20   var part = graph.add_static_lib({ name = \"part\", root = \"src/main.fol\" });\n\
         \x20   app.link(part);\n\
         \n\
         How to fix:\n\
         - remove the `artifact.link(...)` call that names the artifact itself"
    ),
    explanation!(
        "F2002",
        "link cycle",
        "Artifacts link each other in a cycle, so no order can satisfy the linker.\n\n\
         Failing:\n\
         \x20   var one = graph.add_static_lib({ name = \"one\", root = \"src/main.fol\" });\n\
         \x20   var two = graph.add_static_lib({ name = \"two\", root = \"src/main.fol\" });\n\
         \x20   one.link(two);\n\
         \x20   two.link(one);\n\
         \x20   app.link(one);\n\
         \n\
         Fixed:\n\
         \x20   var one = graph.add_static_lib({ name = \"one\", root = \"src/main.fol\" });\n\
         \x20   app.link(one);\n\
         \n\
         How to fix:\n\
         - break the cycle by moving the shared part into its own library"
    ),
    explanation!(
        "F2003",
        "link input of the wrong kind",
        "A link input is not something the linker can consume as declared: an\n\
         executable, a directory, or a file whose bytes are another kind than\n\
         the one it is declared as (an object file declared a static library).\n\n\
         Failing:\n\
         \x20   var tool = graph.add_exe({ name = \"tool\", root = \"src/main.fol\" });\n\
         \x20   app.link(tool);\n\
         \n\
         Fixed:\n\
         \x20   var part = graph.add_static_lib({ name = \"part\", root = \"src/main.fol\" });\n\
         \x20   app.link(part);\n\
         \n\
         How to fix:\n\
         - link against a static or shared library instead of an executable\n\
         - point the provider at a file of the declared kind, or declare the\n\
           kind the file is"
    ),
    explanation!(
        "F2004",
        "link input built for another target",
        "A link input was built for a different target than the artifact that\n\
         links it. The check reads the file's own header, so a C import\n\
         provider archive of aarch64 objects is refused for an x86_64 build\n\
         before the C pipeline or the linker runs.\n\n\
         Failing:\n\
         \x20   app.add_c_import({ alias = \"z\", provider = graph.file_from_root(\"native/aarch64/libz.a\"), ... });\n\
         \x20   fol code build --target x86_64-unknown-linux-gnu\n\
         \n\
         Fixed:\n\
         \x20   app.add_c_import({ alias = \"z\", provider = graph.file_from_root(\"native/x86_64/libz.a\"), ... });\n\
         \x20   fol code build --target x86_64-unknown-linux-gnu\n\
         \n\
         How to fix:\n\
         - build the input for the same target, or select the matching provider"
    ),
    explanation!(
        "F2005",
        "link input in the wrong object format",
        "A link input's object format (ELF, Mach-O, COFF) is not the target's.\n\n\
         How to fix:\n\
         - rebuild or replace the input with one built for the target"
    ),
    explanation!(
        "F2006",
        "link input cannot be found",
        "A link input names an artifact the graph does not contain, a\n\
         package-owned search path that is absolute or leaves its package, or a\n\
         dependency role path -- the file a dependency exports as a provider --\n\
         that is absolute, leaves the dependency (by `..` or through a\n\
         symlink), or names no file.\n\n\
         Failing:\n\
         \x20   build.export_file({ name = \"archive\", file = graph.file_from_root(\"../other/libz.a\") });\n\
         \n\
         Fixed:\n\
         \x20   build.export_file({ name = \"archive\", file = graph.file_from_root(\"native/libz.a\") });\n\
         \n\
         How to fix:\n\
         - check the artifact name and keep search paths inside the package\n\
         - export the provider from a path inside the dependency package"
    ),
    explanation!(
        "F2007",
        "two inputs provide the same library",
        "Two link inputs provide the same library name, so which one the linker\n\
         picks depends on their order.\n\n\
         How to fix:\n\
         - keep exactly one provider for each library name"
    ),
    explanation!(
        "F2008",
        "framework outside an Apple lane",
        "An Apple framework was named for a target that is not a promoted Apple\n\
         lane.\n\n\
         How to fix:\n\
         - link frameworks only from an Apple target"
    ),
    explanation!(
        "F2009",
        "import library outside a Windows lane",
        "A Windows import library was named for a target that is not a promoted\n\
         MSVC or MinGW lane.\n\n\
         How to fix:\n\
         - link import libraries only from a Windows target"
    ),
    explanation!(
        "F2010",
        "no provider for the selected target",
        "A C import declares its provider for one target (`target = ...` on\n\
         `add_c_import`), and the artifact is being built for another, so the\n\
         import's routines have nothing to link against.\n\n\
         Failing:\n\
         \x20   app.add_c_import({ alias = \"z\", target = \"x86_64-unknown-linux-gnu\", ... });\n\
         \x20   fol code build --target x86_64-unknown-linux-musl\n\
         \n\
         Fixed:\n\
         \x20   app.add_c_import({ alias = \"z\", target = \"x86_64-unknown-linux-gnu\", ... });\n\
         \x20   fol code build --target x86_64-unknown-linux-gnu\n\
         \n\
         How to fix:\n\
         - build for the target the provider is declared for\n\
         - or declare the import for the selected target"
    ),
    explanation!(
        "F1099",
        "internal frontend error",
        "The frontend hit an internal invariant it did not expect. This indicates\n\
         a tooling bug rather than a problem in your code.\n\n\
         How to fix:\n\
         - please report it with the command you ran"
    ),
    explanation!(
        "V1001",
        "ghost or proof declaration used by exec code",
        "Exec code names a `thm`, or a `typ`, `fun`, or `log` marked `[gho]`. Those\n\
         declarations exist only for proofs: they are erased before lowering, so the\n\
         compiled program has nothing to call. Ghost code may call exec `fun`s, never\n\
         the other way round.\n\n\
         Failing:\n\
         \x20   fun[gho] twice(n: nat): nat = n + n;\n\
         \x20   pro[] main(): int = { return twice(2); };\n\n\
         Fixed:\n\
         \x20   fun[] twice(n: int): int = { return n + n; };\n\
         \x20   pro[] main(): int = { return twice(2); };\n\n\
         How to fix:\n\
         - write an exec `fun` for the program and state its properties as theorems\n\
         - or drop `[gho]` when the declaration is meant to run"
    ),
    explanation!(
        "V1002",
        "unsolved goals",
        "The proof ended, or an arm block closed, while goals were still open. The\n\
         diagnostic points at the block and prints every remaining goal in FOL syntax:\n\
         the hypotheses, then `|-` and the proposition still to prove.\n\n\
         Failing:\n\
         \x20   thm and_intro(p, q: prp): p -> q -> p and q = prf { fix hp, hq; ctr; qed hp; };\n\n\
         Fixed:\n\
         \x20   thm and_intro(p, q: prp): p -> q -> p and q = prf { fix hp, hq; ctr; qed hp; qed hq; };\n\n\
         How to fix:\n\
         - add tactics for each printed goal, or run `fol tool proof goals FILE:LINE:COL`"
    ),
    explanation!(
        "V1003",
        "exec code cannot be reflected",
        "A theorem names an exec routine the prover cannot read. Reflection turns a\n\
         pure, terminating `fun` over `bol`, `int`, records, and `vec` into a logic\n\
         definition with three outcomes: it returns, it reports, or it breaks. The\n\
         message names the first construct that stops it: a `pro` or an effect, `flt`,\n\
         an integer width other than 64, recursion, or a `loop` without a measure.\n\
         The same code marks a theorem over an exec `log` or `con` relation the prover\n\
         cannot read, because a clause calls a `fun` that is not reflectable.\n\n\
         Failing:\n\
         \x20   fun[] count(n: int): int = { var[mut] i: int = 0; loop(i < n) { i = i + 1; }; return i; };\n\
         \x20   thm three: count(3) == 3 = prf { evl; };\n\n\
         Fixed:\n\
         \x20   fun[] count(n: int): int = { var[mut] i: int = 0; loop[dec = big::nat_abs(n - i)](i < n) { i = i + 1; }; return i; };\n\
         \x20   thm three: count(3) == 3 = prf { evl; };\n\n\
         How to fix:\n\
         - give every loop a `[dec = m]` measure into `nat` that falls each iteration\n\
         - write the recursion as a `loop`, or state the property over a `fun[gho]`"
    ),
    explanation!(
        "V1004",
        "a tactic failed",
        "A tactic could not run on the goal in front of it: `rfl` on two sides that\n\
         do not reduce to the same value, `qed` with a term of the wrong type, `app`\n\
         with a lemma whose conclusion does not match, `cas` on something that is not\n\
         an inductive value. The diagnostic points at the tactic and prints the goal\n\
         it saw. A false theorem always ends here or in V1002: no tactic can prove it.\n\n\
         Failing:\n\
         \x20   thm wrong(n: nat): n + 1 == n = prf { rfl; };\n\n\
         Fixed:\n\
         \x20   thm right(n: nat): n + 1 == nat::succ(n) = prf { rfl; };\n\n\
         How to fix:\n\
         - read the printed goal; the statement may be false, or need `unf`, `rew`, or `ind`"
    ),
    explanation!(
        "V1005",
        "proof fuel exhausted",
        "Elaboration, a tactic, or kernel reduction used up its fuel. Limits are counts\n\
         of steps, never wall-clock time, so the same source gets the same verdict on\n\
         every machine. Evaluating a large closed proposition with `evl`, or `lia` with\n\
         many hypotheses, is the usual cause.\n\n\
         Failing:\n\
         \x20   thm[lim = 1] sum: 2 + 2 == 4 = prf { evl; };\n\n\
         Fixed:\n\
         \x20   thm sum: 2 + 2 == 4 = prf { evl; };\n\n\
         How to fix:\n\
         - raise this theorem's limit with `thm[lim = N]`, or split the proof with `hav`"
    ),
    explanation!(
        "V1006",
        "not a valid inductive definition",
        "The kernel refused a `typ[gho]` or `log[gho]` declaration. A recursive\n\
         occurrence must be strictly positive: the type being defined may not appear\n\
         to the left of an arrow in a constructor field. Universe levels must also fit:\n\
         a proposition-valued `log` cannot hold a large type.\n\n\
         Failing:\n\
         \x20   typ[gho] bad: ent = { con mk(f: {fun (x: bad): nat}); };\n\n\
         Fixed:\n\
         \x20   typ[gho] good: ent = { con mk(f: {fun (x: nat): good}); };\n\n\
         How to fix:\n\
         - move the recursive occurrence out of argument position"
    ),
    explanation!(
        "V1007",
        "ill-formed statement or definition",
        "A theorem statement, ghost definition, or tactic argument does not elaborate:\n\
         an unknown name, a type mismatch, a `fun[gho]` whose recursion is neither\n\
         structural nor measured, or a construct with no proof model.\n\n\
         Failing:\n\
         \x20   thm t(n: nat): n == m = prf { rfl; };\n\n\
         Fixed:\n\
         \x20   thm t(n: nat): n == n = prf { rfl; };\n\n\
         How to fix:\n\
         - check the names and types the message points at"
    ),
    explanation!(
        "V1008",
        "a standard's law is not proven",
        "A type claims a standard whose body states laws: `thm` members about the\n\
         standard's routines and the conforming type, which a law calls `self`. Each\n\
         law is a proof obligation of every conforming type. `thm (T)law` proves it\n\
         for `T`, and the kernel checks that its statement is exactly the law with\n\
         `self` and the standard's parameters instantiated; a law with a default\n\
         proof is proved by it when `T` writes none. A law with neither is tried\n\
         with `smp` over the type's routines it names and then with `lia` after\n\
         unfolding them, and the message names what was tried. When two claimed\n\
         standards share a law name, each is proved as `thm (T)S::law`.\n\n\
         Failing:\n\
         \x20   std pos: pro = { fun size(): int; thm nonneg: self.size() >= 0; };\n\
         \x20   typ Cell()(pos): rec = { var v: int; };\n\
         \x20   fun (Cell)size(): int = { return self.v; };\n\n\
         Fixed:\n\
         \x20   std pos: pro = { fun size(): int; thm nonneg: self.size() >= 0; };\n\
         \x20   typ Cell()(pos): rec = { var v: int; };\n\
         \x20   fun (Cell)size(): int = { if (self.v < 0) { return 0; } else {}; return self.v; };\n\
         \x20   thm (Cell)nonneg: self.size() >= 0 = prf { unf size; lia; };\n\n\
         How to fix:\n\
         - prove the law for the type with `thm (T)law: ... = prf { ... };`\n\
         - or give the law a default proof in the standard\n\
         - qualify it as `thm (T)S::law` when another claimed standard shares its name"
    ),
    explanation!(
        "V1009",
        "a theorem rests on an admitted step",
        "The proof contains `admit;`, which accepts its goal without a proof. The theorem\n\
         counts as an axiom until the step is proven.\n\n\
         Failing:\n\
         \x20   thm bad(a: int): a + 0 == a = prf { admit; };\n\n\
         Fixed:\n\
         \x20   thm good(a: int): a + 0 == a = prf { lia; };\n\n\
         How to fix:\n\
         - prove the goal, and use `--deny-admit` to refuse such theorems in a build"
    ),
    explanation!(
        "C1090",
        "stale C import manifest",
        "The header of a C import changed after its manifest was written, so the editor\n\
         still shows the declarations of the old header.\n\n\
         Failing:\n\
         \x20   edit native/math.h and keep the old manifest\n\n\
         Fixed:\n\
         \x20   fol tool bind c --alias math\n\n\
         How to fix:\n\
         - run `fol tool bind c` in the package to write the manifest again"
    ),
    explanation!(
        "V9001",
        "the kernel rejected an elaborated term",
        "The elaborator produced a declaration that the kernel refused. The kernel is\n\
         the only trusted checker, so nothing false was accepted, but this is a bug in\n\
         the elaborator or a tactic rather than in your proof.\n\n\
         Failing:\n\
         \x20   (no source reproduces this on purpose)\n\n\
         Fixed:\n\
         \x20   a different tactic script usually avoids the faulty path\n\n\
         How to fix:\n\
         - report it with the theorem and its proof"
    ),
    explanation!(
        "M1001",
        "invalid assembly syntax",
        "The text of an `asm` body or `.asm` module cannot be read as instructions,\n\
         labels, operands and directives, or it defines one label twice.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(): int[64] = { .a: mov rax, 1; .a: ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(): int[64] = { .a: mov rax, 1; .b: ret; };\n\n\
         How to fix:\n\
         - check punctuation, brackets and number prefixes, and give each label its own name"
    ),
    explanation!(
        "M1002",
        "invalid integer in assembly",
        "An `asm` body or `.asm` module writes a number that is not an integer, or one\n\
         that does not fit in 64 bits.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(): int[64] = { mov rax, 99999999999999999999; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(): int[64] = { mov rax, 42; ret; };\n\n\
         How to fix:\n\
         - write a decimal or `0x` integer of at most 64 bits"
    ),
    explanation!(
        "M1003",
        "unexpected token in assembly",
        "The assembly text has a word or sign where another one belongs, such as a\n\
         missing comma between two operands.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(): int[64] = { mov rax 1; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(): int[64] = { mov rax, 1; ret; };\n\n\
         How to fix:\n\
         - separate operands with `,` and instructions with `;` or a new line\n\
         - an `.asm` file holds assembly modules, not FOL source"
    ),
    explanation!(
        "M1004",
        "unknown architecture in an assembly module",
        "The `.arch` line of an `.asm` file names a processor that the assembler does\n\
         not know.\n\n\
         Failing:\n\
         \x20   .arch sparc\n\n\
         Fixed:\n\
         \x20   .arch x86_64\n\n\
         How to fix:\n\
         - use `x86_64`, `aarch64` or `riscv64`"
    ),
    explanation!(
        "M1005",
        "unknown register in assembly",
        "A place that takes a register names none of the registers of the architecture.\n\n\
         Failing:\n\
         \x20   asm[aarch64] bad(p: int[64]): int[64] = { ldr x0, [foo]; ret; };\n\n\
         Fixed:\n\
         \x20   asm[aarch64] good(p: int[64]): int[64] = { ldr x0, [x0]; ret; };\n\n\
         How to fix:\n\
         - check the register name, and that the arm is for the right architecture"
    ),
    explanation!(
        "M1006",
        "memory address that cannot be encoded",
        "An address uses a scale other than 1, 2, 4 or 8, more registers than one base\n\
         and one index, or an index register that the processor does not allow.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(p: int[64], i: int[64]): int[64] = { mov rax, qword ptr [rdi + rsi*3]; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(p: int[64], i: int[64]): int[64] = { mov rax, qword ptr [rdi + rsi*8]; ret; };\n\n\
         How to fix:\n\
         - compute the address into a register first when it has no such form"
    ),
    explanation!(
        "M1007",
        "unresolved layout query in assembly",
        "`.sizeof`, `.alignof` or `.offsetof` names a type or field that is not a record\n\
         with a fixed layout in the scope of the routine.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(): int[64] = { mov rax, .sizeof(Missing); ret; };\n\n\
         Fixed:\n\
         \x20   typ Pair: rec = { a: int[64]; b: int[64]; };\n\
         \x20   asm[x86_64] good(): int[64] = { mov rax, .sizeof(Pair); ret; };\n\n\
         How to fix:\n\
         - name a record of this package whose fields are scalars, pointers or arrays"
    ),
    explanation!(
        "M1008",
        "unknown parameter alias in assembly",
        "`$name` in an `asm` body stands for a parameter of the routine, and the routine\n\
         has no parameter of that name.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(a: int[64]): int[64] = { mov rax, $b; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(a: int[64]): int[64] = { mov rax, $a; ret; };\n\n\
         How to fix:\n\
         - use the name of a declared parameter, or `$ret` for the result"
    ),
    explanation!(
        "M1010",
        "high-byte register beside a 64-bit form",
        "`ah`, `bh`, `ch` and `dh` cannot be used in an instruction that also needs a\n\
         64-bit prefix, which `r8` to `r15`, `sil` and `dil` do.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(a: int[64]): int[64] = { mov ah, r8b; mov rax, $a; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(a: int[64]): int[64] = { mov al, r8b; mov rax, $a; ret; };\n\n\
         How to fix:\n\
         - use a low byte register and shift the value into place"
    ),
    explanation!(
        "M1011",
        "operands that the instruction does not take",
        "The instruction exists, and it has no form with this number or kind of operands.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(a: int[64]): int[64] = { lea rax, rdi; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(a: int[64]): int[64] = { lea rax, [rdi + 8]; ret; };\n\n\
         How to fix:\n\
         - look up the forms of the instruction in the manual of the processor"
    ),
    explanation!(
        "M1012",
        "assembly immediate out of range",
        "A constant does not fit in the bits that the instruction or its destination has\n\
         for it. Storing only its low bits would compute with another number.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(a: int[64]): int[64] = { mov rax, $a; add rax, 5000000000; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(a: int[64]): int[64] = { mov rax, 5000000000; add rax, $a; ret; };\n\n\
         How to fix:\n\
         - load a large constant into a register of its size first"
    ),
    explanation!(
        "M1013",
        "memory operand without a size",
        "Neither the address nor the other operand says how many bytes the instruction\n\
         reads or writes.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(p: int[64]): non = { mov [rdi], 1; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(p: int[64]): non = { mov qword ptr [rdi], 1; ret; };\n\n\
         How to fix:\n\
         - write `byte ptr`, `word ptr`, `dword ptr` or `qword ptr` before the address"
    ),
    explanation!(
        "M1020",
        "machine code that ends inside an instruction",
        "The disassembler reached the end of its input before the end of an instruction.\n\n\
         Failing:\n\
         \x20   fol tool asm disasm --arch x86_64 half.bin\n\n\
         Fixed:\n\
         \x20   fol tool asm disasm program.o\n\n\
         How to fix:\n\
         - pass whole instructions of the architecture that `--arch` names\n\
         - pass an object file without `--arch`"
    ),
    explanation!(
        "M1021",
        "machine code that the disassembler does not know",
        "The bytes are not an instruction of the supported subset, or are data.\n\n\
         Failing:\n\
         \x20   fol tool asm disasm --arch x86_64 picture.png\n\n\
         Fixed:\n\
         \x20   fol tool asm disasm program.o --symbol main\n\n\
         How to fix:\n\
         - check that `--arch` fits the bytes\n\
         - use `--symbol` to read one routine of an object file"
    ),
    explanation!(
        "M2002",
        "unknown type in an assembly module signature",
        "A `fn` of an `.asm` file declares a parameter or a result with a type that is\n\
         not one of the machine types of the assembler.\n\n\
         Failing:\n\
         \x20   fn twice(x: str) -> i64 { lea rax, [rdi + rdi]; ret }\n\n\
         Fixed:\n\
         \x20   fn twice(x: i64) -> i64 { lea rax, [rdi + rdi]; ret }\n\n\
         How to fix:\n\
         - use `i8` to `i64`, `u8` to `u64`, `f32`, `f64`, `bool`, `ptr` or `void`"
    ),
    explanation!(
        "M2003",
        "`$ret` without a result register",
        "`$ret` stands for the register that holds the result, and a routine that returns\n\
         `non` or has a naked convention has none.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(): non = { mov $ret, 1; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(): int[64] = { mov $ret, 1; ret; };\n\n\
         How to fix:\n\
         - declare the result type, or name a register"
    ),
    explanation!(
        "M2004",
        "stack parameter used inside an address",
        "The parameter is passed on the stack, so `$name` is a memory operand itself and\n\
         cannot be the base or index of another one.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(a: int, b: int, c: int, d: int, e: int, f: int, p: int[64]): int[64] = { mov rax, qword ptr [$p]; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(a: int, b: int, c: int, d: int, e: int, f: int, p: int[64]): int[64] = { mov rax, $p; mov rax, qword ptr [rax]; ret; };\n\n\
         How to fix:\n\
         - load the parameter into a register first"
    ),
    explanation!(
        "M2011",
        "unreachable assembly",
        "No path through the routine reaches the block at this label.\n\n\
         Failing:\n\
         \x20   fn one() -> i64 { mov rax, 1; ret; .dead: mov rax, 2; ret }\n\n\
         Fixed:\n\
         \x20   fn one() -> i64 { mov rax, 1; ret }\n\n\
         How to fix:\n\
         - delete the block, or jump to its label"
    ),
    explanation!(
        "M1009",
        "unsupported or unknown instruction mnemonic",
        "The assembly routine names an instruction mnemonic that does not exist on the\n\
         selected architecture or is outside the supported ISA subset.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(): non = { bogus rax; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(): non = { nop; ret; };\n\n\
         How to fix:\n\
         - verify the mnemonic spelling against the target ISA manual"
    ),
    explanation!(
        "M1014",
        "assembly operand width or class mismatch",
        "An instruction received operands whose bit widths or register classes cannot\n\
         be encoded together on the target architecture.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(a: int[32]): int[64] = { mov rax, $a; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(a: int[32]): int[64] = { movsxd rax, $a; ret; };\n\n\
         How to fix:\n\
         - match register widths or use an explicit sign/zero-extending move"
    ),
    explanation!(
        "M1015",
        "undefined local assembly label",
        "A branch or jump targets a local `.label` that was never defined inside the\n\
         same `asm` routine.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(): non = { jmp .missing; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(): non = { jmp .done; .done: ret; };\n\n\
         How to fix:\n\
         - define `.label:` inside the routine or use `@symbol` for an external symbol"
    ),
    explanation!(
        "M2001",
        "invalid assembly calling convention or ABI type",
        "An `asm` routine declared an unsupported calling convention or used a parameter\n\
         or return type that cannot cross the raw native ABI boundary directly.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(s: str): int[64] = { mov rax, 0; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(x: int[64]): int[64] = { mov rax, $x; ret; };\n\n\
         How to fix:\n\
         - use fixed-width scalars, raw pointers, or `non` across an `asm` signature"
    ),
    explanation!(
        "M2005",
        "callee-saved register clobbered without save and restore",
        "The assembly routine writes to a callee-saved hardware register (such as `rbx`,\n\
         `x19`, or `s0`) without saving and restoring it on the stack.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(a: int[64]): int[64] = { mov rbx, $a; mov rax, rbx; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(a: int[64]): int[64] = { push rbx; mov rbx, $a; mov rax, rbx; pop rbx; ret; };\n\n\
         How to fix:\n\
         - use a caller-saved scratch register, save/restore the register, or mark `allow_unsaved`"
    ),
    explanation!(
        "M2006",
        "stack pointer misaligned at call site",
        "The target ABI requires 16-byte stack alignment before executing a `call` or\n\
         `bl` instruction, and static stack tracking found a misaligned offset.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(): non = { call @helper; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(): non = { sub rsp, 8; call @helper; add rsp, 8; ret; };\n\n\
         How to fix:\n\
         - adjust the stack pointer to a 16-byte boundary before calling another routine"
    ),
    explanation!(
        "M2007",
        "unbalanced stack frame at return",
        "The routine executes `ret` with a non-zero net stack pointer delta relative to\n\
         function entry, which corrupts the caller's stack frame.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(): non = { sub rsp, 16; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(): non = { sub rsp, 16; add rsp, 16; ret; };\n\n\
         How to fix:\n\
         - restore the stack pointer to its entry value before every `ret`"
    ),
    explanation!(
        "M2008",
        "non-void assembly routine never writes its return register",
        "The `asm` signature declares a non-void return type, but static register-effect\n\
         analysis found no write to the ABI return register (`rax`/`xmm0`, `x0`, or `a0`).\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(a: int[64]): int[64] = { mov rcx, $a; ret; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(a: int[64]): int[64] = { mov $ret, $a; ret; };\n\n\
         How to fix:\n\
         - write the result into `$ret` (or the ABI return register) before returning"
    ),
    explanation!(
        "M2010",
        "assembly routine can fall off the end without returning",
        "Control flow reaches the end of a non-naked `asm` routine without executing a\n\
         `ret` instruction, which would execute whatever bytes follow in `.text`.\n\n\
         Failing:\n\
         \x20   asm[x86_64] bad(a: int[64]): int[64] = { mov $ret, $a; };\n\n\
         Fixed:\n\
         \x20   asm[x86_64] good(a: int[64]): int[64] = { mov $ret, $a; ret; };\n\n\
         How to fix:\n\
         - end every reachable exit path with `ret` or mark the routine `abi = \"naked\"`"
    ),
    explanation!(
        "M3001",
        "no assembly implementation available for target architecture",
        "The active build target does not match any architecture arm in the `asm`\n\
         declaration and no `fallback` FOL body was provided.\n\n\
         Failing:\n\
         \x20   asm[x86_64] only_x86(): int[64] = { mov rax, 1; ret; };\n\n\
         Fixed:\n\
         \x20   asm only_x86(): int[64] = { x86_64 = { mov rax, 1; ret; }; fallback = { return 1; }; };\n\n\
         How to fix:\n\
         - add an arm for the active target architecture or provide a `fallback` block"
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_code_returns_explanation_text() {
        let explanation = explanation("T1003").expect("T1003 should be registered");
        assert_eq!(explanation.code, "T1003");
        assert_eq!(explanation.title, "incompatible types");
        assert!(explanation.body.contains("do not"));
    }

    #[test]
    fn every_logic_code_explains_with_a_failing_and_a_fixed_example() {
        for code in (1001..=1007).map(|number| format!("Q{number}")) {
            let entry = explanation(&code).unwrap_or_else(|| panic!("{code} should be registered"));
            assert!(
                entry.body.contains("Failing:"),
                "{code} needs a failing example"
            );
            assert!(
                entry.body.contains("Fixed:"),
                "{code} needs a fixed example"
            );
        }
        assert!(explanation("T1009").is_none());
    }

    #[test]
    fn ownership_explanation_covers_v3_resource_boundaries() {
        let explanation = explanation("O1001").expect("O1001 should be registered");
        assert!(explanation.body.contains("result is discarded"));
        assert!(explanation.body.contains("clone-safe values clone"));
        assert!(explanation
            .body
            .contains("aggregates containing unique ownership move"));
        assert!(explanation.body.contains("reinitialize"));
        assert!(explanation.body.contains("place-aware projection IR"));
        assert!(explanation.body.contains("transfers a move-only"));
        assert!(explanation.body.contains("shared and borrowed pointer"));
        assert!(explanation
            .body
            .contains("spawn or async OS-thread boundary"));
        assert!(explanation.body.contains("channel endpoint acquisition"));
        assert!(explanation.body.contains("eventuals are move-only"));
        assert!(explanation.body.contains("`dfr` or `edf`"));
    }

    #[test]
    fn invalid_input_explanation_covers_empty_blocking_select() {
        let explanation = explanation("T1001").expect("T1001 should be registered");
        assert!(explanation.body.contains("blocking `select {}`"));
        assert!(explanation
            .body
            .contains("at least one `when channel as binding` arm"));
    }

    #[test]
    fn invalid_input_explanation_covers_deferred_report_boundary() {
        let explanation = explanation("T1001").expect("T1001 should be registered");
        assert!(explanation
            .body
            .contains("`report` appears inside `dfr` or `edf`"));
        assert!(explanation
            .body
            .contains("keep deferred bodies non-terminating"));
    }

    #[test]
    fn invalid_input_explanation_covers_recoverable_eventual_obligations() {
        let explanation = explanation("T1001").expect("T1001 should be registered");
        assert!(explanation
            .body
            .contains("recoverable eventual is discarded"));
        assert!(explanation
            .body
            .contains("left live at lexical fallthrough"));
        assert!(explanation.body.contains("`break`"));
        assert!(explanation.body.contains("`return`"));
        assert!(explanation.body.contains("`report`"));
        assert!(explanation.body.contains("overwritten"));
        assert!(explanation
            .body
            .contains("transferring it carries the obligation"));
        assert!(explanation.body.contains("await it exactly once"));
        assert!(explanation.body.contains("`check(...)` or `||`"));
    }

    #[test]
    fn unsupported_explanation_covers_v3_processor_boundaries() {
        let explanation = explanation("T1002").expect("T1002 should be registered");
        assert!(explanation.body.contains("any processor surface"));
        assert!(explanation.body.contains("direct named routine call"));
        assert!(explanation.body.contains("anonymous spawn form"));
        assert!(explanation.body.contains("one receiver lifecycle"));
        assert!(explanation.body.contains("forwards the handle"));
        assert!(explanation
            .body
            .contains("implicitly captures an outer local"));
        assert!(explanation
            .body
            .contains("cannot discharge a normal-path obligation"));
        assert!(explanation.body.contains("V4/FFI boundary"));
    }

    #[test]
    fn import_explanations_use_only_current_public_source_kinds() {
        let missing = explanation("R1001").expect("R1001 should be registered");
        assert!(missing.body.contains("declared bundled-std package"));
        assert!(!missing.body.contains("`std`/`pkg`"));

        let unsupported = explanation("R1002").expect("R1002 should be registered");
        assert!(unsupported.body.contains("other than `loc` or `pkg`"));
        assert!(unsupported.body.contains("quoted `pkg` import"));
        assert!(!unsupported.body.contains("`loc`, `std`"));
    }

    #[test]
    fn lookup_is_case_insensitive() {
        let upper = explanation("T1003").expect("T1003 should resolve");
        let lower = explanation("t1003").expect("t1003 should resolve");
        assert_eq!(upper, lower);
        assert_eq!(lower.code, "T1003");
    }

    #[test]
    fn lookup_tolerates_surrounding_whitespace() {
        assert_eq!(explanation("  t1003 ").map(|e| e.code), Some("T1003"));
    }

    #[test]
    fn unknown_code_returns_none() {
        assert!(explanation("Z9999").is_none());
        assert!(explanation("").is_none());
        assert!(explanation("EUNKNOWN").is_none());
    }

    #[test]
    fn family_labels_follow_the_code_prefix_case_insensitively() {
        assert_eq!(family_for_code("P1001").0, "PARSER");
        assert_eq!(family_for_code("R1003").0, "NAMES");
        assert_eq!(family_for_code("T1003").0, "TYPES");
        assert_eq!(family_for_code("O1001").0, "OWNERSHIP");
        assert_eq!(family_for_code("L1001").0, "LOWERING");
        assert_eq!(family_for_code("K1001").0, "PACKAGE");
        assert_eq!(family_for_code("K1101").0, "PACKAGE");
        assert_eq!(family_for_code("F1002").0, "BUILD");
        assert_eq!(family_for_code("B1000").0, "BACKEND");
        assert_eq!(family_for_code("t1003").0, "TYPES");
        assert_eq!(family_for_code("Z9999").0, "ERROR");
        assert_eq!(family_for_code("A1001").0, "ABI");
        assert_eq!(family_for_code("a1001").0, "ABI");
        assert_eq!(family_for_code("Q1002").0, "LOGIC");
        assert_eq!(family_for_code("q1007").0, "LOGIC");
    }

    /// The ABI family now carries registered codes.
    ///
    /// M0 reserved the family and asserted the registry stayed empty of it,
    /// because registering a code with no construction site documents a
    /// diagnostic that cannot be produced. M4 gave each of these a producer in
    /// `fol-abi`, so the guard becomes the opposite assertion.
    #[test]
    fn abi_codes_are_registered_with_construction_sites() {
        assert_eq!(family_for_code("A1001").0, "ABI");
        for code in [
            "A1001", "A1002", "A1003", "A1004", "A1005", "A1006", "A1007", "A1008", "A1009",
        ] {
            let explanation =
                explanation(code).unwrap_or_else(|| panic!("{code} should be registered"));
            assert_eq!(explanation.code, code);
            assert!(!explanation.title.is_empty());
            // An explanation that only restates the title is not an
            // explanation.
            assert!(explanation.body.len() > explanation.title.len() * 4);
        }
        // Nothing beyond the codes with producers.
        let registered: Vec<&str> = registered_codes()
            .filter(|code| code.starts_with('A'))
            .collect();
        assert_eq!(
            registered,
            vec!["A1001", "A1002", "A1003", "A1004", "A1005", "A1006", "A1007", "A1008", "A1009"]
        );
    }

    #[test]
    fn registered_codes_are_uppercase_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for code in registered_codes() {
            assert_eq!(code, code.to_ascii_uppercase(), "code must be uppercase");
            assert!(seen.insert(code), "duplicate registered code: {code}");
        }
        assert!(
            seen.len() >= 30,
            "registry should cover the real code surface"
        );
    }

    #[test]
    fn every_registered_code_has_a_recognized_family_prefix() {
        // Guards against registering a code whose prefix falls through to the
        // generic ERROR family, which would mean the letter is not a real stage.
        for code in registered_codes() {
            let (family, _) = family_for_code(code);
            assert_ne!(
                family, "ERROR",
                "registered code {code} has no recognized family prefix"
            );
        }
    }
}
