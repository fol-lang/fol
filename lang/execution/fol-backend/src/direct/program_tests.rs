//! What programs print and return, checked end to end, and what the builds
//! without an operating system refuse.

use crate::direct::portable::{validate_routine, PortableEnvironment};
use crate::testing::{
    lowered_workspace_from_entry_path, lowered_workspace_from_entry_path_with_config,
    sample_lowered_workspace,
};
use crate::{BackendArtifact, BackendConfig, BackendSession};
use fol_lower::{
    LoweredAsmArm, LoweredAsmSpec, LoweredBuiltinType, LoweredLocal, LoweredLocalId,
    LoweredRoutine, LoweredRoutineId, LoweredRoutineType, LoweredType, LoweredWorkspace,
};
use fol_testkit::TempFixture;
use fol_types::IntWidth;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

/// Builds a workspace, runs it and returns its status, output and error text.
fn run(workspace: LoweredWorkspace) -> (Option<i32>, String, String) {
    let output_root = TempFixture::new("program_output");
    let session = BackendSession::new(workspace);
    let artifact =
        crate::emit_backend_artifact(&session, &BackendConfig::default(), output_root.path())
            .expect("the program compiles");
    let BackendArtifact::CompiledBinary { binary_path, .. } = artifact else {
        panic!("expected a program");
    };
    let output = Command::new(binary_path).output().expect("it runs");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Writes files below a directory.
fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().expect("a parent")).expect("directory");
        fs::write(path, text).expect("source");
    }
}

