use fol_frontend::{
    check_workspace_with_config, execute_workspace_build_route, FrontendArtifactKind,
    FrontendConfig, FrontendProfile, FrontendWorkspace, FrontendWorkspaceBuildRequest, PackageRoot,
    WorkspaceRoot,
};
use fol_testkit::TempFixture;
use std::fs;

const TARGET: &str = "thumbv7em-none-eabi";
const BOARD: &str = "mps2-an386";
const RV64: &str = "riscv64gc-unknown-none-elf";
const VIRT: &str = "qemu-virt-rv64";
const BROWSER: &str = "wasm32-unknown-unknown";

fn fixture(
    board: Option<&str>,
    target: Option<&str>,
    source: &str,
) -> (TempFixture, FrontendWorkspace) {
    let temp = TempFixture::new("fol_board_image");
    fs::create_dir_all(temp.join("src")).unwrap();
    let mut options = String::new();
    if let Some(board) = board {
        options.push_str(&format!(", board = \"{board}\""));
    }
    if let Some(target) = target {
        options.push_str(&format!(", target = \"{target}\""));
    }
    fs::write(temp.join("build.fol"), format!(
        "pro[] build(): non = {{\n\
         var build = .build();\n\
         build.meta({{ name = \"board_fixture\", version = \"0.1.0\" }});\n\
         var graph = build.graph();\n\
         graph.add_exe({{ name = \"boot\", root = \"src/main.fol\", fol_model = \"core\"{options} }});\n\
         }};\n"
    )).unwrap();
    fs::write(temp.join("src/main.fol"), source).unwrap();
    let workspace = FrontendWorkspace {
        root: WorkspaceRoot::new(temp.to_path_buf()),
        members: vec![PackageRoot::new(temp.to_path_buf())],
        std_root_override: None,
        package_store_root_override: None,
        build_root: temp.join(".fol/build"),
        cache_root: temp.join(".fol/cache"),
        git_cache_root: temp.join(".fol/cache/git"),
        install_prefix: temp.join(".fol/install"),
    };
    (temp, workspace)
}

fn config() -> FrontendConfig {
    FrontendConfig {
        keep_build_dir: true,
        ..FrontendConfig::default()
    }
}

/// The published directory holds the named files and nothing else.
fn assert_only_products(directory: &std::path::Path, expected: &[&str]) {
    let mut names: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, expected);
}

fn checked_build(
    workspace: &FrontendWorkspace,
) -> fol_frontend::FrontendResult<fol_frontend::FrontendCommandResult> {
    execute_workspace_build_route(
        workspace,
        &config(),
        &FrontendWorkspaceBuildRequest {
            requested_step: "build".into(),
            profile: FrontendProfile::Debug,
            run_args: vec![],
        },
    )
}

#[test]
fn hosted_check_rejects_device_hooks_at_the_source() {
    let (_temp, workspace) = fixture(
        None,
        None,
        "pro[] main(): non = { .board_ticks(); return; };",
    );
    let error = check_workspace_with_config(&workspace, &config()).unwrap_err();
    assert!(
        error
            .diagnostics()
            .iter()
            .any(|d| d.message.contains("requires board = \"mps2-an386\"")),
        "{error:?}"
    );
}

#[test]
fn firmware_check_rejects_device_hooks_in_pure_functions() {
    let (_temp, workspace) = fixture(
        Some(BOARD),
        Some(TARGET),
        "fun read(): u32 = { return .board_ticks(); };\npro[] main(): non = { return; };",
    );
    let error = check_workspace_with_config(&workspace, &config()).unwrap_err();
    assert!(
        error
            .diagnostics()
            .iter()
            .any(|d| d.message.contains("board hardware")),
        "{error:?}"
    );
}

#[test]
fn firmware_requires_board_even_with_a_resolved_bare_target() {
    let (_temp, workspace) = fixture(None, Some(TARGET), "pro[] main(): non = { return; };");
    let error = check_workspace_with_config(&workspace, &config()).unwrap_err();
    assert!(format!("{error:?}").contains("explicit board"), "{error:?}");
    assert!(!workspace.build_root.exists());
}

