//! End-to-end differential tests comparing `BackendTarget::DirectDev` against `BackendTarget::Rust`.

use crate::emit::{
    build_generated_crate_with_rustc, emit_backend_artifact,
    emit_generated_crate_skeleton_for_config, prepare_backend_build_paths, write_generated_crate,
};
use crate::testing::{
    lowered_workspace_from_entry_path, lowered_workspace_from_entry_path_with_config,
};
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
    compile_workspace_direct_and_rust(name, workspace, args)
}

fn compile_direct_and_rust_with_std(
    name: &str,
    entry_path: &Path,
    args: &[&str],
) -> (RunOutput, RunOutput) {
    let std_root = fol_package::bundled_std_root();
    let pkg_store = std_root
        .parent()
        .expect("std parent dir")
        .to_string_lossy()
        .into_owned();
    let std_str = std_root.to_string_lossy().into_owned();
    let pkg_cfg = fol_package::PackageConfig {
        std_root: Some(std_str.clone()),
        package_store_root: Some(pkg_store.clone()),
        ..fol_package::PackageConfig::default()
    };
    let res_cfg = fol_resolver::ResolverConfig {
        std_root: Some(std_str),
        package_store_root: Some(pkg_store),
        ..fol_resolver::ResolverConfig::default()
    };
    let workspace = lowered_workspace_from_entry_path_with_config(entry_path, pkg_cfg, res_cfg);
    compile_workspace_direct_and_rust(name, workspace, args)
}

fn compile_workspace_direct_and_rust(
    name: &str,
    workspace: fol_lower::LoweredWorkspace,
    args: &[&str],
) -> (RunOutput, RunOutput) {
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
    assert!(entry.exists(), "example missing: {}", entry.display());
    let (direct_out, rust_out) = compile_direct_and_rust(name, &entry, &[]);
    assert_eq!(
        direct_out, rust_out,
        "example parity mismatch for '{name}':\n  DirectDev = {direct_out:?}\n  Rust      = {rust_out:?}"
    );
}

fn assert_example_with_std_matches_rust(name: &str, rel_entry: &str) {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("repo root");
    let entry = repo_root.join(rel_entry);
    assert!(entry.exists(), "example missing: {}", entry.display());
    let (direct_out, rust_out) = compile_direct_and_rust_with_std(name, &entry, &[]);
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
        "typ Arg: rec = { x: int; };\npro[] main(a: Arg): int = { return a.x; };\n",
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
        err.to_string().contains("entry-param-type"),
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

#[test]
fn diff_phase5a2_generic_and_collection_examples() {
    assert_example_matches_rust(
        "ex_generic_routine_m1",
        "examples/generic_routine_m1/src/main.fol",
    );
    assert_example_matches_rust(
        "ex_generic_routine_pair_m1",
        "examples/generic_routine_pair_m1/src/main.fol",
    );
    assert_example_matches_rust(
        "ex_generic_routine_cross_file_m1",
        "examples/generic_routine_cross_file_m1/src",
    );
    assert_example_with_std_matches_rust(
        "ex_generic_turbofish_m1",
        "examples/generic_turbofish_m1/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "ex_generic_error_m1m2",
        "examples/generic_error_m1m2/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "ex_generic_standard_constraint_m1m2",
        "examples/generic_standard_constraint_m1m2/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "ex_standards_blueprint_m2",
        "examples/standards_blueprint_m2/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "ex_mem_generic_ord_bound_m1",
        "examples/mem_generic_ord_bound_m1/src/main.fol",
    );
    assert_example_matches_rust(
        "ex_mem_linked_list_m1",
        "examples/mem_linked_list_m1/src/main.fol",
    );
    assert_example_matches_rust("ex_mem_tree_m1", "examples/mem_tree_m1/src/main.fol");
    assert_example_matches_rust(
        "ex_memo_collections",
        "examples/memo_collections/src/main.fol",
    );
    assert_example_matches_rust(
        "ex_mem_set_observation_m1",
        "examples/mem_set_observation_m1/src/main.fol",
    );
}

#[test]
fn diff_map_operations_and_set_map_finalize_each() {
    assert_direct_matches_rust(
        "diff_map_ops_and_fin",
        r#"
typ Tracked: rec = {
    id: int;
};

pro (Tracked) finalize(): non = {
    .echo(self.id);
    return;
};

pro[] run_fin_containers(): non = {
    var s: set[Tracked] = { { id = 10 } };
    .echo(.len(s));
    var m: map[str, Tracked] = { { "b", { id = 2 } }, { "a", { id = 1 } } };
    .echo(.len(m));
    return;
};

pro[] main(): int = {
    var[mut] m: map[str, int] = { { "beta", 20 }, { "alpha", 10 } };
    .echo(.len(m));
    .echo(m["alpha"]);
    .echo(m["beta"]);
    .echo(m.contains("alpha"));
    .echo(m.contains("gamma"));

    var prev1: opt[int] = m.insert("gamma", 30);
    .echo(prev1);
    var prev2: opt[int] = m.insert("alpha", 100);
    .echo(prev2);
    .echo(m["alpha"]);

    var g1: opt[int] = m.get("gamma");
    var g2: opt[int] = m.get("missing");
    .echo(g1);
    .echo(g2);

    var ks: vec[str] = m.keys();
    var vs: vec[int] = m.values();
    .echo(ks);
    .echo(vs);

    var[mut] copy_m: map[str, int] = m;
    var r1: opt[int] = copy_m.remove("beta");
    var r2: opt[int] = copy_m.remove("nope");
    .echo(r1);
    .echo(r2);
    .echo(.len(m));
    .echo(.len(copy_m));

    copy_m.clear();
    .echo(.len(copy_m));
    .echo(.len(m));

    run_fin_containers();
    return 0;
};
"#,
    );
}

#[test]
fn diff_owned_recursive_return_pass_and_consume() {
    assert_direct_matches_rust(
        "diff_owned_recursive",
        r#"
typ Node: rec = {
    value: int;
    next: opt @Node;
};

fun[] make_node(v: int, tail: opt @Node): @Node = {
    @var n: Node = { value = v, next = [mov]tail };
    return [mov]n;
};

fun[] sum_list(head: @Node): int = {
    var total: int = head.value;
    var nxt: opt @Node = [mov]head.next;
    when (nxt) {
        on(rest) {
            return total + sum_list([mov]rest);
        }
        * {
            return total;
        }
    };
    return total;
};

typ BoxedVal: rec = {
    v: int;
};

fun[] take_owned(b: @BoxedVal): int = {
    return b.v + 1;
};

pro[] main(): int = {
    @var n3: Node = make_node(30, nil);
    var t3: opt @Node = [mov]n3;
    @var n2: Node = make_node(20, [mov]t3);
    var t2: opt @Node = [mov]n2;
    @var n1: Node = make_node(10, [mov]t2);
    .echo(sum_list([mov]n1));

    @var boxed: BoxedVal = { v = 77 };
    .echo(take_owned([mov]boxed));
    return 0;
};
"#,
    );
}

#[test]
fn diff_int128_and_uint128_ops_casts_and_echo() {
    assert_direct_matches_rust(
        "diff_int128_u128",
        r#"
fun[] add128(a: i128, b: i128): i128 = {
    return a + b;
};

pro[] main(): int = {
    var a: i128 = 100000000000000000000;
    var b: i128 = 25000000000000000000;
    var c: i128 = add128(a, b);
    .echo(c);
    .echo(a - b);
    .echo(-b);
    .echo(a / 7);
    .echo(a % 7);
    var neg_a: i128 = -100000000000000000000;
    .echo(neg_a * 3);
    .echo(neg_a / 7);
    .echo(neg_a % 7);
    .echo(a == a);
    .echo(a != b);
    .echo(neg_a < a);
    .echo(a > b);
    .echo(a >= a);
    .echo(b <= a);

    var ua: u128 = 300000000000000000000;
    var ub: u128 = 100000000000000000000;
    .echo(ua + ub);
    .echo(ua - ub);
    .echo(ua / 9);
    .echo(ua % 9);
    .echo(ua > ub);
    .echo(ub < ua);
    return 0;
};
"#,
    );

    // DirectDev 128-bit power verification (3^40 and 2^100).
    let pow_src = fol_testkit::TempFixture::new("direct_pow128_src");
    fs::create_dir_all(pow_src.path()).expect("src dir");
    let pow_entry = pow_src.path().join("main.fol");
    fs::write(
        &pow_entry,
        r#"
pro[] main(): int = {
    var base: i128 = 3;
    var exp: i128 = 40;
    .echo(base ^ exp);
    var ubase: u128 = 2;
    var uexp: u128 = 100;
    .echo(ubase ^ uexp);
    return 0;
};
"#,
    )
    .expect("write");
    let pow_ws = lowered_workspace_from_entry_path(&pow_entry);
    let pow_session = BackendSession::new(pow_ws);
    let pow_out = fol_testkit::TempFixture::new("direct_pow128_out");
    let pow_art = emit_backend_artifact(
        &pow_session,
        &BackendConfig {
            target: BackendTarget::DirectDev,
            build_profile: BackendBuildProfile::Debug,
            mode: BackendMode::BuildArtifact,
            ..BackendConfig::default()
        },
        pow_out.path(),
    )
    .expect("DirectDev 128-bit pow build");
    let BackendArtifact::CompiledBinary { binary_path, .. } = pow_art else {
        panic!("expected CompiledBinary");
    };
    let (code, stdout, stderr) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(code, Some(0), "stderr={stderr}");
    assert_eq!(
        stdout,
        "12157665459056928801\n1267650600228229401496703205376\n"
    );

    // Differential MIR test for i128/u128 casts <-> scalars/floats/bools.
    use crate::testing::package_identity;
    use fol_lower::{
        LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate, LoweredInstr,
        LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredOperand,
        LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId,
        LoweredRoutineType, LoweredSourceMap, LoweredSourceUnit, LoweredTerminator, LoweredType,
        LoweredTypeTable, LoweredWorkspace,
    };
    use fol_resolver::{PackageSourceKind, SourceUnitId};
    use fol_types::{FloatWidth, IntWidth};
    use std::collections::BTreeMap;

    let entry_id = package_identity("cast128", PackageSourceKind::Entry, "/workspace/cast128");
    let mut table = LoweredTypeTable::new();
    let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
    let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let t_u64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::U64));
    let t_i128 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I128));
    let t_u128 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::U128));
    let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
    let t_f32 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F32));
    let main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(t_i64),
        error_type: None,
    }));

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    pkg.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "cast128/main.fol".to_string(),
        package: "cast128".to_string(),
        namespace: "cast128".to_string(),
    });
    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.source_unit_id = Some(SourceUnitId(0));
    main.signature = Some(main_sig);
    let _ = main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: None,
    });
    let echo_id = fol_intrinsics::intrinsic_by_canonical_name("echo")
        .unwrap()
        .id;
    let push_local = |m: &mut LoweredRoutine, ty: fol_lower::LoweredTypeId| -> LoweredLocalId {
        let id = LoweredLocalId(m.locals.len());
        m.locals.push(LoweredLocal {
            id,
            type_id: Some(ty),
            name: None,
        })
    };
    let push_instr =
        |m: &mut LoweredRoutine, result: Option<LoweredLocalId>, kind: LoweredInstrKind| {
            let id = LoweredInstrId(m.instructions.len());
            let pushed = m.instructions.push(LoweredInstr { id, result, kind });
            m.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(pushed);
        };

    // Cast i64(-42) -> i128 -> i64 & f64 & f32 & bool
    let l_i64 = push_local(&mut main, t_i64);
    push_instr(
        &mut main,
        Some(l_i64),
        LoweredInstrKind::Const(LoweredOperand::Int(-42)),
    );
    let l_i128 = push_local(&mut main, t_i128);
    push_instr(
        &mut main,
        Some(l_i128),
        LoweredInstrKind::Cast {
            operand: l_i64,
            target_type: t_i128,
        },
    );
    push_instr(
        &mut main,
        None,
        LoweredInstrKind::RuntimeHook {
            intrinsic: echo_id,
            args: vec![l_i128],
            error_type: None,
        },
    );

    let l_big = push_local(&mut main, t_i128);
    push_instr(
        &mut main,
        Some(l_big),
        LoweredInstrKind::Const(LoweredOperand::Int(-100_000_000_000_000_000_000i128)),
    );
    for dst_ty in [t_i64, t_f64, t_f32] {
        let out = push_local(&mut main, dst_ty);
        push_instr(
            &mut main,
            Some(out),
            LoweredInstrKind::Cast {
                operand: l_big,
                target_type: dst_ty,
            },
        );
        push_instr(
            &mut main,
            None,
            LoweredInstrKind::RuntimeHook {
                intrinsic: echo_id,
                args: vec![out],
                error_type: None,
            },
        );
    }

    // Cast u128(3e20) -> f64, f32, u64
    let l_ubig = push_local(&mut main, t_u128);
    push_instr(
        &mut main,
        Some(l_ubig),
        LoweredInstrKind::Const(LoweredOperand::UInt(300_000_000_000_000_000_000u128)),
    );
    for dst_ty in [t_u64, t_f64, t_f32] {
        let out = push_local(&mut main, dst_ty);
        push_instr(
            &mut main,
            Some(out),
            LoweredInstrKind::Cast {
                operand: l_ubig,
                target_type: dst_ty,
            },
        );
        push_instr(
            &mut main,
            None,
            LoweredInstrKind::RuntimeHook {
                intrinsic: echo_id,
                args: vec![out],
                error_type: None,
            },
        );
    }

    // Cast f64(-123456.75) -> i128 & u128, and f64(987654.25) -> u128
    for (bits, dst_ty) in [
        ((-123456.75f64).to_bits(), t_i128),
        ((-5.5f64).to_bits(), t_u128),
        ((987654.25f64).to_bits(), t_u128),
        ((1e30f64).to_bits(), t_i128),
    ] {
        let lf = push_local(&mut main, t_f64);
        push_instr(
            &mut main,
            Some(lf),
            LoweredInstrKind::Const(LoweredOperand::Float(bits)),
        );
        let out = push_local(&mut main, dst_ty);
        push_instr(
            &mut main,
            Some(out),
            LoweredInstrKind::Cast {
                operand: lf,
                target_type: dst_ty,
            },
        );
        push_instr(
            &mut main,
            None,
            LoweredInstrKind::RuntimeHook {
                intrinsic: echo_id,
                args: vec![out],
                error_type: None,
            },
        );
    }

    // UnaryOp::Not on u128
    let l_not = push_local(&mut main, t_u128);
    push_instr(
        &mut main,
        Some(l_not),
        LoweredInstrKind::UnaryOp {
            op: fol_lower::LoweredUnaryOp::Not,
            operand: l_ubig,
        },
    );
    push_instr(
        &mut main,
        None,
        LoweredInstrKind::RuntimeHook {
            intrinsic: echo_id,
            args: vec![l_not],
            error_type: None,
        },
    );

    let l_zero = push_local(&mut main, t_i64);
    push_instr(
        &mut main,
        Some(l_zero),
        LoweredInstrKind::Const(LoweredOperand::Int(0)),
    );
    main.blocks.get_mut(LoweredBlockId(0)).unwrap().terminator = Some(LoweredTerminator::Return {
        value: Some(l_zero),
    });
    pkg.routines.push(LoweredRoutineId(0));
    pkg.routine_decls.insert(LoweredRoutineId(0), main);
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);
    let ws = LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        table,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(t_bool),
    );
    let (direct_out, rust_out) = compile_workspace_direct_and_rust("diff_cast_128", ws, &[]);
    assert_eq!(direct_out, rust_out, "128-bit cast parity mismatch");
}

