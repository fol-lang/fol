//! Native provider forms: a provider built for another architecture, an archive
//! a dependency package provides, a provider declared for one target, and a
//! dependency role path that leaves its package.
//!
//! Every refusal is asserted by its link-plan code and by the provider it
//! names, and none may surface the C pipeline's own analysis text.

use std::path::Path;
use std::process::Command;

use super::{require_or_skip, run_folc, which};

const HEADER: &[u8] = b"#include <stdint.h>\nint32_t prov_triple(int32_t v);\n";
const SOURCE: &[u8] = b"#include \"prov.h\"\nint32_t prov_triple(int32_t v){ return v * 3; }\n";
const FOREIGN_SOURCE: &[u8] = b"int prov_triple(int v){ return v * 3; }\n";
const PROGRAM: &[u8] = b"use std: pkg = {\"std\"};\n\
    use prov: pkg = {\"prov\"};\n\n\
    pro[] main(): int = {\n\
    \x20   var got: int[32] = prov::prov_triple(14);\n\
    \x20   var want: int[32] = 42;\n\
    \x20   when(.eq(got, want)) {\n\
    \x20       case(true) { std::io::echo_int(7); }\n\
    \x20       * { std::io::echo_int(0); }\n\
    \x20   };\n\
    \x20   return 0;\n\
    };\n";
const BARE_PROGRAM: &[u8] = b"fun[] main(): int = {\n    return 0;\n};\n";
const PIPELINE_TEXT: &str = "native analysis failed";

/// A tool named by `variable` or found on PATH; `None` skips the lane unless
/// `FOL_H7_REQUIRED` is set.
fn tool(name: &str, variable: &str) -> Option<String> {
    let found = std::env::var(variable).ok().or_else(|| which(name));
    if found.is_none() && std::env::var_os("FOL_H7_REQUIRED").is_some() {
        panic!("FOL_H7_REQUIRED is set but `{name}` is not available");
    }
    found
}

/// The C compiler, `ar`, and probe directory every provider lane needs.
fn toolchain() -> Option<(String, String, std::path::PathBuf)> {
    let (compiler, temp) = require_or_skip()?;
    Some((compiler, tool("ar", "FOL_H7_AR")?, temp))
}

