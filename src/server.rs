//! The language server process and JSON-RPC over its standard input and output (LSP base
//! protocol: `Content-Length` headers, then the JSON). One thread writes, one reads; requests
//! wait on a channel for their response, with a deadline.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::ffi::OsStr;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// The largest message accepted from the server.
const MAX_MESSAGE: usize = 64 << 20;

/// A message the server sent that is not a response.
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
}

/// Sends messages to the server; cheap to clone, usable from any thread.
#[derive(Clone)]
pub struct Writer(Sender<Vec<u8>>);

impl Writer {
    pub fn send(&self, msg: &Value) {
        let body = msg.to_string();
        let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
        out.extend_from_slice(body.as_bytes());
        // a closed channel means the server is gone: the reader reports that
        let _ = self.0.send(out);
    }

    pub fn respond(&self, id: Value, result: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    pub fn respond_error(&self, id: Value, code: i64, message: &str) {
        let error = json!({ "code": code, "message": message });
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }
}

type Waiters = Arc<Mutex<Option<HashMap<i64, Sender<Result<Value, String>>>>>>;

pub struct Server {
    writer: Writer,
    /// `None` once the server's output ended: no response will come.
    waiters: Waiters,
    next_id: AtomicI64,
    child: Mutex<Child>,
}

impl Server {
    /// Starts `program` with `args` in `cwd`. `incoming` runs on the reader thread for every
    /// notification and request from the server; `exited` once its output ends.
    pub fn start(
        program: &str,
        args: &[&OsStr],
        cwd: Option<&str>,
        mut incoming: impl FnMut(Incoming, &Writer) + Send + 'static,
        exited: impl FnOnce() + Send + 'static,
    ) -> io::Result<Server> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");

        let (tx, rx) = channel::<Vec<u8>>();
        thread::spawn(move || write_loop(stdin, rx));
        let writer = Writer(tx);

        let waiters: Waiters = Arc::new(Mutex::new(Some(HashMap::new())));
        {
            let waiters = waiters.clone();
            let writer = writer.clone();
            thread::spawn(move || {
                let mut input = BufReader::new(stdout);
                loop {
                    let msg = match read_message(&mut input) {
                        Ok(Some(m)) => m,
                        Ok(None) => break,
                        Err(e) => {
                            eprintln!("tailwindcss-lsp: the server's output: {e}");
                            break;
                        }
                    };
                    dispatch(msg, &waiters, &writer, &mut incoming);
                }
                // every request still waiting fails now, and later ones at once
                if let Some(w) = waiters.lock().unwrap().take() {
                    for (_, tx) in w {
                        let _ = tx.send(Err("the language server stopped".into()));
                    }
                }
                exited();
            });
        }
        Ok(Server {
            writer,
            waiters,
            next_id: AtomicI64::new(1),
            child: Mutex::new(child),
        })
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.writer.notify(method, params);
    }

    /// Sends a request and waits for its result; at the deadline the server is told to cancel
    /// it. An error response is `Err` with the server's message.
    pub fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        match self.waiters.lock().unwrap().as_mut() {
            Some(w) => w.insert(id, tx),
            None => return Err("the language server stopped".into()),
        };
        self.writer
            .send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        match rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(_) => {
                if let Some(w) = self.waiters.lock().unwrap().as_mut() {
                    w.remove(&id);
                }
                self.notify("$/cancelRequest", json!({ "id": id }));
                Err(format!("{method} timed out"))
            }
        }
    }

    /// The polite end: `shutdown` (waited for `grace`), `exit`, as long again to leave, then
    /// the kill.
    pub fn stop(&self, grace: Duration) {
        let _ = self.request("shutdown", Value::Null, grace);
        self.notify("exit", Value::Null);
        let mut child = self.child.lock().unwrap();
        let polls = grace.as_millis() / 50 + 1;
        for _ in 0..polls {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn write_loop(mut stdin: ChildStdin, rx: std::sync::mpsc::Receiver<Vec<u8>>) {
    while let Ok(buf) = rx.recv() {
        if stdin.write_all(&buf).and_then(|_| stdin.flush()).is_err() {
            return;
        }
    }
}

fn dispatch(
    msg: Value,
    waiters: &Waiters,
    writer: &Writer,
    incoming: &mut impl FnMut(Incoming, &Writer),
) {
    let method = msg["method"].as_str().map(str::to_string);
    let has_id = msg.get("id").is_some_and(|id| !id.is_null());
    match (method, has_id) {
        (Some(method), true) => {
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            incoming(
                Incoming::Request {
                    id: msg["id"].clone(),
                    method,
                    params,
                },
                writer,
            );
        }
        (Some(method), false) => {
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            incoming(Incoming::Notification { method, params }, writer);
        }
        (None, true) => {
            let Some(id) = msg["id"].as_i64() else { return };
            let tx = waiters.lock().unwrap().as_mut().and_then(|w| w.remove(&id));
            if let Some(tx) = tx {
                let result = match msg.get("error") {
                    Some(e) if !e.is_null() => {
                        Err(e["message"].as_str().unwrap_or("an error").to_string())
                    }
                    _ => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(result);
            }
        }
        (None, false) => eprintln!("tailwindcss-lsp: a message that is neither request nor response"),
    }
}

/// One message: `Ok(None)` at the end of the output.
pub fn read_message(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            continue; // stray blank lines before a header
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let length = length.unwrap_or(0);
    if length > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a message over 64 MiB",
        ));
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_framed_messages() {
        let raw = b"Content-Length: 10\r\nContent-Type: x\r\n\r\n{\"a\":\"\xc3\xa9\"}  Content-Length: 2\r\n\r\n{}";
        let mut r = BufReader::new(&raw[..]);
        assert_eq!(read_message(&mut r).unwrap(), Some(json!({"a": "é"})));
        // the two stray bytes after the first body make an unknown header line, then a message
        assert_eq!(read_message(&mut r).unwrap(), Some(json!({})));
        assert_eq!(read_message(&mut r).unwrap(), None);
    }

    #[test]
    fn refuses_huge_messages() {
        let raw = format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE + 1);
        let mut r = BufReader::new(raw.as_bytes());
        assert!(read_message(&mut r).is_err());
    }
}
