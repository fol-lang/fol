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

#[test]
fn lsp_asm_supports_definition_references_completion_and_column_aware_hover() {
    let (root, _main_uri) = sample_package_root("asm-lsp-nav");
    let asm_path = root.join("src/nav.asm");
    let asm_text = concat!(
        ".arch x86_64\n",
        ".abi sysv64\n",
        "\n",
        ".export fn loop_sum(count: i64) -> i64 {\n",
        "    mov $ret, 0\n",
        ".next:\n",
        "    add $ret, $count\n",
        "    sub $count, 1\n",
        "    cmp $count, 0\n",
        "    jne .next\n",
        "    ret\n",
        "}\n",
        "\n",
        ".export fn caller(n: i64) -> i64 {\n",
        "    call loop_sum\n",
        "    ret\n",
        "}\n",
    );
    fs::write(&asm_path, asm_text).unwrap();
    let asm_uri = EditorDocumentUri::from_file_path(asm_path).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, asm_uri.as_str().to_string(), asm_text);

    // Definition on `loop_sum` in `call loop_sum` (line 14, col 10) -> fn header at line 3.
    let fn_def = server
        .definition(
            &asm_uri,
            LspPosition {
                line: 14,
                character: 10,
            },
        )
        .unwrap()
        .expect("definition for asm function call");
    assert_eq!(fn_def.range.start.line, 3);

    // Definition on `$count` (line 6, col 16) -> param `count` on line 3.
    let param_def = server
        .definition(
            &asm_uri,
            LspPosition {
                line: 6,
                character: 16,
            },
        )
        .unwrap()
        .expect("definition for asm $param");
    assert_eq!(param_def.range.start.line, 3);

    // Definition on `.next` in `jne .next` (line 9, col 10) -> `.next:` at line 5.
    let label_def = server
        .definition(
            &asm_uri,
            LspPosition {
                line: 9,
                character: 10,
            },
        )
        .unwrap()
        .expect("definition for asm label");
    assert_eq!(label_def.range.start.line, 5);

    // References for `loop_sum` with and without declaration.
    let fn_refs_all = server
        .references(
            &asm_uri,
            LspPosition {
                line: 3,
                character: 14,
            },
            true,
        )
        .unwrap();
    assert_eq!(fn_refs_all.len(), 2, "{fn_refs_all:?}");
    let fn_refs_uses = server
        .references(
            &asm_uri,
            LspPosition {
                line: 3,
                character: 14,
            },
            false,
        )
        .unwrap();
    assert_eq!(fn_refs_uses.len(), 1, "{fn_refs_uses:?}");
    assert_eq!(fn_refs_uses[0].range.start.line, 14);

    // References for `$count`: 1 decl + 3 uses inside `loop_sum`.
    let param_refs = server
        .references(
            &asm_uri,
            LspPosition {
                line: 6,
                character: 16,
            },
            true,
        )
        .unwrap();
    assert_eq!(param_refs.len(), 4, "{param_refs:?}");

    // References for `.next`: decl (line 5) + branch (line 9).
    let label_refs = server
        .references(
            &asm_uri,
            LspPosition {
                line: 9,
                character: 10,
            },
            true,
        )
        .unwrap();
    assert_eq!(label_refs.len(), 2, "{label_refs:?}");

    // Completion inside `loop_sum` offers `$count`, `$ret`, `.next`, `loop_sum`, and x86_64 mnemonics.
    let comp = server
        .completion(
            &asm_uri,
            LspPosition {
                line: 6,
                character: 4,
            },
            None,
        )
        .unwrap();
    let labels: Vec<&str> = comp.items.iter().map(|i| i.label.as_str()).collect();
    for expected in [
        "$count", "$ret", ".next", "loop_sum", "caller", "mov", "add",
    ] {
        assert!(
            labels.contains(&expected),
            "missing asm completion '{expected}' in {labels:?}"
        );
    }

    // Column-aware hover: hovering an operand named `jmp` does not trigger mnemonic hover.
    let col_path = root.join("src/col.asm");
    let col_text = concat!(
        ".arch x86_64\n",
        ".abi sysv64\n",
        ".export fn f() -> i64 {\n",
        "jmp:\n",
        "    jmp jmp\n",
        "    mov $ret, 0\n",
        "    ret\n",
        "}\n",
    );
    fs::write(&col_path, col_text).unwrap();
    let col_uri = EditorDocumentUri::from_file_path(col_path).unwrap();
    open_document(&mut server, col_uri.as_str().to_string(), col_text);
    // Col 4 is the mnemonic `jmp`, col 8 is the target label `jmp`.
    assert!(server
        .hover(
            &col_uri,
            LspPosition {
                line: 4,
                character: 4
            }
        )
        .unwrap()
        .is_some());
    assert!(server
        .hover(
            &col_uri,
            LspPosition {
                line: 4,
                character: 9
            }
        )
        .unwrap()
        .is_none());

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_asm_provides_register_hover_and_live_byte_clobber_inlay_hints() {
    let (root, _main_uri) = sample_package_root("asm-lsp-inlay");
    let asm_path = root.join("src/clobber.asm");
    let asm_text = concat!(
        ".arch x86_64\n",
        ".abi sysv64\n",
        "\n",
        ".export fn bad(x: i64) -> i64 {\n",
        "    mov rbx, $x\n",
        "    mov $ret, rbx\n",
        "    ret\n",
        "}\n",
    );
    fs::write(&asm_path, asm_text).unwrap();
    let asm_uri = EditorDocumentUri::from_file_path(asm_path).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, asm_uri.as_str().to_string(), asm_text);

    let rbx_hover = server
        .hover(
            &asm_uri,
            LspPosition {
                line: 4,
                character: 9,
            },
        )
        .unwrap()
        .expect("hover on physical register rbx");
    assert!(
        rbx_hover.contents.contains("callee-saved") && rbx_hover.contents.contains("clobbered"),
        "expected callee-saved clobber info, got: {}",
        rbx_hover.contents
    );

    let hints = server
        .inlay_hints(
            &asm_uri,
            crate::LspRange {
                start: LspPosition {
                    line: 0,
                    character: 0,
                },
                end: LspPosition {
                    line: 20,
                    character: 0,
                },
            },
        )
        .unwrap();
    assert!(
        hints.iter().any(|h| h.position.line == 3
            && h.label.contains("B")
            && h.label.contains("clobbers rbx")),
        "function header should show byte size and clobber summary: {hints:?}"
    );
    assert!(
        hints.iter().any(|h| h.position.line == 4
            && h.label.contains("B")
            && h.label.contains("clobbers rbx")),
        "instruction writing rbx should show hex bytes and clobber badge: {hints:?}"
    );
    assert!(
        hints
            .iter()
            .any(|h| h.position.line == 6 && h.label.contains("c3") && h.label.contains("1B")),
        "ret instruction should show c3 · 1B: {hints:?}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_fol_inline_asm_provides_hover_and_inlay_hints() {
    let (root, uri_str) = sample_package_root("asm-lsp-fol-inlay");
    let fol_text = concat!(
        "asm[] add_fast(a: int[64], b: int[64]): int[64] = {\n",
        "    x86_64 = {\n",
        "        mov $ret, $a\n",
        "        add $ret, $b\n",
        "        ret\n",
        "    };\n",
        "};\n",
        "fun[] main(): int = { return 0; };\n",
    );
    fs::write(root.join("src/main.fol"), fol_text).unwrap();
    let uri = EditorDocumentUri::parse(&uri_str).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri_str, fol_text);

    // Hover `$a` inside inline asm arm (line 2, col 19)
    let param_hover = server
        .hover(
            &uri,
            LspPosition {
                line: 2,
                character: 19,
            },
        )
        .unwrap()
        .expect("hover on $a inside inline asm[]");
    assert!(
        param_hover.contents.contains("$a") && param_hover.contents.contains("rdi"),
        "expected $a -> rdi hover, got: {}",
        param_hover.contents
    );

    // Inlay hints inside inline asm[] show encoded bytes (ret -> c3 · 1B)
    let hints = server
        .inlay_hints(
            &uri,
            crate::LspRange {
                start: LspPosition {
                    line: 0,
                    character: 0,
                },
                end: LspPosition {
                    line: 10,
                    character: 0,
                },
            },
        )
        .unwrap();
    assert!(
        hints
            .iter()
            .any(|h| h.position.line == 4 && h.label.contains("c3") && h.label.contains("1B")),
        "inline asm ret line should show c3 · 1B inlay hint: {hints:?}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_inline_asm_single_line_arm_hover_resolves_mnemonic_and_params() {
    let (root, uri_str) = sample_package_root("asm-lsp-fol-single-line");
    let fol_text = concat!(
        "asm[] id_fast(x: i64): i64 = {\n",
        "    x86_64 = { mov $ret, $x };\n",
        "};\n",
        "fun[] main(): int = { return 0; };\n",
    );
    fs::write(root.join("src/main.fol"), fol_text).unwrap();
    let uri = EditorDocumentUri::parse(&uri_str).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri_str, fol_text);

    // Hover `mov` on single-line arm (line 1, col 16)
    let mov_col = fol_text.lines().nth(1).unwrap().find("mov").unwrap() as u32 + 1;
    let mov_hover = server
        .hover(
            &uri,
            LspPosition {
                line: 1,
                character: mov_col,
            },
        )
        .unwrap()
        .expect("hover on mov in single-line inline asm arm");
    assert!(
        mov_hover.contents.contains("mov"),
        "expected mov hover, got: {}",
        mov_hover.contents
    );

    // Hover `$x` on single-line arm
    let x_col = fol_text.lines().nth(1).unwrap().find("$x").unwrap() as u32 + 1;
    let x_hover = server
        .hover(
            &uri,
            LspPosition {
                line: 1,
                character: x_col,
            },
        )
        .unwrap()
        .expect("hover on $x in single-line inline asm arm");
    assert!(
        x_hover.contents.contains("$x") && x_hover.contents.contains("rdi"),
        "expected $x -> rdi hover, got: {}",
        x_hover.contents
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_asm_full_parity_tokens_highlights_folds_rename_sighelp_and_code_action() {
    let root = std::env::temp_dir().join("fol_asm_full_parity_test");
    fs::create_dir_all(&root).unwrap();
    let asm_path = root.join("kernel.asm");
    let asm_text = concat!(
        "// header comment 1\n",
        "// header comment 2\n",
        ".arch x86_64\n",
        ".abi sysv64\n",
        ".export fn helper(n: i64) -> i64 {\n",
        "    mov rbx, $n\n",
        ".loop:\n",
        "    sub rbx, 1\n",
        "    jne .loop\n",
        "    mov $ret, rbx\n",
        "    ret\n",
        "}\n",
        "\n",
        ".export fn caller(x: i64) -> i64 {\n",
        "    call helper\n",
        "    ret\n",
        "}\n",
    );
    fs::write(&asm_path, asm_text).unwrap();
    let asm_uri = EditorDocumentUri::from_file_path(asm_path).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, asm_uri.as_str().to_string(), asm_text);

    // 1. Semantic tokens
    let tokens = server.semantic_tokens(&asm_uri).unwrap();
    assert!(
        tokens.data.len() >= 25,
        "expected rich semantic tokens for .asm, got {} ints",
        tokens.data.len()
    );

    // 2. Document highlights on `rbx` (Write at line 5, Read/Write at line 7, Read at line 9)
    let rbx_col = asm_text.lines().nth(5).unwrap().find("rbx").unwrap() as u32;
    let highlights = server
        .document_highlights(
            &asm_uri,
            LspPosition {
                line: 5,
                character: rbx_col,
            },
        )
        .unwrap();
    assert_eq!(
        highlights.len(),
        3,
        "expected 3 highlights for rbx: {highlights:?}"
    );
    assert_eq!(highlights[0].kind, Some(3), "mov dst should be Write (3)");
    assert_eq!(highlights[2].kind, Some(2), "mov src should be Read (2)");

    // 3. Folding ranges: comment group (0..1) + 2 function bodies
    let folds = server.folding_ranges(&asm_uri).unwrap();
    assert!(
        folds
            .iter()
            .any(|f| f.kind.as_deref() == Some("comment") && f.start_line == 0 && f.end_line == 1),
        "expected comment fold: {folds:?}"
    );
    assert!(
        folds
            .iter()
            .filter(|f| f.kind.as_deref() == Some("region"))
            .count()
            >= 2,
        "expected 2 function body folds: {folds:?}"
    );

    // 4. Prepare rename & rename on label `.loop`
    let loop_col = asm_text.lines().nth(8).unwrap().find(".loop").unwrap() as u32 + 1;
    let prep = server
        .prepare_rename(
            &asm_uri,
            LspPosition {
                line: 8,
                character: loop_col,
            },
        )
        .unwrap()
        .expect("prepare_rename on label .loop");
    assert_eq!(prep.placeholder, ".loop");
    let rename_edit = server
        .rename(
            &asm_uri,
            LspPosition {
                line: 8,
                character: loop_col,
            },
            ".retry",
        )
        .unwrap();
    let edits = rename_edit.changes.get(asm_uri.as_str()).unwrap();
    assert_eq!(
        edits.len(),
        2,
        "rename .loop should edit decl and jump: {edits:?}"
    );
    assert!(edits.iter().all(|e| e.new_text == ".retry"));

    // 5. Rename `$n` updates both header param `n` and `$n` usage
    let param_col = asm_text.lines().nth(5).unwrap().find("$n").unwrap() as u32 + 1;
    let param_edit = server
        .rename(
            &asm_uri,
            LspPosition {
                line: 5,
                character: param_col,
            },
            "count",
        )
        .unwrap();
    let pedits = param_edit.changes.get(asm_uri.as_str()).unwrap();
    assert_eq!(
        pedits.len(),
        2,
        "rename $n should update header & use: {pedits:?}"
    );
    assert!(pedits.iter().any(|e| e.new_text == "count"));
    assert!(pedits.iter().any(|e| e.new_text == "$count"));

    // 6. Signature help on `call helper`
    let call_col = asm_text.lines().nth(14).unwrap().find("helper").unwrap() as u32 + 2;
    let sig = server
        .signature_help(
            &asm_uri,
            LspPosition {
                line: 14,
                character: call_col,
            },
        )
        .unwrap()
        .expect("signature help on call helper");
    assert!(sig.signatures[0]
        .label
        .contains("fn helper(n: i64 [rdi]): i64 -> rax"));

    // 7. Code action for callee-saved clobber `rbx`
    let actions = server
        .code_actions(
            &asm_uri,
            crate::LspRange {
                start: LspPosition {
                    line: 5,
                    character: 0,
                },
                end: LspPosition {
                    line: 5,
                    character: 15,
                },
            },
            &[],
        )
        .unwrap();
    assert!(
        actions.iter().any(|a| a.title.contains("rbx")),
        "expected push/pop quickfix for clobbered rbx: {actions:?}"
    );

    // 8. Completion includes physical registers & AVX2 SIMD mnemonics
    let comp = server
        .completion(
            &asm_uri,
            LspPosition {
                line: 7,
                character: 4,
            },
            None,
        )
        .unwrap();
    let labels: Vec<&str> = comp.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"rax") && labels.contains(&"ymm0") && labels.contains(&"vpcmpeqb"),
        "expected registers and AVX2 mnemonics in .asm completion, got: {labels:?}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_inline_asm_in_fol_supports_completion_definition_references_and_option_hover() {
    let (root, uri_str) = sample_package_root("asm-lsp-inline-full");
    let fol_text = concat!(
        "asm[allow_unsaved] loop_fast(a: i64): i64 = {\n",
        "    x86_64 = {\n",
        "        mov $ret, $a\n",
        "    .again:\n",
        "        sub $ret, 1\n",
        "        jne .again\n",
        "        ret\n",
        "    };\n",
        "};\n",
        "fun[] main(): int = { return 0; };\n",
    );
    fs::write(root.join("src/main.fol"), fol_text).unwrap();
    let uri = EditorDocumentUri::parse(&uri_str).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri_str, fol_text);

    // Completion inside inline asm arm
    let comp = server
        .completion(
            &uri,
            LspPosition {
                line: 4,
                character: 8,
            },
            None,
        )
        .unwrap();
    let labels: Vec<&str> = comp.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"$a")
            && labels.contains(&"$ret")
            && labels.contains(&".again")
            && labels.contains(&"rax")
            && labels.contains(&"vpcmpeqb"),
        "inline asm completion missing expected items: {labels:?}"
    );

    // Go-to-def on `$a` jumps to param on line 0
    let a_col = fol_text.lines().nth(2).unwrap().find("$a").unwrap() as u32 + 1;
    let def = server
        .definition(
            &uri,
            LspPosition {
                line: 2,
                character: a_col,
            },
        )
        .unwrap()
        .expect("definition for $a inside inline asm");
    assert_eq!(def.range.start.line, 0);

    // References on `.again` finds decl (line 3) and jump (line 5)
    let lbl_col = fol_text.lines().nth(5).unwrap().find(".again").unwrap() as u32 + 1;
    let refs = server
        .references(
            &uri,
            LspPosition {
                line: 5,
                character: lbl_col,
            },
            true,
        )
        .unwrap();
    assert_eq!(refs.len(), 2, "expected 2 refs for .again: {refs:?}");

    // Hover on `allow_unsaved` option
    let opt_col = fol_text
        .lines()
        .next()
        .unwrap()
        .find("allow_unsaved")
        .unwrap() as u32
        + 2;
    let opt_hover = server
        .hover(
            &uri,
            LspPosition {
                line: 0,
                character: opt_col,
            },
        )
        .unwrap()
        .expect("hover on allow_unsaved");
    assert!(opt_hover.contents.contains("callee-saved"));

    fs::remove_dir_all(root).ok();
}

