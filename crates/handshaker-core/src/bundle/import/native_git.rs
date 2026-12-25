//! Build the Postman v3 "items" tree from its on-disk YAML representation.
//! Only declarative definitions and requests are read, never resource paths
//! supplied by a document (external scripts, example files or certificates).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde_json::{json, Value};

use super::{invalid, CoreError};

type Document = (PathBuf, Value);

fn stem(path: &Path) -> &str {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
}

pub(super) fn matches(path: &Path) -> bool {
    if !matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("yaml" | "yml")
    ) {
        return false;
    }
    let file = stem(path);
    if file == "definition" {
        return super::parent(path) == Some(".resources");
    }
    !path
        .ancestors()
        .skip(1)
        .any(|p| p.extension().is_some_and(|s| s == "resources"))
        && [".request", ".environment", ".globals"]
            .iter()
            .any(|suffix| file.ends_with(suffix))
}

#[derive(Default)]
struct Folder {
    definition: Option<Value>,
    folders: BTreeMap<String, Folder>,
    requests: Vec<Value>,
}

impl Folder {
    fn build(self, title: &str) -> Value {
        let mut doc = self
            .definition
            .unwrap_or_else(|| json!({"$kind": "collection"}));
        if doc["name"].is_null() {
            doc["name"] = title.into();
        }
        let mut items = self.requests;
        items.extend(self.folders.into_iter().map(|(name, f)| f.build(&name)));
        let order = |v: &Value| v["order"].as_f64().unwrap_or(f64::INFINITY);
        items.sort_by(|a, b| {
            order(a)
                .total_cmp(&order(b))
                .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
        });
        doc["items"] = Value::Array(items);
        doc
    }
}

pub(super) fn assemble(
    documents: Vec<Document>,
    selected: &Path,
) -> Result<Vec<Document>, CoreError> {
    let mut result = vec![];
    let mut roots = BTreeMap::<PathBuf, Folder>::new();
    for (path, mut doc) in documents {
        if !matches(&path) {
            result.push((selected.join(path), doc));
            continue;
        }
        if !doc.is_object() {
            return Err(invalid("Expected a Postman YAML object."));
        }
        let file = stem(&path);
        if file.ends_with(".environment") || file.ends_with(".globals") {
            let (title, scope) = file.rsplit_once('.').unwrap();
            doc["_postman_variable_scope"] = scope.into();
            if doc["name"].is_null() {
                doc["name"] = title.into();
            }
            result.push((selected.join(path), doc));
            continue;
        }

        let mut dirs: Vec<_> = path
            .parent()
            .unwrap_or(Path::new(""))
            .iter()
            .map(|s| s.to_string_lossy())
            .collect();
        if file == "definition" {
            dirs.pop();
        } // .resources
        let start = dirs
            .iter()
            .position(|s| s == "collections")
            .map(|i| i + 2)
            .filter(|i| *i <= dirs.len())
            .unwrap_or_default();
        let mut root = selected.to_owned();
        for part in &dirs[..start] {
            root.push(part.as_ref());
        }
        let mut folder = roots.entry(root).or_default();
        for part in &dirs[start..] {
            folder = folder.folders.entry(part.to_string()).or_default();
        }
        if file == "definition" {
            if doc["$kind"] != "collection" || folder.definition.replace(doc).is_some() {
                return Err(invalid(
                    "Invalid or duplicate Postman collection definition.",
                ));
            }
        } else {
            if doc["name"].is_null() {
                doc["name"] = file.trim_end_matches(".request").into();
            }
            folder.requests.push(doc);
        }
    }
    for (path, folder) in roots {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Postman");
        let doc = folder.build(name);
        result.push((path, doc));
    }
    Ok(result)
}
