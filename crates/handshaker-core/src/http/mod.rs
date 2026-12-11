//! Plain HTTP requests: the value types a template, a transport, and a history record
//! share. The spine that sends them is `Sender::send_http` (`crate::send`); this module
//! owns the pure rules (URL, body) and the network seam.

pub mod body;
pub mod request;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod transport;
pub mod url;

use serde::{Deserialize, Serialize};

use crate::collections::MetadataRow;

pub use request::OutboundHttpRequest;
pub use transport::{HttpTransport, ReqwestTransport};
pub use url::UrlProblem;

/// The method set the product offers. Closed on purpose: no free-text method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

impl HttpMethod {
    pub(crate) fn as_reqwest(self) -> reqwest::Method {
        match self {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
            HttpMethod::Put => reqwest::Method::PUT,
            HttpMethod::Patch => reqwest::Method::PATCH,
            HttpMethod::Delete => reqwest::Method::DELETE,
            HttpMethod::Head => reqwest::Method::HEAD,
            HttpMethod::Options => reqwest::Method::OPTIONS,
        }
    }
}

/// The authored body. The stored mode is exactly what is sent: switching modes keeps only
/// the active variant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HttpBody {
    #[default]
    None,
    /// Sent byte-for-byte after resolve and built-ins. Not validated as JSON: the server
    /// is the judge.
    Json {
        text: String,
    },
    Text {
        text: String,
    },
    /// `application/x-www-form-urlencoded`.
    Form {
        fields: Vec<MetadataRow>,
    },
}

/// One response, as shown live and as recorded. `status >= 400` is still a value: only a
/// failure with no HTTP response becomes a `CoreError`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    /// Canonical reason phrase for `status`, empty when unknown.
    pub reason: String,
    /// Grouped by name in first-arrival order, duplicates kept (`set-cookie`). Non-UTF-8
    /// values are lossy-decoded.
    pub headers: Vec<HeaderRow>,
    pub body: ResponseBody,
    /// Body bytes read off the wire. For `TooLarge`, the count at which reading stopped.
    /// For a kept prefix, the bytes retained after the UTF-8 trim.
    pub size_bytes: u64,
    /// From dispatch to the last body byte. Excludes resolve and token fetch.
    pub elapsed_ms: u64,
    /// Set when [`OnExceed::KeepPrefix`] retained a prefix of a larger body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncation: Option<Truncation>,
    /// `true` when `response.url().scheme()` was `https` for the response that
    /// was read. Omitted from history JSON when false so older files stay unchanged;
    /// a missing flag there means the connection method was not recorded.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tls_used: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// How much of an over-cap body was kept. `total_bytes` is `response.content_length()`
/// and is `None` when the length is chunked or otherwise unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Truncation {
    pub kept_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// What to do once `HttpCallOptions::max_body_bytes` is exceeded while streaming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnExceed {
    /// Stop and record [`ResponseBody::TooLarge`]. The GUI default.
    #[default]
    Reject,
    /// Keep at most `max_body_bytes`, trimmed to a UTF-8 boundary for text.
    KeepPrefix,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderRow {
    pub name: String,
    pub value: String,
}

/// What the body pane can show. Core classifies and pretty-prints once, so live and
/// recorded responses render identically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseBody {
    /// No bytes (HEAD, 204, 304, or an empty 200).
    Empty,
    /// Valid JSON, re-indented by `body::reindent_json_lexemes`.
    Json { text: String },
    /// UTF-8 text that is not JSON.
    Text { text: String },
    /// Not UTF-8. Only the size is shown.
    Binary,
    /// Reading stopped at the call's `max_body_bytes`.
    TooLarge { limit_bytes: u64 },
    /// Kept live, dropped from the history record to fit the inline budget.
    Omitted,
}

#[derive(Debug, Clone, Copy)]
pub struct HttpCallOptions {
    /// `usize::MAX` = unlimited.
    pub max_body_bytes: usize,
    /// [`OnExceed::Reject`] for the GUI. [`OnExceed::KeepPrefix`] for an agent call.
    pub on_exceed: OnExceed,
}
