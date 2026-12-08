//! End-to-end verification of multiple `add_c_import` attachments on a single artifact.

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
    let ar = which("ar")?;
    let temp = std::env::var_os("FOL_INTEROP_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .canonicalize()
        .ok()?;
    Some((cc, ar, temp))
}

fn build_static_lib(cc: &str, ar: &str, dir: &Path, name: &str, source: &str) {
    let c_path = dir.join(format!("{name}.c"));
    let o_path = dir.join(format!("{name}.o"));
    let a_path = dir.join(format!("lib{name}.a"));
    std::fs::write(&c_path, source).expect("write C source");
    let status = Command::new(cc)
        .args(["-c", "-O2", "-fPIC"])
        .arg(&c_path)
        .arg("-o")
        .arg(&o_path)
        .status()
        .expect("compile C source");
    assert!(status.success(), "compiling {name}.c failed");
    let status = Command::new(ar)
        .args(["rcs"])
        .arg(&a_path)
        .arg(&o_path)
        .status()
        .expect("archive C object");
    assert!(status.success(), "archiving lib{name}.a failed");
}

fn run_folc(root: &Path, compiler: &str, temp: &Path, args: &[&str]) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command
        .current_dir(root)
        .env("FOL_INTEROP_GCC", compiler)
        .env("FOL_INTEROP_TEMP", temp)
        .args(args);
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
fn single_executable_imports_two_independent_c_libraries() {
    let Some((cc, ar, temp)) = require_toolchain() else {
        fol_testkit::skip("no C toolchain available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_multi_import");
    let root = fixture.path().join("multi_app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("alpha.h"),
        "#include <stdint.h>\n\
         typedef struct AlphaCtx AlphaCtx;\n\
         typedef struct AlphaPair { int32_t a; int32_t b; } AlphaPair;\n\
         AlphaCtx *alpha_open(int32_t seed);\n\
         void alpha_close(AlphaCtx *ctx);\n\
         int32_t alpha_step(AlphaCtx *ctx, const AlphaPair *pair);\n",
    )
    .expect("alpha.h");
    build_static_lib(
        &cc,
        &ar,
        &native,
        "alpha",
        "#include <stdlib.h>\n\
         #include \"alpha.h\"\n\
         struct AlphaCtx { int32_t acc; };\n\
         AlphaCtx *alpha_open(int32_t seed) {\n\
             AlphaCtx *c = (AlphaCtx *)malloc(sizeof(AlphaCtx));\n\
             c->acc = seed;\n\
             return c;\n\
         }\n\
         void alpha_close(AlphaCtx *ctx) { free(ctx); }\n\
         int32_t alpha_step(AlphaCtx *ctx, const AlphaPair *pair) {\n\
             ctx->acc += pair->a * pair->b;\n\
             return ctx->acc;\n\
         }\n",
    );

    std::fs::write(
        native.join("beta.h"),
        "#include <stddef.h>\n\
         #include <stdint.h>\n\
         typedef struct BetaCtx BetaCtx;\n\
         BetaCtx *beta_new(const char *tag);\n\
         void beta_free(BetaCtx *ctx);\n\
         const char *beta_tag(const BetaCtx *ctx);\n\
         uint8_t *beta_emit(BetaCtx *ctx, int32_t count, size_t *out_len);\n\
         void beta_release_buf(uint8_t *ptr, size_t len);\n",
    )
    .expect("beta.h");
    build_static_lib(
        &cc,
        &ar,
        &native,
        "beta",
        "#include <stdlib.h>\n\
         #include <string.h>\n\
         #include \"beta.h\"\n\
         struct BetaCtx { char tag[32]; };\n\
         BetaCtx *beta_new(const char *tag) {\n\
             BetaCtx *b = (BetaCtx *)calloc(1, sizeof(BetaCtx));\n\
             strncpy(b->tag, tag, 31);\n\
             return b;\n\
         }\n\
         void beta_free(BetaCtx *ctx) { free(ctx); }\n\
         const char *beta_tag(const BetaCtx *ctx) { return ctx->tag; }\n\
         uint8_t *beta_emit(BetaCtx *ctx, int32_t count, size_t *out_len) {\n\
             (void)ctx;\n\
             uint8_t *buf = (uint8_t *)malloc((size_t)count);\n\
             for (int32_t i = 0; i < count; ++i) buf[i] = (uint8_t)(i + 1);\n\
             *out_len = (size_t)count;\n\
             return buf;\n\
         }\n\
         void beta_release_buf(uint8_t *ptr, size_t len) { (void)len; free(ptr); }\n",
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"multi_app\", version = \"0.1.0\", description = \"multi import\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"multi_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"alpha\",\n\
                 header = graph.file_from_root(\"native/alpha.h\"),\n\
                 provider = graph.file_from_root(\"native/libalpha.a\"),\n\
                 provider_kind = \"static\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = { AlphaCtx = { destroy = \"alpha_close\" } },\n\
                 routines = {\n\
                     alpha_open = { handle = \"AlphaCtx\", handle_role = \"produces\" },\n\
                     alpha_close = { handle = \"AlphaCtx\", handle_role = \"consumes\" },\n\
                     alpha_step = { handle_borrows = { \"ctx\" } },\n\
                 },\n\
             });\n\
             app.add_c_import({\n\
                 alias = \"beta\",\n\
                 header = graph.file_from_root(\"native/beta.h\"),\n\
                 provider = graph.file_from_root(\"native/libbeta.a\"),\n\
                 provider_kind = \"static\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = { BetaCtx = { destroy = \"beta_free\" } },\n\
                 buffers = { BetaBuf = { destroy = \"beta_release_buf\" } },\n\
                 routines = {\n\
                     beta_new = { string = { \"tag\" }, handle = \"BetaCtx\", handle_role = \"produces\" },\n\
                     beta_free = { handle = \"BetaCtx\", handle_role = \"consumes\" },\n\
                     beta_tag = { string_result = true, handle = \"BetaCtx\", handle_role = \"borrows\" },\n\
                     beta_emit = {\n\
                         handle_borrows = { \"ctx\" },\n\
                         buffer_domain = \"BetaBuf\",\n\
                         buffer_role = \"produces\",\n\
                         buffer_length = \"out_len\",\n\
                     },\n\
                     beta_release_buf = {\n\
                         buffer_domain = \"BetaBuf\",\n\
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
         use alpha: pkg = {\"alpha\"};\n\
         use beta: pkg = {\"beta\"};\n\n\
         pro[] main(): int = {\n\
             var a: alpha::AlphaCtx = alpha::alpha_open(10);\n\
             var pair: alpha::AlphaPair = { a = 6, b = 7 };\n\
             var total: int[32] = alpha::alpha_step([bor]a, [bor]pair);\n\
             var label: str = \"kievit\";\n\
             var b: beta::BetaCtx = beta::beta_new([bor]label);\n\
             var got_tag: str = beta::beta_tag([bor]b);\n\
             var bytes: vec[u8] = beta::beta_emit([bor]b, 4);\n\
             var count: int = .len(bytes);\n\
             std::io::echo_str(got_tag + \":\" + .int_to_str(.widen(total)) + \":\" + .int_to_str(count));\n\
             beta::beta_free([mov]b);\n\
             alpha::alpha_close([mov]a);\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(
        &root,
        &cc,
        &temp,
        &["tool", "bind", "c", "--target", "x86_64-unknown-linux-gnu"],
    );
    assert!(ok, "binding two C imports should succeed:\n{output}");
    assert!(
        output.contains("across 2 C import(s)"),
        "bind should report both C imports:\n{output}"
    );

    let (ok, output) = run_folc(&root, &cc, &temp, &["code", "run"]);
    assert!(
        ok,
        "running multi-C-import binary should succeed:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "kievit:52:4"),
        "expected combined output from both C libraries ('kievit:52:4'):\n{output}"
    );
}

#[test]
fn duplicate_c_import_alias_on_same_artifact_is_rejected() {
    let Some((cc, ar, temp)) = require_toolchain() else {
        fol_testkit::skip("no C toolchain available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_dup_alias");
    let root = fixture.path().join("dup_app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(native.join("a.h"), "int a_val(void);\n").expect("a.h");
    build_static_lib(&cc, &ar, &native, "a", "int a_val(void) { return 1; }\n");
    std::fs::write(native.join("b.h"), "int b_val(void);\n").expect("b.h");
    build_static_lib(&cc, &ar, &native, "b", "int b_val(void) { return 2; }\n");

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"dup_app\", version = \"0.1.0\", description = \"dup\", license = \"MIT\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"dup_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"same\",\n\
                 header = graph.file_from_root(\"native/a.h\"),\n\
                 provider = graph.file_from_root(\"native/liba.a\"),\n\
                 provider_kind = \"static\",\n\
                 default_error = \"infallible\",\n\
                 routines = { a_val = {} },\n\
             });\n\
             app.add_c_import({\n\
                 alias = \"same\",\n\
                 header = graph.file_from_root(\"native/b.h\"),\n\
                 provider = graph.file_from_root(\"native/libb.a\"),\n\
                 provider_kind = \"static\",\n\
                 default_error = \"infallible\",\n\
                 routines = { b_val = {} },\n\
             });\n\
             graph.install(app);\n\
             return;\n\
         };\n",
    )
    .expect("build.fol");
    std::fs::write(
        root.join("src/main.fol"),
        "use same: pkg = {\"same\"};\npro[] main(): int = { return 0; };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, &["code", "build"]);
    assert!(!ok, "duplicate C import alias must fail:\n{output}");
    assert!(
        output.contains("duplicate") || output.contains("same"),
        "error should name the duplicate alias:\n{output}"
    );
}
