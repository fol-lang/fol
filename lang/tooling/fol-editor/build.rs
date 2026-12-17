//! Generates `grammar.json` and `parser.c` from `src/grammar.rs`, then compiles the vendored
//! tree-sitter runtime and the generated parser with the system C compiler when the
//! `tree-sitter` feature is enabled; without it the script does nothing.

#[cfg(feature = "tree-sitter")]
#[allow(dead_code)]
#[path = "src/grammar.rs"]
mod grammar;

#[cfg(feature = "tree-sitter")]
use std::path::{Path, PathBuf};
#[cfg(feature = "tree-sitter")]
use std::process::Command;

#[cfg(feature = "tree-sitter")]
const REQUIRED_TREE_SITTER_VERSION: &str = "0.26";
#[cfg(feature = "tree-sitter")]
const CONFIG: &str = "tree-sitter.json";
#[cfg(feature = "tree-sitter")]
const RUNTIME: &str = "tree-sitter/runtime";

#[cfg(feature = "tree-sitter")]
fn fail(message: &str) -> ! {
    println!("cargo:warning={message}");
    panic!("{message}");
}

#[cfg(feature = "tree-sitter")]
fn cli_version() -> Option<String> {
    let output = Command::new("tree-sitter").arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .nth(1)
        .map(str::to_string)
}

#[cfg(feature = "tree-sitter")]
fn stage(from: &Path, to: &Path) {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)
            .unwrap_or_else(|error| fail(&format!("cannot create {}: {error}", parent.display())));
    }
    std::fs::copy(from, to)
        .unwrap_or_else(|error| fail(&format!("cannot stage {}: {error}", from.display())));
}

#[cfg(feature = "tree-sitter")]
fn generate(root: &Path) {
    match cli_version() {
        Some(version) if version.starts_with(REQUIRED_TREE_SITTER_VERSION) => {}
        Some(version) => fail(&format!(
            "tree-sitter CLI {version} cannot generate this parser; \
             {REQUIRED_TREE_SITTER_VERSION}.x is required — \
             cargo install tree-sitter-cli --version 0.26.8 --locked"
        )),
        None => fail(
            "the `tree-sitter` CLI is required to build fol-editor; \
             install it with: cargo install tree-sitter-cli --version 0.26.8 --locked",
        ),
    }

    let status = Command::new("tree-sitter")
        .arg("generate")
        .arg("src/grammar.json")
        .current_dir(root)
        .status()
        .unwrap_or_else(|error| fail(&format!("failed to run `tree-sitter generate`: {error}")));

    if !status.success() {
        fail(&format!(
            "`tree-sitter generate` failed with status {status}"
        ));
    }
}

#[cfg(feature = "tree-sitter")]
fn write_generated(to: &Path, content: &str) {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)
            .unwrap_or_else(|error| fail(&format!("cannot create {}: {error}", parent.display())));
    }
    std::fs::write(to, content)
        .unwrap_or_else(|error| fail(&format!("cannot write {}: {error}", to.display())));
}

fn main() {
    if std::env::var_os("CARGO_FEATURE_TREE_SITTER").is_some() {
        #[cfg(feature = "tree-sitter")]
        build_parser();
    } else {
        println!("cargo:rerun-if-changed=build.rs");
    }
}

#[cfg(feature = "tree-sitter")]
fn build_parser() {
    let out = PathBuf::from(
        std::env::var_os("OUT_DIR").unwrap_or_else(|| fail("cargo did not provide OUT_DIR")),
    );
    let staged_src = out.join("src");

    write_generated(
        &staged_src.join("grammar.json"),
        &grammar::render_grammar_json(),
    );
    stage(&Path::new("tree-sitter").join(CONFIG), &out.join(CONFIG));
    generate(&out);

    let toolchain = Toolchain::detect(&out);
    let runtime = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR")
            .unwrap_or_else(|| fail("cargo did not provide CARGO_MANIFEST_DIR")),
    )
    .join(RUNTIME);
    let runtime_src = runtime.join("src");
    let mut runtime_flags = vec!["-std=c11".to_string()];
    for include in [runtime_src.clone(), runtime.join("include")] {
        runtime_flags.push("-I".to_string());
        runtime_flags.push(include.display().to_string());
    }
    runtime_flags.push("-w".to_string());
    for flag in [
        "-fvisibility=hidden",
        "-Wshadow",
        "-Wno-unused-parameter",
        "-Wno-incompatible-pointer-types",
    ] {
        if toolchain.supports(flag) {
            runtime_flags.push(flag.to_string());
        }
    }
    runtime_flags.extend(
        [
            "-D_POSIX_C_SOURCE=200112L",
            "-D_DEFAULT_SOURCE",
            "-D_BSD_SOURCE",
            "-D_DARWIN_C_SOURCE",
        ]
        .map(str::to_string),
    );
    toolchain.compile(
        "tree-sitter",
        &toolchain.opt_level,
        &runtime_flags,
        &runtime_src.join("lib.c"),
    );

    let parser_flags = [
        "-I".to_string(),
        staged_src.display().to_string(),
        "-w".to_string(),
    ];
    toolchain.compile(
        "tree-sitter-fol",
        "0",
        &parser_flags,
        &staged_src.join("parser.c"),
    );

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=tree-sitter");
    println!("cargo:rustc-link-lib=static=tree-sitter-fol");
    println!("cargo:rerun-if-changed=src/grammar.rs");
    println!("cargo:rerun-if-changed=tree-sitter/{CONFIG}");
    println!("cargo:rerun-if-changed={RUNTIME}");
}

