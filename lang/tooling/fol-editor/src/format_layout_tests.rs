use crate::format::{
    format_document, format_document_with_options, format_unified_diff, on_type_newline_edits,
    range_formatting_edits, FormatOptions, FormatResult,
};
use crate::source_scan::scan_source;
use crate::{LspPosition, LspRange};
use std::path::{Path, PathBuf};

fn assert_unchanged(source: &str) {
    assert_eq!(format_document(source), source);
    assert_typing_agrees(source);
}

fn assert_formats(source: &str, expected: &str) {
    assert_eq!(format_document(source), expected, "from:\n{source}");
    assert_unchanged(expected);
}

/// On-type and range formatting must leave formatted text alone.
fn assert_typing_agrees(formatted: &str) {
    for (index, line) in formatted.lines().enumerate() {
        if !line.is_empty() {
            let edits = on_type_newline_edits(formatted, index as u32, FormatOptions::default());
            assert!(edits.is_empty(), "line {}: {edits:?}", index + 1);
        }
    }
    assert_eq!(
        range_formatting_edits(formatted, everything(), FormatOptions::default()),
        []
    );
}

fn everything() -> LspRange {
    LspRange {
        start: LspPosition {
            line: 0,
            character: 0,
        },
        end: LspPosition {
            line: u32::MAX - 1,
            character: 0,
        },
    }
}

/// The indentation that Enter gives to an empty line at the end of `source`.
fn typed_indent(source: &str) -> usize {
    let line = source.matches('\n').count() as u32;
    on_type_newline_edits(source, line, FormatOptions::default())
        .first()
        .map_or(0, |edit| edit.new_text.len())
}

fn tokens(source: &str) -> String {
    scan_source(source)
        .comment_masked_code
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect()
}

fn fol_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() && !path.ends_with(".fol") {
            fol_files(&path, out);
        } else if path.is_file() && path.extension().is_some_and(|ext| ext == "fol") {
            out.push(path);
        }
    }
}

fn repo_files(relative: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut files = Vec::new();
    fol_files(&root.join(relative), &mut files);
    files.sort();
    assert!(!files.is_empty(), "{relative} holds no FOL files");
    files
}

#[test]
fn std_and_examples_are_already_formatted() {
    let mut changed = Vec::new();
    for path in ["lang/library", "examples"]
        .into_iter()
        .flat_map(repo_files)
    {
        let source = std::fs::read_to_string(&path).unwrap();
        let formatted = format_document(&source);
        if formatted != source {
            changed.push(format_unified_diff(&path, &source, &formatted));
        }
        assert_eq!(
            range_formatting_edits(&source, everything(), FormatOptions::default()),
            [],
            "{}",
            path.display()
        );
    }
    assert!(changed.is_empty(), "{}", changed.join("\n"));
}

#[test]
fn formatting_any_source_keeps_its_tokens_and_settles_at_once() {
    for path in ["lang/library", "examples", "test"]
        .into_iter()
        .flat_map(repo_files)
    {
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        let flattened = source.lines().map(str::trim).collect::<Vec<_>>().join("\n");
        for text in [&source, &flattened] {
            let once = format_document(text);
            assert_eq!(format_document(&once), once, "{}", path.display());
            let (before, after) = (tokens(text), tokens(&once));
            assert!(
                after == before || after == format!("{before};"),
                "{} changed its tokens",
                path.display()
            );
        }
    }
}

#[test]
fn typing_a_line_again_does_not_move_it() {
    for path in repo_files("lang/library/std/proof") {
        assert_typing_agrees(&std::fs::read_to_string(&path).unwrap());
    }
}

#[test]
fn an_argument_that_starts_with_a_string_is_not_a_continuation() {
    assert_unchanged(concat!(
        "pro[] main(): non = {\n",
        "    emit(\n",
        "        [mut, bor]last,\n",
        "        \"hello \" + who,\n",
        "        'raw' + who,\n",
        "        \"plain\"\n",
        "    );\n",
        "};\n",
    ));
}