#[test]
fn programs_print_and_return_what_they_compute() {
    let programs: &[(&str, &str, i32, &str, &str)] = &[
        (
            "lends a heap value through a borrow suffix",
            r#"
typ In: rec = { v: int, w: int };

fun[] sum(p: @In[bor]): int = {
    return p.v + p.w;
};

pro[] raise(p: @In[mut, bor]): non = {
    p.v = p.v + 30;
    return;
};

pro[] main(): int = {
    var[mut] p: @In = { v = 3, w = 9 };
    raise([mut, bor]p);
    return sum([bor]p);
};
"#,
            42,
            "",
            "",
        ),
        (
            "reports an error to standard error",
            r#"
fun[] main(): int / str = {
    report "broken";
    return 0;
};
"#,
            1,
            "",
            "broken\n",
        ),
        (
            "passes an error through routines",
            r#"
fun[] load(): int / str = {
    report "bad-input";
    return 0;
};
fun[] main(): int / str = {
    return load() || report "bad-input";
    return 0;
};
"#,
            1,
            "",
            "bad-input\n",
        ),
        (
            "returns what it prints",
            r#"
pro[] main(): int = {
    var values: seq[int] = {1, 2, 3};
    return .echo(.len(values));
};
"#,
            3,
            "3\n",
            "",
        ),
        (
            "forwards a move-only mutex",
            r#"
typ Counter: rec = { marker: ptr[int], value: int };
pro[] update(counter: mux[Counter]): int = {
    counter.lock();
    counter.value = 42;
    counter.unlock();
    return 0;
};
pro[] forward(counter: mux[Counter]): int = {
    update(counter);
    counter.lock();
    var value: int = counter.value;
    counter.unlock();
    return value;
};
pro[] main(): int = {
    var seed: int = 7;
    var marker: ptr[int] = [ref]seed;
    var counter: Counter = { marker = [mov]marker, value = 1 };
    return .echo(forward([mov]counter));
};
"#,
            42,
            "42\n",
            "",
        ),
        (
            "makes a new aggregate in every pass of a loop",
            r#"
typ Holder: rec = { pointer: ptr[int] };
pro[] main(): int = {
    var[mut] total: int = 0;
    for (value in {1, 2}) {
        var pointer: ptr[int] = [ref]value;
        var holder: Holder = { pointer = [mov]pointer };
        total = total + value;
    };
    return .echo(total);
};
"#,
            3,
            "3\n",
            "",
        ),
        (
            "checks for an error",
            r#"
fun[] load(): int / str = {
    report "broken";
    return 0;
};
fun[] main(): int = {
    when(check(load())) {
        case(true) { return 1; }
        * { return 0; }
    }
};
"#,
            1,
            "",
            "",
        ),
        (
            "replaces an error",
            r#"
fun[] load(): int / str = {
    report "broken";
    return 0;
};
fun[] main(): int = {
    return load() || 9;
};
"#,
            9,
            "",
            "",
        ),
        (
            "iterates over a vector it grows",
            r#"
fun[] main(): int = {
    var[mut] items: vec[int] = { 1, 2, 3 };
    var[mut] count: int = 0;
    each (x in items) {
        count = count + x;
        items.push(10);
    };
    return count + .len(items);
};
"#,
            12,
            "",
            "",
        ),
        (
            "finalizes the keys and values of a map",
            r#"
typ FinKey()(fin): rec = { id: int };
pro (FinKey)finalize(): non = {
    .echo(self.id * 100);
    return;
};
typ FinVal()(fin): rec = { id: int };
pro (FinVal)finalize(): non = {
    .echo(self.id);
    return;
};
pro[] run_direct(): non = {
    var m: map[FinKey, FinVal] = {{ { id = 1 }, { id = 2 } }, { { id = 3 }, { id = 4 } }};
    return;
};
pro[] main(): int = {
    run_direct();
    return 0;
};
"#,
            0,
            "100\n2\n300\n4\n",
            "",
        ),
        (
            "finalizes a map in a record",
            r#"
typ FinKey()(fin): rec = { id: int };
pro (FinKey)finalize(): non = {
    .echo(self.id * 100);
    return;
};
typ FinVal()(fin): rec = { id: int };
pro (FinVal)finalize(): non = {
    .echo(self.id);
    return;
};
typ Holder: rec = {
    items: map[FinKey, FinVal];
};
pro[] run_holder(): non = {
    var h: Holder = { items = {{ { id = 2 }, { id = 5 } }, { { id = 4 }, { id = 7 } }} };
    return;
};
pro[] main(): int = {
    run_holder();
    return 0;
};
"#,
            0,
            "200\n5\n400\n7\n",
            "",
        ),
        (
            "forwards values through a generic routine",
            r#"
fun forward(T)(value: T): T = { return value; };
typ Item: rec = { value: int };
pro[] main(): int = {
    @var owned: Item = { value = 7 };
    @var forwarded_owned: Item = forward([mov]owned);
    var seed: int = 11;
    var pointer: ptr[int] = [ref]seed;
    var forwarded_pointer: ptr[int] = forward([mov]pointer);
    var scalar: int = 3;
    var forwarded_scalar: int = forward(scalar);
    return forwarded_owned.value + [drf]forwarded_pointer + scalar + forwarded_scalar;
};
"#,
            24,
            "",
            "",
        ),
        (
            "shares a constant relation with its rules",
            r#"
fun[] double(n: int): int = {
    return n * 2;
};

con sizes: rel[int, int] = { { 9137, 1 }, { 9138, 2 }, { 4611686018427387904, 3 } };

log doubled(n, m: int) = {
    exi k: int, sizes(n, k) and m == double(n);
};

pro[] main(): int = {
    var rows: rel[int, int] = sizes;
    var[mut] total: int = 0;
    each (t in rows) {
        total = total + t.c1;
    };
    var twins: rel[int, int] = doubled(_, _);
    return total + twins.len();
};
"#,
            8,
            "",
            "",
        ),
    ];
    for (what, source, status, stdout, stderr) in programs {
        let fixture = TempFixture::new("program_source");
        write_files(fixture.path(), &[("main.fol", source)]);
        let workspace = lowered_workspace_from_entry_path(&fixture.path().join("main.fol"));
        assert_eq!(
            run(workspace),
            (Some(*status), stdout.to_string(), stderr.to_string()),
            "a program that {what}"
        );
    }
}