fn run_in(root: &Path, program: &str, args: &[&str]) {
    let output = Command::new(program)
        .args(args)
        .current_dir(root)
        .output()
        .unwrap_or_else(|error| panic!("{program} should run: {error}"));
    assert!(
        output.status.success(),
        "{program} {args:?} failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The import package: header, overlay, and program, under `root`.
fn write_import_package(root: &Path, program: &[u8]) {
    for directory in ["native", "src"] {
        std::fs::create_dir_all(root.join(directory)).expect("package dir");
    }
    std::fs::write(root.join("native/prov.h"), HEADER).expect("header");
    std::fs::write(root.join("src/main.fol"), program).expect("program");
}

/// A host archive at `root/<relative>` holding `prov_triple`.
fn host_archive(root: &Path, compiler: &str, ar: &str, relative: &str) {
    let directory = root.join(relative);
    let directory = directory.parent().expect("archive parent");
    std::fs::create_dir_all(directory).expect("archive dir");
    std::fs::write(directory.join("prov.h"), HEADER).expect("header");
    std::fs::write(directory.join("prov.c"), SOURCE).expect("source");
    let object = directory.join("prov.o");
    run_in(
        directory,
        compiler,
        &["-c", "-fPIC", "-o", "prov.o", "prov.c"],
    );
    run_in(
        root,
        ar,
        &["rcs", relative, object.to_str().expect("utf-8 object path")],
    );
}

/// A `build.fol` for the import package.
fn import_build(name: &str, dependency: Option<&str>, provider: &str, extra: &str) -> String {
    let dependency = dependency
        .map(|target| {
            format!(
                "    var vendor = build.add_dep({{ alias = \"cvendor\", source = \"loc\", target = \"{target}\" }});\n"
            )
        })
        .unwrap_or_default();
    format!(
        "pro[] build(): non = {{\n\
         \x20   var build = .build();\n\
         \x20   build.meta({{ name = \"{name}\", version = \"0.1.0\", description = \"provider forms\", license = \"MIT\" }});\n\
         \x20   build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n\
         {dependency}\
         \x20   var graph = build.graph();\n\
         \x20   var app = graph.add_exe({{ name = \"{name}\", root = \"src/main.fol\", fol_model = \"memo\" }});\n\
         \x20   var header = graph.file_from_root(\"native/prov.h\");\n\
         \x20   var provider = {provider};\n\
         \x20   app.add_c_import({{ alias = \"prov\", header = header, provider = provider, provider_kind = \"static\"{extra} }});\n\
         \x20   graph.install(app);\n\
         \x20   return;\n\
         }};\n"
    )
}

const OVERLAID: &str =
    ", system_headers = \"host\", default_error = \"infallible\", routines = { prov_triple = {} }";

fn with_overlay(build: String) -> String {
    build
}

/// A dependency package exporting `role` as its file `archive`.
fn vendor_package(root: &Path, role: &str) {
    std::fs::create_dir_all(root.join("src")).expect("vendor dir");
    std::fs::write(
        root.join("build.fol"),
        format!(
            "pro[] build(): non = {{\n\
             \x20   var build = .build();\n\
             \x20   build.meta({{ name = \"cvendor\", version = \"0.1.0\", description = \"C provider\", license = \"MIT\" }});\n\
             \x20   var graph = build.graph();\n\
             \x20   var archive = graph.file_from_root(\"{role}\");\n\
             \x20   build.export_file({{ name = \"archive\", file = archive }});\n\
             \x20   return;\n\
             }};\n"
        ),
    )
    .expect("vendor build.fol");
    std::fs::write(
        root.join("src/lib.fol"),
        "fun[exp] vendor_marker(): int = {\n    return 1;\n};\n",
    )
    .expect("vendor source");
}

fn bind(root: &Path, compiler: &str, temp: &Path, _provider: &str) -> (bool, String) {
    run_folc(
        root,
        compiler,
        temp,
        &[
            "tool",
            "bind",
            "c",
            "--alias",
            "prov",
            "--target",
            "x86_64-unknown-linux-gnu",
        ],
    )
}

fn assert_refused(ok: bool, output: &str, code: &str, needles: &[&str]) {
    assert!(!ok, "the provider should be refused:\n{output}");
    assert!(output.contains(code), "expected {code}:\n{output}");
    for needle in needles {
        assert!(output.contains(needle), "expected '{needle}':\n{output}");
    }
    assert!(
        !output.contains(PIPELINE_TEXT),
        "the refusal must come before the C pipeline's own analysis:\n{output}"
    );
}

/// An archive of aarch64 objects is refused for an x86_64 build, by bind and
/// by build, under F2004 and naming the provider and both architectures.
#[test]
fn a_provider_built_for_another_architecture_is_refused_by_name() {
    let Some(((compiler, ar, temp), clang)) =
        toolchain().and_then(|tools| Some((tools, tool("clang", "FOL_H7_CLANG")?)))
    else {
        fol_testkit::skip("no C toolchain for the wrong-architecture lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_provider_arch");
    let root = fixture.path().join("v4_provider_arch");
    write_import_package(&root, PROGRAM);
    std::fs::write(root.join("native/prov_arm.c"), FOREIGN_SOURCE).expect("foreign source");
    run_in(
        &root,
        &clang,
        &[
            "--target=aarch64-linux-gnu",
            "-c",
            "-o",
            "native/prov.o",
            "native/prov_arm.c",
        ],
    );
    run_in(&root, &ar, &["rcs", "native/libprov.a", "native/prov.o"]);
    let provider = "graph.file_from_root(\"native/libprov.a\")";
    std::fs::write(
        root.join("build.fol"),
        with_overlay(import_build("v4_provider_arch", None, provider, OVERLAID)),
    )
    .expect("build.fol");

    let (ok, output) = bind(&root, &compiler, &temp, "native/libprov.a");
    assert_refused(
        ok,
        &output,
        "F2004",
        &["native/libprov.a", "Aarch64", "X86_64"],
    );

    // Without an overlay there is no manifest, so the build reaches the same
    // check on its own.
    std::fs::write(root.join("src/main.fol"), BARE_PROGRAM).expect("program");
    std::fs::write(
        root.join("build.fol"),
        import_build("v4_provider_arch", None, provider, ""),
    )
    .expect("build.fol");
    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "build"]);
    assert_refused(ok, &output, "F2004", &["libprov.a", "Aarch64", "X86_64"]);
}

/// A dependency package provides the archive, and the root program links
/// against it and runs.
#[test]
fn a_dependency_package_provides_the_archive_a_program_links() {
    let Some((compiler, ar, temp)) = toolchain() else {
        fol_testkit::skip("no C toolchain for the dependency-provider lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_provider_dep");
    let vendor = fixture.path().join("cvendor");
    vendor_package(&vendor, "native/libprov.a");
    host_archive(&vendor, &compiler, &ar, "native/libprov.a");
    let root = fixture.path().join("v4_provider_dep");
    write_import_package(&root, PROGRAM);
    std::fs::write(
        root.join("build.fol"),
        with_overlay(import_build(
            "v4_provider_dep",
            Some("../cvendor"),
            "vendor.file(\"archive\")",
            OVERLAID,
        )),
    )
    .expect("build.fol");

    let (ok, output) = bind(&root, &compiler, &temp, "../cvendor/native/libprov.a");
    assert!(
        ok,
        "binding the dependency's archive should succeed:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(
        ok,
        "the program should link the dependency's archive:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "14 * 3 should reach FOL from the dependency's archive:\n{output}"
    );
}

/// A provider archive calls into a shared library and into archives of the link
/// plan, which call each other and the provider. A shared library that nothing
/// calls is not loaded.
#[test]
fn a_static_provider_uses_the_libraries_of_the_link_plan() {
    let Some((compiler, ar, temp)) = toolchain() else {
        fol_testkit::skip("no C toolchain for the provider link lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_provider_links");
    let root = fixture.path().join("v4_provider_links");
    write_import_package(
        &root,
        b"use prov: pkg = {\"prov\"};\n\n\
          pro[] main(): int = {\n    .echo(prov::prov_add(2));\n    return 0;\n};\n",
    );
    let native = root.join("native");
    let sources = [
        (
            "prov.h",
            "#include <stdint.h>\nint32_t prov_add(int32_t v);\n",
        ),
        (
            "prov.c",
            "#include \"prov.h\"\nint32_t helper_base(void);\nint32_t near_step(int32_t v);\n\
             int32_t prov_add(int32_t v){ return v + helper_base() + near_step(3); }\n",
        ),
        ("zero.c", "int prov_zero(void){ return 0; }\n"),
        (
            "near.c",
            "int far_step(int v);\nint near_step(int v){ return far_step(v); }\n",
        ),
        (
            "far.c",
            "int near_step(int v);\nint prov_zero(void);\n\
             int far_step(int v){ return v ? near_step(v - 1) : prov_zero(); }\n",
        ),
        ("helper.c", "int helper_base(void){ return 40; }\n"),
        ("idle.c", "int idle_base(void){ return 1; }\n"),
    ];
    for (name, text) in sources {
        std::fs::write(native.join(name), text).expect("C source");
    }
    for (archive, members) in [
        ("libprov.a", &["prov", "zero"][..]),
        ("libnear.a", &["near"]),
        ("libfar.a", &["far"]),
    ] {
        for member in members {
            let (source, object) = (format!("{member}.c"), format!("{member}.o"));
            run_in(&native, &compiler, &["-c", "-fPIC", "-o", &object, &source]);
            run_in(&native, &ar, &["rcs", archive, &object]);
        }
    }
    // The loader finds the helper by its recorded path and cannot find the idle library.
    let helper = native.join("libhelper.so");
    for (library, source, soname) in [
        (
            "libhelper.so",
            "helper.c",
            helper.to_str().expect("utf-8 path"),
        ),
        ("libidle.so", "idle.c", "libidle-absent.so"),
    ] {
        let soname = format!("-Wl,-soname,{soname}");
        run_in(
            &native,
            &compiler,
            &["-shared", "-fPIC", &soname, "-o", library, source],
        );
    }

    let import = import_build(
        "v4_provider_links",
        None,
        "graph.file_from_root(\"native/libprov.a\")",
        ", routines = { prov_add = { error = \"infallible\" } }",
    );
    let libraries: String = [
        ("near", "static"),
        ("far", "static"),
        ("idle", "dynamic"),
        ("helper", "dynamic"),
    ]
    .iter()
    .map(|(name, mode)| {
        format!(
            "    var {name} = graph.add_system_lib({{ name = \"{name}\", mode = \"{mode}\", search_path = \"{}\" }});\n    app.link({name});\n",
            native.display()
        )
    })
    .collect();
    std::fs::write(
        root.join("build.fol"),
        import.replace(
            "    graph.install(app);\n",
            &format!("{libraries}    graph.install(app);\n"),
        ),
    )
    .expect("build.fol");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the program should link and run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "42"),
        "2 + 40 should reach FOL through the provider:\n{output}"
    );
}

/// A provider declared for one target is used for that target, and selecting
/// another target reports the missing provider under F2010.
#[test]
fn a_target_specific_provider_is_used_only_for_its_target() {
    let Some((compiler, ar, temp)) = toolchain() else {
        fol_testkit::skip("no C toolchain for the target-specific lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_provider_target");
    let root = fixture.path().join("v4_provider_target");
    write_import_package(&root, PROGRAM);
    host_archive(&root, &compiler, &ar, "native/libprov.a");
    std::fs::write(
        root.join("build.fol"),
        with_overlay(import_build(
            "v4_provider_target",
            None,
            "graph.file_from_root(\"native/libprov.a\")",
            &format!("{OVERLAID}, target = \"x86_64-unknown-linux-gnu\""),
        )),
    )
    .expect("build.fol");

    let (ok, output) = bind(&root, &compiler, &temp, "native/libprov.a");
    assert!(ok, "binding the provider should succeed:\n{output}");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the provider's own target should use it:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "14 * 3 should reach FOL through the target's provider:\n{output}"
    );

    let (ok, output) = run_folc(
        &root,
        &compiler,
        &temp,
        &["code", "build", "--target", "x86_64-unknown-linux-musl"],
    );
    assert_refused(
        ok,
        &output,
        "F2010",
        &[
            "prov",
            "x86_64-unknown-linux-gnu",
            "x86_64-unknown-linux-musl",
        ],
    );
}

/// A dependency's exported role path is held inside the dependency and to the
/// declared kind: traversal, absolute paths, symlink escapes, missing files,
/// directories, and a file of the wrong kind are each refused by code.
#[test]
fn a_dependency_role_path_must_stay_inside_its_package() {
    let Some((compiler, ar, temp)) = toolchain() else {
        fol_testkit::skip("no C toolchain for the role-path lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_provider_role");
    let outside = fixture.path().join("outside");
    host_archive(fixture.path(), &compiler, &ar, "outside/libprov.a");
    let absolute = outside.join("libprov.a").display().to_string();

    let cases: [(&str, &str, &str, &[&str]); 6] = [
        (
            "traversal",
            "../outside/libprov.a",
            "F2006",
            &["../outside/libprov.a", "leaves"],
        ),
        ("absolute", &absolute, "F2006", &["absolute"]),
        (
            "symlink",
            "native/link.a",
            "F2006",
            &["native/link.a", "symlink"],
        ),
        (
            "missing",
            "native/absent.a",
            "F2006",
            &["native/absent.a", "does not exist"],
        ),
        ("directory", "native", "F2003", &["'native'", "directory"]),
        (
            "kind",
            "native/prov.o",
            "F2003",
            &["native/prov.o", "static library"],
        ),
    ];
    for (label, role, code, needles) in cases {
        let case = fixture.path().join(label);
        let vendor = case.join("cvendor");
        vendor_package(&vendor, role);
        host_archive(&vendor, &compiler, &ar, "native/libprov.a");
        std::os::unix::fs::symlink(outside.join("libprov.a"), vendor.join("native/link.a"))
            .expect("symlink");
        let root = case.join("app");
        write_import_package(&root, BARE_PROGRAM);
        std::fs::write(
            root.join("build.fol"),
            import_build("app", Some("../cvendor"), "vendor.file(\"archive\")", ""),
        )
        .expect("build.fol");

        let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "build"]);
        assert_refused(ok, &output, code, needles);
        assert!(
            output.contains("cvendor"),
            "{label}: the refusal should name the dependency:\n{output}"
        );
    }
}

