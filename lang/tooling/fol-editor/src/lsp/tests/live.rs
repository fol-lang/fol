//! A server that runs behind pipes, as an editor drives it.

use crate::EditorConfig;
use fol_json::{json, Value};
use std::io::{BufReader, PipeWriter, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(120);

pub(super) struct LiveServer {
    input: Option<PipeWriter>,
    output: mpsc::Receiver<Value>,
    server: Option<std::thread::JoinHandle<()>>,
    /// Everything the server sent, in order.
    pub(super) seen: Vec<Value>,
    last_id: i64,
}

/// What Neovim says it supports, as far as the server looks at it.
pub(super) fn pulling_client() -> Value {
    json!({
        "textDocument": { "diagnostic": { "dynamicRegistration": false } },
        "workspace": {
            "diagnostics": { "refreshSupport": true },
            "inlayHint": { "refreshSupport": true },
            "codeLens": { "refreshSupport": true }
        }
    })
}

impl LiveServer {
    /// Starts a server and introduces a client with `capabilities`.
    pub(super) fn start(root: &Path, capabilities: Value) -> Self {
        let (from_client, input) = std::io::pipe().unwrap();
        let (from_server, to_client) = std::io::pipe().unwrap();
        let (sender, output) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(from_server);
            while let Ok(Some(payload)) = super::super::transport::read_jsonrpc_payload(&mut reader)
            {
                if sender
                    .send(fol_json::from_slice(&payload).unwrap())
                    .is_err()
                {
                    break;
                }
            }
        });
        let server = std::thread::spawn(move || {
            let config = EditorConfig {
                async_proofs: true,
                ..EditorConfig::default()
            };
            let reader = BufReader::new(from_client);
            super::super::run_lsp_stdio_with_io(reader, to_client, config).unwrap();
        });
        let mut live = Self {
            input: Some(input),
            output,
            server: Some(server),
            seen: Vec::new(),
            last_id: 0,
        };
        let root = crate::EditorDocumentUri::from_file_path(root.to_path_buf()).unwrap();
        live.request(
            "initialize",
            json!({
                "rootUri": root.as_str(),
                "workspaceFolders": null,
                "capabilities": capabilities
            }),
        );
        live.notify("initialized", json!({}));
        live
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        let input = self.input.as_mut().unwrap();
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }

    pub(super) fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Sends a request without waiting for its answer.
    pub(super) fn ask(&mut self, method: &str, params: Value) -> i64 {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// Reads on until a message is `wanted`.
    pub(super) fn wait_for(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(message) = self.output.recv_timeout(left) else {
                panic!("no {what} among {:#?}", self.seen);
            };
            self.seen.push(message.clone());
            if wanted(&message) {
                return message;
            }
        }
    }

    pub(super) fn answer(&mut self, id: i64) -> Value {
        self.wait_for(&format!("answer to {id}"), |message| {
            message.get("method").is_none() && message["id"].as_i64() == Some(id)
        })
    }

    pub(super) fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.ask(method, params);
        let answer = self.answer(id);
        assert!(answer.get("error").is_none(), "{method}: {answer}");
        answer["result"].clone()
    }

    pub(super) fn open(&mut self, uri: &str, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": uri, "languageId": "fol", "version": 1, "text": text
            }}),
        );
    }

    pub(super) fn change(&mut self, uri: &str, version: i64, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }]
            }),
        );
    }

    pub(super) fn pull(&mut self, uri: &str) -> Value {
        let params = json!({ "textDocument": { "uri": uri } });
        self.request("textDocument/diagnostic", params)
    }

    /// Waits for a publication for `uri` with exactly the diagnostics `codes`.
    pub(super) fn wait_for_push(&mut self, uri: &str, codes: &[&str]) -> Value {
        self.wait_for(&format!("push of {codes:?} for {uri}"), |message| {
            message["method"] == "textDocument/publishDiagnostics"
                && message["params"]["uri"] == uri
                && codes_of(&message["params"]["diagnostics"]) == codes
        })
    }

    /// Shuts the server down as a client does, and returns all it ever sent.
    pub(super) fn stop(mut self) -> Vec<Value> {
        self.request("shutdown", Value::Null);
        self.notify("exit", json!({}));
        self.server.take().unwrap().join().unwrap();
        while let Ok(message) = self.output.recv() {
            self.seen.push(message);
        }
        self.seen
    }
}

pub(super) fn codes_of(diagnostics: &Value) -> Vec<String> {
    let list = diagnostics.as_array().expect("a list of diagnostics");
    let code = |item: &Value| item["code"].as_str().unwrap_or_default().to_string();
    list.iter().map(code).collect()
}

const MAIN: &str = "fun[] main(): int = {\n    return 0;\n};\n";
const HELPER: &str = "fun dbl(a: int): int = {\n    return a;\n};\n";
const LAWS: &str = concat!(
    "fun ff(a: int): int = {\n",
    "    return dbl(a);\n",
    "};\n",
    "thm same(a: int): ff(a) == a = prf {\n",
    "    unf ff;\n",
    "    rfl;\n",
    "};\n",
    "fun[] main(): int = {\n",
    "    return 0;\n",
    "};\n",
);

