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

/// Names whose values and template dependencies stay private in the catalog.
pub(crate) fn name_is_sensitive(k: &str) -> bool {
    let key = k.to_ascii_lowercase().replace(['-', '_', ' '], "");
    [
        "token",
        "secret",
        "password",
        "passwd",
        "authorization",
        "apikey",
        "privatekey",
        "cookie",
        "credential",
    ]
    .iter()
    .any(|part| key.contains(part))
}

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

/// Diagnostic text for an agent-facing error. Replaces known secrets, bearer
/// tokens, URL userinfo, and query strings. The body of an allowed response is
/// not passed through here.
pub fn redact_diagnostic(message: &str, secrets: &[String]) -> String {
    let mut out = message.to_string();
    for secret in secrets {
        if secret.len() >= 6 {
            out = out.replace(secret, REDACTED_VALUE);
        }
    }
    strip_bearer_and_urls(&out)
}

fn strip_bearer_and_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if starts_with_ignore_ascii(&chars[i..], "bearer")
            && chars.get(i + 6).is_some_and(|c| c.is_whitespace())
        {
            out.push_str("Bearer ");
            out.push_str(REDACTED_VALUE);
            i += 7;
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            continue;
        }
        if starts_with_ignore_ascii(&chars[i..], "https://")
            || starts_with_ignore_ascii(&chars[i..], "http://")
        {
            let scheme = if starts_with_ignore_ascii(&chars[i..], "https://") {
                "https://"
            } else {
                "http://"
            };
            out.push_str(scheme);
            i += scheme.len();
            let start = i;
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            let url: String = chars[start..i].iter().collect();
            out.push_str(&strip_url_secrets(&url));
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn strip_url_secrets(rest: &str) -> String {
    let (creds, after_creds) = match rest.split_once('@') {
        Some((creds, host)) if !creds.contains('/') => (true, host),
        _ => (false, rest),
    };
    let host = after_creds.split(['?', '#']).next().unwrap_or(after_creds);
    if creds {
        format!("{REDACTED_VALUE}@{host}")
    } else {
        host.to_string()
    }
}

fn starts_with_ignore_ascii(chars: &[char], prefix: &str) -> bool {
    let prefix: Vec<char> = prefix.chars().collect();
    if chars.len() < prefix.len() {
        return false;
    }
    chars[..prefix.len()]
        .iter()
        .zip(prefix.iter())
        .all(|(c, p)| c.eq_ignore_ascii_case(p))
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

    #[test]
    fn diagnostics_drop_secrets_bearer_tokens_and_url_parts() {
        let message = "transport failed token=launch-token-value Bearer oauth-secret-value at https://user:pw@svc.test/v1?token=url-secret";
        let cleaned = redact_diagnostic(message, &["launch-token-value".into()]);
        assert!(!cleaned.contains("launch-token-value"));
        assert!(!cleaned.contains("oauth-secret-value"));
        assert!(!cleaned.contains("url-secret"));
        assert!(!cleaned.contains("user:pw"));
        assert!(cleaned.contains("transport failed"));
        assert!(cleaned.contains("svc.test/v1"));
        assert!(cleaned.contains(REDACTED_VALUE));
    }
}
