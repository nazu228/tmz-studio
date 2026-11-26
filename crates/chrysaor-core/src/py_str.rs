//! Python-compatible string helpers used by the API parity surface.

/// Mirrors `str.splitlines()` (Python): splits on \n, \r\n, lone \r,
/// \x0b, \x0c, \x1c, \x1d, \x1e, \x85, U+2028, U+2029 and drops the
/// trailing empty line produced by a final newline.
pub fn splitlines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => lines.push(std::mem::take(&mut current)),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut current));
            }
            '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => lines.push(std::mem::take(&mut current)),
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Mirrors Python `round(value, 2)`: correctly-rounded decimal formatting of
/// the exact binary double, ties resolved the same way `format!("{:.2}")`
/// does, then re-parsed into an f64.
pub fn round2(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    format!("{:.2}", value).parse::<f64>().unwrap_or(value)
}

/// Mirrors `repr()` of a Python float: shortest round-trip form, but
/// integral values keep the `.0` suffix (`10.0`, not `10`).
pub fn py_float_repr(value: f64) -> String {
    let text = format!("{value}");
    if text.contains('.') || text.contains('e') || text.contains("inf") || text.contains("NaN") {
        text
    } else {
        format!("{text}.0")
    }
}

/// Mirrors Python `str()` over a JSON value (the forms the legacy handlers
/// produce for mixed-type payloads).
pub fn py_display(value: &serde_json::Value) -> String {
    use serde_json::Value;
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                int.to_string()
            } else if let Some(uint) = number.as_u64() {
                uint.to_string()
            } else if let Some(float) = number.as_f64() {
                py_float_repr(float)
            } else {
                number.to_string()
            }
        }
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Mirrors Python truthiness for the scalar types the API accepts.
pub fn py_truthy(value: &serde_json::Value) -> bool {
    use serde_json::Value;
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(_) => true,
    }
}

/// Mirrors `str.isdigit()` for the ASCII range (Python also accepts some
/// Unicode digit forms; those never appear in the parity corpora and would
/// fail `float()` in Python anyway).
pub fn py_isdigit(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|ch| ch.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_matches_python() {
        assert_eq!(splitlines(""), Vec::<String>::new());
        assert_eq!(splitlines("a\nb\n"), vec!["a", "b"]);
        assert_eq!(splitlines("a\r\nb"), vec!["a", "b"]);
        assert_eq!(splitlines("a\rb"), vec!["a", "b"]);
        assert_eq!(splitlines("\n"), vec![""]);
        assert_eq!(splitlines("a\n\nb"), vec!["a", "", "b"]);
        assert_eq!(splitlines("a\u{2028}b"), vec!["a", "b"]);
    }

    #[test]
    fn round2_matches_python_examples() {
        assert_eq!(round2(0.0), 0.0);
        assert_eq!(round2(1234.55), 1234.55);
        assert_eq!(round2(2.675), 2.67);
        assert_eq!(round2(1.005), 1.0);
        assert_eq!(round2(-2.5), -2.5);
    }

    #[test]
    fn py_display_matches_python_str() {
        use serde_json::json;
        assert_eq!(py_display(&json!("АБВ")), "АБВ");
        assert_eq!(py_display(&json!(10)), "10");
        assert_eq!(py_display(&json!(10.5)), "10.5");
        assert_eq!(py_display(&json!(10.0)), "10.0");
        assert_eq!(py_display(&json!(null)), "None");
        assert_eq!(py_display(&json!(true)), "True");
    }

    #[test]
    fn py_isdigit_matches_python() {
        assert!(py_isdigit("2026"));
        assert!(!py_isdigit(""));
        assert!(!py_isdigit("2026 "));
        assert!(!py_isdigit("20.26"));
    }
}