#[test]
fn diff_aggregate_equality_ordering_and_echo() {
    assert_direct_matches_rust(
        "diff_agg_echo",
        r#"
typ Point: rec = {
    x: int;
    y: str;
};

typ Tag: ent = {
    con Unit;
    con Num: int;
    con Pair: Point;
};

pro[] main(): int = {
    var p1: Point = { x = 1, y = "hi" };
    .echo(p1);

    var t1: Tag = Tag::Unit;
    var t2: Tag = Tag::Num(42);
    var t3: Tag = Tag::Pair(p1);
    .echo(t1);
    .echo(t2);
    .echo(t3);

    var arr: arr[int, 3] = { 1, 2, 3 };
    var v: vec[int] = { 4, 5, 6 };
    var sq: seq[str] = { "x", "y" };
    var st: set[int] = { 10 };
    var mp: map[str, int] = { { "b", 2 }, { "a", 1 } };
    var o1: opt[int] = 9;
    var o2: opt[int] = nil;
    var e1: err[str] = "boom";
    var e2: err[str] = nil;

    .echo(arr);
    .echo(v);
    .echo(sq);
    .echo(st);
    .echo(mp);
    .echo(o1);
    .echo(o2);
    .echo(e1);
    .echo(e2);
    return 0;
};
"#,
    );

    // Differential MIR test for structural aggregate ==/!=/</<=/>/>= (Record, FltBox with NaN,
    // Vec, Map, Optional) comparing DirectDev vs Rust byte-for-byte.
    use crate::testing::package_identity;
    use fol_lower::{
        LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate,
        LoweredFieldLayout, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLinearKind,
        LoweredLocal, LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId,
        LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
        LoweredSourceMap, LoweredSourceUnit, LoweredTerminator, LoweredType, LoweredTypeDecl,
        LoweredTypeDeclKind, LoweredTypeTable, LoweredWorkspace,
    };
    use fol_resolver::{PackageSourceKind, SourceUnitId, SymbolId};
    use fol_types::{FloatWidth, IntWidth};
    use std::collections::BTreeMap;

    let entry_id = package_identity("agg_cmp", PackageSourceKind::Entry, "/workspace/agg_cmp");
    let mut table = LoweredTypeTable::new();
    let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
    let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
    let t_str = table.intern_builtin(LoweredBuiltinType::Str);
    let t_pt_rec = table.intern(LoweredType::Record {
        fields: BTreeMap::from([("x".to_string(), t_i64), ("y".to_string(), t_str)]),
        finalized: false,
        nominal: Some("agg_cmp::Pt".to_string()),
    });
    let t_fbox_rec = table.intern(LoweredType::Record {
        fields: BTreeMap::from([("v".to_string(), t_f64)]),
        finalized: false,
        nominal: Some("agg_cmp::FBox".to_string()),
    });
    let t_pt = t_pt_rec;
    let t_fbox = t_fbox_rec;
    let t_vec = table.intern(LoweredType::Vector {
        element_type: t_i64,
    });
    let t_opt = table.intern(LoweredType::Optional { inner: t_i64 });
    let t_map = table.intern(LoweredType::Map {
        key_type: t_str,
        value_type: t_i64,
    });
    let main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(t_i64),
        error_type: None,
    }));

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    pkg.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "agg_cmp/main.fol".to_string(),
        package: "agg_cmp".to_string(),
        namespace: "agg_cmp".to_string(),
    });
    pkg.types.extend([t_pt_rec, t_fbox_rec]);
    pkg.type_decls.insert(
        SymbolId(1),
        LoweredTypeDecl {
            symbol_id: SymbolId(1),
            source_unit_id: SourceUnitId(0),
            name: "Pt".to_string(),
            runtime_type: t_pt_rec,
            kind: LoweredTypeDeclKind::Record {
                fields: vec![
                    LoweredFieldLayout {
                        name: "x".to_string(),
                        type_id: t_i64,
                    },
                    LoweredFieldLayout {
                        name: "y".to_string(),
                        type_id: t_str,
                    },
                ],
            },
        },
    );
    pkg.type_decls.insert(
        SymbolId(2),
        LoweredTypeDecl {
            symbol_id: SymbolId(2),
            source_unit_id: SourceUnitId(0),
            name: "FBox".to_string(),
            runtime_type: t_fbox_rec,
            kind: LoweredTypeDeclKind::Record {
                fields: vec![LoweredFieldLayout {
                    name: "v".to_string(),
                    type_id: t_f64,
                }],
            },
        },
    );

    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.source_unit_id = Some(SourceUnitId(0));
    main.signature = Some(main_sig);
    let _ = main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: None,
    });
    let echo_id = fol_intrinsics::intrinsic_by_canonical_name("echo")
        .unwrap()
        .id;
    let push_local = |m: &mut LoweredRoutine, ty: fol_lower::LoweredTypeId| -> LoweredLocalId {
        let id = LoweredLocalId(m.locals.len());
        m.locals.push(LoweredLocal {
            id,
            type_id: Some(ty),
            name: None,
        })
    };
    let push_instr =
        |m: &mut LoweredRoutine, result: Option<LoweredLocalId>, kind: LoweredInstrKind| {
            let id = LoweredInstrId(m.instructions.len());
            let pushed = m.instructions.push(LoweredInstr { id, result, kind });
            m.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(pushed);
        };
    let emit_cmp_echo =
        |m: &mut LoweredRoutine, op: LoweredBinaryOp, a: LoweredLocalId, b: LoweredLocalId| {
            let r = push_local(m, t_bool);
            push_instr(
                m,
                Some(r),
                LoweredInstrKind::BinaryOp {
                    op,
                    left: a,
                    right: b,
                },
            );
            push_instr(
                m,
                None,
                LoweredInstrKind::RuntimeHook {
                    intrinsic: echo_id,
                    args: vec![r],
                    error_type: None,
                },
            );
        };

    let c1 = push_local(&mut main, t_i64);
    let c2 = push_local(&mut main, t_i64);
    let sa = push_local(&mut main, t_str);
    let sb = push_local(&mut main, t_str);
    push_instr(
        &mut main,
        Some(c1),
        LoweredInstrKind::Const(LoweredOperand::Int(1)),
    );
    push_instr(
        &mut main,
        Some(c2),
        LoweredInstrKind::Const(LoweredOperand::Int(2)),
    );
    push_instr(
        &mut main,
        Some(sa),
        LoweredInstrKind::Const(LoweredOperand::Str("a".into())),
    );
    push_instr(
        &mut main,
        Some(sb),
        LoweredInstrKind::Const(LoweredOperand::Str("b".into())),
    );

    let p1 = push_local(&mut main, t_pt);
    let p2 = push_local(&mut main, t_pt);
    let p3 = push_local(&mut main, t_pt);
    push_instr(
        &mut main,
        Some(p1),
        LoweredInstrKind::ConstructRecord {
            type_id: t_pt,
            fields: vec![("x".into(), c1), ("y".into(), sa)],
        },
    );
    push_instr(
        &mut main,
        Some(p2),
        LoweredInstrKind::ConstructRecord {
            type_id: t_pt,
            fields: vec![("x".into(), c1), ("y".into(), sa)],
        },
    );
    push_instr(
        &mut main,
        Some(p3),
        LoweredInstrKind::ConstructRecord {
            type_id: t_pt,
            fields: vec![("x".into(), c2), ("y".into(), sa)],
        },
    );
    emit_cmp_echo(&mut main, LoweredBinaryOp::Eq, p1, p2);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Ne, p1, p3);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Lt, p1, p3);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Gt, p3, p1);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Le, p1, p2);

    // Float NaN inside record
    let l_nan = push_local(&mut main, t_f64);
    push_instr(
        &mut main,
        Some(l_nan),
        LoweredInstrKind::Const(LoweredOperand::Float(f64::NAN.to_bits())),
    );
    let fb = push_local(&mut main, t_fbox);
    push_instr(
        &mut main,
        Some(fb),
        LoweredInstrKind::ConstructRecord {
            type_id: t_fbox,
            fields: vec![("v".into(), l_nan)],
        },
    );
    emit_cmp_echo(&mut main, LoweredBinaryOp::Eq, fb, fb);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Ne, fb, fb);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Lt, fb, fb);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Le, fb, fb);

    // Vec comparison
    let v1 = push_local(&mut main, t_vec);
    let v2 = push_local(&mut main, t_vec);
    push_instr(
        &mut main,
        Some(v1),
        LoweredInstrKind::ConstructLinear {
            kind: LoweredLinearKind::Vector,
            type_id: t_vec,
            elements: vec![c1, c2],
        },
    );
    push_instr(
        &mut main,
        Some(v2),
        LoweredInstrKind::ConstructLinear {
            kind: LoweredLinearKind::Vector,
            type_id: t_vec,
            elements: vec![c1, c2, c1],
        },
    );
    emit_cmp_echo(&mut main, LoweredBinaryOp::Eq, v1, v1);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Lt, v1, v2);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Gt, v2, v1);

    // Optional Some vs Nil ordering (FolOption::Some < FolOption::Nil)
    let o_some = push_local(&mut main, t_opt);
    let o_nil = push_local(&mut main, t_opt);
    push_instr(
        &mut main,
        Some(o_some),
        LoweredInstrKind::ConstructOptional {
            type_id: t_opt,
            value: Some(c1),
        },
    );
    push_instr(
        &mut main,
        Some(o_nil),
        LoweredInstrKind::ConstructOptional {
            type_id: t_opt,
            value: None,
        },
    );
    emit_cmp_echo(&mut main, LoweredBinaryOp::Eq, o_some, o_nil);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Lt, o_some, o_nil);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Gt, o_nil, o_some);

    // Map comparison independent of insertion order
    let m1 = push_local(&mut main, t_map);
    let m2 = push_local(&mut main, t_map);
    push_instr(
        &mut main,
        Some(m1),
        LoweredInstrKind::ConstructMap {
            type_id: t_map,
            entries: vec![(sb, c2), (sa, c1)],
        },
    );
    push_instr(
        &mut main,
        Some(m2),
        LoweredInstrKind::ConstructMap {
            type_id: t_map,
            entries: vec![(sa, c1), (sb, c2)],
        },
    );
    emit_cmp_echo(&mut main, LoweredBinaryOp::Eq, m1, m2);
    emit_cmp_echo(&mut main, LoweredBinaryOp::Ne, m1, m2);

    let l_zero = push_local(&mut main, t_i64);
    push_instr(
        &mut main,
        Some(l_zero),
        LoweredInstrKind::Const(LoweredOperand::Int(0)),
    );
    main.blocks.get_mut(LoweredBlockId(0)).unwrap().terminator = Some(LoweredTerminator::Return {
        value: Some(l_zero),
    });
    pkg.routines.push(LoweredRoutineId(0));
    pkg.routine_decls.insert(LoweredRoutineId(0), main);
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);
    let ws = LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        table,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(t_bool),
    );
    let (direct_out, rust_out) = compile_workspace_direct_and_rust("diff_agg_cmp_mir", ws, &[]);
    assert_eq!(direct_out, rust_out, "aggregate comparison parity mismatch");
}

#[test]
fn diff_parameterized_main_cli_args_and_usage_errors() {
    let source = r#"
pro[] main(a: int, b: u8, c: flt, d: f32, e: bol, f: chr, g: str): int = {
    .echo(a);
    .echo(b);
    .echo(c);
    .echo(d);
    .echo(e);
    .echo(f);
    .echo(g);
    return 0;
};
"#;
    assert_direct_matches_rust_with_args(
        "diff_param_main_ok",
        source,
        &["-42", "200", "3.5", "1.25", "true", "Z", "hello"],
    );
    assert_direct_matches_rust_with_args("diff_param_main_missing", source, &["-42", "200"]);
    assert_direct_matches_rust_with_args(
        "diff_param_main_overflow_u8",
        source,
        &["-42", "300", "3.5", "1.25", "true", "Z", "hello"],
    );
    assert_direct_matches_rust_with_args(
        "diff_param_main_bad_bool",
        source,
        &["-42", "200", "3.5", "1.25", "maybe", "Z", "hello"],
    );
}

#[test]
fn direct_dev_array_slice_access_matches_slice_bound_semantics() {
    use crate::testing::package_identity;
    use fol_lower::{
        LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate, LoweredInstr,
        LoweredInstrId, LoweredInstrKind, LoweredLinearKind, LoweredLocal, LoweredLocalId,
        LoweredOperand, LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine,
        LoweredRoutineId, LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType,
        LoweredTypeTable, LoweredWorkspace,
    };
    use fol_resolver::PackageSourceKind;
    use fol_types::IntWidth;
    use std::collections::BTreeMap;

    let entry_id = package_identity(
        "arr_slice",
        PackageSourceKind::Entry,
        "/workspace/arr_slice",
    );
    let mut table = LoweredTypeTable::new();
    let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
    let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let t_arr = table.intern(LoweredType::Array {
        element_type: t_i64,
        size: Some(5),
    });
    let t_vec = table.intern(LoweredType::Vector {
        element_type: t_i64,
    });
    let main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(t_i64),
        error_type: None,
    }));

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.signature = Some(main_sig);
    let _ = main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: None,
    });

    let echo_id = fol_intrinsics::intrinsic_by_canonical_name("echo")
        .unwrap()
        .id;
    let push_local = |m: &mut LoweredRoutine, ty: fol_lower::LoweredTypeId| -> LoweredLocalId {
        let id = LoweredLocalId(m.locals.len());
        m.locals.push(LoweredLocal {
            id,
            type_id: Some(ty),
            name: None,
        })
    };
    let push_instr =
        |m: &mut LoweredRoutine, result: Option<LoweredLocalId>, kind: LoweredInstrKind| {
            let id = LoweredInstrId(m.instructions.len());
            let pushed = m.instructions.push(LoweredInstr { id, result, kind });
            m.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(pushed);
        };

    let mut elems = Vec::new();
    for val in [10i128, 20, 30, 40, 50] {
        let l = push_local(&mut main, t_i64);
        push_instr(
            &mut main,
            Some(l),
            LoweredInstrKind::Const(LoweredOperand::Int(val)),
        );
        elems.push(l);
    }
    let l_arr = push_local(&mut main, t_arr);
    push_instr(
        &mut main,
        Some(l_arr),
        LoweredInstrKind::ConstructLinear {
            kind: LoweredLinearKind::Array,
            type_id: t_arr,
            elements: elems,
        },
    );

    for (start_v, end_v) in [(1i128, 4i128), (-3, 5), (0, 100), (4, 2)] {
        let ls = push_local(&mut main, t_i64);
        let le = push_local(&mut main, t_i64);
        let lsl = push_local(&mut main, t_vec);
        push_instr(
            &mut main,
            Some(ls),
            LoweredInstrKind::Const(LoweredOperand::Int(start_v)),
        );
        push_instr(
            &mut main,
            Some(le),
            LoweredInstrKind::Const(LoweredOperand::Int(end_v)),
        );
        push_instr(
            &mut main,
            Some(lsl),
            LoweredInstrKind::SliceAccess {
                container: l_arr,
                start: ls,
                end: le,
            },
        );
        push_instr(
            &mut main,
            None,
            LoweredInstrKind::RuntimeHook {
                intrinsic: echo_id,
                args: vec![lsl],
                error_type: None,
            },
        );
    }

    let l_zero = push_local(&mut main, t_i64);
    push_instr(
        &mut main,
        Some(l_zero),
        LoweredInstrKind::Const(LoweredOperand::Int(0)),
    );
    main.blocks.get_mut(LoweredBlockId(0)).unwrap().terminator = Some(LoweredTerminator::Return {
        value: Some(l_zero),
    });

    pkg.routines.push(LoweredRoutineId(0));
    pkg.routine_decls.insert(LoweredRoutineId(0), main);
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);
    let ws = LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        table,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(t_bool),
    );

    let session = BackendSession::new(ws);
    let out_fixture = fol_testkit::TempFixture::new("arr_slice_out");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, out_fixture.path())
        .expect("DirectDev build for array slicing");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };
    let (code, stdout, stderr) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(code, Some(0), "stderr={stderr}");
    assert_eq!(
        stdout,
        "vec[20, 30, 40]\nvec[30, 40, 50]\nvec[10, 20, 30, 40, 50]\nvec[]\n"
    );
}

#[test]
fn diff_map_rc_key_overwrite_and_remove_drops_key() {
    assert_direct_matches_rust(
        "diff_map_rc_key_drop",
        r#"
pro[] make_shared(v: int): ptr[shared, int] = {
    var x: int = v;
    return [ref]x;
};

pro[] is_alive(w: ptr[weak, int]): int = {
    var up: opt[ptr[shared, int]] = [upg]w;
    when (up) {
        on(p) { return 1; }
        * { return 0; }
    };
    return 0;
};

pro[] insert_rc_key(m[bor, mut]: map[ptr[shared, int], int], key_val: int, mapped: int): ptr[weak, int] = {
    var k: ptr[shared, int] = make_shared(key_val);
    var w: ptr[weak, int] = [weak]k;
    m.insert(k, mapped);
    return w;
};

pro[] insert_rc_key_capture(m[bor, mut]: map[ptr[shared, int], int], key_val: int, mapped: int): ptr[weak, int] = {
    var k: ptr[shared, int] = make_shared(key_val);
    var w: ptr[weak, int] = [weak]k;
    var prev: opt[int] = m.insert(k, mapped);
    .echo(prev);
    return w;
};

pro[] remove_rc_key(m[bor, mut]: map[ptr[shared, int], int], key_val: int): opt[int] = {
    var probe: ptr[shared, int] = make_shared(key_val);
    return m.remove(probe);
};

pro[] remove_rc_key_discard(m[bor, mut]: map[ptr[shared, int], int], key_val: int): non = {
    var probe: ptr[shared, int] = make_shared(key_val);
    m.remove(probe);
};

pro[] insert_rc_kv(
    m[bor, mut]: map[ptr[shared, int], ptr[shared, int]],
    k_val: int,
    v_val: int,
): vec[ptr[weak, int]] = {
    var k: ptr[shared, int] = make_shared(k_val);
    var v: ptr[shared, int] = make_shared(v_val);
    var wk: ptr[weak, int] = [weak]k;
    var wv: ptr[weak, int] = [weak]v;
    m.insert(k, v);
    return { wk, wv };
};

pro[] remove_rc_kv_discard(
    m[bor, mut]: map[ptr[shared, int], ptr[shared, int]],
    k_val: int,
): non = {
    var probe: ptr[shared, int] = make_shared(k_val);
    m.remove(probe);
};

pro[] main(): int = {
    var[mut] m: map[ptr[shared, int], int] = {};
    var w1: ptr[weak, int] = insert_rc_key([bor]m, 10, 100);
    .echo(is_alive(w1));

    var w2: ptr[weak, int] = insert_rc_key([bor]m, 10, 200);
    .echo(is_alive(w1));
    .echo(is_alive(w2));

    var w3: ptr[weak, int] = insert_rc_key_capture([bor]m, 10, 300);
    .echo(is_alive(w1));
    .echo(is_alive(w3));

    var removed: opt[int] = remove_rc_key([bor]m, 10);
    .echo(removed);
    .echo(is_alive(w1));

    var w4: ptr[weak, int] = insert_rc_key([bor]m, 20, 400);
    .echo(is_alive(w4));
    remove_rc_key_discard([bor]m, 20);
    .echo(is_alive(w4));

    var[mut] kv: map[ptr[shared, int], ptr[shared, int]] = {};
    var p1: vec[ptr[weak, int]] = insert_rc_kv([bor]kv, 7, 70);
    .echo(is_alive(p1[0]));
    .echo(is_alive(p1[1]));
    var p2: vec[ptr[weak, int]] = insert_rc_kv([bor]kv, 7, 80);
    .echo(is_alive(p1[0]));
    .echo(is_alive(p1[1]));
    .echo(is_alive(p2[0]));
    .echo(is_alive(p2[1]));
    remove_rc_kv_discard([bor]kv, 7);
    .echo(is_alive(p1[0]));
    .echo(is_alive(p2[1]));
    return 0;
};
"#,
    );
}

#[test]
fn diff_echo_borrowed_owned_returns_owned() {
    assert_direct_matches_rust(
        "diff_echo_bor_owned",
        r#"
typ BoxedVal: rec = {
    v: int;
};

pro[] echo_bor_rec(x[bor]: BoxedVal): BoxedVal = {
    return .echo(x);
};

pro[] echo_owned_rec(x: @BoxedVal): @BoxedVal = {
    return .echo([mov]x);
};

pro[] main(): int = {
    var r: BoxedVal = { v = 55 };
    var echoed_r: BoxedVal = echo_bor_rec([bor]r);
    .echo(echoed_r.v);

    @var b: BoxedVal = { v = 77 };
    @var b2: BoxedVal = echo_owned_rec([mov]b);
    .echo(b2.v);
    return 0;
};
"#,
    );

    // Explicitly exercise RuntimeHook::echo with arg: Borrowed<Owned<i64>> and res: Owned<i64>
    // so hooks.rs preserves the Owned pointer level instead of reading i64 as a heap pointer.
    use crate::testing::package_identity;
    use fol_lower::{
        LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate, LoweredInstr,
        LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredOperand,
        LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId,
        LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeTable,
        LoweredWorkspace,
    };
    use fol_resolver::PackageSourceKind;
    use fol_types::IntWidth;
    use std::collections::BTreeMap;

    let entry_id = package_identity(
        "echo_bor_owned_mir",
        PackageSourceKind::Entry,
        "/workspace/echo_bor_owned_mir",
    );
    let mut table = LoweredTypeTable::new();
    let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
    let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let t_owned = table.intern(LoweredType::Owned { inner: t_i64 });
    let t_bor_owned = table.intern(LoweredType::Borrowed {
        inner: t_owned,
        mutable: false,
    });
    let main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(t_i64),
        error_type: None,
    }));

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.signature = Some(main_sig);
    let _ = main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: None,
    });
    let echo_id = fol_intrinsics::intrinsic_by_canonical_name("echo")
        .unwrap()
        .id;
    let push_local = |m: &mut LoweredRoutine, ty: fol_lower::LoweredTypeId| -> LoweredLocalId {
        let id = LoweredLocalId(m.locals.len());
        m.locals.push(LoweredLocal {
            id,
            type_id: Some(ty),
            name: None,
        })
    };
    let push_instr =
        |m: &mut LoweredRoutine, result: Option<LoweredLocalId>, kind: LoweredInstrKind| {
            let id = LoweredInstrId(m.instructions.len());
            let pushed = m.instructions.push(LoweredInstr { id, result, kind });
            m.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(pushed);
        };

    let l_val = push_local(&mut main, t_i64);
    let l_owned = push_local(&mut main, t_owned);
    let l_bor = push_local(&mut main, t_bor_owned);
    let l_cloned = push_local(&mut main, t_owned);
    let l_zero = push_local(&mut main, t_i64);
    push_instr(
        &mut main,
        Some(l_val),
        LoweredInstrKind::Const(LoweredOperand::Int(919)),
    );
    push_instr(
        &mut main,
        Some(l_owned),
        LoweredInstrKind::ConstructOwned {
            type_id: t_owned,
            value: l_val,
        },
    );
    push_instr(
        &mut main,
        Some(l_bor),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_bor_owned,
            owner: l_owned,
            path: Vec::new(),
            mutable: false,
        },
    );
    push_instr(
        &mut main,
        Some(l_cloned),
        LoweredInstrKind::RuntimeHook {
            intrinsic: echo_id,
            args: vec![l_bor],
            error_type: None,
        },
    );
    push_instr(
        &mut main,
        None,
        LoweredInstrKind::RuntimeHook {
            intrinsic: echo_id,
            args: vec![l_cloned],
            error_type: None,
        },
    );
    push_instr(
        &mut main,
        Some(l_zero),
        LoweredInstrKind::Const(LoweredOperand::Int(0)),
    );
    main.blocks.get_mut(LoweredBlockId(0)).unwrap().terminator = Some(LoweredTerminator::Return {
        value: Some(l_zero),
    });

    pkg.routines.push(LoweredRoutineId(0));
    pkg.routine_decls.insert(LoweredRoutineId(0), main);
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);
    let ws = LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        table,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(t_bool),
    );

    let session = BackendSession::new(ws);
    let out_fixture = fol_testkit::TempFixture::new("echo_bor_owned_mir_out");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, out_fixture.path())
        .expect("DirectDev build for echo(bor[@int]) -> @int");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };
    let (code, stdout, stderr) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(code, Some(0), "stderr={stderr}");
    assert_eq!(stdout, "919\n919\n");
}

