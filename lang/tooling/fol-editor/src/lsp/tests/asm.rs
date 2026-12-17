use super::super::{EditorLspServer, LspPosition};
use super::helpers::{open_document, sample_package_root};
use crate::{EditorConfig, EditorDocumentUri};
use std::fs;

#[test]
fn lsp_asm_file_publishes_diagnostics_hover_and_symbols() {
    let (root, _main_uri) = sample_package_root("asm-lsp-valid");
    let asm_path = root.join("src/math.asm");
    let asm_text = concat!(
        ".arch x86_64\n",
        ".abi sysv64\n",
        "\n",
        ".export fn add_pair(a: i64, b: i64) -> i64 {\n",
        "    mov $ret, $a\n",
        "    add $ret, $b\n",
        "    ret\n",
        "}\n",
    );
    fs::write(&asm_path, asm_text).unwrap();
    let asm_uri = EditorDocumentUri::from_file_path(asm_path).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    let pubs = open_document(&mut server, asm_uri.as_str().to_string(), asm_text);
    let diag_count: usize = pubs.iter().map(|p| p.diagnostics.len()).sum();
    assert_eq!(
        diag_count, 0,
        "expected valid .asm to have 0 diagnostics: {pubs:?}"
    );

    // Document symbols
    let symbols = server.document_symbols(&asm_uri).unwrap();
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].name, "add_pair");
    assert_eq!(symbols[0].kind, 12);

    // Hover on function name (line 3, col 12)
    let fn_hover = server
        .hover(
            &asm_uri,
            LspPosition {
                line: 3,
                character: 12,
            },
        )
        .unwrap()
        .expect("expected hover on asm function name");
    assert!(
        fn_hover.contents.contains("x86_64 / sysv64")
            && fn_hover.contents.contains("rdi")
            && fn_hover.contents.contains("rsi")
            && fn_hover.contents.contains("abi_ok=true"),
        "unexpected fn hover: {}",
        fn_hover.contents
    );

    // Hover on `$a` (line 4, col 15)
    let param_hover = server
        .hover(
            &asm_uri,
            LspPosition {
                line: 4,
                character: 15,
            },
        )
        .unwrap()
        .expect("expected hover on $a");
    assert!(
        param_hover.contents.contains("$a") && param_hover.contents.contains("rdi"),
        "unexpected param hover: {}",
        param_hover.contents
    );

    // Hover on instruction `add` (line 5, col 5)
    let inst_hover = server
        .hover(
            &asm_uri,
            LspPosition {
                line: 5,
                character: 5,
            },
        )
        .unwrap()
        .expect("expected hover on add instruction");
    assert!(
        inst_hover.contents.contains("`add`") && inst_hover.contents.contains("clobbers flags"),
        "unexpected inst hover: {}",
        inst_hover.contents
    );
}

#[test]
fn lsp_asm_file_publishes_abi_clobber_diagnostic() {
    let (root, _main_uri) = sample_package_root("asm-lsp-bad");
    let asm_path = root.join("src/bad.asm");
    let asm_text = concat!(
        ".arch x86_64\n",
        ".abi sysv64\n",
        "\n",
        ".export fn clobber_rbx(x: i64) -> i64 {\n",
        "    mov rbx, $x\n",
        "    mov $ret, rbx\n",
        "    ret\n",
        "}\n",
    );
    fs::write(&asm_path, asm_text).unwrap();
    let asm_uri = EditorDocumentUri::from_file_path(asm_path).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    let pubs = open_document(&mut server, asm_uri.as_str().to_string(), asm_text);
    let diags: Vec<_> = pubs.iter().flat_map(|p| p.diagnostics.iter()).collect();
    assert!(
        diags.iter().any(|d| d.code == "M2005"),
        "expected M2005 diagnostic for callee-saved rbx clobber, got: {diags:?}"
    );
}

#[test]
fn lsp_fol_inline_asm_publishes_feature_and_abi_diagnostics() {
    let (root, uri) = sample_package_root("asm-lsp-fol");
    let fol_text = concat!(
        "asm[] bad_feat(x: int[64]): int[64] = {\n",
        "    x86_64+not_a_real_isa = {\n",
        "        mov $ret, $x\n",
        "        ret\n",
        "    };\n",
        "    x86_64 = {\n",
        "        mov $ret, $x\n",
        "        ret\n",
        "    };\n",
        "};\n",
        "fun[] main(): int = { return 0; };\n",
    );
    fs::write(root.join("src/main.fol"), fol_text).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    let pubs = open_document(&mut server, uri, fol_text);
    let diags: Vec<_> = pubs.iter().flat_map(|p| p.diagnostics.iter()).collect();
    assert!(
        diags.iter().any(|d| d.code == "M3001"),
        "expected M3001 diagnostic for unknown CPU feature in inline asm, got: {diags:?}"
    );
}
