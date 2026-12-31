//! What the server says about buffers that the disk has never seen.

use super::super::EditorLspServer;
use super::helpers::{hosted_sample_package_root, open_document, sample_package_root};
use crate::{EditorConfig, EditorDocumentUri, LspDocumentSymbol, LspPosition};

const SHAPES: &str = r#"use std: pkg = {"std"};
con LIMIT: int = 5;
typ Color: ent = {
    con Red: int = 1;
    con Green: int = 2;
};
typ Point: rec = {
    var x: int;
    var next: opt[int];
};
typ Seg: rec = {
    var from: Point;
};
typ Rect: rec = {
    var width: int;
};
fun (Rect)area(scale: int): int = {
    return self.width * scale;
};
fun mk(a: int, b: int): Point = {
    return { x = a, next = nil };
};
fun[] main(): int = {
    var p: Point = mk(1, b = 2);
    var ms: map[str, Point] = {};
    var sg: Seg = { from = p };
    var r: Rect = { width = LIMIT };
    return p.x + r.area(2) + sg.from.x;
};
"#;

struct Buffer {
    server: EditorLspServer,
    uri: EditorDocumentUri,
    text: String,
    version: i64,
    _root: fol_testkit::TempFixture,
}

impl Buffer {
    /// Opens `text` over a file that holds an empty `main`.
    fn open(text: &str) -> Self {
        let (root, uri) = hosted_sample_package_root("unsaved");
        let mut server = EditorLspServer::new(EditorConfig::default());
        open_document(&mut server, uri.clone(), text);
        Self {
            server,
            uri: EditorDocumentUri::parse(&uri).unwrap(),
            text: text.to_string(),
            version: 1,
            _root: root,
        }
    }

    fn change(&mut self, text: &str) {
        self.version += 1;
        let document = fol_json::json!({ "uri": self.uri.as_str(), "version": self.version });
        let changes = fol_json::json!([{ "text": text }]);
        let params = fol_json::json!({ "textDocument": document, "contentChanges": changes });
        self.server
            .handle_notification(super::super::JsonRpcNotification {
                jsonrpc: "2.0".to_string(),
                method: "textDocument/didChange".to_string(),
                params: Some(params),
            })
            .unwrap();
        self.text = text.to_string();
    }

    /// Changes the buffer to `text` and returns where its `¦` was.
    fn type_at(&mut self, text: &str) -> LspPosition {
        let at = text.find('¦').unwrap();
        self.change(&text.replace('¦', ""));
        self.position(at)
    }

    fn position(&self, at: usize) -> LspPosition {
        let line = self.text[..at].rfind('\n').map_or(0, |found| found + 1);
        LspPosition {
            line: self.text[..line].matches('\n').count() as u32,
            character: self.text[line..at].chars().count() as u32,
        }
    }

    fn place(&self, needle: &str) -> LspPosition {
        self.position(self.text.find(needle).unwrap())
    }

    fn hover(&mut self, needle: &str) -> String {
        let place = self.place(needle);
        let hover = self.server.hover(&self.uri, place).unwrap();
        hover
            .unwrap_or_else(|| panic!("hover on {needle}"))
            .contents
    }

    /// The line that the definition of `needle` is on.
    fn definition(&mut self, needle: &str) -> String {
        let place = self.place(needle);
        let found = self.server.definition(&self.uri, place).unwrap();
        let found = found.unwrap_or_else(|| panic!("definition of {needle}"));
        assert_eq!(found.uri, self.uri.as_str(), "{needle}");
        let line = self.text.lines().nth(found.range.start.line as usize);
        line.unwrap().trim().to_string()
    }

    fn type_definition(&mut self, needle: &str) -> Option<u32> {
        let place = self.place(needle);
        let found = self.server.type_definition(&self.uri, place).unwrap();
        found.map(|found| found.range.start.line)
    }

    fn signature(&mut self, position: LspPosition) -> (String, Option<u32>) {
        let found = self.server.signature_help(&self.uri, position).unwrap();
        let found = found.expect("signature help");
        (found.signatures[0].label.clone(), found.active_parameter)
    }

    fn completion(&mut self, position: LspPosition) -> Vec<(String, u8, String)> {
        let found = self.server.completion(&self.uri, position, None).unwrap();
        let items = found.items.into_iter();
        items
            .map(|item| (item.label, item.kind, item.detail.unwrap_or_default()))
            .collect()
    }
}

