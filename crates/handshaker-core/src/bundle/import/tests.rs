use std::{fs, io::Write};

use serde_json::json;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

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
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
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
        zip.start_file(name, options).unwrap();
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
        {"name":"Named","$kind":"http-request","method":"GET","url":"https://example.test","auth":{
            "type":"apikey","credentials":{"key":"X-Key","value":"{{api_token}}"}
        }},
        {"name":"Query","$kind":"http-request","method":"GET","url":"https://example.test","auth":{
            "type":"apikey","credentials":{"key":"k","value":"private-key","in":"query"}
        }}
    ]});
    let mut bundle = Bundle::new(vec![], vec![]);
    let preview = postman::convert(&doc, "test", &mut bundle).unwrap();
    assert_eq!((preview.requests, preview.variables), (5, 3));
    let c = &bundle.collections[0];
    let items = serde_json::to_string(&c.items).unwrap();
    assert!(!items.contains("private-key"));
    assert!(items.contains("{{type}} {{key}}"));
    assert!(items.contains("{{api_token}}"));
    for (name, value) in &c.variables {
        assert_eq!(value, "private-key");
        assert!(items.contains(&format!("{{{{{name}}}}}")));
    }
}

#[test]
fn api_key_dependencies_are_resolved_locally_but_hidden_from_mcp() {
    for (header, name) in [
        ("X-Key", "binding"),
        ("X-Api-Key", " key "),
        ("X-Api-Key", "$custom"),
        ("Authorization", "quoted\"name\\path"),
    ] {
        assert_api_key_private(header, name);
    }
}

fn assert_api_key_private(header: &str, name: &str) {
    use crate::vars::{resolve_string, VariableSet};
    let mut doc = collection();
    doc["auth"] = json!({"type":"apikey","apikey":[
        {"key":"in","value":"header"},{"key":"key","value":header},
        {"key":"value","value":format!("{{{{{name}}}}}")}
    ]});
    doc["variable"] = json!([
        {"key":name,"value":"{{indirect}}"},
        {"key":"indirect","value":"{{ exact name }}"},
        {"key":" exact name ","value":"test-only-credential"},
        {"key":"public","value":"visible"}
    ]);
    doc["item"] = json!([{"name":"View","request":{"method":"GET","url":"https://example.test"}}]);
    let mut bundle = Bundle::new(vec![], vec![]);
    postman::convert(&doc, "test", &mut bundle).unwrap();
    let c = bundle.collections.pop().unwrap();
    let Item::Request(req) = &c.items[0] else {
        panic!()
    };
    let RequestTemplate::Http(http) = &req.template else {
        panic!()
    };
    let vars = VariableSet {
        env: &Default::default(),
        collection: &c.variables.clone().into_iter().collect(),
    };
    assert_eq!(
        resolve_string(&http.headers[0].value, &vars).unwrap(),
        "test-only-credential"
    );
    let reply = catalog_details(c, &[]);
    assert_eq!(reply["variables"]["public"], "visible");
    assert!(reply["variables"][name].is_null(), "{header}: {name}");
    assert!(reply["variables"]["indirect"].is_null());
    assert!(reply["variables"][" exact name "].is_null());
    assert!(!reply.to_string().contains("test-only-credential"));
}

fn catalog_details(c: crate::collections::Collection, envs: &[Environment]) -> Value {
    use crate::{
        catalog,
        collections::{CollectionStore, InMemoryCollectionStore},
        mcp::McpConfig,
    };
    let dir = tempfile::tempdir().unwrap();
    let id = c.id.0.to_string();
    let store = InMemoryCollectionStore::new();
    store.upsert(c).unwrap();
    let config = McpConfig {
        enabled: true,
        ..Default::default()
    };
    catalog::execute(
        dir.path(),
        &store,
        config,
        envs,
        "get_collection",
        &json!({"view":"details","collection_id":id}),
        &|| false,
    )
    .unwrap()
    .reply
}