#[test]
fn diff_in_place_vec_slice_aliasing_rc_and_owned() {
    assert_direct_matches_rust(
        "diff_inplace_vec_slice",
        r#"
pro[] make_shared(v: int): ptr[shared, int] = {
    var x: int = v;
    return [ref]x;
};

pro[] is_alive(w: ptr[weak, int]): int = {
    var up: opt[ptr[shared, int]] = [upg]w;
    when (up) {
        on(p) { return 1; }
        * { return 0; }
    };
    return 0;
};

pro[] push_rc(xs[bor, mut]: vec[ptr[shared, int]], v: int): ptr[weak, int] = {
    var p: ptr[shared, int] = make_shared(v);
    var w: ptr[weak, int] = [weak]p;
    xs.push(p);
    return w;
};

pro[] main(): int = {
    var[mut] rc_v: vec[ptr[shared, int]] = {};
    var w0: ptr[weak, int] = push_rc([bor]rc_v, 10);
    var w1: ptr[weak, int] = push_rc([bor]rc_v, 20);
    var w2: ptr[weak, int] = push_rc([bor]rc_v, 30);
    var w3: ptr[weak, int] = push_rc([bor]rc_v, 40);

    rc_v = rc_v[1:3];
    .echo(.len(rc_v));
    .echo(is_alive(w0));
    .echo(is_alive(w1));
    .echo(is_alive(w2));
    .echo(is_alive(w3));
    .echo(rc_v[0]);
    .echo(rc_v[1]);

    var[mut] nested: vec[vec[int]] = { { 1, 2 }, { 3, 4 }, { 5, 6 }, { 7, 8 } };
    nested = nested[1:3];
    .echo(nested);
    return 0;
};
"#,
    );
}

#[test]
fn diff_set_and_map_with_float_total_order() {
    assert_direct_matches_rust(
        "diff_map_float_values",
        r#"
pro[] main(): int = {
    var[mut] m: map[int, flt] = {};
    m.insert(1, 2.5);
    m.insert(2, -1.25);
    var nan_v: flt = 0.0 / 0.0;
    m.insert(3, nan_v);
    .echo(.len(m));
    .echo(m[1]);
    .echo(m[2]);
    .echo(m[3]);
    .echo(m[3] == m[3]);
    return 0;
};
"#,
    );

    // Build a set[flt] containing NaN, -1.0, 2.0, and a second NaN to verify __fol_ord_ty_<id>
    // imposes a valid total order in BTreeSet without panicking on NaN.
    use crate::testing::package_identity;
    use fol_lower::{
        LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate, LoweredInstr,
        LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredOperand,
        LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId,
        LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeTable,
        LoweredWorkspace,
    };
    use fol_resolver::PackageSourceKind;
    use fol_types::{FloatWidth, IntWidth};
    use std::collections::BTreeMap;

    let entry_id = package_identity(
        "flt_set_ord",
        PackageSourceKind::Entry,
        "/workspace/flt_set_ord",
    );
    let mut table = LoweredTypeTable::new();
    let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
    let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
    let t_set = table.intern(LoweredType::Set {
        member_types: vec![t_f64],
    });
    let main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(t_i64),
        error_type: None,
    }));

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.signature = Some(main_sig);
    let _ = main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: None,
    });
    let echo_id = fol_intrinsics::intrinsic_by_canonical_name("echo")
        .unwrap()
        .id;
    let push_local = |m: &mut LoweredRoutine, ty: fol_lower::LoweredTypeId| -> LoweredLocalId {
        let id = LoweredLocalId(m.locals.len());
        m.locals.push(LoweredLocal {
            id,
            type_id: Some(ty),
            name: None,
        })
    };
    let push_instr =
        |m: &mut LoweredRoutine, result: Option<LoweredLocalId>, kind: LoweredInstrKind| {
            let id = LoweredInstrId(m.instructions.len());
            let pushed = m.instructions.push(LoweredInstr { id, result, kind });
            m.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(pushed);
        };

    let mut members = Vec::new();
    for bits in [
        f64::NAN.to_bits(),
        (-1.5_f64).to_bits(),
        2.25_f64.to_bits(),
        f64::NAN.to_bits(),
        (-0.0_f64).to_bits(),
    ] {
        let l = push_local(&mut main, t_f64);
        push_instr(
            &mut main,
            Some(l),
            LoweredInstrKind::Const(LoweredOperand::Float(bits)),
        );
        members.push(l);
    }
    let l_set = push_local(&mut main, t_set);
    push_instr(
        &mut main,
        Some(l_set),
        LoweredInstrKind::ConstructSet {
            type_id: t_set,
            members,
        },
    );
    let l_len = push_local(&mut main, t_i64);
    push_instr(
        &mut main,
        Some(l_len),
        LoweredInstrKind::LengthOf { operand: l_set },
    );
    push_instr(
        &mut main,
        None,
        LoweredInstrKind::RuntimeHook {
            intrinsic: echo_id,
            args: vec![l_len],
            error_type: None,
        },
    );
    push_instr(
        &mut main,
        None,
        LoweredInstrKind::RuntimeHook {
            intrinsic: echo_id,
            args: vec![l_set],
            error_type: None,
        },
    );

    let l_zero = push_local(&mut main, t_i64);
    push_instr(
        &mut main,
        Some(l_zero),
        LoweredInstrKind::Const(LoweredOperand::Int(0)),
    );
    main.blocks.get_mut(LoweredBlockId(0)).unwrap().terminator = Some(LoweredTerminator::Return {
        value: Some(l_zero),
    });

    pkg.routines.push(LoweredRoutineId(0));
    pkg.routine_decls.insert(LoweredRoutineId(0), main);
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);
    let ws = LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        table,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(t_bool),
    );

    let session = BackendSession::new(ws);
    let out_fixture = fol_testkit::TempFixture::new("flt_set_ord_out");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, out_fixture.path())
        .expect("DirectDev build for float set total order");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };
    let (code, stdout, stderr) = run_binary(Path::new(&binary_path), &[]);
    assert_eq!(code, Some(0), "stderr={stderr}");
    assert_eq!(stdout, "4\nset{-1.5, -0, 2.25, NaN}\n");
}

#[test]
fn diff_proc_spawn_and_sync_ptr_examples_match_rust() {
    assert_example_with_std_matches_rust("proc_spawn_m1", "examples/proc_spawn_m1/src/main.fol");
    assert_example_with_std_matches_rust(
        "proc_spawn_canonical_m1",
        "examples/proc_spawn_canonical_m1/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_spawn_detached_m1",
        "examples/proc_spawn_detached_m1/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_spawn_borrow_m1",
        "examples/proc_spawn_borrow_m1/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_spawn_move_heap_m1",
        "examples/proc_spawn_move_heap_m1/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_shared_sync_ptr_m1",
        "examples/proc_shared_sync_ptr_m1/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_generic_send_spawn_m1",
        "examples/proc_generic_send_spawn_m1/src/main.fol",
    );
}

#[test]
fn diff_proc_channel_and_select_examples_match_rust() {
    assert_example_with_std_matches_rust(
        "proc_channel_m2",
        "examples/proc_channel_m2/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_channel_capture_m2",
        "examples/proc_channel_capture_m2/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_channel_loop_m2",
        "examples/proc_channel_loop_m2/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_channel_pull_m2",
        "examples/proc_channel_pull_m2/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_sender_endpoint_m2",
        "examples/proc_sender_endpoint_m2/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_receiver_endpoint_m2",
        "examples/proc_receiver_endpoint_m2/src/main.fol",
    );
    assert_example_with_std_matches_rust("proc_select_m3", "examples/proc_select_m3/src/main.fol");
    assert_example_with_std_matches_rust(
        "proc_receiver_select_m3",
        "examples/proc_receiver_select_m3/src/main.fol",
    );

    // Build-only verification for proc_receiver_loop_m3 (draining an endpoint while the channel keeps a sender).
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("repo root");
    let entry = repo_root.join("examples/proc_receiver_loop_m3/src/main.fol");
    let std_root = fol_package::bundled_std_root();
    let pkg_store = std_root
        .parent()
        .expect("std parent dir")
        .to_string_lossy()
        .into_owned();
    let std_str = std_root.to_string_lossy().into_owned();
    let ws = lowered_workspace_from_entry_path_with_config(
        &entry,
        fol_package::PackageConfig {
            std_root: Some(std_str.clone()),
            package_store_root: Some(pkg_store.clone()),
            ..fol_package::PackageConfig::default()
        },
        fol_resolver::ResolverConfig {
            std_root: Some(std_str),
            package_store_root: Some(pkg_store),
            ..fol_resolver::ResolverConfig::default()
        },
    );
    let session = BackendSession::new(ws);
    let fixture = fol_testkit::TempFixture::new("proc_receiver_loop_m3_direct");
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, fixture.path())
        .expect("DirectDev build for proc_receiver_loop_m3");
    assert!(matches!(artifact, BackendArtifact::CompiledBinary { .. }));
}

#[test]
fn diff_proc_mutex_examples_match_rust() {
    assert_example_with_std_matches_rust("proc_mutex_m3", "examples/proc_mutex_m3/src/main.fol");
    assert_example_with_std_matches_rust(
        "proc_mutex_guard_m3",
        "examples/proc_mutex_guard_m3/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_mutex_guard_end_m3",
        "examples/proc_mutex_guard_end_m3/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_mutex_explicit_unlock_m3",
        "examples/proc_mutex_explicit_unlock_m3/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_mutex_local_m3",
        "examples/proc_mutex_local_m3/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_mutex_local_loop_m3",
        "examples/proc_mutex_local_loop_m3/src/main.fol",
    );
}

#[test]
fn diff_proc_async_eventual_and_terminal_examples_match_rust() {
    assert_example_with_std_matches_rust(
        "proc_async_await_m4",
        "examples/proc_async_await_m4/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_await_error_m4",
        "examples/proc_await_error_m4/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_evt_lifetime_m4",
        "examples/proc_evt_lifetime_m4/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "proc_evt_named_m4",
        "examples/proc_evt_named_m4/src/main.fol",
    );
    assert_example_with_std_matches_rust(
        "std_terminal_hooks",
        "examples/std_terminal_hooks/src/main.fol",
    );
}

#[test]
fn diff_concurrency_edge_cases_mutex_store_and_closed_channel() {
    assert_direct_matches_rust(
        "diff_conc_edge_cases",
        r#"
typ Pair: rec = {
    a: int,
    b: int,
};

fun[] make_pair(x: int): Pair = {
    return { a = x, b = x * 2 };
};

pro[] set_scalar(state: mux[int], next_val: int): int = {
    var[mut, bor] guard: int = ([bor]state).lock();
    guard = next_val;
    var out: int = guard;
    [end]guard;
    return out;
};

pro[] drop_receiver(rx: chn[rx, int]): non = {
    return;
};

pro[] main(): int = {
    var base: int = 10;
    var got: int = set_scalar([mov]base, 99);
    .echo(got);

    var pending: evt[Pair] = make_pair(21) | async;
    var pair: Pair = pending | await;
    .echo(pair.a);
    .echo(pair.b);

    var ch: chn[int];
    var tx: chn[tx, int] = ch[tx];
    var rx: chn[rx, int] = ch[rx];
    drop_receiver([mov]rx);
    var failed_send: err[int] = 123 | tx;
    when (failed_send) {
        on (unsent) { .echo(unsent); }
        * { .echo(-1); }
    };
    return 0;
};
"#,
    );
}

#[test]
fn diff_regression_mutex_guard_record_and_sender_cfg_and_payload_drop() {
    assert_direct_matches_rust(
        "diff_reg_mutex_guard_rec",
        r#"
typ Pair: rec = {
    a: int,
    b: int,
};

typ Wrap: rec = {
    inner: Pair,
    tag: int,
};

pro[] exercise_guard(state: mux[Pair]): int = {
    var[mut, bor] guard: Pair = ([bor]state).lock();
    var w: Wrap = { inner = guard, tag = 7 };
    var[mut] list: vec[Pair] = {};
    list.push(guard);
    var echoed: Pair = .echo(guard);
    .echo(w.inner.a);
    .echo(w.inner.b);
    .echo(w.tag);
    .echo(list[0].a);
    .echo(list[0].b);
    .echo(echoed.a + echoed.b);
    [end]guard;
    return 0;
};

pro[] main(): int = {
    var init: Pair = { a = 11, b = 31 };
    return exercise_guard([mov]init);
};
"#,
    );

    // DirectDev CFG live->dead edge drop verification: tx1 used only in loop body and tx2
    // used only in one `when` branch must drop on loop-exit / non-using-branch entry so
    // channel drain terminates without deadlocking.
    {
        let src_fixture = fol_testkit::TempFixture::new("direct_sender_cfg_edges_src");
        fs::create_dir_all(src_fixture.path()).expect("src dir");
        let entry = src_fixture.path().join("main.fol");
        fs::write(
            &entry,
            r#"
pro[] main(): int = {
    var ch1: chn[int];
    var tx1: chn[tx, int] = ch1[tx];
    var[mut] i: int = 1;
    loop (i <= 3) {
        var sent: err[int] = i | tx1;
        i = i + 1;
    };
    var[mut] sum1: int = 0;
    for (v in ch1[rx]) {
        sum1 = sum1 + v;
    };
    .echo(sum1);

    var ch2: chn[int];
    var tx2: chn[tx, int] = ch2[tx];
    var send_it: bol = false;
    when (send_it) {
        case (true) {
            var sent: err[int] = 99 | tx2;
        }
        * {
            .echo(0);
        }
    };
    var[mut] count2: int = 0;
    for (v in ch2[rx]) {
        count2 = count2 + v;
    };
    .echo(count2);
    return 0;
};
"#,
        )
        .expect("write fol source");
        let ws = lowered_workspace_from_entry_path(&entry);
        let session = BackendSession::new(ws);
        let out_fixture = fol_testkit::TempFixture::new("direct_sender_cfg_edges_out");
        let cfg = BackendConfig {
            target: BackendTarget::DirectDev,
            build_profile: BackendBuildProfile::Debug,
            mode: BackendMode::BuildArtifact,
            ..BackendConfig::default()
        };
        let artifact =
            emit_backend_artifact(&session, &cfg, out_fixture.path()).expect("DirectDev build");
        let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
            panic!("expected CompiledBinary");
        };
        let (code, stdout, stderr) = run_binary(Path::new(&binary_path), &[]);
        assert_eq!(code, Some(0), "stderr={stderr}");
        assert_eq!(stdout, "6\n0\n0\n");
    }

    assert_direct_matches_rust(
        "diff_reg_sender_scoped_loop_and_branch",
        r#"
pro[] send_loop(tx: chn[tx, int], n: int): non = {
    var[mut] i: int = 1;
    loop (i <= n) {
        var sent: err[int] = i | tx;
        i = i + 1;
    };
    return;
};

pro[] maybe_send(tx: chn[tx, int], flag: bol): non = {
    when (flag) {
        case (true) {
            var sent: err[int] = 99 | tx;
        }
        * {
            .echo(0);
        }
    };
    return;
};

pro[] main(): int = {
    var ch1: chn[int];
    [>]send_loop(ch1[tx], 3);
    var[mut] sum1: int = 0;
    for (v in ch1[rx]) {
        sum1 = sum1 + v;
    };
    .echo(sum1);

    var ch2: chn[int];
    [>]maybe_send(ch2[tx], false);
    var[mut] count2: int = 0;
    for (v in ch2[rx]) {
        count2 = count2 + v;
    };
    .echo(count2);
    return 0;
};
"#,
    );

    assert_direct_matches_rust(
        "diff_reg_mutex_payload_drop",
        r#"
typ Holder: rec = {
    item: ptr[shared, int],
};

pro[] hold_in_mutex(state: mux[Holder]): int = {
    var[mut, bor] guard: Holder = ([bor]state).lock();
    var p: ptr[shared, int] = [cln](guard.item);
    var v: int = [drf]p;
    [end]guard;
    return v;
};

pro[] make_and_drop_mutex(): ptr[weak, int] = {
    var n: int = 55;
    var sp: ptr[shared, int] = [ref]n;
    var wk: ptr[weak, int] = [weak]sp;
    var h: Holder = { item = [mov]sp };
    var v: int = hold_in_mutex([mov]h);
    .echo(v);
    return wk;
};

pro[] make_and_drop_channel(): ptr[weak, int] = {
    var n: int = 88;
    var sp: ptr[shared, int] = [ref]n;
    var wk: ptr[weak, int] = [weak]sp;
    var ch: chn[ptr[shared, int]];
    var sent: err[ptr[shared, int]] = [mov]sp | ch[tx];
    return wk;
};

pro[] main(): int = {
    var w1: ptr[weak, int] = make_and_drop_mutex();
    var u1: opt[ptr[shared, int]] = [upg]w1;
    when (u1) {
        on (live) { .echo([drf]live); }
        * { .echo(0); }
    };

    var w2: ptr[weak, int] = make_and_drop_channel();
    var u2: opt[ptr[shared, int]] = [upg]w2;
    when (u2) {
        on (live) { .echo([drf]live); }
        * { .echo(0); }
    };
    return 0;
};
"#,
    );
}

