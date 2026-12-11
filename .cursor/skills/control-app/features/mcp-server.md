# MCP server

`handshaker-mcp` is a stdio process an agent speaks to with newline-delimited
JSON-RPC. It reads a Handshaker data directory and calls the same `Sender` the
desktop app uses. The end state that proves this works: `tools/list` returns
the five tools below, an allowlisted HTTP `send_request` hits a local echo
with `body_override` and `query_override`, sensitive headers come back as
`***`, the body is cut to `max_response_bytes`, environment values never
appear, and editing `mcp_config.json` changes the next call without restarting
the process.

The reproducible drive is `scripts/drive-mcp.py`. It does not open the Tauri
window.

## Sub-features

- CLI: `handshaker-mcp [--data-dir <path>] [--bundle <path>]`. `--data-dir` defaults to the platform app data directory for `dev.handshaker.app` (`$XDG_DATA_HOME` or `~/.local/share` on Linux, then `dev.handshaker.app`). `--bundle` reads collections and environments from a `handshaker-export` file. `mcp_config.json` and `history/` still come from `--data-dir`. `-h` prints help and exits 0. An unknown flag exits 2.
- Config file `mcp_config.json` is an envelope `{ "schema_version": 1, "data": { ... } }`. Missing file means the defaults: `enabled` false, both allowlists empty, `default_timeout_ms` 15000, `max_response_bytes` 65536, `extra_redacted_headers` empty. The server never creates or rewrites this file.
- Allowlists are `allowed_request_ids` (saved request UUIDs) and `allowed_env_ids`. An environment id is the UUID v5 of its name under the UUID v5 of `https://handshaker.app/mcp-env` in the URL namespace. A rename is a new id. The comparison is case-sensitive (`prod` and `Prod` differ).
- Every tool call re-reads the config, collections, environments, and history. A disabled config refuses every tool with `isError: true` and text `Handshaker MCP is disabled. Enable MCP in Handshaker (Settings -> MCP -> Enable MCP). Execution is refused.`
- `initialize` and `server/discover` both report `serverInfo` `name` `handshaker-mcp`, `title` `Handshaker MCP`, `version` from the crate, `instructions` (call `list_requests` first; `env` and `request_id` are UUIDs; describe a gRPC method before sending; `body_override` replaces the body; a non-OK gRPC status is not `isError`; a refusal is not retried), and a tools capability.
- Five tools, each with an object `outputSchema` and a `title`:
  - `list_requests` — title `List allowed requests`. `readOnlyHint` and `openWorldHint` false. No arguments. Returns allowlisted requests (`id`, `collection_id`, `collection`, `name`, `protocol`, `target`, `method`) and allowlisted environments (`id`, `name`, `variable_keys`). Values are not included.
  - `get_request` — title `Get request`. `readOnlyHint` and `openWorldHint` false. Argument `request_id`, described as `UUID from list_requests`. Returns the saved template. Header values whose names are sensitive are `***`. Query values are not redacted.
  - `describe_method` — title `Describe gRPC method`. `readOnlyHint` and `openWorldHint` true. Arguments `request_id` (same UUID description) and optional `env` (allowlisted environment id, used only to resolve `{{var}}` in the address). gRPC only. Returns `service`, `method`, `client_streaming`, `server_streaming`, `input_schema`, `output_schema`, and `skeleton`.
  - `send_request` — title `Send request`. `destructiveHint` and `openWorldHint` true. Arguments `request_id` (same UUID description), `env`, optional `body_override`, optional HTTP `query_override` (`[{ "key", "value" }]`), optional `timeout_ms`. Auth, headers, target, and method come from the saved template. There is no argument for those. `notifications/cancelled` drops the in-flight call instead of waiting out `timeout_ms`.
  - `get_history` — title `Get call history`. `readOnlyHint` and `openWorldHint` false. Optional `limit` (1 through 50, omitted means 50). Records whose saved request is allowlisted, newest first. Other records are omitted.
- Handler refusals and execution failures are tool results with `isError: true`, not JSON-RPC errors. The text is:
  - request or environment not on the allowlist: `request <uuid> is not allowed` or `environment <uuid> is not allowed`
  - HTTP `describe_method`: `describe_method only applies to a gRPC request`
  - `query_override` on a gRPC request: `query_override applies to HTTP requests only`
  - `timeout_ms` of 0: `timeout_ms must be at least 1`
  - `timeout_ms` above `default_timeout_ms`: `timeout_ms <n> exceeds the configured limit of <cap> ms`
  - a `request_id` that is not a UUID: `request_id is not a UUID`
  - an unresolved `{{var}}`, an encode failure, a bad URL, a connection failure, or a deadline: the core error text, including `deadline exceeded after <n> ms`
- A corrupt `mcp_config.json` (or another storage fault while loading the data directory) is a JSON-RPC error, code `-32603`. An unknown tool name is a JSON-RPC error, code `-32602`, text `tool not found`.
- A field the tool does not declare (`target`, `method`, `headers`, `auth`) is rejected by `deny_unknown_fields` before the handler runs. That comes back as a tool result with `isError: true` and text beginning `failed to deserialize parameters: unknown field`, not as a JSON-RPC error. The echo is not contacted.
- Builtin sensitive header names, compared ASCII-case-insensitively: `authorization`, `cookie`, `set-cookie`, `x-api-key`, `proxy-authorization`. `extra_redacted_headers` adds more names. The replacement value is `***`. The header name stays.
- Response bodies longer than `max_response_bytes` come back with `truncated: true`, `total_bytes` set to the full size, and `body` cut on a UTF-8 boundary. `get_request` templates are not truncated.
- `send_request` does not append history. `get_history` reads `history/*.json` that are already on disk (`index.json` is skipped). A record with no saved-request origin is omitted.
- The process does not write collections, environments, history, contracts, or `mcp_config.json`. Reflection uses an in-memory contract cache seeded from `contracts/` when that directory already exists.
- A non-OK gRPC status is a `SendReport` (`protocol` `grpc`, `status_code`, `body`), not a transport error. HTTP status, including 4xx and 5xx, is the same shape with `protocol` `http` and `tls_used` null. gRPC `tls_used` is a boolean.
- `describe_method` against a closed port returns `isError: true` (`transport error: ...`, or `deadline exceeded` when the configured timeout wins) and the process keeps serving.

