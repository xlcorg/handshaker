//! Literal override behavior of `Sender::send` and `Sender::send_http`.

use std::sync::Arc;

use crate::agent_wire::{BodyOverride, QueryRow};
use crate::auth::RequestAuth;
use crate::collections::{HttpImportReview, HttpTemplate, MetadataRow};
use crate::env::Environment;
use crate::error::CoreError;
use crate::grpc::testing::FakeTransport;
use crate::http::testing::{status_response, FakeHttpTransport};
use crate::http::{HttpBody, HttpCallOptions, HttpMethod, OnExceed};
use crate::send::tests::{
    env_with_sec, fixture_request, no_http, seeded_cache, static_tokens, NoBuiltins, SeqGuids,
};
use crate::send::{SendOverrides, Sender};

fn row(key: &str, value: &str) -> MetadataRow {
    MetadataRow {
        key: key.into(),
        value: value.into(),
        enabled: true,
    }
}

fn named_env() -> Environment {
    let mut env = env_with_sec();
    env.variables.insert("name".into(), "Ada".into());
    env
}

fn template(body: HttpBody, query: Vec<MetadataRow>) -> HttpTemplate {
    HttpTemplate {
        method: HttpMethod::Post,
        url_template: "http://api.test/items".into(),
        query,
        headers: vec![],
        body,
        auth: RequestAuth::Inherit,
        import_review: None,
    }
}

fn opts() -> HttpCallOptions {
    HttpCallOptions {
        max_body_bytes: usize::MAX,
        on_exceed: OnExceed::Reject,
    }
}

fn http_sender(
    transport: Arc<FakeHttpTransport>,
    builtins: Arc<dyn crate::vars::builtins::BuiltinGenerator + Send + Sync>,
) -> Sender {
    Sender::new(
        Arc::new(crate::grpc::testing::FakeTransport::default()),
        transport,
        static_tokens("t"),
        seeded_cache(false),
        builtins,
    )
}

fn overrides(body: Option<BodyOverride>, query: Option<Vec<QueryRow>>) -> SendOverrides {
    SendOverrides { body, query }
}

#[tokio::test]
async fn pending_import_review_blocks_even_overrides_before_expansion_or_transport() {
    let mut saved = template(HttpBody::None, vec![]);
    saved.url_template = "https://api.test/{{$guid}}".into();
    let http = FakeHttpTransport::replying([Ok(status_response(200))]);
    let sender = http_sender(http.clone(), SeqGuids::new());
    let replacement = overrides(
        Some(BodyOverride::Text {
            text: "edited".into(),
        }),
        Some(vec![]),
    );
    let malformed = overrides(
        Some(BodyOverride::Json {
            text: "invalid".into(),
        }),
        None,
    );
    for (multipart, ntlm) in [(true, false), (false, true), (true, true), (false, false)] {
        saved.import_review = Some(HttpImportReview { multipart, ntlm });
        for changes in [&SendOverrides::default(), &replacement, &malformed] {
            let err = sender
                .send_http(&saved, None, None, opts(), changes)
                .await
                .unwrap_err();
            assert!(
                matches!(err, CoreError::InvalidTarget(message) if message == "Review the imported HTTP request before sending it.")
            );
        }
    }
    assert!(http.sent().is_empty());
    saved.import_review = None;
    sender
        .send_http(&saved, None, None, opts(), &replacement)
        .await
        .unwrap();
    assert_eq!(http.sent()[0].url, "https://api.test/G0");
}

