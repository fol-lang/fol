use std::path::Path;
use std::process::Command;

fn run_folc(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run folc");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[cfg(target_arch = "x86_64")]
#[test]
fn inline_multiarch_asm_executes_and_bypasses_rust_codegen() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-exec");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("build.fol"),
        r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "asm_demo", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "asm_demo",
        root = "src/main.fol",
        fol_model = "core",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.fol"),
        r#"
typ Point: rec = {
    x: int[64];
    y: int[64];
};

asm[exp] add64(a: int[64], b: int[64]): int[64] = {
    x86_64 = {
        lea $ret, [$a + $b];
        ret;
    };
    aarch64 = {
        add $ret, $a, $b;
        ret;
    };
    riscv64 = {
        add $ret, $a, $b;
        ret;
    };
};

asm[x86_64] fib_iter(n: int[64]): int[64] = {
    mov rax, 0;
    mov rcx, 1;
    cmp $n, 0;
    jle .done;
.loop:
    mov rdx, rax;
    add rdx, rcx;
    mov rax, rcx;
    mov rcx, rdx;
    dec $n;
    jnz .loop;
.done:
    ret;
};

asm[x86_64] point_size(): int[64] = {
    mov $ret, .sizeof(Point);
    add $ret, .offsetof(Point, y);
    ret;
};

asm triple_fallback(x: int[64]): int[64] = {
    aarch64 = {
        add $ret, $x, $x;
        add $ret, $ret, $x;
        ret;
    };
    fallback = {
        return x * 3;
    };
};

asm[exp] popcnt64(x: int[64]): int[64] = {
    x86_64 = {
        popcnt $ret, $x;
        ret;
    };
    aarch64 = {
        fmov d0, $x;
        cnt v0.8b, v0.8b;
        addv b0, v0.8b;
        fmov $ret, d0;
        ret;
    };
    riscv64 = {
        cpop $ret, $x;
        ret;
    };
};

fun[] main(): int = {
    var s = add64(19, 23);
    var f = fib_iter(10);
    var p = point_size();
    var t = triple_fallback(7);
    var c = popcnt64(255);
    if (s == 42 and f == 55 and p == 24 and t == 21 and c == 8) {
        return 0;
    } else {
        return 1;
    };
};
"#,
    )
    .unwrap();

    // 1. Check passes (validating x86_64, aarch64, AND riscv64 arms statically!)
    let (ok, out, err) = run_folc(root, &["code", "check", "src/main.fol"]);
    assert!(ok, "folc check failed:\nstdout:\n{out}\nstderr:\n{err}");

    // 2. Emit Rust and assert the asm routines emit ONLY extern "C" bridges (zero lowered body!)
    let (ok, rust_out, err) = run_folc(root, &["code", "emit", "rust", "src/main.fol"]);
    assert!(
        ok,
        "folc emit rust failed:\nstdout:\n{rust_out}\nstderr:\n{err}"
    );
    fn collect_rs(dir: &Path, out: &mut String) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect_rs(&p, out);
                } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                    if let Ok(text) = std::fs::read_to_string(&p) {
                        out.push_str(&text);
                    }
                }
            }
        }
    }
    let mut emitted_rs = String::new();
    collect_rs(&root.join("target"), &mut emitted_rs);
    assert!(
        emitted_rs.contains("extern \"C\""),
        "expected extern \"C\" bridge in emitted Rust:\n{emitted_rs}"
    );
    assert!(
        emitted_rs.contains("__fol_asm_"),
        "expected __fol_asm_ link symbol in emitted Rust:\n{emitted_rs}"
    );

    // 3. Build and execute the native binary when the host supports popcnt.
    #[cfg(target_arch = "x86_64")]
    if !std::arch::is_x86_feature_detected!("popcnt") {
        fol_testkit::skip("host CPU lacks required x86_64 popcnt instruction");
        return;
    }
    let (ok, out, err) = run_folc(root, &["code", "run", "src/main.fol"]);
    assert!(ok, "folc run failed:\nstdout:\n{out}\nstderr:\n{err}");
}

