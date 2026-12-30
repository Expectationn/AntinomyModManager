//! The app's JSON files, written the way Python's `json.dump` does it, which is how they always looked.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

#[derive(Clone, Copy)]
pub enum Layout {
    /// `separators=(",", ":")`
    Compact,
    /// `indent=n`
    Indent(usize),
}

/// `json.dumps(v, ensure_ascii=ascii)` in the given layout.
pub fn dumps(v: &Value, layout: Layout, ascii: bool) -> String {
    let mut out = String::new();
    write_value(&mut out, v, layout, ascii, 0);
    out
}

fn write_value(out: &mut String, v: &Value, layout: Layout, ascii: bool, depth: usize) {
    let newline = |out: &mut String, depth: usize| {
        if let Layout::Indent(n) = layout {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', n * depth));
        }
    };
    match v {
        Value::Array(items) if !items.is_empty() => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_value(out, item, layout, ascii, depth + 1);
            }
            newline(out, depth);
            out.push(']');
        }
        Value::Object(map) if !map.is_empty() => {
            out.push('{');
            for (i, (key, item)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_string(out, key, ascii);
                out.push_str(if matches!(layout, Layout::Compact) { ":" } else { ": " });
                write_value(out, item, layout, ascii, depth + 1);
            }
            newline(out, depth);
            out.push('}');
        }
        Value::String(s) => write_string(out, s, ascii),
        other => out.push_str(&other.to_string()),
    }
}

fn write_string(out: &mut String, s: &str, ascii: bool) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c < ' ' || (ascii && !(' '..='~').contains(&c)) => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A true value: anything but null, false, 0 and empty text, lists or objects.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `str(v or "")`
pub fn text_or_empty(v: &Value) -> String {
    match v {
        v if !truthy(v) => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(_) => "True".to_owned(),
        other => other.to_string(),
    }
}

/// Reads a JSON object. `Ok(None)` if there is no file; `Err` if it can't be read as an object.
pub fn read_object(file: &Path) -> Result<Option<Map<String, Value>>, String> {
    let bytes = match fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    match serde_json::from_slice(body) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        Ok(_) => Err("it does not contain a JSON object".to_owned()),
        Err(e) => Err(e.to_string()),
    }
}

/// `path` with something added to the file name, such as `playsets.json.bak`.
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique temporary file name beside `path`, so concurrent writes never collide on `.tmp`.
pub fn unique_tmp(path: &Path) -> PathBuf {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    with_suffix(path, &format!(".{}.{n}.tmp", std::process::id()))
}

/// Replaces a text file in one step, with CRLF line ends.
pub fn write_text(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = unique_tmp(path);
    fs::write(&tmp, text.replace('\n', "\r\n"))?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_are_right() {
        let v: Value = serde_json::from_str(r#"{"b":[1,{"é":"ü😀\u007f/\\\""}],"a":[],"c":{},"d":null,"e":true}"#).unwrap();
        assert_eq!(
            dumps(&v, Layout::Compact, true),
            r#"{"b":[1,{"\u00e9":"\u00fc\ud83d\ude00\u007f/\\\""}],"a":[],"c":{},"d":null,"e":true}"#
        );
        assert_eq!(
            dumps(&serde_json::json!({ "x": ["é"] }), Layout::Indent(2), false),
            "{\n  \"x\": [\n    \"é\"\n  ]\n}"
        );
    }

    #[test]
    fn unique_tmp_names_differ_and_write_text_leaves_no_tmp() {
        let dir = std::env::temp_dir().join(format!("antinomy_pyjson_tmp_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = dir.join("dlc_load.json");
        assert_ne!(unique_tmp(&file), unique_tmp(&file));
        write_text(&file, "a\nb").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"a\r\nb");
        let entries: Vec<_> = fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(entries.len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
