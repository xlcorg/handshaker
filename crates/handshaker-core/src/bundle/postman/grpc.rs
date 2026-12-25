//! Postman v3 gRPC requests. Keep templates unresolved and let Handshaker
//! discover the method by reflection, without opening referenced schema files.

use serde_json::Value;

use super::http::{auth_helper, effective_auth, rows, AuthHelper, Skip};
use crate::auth::SavedAuthConfig;
use crate::collections::GrpcTemplate;
use crate::grpc::GrpcTarget;

pub(super) fn request(value: &Value, inherited_auth: Option<&Value>) -> Result<GrpcTemplate, Skip> {
    let (service, method) = method_path(value["methodPath"].as_str().ok_or(Skip::Method)?)?;
    let (address_template, tls_override) = endpoint(value)?;
    let body_template = message(value)?;
    let mut metadata = rows(&value["metadata"])?;
    let mut auth = SavedAuthConfig::None;
    if let Some(config) = effective_auth(value, inherited_auth) {
        match auth_helper(config)? {
            AuthHelper::Off => auth = SavedAuthConfig::Off,
            AuthHelper::Basic(basic) => {
                metadata.retain(|r| !r.enabled || !r.key.eq_ignore_ascii_case("authorization"));
                auth = SavedAuthConfig::Basic(basic);
            }
            AuthHelper::Query(_) => return Err(Skip::Auth),
            AuthHelper::Header(mut row) => {
                // The helper is already represented by metadata. Do not let a
                // collection credential added later overwrite or accompany it.
                auth = SavedAuthConfig::Off;
                row.key.make_ascii_lowercase();
                metadata.retain(|r| !r.enabled || !r.key.eq_ignore_ascii_case(&row.key));
                metadata.push(row);
            }
        }
    }

    // The transport can send only one ASCII metadata value per key.
    let mut keys = std::collections::HashSet::new();
    for row in metadata.iter().filter(|r| r.enabled) {
        let key = http::HeaderName::from_bytes(row.key.as_bytes()).map_err(|_| Skip::Invalid)?;
        if key.as_str().ends_with("-bin") || !keys.insert(key) {
            return Err(Skip::Invalid);
        }
    }

    Ok(GrpcTemplate {
        address_template,
        tls_override,
        service: service.into(),
        method: method.into(),
        body_template,
        metadata,
        auth,
    })
}

fn method_path(path: &str) -> Result<(&str, &str), Skip> {
    // Both package.Service/Method and package.Service.Method occur in v3.
    let path = path.trim();
    let path = path.strip_prefix('/').unwrap_or(path);
    let (service, method) = path
        .split_once('/')
        .or_else(|| path.rsplit_once('.'))
        .ok_or(Skip::Method)?;
    let identifier = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    };
    if !identifier(method) || !service.split('.').all(identifier) {
        return Err(Skip::Method);
    }
    Ok((service, method))
}

fn endpoint(value: &Value) -> Result<(String, Option<bool>), Skip> {
    let url = value["url"].as_str().ok_or(Skip::Invalid)?.trim();
    let settings = &value["settings"];
    if !settings.is_null() && !settings.is_object() {
        return Err(Skip::Invalid);
    }
    let setting = match settings.get("secureConnection") {
        None => None,
        Some(flag) => Some(flag.as_bool().ok_or(Skip::Invalid)?),
    };
    let (address, tls) = match url.split_once("://") {
        None => (url, setting),
        Some((scheme, address)) => {
            let secure = match scheme.to_ascii_lowercase().as_str() {
                "grpcs" | "https" => true,
                "grpc" | "http" => false,
                _ => return Err(Skip::Invalid),
            };
            if setting.is_some_and(|flag| flag != secure) {
                return Err(Skip::Invalid);
            }
            (address, Some(secure))
        }
    };
    let address = address.strip_suffix('/').unwrap_or(address);
    if address.is_empty() || address.contains(['/', '?', '#', '@']) {
        return Err(Skip::Invalid);
    }
    // A variable can represent the complete host:port. Defer validation to
    // resolve_request in that case, just as for an authored template.
    if address.contains("{{") {
        return Ok((address.into(), tls));
    }
    let target = GrpcTarget::with_default_port(address, tls.unwrap_or(false), false)
        .map_err(|_| Skip::Invalid)?;
    Ok((target.address, tls))
}