#[test]
fn direct_native_link_plan_and_build_system_lib_eligibility() {
    use fol_build::link_plan::{LinkAtomOrigin, NativeLinkAtom, NativeLinkPlan};
    use fol_build::native::{NativeArtifactKind, NativeLinkMode};
    use std::ffi::OsString;

    let target = fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap();
    let mut plan = NativeLinkPlan::new("demo", target.clone());
    plan.set_soname("libdemo.so.1");
    plan.push_search_path("/usr/lib");
    plan.push_search_path("/opt/custom lib");
    plan.push(NativeLinkAtom::local_artifact(
        "first",
        "/tmp/libfirst.a",
        NativeArtifactKind::StaticLibrary,
        target.clone(),
    ));
    plan.push(NativeLinkAtom::system_library(
        "ssl",
        NativeLinkMode::Dynamic,
    ));
    plan.push(NativeLinkAtom::system_library(
        "crypto",
        NativeLinkMode::Static,
    ));
    // Repeat archive to verify exact order and non-deduplication.
    plan.push(NativeLinkAtom::local_artifact(
        "first",
        "/tmp/libfirst.a",
        NativeArtifactKind::StaticLibrary,
        target.clone(),
    ));
    plan.push(NativeLinkAtom {
        origin: LinkAtomOrigin::ExactFile,
        name: "bare".to_string(),
        path: None,
        kind: NativeArtifactKind::SharedLibrary,
        mode: NativeLinkMode::Dynamic,
        target: None,
        digest: None,
    });

    let shared_args =
        super::link::native_link_plan_to_cc_args(&plan, BackendProductKind::SharedLibrary);
    let expected_shared: Vec<OsString> = vec![
        "-Wl,-soname",
        "-Wl,libdemo.so.1",
        "-L",
        "/usr/lib",
        "-L",
        "/opt/custom lib",
        "/tmp/libfirst.a",
        "-lssl",
        "-Wl,-Bstatic",
        "-lcrypto",
        "-Wl,-Bdynamic",
        "/tmp/libfirst.a",
        "-lbare",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    assert_eq!(shared_args, expected_shared);

    let exe_args = super::link::native_link_plan_to_cc_args(&plan, BackendProductKind::Executable);
    assert_eq!(exe_args, expected_shared[2..]);

    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("workspace root");
    let example_main = repo_root.join("examples/build_system_lib/src/main.fol");
    let workspace = lowered_workspace_from_entry_path(&example_main);
    let session = BackendSession::new(workspace);

    let mut ssl_plan = NativeLinkPlan::new("demo", target);
    ssl_plan.push_search_path("/usr/lib");
    ssl_plan.push(NativeLinkAtom::system_library(
        "ssl",
        NativeLinkMode::Dynamic,
    ));

    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Debug,
        mode: BackendMode::BuildArtifact,
        native_link_plan: Some(ssl_plan),
        ..BackendConfig::default()
    };
    let elig = super::check_direct_eligibility(&session, &cfg)
        .expect("examples/build_system_lib with NativeLinkPlan should be direct-eligible");
    assert!(elig.entry_routine.is_some());
}

#[test]
fn direct_static_and_shared_library_products() {
    use fol_build::link_plan::NativeLinkPlan;
    use fol_build::option::BuildOptimizeMode;
    use fol_build::plan::{ResolvedArtifactKind, ResolvedArtifactPlan};

    let make_lib_config =
        |kind: ResolvedArtifactKind, name: &str, soname: Option<&str>| -> BackendConfig {
            let target = fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap();
            let native_link_plan = soname.map(|s| {
                let mut lp = NativeLinkPlan::new(name, target.clone());
                lp.set_soname(s);
                lp
            });
            BackendConfig {
                target: BackendTarget::DirectDev,
                build_profile: BackendBuildProfile::Debug,
                mode: BackendMode::BuildArtifact,
                machine_target: target.clone(),
                native_link_plan,
                artifact_plan: Some(ResolvedArtifactPlan {
                    name: name.to_string(),
                    kind,
                    provenance: Default::default(),
                    root_source: "src/lib.fol".to_string(),
                    inputs: Vec::new(),
                    fol_model: Default::default(),
                    target,
                    optimize: BuildOptimizeMode::Debug,
                    board: None,
                    abi: Default::default(),
                    link_plan: Default::default(),
                    native_attachments: Default::default(),
                    outputs: Vec::new(),
                    installs: Vec::new(),
                }),
                ..BackendConfig::default()
            }
        };

    let src_dir = fol_testkit::TempFixture::new("direct_lib_products_src");
    fs::create_dir_all(src_dir.path()).unwrap();
    let pure_lib = src_dir.path().join("pure_lib.fol");
    fs::write(
        &pure_lib,
        "fun[exp] scale3(x: int[64]): int[64] = {\n    return .wrapping_mul(x, 3);\n};\n",
    )
    .unwrap();

    let workspace = lowered_workspace_from_entry_path(&pure_lib);
    let session = BackendSession::new(workspace);

    // 1. StaticLibrary (.a)
    let static_cfg = make_lib_config(ResolvedArtifactKind::StaticLibrary, "purelib", None);
    let static_plan = super::check_direct_eligibility(&session, &static_cfg)
        .expect("pure static library should be direct-eligible");
    assert!(static_plan.entry_routine.is_none());
    assert!(!static_plan.needs_runtime_archive);
    let static_out = fol_testkit::TempFixture::new("direct_lib_static_out");
    let BackendArtifact::CompiledBinary {
        binary_path: archive_path,
        ..
    } = emit_backend_artifact(&session, &static_cfg, static_out.path())
        .expect("direct staticlib emission should succeed")
    else {
        panic!("expected CompiledBinary for static library");
    };
    let archive_bytes = fs::read(&archive_path).expect("static archive should be readable");
    assert!(
        archive_bytes.starts_with(b"!<arch>\n"),
        "static library must have standard ar magic"
    );

    // 2. SharedLibrary (.so) with soname
    let shared_cfg = make_lib_config(
        ResolvedArtifactKind::SharedLibrary,
        "purelib",
        Some("libpurelib.so.1"),
    );
    let shared_out = fol_testkit::TempFixture::new("direct_lib_shared_out");
    let BackendArtifact::CompiledBinary {
        binary_path: shared_path,
        ..
    } = emit_backend_artifact(&session, &shared_cfg, shared_out.path())
        .expect("direct sharedlib emission should succeed")
    else {
        panic!("expected CompiledBinary for shared library");
    };
    let shared_bytes = fs::read(&shared_path).expect("shared library should be readable");
    assert_eq!(&shared_bytes[0..4], b"\x7fELF", "not an ELF file");
    assert_eq!(shared_bytes[4], 2, "not ELF64");
    assert_eq!(shared_bytes[5], 1, "not little-endian");
    assert_eq!(
        u16::from_le_bytes([shared_bytes[16], shared_bytes[17]]),
        3,
        "shared library must be ET_DYN"
    );
    assert_eq!(
        u16::from_le_bytes([shared_bytes[18], shared_bytes[19]]),
        0x3e,
        "shared library must be EM_X86_64"
    );

    // Verify neither library exports a `main` symbol and both link cleanly into a C program.
    if let Ok(nm_out) = Command::new("nm").arg(&archive_path).output() {
        let nm_text = String::from_utf8_lossy(&nm_out.stdout);
        assert!(
            !nm_text.lines().any(|l| l.ends_with(" T main")),
            "static library must not define main:\n{nm_text}"
        );
    }
    if let Ok(nm_out) = Command::new("nm").arg("-D").arg(&shared_path).output() {
        let nm_text = String::from_utf8_lossy(&nm_out.stdout);
        assert!(
            !nm_text.lines().any(|l| l.ends_with(" T main")),
            "shared library must not define main:\n{nm_text}"
        );
    }
    let c_src = src_dir.path().join("consumer.c");
    fs::write(&c_src, "int main(void) { return 0; }\n").unwrap();
    let static_exe = src_dir.path().join("use_static");
    let link_static = Command::new("cc")
        .arg(&c_src)
        .arg(&archive_path)
        .arg("-o")
        .arg(&static_exe)
        .output()
        .expect("cc should run");
    assert!(
        link_static.status.success(),
        "C link against direct staticlib failed:\n{}",
        String::from_utf8_lossy(&link_static.stderr)
    );
    assert!(Command::new(&static_exe).status().unwrap().success());

    let shared_parent = Path::new(&shared_path).parent().unwrap();
    let soname_link = shared_parent.join("libpurelib.so.1");
    let _ = fs::remove_file(&soname_link);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&shared_path, &soname_link).unwrap();

    let shared_exe = src_dir.path().join("use_shared");
    let link_shared = Command::new("cc")
        .arg(&c_src)
        .arg(&shared_path)
        .arg(format!("-Wl,-rpath,{}", shared_parent.display()))
        .arg("-o")
        .arg(&shared_exe)
        .output()
        .expect("cc should run");
    assert!(
        link_shared.status.success(),
        "C link against direct sharedlib failed:\n{}",
        String::from_utf8_lossy(&link_shared.stderr)
    );
    assert!(Command::new(&shared_exe).status().unwrap().success());

    // 3. Object (.o)
    let obj_cfg = make_lib_config(ResolvedArtifactKind::Object, "purelib", None);
    let obj_out = fol_testkit::TempFixture::new("direct_lib_obj_out");
    let BackendArtifact::CompiledBinary {
        binary_path: obj_path,
        ..
    } = emit_backend_artifact(&session, &obj_cfg, obj_out.path())
        .expect("direct object emission should succeed")
    else {
        panic!("expected CompiledBinary for object");
    };
    let obj_bytes = fs::read(&obj_path).expect("object should be readable");
    assert_eq!(&obj_bytes[0..4], b"\x7fELF");
    assert_eq!(u16::from_le_bytes([obj_bytes[16], obj_bytes[17]]), 1);
    assert_eq!(u16::from_le_bytes([obj_bytes[18], obj_bytes[19]]), 0x3e);

    // 4. StaticLibrary requiring runtime archive falls back cleanly, while SharedLibrary builds directly.
    let rt_lib = src_dir.path().join("rt_lib.fol");
    fs::write(
        &rt_lib,
        "fun[exp] checked_mul(x: int): int = {\n    return x * 3;\n};\n",
    )
    .unwrap();
    let rt_session = BackendSession::new(lowered_workspace_from_entry_path(&rt_lib));
    let rt_static_cfg = make_lib_config(ResolvedArtifactKind::StaticLibrary, "rtlib", None);
    assert_eq!(
        super::check_direct_eligibility(&rt_session, &rt_static_cfg)
            .unwrap_err()
            .code,
        "staticlib-needs-runtime"
    );
    let rt_shared_cfg = make_lib_config(ResolvedArtifactKind::SharedLibrary, "rtlib", None);
    let rt_shared_out = fol_testkit::TempFixture::new("direct_lib_rt_shared_out");
    let BackendArtifact::CompiledBinary {
        binary_path: rt_shared_path,
        ..
    } = emit_backend_artifact(&rt_session, &rt_shared_cfg, rt_shared_out.path())
        .expect("shared library with runtime should build directly")
    else {
        panic!("expected CompiledBinary for runtime shared library");
    };
    let rt_shared_bytes = fs::read(&rt_shared_path).unwrap();
    assert_eq!(
        u16::from_le_bytes([rt_shared_bytes[16], rt_shared_bytes[17]]),
        3
    );
}

#[test]
fn diff_feature_gated_asm_cpuid_dispatch() {
    let fixture = fol_testkit::TempFixture::new("diff_asm_cpuid_ext");
    fs::create_dir_all(fixture.path()).unwrap();
    fs::write(
        fixture.path().join("ext_kern.asm"),
        r#"
.arch x86_64
.abi sysv64
.section .rodata, align=8
.sym bias_val:
    .u64 11
.section .text, align=16
.export fn ext_add_bias(a: i64, b: i64) -> i64 {
    lea $ret, [$a + $b]
    add $ret, [rip + @bias_val]
    ret
}
"#,
    )
    .unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(
        &main_path,
        r#"
use ext_kern: asm = { "ext_kern.asm" };

asm[] tier_tag(x: int[64]): int[64] = {
    x86_64+avx2+fma = {
        lea $ret, [$x + 200]
        ret
    };
    x86_64+avx2 = {
        lea $ret, [$x + 100]
        ret
    };
    x86_64+bmi2 = {
        lea $ret, [$x + 50]
        ret
    };
    x86_64 = {
        lea $ret, [$x + 10]
        ret
    };
};

asm[] preserve_six_args(
    a: int[64], b: int[64], c: int[64], d: int[64], e: int[64], f: int[64]
): int[64] = {
    x86_64+avx2 = {
        mov rax, $a
        imul rax, 100000
        mov r10, $b
        imul r10, 10000
        add rax, r10
        mov r10, $c
        imul r10, 1000
        add rax, r10
        mov r10, $d
        imul r10, 100
        add rax, r10
        mov r10, $e
        imul r10, 10
        add rax, r10
        add rax, $f
        ret
    };
    x86_64+bmi2 = {
        mov rax, $a
        imul rax, 100000
        mov r10, $b
        imul r10, 10000
        add rax, r10
        mov r10, $c
        imul r10, 1000
        add rax, r10
        mov r10, $d
        imul r10, 100
        add rax, r10
        mov r10, $e
        imul r10, 10
        add rax, r10
        add rax, $f
        ret
    };
    x86_64 = {
        mov rax, $a
        imul rax, 100000
        mov r10, $b
        imul r10, 10000
        add rax, r10
        mov r10, $c
        imul r10, 1000
        add rax, r10
        mov r10, $d
        imul r10, 100
        add rax, r10
        mov r10, $e
        imul r10, 10
        add rax, r10
        add rax, $f
        ret
    };
};

asm[] feat_with_fallback(x: int[64], y: int[64], z: int[64], w: int[64]): int[64] = {
    x86_64+sse4_2 = {
        mov rax, $x
        add rax, $y
        add rax, $z
        add rax, $w
        ret
    };
    fallback = {
        return x + y + z + w;
    };
};

pro[] main(): int = {
    .echo(tier_tag(7));
    .echo(preserve_six_args(1, 2, 3, 4, 5, 6));
    .echo(feat_with_fallback(10, 20, 30, 40));
    .echo(ext_kern::ext_add_bias(15, 16));
    return 0;
};
"#,
    )
    .unwrap();

    let (direct_out, rust_out) =
        compile_direct_and_rust("diff_feature_gated_asm_cpuid_dispatch", &main_path, &[]);
    assert_eq!(direct_out, rust_out);
    assert_eq!(direct_out.0, Some(0));
    assert!(
        direct_out.1.contains("123456")
            && direct_out.1.contains("100")
            && direct_out.1.contains("42"),
        "unexpected stdout:\n{}",
        direct_out.1
    );
}

fn compile_direct_with_profile(
    name: &str,
    workspace: &fol_lower::LoweredWorkspace,
    profile: BackendBuildProfile,
    args: &[&str],
) -> RunOutput {
    let session = BackendSession::new(workspace.clone());
    let fixture = fol_testkit::TempFixture::new(&format!("{name}_{}", profile.as_str()));
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: profile,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, fixture.path())
        .unwrap_or_else(|e| panic!("DirectDev({profile:?}) build failed for '{name}': {e}"));
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary from DirectDev for '{name}'");
    };
    run_binary(Path::new(&binary_path), args)
}

#[test]
fn diff_phase7a_inlined_loops_and_vec_sum() {
    let fixture = fol_testkit::TempFixture::new("phase7a_inlined_loops_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(
        &main_path,
        r#"
fun[] step(x: int): int = {
    return x * 3 + 1;
};

fun[] fib(n: int): int = {
    if (n <= 1) {
        return n;
    };
    return fib(n - 1) + fib(n - 2);
};

fun[] sum_manual(xs[bor]: vec[int]): int = {
    var acc: int = 0;
    var i: int = 0;
    var n: int = .len(xs);
    loop(i < n) {
        acc = acc + xs[i];
        i = i + 1;
    };
    return acc;
};

fun[] sum_each(xs[bor]: vec[int]): int = {
    var acc: int = 0;
    loop(x in xs) {
        acc = acc + x;
    };
    return acc;
};

pro[] main(): int = {
    var total: int = 0;
    var i: int = 0;
    loop(i < 200) {
        total = total + step(i);
        i = i + 1;
    };
    var xs: vec[int] = {10, 20, 30, 40, 50, 60};
    .echo(total);
    .echo(fib(15));
    .echo(sum_manual([bor]xs));
    .echo(sum_each([bor]xs));
    return 0;
};
"#,
    )
    .unwrap();

    let workspace = lowered_workspace_from_entry_path(&main_path);

    // Verify IR passes inline `step`, hoist loop bounds checks, and allocate callee-saved regs.
    let session = BackendSession::new(workspace.clone());
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Release,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let mut plan = super::check_direct_eligibility(&session, &cfg).expect("eligible");
    let mut opt_ws = workspace.clone();
    let opt_hints =
        super::opt::optimize_direct_workspace(&mut opt_ws, &mut plan, BackendBuildProfile::Release);
    let step_rid = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "step")
        .map(|r| r.id)
        .expect("step routine");
    assert!(
        !plan.reachable_routines.contains(&step_rid),
        "small pure helper `step` should be inlined and removed from reachable_routines"
    );
    let main_routine = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "main")
        .expect("main routine");
    let target_routine = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "sum_manual" && plan.reachable_routines.contains(&r.id))
        .unwrap_or(main_routine);
    let proven_index_count = target_routine
        .instructions
        .iter()
        .filter(|instr| {
            matches!(instr.kind, fol_lower::LoweredInstrKind::IndexAccess { .. })
                && target_routine.proven_safe_instrs.contains(&instr.id)
        })
        .count();
    assert!(
        proven_index_count >= 2,
        "counted loop IndexAccess instructions in `sum_manual` and `sum_each` should be proven safe (got {proven_index_count})"
    );
    let mut ctx = super::x86_64::ModuleContext::new(&opt_ws, &plan, true);
    let frame = ctx.layout.frame_layout(target_routine).expect("frame");
    let regalloc = super::regalloc::allocate_routine_registers(
        &mut ctx,
        target_routine,
        &frame,
        frame.abi.has_sret,
        &std::collections::HashSet::new(),
        opt_hints.routines.get(&target_routine.id),
    )
    .expect("regalloc");
    let max_regs = if frame.abi.has_sret { 3 } else { 4 };
    assert!(
        !regalloc.used_callee_regs.is_empty() && regalloc.used_callee_regs.len() <= max_regs,
        "expected 1..={max_regs} callee-saved regs for hot loop routine, got {:?}",
        regalloc.used_callee_regs
    );

    let (direct_dbg, rust_out) =
        compile_workspace_direct_and_rust("phase7a_inlined_loops", workspace.clone(), &[]);
    let direct_rel = compile_direct_with_profile(
        "phase7a_inlined_loops",
        &workspace,
        BackendBuildProfile::Release,
        &[],
    );
    let direct_fast = compile_direct_with_profile(
        "phase7a_inlined_loops",
        &workspace,
        BackendBuildProfile::ReleaseFast,
        &[],
    );
    assert_eq!(direct_dbg, rust_out);
    assert_eq!(direct_rel, rust_out);
    assert_eq!(direct_fast, rust_out);
    assert_eq!(direct_dbg.0, Some(0));
}

#[test]
fn diff_phase7a_nested_loops_reg_spill_and_narrow_widths() {
    let fixture = fol_testkit::TempFixture::new("phase7a_nested_narrow_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(
        &main_path,
        r#"
fun[] combine(a: int, b: int): int = {
    return a * 2 + b;
};

fun[] nested_hot_six(n: int): int = {
    var a: int = 1;
    var b: int = 2;
    var c: int = 3;
    var d: int = 4;
    var i: int = 0;
    loop(i < n) {
        var j: int = 0;
        loop(j < 5) {
            a = a + i + j;
            b = b + a - j;
            c = c + combine(i, j);
            d = d + b - c;
            j = j + 1;
        };
        i = i + 1;
    };
    return a + b + c + d;
};

fun[] narrow_ops(): int = {
    var s8: i8 = -20;
    var u8v: u8 = 10;
    var s16: i16 = -1000;
    var u16v: u16 = 500;
    var s32: i32 = -50000;
    var u32v: u32 = 40000;
    var k: i8 = 0;
    loop(k < 10) {
        s8 = s8 + 3;
        u8v = u8v + 20;
        s16 = s16 + 150;
        u16v = u16v + 250;
        s32 = s32 + 1234;
        u32v = u32v + 2345;
        k = k + 1;
    };
    var w0: int = .widen(s8);
    var w1: int = .widen(u8v);
    var w2: int = .widen(s16);
    var w3: int = .widen(u16v);
    var w4: int = .widen(s32);
    var w5: int = .widen(u32v);
    return w0 + w1 + w2 + w3 + w4 + w5;
};

pro[] main(): int = {
    .echo(nested_hot_six(12));
    .echo(narrow_ops());
    return 0;
};
"#,
    )
    .unwrap();

    let workspace = lowered_workspace_from_entry_path(&main_path);
    let (direct_dbg, rust_out) =
        compile_workspace_direct_and_rust("phase7a_nested_narrow", workspace.clone(), &[]);
    let direct_rel = compile_direct_with_profile(
        "phase7a_nested_narrow",
        &workspace,
        BackendBuildProfile::Release,
        &[],
    );
    let direct_fast = compile_direct_with_profile(
        "phase7a_nested_narrow",
        &workspace,
        BackendBuildProfile::ReleaseFast,
        &[],
    );
    assert_eq!(direct_dbg, rust_out);
    assert_eq!(direct_rel, rust_out);
    assert_eq!(direct_fast, rust_out);
    assert_eq!(direct_dbg.0, Some(0));
}