#[test]
fn an_operator_inside_delimiters_gets_no_second_indent() {
    assert_unchanged(concat!(
        "pro[] main(): non = {\n",
        "    if (a <= 0\n",
        "        or b > 1\n",
        "        or c > 2) {\n",
        "        report \"bad\";\n",
        "    };\n",
        "    emit(\n",
        "        \"point=\"\n",
        "        + show(a)\n",
        "        - 1\n",
        "    );\n",
        "};\n",
    ));
}

#[test]
fn a_hanging_argument_keeps_its_one_extra_indent() {
    assert_unchanged(concat!(
        "fun[] main(): int = {\n",
        "    return call(\n",
        "        first,\n",
        "        \"long\"\n",
        "            + \"er\",\n",
        "        third\n",
        "    );\n",
        "};\n",
    ));
}

#[test]
fn text_aligned_with_the_opening_delimiter_stays_aligned() {
    assert_unchanged(concat!(
        "fun[] fold(first: int[32], second: int[32],\n",
        "           step: {fun(a: int[32]): int[32]}): int[32] = {\n",
        "    var packed: vec[u8] = {0, 0, 0,\n",
        "                           1, 1, 1};\n",
        "    return step(0);\n",
        "};\n",
    ));
    assert_formats(
        concat!(
            "pro[] main(): non = {\n",
            "call(one,\n",
            "     two);\n",
            "};\n",
        ),
        concat!(
            "pro[] main(): non = {\n",
            "    call(one,\n",
            "         two);\n",
            "};\n",
        ),
    );
}

#[test]
fn every_leading_operator_continues_a_statement_once() {
    for operator in ["+", "-", "*", "/", "%", "and", "or", "==", "->", "|"] {
        let expected = format!(
            "fun[] main(): int = {{\n    return a\n        {operator} b\n        + c;\n}};\n"
        );
        let flat = expected.lines().map(str::trim).collect::<Vec<_>>();
        assert_formats(&(flat.join("\n") + "\n"), &expected);
    }
    assert_unchanged(concat!(
        "fun[] main(): Command = {\n",
        "    return command(\"demo\")\n",
        "        .about(\"text\")\n",
        "        .arg(flag(\"v\")\n",
        "            .short(\"v\"));\n",
        "};\n",
    ));
}

#[test]
fn a_statement_that_starts_with_an_operator_is_not_a_continuation() {
    assert_unchanged(concat!(
        "pro[] main(): non = {\n",
        "    when(x) {\n",
        "        is 1 -> { go(); }\n",
        "        * { }\n",
        "    }\n",
        "    *place = 1;\n",
        "    -1;\n",
        "    if(done) { }\n",
        "    [end]view;\n",
        "    .echo(x);\n",
        "};\n",
    ));
}

#[test]
fn a_record_value_on_its_own_line_does_not_shift_the_next_fields() {
    assert_formats(
        concat!(
            "var r: Rec = {\n",
            "a =\n",
            "1,\n",
            "b = 2,\n",
            "c = 3,\n",
            "};\n",
        ),
        concat!(
            "var r: Rec = {\n",
            "    a =\n",
            "        1,\n",
            "    b = 2,\n",
            "    c = 3,\n",
            "};\n",
        ),
    );
}

#[test]
fn closures_and_records_in_calls_close_at_the_line_that_opened_them() {
    assert_unchanged(concat!(
        "pro[] main(): non = {\n",
        "    var total: int = fold(\n",
        "        items,\n",
        "        pro(from: P, to: P): int = {\n",
        "            return to - from;\n",
        "        });\n",
        "    run(fun(x: int): int = {\n",
        "        return x;\n",
        "    });\n",
        "    outer(\n",
        "        inner({\n",
        "            x = 1,\n",
        "        }),\n",
        "        second,\n",
        "    );\n",
        "};\n",
    ));
}

#[test]
fn theorem_statements_keep_their_layout() {
    assert_unchanged(concat!(
        "thm[exp] clamp(v, lo, hi: int):\n",
        "    lo <= hi -> lo <= v and\n",
        "    v <= hi = prf {\n",
        "    fix h;\n",
        "    clc a == b,\n",
        "        b == c {\n",
        "        is 1 -> { rfl; };\n",
        "    };\n",
        "};\n",
        "\n",
        "thm loop_len(k: nat):\n",
        "    all step: {fun(value: T): out[U, nvr]}, all i: int,\n",
        "        big::nat_abs(i) < k ->\n",
        "        lst::len(step) ==\n",
        "            lst::len(i) = prf {\n",
        "    ind k {\n",
        "        is zero -> { lia; };\n",
        "    };\n",
        "};\n",
    ));
    assert_formats(
        "thm foo(n: int):\nn == n\nand n == n = prf {\nrfl;\n};\n",
        "thm foo(n: int):\n    n == n\n    and n == n = prf {\n    rfl;\n};\n",
    );
}

