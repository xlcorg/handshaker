# MCP interface for managing Handshaker collections

Implementation and planned extensions · December 13, 2026 · [Design review and evidence](agent-mcp-review.md) · [Argument schema](agent-catalog.schema.json) · [Agent IPC v1](agent-ipc-v1.md) · [Presence and future audit](agent-presence.md)

A user can ask an agent to build a collection from Swagger, reorganize existing methods by domain, or prepare a change that can be undone. The unit of work is a complete change to the saved catalog. The user can immediately open the result and press Send. The agent has no need to call the service, drive the GUI or import a file to create the collection.

The desktop app and stdio proxy expose eight catalog tools alongside the four execution tools. The four version history and file transfer contracts below are planned extensions. They are absent from discovery.

## Grant access in Handshaker

In **Settings → MCP**, enable MCP, then open **Collection management**. All management grants start off. For an agent building a tree from API documentation, enable **Allow agents to create collections**. The agent reads the documentation and supplies the tree in one call. Handshaker never fetches a Swagger document.

- Select **New collections created by agents** to assign initial permissions. These defaults affect future roots only. To change an existing collection, select it by name and ID suffix.
- To group methods in an existing collection, grant **Read structure** and **Organize**. Grant **Edit templates and settings** for template changes. Use **Share variable values** only for nonsecret variables.
- To transfer items, grant **Move between collections** on both roots. Grant deletion separately on an existing root. Deletion starts with a preview.
- Approve requests and environments for execution separately. Review any changed destination, variables and authentication before approving a request again.

![Collection management in MCP settings](images/agent-catalog.png)

## Tool inventory

The [JSON Schema](agent-catalog.schema.json) validates the `name` and `arguments` part of MCP `tools/call`. Each named definition describes one tool's input. The wrapper is a test fixture. Publish an object input schema per tool with only its reachable local definitions. Preserve recursive references. Strip protocol metadata and normalize omitted `arguments` to `{}` before validating. Run `node scripts/preview-agent-catalog.mjs` to preview the schema, including the planned extensions to `tools/list`. A question mark below means optional.

| Catalog tool | Arguments | Result |
| --- | --- | --- |
| `list_collections` | `cursor?` | Profile capabilities and visible collections with ID, name, revision, counts, pinned state and effective capabilities. Includes empty collections. |
| `search_catalog` | `query, collection_id?, kind?, protocol?, cursor?` | Search visible collection, folder and request names, safe HTTP paths and gRPC method names. Return IDs, breadcrumbs and revisions. |
| `get_collection` | `collection_id, view?, item_id?, cursor?` | Ordered tree or subtree, stable IDs, collection revision and effective permissions. Defaults to `outline`. |
| `create_collection` | `collection` | Creates one complete tree, including an empty one. Returns the collection ID, revision and counts. |
| `edit_collection` | `collection_id, expected_revision, operations[]` | Applies one ordered batch to one tree. Returns the new revision, generated IDs by reference, counts and the previous version ID. |
| `move_items_between_collections` | `source, destination, item_ids[], parent, position?` | Transfers subtrees between two collections while preserving IDs. Both endpoints provide `collection_id` and `expected_revision`. Returns both new revisions and a shared version ID. |
| `delete_collection_entries` | `collection_id, expected_revision, entries[]` | Remove explicit items, variables or links in one revision. Requires deletion rights. Returns affected counts and the previous version ID. |
| `delete_collection` | `collection_id, expected_revision` | Requires explicit deletion rights. Returns the deletion revision and recovery version ID. |

| Planned version and transfer tool | Arguments | Result |
| --- | --- | --- |
| `list_collection_versions` | `collection_id?, cursor?` | Authorized version metadata, including recoverable deleted collections. Each entry has a version ID, time, reason, affected IDs, counts and current target revisions. |
| `restore_collection_version` | `version_id, targets[]` | Restores the exact authorized set of collections at their expected revisions. Returns the new revisions and a version ID for undoing the restore. |
| `export_collection` | `collection_id, expected_revision` | Creates a portable, filtered artifact. Returns `artifact_id, digest, format, counts, omitted_fields`. |
| `import_collection` | `artifact_id, digest, name?` | Imports the validated artifact as a new collection with fresh IDs. Returns its ID, revision, counts and fields the user must fill. |