const DATA_ASM: &str = concat!(
    ".arch x86_64\n",
    ".section .rodata, align=16\n",
    "round_words:\n",
    "    .u32 1, 2, 3, 4, 5\n",
    ".export .sym banner\n",
    "    .ascii \"hi: x\"\n",
    ".section .data\n",
    "counter: .u64 7\n",
    ".section .text\n",
    "fn load() -> i64 {\n",
    "    lea rcx, [rip + @round_words]\n",
    ".loop: mov $ret, [rip + @counter]\n",
    "    jne .loop\n",
    "    ret\n",
    "}\n",
);

fn position_in(text: &str, needle: &str, ordinal: usize) -> LspPosition {
    let offset = text.match_indices(needle).nth(ordinal).unwrap().0;
    let before = &text[..offset];
    LspPosition {
        line: before.matches('\n').count() as u32,
        character: before.rsplit('\n').next().unwrap().chars().count() as u32,
    }
}

#[test]
fn asm_data_labels_have_symbols_definition_hover_and_references() {
    let (root, _main_uri) = sample_package_root("asm-data-labels");
    let path = root.join("src/data.asm");
    fs::write(&path, DATA_ASM).unwrap();
    let uri = EditorDocumentUri::from_file_path(path).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri.as_str().to_string(), DATA_ASM);

    let symbols = server.document_symbols(&uri).unwrap();
    let names: Vec<_> = symbols
        .iter()
        .map(|symbol| (symbol.name.as_str(), symbol.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("round_words", 14),
            ("banner", 14),
            ("counter", 13),
            ("load", 12)
        ]
    );

    for (name, details) in [
        ("round_words", &["20 bytes", ".rodata", "0x00000001"][..]),
        ("counter", &["8 bytes", ".data"]),
    ] {
        let declared = position_in(DATA_ASM, name, 0);
        let used = position_in(DATA_ASM, name, 1);
        let target = server.definition(&uri, used).unwrap().expect(name);
        assert_eq!(target.range.start, declared, "{name}");
        let hover = server.hover(&uri, used).unwrap().expect(name).contents;
        for detail in details {
            assert!(hover.contains(detail), "{name}: {hover}");
        }
        let references = server.references(&uri, declared, true).unwrap();
        assert_eq!(references.len(), 2, "{name}: {references:?}");
    }

    let label = server
        .definition(&uri, position_in(DATA_ASM, ".loop", 1))
        .unwrap()
        .expect("a label with code behind it");
    assert_eq!(label.range.start, position_in(DATA_ASM, ".loop", 0));

    for (directive, text) in [
        (".arch", "machine"),
        (".section", "section"),
        (".u32", "32-bit"),
        (".sym", "label"),
        (".ascii", "text"),
    ] {
        let hover = server
            .hover(&uri, position_in(DATA_ASM, directive, 0))
            .unwrap()
            .unwrap_or_else(|| panic!("no hover on {directive}"));
        assert!(hover.contents.contains(text), "{directive}: {hover:?}");
    }
    fs::remove_dir_all(root).ok();
}

