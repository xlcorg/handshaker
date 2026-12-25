//! Catalog capabilities allow template work, never credential management.
use super::*;
use crate::{
    agent::redact::{header_is_sensitive, name_is_sensitive as sensitive},
    auth::{RequestAuth, SavedAuthConfig},
    collections::{CollectionLink, RequestTemplate, SavedRequest},
};
use regex::Regex;
use std::sync::LazyLock;

/// Only variable references cross into the policy. Environment values are
/// never returned to the caller, serialized into grants, or stored in history.
pub(super) struct CatalogPolicy<'a> {
    pub extra_redacted_headers: &'a [String],
    pub allow_deletion: bool,
    env_inputs: BTreeMap<&'a str, VariableRefs>,
}

impl<'a> CatalogPolicy<'a> {
    pub fn new(config: &'a McpConfig, environments: &'a [crate::env::Environment]) -> Self {
        // Any environment can override a binding in the desktop app. Protect
        // dependencies in all of them, including those outside the agent allowlist.
        let mut env_inputs = BTreeMap::<_, VariableRefs>::new();
        for env in environments {
            for (key, value) in &env.variables {
                if value.contains('{') {
                    env_inputs.entry(key.as_str()).or_default().add_text(value);
                }
            }
        }
        Self {
            extra_redacted_headers: &config.extra_redacted_headers,
            allow_deletion: config.allow_deletion,
            env_inputs,
        }
    }
}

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

static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?i)(bearer\s+\S+|-----BEGIN [^-]*PRIVATE KEY|(?:password|passwd|secret|access[_-]?token|api[_-]?key|authorization|private[_-]?key|token)["']?\s*[:=])"#
).unwrap()
});

fn exact_refs(text: &str) -> impl Iterator<Item = &str> {
    crate::vars::VAR_RE
        .captures_iter(text)
        .map(|cap| cap.get(1).unwrap().as_str())
}
pub fn refs(text: &str) -> impl Iterator<Item = &str> {
    exact_refs(text)
        .map(str::trim)
        .filter(|s| !s.starts_with('$'))
}

// Resolution uses literal names, including spaces and '$' prefixes. Keep
// protecting the normalized spelling too, as in older catalog policies.
fn credential_refs(text: &str) -> impl Iterator<Item = &str> {
    credential_edges(text).map(|(key, _)| key)
}

fn credential_edges(text: &str) -> impl Iterator<Item = (&str, bool)> {
    crate::vars::VAR_RE
        .captures_iter(text)
        .flat_map(move |cap| {
            let key = cap.get(1).unwrap().as_str();
            let followed = cap.get(0).unwrap().end() < text.len();
            let trimmed = key.trim();
            std::iter::once((key, followed)).chain((key != trimmed).then_some((trimmed, followed)))
        })
}

// A later substitution can form a new {{name}} from an unmatched opening
// delimiter, even from two single braces in adjacent values. The catalog
// never expands credentials. If a protected path can construct a name,
// no variable can be ruled out as a dependency (including future edits).
fn can_build_reference(text: &str) -> bool {
    text.contains('{')
        && crate::vars::VAR_RE
            .split(text)
            .any(|literal| literal.contains("{{") || literal.ends_with('{'))
}

#[derive(Default)]
pub(super) struct VariableRefs {
    names: BTreeSet<String>,
    followed: BTreeSet<String>,
    open_end: bool,
    computed: bool,
}

impl VariableRefs {
    fn add_text(&mut self, text: &str) {
        // A trailing opening brace is inert in a standalone password. It can
        // start a placeholder only if a caller appends another fragment.
        self.open_end |= text.ends_with('{');
        self.computed |= can_build_reference(text.trim_end_matches('{'));
        for (key, followed) in credential_edges(text) {
            self.names.insert(key.to_owned());
            if followed {
                self.followed.insert(key.to_owned());
            }
        }
    }

    // Scan actual templates. Serializing first would escape literal names.
    fn add_template(&mut self, value: &Value) {
        match value {
            Value::String(s) => self.add_text(s),
            Value::Array(values) => {
                for v in values {
                    self.add_template(v);
                }
            }
            Value::Object(map) => {
                for (key, v) in map {
                    self.add_text(key);
                    self.add_template(v);
                }
            }
            _ => {}
        }
    }

    pub(super) fn contains(&self, key: &str) -> bool {
        self.computed || self.names.contains(key) || sensitive(key)
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.computed && !self.open_end && self.names.is_empty()
    }

    fn protects_template(&self, inputs: &Self) -> bool {
        inputs.computed || inputs.open_end || inputs.names.iter().any(|key| self.contains(key))
    }

