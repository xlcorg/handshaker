//! Convert a single HTTP request. Incomplete uploads and NTLM requests need
//! explicit review before sending. Skip other unsupported requests as a unit.

use serde_json::Value;

use crate::auth::{BasicAuthConfig, RequestAuth, SavedAuthConfig};
use crate::collections::{HttpImportReview, HttpTemplate, MetadataRow};
use crate::http::url::HttpUrl;
use crate::http::{HttpBody, HttpMethod};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Skip {
    Method,
    Body,
    Auth,
    Invalid,
}

pub(super) fn request(value: &Value, inherited_auth: Option<&Value>) -> Result<HttpTemplate, Skip> {
    let (method, url) = if value.is_string() {
        (HttpMethod::Get, value)
    } else {
        let method = value["method"].as_str().ok_or(Skip::Invalid)?;
        let method = serde_json::from_value(Value::String(method.to_ascii_uppercase()))
            .map_err(|_| Skip::Method)?;
        (method, &value["url"])
    };
    let (params, path, header) = if value["$kind"] == "http-request" {
        (
            &value["queryParams"],
            &value["pathVariables"],
            &value["headers"],
        )
    } else {
        (&url["query"], &url["variable"], &value["header"])
    };
    let mut query = rows(params)?;
    for row in &mut query {
        decode_query_component(&mut row.key)?;
        decode_query_component(&mut row.value)?;
    }
    // Postman allows saving a request before filling in its URL.
    let url_template = if url.is_null() || url.as_str() == Some("") {
        String::new()
    } else {
        parse_url(url, path, !query.is_empty())?
    };
    let mut headers = headers(header)?;
    let data = &value["body"];
    let multipart = data["mode"] == "formdata" && data["disabled"] != true;
    let body = if multipart {
        multipart_fields(&data["formdata"])?
    } else {
        body(data, &mut headers)?
    };
    let auth = effective_auth(value, inherited_auth);
    let ntlm = auth.is_some_and(|a| a["type"] == "ntlm");
    let mut template = HttpTemplate {
        method,
        url_template,
        query,
        headers,
        body,
        auth: RequestAuth::Inherit,
        import_review: (multipart || ntlm).then_some(HttpImportReview { multipart, ntlm }),
    };
    let Some(auth) = auth else {
        return Ok(template);
    };
    // Avoid applying Handshaker collection auth over a materialized helper or explicit noauth.
    template.auth = RequestAuth::Override(SavedAuthConfig::None);
    if ntlm {
        return Ok(template);
    }
    match auth_helper(auth)? {
        AuthHelper::Off => (),
        AuthHelper::Basic(config) => {
            remove_active_header(&mut template.headers, "authorization");
            template.auth = RequestAuth::Override(SavedAuthConfig::Basic(config));
        }
        AuthHelper::Query(row) => {
            remove_query_key(&mut template.url_template, &row.key);
            template.query.retain(|r| !r.enabled || r.key != row.key);
            template.query.push(row);
        }
        AuthHelper::Header(row) => {
            remove_active_header(&mut template.headers, &row.key);
            template.headers.push(row);
        }
    }
    Ok(template)
}

// The auth helper overrides active rows. Preserve disabled alternatives for
// editing and apply the same credential protection to them in the importer.
pub(super) fn remove_active_header(rows: &mut Vec<MetadataRow>, name: &str) {
    rows.retain(|r| !r.enabled || !r.key.eq_ignore_ascii_case(name));
}

// Postman rows can contain URL escapes. Handshaker encodes rows at send time.
// Decode once, preserving literal '+' and never activating encoded templates.
fn decode_query_component(value: &mut String) -> Result<(), Skip> {
    let decoded = percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .map_err(|_| Skip::Invalid)?;
    if let std::borrow::Cow::Owned(decoded) = decoded {
        let vars = &crate::vars::VAR_RE;
        if vars
            .find_iter(value)
            .map(|m| m.as_str())
            .ne(vars.find_iter(&decoded).map(|m| m.as_str()))
        {
            return Err(Skip::Invalid);
        }
        *value = decoded;
    }
    Ok(())
}

