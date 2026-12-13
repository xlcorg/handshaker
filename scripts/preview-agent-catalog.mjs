// Design fixture only. Print the catalog portion of a proposed tools/list result.
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";

const schema = createRequire(import.meta.url)(
  "../docs/agent-catalog.schema.json",
);

const access = {
  list_collections: "read",
  search_catalog: "read",
  get_collection: "read",
  create_collection: "add",
  edit_collection: "modify",
  move_items_between_collections: "modify",
  delete_collection_entries: "modify",
  delete_collection: "modify",
  list_collection_versions: "read",
  restore_collection_version: "modify",
  export_collection: "add",
  import_collection: "add",
};

// Resolve the transitive closure once. Inlining item -> folder -> item would loop.
function inputSchema(root) {
  const defs = {};
  function visit(value) {
    if (!value || typeof value !== "object") return;
    if (value.$ref) {
      const name = /^#\/\$defs\/(\w+)$/.exec(value.$ref)?.[1];
      if (!name || !Object.hasOwn(schema.$defs, name)) {
        throw new Error(`Unknown schema reference: ${value.$ref}`);
      }
      if (!Object.hasOwn(defs, name)) {
        defs[name] = schema.$defs[name];
        visit(defs[name]);
      }
    }
    for (const child of Object.values(value)) visit(child);
  }
  visit(root);
  return { $schema: schema.$schema, ...root, $defs: defs };
}

export function previewCatalog() {
  const tools = schema.oneOf.map(({ properties }) => {
    const name = properties.name.const;
    if (!Object.hasOwn(access, name)) throw new Error(`Classify tool: ${name}`);
    const { title, description, ...input } = schema.$defs[name];
    const readOnlyHint = access[name] === "read";
    return {
      name,
      title,
      description,
      inputSchema: inputSchema(input),
      annotations: {
        readOnlyHint,
        openWorldHint: false,
        ...(!readOnlyHint && {
          destructiveHint: access[name] === "modify",
          idempotentHint: false,
        }),
      },
    };
  });
  return { resultType: "complete", ttlMs: 0, cacheScope: "private", tools };
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  console.log(JSON.stringify(previewCatalog(), null, 2));
}
