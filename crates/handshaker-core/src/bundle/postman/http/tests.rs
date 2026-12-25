use super::*;
use serde_json::json;

fn row(key: &str, value: &str, enabled: bool) -> MetadataRow {
    MetadataRow {
        key: key.into(),
        value: value.into(),
        enabled,
    }
}

#[test]
fn url_shorthand_is_get_and_keeps_raw_query() {
    let template = request(&json!("{{base}}/path?key=a%20b&key=b"), None).unwrap();
    assert_eq!(template.method, HttpMethod::Get);
    assert_eq!(template.url_template, "{{base}}/path?key=a%20b&key=b");
    assert!(template.query.is_empty());
    assert_eq!(template.auth, RequestAuth::Inherit);
}

#[test]
fn structured_query_is_encoded_once_at_send_time() {
    let input = json!({"method":"GET", "url":{
        "raw":"https://example.test/?q=a%2Fb&x%26y=%252F&q=one+two",
        "query":[{"key":"q","value":"a%2Fb"},{"key":"x%26y","value":"%252F"},
            {"key":"q","value":"one+two"},{"key":"unused","value":"%C3%A9%20{{var}}","disabled":true}]
    }, "header":[{"key":"X-Trace","value":"a%2Fb"}]});
    let t = request(&input, None).unwrap();
    assert_eq!(t.headers[0].value, "a%2Fb");
    assert_eq!(t.query[3], row("unused", "\u{e9} {{var}}", false));
    let enabled: Vec<_> = t
        .query
        .into_iter()
        .filter(|r| r.enabled)
        .map(|r| (r.key, r.value))
        .collect();
    let sent = HttpUrl::parse(&t.url_template)
        .unwrap()
        .with_query(&enabled);
    assert_eq!(
        sent.as_url().query(),
        Some("q=a%2Fb&x%26y=%252F&q=one%2Btwo")
    );
}

#[test]
fn escaped_literal_braces_never_become_an_active_variable() {
    let input = json!({"method":"GET","url":{"raw":"https://example.test",
        "query":[{"key":"q","value":"%7B%7Bsecret%7D%7D"}]}});
    assert_eq!(request(&input, None), Err(Skip::Invalid));
}

#[test]
fn structured_rows_win_over_the_raw_query_and_keep_flags_and_duplicates() {
    let input = json!({
        "method": "POST",
        "url": {
            "raw": "{{base}}/users/:id?q={{a}}&q={{b}}#section",
            "variable": [{"key":"id","value":"{{userId}}"}],
            "query": [
                {"key":"q","value":"{{a}}"},
                {"key":"limit","value":"20","disabled":true},
                {"key":"q","value":"{{b}}"}
            ]
        },
        "header":[{"key":"X-Trace","value":"1","disabled":true},{"key":"X-Trace","value":"2"}],
        "body":{"mode":"raw","raw":"{\"n\":{{n}}}","options":{"raw":{"language":"json"}}}
    });
    let t = request(&input, None).unwrap();
    assert_eq!(t.method, HttpMethod::Post);
    assert_eq!(t.url_template, "{{base}}/users/{{userId}}");
    assert_eq!(
        t.query,
        [
            row("q", "{{a}}", true),
            row("limit", "20", false),
            row("q", "{{b}}", true)
        ]
    );
    assert_eq!(
        t.headers,
        [row("X-Trace", "1", false), row("X-Trace", "2", true)]
    );
    assert_eq!(
        t.body,
        HttpBody::Json {
            text: "{\"n\":{{n}}}".into()
        }
    );
}

#[test]
fn structured_url_form_body_and_string_headers() {
    let t = request(&json!({
        "method": "put",
        "url": {"protocol":"https","host":["api","example","com"],"port":"{{port}}","path":["x","{{id}}"]},
        "header":"X-One: a:b\r\nX-Two: {{v}}\r\n",
        "body":{"mode":"urlencoded","urlencoded":[{"key":"foo","value":"{{a}}"},{"key":"bar","disabled":true}]}
    }), None).unwrap();
    assert_eq!(t.url_template, "https://api.example.com:{{port}}/x/{{id}}");
    assert_eq!(
        t.headers,
        [row("X-One", "a:b", true), row("X-Two", "{{v}}", true)]
    );
    assert_eq!(
        t.body,
        HttpBody::Form {
            fields: vec![row("foo", "{{a}}", true), row("bar", "", false)]
        }
    );
}

#[test]
fn raw_body_uses_content_type_and_disabled_bodies_are_never_sent() {
    let mut input =
        json!({"method":"PATCH","url":"{{base}}","body":{"mode":"raw","raw":"{{payload}}"}});
    assert_eq!(
        request(&input, None).unwrap().body,
        HttpBody::Text {
            text: "{{payload}}".into()
        }
    );
    input["header"] =
        json!([{"key":"content-TYPE","value":"application/problem+json; charset=UTF-8"}]);
    assert_eq!(
        request(&input, None).unwrap().body,
        HttpBody::Json {
            text: "{{payload}}".into()
        }
    );
    input["body"] = json!({"disabled":true,"mode":"file"});
    assert_eq!(request(&input, None).unwrap().body, HttpBody::None);
}

