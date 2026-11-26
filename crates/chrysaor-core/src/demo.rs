//! Port of `/api/demo` (app.py handle_get_demo): reads the sample corpus
//! shipped with the app and reports the Python `splitlines()` count.

use crate::py_str::splitlines;
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct DemoResponse {
    pub names: String,
    pub qtys: String,
    pub month: &'static str,
    pub year: &'static str,
    pub count: usize,
}

#[derive(Debug)]
pub struct DemoError(pub std::io::Error);

/// Python `open(..., "r", encoding="utf-8")` reads with universal newlines:
/// `\r\n` and lone `\r` both become `\n` in the returned text.
fn universal_newlines(raw: String) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn load(samples_dir: &Path) -> Result<DemoResponse, DemoError> {
    let names = std::fs::read_to_string(samples_dir.join("sample_names.txt"))
        .map_err(DemoError)?;
    let qtys = std::fs::read_to_string(samples_dir.join("sample_qtys.txt")).map_err(DemoError)?;
    let names = universal_newlines(names);
    let qtys = universal_newlines(qtys);
    Ok(DemoResponse {
        count: splitlines(&names).len(),
        names,
        qtys,
        month: "Август",
        year: "2026",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_lines_like_python() {
        let dir = std::env::temp_dir().join("chrysaor-core-demo-test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sample_names.txt"), "А\r\nБ\r\n").unwrap();
        std::fs::write(dir.join("sample_qtys.txt"), "1\r\n2").unwrap();
        let demo = load(&dir).unwrap();
        // Python text mode reads with universal newlines: CRLF becomes LF.
        assert_eq!(demo.names, "А\nБ\n");
        assert_eq!(demo.qtys, "1\n2");
        assert_eq!(demo.count, 2);
        assert_eq!(demo.month, "Август");
    }
}