    fn protects_text(&self, text: &str) -> bool {
        can_build_reference(text) || credential_refs(text).any(|key| self.contains(key))
    }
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

pub fn check_new_request(node: &Value, c: &Collection, cfg: &CatalogPolicy<'_>) -> Result<()> {
    let protected = node
        .to_string()
        .contains("{{")
        .then(|| restricted_vars(c, cfg, VarUse::NewRequest));
    check_fields(node, cfg.extra_redacted_headers, protected.as_ref())
}

fn check_fields(v: &Value, extra: &[String], protected: Option<&VariableRefs>) -> Result<()> {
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
        Value::String(s) if protected.is_some_and(|keys| keys.protects_text(s)) => {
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

pub fn protected_vars(c: &Collection, config: &CatalogPolicy<'_>) -> VariableRefs {
    restricted_vars(c, config, VarUse::ExistingData)
}

/// A new template can reuse an ordinary placeholder like {{base_url}}. Once an
/// authenticated request depends on it, its value stays hidden and locked.
/// Credential dependencies and redacted fields remain private in both cases.
fn restricted_vars(c: &Collection, config: &CatalogPolicy<'_>, usage: VarUse) -> VariableRefs {
    let mut protected = VariableRefs::default();
    let mut ordinary = VariableRefs::default();
    for link in &c.links {
        ordinary.add_text(&link.url);
    }
    protected.add_template(&json!(c.auth));
    walk(&c.items, &mut |it| {
        if let Item::Request(req) = it {
            let v = json!(req.template);
            protected.add_template(&v["auth"]);
            for key in ["headers", "metadata", "query", "body", "body_template"] {
                if check_inputs(&v[key], config.extra_redacted_headers).is_err() {
                    protected.add_template(&v[key]);
                }
            }
            if has_auth(&req.template)
                || usage == VarUse::ExistingData && c.auth != SavedAuthConfig::None
                || !visible(req, config.extra_redacted_headers)
            {
                protected.add_template(&v);
            } else {
                ordinary.add_template(&v);
            }
        }
    });
    if protected.computed {
        return protected;
    }
    for (k, v) in &c.variables {
        if sensitive(k)
            || credential_refs(v).any(sensitive)
            || unsafe_text(v)
            || (v.contains("://") && protected_url(v))
        {
            protected.names.insert(k.clone());
        }
    }
    // Keep the original roots separate from the dependencies discovered below.
    let credential_roots = std::mem::take(&mut protected.names);
    let mut pending = credential_roots
        .union(&ordinary.names)
        .map(|name| {
            (
                name.clone(),
                credential_roots.contains(name),
                protected.followed.contains(name) || ordinary.followed.contains(name),
            )
        })
        .collect::<Vec<_>>();
    // A computed lookup can select a local or environment credential in the
    // middle of a template. Revisit both with a possible suffix, but only
    // when an ordinary field actually reaches a computed lookup.
    let environment_credentials = config
        .env_inputs
        .keys()
        .copied()
        .filter(|key| sensitive(key));
    let mut possible_credentials = credential_roots
        .iter()
        .map(String::as_str)
        .chain(environment_credentials)
        .map(|key| (key.to_owned(), true, true));
    if ordinary.computed {
        pending.extend(&mut possible_credentials);
    }
    let mut visited = BTreeSet::new();
    while let Some((name, private, followed)) = pending.pop() {
        let private = private || sensitive(&name);
        if !visited.insert((name.clone(), private, followed)) {
            continue;
        }
        if private {
            protected.names.insert(name.clone());
        }
        let mut local = VariableRefs::default();
        if let Some(value) = c.variables.get(&name) {
            local.add_text(value);
        }
        for inputs in std::iter::once(&local).chain(config.env_inputs.get(name.as_str())) {
            if inputs.computed || followed && inputs.open_end {
                if private {
                    protected.computed = true;
                    return protected;
                }
                pending.extend(&mut possible_credentials);
            }
            for input in &inputs.names {
                pending.push((
                    input.clone(),
                    private,
                    followed || inputs.followed.contains(input),
                ));
            }
        }
    }
    // A placeholder that expands to a private dependency is private too.
    // Follow only the reverse edges here so unrelated inputs stay reusable.
    if usage == VarUse::NewRequest {
        let keys = &mut protected.names;
        let mut aliases = BTreeMap::<_, Vec<_>>::new();
        for (name, value) in &c.variables {
            if can_build_reference(value) {
                keys.insert(name.clone());
            }
            for input in credential_refs(value) {
                aliases.entry(input).or_default().push(name.as_str());
            }
        }
        for (&name, inputs) in &config.env_inputs {
            if inputs.computed || inputs.open_end {
                keys.insert(name.to_owned());
            }
            for input in &inputs.names {
                aliases.entry(input.as_str()).or_default().push(name);
            }
        }
        // A newly authored request may be the first reference to an alias of
        // an environment credential. Keep those aliases out of new templates.
        keys.extend(
            aliases
                .keys()
                .copied()
                .filter(|key| sensitive(key))
                .map(str::to_owned),
        );
        let mut pending = keys.iter().cloned().collect::<Vec<_>>();
        while let Some(key) = pending.pop() {
            for alias in aliases.remove(key.as_str()).unwrap_or_default() {
                if keys.insert(alias.to_owned()) {
                    pending.push(alias.to_owned());
                }
            }
        }
    }
    protected
}
pub fn check_refs(input: &Value, c: &Collection, cfg: &CatalogPolicy<'_>) -> Result<()> {
    let mut inputs = VariableRefs::default();
    inputs.add_template(input);
    if !inputs.is_empty() && protected_vars(c, cfg).protects_template(&inputs) {
        return Err(Denial::ProtectedReference.at(""));
    }
    Ok(())
}
pub fn validate_var(key: &str, value: &str, protected: &VariableRefs) -> Result<()> {
    if protected.contains(key)
        || protected.protects_text(value)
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
pub fn can_copy(item: &Item, c: &Collection, cfg: &CatalogPolicy<'_>) -> bool {
    let protected = protected_vars(c, cfg);
    let mut ok = true;
    walk(std::slice::from_ref(item), &mut |i| {
        if let Item::Request(r) = i {
            let mut inputs = VariableRefs::default();
            inputs.add_template(&json!(r.template));
            ok &= visible(r, cfg.extra_redacted_headers) && !protected.protects_template(&inputs);
        }
    });
    ok
}
