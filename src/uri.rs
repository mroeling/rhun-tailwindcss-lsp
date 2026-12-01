//! `file://` URIs (what the language server speaks) to and from absolute paths (what rhun speaks).

/// The `file://` URI of an absolute path: `/a b/c.php` → `file:///a%20b/c.php`, and on Windows
/// `C:\x\y.php` → `file:///C:/x/y.php`.
pub fn from_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    let mut out = String::from("file://");
    if !path.starts_with('/') {
        out.push('/'); // a drive path
    }
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The absolute path of a `file://` URI, or `None` for another scheme or a malformed escape.
pub fn to_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    // an authority other than empty or localhost names another machine
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hex = std::str::from_utf8(raw.get(i + 1..i + 3)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    // file:///C:/x → C:/x
    let b = path.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        return Some(path[1..].to_string());
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_unix_paths() {
        let p = "/home/me/my project/héllo#1.php";
        let u = from_path(p);
        assert_eq!(u, "file:///home/me/my%20project/h%C3%A9llo%231.php");
        assert_eq!(to_path(&u).as_deref(), Some(p));
    }

    #[test]
    fn handles_drive_paths() {
        assert_eq!(from_path("C:\\x\\y.php"), "file:///C:/x/y.php");
        assert_eq!(to_path("file:///C:/x/y.php").as_deref(), Some("C:/x/y.php"));
        assert_eq!(to_path("file:///c%3A/x.php").as_deref(), Some("c:/x.php"));
    }

    #[test]
    fn refuses_other_schemes_and_bad_escapes() {
        assert_eq!(to_path("untitled:Untitled-1"), None);
        assert_eq!(to_path("file:///a%zz"), None);
        assert_eq!(to_path("file://server/share/a.php"), None);
        assert_eq!(to_path("file://localhost/a.php").as_deref(), Some("/a.php"));
    }
}
