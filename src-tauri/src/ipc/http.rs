//! Plain HTTP DTOs.

use handshaker_core::auth::RequestAuth;
use handshaker_core::collections::{HttpImportReview, HttpTemplate};
use handshaker_core::http::{
    HeaderRow, HttpBody, HttpMethod, HttpResponse, ResponseBody, Truncation, UrlProblem,
};
use handshaker_core::send::HttpSendReport;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::ipc::collection::{MetadataRowIpc, SavedAuthConfigIpc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethodIpc {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

impl HttpMethodIpc {
    pub fn from_core(m: HttpMethod) -> Self {
        match m {
            HttpMethod::Get => HttpMethodIpc::Get,
            HttpMethod::Post => HttpMethodIpc::Post,
            HttpMethod::Put => HttpMethodIpc::Put,
            HttpMethod::Patch => HttpMethodIpc::Patch,
            HttpMethod::Delete => HttpMethodIpc::Delete,
            HttpMethod::Head => HttpMethodIpc::Head,
            HttpMethod::Options => HttpMethodIpc::Options,
        }
    }

    pub fn into_core(self) -> HttpMethod {
        match self {
            HttpMethodIpc::Get => HttpMethod::Get,
            HttpMethodIpc::Post => HttpMethod::Post,
            HttpMethodIpc::Put => HttpMethod::Put,
            HttpMethodIpc::Patch => HttpMethod::Patch,
            HttpMethodIpc::Delete => HttpMethod::Delete,
            HttpMethodIpc::Head => HttpMethod::Head,
            HttpMethodIpc::Options => HttpMethod::Options,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HttpBodyIpc {
    None,
    Json { text: String },
    Text { text: String },
    Form { fields: Vec<MetadataRowIpc> },
}

impl HttpBodyIpc {
    pub fn from_core(b: HttpBody) -> Self {
        match b {
            HttpBody::None => HttpBodyIpc::None,
            HttpBody::Json { text } => HttpBodyIpc::Json { text },
            HttpBody::Text { text } => HttpBodyIpc::Text { text },
            HttpBody::Form { fields } => HttpBodyIpc::Form {
                fields: fields.into_iter().map(MetadataRowIpc::from_core).collect(),
            },
        }
    }

    pub fn into_core(self) -> HttpBody {
        match self {
            HttpBodyIpc::None => HttpBody::None,
            HttpBodyIpc::Json { text } => HttpBody::Json { text },
            HttpBodyIpc::Text { text } => HttpBody::Text { text },
            HttpBodyIpc::Form { fields } => HttpBody::Form {
                fields: fields.into_iter().map(MetadataRowIpc::into_core).collect(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RequestAuthIpc {
    Inherit,
    Override { config: SavedAuthConfigIpc },
}

impl RequestAuthIpc {
    pub fn from_core(auth: RequestAuth) -> Self {
        match auth {
            RequestAuth::Inherit => Self::Inherit,
            RequestAuth::Override(config) => Self::Override {
                config: SavedAuthConfigIpc::from_core(config),
            },
        }
    }

    pub fn into_core(self) -> RequestAuth {
        match self {
            Self::Inherit => RequestAuth::Inherit,
            Self::Override { config } => RequestAuth::Override(config.into_core()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HttpImportReviewIpc {
    pub multipart: bool,
    pub ntlm: bool,
}

/// The HTTP request as authored: `{{var}}` intact, disabled and keyless rows included.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct HttpTemplateIpc {
    pub method: HttpMethodIpc,
    pub url_template: String,
    pub query: Vec<MetadataRowIpc>,
    pub headers: Vec<MetadataRowIpc>,
    pub body: HttpBodyIpc,
    pub auth: RequestAuthIpc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = HttpImportReviewIpc)]
    pub import_review: Option<HttpImportReviewIpc>,
}

impl HttpTemplateIpc {
    pub fn from_core(t: HttpTemplate) -> Self {
        Self {
            method: HttpMethodIpc::from_core(t.method),
            url_template: t.url_template,
            query: t.query.into_iter().map(MetadataRowIpc::from_core).collect(),
            headers: t
                .headers
                .into_iter()
                .map(MetadataRowIpc::from_core)
                .collect(),
            body: HttpBodyIpc::from_core(t.body),
            auth: RequestAuthIpc::from_core(t.auth),
            import_review: t.import_review.map(|r| HttpImportReviewIpc {
                multipart: r.multipart,
                ntlm: r.ntlm,
            }),
        }
    }

    pub fn into_core(self) -> HttpTemplate {
        HttpTemplate {
            method: self.method.into_core(),
            url_template: self.url_template,
            query: self
                .query
                .into_iter()
                .map(MetadataRowIpc::into_core)
                .collect(),
            headers: self
                .headers
                .into_iter()
                .map(MetadataRowIpc::into_core)
                .collect(),
            body: self.body.into_core(),
            auth: self.auth.into_core(),
            import_review: self.import_review.map(|r| HttpImportReview {
                multipart: r.multipart,
                ntlm: r.ntlm,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct HeaderRowIpc {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseBodyIpc {
    Empty,
    Json { text: String },
    Text { text: String },
    Binary,
    TooLarge { limit_bytes: u32 },
    Omitted,
}

impl ResponseBodyIpc {
    pub fn from_core(b: ResponseBody) -> Self {
        match b {
            ResponseBody::Empty => ResponseBodyIpc::Empty,
            ResponseBody::Json { text } => ResponseBodyIpc::Json { text },
            ResponseBody::Text { text } => ResponseBodyIpc::Text { text },
            ResponseBody::Binary => ResponseBodyIpc::Binary,
            ResponseBody::TooLarge { limit_bytes } => ResponseBodyIpc::TooLarge {
                limit_bytes: saturate_u32(limit_bytes),
            },
            ResponseBody::Omitted => ResponseBodyIpc::Omitted,
        }
    }

    pub fn into_core(self) -> ResponseBody {
        match self {
            ResponseBodyIpc::Empty => ResponseBody::Empty,
            ResponseBodyIpc::Json { text } => ResponseBody::Json { text },
            ResponseBodyIpc::Text { text } => ResponseBody::Text { text },
            ResponseBodyIpc::Binary => ResponseBody::Binary,
            ResponseBodyIpc::TooLarge { limit_bytes } => ResponseBody::TooLarge {
                limit_bytes: u64::from(limit_bytes),
            },
            ResponseBodyIpc::Omitted => ResponseBody::Omitted,
        }
    }
}

/// Sizes and times saturate at `u32::MAX`: specta forbids u64 at the IPC boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TruncationIpc {
    pub kept_bytes: u32,
    pub total_bytes: Option<u32>,
}

/// Sizes and times saturate at `u32::MAX`: specta forbids u64 at the IPC boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct HttpResponseIpc {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<HeaderRowIpc>,
    pub body: ResponseBodyIpc,
    pub size_bytes: u32,
    pub elapsed_ms: u32,
    /// Absent on a record written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncation: Option<TruncationIpc>,
    /// `Some(false)` is HTTP, `Some(true)` is HTTPS, `None` is legacy unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_used: Option<bool>,
}

impl HttpResponseIpc {
    pub fn from_core(r: HttpResponse) -> Self {
        Self {
            status: r.status,
            reason: r.reason,
            headers: r
                .headers
                .into_iter()
                .map(|HeaderRow { name, value }| HeaderRowIpc { name, value })
                .collect(),
            body: ResponseBodyIpc::from_core(r.body),
            size_bytes: saturate_u32(r.size_bytes),
            elapsed_ms: saturate_u32(r.elapsed_ms),
            truncation: r.truncation.map(|t| TruncationIpc {
                kept_bytes: saturate_u32(t.kept_bytes),
                total_bytes: t.total_bytes.map(saturate_u32),
            }),
            tls_used: r.tls_used,
        }
    }

    pub fn into_core(self) -> HttpResponse {
        HttpResponse {
            status: self.status,
            reason: self.reason,
            headers: self
                .headers
                .into_iter()
                .map(|HeaderRowIpc { name, value }| HeaderRow { name, value })
                .collect(),
            body: self.body.into_core(),
            size_bytes: u64::from(self.size_bytes),
            elapsed_ms: u64::from(self.elapsed_ms),
            truncation: self.truncation.map(|t| Truncation {
                kept_bytes: u64::from(t.kept_bytes),
                total_bytes: t.total_bytes.map(u64::from),
            }),
            tls_used: self.tls_used,
        }
    }
}

/// `auth_used` is the picked config in template form, `{ kind: "none" }` when
/// unauthenticated, as in `SendReportIpc`.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct HttpSendReportIpc {
    pub response: HttpResponseIpc,
    pub auth_used: SavedAuthConfigIpc,
}

impl HttpSendReportIpc {
    pub fn from_core(r: HttpSendReport) -> Self {
        let picked = r
            .auth_used
            .unwrap_or(handshaker_core::auth::SavedAuthConfig::None);
        Self {
            response: HttpResponseIpc::from_core(r.response),
            auth_used: SavedAuthConfigIpc::from_core(picked),
        }
    }
}

fn saturate_u32(v: u64) -> u32 {
    v.min(u64::from(u32::MAX)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_review_survives_storage_and_ipc_and_is_absent_for_legacy_requests() {
        let legacy = serde_json::json!({
            "method":"POST", "url_template":"https://example.test", "query":[], "headers":[],
            "body":{"kind":"none"}, "auth":{"kind":"inherit"}
        });
        let mut template: HttpTemplateIpc = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(&template).unwrap(), legacy);
        assert!(template.clone().into_core().import_review.is_none());

        let review = HttpImportReviewIpc {
            multipart: true,
            ntlm: false,
        };
        template.import_review = Some(review);
        let core = template.into_core();
        assert_eq!(
            core.import_review,
            Some(HttpImportReview {
                multipart: true,
                ntlm: false
            })
        );
        let stored = serde_json::to_value(core).unwrap();
        let back = HttpTemplateIpc::from_core(serde_json::from_value(stored).unwrap());
        assert_eq!(back.import_review, Some(review));
        let wire = serde_json::to_value(back).unwrap();
        assert_eq!(
            wire["import_review"],
            serde_json::json!({"multipart":true,"ntlm":false})
        );
    }

    #[test]
    fn file_none_is_inherit_and_file_off_is_an_override() {
        let inherit = RequestAuthIpc::Inherit;
        let core = inherit.clone().into_core();
        assert_eq!(
            serde_json::to_value(&core).unwrap(),
            serde_json::json!({ "kind": "none" })
        );
        assert_eq!(RequestAuthIpc::from_core(core), inherit);

        let off = RequestAuthIpc::Override {
            config: SavedAuthConfigIpc::None,
        };
        let core = off.clone().into_core();
        assert_eq!(
            serde_json::to_value(&core).unwrap(),
            serde_json::json!({ "kind": "off" })
        );
        assert_eq!(RequestAuthIpc::from_core(core), off);
    }

    #[test]
    fn tls_and_truncation_round_trip_through_ipc() {
        let samples = [
            (None, None),
            (Some(false), None),
            (
                Some(true),
                Some(Truncation {
                    kept_bytes: 4,
                    total_bytes: Some(9),
                }),
            ),
            (
                Some(false),
                Some(Truncation {
                    kept_bytes: 8,
                    total_bytes: None,
                }),
            ),
        ];
        for (tls_used, truncation) in samples {
            let core = HttpResponse {
                status: 200,
                reason: "OK".into(),
                headers: vec![],
                body: ResponseBody::Empty,
                size_bytes: 0,
                elapsed_ms: 1,
                truncation,
                tls_used,
            };
            let ipc = HttpResponseIpc::from_core(core.clone());
            assert_eq!(ipc.tls_used, tls_used);
            let back = ipc.clone().into_core();
            assert_eq!(back.tls_used, tls_used);
            assert_eq!(back.truncation, truncation);
            let json = serde_json::to_value(&ipc).unwrap();
            match tls_used {
                None => assert!(json.get("tls_used").is_none()),
                Some(flag) => assert_eq!(json["tls_used"], flag),
            }
            match truncation {
                None => assert!(json.get("truncation").is_none()),
                Some(cut) => {
                    assert_eq!(json["truncation"]["kept_bytes"], cut.kept_bytes);
                    assert_eq!(
                        json["truncation"]["total_bytes"],
                        serde_json::json!(cut.total_bytes)
                    );
                }
            }
        }
    }
}

/// Why a resolved URL cannot be sent. Never carries the URL: it can hold secrets.
#[derive(Debug, Clone, Serialize, Type, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UrlProblemIpc {
    MissingScheme,
    UnsupportedScheme { scheme: String },
    Malformed { reason: String },
}

impl UrlProblemIpc {
    pub fn from_core(p: UrlProblem) -> Self {
        match p {
            UrlProblem::MissingScheme => UrlProblemIpc::MissingScheme,
            UrlProblem::UnsupportedScheme { scheme } => UrlProblemIpc::UnsupportedScheme { scheme },
            UrlProblem::Malformed { reason } => UrlProblemIpc::Malformed { reason },
        }
    }
}
