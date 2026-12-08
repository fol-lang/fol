//! End-to-end tests for unpaired `void *` `bytes`, parameter `string_list`,
//! `provider_kind = "dynamic"` (`dlopen`), and runtime proc-address `loader`.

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

fn require_toolchain() -> Option<(String, PathBuf)> {
    let cc = std::env::var_os("FOL_INTEROP_GCC")
        .and_then(|value| value.to_str().map(str::to_string))
        .or_else(|| which("gcc"))
        .or_else(|| which("cc"))?;
    let temp = std::env::var_os("FOL_INTEROP_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .canonicalize()
        .ok()?;
    Some((cc, temp))
}

fn build_shared_lib(
    cc: &str,
    dir: &Path,
    name: &str,
    soname: &str,
    source: &str,
    extra_args: &[&str],
) -> PathBuf {
    let c_path = dir.join(format!("{name}.c"));
    let so_path = dir.join(soname);
    std::fs::write(&c_path, source).expect("write C source");
    let mut cmd = Command::new(cc);
    cmd.args(["-shared", "-fPIC", "-O2", &format!("-Wl,-soname,{soname}")])
        .arg(&c_path)
        .arg("-o")
        .arg(&so_path)
        .args(extra_args);
    let output = cmd.output().expect("compile shared library");
    assert!(
        output.status.success(),
        "compiling {soname} failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    so_path
}

fn run_folc(
    root: &Path,
    compiler: &str,
    temp: &Path,
    ld_library_path: Option<&Path>,
    args: &[&str],
) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command
        .current_dir(root)
        .env("FOL_INTEROP_GCC", compiler)
        .env("FOL_INTEROP_TEMP", temp)
        .args(args);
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
fn unpaired_void_bytes_and_string_list_parameters_cross_cleanly() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_bytes_strlist");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("gpu_mock.h"),
        "#include <stdint.h>\n\
         int32_t tex_upload(int32_t w, int32_t h, const void *pixels);\n\
         int32_t ioctl_fill(int32_t seed, void *arg);\n\
         int32_t shader_source(int32_t count, const char *const *strings, const int32_t *lengths);\n\
         int32_t count_argv(const char *const *argv);\n",
    )
    .expect("gpu_mock.h");

    build_shared_lib(
        &cc,
        &native,
        "gpu_mock",
        "libgpu_mock.so",
        "#include <stdint.h>\n\
         #include <string.h>\n\
         #include \"gpu_mock.h\"\n\
         int32_t tex_upload(int32_t w, int32_t h, const void *pixels) {\n\
             if (!pixels) return -1;\n\
             const uint8_t *p = (const uint8_t *)pixels;\n\
             int32_t sum = 0;\n\
             for (int32_t i = 0; i < w * h; ++i) sum += p[i];\n\
             return sum;\n\
         }\n\
         int32_t ioctl_fill(int32_t seed, void *arg) {\n\
             if (!arg) return -1;\n\
             uint8_t *p = (uint8_t *)arg;\n\
             p[0] = (uint8_t)(seed + 1);\n\
             p[1] = (uint8_t)(seed + 2);\n\
             return 2;\n\
         }\n\
         int32_t shader_source(int32_t count, const char *const *strings, const int32_t *lengths) {\n\
             (void)lengths;\n\
             int32_t total = 0;\n\
             for (int32_t i = 0; i < count; ++i) total += (int32_t)strlen(strings[i]);\n\
             return total;\n\
         }\n\
         int32_t count_argv(const char *const *argv) {\n\
             int32_t total = 0;\n\
             for (int32_t i = 0; argv[i] != NULL; ++i) total += (int32_t)strlen(argv[i]);\n\
             return total;\n\
         }\n",
        &[],
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"bytes_strlist\", version = \"0.1.0\", description = \"bytes and string_list\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"bytes_strlist\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"gpu\",\n\
                 header = graph.file_from_root(\"native/gpu_mock.h\"),\n\
                 provider = graph.file_from_root(\"native/libgpu_mock.so\"),\n\
                 provider_kind = \"shared\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 routines = {\n\
                     tex_upload = { bytes = { \"pixels\" }, reads = { \"pixels\" } },\n\
                     ioctl_fill = { bytes = { \"arg\" }, writes = { \"arg\" } },\n\
                     shader_source = {\n\
                         string_list = \"strings\",\n\
                         string_list_length = \"count\",\n\
                         pass_null = { \"lengths\" },\n\
                     },\n\
                     count_argv = { string_list = \"argv\" },\n\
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
         use gpu: pkg = {\"gpu\"};\n\n\
         pro[] main(): int = {\n\
             var pix: vec[u8] = {10, 20, 30, 40};\n\
             var empty: vec[u8] = {};\n\
             var up: int[32] = gpu::tex_upload(2, 2, [bor]pix);\n\
             var up_null: int[32] = gpu::tex_upload(2, 2, [bor]empty);\n\
             var[mut] io_buf: vec[u8] = {0, 0};\n\
             var filled: int[32] = gpu::ioctl_fill(10, [mut, bor]io_buf);\n\
             var srcs: vec[str] = {\"void main()\", \"{}\"};\n\
             var slen: int[32] = gpu::shader_source([bor]srcs);\n\
             var argv: vec[str] = {\"fol\", \"run\"};\n\
             var alen: int[32] = gpu::count_argv([bor]argv);\n\
             std::io::echo_str(\n\
                 \"p2:\" + .int_to_str(.widen(up)) + \":\" + .int_to_str(.widen(up_null))\n\
                 + \":\" + .int_to_str(.widen(filled)) + \":\" + .int_to_str(.widen(io_buf[0]))\n\
                 + \":\" + .int_to_str(.widen(io_buf[1])) + \":\" + .int_to_str(.widen(slen))\n\
                 + \":\" + .int_to_str(.widen(alen))\n\
             );\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
    assert!(ok, "bytes and string_list test should succeed:\n{output}");
    assert!(
        output
            .lines()
            .any(|line| line.trim() == "p2:100:-1:2:11:12:13:6"),
        "expected 'p2:100:-1:2:11:12:13:6':\n{output}"
    );
}

#[test]
fn provider_kind_dynamic_has_no_dt_needed_and_loads_transparently_or_explicitly() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_dynamic_dlopen");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("dyn_demo.h"),
        "#include <stdint.h>\n\
         void *dyn_open(int32_t seed);\n\
         void dyn_close(void *ctx);\n\
         int32_t dyn_compute(void *ctx, int32_t x);\n",
    )
    .expect("dyn_demo.h");

    let so_path = build_shared_lib(
        &cc,
        &native,
        "dyn_demo",
        "libdyn_demo.so.1",
        "#include <stdlib.h>\n\
         #include \"dyn_demo.h\"\n\
         typedef struct { int32_t seed; } DynCtx;\n\
         void *dyn_open(int32_t seed) {\n\
             DynCtx *c = (DynCtx *)malloc(sizeof(DynCtx));\n\
             c->seed = seed;\n\
             return c;\n\
         }\n\
         void dyn_close(void *ctx) { free(ctx); }\n\
         int32_t dyn_compute(void *ctx, int32_t x) {\n\
             return ((DynCtx *)ctx)->seed * x + 1;\n\
         }\n",
        &[],
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"dyn_app\", version = \"0.1.0\", description = \"dynamic dlopen\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"dyn_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"dynlib\",\n\
                 header = graph.file_from_root(\"native/dyn_demo.h\"),\n\
                 provider = graph.file_from_root(\"native/libdyn_demo.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = { DynCtx = { destroy = \"dyn_close\" } },\n\
                 routines = {\n\
                     dyn_open = { handle = \"DynCtx\", handle_role = \"produces\" },\n\
                     dyn_close = { handle = \"DynCtx\", handle_role = \"consumes\" },\n\
                     dyn_compute = { handle = \"DynCtx\", handle_role = \"borrows\" },\n\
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
         use dynlib: pkg = {\"dynlib\"};\n\n\
         pro[] main(): int = {\n\
             var mode: str = \"transparent\";\n\
             if (std::os::arg_count() >= 1) {\n\
                 mode = std::os::arg(0);\n\
             };\n\
             if (mode == \"check-missing\") {\n\
                 var ok: bol = dynlib::available();\n\
                 var err: str = dynlib::load_error();\n\
                 if (ok == false and .len(err) > 0) {\n\
                     std::io::echo_str(\"missing:ok\");\n\
                 } else {\n\
                     std::io::echo_str(\"missing:bad\");\n\
                 };\n\
                 return 0;\n\
             };\n\
             if (mode == \"explicit\") {\n\
                 var p: str = std::os::arg(1);\n\
                 var loaded: bol = dynlib::load([bor]p);\n\
                 if (loaded == false) {\n\
                     std::io::echo_str(\"explicit:fail:\" + dynlib::load_error());\n\
                     return 1;\n\
                 };\n\
             };\n\
             var ctx: dynlib::DynCtx = dynlib::dyn_open(6);\n\
             var val: int[32] = dynlib::dyn_compute([bor]ctx, 7);\n\
             dynlib::dyn_close([mov]ctx);\n\
             std::io::echo_str(mode + \":\" + .int_to_str(.widen(val)));\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, None, &["code", "build"]);
    assert!(ok, "building dynamic dlopen app should succeed:\n{output}");

    let bin = root.join(".fol/install/bin/dyn_app");
    assert!(bin.is_file(), "installed binary should exist");

    // Verify ZERO DT_NEEDED for libdyn_demo.so.1.
    if let Some(readelf) = which("readelf") {
        let dyn_out = Command::new(&readelf)
            .args(["-d"])
            .arg(&bin)
            .output()
            .expect("readelf -d");
        let text = String::from_utf8_lossy(&dyn_out.stdout);
        assert!(
            !text.contains("libdyn_demo"),
            "provider_kind = \"dynamic\" must NOT record DT_NEEDED for libdyn_demo:\n{text}"
        );
    }

    // 1. Missing library: binary still starts without LD_LIBRARY_PATH and reports unavailable.
    let out1 = Command::new(&bin)
        .arg("check-missing")
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .expect("run check-missing");
    assert!(
        out1.status.success(),
        "binary should start cleanly without the .so:\n{}{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out1.stdout)
            .lines()
            .any(|l| l.trim() == "missing:ok"),
        "expected 'missing:ok':\n{}",
        String::from_utf8_lossy(&out1.stdout)
    );

    // 2. Explicit runtime path load without LD_LIBRARY_PATH.
    let out2 = Command::new(&bin)
        .arg("explicit")
        .arg(&so_path)
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .expect("run explicit");
    assert!(
        out2.status.success(),
        "explicit dynlib::load(path) should succeed:\n{}{}",
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out2.stdout)
            .lines()
            .any(|l| l.trim() == "explicit:43"),
        "expected 'explicit:43':\n{}",
        String::from_utf8_lossy(&out2.stdout)
    );

    // 3. Fully transparent auto-dlopen via SONAME when on LD_LIBRARY_PATH (never calling load()).
    let out3 = Command::new(&bin)
        .arg("transparent")
        .env("LD_LIBRARY_PATH", &native)
        .output()
        .expect("run transparent");
    assert!(
        out3.status.success(),
        "transparent dlopen should succeed:\n{}{}",
        String::from_utf8_lossy(&out3.stdout),
        String::from_utf8_lossy(&out3.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out3.stdout)
            .lines()
            .any(|l| l.trim() == "transparent:43"),
        "expected 'transparent:43':\n{}",
        String::from_utf8_lossy(&out3.stdout)
    );
}

#[test]
fn runtime_proc_address_loader_calls_unexported_extension_functions() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    for provider_kind in ["shared", "dynamic"] {
        let fixture = fol_testkit::TempFixture::new(&format!("fol_v4_c_loader_{provider_kind}"));
        let root = fixture.path().join("app");
        let native = root.join("native");
        std::fs::create_dir_all(&native).expect("native dir");
        std::fs::create_dir_all(root.join("src")).expect("src dir");

        std::fs::write(
            native.join("gpu_ext.h"),
            "#include <stdint.h>\n\
             typedef void (*mock_proc_fn)(void);\n\
             typedef struct mock_display mock_display;\n\
             typedef void *MockImage;\n\
             mock_display *mock_get_display(int32_t id);\n\
             void mock_destroy_display(mock_display *dpy);\n\
             mock_proc_fn mock_get_proc_address(const char *name);\n\
             MockImage ext_create_image(mock_display *dpy, int32_t w, int32_t h, const void *pixels);\n\
             int32_t ext_image_checksum(MockImage img);\n\
             void ext_destroy_image(MockImage img);\n\
             typedef const char *(*PFNEXT_VENDOR_NAMEPROC)(void);\n",
        )
        .expect("gpu_ext.h");

        build_shared_lib(
            &cc,
            &native,
            "gpu_ext",
            "libgpu_ext.so.1",
            "#include <stdint.h>\n\
             #include <stdlib.h>\n\
             #include <string.h>\n\
             struct mock_display { int32_t id; };\n\
             typedef struct { int32_t checksum; } MockImageImpl;\n\
             typedef void (*mock_proc_fn)(void);\n\
             struct mock_display *mock_get_display(int32_t id) {\n\
                 struct mock_display *d = (struct mock_display *)malloc(sizeof(*d));\n\
                 d->id = id;\n\
                 return d;\n\
             }\n\
             void mock_destroy_display(struct mock_display *dpy) { free(dpy); }\n\
             static void *ext_create_image_impl(struct mock_display *dpy, int32_t w, int32_t h, const void *pixels) {\n\
                 MockImageImpl *img = (MockImageImpl *)malloc(sizeof(*img));\n\
                 int32_t sum = dpy ? dpy->id : 0;\n\
                 if (pixels) {\n\
                     const uint8_t *p = (const uint8_t *)pixels;\n\
                     for (int32_t i = 0; i < w * h; ++i) sum += p[i];\n\
                 }\n\
                 img->checksum = sum;\n\
                 return img;\n\
             }\n\
             static int32_t ext_image_checksum_impl(void *img) {\n\
                 return ((MockImageImpl *)img)->checksum;\n\
             }\n\
             static void ext_destroy_image_impl(void *img) { free(img); }\n\
             static const char *ext_vendor_name_impl(void) { return \"FOL-MockGL\"; }\n\
             mock_proc_fn mock_get_proc_address(const char *name) {\n\
                 if (strcmp(name, \"ext_create_image\") == 0) return (mock_proc_fn)ext_create_image_impl;\n\
                 if (strcmp(name, \"ext_image_checksum\") == 0) return (mock_proc_fn)ext_image_checksum_impl;\n\
                 if (strcmp(name, \"ext_destroy_image\") == 0) return (mock_proc_fn)ext_destroy_image_impl;\n\
                 if (strcmp(name, \"ext_vendor_name\") == 0) return (mock_proc_fn)ext_vendor_name_impl;\n\
                 return NULL;\n\
             }\n",
            &[],
        );

        std::fs::write(
            root.join("build.fol"),
            format!(
                "pro[] build(): non = {{\n\
                     var build = .build();\n\
                     build.meta({{ name = \"loader_app\", version = \"0.1.0\", description = \"proc loader\", license = \"MIT\" }});\n\
                     build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n\
                     var graph = build.graph();\n\
                     var app = graph.add_exe({{ name = \"loader_app\", root = \"src/main.fol\", fol_model = \"memo\" }});\n\
                     app.add_c_import({{\n\
                         alias = \"gpu\",\n\
                         header = graph.file_from_root(\"native/gpu_ext.h\"),\n\
                         provider = graph.file_from_root(\"native/libgpu_ext.so.1\"),\n\
                         provider_kind = \"{provider_kind}\",\n\
                         system_headers = \"host\",\n\
                         default_error = \"infallible\",\n\
                         handles = {{\n\
                             Display = {{ destroy = \"mock_destroy_display\" }},\n\
                             Image = {{ destroy = \"ext_destroy_image\" }},\n\
                         }},\n\
                         routines = {{\n\
                             mock_get_display = {{ handle = \"Display\", handle_role = \"produces\" }},\n\
                             mock_destroy_display = {{ handle = \"Display\", handle_role = \"consumes\" }},\n\
                             mock_get_proc_address = {{ string = {{ \"name\" }} }},\n\
                             ext_create_image = {{\n\
                                 loader = \"mock_get_proc_address\",\n\
                                 handle = \"Image\",\n\
                                 handle_role = \"produces\",\n\
                                 handle_borrows = {{ \"dpy\" }},\n\
                                 bytes = {{ \"pixels\" }},\n\
                                 reads = {{ \"pixels\" }},\n\
                             }},\n\
                             ext_image_checksum = {{\n\
                                 loader = \"mock_get_proc_address\",\n\
                                 handle = \"Image\",\n\
                                 handle_role = \"borrows\",\n\
                             }},\n\
                             ext_destroy_image = {{\n\
                                 loader = \"mock_get_proc_address\",\n\
                                 handle = \"Image\",\n\
                                 handle_role = \"consumes\",\n\
                             }},\n\
                             ext_vendor_name = {{\n\
                                 loader = \"mock_get_proc_address\",\n\
                                 string_result = true,\n\
                             }},\n\
                         }},\n\
                     }});\n\
                     graph.install(app);\n\
                     graph.add_run(app);\n\
                     return;\n\
                 }};\n"
            ),
        )
        .expect("build.fol");

        std::fs::write(
            root.join("src/main.fol"),
            "use std: pkg = {\"std\"};\n\
             use gpu: pkg = {\"gpu\"};\n\n\
             pro[] main(): int = {\n\
                 var dpy: gpu::Display = gpu::mock_get_display(100);\n\
                 var pix: vec[u8] = {5, 10, 15, 20};\n\
                 var img: gpu::Image = gpu::ext_create_image([bor]dpy, 2, 2, [bor]pix);\n\
                 var sum: int[32] = gpu::ext_image_checksum([bor]img);\n\
                 var vendor: str = gpu::ext_vendor_name();\n\
                 gpu::ext_destroy_image([mov]img);\n\
                 gpu::mock_destroy_display([mov]dpy);\n\
                 std::io::echo_str(\"ext:\" + vendor + \":\" + .int_to_str(.widen(sum)));\n\
                 return 0;\n\
             };\n",
        )
        .expect("src/main.fol");

        let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
        assert!(
            ok,
            "proc loader ({provider_kind}) test should succeed:\n{output}"
        );
        assert!(
            output.lines().any(|l| l.trim() == "ext:FOL-MockGL:150"),
            "expected 'ext:FOL-MockGL:150' for provider_kind={provider_kind}:\n{output}"
        );
    }
}

