//! Every kind of parameter, on the host and on emulated AArch64.

use super::{compare_pairs, load_lowered_for_path, Comparison, Outcome, Pair};
use crate::FrontendConfig;
use fol_backend::BackendFolModel;
use fol_lower::LoweredWorkspace;
use fol_types::ResolvedTarget;

const SAMPLES: usize = 64;

fn lower(source: &str) -> LoweredWorkspace {
    let fixture = fol_testkit::TempFixture::new("fol_asm_verify_kinds");
    std::fs::create_dir_all(fixture.path()).unwrap();
    let file = fixture.path().join("kinds.fol");
    std::fs::write(
        &file,
        format!("{source}\nfun[] main(): int = {{ return 0; }};\n"),
    )
    .unwrap();
    let lowered = load_lowered_for_path(&file, &FrontendConfig::default());
    lowered.unwrap_or_else(|error| panic!("{error}")).0
}

/// Compares the pairs that `select` picks on each processor that runs here.
fn compare(source: &str, select: impl Fn(&mut LoweredWorkspace) -> Vec<Pair>) -> Vec<Comparison> {
    let mut machines = vec![(ResolvedTarget::host().unwrap(), None)];
    if fol_testkit::aarch64_c_compiler().is_some() {
        let target = ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap();
        machines.push((target, Some("qemu-aarch64")));
    } else {
        fol_testkit::skip("no C compiler and emulator for AArch64");
    }
    let run = |(target, runner)| {
        let mut lowered = lower(source);
        let pairs = select(&mut lowered);
        let model = BackendFolModel::Memo;
        compare_pairs(&lowered, model, &target, runner, pairs, SAMPLES, 42)
            .unwrap_or_else(|error| panic!("{}: {error}", target.as_str()))
            .expect("the driver should call every pair")
    };
    machines.into_iter().map(run).collect()
}

fn asm_pairs(lowered: &mut LoweredWorkspace) -> Vec<Pair> {
    let clones = lowered.clone_asm_fallbacks_for_verification();
    let pair = |(package, asm, fallback)| Pair {
        name: lowered.package(&package).unwrap().routine_decls[&asm]
            .name
            .clone(),
        asm,
        fallback,
    };
    clones.into_iter().map(pair).collect()
}

/// Pairs each routine `name_a` with `name_b`, for values that assembly routines
/// cannot take.
fn named_pairs(lowered: &mut LoweredWorkspace) -> Vec<Pair> {
    let routines = &lowered.entry_package().routine_decls;
    let find = |name: String| routines.values().find(|r| r.name == name).map(|r| r.id);
    let pair = |asm: &fol_lower::LoweredRoutine| {
        let name = asm.name.strip_suffix("_a")?;
        Some(Pair {
            name: name.to_string(),
            asm: asm.id,
            fallback: find(format!("{name}_b"))?,
        })
    };
    routines.values().filter_map(pair).collect()
}

/// Checks one line per pair: `name skipped` for a match, and otherwise the
/// name, the sample, the inputs and both results.
fn assert_outcomes(compared: &[Comparison], expected: &[&str]) {
    for comparison in compared {
        assert_eq!(comparison.skipped, []);
        assert_eq!(comparison.stderr, "");
        let show = |(name, outcome): &(String, Outcome)| match outcome {
            Outcome::Pass { tested, skipped } => {
                assert_eq!(tested + skipped, SAMPLES);
                format!("{name} {skipped}")
            }
            Outcome::Fail {
                sample,
                inputs,
                asm,
                fallback,
            } => format!("{name} #{sample} ({inputs}) {asm} {fallback}"),
        };
        let mut shown: Vec<String> = comparison.outcomes.iter().map(show).collect();
        shown.sort();
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(shown, expected);
    }
}