const LIBRARY_EXPORT: &str = "    lib.set_abi_version({ major = 1, minor = 0 });\n    \
     lib.add_abi_export({ routine = \"triple\", symbol = \"fol_triple\" });\n";

/// The import package as a library of `kind` over `provider`, a file name in
/// `native/`.
fn write_library_package(root: &Path, kind: &str, provider: &str, provider_kind: &str) {
    write_import_package(root, BARE_PROGRAM);
    std::fs::remove_file(root.join("src/main.fol")).expect("no program");
    std::fs::write(
        root.join("src/lib.fol"),
        "use prov: pkg = {\"prov\"};\n\n\
         pro[exp] triple(v: int[32]): int[32] = {\n    return prov::prov_triple(v);\n};\n",
    )
    .expect("library source");
    let build = import_build(
        "v4_clib",
        None,
        &format!("graph.file_from_root(\"native/{provider}\")"),
        OVERLAID,
    )
    .replace(
        "var app = graph.add_exe",
        &format!("var lib = graph.{kind}"),
    )
    .replace("src/main.fol", "src/lib.fol")
    .replace("app", "lib")
    .replace(
        "provider_kind = \"static\"",
        &format!("provider_kind = \"{provider_kind}\""),
    )
    .replace(
        "    graph.install(lib);\n",
        &format!("{LIBRARY_EXPORT}    graph.install(lib);\n"),
    );
    std::fs::write(root.join("build.fol"), build).expect("build.fol");
}

