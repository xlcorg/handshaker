//! Catalog capabilities allow template work, never credential management.
use super::*;
use crate::{
    agent::redact::header_is_sensitive,
    auth::{RequestAuth, SavedAuthConfig},
    collections::{CollectionLink, RequestTemplate, SavedRequest},
};
use regex::Regex;
use std::sync::LazyLock;

static VAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(crate::vars::VAR_PATTERN).unwrap());
static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?i)(bearer\s+\S+|-----BEGIN [^-]*PRIVATE KEY|(?:password|passwd|secret|access[_-]?token|api[_-]?key|authorization|private[_-]?key|token)["']?\s*[:=])"#
).unwrap()
});

pub fn refs(text: &str) -> impl Iterator<Item = &str> {
    VAR.captures_iter(text)
        .map(|cap| cap.get(1).unwrap().as_str().trim())
        .filter(|s| !s.starts_with('$'))
}
fn sensitive(k: &str) -> bool {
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
fn unsafe_text(s: &str) -> bool {
    s.contains("***") || CREDENTIAL.is_match(s) || s.contains("[REDACTED]")
}
fn protected_url(s: &str) -> bool {
    let host = s
        .split_once("://")
        .map_or(s, |(_, h)| h)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    host.contains('@') || unsafe_text(s) || s.contains(['?', '#', '\\'])
}
pub fn route(raw: &str) -> Option<&str> {
    let s = raw.split(['?', '#']).next()?;
    (!protected_url(s)).then_some(s)
}
pub fn link_ok(link: &CollectionLink) -> bool {
    !protected_url(&link.url) && valid_url(&link.url) && !unsafe_text(&link.name)
}
pub fn valid_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("{{"))
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
        && !url.ends_with("://")
}
pub fn link_check(link: &CollectionLink) -> Result<()> {
    if !link_ok(link) {
        return Err(denied());
    }
    Ok(())
}
pub fn check_inputs(v: &Value, extra: &[String]) -> Result<()> {
    match v {
        Value::Array(values) => {
            for val in values {
                check_inputs(val, extra)?
            }
        }
        Value::Object(map) => {
            if let Some(key) = v.get("key").and_then(Value::as_str) {
                if sensitive(key) || header_is_sensitive(key.trim(), extra) {
                    return Err(denied());
                }
            }
            for (key, val) in map {
                if sensitive(key) {
                    return Err(denied());
                }
                if matches!(key.as_str(), "headers" | "metadata")
                    && val
                        .as_array()
                        .is_some_and(|rows| rows.iter().any(|r| string(r, "key").contains("{{")))
                {
                    return Err(denied());
                }
                if matches!(key.as_str(), "url_template" | "address_template" | "url")
                    && protected_url(val.as_str().unwrap_or_default())
                {
                    return Err(denied());
                }
                check_inputs(val, extra)?;
            }
        }
        Value::String(s) if unsafe_text(s) => return Err(denied()),
        _ => {}
    }
    Ok(())
}

pub fn has_auth(t: &RequestTemplate) -> bool {
    match t {
        RequestTemplate::Http(h) => {
            matches!(&h.auth,RequestAuth::Override(a) if *a!=SavedAuthConfig::None)
        }
        RequestTemplate::Grpc(g) => g.auth != SavedAuthConfig::None,
    }
}
pub fn inherits(t: &RequestTemplate) -> bool {
    match t {
        RequestTemplate::Http(h) => h.auth == RequestAuth::Inherit,
        RequestTemplate::Grpc(g) => g.auth == SavedAuthConfig::None,
    }
}
pub fn secure(t: &RequestTemplate, default_tls: bool) -> bool {
    match t {
        RequestTemplate::Http(h) => h.url_template.to_ascii_lowercase().starts_with("https://"),
        RequestTemplate::Grpc(g) => g.tls_override.unwrap_or(default_tls),
    }
}

/// All dynamic authentication dependencies stay private, including indirect ones.
/// Bindings referenced by protected fields cannot be reassigned in another batch.
pub fn protected_vars(c: &Collection, config: &McpConfig) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let mut protect = |v: &Value| keys.extend(refs(&v.to_string()).map(str::to_owned));
    protect(&json!(c.auth));
    walk(&c.items, &mut |it| {
        if let Item::Request(req) = it {
            let v = json!(req.template);
            protect(&v["auth"]);
            for key in ["headers", "metadata", "query", "body", "body_template"] {
                if check_inputs(&v[key], &config.extra_redacted_headers).is_err() {
                    protect(&v[key]);
                }
            }
            if has_auth(&req.template)
                || c.auth != SavedAuthConfig::None
                || !visible(req, &config.extra_redacted_headers)
            {
                protect(&v);
            }
        }
    });
    let public = config.catalog.shared.get(&c.id.0);
    for (k, v) in &c.variables {
        if sensitive(k)
            || unsafe_text(v)
            || (v.contains("://") && protected_url(v))
            || !public.is_some_and(|set| set.contains(k))
        {
            keys.insert(k.clone());
        }
    }
    let mut pending = keys.iter().cloned().collect::<Vec<_>>();
    while let Some(k) = pending.pop() {
        if let Some(value) = c.variables.get(&k) {
            for key in refs(value) {
                if keys.insert(key.to_owned()) {
                    pending.push(key.to_owned())
                }
            }
        }
    }
    keys
}
pub fn check_refs(input: &Value, c: &Collection, cfg: &McpConfig) -> Result<()> {
    let text = input.to_string();
    if text.contains("{{") {
        let protected = protected_vars(c, cfg);
        if refs(&text).any(|key| protected.contains(key) || sensitive(key)) {
            return Err(denied());
        }
    }
    Ok(())
}
pub fn validate_var(key: &str, value: &str, protected: &BTreeSet<String>) -> Result<()> {
    if sensitive(key)
        || protected.contains(key)
        || refs(value).any(|s| protected.contains(s) || sensitive(s))
        || unsafe_text(value)
        || value.contains("://") && protected_url(value)
    {
        return Err(denied());
    }
    Ok(())
}

/// Omit an entire protected array. Replacing just the visible rows would be lossy.
pub fn template(
    req: &SavedRequest,
    extra: &[String],
    path: &str,
    hidden: &mut Vec<String>,
) -> Value {
    let mut value = json!(req.template);
    let obj = value.as_object_mut().unwrap();
    obj.remove("auth");
    if has_auth(&req.template) {
        hidden.push(format!("{path}/auth"));
    } else if let RequestTemplate::Http(h) = &req.template {
        obj.insert(
            "auth_mode".into(),
            json!(if h.auth == RequestAuth::Inherit {
                "inherit"
            } else {
                "off"
            }),
        );
    }
    obj.retain(|key, value| {
        if check_inputs(&json!({key:value}), extra).is_err() {
            hidden.push(format!("{path}/{key}"));
            false
        } else {
            true
        }
    });
    value
}
pub fn visible(req: &SavedRequest, extra: &[String]) -> bool {
    let mut hidden = vec![];
    template(req, extra, "", &mut hidden);
    hidden.is_empty()
}
pub fn can_copy(item: &Item, c: &Collection, cfg: &McpConfig) -> bool {
    let protected = protected_vars(c, cfg);
    let mut ok = true;
    walk(std::slice::from_ref(item), &mut |i| {
        if let Item::Request(r) = i {
            ok &= visible(r, &cfg.extra_redacted_headers)
                && !refs(&json!(r.template).to_string())
                    .any(|s| protected.contains(s) || sensitive(s));
        }
    });
    ok
}