#[test]
fn public_board_build_outputs_elf_and_map_without_host_runtime() {
    let (_temp, workspace) = fixture(
        Some(BOARD),
        Some(TARGET),
        r#"
con LIMIT: i32 = 3;
pro[] main(): non = {
    var[mut] values: arr[i32, 3] = {1, 2, 3};
    values[1] = LIMIT;
    var read: i32 = values[1];
    if (read == LIMIT) { .board_uart_try_write(75); };
    return;
};"#,
    );
    let result = checked_build(&workspace).unwrap();
    assert!(result.summary.contains("built 1 workspace package"));
    let output = |kind| {
        result
            .artifacts
            .iter()
            .find(|entry| entry.kind == kind)
            .unwrap()
            .path
            .as_ref()
            .unwrap()
    };
    let image = output(FrontendArtifactKind::FirmwareImage);
    let map = output(FrontendArtifactKind::LinkMap);
    let compiled = fs::read(image).unwrap();
    assert_eq!(&compiled[..7], b"\x7fELF\x01\x01\x01");
    assert_eq!(image.parent(), map.parent());
    assert!(fs::read_to_string(map).unwrap().contains("__fol_reset"));
    assert!(!result
        .artifacts
        .iter()
        .any(|e| e.kind == FrontendArtifactKind::Binary));
    assert!(!workspace.install_prefix.exists());
    assert_only_products(image.parent().unwrap(), &["boot.elf", "boot.map"]);
    if let Some(output) = fol_testkit::boot(&fol_testkit::CORTEX_M_MACHINE, image, "K") {
        assert_eq!(output, "K");
    }
}

fn c_archive_fixture(
    model: &str,
    optimize: &str,
    add_export: bool,
) -> (TempFixture, FrontendWorkspace) {
    let (temp, workspace) = fixture(
        None, None,
        "fun[exp] step(value: u32): u32 / u8 = { if (value == 0) { report 7; }; return value + 1; };",
    );
    let export = if add_export {
        r#"lib.set_abi_version({major = 1, minor = 0});
           lib.add_abi_export({routine = "step", symbol = "fol_step"});"#
    } else {
        ""
    };
    fs::write(
        temp.join("build.fol"),
        format!(
            r#"pro[] build(): non = {{
            var build = .build();
            build.meta({{name = "c_archive", version = "0.1.0", kind = "lib"}});
            var graph = build.graph();
            var lib = graph.add_static_lib({{
                name = "steps", root = "src/main.fol", fol_model = "{model}",
                target = "{TARGET}", optimize = "{optimize}",
            }});
            {export}
            graph.install(lib);
        }};"#
        ),
    )
    .unwrap();
    (temp, workspace)
}

#[test]
fn cortex_m_static_c_archive_has_c_artifacts_and_no_startup_or_unwinding() {
    for profile in ["debug", "release-safe"] {
        let (_temp, workspace) = c_archive_fixture("core", profile, true);
        let result = checked_build(&workspace).unwrap();
        let output = |kind| {
            result
                .artifacts
                .iter()
                .find(|item| item.kind == kind)
                .unwrap()
                .path
                .as_ref()
                .unwrap()
        };
        let library = output(FrontendArtifactKind::StaticLibrary);
        let installed = workspace.install_prefix.join("lib/libsteps.a");
        let archive = fs::read(library).unwrap();
        assert_eq!(&archive[..8], b"!<arch>\n");
        assert_eq!(archive, fs::read(installed).unwrap());
        assert!(result
            .artifacts
            .iter()
            .all(|item| item.kind != FrontendArtifactKind::FirmwareImage));
        let header = fs::read_to_string(output(FrontendArtifactKind::CHeader)).unwrap();
        assert!(header.contains("Thumbv7E-M with base AAPCS"));
        assert!(
            header.contains("fol_step(uint32_t arg0, uint32_t *out_result, uint8_t *out_error)"),
            "{header}"
        );
        assert_eq!(
            fs::read_to_string(output(FrontendArtifactKind::SymbolAllowlist)).unwrap(),
            "fol_step\n"
        );
        assert_only_products(library.parent().unwrap(), &["libsteps.a"]);
        for absent in ["__fol_reset", "vectors", "unwind", "eh_personality", "rust"] {
            assert!(
                !archive
                    .windows(absent.len())
                    .any(|window| window == absent.as_bytes()),
                "{absent}"
            );
        }
    }
}