#[cfg(feature = "tree-sitter")]
struct Toolchain {
    out: PathBuf,
    compiler: Vec<String>,
    archiver: Vec<String>,
    clang: bool,
    env_flags: Option<Vec<String>>,
    opt_level: String,
    debug: String,
    target: String,
    arch: String,
    os: String,
}

#[cfg(feature = "tree-sitter")]
impl Toolchain {
    fn detect(out: &Path) -> Self {
        let cargo = |name: &str| {
            std::env::var(name).unwrap_or_else(|_| fail(&format!("cargo did not provide {name}")))
        };
        let target = cargo("TARGET");
        let kind = if target == cargo("HOST") {
            "HOST"
        } else {
            "TARGET"
        };
        let variants = |base: &str| {
            [
                format!("{base}_{target}"),
                format!("{base}_{}", target.replace(['-', '.'], "_")),
                format!("{kind}_{base}"),
                base.to_string(),
            ]
        };
        let tool = |base: &str, default: &str| {
            variants(base)
                .iter()
                .find_map(|name| tracked_env(name))
                .map(|value| value.split_ascii_whitespace().map(str::to_string).collect())
                .filter(|words: &Vec<String>| !words.is_empty())
                .unwrap_or_else(|| vec![default.to_string()])
        };
        let env_values = variants("CFLAGS")
            .iter()
            .rev()
            .filter_map(|name| tracked_env(name))
            .collect::<Vec<_>>();
        let env_flags = (!env_values.is_empty()).then(|| {
            env_values
                .iter()
                .flat_map(|value| value.split_ascii_whitespace().map(str::to_string))
                .collect()
        });
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            fail("the `tree-sitter` feature needs a GCC- or Clang-compatible C compiler; MSVC targets are not supported");
        }