#[test]
fn an_inline_clobber_error_has_a_quick_fix_and_keeps_the_hints() {
    let (root, uri_str) = sample_package_root("asm-inline-clobber");
    let text = concat!(
        "asm[] keep(x: int[64]): int[64] = {\n",
        "    x86_64 = {\n",
        "          mov rbx, $x\n",
        "          mov $ret, rbx\n",
        "          ret\n",
        "    };\n",
        "};\n",
        "fun[] main(): int = { return 0; };\n",
    );
    fs::write(root.join("src/main.fol"), text).unwrap();
    let uri = EditorDocumentUri::parse(&uri_str).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, uri_str.clone(), text);
    let diagnostics = published[0].diagnostics.clone();
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "M2005"),
        "{diagnostics:?}"
    );

    let everything = crate::LspRange {
        start: LspPosition {
            line: 0,
            character: 0,
        },
        end: LspPosition {
            line: 7,
            character: 0,
        },
    };
    let hints = server.inlay_hints(&uri, everything).unwrap();
    assert!(
        hints
            .iter()
            .any(|hint| hint.position.line == 4 && hint.label.contains("c3")),
        "{hints:?}"
    );

    let actions = server
        .code_actions(&uri, diagnostics[0].range, &diagnostics)
        .unwrap();
    let action = actions
        .iter()
        .find(|action| action.title.contains("rbx"))
        .expect("save/restore action");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut edits = action.edit.changes[&uri_str].clone();
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.range.start.line));
    for edit in edits {
        assert_eq!(edit.range.start, edit.range.end);
        assert_eq!(edit.range.start.character, 0);
        let line = edit.new_text.trim_end_matches('\n').to_string();
        lines.insert(edit.range.start.line as usize, line);
    }
    let fixed = lines.join("\n") + "\n";
    assert!(
        fixed.contains("          push rbx\n          mov rbx, $x\n")
            && fixed.contains("          pop rbx\n          ret\n"),
        "{fixed}"
    );
    super::helpers::change_document(&mut server, &uri_str, 2, &fixed);
    let left = server
        .code_actions(&uri, everything, &[])
        .unwrap()
        .into_iter()
        .filter(|action| action.title.contains("rbx"))
        .count();
    assert_eq!(left, 0, "{fixed}");
    fs::remove_dir_all(root).ok();
}

