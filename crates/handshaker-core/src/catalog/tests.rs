use super::*;
use crate::{
    auth::{OAuth2ClientCredentialsConfig, RequestAuth, SavedAuthConfig},
    collections::{CollectionId, FileCollectionStore, RequestTemplate},
    mcp::{load_mcp_config, store_mcp_config},
};
use tempfile::{tempdir, TempDir};
struct Lab {
    dir: TempDir,
    store: FileCollectionStore,
    environments: Vec<crate::env::Environment>,
}
impl Lab {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let store = FileCollectionStore::load(dir.path().join("collections")).unwrap();
        let cfg = McpConfig {
            enabled: true,
            ..Default::default()
        };
        store_mcp_config(dir.path(), &cfg).unwrap();
        Self {
            dir,
            store,
            environments: vec![],
        }
    }
    fn with_env(vars: &[(&str, &str)]) -> Self {
        let mut lab = Self::new();
        lab.environments.push(crate::env::Environment {
            name: "Dev".into(),
            variables: vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            color: None,
            postman_source: None,
        });
        lab
    }
    fn call(&self, tool: &str, args: Value) -> Result<Value> {
        execute(
            self.dir.path(),
            &self.store,
            self.cfg(),
            &self.environments,
            tool,
            &args,
            &|| false,
        )
        .map(|o| o.reply)
    }
    fn cfg(&self) -> McpConfig {
        load_mcp_config(self.dir.path()).unwrap()
    }
    fn configure(&self, f: impl FnOnce(&mut McpConfig)) {
        let mut cfg = self.cfg();
        f(&mut cfg);
        store_mcp_config(self.dir.path(), &cfg).unwrap();
    }
    fn create(&self, name: &str, n: usize) -> Value {
        let items:Vec<_>=(0..n).map(|i|json!({"type":"request","name":format!("Get {i}"),"protocol":"http","method":"GET","url_template":"https://example.test/items/{{id}}","query":[{"key":"q","value":"1","enabled":true},{"key":"q","value":"2","enabled":true}]})).collect();
        self.call(
            "create_collection",
            json!({"operation_id":Uuid::new_v4(),"collection":{"name":name,"items":items}}),
        )
        .unwrap()
    }
    fn get(&self, root: &Value) -> Value {
        self.call(
            "get_collection",
            json!({"collection_id":root["collection_id"],"view":"details"}),
        )
        .unwrap()
    }
    fn edit(&self, root: &Value, ops: Value) -> Result<Value> {
        self.call("edit_collection",json!({"operation_id":Uuid::new_v4(),"collection_id":root["collection_id"],"expected_revision":root["revision"],"operations":ops}))
    }
    fn allow(&self, request: Uuid) {
        self.configure(|cfg| {
            cfg.allowed_request_ids.insert(request);
            cfg.approvals = Some(storage::execution_keys(&self.store.catalog_snapshot()));
        });
    }
    fn authenticated(&self) -> Value {
        let root = self.create("Payments", 1);
        let mut c = self
            .store
            .get(CollectionId(id(&root["collection_id"]).unwrap()))
            .unwrap();
        c.auth = SavedAuthConfig::OAuth2ClientCredentials(OAuth2ClientCredentialsConfig {
            token_url: "https://login.example.test".into(),
            client_id: "client".into(),
            client_secret: "{{binding}}".into(),
            scopes: vec![],
            header_name: "authorization".into(),
            prefix: "Bearer ".into(),
            environments: vec![],
        });
        c.variables
            .insert("binding".into(), "{{private_input}}".into());
        c.variables
            .insert("private_input".into(), "synthetic-private".into());
        c.variables.insert("alias".into(), "{{binding}}".into());
        c.variables
            .insert("base_url".into(), "https://example.test".into());
        self.store.upsert(c).unwrap();
        self.get(&root)
    }
}

