# Review of the Handshaker MCP interface

December 13, 2026 · [Catalog contract](agent-collections.md) · [IPC and request execution](agent-ipc-v1.md)

## What changed

The design keeps four request tools and proposes eight catalog tools, followed by four optional tools for recovery and file transfer. A build must advertise only the methods it implements. This review covers the interface and executable discovery fixture. It does not enable the proposed catalog methods in the desktop app.

| User intent | Design decision | Evidence |
| --- | --- | --- |
| Find a method without reading every collection | Add `search_catalog`. Return authorized IDs, breadcrumbs and revisions. Read detailed templates only when needed. | [Notion's search and fetch tools](https://developers.notion.com/guides/mcp/tools-search-reference) separate discovery from inspection. [Anthropic's tool design guidance](https://www.anthropic.com/research/writing-tools-for-agents) explains the context cost of exhaustive enumeration. |
| Organize many methods in one collection | Keep one ordered `edit_collection` call. Group the IDs that share a destination under one `move_items` operation. | [Notion page tools](https://developers.notion.com/guides/mcp/tools-pages-reference) accept multiple sources for a move. [GitHub MCP](https://github.com/github/github-mcp-server/blob/main/README.md) exposes one `push_files` action for a group of files. |
| Transfer requests between collections | Use the explicit name `move_items_between_collections`. Require both revisions and check both scopes because inherited settings change. | The [filesystem reference server](https://github.com/modelcontextprotocol/servers/blob/main/src/filesystem/README.md) checks both ends of a move. The [existing app implementation](../src-tauri/src/commands/collection.rs) writes two files and needs recovery before this tool can ship. |
| Remove selected entries | Move removals out of `edit_collection` into `delete_collection_entries`. Keep whole-root deletion separate. Default both delete operations and restore to preview. | [OpenAI's tool design guidance](https://developers.openai.com/plugins/plan/tools) recommends separating operations with different permission or confirmation needs. The [filesystem server](https://github.com/modelcontextprotocol/servers/blob/main/src/filesystem/README.md) provides an edit preview. The specific defaults here are Handshaker decisions. |
| Understand a rejected edit | Return an error reason, a pointer to the rejected field and a safe next action. Distinguish stale data from a reused operation ID. | The [MCP tool error model](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling) separates protocol failures from feedback the caller can act on. |

A group move still counts as a write. `edit_collection` can replace templates, so clients must still see its destructive hint. Removing the deletion variants gives an enforceable limit on the accepted arguments. A separate read-only or organization-only grant remains useful inside the app.

## What a client receives

Run `node scripts/preview-agent-catalog.mjs` to inspect the proposed catalog portion of a complete MCP 2026-07-28 `tools/list` result. It includes all future tools for design review, excludes the four existing request tools and does not touch the user's profile. The [preview script](../scripts/preview-agent-catalog.mjs) uses the same [schema](agent-catalog.schema.json) as the call examples.

- **Discovery.** [MCP tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) define tool availability and order. Handshaker uses a fixed order for a given build. Connecting, disconnecting, changing the current selection or successfully calling a tool does not change this list. The app still checks permissions at use time. Use [private cache hints](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/caching) in the modern result. Legacy transport formatting remains the SDK's responsibility.
- **Schema boundaries.** Each tool has its own title, description and object-rooted `inputSchema`. Copy reachable local definitions once, retaining recursive folder references. Never load remote references. See the [MCP schema reference](https://modelcontextprotocol.io/specification/2026-07-28/schema) and [JSON Schema rules](https://modelcontextprotocol.io/specification/2026-07-28/basic#json-schema-usage). The combined validation document is not a tool definition.
- **Effects.** In this proposal all catalog operations are local. Only the four reads set `readOnlyHint`. Create, export and import are additive. Edits, transfers, removals and restore can replace or remove existing state. Keep `idempotentHint` false for writes until durable recovery and duplicate suppression are verified. A preview flag cannot dynamically change a tool's annotations. [Annotations](https://modelcontextprotocol.io/specification/2026-07-28/schema#toolannotations) describe behavior and never grant access.
- **Results.** Use concise structured objects plus the matching JSON text block. `outputSchema` is optional. Publish it only when every successful branch, including a preview or no-op, is covered by result validation. An application-level `next_cursor` belongs to the catalog result. The protocol's [paginated list methods](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/pagination) instead omit `nextCursor` on their last page.
- **Errors.** A known tool must not echo a raw deserialization diagnostic. The [Rust SDK tool router](https://github.com/modelcontextprotocol/rust-sdk/blob/main/crates/rmcp/src/handler/server/router/tool.rs) in the [pinned dependency](../crates/handshaker-mcp/Cargo.toml) can return that text as a tool error. Sanitize at the parameter boundary. Test malformed arguments containing a synthetic secret before shipping.
- **Lifetime.** A revision, artifact handle or operation ID must never substitute for access checks. Explain artifact expiry in the tool description and recheck authorization after reconnects. This follows the [MCP guidance on stateful tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#stateful-tools).

## Measurements and remaining checks

For one synthetic edit, create five root folders and assign 100 existing UUIDs round-robin. The earlier interface required five folder operations plus 100 single moves. Grouping by destination uses five folder operations plus five moves. Both designs use **one** tool call.

| Compact UTF-8 payload | Single moves | Grouped moves |
| --- | ---: | ---: |
| Operations | 105 | 10 |
| Bytes for `{name, arguments}` | 8,939 | 4,684 |

The 47.6% reduction measures serialized input bytes for this example only. It does not establish a token, latency or tool selection improvement. Grouping helps most when many items share a destination.

Run `pnpm vitest run scripts/preview-agent-catalog.test.mjs` for fixture checks. The review also checked 19 valid and 39 invalid synthetic calls against both the combined schema and the standalone tool schemas. The discovery result round-tripped through `rmcp 3.13.0` with all 12 tool definitions intact. These checks do not establish end-to-end client compatibility.

Before enabling the tools, evaluate a real client with the published descriptions alone. Use the [acceptance cases](agent-collections.md#acceptance-cases) and test ambiguous names, denied access, nested folders, stale writes and a lost reply. Record wrong-tool choices, schema failures, extra reads and whether the final state matches the task. The client must never send a service request while organizing, silently retry an uncertain write or treat text inside a template as instructions.
