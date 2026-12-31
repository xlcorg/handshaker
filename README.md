<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-lockup-dark.svg" />
  <img src="assets/logo-lockup-light.svg" alt="Handshaker — desktop gRPC client" width="330" />
</picture>

*pull the handles — we'll handle the handshake*

![version](https://img.shields.io/badge/version-0.2.7-2563eb) ![platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-5f6671) ![license](https://img.shields.io/badge/license-MIT-2563eb)

Cross-platform desktop client (macOS + Windows) for exploring and invoking internal gRPC services. Built on Tauri 2 + Rust + React/Vite/TypeScript + Tailwind v4 + shadcn/ui.

## Status

Under active development. See the [contributor guide](AGENTS.md) for project conventions and verification steps.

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

- Rust **stable** ≥ 1.89 (`rust-toolchain.toml` selects stable).
- Node 20 (see `.nvmrc`).
- **pnpm** 9 (pinned in [package.json](package.json)).
- macOS or Windows host.

## Development

From a fresh checkout, install the locked dependencies and build the frontend before compiling Tauri.

```sh
pnpm install --frozen-lockfile
pnpm build
pnpm tauri:dev
```

The desktop app reloads frontend changes and recompiles when Rust files change. Use `pnpm tauri:build` for a production build.

See the [workspace overview](AGENTS.md#finding-your-way), [binding generation instructions](AGENTS.md#generated-files) and [checks](AGENTS.md#build-and-verify). The [context map](CONTEXT-MAP.md) links to the domain glossaries.

## License

MIT. See [LICENSE](LICENSE).