#[tokio::test]
async fn saved_name_resolves_and_the_same_token_in_an_override_stays_literal() {
    let env = named_env();
    let mut saved = template(
        HttpBody::Json {
            text: r#"{"id":"{{name}}"}"#.into(),
        },
        vec![],
    );
    saved.headers = vec![row("x-who", "{{name}}")];
    let http = FakeHttpTransport::replying([Ok(status_response(200)), Ok(status_response(200))]);
    let sender = http_sender(http.clone(), SeqGuids::new());

    sender
        .send_http(&saved, None, Some(&env), opts(), &SendOverrides::default())
        .await
        .unwrap();
    sender
        .send_http(
            &saved,
            None,
            Some(&env),
            opts(),
            &overrides(
                Some(BodyOverride::Json {
                    text: r#"{"id":"{{name}}-{{$guid}}"}"#.into(),
                }),
                None,
            ),
        )
        .await
        .unwrap();

    let sent = http.sent();
    assert_eq!(sent[0].body.as_deref(), Some(br#"{"id":"Ada"}"#.as_slice()));
    assert_eq!(sent[0].header("x-who"), Some("Ada"));
    assert_eq!(
        sent[1].body.as_deref(),
        Some(br#"{"id":"{{name}}-{{$guid}}"}"#.as_slice())
    );
    assert_eq!(sent[1].header("x-who"), Some("Ada"));
}

#[tokio::test]
async fn grpc_override_keeps_name_and_guid_literal_while_metadata_still_expands() {
    let mut request = fixture_request(false);
    request.body_template = r#"{"id":"{{name}}"}"#.into();
    request.metadata = vec![row("x-trace", "{{$guid}}")];
    let env = named_env();
    let transport = FakeTransport::with_outcome(Ok(crate::send::tests::ok_outcome()));
    let sender = Sender::new(
        transport.clone(),
        no_http(),
        static_tokens("t"),
        seeded_cache(false),
        SeqGuids::new(),
    );

    sender
        .send(
            &request,
            None,
            Some(&env),
            grpc_opts(),
            &SendOverrides::default(),
        )
        .await
        .unwrap();
    let resolved = transport.last_request.lock().await.clone().unwrap();
    assert_eq!(
        resolved.get_field_by_name("id").unwrap().as_str(),
        Some("Ada")
    );

    *transport.outcome.lock().await = Some(Ok(crate::send::tests::ok_outcome()));
    sender
        .send(
            &request,
            None,
            Some(&env),
            grpc_opts(),
            &overrides(
                Some(BodyOverride::Json {
                    text: r#"{"id":"{{name}}-{{$guid}}"}"#.into(),
                }),
                None,
            ),
        )
        .await
        .unwrap();
    let literal = transport.last_request.lock().await.clone().unwrap();
    assert_eq!(
        literal.get_field_by_name("id").unwrap().as_str(),
        Some("{{name}}-{{$guid}}")
    );
    let meta = transport.last_metadata.lock().await.clone().unwrap();
    assert_eq!(meta.get("x-trace").map(String::as_str), Some("G1"));
}

#[tokio::test]
async fn missing_in_a_replaced_body_or_query_does_not_block_the_send() {
    let saved = template(
        HttpBody::Text {
            text: "hello {{missing}}".into(),
        },
        vec![row("page", "{{missing}}")],
    );
    let http = FakeHttpTransport::replying([Ok(status_response(204))]);
    http_sender(http.clone(), Arc::new(NoBuiltins))
        .send_http(
            &saved,
            None,
            None,
            opts(),
            &overrides(
                Some(BodyOverride::Text {
                    text: "literal".into(),
                }),
                Some(vec![]),
            ),
        )
        .await
        .unwrap();

    let sent = http.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].url, "http://api.test/items");
    assert_eq!(sent[0].body.as_deref(), Some(b"literal".as_slice()));
}

#[tokio::test]
async fn query_override_replaces_the_saved_rows_and_keeps_literals() {
    let saved = template(
        HttpBody::None,
        vec![row("page", "{{name}}"), row("q", "old")],
    );
    let http = FakeHttpTransport::replying([Ok(status_response(200))]);
    http_sender(http.clone(), SeqGuids::new())
        .send_http(
            &saved,
            None,
            Some(&named_env()),
            opts(),
            &overrides(
                None,
                Some(vec![
                    QueryRow {
                        key: "{{name}}".into(),
                        value: "{{$guid}}".into(),
                    },
                    QueryRow {
                        key: "q".into(),
                        value: "2".into(),
                    },
                ]),
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        http.sent()[0].url,
        "http://api.test/items?%7B%7Bname%7D%7D=%7B%7B%24guid%7D%7D&q=2"
    );
}

#[tokio::test]
async fn body_override_matrix_keeps_form_and_rejects_a_kind_mismatch() {
    let form = template(
        HttpBody::Form {
            fields: vec![row("saved", "{{missing}}")],
        },
        vec![],
    );
    let http = FakeHttpTransport::replying([Ok(status_response(200))]);
    let sender = http_sender(http.clone(), Arc::new(NoBuiltins));
    sender
        .send_http(
            &form,
            None,
            None,
            opts(),
            &overrides(
                Some(BodyOverride::Form {
                    fields: vec![QueryRow {
                        key: "{{name}}".into(),
                        value: "1".into(),
                    }],
                }),
                None,
            ),
        )
        .await
        .unwrap();
    let sent = &http.sent()[0];
    assert_eq!(
        sent.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(sent.body.as_deref(), Some(b"%7B%7Bname%7D%7D=1".as_slice()));

    let mismatch = sender
        .send_http(
            &form,
            None,
            None,
            opts(),
            &overrides(Some(BodyOverride::Json { text: "{}".into() }), None),
        )
        .await
        .unwrap_err();
    assert!(matches!(mismatch, CoreError::InvalidOverride(_)));
    assert_eq!(http.sent().len(), 1);

    let cleared = template(
        HttpBody::Json {
            text: "{{missing}}".into(),
        },
        vec![],
    );
    http_sender(
        FakeHttpTransport::replying([Ok(status_response(200))]),
        Arc::new(NoBuiltins),
    )
    .send_http(
        &cleared,
        None,
        None,
        opts(),
        &overrides(Some(BodyOverride::None {}), None),
    )
    .await
    .unwrap();

    let any = template(HttpBody::None, vec![]);
    let fresh = FakeHttpTransport::replying([Ok(status_response(200))]);
    http_sender(fresh.clone(), Arc::new(NoBuiltins))
        .send_http(
            &any,
            None,
            None,
            opts(),
            &overrides(
                Some(BodyOverride::Text {
                    text: "готово".into(),
                }),
                None,
            ),
        )
        .await
        .unwrap();
    assert_eq!(fresh.sent()[0].body.as_deref(), Some("готово".as_bytes()));
}

#[tokio::test]
async fn grpc_rejects_a_non_json_body_and_any_query_override() {
    let request = fixture_request(false);
    let sender = Sender::new(
        Arc::new(FakeTransport::default()),
        no_http(),
        static_tokens("t"),
        seeded_cache(false),
        Arc::new(NoBuiltins),
    );
    let text = sender
        .send(
            &request,
            None,
            None,
            grpc_opts(),
            &overrides(Some(BodyOverride::Text { text: "x".into() }), None),
        )
        .await
        .unwrap_err();
    let query = sender
        .send(
            &request,
            None,
            None,
            grpc_opts(),
            &overrides(None, Some(vec![])),
        )
        .await
        .unwrap_err();
    assert!(matches!(text, CoreError::InvalidOverride(_)));
    assert!(matches!(query, CoreError::InvalidOverride(_)));
}

#[tokio::test]
async fn http_report_tls_used_comes_from_the_response_that_was_kept() {
    let mut unauthorized = status_response(401);
    unauthorized.tls_used = Some(false);
    let mut ok = status_response(200);
    ok.tls_used = Some(true);
    let http = FakeHttpTransport::replying([Ok(unauthorized), Ok(ok)]);
    let mut saved = template(HttpBody::None, vec![]);
    saved.auth = RequestAuth::Override(crate::send::tests::oauth_template());
    let report = Sender::new(
        Arc::new(FakeTransport::default()),
        http,
        static_tokens("Bearer stale"),
        seeded_cache(false),
        Arc::new(NoBuiltins),
    )
    .send_http(
        &saved,
        None,
        Some(&env_with_sec()),
        opts(),
        &SendOverrides::default(),
    )
    .await
    .unwrap();
    assert_eq!(report.response.status, 200);
    assert!(report.tls_used);
}

#[tokio::test]
async fn an_invalid_json_override_never_reaches_the_transport() {
    let saved = template(HttpBody::Json { text: "{}".into() }, vec![]);
    let http = FakeHttpTransport::replying([Ok(status_response(200))]);
    let err = http_sender(http.clone(), Arc::new(NoBuiltins))
        .send_http(
            &saved,
            None,
            None,
            opts(),
            &overrides(Some(BodyOverride::Json { text: "{".into() }), None),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::InvalidOverride(_)));
    assert!(http.sent().is_empty());

    let ok = FakeHttpTransport::replying([Ok(status_response(200))]);
    http_sender(ok.clone(), Arc::new(NoBuiltins))
        .send_http(
            &saved,
            None,
            None,
            opts(),
            &overrides(
                Some(BodyOverride::Json {
                    text: r#"{"a" : 1}"#.into(),
                }),
                None,
            ),
        )
        .await
        .unwrap();
    assert_eq!(ok.sent()[0].body.as_deref(), Some(br#"{"a" : 1}"#.as_slice()));
}

fn grpc_opts() -> crate::grpc::invoke::CallOptions {
    crate::grpc::invoke::CallOptions {
        max_decode_bytes: usize::MAX,
        max_encode_bytes: usize::MAX,
        phase_timeout: None,
    }
}
