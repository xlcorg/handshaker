use crate::agent_wire::{AppliedOverrides, BodyOverride, QueryRow};
use crate::collections::{GrpcTemplate, HttpTemplate, MetadataRow};
use crate::http::HttpBody;
use crate::send::SendOverrides;

use super::{CallRecord, RecordedCall};

impl CallRecord {
    /// Store the exact edits while leaving untouched fields in template form.
    /// Resolved variables and generated values never enter the saved request.
    pub fn with_overrides(mut self, overrides: SendOverrides) -> Self {
        let fields = AppliedOverrides {
            body: overrides.body.is_some(),
            query: overrides.query.is_some(),
        };
        match &mut self.call {
            RecordedCall::Grpc { request, .. } => {
                if let Some(BodyOverride::Json { text }) = overrides.body {
                    request.body_template = text;
                }
            }
            RecordedCall::Http { request, .. } => {
                if let Some(body) = overrides.body {
                    request.body = match body {
                        BodyOverride::Json { text } => HttpBody::Json { text },
                        BodyOverride::Text { text } => HttpBody::Text { text },
                        BodyOverride::Form { fields } => HttpBody::Form {
                            fields: rows(fields),
                        },
                        BodyOverride::None {} => HttpBody::None,
                    };
                }
                if let Some(query) = overrides.query {
                    request.query = rows(query);
                }
            }
        }
        self.literals = (fields.body || fields.query).then_some(fields);
        self
    }
}

fn rows(fields: Vec<QueryRow>) -> Vec<MetadataRow> {
    fields
        .into_iter()
        .map(|row| MetadataRow {
            key: row.key,
            value: row.value,
            enabled: true,
        })
        .collect()
}

fn pairs(rows: &[MetadataRow]) -> Vec<QueryRow> {
    rows.iter()
        .filter(|row| row.enabled)
        .map(|row| QueryRow {
            key: row.key.clone(),
            value: row.value.clone(),
        })
        .collect()
}

impl AppliedOverrides {
    pub fn replay_http(self, request: &HttpTemplate) -> SendOverrides {
        SendOverrides {
            body: self.body.then(|| match &request.body {
                HttpBody::Json { text } => BodyOverride::Json { text: text.clone() },
                HttpBody::Text { text } => BodyOverride::Text { text: text.clone() },
                HttpBody::Form { fields } => BodyOverride::Form {
                    fields: pairs(fields),
                },
                HttpBody::None => BodyOverride::None {},
            }),
            query: self.query.then(|| pairs(&request.query)),
        }
    }

    pub fn replay_grpc(self, request: &GrpcTemplate) -> SendOverrides {
        SendOverrides {
            body: self.body.then(|| BodyOverride::Json {
                text: request.body_template.clone(),
            }),
            query: None,
        }
    }
}
