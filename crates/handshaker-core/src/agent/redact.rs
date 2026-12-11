//! Header redaction and response truncation at the agent boundary.
//!
//! Annotations on the tools are hints for the client. This module is the check
//! that actually runs.

/// Replacement for a sensitive header value. The name stays so the agent can
/// see that the header exists.
pub const REDACTED_VALUE: &str = "***";

const BUILTIN_SENSITIVE: &[&str] = &[
    "authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "proxy-authorization",
];

pub fn header_is_sensitive(name: &str, extra: &[String]) -> bool {
    BUILTIN_SENSITIVE
        .iter()
        .any(|builtin| name.eq_ignore_ascii_case(builtin))
        || extra.iter().any(|extra| name.eq_ignore_ascii_case(extra))
}

pub fn redact_header_value(name: &str, value: &str, extra: &[String]) -> String {
    if header_is_sensitive(name, extra) {
        REDACTED_VALUE.to_string()
    } else {
        value.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Truncated {
    pub text: String,
    pub truncated: bool,
    pub total_bytes: u64,
}

/// Cut `text` to `max_bytes` on a UTF-8 boundary. `total_bytes` is the original
/// length, so a truncated body still reports how large the response was.
pub fn truncate_text(text: &str, max_bytes: usize) -> Truncated {
    let total_bytes = text.len() as u64;
    if text.len() <= max_bytes {
        return Truncated {
            text: text.to_string(),
            truncated: false,
            total_bytes,
        };
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    Truncated {
        text: text[..end].to_string(),
        truncated: true,
        total_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_and_extra_names_are_case_insensitive() {
        assert!(header_is_sensitive("Authorization", &[]));
        assert!(header_is_sensitive("SET-COOKIE", &[]));
        assert!(header_is_sensitive("x-api-key", &[]));
        assert!(header_is_sensitive("Proxy-Authorization", &[]));
        assert!(header_is_sensitive("Cookie", &[]));
        assert!(!header_is_sensitive("x-trace", &[]));
        assert!(header_is_sensitive("X-Custom", &["x-custom".into()]));
        assert_eq!(
            redact_header_value("Authorization", "Bearer secret", &[]),
            REDACTED_VALUE
        );
        assert_eq!(redact_header_value("x-trace", "keep", &[]), "keep");
    }

    #[test]
    fn truncation_keeps_a_char_boundary_and_the_full_size() {
        let text = "0123456789hé";
        let cut = truncate_text(text, 11);
        assert!(cut.truncated);
        assert_eq!(cut.total_bytes, text.len() as u64);
        assert!(text.is_char_boundary(cut.text.len()));
        assert!(cut.text.len() <= 11);
        assert!(cut.text.starts_with("0123456789"));

        let exact = truncate_text("abcdef", 6);
        assert!(!exact.truncated);
        assert_eq!(exact.text, "abcdef");

        let empty_cap = truncate_text("abc", 0);
        assert!(empty_cap.truncated);
        assert!(empty_cap.text.is_empty());
        assert_eq!(empty_cap.total_bytes, 3);
    }
}