#[test]
fn static_asm_diagnostics_catch_abi_and_encoding_errors_across_arches() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-diags");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();

    // Clobbering callee-saved x19 in an aarch64 arm is caught even on an x86_64 host!
    std::fs::write(
        root.join("src/clobber_arm.fol"),
        r#"
asm bad_arm(a: int[64]): int[64] = {
    x86_64 = { mov $ret, $a; ret; };
    aarch64 = { mov x19, $a; mov $ret, x19; ret; };
};
fun[] main(): int = { return 0; };
"#,
    )
    .unwrap();
    let (ok, out, err) = run_folc(root, &["code", "check", "src/clobber_arm.fol"]);
    let combined = format!("{out}\n{err}");
    assert!(!ok, "expected M2005 error for clobbered x19");
    assert!(
        combined.contains("M2005") && combined.contains("x19"),
        "expected M2005 mentioning x19, got:\n{combined}"
    );

    // Missing ret -> M2010
    std::fs::write(
        root.join("src/no_ret.fol"),
        r#"
asm[x86_64] no_ret(a: int[64]): int[64] = {
    mov $ret, $a;
};
fun[] main(): int = { return 0; };
"#,
    )
    .unwrap();
    let (ok, out, err) = run_folc(root, &["code", "check", "src/no_ret.fol"]);
    let combined = format!("{out}\n{err}");
    assert!(!ok, "expected M2010 error");
    assert!(
        combined.contains("M2010"),
        "expected M2010, got:\n{combined}"
    );

    // Non-ABI type `str` -> M2001
    std::fs::write(
        root.join("src/bad_type.fol"),
        r#"
asm[x86_64] bad_sig(s: str): int[64] = {
    mov $ret, 0;
    ret;
};
fun[] main(): int = { return 0; };
"#,
    )
    .unwrap();
    let (ok, out, err) = run_folc(root, &["code", "check", "src/bad_type.fol"]);
    let combined = format!("{out}\n{err}");
    assert!(!ok, "expected M2001 error");
    assert!(
        combined.contains("M2001"),
        "expected M2001, got:\n{combined}"
    );
}

#[test]
fn standalone_dot_asm_module_import_and_proof_contract_audit() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-module");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();

    // Standalone .asm module with .rodata + RIP-relative symbol + multiple exported functions
    std::fs::write(
        root.join("src/fast.asm"),
        r#"
.arch x86_64
.abi sysv64

.section .rodata, align=8
.sym const_bias:
    .u64 7

.section .text, align=16

.export fn add_bias(a: i64, b: i64) -> i64 {
    lea $ret, [$a + $b]
    add $ret, [rip + @const_bias]
    ret
}

.export fn scale3(x: i64) -> i64 {
    lea $ret, [$x + $x*2]
    ret
}
"#,
    )
    .unwrap();

    std::fs::write(
        root.join("src/main.fol"),
        r#"
use fast: asm = { "fast.asm" };

asm[exp, req = b >= 0, ens = result == a + b] checked_add(a: int[64], b: int[64]): int[64] = {
    x86_64 = {
        lea $ret, [$a + $b];
        ret;
    };
    aarch64 = {
        add $ret, $a, $b;
        ret;
    };
    riscv64 = {
        add $ret, $a, $b;
        ret;
    };
};

fun[] main(): int = {
    var x = fast::add_bias(10, 25);
    var y = fast::scale3(9);
    var z = checked_add(20, 22);
    if (x == 42 and y == 27 and z == 42) {
        return 0;
    } else {
        return 1;
    };
};
"#,
    )
    .unwrap();

    // Check must pass AND explicitly audit the trusted asm contract!
    let (ok, out, err) = run_folc(root, &["code", "check", "src/main.fol"]);
    let combined = format!("{out}\n{err}");
    assert!(ok, "folc check failed:\n{combined}");
    assert!(
        combined.contains("trusted asm contract"),
        "expected proof audit to surface trusted asm contract, got:\n{combined}"
    );

    #[cfg(target_arch = "x86_64")]
    {
        let (ok, out, err) = run_folc(root, &["code", "run", "src/main.fol"]);
        assert!(ok, "folc run failed:\nstdout:\n{out}\nstderr:\n{err}");
    }
}

