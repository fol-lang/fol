use fol_frontend::{
    execute_workspace_build_route, load_frontend_workspace, require_discovered_root,
    FrontendArtifactKind, FrontendConfig, FrontendProfile, FrontendWorkspaceBuildRequest,
};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "fol-h7-smoke-{}-{}",
            std::process::id(),
            NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create H7 scratch root");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// glibc and musl are separate promoted platforms, so each gets its own
// link-and-run proof rather than one standing in for the other.
#[test]
fn build_fol_c_import_runs_the_locked_typed_pipeline() {
    run_locked_typed_pipeline("x86_64-unknown-linux-gnu", "FOL_H7_GCC", false);
}

#[test]
fn build_fol_c_import_runs_the_locked_typed_pipeline_on_musl() {
    run_locked_typed_pipeline("x86_64-unknown-linux-musl", "FOL_H7_MUSL_CC", false);
}

#[test]
fn musl_static_c_import_resolves_provider_libc_calls() {
    run_locked_typed_pipeline("x86_64-unknown-linux-musl", "FOL_H7_MUSL_CC", true);
}

// GCC and clang are both promoted compiler families, and LINC observes each
// differently: clang has no portable `-print-sysroot`, so it is read through
// its resource directory instead. The families are proven separately.
#[test]
fn build_fol_c_import_runs_the_locked_typed_pipeline_with_clang() {
    run_locked_typed_pipeline("x86_64-unknown-linux-gnu", "FOL_H7_CLANG", false);
}

fn run_locked_typed_pipeline(target: &str, compiler_variable: &str, libc_archive: bool) {
    assert!(
        fol_interop::is_certified_interop_target(target),
        "{target} is not a promoted interop platform"
    );
    let Some(gcc) = std::env::var_os(compiler_variable) else {
        fol_testkit::skip(&format!(
            "H7 {target} smoke requires an explicit {compiler_variable}; run `make test-interop` to require it"
        ));
        return;
    };
    let gcc = canonical_tool(gcc, compiler_variable);
    let scratch = Scratch::new();
    let package = scratch.path().join("package");
    let probe_parent = scratch.path().join("probes");
    fs::create_dir_all(package.join("src")).expect("create fixture source directory");
    fs::create_dir_all(package.join("native")).expect("create fixture native directory");
    fs::create_dir_all(&probe_parent).expect("create explicit LINC temporary parent");

    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("interop-fixtures")
        .join("h7");
    copy_fixture(&fixture, &package, "build.fol");
    copy_fixture(&fixture, &package, "src/main.fol");
    copy_fixture(&fixture, &package, "native/provider.h");
    copy_fixture(&fixture, &package, "native/provider.c");

    // Select a value per test process, while 42 stays the fixture's standalone
    // default.
    let base_value = 1_000_000 + (std::process::id() % 1_000_000) as i32;
    let expected_value = base_value + if libc_archive { 2 } else { 0 };
    let provider = package.join("native/provider.o");
    let options = if libc_archive {
        &["-DFOL_H7_REQUIRE_LIBC", "-fno-builtin-strspn"][..]
    } else {
        &[]
    };
    let output = Command::new(&gcc)
        .env_clear()
        .current_dir(&package)
        .args(["-std=gnu17", "-m64", "-fPIC", "-c"])
        .arg(format!("-DFOL_H7_VALUE={base_value}"))
        .args(options)
        .arg("native/provider.c")
        .arg("-o")
        .arg(&provider)
        .output()
        .expect("launch explicit H7 GCC provider compilation");
    assert!(
        output.status.success(),
        "GCC provider compilation failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        provider.is_file(),
        "GCC did not produce the selected object"
    );
    if libc_archive {
        let output = Command::new("ar")
            .current_dir(&package)
            .args(["crD", "native/libprovider.a", "native/provider.o"])
            .output()
            .expect("create native static provider");
        assert!(
            output.status.success(),
            "archiver rejected the native object: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let build_file = package.join("build.fol");
        let build_program = fs::read_to_string(&build_file).expect("read copied build program");
        fs::write(
            build_file,
            build_program
                .replace("native/provider.o", "native/libprovider.a")
                .replace("provider_kind = \"object\"", "provider_kind = \"static\""),
        )
        .expect("select the static provider in the copied build graph");
    }

    let build_root = scratch.path().join("build");
    let config = FrontendConfig {
        working_directory: package.clone(),
        build_root_override: Some(build_root.clone()),
        cache_root_override: Some(scratch.path().join("cache")),
        git_cache_root_override: Some(scratch.path().join("git-cache")),
        install_prefix_override: Some(scratch.path().join("install")),
        build_target_override: Some(target.to_owned()),
        build_optimize_override: Some("debug".to_owned()),
        interop_compiler_override: Some(gcc),
        interop_temporary_parent_override: Some(probe_parent),
        keep_build_dir: true,
        ..FrontendConfig::default()
    };
    let discovered = require_discovered_root(&package).expect("discover copied H7 package");
    let workspace = load_frontend_workspace(&discovered, &config).expect("load H7 package");
    let result = execute_workspace_build_route(
        &workspace,
        &config,
        &FrontendWorkspaceBuildRequest {
            requested_step: "build".to_owned(),
            profile: FrontendProfile::Debug,
            run_args: Vec::new(),
        },
    )
    .expect("build the authoritative build.fol H7 route");

    assert_eq!(result.command, "build");
    let binaries = result
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == FrontendArtifactKind::Binary)
        .collect::<Vec<_>>();
    assert_eq!(binaries.len(), 1);
    let binary = binaries[0]
        .path
        .as_ref()
        .expect("H7 build result must retain the linked binary path");

    // The program's own object calls the provider's symbol.
    let object = find_program_object(&build_root);
    let symbol = b"\0fol_h7_value\0";
    assert!(object.windows(symbol.len()).any(|window| window == symbol));

    let output = Command::new(binary)
        .current_dir(&package)
        .output()
        .expect("execute the linked H7 binary directly");
    assert!(
        output.status.success(),
        "linked H7 binary failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        output.stdout,
        format!("{expected_value}\n").into_bytes(),
        "H7 did not observe the C value"
    );
    let evidence = result
        .artifacts
        .iter()
        .find(|artifact| artifact.kind == FrontendArtifactKind::InteropEvidence)
        .expect("build result must report exact sibling evidence");
    // Revisions come from what cargo resolved rather than being duplicated here:
    // hard-coded hashes rot on every component bump.
    let locked = locked_component_revisions();
    for required_identity in [
        format!("target={target}"),
        format!("parc={}", locked.parc),
        format!("linc={}", locked.linc),
        format!("gerc={}", locked.gerc),
        "source=psource2_".to_string(),
        "evidence=lanalysis2_".to_string(),
        "generation=gprojection1_".to_string(),
        "provider=lartifact1_".to_string(),
    ] {
        assert!(
            evidence.label.contains(required_identity.as_str()),
            "interop evidence omitted {required_identity}: {}",
            evidence.label
        );
    }
}

