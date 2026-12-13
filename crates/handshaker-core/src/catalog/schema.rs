//! One source for validation and MCP discovery. Only local references are allowed.
use super::{invalid, Result};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::LazyLock};

pub const READS: [&str; 3] = ["list_collections", "search_catalog", "get_collection"];
pub const TOOLS: [&str; 8] = [
    "list_collections",
    "search_catalog",
    "get_collection",
    "create_collection",
    "edit_collection",
    "move_items_between_collections",
    "delete_collection_entries",
    "delete_collection",
];

pub struct Definition {
    pub title: String,
    pub description: String,
    pub input: Value,
    validator: jsonschema::Validator,
}
fn collect(src: &Value, node: &Value, defs: &mut Value) {
    if let Some(reference) = node.get("$ref").and_then(Value::as_str) {
        let key = reference
            .strip_prefix("#/$defs/")
            .expect("local catalog reference");
        if defs.get(key).is_none() {
            defs[key] = src[key].clone();
            collect(src, &src[key], defs);
        }
    }
    match node {
        Value::Array(a) => {
            for child in a {
                collect(src, child, defs)
            }
        }
        Value::Object(o) => {
            for child in o.values() {
                collect(src, child, defs)
            }
        }
        _ => {}
    }
}
pub static DEFINITIONS: LazyLock<BTreeMap<&str, Definition>> = LazyLock::new(|| {
    let doc: Value =
        serde_json::from_str(include_str!("../../../../docs/agent-catalog.schema.json"))
            .expect("catalog schema");
    TOOLS
        .into_iter()
        .map(|k| {
            let mut input = doc["$defs"][k].clone();
            let mut defs = json!({});
            collect(&doc["$defs"], &input, &mut defs);
            let object = input.as_object_mut().unwrap();
            let title = object.remove("title").unwrap().as_str().unwrap().to_owned();
            let description = object
                .remove("description")
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned();
            input["$schema"] = doc["$schema"].clone();
            input["$defs"] = defs;
            let validator =
                jsonschema::validator_for(&input).expect("valid catalog tool definition");
            (
                k,
                Definition {
                    input,
                    title,
                    description,
                    validator,
                },
            )
        })
        .collect()
});

pub fn validate(tool: &str, arguments: &Value) -> Result<()> {
    let definition = DEFINITIONS.get(tool).ok_or_else(|| invalid(""))?;
    definition.validator.validate(arguments).map_err(|e| {
        // Report shape, never a rejected scalar, map key or raw diagnostic.
        let path = e.instance_path.to_string();
        let path = path.split("/variables/").next().unwrap_or("");
        invalid(path)
    })?;
    // JSON Schema accepts integral floats. Array positions need a representable
    // integer, including when a client supplies a number larger than u64.
    for field in ["operations", "entries"] {
        for (i, operation) in arguments[field]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            for property in ["position", "index"] {
                if operation
                    .get(property)
                    .is_some_and(|v| v.as_u64().and_then(|n| usize::try_from(n).ok()).is_none())
                {
                    return Err(invalid(&format!("/{field}/{i}/{property}")));
                }
            }
        }
    }
    if arguments
        .get("position")
        .is_some_and(|v| v.as_u64().and_then(|n| usize::try_from(n).ok()).is_none())
    {
        return Err(invalid("/position"));
    }
    Ok(())
}