#[test]
fn cortex_m_static_library_rejects_hosted_model_and_unchecked_profile() {
    for (model, optimize) in [("memo", "debug"), ("core", "release-fast")] {
        let (_temp, workspace) = c_archive_fixture(model, optimize, true);
        let error = check_workspace_with_config(&workspace, &config()).unwrap_err();
        assert!(
            format!("{error:?}").contains("core static C library"),
            "{error:?}"
        );
        assert!(!workspace.build_root.exists());
    }
}

#[test]
fn cortex_m_static_archive_requires_an_export_allowlist() {
    let (_temp, workspace) = c_archive_fixture("core", "debug", false);
    let error = checked_build(&workspace).unwrap_err();
    assert!(
        format!("{error:?}").contains("explicit C export allowlist"),
        "{error:?}"
    );
    assert!(!workspace.install_prefix.exists());
}

#[test]
fn public_rv64_board_outputs_static_elf64_and_supervisor_symbols() {
    let (_temp, workspace) = fixture(
        Some(VIRT),
        Some(RV64),
        r#"pro[] main(): non = {
            .board_uart_try_write(82);
            .board_idle();
            .board_user_create(1, 2151677952, 2151682048);
            .board_user_push(1, 115);
            .board_user_seal(1);
            .board_user_run(1, 500);
            .board_user_event(1, 1);
            .board_user_reply(1, 0, 0);
            .board_user_remove(1);
            return;
        };"#,
    );
    let result = checked_build(&workspace).unwrap();
    let output = |kind| {
        result
            .artifacts
            .iter()
            .find(|entry| entry.kind == kind)
            .unwrap()
    };
    let image = output(FrontendArtifactKind::FirmwareImage);
    let map = output(FrontendArtifactKind::LinkMap);
    assert_eq!(image.label, "boot@qemu-virt-rv64");
    let bytes = fs::read(image.path.as_ref().unwrap()).unwrap();
    assert_eq!(&bytes[..7], b"\x7fELF\x02\x01\x01");
    assert_eq!(u16::from_le_bytes(bytes[18..20].try_into().unwrap()), 243);
    assert_eq!(
        u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
        0x8020_0000
    );
    let link_map = fs::read_to_string(map.path.as_ref().unwrap()).unwrap();
    for symbol in [
        "__fol_virt_start",
        "__fol_virt_vector",
        "__fol_virt_user_vector",
        "__fol_virt_run_user",
        "__fol_stack_bottom",
        "__fol_trap_stack",
    ] {
        assert!(link_map.contains(symbol), "link plan lost {symbol}");
    }
    assert!(!workspace.install_prefix.exists());
}

/// Prints what a program computed: a loop, checked arithmetic, records, an
/// array and a trap at the end.
const PORTABLE_PROGRAM: &str = r#"
typ pair: rec = { var left: i32; var right: i64; };
con BASE: i64 = 5000000000;
pro put(byte: int): non = {
    var[mut] sent: bol = false;
    loop (not sent) { sent = .board_uart_try_write(byte); };
    return;
};
pro digits(value: i64): non = {
    if (value >= 10) { digits(value / 10); };
    put(value % 10 + 48);
    return;
};
fun swap(value: pair): pair = {
    var left: i32 = .narrow(value.right) || -1;
    var out: pair = { left = left, right = .widen(value.left) };
    return out;
};
pro[] main(): non = {
    var[mut] cells: arr[i32, 4] = {1, 2, 3, 4};
    var[mut] index: int = 0;
    loop (index < 4) { cells[index] = cells[index] * cells[index]; index = index + 1; };
    digits(BASE / 7);
    put(32);
    digits(.widen(cells[0] + cells[1] + cells[2] + cells[3]));
    put(32);
    var turned: pair = swap({ left = 12, right = 34 });
    digits(.widen(turned.left));
    digits(turned.right);
    put(10);
    digits(BASE / (turned.right - 12));
    return;
};"#;