#[test]
fn scalars_of_every_type() {
    let mut source = String::new();
    let mut expected = Vec::new();
    for ty in [
        "int[8]", "int[16]", "int[32]", "int[64]", "int[u8]", "int[u16]", "int[u32]", "int[u64]",
        "bol", "flt[32]", "flt[64]",
    ] {
        let name = ty.replace(['[', ']'], "");
        let is_float = ty.starts_with("flt");
        let [copy, clear] = if is_float {
            [
                ["movaps $ret, $x", "fmov $ret, $x"],
                ["xorps $ret, $ret", "fsub $ret, $x, $x"],
            ]
        } else {
            [
                ["mov $ret, $x", "mov $ret, $x"],
                ["xor $ret, $ret", "movz $ret, #0"],
            ]
        };
        for (kind, [x86_64, aarch64]) in [("same", copy), ("wrong", clear)] {
            source.push_str(&format!(
                "asm[] {kind}_{name}(x: {ty}): {ty} = {{\n\
                 x86_64 = {{ {x86_64}; ret; }};\n\
                 aarch64 = {{ {aarch64}; ret; }};\n\
                 fallback = {{ return x; }};\n}};\n"
            ));
        }
        expected.push(format!("same_{name} 0"));
        expected.push(match ty {
            "bol" => format!("wrong_{name} #1 (p0=true) false true"),
            _ if is_float => format!("wrong_{name} #2 (p0=1.0) 0.0 1.0"),
            _ => format!("wrong_{name} #1 (p0=1) 0 1"),
        });
    }
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    assert_outcomes(&compare(&source, asm_pairs), &expected);
}

