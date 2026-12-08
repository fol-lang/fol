//! End-to-end verification of `graph.pkg_config(...)` handles and automatic ELF `DT_NEEDED` resolution.

use std::path::{Path, PathBuf};
use std::process::Command;

fn store_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lang/library")
}

fn which(program: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
        .map(|candidate| candidate.to_string_lossy().into_owned())
}

fn require_toolchain() -> Option<(String, String, PathBuf)> {
    let cc = std::env::var_os("FOL_INTEROP_GCC")
        .and_then(|value| value.to_str().map(str::to_string))
        .or_else(|| which("gcc"))
        .or_else(|| which("cc"))?;
    let pkg_config = which("pkg-config")?;
    let temp = std::env::var_os("FOL_INTEROP_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .canonicalize()
        .ok()?;
    Some((cc, pkg_config, temp))
}

fn build_shared_lib(
    cc: &str,
    dir: &Path,
    name: &str,
    source: &str,
    extra_args: &[&str],
) -> PathBuf {
    let c_path = dir.join(format!("{name}.c"));
    let so_path = dir.join(format!("lib{name}.so"));
    std::fs::write(&c_path, source).expect("write C source");
    let mut cmd = Command::new(cc);
    cmd.args([
        "-shared",
        "-fPIC",
        "-O2",
        &format!("-Wl,-soname,lib{name}.so"),
    ])
    .arg(&c_path)
    .arg("-o")
    .arg(&so_path)
    .args(extra_args);
    let output = cmd.output().expect("compile shared library");
    assert!(
        output.status.success(),
        "compiling lib{name}.so failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    so_path
}

fn run_folc(
    root: &Path,
    compiler: &str,
    temp: &Path,
    pkg_config_path: Option<&Path>,
    ld_library_path: Option<&Path>,
    args: &[&str],
) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command
        .current_dir(root)
        .env("FOL_INTEROP_GCC", compiler)
        .env("FOL_INTEROP_TEMP", temp)
        .args(args);
    if let Some(pc_dir) = pkg_config_path {
        command.env("PKG_CONFIG_PATH", pc_dir);
    }
    if let Some(lib_dir) = ld_library_path {
        let mut combined = lib_dir.as_os_str().to_os_string();
        if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
            if !existing.is_empty() {
                combined.push(":");
                combined.push(existing);
            }
        }
        command.env("LD_LIBRARY_PATH", combined);
    }
    if args.first() == Some(&"code") {
        command.arg("--package-store-root").arg(store_root());
    }
    let output = command.output().expect("folc should run");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.success(), text)
}

