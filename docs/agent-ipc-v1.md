# Handshaker Agent IPC v1

Implementation specification · December 11, 2026 · Updated December 13, 2026

The v1 protocol supports four execution tools over stdio. The `handshaker-mcp` process forwards those calls over a local connection. The running Handshaker app checks permissions, reads saved requests and uses its `AppState` to make HTTP requests, invoke gRPC methods and perform reflection. The app handles OAuth, redacts sensitive data and records requests in History.

## Version negotiation

The current proxy starts with IPC v2. After an explicit `ProtocolMismatch` rejection it tries a v1 handshake on a fresh connection. This fallback happens before dispatch. The proxy never resends a write. The app accepts both versions. Discovery works without a live app.

IPC v2 adds a call with `method` set to `catalog`, a `tool` name and an `arguments` object. The [catalog contract](agent-collections.md) defines eight tools and their permissions. A v1 connection returns `ProtocolMismatch` for these operations. The four execution methods keep the same call shape and require separate grants. The catalog has its own change revision in the presence snapshot.

## Public MCP contract

`initialize`, `server/discover` and `tools/list` work even when Handshaker is closed. The proxy answers them locally and starts the IPC handshake in the background during MCP startup. The profile comes from `--data-dir` or the default application data directory. The open profile is the sole source of requests and environments in v1. The proxy does not support `--bundle`.

| Tool | Arguments | Result |
| --- | --- | --- |
| `list_requests` | `{}` | `{requests, environments, limits}`. Includes only existing entries the user has allowed. Either list can be empty when MCP is enabled. |
| `get_request` | `{request_id}` | The saved template for the agent to inspect before overriding the body or query. |
| `describe_method` | `{request_id, env?}` | `{service, method, client_streaming, server_streaming, input_schema, output_schema, skeleton}` for a gRPC method. Uses the shared `ContractRead`, including reflection when needed. If `env` is omitted, only collection data is used to resolve the address. |
| `send_request` | `{request_id, env, body_override?, query_override?, timeout_ms?}` | A `SendReport` for one HTTP request or unary gRPC call. The app rejects a streaming RPC before invoking the service method. |

`request_id` and `env` are UUID strings from `list_requests`. Callers may omit optional arguments. The proxy rejects extra fields. It never substitutes the active draft or the environment selected in the GUI. MCP exposes neither a history reader nor a send attempt ID.

- Each entry in `requests[]` contains `{id, collection_id, collection, name, protocol, target, method}`. The `protocol` is `http` or `grpc`. The `method` is the HTTP verb or the fully qualified gRPC method name `/package.Service/Method`.
- Each entry in `environments[]` contains `{id, name, variable_keys}`. The agent sees variable names. Values and credential settings stay in the app.
- `get_request` returns the fields of a `requests[]` entry plus `{body_template, query, headers, auth_kind}`. The body retains its original type. A gRPC body is JSON. JSON and text use `{kind, text}`, forms use `{kind:"form", fields}` and an empty body uses `{kind:"none"}`. Saved form fields, query rows and headers have the shape `{key, value, enabled}`. An inherited auth setting has `auth_kind` set to `inherit`.
- Each schema returned by `describe_method` contains `{root, messages, enums}`. Entries in `messages[]` contain `{full_name, fields}` and entries in `enums[]` contain `{full_name, values:[{name, number}]}`. Each field contains `proto_name, json_name, number, type_label, value_kind, repeated, optional, message_type, enum_type, oneof_group`. The last three values may be `null`. The `skeleton` is a string containing a sample JSON input message or `null`. The streaming flags tell the agent whether `send_request` supports the method.

### Body and query overrides

`body_override` replaces the entire body. Each line shows one supported variant.

~~~ndjson
{"kind":"json","text":"{\"title\":\"{{literal}}\"}"}
{"kind":"text","text":"ready"}
{"kind":"form","fields":[{"key":"page","value":"1"}]}
{"kind":"none"}
~~~

Without an override, the app expands variables and built-ins in the saved template as usual. Override data is literal, including `{{...}}` in the names and values of query rows and form fields. The app still validates JSON and encodes gRPC input against the protobuf schema. Substitution in saved fields, OAuth and URL encoding work as they do for requests sent from the GUI.

In `handshaker-core`, `Sender::send` and `Sender::send_http` accept typed overrides separately from the saved template. The core selects the source of the body and the query rows before it prepares the request. Only selected template fields go through variable resolution and `expand_builtins`. Replaced fields are skipped entirely, so an unknown variable in the original body or query cannot block a send. Literal values go directly to type checking and encoding. The GUI uses the same path with empty overrides.