#[test]
fn new_requests_inherit_collection_auth_without_granting_execution() {
    let lab = Lab::new();
    let root = lab.authenticated();
    let existing = id(&root["nodes"][0]["id"]).unwrap();
    lab.allow(existing);
    let prior = lab.cfg();
    let auth = lab.store.list()[0].auth.clone();
    let result = lab.edit(&root, json!([
        {"op":"add_request","parent":null,"request":{"type":"request","name":"Default",
            "protocol":"http","method":"GET","url_template":"{{base_url}}/one"}},
        {"op":"add_request","parent":null,"request":{"type":"request","name":"Explicit",
            "protocol":"http","method":"GET","url_template":"{{base_url}}/two","auth_mode":"inherit"}},
        {"op":"add_request","parent":null,"request":{"type":"request","name":"Public",
            "protocol":"http","method":"GET","url_template":"https://example.test/public","auth_mode":"off"}},
        {"op":"add_request","parent":null,"request":{"type":"request","name":"Echo",
            "protocol":"grpc","address_template":"example.test:443","service":"test.Echo",
            "method":"Send","body_template":"{}"}}
    ])).unwrap();
    assert_eq!(result["counts"]["requests_created"], 4);
    assert_eq!(lab.cfg().allowed_request_ids, prior.allowed_request_ids);
    assert_eq!(lab.cfg().approvals, prior.approvals);
    let saved = &lab.store.list()[0];
    assert_eq!(saved.auth, auth);
    let modes: Vec<_> = saved
        .items
        .iter()
        .skip(1)
        .map(|item| {
            let Item::Request(req) = item else { panic!() };
            match &req.template {
                RequestTemplate::Http(h) => h.auth.clone(),
                RequestTemplate::Grpc(g) => RequestAuth::from_grpc(&g.auth),
            }
        })
        .collect();
    assert_eq!(
        modes,
        [
            RequestAuth::Inherit,
            RequestAuth::Inherit,
            RequestAuth::Override(SavedAuthConfig::None),
            RequestAuth::Inherit
        ]
    );
    let details = lab.get(&result);
    assert!(!details.to_string().contains("synthetic-private"));
    assert_eq!(details["nodes"][1]["template"]["auth_mode"], "inherit");
    let err = lab
        .edit(
            &details,
            json!([{"op":"set_variable","key":"base_url","value":"https://other.example.test"}]),
        )
        .unwrap_err();
    assert_eq!(err.code, Code::NotAllowed);
    assert_eq!(err.reason.as_deref(), Some("protected_variable"));
    let reroute = lab
        .edit(
            &details,
            json!([{
                "op":"patch_request","item":existing,"protocol":"http",
                "patch":{"url_template":"https://other.example.test"}
            }]),
        )
        .unwrap_err();
    assert_eq!(reroute.reason.as_deref(), Some("collection_auth"));
    assert_eq!(reroute.field_path.as_deref(), Some("/operations/0/patch"));
}

#[test]
fn add_request_denials_identify_the_operation_without_disclosing_inputs() {
    let lab = Lab::new();
    let root = lab.authenticated();
    for (fields, reason, path) in [
        (
            json!({"url_template":"https://example.test/{{private_input}}"}),
            "protected_reference",
            "/operations/1/request/url_template",
        ),
        (
            json!({"body":{"kind":"text","text":"{{alias}}"}}),
            "protected_reference",
            "/operations/1/request/body/text",
        ),
        (
            json!({"url_template":"https://example.test/{{{{pick}}}}"}),
            "protected_reference",
            "/operations/1/request/url_template",
        ),
        (
            json!({"url_template":"https://example.test/?q=synthetic-private"}),
            "protected_url",
            "/operations/1/request/url_template",
        ),
        (
            json!({"headers":[{"key":"Authorization","value":"synthetic-private","enabled":true}]}),
            "protected_key",
            "/operations/1/request/headers/0/key",
        ),
    ] {
        let mut request = json!({"type":"request","name":"Probe","protocol":"http","method":"GET","url_template":"https://example.test"});
        request
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let err = lab
            .edit(
                &root,
                json!([
                    {"op":"create_folder","ref":"@draft","name":"Draft","parent":null},
                    {"op":"add_request","request":request,"parent":null}
                ]),
            )
            .unwrap_err();
        assert_eq!(err.code, Code::NotAllowed);
        assert_eq!(err.reason.as_deref(), Some(reason));
        assert_eq!(err.field_path.as_deref(), Some(path));
        assert!(err.next_action.is_some());
        assert!(!json!(err).to_string().contains("synthetic-private"));
        assert!(!json!(err).to_string().contains("private_input"));
    }
    assert_eq!(lab.get(&root), root);
}

