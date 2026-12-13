use super::*;
use crate::{
    auth::{RequestAuth, SavedAuthConfig},
    collections::{
        tree, CollectionId, CollectionLink, Folder, GrpcTemplate, HttpTemplate, ItemId,
        MetadataRow, RequestTemplate, SavedRequest,
    },
    http::HttpBody,
};
use serde::de::DeserializeOwned;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Plan {
    pub before: Vec<Record>,
    pub after: Vec<Collection>,
    pub counts: BTreeMap<&'static str, usize>,
    pub refs: BTreeMap<String, Uuid>,
    pub warnings: Vec<String>,
    pub missing: BTreeSet<String>,
}
impl Plan {
    fn count(&mut self, k: &'static str, n: usize) {
        *self.counts.entry(k).or_default() += n;
    }
    fn resolve(&self, v: &Value, path: &str) -> Result<ItemId> {
        let name = v.as_str().ok_or_else(|| invalid(path))?;
        self.refs
            .get(name)
            .copied()
            .or_else(|| Uuid::parse_str(name).ok())
            .map(ItemId)
            .ok_or_else(|| invalid(path))
    }
    fn parent(&self, op: &Value, path: &str) -> Result<Option<ItemId>> {
        if op["parent"].is_null() {
            Ok(None)
        } else {
            self.resolve(&op["parent"], &format!("{path}/parent"))
                .map(Some)
        }
    }
    fn remember(&mut self, op: &Value, node: ItemId, path: &str) -> Result<()> {
        if let Some(name) = op["ref"].as_str() {
            if self.refs.insert(name.into(), node.0).is_some() {
                return Err(invalid(&format!("{path}/ref")));
            }
        }
        Ok(())
    }
    fn count_tree(&mut self, items: &[Item], deleting: bool) {
        walk(items, &mut |i| {
            self.count(
                match (i, deleting) {
                    (Item::Request(_), false) => "requests_created",
                    (Item::Request(_), true) => "requests_deleted",
                    (Item::Folder(_), false) => "folders_created",
                    (Item::Folder(_), true) => "folders_deleted",
                },
                1,
            )
        })
    }
}
pub(super) fn authorize(a: &Access, tool: &str, args: &Value) -> Result<()> {
    match tool {
        "create_collection" => {
            if !a.create {
                return Err(denied());
            }
        }
        "edit_collection" => {
            let root = id(&args["collection_id"])?;
            for op in array(args, "operations") {
                a.require(
                    root,
                    match string(op, "op") {
                        "create_folder" | "move_items" | "rename_item" => "organize",
                        _ => "edit",
                    },
                )?;
            }
        }
        "move_items_between_collections" => {
            for side in ["source", "destination"] {
                a.require(id(&args[side]["collection_id"])?, "transfer")?;
            }
        }
        "delete_collection_entries" | "delete_collection" => {
            let root = id(&args["collection_id"])?;
            a.require(root, "delete")?;
            if array(args, "entries")
                .iter()
                .any(|e| string(e, "op") != "delete_item")
            {
                a.require(root, "details")?
            }
        }
        _ => return Err(invalid("")),
    }
    Ok(())
}
fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn parse<T: DeserializeOwned>(v: &Value, path: &str) -> Result<T> {
    serde_json::from_value(v.clone()).map_err(|_| invalid(path))
}
fn position(op: &Value) -> Option<usize> {
    op["position"].as_u64().map(|n| n as usize)
}
fn checked(records: &[Record], input: &Value, path: &str) -> Result<Record> {
    let root = id(&input["collection_id"])?;
    let rec = records
        .iter()
        .find(|r| r.collection.id.0 == root)
        .ok_or_else(missing)?;
    if rec.revision() != string(input, "expected_revision") {
        return Err(conflict(
            "stale_revision",
            &format!("{path}/expected_revision"),
        ));
    }
    Ok(rec.clone())
}
fn make_request(node: &Value, c: &Collection, cfg: &McpConfig) -> Result<Item> {
    policy::check_inputs(node, &cfg.extra_redacted_headers)?;
    policy::check_refs(node, c, cfg)?;
    let fields = |k: &str| -> Result<Vec<MetadataRow>> {
        node.get(k)
            .map(|v| parse(v, k))
            .unwrap_or_else(|| Ok(vec![]))
    };
    let template = if node["protocol"] == "http" {
        let url = string(node, "url_template");
        if !policy::valid_url(url) {
            return Err(invalid("/url_template"));
        }
        RequestTemplate::Http(HttpTemplate {
            method: parse(&node["method"], "/method")?,
            url_template: url.into(),
            query: fields("query")?,
            headers: fields("headers")?,
            body: node
                .get("body")
                .map(|v| parse(v, "/body"))
                .transpose()?
                .unwrap_or(HttpBody::None),
            auth: if node["auth_mode"] == "off" {
                RequestAuth::Override(SavedAuthConfig::None)
            } else {
                RequestAuth::Inherit
            },
        })
    } else {
        RequestTemplate::Grpc(GrpcTemplate {
            address_template: string(node, "address_template").into(),
            service: string(node, "service").into(),
            method: string(node, "method").into(),
            tls_override: node["tls_override"].as_bool(),
            body_template: string(node, "body_template").into(),
            metadata: fields("metadata")?,
            auth: SavedAuthConfig::None,
        })
    };
    if c.skip_tls_verify || policy::inherits(&template) && c.auth != SavedAuthConfig::None {
        return Err(denied());
    }
    Ok(Item::Request(SavedRequest {
        id: ItemId::new(),
        name: string(node, "name").into(),
        last_used_at: None,
        use_count: 0,
        template,
    }))
}
fn build(items: &[Value], c: &Collection, cfg: &McpConfig, depth: usize) -> Result<Vec<Item>> {
    if depth > 40 {
        return Err(invalid("/collection/items"));
    }
    let mut list = Vec::new();
    for v in items {
        list.push(if v["type"] == "folder" {
            Item::Folder(Folder {
                id: ItemId::new(),
                name: string(v, "name").into(),
                expanded: false,
                items: build(array(v, "items"), c, cfg, depth + 1)?,
            })
        } else {
            make_request(v, c, cfg)?
        });
    }
    list.sort_by_key(|i| matches!(i, Item::Request(_)));
    Ok(list)
}
fn create(cfg: &mut McpConfig, value: &Value, p: &mut Plan) -> Result<Collection> {
    policy::check_inputs(value, &cfg.extra_redacted_headers)?;
    let mut c = Collection {
        id: CollectionId::new(),
        name: string(value, "name").into(),
        description: value["description"].as_str().map(str::to_owned),
        pinned: value["pinned"].as_bool().unwrap_or(false),
        default_tls: value["default_tls"].as_bool().unwrap_or(false),
        auth: SavedAuthConfig::None,
        skip_tls_verify: false,
        expanded: false,
        created_at: timestamp() as f64,
        variables: Default::default(),
        items: vec![],
        links: vec![],
    };
    let a = &mut cfg.catalog;
    let rights = a
        .new_roots
        .iter()
        .filter(|r| r.as_str() != "delete" && RIGHTS.contains(&r.as_str()))
        .cloned()
        .collect::<BTreeSet<_>>();
    if !rights.is_empty() {
        a.roots.insert(c.id.0, rights);
    }
    if let Some(vars) = value["variables"].as_object() {
        for (k, v) in vars {
            let val = v.as_str().unwrap_or_default();
            policy::validate_var(k, val, &BTreeSet::new())?;
            c.variables.insert(k.clone(), val.into());
            a.share(c.id.0, k);
        }
    }
    for link in array(value, "links") {
        policy::check_refs(link, &c, cfg)?;
        let link = parse(link, "/collection/links")?;
        policy::link_check(&link)?;
        c.links.push(link);
    }
    c.items = build(array(value, "items"), &c, cfg, 0)?;
    p.count("collections_created", 1);
    p.count_tree(&c.items, false);
    p.count("links_created", c.links.len());
    p.count("variables_created", c.variables.len());
    Ok(c)
}
fn detach(
    c: &mut Collection,
    ids: &[ItemId],
    parent: Option<ItemId>,
    path: &str,
) -> Result<Vec<Item>> {
    let mut seen = HashSet::new();
    for key in ids {
        let item = tree::find_item(&c.items, *key).ok_or_else(missing)?;
        let mut overlap = false;
        walk(std::slice::from_ref(item), &mut |i| {
            if !seen.insert(i.id()) {
                overlap = true
            }
        });
        if overlap {
            return Err(invalid(path));
        }
    }
    if parent.is_some_and(|id| seen.contains(&id)) {
        return Err(invalid(&format!("{path}/parent")));
    }
    ids.iter()
        .map(|key| {
            tree::delete_item(&mut c.items, *key)
                .map(|s| s.item)
                .ok_or_else(missing)
        })
        .collect()
}
fn insert(
    c: &mut Collection,
    parent: Option<ItemId>,
    mut items: Vec<Item>,
    pos: Option<usize>,
    path: &str,
) -> Result<()> {
    let list = match parent {
        None => &mut c.items,
        Some(id) => match tree::find_item_mut(&mut c.items, id) {
            Some(Item::Folder(f)) => &mut f.items,
            _ => return Err(invalid(&format!("{path}/parent"))),
        },
    };
    list.sort_by_key(|i| matches!(i, Item::Request(_)));
    let folders = list.partition_point(|i| matches!(i, Item::Folder(_)));
    if pos.is_some_and(|n| n > list.len()) {
        return Err(invalid(&format!("{path}/position")));
    }
    items.sort_by_key(|i| matches!(i, Item::Request(_)));
    let boundary = items.partition_point(|i| matches!(i, Item::Folder(_)));
    let requests = items.split_off(boundary);
    let at = pos.unwrap_or(list.len()).max(folders);
    list.splice(at..at, requests);
    let at = pos.unwrap_or(folders).min(folders);
    list.splice(at..at, items);
    Ok(())
}
fn patch(c: &mut Collection, req: ItemId, op: &Value, cfg: &McpConfig, path: &str) -> Result<()> {
    policy::check_refs(&op["patch"], c, cfg)?;
    let routing = [
        "url_template",
        "address_template",
        "tls_override",
        "auth_mode",
    ]
    .iter()
    .any(|k| op["patch"].get(k).is_some());
    if routing {
        if let Some(Item::Request(old)) = tree::find_item(&c.items, req) {
            policy::check_refs(&json!(old.template), c, cfg)?;
        }
    }
    let Some(Item::Request(r)) = tree::find_item_mut(&mut c.items, req) else {
        return Err(missing());
    };
    let old = &r.template;
    let mut v = json!(old);
    if op["protocol"] != v["protocol"] {
        return Err(invalid(&format!("{path}/protocol")));
    }
    let supplied = &op["patch"];
    policy::check_inputs(supplied, &cfg.extra_redacted_headers)?;
    let mut hidden = vec![];
    let view = policy::template(r, &cfg.extra_redacted_headers, "", &mut hidden);
    for (key, value) in supplied.as_object().unwrap() {
        if view.get(key).is_none() {
            return Err(denied());
        }
        if key == "auth_mode" {
            v["auth"] = json!({"kind":if value=="off"{"off"}else{"none"}});
        } else {
            v[key] = value.clone()
        }
    }
    let next: RequestTemplate = parse(&v, path)?;
    if let RequestTemplate::Http(t) = &next {
        if supplied.get("url_template").is_some() && !policy::valid_url(&t.url_template) {
            return Err(invalid(path));
        }
    }
    if routing
        && (!hidden.is_empty()
            || c.auth != SavedAuthConfig::None
            || c.skip_tls_verify
            || policy::secure(old, c.default_tls) && !policy::secure(&next, c.default_tls))
    {
        return Err(denied());
    }
    r.template = next;
    Ok(())
}
fn variable(
    c: &mut Collection,
    cfg: &mut McpConfig,
    op: &Value,
    p: &mut Plan,
    path: &str,
) -> Result<()> {
    let key = string(op, "key");
    let locked = policy::protected_vars(c, cfg);
    let val = string(op, "value");
    policy::validate_var(key, val, &locked)?;
    if c.skip_tls_verify {
        return Err(denied());
    }
    let a = &mut cfg.catalog;
    if op["op"] == "set_variable" {
        if c.variables
            .get(key)
            .is_some_and(|v| v.starts_with("https://") && !val.starts_with("https://"))
        {
            return Err(denied());
        }
        c.variables.insert(key.into(), val.into());
        a.share(c.id.0, key);
    } else {
        let new_key = string(op, "new_key");
        policy::validate_var(new_key, "", &locked)?;
        if c.variables.contains_key(new_key) {
            return Err(invalid(&format!("{path}/new_key")));
        }
        let (index, _, value) = c.variables.shift_remove_full(key).ok_or_else(missing)?;
        c.variables.shift_insert(index, new_key.into(), value);
        a.shared.entry(c.id.0).or_default().remove(key);
        a.share(c.id.0, new_key);
        if policy::refs(&json!(c).to_string()).any(|name| name == key) {
            p.warnings.push(
                "The renamed variable still has placeholders. Review them before sending.".into(),
            );
        }
    }
    p.count("variables_changed", 1);
    Ok(())
}
fn links(c: &mut Collection, op: &Value, path: &str) -> Result<()> {
    if !c.links.iter().all(policy::link_ok) {
        return Err(denied());
    }
    let index = op["index"].as_u64().unwrap_or(0) as usize;
    let mut at = position(op).unwrap_or(c.links.len());
    if op["op"] == "move_link" {
        if index >= c.links.len() {
            return Err(invalid(path));
        }
        let link = c.links.remove(index);
        if at > c.links.len() {
            return Err(invalid(path));
        }
        c.links.insert(at, link);
    } else {
        let link: CollectionLink = parse(&op["link"], path)?;
        policy::link_check(&link)?;
        if op["op"] == "update_link" {
            if index >= c.links.len() {
                return Err(invalid(path));
            }
            let old = c.links.remove(index);
            if old.url.starts_with("https://") && !link.url.starts_with("https://") {
                return Err(denied());
            }
            at = index;
        }
        if at > c.links.len() {
            return Err(invalid(path));
        }
        c.links.insert(at, link);
    }
    Ok(())
}