#[test]
fn folc_tool_asm_check_assemble_disasm_and_inspect() {
    let dir = fol_testkit::TempFixture::new("fol-v6-tool-asm");
    let root = dir.path();
    std::fs::create_dir_all(root).unwrap();
    let asm_path = root.join("kern.asm");
    let obj_path = root.join("kern.o");
    std::fs::write(
        &asm_path,
        ".arch x86_64\n.abi sysv64\n.export fn inc(x: i64) -> i64 {\n    lea $ret, [$x + 1]\n    ret\n}\n",
    )
    .unwrap();

    let (ok, out, err) = run_folc(root, &["tool", "asm", "check", "kern.asm"]);
    assert!(ok, "tool asm check failed:\n{out}\n{err}");

    let (ok, out, err) = run_folc(root, &["tool", "asm", "asm", "kern.asm", "-o", "kern.o"]);
    assert!(ok, "tool asm asm failed:\n{out}\n{err}");
    assert!(obj_path.is_file());

    let (ok, out, err) = run_folc(root, &["tool", "asm", "disasm", "kern.o", "--annotated"]);
    assert!(ok, "tool asm disasm failed:\n{out}\n{err}");
    assert!(
        out.contains("lea rax, [rdi + 1]"),
        "unexpected disasm:\n{out}"
    );

    let (ok, out, err) = run_folc(root, &["tool", "asm", "inspect", "kern.o", "--json"]);
    assert!(ok, "tool asm inspect failed:\n{out}\n{err}");
    assert!(
        out.contains("\"abi_compliant\": true"),
        "unexpected inspect:\n{out}"
    );

    // Verify cross-target assembly & disassembly for AArch64 and RISC-V 64 via `folc tool asm`.
    let arm_asm = root.join("arm.asm");
    let arm_obj = root.join("arm.o");
    std::fs::write(
        &arm_asm,
        ".arch aarch64\n.abi aapcs64\n.export fn pop64(x: u64) -> u64 {\n    fmov d0, $x\n    cnt v0.8b, v0.8b\n    addv b0, v0.8b\n    fmov $ret, d0\n    ret\n}\n",
    )
    .unwrap();
    let (ok, out, err) = run_folc(
        root,
        &[
            "tool",
            "asm",
            "asm",
            "arm.asm",
            "--target",
            "aarch64-unknown-linux-gnu",
            "-o",
            "arm.o",
        ],
    );
    assert!(ok, "tool asm aarch64 assemble failed:\n{out}\n{err}");
    assert!(arm_obj.is_file());
    let (ok, out, err) = run_folc(root, &["tool", "asm", "disasm", "arm.o"]);
    assert!(ok, "tool asm aarch64 disasm failed:\n{out}\n{err}");
    assert!(
        out.contains("cnt v0.8b, v0.8b"),
        "unexpected aarch64 disasm:\n{out}"
    );

    let rv_asm = root.join("rv.asm");
    let rv_obj = root.join("rv.o");
    std::fs::write(
        &rv_asm,
        ".arch riscv64\n.abi lp64d\n.export fn add_rv(a: i64, b: i64) -> i64 {\n    add $ret, $a, $b\n    ret\n}\n",
    )
    .unwrap();
    let (ok, out, err) = run_folc(
        root,
        &[
            "tool",
            "asm",
            "asm",
            "rv.asm",
            "--target",
            "riscv64gc-unknown-linux-gnu",
            "-o",
            "rv.o",
        ],
    );
    assert!(ok, "tool asm riscv64 assemble failed:\n{out}\n{err}");
    assert!(rv_obj.is_file());
    let (ok, out, err) = run_folc(root, &["tool", "asm", "disasm", "rv.o"]);
    assert!(ok, "tool asm riscv64 disasm failed:\n{out}\n{err}");
    assert!(
        out.contains("add a0, a0, a1"),
        "unexpected riscv64 disasm:\n{out}"
    );
}

#[cfg(target_arch = "x86_64")]
#[test]
fn build_fol_add_asm_assembles_and_links_in_workspace() {
    let dir = fol_testkit::TempFixture::new("fol-v6-build-add-asm");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();

    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "asm_ws", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "asm_ws",
        root = "src/main.fol",
    });
    app.add_asm("src/extra.asm");
    graph.install(app);
    graph.add_run(app);
    return;
};
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/extra.asm"),
        ".arch x86_64\n.abi sysv64\n.export fn extra_bias(x: i64) -> i64 {\n    lea $ret, [$x + 7]\n    ret\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.fol"),
        r#"use extra: asm = { "extra.asm" };

fun[] main(): int = {
    var r: int[64] = extra::extra_bias(35);
    if (r == 42) {
        return 0;
    } else {
        return 1;
    };
};
"#,
    )
    .unwrap();

    let (ok, out, err) = run_folc(root, &["code", "run"]);
    assert!(
        ok,
        "folc code run with app.add_asm failed:\nstdout:\n{out}\nstderr:\n{err}"
    );
}

#[cfg(target_arch = "x86_64")]
#[test]
fn borrowed_vec_and_repr_c_record_layout_mutation_in_asm() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-borrowed-layout");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();

    // Field names deliberately out of alphabetical order (`zulu` before `alpha`)
    // to verify `.offsetof` and `#[repr(C)]` follow declaration order.
    std::fs::write(
        root.join("src/main.fol"),
        r#"typ Sample: rec = {
    zulu: int[8],
    alpha: int[64],
    beta: flt[64],
};

asm[] bump_sample(s[mut, bor]: Sample, delta: int[64]): non = {
    x86_64 = {
        mov rax, [$s + .offsetof(Sample, alpha)]
        add rax, $delta
        mov [$s + .offsetof(Sample, alpha)], rax
        ret
    };
    fallback = {
        s.alpha = s.alpha + delta;
        return;
    };
};

asm[] sum_vec_f64(v[bor]: vec[flt[64]], n: int[64]): flt[64] = {
    x86_64 = {
        xorpd xmm0, xmm0
        xor rcx, rcx
        cmp rcx, $n
        jge .done
    .lp:
        addsd xmm0, [$v + rcx * 8]
        inc rcx
        cmp rcx, $n
        jl .lp
    .done:
        ret
    };
    fallback = {
        var[mut] acc: flt[64] = 0.0;
        var[mut] i: int[64] = 0;
        loop (i < n) {
            acc = acc + v[i];
            i = i + 1;
        };
        return acc;
    };
};