        let mut toolchain = Self {
            out: out.to_path_buf(),
            compiler: tool("CC", "cc"),
            archiver: tool("AR", "ar"),
            clang: false,
            env_flags,
            opt_level: cargo("OPT_LEVEL"),
            debug: std::env::var("DEBUG").unwrap_or_default(),
            target,
            arch: std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default(),
            os: std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default(),
        };
        toolchain.clang = toolchain.detect_clang();
        toolchain
    }

    fn detect_clang(&self) -> bool {
        let probe = self.out.join("detect_compiler_family.c");
        std::fs::write(
            &probe,
            "#ifdef __clang__\n#pragma message \"clang\"\n#endif\n\n\
             #ifdef __GNUC__\n#pragma message \"gcc\"\n#endif\n",
        )
        .unwrap_or_else(|error| fail(&format!("cannot write {}: {error}", probe.display())));
        let output = self
            .command(&self.compiler)
            .arg("-E")
            .arg(&probe)
            .output()
            .unwrap_or_else(|error| {
                fail(&format!(
                    "failed to run the C compiler `{}`: {error}",
                    self.compiler.join(" ")
                ))
            });
        String::from_utf8_lossy(&output.stdout).contains("\"clang\"")
    }

    fn command(&self, words: &[String]) -> Command {
        let mut command = Command::new(&words[0]);
        command.args(&words[1..]);
        command
    }

    fn default_flags(&self, opt_level: &str, debug: &str) -> Vec<String> {
        let mut flags = Vec::new();
        flags.push(if opt_level == "z" && !self.clang {
            "-Os".to_string()
        } else {
            format!("-O{opt_level}")
        });
        if !matches!(self.os.as_str(), "ios" | "watchos" | "tvos" | "visionos") {
            flags.push("-ffunction-sections".to_string());
            flags.push("-fdata-sections".to_string());
        }
        if !matches!(self.os.as_str(), "windows" | "none" | "uefi" | "vita")
            && !matches!(self.arch.as_str(), "wasm32" | "wasm64")
        {
            flags.push("-fPIC".to_string());
        }
        if !matches!(debug, "" | "0" | "false" | "none") {
            flags.push(match debug {
                "line-directives-only" if self.clang => "-gline-directives-only".to_string(),
                "1" | "limited" | "line-tables-only" | "line-directives-only" => "-g1".to_string(),
                _ => "-g".to_string(),
            });
            let dwarf = if matches!(
                self.os.as_str(),
                "android" | "dragonfly" | "freebsd" | "netbsd" | "openbsd" | "macos" | "ios"
            ) || self.target.contains("-apple-")
                || self.target.ends_with("windows-gnu")
            {
                Some(2)
            } else if self.os == "linux" {
                Some(4)
            } else {
                None
            };
            if let Some(version) = dwarf {
                flags.push(format!("-gdwarf-{version}"));
            }
            flags.push("-fno-omit-frame-pointer".to_string());
        }
        match self.arch.as_str() {
            "x86" => flags.push("-m32".to_string()),
            "x86_64" | "powerpc64" => flags.push("-m64".to_string()),
            _ => {}
        }
        if self.clang {
            flags.push(format!("--target={}", self.target));
        }
        flags
    }

    fn supports(&self, flag: &str) -> bool {
        let source = self.out.join("flag_check.c");
        if !source.exists() {
            std::fs::write(&source, "int main(void) { return 0; }").unwrap_or_else(|error| {
                fail(&format!("cannot write {}: {error}", source.display()))
            });
        }
        let mut command = self.command(&self.compiler);
        command
            .env("LC_ALL", "C")
            .args(self.default_flags("0", "false"));
        if self.env_flags.is_none() {
            command.args(["-Wall", "-Wextra"]);
        }
        command.arg(flag).args(self.env_flags.iter().flatten());
        if self.clang {
            command.arg("-Wno-unused-command-line-argument");
        }
        command
            .arg("-o")
            .arg(self.out.join("flag_check"))
            .arg("-c")
            .arg(&source)
            .current_dir(&self.out);
        command
            .output()
            .is_ok_and(|output| output.status.success() && output.stderr.is_empty())
    }

    fn compile(&self, library: &str, opt_level: &str, flags: &[String], source: &Path) {
        let object = self.out.join(format!("{library}.o"));
        let mut command = self.command(&self.compiler);
        command
            .env("LC_ALL", "C")
            .args(self.default_flags(opt_level, &self.debug))
            .args(flags)
            .args(self.env_flags.iter().flatten())
            .arg("-o")
            .arg(&object)
            .arg("-c")
            .arg(source);
        self.run(&mut command, &format!("compiling {}", source.display()));

        let archive = self.out.join(format!("lib{library}.a"));
        let _ = std::fs::remove_file(&archive);
        let mut create = self.command(&self.archiver);
        create
            .env("ZERO_AR_DATE", "1")
            .arg("cqD")
            .arg(&archive)
            .arg(&object);
        if !create.status().is_ok_and(|status| status.success()) {
            let mut create = self.command(&self.archiver);
            create
                .env("ZERO_AR_DATE", "1")
                .arg("cq")
                .arg(&archive)
                .arg(&object);
            self.run(&mut create, &format!("archiving {}", archive.display()));
        }
        let mut index = self.command(&self.archiver);
        index.arg("sD").arg(&archive);
        if !index.status().is_ok_and(|status| status.success()) {
            let mut index = self.command(&self.archiver);
            index.arg("s").arg(&archive);
            self.run(&mut index, &format!("indexing {}", archive.display()));
        }
    }

    fn run(&self, command: &mut Command, what: &str) {
        match command.status() {
            Ok(status) if status.success() => {}
            Ok(status) => fail(&format!("{what} failed with status {status}: {command:?}")),
            Err(error) => fail(&format!("{what} failed to start: {error}: {command:?}")),
        }
    }
}

#[cfg(feature = "tree-sitter")]
fn tracked_env(name: &str) -> Option<String> {
    println!("cargo:rerun-if-env-changed={name}");
    std::env::var(name).ok()
}
