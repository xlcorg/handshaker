# MCP server

The [Agent IPC contract](../../../../docs/agent-ipc-v1.md) covers execution and version negotiation. The [catalog contract](../../../../docs/agent-collections.md) defines the eight management tools. Keep the app open on the selected profile to run calls. The proxy reads the launch token after checking the endpoint. The app owns requests, environments, permissions, credentials, network calls and History.

## Verify without a window

Run `python3 .cursor/skills/control-app/scripts/drive-mcp.py doctor` for discovery on a closed profile. Expect `list_requests`, `get_request`, `describe_method` and `send_request`, followed by the eight catalog tools in contract order. Valid calls against the closed profile return `AppNotRunning`. Invalid arguments never echo raw values. No configuration is written.

Run `python3 .cursor/skills/control-app/scripts/drive-mcp.py drive` on a machine with the desktop build dependencies. The driver uses the same Rust tests as the workspace. It also supplies the freshly built executable to the app integration test.

- The proxy tests drive stdio and an isolated named pipe or Unix socket. They cover both MCP startup flows, reconnects, cancellation, out-of-order replies and rejection of oversized frames.
- The app tests cover the handshake, shared request preparation, literal overrides, server-side limits, permission changes and history writes.
- The round trip starts with MCP off, enables it, calls all four execution tools, uses a cached gRPC contract and sends one loopback HTTP request. It checks the transmitted body and query, redaction, truncation, attribution and permission revocation in one session.
- The same client creates a catalog with empty execution grants, repeats the operation ID and verifies one catalog change. A second read finds the new request in the outline. Execution discovery stays empty and `get_request` returns `NotAllowed`.
- `edit_collection` `add_request` can save into a collection that already has auth. HTTP defaults to `auth_mode: "inherit"` and also accepts `"off"`. gRPC inherits by default. The new request still has no MCP execution grant. A protected URL such as a query string returns `NotAllowed` with `reason` `protected_url`, a `field_path`, and a `next_action`. Catalog denials also use `protected_key`, `dynamic_header`, `protected_text`, `protected_reference`, `protected_variable`, `protected_field`, `protected_item`, `protected_link`, `collection_auth`, `tls_verification_disabled`, `tls_downgrade`, and `deletion_disabled` (`crates/handshaker-core/src/catalog/policy.rs`). Diagnostics omit rejected values. Policy scans every environment's variables, including those outside the MCP allowlist.
- Each successful response has one JSON text block equal to its structured result. The public interface exposes no History reader or bundle flag.

## Verify the desktop

Use the isolated [control-app session](../SKILL.md#launch). Build the proxy
with `cargo build --locked -p handshaker-mcp`. Leave port `18765` free and
disconnect other agents from this test profile. Keep History expanded with
the All chip selected and the search box empty.

1. [Create an environment](environments.md) named `staging`. It needs no credentials.
2. Create a new HTTP GET for `http://127.0.0.1:18765/control-app`. Leave Params, Headers and Body empty. In Auth choose **None** explicitly. Save it as `Agent probe` at the top level of a test collection. The helper starts the HTTP server when it runs.
3. On the request’s **Settings** tab turn on **Allow in MCP**. Use **Open MCP settings** or the title bar gear. Select only `staging` and `Agent probe`, turn on **Enable MCP**, wait for the controls to finish saving and close Settings.
4. Run `.cursor/skills/control-app/scripts/drive-agent.py`. It checks the saved loopback template and grants before sending. Leave the window idle throughout the drive.

| Evidence under `evidence/` | Expected result |
| --- | --- |
| `agent-idle.png` | Three static bars appear after initialization, before the first tool call. |
| `agent-running.png` | The server holds its response until the badge reaches `running` with `data-active=true`. The bars animate after 180 ms of sustained activity. Reduced motion keeps the bars static. |
| `agent-history.png` | Closing the proxy hides the title bar mark. The agent row retains its mark and `control-app` in its tooltip and accessible name. The manual rerun adds a row above it without the mark. |

The script expects exactly two loopback GETs. It never retries a send.
The saved fixture and grants remain in the isolated profile. Turn off MCP
and clear the grants before reusing that profile for other checks.

## Live catalog changes

Use a fresh isolated session and the proxy built for the same checkout. Point the proxy at the session's `dataDir`. Start with both execution allowlists empty.

1. Open Settings → MCP and turn on **Enable MCP**. Check that **Allow deletion** is off and the profile has no per-collection management controls. Capture the settings panel.
2. Close Settings. Use `create_collection` with 100 HTTP templates pointing to loopback. Keep the window open. The root appears without a reload. Expand it and verify all IDs in `get_collection`. Repeat the original call and check for the same receipt and one root.
3. In a second client verify empty `list_requests` and denied execution. Submit five folder creations with five moves of 20 request IDs each in one `edit_collection`. Verify five folders in the window and compare IDs. Check that an invalid final move leaves the prior tree intact.
4. Create another root. Move one request there using both expected revisions. Check the new parent and unchanged ID. Confirm deletion fails, then turn on **Allow deletion** in Settings. Preview removal, confirm the row is still visible, then commit with `dry_run: false`. Delete the empty root with its latest revision. Confirm both disappear without a reload and History stays empty.
5. Turn off **Allow deletion** and verify a delete call is refused in the same session. Select a folder in **Allowed requests** and uncheck one request. Verify `list_requests` exposes only the remaining selected requests. Add a request under that folder and verify it starts without a send grant. On a collection that already has auth, `add_request` still succeeds with inherited auth and still grants no send.
6. Save evidence, run the session doctor and use the standard cleanup command.