#[test]
fn programs_span_local_and_stored_packages() {
    let fixture = TempFixture::new("program_packages");
    write_files(
        fixture.path(),
        &[
            (
                "app/main.fol",
                r#"
use shared: loc = {"../shared"};
use std: pkg = {"std"};
use math: pkg = {"math"};
fun[] main(): int = {
    return loc_answer + std::fmt::answer() + math::pkg_answer;
};
"#,
            ),
            ("shared/lib.fol", "var[exp] loc_answer: int = 2;\n"),
            (
                "pkg/std/build.fol",
                r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "std", version = "0.1.0" });
};
"#,
            ),
            (
                "pkg/std/fmt/lib.fol",
                "fun[exp] answer(): int = {\n    return 3;\n};\n",
            ),
            (
                "pkg/math/build.fol",
                r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "math", version = "0.1.0" });
};
"#,
            ),
            ("pkg/math/src/lib.fol", "var[exp] pkg_answer: int = 4;\n"),
        ],
    );
    let store = Some(fixture.path().join("pkg").display().to_string());
    let workspace = lowered_workspace_from_entry_path_with_config(
        &fixture.path().join("app/main.fol"),
        fol_package::PackageConfig {
            package_store_root: store.clone(),
            ..Default::default()
        },
        fol_resolver::ResolverConfig {
            package_store_root: store,
            ..Default::default()
        },
    );
    assert_eq!(run(workspace).0, Some(9));
}

#[test]
fn a_generic_entry_of_a_namespace_is_constructed_and_matched() {
    let fixture = TempFixture::new("program_namespace");
    write_files(
        fixture.path(),
        &[
            (
                "sub/opt.fol",
                r#"
typ[exp] Opt(T): ent = {
    con Some: T;
    con None;
};
fun[exp] id(T)(x: T): T = {
    return x;
};
"#,
            ),
            (
                "main.fol",
                r#"
fun[] main(): int = {
    var wrapped: sub::Opt[int] = sub::Opt::Some::[int](41);
    when (wrapped) {
        is (sub::Opt::Some(v)) { return v + sub::id::[int](1); }
        * { return 0; }
    };
};
"#,
            ),
        ],
    );
    assert_eq!(
        run(lowered_workspace_from_entry_path(fixture.path())).0,
        Some(42)
    );
}

fn make_spec(body: &str, arch: &str, param_names: &[&str], abi: Option<&str>) -> LoweredAsmSpec {
    LoweredAsmSpec {
        arms: vec![LoweredAsmArm {
            arch: arch.to_string(),
            features: Vec::new(),
            body: body.to_string(),
            body_line: 1,
            body_col: 1,
        }],
        has_fallback: false,
        link_symbol: "test_asm_sym".to_string(),
        param_names: param_names.iter().map(|s| s.to_string()).collect(),
        abi: abi.map(str::to_string),
        allow_unsaved: false,
        inline_hint: true,
        layout_consts: BTreeMap::new(),
        external_file: None,
    }
}

fn workspace_with_asm_routine(
    name: &str,
    spec: LoweredAsmSpec,
) -> (LoweredWorkspace, LoweredRoutine) {
    let base = sample_lowered_workspace();
    let mut table = base.type_table().clone();
    let i64_id = table.intern(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64)));
    let sig_id = table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![i64_id],
        return_type: Some(i64_id),
        error_type: None,
    }));
    let entry_id = base.entry_package().identity.clone();
    let unit_id = base.entry_package().source_units[0].source_unit_id;
    let mut routine = LoweredRoutine::new(LoweredRoutineId(99), name, fol_lower::LoweredBlockId(0));
    routine.source_unit_id = Some(unit_id);
    routine.signature = Some(sig_id);
    routine.params.push(LoweredLocalId(0));
    routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(i64_id),
        name: Some("x".to_string()),
    });
    routine.asm_spec = Some(spec);

    let mut packages = BTreeMap::new();
    for pkg in base.packages() {
        let mut cloned = pkg.clone();
        if cloned.identity == entry_id {
            cloned.routine_decls.insert(routine.id, routine.clone());
        }
        packages.insert(cloned.identity.clone(), cloned);
    }
    let ws = LoweredWorkspace::new(
        entry_id,
        packages,
        base.entry_candidates().to_vec(),
        table,
        base.source_map().clone(),
        base.recoverable_abi().clone(),
    );
    (ws, routine)
}

