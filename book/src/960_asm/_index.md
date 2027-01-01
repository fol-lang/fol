# Native Assembly

FOL includes a first-class, multi-architecture native assembly system powered by
`follang-asma` (`asma`). Assembly routines compile directly to machine code
without invoking an external assembler (`gas`, `nasm`, or `llvm-mc`), while
still passing through static ABI, stack-balance, control-flow, and encoding
verification during `fol code check`.

Supported target architectures and object formats:

| Architecture | Default Calling Convention | Object Formats | Unwind Metadata |
|---|---|---|---|
| `x86_64` | `sysv64` (`win64` on Windows) | ELF, Mach-O, COFF | ELF `.eh_frame` (`SHT_X86_64_UNWIND`) |
| `aarch64` | `aapcs64` | ELF, Mach-O | ELF `.eh_frame` |
| `riscv64` | `lp64d` | ELF | ELF `.eh_frame` |

All three backends emit valid DWARF `.eh_frame` CIE and FDE unwind tables for
ELF objects so debuggers (`gdb`, `lldb`), profilers (`perf`), and stack
unwinders walk assembly frames accurately.

## Inline `asm` declarations

An `asm` routine declares a typed FOL signature and one or more architecture
arms, optionally accompanied by a portable FOL `fallback` block:

```fol
asm[] add_mul(a: int[64], b: int[64], c: int[64]): int[64] = {
    x86_64 = {
        mov $ret, $a
        imul $ret, $b
        add $ret, $c
        ret
    };
    aarch64 = {
        madd $ret, $a, $b, $c
        ret
    };
    riscv64 = {
        mul t0, $a, $b
        add $ret, t0, $c
        ret
    };
    fallback = {
        return a * b + c;
    };
};
```

Named parameters (`$a`, `$b`, `$c`) and the return slot (`$ret`) bind directly
to the active calling convention's registers or stack-argument slots (for
example, `rdi`, `rsi`, `rdx` and `rax` on `x86_64 / sysv64`; `x0`, `x1`, `x2`
on `aarch64 / aapcs64`; `a0`, `a1`, `a2` on `riscv64 / lp64d`).

Single-architecture shorthand is also available when a routine targets only one
ISA:

```fol
asm[x86_64] popcnt64(x: int[64]): int[64] = {
    popcnt $ret, $x
    ret
};
```

## CPU feature-gated arms and automatic runtime dispatch

Portable binaries cannot unconditionally execute AVX2, FMA, AArch64 CRC/DotProd,
or RISC-V Vector instructions on older CPUs. Target arms can attach one or more
`+feature` qualifiers:

```fol
asm[] scan_fast(buf[bor]: vec[int[8]], len: int[64]): int[64] = {
    x86_64+avx2+fma = {
        // AVX2 + FMA kernel
        ...
    };
    x86_64+avx2 = {
        // AVX2 kernel
        ...
    };
    x86_64 = {
        // Portable x86_64 SSE2 baseline
        ...
    };
    aarch64+dotprod = {
        // ARMv8.2+ DotProd kernel
        ...
    };
    aarch64 = {
        // Baseline NEON kernel
        ...
    };
    riscv64+v = {
        // RVV 1.0 kernel
        ...
    };
    riscv64 = {
        // Scalar RV64GC baseline
        ...
    };
};
```

Key rules enforced by `fol code check` and `fol-backend`:

- **Portable baseline requirement (`M3001`)**: Whenever an architecture declares
  one or more `+feature` arms, the routine must also provide either a baseline
  arm for that architecture (with no `+feature` qualifiers) or a FOL `fallback`
  block.
- **Specificity ordering**: Feature arms are checked from most-specific (most
  required features) to least-specific, falling through to the baseline arm or
  FOL `fallback`.
- **Dispatch on `x86_64`**: A routine with feature arms is called through a
  dispatcher that asks the CPU (`cpuid` and `xgetbv`) which features it has and
  jumps to the first arm it satisfies. It asks on every call, so give a
  feature-gated routine a whole buffer to work on rather than one element.
- **Other architectures**: `aarch64` and `riscv64` builds check their feature arms
  but do not select them; the baseline arm or the FOL `fallback` runs.
- **Static verification of all arms**: Every declared arm — including
  non-host architectures and feature tiers — is parsed, ABI-checked, and encoded
  during `fol code check`.

Supported feature names:

- `x86_64`: `sse3`, `ssse3`, `sse4.1` (`sse4_1`), `sse4.2` (`sse4_2`),
  `popcnt`, `lzcnt` (`abm`), `avx`, `avx2`, `fma`, `bmi1`, `bmi2`, `aes`,
  `pclmulqdq`, `vaes`, `vpclmulqdq`, `sha`, `adx`, `f16c`, `avx512f`,
  `avx512bw`, `avx512dq`, `avx512vl`
- `aarch64`: `neon`, `crc`, `aes`, `sha2`, `sha3`, `pmull`, `dotprod`, `lse`,
  `fp16`, `sve`, `sve2`, `i8mm`
- `riscv64`: `v`, `zba`, `zbb`, `zbc`, `zbs`, `zknh`, `zkne`, `zknd`

## Small routines with `asm[inline]`

`asm[inline]` marks a small leaf routine as one that may be expanded at its call
sites. The compiler infers the registers it clobbers and whether it touches
memory or flags from the body:

