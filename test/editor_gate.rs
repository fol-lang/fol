//! The language server as an editor meets it: the real `folc tool lsp` over
//! its pipes, with buffers that differ from the files on disk. Whatever it
//! offers to change is applied, and the real `folc code check` judges it.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use fol_json::{json, Value};
use fol_testkit::TempFixture;

const FOLC: &str = env!("CARGO_BIN_EXE_folc");

struct Editor {
    server: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    last_id: i64,
    buffers: BTreeMap<PathBuf, String>,
}

fn uri(path: &Path) -> String {
    let encode = |c: char| match c {
        ' ' => "%20".to_string(),
        c => c.to_string(),
    };
    let path = path.to_str().unwrap();
    format!("file://{}", path.chars().map(encode).collect::<String>())
}

fn path_of(uri: &str) -> PathBuf {
    PathBuf::from(uri.strip_prefix("file://").unwrap().replace("%20", " "))
}

impl Editor {
    fn start(root: &Path) -> Self {
        let mut server = Command::new(FOLC)
            .args(["tool", "lsp"])
            .current_dir(root)
            .env("XDG_CACHE_HOME", root.join(".cache"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = server.stdin.take().unwrap();
        let output = BufReader::new(server.stdout.take().unwrap());
        let mut editor = Self {
            server,
            input,
            output,
            last_id: 0,
            buffers: BTreeMap::new(),
        };
        let params = json!({ "rootUri": uri(root), "capabilities": {} });
        editor.request("initialize", params).unwrap();
        editor.notify("initialized", json!({}));
        editor
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        write!(self.input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn receive(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(self.output.read_line(&mut line).unwrap(), 0, "server gone");
            match line.trim().split_once(':') {
                Some((_, value)) => length = value.trim().parse().unwrap(),
                None => break,
            }
        }
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).unwrap();
        fol_json::from_slice(&body).unwrap()
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message = self.receive();
            if message.get("method").is_none() && message["id"] == json!(id) {
                return match message.get("error") {
                    Some(error) => Err(error["message"].as_str().unwrap().to_string()),
                    None => Ok(message["result"].clone()),
                };
            }
        }
    }

    /// Puts `text` into the buffer of `path`, without saving it.
    fn edit(&mut self, path: &Path, text: &str) {
        let version = self.last_id + 100;
        self.last_id += 1;
        let document = json!({ "uri": uri(path), "version": version });
        if self.buffers.contains_key(path) {
            let changes = json!([{ "text": text }]);
            let params = json!({ "textDocument": document, "contentChanges": changes });
            self.notify("textDocument/didChange", params);
        } else {
            let document = json!({
                "uri": uri(path), "version": version, "languageId": "fol", "text": text
            });
            self.notify("textDocument/didOpen", json!({ "textDocument": document }));
        }
        self.buffers.insert(path.to_path_buf(), text.to_string());
    }

    fn at(&mut self, method: &str, path: &Path, at: usize, more: Value) -> Result<Value, String> {
        let text = &self.buffers[path];
        let mut params = json!({
            "textDocument": { "uri": uri(path) },
            "position": position(text, at)
        });
        for (key, value) in more.as_object().unwrap().iter() {
            params[key.as_str()] = value.clone();
        }
        self.request(&format!("textDocument/{method}"), params)
    }

    fn diagnostics(&mut self, path: &Path) -> Vec<Value> {
        let params = json!({ "textDocument": { "uri": uri(path) } });
        let report = self.request("textDocument/diagnostic", params).unwrap();
        report["items"].as_array().expect("items").clone()
    }

    /// The titles and edits offered at the byte `at`.
    fn actions(&mut self, path: &Path, at: usize) -> Vec<(String, Value)> {
        let place = position(&self.buffers[path], at);
        let params = json!({
            "textDocument": { "uri": uri(path) },
            "range": { "start": place, "end": place },
            "context": { "diagnostics": [] }
        });
        let found = self.request("textDocument/codeAction", params).unwrap();
        let actions = found.as_array().unwrap().iter();
        actions
            .map(|a| (a["title"].as_str().unwrap().to_string(), a["edit"].clone()))
            .collect()
    }

    /// The buffers, and the files behind them, after `edit`.
    fn applied(&self, edit: &Value) -> BTreeMap<PathBuf, String> {
        let mut texts = self.buffers.clone();
        for (uri, edits) in edit["changes"].as_object().unwrap().iter() {
            let path = path_of(uri);
            let text = texts
                .entry(path.clone())
                .or_insert_with(|| std::fs::read_to_string(&path).unwrap());
            let mut places: Vec<(usize, usize, &str)> = edits
                .as_array()
                .unwrap()
                .iter()
                .map(|edit| {
                    let at = |end: &str| offset(text, &edit["range"][end]);
                    (at("start"), at("end"), edit["newText"].as_str().unwrap())
                })
                .collect();
            places.sort();
            for (start, end, new) in places.into_iter().rev() {
                text.replace_range(start..end, new);
            }
        }
        texts
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

fn position(text: &str, at: usize) -> Value {
    let line = text[..at].rfind('\n').map_or(0, |found| found + 1);
    json!({
        "line": text[..line].matches('\n').count(),
        "character": text[line..at].encode_utf16().count()
    })
}

fn offset(text: &str, position: &Value) -> usize {
    let line = position["line"].as_u64().unwrap() as usize;
    let mut left = position["character"].as_u64().unwrap() as usize;
    let start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
    let mut at = start;
    for c in text[start..].chars() {
        if left == 0 {
            break;
        }
        left -= c.len_utf16();
        at += c.len_utf8();
    }
    at
}

/// Runs `folc code check` in a copy of `root` that has `texts` saved.
fn check(root: &Path, texts: &BTreeMap<PathBuf, String>) -> Result<(), String> {
    let copy = TempFixture::new("editor_gate_check");
    copy_tree(root, &copy);
    for (path, text) in texts {
        std::fs::write(copy.join(path.strip_prefix(root).unwrap()), text).unwrap();
    }
    let output = Command::new(FOLC)
        .args(["code", "check"])
        .current_dir(copy.join("."))
        .output()
        .unwrap();
    if output.status.success() {
        return Ok(());
    }
    let (out, err) = (&output.stdout, &output.stderr);
    Err(String::from_utf8_lossy(&[out.as_slice(), err].concat()).into_owned())
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn package(label: &str, needs_std: bool) -> (TempFixture, PathBuf) {
    let root = TempFixture::new(&format!("editor gate {label}"));
    std::fs::create_dir_all(root.join("src")).unwrap();
    let std = match needs_std {
        true => "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n",
        false => "",
    };
    let build = format!(
        "pro[] build(): non = {{\n    var build = .build();\n    \
         build.meta({{ name = \"gate\", version = \"0.1.0\" }});\n{std}    \
         var graph = build.graph();\n    \
         graph.add_exe({{ name = \"gate\", root = \"src/main.fol\", fol_model = \"memo\" }});\n}};\n"
    );
    std::fs::write(root.join("build.fol"), build).unwrap();
    let main = root.join("src/main.fol");
    std::fs::write(&main, "fun[] main(): int = {\n    return 0;\n};\n").unwrap();
    (root, main)
}

const MAIN: &str = "fun[] main(): int = {\n    return 0;\n};\n";

fn labels(completion: &Value) -> BTreeSet<String> {
    let items = completion["items"].as_array().unwrap().iter();
    items
        .map(|item| item["label"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn completion_knows_the_names_of_an_unsaved_buffer() {
    for needs_std in [false, true] {
        let (root, main) = package("completion", needs_std);
        let mut editor = Editor::start(&root);
        editor.edit(&main, MAIN);
        for statement in ["¦", "tot¦", "var twice: int = tot¦", "p.¦", "return p.¦;"] {
            let marked = format!(
                "fun[] main(): int = {{\n    \
                 var total: int = 1;\n    var p: Point = {{ x = total }};\n    {statement}\n    \
                 return total;\n}};\nfun last(): int = {{\n    var other: int = 1;\n    \
                 return other;\n}};\ntyp Point: rec = {{\n    var x: int;\n}};\n"
            );
            let at = marked.find('¦').unwrap();
            editor.edit(&main, &marked.replace('¦', ""));
            let found = editor.at("completion", &main, at, json!({})).unwrap();
            let found = labels(&found);
            let wanted = if statement.contains("p.") {
                "x"
            } else {
                "total"
            };
            assert!(found.contains(wanted), "{statement}: {found:?}");
            assert!(!found.contains("other"), "{statement}: {found:?}");
        }
    }
}

const NAMES: &str = r#"typ Color: ent = {
    con Red: int = 1;
    con Green: int = 2;
};
typ Point: rec = {
    var x: int;
    var y: int;
};
typ Box(T): rec = {
    var item: T;
};
std Geo: pro = {
    fun area(): int;
};
typ Rect()(Geo): rec = {
    var width: int;
};
fun (Rect)area(): int = {
    return self.width;
};
fun (Point)get(): int = {
    return self.x + self.y;
};
fun add(a: int, b: int): int = {
    return a + b;
};
fun pick(T)(v: T): T = {
    return v;
};
fun[] main(): int = {
    var p: Point = { x = 1, y = 2 };
    var q: sub::Item = sub::make();
    var bx: Box[Point] = { item = p };
    var c: Color = Color::Red;
    var s: str = "😀 p.get()"; var e: int = 3; // p.get() e
    var r: Rect = { width = 3 };
    var[mut] tot: int = 0;
    var vv: vec[int] = {1, 2};
    loop (el in vv) { tot = tot + el; };
    when (c) { is(Color::Red) { tot = 1; } * { tot = 2; } };
    if (tot == e) {
        var p: int = 4;
        tot = p;
    }
    return bx.item.get() + q.count + q.grow(1) + sub::twice(e) + r.area() + add(a = 1, b = 2) + tot;
};
"#;

const SUB: &str = r#"typ[exp] Item: rec = {
    var count: int;
};
fun[exp] make(): Item = {
    return { count = 1 };
};
fun[exp] twice(n: int): int = {
    return n * 2;
};
fun[exp] (Item)grow(by_n: int): int = {
    return self.count + by_n;
};
"#;

/// The names of `text`, as byte ranges, without those in comments and quotes.
fn names(text: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut start = None;
    let mut is_code = true;
    let mut before = '\n';
    for (at, c) in text.char_indices().chain([(text.len(), '\n')]) {
        let is_name = c.is_ascii_alphanumeric() || c == '_';
        if is_code && is_name && start.is_none() {
            start = Some(at);
        } else if !is_name {
            if let Some(start) = start.take() {
                if !text[start..].starts_with(|c: char| c.is_ascii_digit()) {
                    found.push((start, at));
                }
            }
        }
        match c {
            '"' => is_code = !is_code,
            '/' if before == '/' => is_code = false,
            '\n' => is_code = true,
            _ => {}
        }
        before = c;
    }
    found
}

#[test]
fn a_cursor_behind_a_name_means_that_name_and_every_rename_compiles() {
    let (root, main) = package("names", false);
    let sub = root.join("src/sub/lib.fol");
    std::fs::create_dir_all(sub.parent().unwrap()).unwrap();
    std::fs::write(&sub, SUB).unwrap();
    let mut editor = Editor::start(&root);
    // Everything stands two lines further down than on disk.
    std::fs::write(&main, NAMES).unwrap();
    let text = format!("// unsaved\n\n{NAMES}");
    editor.edit(&main, &text);
    assert_eq!(editor.diagnostics(&main), Vec::<Value>::new());
    assert_eq!(check(&root, &editor.buffers), Ok(()));

    let mut renamed = BTreeSet::new();
    let mut refused = BTreeSet::new();
    for (start, end) in names(&text) {
        let word = &text[start..end];
        let place = format!("{word} at {}", position(&text, start));
        for method in ["hover", "definition", "references", "prepareRename"] {
            let more = json!({ "context": { "includeDeclaration": true } });
            let first = editor.at(method, &main, start, more.clone());
            let last = editor.at(method, &main, end, more);
            assert_eq!(first, last, "{method} on {place}");
        }
        let new_name = match word.starts_with(|c: char| c.is_uppercase()) {
            true => "Renamed",
            false => "renamed",
        };
        let prepared = editor.at("prepareRename", &main, end, json!({})).unwrap();
        let edit = editor.at("rename", &main, end, json!({ "newName": new_name }));
        let Ok(edit) = edit else {
            assert!(prepared.is_null(), "{place} was offered: {edit:?}");
            refused.insert(word.to_string());
            continue;
        };
        let range = &prepared["range"];
        let range = (offset(&text, &range["start"]), offset(&text, &range["end"]));
        assert_eq!(range, (start, end), "{place}");
        if renamed.insert(edit.to_string()) {
            let result = check(&root, &editor.applied(&edit));
            assert_eq!(result, Ok(()), "renaming {place}: {edit}");
        }
    }
    assert!(renamed.len() >= 35, "{}", renamed.len());
    assert!(refused.contains("sub"), "{refused:?}");
    for word in ["Red", "x", "item", "el", "T", "area", "a", "Item", "count"] {
        assert!(!refused.contains(word), "{word} in {refused:?}");
    }
}

#[test]
fn a_rename_reaches_the_other_packages_of_the_workspace() {
    let root = TempFixture::new("editor gate workspace");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("test/apps/showcases/plugin_workspace");
    copy_tree(&source, &root);
    let core = root.join("core/src/vocab/lib.fol");
    let app = root.join("app/src/main.fol");
    let on_disk = std::fs::read_to_string(&core).unwrap();
    let app_text = std::fs::read_to_string(&app).unwrap();
    // `app` is open with an unsaved line above everything.
    for opens_app in [false, true] {
        let mut editor = Editor::start(&root);
        if opens_app {
            editor.edit(&app, &format!("// unsaved\n{app_text}"));
        }
        let text = format!("\n{on_disk}");
        editor.edit(&core, &text);
        for (word, new_name) in [("is_valid", "is_fine"), ("Entry", "Record")] {
            let at = text.find(&format!("] {word}")).unwrap() + 2;
            let edit = editor
                .at("rename", &core, at, json!({ "newName": new_name }))
                .unwrap();
            let touched = edit["changes"].as_object().unwrap().iter().count();
            assert!(touched > 1, "{edit}");
            assert_eq!(check(&root, &editor.applied(&edit)), Ok(()), "{edit}");
        }
    }

    // A mounted folder is part of the paths that other packages write.
    let mount = root.join("core/src/lib.fol");
    let mounts = std::fs::read_to_string(&mount).unwrap();
    let mut editor = Editor::start(&root);
    editor.edit(&mount, &mounts);
    let at = mounts.find("use vocab").unwrap() + 4;
    if let Ok(edit) = editor.at("rename", &mount, at, json!({ "newName": "words" })) {
        assert_eq!(check(&root, &editor.applied(&edit)), Ok(()), "{edit}");
    }

    // A consumer that cannot be read stops the rename instead of breaking.
    let mut editor = Editor::start(&root);
    editor.edit(&app, &format!("{app_text}\nfun broken( = {{\n"));
    editor.edit(&core, &on_disk);
    let at = on_disk.find("] is_valid").unwrap() + 2;
    let refused = editor.at("rename", &core, at, json!({ "newName": "is_fine" }));
    let refused = refused.unwrap_err();
    assert!(refused.contains("has errors"), "{refused}");
}

/// Applies the action that fills the `when` at `when` and returns the result.
fn filled(editor: &mut Editor, main: &Path) -> Option<BTreeMap<PathBuf, String>> {
    let at = editor.buffers[main].rfind("when (").unwrap();
    let actions = editor.actions(main, at);
    let action = actions.iter().find(|(title, _)| title.contains("when"))?;
    Some(editor.applied(&action.1))
}

#[test]
fn filled_when_arms_compile_and_are_only_offered_when_missing() {
    const TYPES: &str = concat!(
        "typ Color: ent = {\n    con Red: int = 1;\n    con Green: int = 2;\n};\n",
        "typ Shape: ent = {\n    var Circle: int = 0;\n    var Dot;\n};\n",
    );
    let (root, main) = package("arms", false);
    let mut editor = Editor::start(&root);
    let arms = [
        // What is tested, the arms that are there, and how many are missing.
        ("Color", vec!["is(Color::Red) { return 1; }"], 1),
        ("Color", vec![], 2),
        (
            "Color",
            vec!["is(Color::Red) { }", "is(Color::Green) { }"],
            0,
        ),
        ("Color", vec!["is(Color::Red) { }", "* { }"], 0),
        ("Shape", vec!["is(Shape::Dot) { return 1; }"], 1),
        ("Shape", vec!["is(Shape::Circle(r)) { return r; }"], 1),
        (
            "Shape",
            vec!["is(Shape::Circle(_)) { }", "is(Shape::Dot) { }"],
            0,
        ),
        ("bol", vec!["is(true) { return 1; }"], 1),
        ("bol", vec!["is(false) { return 1; }"], 1),
        ("bol", vec!["case(true) { return 1; }"], 1),
        ("bol", vec!["is(true) { }", "is(false) { }"], 0),
        ("bol", vec!["* { }"], 0),
        ("opt[int]", vec!["on(v) { return v; }"], 1),
        ("opt[int]", vec![], 2),
        ("opt[int]", vec!["on(v) { return v; }", "* { }"], 0),
        ("err[int]", vec!["on(v) { return v; }"], 1),
        ("int", vec!["is(1) { return 1; }"], 1),
    ];
    for (ty, present, missing) in arms {
        for one_line in [false, true] {
            // An arm in a comment does not count.
            let (first, between, last) = match one_line {
                true => (" ", " ", " "),
                false => (
                    "\n        // is(Color::Green) { }\n        ",
                    "\n        ",
                    "\n    ",
                ),
            };
            for returns_after in [true, false] {
                let body = present.join(between);
                let after = if returns_after { "    return 0;\n" } else { "" };
                let text = format!(
                    "{TYPES}fun f(c: {ty}): int = {{\n    when (c) {{{first}{body}{last}}};\n\
                     {after}}};\n{MAIN}"
                );
                editor.edit(&main, &text);
                let result = filled(&mut editor, &main);
                if missing == 0 {
                    assert!(result.is_none(), "{text}");
                    continue;
                }
                let is_whole = returns_after || present.iter().all(|arm| arm.contains("return"));
                let Some(result) = result else {
                    assert!(!is_whole, "nothing offered for\n{text}");
                    continue;
                };
                assert_eq!(check(&root, &result), Ok(()), "{}", result[&main]);
                let arms = |text: &str| {
                    let heads = ["is (", "on (", "* {"].iter();
                    heads.map(|head| text.matches(head).count()).sum::<usize>()
                };
                let added = arms(&result[&main]) - arms(&text);
                assert_eq!(added, missing, "{}", result[&main]);
            }
        }
    }
}

#[test]
fn proof_fixes_replace_the_failing_tactic_and_nothing_else() {
    let (root, main) = package("proofs", false);
    let mut editor = Editor::start(&root);
    // A theorem with `¦rfl;¦` around what a fix may replace.
    let failing = [
        "thm[exp] foo(n: int): n == n + 1 = prf { ¦rfl;¦ };",
        "thm foo(n: int): n == n + 1 = prf {\n    ¦rfl;¦ // keep me\n};",
        "thm foo(b: bol, n: int): n == n + 1 = prf {\n    cas b {\n        \
         is true -> { ¦rfl;¦ };\n        is false -> { admit; };\n    };\n};",
        "thm foo(b: bol, n: int): n == n + 1 = prf {\n    cas b {\n        \
         is true -> ¦rfl;¦\n        is false -> { admit; };\n    };\n};",
    ];
    for theorem in failing {
        let from = theorem.find('¦').unwrap();
        let until = theorem.rfind('¦').unwrap() - '¦'.len_utf8();
        let text = format!("{}\n{MAIN}", theorem.replace('¦', ""));
        editor.edit(&main, &text);
        let found = editor.diagnostics(&main);
        assert_eq!(found[0]["code"], "V1004", "{found:?}");
        let actions = editor.actions(&main, from);
        assert!(actions.iter().any(|(title, _)| title.contains("admit;")));
        for (title, edit) in actions {
            if title.starts_with("Implement") {
                continue;
            }
            let fixed = &editor.applied(&edit)[&main];
            assert!(fixed.starts_with(&text[..from]), "{title}:\n{fixed}");
            assert!(fixed.ends_with(&text[until..]), "{title}:\n{fixed}");
            if title.contains("admit;") {
                assert_eq!(check(&root, &editor.applied(&edit)), Ok(()), "{fixed}");
            }
        }
    }

    let unfinished = [
        "thm foo(n: int): n == n = prf { };",
        "thm foo(n: int): n == n = prf {\n};",
        "thm foo(n: int): 0 <= n -> n == n = prf {\n    fix h;\n};",
        "thm foo(b: bol, n: int): n == n = prf {\n    cas b {\n        is true -> { };\n        \
         is false -> { rfl; };\n    };\n};",
        "thm foo(b: bol, n: int): 0 <= n -> n == n = prf {\n    cas b {\n        \
         is true -> fix h;\n        is false -> { fix h; rfl; };\n    };\n};",
    ];
    for theorem in unfinished {
        let text = format!("{theorem}\n{MAIN}");
        editor.edit(&main, &text);
        let found = editor.diagnostics(&main);
        assert_eq!(found[0]["code"], "V1002", "{theorem} {found:?}");
        let at = offset(&text, &found[0]["range"]["start"]);
        let actions = editor.actions(&main, at);
        for wanted in ["admit;", "rfl;"] {
            let action = actions.iter().find(|(title, _)| title.contains(wanted));
            let (_, edit) = action.unwrap_or_else(|| panic!("{wanted} for {theorem}"));
            let fixed = editor.applied(edit);
            assert_eq!(check(&root, &fixed), Ok(()), "{}", fixed[&main]);
            assert!(!fixed[&main].contains("{rfl"), "{}", fixed[&main]);
        }
    }
}

#[test]
fn stubs_for_a_standard_compile() {
    let (root, main) = package("stubs", false);
    let mut editor = Editor::start(&root);
    let text = format!(
        "std Geo: pro = {{\n    fun area(scale: int): int;\n    pro draw(): non;\n}};\n\
         typ Rect()(Geo): rec = {{\n    var width: int;\n}};\n{MAIN}"
    );
    editor.edit(&main, &text);
    let actions = editor.actions(&main, text.find("Rect").unwrap());
    let (_, edit) = actions
        .iter()
        .find(|(title, _)| title.starts_with("Implement"))
        .expect("stubs");
    let fixed = editor.applied(edit);
    assert_eq!(check(&root, &fixed), Ok(()), "{}", fixed[&main]);
}

#[test]
fn every_builtin_method_that_completion_offers_compiles() {
    let (root, main) = package("methods", false);
    let mut editor = Editor::start(&root);
    editor.edit(&main, MAIN);
    let calls = [
        ("v", "vec[int] = {1, 2}", "push(3) pop() reserve(8) sort() insert_at(0,4) swap(0,1) remove_at(0) truncate(1) clear()"),
        ("m", "map[str, int] = {}", "insert(\"a\",1) get(\"a\") contains(\"a\") keys() values() remove(\"a\") clear()"),
        ("r", "rel[int, int] = {}", "add(1,2) has(1,2) len() remove(1,2)"),
    ];
    for (name, ty, calls) in calls {
        let head = format!("fun[] main(): int = {{\n    var[mut] {name}: {ty};\n");
        let text = format!("{head}    {name}.\n    return 0;\n}};\n");
        editor.edit(&main, &text);
        let at = head.len() + 4 + name.len() + 1;
        let offered = editor.at("completion", &main, at, json!({})).unwrap();
        let known: BTreeSet<_> = calls
            .split(' ')
            .map(|call| call.split('(').next().unwrap().to_string())
            .collect();
        assert_eq!(labels(&offered), known);
        for call in calls.split(' ') {
            for statement in [
                format!("{name}.{call};"),
                format!("var got = {name}.{call};"),
            ] {
                let text = format!("{head}    {statement}\n    return 0;\n}};\n");
                if check(&root, &BTreeMap::from([(main.clone(), text)])).is_ok() {
                    break;
                }
                assert!(statement.starts_with(&format!("{name}.")), "{name}.{call}");
            }
        }
    }
}