#[test]
fn portable_backends_reject_attached_asm_sources() {
    let make_plan = |target: crate::ResolvedTarget,
                     kind: fol_build::plan::ResolvedArtifactKind,
                     board: Option<fol_types::TargetBoard>,
                     asm_sources: Vec<String>| {
        fol_build::plan::ResolvedArtifactPlan {
            name: "demo".to_string(),
            kind,
            provenance: Default::default(),
            root_source: "src/main.fol".to_string(),
            inputs: Vec::new(),
            fol_model: fol_build::artifact::BuildArtifactFolModel::Core,
            target,
            optimize: fol_build::option::BuildOptimizeMode::Debug,
            board,
            abi: Default::default(),
            link_plan: Default::default(),
            native_attachments: fol_build::artifact::BuildArtifactNativeAttachmentSet {
                include_paths: Vec::new(),
                library_paths: Vec::new(),
                link_inputs: Vec::new(),
                asm_sources,
            },
            outputs: Vec::new(),
            installs: Vec::new(),
        }
    };

    let board = fol_types::TargetBoard::QemuVirtRv64;
    let board_target = crate::ResolvedTarget::resolve(board.rust_target_triple()).unwrap();
    let mut board_cfg = crate::BackendConfig {
        machine_target: board_target.clone(),
        fol_model: crate::BackendFolModel::Core,
        build_profile: crate::BackendBuildProfile::Debug,
        artifact_plan: Some(make_plan(
            board_target.clone(),
            fol_build::plan::ResolvedArtifactKind::Executable,
            Some(board),
            Vec::new(),
        )),
        ..crate::BackendConfig::default()
    };
    assert!(crate::direct::portable::validate_config(&board_cfg, board).is_ok());
    board_cfg
        .artifact_plan
        .as_mut()
        .unwrap()
        .native_attachments
        .asm_sources
        .push("extra.asm".to_string());
    assert_eq!(
        crate::direct::portable::validate_config(&board_cfg, board)
            .unwrap_err()
            .kind(),
        crate::BackendErrorKind::Unsupported
    );

    let c_target = crate::ResolvedTarget::resolve("thumbv7em-none-eabi").unwrap();
    let mut c_cfg = crate::BackendConfig {
        machine_target: c_target.clone(),
        fol_model: crate::BackendFolModel::Core,
        build_profile: crate::BackendBuildProfile::Debug,
        abi_exports: Some(crate::AbiExportRequestSet {
            major: 1,
            minor: 0,
            exports: vec![fol_lower::abi::AbiExportRequest {
                routine: "api::ping".to_string(),
                symbol: "fol_demo_ping".to_string(),
                handle: None,
            }],
        }),
        artifact_plan: Some(make_plan(
            c_target.clone(),
            fol_build::plan::ResolvedArtifactKind::StaticLibrary,
            None,
            Vec::new(),
        )),
        ..crate::BackendConfig::default()
    };
    assert!(crate::direct::c_archive::validate_config(&c_cfg).is_ok());
    c_cfg
        .artifact_plan
        .as_mut()
        .unwrap()
        .native_attachments
        .asm_sources
        .push("extra.asm".to_string());
    assert_eq!(
        crate::direct::c_archive::validate_config(&c_cfg)
            .unwrap_err()
            .kind(),
        crate::BackendErrorKind::Unsupported
    );

    let wasm_target = crate::ResolvedTarget::resolve("wasm32-unknown-unknown").unwrap();
    let mut wasm_cfg = crate::BackendConfig {
        machine_target: wasm_target.clone(),
        fol_model: crate::BackendFolModel::Core,
        build_profile: crate::BackendBuildProfile::Debug,
        artifact_plan: Some(make_plan(
            wasm_target.clone(),
            fol_build::plan::ResolvedArtifactKind::Executable,
            None,
            Vec::new(),
        )),
        ..crate::BackendConfig::default()
    };
    assert!(crate::direct::wasm32::module::validate_config(&wasm_cfg).is_ok());
    wasm_cfg
        .artifact_plan
        .as_mut()
        .unwrap()
        .native_attachments
        .asm_sources
        .push("extra.asm".to_string());
    assert_eq!(
        crate::direct::wasm32::module::validate_config(&wasm_cfg)
            .unwrap_err()
            .kind(),
        crate::BackendErrorKind::Unsupported
    );
}