#[test]
fn catalog_follows_auth_references_across_environment_overrides() {
    for auth in [
        json!({"type":"basic","basic":{"username":"user","password":"{{ binding }}"}}),
        json!({"type":"apikey","apikey":{"key":"X-Key","value":"{{ binding }}"}}),
    ] {
        let mut doc = collection();
        doc["auth"] = auth;
        doc["variable"] = json!([
            {"key":" binding ","value":"synthetic-private-default"},
            {"key":"leaf","value":"synthetic-private-override"},
            {"key":"other","value":"synthetic-private-alternative"},
            {"key":"public","value":"visible"}
        ]);
        doc["item"] =
            json!([{"name":"View","request":{"method":"GET","url":"https://example.test"}}]);
        let mut bundle = Bundle::new(vec![], vec![]);
        postman::convert(&doc, "test", &mut bundle).unwrap();
        for (name, value) in [("Dev", "{{leaf}}"), ("QA", "{{other}}")] {
            let env = json!({"_postman_variable_scope":"environment","name":name,
                "values":[{"key":" binding ","value":value},{"key":"other","value":"{{ binding }}"}]});
            postman::convert(&env, name, &mut bundle).unwrap();
        }
        let c = bundle.collections.pop().unwrap();
        let reply = catalog_details(c, &bundle.environments);
        assert_eq!(reply["variables"], json!({"public":"visible"}));
        assert!(!reply.to_string().contains("synthetic-private"));
    }
}

#[test]
fn disabled_duplicate_api_keys_stay_editable_and_private_for_all_placements() {
    let old = json!({"key":"x-key","disabled":true,"value":"old-private-key"});
    let doc = json!({"$kind":"collection", "name":"Test","auth":{
        "type":"apikey","credentials":{"key":"X-Key","value":"current-private-key"}
    },"items":[
        {"name":"Get","$kind":"grpc-request","url":"example.test:443","methodPath":"Api/Get","metadata":[old]},
        {"name":"List","$kind":"http-request","method":"GET","url":"https://example.test","headers":[old]},
        {"name":"Query","$kind":"http-request","method":"GET","url":"https://example.test","queryParams":[old],
          "auth":{"type":"apikey","credentials":{"in":"query","key":"x-key","value":"current-private-key"}}}
    ]});
    let mut bundle = Bundle::new(vec![], vec![]);
    postman::convert(&doc, "test", &mut bundle).unwrap();
    let c = bundle.collections.pop().unwrap();
    assert_eq!(c.items.len(), 3);
    for item in &c.items {
        let Item::Request(req) = item else { panic!() };
        let rows = match &req.template {
            RequestTemplate::Grpc(t) => &t.metadata,
            RequestTemplate::Http(t) if !t.query.is_empty() => &t.query,
            RequestTemplate::Http(t) => &t.headers,
        };
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].enabled && rows[1].enabled);
        for (row, value) in rows.iter().zip(["old-private-key", "current-private-key"]) {
            let caps = crate::vars::VAR_RE.captures(&row.value).unwrap();
            assert_eq!(c.variables[&caps[1]], value);
        }
    }
    assert!(!catalog_details(c, &[]).to_string().contains("private-key"));
}

#[test]
fn moving_an_identified_request_updates_it_in_place_and_retains_usage() {
    let convert = |folder: &str, title: &str, url: &str| {
        let mut doc = collection();
        doc["item"] = json!([{"name":folder,"item":[
            {"id":"stable","name":title,"request":url}
        ]}]);
        let mut bundle = Bundle::new(vec![], vec![]);
        postman::convert(&doc, "test", &mut bundle).unwrap();
        bundle.collections.pop().unwrap()
    };
    let mut local = convert("Before", "Start", "https://old.test");
    local.pinned = true;
    let Item::Folder(before) = &mut local.items[0] else {
        panic!()
    };
    let Item::Request(req) = &mut before.items[0] else {
        panic!()
    };
    req.use_count = 7;
    let id = req.id;
    let imported = convert("After", "Finish", "https://new.test");
    let merged = postman::merge_postman_collection(local, imported.clone());
    assert!(merged.pinned);
    let [Item::Folder(old), Item::Folder(new)] = &merged.items[..] else {
        panic!()
    };
    assert!(old.items.is_empty());
    let [Item::Request(req)] = &new.items[..] else {
        panic!()
    };
    assert_eq!(req.id, id);
    assert_eq!(req.name, "Finish");
    assert_eq!(req.use_count, 7);
    let RequestTemplate::Http(http) = &req.template else {
        panic!()
    };
    assert_eq!(http.url_template, "https://new.test");
    assert_eq!(
        postman::merge_postman_collection(merged.clone(), imported),
        merged
    );
}

