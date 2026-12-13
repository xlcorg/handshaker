use super::*;
use crate::collections::{tree, ItemId, RequestTemplate};
const PAGE: usize = 200;

fn counts(c: &Collection) -> (usize, usize) {
    let (mut folders, mut requests) = (0, 0);
    walk(&c.items, &mut |i| match i {
        Item::Folder(_) => folders += 1,
        Item::Request(_) => requests += 1,
    });
    (folders, requests)
}
fn safe(s: &str) -> &str {
    if policy::check_inputs(&json!(s), &[]).is_ok() {
        s
    } else {
        "[protected]"
    }
}
fn outline(i: &Item) -> Value {
    let mut value = json!({"id":i.id().0,"name":safe(i.name()),"type":"folder"});
    if let Item::Request(req) = i {
        value["type"] = json!("request");
        match &req.template {
            RequestTemplate::Http(t) => {
                value["protocol"] = json!("http");
                value["method"] = json!(t.method);
                if let Some(route) = policy::route(&t.url_template) {
                    value["url_template"] = json!(route)
                }
            }
            RequestTemplate::Grpc(t) => {
                value["protocol"] = json!("grpc");
                value["service"] = json!(safe(&t.service));
                value["method"] = json!(safe(&t.method));
            }
        }
    }
    value
}
fn flatten(
    items: &[Item],
    parent: Option<Uuid>,
    path: &mut Vec<String>,
    f: &mut impl FnMut(&Item, Value, &[String]),
) {
    for (pos, i) in items.iter().enumerate() {
        let mut node = outline(i);
        node["parent_id"] = json!(parent);
        node["position"] = json!(pos);
        f(i, node, path);
        if let Item::Folder(folder) = i {
            path.push(safe(&folder.name).into());
            flatten(&folder.items, Some(folder.id.0), path, f);
            path.pop();
        }
    }
}
pub(super) fn page(
    dir: &Path,
    records: &[Record],
    config: &McpConfig,
    tool: &str,
    args: &Value,
) -> Result<Value> {
    let access = &config.catalog;
    let selected = args.get("collection_id").map(id).transpose()?;
    let details = string(args, "view") == "details";
    if let Some(cid) = selected {
        access.require(cid, if details { "details" } else { "outline" })?;
    }
    let mut visible = records
        .iter()
        .filter(|r| {
            selected.map_or(true, |id| id == r.collection.id.0)
                && !access.capabilities(r.collection.id.0).is_empty()
        })
        .collect::<Vec<_>>();
    visible.sort_by_key(|r| r.collection.id.0);
    if selected.is_some() && visible.is_empty() {
        return Err(missing());
    }
    let mut filters = args.clone();
    filters.as_object_mut().unwrap().remove("cursor");
    let revisions: Vec<_> = visible.iter().map(|r| r.revision()).collect();
    let key = digest(&(
        dir.to_string_lossy(),
        tool,
        filters,
        access,
        revisions,
        &config.extra_redacted_headers,
    ));
    let offset = if let Some(cursor) = args.get("cursor") {
        let bad = || conflict("stale_cursor", "/cursor");
        let (num, check) = cursor
            .as_str()
            .and_then(|s| s.split_once('.'))
            .ok_or_else(bad)?;
        let n = num.parse::<usize>().map_err(|_| bad())?;
        if digest(&(&key, n)) != check {
            return Err(bad());
        }
        n
    } else {
        0
    };
    let mut result = json!({"next_cursor":null});
    let mut rows = Vec::new();
    let field = match tool {
        "list_collections" => {
            result["capabilities"] = if access.create {
                json!(["create"])
            } else {
                json!([])
            };
            for r in visible {
                let c = &r.collection;
                let (folders, requests) = counts(c);
                rows.push(json!({"id":c.id.0,"name":safe(&c.name),"revision":r.revision(),"pinned":c.pinned,
                    "folder_count":folders,"request_count":requests,"capabilities":access.capabilities(c.id.0)}));
            }
            "collections"
        }
        "search_catalog" => {
            let query = string(args, "query").to_lowercase();
            for r in visible {
                let c = &r.collection;
                let revision = r.revision();
                let mut hit = |mut node: Value, path: &[String]| {
                    if args.get("kind").is_some_and(|v| *v != node["type"])
                        || args.get("protocol").is_some_and(|v| *v != node["protocol"])
                    {
                        return;
                    }
                    if !["name", "url_template", "method", "service"]
                        .iter()
                        .any(|k| string(&node, k).to_lowercase().contains(&query))
                    {
                        return;
                    }
                    let o = node.as_object_mut().unwrap();
                    if let Some(item) = o.remove("id") {
                        o.insert("item_id".into(), item);
                    }
                    let kind = o.remove("type").unwrap();
                    o.insert("kind".into(), kind);
                    node["collection_id"] = json!(c.id.0);
                    node["collection_name"] = json!(safe(&c.name));
                    node["revision"] = json!(revision);
                    node["breadcrumb"] = json!(path);
                    rows.push(node);
                };
                hit(json!({"name":safe(&c.name),"type":"collection"}), &[]);
                flatten(
                    &c.items,
                    None,
                    &mut vec![safe(&c.name).into()],
                    &mut |_, v, p| hit(v, p),
                );
            }
            "matches"
        }
        _ => {
            let r = visible[0];
            let c = &r.collection;
            result["collection_id"] = json!(c.id.0);
            result["revision"] = json!(r.revision());
            result["capabilities"] = json!(access.capabilities(c.id.0));
            let subtree = args.get("item_id").map(id).transpose()?.map(ItemId);
            let mut ids = BTreeSet::new();
            if let Some(target) = subtree {
                let item = tree::find_item(&c.items, target).ok_or_else(missing)?;
                walk(std::slice::from_ref(item), &mut |it| {
                    ids.insert(it.id().0);
                });
            }
            let mut hidden = vec![];
            if details && subtree.is_none() {
                let protected = policy::protected_vars(c, config);
                result["properties"] = json!({"name":safe(&c.name),"description":c.description.as_deref().map(safe),"default_tls":c.default_tls,"pinned":c.pinned});
                result["variables"] = json!({});
                for (k, v) in &c.variables {
                    if protected.contains(k) {
                        hidden.push(format!(
                            "/variables/{}",
                            k.replace('~', "~0").replace('/', "~1")
                        ));
                    } else {
                        result["variables"][k] = json!(v);
                    }
                }
                if c.links.iter().all(policy::link_ok) {
                    result["links"] = json!(c.links);
                } else {
                    hidden.push("/links".into())
                }
            }
            flatten(&c.items, None, &mut vec![], &mut |it, mut node, _| {
                if subtree.is_some() && !ids.contains(&it.id().0) {
                    return;
                }
                if details {
                    if let Item::Request(req) = it {
                        let mut omitted = vec![];
                        node["template"] = policy::template(
                            req,
                            &config.extra_redacted_headers,
                            "/template",
                            &mut omitted,
                        );
                        if !omitted.is_empty() {
                            node["redacted_fields"] = json!(omitted)
                        }
                    }
                }
                rows.push(node);
            });
            if !hidden.is_empty() {
                result["redacted_fields"] = json!(hidden)
            }
            "nodes"
        }
    };
    if offset > rows.len() {
        return Err(conflict("stale_cursor", "/cursor"));
    }
    let mut end = offset;
    let mut bytes = result.to_string().len() + 512;
    for row in rows.iter().skip(offset).take(PAGE) {
        bytes += row.to_string().len() + 1;
        if bytes > crate::agent::frame::MAX_FRAME_BYTES {
            break;
        }
        end += 1;
    }
    if end < rows.len() {
        if end == offset {
            return Err(WireError::new(
                Code::ResultTooLarge,
                "Reduce the selected template size.",
            ));
        }
        result["next_cursor"] = json!(format!("{end}.{}", digest(&(&key, end))));
    }
    result[field] = Value::Array(rows.drain(offset..end).collect());
    Ok(result)
}
