//! rhun-tailwindcss-lsp: Tailwind CSS language features in rhun from the Tailwind CSS language
//! server (@tailwindcss/language-server), which the release ships beside this program and Node.js
//! runs. It keeps the open documents in step with the server, shows its diagnostics, and answers
//! rhun's completion, hover, color and code action requests by asking the server. The protocol:
//! https://rhun.app/extensions/v1/ and v1.1/; the SDK: rhun-ext (rust/rhun-ext in
//! rhun-editor/extension-protocol).

mod convert;
mod docs;
mod server;
mod text;
mod uri;

use convert::Source;
use docs::Docs;
use rhun_ext::complete::Trigger;
use rhun_ext::{
    parse_edits, run, Action, CodeActionsRequest, CompleteRequest, CompletionList, Doc,
    DocumentColor, Event, Ext, Feature, Hover, HoverRequest, LinesRequest, Opened, Pos, Range,
    Resolution, ResolveRequest, Target,
};
use serde_json::{json, Value};
use server::{Incoming, Server, Writer};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use text::Lines;

/// The oldest Node.js the server runs on (its package.json's engines).
const NODE_MAJOR: u32 = 18;
/// The server's folder beside this program (tools/fetch-tailwindcss.sh puts it there).
const SERVER_DIR: &str = "tailwindcss-language-server";

/// Deadlines for the server's answers, inside rhun's own limits for each query.
const INITIALIZE: Duration = Duration::from_secs(60);
const QUICK: Duration = Duration::from_millis(900); // completion resolve: rhun waits 1 s
// completion: rhun keeps asking while the list shows, but rhun's requests wait one at a time,
// edits included, so no answer may hold them up for long
const TYPING: Duration = Duration::from_secs(3);
const HOVER: Duration = Duration::from_millis(2500); // rhun waits 3 s
const ACTIONS: Duration = Duration::from_millis(4500);
const COLORS: Duration = Duration::from_secs(9); // rhun gives up after 10 s

#[derive(Default)]
struct State {
    docs: Docs,
    /// The diagnostics the server last sent for each document, as it sent them, with the
    /// document's version then: its code actions need them back.
    diags: HashMap<Doc, (i64, Value)>,
    /// The running server, once it answered `initialize`.
    server: Option<Arc<Server>>,
    starting: bool,
    /// Counts starts: a server whose start or exit belongs to an older one is ignored.
    generation: u64,
}

type Shared = Arc<Mutex<State>>;

#[derive(Default)]
struct Tailwind {
    state: Shared,
    project: Option<String>,
}

impl Tailwind {
    /// Starts the server on a thread, unless one runs.
    fn start(&self, ext: &Ext) {
        let generation = {
            let mut st = self.state.lock().unwrap();
            if st.starting || st.server.is_some() {
                return;
            }
            st.starting = true;
            st.generation += 1;
            st.generation
        };
        let (ext, state, project) = (ext.clone(), self.state.clone(), self.project.clone());
        thread::spawn(move || {
            if let Err(e) = start_server(&ext, &state, project, generation) {
                eprintln!("tailwindcss-lsp: {e}");
                let _ = ext.status(&format!("Tailwind CSS: {e}"));
                let mut st = state.lock().unwrap();
                if st.generation == generation {
                    st.starting = false;
                }
            }
        });
    }

    /// Stops the server, if one runs; `grace` for it to leave by itself.
    fn stop(&self, grace: Duration) {
        let server = {
            let mut st = self.state.lock().unwrap();
            st.generation += 1; // its exit is expected now
            st.starting = false;
            st.server.take()
        };
        if let Some(s) = server {
            s.stop(grace);
        }
    }

    /// Waits while the server starts, at most `limit`; how long it waited.
    fn wait_started(&self, limit: Duration) -> Duration {
        let t = Instant::now();
        while t.elapsed() < limit {
            let st = self.state.lock().unwrap();
            if !st.starting || st.server.is_some() {
                break;
            }
            drop(st);
            thread::sleep(Duration::from_millis(50));
        }
        t.elapsed()
    }

    /// The server and a snapshot of a document for a query; `None` before the server is ready
    /// or for a document it was not told about.
    fn query(&self, doc: Doc) -> Option<(Arc<Server>, Value, Vec<u8>)> {
        let st = self.state.lock().unwrap();
        let server = st.server.clone()?;
        let d = st.docs.get(doc)?;
        Some((server, docs::text_document(d), d.text.clone()))
    }

