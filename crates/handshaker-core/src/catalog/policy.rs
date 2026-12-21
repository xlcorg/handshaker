//! Catalog capabilities allow template work, never credential management.
use super::*;
use crate::{
    agent::redact::header_is_sensitive,
    auth::{RequestAuth, SavedAuthConfig},
    collections::{CollectionLink, RequestTemplate, SavedRequest},
};
use regex::Regex;
use std::sync::LazyLock;

pub(super) enum Denial {
    ProtectedKey,
    DynamicHeader,
    ProtectedUrl,
    ProtectedText,
    ProtectedReference,
    ProtectedVariable,
    ProtectedField,
    ProtectedItem,
    ProtectedLink,
    CollectionAuth,
    TlsVerificationDisabled,
    TlsDowngrade,
    DeletionDisabled,
}

impl Denial {
    pub(super) fn at(self, path: &str) -> WireError {
        let (reason, message, action) = match self {
            Self::ProtectedKey => (
                "protected_key",
                "This field or row uses a sensitive or redacted key.",
                "Omit the protected field or row. Configure credentials in Handshaker.",
            ),
            Self::DynamicHeader => (
                "dynamic_header",
                "Header and metadata names cannot contain variables.",
                "Use a literal, non-sensitive name.",
            ),
            Self::ProtectedUrl => (
                "protected_url",
                "The URL or address contains user information, a query, a fragment, a backslash or protected text.",
                "Use a plain address or template. Put HTTP query parameters in query rows.",
            ),
            Self::ProtectedText => (
                "protected_text",
                "This field contains a possible credential or redaction marker.",
                "Omit the protected content. Configure credentials in Handshaker.",
            ),
            Self::ProtectedReference => (
                "protected_reference",
                "This template references a sensitive or protected variable.",
                "Use only ordinary variables. Let the request inherit collection auth without referencing credentials.",
            ),
            Self::ProtectedVariable => (
                "protected_variable",
                "The variable name, value or one of its dependencies is protected.",
                "Leave the variable unchanged and ask the user to review it in Handshaker.",
            ),
            Self::ProtectedField => (
                "protected_field",
                "This edit would replace or redirect protected request data.",
                "Check redacted_fields in get_collection details and leave protected fields and routing unchanged.",
            ),
            Self::ProtectedItem => (
                "protected_item",
                "The selection contains protected request data or variable references.",
                "Ask the user to review the selected items in Handshaker.",
            ),
            Self::ProtectedLink => (
                "protected_link",
                "The link is invalid or the collection contains protected links.",
                "Review links in Handshaker. Use only HTTP(S) links without credentials, queries or fragments.",
            ),
            Self::CollectionAuth => (
                "collection_auth",
                "Collection authentication prevents changing existing request routing, duplicating items or transferring them between collections.",
                "Leave existing routing and auth unchanged. Ask the user to review this change in Handshaker.",
            ),
            Self::TlsVerificationDisabled => (
                "tls_verification_disabled",
                "The collection skips TLS certificate verification.",
                "Ask the user to review certificate verification in Handshaker.",
            ),
            Self::TlsDowngrade => (
                "tls_downgrade",
                "This change would weaken TLS protection.",
                "Keep TLS enabled and preserve HTTPS URLs.",
            ),
            Self::DeletionDisabled => (
                "deletion_disabled",
                "Deletion is disabled in MCP settings.",
                "Ask the user to review Allow deletion in Settings > MCP.",
            ),
        };
        let mut err = WireError::new(Code::NotAllowed, message);
        err.reason = Some(reason.into());
        err.field_path = Some(path.into());
        err.next_action = Some(action.into());
        err
    }
}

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
        return Err(Denial::ProtectedLink.at(""));
    }
    Ok(())
}
pub fn check_inputs(v: &Value, extra: &[String]) -> Result<()> {
    check_fields(v, extra, None)
}