pro[] main(): int = {
    var[mut] s: Sample = { zulu = 5, alpha = 10, beta = 2.5 };
    bump_sample([mut, bor]s, 32);
    var[mut] v: vec[flt[64]] = { 1.5, 2.5, 6.0 };
    var total: flt[64] = sum_vec_f64([bor]v, 3);
    if (s.zulu == 5 and s.alpha == 42 and total > 9.99 and total < 10.01) {
        return 0;
    } else {
        return 1;
    };
};
"#,
    )
    .unwrap();

    let (ok, out, err) = run_folc(root, &["code", "run", "src/main.fol"]);
    assert!(
        ok,
        "borrowed vec/record asm run failed:\nstdout:\n{out}\nstderr:\n{err}"
    );
}

#[test]
fn asm_inline_emits_core_arch_asm_and_executes_avx2_bmi2() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-inline-avx2");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();

    std::fs::write(
        root.join("src/main.fol"),
        r#"asm[inline] fast_popcnt(x: int[64]): int[64] = {
    x86_64 = {
        xor eax, eax
        popcnt $ret, $x
        ret
    };
    aarch64 = {
        fmov d0, $x
        cnt v0.8b, v0.8b
        addv b0, v0.8b
        fmov $ret, d0
        ret
    };
    riscv64 = {
        cpop $ret, $x
        ret
    };
};

asm[inline] fast_rorx(x: int[64]): int[64] = {
    x86_64 = {
        rorx $ret, $x, 4
        ret
    };
    aarch64 = {
        ror $ret, $x, 4
        ret
    };
    riscv64 = {
        li t0, 4
        ror $ret, $x, t0
        ret
    };
};

fun[] main(): int = {
    var p: int[64] = fast_popcnt(255);
    var r: int[64] = fast_rorx(64);
    if (p == 8 and r == 4) {
        return 0;
    } else {
        return 1;
    };
};
"#,
    )
    .unwrap();

    // 1. Emit Rust and confirm `asm[inline]` emits `core::arch::asm!` with NO `extern "C"`.
    let (ok, out, err) = run_folc(root, &["code", "emit", "rust", "src/main.fol"]);
    assert!(ok, "emit rust failed:\n{out}\n{err}");
    let mut emitted_rs = String::new();
    fn collect_rs(dir: &std::path::Path, out: &mut String) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect_rs(&p, out);
                } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                    if let Ok(text) = std::fs::read_to_string(&p) {
                        out.push_str(&text);
                    }
                }
            }
        }
    }
    collect_rs(&root.join("target"), &mut emitted_rs);
    assert!(
        emitted_rs.contains("core::arch::asm!"),
        "expected asm[inline] to emit core::arch::asm!, got:\n{emitted_rs}"
    );
    assert!(
        !emitted_rs.contains("extern \"C\""),
        "expected asm[inline] leaf routines to bypass extern \"C\" bridge"
    );

    #[cfg(target_arch = "x86_64")]
    let host_supports_run = std::arch::is_x86_feature_detected!("bmi2")
        && std::arch::is_x86_feature_detected!("popcnt");
    #[cfg(target_arch = "aarch64")]
    let host_supports_run = true;
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let host_supports_run = false;

    if !host_supports_run {
        fol_testkit::skip("host CPU lacks required asm[inline] instructions (bmi2/popcnt)");
        return;
    }

    let (ok, out, err) = run_folc(root, &["code", "run", "src/main.fol"]);
    assert!(ok, "asm[inline] run failed:\n{out}\n{err}");
}

#[cfg(target_arch = "x86_64")]
#[test]
fn hardened_narrow_inline_stack_args_and_asm_ptr_borrows() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-hardening");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("build.fol"),
        r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "asm_harden", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "asm_harden",
        root = "src/main.fol",
        fol_model = "core",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/ext_ptr.asm"),
        r#"
.arch x86_64
.abi sysv64

.section .text

.export fn sum_i64_buf(buf: ptr, n: i64) -> i64 {
    xor rax, rax
    xor rcx, rcx
    cmp rcx, $n
    jge .done
.loop:
    add rax, [$buf + rcx * 8]
    inc rcx
    cmp rcx, $n
    jl .loop
.done:
    ret
}

.export fn bump_i64_buf(buf: ptr, delta: i64) -> void {
    add [$buf], $delta
    ret
}
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.fol"),
        r#"
use ext: asm = { "ext_ptr.asm" };

asm[inline] add_i8(a: int[8], b: int[8]): int[8] = {
    x86_64 = {
        mov $ret, $a
        add $ret, $b
        ret
    };
};

asm[inline] add_i32(a: int[32], b: int[32]): int[32] = {
    x86_64 = {
        mov $ret, $a
        add $ret, $b
        ret
    };
};

asm[inline] widen_f32(x: flt[32]): flt[64] = {
    x86_64 = {
        cvtss2sd xmm0, xmm0
        ret
    };
};

asm[inline] xor_bol(a: bol, b: bol): bol = {
    x86_64 = {
        mov $ret, $a
        xor $ret, $b
        and $ret, 1
        ret
    };
};