/// Builds the program for each board and checks what it prints before a fault.
fn both_boards_print(program: impl Fn(&str) -> String, expected: &str) {
    let arm = &fol_testkit::CORTEX_M_MACHINE[..];
    let riscv = &fol_testkit::RV64_MACHINE[..];
    for (board, target, machine, fault) in [
        (BOARD, TARGET, arm, "FOL-TRAP"),
        (VIRT, RV64, riscv, "FOL-RV-TRAP"),
    ] {
        let (_temp, workspace) = fixture(Some(board), Some(target), &program(board));
        let result = checked_build(&workspace).unwrap();
        let image = result
            .artifacts
            .iter()
            .find(|entry| entry.kind == FrontendArtifactKind::FirmwareImage)
            .and_then(|entry| entry.path.as_ref())
            .unwrap();
        if let Some(output) = fol_testkit::boot(machine, image, fault) {
            assert!(output.contains(expected), "{board}: {output}");
            assert!(output.contains(fault), "{board}: {output}");
        }
    }
}

#[test]
fn both_boards_run_the_same_program_and_report_a_fault() {
    both_boards_print(|_| PORTABLE_PROGRAM.to_string(), "714285714 30 3412\n");
}

const ASM_PROGRAM: &str = r#"
asm[] fused(a: i64, b: i64, c: i64): i64 = {
    riscv64 = {
        mul t0, $a, $b
        add $ret, t0, $c
        ret
    };
    fallback = {
        return a * b + c;
    };
};
pro put(byte: int): non = {
    var[mut] sent: bol = false;
    loop (not sent) { sent = .board_uart_try_write(byte); };
    return;
};
pro digits(value: i64): non = {
    if (value >= 10) { digits(value / 10); };
    put(value % 10 + 48);
    return;
};
pro[] main(): non = {
    var[mut] turn: i64 = 0;
    loop (turn < 3) {
        digits(fused(turn + 5, fused(turn, 10, 2), -7));
        put(32);
        turn = turn + 1;
    };
    put(10);
    digits(100 / (fused(3, 4, -12)));
    return;
};"#;

#[test]
fn both_boards_run_assembly_routines() {
    both_boards_print(|_| ASM_PROGRAM.to_string(), "3 65 147 \n");
}

const WIDE_PROGRAM: &str = r#"
pro put(byte: int): non = {
    var[mut] sent: bol = false;
    loop (not sent) { sent = .board_uart_try_write(byte); };
    return;
};
pro digits(value: u128): non = {
    if (value >= 10) { digits(value / 10); };
    var last: int = .narrow(value % 10) || 0;
    put(last + 48);
    return;
};
pro print(value: i128): non = {
    var size: u128 = .narrow(value) || 0;
    digits(size);
    put(32);
    return;
};
pro product(last: i128): i128 = {
    if (last < 2) { return 1; };
    return last * product(last - 1);
};
pro[] main(): non = {
    var value: i128 = product(30);
    var unit: i128 = 18446744073709551616;
    print(value);
    print(value / 1000000007);
    print(unit * 1000003 + -value % (unit * 1000003));
    var top: u128 = 340282366920938463463374607431768211455;
    digits(top / 3);
    put(32);
    var most: u64 = .narrow(unit - 1) || 7;
    print(.widen(most));
    var small: i8 = .narrow(value) || 101;
    print(.widen(small));
    put(10);
    print(value * value);
    return;
};"#;

#[test]
fn both_boards_compute_with_128_bit_integers() {
    both_boards_print(
        |_| WIDE_PROGRAM.to_string(),
        "265252859812191058636308480000000 265252857955421052948361 \
         14659876087628907740659712 113427455640312821154458202477256070485 \
         18446744073709551615 101 \n",
    );
}

#[test]
fn both_boards_stop_when_a_large_frame_leaves_the_stack() {
    let program = |board: &str| {
        let cells = if board == VIRT { 9728 } else { 1000 };
        format!(
            "pro put(byte: int): non = {{
                var[mut] sent: bol = false;
                loop (not sent) {{ sent = .board_uart_try_write(byte); }};
                return;
            }};
            pro deep(level: int): int = {{
                var[mut] cells: arr[int, {cells}];
                cells[level] = level;
                if (level == 0) {{ return cells[0]; }};
                return deep(level - 1) + cells[level];
            }};
            pro[] main(): non = {{ put(65); put(10); put(deep(40)); return; }};"
        )
    };
    both_boards_print(program, "A\n");
}

