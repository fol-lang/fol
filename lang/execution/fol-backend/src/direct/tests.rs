//! End-to-end differential tests comparing `BackendTarget::DirectDev` against `BackendTarget::Rust`.

use crate::emit::{
    build_generated_crate_with_rustc, emit_backend_artifact,
    emit_generated_crate_skeleton_for_config, prepare_backend_build_paths, write_generated_crate,
};
use crate::testing::lowered_workspace_from_entry_path;
use crate::{
    BackendArtifact, BackendBuildProfile, BackendConfig, BackendMode, BackendProductKind,
    BackendSession, BackendTarget,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

type RunOutput = (Option<i32>, String, String);

fn run_binary(path: &Path, args: &[&str]) -> RunOutput {
    let output = Command::new(path)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to run '{}': {e}", path.display()));
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn compile_direct_and_rust(name: &str, entry_path: &Path, args: &[&str]) -> (RunOutput, RunOutput) {
    let workspace = lowered_workspace_from_entry_path(entry_path);
    let session = BackendSession::new(workspace);

    let direct_fixture = fol_testkit::TempFixture::new(&format!("{name}_direct"));
    let direct_cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let direct_artifact = emit_backend_artifact(&session, &direct_cfg, direct_fixture.path())
        .unwrap_or_else(|e| panic!("DirectDev build failed for '{name}': {e}"));
    let BackendArtifact::CompiledBinary {
        binary_path: direct_bin,
        ..
    } = direct_artifact
    else {
        panic!("expected CompiledBinary from DirectDev for '{name}'");
    };

    let rust_fixture = fol_testkit::TempFixture::new(&format!("{name}_rust"));
    let rust_cfg = BackendConfig {
        target: BackendTarget::Rust,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let paths = prepare_backend_build_paths(rust_fixture.path()).expect("rust build paths");
    let source_artifact = emit_generated_crate_skeleton_for_config(&session, &rust_cfg)
        .unwrap_or_else(|e| panic!("Rust skeleton failed for '{name}': {e}"));
    let crate_root = write_generated_crate(Path::new(&paths.build_root), &source_artifact)
        .unwrap_or_else(|e| panic!("write crate failed for '{name}': {e}"));
    let asm_objects =
        crate::emit::emit_workspace_asm_objects(&session, &rust_cfg, Path::new(&paths.build_root))
            .unwrap_or_else(|e| panic!("asm objects failed for '{name}': {e}"));
    let mut native_link_args = Vec::new();
    for obj in &asm_objects {
        native_link_args.push(std::ffi::OsString::from("-C"));
        let mut arg = std::ffi::OsString::from("link-arg=");
        arg.push(obj.as_os_str());
        native_link_args.push(arg);
    }
    let rust_bin = build_generated_crate_with_rustc(
        &crate_root,
        &paths,
        &rust_cfg.machine_target,
        BackendBuildProfile::Debug,
        BackendProductKind::Executable,
        &native_link_args,
    )
    .unwrap_or_else(|e| panic!("Rust build failed for '{name}': {e}"));

    let direct_out = run_binary(Path::new(&direct_bin), args);
    let rust_out = run_binary(&rust_bin, args);
    (direct_out, rust_out)
}

fn assert_direct_matches_rust(name: &str, source: &str) {
    assert_direct_matches_rust_with_args(name, source, &[]);
}

fn assert_direct_matches_rust_with_args(name: &str, source: &str, args: &[&str]) {
    let src_fixture = fol_testkit::TempFixture::new(&format!("{name}_src"));
    fs::create_dir_all(src_fixture.path()).expect("src dir");
    let entry = src_fixture.path().join("main.fol");
    fs::write(&entry, source).expect("write fol source");
    let (direct_out, rust_out) = compile_direct_and_rust(name, &entry, args);
    assert_eq!(
        direct_out, rust_out,
        "parity mismatch for '{name}':\n  DirectDev = {direct_out:?}\n  Rust      = {rust_out:?}"
    );
}

fn assert_example_matches_rust(name: &str, rel_entry: &str) {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("repo root");
    let entry = repo_root.join(rel_entry);
    assert!(entry.is_file(), "example missing: {}", entry.display());
    let (direct_out, rust_out) = compile_direct_and_rust(name, &entry, &[]);
    assert_eq!(
        direct_out, rust_out,
        "example parity mismatch for '{name}':\n  DirectDev = {direct_out:?}\n  Rust      = {rust_out:?}"
    );
}

#[test]
fn diff_arithmetic_widths_recursion_and_loops() {
    assert_direct_matches_rust(
        "diff_arith_fib",
        r#"
fun[] fib(n: int): int = {
    if (n <= 1) {
        return n;
    };
    return fib(n - 1) + fib(n - 2);
};

fun[] many_args(a: int, b: int, c: int, d: int, e: int, f: int, g: int, h: int): int = {
    return a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8;
};

pro[] main(): int = {
    var a8: i8 = -10;
    var b8: i8 = 3;
    var u8v: u8 = 250;
    var u16v: u16 = 60000;
    var i32v: i32 = -100000;
    var u32v: u32 = 3000000000;
    .echo(a8 / b8);
    .echo(a8 % b8);
    .echo(u8v);
    .echo(u16v);
    .echo(i32v);
    .echo(u32v);
    .echo(fib(10));
    .echo(many_args(1, 2, 3, 4, 5, 6, 7, 8));
    var[mut] sum: int = 0;
    var[mut] i: int = 1;
    loop (i <= 10) {
        sum = sum + i;
        i = i + 1;
    };
    .echo(sum);
    return 0;
};
"#,
    );
}

#[test]
fn diff_floats_nan_comparisons_and_casts() {
    assert_direct_matches_rust(
        "diff_floats",
        r#"
pro[] main(): int = {
    var a: flt = 3.5;
    var b: flt = -2.25;
    .echo(a + b);
    .echo(a - b);
    .echo(a * b);
    .echo(a / 2.0);
    .echo(-a);
    .echo(a < b);
    .echo(a <= a);
    .echo(a > b);
    .echo(a >= a);
    .echo(a == a);
    .echo(a != b);

    var nan: flt = 0.0 / 0.0;
    .echo(nan == nan);
    .echo(nan != nan);
    .echo(nan < 1.0);
    .echo(nan <= 1.0);
    .echo(nan > 1.0);
    .echo(nan >= 1.0);
    .echo(.is_nan(nan));
    .echo(.flt_is_finite(a));
    .echo(.flt_is_finite(nan));
    .echo(.flt_abs(b));
    .echo(.flt_floor(3.9));
    .echo(.flt_ceil(3.1));
    .echo(.flt_round(3.6));
    .echo(.flt_to_int(-7.8));
    .echo(.int_to_flt(42));
    .echo(.sqrt(9.0));

    var f32a: f32 = 1.5;
    var f32b: f32 = 2.5;
    .echo(f32a + f32b);
    return 0;
};
"#,
    );
}

#[test]
fn diff_records_nested_mutation_and_entries() {
    assert_direct_matches_rust(
        "diff_rec_ent",
        r#"
typ Inner: rec = {
    val: int;
};

typ Outer: rec = {
    inner: Inner;
    tag: str;
};

typ Shape: ent = {
    con Circle: int;
    con Rect: Outer;
    con Empty;
};

fun[] score(s: Shape): int = {
    when (s) {
        is(Shape::Circle(r)) {
            return r * r;
        }
        is(Shape::Rect(o)) {
            return o.inner.val + .len(o.tag);
        }
        is(Shape::Empty) {
            return -1;
        }
    };
    return 0;
};

pro[] main(): int = {
    var[mut] o: Outer = { inner = { val = 10 }, tag = "abc" };
    o.inner.val = 25;
    .echo(o.inner.val);
    .echo(o.tag);
    var c: Shape = Shape::Circle(5);
    var r: Shape = Shape::Rect(o);
    var e: Shape = Shape::Empty;
    .echo(score(c));
    .echo(score(r));
    .echo(score(e));
    return 0;
};
"#,
    );
}

#[test]
fn diff_arrays_vectors_slices_sort_and_strings() {
    assert_direct_matches_rust(
        "diff_containers",
        r#"
pro[] main(): int = {
    var[mut] arr: arr[int, 4] = { 10, 20, 30, 40 };
    arr[2] = 99;
    .echo(arr[0]);
    .echo(arr[2]);
    .echo(.len(arr));

    var[mut] v: vec[int] = { 5, 1, 4, 2, 3 };
    v.push(9);
    .echo(.len(v));
    .echo(v[5]);
    var popped: opt[int] = v.pop();
    when (popped) {
        on(x) {
            .echo(x);
        }
        * {
            .echo(-1);
        }
    };
    v.swap(0, 4);
    v.sort();
    .echo(v[0]);
    .echo(v[4]);

    var sl: vec[int] = v[1:4];
    .echo(.len(sl));
    .echo(sl[0]);
    .echo(sl[2]);

    var s1: str = "hello";
    var s2: str = " world";
    var s3: str = s1 + s2;
    .echo(s3);
    .echo(.len(s3));
    .echo(s1 == "hello");
    .echo(s1 < s2);
    .echo(.str_upper(s1));
    .echo(.str_trim("  hi  "));
    .echo(.str_replace("a-b-c", "-", ":"));
    .echo(.int_to_str(-42));
    .echo(.parse_int("  123 ", 0));
    .echo(.parse_int("bad", -7));
    return 0;
};
"#,
    );
}

#[test]
fn diff_optional_error_and_recoverable_routines() {
    assert_direct_matches_rust(
        "diff_recoverable",
        r#"
fun[] divide_safe(a: int, b: int): int / str = {
    if (b == 0) {
        report "zero";
    };
    return a / b;
};

pro[] main(): int = {
    var ok_v: int = divide_safe(20, 4) || on(err) {
        .echo(err);
        -1
    };
    var err_v: int = divide_safe(20, 0) || on(err) {
        .echo(err);
        -99
    };
    .echo(ok_v);
    .echo(err_v);

    var o1: opt[int] = 77;
    var o2: opt[int] = nil;
    when (o1) {
        on(x) { .echo(x); }
        * { .echo(0); }
    };
    when (o2) {
        on(x) { .echo(x); }
        * { .echo(111); }
    };

    var wide: int = 500;
    var zero: u8 = 0;
    var[mut] caught: int = 0;
    var _n: u8 = .narrow(wide) || on(e) {
        caught = e;
        zero
    };
    .echo(caught);
    return 0;
};
"#,
    );
}

#[test]
fn diff_borrows_pointers_and_weak_upgrade() {
    assert_direct_matches_rust(
        "diff_borrows_ptrs",
        r#"
pro[] bump(x[mut, bor]: int): non = {
    x = x + 10;
    return;
};

fun[] read_bor(x[bor]: int): int = {
    return x + 1;
};

pro[] make_dangling_weak(): ptr[weak, int] = {
    var init: int = 123;
    var sp: ptr[shared, int] = [ref]init;
    .echo([drf]sp);
    var wk: ptr[weak, int] = [weak]sp;
    var alive: opt[ptr[shared, int]] = [upg]wk;
    when (alive) {
        on(s) { .echo([drf]s); }
        * { .echo(-1); }
    };
    return wk;
};

pro[] main(): int = {
    var[mut] n: int = 5;
    bump([mut, bor]n);
    .echo(n);
    .echo(read_bor([bor]n));

    var[mut] seed: int = 42;
    var[mut] up: ptr[int] = [ref]seed;
    .echo([drf]up);
    [drf]up = 84;
    .echo([drf]up);

    var w: ptr[weak, int] = make_dangling_weak();
    var dead: opt[ptr[shared, int]] = [upg]w;
    when (dead) {
        on(s) { .echo([drf]s); }
        * { .echo(999); }
    };
    return 0;
};
"#,
    );
}

#[test]
fn diff_closures_and_routine_refs() {
    assert_direct_matches_rust(
        "diff_closures",
        r#"
fun[] triple(x: int): int = {
    return x * 3;
};

fun[] apply(f: {fun (x: int): int}, v: int): int = {
    return f(v);
};

pro[] main(): int = {
    var fn_ref: {fun (x: int): int} = triple;
    .echo(apply(fn_ref, 7));

    var base: int = 100;
    var scale: int = 2;
    var cl: {fun (x: int): int} = fun(x: int)[base[cpy], scale[cpy]]: int = {
        return base + x * scale;
    };
    .echo(cl(5));
    .echo(apply(cl, 9));
    return 0;
};
"#,
    );
}

#[test]
fn diff_globals_defer_fin_and_bitwise_hooks() {
    assert_direct_matches_rust(
        "diff_globals_bits",
        r#"
var GLOBAL_NUM: int = 10;
var LABEL: str = "init";

typ Ticket()(fin): rec = {
    id: int;
};

pro (Ticket) finalize(): non = {
    .echo(self.id);
    return;
};

pro[] run_scoped(): non = {
    dfr {
        .echo("deferred");
    };
    var t: Ticket = { id = 77 };
    .echo("body");
    return;
};

pro[] main(): int = {
    .echo(GLOBAL_NUM);
    .echo(LABEL);
    run_scoped();
    .echo(.bit_and(15, 6));
    .echo(.bit_or(8, 3));
    .echo(.bit_xor(15, 5));
    .echo(.shl(1, 5));
    .echo(.shr(-16, 2));
    .echo(.ushr(-1, 60));
    .echo(.pop_count(255));
    .echo(.clz(1));
    .echo(.ctz(16));
    .echo(.min(3, -5));
    .echo(.max(3, -5));
    .echo(.abs(-42));
    .echo(.saturating_add(9223372036854775800, 100));
    return 0;
};
"#,
    );
}

#[test]
fn diff_inline_asm_and_type_introspection() {
    assert_direct_matches_rust(
        "diff_asm_introspect",
        r#"
asm[] asm_mul_add(a: int, b: int, c: int): int = {
    x86_64 = {
        mov rax, rdi
        imul rax, rsi
        add rax, rdx
        ret
    }
    fallback = {
        return a * b + c;
    }
};

typ Pair: rec = {
    a: int;
    b: int;
};

pro[] main(): int = {
    .echo(asm_mul_add(6, 7, 5));
    var p: Pair = { a = 1, b = 2 };
    .echo(.size_of(p));
    .echo(.type_name(p));
    return 0;
};
"#,
    );
}

#[test]
fn diff_cli_args_and_entry_recoverable_error() {
    assert_direct_matches_rust_with_args(
        "diff_cli_args",
        r#"
pro[] main(): int = {
    .echo(.arg_count());
    .echo(.arg_at(0));
    .echo(.arg_at(1));
    .echo(.arg_at(9));
    return 0;
};
"#,
        &["alpha", "beta"],
    );

    assert_direct_matches_rust(
        "diff_entry_err",
        r#"
pro[] main(): int / str = {
    if (true) {
        report "boom";
    };
    return 0;
};
"#,
    );
}

#[test]
fn diff_real_examples() {
    assert_example_matches_rust("ex_core_records", "examples/core_records/src/main.fol");
    assert_example_matches_rust("ex_core_dfr", "examples/core_dfr/src/main.fol");
    assert_example_matches_rust("ex_memo_run_min", "examples/memo_run_min/src/main.fol");
    assert_example_matches_rust("ex_std_echo_min", "examples/std_echo_min/src/main.fol");
}

#[test]
fn diff_finalize_each_containers_and_optionals() {
    assert_direct_matches_rust(
        "diff_fin_each",
        r#"
typ Tag()(fin): rec = {
    code: int;
};

pro (Tag) finalize(): non = {
    .echo(self.code);
    return;
};

pro[] run_batch(): non = {
    var t1: Tag = { code = 10 };
    var t2: Tag = { code = 20 };
    var items: vec[Tag] = { [mov]t1, [mov]t2 };
    var t3: Tag = { code = 30 };
    var maybe: opt[Tag] = [mov]t3;
    return;
};

pro[] main(): int = {
    run_batch();
    .echo("done");
    return 0;
};
"#,
    );
}

#[test]
fn diff_extended_runtime_hooks() {
    assert_direct_matches_rust(
        "diff_ext_hooks",
        r#"
pro[] main(): int = {
    .echo(.str_char_len("héllo"));
    .echo(.str_byte_len("héllo"));
    .echo(.str_sub("abcdef", 2, 3));
    .echo(.str_char("héllo", 1));
    .echo(.str_byte("abc", 1));
    .echo(.byte_to_str(65));
    .echo(.chr_to_str('Z'));
    .echo(.str_find("banana", "na"));
    .echo(.str_find_from("banana", "na", 3));
    .echo(.str_lower("HeLLo"));
    .echo(.str_valid_utf8("ok"));
    .echo(.chr_upper('a'));
    .echo(.chr_lower('Z'));
    .echo(.chr_is_alpha('x'));
    .echo(.chr_is_digit('9'));
    .echo(.chr_is_space(' '));
    .echo(.chr_to_int('A'));
    .echo(.int_to_chr(66));
    .echo(.float_to_str(3.14159, 2));
    .echo(.flt_to_str_exact(2.5));
    .echo(.parse_flt(" 1.25 ", 0.0));
    .echo(.parse_flt("nope", -3.5));
    var raw: vec[u8] = { 102, 111, 108 };
    .echo(.hash_bytes(raw));

    .echo(.checked_add(10, 20));
    .echo(.checked_sub(10, 25));
    .echo(.checked_mul(6, 7));
    .echo(.checked_div(42, 6));
    .echo(.wrapping_add(10, 5));
    .echo(.wrapping_sub(10, 15));
    .echo(.wrapping_mul(3, 9));
    .echo(.saturating_sub(-9223372036854775800, 100));
    .echo(.saturating_mul(9223372036854775800, 3));
    .echo(.rotl(1, 3));
    .echo(.rotr(8, 2));
    .echo(.ult(1, -1));
    .echo(.ult(-1, 1));

    .echo(.flt_bits(1.0));
    .echo(.flt_from_bits(4607182418800017408));
    .echo(.is_inf(1.0 / 0.0));
    .echo(.flt_copysign(5.0, -1.0));
    .echo(.flt_rem(7.5, 2.0));
    .echo(.flt_mul_add(2.0, 3.0, 4.0));
    .echo(.hypot(3.0, 4.0));
    .echo(.flt_floor_f(-1.2));
    .echo(.flt_ceil_f(1.2));
    .echo(.flt_trunc_f(-2.9));
    return 0;
};
"#,
    );
}

#[test]
fn direct_dev_traps_overflow_div_zero_and_bounds() {
    let cases = [
        (
            "trap_overflow",
            "pro[] main(): int = { var a: i8 = 120; var b: i8 = 20; var c: i8 = a + b; .echo(c); return 0; };\n",
        ),
        (
            "trap_div_zero",
            "pro[] main(): int = { var a: int = 10; var b: int = 0; var c: int = a / b; .echo(c); return 0; };\n",
        ),
        (
            "trap_bounds",
            "pro[] main(): int = { var a: arr[int, 2] = { 1, 2 }; var i: int = 5; .echo(a[i]); return 0; };\n",
        ),
    ];
    for (name, source) in cases {
        let src_fixture = fol_testkit::TempFixture::new(&format!("{name}_src"));
        fs::create_dir_all(src_fixture.path()).expect("src dir");
        let entry = src_fixture.path().join("main.fol");
        fs::write(&entry, source).expect("write");
        let workspace = lowered_workspace_from_entry_path(&entry);
        let session = BackendSession::new(workspace);
        let out_fixture = fol_testkit::TempFixture::new(&format!("{name}_out"));
        let cfg = BackendConfig {
            target: BackendTarget::DirectDev,
            build_profile: BackendBuildProfile::Debug,
            mode: BackendMode::BuildArtifact,
            ..BackendConfig::default()
        };
        let artifact = emit_backend_artifact(&session, &cfg, out_fixture.path())
            .unwrap_or_else(|e| panic!("build '{name}' failed: {e}"));
        let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
            panic!("expected CompiledBinary");
        };
        let (code, _, stderr) = run_binary(Path::new(&binary_path), &[]);
        assert_eq!(
            code,
            Some(101),
            "expected fault exit 101 for '{name}', stderr={stderr}"
        );
        assert!(
            stderr.contains("fol runtime fault:"),
            "expected runtime fault message for '{name}', stderr={stderr}"
        );
    }
}

#[test]
fn direct_dev_target_rejects_ineligible_without_fallback() {
    let src_fixture = fol_testkit::TempFixture::new("direct_reject_src");
    fs::create_dir_all(src_fixture.path()).expect("src dir");
    let entry = src_fixture.path().join("main.fol");
    fs::write(
        &entry,
        "typ Pt: rec = { x: int; y: int; };\npro[] main(): non = { var p: Pt = { x = 1, y = 2 }; .echo(p); return; };\n",
    )
    .expect("write");
    let workspace = lowered_workspace_from_entry_path(&entry);
    let session = BackendSession::new(workspace);
    let out_fixture = fol_testkit::TempFixture::new("direct_reject_out");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let err = emit_backend_artifact(&session, &cfg, out_fixture.path())
        .expect_err("DirectDev must error on ineligible program instead of falling back");
    assert!(
        err.to_string().contains("echo-aggregate-operand"),
        "unexpected error: {err}"
    );
}

#[test]
fn diff_rc_lifetime_return_passing_self_assign_records_and_entries() {
    assert_direct_matches_rust(
        "diff_rc_lifetime",
        r#"
typ BoxedRc: rec = {
    item: ptr[shared, int];
    tag: int;
};

typ RcHolder: ent = {
    con Held: ptr[shared, int];
    con Empty;
};

pro[] make_shared(v: int): ptr[shared, int] = {
    return [ref]v;
};

fun[] read_shared(p: ptr[shared, int]): int = {
    return [drf]p;
};

fun[] pass_through(p: ptr[shared, int]): ptr[shared, int] = {
    return p;
};

fun[] read_box(b: BoxedRc): int = {
    return [drf]b.item + b.tag;
};

fun[] unwrap_holder(h: RcHolder): int = {
    when (h) {
        is(RcHolder::Held(p)) {
            return [drf]p;
        }
        is(RcHolder::Empty) {
            return -1;
        }
    };
    return 0;
};

pro[] live_probe(w: ptr[weak, int]): int = {
    var up: opt[ptr[shared, int]] = [upg]w;
    when (up) {
        on(s) {
            return [drf]s;
        }
        * {
            return -99;
        }
    };
    return -1;
};

pro[] scoped_rc_drop(): ptr[weak, int] = {
    var s: ptr[shared, int] = make_shared(77);
    var w: ptr[weak, int] = [weak]s;
    .echo(read_shared(s));
    .echo(read_shared(s));
    return w;
};

pro[] main(): int = {
    var[mut] p: ptr[shared, int] = make_shared(42);
    .echo(read_shared(p));
    .echo(read_shared(p));
    p = p;
    .echo([drf]p);
    p = pass_through(p);
    .echo([drf]p);

    var[mut] b: BoxedRc = { item = p, tag = 8 };
    .echo(read_box(b));
    .echo(read_box(b));

    var h: RcHolder = RcHolder::Held(p);
    .echo(unwrap_holder(h));
    .echo(unwrap_holder(h));

    var dangling: ptr[weak, int] = scoped_rc_drop();
    .echo(live_probe(dangling));
    return 0;
};
"#,
    );
}

#[test]
fn diff_large_aggregates_in_vec_and_closure_capture() {
    assert_direct_matches_rust(
        "diff_large_agg",
        r#"
typ BigBlock: rec = {
    a: arr[int, 16];
    tag: int;
};

fun[] apply_big(f: {fun (x: int): int}, v: int): int = {
    return f(v);
};

pro[] main(): int = {
    var b1: BigBlock = {
        a = { 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16 },
        tag = 100
    };
    var b2: BigBlock = {
        a = { 10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160 },
        tag = 200
    };
    var[mut] items: vec[BigBlock] = { b1, b2 };
    .echo(items[0].a[0] + items[0].a[15] + items[0].tag);
    .echo(items[1].a[0] + items[1].a[15] + items[1].tag);

    var f: {fun (x: int): int} = fun(x: int)[b1[cpy]]: int = {
        return b1.a[0] + b1.a[15] + b1.tag + x;
    };
    .echo(apply_big(f, 5));
    return 0;
};
"#,
    );
}

#[test]
fn diff_borrow_echo_and_load_local() {
    assert_direct_matches_rust(
        "diff_borrow_echo",
        r#"
pro[] echo_and_read(x[bor]: int): int = {
    var echoed: int = .echo(x);
    var copy: int = x;
    return echoed + copy;
};

pro[] main(): int = {
    var n: int = 1234;
    var res: int = echo_and_read([bor]n);
    .echo(res);
    return 0;
};
"#,
    );
}

#[test]
fn diff_unsigned_pow_and_narrow_pow_trap() {
    assert_direct_matches_rust(
        "diff_signed_pow",
        r#"
pro[] main(): int = {
    var a: int = 2;
    var b: int = 10;
    .echo(a ^ b);
    var c: int = -3;
    var d: int = 5;
    .echo(c ^ d);
    return 0;
};
"#,
    );

    let src_u = fol_testkit::TempFixture::new("direct_unsigned_pow_src");
    fs::create_dir_all(src_u.path()).expect("src dir");
    let entry_u = src_u.path().join("main.fol");
    fs::write(
        &entry_u,
        r#"
pro[] main(): int = {
    var a: u64 = 2;
    var b: u64 = 63;
    .echo(a ^ b);
    var s: i8 = 2;
    var e: i8 = 6;
    .echo(s ^ e);
    var u: u8 = 3;
    var ue: u8 = 4;
    .echo(u ^ ue);
    return 0;
};
"#,
    )
    .expect("write");
    let ws_u = lowered_workspace_from_entry_path(&entry_u);
    let sess_u = BackendSession::new(ws_u);
    let out_u = fol_testkit::TempFixture::new("direct_unsigned_pow_out");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let art_u = emit_backend_artifact(&sess_u, &cfg, out_u.path()).expect("unsigned pow build");
    let BackendArtifact::CompiledBinary { binary_path, .. } = art_u else {
        panic!("expected CompiledBinary");
    };
    let (code_u, stdout_u, stderr_u) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(code_u, Some(0), "stderr={stderr_u}");
    assert_eq!(stdout_u, "9223372036854775808\n64\n81\n");

    let src_fixture = fol_testkit::TempFixture::new("trap_narrow_pow_src");
    fs::create_dir_all(src_fixture.path()).expect("src dir");
    let entry = src_fixture.path().join("main.fol");
    fs::write(
        &entry,
        "pro[] main(): int = { var a: i8 = 2; var b: i8 = 7; var c: i8 = a ^ b; .echo(c); return 0; };\n",
    )
    .expect("write");
    let workspace = lowered_workspace_from_entry_path(&entry);
    let session = BackendSession::new(workspace);
    let out_fixture = fol_testkit::TempFixture::new("trap_narrow_pow_out");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let artifact =
        emit_backend_artifact(&session, &cfg, out_fixture.path()).expect("narrow pow trap build");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };
    let (code, _, stderr) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(
        code,
        Some(101),
        "expected overflow exit 101, stderr={stderr}"
    );
    assert!(stderr.contains("fol runtime fault:"), "stderr={stderr}");
}

#[test]
fn direct_dev_float_to_bool_cast_handles_zero_neg_zero_nonzero_and_nan() {
    use fol_lower::{
        LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate,
        LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId,
        LoweredOperand, LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine,
        LoweredRoutineId, LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType,
        LoweredTypeTable, LoweredWorkspace,
    };
    use fol_resolver::{PackageIdentity, PackageSourceKind};
    use fol_types::{FloatWidth, IntWidth};
    use std::collections::BTreeMap;

    let entry_id = PackageIdentity {
        source_kind: PackageSourceKind::Entry,
        canonical_root: "/workspace/cast_flt_bol".to_string(),
        display_name: "app".to_string(),
    };
    let mut table = LoweredTypeTable::new();
    let f32_ty = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F32));
    let f64_ty = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
    let bol_ty = table.intern_builtin(LoweredBuiltinType::Bool);
    let int_ty = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(int_ty),
        error_type: None,
    }));

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    routine.signature = Some(main_sig);
    let bb = routine.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: None,
    });

    let mk_local = |r: &mut LoweredRoutine, ty| {
        let id = LoweredLocalId(r.locals.len());
        r.locals.push(LoweredLocal {
            id,
            type_id: Some(ty),
            name: None,
        })
    };
    let l_f32_zero = mk_local(&mut routine, f32_ty);
    let l_f64_neg_zero = mk_local(&mut routine, f64_ty);
    let l_f32_pos = mk_local(&mut routine, f32_ty);
    let l_f64_nan = mk_local(&mut routine, f64_ty);
    let b0 = mk_local(&mut routine, bol_ty);
    let b1 = mk_local(&mut routine, bol_ty);
    let b2 = mk_local(&mut routine, bol_ty);
    let b3 = mk_local(&mut routine, bol_ty);
    let i0 = mk_local(&mut routine, int_ty);
    let i1 = mk_local(&mut routine, int_ty);
    let i2 = mk_local(&mut routine, int_ty);
    let i3 = mk_local(&mut routine, int_ty);
    let c2 = mk_local(&mut routine, int_ty);
    let c4 = mk_local(&mut routine, int_ty);
    let c8 = mk_local(&mut routine, int_ty);
    let t1 = mk_local(&mut routine, int_ty);
    let t2 = mk_local(&mut routine, int_ty);
    let t3 = mk_local(&mut routine, int_ty);
    let s1 = mk_local(&mut routine, int_ty);
    let s2 = mk_local(&mut routine, int_ty);
    let acc = mk_local(&mut routine, int_ty);

    let push_i = |r: &mut LoweredRoutine, res, kind| {
        let instr_id = LoweredInstrId(r.instructions.len());
        let id = r.instructions.push(LoweredInstr {
            id: instr_id,
            result: res,
            kind,
        });
        r.blocks.get_mut(bb).expect("bb").instructions.push(id);
    };

    push_i(
        &mut routine,
        Some(l_f32_zero),
        LoweredInstrKind::Const(LoweredOperand::Float(0.0_f64.to_bits())),
    );
    push_i(
        &mut routine,
        Some(l_f64_neg_zero),
        LoweredInstrKind::Const(LoweredOperand::Float((-0.0_f64).to_bits())),
    );
    push_i(
        &mut routine,
        Some(l_f32_pos),
        LoweredInstrKind::Const(LoweredOperand::Float(1.5_f64.to_bits())),
    );
    push_i(
        &mut routine,
        Some(l_f64_nan),
        LoweredInstrKind::Const(LoweredOperand::Float(f64::NAN.to_bits())),
    );

    push_i(
        &mut routine,
        Some(b0),
        LoweredInstrKind::Cast {
            operand: l_f32_zero,
            target_type: bol_ty,
        },
    );
    push_i(
        &mut routine,
        Some(b1),
        LoweredInstrKind::Cast {
            operand: l_f64_neg_zero,
            target_type: bol_ty,
        },
    );
    push_i(
        &mut routine,
        Some(b2),
        LoweredInstrKind::Cast {
            operand: l_f32_pos,
            target_type: bol_ty,
        },
    );
    push_i(
        &mut routine,
        Some(b3),
        LoweredInstrKind::Cast {
            operand: l_f64_nan,
            target_type: bol_ty,
        },
    );

    push_i(
        &mut routine,
        Some(i0),
        LoweredInstrKind::Cast {
            operand: b0,
            target_type: int_ty,
        },
    );
    push_i(
        &mut routine,
        Some(i1),
        LoweredInstrKind::Cast {
            operand: b1,
            target_type: int_ty,
        },
    );
    push_i(
        &mut routine,
        Some(i2),
        LoweredInstrKind::Cast {
            operand: b2,
            target_type: int_ty,
        },
    );
    push_i(
        &mut routine,
        Some(i3),
        LoweredInstrKind::Cast {
            operand: b3,
            target_type: int_ty,
        },
    );

    push_i(
        &mut routine,
        Some(c2),
        LoweredInstrKind::Const(LoweredOperand::Int(2)),
    );
    push_i(
        &mut routine,
        Some(c4),
        LoweredInstrKind::Const(LoweredOperand::Int(4)),
    );
    push_i(
        &mut routine,
        Some(c8),
        LoweredInstrKind::Const(LoweredOperand::Int(8)),
    );
    push_i(
        &mut routine,
        Some(t1),
        LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Mul,
            left: i1,
            right: c2,
        },
    );
    push_i(
        &mut routine,
        Some(t2),
        LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Mul,
            left: i2,
            right: c4,
        },
    );
    push_i(
        &mut routine,
        Some(t3),
        LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Mul,
            left: i3,
            right: c8,
        },
    );
    push_i(
        &mut routine,
        Some(s1),
        LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Add,
            left: i0,
            right: t1,
        },
    );
    push_i(
        &mut routine,
        Some(s2),
        LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Add,
            left: s1,
            right: t2,
        },
    );
    push_i(
        &mut routine,
        Some(acc),
        LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Add,
            left: s2,
            right: t3,
        },
    );

    routine.blocks.get_mut(bb).expect("bb").terminator =
        Some(LoweredTerminator::Return { value: Some(acc) });

    pkg.routines.push(LoweredRoutineId(0));
    pkg.routine_decls.insert(LoweredRoutineId(0), routine);
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);
    let workspace = LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        table,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(bol_ty),
    );

    let session = BackendSession::new(workspace);
    let out_fixture = fol_testkit::TempFixture::new("cast_flt_bol_out");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, out_fixture.path())
        .expect("DirectDev float->bool cast build");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };
    let (code, _, stderr) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(
        code,
        Some(12),
        "expected bitmask 12 (0,0,1,1), stderr={stderr}"
    );
}

