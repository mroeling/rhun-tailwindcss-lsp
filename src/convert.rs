//! The language server's answers (LSP JSON) as rhun's types. Positions convert through the text
//! they were made for: an open document's, or a file's on disk.

use crate::text::Lines;
use crate::uri;
use rhun_ext::{
    Action, CompletionItem, CompletionList, Diagnostic, DiagnosticTag, Doc, DocumentColor, Field,
    Kind, Pos, PreparedSnippet, Range, Severity, TextEdit, WorkspaceEdit,
};
use serde_json::Value;

/// The most items a completion answer holds (rhun's cap).
const MAX_ITEMS: usize = 4096;

/// A file's text as the server saw it: an open document (with its version) or the bytes on disk.
pub struct Source {
    pub open: Option<(Doc, i64)>,
    pub text: Vec<u8>,
}

impl Source {
    /// A file that is not open, as rhun would read it: CR before LF dropped.
    pub fn disk(bytes: Vec<u8>) -> Source {
        let mut text = Vec::with_capacity(bytes.len());
        for (i, &b) in bytes.iter().enumerate() {
            if !(b == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
                text.push(b);
            }
        }
        Source { open: None, text }
    }
}

/// Plain or Markdown text of a hover's `contents` or an item's `documentation`: a string, a
/// `MarkupContent`, a `MarkedString` or a list of them.
pub fn markup(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let parts: Vec<String> = parts.iter().map(markup).filter(|s| !s.is_empty()).collect();
            parts.join("\n\n")
        }
        Value::Object(o) => {
            let value = o.get("value").and_then(Value::as_str).unwrap_or("");
            match o.get("language").and_then(Value::as_str) {
                Some(lang) => format!("```{lang}\n{value}\n```"),
                None => value.to_string(),
            }
        }
        _ => String::new(),
    }
}

fn completion_kind(n: u64) -> Kind {
    use Kind::*;
    match n {
        2 => Method,
        3 | 4 => Function, // function, constructor
        5 => Field,
        6 => Variable,
        7 => Class,
        8 => Interface,
        9 => Module, // Tailwind's variants (hover:, md:)
        10 => Property,
        13 => Enum,
        14 => Keyword,
        15 => Snippet,
        16 => Value, // a color (rhun has no color kind): Tailwind's color utilities
        17 => File,
        19 => Folder,
        20 | 21 => Constant, // enum member, constant: Tailwind's other utilities
        22 => Struct,
        12 => Value,
        _ => Text,
    }
}