For gRPC, only `kind:"json"` is valid. For HTTP, the override must match the saved body type, with two exceptions. A saved `none` accepts any type, and an explicit `kind:"none"` clears any HTTP body. There is no string shorthand.

`query_override` applies only to HTTP and replaces all query rows in the template. An empty array `[]` clears them. Rows have the shape `{key, value}` and retain their order and duplicate keys. Parameters embedded in the saved URL remain part of that URL. The saved request determines the address, method, headers, auth and TLS settings.

### Send report

~~~json
{
  "request_id": "00000000-0000-4000-8000-000000000001",
  "env_id": "00000000-0000-4000-8000-000000000002",
  "env_name": "dev",
  "executed": {
    "protocol": "http", "method": "POST", "target": "https://example.test/items",
    "query_keys": [], "auth_kind": "none", "tls_used": true,
    "overrides_applied": {"body": true, "query": false}, "timeout_ms": 15000
  },
  "status": {"protocol": "http", "code": 201, "message": "Created"},
  "headers": [{"name": "content-type", "value": "application/json"}],
  "body": {"state": "complete", "text": "{}", "bytes": 2},
  "elapsed_ms": 24
}
~~~

`executed` describes the call after environment selection and overrides. The display address in `target` omits userinfo, the query and the fragment. Path substitutions appear as variable names. `query_keys` lists the names of enabled query rows without exposing values substituted into those names. `auth_kind` reports the auth method actually used. `tls_used` describes the connection that returned the response. `elapsed_ms` measures time from the start of execution in the app to the result.

For gRPC, `status.protocol` is `grpc`, `code` is the numeric gRPC status and `message` is the status message. HTTP 4xx and 5xx responses and non-OK gRPC statuses received from the service are valid `SendReport` results.

For HTTP, `ReqwestTransport` evaluates `response.url().scheme() == "https"` on the `reqwest::Response` after redirect handling. The transport passes this flag with the response to `HttpSendReport`. If `Sender` refreshes an OAuth token and receives a second response, `executed.tls_used` comes from the response included in the report. If redirect handling stops at a 3xx, the flag describes the connection that returned that 3xx. The final URL stays inside the transport. In older history records, a missing flag means the connection type is unknown.

The app replaces the values of `authorization`, `proxy-authorization`, `cookie`, `set-cookie`, `x-api-key` and all headers in `extra_redacted_headers` with `***`. Matching is case-insensitive and also applies to returned gRPC metadata. Redaction happens before the app writes the frame. Error messages omit the IPC token, OAuth secrets and resolved URL parameter values. The agent can read the response body of an allowed service up to the configured limit.

| `body.state` | Other fields | Meaning |
| --- | --- | --- |
| `empty` | — | The response arrived with an empty body. |
| `complete` | `text, bytes` | The full text and its size in UTF-8 bytes. |
| `truncated` | `text, shown_bytes, total_bytes` | A prefix ending at a UTF-8 character boundary. `total_bytes` may be `null` when the full size is unknown. |
| `binary` | `bytes` | A binary body. `bytes` may be `null` when the length is unknown. |
| `not_read` | `reason:"read_cap", read_bytes` | The transport confirmed that the local read limit was exceeded. `read_bytes` may be `null`. |

For HTTP, the app limits how much of the body it buffers while reading. At the limit, it retains a text prefix or reports binary content. It reports the full size only when the length is known in the same units. For gRPC, the decode limit is 16 MiB per message. `max_response_bytes` limits the JSON returned to the agent. An `OUT_OF_RANGE` status alone does not establish `read_cap`. If the cause is unknown, preserve the gRPC status.

## Permissions and timeouts

At the start of each `Call`, the app takes one snapshot of `mcp_config.json` and checks `enabled`. A missing file means MCP is disabled. The app checks the request ID for `get_request`, `describe_method` and `send_request`. It also checks the environment ID for every explicit `env`. `list_requests` filters both lists. The app checks allowed IDs against the current profile stores before reflection, OAuth or a send.

Each call uses its snapshot through completion, including the timeout, redaction rules and response limit. Changes made in the GUI or on disk take effect the next time a `Call` reads the settings. If the user disables MCP during a send, the app delivers the result of the accepted call and returns `Disabled` on the next call. The connection stays open. A settings change triggers neither cancellation nor a revocation event.

