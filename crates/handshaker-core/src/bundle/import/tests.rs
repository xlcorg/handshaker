use std::{fs, io::Write};

use serde_json::json;
use zip::{write::SimpleFileOptions, ZipWriter};

use super::*;
use crate::{
    bundle::PostmanKind,
    collections::{Item, RequestTemplate},
};

fn collection() -> Value {
    json!({
        "info": {
            "_postman_id":"one",
            "schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json",
            "name":"Orders",
            "description":{"content":"Order endpoints"}
        },
        "auth":{"type":"bearer","bearer":[{"key":"token","value":"{{key}}"}]},
        "variable":[{"key":"host","value":"https://example.test"},{"key":"number","value":2}],
        "item":[
            {"name":"List","request":"{{host}}/all"},
            {"name":"List","request":"{{host}}/recent"},
            {"name":"Admin","auth":{"type":"noauth"},"item":[
                {"name":"Reload","request":{"method":"POST","url":"{{host}}/reload"}},
                {"name":"Unsupported","request":{"url":"{{host}}","method":"TRACE"}},
                {"name":"Binary","request":{"url":"{{host}}","method":"POST","body":{"mode":"file"}}},
                {"name":"Custom","request":{"url":"{{host}}","method":"GET","auth":{"type":"hawk"}}}
            ],"event":[{"listen":"test","script":{"exec":["throw new Error()"]}}]}
        ]
    })
}

fn load(path: &Path) -> Result<ImportFile, CoreError> {
    read_import(&[path.to_string_lossy().into_owned()])
}

#[test]
fn postman_dump_imports_nested_collections_environments_and_globals_without_extraction() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dump.zip");
    let mut zip = ZipWriter::new(File::create(&path).unwrap());
    for (name, doc) in [
        ("export/archive.json", json!({"collection":["one"]})),
        ("export/collection/one.json", collection()),
        (
            "export/environment/two.json",
            json!({"name":"Local","values":[
                {"key":"flag","value":false},{"key":"key","value":"token_value","enabled":false},
                {"key":"empty","value":""},{"key":"flag","value":true},{"key":"","value":"unused"}
            ]}),
        ),
        (
            "export/globals/three.json",
            json!({"values":[{"key":"api","value":"{{host}}/v1"}]}),
        ),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(doc.to_string().as_bytes()).unwrap();
    }
    drop(zip.finish().unwrap());

    let import = load(&path).unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let summary = &import.postman[0];
    assert_eq!(
        (summary.requests, summary.grpc_requests, summary.variables),
        (3, 0, 2)
    );
    assert_eq!(
        (
            summary.skipped_method,
            summary.skipped_body,
            summary.skipped_auth
        ),
        (1, 1, 1)
    );
    assert!(summary.has_scripts);
    let c = &import.bundle.collections[0];
    assert_eq!(c.description.as_deref(), Some("Order endpoints"));
    assert_eq!(c.variables["number"], "2");
    assert_ne!(c.items[0].id(), c.items[1].id());
    let Item::Request(req) = &c.items[0] else {
        panic!()
    };
    let RequestTemplate::Http(http) = &req.template else {
        panic!()
    };
    assert_eq!(http.headers[0].value, "Bearer {{key}}");
    let Item::Folder(folder) = &c.items[2] else {
        panic!()
    };
    assert_eq!(folder.items.len(), 1);
    let Item::Request(req) = &folder.items[0] else {
        panic!()
    };
    let RequestTemplate::Http(http) = &req.template else {
        panic!()
    };
    assert!(http.headers.is_empty());

    assert_eq!(import.bundle.environments[0].variables["flag"], "true");
    assert_eq!(import.bundle.environments[0].variables["empty"], "");
    assert_eq!(import.postman[1].skipped_variables, 3);
    assert!(!import.bundle.environments[0].variables.contains_key("key"));
    assert_eq!(import.postman[2].kind, PostmanKind::Globals);
    assert_eq!(
        import.bundle.environments[1].variables["api"],
        "{{host}}/v1"
    );
    assert_eq!(load(&path).unwrap().fingerprint, import.fingerprint);

    // Select a data dump and a separately exported environment together.
    let extra = dir.path().join("QA.postman_environment.json");
    fs::write(
        &extra,
        r#"{"name":"QA","values":[{"key":"id","value":"1"}]}"#,
    )
    .unwrap();
    let files = [path, extra].map(|p| p.to_string_lossy().into_owned());
    let batch = read_import(&files).unwrap();
    assert_eq!(batch.bundle.collections[0].items, c.items);
    assert_eq!(batch.bundle.environments.len(), 3);
    assert!(batch.bundle.environments.iter().any(|e| e.name == "QA"));
}