#[test]
fn native_git_zip_assembles_http_grpc_and_variables_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.zip");
    let mut zip = ZipWriter::new(File::create(&path).unwrap());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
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
        zip.start_file(format!("postman/{path}"), options).unwrap();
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
    let by_name = |batch: &ImportFile| {
        batch
            .bundle
            .environments
            .iter()
            .map(|env| (env.name.clone(), env.variables.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let reverse = read_import(&paths.into_iter().rev().collect::<Vec<_>>()).unwrap();
    assert_eq!(by_name(&import), by_name(&reverse));
    assert!(by_name(&import).contains_key("Test (3)"));
    assert_eq!(import.postman[2].name, import.bundle.environments[1].name);
    assert_eq!(import.bundle.environments[2].name, "Test (2)");
    assert!(import.bundle.collections.is_empty());
}

#[test]
fn environment_sources_survive_reverse_order_local_edits_restart_and_subset_import() {
    use crate::env::{file_store::FileEnvironmentStore, EnvironmentStore};
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("environments.json");
    let store = FileEnvironmentStore::load(profile.clone()).unwrap();
    let doc = |id: &str, host: &str| {
        json!({"id":id,"name":"Dev","_postman_variable_scope":"environment",
        "values":[{"key":"host","value":host}]})
        .to_string()
    };
    let zip_path = dir.path().join("workspace.zip");
    let mut zip = ZipWriter::new(File::create(&zip_path).unwrap());
    zip.start_file("environment/a.json", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(doc("one", "a.test").as_bytes()).unwrap();
    drop(zip.finish().unwrap());
    let loose = dir.path().join("dev.json");
    fs::write(&loose, doc("two", "b.test")).unwrap();
    let mut paths = [zip_path, loose].map(|p| p.to_string_lossy().into_owned());
    let first = read_import(&paths).unwrap();
    let original = first.bundle.environments;
    assert_ne!(original[0].name, original[1].name);
    store.merge_import(original.clone()).unwrap();
    for mut env in store.list() {
        env.postman_source = None; // a GUI edit does not carry the hidden source ID
        env.variables.insert("extra".into(), "kept".into());
        store.upsert(env).unwrap();
    }
    drop(store);
    let store = FileEnvironmentStore::load(profile).unwrap();
    paths.reverse();
    let reversed = read_import_for_profile(&paths, &store.list()).unwrap();
    assert_eq!(
        reversed.bundle.environments,
        [original[1].clone(), original[0].clone()]
    );
    store.merge_import(reversed.bundle.environments).unwrap();
    for path in &paths {
        let one = read_import_for_profile(std::slice::from_ref(path), &store.list()).unwrap();
        let env = &one.bundle.environments[0];
        let existing = store.get(&one.postman[0].name).unwrap();
        assert_eq!(existing.variables["host"], env.variables["host"]);
        assert_eq!(existing.variables["extra"], "kept");
    }
    fs::write(&paths[0], doc("two", "updated.test")).unwrap();
    let updated = read_import_for_profile(&paths[..1], &store.list()).unwrap();
    store.merge_import(updated.bundle.environments).unwrap();
    assert_eq!(
        store.get(&original[1].name).unwrap().variables["host"],
        "updated.test"
    );
    assert_eq!(
        store.get(&original[0].name).unwrap().variables["host"],
        "a.test"
    );
    fs::write(&paths[0], doc("three", "c.test")).unwrap();
    let third = read_import_for_profile(&paths[..1], &store.list()).unwrap();
    assert_eq!(third.postman[0].name, "Dev (3)");
    let stale = read_import_for_profile(&paths[1..], &store.list()).unwrap();
    let mut renamed = original[0].clone();
    renamed.name = "Local".into();
    store.rename(&original[0].name, renamed).unwrap();
    assert!(store.merge_import(stale.bundle.environments).is_err());
    assert!(store.get(&original[0].name).is_none());
    let fresh = read_import_for_profile(&paths[1..], &store.list()).unwrap();
    assert_eq!(fresh.postman[0].name, "Local");
    assert!(matches!(
        read_import(&[paths[0].clone(), paths[0].clone()]),
        Err(CoreError::Import(ImportProblem::DuplicateEnvironment))
    ));
}

#[test]
fn unsupported_or_ambiguous_documents_and_future_native_versions_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.json");
    for doc in [
        json!({"name":"other","values":[]}),
        json!({"_postman_variable_scope":"environment","name":" ","values":[]}),
        json!({"info":{"schema":"https://example.test/collection.json","name":"test"},"item":[]}),
        json!({"$kind":"collection","name":"Ambiguous","items":[
            {"id":"same","name":"A","$kind":"http-request","method":"GET","url":"https://a.test"},
            {"name":"Nested","$kind":"collection","items":[
                {"id":"same","name":"B","$kind":"http-request","method":"GET","url":"https://b.test"}
            ]}
        ]}),
        json!({"schema_version":999,"data":Bundle::new(vec![], vec![])}),
        json!({"schema_version":1,"data":{"kind":"foreign","collections":[],"environments":[]}}),
    ] {
        fs::write(&path, doc.to_string()).unwrap();
        assert!(load(&path).is_err());
    }
    fs::write(&path, b"not-json-sensitive").unwrap();
    assert!(matches!(
        load(&path),
        Err(CoreError::Import(ImportProblem::InvalidJson {
            line: 1,
            ..
        }))
    ));
    let invalid_backup = json!({"schema_version":1,"data":{"kind":"synthetic-private","collections":[],"environments":[]}});
    fs::write(&path, invalid_backup.to_string()).unwrap();
    assert!(matches!(
        load(&path),
        Err(CoreError::Import(ImportProblem::InvalidBackup))
    ));
    let path = dir.path().join("bad.zip");
    let mut zip = ZipWriter::new(File::create(&path).unwrap());
    zip.start_file("../collection/escape.json", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(collection().to_string().as_bytes()).unwrap();
    drop(zip.finish().unwrap());
    assert!(matches!(
        load(&path),
        Err(CoreError::Import(ImportProblem::UnsafeArchivePath))
    ));
}

#[test]
fn computed_api_key_dependencies_stay_out_of_catalog_responses() {
    use crate::vars::{resolve_string, VariableSet};
    for (header, binding) in [
        ("X-Key", "{{{{pick}}}}"),
        ("X-Api-Key", "{{opening}}{{pick}}}}"),
        ("X-Key", "{{left}}{{left}}leaf}}"),
    ] {
        let mut doc = collection();
        doc["auth"] = json!({"type":"apikey","apikey":{"key":header,"value":"{{binding}}"}});
        doc["variable"] = json!([{"key":"leaf","value":"synthetic-private"}]);
        doc["item"] = json!([{"name":"View","request":"https://example.test"}]);
        let env = json!({"_postman_variable_scope":"environment","name":"Dev","values":[
            {"key":"binding","value":binding},{"key":"pick","value":"leaf"},
            {"key":"opening","value":"{{"},{"key":"left","value":"{"}
        ]});
        let mut bundle = Bundle::new(vec![], vec![]);
        postman::convert(&doc, "test", &mut bundle).unwrap();
        postman::convert(&env, "dev", &mut bundle).unwrap();
        let c = bundle.collections.pop().unwrap();
        let Item::Request(req) = &c.items[0] else {
            panic!()
        };
        let RequestTemplate::Http(http) = &req.template else {
            panic!()
        };
        let vars = VariableSet {
            env: &bundle.environments[0]
                .variables
                .clone()
                .into_iter()
                .collect(),
            collection: &c.variables.clone().into_iter().collect(),
        };
        assert_eq!(
            resolve_string(&http.headers[0].value, &vars).unwrap(),
            "synthetic-private"
        );
        let details = catalog_details(c, &bundle.environments);
        assert!(details["variables"]["leaf"].is_null());
        assert!(!details.to_string().contains("synthetic-private"));
    }
}

#[test]
fn computed_basic_password_resolves_locally_but_stays_out_of_catalog_details() {
    use crate::auth::{RequestAuth, SavedAuthConfig};
    use crate::vars::{resolve_string, VariableSet};

    let mut doc = collection();
    doc["auth"] = json!({"type":"basic","basic":{"username":"user","password":"{{binding}}"}});
    doc["variable"] = json!([{"key":"leaf","value":"synthetic-private"}]);
    doc["item"] = json!([{"name":"View","request":"https://example.test"}]);
    let env = json!({"_postman_variable_scope":"environment","name":"Dev","values":[
        {"key":"binding","value":"{{{{pick}}}}"},{"key":"pick","value":"leaf"}
    ]});
    let mut bundle = Bundle::new(vec![], vec![]);
    postman::convert(&doc, "test", &mut bundle).unwrap();
    postman::convert(&env, "dev", &mut bundle).unwrap();
    let c = bundle.collections.pop().unwrap();
    let Item::Request(req) = &c.items[0] else {
        panic!()
    };
    let RequestTemplate::Http(http) = &req.template else {
        panic!()
    };
    let RequestAuth::Override(SavedAuthConfig::Basic(basic)) = &http.auth else {
        panic!()
    };
    let vars = VariableSet {
        env: &bundle.environments[0]
            .variables
            .clone()
            .into_iter()
            .collect(),
        collection: &c.variables.clone().into_iter().collect(),
    };
    assert_eq!(
        resolve_string(&basic.password, &vars).unwrap(),
        "synthetic-private"
    );
    let details = catalog_details(c, &bundle.environments);
    assert!(details["variables"]["leaf"].is_null());
    assert!(!details.to_string().contains("synthetic-private"));
}
