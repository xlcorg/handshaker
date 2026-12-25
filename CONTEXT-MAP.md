# Context Map

Handshaker has three contexts in one Cargo and pnpm workspace. See
`docs/agents/domain.md` for the documentation conventions.

## Contexts

- [gRPC Core](./crates/handshaker-core/CONTEXT.md) handles reflection, invocation,
  collections, environments, auth, and variable resolution across platforms.
- [IPC](./src-tauri/CONTEXT.md) covers Tauri commands, Specta bindings, and app state.
- [Frontend](./src/CONTEXT.md) covers the React 18 UI and the `src/ipc/client.ts` facade.

## Relationships

- **Core → IPC** — Commands in `src-tauri` wrap core modules. Core has no Specta
  dependency. The `*Ipc` types in `src-tauri/src/ipc/` mirror core types on the wire.
- **IPC → Frontend** — tauri-specta generates `src/ipc/bindings.ts`. The frontend
  uses these bindings only through the `src/ipc/client.ts` facade.