#[test]
fn diff_phase7a_fused_cmp_branch_all_types() {
    let fixture = fol_testkit::TempFixture::new("phase7a_fused_cmp_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(
        &main_path,
        r#"
fun[] score_signed(a: int, b: int): int = {
    var s: int = 0;
    if (a < b) { s = s + 1; };
    if (a <= b) { s = s + 2; };
    if (a > b) { s = s + 4; };
    if (a >= b) { s = s + 8; };
    if (a == b) { s = s + 16; };
    if (a != b) { s = s + 32; };
    return s;
};

fun[] score_unsigned(a: u8, b: u8): int = {
    var s: int = 0;
    if (a < b) { s = s + 1; };
    if (a <= b) { s = s + 2; };
    if (a > b) { s = s + 4; };
    if (a >= b) { s = s + 8; };
    if (a == b) { s = s + 16; };
    if (a != b) { s = s + 32; };
    return s;
};

fun[] score_float(a: flt[64], b: flt[64]): int = {
    var s: int = 0;
    if (a < b) { s = s + 1; };
    if (a <= b) { s = s + 2; };
    if (a > b) { s = s + 4; };
    if (a >= b) { s = s + 8; };
    if (a == b) { s = s + 16; };
    if (a != b) { s = s + 32; };
    return s;
};

fun[] score_bool(a: bol, b: bol): int = {
    var s: int = 0;
    if (a == b) { s = s + 1; };
    if (a != b) { s = s + 2; };
    return s;
};

pro[] main(): int = {
    .echo(score_signed(-5, 3));
    .echo(score_signed(7, 7));
    .echo(score_signed(9, -2));
    .echo(score_unsigned(200, 50));
    .echo(score_unsigned(250, 250));
    .echo(score_unsigned(10, 240));
    var z: flt[64] = 0.0;
    var nan: flt[64] = z / z;
    .echo(score_float(1.5, 2.5));
    .echo(score_float(nan, 1.0));
    .echo(score_float(nan, nan));
    .echo(score_bool(true, false));
    .echo(score_bool(false, false));
    return 0;
};
"#,
    )
    .unwrap();

    let workspace = lowered_workspace_from_entry_path(&main_path);
    let (direct_dbg, rust_out) =
        compile_workspace_direct_and_rust("phase7a_fused_cmp", workspace.clone(), &[]);
    let direct_rel = compile_direct_with_profile(
        "phase7a_fused_cmp",
        &workspace,
        BackendBuildProfile::Release,
        &[],
    );
    let direct_fast = compile_direct_with_profile(
        "phase7a_fused_cmp",
        &workspace,
        BackendBuildProfile::ReleaseFast,
        &[],
    );
    assert_eq!(direct_dbg, rust_out);
    assert_eq!(direct_rel, rust_out);
    assert_eq!(direct_fast, rust_out);
    assert_eq!(direct_dbg.0, Some(0));
}

#[test]
fn direct_phase7a_non_monotonic_and_mutated_loops_still_panic_oob() {
    // 1. Mutated container (`pop`) invalidates pre-loop `.len(xs)` bound.
    let fix1 = fol_testkit::TempFixture::new("phase7a_oob_pop");
    fs::create_dir_all(fix1.path()).unwrap();
    let path1 = fix1.path().join("main.fol");
    fs::write(
        &path1,
        r#"
pro[] main(): int = {
    var xs: vec[int] = {10, 20, 30};
    var n: int = .len(xs);
    var i: int = 0;
    var acc: int = 0;
    loop(i < n) {
        xs.pop();
        acc = acc + xs[i];
        i = i + 1;
    };
    .echo(acc);
    return 0;
};
"#,
    )
    .unwrap();
    let ws1 = lowered_workspace_from_entry_path(&path1);
    let dbg1 =
        compile_direct_with_profile("phase7a_oob_pop", &ws1, BackendBuildProfile::Debug, &[]);
    let rel1 = compile_direct_with_profile(
        "phase7a_oob_pop",
        &ws1,
        BackendBuildProfile::ReleaseFast,
        &[],
    );
    assert_ne!(dbg1.0, Some(0), "mutated vec OOB must trap in Debug");
    assert_ne!(rel1.0, Some(0), "mutated vec OOB must trap in ReleaseFast");

    // 2. Negative start index must never be marked safe.
    let fix2 = fol_testkit::TempFixture::new("phase7a_oob_neg");
    fs::create_dir_all(fix2.path()).unwrap();
    let path2 = fix2.path().join("main.fol");
    fs::write(
        &path2,
        r#"
pro[] main(): int = {
    var xs: vec[int] = {10, 20, 30};
    var n: int = .len(xs);
    var i: int = -1;
    var acc: int = 0;
    loop(i < n) {
        acc = acc + xs[i];
        i = i + 1;
    };
    .echo(acc);
    return 0;
};
"#,
    )
    .unwrap();
    let ws2 = lowered_workspace_from_entry_path(&path2);
    let dbg2 =
        compile_direct_with_profile("phase7a_oob_neg", &ws2, BackendBuildProfile::Debug, &[]);
    let rel2 = compile_direct_with_profile(
        "phase7a_oob_neg",
        &ws2,
        BackendBuildProfile::ReleaseFast,
        &[],
    );
    assert_ne!(
        dbg2.0,
        Some(0),
        "negative start index OOB must trap in Debug"
    );
    assert_ne!(
        rel2.0,
        Some(0),
        "negative start index OOB must trap in ReleaseFast"
    );
}

#[test]
fn direct_phase7a_overflow_policy_and_narrow_trap() {
    let fixture = fol_testkit::TempFixture::new("phase7a_overflow_policy");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(
        &main_path,
        r#"
fun[] bump_i8(start: int[8], steps: int): int = {
    var x: int[8] = start;
    var i: int = 0;
    loop(i < steps) {
        x = x + 1;
        i = i + 1;
    };
    return .widen(x);
};

pro[] main(): int = {
    .echo(bump_i8(120, 10));
    return 0;
};
"#,
    )
    .unwrap();

    let ws = lowered_workspace_from_entry_path(&main_path);
    let dbg = compile_direct_with_profile("phase7a_ov", &ws, BackendBuildProfile::Debug, &[]);
    let rel = compile_direct_with_profile("phase7a_ov", &ws, BackendBuildProfile::Release, &[]);
    let fast =
        compile_direct_with_profile("phase7a_ov", &ws, BackendBuildProfile::ReleaseFast, &[]);
    assert_ne!(dbg.0, Some(0), "i8 overflow must trap in Debug");
    assert_ne!(rel.0, Some(0), "i8 overflow must trap in Release");
    assert_eq!(
        fast.0,
        Some(0),
        "i8 overflow wraps without trap in ReleaseFast"
    );
    assert_eq!(fast.1.trim(), "-126");
}

#[test]
fn direct_phase7a_reassigned_vec_and_mut_borrowed_bound_still_trap_oob() {
    // 1. Reassigning `xs` after hoisting `n = .len(xs)` must not elide bounds checks.
    let fix1 = fol_testkit::TempFixture::new("phase7a_oob_reassign");
    fs::create_dir_all(fix1.path()).unwrap();
    let path1 = fix1.path().join("main.fol");
    fs::write(
        &path1,
        r#"
pro[] main(): int = {
    var xs: vec[int] = {10, 20, 30};
    var n: int = .len(xs);
    xs = {1};
    var i: int = 0;
    var acc: int = 0;
    loop(i < n) {
        acc = acc + xs[i];
        i = i + 1;
    };
    .echo(acc);
    return 0;
};
"#,
    )
    .unwrap();
    let ws1 = lowered_workspace_from_entry_path(&path1);
    for profile in [
        BackendBuildProfile::Debug,
        BackendBuildProfile::Release,
        BackendBuildProfile::ReleaseFast,
    ] {
        let out = compile_direct_with_profile("phase7a_oob_reassign", &ws1, profile, &[]);
        assert_ne!(
            out.0,
            Some(0),
            "reassigned vec OOB must trap under {profile:?}"
        );
    }

    // 2. Mutating hoisted `n` through a mutable borrow must not elide bounds checks.
    let fix2 = fol_testkit::TempFixture::new("phase7a_oob_mut_bound");
    fs::create_dir_all(fix2.path()).unwrap();
    let path2 = fix2.path().join("main.fol");
    fs::write(
        &path2,
        r#"
pro[] bump(x[mut, bor]: int): int = {
    x = x + 5;
    return 0;
};

pro[] main(): int = {
    var xs: vec[int] = {10, 20};
    var n: int = .len(xs);
    bump([mut, bor]n);
    var i: int = 0;
    var acc: int = 0;
    loop(i < n) {
        acc = acc + xs[i];
        i = i + 1;
    };
    .echo(acc);
    return 0;
};
"#,
    )
    .unwrap();
    let ws2 = lowered_workspace_from_entry_path(&path2);
    for profile in [
        BackendBuildProfile::Debug,
        BackendBuildProfile::Release,
        BackendBuildProfile::ReleaseFast,
    ] {
        let out = compile_direct_with_profile("phase7a_oob_mut_bound", &ws2, profile, &[]);
        assert_ne!(
            out.0,
            Some(0),
            "mut-borrowed bound OOB must trap under {profile:?}"
        );
    }
}

#[test]
fn direct_phase7a_min_mod_neg_one_traps_in_release() {
    let fix_i8 = fol_testkit::TempFixture::new("phase7a_i8_min_mod");
    fs::create_dir_all(fix_i8.path()).unwrap();
    let path_i8 = fix_i8.path().join("main.fol");
    fs::write(
        &path_i8,
        r#"
pro[] main(): int = {
    var a: i8 = -127;
    var b: i8 = a - 1;
    var m: i8 = -1;
    var c: i8 = b % m;
    .echo(c);
    return 0;
};
"#,
    )
    .unwrap();
    let ws_i8 = lowered_workspace_from_entry_path(&path_i8);
    let rel_i8 = compile_direct_with_profile(
        "phase7a_i8_min_mod",
        &ws_i8,
        BackendBuildProfile::Release,
        &[],
    );
    assert_ne!(rel_i8.0, Some(0), "i8::MIN % -1 must trap under Release");

    let fix_i64 = fol_testkit::TempFixture::new("phase7a_i64_min_mod");
    fs::create_dir_all(fix_i64.path()).unwrap();
    let path_i64 = fix_i64.path().join("main.fol");
    fs::write(
        &path_i64,
        r#"
pro[] main(): int = {
    var a: int = -9223372036854775807;
    var b: int = a - 1;
    var c: int = b % -1;
    .echo(c);
    return 0;
};
"#,
    )
    .unwrap();
    let ws_i64 = lowered_workspace_from_entry_path(&path_i64);
    let rel_i64 = compile_direct_with_profile(
        "phase7a_i64_min_mod",
        &ws_i64,
        BackendBuildProfile::Release,
        &[],
    );
    assert_ne!(rel_i64.0, Some(0), "i64::MIN % -1 must trap under Release");
}

