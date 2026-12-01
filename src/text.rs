//! Positions in a UTF-8 text: rhun's (1-based lines, 1-based byte columns) and the language
//! server's (0-based lines, UTF-16 code unit characters), and byte offsets.

use rhun_ext::{Pos, Range};
use serde_json::{json, Value};

/// A text with its line starts, for converting positions.
pub struct Lines<'a> {
    text: &'a [u8],
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    pub fn new(text: &'a [u8]) -> Lines<'a> {
        let mut starts = vec![0];
        starts.extend(
            text.iter()
                .enumerate()
                .filter(|(_, &b)| b == b'\n')
                .map(|(i, _)| i + 1),
        );
        Lines { text, starts }
    }

    /// The bytes of a 0-based line, without its LF; empty past the end.
    pub fn line(&self, line: usize) -> &'a [u8] {
        let Some(&start) = self.starts.get(line) else {
            return &[];
        };
        let end = self
            .starts
            .get(line + 1)
            .map_or(self.text.len(), |&s| s - 1);
        &self.text[start..end]
    }

    /// rhun's position of a server position. A character past the line's end is clamped to it
    /// and a line past the text to its end, as LSP asks clients to do.
    pub fn pos(&self, v: &Value) -> Pos {
        let line = v["line"].as_u64().unwrap_or(0) as usize;
        let ch = v["character"].as_u64().unwrap_or(0) as usize;
        if line >= self.starts.len() {
            let last = self.starts.len() - 1;
            return Pos::new(last as u32 + 1, self.line(last).len() as u32 + 1);
        }
        Pos::new(
            line as u32 + 1,
            utf16_to_byte(self.line(line), ch) as u32 + 1,
        )
    }

    pub fn range(&self, v: &Value) -> Range {
        Range::new(self.pos(&v["start"]), self.pos(&v["end"]))
    }

    /// The server's position of rhun's position.
    pub fn to_lsp(&self, p: Pos) -> Value {
        let line = (p.line.max(1) - 1) as usize;
        let col = (p.col.max(1) - 1) as usize;
        json!({ "line": line, "character": byte_to_utf16(self.line(line), col) })
    }

    /// The server's position of a byte offset.
    pub fn offset_to_lsp(&self, offset: usize) -> Value {
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let col = offset - self.starts[line];
        json!({ "line": line, "character": byte_to_utf16(self.line(line), col) })
    }
}

/// The byte offset of a UTF-16 offset into a line (clamped to the line's end; inside a
/// character, the character's start).
pub fn utf16_to_byte(line: &[u8], units: usize) -> usize {
    let s = String::from_utf8_lossy(line);
    if s.len() != line.len() {
        // not UTF-8: count bytes, the best guess that stays inside the line
        return units.min(line.len());
    }
    let mut seen = 0;
    for (i, c) in s.char_indices() {
        if seen + c.len_utf16() > units {
            return i;
        }
        seen += c.len_utf16();
    }
    line.len()
}

/// The UTF-16 offset of a byte offset into a line (clamped to the line's end).
pub fn byte_to_utf16(line: &[u8], bytes: usize) -> usize {
    let bytes = bytes.min(line.len());
    match std::str::from_utf8(&line[..bytes]) {
        Ok(s) => s.encode_utf16().count(),
        Err(_) => bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_columns_through_multibyte_and_astral_characters() {
        // é is 2 bytes and 1 unit; 😀 is 4 bytes and 2 units
        let text = "<?php\n$a = 'é😀x';\n".as_bytes();
        let l = Lines::new(text);
        let x = l.to_lsp(Pos::new(2, 14)); // the x: 'é😀 is 7 bytes after the quote at col 7
        assert_eq!(x, json!({"line": 1, "character": 10}));
        assert_eq!(l.pos(&x), Pos::new(2, 14));
    }

    #[test]
    fn clamps_past_the_end() {
        let l = Lines::new(b"ab\ncd");
        assert_eq!(l.pos(&json!({"line": 0, "character": 99})), Pos::new(1, 3));
        assert_eq!(l.pos(&json!({"line": 9, "character": 0})), Pos::new(2, 3));
        assert_eq!(l.line(5), b"");
    }

    #[test]
    fn maps_offsets() {
        let l = Lines::new("a\né\n".as_bytes());
        assert_eq!(l.offset_to_lsp(0), json!({"line": 0, "character": 0}));
        assert_eq!(l.offset_to_lsp(2), json!({"line": 1, "character": 0}));
        assert_eq!(l.offset_to_lsp(4), json!({"line": 1, "character": 1}));
        assert_eq!(l.offset_to_lsp(5), json!({"line": 2, "character": 0}));
    }

    #[test]
    fn a_unit_inside_a_surrogate_pair_lands_on_the_character() {
        assert_eq!(utf16_to_byte("😀a".as_bytes(), 1), 0);
        assert_eq!(utf16_to_byte("😀a".as_bytes(), 2), 4);
    }
}