#[test]
fn asm_routines_without_a_system_need_a_body_for_their_processor() {
    let board = PortableEnvironment::Board(fol_types::TargetBoard::QemuVirtRv64);
    let archive = PortableEnvironment::CArchive {
        certified_import: false,
    };
    let spec = make_spec("mv a0, $x\nret", "riscv64", &["x"], None);
    let mut featured = spec.clone();
    featured.arms[0].features = vec!["zbb".to_string()];
    let mut with_fallback = spec.clone();
    with_fallback.has_fallback = true;
    for (environment, spec, accepted) in [
        (board, spec.clone(), true),
        (board, featured, false),
        (archive, spec, false),
        (archive, with_fallback, true),
    ] {
        let (workspace, routine) = workspace_with_asm_routine("add", spec);
        let checked = validate_routine(&workspace, environment, &routine, &mut BTreeSet::new());
        assert_eq!(checked.is_ok(), accepted, "{checked:?}");
    }
}

/// Routines that add up numbers and the length of a text that all of them share.
fn many_routines(name: &str, count: usize) -> String {
    let adds = "    sum = sum + .len(text) * n - n;\n".repeat(8);
    (0..count)
        .map(|at| {
            format!(
                "fun[exp] {name}{at}(n: int): int = {{\n    var text: str = \"shared\";\n    \
                 var[mut] sum: int = {at};\n{adds}    return sum;\n}};\n"
            )
        })
        .collect()
}

#[test]
fn a_program_of_many_shares_is_one_program() {
    const COUNT: usize = 120;
    const SHARED: &str = "use shared: loc = {\"../shared\"};\n";
    let fixture = TempFixture::new("program_shares");
    let calls = |name: &str| -> String {
        let calls = (0..COUNT).map(|at| format!("    sum = sum + {name}{at}(2);\n"));
        calls.collect()
    };
    let own = many_routines("near", COUNT);
    let main = format!(
        "{SHARED}{own}pro[] main(): int = {{\n    \
         var[mut] sum: int = 0;\n{}{}    .echo(sum);\n    .echo(\"shared\");\n    \
         return broken(sum);\n}};\n",
        calls("near"),
        calls("far"),
    );
    let far = many_routines("far", COUNT);
    let line = far.lines().count() + 3;
    let shared = format!(
        "{far}fun[exp] broken(place: int): int = {{\n    var list: seq[int] = {{1, 2}};\n    \
         return list[place];\n}};\n"
    );
    let files = [("app/main.fol", &*main), ("shared/lib.fol", &*shared)];
    write_files(fixture.path(), &files);
    let entry = fixture.path().join("app/main.fol");
    let (status, output, errors) = run(lowered_workspace_from_entry_path(&entry));
    let sum = 2 * (0..COUNT).map(|at| at + 8 * (6 * 2 - 2)).sum::<usize>();
    assert_eq!(output, format!("{sum}\nshared\n"), "{errors}");
    assert!(
        errors.ends_with(&format!("shared/lib.fol:{line}\n")),
        "{errors}"
    );
    assert_eq!(status, Some(101));
}