#[test]
fn a_declaration_name_below_its_options_is_not_indented() {
    assert_unchanged(concat!(
        "fun[exp, req = 0 <= x, ens = res <= x]\n",
        "align_down(x: int, align: int): int = {\n",
        "    return x - x % align;\n",
        "};\n",
    ));
}

#[test]
fn an_else_or_a_brace_on_its_own_line_belongs_to_the_statement() {
    assert_unchanged(concat!(
        "pro[] main(): int = {\n",
        "    if(ok) => go(1)\n",
        "    else => go(2)\n",
        "    if (ok)\n",
        "    {\n",
        "        go(3);\n",
        "    }\n",
        "    else\n",
        "    {\n",
        "        go(4);\n",
        "    };\n",
        "    return 0;\n",
        "};\n",
    ));
}

#[test]
fn assembly_text_is_never_moved() {
    assert_unchanged(concat!(
        "asm[] mixed(\n",
        "    a: int[64], b: int[64]\n",
        "): int[64] = {\n",
        "    x86_64+avx2 = {\n",
        "        mov $ret, $a\n",
        "    .ok:\n",
        "        ret\n",
        "\n",
        "\n",
        "    };\n",
        "    arm64 = {\n",
        ".top:\n",
        "        ret\n",
        "    };\n",
        "    fallback = {\n",
        "        return a\n",
        "            + b;\n",
        "    };\n",
        "};\n",
        "\n",
        "asm[x86_64] one(x: int[64]): int[64] = {\n",
        ".top:\n",
        "        mov $ret, $x\n",
        "        ret\n",
        "};\n",
    ));
    assert_unchanged(concat!(
        "var targets: Targets = {\n",
        "    x86_64 = {\n",
        "        name = \"x\",\n",
        "    },\n",
        "};\n",
    ));
}

#[test]
fn an_unfinished_item_does_not_shift_the_next_one() {
    assert_unchanged(concat!(
        "pro[] main(): non = {\n",
        "    var a: int = 1\n",
        "    var b: int = 2;\n",
        "    var c: int = 3;\n",
        "};\n",
        "\n",
        "fun[] next(): int = { return 1; };\n",
    ));
    assert_unchanged(
        "fun[] a(): int = {\n    call(x\n};\n\nfun[] b(): int = {\n    return 1;\n};\n",
    );
}

#[test]
fn enter_indents_like_the_full_formatter() {
    assert_eq!(typed_indent("thm foo(n: int):\n"), 4);
    assert_eq!(typed_indent("fun[] f(): int = {\n    var x: int =\n"), 8);
    assert_eq!(typed_indent("fun[] f(): int = {\n    return a and\n"), 8);
    assert_eq!(typed_indent("fun[] f(): int = {\n    var x: int = 1;\n"), 4);
    assert_eq!(typed_indent("fun[] f(): int = {\n    if (a) { b(); }\n"), 4);
    assert_eq!(typed_indent("fun[] f(): int = {\n    go(\n"), 8);
    assert_eq!(typed_indent("var r: Rec = {\n    a =\n        1,\n"), 4);
    assert_eq!(typed_indent("fun[] f(): int = { return 1; };\n"), 0);
}

#[test]
fn carriage_returns_go_from_code_but_stay_in_strings() {
    let source = concat!(
        "fun[] main(): int = {\r\n",
        "/* note\r\n",
        "   more */\r\n",
        "return .len(\"a\r\n",
        "b\") + .len('c\r\n",
        "\r\n",
        "d');\r\n",
        "};\r\n",
    );
    assert_formats(
        source,
        concat!(
            "fun[] main(): int = {\n",
            "    /* note\n",
            "   more */\n",
            "    return .len(\"a\r\n",
            "b\") + .len('c\r\n",
            "\r\n",
            "d');\n",
            "};\n",
        ),
    );
    let typed = on_type_newline_edits("fun[] f(): int = {\r\n\r\n", 1, FormatOptions::default());
    assert_eq!(typed[0].new_text, "    ");
    assert_eq!(typed[0].range.end.character, 0);
}