    /// Asks the server about a document; the result (`None` for null or an error) and the text
    /// it refers to.
    fn ask(
        &self,
        doc: Doc,
        method: &str,
        params: impl FnOnce(Value, &Lines) -> Value,
        timeout: Duration,
    ) -> Option<(Value, Vec<u8>)> {
        let (server, td, text) = self.query(doc)?;
        let params = params(td, &Lines::new(&text));
        match server.request(method, params, timeout) {
            Ok(v) if !v.is_null() => Some((v, text)),
            Ok(_) => None,
            Err(e) => {
                eprintln!("tailwindcss-lsp: {method}: {e}");
                None
            }
        }
    }

    /// A file's text for converting the server's positions: the open document's, else the disk's.
    fn source(&self) -> impl FnMut(&str) -> Option<Source> + '_ {
        move |path: &str| {
            {
                let st = self.state.lock().unwrap();
                if let Some((doc, d)) = st.docs.by_uri(&uri::from_path(path)) {
                    return Some(Source {
                        open: Some((doc, d.version)),
                        text: d.text.clone(),
                    });
                }
            }
            std::fs::read(path).ok().map(Source::disk)
        }
    }

    fn opened(&mut self, ext: &Ext, o: &Opened) {
        if docs::language_id(&o.path).is_none() {
            return;
        }
        // the text as it is now: edits events up to this version are skipped when they come
        let Ok((text, version)) = ext.text(o.doc) else {
            return;
        };
        let mut st = self.state.lock().unwrap();
        let server = st.server.clone();
        if let (Some(d), Some(s)) = (st.docs.open(o.doc, &o.path, text, version), server) {
            s.notify("textDocument/didOpen", docs::did_open(d));
        }
    }

    fn edits(&mut self, ext: &Ext, ev: &Event) {
        let (doc, version) = (ev.num(0) as Doc, ev.num(1));
        let result = match parse_edits(&ev.body) {
            Ok(edits) => self.state.lock().unwrap().docs.edit(doc, version, &edits),
            Err(e) => Err(e),
        };
        match result {
            Ok(Some(params)) => self.notify("textDocument/didChange", params),
            Ok(None) => {}
            Err(e) => {
                eprintln!("tailwindcss-lsp: edits of document {doc}: {e}; fetching its text again");
                self.resync(ext, doc);
            }
        }
    }

    fn resync(&mut self, ext: &Ext, doc: Doc) {
        let Ok((text, version)) = ext.text(doc) else {
            return;
        };
        let params = self.state.lock().unwrap().docs.replace(doc, version, text);
        if let Some(p) = params {
            self.notify("textDocument/didChange", p);
        }
    }

    fn notify(&self, method: &str, params: Value) {
        if let Some(s) = &self.state.lock().unwrap().server {
            s.notify(method, params);
        }
    }
}

impl rhun_ext::Handler for Tailwind {
    fn ready(&mut self, ext: &Ext, project: Option<&str>) {
        self.project = project.map(str::to_string);
        self.start(ext);
    }