#[test]
fn inheriting_auth_does_not_bypass_certificate_verification_policy() {
    let lab = Lab::new();
    let root = lab.authenticated();
    let mut c = lab.store.list().remove(0);
    c.skip_tls_verify = true;
    lab.store.upsert(c).unwrap();
    let details = lab.get(&root);
    let err = lab
        .edit(
            &details,
            json!([{
                "op":"add_request","parent":null,"request":{"type":"request","name":"Probe",
                "protocol":"http","method":"GET","url_template":"https://example.test"}
            }]),
        )
        .unwrap_err();
    assert_eq!(err.code, Code::NotAllowed);
    assert_eq!(err.reason.as_deref(), Some("tls_verification_disabled"));
    assert_eq!(err.field_path.as_deref(), Some("/operations/0/request"));
    assert_eq!(lab.get(&root), details);
}

#[test]
fn create_denial_omits_user_supplied_variable_names() {
    let err = Lab::new()
        .call(
            "create_collection",
            json!({
                "operation_id":Uuid::new_v4(),
                "collection":{"name":"Test","items":[], "variables":{"private/name":"[REDACTED]"}}
            }),
        )
        .unwrap_err();
    assert_eq!(err.reason.as_deref(), Some("protected_text"));
    assert_eq!(err.field_path.as_deref(), Some("/collection/variables"));
    assert!(!json!(err).to_string().contains("private"));
}

#[test]
fn organize_one_hundred_without_reading_bodies_or_granting_execution() {
    let lab = Lab::new();
    let root = lab.create("Payments", 100);
    assert_eq!(root["counts"]["requests_created"], 100);
    assert_eq!(root["missing_inputs"], json!(["id"]));
    assert!(lab.cfg().allowed_request_ids.is_empty());
    let cid = id(&root["collection_id"]).unwrap();
    let prior = lab.get(&root);
    let req = id(&prior["nodes"][0]["id"]).unwrap();
    assert_eq!(prior["nodes"][0]["template"]["query"][1]["value"], "2");
    lab.allow(req);
    let outline = lab
        .call("get_collection", json!({"collection_id":cid}))
        .unwrap();
    assert!(outline["nodes"][0].get("template").is_none());
    let mut ops = vec![];
    for (n, items) in outline["nodes"].as_array().unwrap().chunks(20).enumerate() {
        let key = format!("@f{n}");
        ops.push(json!({"op":"create_folder","ref":key,"name":"Group","parent":null}));
        ops.push(json!({"op":"move_items","items":items.iter().map(|i|&i["id"]).collect::<Vec<_>>(),"parent":key}));
    }
    let mut bad = ops.clone();
    bad.push(json!({"op":"move_items","items":["@f0"],"parent":"@f0"}));
    assert_eq!(
        lab.edit(&root, json!(bad))
            .unwrap_err()
            .field_path
            .as_deref(),
        Some("/operations/10/parent")
    );
    assert_eq!(lab.store.list()[0].items.len(), 100);
    let result = lab.edit(&root, json!(ops)).unwrap();
    assert_eq!(result["counts"]["items_moved"], 100);
    assert_eq!(lab.store.list()[0].items.len(), 5);
    assert!(lab.cfg().allowed_request_ids.contains(&req));
    let version = result["previous_version_id"].as_str().unwrap();
    let (_, prior) = versions::load(lab.dir.path(), version.parse().unwrap()).unwrap();
    assert_eq!(prior.len(), 1);
    assert_eq!(prior[0].collection.items.len(), 100);
    assert_eq!(
        lab.edit(&root, json!([{"op":"rename_item","item":req,"name":"x"}]))
            .unwrap_err()
            .code,
        Code::Conflict
    );
}
#[test]
fn previews_and_receipts_survive_restart_without_send_or_delete_access() {
    let mut lab = Lab::new();
    let mut args =
        json!({"operation_id":Uuid::new_v4(),"dry_run":true,"collection":{"name":"A","items":[]}});
    assert_eq!(
        lab.call("create_collection", args.clone()).unwrap()["status"],
        "preview"
    );
    assert!(lab.store.list().is_empty());
    assert!(!lab.dir.path().join("agent-catalog").exists());
    args["dry_run"] = json!(false);
    let result = lab.call("create_collection", args.clone()).unwrap();
    lab.store = FileCollectionStore::load(lab.dir.path().join("collections")).unwrap();
    assert_eq!(lab.call("create_collection", args.clone()).unwrap(), result);
    assert_eq!(lab.store.list().len(), 1);
    let list = lab.call("list_collections", json!({})).unwrap();
    assert_eq!(list["allow_deletion"], false);
    assert_eq!(list["collections"][0]["id"], result["collection_id"]);
    assert!(!lab.cfg().allow_deletion);
    assert!(lab.cfg().allowed_request_ids.is_empty());
    args["collection"]["name"] = json!("B");
    assert_eq!(
        lab.call("create_collection", args)
            .unwrap_err()
            .reason
            .as_deref(),
        Some("operation_id_reused")
    );
}
#[test]
fn a_desktop_commit_makes_the_expected_revision_of_an_agent_stale() {
    let lab = Lab::new();
    let root = lab.create("API", 1);
    let root = lab.get(&root);
    let before = lab.store.list();
    let mut after = before.clone();
    after[0].description = Some("desktop".into());
    history::commit(lab.dir.path(), &lab.store, before, after.clone(), "edit").unwrap();
    let rename = json!([{"op":"set_properties","patch":{"name":"Agent"}}]);
    let error = lab.edit(&root, rename.clone()).unwrap_err();
    assert_eq!(error.code, Code::Conflict);
    assert_eq!(lab.store.list(), after);
    lab.edit(&lab.get(&root), rename).unwrap();
}