#[test]
fn diff_nested_vec_deep_clone_and_closure_capture() {
    assert_direct_matches_rust(
        "diff_nested_vec_clone",
        r#"
fun[] run_vec_fn(f: {fun (): int}): int = {
    return f();
};

pro[] main(): int = {
    var[mut] inner: vec[int] = { 1, 2 };
    var[mut] outer: vec[vec[int]] = { inner };
    inner.push(99);
    .echo(.len(inner));
    .echo(.len(outer[0]));
    .echo(outer[0][1]);

    var[mut] copy_inner: vec[int] = outer[0];
    copy_inner.push(77);
    .echo(.len(outer[0]));
    .echo(.len(copy_inner));

    var[mut] cap: vec[int] = { 10, 20, 30 };
    var reader: {fun (): int} = fun()[cap[cln]]: int = {
        return .len(cap) + cap[0] + cap[2];
    };
    cap.push(40);
    .echo(run_vec_fn(reader));
    .echo(.len(cap));
    return 0;
};
"#,
    );
}

#[test]
fn diff_global_optional_non_nil_initialization() {
    let src_fixture = fol_testkit::TempFixture::new("direct_global_opt_src");
    fs::create_dir_all(src_fixture.path()).expect("src dir");
    let entry = src_fixture.path().join("main.fol");
    fs::write(
        &entry,
        r#"
var g_num: opt[int] = 42;
var g_str: opt[str] = "hi";
var g_nil: opt[int] = nil;

pro[] main(): int = {
    when (g_num) {
        on(v) { .echo(v); }
        * { .echo(-1); }
    };
    when (g_str) {
        on(s) { .echo(s); }
        * { .echo("none"); }
    };
    when (g_nil) {
        on(v) { .echo(v); }
        * { .echo(0); }
    };
    return 0;
};
"#,
    )
    .expect("write");
    let workspace = lowered_workspace_from_entry_path(&entry);
    let session = BackendSession::new(workspace);
    let out_fixture = fol_testkit::TempFixture::new("direct_global_opt_out");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let artifact =
        emit_backend_artifact(&session, &cfg, out_fixture.path()).expect("global optional build");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };
    let (code, stdout, stderr) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(code, Some(0), "stderr={stderr}");
    assert_eq!(stdout, "42\nhi\n0\n");
}