fn edit(
    c: &mut Collection,
    cfg: &mut McpConfig,
    op: &Value,
    p: &mut Plan,
    path: &str,
) -> Result<()> {
    let key = || p.resolve(&op["item"], &format!("{path}/item"));
    match string(op, "op") {
        "create_folder" | "add_request" => {
            let node = if op["op"] == "create_folder" {
                policy::check_inputs(&op["name"], &[])?;
                Item::Folder(Folder {
                    id: ItemId::new(),
                    name: string(op, "name").into(),
                    items: vec![],
                    expanded: false,
                })
            } else {
                make_request(&op["request"], c, cfg)?
            };
            p.remember(op, node.id(), path)?;
            p.count_tree(std::slice::from_ref(&node), false);
            insert(c, p.parent(op, path)?, vec![node], position(op), path)?;
        }
        "move_items" => {
            let parent = p.parent(op, path)?;
            let nodes = array(op, "items")
                .iter()
                .map(|i| p.resolve(i, path))
                .collect::<Result<Vec<_>>>()?;
            let items = detach(c, &nodes, parent, path)?;
            p.count("items_moved", items.len());
            insert(c, parent, items, position(op), path)?;
        }
        "rename_item" => {
            policy::check_inputs(&op["name"], &[])?;
            tree::rename_item(&mut c.items, key()?, string(op, "name").into())
                .map_err(|_| missing())?;
            p.count("items_renamed", 1);
        }
        "duplicate_item" => {
            let source = key()?;
            let item = tree::find_item(&c.items, source).ok_or_else(missing)?;
            if !policy::can_copy(item, c, cfg)
                || c.auth != SavedAuthConfig::None
                || c.skip_tls_verify
            {
                return Err(denied());
            }
            let new = tree::duplicate_item(&mut c.items, source).map_err(|_| missing())?;
            p.remember(op, new, path)?;
            p.count_tree(
                std::slice::from_ref(tree::find_item(&c.items, new).unwrap()),
                false,
            );
        }
        "patch_request" => {
            patch(c, key()?, op, cfg, path)?;
            p.count("requests_changed", 1);
        }
        "set_properties" => {
            let patch = &op["patch"];
            policy::check_inputs(patch, &[])?;
            if let Some(name) = patch["name"].as_str() {
                c.name = name.into()
            }
            if let Some(v) = patch.get("description") {
                c.description = v.as_str().map(str::to_owned);
            }
            if let Some(b) = patch["pinned"].as_bool() {
                c.pinned = b;
            }
            if let Some(tls) = patch["default_tls"].as_bool() {
                if c.default_tls && !tls {
                    return Err(denied());
                }
                c.default_tls = tls;
            }
            p.count("properties_changed", patch.as_object().unwrap().len());
        }
        "set_variable" | "rename_variable" => variable(c, cfg, op, p, path)?,
        "add_link" | "update_link" | "move_link" => {
            policy::check_refs(op, c, cfg)?;
            links(c, op, path)?;
            p.count("links_changed", 1);
        }
        _ => return Err(invalid(path)),
    }
    Ok(())
}
fn remove(c: &mut Collection, cfg: &mut McpConfig, args: &Value, p: &mut Plan) -> Result<()> {
    let locked = policy::protected_vars(c, cfg);
    let mut keys = BTreeSet::new();
    let mut indexes = BTreeSet::new();
    let mut items = Vec::new();
    for (n, entry) in array(args, "entries").iter().enumerate() {
        let path = format!("/entries/{n}");
        match string(entry, "op") {
            "remove_variable" => {
                let key = string(entry, "key");
                if locked.contains(key) {
                    return Err(denied());
                }
                if !c.variables.contains_key(key) || !keys.insert(key) {
                    return Err(invalid(&path));
                }
            }
            "remove_link" => {
                if !c.links.iter().all(policy::link_ok) {
                    return Err(denied());
                }
                let index = entry["index"].as_u64().ok_or_else(|| invalid(&path))? as usize;
                if index >= c.links.len() || !indexes.insert(index) {
                    return Err(invalid(&path));
                }
            }
            "delete_item" => {
                let key = ItemId(id(&entry["item"])?);
                let node = tree::find_item(&c.items, key).ok_or_else(missing)?;
                if matches!(node,Item::Folder(f) if !f.items.is_empty())
                    && entry["recursive"] != true
                {
                    return Err(invalid(&format!("{path}/recursive")));
                }
                items.push(key);
            }
            _ => return Err(invalid(&path)),
        }
    }
    let cut = detach(c, &items, None, "/entries")?;
    p.count_tree(&cut, true);
    for key in keys {
        cfg.catalog.shared.entry(c.id.0).or_default().remove(key);
        c.variables.shift_remove(key);
        p.count("variables_deleted", 1);
    }
    for i in indexes.into_iter().rev() {
        c.links.remove(i);
        p.count("links_deleted", 1);
    }
    Ok(())
}
fn validate_size(items: &[Item], depth: usize, left: &mut usize) -> Result<()> {
    if depth > 40 || items.len() > *left {
        return Err(invalid("/operations"));
    }
    *left -= items.len();
    for it in items {
        if let Item::Folder(f) = it {
            validate_size(&f.items, depth + 1, left)?
        }
    }
    Ok(())
}
pub(super) fn plan(
    records: &[Record],
    cfg: &mut McpConfig,
    tool: &str,
    args: &Value,
) -> Result<Plan> {
    let mut p = Plan::default();
    match tool {
        "create_collection" => {
            let c = create(cfg, &args["collection"], &mut p)?;
            p.after.push(c);
        }
        "move_items_between_collections" => {
            let source = checked(records, &args["source"], "/source")?;
            let dest = checked(records, &args["destination"], "/destination")?;
            let mut a = source.collection.clone();
            let mut b = dest.collection.clone();
            if a.id == b.id {
                return Err(invalid("/destination"));
            }
            let ids = array(args, "item_ids")
                .iter()
                .map(|i| id(i).map(ItemId))
                .collect::<Result<Vec<_>>>()?;
            if a.auth != SavedAuthConfig::None
                || b.auth != SavedAuthConfig::None
                || b.skip_tls_verify
                || a.default_tls && !b.default_tls
            {
                return Err(denied());
            }
            let cut = detach(&mut a, &ids, None, "/item_ids")?;
            for it in &cut {
                if !policy::can_copy(it, &a, cfg) || !policy::can_copy(it, &b, cfg) {
                    return Err(denied());
                }
            }
            insert(&mut b, p.parent(args, "")?, cut, position(args), "")?;
            p.count("items_moved", ids.len());
            p.before = vec![source, dest];
            p.after = vec![a, b];
        }
        _ => {
            let r = checked(records, args, "")?;
            let mut c = r.collection.clone();
            p.before.push(r);
            if tool == "delete_collection" {
                p.count_tree(&c.items, true);
                p.count("collections_deleted", 1);
                p.count("variables_deleted", c.variables.len());
                p.count("links_deleted", c.links.len());
                cfg.catalog.shared.remove(&c.id.0);
            } else {
                if tool == "delete_collection_entries" {
                    remove(&mut c, cfg, args, &mut p)?
                } else {
                    for (n, op) in array(args, "operations").iter().enumerate() {
                        edit(&mut c, cfg, op, &mut p, &format!("/operations/{n}"))?;
                        if matches!(
                            string(op, "op"),
                            "move_items" | "duplicate_item" | "create_folder"
                        ) {
                            validate_size(&c.items, 0, &mut 50_000)?;
                            if op["op"] == "duplicate_item"
                                && json!(c).to_string().len() > crate::agent::frame::MAX_FRAME_BYTES
                            {
                                return Err(invalid("/operations"));
                            }
                        }
                    }
                }
                p.after.push(c)
            }
        }
    }
    let mut ids = HashSet::new();
    for r in records
        .iter()
        .filter(|r| !p.before.iter().any(|b| r.collection.id == b.collection.id))
    {
        walk(&r.collection.items, &mut |i| {
            ids.insert(i.id());
        });
    }
    for c in &p.after {
        validate_size(&c.items, 0, &mut 50_000)?;
        let mut duplicate = false;
        walk(&c.items, &mut |it| {
            if !ids.insert(it.id()) {
                duplicate = true
            }
        });
        if duplicate {
            return Err(invalid("/item_ids"));
        }
        if cfg.catalog.capabilities(c.id.0).contains(&"details") || tool == "create_collection" {
            let protected = policy::protected_vars(c, cfg);
            for name in policy::refs(&json!(c).to_string()) {
                if !c.variables.contains_key(name) && !protected.contains(name) {
                    p.missing.insert(name.into());
                }
            }
        }
    }
    Ok(p)
}