#[test]
fn rv64_task_intrinsics_are_not_available_on_arm_or_hosted_targets() {
    for (board, target) in [(Some(BOARD), Some(TARGET)), (None, None)] {
        let (_temp, workspace) = fixture(
            board,
            target,
            "pro[] main(): non = { .board_user_create(1, 0, 0); return; };",
        );
        let error = check_workspace_with_config(&workspace, &config()).unwrap_err();
        assert!(
            error.diagnostics().iter().any(|d| {
                d.message
                    .contains(".board_user_create(...) requires board = \"qemu-virt-rv64\"")
            }),
            "{error:?}"
        );
    }
}

#[test]
fn rv64_floats_survive_the_timer_and_a_task() {
    // The sum is worked out again and again, while the timer interrupts it and a
    // task that never ends takes slices in between, and stays the same.
    let program = r#"
pro[] put(byte: int): non = {
    loop (not .board_uart_try_write(byte)) { };
    return;
};
fun[] sum(steps: int): flt = {
    var[mut] total: flt = 0.0;
    var[mut] place: flt = 1.0;
    var[mut] step: int = 0;
    loop (step < steps) { total = total + 1.0 / (place * place + 0.5); place = place + 1.0; step = step + 1; };
    return total;
};
pro[] main(): non = {
    var zero: int = 0;
    var ready: bol = .board_user_create(1, 2151677952, 2151682048)
        and .board_user_push(1, 111) and .board_user_seal(1);
    if (not ready) { put(69); return; };
    var first: flt = sum(20000);
    var[mut] same: bol = first > 1.0 and first < 1.3;
    var start: u32 = .board_ticks();
    var[mut] rounds: int = 0;
    loop (.board_ticks() - start < 200) {
        same = same and .board_user_run(1, 5000) == 2 and sum(20000) == first;
        rounds = rounds + 1;
    };
    if (same and rounds > 3) { put(89); } else { put(78); };
    put(10);
    put(1 / zero);
    return;
};"#;
    let (_temp, workspace) = fixture(Some(VIRT), Some(RV64), program);
    let result = checked_build(&workspace).unwrap();
    let image = result
        .artifacts
        .iter()
        .find(|entry| entry.kind == FrontendArtifactKind::FirmwareImage)
        .and_then(|entry| entry.path.as_ref())
        .unwrap();
    if let Some(output) = fol_testkit::boot(&fol_testkit::RV64_MACHINE, image, "FOL-RV-TRAP") {
        assert!(output.contains("Y\n"), "{output}");
    }
}

#[test]
fn public_browser_build_publishes_wasm_and_owned_contract() {
    let (_temp, workspace) = fixture(
        None,
        Some(BROWSER),
        r#"pro[] main(op, a, b, c: int): int = {
            if (op == 0) { assert(.browser_resize(a)); return .browser_len(); };
            if (op == 1) { assert(.browser_put(a, b)); return .browser_get(a, c); };
            return .browser_pages();
        };"#,
    );
    let result = checked_build(&workspace).unwrap();
    let output = |kind| {
        result
            .artifacts
            .iter()
            .find(|artifact| artifact.kind == kind)
            .unwrap()
            .path
            .as_ref()
            .unwrap()
    };
    let wasm = output(FrontendArtifactKind::WasmModule);
    let receipt = output(FrontendArtifactKind::WasmAbi);
    assert_eq!(wasm.file_name().unwrap(), "boot.wasm");
    assert_eq!(receipt.file_name().unwrap(), "boot.wasmabi.json");
    assert_eq!(wasm.parent(), receipt.parent());
    let module = fs::read(wasm).unwrap();
    assert!(module.starts_with(b"\0asm\x01\0\0\0"));
    let abi: fol_json::Value = fol_json::from_slice(&fs::read(receipt).unwrap()).unwrap();
    assert_eq!(abi["imports"], fol_json::json!([]));
    assert_eq!(abi["exports"]["fol_dispatch"], "(i64,i64,i64,i64)->i64");
    assert_eq!(abi["memory"]["exported"], false);
    assert_eq!(abi["memory"]["maximum_pages"], 512);
    assert!(!result
        .artifacts
        .iter()
        .any(|a| a.kind == FrontendArtifactKind::Binary));
    assert!(!workspace.install_prefix.exists());
}

