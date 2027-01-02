# Handshaker contributor guide

Handshaker is a desktop gRPC and HTTP client built with Tauri 2, React 18, TypeScript and Rust.

## Finding your way

When `.codegraph/` exists, use `codegraph explore "<symbol or question>"` or the CodeGraph MCP tool before text searches or source reads. Do not create an index automatically.

Start domain work with [the context map](CONTEXT-MAP.md). Use the relevant `CONTEXT.md` vocabulary and check [architecture decisions](docs/adr/) and any context-local ADRs. Treat `docs/archive/` as historical material.

- `src/features/` contains feature UI, `src/components/ui/` shared primitives and `src/lib/` utilities. Call Rust through the `src/ipc/` adapters, primarily `client.ts`. Keep transport calls out of React.
- `src-tauri/` owns the desktop shell, commands, capabilities and IPC DTOs. Map wire types to and from core types here.
- `crates/handshaker-core/` owns platform-independent behavior. Send raw templates to core. `Sender` shares resolution, builtin expansion, auth and retry logic across transports. Ask core which auth applies and keep credential materialization there.
- `crates/handshaker-mcp/` proxies MCP requests to the running app. `crates/handshaker-agent-ipc-win/` wraps the Windows named pipe.

## Build and verify

Use Node 20, pnpm 9 and stable Rust with rustfmt and Clippy. In a fresh checkout run `pnpm install --frozen-lockfile` and `pnpm build` to create `dist/` before compiling Tauri.

- Run `pnpm tauri:dev` for live UI checks. It starts Vite. A second Vite instance conflicts on the dev port and a plain browser lacks Tauri APIs. Use `pnpm tauri:build` for a production build.
- For desktop tests, isolate application storage and the WebView profile from user data. Use local fixtures such as `cargo run -p handshaker-core --example echo_server`. Close the processes you started.
- Before merging run `pnpm lint`, `pnpm test` and `cargo test --workspace`. The [PR workflow](.github/workflows/ci.yml) tests the core and MCP crates and checks generated tables, Monaco and commit messages. The [prose workflow](.github/workflows/prose-ratchet.yml) checks UI copy.
- Add regression coverage for behavior changes. Colocate Vitest and React Testing Library tests as `*.test.ts` or `*.test.tsx`. Script tests live in `scripts/*.test.mjs` and core integration tests in `crates/handshaker-core/tests/`. Run a subset with `pnpm vitest run <path>` or `cargo test -p handshaker-core <name>`.
- Format with `pnpm format` and `cargo fmt --all`. Lint Rust with `cargo clippy --workspace --all-targets -- -D warnings`.

## Generated files

After changing a Rust command or DTO, `VAR_PATTERN`, the well-known type `classify` match or `BUILTIN_NAMES`, run this command from the repository root.

```sh
cargo run -p handshaker --bin export-bindings --features export-bindings --quiet
```

Commit the regenerated files and update TypeScript fixtures for IPC shape changes. Debug startup also regenerates these files. Never edit them by hand or add the exporter to `pnpm lint`.

- `src/ipc/bindings.ts`
- `src/features/vars/varGrammar.gen.ts`
- `src/features/vars/builtins.gen.ts`
- `src/lib/wellKnown.gen.ts`

## Engineering rules

Follow [.editorconfig](.editorconfig) with LF, final newlines and two spaces for indentation (four in Rust). Use PascalCase for React components and types, camelCase for TypeScript functions and snake_case for Rust functions and modules. Match neighboring filenames.

- Put all user-facing prose in `src/lib/messages.ts`, including dynamic copy. Keep test IDs, role tokens and key glyphs outside it. Migrate remaining inline prose in components you edit.
- Construct `ResolveKey` only with [`resolveKey`](src/features/workflow/resolveKey.ts). Reflection, schema, auth and highlight hooks require the key without a default.
- In `SavedAuthEditor` and collection variable and link rows, use `useEditBuffer`. Reseed only when `seedKey` changes so server echoes preserve edits. Keep `SaveQueue` for the environment editor and preserve the empty row ID across keystrokes.
- Forward refs through `DialogOverlay` and `Button`. Keep focus when clearing a resolved `VarHighlightInput`.
- Register shortcuts as rows in [the single keydown listener](src/features/shell/hotkeys.ts). Keep capture behavior on the row. The macOS word-wrap chord and Cmd+E handling follow the same rule.
- Preserve the default window drag, close, minimize and both maximize-toggle permissions covered by [the capability test](src/features/shell/capabilities.test.ts).
- Set `colorizedBracketPairs` on the `json-with-vars` language in `src/lib/monaco.ts`. Avoid the editor option `bracketPairColorization`. Toggle the minimap through `BodyEditor.setMinimap`.
- Parse OAuth `expires_in` only in `ExpiresIn::from_token_json`. Accept JSON numbers such as `1800.0`, truncate fractional seconds and clamp to `0..=u32::MAX`. Pass `ExpiresIn` to callers.

## Contributions

Write code, specifications, plans, tickets and commits in English. Use scoped Conventional Commits such as `fix(tls): handle expired certificates`. Omit attribution and other trailers. Check the commit messages before pushing. CI rejects `Co-authored-by` anywhere in a commit message.

Squash work-in-progress commits into one cohesive commit per feature before merging into `main`. Keep independent changes and release bumps separate. Describe behavior changes in PRs, link relevant issues or specs, report validation and include screenshots for visible UI changes.

<!-- factory-memory:begin -->
## Factory

[Project memory](.factory/MEMORY.md) · [Worker route](.factory/environments.md)
<!-- factory-memory:end -->

Builder target for builds and repairs — `{"providerInstanceId":"claudeAgent","model":"claude-opus-5-6","options":{"effort":"medium"}}`

Verifier target for QA and rechecks — `{"providerInstanceId":"codex","model":"gpt-6.3-astra","options":{"reasoningEffort":"ultra"}}`