#[test]
fn incomplete_requests_remain_editable_but_local_paths_and_ntlm_secrets_are_omitted() {
    let mut doc = collection();
    doc["item"] = json!([
        {"name":"Missing URL","request":{"method":"GET"}},
        {"name":"Upload","request":{"method":"POST","url":"{{host}}","body":{
            "mode":"formdata","formdata":[
                {"key":"upload","type":"file","src":"private-path"},
                {"key":"text","type":"text","value":"{{number}}","disabled":true}
            ]
        }}},
        {"name":"Windows","request":{"method":"GET","url":"{{host}}","auth":{
            "type":"ntlm","ntlm":{"password":"private-password"}
        }}}
    ]);
    let mut bundle = Bundle::new(vec![], vec![]);
    let preview = postman::convert(&doc, "test", &mut bundle).unwrap();
    assert_eq!((preview.requests, preview.review_requests), (3, 3));
    let items = &bundle.collections[0].items;
    let json = serde_json::to_string(items).unwrap();
    assert!(!json.contains("private-"));
    let http = |i: usize| {
        let Item::Request(req) = &items[i] else {
            panic!()
        };
        let RequestTemplate::Http(t) = &req.template else {
            panic!()
        };
        t
    };
    assert!(http(0).url_template.is_empty());
    assert!(http(1).import_review.as_ref().unwrap().multipart);
    let crate::http::HttpBody::Form { fields } = &http(1).body else {
        panic!()
    };
    assert_eq!(fields[0].key, "upload");
    assert!(!fields[0].enabled && !fields[1].enabled);
    assert_eq!(fields[1].value, "{{number}}");
    assert!(http(2).import_review.as_ref().unwrap().ntlm);
}

#[test]
fn literal_api_keys_stay_out_of_http_rows_and_grpc_metadata() {
    let doc = json!({"$kind":"collection", "name":"Test","auth":{
        "type":"apikey","credentials":{"key":"X-Key","value":"private-key"}
    },"items":[
        {"name":"Get","$kind":"grpc-request","url":"example.test:443","methodPath":"Api/Get"},
        {"name":"List","$kind":"http-request","method":"GET","url":"https://example.test"},
        {"name":"Auth","$kind":"http-request","method":"GET","url":"https://example.test","auth":{
            "type":"apikey","credentials":{"key":"Authorization","value":"{{type}} {{key}}"}
        }},
        {"name":"Query","$kind":"http-request","method":"GET","url":"https://example.test","auth":{
            "type":"apikey","credentials":{"key":"k","value":"private-key","in":"query"}
        }}
    ]});
    let mut bundle = Bundle::new(vec![], vec![]);
    let preview = postman::convert(&doc, "test", &mut bundle).unwrap();
    assert_eq!((preview.requests, preview.variables), (4, 3));
    let c = &bundle.collections[0];
    let items = serde_json::to_string(&c.items).unwrap();
    assert!(!items.contains("private-key"));
    assert!(items.contains("{{type}} {{key}}"));
    for (name, value) in &c.variables {
        assert_eq!(value, "private-key");
        assert!(items.contains(&format!("{{{{{name}}}}}")));
    }
}

