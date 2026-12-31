//! M9's platform lane: what a shared library says about itself, and how a
//! consumer finds it at runtime.
//!
//! A static archive has no identity of its own -- it is dissolved into whoever
//! links it. A shared library does, and getting that identity wrong is not
//! visible in any test that only checks the program's output: the consumer
//! runs fine on the machine that built it and fails everywhere else.
//!
//! The specific failure this lane exists for: with no `SONAME`, GNU ld records
//! whatever spelling the consumer linked through. Link by absolute path -- as
//! any build system resolving a full path does -- and the consumer's `NEEDED`
//! entry becomes a build-machine path that will not exist on the target.
//!
//! It also holds M9's rule that runtime lookup must not be bought with a
//! hidden default rpath, and the concurrent-build/cache-isolation check.

use fol_testkit::skip;
use fol_testkit::{c_compiler, copy_tree as copy_dir, strip_ansi};
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn store_root() -> PathBuf {
    repo_root().join("lang/library")
}

/// The first tool in `names` that runs, if any.
fn tool(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find(|name| {
            Command::new(name)
                .arg("--version")
                .output()
                .is_ok_and(|out| out.status.success())
        })
        .map(|name| (*name).to_string())
}

/// Build the scalar export example as a shared library and return its prefix.
fn build_shared(fixture: &Path, name: &str) -> PathBuf {
    let root = fixture.join(name);
    copy_dir(&repo_root().join("examples/v4_c_export_scalar"), &root);

    let build = root.join("build.fol");
    let text = std::fs::read_to_string(&build).expect("build.fol should be readable");
    std::fs::write(&build, text.replace("add_static_lib", "add_shared_lib"))
        .expect("build.fol should be writable");

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    assert!(
        output.status.success(),
        "the shared slice failed to build:\n{}",
        strip_ansi(&format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    );

    let prefix = root.join(".fol/install");
    let library = prefix.join("lib/libv4_c_export_scalar.so");
    assert!(
        library.is_file(),
        "the shared library did not install at {}",
        library.display()
    );
    prefix
}

/// `readelf -d` on one file, as text.
fn dynamic_section(readelf: &str, file: &Path) -> String {
    let output = Command::new(readelf)
        .arg("-d")
        .arg(file)
        .output()
        .expect("readelf should run");
    assert!(
        output.status.success(),
        "readelf failed on {}",
        file.display()
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// An installed shared library names itself.
#[test]
fn the_installed_shared_library_records_its_own_soname() {
    let Some(readelf) = tool(&["readelf", "llvm-readelf"]) else {
        skip("no readelf; cannot inspect the dynamic section");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-platform-soname");
    let prefix = build_shared(fixture.path(), "slice");
    let library = prefix.join("lib/libv4_c_export_scalar.so");

    let dynamic = dynamic_section(&readelf, &library);
    assert!(
        dynamic.contains("SONAME"),
        "the installed shared library carries no SONAME:\n{dynamic}"
    );
    // The SONAME must be a name of the *installed* file. The build-tree file is
    // named after the build slice, so a SONAME copied from there would be
    // wrong in exactly the way that is hard to notice.
    assert!(
        dynamic.contains("[libv4_c_export_scalar.so.1]"),
        "the SONAME is not the installed file name:\n{dynamic}"
    );
}

/// The reason the SONAME is there: a consumer that links through a full path
/// must still record the library's name, not that path.
#[test]
fn a_consumer_linked_by_absolute_path_records_the_soname() {
    let (Some(cc), Some(readelf)) = (c_compiler(), tool(&["readelf", "llvm-readelf"])) else {
        skip("no C compiler or no readelf; cannot link a consumer");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-platform-consumer");
    let prefix = build_shared(fixture.path(), "slice");
    let library = prefix.join("lib/libv4_c_export_scalar.so");

    let source = fixture.path().join("consumer.c");
    std::fs::write(
        &source,
        b"#include <stdio.h>\n#include \"v4_c_export_scalar.h\"\n\
          int main(void) { int32_t out; fol_slice_add_i32(2, 3, &out); \
          printf(\"%d\\n\", out); return 0; }\n",
    )
    .expect("the consumer should be writable");

    let program = fixture.path().join("consumer");
    let compile = Command::new(&cc)
        .arg("-std=c11")
        .arg("-I")
        .arg(prefix.join("include"))
        .arg(&source)
        // Deliberately the full path rather than -L/-l.
        .arg(&library)
        .arg("-o")
        .arg(&program)
        .output()
        .expect("the compiler should run");
    assert!(
        compile.status.success(),
        "the consumer failed to link:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let dynamic = dynamic_section(&readelf, &program);
    let needed: Vec<&str> = dynamic
        .lines()
        .filter(|line| line.contains("(NEEDED)") && line.contains("v4_c_export_scalar"))
        .collect();
    assert_eq!(
        needed.len(),
        1,
        "expected exactly one NEEDED entry for the library:\n{dynamic}"
    );
    assert!(
        needed[0].contains("[libv4_c_export_scalar.so.1]"),
        "the consumer recorded a path instead of the SONAME: {}",
        needed[0].trim()
    );
    assert!(
        !needed[0].contains('/'),
        "the consumer baked a build-machine path into its NEEDED entry: {}",
        needed[0].trim()
    );

    // And it resolves through the ordinary mechanism, with no rpath helping.
    let run = Command::new(&program)
        .env("LD_LIBRARY_PATH", prefix.join("lib"))
        .output()
        .expect("the consumer should run");
    assert!(
        run.status.success(),
        "the consumer did not run:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "5");
}

/// The dynamic export set of a shared build is exactly the allowlist.
///
/// `the_built_symbol_set_matches_the_allowlist_exactly` proves this for the
/// static archive. A shared library is the one that actually exports at
/// runtime, and its export set is decided by a different mechanism, so it
/// needs its own evidence.
#[test]
fn the_shared_library_exports_exactly_the_allowlist() {
    let Some(nm) = tool(&["nm", "llvm-nm"]) else {
        skip("no nm; cannot read the export table");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-platform-exports");
    let prefix = build_shared(fixture.path(), "slice");

    let mut declared: Vec<String> =
        std::fs::read_to_string(prefix.join("share/fol/abi/v4_c_export_scalar.symbols"))
            .expect("the allowlist should install")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
    declared.sort();
    assert!(!declared.is_empty(), "the allowlist is empty");

    let output = Command::new(&nm)
        .args(["-D", "--defined-only"])
        .arg(prefix.join("lib/libv4_c_export_scalar.so"))
        .output()
        .expect("nm should run");
    assert!(output.status.success(), "nm failed on the shared library");

    let mut found: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().nth(2))
        .filter(|name| name.starts_with("fol_slice_"))
        .map(str::to_string)
        .collect();
    found.sort();
    found.dedup();

    assert_eq!(
        found, declared,
        "the shared library's dynamic exports differ from the declared allowlist"
    );
}

/// Two builds running at once in separate trees must not share cache state.
///
/// FOL caches by content fingerprint, so a cache keyed too coarsely would let
/// one build serve the other's artifact. Both trees are built from the same
/// source at the same time and each must produce its own complete prefix.
#[test]
fn concurrent_builds_do_not_share_cache_state() {
    let fixture = fol_testkit::TempFixture::new("v4-platform-concurrent");
    let root = fixture.path().to_path_buf();

    let handles: Vec<_> = ["first", "second"]
        .into_iter()
        .map(|name| {
            let root = root.clone();
            std::thread::spawn(move || build_shared(&root, name))
        })
        .collect();

    let prefixes: Vec<PathBuf> = handles
        .into_iter()
        .map(|handle| handle.join().expect("a concurrent build panicked"))
        .collect();

    for prefix in &prefixes {
        for relative in [
            "lib/libv4_c_export_scalar.so",
            "include/v4_c_export_scalar.h",
            "share/fol/abi/v4_c_export_scalar.folabi.json",
            "share/fol/abi/v4_c_export_scalar.symbols",
        ] {
            assert!(
                prefix.join(relative).is_file(),
                "{} is missing from {}",
                relative,
                prefix.display()
            );
        }
    }

    // Same source, so the declared surface must agree; a cache that leaked
    // between the two would more likely show up as a missing file above, but
    // a disagreeing manifest is the other way it could go wrong.
    let manifest = |prefix: &PathBuf| {
        std::fs::read_to_string(prefix.join("share/fol/abi/v4_c_export_scalar.folabi.json"))
            .expect("the manifest should install")
    };
    assert_eq!(
        manifest(&prefixes[0]),
        manifest(&prefixes[1]),
        "concurrent builds of the same source disagree on the ABI manifest"
    );
}

/// Build any checked-in export example as a *shared* library and return its
/// prefix, without editing the checked-in `build.fol`.
fn build_example_shared(fixture: &Path, example: &str) -> PathBuf {
    let root = fixture.join(example);
    copy_dir(&repo_root().join("examples").join(example), &root);

    let build = root.join("build.fol");
    let text = std::fs::read_to_string(&build).expect("build.fol should be readable");
    std::fs::write(&build, text.replace("add_static_lib", "add_shared_lib"))
        .expect("build.fol should be writable");

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    assert!(
        output.status.success(),
        "{example} failed to build as a shared library:\n{}",
        strip_ansi(&format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    );
    root.join(".fol/install")
}

/// Compile an example's own checked-in C consumer against a shared prefix and
/// run it, resolving the library through `LD_LIBRARY_PATH` rather than an
/// rpath.
fn run_shared_consumer(cc: &str, prefix: &Path, example: &str, library_stem: &str) -> String {
    let consumer = repo_root()
        .join("examples")
        .join(example)
        .join("consumer.c");
    let binary = prefix.join("consumer_binary");
    let lib_dir = prefix.join("lib");

    let link = Command::new(cc)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(prefix.join("include"))
        .arg(&consumer)
        .arg("-L")
        .arg(&lib_dir)
        .arg(format!("-l{library_stem}"))
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        link.status.success(),
        "{example}'s consumer failed to link against the shared form:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );

    let run = Command::new(&binary)
        .env("LD_LIBRARY_PATH", &lib_dir)
        .output()
        .expect("the consumer should run");
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    assert!(
        run.status.success(),
        "{example}'s consumer failed at runtime (exit {:?}):\n{stdout}",
        run.status.code()
    );
    stdout
}

/// A record crosses the same way through a shared library as a static one.
///
/// The static form is covered by `v4_c_export`. Layout is decided by the same
/// generated header either way, but the *link* is not: a shared build resolves
/// through the dynamic symbol table, so a record export that is missing there
/// would pass every static test and fail here.
#[test]
fn a_record_crosses_through_a_shared_library() {
    let Some(cc) = c_compiler() else {
        skip("no C compiler; cannot link a consumer");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-platform-record");
    let prefix = build_example_shared(fixture.path(), "v4_c_record");
    let stdout = run_shared_consumer(&cc, &prefix, "v4_c_record", "v4_c_record");
    assert!(
        stdout.contains("all record checks passed"),
        "the record consumer did not pass against the shared form:\n{stdout}"
    );
}

/// Borrowed string views cross through a shared library too.
///
/// The consumer asserts the refusals as well as the accepted cases, so
/// reaching its final line means the validation still runs on this path.
#[test]
fn borrowed_text_crosses_through_a_shared_library() {
    let Some(cc) = c_compiler() else {
        skip("no C compiler; cannot link a consumer");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-platform-view");
    let prefix = build_example_shared(fixture.path(), "v4_c_string_view");
    let stdout = run_shared_consumer(&cc, &prefix, "v4_c_string_view", "v4_c_string_view");
    assert!(
        stdout.contains("all string view checks passed"),
        "the string view consumer did not pass against the shared form:\n{stdout}"
    );
}

/// An install prefix holds exactly the declared roles and nothing else.
///
/// "Nothing else" is the part worth testing. The build tree beside it is full
/// of intermediate files, and an install
/// step that copied a directory rather than the declared roles would publish
/// them. Both linkage forms are checked, because they install different library
/// roles through the same code.
#[test]
fn both_linkage_forms_install_only_their_declared_roles() {
    let fixture = fol_testkit::TempFixture::new("v4-platform-install");

    for (kind, library) in [
        ("add_static_lib", "lib/libv4_c_export_scalar.a"),
        ("add_shared_lib", "lib/libv4_c_export_scalar.so"),
    ] {
        let prefix = build_kind(fixture.path(), kind);
        let mut found = Vec::new();
        every_file(&prefix, &prefix, &mut found);
        found.sort();

        let mut expected = vec![
            library.to_string(),
            "include/v4_c_export_scalar.h".to_string(),
            "lib/pkgconfig/v4_c_export_scalar.pc".to_string(),
            "share/fol/abi/v4_c_export_scalar.folabi.json".to_string(),
            "share/fol/abi/v4_c_export_scalar.symbols".to_string(),
        ];
        if kind == "add_shared_lib" {
            expected.extend([1, 2].map(|part| {
                let version = &".1.0"[..2 * part];
                format!("lib/libv4_c_export_scalar.so{version}")
            }));
        }
        expected.sort();

        assert_eq!(
            found, expected,
            "the {kind} prefix does not hold exactly its declared roles"
        );
    }
}

/// Build the scalar example under a named artifact kind.
fn build_kind(fixture: &Path, kind: &str) -> PathBuf {
    let root = fixture.join(kind);
    copy_dir(&repo_root().join("examples/v4_c_export_scalar"), &root);
    if kind != "add_static_lib" {
        let build = root.join("build.fol");
        let text = std::fs::read_to_string(&build).expect("build.fol readable");
        std::fs::write(&build, text.replace("add_static_lib", kind)).expect("build.fol writable");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    assert!(
        output.status.success(),
        "{kind} failed to build:\n{}",
        strip_ansi(&format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    );
    root.join(".fol/install")
}

/// Every regular file under `root`, as paths relative to `base`.
fn every_file(root: &Path, base: &Path, into: &mut Vec<String>) {
    for entry in std::fs::read_dir(root).expect("readable prefix") {
        let entry = entry.expect("entry");
        let path = entry.path();
        if path.is_dir() {
            every_file(&path, base, into);
        } else {
            into.push(
                path.strip_prefix(base)
                    .expect("inside the prefix")
                    .display()
                    .to_string(),
            );
        }
    }
}

/// Build a named example under a given artifact kind, returning its prefix.
fn build_kind_named(fixture: &Path, example: &str, kind: &str) -> PathBuf {
    let root = fixture.join(example);
    copy_dir(&repo_root().join("examples").join(example), &root);
    if kind != "add_static_lib" {
        let build = root.join("build.fol");
        let text = std::fs::read_to_string(&build).expect("build.fol readable");
        std::fs::write(&build, text.replace("add_static_lib", kind)).expect("build.fol writable");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    assert!(
        output.status.success(),
        "{example} failed to build:\n{}",
        strip_ansi(&format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    );
    root.join(".fol/install")
}

/// Compile an example's checked-in consumer against a prefix and run it.
fn run_named_consumer(
    cc: &str,
    prefix: &Path,
    example: &str,
    library_stem: &str,
    shared: bool,
) -> String {
    let consumer = repo_root()
        .join("examples")
        .join(example)
        .join("consumer.c");
    let binary = prefix.join("consumer_binary");
    let lib_dir = prefix.join("lib");

    let mut command = Command::new(cc);
    command
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(prefix.join("include"))
        .arg(&consumer);
    if shared {
        command
            .arg("-L")
            .arg(&lib_dir)
            .arg(format!("-l{library_stem}"));
    } else {
        command
            .arg(lib_dir.join(format!("lib{library_stem}.a")))
            .args(["-lpthread", "-ldl", "-lm"]);
    }
    let link = command
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        link.status.success(),
        "{example}'s consumer failed to link:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );

    let run = Command::new(&binary)
        .env("LD_LIBRARY_PATH", &lib_dir)
        .output()
        .expect("the consumer should run");
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    assert!(
        run.status.success(),
        "{example}'s consumer failed (exit {:?}):\n{stdout}",
        run.status.code()
    );
    stdout
}

/// A FOL resource crosses to C as an opaque handle, and comes back.
///
/// The consumer holds an address it cannot read through -- `fol_session_t` is
/// declared and never defined -- borrows it twice without consuming it, and
/// releases it exactly once. 42 can only come from C having handed back the
/// address of the value FOL built, and 21 can only come from the box arriving
/// intact at the consuming wrapper.
#[test]
fn c_owns_a_fol_handle_and_releases_it_once() {
    let Some(cc) = c_compiler() else {
        skip("no C compiler; cannot link a consumer");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-export-handle");
    let prefix = build_kind_named(fixture.path(), "v4_c_export_handle", "add_static_lib");

    let header = std::fs::read_to_string(prefix.join("include/v4_c_export_handle.h"))
        .expect("the header should install");
    assert!(
        header.contains("typedef struct fol_session_t fol_session_t;"),
        "the domain should be an incomplete type:\n{header}"
    );
    assert!(
        !header.contains("struct fol_session_t {"),
        "an opaque handle must never be defined:\n{header}"
    );

    let stdout = run_named_consumer(
        &cc,
        &prefix,
        "v4_c_export_handle",
        "v4_c_export_handle",
        false,
    );
    assert!(
        stdout.contains("all handle checks passed"),
        "the handle consumer did not pass:\n{stdout}"
    );
}

/// A produced handle with no declared destroy is refused.
///
/// C cannot infer which routine releases what it was handed, so a producing
/// export that does not name one would hand out a resource nothing can free.
#[test]
fn a_produced_handle_without_a_destroy_is_refused() {
    let fixture = fol_testkit::TempFixture::new("v4-export-handle-nodestroy");
    let root = fixture.path().join("lib");
    copy_dir(&repo_root().join("examples/v4_c_export_handle"), &root);
    let build = root.join("build.fol");
    let text = std::fs::read_to_string(&build).expect("build.fol readable");
    std::fs::write(
        &build,
        text.replace(
            "handle = \"Session\", handle_role = \"produces\", destroy = \"fol_session_close\",",
            "handle = \"Session\", handle_role = \"produces\",",
        ),
    )
    .expect("build.fol writable");

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    assert!(!output.status.success(), "it should be refused:\n{text}");
    assert!(
        text.contains("destroy symbol for handle domain 'Session'"),
        "the refusal should name what is missing:\n{text}"
    );
}

/// C supplies a routine and FOL invokes it during the call.
///
/// The context is the load-bearing part: it is how C carries state into a
/// callback, and counting the invocations through it is what proves FOL really
/// called back rather than computing the answer some other way.
#[test]
fn c_supplies_a_callback_that_fol_invokes() {
    let Some(cc) = c_compiler() else {
        skip("no C compiler; cannot link a consumer");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-export-callback");
    let prefix = build_kind_named(fixture.path(), "v4_c_export_callback", "add_static_lib");

    let header = std::fs::read_to_string(prefix.join("include/v4_c_export_callback.h"))
        .expect("the header should install");
    // The canonical shape: the pointer's own first argument is the context,
    // and the context travels beside it as its own parameter.
    assert!(
        header.contains("int32_t (*step)(void *, int32_t, int32_t), void *step_context"),
        "the callback should declare the canonical shape:\n{header}"
    );

    let stdout = run_named_consumer(
        &cc,
        &prefix,
        "v4_c_export_callback",
        "v4_c_export_callback",
        false,
    );
    assert!(
        stdout.contains("all callback checks passed"),
        "the callback consumer did not pass:\n{stdout}"
    );
}

/// An entry crosses as a C enum carrying the tags its variants state.
///
/// The consumer is the real check: it compares the header's constants against
/// what FOL evaluates, then round-trips each variant through both directions.
/// That is the exact probe that caught the original mismatch, when FOL made a
/// variant 7 and the header declared it 1.
#[test]
fn an_entry_crosses_with_the_tags_its_variants_state() {
    let Some(cc) = c_compiler() else {
        skip("no C compiler; cannot link a consumer");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-export-entry");
    let prefix = build_kind_named(fixture.path(), "v4_c_export_entry", "add_static_lib");

    let header = std::fs::read_to_string(prefix.join("include/v4_c_export_entry.h"))
        .expect("the header should install");
    // Not 0/1/2 and not in declaration order, so a positional numbering
    // disagrees with the source on every variant.
    for (constant, tag) in [
        ("FOL_LOOKUP_MISSING", 4),
        ("FOL_LOOKUP_FOUND", 1),
        ("FOL_LOOKUP_DENIED", 9),
    ] {
        assert!(
            header.contains(&format!("{constant} = {tag},")),
            "the header should carry the declared tag for {constant}:\n{header}"
        );
    }

    let stdout = run_named_consumer(
        &cc,
        &prefix,
        "v4_c_export_entry",
        "v4_c_export_entry",
        false,
    );
    assert!(
        stdout.contains("all entry checks passed"),
        "the entry consumer did not pass:\n{stdout}"
    );
}

/// Moving a variant in the source changes nothing an ABI consumer can see.
///
/// This is the property explicit tags exist to buy, and it cannot be checked by
/// reading the tags back: it needs two builds whose manifests are compared byte
/// for byte. Changing a tag is the control — the same comparison must differ.
#[test]
fn reordering_tagged_variants_leaves_the_manifest_byte_identical() {
    let fixture = fol_testkit::TempFixture::new("v4-entry-reorder");

    let manifest_of = |name: &str, edit: &dyn Fn(&str) -> String| -> Vec<u8> {
        let root = fixture.path().join(name);
        copy_dir(&repo_root().join("examples/v4_c_export_entry"), &root);
        let source = root.join("src/lib.fol");
        let text = std::fs::read_to_string(&source).expect("lib.fol readable");
        std::fs::write(&source, edit(&text)).expect("lib.fol writable");
        let output = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build", "--package-store-root"])
            .arg(store_root())
            .current_dir(&root)
            .output()
            .expect("the build should run");
        assert!(output.status.success(), "{name} failed to build");
        std::fs::read(root.join(".fol/install/share/fol/abi/v4_c_export_entry.folabi.json"))
            .expect("the manifest should install")
    };

    let baseline = manifest_of("baseline", &|text| text.to_string());
    let reordered = manifest_of("reordered", &|text| {
        let moved = text.replace("    con[tag = 9] DENIED;\n", "");
        moved.replace(
            "    con[tag = 4] MISSING;",
            "    con[tag = 9] DENIED;\n    con[tag = 4] MISSING;",
        )
    });
    let retagged = manifest_of("retagged", &|text| {
        text.replace("con[tag = 9] DENIED;", "con[tag = 11] DENIED;")
    });

    assert_eq!(
        baseline, reordered,
        "reordering tagged variants must not change the manifest"
    );
    assert_ne!(
        baseline, retagged,
        "changing a tag must change the manifest, or the comparison proves nothing"
    );
}

/// The three ways of tagging an entry incoherently, each refused by name.
#[test]
fn incoherent_entry_tagging_is_refused() {
    let fixture = fol_testkit::TempFixture::new("v4-entry-tagging");
    for (name, edit, expected) in [
        (
            "duplicate",
            "con[tag = 4] DENIED;",
            "reuses tag 4, already given to 'MISSING'",
        ),
        (
            "out_of_range",
            "con[tag = 5000000000] DENIED;",
            "outside the 32-bit range",
        ),
        (
            "partial",
            "con DENIED;",
            "2 of 3 entry variants state a tag",
        ),
    ] {
        let root = fixture.path().join(name);
        copy_dir(&repo_root().join("examples/v4_c_export_entry"), &root);
        let source = root.join("src/lib.fol");
        let text = std::fs::read_to_string(&source).expect("lib.fol readable");
        std::fs::write(&source, text.replace("con[tag = 9] DENIED;", edit))
            .expect("lib.fol writable");

        let output = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "check", "--package-store-root"])
            .arg(store_root())
            .current_dir(&root)
            .output()
            .expect("the check should run");
        let reported = strip_ansi(&format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
        assert!(
            !output.status.success(),
            "{name} must be refused:\n{reported}"
        );
        assert!(
            reported.contains(expected),
            "{name} should be refused by name:\n{reported}"
        );
    }
}

/// FOL's belief about every scalar, checked against the C compiler's own.
///
/// The rest of the suite crosses representative values, and a boundary that
/// returns what it was given works for 42 under almost any mistake -- a wrong
/// width, a lost sign, a truncating cast. It stops working at `INT8_MIN`, at
/// `UINT64_MAX`, and at the largest float that is not infinity.
///
/// Floats are compared as bit patterns rather than values, because `-0.0 ==
/// 0.0` is true in C: an equality check cannot see a boundary that dropped a
/// sign bit. The consumer's own control run -- comparing against a flipped
/// bit -- reports 32 failures, so passing means the comparison is live.
#[test]
fn every_scalar_survives_both_edges_of_its_range() {
    let Some(cc) = c_compiler() else {
        skip("no C compiler; cannot link a consumer");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-differential");
    let prefix = build_kind_named(fixture.path(), "v4_c_differential", "add_static_lib");

    let stdout = run_named_consumer(
        &cc,
        &prefix,
        "v4_c_differential",
        "v4_c_differential",
        false,
    );
    assert!(
        stdout.contains("all differential checks passed"),
        "FOL and C disagree about a scalar at its range edge:\n{stdout}"
    );
}

/// What a rebuild reproduces across runs and paths.
///
/// Rebuilt **at the same path**, every artefact is byte-identical, so the build
/// has no clock, no randomness, and no iteration-order dependence. Built at a
/// **different path**, the ABI surface (header, manifest, symbol list) is always
/// identical, and under the direct native backend the static library archive is
/// path-independent and byte-identical as well.
#[test]
fn a_rebuild_reproduces_the_abi_surface_at_any_path() {
    let fixture = fol_testkit::TempFixture::new("v4-reproducible");
    let example = "v4_c_export_scalar";

    let digest_of = |path: &Path| -> Option<String> {
        std::fs::read(path).ok().map(|bytes| {
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for byte in &bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            format!("{hash:016x}")
        })
    };
    let artefacts = |prefix: &Path| -> Vec<Option<String>> {
        [
            format!("include/{example}.h"),
            format!("share/fol/abi/{example}.folabi.json"),
            format!("share/fol/abi/{example}.symbols"),
            format!("lib/lib{example}.a"),
        ]
        .iter()
        .map(|relative| digest_of(&prefix.join(relative)))
        .collect()
    };

    // Same path, built twice from clean.
    let root = fixture.path().join("same");
    copy_dir(&repo_root().join("examples").join(example), &root);
    let build_here = |root: &Path| {
        let _ = std::fs::remove_dir_all(root.join(".fol"));
        let output = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build", "--package-store-root"])
            .arg(store_root())
            .current_dir(root)
            .output()
            .expect("the build should run");
        assert!(output.status.success(), "{example} should build");
        root.join(".fol/install")
    };
    let first = artefacts(&build_here(&root));
    let second = artefacts(&build_here(&root));
    assert_eq!(
        first, second,
        "a clean rebuild at the same path must reproduce every artefact"
    );
    assert!(
        first.iter().all(Option::is_some),
        "every artefact should have been produced: {first:?}"
    );

    // A different path reproduces the ABI surface unconditionally, and the static
    // library bit-for-bit on direct-eligible x86_64 Linux builds.
    let elsewhere = fixture.path().join("elsewhere");
    copy_dir(&repo_root().join("examples").join(example), &elsewhere);
    let moved = artefacts(&build_here(&elsewhere));
    assert_eq!(
        first[..3],
        moved[..3],
        "the ABI surface must not depend on where the package was built"
    );
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        assert_eq!(
            first[3], moved[3],
            "direct static library archive must be reproducible across paths"
        );
    }
}

/// Where a name leads, or nothing for a real file.
fn leads_to(path: &Path) -> Option<String> {
    let target = std::fs::read_link(path).ok()?;
    Some(target.to_string_lossy().into_owned())
}

/// The version is in the file name, and the names of the loader and the linker
/// lead to it. Another version and no version replace those names.
#[test]
fn a_versioned_library_installs_under_three_names() {
    let fixture = fol_testkit::TempFixture::new("v4-platform-versions");
    let prefix = build_shared(fixture.path(), "slice");
    let library = |suffix: &str| prefix.join(format!("lib/libv4_c_export_scalar.so{suffix}"));

    assert!(library(".1.0").is_file() && leads_to(&library(".1.0")).is_none());
    let file = Some("libv4_c_export_scalar.so.1.0".to_string());
    assert_eq!(leads_to(&library(".1")), file);
    let loaded = Some("libv4_c_export_scalar.so.1".to_string());
    assert_eq!(leads_to(&library("")), loaded);

    let first = std::fs::read(library(".1.0")).unwrap();
    let root = fixture.path().join("slice");
    let version = "    lib.set_abi_version({ major = 1, minor = 0 });\n";
    let rebuild = |with: &str| {
        let build =
            std::fs::read_to_string(repo_root().join("examples/v4_c_export_scalar/build.fol"));
        let build = build.unwrap().replace("add_static_lib", "add_shared_lib");
        assert!(build.contains(version));
        std::fs::write(root.join("build.fol"), build.replace(version, with)).unwrap();
        let built = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build", "--package-store-root"])
            .arg(store_root())
            .current_dir(&root)
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&built.stderr);
        assert!(built.status.success(), "{errors}");
    };
    rebuild("    lib.set_abi_version({ major = 2, minor = 3 });\n");
    let loaded = Some("libv4_c_export_scalar.so.2".to_string());
    assert_eq!(leads_to(&library("")), loaded);
    assert!(library(".2.3").is_file());
    rebuild("");
    assert!(library("").is_file() && leads_to(&library("")).is_none());
    assert_eq!(std::fs::read(library(".1.0")).unwrap(), first);
}

/// `pkg-config` finds the library, also after its directory has moved.
#[test]
fn pkg_config_describes_the_installed_library() {
    let (Some(cc), Some(pkg_config)) = (c_compiler(), tool(&["pkg-config", "pkgconf"])) else {
        skip("no C compiler or no pkg-config");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-platform-pkg-config");
    let installed = build_shared(fixture.path(), "slice");
    let prefix = fixture.path().join("moved");
    std::fs::rename(installed, &prefix).unwrap();
    let ask = |options: &[&str]| {
        let found = Command::new(&pkg_config)
            .env("PKG_CONFIG_PATH", prefix.join("lib/pkgconfig"))
            .args(options)
            .arg("v4_c_export_scalar")
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&found.stderr);
        assert!(found.status.success(), "{errors}");
        String::from_utf8_lossy(&found.stdout).trim().to_string()
    };
    assert_eq!(ask(&["--modversion"]), "0.1.0");
    assert!(ask(&["--libs", "--static"]).contains("-lpthread"));

    let source = fixture.path().join("consumer.c");
    let text = "#include \"v4_c_export_scalar.h\"\nint main(void) { int32_t sum = 0; \
                return fol_slice_add_i32(2, 3, &sum) != FOL_STATUS_OK || sum != 5; }\n";
    std::fs::write(&source, text).unwrap();
    let program = fixture.path().join("consumer");
    let built = Command::new(cc)
        .arg(&source)
        .arg("-o")
        .arg(&program)
        .args(ask(&["--cflags", "--libs"]).split_whitespace())
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&built.stderr);
    assert!(built.status.success(), "{errors}");
    let run = Command::new(&program)
        .env("LD_LIBRARY_PATH", prefix.join("lib"))
        .status()
        .unwrap();
    assert!(run.success());
}

/// One C program uses two FOL libraries that share the types of text and lists.
#[test]
fn one_c_program_includes_two_fol_headers() {
    let Some(cc) = c_compiler() else {
        skip("no C compiler");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("v4-platform-two-headers");
    std::fs::create_dir_all(fixture.path()).unwrap();
    let module = build_example_shared(fixture.path(), "v4_c_export_module");
    let buffers = build_example_shared(fixture.path(), "v4_c_export_buffers");
    let source = fixture.path().join("consumer.c");
    let text = "#include \"v4_c_export_module.h\"\n#include \"v4_c_export_buffers.h\"\n\
                int main(void) {\n    const uint8_t bytes[] = { 1, 2, 3 };\n    uint64_t sum = 0;\n    \
                return buf_sum((fol_slice_u8_t){ bytes, 3 }, &sum) != FOL_STATUS_OK || sum != 6;\n}\n";
    std::fs::write(&source, text).unwrap();
    let program = fixture.path().join("consumer");
    let built = Command::new(cc)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
        .arg("-I")
        .arg(module.join("include"))
        .arg("-I")
        .arg(buffers.join("include"))
        .arg(&source)
        .arg(buffers.join("lib/libv4_c_export_buffers.so"))
        .arg("-o")
        .arg(&program)
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&built.stderr);
    assert!(built.status.success(), "{errors}");
    let run = Command::new(&program)
        .env("LD_LIBRARY_PATH", buffers.join("lib"))
        .status()
        .unwrap();
    assert!(run.success());
}
