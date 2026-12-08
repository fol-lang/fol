//! End-to-end tests for FOR_TERM milestones M1–M5:
//! - M1: `nullable_result = true` (`opt[Handle]`) for iterators and linear constructors
//! - M2: `slice = { "param" }` for typed scalar and `Record` pointers
//! - M3: `string_fields`, `byte_fields`, `array_fields`, and `borrowed_array_length`
//! - M4: `out_string = true` on `error = "status"` (`char **` / `unsigned char **`) + `unsigned char *` strings
//! - M5: `offset_ptr = { "param" }` (`const void *` passed as integer byte offset)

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

fn build_shared_lib(cc: &str, dir: &Path, name: &str, soname: &str, source: &str) -> PathBuf {
    let c_path = dir.join(format!("{name}.c"));
    let so_path = dir.join(soname);
    std::fs::write(&c_path, source).expect("write C source");
    let output = Command::new(cc)
        .args(["-shared", "-fPIC", "-O2", &format!("-Wl,-soname,{soname}")])
        .arg(&c_path)
        .arg("-o")
        .arg(&so_path)
        .output()
        .expect("compile shared library");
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
fn m1_nullable_result_handles_iterators_and_linear_constructors() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_m1_nullable_result");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("m1.h"),
        "#include <stdint.h>\n\
         typedef void (*m1_proc_fn)(void);\n\
         typedef struct m1_dev m1_dev;\n\
         typedef struct m1_entry m1_entry;\n\
         typedef void *m1_img;\n\
         m1_dev *m1_create_dev(int32_t fd);\n\
         int32_t m1_dev_id(m1_dev *dev);\n\
         void m1_destroy_dev(m1_dev *dev);\n\
         m1_entry *m1_first_entry(m1_dev *dev);\n\
         m1_entry *m1_next_entry(m1_entry *entry);\n\
         int32_t m1_entry_val(m1_entry *entry);\n\
         m1_proc_fn m1_get_proc(const char *name);\n\
         m1_img m1_ext_create_img(int32_t width);\n\
         int32_t m1_ext_img_w(m1_img img);\n\
         void m1_ext_destroy_img(m1_img img);\n",
    )
    .expect("m1.h");

    build_shared_lib(
        &cc,
        &native,
        "m1",
        "libm1_mock.so.1",
        "#include <stdint.h>\n\
         #include <stdlib.h>\n\
         #include <string.h>\n\
         struct m1_entry { int32_t val; struct m1_entry *next; };\n\
         struct m1_dev { int32_t id; struct m1_entry e1; struct m1_entry e2; };\n\
         typedef struct { int32_t w; } M1Img;\n\
         typedef void (*m1_proc_fn)(void);\n\
         struct m1_dev *m1_create_dev(int32_t fd) {\n\
             if (fd < 0) return NULL;\n\
             struct m1_dev *d = (struct m1_dev *)malloc(sizeof(*d));\n\
             d->id = fd * 10;\n\
             d->e2.val = 22; d->e2.next = NULL;\n\
             d->e1.val = 11; d->e1.next = &d->e2;\n\
             return d;\n\
         }\n\
         int32_t m1_dev_id(struct m1_dev *dev) { return dev->id; }\n\
         void m1_destroy_dev(struct m1_dev *dev) { free(dev); }\n\
         struct m1_entry *m1_first_entry(struct m1_dev *dev) { return &dev->e1; }\n\
         struct m1_entry *m1_next_entry(struct m1_entry *entry) { return entry->next; }\n\
         int32_t m1_entry_val(struct m1_entry *entry) { return entry->val; }\n\
         static void *ext_create_img(int32_t width) {\n\
             if (width <= 0) return NULL;\n\
             M1Img *img = (M1Img *)malloc(sizeof(*img));\n\
             img->w = width;\n\
             return img;\n\
         }\n\
         static int32_t ext_img_w(void *img) { return ((M1Img *)img)->w; }\n\
         static void ext_destroy_img(void *img) { free(img); }\n\
         m1_proc_fn m1_get_proc(const char *name) {\n\
             if (strcmp(name, \"m1_ext_create_img\") == 0) return (m1_proc_fn)ext_create_img;\n\
             if (strcmp(name, \"m1_ext_img_w\") == 0) return (m1_proc_fn)ext_img_w;\n\
             if (strcmp(name, \"m1_ext_destroy_img\") == 0) return (m1_proc_fn)ext_destroy_img;\n\
             return NULL;\n\
         }\n",
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"m1_app\", version = \"0.1.0\", description = \"m1\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"m1_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"m1\",\n\
                 header = graph.file_from_root(\"native/m1.h\"),\n\
                 provider = graph.file_from_root(\"native/libm1_mock.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = {\n\
                     Dev = { destroy = \"m1_destroy_dev\" },\n\
                     Entry = { record = \"m1_entry\" },\n\
                     Img = { destroy = \"m1_ext_destroy_img\" },\n\
                 },\n\
                 routines = {\n\
                     m1_create_dev = { handle = \"Dev\", handle_role = \"produces\", nullable_result = true },\n\
                     m1_dev_id = { handle = \"Dev\", handle_role = \"borrows\" },\n\
                     m1_destroy_dev = { handle = \"Dev\", handle_role = \"consumes\" },\n\
                     m1_first_entry = {\n\
                         handle = \"Entry\",\n\
                         handle_role = \"produces\",\n\
                         handle_borrows = { \"dev\" },\n\
                         nullable_result = true,\n\
                     },\n\
                     m1_next_entry = {\n\
                         handle = \"Entry\",\n\
                         handle_role = \"produces\",\n\
                         handle_borrows = { \"entry\" },\n\
                         nullable_result = true,\n\
                     },\n\
                     m1_entry_val = { handle = \"Entry\", handle_role = \"borrows\" },\n\
                     m1_get_proc = { string = { \"name\" } },\n\
                     m1_ext_create_img = {\n\
                         loader = \"m1_get_proc\",\n\
                         handle = \"Img\",\n\
                         handle_role = \"produces\",\n\
                         nullable_result = true,\n\
                     },\n\
                     m1_ext_img_w = {\n\
                         loader = \"m1_get_proc\",\n\
                         handle = \"Img\",\n\
                         handle_role = \"borrows\",\n\
                     },\n\
                     m1_ext_destroy_img = {\n\
                         loader = \"m1_get_proc\",\n\
                         handle = \"Img\",\n\
                         handle_role = \"consumes\",\n\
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
         use m1: pkg = {\"m1\"};\n\n\
         pro[] main(): int = {\n\
             var[mut] bad_seen: int = 0;\n\
             var bad_dev: opt[m1::Dev] = m1::m1_create_dev(-1);\n\
             when (bad_dev) {\n\
                 on (d) { m1::m1_destroy_dev([mov]d); }\n\
                 * { bad_seen = 1; }\n\
             };\n\
             var[mut] sum: int = 0;\n\
             var[mut] dev_id: int = 0;\n\
             var ok_dev: opt[m1::Dev] = m1::m1_create_dev(5);\n\
             when (ok_dev) {\n\
                 on (d) {\n\
                     dev_id = .widen(m1::m1_dev_id([bor]d));\n\
                     var[mut] cur: opt[m1::Entry] = m1::m1_first_entry([bor]d);\n\
                     var[mut] more: bol = true;\n\
                     while (more) {\n\
                         when (cur) {\n\
                             on (e) {\n\
                                 var ev: int = .widen(m1::m1_entry_val([bor]e));\n\
                                 sum = sum + ev;\n\
                                 cur = m1::m1_next_entry([bor]e);\n\
                             }\n\
                             * { more = false; }\n\
                         };\n\
                     };\n\
                     m1::m1_destroy_dev([mov]d);\n\
                 }\n\
                 * {}\n\
             };\n\
             var[mut] img_bad: int = 0;\n\
             var img0: opt[m1::Img] = m1::m1_ext_create_img(0);\n\
             when (img0) {\n\
                 on (im) { m1::m1_ext_destroy_img([mov]im); }\n\
                 * { img_bad = 1; }\n\
             };\n\
             var[mut] img_ok: int = 0;\n\
             var img1: opt[m1::Img] = m1::m1_ext_create_img(64);\n\
             when (img1) {\n\
                 on (im) {\n\
                     img_ok = .widen(m1::m1_ext_img_w([bor]im));\n\
                     m1::m1_ext_destroy_img([mov]im);\n\
                 }\n\
                 * {}\n\
             };\n\
             std::io::echo_str(\n\
                 \"m1:\" + .int_to_str(bad_seen) + \":\" + .int_to_str(dev_id)\n\
                 + \":\" + .int_to_str(sum) + \":\" + .int_to_str(img_bad)\n\
                 + \":\" + .int_to_str(img_ok)\n\
             );\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
    assert!(ok, "m1 nullable_result test should succeed:\n{output}");
    assert!(
        output.lines().any(|l| l.trim() == "m1:1:50:33:1:64"),
        "expected 'm1:1:50:33:1:64':\n{output}"
    );

    // Unwrapping a linear nullable handle without consuming the inner handle must still fail.
    std::fs::write(
        root.join("src/main.fol"),
        "use m1: pkg = {\"m1\"};\n\n\
         pro[] main(): int = {\n\
             var ok_dev: opt[m1::Dev] = m1::m1_create_dev(5);\n\
             when (ok_dev) {\n\
                 on (d) { var _id: int[32] = m1::m1_dev_id([bor]d); }\n\
                 * {}\n\
             };\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol leak inside arm");
    let (leak_ok, leak_out) = run_folc(&root, &cc, &temp, Some(&native), &["code", "check"]);
    assert!(
        !leak_ok,
        "forgetting to destroy unwrapped linear handle must be rejected:\n{leak_out}"
    );

    // Ignoring a linear opt[Handle] without unpacking it must also fail.
    std::fs::write(
        root.join("src/main.fol"),
        "use m1: pkg = {\"m1\"};\n\n\
         pro[] main(): int = {\n\
             var ok_dev: opt[m1::Dev] = m1::m1_create_dev(5);\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol unconsumed opt");
    let (drop_ok, drop_out) = run_folc(&root, &cc, &temp, Some(&native), &["code", "check"]);
    assert!(
        !drop_ok,
        "dropping an unconsumed linear opt[Handle] must be rejected:\n{drop_out}"
    );
}

#[test]
fn m2_typed_slice_parameters_cover_scalars_and_records() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_m2_typed_slice");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("m2.h"),
        "#include <stdint.h>\n\
         typedef void (*m2_proc_fn)(void);\n\
         typedef struct m2_feature { uint32_t tag; uint32_t value; } m2_feature;\n\
         void gl_get_shaderiv(uint32_t shader, uint32_t pname, int32_t *params);\n\
         int32_t gl_uniform4fv(int32_t loc, int32_t count, const float *v);\n\
         int32_t libseat_open_dev(const char *path, int32_t *fd);\n\
         int32_t hb_shape_slice(const m2_feature *features, uint32_t num_features);\n\
         int32_t hb_shape_buf(const m2_feature *features, uint32_t num_features);\n\
         m2_proc_fn m2_get_proc(const char *name);\n\
         int32_t egl_ext_attribs(const int32_t *attrib_list);\n",
    )
    .expect("m2.h");

    build_shared_lib(
        &cc,
        &native,
        "m2",
        "libm2_mock.so.1",
        "#include <stdint.h>\n\
         #include <string.h>\n\
         #include \"m2.h\"\n\
         void gl_get_shaderiv(uint32_t shader, uint32_t pname, int32_t *params) {\n\
             if (params) *params = (int32_t)(shader + pname);\n\
         }\n\
         int32_t gl_uniform4fv(int32_t loc, int32_t count, const float *v) {\n\
             float sum = (float)loc;\n\
             for (int32_t i = 0; i < count * 4; ++i) sum += v[i];\n\
             return (int32_t)sum;\n\
         }\n\
         int32_t libseat_open_dev(const char *path, int32_t *fd) {\n\
             if (fd) *fd = (int32_t)strlen(path) + 100;\n\
             return 7;\n\
         }\n\
         int32_t hb_shape_slice(const m2_feature *features, uint32_t num_features) {\n\
             int32_t sum = 0;\n\
             for (uint32_t i = 0; i < num_features; ++i) sum += (int32_t)(features[i].tag + features[i].value);\n\
             return sum;\n\
         }\n\
         int32_t hb_shape_buf(const m2_feature *features, uint32_t num_features) {\n\
             return hb_shape_slice(features, num_features);\n\
         }\n\
         static int32_t egl_ext_attribs_impl(const int32_t *attrib_list) {\n\
             if (!attrib_list) return -9;\n\
             int32_t sum = 0;\n\
             for (int i = 0; attrib_list[i] != 12344; i += 2) sum += attrib_list[i + 1];\n\
             return sum;\n\
         }\n\
         m2_proc_fn m2_get_proc(const char *name) {\n\
             if (strcmp(name, \"egl_ext_attribs\") == 0) return (m2_proc_fn)egl_ext_attribs_impl;\n\
             return NULL;\n\
         }\n",
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"m2_app\", version = \"0.1.0\", description = \"m2\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"m2_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"m2\",\n\
                 header = graph.file_from_root(\"native/m2.h\"),\n\
                 provider = graph.file_from_root(\"native/libm2_mock.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 routines = {\n\
                     gl_get_shaderiv = { slice = { \"params\" }, writes = { \"params\" } },\n\
                     gl_uniform4fv = { slice = { \"v\" }, reads = { \"v\" } },\n\
                     libseat_open_dev = { string = { \"path\" }, slice = { \"fd\" }, writes = { \"fd\" } },\n\
                     hb_shape_slice = { slice = { \"features\" }, reads = { \"features\" } },\n\
                     hb_shape_buf = { buffer = \"features\", buffer_length = \"num_features\" },\n\
                     m2_get_proc = { string = { \"name\" } },\n\
                     egl_ext_attribs = {\n\
                         loader = \"m2_get_proc\",\n\
                         slice = { \"attrib_list\" },\n\
                         reads = { \"attrib_list\" },\n\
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
         use m2: pkg = {\"m2\"};\n\n\
         pro[] main(): int = {\n\
             var[mut] out_p: vec[int[32]] = {0};\n\
             m2::gl_get_shaderiv(3, 40, [mut, bor]out_p);\n\
             var floats: vec[flt[32]] = {1.0, 2.0, 3.0, 4.0};\n\
             var usum: int[32] = m2::gl_uniform4fv(5, 1, [bor]floats);\n\
             var[mut] fd_box: vec[int[32]] = {0};\n\
             var p: str = \"/dev/dri\";\n\
             var dev_id: int[32] = m2::libseat_open_dev([bor]p, [mut, bor]fd_box);\n\
             var feats: vec[m2::m2_feature] = {\n\
                 { tag = 10, value = 1 },\n\
                 { tag = 20, value = 2 },\n\
             };\n\
             var hs1: int[32] = m2::hb_shape_slice([bor]feats, 2);\n\
             var hs2: int[32] = m2::hb_shape_buf([bor]feats);\n\
             var attribs: vec[int[32]] = {1, 8, 2, 16, 12344};\n\
             var empty_a: vec[int[32]] = {};\n\
             var ea1: int[32] = m2::egl_ext_attribs([bor]attribs);\n\
             var ea2: int[32] = m2::egl_ext_attribs([bor]empty_a);\n\
             std::io::echo_str(\n\
                 \"m2:\" + .int_to_str(.widen(out_p[0])) + \":\" + .int_to_str(.widen(usum))\n\
                 + \":\" + .int_to_str(.widen(dev_id)) + \":\" + .int_to_str(.widen(fd_box[0]))\n\
                 + \":\" + .int_to_str(.widen(hs1)) + \":\" + .int_to_str(.widen(hs2))\n\
                 + \":\" + .int_to_str(.widen(ea1)) + \":\" + .int_to_str(.widen(ea2))\n\
             );\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
    assert!(ok, "m2 typed slice test should succeed:\n{output}");
    assert!(
        output
            .lines()
            .any(|l| l.trim() == "m2:43:15:7:108:33:33:24:-9"),
        "expected 'm2:43:15:7:108:33:33:24:-9':\n{output}"
    );
}

#[test]
fn m3_struct_fields_and_borrowed_array_returns() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_m3_fields_arrays");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("m3.h"),
        "#include <stdint.h>\n\
         typedef struct M3BitmapSize { int16_t height; int16_t width; } M3BitmapSize;\n\
         typedef struct M3Bitmap { uint32_t width; uint32_t rows; unsigned char *buffer; } M3Bitmap;\n\
         typedef struct M3FaceRec { const char *family_name; int32_t num_sizes; M3BitmapSize *available_sizes; M3Bitmap bitmap; } M3FaceRec;\n\
         typedef struct M3Pattern { int32_t score; } M3Pattern;\n\
         typedef struct M3FontSet { int32_t nfont; M3Pattern **fonts; } M3FontSet;\n\
         typedef struct M3Mode { uint32_t hdisplay; uint32_t vdisplay; } M3Mode;\n\
         typedef struct M3Drm { int32_t count_connectors; uint32_t *connectors; int32_t count_modes; M3Mode *modes; } M3Drm;\n\
         typedef struct M3GlyphInfo { uint32_t codepoint; uint32_t cluster; } M3GlyphInfo;\n\
         typedef struct M3Buf M3Buf;\n\
         M3FaceRec *m3_open_face(void);\n\
         void m3_close_face(M3FaceRec *face);\n\
         M3FontSet *m3_open_fontset(void);\n\
         void m3_close_fontset(M3FontSet *fs);\n\
         int32_t m3_pattern_score(M3Pattern *pat);\n\
         M3Drm *m3_open_drm(void);\n\
         void m3_close_drm(M3Drm *drm);\n\
         M3Buf *m3_open_buf(int32_t empty);\n\
         void m3_close_buf(M3Buf *buf);\n\
         const M3GlyphInfo *m3_buf_glyphs(M3Buf *buf, uint32_t *length);\n",
    )
    .expect("m3.h");

    build_shared_lib(
        &cc,
        &native,
        "m3",
        "libm3_mock.so.1",
        "#include <stdint.h>\n\
         #include <stdlib.h>\n\
         #include \"m3.h\"\n\
         static unsigned char g_pixels[4] = { 10, 20, 30, 40 };\n\
         static M3BitmapSize g_sizes[2] = { { 12, 6 }, { 24, 12 } };\n\
         static M3Pattern g_p0 = { 77 };\n\
         static M3Pattern *g_pats[2] = { &g_p0, NULL };\n\
         static uint32_t g_conns[2] = { 101, 202 };\n\
         static M3Mode g_modes[1] = { { 1920, 1080 } };\n\
         static M3GlyphInfo g_glyphs[2] = { { 65, 0 }, { 66, 1 } };\n\
         struct M3Buf { int32_t empty; };\n\
         M3FaceRec *m3_open_face(void) {\n\
             M3FaceRec *f = (M3FaceRec *)malloc(sizeof(*f));\n\
             f->family_name = \"JetBrainsMono\";\n\
             f->num_sizes = 2;\n\
             f->available_sizes = g_sizes;\n\
             f->bitmap.width = 2; f->bitmap.rows = 2; f->bitmap.buffer = g_pixels;\n\
             return f;\n\
         }\n\
         void m3_close_face(M3FaceRec *face) { free(face); }\n\
         M3FontSet *m3_open_fontset(void) {\n\
             M3FontSet *fs = (M3FontSet *)malloc(sizeof(*fs));\n\
             fs->nfont = 2;\n\
             fs->fonts = g_pats;\n\
             return fs;\n\
         }\n\
         void m3_close_fontset(M3FontSet *fs) { free(fs); }\n\
         int32_t m3_pattern_score(M3Pattern *pat) { return pat->score; }\n\
         M3Drm *m3_open_drm(void) {\n\
             M3Drm *d = (M3Drm *)malloc(sizeof(*d));\n\
             d->count_connectors = 2; d->connectors = g_conns;\n\
             d->count_modes = 1; d->modes = g_modes;\n\
             return d;\n\
         }\n\
         void m3_close_drm(M3Drm *drm) { free(drm); }\n\
         M3Buf *m3_open_buf(int32_t empty) {\n\
             M3Buf *b = (M3Buf *)malloc(sizeof(*b));\n\
             b->empty = empty;\n\
             return b;\n\
         }\n\
         void m3_close_buf(M3Buf *buf) { free(buf); }\n\
         const M3GlyphInfo *m3_buf_glyphs(M3Buf *buf, uint32_t *length) {\n\
             if (buf->empty) { *length = 0; return NULL; }\n\
             *length = 2;\n\
             return g_glyphs;\n\
         }\n",
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"m3_app\", version = \"0.1.0\", description = \"m3\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"m3_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"m3\",\n\
                 header = graph.file_from_root(\"native/m3.h\"),\n\
                 provider = graph.file_from_root(\"native/libm3_mock.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = {\n\
                     Face = {\n\
                         destroy = \"m3_close_face\",\n\
                         fields = { \"num_sizes\", \"bitmap\" },\n\
                         string_fields = { \"family_name\" },\n\
                         array_fields = { \"available_sizes\" },\n\
                     },\n\
                     Bitmap = {\n\
                         record = \"M3Bitmap\",\n\
                         fields = { \"width\", \"rows\" },\n\
                         byte_fields = { \"buffer\" },\n\
                     },\n\
                     Pattern = { record = \"M3Pattern\" },\n\
                     FontSet = {\n\
                         destroy = \"m3_close_fontset\",\n\
                         fields = { \"nfont\" },\n\
                         array_fields = { \"fonts\" },\n\
                     },\n\
                     Drm = {\n\
                         destroy = \"m3_close_drm\",\n\
                         fields = { \"count_connectors\", \"count_modes\" },\n\
                         array_fields = { \"connectors\", \"modes\" },\n\
                     },\n\
                     Buf = { destroy = \"m3_close_buf\" },\n\
                 },\n\
                 routines = {\n\
                     m3_open_face = { handle = \"Face\", handle_role = \"produces\" },\n\
                     m3_close_face = { handle = \"Face\", handle_role = \"consumes\" },\n\
                     m3_open_fontset = { handle = \"FontSet\", handle_role = \"produces\" },\n\
                     m3_close_fontset = { handle = \"FontSet\", handle_role = \"consumes\" },\n\
                     m3_pattern_score = { handle = \"Pattern\", handle_role = \"borrows\" },\n\
                     m3_open_drm = { handle = \"Drm\", handle_role = \"produces\" },\n\
                     m3_close_drm = { handle = \"Drm\", handle_role = \"consumes\" },\n\
                     m3_open_buf = { handle = \"Buf\", handle_role = \"produces\" },\n\
                     m3_close_buf = { handle = \"Buf\", handle_role = \"consumes\" },\n\
                     m3_buf_glyphs = {\n\
                         handle = \"Buf\",\n\
                         handle_role = \"borrows\",\n\
                         borrowed_array_length = \"length\",\n\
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
         use m3: pkg = {\"m3\"};\n\n\
         pro[] main(): int = {\n\
             var face: m3::Face = m3::m3_open_face();\n\
             var fam: str = m3::Face_family_name([bor]face);\n\
             var sz1: m3::M3BitmapSize = m3::Face_available_sizes_at([bor]face, 1);\n\
             var bm: m3::Bitmap = m3::Face_bitmap([bor]face);\n\
             var px: vec[u8] = m3::Bitmap_buffer([bor]bm, 4);\n\
             var p0v: int = .widen(px[0]);\n\
             var p1v: int = .widen(px[1]);\n\
             var p2v: int = .widen(px[2]);\n\
             var p3v: int = .widen(px[3]);\n\
             var px_sum: int = p0v + p1v + p2v + p3v;\n\
             m3::m3_close_face([mov]face);\n\
             var fs: m3::FontSet = m3::m3_open_fontset();\n\
             var[mut] pat0_score: int = 0;\n\
             var[mut] pat1_nil: int = 0;\n\
             var p0: opt[m3::Pattern] = m3::FontSet_fonts_at([bor]fs, 0);\n\
             when (p0) {\n\
                 on (p) { pat0_score = .widen(m3::m3_pattern_score([bor]p)); }\n\
                 * {}\n\
             };\n\
             var p1: opt[m3::Pattern] = m3::FontSet_fonts_at([bor]fs, 1);\n\
             when (p1) {\n\
                 on (_) {}\n\
                 * { pat1_nil = 1; }\n\
             };\n\
             m3::m3_close_fontset([mov]fs);\n\
             var drm: m3::Drm = m3::m3_open_drm();\n\
             var c1: u32 = m3::Drm_connectors_at([bor]drm, 1);\n\
             var mode0: m3::M3Mode = m3::Drm_modes_at([bor]drm, 0);\n\
             m3::m3_close_drm([mov]drm);\n\
             var b_full: m3::Buf = m3::m3_open_buf(0);\n\
             var glyphs: vec[m3::M3GlyphInfo] = m3::m3_buf_glyphs([bor]b_full);\n\
             m3::m3_close_buf([mov]b_full);\n\
             var b_empty: m3::Buf = m3::m3_open_buf(1);\n\
             var empty_g: vec[m3::M3GlyphInfo] = m3::m3_buf_glyphs([bor]b_empty);\n\
             m3::m3_close_buf([mov]b_empty);\n\
             std::io::echo_str(\n\
                 \"m3:\" + fam + \":\" + .int_to_str(.widen(sz1.height))\n\
                 + \":\" + .int_to_str(px_sum) + \":\" + .int_to_str(pat0_score)\n\
                 + \":\" + .int_to_str(pat1_nil) + \":\" + .int_to_str(.widen(c1))\n\
                 + \":\" + .int_to_str(.widen(mode0.hdisplay))\n\
                 + \":\" + .int_to_str(.len(glyphs)) + \":\" + .int_to_str(.widen(glyphs[1].codepoint))\n\
                 + \":\" + .int_to_str(.len(empty_g))\n\
             );\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
    assert!(
        ok,
        "m3 struct fields and borrowed arrays test should succeed:\n{output}"
    );
    assert!(
        output
            .lines()
            .any(|l| l.trim() == "m3:JetBrainsMono:24:100:77:1:202:1920:2:66:0"),
        "expected 'm3:JetBrainsMono:24:100:77:1:202:1920:2:66:0':\n{output}"
    );
}

#[test]
fn m4_out_string_and_unsigned_char_strings() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_m4_out_string");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("m4.h"),
        "#include <stdint.h>\n\
         typedef unsigned char FcChar8;\n\
         typedef struct FcPat FcPat;\n\
         FcPat *fc_name_parse(const FcChar8 *name);\n\
         void fc_pat_destroy(FcPat *pat);\n\
         int32_t fc_pat_get_string(const FcPat *pat, const char *object, int32_t n, FcChar8 **s);\n",
    )
    .expect("m4.h");

    build_shared_lib(
        &cc,
        &native,
        "m4",
        "libm4_mock.so.1",
        "#include <stdint.h>\n\
         #include <stdlib.h>\n\
         #include <string.h>\n\
         #include \"m4.h\"\n\
         struct FcPat { char name[64]; };\n\
         FcPat *fc_name_parse(const FcChar8 *name) {\n\
             FcPat *p = (FcPat *)malloc(sizeof(*p));\n\
             strncpy(p->name, (const char *)name, sizeof(p->name) - 1);\n\
             p->name[sizeof(p->name) - 1] = '\\0';\n\
             return p;\n\
         }\n\
         void fc_pat_destroy(FcPat *pat) { free(pat); }\n\
         int32_t fc_pat_get_string(const FcPat *pat, const char *object, int32_t n, FcChar8 **s) {\n\
             if (n != 0 || strcmp(object, \"file\") != 0) return 1;\n\
             *s = (FcChar8 *)pat->name;\n\
             return 0;\n\
         }\n",
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"m4_app\", version = \"0.1.0\", description = \"m4\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"m4_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"fc\",\n\
                 header = graph.file_from_root(\"native/m4.h\"),\n\
                 provider = graph.file_from_root(\"native/libm4_mock.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = { FcPat = { destroy = \"fc_pat_destroy\" } },\n\
                 routines = {\n\
                     fc_name_parse = { handle = \"FcPat\", handle_role = \"produces\", string = { \"name\" } },\n\
                     fc_pat_destroy = { handle = \"FcPat\", handle_role = \"consumes\" },\n\
                     fc_pat_get_string = {\n\
                         error = \"status\",\n\
                         status_ok = { 0 },\n\
                         status_error = { 1, 2 },\n\
                         out = \"s\",\n\
                         out_string = true,\n\
                         handle = \"FcPat\",\n\
                         handle_role = \"borrows\",\n\
                         string = { \"object\" },\n\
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
         use fc: pkg = {\"fc\"};\n\n\
         pro[] main(): int = {\n\
             var font_name: str = \"/usr/share/fonts/mono.ttf\";\n\
             var pat: fc::FcPat = fc::fc_name_parse([bor]font_name);\n\
             var key_ok: str = \"file\";\n\
             var key_bad: str = \"missing\";\n\
             var found: str = fc::fc_pat_get_string([bor]pat, [bor]key_ok, 0) || \"err\";\n\
             var missed: str = fc::fc_pat_get_string([bor]pat, [bor]key_bad, 0) || \"notfound\";\n\
             fc::fc_pat_destroy([mov]pat);\n\
             std::io::echo_str(\"m4:\" + found + \":\" + missed);\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
    assert!(ok, "m4 out_string test should succeed:\n{output}");
    assert!(
        output
            .lines()
            .any(|l| l.trim() == "m4:/usr/share/fonts/mono.ttf:notfound"),
        "expected 'm4:/usr/share/fonts/mono.ttf:notfound':\n{output}"
    );
}

#[test]
fn m5_offset_ptr_passes_integer_byte_offsets() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_m5_offset_ptr");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("m5.h"),
        "#include <stdint.h>\n\
         typedef void (*m5_proc_fn)(void);\n\
         int32_t gl_attrib_ipointer(uint32_t idx, int32_t size, uint32_t ty, int32_t stride, const void *pointer);\n\
         m5_proc_fn m5_get_proc(const char *name);\n\
         int32_t gl_ext_attrib_ptr(uint32_t idx, const void *pointer);\n",
    )
    .expect("m5.h");

    build_shared_lib(
        &cc,
        &native,
        "m5",
        "libm5_mock.so.1",
        "#include <stdint.h>\n\
         #include <string.h>\n\
         #include \"m5.h\"\n\
         int32_t gl_attrib_ipointer(uint32_t idx, int32_t size, uint32_t ty, int32_t stride, const void *pointer) {\n\
             (void)size; (void)ty;\n\
             return (int32_t)(idx * 100 + (uint32_t)stride + (uintptr_t)pointer);\n\
         }\n\
         static int32_t gl_ext_attrib_ptr_impl(uint32_t idx, const void *pointer) {\n\
             return (int32_t)(idx * 10 + (uintptr_t)pointer);\n\
         }\n\
         m5_proc_fn m5_get_proc(const char *name) {\n\
             if (strcmp(name, \"gl_ext_attrib_ptr\") == 0) return (m5_proc_fn)gl_ext_attrib_ptr_impl;\n\
             return NULL;\n\
         }\n",
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"m5_app\", version = \"0.1.0\", description = \"m5\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"m5_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"gl\",\n\
                 header = graph.file_from_root(\"native/m5.h\"),\n\
                 provider = graph.file_from_root(\"native/libm5_mock.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 routines = {\n\
                     gl_attrib_ipointer = { offset_ptr = { \"pointer\" } },\n\
                     m5_get_proc = { string = { \"name\" } },\n\
                     gl_ext_attrib_ptr = { loader = \"m5_get_proc\", offset_ptr = { \"pointer\" } },\n\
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
         use gl: pkg = {\"gl\"};\n\n\
         pro[] main(): int = {\n\
             var r0: int[32] = gl::gl_attrib_ipointer(1, 4, 5126, 32, 0);\n\
             var r1: int[32] = gl::gl_attrib_ipointer(2, 4, 5126, 32, 16);\n\
             var r2: int[32] = gl::gl_ext_attrib_ptr(3, 24);\n\
             std::io::echo_str(\n\
                 \"m5:\" + .int_to_str(.widen(r0)) + \":\" + .int_to_str(.widen(r1))\n\
                 + \":\" + .int_to_str(.widen(r2))\n\
             );\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
    assert!(ok, "m5 offset_ptr test should succeed:\n{output}");
    assert!(
        output.lines().any(|l| l.trim() == "m5:132:248:54"),
        "expected 'm5:132:248:54':\n{output}"
    );
}

#[test]
fn term2_m0_m3_borrow_observing_when_and_void_handle_domains() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_term2_m0_m3");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("egl_mock.h"),
        "#include <stdint.h>\n\
         typedef void *MockDisplay;\n\
         typedef void *MockContext;\n\
         typedef void *MockImage;\n\
         typedef struct mock_rec mock_rec;\n\
         MockDisplay mock_open_dpy(int32_t seed);\n\
         MockContext mock_create_ctx(MockDisplay dpy, int32_t tag);\n\
         MockImage mock_create_img(MockDisplay dpy, MockContext ctx);\n\
         int32_t mock_img_val(MockImage img);\n\
         void mock_destroy_img(MockDisplay dpy, MockImage img);\n\
         void mock_destroy_ctx(MockDisplay dpy, MockContext ctx);\n\
         void mock_close_dpy(MockDisplay dpy);\n\
         mock_rec *mock_rec_new(int32_t v);\n\
         int32_t mock_rec_get(mock_rec *r);\n\
         void mock_rec_free(mock_rec *r);\n",
    )
    .expect("egl_mock.h");

    build_shared_lib(
        &cc,
        &native,
        "egl_mock",
        "libegl_mock.so.1",
        "#include <stdint.h>\n\
         #include <stdlib.h>\n\
         struct mock_rec { int32_t v; };\n\
         typedef struct { int32_t v; } Obj;\n\
         void *mock_open_dpy(int32_t seed) {\n\
             if (seed <= 0) return NULL;\n\
             Obj *o = (Obj *)malloc(sizeof(Obj)); o->v = seed; return o;\n\
         }\n\
         void *mock_create_ctx(void *dpy, int32_t tag) {\n\
             Obj *o = (Obj *)malloc(sizeof(Obj)); o->v = ((Obj *)dpy)->v + tag; return o;\n\
         }\n\
         void *mock_create_img(void *dpy, void *ctx) {\n\
             Obj *o = (Obj *)malloc(sizeof(Obj)); o->v = ((Obj *)dpy)->v + ((Obj *)ctx)->v; return o;\n\
         }\n\
         int32_t mock_img_val(void *img) { return ((Obj *)img)->v; }\n\
         void mock_destroy_img(void *dpy, void *img) { (void)dpy; free(img); }\n\
         void mock_destroy_ctx(void *dpy, void *ctx) { (void)dpy; free(ctx); }\n\
         void mock_close_dpy(void *dpy) { free(dpy); }\n\
         struct mock_rec *mock_rec_new(int32_t v) {\n\
             struct mock_rec *r = (struct mock_rec *)malloc(sizeof(*r)); r->v = v; return r;\n\
         }\n\
         int32_t mock_rec_get(struct mock_rec *r) { return r->v; }\n\
         void mock_rec_free(struct mock_rec *r) { free(r); }\n",
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"m0m3_app\", version = \"0.1.0\", description = \"m0m3\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"m0m3_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"api\",\n\
                 header = graph.file_from_root(\"native/egl_mock.h\"),\n\
                 provider = graph.file_from_root(\"native/libegl_mock.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = {\n\
                     Obj = {\n\
                         void_handle = true,\n\
                         produces_nullable = { \"mock_open_dpy\", \"mock_create_ctx\", \"mock_create_img\" },\n\
                         borrows = { \"mock_img_val\", \"mock_close_dpy\" },\n\
                     },\n\
                     Rec = {\n\
                         record = \"mock_rec\",\n\
                         produces_nullable = { \"mock_rec_new\" },\n\
                         borrows = { \"mock_rec_get\", \"mock_rec_free\" },\n\
                     },\n\
                 },\n\
                 routines = {\n\
                     mock_create_ctx = { handle_borrows = { \"dpy\" } },\n\
                     mock_create_img = { handle_borrows = { \"dpy\", \"ctx\" } },\n\
                     mock_destroy_img = { handle_borrows = { \"dpy\", \"img\" } },\n\
                     mock_destroy_ctx = { handle_borrows = { \"dpy\", \"ctx\" } },\n\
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
         use api: pkg = {\"api\"};\n\n\
         typ Gpu: rec = {\n\
             dpy: opt[api::Obj],\n\
             ctx: opt[api::Obj],\n\
             img: opt[api::Obj],\n\
             rec_h: opt[api::Rec],\n\
             reads: int,\n\
         };\n\n\
         pro read_const(g[bor]: Gpu): int = {\n\
             var[mut] out: int = 0;\n\
             when (g.img) {\n\
                 on (im) { var iv: int = .widen(api::mock_img_val([bor]im)); out = out + iv; }\n\
                 * {}\n\
             };\n\
             when (g.rec_h) {\n\
                 on (r) { var rv: int = .widen(api::mock_rec_get([bor]r)); out = out + rv; }\n\
                 * {}\n\
             };\n\
             return out;\n\
         };\n\n\
         pro read_and_bump(g[mut, bor]: Gpu): int = {\n\
             var[mut] v: int = 0;\n\
             when (g.img) {\n\
                 on (im) { v = .widen(api::mock_img_val([bor]im)); }\n\
                 * {}\n\
             };\n\
             g.reads = g.reads + 1;\n\
             return v;\n\
         };\n\n\
         pro cleanup(g[mut, bor]: Gpu): non = {\n\
             when (g.dpy) {\n\
                 on (d) {\n\
                     when (g.img) {\n\
                         on (im) { api::mock_destroy_img([bor]d, [bor]im); }\n\
                         * {}\n\
                     };\n\
                     when (g.ctx) {\n\
                         on (c) { api::mock_destroy_ctx([bor]d, [bor]c); }\n\
                         * {}\n\
                     };\n\
                     api::mock_close_dpy([bor]d);\n\
                 }\n\
                 * {}\n\
             };\n\
             when (g.rec_h) {\n\
                 on (r) { api::mock_rec_free([bor]r); }\n\
                 * {}\n\
             };\n\
             return;\n\
         };\n\n\
         pro[] main(): int = {\n\
             var[mut] g: Gpu = {\n\
                 dpy = api::mock_open_dpy(10),\n\
                 ctx = nil,\n\
                 img = nil,\n\
                 rec_h = api::mock_rec_new(7),\n\
                 reads = 0,\n\
             };\n\
             when (g.dpy) {\n\
                 on (d) {\n\
                     var c: opt[api::Obj] = api::mock_create_ctx([bor]d, 5);\n\
                     g.ctx = c;\n\
                 }\n\
                 * {}\n\
             };\n\
             when (g.dpy) {\n\
                 on (d) {\n\
                     when (g.ctx) {\n\
                         on (c) {\n\
                             var im: opt[api::Obj] = api::mock_create_img([bor]d, [bor]c);\n\
                             g.img = im;\n\
                         }\n\
                         * {}\n\
                     };\n\
                 }\n\
                 * {}\n\
             };\n\
             var a: int = read_const([bor]g);\n\
             var b: int = read_and_bump([mut, bor]g);\n\
             cleanup([mut, bor]g);\n\
             std::io::echo_str(\n\
                 \"m0m3:\" + .int_to_str(a) + \":\" + .int_to_str(b) + \":\" + .int_to_str(g.reads)\n\
             );\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
    assert!(ok, "term2 m0/m3 test should succeed:\n{output}");
    assert!(
        output.lines().any(|l| l.trim() == "m0m3:32:25:1"),
        "expected 'm0m3:32:25:1':\n{output}"
    );
}

#[test]
fn term2_m1_m2_m4_extra_headers_pass_null_pp_and_fd_bridge() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_term2_m1_m2_m4");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("base.h"),
        "#include <stdint.h>\n\
         typedef void (*mock_proc_fn)(void);\n\
         typedef void *MockImg;\n\
         typedef struct OpaqueCharset OpaqueCharset;\n\
         MockImg base_make_img(int32_t v);\n\
         void base_free_img(MockImg img);\n\
         mock_proc_fn base_get_proc(const char *name);\n\
         int32_t base_probe_pp(OpaqueCharset **out_opt, int32_t tag);\n",
    )
    .expect("base.h");

    std::fs::write(
        native.join("ext.h"),
        "#include <stdint.h>\n\
         typedef int32_t (*PFNEXTUSEIMGPROC)(void *img, int32_t add);\n",
    )
    .expect("ext.h");

    build_shared_lib(
        &cc,
        &native,
        "combo",
        "libcombo_mock.so.1",
        "#include <stdint.h>\n\
         #include <stdlib.h>\n\
         #include <string.h>\n\
         #include \"base.h\"\n\
         void *base_make_img(int32_t v) {\n\
             int32_t *p = (int32_t *)malloc(sizeof(int32_t)); *p = v; return p;\n\
         }\n\
         void base_free_img(void *img) { free(img); }\n\
         int32_t base_probe_pp(OpaqueCharset **out_opt, int32_t tag) {\n\
             return out_opt == NULL ? tag + 100 : -1;\n\
         }\n\
         static int32_t ext_use_img_impl(void *img, int32_t add) {\n\
             return (*(int32_t *)img) + add;\n\
         }\n\
         mock_proc_fn base_get_proc(const char *name) {\n\
             if (strcmp(name, \"extUseImg\") == 0) return (mock_proc_fn)ext_use_img_impl;\n\
             return NULL;\n\
         }\n",
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"m2m4_app\", version = \"0.1.0\", description = \"m2m4\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"m2m4_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"combo\",\n\
                 header = graph.file_from_root(\"native/base.h\"),\n\
                 extra_headers = { graph.file_from_root(\"native/ext.h\") },\n\
                 provider = graph.file_from_root(\"native/libcombo_mock.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = {\n\
                     Img = {\n\
                         void_handle = true,\n\
                         produces_nullable = { \"base_make_img\" },\n\
                         borrows = { \"base_free_img\", \"extUseImg\" },\n\
                     },\n\
                 },\n\
                 routines = {\n\
                     base_get_proc = { string = { \"name\" } },\n\
                     base_probe_pp = { pass_null = { \"out_opt\" } },\n\
                     extUseImg = { loader = \"base_get_proc\" },\n\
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
         use combo: pkg = {\"combo\"};\n\n\
         pro[] main(): int = {\n\
             var pp: int = .widen(combo::base_probe_pp(7));\n\
             var[mut] ext_v: int = 0;\n\
             var im: opt[combo::Img] = combo::base_make_img(30);\n\
             when (im) {\n\
                 on (h) {\n\
                     ext_v = .widen(combo::extUseImg([bor]h, 12));\n\
                     combo::base_free_img([bor]h);\n\
                 }\n\
                 * {}\n\
             };\n\
             var p: vec[int] = .pipe_open();\n\
             var raw_w: int = std::unix::raw_fd(p[1]);\n\
             var adopted: int = std::unix::adopt_fd(raw_w);\n\
             var[mut] fd_ok: int = 0;\n\
             if (raw_w >= 3 and adopted >= 100 and adopted != p[1]) {\n\
                 fd_ok = 1;\n\
             };\n\
             std::unix::close(adopted);\n\
             std::unix::close(p[0]);\n\
             std::unix::close(p[1]);\n\
             std::io::echo_str(\n\
                 \"m1m2m4:\" + .int_to_str(pp) + \":\" + .int_to_str(ext_v) + \":\" + .int_to_str(fd_ok)\n\
             );\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
    assert!(ok, "term2 m1/m2/m4 test should succeed:\n{output}");
    assert!(
        output.lines().any(|l| l.trim() == "m1m2m4:107:42:1"),
        "expected 'm1m2m4:107:42:1':\n{output}"
    );
}

#[test]
fn term2_m5_kept_callback_table_with_return_keeper() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_term2_m5");
    let root = fixture.path().join("app");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        native.join("seat_mock.h"),
        "#include <stdint.h>\n\
         struct mock_seat;\n\
         struct mock_seat_listener {\n\
             void (*enable_seat)(struct mock_seat *seat, void *userdata);\n\
             void (*disable_seat)(struct mock_seat *seat, void *userdata);\n\
         };\n\
         struct mock_seat *mock_open_seat(const struct mock_seat_listener *listener, void *userdata);\n\
         int32_t mock_dispatch_seat(struct mock_seat *seat);\n\
         void mock_close_seat(struct mock_seat *seat);\n",
    )
    .expect("seat_mock.h");

    build_shared_lib(
        &cc,
        &native,
        "seat_mock",
        "libseat_mock.so.1",
        "#include <stdint.h>\n\
         #include <stdlib.h>\n\
         #include \"seat_mock.h\"\n\
         struct mock_seat {\n\
             const struct mock_seat_listener *listener;\n\
             void *userdata;\n\
         };\n\
         struct mock_seat *mock_open_seat(const struct mock_seat_listener *listener, void *userdata) {\n\
             struct mock_seat *s = (struct mock_seat *)malloc(sizeof(*s));\n\
             s->listener = listener;\n\
             s->userdata = userdata;\n\
             return s;\n\
         }\n\
         int32_t mock_dispatch_seat(struct mock_seat *seat) {\n\
             seat->listener->enable_seat(seat, seat->userdata);\n\
             seat->listener->disable_seat(seat, seat->userdata);\n\
             return 2;\n\
         }\n\
         void mock_close_seat(struct mock_seat *seat) { free(seat); }\n",
    );

    std::fs::write(
        root.join("build.fol"),
        "pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"m5_seat_app\", version = \"0.1.0\", description = \"m5\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"m5_seat_app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             app.add_c_import({\n\
                 alias = \"seat\",\n\
                 header = graph.file_from_root(\"native/seat_mock.h\"),\n\
                 provider = graph.file_from_root(\"native/libseat_mock.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = {\n\
                     Seat = {\n\
                         record = \"mock_seat\",\n\
                         produces_nullable = { \"mock_open_seat\" },\n\
                         borrows = { \"mock_dispatch_seat\", \"mock_close_seat\" },\n\
                     },\n\
                 },\n\
                 routines = {\n\
                     mock_open_seat = {\n\
                         callback_table = \"listener\",\n\
                         callback = { \"enable_seat\", \"disable_seat\" },\n\
                         callback_context = \"userdata\",\n\
                         callback_kept_by = \"return\",\n\
                     },\n\
                     mock_close_seat = {\n\
                         releases_kept = \"seat\",\n\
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
         use seat: pkg = {\"seat\"};\n\n\
         pro[] main(): int = {\n\
             var counter: int = .atomic_new(0);\n\
             var[mut] rc: int = 0;\n\
             var opened: opt[seat::Seat] = seat::mock_open_seat(\n\
                 pro(s: seat::Seat[bor])[counter[cpy]] = {\n\
                     .atomic_add(counter, 10);\n\
                     return;\n\
                 },\n\
                 pro(s: seat::Seat[bor])[counter[cpy]] = {\n\
                     .atomic_add(counter, 3);\n\
                     return;\n\
                 }\n\
             );\n\
             when (opened) {\n\
                 on (s) {\n\
                     rc = .widen(seat::mock_dispatch_seat([bor]s));\n\
                     seat::mock_close_seat([bor]s);\n\
                 }\n\
                 * {}\n\
             };\n\
             var total: int = .atomic_load(counter);\n\
             std::io::echo_str(\"m5seat:\" + .int_to_str(rc) + \":\" + .int_to_str(total));\n\
             return 0;\n\
         };\n",
    )
    .expect("src/main.fol");

    let (ok, output) = run_folc(&root, &cc, &temp, Some(&native), &["code", "run"]);
    assert!(
        ok,
        "term2 m5 kept callback_table test should succeed:\n{output}"
    );
    assert!(
        output.lines().any(|l| l.trim() == "m5seat:2:13"),
        "expected 'm5seat:2:13':\n{output}"
    );
}