/// `prov_triple` in `root/native` as an object, an archive, and a shared
/// library that the loader finds by its path.
fn every_provider(root: &Path, compiler: &str, ar: &str) {
    host_archive(root, compiler, ar, "native/libprov.a");
    let native = root.join("native");
    let shared = native.join("libprov.so");
    let soname = format!("-Wl,-soname,{}", shared.display());
    run_in(
        &native,
        compiler,
        &["-shared", "-fPIC", &soname, "-o", "libprov.so", "prov.c"],
    );
}

/// A static library carries the objects and archives it was built with and
/// leaves a shared library to the program that links it. A shared library is
/// complete either way.
#[test]
fn a_fol_library_that_calls_c_serves_a_c_program() {
    let Some((compiler, ar, temp)) = toolchain() else {
        fol_testkit::skip("no C toolchain for the library import lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_library_import");
    for kind in ["add_static_lib", "add_shared_lib"] {
        for (provider, provider_kind) in [
            ("prov.o", "object"),
            ("libprov.a", "static"),
            ("libprov.so", "shared"),
        ] {
            let case = format!("{kind} over {provider}");
            let root = fixture.path().join(format!("{kind}_{provider_kind}"));
            write_library_package(&root, kind, provider, provider_kind);
            every_provider(&root, &compiler, &ar);
            let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "build"]);
            assert!(ok, "{case} should build:\n{output}");

            std::fs::write(
                root.join("consumer.c"),
                "#include \"v4_clib.h\"\n\
                 int main(void){ int32_t out = 0; return fol_triple(14, &out) == 0 && out == 42 ? 0 : 1; }\n",
            )
            .expect("consumer");
            let library = match kind {
                "add_static_lib" => ".fol/install/lib/libv4_clib.a",
                _ => ".fol/install/lib/libv4_clib.so",
            };
            let library = root.join(library).display().to_string();
            let mut args = vec!["-I.fol/install/include", "-o", "consumer", "consumer.c"];
            args.push(&library);
            if (kind, provider_kind) == ("add_static_lib", "shared") {
                args.push("native/libprov.so");
            }
            args.extend(["-lpthread", "-ldl", "-lm"]);
            let rpath = format!("-Wl,-rpath,{}", root.join(".fol/install/lib").display());
            args.push(&rpath);
            run_in(&root, &compiler, &args);
            run_in(&root, &root.join("consumer").display().to_string(), &[]);
        }
    }
}