pub fn check_new_request(node: &Value, c: &Collection, cfg: &McpConfig) -> Result<()> {
    let protected = node
        .to_string()
        .contains("{{")
        .then(|| restricted_vars(c, cfg, VarUse::NewRequest));
    check_fields(node, &cfg.extra_redacted_headers, protected.as_ref())
}

fn check_fields(v: &Value, extra: &[String], protected: Option<&BTreeSet<String>>) -> Result<()> {
    match v {
        Value::Array(values) => {
            for (index, val) in values.iter().enumerate() {
                check_fields(val, extra, protected).map_err(|e| under(&format!("/{index}"), e))?;
            }
        }
        Value::Object(map) => {
            if let Some(key) = v.get("key").and_then(Value::as_str) {
                if sensitive(key) || header_is_sensitive(key.trim(), extra) {
                    return Err(Denial::ProtectedKey.at("/key"));
                }
            }
            for (key, val) in map {
                if sensitive(key) {
                    return Err(Denial::ProtectedKey.at(""));
                }
                if matches!(key.as_str(), "headers" | "metadata")
                    && val
                        .as_array()
                        .is_some_and(|rows| rows.iter().any(|r| string(r, "key").contains("{{")))
                {
                    return Err(Denial::DynamicHeader.at(&format!("/{key}")));
                }
                if matches!(key.as_str(), "url_template" | "address_template" | "url")
                    && protected_url(val.as_str().unwrap_or_default())
                {
                    return Err(Denial::ProtectedUrl.at(&format!("/{key}")));
                }
                check_fields(val, extra, protected).map_err(|mut err| {
                    // Only schema fields and array indices may appear in diagnostics.
                    if key == "variables" {
                        err.field_path = None;
                    }
                    under(&format!("/{key}"), err)
                })?;
            }
        }
        Value::String(s) if unsafe_text(s) => return Err(Denial::ProtectedText.at("")),
        Value::String(s)
            if protected
                .is_some_and(|keys| refs(s).any(|key| keys.contains(key) || sensitive(key))) =>
        {
            return Err(Denial::ProtectedReference.at(""))
        }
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
pub fn secure(t: &RequestTemplate, default_tls: bool) -> bool {
    match t {
        RequestTemplate::Http(h) => h.url_template.to_ascii_lowercase().starts_with("https://"),
        RequestTemplate::Grpc(g) => g.tls_override.unwrap_or(default_tls),
    }
}

#[derive(PartialEq)]
enum VarUse {
    NewRequest,
    ExistingData,
}

pub fn protected_vars(c: &Collection, config: &McpConfig) -> BTreeSet<String> {
    restricted_vars(c, config, VarUse::ExistingData)
}

/// A new template can reuse an ordinary placeholder like {{base_url}}. Once an
/// authenticated request depends on it, its value stays hidden and locked.
/// Credential dependencies and redacted fields remain private in both cases.
fn restricted_vars(c: &Collection, config: &McpConfig, usage: VarUse) -> BTreeSet<String> {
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
                || usage == VarUse::ExistingData && c.auth != SavedAuthConfig::None
                || !visible(req, &config.extra_redacted_headers)
            {
                protect(&v);
            }
        }
    });
    for (k, v) in &c.variables {
        if sensitive(k)
            || refs(v).any(sensitive)
            || unsafe_text(v)
            || (v.contains("://") && protected_url(v))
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
    // A placeholder that expands to a private dependency is private too.
    // Follow only the reverse edges here so unrelated inputs stay reusable.
    if usage == VarUse::NewRequest && !keys.is_empty() {
        let mut aliases = BTreeMap::<_, Vec<_>>::new();
        for (name, value) in &c.variables {
            for input in refs(value) {
                aliases.entry(input).or_default().push(name.as_str());
            }
        }
        let mut pending = keys.iter().cloned().collect::<Vec<_>>();
        while let Some(key) = pending.pop() {
            for alias in aliases.remove(key.as_str()).unwrap_or_default() {
                if keys.insert(alias.to_owned()) {
                    pending.push(alias.to_owned());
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
            return Err(Denial::ProtectedReference.at(""));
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
        return Err(Denial::ProtectedVariable.at(""));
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