/// Apply a unified diff the strict way: every context and removed line must
/// match the source byte for byte.
fn apply_diff(source: &str, diff: &str) -> String {
    let source = source.split_inclusive('\n').collect::<Vec<_>>();
    let mut output = String::new();
    let mut at = 0usize;
    let mut lines = diff.split_inclusive('\n').skip(2).peekable();
    while let Some(line) = lines.next() {
        let (tag, mut text) = line.split_at(1);
        if tag == "@" {
            let numbers = line[4..].split([',', ' ']).collect::<Vec<_>>();
            let (start, length): (usize, usize) =
                (numbers[0].parse().unwrap(), numbers[1].parse().unwrap());
            let start = start - usize::from(length > 0);
            output.extend(source[at..start].iter().copied());
            at = start;
            continue;
        }
        if lines.peek().is_some_and(|next| next.starts_with('\\')) {
            assert_eq!(lines.next(), Some("\\ No newline at end of file\n"));
            text = text.strip_suffix('\n').unwrap();
        }
        match tag {
            "+" => output.push_str(text),
            " " | "-" => {
                assert_eq!(source[at], text);
                at += 1;
                if tag == " " {
                    output.push_str(text);
                }
            }
            _ => panic!("invalid diff line: {line:?}"),
        }
    }
    output.extend(source[at..].iter().copied());
    output
}

#[test]
fn diffs_apply_to_the_source_they_describe() {
    let body = "fun[] f(): int = {\nreturn 1;\n\n\n\n    var a: int = 2;\n    a;\n    a;\n    a;\n    a;\n    a;\n    a;\nreturn 2;\n};\n";
    for source in [
        body.to_string(),
        body.replace('\n', "\r\n"),
        body.trim_end().to_string(),
        "fun[] f(): int = { return 0; };".to_string(),
        "fun[] f(): int = { return 0; };\r\n".to_string(),
        format!("\n\n{body}\n\n"),
        "fun[] f(): str = { return \"a\r\nb\"; };\r\n".to_string(),
    ] {
        let formatted = format_document(&source);
        let diff = format_unified_diff(Path::new("a.fol"), &source, &formatted);
        assert_eq!(apply_diff(&source, &diff), formatted, "{diff}");
    }

    let result = FormatResult {
        canonical_path: PathBuf::from("a.fol"),
        original: "\nvar a: int = 1;\nvar b: int = 2;\n".to_string(),
        formatted: "var a: int = 1;\nvar b: int = 2;\n".to_string(),
        changed: true,
    };
    assert_eq!(result.changed_line_count(), 1);
}

#[test]
fn aligned_text_is_stable_when_it_meets_a_tab_stop() {
    let options = FormatOptions {
        tab_size: 8,
        insert_spaces: false,
    };
    let source = "fun[] f(): vec[int] = {\nreturn {1, 2,\n3, 4};\n};\n";
    let once = format_document_with_options(source, options);
    assert_eq!(
        once,
        "fun[] f(): vec[int] = {\n\treturn {1, 2,\n\t\t3, 4};\n};\n"
    );
    assert_eq!(format_document_with_options(&once, options), once);
}

#[test]
fn the_promises_of_a_routine_are_kept() {
    assert_unchanged(concat!(
        "fun[no_panic, no_alloc, no_io] half(x: int): int = {\n",
        "    return x / 2;\n",
        "};\n",
        "\n",
        "pro[exp; no_alloc] (Box[mut, bor])clear(): non = {\n",
        "    self.value = 0;\n",
        "};\n",
        "\n",
        "asm[x86_64, no_io] nop(): non = {\n",
        "    ret\n",
        "};\n",
    ));
    assert_unchanged(concat!(
        "fun[no_panic, req = by > 0, ens = true]\n",
        "half(x, by: int): int = {\n",
        "    return x / by;\n",
        "};\n",
    ));
}