#[test]
fn edit_revokes_execution_and_deletes_require_explicit_permission_and_commit() {
    let lab = Lab::new();
    let root = lab.create("Items", 1);
    let request = id(&lab.get(&root)["nodes"][0]["id"]).unwrap();
    lab.allow(request);
    let updated=lab.edit(&root,json!([
        {"op":"set_variable","key":"item","value":"demo"},
        {"op":"patch_request","item":request,"protocol":"http","patch":{"url_template":"https://other.example.test/hello"}}
    ])).unwrap();
    assert!(lab.cfg().allowed_request_ids.is_empty());
    assert_eq!(lab.get(&root)["variables"]["item"], "demo");
    let cid = id(&root["collection_id"]).unwrap();
    let mut del = json!({"collection_id":cid,"operation_id":Uuid::new_v4(),"expected_revision":updated["revision"],"entries":[{"op":"delete_item","item":request}]});
    assert_eq!(
        lab.call("delete_collection_entries", del.clone())
            .unwrap_err()
            .code,
        Code::NotAllowed
    );
    lab.configure(|cfg| cfg.allow_deletion = true);
    assert_eq!(
        lab.call("delete_collection_entries", del.clone()).unwrap()["status"],
        "preview"
    );
    assert_eq!(lab.get(&root)["nodes"].as_array().unwrap().len(), 1);
    del["dry_run"] = json!(false);
    let saved = lab.call("delete_collection_entries", del.clone()).unwrap();
    assert_eq!(lab.call("delete_collection_entries", del).unwrap(), saved);
    assert_eq!(lab.get(&root)["nodes"], json!([]));
    let second = lab.create("Second", 0);
    let mut drop_root = json!({"collection_id":second["collection_id"],"operation_id":Uuid::new_v4(),"expected_revision":second["revision"]});
    assert_eq!(
        lab.call("delete_collection", drop_root.clone()).unwrap()["status"],
        "preview"
    );
    drop_root["dry_run"] = json!(false);
    lab.configure(|cfg| cfg.allow_deletion = false);
    assert_eq!(
        lab.call("delete_collection", drop_root.clone())
            .unwrap_err()
            .code,
        Code::NotAllowed
    );
    assert_eq!(lab.get(&second)["revision"], second["revision"]);
    lab.configure(|cfg| cfg.allow_deletion = true);
    let receipt = lab.call("delete_collection", drop_root.clone()).unwrap();
    assert_eq!(receipt["status"], "committed");
    assert_eq!(lab.store.list().len(), 1);
    lab.configure(|cfg| cfg.allow_deletion = false);
    assert_eq!(
        lab.call("delete_collection", drop_root).unwrap_err().code,
        Code::NotAllowed
    );
}
#[test]
fn transfer_retains_identity_across_restart_and_never_renews_a_grant() {
    let mut lab = Lab::new();
    let from = lab.create("A", 1);
    let to = lab.create("B", 0);
    let req = id(&lab.get(&from)["nodes"][0]["id"]).unwrap();
    lab.allow(req);
    let side =
        |v: &Value| json!({"collection_id":v["collection_id"],"expected_revision":v["revision"]});
    let args = json!({"operation_id":Uuid::new_v4(),"source":side(&from),"destination":side(&to),"parent":null,"item_ids":[req]});
    let receipt = lab
        .call("move_items_between_collections", args.clone())
        .unwrap();
    assert_eq!(receipt["targets"].as_array().unwrap().len(), 2);
    lab.store = FileCollectionStore::load(lab.dir.path().join("collections")).unwrap();
    assert_eq!(
        lab.call("move_items_between_collections", args).unwrap(),
        receipt
    );
    assert_eq!(lab.get(&from)["nodes"], json!([]));
    assert_eq!(lab.get(&to)["nodes"][0]["id"], json!(req));
    assert!(lab.cfg().allowed_request_ids.is_empty());
}
#[test]
fn ordinary_variables_are_editable_and_credential_dependencies_stay_private() {
    let lab = Lab::new();
    let root = lab.create("Visible", 1);
    let cid = CollectionId(id(&root["collection_id"]).unwrap());
    let mut c = lab.store.get(cid).unwrap();
    c.variables.insert("region".into(), "north".into());
    c.variables
        .insert("legacy".into(), "synthetic-private".into());
    c.variables.insert("binding".into(), "{{legacy}}".into());
    c.variables
        .insert("api_key".into(), "synthetic-private".into());
    let Item::Request(req) = &mut c.items[0] else {
        panic!()
    };
    let request = req.id.0;
    let crate::collections::RequestTemplate::Http(h) = &mut req.template else {
        panic!()
    };
    h.headers.push(crate::collections::MetadataRow {
        key: "Authorization".into(),
        value: "{{binding}}".into(),
        enabled: true,
    });
    lab.store.upsert(c).unwrap();
    let details = lab.get(&root);
    assert!(!details.to_string().contains("synthetic-private"));
    assert_eq!(details["variables"], json!({"region":"north"}));
    assert_eq!(
        lab.edit(
            &details,
            json!([{"op":"set_variable","key":"legacy","value":"new"}])
        )
        .unwrap_err()
        .code,
        Code::NotAllowed
    );
    assert_eq!(
        lab.edit(
            &details,
            json!([{"op":"patch_request","item":request,"protocol":"http","patch":{"headers":[]}}])
        )
        .unwrap_err()
        .code,
        Code::NotAllowed
    );
    lab.edit(
        &details,
        json!([{"op":"set_variable","key":"region","value":"east"}]),
    )
    .unwrap();
    assert_eq!(lab.get(&root)["variables"]["region"], "east");
    let result = lab
        .call("search_catalog", json!({"query":"ITEMS"}))
        .unwrap();
    assert_eq!(result["matches"].as_array().unwrap().len(), 1);
    assert_eq!(result["matches"][0]["breadcrumb"], json!(["Visible"]));
}