pub fn text_edits(v: &Value, lines: &Lines) -> Vec<TextEdit> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|e| {
                    TextEdit::new(
                        lines.range(&e["range"]),
                        e["newText"].as_str().unwrap_or(""),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A `WorkspaceEdit` (`changes` or `documentChanges`). Creating, renaming or deleting files is
/// refused: this version of the extension does not ask rhun for file operations.
pub fn workspace_edit(
    v: &Value,
    source: &mut impl FnMut(&str) -> Option<Source>,
) -> Result<WorkspaceEdit, String> {
    let mut per_file: Vec<(String, &Value)> = Vec::new();
    if let Some(dc) = v["documentChanges"].as_array() {
        for c in dc {
            if c.get("kind").is_some() {
                return Err(
                    "the change creates, renames or deletes files, which is not supported yet"
                        .into(),
                );
            }
            per_file.push((
                c["textDocument"]["uri"].as_str().unwrap_or("").to_string(),
                &c["edits"],
            ));
        }
    } else if let Some(ch) = v["changes"].as_object() {
        for (u, edits) in ch {
            per_file.push((u.clone(), edits));
        }
    }
    let mut out = WorkspaceEdit::new();
    for (u, edits) in per_file {
        let path = uri::to_path(&u).ok_or_else(|| format!("cannot change {u}"))?;
        let src = source(&path).ok_or_else(|| format!("cannot read {path}"))?;
        let edits = text_edits(edits, &Lines::new(&src.text));
        out = match src.open {
            Some((doc, version)) => out.doc(doc, version, edits),
            None => out.file(&path, None, edits),
        };
    }
    Ok(out)
}

/// Diagnostics as rhun's, each with an id (`d` and its index) that code-actions requests name
/// again: the server's code actions need the diagnostic they fix as it sent it.
pub fn diagnostics(v: &Value, lines: &Lines) -> Vec<Diagnostic> {
    let Some(items) = v.as_array() else {
        return vec![];
    };
    items
        .iter()
        .enumerate()
        .map(|(i, d)| Diagnostic {
            range: lines.range(&d["range"]),
            severity: match d["severity"].as_u64() {
                Some(1) => Severity::Error,
                Some(2) => Severity::Warning,
                _ => Severity::Info, // information, hint, or none given
            },
            source: d["source"].as_str().unwrap_or("tailwindcss").to_string(),
            message: d["message"].as_str().unwrap_or("").to_string(),
            id: format!("d{i}"),
            code: match &d["code"] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            },
            href: d["codeDescription"]["href"]
                .as_str()
                .unwrap_or("")
                .to_string(),
            tags: d["tags"]
                .as_array()
                .map(|t| {
                    t.iter()
                        .filter_map(|t| match t.as_u64() {
                            Some(1) => Some(DiagnosticTag::Unnecessary),
                            Some(2) => Some(DiagnosticTag::Deprecated),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            ..Default::default()
        })
        .collect()
}

/// The server diagnostic an id from [`diagnostics`] names.
pub fn diagnostic_by_id<'a>(sent: &'a Value, id: &str) -> Option<&'a Value> {
    let i: usize = id.strip_prefix('d')?.parse().ok()?;
    sent.as_array()?.get(i)
}

/// The `CodeAction[]` (and `Command[]`, left out: this client runs no server commands) of a
/// codeAction answer, with the ids of the diagnostics each fixes.
pub fn actions(
    v: &Value,
    sent: &Value,
    source: &mut impl FnMut(&str) -> Option<Source>,
) -> Vec<Action> {
    let Some(items) = v.as_array() else {
        return vec![];
    };
    let mut out = Vec::new();
    for a in items {
        let Some(title) = a["title"].as_str() else {
            continue;
        };
        if a.get("edit").is_none() {
            continue; // a bare command, or an action that needs resolving: not supported
        }
        let edit = match workspace_edit(&a["edit"], source) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("tailwindcss-lsp: code action {title}: {e}");
                continue;
            }
        };
        let mut action = Action::new(a["kind"].as_str().unwrap_or("quickfix"), title).edit(edit);
        if a["isPreferred"] == true {
            action = action.preferred();
        }
        // the ids of the diagnostics it names, matched by value against what the server sent
        let fixes: Vec<String> = a["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| {
                let i = sent.as_array()?.iter().position(|s| s == d)?;
                Some(format!("d{i}"))
            })
            .collect();
        if !fixes.is_empty() {
            let ids: Vec<&str> = fixes.iter().map(String::as_str).collect();
            action = action.fixes(&ids);
        }
        out.push(action);
    }
    out
}