    fn event(&mut self, ext: &Ext, ev: &Event) {
        match ev.name.as_str() {
            "opened" => {
                if let Some(o) = Opened::parse(ev) {
                    self.opened(ext, &o);
                }
            }
            "edits" => self.edits(ext, ev),
            "resync" => self.resync(ext, ev.num(0) as Doc),
            "saved" => {
                let st = self.state.lock().unwrap();
                if let (Some(s), Some(d)) = (&st.server, st.docs.get(ev.num(0) as Doc)) {
                    s.notify(
                        "textDocument/didSave",
                        json!({ "textDocument": docs::text_document(d) }),
                    );
                }
            }
            "closed" => {
                let mut st = self.state.lock().unwrap();
                let doc = ev.num(0) as Doc;
                st.diags.remove(&doc);
                if let Some(d) = st.docs.close(doc) {
                    if let Some(s) = &st.server {
                        s.notify(
                            "textDocument/didClose",
                            json!({ "textDocument": docs::text_document(&d) }),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn command(&mut self, ext: &Ext, name: &str, _doc: Doc) {
        if name == "restart" {
            self.stop(Duration::from_secs(2));
            let _ = ext.status("Tailwind CSS: restarting…");
            self.start(ext);
        }
    }

    fn complete(&mut self, ext: &Ext, req: &CompleteRequest) -> CompletionList {
        let context = match req.trigger {
            Trigger::Char(c) => json!({ "triggerKind": 2, "triggerCharacter": c.to_string() }),
            Trigger::Incomplete => json!({ "triggerKind": 3 }),
            _ => json!({ "triggerKind": 1 }),
        };
        let params = |td, lines: &Lines| {
            json!({ "textDocument": td, "position": lines.to_lsp(req.at), "context": context })
        };
        let Some((v, text)) = self.ask(req.doc, "textDocument/completion", params, TYPING) else {
            return CompletionList::default();
        };
        // the server resolves every item (resolveProvider): its CSS comes as the detail
        convert::completion(
            &v,
            &Lines::new(&text),
            req.at,
            ext.has(Feature::CompleteItems),
            ext.has(Feature::Snippets),
        )
    }

    fn complete_resolve(&mut self, _ext: &Ext, req: &ResolveRequest) -> Resolution {
        let mut out = Resolution::default();
        let Some((server, _, text)) = self.query(req.doc) else {
            return out;
        };
        let Ok(item) = serde_json::from_slice::<Value>(&req.data) else {
            return out;
        };
        match server.request("completionItem/resolve", item.clone(), QUICK) {
            Ok(v) => {
                out.doc = convert::markup(&v["documentation"]);
                out.detail = v["detail"]
                    .as_str()
                    .filter(|d| !d.is_empty())
                    .map(str::to_string);
                if !convert::has_edits(&item) {
                    out.edits = convert::text_edits(&v["additionalTextEdits"], &Lines::new(&text));
                }
            }
            Err(e) => eprintln!("tailwindcss-lsp: completionItem/resolve: {e}"),
        }
        out
    }

    fn hover(&mut self, _ext: &Ext, req: &HoverRequest) -> Option<Hover> {
        let params = |td, lines: &Lines| json!({ "textDocument": td, "position": lines.to_lsp(req.at) });
        let (v, text) = self.ask(req.doc, "textDocument/hover", params, HOVER)?;
        let body = convert::markup(&v["contents"]);
        if body.trim().is_empty() {
            return None;
        }
        let range = match v.get("range") {
            Some(r) => Lines::new(&text).range(r),
            None => Range::new(Pos::new(0, 0), Pos::new(0, 0)), // the position only
        };
        Some(Hover::new(range, &body))
    }

    fn colors(&mut self, _ext: &Ext, req: &LinesRequest) -> Vec<DocumentColor> {
        // rhun asks when the document becomes active, which is often while the server starts,
        // and not again until an edit or a scroll: wait for the start rather than answer nothing
        let waited = self.wait_started(COLORS / 2);
        let params = |td, _: &Lines| json!({ "textDocument": td });
        match self.ask(req.doc, "textDocument/documentColor", params, COLORS - waited) {
            Some((v, text)) => convert::colors(&v, &Lines::new(&text), req.first, req.last),
            None => vec![],
        }
    }

    fn code_actions(&mut self, _ext: &Ext, req: &CodeActionsRequest) -> Vec<Action> {
        // the diagnostics rhun names, as the server sent them; none when the document changed
        // since (their ranges would be stale: the server sends fresh ones soon)
        let sent = {
            let st = self.state.lock().unwrap();
            match (st.diags.get(&req.doc), st.docs.get(req.doc)) {
                (Some((version, v)), Some(d)) if *version == d.version => v.clone(),
                _ => Value::Array(vec![]),
            }
        };
        let picked: Vec<&Value> = req
            .diagnostics
            .iter()
            .filter_map(|id| convert::diagnostic_by_id(&sent, id))
            .collect();
        let mut context = json!({
            "diagnostics": picked,
            "triggerKind": if req.trigger == "auto" { 2 } else { 1 },
        });
        if !req.kinds.is_empty() {
            context["only"] = json!(req.kinds);
        }
        let params = |td, lines: &Lines| {
            let range = json!({ "start": lines.to_lsp(req.range.start), "end": lines.to_lsp(req.range.end) });
            json!({ "textDocument": td, "range": range, "context": context })
        };
        match self.ask(req.doc, "textDocument/codeAction", params, ACTIONS) {
            Some((v, _)) => convert::actions(&v, &sent, &mut self.source()),
            None => vec![],
        }
    }

    fn bye(&mut self, _ext: &Ext) {
        // rhun waits a second
        self.stop(Duration::from_millis(300));
    }
}

/// The major version `node --version` prints (`v24.14.0` → 24).
fn node_major(version: &str) -> Option<u32> {
    version.trim().strip_prefix('v')?.split('.').next()?.parse().ok()
}

/// Checks that Node.js is on PATH and new enough, with a message that says what to do if not.
fn check_node() -> Result<(), String> {
    let mut cmd = Command::new("node");
    cmd.arg("--version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            format!("Node.js is not on PATH: install Node.js {NODE_MAJOR} or later")
        }
        _ => format!("running node: {e}"),
    })?;
    let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match node_major(&version) {
        Some(major) if major >= NODE_MAJOR => Ok(()),
        _ => Err(format!(
            "needs Node.js {NODE_MAJOR} or later, node --version says {version:?}"
        )),
    }
}

/// Starts the server, says `initialize`, then tells it about the open documents.
fn start_server(
    ext: &Ext,
    state: &Shared,
    project: Option<String>,
    generation: u64,
) -> Result<(), String> {
    let _ = ext.status("Tailwind CSS: starting…");
    check_node()?;
    let exe = std::env::current_exe().map_err(|e| format!("this program's path: {e}"))?;
    let script: PathBuf = exe
        .with_file_name(SERVER_DIR)
        .join("bin")
        .join("tailwindcss-language-server");
    if !script.is_file() {
        return Err(format!("the bundled server is missing: {}", script.display()));
    }

    let on_message = {
        let (ext, state, project) = (ext.clone(), state.clone(), project.clone());
        move |msg: Incoming, w: &Writer| match msg {
            Incoming::Notification { method, params } => {
                notification(&ext, &state, &method, &params)
            }
            Incoming::Request { id, method, params } => {
                request(project.as_deref(), w, id, &method, &params)
            }
        }
    };
    let on_exit = {
        let (ext, state) = (ext.clone(), state.clone());
        move || {
            let mut st = state.lock().unwrap();
            if st.generation == generation {
                st.server = None;
                st.starting = false;
                drop(st);
                eprintln!("tailwindcss-lsp: the server stopped");
                let _ = ext.status(
                    "Tailwind CSS stopped: Restart Tailwind CSS Language Server starts it again",
                );
            }
        }
    };
    let args = [script.as_os_str(), OsStr::new("--stdio")];
    let server = Server::start("node", &args, project.as_deref(), on_message, on_exit)
        .map_err(|e| format!("starting node {}: {e}", script.display()))?;

    let root = project.as_deref().map(uri::from_path);
    let folders = root
        .as_ref()
        .map(|u| json!([{ "uri": u, "name": folder_name(project.as_deref()) }]));
    let params = json!({
        "processId": std::process::id(),
        "clientInfo": { "name": "rhun-tailwindcss-lsp", "version": env!("CARGO_PKG_VERSION") },
        "rootUri": root,
        "workspaceFolders": folders,
        "capabilities": client_capabilities(),
    });
    let result = server
        .request("initialize", params, INITIALIZE)
        .map_err(|e| {
            server.stop(Duration::from_millis(300));
            format!("initialize: {e}")
        })?;
    if let Some(enc) = result["capabilities"]["positionEncoding"]
        .as_str()
        .filter(|&e| e != "utf-16")
    {
        server.stop(Duration::from_millis(300));
        return Err(format!("the server chose the position encoding {enc}"));
    }
    server.notify("initialized", json!({}));

    let server = Arc::new(server);
    let mut st = state.lock().unwrap();
    if st.generation != generation {
        // restarted or stopped meanwhile
        drop(st);
        server.stop(Duration::from_millis(300));
        return Ok(());
    }
    for d in st.docs.all() {
        server.notify("textDocument/didOpen", docs::did_open(d));
    }
    st.server = Some(server);
    st.starting = false;
    drop(st);
    let _ = ext.status("Tailwind CSS");
    Ok(())
}

fn folder_name(project: Option<&str>) -> String {
    let p = project.unwrap_or("").trim_end_matches(['/', '\\']);
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

/// What this client handles: push diagnostics, completion with resolve, Markdown hovers, colors
/// and code actions with edits. It does not watch files for the server
/// (`didChangeWatchedFiles` without dynamic registration): the server then watches the project
/// itself with its bundled @parcel/watcher, and sees a changed configuration on its own.
fn client_capabilities() -> Value {
    json!({
        "general": { "positionEncodings": ["utf-16"] },
        "window": { "showMessage": { "messageActionItem": {} } },
        "workspace": {
            "workspaceFolders": true,
            "configuration": true,
            "didChangeWatchedFiles": { "dynamicRegistration": false },
        },
        "textDocument": {
            "synchronization": { "didSave": true, "dynamicRegistration": false },
            "publishDiagnostics": { "tagSupport": { "valueSet": [1, 2] }, "codeDescriptionSupport": true },
            "completion": {
                "contextSupport": true,
                "completionItem": {
                    "snippetSupport": false,
                    "documentationFormat": ["markdown", "plaintext"],
                    "resolveSupport": { "properties": ["documentation", "detail", "additionalTextEdits"] },
                },
            },
            "hover": { "contentFormat": ["markdown", "plaintext"] },
            "colorProvider": {},
            "codeAction": {
                "codeActionLiteralSupport": { "codeActionKind": { "valueSet": ["quickfix", "refactor", "source"] } },
                "isPreferredSupport": true,
            },
        },
    })
}

fn notification(ext: &Ext, state: &Shared, method: &str, params: &Value) {
    match method {
        "textDocument/publishDiagnostics" => {
            let Some(u) = params["uri"].as_str() else {
                return;
            };
            let (doc, version, marks) = {
                let mut st = state.lock().unwrap();
                let Some((doc, d)) = st.docs.by_uri(u) else {
                    return;
                };
                let version = d.version;
                let marks = convert::diagnostics(&params["diagnostics"], &Lines::new(&d.text));
                st.diags.insert(doc, (version, params["diagnostics"].clone()));
                (doc, version, marks)
            };
            // with ids (file-diagnostics), code actions can name the ones they fix
            let sent = if ext.has(Feature::FileDiagnostics) {
                ext.file_diagnostics(&Target::Doc(doc), Some(version), &marks)
            } else {
                ext.diagnostics(doc, version, &marks)
            };
            if let Err(e) = sent {
                eprintln!("tailwindcss-lsp: diagnostics: {e}");
            }
        }
        "window/showMessage" => {
            let msg = params["message"].as_str().unwrap_or("");
            match params["type"].as_u64() {
                Some(1) | Some(2) => {
                    let _ = ext.toast(&format!("Tailwind CSS: {msg}"));
                }
                _ => eprintln!("tailwindcss: {msg}"),
            }
        }
        "window/logMessage" => eprintln!("tailwindcss: {}", params["message"].as_str().unwrap_or("")),
        _ => {}
    }
}

fn request(project: Option<&str>, w: &Writer, id: Value, method: &str, params: &Value) {
    match method {
        "window/workDoneProgress/create" | "client/registerCapability" | "client/unregisterCapability" => {
            w.respond(id, Value::Null)
        }
        // no settings of its own: null for each section is the server's defaults
        "workspace/configuration" => {
            let n = params["items"].as_array().map_or(0, Vec::len);
            w.respond(id, Value::Array(vec![Value::Null; n]))
        }
        "workspace/workspaceFolders" => {
            let folders = project.map(|p| json!([{ "uri": uri::from_path(p), "name": folder_name(Some(p)) }]));
            w.respond(id, folders.unwrap_or(Value::Null))
        }
        "workspace/applyEdit" => w.respond(
            id,
            json!({ "applied": false, "failureReason": "rhun-tailwindcss-lsp does not apply server edits" }),
        ),
        "window/showDocument" => w.respond(id, json!({ "success": false })),
        _ => w.respond_error(id, -32601, &format!("{method} is not supported")),
    }
}

fn main() {
    let features = [
        Feature::Complete,
        Feature::CompleteItems,
        Feature::Snippets,
        Feature::HoverQuery,
        Feature::Markdown,
        Feature::CodeActions,
        Feature::FileDiagnostics,
        Feature::DiagnosticTags,
        Feature::DocumentColors,
    ];
    if let Err(e) = run(&features, Tailwind::default()) {
        eprintln!("tailwindcss-lsp: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_node_versions() {
        assert_eq!(node_major("v24.14.0\n"), Some(24));
        assert_eq!(node_major("v18.0.0"), Some(18));
        assert_eq!(node_major("24.1.0"), None);
        assert_eq!(node_major(""), None);
    }
}