#[test]
fn browser_hooks_reject_hosted_and_abi_mismatches_do_not_publish() {
    let (_temp, workspace) = fixture(
        None,
        None,
        "pro[] main(): int = { return .browser_len(); };",
    );
    let error = check_workspace_with_config(&workspace, &config()).unwrap_err();
    assert!(
        error.diagnostics().iter().any(|d| {
            d.message
                .contains("requires target = \"wasm32-unknown-unknown\"")
        }),
        "{error:?}"
    );

    let (_temp, workspace) = fixture(None, Some(BROWSER), "pro[] main(): non = { return; };");
    let error = checked_build(&workspace).unwrap_err();
    assert!(format!("{error:?}").contains("browser entry must take four int parameters"));
    assert!(!workspace.build_root.join("debug/browser").exists());
}

#[test]
fn arch_literals_and_proofs_follow_target_pointer_width() {
    let overflow_src = "fun[] value(): int = {\n\
                        var boundary: arch = 2147483648;\n\
                        return .widen(boundary);\n\
                        };\n\
                        pro[] main(): int = { return value(); };\n";
    let (_t64, ws64) = fixture(None, None, overflow_src);
    check_workspace_with_config(&ws64, &config()).expect("64-bit host accepts 2^31 in arch");

    let overflow_mcu = "fun[] value(): int = {\n\
                        var boundary: arch = 2147483648;\n\
                        return .widen(boundary);\n\
                        };\n\
                        pro[] main(): non = { var _x: int = value(); return; };\n";
    let (_t32, ws32) = fixture(Some(BOARD), Some(TARGET), overflow_mcu);
    let err32 = check_workspace_with_config(&ws32, &config()).unwrap_err();
    assert!(
        err32
            .diagnostics()
            .iter()
            .any(|d| d.message.contains("-2147483648 to 2147483647")),
        "{err32:?}"
    );

    let overflow_wasm = "fun[] value(): int = {\n\
                         var boundary: arch = 2147483648;\n\
                         return .widen(boundary);\n\
                         };\n\
                         pro[] main(op: int, a: int, b: int, c: int): int = { return value(); };\n";
    let (_twasm, wswasm) = fixture(None, Some(BROWSER), overflow_wasm);
    let err_wasm = check_workspace_with_config(&wswasm, &config()).unwrap_err();
    assert!(
        err_wasm
            .diagnostics()
            .iter()
            .any(|d| d.message.contains("-2147483648 to 2147483647")),
        "{err_wasm:?}"
    );

    let fit32_proof = "fun[] to_int(x: arch): int = { return .widen(x); };\n\
                       thm[] arch_fits_i32(x: arch): .ret(to_int(x)) and to_int(x) <= 2147483647 = prf {\n\
                           unf to_int;\n\
                           lia;\n\
                       };\n\
                       pro[] main(): non = { var v: arch = 2147483647; var _x: int = to_int(v); return; };\n";
    let (_tp32, wsp32) = fixture(Some(BOARD), Some(TARGET), fit32_proof);
    check_workspace_with_config(&wsp32, &config()).expect("32-bit target proves arch <= i32::MAX");
    assert!(
        wsp32
            .build_root
            .join("proof")
            .read_dir()
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().ends_with("-p32.verdicts")),
        "32-bit proof cache should be isolated from 64-bit cache files"
    );

    let fit32_proof_host = "fun[] to_int(x: arch): int = { return .widen(x); };\n\
                            thm[] arch_fits_i32(x: arch): .ret(to_int(x)) and to_int(x) <= 2147483647 = prf {\n\
                                unf to_int;\n\
                                lia;\n\
                            };\n\
                            pro[] main(): int = { var v: arch = 2147483647; return to_int(v); };\n";
    let (_tp64, wsp64) = fixture(None, None, fit32_proof_host);
    let err_p64 = check_workspace_with_config(&wsp64, &config()).unwrap_err();
    assert!(
        err_p64
            .diagnostics()
            .iter()
            .any(|d| d.code.as_str() == "V1004"),
        "{err_p64:?}"
    );
}
