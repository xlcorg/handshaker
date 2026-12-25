//! Postman v2 JSON and v3 collection trees share one conversion and merge policy.
//! Never evaluate scripts, fetch resources or resolve variable values on import.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use serde_json::Value;
use uuid::Uuid;

use super::Bundle;
use crate::agent::redact::{header_is_sensitive, name_is_sensitive};
use crate::auth::SavedAuthConfig;
use crate::collections::{
    tree, Collection, CollectionId, Folder, Item, ItemId, RequestTemplate, SavedRequest,
};
use crate::env::Environment;
use crate::CoreError;

mod grpc;
mod http;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PostmanKind {
    #[default]
    Collection,
    Environment,
    Globals,
}

/// Preview data intentionally excludes values, request contents and credentials.
#[derive(Debug, Default)]
pub struct PostmanImport {
    pub kind: PostmanKind,
    pub collection_id: Option<CollectionId>,
    pub name: String,
    pub requests: u32,
    pub grpc_requests: u32,
    pub review_requests: u32,
    pub variables: u32,
    pub skipped_variables: u32,
    pub skipped_method: u32,
    pub skipped_body: u32,
    pub skipped_auth: u32,
    pub skipped_invalid: u32,
    pub has_scripts: bool,
}

impl PostmanImport {
    pub fn skipped_everything(&self) -> bool {
        self.requests == 0
            && self.variables == 0
            && self.skipped_variables
                + self.skipped_method
                + self.skipped_body
                + self.skipped_auth
                + self.skipped_invalid
                > 0
    }

    fn skip(&mut self, reason: http::Skip) {
        match reason {
            http::Skip::Method => self.skipped_method += 1,
            http::Skip::Body => self.skipped_body += 1,
            http::Skip::Auth => self.skipped_auth += 1,
            http::Skip::Invalid => self.skipped_invalid += 1,
        }
    }

    fn variables(&mut self, rows: &Value) -> Result<IndexMap<String, String>, CoreError> {
        let mut vars = IndexMap::new();
        let mut insert = |key: &str, value: &Value| {
            let text = match value {
                Value::String(s) => s.clone(),
                Value::Bool(_) | Value::Number(_) => value.to_string(),
                _ => {
                    self.skipped_variables += 1;
                    return;
                }
            };
            if key.trim().is_empty() || vars.insert(key.to_owned(), text).is_some() {
                self.skipped_variables += 1;
            }
        };
        match rows {
            Value::Array(rows) => {
                for row in rows {
                    let key = row["key"]
                        .as_str()
                        .or_else(|| row["id"].as_str())
                        .unwrap_or_default();
                    if row["enabled"] == false || row["disabled"] == true || row["secret"] == true {
                        insert(key, &Value::Null);
                    } else {
                        insert(key, &row["value"]);
                    }
                }
            }
            // Native Git's compact YAML syntax.
            Value::Object(map) => {
                for (key, value) in map {
                    insert(key, value);
                }
            }
            Value::Null => (),
            _ => return Err(invalid()),
        }
        self.variables = vars.len() as u32;
        Ok(vars)
    }
}

fn invalid() -> CoreError {
    CoreError::InvalidTarget(
        "Expected a Handshaker export or a Postman collection, environment or globals file.".into(),
    )
}

