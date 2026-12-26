//! Shortens what is kept of long texts, and says so where something is missing.
//! Private keys go before anything is cut, because nobody can tell what half of one is.
use crate::redact::redact_private_keys;
use serde_json::Value;

/// How much of a tool call's arguments is kept with a chat: a long command, or an edit of about a hundred lines.
pub const ARGUMENT_CHARS: usize = 4000;

/// Keeps both ends, because the ends of long messages carry the request and the conclusion.
pub fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let text = redact_private_keys(text);
    let count = text.chars().count();
    if count <= limit {
        return text;
    }
    let half = limit / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(count - half).collect();
    format!("{head}\n[… {} characters left out …]\n{tail}", count - 2 * half)
}

/// The beginning of a text, and how many characters after it are left out.
pub fn beginning(text: &str, limit: usize) -> (String, usize) {
    if text.chars().count() <= limit {
        return (text.to_string(), 0);
    }
    let text = redact_private_keys(text);
    let left_out = text.chars().count().saturating_sub(limit);
    (text.chars().take(limit).collect(), left_out)
}

/// Shortens the arguments of a tool call. They stay valid JSON: only their longest texts are clipped, so a path or a
/// command next to them can still be read.
pub fn clip_arguments(arguments: &str, limit: usize) -> String {
    if arguments.chars().count() <= limit {
        return arguments.to_string();
    }
    let Ok(whole) = serde_json::from_str::<Value>(arguments) else {
        return clip(arguments, limit);
    };
    let mut each = limit;
    while each > 100 {
        each /= 2;
        let mut short = whole.clone();
        clip_texts(&mut short, each);
        let short = short.to_string();
        if short.chars().count() <= limit {
            return short;
        }
    }
    // Thousands of small values.
    clip(arguments, limit)
}

fn clip_texts(value: &mut Value, limit: usize) {
    match value {
        Value::String(text) => *text = clip(text, limit),
        Value::Array(items) => items.iter_mut().for_each(|item| clip_texts(item, limit)),
        Value::Object(fields) => fields.values_mut().for_each(|field| clip_texts(field, limit)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clipping_keeps_both_ends_of_a_message() {
        let text = format!("START{}END", "é".repeat(500));
        let short = clip(&text, 100);
        assert!(short.starts_with("START") && short.ends_with("END"));
        assert!(short.contains("408 characters left out"));
        assert_eq!(clip("short", 100), "short");
    }

    /// What is left of a line can be the secret of a key without what says that it is one.
    #[test]
    fn a_key_that_does_not_fit_is_not_kept_in_part() {
        let key = json!({ "d": "NotAKey9x".repeat(40), "kty": "RSA" });
        for before in (0..1000).step_by(50) {
            let text = format!("{}{key}\n{}", "a ".repeat(before / 2), "b ".repeat(1000));
            let arguments = clip_arguments(&json!({ "content": text }).to_string(), 1000);
            for kept in [clip(&text, 1000), beginning(&text, 1000).0, arguments] {
                // Whoever tells it does this last.
                assert!(!crate::redact_text(&kept).contains("NotAKey9x"), "{before}: {kept}");
            }
        }
        assert_eq!(beginning("é".repeat(12).as_str(), 10), ("é".repeat(10), 2));
        assert_eq!(beginning("short", 5), ("short".into(), 0));
    }

    #[test]
    fn long_arguments_stay_readable_and_say_what_is_missing() {
        let edit = json!({ "content": "let a = \"b\";\n".repeat(2000), "file_path": "/work/src/app.ts", "old_string": "x".repeat(300) });
        let short = clip_arguments(&edit.to_string(), 4000);
        assert!(short.chars().count() <= 4000);
        let kept: Value = serde_json::from_str(&short).unwrap();
        assert_eq!((&kept["file_path"], &kept["old_string"]), (&edit["file_path"], &edit["old_string"]));
        assert!(kept["content"].as_str().unwrap().contains("characters left out …]\n"));
        assert!(kept["content"].as_str().unwrap().len() > 1500, "it keeps as much as fits");
        assert_eq!(clip_arguments(&short, 4000), short);
        assert_eq!(clip_arguments(r#"{"command":"ls"}"#, 4000), r#"{"command":"ls"}"#);

        // Neither of these has one long text to shorten.
        let many = json!((0..3000).collect::<Vec<_>>()).to_string();
        for arguments in [many, "not json ".repeat(1000)] {
            assert!(clip_arguments(&arguments, 4000).contains("characters left out …]"));
        }
    }
}
