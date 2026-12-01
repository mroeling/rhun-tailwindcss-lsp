//! The documents open in rhun that the Tailwind CSS server serves, their text kept in step with
//! the `edits` stream, and the LSP synchronization messages for them. rhun's version is the LSP
//! version: both only grow.

use crate::text::Lines;
use crate::uri;
use rhun_ext::{Doc, Edit};
use serde_json::{json, Value};
use std::collections::HashMap;

pub struct Document {
    pub uri: String,
    pub language: &'static str,
    pub text: Vec<u8>,
    pub version: i64,
}

#[derive(Default)]
pub struct Docs {
    by_doc: HashMap<Doc, Document>,
    by_uri: HashMap<String, Doc>,
}

/// The file name suffixes the extension serves (the manifest's `[provides]` patterns, which must
/// list the same) and the LSP language id the server is told for each; the server picks its HTML,
/// CSS or JavaScript handling from it. Longer suffixes first.
const LANGUAGES: &[(&str, &str)] = &[
    (".blade.php", "blade"),
    (".html.erb", "erb"),
    (".html", "html"),
    (".htm", "html"),
    (".php", "php"),
    (".twig", "twig"),
    (".erb", "erb"),
    (".vue", "vue"),
    (".svelte", "svelte"),
    (".astro", "astro"),
    (".mdx", "mdx"),
    (".jsx", "javascriptreact"),
    (".tsx", "typescriptreact"),
    (".js", "javascript"),
    (".mjs", "javascript"),
    (".ts", "typescript"),
    (".css", "css"),
    (".scss", "scss"),
    (".sass", "sass"),
    (".less", "less"),
    (".pcss", "postcss"),
    (".postcss", "postcss"),
];

/// The LSP language id of a file, `None` for a file the extension does not serve.
pub fn language_id(path: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(suffix, _)| path.ends_with(suffix))
        .map(|&(_, id)| id)
}

impl Docs {
    /// Adds an open document; `None` for one the server cannot be told about (untitled, not
    /// served).
    pub fn open(&mut self, doc: Doc, path: &str, text: Vec<u8>, version: i64) -> Option<&Document> {
        let language = language_id(path)?;
        if !(path.starts_with('/') || path.get(1..2) == Some(":")) {
            return None;
        }
        let uri = uri::from_path(path);
        self.by_uri.insert(uri.clone(), doc);
        self.by_doc.insert(
            doc,
            Document {
                uri,
                language,
                text,
                version,
            },
        );
        self.by_doc.get(&doc)
    }

    pub fn close(&mut self, doc: Doc) -> Option<Document> {
        let d = self.by_doc.remove(&doc)?;
        self.by_uri.remove(&d.uri);
        Some(d)
    }

    pub fn get(&self, doc: Doc) -> Option<&Document> {
        self.by_doc.get(&doc)
    }

    pub fn by_uri(&self, uri: &str) -> Option<(Doc, &Document)> {
        let doc = *self.by_uri.get(uri)?;
        Some((doc, self.by_doc.get(&doc)?))
    }

    pub fn all(&self) -> impl Iterator<Item = &Document> {
        self.by_doc.values()
    }

    /// Applies an `edits` event; the `didChange` params with one change per record, each in the
    /// text the record before it left (as LSP applies them). `Err` when a record does not fit
    /// the text: the copy is out of step and must be fetched again.
    pub fn edit(
        &mut self,
        doc: Doc,
        version: i64,
        edits: &[Edit],
    ) -> Result<Option<Value>, String> {
        let Some(d) = self.by_doc.get_mut(&doc) else {
            return Ok(None);
        };
        if version <= d.version {
            return Ok(None); // already in the text fetched when it opened
        }
        let mut changes = Vec::with_capacity(edits.len());
        for e in edits {
            let end = e
                .start
                .checked_add(e.del)
                .filter(|&end| end <= d.text.len());
            let Some(end) = end else {
                return Err("an edit outside the text".into());
            };
            let lines = Lines::new(&d.text);
            let range =
                json!({ "start": lines.offset_to_lsp(e.start), "end": lines.offset_to_lsp(end) });
            changes.push(json!({ "range": range, "text": String::from_utf8_lossy(&e.ins) }));
            d.text.splice(e.start..end, e.ins.iter().copied());
        }
        d.version = version;
        Ok(Some(did_change(d, changes)))
    }