#[test]
fn lent_vectors_and_arrays() {
    let source = r#"
asm[] sum(v[bor]: vec[int[64]], n: int[64]): int[64] = {
    x86_64 = {
        xor rax, rax
        xor rcx, rcx
    .loop:
        cmp rcx, $n
        jge .done
        add rax, [$v + rcx * 8]
        inc rcx
        jmp .loop
    .done:
        ret
    };
    aarch64 = {
        mov x9, x0
        movz x0, #0
    .loop:
        cbz x1, .done
        ldr x10, [x9], #8
        add x0, x0, x10
        sub x1, x1, #1
        b .loop
    .done:
        ret
    };
    fallback = {
        var[mut] i: int[64] = 0;
        var[mut] total: int[64] = 0;
        loop (i < n) {
            total = total + v[i];
            i = i + 1;
        };
        return total;
    };
};
asm[] wrong_length(v[bor]: vec[int[u8]], n: int[64]): int[64] = {
    x86_64 = { mov rax, 0; ret; };
    aarch64 = { movz x0, #0; ret; };
    fallback = { return .len(v); };
};
asm[] clear(v[mut, bor]: vec[int[32]], n: int[64]): non = {
    x86_64 = {
    .loop:
        test $n, $n
        jle .done
        dec $n
        mov dword ptr [$v + $n * 4], 0
        jmp .loop
    .done:
        ret
    };
    aarch64 = {
    .loop:
        cbz x1, .done
        str wzr, [x0], #4
        sub x1, x1, #1
        b .loop
    .done:
        ret
    };
    fallback = {
        var[mut] i: int[64] = 0;
        loop (i < n) {
            v[i] = 0;
            i = i + 1;
        };
        return;
    };
};
asm[] wrong_clear(v[mut, bor]: vec[int[32]], n: int[64]): non = {
    x86_64 = { ret; };
    aarch64 = { ret; };
    fallback = {
        if (n > 7) {
            v[7] = 0;
        };
        return;
    };
};
asm[] ends(a[bor]: arr[flt[64], 4]): flt[64] = {
    x86_64 = { movsd xmm0, [$a]; addsd xmm0, [$a + 24]; ret; };
    aarch64 = { ldr d0, [x0]; ldr d1, [x0, #24]; fadd d0, d0, d1; ret; };
    fallback = { return a[0] + a[3]; };
};
asm[] wrong_end(a[bor]: arr[int[u8], 3]): int[u8] = {
    x86_64 = { movzx eax, byte ptr [$a]; ret; };
    aarch64 = { ldrb w0, [x0]; ret; };
    fallback = { return a[2]; };
};
asm[] mark(a[mut, bor]: arr[int[16], 3]): non = {
    x86_64 = { mov word ptr [$a + 2], 5; ret; };
    aarch64 = { movz w9, #5; strh w9, [x0, #2]; ret; };
    fallback = { a[1] = 5; return; };
};
asm[] wrong_mark(a[mut, bor]: arr[bol, 2]): int[32] = {
    x86_64 = { mov eax, 9; ret; };
    aarch64 = { movz w0, #9; ret; };
    fallback = { a[0] = not a[1]; return 9; };
};
asm[] quotient(x: int[64]): int[64] = {
    x86_64 = { mov rcx, $x; mov eax, 100; cqo; idiv rcx; ret; };
    aarch64 = { movz x9, #100; sdiv x0, x9, x0; ret; };
    fallback = { return 100 / x; };
};
"#;
    assert_outcomes(
        &compare(source, asm_pairs),
        &[
            "sum 0",
            "wrong_length #1 (p0(len=1), p1=1) 0 1",
            "clear 0",
            "wrong_clear #4 (p0(len=8), p1=8) () ()",
            "ends 0",
            "wrong_end #0 (p0=[44, 115, 82]) 44 82",
            "mark 0",
            "wrong_mark #1 (p0=[false, false]) 9 9",
            "quotient 1",
        ],
    );
}

#[test]
fn values_that_only_fol_routines_take() {
    let source = r#"
fun[] wide_a(x: int[128], y: int[u128]): int[128] = { return x; };
fun[] wide_b(x: int[128], y: int[u128]): int[128] = { return x; };
fun[] wrong_wide_a(x: int[u128], y: int[128]): int[128] = { return y; };
fun[] wrong_wide_b(x: int[u128], y: int[128]): int[128] = { return 0; };
fun[] owned_a(v: vec[int[64]], x: int[8]): int[64] = { return .len(v); };
fun[] owned_b(v: vec[int[64]], x: int[8]): int[64] = {
    var[mut] n: int[64] = 0;
    loop (n < .len(v)) {
        n = n + 1;
    };
    return n;
};
fun[] wrong_owned_a(v: vec[flt[32]]): flt[32] = { return v[0]; };
fun[] wrong_owned_b(v: vec[flt[32]]): flt[32] = { return v[0] + 0.5; };
fun[] array_a(x: int[32], a: arr[int[32], 3], y: flt[64]): int[32] = { return a[1]; };
fun[] array_b(x: int[32], a: arr[int[32], 3], y: flt[64]): int[32] = { return a[1]; };
fun[] wrong_array_a(a: arr[bol, 2]): bol = { return a[0]; };
fun[] wrong_array_b(a: arr[bol, 2]): bol = { return not a[0]; };
pro[] lent_a(v[mut, bor]: vec[int[128]]): non = { v[0] = 3; return; };
pro[] lent_b(v[mut, bor]: vec[int[128]]): non = { v[0] = 3; return; };
pro[] wrong_lent_a(v[mut, bor]: vec[int[u128]]): non = { v[0] = 3; return; };
pro[] wrong_lent_b(v[mut, bor]: vec[int[u128]]): non = { v[0] = 4; return; };
fun[] stacked_a(a: int, b: int, c: int, d: int, e: int, f: int, g: int[8], h: int[128], i: flt[32], j: bol): int[8] = { return g; };
fun[] stacked_b(a: int, b: int, c: int, d: int, e: int, f: int, g: int[8], h: int[128], i: flt[32], j: bol): int[8] = { return g; };
fun[] wrong_stacked_a(a: int, b: int, c: int, d: int, e: int, f: int, g: bol, h: int[128]): int[128] = { return h; };
fun[] wrong_stacked_b(a: int, b: int, c: int, d: int, e: int, f: int, g: bol, h: int[128]): int[128] = { return 0; };
fun[] unpaired_a(n: int): int = { return n; };
"#;
    assert_outcomes(
        &compare(source, named_pairs),
        &[
            "wide 0",
            "wrong_wide #1 (p0=1, p1=1) 1 0",
            "owned 0",
            "wrong_owned #1 (p0(len=1)) -48.5 -48.0",
            "array 0",
            "wrong_array #0 (p0=[true, true]) true false",
            "lent 1",
            "wrong_lent #1 (p0(len=1)) () ()",
            "stacked 0",
            "wrong_stacked #1 (p0=1, p1=1, p2=1, p3=1, p4=1, p5=1, p6=true, p7=1) 1 0",
        ],
    );
}