fn message(value: &Value) -> Result<String, Skip> {
    let content = match &value["message"] {
        Value::Null if value.get("body").is_none() && value.get("messages").is_none() => "",
        Value::Object(message) if message.is_empty() => "",
        Value::Object(message) if message.len() == 1 => message
            .get("content")
            .and_then(Value::as_str)
            .ok_or(Skip::Body)?,
        _ => return Err(Skip::Body),
    };
    // Unquoted {{variables}} can make an authored message invalid JSON until send time.
    Ok(if content.trim().is_empty() {
        "{}"
    } else {
        content
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthCredentials, BasicAuthConfig, StaticTokenSource};
    use crate::bundle::Bundle;
    use crate::collections::{
        resolve_probe_target, resolve_request, resolve_request_without_body, Item, RequestTemplate,
    };
    use crate::env::Environment;
    use serde_json::json;

    fn tokens() -> StaticTokenSource {
        StaticTokenSource {
            header: AuthCredentials {
                header_name: "unused".into(),
                header_value: String::new(),
            },
        }
    }

    #[tokio::test]
    async fn templated_endpoints_use_the_same_port_for_reflection_and_send() {
        for (url, server, expected) in [
            ("{{server}}", "example.test", "example.test:80"),
            ("{{server}}", "example.test:50051", "example.test:50051"),
            ("grpcs://{{server}}", "example.test", "example.test:443"),
            (
                "grpcs://{{server}}",
                "example.test:7443",
                "example.test:7443",
            ),
            ("grpc://{{server}}", "example.test", "example.test:80"),
            (
                "grpcs://{{server}}:8443",
                "example.test",
                "example.test:8443",
            ),
            ("grpcs://{{server}}", "[::1]", "[::1]:443"),
        ] {
            let t = request(&json!({"url":url, "methodPath":"Svc/Call"}), None).unwrap();
            if url == "{{server}}" {
                assert_eq!(t.tls_override, None);
            }
            let env = Environment {
                name: "test".into(),
                variables: [("server".into(), server.into())].into_iter().collect(),
                color: None,
                postman_source: None,
            };
            let probe = resolve_probe_target(&t.address_template, t.tls_override, None, Some(&env))
                .unwrap();
            let sent = resolve_request(&t, None, Some(&env), &tokens())
                .await
                .unwrap();
            assert_eq!(sent.target, probe);
            assert_eq!(probe.address, expected);
            assert_eq!(probe.tls, url.starts_with("grpcs://"));
        }
    }

    #[tokio::test]
    async fn saved_helpers_and_noauth_survive_later_collection_auth() {
        let mut bundle = Bundle::new(vec![], vec![]);
        let doc = json!({
            "$kind":"collection", "name":"Test",
            "auth":{"type":"bearer", "credentials":{"token":"example"}},
            "items":[
                {"$kind":"grpc-request", "name":"Public", "url":"h:1", "methodPath":"Svc/Call",
                 "auth":{"type":"noauth"}},
                {"$kind":"grpc-request", "name":"Token", "url":"h:1", "methodPath":"Svc/Call"},
                {"$kind":"grpc-request", "name":"Key", "url":"h:1", "methodPath":"Svc/Call",
                 "auth":{"type":"apikey", "credentials":{"key":"X-Key", "value":"example"}}}
            ]
        });
        super::super::convert(&doc, "test", &mut bundle).unwrap();
        let mut collection = bundle.collections.pop().unwrap();
        collection.auth = SavedAuthConfig::Basic(BasicAuthConfig {
            username: "{{missing}}".into(),
            password: "{{missing}}".into(),
            environments: vec![],
        });
        assert_eq!(collection.items.len(), 3);
        for item in &collection.items {
            let Item::Request(req) = item else {
                panic!("expected request")
            };
            let RequestTemplate::Grpc(template) = &req.template else {
                panic!("expected gRPC")
            };
            let stored: GrpcTemplate =
                serde_json::from_str(&serde_json::to_string(template).unwrap()).unwrap();
            assert_eq!(stored.auth, SavedAuthConfig::Off);
            let sent = resolve_request(&stored, Some(&collection), None, &tokens())
                .await
                .unwrap();
            let stream = resolve_request_without_body(&stored, Some(&collection), None, &tokens())
                .await
                .unwrap();
            assert!(sent.auth.header().is_none());
            assert!(stream.auth.header().is_none());
            assert_eq!(stream.metadata, sent.metadata);
            match req.name.as_str() {
                "Public" => assert!(sent.metadata.is_empty()),
                "Token" => assert_eq!(sent.metadata["authorization"], "Bearer example"),
                "Key" => assert_eq!(sent.metadata["x-key"], "example"),
                _ => panic!("unexpected request"),
            }
        }
    }

    #[tokio::test]
    async fn inherited_auth_and_message_templates_resolve_at_send_time() {
        let value = json!({
            "$kind": "grpc-request", "url": "{{server}}", "methodPath": "store.v1.Orders.Get",
            "settings": {"secureConnection": true},
            "message": {"content": r#"{"id": {{id}}}"#},
            "metadata": [
                {"key": "Authorization", "value": "superseded"},
                {"key": "x-trace", "value": "{{missing}}", "disabled": true}
            ],
            "auth": {"type": "inherit"}
        });
        let auth = json!({"type": "bearer", "credentials": [{"key":"token", "value":"{{key}}"}]});
        let template = request(&value, Some(&auth)).unwrap();
        assert_eq!(template.service, "store.v1.Orders");
        assert_eq!(template.method, "Get");
        assert_eq!(template.metadata.len(), 2);
        assert!(!template.metadata[0].enabled);

        let env = Environment {
            name: "test".into(),
            variables: [
                ("server", "localhost:8443"),
                ("key", "example"),
                ("id", "42"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
            color: None,
            postman_source: None,
        };
        let resolved = resolve_request(&template, None, Some(&env), &tokens())
            .await
            .unwrap();
        assert_eq!(resolved.target.address, "localhost:8443");
        assert!(resolved.target.tls);
        assert_eq!(resolved.body_json, r#"{"id": 42}"#);
        assert_eq!(resolved.metadata.len(), 1);
        assert_eq!(resolved.metadata["authorization"], "Bearer example");
    }

    #[test]
    fn basic_credentials_stay_as_templates_instead_of_encoded_metadata() {
        let value = json!({
            "url":"grpc://example.test", "methodPath":"Svc/Call",
            "metadata":{"authorization":"{{old}}"},
            "auth":{"type":"basic","credentials":{"username":"{{u}}","password":"{{p}}"}}
        });
        let t = request(&value, None).unwrap();
        assert!(t.metadata.is_empty());
        assert!(
            matches!(t.auth, SavedAuthConfig::Basic(c) if c.username == "{{u}}" && c.password == "{{p}}")
        );
    }

    #[test]
    fn slash_paths_and_noauth_override() {
        let auth = json!({"type": "bearer", "credentials": {"token": "inherited"}});
        let template = request(
            &json!({
                "url": "grpcs://example.test/", "methodPath": "/health.Health/Check",
                "metadata": {"x-app": "test"}, "auth": {"type": "noauth"}
            }),
            Some(&auth),
        )
        .unwrap();
        assert_eq!(template.address_template, "example.test:443");
        assert_eq!(template.tls_override, Some(true));
        assert_eq!(template.service, "health.Health");
        assert_eq!(template.method, "Check");
        assert_eq!(template.body_template, "{}");
        assert_eq!(template.metadata.len(), 1);
        assert_eq!(template.metadata[0].key, "x-app");
    }

    #[test]
    fn unsupported_or_ambiguous_inputs_do_not_become_different_calls() {
        let mut value = json!({"url":"grpc://[::1]:50051", "methodPath":"Svc/Call"});
        let plain = request(&value, None).unwrap();
        assert_eq!(plain.auth, SavedAuthConfig::None);
        assert_eq!(plain.address_template, "[::1]:50051");
        assert_eq!(plain.tls_override, Some(false));
        for (field, invalid, expected) in [
            ("methodPath", json!("pkg.Svc/Call/Extra"), Skip::Method),
            ("url", json!("https://example.test/path"), Skip::Invalid),
            ("url", json!("localhost:0"), Skip::Invalid),
            ("settings", json!({"secureConnection":true}), Skip::Invalid),
            ("settings", json!("secure"), Skip::Invalid),
            ("message", json!({"path":"request.json"}), Skip::Body),
            (
                "message",
                json!({"content":"", "file":"payload.json"}),
                Skip::Body,
            ),
            (
                "metadata",
                json!({"x-blob-bin":"unsupported"}),
                Skip::Invalid,
            ),
            (
                "auth",
                json!({"type":"apikey","credentials":{"in":"query","key":"k","value":"v"}}),
                Skip::Auth,
            ),
        ] {
            let mut input = value.clone();
            input[field] = invalid;
            assert_eq!(request(&input, None), Err(expected), "{field}");
        }
        value["metadata"] = json!([{"key":"x-id","value":"1"},{"key":"X-ID","value":"2"}]);
        assert_eq!(request(&value, None), Err(Skip::Invalid));
    }
}