#[test]
fn every_part_of_a_declaration_has_a_meaning() {
    let mut buffer = Buffer::open(SHAPES);
    for (needle, hover, line) in [
        ("x: int", "field x: int", "var x: int;"),
        ("x = a", "field x: int", "var x: int;"),
        ("from = p", "field from: Point", "var from: Point;"),
        ("from.x", "field from: Point", "var from: Point;"),
        ("Red: int", "variant Color::Red: int", "con Red: int = 1;"),
        ("b = 2", "parameter b", "fun mk(a: int, b: int): Point = {"),
        ("Point] = {}", "type Point", "typ Point: rec = {"),
    ] {
        let found = buffer.hover(needle);
        assert!(found.starts_with(hover), "{needle}: {found}");
        assert_eq!(buffer.definition(needle), line, "{needle}");
    }
    assert_eq!(buffer.hover("std: pkg"), "namespace std");
    let point = Some(6);
    assert_eq!(buffer.type_definition("mk(1"), point);
    assert_eq!(buffer.type_definition("ms: map"), point);
    assert_eq!(buffer.type_definition("from.x"), point);
}

#[test]
fn hover_and_definition_survive_errors_around_moved_lines() {
    let mut buffer = Buffer::open(SHAPES);
    let shifted = format!("// one\n// two\n{SHAPES}");
    let last = "    return p.x";
    for (broken, what) in [
        (
            shifted.replace(last, "    var bad = ;\n    return p.x"),
            "syntax",
        ),
        (
            shifted.replace(last, "    var bad = nowhere;\n    return p.x"),
            "name",
        ),
        (
            shifted.replace(last, "    var bad: int = \"a\";\n    return p.x"),
            "type",
        ),
    ] {
        buffer.change(&broken);
        let hovers = [
            ("sg: Seg", "binding sg: Seg"),
            ("mk(1", "routine mk: fun(int, int): Point"),
            ("area(2", "routine area: fun(int): int"),
            ("from.x", "field from: Point"),
        ];
        for (needle, expected) in hovers {
            assert_eq!(buffer.hover(needle), expected, "{what} error");
        }
        assert_eq!(
            buffer.definition("mk(1"),
            "fun mk(a: int, b: int): Point = {"
        );
        assert_eq!(
            buffer.definition("area(2"),
            "fun (Rect)area(scale: int): int = {"
        );
    }

    // Nothing was ever right here, so all there is comes from this text.
    let broken = SHAPES.replace(last, "    var bad: int = \"a\";\n    return p.x");
    let mut fresh = Buffer::open(&broken);
    assert_eq!(fresh.hover("mk(1"), "routine mk: fun(int, int): Point");
    assert_eq!(fresh.hover("from.x"), "field from: Point");
    let at = fresh.position(broken.find("2) + sg").unwrap());
    assert_eq!(fresh.signature(at).0, "area(scale: int): int");
}

#[test]
fn signature_help_works_while_the_call_is_typed() {
    let mut buffer = Buffer::open(SHAPES);
    for (statement, label, parameter) in [
        ("mk(1, ¦", "mk(a: int, b: int): Point", 1),
        ("mk(b = ¦", "mk(a: int, b: int): Point", 1),
        ("r.area(¦", "area(scale: int): int", 0),
        ("std::io::echo_int(¦", "echo_int(value: int): int", 0),
        (
            "std::fmt::pad_int(1, ¦",
            "pad_int(value: int, width: int): str",
            1,
        ),
        (
            "std::fmt::pad_int(width = ¦);",
            "pad_int(value: int, width: int): str",
            1,
        ),
    ] {
        let text = SHAPES.replace(
            "    return p.x",
            &format!("    {statement}\n    return p.x"),
        );
        let at = buffer.type_at(&text);
        assert_eq!(
            buffer.signature(at),
            (label.to_string(), Some(parameter)),
            "{statement}"
        );
    }
    let mut buffer = Buffer::open(SHAPES);
    for (statement, method) in [("v.push(¦", "push("), ("m.insert(¦", "insert(")] {
        let head = "    var[mut] v: vec[int] = {1};\n    var[mut] m: map[str, int] = {};\n    ";
        let statement = format!("{head}{statement}\n    return p.x");
        let at = buffer.type_at(&SHAPES.replace("    return p.x", &statement));
        let (label, _) = buffer.signature(at);
        assert!(label.starts_with(method), "{label}");
    }
}