#[test]
fn pkg_config_resolves_header_library_and_transitive_shared_deps_automatically() {
    let Some((cc, _pkg_config, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler or pkg-config available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_pkg_config");
    let prefix = fixture.path().join("sysroot_prefix");
    let inc_dir = prefix.join("include");
    let lib_dir = prefix.join("lib");
    let pc_dir = lib_dir.join("pkgconfig");
    let root = fixture.path().join("app");
    std::fs::create_dir_all(&inc_dir).expect("inc dir");
    std::fs::create_dir_all(&pc_dir).expect("pc dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        inc_dir.join("demo_pkg.h"),
        "#include <stdint.h>\n\
         int32_t top_compute(int32_t x);\n",
    )
    .expect("demo_pkg.h");

    build_shared_lib(
        &cc,
        &lib_dir,
        "dep_inner",
        "#include <stdint.h>\n\
         int32_t dep_scale(int32_t x) { return x * 3 + 1; }\n",
        &[],
    );
    build_shared_lib(
        &cc,
        &lib_dir,
        "top_pkg",
        "#include <stdint.h>\n\
         extern int32_t dep_scale(int32_t x);\n\
         int32_t top_compute(int32_t x) { return dep_scale(x) + 10; }\n",
        &[
            &format!("-L{}", lib_dir.display()),
            "-ldep_inner",
            "-Wl,-rpath,$ORIGIN",
        ],
    );

    std::fs::write(
        pc_dir.join("demo_pkg.pc"),
        format!(
            "prefix={}\n\
             includedir=${{prefix}}/include\n\
             libdir=${{prefix}}/lib\n\
             Name: demo_pkg\n\
             Description: synthetic test package\n\
             Version: 1.0.0\n\
             Cflags: -I${{includedir}}\n\
             Libs: -L${{libdir}} -ltop_pkg\n",
            prefix.display()
        ),
    )
    .expect("demo_pkg.pc");

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"pkg_demo\", version = \"0.1.0\", description = \"pkg_config demo\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"pkg_demo\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             var demo = graph.pkg_config(\"demo_pkg\");\n\
             app.add_c_import({\n\
                 alias = \"demo\",\n\
                 header = demo.header(\"demo_pkg.h\"),\n\
                 provider = demo.library(),\n\
                 default_error = \"infallible\",\n\
                 routines = { top_compute = {} },\n\
             });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
             return;\n\
         };\n",
    )
    .expect("build.fol");

    std::fs::write(
        root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\
         use demo: pkg = {\"demo\"};\n\n\
         pro[] main(): int = {\n\
             var res: int[32] = demo::top_compute(10);\n\
             std::io::echo_str(\"pkg:\" + .int_to_str(.widen(res)));\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    // Automatic bind + automatic transitive DT_NEEDED resolution on `code run`.
    let (ok, output) = run_folc(
        &root,
        &cc,
        &temp,
        Some(&pc_dir),
        Some(&lib_dir),
        &["code", "run"],
    );
    assert!(ok, "running pkg_config app should succeed:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "pkg:41"),
        "expected 'pkg:41' from transitive shared lib:\n{output}"
    );

    let manifest_text = std::fs::read_to_string(root.join(".fol/abi/demo.folabi.json"))
        .expect("pinned manifest should be created automatically");
    assert!(
        manifest_text.contains("libdep_inner.so"),
        "manifest should pin auto-resolved transitive dependency libdep_inner.so:\n{manifest_text}"
    );

    // Frozen-ABI build succeeds against the pinned manifest without re-binding.
    let (ok, output) = run_folc(
        &root,
        &cc,
        &temp,
        Some(&pc_dir),
        Some(&lib_dir),
        &["code", "build", "--frozen-abi"],
    );
    assert!(
        ok,
        "frozen-abi build against pinned pkg_config manifest should succeed:\n{output}"
    );
}

#[test]
fn local_shared_provider_auto_resolves_transitive_dependencies() {
    let Some((cc, _pkg_config, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_local_shared_auto");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("top.h"),
        "#include <stdint.h>\n\
         int32_t top_add(int32_t x);\n",
    )
    .expect("top.h");

    build_shared_lib(
        &cc,
        &native,
        "helper_sub",
        "#include <stdint.h>\n\
         int32_t helper_double(int32_t x) { return x * 2; }\n",
        &[],
    );
    build_shared_lib(
        &cc,
        &native,
        "top_local",
        "#include <stdint.h>\n\
         extern int32_t helper_double(int32_t x);\n\
         int32_t top_add(int32_t x) { return helper_double(x) + 5; }\n",
        &[
            &format!("-L{}", native.display()),
            "-lhelper_sub",
            "-Wl,-rpath,$ORIGIN",
        ],
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"local_shared\", version = \"0.1.0\", description = \"local shared auto deps\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"local_shared\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"top\",\n\
                 header = graph.file_from_root(\"native/top.h\"),\n\
                 provider = graph.file_from_root(\"native/libtop_local.so\"),\n\
                 provider_kind = \"shared\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 routines = { top_add = {} },\n\
             });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
             return;\n\
         };\n",
    )
    .expect("build.fol");

    std::fs::write(
        root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\
         use top: pkg = {\"top\"};\n\n\
         pro[] main(): int = {\n\
             var res: int[32] = top::top_add(20);\n\
             std::io::echo_str(\"local:\" + .int_to_str(.widen(res)));\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, None, Some(&native), &["code", "run"]);
    assert!(
        ok,
        "local shared library with omitted provider_dependencies should succeed:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "local:45"),
        "expected 'local:45' from local shared library:\n{output}"
    );
}

#[test]
fn pkg_config_multi_library_package_requires_explicit_library_name() {
    let Some((cc, _pkg_config, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler or pkg-config available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_pkg_config_multi");
    let prefix = fixture.path().join("prefix");
    let inc_dir = prefix.join("include");
    let lib_dir = prefix.join("lib");
    let pc_dir = lib_dir.join("pkgconfig");
    let root = fixture.path().join("app");
    std::fs::create_dir_all(&inc_dir).expect("inc dir");
    std::fs::create_dir_all(&pc_dir).expect("pc dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        inc_dir.join("bundle.h"),
        "#include <stdint.h>\n\
         int32_t beta_val(void);\n",
    )
    .expect("bundle.h");
    build_shared_lib(
        &cc,
        &lib_dir,
        "bundle_alpha",
        "#include <stdint.h>\nint32_t alpha_val(void) { return 1; }\n",
        &[],
    );
    build_shared_lib(
        &cc,
        &lib_dir,
        "bundle_beta",
        "#include <stdint.h>\nint32_t beta_val(void) { return 77; }\n",
        &[],
    );
    std::fs::write(
        pc_dir.join("bundle_multi.pc"),
        format!(
            "prefix={}\n\
             Name: bundle_multi\n\
             Description: multi lib test\n\
             Version: 1.0.0\n\
             Cflags: -I${{prefix}}/include\n\
             Libs: -L${{prefix}}/lib -lbundle_alpha -lbundle_beta\n",
            prefix.display()
        ),
    )
    .expect("bundle_multi.pc");

    std::fs::write(
        root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\
         use b: pkg = {\"b\"};\n\n\
         pro[] main(): int = {\n\
             std::io::echo_str(\"multi:\" + .int_to_str(.widen(b::beta_val())));\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let ambiguous_build = "pro[] build(): non = {\n\
         var build = .build();\n\
         build.meta({ name = \"multi_pc\", version = \"0.1.0\", description = \"multi pc\", license = \"MIT\" });\n\
         build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
         var graph = build.graph();\n\
         var app = graph.add_exe({ name = \"multi_pc\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
         var pkg = graph.pkg_config(\"bundle_multi\");\n\
         app.add_c_import({\n\
             alias = \"b\",\n\
             header = pkg.header(\"bundle.h\"),\n\
             provider = pkg.library(),\n\
             default_error = \"infallible\",\n\
             routines = { beta_val = {} },\n\
         });\n\
         graph.install(app);\n\
         graph.add_run(app);\n\
         return;\n\
     };\n";
    std::fs::write(root.join("build.fol"), ambiguous_build).expect("ambiguous build.fol");

    let (ok, output) = run_folc(
        &root,
        &cc,
        &temp,
        Some(&pc_dir),
        Some(&lib_dir),
        &["code", "run"],
    );
    assert!(!ok, "ambiguous multi-lib pkg.library() should fail");
    assert!(
        output.contains("multiple libraries") && output.contains("library(\"name\")"),
        "expected clear multi-library diagnostic:\n{output}"
    );

    let explicit_build = ambiguous_build.replace("pkg.library()", "pkg.library(\"bundle_beta\")");
    std::fs::write(root.join("build.fol"), explicit_build).expect("explicit build.fol");

    let (ok, output) = run_folc(
        &root,
        &cc,
        &temp,
        Some(&pc_dir),
        Some(&lib_dir),
        &["code", "run"],
    );
    assert!(
        ok,
        "explicit pkg.library(\"bundle_beta\") should succeed:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "multi:77"),
        "expected 'multi:77' from selected library:\n{output}"
    );
}

#[test]
fn void_ptr_handles_and_buffers_bind_and_run_cleanly() {
    let Some((cc, _pkg_config, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_void_handles");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("pipe.h"),
        "#include <stddef.h>\n\
         #include <stdint.h>\n\
         void *pipe_ctx_new(void);\n\
         int32_t pipe_ctx_term(void *ctx);\n\
         void *pipe_open(void *ctx, int32_t tag);\n\
         int32_t pipe_close(void *sock);\n\
         int32_t pipe_send(void *sock, const void *buf, size_t len);\n\
         int32_t pipe_recv(void *sock, void *buf, size_t len);\n\
         void *pipe_alloc_bytes(size_t count, size_t *out_len);\n\
         void pipe_free_bytes(void *ptr, size_t len);\n",
    )
    .expect("pipe.h");

    build_shared_lib(
        &cc,
        &native,
        "pipe",
        "#include <stdlib.h>\n\
         #include <string.h>\n\
         #include \"pipe.h\"\n\
         typedef struct { int32_t bias; } PipeCtx;\n\
         typedef struct { PipeCtx *ctx; int32_t tag; uint8_t data[32]; size_t len; } PipeSock;\n\
         void *pipe_ctx_new(void) {\n\
             PipeCtx *c = (PipeCtx *)calloc(1, sizeof(PipeCtx));\n\
             c->bias = 3;\n\
             return c;\n\
         }\n\
         int32_t pipe_ctx_term(void *ctx) { free(ctx); return 0; }\n\
         void *pipe_open(void *ctx, int32_t tag) {\n\
             PipeSock *s = (PipeSock *)calloc(1, sizeof(PipeSock));\n\
             s->ctx = (PipeCtx *)ctx;\n\
             s->tag = tag;\n\
             return s;\n\
         }\n\
         int32_t pipe_close(void *sock) { free(sock); return 0; }\n\
         int32_t pipe_send(void *sock, const void *buf, size_t len) {\n\
             PipeSock *s = (PipeSock *)sock;\n\
             size_t n = len < 32 ? len : 32;\n\
             memcpy(s->data, buf, n);\n\
             for (size_t i = 0; i < n; ++i) s->data[i] = (uint8_t)(s->data[i] + s->ctx->bias + s->tag);\n\
             s->len = n;\n\
             return (int32_t)n;\n\
         }\n\
         int32_t pipe_recv(void *sock, void *buf, size_t len) {\n\
             PipeSock *s = (PipeSock *)sock;\n\
             size_t n = s->len < len ? s->len : len;\n\
             memcpy(buf, s->data, n);\n\
             return (int32_t)n;\n\
         }\n\
         void *pipe_alloc_bytes(size_t count, size_t *out_len) {\n\
             uint8_t *p = (uint8_t *)malloc(count);\n\
             for (size_t i = 0; i < count; ++i) p[i] = (uint8_t)(i + 10);\n\
             *out_len = count;\n\
             return p;\n\
         }\n\
         void pipe_free_bytes(void *ptr, size_t len) { (void)len; free(ptr); }\n",
        &[],
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"void_pipe\", version = \"0.1.0\", description = \"void ptr handles\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"void_pipe\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"pipe\",\n\
                 header = graph.file_from_root(\"native/pipe.h\"),\n\
                 provider = graph.file_from_root(\"native/libpipe.so\"),\n\
                 provider_kind = \"shared\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = {\n\
                     PipeCtx = { destroy = \"pipe_ctx_term\" },\n\
                     PipeSock = { destroy = \"pipe_close\" },\n\
                 },\n\
                 buffers = {\n\
                     OwnedBytes = { destroy = \"pipe_free_bytes\" },\n\
                 },\n\
                 routines = {\n\
                     pipe_ctx_new = { handle = \"PipeCtx\", handle_role = \"produces\" },\n\
                     pipe_ctx_term = { handle = \"PipeCtx\", handle_role = \"consumes\" },\n\
                     pipe_open = {\n\
                         handle = \"PipeSock\",\n\
                         handle_role = \"produces\",\n\
                         handle_borrows = { ctx = \"PipeCtx\" },\n\
                     },\n\
                     pipe_close = { handle = \"PipeSock\", handle_role = \"consumes\" },\n\
                     pipe_send = {\n\
                         handle = \"PipeSock\",\n\
                         handle_role = \"borrows\",\n\
                         buffer = \"buf\",\n\
                         buffer_length = \"len\",\n\
                         reads = { \"buf\" },\n\
                     },\n\
                     pipe_recv = {\n\
                         handle = \"PipeSock\",\n\
                         handle_role = \"borrows\",\n\
                         buffer = \"buf\",\n\
                         buffer_length = \"len\",\n\
                         writes = { \"buf\" },\n\
                     },\n\
                     pipe_alloc_bytes = {\n\
                         buffer_domain = \"OwnedBytes\",\n\
                         buffer_role = \"produces\",\n\
                         buffer_length = \"out_len\",\n\
                     },\n\
                     pipe_free_bytes = {\n\
                         buffer_domain = \"OwnedBytes\",\n\
                         buffer_role = \"consumes\",\n\
                         buffer_length = \"len\",\n\
                     },\n\
                 },\n\
             });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
             return;\n\
         };\n",
    )
    .expect("build.fol");

    std::fs::write(
        root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\
         use pipe: pkg = {\"pipe\"};\n\n\
         pro[] main(): int = {\n\
             var ctx: pipe::PipeCtx = pipe::pipe_ctx_new();\n\
             var sock: pipe::PipeSock = pipe::pipe_open([bor]ctx, 2);\n\
             var out_buf: vec[u8] = {10, 20, 30};\n\
             var sent: int[32] = pipe::pipe_send([bor]sock, [bor]out_buf);\n\
             var in_buf: vec[u8] = {0, 0, 0, 0};\n\
             var got: int[32] = pipe::pipe_recv([bor]sock, [mut, bor]in_buf);\n\
             var owned: vec[u8] = pipe::pipe_alloc_bytes(3);\n\
             var s0: int = .widen(in_buf[0]);\n\
             var s1: int = .widen(in_buf[1]);\n\
             var o2: int = .widen(owned[2]);\n\
             std::io::echo_str(\n\
                 \"void:\" + .int_to_str(.widen(sent)) + \":\" + .int_to_str(.widen(got))\n\
                 + \":\" + .int_to_str(s0) + \":\" + .int_to_str(s1) + \":\" + .int_to_str(o2)\n\
             );\n\
             var _c1: int[32] = pipe::pipe_close([mov]sock);\n\
             var _c2: int[32] = pipe::pipe_ctx_term([mov]ctx);\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, None, Some(&native), &["code", "run"]);
    assert!(ok, "void* handle & buffer app should succeed:\n{output}");
    assert!(
        output
            .lines()
            .any(|line| line.trim() == "void:3:3:15:25:12"),
        "expected 'void:3:3:15:25:12':\n{output}"
    );
}

#[test]
fn pkg_config_binds_libm_directly_via_gnu_ld_script_unwrapping() {
    let Some((cc, _pkg_config, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_pkg_config_libm");
    let root = fixture.path().join("math_direct");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"math_direct\", version = \"0.1.0\", description = \"direct libm\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"math_direct\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             var m = graph.pkg_config(\"m\");\n\
             app.add_c_import({\n\
                 alias = \"m\",\n\
                 header = m.header(\"math.h\"),\n\
                 provider = m.library(),\n\
                 default_error = \"infallible\",\n\
                 routines = {\n\
                     hypot = {},\n\
                 },\n\
             });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
             return;\n\
         };\n",
    )
    .expect("build.fol");

    std::fs::write(
        root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\
         use m: pkg = {\"m\"};\n\n\
         pro[] main(): int = {\n\
             var h: f64 = m::hypot(3.0, 4.0);\n\
             when(.eq(h, 5.0)) {\n\
                 case(true) { std::io::echo_str(\"libm:5\"); }\n\
                 * { std::io::echo_str(\"libm:bad\"); }\n\
             };\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, None, None, &["code", "run"]);
    assert!(
        ok,
        "direct libm pkg_config import should succeed:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "libm:5"),
        "expected 'libm:5' from direct host libm:\n{output}"
    );
}

#[test]
fn pkg_config_binds_real_system_libzmq_directly_when_available() {
    let Some((cc, pkg_config, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler or pkg-config available");
        return;
    };
    let has_zmq = Command::new(&pkg_config)
        .args(["--exists", "libzmq"])
        .status()
        .is_ok_and(|s| s.success());
    if !has_zmq {
        fol_testkit::skip("libzmq not found in pkg-config search path");
        return;
    }
    let lib_dir_out = Command::new(&pkg_config)
        .args(["--variable=libdir", "libzmq"])
        .output()
        .expect("pkg-config libdir");
    let lib_dir = PathBuf::from(String::from_utf8_lossy(&lib_dir_out.stdout).trim());

    let fixture = fol_testkit::TempFixture::new("fol_v4_c_pkg_config_libzmq");
    let root = fixture.path().join("zmq_direct");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"zmq_direct\", version = \"0.1.0\", description = \"direct libzmq\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"zmq_direct\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             var zmq = graph.pkg_config(\"libzmq\");\n\
             app.add_c_import({\n\
                 alias = \"zmq\",\n\
                 header = zmq.header(\"zmq.h\"),\n\
                 provider = zmq.library(),\n\
                 default_error = \"infallible\",\n\
                 handles = {\n\
                     ZmqCtx = { destroy = \"zmq_ctx_term\" },\n\
                     ZmqSocket = { destroy = \"zmq_close\" },\n\
                 },\n\
                 routines = {\n\
                     zmq_ctx_new = { handle = \"ZmqCtx\", handle_role = \"produces\" },\n\
                     zmq_ctx_term = { handle = \"ZmqCtx\", handle_role = \"consumes\" },\n\
                     zmq_socket = {\n\
                         handle = \"ZmqSocket\",\n\
                         handle_role = \"produces\",\n\
                         handle_borrows = { arg0 = \"ZmqCtx\" },\n\
                     },\n\
                     zmq_close = { handle = \"ZmqSocket\", handle_role = \"consumes\" },\n\
                     zmq_bind = {\n\
                         handle = \"ZmqSocket\",\n\
                         handle_role = \"borrows\",\n\
                         string = { \"addr_\" },\n\
                     },\n\
                     zmq_connect = {\n\
                         handle = \"ZmqSocket\",\n\
                         handle_role = \"borrows\",\n\
                         string = { \"addr_\" },\n\
                     },\n\
                     zmq_setsockopt = {\n\
                         handle = \"ZmqSocket\",\n\
                         handle_role = \"borrows\",\n\
                         buffer = \"optval_\",\n\
                         buffer_length = \"optvallen_\",\n\
                         reads = { \"optval_\" },\n\
                     },\n\
                     zmq_send = {\n\
                         handle = \"ZmqSocket\",\n\
                         handle_role = \"borrows\",\n\
                         buffer = \"buf_\",\n\
                         buffer_length = \"len_\",\n\
                         reads = { \"buf_\" },\n\
                     },\n\
                     zmq_recv = {\n\
                         handle = \"ZmqSocket\",\n\
                         handle_role = \"borrows\",\n\
                         buffer = \"buf_\",\n\
                         buffer_length = \"len_\",\n\
                         writes = { \"buf_\" },\n\
                     },\n\
                     zmq_errno = {},\n\
                     zmq_strerror = { string_result = true },\n\
                 },\n\
             });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
             return;\n\
         };\n",
    )
    .expect("build.fol");

    std::fs::write(
        root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\
         use zmq: pkg = {\"zmq\"};\n\n\
         pro[] main(): int = {\n\
             var ctx: zmq::ZmqCtx = zmq::zmq_ctx_new();\n\
             var pub_sock: zmq::ZmqSocket = zmq::zmq_socket([bor]ctx, 1);\n\
             var sub_sock: zmq::ZmqSocket = zmq::zmq_socket([bor]ctx, 2);\n\
             var addr: str = \"inproc://fol_direct_zmq\";\n\
             var _b: int[32] = zmq::zmq_bind([bor]pub_sock, [bor]addr);\n\
             var _c: int[32] = zmq::zmq_connect([bor]sub_sock, [bor]addr);\n\
             var prefix: vec[u8] = {107};\n\
             var _s: int[32] = zmq::zmq_setsockopt([bor]sub_sock, 6, [bor]prefix);\n\
             var payload: vec[u8] = {107, 105, 101, 118, 105, 116};\n\
             var sent: int[32] = zmq::zmq_send([bor]pub_sock, [bor]payload, 0);\n\
             var recv_buf: vec[u8] = {0, 0, 0, 0, 0, 0, 0, 0};\n\
             var got: int[32] = zmq::zmq_recv([bor]sub_sock, [mut, bor]recv_buf, 0);\n\
             var first: int = .widen(recv_buf[0]);\n\
             var last: int = .widen(recv_buf[5]);\n\
             std::io::echo_str(\n\
                 \"zmq:\" + .int_to_str(.widen(sent)) + \":\" + .int_to_str(.widen(got))\n\
                 + \":\" + .int_to_str(first) + \":\" + .int_to_str(last)\n\
             );\n\
             var _cl1: int[32] = zmq::zmq_close([mov]sub_sock);\n\
             var _cl2: int[32] = zmq::zmq_close([mov]pub_sock);\n\
             var _tm: int[32] = zmq::zmq_ctx_term([mov]ctx);\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, None, Some(&lib_dir), &["code", "run"]);
    assert!(
        ok,
        "direct libzmq PUB->SUB pkg_config import should succeed:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "zmq:6:6:107:116"),
        "expected 'zmq:6:6:107:116' from direct system libzmq PUB->SUB:\n{output}"
    );
}