```fol
asm[inline] ror4(x: int[64]): int[64] = {
    x86_64 = {
        rorx $ret, $x, 4
        ret
    };
    aarch64 = {
        ror $ret, $x, #4
        ret
    };
    riscv64 = {
        li t0, 4
        ror $ret, $x, t0
        ret
    };
};
```

On Linux targets an `asm[inline]` routine is currently emitted as an ordinary
function and called like any other `asm` routine.

The `qemu-virt-rv64` board image takes the `riscv64` arm of an `asm` routine in
the same way, as long as the arm is not feature-gated. There is no arm for the
Cortex-M processors, so on `mps2-an386` and in the Cortex-M static library an
`asm` routine needs a FOL `fallback`.

## Promises of `asm` routines

An `asm` routine can promise `no_panic`, `no_alloc` and `no_io` like any other
[routine](../500_items/200_routines/_index.md):

```fol
asm[no_panic, no_alloc, no_io] same64(x: int[64]): int[64] = {
    x86_64 = {
        mov $ret, $x
        ret
    };
    aarch64 = {
        mov $ret, $x
        ret
    };
    riscv64 = {
        mv $ret, $x
        ret
    };
};
```

The compiler does not check what the instructions do. It believes the promise,
and `fol tool proof audit` lists it as `asm-promise`. A `fallback` block is FOL
code and is checked. An `asm` routine without the promise breaks the promise of
every routine that calls it.

## Standalone `.asm` modules

Larger kernels with `.rodata` constant tables, `.data`/`.bss` globals, or
multiple cooperating helper functions belong in standalone `.asm` files:

```asm
.arch x86_64
.abi sysv64

.section .rodata
.align 32
MASK_LOW:
    .quad 0x0f0f0f0f0f0f0f0f
    .quad 0x0f0f0f0f0f0f0f0f
    .quad 0x0f0f0f0f0f0f0f0f
    .quad 0x0f0f0f0f0f0f0f0f

.section .text
.export fn mask_first(p: ptr) -> i64 {
    mov $ret, [$p]
    and $ret, [rip + MASK_LOW]
    ret
}
```

Import a `.asm` module directly in FOL source or attach it from `build.fol`:

```fol
use kern: asm = { "kern.asm" };
```

```fol
app.add_asm({ path = "src/kern.asm" });
```

Static and shared libraries built via `add_static_lib` / `add_shared_lib`
automatically archive and bundle all active assembly object files so C callers
link cleanly with no extra link flags.

## Borrowed buffers, pointers, and record layout constants

Assembly routines accept fixed-width scalars (`int[8..64]`, `uint[8..64]`,
`flt[32..64]`, `bol`), raw pointers, and borrowed buffers or records
(`[bor]` / `[mut, bor]` of `vec[T]`, `arr[T, N]`, or `rec` types). Records
passed across an `asm` boundary automatically receive C-compatible layout, and
their compile-time layout constants are available inside assembly bodies:

- `.sizeof(TypeName)` — total size in bytes
- `.alignof(TypeName)` — alignment in bytes
- `.offsetof(TypeName, field)` — byte offset of `field`

## Proof contracts on `asm`

Assembly declarations participate in FOL's proof system through `req` and `ens`
clauses:

```fol
asm[req = n >= 0, ens = ret >= 0] clamp_pos(n: int[64]): int[64] = {
    x86_64 = {
        xor $ret, $ret
        cmp $n, 0
        cmovg $ret, $n
        ret
    };
};
```

Callers inherit the precondition obligations, and downstream proofs may rely on
the declared postcondition.

## Static verification and diagnostic codes

Every `asm` arm and `.asm` module is verified statically before linking:

| Code | Meaning |
|---|---|
| `M1001` | Assembly syntax or parse error |
| `M1009` | Unsupported or unknown instruction mnemonic for target architecture |
| `M1014` | Immediate or displacement operand out of architectural range |
| `M1015` | Undefined local branch label |
| `M2001` | Invalid calling convention or non-ABI-safe parameter/return type |
| `M2005` | Callee-saved register clobbered without save/restore (override with `allow_unsaved`) |
| `M2006` | Unaligned stack pointer at `call` site (requires 16-byte alignment) |
| `M2007` | Non-zero net stack delta at `ret` or mismatched stack depth across CFG joins |
| `M2008` | Control-flow path falls off function end without returning |
| `M2010` | Non-void function returns without initializing the return register |
| `M3001` | Missing target arm/fallback, duplicate arm, unknown CPU feature, or missing baseline |

Run `fol code explain M2005` (or any code above) for detailed examples and fixes.

## CLI tools and editor LSP

Standalone inspection and round-trip tools are built into `folc`:

```bash
folc tool asm check    path/to/kernel.asm
folc tool asm assemble path/to/kernel.asm -o kernel.o
folc tool asm disasm   kernel.o
folc tool asm inspect  kernel.o
folc tool asm verify   [path] [--routine <name>] [--samples <N>] [--seed <u64>] [--json]
```

`fol tool asm verify` differentially tests every `asm` routine that has both a
host-architecture arm and a `fallback = { ... }` body by compiling the pure-FOL
fallback alongside the native `asm` implementation and running boundary values,
SIMD tail lengths (`0..=65`), and deterministic random inputs through both,
reporting the exact failing sample on any return-value or mutated-buffer
mismatch.

Opening a `.asm` file in an editor connected to `fol-editor` LSP provides live
`M1001`–`M3001` diagnostics, document symbols for assembly functions, and hover
cards displaying calling-convention register mappings (`$param -> reg`),
instruction register/flag/stack effects, and static CFG/ABI summaries.
