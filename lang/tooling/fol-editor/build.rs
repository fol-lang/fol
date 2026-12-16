//! Generates `grammar.json` and `parser.c` from `src/grammar.rs` and compiles the tree-sitter parser
//! when the `tree-sitter` feature is enabled; without it the script does nothing.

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

    cc::Build::new()
        .include(&staged_src)
        .file(staged_src.join("parser.c"))
        .opt_level(0)
        .warnings(false)
        .compile("tree-sitter-fol");

    println!("cargo:rerun-if-changed=src/grammar.rs");
    println!("cargo:rerun-if-changed=tree-sitter/{CONFIG}");
}