#[test]
fn c_import_pipeline_fails_closed_at_each_owner() {
    let Some(gcc) = explicit_gcc() else {
        return;
    };
    let cases = [
        (
            "partial-source",
            "_BitInt(17) fol_h7_value(_BitInt(17) value);\n",
            "int unrelated_provider(void) { return 1; }\n",
            "PARC source",
        ),
        (
            "unresolved-provider",
            "int fol_h7_value(void);\n",
            "int unrelated_provider(void) { return 1; }\n",
            "LINC certification failed",
        ),
        (
            "generation-rejection",
            "extern _Thread_local int fol_h7_tls;\nint fol_h7_value(void);\n",
            "_Thread_local int fol_h7_tls = 42;\nint fol_h7_value(void) { return fol_h7_tls; }\n",
            "GERC generation failed",
        ),
    ];

    for (label, header, provider, expected_error) in cases {
        let (result, generated_files) = run_failing_case(&gcc, label, header, provider);
        let error = result.expect_err("negative H7 case must fail closed");
        assert!(
            error.message().contains(expected_error),
            "{label} failed at the wrong boundary: {error}"
        );
        assert_eq!(
            generated_files, 0,
            "{label} wrote generated/backend files before rejection"
        );
    }
}

fn explicit_gcc() -> Option<PathBuf> {
    match std::env::var_os("FOL_H7_GCC") {
        Some(gcc) => Some(canonical_tool(gcc, "GCC")),
        None => {
            fol_testkit::skip(
                "H7 system smoke requires an explicit FOL_H7_GCC; run `make test-interop` to require it",
            );
            None
        }
    }
}