asm[] sum8_stack(
    a: int[64], b: int[64], c: int[64], d: int[64],
    e: int[64], f: int[64], g: int[64], h: int[64]
): int[64] = {
    x86_64 = {
        push rbx
        mov rbx, $g
        mov $ret, $a
        add $ret, $b
        add $ret, $c
        add $ret, $d
        add $ret, $e
        add $ret, $f
        add $ret, rbx
        add $ret, $h
        pop rbx
        ret
    };
};

asm[] multi_exit(x: int[64]): int[64] = {
    x86_64 = {
        push rbx
        mov rbx, $x
        test rbx, rbx
        jz .zero
        lea $ret, [rbx + 10]
        pop rbx
        ret
    .zero:
        mov $ret, 42
        pop rbx
        ret
    };
};

pro[] main(): int = {
    var r8: int[8] = add_i8(-10, 3);
    var e8: int[8] = -7;
    var r32: int[32] = add_i32(-100, 45);
    var e32: int[32] = -55;
    var rf: flt[64] = widen_f32(6.5);
    var rb: bol = xor_bol(true, false);
    var s8: int[64] = sum8_stack(1, 2, 3, 4, 5, 6, 70, 80);
    var m1: int[64] = multi_exit(5);
    var m2: int[64] = multi_exit(0);
    var[mut] arr3: arr[int[64], 3] = { 10, 20, 30 };
    ext::bump_i64_buf([mut, bor]arr3, 5);
    var total: int[64] = ext::sum_i64_buf([bor]arr3, 3);
    if (r8 == e8 and r32 == e32 and rf > 6.49 and rf < 6.51 and rb and s8 == 171 and m1 == 15 and m2 == 42 and total == 65) {
        return 0;
    } else {
        return 1;
    };
};
"#,
    )
    .unwrap();

    let (ok, out, err) = run_folc(root, &["code", "run", "src/main.fol"]);
    assert!(ok, "hardened regression run failed:\n{out}\n{err}");
}

#[cfg(target_arch = "x86_64")]
#[test]
fn round2_atomics_barriers_nested_records_and_ext_ptr_repr_c() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-round2");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("build.fol"),
        r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "asm_r2", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "asm_r2",
        root = "src/main.fol",
        fol_model = "core",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/ext_rec.asm"),
        r#"
.arch x86_64
.abi sysv64

.section .text

.export fn ext_bump_padded(p: ptr, delta: i64) -> i64 {
    movsx rax, byte ptr [$p]
    add [$p + 8], $delta
    add rax, [$p + 8]
    ret
}
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.fol"),
        r#"
use ext: asm = { "ext_rec.asm" };

typ Padded: rec = {
    a: int[8];
    b: int[64];
};

asm[inline] cas_inl(slot[mut, bor]: arr[int[64], 1], exp: int[64], des: int[64]): int[64] = {
    x86_64 = {
        mov rax, $exp
        lock cmpxchg [$slot], $des
        ret
    };
};

asm[inline] fence_inl(): non = {
    x86_64 = {
        mfence
        pause
        ret
    };
};

asm[inline] rem_inl(n: int[64], d: int[64]): int[64] = {
    x86_64 = {
        mov rax, $n
        cqo
        idiv $d
        mov rax, rdx
        ret
    };
};

pro[] main(): int = {
    var[mut] slot: arr[int[64], 1] = { 10 };
    var old: int[64] = cas_inl([mut, bor]slot, 10, 42);
    fence_inl();
    var r: int[64] = rem_inl(-100, 7);
    var[mut] p: Padded = { a = -3, b = 50 };
    var s: int[64] = ext::ext_bump_padded([mut, bor]p, 15);
    if (old == 10 and slot[0] == 42 and r == -2 and p.b == 65 and s == 62) {
        return 0;
    } else {
        return 1;
    };
};
"#,
    )
    .unwrap();

    // Verify fence_inl does NOT emit `nomem` or `pure`, and rem_inl does NOT emit `pure`.
    let (ok, out, err) = run_folc(root, &["code", "emit", "rust", "src/main.fol"]);
    assert!(ok, "emit rust failed:\n{out}\n{err}");
    let mut emitted_rs = String::new();
    fn collect_rs(dir: &std::path::Path, out: &mut String) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect_rs(&p, out);
                } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                    if let Ok(text) = std::fs::read_to_string(&p) {
                        out.push_str(&text);
                    }
                }
            }
        }
    }
    collect_rs(&root.join("target"), &mut emitted_rs);
    assert!(
        emitted_rs.contains("#[repr(C)]"),
        "expected Padded passed to standalone .asm ptr to get #[repr(C)]"
    );
    assert!(
        !emitted_rs.contains("options(nostack, nomem, pure"),
        "expected fence/cas/idiv inline asm to omit `pure`"
    );

    let (ok, out, err) = run_folc(root, &["code", "run", "src/main.fol"]);
    assert!(ok, "round2 regression run failed:\n{out}\n{err}");
}