#[test]
fn unrelated_environment_credentials_do_not_lock_the_catalog() {
    let lab = Lab::with_env(&[("api_key", "abc{"), ("password", "{{{{pick}}}}")]);
    let root = lab.create("Ordinary", 0);
    let mut c = lab.store.list().remove(0);
    c.variables.insert("region".into(), "north".into());
    lab.store.upsert(c).unwrap();
    let details = lab.get(&root);
    assert_eq!(details["variables"], json!({"region":"north"}));
    lab.edit(
        &details,
        json!([{"op":"set_variable","key":"region","value":"east"}]),
    )
    .unwrap();
    assert_eq!(lab.get(&root)["variables"]["region"], "east");
    let mut c = lab.store.list().remove(0);
    c.variables.insert("other".into(), "{{{{pick}}}}".into());
    lab.store.upsert(c).unwrap();
    assert_eq!(lab.get(&root)["variables"]["region"], "east");
}

fn set_trace_header(c: &mut Collection, template: &str) {
    let Item::Request(req) = &mut c.items[0] else {
        panic!()
    };
    let RequestTemplate::Http(http) = &mut req.template else {
        panic!()
    };
    http.headers = vec![crate::collections::MetadataRow {
        key: "X-Trace".into(),
        value: template.into(),
        enabled: true,
    }];
}

