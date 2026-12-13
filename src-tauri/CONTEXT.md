# IPC

Handshaker's Tauri layer provides `#[tauri::command]` handlers, Specta bindings,
and the stores in `AppState`. It wraps core, which has no Specta dependency.
The `*Ipc` types in `src-tauri/src/ipc/` mirror core types on the wire.

## Language

**Send**

The single gRPC send command, `grpc_send`, accepts a raw draft and a send ctx.
It reads the collection and environment from the stores, runs **Send** in core
with cancellation and timeout handling, and converts the report and errors
to wire types. The frontend sends templates. Core resolves them.

_Avoid_ the former grpc_invoke_oneshot command, which took a pre-resolved request.
Keep the send pipeline in core.

**Send ctx**

The references `{collection_id?, env_name?}` identify the resolution context.
The command loads the collection and environment from its own stores, so the
frontend only needs to pass the references.

_Avoid_ variable overlays in Send. Editors use VarsResolveCtxIpc for overlays.

**Effective-auth query**

A small command that tells the UI which auth configuration applies to a draft
in a given context. The Auth tab and history snapshot can use the same auth pick
rule in core.

_Avoid_ duplicating the environment check in the frontend.

**Send report**

Send returns the invoke outcome and the facts the pipeline used. These include
`auth_used` (the chosen configuration in template form) and `tls_used`.
The history snapshot records these facts without querying `auth_effective` again.

_Avoid_ returning the materialized auth header. Secrets must stay out of IPC.