#[test]
fn completion_offers_fields_constants_and_the_whole_library() {
    let mut buffer = Buffer::open(SHAPES);
    let mut complete = |statement: &str| {
        let text = SHAPES.replace(
            "    return p.x",
            &format!("    {statement}\n    return p.x"),
        );
        let at = buffer.type_at(&text);
        buffer.completion(at)
    };
    let fields: Vec<_> = complete("p.¦").into_iter().map(|item| item.0).collect();
    assert_eq!(fields, ["next", "x"], "the next line starts with a name");
    let limit = complete("LIM¦");
    let limit = limit.iter().find(|item| item.0 == "LIMIT").unwrap();
    assert_eq!(limit.1, 21, "a constant");
    let library: Vec<_> = complete("std::¦").into_iter().map(|item| item.0).collect();
    let root = fol_package::available_bundled_std_root().unwrap();
    let declared = fol_package::std_submodule_names(&root).unwrap();
    let missing: Vec<_> = declared.iter().filter(|m| !library.contains(m)).collect();
    assert!(missing.is_empty(), "{missing:?} not in {library:?}");
    let echo = complete("std::io::¦");
    let echo = echo.iter().find(|item| item.0 == "echo_int").unwrap();
    assert_eq!(echo.2, "echo_int(value: int): int");
}

#[test]
fn board_intrinsics_exist_where_the_board_has_them() {
    let (root, uri) = sample_package_root("unsaved_board");
    let build = concat!(
        "pro[] build(): non = {\n",
        "    var build = .build();\n",
        "    build.meta({ name = \"sample\", version = \"0.1.0\" });\n",
        "    var graph = build.graph();\n",
        "    graph.add_exe({ name = \"sample\", root = \"src/main.fol\", fol_model = \"core\", ",
        "target = \"riscv64gc-unknown-none-elf\", board = \"qemu-virt-rv64\" });\n",
        "};\n",
    );
    std::fs::write(root.join("build.fol"), build).unwrap();
    let text = "pro[] main(): non = {\n    var t: u32 = .board_ticks();\n};\n";
    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, uri.clone(), text);
    assert!(published[0].diagnostics.is_empty(), "{published:?}");
    let uri = EditorDocumentUri::parse(&uri).unwrap();
    let at = LspPosition {
        line: 1,
        character: 20,
    };
    let found = server.completion(&uri, at, None).unwrap();
    assert!(found.items.iter().any(|item| item.label == "board_ticks"));

    let mut plain = Buffer::open(SHAPES);
    let at = plain.type_at(&SHAPES.replace("    return p.x", "    var t = .bo¦\n    return p.x"));
    let offered = plain.completion(at);
    assert!(!offered.iter().any(|item| item.0.starts_with("board_")));
}

#[test]
fn the_outline_nests_members_and_covers_whole_declarations() {
    let mut buffer = Buffer::open(SHAPES);
    let symbols = buffer.server.document_symbols(&buffer.uri).unwrap();
    let find = |name: &str| symbols.iter().find(|symbol| symbol.name == name).unwrap();
    let members = |symbol: &LspDocumentSymbol| -> Vec<(String, u8)> {
        let children = symbol.children.iter();
        children
            .map(|child| (child.name.clone(), child.kind))
            .collect()
    };
    let owned = |pairs: &[(&str, u8)]| -> Vec<(String, u8)> {
        pairs
            .iter()
            .map(|(name, kind)| (name.to_string(), *kind))
            .collect()
    };
    for (name, kind, first, last) in [
        ("LIMIT", 14, 1, 1),
        ("Color", 10, 2, 5),
        ("Point", 23, 6, 9),
        ("area", 6, 16, 18),
        ("mk", 12, 19, 21),
    ] {
        let symbol = find(name);
        let lines = (symbol.range.start.line, symbol.range.end.line);
        assert_eq!((symbol.kind, lines), (kind, (first, last)), "{name}");
        assert_eq!(symbol.range.start.character, 0, "{name}");
    }
    assert_eq!(members(find("Color")), owned(&[("Red", 22), ("Green", 22)]));
    assert_eq!(members(find("Point")), owned(&[("x", 8), ("next", 8)]));
    assert_eq!(members(find("area")), owned(&[("scale", 13)]));
}
