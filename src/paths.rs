//! Platform-aware path text handling like Python's `os.path`.

use std::path::Path;

/// `os.path.normpath`: platform separators, no `.` or resolvable `..`, no doubled or trailing separators.
#[cfg(windows)]
pub fn normpath(path: &str) -> String {
    let path = path.replace('/', "\\");
    // "\\server\share" and "C:" stay in front of the parts that can be collapsed
    let (prefix, rest) = if let Some(unc) = path.strip_prefix("\\\\") {
        let mut ends = unc.match_indices('\\').map(|(i, _)| i + 2);
        ends.next();
        path.split_at(ends.next().unwrap_or(path.len()))
    } else if path.as_bytes().get(1) == Some(&b':') {
        path.split_at(2)
    } else {
        ("", path.as_str())
    };
    let root = if rest.starts_with('\\') { "\\" } else { "" };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            ".." if !root.is_empty() => {}
            p => parts.push(p),
        }
    }
    let out = format!("{prefix}{root}{}", parts.join("\\"));
    if out.is_empty() { ".".to_owned() } else { out }
}

/// `os.path.normpath` for POSIX paths: forward slashes, no `.` or resolvable `..`, no doubled or trailing separators.
#[cfg(not(windows))]
pub fn normpath(path: &str) -> String {
    let root = if path.starts_with('/') { "/" } else { "" };
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            ".." if !root.is_empty() => {}
            p => parts.push(p),
        }
    }
    let out = format!("{root}{}", parts.join("/"));
    if out.is_empty() { ".".to_owned() } else { out }
}

/// `os.path.join(base, part)` for a relative `part`, normalized.
#[cfg(windows)]
pub fn join(base: &str, part: &str) -> String {
    normpath(&format!("{base}\\{part}"))
}

/// `os.path.join(base, part)` for a relative `part`, normalized.
#[cfg(not(windows))]
pub fn join(base: &str, part: &str) -> String {
    if base.is_empty() {
        normpath(part)
    } else {
        normpath(&format!("{base}/{part}"))
    }
}

/// `os.path.normpath(os.path.abspath(path))`
pub fn abspath(path: &Path) -> String {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    normpath(&full.to_string_lossy())
}

/// `os.path.basename`
pub fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// `os.path.splitext(path)[0]`
pub fn without_extension(path: &str) -> &str {
    let name_start = path.len() - basename(path).len();
    let name = &path[name_start..];
    let dots = name.len() - name.trim_start_matches('.').len();
    match name[dots..].rfind('.') {
        Some(i) => &path[..name_start + dots + i],
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_shapes_are_right() {
        #[cfg(windows)]
        for (input, expected) in [
            ("C:/Games//CK3/./mod/", "C:\\Games\\CK3\\mod"),
            ("c:\\a\\b\\..\\..\\..\\x", "c:\\x"),
            ("..\\a\\..\\..\\b", "..\\..\\b"),
            ("\\\\server\\share\\a\\..\\b\\", "\\\\server\\share\\b"),
            ("C:\\", "C:\\"),
            ("", "."),
        ] {
            assert_eq!(normpath(input), expected, "{input}");
        }
        #[cfg(not(windows))]
        for (input, expected) in [
            ("/home/user//CK3/./mod/", "/home/user/CK3/mod"),
            ("/a/b/../../../x", "/x"),
            ("../a/../../b", "../../b"),
            ("/", "/"),
            ("", "."),
        ] {
            assert_eq!(normpath(input), expected, "{input}");
        }
        assert_eq!(without_extension("a.b.mod"), "a.b");
        assert_eq!(without_extension(".mod"), ".mod");
        assert_eq!(without_extension("dir.x/name"), "dir.x/name");
    }
}
