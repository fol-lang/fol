//! End-to-end tests that run programs and compare them with recorded output.

use crate::emit_backend_artifact;
use crate::testing::{
    lowered_workspace_from_entry_path, lowered_workspace_from_entry_path_with_config,
};
use crate::{
    BackendArtifact, BackendBuildProfile, BackendConfig, BackendProductKind, BackendSession,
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

/// Reads what a program is known to print. The file starts with a line that has
/// the exit status and the lengths of standard output and standard error. With
/// FOL_EXPECTED_UPDATE set, records the given output first.
fn expected_output(name: &str, actual: &RunOutput) -> RunOutput {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/direct/expected")
        .join(format!("{name}.txt"));
    if std::env::var_os("FOL_EXPECTED_UPDATE").is_some() {
        let (status, out, err) = actual;
        let status = status.expect("exit status");
        let text = format!("exit {status}, {} + {}\n{out}{err}", out.len(), err.len());
        fs::write(&path, text).unwrap();
    }
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let (head, output) = text.split_once('\n').expect("a first line");
    let numbers: Vec<usize> = head
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|number| number.parse().ok())
        .collect();
    let [status, out, err] = numbers[..] else {
        panic!("{}: '{head}'", path.display());
    };
    assert_eq!(output.len(), out + err, "{}", path.display());
    let (out, err) = output.split_at(out);
    (Some(status as i32), out.to_string(), err.to_string())
}

fn run_and_expected(name: &str, entry_path: &Path, args: &[&str]) -> (RunOutput, RunOutput) {
    let workspace = lowered_workspace_from_entry_path(entry_path);
    run_workspace_and_expected(name, workspace, args)
}

fn workspace_with_std(entry_path: &Path) -> fol_lower::LoweredWorkspace {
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
    lowered_workspace_from_entry_path_with_config(entry_path, pkg_cfg, res_cfg)
}

fn run_with_std_and_expected(
    name: &str,
    entry_path: &Path,
    args: &[&str],
) -> (RunOutput, RunOutput) {
    run_workspace_and_expected(name, workspace_with_std(entry_path), args)
}

fn run_workspace_and_expected(
    name: &str,
    workspace: fol_lower::LoweredWorkspace,
    args: &[&str],
) -> (RunOutput, RunOutput) {
    let session = BackendSession::new(workspace);

    let direct_fixture = fol_testkit::TempFixture::new(&format!("{name}_direct"));
    let direct_cfg = BackendConfig {
        build_profile: BackendBuildProfile::Debug,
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

    let direct_out = run_binary(Path::new(&direct_bin), args);
    for profile in [BackendBuildProfile::Debug, BackendBuildProfile::Release] {
        for machine in &EMULATED {
            if let Some(emulated_out) = run_emulated(machine, name, &session, args, profile) {
                let on = format!("'{name}' differs on {} in {profile:?}", machine.triple);
                assert_eq!(direct_out, emulated_out, "{on}");
            }
        }
    }
    let expected = expected_output(name, &direct_out);
    (direct_out, expected)
}

/// A processor whose programs run in an emulator.
struct Emulated {
    triple: &'static str,
    emulator: &'static str,
    compiler: fn() -> Option<String>,
}

const EMULATED: [Emulated; 2] = [
    Emulated {
        triple: "aarch64-unknown-linux-gnu",
        emulator: "qemu-aarch64",
        compiler: fol_testkit::aarch64_c_compiler,
    },
    Emulated {
        triple: "riscv64gc-unknown-linux-gnu",
        emulator: "qemu-riscv64",
        compiler: fol_testkit::riscv64_c_compiler,
    },
];

/// Runs a program built for another processor, unless it has assembly for others
/// alone or no C compiler for that one is installed.
fn run_emulated(
    machine: &Emulated,
    name: &str,
    session: &BackendSession,
    args: &[&str],
    build_profile: BackendBuildProfile,
) -> Option<RunOutput> {
    let triple = machine.triple;
    if (machine.compiler)().is_none() {
        fol_testkit::skip(&format!("no C compiler for {triple}"));
        return None;
    }
    let fixture = fol_testkit::TempFixture::new(&format!("{name}_{triple}"));
    let cfg = BackendConfig {
        build_profile,
        machine_target: crate::ResolvedTarget::resolve(triple).unwrap(),
        ..BackendConfig::default()
    };
    let artifact = match emit_backend_artifact(session, &cfg, fixture.path()) {
        Err(error) if error.message().contains("asm-missing-") => return None,
        other => other.unwrap_or_else(|e| panic!("{triple} build failed for '{name}': {e}")),
    };
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };
    let mut emulated = vec![binary_path.as_str()];
    emulated.extend(args);
    Some(run_binary(Path::new(machine.emulator), &emulated))
}

#[test]
fn backtraces_name_every_active_function() {
    let source = fol_testkit::TempFixture::new("backtrace_frames_src");
    fs::create_dir_all(source.path()).unwrap();
    let entry = source.path().join("main.fol");
    fs::write(
        &entry,
        r#"
pro[] deepest(n: int): int = {
    .echo(.backtrace());
    return n + 1;
};
pro[] middle(n: int): int = {
    var[mut] cells: arr[int, 1200];
    cells[n] = n;
    var text: str = "x" + .int_to_str(n);
    var next: int = deepest(n);
    return next + .len(text) + cells[n];
};
pro[] down(n: int): int = {
    if (n == 0) { return middle(5); };
    return down(n - 1) + 1;
};
pro[] main(): int = {
    .echo(down(3));
    return 0;
};
"#,
    )
    .unwrap();
    let session = BackendSession::new(workspace_with_std(&entry));
    let frames = |(status, text, _): RunOutput| -> Vec<String> {
        assert_eq!(status, Some(0));
        text.lines()
            .filter_map(|line| line.split_once(": "))
            .map(|(_, name)| name.to_string())
            .filter(|name| name.starts_with("__fol_fn_") || name == "main")
            .collect()
    };
    let fixture = fol_testkit::TempFixture::new("backtrace_frames_out");
    let cfg = BackendConfig {
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, fixture.path()).unwrap();
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };
    let host = frames(run_binary(Path::new(&binary_path), &[]));
    assert_eq!(host.len(), 8, "{host:?}");
    assert_eq!(
        host[2..6],
        [
            host[2].clone(),
            host[2].clone(),
            host[2].clone(),
            host[2].clone()
        ]
    );
    for machine in &EMULATED {
        let profile = BackendBuildProfile::Debug;
        if let Some(output) = run_emulated(machine, "backtrace_frames", &session, &[], profile) {
            assert_eq!(frames(output)[..8], host, "{}", machine.triple);
        }
    }
}

#[test]
fn panic_values_of_every_type_have_text() {
    let fixture = fol_testkit::TempFixture::new("panic_values_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let entry = fixture.path().join("main.fol");
    fs::write(
        &entry,
        r#"
typ Inner: rec = {
    ok: bol;
    letter: chr;
};
typ Whole: rec = {
    count: int;
    name: str;
    parts: vec[flt];
    inner: Inner;
    maybe: opt[int];
};
pro[] main(): int = {
    var whole: Whole = {
        count = 3, name = "two", parts = { 1.5, 2.0 },
        inner = { ok = true, letter = 'z' }, maybe = nil
    };
    .echo(whole);
    panic(whole);
};
"#,
    )
    .unwrap();
    let workspace = lowered_workspace_from_entry_path(&entry);
    let session = BackendSession::new(workspace.clone());
    let native =
        compile_direct_with_profile("panic_values", &workspace, BackendBuildProfile::Debug, &[]);
    assert_eq!(native.0, Some(101));
    assert!(native.1.starts_with("Whole {"), "{}", native.1);
    let message = format!("fol runtime fault: {}  at main.fol:19\n", native.1);
    assert_eq!(native.2, message);
    for machine in &EMULATED {
        let profile = BackendBuildProfile::Debug;
        if let Some(emulated) = run_emulated(machine, "panic_values", &session, &[], profile) {
            assert_eq!(native, emulated, "{}", machine.triple);
        }
    }
}

fn assert_matches_expected(name: &str, source: &str) {
    assert_matches_expected_with_args(name, source, &[]);
}

fn assert_matches_expected_with_args(name: &str, source: &str, args: &[&str]) {
    let src_fixture = fol_testkit::TempFixture::new(&format!("{name}_src"));
    fs::create_dir_all(src_fixture.path()).expect("src dir");
    let entry = src_fixture.path().join("main.fol");
    fs::write(&entry, source).expect("write fol source");
    let (direct_out, expected) = run_and_expected(name, &entry, args);
    assert_eq!(
        direct_out, expected,
        "parity mismatch for '{name}':\n  DirectDev = {direct_out:?}\n  expected  = {expected:?}"
    );
}

fn assert_example_matches_expected(name: &str, rel_entry: &str) {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("repo root");
    let entry = repo_root.join(rel_entry);
    assert!(entry.exists(), "example missing: {}", entry.display());
    let (direct_out, expected) = run_and_expected(name, &entry, &[]);
    assert_eq!(
        direct_out, expected,
        "example parity mismatch for '{name}':\n  DirectDev = {direct_out:?}\n  expected  = {expected:?}"
    );
}

fn assert_example_with_std_matches_expected(name: &str, rel_entry: &str) {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("repo root");
    let entry = repo_root.join(rel_entry);
    assert!(entry.exists(), "example missing: {}", entry.display());
    let (direct_out, expected) = run_with_std_and_expected(name, &entry, &[]);
    assert_eq!(
        direct_out, expected,
        "example parity mismatch for '{name}':\n  DirectDev = {direct_out:?}\n  expected  = {expected:?}"
    );
}

#[test]
fn diff_arithmetic_widths_recursion_and_loops() {
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
fn diff_containers_and_records_of_loans() {
    assert_matches_expected(
        "diff_loan_containers",
        r#"
typ wide: rec = {
    a: int;
    b: int;
    c: int;
};

pro[] main(): int = {
    var one: wide = { a = 1, b = 2, c = 3 };
    var two: wide = { a = 10, b = 20, c = 30 };
    var lent: vec[wide[bor]] = {[bor]one, [bor]two};
    .echo(lent[0].b);
    .echo(lent[1].b);
    .echo(lent[1].c);
    return 0;
};
"#,
    );
}

#[test]
fn diff_closures_and_routine_refs() {
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected_with_args(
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

    assert_matches_expected(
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
    assert_example_matches_expected("ex_core_records", "examples/core_records/src/main.fol");
    assert_example_matches_expected("ex_core_dfr", "examples/core_dfr/src/main.fol");
    assert_example_matches_expected("ex_memo_run_min", "examples/memo_run_min/src/main.fol");
    assert_example_matches_expected("ex_std_echo_min", "examples/std_echo_min/src/main.fol");
}

#[test]
fn diff_finalize_each_containers_and_optionals() {
    assert_matches_expected(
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
    assert_matches_expected(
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
            build_profile: BackendBuildProfile::Debug,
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
        build_profile: BackendBuildProfile::Debug,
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
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
        build_profile: BackendBuildProfile::Debug,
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
        build_profile: BackendBuildProfile::Debug,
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
        build_profile: BackendBuildProfile::Debug,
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
    assert_matches_expected(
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
        build_profile: BackendBuildProfile::Debug,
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
    assert_matches_expected(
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
        build_profile: BackendBuildProfile::Debug,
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
fn every_profile_compiles_and_a_browser_module_needs_a_build_plan() {
    let src_fixture = fol_testkit::TempFixture::new("route_priority_src");
    fs::create_dir_all(src_fixture.path()).expect("src dir");
    let entry = src_fixture.path().join("main.fol");
    fs::write(&entry, "pro[] main(): int = { return 7; };\n").expect("write");
    let workspace = lowered_workspace_from_entry_path(&entry);
    let session = BackendSession::new(workspace);

    // 1. A browser module without a build plan is refused.
    let wasm_out = fol_testkit::TempFixture::new("route_direct_wasm_out");
    let wasm_cfg = BackendConfig {
        machine_target: crate::ResolvedTarget::resolve("wasm32-unknown-unknown")
            .expect("resolve wasm32-unknown-unknown"),
        build_profile: BackendBuildProfile::Debug,
        ..BackendConfig::default()
    };
    let err = emit_backend_artifact(&session, &wasm_cfg, wasm_out.path())
        .expect_err("a browser module needs a build plan");
    assert!(err.to_string().contains("requires a build graph"), "{err}");

    // 2. Every build profile compiles the program.
    for profile in [
        BackendBuildProfile::Debug,
        BackendBuildProfile::Release,
        BackendBuildProfile::ReleaseFast,
        BackendBuildProfile::ReleaseSmall,
    ] {
        let profile_out = fol_testkit::TempFixture::new("route_profile_out");
        let profile_cfg = BackendConfig {
            build_profile: profile,
            keep_build_dir: false,
            ..BackendConfig::default()
        };
        let profile_art =
            emit_backend_artifact(&session, &profile_cfg, profile_out.path()).expect("build");
        let BackendArtifact::CompiledBinary {
            build_dir,
            binary_path,
        } = profile_art
        else {
            panic!("expected CompiledBinary");
        };
        assert_eq!(build_dir, None);
        assert!(
            !profile_out.path().join("fol-backend/direct").exists(),
            "the intermediate files of {profile:?} are removed"
        );
        let (code, _, _) = run_binary(Path::new(&binary_path), &[]);
        assert_eq!(code, Some(7));
    }

    // 3. A kept build directory holds the object of the program.
    let keep_out = fol_testkit::TempFixture::new("route_keep_out");
    let keep_cfg = BackendConfig {
        build_profile: BackendBuildProfile::Debug,
        keep_build_dir: true,
        ..BackendConfig::default()
    };
    let keep_art = emit_backend_artifact(&session, &keep_cfg, keep_out.path()).expect("kept build");
    let BackendArtifact::CompiledBinary {
        build_dir: Some(build_dir),
        ..
    } = keep_art
    else {
        panic!("expected a kept build directory");
    };
    let kept = fs::read_dir(&build_dir)
        .expect("kept build dir")
        .filter_map(Result::ok)
        .any(|stage| stage.path().join("fol_direct.o").is_file());
    assert!(kept, "no object is kept at {build_dir}");
}

#[test]
fn diff_recursive_rc_type_and_cascading_drop() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("repo root");
    let example = repo_root.join("examples/mem_ptr_shared_recursive_m3/src/main.fol");
    assert!(example.is_file(), "missing example {}", example.display());
    let (direct, expected) = run_and_expected("example_rec_rc_m3", &example, &[]);
    assert_eq!(direct, expected, "mem_ptr_shared_recursive_m3 mismatch");

    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_example_matches_expected(
        "ex_generic_routine_m1",
        "examples/generic_routine_m1/src/main.fol",
    );
    assert_example_matches_expected(
        "ex_generic_routine_pair_m1",
        "examples/generic_routine_pair_m1/src/main.fol",
    );
    assert_example_matches_expected(
        "ex_generic_routine_cross_file_m1",
        "examples/generic_routine_cross_file_m1/src",
    );
    assert_example_with_std_matches_expected(
        "ex_generic_turbofish_m1",
        "examples/generic_turbofish_m1/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "ex_generic_error_m1m2",
        "examples/generic_error_m1m2/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "ex_generic_standard_constraint_m1m2",
        "examples/generic_standard_constraint_m1m2/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "ex_standards_blueprint_m2",
        "examples/standards_blueprint_m2/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "ex_mem_generic_ord_bound_m1",
        "examples/mem_generic_ord_bound_m1/src/main.fol",
    );
    assert_example_matches_expected(
        "ex_mem_linked_list_m1",
        "examples/mem_linked_list_m1/src/main.fol",
    );
    assert_example_matches_expected("ex_mem_tree_m1", "examples/mem_tree_m1/src/main.fol");
    assert_example_matches_expected(
        "ex_memo_collections",
        "examples/memo_collections/src/main.fol",
    );
    assert_example_matches_expected(
        "ex_mem_set_observation_m1",
        "examples/mem_set_observation_m1/src/main.fol",
    );
}

#[test]
fn diff_map_operations_and_set_map_finalize_each() {
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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

    var fits: int = .narrow(b % 1000000007) || -1;
    .echo(fits);
    var high: int = .narrow(a) || -2;
    .echo(high);
    var below: u128 = .narrow(neg_a) || 3;
    .echo(below);
    var same: i128 = .narrow(ua) || 4;
    .echo(same);
    var top: u128 = 340282366920938463463374607431768211455;
    var over: i128 = .narrow(top) || 5;
    .echo(over);
    var least: i8 = .narrow(neg_a / 781250000000000000) || 6;
    .echo(least);
    var past: i8 = .narrow(a / 781250000000000000) || 7;
    .echo(past);
    var limit: i128 = 18446744073709551615;
    var most: u64 = .narrow(limit) || 9;
    .echo(most);
    var beyond: u64 = .narrow(limit + 1) || 10;
    .echo(beyond);
    var negative: i64 = .narrow(top) || 11;
    .echo(negative);
    var start: int = -9;
    var wrapped: u128 = .narrow(start) || 8;
    .echo(wrapped);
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
            build_profile: BackendBuildProfile::Debug,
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
    let (direct_out, expected) = run_workspace_and_expected("diff_cast_128", ws, &[]);
    assert_eq!(direct_out, expected, "128-bit cast parity mismatch");
}

#[test]
fn diff_aggregate_equality_ordering_and_echo() {
    assert_matches_expected(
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
    // Vec, Map, Optional).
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
    let (direct_out, expected) = run_workspace_and_expected("diff_agg_cmp_mir", ws, &[]);
    assert_eq!(direct_out, expected, "aggregate comparison parity mismatch");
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
    assert_matches_expected_with_args(
        "diff_param_main_ok",
        source,
        &["-42", "200", "3.5", "1.25", "true", "Z", "hello"],
    );
    assert_matches_expected_with_args("diff_param_main_missing", source, &["-42", "200"]);
    assert_matches_expected_with_args(
        "diff_param_main_overflow_u8",
        source,
        &["-42", "300", "3.5", "1.25", "true", "Z", "hello"],
    );
    assert_matches_expected_with_args(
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
        build_profile: BackendBuildProfile::Debug,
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
    assert_matches_expected(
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
    assert_matches_expected(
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
        build_profile: BackendBuildProfile::Debug,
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
    assert_matches_expected(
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
    assert_matches_expected(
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
        build_profile: BackendBuildProfile::Debug,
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
fn diff_proc_spawn_and_sync_ptr_examples_match_expected() {
    assert_example_with_std_matches_expected(
        "proc_spawn_m1",
        "examples/proc_spawn_m1/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_spawn_canonical_m1",
        "examples/proc_spawn_canonical_m1/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_spawn_detached_m1",
        "examples/proc_spawn_detached_m1/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_spawn_borrow_m1",
        "examples/proc_spawn_borrow_m1/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_spawn_move_heap_m1",
        "examples/proc_spawn_move_heap_m1/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_shared_sync_ptr_m1",
        "examples/proc_shared_sync_ptr_m1/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_generic_send_spawn_m1",
        "examples/proc_generic_send_spawn_m1/src/main.fol",
    );
}

#[test]
fn diff_proc_channel_and_select_examples_match_expected() {
    assert_example_with_std_matches_expected(
        "proc_channel_m2",
        "examples/proc_channel_m2/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_channel_capture_m2",
        "examples/proc_channel_capture_m2/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_channel_loop_m2",
        "examples/proc_channel_loop_m2/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_channel_pull_m2",
        "examples/proc_channel_pull_m2/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_sender_endpoint_m2",
        "examples/proc_sender_endpoint_m2/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_receiver_endpoint_m2",
        "examples/proc_receiver_endpoint_m2/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_select_m3",
        "examples/proc_select_m3/src/main.fol",
    );
    assert_example_with_std_matches_expected(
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
        build_profile: BackendBuildProfile::Debug,
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, fixture.path())
        .expect("DirectDev build for proc_receiver_loop_m3");
    assert!(matches!(artifact, BackendArtifact::CompiledBinary { .. }));
}

#[test]
fn diff_proc_mutex_examples_match_expected() {
    assert_example_with_std_matches_expected(
        "proc_mutex_m3",
        "examples/proc_mutex_m3/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_mutex_guard_m3",
        "examples/proc_mutex_guard_m3/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_mutex_guard_end_m3",
        "examples/proc_mutex_guard_end_m3/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_mutex_explicit_unlock_m3",
        "examples/proc_mutex_explicit_unlock_m3/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_mutex_local_m3",
        "examples/proc_mutex_local_m3/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_mutex_local_loop_m3",
        "examples/proc_mutex_local_loop_m3/src/main.fol",
    );
}

#[test]
fn diff_proc_async_eventual_and_terminal_examples_match_expected() {
    assert_example_with_std_matches_expected(
        "proc_async_await_m4",
        "examples/proc_async_await_m4/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_await_error_m4",
        "examples/proc_await_error_m4/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_evt_lifetime_m4",
        "examples/proc_evt_lifetime_m4/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "proc_evt_named_m4",
        "examples/proc_evt_named_m4/src/main.fol",
    );
    assert_example_with_std_matches_expected(
        "std_terminal_hooks",
        "examples/std_terminal_hooks/src/main.fol",
    );
}

#[test]
fn diff_concurrency_edge_cases_mutex_store_and_closed_channel() {
    assert_matches_expected(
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
    assert_matches_expected(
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
            build_profile: BackendBuildProfile::Debug,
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

    assert_matches_expected(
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

    assert_matches_expected(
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
        build_profile: BackendBuildProfile::Debug,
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
                build_profile: BackendBuildProfile::Debug,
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

    // 4. StaticLibrary and SharedLibrary requiring runtime archive both build directly.
    let rt_lib = src_dir.path().join("rt_lib.fol");
    fs::write(
        &rt_lib,
        "fun[exp] checked_mul(x: int): int = {\n    return x * 3;\n};\n",
    )
    .unwrap();
    let rt_session = BackendSession::new(lowered_workspace_from_entry_path(&rt_lib));
    let rt_static_cfg = make_lib_config(ResolvedArtifactKind::StaticLibrary, "rtlib", None);
    let rt_static_out = fol_testkit::TempFixture::new("direct_lib_rt_static_out");
    let BackendArtifact::CompiledBinary {
        binary_path: rt_static_path,
        ..
    } = emit_backend_artifact(&rt_session, &rt_static_cfg, rt_static_out.path())
        .expect("static library with runtime should build directly")
    else {
        panic!("expected CompiledBinary for runtime static library");
    };
    let rt_static_bytes = fs::read(&rt_static_path).unwrap();
    assert_eq!(&rt_static_bytes[0..8], b"!<arch>\n");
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

/// The defined global symbols of a library, in declaration order of its routines.
fn library_symbols(library: &str) -> Vec<String> {
    let listing = Command::new("nm")
        .args(["-g", "--defined-only"])
        .arg(library)
        .output()
        .expect("nm should run");
    let mut symbols: Vec<String> = String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .map(str::to_string)
        .collect();
    symbols.sort_by_key(|symbol| {
        symbol
            .strip_prefix("__fol_fn_")
            .and_then(|id| id.parse::<usize>().ok())
            .unwrap_or(usize::MAX)
    });
    symbols
}

/// A plain library initializes its globals before any exported routine reads
/// them, with every argument intact and with many threads racing to be first.
/// A shared one keeps its routines private.
#[test]
fn library_globals_are_initialized_on_first_call() {
    use fol_build::plan::{ResolvedArtifactKind, ResolvedArtifactPlan};

    let fixture = fol_testkit::TempFixture::new("direct_lib_globals");
    fs::create_dir_all(fixture.path()).unwrap();
    let source = fixture.path().join("lib.fol");
    fs::write(
        &source,
        "var base: int = 40;\nvar factor: flt = 2.5;\n\n\
         fun[exp] ninth(a: int, b: int, c: int, d: int, e: int, f: int, g: int, h: int, i: int): int = {\n\
         \x20   return base + a + b + c + d + e + f + g + h + i;\n};\n\n\
         fun[exp] scaled(x: flt, y: flt): flt = {\n    return factor * x + y;\n};\n",
    )
    .unwrap();
    let session = BackendSession::new(lowered_workspace_from_entry_path(&source));
    let target = fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap();

    for (kind, profile) in [
        (
            ResolvedArtifactKind::StaticLibrary,
            BackendBuildProfile::Debug,
        ),
        (
            ResolvedArtifactKind::StaticLibrary,
            BackendBuildProfile::ReleaseFast,
        ),
        (
            ResolvedArtifactKind::SharedLibrary,
            BackendBuildProfile::Debug,
        ),
        (
            ResolvedArtifactKind::SharedLibrary,
            BackendBuildProfile::ReleaseFast,
        ),
    ] {
        let config = BackendConfig {
            build_profile: profile,
            machine_target: target.clone(),
            artifact_plan: Some(ResolvedArtifactPlan {
                name: "globals".to_string(),
                kind,
                provenance: Default::default(),
                root_source: "lib.fol".to_string(),
                inputs: Vec::new(),
                fol_model: Default::default(),
                target: target.clone(),
                optimize: fol_build::option::BuildOptimizeMode::Debug,
                board: None,
                abi: Default::default(),
                link_plan: Default::default(),
                native_attachments: Default::default(),
                outputs: Vec::new(),
                installs: Vec::new(),
            }),
            ..BackendConfig::default()
        };
        let label = format!("{kind:?}/{profile:?}");
        let output = fol_testkit::TempFixture::new("direct_lib_globals_out");
        let BackendArtifact::CompiledBinary { binary_path, .. } =
            emit_backend_artifact(&session, &config, output.path())
                .unwrap_or_else(|error| panic!("{label}: {error}"))
        else {
            panic!("{label}: expected a library");
        };

        let symbols = library_symbols(&binary_path);
        if kind == ResolvedArtifactKind::SharedLibrary {
            assert!(symbols.is_empty(), "{label}: {symbols:?}");
            continue;
        }
        let consumer = output.path().join("consumer.c");
        fs::write(
            &consumer,
            format!(
                "#include <pthread.h>\n#include <stdio.h>\n\
                 long ninth(long,long,long,long,long,long,long,long,long) __asm__(\"{}\");\n\
                 double scaled(double,double) __asm__(\"{}\");\n\
                 static void *race(void *out) {{\n\
                   *(long *)out = ninth(1,2,3,4,5,6,7,8,9); return 0;\n}}\n\
                 int main(void) {{\n\
                   pthread_t t[16]; long got[16];\n\
                   for (int i = 0; i < 16; i++) pthread_create(&t[i], 0, race, &got[i]);\n\
                   for (int i = 0; i < 16; i++) {{ pthread_join(t[i], 0); if (got[i] != 85) return 1; }}\n\
                   printf(\"%.2f\\n\", scaled(3.0, 0.25));\n\
                   return 0;\n}}\n",
                symbols[0],
                symbols[1],
            ),
        )
        .unwrap();
        let program = output.path().join("consumer");
        let linked = Command::new("cc")
            .arg(&consumer)
            .arg(&binary_path)
            .args(["-lpthread", "-ldl", "-lm", "-o"])
            .arg(&program)
            .output()
            .expect("cc should run");
        assert!(
            linked.status.success(),
            "{label}: {}",
            String::from_utf8_lossy(&linked.stderr)
        );
        let run = Command::new(&program).output().expect("consumer runs");
        assert!(run.status.success(), "{label}: {:?}", run.status);
        assert_eq!(String::from_utf8_lossy(&run.stdout), "7.75\n", "{label}");
    }
}

/// Vectors, unique pointers and closure environments are freed when their last
/// owner goes away, across copies, moves, calls and early returns.
#[test]
fn heap_values_are_freed_when_their_owner_goes_away() {
    let fixture = fol_testkit::TempFixture::new("direct_frees");
    fs::create_dir_all(fixture.path()).unwrap();
    let probe = fixture.path().join("probe.c");
    fs::write(&probe, "int main(void) { return 0; }\n").unwrap();
    let sanitizes = Command::new("cc")
        .args(["-fsanitize=address", "-o"])
        .arg(fixture.path().join("probe"))
        .arg(&probe)
        .output()
        .is_ok_and(|output| output.status.success())
        && Command::new(fixture.path().join("probe"))
            .status()
            .is_ok_and(|status| status.success());
    if !sanitizes {
        fol_testkit::skip("the C compiler cannot build a sanitized binary on this host");
        return;
    }

    let programs = [
        (
            r#"typ Bag()(clone): rec = {
    items: vec[int],
    nested: vec[vec[int]],
};

fun[] early(stop: bol, items: vec[int]): int = {
    var kept: vec[vec[int]] = {{1, 2}, {3}};
    when(stop) {
        case(true) { return items[0]; }
        * { return kept[0][1]; }
    };
};

fun[] consume(pointer: ptr[int]): int = {
    return [drf]pointer;
};

pro[] adjusted(pointer: ptr[int], by: int): ptr[int] = {
    var[mut] owned: ptr[int] = [mov]pointer;
    var was: int = [drf]owned;
    [drf]owned = was + by;
    return [mov]owned;
};

fun[] twice(f: {fun (x: int): int}, n: int): int = {
    return f(f(n));
};

fun[] captured(base: int): int = {
    var items: vec[int] = {1, 2, 3};
    var add: {fun (x: int): int} = fun(x: int)[base[cpy], items[cln]]: int = {
        return x + base + items[1];
    };
    var again: {fun (x: int): int} = add;
    return twice(add, 1) + twice(again, 2);
};

pro[] main(): int = {
    var total: int = 0;
    var bag: Bag = { items = {4, 5}, nested = {{6}, {7, 8}} };
    var copy: Bag = [cln]bag;
    bag.items = {9};
    total = total + early(true, {10, 11}) + early(false, {12});
    var first: int = 1;
    var second: int = 2;
    var[mut] pointer: ptr[int] = [ref]first;
    total = total + consume([mov]pointer);
    pointer = [ref]second;
    pointer = adjusted([mov]pointer, 3);
    total = total + [drf]pointer + captured(5) + copy.items[0] + bag.items[0];
    return total;
};
"#,
            62,
        ),
        (
            r#"typ Node: ent = {
    con Nil;
    con Leaf: ptr[int];
};

fun[] peek(node[bor]: Node): int = {
    when(node) {
        is(Node::Nil) { return 0; }
        is(Node::Leaf(p)) { return [drf]p; }
    };
};

fun[] found(value: opt[ptr[int]]): int = {
    when(value) {
        on(p) { return [drf]p; }
        * { return 100; }
    };
};

pro[] main(): int = {
    var seven: int = 7;
    var key: ptr[int] = [ref]seven;
    var keyed: map[ptr[int], int] = {{[mov]key, 3}};

    var value: ptr[int] = [ref]seven;
    var[mut] valued: map[int, ptr[int]] = {};
    valued.insert(1, [mov]value);

    var payload: ptr[int] = [ref]seven;
    var node: Node = Node::Leaf([mov]payload);

    return .len(keyed) + found(valued.get(1)) + found(valued.get(1)) + found(valued.get(2))
        + peek([bor]node) + peek([bor]node);
};
"#,
            129,
        ),
    ];
    for (index, (program, status)) in programs.into_iter().enumerate() {
        let source = fixture.path().join(format!("main{index}.fol"));
        fs::write(&source, program).unwrap();
        let session = BackendSession::new(lowered_workspace_from_entry_path(&source));
        for profile in [BackendBuildProfile::Debug, BackendBuildProfile::ReleaseFast] {
            let config = BackendConfig {
                build_profile: profile,
                sanitizers: vec![crate::BackendSanitizer::Address],
                ..BackendConfig::default()
            };
            let output = fol_testkit::TempFixture::new("direct_frees_out");
            let BackendArtifact::CompiledBinary { binary_path, .. } =
                emit_backend_artifact(&session, &config, output.path())
                    .unwrap_or_else(|error| panic!("{profile:?}: {error}"))
            else {
                panic!("expected an executable");
            };
            let run = Command::new(&binary_path)
                .env("ASAN_OPTIONS", "detect_leaks=1:exitcode=99")
                .output()
                .expect("program runs");
            let report = String::from_utf8_lossy(&run.stderr);
            assert!(report.is_empty(), "{profile:?}:\n{report}");
            assert_eq!(run.status.code(), Some(status), "{profile:?}");
        }
    }
}

/// A static library carries its statically linked system libraries and nothing
/// else from the link plan.
#[test]
fn static_library_bundles_static_system_libraries() {
    use fol_build::link_plan::{NativeLinkAtom, NativeLinkPlan};
    use fol_build::native::NativeLinkMode;

    let fixture = fol_testkit::TempFixture::new("direct_static_bundle");
    let libraries = fixture.path().join("system libraries");
    fs::create_dir_all(&libraries).unwrap();
    let provider = fixture.path().join("extra.c");
    fs::write(&provider, "int bundled_answer(void) { return 42; }\n").unwrap();
    let object = fixture.path().join("extra.o");
    let archive = libraries.join("libextra-1.0.a");
    fs::write(
        libraries.join("libextra.a"),
        "/* GNU ld script */\nOUTPUT_FORMAT(elf64-x86-64)\nGROUP ( libextra-1.0.a )\n",
    )
    .unwrap();
    for mut step in [
        {
            let mut cc = Command::new("cc");
            cc.arg("-c").arg(&provider).arg("-o").arg(&object);
            cc
        },
        {
            let mut ar = Command::new("ar");
            ar.arg("rcs").arg(&archive).arg(&object);
            ar
        },
    ] {
        assert!(step.status().expect("tool should run").success());
    }

    let source = fixture.path().join("lib.fol");
    fs::write(
        &source,
        "fun[exp] triple(x: int): int = {\n    return x * 3;\n};\n",
    )
    .unwrap();
    let session = BackendSession::new(lowered_workspace_from_entry_path(&source));
    let target = fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap();
    let mut plan = NativeLinkPlan::new("bundle", target.clone());
    plan.push_search_path(libraries.display().to_string());
    plan.push(NativeLinkAtom::system_library(
        "extra",
        NativeLinkMode::Static,
    ));
    plan.push(NativeLinkAtom::system_library("m", NativeLinkMode::Dynamic));
    let mut config = static_library_config(target, plan);

    let output = fol_testkit::TempFixture::new("direct_static_bundle_out");
    let output_root = output.path().join("build output");
    let BackendArtifact::CompiledBinary { binary_path, .. } =
        emit_backend_artifact(&session, &config, &output_root).expect("bundle should build")
    else {
        panic!("expected a static library");
    };
    let symbols = library_symbols(&binary_path);
    assert_eq!(symbols[0], "__fol_fn_0");
    assert!(symbols.iter().any(|symbol| symbol == "bundled_answer"));

    config
        .native_link_plan
        .as_mut()
        .unwrap()
        .push(NativeLinkAtom::system_library(
            "fol_no_such_library",
            NativeLinkMode::Static,
        ));
    let error = emit_backend_artifact(&session, &config, &output_root)
        .expect_err("a missing static library must be reported");
    assert!(error.to_string().contains("fol_no_such_library"), "{error}");
}

fn static_library_config(
    target: fol_types::ResolvedTarget,
    link_plan: fol_build::link_plan::NativeLinkPlan,
) -> BackendConfig {
    BackendConfig {
        build_profile: BackendBuildProfile::Debug,
        machine_target: target.clone(),
        native_link_plan: Some(link_plan),
        artifact_plan: Some(fol_build::plan::ResolvedArtifactPlan {
            name: "bundle".to_string(),
            kind: fol_build::plan::ResolvedArtifactKind::StaticLibrary,
            provenance: Default::default(),
            root_source: "lib.fol".to_string(),
            inputs: Vec::new(),
            fol_model: Default::default(),
            target,
            optimize: fol_build::option::BuildOptimizeMode::Debug,
            board: None,
            abi: Default::default(),
            link_plan: Default::default(),
            native_attachments: Default::default(),
            outputs: Vec::new(),
            installs: Vec::new(),
        }),
        ..BackendConfig::default()
    }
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

    let (direct_out, expected) =
        run_and_expected("diff_feature_gated_asm_cpuid_dispatch", &main_path, &[]);
    assert_eq!(direct_out, expected);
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
        build_profile: profile,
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
        build_profile: BackendBuildProfile::Release,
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
                && target_routine.proven_safe_instrs.contains_key(&instr.id)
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
    let max_regs = if frame.abi.has_sret { 4 } else { 5 };
    assert!(
        !regalloc.used_callee_regs.is_empty() && regalloc.used_callee_regs.len() <= max_regs,
        "expected 1..={max_regs} callee-saved regs for hot loop routine, got {:?}",
        regalloc.used_callee_regs
    );

    let (direct_dbg, expected) =
        run_workspace_and_expected("phase7a_inlined_loops", workspace.clone(), &[]);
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
    assert_eq!(direct_dbg, expected);
    assert_eq!(direct_rel, expected);
    assert_eq!(direct_fast, expected);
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
    let (direct_dbg, expected) =
        run_workspace_and_expected("phase7a_nested_narrow", workspace.clone(), &[]);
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
    assert_eq!(direct_dbg, expected);
    assert_eq!(direct_rel, expected);
    assert_eq!(direct_fast, expected);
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
    let (direct_dbg, expected) =
        run_workspace_and_expected("phase7a_fused_cmp", workspace.clone(), &[]);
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
    assert_eq!(direct_dbg, expected);
    assert_eq!(direct_rel, expected);
    assert_eq!(direct_fast, expected);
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
        finalized: false,
        nominal: None,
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
    assert_matches_expected(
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
            build_profile: BackendBuildProfile::Release,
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
        build_profile: BackendBuildProfile::Release,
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

    assert_matches_expected("phase7b_tco", source);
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
        build_profile: BackendBuildProfile::Release,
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

    assert_matches_expected("phase7b_hoist_vec_ptr", source);
}

#[test]
fn diff_phase7b_hoist_does_not_alias_cloned_vec_local() {
    assert_matches_expected(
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
        build_profile: BackendBuildProfile::Release,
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
            && opt_main.proven_safe_instrs.contains_key(&instr.id)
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

fn assert_all_profiles_match_expected(name: &str, source: &str) {
    let fixture = fol_testkit::TempFixture::new(&format!("{name}_src"));
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(&main_path, source).unwrap();
    let workspace = lowered_workspace_from_entry_path(&main_path);

    let (direct_dbg, expected) = run_workspace_and_expected(name, workspace.clone(), &[]);
    let direct_rel =
        compile_direct_with_profile(name, &workspace, BackendBuildProfile::Release, &[]);
    let direct_fast =
        compile_direct_with_profile(name, &workspace, BackendBuildProfile::ReleaseFast, &[]);
    assert_eq!(
        direct_dbg, expected,
        "DirectDev(Debug) parity mismatch for '{name}'"
    );
    assert_eq!(
        direct_rel, expected,
        "DirectDev(Release) parity mismatch for '{name}'"
    );
    assert_eq!(
        direct_fast, expected,
        "DirectDev(ReleaseFast) parity mismatch for '{name}'"
    );
    assert_eq!(direct_dbg.0, Some(0), "expected exit 0 for '{name}'");
}

#[test]
fn diff_phase7c_liveness_reg_reuse_and_5th_reg_rbx() {
    let source = r#"
fun[] fib(n: int): int = {
    when (n <= 1) {
        case(true) { return n; }
        * { return fib(n - 1) + fib(n - 2); }
    };
};

fun[] multi_phase_loops(n: int): int = {
    var a1: int = 1;
    var a2: int = 2;
    var a3: int = 3;
    var a4: int = 4;
    var i: int = 0;
    loop(i < n) {
        a1 = a1 + a2;
        a2 = a2 + a3;
        a3 = a3 + a4;
        a4 = a4 + i;
        i = i + 1;
    };
    var phase1: int = a1 + a2 + a3 + a4;

    var b1: int = phase1;
    var b2: int = 5;
    var b3: int = 7;
    var b4: int = 11;
    var j: int = 0;
    loop(j < n) {
        var k: int = 0;
        loop(k < 4) {
            b1 = b1 + b2 - b3;
            b2 = b2 + b4;
            b3 = b3 + k;
            k = k + 1;
        };
        j = j + 1;
    };
    var phase2: int = b1 + b2 + b3 + b4;

    var c1: int = phase2;
    var c2: int = 13;
    var c3: int = 17;
    var m: int = 0;
    loop(m < n) {
        c1 = c1 + c2;
        c2 = c2 + c3;
        c3 = c3 + m;
        m = m + 1;
    };
    return c1 + c2 + c3;
};

pro[] main(): int = {
    .echo(fib(0));
    .echo(fib(1));
    .echo(fib(10));
    .echo(fib(20));
    .echo(multi_phase_loops(12));
    .echo(multi_phase_loops(25));
    return 0;
};
"#;
    let fixture = fol_testkit::TempFixture::new("phase7c_regalloc_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(&main_path, source).unwrap();
    let workspace = lowered_workspace_from_entry_path(&main_path);

    let session = BackendSession::new(workspace.clone());
    let cfg = BackendConfig {
        build_profile: BackendBuildProfile::Release,
        ..BackendConfig::default()
    };
    let mut plan = super::check_direct_eligibility(&session, &cfg).expect("eligible");
    let mut opt_ws = workspace.clone();
    let hints =
        super::opt::optimize_direct_workspace(&mut opt_ws, &mut plan, BackendBuildProfile::Release);

    // Verify `multi_phase_loops` reuses registers across non-overlapping phases and allocates RBX.
    let multi_r = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "multi_phase_loops")
        .expect("multi_phase_loops");
    let mut ctx = super::x86_64::ModuleContext::new(&opt_ws, &plan, true);
    ctx.opt_hints = hints.clone().into();
    let multi_frame = ctx.layout.frame_layout(multi_r).expect("multi frame");
    let multi_ra = super::regalloc::allocate_routine_registers(
        &mut ctx,
        multi_r,
        &multi_frame,
        multi_frame.abi.has_sret,
        &std::collections::HashSet::new(),
        hints.routines.get(&multi_r.id),
    )
    .expect("multi regalloc");
    assert!(
        multi_ra.bindings.len() > multi_ra.used_callee_regs.len(),
        "non-overlapping phases should share registers: bindings={} regs={:?}",
        multi_ra.bindings.len(),
        multi_ra.used_callee_regs
    );
    assert!(
        multi_ra
            .used_callee_regs
            .contains(&super::x86_64::emit::RBX),
        "expected RBX 5th callee-saved GPR allocation in multi_phase_loops, got {:?}",
        multi_ra.used_callee_regs
    );

    // Verify `fib` uses a lean prologue (zero RBP frame) and reuses registers cleanly.
    let fib_r = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "fib")
        .expect("fib");
    let fib_fn = super::x86_64::instr::emit_routine(&mut ctx, fib_r.id).expect("emit fib");
    let fib_uses_rbp = fib_fn.items.iter().any(|item| match item {
        asma::ir::FunctionItem::Inst(inst) => inst.operands.iter().any(|op| match op {
            asma::ir::Operand::Reg(r) => {
                r.class == asma::ir::RegClass::Gpr && r.id == super::x86_64::emit::RBP
            }
            asma::ir::Operand::Mem(m) => m.base.as_ref().is_some_and(|r| {
                r.class == asma::ir::RegClass::Gpr && r.id == super::x86_64::emit::RBP
            }),
            _ => false,
        }),
        _ => false,
    });
    assert!(
        !fib_uses_rbp,
        "fib should compact to frame_size == 0 and emit a lean prologue without RBP"
    );

    assert_all_profiles_match_expected("phase7c_liveness_rbx", source);
}

#[test]
fn diff_phase7c_xmm_regalloc_float_compute_loops() {
    let source = r#"
fun[] dot_f64(a[bor]: vec[flt[64]], b[bor]: vec[flt[64]]): flt[64] = {
    var acc: flt[64] = 0.0;
    var i: int = 0;
    var n: int = .len(a);
    loop(i < n) {
        var prod: flt[64] = a[i] * b[i];
        acc = acc + prod;
        i = i + 1;
    };
    return acc;
};

fun[] poly_f64(x: flt[64], steps: int): flt[64] = {
    var acc: flt[64] = 1.25;
    var cur: flt[64] = x;
    var i: int = 0;
    loop(i < steps) {
        var term: flt[64] = cur * 0.5;
        var next: flt[64] = acc * 0.75 + term - 0.125;
        acc = next;
        cur = -cur * 0.9;
        i = i + 1;
    };
    return acc;
};

fun[] dot_f32(a[bor]: vec[flt[32]], b[bor]: vec[flt[32]]): flt[32] = {
    var acc: flt[32] = 0.0;
    var i: int = 0;
    var n: int = .len(a);
    loop(i < n) {
        var p: flt[32] = a[i] * b[i];
        acc = acc + p;
        i = i + 1;
    };
    return acc;
};

fun[] opaque_scale(v: flt[64]): flt[64] = {
    var s: flt[64] = v;
    var k: int = 0;
    loop(k < 20) {
        s = s * 1.01 + 0.25;
        k = k + 1;
    };
    return s;
};

fun[] interleaved_float_calls(x: flt[64], y: flt[64]): flt[64] = {
    var live_across: flt[64] = x * 3.5 + y;
    var local_acc: flt[64] = 0.0;
    var i: int = 0;
    loop(i < 5) {
        local_acc = local_acc + .int_to_flt(i) * 0.5;
        i = i + 1;
    };
    var called: flt[64] = opaque_scale(local_acc);
    return live_across + called;
};

fun[] sum_nine_floats(
    a: flt[64], b: flt[64], c: flt[64], d: flt[64],
    e: flt[64], f: flt[64], g: flt[64], h: flt[64], k: flt[64]
): flt[64] = {
    var s1: flt[64] = a + b + c + d;
    var s2: flt[64] = e + f + g + h + k;
    return s1 + s2;
};

pro[] main(): int = {
    var a: vec[flt[64]] = {1.5, -2.25, 3.75, 4.125, -5.5, 6.0};
    var b: vec[flt[64]] = {0.5, 2.0, -1.5, 3.0, 2.5, -0.75};
    .echo(dot_f64([bor]a, [bor]b));
    .echo(poly_f64(1.75, 16));

    var fa: vec[flt[32]] = {1.5, -2.0, 3.25, 4.5};
    var fb: vec[flt[32]] = {2.0, 0.5, -1.0, 1.5};
    .echo(dot_f32([bor]fa, [bor]fb));

    .echo(interleaved_float_calls(2.5, -1.25));
    .echo(sum_nine_floats(1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0));
    return 0;
};
"#;
    let fixture = fol_testkit::TempFixture::new("phase7c_xmm_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(&main_path, source).unwrap();
    let workspace = lowered_workspace_from_entry_path(&main_path);

    let session = BackendSession::new(workspace.clone());
    let cfg = BackendConfig {
        build_profile: BackendBuildProfile::Release,
        ..BackendConfig::default()
    };
    let mut plan = super::check_direct_eligibility(&session, &cfg).expect("eligible");
    let mut opt_ws = workspace.clone();
    let hints =
        super::opt::optimize_direct_workspace(&mut opt_ws, &mut plan, BackendBuildProfile::Release);
    let mut ctx = super::x86_64::ModuleContext::new(&opt_ws, &plan, true);
    ctx.opt_hints = hints.clone().into();

    // Verify `dot_f64` allocates XMM6..=XMM15 and emits register-direct `addsd`/`mulsd`.
    let dot_r = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "dot_f64")
        .expect("dot_f64");
    let dot_frame = ctx.layout.frame_layout(dot_r).expect("dot frame");
    let dot_ra = super::regalloc::allocate_routine_registers(
        &mut ctx,
        dot_r,
        &dot_frame,
        dot_frame.abi.has_sret,
        &std::collections::HashSet::new(),
        hints.routines.get(&dot_r.id),
    )
    .expect("dot regalloc");
    assert!(
        !dot_ra.xmm_bindings.is_empty(),
        "expected XMM register allocation for dot_f64"
    );
    assert!(
        dot_ra
            .xmm_bindings
            .values()
            .all(|&(r, _)| (6..=15).contains(&r)),
        "XMM allocations must stay within XMM6..=XMM15, got {:?}",
        dot_ra.xmm_bindings
    );

    let dot_fn = super::x86_64::instr::emit_routine(&mut ctx, dot_r.id).expect("emit dot_f64");
    let has_reg_xmm_arith = dot_fn.items.iter().any(|item| match item {
        asma::ir::FunctionItem::Inst(inst)
            if matches!(inst.mnemonic.as_str(), "addsd" | "mulsd") =>
        {
            inst.operands.iter().all(|op| {
                matches!(
                    op,
                    asma::ir::Operand::Reg(r) if r.class != asma::ir::RegClass::Gpr && r.id >= 6
                )
            })
        }
        _ => false,
    });
    assert!(
        has_reg_xmm_arith,
        "expected register-direct XMM6..15 addsd/mulsd in dot_f64"
    );

    assert_all_profiles_match_expected("phase7c_xmm_compute", source);
}

#[test]
fn diff_phase7c_fused_vec_add_sub_lea_and_cmov_minmax() {
    let source = r#"
fun[] sum_each_vec(xs[bor]: vec[int]): int = {
    var total: int = 0;
    loop(x in xs) {
        total = total + x;
    };
    return total;
};

fun[] diff_each_vec(xs[bor]: vec[int], init: int): int = {
    var total: int = init;
    loop(x in xs) {
        total = total - x;
    };
    return total;
};

fun[] lea_arith_loop(n: int, seed: int): int = {
    var a: int = seed;
    var b: int = seed + 7;
    var i: int = 0;
    loop(i < n) {
        var c: int = a + b;
        var d: int = c + 13;
        var e: int = d - 5;
        a = b;
        b = e;
        i = i + 1;
    };
    return a + b;
};

fun[] minmax_signed(a: int, b: int): int = {
    var lo: int = .min(a, b);
    var hi: int = .max(a, b);
    return hi - lo;
};

pro[] main(): int = {
    var xs: vec[int] = {10, -25, 40, 100, -7, 33, 999};
    .echo(sum_each_vec([bor]xs));
    .echo(diff_each_vec([bor]xs, 5000));
    .echo(lea_arith_loop(10, 3));
    .echo(minmax_signed(-100, 42));
    .echo(minmax_signed(42, -100));
    .echo(.min(-9223372036854775807 - 1, 9223372036854775807));
    .echo(.max(-9223372036854775807 - 1, 9223372036854775807));
    .echo(.min(-9223372036854775807 - 1, -9223372036854775807 - 1));
    .echo(.max(9223372036854775807, 9223372036854775807));
    return 0;
};
"#;
    let fixture = fol_testkit::TempFixture::new("phase7c_peepholes_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(&main_path, source).unwrap();
    let workspace = lowered_workspace_from_entry_path(&main_path);

    let session = BackendSession::new(workspace.clone());
    let cfg_fast = BackendConfig {
        build_profile: BackendBuildProfile::ReleaseFast,
        ..BackendConfig::default()
    };
    let mut plan = super::check_direct_eligibility(&session, &cfg_fast).expect("eligible");
    let mut opt_ws = workspace.clone();
    let hints = super::opt::optimize_direct_workspace(
        &mut opt_ws,
        &mut plan,
        BackendBuildProfile::ReleaseFast,
    );
    let mut ctx_fast = super::x86_64::ModuleContext::new(&opt_ws, &plan, false);
    ctx_fast.opt_hints = hints.clone().into();

    // 1. Verify fused `add reg, [base + idx*8]` and `sub reg, [base + idx*8]`.
    let main_r = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "main")
        .expect("main");
    for (name, expected_mnem) in [("sum_each_vec", "add"), ("diff_each_vec", "sub")] {
        let r = opt_ws
            .entry_package()
            .routine_decls
            .values()
            .find(|r| r.name == name && plan.reachable_routines.contains(&r.id))
            .unwrap_or(main_r);
        let emitted = super::x86_64::instr::emit_routine(&mut ctx_fast, r.id).expect(name);
        let has_fused_sib = emitted.items.iter().any(|item| match item {
            asma::ir::FunctionItem::Inst(inst) if inst.mnemonic == expected_mnem => {
                inst.operands.len() == 2
                    && matches!(
                        &inst.operands[1],
                        asma::ir::Operand::Mem(m) if m.base.is_some() && m.index.is_some() && m.scale == 8
                    )
            }
            _ => false,
        });
        assert!(
            has_fused_sib,
            "expected fused `{expected_mnem} reg, [base + idx*8]` in {} (for {name})\nblocks={:?}\ninstrs={:?}\nhints={:?}",
            r.name,
            r.blocks,
            r.instructions,
            hints.routines.get(&r.id),
        );
    }

    // 2. Verify `lea` 3-op arithmetic in `lea_arith_loop` under ReleaseFast.
    let lea_r = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "lea_arith_loop" && plan.reachable_routines.contains(&r.id))
        .unwrap_or(main_r);
    let lea_fn = super::x86_64::instr::emit_routine(&mut ctx_fast, lea_r.id).expect("emit lea");
    let has_lea_arith = lea_fn.items.iter().any(|item| match item {
        asma::ir::FunctionItem::Inst(inst) if inst.mnemonic == "lea" => {
            matches!(
                inst.operands.get(1),
                Some(asma::ir::Operand::Mem(m))
                    if m.base.as_ref().is_some_and(|b| b.id != super::x86_64::emit::RBP)
                        && (m.index.is_some() || m.disp != 0)
            )
        }
        _ => false,
    });
    assert!(
        has_lea_arith,
        "expected 3-op `lea` arithmetic in lea_arith_loop"
    );

    // 3. Verify branchless `cmovg`/`cmovl` in `minmax_signed`.
    let mm_r = opt_ws
        .entry_package()
        .routine_decls
        .values()
        .find(|r| r.name == "minmax_signed" && plan.reachable_routines.contains(&r.id))
        .unwrap_or(main_r);
    let mm_fn = super::x86_64::instr::emit_routine(&mut ctx_fast, mm_r.id).expect("emit minmax");
    let has_cmovg = mm_fn
        .items
        .iter()
        .any(|item| matches!(item, asma::ir::FunctionItem::Inst(i) if i.mnemonic == "cmovg"));
    let has_cmovl = mm_fn
        .items
        .iter()
        .any(|item| matches!(item, asma::ir::FunctionItem::Inst(i) if i.mnemonic == "cmovl"));
    assert!(
        has_cmovg && has_cmovl,
        "expected branchless cmovg/cmovl in minmax_signed"
    );

    // 4. Verify fused `add reg, [base + idx*8]` still traps on i64::MAX + 1 overflow in Release.
    let trap_src = r#"
fun[] sum_each_trap(xs[bor]: vec[int]): int = {
    var total: int = 0;
    loop(x in xs) {
        total = total + x;
    };
    return total;
};

pro[] main(): int = {
    var xs: vec[int] = {9223372036854775807, 1};
    return sum_each_trap([bor]xs);
};
"#;
    let trap_fixture = fol_testkit::TempFixture::new("phase7c_fused_ov_trap_src");
    fs::create_dir_all(trap_fixture.path()).unwrap();
    let trap_path = trap_fixture.path().join("main.fol");
    fs::write(&trap_path, trap_src).unwrap();
    let trap_ws = lowered_workspace_from_entry_path(&trap_path);
    let (code, _, stderr) = compile_direct_with_profile(
        "phase7c_fused_ov_trap",
        &trap_ws,
        BackendBuildProfile::Release,
        &[],
    );
    assert_eq!(
        code,
        Some(101),
        "expected overflow trap exit 101 in fused vec add, stderr={stderr}"
    );
    assert!(
        stderr.contains("fol runtime fault:"),
        "expected runtime fault message on fused vec add overflow, stderr={stderr}"
    );

    // 5. Verify unsigned u64 min/max emits branchless `cmova`/`cmovb` and handles 0 vs u64::MAX.
    {
        use fol_intrinsics::intrinsic_by_canonical_name;
        use fol_lower::{
            LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate, LoweredInstr,
            LoweredInstrId, LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredOperand,
            LoweredPackage, LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine,
            LoweredRoutineId, LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType,
            LoweredTypeTable, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind};
        use fol_types::IntWidth;
        use std::collections::BTreeMap;

        let min_id = intrinsic_by_canonical_name("min")
            .expect("min intrinsic")
            .id;
        let max_id = intrinsic_by_canonical_name("max")
            .expect("max intrinsic")
            .id;
        let mut types = LoweredTypeTable::new();
        let u64_ty = types.intern_builtin(LoweredBuiltinType::Int(IntWidth::U64));
        let i64_ty = types.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let main_sig = types.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![],
            return_type: Some(i64_ty),
            error_type: None,
        }));
        let helper_sig = types.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![u64_ty, u64_ty],
            return_type: Some(u64_ty),
            error_type: None,
        }));

        let mut u_minmax =
            LoweredRoutine::new(LoweredRoutineId(1), "u64_minmax_diff", LoweredBlockId(0));
        u_minmax.signature = Some(helper_sig);
        let la = u_minmax.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(u64_ty),
            name: Some("a".into()),
        });
        let lb = u_minmax.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(u64_ty),
            name: Some("b".into()),
        });
        let lmin = u_minmax.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(u64_ty),
            name: None,
        });
        let lmax = u_minmax.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(u64_ty),
            name: None,
        });
        let ldiff = u_minmax.locals.push(LoweredLocal {
            id: LoweredLocalId(4),
            type_id: Some(u64_ty),
            name: None,
        });
        u_minmax.params = vec![la, lb];
        let h0 = u_minmax.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(lmin),
            kind: LoweredInstrKind::RuntimeHook {
                intrinsic: min_id,
                args: vec![la, lb],
                error_type: None,
            },
        });
        let h1 = u_minmax.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(lmax),
            kind: LoweredInstrKind::RuntimeHook {
                intrinsic: max_id,
                args: vec![la, lb],
                error_type: None,
            },
        });
        let h2 = u_minmax.instructions.push(LoweredInstr {
            id: LoweredInstrId(2),
            result: Some(ldiff),
            kind: LoweredInstrKind::BinaryOp {
                op: fol_lower::LoweredBinaryOp::Sub,
                left: lmax,
                right: lmin,
            },
        });
        u_minmax.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![h0, h1, h2],
            terminator: Some(LoweredTerminator::Return { value: Some(ldiff) }),
        });

        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(main_sig);
        let c_hi = main.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(u64_ty),
            name: None,
        });
        let c_lo = main.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(u64_ty),
            name: None,
        });
        let r_u = main.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(u64_ty),
            name: None,
        });
        let c_exp = main.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(u64_ty),
            name: None,
        });
        let r_ok = main.locals.push(LoweredLocal {
            id: LoweredLocalId(4),
            type_id: Some(u64_ty),
            name: None,
        });
        let r_i = main.locals.push(LoweredLocal {
            id: LoweredLocalId(5),
            type_id: Some(i64_ty),
            name: None,
        });
        let m0 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(c_hi),
            kind: LoweredInstrKind::Const(LoweredOperand::UInt(u64::MAX as u128)),
        });
        let m1 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(c_lo),
            kind: LoweredInstrKind::Const(LoweredOperand::UInt(5)),
        });
        let m2 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(2),
            result: Some(r_u),
            kind: LoweredInstrKind::Call {
                callee: LoweredRoutineId(1),
                args: vec![c_hi, c_lo],
                error_type: None,
            },
        });
        let m3 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(3),
            result: Some(c_exp),
            kind: LoweredInstrKind::Const(LoweredOperand::UInt((u64::MAX - 5) as u128)),
        });
        let m4 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(4),
            result: Some(r_ok),
            kind: LoweredInstrKind::BinaryOp {
                op: fol_lower::LoweredBinaryOp::Sub,
                left: r_u,
                right: c_exp,
            },
        });
        let m5 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(5),
            result: Some(r_i),
            kind: LoweredInstrKind::Cast {
                operand: r_ok,
                target_type: i64_ty,
            },
        });
        main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![m0, m1, m2, m3, m4, m5],
            terminator: Some(LoweredTerminator::Return { value: Some(r_i) }),
        });

        let pkg_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/phase7c_unsigned_minmax".to_string(),
            display_name: "app".to_string(),
        };
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), pkg_id.clone());
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        pkg.routine_decls.insert(LoweredRoutineId(1), u_minmax);
        let mut pkgs = BTreeMap::new();
        pkgs.insert(pkg_id.clone(), pkg);
        let u_ws = LoweredWorkspace::new(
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

        let u_sess = BackendSession::new(u_ws.clone());
        let u_plan =
            super::check_direct_eligibility(&u_sess, &cfg_fast).expect("u64 minmax eligible");
        let mut u_ctx = super::x86_64::ModuleContext::new(&u_ws, &u_plan, true);
        let u_fn = super::x86_64::instr::emit_routine(&mut u_ctx, LoweredRoutineId(1))
            .expect("emit u64 minmax");
        let has_cmova = u_fn
            .items
            .iter()
            .any(|item| matches!(item, asma::ir::FunctionItem::Inst(i) if i.mnemonic == "cmova"));
        let has_cmovb = u_fn
            .items
            .iter()
            .any(|item| matches!(item, asma::ir::FunctionItem::Inst(i) if i.mnemonic == "cmovb"));
        assert!(
            has_cmova && has_cmovb,
            "expected branchless cmova/cmovb for unsigned min/max"
        );

        let (u_code, _, u_err) = compile_direct_with_profile(
            "phase7c_u64_minmax",
            &u_ws,
            BackendBuildProfile::Release,
            &[],
        );
        assert_eq!(
            u_code,
            Some(0),
            "u64 min/max with u64::MAX must return 0, stderr={u_err}"
        );
    }

    assert_all_profiles_match_expected("phase7c_peepholes", source);
}

#[test]
fn diff_phase7c_review_regressions() {
    let source = r#"
typ Payload: ent = {
    con Items: vec[int];
    con Empty;
};

fun[] take_vec_and_float(v: vec[int], x: flt[64]): flt[64] = {
    var acc: flt[64] = x;
    var i: int = 0;
    var n: int = .len(v);
    loop(i < n) {
        acc = acc + .int_to_flt(v[i]) * 0.25;
        i = i + 1;
    };
    return acc;
};

fun[] reg1_pre_call_clone_preserves_last_use_xmm(xs[bor]: vec[int], a: flt[64], b: flt[64]): flt[64] = {
    var local_v: vec[int] = xs;
    var last_x: flt[64] = a * 2.5 + b - 0.75;
    var r1: flt[64] = take_vec_and_float(local_v, last_x);
    var last_y: flt[64] = a - b * 1.5;
    var r2: flt[64] = take_vec_and_float(local_v, last_y);
    return r1 + r2;
};

fun[] reg2_hoisted_index_plus_const(xs[bor]: vec[int]): int = {
    var acc: int = 0;
    var i: int = 0;
    var n: int = .len(xs);
    loop(i < n) {
        acc = acc + (xs[i] + 1);
        acc = acc + (2 + xs[i]);
        acc = acc + (xs[i] - 3);
        i = i + 1;
    };
    return acc;
};

fun[] reg4_live_float_across_entry_switch_payload_clone(e: Payload, x: flt[64]): flt[64] = {
    var live_f: flt[64] = x * 4.5 - 1.25;
    var live_g: flt[64] = x + 7.75;
    var extra: flt[64] = 0.0;
    when (e) {
        is(Payload::Items(v)) {
            var i: int = 0;
            var n: int = .len(v);
            loop(i < n) {
                extra = extra + .int_to_flt(v[i]);
                i = i + 1;
            };
        }
        is(Payload::Empty) {
            extra = -3.5;
        }
    };
    return live_f + live_g + extra;
};

pro[] main(): int = {
    var[mut] xs: vec[int] = {10, 20, 30, 40, 50, 60, 70, 80};
    .echo(reg1_pre_call_clone_preserves_last_use_xmm([bor]xs, 3.5, 1.25));
    .echo(reg2_hoisted_index_plus_const([bor]xs));

    var p1: Payload = Payload::Items({1, 2, 3, 4, 5, 6, 7, 8});
    var p2: Payload = Payload::Empty;
    .echo(reg4_live_float_across_entry_switch_payload_clone(p1, 1.5));
    .echo(reg4_live_float_across_entry_switch_payload_clone(p2, 1.5));
    return 0;
};
"#;
    let fixture = fol_testkit::TempFixture::new("phase7c_review_reg_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let main_path = fixture.path().join("main.fol");
    fs::write(&main_path, source).unwrap();
    let workspace = lowered_workspace_from_entry_path(&main_path);

    let session = BackendSession::new(workspace.clone());
    let cfg = BackendConfig {
        build_profile: BackendBuildProfile::Release,
        ..BackendConfig::default()
    };
    let plan = super::check_direct_eligibility(&session, &cfg).expect("eligible");
    let mut ctx = super::x86_64::ModuleContext::new(&workspace, &plan, true);
    for (rname, forbidden_locals) in [
        (
            "reg1_pre_call_clone_preserves_last_use_xmm",
            &["last_x", "last_y"][..],
        ),
        (
            "reg4_live_float_across_entry_switch_payload_clone",
            &["live_f", "live_g"][..],
        ),
    ] {
        let r = workspace
            .entry_package()
            .routine_decls
            .values()
            .find(|r| r.name == rname)
            .expect(rname);
        let frame = ctx.layout.frame_layout(r).expect("frame");
        let ra = super::regalloc::allocate_routine_registers(
            &mut ctx,
            r,
            &frame,
            frame.abi.has_sret,
            &std::collections::HashSet::new(),
            None,
        )
        .expect("regalloc");
        for &lname in forbidden_locals {
            let lid = r
                .locals
                .iter()
                .find(|l| l.name.as_deref() == Some(lname))
                .unwrap_or_else(|| panic!("missing local {lname} in {rname}"))
                .id;
            assert!(
                ra.xmm_of(lid).is_none(),
                "local '{lname}' in '{rname}' must not be allocated to caller-saved XMM, got {:?}",
                ra.xmm_of(lid)
            );
        }
    }

    assert_all_profiles_match_expected("phase7c_review_regressions", source);

    // Regression #3: BinaryOp::Eq on `set[int]` and IntrinsicCall::eq on `map[int, int]`
    // must treat the comparison as clobbering XMM so live float locals stay on the stack.
    {
        use fol_intrinsics::intrinsic_by_canonical_name;
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal,
            LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId,
            LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
            LoweredSourceMap, LoweredSourceUnit, LoweredTerminator, LoweredType, LoweredTypeTable,
            LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind, SourceUnitId};
        use fol_types::{FloatWidth, IntWidth};
        use std::collections::BTreeMap;

        let eq_intr = intrinsic_by_canonical_name("eq").expect("eq intrinsic").id;
        let mut types = LoweredTypeTable::new();
        let i64_ty = types.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let f64_ty = types.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let bool_ty = types.intern_builtin(LoweredBuiltinType::Bool);
        let set_ty = types.intern(LoweredType::Set {
            member_types: vec![i64_ty],
        });
        let map_ty = types.intern(LoweredType::Map {
            key_type: i64_ty,
            value_type: i64_ty,
        });
        let main_sig = types.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![],
            return_type: Some(i64_ty),
            error_type: None,
        }));

        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(main_sig);
        main.source_unit_id = Some(SourceUnitId(0));
        let l_c1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(i64_ty),
            name: None,
        });
        let l_c2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(i64_ty),
            name: None,
        });
        let l_s1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(set_ty),
            name: Some("s1".into()),
        });
        let l_s2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(set_ty),
            name: Some("s2".into()),
        });
        let l_m1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(4),
            type_id: Some(map_ty),
            name: Some("m1".into()),
        });
        let l_m2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(5),
            type_id: Some(map_ty),
            name: Some("m2".into()),
        });
        let l_f1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(6),
            type_id: Some(f64_ty),
            name: Some("live_f1".into()),
        });
        let l_f2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(7),
            type_id: Some(f64_ty),
            name: Some("live_f2".into()),
        });
        let l_eq_s = main.locals.push(LoweredLocal {
            id: LoweredLocalId(8),
            type_id: Some(bool_ty),
            name: None,
        });
        let l_eq_m = main.locals.push(LoweredLocal {
            id: LoweredLocalId(9),
            type_id: Some(bool_ty),
            name: None,
        });
        let l_fsum = main.locals.push(LoweredLocal {
            id: LoweredLocalId(10),
            type_id: Some(f64_ty),
            name: None,
        });
        let l_fint = main.locals.push(LoweredLocal {
            id: LoweredLocalId(11),
            type_id: Some(i64_ty),
            name: None,
        });
        let l_b1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(12),
            type_id: Some(i64_ty),
            name: None,
        });
        let l_b2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(13),
            type_id: Some(i64_ty),
            name: None,
        });
        let l_t1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(14),
            type_id: Some(i64_ty),
            name: None,
        });
        let l_t2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(15),
            type_id: Some(i64_ty),
            name: None,
        });
        let l_exp = main.locals.push(LoweredLocal {
            id: LoweredLocalId(16),
            type_id: Some(i64_ty),
            name: None,
        });
        let l_ret = main.locals.push(LoweredLocal {
            id: LoweredLocalId(17),
            type_id: Some(i64_ty),
            name: None,
        });

        let instrs = vec![
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l_c1),
                kind: LoweredInstrKind::Const(LoweredOperand::Int(7)),
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(1),
                result: Some(l_c2),
                kind: LoweredInstrKind::Const(LoweredOperand::Int(11)),
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(2),
                result: Some(l_s1),
                kind: LoweredInstrKind::ConstructSet {
                    type_id: set_ty,
                    members: vec![l_c1],
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(3),
                result: Some(l_s2),
                kind: LoweredInstrKind::ConstructSet {
                    type_id: set_ty,
                    members: vec![l_c1],
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(4),
                result: Some(l_m1),
                kind: LoweredInstrKind::ConstructMap {
                    type_id: map_ty,
                    entries: vec![(l_c1, l_c2)],
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(5),
                result: Some(l_m2),
                kind: LoweredInstrKind::ConstructMap {
                    type_id: map_ty,
                    entries: vec![(l_c1, l_c2)],
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(6),
                result: Some(l_f1),
                kind: LoweredInstrKind::Const(LoweredOperand::Float(12.5f64.to_bits())),
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(7),
                result: Some(l_f2),
                kind: LoweredInstrKind::Const(LoweredOperand::Float(29.5f64.to_bits())),
            }),
            // BinaryOp::Eq on Set while l_f1, l_f2 are live.
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(8),
                result: Some(l_eq_s),
                kind: LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Eq,
                    left: l_s1,
                    right: l_s2,
                },
            }),
            // IntrinsicCall::eq on Map while l_f1, l_f2 are live.
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(9),
                result: Some(l_eq_m),
                kind: LoweredInstrKind::IntrinsicCall {
                    intrinsic: eq_intr,
                    args: vec![l_m1, l_m2],
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(10),
                result: Some(l_fsum),
                kind: LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_f1,
                    right: l_f2,
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(11),
                result: Some(l_fint),
                kind: LoweredInstrKind::Cast {
                    operand: l_fsum,
                    target_type: i64_ty,
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(12),
                result: Some(l_b1),
                kind: LoweredInstrKind::Cast {
                    operand: l_eq_s,
                    target_type: i64_ty,
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(13),
                result: Some(l_b2),
                kind: LoweredInstrKind::Cast {
                    operand: l_eq_m,
                    target_type: i64_ty,
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(14),
                result: Some(l_t1),
                kind: LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_fint,
                    right: l_b1,
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(15),
                result: Some(l_t2),
                kind: LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_t1,
                    right: l_b2,
                },
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(16),
                result: Some(l_exp),
                kind: LoweredInstrKind::Const(LoweredOperand::Int(44)),
            }),
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(17),
                result: Some(l_ret),
                kind: LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Sub,
                    left: l_t2,
                    right: l_exp,
                },
            }),
        ];
        main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: instrs,
            terminator: Some(LoweredTerminator::Return { value: Some(l_ret) }),
        });

        let pkg_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/phase7c_reg3_set_map_cmp".to_string(),
            display_name: "app".to_string(),
        };
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), pkg_id.clone());
        pkg.source_units.push(LoweredSourceUnit {
            source_unit_id: SourceUnitId(0),
            path: "main.fol".to_string(),
            package: "app".to_string(),
            namespace: "app".to_string(),
        });
        pkg.routines.push(LoweredRoutineId(0));
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        let mut pkgs = BTreeMap::new();
        pkgs.insert(pkg_id.clone(), pkg);
        let m_ws = LoweredWorkspace::new(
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

        let m_sess = BackendSession::new(m_ws.clone());
        let m_plan = super::check_direct_eligibility(&m_sess, &cfg).expect("set/map cmp eligible");
        let mut m_ctx = super::x86_64::ModuleContext::new(&m_ws, &m_plan, true);
        let m_r = m_ws
            .entry_package()
            .routine_decls
            .get(&LoweredRoutineId(0))
            .unwrap();
        let m_frame = m_ctx.layout.frame_layout(m_r).expect("m_frame");
        let m_ra = super::regalloc::allocate_routine_registers(
            &mut m_ctx,
            m_r,
            &m_frame,
            m_frame.abi.has_sret,
            &std::collections::HashSet::new(),
            None,
        )
        .expect("m_ra");
        assert!(
            m_ra.xmm_of(l_f1).is_none() && m_ra.xmm_of(l_f2).is_none(),
            "float locals live across Set/Map comparison must not be allocated to caller-saved XMM"
        );

        let (dbg_out, expected) =
            run_workspace_and_expected("phase7c_reg3_set_map_cmp", m_ws.clone(), &[]);
        let rel_out = compile_direct_with_profile(
            "phase7c_reg3_set_map_cmp",
            &m_ws,
            BackendBuildProfile::Release,
            &[],
        );
        let fast_out = compile_direct_with_profile(
            "phase7c_reg3_set_map_cmp",
            &m_ws,
            BackendBuildProfile::ReleaseFast,
            &[],
        );
        assert_eq!(dbg_out, expected);
        assert_eq!(rel_out, expected);
        assert_eq!(fast_out, expected);
        assert_eq!(dbg_out.0, Some(0));
    }
}

#[test]
fn diff_phase5d2_str_bytes_chars_utf8_ct_and_parse_flt_strict() {
    assert_matches_expected(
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
    assert_matches_expected_with_args(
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
    assert_matches_expected(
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

    let (direct_out, expected) = run_with_std_and_expected("diff_p5d2_std_fast", &entry, &[]);
    assert_eq!(
        direct_out, expected,
        "std hash/codec fast-path parity mismatch:\n  DirectDev = {direct_out:?}\n  expected  = {expected:?}"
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
        build_profile: BackendBuildProfile::Release,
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
    assert_eq!(rel_out, expected);
}

#[test]
fn diff_phase5d3_atomics_time_env_and_diagnostics() {
    assert_matches_expected(
        "diff_p5d3_atomics_time_env_diag",
        r#"
pro[] main(): int = {
    var h: int = .atomic_new(10);
    .echo(.atomic_load(h));
    .echo(.atomic_store(h, 25));
    .echo(.atomic_load(h));
    .echo(.atomic_add(h, 17));
    .echo(.atomic_load(h));
    .echo(.atomic_cas(h, 99, 100));
    .echo(.atomic_cas(h, 42, 77));
    .echo(.atomic_load(h));

    var ts: int = 1700000000000;
    var parts: vec[int] = .time_parts(ts);
    .echo(.len(parts));
    .echo(parts[0]);
    .echo(parts[1]);
    .echo(parts[2]);
    .echo(.time_from_parts(parts) == ts);
    var tz: int = .tz_offset_sec(ts);
    .echo(tz >= -64800 and tz <= 64800);

    .set_env_var("FOL_P5D3_DIFF_ENV", "present_5d3");
    var vars: vec[str] = .env_vars();
    var[mut] found_env: bol = false;
    var[mut] i: int = 0;
    while (i < .len(vars)) {
        if (vars[i] == "FOL_P5D3_DIFF_ENV=present_5d3") {
            found_env = true;
        }
        i = i + 1;
    }
    .echo(found_env);
    .unset_env_var("FOL_P5D3_DIFF_ENV");

    var missing_rc: int = .file_open("/nonexistent_fol_p5d3_dir/missing.txt", 0);
    .echo(missing_rc < 0);
    .echo(.os_error_kind() > 0);
    .echo(.len(.os_error()) > 0);

    var bt: str = .backtrace();
    .echo(.len(bt) >= 0);

    // Discarded return values for str- and vec-returning hooks
    .os_error();
    .backtrace();
    .env_vars();
    .time_parts(ts);
    return 0;
};
"#,
    );
}

#[test]
fn diff_phase5d3_fs_handles_posix_fs_and_sys() {
    let dir_fixture = fol_testkit::TempFixture::new("diff_p5d3_fs_sandbox");
    fs::create_dir_all(dir_fixture.path()).expect("sandbox dir");
    let base = dir_fixture.path().to_string_lossy().into_owned();
    assert_matches_expected_with_args(
        "diff_p5d3_fs_posix_sys",
        r#"
pro[] main(): int = {
    var base: str = .arg_at(0);
    var work: str = base + "/p5d3_work";
    .remove_dir_all(work);
    .echo(.make_dir(work));

    var tf_global: str = .temp_file("fol_p5d3_");
    .echo(.len(tf_global) > 0);
    .echo(.file_exists(tf_global));
    .echo(.remove_file(tf_global));

    var tf_in: str = .temp_file_in(work, "item_");
    .echo(.len(tf_in) > 0);
    .echo(.file_exists(tf_in));
    .echo(.remove_file(tf_in));

    var fpath: str = work + "/data.bin";
    var fd: int = .file_open(fpath, 3);
    .echo(fd > 0);
    var payload: vec[u8] = .str_bytes("abcdef0123");
    .echo(.file_write(fd, payload));
    .echo(.file_flush(fd));
    .echo(.file_sync(fd));
    .echo(.file_seek(fd, 0, 0));
    var rd: vec[u8] = .file_read(fd, 6);
    .echo(.str_from_bytes(rd));
    var patch: vec[u8] = .str_bytes("XY");
    .echo(.file_pwrite(fd, 2, patch));
    var prd: vec[u8] = .file_pread(fd, 0, 6);
    .echo(.str_from_bytes(prd));
    var fdst: vec[int] = .fd_stat(fd);
    .echo(.len(fdst) >= 4);
    .echo(fdst[0] > 0);
    .echo(.fd_truncate(fd, 8));
    .echo(.file_close(fd));

    var st: vec[int] = .file_stat(fpath, true);
    .echo(.len(st) >= 4);
    .echo(st[0] == fdst[0]);
    .echo(.file_truncate(fpath, 6));
    .echo(.file_size(fpath));

    .echo(.set_permissions(fpath, 420));
    var perms: int = .permissions(fpath);
    .echo(perms == 420);
    var rp: str = .realpath(fpath);
    .echo(.len(rp) > 0);

    var hlink: str = work + "/hard.bin";
    var slink: str = work + "/sym.bin";
    .echo(.file_hard_link(fpath, hlink));
    .echo(.make_symlink(fpath, slink));
    .echo(.file_is_link(slink));
    .echo(.file_is_link(hlink));
    .echo(.read_link(slink) == fpath);

    var entries: vec[str] = .dir_entries(work);
    .echo(.len(entries));
    var listing: str = .dir_list(work);
    .echo(.len(listing) > 0);

    var uname: vec[str] = .sys_uname();
    .echo(.len(uname) >= 3);
    .echo(.len(uname[0]) > 0);
    .echo(.len(.sys_hostname()) > 0);
    .echo(.sys_conf(1) >= 4096);
    .echo(.process_ppid() > 0);
    var pids: vec[int] = .process_ids();
    .echo(.len(pids) == 4);

    // Discarded return values on str/vec hooks
    .dir_list(work);
    .dir_entries(work);
    .sys_uname();
    .process_ids();

    .echo(.remove_dir_all(work));
    .echo(.file_exists(work));
    return 0;
};
"#,
        &[base.as_str()],
    );
}

#[test]
fn diff_phase5d3_pipes_proc_poll_epoll_eventfd_shm_and_tcp() {
    assert_matches_expected(
        "diff_p5d3_ipc_proc_shm_tcp",
        r#"
pro[] main(): int = {
    // Pipes + fd_write / fd_poll / fd_read / fd_close
    var pfds: vec[int] = .pipe_open();
    .echo(.len(pfds));
    var pr: int = pfds[0];
    var pw: int = pfds[1];
    var msg: vec[u8] = .str_bytes("pipe_ok");
    .echo(.fd_write(pw, msg));
    var ph: vec[int] = { pr };
    var pe: vec[int] = { 1 };
    var prdy: vec[int] = .fd_poll(ph, pe, 1000);
    .echo(.len(prdy));
    .echo(prdy[0] > 0);
    var got: vec[u8] = .fd_read(pr, 32);
    .echo(.str_from_bytes(got));
    .echo(.tty_isatty(pr));
    .echo(.fd_set_nonblock(pr, false));
    .echo(.fd_close(pr));
    .echo(.fd_close(pw));

    // run_capture + run_input (6 flat GPR args)
    var cap_args: vec[str] = { "-c", "printf cap_out" };
    var cap: vec[str] = .run_capture("/bin/sh", cap_args);
    .echo(.len(cap) >= 3);
    .echo(cap[0]);
    .echo(cap[1]);
    var inp_args: vec[str] = { "-c", "cat" };
    var inp: vec[str] = .run_input("/bin/sh", inp_args, "stdin_hello");
    .echo(inp[0]);
    .echo(inp[1]);
    .run_input("/bin/sh", inp_args, "discarded");

    // child_spawn + child_wait + child_wait_info + child_spawn_ex (8 flat GPR args -> stack spill!)
    var sp_args: vec[str] = { "-c", "exit 5" };
    var ch1: int = .child_spawn("/bin/sh", sp_args);
    .echo(ch1 > 0);
    .echo(.child_wait(ch1));

    var wi_args: vec[str] = { "-c", "exit 9" };
    var ch_wi: int = .child_spawn("/bin/sh", wi_args);
    .echo(ch_wi > 0);
    var winfo: vec[int] = .child_wait_info(ch_wi, true);
    .echo(.len(winfo));
    .echo(winfo[0]);
    .echo(winfo[1]);

    var ex_pipe: vec[int] = .pipe_open();
    var ex_r: int = ex_pipe[0];
    var ex_w: int = ex_pipe[1];
    var ex_args: vec[str] = { "-c", "printf $FOL_EX_VAL" };
    var ex_env: vec[str] = { "FOL_EX_VAL=spill8_ok" };
    var ex_streams: vec[int] = { -1, ex_w, -1 };
    var ch2: int = .child_spawn_ex("/bin/sh", ex_args, "/tmp", ex_env, ex_streams, 0);
    .echo(ch2 > 0);
    .echo(.fd_close(ex_w));
    .echo(.child_wait(ch2));
    var ex_out: vec[u8] = .fd_read(ex_r, 64);
    .echo(.str_from_bytes(ex_out));
    .echo(.fd_close(ex_r));

    // eventfd + epoll
    var efd: int = .eventfd_open(0);
    .echo(efd > 0);
    var ep: int = .epoll_open();
    .echo(ep > 0);
    .echo(.epoll_ctl(ep, 1, efd, 1));
    .echo(.eventfd_signal(efd, 3));
    var evs: vec[int] = .epoll_wait(ep, 4, 1000);
    .echo(.len(evs) >= 2);
    .echo(evs[0] == efd);
    .echo(.eventfd_read(efd));
    .echo(.fd_close(ep));
    .echo(.fd_close(efd));

    // unix_socketpair
    var spair: vec[int] = .unix_socketpair(1);
    .echo(.len(spair));
    var umsg: vec[u8] = .str_bytes("ux");
    .echo(.fd_write(spair[0], umsg));
    var ugot: vec[u8] = .fd_read(spair[1], 8);
    .echo(.str_from_bytes(ugot));
    .echo(.fd_close(spair[0]));
    .echo(.fd_close(spair[1]));

    // memfd + mmap_open + mmap_write_u32/read_u32 + mmap_fill_rect_u32 (7 args) + mmap_blit_alpha (9 args)
    var mfd: int = .memfd_create("fol_p5d3_shm", 4096);
    .echo(mfd > 0);
    var map: int = .mmap_open(mfd, 0, 4096, 3, true);
    .echo(map > 0);
    .echo(.mmap_write_u32(map, 0, 123456));
    .echo(.mmap_read_u32(map, 0));
    .echo(.mmap_fill_rect_u32(map, 16, 1, 1, 2, 2, 305419896));
    .echo(.mmap_read_u32(map, (1 * 16 + 1) * 4));
    .echo(.mmap_read_u32(map, (2 * 16 + 2) * 4));
    var alpha: vec[u8] = { 255, 0, 0, 255 };
    .echo(.mmap_blit_alpha(map, 16, 4, 1, 2, 2, alpha, 16711680, 255));
    .echo(.mmap_read_u32(map, (1 * 16 + 4) * 4));
    .echo(.mmap_read_u32(map, (1 * 16 + 5) * 4));
    .echo(.mmap_read_u32(map, (2 * 16 + 5) * 4));
    .echo(.mmap_close(map));
    .echo(.fd_close(mfd));

    // TCP loopback
    var srv: int = .tcp_listen("127.0.0.1:0");
    .echo(srv > 0);
    var addr: str = .tcp_local_addr(srv);
    .echo(.len(addr) > 0);
    var cli: int = .tcp_connect(addr);
    .echo(cli > 0);
    var acc: int = .tcp_accept(srv);
    .echo(acc > 0);
    .echo(.tcp_set_nodelay(cli, true));
    .echo(.tcp_write(cli, "hello_tcp"));
    .echo(.tcp_read(acc));
    .echo(.tcp_close(cli));
    .echo(.tcp_close(acc));
    .echo(.tcp_close(srv));
    return 0;
};
"#,
    );
}

#[test]
fn diff_phase5e2_relation_values_globals_each_eq_and_clone_drop() {
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected(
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
    assert_matches_expected("diff_p5e2_calls_debug", source);

    // Also verify Release profile keeps clause-called small functions alive after inlining.
    let fixture = fol_testkit::TempFixture::new("diff_p5e2_calls_rel_src");
    fs::create_dir_all(fixture.path()).expect("src dir");
    let entry = fixture.path().join("main.fol");
    fs::write(&entry, source).expect("write source");
    let ws = lowered_workspace_from_entry_path(&entry);
    let (_, expected) = run_workspace_and_expected("diff_p5e2_calls_cmp", ws.clone(), &[]);
    let rel_out = compile_direct_with_profile(
        "diff_p5e2_calls_release",
        &ws,
        BackendBuildProfile::Release,
        &[],
    );
    assert_eq!(rel_out, expected);
}

#[test]
fn diff_phase5e2_parameterized_instantiated_and_fixture_suite() {
    assert_matches_expected(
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

    assert_example_matches_expected("diff_p5e2_family_tree", "test/logic/accept/family_tree.fol");
    assert_example_matches_expected(
        "diff_p5e2_reachability",
        "test/logic/accept/reachability.fol",
    );
    assert_example_matches_expected("diff_p5e2_lonely", "test/logic/accept/lonely.fol");
    assert_example_matches_expected(
        "diff_p5e2_breaking_call",
        "test/logic/accept/breaking_call.fol",
    );
    assert_example_matches_expected("diff_p5e2_opt_call", "test/logic/accept/opt_call.fol");
    assert_example_matches_expected(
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
    let (direct_out, expected) = run_and_expected("diff_p5e2_imported_relations", &entry, &[]);
    assert_eq!(direct_out, expected);
    assert_eq!(direct_out.0, Some(0));

    assert_example_matches_expected(
        "diff_p5e2_proven_logic_showcase",
        "test/apps/showcases/proven_logic/src/main.fol",
    );
}

#[test]
fn diff_phase5e2_column_types_and_narrow_widths() {
    assert_matches_expected(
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

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn direct_foreign_call_libm_scalars_handles_records_buffers_and_cstrings() {
    use fol_build::link_plan::{NativeLinkAtom, NativeLinkPlan};
    use fol_build::native::{NativeArtifactKind, NativeLinkMode};
    use fol_intrinsics::intrinsic_by_canonical_name;
    use fol_lower::{
        ForeignCallbacks, LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
        LoweredEntryCandidate, LoweredForeignCall, LoweredInstr, LoweredInstrId, LoweredInstrKind,
        LoweredLinearKind, LoweredLocal, LoweredLocalId, LoweredOperand, LoweredPackage,
        LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId,
        LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeId,
        LoweredTypeTable, LoweredWorkspace,
    };
    use fol_types::{FloatWidth, IntWidth, ResolvedTarget};
    use std::collections::BTreeMap;

    let fixture = fol_testkit::TempFixture::new("direct_ffi_all");
    fs::create_dir_all(fixture.path()).unwrap();

    // Compile static C library (.a).
    let static_c = fixture.path().join("ffi_static.c");
    let static_o = fixture.path().join("ffi_static.o");
    let static_a = fixture.path().join("libfol_ffi_static.a");
    fs::write(
        &static_c,
        r#"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

int64_t ffi_sum_10_ints(
    int64_t a0, int64_t a1, int64_t a2, int64_t a3, int64_t a4,
    int64_t a5, int64_t a6, int64_t a7, int64_t a8, int64_t a9) {
    return a0 + a1*2 + a2*3 + a3*4 + a4*5 + a5*6 + a6*7 + a7*8 + a8*9 + a9*10;
}

double ffi_sum_10_doubles(
    double d0, double d1, double d2, double d3, double d4,
    double d5, double d6, double d7, double d8, double d9) {
    return d0 + d1 + d2 + d3 + d4 + d5 + d6 + d7 + d8 + d9;
}

typedef struct {
    int32_t tag;
    double weight;
} SmallPair;

SmallPair ffi_make_small(int32_t tag, double weight) {
    SmallPair p;
    p.tag = tag;
    p.weight = weight;
    return p;
}

double ffi_read_small_val(SmallPair p) {
    return (double)p.tag + p.weight;
}

void ffi_mutate_small_ptr(SmallPair *p, int32_t delta) {
    p->tag += delta;
    p->weight *= 2.0;
}

typedef struct {
    int64_t a;
    double b;
    int64_t c;
    double d;
} BigQuad;

BigQuad ffi_make_big(int64_t a, double b, int64_t c, double d) {
    BigQuad q = { a, b, c, d };
    return q;
}

int64_t ffi_sum_big_val(BigQuad q) {
    return q.a + (int64_t)q.b + q.c + (int64_t)q.d;
}

typedef struct {
    int64_t value;
} HandleBox;

void *ffi_handle_new(int64_t v) {
    HandleBox *b = (HandleBox *)malloc(sizeof(HandleBox));
    b->value = v;
    return (void *)b;
}

void *ffi_handle_try_new(int64_t v) {
    if (v < 0) return NULL;
    return ffi_handle_new(v);
}

int64_t ffi_handle_get(const void *h) {
    return ((const HandleBox *)h)->value;
}

void ffi_handle_free(void *h) {
    free(h);
}

int64_t ffi_buf_sum_and_scale(int64_t *ptr, size_t len, int64_t factor) {
    int64_t total = 0;
    for (size_t i = 0; i < len; ++i) {
        ptr[i] *= factor;
        total += ptr[i];
    }
    return total;
}

typedef struct {
    uint8_t r;
    uint8_t g;
    uint8_t b;
} Rgb3;

Rgb3 ffi_invert_rgb3(Rgb3 c) {
    Rgb3 out = { (uint8_t)(255 - c.r), (uint8_t)(255 - c.g), (uint8_t)(255 - c.b) };
    return out;
}

double ffi_sum_small_pairs(const SmallPair *arr, size_t len) {
    double acc = 0.0;
    for (size_t i = 0; i < len; ++i) {
        acc += (double)arr[i].tag + arr[i].weight;
    }
    return acc;
}

static const int64_t FFI_STATIC_INT = 1234;

const int64_t *ffi_static_int_ptr(void) {
    return &FFI_STATIC_INT;
}

int64_t ffi_read_raw_ptr(const int64_t *p) {
    if (p == NULL) return -999;
    return *p;
}

BigQuad ffi_transform_big_alias(const BigQuad *in) {
    BigQuad out;
    out.a = in->c + 1;
    out.b = in->d + 2.0;
    out.c = in->a + 3;
    out.d = in->b + 4.0;
    return out;
}

int64_t ffi_raw_bytes_check(const uint8_t *ptr, int64_t expected_first) {
    if (ptr == NULL) return -1;
    return ((int64_t)ptr[0] == expected_first) ? 1 : 0;
}
"#,
    )
    .unwrap();
    let st = Command::new("cc")
        .args(["-O2", "-c"])
        .arg(&static_c)
        .arg("-o")
        .arg(&static_o)
        .status()
        .expect("cc static");
    assert!(st.success(), "cc -c ffi_static.c failed");
    let st = Command::new("ar")
        .args(["rcs"])
        .arg(&static_a)
        .arg(&static_o)
        .status()
        .expect("ar rcs");
    assert!(st.success(), "ar rcs failed");

    // Compile shared C library (.so).
    let shared_c = fixture.path().join("ffi_shared.c");
    let shared_so = fixture.path().join("libfol_ffi_shared.so");
    fs::write(
        &shared_c,
        r#"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

int64_t ffi_cstr_len_and_hash(const char *s) {
    size_t n = strlen(s);
    int64_t acc = (int64_t)n * 1000;
    for (size_t i = 0; i < n; ++i) {
        acc += (unsigned char)s[i];
    }
    return acc;
}

const char *ffi_greeting(int64_t which) {
    if (which == 0) return NULL;
    return "hello-from-c";
}

const char *ffi_strchr_suffix(const char *s, int64_t ch) {
    return strchr(s, (int)ch);
}
"#,
    )
    .unwrap();
    let st = Command::new("cc")
        .args(["-O2", "-shared", "-fPIC"])
        .arg(&shared_c)
        .arg("-o")
        .arg(&shared_so)
        .status()
        .expect("cc shared");
    assert!(st.success(), "cc -shared ffi_shared.c failed");

    // Build LoweredWorkspace exercising every C-FFI marshaling mode.
    let mut table = LoweredTypeTable::new();
    let t_i64 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
    let t_i32 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I32)));
    let t_u8 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::U8)));
    let t_f64 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Float(
        FloatWidth::F64,
    )));
    let t_bol = table.intern(LoweredType::Builtin(LoweredBuiltinType::Bool));
    let t_str = table.intern(LoweredType::Builtin(LoweredBuiltinType::Str));
    let t_bor_str = table.intern(LoweredType::Borrowed {
        inner: t_str,
        mutable: false,
    });
    let t_handle = table.intern(LoweredType::ForeignHandle {
        alias: "cffi".to_string(),
        domain: "HandleBox".to_string(),
    });
    let t_bor_handle = table.intern(LoweredType::Borrowed {
        inner: t_handle,
        mutable: false,
    });
    let t_opt_handle = table.intern(LoweredType::Optional { inner: t_handle });
    let t_small_rec = table.intern(LoweredType::ForeignRecord {
        alias: "cffi".to_string(),
        name: "SmallPair".to_string(),
        fields: vec![("tag".to_string(), t_i32), ("weight".to_string(), t_f64)],
        align: None,
    });
    let t_mut_bor_small = table.intern(LoweredType::Borrowed {
        inner: t_small_rec,
        mutable: true,
    });
    let t_big_rec = table.intern(LoweredType::ForeignRecord {
        alias: "cffi".to_string(),
        name: "BigQuad".to_string(),
        fields: vec![
            ("a".to_string(), t_i64),
            ("b".to_string(), t_f64),
            ("c".to_string(), t_i64),
            ("d".to_string(), t_f64),
        ],
        align: None,
    });
    let t_vec_i64 = table.intern(LoweredType::Vector {
        element_type: t_i64,
    });
    let t_mut_bor_vec_i64 = table.intern(LoweredType::Borrowed {
        inner: t_vec_i64,
        mutable: true,
    });
    let t_vec_u8 = table.intern(LoweredType::Vector { element_type: t_u8 });
    let t_bor_vec_u8 = table.intern(LoweredType::Borrowed {
        inner: t_vec_u8,
        mutable: false,
    });
    let t_rgb3 = table.intern(LoweredType::ForeignRecord {
        alias: "cffi".to_string(),
        name: "Rgb3".to_string(),
        fields: vec![
            ("r".to_string(), t_u8),
            ("g".to_string(), t_u8),
            ("b".to_string(), t_u8),
        ],
        align: None,
    });
    let t_vec_small = table.intern(LoweredType::Vector {
        element_type: t_small_rec,
    });
    let t_bor_vec_small = table.intern(LoweredType::Borrowed {
        inner: t_vec_small,
        mutable: false,
    });
    let t_bor_big = table.intern(LoweredType::Borrowed {
        inner: t_big_rec,
        mutable: false,
    });
    let t_raw_ptr_i64 = table.intern(LoweredType::Pointer {
        target: t_i64,
        shared: false,
        weak: false,
        sync: false,
        raw: true,
        mutable: false,
    });
    let t_u64 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::U64)));
    let t_main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
        params: Vec::new(),
        return_type: Some(t_i64),
        error_type: None,
    }));

    let entry_id = crate::testing::package_identity(
        "ffi_demo",
        fol_resolver::PackageSourceKind::Entry,
        "/tmp/ffi_demo",
    );
    let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    main.signature = Some(t_main_sig);
    let mut instrs = Vec::new();

    let alloc_local = |r: &mut LoweredRoutine, ty: LoweredTypeId| -> LoweredLocalId {
        let id = LoweredLocalId(r.locals.len());
        r.locals.push(LoweredLocal {
            id,
            type_id: Some(ty),
            name: None,
        });
        id
    };
    let push_instr = |r: &mut LoweredRoutine,
                      instrs: &mut Vec<LoweredInstrId>,
                      result: Option<LoweredLocalId>,
                      kind: LoweredInstrKind| {
        let id = LoweredInstrId(r.instructions.len());
        r.instructions.push(LoweredInstr { id, result, kind });
        instrs.push(id);
    };
    let echo_id = intrinsic_by_canonical_name("echo").expect("echo").id;
    let push_echo =
        |r: &mut LoweredRoutine, instrs: &mut Vec<LoweredInstrId>, val: LoweredLocalId| {
            push_instr(
                r,
                instrs,
                None,
                LoweredInstrKind::RuntimeHook {
                    intrinsic: echo_id,
                    args: vec![val],
                    error_type: None,
                },
            );
        };

    // 1. libm hypot(3.0, 4.0) == 5.0
    let l_f3 = alloc_local(&mut main, t_f64);
    let l_f4 = alloc_local(&mut main, t_f64);
    let l_hyp = alloc_local(&mut main, t_f64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_f3),
        LoweredInstrKind::Const(LoweredOperand::Float(3.0f64.to_bits())),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_f4),
        LoweredInstrKind::Const(LoweredOperand::Float(4.0f64.to_bits())),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_hyp),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "m".to_string(),
            adapter: "hypot".to_string(),
            symbol: "hypot".to_string(),
            args: vec![l_f3, l_f4],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_hyp);

    // 2. 10 GPR args (>6 spilling to stack): sum_{k=1..10} k*k = 385
    let mut gpr_args = Vec::new();
    for k in 1..=10i64 {
        let l = alloc_local(&mut main, t_i64);
        push_instr(
            &mut main,
            &mut instrs,
            Some(l),
            LoweredInstrKind::Const(LoweredOperand::Int(k as i128)),
        );
        gpr_args.push(l);
    }
    let l_sum10i = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_sum10i),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_sum_10_ints".to_string(),
            symbol: "ffi_sum_10_ints".to_string(),
            args: gpr_args,
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_sum10i);

    // 3. 10 XMM args (>8 spilling to stack): 1.5+2.5+...+10.5 = 60.0
    let mut xmm_args = Vec::new();
    for k in 1..=10 {
        let l = alloc_local(&mut main, t_f64);
        let v = (k as f64) + 0.5;
        push_instr(
            &mut main,
            &mut instrs,
            Some(l),
            LoweredInstrKind::Const(LoweredOperand::Float(v.to_bits())),
        );
        xmm_args.push(l);
    }
    let l_sum10d = alloc_local(&mut main, t_f64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_sum10d),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_sum_10_doubles".to_string(),
            symbol: "ffi_sum_10_doubles".to_string(),
            args: xmm_args,
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_sum10d);

    // 4. ForeignRecord <=16B mixed int+float: return, by-value arg, FieldAccess, StoreField, mut ptr
    let l_tag7 = alloc_local(&mut main, t_i32);
    let l_w25 = alloc_local(&mut main, t_f64);
    let l_small = alloc_local(&mut main, t_small_rec);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_tag7),
        LoweredInstrKind::Const(LoweredOperand::Int(7)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_w25),
        LoweredInstrKind::Const(LoweredOperand::Float(2.5f64.to_bits())),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_small),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_make_small".to_string(),
            symbol: "ffi_make_small".to_string(),
            args: vec![l_tag7, l_w25],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    let l_small_sum = alloc_local(&mut main, t_f64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_small_sum),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_read_small_val".to_string(),
            symbol: "ffi_read_small_val".to_string(),
            args: vec![l_small],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_small_sum); // 9.5

    let l_small_ptr = alloc_local(&mut main, t_mut_bor_small);
    let l_delta3 = alloc_local(&mut main, t_i32);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_small_ptr),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_mut_bor_small,
            owner: l_small,
            path: Vec::new(),
            mutable: true,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_delta3),
        LoweredInstrKind::Const(LoweredOperand::Int(3)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        None,
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_mutate_small_ptr".to_string(),
            symbol: "ffi_mutate_small_ptr".to_string(),
            args: vec![l_small_ptr, l_delta3],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    let l_new_tag = alloc_local(&mut main, t_i32);
    let l_new_w = alloc_local(&mut main, t_f64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_new_tag),
        LoweredInstrKind::FieldAccess {
            base: l_small,
            field: "tag".to_string(),
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_new_w),
        LoweredInstrKind::FieldAccess {
            base: l_small,
            field: "weight".to_string(),
        },
    );
    push_echo(&mut main, &mut instrs, l_new_tag); // 10
    push_echo(&mut main, &mut instrs, l_new_w); // 5

    // StoreField on ForeignRecord + verify via FieldAccess
    let l_tag99 = alloc_local(&mut main, t_i32);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_tag99),
        LoweredInstrKind::Const(LoweredOperand::Int(99)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        None,
        LoweredInstrKind::StoreField {
            base: l_small,
            path: Vec::new(),
            field: "tag".to_string(),
            value: l_tag99,
        },
    );
    let l_tag_chk = alloc_local(&mut main, t_i32);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_tag_chk),
        LoweredInstrKind::FieldAccess {
            base: l_small,
            field: "tag".to_string(),
        },
    );
    push_echo(&mut main, &mut instrs, l_tag_chk); // 99

    // 5. ForeignRecord >16B (32B sret return + stack-passed struct arg)
    let l_ba = alloc_local(&mut main, t_i64);
    let l_bb = alloc_local(&mut main, t_f64);
    let l_bc = alloc_local(&mut main, t_i64);
    let l_bd = alloc_local(&mut main, t_f64);
    let l_big = alloc_local(&mut main, t_big_rec);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_ba),
        LoweredInstrKind::Const(LoweredOperand::Int(10)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_bb),
        LoweredInstrKind::Const(LoweredOperand::Float(20.0f64.to_bits())),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_bc),
        LoweredInstrKind::Const(LoweredOperand::Int(30)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_bd),
        LoweredInstrKind::Const(LoweredOperand::Float(40.0f64.to_bits())),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_big),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_make_big".to_string(),
            symbol: "ffi_make_big".to_string(),
            args: vec![l_ba, l_bb, l_bc, l_bd],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    let l_big_sum = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_big_sum),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_sum_big_val".to_string(),
            symbol: "ffi_sum_big_val".to_string(),
            args: vec![l_big],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_big_sum); // 100

    // 6. ForeignHandle create / borrow-read / free + opt[ForeignHandle] (some & nil)
    let l_42 = alloc_local(&mut main, t_i64);
    let l_h = alloc_local(&mut main, t_handle);
    let l_h_bor = alloc_local(&mut main, t_bor_handle);
    let l_h_val = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_42),
        LoweredInstrKind::Const(LoweredOperand::Int(42)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_h),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_handle_new".to_string(),
            symbol: "ffi_handle_new".to_string(),
            args: vec![l_42],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_h_bor),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_bor_handle,
            owner: l_h,
            path: Vec::new(),
            mutable: false,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_h_val),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_handle_get".to_string(),
            symbol: "ffi_handle_get".to_string(),
            args: vec![l_h_bor],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_h_val); // 42
    push_instr(
        &mut main,
        &mut instrs,
        None,
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_handle_free".to_string(),
            symbol: "ffi_handle_free".to_string(),
            args: vec![l_h],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );

    let l_neg1 = alloc_local(&mut main, t_i64);
    let l_opt_nil = alloc_local(&mut main, t_opt_handle);
    let l_has_nil = alloc_local(&mut main, t_bol);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_neg1),
        LoweredInstrKind::Const(LoweredOperand::Int(-1)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_opt_nil),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_handle_try_new".to_string(),
            symbol: "ffi_handle_try_new".to_string(),
            args: vec![l_neg1],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_has_nil),
        LoweredInstrKind::OptionalHasValue { operand: l_opt_nil },
    );
    push_echo(&mut main, &mut instrs, l_has_nil); // false

    let l_77 = alloc_local(&mut main, t_i64);
    let l_opt_some = alloc_local(&mut main, t_opt_handle);
    let l_has_some = alloc_local(&mut main, t_bol);
    let l_unwrapped = alloc_local(&mut main, t_handle);
    let l_unw_val = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_77),
        LoweredInstrKind::Const(LoweredOperand::Int(77)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_opt_some),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_handle_try_new".to_string(),
            symbol: "ffi_handle_try_new".to_string(),
            args: vec![l_77],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_has_some),
        LoweredInstrKind::OptionalHasValue {
            operand: l_opt_some,
        },
    );
    push_echo(&mut main, &mut instrs, l_has_some); // true
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_unwrapped),
        LoweredInstrKind::UnwrapShell {
            operand: l_opt_some,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_unw_val),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_handle_get".to_string(),
            symbol: "ffi_handle_get".to_string(),
            args: vec![l_unwrapped],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_unw_val); // 77
    push_instr(
        &mut main,
        &mut instrs,
        None,
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_handle_free".to_string(),
            symbol: "ffi_handle_free".to_string(),
            args: vec![l_unwrapped],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );

    // 7. buffer_args: in-place mutation of vec[i64] ([2, 5, 8] * 3 -> sum 45, elem[1] == 15)
    let l_v2 = alloc_local(&mut main, t_i64);
    let l_v5 = alloc_local(&mut main, t_i64);
    let l_v8 = alloc_local(&mut main, t_i64);
    let l_vec = alloc_local(&mut main, t_vec_i64);
    let l_vec_bor = alloc_local(&mut main, t_mut_bor_vec_i64);
    let l_fac3 = alloc_local(&mut main, t_i64);
    let l_buf_sum = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_v2),
        LoweredInstrKind::Const(LoweredOperand::Int(2)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_v5),
        LoweredInstrKind::Const(LoweredOperand::Int(5)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_v8),
        LoweredInstrKind::Const(LoweredOperand::Int(8)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_vec),
        LoweredInstrKind::ConstructLinear {
            kind: LoweredLinearKind::Vector,
            type_id: t_vec_i64,
            elements: vec![l_v2, l_v5, l_v8],
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_vec_bor),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_mut_bor_vec_i64,
            owner: l_vec,
            path: Vec::new(),
            mutable: true,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_fac3),
        LoweredInstrKind::Const(LoweredOperand::Int(3)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_buf_sum),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_buf_sum_and_scale".to_string(),
            symbol: "ffi_buf_sum_and_scale".to_string(),
            args: vec![l_vec_bor, l_fac3],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: vec![0],
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_buf_sum); // 45
    let l_idx1 = alloc_local(&mut main, t_i64);
    let l_elem1 = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_idx1),
        LoweredInstrKind::Const(LoweredOperand::Int(1)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_elem1),
        LoweredInstrKind::IndexAccess {
            container: l_vec,
            index: l_idx1,
        },
    );
    push_echo(&mut main, &mut instrs, l_elem1); // 15

    // 8. raw_bytes_args: non-empty vec[u8] AND empty vec[u8] -> NULL
    let l_b65 = alloc_local(&mut main, t_u8);
    let l_bytes = alloc_local(&mut main, t_vec_u8);
    let l_bytes_bor = alloc_local(&mut main, t_bor_vec_u8);
    let l_exp65 = alloc_local(&mut main, t_i64);
    let l_raw_ok = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_b65),
        LoweredInstrKind::Const(LoweredOperand::UInt(65)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_bytes),
        LoweredInstrKind::ConstructLinear {
            kind: LoweredLinearKind::Vector,
            type_id: t_vec_u8,
            elements: vec![l_b65],
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_bytes_bor),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_bor_vec_u8,
            owner: l_bytes,
            path: Vec::new(),
            mutable: false,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_exp65),
        LoweredInstrKind::Const(LoweredOperand::Int(65)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_raw_ok),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_raw_bytes_check".to_string(),
            symbol: "ffi_raw_bytes_check".to_string(),
            args: vec![l_bytes_bor, l_exp65],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks {
                raw_bytes_args: vec![0],
                ..ForeignCallbacks::default()
            }),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_raw_ok); // 1

    let l_empty_bytes = alloc_local(&mut main, t_vec_u8);
    let l_empty_bor = alloc_local(&mut main, t_bor_vec_u8);
    let l_raw_null = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_empty_bytes),
        LoweredInstrKind::ConstructLinear {
            kind: LoweredLinearKind::Vector,
            type_id: t_vec_u8,
            elements: Vec::new(),
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_empty_bor),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_bor_vec_u8,
            owner: l_empty_bytes,
            path: Vec::new(),
            mutable: false,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_raw_null),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_raw_bytes_check".to_string(),
            symbol: "ffi_raw_bytes_check".to_string(),
            args: vec![l_empty_bor, l_exp65],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks {
                raw_bytes_args: vec![0],
                ..ForeignCallbacks::default()
            }),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_raw_null); // -1

    // 9. Shared library string_args ("ABC": len=3, sum=65+66+67=198 -> 3198) + str return (non-null & null)
    let l_abc = alloc_local(&mut main, t_str);
    let l_abc_bor = alloc_local(&mut main, t_bor_str);
    let l_hash = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_abc),
        LoweredInstrKind::Const(LoweredOperand::Str("ABC".to_string())),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_abc_bor),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_bor_str,
            owner: l_abc,
            path: Vec::new(),
            mutable: false,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_hash),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_cstr_len_and_hash".to_string(),
            symbol: "ffi_cstr_len_and_hash".to_string(),
            args: vec![l_abc_bor],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: vec![0],
        })),
    );
    push_echo(&mut main, &mut instrs, l_hash); // 3198

    let l_one = alloc_local(&mut main, t_i64);
    let l_greet = alloc_local(&mut main, t_str);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_one),
        LoweredInstrKind::Const(LoweredOperand::Int(1)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_greet),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_greeting".to_string(),
            symbol: "ffi_greeting".to_string(),
            args: vec![l_one],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_greet); // hello-from-c

    let l_zero = alloc_local(&mut main, t_i64);
    let l_null_greet = alloc_local(&mut main, t_str);
    let l_null_len = alloc_local(&mut main, t_i64);
    let l_eq_zero = alloc_local(&mut main, t_bol);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_zero),
        LoweredInstrKind::Const(LoweredOperand::Int(0)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_null_greet),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_greeting".to_string(),
            symbol: "ffi_greeting".to_string(),
            args: vec![l_zero],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_null_len),
        LoweredInstrKind::LengthOf {
            operand: l_null_greet,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_eq_zero),
        LoweredInstrKind::BinaryOp {
            op: LoweredBinaryOp::Eq,
            left: l_null_len,
            right: l_zero,
        },
    );
    push_echo(&mut main, &mut instrs, l_eq_zero); // true

    // 10. ConstructRecord on 3-byte ForeignRecord + odd-size by-value pass/return + vec[SmallPair] buffer
    let l_r10 = alloc_local(&mut main, t_u8);
    let l_g20 = alloc_local(&mut main, t_u8);
    let l_b30 = alloc_local(&mut main, t_u8);
    let l_rgb_in = alloc_local(&mut main, t_rgb3);
    let l_rgb_out = alloc_local(&mut main, t_rgb3);
    let l_rgb_g = alloc_local(&mut main, t_u8);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_r10),
        LoweredInstrKind::Const(LoweredOperand::UInt(10)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_g20),
        LoweredInstrKind::Const(LoweredOperand::UInt(20)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_b30),
        LoweredInstrKind::Const(LoweredOperand::UInt(30)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_rgb_in),
        LoweredInstrKind::ConstructRecord {
            type_id: t_rgb3,
            fields: vec![
                ("r".to_string(), l_r10),
                ("g".to_string(), l_g20),
                ("b".to_string(), l_b30),
            ],
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_rgb_out),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_invert_rgb3".to_string(),
            symbol: "ffi_invert_rgb3".to_string(),
            args: vec![l_rgb_in],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_rgb_g),
        LoweredInstrKind::FieldAccess {
            base: l_rgb_out,
            field: "g".to_string(),
        },
    );
    push_echo(&mut main, &mut instrs, l_rgb_g); // 235

    let l_vec_sp = alloc_local(&mut main, t_vec_small);
    let l_bor_vec_sp = alloc_local(&mut main, t_bor_vec_small);
    let l_sp_sum = alloc_local(&mut main, t_f64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_vec_sp),
        LoweredInstrKind::ConstructLinear {
            kind: LoweredLinearKind::Vector,
            type_id: t_vec_small,
            elements: vec![l_small],
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_bor_vec_sp),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_bor_vec_small,
            owner: l_vec_sp,
            path: Vec::new(),
            mutable: false,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_sp_sum),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_sum_small_pairs".to_string(),
            symbol: "ffi_sum_small_pairs".to_string(),
            args: vec![l_bor_vec_sp],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: vec![0],
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_sp_sum); // 99 + 5 = 104

    // 11. Raw pointer args (non-null pointer & NULL pointer must NOT be double-dereferenced)
    let l_raw_valid = alloc_local(&mut main, t_raw_ptr_i64);
    let l_raw_read_valid = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_raw_valid),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_static_int_ptr".to_string(),
            symbol: "ffi_static_int_ptr".to_string(),
            args: Vec::new(),
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_raw_read_valid),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_read_raw_ptr".to_string(),
            symbol: "ffi_read_raw_ptr".to_string(),
            args: vec![l_raw_valid],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_raw_read_valid); // 1234

    let l_u0 = alloc_local(&mut main, t_u64);
    let l_raw_null_ptr = alloc_local(&mut main, t_raw_ptr_i64);
    let l_raw_read_null = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_u0),
        LoweredInstrKind::Const(LoweredOperand::UInt(0)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_raw_null_ptr),
        LoweredInstrKind::Cast {
            operand: l_u0,
            target_type: t_raw_ptr_i64,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_raw_read_null),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_read_raw_ptr".to_string(),
            symbol: "ffi_read_raw_ptr".to_string(),
            args: vec![l_raw_null_ptr],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_raw_read_null); // -999

    // 12. Aliasing >16B ForeignRecord sret: l_big = ffi_transform_big_alias(&l_big)
    let l_big_bor = alloc_local(&mut main, t_bor_big);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_big_bor),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_bor_big,
            owner: l_big,
            path: Vec::new(),
            mutable: false,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_big),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_transform_big_alias".to_string(),
            symbol: "ffi_transform_big_alias".to_string(),
            args: vec![l_big_bor],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    let l_big_alias_sum = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_big_alias_sum),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_sum_big_val".to_string(),
            symbol: "ffi_sum_big_val".to_string(),
            args: vec![l_big],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: Vec::new(),
        })),
    );
    push_echo(&mut main, &mut instrs, l_big_alias_sum); // 31 + 42 + 13 + 24 = 110

    // 13. C function returning a pointer into its string_arg (strchr-style, plus aliased result local)
    let l_hay = alloc_local(&mut main, t_str);
    let l_hay_bor = alloc_local(&mut main, t_bor_str);
    let l_slash = alloc_local(&mut main, t_i64);
    let l_suf1 = alloc_local(&mut main, t_str);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_hay),
        LoweredInstrKind::Const(LoweredOperand::Str("alpha/beta:gamma".to_string())),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_hay_bor),
        LoweredInstrKind::ConstructBorrow {
            type_id: t_bor_str,
            owner: l_hay,
            path: Vec::new(),
            mutable: false,
        },
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_slash),
        LoweredInstrKind::Const(LoweredOperand::Int(b'/' as i128)),
    );
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_suf1),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_strchr_suffix".to_string(),
            symbol: "ffi_strchr_suffix".to_string(),
            args: vec![l_hay_bor, l_slash],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: vec![0],
        })),
    );
    push_echo(&mut main, &mut instrs, l_suf1); // /beta:gamma

    let l_colon = alloc_local(&mut main, t_i64);
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_colon),
        LoweredInstrKind::Const(LoweredOperand::Int(b':' as i128)),
    );
    // Aliasing result local `l_hay` directly with its own borrowed string_arg `l_hay_bor`.
    push_instr(
        &mut main,
        &mut instrs,
        Some(l_hay),
        LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
            alias: "cffi".to_string(),
            adapter: "ffi_strchr_suffix".to_string(),
            symbol: "ffi_strchr_suffix".to_string(),
            args: vec![l_hay_bor, l_colon],
            error_type: None,
            callbacks: Box::new(ForeignCallbacks::default()),
            buffer_args: Vec::new(),
            string_args: vec![0],
        })),
    );
    push_echo(&mut main, &mut instrs, l_hay); // :gamma

    main.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: instrs,
        terminator: Some(LoweredTerminator::Return {
            value: Some(l_zero),
        }),
    });

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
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
        LoweredRecoverableAbi::v1(t_bol),
    );

    let host_target = ResolvedTarget::host().unwrap();
    let mut link_plan = NativeLinkPlan::new("ffi_demo", host_target.clone());
    link_plan.push(NativeLinkAtom::local_artifact(
        "fol_ffi_static",
        static_a.display().to_string(),
        NativeArtifactKind::StaticLibrary,
        host_target.clone(),
    ));
    link_plan.push(NativeLinkAtom::local_artifact(
        "fol_ffi_shared",
        shared_so.display().to_string(),
        NativeArtifactKind::SharedLibrary,
        host_target,
    ));
    link_plan.push(NativeLinkAtom::system_library("m", NativeLinkMode::Dynamic));

    let session = BackendSession::new(ws);
    let cfg = BackendConfig {
        build_profile: BackendBuildProfile::Debug,
        native_link_plan: Some(link_plan),
        ..BackendConfig::default()
    };
    let artifact = emit_backend_artifact(&session, &cfg, fixture.path())
        .unwrap_or_else(|e| panic!("DirectDev C-FFI build failed: {e}"));
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected CompiledBinary");
    };

    let output = Command::new(&binary_path)
        .env("LD_LIBRARY_PATH", fixture.path())
        .output()
        .expect("run ffi binary");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "ffi binary failed: stdout={stdout:?} stderr={stderr:?}"
    );
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines,
        vec![
            "5",
            "385",
            "60",
            "9.5",
            "10",
            "5",
            "99",
            "100",
            "42",
            "false",
            "true",
            "77",
            "45",
            "15",
            "1",
            "-1",
            "3198",
            "hello-from-c",
            "true",
            "235",
            "104",
            "1234",
            "-999",
            "110",
            "/beta:gamma",
            ":gamma",
        ],
        "unexpected C-FFI output: stderr={stderr:?}"
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn direct_foreign_call_null_handle_and_interior_nul_trap() {
    use fol_build::link_plan::{NativeLinkAtom, NativeLinkPlan};
    use fol_build::native::NativeArtifactKind;
    use fol_lower::{
        ForeignCallbacks, LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate,
        LoweredForeignCall, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal,
        LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId, LoweredRecoverableAbi,
        LoweredRoutine, LoweredRoutineId, LoweredRoutineType, LoweredSourceMap, LoweredTerminator,
        LoweredType, LoweredTypeTable, LoweredWorkspace,
    };
    use fol_types::{IntWidth, ResolvedTarget};
    use std::collections::BTreeMap;

    let fixture = fol_testkit::TempFixture::new("direct_ffi_traps");
    fs::create_dir_all(fixture.path()).unwrap();

    let trap_c = fixture.path().join("ffi_trap.c");
    let trap_o = fixture.path().join("ffi_trap.o");
    let trap_a = fixture.path().join("libfol_ffi_trap.a");
    fs::write(
        &trap_c,
        r#"
#include <stddef.h>
#include <stdint.h>

void *ffi_always_null(void) {
    return NULL;
}

int64_t ffi_consume_cstr(const char *s) {
    return s ? 1 : 0;
}

int64_t ffi_pair_cstr(const char *a, const char *b) {
    return (a ? 1 : 0) + (b ? 2 : 0);
}
"#,
    )
    .unwrap();
    assert!(Command::new("cc")
        .args(["-O2", "-c"])
        .arg(&trap_c)
        .arg("-o")
        .arg(&trap_o)
        .status()
        .expect("cc trap")
        .success());
    assert!(Command::new("ar")
        .args(["rcs"])
        .arg(&trap_a)
        .arg(&trap_o)
        .status()
        .expect("ar trap")
        .success());

    let host_target = ResolvedTarget::host().unwrap();
    let make_link_plan = || {
        let mut plan = NativeLinkPlan::new("ffi_trap", host_target.clone());
        plan.push(NativeLinkAtom::local_artifact(
            "fol_ffi_trap",
            trap_a.display().to_string(),
            NativeArtifactKind::StaticLibrary,
            host_target.clone(),
        ));
        plan
    };

    // Case 1: NULL returned for non-optional ForeignHandle must trap.
    {
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
        let t_bol = table.intern(LoweredType::Builtin(LoweredBuiltinType::Bool));
        let t_handle = table.intern(LoweredType::ForeignHandle {
            alias: "trap".to_string(),
            domain: "Obj".to_string(),
        });
        let t_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let entry_id = crate::testing::package_identity(
            "ffi_trap_null",
            fol_resolver::PackageSourceKind::Entry,
            "/tmp/ffi_trap_null",
        );
        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_sig);
        let l_h = LoweredLocalId(0);
        let l_z = LoweredLocalId(1);
        main.locals.push(LoweredLocal {
            id: l_h,
            type_id: Some(t_handle),
            name: None,
        });
        main.locals.push(LoweredLocal {
            id: l_z,
            type_id: Some(t_i64),
            name: None,
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(l_h),
            kind: LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
                alias: "trap".to_string(),
                adapter: "ffi_always_null".to_string(),
                symbol: "ffi_always_null".to_string(),
                args: Vec::new(),
                error_type: None,
                callbacks: Box::new(ForeignCallbacks::default()),
                buffer_args: Vec::new(),
                string_args: Vec::new(),
            })),
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(l_z),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(0)),
        });
        main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![LoweredInstrId(0), LoweredInstrId(1)],
            terminator: Some(LoweredTerminator::Return { value: Some(l_z) }),
        });
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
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
            LoweredRecoverableAbi::v1(t_bol),
        );
        let sess = BackendSession::new(ws);
        let out_dir = fixture.path().join("null_handle");
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            native_link_plan: Some(make_link_plan()),
            ..BackendConfig::default()
        };
        let BackendArtifact::CompiledBinary { binary_path, .. } =
            emit_backend_artifact(&sess, &cfg, &out_dir).expect("build null handle trap")
        else {
            panic!("expected binary");
        };
        let (code, _out, err) = run_binary(Path::new(&binary_path), &[]);
        assert_ne!(code, Some(0), "expected non-zero trap exit for null handle");
        assert!(
            err.contains("foreign handle producer returned null"),
            "unexpected stderr: {err:?}"
        );
    }

    // Case 2: FOL string with interior NUL passed to string_args must trap.
    {
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
        let t_bol = table.intern(LoweredType::Builtin(LoweredBuiltinType::Bool));
        let t_str = table.intern(LoweredType::Builtin(LoweredBuiltinType::Str));
        let t_bor_str = table.intern(LoweredType::Borrowed {
            inner: t_str,
            mutable: false,
        });
        let t_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let entry_id = crate::testing::package_identity(
            "ffi_trap_nul",
            fol_resolver::PackageSourceKind::Entry,
            "/tmp/ffi_trap_nul",
        );
        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_sig);
        let l_s = LoweredLocalId(0);
        let l_bs = LoweredLocalId(1);
        let l_r = LoweredLocalId(2);
        main.locals.push(LoweredLocal {
            id: l_s,
            type_id: Some(t_str),
            name: None,
        });
        main.locals.push(LoweredLocal {
            id: l_bs,
            type_id: Some(t_bor_str),
            name: None,
        });
        main.locals.push(LoweredLocal {
            id: l_r,
            type_id: Some(t_i64),
            name: None,
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(l_s),
            kind: LoweredInstrKind::Const(LoweredOperand::Str("ab\0cd".to_string())),
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(l_bs),
            kind: LoweredInstrKind::ConstructBorrow {
                type_id: t_bor_str,
                owner: l_s,
                path: Vec::new(),
                mutable: false,
            },
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(2),
            result: Some(l_r),
            kind: LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
                alias: "trap".to_string(),
                adapter: "ffi_consume_cstr".to_string(),
                symbol: "ffi_consume_cstr".to_string(),
                args: vec![l_bs],
                error_type: None,
                callbacks: Box::new(ForeignCallbacks::default()),
                buffer_args: Vec::new(),
                string_args: vec![0],
            })),
        });
        main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![LoweredInstrId(0), LoweredInstrId(1), LoweredInstrId(2)],
            terminator: Some(LoweredTerminator::Return { value: Some(l_r) }),
        });
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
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
            LoweredRecoverableAbi::v1(t_bol),
        );
        let sess = BackendSession::new(ws);
        let out_dir = fixture.path().join("interior_nul");
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            native_link_plan: Some(make_link_plan()),
            ..BackendConfig::default()
        };
        let BackendArtifact::CompiledBinary { binary_path, .. } =
            emit_backend_artifact(&sess, &cfg, &out_dir).expect("build interior nul trap")
        else {
            panic!("expected binary");
        };
        let (code, _out, err) = run_binary(Path::new(&binary_path), &[]);
        assert_ne!(
            code,
            Some(0),
            "expected non-zero trap exit for interior NUL"
        );
        assert!(
            err.contains("interior NUL byte"),
            "unexpected stderr: {err:?}"
        );
    }

    // Case 3: Eligibility cleanly rejects fallible and callback foreign calls.
    let check_rejected = |err_ty: bool, cb_arg: bool, expected_code: &str| {
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
        let t_bol = table.intern(LoweredType::Builtin(LoweredBuiltinType::Bool));
        let t_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let entry_id = crate::testing::package_identity(
            "ffi_reject",
            fol_resolver::PackageSourceKind::Entry,
            "/tmp/ffi_reject",
        );
        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_sig);
        let l_r = LoweredLocalId(0);
        main.locals.push(LoweredLocal {
            id: l_r,
            type_id: Some(t_i64),
            name: None,
        });
        let mut callbacks = ForeignCallbacks::default();
        let mut args = Vec::new();
        if cb_arg {
            let l_a: LoweredLocalId = LoweredLocalId(1);
            main.locals.push(LoweredLocal {
                id: l_a,
                type_id: Some(t_i64),
                name: None,
            });
            main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l_a),
                kind: LoweredInstrKind::Const(LoweredOperand::Int(0)),
            });
            args.push(l_a);
            callbacks.callback_args.push(0);
        }
        let call_iid = LoweredInstrId(main.instructions.len());
        main.instructions.push(LoweredInstr {
            id: call_iid,
            result: Some(l_r),
            kind: LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
                alias: "rej".to_string(),
                adapter: "f".to_string(),
                symbol: "f".to_string(),
                args,
                error_type: err_ty.then_some(t_i64),
                callbacks: Box::new(callbacks),
                buffer_args: Vec::new(),
                string_args: Vec::new(),
            })),
        });
        let block_instrs: Vec<LoweredInstrId> =
            (0..main.instructions.len()).map(LoweredInstrId).collect();
        main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: block_instrs,
            terminator: Some(LoweredTerminator::Return { value: Some(l_r) }),
        });
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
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
            LoweredRecoverableAbi::v1(t_bol),
        );
        let sess = BackendSession::new(ws);
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            ..BackendConfig::default()
        };
        let reason = super::check_direct_eligibility(&sess, &cfg)
            .expect_err("expected foreign call to be rejected");
        assert_eq!(reason.code, expected_code, "unexpected reason: {reason}");
    };
    check_rejected(true, false, "instr-foreign-call-error");
    check_rejected(false, true, "instr-foreign-call-callbacks");

    // Case 4: Multi-string_args traps on 2nd arg interior NUL via pre-validation loop.
    {
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
        let t_bol = table.intern(LoweredType::Builtin(LoweredBuiltinType::Bool));
        let t_str = table.intern(LoweredType::Builtin(LoweredBuiltinType::Str));
        let t_bor_str = table.intern(LoweredType::Borrowed {
            inner: t_str,
            mutable: false,
        });
        let t_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let entry_id = crate::testing::package_identity(
            "ffi_trap_multi_nul",
            fol_resolver::PackageSourceKind::Entry,
            "/tmp/ffi_trap_multi_nul",
        );
        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_sig);
        let l_s0 = LoweredLocalId(0);
        let l_b0 = LoweredLocalId(1);
        let l_s1 = LoweredLocalId(2);
        let l_b1 = LoweredLocalId(3);
        let l_r = LoweredLocalId(4);
        main.locals.push(LoweredLocal {
            id: l_s0,
            type_id: Some(t_str),
            name: None,
        });
        main.locals.push(LoweredLocal {
            id: l_b0,
            type_id: Some(t_bor_str),
            name: None,
        });
        main.locals.push(LoweredLocal {
            id: l_s1,
            type_id: Some(t_str),
            name: None,
        });
        main.locals.push(LoweredLocal {
            id: l_b1,
            type_id: Some(t_bor_str),
            name: None,
        });
        main.locals.push(LoweredLocal {
            id: l_r,
            type_id: Some(t_i64),
            name: None,
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(l_s0),
            kind: LoweredInstrKind::Const(LoweredOperand::Str("clean-first".to_string())),
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(l_b0),
            kind: LoweredInstrKind::ConstructBorrow {
                type_id: t_bor_str,
                owner: l_s0,
                path: Vec::new(),
                mutable: false,
            },
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(2),
            result: Some(l_s1),
            kind: LoweredInstrKind::Const(LoweredOperand::Str("bad\0second".to_string())),
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(3),
            result: Some(l_b1),
            kind: LoweredInstrKind::ConstructBorrow {
                type_id: t_bor_str,
                owner: l_s1,
                path: Vec::new(),
                mutable: false,
            },
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(4),
            result: Some(l_r),
            kind: LoweredInstrKind::ForeignCall(Box::new(LoweredForeignCall {
                alias: "trap".to_string(),
                adapter: "ffi_pair_cstr".to_string(),
                symbol: "ffi_pair_cstr".to_string(),
                args: vec![l_b0, l_b1],
                error_type: None,
                callbacks: Box::new(ForeignCallbacks::default()),
                buffer_args: Vec::new(),
                string_args: vec![0, 1],
            })),
        });
        main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: (0..5).map(LoweredInstrId).collect(),
            terminator: Some(LoweredTerminator::Return { value: Some(l_r) }),
        });
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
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
            LoweredRecoverableAbi::v1(t_bol),
        );
        let sess = BackendSession::new(ws);
        let out_dir = fixture.path().join("multi_interior_nul");
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            native_link_plan: Some(make_link_plan()),
            ..BackendConfig::default()
        };
        let BackendArtifact::CompiledBinary { binary_path, .. } =
            emit_backend_artifact(&sess, &cfg, &out_dir).expect("build multi interior nul trap")
        else {
            panic!("expected binary");
        };
        let (code, _out, err) = run_binary(Path::new(&binary_path), &[]);
        assert_ne!(
            code,
            Some(0),
            "expected non-zero trap exit for 2nd arg interior NUL"
        );
        assert!(
            err.contains("interior NUL byte"),
            "unexpected stderr: {err:?}"
        );
    }

    // Case 5: Eligibility rejects over-aligned (>16) and non-power-of-two ForeignRecord alignments.
    for bad_align in [32u64, 3u64] {
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
        let t_bol = table.intern(LoweredType::Builtin(LoweredBuiltinType::Bool));
        let t_bad_rec = table.intern(LoweredType::ForeignRecord {
            alias: "align".to_string(),
            name: "BadAligned".to_string(),
            fields: vec![("x".to_string(), t_i64)],
            align: Some(bad_align),
        });
        let t_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let entry_id = crate::testing::package_identity(
            "ffi_bad_align",
            fol_resolver::PackageSourceKind::Entry,
            "/tmp/ffi_bad_align",
        );
        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_sig);
        let l_rec = LoweredLocalId(0);
        let l_z = LoweredLocalId(1);
        main.locals.push(LoweredLocal {
            id: l_rec,
            type_id: Some(t_bad_rec),
            name: None,
        });
        main.locals.push(LoweredLocal {
            id: l_z,
            type_id: Some(t_i64),
            name: None,
        });
        main.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(l_z),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(0)),
        });
        main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![LoweredInstrId(0)],
            terminator: Some(LoweredTerminator::Return { value: Some(l_z) }),
        });
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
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
            LoweredRecoverableAbi::v1(t_bol),
        );
        let sess = BackendSession::new(ws);
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            ..BackendConfig::default()
        };
        let reason = super::check_direct_eligibility(&sess, &cfg)
            .expect_err("expected bad foreign record alignment to be rejected");
        assert_eq!(
            reason.code, "type-foreign-record-align",
            "unexpected reason: {reason}"
        );
    }
}

/// Counts the globals that start out with their nested constant.
const ENDLESS_AND_PROCEDURES: &str = r#"
fun[] over(limit: int): int = {
    var[mut] square: int = 0;
    var[mut] side: int = 0;
    loop (true) {
        side = side + 1;
        square = side * side;
        if (square > limit) { return side; };
    };
};

fun[] pick(n: int): int = {
    var found: int = when (n) {
        is (1) { 5; }
        * { while (true) { if (n > 0) { return 20; }; return 30; }; }
    };
    return found;
};

pro[] check_small(n: int): non / int = {
    if (n > 2) { report n * 10; };
    return;
};

pro[] forward(n: int): non / int = {
    check_small(n) || report;
    return;
};

pro[] main(): int = {
    var[mut] total: int = over(10) + pick(1) + pick(2);
    check_small(1) || on (code) { total = total + 1000; };
    check_small(3) || on (code) { total = total + code; };
    forward(4) || { total = total + 2; };
    if (check(forward(9))) { total = total + 1; };
    check_small(3) || forward(5) || on (code) { total = total + code; };
    return total;
};
"#;

const LENT_PAYLOADS: &str = r#"
typ Pair: rec = { x: int, y: int };
typ Held: rec = { tag: int, pair: opt[Pair] };
typ View: rec = { tag: int, pair: Pair[mut, bor] };

pro[] grow(p[mut, bor]: Pair): non = {
    p.x = p.x + 1;
    p.y = p.y + 10;
    return;
};

pro[] grow_int(v[mut, bor]: int): non = {
    v = v + 5;
    return;
};

fun[] sum(p[bor]: Pair): int = {
    return p.x + p.y;
};

pro[] grow_held(h[mut, bor]: Held): non = {
    grow([mut, bor]h.pair[]);
    grow_int([mut, bor]h.pair[].x);
    return;
};

pro[] main(): int = {
    var seed: Pair = { x = 1, y = 2 };
    var[mut] none: opt[Pair] = seed;
    grow([mut, bor]none[]);
    var[mut] total: int = sum([bor]none[]);

    var[mut] held: Held = { tag = 7, pair = seed };
    grow_held([mut, bor]held);
    total = total + sum([bor]held.pair[]);

    var[mut] rows: arr[opt[Pair], 2] = { seed, seed };
    var last: int = 1;
    grow([mut, bor]rows[last][]);
    grow_int([mut, bor]rows[last][].y);
    total = total + sum([bor]rows[last][]) + sum([bor]rows[0][]);

    var[mut] owner: Pair = seed;
    {
        var[mut] view: View = { tag = 1, pair = [mut, bor]owner };
        grow_int([mut, bor]view.pair.y);
        grow([mut, bor]view.pair);
        view.pair.x = view.pair.x + 2;
    };
    return total + sum([bor]owner) + 8;
};
"#;

const NESTED_GLOBALS: &str = r#"
typ Inner: rec = { v: int = 7; w: i16 };
typ Kind: ent = { con[tag = 50] FIRST; con[tag = 10] HELD: Inner; con[tag = 30] PLAIN: int = 5; };
typ Outer: rec = { n: int; inner: Inner; kind: Kind };

var ZERO: Outer;
var NAMED: Outer = { n = 1, inner = { w = 3 }, kind = Kind::HELD({ v = 9, w = 4 }) };
var PLACED: Outer = { 2, { 8, 6 }, Kind.PLAIN };
var MAYBE: opt[Inner] = { w = 2 };
var LONE: Kind = Kind.FIRST;

fun[] value_of(k: Kind): int = {
    when (k) {
        is (Kind::HELD(x)) { return x.v; }
        is (Kind::PLAIN(p)) { return p; }
        * { return 1; }
    }
};

fun[] main(): int = {
    var[mut] score: int = 0;
    if (ZERO.inner.v == 7 and ZERO.n == 0) { score = score + 1; };
    if (NAMED.n == 1 and NAMED.inner.v == 7) { score = score + 1; };
    if (NAMED.inner.w == 3) { score = score + 1; };
    if (value_of(NAMED.kind) == 9) { score = score + 1; };
    if (PLACED.inner.v == 8 and PLACED.inner.w == 6) { score = score + 1; };
    if (value_of(PLACED.kind) == 5) { score = score + 1; };
    if (value_of(LONE) == 1) { score = score + 1; };
    when (MAYBE) {
        on(m) { if (m.v == 7) { score = score + 1; }; if (m.w == 2) { score = score + 1; }; }
        * {}
    };
    return score;
};
"#;

const RECURSIVE_TREE: &str = r#"
typ Tree: rec = {
    value: int,
    below: vec[Tree],
    named: map[int, Tree],
};
fun[] main(): int = {
    var leaf: Tree = { value = 1, below = {}, named = {} };
    var[mut] top: Tree = { value = 2, below = { [cln]leaf }, named = { { 7, [cln]leaf } } };
    top.below.push([cln]top);
    return .len(top.below) + top.below[1].named[7].value + top.value;
};
"#;

mod aarch64_qemu_tests {
    use super::*;
    use crate::direct::{check_direct_eligibility, emit_native_object};
    use crate::ResolvedTarget;
    use std::process::ExitStatus;

    /// Whether a C compiler that links for AArch64 is installed.
    fn can_link() -> bool {
        let found = fol_testkit::aarch64_c_compiler().is_some();
        if !found {
            fol_testkit::skip("no C compiler for AArch64");
        }
        found
    }

    fn build_and_run(name: &str, session: &BackendSession, cfg: &BackendConfig) -> ExitStatus {
        let fixture = fol_testkit::TempFixture::new(&format!("{name}_qemu"));
        let artifact = emit_backend_artifact(session, cfg, fixture.path())
            .unwrap_or_else(|e| panic!("aarch64 build failed for '{name}': {e}"));
        let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
            panic!("expected CompiledBinary");
        };
        Command::new("qemu-aarch64")
            .arg(&binary_path)
            .output()
            .expect("qemu-aarch64 must be available to run AArch64 tests")
            .status
    }

    fn run_code(name: &str, session: &BackendSession, cfg: &BackendConfig) -> i32 {
        let status = build_and_run(name, session, cfg);
        status.code().unwrap_or_else(|| {
            panic!("qemu-aarch64 terminated abnormally for '{name}': {status:?}")
        })
    }

    fn compile_and_run_aarch64(name: &str, source: &str) -> ExitStatus {
        let [debug, release] = [BackendBuildProfile::Debug, BackendBuildProfile::Release]
            .map(|profile| compile_and_run_aarch64_as(name, source, profile));
        assert_eq!(debug, release, "'{name}' differs when it is optimized");
        debug
    }

    fn compile_and_run_aarch64_as(
        name: &str,
        source: &str,
        build_profile: BackendBuildProfile,
    ) -> ExitStatus {
        let src_fixture = fol_testkit::TempFixture::new(&format!("{name}_arm_src"));
        fs::create_dir_all(src_fixture.path()).expect("src dir");
        let entry = src_fixture.path().join("main.fol");
        fs::write(&entry, source).expect("write fol source");
        let workspace = lowered_workspace_from_entry_path(&entry);
        let session = BackendSession::new(workspace);
        let cfg = BackendConfig {
            build_profile,
            machine_target: ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap(),
            ..BackendConfig::default()
        };
        build_and_run(name, &session, &cfg)
    }

    fn compile_and_run_x86_64_code(name: &str, source: &str) -> i32 {
        let src_fixture = fol_testkit::TempFixture::new(&format!("{name}_x64_src"));
        fs::create_dir_all(src_fixture.path()).expect("src dir");
        let entry = src_fixture.path().join("main.fol");
        fs::write(&entry, source).expect("write fol source");
        let workspace = lowered_workspace_from_entry_path(&entry);
        let session = BackendSession::new(workspace);
        let out_fixture = fol_testkit::TempFixture::new(&format!("{name}_x64_out"));
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            ..BackendConfig::default()
        };
        let plan = check_direct_eligibility(&session, &cfg).expect("x86_64 eligibility");
        let _ = emit_native_object(&session, &cfg, &plan).expect("x86_64 obj");
        let artifact = emit_backend_artifact(&session, &cfg, out_fixture.path())
            .unwrap_or_else(|e| panic!("x86_64 direct build failed for '{name}': {e}"));
        let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
            panic!("expected CompiledBinary");
        };
        let (code, _, _) = run_binary(Path::new(&binary_path), &[]);
        code.expect("x86_64 process exited by signal")
    }

    #[test]
    fn aarch64_qemu_scalar_arithmetic_widths_recursion_loops_and_traps() {
        if !can_link() {
            return;
        }
        let src = r#"
fun[] fib(n: int): int = {
    if (n <= 1) {
        return n;
    };
    return fib(n - 1) + fib(n - 2);
};

pro[] main(): int = {
    var a8: i8 = -10;
    var b8: i8 = 3;
    var q8: i8 = a8 / b8;
    var r8: i8 = a8 % b8;
    var u8v: u8 = 250;
    var u16v: u16 = 1000;
    var i16v: i16 = -500;
    var i32v: i32 = -100;
    var u32v: u32 = 300;
    var u64v: u64 = 40;

    var[mut] sum: int = 0;
    var[mut] i: int = 1;
    loop (i <= 5) {
        var[mut] j: int = 1;
        loop (j <= i) {
            sum = sum + j;
            j = j + 1;
        };
        i = i + 1;
    };

    var p: int = 3 ^ 4;
    var bits: int = .bit_or(.bit_and(255, 15), .shl(1, 4));
    var shifted: int = .shr(-32, 2);
    var ushifted: int = .ushr(64, 2);

    var[mut] ok: int = 0;
    var exp_q8: i8 = -3;
    var exp_r8: i8 = -1;
    var exp_u8: u8 = 250;
    var exp_u16: u16 = 1000;
    var exp_i16: i16 = -500;
    var exp_i32: i32 = -100;
    var exp_u32: u32 = 300;
    var exp_u64: u64 = 40;
    if (q8 == exp_q8 and r8 == exp_r8) { ok = ok + 1; };
    if (u8v == exp_u8 and u16v == exp_u16 and i16v == exp_i16) { ok = ok + 1; };
    if (i32v == exp_i32 and u32v == exp_u32 and u64v == exp_u64) { ok = ok + 1; };
    if (fib(10) == 55) { ok = ok + 1; };
    if (sum == 35) { ok = ok + 1; };
    if (p == 81) { ok = ok + 1; };
    if (bits == 31 and shifted == -8 and ushifted == 16) { ok = ok + 1; };
    return ok * 10 + 7;
};
"#;
        let arm_status = compile_and_run_aarch64("arm_scalar_arith", src);
        let arm_code = arm_status.code().expect("expected normal exit");
        let x64_code = compile_and_run_x86_64_code("arm_scalar_arith", src);
        assert_eq!(arm_code, 77);
        assert_eq!(arm_code, x64_code);

        // Overflow trap (i8::MAX + 1) must abort via brk #1.
        let ov_src = r#"
fun[] bump(x: i8): i8 = {
    return x + 1;
};
pro[] main(): int = {
    var v: i8 = bump(127);
    return .widen(v);
};
"#;
        let ov_status = compile_and_run_aarch64("arm_trap_ov", ov_src);
        assert!(
            !ov_status.success(),
            "i8 overflow must trap on aarch64, got {ov_status:?}"
        );

        // Division by zero must abort via brk #1.
        let div0_src = r#"
fun[] div_by(a: int, b: int): int = {
    return a / b;
};
pro[] main(): int = {
    return div_by(42, 0);
};
"#;
        let div0_status = compile_and_run_aarch64("arm_trap_div0", div0_src);
        assert!(
            !div0_status.success(),
            "div-by-zero must trap on aarch64, got {div0_status:?}"
        );
    }

    #[test]
    fn aarch64_qemu_floats_nan_comparisons_and_casts() {
        if !can_link() {
            return;
        }
        let src = r#"
pro[] main(): int = {
    var a: flt = 3.5;
    var b: flt = -2.25;
    var f32a: f32 = 1.5;
    var f32b: f32 = 2.5;
    var nan: flt = 0.0 / 0.0;
    var inf: flt = 1.0 / 0.0;
    var neg_zero: flt = -0.0;

    var[mut] score: int = 0;
    if (a + b == 1.25) { score = score + 1; };
    if (a - b == 5.75) { score = score + 1; };
    if (a * 2.0 == 7.0) { score = score + 1; };
    if (a / 2.0 == 1.75) { score = score + 1; };
    if (-a == -3.5) { score = score + 1; };
    if (f32a + f32b == 4.0) { score = score + 1; };

    // IEEE-754 NaN comparisons (verifies ARM64 mi/ls condition codes).
    if (not (nan == nan)) { score = score + 1; };
    if (nan != nan) { score = score + 1; };
    if (not (nan < 1.0)) { score = score + 1; };
    if (not (nan <= 1.0)) { score = score + 1; };
    if (not (nan > 1.0)) { score = score + 1; };
    if (not (nan >= 1.0)) { score = score + 1; };
    if (not (1.0 < nan)) { score = score + 1; };
    if (not (1.0 <= nan)) { score = score + 1; };

    // Float hooks and casts.
    if (.is_nan(nan) and not .is_nan(a)) { score = score + 1; };
    if (.is_inf(inf) and not .is_inf(a)) { score = score + 1; };
    if (.flt_is_finite(a) and not .flt_is_finite(inf) and not .flt_is_finite(nan)) { score = score + 1; };
    if (.flt_abs(b) == 2.25) { score = score + 1; };
    if (.flt_to_int(-7.8) == -7 and .int_to_flt(42) == 42.0) { score = score + 1; };
    var bits: int = .flt_bits(a);
    if (.flt_from_bits(bits) == a) { score = score + 1; };

    var f32_sum: f32 = f32a + f32b;
    var f32_exp: f32 = 4.0;
    if (f32_sum == f32_exp and not (f32a > f32b) and f32a < f32b) { score = score + 1; };

    return score;
};
"#;
        let arm_status = compile_and_run_aarch64("arm_floats_nan", src);
        let arm_code = arm_status.code().expect("expected normal exit");
        let x64_code = compile_and_run_x86_64_code("arm_floats_nan", src);
        assert_eq!(arm_code, 21);
        assert_eq!(arm_code, x64_code);

        // Verify LoweredInstrKind::Cast (f64->bol, f32->f64, f64->i32, u64->f64) on qemu-aarch64.
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal,
            LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId,
            LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
            LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeTable, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind};
        use fol_types::{FloatWidth, IntWidth};
        use std::collections::BTreeMap;

        let entry_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/workspace/arm_cast_test".to_string(),
            display_name: "app".to_string(),
        };
        let mut table = LoweredTypeTable::new();
        let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let t_f32 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F32));
        let t_bol = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_i32 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I32));
        let t_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_sig);
        let l_zero = main.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_f64),
            name: None,
        });
        let l_negz = main.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(t_f64),
            name: None,
        });
        let l_nan = main.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(t_f64),
            name: None,
        });
        let l_f32 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(t_f32),
            name: None,
        });
        let l_f64 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(4),
            type_id: Some(t_f64),
            name: None,
        });
        let l_i32 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(5),
            type_id: Some(t_i32),
            name: None,
        });
        let l_b1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(6),
            type_id: Some(t_bol),
            name: None,
        });
        let l_b2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(7),
            type_id: Some(t_bol),
            name: None,
        });
        let l_i1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(8),
            type_id: Some(t_i64),
            name: None,
        });
        let l_i2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(9),
            type_id: Some(t_i64),
            name: None,
        });
        let l_i3 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(10),
            type_id: Some(t_i64),
            name: None,
        });
        let l_s1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(11),
            type_id: Some(t_i64),
            name: None,
        });
        let l_res = main.locals.push(LoweredLocal {
            id: LoweredLocalId(12),
            type_id: Some(t_i64),
            name: None,
        });
        let mut push = |res, kind| {
            let id = LoweredInstrId(main.instructions.len());
            main.instructions.push(LoweredInstr {
                id,
                result: res,
                kind,
            })
        };
        let instrs = vec![
            push(
                Some(l_zero),
                LoweredInstrKind::Const(LoweredOperand::Float(0.0f64.to_bits())),
            ),
            push(
                Some(l_negz),
                LoweredInstrKind::Const(LoweredOperand::Float((-0.0f64).to_bits())),
            ),
            push(
                Some(l_nan),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Div,
                    left: l_zero,
                    right: l_zero,
                },
            ),
            push(
                Some(l_f32),
                LoweredInstrKind::Const(LoweredOperand::Float(12.75f64.to_bits())),
            ),
            push(
                Some(l_f64),
                LoweredInstrKind::Cast {
                    operand: l_f32,
                    target_type: t_f64,
                },
            ),
            push(
                Some(l_i32),
                LoweredInstrKind::Cast {
                    operand: l_f64,
                    target_type: t_i32,
                },
            ),
            push(
                Some(l_b1),
                LoweredInstrKind::Cast {
                    operand: l_negz,
                    target_type: t_bol,
                },
            ),
            push(
                Some(l_b2),
                LoweredInstrKind::Cast {
                    operand: l_nan,
                    target_type: t_bol,
                },
            ),
            push(
                Some(l_i1),
                LoweredInstrKind::Cast {
                    operand: l_b1,
                    target_type: t_i64,
                },
            ),
            push(
                Some(l_i2),
                LoweredInstrKind::Cast {
                    operand: l_b2,
                    target_type: t_i64,
                },
            ),
            push(
                Some(l_i3),
                LoweredInstrKind::Cast {
                    operand: l_i32,
                    target_type: t_i64,
                },
            ),
            push(
                Some(l_s1),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_i1,
                    right: l_i2,
                },
            ),
            push(
                Some(l_res),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_s1,
                    right: l_i3,
                },
            ),
        ];
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: instrs,
            terminator: Some(LoweredTerminator::Return { value: Some(l_res) }),
        });
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.routines.push(LoweredRoutineId(0));
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        let mut pkgs = BTreeMap::new();
        pkgs.insert(entry_id.clone(), pkg);
        let cast_ws = LoweredWorkspace::new(
            entry_id.clone(),
            pkgs,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bol),
        );
        let cast_sess = BackendSession::new(cast_ws);
        let cast_cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap(),
            ..BackendConfig::default()
        };
        // (-0.0 as bol = 0) + (NaN as bol = 1) + (12.75f32 as f64 as i32 = 12) = 13
        assert_eq!(run_code("arm_cast_flt_bol", &cast_sess, &cast_cfg), 13);
    }

    #[test]
    fn aarch64_qemu_records_sret_many_args_entries_shells_arrays_globals_and_hooks() {
        if !can_link() {
            return;
        }
        let src = r#"
con BASE: int = 10;
var G_INIT: int = 5;

typ Pair: rec = {
    x: int;
    y: int;
};

con G_PAIR: Pair = { x = 3, y = 4 };

typ Outer: rec = {
    p: Pair;
    z: int;
};

typ Shape: ent = {
    con Circle: int;
    con Box: Pair;
    con Empty;
};

fun[] make_outer_10(
    a0: int, a1: int, a2: int, a3: int, a4: int,
    a5: int, a6: int, a7: int, a8: int, a9: int
): Outer = {
    var s1: int = a0 + a1 + a2 + a3 + a4;
    var s2: int = a5 + a6 + a7 + a8 * 2 + a9 * 3;
    return { p = { x = s1, y = s2 }, z = a8 + a9 };
};

fun[] sum_fp_10(
    f0: flt, f1: flt, f2: flt, f3: flt, f4: flt,
    f5: flt, f6: flt, f7: flt, f8: flt, f9: flt
): flt = {
    return f0 + f1 + f2 + f3 + f4 + f5 + f6 + f7 + f8 * 2.0 + f9 * 3.0;
};

fun[] eval_shape(s: Shape): int = {
    when (s) {
        is(Shape::Circle(r)) {
            return r * r;
        }
        is(Shape::Box(p)) {
            return p.x + p.y;
        }
        is(Shape::Empty) {
            return 7;
        }
    };
    return 0;
};

fun[] checked_div_rec(a: int, b: int): int / int = {
    if (b == 0) {
        report 99;
    };
    return a / b;
};

fun[] add_one(v: int): int = {
    return v + 1;
};

pro[] bump_ref(r[mut, bor]: int): non = {
    r = r + 4;
    return;
};

pro[] main(): int = {
    var[mut] score: int = 0;

    // 10 GPR args + x8 sret record return + nested mutation.
    var[mut] o: Outer = make_outer_10(1, 2, 3, 4, 5, 6, 7, 8, 9, 10);
    // s1 = 15, s2 = 6+7+8+18+30 = 69, z = 19
    if (o.p.x == 15 and o.p.y == 69 and o.z == 19) { score = score + 1; };
    o.p.x = 20;
    if (o.p.x == 20) { score = score + 1; };

    // 10 FP args spilling past d0..d7.
    var fsum: flt = sum_fp_10(1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0);
    // 1+2+3+4+5+6+7+8 + 18 + 30 = 84.0
    if (fsum == 84.0) { score = score + 1; };

    // Entry switch + payloads.
    var s1: Shape = Shape::Circle(4);
    var s2: Shape = Shape::Box({ x = 3, y = 8 });
    var s3: Shape = Shape::Empty;
    if (eval_shape(s1) == 16 and eval_shape(s2) == 11 and eval_shape(s3) == 7) {
        score = score + 1;
    };

    // Optional and Error shells.
    var some_v: opt[int] = 42;
    var none_v: opt[int] = nil;
    when (some_v) {
        on(x) {
            if (x == 42) { score = score + 1; };
        }
        * {}
    };
    when (none_v) {
        on(x) {}
        * { score = score + 1; }
    };

    // Recoverable routine (report / ||).
    var ok_r: int = checked_div_rec(20, 4) || on(err) { err };
    var err_r: int = checked_div_rec(20, 0) || on(err) { err };
    if (ok_r == 5 and err_r == 99) { score = score + 1; };

    // Sized array indexing, mutation, length.
    var[mut] arr: arr[int, 4] = { 10, 20, 30, 40 };
    arr[2] = 99;
    if (.len(arr) == 4 and arr[0] == 10 and arr[2] == 99 and arr[3] == 40) {
        score = score + 1;
    };

    // Mutable borrow.
    var[mut] local_v: int = 11;
    bump_ref([mut, bor]local_v);
    if (local_v == 15) { score = score + 1; };

    // Const & initialized globals (scalar + record).
    if (G_INIT + BASE + G_PAIR.x + G_PAIR.y == 22) { score = score + 1; };

    // Indirect non-capturing routine reference call.
    var fn_ref: {fun (v: int): int} = add_one;
    if (fn_ref(41) == 42) { score = score + 1; };

    // Pure inline hooks (including .narrow ok/err and .ult).
    assert(true);
    if (.clz(1) == 63 and .ctz(8) == 3 and .pop_count(85) == 4) { score = score + 1; };
    if (.rotl(1, 4) == 16 and .rotr(16, 4) == 1) { score = score + 1; };
    if (.min(-5, 3) == -5 and .max(-5, 3) == 3 and .abs(-9) == 9) { score = score + 1; };
    if (.wrapping_add(10, 20) == 30 and .wrapping_sub(10, 3) == 7 and .wrapping_mul(6, 7) == 42) {
        score = score + 1;
    };
    if (.saturating_add(9223372036854775807, 10) == 9223372036854775807) { score = score + 1; };
    if (.saturating_sub(-9223372036854775807, 100) == -9223372036854775808) { score = score + 1; };
    if (.checked_add(10, 5) == 15 and .checked_div(20, 4) == 5) { score = score + 1; };
    var ch: chr = .int_to_chr(65);
    if (.chr_to_int(ch) == 65 and .ult(1, -1)) { score = score + 1; };

    var wide_bad: int = 500;
    var zero_u8: u8 = 0;
    var[mut] caught: int = 0;
    var _n: u8 = .narrow(wide_bad) || on(e) {
        caught = e;
        zero_u8
    };
    var wide_ok: int = 200;
    var ok_u8: u8 = .narrow(wide_ok) || on(_e) { zero_u8 };
    var ok_wide: int = .widen(ok_u8);
    if (caught == 500 and ok_wide == 200) { score = score + 1; };

    return score;
};
"#;
        let arm_status = compile_and_run_aarch64("arm_agg_hooks", src);
        let arm_code = arm_status.code().expect("expected normal exit");
        let x64_code = compile_and_run_x86_64_code("arm_agg_hooks", src);
        assert_eq!(arm_code, 20);
        assert_eq!(arm_code, x64_code);

        // Out-of-bounds array access must trap via brk #1.
        let oob_src = r#"
fun[] get_at(idx: int): int = {
    var arr: arr[int, 3] = { 1, 2, 3 };
    return arr[idx];
};
pro[] main(): int = {
    return get_at(5);
};
"#;
        let oob_status = compile_and_run_aarch64("arm_trap_oob", oob_src);
        assert!(
            !oob_status.success(),
            "array out-of-bounds must trap on aarch64, got {oob_status:?}"
        );
    }

    #[test]
    fn aarch64_qemu_inline_asm_and_object_product() {
        if !can_link() {
            return;
        }
        let asm_src = r#"
asm[] arm_fma_int(a: int, b: int, c: int): int = {
    aarch64 = {
        add x0, x0, x1
        mul x0, x0, x2
        ret
    }
    fallback = {
        return (a + b) * c;
    }
};

asm[] x86_only_with_fallback(x: int): int = {
    x86_64 = {
        lea rax, [rdi + 5]
        ret
    }
    fallback = {
        return x + 5;
    }
};

pro[] main(): int = {
    var r1: int = arm_fma_int(3, 4, 6);
    var r2: int = x86_only_with_fallback(r1);
    return r2;
};
"#;
        let status = compile_and_run_aarch64("arm_inline_asm", asm_src);
        assert_eq!(status.code(), Some(47));

        // Verify BackendProductKind::Object emission via emit_backend_artifact for aarch64-linux-gnu.
        let src_dir = fol_testkit::TempFixture::new("arm_obj_prod_src");
        fs::create_dir_all(src_dir.path()).unwrap();
        let lib_file = src_dir.path().join("lib.fol");
        fs::write(
            &lib_file,
            "fun[exp] triple(x: int): int = {\n    return x * 3;\n};\n\
             asm[exp] thrice(x: int): int = {\n    x86_64 = {\n        lea rax, [rdi + rdi*2]\n        ret\n    }\n\
             fallback = {\n        return x + x + x;\n    }\n};\n",
        )
        .unwrap();
        let workspace = lowered_workspace_from_entry_path(&lib_file);
        let session = BackendSession::new(workspace);
        let aarch64_target = ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap();
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: aarch64_target.clone(),
            artifact_plan: Some(fol_build::plan::ResolvedArtifactPlan {
                name: "arm_triple".to_string(),
                kind: fol_build::plan::ResolvedArtifactKind::Object,
                provenance: Default::default(),
                root_source: "lib.fol".to_string(),
                inputs: Vec::new(),
                fol_model: Default::default(),
                target: aarch64_target,
                optimize: fol_build::BuildOptimizeMode::Debug,
                board: None,
                abi: Default::default(),
                link_plan: Default::default(),
                native_attachments: Default::default(),
                outputs: Vec::new(),
                installs: Vec::new(),
            }),
            ..BackendConfig::default()
        };
        let out_dir = fol_testkit::TempFixture::new("arm_obj_prod_out");
        let artifact = emit_backend_artifact(&session, &cfg, out_dir.path())
            .expect("aarch64 Object product should emit via direct backend");
        let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
            panic!("expected CompiledBinary artifact for aarch64 Object");
        };
        let obj_bytes = fs::read(&binary_path).expect("read emitted aarch64 .o");
        let decoded = asma::object::read_object(&obj_bytes).expect("parse aarch64 .o");
        assert_eq!(decoded.arch, asma::target::Arch::Aarch64);
        assert_eq!(decoded.format, asma::target::ObjectFormat::Elf);
        let runtime: Vec<_> = decoded
            .symbols
            .iter()
            .filter(|symbol| symbol.name.starts_with("fol_rt_"))
            .collect();
        assert!(!runtime.is_empty(), "the runtime is missing");
        for symbol in runtime {
            assert!(!symbol.is_global, "{} is exported", symbol.name);
        }

        // C reaches a routine and the fallback of an assembly routine.
        let exported: Vec<&str> = decoded
            .symbols
            .iter()
            .filter(|symbol| symbol.is_global && symbol.name.starts_with("__fol_fn_"))
            .map(|symbol| symbol.name.as_str())
            .collect();
        assert_eq!(exported.len(), 2, "{exported:?}");
        let mut c_source = String::new();
        let mut checks = Vec::new();
        for name in &exported {
            c_source.push_str(&format!("long {name}(long);\n"));
            checks.push(format!("{name}(argc + 6) == 21"));
        }
        c_source.push_str(&format!(
            "int main(int argc, char **argv) {{ return !({}); }}\n",
            checks.join(" && ")
        ));
        let c_file = src_dir.path().join("main.c");
        fs::write(&c_file, c_source).unwrap();
        let program = src_dir.path().join("c_program");
        let linked = Command::new(fol_testkit::aarch64_c_compiler().unwrap())
            .args(["-O2", "-o"])
            .args([&program, &c_file, Path::new(&binary_path)])
            .output()
            .unwrap();
        assert!(
            linked.status.success(),
            "{}",
            String::from_utf8_lossy(&linked.stderr)
        );
        let ran = Command::new("qemu-aarch64").arg(&program).status().unwrap();
        assert!(ran.success(), "{ran:?}");

        // Exercise run_aarch64_object_under_qemu directly on a standalone object.
        let main_file = src_dir.path().join("main.fol");
        fs::write(&main_file, "pro[] main(): int = {\n    return 23;\n};\n").unwrap();
        let main_ws = lowered_workspace_from_entry_path(&main_file);
        let main_sess = BackendSession::new(main_ws);
        let main_cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap(),
            ..BackendConfig::default()
        };
        assert_eq!(run_code("arm_direct_obj", &main_sess, &main_cfg), 23);
    }

    #[test]
    fn aarch64_qemu_cmp_regressions_routine_nan_opt_entry_and_large_array() {
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredFieldLayout, LoweredInstr, LoweredInstrId,
            LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredOperand, LoweredPackage,
            LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId,
            LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeDecl,
            LoweredTypeDeclKind, LoweredTypeTable, LoweredVariantLayout, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind, SourceUnitId, SymbolId};
        use fol_types::{FloatWidth, IntWidth};
        use std::collections::BTreeMap;
        if !can_link() {
            return;
        }

        let entry_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/workspace/arm_cmp_regressions".to_string(),
            display_name: "app".to_string(),
        };
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let t_bol = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_fn = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let t_fbox = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("x".to_string(), t_f64)]),
            finalized: false,
            nominal: Some("app::FltBox".to_string()),
        });
        let t_opt = table.intern(LoweredType::Optional { inner: t_i64 });
        let t_ent = table.intern(LoweredType::Entry {
            variants: BTreeMap::from([("First".to_string(), None), ("Second".to_string(), None)]),
            finalized: false,
            nominal: None,
        });
        let t_arr = table.intern(LoweredType::Array {
            element_type: t_i64,
            size: Some(100),
        });

        let make_const_fn = |id: usize, name: &str, ret: i128| {
            let mut r = LoweredRoutine::new(LoweredRoutineId(id), name, LoweredBlockId(0));
            r.signature = Some(t_fn);
            let l0 = r.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_i64),
                name: None,
            });
            let iid = r.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l0),
                kind: LoweredInstrKind::Const(LoweredOperand::Int(ret)),
            });
            let _ = r.blocks.push(LoweredBlock {
                id: LoweredBlockId(0),
                instructions: vec![iid],
                terminator: Some(LoweredTerminator::Return { value: Some(l0) }),
            });
            r
        };

        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_fn);
        let mut instrs = Vec::new();
        let new_local = |main: &mut LoweredRoutine, ty: fol_lower::LoweredTypeId| {
            let id = LoweredLocalId(main.locals.len());
            main.locals.push(LoweredLocal {
                id,
                type_id: Some(ty),
                name: None,
            })
        };
        let emit = |main: &mut LoweredRoutine,
                    instrs: &mut Vec<LoweredInstrId>,
                    res: Option<LoweredLocalId>,
                    kind: LoweredInstrKind| {
            let id = LoweredInstrId(main.instructions.len());
            let iid = main.instructions.push(LoweredInstr {
                id,
                result: res,
                kind,
            });
            instrs.push(iid);
        };

        let l_acc = new_local(&mut main, t_i64);
        emit(
            &mut main,
            &mut instrs,
            Some(l_acc),
            LoweredInstrKind::Const(LoweredOperand::Int(0)),
        );
        let check_cmp = |main: &mut LoweredRoutine,
                         instrs: &mut Vec<LoweredInstrId>,
                         op: LoweredBinaryOp,
                         lhs: LoweredLocalId,
                         rhs: LoweredLocalId,
                         expected: bool| {
            let l_b = new_local(main, t_bol);
            emit(
                main,
                instrs,
                Some(l_b),
                LoweredInstrKind::BinaryOp {
                    op,
                    left: lhs,
                    right: rhs,
                },
            );
            let l_exp = new_local(main, t_bol);
            emit(
                main,
                instrs,
                Some(l_exp),
                LoweredInstrKind::Const(LoweredOperand::Bool(expected)),
            );
            let l_ok = new_local(main, t_bol);
            emit(
                main,
                instrs,
                Some(l_ok),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Eq,
                    left: l_b,
                    right: l_exp,
                },
            );
            let l_inc = new_local(main, t_i64);
            emit(
                main,
                instrs,
                Some(l_inc),
                LoweredInstrKind::Cast {
                    operand: l_ok,
                    target_type: t_i64,
                },
            );
            let l_sum = new_local(main, t_i64);
            emit(
                main,
                instrs,
                Some(l_sum),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_acc,
                    right: l_inc,
                },
            );
            emit(
                main,
                instrs,
                None,
                LoweredInstrKind::StoreLocal {
                    local: l_acc,
                    value: l_sum,
                },
            );
        };

        // 1. Routine equality & inequality (3 checks).
        let l_f1 = new_local(&mut main, t_fn);
        let l_f2 = new_local(&mut main, t_fn);
        let l_f3 = new_local(&mut main, t_fn);
        emit(
            &mut main,
            &mut instrs,
            Some(l_f1),
            LoweredInstrKind::RoutineRef {
                routine: LoweredRoutineId(1),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_f2),
            LoweredInstrKind::RoutineRef {
                routine: LoweredRoutineId(1),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_f3),
            LoweredInstrKind::RoutineRef {
                routine: LoweredRoutineId(2),
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_f1,
            l_f2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_f1,
            l_f3,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_f1,
            l_f3,
            false,
        );

        // 2. Aggregate comparison with NaN floats (8 checks).
        let l_z = new_local(&mut main, t_f64);
        let l_nan = new_local(&mut main, t_f64);
        let l_one = new_local(&mut main, t_f64);
        let l_bnan = new_local(&mut main, t_fbox);
        let l_bone = new_local(&mut main, t_fbox);
        emit(
            &mut main,
            &mut instrs,
            Some(l_z),
            LoweredInstrKind::Const(LoweredOperand::Float(0.0f64.to_bits())),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_nan),
            LoweredInstrKind::BinaryOp {
                op: LoweredBinaryOp::Div,
                left: l_z,
                right: l_z,
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_one),
            LoweredInstrKind::Const(LoweredOperand::Float(1.0f64.to_bits())),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_bnan),
            LoweredInstrKind::ConstructRecord {
                type_id: t_fbox,
                fields: vec![("x".to_string(), l_nan)],
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_bone),
            LoweredInstrKind::ConstructRecord {
                type_id: t_fbox,
                fields: vec![("x".to_string(), l_one)],
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_bnan,
            l_bone,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Le,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ge,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_bnan,
            l_bnan,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_bnan,
            l_bnan,
            true,
        );

        // 3. Optional ordering: Some(1) < nil, Some(1) < Some(2), nil == nil (5 checks).
        let l_c1 = new_local(&mut main, t_i64);
        let l_c2 = new_local(&mut main, t_i64);
        let l_o1 = new_local(&mut main, t_opt);
        let l_o2 = new_local(&mut main, t_opt);
        let l_onil = new_local(&mut main, t_opt);
        emit(
            &mut main,
            &mut instrs,
            Some(l_c1),
            LoweredInstrKind::Const(LoweredOperand::Int(1)),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_c2),
            LoweredInstrKind::Const(LoweredOperand::Int(2)),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_o1),
            LoweredInstrKind::ConstructOptional {
                type_id: t_opt,
                value: Some(l_c1),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_o2),
            LoweredInstrKind::ConstructOptional {
                type_id: t_opt,
                value: Some(l_c2),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_onil),
            LoweredInstrKind::ConstructOptional {
                type_id: t_opt,
                value: None,
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_o1,
            l_onil,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_onil,
            l_o1,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_onil,
            l_o1,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_o1,
            l_o2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_onil,
            l_onil,
            true,
        );

        // 4. Non-monotonic Entry ordering by declaration index: First(10) < Second(2) (3 checks).
        let l_e1 = new_local(&mut main, t_ent);
        let l_e2 = new_local(&mut main, t_ent);
        emit(
            &mut main,
            &mut instrs,
            Some(l_e1),
            LoweredInstrKind::ConstructEntry {
                type_id: t_ent,
                variant: "First".to_string(),
                payload: None,
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_e2),
            LoweredInstrKind::ConstructEntry {
                type_id: t_ent,
                variant: "Second".to_string(),
                payload: None,
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_e1,
            l_e2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_e2,
            l_e1,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_e2,
            l_e1,
            false,
        );

        // 5. Large array comparison via counted loop: arr[int, 100] (3 checks).
        let l_a1 = new_local(&mut main, t_arr);
        let l_a2 = new_local(&mut main, t_arr);
        let l_idx99 = new_local(&mut main, t_i64);
        let l_v7 = new_local(&mut main, t_i64);
        emit(
            &mut main,
            &mut instrs,
            Some(l_idx99),
            LoweredInstrKind::Const(LoweredOperand::Int(99)),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_v7),
            LoweredInstrKind::Const(LoweredOperand::Int(7)),
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_a1,
            l_a2,
            true,
        );
        emit(
            &mut main,
            &mut instrs,
            None,
            LoweredInstrKind::StoreIndex {
                base: l_a2,
                path: Vec::new(),
                index: l_idx99,
                value: l_v7,
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_a1,
            l_a2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_a1,
            l_a2,
            true,
        );

        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: instrs,
            terminator: Some(LoweredTerminator::Return { value: Some(l_acc) }),
        });

        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.type_decls.insert(
            SymbolId(1),
            LoweredTypeDecl {
                symbol_id: SymbolId(1),
                source_unit_id: SourceUnitId(0),
                name: "FltBox".to_string(),
                runtime_type: t_fbox,
                kind: LoweredTypeDeclKind::Record {
                    fields: vec![LoweredFieldLayout {
                        name: "x".to_string(),
                        type_id: t_f64,
                    }],
                },
            },
        );
        pkg.type_decls.insert(
            SymbolId(2),
            LoweredTypeDecl {
                symbol_id: SymbolId(2),
                source_unit_id: SourceUnitId(0),
                name: "NonMono".to_string(),
                runtime_type: t_ent,
                kind: LoweredTypeDeclKind::Entry {
                    variants: vec![
                        LoweredVariantLayout {
                            name: "First".to_string(),
                            payload_type: None,
                            discriminant: 10,
                            explicit: true,
                        },
                        LoweredVariantLayout {
                            name: "Second".to_string(),
                            payload_type: None,
                            discriminant: 2,
                            explicit: true,
                        },
                    ],
                },
            },
        );
        pkg.routines.extend([
            LoweredRoutineId(0),
            LoweredRoutineId(1),
            LoweredRoutineId(2),
        ]);
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        pkg.routine_decls
            .insert(LoweredRoutineId(1), make_const_fn(1, "fn_a", 1));
        pkg.routine_decls
            .insert(LoweredRoutineId(2), make_const_fn(2, "fn_b", 2));
        let mut pkgs = BTreeMap::new();
        pkgs.insert(entry_id.clone(), pkg);
        let ws = LoweredWorkspace::new(
            entry_id.clone(),
            pkgs,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bol),
        );

        let sess = BackendSession::new(ws.clone());
        let arm_cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap(),
            ..BackendConfig::default()
        };
        let arm_code = run_code("arm_cmp_regressions", &sess, &arm_cfg);

        let x64_out = compile_direct_with_profile(
            "x64_cmp_regressions",
            &ws,
            BackendBuildProfile::Debug,
            &[],
        );
        assert_eq!(arm_code, 22);
        assert_eq!(Some(arm_code), x64_out.0);
    }

    #[test]
    fn aarch64_qemu_endless_loops_and_handled_procedures() {
        if !can_link() {
            return;
        }
        let status = compile_and_run_aarch64("a64_endless", ENDLESS_AND_PROCEDURES);
        assert_eq!(status.code(), Some(112));
        assert_eq!(
            compile_and_run_x86_64_code("a64_endless", ENDLESS_AND_PROCEDURES),
            112
        );
    }

    #[test]
    fn aarch64_qemu_nested_global_constants() {
        if !can_link() {
            return;
        }
        let status = compile_and_run_aarch64("a64_nested_globals", NESTED_GLOBALS);
        assert_eq!(status.code(), Some(9));
        assert_eq!(
            compile_and_run_x86_64_code("a64_nested_globals", NESTED_GLOBALS),
            9
        );
    }

    #[test]
    fn aarch64_qemu_recursive_type_in_containers() {
        let status = compile_and_run_aarch64("a64_recursive_tree", RECURSIVE_TREE);
        assert_eq!(status.code(), Some(5));
    }

    #[test]
    fn aarch64_qemu_frame_zero_opt_global_void_recover_and_bor_ptr_deref() {
        if !can_link() {
            return;
        }
        let src = r#"
con G_OPT_SOME: opt[int] = 42;
con G_OPT_NIL: opt[int] = nil;

fun[] dirty_stack(): int = {
    var a: int = 123456789;
    var b: int = 987654321;
    var c: int = 555555555;
    var d: int = 777777777;
    return a + b + c + d;
};

fun[] check_zero_locals(): int = {
    var x: int;
    var o: opt[int];
    var[mut] ok: int = 0;
    if (x == 0) { ok = ok + 1; };
    when (o) {
        on(_v) {}
        * { ok = ok + 1; }
    };
    return ok;
};

pro[] main(): int = {
    var[mut] score: int = 0;

    // Dirty stack frame first, then verify zero-initialized locals.
    var _d: int = dirty_stack();
    if (check_zero_locals() == 2) { score = score + 1; };

    // Optional globals initialized to non-nil and nil.
    when (G_OPT_SOME) {
        on(v) {
            if (v == 42) { score = score + 1; };
        }
        * {}
    };
    when (G_OPT_NIL) {
        on(_v) {}
        * { score = score + 1; }
    };

    return score;
};
"#;
        let arm_status = compile_and_run_aarch64("arm_frame_zero_opt_rec", src);
        let arm_code = arm_status.code().expect("expected normal exit");
        let x64_code = compile_and_run_x86_64_code("arm_frame_zero_opt_rec", src);
        assert_eq!(arm_code, 3);
        assert_eq!(arm_code, x64_code);

        // Synthetic MIR test: [bor]ptr[raw, int] DerefPointer/StoreDeref, empty Switch,
        // and void-ok recoverable routine (non / int) with Const(Local) + StoreLocal/LoadLocal.
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal,
            LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId,
            LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
            LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeTable, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind};
        use fol_types::IntWidth;
        use std::collections::BTreeMap;

        let entry_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/workspace/arm_bor_ptr_void_rec".to_string(),
            display_name: "app".to_string(),
        };
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_bol = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_raw_ptr = table.intern(LoweredType::Pointer {
            target: t_i64,
            shared: false,
            weak: false,
            sync: false,
            raw: true,
            mutable: true,
        });
        let t_bor_ptr = table.intern(LoweredType::Borrowed {
            inner: t_raw_ptr,
            mutable: false,
        });
        let t_main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let t_void_rec_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_i64],
            return_type: None,
            error_type: Some(t_i64),
        }));

        // Void-ok recoverable helper: reports 17 when arg == 0, else returns void ok.
        let mut check_void =
            LoweredRoutine::new(LoweredRoutineId(1), "check_void", LoweredBlockId(0));
        check_void.signature = Some(t_void_rec_sig);
        let cv_arg = check_void.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_i64),
            name: Some("v".to_string()),
        });
        check_void.params.push(cv_arg);
        let cv_zero = check_void.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(t_i64),
            name: None,
        });
        let cv_is_err = check_void.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(t_bol),
            name: None,
        });
        let cv_code = check_void.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(t_i64),
            name: None,
        });
        let cv_i0 = check_void.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(cv_zero),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(0)),
        });
        let cv_i1 = check_void.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(cv_is_err),
            kind: LoweredInstrKind::BinaryOp {
                op: LoweredBinaryOp::Eq,
                left: cv_arg,
                right: cv_zero,
            },
        });
        let cv_i2 = check_void.instructions.push(LoweredInstr {
            id: LoweredInstrId(2),
            result: Some(cv_code),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(17)),
        });
        let _ = check_void.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![cv_i0, cv_i1],
            terminator: Some(LoweredTerminator::Branch {
                condition: cv_is_err,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(2),
            }),
        });
        let _ = check_void.blocks.push(LoweredBlock {
            id: LoweredBlockId(1),
            instructions: vec![cv_i2],
            terminator: Some(LoweredTerminator::Report {
                value: Some(cv_code),
            }),
        });
        let _ = check_void.blocks.push(LoweredBlock {
            id: LoweredBlockId(2),
            instructions: Vec::new(),
            terminator: Some(LoweredTerminator::Return { value: None }),
        });

        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_main_sig);
        let l_val = main.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_i64),
            name: None,
        });
        let l_bor_val = main.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(t_raw_ptr),
            name: None,
        });
        let l_bor_ptr = main.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(t_bor_ptr),
            name: None,
        });
        let l_new = main.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(t_i64),
            name: None,
        });
        let l_read = main.locals.push(LoweredLocal {
            id: LoweredLocalId(4),
            type_id: Some(t_i64),
            name: None,
        });
        let l_zero = main.locals.push(LoweredLocal {
            id: LoweredLocalId(5),
            type_id: Some(t_i64),
            name: None,
        });
        let l_rec_raw = main.locals.push(LoweredLocal {
            id: LoweredLocalId(6),
            type_id: None,
            name: None,
        });
        let l_rec_copy = main.locals.push(LoweredLocal {
            id: LoweredLocalId(7),
            type_id: None,
            name: None,
        });
        let l_is_err = main.locals.push(LoweredLocal {
            id: LoweredLocalId(8),
            type_id: Some(t_bol),
            name: None,
        });
        let l_err_val = main.locals.push(LoweredLocal {
            id: LoweredLocalId(9),
            type_id: Some(t_i64),
            name: None,
        });
        let l_is_err_i = main.locals.push(LoweredLocal {
            id: LoweredLocalId(10),
            type_id: Some(t_i64),
            name: None,
        });
        let l_sum1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(11),
            type_id: Some(t_i64),
            name: None,
        });
        let l_total = main.locals.push(LoweredLocal {
            id: LoweredLocalId(12),
            type_id: Some(t_i64),
            name: None,
        });

        let mut push = |res, kind| {
            let id = LoweredInstrId(main.instructions.len());
            main.instructions.push(LoweredInstr {
                id,
                result: res,
                kind,
            })
        };
        let b0_instrs = vec![
            push(
                Some(l_val),
                LoweredInstrKind::Const(LoweredOperand::Int(11)),
            ),
            push(
                Some(l_bor_val),
                LoweredInstrKind::ConstructBorrow {
                    type_id: t_raw_ptr,
                    owner: l_val,
                    path: Vec::new(),
                    mutable: true,
                },
            ),
            push(
                Some(l_bor_ptr),
                LoweredInstrKind::ConstructBorrow {
                    type_id: t_bor_ptr,
                    owner: l_bor_val,
                    path: Vec::new(),
                    mutable: false,
                },
            ),
            push(
                Some(l_new),
                LoweredInstrKind::Const(LoweredOperand::Int(55)),
            ),
            push(
                None,
                LoweredInstrKind::StoreDeref {
                    pointer: l_bor_ptr,
                    value: l_new,
                },
            ),
            push(
                Some(l_read),
                LoweredInstrKind::DerefPointer {
                    pointer: l_bor_ptr,
                    consuming: false,
                },
            ),
            push(
                Some(l_zero),
                LoweredInstrKind::Const(LoweredOperand::Int(0)),
            ),
            push(
                Some(l_rec_raw),
                LoweredInstrKind::Call {
                    callee: LoweredRoutineId(1),
                    args: vec![l_zero],
                    error_type: Some(t_i64),
                },
            ),
            push(
                None,
                LoweredInstrKind::StoreLocal {
                    local: l_rec_copy,
                    value: l_rec_raw,
                },
            ),
            push(
                Some(l_is_err),
                LoweredInstrKind::CheckRecoverable {
                    operand: l_rec_copy,
                },
            ),
            push(
                Some(l_err_val),
                LoweredInstrKind::ExtractRecoverableError {
                    operand: l_rec_copy,
                },
            ),
            push(
                Some(l_is_err_i),
                LoweredInstrKind::Cast {
                    operand: l_is_err,
                    target_type: t_i64,
                },
            ),
            push(
                Some(l_sum1),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_read,
                    right: l_err_val,
                },
            ),
            push(
                Some(l_total),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_sum1,
                    right: l_is_err_i,
                },
            ),
        ];
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: b0_instrs,
            terminator: Some(LoweredTerminator::Switch {
                scrutinee: l_total,
                cases: Vec::new(),
                default: Some(LoweredBlockId(1)),
            }),
        });
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(1),
            instructions: Vec::new(),
            terminator: Some(LoweredTerminator::Return {
                value: Some(l_total),
            }),
        });

        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.routines
            .extend([LoweredRoutineId(0), LoweredRoutineId(1)]);
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        pkg.routine_decls.insert(LoweredRoutineId(1), check_void);
        let mut pkgs = BTreeMap::new();
        pkgs.insert(entry_id.clone(), pkg);
        let ws = LoweredWorkspace::new(
            entry_id.clone(),
            pkgs,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bol),
        );
        let sess = BackendSession::new(ws.clone());
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap(),
            ..BackendConfig::default()
        };
        // 55 (borrowed ptr StoreDeref/DerefPointer) + 17 (void-ok reported err) + 1 (is_err) = 73
        let arm_mir_code = run_code("arm_bor_ptr_void_rec", &sess, &cfg);
        let x64_mir_out = compile_direct_with_profile(
            "x64_bor_ptr_void_rec",
            &ws,
            BackendBuildProfile::Debug,
            &[],
        );
        assert_eq!(arm_mir_code, 73);
        assert_eq!(Some(arm_mir_code), x64_mir_out.0);
    }
}

mod riscv64_qemu_tests {
    use super::*;
    use crate::direct::{
        check_direct_eligibility, check_riscv64_object_entry_eligibility, emit_native_object,
        emit_riscv64_object,
    };
    use crate::ResolvedTarget;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::process::ExitStatus;

    fn read_u16_le(bytes: &[u8], off: usize) -> u16 {
        u16::from_le_bytes(bytes[off..off + 2].try_into().unwrap())
    }

    fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
    }

    fn read_u64_le(bytes: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
    }

    fn read_i64_le(bytes: &[u8], off: usize) -> i64 {
        i64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
    }

    fn read_cstr(bytes: &[u8], off: usize) -> String {
        let end = bytes[off..]
            .iter()
            .position(|&b| b == 0)
            .map(|p| off + p)
            .unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[off..end]).into_owned()
    }

    fn align_up_usize(val: usize, align: usize) -> usize {
        (val + align - 1) & !(align - 1)
    }

    fn assemble_riscv64_start_stub() -> Vec<u8> {
        use asma::arch::riscv64::regs::gpr;
        use asma::ir::{
            AbiSignature, AbiType, Function, FunctionItem, Instruction, Module, Operand, Section,
            SymbolRef,
        };
        use asma::target::{Arch, CallingConv};

        let mut func = Function::new(
            "_start",
            Arch::Riscv64,
            AbiSignature::new(Vec::new(), AbiType::Void, CallingConv::Lp64d),
        );
        func.items = vec![
            FunctionItem::Inst(Instruction::new(
                Arch::Riscv64,
                "call",
                vec![Operand::Symbol(SymbolRef::plain("main"))],
            )),
            FunctionItem::Inst(Instruction::new(
                Arch::Riscv64,
                "li",
                vec![Operand::Reg(gpr(17)), Operand::Imm(94)],
            )),
            FunctionItem::Inst(Instruction::new(Arch::Riscv64, "ecall", Vec::new())),
        ];
        let mut text = Section::text(Arch::Riscv64);
        text.functions.push(func);
        let mut module = Module::new(Arch::Riscv64, CallingConv::Lp64d);
        module.sections.push(text);
        let assembled = asma::assemble_module(&module).expect("assemble rv64 _start stub");
        assert_eq!(assembled.sections[0].bytes.len(), 16);
        assembled.sections[0].bytes.clone()
    }

    fn patch_riscv64_reloc(
        buf: &mut [u8],
        patch_off: usize,
        pc: u64,
        target: u64,
        r_type: u32,
        pcrel_hi_deltas: &HashMap<u64, i64>,
    ) {
        match r_type {
            // R_RISCV_CALL_PLT (19): auipc + jalr pair
            19 => {
                let delta = target as i64 - pc as i64;
                let hi20 = (((delta + 0x800) >> 12) as u32) & 0xfffff;
                let lo12 = (delta as u32) & 0xfff;
                let w0 = u32::from_le_bytes(buf[patch_off..patch_off + 4].try_into().unwrap());
                let w1 = u32::from_le_bytes(buf[patch_off + 4..patch_off + 8].try_into().unwrap());
                let nw0 = (w0 & 0x0000_0fff) | (hi20 << 12);
                let nw1 = (w1 & 0x000f_ffff) | (lo12 << 20);
                buf[patch_off..patch_off + 4].copy_from_slice(&nw0.to_le_bytes());
                buf[patch_off + 4..patch_off + 8].copy_from_slice(&nw1.to_le_bytes());
            }
            // R_RISCV_PCREL_HI20 (23): auipc
            23 => {
                let delta = target as i64 - pc as i64;
                let hi20 = (((delta + 0x800) >> 12) as u32) & 0xfffff;
                let w0 = u32::from_le_bytes(buf[patch_off..patch_off + 4].try_into().unwrap());
                let nw0 = (w0 & 0x0000_0fff) | (hi20 << 12);
                buf[patch_off..patch_off + 4].copy_from_slice(&nw0.to_le_bytes());
            }
            // R_RISCV_PCREL_LO12_I (24): addi referencing paired auipc anchor symbol
            24 => {
                let delta = *pcrel_hi_deltas.get(&target).unwrap_or_else(|| {
                    panic!(
                        "R_RISCV_PCREL_LO12_I at 0x{pc:x} references 0x{target:x} without paired HI20"
                    )
                });
                let lo12 = (delta as u32) & 0xfff;
                let w0 = u32::from_le_bytes(buf[patch_off..patch_off + 4].try_into().unwrap());
                let nw0 = (w0 & 0x000f_ffff) | (lo12 << 20);
                buf[patch_off..patch_off + 4].copy_from_slice(&nw0.to_le_bytes());
            }
            // R_RISCV_JAL (17)
            17 => {
                let u = (target as i64 - pc as i64) as u32;
                let b20 = (u >> 20) & 1;
                let b10_1 = (u >> 1) & 0x3ff;
                let b11 = (u >> 11) & 1;
                let b19_12 = (u >> 12) & 0xff;
                let w0 = u32::from_le_bytes(buf[patch_off..patch_off + 4].try_into().unwrap());
                let nw0 =
                    (w0 & 0x0000_0fff) | (b20 << 31) | (b10_1 << 21) | (b11 << 20) | (b19_12 << 12);
                buf[patch_off..patch_off + 4].copy_from_slice(&nw0.to_le_bytes());
            }
            // R_RISCV_BRANCH (16)
            16 => {
                let u = (target as i64 - pc as i64) as u32;
                let b12 = (u >> 12) & 1;
                let b10_5 = (u >> 5) & 0x3f;
                let b4_1 = (u >> 1) & 0xf;
                let b11 = (u >> 11) & 1;
                let w0 = u32::from_le_bytes(buf[patch_off..patch_off + 4].try_into().unwrap());
                let nw0 =
                    (w0 & 0x01ff_f07f) | (b12 << 31) | (b10_5 << 25) | (b4_1 << 8) | (b11 << 7);
                buf[patch_off..patch_off + 4].copy_from_slice(&nw0.to_le_bytes());
            }
            other => panic!("unsupported RISC-V 64 ELF relocation type {other}"),
        }
    }

    fn link_riscv64_static_elf(obj_bytes: &[u8]) -> Vec<u8> {
        let decoded = asma::object::read_object(obj_bytes).expect("read_object on riscv64 .o");
        assert_eq!(decoded.arch, asma::target::Arch::Riscv64);
        assert_eq!(decoded.format, asma::target::ObjectFormat::Elf);
        let disasm =
            asma::object::disassemble_object(obj_bytes, None).expect("disassemble riscv64 .o");
        assert!(
            !disasm.sections.is_empty(),
            "disassembled module should have sections"
        );

        let e_shoff = read_u64_le(obj_bytes, 40) as usize;
        let e_shentsize = read_u16_le(obj_bytes, 58) as usize;
        let e_shnum = read_u16_le(obj_bytes, 60) as usize;
        let e_shstrndx = read_u16_le(obj_bytes, 62) as usize;

        struct Shdr {
            name: String,
            sh_type: u32,
            sh_offset: usize,
            sh_size: usize,
            sh_link: usize,
            sh_info: usize,
        }
        let shstr_hdr_off = e_shoff + e_shstrndx * e_shentsize;
        let shstr_off = read_u64_le(obj_bytes, shstr_hdr_off + 24) as usize;

        let mut shdrs = Vec::with_capacity(e_shnum);
        for i in 0..e_shnum {
            let off = e_shoff + i * e_shentsize;
            let name_off = read_u32_le(obj_bytes, off) as usize;
            let sh_type = read_u32_le(obj_bytes, off + 4);
            let sh_offset = read_u64_le(obj_bytes, off + 24) as usize;
            let sh_size = read_u64_le(obj_bytes, off + 32) as usize;
            let sh_link = read_u32_le(obj_bytes, off + 40) as usize;
            let sh_info = read_u32_le(obj_bytes, off + 44) as usize;
            shdrs.push(Shdr {
                name: read_cstr(obj_bytes, shstr_off + name_off),
                sh_type,
                sh_offset,
                sh_size,
                sh_link,
                sh_info,
            });
        }

        let find_sec = |name: &str| shdrs.iter().position(|s| s.name == name);
        let text_idx = find_sec(".text").expect("missing .text");
        let rodata_idx = find_sec(".rodata");
        let data_idx = find_sec(".data");
        let bss_idx = find_sec(".bss");
        let symtab_idx = find_sec(".symtab").expect("missing .symtab");
        let strtab_idx = shdrs[symtab_idx].sh_link;
        let rela_text_idx = shdrs
            .iter()
            .position(|s| s.sh_type == 4 && s.sh_info == text_idx);

        let stub = assemble_riscv64_start_stub();
        let obj_text = &obj_bytes
            [shdrs[text_idx].sh_offset..shdrs[text_idx].sh_offset + shdrs[text_idx].sh_size];
        let obj_rodata = rodata_idx
            .map(|i| &obj_bytes[shdrs[i].sh_offset..shdrs[i].sh_offset + shdrs[i].sh_size])
            .unwrap_or(&[]);
        let obj_data = data_idx
            .map(|i| &obj_bytes[shdrs[i].sh_offset..shdrs[i].sh_offset + shdrs[i].sh_size])
            .unwrap_or(&[]);
        let bss_size = bss_idx.map(|i| shdrs[i].sh_size).unwrap_or(0);

        const BASE_VADDR: u64 = 0x40_0000;
        const TEXT_OFF: usize = 0x1000;
        let start_vaddr = BASE_VADDR + TEXT_OFF as u64;
        let obj_text_vaddr = start_vaddr + stub.len() as u64;
        let rodata_off = align_up_usize(TEXT_OFF + stub.len() + obj_text.len(), 16);
        let rodata_vaddr = BASE_VADDR + rodata_off as u64;
        let seg1_end = rodata_off + obj_rodata.len();

        let seg2_off = align_up_usize(seg1_end, 0x1_0000);
        let seg2_vaddr = BASE_VADDR + seg2_off as u64;
        let data_vaddr = seg2_vaddr;
        let bss_rel = align_up_usize(obj_data.len(), 16);
        let bss_vaddr = seg2_vaddr + bss_rel as u64;
        let seg2_filesz = obj_data.len();
        let seg2_memsz = (bss_rel + bss_size).max(16);

        let sec_vaddr = |idx: usize| -> Option<u64> {
            if idx == text_idx {
                Some(obj_text_vaddr)
            } else if rodata_idx == Some(idx) {
                Some(rodata_vaddr)
            } else if data_idx == Some(idx) {
                Some(data_vaddr)
            } else if bss_idx == Some(idx) {
                Some(bss_vaddr)
            } else {
                None
            }
        };

        let symtab_off = shdrs[symtab_idx].sh_offset;
        let sym_count = shdrs[symtab_idx].sh_size / 24;
        let strtab_off = shdrs[strtab_idx].sh_offset;
        let mut sym_addrs: Vec<Option<u64>> = vec![None; sym_count];
        let mut main_vaddr: Option<u64> = None;

        for (i, slot) in sym_addrs.iter_mut().enumerate().take(sym_count) {
            let s_off = symtab_off + i * 24;
            let st_name = read_u32_le(obj_bytes, s_off) as usize;
            let st_shndx = read_u16_le(obj_bytes, s_off + 6) as usize;
            let st_value = read_u64_le(obj_bytes, s_off + 8);
            let name = read_cstr(obj_bytes, strtab_off + st_name);
            if let Some(base) = sec_vaddr(st_shndx) {
                let addr = base + st_value;
                *slot = Some(addr);
                if name == "main" {
                    main_vaddr = Some(addr);
                }
            }
        }
        let main_vaddr = main_vaddr.expect("riscv64 object must export 'main'");

        let total_file_len = seg2_off + seg2_filesz;
        let mut elf = vec![0u8; total_file_len];

        // ELF64 header (EM_RISCV = 243, ET_EXEC = 2, EF_RISCV_FLOAT_ABI_DOUBLE = 4)
        elf[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        elf[4] = 2;
        elf[5] = 1;
        elf[6] = 1;
        elf[16..18].copy_from_slice(&2u16.to_le_bytes());
        elf[18..20].copy_from_slice(&243u16.to_le_bytes());
        elf[20..24].copy_from_slice(&1u32.to_le_bytes());
        elf[24..32].copy_from_slice(&start_vaddr.to_le_bytes());
        elf[32..40].copy_from_slice(&64u64.to_le_bytes());
        elf[48..52].copy_from_slice(&4u32.to_le_bytes());
        elf[52..54].copy_from_slice(&64u16.to_le_bytes());
        elf[54..56].copy_from_slice(&56u16.to_le_bytes());
        elf[56..58].copy_from_slice(&2u16.to_le_bytes());

        let write_phdr = |buf: &mut [u8],
                          idx: usize,
                          flags: u32,
                          offset: u64,
                          vaddr: u64,
                          filesz: u64,
                          memsz: u64| {
            let off = 64 + idx * 56;
            buf[off..off + 4].copy_from_slice(&1u32.to_le_bytes());
            buf[off + 4..off + 8].copy_from_slice(&flags.to_le_bytes());
            buf[off + 8..off + 16].copy_from_slice(&offset.to_le_bytes());
            buf[off + 16..off + 24].copy_from_slice(&vaddr.to_le_bytes());
            buf[off + 24..off + 32].copy_from_slice(&vaddr.to_le_bytes());
            buf[off + 32..off + 40].copy_from_slice(&filesz.to_le_bytes());
            buf[off + 40..off + 48].copy_from_slice(&memsz.to_le_bytes());
            buf[off + 48..off + 56].copy_from_slice(&0x1_0000u64.to_le_bytes());
        };
        write_phdr(
            &mut elf,
            0,
            5,
            0,
            BASE_VADDR,
            seg1_end as u64,
            seg1_end as u64,
        );
        write_phdr(
            &mut elf,
            1,
            6,
            seg2_off as u64,
            seg2_vaddr,
            seg2_filesz as u64,
            seg2_memsz as u64,
        );

        elf[TEXT_OFF..TEXT_OFF + stub.len()].copy_from_slice(&stub);
        elf[TEXT_OFF + stub.len()..TEXT_OFF + stub.len() + obj_text.len()]
            .copy_from_slice(obj_text);
        elf[rodata_off..rodata_off + obj_rodata.len()].copy_from_slice(obj_rodata);
        elf[seg2_off..seg2_off + obj_data.len()].copy_from_slice(obj_data);

        let mut pcrel_hi_deltas: HashMap<u64, i64> = HashMap::new();
        patch_riscv64_reloc(
            &mut elf,
            TEXT_OFF,
            start_vaddr,
            main_vaddr,
            19,
            &pcrel_hi_deltas,
        );

        if let Some(rela_idx) = rela_text_idx {
            let rela_off = shdrs[rela_idx].sh_offset;
            let rela_count = shdrs[rela_idx].sh_size / 24;
            let mut entries = Vec::with_capacity(rela_count);
            for i in 0..rela_count {
                let r = rela_off + i * 24;
                let r_offset = read_u64_le(obj_bytes, r);
                let r_info = read_u64_le(obj_bytes, r + 8);
                let r_addend = read_i64_le(obj_bytes, r + 16);
                let r_sym = (r_info >> 32) as usize;
                let r_type = (r_info & 0xffff_ffff) as u32;
                let sym_addr = sym_addrs[r_sym].unwrap_or_else(|| {
                    let s_off = symtab_off + r_sym * 24;
                    let st_name = read_u32_le(obj_bytes, s_off) as usize;
                    let name = read_cstr(obj_bytes, strtab_off + st_name);
                    panic!("unresolved RISC-V 64 symbol '{name}' in static ELF link");
                });
                let target = (sym_addr as i64 + r_addend) as u64;
                let pc = obj_text_vaddr + r_offset;
                if r_type == 23 {
                    pcrel_hi_deltas.insert(pc, target as i64 - pc as i64);
                }
                entries.push((r_offset, pc, target, r_type));
            }
            for (r_offset, pc, target, r_type) in entries {
                let patch_off = TEXT_OFF + stub.len() + r_offset as usize;
                patch_riscv64_reloc(&mut elf, patch_off, pc, target, r_type, &pcrel_hi_deltas);
            }
        }

        elf
    }

    fn run_riscv64_object_exit_status(name: &str, obj_bytes: &[u8]) -> ExitStatus {
        let elf = link_riscv64_static_elf(obj_bytes);
        let fixture = fol_testkit::TempFixture::new(&format!("{name}_rv_qemu"));
        fs::create_dir_all(fixture.path()).expect("qemu temp dir");
        let bin_path = fixture.path().join("prog_riscv64");
        fs::write(&bin_path, &elf).expect("write riscv64 elf");
        let mut perms = fs::metadata(&bin_path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin_path, perms).expect("chmod riscv64 elf");

        let output = Command::new("qemu-riscv64")
            .current_dir(fixture.path())
            .arg(&bin_path)
            .output()
            .expect("qemu-riscv64 must be available to run RISC-V 64 tests");
        output.status
    }

    fn run_riscv64_object_under_qemu(name: &str, obj_bytes: &[u8]) -> i32 {
        let status = run_riscv64_object_exit_status(name, obj_bytes);
        status.code().unwrap_or_else(|| {
            panic!("qemu-riscv64 terminated abnormally for '{name}': {status:?}")
        })
    }

    fn compile_and_run_riscv64(name: &str, source: &str) -> ExitStatus {
        let [debug, release] = [BackendBuildProfile::Debug, BackendBuildProfile::Release]
            .map(|profile| compile_and_run_riscv64_as(name, source, profile));
        assert_eq!(debug, release, "'{name}' differs when it is optimized");
        debug
    }

    fn compile_and_run_riscv64_as(
        name: &str,
        source: &str,
        build_profile: BackendBuildProfile,
    ) -> ExitStatus {
        let src_fixture = fol_testkit::TempFixture::new(&format!("{name}_rv_src"));
        fs::create_dir_all(src_fixture.path()).expect("src dir");
        let entry = src_fixture.path().join("main.fol");
        fs::write(&entry, source).expect("write fol source");
        let workspace = lowered_workspace_from_entry_path(&entry);
        let session = BackendSession::new(workspace);
        let cfg = BackendConfig {
            build_profile,
            machine_target: ResolvedTarget::resolve("riscv64gc-unknown-none-elf").unwrap(),
            ..BackendConfig::default()
        };
        let plan = check_riscv64_object_entry_eligibility(&session, &cfg)
            .unwrap_or_else(|e| panic!("riscv64 eligibility failed for '{name}': {e}"));
        let obj = emit_riscv64_object(&session, &cfg, &plan)
            .unwrap_or_else(|e| panic!("riscv64 codegen failed for '{name}': {e}"));
        run_riscv64_object_exit_status(name, &obj)
    }

    fn compile_and_run_x86_64_code(name: &str, source: &str) -> i32 {
        let src_fixture = fol_testkit::TempFixture::new(&format!("{name}_rvx64_src"));
        fs::create_dir_all(src_fixture.path()).expect("src dir");
        let entry = src_fixture.path().join("main.fol");
        fs::write(&entry, source).expect("write fol source");
        let workspace = lowered_workspace_from_entry_path(&entry);
        let session = BackendSession::new(workspace);
        let out_fixture = fol_testkit::TempFixture::new(&format!("{name}_rvx64_out"));
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            ..BackendConfig::default()
        };
        let plan = check_direct_eligibility(&session, &cfg).expect("x86_64 eligibility");
        let _ = emit_native_object(&session, &cfg, &plan).expect("x86_64 obj");
        let artifact = emit_backend_artifact(&session, &cfg, out_fixture.path())
            .unwrap_or_else(|e| panic!("x86_64 direct build failed for '{name}': {e}"));
        let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
            panic!("expected CompiledBinary");
        };
        let (code, _, _) = run_binary(Path::new(&binary_path), &[]);
        code.expect("x86_64 process exited by signal")
    }

    #[test]
    fn riscv64_qemu_scalar_arithmetic_widths_recursion_loops_and_traps() {
        let src = r#"
fun[] fib(n: int): int = {
    if (n <= 1) {
        return n;
    };
    return fib(n - 1) + fib(n - 2);
};

pro[] main(): int = {
    var a8: i8 = -10;
    var b8: i8 = 3;
    var q8: i8 = a8 / b8;
    var r8: i8 = a8 % b8;
    var u8v: u8 = 250;
    var u16v: u16 = 1000;
    var i16v: i16 = -500;
    var i32v: i32 = -100;
    var u32v: u32 = 300;
    var u64v: u64 = 40;

    var[mut] sum: int = 0;
    var[mut] i: int = 1;
    loop (i <= 5) {
        var[mut] j: int = 1;
        loop (j <= i) {
            sum = sum + j;
            j = j + 1;
        };
        i = i + 1;
    };

    var p: int = 3 ^ 4;
    var bits: int = .bit_or(.bit_and(255, 15), .shl(1, 4));
    var shifted: int = .shr(-32, 2);
    var ushifted: int = .ushr(64, 2);

    var[mut] ok: int = 0;
    var exp_q8: i8 = -3;
    var exp_r8: i8 = -1;
    var exp_u8: u8 = 250;
    var exp_u16: u16 = 1000;
    var exp_i16: i16 = -500;
    var exp_i32: i32 = -100;
    var exp_u32: u32 = 300;
    var exp_u64: u64 = 40;
    if (q8 == exp_q8 and r8 == exp_r8) { ok = ok + 1; };
    if (u8v == exp_u8 and u16v == exp_u16 and i16v == exp_i16) { ok = ok + 1; };
    if (i32v == exp_i32 and u32v == exp_u32 and u64v == exp_u64) { ok = ok + 1; };
    if (fib(10) == 55) { ok = ok + 1; };
    if (sum == 35) { ok = ok + 1; };
    if (p == 81) { ok = ok + 1; };
    if (bits == 31 and shifted == -8 and ushifted == 16) { ok = ok + 1; };
    return ok * 10 + 7;
};
"#;
        let rv_status = compile_and_run_riscv64("rv_scalar_arith", src);
        let rv_code = rv_status.code().expect("expected normal exit");
        let x64_code = compile_and_run_x86_64_code("rv_scalar_arith", src);
        assert_eq!(rv_code, 77);
        assert_eq!(rv_code, x64_code);

        // Overflow trap (i8::MAX + 1) must abort via ebreak.
        let ov_src = r#"
fun[] bump(x: i8): i8 = {
    return x + 1;
};
pro[] main(): int = {
    var v: i8 = bump(127);
    return .widen(v);
};
"#;
        let ov_status = compile_and_run_riscv64("rv_trap_ov", ov_src);
        assert!(
            !ov_status.success(),
            "i8 overflow must trap on riscv64, got {ov_status:?}"
        );

        // Division by zero must abort via ebreak.
        let div0_src = r#"
fun[] div_by(a: int, b: int): int = {
    return a / b;
};
pro[] main(): int = {
    return div_by(42, 0);
};
"#;
        let div0_status = compile_and_run_riscv64("rv_trap_div0", div0_src);
        assert!(
            !div0_status.success(),
            "div-by-zero must trap on riscv64, got {div0_status:?}"
        );
    }

    #[test]
    fn riscv64_qemu_floats_nan_comparisons_and_casts() {
        let src = r#"
pro[] main(): int = {
    var a: flt = 3.5;
    var b: flt = -2.25;
    var f32a: f32 = 1.5;
    var f32b: f32 = 2.5;
    var nan: flt = 0.0 / 0.0;
    var inf: flt = 1.0 / 0.0;
    var neg_zero: flt = -0.0;

    var[mut] score: int = 0;
    if (a + b == 1.25) { score = score + 1; };
    if (a - b == 5.75) { score = score + 1; };
    if (a * 2.0 == 7.0) { score = score + 1; };
    if (a / 2.0 == 1.75) { score = score + 1; };
    if (-a == -3.5) { score = score + 1; };
    if (f32a + f32b == 4.0) { score = score + 1; };

    // IEEE-754 NaN comparisons.
    if (not (nan == nan)) { score = score + 1; };
    if (nan != nan) { score = score + 1; };
    if (not (nan < 1.0)) { score = score + 1; };
    if (not (nan <= 1.0)) { score = score + 1; };
    if (not (nan > 1.0)) { score = score + 1; };
    if (not (nan >= 1.0)) { score = score + 1; };
    if (not (1.0 < nan)) { score = score + 1; };
    if (not (1.0 <= nan)) { score = score + 1; };

    // Float hooks and truncating float-to-int conversions.
    if (.is_nan(nan) and not .is_nan(a)) { score = score + 1; };
    if (.is_inf(inf) and not .is_inf(a)) { score = score + 1; };
    if (.flt_is_finite(a) and not .flt_is_finite(inf) and not .flt_is_finite(nan)) { score = score + 1; };
    if (.flt_abs(b) == 2.25) { score = score + 1; };
    if (.flt_to_int(-7.8) == -7 and .flt_to_int(3.8) == 3 and .int_to_flt(42) == 42.0) { score = score + 1; };
    var bits: int = .flt_bits(a);
    if (.flt_from_bits(bits) == a) { score = score + 1; };

    var f32_sum: f32 = f32a + f32b;
    var f32_exp: f32 = 4.0;
    if (f32_sum == f32_exp and not (f32a > f32b) and f32a < f32b) { score = score + 1; };

    return score;
};
"#;
        let rv_status = compile_and_run_riscv64("rv_floats_nan", src);
        let rv_code = rv_status.code().expect("expected normal exit");
        let x64_code = compile_and_run_x86_64_code("rv_floats_nan", src);
        assert_eq!(rv_code, 21);
        assert_eq!(rv_code, x64_code);

        // Verify LoweredInstrKind::Cast (f64->bol, f32->f64, f64->i32) on qemu-riscv64.
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal,
            LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId,
            LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
            LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeTable, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind};
        use fol_types::{FloatWidth, IntWidth};
        use std::collections::BTreeMap;

        let entry_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/workspace/rv_cast_test".to_string(),
            display_name: "app".to_string(),
        };
        let mut table = LoweredTypeTable::new();
        let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let t_f32 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F32));
        let t_bol = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_i32 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I32));
        let t_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_sig);
        let l_zero = main.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_f64),
            name: None,
        });
        let l_negz = main.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(t_f64),
            name: None,
        });
        let l_nan = main.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(t_f64),
            name: None,
        });
        let l_f32 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(t_f32),
            name: None,
        });
        let l_f64 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(4),
            type_id: Some(t_f64),
            name: None,
        });
        let l_i32 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(5),
            type_id: Some(t_i32),
            name: None,
        });
        let l_b1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(6),
            type_id: Some(t_bol),
            name: None,
        });
        let l_b2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(7),
            type_id: Some(t_bol),
            name: None,
        });
        let l_i1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(8),
            type_id: Some(t_i64),
            name: None,
        });
        let l_i2 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(9),
            type_id: Some(t_i64),
            name: None,
        });
        let l_i3 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(10),
            type_id: Some(t_i64),
            name: None,
        });
        let l_s1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(11),
            type_id: Some(t_i64),
            name: None,
        });
        let l_res = main.locals.push(LoweredLocal {
            id: LoweredLocalId(12),
            type_id: Some(t_i64),
            name: None,
        });
        let mut push = |res, kind| {
            let id = LoweredInstrId(main.instructions.len());
            main.instructions.push(LoweredInstr {
                id,
                result: res,
                kind,
            })
        };
        let instrs = vec![
            push(
                Some(l_zero),
                LoweredInstrKind::Const(LoweredOperand::Float(0.0f64.to_bits())),
            ),
            push(
                Some(l_negz),
                LoweredInstrKind::Const(LoweredOperand::Float((-0.0f64).to_bits())),
            ),
            push(
                Some(l_nan),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Div,
                    left: l_zero,
                    right: l_zero,
                },
            ),
            push(
                Some(l_f32),
                LoweredInstrKind::Const(LoweredOperand::Float(12.75f64.to_bits())),
            ),
            push(
                Some(l_f64),
                LoweredInstrKind::Cast {
                    operand: l_f32,
                    target_type: t_f64,
                },
            ),
            push(
                Some(l_i32),
                LoweredInstrKind::Cast {
                    operand: l_f64,
                    target_type: t_i32,
                },
            ),
            push(
                Some(l_b1),
                LoweredInstrKind::Cast {
                    operand: l_negz,
                    target_type: t_bol,
                },
            ),
            push(
                Some(l_b2),
                LoweredInstrKind::Cast {
                    operand: l_nan,
                    target_type: t_bol,
                },
            ),
            push(
                Some(l_i1),
                LoweredInstrKind::Cast {
                    operand: l_b1,
                    target_type: t_i64,
                },
            ),
            push(
                Some(l_i2),
                LoweredInstrKind::Cast {
                    operand: l_b2,
                    target_type: t_i64,
                },
            ),
            push(
                Some(l_i3),
                LoweredInstrKind::Cast {
                    operand: l_i32,
                    target_type: t_i64,
                },
            ),
            push(
                Some(l_s1),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_i1,
                    right: l_i2,
                },
            ),
            push(
                Some(l_res),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_s1,
                    right: l_i3,
                },
            ),
        ];
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: instrs,
            terminator: Some(LoweredTerminator::Return { value: Some(l_res) }),
        });
        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.routines.push(LoweredRoutineId(0));
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        let mut pkgs = BTreeMap::new();
        pkgs.insert(entry_id.clone(), pkg);
        let cast_ws = LoweredWorkspace::new(
            entry_id.clone(),
            pkgs,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bol),
        );
        let cast_sess = BackendSession::new(cast_ws);
        let cast_cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: ResolvedTarget::resolve("riscv64gc-unknown-none-elf").unwrap(),
            ..BackendConfig::default()
        };
        let cast_plan =
            check_riscv64_object_entry_eligibility(&cast_sess, &cast_cfg).expect("cast plan");
        let cast_obj = emit_riscv64_object(&cast_sess, &cast_cfg, &cast_plan).expect("cast obj");
        // (-0.0 as bol = 0) + (NaN as bol = 1) + (12.75f32 as f64 as i32 = 12) = 13
        assert_eq!(
            run_riscv64_object_under_qemu("rv_cast_flt_bol", &cast_obj),
            13
        );
    }

    #[test]
    fn riscv64_qemu_records_sret_many_args_entries_shells_arrays_globals_and_hooks() {
        let src = r#"
con BASE: int = 10;
var G_INIT: int = 5;

typ Pair: rec = {
    x: int;
    y: int;
};

con G_PAIR: Pair = { x = 3, y = 4 };

typ Outer: rec = {
    p: Pair;
    z: int;
};

typ Shape: ent = {
    con Circle: int;
    con Box: Pair;
    con Empty;
};

fun[] make_outer_10(
    a0: int, a1: int, a2: int, a3: int, a4: int,
    a5: int, a6: int, a7: int, a8: int, a9: int
): Outer = {
    var s1: int = a0 + a1 + a2 + a3 + a4;
    var s2: int = a5 + a6 + a7 + a8 * 2 + a9 * 3;
    return { p = { x = s1, y = s2 }, z = a8 + a9 };
};

fun[] sum_fp_10(
    f0: flt, f1: flt, f2: flt, f3: flt, f4: flt,
    f5: flt, f6: flt, f7: flt, f8: flt, f9: flt
): flt = {
    return f0 + f1 + f2 + f3 + f4 + f5 + f6 + f7 + f8 * 2.0 + f9 * 3.0;
};

fun[] eval_shape(s: Shape): int = {
    when (s) {
        is(Shape::Circle(r)) {
            return r * r;
        }
        is(Shape::Box(p)) {
            return p.x + p.y;
        }
        is(Shape::Empty) {
            return 7;
        }
    };
    return 0;
};

fun[] checked_div_rec(a: int, b: int): int / int = {
    if (b == 0) {
        report 99;
    };
    return a / b;
};

fun[] add_one(v: int): int = {
    return v + 1;
};

pro[] bump_ref(r[mut, bor]: int): non = {
    r = r + 4;
    return;
};

pro[] main(): int = {
    var[mut] score: int = 0;

    // 10 GPR args + a0 sret record return + nested mutation.
    var[mut] o: Outer = make_outer_10(1, 2, 3, 4, 5, 6, 7, 8, 9, 10);
    if (o.p.x == 15 and o.p.y == 69 and o.z == 19) { score = score + 1; };
    o.p.x = 20;
    if (o.p.x == 20) { score = score + 1; };

    // 10 FP args spilling past fa0..fa7.
    var fsum: flt = sum_fp_10(1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0);
    if (fsum == 84.0) { score = score + 1; };

    // Entry switch + payloads.
    var s1: Shape = Shape::Circle(4);
    var s2: Shape = Shape::Box({ x = 3, y = 8 });
    var s3: Shape = Shape::Empty;
    if (eval_shape(s1) == 16 and eval_shape(s2) == 11 and eval_shape(s3) == 7) {
        score = score + 1;
    };

    // Optional shells.
    var some_v: opt[int] = 42;
    var none_v: opt[int] = nil;
    when (some_v) {
        on(x) {
            if (x == 42) { score = score + 1; };
        }
        * {}
    };
    when (none_v) {
        on(x) {}
        * { score = score + 1; }
    };

    // Recoverable routine (report / ||).
    var ok_r: int = checked_div_rec(20, 4) || on(err) { err };
    var err_r: int = checked_div_rec(20, 0) || on(err) { err };
    if (ok_r == 5 and err_r == 99) { score = score + 1; };

    // Sized array indexing, mutation, length.
    var[mut] arr: arr[int, 4] = { 10, 20, 30, 40 };
    arr[2] = 99;
    if (.len(arr) == 4 and arr[0] == 10 and arr[2] == 99 and arr[3] == 40) {
        score = score + 1;
    };

    // Mutable borrow.
    var[mut] local_v: int = 11;
    bump_ref([mut, bor]local_v);
    if (local_v == 15) { score = score + 1; };

    // Const & initialized globals (scalar + record).
    if (G_INIT + BASE + G_PAIR.x + G_PAIR.y == 22) { score = score + 1; };

    // Indirect non-capturing routine reference call.
    var fn_ref: {fun (v: int): int} = add_one;
    if (fn_ref(41) == 42) { score = score + 1; };

    // Pure inline hooks (including zero-input clz/ctz/pop_count/rotl/rotr, narrow ok/err, ult).
    assert(true);
    if (.clz(1) == 63 and .clz(0) == 64 and .ctz(8) == 3 and .ctz(0) == 64 and .pop_count(85) == 4 and .pop_count(0) == 0) {
        score = score + 1;
    };
    if (.rotl(1, 4) == 16 and .rotr(16, 4) == 1 and .rotl(7, 0) == 7 and .rotr(7, 0) == 7) {
        score = score + 1;
    };
    if (.min(-5, 3) == -5 and .max(-5, 3) == 3 and .abs(-9) == 9) { score = score + 1; };
    if (.wrapping_add(10, 20) == 30 and .wrapping_sub(10, 3) == 7 and .wrapping_mul(6, 7) == 42) {
        score = score + 1;
    };
    if (.saturating_add(9223372036854775807, 10) == 9223372036854775807) { score = score + 1; };
    if (.saturating_sub(-9223372036854775807, 100) == -9223372036854775808) { score = score + 1; };
    if (.checked_add(10, 5) == 15 and .checked_div(20, 4) == 5) { score = score + 1; };
    var ch: chr = .int_to_chr(65);
    if (.chr_to_int(ch) == 65 and .ult(1, -1)) { score = score + 1; };

    var wide_bad: int = 500;
    var zero_u8: u8 = 0;
    var[mut] caught: int = 0;
    var _n: u8 = .narrow(wide_bad) || on(e) {
        caught = e;
        zero_u8
    };
    var wide_ok: int = 200;
    var ok_u8: u8 = .narrow(wide_ok) || on(_e) { zero_u8 };
    var ok_wide: int = .widen(ok_u8);
    if (caught == 500 and ok_wide == 200) { score = score + 1; };

    return score;
};
"#;
        let rv_status = compile_and_run_riscv64("rv_agg_hooks", src);
        let rv_code = rv_status.code().expect("expected normal exit");
        let x64_code = compile_and_run_x86_64_code("rv_agg_hooks", src);
        assert_eq!(rv_code, 20);
        assert_eq!(rv_code, x64_code);

        // Out-of-bounds array access must trap via ebreak.
        let oob_src = r#"
fun[] get_at(idx: int): int = {
    var arr: arr[int, 3] = { 1, 2, 3 };
    return arr[idx];
};
pro[] main(): int = {
    return get_at(5);
};
"#;
        let oob_status = compile_and_run_riscv64("rv_trap_oob", oob_src);
        assert!(
            !oob_status.success(),
            "array out-of-bounds must trap on riscv64, got {oob_status:?}"
        );
    }

    #[test]
    fn riscv64_qemu_inline_asm_and_object_product() {
        let asm_src = r#"
asm[] rv_fma_int(a: int, b: int, c: int): int = {
    riscv64 = {
        add a0, a0, a1
        mul a0, a0, a2
        ret
    }
    fallback = {
        return (a + b) * c;
    }
};

asm[] x86_only_with_fallback(x: int): int = {
    x86_64 = {
        lea rax, [rdi + 5]
        ret
    }
    fallback = {
        return x + 5;
    }
};

pro[] main(): int = {
    var r1: int = rv_fma_int(3, 4, 6);
    var r2: int = x86_only_with_fallback(r1);
    return r2;
};
"#;
        let status = compile_and_run_riscv64("rv_inline_asm", asm_src);
        assert_eq!(status.code(), Some(47));

        // Verify BackendProductKind::Object emission via emit_backend_artifact for riscv64gc-unknown-none-elf.
        let src_dir = fol_testkit::TempFixture::new("rv_obj_prod_src");
        fs::create_dir_all(src_dir.path()).unwrap();
        let lib_file = src_dir.path().join("lib.fol");
        fs::write(
            &lib_file,
            "fun[exp] triple(x: int): int = {\n    return x * 3;\n};\n",
        )
        .unwrap();
        let workspace = lowered_workspace_from_entry_path(&lib_file);
        let session = BackendSession::new(workspace);
        let rv_target = ResolvedTarget::resolve("riscv64gc-unknown-none-elf").unwrap();
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: rv_target.clone(),
            artifact_plan: Some(fol_build::plan::ResolvedArtifactPlan {
                name: "rv_triple".to_string(),
                kind: fol_build::plan::ResolvedArtifactKind::Object,
                provenance: Default::default(),
                root_source: "lib.fol".to_string(),
                inputs: Vec::new(),
                fol_model: Default::default(),
                target: rv_target,
                optimize: fol_build::BuildOptimizeMode::Debug,
                board: None,
                abi: Default::default(),
                link_plan: Default::default(),
                native_attachments: Default::default(),
                outputs: Vec::new(),
                installs: Vec::new(),
            }),
            ..BackendConfig::default()
        };
        let out_dir = fol_testkit::TempFixture::new("rv_obj_prod_out");
        let artifact = emit_backend_artifact(&session, &cfg, out_dir.path())
            .expect("riscv64 Object product should emit via direct backend");
        let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
            panic!("expected CompiledBinary artifact for riscv64 Object");
        };
        let obj_bytes = fs::read(&binary_path).expect("read emitted riscv64 .o");
        let decoded = asma::object::read_object(&obj_bytes).expect("parse riscv64 .o");
        assert_eq!(decoded.arch, asma::target::Arch::Riscv64);
        assert_eq!(decoded.format, asma::target::ObjectFormat::Elf);
        let disasm = asma::object::disassemble_object(&obj_bytes, None).expect("disasm .o");
        assert!(!disasm.sections.is_empty());

        // Exercise run_riscv64_object_under_qemu directly on a standalone object.
        let main_file = src_dir.path().join("main.fol");
        fs::write(&main_file, "pro[] main(): int = {\n    return 23;\n};\n").unwrap();
        let main_ws = lowered_workspace_from_entry_path(&main_file);
        let main_sess = BackendSession::new(main_ws);
        let main_cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: ResolvedTarget::resolve("riscv64gc-unknown-none-elf").unwrap(),
            ..BackendConfig::default()
        };
        let main_plan =
            check_riscv64_object_entry_eligibility(&main_sess, &main_cfg).expect("main plan");
        let main_obj = emit_riscv64_object(&main_sess, &main_cfg, &main_plan).expect("main obj");
        assert_eq!(
            run_riscv64_object_under_qemu("rv_direct_obj", &main_obj),
            23
        );
    }

    #[test]
    fn riscv64_qemu_cmp_regressions_routine_nan_opt_entry_and_large_array() {
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredFieldLayout, LoweredInstr, LoweredInstrId,
            LoweredInstrKind, LoweredLocal, LoweredLocalId, LoweredOperand, LoweredPackage,
            LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId,
            LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeDecl,
            LoweredTypeDeclKind, LoweredTypeTable, LoweredVariantLayout, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind, SourceUnitId, SymbolId};
        use fol_types::{FloatWidth, IntWidth};
        use std::collections::BTreeMap;

        let entry_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/workspace/rv_cmp_regressions".to_string(),
            display_name: "app".to_string(),
        };
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let t_bol = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_fn = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let t_fbox = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("x".to_string(), t_f64)]),
            finalized: false,
            nominal: Some("app::FltBox".to_string()),
        });
        let t_opt = table.intern(LoweredType::Optional { inner: t_i64 });
        let t_ent = table.intern(LoweredType::Entry {
            variants: BTreeMap::from([("First".to_string(), None), ("Second".to_string(), None)]),
            finalized: false,
            nominal: None,
        });
        let t_arr = table.intern(LoweredType::Array {
            element_type: t_i64,
            size: Some(100),
        });

        let make_const_fn = |id: usize, name: &str, ret: i128| {
            let mut r = LoweredRoutine::new(LoweredRoutineId(id), name, LoweredBlockId(0));
            r.signature = Some(t_fn);
            let l0 = r.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_i64),
                name: None,
            });
            let iid = r.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l0),
                kind: LoweredInstrKind::Const(LoweredOperand::Int(ret)),
            });
            let _ = r.blocks.push(LoweredBlock {
                id: LoweredBlockId(0),
                instructions: vec![iid],
                terminator: Some(LoweredTerminator::Return { value: Some(l0) }),
            });
            r
        };

        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_fn);
        let mut instrs = Vec::new();
        let new_local = |main: &mut LoweredRoutine, ty: fol_lower::LoweredTypeId| {
            let id = LoweredLocalId(main.locals.len());
            main.locals.push(LoweredLocal {
                id,
                type_id: Some(ty),
                name: None,
            })
        };
        let emit = |main: &mut LoweredRoutine,
                    instrs: &mut Vec<LoweredInstrId>,
                    res: Option<LoweredLocalId>,
                    kind: LoweredInstrKind| {
            let id = LoweredInstrId(main.instructions.len());
            let iid = main.instructions.push(LoweredInstr {
                id,
                result: res,
                kind,
            });
            instrs.push(iid);
        };

        let l_acc = new_local(&mut main, t_i64);
        emit(
            &mut main,
            &mut instrs,
            Some(l_acc),
            LoweredInstrKind::Const(LoweredOperand::Int(0)),
        );
        let check_cmp = |main: &mut LoweredRoutine,
                         instrs: &mut Vec<LoweredInstrId>,
                         op: LoweredBinaryOp,
                         lhs: LoweredLocalId,
                         rhs: LoweredLocalId,
                         expected: bool| {
            let l_b = new_local(main, t_bol);
            emit(
                main,
                instrs,
                Some(l_b),
                LoweredInstrKind::BinaryOp {
                    op,
                    left: lhs,
                    right: rhs,
                },
            );
            let l_exp = new_local(main, t_bol);
            emit(
                main,
                instrs,
                Some(l_exp),
                LoweredInstrKind::Const(LoweredOperand::Bool(expected)),
            );
            let l_ok = new_local(main, t_bol);
            emit(
                main,
                instrs,
                Some(l_ok),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Eq,
                    left: l_b,
                    right: l_exp,
                },
            );
            let l_inc = new_local(main, t_i64);
            emit(
                main,
                instrs,
                Some(l_inc),
                LoweredInstrKind::Cast {
                    operand: l_ok,
                    target_type: t_i64,
                },
            );
            let l_sum = new_local(main, t_i64);
            emit(
                main,
                instrs,
                Some(l_sum),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_acc,
                    right: l_inc,
                },
            );
            emit(
                main,
                instrs,
                None,
                LoweredInstrKind::StoreLocal {
                    local: l_acc,
                    value: l_sum,
                },
            );
        };

        // 1. Routine equality & inequality (3 checks).
        let l_f1 = new_local(&mut main, t_fn);
        let l_f2 = new_local(&mut main, t_fn);
        let l_f3 = new_local(&mut main, t_fn);
        emit(
            &mut main,
            &mut instrs,
            Some(l_f1),
            LoweredInstrKind::RoutineRef {
                routine: LoweredRoutineId(1),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_f2),
            LoweredInstrKind::RoutineRef {
                routine: LoweredRoutineId(1),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_f3),
            LoweredInstrKind::RoutineRef {
                routine: LoweredRoutineId(2),
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_f1,
            l_f2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_f1,
            l_f3,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_f1,
            l_f3,
            false,
        );

        // 2. Aggregate comparison with NaN floats (8 checks).
        let l_z = new_local(&mut main, t_f64);
        let l_nan = new_local(&mut main, t_f64);
        let l_one = new_local(&mut main, t_f64);
        let l_bnan = new_local(&mut main, t_fbox);
        let l_bone = new_local(&mut main, t_fbox);
        emit(
            &mut main,
            &mut instrs,
            Some(l_z),
            LoweredInstrKind::Const(LoweredOperand::Float(0.0f64.to_bits())),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_nan),
            LoweredInstrKind::BinaryOp {
                op: LoweredBinaryOp::Div,
                left: l_z,
                right: l_z,
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_one),
            LoweredInstrKind::Const(LoweredOperand::Float(1.0f64.to_bits())),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_bnan),
            LoweredInstrKind::ConstructRecord {
                type_id: t_fbox,
                fields: vec![("x".to_string(), l_nan)],
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_bone),
            LoweredInstrKind::ConstructRecord {
                type_id: t_fbox,
                fields: vec![("x".to_string(), l_one)],
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_bnan,
            l_bone,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Le,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ge,
            l_bnan,
            l_bone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_bnan,
            l_bnan,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_bnan,
            l_bnan,
            true,
        );

        // 3. Optional ordering: Some(1) < nil, Some(1) < Some(2), nil == nil (5 checks).
        let l_c1 = new_local(&mut main, t_i64);
        let l_c2 = new_local(&mut main, t_i64);
        let l_o1 = new_local(&mut main, t_opt);
        let l_o2 = new_local(&mut main, t_opt);
        let l_onil = new_local(&mut main, t_opt);
        emit(
            &mut main,
            &mut instrs,
            Some(l_c1),
            LoweredInstrKind::Const(LoweredOperand::Int(1)),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_c2),
            LoweredInstrKind::Const(LoweredOperand::Int(2)),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_o1),
            LoweredInstrKind::ConstructOptional {
                type_id: t_opt,
                value: Some(l_c1),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_o2),
            LoweredInstrKind::ConstructOptional {
                type_id: t_opt,
                value: Some(l_c2),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_onil),
            LoweredInstrKind::ConstructOptional {
                type_id: t_opt,
                value: None,
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_o1,
            l_onil,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_onil,
            l_o1,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_onil,
            l_o1,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_o1,
            l_o2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_onil,
            l_onil,
            true,
        );

        // 4. Non-monotonic Entry ordering by declaration index: First(10) < Second(2) (3 checks).
        let l_e1 = new_local(&mut main, t_ent);
        let l_e2 = new_local(&mut main, t_ent);
        emit(
            &mut main,
            &mut instrs,
            Some(l_e1),
            LoweredInstrKind::ConstructEntry {
                type_id: t_ent,
                variant: "First".to_string(),
                payload: None,
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_e2),
            LoweredInstrKind::ConstructEntry {
                type_id: t_ent,
                variant: "Second".to_string(),
                payload: None,
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_e1,
            l_e2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_e2,
            l_e1,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_e2,
            l_e1,
            false,
        );

        // 5. Large array comparison via counted loop: arr[int, 100] (3 checks).
        let l_a1 = new_local(&mut main, t_arr);
        let l_a2 = new_local(&mut main, t_arr);
        let l_idx99 = new_local(&mut main, t_i64);
        let l_v7 = new_local(&mut main, t_i64);
        emit(
            &mut main,
            &mut instrs,
            Some(l_idx99),
            LoweredInstrKind::Const(LoweredOperand::Int(99)),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_v7),
            LoweredInstrKind::Const(LoweredOperand::Int(7)),
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_a1,
            l_a2,
            true,
        );
        emit(
            &mut main,
            &mut instrs,
            None,
            LoweredInstrKind::StoreIndex {
                base: l_a2,
                path: Vec::new(),
                index: l_idx99,
                value: l_v7,
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_a1,
            l_a2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_a1,
            l_a2,
            true,
        );

        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: instrs,
            terminator: Some(LoweredTerminator::Return { value: Some(l_acc) }),
        });

        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.type_decls.insert(
            SymbolId(1),
            LoweredTypeDecl {
                symbol_id: SymbolId(1),
                source_unit_id: SourceUnitId(0),
                name: "FltBox".to_string(),
                runtime_type: t_fbox,
                kind: LoweredTypeDeclKind::Record {
                    fields: vec![LoweredFieldLayout {
                        name: "x".to_string(),
                        type_id: t_f64,
                    }],
                },
            },
        );
        pkg.type_decls.insert(
            SymbolId(2),
            LoweredTypeDecl {
                symbol_id: SymbolId(2),
                source_unit_id: SourceUnitId(0),
                name: "NonMono".to_string(),
                runtime_type: t_ent,
                kind: LoweredTypeDeclKind::Entry {
                    variants: vec![
                        LoweredVariantLayout {
                            name: "First".to_string(),
                            payload_type: None,
                            discriminant: 10,
                            explicit: true,
                        },
                        LoweredVariantLayout {
                            name: "Second".to_string(),
                            payload_type: None,
                            discriminant: 2,
                            explicit: true,
                        },
                    ],
                },
            },
        );
        pkg.routines.extend([
            LoweredRoutineId(0),
            LoweredRoutineId(1),
            LoweredRoutineId(2),
        ]);
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        pkg.routine_decls
            .insert(LoweredRoutineId(1), make_const_fn(1, "fn_a", 1));
        pkg.routine_decls
            .insert(LoweredRoutineId(2), make_const_fn(2, "fn_b", 2));
        let mut pkgs = BTreeMap::new();
        pkgs.insert(entry_id.clone(), pkg);
        let ws = LoweredWorkspace::new(
            entry_id.clone(),
            pkgs,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bol),
        );

        let sess = BackendSession::new(ws.clone());
        let rv_cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: ResolvedTarget::resolve("riscv64gc-unknown-none-elf").unwrap(),
            ..BackendConfig::default()
        };
        let rv_plan = check_riscv64_object_entry_eligibility(&sess, &rv_cfg).expect("rv cmp plan");
        let rv_obj = emit_riscv64_object(&sess, &rv_cfg, &rv_plan).expect("rv cmp obj");
        let rv_code = run_riscv64_object_under_qemu("rv_cmp_regressions", &rv_obj);

        let x64_out = compile_direct_with_profile(
            "rv_x64_cmp_regressions",
            &ws,
            BackendBuildProfile::Debug,
            &[],
        );
        assert_eq!(rv_code, 22);
        assert_eq!(Some(rv_code), x64_out.0);
    }

    #[test]
    fn riscv64_qemu_endless_loops_and_handled_procedures() {
        let status = compile_and_run_riscv64("rv_endless", ENDLESS_AND_PROCEDURES);
        assert_eq!(status.code(), Some(112));
    }

    #[test]
    fn riscv64_qemu_loans_of_payloads() {
        let status = compile_and_run_riscv64("rv_lent_payloads", LENT_PAYLOADS);
        assert_eq!(status.code(), Some(84));
        let empty = LENT_PAYLOADS.replace(
            "var[mut] none: opt[Pair] = seed;",
            "var[mut] none: opt[Pair] = nil;",
        );
        assert_ne!(empty, LENT_PAYLOADS);
        let status = compile_and_run_riscv64("rv_lent_nil", &empty);
        assert_eq!(status.code(), None, "a loan out of nil has to trap");
    }

    #[test]
    fn riscv64_qemu_nested_global_constants() {
        let status = compile_and_run_riscv64("rv_nested_globals", NESTED_GLOBALS);
        assert_eq!(status.code(), Some(9));
    }

    #[test]
    fn riscv64_refuses_a_recursive_type_in_containers() {
        let folder = fol_testkit::TempFixture::new("rv_recursive_tree");
        fs::create_dir_all(folder.path()).expect("source folder");
        let entry = folder.path().join("main.fol");
        fs::write(&entry, RECURSIVE_TREE).expect("source file");
        let session = BackendSession::new(lowered_workspace_from_entry_path(&entry));
        let cfg = BackendConfig {
            machine_target: ResolvedTarget::resolve("riscv64gc-unknown-none-elf").unwrap(),
            ..BackendConfig::default()
        };
        let error = check_riscv64_object_entry_eligibility(&session, &cfg)
            .expect_err("growing containers need the hosted runtime");
        assert!(error.to_string().contains("hosted runtime"), "{error}");
    }

    #[test]
    fn riscv64_qemu_frame_zero_opt_global_void_recover_and_bor_ptr_deref() {
        let src = r#"
con G_OPT_SOME: opt[int] = 42;
con G_OPT_NIL: opt[int] = nil;

fun[] dirty_stack(): int = {
    var a: int = 123456789;
    var b: int = 987654321;
    var c: int = 555555555;
    var d: int = 777777777;
    return a + b + c + d;
};

fun[] check_zero_locals(): int = {
    var x: int;
    var o: opt[int];
    var[mut] ok: int = 0;
    if (x == 0) { ok = ok + 1; };
    when (o) {
        on(_v) {}
        * { ok = ok + 1; }
    };
    return ok;
};

pro[] main(): int = {
    var[mut] score: int = 0;

    // Dirty stack frame first, then verify zero-initialized locals.
    var _d: int = dirty_stack();
    if (check_zero_locals() == 2) { score = score + 1; };

    // Optional globals initialized to non-nil and nil.
    when (G_OPT_SOME) {
        on(v) {
            if (v == 42) { score = score + 1; };
        }
        * {}
    };
    when (G_OPT_NIL) {
        on(_v) {}
        * { score = score + 1; }
    };

    return score;
};
"#;
        let rv_status = compile_and_run_riscv64("rv_frame_zero_opt_rec", src);
        let rv_code = rv_status.code().expect("expected normal exit");
        let x64_code = compile_and_run_x86_64_code("rv_frame_zero_opt_rec", src);
        assert_eq!(rv_code, 3);
        assert_eq!(rv_code, x64_code);

        // Synthetic MIR test: [bor]ptr[raw, int] DerefPointer/StoreDeref, empty Switch,
        // and void-ok recoverable routine (non / int) with StoreLocal/LoadLocal.
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal,
            LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId,
            LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
            LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeTable, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind};
        use fol_types::IntWidth;
        use std::collections::BTreeMap;

        let entry_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/workspace/rv_bor_ptr_void_rec".to_string(),
            display_name: "app".to_string(),
        };
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_bol = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_raw_ptr = table.intern(LoweredType::Pointer {
            target: t_i64,
            shared: false,
            weak: false,
            sync: false,
            raw: true,
            mutable: true,
        });
        let t_bor_ptr = table.intern(LoweredType::Borrowed {
            inner: t_raw_ptr,
            mutable: false,
        });
        let t_main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let t_void_rec_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_i64],
            return_type: None,
            error_type: Some(t_i64),
        }));

        let mut check_void =
            LoweredRoutine::new(LoweredRoutineId(1), "check_void", LoweredBlockId(0));
        check_void.signature = Some(t_void_rec_sig);
        let cv_arg = check_void.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_i64),
            name: Some("v".to_string()),
        });
        check_void.params.push(cv_arg);
        let cv_zero = check_void.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(t_i64),
            name: None,
        });
        let cv_is_err = check_void.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(t_bol),
            name: None,
        });
        let cv_code = check_void.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(t_i64),
            name: None,
        });
        let cv_i0 = check_void.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(cv_zero),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(0)),
        });
        let cv_i1 = check_void.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(cv_is_err),
            kind: LoweredInstrKind::BinaryOp {
                op: LoweredBinaryOp::Eq,
                left: cv_arg,
                right: cv_zero,
            },
        });
        let cv_i2 = check_void.instructions.push(LoweredInstr {
            id: LoweredInstrId(2),
            result: Some(cv_code),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(17)),
        });
        let _ = check_void.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![cv_i0, cv_i1],
            terminator: Some(LoweredTerminator::Branch {
                condition: cv_is_err,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(2),
            }),
        });
        let _ = check_void.blocks.push(LoweredBlock {
            id: LoweredBlockId(1),
            instructions: vec![cv_i2],
            terminator: Some(LoweredTerminator::Report {
                value: Some(cv_code),
            }),
        });
        let _ = check_void.blocks.push(LoweredBlock {
            id: LoweredBlockId(2),
            instructions: Vec::new(),
            terminator: Some(LoweredTerminator::Return { value: None }),
        });

        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_main_sig);
        let l_val = main.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_i64),
            name: None,
        });
        let l_bor_val = main.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(t_raw_ptr),
            name: None,
        });
        let l_bor_ptr = main.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(t_bor_ptr),
            name: None,
        });
        let l_new = main.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(t_i64),
            name: None,
        });
        let l_read = main.locals.push(LoweredLocal {
            id: LoweredLocalId(4),
            type_id: Some(t_i64),
            name: None,
        });
        let l_zero = main.locals.push(LoweredLocal {
            id: LoweredLocalId(5),
            type_id: Some(t_i64),
            name: None,
        });
        let l_rec_raw = main.locals.push(LoweredLocal {
            id: LoweredLocalId(6),
            type_id: None,
            name: None,
        });
        let l_rec_copy = main.locals.push(LoweredLocal {
            id: LoweredLocalId(7),
            type_id: None,
            name: None,
        });
        let l_is_err = main.locals.push(LoweredLocal {
            id: LoweredLocalId(8),
            type_id: Some(t_bol),
            name: None,
        });
        let l_err_val = main.locals.push(LoweredLocal {
            id: LoweredLocalId(9),
            type_id: Some(t_i64),
            name: None,
        });
        let l_is_err_i = main.locals.push(LoweredLocal {
            id: LoweredLocalId(10),
            type_id: Some(t_i64),
            name: None,
        });
        let l_sum1 = main.locals.push(LoweredLocal {
            id: LoweredLocalId(11),
            type_id: Some(t_i64),
            name: None,
        });
        let l_total = main.locals.push(LoweredLocal {
            id: LoweredLocalId(12),
            type_id: Some(t_i64),
            name: None,
        });

        let mut push = |res, kind| {
            let id = LoweredInstrId(main.instructions.len());
            main.instructions.push(LoweredInstr {
                id,
                result: res,
                kind,
            })
        };
        let b0_instrs = vec![
            push(
                Some(l_val),
                LoweredInstrKind::Const(LoweredOperand::Int(11)),
            ),
            push(
                Some(l_bor_val),
                LoweredInstrKind::ConstructBorrow {
                    type_id: t_raw_ptr,
                    owner: l_val,
                    path: Vec::new(),
                    mutable: true,
                },
            ),
            push(
                Some(l_bor_ptr),
                LoweredInstrKind::ConstructBorrow {
                    type_id: t_bor_ptr,
                    owner: l_bor_val,
                    path: Vec::new(),
                    mutable: false,
                },
            ),
            push(
                Some(l_new),
                LoweredInstrKind::Const(LoweredOperand::Int(55)),
            ),
            push(
                None,
                LoweredInstrKind::StoreDeref {
                    pointer: l_bor_ptr,
                    value: l_new,
                },
            ),
            push(
                Some(l_read),
                LoweredInstrKind::DerefPointer {
                    pointer: l_bor_ptr,
                    consuming: false,
                },
            ),
            push(
                Some(l_zero),
                LoweredInstrKind::Const(LoweredOperand::Int(0)),
            ),
            push(
                Some(l_rec_raw),
                LoweredInstrKind::Call {
                    callee: LoweredRoutineId(1),
                    args: vec![l_zero],
                    error_type: Some(t_i64),
                },
            ),
            push(
                None,
                LoweredInstrKind::StoreLocal {
                    local: l_rec_copy,
                    value: l_rec_raw,
                },
            ),
            push(
                Some(l_is_err),
                LoweredInstrKind::CheckRecoverable {
                    operand: l_rec_copy,
                },
            ),
            push(
                Some(l_err_val),
                LoweredInstrKind::ExtractRecoverableError {
                    operand: l_rec_copy,
                },
            ),
            push(
                Some(l_is_err_i),
                LoweredInstrKind::Cast {
                    operand: l_is_err,
                    target_type: t_i64,
                },
            ),
            push(
                Some(l_sum1),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_read,
                    right: l_err_val,
                },
            ),
            push(
                Some(l_total),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_sum1,
                    right: l_is_err_i,
                },
            ),
        ];
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: b0_instrs,
            terminator: Some(LoweredTerminator::Switch {
                scrutinee: l_total,
                cases: Vec::new(),
                default: Some(LoweredBlockId(1)),
            }),
        });
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(1),
            instructions: Vec::new(),
            terminator: Some(LoweredTerminator::Return {
                value: Some(l_total),
            }),
        });

        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.routines
            .extend([LoweredRoutineId(0), LoweredRoutineId(1)]);
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        pkg.routine_decls.insert(LoweredRoutineId(1), check_void);
        let mut pkgs = BTreeMap::new();
        pkgs.insert(entry_id.clone(), pkg);
        let ws = LoweredWorkspace::new(
            entry_id.clone(),
            pkgs,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bol),
        );
        let sess = BackendSession::new(ws.clone());
        let cfg = BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: ResolvedTarget::resolve("riscv64gc-unknown-none-elf").unwrap(),
            ..BackendConfig::default()
        };
        let plan = check_riscv64_object_entry_eligibility(&sess, &cfg).expect("bor ptr plan");
        let obj = emit_riscv64_object(&sess, &cfg, &plan).expect("bor ptr obj");
        // 55 (borrowed ptr StoreDeref/DerefPointer) + 17 (void-ok reported err) + 1 (is_err) = 73
        let rv_mir_code = run_riscv64_object_under_qemu("rv_bor_ptr_void_rec", &obj);
        let x64_mir_out = compile_direct_with_profile(
            "rv_x64_bor_ptr_void_rec",
            &ws,
            BackendBuildProfile::Debug,
            &[],
        );
        assert_eq!(rv_mir_code, 73);
        assert_eq!(Some(rv_mir_code), x64_mir_out.0);
    }
}

#[cfg(all(unix, target_arch = "x86_64"))]
mod abi_export_tests {
    use super::*;
    use crate::abi::surface::resolve_surface;
    use crate::direct::link::patch_elf64_symbol_visibility;
    use crate::direct::x86_64::make_asma_function;
    use crate::direct::{check_direct_eligibility, emit_native_object};
    use crate::{AbiExportRequestSet, BackendConfig, BackendProductKind, ResolvedTarget};
    use fol_build::option::BuildOptimizeMode;
    use fol_build::plan::{ResolvedArtifactKind, ResolvedArtifactPlan};
    use fol_lower::abi::AbiExportRequest;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("execution dir")
            .parent()
            .expect("lang dir")
            .parent()
            .expect("repo root")
            .to_path_buf()
    }

    fn export_req(routine: &str, symbol: &str) -> AbiExportRequest {
        AbiExportRequest {
            routine: routine.to_string(),
            symbol: symbol.to_string(),
            handle: None,
        }
    }

    fn make_abi_lib_config(
        kind: ResolvedArtifactKind,
        name: &str,
        exports: Vec<AbiExportRequest>,
    ) -> BackendConfig {
        let target = ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap();
        BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: target.clone(),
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
            abi_exports: Some(AbiExportRequestSet {
                major: 1,
                minor: 0,
                exports,
            }),
            ..BackendConfig::default()
        }
    }

    fn parse_elf64_symtab(obj: &[u8]) -> Vec<(String, u8, u8)> {
        let read_u16 = |off: usize| u16::from_le_bytes([obj[off], obj[off + 1]]);
        let read_u32 =
            |off: usize| u32::from_le_bytes([obj[off], obj[off + 1], obj[off + 2], obj[off + 3]]);
        let read_u64 = |off: usize| {
            u64::from_le_bytes([
                obj[off],
                obj[off + 1],
                obj[off + 2],
                obj[off + 3],
                obj[off + 4],
                obj[off + 5],
                obj[off + 6],
                obj[off + 7],
            ])
        };
        let e_shoff = read_u64(40) as usize;
        let e_shentsize = read_u16(58) as usize;
        let e_shnum = read_u16(60) as usize;
        let mut symtab = None;
        for i in 0..e_shnum {
            let sh = e_shoff + i * e_shentsize;
            if read_u32(sh + 4) == 2 {
                symtab = Some((
                    read_u64(sh + 24) as usize,
                    read_u64(sh + 32) as usize,
                    read_u32(sh + 40) as usize,
                ));
                break;
            }
        }
        let (sym_off, sym_size, str_idx) = symtab.expect("SHT_SYMTAB");
        let str_sh = e_shoff + str_idx * e_shentsize;
        let str_off = read_u64(str_sh + 24) as usize;
        let str_size = read_u64(str_sh + 32) as usize;
        let str_end = str_off + str_size;
        let mut out = Vec::new();
        for i in 0..(sym_size / 24) {
            let ent = sym_off + i * 24;
            let st_name = read_u32(ent) as usize;
            let bind = obj[ent + 4] >> 4;
            let vis = obj[ent + 5] & 0x3;
            let name = if st_name < str_size {
                let start = str_off + st_name;
                let end = obj[start..str_end]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| start + p)
                    .unwrap_or(str_end);
                String::from_utf8_lossy(&obj[start..end]).to_string()
            } else {
                String::new()
            };
            out.push((name, bind, vis));
        }
        out
    }

    fn emit_header_for_config(
        session: &BackendSession,
        config: &BackendConfig,
        include_dir: &Path,
    ) {
        let req = config.abi_exports.as_ref().expect("abi exports");
        let artifact = config
            .artifact_plan
            .as_ref()
            .map(|p| p.name.as_str())
            .expect("artifact plan name");
        let surface = resolve_surface(
            session,
            artifact,
            req.major,
            req.minor,
            &req.exports,
            config.machine_target.clone(),
        )
        .expect("resolve surface");
        let outputs = crate::abi::render_surface_outputs(
            &surface,
            fol_abi::BuildProvenance {
                compiler: "test".to_string(),
                runtime: "fol-runtime".to_string(),
                profile: "Debug".to_string(),
                native_inputs: Vec::new(),
            },
        );
        fs::create_dir_all(include_dir).expect("include dir");
        fs::write(include_dir.join(format!("{artifact}.h")), outputs.header).expect("write header");
    }

    fn compile_and_run_c_consumer(
        include_dir: &Path,
        c_source: &Path,
        library_path: &Path,
        shared: bool,
        bin_path: &Path,
    ) -> (i32, String) {
        let mut cmd = Command::new("cc");
        cmd.args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(include_dir)
            .arg(c_source)
            .arg(library_path);
        if shared {
            let lib_dir = library_path.parent().expect("lib parent");
            cmd.arg(format!("-Wl,-rpath,{}", lib_dir.display()));
            cmd.arg("-lpthread");
        } else {
            cmd.args(["-lpthread", "-ldl", "-lm"]);
        }
        let link = cmd.arg("-o").arg(bin_path).output().expect("invoke cc");
        assert!(
            link.status.success(),
            "C11 consumer link failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&link.stdout),
            String::from_utf8_lossy(&link.stderr)
        );
        let run = Command::new(bin_path).output().expect("run C11 consumer");
        let stdout = String::from_utf8_lossy(&run.stdout).to_string();
        let stderr = String::from_utf8_lossy(&run.stderr).to_string();
        assert!(
            run.status.success(),
            "C11 consumer failed (status {:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            run.status.code()
        );
        (run.status.code().unwrap_or(-1), stdout)
    }

    #[test]
    fn elf64_visibility_patch_sets_stv_default_for_public_symbols() {
        let src_dir = fol_testkit::TempFixture::new("direct_abi_vis_patch_src");
        fs::create_dir_all(src_dir.path()).unwrap();
        let entry = src_dir.path().join("lib.fol");
        fs::write(
            &entry,
            "fun[exp] add(a: int, b: int): int = { return a + b; };\n\
             fun[] helper(x: int): int = { return x + 1; };\n",
        )
        .unwrap();
        let ws = lowered_workspace_from_entry_path(&entry);
        let session = BackendSession::new(ws);
        let cfg = make_abi_lib_config(
            ResolvedArtifactKind::Object,
            "vis_demo",
            vec![export_req("add", "fol_vis_add")],
        );
        let plan = check_direct_eligibility(&session, &cfg).expect("eligible");
        let obj = emit_native_object(&session, &cfg, &plan).expect("emit object");
        let syms = parse_elf64_symtab(&obj);

        let exported = syms
            .iter()
            .find(|(name, _, _)| name == "fol_vis_add")
            .expect("fol_vis_add in symtab");
        assert_eq!(exported.1, 1, "fol_vis_add must be STB_GLOBAL");
        assert_eq!(exported.2, 0, "fol_vis_add must be STV_DEFAULT");

        for (name, bind, _) in &syms {
            if name.starts_with("__fol_fn_") || name.starts_with("__fol_abi_") {
                assert_eq!(*bind, 0, "internal symbol '{name}' must be STB_LOCAL");
            }
        }

        // Verify raw asma STV_HIDDEN -> STV_DEFAULT patching leaves unlisted globals STV_HIDDEN.
        let mut module = asma::ir::Module::new(
            asma::target::Arch::X86_64,
            asma::target::CallingConv::SysV64,
        );
        let mut text = asma::ir::Section::text(asma::target::Arch::X86_64);
        for name in ["pub_sym", "hidden_sym"] {
            text.functions.push(make_asma_function(
                name.to_string(),
                true,
                vec![asma::ir::FunctionItem::Inst(asma::ir::Instruction::new(
                    asma::target::Arch::X86_64,
                    "ret",
                    Vec::new(),
                ))],
            ));
        }
        module.sections.push(text);
        let assembled = asma::assemble_module(&module).expect("assemble");
        let mut raw_obj =
            asma::object::emit_object(&assembled, asma::target::TargetSpec::X86_64_LINUX_ELF)
                .expect("emit");
        let mut public = BTreeSet::new();
        public.insert("pub_sym".to_string());
        patch_elf64_symbol_visibility(&mut raw_obj, &public).expect("patch");
        let raw_syms = parse_elf64_symtab(&raw_obj);
        let pub_ent = raw_syms
            .iter()
            .find(|(n, _, _)| n == "pub_sym")
            .expect("pub_sym");
        let hid_ent = raw_syms
            .iter()
            .find(|(n, _, _)| n == "hidden_sym")
            .expect("hidden_sym");
        assert_eq!((pub_ent.1, pub_ent.2), (1, 0), "pub_sym -> GLOBAL DEFAULT");
        assert_eq!(
            (hid_ent.1, hid_ent.2),
            (1, 2),
            "hidden_sym stays GLOBAL HIDDEN"
        );
    }

    #[test]
    fn direct_abi_export_v4_c_export_scalar_static_and_shared_c_consumer() {
        let example_dir = repo_root().join("examples/v4_c_export_scalar");
        let lib_fol = example_dir.join("src/lib.fol");
        let consumer_c = example_dir.join("consumer.c");
        let ws = lowered_workspace_from_entry_path(&lib_fol);
        let session = BackendSession::new(ws);

        let exports = vec![
            export_req("add_i8", "fol_slice_add_i8"),
            export_req("add_i16", "fol_slice_add_i16"),
            export_req("add_i32", "fol_slice_add_i32"),
            export_req("add_i64", "fol_slice_add_i64"),
            export_req("add_u8", "fol_slice_add_u8"),
            export_req("add_u16", "fol_slice_add_u16"),
            export_req("add_u32", "fol_slice_add_u32"),
            export_req("add_u64", "fol_slice_add_u64"),
            export_req("scale_f32", "fol_slice_scale_f32"),
            export_req("scale_f64", "fol_slice_scale_f64"),
            export_req("negate", "fol_slice_negate"),
            export_req("code_point", "fol_slice_code_point"),
            export_req("touch", "fol_slice_touch"),
            export_req("checked_div", "fol_slice_checked_div"),
            export_req("always_panics", "fol_slice_always_panics"),
        ];

        for (kind, label, shared) in [
            (ResolvedArtifactKind::StaticLibrary, "static", false),
            (ResolvedArtifactKind::SharedLibrary, "shared", true),
        ] {
            let cfg = make_abi_lib_config(kind, "v4_c_export_scalar", exports.clone());
            let plan = check_direct_eligibility(&session, &cfg)
                .unwrap_or_else(|e| panic!("v4_c_export_scalar ({label}) ineligible: {e}"));
            assert!(
                !plan.needs_runtime_archive,
                "v4_c_export_scalar ({label}) must be self-contained without runtime archive"
            );
            assert_eq!(plan.abi_exported_routines.len(), 15);

            let out = fol_testkit::TempFixture::new(&format!("direct_v4_scalar_{label}"));
            let BackendArtifact::CompiledBinary { binary_path, .. } =
                emit_backend_artifact(&session, &cfg, out.path())
                    .unwrap_or_else(|e| panic!("v4_c_export_scalar ({label}) build failed: {e}"))
            else {
                panic!("expected CompiledBinary");
            };

            let inc_dir = out.path().join("include");
            emit_header_for_config(&session, &cfg, &inc_dir);

            let bin_path = out.path().join(format!("consumer_{label}"));
            let (code, stdout) = compile_and_run_c_consumer(
                &inc_dir,
                &consumer_c,
                Path::new(&binary_path),
                shared,
                &bin_path,
            );
            assert_eq!(code, 0);
            assert_eq!(stdout, "all scalar exports ok\n");

            if shared {
                let nm = Command::new("nm")
                    .args(["-D", "--defined-only"])
                    .arg(&binary_path)
                    .output()
                    .expect("run nm -D");
                assert!(nm.status.success(), "nm -D failed");
                let nm_text = String::from_utf8_lossy(&nm.stdout);
                for req in &exports {
                    assert!(
                        nm_text
                            .lines()
                            .any(|line| line.split_whitespace().last() == Some(req.symbol.as_str())),
                        "shared library missing dynamic symbol '{}':\n{nm_text}",
                        req.symbol
                    );
                }
            }
        }
    }

    #[test]
    fn direct_abi_export_v4_contract_and_records_c_consumer() {
        // 1. examples/v4_contract_abi_export (`api::add` -> `fol_demo_add`)
        let contract_dir = repo_root().join("examples/v4_contract_abi_export");
        let contract_ws = lowered_workspace_from_entry_path(&contract_dir.join("src/lib.fol"));
        let contract_session = BackendSession::new(contract_ws);
        let contract_cfg = make_abi_lib_config(
            ResolvedArtifactKind::StaticLibrary,
            "v4_contract_abi_export",
            vec![export_req("api::add", "fol_demo_add")],
        );
        let contract_plan =
            check_direct_eligibility(&contract_session, &contract_cfg).expect("contract eligible");
        assert!(!contract_plan.needs_runtime_archive);
        let contract_out = fol_testkit::TempFixture::new("direct_v4_contract_out");
        let BackendArtifact::CompiledBinary {
            binary_path: contract_lib,
            ..
        } = emit_backend_artifact(&contract_session, &contract_cfg, contract_out.path())
            .expect("contract build")
        else {
            panic!("expected CompiledBinary");
        };
        let contract_inc = contract_out.path().join("include");
        emit_header_for_config(&contract_session, &contract_cfg, &contract_inc);
        let contract_c = contract_out.path().join("consumer.c");
        fs::write(
            &contract_c,
            r#"
#include <stdio.h>
#include "v4_contract_abi_export.h"
int main(void) {
    int64_t out = 0;
    if (fol_demo_add(19, 23, &out) != FOL_STATUS_OK || out != 42) return 1;
    if (fol_demo_add(1, 2, NULL) != FOL_STATUS_INVALID_ARGUMENT) return 2;
    if (fol_demo_add(INT64_MAX, 1, &out) != FOL_STATUS_PANIC) return 3;
    if (fol_demo_add(10, 5, &out) != FOL_STATUS_OK || out != 15) return 4;
    printf("contract ok\n");
    return 0;
}
"#,
        )
        .unwrap();
        let (_, contract_stdout) = compile_and_run_c_consumer(
            &contract_inc,
            &contract_c,
            Path::new(&contract_lib),
            false,
            &contract_out.path().join("contract_bin"),
        );
        assert_eq!(contract_stdout, "contract ok\n");

        // 2. examples/v4_c_record (`consumer.c`) as both static and shared
        let rec_dir = repo_root().join("examples/v4_c_record");
        let rec_ws = lowered_workspace_from_entry_path(&rec_dir.join("src/lib.fol"));
        let rec_session = BackendSession::new(rec_ws);
        let rec_exports = vec![
            export_req("point_x", "fol_rec_point_x"),
            export_req("point_sum", "fol_rec_point_sum"),
            export_req("make_point", "fol_rec_make_point"),
        ];
        for (kind, label, shared) in [
            (ResolvedArtifactKind::StaticLibrary, "static", false),
            (ResolvedArtifactKind::SharedLibrary, "shared", true),
        ] {
            let cfg = make_abi_lib_config(kind, "v4_c_record", rec_exports.clone());
            let out = fol_testkit::TempFixture::new(&format!("direct_v4_rec_{label}"));
            let BackendArtifact::CompiledBinary { binary_path, .. } =
                emit_backend_artifact(&rec_session, &cfg, out.path()).expect("record build")
            else {
                panic!("expected CompiledBinary");
            };
            let inc = out.path().join("include");
            emit_header_for_config(&rec_session, &cfg, &inc);
            let (_, stdout) = compile_and_run_c_consumer(
                &inc,
                &rec_dir.join("consumer.c"),
                Path::new(&binary_path),
                shared,
                &out.path().join(format!("rec_bin_{label}")),
            );
            assert!(stdout.contains("all record checks passed"), "got: {stdout}");
        }

        // 3. examples/v4_c_export_entry (`consumer.c`) as static library
        let ent_dir = repo_root().join("examples/v4_c_export_entry");
        let ent_ws = lowered_workspace_from_entry_path(&ent_dir.join("src/lib.fol"));
        let ent_session = BackendSession::new(ent_ws);
        let ent_cfg = make_abi_lib_config(
            ResolvedArtifactKind::StaticLibrary,
            "v4_c_export_entry",
            vec![
                export_req("classify", "fol_classify"),
                export_req("weight", "fol_weight"),
            ],
        );
        let ent_out = fol_testkit::TempFixture::new("direct_v4_entry_static");
        let BackendArtifact::CompiledBinary {
            binary_path: ent_lib,
            ..
        } = emit_backend_artifact(&ent_session, &ent_cfg, ent_out.path()).expect("entry build")
        else {
            panic!("expected CompiledBinary");
        };
        let ent_inc = ent_out.path().join("include");
        emit_header_for_config(&ent_session, &ent_cfg, &ent_inc);
        let (_, ent_stdout) = compile_and_run_c_consumer(
            &ent_inc,
            &ent_dir.join("consumer.c"),
            Path::new(&ent_lib),
            false,
            &ent_out.path().join("entry_bin"),
        );
        assert!(
            ent_stdout.contains("all entry checks passed"),
            "got: {ent_stdout}"
        );

        // 4. examples/v4_c_string_view (`consumer.c`) as shared library (BorrowedString)
        let str_dir = repo_root().join("examples/v4_c_string_view");
        let str_ws = lowered_workspace_from_entry_path(&str_dir.join("src/lib.fol"));
        let str_session = BackendSession::new(str_ws);
        let str_cfg = make_abi_lib_config(
            ResolvedArtifactKind::SharedLibrary,
            "v4_c_string_view",
            vec![
                export_req("text_length", "fol_view_text_length"),
                export_req("is_empty", "fol_view_is_empty"),
            ],
        );
        let str_plan = check_direct_eligibility(&str_session, &str_cfg).expect("str_view eligible");
        assert!(str_plan.needs_runtime_archive);
        let str_out = fol_testkit::TempFixture::new("direct_v4_str_view_shared");
        let BackendArtifact::CompiledBinary {
            binary_path: str_lib,
            ..
        } = emit_backend_artifact(&str_session, &str_cfg, str_out.path()).expect("str_view build")
        else {
            panic!("expected CompiledBinary");
        };
        let str_inc = str_out.path().join("include");
        emit_header_for_config(&str_session, &str_cfg, &str_inc);
        let (_, str_stdout) = compile_and_run_c_consumer(
            &str_inc,
            &str_dir.join("consumer.c"),
            Path::new(&str_lib),
            true,
            &str_out.path().join("str_view_bin"),
        );
        assert!(
            str_stdout.contains("all string view checks passed"),
            "got: {str_stdout}"
        );

        // 5. Custom library: Record + payload Entry + recoverable T/E + overflow trap + alignment + threads
        let custom_dir = fol_testkit::TempFixture::new("direct_v4_custom_abi");
        fs::create_dir_all(custom_dir.path()).unwrap();
        let custom_fol = custom_dir.path().join("lib.fol");
        fs::write(
            &custom_fol,
            r#"
var[mut] BASE_BIAS: int[32] = 10;

typ[exp] Vec2: rec = {
    x: f64;
    y: f64;
    active: bol;
    tag_ch: chr
};

typ[exp] Fault: ent = {
    con[tag = 3] ZERO;
    con[tag = 7] NEG: int[32];
};

fun[exp] eval_vec(v: Vec2, denom: int[32]): Vec2 / Fault = {
    if (denom == 0) {
        report Fault::ZERO;
    };
    if (denom < 0) {
        report Fault::NEG(denom);
    };
    var scaled_x: f64 = v.x * 2.0;
    var scaled_y: f64 = v.y + 1.0;
    return { x = scaled_x, y = scaled_y, active = not v.active, tag_ch = v.tag_ch };
};

fun[exp] biased_add_i8(a: i8, b: i8): i8 = {
    return a + b;
};

fun[exp] read_bias(): int[32] = {
    return BASE_BIAS;
};

fun[exp] fault_code(f: Fault): int[32] = {
    when (f) {
        is(Fault::ZERO) { return 0; }
        is(Fault::NEG(n)) { return n; }
    };
    return -999;
};
"#,
        )
        .unwrap();
        let custom_ws = lowered_workspace_from_entry_path(&custom_fol);
        let custom_session = BackendSession::new(custom_ws);
        let custom_cfg = make_abi_lib_config(
            ResolvedArtifactKind::StaticLibrary,
            "custom_abi",
            vec![
                export_req("eval_vec", "fol_custom_eval_vec"),
                export_req("biased_add_i8", "fol_custom_add_i8"),
                export_req("read_bias", "fol_custom_read_bias"),
                export_req("fault_code", "fol_custom_fault_code"),
            ],
        );
        let custom_plan =
            check_direct_eligibility(&custom_session, &custom_cfg).expect("custom eligible");
        assert!(!custom_plan.needs_runtime_archive);
        assert_eq!(custom_cfg.product_kind(), BackendProductKind::StaticLibrary);
        let BackendArtifact::CompiledBinary {
            binary_path: custom_lib,
            ..
        } = emit_backend_artifact(&custom_session, &custom_cfg, custom_dir.path())
            .expect("custom build")
        else {
            panic!("expected CompiledBinary");
        };
        let custom_inc = custom_dir.path().join("include");
        emit_header_for_config(&custom_session, &custom_cfg, &custom_inc);
        let custom_c = custom_dir.path().join("driver.c");
        fs::write(
            &custom_c,
            r#"
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include "custom_abi.h"

#define CHECK(cond) do { if (!(cond)) { printf("FAIL: %s\n", #cond); return 1; } } while (0)

static void *thread_panic_worker(void *arg) {
    (void)arg;
    for (int i = 0; i < 32; ++i) {
        int8_t out = 0;
        if (fol_custom_add_i8(100, 100, &out) != FOL_STATUS_PANIC) return (void *)1;
        if (fol_custom_add_i8(10, 20, &out) != FOL_STATUS_OK || out != 30) return (void *)2;
    }
    return NULL;
}

int main(void) {
    /* Initialized global via pthread_once. */
    int32_t bias = 0;
    CHECK(fol_custom_read_bias(&bias) == FOL_STATUS_OK && bias == 10);

    /* Record (>16 bytes, passed on stack) + recoverable OK path. */
    fol_vec2_t in = { 3.5, 4.0, 1, 'Z' };
    fol_vec2_t out = { -99.0, -99.0, 0, 0 };
    fol_fault_t err;
    err.tag = 0;
    CHECK(fol_custom_eval_vec(in, 2, &out, &err) == FOL_STATUS_OK);
    CHECK(out.x == 7.0 && out.y == 5.0 && out.active == 0 && out.tag_ch == 'Z');

    /* Recoverable REPORT (tag-only variant): out_result MUST stay untouched! */
    out.x = -123.0;
    out.y = -456.0;
    CHECK(fol_custom_eval_vec(in, 0, &out, &err) == FOL_STATUS_REPORT);
    CHECK(err.tag == FOL_FAULT_ZERO);
    CHECK(out.x == -123.0 && out.y == -456.0);

    /* Recoverable REPORT (payload variant): out_result MUST stay untouched! */
    CHECK(fol_custom_eval_vec(in, -42, &out, &err) == FOL_STATUS_REPORT);
    CHECK(err.tag == FOL_FAULT_NEG && err.payload.NEG == -42);
    CHECK(out.x == -123.0 && out.y == -456.0);

    /* Inbound payload Entry round-trip + bogus tag rejection. */
    int32_t code = 999;
    CHECK(fol_custom_fault_code(err, &code) == FOL_STATUS_OK && code == -42);
    fol_fault_t bogus;
    bogus.tag = 99;
    bogus.payload.NEG = 0;
    CHECK(fol_custom_fault_code(bogus, &code) == FOL_STATUS_INVALID_ARGUMENT);

    /* Nested invalid bool and surrogate char inside Record rejected upfront. */
    fol_vec2_t bad_bool = { 1.0, 2.0, 2, 'A' };
    CHECK(fol_custom_eval_vec(bad_bool, 1, &out, &err) == FOL_STATUS_INVALID_ARGUMENT);
    fol_vec2_t bad_chr = { 1.0, 2.0, 1, 0xD800 };
    CHECK(fol_custom_eval_vec(bad_chr, 1, &out, &err) == FOL_STATUS_INVALID_ARGUMENT);

    /* Unaligned out_result / out_error rejected with INVALID_ARGUMENT. */
    unsigned char raw[64];
    uintptr_t unaligned = ((uintptr_t)raw) | 1u;
    CHECK(fol_custom_read_bias((int32_t *)unaligned) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_custom_eval_vec(in, 1, (fol_vec2_t *)unaligned, &err) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_custom_eval_vec(in, 1, &out, (fol_fault_t *)unaligned) == FOL_STATUS_INVALID_ARGUMENT);

    /* Checked overflow trap contained as FOL_STATUS_PANIC across concurrent threads. */
    pthread_t t1, t2;
    void *r1 = NULL, *r2 = NULL;
    CHECK(pthread_create(&t1, NULL, thread_panic_worker, NULL) == 0);
    CHECK(pthread_create(&t2, NULL, thread_panic_worker, NULL) == 0);
    CHECK(pthread_join(t1, &r1) == 0 && r1 == NULL);
    CHECK(pthread_join(t2, &r2) == 0 && r2 == NULL);

    printf("custom abi ok\n");
    return 0;
}
"#,
        )
        .unwrap();
        let (_, custom_stdout) = compile_and_run_c_consumer(
            &custom_inc,
            &custom_c,
            Path::new(&custom_lib),
            false,
            &custom_dir.path().join("custom_bin"),
        );
        assert_eq!(custom_stdout, "custom abi ok\n");
    }

    #[test]
    fn direct_abi_export_rejects_callback_and_opaque_handle_cleanly() {
        let cb_dir = repo_root().join("examples/v4_c_export_callback");
        let cb_ws = lowered_workspace_from_entry_path(&cb_dir.join("src/lib.fol"));
        let cb_session = BackendSession::new(cb_ws);
        let cb_cfg = make_abi_lib_config(
            ResolvedArtifactKind::StaticLibrary,
            "v4_c_export_callback",
            vec![export_req("fold", "fol_fold")],
        );
        let cb_plan = check_direct_eligibility(&cb_session, &cb_cfg)
            .expect("callback export should now be direct-eligible");
        assert!(cb_plan.entry_routine.is_none());

        let cb_out = fol_testkit::TempFixture::new("direct_abi_cb_exec");
        let cb_artifact = emit_backend_artifact(&cb_session, &cb_cfg, cb_out.path())
            .expect("callback static lib should emit directly");
        let BackendArtifact::CompiledBinary {
            binary_path: cb_lib,
            ..
        } = cb_artifact
        else {
            panic!("expected CompiledBinary for callback static lib");
        };
        if let Some(cc) = fol_testkit::c_compiler() {
            let hdr_dir = cb_out.path().join("inc");
            fs::create_dir_all(&hdr_dir).unwrap();
            let cb_surface = crate::abi::surface::resolve_surface(
                &cb_session,
                "v4_c_export_callback",
                1,
                0,
                &cb_cfg.abi_exports.as_ref().unwrap().exports,
                cb_cfg.machine_target.clone(),
            )
            .unwrap();
            let hdr = crate::abi::header::render_header(&cb_surface);
            fs::write(hdr_dir.join("v4_c_export_callback.h"), hdr).unwrap();
            let bin = cb_out.path().join("cb_consumer");
            let link = std::process::Command::new(&cc)
                .arg("-std=c11")
                .arg("-I")
                .arg(&hdr_dir)
                .arg(cb_dir.join("consumer.c"))
                .arg(&cb_lib)
                .args(["-lpthread", "-ldl", "-lm", "-o"])
                .arg(&bin)
                .output()
                .expect("cc should run");
            assert!(
                link.status.success(),
                "callback consumer link failed:\n{}",
                String::from_utf8_lossy(&link.stderr)
            );
            let run = std::process::Command::new(&bin)
                .output()
                .expect("callback consumer should run");
            let stdout = String::from_utf8_lossy(&run.stdout);
            assert!(
                run.status.success() && stdout.contains("all callback checks passed"),
                "callback consumer failed:\n{stdout}"
            );
        }

        let h_dir = repo_root().join("examples/v4_c_export_handle");
        let h_ws = lowered_workspace_from_entry_path(&h_dir.join("src/lib.fol"));
        let h_session = BackendSession::new(h_ws);
        let h_cfg = make_abi_lib_config(
            ResolvedArtifactKind::StaticLibrary,
            "v4_c_export_handle",
            vec![
                AbiExportRequest {
                    routine: "open".to_string(),
                    symbol: "fol_session_open".to_string(),
                    handle: Some(fol_lower::abi::AbiExportHandle {
                        domain: "Session".to_string(),
                        role: fol_lower::abi::AbiExportHandleRole::Produces,
                        destroy: Some("fol_session_close".to_string()),
                    }),
                },
                AbiExportRequest {
                    routine: "close".to_string(),
                    symbol: "fol_session_close".to_string(),
                    handle: Some(fol_lower::abi::AbiExportHandle {
                        domain: "Session".to_string(),
                        role: fol_lower::abi::AbiExportHandleRole::Consumes,
                        destroy: None,
                    }),
                },
            ],
        );
        let h_plan = check_direct_eligibility(&h_session, &h_cfg)
            .expect("opaque handle export should now be direct-eligible");
        assert!(h_plan.needs_runtime_archive);
    }

    /// Only the routines of a library with C exports link cleanup records.
    #[test]
    fn only_c_exports_link_cleanup_records() {
        let dir = fol_testkit::TempFixture::new("direct_cleanup_records");
        fs::create_dir_all(dir.path()).unwrap();
        let source = dir.path().join("lib.fol");
        fs::write(
            &source,
            r#"
fun[exp] weigh(text: str, by: int): int = {
    return .len(text) / by;
};

fun[] main(): int = {
    return weigh("abcd", 2);
};
"#,
        )
        .unwrap();
        let session = BackendSession::new(lowered_workspace_from_entry_path(&source));
        let links_records = |config: &BackendConfig| {
            let plan = check_direct_eligibility(&session, config).expect("eligible");
            assert!(plan.needs_runtime_archive);
            let object = crate::direct::emit_native_object(&session, config, &plan).unwrap();
            let name = b"__fol_rt_cleanup_enter";
            object.windows(name.len()).any(|window| window == name)
        };
        let library = make_abi_lib_config(
            ResolvedArtifactKind::StaticLibrary,
            "records",
            vec![export_req("weigh", "records_weigh")],
        );
        assert!(links_records(&library));
        assert!(!links_records(&BackendConfig {
            ..BackendConfig::default()
        }));
    }

    #[test]
    fn direct_abi_export_hybrid_shared_validates_before_copy_and_contains_i128_panics() {
        let dir = fol_testkit::TempFixture::new("direct_abi_hybrid_so_regress");
        fs::create_dir_all(dir.path()).unwrap();
        let lib_fol = dir.path().join("lib.fol");
        fs::write(
            &lib_fol,
            r#"
var[mut] BONUS: int[64] = 5;

fun[exp] measure_if(text: str, flag: bol): int[64] = {
    if (flag) {
        return .len(text) + BONUS;
    };
    return .len(text);
};

fun[exp] panic_i128(x: int[64]): int[64] = {
    var big: i128 = .widen(x);
    panic big;
    return x;
};

fun[exp] panic_u128(x: u64): u64 = {
    var big: u128 = .widen(x);
    panic big;
    return x;
};
"#,
        )
        .unwrap();
        let ws = lowered_workspace_from_entry_path(&lib_fol);
        let session = BackendSession::new(ws);
        let cfg = make_abi_lib_config(
            ResolvedArtifactKind::SharedLibrary,
            "hybrid_so",
            vec![
                export_req("measure_if", "fol_hyb_measure_if"),
                export_req("panic_i128", "fol_hyb_panic_i128"),
                export_req("panic_u128", "fol_hyb_panic_u128"),
            ],
        );
        let plan = check_direct_eligibility(&session, &cfg).expect("hybrid .so eligible");
        assert!(plan.needs_runtime_archive);
        let BackendArtifact::CompiledBinary {
            binary_path: so_path,
            ..
        } = emit_backend_artifact(&session, &cfg, dir.path()).expect("hybrid .so build")
        else {
            panic!("expected CompiledBinary");
        };
        let inc_dir = dir.path().join("include");
        emit_header_for_config(&session, &cfg, &inc_dir);

        let c_src = dir.path().join("consumer.c");
        fs::write(
            &c_src,
            r#"
#include <stdint.h>
#include <stdio.h>
#include "hybrid_so.h"

#define CHECK(cond) do { if (!(cond)) { printf("FAIL: %s\n", #cond); return 1; } } while (0)

int main(void) {
    fol_str_view_t ok_str = { (const uint8_t *)"hello", 5 };
    int64_t out = -1;

    /* Valid str + invalid second param (bol=2) rejected upfront with zero copy. */
    CHECK(fol_hyb_measure_if(ok_str, 2, &out) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(out == -1);

    /* Valid call initializes global BONUS=5 via pthread_once and returns 10. */
    CHECK(fol_hyb_measure_if(ok_str, 1, &out) == FOL_STATUS_OK && out == 10);
    CHECK(fol_hyb_measure_if(ok_str, 0, &out) == FOL_STATUS_OK && out == 5);

    /* i128 and u128 panics are contained by fol_rt_logic_attempt as FOL_STATUS_PANIC. */
    int64_t i_out = 99;
    uint64_t u_out = 99;
    CHECK(fol_hyb_panic_i128(-7, &i_out) == FOL_STATUS_PANIC);
    CHECK(fol_hyb_panic_u128(42, &u_out) == FOL_STATUS_PANIC);

    /* Execution continues cleanly after contained 128-bit panics. */
    CHECK(fol_hyb_measure_if(ok_str, 1, &out) == FOL_STATUS_OK && out == 10);
    printf("hybrid so ok\n");
    return 0;
}
"#,
        )
        .unwrap();
        let (code, stdout) = compile_and_run_c_consumer(
            &inc_dir,
            &c_src,
            Path::new(&so_path),
            true,
            &dir.path().join("hybrid_bin"),
        );
        assert_eq!(code, 0);
        assert_eq!(stdout, "hybrid so ok\n");
    }
}

mod wasm32_direct_tests {
    use super::*;
    use crate::direct::wasm32::module::seal_module;
    use crate::direct::{
        check_wasm32_direct_eligibility, emit_direct_browser_wasm_module, emit_wasm32_module,
        thumb::tests::agrees_with_webassembly,
    };
    use crate::testing::lowered_workspace_from_browser_wasm_entry_path;
    use crate::BackendFolModel;
    use fol_build::artifact::BuildArtifactFolModel;
    use fol_build::option::BuildOptimizeMode;
    use fol_build::plan::{OutputRole, ResolvedArtifactKind, ResolvedArtifactPlan, ResolvedOutput};
    use fol_types::ResolvedTarget;

    fn wasm32_target() -> ResolvedTarget {
        ResolvedTarget::resolve("wasm32-unknown-unknown").expect("wasm32 target")
    }

    fn wasm32_config(artifact_name: &str) -> BackendConfig {
        let target = wasm32_target();
        let artifact_plan = ResolvedArtifactPlan {
            name: artifact_name.to_string(),
            kind: ResolvedArtifactKind::Executable,
            provenance: Default::default(),
            root_source: "src/main.fol".to_string(),
            inputs: Vec::new(),
            fol_model: BuildArtifactFolModel::Core,
            target: target.clone(),
            optimize: BuildOptimizeMode::Debug,
            board: None,
            abi: Default::default(),
            link_plan: Default::default(),
            native_attachments: Default::default(),
            outputs: vec![
                ResolvedOutput {
                    role: OutputRole::WasmModule,
                    relative_path: format!("{artifact_name}.wasm"),
                },
                ResolvedOutput {
                    role: OutputRole::WasmAbi,
                    relative_path: format!("{artifact_name}.wasmabi.json"),
                },
            ],
            installs: Vec::new(),
        };
        BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            machine_target: target,
            fol_model: BackendFolModel::Core,
            artifact_plan: Some(artifact_plan),
            ..BackendConfig::default()
        }
    }

    fn compile_wasm32_module(name: &str, source: &str) -> Vec<u8> {
        let src_fixture = fol_testkit::TempFixture::new(&format!("{name}_wasm_src"));
        fs::create_dir_all(src_fixture.path()).expect("src dir");
        let entry = src_fixture.path().join("main.fol");
        fs::write(&entry, source).expect("write fol source");
        let workspace = lowered_workspace_from_browser_wasm_entry_path(&entry);
        let session = BackendSession::new(workspace);
        let cfg = wasm32_config("app");
        let plan = check_wasm32_direct_eligibility(&session, &cfg)
            .unwrap_or_else(|e| panic!("wasm32 eligibility failed for '{name}': {e}"));
        let bytes = emit_wasm32_module(&session, &cfg, &plan)
            .unwrap_or_else(|e| panic!("wasm32 emission failed for '{name}': {e}"));
        let sealed =
            seal_module(&bytes).unwrap_or_else(|e| panic!("wasm32 sealer rejected '{name}': {e}"));
        assert_eq!(
            sealed, bytes,
            "wasm32 module for '{name}' must be pre-sealed"
        );
        if name != "wasm_browser_arena" {
            agrees_with_webassembly(&session, &cfg, &plan, &bytes);
            // The optimized program does the same on both processors.
            let mut release = wasm32_config("app");
            release.build_profile = BackendBuildProfile::Release;
            if let Some(plan) = &mut release.artifact_plan {
                plan.optimize = BuildOptimizeMode::ReleaseSafe;
            }
            let plan = check_wasm32_direct_eligibility(&session, &release)
                .unwrap_or_else(|e| panic!("wasm32 eligibility failed for '{name}': {e}"));
            let better = emit_wasm32_module(&session, &release, &plan)
                .unwrap_or_else(|e| panic!("wasm32 emission failed for '{name}': {e}"));
            for one in [&bytes, &better] {
                agrees_with_webassembly(&session, &release, &plan, one);
            }
        }
        bytes
    }

    fn run_wasm_js(name: &str, wasm_bytes: &[u8], body_js: &str) -> String {
        let tmp = fol_testkit::TempFixture::new(&format!("{name}_wasm_run"));
        fs::create_dir_all(tmp.path()).expect("tmp dir");
        let wasm_path = tmp.path().join("mod.wasm");
        fs::write(&wasm_path, wasm_bytes).expect("write wasm");

        let script = format!(
            r#"
const bytes = typeof Bun !== "undefined"
  ? new Uint8Array(await Bun.file(process.env.WASM_PATH).arrayBuffer())
  : await Deno.readFile(Deno.env.get("WASM_PATH"));
if (!WebAssembly.validate(bytes)) throw new Error("WebAssembly.validate failed");
const mod = new WebAssembly.Module(bytes);
const imports = WebAssembly.Module.imports(mod);
if (imports.length !== 0) throw new Error("expected 0 imports, got " + imports.length);
const exportsList = WebAssembly.Module.exports(mod).map(e => e.name + ":" + e.kind).sort();
if (exportsList.join(",") !== "fol_abi_version:function,fol_dispatch:function") {{
  throw new Error("unexpected exports: " + exportsList.join(","));
}}
const inst = new WebAssembly.Instance(mod, {{}});
const {{ fol_abi_version, fol_dispatch }} = inst.exports;
if (fol_abi_version() !== 1) throw new Error("abi version mismatch: " + fol_abi_version());
const call = (op, a = 0n, b = 0n, c = 0n) => fol_dispatch(BigInt(op), BigInt(a), BigInt(b), BigInt(c));
const expectTrap = (fn, label) => {{
  let trapped = false;
  try {{ fn(); }} catch (e) {{
    if (e instanceof WebAssembly.RuntimeError) trapped = true;
    else throw e;
  }}
  if (!trapped) throw new Error("expected trap for " + label);
}};
const assertEq = (actual, expected, label) => {{
  if (actual !== expected) throw new Error(`${{label}}: expected ${{expected}}, got ${{actual}}`);
}};
{body_js}
console.log("OK");
"#
        );

        let bun_out = Command::new("bun")
            .args(["-e", &script])
            .env("WASM_PATH", &wasm_path)
            .output();
        let mut ran_any = false;
        let mut last_stdout = String::new();
        if let Ok(output) = bun_out {
            ran_any = true;
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(
                output.status.success(),
                "wasm32 bun execution failed for '{name}' (len={} bytes)\nstdout:\n{stdout}\nstderr:\n{stderr}",
                wasm_bytes.len()
            );
            assert_eq!(stdout.trim(), "OK");
            last_stdout = stdout;
        }
        if let Ok(output) = Command::new("deno")
            .args(["eval", &script])
            .env("WASM_PATH", &wasm_path)
            .output()
        {
            ran_any = true;
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(
                output.status.success(),
                "wasm32 deno execution failed for '{name}' (len={} bytes)\nstdout:\n{stdout}\nstderr:\n{stderr}",
                wasm_bytes.len()
            );
            assert_eq!(stdout.trim(), "OK");
            last_stdout = stdout;
        }
        assert!(
            ran_any,
            "neither bun nor deno available to execute wasm32 tests"
        );
        last_stdout
    }

    #[test]
    fn wasm32_direct_scalar_arithmetic_recursion_loops_and_traps() {
        let src = r#"
fun[] fib(n: int): int = {
    if (n <= 1) {
        return n;
    };
    return fib(n - 1) + fib(n - 2);
};

fun[] add_i8(a: i8, b: i8): i8 = {
    return a + b;
};

pro[] main(op, a, b, c: int): int = {
    if (op == 0) {
        var a8: i8 = -10;
        var b8: i8 = 3;
        var q8: i8 = a8 / b8;
        var r8: i8 = a8 % b8;
        var u8v: u8 = 250;
        var u16v: u16 = 1000;
        var i16v: i16 = -500;
        var i32v: i32 = -100;
        var u32v: u32 = 300;
        var u64v: u64 = 40;
        var archv: arch = -42;
        var uarchv: uarch = 99;

        var[mut] sum: int = 0;
        var[mut] i: int = 1;
        loop (i <= 5) {
            var[mut] j: int = 1;
            loop (j <= i) {
                sum = sum + j;
                j = j + 1;
            };
            i = i + 1;
        };

        var p: int = 3 ^ 5;
        var bits: int = .bit_or(.bit_and(255, 15), .shl(1, 4));
        var shifted: int = .shr(-32, 2);
        var ushifted: int = .ushr(64, 2);
        var bnot: int = .bit_not(0);

        var[mut] ok: int = 0;
        var exp_q8: i8 = -3;
        var exp_r8: i8 = -1;
        var exp_u8: u8 = 250;
        var exp_u16: u16 = 1000;
        var exp_i16: i16 = -500;
        var exp_i32: i32 = -100;
        var exp_u32: u32 = 300;
        var exp_u64: u64 = 40;
        if (q8 == exp_q8 and r8 == exp_r8) { ok = ok + 1; };
        if (u8v == exp_u8 and u16v == exp_u16 and i16v == exp_i16) { ok = ok + 1; };
        if (i32v == exp_i32 and u32v == exp_u32 and u64v == exp_u64) { ok = ok + 1; };
        var w_arch: int = .widen(archv);
        var w_uarch: int = .widen(uarchv);
        if (w_arch == -42 and w_uarch == 99) { ok = ok + 1; };
        if (fib(10) == 55) { ok = ok + 1; };
        if (sum == 35) { ok = ok + 1; };
        if (p == 243) { ok = ok + 1; };
        if (bits == 31 and shifted == -8 and ushifted == 16 and bnot == -1) { ok = ok + 1; };
        if (.clz(1) == 63 and .clz(0) == 64 and .ctz(8) == 3 and .ctz(0) == 64 and .pop_count(85) == 4 and .pop_count(0) == 0) {
            ok = ok + 1;
        };
        if (.rotl(1, 4) == 16 and .rotr(16, 4) == 1 and .rotl(7, 0) == 7 and .rotr(7, 0) == 7) {
            ok = ok + 1;
        };
        if (.min(-5, 3) == -5 and .max(-5, 3) == 3 and .abs(-9) == 9 and .ult(1, -1)) {
            ok = ok + 1;
        };
        if (.wrapping_add(10, 20) == 30 and .wrapping_sub(10, 3) == 7 and .wrapping_mul(6, 7) == 42) {
            ok = ok + 1;
        };
        if (.saturating_add(9223372036854775807, 10) == 9223372036854775807
            and .saturating_sub(-9223372036854775807, 100) == -9223372036854775808
            and .saturating_mul(9223372036854775807, 2) == 9223372036854775807
            and .saturating_mul(-9223372036854775807, 2) == -9223372036854775808) {
            ok = ok + 1;
        };
        if (.checked_add(10, 5) == 15 and .checked_sub(10, 4) == 6 and .checked_mul(3, 7) == 21 and .checked_div(20, 4) == 5) {
            ok = ok + 1;
        };
        var ch: chr = .int_to_chr(65);
        if (.chr_to_int(ch) == 65) { ok = ok + 1; };
        var wide_bad: int = 500;
        var[mut] caught: int = 0;
        var _n: u8 = .narrow(wide_bad) || on(e) {
            caught = e;
            0
        };
        if (caught == 500) { ok = ok + 1; };
        assert(true);
        return ok;
    };
    if (op == 1) { return a + b; };
    if (op == 2) { return a / b; };
    if (op == 3) { return a * b; };
    if (op == 4) {
        var v: i8 = add_i8(127, 1);
        return .widen(v);
    };
    if (op == 5) { return .shl(a, b); };
    if (op == 6) {
        assert(a == b);
        return c;
    };
    return fib(a);
};
"#;
        let bytes = compile_wasm32_module("wasm_scalar_traps", src);
        run_wasm_js(
            "wasm_scalar_traps",
            &bytes,
            r#"
assertEq(call(0), 16n, "scalar suite score");
assertEq(call(7, 10), 55n, "fib(10)");
expectTrap(() => call(1, 9223372036854775807n, 1n), "i64 add overflow");
expectTrap(() => call(2, 42n, 0n), "div by zero");
expectTrap(() => call(2, -9223372036854775808n, -1n), "i64 MIN / -1");
expectTrap(() => call(3, 9223372036854775807n, 2n), "i64 mul overflow");
expectTrap(() => call(3, -9223372036854775808n, -1n), "i64 mul MIN * -1");
expectTrap(() => call(4), "i8 overflow");
expectTrap(() => call(5, 1n, 64n), "shift >= 64");
expectTrap(() => call(5, 1n, -1n), "negative shift");
expectTrap(() => call(6, 1n, 2n, 99n), "assert false");
// Subsequent calls after traps must still work with intact shadow stack.
assertEq(call(7, 12), 144n, "fib(12) after traps");
assertEq(call(6, 5n, 5n, 77n), 77n, "assert true after traps");
"#,
        );
    }

    #[test]
    fn wasm32_direct_128_bit_integers_and_float_remainders() {
        let src = r#"
con[exp] SHIFT: i128 = 18446744073709551616;
pro[] wide(high, low: int): i128 = {
    var h: i128 = .widen(high);
    var l: i128 = .widen(low);
    return h * SHIFT + l;
};
pro[] part(value: i128, upper: bol): int = {
    var[mut] rest: i128 = value % SHIFT;
    if (rest < 0) { rest = rest + SHIFT; };
    if (upper) {
        var above: int = .narrow((value - rest) / SHIFT) || 0;
        return above;
    };
    if (rest >= 9223372036854775808) { rest = rest - SHIFT; };
    var below: int = .narrow(rest) || 0;
    return below;
};
pro[] order(x, y: i128): int = {
    var[mut] found: int = 0;
    if (x < y) { found = found + 1; };
    if (x <= y) { found = found + 2; };
    if (x > y) { found = found + 4; };
    if (x >= y) { found = found + 8; };
    if (x == y) { found = found + 16; };
    return found;
};
pro[] main(op, a, b, c: int): int = {
    var x: i128 = wide(a * 1234567890123, b * 998877665544332211);
    var y: i128 = wide(c - 5, b * 3 + 1);
    var z: i128 = .widen(c * 7919);
    var[mut] value: i128 = 0;
    var kind: int = op / 2;
    if (kind == 0) { value = x + y; };
    if (kind == 1) { value = x - y; };
    if (kind == 2) { value = x / y; };
    if (kind == 3) { value = x % y; };
    if (kind == 4) { value = x / z; };
    if (kind == 5) { value = x % z; };
    if (kind == 6) { value = y * z; };
    if (kind == 7) { value = -x; };
    if (kind == 8) { value = x * y; };
    if (kind == 9) { return order(x, y); };
    if (kind == 10) {
        var u: u128 = .narrow(x) || 0;
        var v: u128 = .narrow(y) || 1;
        var mixed: i128 = .narrow(u / 3 + u % v) || 0;
        value = mixed;
    };
    if (kind == 11) {
        var fits: int = .narrow(x) || -1;
        return fits;
    };
    if (kind == 12) {
        var small: i8 = .narrow(z) || 0;
        var back: int = .widen(small);
        return back;
    };
    if (kind == 13) {
        var left: flt = .int_to_flt(a * 1000003) / 8.0;
        var right: flt = .int_to_flt(b) / 1024.0;
        return .flt_bits(left % right);
    };
    return part(value, op % 2 == 1);
};
"#;
        let bytes = compile_wasm32_module("wasm_wide", src);
        run_wasm_js(
            "wasm_wide",
            &bytes,
            r#"
const wrap = (value) => BigInt.asIntN(128, value);
const bits = (value) => new BigInt64Array(new Float64Array([value]).buffer)[0];
const S = 1n << 64n;
for (const [a, b, c] of [[7n, 3n, 5n], [-9n, 4n, 2n], [0n, 9n, -5n], [900n, -3n, 6n], [-1n, 1n, 1n],
                         [5n, -8n, -4000n], [3000000n, 2n, 77n], [0n, 2n, 5n], [2n, 0n, 4n]]) {
  const x = a * 1234567890123n * S + b * 998877665544332211n;
  const y = (c - 5n) * S + b * 3n + 1n;
  const z = c * 7919n;
  const div = (p, q) => q === 0n ? null : p / q;
  const rem = (p, q) => q === 0n ? null : p % q;
  const u = x < 0n ? 0n : x, v = y < 0n ? 1n : y;
  const order = (x < y ? 1n : 0n) + (x <= y ? 2n : 0n) + (x > y ? 4n : 0n) + (x >= y ? 8n : 0n) + (x === y ? 16n : 0n);
  const values = [x + y, x - y, div(x, y), rem(x, y), div(x, z), rem(x, z), y * z, -x, x * y];
  const label = a + " " + b + " " + c;
  for (let op = 0; op < values.length * 2; op++) {
    const value = values[op >> 1];
    if (value === null || wrap(value) !== value) expectTrap(() => call(op, a, b, c), op + " of " + label);
    else assertEq(call(op, a, b, c), BigInt.asIntN(64, op % 2 ? value >> 64n : value), op + " of " + label);
  }
  assertEq(call(18, a, b, c), order, "order of " + label);
  if (v !== 0n) assertEq(call(20, a, b, c), BigInt.asIntN(64, u / 3n + u % v), "unsigned " + label);
  assertEq(call(22, a, b, c), BigInt.asIntN(64, x) === x ? x : -1n, "narrow " + label);
  assertEq(call(24, a, b, c), BigInt.asIntN(8, z) === z ? z : 0n, "narrow8 " + label);
  const float = (Number(a * 1000003n) / 8) % (Number(b) / 1024);
  if (!Number.isNaN(float)) assertEq(call(26, a, b, c), bits(float), "float " + label);
}
"#,
        );
    }

    #[test]
    fn wasm32_direct_floats_nan_casts_and_hooks() {
        let src = r#"
pro[] main(op, a, b, c: int): int = {
    var fa: flt = 3.5;
    var fb: flt = -2.25;
    var f32a: f32 = 1.5;
    var f32b: f32 = 2.5;
    var nan: flt = 0.0 / 0.0;
    var pos_inf: flt = 1.0 / 0.0;
    var neg_inf: flt = -1.0 / 0.0;

    if (op == 0) {
        var[mut] score: int = 0;
        if (fa + fb == 1.25) { score = score + 1; };
        if (fa - fb == 5.75) { score = score + 1; };
        if (fa * 2.0 == 7.0) { score = score + 1; };
        if (fa / 2.0 == 1.75) { score = score + 1; };
        if (-fa == -3.5) { score = score + 1; };
        var f32_sum: f32 = f32a + f32b;
        var f32_exp: f32 = 4.0;
        if (f32_sum == f32_exp and f32a < f32b and not (f32a > f32b)) { score = score + 1; };

        if (not (nan == nan)) { score = score + 1; };
        if (nan != nan) { score = score + 1; };
        if (not (nan < 1.0) and not (nan <= 1.0) and not (nan > 1.0) and not (nan >= 1.0)) {
            score = score + 1;
        };
        if (.is_nan(nan) and not .is_nan(fa)) { score = score + 1; };
        if (.is_inf(pos_inf) and .is_inf(neg_inf) and not .is_inf(fa) and not .is_inf(nan)) {
            score = score + 1;
        };
        if (.flt_is_finite(fa) and not .flt_is_finite(pos_inf) and not .flt_is_finite(nan)) {
            score = score + 1;
        };
        if (.flt_abs(fb) == 2.25) { score = score + 1; };
        if (.flt_to_int(-7.8) == -7 and .flt_to_int(3.8) == 3 and .int_to_flt(42) == 42.0) {
            score = score + 1;
        };
        var bits: int = .flt_bits(fa);
        if (.flt_from_bits(bits) == fa) { score = score + 1; };
        return score;
    };
    if (op == 1) { return .flt_to_int(nan); };
    if (op == 2) { return .flt_to_int(pos_inf); };
    if (op == 3) { return .flt_to_int(neg_inf); };
    if (op == 4) { return .flt_to_int(.flt_from_bits(4890909195324358656)); };
    if (op == 5) { return .flt_to_int(-(.flt_from_bits(4890909195324358656))); };
    return 0;
};
"#;
        let bytes = compile_wasm32_module("wasm_floats_nan", src);
        run_wasm_js(
            "wasm_floats_nan",
            &bytes,
            r#"
assertEq(call(0), 15n, "float suite score");
assertEq(call(1), 0n, "flt_to_int(NaN) saturates to 0");
assertEq(call(2), 9223372036854775807n, "flt_to_int(+inf) saturates to i64::MAX");
assertEq(call(3), -9223372036854775808n, "flt_to_int(-inf) saturates to i64::MIN");
assertEq(call(4), 9223372036854775807n, "flt_to_int(1e30) saturates to i64::MAX");
assertEq(call(5), -9223372036854775808n, "flt_to_int(-1e30) saturates to i64::MIN");
"#,
        );
    }

    #[test]
    fn wasm32_direct_endless_loops_and_handled_procedures() {
        let source = ENDLESS_AND_PROCEDURES.replace("main()", "main(op, a, b, c: int)");
        let bytes = compile_wasm32_module("wasm_endless", &source);
        run_wasm_js(
            "wasm_endless",
            &bytes,
            "assertEq(call(0), 112n, \"endless loops and procedures\");",
        );
    }

    #[test]
    fn wasm32_direct_loans_of_payloads() {
        let source = LENT_PAYLOADS.replace("main()", "main(op, a, b, c: int)");
        let bytes = compile_wasm32_module("wasm_lent_payloads", &source);
        run_wasm_js(
            "wasm_lent_payloads",
            &bytes,
            "assertEq(call(0), 84n, \"loans of payloads\");",
        );
    }

    #[test]
    fn wasm32_direct_nested_global_constants() {
        let source = NESTED_GLOBALS.replace("main()", "main(op, a, b, c: int)");
        let bytes = compile_wasm32_module("wasm_nested_globals", &source);
        run_wasm_js(
            "wasm_nested_globals",
            &bytes,
            "assertEq(call(0), 9n, \"nested global constants\");",
        );
    }

    #[test]
    fn wasm32_refuses_a_recursive_type_in_containers() {
        let folder = fol_testkit::TempFixture::new("wasm_recursive_tree");
        fs::create_dir_all(folder.path()).expect("source folder");
        let entry = folder.path().join("main.fol");
        let source = RECURSIVE_TREE.replace("main()", "main(op, a, b, c: int)");
        fs::write(&entry, source).expect("source file");
        let workspace = lowered_workspace_from_browser_wasm_entry_path(&entry);
        let session = BackendSession::new(workspace);
        let error = check_wasm32_direct_eligibility(&session, &wasm32_config("app"))
            .expect_err("growing containers need the hosted runtime");
        assert!(error.to_string().contains("hosted runtime"), "{error}");
    }

    #[test]
    fn wasm32_direct_records_entries_shells_recoverable_arrays_globals_and_call_indirect() {
        let src = r#"
con BASE: int = 10;
var G_INIT: int = 5;
con G_OPT_SOME: opt[int] = 77;
con G_OPT_NIL: opt[int] = nil;

typ Pair: rec = {
    x: int;
    y: int;
};

con G_PAIR: Pair = { x = 3, y = 4 };

typ NonMono: ent = {
    con[tag = 50] FIRST;
    con[tag = 10] SECOND: int;
    con[tag = 30] THIRD: Pair;
};

fun[] make_pair(a: int, b: int): Pair = {
    return { x = a + 1, y = b + 2 };
};

fun[] eval_entry(e: NonMono): int = {
    when (e) {
        is(NonMono::FIRST) { return 100; }
        is(NonMono::SECOND(v)) { return v * 3; }
        is(NonMono::THIRD(p)) { return p.x + p.y; }
    };
    return -1;
};

fun[] checked_div(a: int, b: int): int / int = {
    if (b == 0) {
        report 999;
    };
    return a / b;
};

fun[] add_one(v: int): int = {
    return v + 1;
};

fun[] double_val(v: int): int = {
    return v * 2;
};

fun[] apply_fn(f: {fun (v: int): int}, x: int): int = {
    return f(x);
};

pro[] bump_ref(r[mut, bor]: int): non = {
    r = r + 7;
    return;
};

pro[] main(op, a, b, c: int): int = {
    if (op == 0) {
        var[mut] score: int = 0;

        // Records + sret + field mutation.
        var[mut] p1: Pair = make_pair(3, 5);
        var p2: Pair = { x = 4, y = 7 };
        if (p1.x == p2.x and p1.y == p2.y) { score = score + 1; };
        p1.x = 10;
        if (p1.x == 10 and p2.x == 4) { score = score + 1; };

        // Non-monotonic Entry switch + payloads.
        var e1: NonMono = NonMono::FIRST;
        var e2: NonMono = NonMono::SECOND(9);
        var e3: NonMono = NonMono::THIRD({ x = 6, y = 8 });
        if (eval_entry(e1) == 100 and eval_entry(e2) == 27 and eval_entry(e3) == 14) {
            score = score + 1;
        };

        // Optional shells.
        var some_v: opt[int] = 42;
        var none_v: opt[int] = nil;
        when (some_v) {
            on(v) {
                if (v == 42) { score = score + 1; };
            }
            * {}
        };
        when (none_v) {
            on(v) {}
            * { score = score + 1; }
        };

        // Recoverable T / E (sret).
        var ok_v: int = checked_div(40, 5) || on(e) { e };
        var err_v: int = checked_div(40, 0) || on(e) { e };
        if (ok_v == 8 and err_v == 999) { score = score + 1; };

        // Sized arrays: indexing, mutation, .len().
        var[mut] arr1: arr[int, 4] = { 10, 20, 30, 40 };
        if (.len(arr1) == 4 and arr1[0] == 10 and arr1[2] == 30) { score = score + 1; };
        arr1[2] = 35;
        if (arr1[2] == 35 and arr1[3] == 40) { score = score + 1; };

        // Mutable borrow.
        var[mut] lv: int = 13;
        bump_ref([mut, bor]lv);
        if (lv == 20) { score = score + 1; };

        // Globals (const scalar + const record + var global + optional globals).
        if (BASE + G_INIT + G_PAIR.x + G_PAIR.y == 22) { score = score + 1; };
        when (G_OPT_SOME) {
            on(v) {
                if (v == 77) { score = score + 1; };
            }
            * {}
        };
        when (G_OPT_NIL) {
            on(v) {}
            * { score = score + 1; }
        };

        // CallIndirect via Wasm Table (including sret return via indirect call!).
        var f1: {fun (v: int): int} = add_one;
        var f2: {fun (v: int): int} = double_val;
        if (apply_fn(f1, 20) == 21 and apply_fn(f2, 20) == 40) { score = score + 1; };
        var mp: {fun (x: int, y: int): Pair} = make_pair;
        var p3: Pair = mp(9, 10);
        if (p3.x == 10 and p3.y == 12) { score = score + 1; };
        return score;
    };
    if (op == 1) {
        return G_INIT + BASE + a;
    };
    if (op == 2) {
        var arr: arr[int, 3] = { 1, 2, 3 };
        return arr[a];
    };
    return 0;
};
"#;
        let bytes = compile_wasm32_module("wasm_aggregates_indirect", src);
        run_wasm_js(
            "wasm_aggregates_indirect",
            &bytes,
            r#"
assertEq(call(0), 14n, "aggregates/entries/shells/arrays/call_indirect score");
assertEq(call(1, 10n), 25n, "globals read");
// Array bounds check: in-bounds works, OOB positive & negative trap.
assertEq(call(2, 1n), 2n, "arr[1]");
expectTrap(() => call(2, 3n), "arr[3] OOB");
expectTrap(() => call(2, -1n), "arr[-1] OOB");
// Subsequent dispatch still intact after traps.
assertEq(call(1, 27n), 42n, "globals read after OOB traps");
"#,
        );
    }

    #[test]
    fn wasm32_direct_browser_arena_hooks_roundtrip() {
        let src = r#"
pro[] main(op, a, b, c: int): int = {
    if (op == 0) { return .browser_pages(); };
    if (op == 1) { return .browser_len(); };
    if (op == 2) {
        if (.browser_resize(a)) { return 1; };
        return 0;
    };
    if (op == 3) {
        if (.browser_put(a, b)) { return 1; };
        return 0;
    };
    if (op == 4) { return .browser_get(a, c); };
    return -1;
};
"#;
        let bytes = compile_wasm32_module("wasm_browser_arena", src);
        run_wasm_js(
            "wasm_browser_arena",
            &bytes,
            r#"
assertEq(call(0), 4n, "initial pages == 4");
assertEq(call(1), 0n, "initial arena len == 0");
// OOB get/put on empty arena.
assertEq(call(4, 0n, 0n, -99n), -99n, "get(0) empty returns fallback");
assertEq(call(3, 0n, 123n), 0n, "put(0) empty returns false");
// Invalid resize counts rejected (negative and > 3*1024*1024 = 3145728).
assertEq(call(2, -1n), 0n, "resize(-1) false");
assertEq(call(2, 3145729n), 0n, "resize(ARENA_WORDS+1) false");
assertEq(call(1), 0n, "len unchanged after refused resize");
// Grow arena to 20000 words (~160 KiB, triggers memory.grow beyond 4 pages!).
assertEq(call(2, 20000n), 1n, "resize(20000) true");
assertEq(call(1), 20000n, "len == 20000");
if (call(0) < 5n) throw new Error("expected memory.grow to >= 5 pages, got " + call(0));
// Write & read back across multiple dispatch calls.
assertEq(call(3, 0n, 111n), 1n, "put(0, 111)");
assertEq(call(3, 19999n, -777777777777n), 1n, "put(19999)");
assertEq(call(3, 20000n, 5n), 0n, "put(20000) OOB false");
assertEq(call(3, -1n, 5n), 0n, "put(-1) OOB false");
assertEq(call(4, 0n, 0n, -1n), 111n, "get(0)");
assertEq(call(4, 19999n, 0n, -1n), -777777777777n, "get(19999)");
assertEq(call(4, 20000n, 0n, -42n), -42n, "get(20000) fallback");
assertEq(call(4, -5n, 0n, -43n), -43n, "get(-5) fallback");
// Shrink to 5 words -> words 5..20000 MUST be zeroed!
assertEq(call(2, 5n), 1n, "shrink to 5");
assertEq(call(1), 5n, "len == 5");
assertEq(call(4, 0n, 0n, -1n), 111n, "word 0 preserved across shrink");
assertEq(call(4, 19999n, 0n, -88n), -88n, "word 19999 now OOB");
// Re-grow to 20000 -> previously written word 19999 MUST read as 0!
assertEq(call(2, 20000n), 1n, "re-grow to 20000");
assertEq(call(4, 19999n, 0n, -1n), 0n, "word 19999 zeroed on shrink");
assertEq(call(4, 0n, 0n, -1n), 111n, "word 0 still preserved");
"#,
        );
    }

    #[test]
    fn wasm32_direct_publishes_browser_module_and_rejects_ineligible_workspaces() {
        let src = r#"
pro[] main(op, a, b, c: int): int = {
    if (op == 0) { assert(.browser_resize(a)); return .browser_len(); };
    if (op == 1) { assert(.browser_put(a, b)); return .browser_get(a, c); };
    return .browser_pages();
};
"#;
        let src_dir = fol_testkit::TempFixture::new("wasm_publish_src");
        fs::create_dir_all(src_dir.path()).unwrap();
        let entry = src_dir.path().join("main.fol");
        fs::write(&entry, src).unwrap();
        let ws = lowered_workspace_from_browser_wasm_entry_path(&entry);
        let session = BackendSession::new(ws);
        let cfg = wasm32_config("boot");
        let plan = check_wasm32_direct_eligibility(&session, &cfg).expect("eligible");

        let out_dir = fol_testkit::TempFixture::new("wasm_publish_out");
        let artifact =
            emit_direct_browser_wasm_module(&session, &cfg, out_dir.path(), &plan).expect("emit");
        let BackendArtifact::BrowserModule {
            module_path,
            abi_path,
            ..
        } = artifact
        else {
            panic!("expected BrowserModule");
        };
        let wasm_bytes = fs::read(&module_path).expect("read published wasm");
        let abi_text = fs::read_to_string(&abi_path).expect("read published abi");
        let expected_sha = fol_abi::sha256_hex(&wasm_bytes);
        assert!(abi_text.contains("\"schema_version\": 1"), "{abi_text}");
        assert!(abi_text.contains("\"abi_version\": 1"), "{abi_text}");
        assert!(
            abi_text.contains("\"target\": \"wasm32-unknown-unknown\""),
            "{abi_text}"
        );
        assert!(
            abi_text.contains(&format!("\"module_sha256\": \"{expected_sha}\"")),
            "{abi_text}"
        );
        assert!(abi_text.contains("\"imports\": []"), "{abi_text}");
        assert!(
            abi_text.contains("\"fol_abi_version\": \"()->i32\""),
            "{abi_text}"
        );
        assert!(
            abi_text.contains("\"fol_dispatch\": \"(i64,i64,i64,i64)->i64\""),
            "{abi_text}"
        );
        assert!(abi_text.contains("\"exported\": false"), "{abi_text}");
        assert!(abi_text.contains("\"shared\": false"), "{abi_text}");
        assert!(abi_text.contains("\"initial_pages\": 4"), "{abi_text}");
        assert!(abi_text.contains("\"maximum_pages\": 512"), "{abi_text}");
        assert!(
            abi_text.contains(&format!("\"maximum_arena_words\": {}", 3 * 1024 * 1024)),
            "{abi_text}"
        );

        run_wasm_js(
            "wasm_published_boot",
            &wasm_bytes,
            r#"
assertEq(call(0, 16n), 16n, "resize 16");
assertEq(call(1, 3n, 999n, -1n), 999n, "put+get");
assertEq(call(2), 4n, "pages == 4");
"#,
        );

        // Reject ineligible entry signature.
        let bad_sig_dir = fol_testkit::TempFixture::new("wasm_bad_sig");
        fs::create_dir_all(bad_sig_dir.path()).unwrap();
        let bad_sig_entry = bad_sig_dir.path().join("main.fol");
        fs::write(&bad_sig_entry, "pro[] main(): int = { return 0; };").unwrap();
        let bad_sig_ws = lowered_workspace_from_browser_wasm_entry_path(&bad_sig_entry);
        let bad_sig_sess = BackendSession::new(bad_sig_ws);
        let err = check_wasm32_direct_eligibility(&bad_sig_sess, &cfg).unwrap_err();
        assert_eq!(err.code, "wasm32-entry-signature");

        // Reject text cleanly.
        let bad_text_dir = fol_testkit::TempFixture::new("wasm_bad_text");
        fs::create_dir_all(bad_text_dir.path()).unwrap();
        let bad_text_entry = bad_text_dir.path().join("main.fol");
        fs::write(
            &bad_text_entry,
            "pro[] main(op, a, b, c: int): int = { var x: str = \"a\"; return b; };",
        )
        .unwrap();
        let bad_text_ws = lowered_workspace_from_browser_wasm_entry_path(&bad_text_entry);
        let bad_text_sess = BackendSession::new(bad_text_ws);
        let err_text = check_wasm32_direct_eligibility(&bad_text_sess, &cfg).unwrap_err();
        assert_eq!(err_text.code, "pure-fol-str");
    }

    #[test]
    fn wasm32_direct_aggregate_comparisons_non_mono_entry_some_lt_nil_nan_and_routine_eq() {
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredFieldLayout, LoweredGlobal, LoweredGlobalId,
            LoweredGlobalInit, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal,
            LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId,
            LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
            LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeDecl, LoweredTypeDeclKind,
            LoweredTypeId, LoweredTypeTable, LoweredVariantLayout, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind, SourceUnitId, SymbolId};
        use fol_types::{FloatWidth, IntWidth};
        use std::collections::BTreeMap;

        let entry_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/workspace/wasm_cmp_test".to_string(),
            display_name: "app".to_string(),
        };
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(FloatWidth::F64));
        let t_bol = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_opt = table.intern(LoweredType::Optional { inner: t_i64 });
        let t_arr = table.intern(LoweredType::Array {
            element_type: t_i64,
            size: Some(64),
        });
        let t_fn = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));
        let t_fbox = table.intern(LoweredType::Record {
            fields: BTreeMap::from([("x".to_string(), t_f64)]),
            finalized: false,
            nominal: None,
        });
        let t_ent = table.intern(LoweredType::Entry {
            variants: BTreeMap::from([("First".to_string(), None), ("Second".to_string(), None)]),
            finalized: false,
            nominal: None,
        });
        let t_main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_i64, t_i64, t_i64, t_i64],
            return_type: Some(t_i64),
            error_type: None,
        }));

        let make_const_fn = |id: usize, name: &str, val: i64| -> LoweredRoutine {
            let mut r = LoweredRoutine::new(LoweredRoutineId(id), name, LoweredBlockId(0));
            r.signature = Some(t_fn);
            let l0 = r.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_i64),
                name: None,
            });
            let i0 = r.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l0),
                kind: LoweredInstrKind::Const(LoweredOperand::Int(val.into())),
            });
            let _ = r.blocks.push(LoweredBlock {
                id: LoweredBlockId(0),
                instructions: vec![i0],
                terminator: Some(LoweredTerminator::Return { value: Some(l0) }),
            });
            r
        };

        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_main_sig);
        for p in 0..4 {
            let lid = main.locals.push(LoweredLocal {
                id: LoweredLocalId(p),
                type_id: Some(t_i64),
                name: None,
            });
            main.params.push(lid);
        }
        let mut instrs = Vec::new();
        let new_local = |r: &mut LoweredRoutine, ty: LoweredTypeId| -> LoweredLocalId {
            let id = LoweredLocalId(r.locals.len());
            r.locals.push(LoweredLocal {
                id,
                type_id: Some(ty),
                name: None,
            })
        };
        let emit = |r: &mut LoweredRoutine,
                    ins: &mut Vec<LoweredInstrId>,
                    res: Option<LoweredLocalId>,
                    kind: LoweredInstrKind| {
            let id = LoweredInstrId(r.instructions.len());
            r.instructions.push(LoweredInstr {
                id,
                result: res,
                kind,
            });
            ins.push(id);
        };

        let l_acc = new_local(&mut main, t_i64);
        emit(
            &mut main,
            &mut instrs,
            Some(l_acc),
            LoweredInstrKind::Const(LoweredOperand::Int(0)),
        );

        let check_cmp = |r: &mut LoweredRoutine,
                         ins: &mut Vec<LoweredInstrId>,
                         op: LoweredBinaryOp,
                         lhs: LoweredLocalId,
                         rhs: LoweredLocalId,
                         expected: bool| {
            let b_res = new_local(r, t_bol);
            let b_exp = new_local(r, t_bol);
            let b_ok = new_local(r, t_bol);
            let i_ok = new_local(r, t_i64);
            let i_sum = new_local(r, t_i64);
            emit(
                r,
                ins,
                Some(b_res),
                LoweredInstrKind::BinaryOp {
                    op,
                    left: lhs,
                    right: rhs,
                },
            );
            emit(
                r,
                ins,
                Some(b_exp),
                LoweredInstrKind::Const(LoweredOperand::Bool(expected)),
            );
            emit(
                r,
                ins,
                Some(b_ok),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Eq,
                    left: b_res,
                    right: b_exp,
                },
            );
            emit(
                r,
                ins,
                Some(i_ok),
                LoweredInstrKind::Cast {
                    operand: b_ok,
                    target_type: t_i64,
                },
            );
            emit(
                r,
                ins,
                Some(i_sum),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_acc,
                    right: i_ok,
                },
            );
            emit(
                r,
                ins,
                None,
                LoweredInstrKind::StoreLocal {
                    local: l_acc,
                    value: i_sum,
                },
            );
        };

        // 1. Float-bearing record with NaN (6 checks).
        let l_nan = new_local(&mut main, t_f64);
        let l_one = new_local(&mut main, t_f64);
        let l_rnan = new_local(&mut main, t_fbox);
        let l_rone = new_local(&mut main, t_fbox);
        emit(
            &mut main,
            &mut instrs,
            Some(l_nan),
            LoweredInstrKind::Const(LoweredOperand::Float(f64::NAN.to_bits())),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_one),
            LoweredInstrKind::Const(LoweredOperand::Float(1.0f64.to_bits())),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_rnan),
            LoweredInstrKind::ConstructRecord {
                type_id: t_fbox,
                fields: vec![("x".to_string(), l_nan)],
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_rone),
            LoweredInstrKind::ConstructRecord {
                type_id: t_fbox,
                fields: vec![("x".to_string(), l_one)],
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_rnan,
            l_rnan,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_rnan,
            l_rnan,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_rnan,
            l_rone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Le,
            l_rnan,
            l_rone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_rnan,
            l_rone,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ge,
            l_rnan,
            l_rone,
            false,
        );

        // 2. Optional Some < Nil ordering (4 checks).
        let l_c5 = new_local(&mut main, t_i64);
        let l_some = new_local(&mut main, t_opt);
        let l_nil = new_local(&mut main, t_opt);
        emit(
            &mut main,
            &mut instrs,
            Some(l_c5),
            LoweredInstrKind::Const(LoweredOperand::Int(5)),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_some),
            LoweredInstrKind::ConstructOptional {
                type_id: t_opt,
                value: Some(l_c5),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_nil),
            LoweredInstrKind::ConstructOptional {
                type_id: t_opt,
                value: None,
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_some,
            l_nil,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_nil,
            l_some,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_some,
            l_nil,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_nil,
            l_nil,
            true,
        );

        // 3. Routine == / != via table_idx + env_ptr (3 checks).
        let l_fa1 = new_local(&mut main, t_fn);
        let l_fa2 = new_local(&mut main, t_fn);
        let l_fb = new_local(&mut main, t_fn);
        emit(
            &mut main,
            &mut instrs,
            Some(l_fa1),
            LoweredInstrKind::RoutineRef {
                routine: LoweredRoutineId(1),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_fa2),
            LoweredInstrKind::RoutineRef {
                routine: LoweredRoutineId(1),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_fb),
            LoweredInstrKind::RoutineRef {
                routine: LoweredRoutineId(2),
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_fa1,
            l_fa2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_fa1,
            l_fb,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_fa1,
            l_fb,
            false,
        );

        // 4. Non-monotonic Entry discriminants: First(tag=10) < Second(tag=2) (3 checks).
        let l_e1 = new_local(&mut main, t_ent);
        let l_e2 = new_local(&mut main, t_ent);
        emit(
            &mut main,
            &mut instrs,
            Some(l_e1),
            LoweredInstrKind::ConstructEntry {
                type_id: t_ent,
                variant: "First".to_string(),
                payload: None,
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_e2),
            LoweredInstrKind::ConstructEntry {
                type_id: t_ent,
                variant: "Second".to_string(),
                payload: None,
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_e1,
            l_e2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_e2,
            l_e1,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_e2,
            l_e1,
            false,
        );

        // 5. Large array counted comparison loop: arr[int, 64] (3 checks).
        let l_a1 = new_local(&mut main, t_arr);
        let l_a2 = new_local(&mut main, t_arr);
        let l_idx63 = new_local(&mut main, t_i64);
        let l_v7 = new_local(&mut main, t_i64);
        emit(
            &mut main,
            &mut instrs,
            Some(l_idx63),
            LoweredInstrKind::Const(LoweredOperand::Int(63)),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_v7),
            LoweredInstrKind::Const(LoweredOperand::Int(7)),
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_a1,
            l_a2,
            true,
        );
        emit(
            &mut main,
            &mut instrs,
            None,
            LoweredInstrKind::StoreIndex {
                base: l_a2,
                path: Vec::new(),
                index: l_idx63,
                value: l_v7,
            },
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_a1,
            l_a2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_a1,
            l_a2,
            true,
        );

        let b_op = new_local(&mut main, t_bol);
        let i_one = new_local(&mut main, t_i64);
        emit(
            &mut main,
            &mut instrs,
            Some(i_one),
            LoweredInstrKind::Const(LoweredOperand::Int(1)),
        );
        emit(
            &mut main,
            &mut instrs,
            Some(b_op),
            LoweredInstrKind::BinaryOp {
                op: LoweredBinaryOp::Eq,
                left: LoweredLocalId(0),
                right: i_one,
            },
        );
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: instrs,
            terminator: Some(LoweredTerminator::Branch {
                condition: b_op,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(2),
            }),
        });

        // Block 1 (op == 1): COUNTER = COUNTER + a; return COUNTER.
        let mut b1_instrs = Vec::new();
        let l_cur = new_local(&mut main, t_i64);
        let l_next = new_local(&mut main, t_i64);
        emit(
            &mut main,
            &mut b1_instrs,
            Some(l_cur),
            LoweredInstrKind::LoadGlobal {
                global: LoweredGlobalId(0),
            },
        );
        emit(
            &mut main,
            &mut b1_instrs,
            Some(l_next),
            LoweredInstrKind::BinaryOp {
                op: LoweredBinaryOp::Add,
                left: l_cur,
                right: LoweredLocalId(1),
            },
        );
        emit(
            &mut main,
            &mut b1_instrs,
            None,
            LoweredInstrKind::StoreGlobal {
                global: LoweredGlobalId(0),
                value: l_next,
            },
        );
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(1),
            instructions: b1_instrs,
            terminator: Some(LoweredTerminator::Return {
                value: Some(l_next),
            }),
        });

        // Block 2 (op == 0): return aggregate comparison score.
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(2),
            instructions: Vec::new(),
            terminator: Some(LoweredTerminator::Return { value: Some(l_acc) }),
        });

        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.globals.push(LoweredGlobalId(0));
        pkg.global_decls.insert(
            LoweredGlobalId(0),
            LoweredGlobal {
                id: LoweredGlobalId(0),
                symbol_id: SymbolId(50),
                source_unit_id: SourceUnitId(0),
                name: "COUNTER".to_string(),
                type_id: t_i64,
                mutable: true,
                initializer: Some(LoweredGlobalInit::Operand(LoweredOperand::Int(5))),
            },
        );
        pkg.type_decls.insert(
            SymbolId(1),
            LoweredTypeDecl {
                symbol_id: SymbolId(1),
                source_unit_id: SourceUnitId(0),
                name: "FltBox".to_string(),
                runtime_type: t_fbox,
                kind: LoweredTypeDeclKind::Record {
                    fields: vec![LoweredFieldLayout {
                        name: "x".to_string(),
                        type_id: t_f64,
                    }],
                },
            },
        );
        pkg.type_decls.insert(
            SymbolId(2),
            LoweredTypeDecl {
                symbol_id: SymbolId(2),
                source_unit_id: SourceUnitId(0),
                name: "NonMono".to_string(),
                runtime_type: t_ent,
                kind: LoweredTypeDeclKind::Entry {
                    variants: vec![
                        LoweredVariantLayout {
                            name: "First".to_string(),
                            payload_type: None,
                            discriminant: 10,
                            explicit: true,
                        },
                        LoweredVariantLayout {
                            name: "Second".to_string(),
                            payload_type: None,
                            discriminant: 2,
                            explicit: true,
                        },
                    ],
                },
            },
        );
        pkg.routines.extend([
            LoweredRoutineId(0),
            LoweredRoutineId(1),
            LoweredRoutineId(2),
        ]);
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        pkg.routine_decls
            .insert(LoweredRoutineId(1), make_const_fn(1, "fn_a", 1));
        pkg.routine_decls
            .insert(LoweredRoutineId(2), make_const_fn(2, "fn_b", 2));
        let mut pkgs = BTreeMap::new();
        pkgs.insert(entry_id.clone(), pkg);
        let ws = LoweredWorkspace::new(
            entry_id.clone(),
            pkgs,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bol),
        );

        let sess = BackendSession::new(ws);
        let cfg = wasm32_config("cmp");
        let plan = check_wasm32_direct_eligibility(&sess, &cfg).expect("cmp plan");
        let bytes = emit_wasm32_module(&sess, &cfg, &plan).expect("cmp wasm");
        agrees_with_webassembly(&sess, &cfg, &plan, &bytes);
        assert_eq!(seal_module(&bytes).unwrap(), bytes);
        run_wasm_js(
            "wasm_agg_cmp",
            &bytes,
            r#"
assertEq(call(0), 19n, "all 19 aggregate comparison checks");
assertEq(call(1, 10n), 15n, "mutable global COUNTER += 10");
assertEq(call(1, 27n), 42n, "mutable global COUNTER += 27");
"#,
        );
    }

    #[test]
    fn wasm32_direct_call_indirect_without_routine_refs_validates_and_traps_on_null() {
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal,
            LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId,
            LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
            LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeTable, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind};
        use fol_types::IntWidth;
        use std::collections::BTreeMap;

        let entry_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/workspace/wasm_null_indirect".to_string(),
            display_name: "app".to_string(),
        };
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_bol = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_fn = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_i64],
            return_type: Some(t_i64),
            error_type: None,
        }));
        let t_main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_i64, t_i64, t_i64, t_i64],
            return_type: Some(t_i64),
            error_type: None,
        }));

        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_main_sig);
        for p in 0..4 {
            let lid = main.locals.push(LoweredLocal {
                id: LoweredLocalId(p),
                type_id: Some(t_i64),
                name: None,
            });
            main.params.push(lid);
        }
        let l_one = main.locals.push(LoweredLocal {
            id: LoweredLocalId(4),
            type_id: Some(t_i64),
            name: None,
        });
        let l_cond = main.locals.push(LoweredLocal {
            id: LoweredLocalId(5),
            type_id: Some(t_bol),
            name: None,
        });
        let l_fn = main.locals.push(LoweredLocal {
            id: LoweredLocalId(6),
            type_id: Some(t_fn),
            name: None,
        });
        let l_call_res = main.locals.push(LoweredLocal {
            id: LoweredLocalId(7),
            type_id: Some(t_i64),
            name: None,
        });
        let l_ok = main.locals.push(LoweredLocal {
            id: LoweredLocalId(8),
            type_id: Some(t_i64),
            name: None,
        });

        let i0 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(l_one),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(1)),
        });
        let i1 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(l_cond),
            kind: LoweredInstrKind::BinaryOp {
                op: LoweredBinaryOp::Eq,
                left: LoweredLocalId(0),
                right: l_one,
            },
        });
        let i2 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(2),
            result: Some(l_call_res),
            kind: LoweredInstrKind::CallIndirect {
                callee: l_fn,
                args: vec![LoweredLocalId(1)],
                error_type: None,
            },
        });
        let i3 = main.instructions.push(LoweredInstr {
            id: LoweredInstrId(3),
            result: Some(l_ok),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(77)),
        });

        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![i0, i1],
            terminator: Some(LoweredTerminator::Branch {
                condition: l_cond,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(2),
            }),
        });
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(1),
            instructions: vec![i2],
            terminator: Some(LoweredTerminator::Return {
                value: Some(l_call_res),
            }),
        });
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(2),
            instructions: vec![i3],
            terminator: Some(LoweredTerminator::Return { value: Some(l_ok) }),
        });

        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.routines.push(LoweredRoutineId(0));
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        let mut pkgs = BTreeMap::new();
        pkgs.insert(entry_id.clone(), pkg);
        let ws = LoweredWorkspace::new(
            entry_id.clone(),
            pkgs,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bol),
        );

        let sess = BackendSession::new(ws);
        let cfg = wasm32_config("null_indirect");
        let plan = check_wasm32_direct_eligibility(&sess, &cfg).expect("eligible");
        let bytes = emit_wasm32_module(&sess, &cfg, &plan).expect("emit wasm");
        agrees_with_webassembly(&sess, &cfg, &plan, &bytes);
        assert_eq!(seal_module(&bytes).unwrap(), bytes);
        run_wasm_js(
            "wasm_null_indirect",
            &bytes,
            r#"
assertEq(call(0), 77n, "non-indirect path");
expectTrap(() => call(1, 5n), "CallIndirect on null slot 0 traps");
assertEq(call(0), 77n, "recovers after CallIndirect trap");
"#,
        );
    }

    #[test]
    fn wasm32_direct_zero_sized_frame_empty_record_and_empty_array() {
        use fol_lower::{
            LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType,
            LoweredEntryCandidate, LoweredInstr, LoweredInstrId, LoweredInstrKind,
            LoweredLinearKind, LoweredLocal, LoweredLocalId, LoweredOperand, LoweredPackage,
            LoweredPackageId, LoweredRecoverableAbi, LoweredRoutine, LoweredRoutineId,
            LoweredRoutineType, LoweredSourceMap, LoweredTerminator, LoweredType, LoweredTypeDecl,
            LoweredTypeDeclKind, LoweredTypeId, LoweredTypeTable, LoweredWorkspace,
        };
        use fol_resolver::{PackageIdentity, PackageSourceKind, SourceUnitId, SymbolId};
        use fol_types::IntWidth;
        use std::collections::BTreeMap;

        let entry_id = PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: "/workspace/wasm_zst_test".to_string(),
            display_name: "app".to_string(),
        };
        let mut table = LoweredTypeTable::new();
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let t_bol = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_empty_rec = table.intern(LoweredType::Record {
            fields: BTreeMap::new(),
            finalized: false,
            nominal: None,
        });
        let t_empty_arr = table.intern(LoweredType::Array {
            element_type: t_i64,
            size: Some(0),
        });
        let t_zst_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_empty_rec],
            return_type: Some(t_empty_rec),
            error_type: None,
        }));
        let t_main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![t_i64, t_i64, t_i64, t_i64],
            return_type: Some(t_i64),
            error_type: None,
        }));

        // Helper routine with frame_size == 0 (only zero-sized locals!).
        let mut zst_fn = LoweredRoutine::new(LoweredRoutineId(1), "zst_helper", LoweredBlockId(0));
        zst_fn.signature = Some(t_zst_sig);
        let z_param = zst_fn.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(t_empty_rec),
            name: None,
        });
        zst_fn.params.push(z_param);
        let z_rec = zst_fn.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(t_empty_rec),
            name: None,
        });
        let z_arr = zst_fn.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(t_empty_arr),
            name: None,
        });
        let zi0 = zst_fn.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: Some(z_rec),
            kind: LoweredInstrKind::ConstructRecord {
                type_id: t_empty_rec,
                fields: Vec::new(),
            },
        });
        let zi1 = zst_fn.instructions.push(LoweredInstr {
            id: LoweredInstrId(1),
            result: Some(z_arr),
            kind: LoweredInstrKind::ConstructLinear {
                kind: LoweredLinearKind::Array,
                type_id: t_empty_arr,
                elements: Vec::new(),
            },
        });
        let _ = zst_fn.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![zi0, zi1],
            terminator: Some(LoweredTerminator::Return { value: Some(z_rec) }),
        });

        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(t_main_sig);
        for p in 0..4 {
            let lid = main.locals.push(LoweredLocal {
                id: LoweredLocalId(p),
                type_id: Some(t_i64),
                name: None,
            });
            main.params.push(lid);
        }
        let mut instrs = Vec::new();
        let new_local = |r: &mut LoweredRoutine, ty: LoweredTypeId| -> LoweredLocalId {
            let id = LoweredLocalId(r.locals.len());
            r.locals.push(LoweredLocal {
                id,
                type_id: Some(ty),
                name: None,
            })
        };
        let emit = |r: &mut LoweredRoutine,
                    ins: &mut Vec<LoweredInstrId>,
                    res: Option<LoweredLocalId>,
                    kind: LoweredInstrKind| {
            let id = LoweredInstrId(r.instructions.len());
            r.instructions.push(LoweredInstr {
                id,
                result: res,
                kind,
            });
            ins.push(id);
        };

        let l_acc = new_local(&mut main, t_i64);
        emit(
            &mut main,
            &mut instrs,
            Some(l_acc),
            LoweredInstrKind::Const(LoweredOperand::Int(0)),
        );
        let l_r1 = new_local(&mut main, t_empty_rec);
        let l_r2 = new_local(&mut main, t_empty_rec);
        let l_a1 = new_local(&mut main, t_empty_arr);
        let l_a2 = new_local(&mut main, t_empty_arr);
        emit(
            &mut main,
            &mut instrs,
            Some(l_r1),
            LoweredInstrKind::ConstructRecord {
                type_id: t_empty_rec,
                fields: Vec::new(),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_r2),
            LoweredInstrKind::Call {
                callee: LoweredRoutineId(1),
                args: vec![l_r1],
                error_type: None,
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_a1),
            LoweredInstrKind::ConstructLinear {
                kind: LoweredLinearKind::Array,
                type_id: t_empty_arr,
                elements: Vec::new(),
            },
        );
        emit(
            &mut main,
            &mut instrs,
            Some(l_a2),
            LoweredInstrKind::ConstructLinear {
                kind: LoweredLinearKind::Array,
                type_id: t_empty_arr,
                elements: Vec::new(),
            },
        );

        let check_cmp = |r: &mut LoweredRoutine,
                         ins: &mut Vec<LoweredInstrId>,
                         op: LoweredBinaryOp,
                         lhs: LoweredLocalId,
                         rhs: LoweredLocalId,
                         expected: bool| {
            let b_res = new_local(r, t_bol);
            let b_exp = new_local(r, t_bol);
            let b_ok = new_local(r, t_bol);
            let i_ok = new_local(r, t_i64);
            let i_sum = new_local(r, t_i64);
            emit(
                r,
                ins,
                Some(b_res),
                LoweredInstrKind::BinaryOp {
                    op,
                    left: lhs,
                    right: rhs,
                },
            );
            emit(
                r,
                ins,
                Some(b_exp),
                LoweredInstrKind::Const(LoweredOperand::Bool(expected)),
            );
            emit(
                r,
                ins,
                Some(b_ok),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Eq,
                    left: b_res,
                    right: b_exp,
                },
            );
            emit(
                r,
                ins,
                Some(i_ok),
                LoweredInstrKind::Cast {
                    operand: b_ok,
                    target_type: t_i64,
                },
            );
            emit(
                r,
                ins,
                Some(i_sum),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left: l_acc,
                    right: i_ok,
                },
            );
            emit(
                r,
                ins,
                None,
                LoweredInstrKind::StoreLocal {
                    local: l_acc,
                    value: i_sum,
                },
            );
        };

        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_r1,
            l_r2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ne,
            l_r1,
            l_r2,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Lt,
            l_r1,
            l_r2,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Le,
            l_r1,
            l_r2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Eq,
            l_a1,
            l_a2,
            true,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Gt,
            l_a1,
            l_a2,
            false,
        );
        check_cmp(
            &mut main,
            &mut instrs,
            LoweredBinaryOp::Ge,
            l_a1,
            l_a2,
            true,
        );

        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: instrs,
            terminator: Some(LoweredTerminator::Return { value: Some(l_acc) }),
        });

        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        pkg.type_decls.insert(
            SymbolId(1),
            LoweredTypeDecl {
                symbol_id: SymbolId(1),
                source_unit_id: SourceUnitId(0),
                name: "Empty".to_string(),
                runtime_type: t_empty_rec,
                kind: LoweredTypeDeclKind::Record { fields: Vec::new() },
            },
        );
        pkg.routines
            .extend([LoweredRoutineId(0), LoweredRoutineId(1)]);
        pkg.routine_decls.insert(LoweredRoutineId(0), main);
        pkg.routine_decls.insert(LoweredRoutineId(1), zst_fn);
        let mut pkgs = BTreeMap::new();
        pkgs.insert(entry_id.clone(), pkg);
        let ws = LoweredWorkspace::new(
            entry_id.clone(),
            pkgs,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bol),
        );

        let sess = BackendSession::new(ws);
        let cfg = wasm32_config("zst");
        let plan = check_wasm32_direct_eligibility(&sess, &cfg).expect("zst eligible");
        let bytes = emit_wasm32_module(&sess, &cfg, &plan).expect("zst wasm");
        agrees_with_webassembly(&sess, &cfg, &plan, &bytes);
        assert_eq!(seal_module(&bytes).unwrap(), bytes);
        run_wasm_js(
            "wasm_zst",
            &bytes,
            r#"assertEq(call(0), 7n, "empty record & empty array ZST checks");"#,
        );
    }

    #[test]
    fn wasm32_direct_shadow_stack_overflow_traps_cleanly_and_oversized_frame_rejected() {
        let src = r#"
fun[] deep_stack(n: int): int = {
    var[mut] buf: arr[int, 512];
    buf[0] = n;
    if (n <= 0) {
        return buf[0];
    };
    return buf[0] + deep_stack(n - 1);
};

pro[] main(op, a, b, c: int): int = {
    return deep_stack(a);
};
"#;
        let bytes = compile_wasm32_module("wasm_stack_ov", src);
        run_wasm_js(
            "wasm_stack_ov",
            &bytes,
            r#"
assertEq(call(0, 10n), 55n, "depth 10 fits in 128 KiB shadow stack");
expectTrap(() => call(0, 40n), "depth 40 overflows 128 KiB shadow stack");
assertEq(call(0, 10n), 55n, "depth 10 succeeds cleanly after shadow stack overflow");
"#,
        );

        // Single frame > STACK_BYTES - 16 must fail emission with BackendError (not wrap u32).
        let huge_src = r#"
pro[] main(op, a, b, c: int): int = {
    var buf: arr[int, 20000];
    return buf[0];
};
"#;
        let huge_dir = fol_testkit::TempFixture::new("wasm_huge_frame");
        fs::create_dir_all(huge_dir.path()).unwrap();
        let huge_entry = huge_dir.path().join("main.fol");
        fs::write(&huge_entry, huge_src).unwrap();
        let huge_ws = lowered_workspace_from_browser_wasm_entry_path(&huge_entry);
        let huge_sess = BackendSession::new(huge_ws);
        let cfg = wasm32_config("huge");
        let plan = check_wasm32_direct_eligibility(&huge_sess, &cfg).expect("eligible");
        let err = emit_wasm32_module(&huge_sess, &cfg, &plan).unwrap_err();
        assert!(
            err.message().contains("needs a frame of"),
            "unexpected error: {err}"
        );
    }
}

#[test]
fn diff_str_char_concat_and_explicit_entry_discriminants() {
    let source = r#"
typ[exp] BitFlag: ent = {
    var NONE: int = 0;
    var READ: int = 1;
    var WRITE: int = 2;
    var EXEC: int = 4;
    var ADMIN: int = 8;
};

pro[] main(): int = {
    var base: str = "hi";
    var ch: chr = '!';
    var live_f: flt[64] = 3.5;
    var s1: str = base + ch;
    var s2: str = '>' + s1;
    var s3: str = s2 + 'λ';
    .echo(s3);
    var r: int = BitFlag.READ;
    var x: int = BitFlag.EXEC;
    var a: int = BitFlag.ADMIN;
    var mask: int = r + x + a;
    .echo(mask);
    .echo(.flt_to_int(live_f * 2.0) + mask);
    return 0;
};
"#;
    assert_all_profiles_match_expected("str_chr_concat_and_entry", source);
}

#[test]
fn diff_asm_borrowed_vec_arr_rec_stack_dispatch_and_indirect() {
    let source = r#"
typ MixedItem: rec = {
    tag: int[8];
    val: int[64];
    flag: int[16];
};

asm[] sum_vec_i64(xs[bor]: vec[int[64]], n: int[64]): int[64] = {
    x86_64 = {
        xor $ret, $ret
        xor rcx, rcx
    .loop:
        cmp rcx, $n
        jge .done
        add $ret, [$xs + rcx * 8]
        inc rcx
        jmp .loop
    .done:
        ret
    };
};

asm[] bump_vec_elem(xs[mut, bor]: vec[int[64]], idx: int[64], delta: int[64]): non = {
    x86_64 = {
        add [$xs + $idx * 8], $delta
        ret
    };
};

asm[] sum_and_bump_arr(a[mut, bor]: arr[int[64], 4], delta: int[64]): int[64] = {
    x86_64 = {
        add [$a], $delta
        add [$a + 8], $delta
        mov $ret, [$a]
        add $ret, [$a + 8]
        add $ret, [$a + 16]
        add $ret, [$a + 24]
        ret
    };
};

asm[] bump_mixed_rec(p[mut, bor]: MixedItem, delta: int[64]): int[64] = {
    x86_64 = {
        add [$p + .offsetof(MixedItem, val)], $delta
        movsx rax, byte ptr [$p + .offsetof(MixedItem, tag)]
        add rax, [$p + .offsetof(MixedItem, val)]
        movsx rcx, word ptr [$p + .offsetof(MixedItem, flag)]
        add $ret, rcx
        ret
    };
};

asm[] bump_scalar_bor(x[mut, bor]: int[64], delta: int[64]): non = {
    x86_64 = {
        add [$x], $delta
        ret
    };
};

asm[] stack_bor_vecs(
    a: int[64],
    b: int[64],
    c: int[64],
    d: int[64],
    e: int[64],
    f: int[64],
    xs[bor]: vec[int[64]],
    ys[mut, bor]: vec[int[64]]
): int[64] = {
    x86_64 = {
        mov r10, [rsp + 8]
        mov r11, [rsp + 16]
        mov rax, [r10]
        add rax, [r10 + 8]
        add [r11], rax
        mov $ret, $a
        add $ret, $b
        add $ret, $c
        add $ret, $d
        add $ret, $e
        add $ret, $f
        add $ret, [r11]
        ret
    };
};

asm[] dispatch_base_vec(xs[bor]: vec[int[64]], n: int[64]): int[64] = {
    x86_64+sse3 = {
        xor $ret, $ret
        xor rcx, rcx
    .loop_s:
        cmp rcx, $n
        jge .done_s
        add $ret, [$xs + rcx * 8]
        inc rcx
        jmp .loop_s
    .done_s:
        add $ret, 100
        ret
    };
    x86_64 = {
        xor $ret, $ret
        xor rcx, rcx
    .loop_b:
        cmp rcx, $n
        jge .done_b
        add $ret, [$xs + rcx * 8]
        inc rcx
        jmp .loop_b
    .done_b:
        add $ret, 100
        ret
    };
};

asm[] dispatch_fallback_hit(xs[bor]: vec[int[64]], n: int[64]): int[64] = {
    x86_64+sse3 = {
        xor $ret, $ret
        xor rcx, rcx
    .loop:
        cmp rcx, $n
        jge .done
        add $ret, [$xs + rcx * 8]
        inc rcx
        jmp .loop
    .done:
        ret
    };
    fallback = {
        var[mut] total: int[64] = 0;
        var[mut] i: int[64] = 0;
        while (i < n) {
            total = total + xs[i];
            i = i + 1;
        };
        return total;
    };
};

asm[] dispatch_fallback_miss(xs[bor]: vec[int[64]], n: int[64]): int[64] = {
    x86_64+avx512bw+avx512vl+vaes = {
        xor $ret, $ret
        xor rcx, rcx
    .loop:
        cmp rcx, $n
        jge .done
        add $ret, [$xs + rcx * 8]
        inc rcx
        jmp .loop
    .done:
        ret
    };
    fallback = {
        var[mut] total: int[64] = 0;
        var[mut] i: int[64] = 0;
        while (i < n) {
            total = total + xs[i];
            i = i + 1;
        };
        return total;
    };
};

fun[] apply_vec_fn(f: { fun (xs[bor]: vec[int[64]], n: int[64]): int[64] }, xs[bor]: vec[int[64]], n: int[64]): int[64] = {
    return f(xs, n);
};

pro[] main(): int = {
    var empty: vec[int[64]] = {};
    .echo(sum_vec_i64([bor]empty, 0));

    var[mut] xs: vec[int[64]] = { 10, 20, 30 };
    var[mut] i: int[64] = 0;
    while (i < 3) {
        bump_vec_elem([mut, bor]xs, i, i + 1);
        i = i + 1;
    };
    .echo(sum_vec_i64([bor]xs, 3));

    var[mut] a: arr[int[64], 4] = { 1, 2, 3, 4 };
    .echo(sum_and_bump_arr([mut, bor]a, 5));
    .echo(a[0]);
    .echo(a[1]);

    var[mut] rec: MixedItem = { tag = -3, val = 40, flag = 7 };
    .echo(bump_mixed_rec([mut, bor]rec, 12));
    .echo(rec.val);

    var[mut] sc: int[64] = 19;
    bump_scalar_bor([mut, bor]sc, 23);
    .echo(sc);

    var[mut] ys: vec[int[64]] = { 100 };
    .echo(stack_bor_vecs(1, 2, 3, 4, 5, 6, [bor]xs, [mut, bor]ys));
    .echo(ys[0]);

    .echo(dispatch_base_vec([bor]xs, 3));
    .echo(dispatch_fallback_hit([bor]xs, 3));
    .echo(dispatch_fallback_miss([bor]xs, 3));
    .echo(apply_vec_fn(sum_vec_i64, [bor]xs, 3));
    .echo(apply_vec_fn(dispatch_fallback_miss, [bor]xs, 3));
    return 0;
};
"#;
    assert_all_profiles_match_expected("asm_borrowed_abi", source);
}

#[test]
fn sort_orders_every_element_type() {
    assert_matches_expected(
        "sort_every_type",
        r#"
typ Spot: rec = { x: int, y: str };
typ Kind: ent = { con LOW: int; con MID; con HIGH: bol; };

pro[] main(): int = {
    var[mut] small: vec[i32] = {3, -1, 2};
    small.sort();
    .echo(small);
    var[mut] wide: vec[u128] = {340282366920938463463374607431768211455, 0, 7};
    wide.sort();
    .echo(wide);
    var[mut] words: vec[str] = {"pear", "", "Apple", "app", "apple"};
    words.sort();
    .echo(words);
    var[mut] flags: vec[bol] = {true, false, true};
    flags.sort();
    .echo(flags);
    var[mut] narrow: vec[f32] = {2.5, -1.5, 0.5};
    narrow.sort();
    .echo(narrow);
    var[mut] rows: vec[vec[int]] = {{3, 1}, {2, 9, 9}, {3}, {}};
    rows.sort();
    .echo(rows);
    var[mut] spots: vec[Spot] = {{ x = 2, y = "b" }, { x = 1, y = "z" }, { x = 2, y = "a" }};
    spots.sort();
    .echo(spots);
    var[mut] kinds: vec[Kind] = {Kind::HIGH(true), Kind::MID, Kind::LOW(4), Kind::HIGH(false), Kind::LOW(-2)};
    kinds.sort();
    .echo(kinds);
    var[mut] many: vec[i16] = {};
    var[mut] i: int = 0;
    var[mut] next: i16 = 7;
    while (i < 200) {
        many.push(next);
        next = (next * 31 + 17) % 251;
        i = i + 1;
    };
    many.sort();
    .echo(many);
    return 0;
};
"#,
    );
}

#[test]
fn globals_hold_containers_and_variants() {
    assert_matches_expected(
        "globals_containers",
        r#"
typ Level: ent = { con LOW: int; con MID; con HIGH; };
typ Shelf: rec = { level: Level, names: vec[str], index: map[str, int], tags: set[int] };
var list: vec[int];
var line: seq[str];
var index: map[str, int];
var tags: set[int];
var current: Level;
var stock: Shelf;
var nothing: opt[vec[int]] = nil;

pro[] main(): int = {
    .echo(list);
    .echo(line);
    .echo(index);
    .echo(tags);
    .echo(current);
    .echo(stock);
    .echo(nothing);
    .echo(.len(list) + .len(index));
    return 0;
};
"#,
    );
}

#[test]
fn unset_storage_holds_the_default_value() {
    assert_matches_expected(
        "unset_storage",
        r#"
typ Level: ent = { con LOW: int; con MID; con HIGH; };
typ Shelf: rec = { level: Level, index: map[str, int], pair: arr[Level, 2] };

pro[] main(): int = {
    var level: Level;
    .echo(level);
    var levels: vec[Level] = {Level::HIGH, Level::MID, Level::LOW(3)};
    levels.sort();
    .echo(levels);
    var[mut] index: map[int, str];
    index.insert(3, "three");
    index.insert(1, "one");
    .echo(index);
    var[mut] shelf: Shelf;
    shelf.index.insert("a", 1);
    .echo(shelf);
    return 0;
};
"#,
    );
}

#[test]
fn unset_pointers_hold_default_values() {
    assert_matches_expected(
        "unset_pointers",
        r#"
typ In: rec = { n: int, s: str };
typ Own: ent = { con[tag = 3] P: @In; con[tag = 0] N: int; };
typ Uni: ent = { con[tag = 3] P: ptr[int]; con[tag = 0] N: int; };
typ Sha: ent = { con[tag = 3] P: ptr[shared, int]; con[tag = 0] N: int; };
typ Far: rec = { word: ptr[str], wide: @i128, back: ptr[weak, int], none: opt[ptr[int]], fail: err[@In] };
typ Box: rec = { own: Own, list: vec[Uni], cells: arr[Uni, 2], far: @Far };
typ Top: ent = { con[tag = 2] B: @Box; con[tag = 0] S: str; };
typ Link: rec = { v: int, next: opt[@Link] };
typ Tree: ent = { con[tag = 1] Node: ptr[Tree]; con[tag = 2] Leaf: int; };

pro[] main(): int = {
    var own: Own;
    when (own) { is(Own::P(p)) { .echo(p.n + 7); } is(Own::N(n)) { .echo(100 + n); } };
    var uni: Uni;
    when (uni) { is(Uni::P(p)) { .echo([drf]p + 7); } is(Uni::N(n)) { .echo(100 + n); } };
    var sha: Sha;
    when (sha) { is(Sha::P(p)) { .echo([drf]p + 7); } is(Sha::N(n)) { .echo(100 + n); } };
    .echo(sha);
    var owned: Own;
    .echo(owned);
    var plain: ptr[int];
    .echo([drf]plain);
    var sync: ptr[shared, sync, flt];
    .echo([drf]sync);
    var box: @In;
    box.n = box.n + 2;
    .echo(box);
    var top: Top;
    .echo(top);
    var three: arr[ptr[shared, int], 3];
    var third: ptr[shared, int] = three[2];
    .echo([drf]third);
    .echo(three);
    var link: @Link;
    .echo(link);
    var tree: Tree;
    when (tree) { is(Tree::Node(t)) { .echo(1); } is(Tree::Leaf(n)) { .echo(n); } };
    return 0;
};
"#,
    );
}

#[test]
fn unset_pointers_are_moved_compared_and_renewed() {
    assert_matches_expected(
        "unset_pointers_moved",
        r#"
typ In: rec = { n: int, s: str };
typ Own: ent = { con[tag = 3] P: @In; con[tag = 0] N: int; };
typ Part: rec = { p: ptr[flt], o: @In, k: int };
typ Keep: rec = { p: ptr[shared, int], v: vec[ptr[shared, int]] };

pro[] eat(own: Own): int = {
    when (own) { is(Own::P(p)) { return p.n + 7; } is(Own::N(n)) { return n; } };
    return 9;
};
pro[] take(p: ptr[flt], part: Part): flt = {
    .echo(part);
    return [drf]p;
};
pro[] make(): Own = {
    var own: Own;
    return [mov]own;
};
pro[] pick(n: int): int / str = {
    var[mut] p: ptr[int];
    if (n > 3) { report "big"; };
    if (n > 1) { p = [ref]n; };
    return [drf]p;
};
pro[] late(p: @In): int = { return p.n + 2; };
pro[] guard(state: mux[Keep]): int = {
    state.lock();
    var p: ptr[shared, int] = state.p;
    state.unlock();
    return [drf]p;
};

pro[] main(): int = {
    var[mut] a: flt = 1.5;
    var[mut] b: flt = 0.25;
    var[mut] i: int = 0;
    var[mut] list: vec[@In];
    loop (i < 3) {
        var own: Own;
        .echo(eat([mov]own));
        var[mut] p: ptr[flt];
        var part: Part;
        a = a * 2.0 + b;
        [drf]p = [drf]p + a;
        if (i != 1) { .echo(take([mov]p, [mov]part)); };
        b = b + a;
        var[mut] box: @In;
        box.s = box.s + "ab";
        .echo(box.s);
        list.push([mov]box);
        i = i + 1;
    };
    .echo(a + b);
    .echo(list);
    .echo(make());
    var left: Own;
    var right: Own;
    .echo(left == right);
    var one: ptr[int];
    var two: ptr[int] = [cln]one;
    .echo([drf]one + [drf]two);
    var keep: Keep;
    var same: Keep = keep;
    .echo([drf]same.p);
    .echo(keep);
    .echo(pick(1) || 77);
    .echo(pick(2) || 77);
    .echo(pick(4) || 77);
    var sent: @In;
    var answer = late([mov]sent) | async;
    .echo(answer | await);
    var state: mux[Keep];
    .echo(guard(state));
    return 0;
};
"#,
    );
}

#[test]
fn an_endless_default_value_is_refused_where_it_is_read() {
    let fixture = fol_testkit::TempFixture::new("endless_default_src");
    fs::create_dir_all(fixture.path()).unwrap();
    let entry = fixture.path().join("main.fol");
    let source = r#"
typ Node: rec = { v: int, next: @Node };

pro[] main(): int = {
    var node: Node;
    .echo(node.v);
    return 0;
};
"#;
    fs::write(&entry, source).unwrap();
    let session = BackendSession::new(lowered_workspace_from_entry_path(&entry));
    let cfg = BackendConfig {
        ..BackendConfig::default()
    };
    let out = fol_testkit::TempFixture::new("endless_default_out");
    let error = emit_backend_artifact(&session, &cfg, out.path()).unwrap_err();
    let expected = "the default value of 'Node' never ends";
    assert!(error.message().contains(expected), "{error}");
}

#[test]
fn entry_routines_report_structured_errors_and_read_wide_arguments() {
    assert_matches_expected(
        "entry_error_record",
        r#"
typ Fault: rec = { code: int, text: str };

pro[] main(): int / Fault = {
    var word: str = "word";
    if (.len(word) > 3) {
        report { code = 3, text = "too long" };
    };
    return 0;
};
"#,
    );
    assert_matches_expected_with_args(
        "entry_wide_arguments",
        r#"
pro[] main(low: i128, high: u128, count: int): int = {
    .echo(low);
    .echo(high);
    .echo(count);
    return 0;
};
"#,
        &[
            "-170141183460469231731687303715884105728",
            "340282366920938463463374607431768211455",
            "3",
        ],
    );
}

#[test]
fn calling_an_unset_routine_value_faults() {
    assert_matches_expected(
        "unset_routine_value",
        r#"
pro[] main(): int = {
    var pick: {fun (n: int): int};
    .echo(pick(2));
    return 0;
};
"#,
    );
    assert_matches_expected(
        "panic_narrow_float",
        r#"
pro[] main(): int = {
    var share: f32 = 0.1;
    panic(share);
};
"#,
    );
}

#[test]
fn calling_through_a_routine_value_needs_no_other_runtime_use() {
    assert_matches_expected(
        "indirect_call_alone",
        r#"
fun[] factory(): {fun (ignored: int): int} = {
    return fun[] (ignored: int): int = { return ignored; };
};
fun[] main(): int = {
    return (factory())(7);
};
"#,
    );
}