#[test]
fn diff_assert_return_discarded_shl_trap_and_clock_monotonic() {
    assert_direct_matches_rust(
        "diff_assert_and_clock",
        r#"
pro[] main(): int = {
    assert(true);
    var t1: u64 = .clock_monotonic_ns();
    var t2: u64 = .clock_monotonic_ns();
    .echo(t1 > 0);
    .echo(t2 >= t1);
    return 0;
};
"#,
    );

    let src_fixture = fol_testkit::TempFixture::new("trap_discarded_shl_src");
    fs::create_dir_all(src_fixture.path()).expect("src dir");
    let entry = src_fixture.path().join("main.fol");
    fs::write(&entry, "pro[] main(): int = { .shl(1, 64); return 0; };\n").expect("write");
    let workspace = lowered_workspace_from_entry_path(&entry);
    let session = BackendSession::new(workspace);
    let out_fixture = fol_testkit::TempFixture::new("trap_discarded_shl_out");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, out_fixture.path())
        .expect("discarded shl trap build");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };
    let (code, _, stderr) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(
        code,
        Some(101),
        "expected shift trap exit 101, stderr={stderr}"
    );
    assert!(stderr.contains("fol runtime fault:"), "stderr={stderr}");
}

#[test]
fn emit_backend_artifact_routing_and_direct_dev_priority() {
    let src_fixture = fol_testkit::TempFixture::new("route_priority_src");
    fs::create_dir_all(src_fixture.path()).expect("src dir");
    let entry = src_fixture.path().join("main.fol");
    fs::write(&entry, "pro[] main(): int = { return 7; };\n").expect("write");
    let workspace = lowered_workspace_from_entry_path(&entry);
    let session = BackendSession::new(workspace);

    // 1. Explicit DirectDev must reject non-host/wasm targets instead of routing to rustc.
    let wasm_out = fol_testkit::TempFixture::new("route_direct_wasm_out");
    let wasm_cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        machine_target: crate::ResolvedTarget::resolve("wasm32-unknown-unknown")
            .expect("resolve wasm32-unknown-unknown"),
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let err = emit_backend_artifact(&session, &wasm_cfg, wasm_out.path())
        .expect_err("DirectDev must reject wasm32-unknown-unknown");
    assert!(
        err.to_string().contains("target-execution")
            || err.to_string().contains("target-arch")
            || err.to_string().contains("target-os"),
        "unexpected wasm rejection: {err}"
    );

    // 2. Auto routing on eligible program builds via DirectDev and cleans up direct_dir when !keep_build_dir.
    let auto_out = fol_testkit::TempFixture::new("route_auto_out");
    let auto_cfg = BackendConfig {
        target: BackendTarget::Rust,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        keep_build_dir: false,
        ..BackendConfig::default()
    };
    let auto_art =
        emit_backend_artifact(&session, &auto_cfg, auto_out.path()).expect("Auto debug build");
    let BackendArtifact::CompiledBinary {
        crate_root,
        binary_path,
    } = auto_art
    else {
        panic!("expected CompiledBinary");
    };
    assert!(
        !Path::new(&crate_root).exists(),
        "build dir '{}' should be cleaned up when keep_build_dir=false",
        crate_root
    );
    let (code, _, _) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(code, Some(7));

    // 3. Auto routing with keep_build_dir=true preserves rustc generated crate directory.
    let keep_out = fol_testkit::TempFixture::new("route_keep_out");
    let keep_cfg = BackendConfig {
        target: BackendTarget::Rust,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        keep_build_dir: true,
        ..BackendConfig::default()
    };
    let keep_art = emit_backend_artifact(&session, &keep_cfg, keep_out.path())
        .expect("Auto keep_build_dir build");
    let BackendArtifact::CompiledBinary { crate_root, .. } = keep_art else {
        panic!("expected CompiledBinary");
    };
    assert!(
        Path::new(&crate_root).join("Cargo.toml").is_file(),
        "keep_build_dir=true should route to rustc and keep Cargo.toml at {}",
        crate_root
    );
}