#[test]
fn ordinary_headers_and_links_still_protect_sensitive_environment_dependencies() {
    for (field, template) in [
        ("header", "{{api_key}}"),
        ("header", "{{{{pick}}}}"),
        ("header", "{{dynamic}}"),
        ("header", "{{bridge}}"),
        ("link", "{{bridge}}"),
    ] {
        let lab = Lab::with_env(&[
            ("api_key", "{{leaf}}"),
            ("indirect", "{{api_key}}"),
            ("pick", "api_key"),
            ("dynamic", "{{open}}{{pick}}}}"),
            ("open", "{{"),
        ]);
        let root = lab.create("Dependent", 1);
        let mut c = lab.store.list().remove(0);
        c.variables.insert("region".into(), "north".into());
        c.variables
            .insert("leaf".into(), "synthetic-private".into());
        if template == "{{bridge}}" {
            c.variables.insert("bridge".into(), "{{indirect}}".into());
        }
        if field == "link" {
            c.links.push(crate::collections::CollectionLink {
                name: "Docs".into(),
                url: format!("https://example.test/{template}"),
            });
        } else {
            set_trace_header(&mut c, template);
        }
        lab.store.upsert(c).unwrap();
        let details = lab.get(&root);
        assert_eq!(details["variables"]["region"], "north");
        assert!(!details.to_string().contains("synthetic-private"));
        let err = lab
            .edit(
                &details,
                json!([{"op":"set_variable","key":"leaf","value":"new"}]),
            )
            .unwrap_err();
        assert_eq!(err.reason.as_deref(), Some("protected_variable"));
    }
}

#[test]
fn a_trailing_brace_in_a_password_needs_a_continuation_to_form_a_reference() {
    let lab = Lab::with_env(&[("password", "abc{"), ("alias", "{{password}}")]);
    let root = lab.create("Dependent", 1);
    for (template, computed) in [
        ("{{password}}", false),
        ("{{alias}}", false),
        ("{{password}}{leaf}}", true),
        ("{{alias}}{leaf}}", true),
    ] {
        let mut c = lab.store.list().remove(0);
        c.variables.insert("region".into(), "north".into());
        c.variables
            .insert("leaf".into(), "synthetic-private".into());
        set_trace_header(&mut c, template);
        lab.store.upsert(c).unwrap();
        let details = lab.get(&root);
        if computed {
            assert!(!details.to_string().contains("synthetic-private"));
        } else {
            assert_eq!(details["variables"]["region"], "north");
        }
    }
}

#[test]
fn a_computed_credential_can_complete_a_second_reference_in_an_ordinary_header() {
    use crate::vars::{resolve_string, VariableSet};

    let computed = "{{{{pick}}}}{leaf}}";
    for (template, local, env) in [
        (computed, vec![("password", "abc{")], vec![]),
        (
            computed,
            vec![
                ("pick", "bridge"),
                ("bridge", "{{password}}"),
                ("password", "abc{"),
            ],
            vec![],
        ),
        (computed, vec![], vec![("password", "abc{")]),
        (
            computed,
            vec![("password", "{{part}}"), ("part", "abc{")],
            vec![],
        ),
        (
            "{{source}}",
            vec![("password", "abc{"), ("source", computed)],
            vec![],
        ),
        (
            "{{source}}{leaf}}",
            vec![("password", "abc{")],
            vec![("source", "{{{{pick}}}}")],
        ),
    ] {
        let lab = if env.is_empty() {
            Lab::new()
        } else {
            Lab::with_env(&env)
        };
        let root = lab.create("Dependent", 1);
        let mut c = lab.store.list().remove(0);
        c.variables.insert("pick".into(), "password".into());
        c.variables
            .insert("leaf".into(), "synthetic-private".into());
        c.variables
            .extend(local.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())));
        set_trace_header(&mut c, template);
        let vars = VariableSet {
            env: &env
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            collection: &c.variables.clone().into_iter().collect(),
        };
        assert_eq!(
            resolve_string(template, &vars).unwrap(),
            "abcsynthetic-private"
        );
        lab.store.upsert(c).unwrap();
        let details = lab.get(&root);
        assert!(details["variables"]["leaf"].is_null());
        assert!(!details.to_string().contains("synthetic-private"));
        let err = lab
            .edit(
                &details,
                json!([{"op":"set_variable","key":"leaf","value":"new"}]),
            )
            .unwrap_err();
        assert_eq!(err.reason.as_deref(), Some("protected_variable"));
    }
}

