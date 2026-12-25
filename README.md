<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-lockup-dark.svg" />
  <img src="assets/logo-lockup-light.svg" alt="Handshaker — desktop gRPC client" width="330" />
</picture>

*pull the handles — we'll handle the handshake*

![version](https://img.shields.io/badge/version-0.2.7-2563eb) ![platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-5f6671) ![license](https://img.shields.io/badge/license-MIT-2563eb)

Cross-platform desktop client (macOS + Windows) for exploring and invoking internal gRPC services. Built on Tauri 2 + Rust + React/Vite/TypeScript + Tailwind v4 + shadcn/ui.

## Status

Under active development. Active specs/tickets live in `.scratch/`; shipped ones in `docs/archive/`.

## Migrate from Postman

1. Open **Settings → Import / Export**. Click **Import** and select your Postman collection ZIP and any separate environment or globals JSON files together. You can also select multiple collection JSON files (v2.0 or v2.1).
2. For a [Postman v3](https://learning.postman.com/docs/use/use-collections/collections-schemas/) Native Git workspace, zip the `postman` directory and select that ZIP in the same file picker. This brings in HTTP and gRPC requests, folders, environments and variables together.
3. Review the counts, updates and warnings before confirming. Choose the active environment after import. Globals appear as a separate environment. Imported values, including credentials, are stored in plain text on this device.

Handshaker preserves variable templates, query parameters, headers, raw and URL-encoded bodies, and supported Basic, Bearer and API key settings. gRPC requests use inline messages, metadata and server reflection. When a gRPC address variable supplies a host without a port, Handshaker uses 443 with TLS and 80 without it. Scripts never run. Referenced files, certificates and external schemas are not loaded.

Requests without a URL need one before sending. Multipart text fields become URL-encoded form fields, with disabled placeholders for files. NTLM credentials are omitted. Review these changes in the HTTP editor to enable sending. The preview lists skipped requests and variables by reason.

Handshaker saves collections and environments together. Reimporting updates matching requests and variables while keeping local additions. Collections and environments use their Postman IDs when available. Without an ID, keep the same source path and collection name. Environments with the same name get distinct names. You can rename an imported environment in Handshaker and later reimport it on its own. Handshaker keeps your local name and updates the same environment. When you restore a Handshaker backup that includes that environment, the imported authorization settings follow its local name. Collection-only exports still match authorization settings by name.

A request with a Postman ID can move between folders in the same collection and keep its local usage history. Requests without IDs match by folder, name and occurrence. A local collection with its own authorization or disabled TLS verification blocks a Postman update so new destinations cannot inherit those settings.

For custom API key headers and query parameters, Handshaker may create a collection variable named `postman_api_key_...` to keep credential values and their dependencies out of MCP catalog responses. If a protected template builds a variable name dynamically, MCP hides and locks all variables in that collection. You can still view and edit them in Handshaker.

## Prerequisites

- Rust **stable** ≥ 1.80 (workspace pins via `rust-toolchain.toml`).
- Node 20 (see `.nvmrc`).
- **pnpm** 9+ (`corepack enable && corepack prepare pnpm@9 --activate`).
- macOS or Windows host. Linux is untested in MVP.

## First-time setup

```sh
pnpm install
```

## Development loop

1. Generate / refresh typed IPC bindings whenever Rust commands change:

   ```sh
   cargo run -p handshaker --bin export-bindings --features export-bindings --quiet
   ```

   This writes `src/ipc/bindings.ts` (gitignored). The dedicated bin is the regen path because the `cfg(debug_assertions)` export inside `lib.rs::run()` only fires when the windowed app actually starts. It is gated behind the `export-bindings` feature so `tauri build` doesn't try to bundle it (the bundler skips `[[bin]]` targets whose required-features are off).

2. Launch the dev app:

   ```sh
   pnpm tauri:dev
   ```

   Hot-reloads on frontend changes; Rust changes trigger a re-compile.

## Production-style build (without bundling)

```sh
pnpm tauri:build
```

(Bundle production with installers is `next-step` — `bundle.active=false` in `tauri.conf.json`.)

## Workspace layout

```
handshaker/
├── crates/handshaker-core/   OS-independent core (errors, gRPC, auth, collections — grows plan-by-plan)
├── src-tauri/                Tauri 2 shell: capabilities, IPC commands, app state
├── src/                      React + TS frontend (Vite, Tailwind v4, shadcn dark)
└── docs/archive/             shipped specs + plans
```

## Checks

```sh
cargo build --workspace
cargo test -p handshaker-core
cargo clippy --workspace --all-targets -- -D warnings
pnpm lint
pnpm build
```

## Architecture notes

- `handshaker-core` is OS-independent and tonic-type-free outside the transport impl.
- Frontend talks to Rust only through typed `tauri-specta` bindings — never directly to gRPC.
- Single-source-of-truth descriptor pool via `prost-reflect` (lands in Plan #2).
- Auto-authorization via `AuthProvider` trait (lands in Plan #5).

## License

MIT. See [LICENSE](LICENSE).
