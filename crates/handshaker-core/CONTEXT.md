# gRPC Core

Handshaker's platform-independent core handles method contracts (reflection),
invocation, collections, environments, auth, and `{{var}}` template resolution.
It has no dependencies on Tauri, Specta, or the UI.

## Language

### Request resolution

**Resolve pipeline**

Core turns a saved request or draft, a collection, and the active environment
into an effective request. Every caller uses this single implementation.

_Avoid_ “frontend resolution” and “sendStep resolution”. The duplicate TypeScript
implementation has been removed.

**Effective request**

The fully resolved request, ready to send. The resolve pipeline produces the
target (address and TLS), body, metadata, and materialized auth header.

_Avoid_ “resolved request” and InvokeRequest, the former wire type.

**Resolve failure**

A typed failure that lists all unresolved variables in order of first
occurrence, with duplicates removed. If resolution encounters a cycle, the
failure also includes the cycle path.

_Avoid_ UnresolvedVariable, the single error returned by the old strict resolver.

**Dynamic var (builtin)**

Send generates a value for each occurrence of a variable such as `{{$guid}}`.
The resolve pipeline leaves the literal in place until builtin expansion
and excludes it from unresolved variables. A user variable with the same
name takes precedence.

Expansion applies only to user templates in the body and metadata values.
The materialized auth header already contains its final value and bypasses
expansion.

_Avoid_ classifying a dynamic var as an unresolved variable.

### Collections

**Collection link**

A named external URL for a service resource such as Grafana, logs, or
documentation. Only collections own links. Folders and requests have none.
The user sets the display order when editing links, independently of the order
in which they were created.

The app stores the URL exactly as entered. It resolves the `{{var}}` template
against the active environment and opens the **effective URL**, adding
`https://` if the result lacks a `scheme://` prefix. If a variable is unresolved,
the UI marks the link, shows the missing key, and blocks navigation. A link
with an empty URL appears only in the editor, where the UI flags it.

_Avoid_ “service explorer”, the feature's working name, and “service link”,
which suggests ownership by a gRPC service discovered through reflection.

### Auth

**Auth pick**

A pure, synchronous choice of auth configuration. Core checks the request,
then the collection, and takes the first active configuration other than
`None`. An environment restriction excludes a configuration whose list omits
the active environment. Core owns this rule and the UI queries it through IPC.

_Avoid_ pickEffectiveAuth, the removed TypeScript implementation.

**Auth materialization**

The asynchronous step that turns the chosen configuration into a header.
EnvVar reads an OS environment variable. OAuth2 resolves `{{var}}` templates
in the configuration fields and obtains a token from the token source.

_Avoid_ resolve_auth, the old name that combined auth pick and materialization.

**Token source**

The interface for obtaining an OAuth2 token from a resolved configuration.
The production provider caches tokens. A test fake lets resolution tests
exercise OAuth2 without network access.

_Avoid_ “token provider” for this interface. That term names the production
adapter.

### Sending

**Send**

The single entry point that takes a saved request or draft, a collection,
and an environment, executes the call, and returns a send report. Send runs
the resolve pipeline, expands builtins, injects the materialized auth header,
activates the target through the contract cache, and invokes the method.

If an OAuth2 call returns UNAUTHENTICATED, Send evicts the cached token,
fetches a fresh one, and retries the unary call once with the same body and
other metadata. If the retry also returns UNAUTHENTICATED, Send invalidates
the token again and returns that status. The caller handles cancellation
and timeouts.

_Avoid_ coordinating the send pipeline in an IPC command. Commands adapt Send
to the IPC layer.

### Invocation

**Call options**

A single extensible value carries per-call settings such as the timeout and
message size limit from the UI to the transport. The cancellation key
(request ID) has its own lifecycle and travels separately.

_Avoid_ passing each option as a separate positional argument.

**Method kind**

The loaded contract determines the method kind from the descriptor flags
`client_streaming` and `server_streaming`. The four kinds are `unary`, `server`,
`client`, and `bidi`. They correspond to unary, server streaming, client
streaming, and bidirectional streaming RPCs on grpc.io.

An executed call records the kind it used. A saved request omits it.
Core rejects a unary or streaming invocation whose selected kind disagrees
with the method before transmitting anything.

_Avoid_ “method type”, “RPC type”, and “call type”, which can be confused with
message types. Also avoid “streaming flag” and “stream kind”, which fail to
cover all four kinds.

**Stream call**

One invocation of a streaming method (server, client, or bidi), from Send
until stream end or cancellation. Inbound messages arrive one at a time.
The call stays open until the server ends it or the user cancels it.

_Avoid_ “streaming request”. A request is what the client sends. The call
covers the entire session.

**Inbound message / Outbound message**

An inbound message is one protobuf message the client receives from the server
during a stream call. An outbound message is one the client sends to the
server. These terms match protobuf (`stream <Message>`) and the Contract tab.

_Avoid_ “chunk” and “frame”. One message can span multiple HTTP/2 frames.

**Open**

The client action that starts a stream call. The client resolves the request,
applies auth, activates the target, and sends initial metadata. It has yet
to send an outbound message.

For client streaming and bidi, Open is a separate step followed by message
sends and a half-close. For unary and server streaming, Send combines Open,
one outbound message, and a half-close in one step.

_Avoid_ “Invoke” (Postman's term) and “connect”. Activation is only part of Open.

**Half-close**

The point when the client finishes sending outbound messages. The server can
continue responding. Unary and server streaming calls half-close immediately
after the single outbound message.

_Avoid_ “close the stream”, which implies cancellation.

**Stream end**

The server completes a stream call by returning the final gRPC status and
trailing metadata. Until then the client has only the initial metadata
(headers) and the inbound messages received so far.

_Avoid_ “last frame” and EOF.

**Cancel**

The client stops a stream call before stream end and keeps the inbound
messages it has received. This is a client-side terminal state with no
server status.

_Avoid_ “close the stream” and “CANCELLED status”. CANCELLED is a status
code returned by the server.

**Stream start**

The client receives initial metadata (headers) confirming that the server
accepted the stream call. This is the first call event and the deadline
boundary. For client streaming and bidi, it can arrive late, after half-close
or alongside the first inbound message. The client can send outbound
messages before stream start.

_Avoid_ “connected”, which describes activation, and “first message”, which
follows the headers.

**Stream store**

Core owns the raw encoded copies of all inbound and outbound messages for
one stream call. The store lives as long as at least one step refers to the
call, whether through a draft or a history snapshot. It supplies the full
message bodies, file assembly, and history. The UI retains only metadata and
previews.

_Avoid_ “buffer”, “cache”, and “message log”. The store has no size cap or
eviction policy.

**MCP config**

The `mcp_config.json` file sits alongside the other stores and uses the same
`Envelope`. It controls agent access. By default, `enabled` is false and both
the request and environment allowlists are empty. Environments on disk use
names as keys, so the allowlist stores a stable UUID v5 derived from each
name (`environment_id`) and leaves `environments.json` unchanged.
The MCP server has read-only access to the config.

_Avoid_ writing the config from the MCP process or accepting ad hoc targets
and methods.

**Assemble**

Concatenate the values of one bytes field across all inbound messages of a
stream call in arrival order. Assembly reads the stream store, skips messages
that lack the field, and becomes available only after stream end or cancellation.

_Avoid_ “download” (the data has already arrived), “export” (Save messages),
and “join chunks”.