#[cfg(target_arch = "x86_64")]
#[test]
fn fast_asm_relink_cache_invalidates_on_live_edits() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-relink-cache");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "cache_probe", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "cache_probe",
        root = "src/main.fol",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
"#,
    )
    .unwrap();

    let write_sources = |ext_val: i64, out_val: i64, inl_val: i64, expected_sum: i64| {
        std::fs::write(
            root.join("src/kern.asm"),
            format!(
                ".arch x86_64\n.abi sysv64\n.export fn ext_k() -> i64 {{\n    mov $ret, {ext_val}\n    ret\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("src/main.fol"),
            format!(
                r#"use kern: asm = {{ "kern.asm" }};

asm[] ool_k(): int[64] = {{
    x86_64 = {{
        mov $ret, {out_val}
        ret
    }};
}};

asm[inline] inl_k(): int[64] = {{
    x86_64 = {{
        mov $ret, {inl_val}
        ret
    }};
}};

fun[] main(): int = {{
    var total: int[64] = kern::ext_k() + ool_k() + inl_k();
    if (total == {expected_sum}) {{
        return 0;
    }} else {{
        return 1;
    }};
}};
"#
            ),
        )
        .unwrap();
    };

    // 1. Initial build + run (populates .fol_rlib_cache)
    write_sources(10, 20, 30, 60);
    let (ok, out, err) = run_folc(root, &["code", "run"]);
    assert!(ok, "initial build failed:\n{out}\n{err}");

    // 2. Edit ONLY standalone `.asm` (must hit cached rlib, relink new .o, NOT return stale 60)
    std::fs::write(
        root.join("src/kern.asm"),
        ".arch x86_64\n.abi sysv64\n.export fn ext_k() -> i64 {\n    mov $ret, 100\n    ret\n}\n",
    )
    .unwrap();
    // Main still expects 60 -> must FAIL with exit 1 if new .asm took effect!
    let (ok_stale, _, _) = run_folc(root, &["code", "run"]);
    assert!(
        !ok_stale,
        "editing standalone .asm returned stale cached binary!"
    );

    // Update main to expect 150 -> must PASS
    write_sources(100, 20, 30, 150);
    let (ok, out, err) = run_folc(root, &["code", "run"]);
    assert!(ok, "rebuild after .asm edit failed:\n{out}\n{err}");

    // 3. Edit out-of-line `asm[]` -> must invalidate and pass with new sum
    write_sources(100, 200, 30, 330);
    let (ok, out, err) = run_folc(root, &["code", "run"]);
    assert!(
        ok,
        "rebuild after out-of-line asm[] edit failed:\n{out}\n{err}"
    );

    // 4. Edit `asm[inline]` -> must invalidate and pass with new sum
    write_sources(100, 200, 300, 600);
    let (ok, out, err) = run_folc(root, &["code", "run"]);
    assert!(ok, "rebuild after asm[inline] edit failed:\n{out}\n{err}");
}

#[cfg(target_arch = "x86_64")]
#[test]
fn static_and_shared_libraries_bundle_asm_symbols_for_c_callers() {
    let Some(compiler) = fol_testkit::require_c_compiler() else {
        return;
    };
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-libs");
    let base = dir.path();

    for (kind, pkg_name, lib_file) in [
        ("add_static_lib", "asmlibs_s", "libasmlibs_s.a"),
        ("add_shared_lib", "asmlibs_d", "libasmlibs_d.so"),
    ] {
        let root = base.join(pkg_name);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("build.fol"),
            format!(
                r#"pro[] build(): non = {{
    var build = .build();
    build.meta({{ name = "{pkg_name}", version = "0.1.0", kind = "lib" }});
    var graph = build.graph();
    var lib = graph.{kind}({{
        name = "{pkg_name}",
        root = "src/lib.fol",
    }});
    lib.set_abi_version({{ major = 1, minor = 0 }});
    lib.add_abi_export({{ routine = "compute_via_asm", symbol = "fol_asm_compute" }});
    graph.install(lib);
    return;
}};
"#
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("src/math.asm"),
            r#".arch x86_64
.abi sysv64
.export fn asm_lib_fma(a: i64, b: i64, c: i64) -> i64 {
    mov $ret, $a
    imul $ret, $b
    add $ret, $c
    ret
}
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("src/lib.fol"),
            r#"use m: asm = { "math.asm" };

asm[] inline_bias(x: int[64]): int[64] = {
    x86_64 = {
        lea $ret, [$x + 9]
        ret
    };
};

fun[exp] compute_via_asm(a: int[64], b: int[64], c: int[64]): int[64] = {
    return inline_bias(m::asm_lib_fma(a, b, c));
};
"#,
        )
        .unwrap();

        let (ok, out, err) = run_folc(&root, &["code", "build"]);
        assert!(
            ok,
            "building {kind} with asm failed:\nstdout:\n{out}\nstderr:\n{err}"
        );

        let lib_path = root.join(".fol/install/lib").join(lib_file);
        assert!(
            lib_path.is_file(),
            "expected installed library '{}' to exist",
            lib_path.display()
        );
        let inc_dir = root.join(".fol/install/include");

        let c_src = root.join("driver.c");
        std::fs::write(
            &c_src,
            format!(
                r#"#include <stdint.h>
#include "{pkg_name}.h"
int main(void) {{
    int64_t out = 0;
    if (fol_asm_compute(6, 7, 13, &out) != 0) return 2;
    return out == 64 ? 0 : 1;
}}
"#
            ),
        )
        .unwrap();

        let exe = root.join("driver");
        let mut cc = std::process::Command::new(&compiler);
        cc.arg("-I").arg(&inc_dir).arg(&c_src).arg(&lib_path);
        if kind == "add_static_lib" {
            cc.args(["-lpthread", "-ldl", "-lm"]);
        } else {
            cc.arg(format!(
                "-Wl,-rpath,{}",
                lib_path.parent().unwrap().display()
            ));
        }
        cc.arg("-o").arg(&exe);
        let cc_out = cc.output().expect("cc link");
        assert!(
            cc_out.status.success(),
            "C link against {kind} '{}' failed:\n{}",
            lib_path.display(),
            String::from_utf8_lossy(&cc_out.stderr)
        );
        let run = std::process::Command::new(&exe).status().unwrap();
        assert!(
            run.success(),
            "C driver linked against {kind} failed with exit {:?}",
            run.code()
        );
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn cpu_feature_gated_asm_arms_auto_dispatch_and_cache() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-feature-dispatch");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "asm_feat", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "asm_feat",
        root = "src/main.fol",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.fol"),
        r#"