/// A program that links a static library also gets the shared libraries that
/// one was built with.
#[test]
fn a_program_gets_the_shared_providers_of_a_library_it_links() {
    let Some((compiler, ar, temp)) = toolchain() else {
        fol_testkit::skip("no C toolchain for the library import lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_library_providers");
    let root = fixture.path().join("v4_library_providers");
    write_library_package(&root, "add_static_lib", "libprov.so", "shared");
    every_provider(&root, &compiler, &ar);
    let native = root.join("native");
    std::fs::write(
        native.join("glue.h"),
        "#include <stdint.h>\nint32_t glue(int32_t v);\n",
    )
    .expect("glue header");
    std::fs::write(
        native.join("glue.c"),
        "#include \"glue.h\"\nint32_t fol_triple(int32_t v, int32_t *out);\n\
         int32_t glue(int32_t v){ int32_t out = 0; return fol_triple(v, &out) == 0 ? out : -1; }\n",
    )
    .expect("glue source");
    run_in(
        &native,
        &compiler,
        &["-c", "-fPIC", "-o", "glue.o", "glue.c"],
    );
    std::fs::rename(root.join("src"), root.join("lib")).expect("library root");
    std::fs::create_dir_all(root.join("app")).expect("program root");
    std::fs::write(
        root.join("app/main.fol"),
        "use glue: pkg = {\"glue\"};\n\n\
         pro[] main(): int = {\n    .echo(glue::glue(14));\n    return 0;\n};\n",
    )
    .expect("program");
    let build = root.join("build.fol");
    let text = std::fs::read_to_string(&build).expect("build.fol");
    let program = "    var app = graph.add_exe({ name = \"v4_clib\", root = \"app/main.fol\", fol_model = \"memo\" });\n\
         \x20   var glue = graph.file_from_root(\"native/glue.h\");\n\
         \x20   var object = graph.file_from_root(\"native/glue.o\");\n\
         \x20   app.add_c_import({ alias = \"glue\", header = glue, provider = object, provider_kind = \"object\", system_headers = \"host\", default_error = \"infallible\", routines = { glue = {} } });\n\
         \x20   app.link(lib);\n\
         \x20   graph.add_run(app);\n    return;\n";
    std::fs::write(
        &build,
        text.replace("src/lib.fol", "lib/lib.fol")
            .replace("    return;\n", program),
    )
    .expect("build.fol");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the program should link and run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "42"),
        "14 * 3 should come back through both libraries:\n{output}"
    );
}

/// A library has no start at which an import without routines would be called.
#[test]
fn a_library_import_must_name_its_routines() {
    let Some((compiler, ar, temp)) = toolchain() else {
        fol_testkit::skip("no C toolchain for the library import lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_library_bare");
    let root = fixture.path().join("v4_library_bare");
    write_library_package(&root, "add_static_lib", "libprov.a", "static");
    every_provider(&root, &compiler, &ar);
    std::fs::write(
        root.join("src/lib.fol"),
        "fun[exp] triple(v: int[32]): int[32] = {\n    return v;\n};\n",
    )
    .expect("library source");
    let build = root.join("build.fol");
    let text = std::fs::read_to_string(&build).expect("build.fol");
    std::fs::write(&build, text.replace(OVERLAID, "")).expect("build.fol");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "build"]);
    assert!(!ok, "an import that nothing can call must be refused");
    assert!(
        output.contains("names no routines to call; list them in its 'routines'"),
        "{output}"
    );
}