// Keep text values editable, and file field names as disabled empty rows.
// Never read, persist or use a file path supplied by an export.
fn multipart_fields(data: &Value) -> Result<HttpBody, Skip> {
    let fields = data
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or(Skip::Body)?
        .iter()
        .map(|field| {
            let key = field["key"].as_str().ok_or(Skip::Body)?;
            match field["type"].as_str() {
                Some("file") => Ok(MetadataRow {
                    key: key.to_owned(),
                    value: String::new(),
                    enabled: false,
                }),
                Some("text") | None => row(key, field),
                _ => Err(Skip::Body),
            }
        })
        .collect::<Result<_, _>>()?;
    Ok(HttpBody::Form { fields })
}

// Shorthand URLs can already include the helper's key in the raw query.
fn remove_query_key(url: &mut String, key: &str) {
    let Some((base, query)) = url.split_once('?') else {
        return;
    };
    let params = query
        .split('&')
        .filter(|p| p.split('=').next() != Some(key))
        .collect::<Vec<_>>();
    *url = if params.is_empty() {
        base.to_owned()
    } else {
        format!("{base}?{}", params.join("&"))
    };
}

fn row(key: &str, data: &Value) -> Result<MetadataRow, Skip> {
    let field = if data.is_object() {
        &data["value"]
    } else {
        data
    };
    let value = match field {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v @ (Value::Bool(_) | Value::Number(_)) => v.to_string(),
        _ => return Err(Skip::Invalid),
    };
    let enabled = match data.get("disabled") {
        None => true,
        Some(disabled) => !disabled.as_bool().ok_or(Skip::Invalid)?,
    };
    Ok(MetadataRow {
        key: key.into(),
        value,
        enabled,
    })
}

/// Native Git YAML accepts a mapping shorthand in addition to the ordered row list.
pub(super) fn rows(value: &Value) -> Result<Vec<MetadataRow>, Skip> {
    match value {
        Value::Null => Ok(vec![]),
        Value::Array(list) => list
            .iter()
            .map(|v| row(v["key"].as_str().ok_or(Skip::Invalid)?, v))
            .collect(),
        Value::Object(map) => map.iter().map(|(key, v)| row(key, v)).collect(),
        _ => Err(Skip::Invalid),
    }
}

fn headers(value: &Value) -> Result<Vec<MetadataRow>, Skip> {
    let Some(text) = value.as_str() else {
        return rows(value);
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let (key, value) = line.split_once(':').ok_or(Skip::Invalid)?;
            Ok(MetadataRow {
                key: key.trim().into(),
                value: value.trim().into(),
                enabled: true,
            })
        })
        .collect()
}

fn components(value: &Value, separator: &str) -> Result<String, Skip> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Array(parts) => {
            let parts = parts
                .iter()
                .map(|part| {
                    part.as_str()
                        .or_else(|| part["value"].as_str())
                        .ok_or(Skip::Invalid)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(parts.join(separator))
        }
        _ => Err(Skip::Invalid),
    }
}

fn structured_url(url: &Value) -> Result<String, Skip> {
    let host = components(&url["host"], ".")?;
    if host.trim().is_empty() {
        return Err(Skip::Invalid);
    }
    let mut text = match url["protocol"].as_str() {
        Some(protocol) if !protocol.is_empty() => format!("{protocol}://{host}"),
        _ => host,
    };
    if let Some(port) = url["port"].as_str().filter(|s| !s.is_empty()) {
        text.push(':');
        text.push_str(port);
    }
    if let Some(path) = url.get("path") {
        let path = components(path, "/")?;
        if !path.is_empty() {
            text.push('/');
            text.push_str(path.trim_start_matches('/'));
        }
    }
    Ok(text)
}

fn parse_url(url: &Value, path_vars: &Value, has_query_rows: bool) -> Result<String, Skip> {
    let mut raw = match url.as_str().or_else(|| url["raw"].as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_owned(),
        _ => structured_url(url)?,
    };
    // Postman includes the active rows in raw as well. Handshaker appends
    // enabled rows to the template at send time, so keep exactly one copy.
    if has_query_rows {
        if let Some(i) = raw.find('?') {
            raw.truncate(i);
        }
    }
    let vars = rows(path_vars)?;
    if !vars.is_empty() {
        let end = raw.find(['?', '#']).unwrap_or(raw.len());
        let path = raw[..end]
            .split('/')
            .map(|segment| {
                let Some(name) = segment.strip_prefix(':') else {
                    return segment;
                };
                vars.iter()
                    .find(|var| var.key == name && var.enabled)
                    .map(|var| var.value.as_str())
                    .unwrap_or(segment)
            })
            .collect::<Vec<_>>()
            .join("/");
        raw.replace_range(..end, &path);
    }
    if !raw.contains("{{") && HttpUrl::parse(&raw).is_err() {
        return Err(Skip::Invalid);
    }
    Ok(raw)
}