**Common write arguments.** All writes, including export, require a fresh `operation_id` UUID chosen by the caller. The tables omit this field and `dry_run`. Both delete tools and restore preview by default. Only an explicit `dry_run: false` requests a commit for those tools. Other writes default to commit. The app enforces these defaults even if the client ignores schema defaults.

**Pagination.** The four read tools use opaque cursors. Page cursors are bound to the same profile, filter, access scope and revision. Return `next_cursor: null` at the end. A stale cursor returns `Conflict` so the agent can restart the read.

The four [v1 tools](agent-ipc-v1.md#public-mcp-contract) remain separate. `list_requests` enumerates requests and environments approved for use, `get_request` reads an approved execution template, `describe_method` can perform gRPC reflection and `send_request` executes a saved request. None is a prerequisite for catalog work. Neither `get_history` nor a general settings or file access tool belongs in this interface.

### Discovery and result conventions

- `list_collections` returns `{capabilities, collections, next_cursor}`. Each summary is `{id, name, revision, pinned, folder_count, request_count, capabilities}`. Capability names are `create`, `outline`, `details`, `organize`, `edit`, `transfer`, `delete`, `export`, `import`, and `restore`. Report only granted, implemented capabilities. The app rechecks them at execution time.
- `search_catalog` returns `{matches, next_cursor}`. A match contains `collection_id`, `collection_name`, `revision`, `kind`, `name` and an ordered `breadcrumb` of ancestor names. Include `item_id` for non-root nodes and the same safe routing fields as the outline for requests. Filter authorized structures before matching. Never search raw bodies, secrets or resolved values. Use literal case-insensitive matching and stable ordering by collection and tree position. A protocol filter restricts matches to requests.
- `get_collection` returns `{collection_id, revision, capabilities, nodes, next_cursor}`. Details may also include `properties`, `variables`, `links`, `redacted_fields` and a filtered `template` on each request. Return nodes in depth-first order, including empty folders. A subtree read includes its root.
- `list_collection_versions` returns `{versions, next_cursor}` with `{version_id, created_at_ms, reason, targets, counts}` per entry. The `targets` array is valid input for restore while those revisions remain current.
- A mutation returns `{status, operation_id, counts, warnings}` plus the tool-specific fields above. Use `status: "preview"` for validation and `status: "committed"` for a completed change. Return `status: "unchanged"` for a no-op. A single-root change returns `collection_id` and `revision`. Multi-root changes return `targets[]` with resulting revisions. Omit `previous_version_id` when there was no previous state. Return `refs` for local references and `missing_inputs` for template names the user must supply. Optional empty lists may be omitted.
- Report `readOnlyHint: true` only on the four catalog reads. Treat any tool capable of removing or replacing data as potentially destructive, even when a particular call is a preview. Hints never authorize a write. A proxy must not invent initial catalog permissions from the execution allowlist.

## How an agent uses the interface

| User request | Agent calls |
| --- | --- |
| Build Payments from this Swagger link | Read OpenAPI using the agent's own access. Call `create_collection` once with the entire tree. Report unsupported operations and missing input. |
| Find the refund endpoint across a large workspace | Use `search_catalog` with `query: "refund"`. If matches are ambiguous, compare breadcrumbs and use IDs to select a target. |
| Group the existing methods by resource or service | Find the collection, read its outline, then call `edit_collection` once to create folders and move existing requests by ID. |
| Correct the body and add paging parameters | Read the authorized request details, patch its template and set ordinary variables in one edit. |
| Move a folder to another collection | Read both revisions and call `move_items_between_collections` once. Never simulate this by copying and deleting. |
| Remove obsolete methods | Preview `delete_collection_entries` and check the affected counts. Apply only with a delete grant. |
| Revert the last reorganization | Find its previous version and restore it using the current revision. No file export is needed. |
| Share or import a collection | Export a filtered artifact or import a designated artifact. Keep the original collection intact. |

### Discover the structure without sending anything

`list_collections` reports global capabilities even when the list is empty. It lists only accessible roots. `get_collection` returns a revision and ordered nodes with `id, parent_id, position, type, name`. For requests the outline includes the protocol, HTTP method and safe route template, or gRPC service and method. It excludes credentials, resolved values, query strings, headers and bodies. Folder membership and order must survive pagination. IDs disambiguate identical display names.

Use `view: "details"` for permitted template fields, collection properties, links, variable names and editable nonsecret values. Address a single request or folder with `item_id`. Return protected fields as paths in `redacted_fields` and omit their values. Omitted fields survive an edit. Reject attempts to overwrite hidden data with redaction markers or replace a partially hidden array. Structure-only access is sufficient for grouping. The app never resolves variables, performs reflection or sends traffic to produce this view.

### Create a complete tree

```json
{
  "name": "create_collection",
  "arguments": {
    "operation_id": "00000000-0000-4000-8000-000000000001",
    "collection": {
      "name": "Payments",
      "variables": {
        "payments_base_url": "https://api.example.test",
        "payment_id": "42"
      },
      "items": [
        {
          "type": "folder",
          "name": "Payments",
          "items": [
            {
              "type": "request",
              "name": "Get payment",
              "protocol": "http",
              "method": "GET",
              "url_template": "{{payments_base_url}}/payments/{{payment_id}}",
              "query": [],
              "headers": [],
              "body": { "kind": "none" },
              "auth_mode": "inherit"
            }
          ]
        }
      ]
    }
  }
}
```

The agent can use OpenAPI tags for folders, operation names for request names and parameter examples for templates. Resolve references in the specification outside Handshaker. If the agent cannot access the document, it must report that limitation. The MCP server does not fetch arbitrary URLs. Save literal templates. Prefer service-specific variable names because environment values override collection values. Report missing credentials or examples without inventing values.

- HTTP supports [GET, POST, PUT, PATCH, DELETE, HEAD and OPTIONS](../crates/handshaker-core/src/http/mod.rs). Store the URL template and ordered query and header rows. Duplicate keys are valid. Body kinds are `none`, `json`, `text` and URL-encoded `form`. Saved rows include `enabled`, unlike the literal override rows in v1. Default to empty arrays, no body and inherited auth. Keep JSON templates as strings. Report unsupported verbs, multipart and binary payloads instead of silently changing the method or encoding.
- gRPC accepts `address_template, service, method, body_template`, optional `metadata` and optional `tls_override`. Creating a template needs no network call. The ability to save a streaming method gives no new execution capability to v1.
- The app assigns all UUIDs and runtime fields. Reject caller-supplied node IDs on creation, unknown properties, access flags and credentials. A matching name never overwrites an existing collection. One call carries one tree within the IPC limit. If too large, split only when the user accepts separate commits and the agent has the necessary editing rights on the new root. With create-only access, report the limit before creating anything. Never claim atomicity across those calls.

### Organize existing requests in one edit

```json
{
  "name": "edit_collection",
  "arguments": {
    "operation_id": "00000000-0000-4000-8000-000000000002",
    "collection_id": "00000000-0000-4000-8000-000000000010",
    "expected_revision": "r17",
    "operations": [
      { "op": "create_folder", "ref": "@read", "name": "Queries", "parent": null },
      { "op": "create_folder", "ref": "@write", "name": "Commands", "parent": null },
      { "op": "move_items", "items": ["00000000-0000-4000-8000-000000000011", "00000000-0000-4000-8000-000000000013"], "parent": "@read" },
      { "op": "move_items", "items": ["00000000-0000-4000-8000-000000000012"], "parent": "@write" }
    ]
  }
}
```

Each `@ref` names one node created earlier in this batch. Resolve it locally and return the assigned UUID on commit. Reject duplicate and forward references. `parent: null` means root. A parent must be a folder in the target collection. A zero-based position refers to the destination after detaching the source. Omission appends within the item's group. Respect the GUI's folders-first ordering. Reject cycles and overlapping source subtrees. A move preserves UUID, descendants, request template, usage and history associations.

| Operation | Behavior |
| --- | --- |
| `create_folder`, `add_request` | Insert an empty folder or a complete HTTP or gRPC template. New nodes can be referenced later in the batch. |
| `move_items`, `rename_item` | Group IDs by destination folder, preserving input order within each kind. Detach the whole group before computing positions. Rename one folder or request by ID. |
| `duplicate_item` | Copy a permitted subtree with fresh IDs and no send grants. Reject copying protected content the caller cannot read. |
| `patch_request` | Change only supplied fields of the existing protocol. Preserve missing fields and immutable IDs. Validate replacement rows in order. |
| `set_properties` | Patch the name, description, pin or default TLS setting. Clearing a description uses null. |
| `set_variable`, `rename_variable` | Manage ordinary collection variables by key. Reject collisions, including hidden keys. Renaming reports affected placeholders without rewriting arbitrary text. |
| `add_link`, `update_link`, `move_link` | Manage named URL templates. Links use an index at that step of the ordered batch. Reject index-based edits when the link list is filtered. |

### Remove entries without giving ordinary edits delete semantics

`edit_collection` rejects `delete_item`, `remove_variable` and `remove_link`. Only `delete_collection_entries` accepts those entries. Identify a request or folder by `item` UUID, a variable by `key` or a link by `index` in the original, fully visible revision. Resolve all targets before removal. Reject duplicate targets, overlaps, protected fields and filtered link lists. A nonempty folder requires `recursive: true`. Preview reports descendant counts and affected grants. The operation is atomic. Use `delete_collection` only for the root.

Defaulting to preview prevents an omitted flag from deleting data. A flag is never evidence of user permission. The app rechecks the grant, revision and entire impact at commit. Edits cannot remove protected entries by replacing the parent or setting fields to null.

### Preview, commit and failure

A dry run checks the same grants, revisions, references, types and impact as a write. Return `status: "preview"`, counts of affected objects, unresolved input names, affected send grants and warnings. A preview consumes no operation ID, creates no permanent IDs, backups or artifacts, and changes no revision. The caller can resubmit the same arguments with `dry_run: false`. Repeat all checks at commit time. Preview confers no rights.

Example result of the organization batch after commit.

```json
{
  "status": "committed",
  "operation_id": "00000000-0000-4000-8000-000000000002",
  "collection_id": "00000000-0000-4000-8000-000000000010",
  "revision": "r18",
  "previous_version_id": "00000000-0000-4000-8000-000000000020",
  "refs": {
    "@read": "00000000-0000-4000-8000-000000000021",
    "@write": "00000000-0000-4000-8000-000000000022"
  },
  "counts": { "folders_created": 2, "items_moved": 3, "send_grants_invalidated": 0 }
}
```

Return the same structured and text results as v1. Keep preview and commit responses within the frame limit before writing. Reject the entire batch on validation failure. For an unknown tool or malformed MCP envelope, return a JSON-RPC error. For a known tool's invalid argument or a business conflict, return `isError: true` with a single JSON text block. Keep v1's `code` and `message` and add a stable `reason`, a JSON Pointer `field_path` relative to arguments and an actionable `next_action` where appropriate. Never echo rejected values or raw parser diagnostics.

Example decoded error content for a revision conflict.

```json
{
  "code": "Conflict",
  "reason": "stale_revision",
  "message": "The collection changed after you read it.",
  "field_path": "/expected_revision",
  "next_action": "Read get_collection again and rebuild the batch against the current revision."
}
```

Use `/operations/2/parent` for an invalid destination in the third operation. A reused operation ID with changed intent returns `operation_id_reused`. An invalid page cursor returns `stale_cursor`. For `NotAllowed`, stop and report missing access. Do not suggest retrying a denied call or rotating an ID to bypass an uncertain write.

| Situation | Response |
| --- | --- |
| Disabled MCP or missing permission | `Disabled` or `NotAllowed`. Do not reveal inaccessible objects. |
| Missing visible node, invalid parent, duplicate reference, cycle or unknown field | `NotFound` or `InvalidArgument` |
| Stale revision, cursor, operation ID reused with different arguments, or changed import artifact | `Conflict`. Read the current state before replanning. |
| Old app or oversized input | `ProtocolMismatch` or `FrameTooLarge` before dispatch. The limit is 8 MiB for the complete IPC frame. |
| Snapshot or storage failure | JSON-RPC `-32603` with `data.code: "Storage"`. No write proceeds without its required backup. |
| Cancellation or lost reply | Before commit, stop without publishing a change. Once commit starts, finish it or recover it. `ConnectionLost` means the outcome may be unknown. Never replay a write automatically. |

A write carries a stable, random `operation_id` distinct from the session's IPC frame ID. The app records an outcome with the profile, operation ID and request digest. A deliberate identical retry under current authorization returns the prior receipt without a second write, backup or event. Check the receipt before comparing revisions. If the outcome cannot be established during recovery, report uncertainty and reconcile the catalog before any new attempt. A new operation ID represents new intent. A recovery check must not use an expired receipt to silently repeat a change.

## Permission boundaries

All permissions belong to the open profile and are granted by the user in Handshaker. The app checks them for each call and again under the write lock. A client name, a known UUID, a prior creation or a successful preview never grants access. New catalog permissions default to off, including on upgrade. Existing v1 execution rights do not give catalog access.

| Permission | Scope |
| --- | --- |
| Create | Create new roots from complete trees. The user can separately choose which management rights apply to new roots. A create-only caller gets a receipt even when it cannot read the result later. Never include send or delete by default. |
| Read structure | Enumerate selected collections and read their outlines. Include empty folders and requests that cannot be sent through MCP. |
| Read details | Inspect permitted, filtered templates and settings. Protected values remain hidden. |
| Organize | Create folders, rename and reorder items, and move subtrees within the collection. Requires structure access. |
| Edit | Add, duplicate or patch requests, manage properties, links and nonsecret variables. Requires the relevant read access. A cross-collection move requires explicit transfer and edit rights on both roots. Transfer is a relocation with preserved identity. It cannot replace a target or discard the source item. |
| Delete | Separately authorize removal of requests, folders, links, variables or a whole collection. Check every affected descendant. Require the same deletion grant for any implicit loss through replacement, import or restore. |
| Export, import, restore | Separate grants for each operation. Export cannot disclose more than the permitted view. Import also requires create. Restore requires rights to every target and delete if it would remove data. |
| Execute | Keep the v1 user-selected request and environment grants separate. Manual Send never grants MCP access. |

The **Organize** permission alone covers the user's request to group existing methods by service, HTTP resource or another visible property. It needs no body access, delete grant or network execution. Reordering and renaming leave send grants intact. No generic replace-tree operation may bypass a denied action.

### Collection settings and secrets

Use the fields exposed in [Collection Overview](../src/features/catalog/overview/CollectionOverview.tsx). Keep global [Settings](../src/features/settings/SettingsDialog.tsx), access control, active environment, history controls, network defaults, application preferences and arbitrary filesystem paths outside the tool surface.

- Ordinary collection variables may be created and edited. Preserve literal `{{name}}` references. A protected value can be represented by a missing-input name for the user to fill. The current maps store plain strings. Treat legacy values as protected until the user marks them shareable. Protect variables used by credentials, including indirect references. Keep environment writes separate because an environment can affect other collections.
- Never let an agent supply, retrieve or change private keys, API tokens, client secrets, credential-bearing headers or arbitrary OS environment bindings. The current [auth model](../crates/handshaker-core/src/auth/mod.rs) can read OS environment variables by name. A tool must not allow the agent to choose one. Keep secret assignment and OAuth endpoint changes under user control. No secret values in errors, version metadata or audit events.
- Allow HTTP `auth_mode` values `inherit` and `off` for permitted templates. Preserve existing protected auth when omitted. New gRPC requests inherit the collection default. Keep certificate verification on. Reject attempts to weaken an existing security policy, including changes through dependent variables, URLs, links, import and moves. A change that would redirect existing credentials to a new destination requires the user to rebind them in the GUI.
- Reuse these checks across create, edit, copy, transfer and import. An agent cannot replace protected content simply by changing its representation. Editing arbitrary application data cannot reliably distinguish a pasted secret from an ordinary string. Keep credential fields out of the schema, restrict writable values to user-designated nonsecret data and fail closed for protected fields.

### Execution grants follow the approved request

The [MCP configuration](../crates/handshaker-core/src/mcp.rs) binds each approved request UUID to its collection, a generation and the execution inputs. A template change stores the new generation in the collection file. It is distinct from a collection's edit revision.

- A new, copied, imported or restored request starts with a fresh execution revision and no grant. Changing a template, destination or auth rotates the affected revision. Changing shared variables, TLS or auth rotates the revisions of affected requests. When dependencies are uncertain, invalidate the whole affected collection. Moving across roots also changes the resolution context.
- Check the grant against the same immutable snapshot used by `list_requests`, `get_request`, `describe_method` and `send_request` before reflection, OAuth or sending. An earlier grant cannot authorize a modified request. Select all captures only the IDs and revisions visible at that action.
- Migrate existing grants against the current saved templates before enabling catalog writes. If a grant cannot be bound unambiguously, require explicit reapproval. An unrelated [settings save](../src/features/mcp/McpConfigProvider.tsx) must never silently renew a stale grant.

## Saving a previous version is automatic

The agent does not need to remember to export before editing. After validation and revision checks, Handshaker stores a private pre-change version of every affected root before the first persisted change. This applies to edits, moves, deletes and restores. A new root has no previous version. A no-op or preview produces none. Keep snapshots outside the live collections directory. Protect them like profile data. Return only an opaque version ID and metadata to MCP.

The profile stores private backups under `agent-catalog/versions` and operation outcomes under `agent-catalog/receipts`. These files stay local and currently have no automatic expiration. Backups can contain protected values. Protect the directory like the live profile. The app writes `collections/.catalog-commit` before publishing a batch. Startup finishes any pending publication, including settings and the receipt, before loading the collection files. If storage fails after that point, repair the storage problem and restart the app. Check the original operation ID before submitting another change.

## Planned restore and file transfer

A version has an exact target set, schema version, checksum and source revisions. For a cross-collection move both roots belong to one version. Restore them together. For a deleted root, keep a tombstone revision so an explicit restore can detect a conflicting recreation. Verify current permissions for the historical scope, create a backup of the current state, restore the approved structure with fresh revisions, and never resurrect execution grants. Only the app can resolve protected credential material. A restore that would change a protected binding requires user action.

The existing [GUI bundle import](../src-tauri/src/commands/bundle.rs) merges by ID and may leave newly added items in place. It cannot undo a reorganization. The [native bundle](../crates/handshaker-core/src/bundle.rs) also contains unfiltered collection fields. Keep the portable transfer path distinct from private recovery.

- Export produces a versioned, filtered artifact in app-managed storage. Do not return the raw bundle. Exclude secrets, protected values, environment data, permissions, history, runtime IDs and usage data. Identify omitted paths so the user can complete the setup.
- Import accepts a designated artifact handle and digest in the same profile. A matching export or an app-approved file handoff supplies this pair. The agent cannot choose a local path. Validate the exact bytes, version, size, structure and access policy. Reject foreign handles, paths and unknown versions. Generate fresh IDs and preserve the original. Updating an existing collection uses explicit operations against its current revision.
- The four version and transfer tools can ship later. Automatic backup, safe recovery and no partial writes are requirements for editing existing data. Until a capability is implemented, omit it from discovery.

## Implementation

| Component | Responsibility |
| --- | --- |
| [MCP server](../crates/handshaker-mcp/src/server.rs) | Advertise typed inputs and filtered results. Route catalog calls through the shared PR3 session. No direct reads of the profile, independent authorization or execution. |
| [Agent wire](../crates/handshaker-core/src/agent_wire.rs) | Introduce versioned call variants and `Conflict`. Current frames reject unknown variants. Negotiate v2 before sending a catalog call. The MCP tool list is independent of the IPC handshake. A v1 IPC session carries the original four methods. Return `ProtocolMismatch` locally for unsupported catalog calls. |
| [App dispatch](../src-tauri/src/agent_ipc/dispatch.rs) | Check profile and object permissions. Resolve local references, validate the entire batch and calculate affected grants. Share this logic between preview and commit. |
| [Core tree](../crates/handshaker-core/src/collections/tree.rs) | Apply ordered operations to a copy. Reuse add, rename, move, duplicate and delete. Enforce strict ID uniqueness and missing-target checks around helpers that intentionally treat duplicates or missing IDs as no-ops. |
| [CollectionStore](../crates/handshaker-core/src/collections/store.rs) | Add create-only and revision-checked writes shared by MCP and GUI. Serialize validation, backup and commit. A stale writer gets `Conflict`. Include usage and expansion writes in synchronization without losing their updates. |
| [Local persistence](../crates/handshaker-core/src/catalog/storage.rs) | Publish the affected roots, settings and outcome through a single recovery journal. |
| [Catalog synchronization](../src/features/catalog/catalogSync.ts) | Apply committed changes to the shared tree and preserve edits in progress. |

Reads return up to 200 rows per page and stay within the IPC frame limit. Pass the server's `next_cursor` as `cursor` with the original filters. Changes to the visible data or permissions invalidate a cursor. Writes accept trees up to 40 folder levels and 50,000 nodes per root.

A committed change emits one `CatalogChanged { revision, changed_ids, removed_ids }` without payloads. The window subscribes before the first snapshot and fetches updated roots together. It ignores duplicates, reconciles gaps and checks the presence revision every five seconds to detect a missed final event. Focus also triggers reconciliation. The app detaches an open draft when the backing request moves to a different root, changes template or disappears. The editor keeps its text. A stale full collection save fails without overwriting newer content.

## Acceptance cases

1. Create 100 requests in one call with both execution allowlists empty. Verify one complete tree, no service traffic, immediate UI refresh and no ability to send, including from a second session or after restart.
2. Organize the same 100 requests into five new folders in one edit using only structure and organization rights. Preserve request UUIDs, templates, counters and existing send approvals. Verify an invalid final move leaves the original tree untouched.
3. Check nested moves, ordering, duplicate names, repeated query keys, empty folders, missing parents, forward references, cycles, duplicate operation IDs, conflicting revisions and overlapping transfers. A copied subtree has fresh IDs throughout.
4. Refuse direct and indirect deletion without a delete grant. Verify a nonempty folder requires explicit recursion. After deletion, recover the original tree without re-enabling grants.
5. Try adding an ordinary variable, patching a protected value, changing an approved URL and moving an approved request into another auth context. Require a new send approval whenever execution semantics change.
6. Interrupt backup and each write of a two-root move. After recovery there is one copy of each node. Lose the reply after a commit and check that a deliberate same-ID retry returns its original receipt.
7. **Planned extension.** Export a collection containing synthetic secrets. Check the portable artifact and response for leaks. Import with fresh IDs. Reject tampered bytes. Compare an exact version restore with the ordinary merge behavior.
8. Combine a failed local edit, a delayed autosave and a concurrent agent batch. The UI converges with storage without refreshing the window, losing text or reviving a deleted request.
9. Search two authorized collections with identically named methods and a third hidden collection. Verify that paths disambiguate the first two, the hidden item is absent and only explicit visible IDs are used for edits.
10. Check deletion in a preview and an explicit commit. Reject deletion through `edit_collection`, denial after a grant change and any attempt to remove unlisted descendants without recursive intent.