#[test]
fn computed_credential_names_lock_existing_and_future_variables_only_in_their_collection() {
    let lab = Lab::new();
    let root = lab.authenticated();
    let mut c = lab.store.list().remove(0);
    c.variables.insert("binding".into(), "{{{{pick}}}}".into());
    c.variables.insert("pick".into(), "target".into());
    c.variables
        .insert("target".into(), "synthetic-private".into());
    lab.store.upsert(c).unwrap();
    let details = lab.get(&root);
    assert_eq!(details["variables"], json!({}));
    for key in ["target", "future"] {
        let err = lab
            .edit(
                &details,
                json!([{"op":"set_variable","key":key,"value":"new"}]),
            )
            .unwrap_err();
        assert_eq!(err.reason.as_deref(), Some("protected_variable"));
    }

    let plain = lab.create("Ordinary", 0);
    let mut c = lab
        .store
        .get(CollectionId(id(&plain["collection_id"]).unwrap()))
        .unwrap();
    c.variables.insert("target".into(), "public".into());
    c.variables.insert("other".into(), "{{{{pick}}}}".into());
    lab.store.upsert(c).unwrap();
    assert_eq!(lab.get(&plain)["variables"]["target"], "public");
}

#[test]
fn recover_a_transfer_at_every_publication_boundary() {
    use crate::persist::{atomic_write_json, Envelope};
    for completed in 0..=4 {
        let lab = Lab::new();
        let a = lab.create("Source", 1);
        let b = lab.create("Destination", 0);
        let req = id(&lab.get(&a)["nodes"][0]["id"]).unwrap();
        lab.allow(req);
        let before = lab.store.catalog_snapshot();
        let mut after = before.clone();
        let left = before
            .iter()
            .position(|r| r.collection.name == "Source")
            .unwrap();
        let item = after[left].collection.items.pop().unwrap();
        after[1 - left].collection.items.push(item);
        for (next, old) in after.iter_mut().zip(&before) {
            *next = Record::updated(Some(old), next.collection.clone());
        }
        let profile = lab.dir.path();
        let dir = profile.join("collections");
        let operation_id = Uuid::new_v4();
        let mut config = lab.cfg();
        storage::bind(&mut config, &storage::execution_keys(&after));
        let batch = storage::Batch {
            environments: vec![],
            before,
            after,
            config,
            operation_id,
            receipt: Receipt {
                digest: "operation".into(),
                reply: json!({"status":"committed"}),
            },
            version: None,
            reason: "move_items_between_collections".into(),
        };
        atomic_write_json(&storage::pending(&dir), &Envelope::new(&batch)).unwrap();
        for r in batch.after.iter().take(completed) {
            atomic_write_json(
                &dir.join(format!("{}.json", r.collection.id.0)),
                &Envelope::new(r),
            )
            .unwrap();
        }
        if completed >= 3 {
            store_mcp_config(profile, &batch.config).unwrap();
        }
        if completed >= 4 {
            atomic_write_json(
                &profile.join(format!("agent-catalog/receipts/{operation_id}.json")),
                &Envelope::new(&batch.receipt),
            )
            .unwrap();
        }
        assert!(lab
            .store
            .delete(CollectionId(id(&b["collection_id"]).unwrap()))
            .is_err());
        let recovered = FileCollectionStore::load(dir.clone()).unwrap();
        assert_eq!(
            storage::execution_keys(&recovered.catalog_snapshot()).len(),
            1
        );
        assert!(recovered
            .get(CollectionId(id(&a["collection_id"]).unwrap()))
            .unwrap()
            .items
            .is_empty());
        assert_eq!(
            recovered
                .get(CollectionId(id(&b["collection_id"]).unwrap()))
                .unwrap()
                .items[0]
                .id()
                .0,
            req
        );
        assert!(!lab.cfg().allowed_request_ids.contains(&req));
        assert_eq!(
            storage::receipt(profile, operation_id)
                .unwrap()
                .unwrap()
                .reply,
            batch.receipt.reply
        );
        assert!(!storage::pending(&dir).exists());
    }
}