fn body(body: &Value, headers: &mut Vec<MetadataRow>) -> Result<HttpBody, Skip> {
    if body.is_null() || body["disabled"] == true || body.as_object().is_some_and(|o| o.is_empty())
    {
        return Ok(HttpBody::None);
    }
    let (kind, content) = match body["mode"].as_str() {
        Some("raw") => (
            body["options"]["raw"]["language"]
                .as_str()
                .unwrap_or("text"),
            &body["raw"],
        ),
        Some("urlencoded") => ("urlencoded", &body["urlencoded"]),
        Some(_) => return Err(Skip::Body),
        None => (body["type"].as_str().ok_or(Skip::Body)?, &body["content"]),
    };
    if kind == "none" {
        return Ok(HttpBody::None);
    }
    if kind == "urlencoded" && !content.is_null() {
        return Ok(HttpBody::Form {
            fields: rows(content)?,
        });
    }
    let text = content.as_str().ok_or(Skip::Body)?.to_owned();
    let mime = headers
        .iter()
        .find(|r| r.enabled && r.key.eq_ignore_ascii_case("content-type"))
        .map(|r| {
            r.value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        });
    if kind == "json"
        || mime
            .as_ref()
            .is_some_and(|s| s == "application/json" || s.ends_with("+json"))
    {
        return Ok(HttpBody::Json { text });
    }
    let content_type = match kind {
        "text" => return Ok(HttpBody::Text { text }),
        "xml" => "application/xml",
        "html" => "text/html",
        "javascript" => "application/javascript",
        _ => return Err(Skip::Body),
    };
    if mime.is_none() {
        headers.push(MetadataRow {
            key: "Content-Type".into(),
            value: content_type.into(),
            enabled: true,
        });
    }
    Ok(HttpBody::Text { text })
}

pub(super) fn effective_auth<'a>(
    value: &'a Value,
    inherited_auth: Option<&'a Value>,
) -> Option<&'a Value> {
    value
        .get("auth")
        .into_iter()
        .chain(inherited_auth)
        .find(|a| !a.is_null() && a["type"] != "inherit")
}

pub(super) enum AuthHelper {
    Off,
    Basic(BasicAuthConfig),
    Header(MetadataRow),
    Query(MetadataRow),
}

/// Basic must resolve both templates before encoding. Other supported helpers
/// can be represented directly by a header or query template.
pub(super) fn auth_helper(auth: &Value) -> Result<AuthHelper, Skip> {
    let kind = auth["type"].as_str().ok_or(Skip::Auth)?;
    // v2.0 stores fields in an object, v2.1 in a list and v3 under credentials.
    let fields = rows(auth.get("credentials").unwrap_or(&auth[kind])).map_err(|_| Skip::Auth)?;
    let field = |key: &str| {
        fields
            .iter()
            .find(|f| f.enabled && f.key == key)
            .map(|f| f.value.as_str())
    };
    let required = |key| field(key).filter(|v| !v.is_empty()).ok_or(Skip::Auth);
    let (key, value, query) = match kind {
        "noauth" => return Ok(AuthHelper::Off),
        "basic" => {
            let username = field("username").ok_or(Skip::Auth)?;
            let password = field("password").ok_or(Skip::Auth)?;
            if (username.is_empty() && password.is_empty())
                || (username.contains(':') && !username.contains("{{"))
            {
                return Err(Skip::Auth);
            }
            return Ok(AuthHelper::Basic(BasicAuthConfig {
                username: username.into(),
                password: password.into(),
                environments: vec![],
            }));
        }
        "bearer" => (
            "Authorization",
            format!("Bearer {}", required("token")?),
            false,
        ),
        "apikey" => {
            let query = match field("in") {
                None | Some("header") => false,
                Some("query") => true,
                _ => return Err(Skip::Auth),
            };
            (required("key")?, required("value")?.to_owned(), query)
        }
        _ => return Err(Skip::Auth),
    };
    let row = MetadataRow {
        key: key.into(),
        value,
        enabled: true,
    };
    if !query && http::HeaderName::from_bytes(key.as_bytes()).is_err() {
        return Err(Skip::Auth);
    }
    Ok(if query {
        AuthHelper::Query(row)
    } else {
        AuthHelper::Header(row)
    })
}

#[cfg(test)]
mod tests;