#[test]
fn native_git_zip_assembles_http_grpc_and_variables_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.zip");
    let mut zip = ZipWriter::new(File::create(&path).unwrap());
    for (path, text) in [
        (
            "collections/Store/.resources/definition.yaml",
            "$kind: collection\nvariables:\n  shop: public\n  id: 1",
        ),
        (
            "collections/Store/Orders/.resources/definition.yaml",
            "$kind: collection\norder: 1",
        ),
        (
            "collections/Store/Orders/Read.request.yml",
            r#"$kind: grpc-request
url: "{{server}}"
methodPath: /shop.Orders/Read
metadata:
  x-store: "{{shop}}"
message:
  content: '{"id":{{id}}}'
settings:
  secureConnection: true"#,
        ),
        (
            "collections/Store/Orders/Read.resources/examples/example.example.yaml",
            "not a request",
        ),
        (
            "collections/Store/Home.request.yaml",
            "$kind: http-request\nmethod: GET\nurl: https://example.test\norder: 2",
        ),
        (
            "collections/Second/Check.request.yaml",
            "$kind: http-request\nmethod: GET\nurl: https://test.example",
        ),
        (
            "environments/Dev.environment.yaml",
            "name: Dev\nvalues:\n  - key: server\n    value: example.test:443",
        ),
        (
            "globals/Workspace.globals.yaml",
            "values:\n  local: example.test:80",
        ),
        ("unrelated.json", "not JSON"),
    ] {
        zip.start_file(format!("postman/{path}"), SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    drop(zip.finish().unwrap());
    let import = load(&path).unwrap();
    assert_eq!(import.bundle.collections.len(), 2);
    assert_eq!(import.bundle.environments.len(), 2);
    assert_eq!(
        import.bundle.environments[0].variables["server"],
        "example.test:443"
    );
    let c = &import.bundle.collections[1];
    let preview = import.postman.iter().find(|p| p.name == "Store").unwrap();
    assert_eq!((preview.requests, preview.grpc_requests), (2, 1));
    assert_eq!(c.variables["shop"], "public");
    let Item::Folder(folder) = &c.items[0] else {
        panic!()
    };
    let Item::Request(req) = &folder.items[0] else {
        panic!()
    };
    let RequestTemplate::Grpc(grpc) = &req.template else {
        panic!()
    };
    assert_eq!(req.name, "Read");
    assert_eq!(grpc.tls_override, Some(true));
    assert_eq!(grpc.metadata[0].value, "{{shop}}");
    assert_eq!(c.items[1].name(), "Home");
    assert_eq!(load(&path).unwrap().bundle.collections[1].id, c.id);
}

#[test]
fn ignored_only_sources_are_reported_but_not_created_and_duplicate_names_are_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let paths = [
        json!({"$kind":"collection","name":"Socket","items":[{"$kind":"websocket-request","name":"Read"}]}),
        json!({"_postman_variable_scope":"environment","name":"Test","values":[{"key":"x","value":"a"}]}),
        json!({"_postman_variable_scope":"environment","name":"Test","values":[{"key":"x","value":"b"}]}),
        json!({"_postman_variable_scope":"globals","name":"Globals","values":[{"key":"secret","secret":true}]}),
        json!({"_postman_variable_scope":"environment","name":"Test (2)","values":[]}),
    ].into_iter().enumerate().map(|(i, doc)| {
        let path = dir.path().join(format!("{i}.json"));
        fs::write(&path, format!("\u{feff}{doc}")).unwrap();
        path.to_string_lossy().into_owned()
    }).collect::<Vec<_>>();
    let import = read_import(&paths).unwrap();
    assert_eq!(import.postman.len(), 5);
    assert_eq!(import.postman[0].skipped_method, 1);
    assert_eq!(import.postman[3].skipped_variables, 1);
    assert_eq!(import.bundle.environments.len(), 3);
    assert_eq!(import.bundle.environments[1].name, "Test (3)");
    assert_eq!(import.postman[2].name, "Test (3)");
    assert_eq!(import.bundle.environments[2].name, "Test (2)");
    assert!(import.bundle.collections.is_empty());
}

#[test]
fn unsupported_or_ambiguous_documents_and_future_native_versions_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.json");
    for doc in [
        json!({"name":"other","values":[]}),
        json!({"_postman_variable_scope":"environment","name":" ","values":[]}),
        json!({"info":{"schema":"https://example.test/collection.json","name":"test"},"item":[]}),
        json!({"schema_version":999,"data":Bundle::new(vec![], vec![])}),
        json!({"schema_version":1,"data":{"kind":"foreign","collections":[],"environments":[]}}),
    ] {
        fs::write(&path, doc.to_string()).unwrap();
        assert!(load(&path).is_err());
    }
    fs::write(&path, b"not-json-sensitive").unwrap();
    assert!(!load(&path).unwrap_err().to_string().contains("sensitive"));
    let path = dir.path().join("bad.zip");
    let mut zip = ZipWriter::new(File::create(&path).unwrap());
    zip.start_file("../collection/escape.json", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(collection().to_string().as_bytes()).unwrap();
    drop(zip.finish().unwrap());
    assert!(load(&path).is_err());
}