    /// Replaces a document's text (after `resync`); the `didChange` params with the whole text.
    pub fn replace(&mut self, doc: Doc, version: i64, text: Vec<u8>) -> Option<Value> {
        let d = self.by_doc.get_mut(&doc)?;
        d.text = text;
        d.version = version;
        let change = json!({ "text": String::from_utf8_lossy(&d.text) });
        Some(did_change(d, vec![change]))
    }
}

fn did_change(d: &Document, changes: Vec<Value>) -> Value {
    json!({
        "textDocument": { "uri": d.uri, "version": d.version },
        "contentChanges": changes,
    })
}

pub fn did_open(d: &Document) -> Value {
    json!({ "textDocument": {
        "uri": d.uri,
        "languageId": d.language,
        "version": d.version,
        "text": String::from_utf8_lossy(&d.text),
    }})
}

pub fn text_document(d: &Document) -> Value {
    json!({ "uri": d.uri })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(start: usize, del: usize, ins: &str) -> Edit {
        Edit {
            start,
            del,
            ins: ins.as_bytes().to_vec(),
        }
    }

    #[test]
    fn opens_only_served_files_with_paths() {
        let mut docs = Docs::default();
        assert!(docs.open(1, "-", vec![], 1).is_none());
        assert!(docs.open(2, "/p/a.txt", vec![], 1).is_none());
        assert!(docs.open(4, "Untitled.html", vec![], 1).is_none());
        let d = docs
            .open(3, "/p/v/x.blade.php", b"<p>".to_vec(), 4)
            .unwrap();
        assert_eq!(did_open(d)["textDocument"]["languageId"], "blade");
        assert_eq!(docs.by_uri("file:///p/v/x.blade.php").unwrap().0, 3);
        assert!(docs.close(3).is_some());
        assert!(docs.by_uri("file:///p/v/x.blade.php").is_none());
    }

    #[test]
    fn language_ids_take_the_longest_suffix() {
        assert_eq!(language_id("/p/a.tsx"), Some("typescriptreact"));
        assert_eq!(language_id("/p/a.ts"), Some("typescript"));
        assert_eq!(language_id("/p/show.html.erb"), Some("erb"));
        assert_eq!(language_id("/p/a.php"), Some("php"));
        assert_eq!(language_id("/p/app.css"), Some("css"));
        assert_eq!(language_id("/p/a.json"), None);
    }

    #[test]
    fn edits_become_sequential_utf16_changes() {
        let mut docs = Docs::default();
        docs.open(1, "/p/a.html", "<p>\n$é = 1;\n".as_bytes().to_vec(), 1);
        // replace "1" (byte 10 after "$é = ") with "22", then insert "x" at the start of line 2
        let p = docs
            .edit(1, 3, &[edit(10, 1, "22"), edit(4, 0, "x")])
            .unwrap()
            .unwrap();
        assert_eq!(p["textDocument"]["version"], 3);
        let c = &p["contentChanges"];
        assert_eq!(c[0]["range"]["start"], json!({"line": 1, "character": 5}));
        assert_eq!(c[0]["range"]["end"], json!({"line": 1, "character": 6}));
        assert_eq!(c[1]["range"]["start"], json!({"line": 1, "character": 0}));
        assert_eq!(docs.get(1).unwrap().text, "<p>\nx$é = 22;\n".as_bytes());
    }

    #[test]
    fn an_edit_outside_the_text_is_an_error() {
        let mut docs = Docs::default();
        docs.open(1, "/p/a.html", b"ab".to_vec(), 1);
        assert!(docs.edit(1, 2, &[edit(1, 5, "")]).is_err());
        assert!(docs.edit(9, 2, &[edit(0, 0, "x")]).unwrap().is_none());
        // a version the copy already has
        assert!(docs.edit(1, 1, &[edit(0, 0, "x")]).unwrap().is_none());
    }
}