## How to drive it

From the repo root:

```sh
.cursor/skills/control-app/scripts/drive-mcp.py doctor
.cursor/skills/control-app/scripts/drive-mcp.py drive
```

`doctor` uses an empty `--data-dir`. `drive` writes a fixture under the run
directory, starts a local HTTP echo, and starts
`target/debug/examples/echo_server` (the `handshaker-core` example, plaintext
reflection for `test.Echo`). The client speaks protocol `2025-11-25`:
`initialize`, then `notifications/initialized`, then `tools/list` and
`tools/call`.

What `drive` checks, in order, on one process so live reload is visible:

1. `initialize` reports `serverInfo`, `instructions`, and the tools capability. `tools/list` names, titles, annotations (`openWorldHint` false on the three local reads, true on `describe_method` and `send_request`), and the `send_request` argument schema. `request_id` is described as `UUID from list_requests`.
2. With `enabled: false`, all five tools return the disabled text as `isError: true`.
3. After the file is set `enabled: true`, `list_requests` shows `Closed port`, `Grpc echo`, and `Http echo`, and only the `prod` environment with `variable_keys: ["token"]`.
4. `get_request` on the HTTP row returns body `{"n":1}`, `auth_kind` `inherit`, `Authorization` `***`, and `x-trace` `keep-me`.
5. `send_request` with `body_override` `{"n":2}` and `query_override` page `2` is what the echo receives. The tool result is status 200, body `01234567` when `max_response_bytes` is 8, `truncated` true, `total_bytes` 15, and the sensitive response headers `***`. `x-trace` stays `from-server`.
6. A hidden request id, the `stage` environment id, `timeout_ms` 0, `timeout_ms` above the cap, `query_override` on the gRPC row, and a `request_id` that is not a UUID are `isError: true`. An unknown `target` field is `isError` text `failed to deserialize parameters`. None of these grow the echo log.
7. `get_history` returns the one allowlisted record, redacted and truncated. The hidden record and the record with no origin are absent.
8. `describe_method` on the HTTP row is refused. On `test.Echo/Send` it returns input root `test.Ping`, output root `test.Pong`, streaming flags false, and a skeleton containing `"id"`. The closed-port row errors and `list_requests` still answers.
9. Raising `max_response_bytes` in the file makes the same history body `0123456789HELLO` with `truncated` false. `send_request` on the gRPC row with `body_override` `{"id":"hi"}` returns status 0 and a body containing `echo: hi`.
10. Clearing `allowed_request_ids` empties `list_requests` and `get_history`. Setting `enabled` back to false refuses `list_requests` again with `isError: true`.
11. A second process with `--bundle` lists the bundled request `Bundled` and the bundled `prod` environment, not the decoy files in the data directory.
12. A third process calls `send_request` against a local HTTP server that accepts and never answers. `notifications/cancelled` closes that connection, and `list_requests` still answers.

Bytes under the data directory other than `mcp_config.json` are unchanged
after the first process exits. The bundle process changes nothing.

## Evidence

`drive` prints `evidence: /tmp/handshaker-verify/mcp-drive-<stamp>-<pid>/evidence`.

- `result.json` — passed and failed check names
- `tools.json`, `list_requests.json`, `get_request.json`, `send_request.json`, `get_history.json`, `describe_method.json`, `send_grpc.json`, `bundle-list.json`
- `http-echo.jsonl` — what the local echo received, including the `Authorization` header the tool result redacts
- `../logs/mcp.stderr` — server stderr (skipped corrupt files, not a failure by itself)
- `../logs/cargo.txt` — the `cargo build` log
- `../logs/mcp.jsonl` and `../logs/mcp-bundle.jsonl` — the JSON-RPC transcript

`doctor` writes its own run, `mcp-doctor-<stamp>-<pid>`, with `initialize.json`, `tools.json`, and `result.json`.

`cleanup` does not delete these directories.

## Gotchas

- Pass `--data-dir`. The default is the real desktop data directory, shared with the Tauri app.
- The harness symlink is `/tmp/handshaker-verify/mcp-current`. The window harness uses `/tmp/handshaker-verify/current`. Do not point one at the other.
- `cargo build -p handshaker-mcp --bin handshaker-mcp` needs Rust stable (the crate's `rust-version` is 1.88 because `rmcp` is edition 2024). The workspace `rust-toolchain.toml` channel is `stable`. `handshaker-core` and `src-tauri` stay on 1.80.
- `describe_method` for a live schema needs the echo example: `cargo build -p handshaker-core --example echo_server`, then `target/debug/examples/echo_server --port <port>`. Address `127.0.0.1:<port>`, TLS off, service `test.Echo`, method `Send`.
- Environment values and collection variables are not tool results. A value shows up on the wire only when a saved template names it with `{{var}}` and the header that carries it is not sensitive. The drive keeps `token` unused by the templates so the value can only leak through a tool result.
- `send_request` reads the whole response and truncates in the report. It does not ask the transport to drop the tail.
- Annotations are hints. The allowlist check in the server runs before `Sender`.
