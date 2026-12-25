//! The network seam of `Sender::send_http`, and its one production implementation.

use std::time::Instant;

use crate::error::{error_chain, CoreError};

use super::body::{classify_kept, classify_response};
use super::{
    HeaderRow, HttpCallOptions, HttpResponse, OnExceed, OutboundHttpRequest, ResponseBody,
    Truncation,
};

const MAX_REDIRECTS: usize = 10;

/// It exists so the spine's invariants (one diagnosis before any network use, the
/// unauthenticated rule, header placement) are tested with an in-process fake, as
/// `GrpcTransport` is.
#[async_trait::async_trait]
pub trait HttpTransport: Send + Sync {
    /// One exchange. `Ok` for any HTTP status. `Err` only when no response was obtained
    /// (DNS, refused, TLS, protocol, body read).
    async fn send(
        &self,
        request: OutboundHttpRequest,
        opts: HttpCallOptions,
    ) -> Result<HttpResponse, CoreError>;
}

/// reqwest over rustls, no cookies and no decompression. Two clients built once,
/// verifying and permissive, picked by `request.skip_verify`. Redirects are followed only
/// while the host stays the one the user typed, so a credential under any header name
/// never leaves it; a cross-host 3xx is returned as the response.
pub struct ReqwestTransport {
    verifying: reqwest::Client,
    permissive: reqwest::Client,
}

impl ReqwestTransport {
    pub fn new(app_version: &str) -> Result<Self, CoreError> {
        let build = |skip_verify: bool| {
            reqwest::Client::builder()
                .use_rustls_tls()
                .danger_accept_invalid_certs(skip_verify)
                .user_agent(format!("Handshaker/{app_version}"))
                .referer(false)
                .redirect(reqwest::redirect::Policy::custom(same_host_redirects))
                .build()
                .map_err(|e| CoreError::Transport(error_chain(&e)))
        };
        Ok(Self {
            verifying: build(false)?,
            permissive: build(true)?,
        })
    }
}

fn same_host_redirects(attempt: reqwest::redirect::Attempt<'_>) -> reqwest::redirect::Action {
    let origin_host = attempt.previous().first().and_then(|u| u.host_str());
    if attempt.previous().len() > MAX_REDIRECTS || attempt.url().host_str() != origin_host {
        attempt.stop()
    } else {
        attempt.follow()
    }
}

#[async_trait::async_trait]
impl HttpTransport for ReqwestTransport {
    async fn send(
        &self,
        request: OutboundHttpRequest,
        opts: HttpCallOptions,
    ) -> Result<HttpResponse, CoreError> {
        let client = if request.skip_verify {
            &self.permissive
        } else {
            &self.verifying
        };
        let mut builder = client.request(request.method.as_reqwest(), request.url.as_url().clone());
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = request.body {
            builder = builder.body(body);
        }

        let started = Instant::now();
        let mut response = builder.send().await.map_err(transport_error)?;
        let status = response.status();
        let tls_used = Some(response.url().scheme() == "https");
        // Known only from the header. Chunked responses leave this as None.
        let declared_len = response.content_length();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| HeaderRow {
                name: name.as_str().to_string(),
                value: String::from_utf8_lossy(value.as_bytes()).into_owned(),
            })
            .collect();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        let (body, size_bytes, truncation) = match opts.on_exceed {
            OnExceed::Reject => {
                read_reject(&mut response, opts.max_body_bytes, content_type.as_deref()).await?
            }
            OnExceed::KeepPrefix => {
                read_prefix(&mut response, opts.max_body_bytes, declared_len).await?
            }
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;

        Ok(HttpResponse {
            status: status.as_u16(),
            reason: status.canonical_reason().unwrap_or_default().to_string(),
            headers,
            body,
            size_bytes,
            elapsed_ms,
            truncation,
            tls_used,
        })
    }
}

/// GUI path: buffer until the cap is crossed, then stop. One chunk may land past the cap;
/// that is the count `size_bytes` reports for `TooLarge`.
async fn read_reject(
    response: &mut reqwest::Response,
    cap: usize,
    content_type: Option<&str>,
) -> Result<(ResponseBody, u64, Option<Truncation>), CoreError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > cap {
            return Ok((
                ResponseBody::TooLarge {
                    limit_bytes: cap as u64,
                },
                bytes.len() as u64,
                None,
            ));
        }
    }
    let size = bytes.len() as u64;
    Ok((classify_response(content_type, &bytes), size, None))
}