#[test]
fn inherited_auth_can_be_replaced_or_explicitly_disabled() {
    let parent = json!({"type":"bearer","bearer":[{"key":"token","value":"{{token}}"}]});
    let mut input =
        json!({"method":"GET","url":"{{base}}","header":[{"key":"authorization","value":"old"}]});
    let t = request(&input, Some(&parent)).unwrap();
    assert_eq!(t.headers, [row("Authorization", "Bearer {{token}}", true)]);
    assert_eq!(t.auth, RequestAuth::Override(SavedAuthConfig::None));
    input["header"] = json!([]);
    input["auth"] = json!({"type":"noauth"});
    let off = request(&input, Some(&parent)).unwrap();
    assert!(off.headers.is_empty());
    assert_eq!(off.auth, RequestAuth::Override(SavedAuthConfig::None));
    input["auth"] = json!({"type":"apikey","apikey":{"key":"X-Key","value":"{{secret}}"}});
    let header = request(&input, Some(&parent)).unwrap();
    assert_eq!(header.headers, [row("X-Key", "{{secret}}", true)]);
    input["auth"] = json!({"type":"apikey","apikey":[
        {"key":"key","value":"key"}, {"key":"value","value":"{{secret}}"}, {"key":"in","value":"query"}
    ]});
    input["url"] = json!({"raw":"{{base}}?key=old","query":[{"key":"key","value":"old"}]});
    let query = request(&input, Some(&parent)).unwrap();
    assert_eq!(query.query, [row("key", "{{secret}}", true)]);
    assert!(query.headers.is_empty());
    input["url"] = json!("{{base}}?q=test&key=old");
    let raw = request(&input, Some(&parent)).unwrap();
    assert_eq!(raw.url_template, "{{base}}?q=test");
    assert_eq!(raw.query, query.query);
}

#[test]
fn basic_auth_preserves_templates_and_replaces_old_headers() {
    for (username, password) in [("foo", "bar"), ("{{user}}", "{{pass}}"), ("token", "")] {
        let auth = json!({"type":"basic","basic":[
            {"key":"username","value":username}, {"key":"password","value":password}
        ]});
        let input = json!({"method":"GET","url":"https://example.test","header":[{"key":"Authorization","value":"{{old}}"}]});
        let t = request(&input, Some(&auth)).unwrap();
        assert!(t.headers.is_empty());
        assert_eq!(
            t.auth,
            RequestAuth::Override(SavedAuthConfig::Basic(BasicAuthConfig {
                username: username.into(),
                password: password.into(),
                environments: vec![]
            }))
        );
    }
    let invalid = json!({"type":"basic","basic":{"username":"bad:name","password":"bar"}});
    assert_eq!(
        request(&json!("https://example.test"), Some(&invalid)),
        Err(Skip::Auth)
    );
}

#[test]
fn v3_yaml_fields_accept_mapping_and_ordered_forms() {
    let parent = json!({"type":"bearer","credentials":{"token":"{{token}}"}});
    let mut input = json!({
        "$kind":"http-request", "method":"POST", "url":"{{base}}/users/:id?limit=10",
        "queryParams":{"limit":10,"details":{"value":true,"disabled":true}},
        "pathVariables":{"id":"{{uid}}"},
        "headers":{"X-Trace":123,"X-Special":"{{value}}"},
        "body":{"type":"json","content":"{{payload}}"},
        "auth":{"type":"inherit","credentials":[]}
    });
    let t = request(&input, Some(&parent)).unwrap();
    assert_eq!(t.url_template, "{{base}}/users/{{uid}}");
    assert_eq!(
        t.query,
        [row("limit", "10", true), row("details", "true", false)]
    );
    assert_eq!(
        t.headers,
        [
            row("X-Trace", "123", true),
            row("X-Special", "{{value}}", true),
            row("Authorization", "Bearer {{token}}", true)
        ]
    );
    assert_eq!(
        t.body,
        HttpBody::Json {
            text: "{{payload}}".into()
        }
    );
    input["auth"] = json!({"type":"apikey","credentials":[{"key":"key","value":"key"},{"key":"value","value":42},{"key":"in","value":"query"}]});
    input["body"] = json!({"type":"urlencoded","content":{"email":"{{email}}"}});
    let t = request(&input, Some(&parent)).unwrap();
    assert_eq!(t.query.last(), Some(&row("key", "42", true)));
    assert_eq!(
        t.body,
        HttpBody::Form {
            fields: vec![row("email", "{{email}}", true)]
        }
    );
}

#[test]
fn unsupported_or_malformed_requests_are_skipped_in_full() {
    let base = json!({"method":"POST","url":"{{base}}"});
    for (field, value, reason) in [
        ("url", json!("  "), Skip::Invalid),
        ("url", json!("ws://example.test"), Skip::Invalid),
        ("method", json!("PROPFIND"), Skip::Method),
        ("body", json!({"mode":"formdata","formdata":[]}), Skip::Body),
        ("body", json!({"mode":"raw","raw":{}}), Skip::Body),
        (
            "header",
            json!([{"key":"a","value":"{{a}}","disabled":"false"}]),
            Skip::Invalid,
        ),
        ("auth", json!({"type":"oauth1"}), Skip::Auth),
        ("auth", json!({"type":"bearer","bearer":{}}), Skip::Auth),
        (
            "auth",
            json!({"type":"apikey","apikey":{"key":"{{dynamic}}","value":"k"}}),
            Skip::Auth,
        ),
    ] {
        let mut input = base.clone();
        input[field] = value;
        assert_eq!(request(&input, None), Err(reason));
    }
}