#[test]
fn std_unix_ioctl_end_to_end_from_fol_program() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_std_unix_ioctl");
    let root = fixture.path().join("app");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"ioctl_app\", version = \"0.1.0\", description = \"ioctl\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"ioctl_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
             return;\n\
         };\n",
    )
    .expect("build.fol");

    std::fs::write(
        root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\n\
         pro[] main(): int = {\n\
             var pair: vec[int] = std::unix::socketpair(std::unix::SOCK_STREAM);\n\
             var payload: vec[u8] = {10, 20, 30, 40, 50};\n\
             var _w: int = std::unix::write(pair[1], payload);\n\
             var[mut] buf: vec[u8] = {0, 0, 0, 0};\n\
             var rc_ok: int = std::unix::ioctl(pair[0], 21531, [mut, bor]buf);\n\
             var avail: int = .widen(buf[0]);\n\
             var rc_bad: int = std::unix::ioctl(-1, 21531, [mut, bor]buf);\n\
             var _c0: int = std::unix::close(pair[0]);\n\
             var _c1: int = std::unix::close(pair[1]);\n\
             std::io::echo_str(\n\
                 \"ioctl:\" + .int_to_str(rc_ok) + \":\" + .int_to_str(avail) + \":\" + .int_to_str(rc_bad)\n\
             );\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, None, &["code", "run"]);
    assert!(ok, "std::unix::ioctl FOL program should succeed:\n{output}");
    assert!(
        output.lines().any(|l| l.trim() == "ioctl:0:5:-1"),
        "expected 'ioctl:0:5:-1':\n{output}"
    );
}

#[test]
fn provider_kind_dynamic_is_rejected_on_musl_target() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_dynamic_musl");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::write(native.join("tiny.h"), "int tiny_one(void);\n").expect("tiny.h");
    build_shared_lib(
        &cc,
        &native,
        "tiny",
        "libtiny.so",
        "int tiny_one(void) { return 1; }\n",
        &[],
    );
    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"musl_dyn\", version = \"0.1.0\", description = \"musl reject\", license = \"MIT\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"musl_dyn\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"tiny\",\n\
                 header = graph.file_from_root(\"native/tiny.h\"),\n\
                 provider = graph.file_from_root(\"native/libtiny.so\"),\n\
                 provider_kind = \"dynamic\",\n\
                 default_error = \"infallible\",\n\
                 routines = { tiny_one = {} },\n\
             });\n\
             return;\n\
         };\n",
    )
    .expect("build.fol");

    let (ok, output) = run_folc(
        &root,
        &cc,
        &temp,
        None,
        &["tool", "bind", "c", "--target", "x86_64-unknown-linux-musl"],
    );
    assert!(
        !ok,
        "dynamic provider_kind should be refused on musl:\n{output}"
    );
    assert!(
        output.contains("provider_kind = \"dynamic\""),
        "error should explain why dynamic is refused on musl:\n{output}"
    );
}