fn run_failing_case(
    gcc: &Path,
    label: &str,
    header: &str,
    provider_source: &str,
) -> (
    fol_frontend::FrontendResult<fol_frontend::FrontendCommandResult>,
    usize,
) {
    let scratch = Scratch::new();
    let package = scratch.path().join("package");
    let probe_parent = scratch.path().join("probes");
    fs::create_dir_all(package.join("src")).expect("create negative fixture source directory");
    fs::create_dir_all(package.join("native")).expect("create negative fixture native directory");
    fs::create_dir_all(&probe_parent).expect("create negative LINC temporary parent");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("interop-fixtures")
        .join("h7");
    copy_fixture(&fixture, &package, "build.fol");
    copy_fixture(&fixture, &package, "src/main.fol");
    fs::write(package.join("native/provider.h"), header).expect("write negative header");
    fs::write(package.join("native/provider.c"), provider_source).expect("write negative provider");

    let provider = package.join("native/provider.o");
    let output = Command::new(gcc)
        .env_clear()
        .current_dir(&package)
        .args(["-std=gnu17", "-m64", "-fPIC", "-c"])
        .arg("native/provider.c")
        .arg("-o")
        .arg(&provider)
        .output()
        .unwrap_or_else(|error| panic!("launch GCC for {label}: {error}"));
    assert!(
        output.status.success(),
        "GCC setup for {label} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let build_root = scratch.path().join("build");
    let config = FrontendConfig {
        working_directory: package.clone(),
        build_root_override: Some(build_root.clone()),
        build_target_override: Some(fol_interop::CERTIFIED_INTEROP_TARGETS[0].to_owned()),
        build_optimize_override: Some("debug".to_owned()),
        interop_compiler_override: Some(gcc.to_owned()),
        interop_temporary_parent_override: Some(probe_parent),
        keep_build_dir: true,
        ..FrontendConfig::default()
    };
    let discovered = require_discovered_root(&package).expect("discover negative H7 package");
    let workspace = load_frontend_workspace(&discovered, &config).expect("load negative package");
    let result = execute_workspace_build_route(
        &workspace,
        &config,
        &FrontendWorkspaceBuildRequest {
            requested_step: "run".to_owned(),
            profile: FrontendProfile::Debug,
            run_args: Vec::new(),
        },
    );
    let generated_files = count_regular_files(&build_root);
    (result, generated_files)
}

fn count_regular_files(root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    entries
        .map(|entry| entry.expect("read generated entry").path())
        .map(|path| {
            if path.is_dir() {
                count_regular_files(&path)
            } else if path.is_file() {
                1
            } else {
                0
            }
        })
        .sum()
}

/// The bytes of the one program object a kept build directory holds.
fn find_program_object(root: &Path) -> Vec<u8> {
    let mut directories = vec![root.to_path_buf()];
    let mut objects = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory).expect("read H7 output directory") {
            let path = entry.expect("read H7 output entry").path();
            if path.is_dir() {
                directories.push(path);
            } else if path.file_name().is_some_and(|name| name == "fol_direct.o") {
                objects.push(path);
            }
        }
    }
    assert_eq!(objects.len(), 1, "{objects:?}");
    fs::read(&objects[0]).expect("read the program object")
}

fn canonical_tool(path: OsString, role: &str) -> PathBuf {
    let supplied = PathBuf::from(path);
    let canonical = fs::canonicalize(&supplied).unwrap_or_else(|error| {
        panic!(
            "could not canonicalize {role} '{}': {error}",
            supplied.display()
        )
    });
    assert!(canonical.is_file(), "{role} is not a regular file");
    canonical
}

fn copy_fixture(fixture: &Path, package: &Path, relative: &str) {
    let destination = package.join(relative);
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::copy(fixture.join(relative), &destination)
        .unwrap_or_else(|error| panic!("copy H7 fixture '{relative}': {error}"));
}

struct LockedRevisions {
    parc: String,
    linc: String,
    gerc: String,
}

/// The component revisions cargo resolved from the `rev` pins, compiled into
/// `fol-interop` by its build script.
fn locked_component_revisions() -> LockedRevisions {
    LockedRevisions {
        parc: fol_interop::LOCKED_PARC_REVISION.to_string(),
        linc: fol_interop::LOCKED_LINC_REVISION.to_string(),
        gerc: fol_interop::LOCKED_GERC_REVISION.to_string(),
    }
}