asm[] tier_tag(x: int[64]): int[64] = {
    x86_64+avx2+fma = {
        lea $ret, [$x + 200]
        ret
    };
    x86_64+avx2 = {
        lea $ret, [$x + 100]
        ret
    };
    x86_64 = {
        lea $ret, [$x + 10]
        ret
    };
    aarch64+crc+dotprod = {
        add $ret, $x, #200
        ret
    };
    aarch64 = {
        add $ret, $x, #10
        ret
    };
    riscv64+v = {
        addi $ret, $x, 200
        ret
    };
    riscv64 = {
        addi $ret, $x, 10
        ret
    };
};

asm[] feat_with_fol_fallback(x: int[64]): int[64] = {
    x86_64+sse4_2 = {
        lea $ret, [$x + 7]
        ret
    };
    fallback = {
        return x + 7;
    };
};

asm[] dot_packed_u8(a[bor]: arr[int[32], 8], b[bor]: arr[int[32], 8]): int[64] = {
    x86_64+avx2 = {
        vmovdqu ymm0, [$a]
        vmovdqu ymm1, [$b]
        vpmaddubsw ymm2, ymm0, ymm1
        vmovdqu ymm3, ymm2
        vperm2i128 ymm4, ymm2, ymm3, 1
        vpaddw ymm2, ymm2, ymm4
        movd eax, xmm2
        and eax, 0xffff
        vzeroupper
        ret
    };
    x86_64 = {
        mov eax, [$a]
        mov ecx, [$b]
        imul eax, ecx
        ret
    };
};

pro[] main(): int = {
    var t1: int[64] = tier_tag(5);
    var t2: int[64] = tier_tag(5);
    var fb: int[64] = feat_with_fol_fallback(35);
    // Low 2 bytes of lane 0: a=(2,3), b=(4,5) -> 2*4 + 3*5 = 23; lane 16..17 identical -> 23+23 = 46!
    var a: arr[int[32], 8] = { 0x00000302, 0, 0, 0, 0x00000302, 0, 0, 0 };
    var b: arr[int[32], 8] = { 0x00000504, 0, 0, 0, 0x00000504, 0, 0, 0 };
    var dp: int[64] = dot_packed_u8([bor]a, [bor]b);
    var tier_ok: bol = (t1 == t2) and (t1 == 205 or t1 == 105 or t1 == 15);
    var dp_ok: bol = (dp == 46) or (dp == 0x0302 * 0x0504);
    if (tier_ok and fb == 42 and dp_ok) {
        return 0;
    } else {
        return 1;
    };
};
"#,
    )
    .unwrap();

    let (ok, out, err) = run_folc(root, &["code", "emit", "rust", "src/main.fol"]);
    assert!(ok, "emit rust for feature dispatch failed:\n{out}\n{err}");
    let mut emitted_rs = String::new();
    fn collect_rs(dir: &std::path::Path, out: &mut String) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect_rs(&p, out);
                } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                    if let Ok(text) = std::fs::read_to_string(&p) {
                        out.push_str(&text);
                    }
                }
            }
        }
    }
    collect_rs(&root.join("target"), &mut emitted_rs);
    assert!(
        emitted_rs.contains("AtomicU8")
            && emitted_rs.contains("is_x86_feature_detected!(\"avx2\")")
            && emitted_rs.contains("is_x86_feature_detected!(\"fma\")")
            && emitted_rs.contains("is_x86_feature_detected!(\"sse4.2\")")
            && emitted_rs.contains("__f0")
            && emitted_rs.contains("__base")
            && emitted_rs.contains("__fallback"),
        "expected cached AtomicU8 feature dispatch in emitted Rust:\n{emitted_rs}"
    );

    let (ok, out, err) = run_folc(root, &["code", "run", "src/main.fol"]);
    assert!(ok, "feature-gated asm run failed:\n{out}\n{err}");
}