/// A package in a folder with a space, whose files on disk are not what the
/// tests put into the buffers.
fn package(label: &str) -> (fol_testkit::TempFixture, String, String) {
    let root = super::helpers::temp_root(&format!("live {label}"));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("build.fol"),
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"live\", version = \"0.1.0\" });\n",
            "    var graph = build.graph();\n",
            "    graph.add_exe({ name = \"live\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "    return;\n",
            "};\n",
        ),
    )
    .unwrap();
    std::fs::write(root.join("src/main.fol"), MAIN).unwrap();
    std::fs::write(root.join("src/helper.fol"), "").unwrap();
    let uri = |name: &str| {
        let path = root.join("src").join(name);
        let uri = crate::EditorDocumentUri::from_file_path(path).unwrap();
        uri.as_str().to_string()
    };
    let (main, helper) = (uri("main.fol"), uri("helper.fol"));
    (root, main, helper)
}

fn pushed_uris(seen: &[Value]) -> Vec<&str> {
    seen.iter()
        .filter(|message| message["method"] == "textDocument/publishDiagnostics")
        .filter_map(|message| message["params"]["uri"].as_str())
        .collect()
}

fn is_refresh(message: &Value, what: &str) -> bool {
    message["method"] == format!("workspace/{what}/refresh").as_str()
}

const AFTER_EMOJI: &str = "fun[] main(): int = {\n    var s: str = \"🚀🚀\"; return missing;\n};\n";

#[test]
fn a_client_that_asks_for_diagnostics_gets_a_list_and_no_pushes() {
    let (root, main, _) = package("pull");
    let mut live = LiveServer::start(&root, pulling_client());
    live.open(&main, AFTER_EMOJI);
    let report = live.pull(&main);
    assert_eq!(codes_of(&report["items"]), ["R1003"], "{report}");
    let start = &report["items"][0]["range"]["start"];
    assert_eq!(
        (&start["line"], &start["character"]),
        (&json!(1), &json!(32))
    );

    live.change(&main, 2, MAIN);
    let clean = live.pull(&main);
    assert_eq!(clean["kind"], "full");
    assert_eq!(clean["items"], json!([]), "a full report carries its items");
    let params = json!({
        "textDocument": { "uri": main },
        "previousResultId": clean["resultId"]
    });
    let same = live.request("textDocument/diagnostic", params);
    assert_eq!(same["kind"], "unchanged");
    assert!(same.get("items").is_none(), "{same}");

    let seen = live.stop();
    assert!(seen[0]["result"]["capabilities"]
        .get("diagnosticProvider")
        .is_some());
    assert_eq!(pushed_uris(&seen), Vec::<&str>::new());
}

#[test]
fn a_client_that_cannot_ask_is_sent_diagnostics_once() {
    let (root, main, _) = package("push");
    let mut live = LiveServer::start(&root, json!({}));
    live.open(&main, AFTER_EMOJI);
    let push = live.wait_for_push(&main, &["R1003"]);
    let start = &push["params"]["diagnostics"][0]["range"]["start"];
    assert_eq!(start["character"], json!(32));
    live.change(&main, 2, MAIN);
    live.wait_for_push(&main, &[]);
    let seen = live.stop();
    assert!(seen[0]["result"]["capabilities"]
        .get("diagnosticProvider")
        .is_none());
    assert_eq!(pushed_uris(&seen).len(), 2);
}

#[test]
fn proof_errors_follow_edits_of_other_files() {
    let (root, main, helper) = package("cross file");
    let mut live = LiveServer::start(&root, json!({}));
    live.open(&helper, HELPER);
    live.open(&main, LAWS);
    assert_eq!(live.pull(&main)["items"], json!([]));
    live.change(&helper, 2, &HELPER.replace("return a", "return 1"));
    live.wait_for_push(&main, &["V1004"]);
    assert_eq!(codes_of(&live.pull(&main)["items"]), ["V1004"]);
    live.change(&helper, 3, HELPER);
    live.wait_for_push(&main, &[]);
    assert_eq!(live.pull(&main)["items"], json!([]));

    // The same from a file that is only on disk.
    live.notify(
        "textDocument/didClose",
        json!({ "textDocument": { "uri": helper } }),
    );
    let path = root.join("src/helper.fol");
    std::fs::write(&path, HELPER.replace("return a", "return 1")).unwrap();
    let changed = json!({ "changes": [{ "uri": helper, "type": 2 }] });
    live.notify("workspace/didChangeWatchedFiles", changed);
    live.wait_for_push(&main, &["V1004"]);
    live.stop();
}

