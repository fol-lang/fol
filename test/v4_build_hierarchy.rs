//! End-to-end tests for FOR_TERM_2 milestones M1-M3:
//! - M1: hierarchical `build.fol` modules (`use ...: loc`) and handle-typed helper params
//! - M2: handle-grouped C-import shorthand (`borrows`, `produces`, `produces_nullable`, `consumes`)
//! - M3: reusable C-binding package exports (`build.export_c_import` + `app.use_c_import`)

use fol_testkit::{c_compiler, interop_gcc, interop_temp};
use std::path::{Path, PathBuf};
use std::process::Command;

fn store_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lang/library")
}

fn require_toolchain() -> Option<(String, PathBuf)> {
    Some((interop_gcc()?, interop_temp()?))
}

fn build_shared_lib(cc: &str, dir: &Path, name: &str, soname: &str, source: &str) -> PathBuf {
    let c_path = dir.join(format!("{name}.c"));
    let so_path = dir.join(soname);
    std::fs::write(&c_path, source).expect("write C source");
    let link_cc = c_compiler().unwrap_or_else(|| cc.to_string());
    let output = Command::new(&link_cc)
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
fn m1_m2_m3_reusable_c_binding_package_builds_and_runs() {
    let Some((cc, temp)) = require_toolchain() else {
        fol_testkit::skip("no C compiler available");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_build_hierarchy_m1_m2_m3");
    let provider_root = fixture.path().join("widget_sys");
    let provider_native = provider_root.join("native");
    std::fs::create_dir_all(&provider_native).expect("provider native dir");
    std::fs::create_dir_all(provider_root.join("build")).expect("provider build dir");
    std::fs::create_dir_all(provider_root.join("src")).expect("provider src dir");

    std::fs::write(
        provider_native.join("widget.h"),
        "#include <stdint.h>\n\
         typedef struct widget_ctx widget_ctx;\n\
         widget_ctx *widget_open(int32_t seed);\n\
         int32_t widget_add(widget_ctx *ctx, int32_t delta);\n\
         void widget_close(widget_ctx *ctx);\n",
    )
    .expect("widget.h");

    build_shared_lib(
        &cc,
        &provider_native,
        "widget",
        "libwidget_mock.so.1",
        "#include <stdint.h>\n\
         #include <stdlib.h>\n\
         struct widget_ctx { int32_t value; };\n\
         struct widget_ctx *widget_open(int32_t seed) {\n\
             if (seed < 0) return NULL;\n\
             struct widget_ctx *ctx = (struct widget_ctx *)malloc(sizeof(*ctx));\n\
             ctx->value = seed;\n\
             return ctx;\n\
         }\n\
         int32_t widget_add(struct widget_ctx *ctx, int32_t delta) {\n\
             ctx->value += delta;\n\
             return ctx->value;\n\
         }\n\
         void widget_close(struct widget_ctx *ctx) { free(ctx); }\n",
    );

    std::fs::write(
        provider_root.join("src/lib.fol"),
        "fun[] version(): int = { return 1; };\n",
    )
    .expect("provider lib.fol");

    std::fs::write(
        provider_root.join("build/api.fol"),
        "pro[] export_widget(): non = {\n\
             var build = .build();\n\
             var graph = build.graph();\n\
             build.export_c_import({\n\
                 alias = \"widget\",\n\
                 header = graph.file_from_root(\"native/widget.h\"),\n\
                 provider = graph.file_from_root(\"native/libwidget_mock.so.1\"),\n\
                 provider_kind = \"dynamic\",\n\
                 system_headers = \"host\",\n\
                 default_error = \"infallible\",\n\
                 handles = {\n\
                     Widget = {\n\
                         destroy = \"widget_close\",\n\
                         produces_nullable = { \"widget_open\" },\n\
                         borrows = { \"widget_add\" },\n\
                         consumes = { \"widget_close\" },\n\
                     },\n\
                 },\n\
             });\n\
             return;\n\
         };\n",
    )
    .expect("provider build/api.fol");

    std::fs::write(
        provider_root.join("build.fol"),
        "use api: loc = { \"build/api\" };\n\
         pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"widget_sys\", version = \"0.1.0\", description = \"widget\", license = \"MIT\" });\n\
             api::export_widget();\n\
             return;\n\
         };\n",
    )
    .expect("provider build.fol");

    let app_root = fixture.path().join("app");
    std::fs::create_dir_all(app_root.join("build")).expect("app build dir");
    std::fs::create_dir_all(app_root.join("src")).expect("app src dir");

    std::fs::write(
        app_root.join("build/deps.fol"),
        "pro[] attach(app: Artifact, wsys: Dependency): non = {\n\
             app.use_c_import(wsys, \"widget\");\n\
             app.use_c_import({ dep = wsys, name = \"widget\", alias = \"widget_alt\" });\n\
             return;\n\
         };\n",
    )
    .expect("app build/deps.fol");

    std::fs::write(
        app_root.join("build.fol"),
        "use deps: loc = { \"build/deps\" };\n\
         pro[] build(): non = {\n\
             var build = .build();\n\
             build.meta({ name = \"app\", version = \"0.1.0\", description = \"app\", license = \"MIT\" });\n\
             build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n\
             var wsys = build.add_dep({ alias = \"widget_sys\", source = \"loc\", target = \"../widget_sys\" });\n\
             var graph = build.graph();\n\
             var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n\
             deps::attach(app, wsys);\n\
             graph.install(app);\n\
             graph.add_run(app);\n\
             return;\n\
         };\n",
    )
    .expect("app build.fol");

    std::fs::write(
        app_root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\
         use widget: pkg = {\"widget\"};\n\
         use widget_alt: pkg = {\"widget_alt\"};\n\n\
         pro[] main(): int = {\n\
             var[mut] bad_seen: int = 0;\n\
             var bad: opt[widget::Widget] = widget::widget_open(-1);\n\
             when (bad) {\n\
                 on (w) { widget::widget_close([mov]w); }\n\
                 * { bad_seen = 1; }\n\
             };\n\
             var[mut] v1: int = 0;\n\
             var ok: opt[widget::Widget] = widget::widget_open(10);\n\
             when (ok) {\n\
                 on (w) {\n\
                     v1 = .widen(widget::widget_add([bor]w, 32));\n\
                     widget::widget_close([mov]w);\n\
                 }\n\
                 * {}\n\
             };\n\
             var[mut] v2: int = 0;\n\
             var alt: opt[widget_alt::Widget] = widget_alt::widget_open(70);\n\
             when (alt) {\n\
                 on (w) {\n\
                     v2 = .widen(widget_alt::widget_add([bor]w, 30));\n\
                     widget_alt::widget_close([mov]w);\n\
                 }\n\
                 * {}\n\
             };\n\
             std::io::echo_str(\n\
                 \"widget:\" + .int_to_str(bad_seen) + \":\" + .int_to_str(v1) + \":\" + .int_to_str(v2)\n\
             );\n\
             return 0;\n\
         };\n",
    )
    .expect("app src/main.fol");

    let (bind_ok, bind_out) = run_folc(
        &app_root,
        &cc,
        &temp,
        Some(&provider_native),
        &["tool", "bind", "c"],
    );
    assert!(bind_ok, "folc tool bind c should succeed:\n{bind_out}");

    let (check_ok, check_out) = run_folc(
        &app_root,
        &cc,
        &temp,
        Some(&provider_native),
        &["code", "check", "--frozen-abi"],
    );
    assert!(
        check_ok,
        "folc code check --frozen-abi should succeed:\n{check_out}"
    );

    let (run_ok, run_out) = run_folc(
        &app_root,
        &cc,
        &temp,
        Some(&provider_native),
        &["code", "run"],
    );
    assert!(run_ok, "folc code run should succeed:\n{run_out}");
    assert!(
        run_out.lines().any(|l| l.trim() == "widget:1:42:100"),
        "expected 'widget:1:42:100':\n{run_out}"
    );
}

#[test]
fn m1_m2_term_scale_build_hierarchy_evaluates_all_thirteen_c_imports() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_term_scale_hierarchy");
    let root = fixture.path().join("term");
    std::fs::create_dir_all(root.join("build")).expect("build dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");

    std::fs::write(
        root.join("build/codecs.fol"),
        concat!(
            "pro[] attach(app: Artifact): non = {\n",
            "    var graph = .build().graph();\n",
            "    var zlib = graph.pkg_config(\"zlib\");\n",
            "    app.add_c_import({\n",
            "        alias = \"zlib\",\n",
            "        header = zlib.header(\"zlib.h\"),\n",
            "        provider = zlib.library(),\n",
            "    });\n",
            "    var tjpeg = graph.pkg_config(\"libturbojpeg\");\n",
            "    app.add_c_import({\n",
            "        alias = \"tjpeg\",\n",
            "        header = tjpeg.header(\"turbojpeg.h\"),\n",
            "        provider = tjpeg.library(),\n",
            "        default_error = \"infallible\",\n",
            "        handles = {\n",
            "            Tj = {\n",
            "                destroy = \"tjDestroy\",\n",
            "                produces_nullable = { \"tjInitDecompress\" },\n",
            "                borrows = { \"tjDecompressHeader3\", \"tjDecompress2\" },\n",
            "                consumes = { \"tjDestroy\" },\n",
            "            },\n",
            "        },\n",
            "    });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("codecs.fol");

    std::fs::write(
        root.join("build/fonts.fol"),
        concat!(
            "pro[] attach(app: Artifact): non = {\n",
            "    var graph = .build().graph();\n",
            "    var ft = graph.pkg_config(\"freetype2\");\n",
            "    app.add_c_import({\n",
            "        alias = \"ft\",\n",
            "        header = ft.header(\"ft2build.h\"),\n",
            "        provider = ft.library(),\n",
            "        default_error = \"infallible\",\n",
            "        handles = {\n",
            "            FtFace = { record = \"FT_FaceRec_\", destroy = \"FT_Done_Face\", borrows = { \"FT_Set_Pixel_Sizes\", \"FT_Load_Glyph\" }, consumes = { \"FT_Done_Face\" } },\n",
            "        },\n",
            "    });\n",
            "    var fc = graph.pkg_config(\"fontconfig\");\n",
            "    app.add_c_import({\n",
            "        alias = \"fc\",\n",
            "        header = fc.header(\"fontconfig/fontconfig.h\"),\n",
            "        provider = fc.library(),\n",
            "        default_error = \"infallible\",\n",
            "        handles = {\n",
            "            FcPat = { record = \"_FcPattern\", destroy = \"FcPatternDestroy\", produces_nullable = { \"FcNameParse\" }, consumes = { \"FcPatternDestroy\" } },\n",
            "        },\n",
            "    });\n",
            "    var hb = graph.pkg_config(\"harfbuzz\");\n",
            "    app.add_c_import({\n",
            "        alias = \"hb\",\n",
            "        header = hb.header(\"hb.h\"),\n",
            "        provider = hb.library(),\n",
            "        default_error = \"infallible\",\n",
            "        handles = {\n",
            "            HbBuf = { record = \"hb_buffer_t\", destroy = \"hb_buffer_destroy\", produces_nullable = { \"hb_buffer_create\" }, borrows = { \"hb_buffer_get_length\" }, consumes = { \"hb_buffer_destroy\" } },\n",
            "        },\n",
            "    });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("fonts.fol");

    std::fs::write(
        root.join("build/input.fol"),
        concat!(
            "pro[] attach(app: Artifact): non = {\n",
            "    var graph = .build().graph();\n",
            "    var xkb = graph.pkg_config(\"xkbcommon\");\n",
            "    app.add_c_import({\n",
            "        alias = \"xkb\",\n",
            "        header = xkb.header(\"xkbcommon/xkbcommon.h\"),\n",
            "        provider = xkb.library(),\n",
            "        default_error = \"infallible\",\n",
            "        handles = {\n",
            "            XkbCtx = { record = \"xkb_context\", destroy = \"xkb_context_unref\", produces_nullable = { \"xkb_context_new\" }, consumes = { \"xkb_context_unref\" } },\n",
            "        },\n",
            "    });\n",
            "    var seat = graph.pkg_config(\"libseat\");\n",
            "    app.add_c_import({\n",
            "        alias = \"seat\",\n",
            "        header = seat.header(\"libseat.h\"),\n",
            "        provider = seat.library(),\n",
            "    });\n",
            "    var udev = graph.pkg_config(\"libudev\");\n",
            "    app.add_c_import({\n",
            "        alias = \"udev\",\n",
            "        header = udev.header(\"libudev.h\"),\n",
            "        provider = udev.library(),\n",
            "        default_error = \"infallible\",\n",
            "        handles = {\n",
            "            Udev = { record = \"udev\", destroy = \"udev_unref\", produces_nullable = { \"udev_new\" }, consumes = { \"udev_unref\" } },\n",
            "        },\n",
            "    });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("input.fol");

    std::fs::write(
        root.join("build/drm.fol"),
        concat!(
            "pro[] attach(app: Artifact): non = {\n",
            "    var graph = .build().graph();\n",
            "    var drm = graph.pkg_config(\"libdrm\");\n",
            "    app.add_c_import({ alias = \"drm\", header = drm.header(\"xf86drmMode.h\"), provider = drm.library() });\n",
            "    app.add_c_import({ alias = \"drmcore\", header = drm.header(\"xf86drm.h\"), provider = drm.library() });\n",
            "    var gbm = graph.pkg_config(\"gbm\");\n",
            "    app.add_c_import({\n",
            "        alias = \"gbm\",\n",
            "        header = gbm.header(\"gbm.h\"),\n",
            "        provider = gbm.library(),\n",
            "        default_error = \"infallible\",\n",
            "        handles = {\n",
            "            GbmDev = { record = \"gbm_device\", destroy = \"gbm_device_destroy\", produces_nullable = { \"gbm_create_device\" }, consumes = { \"gbm_device_destroy\" } },\n",
            "            GbmBo = { record = \"gbm_bo\", destroy = \"gbm_bo_destroy\", produces_nullable = { \"gbm_bo_create\" }, borrows = { \"gbm_bo_get_fd\", \"gbm_bo_get_stride\" }, consumes = { \"gbm_bo_destroy\" } },\n",
            "        },\n",
            "        routines = {\n",
            "            gbm_bo_create = { handle_borrows = { \"gbm\" } },\n",
            "        },\n",
            "    });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("drm.fol");

    std::fs::write(
        root.join("build/gl.fol"),
        concat!(
            "pro[] attach(app: Artifact): non = {\n",
            "    var graph = .build().graph();\n",
            "    var egl = graph.pkg_config(\"egl\");\n",
            "    app.add_c_import({ alias = \"egl\", header = egl.header(\"EGL/egl.h\"), provider = egl.library() });\n",
            "    var gl = graph.pkg_config(\"glesv2\");\n",
            "    app.add_c_import({ alias = \"gl\", header = gl.header(\"GLES2/gl2.h\"), provider = gl.library() });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .expect("gl.fol");

    let build_src = concat!(
        "use codecs: loc = { \"build/codecs\" };\n",
        "use fonts: loc = { \"build/fonts\" };\n",
        "use input: loc = { \"build/input\" };\n",
        "use drm: loc = { \"build/drm\" };\n",
        "use gl: loc = { \"build/gl\" };\n",
        "pro[] build(): non = {\n",
        "    var build = .build();\n",
        "    build.meta({ name = \"term\", version = \"0.1.0\" });\n",
        "    var graph = build.graph();\n",
        "    var app = graph.add_exe({ name = \"term\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
        "    codecs::attach(app);\n",
        "    fonts::attach(app);\n",
        "    input::attach(app);\n",
        "    drm::attach(app);\n",
        "    gl::attach(app);\n",
        "    graph.install(app);\n",
        "    return;\n",
        "};\n",
    );
    let build_path = root.join("build.fol");
    std::fs::write(&build_path, build_src).expect("build.fol");

    let request = fol_package::BuildEvaluationRequest {
        package_root: root.display().to_string(),
        inputs: fol_package::BuildEvaluationInputs {
            working_directory: root.display().to_string(),
            ..fol_package::BuildEvaluationInputs::default()
        },
        operations: Vec::new(),
    };
    let evaluated = fol_package::evaluate_build_source(&request, &build_path, build_src)
        .expect("13-import hierarchical build should evaluate")
        .expect("build should produce operations");

    assert_eq!(evaluated.evaluated.loaded_build_files.len(), 6);
    let aliases = evaluated
        .result
        .graph
        .c_imports()
        .iter()
        .map(|decl| decl.alias.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        aliases,
        vec![
            "zlib", "tjpeg", "ft", "fc", "hb", "xkb", "seat", "udev", "drm", "drmcore", "gbm",
            "egl", "gl"
        ]
    );
    let gbm = evaluated
        .result
        .graph
        .c_imports()
        .iter()
        .find(|decl| decl.alias == "gbm")
        .expect("gbm import");
    let gbm_overlay = gbm.overlay.as_ref().expect("gbm overlay");
    assert_eq!(gbm_overlay.handles().count(), 2);
    assert_eq!(gbm_overlay.routines().count(), 6);
}

/// Writes a package whose program links two chained static libraries.
fn write_chain(root: &Path, extra_links: &str) {
    let files = [
        (
            "build.fol",
            format!(
                r#"pro[] build(): non = {{
    var build = .build();
    build.meta({{ name = "chain", version = "0.1.0", kind = "exe" }});
    build.add_dep({{ alias = "std", source = "internal", target = "standard" }});
    var graph = build.graph();
    var app = graph.add_exe({{ name = "app", root = "src/main.fol", fol_model = "memo" }});
    var mid = graph.add_static_lib({{ name = "mid", root = "mid/lib.fol", fol_model = "memo" }});
    var base = graph.add_static_lib({{ name = "base", root = "base/lib.fol", fol_model = "memo" }});
    mid.link(base);
    app.link(mid);
{extra_links}    graph.install(app);
    graph.install(base);
    graph.add_run(app);
    return;
}};
"#
            ),
        ),
        (
            "base/lib.fol",
            "fun[exp] one(): int = { return 1; };\n".to_string(),
        ),
        (
            "mid/lib.fol",
            "use base: loc = {\"../base\"};\nfun[exp] two(): int = { return base::one() + 1; };\n"
                .to_string(),
        ),
        (
            "src/main.fol",
            r#"use std: pkg = {"std"};
use mid: loc = {"../mid"};
pro[] main(): int = {
    var shown: int = std::io::echo_int(mid::two() + 40);
    return 0;
};
"#
            .to_string(),
        ),
    ];
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

#[test]
fn a_program_builds_the_static_libraries_it_links_first() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_static_chain");
    write_chain(fixture.path(), "");
    let (ok, text) = run_folc(fixture.path(), "cc", fixture.path(), None, &["code", "run"]);
    assert!(ok, "{text}");
    assert!(text.lines().any(|line| line == "42"), "{text}");
    let built: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("building ")?.split(' ').next())
        .collect();
    assert_eq!(built, ["base", "mid", "app"]);

    let (ok, text) = run_folc(
        fixture.path(),
        "cc",
        fixture.path(),
        None,
        &["code", "build"],
    );
    assert!(ok, "{text}");
    for product in ["bin/app", "lib/libbase.a"] {
        assert!(
            fixture.path().join(".fol/install").join(product).is_file(),
            "{product} should be installed: {text}"
        );
    }
}

#[test]
fn artifacts_that_link_each_other_are_refused() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_link_cycle");
    write_chain(fixture.path(), "    base.link(mid);\n");
    let (ok, text) = run_folc(
        fixture.path(),
        "cc",
        fixture.path(),
        None,
        &["code", "build"],
    );
    assert!(!ok, "{text}");
    assert!(text.contains("cycle"), "{text}");
}