#[test]
fn diff_recursive_rc_type_and_cascading_drop() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("repo root");
    let example = repo_root.join("examples/mem_ptr_shared_recursive_m3/src/main.fol");
    assert!(example.is_file(), "missing example {}", example.display());
    let (direct, rust) = compile_direct_and_rust("example_rec_rc_m3", &example, &[]);
    assert_eq!(direct, rust, "mem_ptr_shared_recursive_m3 mismatch");

    assert_direct_matches_rust(
        "diff_rec_rc_cascade",
        r#"
typ Node: rec = {
    value: int;
    next: opt[ptr[shared, Node]];
};

pro[] make_chain_and_drop_tail_probe(): ptr[weak, Node] = {
    var tail: Node = { value = 30, next = nil };
    var tail_ptr: ptr[shared, Node] = [ref]tail;
    var tail_weak: ptr[weak, Node] = [weak]tail_ptr;
    var mid: Node = { value = 20, next = tail_ptr };
    var mid_ptr: ptr[shared, Node] = [ref]mid;
    var head: Node = { value = 10, next = mid_ptr };
    var head_ptr: ptr[shared, Node] = [ref]head;
    .echo(([drf]head_ptr).value);
    when (([drf]head_ptr).next) {
        on(mp) {
            .echo(([drf]mp).value);
            when (([drf]mp).next) {
                on(tp) { .echo(([drf]tp).value); }
                * { .echo(-1); }
            };
        }
        * { .echo(-1); }
    };
    return tail_weak;
};

pro[] main(): int = {
    var w: ptr[weak, Node] = make_chain_and_drop_tail_probe();
    var up: opt[ptr[shared, Node]] = [upg]w;
    when (up) {
        on(n) { .echo(([drf]n).value); }
        * { .echo(-99); }
    };
    return 0;
};
"#,
    );
}