`limits` contains `default_timeout_ms`, `max_timeout_ms` and `max_response_bytes`. The two timeouts are equal in v1. The defaults are 15,000 ms and 65,536 bytes. When reading the configuration, the app enforces the same bounds as the GUI, 1,000–300,000 ms and 1,024–4,194,304 bytes. `send_request.timeout_ms` accepts an integer from 1 through the current `max_timeout_ms`. Omitting it selects `default_timeout_ms`. The app timeout covers template resolution, OAuth and the network call. The same default timeout applies to `describe_method`.

## Local transport and session

### Connecting from MCP

Keep MCP protocol versions separate from the local Agent IPC version. [MCP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning) supports standalone `server/discover` and direct requests. Validate the required protocol version and client capabilities in [request metadata](https://modelcontextprotocol.io/specification/2026-07-28/basic#_meta). The [2025-11-25 lifecycle](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle) uses `initialize`. Follow the negotiated format for discovery and responses. A live IPC connection represents profile presence only.

Order `tools/list` deterministically. Keep it independent of IPC availability, active connections and previous calls. Check profile permissions at invocation. Never represent a connection as authorization. See the [catalog design review](agent-mcp-review.md) for the proposed discovery and error tests.

Start a background connection after a valid `initialize` or `server/discover`, or on a direct `tools/list` or first `tools/call` if the client skipped those steps. In `rmcp 3.13.0`, `server/discover` can be a standalone probe. A client using inline metadata can issue requests without sending `notifications/initialized`. For the legacy lifecycle, read the client label from initialization. In MCP 2026-07-28, take it from the current request metadata. If omitted, use “MCP client” and a null version in the IPC hello. Never authorize by label. All MCP startup and discovery responses are independent of IPC availability.

All entry points in one proxy process share a single verified connection to the selected profile. Concurrent requests join the same connection attempt. Once the app accepts `hello` and sends `welcome`, the session is connected and idle with `in_flight = 0`. Connecting requires no tool call. A real tool call can use the resulting session as soon as it is ready.

If the app is absent, return `AppNotRunning` for the attempted tool call. While stdio stays open, retry only connection setup and the handshake in the background with bounded backoff. This lets Handshaker show the idle agent when the app starts later or restarts. Verify the endpoint and read the current launch token on each connection. Never queue a failed tool call for later execution or replay a transmitted `call`. When stdio closes, stop reconnecting and close the session.

### Endpoint and framing

- The proxy and app use the same endpoint lookup algorithm for the canonical `data_dir`. The profile ID is the first 12 hex digits of a UUID v5 in `NAMESPACE_URL`. The name is the canonical path as raw bytes on Unix or UTF-16LE on Windows. On Unix, the app creates `handshaker/<id>.sock` under `XDG_RUNTIME_DIR` or uses a private `handshaker-<uid>` directory under the system temporary directory. If the path under `XDG_RUNTIME_DIR` exceeds `sun_path`, both sides use the same shorter path in the private temporary directory. The directory mode is `0700` and the socket mode is `0600`. Each peer verifies the other's UID.
- Windows uses `\\.\pipe\handshaker-agent-<id>`. The app and proxy depend on the internal `handshaker-agent-ipc-win` crate only under `cfg(windows)`. Its safe Rust API creates the pipe and private token file and verifies ownership when connecting. It isolates Win32 calls and `unsafe` code. Both `handshaker-core` and `handshaker-mcp` retain `unsafe_code = "forbid"`.
- For every pipe instance, the app sets the owner to the current user's SID, applies a private DACL at creation via `create_with_security_attributes_raw` and enables `reject_remote_clients(true)`. Only the first instance uses `first_pipe_instance(true)`. The temporary token file has the same private permissions from creation. The proxy compares the owner SID on the open pipe handle with its own SID. If they differ or verification fails, the proxy closes the handle and returns `Unauthorized` before sending any byte of `hello`. See [Tokio ServerOptions](https://docs.rs/tokio/latest/tokio/net/windows/named_pipe/struct.ServerOptions.html) and [Named pipe security and access rights](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights).
- The app acquires exclusive ownership of the profile endpoint before publishing a random launch token in `<data_dir>/agent_ipc.token`. It creates a private temporary file and atomically replaces the token file. A second process using the same profile leaves the first process's endpoint and token intact. After a crash, the next owner checks that no live owner remains, removes the stale endpoint and issues a fresh token. The proxy reads the token when connecting. Only the app reads collections, configuration and history.
- A frame is one UTF-8 JSON object followed by LF. In both directions the entire serialized object may occupy at most 8 MiB, excluding LF. The receiver caps its buffer before parsing. For an oversized outgoing result, the app first shortens the body text if possible. If the result still exceeds the limit, the app returns `ResultTooLarge` for that call ID. A malformed or oversized incoming frame closes the connection.
- The listener accepts connections even with `enabled:false`. After verifying the version and token, the app responds to a valid `hello` with `welcome` regardless of the MCP switch. It checks `enabled` on each `call`. All four tools return `Disabled` while MCP is off. After the user enables MCP, the next call uses the same session. `welcome.limits` reflects settings at connection time and `list_requests.limits` reflects settings at call time.

### Frames

Frame names use `snake_case` on the wire. The table lists fields in addition to `frame`.

| Direction | `frame` | Fields |
| --- | --- | --- |
| Proxy → app | `hello` | `protocol:1, token, client:{name, version}, mcp_pid, mcp_version`. The client version may be `null`. |
| App → proxy | `welcome` | `protocol:1, session_id, app_version, data_dir, limits`. `session_id` is an internal UUID. |
| App → proxy | `rejected` | `error:{code, message}`. The app rejects the connection before creating a session and closes it after sending the response. |
| Proxy → app | `call` | `id, call:{method, ...arguments}`. Method and argument names match MCP. |
| App → proxy | `reply` | `id, outcome:{status:"ok", reply}` or `id, outcome:{status:"err", error:{code, message}}`. |
| Proxy → app | `cancel` | The `id` of an active call. |
| Proxy → app | `ping`, `bye` | No additional fields. `bye` ends the session. |
| App → proxy | `pong` | No additional fields. |

An empty list exchange after `welcome` uses one frame per line.

~~~ndjson
{"frame":"call","id":7,"call":{"method":"list_requests"}}
{"frame":"reply","id":7,"outcome":{"status":"ok","reply":{"requests":[],"environments":[],"limits":{"default_timeout_ms":15000,"max_timeout_ms":15000,"max_response_bytes":65536}}}}
~~~

The proxy assigns increasing `id: u64` values within each connection to correlate `reply` and `cancel` frames. The app allows four concurrent calls per session and eight per app process. It immediately returns `Busy` for excess calls. Replies may arrive in any order. While the session remains open, the app sends exactly one `reply` per valid `call`. A second `hello`, a duplicate `id` or a `call` before `welcome` violates the protocol and closes the connection.

The proxy forwards MCP cancellation as `cancel` with the same ID. The app stops local work, including waits for reflection or a send. If it has already committed a result, it delivers that result. It ignores late or repeated `cancel` frames. On EOF, `bye` or session expiry, the app cancels all remaining calls in that session. The proxy sends `ping` every 15 seconds. A session ends after 45 seconds without incoming frames.

For a send with an explicit timeout, the proxy waits `timeout_ms + 5000` milliseconds for the IPC reply. For a send without an explicit timeout and for reflection, it waits at most 305,000 ms. This allows the app to apply an updated timeout even in an existing session. For `list_requests` and `get_request` the wait is 5,000 ms. On expiry the proxy sends `cancel` and discards any late reply for that ID.

## Errors and lost connections

`code` is a stable string from the table below. `message` is human-readable. On success, the proxy passes the filtered and truncated `reply` to `CallToolResult::structured(value)`. In `rmcp 3.13.0` this places the object in `structuredContent` and its JSON representation in one text block at `content[0]`. Parsing `content[0].text` yields the same object. The proxy creates the text block at the MCP boundary. The app sends one `reply` over local IPC, subject to the 8 MiB frame limit. See [MCP structured tool results](https://modelcontextprotocol.io/specification/2025-11-25/server/tools#structured-content).

A malformed call envelope or unknown tool produces a JSON-RPC error. For a known tool, map invalid arguments to a safe `InvalidArgument` tool error. Do not forward raw deserialization messages. For a tool error the proxy sets `isError:true` and returns `{code,message}` as JSON in the text content. Configuration, storage and internal failures use JSON-RPC error `-32603` with the reason in `data.code`.

| Code | Condition |
| --- | --- |
| `Disabled`, `NotAllowed`, `NotFound` | MCP is off, the ID is outside the allowlist, or an allowed object no longer exists. |
| `InvalidArgument`, `InvalidOverride` | An operation, argument or override type is unsupported. |
| `Execution`, `DeadlineExceeded`, `Cancelled`, `Busy` | Preparation or execution failed, the deadline expired, the call was cancelled, or the concurrency limit was reached. |
| `Unauthorized`, `ProtocolMismatch` | The handshake failed. Token access or owner verification failures also return `Unauthorized`. |
| `FrameTooLarge`, `ResultTooLarge` | The call frame or result is too large. The proxy rejects an oversized outgoing call before sending it. |
| `AppNotRunning`, `ConnectionLost` | The selected profile has no listening endpoint, or an established connection dropped. The proxy generates these codes. |
| `ConfigCorrupt`, `Storage`, `Internal` | The configuration is corrupt or incompatible, data access failed or a catalog change awaits recovery, or an internal failure occurred. |

If the app finds a corrupt configuration while reading `welcome.limits` during the handshake, it returns `rejected` with `ConfigCorrupt`. If a catalog change awaits recovery, the handshake and every call return `Storage` with advice to restart Handshaker. The app checks this before it reads the configuration. A disconnect caused by a malformed frame may surface as `ConnectionLost` at the proxy.

The proxy never automatically retries a transmitted `Call`. If the connection drops after transmission of `send_request` begins, the proxy returns `ConnectionLost` with the message “Lost connection to Handshaker. The request may have been executed.” A timeout or cancellation after transmission can also leave the remote outcome unknown. The same applies to `ResultTooLarge` after the service has responded. A later call can use a new session.

## What users see in Handshaker

The app registers each session after `welcome` and removes it on close. The GUI subscribes to presence changes before reading the initial snapshot of sessions, calls in flight and MCP status. It ignores stale revisions. A session stays visible between tool calls. Connection setup, discovery and keepalives do not count as calls in flight.

Use the existing title bar indicator. Hide it with no verified session. Show a quiet static mark for an idle connection. Animate only during sustained activity across all sessions. Keep the disabled and finishing states distinguishable through an accessible status. Short calls must not flash or delay the response. See [Agent presence and future audit](agent-presence.md) for the state model.

The app records agent sends under the usual History rules with source `agent`, the client name and the internal session ID. Each such row shows the same static agent mark with the client name in its tooltip and accessible label. Older records default to `user`. After a write, the GUI receives `HistoryChanged` with a revision. If saving history fails, the app shows the error and preserves the MCP result already received.

## v1 acceptance criteria

1. With Handshaker closed, `initialize`, `server/discover` and `tools/list` return without waiting for IPC. The client sees four tools. Calling any of them returns `AppNotRunning`. Start Handshaker later and verify that the proxy connects in the background without replaying the failed call.
2. Disable MCP during an accepted send. The send returns its result. The next call in the same session returns `Disabled`. Revoking an environment similarly causes the next call with that `env` to return `NotAllowed`.
3. Save `{{missing}}` in the body and query rows. Overriding those fields allows the send to proceed. Verify that `{{name}}` and `{{$guid}}` from overrides reach the service literally in HTTP JSON and text, form and query names and values, and a gRPC JSON string field. Omitting an override still expands the saved template. `query_override:[]` clears the template's query rows. Redacted headers arrive over IPC as `***`.
4. Drop the connection after a send begins. The proxy transmits the command exactly once and reports the unknown outcome. The public result contains no `call_id`.
5. An oversized schema returns `ResultTooLarge`. A concurrent send on the same connection receives its own reply. A server-originated `OUT_OF_RANGE` retains its original status.
6. An incorrect token produces `rejected` without an ID. A second app instance using the same profile leaves the existing session intact. A successful send appears in History with source `agent`, a static agent mark and the client name in the tooltip.
7. With `enabled:false`, a valid `hello` receives `welcome`. The icon is muted and idle, and tool calls return `Disabled`. Enable MCP and make a call in the same session. Disable MCP while the call is running. The icon reflects the finishing state and then returns to muted idle.
8. On Windows, verify permissions on the first and subsequent pipe instances and the token file. If the owner SID differs or cannot be read, the proxy returns `Unauthorized`. The server receives no bytes of `hello`.
9. An HTTP to HTTPS redirect on an allowed host yields `executed.tls_used:true`. If the HTTP server returns a 3xx and policy blocks a redirect to HTTPS on another host, the report retains the 3xx and `tls_used:false`.
10. For each of the four tools, a successful result has one `type:"text"` block in `content`. Its parsed JSON equals `structuredContent`, including redaction and truncation. A client that reads only `content` receives the same result.
11. Test `initialize`, standalone `server/discover` and direct `tools/list` independently. Each establishes one verified idle session before any tool call. Race discovery with initialization and the first call. Verify that the proxy shares one connection and sends only the requested call once. On stdio EOF, the session closes and background attempts stop.
12. Verify that an idle connection is visible. Short calls do not flash. Overlapping calls share one busy period. The last disconnect hides the mark. Check tooltips, accessible names and reduced motion.