/// Agent path: the retained buffer never grows past `cap`, and the body is the
/// raw bytes (no JSON pretty-print). `total_bytes` is the declared content length only.
async fn read_prefix(
    response: &mut reqwest::Response,
    cap: usize,
    declared_len: Option<u64>,
) -> Result<(ResponseBody, u64, Option<Truncation>), CoreError> {
    let mut bytes = Vec::new();
    let mut hit_cap = false;
    while bytes.len() < cap {
        let Some(chunk) = response.chunk().await.map_err(transport_error)? else {
            break;
        };
        let room = cap - bytes.len();
        if chunk.len() > room {
            bytes.extend_from_slice(&chunk[..room]);
            hit_cap = true;
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    if !hit_cap && bytes.len() == cap {
        hit_cap = response.chunk().await.map_err(transport_error)?.is_some();
    }
    let (body, kept) = classify_kept(&bytes, hit_cap);
    let truncation = hit_cap.then_some(Truncation {
        kept_bytes: kept as u64,
        total_bytes: declared_len,
    });
    Ok((body, kept as u64, truncation))
}

/// The full source chain, so `classify_connect_error` sees the inner io or rustls text.
/// `without_url` because a resolved URL can carry secrets in its query.
fn transport_error(e: reqwest::Error) -> CoreError {
    CoreError::Transport(error_chain(&e.without_url()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collections::HttpTemplate;
    use crate::http::request::prepare;
    use crate::http::{HttpBody, HttpMethod, OnExceed, Truncation};
    use crate::send::tests::{static_tokens, NoBuiltins};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn outbound(url: String) -> OutboundHttpRequest {
        let t = HttpTemplate {
            method: HttpMethod::Get,
            url_template: url,
            query: vec![],
            headers: vec![],
            body: HttpBody::None,
            auth: crate::auth::RequestAuth::Inherit,
            import_review: None,
        };
        prepare(
            &t,
            None,
            None,
            &*static_tokens("t"),
            &NoBuiltins,
            None,
            None,
        )
        .await
        .unwrap()
        .request
    }

    fn unlimited() -> HttpCallOptions {
        HttpCallOptions {
            max_body_bytes: usize::MAX,
            on_exceed: OnExceed::Reject,
        }
    }

    fn capped(max_body_bytes: usize, on_exceed: OnExceed) -> HttpCallOptions {
        HttpCallOptions {
            max_body_bytes,
            on_exceed,
        }
    }

    fn transport() -> ReqwestTransport {
        ReqwestTransport::new("test").unwrap()
    }

    #[tokio::test]
    async fn a_same_host_redirect_is_followed() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/old"))
            .respond_with(ResponseTemplate::new(302).insert_header("location", "/new"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/new"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(r#"{"ok":true}"#, "application/json"),
            )
            .mount(&server)
            .await;

        let response = transport()
            .send(outbound(format!("{}/old", server.uri())).await, unlimited())
            .await
            .unwrap();

        assert_eq!(response.status, 200);
        assert_eq!(
            response.body,
            ResponseBody::Json {
                text: "{\n  \"ok\": true\n}".into()
            }
        );
        assert_eq!(response.size_bytes, 11);
    }

    #[tokio::test]
    async fn a_cross_host_redirect_is_returned_as_the_3xx() {
        let server = MockServer::start().await;
        let elsewhere = format!("https://localhost:{}/landing", server.address().port());
        Mock::given(method("GET"))
            .and(path("/old"))
            .respond_with(ResponseTemplate::new(302).insert_header("location", elsewhere.as_str()))
            .mount(&server)
            .await;

        let response = transport()
            .send(
                outbound(format!("http://127.0.0.1:{}/old", server.address().port())).await,
                unlimited(),
            )
            .await
            .unwrap();

        assert_eq!(response.status, 302);
        assert_eq!(response.tls_used, Some(false));
        assert_eq!(response.reason, "Found");
        assert!(response.headers.contains(&HeaderRow {
            name: "location".into(),
            value: elsewhere
        }));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_body_over_the_cap_stops_reading_as_too_large() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("x".repeat(64)))
            .mount(&server)
            .await;

        let response = transport()
            .send(outbound(server.uri()).await, capped(16, OnExceed::Reject))
            .await
            .unwrap();

        assert_eq!(response.body, ResponseBody::TooLarge { limit_bytes: 16 });
        assert_eq!(response.size_bytes, 64);
        assert_eq!(response.truncation, None);
        assert_eq!(response.tls_used, Some(false));
    }

    #[tokio::test]
    async fn keep_prefix_records_content_length_and_classifies_partial_json() {
        let server = MockServer::start().await;
        let body = br#"{"title":"abcdefghijklmnopqrstuvwxyz"}"#;
        Mock::given(method("GET"))
            .and(path("/json"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(body.as_slice(), "application/json"),
            )
            .mount(&server)
            .await;

        let response = transport()
            .send(
                outbound(format!("{}/json", server.uri())).await,
                capped(12, OnExceed::KeepPrefix),
            )
            .await
            .unwrap();

        let ResponseBody::Text { text } = response.body else {
            panic!("partial JSON is text, got {:?}", response.body);
        };
        assert!(text.len() <= 12);
        assert_eq!(
            response.truncation,
            Some(Truncation {
                kept_bytes: text.len() as u64,
                total_bytes: Some(body.len() as u64)
            })
        );
        assert_eq!(response.size_bytes, text.len() as u64);
        assert_eq!(response.tls_used, Some(false));
    }

    #[tokio::test]
    async fn keep_prefix_keeps_a_valid_json_prefix_inside_the_cap() {
        let server = MockServer::start().await;
        let prefix = b"[\"a\"]   ";
        let mut body = prefix.to_vec();
        body.extend(b"xxxxxxxxxxxxxxxx");
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(body.clone(), "application/json"),
            )
            .mount(&server)
            .await;

        let response = transport()
            .send(
                outbound(server.uri()).await,
                capped(prefix.len(), OnExceed::KeepPrefix),
            )
            .await
            .unwrap();

        let ResponseBody::Text { text } = response.body else {
            panic!("raw prefix, got {:?}", response.body);
        };
        assert!(text.len() <= prefix.len(), "{text:?}");
        assert_eq!(text.as_bytes(), prefix);
    }

    #[tokio::test]
    async fn keep_prefix_keeps_compact_json_that_fits_inside_the_cap() {
        let cap = 1024;
        let body = compact_json(1023);
        let pretty = crate::http::body::reindent_json_lexemes(&body).unwrap();
        assert!(body.len() <= cap, "{}", body.len());
        assert!(pretty.len() > cap, "pretty {} vs cap {cap}", pretty.len());

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(body.as_bytes(), "application/json"),
            )
            .mount(&server)
            .await;

        let response = transport()
            .send(
                outbound(server.uri()).await,
                capped(cap, OnExceed::KeepPrefix),
            )
            .await
            .unwrap();

        assert!(response.truncation.is_none());
        let ResponseBody::Text { text } = response.body else {
            panic!("raw json, got {:?}", response.body);
        };
        assert!(text.len() <= cap, "{}", text.len());
        assert_eq!(text, body);
        assert_eq!(response.size_bytes, body.len() as u64);
    }

    fn compact_json(max_len: usize) -> String {
        let mut body = String::from("[");
        let mut n = 0u32;
        loop {
            let item = format!(r#"{{"n":{n}}}"#);
            let extra = if n == 0 { item.len() } else { item.len() + 1 };
            if body.len() + extra + 1 > max_len {
                break;
            }
            if n > 0 {
                body.push(',');
            }
            body.push_str(&item);
            n += 1;
        }
        body.push(']');
        assert!(n > 1, "need nested json, got {body}");
        body
    }

    #[tokio::test]
    async fn keep_prefix_trims_to_a_utf8_boundary() {
        let server = MockServer::start().await;
        let body = "helloé".as_bytes(); // 'é' is 2 bytes; cap 6 cuts the lead byte
        assert_eq!(body.len(), 7);
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
            .mount(&server)
            .await;

        let response = transport()
            .send(
                outbound(server.uri()).await,
                capped(6, OnExceed::KeepPrefix),
            )
            .await
            .unwrap();

        assert_eq!(
            response.body,
            ResponseBody::Text {
                text: "hello".into()
            }
        );
        assert_eq!(
            response.truncation,
            Some(Truncation {
                kept_bytes: 5,
                total_bytes: Some(7)
            })
        );
    }

    #[tokio::test]
    async fn keep_prefix_keeps_a_finished_incomplete_utf8_body_binary() {
        for body in [b"abc\xD0".as_slice(), b"\xD0".as_slice()] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_raw(body, "application/octet-stream"),
                )
                .mount(&server)
                .await;

            let response = transport()
                .send(
                    outbound(server.uri()).await,
                    capped(1024, OnExceed::KeepPrefix),
                )
                .await
                .unwrap();

            assert_eq!(response.body, ResponseBody::Binary, "{body:?}");
            assert_eq!(response.size_bytes, body.len() as u64, "{body:?}");
            assert!(response.truncation.is_none(), "{body:?}");
        }
    }

    #[tokio::test]
    async fn keep_prefix_leaves_a_binary_body_binary() {
        let server = MockServer::start().await;
        let body = vec![0xff, 0xfe, 0x00, 0x01, 0x80, 0x7f, 0x02, 0x03, 0x04, 0x05];
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(body.clone(), "application/octet-stream"),
            )
            .mount(&server)
            .await;

        let response = transport()
            .send(
                outbound(server.uri()).await,
                capped(4, OnExceed::KeepPrefix),
            )
            .await
            .unwrap();

        assert_eq!(response.body, ResponseBody::Binary);
        assert_eq!(
            response.truncation,
            Some(Truncation {
                kept_bytes: 4,
                total_bytes: Some(body.len() as u64)
            })
        );
    }

    #[tokio::test]
    async fn keep_prefix_chunked_body_has_no_total_length() {
        let body = b"abcdefghijklmnopqrstuvwxyz";
        let url = spawn_chunked(body).await;
        let response = transport()
            .send(outbound(url).await, capped(8, OnExceed::KeepPrefix))
            .await
            .unwrap();
        assert_eq!(
            response.body,
            ResponseBody::Text {
                text: "abcdefgh".into()
            }
        );
        assert_eq!(
            response.truncation,
            Some(Truncation {
                kept_bytes: 8,
                total_bytes: None
            })
        );
    }

    async fn spawn_chunked(body: &'static [u8]) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n{:x}\r\n",
                body.len()
            );
            tokio::io::AsyncWriteExt::write_all(&mut sock, header.as_bytes())
                .await
                .unwrap();
            tokio::io::AsyncWriteExt::write_all(&mut sock, body)
                .await
                .unwrap();
            tokio::io::AsyncWriteExt::write_all(&mut sock, b"\r\n0\r\n\r\n")
                .await
                .unwrap();
        });
        format!("http://{addr}/chunked")
    }

    #[tokio::test]
    async fn a_4xx_is_a_response_value() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404).set_body_string("nope"))
            .mount(&server)
            .await;

        let response = transport()
            .send(outbound(server.uri()).await, unlimited())
            .await
            .unwrap();

        assert_eq!(response.status, 404);
        assert_eq!(response.reason, "Not Found");
        assert_eq!(
            response.body,
            ResponseBody::Text {
                text: "nope".into()
            }
        );
    }

    #[tokio::test]
    async fn a_refused_connection_is_a_transport_error_without_the_url() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let err = transport()
            .send(
                outbound(format!("http://127.0.0.1:{port}/x?api_key=s3cr3t")).await,
                unlimited(),
            )
            .await
            .unwrap_err();

        let CoreError::Transport(message) = err else {
            panic!("expected Transport, got {err:?}")
        };
        assert_eq!(
            crate::grpc::classify_connect_error(&message),
            crate::grpc::ConnectKind::Refused,
            "{message}"
        );
        assert!(
            !message.contains("s3cr3t") && !message.contains(&port.to_string()),
            "{message}"
        );
    }

    #[tokio::test]
    async fn a_same_host_upgrade_to_https_reports_tls_used() {
        let https = spawn_https().await;
        let http = spawn_redirect(format!("{https}/ok")).await;
        let collection = crate::collections::Collection {
            id: crate::collections::CollectionId(uuid::Uuid::nil()),
            name: "c".into(),
            items: vec![],
            variables: indexmap::IndexMap::new(),
            auth: crate::auth::SavedAuthConfig::None,
            default_tls: false,
            skip_tls_verify: true,
            pinned: false,
            expanded: false,
            description: None,
            created_at: 0.0,
            links: vec![],
        };
        let template = crate::collections::HttpTemplate {
            method: HttpMethod::Get,
            url_template: http,
            query: vec![],
            headers: vec![],
            body: HttpBody::None,
            auth: crate::auth::RequestAuth::Inherit,
            import_review: None,
        };
        let sender = crate::send::Sender::new(
            std::sync::Arc::new(crate::grpc::testing::FakeTransport::default()),
            std::sync::Arc::new(transport()),
            crate::send::tests::static_tokens("t"),
            std::sync::Arc::new(crate::grpc::InMemoryContractCache::new()),
            std::sync::Arc::new(crate::send::tests::NoBuiltins),
        );
        let report = sender
            .send_http(
                &template,
                Some(&collection),
                None,
                unlimited(),
                &crate::send::SendOverrides::default(),
            )
            .await
            .unwrap();
        assert_eq!(report.response.status, 200);
        assert!(report.tls_used);
        assert_eq!(
            report.response.body,
            ResponseBody::Text { text: "ok".into() }
        );
    }

    async fn spawn_redirect(location: String) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await;
            let msg = format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut sock, msg.as_bytes()).await;
        });
        format!("http://{addr}/old")
    }

    async fn spawn_https() -> String {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let cert = rustls::pki_types::CertificateDer::from(certified.cert);
        let key =
            rustls::pki_types::PrivateKeyDer::Pkcs8(certified.key_pair.serialize_der().into());
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(sock).await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = tokio::io::AsyncReadExt::read(&mut tls, &mut buf).await;
            let msg = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            let _ = tokio::io::AsyncWriteExt::write_all(&mut tls, msg).await;
        });
        format!("https://{addr}")
    }
}