#[test]
fn a_client_that_asks_is_told_when_proofs_change_an_open_file() {
    let (root, main, helper) = package("cross pull");
    let mut live = LiveServer::start(&root, pulling_client());
    live.open(&helper, HELPER);
    live.open(&main, LAWS);
    live.change(&helper, 2, &HELPER.replace("return a", "return 1"));
    live.wait_for("refresh", |message| is_refresh(message, "diagnostic"));
    while codes_of(&live.pull(&main)["items"]) != ["V1004"] {
        live.wait_for("refresh", |message| is_refresh(message, "diagnostic"));
    }
    live.change(&helper, 3, HELPER);
    live.wait_for("refresh", |message| is_refresh(message, "diagnostic"));
    while live.pull(&main)["items"] != json!([]) {
        live.wait_for("refresh", |message| is_refresh(message, "diagnostic"));
    }
    assert_eq!(pushed_uris(&live.stop()), Vec::<&str>::new());
}

#[test]
fn a_request_for_goals_waits_for_the_proofs_and_nothing_else_does() {
    let (root, main, helper) = package("goals");
    let mut live = LiveServer::start(&root, pulling_client());
    let at = |line: u32, character: u32| {
        json!({
            "textDocument": { "uri": main },
            "position": { "line": line, "character": character }
        })
    };
    live.open(&helper, HELPER);
    live.open(&main, LAWS);
    let goals = live.ask("fol/goals", at(5, 4));
    let unwanted = live.ask("fol/goals", at(4, 4));
    live.notify("$/cancelRequest", json!({ "id": unwanted }));
    let hover = live.request("textDocument/hover", at(7, 8));
    assert!(hover["contents"].to_string().contains("main"), "{hover}");
    let is_answered =
        |live: &LiveServer, id: i64| live.seen.iter().any(|message| message["id"] == json!(id));
    assert!(!is_answered(&live, goals), "{:#?}", live.seen);
    let position = |id| {
        let is_it = move |message: &Value| message["id"] == json!(id);
        move |live: &LiveServer| live.seen.iter().position(is_it)
    };
    let found = live.answer(goals);
    assert_eq!(found["result"]["status"], "proved", "{found}");
    assert!(!found["result"]["goals"][0]["target"].is_null(), "{found}");
    let cancelled = position(unwanted)(&live).expect("an answer to the cancelled request");
    assert_eq!(live.seen[cancelled]["error"]["code"], json!(-32800));

    // Accepted from the cache now, so that the goals have to be traced.
    live.change(&main, 2, &format!("// moved\n{LAWS}"));
    let hints = json!({
        "textDocument": { "uri": main },
        "range": {
            "start": { "line": 0, "character": 0 },
            "end": { "line": 11, "character": 0 }
        }
    });
    let is_goal = |hint: &Value| {
        hint["label"]
            .as_str()
            .is_some_and(|label| label.contains('✓'))
    };
    let goal_lines = |found: &Value| -> Vec<u64> {
        let hints = found.as_array().unwrap().iter();
        let lines = hints.filter(|hint| is_goal(hint));
        lines
            .map(|hint| hint["position"]["line"].as_u64().unwrap())
            .collect()
    };
    let mut found = live.request("textDocument/inlayHint", hints.clone());
    while goal_lines(&found).is_empty() {
        live.wait_for("refresh", |message| is_refresh(message, "inlayHint"));
        found = live.request("textDocument/inlayHint", hints.clone());
    }
    assert_eq!(goal_lines(&found), [6]);
    live.stop();
}

#[test]
fn a_file_without_a_package_gets_its_errors_and_proofs() {
    let root = fol_testkit::TempFixture::new("live standalone");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("solo file.fol");
    std::fs::write(&path, "").unwrap();
    let uri = crate::EditorDocumentUri::from_file_path(path).unwrap();
    let uri = uri.as_str();
    let mut live = LiveServer::start(&root, pulling_client());
    let broken = "thm no(n: int): n == n + 1 = prf { /* 🚀 */ rfl; };\n";
    live.open(uri, &format!("{broken}{MAIN}"));
    while codes_of(&live.pull(uri)["items"]) != ["V1004"] {
        live.wait_for("refresh", |message| is_refresh(message, "diagnostic"));
    }
    let start = &live.pull(uri)["items"][0]["range"]["start"];
    assert_eq!(start["character"], json!(44));
    let seen = live.stop();
    assert!(!seen
        .iter()
        .any(|m| m.to_string().contains("fol_editor_overlay_")));
}

#[test]
fn progress_of_the_proofs_begins_and_ends() {
    let (root, main, helper) = package("progress");
    let window = json!({ "window": { "workDoneProgress": true } });
    let mut live = LiveServer::start(&root, window);
    live.open(&helper, HELPER);
    live.open(&main, LAWS);
    live.wait_for("begin", |message| {
        message["params"]["value"]["kind"] == "begin"
    });
    let end = live.wait_for("end", |message| message["params"]["value"]["kind"] == "end");
    assert_eq!(end["params"]["value"]["message"], "Verified 1 theorem(s)");
    live.stop();
}