#[test]
fn direct_phase7a_entry_switch_payload_on_const_initialized_local() {
    use fol_lower::{
        LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate, LoweredInstr,
        LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredOperand,
        LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId,
        LoweredRoutineType, LoweredSourceMap, LoweredSwitchCase, LoweredTerminator, LoweredType,
        LoweredTypeDecl, LoweredTypeDeclKind, LoweredTypeTable, LoweredVariantLayout,
        LoweredWorkspace,
    };
    use fol_resolver::{PackageIdentity, PackageSourceKind, SymbolId};
    use fol_types::IntWidth;
    use std::collections::BTreeMap;

    let mut types = LoweredTypeTable::new();
    let i64_ty = types.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let mut variants_map = BTreeMap::new();
    variants_map.insert("NUM".to_string(), Some(i64_ty));
    let entry_runtime_ty = types.intern(LoweredType::Entry {
        variants: variants_map,
    });
    let pkg_id = PackageIdentity {
        source_kind: PackageSourceKind::Entry,
        canonical_root: "/phase7a_switch_payload".to_string(),
        display_name: "app".to_string(),
    };
    let named_entry_ty = types.intern(LoweredType::Named {
        package: pkg_id.clone(),
        symbol: SymbolId(1),
        name: "Boxed".to_string(),
    });
    let main_sig = types.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(i64_ty),
        error_type: None,
    }));

    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.signature = Some(main_sig);
    let l_payload_val = main.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(i64_ty),
        name: None,
    });
    let l_entry = main.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(named_entry_ty),
        name: Some("e".to_string()),
    });
    // Local initialized by a single Const(0) and overwritten by Switch EntryVariant payload_binding.
    let l_bound = main.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(i64_ty),
        name: Some("bound".to_string()),
    });
    let l_one = main.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(i64_ty),
        name: None,
    });
    let l_sum = main.locals.push(LoweredLocal {
        id: LoweredLocalId(4),
        type_id: Some(i64_ty),
        name: None,
    });

    let i0 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(l_payload_val),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(41)),
    });
    let i1 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(l_entry),
        kind: LoweredInstrKind::ConstructEntry {
            type_id: named_entry_ty,
            variant: "NUM".to_string(),
            payload: Some(l_payload_val),
        },
    });
    let i2 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(2),
        result: Some(l_bound),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(0)),
    });
    let i3 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(3),
        result: Some(l_one),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(1)),
    });
    let i4 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(4),
        result: Some(l_sum),
        kind: LoweredInstrKind::BinaryOp {
            op: fol_lower::LoweredBinaryOp::Add,
            left: l_bound,
            right: l_one,
        },
    });

    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![i0, i1, i2],
        terminator: Some(LoweredTerminator::Switch {
            scrutinee: l_entry,
            cases: vec![(
                LoweredSwitchCase::EntryVariant {
                    variant: "NUM".to_string(),
                    payload_binding: Some(l_bound),
                },
                LoweredBlockId(1),
            )],
            default: Some(LoweredBlockId(2)),
        }),
    });
    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(1),
        instructions: vec![i3, i4],
        terminator: Some(LoweredTerminator::Return { value: Some(l_sum) }),
    });
    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(2),
        instructions: Vec::new(),
        terminator: Some(LoweredTerminator::Return {
            value: Some(l_bound),
        }),
    });

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), pkg_id.clone());
    pkg.type_decls.insert(
        SymbolId(1),
        LoweredTypeDecl {
            symbol_id: SymbolId(1),
            source_unit_id: fol_resolver::SourceUnitId(0),
            name: "Boxed".to_string(),
            runtime_type: entry_runtime_ty,
            kind: LoweredTypeDeclKind::Entry {
                variants: vec![LoweredVariantLayout {
                    name: "NUM".to_string(),
                    discriminant: 0,
                    explicit: false,
                    payload_type: Some(i64_ty),
                }],
            },
        },
    );
    pkg.routine_decls.insert(LoweredRoutineId(0), main);

    let mut pkgs = BTreeMap::new();
    pkgs.insert(pkg_id.clone(), pkg);
    let ws = LoweredWorkspace::new(
        pkg_id.clone(),
        pkgs,
        vec![LoweredEntryCandidate {
            package_identity: pkg_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        types,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(i64_ty),
    );

    for profile in [BackendBuildProfile::Debug, BackendBuildProfile::Release] {
        let out = compile_direct_with_profile("phase7a_switch_payload", &ws, profile, &[]);
        assert_eq!(
            out.0,
            Some(42),
            "switch payload binding must not fold to initial Const(0) under {profile:?}"
        );
    }
}

#[test]
fn direct_phase7a_conditional_single_def_const_not_folded_across_merge() {
    use fol_lower::{
        LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate,
        LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId,
        LoweredOperand, LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine,
        LoweredRoutineId, LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType,
        LoweredTypeTable, LoweredWorkspace,
    };
    use fol_resolver::{PackageIdentity, PackageSourceKind};
    use fol_types::IntWidth;
    use std::collections::BTreeMap;

    let mut types = LoweredTypeTable::new();
    let i64_ty = types.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let bool_ty = types.intern_builtin(LoweredBuiltinType::Bool);
    let helper_sig = types.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![bool_ty],
        return_type: Some(i64_ty),
        error_type: None,
    }));
    let main_sig = types.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(i64_ty),
        error_type: None,
    }));

    // helper(cond): if cond { x = Const(99); } return x + 1;
    // `x` has a single Const(99) def that does NOT dominate the merge block.
    let mut helper = LoweredRoutine::new(LoweredRoutineId(1), "helper", LoweredBlockId(0));
    helper.signature = Some(helper_sig);
    let p_cond = helper.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(bool_ty),
        name: Some("cond".to_string()),
    });
    helper.params.push(p_cond);
    let l_x = helper.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(i64_ty),
        name: Some("x".to_string()),
    });
    let l_one = helper.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(i64_ty),
        name: None,
    });
    let l_out = helper.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(i64_ty),
        name: None,
    });
    let hi0 = helper.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(l_x),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(99)),
    });
    let hi1 = helper.instructions.push(LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(l_one),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(1)),
    });
    let hi2 = helper.instructions.push(LoweredInstr {
        id: LoweredInstrId(2),
        result: Some(l_out),
        kind: LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Add,
            left: l_x,
            right: l_one,
        },
    });
    helper.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: Some(LoweredTerminator::Branch {
            condition: p_cond,
            then_block: LoweredBlockId(1),
            else_block: LoweredBlockId(2),
        }),
    });
    helper.blocks.push(LoweredBlock {
        id: LoweredBlockId(1),
        instructions: vec![hi0],
        terminator: Some(LoweredTerminator::Jump {
            target: LoweredBlockId(2),
        }),
    });
    helper.blocks.push(LoweredBlock {
        id: LoweredBlockId(2),
        instructions: vec![hi1, hi2],
        terminator: Some(LoweredTerminator::Return { value: Some(l_out) }),
    });

    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.signature = Some(main_sig);
    let m_false = main.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(bool_ty),
        name: None,
    });
    let m_res = main.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(i64_ty),
        name: None,
    });
    let mi0 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(m_false),
        kind: LoweredInstrKind::Const(LoweredOperand::Bool(false)),
    });
    let mi1 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(m_res),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(1),
            args: vec![m_false],
            error_type: None,
        },
    });
    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![mi0, mi1],
        terminator: Some(LoweredTerminator::Return { value: Some(m_res) }),
    });

    let pkg_id = PackageIdentity {
        source_kind: PackageSourceKind::Entry,
        canonical_root: "/phase7a_cond_const".to_string(),
        display_name: "app".to_string(),
    };
    let mut pkg = LoweredPackage::new(LoweredPackageId(0), pkg_id.clone());
    pkg.routine_decls.insert(LoweredRoutineId(0), main);
    pkg.routine_decls.insert(LoweredRoutineId(1), helper);
    let mut pkgs = BTreeMap::new();
    pkgs.insert(pkg_id.clone(), pkg);
    let ws = LoweredWorkspace::new(
        pkg_id.clone(),
        pkgs,
        vec![LoweredEntryCandidate {
            package_identity: pkg_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        types,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(i64_ty),
    );

    for profile in [BackendBuildProfile::Debug, BackendBuildProfile::Release] {
        let out = compile_direct_with_profile("phase7a_cond_const", &ws, profile, &[]);
        assert_eq!(
            out.0,
            Some(1),
            "non-dominating conditional Const(99) must not fold across merge under {profile:?}"
        );
    }
}

#[test]
fn phase7b_magic_division_formulas_exact_for_signed_and_unsigned() {
    use super::x86_64::instr::{compute_signed_magic, compute_unsigned_magic};

    let eval_unsigned = |x: u64, d: u64| -> (u64, u64) {
        let m = compute_unsigned_magic(d);
        let hi = ((u128::from(x) * u128::from(m.magic)) >> 64) as u64;
        let q = if !m.add_indicator {
            hi >> m.shift
        } else {
            let t = ((x.wrapping_sub(hi)) >> 1).wrapping_add(hi);
            t >> (m.shift - 1)
        };
        let r = x.wrapping_sub(q.wrapping_mul(d));
        (q, r)
    };

    let eval_signed = |x: i64, d: i64| -> (i64, i64) {
        let m = compute_signed_magic(d);
        let mut hi = ((i128::from(x) * i128::from(m.magic)) >> 64) as i64;
        if m.add_adjust {
            hi = hi.wrapping_add(x);
        }
        if m.shift > 0 {
            hi >>= m.shift;
        }
        let q = hi.wrapping_add(((x as u64) >> 63) as i64);
        let r = x.wrapping_sub(q.wrapping_mul(d));
        (q, r)
    };

    let mut u_divisors: Vec<u64> = vec![
        3,
        5,
        6,
        7,
        9,
        10,
        11,
        12,
        13,
        17,
        97,
        100,
        1000,
        1_000_003,
        (1u64 << 31) - 1,
        (1u64 << 32) + 1,
        (1u64 << 62) + 1,
        (1u64 << 63) - 1,
        0x8000_0000_0000_0001,
        u64::MAX - 1,
        u64::MAX,
    ];
    for d in 3u64..=256 {
        if !d.is_power_of_two() {
            u_divisors.push(d);
        }
    }

    for &d in &u_divisors {
        let mut dividends = vec![
            0u64,
            1,
            2,
            3,
            d.saturating_sub(2),
            d.saturating_sub(1),
            d,
            d.saturating_add(1),
            d.saturating_add(2),
            d.saturating_mul(2).saturating_sub(1),
            d.saturating_mul(2),
            d.saturating_mul(2).saturating_add(1),
            u64::MAX / 2 - 1,
            u64::MAX / 2,
            u64::MAX / 2 + 1,
            u64::MAX - 2,
            u64::MAX - 1,
            u64::MAX,
        ];
        let k = u64::MAX / d;
        if k > 0 {
            dividends.push(k.saturating_mul(d).saturating_sub(1));
            dividends.push(k.saturating_mul(d));
            dividends.push(k.saturating_mul(d).saturating_add(1));
        }
        for x in dividends {
            let (q, r) = eval_unsigned(x, d);
            assert_eq!(q, x / d, "unsigned div mismatch for {x} / {d}");
            assert_eq!(r, x % d, "unsigned mod mismatch for {x} % {d}");
        }
    }

    let mut s_divisors: Vec<i64> = vec![
        3,
        5,
        6,
        7,
        9,
        10,
        11,
        12,
        13,
        17,
        97,
        100,
        1000,
        1_000_003,
        (1i64 << 31) - 1,
        (1i64 << 32) + 1,
        (1i64 << 62) + 1,
        i64::MAX - 1,
        i64::MAX,
    ];
    for d in 3i64..=256 {
        if !(d as u64).is_power_of_two() {
            s_divisors.push(d);
        }
    }

    for &d in &s_divisors {
        let dividends = [
            i64::MIN,
            i64::MIN + 1,
            i64::MIN + 2,
            -1_000_004,
            -1_000_003,
            -1_000_002,
            -d.saturating_mul(2).saturating_sub(1),
            -d.saturating_mul(2),
            -d.saturating_mul(2).saturating_add(1),
            -d.saturating_sub(1),
            -d,
            -d.saturating_add(1),
            -98,
            -97,
            -96,
            -2,
            -1,
            0,
            1,
            2,
            96,
            97,
            98,
            d.saturating_sub(1),
            d,
            d.saturating_add(1),
            d.saturating_mul(2).saturating_sub(1),
            d.saturating_mul(2),
            d.saturating_mul(2).saturating_add(1),
            1_000_002,
            1_000_003,
            1_000_004,
            i64::MAX - 2,
            i64::MAX - 1,
            i64::MAX,
        ];
        for x in dividends {
            let (q, r) = eval_signed(x, d);
            assert_eq!(q, x / d, "signed div mismatch for {x} / {d}");
            assert_eq!(r, x % d, "signed mod mismatch for {x} % {d}");
        }
    }
}

#[test]
fn diff_phase7b_const_div_mod_strength_reduction_and_traps() {
    assert_direct_matches_rust(
        "phase7b_const_div_mod",
        r#"
pro[] check_signed(x: i64): i64 = {
    .echo(x / 2);
    .echo(x % 2);
    .echo(x / 4);
    .echo(x % 4);
    .echo(x / 3);
    .echo(x % 3);
    .echo(x / 7);
    .echo(x % 7);
    .echo(x / 10);
    .echo(x % 10);
    .echo(x / 97);
    .echo(x % 97);
    .echo(x / 1000003);
    .echo(x % 1000003);
    .echo(x / 4611686018427387904);
    .echo(x % 4611686018427387904);
    .echo(x / -3);
    .echo(x % -3);
    .echo(x / -7);
    .echo(x % -7);
    return x % 97;
};

pro[] check_unsigned(x: u64): u64 = {
    .echo(x / 2);
    .echo(x % 2);
    .echo(x / 8);
    .echo(x % 8);
    .echo(x / 3);
    .echo(x % 3);
    .echo(x / 7);
    .echo(x % 7);
    .echo(x / 10);
    .echo(x % 10);
    .echo(x / 97);
    .echo(x % 97);
    .echo(x / 1000003);
    .echo(x % 1000003);
    .echo(x / 9223372036854775808);
    .echo(x % 9223372036854775808);
    .echo(x / 9223372036854775809);
    .echo(x % 9223372036854775809);
    return x % 97;
};

pro[] main(): int = {
    var min_i64: i64 = -9223372036854775807 - 1;
    var max_i64: i64 = 9223372036854775807;
    var s_cases: vec[i64] = {
        min_i64,
        min_i64 + 1,
        -1000004,
        -1000003,
        -1000002,
        -98,
        -97,
        -96,
        -7,
        -3,
        -2,
        -1,
        0,
        1,
        2,
        3,
        7,
        96,
        97,
        98,
        1000002,
        1000003,
        1000004,
        max_i64 - 1,
        max_i64
    };
    var i: int = 0;
    loop(i < .len(s_cases)) {
        .echo(check_signed(s_cases[i]));
        i = i + 1;
    };

    var max_u64: u64 = 18446744073709551615;
    var u_cases: vec[u64] = {
        0,
        1,
        2,
        3,
        7,
        96,
        97,
        98,
        1000002,
        1000003,
        1000004,
        9223372036854775807,
        9223372036854775808,
        9223372036854775809,
        max_u64 - 1,
        max_u64
    };
    var j: int = 0;
    loop(j < .len(u_cases)) {
        .echo(check_unsigned(u_cases[j]));
        j = j + 1;
    };
    return 0;
};
"#,
    );

    // Verify i64::MIN / -1 and constant x / 0 still trap in DirectDev.
    let trap_cases = [
        (
            "phase7b_trap_min_div_neg1",
            "fun[] div_neg1(x: i64): i64 = { return x / -1; }; pro[] main(): int = { var m: i64 = -9223372036854775807 - 1; .echo(div_neg1(m)); return 0; };\n",
        ),
        (
            "phase7b_trap_const_div_zero",
            "fun[] div_zero(x: i64): i64 = { return x / 0; }; pro[] main(): int = { .echo(div_zero(42)); return 0; };\n",
        ),
        (
            "phase7b_trap_u64_div_zero",
            "fun[] udiv_zero(x: u64): u64 = { return x / 0; }; pro[] main(): int = { .echo(udiv_zero(42)); return 0; };\n",
        ),
    ];
    for (name, source) in trap_cases {
        let src_fixture = fol_testkit::TempFixture::new(&format!("{name}_src"));
        fs::create_dir_all(src_fixture.path()).expect("src dir");
        let entry = src_fixture.path().join("main.fol");
        fs::write(&entry, source).expect("write");
        let workspace = lowered_workspace_from_entry_path(&entry);
        let session = BackendSession::new(workspace);
        let out_fixture = fol_testkit::TempFixture::new(&format!("{name}_out"));
        let cfg = BackendConfig {
            target: BackendTarget::DirectDev,
            build_profile: BackendBuildProfile::Release,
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
    }
}

#[test]
fn diff_phase7b_self_tail_call_elimination() {
    let source = r#"
fun[] gcd(a: int, b: int): int = {
    if (b == 0) {
        return a;
    };
    return gcd(b, a % b);
};

fun[] swap_countdown(n: int, x: int, y: int): int = {
    if (n <= 0) {
        return x * 10 + y;
    };
    return swap_countdown(n - 1, y, x);
};

fun[] sum_tail(n: int, acc: int): int = {
    if (n <= 0) {
        return acc;
    };
    return sum_tail(n - 1, acc + n);
};

pro[] main(): int = {
    .echo(gcd(1071, 462));
    .echo(gcd(987654321, 123456789));
    .echo(swap_countdown(5, 3, 7));
    .echo(swap_countdown(6, 3, 7));
    .echo(sum_tail(200000, 0));
    return 0;
};
"#;
    let fixture = fol_testkit::TempFixture::new("phase7b_tco_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(&main_path, source).unwrap();
    let workspace = lowered_workspace_from_entry_path(&main_path);

    // Verify self-calls in `gcd`, `swap_countdown`, and `sum_tail` were eliminated in IR.
    let session = BackendSession::new(workspace.clone());
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Release,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let mut plan = super::check_direct_eligibility(&session, &cfg).expect("eligible");
    let mut opt_ws = workspace.clone();
    super::opt::optimize_direct_workspace(&mut opt_ws, &mut plan, BackendBuildProfile::Release);
    for fname in ["gcd", "swap_countdown", "sum_tail"] {
        let routine = opt_ws
            .entry_package()
            .routine_decls
            .values()
            .find(|r| r.name == fname)
            .unwrap_or_else(|| panic!("missing routine '{fname}'"));
        let has_self_call = routine.blocks.iter().any(|b| {
            b.instructions.iter().any(|&iid| {
                routine.instructions.get(iid).is_some_and(|i| {
                    matches!(i.kind, fol_lower::LoweredInstrKind::Call { callee, .. } if callee == routine.id)
                })
            })
        });
        assert!(
            !has_self_call,
            "self-tail-call in '{fname}' should be eliminated into a loop"
        );
    }

    assert_direct_matches_rust("phase7b_tco", source);
}

#[test]
fn diff_phase7b_hoisted_vec_ptr_and_sib_indexing() {
    let source = r#"
fun[] sum_i64(xs[bor]: vec[int]): int = {
    var total: int = 0;
    var i: int = 0;
    var n: int = .len(xs);
    loop(i < n) {
        total = total + xs[i];
        i = i + 1;
    };
    return total;
};

fun[] sum_u8(xs[bor]: vec[u8]): int = {
    var total: int = 0;
    var i: int = 0;
    var n: int = .len(xs);
    loop(i < n) {
        var v: int = .widen(xs[i]);
        total = total + v;
        i = i + 1;
    };
    return total;
};

fun[] sum_i32(xs[bor]: vec[i32]): int = {
    var total: int = 0;
    var i: int = 0;
    var n: int = .len(xs);
    loop(i < n) {
        var v: int = .widen(xs[i]);
        total = total + v;
        i = i + 1;
    };
    return total;
};

pro[] double_in_place(xs[bor, mut]: vec[int]): int = {
    var i: int = 0;
    var n: int = .len(xs);
    loop(i < n) {
        xs[i] = xs[i] * 2;
        i = i + 1;
    };
    return sum_i64(xs);
};

pro[] main(): int = {
    var[mut] v64: vec[int] = {1, 2, 3, 4};
    v64.push(10);
    v64.push(20);
    v64.push(30);
    v64.push(40);
    var rep_sum: int = 0;
    var rep: int = 0;
    loop(rep < 3) {
        rep_sum = rep_sum + sum_i64([bor]v64);
        rep = rep + 1;
    };
    .echo(rep_sum);
    .echo(double_in_place([bor, mut]v64));

    var[mut] v8: vec[u8] = {1, 2, 200, 250};
    v8.push(5);
    .echo(sum_u8([bor]v8));

    var[mut] v32: vec[i32] = {-10, 20, -30, 40, 100000};
    v32.push(-50000);
    .echo(sum_i32([bor]v32));

    var empty: vec[int] = {};
    .echo(sum_i64([bor]empty));
    return 0;
};
"#;
    let fixture = fol_testkit::TempFixture::new("phase7b_hoist_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(&main_path, source).unwrap();
    let workspace = lowered_workspace_from_entry_path(&main_path);

    let session = BackendSession::new(workspace.clone());
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Release,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let mut plan = super::check_direct_eligibility(&session, &cfg).expect("eligible");
    let mut opt_ws = workspace.clone();
    let hints =
        super::opt::optimize_direct_workspace(&mut opt_ws, &mut plan, BackendBuildProfile::Release);
    let target_r = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "sum_i64" && plan.reachable_routines.contains(&r.id))
        .unwrap_or_else(|| {
            opt_ws
                .entry_package()
                .routine_decls
                .values()
                .find(|r| r.name == "main")
                .expect("main")
        });
    let target_hints = hints
        .routines
        .get(&target_r.id)
        .unwrap_or_else(|| panic!("{} should record hoisted loop pointer hint", target_r.name));
    assert!(
        !target_hints.hoisted_ptrs.is_empty(),
        "expected hoisted vec.ptr hint in {}",
        target_r.name
    );

    let mut ctx = super::x86_64::ModuleContext::new(&opt_ws, &plan, true);
    let frame = ctx.layout.frame_layout(target_r).expect("frame");
    let regalloc = super::regalloc::allocate_routine_registers(
        &mut ctx,
        target_r,
        &frame,
        frame.abi.has_sret,
        &std::collections::HashSet::new(),
        Some(target_hints),
    )
    .expect("regalloc");
    assert!(
        !regalloc.hoisted_ptr_regs.is_empty(),
        "{} hoisted vec.ptr should receive a callee-saved register",
        target_r.name
    );

    assert_direct_matches_rust("phase7b_hoist_vec_ptr", source);
}

#[test]
fn diff_phase7b_hoist_does_not_alias_cloned_vec_local() {
    assert_direct_matches_rust(
        "phase7b_cloned_vec_loop",
        r#"
pro[] main(): int = {
    var xs: vec[int] = {10, 20, 30, 40};
    var i: int = 0;
    var n: int = .len(xs);
    var copy_sum: int = 0;
    var orig_sum: int = 0;
    loop(i < n) {
        var[mut] copy: vec[int] = xs;
        copy[i] = 99;
        copy_sum = copy_sum + copy[i];
        orig_sum = orig_sum + xs[i];
        i = i + 1;
    };
    .echo(copy_sum);
    .echo(orig_sum);
    .echo(xs[0]);
    .echo(xs[1]);
    .echo(xs[2]);
    .echo(xs[3]);
    return 0;
};
"#,
    );
}

#[test]
fn phase7b_tco_rejects_conditionally_initialized_local() {
    use fol_lower::{
        LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate,
        LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId,
        LoweredOperand, LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine,
        LoweredRoutineId, LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType,
        LoweredTypeTable, LoweredWorkspace,
    };
    use fol_resolver::{PackageIdentity, PackageSourceKind};
    use fol_types::IntWidth;
    use std::collections::BTreeMap;

    let mut types = LoweredTypeTable::new();
    let i64_ty = types.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let bool_ty = types.intern_builtin(LoweredBuiltinType::Bool);
    let rec_sig = types.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![i64_ty],
        return_type: Some(i64_ty),
        error_type: None,
    }));
    let main_sig = types.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![],
        return_type: Some(i64_ty),
        error_type: None,
    }));

    // rec(n): if n > 0 { acc = 777; return rec(n - 1); } else { return acc; }
    // `acc` is uninitialized on the base path, so rec(1) must return 0 (never 777).
    let mut rec = LoweredRoutine::new(LoweredRoutineId(1), "rec", LoweredBlockId(0));
    rec.signature = Some(rec_sig);
    let p_n = rec.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(i64_ty),
        name: Some("n".to_string()),
    });
    rec.params.push(p_n);
    let l_acc = rec.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(i64_ty),
        name: Some("acc".to_string()),
    });
    let l_zero = rec.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(i64_ty),
        name: None,
    });
    let l_cond = rec.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(bool_ty),
        name: None,
    });
    let l_one = rec.locals.push(LoweredLocal {
        id: LoweredLocalId(4),
        type_id: Some(i64_ty),
        name: None,
    });
    let l_next = rec.locals.push(LoweredLocal {
        id: LoweredLocalId(5),
        type_id: Some(i64_ty),
        name: None,
    });
    let l_call = rec.locals.push(LoweredLocal {
        id: LoweredLocalId(6),
        type_id: Some(i64_ty),
        name: None,
    });

    let i0 = rec.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(l_zero),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(0)),
    });
    let i1 = rec.instructions.push(LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(l_cond),
        kind: LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Gt,
            left: p_n,
            right: l_zero,
        },
    });
    let i2 = rec.instructions.push(LoweredInstr {
        id: LoweredInstrId(2),
        result: Some(l_acc),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(777)),
    });
    let i3 = rec.instructions.push(LoweredInstr {
        id: LoweredInstrId(3),
        result: Some(l_one),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(1)),
    });
    let i4 = rec.instructions.push(LoweredInstr {
        id: LoweredInstrId(4),
        result: Some(l_next),
        kind: LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Sub,
            left: p_n,
            right: l_one,
        },
    });
    let i5 = rec.instructions.push(LoweredInstr {
        id: LoweredInstrId(5),
        result: Some(l_call),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(1),
            args: vec![l_next],
            error_type: None,
        },
    });
    rec.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![i0, i1],
        terminator: Some(LoweredTerminator::Branch {
            condition: l_cond,
            then_block: LoweredBlockId(1),
            else_block: LoweredBlockId(2),
        }),
    });
    rec.blocks.push(LoweredBlock {
        id: LoweredBlockId(1),
        instructions: vec![i2, i3, i4, i5],
        terminator: Some(LoweredTerminator::Return {
            value: Some(l_call),
        }),
    });
    rec.blocks.push(LoweredBlock {
        id: LoweredBlockId(2),
        instructions: Vec::new(),
        terminator: Some(LoweredTerminator::Return { value: Some(l_acc) }),
    });

    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.signature = Some(main_sig);
    let m_one = main.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(i64_ty),
        name: None,
    });
    let m_res = main.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(i64_ty),
        name: None,
    });
    let mi0 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(m_one),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(1)),
    });
    let mi1 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(m_res),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(1),
            args: vec![m_one],
            error_type: None,
        },
    });
    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![mi0, mi1],
        terminator: Some(LoweredTerminator::Return { value: Some(m_res) }),
    });

    let pkg_id = PackageIdentity {
        source_kind: PackageSourceKind::Entry,
        canonical_root: "/phase7b_tco_uninit".to_string(),
        display_name: "app".to_string(),
    };
    let mut pkg = LoweredPackage::new(LoweredPackageId(0), pkg_id.clone());
    pkg.routine_decls.insert(LoweredRoutineId(0), main);
    pkg.routine_decls.insert(LoweredRoutineId(1), rec);
    let mut pkgs = BTreeMap::new();
    pkgs.insert(pkg_id.clone(), pkg);
    let ws = LoweredWorkspace::new(
        pkg_id.clone(),
        pkgs,
        vec![LoweredEntryCandidate {
            package_identity: pkg_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        types,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(i64_ty),
    );

    for profile in [BackendBuildProfile::Debug, BackendBuildProfile::Release] {
        let out = compile_direct_with_profile("phase7b_tco_uninit", &ws, profile, &[]);
        assert_eq!(
            out.0,
            Some(0),
            "conditionally-initialized local must not leak across tail recursion under {profile:?}"
        );
    }
}

#[test]
fn phase7b_overwritten_header_bound_does_not_elide_bounds_check() {
    use fol_lower::{
        LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate,
        LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLinearKind, LoweredLocal,
        LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId, LoweredRecoverableAbi,
        LoweredRoutine, LoweredRoutineId, LoweredRoutineType, LoweredSourceMap, LoweredTerminator,
        LoweredType, LoweredTypeTable, LoweredWorkspace,
    };
    use fol_resolver::{PackageIdentity, PackageSourceKind};
    use fol_types::IntWidth;
    use std::collections::BTreeMap;

    let mut types = LoweredTypeTable::new();
    let i64_ty = types.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let bool_ty = types.intern_builtin(LoweredBuiltinType::Bool);
    let vec_ty = types.intern(LoweredType::Vector {
        element_type: i64_ty,
    });
    let main_sig = types.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![],
        return_type: Some(i64_ty),
        error_type: None,
    }));

    // bb0: xs = [10, 20]; i = 0; big = 99999; one = 1; acc = 0; jump bb1
    // bb1 (header): b = .len(xs); StoreLocal(b, big); cond = i < b; branch(cond, bb2, bb3)
    // bb2 (body): elem = xs[i]; acc = acc + elem; i = i + 1; jump bb1
    // bb3 (exit): return acc
    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.signature = Some(main_sig);
    let l_c10 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(i64_ty),
        name: None,
    });
    let l_c20 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(i64_ty),
        name: None,
    });
    let l_xs = main.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(vec_ty),
        name: Some("xs".to_string()),
    });
    let l_i = main.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(i64_ty),
        name: Some("i".to_string()),
    });
    let l_big = main.locals.push(LoweredLocal {
        id: LoweredLocalId(4),
        type_id: Some(i64_ty),
        name: Some("big".to_string()),
    });
    let l_one = main.locals.push(LoweredLocal {
        id: LoweredLocalId(5),
        type_id: Some(i64_ty),
        name: None,
    });
    let l_acc = main.locals.push(LoweredLocal {
        id: LoweredLocalId(6),
        type_id: Some(i64_ty),
        name: Some("acc".to_string()),
    });
    let l_b = main.locals.push(LoweredLocal {
        id: LoweredLocalId(7),
        type_id: Some(i64_ty),
        name: Some("b".to_string()),
    });
    let l_cond = main.locals.push(LoweredLocal {
        id: LoweredLocalId(8),
        type_id: Some(bool_ty),
        name: None,
    });
    let l_elem = main.locals.push(LoweredLocal {
        id: LoweredLocalId(9),
        type_id: Some(i64_ty),
        name: None,
    });

    let i0 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(l_c10),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(10)),
    });
    let i1 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(l_c20),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(20)),
    });
    let i2 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(2),
        result: Some(l_xs),
        kind: LoweredInstrKind::ConstructLinear {
            kind: LoweredLinearKind::Vector,
            type_id: vec_ty,
            elements: vec![l_c10, l_c20],
        },
    });
    let i3 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(3),
        result: Some(l_i),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(0)),
    });
    let i4 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(4),
        result: Some(l_big),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(99999)),
    });
    let i5 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(5),
        result: Some(l_one),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(1)),
    });
    let i6 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(6),
        result: Some(l_acc),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(0)),
    });
    let i7 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(7),
        result: Some(l_b),
        kind: LoweredInstrKind::LengthOf { operand: l_xs },
    });
    let i8 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(8),
        result: None,
        kind: LoweredInstrKind::StoreLocal {
            local: l_b,
            value: l_big,
        },
    });
    let i9 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(9),
        result: Some(l_cond),
        kind: LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Lt,
            left: l_i,
            right: l_b,
        },
    });
    let i10 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(10),
        result: Some(l_elem),
        kind: LoweredInstrKind::IndexAccess {
            container: l_xs,
            index: l_i,
        },
    });
    let i11 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(11),
        result: Some(l_acc),
        kind: LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Add,
            left: l_acc,
            right: l_elem,
        },
    });
    let i12 = main.instructions.push(LoweredInstr {
        id: LoweredInstrId(12),
        result: Some(l_i),
        kind: LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Add,
            left: l_i,
            right: l_one,
        },
    });

    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![i0, i1, i2, i3, i4, i5, i6],
        terminator: Some(LoweredTerminator::Jump {
            target: LoweredBlockId(1),
        }),
    });
    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(1),
        instructions: vec![i7, i8, i9],
        terminator: Some(LoweredTerminator::Branch {
            condition: l_cond,
            then_block: LoweredBlockId(2),
            else_block: LoweredBlockId(3),
        }),
    });
    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(2),
        instructions: vec![i10, i11, i12],
        terminator: Some(LoweredTerminator::Jump {
            target: LoweredBlockId(1),
        }),
    });
    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(3),
        instructions: Vec::new(),
        terminator: Some(LoweredTerminator::Return { value: Some(l_acc) }),
    });

    let pkg_id = PackageIdentity {
        source_kind: PackageSourceKind::Entry,
        canonical_root: "/phase7b_overwritten_bound".to_string(),
        display_name: "app".to_string(),
    };
    let mut pkg = LoweredPackage::new(LoweredPackageId(0), pkg_id.clone());
    pkg.routine_decls.insert(LoweredRoutineId(0), main);
    let mut pkgs = BTreeMap::new();
    pkgs.insert(pkg_id.clone(), pkg);
    let ws = LoweredWorkspace::new(
        pkg_id.clone(),
        pkgs,
        vec![LoweredEntryCandidate {
            package_identity: pkg_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        types,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(i64_ty),
    );

    // Verify IR pass does NOT mark IndexAccess as proven_safe.
    let session = BackendSession::new(ws.clone());
    let cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Release,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let mut plan = super::check_direct_eligibility(&session, &cfg).expect("eligible");
    let mut opt_ws = ws.clone();
    super::opt::optimize_direct_workspace(&mut opt_ws, &mut plan, BackendBuildProfile::Release);
    let opt_main = opt_ws
        .entry_package()
        .routine_decls
        .get(&LoweredRoutineId(0))
        .expect("main");
    let proven_idx = opt_main.instructions.iter().any(|instr| {
        matches!(instr.kind, LoweredInstrKind::IndexAccess { .. })
            && opt_main.proven_safe_instrs.contains(&instr.id)
    });
    assert!(
        !proven_idx,
        "overwritten bound_local must not allow IndexAccess bounds check elision"
    );

    let (code, _, stderr) = compile_direct_with_profile(
        "phase7b_overwritten_bound",
        &ws,
        BackendBuildProfile::Release,
        &[],
    );
    assert_eq!(
        code,
        Some(101),
        "expected bounds trap exit 101, stderr={stderr}"
    );
    assert!(
        stderr.contains("fol runtime fault:"),
        "expected runtime fault message, stderr={stderr}"
    );
}

#[test]
fn diff_phase5d2_str_bytes_chars_utf8_ct_and_parse_flt_strict() {
    assert_direct_matches_rust(
        "diff_p5d2_str_bytes_flt",
        r#"
pro[] main(): int = {
    var text: str = "a\u{00E9}\u{1F600}z";
    .echo(.str_char_index(text, 0));
    .echo(.str_char_index(text, 1));
    .echo(.str_char_index(text, 2));
    .echo(.str_char_index(text, 3));
    .echo(.str_char_index(text, 4));
    .echo(.str_char_index(text, 99));

    var bytes: vec[u8] = .str_bytes(text);
    .echo(.len(bytes));
    .echo(.bytes_valid_utf8(bytes));
    .echo(.utf8_prefix_len(bytes));
    var rebuilt_bytes: str = .str_from_bytes(bytes);
    .echo(rebuilt_bytes == text);

    var[mut] bad: vec[u8] = { 65, 66, 226, 130 };
    .echo(.bytes_valid_utf8(bad));
    .echo(.utf8_prefix_len(bad));

    var chars: vec[chr] = .str_chars(text);
    .echo(.len(chars));
    var rebuilt_chars: str = .str_from_chars(chars);
    .echo(rebuilt_chars == text);

    .echo(.bytes_equal_ct("secret-token", "secret-token"));
    .echo(.bytes_equal_ct("secret-token", "secret-tokeN"));
    .echo(.bytes_equal_ct("short", "longer"));
    .echo(.bytes_equal_ct("", ""));

    var f1: flt = .parse_flt_strict("3.25");
    var f2: flt = .parse_flt_strict("-1.5e2");
    var f3: flt = .parse_flt_strict("not-a-float");
    var f4: flt = .parse_flt_strict("inf");
    var f5: flt = .parse_flt_strict("NaN");
    .echo(f1);
    .echo(f2);
    .echo(.is_nan(f3));
    .echo(.is_nan(f4));
    .echo(.is_nan(f5));
    return 0;
};
"#,
    );
}

#[test]
fn diff_phase5d2_filesystem_roundtrip() {
    let dir_fixture = fol_testkit::TempFixture::new("diff_p5d2_fs_sandbox");
    fs::create_dir_all(dir_fixture.path()).expect("sandbox dir");
    let base = dir_fixture.path().to_string_lossy().into_owned();
    assert_direct_matches_rust_with_args(
        "diff_p5d2_fs_roundtrip",
        r#"
pro[] main(): int = {
    var base: str = .arg_at(0);
    var work: str = base + "/sub/nested";
    var f1: str = work + "/alpha.txt";
    var f2: str = work + "/beta.txt";
    var f3: str = work + "/gamma.txt";
    var fb: str = work + "/raw.bin";
    var missing: str = work + "/does_not_exist.txt";

    .echo(.len(.temp_dir()) > 0);
    .echo(.len(.current_dir()) > 0);
    .echo(.len(.home_dir()) >= 0);

    .echo(.make_dir(work));
    .echo(.file_exists(work));
    .echo(.is_dir(work));
    .echo(.is_file(work));

    .echo(.write_file(f1, "hello"));
    .echo(.append_file(f1, " world"));
    .echo(.file_exists(f1));
    .echo(.is_file(f1));
    .echo(.is_dir(f1));
    .echo(.file_size(f1));
    .echo(.file_mtime(f1) > 0);
    .echo(.read_file(f1));
    .echo(.read_file(missing));
    .echo(.file_size(missing));
    .echo(.file_mtime(missing));

    .echo(.copy_file(f1, f2));
    .echo(.read_file(f2));
    .echo(.rename_file(f2, f3));
    .echo(.file_exists(f2));
    .echo(.file_exists(f3));
    .echo(.read_file(f3));

    var raw: vec[u8] = { 0, 1, 2, 127, 255 };
    .echo(.write_bytes(fb, raw));
    var got: vec[u8] = .read_bytes(fb);
    .echo(.len(got));
    .echo(got[0]);
    .echo(got[4]);
    var empty_b: vec[u8] = .read_bytes(missing);
    .echo(.len(empty_b));

    .echo(.remove_file(f1));
    .echo(.remove_file(f3));
    .echo(.remove_file(fb));
    .echo(.file_exists(f1));
    return 0;
};
"#,
        &[base.as_str()],
    );
}

#[test]
fn diff_phase5d2_env_process_threads_and_random() {
    assert_direct_matches_rust(
        "diff_p5d2_env_proc_rand",
        r#"
pro[] main(): int = {
    .echo(.set_env_var("FOL_P5D2_TEST_KEY", "val_42"));
    .echo(.env_var("FOL_P5D2_TEST_KEY"));
    .echo(.unset_env_var("FOL_P5D2_TEST_KEY"));
    .echo(.env_var("FOL_P5D2_TEST_KEY"));

    .echo(.cpu_count() >= 1);
    .echo(.thread_id() > 0);
    .echo(.thread_yield());
    .echo(.sleep_ns(1000));

    var r_int: int = .random_int(10, 20);
    .echo(r_int >= 10 and r_int < 20);
    var r_flt: flt = .random_flt();
    .echo(r_flt >= 0.0 and r_flt < 1.0);
    var r_bytes: vec[u8] = .random_bytes(16);
    .echo(.len(r_bytes));

    .echo(.shell("true"));
    .echo(.shell("false"));
    .echo(.shell_out("printf fol_shell_ok"));

    var argv: vec[str] = { "-c", "exit 7" };
    .echo(.run_status("/bin/sh", argv));
    return 0;
};
"#,
    );
}

#[test]
fn diff_phase5d2_std_hash_and_codec_fast_paths() {
    let source = r#"
use std: pkg = {"std"};

pro[] main(): int = {
    var empty: str = "";
    var msg: str = "The quick brown fox jumps over the lazy dog";
    var utf8: str = "caf\u{00E9}";
    var msg_bytes: vec[u8] = .str_bytes(msg);

    .echo(std::hash::fnv1a(empty));
    .echo(std::hash::fnv1a(msg));
    .echo(std::hash::sha256_hex(empty));
    .echo(std::hash::sha256_hex(msg));
    .echo(std::hash::sha256_bytes_hex([bor]msg_bytes));

    .echo(std::codec::crc32(empty));
    .echo(std::codec::crc32(msg));
    .echo(std::codec::crc32_hex(empty));
    .echo(std::codec::crc32_hex(msg));

    var hx: str = std::codec::hex_encode(utf8);
    .echo(hx);
    .echo(std::codec::hex_decode(hx));
    .echo(std::codec::hex_encode(empty));
    .echo(std::codec::hex_decode("zz"));

    var b64: str = std::codec::base64_encode(msg);
    .echo(b64);
    .echo(std::codec::base64_decode(b64));
    .echo(std::codec::base64_encode(utf8));
    .echo(std::codec::base64_decode(std::codec::base64_encode(utf8)));
    return 0;
};
"#;
    let src_fixture = fol_testkit::TempFixture::new("diff_p5d2_std_fast_src");
    fs::create_dir_all(src_fixture.path()).expect("src dir");
    let entry = src_fixture.path().join("main.fol");
    fs::write(&entry, source).expect("write fol source");

    let (direct_out, rust_out) =
        compile_direct_and_rust_with_std("diff_p5d2_std_fast", &entry, &[]);
    assert_eq!(
        direct_out, rust_out,
        "std hash/codec fast-path parity mismatch:\n  DirectDev = {direct_out:?}\n  Rust      = {rust_out:?}"
    );
    assert_eq!(direct_out.0, Some(0));

    // Also verify Release profile keeps fast-path intercepts intact (not inlined away) and matches.
    let std_root = fol_package::bundled_std_root();
    let pkg_store = std_root
        .parent()
        .expect("std parent dir")
        .to_string_lossy()
        .into_owned();
    let std_str = std_root.to_string_lossy().into_owned();
    let pkg_cfg = fol_package::PackageConfig {
        std_root: Some(std_str.clone()),
        package_store_root: Some(pkg_store.clone()),
        ..fol_package::PackageConfig::default()
    };
    let res_cfg = fol_resolver::ResolverConfig {
        std_root: Some(std_str),
        package_store_root: Some(pkg_store),
        ..fol_resolver::ResolverConfig::default()
    };
    let ws = lowered_workspace_from_entry_path_with_config(&entry, pkg_cfg, res_cfg);
    let session = BackendSession::new(ws.clone());
    let rel_cfg = BackendConfig {
        target: BackendTarget::DirectDev,
        build_profile: BackendBuildProfile::Release,
        mode: BackendMode::BuildArtifact,
        ..BackendConfig::default()
    };
    let plan = super::check_direct_eligibility(&session, &rel_cfg).expect("eligible");
    assert!(plan.needs_runtime_archive);
    let reachable_names: std::collections::BTreeSet<&str> = ws
        .packages()
        .flat_map(|pkg| pkg.routine_decls.iter())
        .filter(|(rid, _)| plan.reachable_routines.contains(rid))
        .map(|(_, r)| r.name.as_str())
        .collect();
    assert!(!reachable_names.contains("hex_encode_inner"));
    assert!(!reachable_names.contains("crc32_inner"));

    let rel_out = compile_direct_with_profile(
        "diff_p5d2_std_fast_release",
        &ws,
        BackendBuildProfile::Release,
        &[],
    );
    assert_eq!(rel_out, rust_out);
}

#[test]
fn diff_phase5e2_relation_values_globals_each_eq_and_clone_drop() {
    assert_direct_matches_rust(
        "diff_p5e2_rel_basics",
        r#"
con BASE_NUMS: rel[int] = { 30, 10, 20, 10 };
con BASE_PAIRS: rel[str, int] = {
    { "bob", 2 },
    { "ann", 1 },
    { "bob", 2 },
    { "cid", 3 },
};

fun[] count_copy(r: rel[int]): int = {
    return r.len();
};

pro[] main(): int = {
    var[mut] a: rel[int] = BASE_NUMS;
    a.add(40);
    a.remove(20);
    .echo(BASE_NUMS.len());
    .echo(a.len());
    .echo(.len(a));
    .echo(BASE_NUMS.has(20));
    .echo(a.has(20));
    .echo(a.has(40));
    .echo(count_copy(a));

    var[mut] b: rel[int] = { 10, 30, 40 };
    .echo(a.len() == b.len());
    .echo(b.has(10) and b.has(30) and b.has(40));
    b.add(50);
    .echo(a.has(50));
    .echo(b.has(50));
    .echo(a.len());
    .echo(b.len());

    loop (v in a) {
        .echo(v);
    };

    var[mut] pairs: rel[str, int] = BASE_PAIRS;
    pairs.add("dan", 4);
    pairs.remove("bob", 2);
    .echo(BASE_PAIRS.len());
    .echo(pairs.len());
    loop (row in pairs) {
        .echo(row.c0);
        .echo(row.c1);
    };

    var[mut] edges: rel[int, int] = { { 1, 2 }, { 2, 3 } };
    edges.add(3, 4);
    .echo(edges.len());
    .echo(edges.has(3, 4));
    edges.remove(1, 2);
    .echo(edges.len());
    return 0;
};
"#,
    );
}

#[test]
fn diff_phase5e2_stratified_recursive_cyclic_negation_and_repeated_vars() {
    assert_direct_matches_rust(
        "diff_p5e2_recursive_and_negation",
        r#"
con edge: rel[str, str] = {
    { "a", "b" },
    { "b", "c" },
    { "c", "a" },
    { "c", "d" },
    { "d", "d" },
    { "e", "f" },
};

con node: rel[str] = { "a", "b", "c", "d", "e", "f", "z" };

log reach(x, y: str) = {
    edge(x, y);
    exi m: str, edge(x, m) and reach(m, y);
};

log self_loop(x: str) = {
    edge(x, x);
};

log in_cycle(x: str) = {
    reach(x, x);
};

log isolated(x: str) = {
    node(x) and not edge(x, _) and not edge(_, x);
};

log even_hop(x, y: str) = {
    exi m: str, edge(x, m) and odd_hop(m, y);
};

log odd_hop(x, y: str) = {
    edge(x, y);
    exi m: str, edge(x, m) and even_hop(m, y);
};

pro[] main(): int = {
    .echo(reach("a", "d"));
    .echo(reach("d", "a"));
    .echo(reach("a", "a"));
    .echo(self_loop("d"));
    .echo(self_loop("a"));

    var from_a: set[str] = reach("a", _);
    .echo(.len(from_a));
    .echo(from_a);

    var cyc: set[str] = in_cycle(_);
    .echo(cyc);

    var iso: set[str] = isolated(_);
    .echo(iso);

    var all_reach1: rel[str, str] = reach(_, _);
    var all_reach2: rel[str, str] = reach(_, _);
    .echo(all_reach1.len());
    .echo(all_reach2.len());
    loop (row in all_reach1) {
        .echo(row.c0);
        .echo(row.c1);
        .echo(all_reach2.has(row.c0, row.c1));
    };

    var evens: set[str] = even_hop("a", _);
    var odds: set[str] = odd_hop("a", _);
    .echo(evens);
    .echo(odds);
    return 0;
};
"#,
    );
}

#[test]
fn diff_phase5e2_clause_arithmetic_and_overflow_skipping() {
    assert_direct_matches_rust(
        "diff_p5e2_clause_arith",
        r#"
con nums: rel[int] = { -7, -1, 0, 2, 5, 9223372036854775807, -9223372036854775808 };

log sums(a, b, s: int) = {
    nums(a) and nums(b) and s == a + b;
};

log diffs(a, b, d: int) = {
    nums(a) and nums(b) and d == a - b;
};

log prods(a, b, p: int) = {
    nums(a) and nums(b) and p == a * b;
};

log quots(a, b, q: int) = {
    nums(a) and nums(b) and q == a / b;
};

log rems(a, b, r: int) = {
    nums(a) and nums(b) and r == a % b;
};

log negs(a, n: int) = {
    nums(a) and n == -a;
};

pro[] main(): int = {
    var s_all: rel[int, int, int] = sums(_, _, _);
    var d_all: rel[int, int, int] = diffs(_, _, _);
    var p_all: rel[int, int, int] = prods(_, _, _);
    var q_all: rel[int, int, int] = quots(_, _, _);
    var r_all: rel[int, int, int] = rems(_, _, _);
    var n_all: rel[int, int] = negs(_, _);

    .echo(s_all.len());
    .echo(d_all.len());
    .echo(p_all.len());
    .echo(q_all.len());
    .echo(r_all.len());
    .echo(n_all.len());

    .echo(quots(-9223372036854775808, -1, 0));
    .echo(rems(-9223372036854775808, -1, 0));
    .echo(rems(-7, 2, -1));
    .echo(negs(-9223372036854775808, 0));
    .echo(negs(-7, 7));

    var part: rel[int, int] = sums(2, _, _);
    .echo(part.len());
    loop (row in part) {
        .echo(row.c0);
        .echo(row.c1);
    };
    return 0;
};
"#,
    );
}

#[test]
fn diff_phase5e2_clause_calls_breaking_opt_and_release_inlining() {
    let source = r#"
fun[] bump(x: int): int = {
    return x + 1;
};

fun[] risky_div(n: int): int = {
    return 100 / (n - 2);
};

fun[] risky_mul(n: int): int = {
    return n * 4;
};

fun[] maybe_label(n: int): opt[str] = {
    if (n == 1) {
        return "one";
    };
    if (n == 3) {
        return "three";
    };
    return nil;
};

con xs: rel[int] = { 1, 2, 3, 4611686018427387904 };

log bumped(a, b: int) = {
    xs(a) and b == bump(a);
};

log divided(a, b: int) = {
    xs(a) and b == risky_div(a);
};

log scaled(a, b: int) = {
    xs(a) and b == risky_mul(a);
};

log labeled(a: int; s: str) = {
    xs(a) and s == maybe_label(a);
};

pro[] main(): int = {
    var b: rel[int, int] = bumped(_, _);
    var d: rel[int, int] = divided(_, _);
    var sc: rel[int, int] = scaled(_, _);
    var lb: rel[int, str] = labeled(_, _);
    .echo(b.len());
    .echo(d.len());
    .echo(sc.len());
    .echo(lb.len());
    loop (row in lb) {
        .echo(row.c0);
        .echo(row.c1);
    };
    .echo(divided(1, -100));
    .echo(divided(3, 100));
    .echo(scaled(3, 12));
    return 0;
};
"#;
    assert_direct_matches_rust("diff_p5e2_calls_debug", source);

    // Also verify Release profile keeps clause-called small functions alive after inlining.
    let fixture = fol_testkit::TempFixture::new("diff_p5e2_calls_rel_src");
    fs::create_dir_all(fixture.path()).expect("src dir");
    let entry = fixture.path().join("main.fol");
    fs::write(&entry, source).expect("write source");
    let ws = lowered_workspace_from_entry_path(&entry);
    let (_, rust_out) = compile_workspace_direct_and_rust("diff_p5e2_calls_cmp", ws.clone(), &[]);
    let rel_out = compile_direct_with_profile(
        "diff_p5e2_calls_release",
        &ws,
        BackendBuildProfile::Release,
        &[],
    );
    assert_eq!(rel_out, rust_out);
}

#[test]
fn diff_phase5e2_parameterized_instantiated_and_fixture_suite() {
    assert_direct_matches_rust(
        "diff_p5e2_param_and_instance",
        r#"
log reach(g: rel[int, int]; a, b: int) = {
    g(a, b);
    exi m: int, g(a, m) and reach(g, m, b);
};

log unreachable_pair(nodes: rel[int]; g: rel[int, int]; a, b: int) = {
    nodes(a) and nodes(b) and a != b and not reach(g, a, b);
};

pro[] main(): int = {
    var nodes: rel[int] = { 1, 2, 3, 4 };
    var[mut] g: rel[int, int] = { { 1, 2 }, { 2, 3 } };
    var miss1: rel[int, int] = unreachable_pair(nodes, g, _, _);
    .echo(miss1.len());
    .echo(unreachable_pair(nodes, g, 1, 4));
    .echo(unreachable_pair(nodes, g, 1, 3));

    g.add(3, 4);
    g.add(4, 1);
    var miss2: rel[int, int] = unreachable_pair(nodes, g, _, _);
    .echo(miss2.len());
    var r_from_1: set[int] = reach(g, 1, _);
    .echo(r_from_1);
    return 0;
};
"#,
    );

    assert_example_matches_rust("diff_p5e2_family_tree", "test/logic/accept/family_tree.fol");
    assert_example_matches_rust(
        "diff_p5e2_reachability",
        "test/logic/accept/reachability.fol",
    );
    assert_example_matches_rust("diff_p5e2_lonely", "test/logic/accept/lonely.fol");
    assert_example_matches_rust(
        "diff_p5e2_breaking_call",
        "test/logic/accept/breaking_call.fol",
    );
    assert_example_matches_rust("diff_p5e2_opt_call", "test/logic/accept/opt_call.fol");
    assert_example_matches_rust(
        "diff_p5e2_split_labels",
        "test/logic/accept/split_labels.fol",
    );

    // Cross-package logic imports with graph (facts + recursive log) and towns (facts only).
    let import_fixture = fol_testkit::TempFixture::new("diff_p5e2_imported_relations_src");
    let root = import_fixture.path();
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let src_dir = repo_root.join("test/logic/accept/imported_relations");
    fs::create_dir_all(root.join("graph")).unwrap();
    fs::create_dir_all(root.join("towns")).unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::copy(src_dir.join("graph/lib.fol"), root.join("graph/lib.fol")).unwrap();
    fs::copy(src_dir.join("towns/lib.fol"), root.join("towns/lib.fol")).unwrap();
    let entry = root.join("app/src/main.fol");
    fs::copy(src_dir.join("main.fol"), &entry).unwrap();
    let (direct_out, rust_out) =
        compile_direct_and_rust("diff_p5e2_imported_relations", &entry, &[]);
    assert_eq!(direct_out, rust_out);
    assert_eq!(direct_out.0, Some(0));

    assert_example_matches_rust(
        "diff_p5e2_proven_logic_showcase",
        "test/apps/showcases/proven_logic/src/main.fol",
    );
}

#[test]
fn diff_phase5e2_column_types_and_narrow_widths() {
    assert_direct_matches_rust(
        "diff_p5e2_col_types_widths",
        r#"
con flags: rel[bol, chr] = {
    { true, 'a' },
    { false, 'z' },
    { true, 'b' },
};

con bytes: rel[u8] = { 0, 10, 200, 255 };
con signed8: rel[i8] = { -128, -1, 0, 10, 127 };

log flag_true(c: chr) = {
    flags(true, c);
};

log byte_add(a, b, s: u8) = {
    bytes(a) and bytes(b) and s == a + b;
};

log byte_sub(a, b, d: u8) = {
    bytes(a) and bytes(b) and d == a - b;
};

log byte_mul(a, b, p: u8) = {
    bytes(a) and bytes(b) and p == a * b;
};

log s8_add(a, b, s: i8) = {
    signed8(a) and signed8(b) and s == a + b;
};

log s8_div(a, b, q: i8) = {
    signed8(a) and signed8(b) and q == a / b;
};

log s8_rem(a, b, r: i8) = {
    signed8(a) and signed8(b) and r == a % b;
};

log s8_neg(a, n: i8) = {
    signed8(a) and n == -a;
};

pro[] main(): int = {
    var cs: set[chr] = flag_true(_);
    .echo(cs);
    var ba: rel[u8, u8, u8] = byte_add(_, _, _);
    var bs: rel[u8, u8, u8] = byte_sub(_, _, _);
    var bm: rel[u8, u8, u8] = byte_mul(_, _, _);
    var sa: rel[i8, i8, i8] = s8_add(_, _, _);
    var sd: rel[i8, i8, i8] = s8_div(_, _, _);
    var sr: rel[i8, i8, i8] = s8_rem(_, _, _);
    var sn: rel[i8, i8] = s8_neg(_, _);
    .echo(ba.len());
    .echo(bs.len());
    .echo(bm.len());
    .echo(sa.len());
    .echo(sd.len());
    .echo(sr.len());
    .echo(sn.len());
    .echo(s8_rem(-128, -1, 0));
    .echo(s8_div(-128, -1, 0));
    .echo(byte_mul(10, 10, 100));
    .echo(byte_mul(200, 10, 0));
    return 0;
};
"#,
    );
}

#[test]
fn direct_phase5e2_global_const_operand_clone_and_nested_default_relation_globals() {
    use fol_lower::{
        LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate,
        LoweredFieldLayout, LoweredGlobal, LoweredGlobalId, LoweredGlobalInit, LoweredInstr,
        LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredOperand,
        LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId,
        LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeDecl,
        LoweredTypeDeclKind, LoweredTypeTable, LoweredWorkspace, RelationOp,
    };
    use fol_resolver::{PackageSourceKind, SourceUnitId, SymbolId};
    use fol_types::IntWidth;
    use std::collections::BTreeMap;

    let entry_id = crate::testing::package_identity("app", PackageSourceKind::Entry, "/app");
    let mut table = LoweredTypeTable::new();
    let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
    let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
    let t_rel = table.intern(LoweredType::Relation {
        columns: vec![t_i64],
    });
    let t_arr_rel = table.intern(LoweredType::Array {
        element_type: t_rel,
        size: Some(2),
    });
    let t_rec = table.intern(LoweredType::Record {
        fields: BTreeMap::from([("r".to_string(), t_rel), ("arr".to_string(), t_arr_rel)]),
        finalized: false,
        nominal: Some("app::Holder".to_string()),
    });
    let main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(t_i64),
        error_type: None,
    }));

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    pkg.type_decls.insert(
        SymbolId(1),
        LoweredTypeDecl {
            symbol_id: SymbolId(1),
            source_unit_id: SourceUnitId(0),
            name: "Holder".to_string(),
            runtime_type: t_rec,
            kind: LoweredTypeDeclKind::Record {
                fields: vec![
                    LoweredFieldLayout {
                        name: "r".to_string(),
                        type_id: t_rel,
                    },
                    LoweredFieldLayout {
                        name: "arr".to_string(),
                        type_id: t_arr_rel,
                    },
                ],
            },
        },
    );

    // g0 = { 10, 20 }; g1 = Operand(Global(g0)); g2 = uninitialized Holder { r, arr: [rel; 2] }
    let g0 = LoweredGlobalId(0);
    let g1 = LoweredGlobalId(1);
    let g2 = LoweredGlobalId(2);
    pkg.globals.extend([g0, g1, g2]);
    pkg.global_decls.insert(
        g0,
        LoweredGlobal {
            id: g0,
            symbol_id: SymbolId(10),
            source_unit_id: SourceUnitId(0),
            name: "G0".to_string(),
            type_id: t_rel,
            mutable: false,
            initializer: Some(LoweredGlobalInit::Relation {
                tuples: vec![vec![LoweredOperand::Int(10)], vec![LoweredOperand::Int(20)]],
            }),
        },
    );
    pkg.global_decls.insert(
        g1,
        LoweredGlobal {
            id: g1,
            symbol_id: SymbolId(11),
            source_unit_id: SourceUnitId(0),
            name: "G1".to_string(),
            type_id: t_rel,
            mutable: false,
            initializer: Some(LoweredGlobalInit::Operand(LoweredOperand::Global(g0))),
        },
    );
    pkg.global_decls.insert(
        g2,
        LoweredGlobal {
            id: g2,
            symbol_id: SymbolId(12),
            source_unit_id: SourceUnitId(0),
            name: "G2".to_string(),
            type_id: t_rec,
            mutable: true,
            initializer: None,
        },
    );

    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.signature = Some(main_sig);
    let l_c0 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(t_rel),
        name: Some("c0".to_string()),
    });
    let l_c1 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(t_rel),
        name: Some("c1".to_string()),
    });
    let l_val = main.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(t_i64),
        name: Some("val".to_string()),
    });
    let l_g0_again = main.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(t_rel),
        name: Some("g0_again".to_string()),
    });
    let l_holder = main.locals.push(LoweredLocal {
        id: LoweredLocalId(4),
        type_id: Some(t_rec),
        name: Some("holder".to_string()),
    });
    let l_len0 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(5),
        type_id: Some(t_i64),
        name: Some("len0".to_string()),
    });
    let l_len1 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(6),
        type_id: Some(t_i64),
        name: Some("len1".to_string()),
    });
    let l_len2 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(7),
        type_id: Some(t_i64),
        name: Some("len2".to_string()),
    });
    let l_len3 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(8),
        type_id: Some(t_i64),
        name: Some("len3".to_string()),
    });
    let l_sum1 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(9),
        type_id: Some(t_i64),
        name: None,
    });
    let l_sum2 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(10),
        type_id: Some(t_i64),
        name: None,
    });
    let l_total = main.locals.push(LoweredLocal {
        id: LoweredLocalId(11),
        type_id: Some(t_i64),
        name: None,
    });
    let l_idx1 = main.locals.push(LoweredLocal {
        id: LoweredLocalId(12),
        type_id: Some(t_i64),
        name: None,
    });
    let l_arr_elem = main.locals.push(LoweredLocal {
        id: LoweredLocalId(13),
        type_id: Some(t_rel),
        name: None,
    });

    let mut next_id = 0usize;
    let mut push = |res: Option<LoweredLocalId>, kind: LoweredInstrKind| -> LoweredInstrId {
        let id = LoweredInstrId(next_id);
        next_id += 1;
        main.instructions.push(LoweredInstr {
            id,
            result: res,
            kind,
        })
    };

    let instrs = vec![
        // Const(Global(g0)) -> l_c0, mutate l_c0 by adding 30 (len becomes 3).
        push(
            Some(l_c0),
            LoweredInstrKind::Const(LoweredOperand::Global(g0)),
        ),
        push(
            Some(l_val),
            LoweredInstrKind::Const(LoweredOperand::Int(30)),
        ),
        push(
            None,
            LoweredInstrKind::RelationOp {
                base: l_c0,
                field: None,
                op: RelationOp::Add,
                values: vec![l_val],
            },
        ),
        // LoadGlobal(g1) -> l_c1 (must still have 2 elements, independent of g0 and l_c0).
        push(Some(l_c1), LoweredInstrKind::LoadGlobal { global: g1 }),
        // Drop l_c0 early; reading g0 again must not UAF or double-free.
        push(None, LoweredInstrKind::DropLocal { local: l_c0 }),
        push(
            Some(l_g0_again),
            LoweredInstrKind::LoadGlobal { global: g0 },
        ),
        // Load uninitialized record global g2; holder.r and holder.arr[1] are non-null empty relations.
        push(Some(l_holder), LoweredInstrKind::LoadGlobal { global: g2 }),
        push(
            None,
            LoweredInstrKind::RelationOp {
                base: l_holder,
                field: Some("r".to_string()),
                op: RelationOp::Add,
                values: vec![l_val],
            },
        ),
        push(
            Some(l_idx1),
            LoweredInstrKind::Const(LoweredOperand::Int(1)),
        ),
        push(
            Some(l_arr_elem),
            LoweredInstrKind::ReadPlace {
                base: l_holder,
                path: vec![
                    fol_lower::LoweredPlaceProj::Field("arr".to_string()),
                    fol_lower::LoweredPlaceProj::Index(l_idx1),
                ],
            },
        ),
        push(
            None,
            LoweredInstrKind::RelationOp {
                base: l_arr_elem,
                field: None,
                op: RelationOp::Add,
                values: vec![l_val],
            },
        ),
        // Return len(g0_again) + len(c1) + len(holder.r) + len(arr_elem) == 2 + 2 + 1 + 1 == 6.
        push(
            Some(l_len0),
            LoweredInstrKind::LengthOf {
                operand: l_g0_again,
            },
        ),
        push(Some(l_len1), LoweredInstrKind::LengthOf { operand: l_c1 }),
        push(
            Some(l_len2),
            LoweredInstrKind::RelationOp {
                base: l_holder,
                field: Some("r".to_string()),
                op: RelationOp::Len,
                values: Vec::new(),
            },
        ),
        push(
            Some(l_len3),
            LoweredInstrKind::LengthOf {
                operand: l_arr_elem,
            },
        ),
        push(
            Some(l_sum1),
            LoweredInstrKind::BinaryOp {
                op: fol_lower::LoweredBinaryOp::Add,
                left: l_len0,
                right: l_len1,
            },
        ),
        push(
            Some(l_sum2),
            LoweredInstrKind::BinaryOp {
                op: fol_lower::LoweredBinaryOp::Add,
                left: l_len2,
                right: l_len3,
            },
        ),
        push(
            Some(l_total),
            LoweredInstrKind::BinaryOp {
                op: fol_lower::LoweredBinaryOp::Add,
                left: l_sum1,
                right: l_sum2,
            },
        ),
    ];

    let _ = main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: instrs,
        terminator: Some(LoweredTerminator::Return {
            value: Some(l_total),
        }),
    });

    pkg.routines.push(LoweredRoutineId(0));
    pkg.routine_decls.insert(LoweredRoutineId(0), main);
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);

    let ws = LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(0),
            name: "main".to_string(),
        }],
        table,
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(t_bool),
    );
    let out = compile_direct_with_profile(
        "direct_p5e2_global_const_and_default_rel",
        &ws,
        BackendBuildProfile::Debug,
        &[],
    );
    assert_eq!(out.0, Some(6), "unexpected run output: {out:?}");
}