#[test]
fn a_promise_is_explained_where_it_is_an_option() {
    let (root, uri_str) = sample_package_root("asm-lsp-promises");
    let text = concat!(
        "asm[x86_64, no_io] nop(): non = {\n",
        "    ret\n",
        "};\n",
        "pro[exp, req = n > 0,\n",
        "    no_alloc] step(n: int): int = { return n; };\n",
        "fun[no_panic] no_panic(no_io: int): int = { return no_io; };\n",
        "fun[] main(): int = { return 0; };\n",
    );
    fs::write(root.join("src/main.fol"), text).unwrap();
    let uri = EditorDocumentUri::parse(&uri_str).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri_str, text);

    let mut shown = |word: &str, ordinal: usize| {
        let hover = server
            .hover(&uri, position_in(text, word, ordinal))
            .unwrap();
        hover.map(|hover| hover.contents).unwrap_or_default()
    };
    for promise in fol_parser::ast::Promise::ALL {
        let expected = format!("`{}` — {}", promise.word(), promise.meaning());
        assert_eq!(shown(promise.word(), 0), expected);
    }
    for (word, ordinal) in [("no_panic", 1), ("no_io", 1), ("no_io", 2)] {
        let text = shown(word, ordinal);
        assert!(!text.contains("nothing it reaches"), "{word}: {text}");
    }
    fs::remove_dir_all(root).ok();
}
