import assert from "node:assert/strict";
import { test } from "vitest";
import { previewCatalog } from "./preview-agent-catalog.mjs";

const { tools } = previewCatalog();
const byName = new Map(tools.map((tool) => [tool.name, tool]));

test("the design preview has stable names and self-contained input schemas", () => {
  assert.deepEqual(previewCatalog().tools, tools);
  assert.equal(tools.length, 12);
  assert.equal(byName.size, tools.length);
  for (const { name, title, description, inputSchema } of tools) {
    assert.match(name, /^[a-z_]+$/);
    assert.ok(title && description);
    assert.equal(inputSchema.type, "object");
    assert.equal(inputSchema.additionalProperties, false);
    const references = JSON.stringify(inputSchema).matchAll(
      /"\$ref":"#\/\$defs\/(\w+)"/g,
    );
    const used = new Set(Array.from(references, (match) => match[1]));
    assert.deepEqual(used, new Set(Object.keys(inputSchema.$defs)), name);
  }
  const creation = byName.get("create_collection").inputSchema;
  assert.equal(
    creation.$defs.folder.properties.items.items.$ref,
    "#/$defs/item",
  );
  assert.ok(!("operation" in creation.$defs));
});

test("reads are local and cannot change the catalog", () => {
  assert.deepEqual(
    tools.filter((t) => t.annotations.readOnlyHint).map((t) => t.name),
    [
      "list_collections",
      "search_catalog",
      "get_collection",
      "list_collection_versions",
    ],
  );
  for (const tool of tools) assert.equal(tool.annotations.openWorldHint, false);
  assert.equal(
    byName.get("get_collection").inputSchema.properties.view.default,
    "outline",
  );
});

test("organization stays in one batch and deletion has a separate boundary", () => {
  const edit = byName.get("edit_collection");
  const kinds = edit.inputSchema.$defs.operation.oneOf.map(
    (op) => op.properties.op.const,
  );
  assert.ok(kinds.includes("create_folder") && kinds.includes("move_items"));
  assert.ok(!kinds.some((kind) => /^(delete|remove)_/.test(kind)));
  assert.equal(edit.annotations.destructiveHint, true);
  const entries = byName.get("delete_collection_entries").inputSchema.$defs
    .removal.oneOf;
  assert.deepEqual(
    entries.map((e) => e.properties.op.const),
    ["remove_variable", "remove_link", "delete_item"],
  );
  for (const name of [
    "delete_collection_entries",
    "delete_collection",
    "restore_collection_version",
  ]) {
    const tool = byName.get(name);
    assert.equal(tool.annotations.destructiveHint, true);
    assert.equal(tool.annotations.readOnlyHint, false);
    assert.equal(tool.inputSchema.properties.dry_run.default, true);
  }
});

test("moves accept ordered groups and cross-collection transfers require both revisions", () => {
  const defs = byName.get("edit_collection").inputSchema.$defs;
  const move = defs.operation.oneOf.find(
    (op) => op.properties.op.const === "move_items",
  );
  assert.equal(move.properties.items.minItems, 1);
  assert.equal(move.properties.items.uniqueItems, true);
  assert.ok(move.required.includes("parent"));
  const transfer = byName.get("move_items_between_collections").inputSchema;
  for (const field of ["source", "destination"]) {
    assert.ok(transfer.required.includes(field));
    assert.equal(transfer.properties[field].$ref, "#/$defs/revisionCheck");
  }
  assert.deepEqual(transfer.$defs.revisionCheck.required, [
    "collection_id",
    "expected_revision",
  ]);
});