/// `ColorInformation[]` as rhun's swatches, those whose first line is in `first..=last` only.
pub fn colors(v: &Value, lines: &Lines, first: u32, last: u32) -> Vec<DocumentColor> {
    let Some(items) = v.as_array() else {
        return vec![];
    };
    let channel = |c: &Value| (c.as_f64().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u32;
    items
        .iter()
        .filter_map(|c| {
            let range = lines.range(&c["range"]);
            if range.start.line < first || range.start.line > last {
                return None;
            }
            let k = &c["color"];
            let rgba = channel(&k["red"]) << 24
                | channel(&k["green"]) << 16
                | channel(&k["blue"]) << 8
                | channel(&k["alpha"]);
            Some(DocumentColor { range, rgba })
        })
        .collect()
}

/// The start of the class name that ends at `col` (1-based byte column) in `line`: anything but
/// white space, quotes and markup's `<`, `>` and `=` (a class may hold `-:/[]!.%#()`).
pub fn class_start(line: &[u8], col: u32) -> u32 {
    let mut i = (col as usize - 1).min(line.len());
    while i > 0 && !matches!(line[i - 1], b' ' | b'\t' | b'"' | b'\'' | b'`' | b'<' | b'>' | b'=') {
        i -= 1;
    }
    i as u32 + 1
}

/// Whether every byte of `typed` comes in `text` in order, ASCII letters in any case: rhun's own
/// filter (a fuzzy match) keeps nothing else, so an item that fails it can be left out.
fn subsequence(typed: &[u8], text: &[u8]) -> bool {
    let mut it = text.iter();
    typed
        .iter()
        .all(|t| it.any(|c| c.eq_ignore_ascii_case(t)))
}

/// A completion answer (`CompletionList` or `CompletionItem[]`) at `at` in `lines`. The server
/// answers every class there is (some 19,000) whatever was typed, so the items that cannot match
/// the typed part of their range are left out, the rest go in the server's order (`sortText`),
/// and a list cut at rhun's cap is incomplete: typing asks again. `resolve` adds each item's JSON
/// as its resolve data (feature `complete-items`); `snippets` sends a snippet's tab stops as
/// rhun's fields (feature `snippets`), else its plain text.
pub fn completion(
    v: &Value,
    lines: &Lines,
    at: Pos,
    resolve: bool,
    snippets: bool,
) -> CompletionList {
    let (items, incomplete) = match v {
        Value::Array(a) => (a.as_slice(), false),
        Value::Object(_) => (
            v["items"].as_array().map_or(&[][..], |a| a.as_slice()),
            v["isIncomplete"].as_bool().unwrap_or(false),
        ),
        _ => (&[][..], false),
    };
    let line = lines.line(at.line as usize - 1);
    let start = class_start(line, at.col);
    let mut kept: Vec<(&Value, Range)> = Vec::new();
    for it in items {
        let label = it["label"].as_str().unwrap_or("");
        let edit = &it["textEdit"];
        // a TextEdit has range; an InsertReplaceEdit has insert (the range typing replaces)
        let range = match edit.get("range").or_else(|| edit.get("insert")) {
            Some(r) => lines.range(r),
            None => Range::new(Pos::new(at.line, start), at),
        };
        let typed: &[u8] = if range.start.line == at.line && range.start.col <= at.col {
            let from = (range.start.col as usize - 1).min(line.len());
            &line[from..(at.col as usize - 1).min(line.len())]
        } else {
            &[]
        };
        let filter = it["filterText"].as_str().unwrap_or(label);
        if subsequence(typed, filter.as_bytes()) {
            kept.push((it, range));
        }
    }
    // stable: equal sort texts keep the server's order
    kept.sort_by(|a, b| sort_text(a.0).cmp(sort_text(b.0)));
    let cut = kept.len() > MAX_ITEMS;
    kept.truncate(MAX_ITEMS);

    let mut out = Vec::with_capacity(kept.len());
    for (it, range) in kept {
        let label = it["label"].as_str().unwrap_or("");
        let raw = it["textEdit"]["newText"]
            .as_str()
            .or(it["insertText"].as_str())
            .unwrap_or(label);
        // Tailwind's arbitrary variants (not-[]:) come as snippets
        let snippet = (it["insertTextFormat"].as_u64() == Some(2)).then(|| prepare_snippet(raw));
        let insert = snippet.as_ref().map_or(raw, |s| s.text.as_str());
        let mut item = CompletionItem::new(
            range,
            completion_kind(it["kind"].as_u64().unwrap_or(1)),
            label,
        )
        .insert(insert)
        .detail(it["detail"].as_str().unwrap_or(""))
        .doc(&markup(&it["documentation"]));
        match snippet {
            Some(s) if snippets && s.validate().is_ok() => item = item.snippet(s),
            // without fields, the cursor goes where the first one would have been
            Some(s) => {
                let first = s
                    .fields
                    .iter()
                    .filter(|f| f.group > 0)
                    .min_by_key(|f| f.group);
                if let Some(f) = first.or_else(|| s.fields.iter().find(|f| f.group == 0)) {
                    item = item.cursor(f.start);
                }
            }
            None => {}
        }
        for e in text_edits(&it["additionalTextEdits"], lines) {
            item = item.edit(e.range, &e.text);
        }
        if resolve {
            if let Some(f) = it["filterText"].as_str() {
                item = item.filter(f);
            }
            item = item.resolve(it.to_string().as_bytes(), !has_edits(it));
        }
        out.push(item);
    }
    let mut list = CompletionList::new(out);
    list.incomplete = incomplete || cut;
    list
}

fn sort_text(item: &Value) -> &str {
    item["sortText"]
        .as_str()
        .or(item["label"].as_str())
        .unwrap_or("")
}

/// Whether a completion item already holds its additional edits (a `use` import): its
/// resolution may not add them again (LSP: resolve only fills in what the item lacks).
pub fn has_edits(item: &Value) -> bool {
    item["additionalTextEdits"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
}

/// An LSP snippet as rhun's prepared snippet: the text with every placeholder's default, and a
/// field for each tab stop. A tab stop's later occurrences mirror its first one's text, a choice
/// starts as its first option, and a variable (`${NAME:default}`) is its default text.
pub fn prepare_snippet(src: &str) -> PreparedSnippet {
    let mut p = Prepare::default();
    p.run(src.as_bytes(), 0, false);
    PreparedSnippet {
        text: p.out,
        fields: p.fields,
    }
}

/// The end of a field whose text is still being written.
const OPEN: usize = usize::MAX;

#[derive(Default)]
struct Prepare {
    out: String,
    fields: Vec<Field>,
    /// Each group's first field record (0-based), for its mirrors.
    primaries: std::collections::HashMap<u32, usize>,
    /// Inside a mirror's or a variable's default: text only, no fields.
    plain: bool,
}

impl Prepare {
    /// Copies `s`; inside a placeholder (`nested`) up to its closing brace, whose index it
    /// returns. `parent` is the 1-based field record of the enclosing primary, or 0.
    fn run(&mut self, s: &[u8], parent: usize, nested: bool) -> usize {
        let mut i = 0;
        while i < s.len() {
            match s[i] {
                b'\\'
                    if i + 1 < s.len() && matches!(s[i + 1], b'$' | b'}' | b'\\' | b',' | b'|') =>
                {
                    self.out.push(s[i + 1] as char);
                    i += 2;
                }
                b'}' if nested => return i, // the end of the enclosing placeholder
                b'$' => i = self.dollar(s, i, parent),
                _ => {
                    // a run of ordinary bytes (keeps UTF-8 sequences whole)
                    let run = s[i..]
                        .iter()
                        .take_while(|&&b| !matches!(b, b'\\' | b'}' | b'$'))
                        .count()
                        .max(1);
                    self.out.push_str(&String::from_utf8_lossy(&s[i..i + run]));
                    i += run;
                }
            }
        }
        i
    }

    /// A `$` at `s[i]`: a tab stop, a placeholder, a choice, a variable or a plain `$`; the index
    /// after it.
    fn dollar(&mut self, s: &[u8], i: usize, parent: usize) -> usize {
        let digits = |from: usize| {
            s[from.min(s.len())..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count()
        };
        let number = |from: usize, n: usize| {
            std::str::from_utf8(&s[from..from + n])
                .ok()?
                .parse::<u32>()
                .ok()
        };
        let d = digits(i + 1);
        if d > 0 {
            // $1: an empty tab stop
            if let Some(group) = number(i + 1, d) {
                self.stop(group, parent, |_| {});
            }
            return i + 1 + d;
        }
        if s.get(i + 1) != Some(&b'{') {
            self.out.push('$');
            return i + 1;
        }
        let d = digits(i + 2);
        let mut j = i + 2 + d;
        let Some(group) = (d > 0).then(|| number(i + 2, d)).flatten() else {
            // ${NAME} or ${NAME:default}: a variable this client does not know, its default
            let name = s[j..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                .count();
            j += name;
            if s.get(j) == Some(&b':') {
                let plain = std::mem::replace(&mut self.plain, true);
                j += 1 + self.run(&s[j + 1..], parent, true);
                self.plain = plain;
            }
            return j + 1;
        };
        match s.get(j) {
            Some(b':') => {
                let mut end = j;
                self.stop(group, parent, |p| {
                    end += 1 + p.run(&s[end + 1..], p.fields.len(), true)
                });
                end + 1
            }
            Some(b'|') => {
                // a choice: its first option (escapes kept simple: up to the next , or |)
                let close = s[j + 1..]
                    .iter()
                    .position(|&b| b == b'|')
                    .map_or(s.len(), |p| j + 1 + p);
                let first = s[j + 1..close].split(|&b| b == b',').next().unwrap_or(&[]);
                let first = String::from_utf8_lossy(first).into_owned();
                self.stop(group, parent, |p| p.out.push_str(&first));
                close + 2 // past "|}"
            }
            Some(b'}') => {
                // ${1}: an empty tab stop, as $1
                self.stop(group, parent, |_| {});
                j + 1
            }
            _ => j + 1, // malformed: dropped
        }
    }

    /// One occurrence of tab stop `group`: `body` writes its default text. The first occurrence
    /// is a field whose nested fields name it as parent; a later one is a mirror with the first's
    /// text (its own default is dropped).
    fn stop(&mut self, group: u32, parent: usize, body: impl FnOnce(&mut Prepare)) {
        let start = self.out.len();
        if self.plain {
            body(self);
            return;
        }
        if let Some(k) = self.primaries.get(&group).copied() {
            // the default goes nowhere: parse it into a throwaway buffer
            let mut scratch = Prepare {
                plain: true,
                ..Default::default()
            };
            body(&mut scratch);
            let f = &self.fields[k];
            if f.end != OPEN {
                let text = self.out[f.start..f.end].to_string();
                self.out.push_str(&text);
                self.fields.push(Field {
                    group,
                    start,
                    end: self.out.len(),
                    parent,
                });
            }
            return;
        }
        let k = self.fields.len();
        self.fields.push(Field {
            group,
            start,
            end: OPEN,
            parent,
        });
        self.primaries.insert(group, k);
        body(self);
        self.fields[k].end = self.out.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhun_ext::Target;
    use serde_json::json;

    fn r(l1: u32, c1: u32, l2: u32, c2: u32) -> Range {
        Range::new(Pos::new(l1, c1), Pos::new(l2, c2))
    }

    fn pos(l: u32, c: u32) -> Value {
        json!({"line": l, "character": c})
    }

    #[test]
    fn markup_takes_every_shape() {
        assert_eq!(markup(&json!("a")), "a");
        assert_eq!(
            markup(&json!({"kind": "markdown", "value": "**b**"})),
            "**b**"
        );
        assert_eq!(
            markup(&json!([{"language": "css", "value": ".p-4 {}"}, "doc"])),
            "```css\n.p-4 {}\n```\n\ndoc"
        );
        assert_eq!(markup(&Value::Null), "");
    }

    #[test]
    fn diagnostics_get_ids_that_find_them_again() {
        let lines = Lines::new(b"<div class=\"p-4 p-2\">\n");
        // the shape Tailwind sends: its own fields beside LSP's
        let v = json!([{"code": "cssConflict", "source": "tailwindcss", "className": {"className": "p-4"},
                        "range": {"start": pos(0, 12), "end": pos(0, 15)}, "severity": 2,
                        "message": "'p-4' applies the same CSS properties as 'p-2'."}]);
        let d = &diagnostics(&v, &lines)[0];
        assert_eq!(d.range, r(1, 13, 1, 16));
        assert!(matches!(d.severity, Severity::Warning));
        assert_eq!((d.id.as_str(), d.code.as_str()), ("d0", "cssConflict"));
        assert_eq!(diagnostic_by_id(&v, "d0"), Some(&v[0]));
        assert_eq!(diagnostic_by_id(&v, "d1"), None);
        assert_eq!(diagnostic_by_id(&v, "x0"), None);
    }

    #[test]
    fn actions_carry_edits_and_the_diagnostics_they_fix() {
        let text = b"<div class=\"p-4 p-2\">\n".to_vec();
        let sent = json!([{"code": "cssConflict", "range": {"start": pos(0, 12), "end": pos(0, 15)}}]);
        let v = json!([
            {"title": "Delete 'p-2'", "kind": "quickfix", "diagnostics": [sent[0].clone()],
             "edit": {"changes": {"file:///p/a.html": [{"range": {"start": pos(0, 15), "end": pos(0, 19)}, "newText": ""}]}}},
            {"title": "Run a command", "command": "x"}
        ]);
        let mut src = |_: &str| Some(Source { open: Some((3, 7)), text: text.clone() });
        let got = actions(&v, &sent, &mut src);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].kind.as_str(), got[0].title.as_str()), ("quickfix", "Delete 'p-2'"));
        assert_eq!(got[0].fixes, ["d0"]);
        let e = got[0].edit.as_ref().unwrap();
        assert_eq!((e.files[0].target.clone(), e.files[0].version), (Target::Doc(3), Some(7)));
        assert_eq!(e.files[0].edits[0].range, r(1, 16, 1, 20));
    }

    #[test]
    fn colors_become_rgba_on_the_lines_asked() {
        let lines = Lines::new(b"<a class=\"bg-red-500\">\n<b class=\"text-white\">\n");
        let v = json!([
            {"range": {"start": pos(0, 10), "end": pos(0, 20)}, "color": {"red": 0.98, "green": 0.17, "blue": 0.21, "alpha": 1}},
            {"range": {"start": pos(1, 10), "end": pos(1, 20)}, "color": {"red": 1, "green": 1, "blue": 1, "alpha": 0.5}}
        ]);
        let got = colors(&v, &lines, 1, 1);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].range, got[0].rgba), (r(1, 11, 1, 21), 0xfa2b36ff));
        assert_eq!(colors(&v, &lines, 1, 2)[1].rgba, 0xffffff80);
    }

    #[test]
    fn completion_keeps_what_can_match_in_the_servers_order() {
        let lines = Lines::new(b"<p class=\"bg-bl\"></p>\n");
        let edit = json!({"range": {"start": pos(0, 10), "end": pos(0, 15)}});
        let item = |label: &str, kind: u64, sort: &str| {
            json!({"label": label, "kind": kind, "sortText": sort,
                   "textEdit": {"range": edit["range"], "newText": label}})
        };
        let v = json!({"isIncomplete": false, "items": [
            item("bg-blue-500", 16, "02"), item("flex", 21, "00"), item("bg-black", 21, "01"),
            item("hover:", 9, "-0")]});
        let l = completion(&v, &lines, Pos::new(1, 16), true, false);
        let labels: Vec<&str> = l.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["bg-black", "bg-blue-500"]);
        assert!(!l.incomplete);
        let it = &l.items[1];
        assert_eq!((it.range, it.kind), (r(1, 11, 1, 16), Kind::Value));
        assert!(it.resolve.is_some() && it.resolve_edits);
        // nothing typed yet: every item, variants first
        let lines = Lines::new(b"<p class=\"\"></p>\n");
        let empty = json!({"range": {"start": pos(0, 10), "end": pos(0, 10)}});
        let v = json!([{"label": "flex", "kind": 21, "sortText": "1", "textEdit": {"range": empty["range"], "newText": "flex"}},
                       {"label": "md:", "kind": 9, "sortText": "-1", "textEdit": {"range": empty["range"], "newText": "md:"}}]);
        let l = completion(&v, &lines, Pos::new(1, 11), false, false);
        assert_eq!(l.items[0].label, "md:");
        assert_eq!(l.items[1].kind, Kind::Constant);
    }

    #[test]
    fn a_list_over_the_cap_is_cut_and_incomplete() {
        let lines = Lines::new(b"<p class=\"\">\n");
        let items: Vec<Value> = (0..MAX_ITEMS + 5)
            .map(|i| json!({"label": format!("c-{i}"), "sortText": format!("{i:06}")}))
            .collect();
        let l = completion(&Value::Array(items), &lines, Pos::new(1, 11), false, false);
        assert_eq!(l.items.len(), MAX_ITEMS);
        assert!(l.incomplete);
        assert_eq!(l.items[0].label, "c-0");
        // without a textEdit, the range is the class before the cursor
        assert_eq!(l.items[0].range, r(1, 11, 1, 11));
    }

    #[test]
    fn variant_snippets_become_fields_or_a_cursor() {
        let lines = Lines::new(b"<p class=\"no\">\n");
        let v = json!([{"label": "not-[]:", "kind": 9, "insertTextFormat": 2,
                        "textEdit": {"range": {"start": pos(0, 10), "end": pos(0, 12)}, "newText": "not-[${1}]:${0}"}}]);
        let it = &completion(&v, &lines, Pos::new(1, 13), false, false).items[0];
        assert_eq!((it.insert.as_str(), it.cursor), ("not-[]:", Some(5)));
        let it = &completion(&v, &lines, Pos::new(1, 13), false, true).items[0];
        assert_eq!(it.snippet.as_ref().map(|s| s.fields.len()), Some(2));
    }

    #[test]
    fn class_start_stops_at_quotes_and_space() {
        assert_eq!(class_start(b"class=\"p-4 md:hover:bg-[#fff]", 30), 12);
        assert_eq!(class_start(b"class=\"p-4", 11), 8);
        assert_eq!(class_start(b"x", 1), 1);
    }

    #[test]
    fn subsequence_is_rhuns_filter() {
        assert!(subsequence(b"bgbl5", b"bg-blue-500"));
        assert!(subsequence(b"BG", b"bg-red-500"));
        assert!(subsequence(b"", b"flex"));
        assert!(!subsequence(b"bgx", b"bg-blue-500"));
    }

    fn fields(s: &PreparedSnippet) -> Vec<(u32, &str, usize)> {
        s.fields
            .iter()
            .map(|f| (f.group, &s.text[f.start..f.end], f.parent))
            .collect()
    }

    #[test]
    fn snippets_become_prepared_fields() {
        // a call with an argument
        let s = prepare_snippet("greet(${1:\\$name})$0");
        assert_eq!(s.text, "greet($name)");
        assert_eq!(fields(&s), [(1, "$name", 0), (0, "", 0)]);
        assert!(s.validate().is_ok());

        let s = prepare_snippet("f(${1:a ${2:b}}, $1, ${3|x,y|}) {}");
        assert_eq!(s.text, "f(a b, a b, x) {}");
        assert_eq!(
            fields(&s),
            [(1, "a b", 0), (2, "b", 1), (1, "a b", 0), (3, "x", 0)]
        );
        assert!(s.validate().is_ok());

        // a variable is its default; a plain $ and a top-level } are text
        let s = prepare_snippet("${TM_FILENAME:file}: $ 5 é}");
        assert_eq!((s.text.as_str(), s.fields.len()), ("file: $ 5 é}", 0));

        // braces without a default are tab stops too (Tailwind's arbitrary variants)
        let s = prepare_snippet("not-[${1}]:${0}");
        assert_eq!(s.text, "not-[]:");
        assert_eq!(fields(&s), [(1, "", 0), (0, "", 0)]);
        assert!(s.validate().is_ok());

        // a mirror inside its own primary gets no field
        let s = prepare_snippet("${1:a $1}");
        assert_eq!(fields(&s), [(1, "a ", 0)]);
    }

    #[test]
    fn workspace_edits_target_open_documents_and_files() {
        let pos = |l: u32, c: u32| json!({"line": l, "character": c});
        let e = |l| json!([{"range": {"start": pos(l, 0), "end": pos(l, 2)}, "newText": "$x"}]);
        let v = json!({"changes": {"file:///p/a.php": e(1), "file:///p/b.php": e(0)}});
        let mut src = |p: &str| match p {
            "/p/a.php" => Some(Source {
                open: Some((1, 5)),
                text: b"<?php\n$g;\n".to_vec(),
            }),
            _ => Some(Source::disk(b"$g\n".to_vec())),
        };
        let we = workspace_edit(&v, &mut src).unwrap();
        assert_eq!(we.files.len(), 2);
        let a = we
            .files
            .iter()
            .find(|f| f.target == Target::Doc(1))
            .unwrap();
        assert_eq!((a.version, a.edits[0].range), (Some(5), r(2, 1, 2, 3)));
        let b = we
            .files
            .iter()
            .find(|f| f.target == Target::Path("/p/b.php".into()))
            .unwrap();
        assert_eq!(b.version, None);
        let ops = json!({"documentChanges": [{"kind": "create", "uri": "file:///p/c.php"}]});
        assert!(workspace_edit(&ops, &mut src).is_err());
    }

}