#[test]
fn backup_failure_and_cancellation_leave_the_saved_tree_intact() {
    let lab = Lab::new();
    let root = lab.create("Start", 1);
    let args = json!({"operation_id":Uuid::new_v4(),"collection_id":root["collection_id"],
        "expected_revision":root["revision"],"operations":[{"op":"create_folder","ref":"@next","name":"Next","parent":null}]});
    let profile = lab.dir.path();
    assert_eq!(
        execute(
            profile,
            &lab.store,
            lab.cfg(),
            &[],
            "edit_collection",
            &args,
            &|| true
        )
        .unwrap_err()
        .code,
        Code::Cancelled
    );
    std::fs::create_dir(profile.join("agent-catalog/.staged-version.tmp")).unwrap();
    assert_eq!(
        lab.call("edit_collection", args.clone()).unwrap_err().code,
        Code::Storage
    );
    assert!(
        storage::receipt(profile, id(&args["operation_id"]).unwrap())
            .unwrap()
            .is_none()
    );
    assert_eq!(lab.get(&root)["revision"], root["revision"]);
    assert_eq!(
        FileCollectionStore::load(profile.join("collections"))
            .unwrap()
            .list()[0]
            .name,
        "Start"
    );
}

#[test]
fn search_covers_the_profile_and_cursors_track_revisions() {
    let lab = Lab::new();
    let a = lab.create("North", 201);
    lab.create("South", 1);
    let result = lab
        .call("search_catalog", json!({"query":"get 0"}))
        .unwrap();
    assert_eq!(result["matches"].as_array().unwrap().len(), 2);
    assert_ne!(
        result["matches"][0]["breadcrumb"],
        result["matches"][1]["breadcrumb"]
    );
    let only_a = lab
        .call(
            "search_catalog",
            json!({"collection_id":a["collection_id"], "query":"get 0"}),
        )
        .unwrap();
    assert_eq!(only_a["matches"].as_array().unwrap().len(), 1);
    assert_eq!(only_a["matches"][0]["collection_id"], a["collection_id"]);
    let first = lab.get(&a);
    let more =
        json!({"collection_id":a["collection_id"],"view":"details","cursor":first["next_cursor"]});
    assert_eq!(
        lab.call("get_collection", more.clone()).unwrap()["nodes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    lab.edit(
        &a,
        json!([{"op":"set_variable","key":"region","value":"west"}]),
    )
    .unwrap();
    assert_eq!(
        lab.call("get_collection", more)
            .unwrap_err()
            .reason
            .as_deref(),
        Some("stale_cursor")
    );
}

#[test]
fn variable_access_and_request_reapproval_are_not_transitive() {
    let lab = Lab::new();
    let root = lab.create("Demo", 1);
    let cid = CollectionId(id(&root["collection_id"]).unwrap());
    let mut c = lab.store.get(cid).unwrap();
    let req = c.items[0].id().0;
    c.variables.insert("existing".into(), "hidden".into());
    c.variables.insert("password".into(), "{{existing}}".into());
    lab.store.upsert(c.clone()).unwrap();
    lab.allow(req);
    let old_config = lab.cfg();
    let before = lab.get(&root);
    for op in [
        json!({"op":"set_variable","key":"alias","value":"{{existing}}"}),
        json!({"op":"patch_request","item":req,"protocol":"http","patch":{"url_template":"https://example.test/{{existing}}"}}),
        json!({"op":"set_variable","key":"api_key","value":"disabled"}),
    ] {
        assert_eq!(
            lab.edit(&before, json!([op])).unwrap_err().code,
            Code::NotAllowed
        );
    }
    lab.edit(
        &before,
        json!([{"op":"set_variable","key":"id","value":"123"}]),
    )
    .unwrap();
    assert!(!lab.cfg().allowed_request_ids.contains(&req));
    lab.store.upsert(c).unwrap();
    let mut stale = old_config;
    storage::bind(
        &mut stale,
        &storage::execution_keys(&lab.store.catalog_snapshot()),
    );
    assert!(!stale.allowed_request_ids.contains(&req));
}

#[test]
fn disabling_mcp_blocks_management_even_when_deletion_was_allowed() {
    let lab = Lab::new();
    let root = lab.create("Test", 1);
    lab.configure(|cfg| {
        cfg.enabled = false;
        cfg.allow_deletion = true;
    });
    for tool in schema::TOOLS {
        assert_eq!(lab.call(tool, json!({})).unwrap_err().code, Code::Disabled);
    }
    assert_eq!(lab.store.list().len(), 1);
    assert_eq!(
        lab.store.list()[0].id.0,
        id(&root["collection_id"]).unwrap()
    );
}

#[path = "recovery_tests.rs"]
mod recovery_tests;