fn name(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

fn v2_schema(schema: &str) -> bool {
    let Some(rest) = schema
        .strip_prefix("https://")
        .or_else(|| schema.strip_prefix("http://"))
    else {
        return false;
    };
    let Some((host, path)) = rest.split_once('/') else {
        return false;
    };
    matches!(host, "schema.getpostman.com" | "schema.postman.com")
        && matches!(
            path,
            "json/collection/v2.0.0/collection.json" | "json/collection/v2.1.0/collection.json"
        )
}

pub(super) fn convert(
    doc: &Value,
    source: &str,
    bundle: &mut Bundle,
) -> Result<PostmanImport, CoreError> {
    if let Some(scope) = doc.get("_postman_variable_scope") {
        let kind = match scope.as_str() {
            Some("environment") => PostmanKind::Environment,
            Some("globals" | "global") => PostmanKind::Globals,
            _ => return Err(invalid()),
        };
        let base = name(&doc["name"])
            .or_else(|| (kind == PostmanKind::Globals).then_some("Postman Globals"))
            .ok_or_else(invalid)?;
        let mut preview = PostmanImport {
            kind,
            name: base.into(),
            ..Default::default()
        };
        if !doc["values"].is_array() && !doc["values"].is_object() {
            return Err(invalid());
        }
        let variables = preview.variables(&doc["values"])?;
        if !preview.skipped_everything() {
            let scope = if kind == PostmanKind::Globals {
                "globals"
            } else {
                "environment"
            };
            let source_key = match name(&doc["id"]) {
                Some(id) => format!("postman:{scope}:id:{id}"),
                None => format!("postman:{scope}:path:{source}"),
            };
            bundle.environments.push(Environment {
                name: preview.name.clone(),
                variables,
                color: None,
                postman_source: Some(Uuid::new_v5(&Uuid::NAMESPACE_URL, source_key.as_bytes())),
            });
        }
        return Ok(preview);
    }

    let v3 = doc["$kind"] == "collection";
    let (info, rows, vars, external_id) = if v3 {
        (doc, &doc["items"], &doc["variables"], &doc["id"])
    } else {
        if !doc["info"]["schema"].as_str().is_some_and(v2_schema) {
            return Err(invalid());
        }
        (
            &doc["info"],
            &doc["item"],
            &doc["variable"],
            &doc["info"]["_postman_id"],
        )
    };
    let title = name(&info["name"]).ok_or_else(invalid)?;
    let mut preview = PostmanImport {
        name: title.into(),
        has_scripts: has_scripts(doc),
        ..Default::default()
    };
    let mut variables = preview.variables(vars)?;
    // Untrusted Postman IDs are never used directly as local catalog IDs.
    let key = match name(external_id) {
        Some(id) => format!("postman:collection:{id}"),
        None => format!("postman:anonymous:{source}:{title}"),
    };
    let id = Uuid::new_v5(&Uuid::NAMESPACE_URL, key.as_bytes());
    let rows = if v3 && rows.is_null() {
        &[][..]
    } else {
        rows.as_array().ok_or_else(invalid)?.as_slice()
    };
    let mut ids = ItemIds {
        collection: id,
        explicit: HashSet::new(),
    };
    let items = items(
        rows,
        id,
        doc.get("auth"),
        &mut preview,
        &mut variables,
        &mut ids,
        0,
    )?;
    preview.variables = variables.len() as u32;
    if !preview.skipped_everything() {
        let description = info["description"]
            .as_str()
            .or_else(|| info["description"]["content"].as_str());
        preview.collection_id = Some(CollectionId(id));
        bundle.collections.push(Collection {
            id: CollectionId(id),
            name: title.into(),
            items,
            variables,
            auth: SavedAuthConfig::None,
            default_tls: false,
            skip_tls_verify: false,
            pinned: false,
            expanded: false,
            links: vec![],
            description: description.map(str::to_owned),
            created_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as f64,
        });
    }
    Ok(preview)
}

/// A dump can contain several workspaces with the same environment names.
/// Reserve original names first so generating "Dev (2)" never hides the real one.
pub(super) fn distinguish_environments(
    entries: &mut [PostmanImport],
    environments: &mut [Environment],
    existing: &[Environment],
) -> Result<(), CoreError> {
    let destinations: HashMap<_, _> = existing
        .iter()
        .filter_map(|env| env.postman_source.map(|source| (source, env.name.clone())))
        .collect();
    let mut assigned: HashSet<_> = destinations.values().cloned().collect();
    let mut reserved: HashSet<_> = environments
        .iter()
        .chain(existing)
        .map(|e| e.name.clone())
        .collect();
    let mut suffixes = HashMap::new();
    let mut active: Vec<_> = entries
        .iter_mut()
        .filter(|e| e.kind != PostmanKind::Collection && !e.skipped_everything())
        .zip(environments)
        .collect();
    // Disambiguate in source order without changing the order in the preview.
    active.sort_by_key(|(_, env)| env.postman_source);
    let mut seen = HashSet::new();
    for (entry, env) in active {
        let source = env.postman_source.ok_or_else(invalid)?;
        if !seen.insert(source) {
            return Err(CoreError::InvalidTarget(
                "The same Postman environment was selected more than once.".into(),
            ));
        }
        if let Some(name) = destinations.get(&source) {
            env.name.clone_from(name);
        } else if !assigned.insert(env.name.clone()) {
            let last = suffixes.entry(env.name.clone()).or_insert(1_u32);
            loop {
                *last += 1;
                let candidate = format!("{} ({last})", env.name);
                if reserved.insert(candidate.clone()) {
                    env.name = candidate;
                    break;
                }
            }
        }
        entry.name.clone_from(&env.name);
    }
    Ok(())
}

fn has_scripts(value: &Value) -> bool {
    ["event", "scripts"]
        .iter()
        .any(|key| value[*key].as_array().is_some_and(|a| !a.is_empty()))
}

struct ItemIds {
    collection: Uuid,
    explicit: HashSet<ItemId>,
}

fn items(
    rows: &[Value],
    parent: Uuid,
    auth: Option<&Value>,
    preview: &mut PostmanImport,
    variables: &mut IndexMap<String, String>,
    ids: &mut ItemIds,
    depth: usize,
) -> Result<Vec<Item>, CoreError> {
    if depth > 40 {
        return Err(CoreError::InvalidTarget(
            "Postman folders are nested too deeply.".into(),
        ));
    }
    let mut result = Vec::new();
    let mut occurrences = HashMap::new();
    for row in rows {
        preview.has_scripts |= has_scripts(row);
        let Some(title) = name(&row["name"]) else {
            preview.skip(http::Skip::Invalid);
            continue;
        };
        let folder = row.get("item").is_some() || row["$kind"] == "collection";
        let id = if let Some(raw) = name(&row["id"]) {
            // An explicit ID follows the item when it moves between folders.
            let key = format!("{folder}:id:{raw}:1");
            let id = ItemId(Uuid::new_v5(&ids.collection, key.as_bytes()));
            if !ids.explicit.insert(id) {
                return Err(CoreError::InvalidTarget(
                    "Duplicate item ID in Postman collection.".into(),
                ));
            }
            id
        } else {
            // Anonymous siblings may share a name and cannot be matched across folders.
            let key = format!("{folder}:name:{title}");
            let n = occurrences.entry(key.clone()).or_insert(0u32);
            *n += 1;
            ItemId(Uuid::new_v5(&parent, format!("{key}:{n}").as_bytes()))
        };
        if folder {
            let children = row.get("item").or_else(|| row.get("items"));
            let children = match children {
                Some(children) => children.as_array().ok_or_else(invalid)?.as_slice(),
                None => &[],
            };
            let auth = http::effective_auth(row, auth);
            result.push(Item::Folder(Folder {
                id,
                name: title.into(),
                expanded: false,
                items: items(children, id.0, auth, preview, variables, ids, depth + 1)?,
            }));
            continue;
        }
        let request = row.get("request").unwrap_or(row);
        let effective = http::effective_auth(request, auth);
        let template = match row["$kind"].as_str() {
            Some("grpc-request") => grpc::request(row, auth).map(RequestTemplate::Grpc),
            Some("http-request") => http::request(row, auth).map(RequestTemplate::Http),
            None => http::request(&row["request"], auth).map(RequestTemplate::Http),
            _ => Err(http::Skip::Method),
        };
        match template {
            Ok(mut template) => {
                if let Some(api_key) = effective.filter(|a| a["type"] == "apikey") {
                    protect_api_key(&mut template, api_key, id, variables);
                }
                preview.requests += 1;
                preview.grpc_requests += u32::from(matches!(template, RequestTemplate::Grpc(_)));
                if let RequestTemplate::Http(http) = &template {
                    if http.import_review.is_some() || http.url_template.is_empty() {
                        preview.review_requests += 1;
                    }
                }
                result.push(Item::Request(SavedRequest {
                    id,
                    name: title.into(),
                    last_used_at: None,
                    use_count: 0,
                    template,
                }));
            }
            Err(reason) => preview.skip(reason),
        }
    }
    Ok(result)
}

// An arbitrary header or query name carries no credential marker for catalog
// readers. Keep API keys in the variable store, out of request rows.
fn protect_api_key(
    template: &mut RequestTemplate,
    auth: &Value,
    id: ItemId,
    variables: &mut IndexMap<String, String>,
) {
    // Both protocol converters append the helper after removing duplicates.
    let query = matches!(http::auth_helper(auth), Ok(http::AuthHelper::Query(_)));
    let row = match template {
        RequestTemplate::Grpc(t) => t.metadata.last_mut(),
        RequestTemplate::Http(t) if query => t.query.last_mut(),
        RequestTemplate::Http(t) => t.headers.last_mut(),
    };
    let Some(row) = row else { return };
    // Catalog policy follows variable dependencies from sensitive headers and
    // variables. Preserve that chain even for a single innocuous-looking {{name}}.
    if !query && header_is_sensitive(&row.key, &[]) {
        return;
    }
    if let Some(captures) = crate::vars::VAR_RE.captures(&row.value) {
        if captures[0] == row.value && name_is_sensitive(&captures[1]) {
            return;
        }
    }
    let mut name = format!("postman_api_key_{}", id.0.simple());
    while variables.contains_key(&name) {
        name.push('_');
    }
    let secret = std::mem::replace(&mut row.value, format!("{{{{{name}}}}}"));
    variables.insert(name, secret);
}

/// Reimport only fields represented in Postman. Preserve local links, TLS,
/// pinning, auth, creation date and any variables missing from the new export.
pub fn merge_postman_collection(mut local: Collection, imported: Collection) -> Collection {
    local.variables.extend(imported.variables);
    local.name = imported.name;
    local.description = imported.description.or(local.description);
    local.items = tree::merge_external_items(local.items, imported.items);
    local
}