#[test]
fn diff_finalize_each_with_rc_and_vec_elements() {
    assert_direct_matches_rust(
        "diff_fin_each_rc_vec",
        r#"
typ RcFinItem: rec = {
    val: ptr[shared, int];
    nums: vec[int];
};

pro (RcFinItem) finalize(): non = {
    .echo([drf]self.val + .len(self.nums));
    return;
};

pro[] run_scope(shared: ptr[shared, int]): non = {
    var a: RcFinItem = { val = shared, nums = { 1, 2 } };
    var b: RcFinItem = { val = shared, nums = { 3, 4, 5 } };
    var items: vec[RcFinItem] = { [mov]a, [mov]b };
    .echo(.len(items));
    return;
};

pro[] main(): int = {
    var seed: int = 100;
    var p: ptr[shared, int] = [ref]seed;
    run_scope(p);
    .echo([drf]p);
    return 0;
};
"#,
    );
}

#[test]
fn diff_recoverable_vec_store_local() {
    assert_direct_matches_rust(
        "diff_rec_vec_store",
        r#"
fun[] make_nums(ok: bol): vec[int] / str = {
    when (ok) {
        case(true) {
            var v: vec[int] = { 5, 10, 15 };
            return v;
        }
        * {
            report "bad";
        }
    };
    report "unreachable";
};

pro[] main(): int = {
    var fallback_ok: vec[int] = { 0 };
    var fallback_err: vec[int] = { 99 };
    var[mut] a: vec[int] = make_nums(true) || fallback_ok;
    var[mut] b: vec[int] = a;
    b.push(20);
    .echo(.len(a));
    .echo(.len(b));
    .echo(a[2]);
    .echo(b[3]);

    var[mut] fb: vec[int] = make_nums(false) || fallback_err;
    .echo(.len(fb));
    .echo(fb[0]);
    return 0;
};
"#,
    );
}

#[test]
fn diff_nested_vec_rec_and_opt_fin_vec() {
    assert_direct_matches_rust(
        "diff_rec_vec_opt_fin",
        r#"
typ Branch: rec = {
    val: int;
    leaves: vec[int];
};

typ FinVecBox: rec = {
    nums: vec[int];
};

pro (FinVecBox) finalize(): non = {
    .echo(.len(self.nums) + self.nums[0]);
    return;
};

pro[] run_opt_fin(): non = {
    var box_val: FinVecBox = { nums = { 7, 8, 9 } };
    var maybe: opt[FinVecBox] = [mov]box_val;
    .echo(1);
    return;
};

pro[] main(): int = {
    var b1: Branch = { val = 10, leaves = { 1, 2 } };
    var b2: Branch = { val = 20, leaves = { 3, 4, 5 } };
    var[mut] forest: vec[Branch] = { b1, b2 };
    var forest_copy: vec[Branch] = forest;
    var b3: Branch = { val = 99, leaves = { 9 } };
    forest.push(b3);
    .echo(.len(forest));
    .echo(.len(forest_copy));
    .echo(forest_copy[0].val + forest_copy[1].leaves[2]);
    run_opt_fin();
    return 0;
};
"#,
    );
}