#[test]
fn cpu_feature_gated_asm_rejects_unknown_feature_and_missing_baseline() {
    let dir = fol_testkit::TempFixture::new("fol-v6-asm-feature-errors");
    let root = dir.path();
    std::fs::create_dir_all(root).unwrap();

    let cases = [
        (
            "unknown_feat.fol",
            r#"
asm[] bad_feat(x: int[64]): int[64] = {
    x86_64+avx999 = {
        mov $ret, $x
        ret
    };
    x86_64 = {
        mov $ret, $x
        ret
    };
};
fun[] main(): int = { return 0; };
"#,
            "M3001",
        ),
        (
            "missing_baseline.fol",
            r#"
asm[] no_base(x: int[64]): int[64] = {
    x86_64+avx2 = {
        mov $ret, $x
        ret
    };
};
fun[] main(): int = { return 0; };
"#,
            "M3001",
        ),
        (
            "dup_feat.fol",
            r#"
asm[] dup_f(x: int[64]): int[64] = {
    x86_64+avx2+fma = {
        mov $ret, $x
        ret
    };
    x86_64+fma+avx2 = {
        mov $ret, $x
        ret
    };
    x86_64 = {
        mov $ret, $x
        ret
    };
};
fun[] main(): int = { return 0; };
"#,
            "M3001",
        ),
    ];

    for (file, src, expected_code) in cases {
        let p = root.join(file);
        std::fs::write(&p, src).unwrap();
        let (ok, out, err) = run_folc(root, &["code", "check", file]);
        let combined = format!("{out}\n{err}");
        assert!(
            !ok && combined.contains(expected_code),
            "expected {file} to fail with {expected_code}, got ok={ok}:\n{combined}"
        );
    }
}

#[test]
fn loop_invariant_folvec_slice_hoisting_emits_slice_helpers_and_runs() {
    let dir = fol_testkit::TempFixture::new("fol-v6-loop-slice-hoist");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "slice_hoist", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "slice_hoist",
        root = "src/main.fol",
        fol_model = "memo",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.fol"),
        r#"
typ Cell: rec = {
    ch: int[32];
    fg: int[32];
};

fun[] sum_vec(v[bor]: vec[int[64]]): int[64] = {
    var[mut] i: int[64] = 0;
    var n: int[64] = .len(v);
    var[mut] acc: int[64] = 0;
    while (i < n) {
        acc = acc + v[i];
        i = i + 1;
    };
    return acc;
};

pro[] fill_cells(cells[mut, bor]: vec[Cell], ch: int[32], fg: int[32]): non = {
    var[mut] i: int[64] = 0;
    var n: int[64] = .len(cells);
    while (i < n) {
        cells[i].ch = ch;
        cells[i].fg = fg;
        i = i + 1;
    };
    return;
};

pro[] main(): int = {
    var[mut] nums: vec[int[64]] = { 10, 20, 30, 40 };
    var[mut] cells: vec[Cell] = { { ch = 0, fg = 0 }, { ch = 0, fg = 0 } };
    fill_cells([mut, bor]cells, 65, 7);
    var total: int[64] = sum_vec([bor]nums);
    if (total == 100 and cells[0].ch == 65 and cells[1].fg == 7) {
        return 0;
    } else {
        return 1;
    };
};
"#,
    )
    .unwrap();

    let (ok, out, err) = run_folc(root, &["code", "emit", "rust", "src/main.fol"]);
    assert!(ok, "emit rust for slice hoisting failed:\n{out}\n{err}");
    let mut emitted_rs = String::new();
    fn collect_rs(dir: &std::path::Path, out: &mut String) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect_rs(&p, out);
                } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                    if let Ok(text) = std::fs::read_to_string(&p) {
                        out.push_str(&text);
                    }
                }
            }
        }
    }
    collect_rs(&root.join("target"), &mut emitted_rs);
    assert!(
        emitted_rs.contains("__fol_slice_")
            && emitted_rs.contains("rt::slice_get_ref")
            && emitted_rs.contains("rt::slice_get_mut"),
        "expected loop-invariant slice hoisting in emitted Rust:\n{emitted_rs}"
    );

    let (ok, out, err) = run_folc(root, &["code", "run", "src/main.fol"]);
    assert!(ok, "slice-hoisted run failed:\n{out}\n{err}");
}
